//! Reading training positions in random order, without keeping them all in
//! memory.
//!
//! The files are shuffled already, but every pass should see the positions in
//! a new order, and positions from several files should mix. So the files are
//! cut into blocks, the blocks of all files are read in random order, and
//! enough of them to fill a large buffer are shuffled together. That is not
//! quite as good as shuffling everything, but close to it, and cheap.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::SyncSender;

use crate::rng::Rng;
use crate::sample::{SAMPLE_BYTES, Sample};

/// Positions in a block, the unit of reading: 1 MiB.
const BLOCK: usize = 32 * 1024;
/// Blocks that are shuffled together: 32 MiB.
const BLOCKS_PER_BUFFER: usize = 32;

/// A buffer of shuffled positions, or what went wrong.
pub type Delivery = io::Result<Arc<Vec<Sample>>>;

/// The files that a training reads its positions from.
#[derive(Debug)]
pub struct Dataset {
    /// Each file and the number of positions in it.
    files: Vec<(PathBuf, usize)>,
}

/// Neighbouring positions of one file.
#[derive(Clone, Copy)]
struct Block {
    file: usize,
    /// The first position, and how many there are.
    first: usize,
    count: usize,
}

impl Dataset {
    /// Looks up the size of each file.
    pub fn open(paths: impl IntoIterator<Item = PathBuf>) -> io::Result<Dataset> {
        let files = paths.into_iter().map(|path| {
            let bytes = path
                .metadata()
                .map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", path.display())))?
                .len();
            if bytes % SAMPLE_BYTES as u64 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: not a file of training positions", path.display()),
                ));
            }
            Ok((path, (bytes / SAMPLE_BYTES as u64) as usize))
        });
        Ok(Dataset {
            files: files.collect::<io::Result<_>>()?,
        })
    }

    /// The number of positions in all files together.
    pub fn len(&self) -> usize {
        self.files.iter().map(|&(_, count)| count).sum()
    }

    /// Reads up to `limit` positions, taking from each file in proportion to
    /// its size.
    pub fn read_some(&self, limit: usize) -> io::Result<Vec<Sample>> {
        let total = self.len();
        let mut samples = Vec::with_capacity(limit.min(total));
        for (path, count) in &self.files {
            let share = if total <= limit {
                *count
            } else {
                (*count as u128 * limit as u128 / total as u128) as usize
            };
            append(&mut samples, &mut File::open(path)?, 0, share)?;
        }
        Ok(samples)
    }

    /// Reads all positions once for each of `passes` and sends them to `out`
    /// in buffers that hold a whole number of batches. The positions left over
    /// at the end of a pass, too few for a batch, are dropped; every pass
    /// drops different ones. The order depends only on `seed` and the number of
    /// the pass. Stops early if nobody listens any more.
    pub fn stream(
        &self,
        passes: Range<usize>,
        batch: usize,
        seed: u64,
        out: &SyncSender<Delivery>,
    ) {
        for pass in passes {
            // Sequence 0 of this seed is for the first weights.
            let rng = Rng::stream(seed, pass as u64 + 1);
            match self.stream_pass(batch, rng, out) {
                Ok(true) => {}
                Ok(false) => return,
                Err(err) => {
                    // If nobody listens, nobody minds.
                    let _ = out.send(Err(err));
                    return;
                }
            }
        }
    }

    /// One pass of `stream`. Returns whether anybody still listens.
    fn stream_pass(
        &self,
        batch: usize,
        mut rng: Rng,
        out: &SyncSender<Delivery>,
    ) -> io::Result<bool> {
        let mut files = Vec::with_capacity(self.files.len());
        for (path, _) in &self.files {
            files.push(File::open(path)?);
        }
        let mut blocks = self.blocks();
        rng.shuffle(&mut blocks);

        let mut leftover: Vec<Sample> = Vec::new();
        for group in blocks.chunks(BLOCKS_PER_BUFFER) {
            let count: usize = group.iter().map(|block| block.count).sum();
            let mut samples = Vec::with_capacity(leftover.len() + count);
            samples.append(&mut leftover);
            for block in group {
                append(
                    &mut samples,
                    &mut files[block.file],
                    block.first,
                    block.count,
                )?;
            }
            rng.shuffle(&mut samples);
            leftover = samples.split_off(samples.len() / batch * batch);
            if !samples.is_empty() && out.send(Ok(Arc::new(samples))).is_err() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// All files, cut into blocks.
    fn blocks(&self) -> Vec<Block> {
        let mut blocks = Vec::new();
        for (file, &(_, count)) in self.files.iter().enumerate() {
            blocks.extend((0..count).step_by(BLOCK).map(|first| Block {
                file,
                first,
                count: BLOCK.min(count - first),
            }));
        }
        blocks
    }
}

/// Reads `count` positions of `file`, from position `first` on, to the end of
/// `samples`.
fn append(
    samples: &mut Vec<Sample>,
    file: &mut File,
    first: usize,
    count: usize,
) -> io::Result<()> {
    let start = samples.len();
    samples.resize(start + count, [0; SAMPLE_BYTES]);
    file.seek(SeekFrom::Start((first * SAMPLE_BYTES) as u64))?;
    file.read_exact(samples[start..].as_flattened_mut())
}

/// The file of training positions that belongs to `prefix`.
pub fn training_file(prefix: &Path) -> PathBuf {
    crate::files::with_suffix(prefix, ".train.bin")
}

/// The file of positions kept back to test the network on.
pub fn validation_file(prefix: &Path) -> PathBuf {
    crate::files::with_suffix(prefix, ".valid.bin")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::test_folder;
    use std::fs;
    use std::sync::mpsc::sync_channel;

    /// A sample that holds nothing but a number.
    fn numbered(number: usize) -> Sample {
        let mut sample = [0; SAMPLE_BYTES];
        sample[..8].copy_from_slice(&(number as u64).to_le_bytes());
        sample
    }

    fn number(sample: &Sample) -> usize {
        u64::from_le_bytes(sample[..8].try_into().unwrap()) as usize
    }

    #[test]
    fn every_pass_reads_every_position_in_a_new_order() {
        // More than a buffer in total, from two files of different sizes.
        const FIRST: usize = 900_000;
        const TOTAL: usize = 1_200_000;
        const BATCH: usize = 1_000;
        let folder = test_folder("loader");
        let paths = [folder.join("a.bin"), folder.join("b.bin")];
        for (path, range) in paths.iter().zip([0..FIRST, FIRST..TOTAL]) {
            let samples: Vec<Sample> = range.map(numbered).collect();
            fs::write(path, samples.as_flattened()).unwrap();
        }
        let dataset = Dataset::open(paths).unwrap();
        assert_eq!(dataset.len(), TOTAL);

        let read = |passes: Range<usize>| -> Vec<usize> {
            let (send, receive) = sync_channel(100);
            dataset.stream(passes, BATCH, 7, &send);
            drop(send);
            let mut numbers = Vec::new();
            for delivery in receive {
                let samples = delivery.unwrap();
                assert_eq!(samples.len() % BATCH, 0);
                numbers.extend(samples.iter().map(number));
            }
            numbers
        };
        let both = read(0..2);
        assert_eq!(both.len(), 2 * TOTAL);
        let (first, second) = both.split_at(TOTAL);
        assert_ne!(first, second);
        // A resumed training sees what it would have seen.
        assert_eq!(read(1..2), second);
        // The files mix from the start.
        let from_first = first[..100_000].iter().filter(|&&n| n < FIRST).count();
        assert!((60_000..90_000).contains(&from_first), "{from_first}");
        for pass in [first, second] {
            let mut numbers = pass.to_vec();
            numbers.sort_unstable();
            assert!(numbers.into_iter().eq(0..TOTAL));
        }

        // A limited read takes its share of each file.
        let some = dataset.read_some(1_200).unwrap();
        assert_eq!(some.len(), 1_200);
        assert_eq!(some.iter().filter(|s| number(s) < FIRST).count(), 900);
        assert_eq!(dataset.read_some(usize::MAX).unwrap().len(), TOTAL);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn strange_files_are_refused() {
        let folder = test_folder("strange");
        let path = folder.join("odd.bin");
        fs::write(&path, [0; 33]).unwrap();
        assert!(Dataset::open([path]).is_err());
        assert!(Dataset::open([folder.join("missing.bin")]).is_err());
        fs::remove_dir_all(&folder).unwrap();
    }
}

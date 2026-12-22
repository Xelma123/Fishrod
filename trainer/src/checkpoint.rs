//! Saving a training in progress, so that it can go on later exactly where it
//! was.
//!
//! A checkpoint holds, after eight identifying bytes: the length of the
//! settings and the settings themselves as text, the number of passes and of
//! optimizer steps completed, the shifts that rounding causes in each output
//! bucket, and the weights with the optimizer's two averages of each (`f32`).
//! Numbers are little-endian.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use fishrod::nnue::OUTPUT_BUCKETS;

use crate::files::write_whole;
use crate::network::Shape;
use crate::optimizer::State;
use crate::quantised::{Quantised, Shifts};
use crate::settings::Settings;

/// The first bytes of a checkpoint. The last one is the format's version.
const MAGIC: [u8; 8] = *b"FRTRAIN\x01";

/// A training in progress.
#[derive(Clone, Debug, PartialEq)]
pub struct Checkpoint {
    pub settings: Settings,
    /// Passes completed.
    pub passes: u64,
    /// Optimizer steps completed.
    pub steps: u64,
    /// What to take back when the weights are rounded.
    pub shifts: Shifts,
    pub state: State,
}

impl Checkpoint {
    /// The shape of the network.
    pub fn shape(&self) -> Shape {
        Shape {
            hidden: self.settings.hidden,
        }
    }

    /// The network in whole numbers, for the engine.
    pub fn quantised(&self) -> Quantised {
        Quantised::new(self.shape(), &self.state.weights, &self.shifts)
    }

    /// Writes the checkpoint to a file, in place of any older one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_whole(path, |out| {
            let settings = self.settings.to_text();
            out.write_all(&MAGIC)?;
            out.write_all(&(settings.len() as u64).to_le_bytes())?;
            out.write_all(settings.as_bytes())?;
            out.write_all(&self.passes.to_le_bytes())?;
            out.write_all(&self.steps.to_le_bytes())?;
            for values in [
                &self.shifts[..],
                &self.state.weights,
                &self.state.momentum,
                &self.state.variance,
            ] {
                for value in values {
                    out.write_all(&value.to_le_bytes())?;
                }
            }
            Ok(())
        })
    }

    /// Reads a checkpoint from a file.
    pub fn load(path: &Path) -> Result<Checkpoint, String> {
        let explain = |problem: &str| format!("{}: {problem}", path.display());
        let bytes = fs::read(path).map_err(|err| explain(&err.to_string()))?;
        Checkpoint::from_bytes(&bytes).map_err(|problem| explain(&problem))
    }

    fn from_bytes(bytes: &[u8]) -> Result<Checkpoint, String> {
        let short = || "the checkpoint is cut short".to_string();
        let bytes = bytes.strip_prefix(&MAGIC).ok_or("not a checkpoint")?;
        let (length, bytes) = take_number(bytes).ok_or_else(short)?;
        let (settings, bytes) = usize::try_from(length)
            .ok()
            .and_then(|length| bytes.split_at_checked(length))
            .ok_or_else(short)?;
        let settings = str::from_utf8(settings).map_err(|_| "the settings are no text")?;
        let settings = Settings::from_text(settings)?;
        let (passes, bytes) = take_number(bytes).ok_or_else(short)?;
        let (steps, bytes) = take_number(bytes).ok_or_else(short)?;

        let shape = Shape {
            hidden: settings.hidden,
        };
        let (numbers, rest) = bytes.as_chunks::<4>();
        if numbers.len() != OUTPUT_BUCKETS + 3 * shape.parameters() || !rest.is_empty() {
            return Err("the number of weights does not fit the settings".to_string());
        }
        let mut numbers = numbers.iter().map(|&bytes| f32::from_le_bytes(bytes));
        let mut shifts = [0.0; OUTPUT_BUCKETS];
        shifts.fill_with(|| numbers.next().unwrap_or_default());
        let mut next = || numbers.by_ref().take(shape.parameters()).collect();
        Ok(Checkpoint {
            state: State {
                weights: next(),
                momentum: next(),
                variance: next(),
            },
            settings,
            passes,
            steps,
            shifts,
        })
    }
}

/// Splits a number off the front of `bytes`.
fn take_number(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let (number, rest) = bytes.split_first_chunk()?;
    Some((u64::from_le_bytes(*number), rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::test_folder;
    use crate::rng::Rng;

    #[test]
    fn checkpoints_survive_a_round_trip() {
        let settings = Settings {
            hidden: 5,
            final_lambda: Some(0.7),
            ..Settings::default()
        };
        let shape = Shape { hidden: 5 };
        let mut rng = Rng::new(3);
        let mut random = || shape.random_weights(&mut rng);
        let checkpoint = Checkpoint {
            settings,
            passes: 4,
            steps: 1 << 40,
            shifts: [0.0, 1.5, -2.0, 0.25, 0.0, 1e-9, -1e9, 7.0],
            state: State {
                weights: random(),
                momentum: random(),
                variance: random(),
            },
        };
        let folder = test_folder("checkpoint");
        let path = folder.join("test.ckpt");
        checkpoint.save(&path).unwrap();
        assert_eq!(Checkpoint::load(&path).as_ref(), Ok(&checkpoint));

        let bytes = fs::read(&path).unwrap();
        for length in [0, 7, 12, 40, bytes.len() - 1] {
            assert!(Checkpoint::from_bytes(&bytes[..length]).is_err());
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}

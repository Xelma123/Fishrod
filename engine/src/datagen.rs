//! Self-play games for training the evaluation network.
//!
//! The network learns from positions of Fishrod's own games, each labelled
//! with the score a search gave it and with how the game ended. The searches
//! are small: many quick games teach more than a few slow ones.
//!
//! The games are written as they were played (see `record`). Choosing which
//! of their positions to train on is left to the trainer.

pub mod record;

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::rng::Rng;
use crate::selfplay::{Player, play, random_opening};

/// The nodes after which a move's search starts no new iteration, by default:
/// few, since more positions taught the network more than better scores did.
pub const DEFAULT_NODES: u64 = 600;
/// One game in this many is not stopped early but played to its end, so that
/// the network also sees how won games are won and level ones drawn.
const PLAYED_OUT: u64 = 8;
/// How often the progress is reported.
const REPORT_INTERVAL: Duration = Duration::from_secs(60);

/// What to generate.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub threads: usize,
    /// The nodes after which a move's search starts no new iteration.
    pub nodes: u64,
    /// No new game starts after this long.
    pub duration: Duration,
    /// Runs with different seeds play different games.
    pub seed: u64,
}

/// Counts of what has been generated so far.
#[derive(Clone, Copy, Debug, Default)]
pub struct Totals {
    pub games: u64,
    pub positions: u64,
    pub nodes: u64,
    /// Games won by white, drawn, and won by black.
    pub results: [u64; 3],
}

/// Plays games on all threads and appends them to the file at `path`.
/// `report` is called about once a minute, and once more at the end.
pub fn run(
    path: &Path,
    config: Config,
    report: impl Fn(&Totals, Duration) + Sync,
) -> io::Result<()> {
    let file = File::options().create(true).append(true).open(path)?;
    let shared = Mutex::new((file, Totals::default(), Instant::now()));
    let start = Instant::now();
    let worker = |index: usize| -> io::Result<()> {
        let mut rng =
            Rng::new(config.seed ^ (index as u64 + 1).wrapping_mul(0xA076_1D64_78BD_642F));
        let mut player = [Player::new()];
        while start.elapsed() < config.duration {
            let opening = random_opening(&mut rng);
            let stops_early = !rng.next_u64().is_multiple_of(PLAYED_OUT);
            let Some((game, nodes)) = play(opening, &mut player, config.nodes, stops_early) else {
                continue;
            };
            // Written in one go, so that a run that is stopped by force never
            // leaves half a game behind.
            let mut bytes = Vec::new();
            game.write_to(&mut bytes)?;
            let mut guard = shared.lock().expect("no thread panics while writing");
            let (file, totals, last_report) = &mut *guard;
            file.write_all(&bytes)?;
            totals.games += 1;
            totals.positions += game.moves.len() as u64;
            totals.nodes += nodes;
            totals.results[2 - game.result as usize] += 1;
            if last_report.elapsed() >= REPORT_INTERVAL {
                *last_report = Instant::now();
                report(totals, start.elapsed());
            }
        }
        Ok(())
    };
    std::thread::scope(|scope| {
        let worker = &worker;
        let handles: Vec<_> = (0..config.threads.max(1))
            .map(|index| scope.spawn(move || worker(index)))
            .collect();
        handles
            .into_iter()
            .try_for_each(|handle| handle.join().expect("no worker panics"))
    })?;
    let (_, totals, _) = shared.into_inner().expect("no thread panicked");
    report(&totals, start.elapsed());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::record::GameRecord;
    use super::*;

    #[test]
    fn a_run_writes_whole_games() {
        let path = std::env::temp_dir().join(format!("fishrod-datagen-{}.vf", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let config = Config {
            threads: 2,
            nodes: 50,
            duration: Duration::from_millis(300),
            seed: 1,
        };
        let last = Mutex::new(Totals::default());
        run(&path, config, |totals, _| *last.lock().unwrap() = *totals).unwrap();
        let totals = last.into_inner().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut input = bytes.as_slice();
        let (mut games, mut positions) = (0, 0);
        while let Some(game) = GameRecord::read_from(&mut input).unwrap() {
            games += 1;
            positions += game.moves.len() as u64;
        }
        assert!(games > 0);
        assert_eq!((games, positions), (totals.games, totals.positions));
        assert_eq!(totals.results.iter().sum::<u64>(), games);
    }
}

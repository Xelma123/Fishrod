//! Tuning the search's numbers by self-play (SPSA).
//!
//! The method, simultaneous perturbation stochastic approximation (James
//! Spall, 1992), changes all numbers at once, each a little up or down at
//! random, and lets this set play a pair of games against the opposite one.
//! Then every number moves a tiny step towards the side that did better.
//! One pair says next to nothing about any single number, but over
//! thousands of pairs the steps add up in the right direction, however many
//! numbers there are.
//!
//! The same games also show what each technique is worth: every switch is
//! turned on for one of the two sides at random, and the side that has it on
//! should win more often if it helps. All switches are tested at the same
//! time, which takes far fewer games than testing them one by one.
//!
//! The changes tried and the steps taken shrink along the way, as in the
//! Stockfish project's testing framework.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::datagen::record::GameResult;
use crate::rng::Rng;
use crate::search::params::{Params, SWITCHES, Switch, TUNABLE};
use crate::selfplay::{Player, play, random_opening};
use crate::types::Color;

/// How fast the tried changes and the steps shrink with the number of pairs.
const CHANGE_DECAY: f64 = 0.101;
const STEP_DECAY: f64 = 0.602;
/// The step a won pair is worth at the end, as a share of the change tried.
const RATE: f64 = 0.01;
/// How often the progress is reported.
const REPORT_INTERVAL: Duration = Duration::from_secs(60);

/// How long and how to tune.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub threads: usize,
    /// Pairs of games to play.
    pub pairs: u64,
    /// The soft limit of each search.
    pub nodes: u64,
    pub seed: u64,
}

/// The state shared by the threads.
struct Progress {
    values: Vec<f64>,
    /// For every switch, the points won by the side that had it on.
    gains: Vec<f64>,
    /// The sum of the squared results, for the size of the noise.
    squares: f64,
    started: u64,
    finished: u64,
    last_report: Instant,
}

/// A line of the progress report: the name of a number and its value, or that
/// of a switch and what turning it on gains, in Elo, with the 95% error.
pub type Line = (&'static str, f64, Option<f64>);

/// Runs the tuning and calls `report` about once a minute and at the end
/// with the number of pairs played and a line for everything tuned.
pub fn run(config: Config, report: impl Fn(u64, &[Line]) + Sync) {
    let mut defaults = Params::DEFAULT;
    let values: Vec<f64> = TUNABLE
        .iter()
        .map(|tunable| f64::from(*(tunable.field)(&mut defaults)))
        .collect();
    // The switches that are on already have proved their worth.
    let under_test: Vec<&Switch> = SWITCHES
        .iter()
        .filter(|switch| !*(switch.field)(&mut defaults))
        .collect();
    let shared = Mutex::new(Progress {
        values,
        gains: vec![0.0; under_test.len()],
        squares: 0.0,
        started: 0,
        finished: 0,
        last_report: Instant::now(),
    });
    let named = |progress: &Progress| -> Vec<Line> {
        let values = TUNABLE
            .iter()
            .zip(&progress.values)
            .map(|(tunable, &value)| (tunable.name, value, None));
        // A side that is D Elo stronger wins about D / 173.7 more games than
        // it loses in a pair.
        let pairs = progress.finished.max(1) as f64;
        let error = 173.7 * 1.96 * (progress.squares / pairs).sqrt() / pairs.sqrt();
        let gains = under_test
            .iter()
            .zip(&progress.gains)
            .map(|(switch, &gain)| (switch.name, 173.7 * gain / pairs, Some(error)));
        values.chain(gains).collect()
    };
    let total = config.pairs as f64;
    let worker = |index: usize| {
        let mut rng =
            Rng::new(config.seed ^ (index as u64 + 1).wrapping_mul(0xE703_7ED1_A0B4_28DB));
        let mut players = [Player::new(), Player::new()];
        loop {
            let (pair, center) = {
                let mut progress = shared.lock().expect("no thread panics while tuning");
                if progress.started >= config.pairs {
                    break;
                }
                progress.started += 1;
                (progress.started as f64, progress.values.clone())
            };
            let shrink = (total / pair).powf(CHANGE_DECAY);
            let delay = 0.1 * total;
            let step = RATE * ((delay + total) / (delay + pair)).powf(STEP_DECAY);
            // Up for one player is down for the other.
            let changes: Vec<f64> = TUNABLE
                .iter()
                .map(|tunable| {
                    let change = f64::from(tunable.step) * shrink;
                    if rng.next_u64() >> 63 == 0 {
                        change
                    } else {
                        -change
                    }
                })
                .collect();
            // Every switch under test is on for one player and off for the other.
            let switched: Vec<bool> = under_test
                .iter()
                .map(|_| rng.next_u64() >> 63 == 0)
                .collect();
            for (player, sign) in players.iter_mut().zip([1.0, -1.0]) {
                let mut params = perturbed(&center, &changes, sign, &mut rng);
                for (switch, &on) in under_test.iter().zip(&switched) {
                    *(switch.field)(&mut params) = on == (sign > 0.0);
                }
                player.state.params = params;
            }
            let result = play_pair(&mut players, &mut rng, config.nodes);

            let mut progress = shared.lock().expect("no thread panics while tuning");
            for ((value, change), tunable) in progress.values.iter_mut().zip(&changes).zip(TUNABLE)
            {
                *value += step * f64::from(result) * change / shrink;
                *value = value.clamp(f64::from(tunable.min), f64::from(tunable.max));
            }
            for (gain, on) in progress.gains.iter_mut().zip(switched) {
                *gain += f64::from(if on { result } else { -result });
            }
            progress.squares += f64::from(result * result);
            progress.finished += 1;
            if progress.last_report.elapsed() >= REPORT_INTERVAL {
                progress.last_report = Instant::now();
                report(progress.finished, &named(&progress));
            }
        }
    };
    std::thread::scope(|scope| {
        let worker = &worker;
        for index in 0..config.threads.max(1) {
            scope.spawn(move || worker(index));
        }
    });
    let progress = shared.into_inner().expect("no thread panicked");
    report(progress.finished, &named(&progress));
}

/// The numbers at `center`, all changed by `sign` times `changes` and rounded
/// up or down at random, so that changes smaller than one still count.
fn perturbed(center: &[f64], changes: &[f64], sign: f64, rng: &mut Rng) -> Params {
    let mut params = Params::DEFAULT;
    for ((tunable, &value), &change) in TUNABLE.iter().zip(center).zip(changes) {
        let fraction = (rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64;
        let value = (value + sign * change + fraction).floor() as i32;
        *(tunable.field)(&mut params) = value.clamp(tunable.min, tunable.max);
    }
    params
}

/// Plays two games from the same opening, each player starting one. The
/// result is that of the first player: wins minus losses.
fn play_pair(players: &mut [Player; 2], rng: &mut Rng, nodes: u64) -> i32 {
    loop {
        let start = random_opening(rng);
        let first = start.side_to_move();
        let Some((game, _)) = play(start, players, nodes, true) else {
            continue;
        };
        let mut result = points(game.result, first);
        players.swap(0, 1);
        let reversed = play(start, players, nodes, true);
        players.swap(0, 1);
        // The other set may find the opening lopsided: then neither counts.
        let Some((game, _)) = reversed else {
            continue;
        };
        result += points(game.result, !first);
        return result;
    }
}

/// 1 for a win of `color`, 0 for a draw, -1 for a loss.
fn points(result: GameResult, color: Color) -> i32 {
    i32::from(result.half_points(color)) - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_go_both_ways_and_stay_in_range() {
        let mut rng = Rng::new(3);
        let center: Vec<f64> = TUNABLE.iter().map(|t| f64::from(t.max)).collect();
        let changes: Vec<f64> = TUNABLE.iter().map(|t| f64::from(t.step)).collect();
        let mut up = perturbed(&center, &changes, 1.0, &mut rng);
        let mut down = perturbed(&center, &changes, -1.0, &mut rng);
        for tunable in TUNABLE {
            assert_eq!(*(tunable.field)(&mut up), tunable.max);
            assert_eq!(*(tunable.field)(&mut down), tunable.max - tunable.step);
        }
    }

    #[test]
    fn a_short_run_plays_every_pair() {
        let config = Config {
            threads: 2,
            pairs: 3,
            nodes: 50,
            seed: 1,
        };
        let last = Mutex::new((0, false));
        run(config, |pairs, values| {
            *last.lock().unwrap() = (pairs, values.len() >= TUNABLE.len());
        });
        assert_eq!(last.into_inner().unwrap(), (3, true));
    }
}

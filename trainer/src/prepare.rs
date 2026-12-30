//! Turning recorded games into training positions.
//!
//! Not every position of a game is worth learning from. The engine asks the
//! network about quiet positions only, since its search plays out captures
//! first, so positions in check are left out, and those in which a capture or
//! a promotion was played: their score lies in the move about to be made, not
//! in what stands on the board. So are those with a forced mate, whose score
//! is a count of moves rather than of centipawns.
//!
//! A game that comes down to a bare king against enough pieces to mate it is
//! over at that point: the engine scores such positions by rule, without the
//! network. It counts as won however it went on, since a shallow search may
//! well have failed to find the mate.
//!
//! The positions of a game look much alike, but the training wants each batch
//! to be a fair sample of all of them, so they must be shuffled, and there may
//! be more than fit in memory. Hence two rounds: first every position goes to
//! one of several temporary files at random, then each of these, small enough
//! by now, is shuffled in memory and added to the output. Every order comes
//! out equally likely, as if shuffled in one go.
//!
//! Some games are kept back for validation: the network never trains on them,
//! so its loss on them shows what it has really understood. Whole games,
//! because a position is no surprise to a network that knows its neighbours.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, IntoInnerError, Read, Seek, Write};
use std::path::{Path, PathBuf};

use fishrod::board::Position;
use fishrod::datagen::record::{GameRecord, GameResult};
use fishrod::endgame;
use fishrod::nnue::SCALE;
use fishrod::types::{Color, Move, MoveKind};

use crate::files::{with_suffix, write_whole};
use crate::loader::{training_file, validation_file};
use crate::rng::Rng;
use crate::sample::{SAMPLE_BYTES, Sample, pack};

/// One in this many games is kept back for validation.
const VALIDATION_STRIDE: u64 = 50;
/// Scores this far from zero stand for a forced mate.
const MATE_SCORE: u16 = 10_000;
/// The size that the temporary files should not exceed by much, since each has
/// to fit in memory.
const BUCKET_BYTES: u64 = 128 << 20;
/// The most temporary files at a time.
const MAX_BUCKETS: u64 = 256;

/// Why a position is not used.
enum Rejection {
    InCheck,
    NoisyMove,
    Mate,
}

/// What happened to the games and positions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub games: u64,
    /// Games won by white, drawn, and won by black.
    pub game_results: [u64; 3],
    /// Games not recorded as won although they reached an ending won against
    /// a bare king.
    pub settled: u64,
    pub positions: u64,
    /// Positions left out: in check, a capture or promotion played, a mate
    /// score.
    pub in_check: u64,
    pub noisy: u64,
    pub mates: u64,
    /// Positions written to the two output files.
    pub training: u64,
    pub validation: u64,
    /// How the games of the positions kept ended for the side to move: won,
    /// drawn, lost.
    pub results: [u64; 3],
    /// The scale that best turns scores into results, with its squared error,
    /// and the error with the network's own `SCALE`.
    pub best_scale: f64,
    pub best_error: f64,
    pub network_error: f64,
}

/// Reads all games in `inputs` and writes the positions worth training on to
/// `<prefix>.train.bin` and `<prefix>.valid.bin`, shuffled. `warn` is told
/// about damaged input. The same games and seed give the same files.
pub fn prepare(
    prefix: &Path,
    inputs: &[PathBuf],
    seed: u64,
    mut warn: impl FnMut(&str),
) -> Result<Summary, String> {
    let name = |path: &Path, err: io::Error| format!("{}: {err}", path.display());
    let mut input_bytes = 0;
    for path in inputs {
        input_bytes += path.metadata().map_err(|err| name(path, err))?.len();
    }
    // Four bytes of a game are a move, which gives at most one position.
    let bound = input_bytes / 4 * SAMPLE_BYTES as u64;
    let (training, validation) = (training_file(prefix), validation_file(prefix));
    let mut rng = Rng::new(seed);
    let mut train = Shuffler::new(&training, bound).map_err(|err| name(&training, err))?;
    let mut valid = Shuffler::new(&validation, bound / VALIDATION_STRIDE)
        .map_err(|err| name(&validation, err))?;

    let mut summary = Summary::default();
    let mut scores = ScoreTable::new();
    for path in inputs {
        let mut input = BufReader::new(File::open(path).map_err(|err| name(path, err))?);
        let games_before = summary.games;
        loop {
            let mut game = match GameRecord::read_from(&mut input) {
                Ok(Some(game)) => game,
                Ok(None) => break,
                Err(err) => {
                    let read = input.stream_position().unwrap_or(0);
                    let size = path.metadata().map_or(read, |data| data.len());
                    warn(&format!(
                        "{}: stopped after {} games ({err}), with {} bytes left unread",
                        path.display(),
                        summary.games - games_before,
                        size.saturating_sub(read),
                    ));
                    break;
                }
            };
            summary.games += 1;
            if end_at_bare_king(&mut game) {
                summary.settled += 1;
            }
            summary.game_results[2 - usize::from(game.result.half_points(Color::White))] += 1;
            let out = if summary.games % VALIDATION_STRIDE == 0 {
                &mut valid
            } else {
                &mut train
            };
            for (pos, mv, white_score) in game.positions() {
                summary.positions += 1;
                match rejection(&pos, mv, white_score) {
                    Some(Rejection::InCheck) => summary.in_check += 1,
                    Some(Rejection::NoisyMove) => summary.noisy += 1,
                    Some(Rejection::Mate) => summary.mates += 1,
                    None => {
                        let us = pos.side_to_move();
                        let score = match us {
                            Color::White => white_score,
                            Color::Black => -white_score,
                        };
                        let half_points = game.result.half_points(us);
                        summary.results[2 - usize::from(half_points)] += 1;
                        scores.add(score, half_points);
                        out.push(&pack(&pos, score, half_points), &mut rng)
                            .map_err(|err| name(&out.output, err))?;
                    }
                }
            }
        }
    }
    summary.training = train.finish(&mut rng).map_err(|err| name(&training, err))?;
    summary.validation = valid
        .finish(&mut rng)
        .map_err(|err| name(&validation, err))?;
    summary.best_scale = scores.best_scale();
    summary.best_error = scores.squared_error(summary.best_scale);
    summary.network_error = scores.squared_error(f64::from(SCALE));
    Ok(summary)
}

/// Cuts off the game where one side has only its king left and the other
/// enough to mate it, and makes it a win for the latter. Returns whether the
/// game was recorded with another result.
fn end_at_bare_king(game: &mut GameRecord) -> bool {
    let end = game
        .positions()
        .enumerate()
        .find_map(|(index, (pos, ..))| Some((index, endgame::winner(&pos)?)));
    let Some((index, winner)) = end else {
        return false;
    };
    let recorded = std::mem::replace(&mut game.result, GameResult::win_for(winner));
    game.moves.truncate(index);
    recorded != game.result
}

/// Why this position is not worth training on, if so.
fn rejection(pos: &Position, mv: Move, score: i16) -> Option<Rejection> {
    let noisy = match mv.kind() {
        MoveKind::EnPassant | MoveKind::Promotion(_) => true,
        // Castling "goes to" the square of its own rook.
        MoveKind::Castle => false,
        MoveKind::Normal | MoveKind::DoublePush => pos.piece_on(mv.to()).is_some(),
    };
    if !pos.checkers().is_empty() {
        Some(Rejection::InCheck)
    } else if noisy {
        Some(Rejection::NoisyMove)
    } else if score.unsigned_abs() >= MATE_SCORE {
        Some(Rejection::Mate)
    } else {
        None
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let share = |count: u64, total: u64| 100.0 * count as f64 / total.max(1) as f64;
        let kept = self.training + self.validation;
        let [white, draws, black] = self.game_results.map(|count| share(count, self.games));
        writeln!(
            f,
            "{} games: white {white:.1}% draws {draws:.1}% black {black:.1}%",
            self.games
        )?;
        writeln!(
            f,
            "{} of them reached a won ending without winning it, and count as won",
            self.settled
        )?;
        writeln!(f, "{} positions, of which", self.positions)?;
        for (label, count) in [
            ("in check", self.in_check),
            ("capture or promotion", self.noisy),
            ("mate score", self.mates),
            ("kept", kept),
        ] {
            let percent = share(count, self.positions);
            writeln!(f, "  {label:<21}{count:>12} {percent:5.1}%")?;
        }
        let [wins, draws, losses] = self.results.map(|count| share(count, kept));
        writeln!(
            f,
            "results of those kept, for the side to move: \
             won {wins:.1}% drawn {draws:.1}% lost {losses:.1}%"
        )?;
        writeln!(
            f,
            "{} positions for training, {} for validation",
            self.training, self.validation
        )?;
        write!(
            f,
            "scale that fits the results best: {:.0} (squared error {:.5}; {:.5} with the \
             network's {SCALE})",
            self.best_scale, self.best_error, self.network_error
        )
    }
}

/// Writes positions to a file in random order.
struct Shuffler {
    output: PathBuf,
    /// The temporary files.
    buckets: Vec<(PathBuf, BufWriter<File>)>,
}

impl Shuffler {
    /// Prepares to write up to `max_bytes` to `output`.
    fn new(output: &Path, max_bytes: u64) -> io::Result<Shuffler> {
        let count = max_bytes.div_ceil(BUCKET_BYTES).clamp(1, MAX_BUCKETS);
        let mut shuffler = Shuffler {
            output: output.to_path_buf(),
            buckets: Vec::new(),
        };
        for index in 0..count {
            let path = with_suffix(output, &format!(".{index}.tmp"));
            let file = File::create(&path)?;
            let writer = BufWriter::with_capacity(1 << 18, file);
            shuffler.buckets.push((path, writer));
        }
        Ok(shuffler)
    }

    fn push(&mut self, sample: &Sample, rng: &mut Rng) -> io::Result<()> {
        let bucket = rng.below(self.buckets.len());
        self.buckets[bucket].1.write_all(sample)
    }

    /// Writes the output file and removes the temporary ones. Returns the
    /// number of positions.
    fn finish(mut self, rng: &mut Rng) -> io::Result<u64> {
        let mut total = 0;
        let output = self.output.clone();
        write_whole(&output, |out| {
            while let Some((path, writer)) = self.buckets.pop() {
                drop(writer.into_inner().map_err(IntoInnerError::into_error)?);
                let result = (|| {
                    let mut file = File::open(&path)?;
                    let count = file.metadata()?.len() as usize / SAMPLE_BYTES;
                    let mut samples: Vec<Sample> = vec![[0; SAMPLE_BYTES]; count];
                    file.read_exact(samples.as_flattened_mut())?;
                    rng.shuffle(&mut samples);
                    total += count as u64;
                    out.write_all(samples.as_flattened())
                })();
                fs::remove_file(&path)?;
                result?;
            }
            Ok(())
        })?;
        Ok(total)
    }
}

impl Drop for Shuffler {
    /// Removes the temporary files that an error left behind.
    fn drop(&mut self) {
        for (path, _) in &self.buckets {
            let _ = fs::remove_file(path);
        }
    }
}

/// How often each score went with each result.
struct ScoreTable {
    /// For each score, from the lowest up, the losses, draws and wins.
    counts: Vec<[u64; 3]>,
}

impl ScoreTable {
    fn new() -> ScoreTable {
        ScoreTable {
            counts: vec![[0; 3]; 2 * usize::from(MATE_SCORE)],
        }
    }

    /// Counts a position. The score must be less than a mate's.
    fn add(&mut self, score: i16, half_points: u8) {
        let row = i32::from(score) + i32::from(MATE_SCORE);
        self.counts[row as usize][usize::from(half_points)] += 1;
    }

    /// The mean squared error of predicting the results from the scores with
    /// the logistic function, `scale` centipawns to a unit.
    fn squared_error(&self, scale: f64) -> f64 {
        let (mut error, mut total) = (0.0, 0);
        for (row, counts) in self.counts.iter().enumerate() {
            let score = row as f64 - f64::from(MATE_SCORE);
            let chances = 1.0 / (1.0 + (-score / scale).exp());
            for (&count, result) in counts.iter().zip([0.0, 0.5, 1.0]) {
                error += count as f64 * (chances - result) * (chances - result);
                total += count;
            }
        }
        error / total.max(1) as f64
    }

    /// The scale with the smallest error, by narrowing down the range that it
    /// must lie in.
    fn best_scale(&self) -> f64 {
        let (mut low, mut high) = (10.0, 5_000.0);
        while high - low > 0.1 {
            let third = (high - low) / 3.0;
            if self.squared_error(low + third) < self.squared_error(high - third) {
                high -= third;
            } else {
                low += third;
            }
        }
        (low + high) / 2.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::test_folder;
    use crate::sample::{score, sigmoid};

    use fishrod::movegen::legal_moves;
    use fishrod::notation::parse_move;
    use std::collections::HashMap;

    /// Games of random moves with random scores, some of them mate scores.
    fn random_games(count: usize, rng: &mut Rng) -> Vec<GameRecord> {
        let results = [
            GameResult::BlackWins,
            GameResult::Draw,
            GameResult::WhiteWins,
        ];
        let game = |_| {
            let start = Position::startpos();
            let (mut pos, mut moves) = (start, Vec::new());
            for _ in 0..80 {
                let legal = legal_moves(&pos);
                if legal.is_empty() {
                    break;
                }
                let mv = legal[rng.below(legal.len())];
                moves.push((mv, rng.below(22_000) as i16 - 11_000));
                pos = pos.make_move(mv);
            }
            GameRecord {
                start,
                result: results[rng.below(3)],
                moves,
            }
        };
        (0..count).map(game).collect()
    }

    /// How often each sample occurs.
    fn tally(samples: impl IntoIterator<Item = Sample>) -> HashMap<Sample, usize> {
        let mut tally = HashMap::new();
        for sample in samples {
            *tally.entry(sample).or_default() += 1;
        }
        tally
    }

    fn read(path: &Path) -> Vec<Sample> {
        let bytes = fs::read(path).unwrap();
        let (samples, rest) = bytes.as_chunks();
        assert!(rest.is_empty());
        samples.to_vec()
    }

    #[test]
    fn quiet_positions_are_kept_and_shuffled() {
        let folder = test_folder("prepare");
        let games = random_games(120, &mut Rng::new(1));
        let mut bytes = Vec::new();
        for game in &games {
            game.write_to(&mut bytes).unwrap();
        }
        // The second file ends in the middle of a game.
        let (first, second) = (folder.join("a.vf"), folder.join("b.vf"));
        fs::write(&first, &bytes).unwrap();
        fs::write(&second, &bytes[..50]).unwrap();
        let inputs = [first, second];

        let run = |prefix: &str, seed: u64| {
            let mut warnings = Vec::new();
            let prefix = folder.join(prefix);
            let warn = |text: &str| warnings.push(text.to_string());
            let summary = prepare(&prefix, &inputs, seed, warn).unwrap();
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            let training = read(&training_file(&prefix));
            let validation = read(&validation_file(&prefix));
            (summary, training, validation)
        };
        let (summary, training, validation) = run("one", 1);

        let mut expected = [Vec::new(), Vec::new()];
        let mut left_out = [0; 3];
        for (index, game) in games.iter().enumerate() {
            for (pos, mv, white_score) in game.positions() {
                let us = pos.side_to_move();
                let captures = !matches!(mv.kind(), MoveKind::Castle)
                    && (pos.occupied().contains(mv.to()) || mv.kind() == MoveKind::EnPassant);
                if !pos.checkers().is_empty() {
                    left_out[0] += 1;
                } else if captures || matches!(mv.kind(), MoveKind::Promotion(_)) {
                    left_out[1] += 1;
                } else if !(-9_999..=9_999).contains(&white_score) {
                    left_out[2] += 1;
                } else {
                    let sign = if us == Color::White { 1 } else { -1 };
                    let sample = pack(&pos, sign * white_score, game.result.half_points(us));
                    // Games 50 and 100 are for validation.
                    expected[usize::from(index == 49 || index == 99)].push(sample);
                }
            }
        }
        assert!(left_out.iter().all(|&count| count > 0));
        assert_eq!([summary.in_check, summary.noisy, summary.mates], left_out);
        assert_eq!(summary.games, 120);
        assert_eq!(summary.training, training.len() as u64);
        assert_eq!(summary.validation, validation.len() as u64);
        let kept = summary.training + summary.validation;
        assert_eq!(summary.positions, kept + left_out.iter().sum::<u64>());
        assert_eq!(summary.results.iter().sum::<u64>(), kept);
        assert_eq!(summary.game_results.iter().sum::<u64>(), 120);

        // The same positions, in another order.
        let [expected_training, expected_validation] = expected;
        assert_ne!(training, expected_training);
        assert_eq!(tally(training.clone()), tally(expected_training));
        assert_eq!(tally(validation), tally(expected_validation));

        // The seed decides the order, and no temporary files remain.
        let again = run("two", 1);
        assert_eq!((again.0, again.1), (summary, training.clone()));
        assert_ne!(run("three", 2).1, training);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2 + 3 * 2);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_won_ending_ends_the_game() {
        // The queen takes the last pawn, and then the engine shuffles until
        // the game is drawn.
        let start = Position::from_fen("8/8/4k3/8/8/2K5/7p/7Q w - - 0 1").unwrap();
        let play = |moves: &[&str]| {
            let mut pos = start;
            let mut played = Vec::new();
            for text in moves {
                let mv = parse_move(&pos, text, false).unwrap();
                played.push((mv, 900));
                pos = pos.make_move(mv);
            }
            GameRecord {
                start,
                result: GameResult::Draw,
                moves: played,
            }
        };
        let mut game = play(&["c3c4", "e6e5", "h1h2", "e5e4", "h2h1", "e4e5"]);
        assert!(end_at_bare_king(&mut game));
        assert_eq!(game.result, GameResult::WhiteWins);
        assert_eq!(game.moves, play(&["c3c4", "e6e5", "h1h2"]).moves);
        // Nothing is left to settle, nor in a game that never gets there.
        assert!(!end_at_bare_king(&mut game));
        let mut other = play(&["c3c4", "e6e5"]);
        assert!(!end_at_bare_king(&mut other));
        assert_eq!(other.result, GameResult::Draw);
    }

    #[test]
    fn many_buckets_lose_nothing() {
        let folder = test_folder("shuffler");
        let output = folder.join("out.bin");
        let mut rng = Rng::new(4);
        let mut shuffler = Shuffler::new(&output, 5 * BUCKET_BYTES).unwrap();
        assert_eq!(shuffler.buckets.len(), 5);
        let samples: Vec<Sample> = (0..200).map(|number| [number; SAMPLE_BYTES]).collect();
        for sample in &samples {
            shuffler.push(sample, &mut rng).unwrap();
        }
        assert_eq!(shuffler.finish(&mut rng).unwrap(), 200);
        let mut written = read(&output);
        assert_ne!(written, samples);
        written.sort_unstable();
        assert_eq!(written, samples);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_scale_behind_the_results_is_found() {
        // Results drawn with the chances that a scale of 320 gives.
        let mut rng = Rng::new(8);
        let mut table = ScoreTable::new();
        for _ in 0..200_000 {
            let score = rng.below(2_001) as i16 - 1_000;
            let won = rng.between(0.0, 1.0) < sigmoid(f32::from(score) / 320.0);
            table.add(score, 2 * u8::from(won));
        }
        let scale = table.best_scale();
        assert!((scale - 320.0).abs() < 10.0, "{scale}");
    }

    #[test]
    fn scores_are_the_side_to_moves() {
        let folder = test_folder("scores");
        let games = random_games(1, &mut Rng::new(2));
        let mut bytes = Vec::new();
        games[0].write_to(&mut bytes).unwrap();
        let input = folder.join("game.vf");
        fs::write(&input, &bytes).unwrap();
        let prefix = folder.join("out");
        prepare(&prefix, &[input], 1, |warning| panic!("{warning}")).unwrap();
        let mut scores: Vec<i16> = read(&training_file(&prefix)).iter().map(score).collect();
        let mut expected: Vec<i16> = games[0]
            .positions()
            .filter(|(pos, mv, score)| rejection(pos, *mv, *score).is_none())
            .map(|(pos, _, score)| match pos.side_to_move() {
                Color::White => score,
                Color::Black => -score,
            })
            .collect();
        scores.sort_unstable();
        expected.sort_unstable();
        assert_eq!(scores, expected);
        fs::remove_dir_all(&folder).unwrap();
    }
}

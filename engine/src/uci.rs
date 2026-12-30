//! The Universal Chess Interface (UCI): the text protocol through which a
//! chess GUI drives the engine. Commands arrive on standard input, one per
//! line; answers go to standard output.
//!
//! A search runs on its own thread, so the engine keeps reading commands
//! while it thinks: `isready` is answered at once, and `stop` ends the search,
//! which then prints its `bestmove`.

use std::fmt::Display;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::board::Position;
use crate::endgame;
use crate::movegen::legal_moves;
use crate::nnue::{evaluate, load_network};
use crate::play::{Style, with_think_time};
use crate::search::strength::Strength;
use crate::search::{
    Limits, MoveChoice, Report, SearchState, TranspositionTable, mate_in, search_together,
};
use crate::types::{Color, Move, MoveKind};

/// Default and largest `Hash`: the transposition table's size, in MiB.
const HASH_DEFAULT: u64 = 16;
const HASH_MAX: u64 = 65_536;
/// Largest `Threads`: how many threads search together. One by default.
const THREADS_MAX: u64 = 256;
/// Largest `MultiPV`: how many of the best moves an analysis shows. No position
/// has more moves.
const LINES_MAX: u64 = 218;
/// Default and largest `Move Overhead`, in milliseconds: time kept in hand
/// for the delay between the engine and the GUI's clock.
const MOVE_OVERHEAD_DEFAULT: u64 = 10;
const MOVE_OVERHEAD_MAX: u64 = 5_000;
/// Default and largest `Think Time`, in milliseconds; 0 turns it off. Off by
/// default, so that engine matches and rating lists get the engine's full
/// strength; about 4000 suits brisk games against people.
const THINK_TIME_DEFAULT: u64 = 0;
const THINK_TIME_MAX: u64 = 60_000;
/// Default and largest `Variety`, in centipawns; 0 turns it off. Off by
/// default for the same reason; about 10 suits games against people.
const VARIETY_DEFAULT: u32 = 0;
const VARIETY_MAX: u32 = 100;
/// Moves assumed to remain until the next time control when the GUI does
/// not say (`movestogo`).
const DEFAULT_MOVES_TO_GO: u64 = 20;

/// What the command loop does after a command.
#[derive(Debug, PartialEq, Eq)]
enum Flow {
    Continue,
    Quit,
}

/// The engine's state between commands. `W` is where the output goes:
/// standard output, or a buffer in tests.
struct Uci<W> {
    /// The position the next search starts from.
    position: Position,
    /// Keys of the earlier positions of the game since the last irreversible
    /// move, oldest first. Only these can repeat, so the search checks them
    /// for repetitions.
    history: Vec<u64>,
    /// Whether castling moves are written as "king takes rook" (`UCI_Chess960`).
    chess960: bool,
    /// `Move Overhead`, in milliseconds.
    move_overhead: u64,
    /// `Think Time`, in milliseconds: how long a move may take at most, for
    /// brisk games against people. 0 means the clock alone decides.
    think_time: u64,
    /// `Variety`, in centipawns: in the first `VARIETY_MOVES` moves of a
    /// game, the move played is drawn from those within this much of the
    /// best, so that games do not all open alike. 0 turns it off.
    variety: u32,
    /// `MultiPV`: how many of the best moves to show, each with its line.
    lines: usize,
    /// `UCI_LimitStrength`: play at the strength set by `UCI_Elo`.
    limit_strength: bool,
    /// `UCI_Elo`.
    elo: u32,
    /// `GameLog`: the file each move is recorded in, if any.
    game_log: Option<PathBuf>,
    /// Kept from one search to the next for the whole game; shared with the
    /// search thread.
    tt: Arc<TranspositionTable>,
    /// Likewise, one state for each of the `Threads`; locked by the search
    /// while it runs.
    states: Arc<Mutex<Vec<SearchState>>>,
    /// Shared with the search thread, which prints its own lines.
    out: Arc<Mutex<W>>,
    /// The running or finished search that has not been waited for yet.
    search: Option<SearchThread>,
}

/// A search running on its own thread.
struct SearchThread {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
    /// Whether the search has no limit and runs until `stop`.
    unbounded: bool,
}

/// Reads commands from standard input until `quit` or the end of the input.
///
/// `quit` stops a running search at once. At the end of the input a search
/// with a limit still finishes and prints its move, which makes piping
/// commands into the engine by hand work; one without a limit is stopped.
pub fn run() -> io::Result<()> {
    serve(io::stdin().lock(), io::stdout())
}

/// `run`, for any input and output.
fn serve<W: Write + Send + 'static>(mut input: impl BufRead, out: W) -> io::Result<()> {
    let mut uci = Uci::new(out);
    let mut line = Vec::new();
    // Read as bytes: a GUI may send a file name in another encoding than
    // UTF-8. Then that one command fails, not the engine.
    while input.read_until(b'\n', &mut line)? > 0 {
        let flow = uci.handle(&String::from_utf8_lossy(&line));
        line.clear();
        match flow {
            Ok(Flow::Continue) => {}
            Ok(Flow::Quit) => {
                uci.stop_search();
                return Ok(());
            }
            Err(err) => {
                uci.stop_search();
                return Err(err);
            }
        }
    }
    if uci.search.as_ref().is_some_and(|search| search.unbounded) {
        uci.stop_search();
    } else {
        uci.wait_for_search();
    }
    Ok(())
}

/// Writes one line and flushes it, so the GUI sees it at once.
fn write_line<W: Write>(out: &Mutex<W>, line: impl Display) -> io::Result<()> {
    // A thread that panicked while printing leaves the lock poisoned; the
    // output itself is still usable.
    let mut out = out.lock().unwrap_or_else(PoisonError::into_inner);
    writeln!(out, "{line}")?;
    out.flush()
}

impl<W: Write + Send + 'static> Uci<W> {
    fn new(out: W) -> Uci<W> {
        Uci {
            position: Position::startpos(),
            history: Vec::new(),
            chess960: false,
            move_overhead: MOVE_OVERHEAD_DEFAULT,
            think_time: THINK_TIME_DEFAULT,
            variety: VARIETY_DEFAULT,
            lines: 1,
            limit_strength: false,
            elo: Strength::DEFAULT_ELO,
            game_log: None,
            tt: Arc::new(
                TranspositionTable::new(HASH_DEFAULT as usize)
                    .expect("the default hash table fits in memory"),
            ),
            states: Arc::new(Mutex::new(vec![SearchState::new()])),
            out: Arc::new(Mutex::new(out)),
            search: None,
        }
    }

    fn say(&self, line: impl Display) -> io::Result<()> {
        write_line(&self.out, line)
    }

    fn states(&self) -> MutexGuard<'_, Vec<SearchState>> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Carries out one command line.
    fn handle(&mut self, line: &str) -> io::Result<Flow> {
        let line = line.trim();
        let (command, args) = match line.split_once(char::is_whitespace) {
            Some((command, args)) => (command, args.trim()),
            None => (line, ""),
        };
        match command {
            "" => {}
            "uci" => self.identify()?,
            "isready" => self.say("readyok")?,
            "ucinewgame" => {
                self.stop_search();
                self.position = Position::startpos();
                self.history.clear();
                self.tt.clear();
                self.states().iter_mut().for_each(SearchState::clear);
            }
            "position" => {
                self.stop_search();
                if let Err(err) = self.set_position(args) {
                    self.say(format_args!("info string {err}"))?;
                }
            }
            "setoption" => {
                self.stop_search();
                if let Err(err) = self.set_option(args) {
                    self.say(format_args!("info string {err}"))?;
                }
            }
            "go" => self.go(args)?,
            "stop" => self.stop_search(),
            // Not part of UCI: shows the current position, for debugging by hand.
            "d" => {
                let score =
                    endgame::score(&self.position).unwrap_or_else(|| evaluate(&self.position));
                let white_view = match self.position.side_to_move() {
                    Color::White => score,
                    Color::Black => -score,
                };
                self.say(format_args!(
                    "{}\nKey: {:016x}\nEval: {white_view:+} cp (white's point of view)",
                    self.position,
                    self.position.key()
                ))?;
            }
            "quit" => return Ok(Flow::Quit),
            _ => self.say(format_args!("info string unknown command '{command}'"))?,
        }
        Ok(Flow::Continue)
    }

    /// Answers `uci`: the engine's name, its options and `uciok`.
    fn identify(&self) -> io::Result<()> {
        self.say(format_args!("id name {} {}", crate::NAME, crate::VERSION))?;
        self.say(format_args!("id author {}", crate::AUTHOR))?;
        self.say(format_args!(
            "option name Hash type spin default {HASH_DEFAULT} min 1 max {HASH_MAX}"
        ))?;
        self.say(format_args!(
            "option name Threads type spin default 1 min 1 max {THREADS_MAX}"
        ))?;
        self.say(format_args!(
            "option name Move Overhead type spin default {MOVE_OVERHEAD_DEFAULT} min 0 max {MOVE_OVERHEAD_MAX}"
        ))?;
        self.say(format_args!(
            "option name Think Time type spin default {THINK_TIME_DEFAULT} min 0 max {THINK_TIME_MAX}"
        ))?;
        self.say(format_args!(
            "option name Variety type spin default {VARIETY_DEFAULT} min 0 max {VARIETY_MAX}"
        ))?;
        self.say(format_args!(
            "option name MultiPV type spin default 1 min 1 max {LINES_MAX}"
        ))?;
        self.say("option name UCI_Chess960 type check default false")?;
        self.say("option name UCI_LimitStrength type check default false")?;
        self.say(format_args!(
            "option name UCI_Elo type spin default {} min {} max {}",
            Strength::DEFAULT_ELO,
            Strength::MIN_ELO,
            Strength::LARGEST_SETTING
        ))?;
        self.say("option name EvalFile type string default <empty>")?;
        self.say("option name GameLog type string default <empty>")?;
        self.say("uciok")
    }

    /// `go`: starts a search of the current position on its own thread. The
    /// search prints an `info` line per completed iteration, then `bestmove`.
    fn go(&mut self, args: &str) -> io::Result<()> {
        self.stop_search();
        let (command, complaints) = GoCommand::parse(args);
        for complaint in complaints {
            self.say(format_args!("info string {complaint}"))?;
        }
        let mut chosen = Vec::new();
        for text in &command.searchmoves {
            match parse_move(&self.position, text, self.chess960) {
                Some(mv) => chosen.push(mv),
                None => self.say(format_args!("info string illegal or unknown move '{text}'"))?,
            }
        }
        let clock_limits = command.limits(
            self.position.side_to_move(),
            self.move_overhead,
            self.think_time,
        );
        let style = Style {
            elo: self.limit_strength.then_some(self.elo),
            variety: self.variety,
        };
        let plan = style.plan(&self.position, clock_limits, command.infinite);
        let shown = self.lines;
        let limits = Limits {
            lines: plan.limits.lines.max(shown),
            only: MoveChoice::of(&self.position, &chosen),
            ..plan.limits
        };

        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let out = Arc::clone(&self.out);
        let position = self.position;
        let history = self.history.clone();
        let chess960 = self.chess960;
        let game_log = self.game_log.clone();
        let tt = Arc::clone(&self.tt);
        let states = Arc::clone(&self.states);
        // The levels of reduced strength were measured with one thread.
        let alone = self.limit_strength;
        let infinite = command.infinite;
        let unbounded = infinite
            || (limits.depth.is_none() && limits.nodes.is_none() && limits.hard_time.is_none());
        let handle = thread::spawn(move || {
            // If the output is gone, so is the GUI: there is no one left to
            // tell, so write errors are ignored here.
            let start = Instant::now();
            let mut states = states.lock().unwrap_or_else(PoisonError::into_inner);
            let threads = if alone { 1 } else { states.len() };
            let report = |report: &Report| {
                // Lines that are only there to choose a move from (`Variety`)
                // are nobody's business.
                if report.line.is_some_and(|line| line > shown) {
                    return;
                }
                let report = Report {
                    line: report.line.filter(|_| shown > 1),
                    ..*report
                };
                let _ = write_line(&out, info_line(&report, tt.hashfull(), chess960));
            };
            let outcome = search_together(
                &position,
                &history,
                limits,
                &tt,
                &mut states[..threads],
                &thread_stop,
                report,
            );
            drop(states);
            let time = start.elapsed();
            // Seeded from the clock, so that games differ.
            let played = plan.pick(&outcome, position.key() ^ clock_seed());
            // After `go infinite` the GUI expects `bestmove` only once it has
            // sent `stop`, even if the search ends by itself.
            if infinite {
                while !thread_stop.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            // "0000" is the UCI null move, for a position without legal moves.
            let best = played.map_or_else(|| "0000".to_string(), |mv| mv.to_uci(chess960));
            if let Some(path) = &game_log {
                let entry = format!(
                    "{};{best};{};{};{};{}",
                    position.to_fen(),
                    score_text(outcome.score),
                    outcome.depth,
                    outcome.nodes,
                    time.as_millis()
                );
                if let Err(err) = append_line(path, &entry) {
                    let _ = write_line(
                        &out,
                        format_args!("info string cannot write the game log: {err}"),
                    );
                }
            }
            let _ = write_line(&out, format_args!("bestmove {best}"));
        });
        self.search = Some(SearchThread {
            stop,
            handle,
            unbounded,
        });
        Ok(())
    }

    /// Stops the search, if one is running, and waits until it has printed
    /// its `bestmove`.
    fn stop_search(&mut self) {
        if let Some(search) = self.search.take() {
            search.stop.store(true, Ordering::Relaxed);
            Self::join(search.handle);
        }
    }

    /// Waits for a search to end by itself.
    fn wait_for_search(&mut self) {
        if let Some(search) = self.search.take() {
            Self::join(search.handle);
        }
    }

    fn join(handle: JoinHandle<()>) {
        // A panic in the search is a bug: pass it on rather than hide it.
        if let Err(panic) = handle.join() {
            std::panic::resume_unwind(panic);
        }
    }

    /// `position [startpos | fen <fen>] [moves <move>...]`.
    ///
    /// An invalid FEN leaves the current position unchanged. An illegal move
    /// keeps the position reached before it and is reported.
    fn set_position(&mut self, args: &str) -> Result<(), String> {
        let mut tokens = args.split_whitespace();
        let mut pos = match tokens.next() {
            Some("startpos") => match tokens.next() {
                None | Some("moves") => Position::startpos(),
                Some(other) => return Err(format!("expected 'moves', found '{other}'")),
            },
            Some("fen") => {
                // The FEN runs up to the word "moves", which is consumed here too.
                let fen: Vec<&str> = tokens.by_ref().take_while(|&t| t != "moves").collect();
                Position::from_fen(&fen.join(" ")).map_err(|err| format!("invalid FEN: {err}"))?
            }
            _ => return Err("expected 'position startpos' or 'position fen <fen>'".to_string()),
        };

        let mut history = Vec::new();
        let mut result = Ok(());
        for text in tokens {
            let Some(mv) = parse_move(&pos, text, self.chess960) else {
                result = Err(format!("illegal or unknown move '{text}'"));
                break;
            };
            history.push(pos.key());
            pos = pos.make_move(mv);
            // After a capture or a pawn move no earlier position can come back.
            if pos.halfmove_clock() == 0 {
                history.clear();
            }
        }
        self.position = pos;
        self.history = history;
        result
    }

    /// `setoption name <name> [value <value>]`. Option names may contain spaces.
    fn set_option(&mut self, args: &str) -> Result<(), String> {
        let mut tokens = args.split_whitespace();
        if tokens.next() != Some("name") {
            return Err("expected 'setoption name <name> [value <value>]'".to_string());
        }
        let name = tokens
            .by_ref()
            .take_while(|&t| t != "value")
            .collect::<Vec<_>>()
            .join(" ");
        let value = tokens.collect::<Vec<_>>().join(" ");

        match name.to_ascii_lowercase().as_str() {
            // A new, empty table; the old one stays if the memory is not there.
            "hash" => {
                let megabytes = parse_spin(&value, 1, HASH_MAX)? as usize;
                let table = TranspositionTable::new(megabytes)
                    .map_err(|_| format!("cannot allocate {megabytes} MiB for the hash table"))?;
                self.tt = Arc::new(table);
            }
            "threads" => {
                let threads = parse_spin(&value, 1, THREADS_MAX)? as usize;
                self.states().resize_with(threads, SearchState::new);
            }
            "move overhead" => self.move_overhead = parse_spin(&value, 0, MOVE_OVERHEAD_MAX)?,
            "think time" => self.think_time = parse_spin(&value, 0, THINK_TIME_MAX)?,
            "variety" => self.variety = parse_spin(&value, 0, VARIETY_MAX.into())? as u32,
            "multipv" => self.lines = parse_spin(&value, 1, LINES_MAX)? as usize,
            "uci_chess960" => self.chess960 = parse_check(&value)?,
            "uci_limitstrength" => self.limit_strength = parse_check(&value)?,
            "uci_elo" => {
                let largest = Strength::LARGEST_SETTING.into();
                let elo = parse_spin(&value, Strength::MIN_ELO.into(), largest)?;
                self.elo = elo as u32;
            }
            // Everything starts afresh with the new network: scores from
            // the old one do not fit.
            "evalfile" => {
                load_network(parse_path(&value).as_deref())
                    .map_err(|err| format!("cannot use the network '{value}': {err}"))?;
                self.tt.clear();
                self.states().iter_mut().for_each(|state| {
                    *state = SearchState::new();
                });
            }
            "gamelog" => self.game_log = parse_path(&value),
            _ => return Err(format!("unknown option '{name}'")),
        }
        Ok(())
    }
}

/// The parameters of a `go` command.
#[derive(Debug, Default)]
struct GoCommand {
    depth: Option<u32>,
    nodes: Option<u64>,
    /// Exact time for this move, in milliseconds.
    movetime: Option<u64>,
    /// Time left on each clock (white, black), in milliseconds.
    time: [Option<u64>; 2],
    /// Increment per move for each side, in milliseconds.
    increment: [Option<u64>; 2],
    movestogo: Option<u64>,
    infinite: bool,
    /// The only moves to look at, as written; all of them if there are none.
    searchmoves: Vec<String>,
}

impl GoCommand {
    /// Reads the parameters; unknown ones (such as `ponder`) are skipped.
    /// Returns them with complaints about numbers that cannot be read. Those
    /// count as zero, so that the engine still answers with a move, and soon.
    fn parse(args: &str) -> (GoCommand, Vec<String>) {
        let mut go = GoCommand::default();
        let mut complaints = Vec::new();
        let mut tokens = args.split_whitespace().peekable();
        // Whether the moves of `searchmoves` are being listed.
        let mut listing = false;
        while let Some(token) = tokens.next() {
            let mut number = || {
                let number = tokens.peek().and_then(|text| parse_number(text));
                match number {
                    Some(_) => drop(tokens.next()),
                    None => complaints.push(format!("'{token}' needs a whole number")),
                }
                number
            };
            match token {
                "depth" => {
                    let depth = number().unwrap_or(0);
                    go.depth = Some(depth.try_into().unwrap_or(u32::MAX));
                }
                "nodes" => go.nodes = Some(number().unwrap_or(0)),
                "movetime" => go.movetime = Some(number().unwrap_or(0)),
                "wtime" => go.time[0] = Some(number().unwrap_or(0)),
                "btime" => go.time[1] = Some(number().unwrap_or(0)),
                "winc" => go.increment[0] = Some(number().unwrap_or(0)),
                "binc" => go.increment[1] = Some(number().unwrap_or(0)),
                "movestogo" => go.movestogo = number(),
                "infinite" => go.infinite = true,
                "searchmoves" => {}
                _ if listing => {
                    go.searchmoves.push(token.to_string());
                    continue;
                }
                _ => {}
            }
            listing = token == "searchmoves";
        }
        (go, complaints)
    }

    /// The search limits for side `us`, keeping `overhead` milliseconds in
    /// hand. Under a clock, `think` milliseconds (`Think Time`, 0 for none)
    /// shorten the time spent per move; a fixed move time is used as given.
    /// Without any limit (a bare `go`) the search runs until `stop`.
    fn limits(&self, us: Color, overhead: u64, think: u64) -> Limits {
        let mut limits = Limits {
            depth: self.depth,
            nodes: self.nodes,
            ..Limits::default()
        };
        if self.infinite {
            return limits;
        }
        let millis = Duration::from_millis;
        if let Some(movetime) = self.movetime {
            let time = millis(movetime.saturating_sub(overhead).max(1));
            limits.soft_time = Some(time);
            limits.hard_time = Some(time);
        } else if let Some(left) = self.time[us.index()] {
            // Spread the clock over the moves still to play, and spend most
            // of each increment as it comes in.
            let available = left.saturating_sub(overhead).max(1);
            let increment = self.increment[us.index()].unwrap_or(0);
            let moves_to_go = self.movestogo.unwrap_or(DEFAULT_MOVES_TO_GO).max(1);
            let target = (available / moves_to_go).saturating_add(increment.saturating_mul(3) / 4);
            // A hard stop at three times the target, but never past half of
            // the clock; no new iteration after half the target.
            let hard = target.saturating_mul(3).min(available / 2).max(1);
            let soft = (target / 2).min(hard);
            limits.soft_time = Some(millis(soft));
            limits.hard_time = Some(millis(hard));
            if think > 0 {
                limits = with_think_time(limits, millis(think));
            }
        }
        limits
    }
}

/// Finds the legal move written as `text` in UCI notation.
///
/// Castling is accepted in both notations, as the king's own move (`e1g1`) or
/// as the king taking its rook (`e1h1`); the one `chess960` selects is tried
/// first.
pub fn parse_move(pos: &Position, text: &str, chess960: bool) -> Option<Move> {
    let text = text.to_ascii_lowercase();
    let moves = legal_moves(pos);
    let written_as = |mv: &&Move, chess960: bool| mv.to_uci(chess960) == text;
    moves
        .iter()
        .find(|mv| written_as(mv, chess960))
        .or_else(|| {
            moves
                .iter()
                .find(|mv| mv.kind() == MoveKind::Castle && written_as(mv, !chess960))
        })
        .copied()
}

/// Reads the number that follows a `go` parameter. Anything below zero counts
/// as zero: some GUIs send a clock that has run out as a negative one.
fn parse_number(text: &str) -> Option<u64> {
    let number: i128 = text.parse().ok()?;
    Some(number.clamp(0, u64::MAX.into()) as u64)
}

/// A score as UCI writes it: `cp <centipawns>` or `mate <moves>`.
fn score_text(score: i32) -> String {
    match mate_in(score) {
        Some(moves) => format!("mate {moves}"),
        None => format!("cp {score}"),
    }
}

/// Appends one line to the file at `path`, creating the file if needed.
fn append_line(path: &Path, line: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{line}")
}

/// A seed that differs from one call to the next, taken from the clock.
fn clock_seed() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as u64)
}

/// The `info` line for a completed iteration. `hashfull` is how full the
/// transposition table is, in permille.
fn info_line(report: &Report, hashfull: usize, chess960: bool) -> String {
    let millis = report.time.as_millis();
    let nps = u128::from(report.nodes) * 1000 / millis.max(1);
    let score = score_text(report.score);
    let pv: Vec<String> = report.pv.iter().map(|mv| mv.to_uci(chess960)).collect();
    let line = report
        .line
        .map_or(String::new(), |line| format!(" multipv {line}"));
    format!(
        "info depth {}{line} score {score} nodes {} nps {nps} hashfull {hashfull} time {millis} pv {}",
        report.depth,
        report.nodes,
        pv.join(" ")
    )
}

/// Parses the value of a `spin` option, which must lie in `min..=max`.
fn parse_spin(value: &str, min: u64, max: u64) -> Result<u64, String> {
    let number: u64 = value
        .parse()
        .map_err(|_| format!("'{value}' is not a whole number"))?;
    if (min..=max).contains(&number) {
        Ok(number)
    } else {
        Err(format!("{number} is outside {min}..={max}"))
    }
}

/// Reads the value of a string option that names a file: none if it is empty
/// or the "<empty>" placeholder.
fn parse_path(value: &str) -> Option<PathBuf> {
    (!value.is_empty() && value != "<empty>").then(|| PathBuf::from(value))
}

/// Parses the value of a `check` option: `true` or `false`.
fn parse_check(value: &str) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("'{value}' is not true or false")),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// Everything the engine has printed so far.
    fn output(uci: &Uci<Vec<u8>>) -> String {
        String::from_utf8(uci.out.lock().unwrap().clone()).unwrap()
    }

    /// Feeds the command lines to a fresh engine, lets a search started by
    /// them finish, and returns the engine with its output.
    fn session(commands: &str) -> (Uci<Vec<u8>>, String) {
        let mut uci = Uci::new(Vec::new());
        for line in commands.lines() {
            if uci.handle(line).unwrap() == Flow::Quit {
                break;
            }
        }
        uci.wait_for_search();
        let out = output(&uci);
        (uci, out)
    }

    #[test]
    fn handshake() {
        let (_, out) = session("uci\nisready");
        assert!(out.starts_with("id name Fishrod "));
        assert!(out.contains("\noption name Move Overhead type spin default 10 min 0 max 5000\n"));
        assert!(out.contains("\noption name Think Time type spin default 0 min 0 max 60000\n"));
        assert!(out.contains("\noption name Variety type spin default 0 min 0 max 100\n"));
        assert!(out.contains("\noption name MultiPV type spin default 1 min 1 max 218\n"));
        assert!(out.contains("\noption name UCI_Chess960 type check default false\n"));
        assert!(out.contains("\noption name UCI_LimitStrength type check default false\n"));
        // Builds for tuning also take settings that spell out nodes and margin.
        let largest = if cfg!(feature = "tune") {
            u32::MAX
        } else {
            2300
        };
        let elo = format!("\noption name UCI_Elo type spin default 1500 min 500 max {largest}\n");
        assert!(out.contains(&elo));
        assert!(out.contains("\noption name GameLog type string default <empty>\n"));
        assert!(out.ends_with("uciok\nreadyok\n"));
    }

    #[test]
    fn limited_strength_searches_little_but_takes_a_mate() {
        let weakest = "setoption name UCI_LimitStrength value true\n\
                       setoption name UCI_Elo value 500\n";
        let (_, out) = session(&format!(
            "{weakest}position startpos\ngo wtime 10000 btime 10000"
        ));
        let nodes: Vec<u64> = out
            .lines()
            .filter_map(|line| line.split(" nodes ").nth(1))
            .map(|rest| rest.split(' ').next().unwrap().parse().unwrap())
            .collect();
        assert!(
            !nodes.is_empty() && nodes.iter().all(|&n| n <= 1_000),
            "{out}"
        );
        assert!(
            out.lines().last().unwrap().starts_with("bestmove "),
            "{out}"
        );

        // A mate scores far beyond any margin, so even the weakest setting plays it.
        let (_, out) = session(&format!(
            "{weakest}position fen 6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1\ngo depth 5"
        ));
        assert!(out.ends_with("bestmove a1a8\n"), "{out}");
    }

    #[test]
    fn game_log_records_each_move() {
        let path = std::env::temp_dir().join(format!("fishrod-gamelog-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // Like a GUI, wait for each move before sending the next position:
        // a new `position` would stop the running search.
        let mut uci = Uci::new(Vec::new());
        uci.handle(&format!("setoption name GameLog value {}", path.display()))
            .unwrap();
        for position in ["position startpos", "position startpos moves e2e4"] {
            uci.handle(position).unwrap();
            uci.handle("go depth 2").unwrap();
            uci.wait_for_search();
        }
        assert_eq!(uci.game_log.as_deref(), Some(path.as_path()));
        let log = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        let fields: Vec<&str> = lines[0].split(';').collect();
        assert_eq!(fields[0], Position::STARTPOS_FEN);
        assert_eq!(fields[3], "2");
        assert!(fields[2].starts_with("cp "));
        assert!(
            lines[1].starts_with("rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1;")
        );

        let (uci, _) =
            session("setoption name GameLog value x.txt\nsetoption name GameLog value <empty>");
        assert_eq!(uci.game_log, None);
    }

    #[test]
    fn position_with_moves() {
        let (uci, out) = session("position startpos moves e2e4 e7e5 g1f3");
        assert_eq!(out, "");
        assert_eq!(
            uci.position.to_fen(),
            "rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2"
        );
        // e7e5 was a pawn move, so only the position before g1f3 can repeat.
        assert_eq!(uci.history.len(), 1);

        let (uci, _) = session("position fen 4k3/8/8/8/8/8/8/R3K2R w KQ - 0 1 moves e1c1");
        assert_eq!(uci.position.to_fen(), "4k3/8/8/8/8/8/8/2KR3R b - - 1 1");
        let (uci, _) = session("position fen 4k3/8/8/8/8/8/8/R3K2R w KQ - 0 1");
        assert!(uci.history.is_empty());
    }

    #[test]
    fn repeated_positions_stay_in_the_history() {
        let (uci, _) = session("position startpos moves g1f3 g8f6 f3g1 f6g8");
        let start = Position::startpos().key();
        assert_eq!(uci.position.key(), start);
        assert_eq!(uci.history.len(), 4);
        assert_eq!(uci.history[0], start);
    }

    #[test]
    fn castling_is_read_in_both_notations() {
        let fen = "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1";
        for chess960 in [false, true] {
            for mv in ["e1g1", "e1h1"] {
                let mut uci = Uci::new(Vec::new());
                uci.chess960 = chess960;
                uci.set_position(&format!("fen {fen} moves {mv}")).unwrap();
                assert_eq!(uci.position.to_fen(), "r3k2r/8/8/8/8/8/8/R4RK1 b kq - 1 1");
            }
        }
        // Chess960: king f1, rook h1. "f1g1" is a plain king step here, while
        // castling is written "f1h1".
        let (uci, _) = session(
            "setoption name UCI_Chess960 value true\n\
             position fen 4k3/8/8/8/8/8/8/5K1R w H - 0 1 moves f1g1",
        );
        assert_eq!(uci.position.to_fen(), "4k3/8/8/8/8/8/8/6KR b - - 1 1");
        let (uci, _) = session(
            "setoption name UCI_Chess960 value true\n\
             position fen 4k3/8/8/8/8/8/8/5K1R w H - 0 1 moves f1h1",
        );
        assert_eq!(uci.position.to_fen(), "4k3/8/8/8/8/8/8/5RK1 b - - 1 1");
    }

    #[test]
    fn promotions_are_read() {
        let (uci, _) = session("position fen 4k3/P7/8/8/8/8/8/4K3 w - - 0 1 moves a7a8n");
        assert_eq!(uci.position.to_fen(), "N3k3/8/8/8/8/8/8/4K3 b - - 0 1");
    }

    #[test]
    fn bad_input_is_reported() {
        // The illegal move and everything after it are dropped.
        let (uci, out) = session("position startpos moves e2e4 e2e5 d7d5");
        assert_eq!(
            uci.position.to_fen(),
            "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1"
        );
        assert_eq!(out, "info string illegal or unknown move 'e2e5'\n");

        // An invalid FEN leaves the position alone.
        let (uci, out) = session("position startpos moves e2e4\nposition fen nonsense");
        assert_eq!(uci.position.side_to_move(), Color::Black);
        assert!(out.starts_with("info string invalid FEN"));

        let (_, out) = session("position\nfoo bar");
        assert_eq!(
            out,
            "info string expected 'position startpos' or 'position fen <fen>'\n\
             info string unknown command 'foo'\n"
        );
    }

    #[test]
    fn go_always_ends_with_a_move() {
        let start = Instant::now();
        for (args, complaint) in [
            // A clock below zero is one that has run out.
            ("wtime -50 btime 1000", None),
            ("movetime -1", None),
            // The next parameter is not taken for the missing number.
            ("wtime btime 1000", Some("'wtime' needs a whole number")),
            ("depth x", Some("'depth' needs a whole number")),
            ("nodes", Some("'nodes' needs a whole number")),
            (
                "wtime 100 movestogo ?",
                Some("'movestogo' needs a whole number"),
            ),
            // More than any search could use up.
            ("depth 99999999999999999999 movetime 20", None),
            ("wtime 20 winc 18446744073709551615", None),
        ] {
            let (_, out) = session(&format!("go {args}"));
            assert!(out.contains("bestmove "), "{args}: {out}");
            let said = out
                .lines()
                .find_map(|line| line.strip_prefix("info string "));
            assert_eq!(said, complaint, "{args}");
        }
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn search_can_be_limited_to_some_moves() {
        let (_, out) = session("go searchmoves a2a3 h2h4 depth 4");
        let mv = out.lines().last().unwrap().strip_prefix("bestmove ");
        assert!(matches!(mv, Some("a2a3" | "h2h4")), "{out}");
        // No more lines than there are moves to look at.
        let (_, out) = session("setoption name MultiPV value 5\ngo depth 3 searchmoves a2a3 h2h4");
        assert_eq!(out.matches("info depth 3 ").count(), 2, "{out}");
        // Illegal ones are reported; with none left, all moves count.
        let (_, out) = session("go searchmoves e2e5 depth 4");
        assert!(out.starts_with("info string illegal or unknown move 'e2e5'\n"));
        assert!(!out.contains("bestmove e2e5"));
        assert!(out.lines().last().unwrap().starts_with("bestmove "));
    }

    #[test]
    fn other_encodings_do_not_stop_the_engine() {
        /// An output that can be read afterwards.
        #[derive(Clone, Default)]
        struct Shared(Arc<Mutex<Vec<u8>>>);
        impl Write for Shared {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().write(bytes)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let out = Shared::default();
        // A path as Windows-1254 writes it.
        let input = b"setoption name EvalFile value C:/\xDEah/a.nnue\r\nisready\r\nquit\r\n";
        serve(&input[..], out.clone()).unwrap();
        let out = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        assert!(
            out.starts_with("info string cannot use the network"),
            "{out}"
        );
        assert!(out.ends_with("readyok\n"), "{out}");
    }

    #[test]
    fn options() {
        let (uci, out) = session(
            "setoption name UCI_Chess960 value true\n\
             setoption name Hash value 64\n\
             setoption name Threads value 3\n\
             setoption name Move Overhead value 50",
        );
        assert!(uci.chess960);
        assert_eq!(uci.states().len(), 3);
        assert_eq!(uci.move_overhead, 50);
        // 64 MiB of 8-byte entries.
        assert_eq!(uci.tt.capacity(), 64 << 17);
        assert_eq!(out, "");

        let (_, out) = session(
            "setoption name Threads value 257\n\
             setoption name Hash value 0\n\
             setoption name Ponder value true\n\
             setoption name UCI_Chess960 value maybe",
        );
        assert_eq!(
            out,
            "info string 257 is outside 1..=256\n\
             info string 0 is outside 1..=65536\n\
             info string unknown option 'Ponder'\n\
             info string 'maybe' is not true or false\n"
        );
    }

    #[test]
    fn a_network_can_be_loaded_from_a_file() {
        // The built-in network's own file: nothing changes for other tests.
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/net/fishrod.nnue");
        let (_, out) = session(&format!("setoption name EvalFile value {file}\ngo depth 2"));
        assert!(!out.contains("info string"), "{out}");
        assert!(out.contains("bestmove "));
        // Without a path, the built-in network is used again.
        let (_, out) = session("setoption name EvalFile value <empty>");
        assert_eq!(out, "");
        // Something else is refused, and the engine plays on.
        let other = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        for file in ["nowhere.nnue", other] {
            let (_, out) = session(&format!("setoption name EvalFile value {file}\ngo depth 2"));
            assert!(
                out.starts_with("info string cannot use the network"),
                "{out}"
            );
            assert!(out.contains("bestmove "));
        }
    }

    #[test]
    fn go_prints_info_and_bestmove() {
        let (_, out) = session("position startpos\ngo depth 3");
        assert!(out.starts_with("info depth 1 score cp "), "{out}");
        assert!(out.contains("\ninfo depth 3 score cp "), "{out}");
        let last = out.lines().last().unwrap();
        assert!(last.starts_with("bestmove ") && last.len() == "bestmove e2e4".len());

        let (_, out) = session("position fen 6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1\ngo depth 3");
        assert!(out.contains(" score mate 1 "), "{out}");
        assert!(out.ends_with("bestmove a1a8\n"), "{out}");

        // No legal move: the null move.
        let (_, out) = session("position fen 7k/5Q2/6K1/8/8/8/8/8 b - - 0 1\ngo depth 2");
        assert_eq!(out, "bestmove 0000\n");
    }

    #[test]
    fn infinite_search_waits_for_stop_and_still_answers_isready() {
        let mut uci = Uci::new(Vec::new());
        uci.handle("position startpos").unwrap();
        uci.handle("go infinite").unwrap();
        uci.handle("isready").unwrap();
        thread::sleep(Duration::from_millis(50));
        assert!(output(&uci).contains("readyok\n"));
        assert!(!output(&uci).contains("bestmove"));

        uci.handle("stop").unwrap();
        let out = output(&uci);
        assert!(
            out.lines().last().unwrap().starts_with("bestmove "),
            "{out}"
        );
        assert_eq!(out.matches("bestmove").count(), 1);
    }

    #[test]
    fn an_analysis_can_show_several_lines() {
        let (_, out) = session("setoption name MultiPV value 3\nposition startpos\ngo depth 5");
        let last: Vec<&str> = out
            .lines()
            .filter(|line| line.starts_with("info depth 5 "))
            .collect();
        assert_eq!(last.len(), 3, "{out}");
        let mut moves = Vec::new();
        for (index, line) in last.iter().enumerate() {
            let number = format!("info depth 5 multipv {} score cp ", index + 1);
            assert!(line.starts_with(&number), "{line}");
            let pv = line.split(" pv ").nth(1).unwrap();
            moves.push(pv.split(' ').next().unwrap());
        }
        assert!(moves[0] != moves[1] && moves[1] != moves[2] && moves[0] != moves[2]);
        assert!(out.ends_with(&format!("bestmove {}\n", moves[0])), "{out}");

        // No more lines than moves, and a single one goes without a number.
        let (_, out) = session(
            "setoption name MultiPV value 9\n\
             position fen 7k/R7/8/8/8/8/8/1R4K1 b - - 0 1\ngo depth 2",
        );
        assert_eq!(out.matches("info depth 2 ").count(), 1, "{out}");
        assert!(!out.contains("multipv"), "{out}");
    }

    #[test]
    fn several_threads_search_together() {
        let (_, out) = session("setoption name Threads value 3\nposition startpos\ngo depth 6");
        assert!(out.contains("\ninfo depth 6 "), "{out}");
        assert_eq!(out.matches("bestmove").count(), 1);
        let mv = out.lines().last().unwrap().strip_prefix("bestmove ");
        assert!(parse_move(&Position::startpos(), mv.unwrap(), false).is_some());

        // At reduced strength one thread does all the work: the same nodes
        // every time.
        let weak = "setoption name UCI_LimitStrength value true\nposition startpos\ngo depth 4";
        let (_, alone) = session(weak);
        let (_, limited) = session(&format!("setoption name Threads value 3\n{weak}"));
        let nodes = |out: &str| -> Vec<String> {
            out.split(" nodes ")
                .skip(1)
                .map(|rest| rest.split(' ').next().unwrap().to_string())
                .collect()
        };
        assert_eq!(nodes(&alone), nodes(&limited));
    }

    #[test]
    fn a_clock_ends_the_search_by_itself() {
        let start = Instant::now();
        let (_, out) = session("position startpos\ngo wtime 500 btime 500 winc 10 binc 10");
        assert!(
            out.lines().last().unwrap().starts_with("bestmove "),
            "{out}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn a_new_command_stops_the_running_search() {
        let mut uci = Uci::new(Vec::new());
        uci.handle("go infinite").unwrap();
        uci.handle("position startpos moves e2e4").unwrap();
        assert!(output(&uci).contains("bestmove "));
        assert!(uci.search.is_none());
    }

    #[test]
    fn time_management() {
        let go = |args: &str| GoCommand::parse(args).0;
        let ms = |millis: u64| Some(Duration::from_millis(millis));

        // White: (60000 - 10) / 20 + 1000 * 3/4 = 2999 + 750 = 3749 ms target.
        let limits = go("wtime 60000 btime 30000 winc 1000 binc 0").limits(Color::White, 10, 0);
        assert_eq!((limits.soft_time, limits.hard_time), (ms(1874), ms(11_247)));
        // Black: (30000 - 10) / 20 = 1499 ms target.
        let limits = go("wtime 60000 btime 30000 winc 1000 binc 0").limits(Color::Black, 10, 0);
        assert_eq!((limits.soft_time, limits.hard_time), (ms(749), ms(4497)));
        // The last move before the time control: never more than half of what is left.
        let limits = go("wtime 100 btime 100 movestogo 1").limits(Color::White, 10, 0);
        assert_eq!(limits.hard_time, ms(45));

        let limits = go("movetime 500").limits(Color::White, 10, 0);
        assert_eq!((limits.soft_time, limits.hard_time), (ms(490), ms(490)));
        let limits = go("infinite wtime 1000").limits(Color::White, 10, 0);
        assert_eq!((limits.soft_time, limits.hard_time), (None, None));
        let limits = go("depth 7 nodes 1000").limits(Color::White, 10, 0);
        assert_eq!(
            (limits.depth, limits.nodes, limits.hard_time),
            (Some(7), Some(1000), None)
        );
    }

    #[test]
    fn the_hash_table_lasts_until_a_new_game() {
        let mut uci = Uci::new(Vec::new());
        let start = Position::startpos().key();
        uci.handle("position startpos").unwrap();
        uci.handle("go depth 3").unwrap();
        uci.wait_for_search();
        assert!(output(&uci).contains(" hashfull "));
        // The next search, a move later, still finds the first one's results.
        uci.handle("position startpos moves e2e4").unwrap();
        uci.handle("go depth 1").unwrap();
        uci.wait_for_search();
        assert!(uci.tt.probe(start, 0).is_some());

        uci.handle("ucinewgame").unwrap();
        assert!(uci.tt.probe(start, 0).is_none());
    }

    #[test]
    fn variety_applies_to_the_opening_of_a_game() {
        // When it applies is tested in `play`; here the option and the moves.
        assert_eq!(Uci::new(Vec::new()).variety, 0);
        let (uci, out) = session("setoption name Variety value 10");
        assert_eq!((uci.variety, out.as_str()), (10, ""));

        // Every move it picks is legal, and the lines it picks from are not
        // shown; a mate is always within reach.
        let (_, out) = session("setoption name Variety value 10\nposition startpos\ngo depth 5");
        assert_eq!(out.matches("info depth 5 ").count(), 1, "{out}");
        assert!(!out.contains("multipv"), "{out}");
        let mv = out
            .lines()
            .last()
            .unwrap()
            .strip_prefix("bestmove ")
            .unwrap();
        assert!(
            parse_move(&Position::startpos(), mv, false).is_some(),
            "{out}"
        );
        let (_, out) = session(
            "setoption name Variety value 10\nposition fen 6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1\ngo depth 5",
        );
        assert!(out.ends_with("bestmove a1a8\n"), "{out}");
    }

    #[test]
    fn think_time_shortens_the_clock() {
        let ms = |millis: u64| Some(Duration::from_millis(millis));
        let limits =
            |args: &str, think: u64| GoCommand::parse(args).0.limits(Color::White, 10, think);
        let times = |limits: Limits| (limits.soft_time, limits.hard_time, limits.max_time);

        // 10+5: the clock alone allows 16874 ms, or 101247 ms at most.
        let ten_five = "wtime 600000 btime 600000 winc 5000 binc 5000";
        assert_eq!(times(limits(ten_five, 0)), (ms(16874), ms(101_247), None));
        assert_eq!(
            times(limits(ten_five, 4000)),
            (ms(3000), ms(4000), ms(8000))
        );

        // Low on time, the clock's limits win and there is no extra time.
        let short = "wtime 3000 btime 3000";
        assert_eq!(times(limits(short, 4000)), times(limits(short, 0)));

        // A fixed move time and searches without a time limit are left alone.
        assert_eq!(
            times(limits("movetime 10000", 4000)),
            (ms(9990), ms(9990), None)
        );
        assert_eq!(times(limits("depth 12", 4000)), (None, None, None));
        assert_eq!(times(limits("infinite", 4000)), (None, None, None));

        // The option itself, off by default.
        assert_eq!(Uci::new(Vec::new()).think_time, 0);
        let (uci, out) = session("setoption name Think Time value 3500");
        assert_eq!((uci.think_time, out.as_str()), (3500, ""));
        let (_, out) = session("setoption name Think Time value 70000");
        assert_eq!(out, "info string 70000 is outside 0..=60000\n");
    }

    #[test]
    fn new_game_and_quit() {
        let (uci, _) = session("position startpos moves e2e4\nucinewgame");
        assert_eq!(uci.position, Position::startpos());
        let (_, out) = session("quit\nisready");
        assert_eq!(out, "");
    }
}

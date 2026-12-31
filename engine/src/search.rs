//! Search: looking ahead through the tree of moves for the best one.
//!
//! The core is negamax alpha-beta. Every position is scored from the point of
//! view of its side to move, so a single function serves both sides: a
//! reply's score is negated on the way back up. `alpha` is the score the side
//! to move is already sure of and `beta` the most the opponent will allow. A
//! move that scores `beta` or more refutes the opponent's previous move, so
//! the remaining moves need not be searched: a cutoff. Principal variation
//! search narrows the window to a single point for every move but the first:
//! proving a move no better than the best so far is cheaper than scoring it.
//! Null move pruning cuts off a node when even passing the turn, searched a
//! few plies shallower, keeps the score at beta, and reverse futility pruning
//! when the evaluation is far above beta near the leaves. Late move
//! reductions search the quiet moves at the back of the list less deeply,
//! and near the leaves hopeless moves are skipped altogether. On the other
//! hand, a move that is clearly better than all others is searched deeper
//! (singular extensions), and so are checks and, on the principal variation,
//! recaptures.
//!
//! When the depth runs out, a quiescence search keeps playing captures until
//! the position is quiet, so that no position is judged in the middle of an
//! exchange. Iterative deepening searches to depth 1, 2, 3, ... in turn; each
//! iteration tries the previous one's best line first, which makes cutoffs
//! come early. The transposition table remembers what was found about each
//! position, across iterations and across searches. What the search learns
//! about moves, and about the errors of the evaluation, also carries over.
//!
//! Several threads can search the same position together: each runs the whole
//! search on its own, and they help one another through the table (see
//! `search_together`).
//!
//! The parts: `negamax` is the tree search itself, `ordering` decides which
//! moves come first, `history` holds what has been learned, `see` works out
//! exchanges, `reductions` and `params` hold the numbers, `tt` the table,
//! `pace` the time for a move, and `strength` play below full strength.

mod history;
mod negamax;
mod ordering;
mod pace;
pub(crate) mod params;
mod reductions;
mod see;
pub(crate) mod strength;
mod tt;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use self::history::{Corrections, History};
use self::negamax::{Desk, Searcher, Seat};
use self::pace::{Pace, clock_scale};
use self::params::Params;
pub(crate) use self::see::see;
pub use self::tt::TranspositionTable;
use crate::board::Position;
use crate::movegen::legal_moves;
use crate::nnue::Evaluator;
use crate::types::{Bitboard, Move, MoveList, PieceType};

/// The score of delivering mate right now. Mate in `n` plies scores
/// `MATE - n`, so quicker mates score higher.
pub const MATE: i32 = 32_000;
/// Above every reachable score.
pub const INFINITY: i32 = 32_001;
/// The deepest the search goes, counting quiescence plies too.
pub const MAX_PLY: usize = 128;
const DRAW: i32 = 0;
/// Scores beyond this announce a forced mate.
pub(crate) const MATE_BOUND: i32 = MATE - MAX_PLY as i32;
/// From this depth on, the time for a move under a clock follows how the
/// search goes (see `clock_scale`).
const EFFORT_MIN_DEPTH: u32 = 6;
/// Aspiration windows start at this depth.
const ASPIRATION_MIN_DEPTH: u32 = 4;

/// The number of moves to a forced mate, if `score` announces one: positive
/// when the side to move mates, negative when it gets mated.
pub fn mate_in(score: i32) -> Option<i32> {
    let plies = MATE - score.abs();
    if plies > MAX_PLY as i32 {
        return None;
    }
    Some(if score > 0 {
        (plies + 1) / 2
    } else {
        -(plies / 2)
    })
}

/// Some of the legal moves of a position, by their places in the list that
/// `legal_moves` gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveChoice([u64; MoveList::CAPACITY / 64]);

impl MoveChoice {
    /// The legal moves of `pos` that are among `moves`, or `None` if there are
    /// none.
    pub fn of(pos: &Position, moves: &[Move]) -> Option<MoveChoice> {
        let mut choice = MoveChoice([0; MoveList::CAPACITY / 64]);
        for (index, mv) in legal_moves(pos).iter().enumerate() {
            if moves.contains(mv) {
                choice.0[index / 64] |= 1 << (index % 64);
            }
        }
        (choice.0 != [0; MoveList::CAPACITY / 64]).then_some(choice)
    }

    fn contains(&self, index: usize) -> bool {
        self.0[index / 64] >> (index % 64) & 1 == 1
    }
}

/// When to stop searching. Unset limits do not apply.
#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    /// Iterations to complete.
    pub depth: Option<u32>,
    /// Nodes to visit, once the first iteration is complete.
    pub nodes: Option<u64>,
    /// No new iteration starts once this many nodes have been visited.
    pub soft_nodes: Option<u64>,
    /// No new iteration starts once this much time has passed.
    pub soft_time: Option<Duration>,
    /// The search stops once this much time has passed, even mid-iteration.
    pub hard_time: Option<Duration>,
    /// The most a move may take when the search turns out to need more time
    /// than `hard_time`. Setting it, along with the other two time limits,
    /// lets the time follow the search, for games against people (see
    /// `Pace`): easy moves come sooner, unsettled and difficult ones later.
    /// Unset, the limits never change.
    pub max_time: Option<Duration>,
    /// Search every root move with a full window, so that each one gets an
    /// exact score in `Outcome::root_scores`. Slower: there are no cutoffs at
    /// the root. Used to play below full strength.
    pub exact_root_scores: bool,
    /// How many of the best root moves to find, each with its line and its
    /// exact score, for analysis (`MultiPV`) and to choose among them; 0 counts
    /// as 1. Looking for others than the best takes time. With
    /// `exact_root_scores` it has no effect.
    pub lines: usize,
    /// The only root moves to look at (`searchmoves`); all of them if unset.
    pub only: Option<MoveChoice>,
    /// Take no chances with endgames in which having to move is a burden
    /// (zugzwang). That is slower and does not pay in games, but an analysis
    /// has to be right.
    pub careful: bool,
}

/// The result of one completed iteration, for progress output.
pub struct Report<'a> {
    pub depth: u32,
    pub score: i32,
    /// The nodes visited so far, by all threads together.
    pub nodes: u64,
    pub time: Duration,
    /// The principal variation: the line both sides are expected to play.
    pub pv: &'a [Move],
    /// If `Limits::lines` asks for several: which one this is, from 1 for the
    /// best.
    pub line: Option<usize>,
}

/// What the search decided.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// `None` when the root position has no legal moves.
    pub best_move: Option<Move>,
    pub score: i32,
    /// The deepest completed iteration.
    pub depth: u32,
    /// The nodes visited, by all threads together.
    pub nodes: u64,
    /// The principal variation, starting with the best move.
    pub pv: Vec<Move>,
    /// Root moves with their exact scores from the deepest completed
    /// iteration: every one if `Limits::exact_root_scores` was set, the best
    /// few if `Limits::lines` asked for several, none otherwise.
    pub root_scores: Vec<(Move, i32)>,
}

/// What a search thread works with and keeps from one search to the next:
/// what it has learned about moves and evaluations, and working memory.
pub struct SearchState {
    evaluator: Evaluator,
    evaluations: EvaluationCache,
    history: History,
    corrections: Corrections,
    desks: Box<[Desk]>,
    #[cfg(feature = "tune")]
    pub(crate) params: Params,
}

impl SearchState {
    /// A state that has learned nothing yet.
    pub fn new() -> SearchState {
        SearchState {
            evaluator: Evaluator::new(&Position::startpos(), MAX_PLY),
            evaluations: EvaluationCache::new(),
            history: History::new(),
            corrections: Corrections::new(),
            desks: Desk::all(),
            #[cfg(feature = "tune")]
            params: Params::DEFAULT,
        }
    }

    /// Forgets everything learned, as for a new game.
    pub fn clear(&mut self) {
        self.history.clear();
        self.corrections.clear();
    }
}

/// Remembers the network's score of recently evaluated positions: iterative
/// deepening and transpositions bring the same ones back again and again.
/// It only saves time and never changes a score.
struct EvaluationCache {
    /// The upper 48 bits of the position's key, then the score.
    entries: Box<[u64]>,
}

impl EvaluationCache {
    /// Few enough to stay in the processor's cache.
    const SIZE: usize = 1 << 14;

    fn new() -> EvaluationCache {
        EvaluationCache {
            entries: vec![0; EvaluationCache::SIZE].into_boxed_slice(),
        }
    }

    /// The score of the position with `key`, worked out by `evaluate` unless
    /// it is remembered.
    fn get(&mut self, key: u64, evaluate: impl FnOnce() -> i32) -> i32 {
        let entry = &mut self.entries[key as usize % EvaluationCache::SIZE];
        let tag = key >> 16 << 16;
        if *entry >> 16 << 16 != tag || *entry == 0 {
            *entry = tag | u64::from(evaluate() as i16 as u16);
        }
        i32::from(*entry as u16 as i16)
    }
}

impl Default for SearchState {
    fn default() -> SearchState {
        SearchState::new()
    }
}

/// Searches `root` within `limits` and returns the best move found.
///
/// `history` holds the keys of the earlier positions of the game since the
/// last irreversible move, oldest first; repeating one of them is a draw.
/// The search reads and fills `tt` and `state`; the same ones should serve
/// every search of a game, and be cleared for a new one. Setting `stop` ends
/// the search early. Time and node limits and `stop` only take effect once
/// the first iteration is complete, so a searched move is always available,
/// with every root move scored when `exact_root_scores` is set. `report` is
/// called after every completed iteration.
pub fn search(
    root: &Position,
    history: &[u64],
    limits: Limits,
    tt: &TranspositionTable,
    state: &mut SearchState,
    stop: &AtomicBool,
    report: impl FnMut(&Report),
) -> Outcome {
    tt.new_search();
    deepen(root, history, limits, tt, state, stop, Seat::ALONE, report)
}

/// Searches like `search`, on one thread for each of `states`.
///
/// Every thread runs the whole search by itself. They share nothing but the
/// transposition table, where each finds what the others have already worked
/// out; and since the threads never run in step, they look at different parts
/// of the tree at any moment. This is known as Lazy SMP. The first state's
/// thread keeps the limits and makes the reports; the others go on until it
/// is done. Node limits count the nodes of all threads, roughly.
///
/// With more than one thread the outcome depends on how the threads happen
/// to run, so it varies from one search to the next.
pub fn search_together(
    root: &Position,
    history: &[u64],
    limits: Limits,
    tt: &TranspositionTable,
    states: &mut [SearchState],
    stop: &AtomicBool,
    mut report: impl FnMut(&Report),
) -> Outcome {
    let threads = states.len() as u64;
    let (first, helpers) = states
        .split_first_mut()
        .expect("a search needs at least one state");
    if helpers.is_empty() {
        return search(root, history, limits, tt, first, stop, report);
    }
    tt.new_search();
    let start = Instant::now();
    let limits = Limits {
        nodes: limits.nodes.map(|nodes| nodes / threads),
        soft_nodes: limits.soft_nodes.map(|nodes| nodes / threads),
        ..limits
    };
    let done = AtomicBool::new(false);
    let counts: Vec<AtomicU64> = (0..threads).map(|_| AtomicU64::new(0)).collect();
    let seat = |index| Seat {
        index,
        counts: &counts,
    };
    let mut outcomes = std::thread::scope(|scope| {
        let helpers: Vec<_> = helpers
            .iter_mut()
            .enumerate()
            .map(|(index, state)| {
                let (done, seat) = (&done, seat(index + 1));
                let limits = Limits::default();
                scope.spawn(move || deepen(root, history, limits, tt, state, done, seat, |_| {}))
            })
            .collect();
        let outcome = deepen(root, history, limits, tt, first, stop, seat(0), &mut report);
        done.store(true, Ordering::Relaxed);
        let mut outcomes = vec![outcome];
        for helper in helpers {
            // A panic in the search is a bug: pass it on rather than hide it.
            outcomes.push(
                helper
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            );
        }
        outcomes
    });
    let nodes = outcomes.iter().map(|outcome| outcome.nodes).sum();
    // Only the first thread has scored every root move, or several lines.
    let chosen = if limits.exact_root_scores || limits.lines > 1 {
        0
    } else {
        elect(&outcomes)
    };
    let mut outcome = outcomes.swap_remove(chosen);
    outcome.nodes = nodes;
    if chosen != 0 {
        report(&Report {
            depth: outcome.depth,
            score: outcome.score,
            nodes,
            time: start.elapsed(),
            pv: &outcome.pv,
            line: None,
        });
    }
    outcome
}

/// Which thread's outcome to go by. The threads vote on the move: each one's
/// vote for its own best move weighs more the deeper it has searched and the
/// better it scored the move, and the deepest thread that voted for the
/// winning move is chosen. A thread that has found a mate needs no votes.
fn elect(outcomes: &[Outcome]) -> usize {
    let worst = outcomes
        .iter()
        .filter(|outcome| outcome.depth > 0)
        .map(|outcome| outcome.score)
        .min()
        .unwrap_or(0);
    // Every completed depth counts, but a score 20 centipawns above the
    // worst doubles the vote.
    let weight = |outcome: &Outcome| match outcome.depth {
        0 => 0,
        depth => i64::from(depth) * i64::from(outcome.score - worst + 20),
    };
    let votes = |candidate: &Outcome| -> i64 {
        outcomes
            .iter()
            .filter(|outcome| outcome.best_move == candidate.best_move)
            .map(weight)
            .sum()
    };
    let rank = |outcome: &Outcome| {
        let mate = if outcome.depth > 0 && outcome.score >= MATE_BOUND {
            outcome.score
        } else {
            0
        };
        (mate, votes(outcome), outcome.depth)
    };
    // The first of equals, so that the first thread wins a tie.
    let mut chosen = 0;
    for (index, outcome) in outcomes.iter().enumerate() {
        if rank(outcome) > rank(&outcomes[chosen]) {
            chosen = index;
        }
    }
    chosen
}

/// Iterative deepening on one thread, which has `seat` among those that
/// search `root` together.
#[allow(clippy::too_many_arguments)]
fn deepen(
    root: &Position,
    history: &[u64],
    limits: Limits,
    tt: &TranspositionTable,
    state: &mut SearchState,
    stop: &AtomicBool,
    seat: Seat,
    mut report: impl FnMut(&Report),
) -> Outcome {
    #[cfg(feature = "tune")]
    let params = state.params;
    #[cfg(not(feature = "tune"))]
    let params = Params::DEFAULT;
    let mut searcher = Searcher::new(root, history, &limits, tt, state, stop, seat);
    let start = searcher.start;

    // Until an iteration completes, any legal move will have to do.
    let checkers = root.checkers();
    let mut root_moves = legal_moves(root);
    // Moves that the search is to leave out altogether.
    let mut barred = Vec::new();
    if let Some(only) = limits.only {
        let mut places = 0..;
        root_moves.retain(|mv| {
            let chosen = places.next().is_some_and(|index| only.contains(index));
            if !chosen {
                barred.push(mv);
            }
            chosen
        });
    }
    let mut outcome = Outcome {
        best_move: root_moves.first().copied(),
        score: DRAW,
        depth: 0,
        nodes: 0,
        pv: Vec::new(),
        root_scores: Vec::new(),
    };
    if outcome.best_move.is_none() {
        if !checkers.is_empty() {
            outcome.score = -MATE;
        }
        return outcome;
    }

    let max_depth = limits
        .depth
        .unwrap_or(MAX_PLY as u32)
        .clamp(1, MAX_PLY as u32 - 1);
    let line_count = if limits.exact_root_scores {
        1
    } else {
        limits.lines.clamp(1, root_moves.len())
    };
    // The lines of the last completed iteration, best first.
    let mut lines: Vec<Line> = Vec::new();
    let mut soft_time = limits.soft_time;
    let mut pace = Pace::Normal;
    // Completed iterations in a row that kept the same best move.
    let mut stable_iterations = 0;
    for depth in 1..=max_depth {
        let previous = std::mem::take(&mut lines);
        searcher.set_aside.clear();
        searcher.set_aside.extend(&barred);
        for index in 0..line_count {
            let guide = previous.get(index);
            searcher.prev_pv = guide.map_or(Vec::new(), |line| line.pv.clone());
            let window = (depth >= ASPIRATION_MIN_DEPTH && !limits.exact_root_scores)
                .then(|| guide.map(|line| line.score))
                .flatten();
            let line = aspire(&mut searcher, root, checkers, depth, window, &params);
            if let Some(line) = line {
                searcher.set_aside.extend(line.pv.first());
                lines.push(line);
            }
            if searcher.stopped {
                break;
            }
        }
        lines.sort_by_key(|line| std::cmp::Reverse(line.score));
        if searcher.stopped {
            // Cut short, the iteration still counts if it got as far as
            // finding a better move than the last one did.
            if !limits.exact_root_scores
                && let Some(line) = lines.first()
                && line.pv.first() != outcome.best_move.as_ref()
            {
                outcome.best_move = line.pv.first().copied();
                outcome.score = line.score;
                outcome.pv.clone_from(&line.pv);
                // Those of the last iteration no longer say what is best.
                outcome.root_scores.clear();
                report(&Report {
                    depth,
                    score: line.score,
                    nodes: searcher.nodes + seat.others_nodes(),
                    time: start.elapsed(),
                    pv: &line.pv,
                    line: (line_count > 1).then_some(1),
                });
            }
            break;
        }
        let Some(Line { score, pv }) = lines.first().cloned() else {
            break;
        };
        let best_move = pv.first().copied().or(outcome.best_move);
        if depth > 1 && best_move == outcome.best_move {
            stable_iterations += 1;
        } else {
            stable_iterations = 0;
        }
        // Games against people: the time follows how the search goes.
        if let (Some(max), Some(soft), Some(hard)) =
            (limits.max_time, limits.soft_time, limits.hard_time)
        {
            pace = pace.next(outcome.score, score, depth, stable_iterations);
            let (new_soft, new_hard) = pace.limits(soft, hard, max);
            soft_time = Some(new_soft);
            searcher.hard_time = Some(new_hard);
        }
        let root_scores = if line_count > 1 {
            let scored = |line: &Line| Some((*line.pv.first()?, line.score));
            lines.iter().filter_map(scored).collect()
        } else {
            std::mem::take(&mut searcher.root_scores)
        };
        outcome = Outcome {
            best_move,
            score,
            depth,
            nodes: searcher.nodes,
            pv,
            root_scores,
        };
        for (index, line) in lines.iter().enumerate() {
            report(&Report {
                depth,
                score: line.score,
                nodes: searcher.nodes + seat.others_nodes(),
                time: start.elapsed(),
                pv: &line.pv,
                line: (line_count > 1).then_some(index + 1),
            });
        }
        searcher.interruptible = true;

        // Another iteration would likely take several times as long as this
        // one, so none is started once the soft limit has passed. With a
        // single legal move there is nothing to choose, under a clock.
        let timed = soft_time.is_some();
        let mut scale = 1.0;
        if limits.max_time.is_none()
            && limits.soft_time != limits.hard_time
            && depth >= EFFORT_MIN_DEPTH
            && let Some(mv) = best_move
        {
            scale = clock_scale(searcher.effort_share(mv), stable_iterations);
        }
        let soft_limit_passed = soft_time
            .is_some_and(|soft| start.elapsed().as_secs_f64() >= soft.as_secs_f64() * scale)
            || limits.soft_nodes.is_some_and(|soft| searcher.nodes >= soft);
        if soft_limit_passed || (timed && root_moves.len() == 1) || stop.load(Ordering::Relaxed) {
            break;
        }
    }
    outcome.nodes = searcher.nodes;
    outcome
}

/// A move from the root with what is expected to follow, and its score.
#[derive(Clone)]
struct Line {
    score: i32,
    pv: Vec<Move>,
}

/// Searches the root to `depth` plies with aspiration windows: the score
/// rarely moves far from one iteration to the next, so the search starts with
/// a narrow window around the `previous` score, which cuts off more. A score
/// outside the window is only a bound: the window widens on that side and the
/// search repeats. Without a previous score, or if that was a mate, the window
/// is wide from the start.
///
/// Returns the best line. If the search was stopped, that is the best of what
/// it had looked at, or `None` if it had not got far enough to tell.
fn aspire(
    searcher: &mut Searcher,
    root: &Position,
    checkers: Bitboard,
    depth: u32,
    previous: Option<i32>,
    params: &Params,
) -> Option<Line> {
    let mut delta = params.aspiration;
    let (mut alpha, mut beta) = match previous {
        Some(score) if mate_in(score).is_none() => (score - delta, score + delta),
        _ => (-INFINITY, INFINITY),
    };
    let mut best = None;
    loop {
        let score = searcher.negamax(root, checkers, depth as i32, alpha, beta, 0, true);
        // A move that beat alpha is better than all moves before it, even if
        // its score is only a bound.
        let pv = searcher.pv();
        if !pv.is_empty() {
            best = Some(Line { score, pv });
        }
        if searcher.stopped {
            return best;
        }
        if score <= alpha {
            alpha = (score - delta).max(-INFINITY);
            best = None;
        } else if score >= beta {
            beta = (score + delta).min(INFINITY);
        } else {
            return best;
        }
        delta *= 2;
    }
}

/// Whether neither side has enough material left to mate: no pawns, rooks or
/// queens, and at most one knight or bishop on the board.
pub fn insufficient_material(pos: &Position) -> bool {
    let decisive =
        pos.pieces(PieceType::Pawn) | pos.pieces(PieceType::Rook) | pos.pieces(PieceType::Queen);
    let minors = pos.pieces(PieceType::Knight) | pos.pieces(PieceType::Bishop);
    decisive.is_empty() && !minors.more_than_one()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{MoveKind, Square};

    fn depth(depth: u32) -> Limits {
        Limits {
            depth: Some(depth),
            ..Limits::default()
        }
    }

    fn table() -> TranspositionTable {
        TranspositionTable::new(1).unwrap()
    }

    fn search_quietly(pos: &Position, history: &[u64], limits: Limits) -> Outcome {
        search(
            pos,
            history,
            limits,
            &table(),
            &mut SearchState::new(),
            &AtomicBool::new(false),
            |_| {},
        )
    }

    fn run(fen: &str, plies: u32) -> Outcome {
        search_quietly(&Position::from_fen(fen).unwrap(), &[], depth(plies))
    }

    fn best_move(outcome: &Outcome) -> String {
        outcome
            .best_move
            .map(|mv| mv.to_uci(false))
            .unwrap_or_default()
    }

    #[test]
    fn remembered_evaluations_are_told_apart_by_key() {
        let mut cache = EvaluationCache::new();
        let size = EvaluationCache::SIZE as u64;
        let key = 0x1234_5678_9ABC_DEF0;
        assert_eq!(cache.get(key, || -250), -250);
        assert_eq!(cache.get(key, || unreachable!()), -250);
        // A key that falls on the same entry takes it over.
        assert_eq!(cache.get(key ^ size << 20, || 31), 31);
        assert_eq!(cache.get(key, || 7), 7);
        // A key and score of zero look like an empty entry: worked out anew.
        assert_eq!(cache.get(0, || 0), 0);
        assert_eq!(cache.get(0, || 5), 5);
    }

    #[test]
    fn mate_scores_count_moves() {
        assert_eq!(mate_in(MATE - 1), Some(1));
        assert_eq!(mate_in(MATE - 3), Some(2));
        assert_eq!(mate_in(-(MATE - 2)), Some(-1));
        assert_eq!(mate_in(150), None);
        assert_eq!(mate_in(-150), None);
    }

    #[test]
    fn finds_mate_in_one() {
        // A back-rank mate: Ra8#.
        let outcome = run("6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1", 3);
        assert_eq!(best_move(&outcome), "a1a8");
        assert_eq!(mate_in(outcome.score), Some(1));
    }

    #[test]
    fn finds_mate_in_two() {
        // 1. Ra7 Kg8 2. Rb8#; no mate in one exists.
        let outcome = run("7k/8/8/8/8/8/R7/1R4K1 w - - 0 1", 4);
        assert_eq!(mate_in(outcome.score), Some(2));
    }

    #[test]
    fn sees_its_own_mate_coming() {
        // Kg8 is forced, then Rb8#.
        let outcome = run("7k/R7/8/8/8/8/8/1R4K1 b - - 0 1", 3);
        assert_eq!(best_move(&outcome), "h8g8");
        assert_eq!(mate_in(outcome.score), Some(-1));
    }

    #[test]
    fn prefers_mate_to_stalemate() {
        // Qf7 would stalemate; Qe8# wins.
        let outcome = run("7k/8/4Q1K1/8/8/8/8/8 w - - 0 1", 3);
        assert_eq!(mate_in(outcome.score), Some(1));
    }

    #[test]
    fn no_move_at_the_root() {
        let stalemate = run("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1", 3);
        assert_eq!((stalemate.best_move, stalemate.score), (None, 0));
        let mated = run("R5k1/5ppp/8/8/8/8/8/6K1 b - - 0 1", 3);
        assert_eq!((mated.best_move, mated.score), (None, -MATE));
    }

    #[test]
    fn takes_a_hanging_queen() {
        let outcome = run("4k3/8/8/3q4/8/8/8/3RK3 w - - 0 1", 2);
        assert_eq!(best_move(&outcome), "d1d5");
    }

    #[test]
    fn draws_score_zero() {
        // King and bishop cannot mate.
        assert_eq!(run("8/8/4k3/8/8/2KB4/8/8 w - - 0 1", 3).score, 0);
        // The rook has to give itself up for the pawn: the king takes it.
        assert_eq!(run("7K/8/8/8/8/2k5/3p4/3R4 b - - 0 1", 4).score, 0);
        // Black is lost, but every move reaches the hundredth half-move.
        assert_eq!(run("7k/8/8/8/8/8/8/KQ6 b - - 99 80", 3).score, 0);
        // A mate on the hundredth half-move still wins.
        let outcome = run("7k/8/4Q1K1/8/8/8/8/8 w - - 99 80", 3);
        assert_eq!(mate_in(outcome.score), Some(1));
    }

    #[test]
    fn a_lost_side_repeats_the_position() {
        // White is far ahead. After Qd2 Nf6 Qd1, black can go back with Ng8
        // and repeat the first position: a draw, which beats every other move.
        use Square as S;
        let mut pos = Position::from_fen("6nk/8/8/8/8/8/8/K2Q4 w - - 0 1").unwrap();
        let mut history = Vec::new();
        for (from, to) in [(S::D1, S::D2), (S::G8, S::F6), (S::D2, S::D1)] {
            history.push(pos.key());
            pos = pos.make_move(Move::new(from, to, MoveKind::Normal));
        }
        let outcome = search_quietly(&pos, &history, depth(3));
        assert_eq!(
            outcome.best_move,
            Some(Move::new(S::F6, S::G8, MoveKind::Normal))
        );
        assert_eq!(outcome.score, 0);
    }

    #[test]
    fn reports_every_iteration_with_a_legal_line() {
        let pos = Position::startpos();
        let mut depths = Vec::new();
        let stop = AtomicBool::new(false);
        let outcome = search(
            &pos,
            &[],
            depth(4),
            &table(),
            &mut SearchState::new(),
            &stop,
            |report| {
                depths.push(report.depth);
                // Every move of the line must be legal in turn.
                let mut line_pos = pos;
                for &mv in report.pv {
                    assert!(legal_moves(&line_pos).contains(&mv));
                    line_pos = line_pos.make_move(mv);
                }
            },
        );
        assert_eq!(depths, [1, 2, 3, 4]);
        assert_eq!(outcome.depth, 4);
    }

    #[test]
    fn a_careful_search_knows_zugzwang() {
        // White gives the queen for a rook and wins, since every move that
        // black has left ruins its position. If black could pass it would not.
        let fen = "8/6B1/p5p1/Pp4kp/1P5r/5P1Q/4q1PK/8 w - - 0 32";
        let limits = Limits {
            nodes: Some(1_000_000),
            careful: true,
            ..Limits::default()
        };
        let outcome = search_quietly(&Position::from_fen(fen).unwrap(), &[], limits);
        assert_eq!(best_move(&outcome), "h3h4");
        assert!(outcome.score > 600, "{}", outcome.score);
    }

    #[test]
    fn a_draw_is_seen_where_the_search_ends() {
        // A queen up, but every quiet move is the hundredth in a row: with one
        // ply to look ahead the draw comes just where the search stops.
        let outcome = run("6k1/8/8/8/8/8/6P1/Q5K1 w - - 99 80", 1);
        assert!(best_move(&outcome).starts_with("g2"), "{outcome:?}");
        assert!(outcome.score > 0);
        let outcome = run("6k1/8/8/8/8/8/8/Q5K1 w - - 99 80", 1);
        assert_eq!(outcome.score, DRAW);
    }

    #[test]
    fn an_advantage_that_cannot_win_is_no_advantage() {
        // The bishop does not control the corner where the pawn promotes.
        assert_eq!(run("7k/8/5K2/7P/8/3B4/8/8 w - - 0 1", 8).score, DRAW);
        // Black's king gets there in time, white's cannot stop it.
        assert_eq!(run("8/8/5k2/8/7P/8/8/K2B4 b - - 0 1", 14).score, DRAW);
        assert_eq!(run("7k/8/5K2/8/8/3N4/3N4/8 w - - 0 1", 8).score, DRAW);
    }

    #[test]
    fn node_limit_stops_the_search() {
        let limits = Limits {
            nodes: Some(5_000),
            ..Limits::default()
        };
        let outcome = search_quietly(&Position::startpos(), &[], limits);
        assert!(outcome.best_move.is_some());
        assert!(outcome.nodes <= 5_000);

        // Even a tiny limit lets the first iteration finish, every root move
        // scored, rather than leave the first move generated.
        let kiwipete = Position::from_fen(
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        )
        .unwrap();
        let limits = Limits {
            nodes: Some(1),
            exact_root_scores: true,
            ..Limits::default()
        };
        let outcome = search_quietly(&kiwipete, &[], limits);
        assert_eq!(outcome.depth, 1);
        assert_eq!(outcome.root_scores.len(), legal_moves(&kiwipete).len());
        let best = outcome
            .root_scores
            .iter()
            .max_by_key(|&&(_, score)| score)
            .unwrap();
        assert_eq!(best.1, outcome.score);
    }

    #[test]
    fn a_better_move_found_in_the_last_moment_counts() {
        let mut late_finds = 0;
        for (index, pos) in crate::bench::positions().iter().enumerate() {
            for nodes in [2_000, 3_000, 4_000, 5_000, 6_000] {
                let limits = Limits {
                    nodes: Some(nodes + 13 * index as u64),
                    ..Limits::default()
                };
                let mut reported = (0, None);
                let outcome = search(
                    pos,
                    &[],
                    limits,
                    &table(),
                    &mut SearchState::new(),
                    &AtomicBool::new(false),
                    |report| reported = (report.depth, report.pv.first().copied()),
                );
                // Whatever is played has been announced, with its line.
                assert_eq!(outcome.best_move, reported.1);
                assert_eq!(outcome.pv.first().copied(), reported.1);
                // The depth is that of the last whole iteration.
                late_finds += u32::from(reported.0 > outcome.depth);
            }
        }
        assert!(late_finds > 0);
    }

    #[test]
    fn several_lines_come_best_first() {
        // The best move mates.
        let pos = Position::from_fen("6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1").unwrap();
        let limits = Limits {
            lines: 3,
            ..depth(4)
        };
        let mut lines = Vec::new();
        let outcome = search(
            &pos,
            &[],
            limits,
            &table(),
            &mut SearchState::new(),
            &AtomicBool::new(false),
            |report| {
                if report.depth == 4 {
                    lines.push((report.line, report.score, report.pv[0]));
                }
            },
        );
        let numbers: Vec<_> = lines.iter().map(|&(number, _, _)| number).collect();
        assert_eq!(numbers, [Some(1), Some(2), Some(3)]);
        assert!(lines.is_sorted_by_key(|&(_, score, _)| std::cmp::Reverse(score)));
        assert_eq!(outcome.best_move, Some(lines[0].2));
        assert!(lines[0].2 != lines[1].2 && lines[1].2 != lines[2].2);
        assert_eq!(mate_in(outcome.score), Some(1));
        assert_eq!(mate_in(lines[1].1), None);
    }

    #[test]
    fn stop_flag_ends_the_search_after_the_first_iteration() {
        let stop = AtomicBool::new(true);
        let outcome = search(
            &Position::startpos(),
            &[],
            Limits::default(),
            &table(),
            &mut SearchState::new(),
            &stop,
            |_| {},
        );
        assert_eq!(outcome.depth, 1);
        assert!(outcome.best_move.is_some());
    }

    #[test]
    fn time_limits_end_the_search() {
        let kiwipete = Position::from_fen(
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        )
        .unwrap();
        let limits = Limits {
            soft_time: Some(Duration::from_millis(20)),
            hard_time: Some(Duration::from_millis(50)),
            ..Limits::default()
        };
        let start = Instant::now();
        let outcome = search_quietly(&kiwipete, &[], limits);
        assert!(outcome.depth >= 1 && outcome.best_move.is_some());
        // Generous, so a slow debug build or a busy machine does not fail it.
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn exact_root_scores_cover_every_move() {
        let pos = Position::from_fen("4k3/8/8/3q4/8/8/8/3RK3 w - - 0 1").unwrap();
        let limits = Limits {
            exact_root_scores: true,
            ..depth(3)
        };
        let outcome = search_quietly(&pos, &[], limits);
        assert_eq!(outcome.root_scores.len(), legal_moves(&pos).len());
        let best = outcome.root_scores.iter().max_by_key(|&&(_, score)| score);
        assert_eq!(best, Some(&(outcome.best_move.unwrap(), outcome.score)));
        // Taking the queen is far better than any other move.
        let others = outcome
            .root_scores
            .iter()
            .filter(|&&(mv, _)| Some(mv) != outcome.best_move);
        assert!(
            others
                .into_iter()
                .all(|&(_, score)| score < outcome.score - 500)
        );
        // The same search without exact scores agrees on the move, and on the
        // score but for what the search learned on its different way there.
        let plain = run("4k3/8/8/3q4/8/8/8/3RK3 w - - 0 1", 3);
        assert_eq!(plain.best_move, outcome.best_move);
        assert!((plain.score - outcome.score).abs() < 50);
        assert!(plain.root_scores.is_empty());
    }

    #[test]
    fn a_single_legal_move_is_played_at_once_under_a_clock() {
        // Double check from the bishop and the rook: Kg8 is the only escape.
        let pos = Position::from_fen("7k/8/8/4B3/8/8/8/K6R b - - 0 1").unwrap();
        assert_eq!(legal_moves(&pos).len(), 1);
        let limits = Limits {
            soft_time: Some(Duration::from_secs(60)),
            hard_time: Some(Duration::from_secs(60)),
            ..Limits::default()
        };
        assert_eq!(search_quietly(&pos, &[], limits).depth, 1);
    }

    #[test]
    fn search_is_deterministic() {
        let fen = "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1";
        let first = run(fen, 4);
        let second = run(fen, 4);
        assert_eq!(first.nodes, second.nodes);
        assert_eq!(first.best_move, second.best_move);
        assert_eq!(first.score, second.score);
    }

    #[test]
    fn the_table_carries_over_between_searches() {
        let kiwipete = Position::from_fen(
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        )
        .unwrap();
        let tt = table();
        let mut state = SearchState::new();
        let stop = AtomicBool::new(false);
        let first = search(&kiwipete, &[], depth(5), &tt, &mut state, &stop, |_| {});
        // The second search finds most of the work already done. What was
        // learned about moves is forgotten: it would lead the search to other
        // positions, which the table does not know.
        state.clear();
        let second = search(&kiwipete, &[], depth(5), &tt, &mut state, &stop, |_| {});
        assert!(
            second.nodes * 2 < first.nodes,
            "{} then {}",
            first.nodes,
            second.nodes
        );
        assert!(legal_moves(&kiwipete).contains(&second.best_move.unwrap()));

        // Cleared, both are as good as new: same search, same count.
        tt.clear();
        state.clear();
        let after_clear = search(&kiwipete, &[], depth(5), &tt, &mut state, &stop, |_| {});
        assert_eq!(after_clear.nodes, first.nodes);
        assert_eq!(after_clear.best_move, first.best_move);
    }

    /// Searches on several threads, each starting afresh.
    fn search_with_threads(pos: &Position, limits: Limits, threads: usize) -> Outcome {
        let mut states: Vec<SearchState> = (0..threads).map(|_| SearchState::new()).collect();
        let stop = AtomicBool::new(false);
        search_together(pos, &[], limits, &table(), &mut states, &stop, |_| {})
    }

    #[test]
    fn threads_search_together() {
        let kiwipete = Position::from_fen(
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        )
        .unwrap();
        // One thread searches exactly as `search` does.
        let alone = search_with_threads(&kiwipete, depth(6), 1);
        assert_eq!(alone.nodes, search_quietly(&kiwipete, &[], depth(6)).nodes);
        // More threads visit more nodes, and still find a legal move with
        // the line it begins.
        let together = search_with_threads(&kiwipete, depth(6), 4);
        assert!(together.depth >= 6);
        let mv = together.best_move.unwrap();
        assert!(legal_moves(&kiwipete).contains(&mv));
        assert_eq!(together.pv.first(), Some(&mv));

        // The limits hold.
        let limits = Limits {
            soft_time: Some(Duration::from_millis(50)),
            hard_time: Some(Duration::from_millis(50)),
            ..Limits::default()
        };
        let start = Instant::now();
        assert!(
            search_with_threads(&kiwipete, limits, 4)
                .best_move
                .is_some()
        );
        assert!(start.elapsed() < Duration::from_secs(2));

        // Without a legal move there is nothing to search.
        let stalemate = Position::from_fen("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1").unwrap();
        let outcome = search_with_threads(&stalemate, depth(3), 4);
        assert_eq!((outcome.best_move, outcome.score), (None, 0));
        // A mate is found by all.
        let mate = Position::from_fen("7k/8/8/8/8/8/R7/1R4K1 w - - 0 1").unwrap();
        let outcome = search_with_threads(&mate, depth(5), 4);
        assert_eq!(mate_in(outcome.score), Some(2));
        // Exact root scores come from the thread that has them.
        let limits = Limits {
            exact_root_scores: true,
            ..depth(3)
        };
        let outcome = search_with_threads(&kiwipete, limits, 3);
        assert_eq!(outcome.root_scores.len(), legal_moves(&kiwipete).len());
    }

    #[test]
    fn threads_vote_for_the_move() {
        use Square as S;
        let outcome = |mv, score, depth| Outcome {
            best_move: Some(mv),
            score,
            depth,
            nodes: 0,
            pv: vec![mv],
            root_scores: Vec::new(),
        };
        let (a, b) = (
            Move::new(S::E2, S::E4, MoveKind::DoublePush),
            Move::new(S::D2, S::D4, MoveKind::DoublePush),
        );
        // Alike, the first thread decides.
        assert_eq!(elect(&[outcome(a, 10, 9), outcome(b, 10, 9)]), 0);
        // Two agree against one; the deeper of the two is taken.
        let two_to_one = [outcome(a, 10, 9), outcome(b, 12, 9), outcome(b, 9, 10)];
        assert_eq!(elect(&two_to_one), 2);
        // Threads that have not completed an iteration have no say.
        let unfinished = [outcome(a, 10, 9), outcome(b, 0, 0), outcome(b, 0, 0)];
        assert_eq!(elect(&unfinished), 0);
        // The quickest mate beats any number of votes.
        let mates = [
            outcome(a, 300, 12),
            outcome(a, 300, 12),
            outcome(b, MATE - 9, 11),
            outcome(b, MATE - 5, 10),
        ];
        assert_eq!(elect(&mates), 3);
    }

    #[test]
    fn a_search_in_trouble_takes_more_time() {
        // Black has lost the queen: clearly worse.
        let lost =
            Position::from_fen("rnb1kbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR b KQkq - 0 1").unwrap();
        let plain = Limits {
            soft_time: Some(Duration::from_millis(100)),
            hard_time: Some(Duration::from_millis(300)),
            ..Limits::default()
        };
        let timed = |limits| {
            let start = Instant::now();
            search_quietly(&lost, &[], limits);
            start.elapsed()
        };
        // Without extra time, the hard limit holds.
        let elapsed = timed(plain);
        assert!(elapsed < Duration::from_millis(800), "{elapsed:?}");
        // With it, the search keeps going at least until the plain hard limit.
        let elapsed = timed(Limits {
            max_time: Some(Duration::from_millis(1200)),
            ..plain
        });
        assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(3000), "{elapsed:?}");
    }

    #[test]
    fn a_fixed_move_time_is_used_in_full() {
        // With equal soft and hard limits (`go movetime`), the search thinks
        // until the limit.
        let limits = Limits {
            soft_time: Some(Duration::from_millis(150)),
            hard_time: Some(Duration::from_millis(150)),
            ..Limits::default()
        };
        let start = Instant::now();
        search_quietly(&Position::startpos(), &[], limits);
        assert!(start.elapsed() >= Duration::from_millis(140));
    }

    #[test]
    fn the_principal_variation_stays_whole_with_a_full_table() {
        // The second search finds every position of the line already in the
        // table, deep enough; PV nodes must still be searched, not cut short.
        let pos = Position::startpos();
        let tt = table();
        let mut state = SearchState::new();
        let stop = AtomicBool::new(false);
        search(&pos, &[], depth(6), &tt, &mut state, &stop, |_| {});
        let mut lengths = Vec::new();
        search(&pos, &[], depth(6), &tt, &mut state, &stop, |report| {
            lengths.push(report.pv.len());
        });
        assert_eq!(lengths, [1, 2, 3, 4, 5, 6]);
    }
}

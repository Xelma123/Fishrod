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
//! (singular extensions), and so are checks.
//!
//! When the depth runs out, a quiescence search keeps playing captures until
//! the position is quiet, so that no position is judged in the middle of an
//! exchange. Iterative deepening searches to depth 1, 2, 3, ... in turn; each
//! iteration tries the previous one's best line first, which makes cutoffs
//! come early. The transposition table remembers what was found about each
//! position, across iterations and across searches. What the search learns
//! about moves, and about the errors of the evaluation, also carries over.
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

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use self::history::{Corrections, History};
use self::negamax::Searcher;
use self::pace::{Pace, clock_scale};
use self::params::Params;
pub use self::tt::TranspositionTable;
use crate::board::Position;
use crate::movegen::legal_moves;
use crate::nnue::Evaluator;
use crate::types::{Move, MoveList, PieceType};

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
}

/// The result of one completed iteration, for progress output.
pub struct Report<'a> {
    pub depth: u32,
    pub score: i32,
    pub nodes: u64,
    pub time: Duration,
    /// The principal variation: the line both sides are expected to play.
    pub pv: &'a [Move],
}

/// What the search decided.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// `None` when the root position has no legal moves.
    pub best_move: Option<Move>,
    pub score: i32,
    /// The deepest completed iteration.
    pub depth: u32,
    pub nodes: u64,
    /// Every root move with its exact score from the deepest completed
    /// iteration, if `Limits::exact_root_scores` was set; empty otherwise.
    pub root_scores: Vec<(Move, i32)>,
}

/// What a search thread works with and keeps from one search to the next:
/// what it has learned about moves and evaluations, and working memory.
pub struct SearchState {
    evaluator: Evaluator,
    evaluations: EvaluationCache,
    history: History,
    corrections: Corrections,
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
    mut report: impl FnMut(&Report),
) -> Outcome {
    tt.new_search();
    #[cfg(feature = "tune")]
    let params = state.params;
    #[cfg(not(feature = "tune"))]
    let params = Params::DEFAULT;
    let mut searcher = Searcher::new(root, history, &limits, tt, state, stop);
    let start = searcher.start;

    // Until an iteration completes, any legal move will have to do.
    let root_moves = legal_moves(root);
    let mut outcome = Outcome {
        best_move: root_moves.first().copied(),
        score: DRAW,
        depth: 0,
        nodes: 0,
        root_scores: Vec::new(),
    };
    if outcome.best_move.is_none() {
        if !root.checkers().is_empty() {
            outcome.score = -MATE;
        }
        return outcome;
    }

    let max_depth = limits
        .depth
        .unwrap_or(MAX_PLY as u32)
        .clamp(1, MAX_PLY as u32 - 1);
    let mut pv = MoveList::new();
    let mut soft_time = limits.soft_time;
    let mut pace = Pace::Normal;
    // Completed iterations in a row that kept the same best move.
    let mut stable_iterations = 0;
    for depth in 1..=max_depth {
        // Aspiration windows: the score rarely moves far from one iteration
        // to the next, so the search starts with a narrow window around the
        // previous score, which cuts off more. A score outside the window is
        // only a bound: the window widens on that side and the search
        // repeats. Not with exact root scores, nor around a mate score.
        let mut delta = params.aspiration;
        let aspirate = depth >= ASPIRATION_MIN_DEPTH
            && !limits.exact_root_scores
            && mate_in(outcome.score).is_none();
        let (mut alpha, mut beta) = if aspirate {
            (outcome.score - delta, outcome.score + delta)
        } else {
            (-INFINITY, INFINITY)
        };
        let score = loop {
            let score = searcher.negamax(root, depth as i32, alpha, beta, 0, true, &mut pv);
            if searcher.stopped {
                break score;
            }
            if score <= alpha {
                alpha = (score - delta).max(-INFINITY);
            } else if score >= beta {
                beta = (score + delta).min(INFINITY);
            } else {
                break score;
            }
            delta *= 2;
        };
        // An interrupted iteration may have missed better moves: drop it.
        if searcher.stopped {
            break;
        }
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
        outcome = Outcome {
            best_move,
            score,
            depth,
            nodes: searcher.nodes,
            root_scores: std::mem::take(&mut searcher.root_scores),
        };
        report(&Report {
            depth,
            score,
            nodes: searcher.nodes,
            time: start.elapsed(),
            pv: &pv,
        });
        searcher.prev_pv = pv.clone();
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
    use std::time::Instant;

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
        // The second search finds most of the work already done.
        let second = search(&kiwipete, &[], depth(5), &tt, &mut state, &stop, |_| {});
        assert!(
            second.nodes * 2 < first.nodes,
            "{} then {}",
            second.nodes,
            first.nodes
        );
        assert!(legal_moves(&kiwipete).contains(&second.best_move.unwrap()));

        // Cleared, both are as good as new: same search, same count.
        tt.clear();
        state.clear();
        let after_clear = search(&kiwipete, &[], depth(5), &tt, &mut state, &stop, |_| {});
        assert_eq!(after_clear.nodes, first.nodes);
        assert_eq!(after_clear.best_move, first.best_move);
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

//! The tree search: negamax alpha-beta with its pruning, reductions and
//! extensions, and the quiescence search below it. The parent module's
//! documentation explains how the pieces fit together.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::history::{Arrival, Context, Killers, NO_KILLERS, add_killer, history_bonus};
use super::ordering::{MovePicker, Orderer, is_tactical};
use super::params::Params;
use super::reductions::reduction as reduction_for;
use super::see::{loses_no_material, see};
use super::tt::{Bound, Entry};
use super::{
    DRAW, INFINITY, Limits, MATE, MATE_BOUND, MAX_PLY, SearchState, TranspositionTable, mate_in,
};
use crate::board::Position;
use crate::endgame;
use crate::movegen::{
    Checks, fill_legal_captures, fill_legal_moves, has_legal_move_given, is_legal,
};
use crate::types::{Bitboard, Move, MoveKind, MoveList, Piece, PieceType, Square};

/// The clock and the stop flag are checked once per this many nodes: reading
/// the clock costs more than searching a node.
const CHECK_INTERVAL: u64 = 1024;
/// The shallowest depth at which null move pruning is tried.
const NULL_MOVE_MIN_DEPTH: i32 = 3;
/// The shallowest depth at which late moves are reduced.
const LMR_MIN_DEPTH: i32 = 3;
/// Reverse futility pruning applies up to this depth.
const RFP_MAX_DEPTH: i32 = 6;
/// Late move pruning applies up to this depth; see `lmp_move_count`.
const LMP_MAX_DEPTH: i32 = 4;
/// Futility pruning applies up to this depth.
const FUTILITY_MAX_DEPTH: i32 = 6;
/// Internal iterative reduction applies from this depth.
const IIR_MIN_DEPTH: i32 = 4;
/// Exchanges are checked before searching a move up to this depth.
const SEE_PRUNING_MAX_DEPTH: i32 = 7;
/// Singular extensions apply from this depth.
const SINGULAR_MIN_DEPTH: i32 = 6;
/// A careful search (`Limits::careful`) does without null move pruning when the
/// side to move has at most this many pieces besides its king and pawns.
const ZUGZWANG_PIECES: u32 = 2;
/// No line gets more double extensions than this.
const MAX_DOUBLE_EXTENSIONS: i32 = 6;
/// Rough piece values for futility, pawn to king.
const VALUE: [i32; 6] = [100, 300, 300, 500, 900, 0];

/// How many moves a node at `depth` searches before late move pruning
/// skips its remaining quiet moves.
fn lmp_move_count(depth: i32, params: &Params) -> usize {
    ((params.lmp_base + params.lmp_factor * depth * depth) / 16) as usize
}

/// Working memory for the node at one ply. It is kept from node to node, so
/// that none has to set up lists of its own, which would take longer than
/// filling them.
pub(super) struct Desk {
    picker: MovePicker,
    /// Quiet moves searched without a cutoff, to be penalized if a later
    /// move cuts off.
    quiets_tried: MoveList,
    /// The best line found from here on.
    pub(super) pv: MoveList,
}

impl Desk {
    /// The desks for a whole search, one per ply.
    pub(super) fn all() -> Box<[Desk]> {
        (0..=MAX_PLY)
            .map(|_| Desk {
                picker: MovePicker::new(),
                quiets_tried: MoveList::new(),
                pv: MoveList::new(),
            })
            .collect()
    }
}

/// What a node leaves for the nodes below it to look at.
#[derive(Clone, Copy)]
struct Frame {
    /// The killer moves of the ply, kept across iterations.
    killers: Killers,
    /// The static evaluation; `None` in check.
    eval: Option<i32>,
    /// The move being searched; `None` for a null move.
    arrival: Option<Arrival>,
    /// The same move with its piece if it is quiet, and what its history
    /// depends on.
    quiet: Option<(Piece, Move)>,
    context: Context,
    /// The move left out while the search asks whether any other move
    /// comes close to it (singular extensions).
    excluded: Option<Move>,
    /// Double extensions on the line down to here.
    double_extensions: i32,
}

impl Frame {
    /// Whether the move being searched is a capture or promotion on `sq`.
    fn took_on(&self, sq: Square) -> bool {
        self.quiet.is_none() && self.arrival.is_some_and(|arrival| arrival.to() == sq)
    }

    const EMPTY: Frame = Frame {
        killers: NO_KILLERS,
        eval: None,
        arrival: None,
        quiet: None,
        context: Context::NONE,
        excluded: None,
        double_extensions: 0,
    };
}

/// A thread's place among those that search a position together.
#[derive(Clone, Copy)]
pub(super) struct Seat<'a> {
    /// 0 for the thread that keeps the limits and makes the reports.
    pub(super) index: usize,
    /// How many nodes each thread has visited, updated now and then. Empty
    /// for a thread that searches alone.
    pub(super) counts: &'a [AtomicU64],
}

impl Seat<'_> {
    /// The seat of a thread that searches alone.
    pub(super) const ALONE: Seat<'static> = Seat {
        index: 0,
        counts: &[],
    };

    /// About how many nodes the other threads have visited.
    pub(super) fn others_nodes(&self) -> u64 {
        self.counts
            .iter()
            .enumerate()
            .filter(|&(index, _)| index != self.index)
            .map(|(_, count)| count.load(Ordering::Relaxed))
            .sum()
    }
}

/// One search in progress.
pub(super) struct Searcher<'a> {
    tt: &'a TranspositionTable,
    state: &'a mut SearchState,
    seat: Seat<'a>,
    pub(super) nodes: u64,
    node_limit: u64,
    stop: &'a AtomicBool,
    pub(super) start: Instant,
    pub(super) hard_time: Option<Duration>,
    /// Whether the limits and the stop flag may cut the search short: once
    /// the first iteration is complete, or at any time if another thread
    /// will have a move ready.
    pub(super) interruptible: bool,
    /// Set once a limit is reached; every node then returns at once.
    pub(super) stopped: bool,
    /// Keys of the positions before the current node: the game history, then
    /// the search path down to the current node's parent.
    path: Vec<u64>,
    /// The principal variation of the previous iteration, tried first.
    pub(super) prev_pv: Vec<Move>,
    /// Root moves to leave out, because better lines have been found with
    /// them already (`Limits::lines`).
    pub(super) set_aside: Vec<Move>,
    frames: [Frame; MAX_PLY],
    /// Whether root moves get a full window (`Limits::exact_root_scores`).
    exact_root: bool,
    /// Whether to look out for zugzwang (`Limits::careful`).
    careful: bool,
    /// Root moves and their scores in the current iteration, when `exact_root` is set.
    pub(super) root_scores: Vec<(Move, i32)>,
    /// How many nodes the search has spent on each root move.
    root_effort: Vec<(Move, u64)>,
}

impl<'a> Searcher<'a> {
    pub(super) fn new(
        root: &Position,
        history: &[u64],
        limits: &Limits,
        tt: &'a TranspositionTable,
        state: &'a mut SearchState,
        stop: &'a AtomicBool,
        seat: Seat<'a>,
    ) -> Searcher<'a> {
        state.evaluator.reset(root);
        state.history.fade();
        Searcher {
            tt,
            state,
            seat,
            nodes: 0,
            node_limit: limits.nodes.unwrap_or(u64::MAX),
            stop,
            start: Instant::now(),
            hard_time: limits.hard_time,
            // Only the first thread has to have a move ready.
            interruptible: seat.index > 0,
            stopped: false,
            path: history.to_vec(),
            prev_pv: Vec::new(),
            set_aside: Vec::new(),
            frames: [Frame::EMPTY; MAX_PLY],
            exact_root: limits.exact_root_scores,
            careful: limits.careful,
            root_scores: Vec::new(),
            root_effort: Vec::new(),
        }
    }

    /// The best line found by the last search from the root.
    pub(super) fn pv(&self) -> Vec<Move> {
        self.state.desks[0].pv.to_vec()
    }

    /// Counts `nodes` more spent on the root move `mv`.
    fn add_effort(&mut self, mv: Move, nodes: u64) {
        match self.root_effort.iter_mut().find(|(other, _)| *other == mv) {
            Some((_, effort)) => *effort += nodes,
            None => self.root_effort.push((mv, nodes)),
        }
    }

    /// The share of all nodes that the search has spent on the root move
    /// `mv`, from 0 to 1. A high share means that the other moves were
    /// refuted easily: there is little left to think about.
    pub(super) fn effort_share(&self, mv: Move) -> f64 {
        let effort = self
            .root_effort
            .iter()
            .find(|(other, _)| *other == mv)
            .map_or(0, |&(_, effort)| effort);
        effort as f64 / self.nodes.max(1) as f64
    }

    /// Counts a node and tells whether the search must stop.
    fn visit(&mut self) -> bool {
        self.nodes += 1;
        if !self.interruptible {
            return false;
        }
        if self.nodes >= self.node_limit {
            self.stopped = true;
        } else if self.nodes.is_multiple_of(CHECK_INTERVAL) {
            if let Some(count) = self.seat.counts.get(self.seat.index) {
                count.store(self.nodes, Ordering::Relaxed);
            }
            let out_of_time = self
                .hard_time
                .is_some_and(|hard| self.start.elapsed() >= hard);
            if out_of_time || self.stop.load(Ordering::Relaxed) {
                self.stopped = true;
            }
        }
        self.stopped
    }

    /// The numbers the search goes by.
    #[inline(always)]
    fn params(&self) -> Params {
        #[cfg(feature = "tune")]
        return self.state.params;
        #[cfg(not(feature = "tune"))]
        Params::DEFAULT
    }

    /// The static evaluation of `pos`, the current position, for the side to
    /// move.
    fn evaluate(&mut self, pos: &Position) -> i32 {
        if let Some(score) = score_by_rule(pos) {
            return score;
        }
        let SearchState {
            evaluator,
            evaluations,
            ..
        } = &mut *self.state;
        let eval = evaluations.get(pos.key(), || evaluator.evaluate(pos));
        eval + self.state.corrections.get(pos)
    }

    /// Whether the evaluation says that the side to move at `ply` stands
    /// better than at its last turn, or if it was in check then, the one
    /// before. Without anything to compare with, it does.
    fn is_improving(&self, ply: usize) -> bool {
        let eval = |back: usize| {
            ply.checked_sub(back)
                .and_then(|earlier| self.frames[earlier].eval)
        };
        let before = eval(2).or_else(|| eval(4));
        eval(0).is_some_and(|now| before.is_none_or(|before| now > before))
    }

    /// What the history of the quiet moves of `pos`, the node at `ply`,
    /// depends on.
    fn context(&self, pos: &Position, ply: usize) -> Context {
        let arrival = |back: usize| {
            ply.checked_sub(back)
                .and_then(|earlier| self.frames[earlier].arrival)
        };
        Context {
            before: [arrival(1), arrival(2)],
            threats: pos.attacked_by(!pos.side_to_move()),
        }
    }

    /// Makes `mv` the best move at `ply`, followed by the best line found
    /// after it.
    fn extend_pv(&mut self, ply: usize, mv: Move) {
        let (upper, lower) = self.state.desks.split_at_mut(ply + 1);
        let pv = &mut upper[ply].pv;
        pv.clear();
        pv.push(mv);
        for &reply in lower[0].pv.iter() {
            pv.push(reply);
        }
    }

    /// Alpha-beta search of `pos` to `depth` plies. `checkers` are the pieces
    /// that give check in it. The best line found, if any beats `alpha`, is
    /// left on the desk of `ply`. `on_pv` tells whether every move from the
    /// root to here followed the previous iteration's best line.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn negamax(
        &mut self,
        pos: &Position,
        checkers: Bitboard,
        depth: i32,
        mut alpha: i32,
        beta: i32,
        ply: usize,
        on_pv: bool,
    ) -> i32 {
        self.state.desks[ply].pv.clear();
        if depth <= 0 {
            // From here on only captures are looked at, after which nothing
            // can repeat: a draw has to be noticed now.
            if ply > 0 && self.is_draw(pos, checkers) {
                self.visit();
                return DRAW;
            }
            return self.quiescence(pos, Some(checkers), alpha, beta, ply);
        }
        if self.visit() {
            return DRAW; // thrown away: the iteration is dropped
        }
        let excluded = self.frames[ply].excluded;
        // Whether any move is left out, so that the result does not hold for
        // the position as such.
        let partial = excluded.is_some() || (ply == 0 && !self.set_aside.is_empty());
        // At the root a move must be found even in a drawn position. The table
        // is not asked: it does not know what has been played before.
        if ply > 0 && excluded.is_none() && self.is_draw(pos, checkers) {
            return DRAW;
        }
        if ply >= MAX_PLY - 1 {
            return self.evaluate(pos);
        }

        let params = self.params();

        // A node searched with a window wider than one point can still
        // change the principal variation: a PV node. Every other node only
        // has to show that it fails high or low.
        let pv_node = beta - alpha > 1;

        let in_check = !checkers.is_empty();
        // An earlier search of this position, at least as deep as this one,
        // may already settle it. PV nodes, the root among them, are searched
        // anyway, so that the principal variation stays whole and exact.
        let stored = match excluded {
            None => self.tt.probe(pos.key(), ply),
            Some(_) => None,
        };
        if !pv_node
            && let Some(entry) = stored
            && entry.depth >= depth
            && entry.settles(alpha, beta)
        {
            return entry.score;
        }

        // The static evaluation, for the pruning below.
        let static_eval = if in_check {
            None
        } else if excluded.is_some() {
            self.frames[ply].eval
        } else {
            Some(self.evaluate(pos))
        };
        self.frames[ply].eval = static_eval;
        self.frames[ply].double_extensions = match ply {
            0 => 0,
            _ if excluded.is_some() => self.frames[ply].double_extensions,
            _ => self.frames[ply - 1].double_extensions,
        };

        // Outside PV nodes and check, the evaluation can settle the node or
        // rule out moves. A stored score is a better guess than the
        // evaluation, where its bound allows it.
        let pruning_eval = match static_eval {
            Some(eval) if !pv_node && excluded.is_none() => Some(match stored {
                Some(entry) if entry.improves(eval) => entry.score,
                _ => eval,
            }),
            _ => None,
        };

        // Reverse futility pruning: near the leaves, a position already far
        // above beta is unlikely to drop below it in the few plies left, so
        // the evaluation is taken as the score. Even less so if the side to
        // move has been improving its position. Not when beta is a mate score.
        if let Some(eval) = pruning_eval
            && depth <= RFP_MAX_DEPTH
            && mate_in(beta).is_none()
        {
            let margin = params.rfp_margin * depth
                - i32::from(self.is_improving(ply)) * params.rfp_improving;
            if eval - margin >= beta {
                return if has_legal_move_given(pos, checkers) {
                    eval
                } else {
                    DRAW
                };
            }
        }

        // Null move pruning: let the opponent move twice in a row. If a
        // shallower search shows that even then the score stays at beta or
        // above, a real move would almost surely do as well: cut off. Only
        // tried when the evaluation gives hope: near the leaves it must be
        // clearly above beta. Not in check (the king could be taken), not right
        // after another pass, and not with only pawns left besides the king,
        // where having to move can be a burden (zugzwang) and passing would
        // flatter the position. With few pieces that happens too, but seldom
        // enough that a game is better served by the speed; an analysis is not.
        if let Some(eval) = pruning_eval
            && eval >= beta
            && depth >= NULL_MOVE_MIN_DEPTH
            && static_eval.is_some_and(|eval| {
                let improving = i32::from(self.is_improving(ply)) * params.nmp_improving;
                eval >= beta + params.nmp_margin - params.nmp_margin_depth * depth - improving
            })
            && ply > 0
            && self.frames[ply - 1].arrival.is_some()
            && has_pieces(pos)
            && !(self.careful && is_zugzwang_prone(pos))
        {
            if !has_legal_move_given(pos, checkers) {
                return DRAW; // stalemate
            }
            let reduction = (params.nmp_base + params.nmp_depth * depth) >> 10;
            self.frames[ply].arrival = None;
            self.frames[ply].quiet = None;
            self.path.push(pos.key());
            let passed = pos.make_null_move();
            self.tt.prefetch(passed.key());
            let score = -self.negamax(
                &passed,
                Bitboard::EMPTY,
                depth - 1 - reduction,
                -beta,
                -beta + 1,
                ply + 1,
                false,
            );
            self.path.pop();
            if self.stopped {
                return DRAW;
            }
            if score >= beta {
                // A mate found after passing says nothing about real moves.
                return if mate_in(score).is_some() {
                    beta
                } else {
                    score
                };
            }
        }

        // In check, mate comes first: on the hundredth half-move it still
        // counts.
        if ply > 0 && pos.halfmove_clock() >= 100 && has_legal_move_given(pos, checkers) {
            return DRAW;
        }

        let pv_move = if on_pv {
            self.prev_pv.get(ply).copied()
        } else {
            None
        };
        // The move to try first: the previous iteration's best line, or else
        // the best move the table remembers. That one may belong to another
        // position with nearly the same key.
        let first_move = pv_move
            .or(stored.and_then(|entry| entry.mv))
            .filter(|&mv| is_legal(pos, mv, checkers))
            .filter(|mv| ply > 0 || !self.set_aside.contains(mv));
        // Internal iterative reduction: with no move from an earlier search
        // to try first, the ordering is only a guess, so the node is searched
        // a ply shallower. A later visit finds the move this search stores.
        let depth = if depth >= IIR_MIN_DEPTH && first_move.is_none() && excluded.is_none() {
            depth - 1
        } else {
            depth
        };

        // Singular extensions: when every other move is clearly worse than
        // the stored one, that move is the only good one here, and is
        // searched deeper. The search of the others may also show that even
        // without that move the node beats beta.
        let mut first_extension = 0;
        if ply > 0
            && depth >= SINGULAR_MIN_DEPTH
            && excluded.is_none()
            && let Some(entry) = stored
            && let Some(mv) = entry.mv
            && first_move == Some(mv)
            && entry.depth >= depth - 3
            && entry.bound != Bound::Upper
            && mate_in(entry.score).is_none()
        {
            let target = entry.score - params.singular_margin * depth / 16;
            self.frames[ply].excluded = Some(mv);
            let score = self.negamax(
                pos,
                checkers,
                (depth - 1) / 2,
                target - 1,
                target,
                ply,
                false,
            );
            self.frames[ply].excluded = None;
            self.state.desks[ply].pv.clear();
            if self.stopped {
                return DRAW;
            }
            if score < target {
                first_extension = 1;
                if !pv_node
                    && score < target - params.double_extension
                    && self.frames[ply].double_extensions < MAX_DOUBLE_EXTENSIONS
                {
                    first_extension = 2;
                    self.frames[ply].double_extensions += 1;
                }
            } else if !pv_node && target >= beta {
                return target;
            } else if entry.score >= beta {
                first_extension = -1;
            }
        }

        // The moves are generated as late as possible: the pruning above often
        // makes them unnecessary, and so does the first move if it cuts off.
        let context = self.context(pos, ply);
        self.frames[ply].context = context;
        let mut waiting = if excluded.is_none() { first_move } else { None };
        let set_aside = excluded.or(first_move);
        let mut laid_out = waiting.is_none();
        if laid_out && !self.lay_out_moves(pos, checkers, set_aside, &context, ply) {
            return if in_check {
                -MATE + ply as i32
            } else {
                DRAW // stalemate
            };
        }
        self.state.desks[ply].quiets_tried.clear();

        // With exact root scores every root move gets the full window, so no
        // move is merely shown to be worse than the best: each is scored.
        let exact = ply == 0 && self.exact_root;
        if exact {
            self.root_scores.clear();
        }
        // When a capture is the move to beat, quiet moves rarely are best.
        let first_is_tactical = first_move.is_some_and(|mv| is_tactical(pos, mv));
        let original_alpha = alpha;
        let mut best = -INFINITY;
        let mut best_move = None;
        let checks = Checks::new(pos);
        self.path.push(pos.key());
        let mut index = 0;
        loop {
            let next = waiting.take().or_else(|| {
                if !laid_out {
                    laid_out = true;
                    self.lay_out_moves(pos, checkers, set_aside, &context, ply);
                }
                self.state.desks[ply].picker.next()
            });
            let Some(mv) = next else {
                break;
            };
            if ply == 0 && self.set_aside.contains(&mv) {
                continue;
            }
            let is_quiet = !is_tactical(pos, mv);
            let quiet = pos.piece_on(mv.from()).filter(|_| is_quiet);
            let quiet = quiet.map(|piece| (piece, mv));
            let gives_check = checks.given_by(pos, mv);
            let on_line = Some(mv) == pv_move;

            // Shallow pruning, once a move has been searched and the node is
            // not already lost to a mate.
            let may_skip = ply > 0 && index > 0 && best > -MATE_BOUND && !in_check;
            // Late move pruning: near the leaves, the quiet moves at the back
            // of the list are skipped. Futility pruning: when the evaluation
            // is so far below alpha that a quiet move cannot be expected to
            // close the gap, it is skipped. Neither applies in PV nodes, whose
            // score should be exact.
            if may_skip
                && !pv_node
                && is_quiet
                && !gives_check
                && let Some(eval) = pruning_eval.or(static_eval)
            {
                let late = depth <= LMP_MAX_DEPTH && index >= lmp_move_count(depth, &params);
                let futile = depth <= FUTILITY_MAX_DEPTH
                    && eval + params.futility_base + params.futility_margin * depth <= alpha;
                if late || futile {
                    // The same goes for all quiet moves still to come.
                    let picker = &mut self.state.desks[ply].picker;
                    index +=
                        1 + picker.retain(|mv| is_tactical(pos, mv) || checks.given_by(pos, mv));
                    continue;
                }
            }
            let history = match quiet {
                Some(_) => self.state.history.quiet(pos, mv, &context),
                None => 0,
            };
            // Moves that lose more material than the depth left could make up
            // for are skipped; in PV nodes only if they lose twice as much.
            // Elsewhere a quiet move may lose more if it has done well before,
            // and less if it has not.
            if may_skip && depth <= SEE_PRUNING_MAX_DEPTH {
                let margin = match is_quiet {
                    true => params.see_quiet * depth,
                    false => params.see_capture * depth,
                };
                let margin = if pv_node {
                    2 * margin
                } else {
                    (margin + history / params.see_history).max(0)
                };
                if see(pos, mv) < -margin {
                    index += 1;
                    continue;
                }
            }

            // Check extension: a move that gives check is searched a ply
            // deeper, so that forcing lines are seen to their end. Not if it
            // just loses the piece.
            let mut extension = i32::from(gives_check && loses_no_material(pos, mv));
            // In PV nodes so is taking back: until then the material does not
            // tell who is ahead.
            if pv_node && !is_quiet && ply > 0 && self.frames[ply - 1].took_on(mv.to()) {
                extension = 1;
            }
            if index == 0 && first_extension != 0 {
                extension = first_extension;
            }
            let new_depth = depth - 1 + extension;

            self.tt.prefetch(pos.likely_key_after(mv));
            let child = pos.make_move(mv);
            let child_checkers = if gives_check {
                child.checkers()
            } else {
                Bitboard::EMPTY
            };
            self.frames[ply].arrival = Arrival::of(pos, mv);
            self.frames[ply].quiet = quiet;
            self.state.evaluator.push(pos, mv);
            let nodes_before = self.nodes;
            let mut score;
            if exact {
                score = -self.negamax(
                    &child,
                    child_checkers,
                    new_depth,
                    -INFINITY,
                    INFINITY,
                    ply + 1,
                    on_line,
                );
            } else if index == 0 {
                score = -self.negamax(
                    &child,
                    child_checkers,
                    new_depth,
                    -beta,
                    -alpha,
                    ply + 1,
                    on_line,
                );
            } else {
                // Late move reductions: a quiet move this far down the list
                // is unlikely to be best, so it is first searched shallower.
                // Never for a move that gives check or escapes one.
                let mut reduction = 0;
                if depth >= LMR_MIN_DEPTH && is_quiet && !in_check && !gives_check {
                    // Worked out in 1024ths of a ply.
                    let mut scaled = reduction_for(depth, index, &params);
                    if pv_node {
                        scaled -= params.lmr_pv;
                    }
                    if first_is_tactical {
                        scaled += 1024;
                    }
                    if self.frames[ply].killers.contains(&mv) {
                        scaled -= params.lmr_killer;
                    }
                    scaled -= history * 1024 / params.lmr_history;
                    reduction = (scaled >> 10).clamp(0, depth - 2);
                }
                // Principal variation search: the first move is most likely
                // the best, so a later move only has to be shown no better
                // than alpha, which a null window around alpha does quickly.
                score = -self.negamax(
                    &child,
                    child_checkers,
                    new_depth - reduction,
                    -alpha - 1,
                    -alpha,
                    ply + 1,
                    on_line,
                );
                // A reduced move that beats alpha after all gets its full
                // depth. The second look also tells whether the first one was
                // right about the move, which is worth remembering.
                if reduction > 0 && score > alpha && !self.stopped {
                    score = -self.negamax(
                        &child,
                        child_checkers,
                        new_depth,
                        -alpha - 1,
                        -alpha,
                        ply + 1,
                        on_line,
                    );
                    if !self.stopped
                        && let Some((piece, mv)) = quiet
                    {
                        let bonus = history_bonus(depth, params.bonus_scale, params.bonus_max);
                        let bonus = if score > alpha { bonus } else { -bonus / 2 };
                        let history = &mut self.state.history;
                        history.update_quiet(piece, mv, &context, bonus);
                    }
                }
                // A move that does better than alpha at full depth is
                // searched again with the full window, for its exact score
                // and line.
                if score > alpha && score < beta && !self.stopped {
                    score = -self.negamax(
                        &child,
                        child_checkers,
                        new_depth,
                        -beta,
                        -alpha,
                        ply + 1,
                        on_line,
                    );
                }
            }
            self.state.evaluator.pop();
            // A double extension was for the first move's line only.
            if index == 0 && first_extension == 2 {
                self.frames[ply].double_extensions -= 1;
            }
            if self.stopped {
                break;
            }
            if ply == 0 {
                self.add_effort(mv, self.nodes - nodes_before);
            }
            index += 1;
            if exact {
                self.root_scores.push((mv, score));
            }
            if score > best {
                best = score;
                if score > alpha {
                    alpha = score;
                    best_move = Some(mv);
                    self.extend_pv(ply, mv);
                    if alpha >= beta {
                        if is_quiet {
                            self.reward_cutoff(pos, mv, depth, ply, &context);
                        }
                        break;
                    }
                }
            }
            if is_quiet {
                self.state.desks[ply].quiets_tried.push(mv);
            }
        }
        self.path.pop();

        // No move was good enough here, so the opponent's last move was a good
        // one.
        if best <= original_alpha
            && !self.stopped
            && !partial
            && ply > 0
            && let Some((piece, mv)) = self.frames[ply - 1].quiet
        {
            let bonus = history_bonus(depth, params.bonus_scale, params.bonus_max) / 2;
            let context = self.frames[ply - 1].context;
            let history = &mut self.state.history;
            history.update_quiet(piece, mv, &context, bonus);
        }

        // An interrupted search knows nothing for sure, and one that left
        // out a move nothing about the whole position: store nothing.
        if !self.stopped && !partial {
            let bound = if best >= beta {
                Bound::Lower
            } else if best > original_alpha {
                Bound::Exact
            } else {
                Bound::Upper
            };
            // The evaluation learns from what the search found, unless that
            // hinges on a capture, the score is only a bound on the wrong
            // side of the evaluation, or the network was not asked at all.
            if let Some(eval) = static_eval
                && mate_in(best).is_none()
                && score_by_rule(pos).is_none()
                && best_move.is_none_or(|mv| !is_tactical(pos, mv))
                && !(bound == Bound::Lower && best <= eval)
                && !(bound == Bound::Upper && best >= eval)
            {
                let step = (best - eval) * depth * params.correction_rate / 16;
                self.state.corrections.update(pos, step);
            }
            let entry = Entry {
                mv: best_move,
                score: best,
                depth,
                bound,
            };
            self.tt.store(pos.key(), entry, ply);
        }
        // Only the excluded move is legal: nothing else comes close.
        if best == -INFINITY {
            return original_alpha;
        }
        best
    }

    /// Generates the moves of `pos`, the node at `ply`, and orders them on its
    /// desk, all but `set_aside`: the first move, searched before the others,
    /// or the excluded one. Returns whether there is any legal move at all.
    fn lay_out_moves(
        &mut self,
        pos: &Position,
        checkers: Bitboard,
        set_aside: Option<Move>,
        context: &Context,
        ply: usize,
    ) -> bool {
        let SearchState { desks, history, .. } = &mut *self.state;
        let picker = &mut desks[ply].picker;
        fill_legal_moves(pos, checkers, context.threats, &mut picker.moves);
        let orderer = Orderer {
            killers: &self.frames[ply].killers,
            history,
            context,
        };
        picker.order(pos, set_aside, &orderer);
        if set_aside.is_some() {
            picker.next();
        }
        !picker.moves.is_empty()
    }

    /// Learns from a quiet move that cut off at `ply`: it becomes a killer
    /// move there, its history scores rise, and the quiet moves tried before
    /// it in vain lose history score.
    fn reward_cutoff(
        &mut self,
        pos: &Position,
        mv: Move,
        depth: i32,
        ply: usize,
        context: &Context,
    ) {
        let params = self.params();
        let bonus = history_bonus(depth, params.bonus_scale, params.bonus_max);
        let malus = history_bonus(depth, params.malus_scale, params.malus_max);
        add_killer(&mut self.frames[ply].killers, mv);
        let SearchState { history, desks, .. } = &mut *self.state;
        let mut update = |mv: Move, bonus| {
            if let Some(piece) = pos.piece_on(mv.from()) {
                history.update_quiet(piece, mv, context, bonus);
            }
        };
        update(mv, bonus);
        for &other in desks[ply].quiets_tried.iter() {
            update(other, -malus);
        }
    }

    /// Searches only captures and promotions (all moves when in check) until
    /// the position is quiet. Outside check the side to move may also "stand
    /// pat": decline every capture and take the static evaluation.
    /// `checkers` are the pieces that give check, if known already.
    pub(super) fn quiescence(
        &mut self,
        pos: &Position,
        checkers: Option<Bitboard>,
        mut alpha: i32,
        beta: i32,
        ply: usize,
    ) -> i32 {
        if self.visit() {
            return DRAW;
        }
        if ply >= MAX_PLY - 1 {
            return self.evaluate(pos);
        }

        let params = self.params();
        let pv_node = beta - alpha > 1;
        let stored = self.tt.probe(pos.key(), ply);
        if !pv_node
            && let Some(entry) = stored
            && entry.settles(alpha, beta)
        {
            return entry.score;
        }

        let checkers = checkers.unwrap_or_else(|| pos.checkers());
        let in_check = !checkers.is_empty();
        let original_alpha = alpha;
        let mut best = -INFINITY;
        if !in_check {
            best = self.evaluate(pos);
            if let Some(entry) = stored
                && entry.improves(best)
            {
                best = entry.score;
            }
            if best >= beta {
                return best;
            }
            alpha = alpha.max(best);
        }
        let stand_pat = best;
        let bare = !pos.occupied_by(pos.side_to_move()).more_than_one();

        // In check every escape is searched; otherwise only the captures and
        // promotions, generated without the quiet moves. Those that lose
        // material once the opponent takes back cannot raise the score above
        // standing pat, so they are not searched.
        if in_check {
            let context = self.context(pos, ply);
            let SearchState { desks, history, .. } = &mut *self.state;
            let picker = &mut desks[ply].picker;
            fill_legal_moves(pos, checkers, context.threats, &mut picker.moves);
            if picker.moves.is_empty() {
                return -MATE + ply as i32;
            }
            picker.order(
                pos,
                stored.and_then(|entry| entry.mv),
                &Orderer {
                    killers: &NO_KILLERS,
                    history,
                    context: &context,
                },
            );
        } else {
            let picker = &mut self.state.desks[ply].picker;
            fill_legal_captures(pos, checkers, &mut picker.moves);
            if picker.moves.is_empty() && !has_legal_move_given(pos, checkers) {
                return DRAW; // stalemate
            }
            picker.moves.retain(|mv| loses_no_material(pos, mv));
            picker.order_safe_captures(pos);
        }
        let mut best_move = None;
        while let Some(mv) = self.state.desks[ply].picker.next() {
            // A capture that would leave the score clearly below alpha even
            // with its victim won outright is not worth searching. Except
            // for a bare king, which may save the draw by it.
            if !in_check && !bare && !matches!(mv.kind(), MoveKind::Promotion(_)) {
                let victim = pos
                    .piece_on(mv.to())
                    .map_or(PieceType::Pawn, |piece| piece.piece_type());
                let hoped = stand_pat + VALUE[victim.index()] + params.qs_futility;
                if hoped <= alpha {
                    best = best.max(hoped);
                    continue;
                }
            }
            self.tt.prefetch(pos.likely_key_after(mv));
            self.frames[ply].arrival = Arrival::of(pos, mv);
            self.state.evaluator.push(pos, mv);
            let score = -self.quiescence(&pos.make_move(mv), None, -beta, -alpha, ply + 1);
            self.state.evaluator.pop();
            if self.stopped {
                break;
            }
            if score > best {
                best = score;
                if score > alpha {
                    alpha = score;
                    best_move = Some(mv);
                    if alpha >= beta {
                        break;
                    }
                }
            }
        }
        if !self.stopped {
            let bound = if best >= beta {
                Bound::Lower
            } else if best > original_alpha && pv_node {
                Bound::Exact
            } else {
                Bound::Upper
            };
            let entry = Entry {
                mv: best_move,
                score: best,
                depth: 0,
                bound,
            };
            self.tt.store(pos.key(), entry, ply);
        }
        best
    }

    /// Whether `pos` is a draw where it stands in the search: by repetition, by
    /// the fifty-move rule, or because neither side can win any more.
    ///
    /// Out of check the fifty-move rule holds even without legal moves (a
    /// stalemate). In check, mate comes first, so the rule waits for the moves.
    fn is_draw(&self, pos: &Position, checkers: Bitboard) -> bool {
        (pos.halfmove_clock() >= 100 && checkers.is_empty())
            || self.is_repetition(pos)
            || endgame::is_drawn(pos)
    }

    /// Whether `pos` repeats an earlier position of the game or the search
    /// path. Only positions since the last capture or pawn move can match,
    /// and only every second one has the same side to move.
    fn is_repetition(&self, pos: &Position) -> bool {
        let window = usize::from(pos.halfmove_clock()).min(self.path.len());
        (2..=window)
            .step_by(2)
            .any(|distance| self.path[self.path.len() - distance] == pos.key())
    }
}

/// The score of positions that the rules of the game or of endgame theory
/// decide, so that the network need not be asked.
fn score_by_rule(pos: &Position) -> Option<i32> {
    if endgame::is_drawn(pos) {
        return Some(DRAW);
    }
    endgame::score(pos)
}

/// Whether the side to move has so few pieces besides its king and pawns that
/// it may well be in zugzwang: any move makes its position worse.
fn is_zugzwang_prone(pos: &Position) -> bool {
    let pieces = pos.occupied_by(pos.side_to_move()) & !pos.pieces(PieceType::Pawn);
    pieces.popcount() <= 1 + ZUGZWANG_PIECES
}

/// Whether the side to move has a knight, bishop, rook or queen.
fn has_pieces(pos: &Position) -> bool {
    let us = pos.side_to_move();
    [
        PieceType::Knight,
        PieceType::Bishop,
        PieceType::Rook,
        PieceType::Queen,
    ]
    .into_iter()
    .any(|piece_type| !pos.pieces_of(us, piece_type).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_moves_are_kept_out_of_pawn_endgames() {
        let pawns_only = Position::from_fen("4k3/4p3/8/8/8/8/4P3/4K3 w - - 0 1").unwrap();
        assert!(!has_pieces(&pawns_only));
        // Only the side to move counts: white has a knight, black does not.
        let knight = Position::from_fen("4k3/4p3/8/8/8/8/4P3/4KN2 w - - 0 1").unwrap();
        assert!(has_pieces(&knight));
        assert!(!has_pieces(&knight.make_null_move()));
    }
}

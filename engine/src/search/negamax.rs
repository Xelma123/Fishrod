//! The tree search: negamax alpha-beta with its pruning, reductions and
//! extensions, and the quiescence search below it. The parent module's
//! documentation explains how the pieces fit together.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::history::{Arrival, Context, Killers, NO_KILLERS, add_killer, history_bonus};
use super::ordering::{OrderedMoves, Orderer, tactical_score};
use super::params::Params;
use super::reductions::reduction as reduction_for;
use super::see::{loses_no_material, see};
use super::tt::{Bound, Entry};
use super::{
    DRAW, INFINITY, Limits, MATE, MATE_BOUND, MAX_PLY, SearchState, TranspositionTable,
    insufficient_material, mate_in,
};
use crate::board::Position;
use crate::endgame;
use crate::movegen::{has_legal_move, legal_captures, legal_moves};
use crate::types::{Move, MoveKind, MoveList, PieceType};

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
/// No line gets more double extensions than this.
const MAX_DOUBLE_EXTENSIONS: i32 = 6;
/// Rough piece values for futility, pawn to king.
const VALUE: [i32; 6] = [100, 300, 300, 500, 900, 0];

/// How many moves a node at `depth` searches before late move pruning
/// skips its remaining quiet moves.
fn lmp_move_count(depth: i32, params: &Params) -> usize {
    ((params.lmp_base + params.lmp_factor * depth * depth) / 16) as usize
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
    /// The move left out while the search asks whether any other move
    /// comes close to it (singular extensions).
    excluded: Option<Move>,
    /// Double extensions on the line down to here.
    double_extensions: i32,
}

impl Frame {
    const EMPTY: Frame = Frame {
        killers: NO_KILLERS,
        eval: None,
        arrival: None,
        excluded: None,
        double_extensions: 0,
    };
}

/// One search in progress.
pub(super) struct Searcher<'a> {
    tt: &'a TranspositionTable,
    state: &'a mut SearchState,
    pub(super) nodes: u64,
    node_limit: u64,
    stop: &'a AtomicBool,
    pub(super) start: Instant,
    pub(super) hard_time: Option<Duration>,
    /// Whether the limits and the stop flag may cut the search short: true
    /// once the first iteration is complete.
    pub(super) interruptible: bool,
    /// Set once a limit is reached; every node then returns at once.
    pub(super) stopped: bool,
    /// Keys of the positions before the current node: the game history, then
    /// the search path down to the current node's parent.
    path: Vec<u64>,
    /// The principal variation of the previous iteration, tried first.
    pub(super) prev_pv: MoveList,
    frames: [Frame; MAX_PLY],
    /// Whether root moves get a full window (`Limits::exact_root_scores`).
    exact_root: bool,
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
    ) -> Searcher<'a> {
        state.evaluator.reset(root);
        Searcher {
            tt,
            state,
            nodes: 0,
            node_limit: limits.nodes.unwrap_or(u64::MAX),
            stop,
            start: Instant::now(),
            hard_time: limits.hard_time,
            interruptible: false,
            stopped: false,
            path: history.to_vec(),
            prev_pv: MoveList::new(),
            frames: [Frame::EMPTY; MAX_PLY],
            exact_root: limits.exact_root_scores,
            root_scores: Vec::new(),
            root_effort: Vec::new(),
        }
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

    /// Alpha-beta search of `pos` to `depth` plies. Fills `pv` with the best
    /// line found when it beats `alpha`. `on_pv` tells whether every move from
    /// the root to here followed the previous iteration's best line.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn negamax(
        &mut self,
        pos: &Position,
        depth: i32,
        mut alpha: i32,
        beta: i32,
        ply: usize,
        on_pv: bool,
        pv: &mut MoveList,
    ) -> i32 {
        pv.clear();
        if depth <= 0 {
            return self.quiescence(pos, alpha, beta, ply);
        }
        if self.visit() {
            return DRAW; // thrown away: the iteration is dropped
        }
        let excluded = self.frames[ply].excluded;
        // At the root a move must be found even in a drawn position.
        if ply > 0 && excluded.is_none() && (self.is_repetition(pos) || insufficient_material(pos))
        {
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

        // Out of check, the fifty-move rule makes this a draw whatever the
        // table says, even without legal moves (a stalemate). In check, mate
        // comes first, so the rule waits for the moves.
        if ply > 0 && pos.halfmove_clock() >= 100 && pos.checkers().is_empty() {
            return DRAW;
        }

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

        // The moves are generated only after the pruning below, which often
        // makes them unnecessary.
        let in_check = !pos.checkers().is_empty();
        let mut child_pv = MoveList::new();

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
        // the evaluation is taken as the score. Not when beta is a mate score.
        if let Some(eval) = pruning_eval
            && depth <= RFP_MAX_DEPTH
            && mate_in(beta).is_none()
            && eval - params.rfp_margin * depth >= beta
        {
            return if has_legal_move(pos) { eval } else { DRAW };
        }

        // Null move pruning: let the opponent move twice in a row. If a
        // shallower search shows that even then the score stays at beta or
        // above, a real move would almost surely do as well: cut off. Not in
        // check (the king could be taken), not right after another pass, and
        // not with only pawns left besides the king, where having to move can
        // be a burden (zugzwang) and passing would flatter the position.
        if let Some(eval) = pruning_eval
            && eval >= beta
            && depth >= NULL_MOVE_MIN_DEPTH
            && ply > 0
            && self.frames[ply - 1].arrival.is_some()
            && has_pieces(pos)
        {
            if !has_legal_move(pos) {
                return DRAW; // stalemate
            }
            let reduction = (params.nmp_base + params.nmp_depth * depth) >> 10;
            self.frames[ply].arrival = None;
            self.path.push(pos.key());
            let score = -self.negamax(
                &pos.make_null_move(),
                depth - 1 - reduction,
                -beta,
                -beta + 1,
                ply + 1,
                false,
                &mut child_pv,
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

        let moves = legal_moves(pos);
        if moves.is_empty() {
            return if in_check {
                -MATE + ply as i32
            } else {
                DRAW // stalemate
            };
        }
        // Checked after mate: a mate on the hundredth half-move still counts.
        if ply > 0 && pos.halfmove_clock() >= 100 {
            return DRAW;
        }

        let pv_move = if on_pv {
            self.prev_pv.get(ply).copied()
        } else {
            None
        };
        // The move to try first: the previous iteration's best line, or else
        // the best move the table remembers.
        let first_move = pv_move.or(stored.and_then(|entry| entry.mv));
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
            && moves.contains(&mv)
        {
            let target = entry.score - params.singular_margin * depth / 16;
            self.frames[ply].excluded = Some(mv);
            let score = self.negamax(
                pos,
                (depth - 1) / 2,
                target - 1,
                target,
                ply,
                false,
                &mut child_pv,
            );
            self.frames[ply].excluded = None;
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

        // With exact root scores every root move gets the full window, so no
        // move is merely shown to be worse than the best: each is scored.
        let exact = ply == 0 && self.exact_root;
        if exact {
            self.root_scores.clear();
        }
        // When a capture is the move to beat, quiet moves rarely are best.
        let first_is_tactical = first_move.is_some_and(|mv| tactical_score(pos, mv).is_some());
        let original_alpha = alpha;
        let mut best = -INFINITY;
        let mut best_move = None;
        // Quiet moves searched without a cutoff, to be penalized if a later
        // move cuts off.
        let mut quiets_tried = MoveList::new();
        let context = self.context(pos, ply);
        let ordered = OrderedMoves::new(
            pos,
            moves,
            first_move,
            &Orderer {
                killers: &self.frames[ply].killers,
                history: &self.state.history,
                context: &context,
            },
        );
        self.path.push(pos.key());
        let mut index = 0;
        for mv in ordered {
            if Some(mv) == excluded {
                continue;
            }
            let is_quiet = tactical_score(pos, mv).is_none();
            let child = pos.make_move(mv);
            let gives_check = !child.checkers().is_empty();
            let on_line = Some(mv) == pv_move;
            let history = if is_quiet {
                self.state.history.quiet(pos, mv, &context)
            } else {
                0
            };

            // Shallow pruning, once a move has been searched and the node is
            // not already lost to a mate.
            if !pv_node
                && let Some(eval) = pruning_eval.or(static_eval)
                && index > 0
                && best > -MATE_BOUND
            {
                // Late move pruning: near the leaves, the quiet moves at the
                // back of the list are skipped. Futility pruning: when the
                // evaluation is so far below alpha that a quiet move cannot
                // be expected to close the gap, it is skipped.
                if is_quiet && !gives_check {
                    let late = depth <= LMP_MAX_DEPTH && index >= lmp_move_count(depth, &params);
                    let futile = depth <= FUTILITY_MAX_DEPTH
                        && eval + params.futility_base + params.futility_margin * depth <= alpha;
                    if late || futile {
                        index += 1;
                        continue;
                    }
                }
                // Moves that lose more material than the depth left could
                // make up for are skipped.
                if depth <= SEE_PRUNING_MAX_DEPTH {
                    let margin = match is_quiet {
                        true => params.see_quiet * depth,
                        false => params.see_capture * depth,
                    };
                    if see(pos, mv) < -margin {
                        index += 1;
                        continue;
                    }
                }
            }

            // Check extension: a move that gives check is searched a ply
            // deeper, so that forcing lines are seen to their end.
            let mut extension = i32::from(gives_check);
            if index == 0 && first_extension != 0 {
                extension = first_extension;
            }
            let new_depth = depth - 1 + extension;

            self.frames[ply].arrival = Arrival::of(pos, mv);
            self.state.evaluator.push(pos, mv);
            let nodes_before = self.nodes;
            let mut score;
            if exact {
                score = -self.negamax(
                    &child,
                    new_depth,
                    -INFINITY,
                    INFINITY,
                    ply + 1,
                    on_line,
                    &mut child_pv,
                );
            } else if index == 0 {
                score = -self.negamax(
                    &child,
                    new_depth,
                    -beta,
                    -alpha,
                    ply + 1,
                    on_line,
                    &mut child_pv,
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
                    scaled -= history * 1024 / params.lmr_history;
                    reduction = (scaled >> 10).clamp(0, depth - 2);
                }
                // Principal variation search: the first move is most likely
                // the best, so a later move only has to be shown no better
                // than alpha, which a null window around alpha does quickly.
                score = -self.negamax(
                    &child,
                    new_depth - reduction,
                    -alpha - 1,
                    -alpha,
                    ply + 1,
                    on_line,
                    &mut child_pv,
                );
                // A reduced move that beats alpha after all gets its full
                // depth. The second look also tells whether the first one was
                // right about the move, which is worth remembering.
                if reduction > 0 && score > alpha && !self.stopped {
                    score = -self.negamax(
                        &child,
                        new_depth,
                        -alpha - 1,
                        -alpha,
                        ply + 1,
                        on_line,
                        &mut child_pv,
                    );
                    if !self.stopped {
                        let bonus = history_bonus(depth, params.bonus_scale, params.bonus_max);
                        let bonus = if score > alpha { bonus } else { -bonus / 2 };
                        self.state.history.update_quiet(pos, mv, &context, bonus);
                    }
                }
                // A move that does better than alpha at full depth is
                // searched again with the full window, for its exact score
                // and line.
                if score > alpha && score < beta && !self.stopped {
                    score = -self.negamax(
                        &child,
                        new_depth,
                        -beta,
                        -alpha,
                        ply + 1,
                        on_line,
                        &mut child_pv,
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
                    pv.clear();
                    pv.push(mv);
                    for &reply in child_pv.iter() {
                        pv.push(reply);
                    }
                    if alpha >= beta {
                        if is_quiet {
                            self.reward_cutoff(pos, mv, depth, ply, &context, &quiets_tried);
                        }
                        break;
                    }
                }
            }
            if is_quiet {
                quiets_tried.push(mv);
            }
        }
        self.path.pop();

        // An interrupted search knows nothing for sure, and one that left
        // out a move nothing about the whole position: store nothing.
        if !self.stopped && excluded.is_none() {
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
                && best_move.is_none_or(|mv| tactical_score(pos, mv).is_none())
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
        tried_in_vain: &MoveList,
    ) {
        let params = self.params();
        let bonus = history_bonus(depth, params.bonus_scale, params.bonus_max);
        let malus = history_bonus(depth, params.malus_scale, params.malus_max);
        add_killer(&mut self.frames[ply].killers, mv);
        let history = &mut self.state.history;
        history.update_quiet(pos, mv, context, bonus);
        for &other in tried_in_vain.iter() {
            history.update_quiet(pos, other, context, -malus);
        }
    }

    /// Searches only captures and promotions (all moves when in check) until
    /// the position is quiet. Outside check the side to move may also "stand
    /// pat": decline every capture and take the static evaluation.
    pub(super) fn quiescence(
        &mut self,
        pos: &Position,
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

        let in_check = !pos.checkers().is_empty();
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
        let ordered = if in_check {
            let moves = legal_moves(pos);
            if moves.is_empty() {
                return -MATE + ply as i32;
            }
            OrderedMoves::new(
                pos,
                moves,
                stored.and_then(|entry| entry.mv),
                &Orderer {
                    killers: &NO_KILLERS,
                    history: &self.state.history,
                    context: &self.context(pos, ply),
                },
            )
        } else {
            let captures = legal_captures(pos);
            if captures.is_empty() && !has_legal_move(pos) {
                return DRAW; // stalemate
            }
            let mut candidates = MoveList::new();
            for &mv in captures.iter() {
                if loses_no_material(pos, mv) {
                    candidates.push(mv);
                }
            }
            OrderedMoves::safe_captures(pos, candidates)
        };
        let mut best_move = None;
        for mv in ordered {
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
            self.frames[ply].arrival = Arrival::of(pos, mv);
            self.state.evaluator.push(pos, mv);
            let score = -self.quiescence(&pos.make_move(mv), -beta, -alpha, ply + 1);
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
    if insufficient_material(pos) {
        return Some(DRAW);
    }
    endgame::score(pos)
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

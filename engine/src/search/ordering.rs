//! Move ordering. Alpha-beta cuts off sooner when the best move comes first,
//! so moves are tried in order of promise: the move an earlier search found
//! best here, then the captures and promotions that lose no material, then
//! the killer moves, then the other quiet moves by their history, and last
//! the captures that lose material once the opponent takes back. What the
//! search has learned about moves comes from the `history` module.

use super::history::{Context, History, Killers};
use super::see::loses_no_material;
use crate::board::Position;
use crate::types::{Move, MoveKind, MoveList, PieceType};

/// Ordering score of the move an earlier search found best here.
const FIRST_MOVE_SCORE: i32 = 1_000_000;
/// Base ordering score of captures and promotions.
const TACTICAL_SCORE: i32 = 200_000;
/// Base ordering score of captures and promotions that lose material: below
/// every quiet move.
const LOSING_TACTICAL_SCORE: i32 = -200_000;
/// Ordering score of the second killer move; the first scores one more.
/// Above every history score.
const KILLER_SCORE: i32 = 100_000;
/// Rough piece values used only for ordering, pawn to king.
const ORDER_VALUE: [i32; 6] = [1, 3, 3, 5, 9, 0];

/// Scores are stored as unsigned numbers, raised by this much.
const SCORE_OFFSET: i32 = 1 << 18;
/// Keys are compared in blocks of this many, for vector instructions.
const BLOCK: usize = 8;

/// What the ordering goes by, besides the position.
pub(super) struct Orderer<'a> {
    pub(super) killers: &'a Killers,
    pub(super) history: &'a History,
    pub(super) context: &'a Context,
}

/// Hands out the moves of a position, best first. Each call to `next` picks
/// the best of the remaining moves, so after a cutoff the rest of the list is
/// never sorted at all.
///
/// To be used, `moves` is filled and then scored with `order` or
/// `order_safe_captures`.
pub(super) struct MovePicker {
    /// The moves, as they were generated.
    pub(super) moves: MoveList,
    /// A number for each move that tells which one comes first: its score in
    /// the upper bits and, for ties, its place in the list in the lowest
    /// eight. Zero for a move already handed out, and for the places after
    /// the last move that fill up its block.
    keys: [u32; MoveList::CAPACITY],
}

impl MovePicker {
    pub(super) const fn new() -> MovePicker {
        MovePicker {
            moves: MoveList::new(),
            keys: [0; MoveList::CAPACITY],
        }
    }

    /// Scores the moves, putting `first_move` first if it is among them. A
    /// remembered move that is not legal here, after a hash collision, is
    /// thereby ignored; so are killers that are not legal here.
    pub(super) fn order(&mut self, pos: &Position, first_move: Option<Move>, orderer: &Orderer) {
        let Orderer {
            killers,
            history,
            context,
        } = *orderer;
        let quiets = history.quiets_of(pos.side_to_move(), context);
        self.score(|mv| {
            if Some(mv) == first_move {
                FIRST_MOVE_SCORE
            } else if let Some(tactical) = tactical_score(pos, mv) {
                if loses_no_material(pos, mv) {
                    tactical
                } else {
                    tactical - TACTICAL_SCORE + LOSING_TACTICAL_SCORE
                }
            } else if mv == killers[0] {
                KILLER_SCORE + 1
            } else if mv == killers[1] {
                KILLER_SCORE
            } else {
                quiets.score(pos, mv)
            }
        });
    }

    /// Scores captures and promotions already known to lose no material, as
    /// `order` would without a first move: by MVV-LVA alone, which spares
    /// working out each exchange a second time.
    pub(super) fn order_safe_captures(&mut self, pos: &Position) {
        self.score(|mv| tactical_score(pos, mv).unwrap_or(0));
    }

    #[inline(always)]
    fn score(&mut self, score: impl Fn(Move) -> i32) {
        for (index, (key, &mv)) in self.keys.iter_mut().zip(self.moves.iter()).enumerate() {
            // Of equal moves the first one generated comes first.
            *key = ((score(mv) + SCORE_OFFSET) as u32) << 8 | (0xFF - index as u32);
        }
        let count = self.moves.len();
        self.keys[count..count.next_multiple_of(BLOCK)].fill(0);
    }

    /// Leaves out every move not handed out yet that `keep` does not approve
    /// of. Returns how many those were.
    pub(super) fn retain(&mut self, keep: impl Fn(Move) -> bool) -> usize {
        let mut dropped = 0;
        for (key, &mv) in self.keys.iter_mut().zip(self.moves.iter()) {
            if *key != 0 && !keep(mv) {
                *key = 0;
                dropped += 1;
            }
        }
        dropped
    }

    /// The best move not handed out yet.
    pub(super) fn next(&mut self) -> Option<Move> {
        let (blocks, _) = self.keys.as_chunks::<BLOCK>();
        let mut best = [0; BLOCK];
        for block in &blocks[..self.moves.len().div_ceil(BLOCK)] {
            for (best, &key) in best.iter_mut().zip(block) {
                *best = key.max(*best);
            }
        }
        let best = best.into_iter().fold(0, u32::max);
        if best == 0 {
            return None;
        }
        let index = 0xFF - (best & 0xFF) as usize;
        self.keys[index] = 0;
        Some(self.moves[index])
    }
}

/// Whether `mv` is a capture or a promotion, rather than a quiet move.
pub(super) fn is_tactical(pos: &Position, mv: Move) -> bool {
    match mv.kind() {
        // The castling rook stands on the target square, but nothing is captured.
        MoveKind::Castle => false,
        MoveKind::EnPassant | MoveKind::Promotion(_) => true,
        MoveKind::Normal | MoveKind::DoublePush => pos.piece_on(mv.to()).is_some(),
    }
}

/// The ordering score of a capture or promotion, or `None` for a quiet move.
///
/// MVV-LVA, "most valuable victim, least valuable attacker": taking a queen
/// comes before taking a pawn, and among captures of the same piece, taking
/// with a pawn comes before taking with a queen. A promotion counts its new
/// piece as part of the gain.
pub(super) fn tactical_score(pos: &Position, mv: Move) -> Option<i32> {
    let on_target = pos.piece_on(mv.to()).map(|piece| piece.piece_type());
    let (victim, promotion) = match mv.kind() {
        // The castling rook stands on the target square, but nothing is captured.
        MoveKind::Castle => return None,
        MoveKind::EnPassant => (Some(PieceType::Pawn), None),
        MoveKind::Promotion(piece_type) => (on_target, Some(piece_type)),
        _ => (on_target, None),
    };
    if victim.is_none() && promotion.is_none() {
        return None;
    }
    let gain = victim.map_or(0, |v| ORDER_VALUE[v.index()])
        + promotion.map_or(0, |p| ORDER_VALUE[p.index()]);
    let attacker = pos
        .piece_on(mv.from())
        .map_or(0, |piece| piece.piece_type().index() as i32);
    Some(TACTICAL_SCORE + 16 * gain - attacker)
}

#[cfg(test)]
mod tests {
    use super::super::history::NO_KILLERS;
    use super::*;
    use crate::movegen::legal_moves;
    use crate::types::{Piece, Square};

    fn quiet(from: Square, to: Square) -> Move {
        Move::new(from, to, MoveKind::Normal)
    }

    /// All moves of `pos` in the order they are handed out.
    fn in_order(pos: &Position, first_move: Option<Move>, orderer: &Orderer) -> Vec<Move> {
        let mut picker = MovePicker::new();
        picker.moves = legal_moves(pos);
        picker.order(pos, first_move, orderer);
        std::iter::from_fn(|| picker.next()).collect()
    }

    #[test]
    fn equal_moves_keep_their_order() {
        // Nothing is known about the quiet moves of the starting position.
        let pos = Position::startpos();
        let orderer = Orderer {
            killers: &NO_KILLERS,
            history: &History::new(),
            context: &Context::NONE,
        };
        assert_eq!(in_order(&pos, None, &orderer), legal_moves(&pos).to_vec());
        // A picker used again forgets the longer list before.
        let mut picker = MovePicker::new();
        picker.moves = legal_moves(&pos);
        picker.order(&pos, None, &orderer);
        picker.moves.retain(|mv| mv.from() == Square::G1);
        picker.order(&pos, None, &orderer);
        assert_eq!(std::iter::from_fn(|| picker.next()).count(), 2);
        assert_eq!(picker.next(), None);
    }

    #[test]
    fn captures_that_lose_material_come_last() {
        // Qxd6 loses the queen to cxd6: every quiet move comes before it.
        let pos = Position::from_fen("4k3/2p5/3p4/8/8/8/8/3QK3 w - - 0 1").unwrap();
        let orderer = Orderer {
            killers: &NO_KILLERS,
            history: &History::new(),
            context: &Context::NONE,
        };
        let order = in_order(&pos, None, &orderer);
        assert_eq!(order.last(), Some(&quiet(Square::D1, Square::D6)));
    }

    #[test]
    fn moves_come_in_order_of_promise() {
        // White can take the d5 pawn with the e4 pawn or the queen.
        let pos = Position::from_fen("4k3/8/8/3p4/4P3/8/8/3QK1N1 w - - 0 1").unwrap();
        let moves = legal_moves(&pos);
        let first = quiet(Square::E1, Square::F2);
        let killer = quiet(Square::G1, Square::F3);
        let mut history = History::new();
        let favourite = quiet(Square::D1, Square::H5);
        history.update_quiet(Piece::WhiteQueen, favourite, &Context::NONE, 500);
        let disliked = quiet(Square::D1, Square::D2);
        history.update_quiet(Piece::WhiteQueen, disliked, &Context::NONE, -500);
        let orderer = Orderer {
            killers: &[killer, Move::NULL],
            history: &history,
            context: &Context::NONE,
        };

        let order = in_order(&pos, Some(first), &orderer);
        assert_eq!(order.len(), moves.len());
        assert_eq!(order[0], first);
        assert_eq!(order[1], quiet(Square::E4, Square::D5));
        assert_eq!(order[2], quiet(Square::D1, Square::D5));
        assert_eq!(order[3], killer);
        assert_eq!(order[4], favourite);
        assert_eq!(order.last(), Some(&disliked));
    }
}

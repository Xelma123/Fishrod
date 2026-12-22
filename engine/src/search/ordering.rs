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

/// What the ordering goes by, besides the position.
pub(super) struct Orderer<'a> {
    pub(super) killers: &'a Killers,
    pub(super) history: &'a History,
    pub(super) context: &'a Context,
}

/// The moves of a position, handed out best first. Each call to `next`
/// picks the best of the remaining moves, so after a cutoff the rest of the
/// list is never sorted at all.
pub(super) struct OrderedMoves {
    moves: MoveList,
    scores: [i32; MoveList::CAPACITY],
    next: usize,
}

impl OrderedMoves {
    /// Orders `moves`, putting `first_move` first if it is among them. A
    /// remembered move that is not legal here, after a hash collision, is
    /// thereby ignored; so are killers that are not legal here.
    pub(super) fn new(
        pos: &Position,
        moves: MoveList,
        first_move: Option<Move>,
        orderer: &Orderer,
    ) -> OrderedMoves {
        let Orderer {
            killers,
            history,
            context,
        } = *orderer;
        let mut scores = [0; MoveList::CAPACITY];
        for (score, &mv) in scores.iter_mut().zip(moves.iter()) {
            *score = if Some(mv) == first_move {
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
                history.quiet(pos, mv, context)
            };
        }
        OrderedMoves {
            moves,
            scores,
            next: 0,
        }
    }

    /// Orders captures and promotions already known to lose no material,
    /// as `new` would without a first move: by MVV-LVA alone, which spares
    /// working out each exchange a second time.
    pub(super) fn safe_captures(pos: &Position, moves: MoveList) -> OrderedMoves {
        let mut scores = [0; MoveList::CAPACITY];
        for (score, &mv) in scores.iter_mut().zip(moves.iter()) {
            *score = tactical_score(pos, mv).unwrap_or(0);
        }
        OrderedMoves {
            moves,
            scores,
            next: 0,
        }
    }
}

impl Iterator for OrderedMoves {
    type Item = Move;

    fn next(&mut self) -> Option<Move> {
        let start = self.next;
        if start >= self.moves.len() {
            return None;
        }
        // Ties keep the generation order, so the search stays deterministic.
        let mut best = start;
        for i in start + 1..self.moves.len() {
            if self.scores[i] > self.scores[best] {
                best = i;
            }
        }
        self.moves.swap(start, best);
        self.scores.swap(start, best);
        self.next += 1;
        Some(self.moves[start])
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
    use crate::types::Square;

    fn quiet(from: Square, to: Square) -> Move {
        Move::new(from, to, MoveKind::Normal)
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
        let order: Vec<Move> = OrderedMoves::new(&pos, legal_moves(&pos), None, &orderer).collect();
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
        history.update_quiet(&pos, favourite, &Context::NONE, 500);
        let disliked = quiet(Square::D1, Square::D2);
        history.update_quiet(&pos, disliked, &Context::NONE, -500);
        let orderer = Orderer {
            killers: &[killer, Move::NULL],
            history: &history,
            context: &Context::NONE,
        };

        let order: Vec<Move> =
            OrderedMoves::new(&pos, moves.clone(), Some(first), &orderer).collect();
        assert_eq!(order.len(), moves.len());
        assert_eq!(order[0], first);
        assert_eq!(order[1], quiet(Square::E4, Square::D5));
        assert_eq!(order[2], quiet(Square::D1, Square::D5));
        assert_eq!(order[3], killer);
        assert_eq!(order[4], favourite);
        assert_eq!(order.last(), Some(&disliked));
    }
}

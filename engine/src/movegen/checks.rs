//! Which moves give check, told without playing them.

use super::attacks::{bishop_attacks, knight_attacks, line, pawn_attacks, rook_attacks};
use super::legal::lone_blockers;
use crate::board::Position;
use crate::types::{Bitboard, Move, MoveKind, PieceType, Square};

/// What the moves of a position have to do to give check.
pub(crate) struct Checks {
    /// The king that would be in check.
    king: Square,
    /// For each piece type, the squares from which it attacks the king.
    from: [Bitboard; 6],
    /// The pieces that alone hold back an attack on the king from behind
    /// them: moving one off the line gives check.
    shields: Bitboard,
}

impl Checks {
    /// Works out the checks that the side to move of `pos` can give.
    pub(crate) fn new(pos: &Position) -> Checks {
        let us = pos.side_to_move();
        let king = pos.king_square(!us);
        let occupied = pos.occupied();
        let bishop = bishop_attacks(king, occupied);
        let rook = rook_attacks(king, occupied);
        let mut from = [Bitboard::EMPTY; 6];
        // Attacks are mutual, but for pawns: ours attack the king from where
        // a pawn of the other color on its square would attack them.
        from[PieceType::Pawn.index()] = pawn_attacks(!us, king);
        from[PieceType::Knight.index()] = knight_attacks(king);
        from[PieceType::Bishop.index()] = bishop;
        from[PieceType::Rook.index()] = rook;
        from[PieceType::Queen.index()] = bishop | rook;
        Checks {
            king,
            from,
            shields: lone_blockers(pos, king, us),
        }
    }

    /// Whether `mv`, a legal move in `pos`, gives check. `pos` must be the
    /// position the checks were worked out for.
    pub(crate) fn given_by(&self, pos: &Position, mv: Move) -> bool {
        let (from, to) = (mv.from(), mv.to());
        match mv.kind() {
            MoveKind::Normal | MoveKind::DoublePush => {
                let attacks = pos
                    .piece_on(from)
                    .is_some_and(|piece| self.from[piece.piece_type().index()].contains(to));
                attacks || (self.shields.contains(from) && !line(self.king, from).contains(to))
            }
            // Rare moves that change more than two squares or the piece.
            _ => !pos.make_move(mv).checkers().is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;
    use crate::movegen::legal_moves;
    use crate::rng::Rng;

    /// Compares the answer for every legal move with the board after it.
    fn check_all(pos: &Position) -> usize {
        let checks = Checks::new(pos);
        let mut given = 0;
        for &mv in &legal_moves(pos) {
            let expected = !pos.make_move(mv).checkers().is_empty();
            assert_eq!(checks.given_by(pos, mv), expected, "{pos:?} {mv:?}");
            given += usize::from(expected);
        }
        given
    }

    #[test]
    fn answers_match_the_board() {
        let special = [
            // Discovered checks, by pieces, a pawn and the king.
            "4k3/8/8/8/4N3/8/8/4R1K1 w - - 0 1",
            "k7/8/2P5/8/4B3/8/8/6K1 w - - 0 1",
            "3k4/8/8/8/3K4/8/8/3R4 w - - 0 1",
            // Castling, en passant and promotions that give check.
            "5k2/8/8/8/8/8/8/4K2R w K - 0 1",
            "8/8/8/1k1pP2R/8/8/8/4K3 w - d6 0 1",
            "4k3/1P6/8/8/8/8/8/4K3 w - - 0 1",
            // The queen appears behind the pawn that has just left the line.
            "8/4P3/8/8/8/8/4k3/K7 w - - 0 1",
        ];
        for fen in special {
            assert!(check_all(&Position::from_fen(fen).unwrap()) > 0, "{fen}");
        }
        let mut rng = Rng::new(5);
        for start in bench::positions() {
            for _ in 0..20 {
                let mut pos = start;
                for _ in 0..40 {
                    check_all(&pos);
                    let moves = legal_moves(&pos);
                    if moves.is_empty() {
                        break;
                    }
                    pos = pos.make_move(moves[(rng.next_u64() % moves.len() as u64) as usize]);
                }
            }
        }
    }
}

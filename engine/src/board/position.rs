//! The `Position` type: piece placement and game state.

use std::fmt;

use super::zobrist::piece_key;
use crate::movegen::attacks::{
    bishop_attacks, king_attacks, knight_attacks, pawn_attacks, rook_attacks,
};
use crate::types::{Bitboard, Color, Piece, PieceType, Square};

/// The side of the board a castling move goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CastlingSide {
    /// Towards the h-file (O-O).
    King,
    /// Towards the a-file (O-O-O).
    Queen,
}

impl CastlingSide {
    /// Both sides, in index order.
    pub const ALL: [CastlingSide; 2] = [CastlingSide::King, CastlingSide::Queen];

    /// Where the king ends up after castling: the g-file or the c-file of its
    /// back rank, in Chess960 as in standard chess.
    pub const fn king_destination(self, color: Color) -> Square {
        let file = match self {
            CastlingSide::King => 6,
            CastlingSide::Queen => 2,
        };
        Square::from_coords(file, color.back_rank())
    }

    /// Where the rook ends up after castling: the f-file or the d-file.
    pub const fn rook_destination(self, color: Color) -> Square {
        let file = match self {
            CastlingSide::King => 5,
            CastlingSide::Queen => 3,
        };
        Square::from_coords(file, color.back_rank())
    }
}

/// Index into `Position::castling_rooks` for a color and a castling side.
pub(super) const fn castling_index(color: Color, side: CastlingSide) -> usize {
    color.index() * 2 + side as usize
}

/// A chess position: where the pieces stand, plus the state that decides the
/// legal moves (side to move, castling rights, en passant square) and the
/// counters for the fifty-move rule and move numbering.
///
/// Pieces are stored twice: as bitboards, for fast set operations, and as a
/// square-by-square table, for a fast answer to "what stands on this square?".
/// Both views are always updated together.
///
/// The type is small and `Copy`. Making a move produces a new position
/// (copy-make) and leaves the old one unchanged.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// Squares occupied by each piece type, both colors together.
    pub(super) by_type: [Bitboard; 6],
    /// Squares occupied by each color.
    pub(super) by_color: [Bitboard; 2],
    /// The piece on each square, if any.
    pub(super) board: [Option<Piece>; 64],
    pub(super) side_to_move: Color,
    /// The rook that may still castle, per color and side (see `castling_index`).
    /// `None` means the right is gone. Storing the rook's square instead of a
    /// flag lets Chess960 positions castle with rooks on any file.
    pub(super) castling_rooks: [Option<Square>; 4],
    /// The square a pawn of the side to move can capture en passant on. It is
    /// only set when such a capture is available, so two positions that allow
    /// the same moves always compare equal.
    pub(super) en_passant: Option<Square>,
    pub(super) halfmove_clock: u16,
    pub(super) fullmove_number: u16,
    /// Zobrist key of everything above except the move counters (see the
    /// `zobrist` module). Placing and removing pieces keep it up to date.
    pub(super) key: u64,
    /// The parts of the key that come from the pawns, from white's other
    /// pieces and from black's.
    pub(super) part_keys: [u64; 3],
}

/// Index into `Position::part_keys` for a piece.
pub(super) const fn part_index(piece: Piece) -> usize {
    match piece.piece_type() {
        PieceType::Pawn => 0,
        _ => 1 + piece.color().index(),
    }
}

impl Position {
    /// FEN of the standard starting position.
    pub const STARTPOS_FEN: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

    /// A board with no pieces and white to move; the starting point for building a position.
    pub(super) const fn empty() -> Position {
        Position {
            by_type: [Bitboard::EMPTY; 6],
            by_color: [Bitboard::EMPTY; 2],
            board: [None; 64],
            side_to_move: Color::White,
            castling_rooks: [None; 4],
            en_passant: None,
            halfmove_clock: 0,
            fullmove_number: 1,
            key: 0,
            part_keys: [0; 3],
        }
    }

    /// The standard starting position.
    pub fn startpos() -> Position {
        Position::from_fen(Self::STARTPOS_FEN).expect("the starting position FEN is valid")
    }

    /// The side to move.
    pub fn side_to_move(&self) -> Color {
        self.side_to_move
    }

    /// The piece on `sq`, if any.
    pub fn piece_on(&self, sq: Square) -> Option<Piece> {
        self.board[sq.index()]
    }

    /// Squares holding pieces of the given type, of either color.
    pub fn pieces(&self, piece_type: PieceType) -> Bitboard {
        self.by_type[piece_type.index()]
    }

    /// Squares holding pieces of the given color and type.
    pub fn pieces_of(&self, color: Color, piece_type: PieceType) -> Bitboard {
        self.by_type[piece_type.index()] & self.by_color[color.index()]
    }

    /// Squares holding pieces of the given color.
    pub fn occupied_by(&self, color: Color) -> Bitboard {
        self.by_color[color.index()]
    }

    /// Squares holding any piece.
    pub fn occupied(&self) -> Bitboard {
        self.by_color[0] | self.by_color[1]
    }

    /// The square of the king of the given color.
    pub fn king_square(&self, color: Color) -> Square {
        self.pieces_of(color, PieceType::King).lsb()
    }

    /// The rook that may still castle on the given side, if the right remains.
    pub fn castling_rook(&self, color: Color, side: CastlingSide) -> Option<Square> {
        self.castling_rooks[castling_index(color, side)]
    }

    /// The square the side to move can capture en passant on, if any.
    pub fn en_passant(&self) -> Option<Square> {
        self.en_passant
    }

    /// Half-moves since the last capture or pawn move (for the fifty-move rule).
    pub fn halfmove_clock(&self) -> u16 {
        self.halfmove_clock
    }

    /// The move number, starting at 1 and increasing after each black move.
    pub fn fullmove_number(&self) -> u16 {
        self.fullmove_number
    }

    /// Pieces of either color that attack `sq`. Sliders are traced through
    /// `occupied` instead of the real occupancy, which answers questions such
    /// as "would this square be attacked if the king stepped off its square?".
    pub fn attackers_to(&self, sq: Square, occupied: Bitboard) -> Bitboard {
        let bishops_queens = self.pieces(PieceType::Bishop) | self.pieces(PieceType::Queen);
        let rooks_queens = self.pieces(PieceType::Rook) | self.pieces(PieceType::Queen);
        // A white pawn attacks `sq` from the squares a black pawn on `sq` would attack, and the other way round.
        (pawn_attacks(Color::Black, sq) & self.pieces_of(Color::White, PieceType::Pawn))
            | (pawn_attacks(Color::White, sq) & self.pieces_of(Color::Black, PieceType::Pawn))
            | (knight_attacks(sq) & self.pieces(PieceType::Knight))
            | (king_attacks(sq) & self.pieces(PieceType::King))
            | (bishop_attacks(sq, occupied) & bishops_queens)
            | (rook_attacks(sq, occupied) & rooks_queens)
    }

    /// The squares that pieces of `color` attack, its own pieces' squares
    /// included where they are defended.
    pub fn attacked_by(&self, color: Color) -> Bitboard {
        let occupied = self.occupied();
        let pawns = self.pieces_of(color, PieceType::Pawn);
        let queens = self.pieces_of(color, PieceType::Queen);
        let mut attacked = match color {
            Color::White => pawns.north_west() | pawns.north_east(),
            Color::Black => pawns.south_west() | pawns.south_east(),
        };
        for sq in self.pieces_of(color, PieceType::Knight) {
            attacked |= knight_attacks(sq);
        }
        for sq in self.pieces_of(color, PieceType::Bishop) | queens {
            attacked |= bishop_attacks(sq, occupied);
        }
        for sq in self.pieces_of(color, PieceType::Rook) | queens {
            attacked |= rook_attacks(sq, occupied);
        }
        attacked | king_attacks(self.king_square(color))
    }

    /// The enemy pieces giving check to the side to move.
    pub fn checkers(&self) -> Bitboard {
        let us = self.side_to_move;
        self.attackers_to(self.king_square(us), self.occupied()) & self.occupied_by(!us)
    }

    /// Whether the bitboards and the square table describe the same placement.
    /// Tests call this after building or changing a position.
    pub fn is_consistent(&self) -> bool {
        let mut by_type = [Bitboard::EMPTY; 6];
        let mut by_color = [Bitboard::EMPTY; 2];
        for sq in Square::all() {
            if let Some(piece) = self.piece_on(sq) {
                by_type[piece.piece_type().index()] |= Bitboard::from_square(sq);
                by_color[piece.color().index()] |= Bitboard::from_square(sq);
            }
        }
        by_type == self.by_type && by_color == self.by_color
    }

    /// Places `piece` on the empty square `sq`.
    pub(crate) fn put_piece(&mut self, piece: Piece, sq: Square) {
        debug_assert!(self.board[sq.index()].is_none(), "{sq} is occupied");
        let bit = Bitboard::from_square(sq);
        self.board[sq.index()] = Some(piece);
        self.by_type[piece.piece_type().index()] |= bit;
        self.by_color[piece.color().index()] |= bit;
        let key = piece_key(piece, sq);
        self.key ^= key;
        self.part_keys[part_index(piece)] ^= key;
    }

    /// Takes the piece off `sq`, which must hold one, and returns it.
    pub(super) fn remove_piece(&mut self, sq: Square) -> Piece {
        let Some(piece) = self.board[sq.index()].take() else {
            panic!("no piece to remove on {sq}");
        };
        let bit = Bitboard::from_square(sq);
        self.by_type[piece.piece_type().index()] ^= bit;
        self.by_color[piece.color().index()] ^= bit;
        let key = piece_key(piece, sq);
        self.key ^= key;
        self.part_keys[part_index(piece)] ^= key;
        piece
    }

    /// Whether the side to move can capture en passant on `sq`: the square is
    /// empty, the enemy pawn that just skipped it stands right behind it, and
    /// one of our pawns attacks it and is free to take. A capture that would
    /// leave the king in check does not count, so that two positions with the
    /// same moves are the same position, as the rule on repetitions wants it.
    pub(super) fn can_capture_en_passant(&self, sq: Square) -> bool {
        let us = self.side_to_move;
        let target = Bitboard::from_square(sq);
        let (pushed_pawn, attackers) = match us {
            Color::White => (target.south(), target.south_west() | target.south_east()),
            Color::Black => (target.north(), target.north_west() | target.north_east()),
        };
        self.piece_on(sq).is_none()
            && !(pushed_pawn & self.pieces_of(!us, PieceType::Pawn)).is_empty()
            && (attackers & self.pieces_of(us, PieceType::Pawn))
                .into_iter()
                .any(|from| self.en_passant_is_safe(from, sq))
    }

    /// Whether the en passant capture from `from` to `to` leaves our king safe,
    /// judged on the board as it would be after the capture.
    pub(crate) fn en_passant_is_safe(&self, from: Square, to: Square) -> bool {
        let us = self.side_to_move;
        let captured = Square::from_coords(to.file(), from.rank());
        let occupied = self.occupied().without(from).without(captured).with(to);
        let enemies = self.occupied_by(!us).without(captured);
        (self.attackers_to(self.king_square(us), occupied) & enemies).is_empty()
    }
}

impl fmt::Display for Position {
    /// Draws the board from white's side, followed by the FEN.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for rank in (0..8).rev() {
            write!(f, "{}", rank + 1)?;
            for file in 0..8 {
                let symbol = self
                    .piece_on(Square::from_coords(file, rank))
                    .map_or('.', Piece::to_char);
                write!(f, " {symbol}")?;
            }
            writeln!(f)?;
        }
        writeln!(f, "  a b c d e f g h")?;
        write!(f, "\nFEN: {}", self.to_fen())
    }
}

impl fmt::Debug for Position {
    /// Shows the FEN, which is far easier to read in a failing test than the raw fields.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Position(\"{}\")", self.to_fen())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_stays_small() {
        // Copy-make copies the whole position for every move, so it must stay small.
        assert!(std::mem::size_of::<Position>() <= 192);
        assert_eq!(std::mem::size_of::<Option<Piece>>(), 1);
    }

    #[test]
    fn startpos_accessors() {
        let pos = Position::startpos();
        assert_eq!(pos.side_to_move(), Color::White);
        assert_eq!(pos.piece_on(Square::E1), Some(Piece::WhiteKing));
        assert_eq!(pos.piece_on(Square::D8), Some(Piece::BlackQueen));
        assert_eq!(pos.piece_on(Square::E4), None);
        assert_eq!(pos.occupied().popcount(), 32);
        assert_eq!(
            pos.occupied_by(Color::Black),
            Bitboard::RANK_7 | Bitboard::RANK_8
        );
        assert_eq!(
            pos.pieces(PieceType::Pawn),
            Bitboard::RANK_2 | Bitboard::RANK_7
        );
        assert_eq!(
            pos.pieces_of(Color::White, PieceType::Knight),
            Bitboard::from_square(Square::B1).with(Square::G1)
        );
        assert_eq!(pos.king_square(Color::Black), Square::E8);
        assert_eq!(
            pos.castling_rook(Color::White, CastlingSide::King),
            Some(Square::H1)
        );
        assert_eq!(
            pos.castling_rook(Color::White, CastlingSide::Queen),
            Some(Square::A1)
        );
        assert_eq!(
            pos.castling_rook(Color::Black, CastlingSide::King),
            Some(Square::H8)
        );
        assert_eq!(
            pos.castling_rook(Color::Black, CastlingSide::Queen),
            Some(Square::A8)
        );
        assert_eq!(pos.en_passant(), None);
        assert_eq!((pos.halfmove_clock(), pos.fullmove_number()), (0, 1));
        assert!(pos.is_consistent());
    }

    #[test]
    fn attackers_and_checkers() {
        // The rook on e4 checks the king on e2.
        let pos = Position::from_fen("4k3/8/8/8/4r3/8/4K3/8 w - - 0 1").unwrap();
        let black = pos.occupied_by(Color::Black);
        let white = pos.occupied_by(Color::White);
        assert_eq!(pos.checkers(), Bitboard::from_square(Square::E4));
        // e1 is shielded by the king itself, until the king steps off e2.
        assert!((pos.attackers_to(Square::E1, pos.occupied()) & black).is_empty());
        assert_eq!(
            pos.attackers_to(Square::E1, pos.occupied().without(Square::E2)) & black,
            Bitboard::from_square(Square::E4)
        );
        assert_eq!(
            pos.attackers_to(Square::E1, pos.occupied()) & white,
            Bitboard::from_square(Square::E2)
        );

        // Pawns attack diagonally forward: d5 is attacked by e4, e4 by d5.
        let pos = Position::from_fen("4k3/8/8/3p4/4P3/8/8/4K3 w - - 0 1").unwrap();
        assert_eq!(
            pos.attackers_to(Square::D5, pos.occupied()),
            Bitboard::from_square(Square::E4)
        );
        assert_eq!(
            pos.attackers_to(Square::E4, pos.occupied()),
            Bitboard::from_square(Square::D5)
        );
        assert!(pos.checkers().is_empty());
    }

    #[test]
    fn attacked_squares_agree_with_the_attackers_of_each() {
        for pos in crate::bench::positions() {
            for color in Color::ALL {
                let attacked = pos.attacked_by(color);
                for sq in Square::all() {
                    let attackers = pos.attackers_to(sq, pos.occupied()) & pos.occupied_by(color);
                    assert_eq!(attacked.contains(sq), !attackers.is_empty(), "{sq} {pos:?}");
                }
            }
        }
    }

    #[test]
    fn castling_destinations() {
        assert_eq!(
            CastlingSide::King.king_destination(Color::White),
            Square::G1
        );
        assert_eq!(
            CastlingSide::King.rook_destination(Color::White),
            Square::F1
        );
        assert_eq!(
            CastlingSide::Queen.king_destination(Color::Black),
            Square::C8
        );
        assert_eq!(
            CastlingSide::Queen.rook_destination(Color::Black),
            Square::D8
        );
    }

    #[test]
    fn display_shows_board_and_fen() {
        let expected = "\
8 r n b q k b n r
7 p p p p p p p p
6 . . . . . . . .
5 . . . . . . . .
4 . . . . . . . .
3 . . . . . . . .
2 P P P P P P P P
1 R N B Q K B N R
  a b c d e f g h

FEN: rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
        assert_eq!(Position::startpos().to_string(), expected);
    }
}

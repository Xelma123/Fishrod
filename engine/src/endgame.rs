//! Endgames against a bare king, won and drawn.
//!
//! With enough material left, the side with the pieces always mates a lone
//! king, but only by a plan: drive the king to the edge of the board, or
//! with bishop and knight into a corner of the bishop's color, and bring its
//! own king closer. The mate is often too far away for the search to see,
//! and the network tells one winning position from another only poorly, so
//! that the engine might shuffle its pieces until the fifty-move rule ends
//! the game. These positions therefore get a score of their own, which rises
//! with every step of the plan (the "mop-up evaluation" of the Chess
//! Programming Wiki).

use crate::board::Position;
use crate::movegen::legal_captures;
use crate::types::{Bitboard, Color, PieceType, Square};

/// Any such win scores at least this, in centipawns, plus the material.
const WIN: i32 = 1_000;
/// Piece values, pawn to king: more material is still worth more, so that
/// no piece is given away.
const VALUE: [i32; 6] = [100, 300, 300, 500, 900, 0];
/// What it is worth to push the lone king one step further from the center
/// or towards the right corner, and to bring the other king a step closer.
const EDGE: i32 = 20;
const CORNER: i32 = 40;
const CLOSER: i32 = 8;

const DARK_SQUARES: Bitboard = Bitboard(0xAA55_AA55_AA55_AA55);

/// Whether `pos` is drawn although one side may be far ahead: a bare king
/// against pieces that cannot force mate, however many moves they get.
///
/// These are two knights; bishops that all stand on squares of one color; and
/// pawns on a rook file, with such bishops or without, once the bare king is
/// next to the corner where they would promote and no bishop controls it. The
/// king steps into that corner and cannot be driven out.
pub fn is_drawn(pos: &Position) -> bool {
    let Some(lone) = Color::ALL
        .into_iter()
        .find(|&color| !pos.occupied_by(color).more_than_one())
    else {
        return false;
    };
    let strong = !lone;
    let of = |piece_type| pos.pieces_of(strong, piece_type);
    if !(of(PieceType::Queen) | of(PieceType::Rook)).is_empty() {
        return false;
    }
    let (pawns, bishops, knights) = (
        of(PieceType::Pawn),
        of(PieceType::Bishop),
        of(PieceType::Knight),
    );
    if !knights.is_empty() {
        return pawns.is_empty() && bishops.is_empty() && knights.popcount() <= 2;
    }
    let one_color = (bishops & DARK_SQUARES).is_empty() || (bishops & !DARK_SQUARES).is_empty();
    if pawns.is_empty() {
        return one_color;
    }
    let promotion_rank = (!strong).back_rank();
    [0, 7].into_iter().any(|file| {
        let corner = Square::from_coords(file, promotion_rank);
        let controls_corner = match DARK_SQUARES.contains(corner) {
            true => bishops & DARK_SQUARES,
            false => bishops & !DARK_SQUARES,
        };
        let king = pos.king_square(lone);
        let away = file
            .abs_diff(king.file())
            .max(promotion_rank.abs_diff(king.rank()));
        (pawns & !Bitboard::file(file)).is_empty() && controls_corner.is_empty() && away <= 1
    })
}

/// The side that wins `pos` against a bare king, if its material is enough
/// to force mate: a queen, a rook, bishops on both colors, or a bishop and a
/// knight. Pawns alone are not counted: whether they promote is a matter for
/// the search and the network. Nor is anything decided while the lone king
/// is to move and can take a piece.
pub fn winner(pos: &Position) -> Option<Color> {
    let lone = Color::ALL
        .into_iter()
        .find(|&color| !pos.occupied_by(color).more_than_one())?;
    let strong = !lone;
    let has = |piece_type| !pos.pieces_of(strong, piece_type).is_empty();
    let bishops = pos.pieces_of(strong, PieceType::Bishop);
    let both_colors = !(bishops & DARK_SQUARES).is_empty() && !(bishops & !DARK_SQUARES).is_empty();
    let enough = has(PieceType::Queen)
        || has(PieceType::Rook)
        || both_colors
        || (has(PieceType::Bishop) && has(PieceType::Knight));
    let can_take = || pos.side_to_move() == lone && !legal_captures(pos).is_empty();
    (enough && !can_take()).then_some(strong)
}

/// The score of `pos` for the side to move, in centipawns, if it is won
/// against a bare king.
pub fn score(pos: &Position) -> Option<i32> {
    let strong = winner(pos)?;
    let lone_king = pos.king_square(!strong);
    let own_king = pos.king_square(strong);
    let material: i32 = PieceType::ALL
        .into_iter()
        .map(|piece_type| {
            pos.pieces_of(strong, piece_type).popcount() as i32 * VALUE[piece_type.index()]
        })
        .sum();
    let heavy = !(pos.pieces(PieceType::Queen) | pos.pieces(PieceType::Rook)).is_empty();
    let bishops = pos.pieces_of(strong, PieceType::Bishop);
    let drive = if heavy || bishops.more_than_one() {
        EDGE * center_distance(lone_king)
    } else {
        // Bishop and knight only mate in a corner that the bishop controls,
        // so the edge as such is worth nothing here: it would hold the king
        // up in the wrong corner.
        let dark = !(bishops & DARK_SQUARES).is_empty();
        let corners = match dark {
            true => [Square::A1, Square::H8],
            false => [Square::A8, Square::H1],
        };
        let steps = corners.map(|corner| walking_distance(lone_king, corner));
        CORNER * (14 - steps[0].min(steps[1]))
    };
    let closer = CLOSER * (14 - walking_distance(own_king, lone_king));
    let score = WIN + material + drive + closer;
    Some(if pos.side_to_move() == strong {
        score
    } else {
        -score
    })
}

/// Files and ranks between a square and the four center squares, added up:
/// 0 in the center, 6 in the corners.
fn center_distance(sq: Square) -> i32 {
    let off_center = |x: u8| i32::from(if x < 4 { 3 - x } else { x - 4 });
    off_center(sq.file()) + off_center(sq.rank())
}

/// Files and ranks between two squares, added up.
fn walking_distance(a: Square, b: Square) -> i32 {
    i32::from(a.file().abs_diff(b.file())) + i32::from(a.rank().abs_diff(b.rank()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position(fen: &str) -> Position {
        Position::from_fen(fen).unwrap()
    }

    #[test]
    fn enough_material_wins_against_a_bare_king() {
        for (fen, expected) in [
            ("8/8/4k3/8/8/2K5/8/5Q2 w - - 0 1", Some(Color::White)),
            ("8/8/4k3/8/8/2K5/8/4R3 b - - 0 1", Some(Color::White)),
            ("8/8/4K3/8/8/2k5/8/4bn2 w - - 0 1", Some(Color::Black)),
            // Bishops on e1 (dark) and f1 (light).
            ("8/8/4k3/8/8/2K5/8/4BB2 w - - 0 1", Some(Color::White)),
            // The king takes the rook, unless white guards it or is to move.
            ("8/8/8/5K2/3R4/2k5/8/8 b - - 0 1", None),
            ("8/8/8/4K3/3R4/2k5/8/8 b - - 0 1", Some(Color::White)),
            ("8/8/8/5K2/3R4/2k5/8/8 w - - 0 1", Some(Color::White)),
            // Both bishops on dark squares, two knights, a single bishop.
            ("8/8/4k3/8/8/2K5/8/2B1B3 w - - 0 1", None),
            ("8/8/4k3/8/8/2K5/8/4NN2 w - - 0 1", None),
            ("8/8/4k3/8/8/2K5/8/4B3 w - - 0 1", None),
            // Pawns alone may or may not win; and the king is not bare.
            ("8/8/4k3/8/8/2K5/4P3/8 w - - 0 1", None),
            ("8/4p3/4k3/8/8/2K5/8/5Q2 w - - 0 1", None),
            (Position::STARTPOS_FEN, None),
        ] {
            assert_eq!(winner(&position(fen)), expected, "{fen}");
            assert_eq!(score(&position(fen)).is_some(), expected.is_some());
        }
    }

    #[test]
    fn the_score_is_from_the_side_to_move() {
        let strong = score(&position("8/8/4k3/8/8/2K5/8/5Q2 w - - 0 1")).unwrap();
        let weak = score(&position("8/8/4k3/8/8/2K5/8/5Q2 b - - 0 1")).unwrap();
        assert!(strong > WIN);
        assert_eq!(weak, -strong);
    }

    #[test]
    fn every_step_of_the_plan_scores_higher() {
        let score = |fen: &str| score(&position(fen)).unwrap();
        // The lone king is driven from the center to the edge...
        let center = score("8/8/8/4k3/8/2K5/8/R7 w - - 0 1");
        let edge = score("4k3/8/8/8/8/2K5/8/R7 w - - 0 1");
        assert!(edge > center);
        // ...and the other king comes closer.
        assert!(score("4k3/8/4K3/8/8/8/8/R7 w - - 0 1") > edge);
        // Bishop and knight want the corner of the bishop's color: a
        // light-squared bishop that of h1 and a8.
        let right = score("k7/8/2K5/8/8/8/8/3N1B2 w - - 0 1");
        let wrong = score("7k/8/5K2/8/8/8/8/3N1B2 w - - 0 1");
        assert!(right > wrong);
        // Giving a piece away never pays.
        assert!(score("4k3/8/4K3/8/8/8/8/R6R w - - 0 1") > score("4k3/8/4K3/8/8/8/8/R7 w - - 0 1"));
    }

    #[test]
    fn some_material_cannot_win() {
        for (fen, drawn) in [
            ("7k/8/5K2/8/8/3N4/3N4/8 w - - 0 1", true),
            ("7k/8/5K2/8/8/3N4/3N4/3N4 w - - 0 1", false),
            ("7k/8/5K2/8/8/3N4/3N4/3B4 w - - 0 1", false),
            // Bishops on dark squares only, then on both colors.
            ("7k/8/5K2/8/8/8/3B4/2B1B3 b - - 0 1", true),
            ("7k/8/5K2/8/8/8/3B4/2B2B2 b - - 0 1", false),
            ("7k/8/5K2/8/8/8/3B4/8 b - - 0 1", true),
            ("7k/8/5K2/8/8/8/8/8 b - - 0 1", true),
            // A rook pawn and the bishop that does not control h8.
            ("7k/8/5K2/7P/8/3B4/8/8 w - - 0 1", true),
            ("6k1/8/5K2/7P/7P/3B4/8/8 w - - 0 1", true),
            ("8/6k1/8/6KP/8/3B4/8/8 w - - 0 1", true),
            // Without a bishop it is the same.
            ("7k/8/5K2/7P/8/8/8/8 w - - 0 1", true),
            // The right bishop, or the king too far away.
            ("7k/8/5K2/7P/8/2B5/8/8 w - - 0 1", false),
            ("5k2/8/5K2/7P/8/3B4/8/8 w - - 0 1", false),
            // Another pawn, a knight, a pawn on another file.
            ("7k/8/5K2/7P/6P1/3B4/8/8 w - - 0 1", false),
            ("7k/8/5K2/7P/8/3N4/8/8 w - - 0 1", false),
            ("6k1/8/6K1/6P1/8/3B4/8/8 w - - 0 1", false),
            // For black, and on the other side of the board.
            ("8/8/3b4/8/p7/2k5/8/1K6 b - - 0 1", false),
            ("8/8/2b5/8/p7/2k5/8/1K6 b - - 0 1", true),
            // Neither king is bare.
            ("7k/p7/5K2/7P/8/3B4/8/8 w - - 0 1", false),
            (Position::STARTPOS_FEN, false),
        ] {
            let pos = position(fen);
            assert_eq!(is_drawn(&pos), drawn, "{fen}");
            assert!(!drawn || winner(&pos).is_none(), "{fen}");
        }
    }
}

//! The two ways of writing moves.
//!
//! Standard algebraic notation (SAN) is that of score sheets and PGN files:
//! `e4`, `Nf3`, `exd5`, `Nbd2`, `O-O`, `e8=Q+`, `Qh7#`. A move names the
//! moving piece (nothing for a pawn), the target square and an `x` for a
//! capture; a pawn capture names the file it comes from. When two pieces of
//! the same kind could reach the target, the origin's file, or else its rank,
//! or else both, tells them apart. A check is marked `+` and a mate `#`.
//!
//! UCI notation, which chess programs use among themselves, just names the two
//! squares: `e2e4`, `g1f3`, `e7e8q`.

use crate::board::Position;
use crate::movegen::legal_moves;
use crate::types::{Move, MoveKind, PieceType, Square};

/// The move `mv`, legal in `pos`, in standard algebraic notation.
pub fn san(pos: &Position, mv: Move) -> String {
    let mut text = match mv.kind() {
        // The move goes from the king to its rook, so the direction tells the side.
        MoveKind::Castle if mv.to().file() > mv.from().file() => "O-O".to_string(),
        MoveKind::Castle => "O-O-O".to_string(),
        kind => {
            let (from, to) = (mv.from(), mv.to());
            let piece = pos
                .piece_on(from)
                .expect("a legal move starts on a piece")
                .piece_type();
            let capture = kind == MoveKind::EnPassant || pos.piece_on(to).is_some();
            let mut text = String::new();
            if piece == PieceType::Pawn {
                if capture {
                    text.push(file_letter(from.file()));
                }
            } else {
                text.push(piece.to_char().to_ascii_uppercase());
                text.push_str(&disambiguation(pos, mv, piece));
            }
            if capture {
                text.push('x');
            }
            text.push_str(&to.to_string());
            if let MoveKind::Promotion(promoted) = kind {
                text.push('=');
                text.push(promoted.to_char().to_ascii_uppercase());
            }
            text
        }
    };
    let after = pos.make_move(mv);
    if !after.checkers().is_empty() {
        text.push(if legal_moves(&after).is_empty() {
            '#'
        } else {
            '+'
        });
    }
    text
}

/// What tells `mv` apart from the moves of other pieces of the same kind to
/// the same square: nothing, the origin's file, its rank, or both.
fn disambiguation(pos: &Position, mv: Move, piece: PieceType) -> String {
    let from = mv.from();
    let rivals: Vec<Move> = legal_moves(pos)
        .iter()
        .copied()
        .filter(|&other| {
            other.to() == mv.to()
                && other.from() != from
                && other.kind() != MoveKind::Castle
                && pos.piece_on(other.from()).map(|p| p.piece_type()) == Some(piece)
        })
        .collect();
    if rivals.is_empty() {
        return String::new();
    }
    let shares_file = rivals
        .iter()
        .any(|other| other.from().file() == from.file());
    let shares_rank = rivals
        .iter()
        .any(|other| other.from().rank() == from.rank());
    let file = file_letter(from.file()).to_string();
    let rank = (from.rank() + 1).to_string();
    match (shares_file, shares_rank) {
        (false, _) => file,
        (true, false) => rank,
        (true, true) => file + &rank,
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

/// Finds the legal move written as `text` in algebraic notation.
///
/// People and programs do not all follow the standard, so this forgives what
/// leaves no doubt about the move: marks that are missing or that do not
/// belong there, castling with zeros, more or less of the origin than needed,
/// a promotion without the piece (a queen), and moves that name both squares,
/// as in `Ng1-f3` or `e2e4`. `None` if no legal move fits, or more than one.
pub fn parse_san(pos: &Position, text: &str) -> Option<Move> {
    if let Some(mv) = parse_move(pos, text, false) {
        return Some(mv);
    }
    let text = text.trim_end_matches("e.p.");
    let text = text.trim_end_matches(['+', '#', '!', '?']);
    let moves = legal_moves(pos);
    let only = |fits: &dyn Fn(Move) -> bool| {
        let mut fitting = moves.iter().copied().filter(|&mv| fits(mv));
        fitting.next().filter(|_| fitting.next().is_none())
    };

    let castling = text.replace(['0', 'o'], "O");
    if matches!(castling.as_str(), "O-O" | "O-O-O") {
        let short = castling == "O-O";
        return only(&|mv| {
            mv.kind() == MoveKind::Castle && (mv.to().file() > mv.from().file()) == short
        });
    }

    // What is left are the piece, whatever is said about the origin, the
    // target square and the promotion.
    let mut letters: Vec<char> = text
        .chars()
        .filter(|c| !matches!(c, 'x' | ':' | '-' | '=' | '(' | ')' | '/'))
        .collect();
    let piece = match letters.first()? {
        c @ ('K' | 'Q' | 'R' | 'B' | 'N' | 'P') => PieceType::from_char(*c),
        _ => None,
    };
    if piece.is_some() {
        letters.remove(0);
    }
    let promotion = match letters.last()? {
        c if c.is_ascii_alphabetic() => Some(PieceType::from_char(*c)?),
        _ => None,
    };
    if promotion.is_some() {
        letters.pop();
    }
    let target_at = letters.len().checked_sub(2)?;
    let target: Square = String::from_iter(&letters[target_at..]).parse().ok()?;
    let (mut file, mut rank) = (None, None);
    for &c in &letters[..target_at] {
        match c {
            'a'..='h' if file.is_none() && rank.is_none() => file = Some(c as u8 - b'a'),
            '1'..='8' if rank.is_none() => rank = Some(c as u8 - b'1'),
            _ => return None,
        }
    }
    // With the whole origin given, the piece goes without saying.
    let piece = match (piece, file, rank) {
        (None, Some(_), Some(_)) => None,
        (piece, ..) => piece.or(Some(PieceType::Pawn)),
    };
    only(&|mv| {
        let moving = pos.piece_on(mv.from()).map(|piece| piece.piece_type());
        mv.kind() != MoveKind::Castle
            && mv.to() == target
            && piece.is_none_or(|piece| moving == Some(piece))
            && file.is_none_or(|file| mv.from().file() == file)
            && rank.is_none_or(|rank| mv.from().rank() == rank)
            && match mv.kind() {
                MoveKind::Promotion(to) => to == promotion.unwrap_or(PieceType::Queen),
                _ => promotion.is_none(),
            }
    })
}

/// The letter of a file, `a` to `h`.
fn file_letter(file: u8) -> char {
    char::from(b'a' + file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SAN of the UCI move `text` in the position given by `fen`.
    fn san_of(fen: &str, text: &str) -> String {
        let pos = Position::from_fen(fen).unwrap();
        let mv = parse_move(&pos, text, false).unwrap_or_else(|| panic!("{text} in {fen}"));
        san(&pos, mv)
    }

    #[test]
    fn plain_moves_and_captures() {
        let start = Position::STARTPOS_FEN;
        assert_eq!(san_of(start, "e2e4"), "e4");
        assert_eq!(san_of(start, "g1f3"), "Nf3");
        let open = "rnbqkbnr/ppp1pppp/8/3p4/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2";
        assert_eq!(san_of(open, "e4d5"), "exd5");
        assert_eq!(san_of(open, "f1b5"), "Bb5+");
        // En passant: the pawn takes on an empty square.
        assert_eq!(san_of("4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1", "e5d6"), "exd6");
    }

    #[test]
    fn rival_pieces_are_told_apart() {
        // Knights on b1 and f3 can both reach d2: the file tells them apart.
        let knights = "4k3/8/8/8/8/5N2/8/1N2K3 w - - 0 1";
        assert_eq!(san_of(knights, "b1d2"), "Nbd2");
        // Rooks on a1 and a5 share the file: the rank tells them apart.
        let rooks = "4k3/8/8/R7/8/8/8/R3K3 w - - 0 1";
        assert_eq!(san_of(rooks, "a1a3"), "R1a3");
        // Queens on a1, a3 and c1 can all go to b2: a1 shares its file with
        // one and its rank with the other, so it needs both.
        let queens = "4k3/8/8/8/8/Q7/8/Q1Q1K3 w - - 0 1";
        assert_eq!(san_of(queens, "a1b2"), "Qa1b2");
        assert_eq!(san_of(queens, "a3b2"), "Q3b2");
        assert_eq!(san_of(queens, "c1b2"), "Qcb2");
        // A pinned rival does not count: only one knight can really go.
        let pinned = "4k3/4r3/8/8/8/2N5/4N3/4K3 w - - 0 1";
        assert_eq!(san_of(pinned, "c3d5"), "Nd5");
    }

    #[test]
    fn castling_promotion_check_and_mate() {
        let castles = "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1";
        assert_eq!(san_of(castles, "e1g1"), "O-O");
        assert_eq!(san_of(castles, "e1c1"), "O-O-O");
        assert_eq!(san_of("4k3/P7/8/8/8/8/8/4K3 w - - 0 1", "a7a8q"), "a8=Q+");
        assert_eq!(
            san_of("1r2k3/P7/8/8/8/8/8/4K3 w - - 0 1", "a7b8n"),
            "axb8=N"
        );
        assert_eq!(san_of("6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1", "a1a8"), "Ra8#");
    }

    #[test]
    fn every_move_is_read_back() {
        // From all positions of the bench and those one move later.
        for start in crate::bench::positions() {
            let after = legal_moves(&start)
                .iter()
                .map(|&mv| start.make_move(mv))
                .collect::<Vec<_>>();
            for pos in after.iter().chain([&start]) {
                for &mv in &legal_moves(pos) {
                    let text = san(pos, mv);
                    assert_eq!(parse_san(pos, &text), Some(mv), "{text} in {pos:?}");
                }
            }
        }
    }

    #[test]
    fn sloppy_notation_is_understood() {
        let read = |fen: &str, text: &str| {
            let pos = Position::from_fen(fen).unwrap();
            parse_san(&pos, text).map(|mv| mv.to_uci(false))
        };
        let open = "rnbqkbnr/ppp1pppp/8/3p4/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2";
        for (text, expected) in [
            // Marks that are missing, or too many.
            ("ed5", Some("e4d5")),
            ("exd5!?", Some("e4d5")),
            ("e4xd5", Some("e4d5")),
            ("Bb5", Some("f1b5")),
            ("Nf3+", Some("g1f3")),
            // More of the origin than needed, and both squares.
            ("Ng1f3", Some("g1f3")),
            ("N1f3", Some("g1f3")),
            ("Ng1-f3", Some("g1f3")),
            ("g1f3", Some("g1f3")),
            ("g1-f3", Some("g1f3")),
            ("Pd4", Some("d2d4")),
            // Not legal, or no move at all.
            ("Nd4", None),
            ("e6", None),
            ("Nf9", None),
            ("Qd8=Q", None),
            ("", None),
            ("N", None),
            ("x", None),
            ("ş4", None),
        ] {
            assert_eq!(read(open, text).as_deref(), expected, "{text}");
        }
        let castles = "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1";
        for text in ["O-O", "0-0", "o-o", "O-O+", "e1g1"] {
            assert_eq!(read(castles, text).as_deref(), Some("e1g1"), "{text}");
        }
        assert_eq!(read(castles, "0-0-0!").as_deref(), Some("e1c1"));
        let promotion = "1r2k3/P7/8/8/8/8/8/4K3 w - - 0 1";
        for (text, expected) in [
            ("a8=N", Some("a7a8n")),
            ("a8Q", Some("a7a8q")),
            ("a8", Some("a7a8q")),
            ("axb8(R)+", Some("a7b8r")),
            ("ab8=b", Some("a7b8b")),
            ("a8=K", None),
        ] {
            assert_eq!(read(promotion, text).as_deref(), expected, "{text}");
        }
        // Either knight could go to d2: no guessing.
        let knights = "4k3/8/8/8/8/5N2/8/1N2K3 w - - 0 1";
        assert_eq!(read(knights, "Nd2"), None);
        assert_eq!(read(knights, "Nbd2").as_deref(), Some("b1d2"));
        // En passant, as some still write it.
        let passing = "4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1";
        assert_eq!(read(passing, "exd6e.p.").as_deref(), Some("e5d6"));
    }
}

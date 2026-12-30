//! The rule on endgames that cannot be won (`endgame::is_drawn`), held against
//! the truth: a whole endgame, solved position by position.
//!
//! White has a king, a pawn on the a-file and maybe the bishop that does not
//! control a8, where the pawn promotes; black has only the king. The solution
//! works backwards: at first only the positions that are won at once are known,
//! and then, over and over, those from which white can reach a won one, or from
//! which black cannot avoid it.

use fishrod::board::Position;
use fishrod::endgame::is_drawn;
use fishrod::movegen::legal_moves;
use fishrod::types::{Color, MoveKind, Piece, PieceType, Square};

/// The number of a position of this endgame, and how many there can be.
const NUMBERS: usize = 2 * 64 * 64 * 65 * 64;

fn number(pos: &Position) -> Option<usize> {
    let find = |piece| Square::all().find(|&sq| pos.piece_on(sq) == Some(piece));
    let pawn = find(Piece::WhitePawn)?.index();
    let bishop = find(Piece::WhiteBishop).map_or(64, Square::index);
    let kings = [Color::White, Color::Black].map(|color| pos.king_square(color).index());
    let turn = usize::from(pos.side_to_move() == Color::Black);
    Some((((turn * 64 + kings[0]) * 64 + kings[1]) * 65 + bishop) * 64 + pawn)
}

/// The position with these pieces, if it can occur.
fn position(turn: char, pieces: &[(char, usize)]) -> Option<Position> {
    let mut board = [' '; 64];
    for &(piece, sq) in pieces {
        if board[sq] != ' ' {
            return None;
        }
        board[sq] = piece;
    }
    let ranks: Vec<String> = board
        .chunks(8)
        .rev()
        .map(|rank| rank.iter().collect::<String>().replace(' ', "1"))
        .collect();
    Position::from_fen(&format!("{} {turn} - - 0 1", ranks.join("/"))).ok()
}

/// Where a move leads.
enum Next {
    /// To another position of this endgame, by its number.
    Stays(usize),
    /// Out of it: to a new queen or rook that survives, or to a draw.
    Leaves { won: bool },
}

fn next(pos: &Position) -> Vec<Next> {
    let moves = legal_moves(pos);
    let moves = moves.iter().map(|&mv| {
        let after = pos.make_move(mv);
        if let Some(number) = number(&after) {
            return Next::Stays(number);
        }
        let promoted = matches!(
            mv.kind(),
            MoveKind::Promotion(PieceType::Queen | PieceType::Rook)
        );
        let replies = legal_moves(&after);
        let is_taken = replies.iter().any(|reply| reply.to() == mv.to());
        let is_stalemate = replies.is_empty() && after.checkers().is_empty();
        Next::Leaves {
            won: promoted && !is_taken && !is_stalemate,
        }
    });
    moves.collect()
}

#[test]
#[ignore = "slow; run with cargo test --release -- --ignored"]
fn what_is_called_drawn_cannot_be_won() {
    let is_dark = |sq: &usize| (sq / 8 + sq % 8).is_multiple_of(2);
    let mut positions = Vec::new();
    for pawn in (1..7).map(|rank| 8 * rank) {
        for bishop in (0..64).filter(is_dark).map(Some).chain([None]) {
            for kings in 0..64 * 64 {
                for turn in ['w', 'b'] {
                    let mut pieces = vec![('P', pawn), ('K', kings / 64), ('k', kings % 64)];
                    pieces.extend(bishop.map(|sq| ('B', sq)));
                    positions.extend(position(turn, &pieces));
                }
            }
        }
    }
    let nexts: Vec<Vec<Next>> = positions.iter().map(next).collect();

    let mut is_won = vec![false; NUMBERS];
    loop {
        let mut found = 0;
        for (pos, nexts) in positions.iter().zip(&nexts) {
            let number = number(pos).unwrap();
            if is_won[number] {
                continue;
            }
            let wins = |next: &Next| match next {
                Next::Stays(number) => is_won[*number],
                Next::Leaves { won } => *won,
            };
            let won = match pos.side_to_move() {
                Color::White => nexts.iter().any(wins),
                // Without a move black is mated, or it is stalemate.
                Color::Black if nexts.is_empty() => !pos.checkers().is_empty(),
                Color::Black => nexts.iter().all(wins),
            };
            if won {
                is_won[number] = true;
                found += 1;
            }
        }
        if found == 0 {
            break;
        }
    }

    let mut called_drawn = 0;
    for pos in positions.iter().filter(|pos| is_drawn(pos)) {
        assert!(!is_won[number(pos).unwrap()], "white wins {pos:?}");
        called_drawn += 1;
    }
    let won = is_won.iter().filter(|&&won| won).count();
    println!(
        "{} positions, {won} won, {called_drawn} called drawn",
        positions.len()
    );
    // It says something about many of them, and far from all are drawn.
    assert!(called_drawn > 50_000 && won > positions.len() / 2);
}

//! A game: where it started, the moves played and the position they led to.
//!
//! A position does not tell whether it has occurred before, so the rules on
//! draws need the whole game. So does the search, which has to know what the
//! next move might repeat.

use crate::board::Position;
use crate::movegen::legal_moves;
use crate::search::insufficient_material;
use crate::types::{Color, Move};

/// Whether and how a game has ended by the rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ongoing,
    /// The side to move is mated.
    Checkmate,
    Stalemate,
    /// Fifty moves by each side without a capture or a pawn move.
    FiftyMoves,
    /// The position has occurred for the third time.
    Repetition,
    /// Neither side has enough left to mate.
    InsufficientMaterial,
}

/// See the module's description.
#[derive(Clone, Debug)]
pub struct Game {
    start: Position,
    moves: Vec<Move>,
    position: Position,
    history: Vec<u64>,
}

impl Game {
    /// A game that starts from `start`.
    pub fn new(start: Position) -> Game {
        Game {
            start,
            moves: Vec::new(),
            position: start,
            history: Vec::new(),
        }
    }

    /// Plays `mv`, which must be legal.
    pub fn play(&mut self, mv: Move) {
        self.history.push(self.position.key());
        self.position = self.position.make_move(mv);
        // After a capture or a pawn move no earlier position can come back.
        if self.position.halfmove_clock() == 0 {
            self.history.clear();
        }
        self.moves.push(mv);
    }

    /// The position that the game started from.
    pub fn start(&self) -> &Position {
        &self.start
    }

    /// The moves played so far.
    pub fn moves(&self) -> &[Move] {
        &self.moves
    }

    /// The position after them.
    pub fn position(&self) -> &Position {
        &self.position
    }

    /// Keys of the earlier positions since the last capture or pawn move,
    /// oldest first. Only these can occur again.
    pub fn history(&self) -> &[u64] {
        &self.history
    }

    /// Whether the game is over. Mate and stalemate come first: they end a game
    /// even with the hundredth quiet half-move.
    pub fn status(&self) -> Status {
        let pos = &self.position;
        if legal_moves(pos).is_empty() {
            return if pos.checkers().is_empty() {
                Status::Stalemate
            } else {
                Status::Checkmate
            };
        }
        let earlier = self.history.iter().filter(|&&key| key == pos.key());
        if pos.halfmove_clock() >= 100 {
            Status::FiftyMoves
        } else if earlier.count() >= 2 {
            Status::Repetition
        } else if insufficient_material(pos) {
            Status::InsufficientMaterial
        } else {
            Status::Ongoing
        }
    }

    /// The side that has won, if the game is over and not drawn.
    pub fn winner(&self) -> Option<Color> {
        (self.status() == Status::Checkmate).then(|| !self.position.side_to_move())
    }
}

impl Default for Game {
    /// A game from the usual starting position.
    fn default() -> Game {
        Game::new(Position::startpos())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notation::parse_move;

    /// The game from `fen` with `moves` in UCI notation.
    fn game(fen: &str, moves: &str) -> Game {
        let mut game = Game::new(Position::from_fen(fen).unwrap());
        for text in moves.split_whitespace() {
            let mv = parse_move(game.position(), text, false).unwrap();
            game.play(mv);
        }
        game
    }

    #[test]
    fn games_end_by_the_rules() {
        let start = Position::STARTPOS_FEN;
        let shuffle = "g1f3 g8f6 f3g1 f6g8";
        for (fen, moves, expected) in [
            (start, "e2e4 e7e5", Status::Ongoing),
            (start, "f2f3 e7e5 g2g4 d8h4", Status::Checkmate),
            ("7k/8/6K1/8/8/8/8/5Q2 w - - 0 1", "f1f7", Status::Stalemate),
            // The starting position comes back once, and once more.
            (start, shuffle, Status::Ongoing),
            (
                start,
                "g1f3 g8f6 f3g1 f6g8 g1f3 g8f6 f3g1 f6g8",
                Status::Repetition,
            ),
            ("4k3/8/8/8/8/8/8/R3K3 w - - 98 80", "a1a2", Status::Ongoing),
            (
                "4k3/8/8/8/8/8/8/R3K3 w - - 98 80",
                "a1a2 e8e7",
                Status::FiftyMoves,
            ),
            // Mate counts even with the hundredth half-move.
            ("7k/8/6K1/8/8/8/8/R7 w - - 99 80", "a1a8", Status::Checkmate),
            (
                "4k3/8/8/8/8/8/3n4/4K3 w - - 0 1",
                "",
                Status::InsufficientMaterial,
            ),
        ] {
            assert_eq!(game(fen, moves).status(), expected, "{fen} {moves}");
        }
    }

    #[test]
    fn the_history_holds_what_can_occur_again() {
        let game = game(Position::STARTPOS_FEN, "e2e4 e7e5 g1f3 b8c6");
        assert_eq!(game.moves().len(), 4);
        // e7e5 was a pawn move: only the positions after it can come back.
        assert_eq!(game.history().len(), 2);
        assert_eq!(game.start(), &Position::startpos());
        assert_eq!(Game::default().status(), Status::Ongoing);
    }

    #[test]
    fn only_a_mate_has_a_winner() {
        let mated = game(Position::STARTPOS_FEN, "f2f3 e7e5 g2g4 d8h4");
        assert_eq!(mated.winner(), Some(Color::Black));
        assert_eq!(game(Position::STARTPOS_FEN, "e2e4").winner(), None);
        let stalemate = game("7k/8/6K1/8/8/8/8/5Q2 w - - 0 1", "f1f7");
        assert_eq!(stalemate.winner(), None);
    }
}

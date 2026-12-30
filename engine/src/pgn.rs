//! Reading games in PGN (Portable Game Notation), the common file format for
//! chess games.
//!
//! A file holds any number of games, each with some tags (`[White "..."]`),
//! the moves in algebraic notation and the result. Comments, alternative lines
//! in parentheses and annotation codes may stand anywhere among the moves;
//! they are skipped. What people paste is often not quite by the book: tags
//! may be missing, moves may be cut off. So as much as possible is read, and
//! what is wrong with a game is told along with it.

use std::iter::Peekable;
use std::str::Chars;

use crate::board::Position;
use crate::game::Game;
use crate::notation::parse_san;
use crate::types::Color;

/// A game from a PGN file.
#[derive(Clone, Debug)]
pub struct PgnGame {
    /// The tags, name and value, in their order in the file.
    pub tags: Vec<(String, String)>,
    pub game: Game,
    /// `1-0`, `0-1`, `1/2-1/2`, or `*` if the game has no result.
    pub result: &'static str,
    /// Why the game was not read to its end, if it was not. `game` holds what
    /// comes before that.
    pub problem: Option<String>,
}

const RESULTS: [&str; 4] = ["1-0", "0-1", "1/2-1/2", "*"];

/// Something in a PGN file.
enum Token {
    Tag(String, String),
    /// A move, a move number, a result: anything between spaces.
    Word(String),
}

/// Reads all games in `text`.
pub fn read(text: &str) -> Vec<PgnGame> {
    let mut games = Vec::new();
    let mut reader = Reader::default();
    let mut chars = text.chars().peekable();
    while let Some(token) = next_token(&mut chars) {
        match token {
            Token::Tag(name, value) => {
                // Tags stand before the moves, so this is the next game.
                if reader.has_moves {
                    games.push(std::mem::take(&mut reader).finish("*"));
                }
                reader.tags.push((name, value));
            }
            Token::Word(word) => {
                if let Some(result) = RESULTS.into_iter().find(|&result| result == word) {
                    games.push(std::mem::take(&mut reader).finish(result));
                } else {
                    reader.read_move(&word);
                }
            }
        }
    }
    if reader.has_moves || !reader.tags.is_empty() {
        games.push(reader.finish("*"));
    }
    games
}

/// The game being read.
#[derive(Default)]
struct Reader {
    tags: Vec<(String, String)>,
    /// `None` until the first move shows that the tags are complete.
    game: Option<Game>,
    has_moves: bool,
    problem: Option<String>,
}

impl Reader {
    /// Sets up the board: the usual one, unless the tag `FEN` gives another.
    fn begin(&mut self) {
        let fen = self
            .tags
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("fen"))
            .map(|(_, value)| Position::from_fen(value));
        self.game = Some(match fen {
            None => Game::default(),
            Some(Ok(start)) => Game::new(start),
            Some(Err(err)) => {
                self.problem = Some(format!("invalid FEN: {err}"));
                Game::default()
            }
        });
    }

    fn read_move(&mut self, word: &str) {
        self.has_moves = true;
        if self.game.is_none() {
            self.begin();
        }
        // After a move that cannot be read the rest makes no sense.
        let (Some(game), None) = (&mut self.game, &self.problem) else {
            return;
        };
        // A number may stick to its move: "12.Nf3", "12...Nf6". Castling is
        // sometimes written with zeros, which are no number.
        let text = if word.starts_with("0-0") {
            word
        } else {
            word.trim_start_matches(|c: char| c.is_ascii_digit())
                .trim_start_matches(['.', '…'])
        };
        // Judgements such as "!?" may stand on their own, and so may "e.p.".
        if text.trim_matches(['!', '?', '+', '-', '=']).is_empty() || text == "e.p." {
            return;
        }
        match parse_san(game.position(), text) {
            Some(mv) => game.play(mv),
            None => {
                let pos = game.position();
                let dots = match pos.side_to_move() {
                    Color::White => ".",
                    Color::Black => "...",
                };
                let number = pos.fullmove_number();
                self.problem = Some(format!("illegal or unknown move '{number}{dots} {text}'"));
            }
        }
    }

    fn finish(mut self, result: &'static str) -> PgnGame {
        if self.game.is_none() {
            self.begin();
        }
        PgnGame {
            tags: self.tags,
            game: self.game.unwrap_or_default(),
            result,
            problem: self.problem,
        }
    }
}

/// The next thing in the text that matters, or `None` at its end.
fn next_token(chars: &mut Peekable<Chars>) -> Option<Token> {
    // How many alternative lines are open around this place.
    let mut depth = 0;
    loop {
        match *chars.peek()? {
            '{' => skip_past(chars, '}'),
            ';' => skip_past(chars, '\n'),
            '(' => {
                depth += 1;
                chars.next();
            }
            ')' => {
                depth = u32::saturating_sub(depth, 1);
                chars.next();
            }
            '[' if depth == 0 => {
                if let Some(tag) = read_tag(chars) {
                    return Some(tag);
                }
            }
            c if c.is_whitespace() || matches!(c, '}' | '[' | ']' | '\u{feff}') => {
                chars.next();
            }
            _ => {
                let word = read_word(chars);
                // Codes such as "$1" stand for judgements.
                if depth == 0 && !word.starts_with('$') {
                    return Some(Token::Word(word));
                }
            }
        }
    }
}

/// Goes on to after the next `end`.
fn skip_past(chars: &mut Peekable<Chars>, end: char) {
    chars.find(|&c| c == end);
}

/// Goes on to the closing bracket, or to the end of the line without one.
fn skip_brackets(chars: &mut Peekable<Chars>) {
    while chars.next_if(|&c| c != ']' && c != '\n').is_some() {}
}

fn read_word(chars: &mut Peekable<Chars>) -> String {
    let mut word = String::new();
    while let Some(c) = chars
        .next_if(|&c| !c.is_whitespace() && !matches!(c, '{' | '}' | '(' | ')' | '[' | ']' | ';'))
    {
        word.push(c);
    }
    word
}

/// Reads `[Name "value"]`; the next character is the bracket. In a value a
/// backslash stands before quotes and backslashes that belong to it. Returns
/// `None` for anything else in brackets.
fn read_tag(chars: &mut Peekable<Chars>) -> Option<Token> {
    chars.next();
    let name = read_word(chars);
    while chars.next_if(|c| c.is_whitespace()).is_some() {}
    if chars.next_if_eq(&'"').is_none() {
        skip_brackets(chars);
        return None;
    }
    let mut value = String::new();
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => value.extend(chars.next()),
            // A value ends on its line, even if the quotes are missing.
            '\n' => return None,
            c => value.push(c),
        }
    }
    skip_brackets(chars);
    (!name.is_empty()).then_some(Token::Tag(name, value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::Status;
    use crate::rng::Rng;

    fn uci(game: &PgnGame) -> String {
        let moves: Vec<String> = game
            .game
            .moves()
            .iter()
            .map(|mv| mv.to_uci(false))
            .collect();
        moves.join(" ")
    }

    #[test]
    fn a_game_by_the_book() {
        let games = read(
            "[Event \"A \\\"Night\\\" at the Opera\"]\n[White \"Morphy, Paul\"]\n[Result \"1-0\"]\n\n\
             1. e4 e5 2. Nf3 d6 3. d4 Bg4 4. dxe5 Bxf3 5. Qxf3 dxe5 6. Bc4 Nf6 7. Qb3 Qe7\n\
             8. Nc3 c6 9. Bg5 b5 10. Nxb5 cxb5 11. Bxb5+ Nbd7 12. O-O-O Rd8 13. Rxd7 Rxd7\n\
             14. Rd1 Qe6 15. Bxd7+ Nxd7 16. Qb8+ Nxb8 17. Rd8# 1-0\n",
        );
        let [game] = &games[..] else {
            panic!("{games:?}")
        };
        assert_eq!(game.tags[0].1, "A \"Night\" at the Opera");
        assert_eq!(game.tags[1], ("White".into(), "Morphy, Paul".into()));
        assert_eq!((game.result, &game.problem), ("1-0", &None));
        assert_eq!(game.game.moves().len(), 33);
        assert_eq!(game.game.status(), Status::Checkmate);
        assert!(uci(game).ends_with("b3b8 d7b8 d1d8"));
    }

    #[test]
    fn comments_lines_and_judgements_are_skipped() {
        let games = read(
            "1.e4! {best by test [%clk 0:10:00] (really)} e5 $1 (1...c5 2.Nf3 (2.c3 {Alapin}) d6) \
             2.Nf3 ; the rest of the line 2.f4\n 2...Nc6?! 3. Bb5 !? a6 *",
        );
        assert_eq!(games.len(), 1);
        assert_eq!(uci(&games[0]), "e2e4 e7e5 g1f3 b8c6 f1b5 a7a6");
        assert_eq!(games[0].problem, None);
    }

    #[test]
    fn many_games_with_and_without_tags() {
        let text = "\u{feff}[White \"A\"]\n\n1. d4 1/2-1/2\n\n[White \"B\"]\n\n1. c4 e5\n\n\
                    [White \"C\"]\n\n0-1\n\n1. e4 *  1. f4";
        let games = read(text);
        let read: Vec<_> = games
            .iter()
            .map(|game| (game.tags.len(), uci(game), game.result))
            .collect();
        assert_eq!(
            read,
            [
                (1, "d2d4".to_string(), "1/2-1/2"),
                (1, "c2c4 e7e5".to_string(), "*"),
                (1, String::new(), "0-1"),
                (0, "e2e4".to_string(), "*"),
                (0, "f2f4".to_string(), "*"),
            ]
        );
        assert!(super::read("").is_empty());
        assert!(super::read(" \n {nothing} ").is_empty());
    }

    #[test]
    fn games_from_other_positions() {
        let games = read(
            "[SetUp \"1\"]\n[FEN \"r3k2r/8/8/8/8/8/8/R3K2R b KQkq - 0 20\"]\n\n20... 0-0 21. O-O-O",
        );
        assert_eq!(uci(&games[0]), "e8g8 e1c1");
        assert_eq!(games[0].game.start().fullmove_number(), 20);

        let games = read("[FEN \"nonsense\"]\n\n1. e4");
        assert!(
            games[0]
                .problem
                .as_ref()
                .unwrap()
                .starts_with("invalid FEN")
        );
        assert!(games[0].game.moves().is_empty());
    }

    #[test]
    fn what_cannot_be_read_ends_the_game_there() {
        let games = read("1. e4 e5 2. Nf6 Nc6 3. Bb5 1-0\n\n1. d4 d5 2. c4 *");
        assert_eq!(uci(&games[0]), "e2e4 e7e5");
        let problem = games[0].problem.as_deref();
        assert_eq!(problem, Some("illegal or unknown move '2. Nf6'"));
        assert_eq!(games[0].result, "1-0");
        // The next game is not affected.
        assert_eq!(
            (uci(&games[1]).as_str(), &games[1].problem),
            ("d2d4 d7d5 c2c4", &None)
        );

        let games = read("1. e4 e5 2. Nf3 Ke4");
        let problem = games[0].problem.as_deref();
        assert_eq!(problem, Some("illegal or unknown move '2... Ke4'"));
    }

    #[test]
    fn broken_text_does_no_harm() {
        for text in [
            "[",
            "[Event",
            "[Event \"x",
            "[Event \"x\\",
            "{never closed",
            "((1. e4",
            ")) 1. e4",
            "[] 1. e4",
            "[Event x] 1. e4",
            "1.",
            "...",
            "$",
            "\\",
            "é♞ 1. ♘f3",
            "0-0-0-0",
        ] {
            let games = read(text);
            assert!(games.len() <= 1, "{text}: {games:?}");
        }
        assert_eq!(uci(&read(")) 1. e4")[0]), "e2e4");
        assert_eq!(uci(&read("[Event x]\n1. e4")[0]), "e2e4");
    }

    #[test]
    fn random_text_does_no_harm() {
        let pieces = [
            "[",
            "]",
            "\"",
            "\\",
            "{",
            "}",
            "(",
            ")",
            ";",
            "\n",
            " ",
            "$3",
            "1.",
            "12...",
            "e4",
            "e5",
            "Nf3",
            "Nc6",
            "exd5",
            "O-O",
            "0-0",
            "e8=Q",
            "1-0",
            "*",
            "!",
            "?!",
            "x",
            "N",
            "FEN",
            "[FEN \"",
            "8/8/8",
            " w - -",
            "é",
            "♞",
            "-",
            "=",
            "..",
            "[White \"A\"]",
        ];
        let mut rng = Rng::new(5);
        let mut moves = 0;
        for _ in 0..4_000 {
            let mut text = String::new();
            for _ in 0..rng.next_u64() % 24 {
                text.push_str(pieces[(rng.next_u64() % pieces.len() as u64) as usize]);
                if rng.next_u64().is_multiple_of(2) {
                    text.push(' ');
                }
            }
            for game in read(&text) {
                assert!(game.game.position().is_consistent(), "{text}");
                moves += game.game.moves().len();
            }
        }
        // Some of it makes sense, or this would test nothing.
        assert!(moves > 100, "{moves}");
    }
}

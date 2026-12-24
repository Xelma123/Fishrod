//! Games of the engine against itself, played inside one process.
//!
//! Every game starts from a few random moves, so that no two are alike, and
//! both sides then search a small fixed number of nodes per move. Games that
//! are clearly decided or clearly drawn are stopped early. The games serve as
//! training data (`datagen`) and to compare settings of the search (`tune`).

use std::sync::atomic::AtomicBool;

use crate::board::Position;
use crate::datagen::record::{GameRecord, GameResult};
use crate::endgame;
use crate::movegen::legal_moves;
use crate::openings::random_line;
use crate::rng::Rng;
use crate::search::{
    Limits, SearchState, TranspositionTable, insufficient_material, mate_in, search,
};
use crate::types::Color;

/// Random half-moves at the start of a game: this many or one more, so that
/// either side may have the first move that counts.
const RANDOM_PLIES: usize = 8;
/// An opening is played on only if the search scores it within this many
/// centipawns of level: games that are lopsided from the start have little to
/// teach.
const MAX_OPENING_SCORE: i32 = 150;
/// The game is won once the score has been at least this high, in
/// centipawns, for this many half-moves in a row.
const WIN_SCORE: i32 = 1_500;
const WIN_PLIES: u32 = 4;
/// The game is drawn once the score has been within this many centipawns of
/// level for this many half-moves in a row, from this half-move on.
const DRAW_SCORE: i32 = 8;
const DRAW_PLIES: u32 = 12;
const DRAW_MIN_PLY: usize = 80;
/// Longer games count as drawn.
const MAX_PLIES: usize = 400;
/// The transposition table of each thread, in MiB: small tables stay in the
/// processor's cache, and these searches fill no more.
const HASH_MB: usize = 4;

/// One side of a game: a search with its own memory.
pub struct Player {
    tt: TranspositionTable,
    pub(crate) state: SearchState,
}

impl Player {
    pub fn new() -> Player {
        Player {
            tt: TranspositionTable::new(HASH_MB).expect("a small hash table fits in memory"),
            state: SearchState::new(),
        }
    }

    /// Forgets the last game.
    fn clear(&mut self) {
        self.tt.clear();
        self.state.clear();
    }
}

impl Default for Player {
    fn default() -> Player {
        Player::new()
    }
}

/// A position after some random moves from the starting position, for a game
/// to start from. Not every one is balanced; `play` turns down those that
/// are not.
pub(crate) fn random_opening(rng: &mut Rng) -> Position {
    loop {
        let plies = RANDOM_PLIES + (rng.next_u64() >> 63) as usize;
        if let Some(pos) = random_line(rng, plies) {
            return pos;
        }
    }
}

/// Plays a game from `start`, with `nodes` as each search's soft limit. The
/// players take turns, the first one making the first move; a single player
/// plays both sides. `stops_early` lets the game end once its result is
/// beyond doubt; otherwise it is played to its end, or until one side has
/// only its king left and the other enough to mate it.
///
/// Returns the game with the number of nodes searched, or `None` if one side
/// is clearly ahead from the start.
pub fn play(
    start: Position,
    players: &mut [Player],
    nodes: u64,
    stops_early: bool,
) -> Option<(GameRecord, u64)> {
    let never_stop = AtomicBool::new(false);
    let limits = Limits {
        soft_nodes: Some(nodes),
        nodes: Some(nodes * 8),
        ..Limits::default()
    };
    players.iter_mut().for_each(Player::clear);

    let mut pos = start;
    let mut history: Vec<u64> = Vec::new();
    let mut moves = Vec::new();
    let mut total_nodes = 0;
    let (mut winning_plies, mut level_plies) = (0, 0);
    let mut leader = Color::White;
    let result = loop {
        if let Some(result) = game_over(&pos, &history) {
            break result;
        }
        // Against a bare king nothing is left to be found out.
        if let Some(winner) = endgame::winner(&pos) {
            break GameResult::win_for(winner);
        }
        if moves.len() >= MAX_PLIES {
            break GameResult::Draw;
        }
        let turn = moves.len() % players.len();
        let Player { tt, state } = &mut players[turn];
        let outcome = search(&pos, &history, limits, tt, state, &never_stop, |_| {});
        let mv = outcome.best_move?;
        total_nodes += outcome.nodes;
        if moves.is_empty() && outcome.score.abs() > MAX_OPENING_SCORE {
            return None;
        }
        let white_score = match pos.side_to_move() {
            Color::White => outcome.score,
            Color::Black => -outcome.score,
        };
        moves.push((mv, white_score as i16));

        // Unless it is to be played out, stop once the result is beyond doubt.
        let ahead = if white_score > 0 {
            Color::White
        } else {
            Color::Black
        };
        if stops_early && mate_in(white_score).is_some() {
            break GameResult::win_for(ahead);
        }
        if white_score.abs() < WIN_SCORE {
            winning_plies = 0;
        } else if ahead == leader {
            winning_plies += 1;
        } else {
            winning_plies = 1;
        }
        leader = ahead;
        if stops_early && winning_plies >= WIN_PLIES {
            break GameResult::win_for(leader);
        }
        level_plies = if white_score.abs() <= DRAW_SCORE {
            level_plies + 1
        } else {
            0
        };
        if stops_early && level_plies >= DRAW_PLIES && moves.len() >= DRAW_MIN_PLY {
            break GameResult::Draw;
        }

        history.push(pos.key());
        pos = pos.make_move(mv);
        if pos.halfmove_clock() == 0 {
            history.clear();
        }
    };
    let game = GameRecord {
        start,
        result,
        moves,
    };
    Some((game, total_nodes))
}

/// The result if the game is over in `pos` by the rules. `history` holds the
/// keys of the positions since the last capture or pawn move.
fn game_over(pos: &Position, history: &[u64]) -> Option<GameResult> {
    if legal_moves(pos).is_empty() {
        return Some(if pos.checkers().is_empty() {
            GameResult::Draw
        } else {
            GameResult::win_for(!pos.side_to_move())
        });
    }
    let repeated = history.iter().filter(|&&key| key == pos.key()).count() >= 2;
    (repeated || pos.halfmove_clock() >= 100 || insufficient_material(pos))
        .then_some(GameResult::Draw)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first games for a seed, searched with 100 nodes per move.
    fn games(seed: u64, count: usize) -> Vec<GameRecord> {
        let mut rng = Rng::new(seed);
        let mut players = [Player::new()];
        std::iter::repeat_with(|| play(random_opening(&mut rng), &mut players, 100, true))
            .flatten()
            .map(|(game, _)| game)
            .take(count)
            .collect()
    }

    #[test]
    fn games_are_legal_and_reproducible() {
        let first = games(3, 3);
        for game in &first {
            assert!(!game.moves.is_empty());
            for (pos, mv, _) in game.positions() {
                assert!(legal_moves(&pos).contains(&mv));
            }
        }
        assert_eq!(games(3, 3), first);
        assert_ne!(games(4, 3), first);
    }

    #[test]
    fn two_players_alike_play_like_one() {
        // Each has only its own searches to learn from, but the opening
        // move is the same.
        let start = random_opening(&mut Rng::new(8));
        let one = play(start, &mut [Player::new()], 100, true);
        let two = play(start, &mut [Player::new(), Player::new()], 100, true);
        let first_move = |game: Option<(GameRecord, u64)>| game.map(|(game, _)| game.moves[0]);
        assert_eq!(first_move(one), first_move(two));
    }

    #[test]
    fn the_rules_end_games() {
        let result = |fen: &str| game_over(&Position::from_fen(fen).unwrap(), &[]);
        let mated = "rnb1kbnr/pppp1ppp/8/4p3/6Pq/5P2/PPPPP2P/RNBQKBNR w KQkq - 1 3";
        assert_eq!(result(mated), Some(GameResult::BlackWins));
        assert_eq!(
            result("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1"),
            Some(GameResult::Draw)
        );
        assert_eq!(
            result("8/8/4k3/8/8/2KB4/8/8 w - - 0 1"),
            Some(GameResult::Draw)
        );
        assert_eq!(
            result("7k/8/8/8/8/8/8/KQ6 b - - 100 80"),
            Some(GameResult::Draw)
        );
        assert_eq!(result(Position::STARTPOS_FEN), None);

        // The third time the same position comes up.
        let pos = Position::startpos();
        assert_eq!(game_over(&pos, &[pos.key()]), None);
        let twice = [pos.key(), 1, pos.key(), 2];
        assert_eq!(game_over(&pos, &twice), Some(GameResult::Draw));
    }
}

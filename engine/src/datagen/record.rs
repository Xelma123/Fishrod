//! The file format of recorded games.
//!
//! A file is a sequence of games. Each game is its starting position packed
//! into 32 bytes, then 4 bytes per half-move (the move and the score the
//! search gave it, from white's point of view), then four zero bytes. This is
//! the uncompressed "viriformat" layout, which existing training tools read
//! too, so the recorded games are not tied to Fishrod's own trainer. All
//! numbers are little-endian; the score is in centipawns.

use std::io::{self, Read, Write};

use crate::board::{CastlingSide, Position};
use crate::types::{Bitboard, Color, Move, MoveKind, Piece, PieceType, Square};

/// The size of a packed starting position.
const HEADER_BYTES: usize = 32;
/// The code of a rook that may still castle, in place of its piece type.
const CASTLING_ROOK: u8 = 6;
/// The en passant field when there is no such square.
const NO_EN_PASSANT: u8 = 64;
/// Move types, in the top two bits of a packed move.
const TYPE_EN_PASSANT: u16 = 1;
const TYPE_CASTLE: u16 = 2;
const TYPE_PROMOTION: u16 = 3;

/// How a game ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameResult {
    BlackWins,
    Draw,
    WhiteWins,
}

impl GameResult {
    /// The result of a game won by `color`.
    pub fn win_for(color: Color) -> GameResult {
        match color {
            Color::White => GameResult::WhiteWins,
            Color::Black => GameResult::BlackWins,
        }
    }

    /// Half-points for `color`: 0 for a loss, 1 for a draw, 2 for a win.
    pub fn half_points(self, color: Color) -> u8 {
        let white = self as u8;
        match color {
            Color::White => white,
            Color::Black => 2 - white,
        }
    }
}

/// One recorded game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameRecord {
    pub start: Position,
    pub result: GameResult,
    /// Every move played, with the search's score for the position before
    /// it, in centipawns from white's point of view.
    pub moves: Vec<(Move, i16)>,
}

impl GameRecord {
    /// Appends the game to `out`.
    pub fn write_to(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&pack_position(&self.start, self.result))?;
        for &(mv, score) in &self.moves {
            out.write_all(&pack_move(mv).to_le_bytes())?;
            out.write_all(&score.to_le_bytes())?;
        }
        out.write_all(&[0; 4])
    }

    /// Reads the next game, or `None` at the end of the input. A game cut
    /// short, as by a crash while it was being written, is an error.
    pub fn read_from(input: &mut impl Read) -> io::Result<Option<GameRecord>> {
        let mut header = [0; HEADER_BYTES];
        if input.read(&mut header[..1])? == 0 {
            return Ok(None);
        }
        input.read_exact(&mut header[1..])?;
        let (start, result) =
            unpack_position(&header).ok_or_else(|| invalid("invalid starting position"))?;
        let mut moves = Vec::with_capacity(128);
        let mut pos = start;
        loop {
            let mut bytes = [0; 4];
            input.read_exact(&mut bytes)?;
            let packed = u16::from_le_bytes([bytes[0], bytes[1]]);
            if packed == 0 {
                break;
            }
            let mv = unpack_move(packed, &pos).ok_or_else(|| invalid("invalid move"))?;
            moves.push((mv, i16::from_le_bytes([bytes[2], bytes[3]])));
            pos = pos.make_move(mv);
        }
        Ok(Some(GameRecord {
            start,
            result,
            moves,
        }))
    }

    /// Every position of the game with the move played in it and its score
    /// (from white's point of view).
    pub fn positions(&self) -> impl Iterator<Item = (Position, Move, i16)> + '_ {
        let mut pos = self.start;
        self.moves.iter().map(move |&(mv, score)| {
            let before = pos;
            pos = pos.make_move(mv);
            (before, mv, score)
        })
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// The 32 bytes of a starting position and the game's result:
///
/// | bytes | field                                                        |
/// |-------|--------------------------------------------------------------|
/// | 0-7   | the occupied squares, as a bitboard                          |
/// | 8-23  | the piece on each of them, a1 first: 4 bits each, low half of |
/// |       | the byte first; the type in 3 bits, then 1 bit for black     |
/// | 24    | the en passant square, 64 for none, plus 128 for black to move |
/// | 25    | the halfmove clock                                           |
/// | 26-27 | the fullmove number                                          |
/// | 28-29 | a score, unused                                              |
/// | 30    | the result: 0 black wins, 1 draw, 2 white wins               |
/// | 31    | unused                                                       |
fn pack_position(pos: &Position, result: GameResult) -> [u8; HEADER_BYTES] {
    let mut bytes = [0; HEADER_BYTES];
    let occupied = pos.occupied();
    let mut squares: u64 = 0;
    for (index, sq) in occupied.into_iter().enumerate() {
        squares |= 1 << sq.index();
        let Some(piece) = pos.piece_on(sq) else {
            continue;
        };
        let color = piece.color();
        let castles = CastlingSide::ALL
            .into_iter()
            .any(|side| pos.castling_rook(color, side) == Some(sq));
        let kind = if castles {
            CASTLING_ROOK
        } else {
            piece.piece_type().index() as u8
        };
        let code = kind | (color.index() as u8) << 3;
        bytes[8 + index / 2] |= code << (4 * (index % 2));
    }
    bytes[..8].copy_from_slice(&squares.to_le_bytes());
    let en_passant = pos
        .en_passant()
        .map_or(NO_EN_PASSANT, |sq| sq.index() as u8);
    bytes[24] = en_passant | (pos.side_to_move().index() as u8) << 7;
    bytes[25] = pos.halfmove_clock().min(255) as u8;
    bytes[26..28].copy_from_slice(&pos.fullmove_number().to_le_bytes());
    bytes[30] = result as u8;
    bytes
}

/// The position and result packed by `pack_position`. Goes through FEN text,
/// which checks the position; `None` if anything is wrong.
fn unpack_position(bytes: &[u8; HEADER_BYTES]) -> Option<(Position, GameResult)> {
    let squares = u64::from_le_bytes(bytes[..8].try_into().ok()?);
    if squares.count_ones() > 32 {
        return None;
    }
    let mut board = [None; 64];
    let mut castling = String::new();
    let occupied = Square::all().filter(|sq| squares >> sq.index() & 1 == 1);
    for (index, sq) in occupied.enumerate() {
        let code = bytes[8 + index / 2] >> (4 * (index % 2)) & 0xF;
        let color = Color::ALL[usize::from(code >> 3)];
        let piece_type = match code & 7 {
            CASTLING_ROOK => {
                let file = (b'a' + sq.file()) as char;
                castling.push(match color {
                    Color::White => file.to_ascii_uppercase(),
                    Color::Black => file,
                });
                PieceType::Rook
            }
            kind => *PieceType::ALL.get(usize::from(kind))?,
        };
        board[sq.index()] = Some(Piece::new(color, piece_type));
    }

    let mut fen = String::new();
    for rank in (0..8).rev() {
        let mut empty = 0;
        for file in 0..8 {
            match board[Square::from_coords(file, rank).index()] {
                Some(piece) => {
                    if empty > 0 {
                        fen.push_str(&empty.to_string());
                        empty = 0;
                    }
                    fen.push(piece.to_char());
                }
                None => empty += 1,
            }
        }
        if empty > 0 {
            fen.push_str(&empty.to_string());
        }
        if rank > 0 {
            fen.push('/');
        }
    }
    fen.push(' ');
    fen.push(if bytes[24] & 0x80 == 0 { 'w' } else { 'b' });
    fen.push(' ');
    fen.push_str(if castling.is_empty() { "-" } else { &castling });
    fen.push(' ');
    match bytes[24] & 0x7F {
        sq if sq < NO_EN_PASSANT => fen.push_str(&Square::new(sq).to_string()),
        _ => fen.push('-'),
    }
    let fullmove = u16::from_le_bytes([bytes[26], bytes[27]]).max(1);
    fen.push_str(&format!(" {} {fullmove}", bytes[25]));

    let result = match bytes[30] {
        0 => GameResult::BlackWins,
        1 => GameResult::Draw,
        2 => GameResult::WhiteWins,
        _ => return None,
    };
    Some((Position::from_fen(&fen).ok()?, result))
}

/// A move in 16 bits: origin (0-5), destination (6-11), promotion piece from
/// knight 0 to queen 3 (12-13) and type (14-15). Castling goes from the
/// king's square to the rook's, as in `Move`.
fn pack_move(mv: Move) -> u16 {
    let (promotion, kind) = match mv.kind() {
        MoveKind::Normal | MoveKind::DoublePush => (0, 0),
        MoveKind::EnPassant => (0, TYPE_EN_PASSANT),
        MoveKind::Castle => (0, TYPE_CASTLE),
        MoveKind::Promotion(piece_type) => (piece_type.index() as u16 - 1, TYPE_PROMOTION),
    };
    mv.from().index() as u16 | (mv.to().index() as u16) << 6 | promotion << 12 | kind << 14
}

/// The move packed by `pack_move`, played in `pos`. `None` if the squares do
/// not hold what such a move needs; the move is not otherwise checked.
fn unpack_move(bits: u16, pos: &Position) -> Option<Move> {
    let from = Square::new((bits & 0x3F) as u8);
    let to = Square::new((bits >> 6 & 0x3F) as u8);
    let us = pos.side_to_move();
    let piece = pos.piece_on(from).filter(|piece| piece.color() == us)?;
    let own_target = pos.piece_on(to).filter(|piece| piece.color() == us);
    let kind = match bits >> 14 {
        TYPE_EN_PASSANT => MoveKind::EnPassant,
        TYPE_CASTLE => MoveKind::Castle,
        TYPE_PROMOTION => MoveKind::Promotion(PieceType::ALL[usize::from(bits >> 12 & 3) + 1]),
        _ if piece.piece_type() == PieceType::Pawn && from.rank().abs_diff(to.rank()) == 2 => {
            MoveKind::DoublePush
        }
        _ => MoveKind::Normal,
    };
    // Only castling lands on a piece of our own: the rook.
    let plausible = match own_target {
        Some(target) => kind == MoveKind::Castle && target.piece_type() == PieceType::Rook,
        None => kind != MoveKind::Castle,
    };
    let enemy_king = Bitboard::from_square(pos.king_square(!us));
    (plausible && !enemy_king.contains(to)).then(|| Move::new(from, to, kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;
    use crate::movegen::legal_moves;
    use crate::rng::Rng;

    /// A random game from `start`, with made-up scores.
    fn random_game(start: Position, rng: &mut Rng) -> GameRecord {
        let mut pos = start;
        let mut moves = Vec::new();
        for _ in 0..60 {
            let legal = legal_moves(&pos);
            if legal.is_empty() {
                break;
            }
            let mv = legal[(rng.next_u64() % legal.len() as u64) as usize];
            moves.push((mv, rng.next_u64() as i16));
            pos = pos.make_move(mv);
        }
        let result = [
            GameResult::BlackWins,
            GameResult::Draw,
            GameResult::WhiteWins,
        ][(rng.next_u64() % 3) as usize];
        GameRecord {
            start,
            result,
            moves,
        }
    }

    #[test]
    fn games_survive_a_round_trip() {
        // The bench positions include Chess960 castling and en passant.
        let mut rng = Rng::new(5);
        let games: Vec<GameRecord> = bench::positions()
            .into_iter()
            .map(|start| random_game(start, &mut rng))
            .collect();
        let mut file = Vec::new();
        for game in &games {
            game.write_to(&mut file).unwrap();
        }
        let expected: usize = games.iter().map(|game| 36 + 4 * game.moves.len()).sum();
        assert_eq!(file.len(), expected);

        let mut input = file.as_slice();
        for game in &games {
            assert_eq!(
                GameRecord::read_from(&mut input).unwrap().as_ref(),
                Some(game)
            );
        }
        assert_eq!(GameRecord::read_from(&mut input).unwrap(), None);
    }

    #[test]
    fn the_starting_position_packs_as_documented() {
        let bytes = pack_position(&Position::startpos(), GameResult::WhiteWins);
        assert_eq!(bytes[..8], [0xFF, 0xFF, 0, 0, 0, 0, 0xFF, 0xFF]);
        // a1 to h1: castling rook, knight, bishop, queen, king, bishop,
        // knight, castling rook; two to a byte, the first in the low half.
        assert_eq!(bytes[8..12], [0x16, 0x42, 0x25, 0x61]);
        // The second rank: white pawns.
        assert_eq!(bytes[12..16], [0; 4]);
        // The seventh rank: black pawns; the eighth like the first, in black.
        assert_eq!(bytes[16..20], [0x88; 4]);
        assert_eq!(bytes[20..24], [0x9E, 0xCA, 0xAD, 0xE9]);
        assert_eq!(bytes[24..], [64, 0, 1, 0, 0, 0, 2, 0]);
    }

    #[test]
    fn moves_pack_as_documented() {
        let (e1, h1, a7, b8) = (Square::E1, Square::H1, Square::A7, Square::B8);
        assert_eq!(
            pack_move(Move::new(e1, h1, MoveKind::Castle)),
            4 | 7 << 6 | 2 << 14
        );
        assert_eq!(
            pack_move(Move::new(a7, b8, MoveKind::Promotion(PieceType::Queen))),
            48 | 57 << 6 | 3 << 12 | 3 << 14
        );
    }

    #[test]
    fn a_game_cut_short_is_an_error() {
        let mut file = Vec::new();
        random_game(Position::startpos(), &mut Rng::new(1))
            .write_to(&mut file)
            .unwrap();
        for length in [10, 33, file.len() - 1] {
            assert!(GameRecord::read_from(&mut &file[..length]).is_err());
        }
        // Garbage is refused rather than replayed.
        assert!(GameRecord::read_from(&mut &[0xFF; 64][..]).is_err());
    }

    #[test]
    fn positions_replay_the_game() {
        let game = random_game(Position::startpos(), &mut Rng::new(9));
        let replayed: Vec<(Position, Move, i16)> = game.positions().collect();
        assert_eq!(replayed.len(), game.moves.len());
        assert_eq!(replayed[0].0, game.start);
        for pair in replayed.windows(2) {
            assert_eq!(pair[0].0.make_move(pair[0].1), pair[1].0);
        }
    }

    #[test]
    fn results_count_half_points() {
        assert_eq!(GameResult::win_for(Color::White), GameResult::WhiteWins);
        assert_eq!(GameResult::WhiteWins.half_points(Color::White), 2);
        assert_eq!(GameResult::WhiteWins.half_points(Color::Black), 0);
        assert_eq!(GameResult::Draw.half_points(Color::Black), 1);
    }
}

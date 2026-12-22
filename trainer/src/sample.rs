//! A training position, packed into 32 bytes.
//!
//! Everything is seen from the side to move: with black to move the board is
//! turned around and the colors are swapped, so a position and its
//! color-swapped twin are the same sample. This is the "ChessBoard" layout of
//! the bulletformat library, so other training tools can read the files too.
//! Numbers are little-endian.
//!
//! | bytes | field                                                          |
//! |-------|----------------------------------------------------------------|
//! | 0-7   | the occupied squares, as a bitboard                            |
//! | 8-23  | the piece on each of them, a1 first: 4 bits each, low half of  |
//! |       | the byte first; the type in 3 bits, then 1 bit for the opponent |
//! | 24-25 | the score in centipawns                                        |
//! | 26    | the result: 0 a loss, 1 a draw, 2 a win                        |
//! | 27    | the square of our king                                         |
//! | 28    | the square of the opponent's king, seen from the opponent      |
//! | 29-31 | unused                                                         |

use fishrod::board::Position;
use fishrod::nnue::{SCALE, feature, output_bucket};
use fishrod::types::{Bitboard, Color, Piece, Square};

/// The size of a packed position.
pub const SAMPLE_BYTES: usize = 32;

/// A packed position. A plain array of bytes, so that whole files can be read
/// straight into a list of them.
pub type Sample = [u8; SAMPLE_BYTES];

/// Set in a piece's code if it is the opponent's.
const OPPONENT: u8 = 8;
/// The most pieces a position can have.
const MAX_PIECES: usize = 32;
/// Turns a square around to the other side's view.
const FLIP_RANKS: u8 = 56;

/// The piece for each code, with the side to move as white. The codes that
/// belong to no piece are filled with kings.
const PIECES: [Piece; 16] = [
    Piece::WhitePawn,
    Piece::WhiteKnight,
    Piece::WhiteBishop,
    Piece::WhiteRook,
    Piece::WhiteQueen,
    Piece::WhiteKing,
    Piece::WhiteKing,
    Piece::WhiteKing,
    Piece::BlackPawn,
    Piece::BlackKnight,
    Piece::BlackBishop,
    Piece::BlackRook,
    Piece::BlackQueen,
    Piece::BlackKing,
    Piece::BlackKing,
    Piece::BlackKing,
];

/// Packs a position. The score (in centipawns) and the result (in half-points)
/// are the side to move's.
pub fn pack(pos: &Position, score: i16, half_points: u8) -> Sample {
    let us = pos.side_to_move();
    let (flip, occupied) = match us {
        Color::White => (0, pos.occupied().0),
        // Reversing the bytes of a bitboard turns the ranks around.
        Color::Black => (FLIP_RANKS, pos.occupied().0.swap_bytes()),
    };
    let mut sample = [0; SAMPLE_BYTES];
    sample[..8].copy_from_slice(&occupied.to_le_bytes());
    for (index, sq) in Bitboard(occupied).into_iter().enumerate() {
        let Some(piece) = pos.piece_on(Square::new(sq.index() as u8 ^ flip)) else {
            continue;
        };
        let owner = if piece.color() == us { 0 } else { OPPONENT };
        let code = piece.piece_type().index() as u8 | owner;
        sample[8 + index / 2] |= code << (4 * (index % 2));
    }
    sample[24..26].copy_from_slice(&score.to_le_bytes());
    sample[26] = half_points;
    sample[27] = pos.king_square(us).index() as u8 ^ flip;
    sample[28] = pos.king_square(!us).index() as u8 ^ flip ^ FLIP_RANKS;
    sample
}

/// The score in centipawns, from the side to move's point of view.
pub fn score(sample: &Sample) -> i16 {
    i16::from_le_bytes([sample[24], sample[25]])
}

/// The expected result that the network should predict for this position: the
/// real result (0 to 1) counts `lambda`, the chances that the score stands for
/// count the rest.
///
/// The result is the truth, but one blunder later in the game spoils it; the
/// score is steadier, but only as good as the search that gave it.
pub fn target(sample: &Sample, lambda: f32) -> f32 {
    let result = f32::from(sample[26]) / 2.0;
    let chances = sigmoid(f32::from(score(sample)) / SCALE as f32);
    lambda * result + (1.0 - lambda) * chances
}

/// The logistic function, which turns an evaluation into an expected result.
pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// The inputs that a position switches on, for either perspective.
pub struct Features {
    us: [u16; MAX_PIECES],
    them: [u16; MAX_PIECES],
    count: usize,
}

impl Features {
    /// Unpacks a sample.
    pub fn of(sample: &Sample) -> Features {
        let mut occupied = [0; 8];
        occupied.copy_from_slice(&sample[..8]);
        let occupied = Bitboard(u64::from_le_bytes(occupied));
        let our_king = Square::new(sample[27] % 64);
        let their_king = Square::new((sample[28] ^ FLIP_RANKS) % 64);
        let mut features = Features {
            us: [0; MAX_PIECES],
            them: [0; MAX_PIECES],
            count: (occupied.popcount() as usize).min(MAX_PIECES),
        };
        let inputs = features.us.iter_mut().zip(&mut features.them);
        for (index, (sq, (us, them))) in occupied.into_iter().zip(inputs).enumerate() {
            let code = sample[8 + index / 2] >> (4 * (index % 2)) & 0xF;
            let piece = PIECES[usize::from(code)];
            *us = feature(Color::White, our_king, piece, sq) as u16;
            *them = feature(Color::Black, their_king, piece, sq) as u16;
        }
        features
    }

    /// The active inputs as the side to move sees them.
    pub fn us(&self) -> &[u16] {
        &self.us[..self.count]
    }

    /// The active inputs as the other side sees them.
    pub fn them(&self) -> &[u16] {
        &self.them[..self.count]
    }

    /// Which set of output weights the position uses.
    pub fn bucket(&self) -> usize {
        output_bucket(self.count as u32)
    }
}

/// Made-up positions with pieces on random squares, in which nothing but the
/// material decides the score: a problem that is easy to learn.
#[cfg(test)]
pub fn material_samples(count: usize, rng: &mut crate::rng::Rng) -> Vec<Sample> {
    const VALUES: [i16; 5] = [100, 300, 300, 500, 900];
    let mut sample = || {
        let mut squares: Vec<u8> = (0..64).collect();
        rng.shuffle(&mut squares);
        let mut board = [None; 64];
        board[usize::from(squares[0])] = Some(5);
        board[usize::from(squares[1])] = Some(5 | OPPONENT);
        let mut score = 0;
        for &square in &squares[2..2 + rng.below(15)] {
            let kind = rng.below(5);
            let ours = rng.below(2) == 0;
            score += if ours { VALUES[kind] } else { -VALUES[kind] };
            board[usize::from(square)] = Some(kind as u8 | if ours { 0 } else { OPPONENT });
        }

        let mut sample = [0; SAMPLE_BYTES];
        let mut occupied = 0u64;
        let pieces = board.iter().enumerate();
        let pieces = pieces.filter_map(|(square, code)| code.map(|code| (square, code)));
        for (index, (square, code)) in pieces.enumerate() {
            occupied |= 1 << square;
            sample[8 + index / 2] |= code << (4 * (index % 2));
        }
        sample[..8].copy_from_slice(&occupied.to_le_bytes());
        sample[24..26].copy_from_slice(&score.to_le_bytes());
        sample[26] = (score.signum() + 1) as u8;
        sample[27] = squares[0];
        sample[28] = squares[1] ^ FLIP_RANKS;
        sample
    };
    (0..count).map(|_| sample()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FENS: [&str; 5] = [
        Position::STARTPOS_FEN,
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 b - - 0 1",
        "r4rk1/1pp1qppp/p1np1n2/2b1p1B1/2B1P1b1/P1NP1N2/1PP1QPPP/R4RK1 b - - 0 10",
        "8/8/4k3/8/8/2KB4/8/7r w - - 0 1",
    ];

    /// The same position with the colors swapped and the board turned around.
    fn twin(fen: &str) -> String {
        let swap_case = |text: &str| -> String {
            text.chars()
                .map(|c| match c.is_ascii_uppercase() {
                    true => c.to_ascii_lowercase(),
                    false => c.to_ascii_uppercase(),
                })
                .collect()
        };
        let fields: Vec<&str> = fen.split(' ').collect();
        let ranks: Vec<&str> = fields[0].rsplit('/').collect();
        let side = if fields[1] == "w" { "b" } else { "w" };
        format!(
            "{} {side} {} - 0 1",
            swap_case(&ranks.join("/")),
            swap_case(fields[2])
        )
    }

    #[test]
    fn twins_pack_the_same() {
        for fen in FENS {
            let pos = Position::from_fen(fen).unwrap();
            let other = Position::from_fen(&twin(fen)).unwrap();
            assert_ne!(pos.side_to_move(), other.side_to_move());
            assert_eq!(pack(&pos, 35, 2), pack(&other, 35, 2), "{fen}");
        }
    }

    #[test]
    fn features_are_those_of_the_position() {
        for fen in FENS {
            let pos = Position::from_fen(fen).unwrap();
            let expected = |perspective: Color| {
                let mut features: Vec<u16> = pos
                    .occupied()
                    .into_iter()
                    .map(|sq| {
                        let piece = pos.piece_on(sq).unwrap();
                        feature(perspective, pos.king_square(perspective), piece, sq) as u16
                    })
                    .collect();
                features.sort_unstable();
                features
            };
            let features = Features::of(&pack(&pos, 0, 1));
            let mut us = features.us().to_vec();
            let mut them = features.them().to_vec();
            us.sort_unstable();
            them.sort_unstable();
            assert_eq!(us, expected(pos.side_to_move()), "{fen}");
            assert_eq!(them, expected(!pos.side_to_move()), "{fen}");
            assert_eq!(features.bucket(), output_bucket(pos.occupied().popcount()));
        }
    }

    #[test]
    fn the_layout_is_as_documented() {
        // White: Kc3, Bd3. Black: Ke6, Rh1. Seen by black, to move.
        let pos = Position::from_fen("8/8/4k3/8/8/2KB4/8/7r b - - 0 1").unwrap();
        let sample = pack(&pos, -210, 1);
        let squares = [Square::E3, Square::C6, Square::D6, Square::H8];
        let occupied = squares.iter().fold(0, |set, sq| set | 1u64 << sq.index());
        assert_eq!(sample[..8], occupied.to_le_bytes());
        // Our king and their king, then their bishop and our rook.
        assert_eq!(sample[8..10], [0xD5, 0x3A]);
        assert_eq!(sample[10..24], [0; 14]);
        assert_eq!(score(&sample), -210);
        assert_eq!(sample[26], 1);
        assert_eq!(usize::from(sample[27]), Square::E3.index());
        assert_eq!(usize::from(sample[28]), Square::C3.index());
        assert_eq!(sample[29..], [0; 3]);
    }

    #[test]
    fn the_target_blends_result_and_score() {
        let pos = Position::startpos();
        let won = pack(&pos, SCALE as i16, 2);
        let chances = sigmoid(1.0);
        assert!((chances - 0.731_058_6).abs() < 1e-6);
        assert_eq!(target(&won, 1.0), 1.0);
        assert_eq!(target(&won, 0.0), chances);
        assert!((target(&won, 0.25) - (0.25 + 0.75 * chances)).abs() < 1e-6);
        assert_eq!(target(&pack(&pos, 0, 0), 0.5), 0.25);
    }
}

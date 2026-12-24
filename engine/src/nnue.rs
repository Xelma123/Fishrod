//! The evaluation network (NNUE): a small neural network, trained on
//! Fishrod's own games, that scores positions.
//!
//! The network looks at the board twice, once through the eyes of each side
//! (a perspective). Every piece on the board switches on one input, and each
//! input adds its own row of weights to that perspective's hidden layer (its
//! accumulator). A move only touches a few pieces, so the hidden layers are
//! not worked out afresh for every position but updated: that is what makes
//! the network "efficiently updatable" (Yu Nasu, 2018).
//!
//! The rest of the network is small enough to be worked out for every
//! position. The neurons of each hidden layer are multiplied in pairs, so that
//! the network can tell when two things come together. Two dense layers, of 8
//! and 32 neurons, turn these products into the score for the side to move.
//! Products and a few layers behind the accumulators are what the networks of
//! the strongest engines have in common, Stockfish's among them; the sizes
//! suit the number of games that this network learns from.
//!
//! This file fixes the layout that the engine and the trainer share: which
//! input a piece switches on, how the numbers are scaled, and how a network
//! is stored in a file. `network` reads the file, `evaluator` keeps the
//! hidden layers up to date, and `dense` does the rest.

mod dense;
mod evaluator;
mod network;

pub use evaluator::{Evaluator, evaluate};
pub use network::load_network;

use crate::types::{Color, Piece, Square};

/// Inputs per perspective: 2 colors, 6 piece types and 64 squares.
pub const INPUTS: usize = 768;
/// Neurons in the hidden layer of each perspective.
pub const HIDDEN: usize = 512;
/// Neurons in the first dense layer. It hands on each sum twice, clamped to
/// 0..1 and squared.
pub const FIRST: usize = 8;
pub const FIRST_OUT: usize = 2 * FIRST;
/// Neurons in the second dense layer.
pub const SECOND: usize = 32;
/// The dense layers come in this many sets, chosen by the number of pieces on
/// the board, since the same things matter differently in an endgame.
pub const OUTPUT_BUCKETS: usize = 8;

// How the numbers are scaled. In training every activation lies between 0 and
// 1; the engine calculates with whole numbers. Its arithmetic, step by step:
//
// - hidden sums are clamped to 0..=QA; the product of two of them, divided by
//   2^PRODUCT_SHIFT and rounded to the nearest, fits a byte. All other
//   divisions round down;
// - weights of the first dense layer are scaled by QB and are at most
//   MAX_FIRST_WEIGHT, so that two of them, times a byte each, add up in 16
//   bits; the layer's sums are divided by 2^FIRST_SHIFT, which makes them ONE at
//   full activation, clamped to -ONE..=ONE, and handed on twice: without the
//   negative ones, and squared and divided by 2^SQUARE_SHIFT;
// - weights of the second dense layer are scaled so that its sums, divided by
//   2^SECOND_SHIFT, are ONE at full activation again; they are clamped to
//   0..=ONE, squared and divided by 2^SQUARE_SHIFT;
// - output weights are scaled so that the last sum, divided by
//   2^OUTPUT_SHIFT, is in centipawns.

/// A hidden neuron at full activation.
pub const QA: i32 = 255;
pub const PRODUCT_SHIFT: u32 = 8;
/// The scale of the first dense layer's weights.
pub const QB: i32 = 128;
/// The largest of those weights, one half: a byte times twice this fits 16
/// bits.
pub const MAX_FIRST_WEIGHT: i32 = 64;
pub const FIRST_SHIFT: u32 = 5;
/// A neuron of the dense layers at full activation:
/// `QA * QA * QB / 2^(PRODUCT_SHIFT + FIRST_SHIFT)`, rounded.
pub const ONE: i32 = 1016;
pub const SQUARE_SHIFT: u32 = 10;
pub const SECOND_SHIFT: u32 = 8;
pub const OUTPUT_SHIFT: u32 = 10;
/// Centipawns per unit of the network's output. The network is trained so
/// that the logistic function of its output is the expected score of the
/// game, so this is also the scale that turns centipawns into chances.
pub const SCALE: i32 = 200;

/// The first bytes of a network file.
pub const MAGIC: [u8; 8] = *b"FISHROD\0";
/// The version of the file format.
pub const FORMAT_VERSION: u32 = 2;
/// The size of the file header. It holds, after the magic bytes and as
/// little-endian 32-bit numbers: the format version, `HIDDEN`, `FIRST`,
/// `SECOND`, `OUTPUT_BUCKETS`, `QA`, `QB` and `SCALE`; the rest is zero.
///
/// The weights follow, little-endian as well:
///
/// - for each input, its row of hidden layer weights (`i16`);
/// - the hidden layer's biases (`i16`);
/// - for each output bucket, the weights of the first dense layer (`i8`): a
///   row of `HIDDEN` for each neuron, the side to move's products first;
/// - for each output bucket, the first dense layer's biases (`i32`);
/// - for each output bucket, the weights of the second dense layer (`i16`): a
///   row of `FIRST_OUT` for each neuron, the squares last;
/// - for each output bucket, the second dense layer's biases (`i32`);
/// - for each output bucket, the output weights (`i16`);
/// - for each output bucket, the output's bias (`i32`).
pub const HEADER_BYTES: usize = 64;

/// The input that `piece` on `sq` switches on in the hidden layer of
/// `perspective`, whose king stands on `king`.
///
/// Each side sees the board from its own end, and its own pieces come first,
/// so that a position and its color-swapped twin look the same. The board is
/// also mirrored so that the king always stands on the queen side half: most
/// of chess works the same on either wing, so what is learned on one also
/// serves on the other.
pub const fn feature(perspective: Color, king: Square, piece: Piece, sq: Square) -> usize {
    let color = (piece.color() as usize) ^ (perspective as usize);
    let square = sq.index() ^ orientation(perspective, king);
    color * 384 + piece.piece_type().index() * 64 + square
}

/// What to exclusive-or a square's index with to see it from `perspective`,
/// whose king stands on `king`: 56 flips the ranks, 7 the files.
pub const fn orientation(perspective: Color, king: Square) -> usize {
    let flip_ranks = match perspective {
        Color::White => 0,
        Color::Black => 56,
    };
    flip_ranks ^ if king.file() >= 4 { 7 } else { 0 }
}

/// The set of output weights for a position with `pieces` pieces, kings
/// included.
pub const fn output_bucket(pieces: u32) -> usize {
    let bucket = pieces.saturating_sub(2) as usize / 4;
    if bucket < OUTPUT_BUCKETS {
        bucket
    } else {
        OUTPUT_BUCKETS - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_piece_and_square_has_its_own_input() {
        for perspective in Color::ALL {
            for king in [Square::B1, Square::G8] {
                let mut seen = [false; INPUTS];
                for piece in Piece::ALL {
                    for sq in Square::all() {
                        let index = feature(perspective, king, piece, sq);
                        assert!(!seen[index]);
                        seen[index] = true;
                    }
                }
            }
        }
    }

    #[test]
    fn mirrored_and_color_swapped_boards_look_the_same() {
        // A white knight on f3 with the king on g1, seen by white, ...
        let white = feature(Color::White, Square::G1, Piece::WhiteKnight, Square::F3);
        // ... looks like the black one on f6 with the king on g8, seen by black, ...
        let black = feature(Color::Black, Square::G8, Piece::BlackKnight, Square::F6);
        // ... and like the white one on c3 with the king on b1.
        let mirrored = feature(Color::White, Square::B1, Piece::WhiteKnight, Square::C3);
        assert_eq!(white, black);
        assert_eq!(white, mirrored);
        assert_eq!(white, 64 + Square::C3.index());
        // The opponent's pieces come after our own.
        let enemy = feature(Color::White, Square::A1, Piece::BlackPawn, Square::A7);
        assert_eq!(enemy, 384 + Square::A7.index());
    }

    #[test]
    fn output_buckets_cover_every_piece_count() {
        assert_eq!(output_bucket(2), 0);
        assert_eq!(output_bucket(5), 0);
        assert_eq!(output_bucket(6), 1);
        assert_eq!(output_bucket(32), OUTPUT_BUCKETS - 1);
        for pieces in 2..32 {
            assert!(output_bucket(pieces) <= output_bucket(pieces + 1));
        }
    }
}

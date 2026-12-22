//! Evaluating the positions of a search.
//!
//! The evaluator follows the search down the tree: it is told each move that
//! is made and taken back, and keeps a stack with the two hidden layers of
//! every position on the way. Nothing is computed until a score is asked
//! for, since many positions are never evaluated. The hidden layers then
//! come from the nearest position above that has them, by adding the rows of
//! the pieces that were put down since and subtracting those of the pieces
//! taken away.

use std::sync::Arc;

use super::network::{Layer, Network, network};
use super::{HIDDEN, QA, QB, SCALE, feature, orientation, output_bucket};
use crate::board::{CastlingSide, Position};
use crate::types::{Color, Move, MoveKind, Piece, PieceType, Square};

/// Evaluations stay within this many centipawns, far from the mate scores.
const MAX_EVALUATION: i32 = 20_000;

/// The pieces a move took off the board and put down.
#[derive(Clone, Copy)]
struct Change {
    removed: [Option<(Piece, Square)>; 2],
    added: [Option<(Piece, Square)>; 2],
    /// The side whose king changed halves of the board, if any: its view of
    /// the board is mirrored, so its hidden layer has to be built afresh.
    mirrored: Option<Color>,
}

impl Change {
    const NONE: Change = Change {
        removed: [None; 2],
        added: [None; 2],
        mirrored: None,
    };

    /// What `mv`, played in `pos`, changes.
    fn of(pos: &Position, mv: Move) -> Change {
        let us = pos.side_to_move();
        let (from, to) = (mv.from(), mv.to());
        let mut change = Change::NONE;
        let Some(piece) = pos.piece_on(from) else {
            return change;
        };
        change.removed[0] = Some((piece, from));
        let mut lands_on = to;
        match mv.kind() {
            MoveKind::Castle => {
                let side = if to.file() > from.file() {
                    CastlingSide::King
                } else {
                    CastlingSide::Queen
                };
                let rook = Piece::new(us, PieceType::Rook);
                lands_on = side.king_destination(us);
                change.removed[1] = Some((rook, to));
                change.added[1] = Some((rook, side.rook_destination(us)));
                change.added[0] = Some((piece, lands_on));
            }
            MoveKind::EnPassant => {
                let captured = Square::from_coords(to.file(), from.rank());
                change.removed[1] = Some((Piece::new(!us, PieceType::Pawn), captured));
                change.added[0] = Some((piece, to));
            }
            MoveKind::Promotion(piece_type) => {
                change.removed[1] = pos.piece_on(to).map(|captured| (captured, to));
                change.added[0] = Some((Piece::new(us, piece_type), to));
            }
            MoveKind::Normal | MoveKind::DoublePush => {
                change.removed[1] = pos.piece_on(to).map(|captured| (captured, to));
                change.added[0] = Some((piece, to));
            }
        }
        if piece.piece_type() == PieceType::King
            && orientation(us, from) != orientation(us, lands_on)
        {
            change.mirrored = Some(us);
        }
        change
    }
}

/// One position on the search path.
#[derive(Clone)]
struct Entry {
    /// The hidden layer of each perspective, if `ready`.
    hidden: [Layer; 2],
    ready: [bool; 2],
    /// The move that led here from the entry below.
    change: Change,
}

/// Scores the positions of a search, move by move.
pub struct Evaluator {
    network: Arc<Network>,
    /// The positions from the root to the current one. Entries beyond `top`
    /// are left over from earlier lines and get reused.
    stack: Vec<Entry>,
    top: usize,
}

impl Evaluator {
    /// An evaluator standing at `root`, for searches up to `depth` moves deep.
    pub fn new(root: &Position, depth: usize) -> Evaluator {
        let entry = Entry {
            hidden: [Layer::ZERO; 2],
            ready: [false; 2],
            change: Change::NONE,
        };
        let mut evaluator = Evaluator {
            network: network(),
            stack: vec![entry; depth + 1],
            top: 0,
        };
        evaluator.reset(root);
        evaluator
    }

    /// Starts again from `root`.
    pub fn reset(&mut self, root: &Position) {
        self.top = 0;
        for perspective in Color::ALL {
            self.build(root, perspective);
        }
    }

    /// Follows `mv`, about to be played in `pos`, the current position. A
    /// null move changes no pieces and must not be reported.
    pub fn push(&mut self, pos: &Position, mv: Move) {
        self.top += 1;
        let entry = &mut self.stack[self.top];
        entry.change = Change::of(pos, mv);
        entry.ready = [false; 2];
    }

    /// Goes back to the position before the last move.
    pub fn pop(&mut self) {
        self.top -= 1;
    }

    /// The score of `pos`, which must be the current position, in centipawns
    /// from the point of view of the side to move.
    pub fn evaluate(&mut self, pos: &Position) -> i32 {
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2, as was just checked.
            #[allow(unsafe_code)]
            return unsafe { self.evaluate_avx2(pos) };
        }
        self.evaluate_with(pos, weigh)
    }

    /// The evaluation, compiled to use AVX2 instructions.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn evaluate_avx2(&mut self, pos: &Position) -> i32 {
        self.evaluate_with(pos, |hidden, weights| weigh_avx2(hidden, weights))
    }

    /// The evaluation, with `weigh` to work out the output. The loops are
    /// plain Rust, which the compiler turns into vector instructions.
    /// Whole numbers give the same score on every processor.
    #[inline(always)]
    fn evaluate_with(&mut self, pos: &Position, weigh: impl Fn(&Layer, &Layer) -> i32) -> i32 {
        for perspective in Color::ALL {
            if !self.stack[self.top].ready[perspective.index()] {
                self.update(pos, perspective);
            }
        }
        let us = pos.side_to_move();
        let hidden = &self.stack[self.top].hidden;
        let bucket = output_bucket(pos.occupied().popcount());
        let sum = [us, !us]
            .into_iter()
            .zip(&self.network.output_weights[bucket])
            .map(|(side, weights)| weigh(&hidden[side.index()], weights))
            .sum::<i32>();
        let value = sum / QA + self.network.output_biases[bucket];
        (value * SCALE / (QA * QB)).clamp(-MAX_EVALUATION, MAX_EVALUATION)
    }

    /// Brings the hidden layer of `perspective` up to date with `pos`.
    #[inline(always)]
    fn update(&mut self, pos: &Position, perspective: Color) {
        let side = perspective.index();
        let mut known = self.top;
        while !self.stack[known].ready[side] {
            if known == 0 || self.stack[known].change.mirrored == Some(perspective) {
                self.build(pos, perspective);
                return;
            }
            known -= 1;
        }
        // The king has stayed on its half since then, so its square now
        // gives the right view of all those positions.
        let king = pos.king_square(perspective);
        for index in known + 1..=self.top {
            let (below, above) = self.stack.split_at_mut(index);
            let before = &below[index - 1].hidden[side];
            let entry = &mut above[0];
            let row = |(piece, sq): (Piece, Square)| {
                &self.network.feature_weights[feature(perspective, king, piece, sq)]
            };
            let [removed, removed_too] = entry.change.removed.map(|place| place.map(row));
            let [added, added_too] = entry.change.added.map(|place| place.map(row));
            let after = &mut entry.hidden[side];
            match (removed, added, removed_too, added_too) {
                (Some(r), Some(a), None, None) => step(before, after, |i| a.0[i] - r.0[i]),
                (Some(r), Some(a), Some(r2), None) => {
                    step(before, after, |i| a.0[i] - r.0[i] - r2.0[i]);
                }
                (Some(r), Some(a), Some(r2), Some(a2)) => {
                    step(before, after, |i| a.0[i] - r.0[i] + a2.0[i] - r2.0[i]);
                }
                _ => *after = *before,
            }
            entry.ready[side] = true;
        }
    }

    /// Builds the hidden layer of `perspective` in `pos` from nothing.
    #[inline(always)]
    fn build(&mut self, pos: &Position, perspective: Color) {
        let entry = &mut self.stack[self.top];
        entry.hidden[perspective.index()] = self.network.hidden(pos, perspective);
        entry.ready[perspective.index()] = true;
    }
}

/// Fills `after` with the values of `before`, each changed by `change`.
#[inline(always)]
fn step(before: &Layer, after: &mut Layer, change: impl Fn(usize) -> i16) {
    for i in 0..HIDDEN {
        after.0[i] = before.0[i] + change(i);
    }
}

impl Network {
    /// The hidden layer of `perspective` in `pos`.
    #[inline(always)]
    fn hidden(&self, pos: &Position, perspective: Color) -> Layer {
        let king = pos.king_square(perspective);
        let mut hidden = self.feature_biases;
        for sq in pos.occupied() {
            if let Some(piece) = pos.piece_on(sq) {
                let row = &self.feature_weights[feature(perspective, king, piece, sq)];
                for i in 0..HIDDEN {
                    hidden.0[i] += row.0[i];
                }
            }
        }
        hidden
    }
}

/// What one hidden layer adds to the output, scaled by `QA * QA * QB`.
///
/// Each neuron's value is clamped to 0..=QA and squared (the SCReLU
/// activation), then weighted. Multiplying value and weight first keeps the
/// product within 16 bits, so the processor can work on twice as many
/// neurons at a time as with the square; this order comes from the engine
/// Lizard.
#[inline(always)]
fn weigh(hidden: &Layer, weights: &Layer) -> i32 {
    let mut sum = 0;
    for i in 0..HIDDEN {
        let value = hidden.0[i].clamp(0, QA as i16);
        let weighted = value.wrapping_mul(weights.0[i]);
        sum += i32::from(weighted) * i32::from(value);
    }
    sum
}

/// `weigh`, sixteen neurons at a time.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(unsafe_code)]
fn weigh_avx2(hidden: &Layer, weights: &Layer) -> i32 {
    use std::arch::x86_64::*;

    let zero = _mm256_setzero_si256();
    let full = _mm256_set1_epi16(QA as i16);
    let mut sums = zero;
    let (hidden, _) = hidden.0.as_chunks::<16>();
    let (weights, _) = weights.0.as_chunks::<16>();
    for (hidden, weights) in hidden.iter().zip(weights) {
        // SAFETY: each pointer comes from a reference to sixteen 16-bit
        // numbers, exactly the 32 bytes read; any alignment will do.
        let (hidden, weights) = unsafe {
            (
                _mm256_loadu_si256(hidden.as_ptr().cast()),
                _mm256_loadu_si256(weights.as_ptr().cast()),
            )
        };
        let values = _mm256_min_epi16(_mm256_max_epi16(hidden, zero), full);
        let weighted = _mm256_mullo_epi16(values, weights);
        sums = _mm256_add_epi32(sums, _mm256_madd_epi16(weighted, values));
    }
    let mut lanes = [0; 8];
    // SAFETY: `lanes` has room for the 32 bytes written; any alignment will do.
    unsafe { _mm256_storeu_si256(lanes.as_mut_ptr().cast(), sums) };
    lanes.iter().sum()
}

/// The score of a position on its own, in centipawns from the point of view
/// of the side to move. A search uses an `Evaluator` instead, which saves
/// most of the work.
pub fn evaluate(pos: &Position) -> i32 {
    Evaluator::new(pos, 0).evaluate(pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;
    use crate::movegen::legal_moves;
    use crate::rng::Rng;

    /// Follows random lines down from `pos`, checking the evaluator against
    /// scores worked out from nothing.
    fn wander(evaluator: &mut Evaluator, pos: &Position, rng: &mut Rng, depth: usize) {
        // Skipping some positions makes the evaluator catch up over several
        // moves at once.
        if !rng.next_u64().is_multiple_of(3) {
            assert_eq!(evaluator.evaluate(pos), evaluate(pos), "{pos:?}");
        }
        let moves = legal_moves(pos);
        if depth == 0 || moves.is_empty() {
            return;
        }
        for _ in 0..2 {
            let mv = moves[(rng.next_u64() % moves.len() as u64) as usize];
            evaluator.push(pos, mv);
            wander(evaluator, &pos.make_move(mv), rng, depth - 1);
            evaluator.pop();
        }
        if pos.checkers().is_empty() {
            // Passing the turn changes no pieces.
            let passed = pos.make_null_move();
            assert_eq!(evaluator.evaluate(&passed), evaluate(&passed));
        }
        assert_eq!(evaluator.evaluate(pos), evaluate(pos), "{pos:?}");
    }

    #[test]
    fn following_moves_matches_starting_afresh() {
        // The bench positions include castling of every kind, promotions
        // and en passant.
        let mut rng = Rng::new(11);
        for pos in bench::positions() {
            let mut evaluator = Evaluator::new(&pos, 8);
            wander(&mut evaluator, &pos, &mut rng, 8);
        }
    }

    #[test]
    fn every_kind_of_move_is_followed() {
        let cases = [
            // Castling short, which crosses to the other half, and long.
            "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1",
            // Chess960: king and rook swap places; the king stays put.
            "4k3/8/8/8/8/8/8/5KR1 w G - 0 1",
            "4k3/8/8/8/8/8/8/2K4R w H - 0 1",
            "4k3/8/8/8/8/8/8/6KR w H - 0 1",
            // Promotions, with and without a capture.
            "1r2k3/P7/8/8/8/8/8/4K3 w - - 0 1",
            // En passant, for both sides.
            "4k3/8/8/3Pp3/8/8/8/4K3 w - e6 0 1",
            "4k3/8/8/8/3Pp3/8/8/4K3 b - d3 0 1",
            // A king crossing the middle, with captures.
            "4k3/8/8/8/8/8/3qr3/3K4 w - - 0 1",
        ];
        for fen in cases {
            let pos = Position::from_fen(fen).unwrap();
            for &mv in &legal_moves(&pos) {
                let mut evaluator = Evaluator::new(&pos, 1);
                evaluator.push(&pos, mv);
                let child = pos.make_move(mv);
                assert_eq!(evaluator.evaluate(&child), evaluate(&child), "{fen} {mv:?}");
                evaluator.pop();
                assert_eq!(evaluator.evaluate(&pos), evaluate(&pos));
            }
        }
    }

    #[test]
    fn vector_instructions_do_not_change_the_score() {
        for pos in bench::positions() {
            let mut evaluator = Evaluator::new(&pos, 0);
            assert_eq!(
                evaluator.evaluate_with(&pos, weigh),
                evaluator.evaluate(&pos)
            );
        }
    }
}

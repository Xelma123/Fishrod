//! The network in the whole numbers that the engine calculates with.
//!
//! Small integers are much faster than floating-point numbers, as one vector
//! instruction handles more of them. The price is rounding: every weight is
//! scaled up and rounded to the nearest whole number. This file writes such
//! networks in the engine's format (see `fishrod::nnue`) and repeats the
//! engine's arithmetic, to check how much the rounding costs.

use std::io::{self, Write};
use std::path::Path;

use fishrod::nnue::{
    FIRST, FIRST_OUT, FIRST_SHIFT, FORMAT_VERSION, HEADER_BYTES, INPUTS, MAGIC, MAX_FIRST_WEIGHT,
    ONE, OUTPUT_BUCKETS, OUTPUT_SHIFT, PRODUCT_SHIFT, QA, QB, SCALE, SECOND, SECOND_SHIFT,
    SQUARE_SHIFT,
};

use crate::files::write_whole;
use crate::network::{Runner, Shape, of_bucket};
use crate::sample::{Features, Sample};

/// How far rounding shifts the network's output in each output bucket.
pub type Shifts = [f32; OUTPUT_BUCKETS];

/// 2 to the power of `shift`.
const fn power(shift: u32) -> f32 {
    (1u32 << shift) as f32
}

// What 1.0 becomes at each step of the engine's arithmetic. These are not
// whole numbers, which the scales of the weights that follow make up for.

/// A product of two hidden neurons.
const PRODUCT: f32 = (QA * QA) as f32 / power(PRODUCT_SHIFT);
/// A sum of the first dense layer, before and after its shift.
const FIRST_SUM: f32 = PRODUCT * QB as f32;
const VALUE: f32 = FIRST_SUM / power(FIRST_SHIFT);
/// The square of such a value.
const SQUARE: f32 = VALUE * VALUE / power(SQUARE_SHIFT);
/// A sum of the second dense layer, before its shift: after it, 1.0 is `VALUE`
/// once more.
const SECOND_SUM: f32 = VALUE * power(SECOND_SHIFT);
/// The last sum: centipawns, before the last shift.
const OUTPUT: f32 = SCALE as f32 * power(OUTPUT_SHIFT);

/// Measures the shifts on `samples`.
///
/// Every weight is off by up to half a unit, up or down, and one would expect
/// that to even out. But activations are never negative and every division
/// rounds down, so the errors add up to nearly the same sum in every position:
/// a shift by some centipawns, and a different one in each bucket, so that the
/// evaluation would jump whenever a capture leads from one bucket to the next.
/// Once the shift is known, the bucket's bias can take it back.
pub fn measure_shifts<'a>(
    shape: Shape,
    weights: &[f32],
    samples: impl IntoIterator<Item = &'a Sample>,
) -> Shifts {
    let rounded = Quantised::new(shape, weights, &[0.0; OUTPUT_BUCKETS]);
    let mut runner = Runner::new(shape);
    let mut sums = [(0.0, 0); OUTPUT_BUCKETS];
    for sample in samples {
        let features = Features::of(sample);
        let exact = f64::from(runner.forward(weights, &features));
        let (error, count) = &mut sums[features.bucket()];
        *error += rounded.output(&features) as f64 / f64::from(OUTPUT) - exact;
        *count += 1;
    }
    sums.map(|(error, count)| (error / f64::from(count.max(1))) as f32)
}

/// A network rounded to whole numbers.
pub struct Quantised {
    shape: Shape,
    /// The weights and biases, in the order of the flat list.
    feature_weights: Vec<i16>,
    feature_biases: Vec<i16>,
    first_weights: Vec<i8>,
    first_biases: Vec<i32>,
    second_weights: Vec<i16>,
    second_biases: Vec<i32>,
    output_weights: Vec<i16>,
    output_biases: Vec<i32>,
}

impl Quantised {
    /// Rounds the given weights and takes back the shifts that this causes.
    pub fn new(shape: Shape, weights: &[f32], shifts: &Shifts) -> Quantised {
        // Converting to a smaller type picks the nearest value it can hold.
        let scaled = |group: std::ops::Range<usize>, scale: f32| {
            weights[group]
                .iter()
                .map(move |value| (value * scale).round())
        };
        let small = |group, scale| scaled(group, scale).map(|value| value as i16).collect();
        let large = |group, scale| scaled(group, scale).map(|value| value as i32).collect();
        // The squares stand for 1.0 with a slightly smaller number than the
        // clamped values.
        let second_weights = weights[shape.second_weights()].iter().enumerate();
        let second_weights = second_weights.map(|(index, weight)| {
            let is_square = index % FIRST_OUT >= FIRST;
            let scale = SECOND_SUM / if is_square { SQUARE } else { VALUE };
            (weight * scale).round() as i16
        });
        Quantised {
            shape,
            feature_weights: small(shape.feature_weights(), QA as f32),
            feature_biases: small(shape.feature_biases(), QA as f32),
            first_weights: scaled(shape.first_weights(), QB as f32)
                .map(|value| (value as i32).clamp(-MAX_FIRST_WEIGHT, MAX_FIRST_WEIGHT) as i8)
                .collect(),
            first_biases: large(shape.first_biases(), FIRST_SUM),
            second_weights: second_weights.collect(),
            second_biases: large(shape.second_biases(), SECOND_SUM),
            output_weights: small(shape.output_weights(), OUTPUT / SQUARE),
            output_biases: weights[shape.output_biases()]
                .iter()
                .zip(shifts)
                .map(|(bias, shift)| ((bias - shift) * OUTPUT).round() as i32)
                .collect(),
        }
    }

    /// Writes the network to a file, in place of any older one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_whole(path, |out| self.write_to(out))
    }

    fn write_to(&self, out: &mut impl Write) -> io::Result<()> {
        let mut bytes = MAGIC.to_vec();
        for field in [
            FORMAT_VERSION,
            self.shape.hidden as u32,
            FIRST as u32,
            SECOND as u32,
            OUTPUT_BUCKETS as u32,
            QA as u32,
            QB as u32,
            SCALE as u32,
        ] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
        bytes.resize(HEADER_BYTES, 0);
        let small = |bytes: &mut Vec<u8>, group: &[i16]| {
            bytes.extend(group.iter().flat_map(|value| value.to_le_bytes()));
        };
        let large = |bytes: &mut Vec<u8>, group: &[i32]| {
            bytes.extend(group.iter().flat_map(|value| value.to_le_bytes()));
        };
        small(&mut bytes, &self.feature_weights);
        small(&mut bytes, &self.feature_biases);
        bytes.extend(
            self.first_weights
                .iter()
                .flat_map(|value| value.to_le_bytes()),
        );
        large(&mut bytes, &self.first_biases);
        small(&mut bytes, &self.second_weights);
        large(&mut bytes, &self.second_biases);
        small(&mut bytes, &self.output_weights);
        large(&mut bytes, &self.output_biases);
        out.write_all(&bytes)
    }

    /// The evaluation for the side to move in centipawns, step by step as the
    /// engine works it out.
    pub fn evaluate(&self, features: &Features) -> i32 {
        (self.output(features) >> OUTPUT_SHIFT) as i32
    }

    /// The network's output, times `OUTPUT`.
    fn output(&self, features: &Features) -> i64 {
        let bucket = features.bucket();
        let mut products = self.products(features.us());
        products.extend(self.products(features.them()));

        let one = i64::from(ONE);
        let first = dense(
            &products,
            &self.first_weights[of_bucket(0..self.first_weights.len(), bucket)],
            &self.first_biases[of_bucket(0..self.first_biases.len(), bucket)],
        );
        let first = first
            .iter()
            .map(|sum| (sum >> FIRST_SHIFT).clamp(-one, one));
        let mut handed_on: Vec<i64> = first.clone().map(|value| value.max(0)).collect();
        handed_on.extend(first.map(|value| (value * value) >> SQUARE_SHIFT));

        let second = dense(
            &handed_on,
            &self.second_weights[of_bucket(0..self.second_weights.len(), bucket)],
            &self.second_biases[of_bucket(0..self.second_biases.len(), bucket)],
        );
        let second = second.iter().map(|sum| (sum >> SECOND_SHIFT).clamp(0, one));
        let second: Vec<i64> = second
            .map(|value| (value * value) >> SQUARE_SHIFT)
            .collect();
        dense(
            &second,
            &self.output_weights[of_bucket(0..self.output_weights.len(), bucket)],
            &[self.output_biases[bucket]],
        )[0]
    }

    /// The products of one perspective's hidden neurons.
    fn products(&self, inputs: &[u16]) -> Vec<i64> {
        debug_assert!(inputs.iter().all(|&input| usize::from(input) < INPUTS));
        let mut sums = self.feature_biases.clone();
        for &input in inputs {
            let row = &self.feature_weights[usize::from(input) * sums.len()..];
            for (sum, weight) in sums.iter_mut().zip(row) {
                *sum += weight;
            }
        }
        let (left, right) = sums.split_at(sums.len() / 2);
        let clamp = |&sum: &i16| i64::from(sum).clamp(0, i64::from(QA));
        let pairs = left.iter().map(clamp).zip(right.iter().map(clamp));
        let half = 1 << (PRODUCT_SHIFT - 1);
        pairs
            .map(|(a, b)| (a * b + half) >> PRODUCT_SHIFT)
            .collect()
    }
}

/// The sums of a dense layer, which has a row of weights for each neuron.
fn dense<W: Copy + Into<i64>>(inputs: &[i64], weights: &[W], biases: &[i32]) -> Vec<i64> {
    let rows = weights.chunks_exact(inputs.len());
    let neurons = biases.iter().zip(rows);
    let sums = neurons.map(|(&bias, row)| {
        let terms = inputs.iter().zip(row);
        i64::from(bias)
            + terms
                .map(|(input, &weight)| input * weight.into())
                .sum::<i64>()
    });
    sums.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;
    use crate::sample::{material_samples, pack};
    use fishrod::board::Position;
    use fishrod::movegen::legal_moves;

    const NO_SHIFTS: Shifts = [0.0; OUTPUT_BUCKETS];

    /// A network whose output strays far from zero.
    fn lively_weights(shape: Shape, seed: u64) -> Vec<f32> {
        let mut weights = shape.random_weights(&mut Rng::new(seed));
        for weight in &mut weights[shape.output_weights()] {
            *weight *= 10.0;
        }
        weights
    }

    #[test]
    fn the_scales_agree_with_the_engine() {
        // A clamped sum at full activation, as the engine rounds it.
        assert_eq!(VALUE.round(), ONE as f32);
        // The largest product still fits a byte.
        assert_eq!(PRODUCT.round(), 254.0);
    }

    #[test]
    fn the_file_is_as_documented() {
        let shape = Shape { hidden: 8 };
        let mut weights = shape.random_weights(&mut Rng::new(5));
        weights[0] = -1.0;
        weights[shape.feature_biases().start] = 0.5;
        weights[shape.first_weights().start] = 0.5;
        weights[shape.first_biases().start] = -1.0;
        weights[shape.output_biases().end - 1] = -0.25;
        let mut file = Vec::new();
        let network = Quantised::new(shape, &weights, &NO_SHIFTS);
        network.write_to(&mut file).unwrap();

        let fields = file[8..64].as_chunks::<4>().0.iter();
        let fields: Vec<u32> = fields.map(|&field| u32::from_le_bytes(field)).collect();
        assert_eq!(file[..8], *b"FISHROD\0");
        assert_eq!(fields[..8], [2, 8, 8, 32, 8, 255, 128, 200]);
        assert_eq!(fields[8..], [0; 6]);

        let hidden_bytes = 2 * 769 * 8;
        let dense_bytes = 8 * 8 + 4 * 8 + 2 * 16 * 32 + 4 * 32 + 2 * 32 + 4;
        assert_eq!(file.len(), 64 + hidden_bytes + 8 * dense_bytes);
        let small = |at: usize| i16::from_le_bytes([file[at], file[at + 1]]);
        assert_eq!(small(64), -255);
        assert_eq!(small(64 + 2 * 768 * 8), 128);
        let first_weights = 64 + hidden_bytes;
        assert_eq!(file[first_weights], 64);
        let first_bias = &file[first_weights + 8 * 8 * 8..][..4];
        assert_eq!(first_bias, (-32_513i32).to_le_bytes());
        assert_eq!(file[file.len() - 4..], (-51_200i32).to_le_bytes());
    }

    /// Reads a network file, the reverse of `write_to`.
    fn read(file: &[u8]) -> Quantised {
        /// Takes `count` numbers off the front.
        fn take<const N: usize, T>(
            file: &mut &[u8],
            count: usize,
            convert: impl Fn([u8; N]) -> T,
        ) -> Vec<T> {
            let (numbers, rest) = file.split_at(count * N);
            *file = rest;
            numbers
                .as_chunks::<N>()
                .0
                .iter()
                .map(|&n| convert(n))
                .collect()
        }
        let shape = Shape {
            hidden: u32::from_le_bytes(file[12..16].try_into().unwrap()) as usize,
        };
        let mut rest = &file[HEADER_BYTES..];
        let network = Quantised {
            shape,
            feature_weights: take(&mut rest, shape.feature_weights().len(), i16::from_le_bytes),
            feature_biases: take(&mut rest, shape.feature_biases().len(), i16::from_le_bytes),
            first_weights: take(&mut rest, shape.first_weights().len(), i8::from_le_bytes),
            first_biases: take(&mut rest, shape.first_biases().len(), i32::from_le_bytes),
            second_weights: take(&mut rest, shape.second_weights().len(), i16::from_le_bytes),
            second_biases: take(&mut rest, shape.second_biases().len(), i32::from_le_bytes),
            output_weights: take(&mut rest, shape.output_weights().len(), i16::from_le_bytes),
            output_biases: take(&mut rest, shape.output_biases().len(), i32::from_le_bytes),
        };
        assert!(rest.is_empty());
        network
    }

    #[test]
    fn the_engine_evaluates_the_same() {
        // The engine's own network, as read here and as read there.
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/net/fishrod.nnue");
        let file = std::fs::read(path).unwrap();
        let network = read(&file);
        let mut written = Vec::new();
        network.write_to(&mut written).unwrap();
        assert!(written == file, "reading and writing do not match");

        let mut rng = Rng::new(21);
        let mut scores = Vec::new();
        for _ in 0..10 {
            let mut pos = Position::startpos();
            for _ in 0..150 {
                let score = network.evaluate(&Features::of(&pack(&pos, 0, 1)));
                assert_eq!(score, fishrod::nnue::evaluate(&pos), "{}", pos.to_fen());
                scores.push(score);
                let legal = legal_moves(&pos);
                if legal.is_empty() {
                    break;
                }
                pos = pos.make_move(legal[rng.below(legal.len())]);
            }
        }
        // A network that always says the same would prove nothing.
        scores.sort_unstable();
        scores.dedup();
        assert!(scores.len() > 100, "{} different scores", scores.len());
    }

    #[test]
    fn rounding_costs_little() {
        let shape = Shape { hidden: 64 };
        let weights = lively_weights(shape, 11);
        let quantised = Quantised::new(shape, &weights, &NO_SHIFTS);
        let mut runner = Runner::new(shape);
        for fen in [
            Position::STARTPOS_FEN,
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
            "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 b - - 0 1",
        ] {
            let features = Features::of(&pack(&Position::from_fen(fen).unwrap(), 0, 1));
            let exact = runner.forward(&weights, &features) * SCALE as f32;
            let rounded = quantised.evaluate(&features) as f32;
            assert!(exact.abs() > 1.0, "{exact}");
            assert!((exact - rounded).abs() < 8.0, "{exact} became {rounded}");
        }
    }

    #[test]
    fn shifts_are_taken_back() {
        let shape = Shape { hidden: 64 };
        let mut weights = lively_weights(shape, 12);
        // Many busy neurons whose weights in the first dense layer are all
        // rounded down.
        weights[shape.feature_biases()].fill(0.8);
        weights[shape.first_weights()].fill(0.4 / QB as f32);
        weights[shape.second_weights()].fill(0.1);
        weights[shape.output_weights()].fill(0.5);
        let mut samples = material_samples(4_000, &mut Rng::new(13));
        let others = samples.split_off(2_000);

        let shifts = measure_shifts(shape, &weights, &samples);
        // The boards have at most 16 pieces, which fill the lower half of the
        // buckets.
        for (bucket, shift) in shifts.iter().enumerate() {
            assert_eq!(*shift < -0.1, bucket < 4, "{shifts:?}");
        }
        let quantised = Quantised::new(shape, &weights, &shifts);
        let mut runner = Runner::new(shape);
        let errors = others.iter().map(|sample| {
            let features = Features::of(sample);
            let exact = f64::from(runner.forward(&weights, &features));
            quantised.output(&features) as f64 / f64::from(OUTPUT) - exact
        });
        let mean = errors.sum::<f64>() / others.len() as f64;
        assert!(mean.abs() < 0.02, "{mean}");
    }
}

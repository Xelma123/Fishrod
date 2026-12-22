//! The network in the whole numbers that the engine calculates with.
//!
//! Small integers are much faster than floating-point numbers, as one vector
//! instruction handles more of them. The price is rounding: every weight is
//! scaled up and rounded to the nearest whole number. This file writes such
//! networks in the engine's format (see `fishrod::nnue`) and repeats the
//! engine's arithmetic, to check how much the rounding costs.

use std::io::{self, Write};
use std::path::Path;

use fishrod::nnue::{FORMAT_VERSION, HEADER_BYTES, INPUTS, MAGIC, OUTPUT_BUCKETS, QA, QB, SCALE};

use crate::files::write_whole;
use crate::network::{Runner, Shape};
use crate::sample::{Features, Sample};

/// Sets of input weights to choose from by the king's square. For now there is
/// just one.
const KING_BUCKETS: u32 = 1;

/// How far rounding shifts the network's output in each output bucket.
pub type Shifts = [f32; OUTPUT_BUCKETS];

/// Measures the shifts on `samples`.
///
/// Every weight is off by up to half a unit, up or down, and one would expect
/// that to even out. But activations are never negative, so the errors of a
/// bucket's output weights add up to nearly the same sum in every position: a
/// shift by as much as ten centipawns or more, and a different one in each
/// bucket, so that the evaluation would jump whenever a capture leads from one
/// bucket to the next. Once the shift is known, the bucket's bias can take it
/// back.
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
        *error += rounded.output(&features) as f64 / f64::from(QA * QB) - exact;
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
    output_weights: Vec<i16>,
    output_biases: Vec<i32>,
}

impl Quantised {
    /// Rounds the given weights and takes back the shifts that this causes.
    pub fn new(shape: Shape, weights: &[f32], shifts: &Shifts) -> Quantised {
        // Converting to a smaller type picks the nearest value it can hold.
        let small = |values: &[f32], scale: i32| -> Vec<i16> {
            let scaled = values.iter().map(|value| value * scale as f32);
            scaled.map(|value| value.round() as i16).collect()
        };
        Quantised {
            shape,
            feature_weights: small(&weights[shape.feature_weights()], QA),
            feature_biases: small(&weights[shape.feature_biases()], QA),
            output_weights: small(&weights[shape.output_weights()], QB),
            output_biases: weights[shape.output_biases()]
                .iter()
                .zip(shifts)
                .map(|(bias, shift)| ((bias - shift) * (QA * QB) as f32).round() as i32)
                .collect(),
        }
    }

    /// Writes the network to a file, in place of any older one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_whole(path, |out| self.write_to(out))
    }

    fn write_to(&self, out: &mut impl Write) -> io::Result<()> {
        let mut header = MAGIC.to_vec();
        for field in [
            FORMAT_VERSION,
            self.shape.hidden as u32,
            KING_BUCKETS,
            OUTPUT_BUCKETS as u32,
            QA as u32,
            QB as u32,
            SCALE as u32,
        ] {
            header.extend_from_slice(&field.to_le_bytes());
        }
        header.resize(HEADER_BYTES, 0);
        out.write_all(&header)?;
        for group in [
            &self.feature_weights,
            &self.feature_biases,
            &self.output_weights,
        ] {
            for value in group {
                out.write_all(&value.to_le_bytes())?;
            }
        }
        for value in &self.output_biases {
            out.write_all(&value.to_le_bytes())?;
        }
        Ok(())
    }

    /// The evaluation for the side to move in centipawns, step by step as the
    /// engine works it out.
    pub fn evaluate(&self, features: &Features) -> i32 {
        (self.output(features) * i64::from(SCALE) / i64::from(QA * QB)) as i32
    }

    /// The network's output, times `QA * QB`.
    fn output(&self, features: &Features) -> i64 {
        let hidden = self.shape.hidden;
        let bucket = features.bucket();
        let weights = &self.output_weights[bucket * 2 * hidden..][..2 * hidden];
        let (our_weights, their_weights) = weights.split_at(hidden);
        let sum = self.half(features.us(), our_weights) + self.half(features.them(), their_weights);
        // Squaring the activation brought in one factor of QA too many.
        sum / i64::from(QA) + i64::from(self.output_biases[bucket])
    }

    /// What one perspective contributes to the output, times `QA * QA * QB`.
    fn half(&self, inputs: &[u16], weights: &[i16]) -> i64 {
        debug_assert!(inputs.iter().all(|&input| usize::from(input) < INPUTS));
        let mut sums = self.feature_biases.clone();
        for &input in inputs {
            let row = &self.feature_weights[usize::from(input) * sums.len()..];
            for (sum, weight) in sums.iter_mut().zip(row) {
                *sum += weight;
            }
        }
        let term = |(&sum, &weight): (&i16, &i16)| {
            let clamped = i32::from(sum).clamp(0, QA);
            i64::from(clamped * i32::from(weight) * clamped)
        };
        sums.iter().zip(weights).map(term).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimizer::MAX_WEIGHT;
    use crate::rng::Rng;
    use crate::sample::{material_samples, pack};
    use fishrod::board::Position;
    use fishrod::movegen::legal_moves;

    const NO_SHIFTS: Shifts = [0.0; OUTPUT_BUCKETS];

    #[test]
    fn the_file_is_as_documented() {
        let shape = Shape { hidden: 8 };
        let mut weights = shape.random_weights(&mut Rng::new(5));
        weights[0] = -1.0;
        weights[shape.feature_biases().start] = 0.5;
        weights[shape.output_weights().start] = MAX_WEIGHT;
        weights[shape.output_biases().end - 1] = -0.25;
        let mut file = Vec::new();
        let network = Quantised::new(shape, &weights, &NO_SHIFTS);
        network.write_to(&mut file).unwrap();

        let small = 768 * 8 + 8 + 8 * 2 * 8;
        assert_eq!(file.len(), 64 + 2 * small + 4 * 8);
        assert_eq!(file[..8], *b"FISHROD\0");
        let fields = file[8..64].as_chunks::<4>().0.iter();
        let fields: Vec<u32> = fields.map(|&field| u32::from_le_bytes(field)).collect();
        assert_eq!(fields[..7], [1, 8, 1, 8, 255, 64, 200]);
        assert_eq!(fields[7..], [0; 7]);

        let number = |index: usize| {
            let at = 64 + 2 * index;
            i16::from_le_bytes([file[at], file[at + 1]])
        };
        assert_eq!(number(0), -255);
        assert_eq!(number(768 * 8), 128);
        assert_eq!(number(769 * 8), 127);
        assert_eq!(file[file.len() - 4..], (-4080i32).to_le_bytes());
    }

    /// Reads a network file, the reverse of `write_to`.
    fn read(file: &[u8]) -> Quantised {
        let shape = Shape {
            hidden: u32::from_le_bytes(file[12..16].try_into().unwrap()) as usize,
        };
        let (small, biases) = file[HEADER_BYTES..].split_at(2 * shape.output_weights().end);
        let small = small.as_chunks().0.iter();
        let small: Vec<i16> = small.map(|&bytes| i16::from_le_bytes(bytes)).collect();
        let biases = biases.as_chunks().0.iter();
        Quantised {
            shape,
            feature_weights: small[shape.feature_weights()].to_vec(),
            feature_biases: small[shape.feature_biases()].to_vec(),
            output_weights: small[shape.output_weights()].to_vec(),
            output_biases: biases.map(|&bytes| i32::from_le_bytes(bytes)).collect(),
        }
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
        let mut weights = shape.random_weights(&mut Rng::new(11));
        for weight in &mut weights[shape.output_weights()] {
            *weight *= 10.0;
        }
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
        let mut weights = shape.random_weights(&mut Rng::new(12));
        // Many busy neurons whose output weights are all rounded down.
        weights[shape.feature_biases()].fill(0.6);
        weights[shape.output_weights()].fill(0.4 / QB as f32);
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
            quantised.output(&features) as f64 / f64::from(QA * QB) - exact
        });
        let mean = errors.sum::<f64>() / others.len() as f64;
        assert!(mean.abs() < 0.01, "{mean}");
    }
}

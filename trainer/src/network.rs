//! The network as it is trained: its weights in floating point, its output for
//! a position, and how a change of each weight would change that output.
//!
//! Every active input adds its row of weights to the hidden layer, once for
//! each side's view of the board. A neuron's activation is its sum clamped to
//! 0..1 and then squared ("SCReLU"): the square lets a single layer multiply
//! what it sees, and the clamp keeps the numbers small enough for the engine's
//! whole-number arithmetic. The output is a weighted sum of all activations.
//!
//! All weights live in one flat list, group after group, so that the optimizer
//! and the checkpoints need not know what they mean.

use std::ops::Range;

use fishrod::nnue::{INPUTS, OUTPUT_BUCKETS};

use crate::rng::Rng;
use crate::sample::{Features, sigmoid};

/// Where the weights lie in the flat list, which depends only on the size of
/// the hidden layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Neurons for each of the two perspectives.
    pub hidden: usize,
}

impl Shape {
    /// The rows of the inputs, one after the other.
    pub fn feature_weights(self) -> Range<usize> {
        0..INPUTS * self.hidden
    }

    /// The biases of the hidden layer.
    pub fn feature_biases(self) -> Range<usize> {
        let start = self.feature_weights().end;
        start..start + self.hidden
    }

    /// For each output bucket, the weights of the side to move's neurons, then
    /// those of the other side's.
    pub fn output_weights(self) -> Range<usize> {
        let start = self.feature_biases().end;
        start..start + OUTPUT_BUCKETS * 2 * self.hidden
    }

    /// The bias of each output bucket.
    pub fn output_biases(self) -> Range<usize> {
        let start = self.output_weights().end;
        start..start + OUTPUT_BUCKETS
    }

    /// The number of weights and biases together.
    pub fn parameters(self) -> usize {
        self.output_biases().end
    }

    /// The output weights of `bucket`.
    fn bucket_weights(self, bucket: usize) -> Range<usize> {
        let start = self.output_weights().start + bucket * 2 * self.hidden;
        start..start + 2 * self.hidden
    }

    /// Random weights to start the training from.
    ///
    /// A neuron only learns from positions in which its sum lies between 0 and
    /// 1, so the sums should start out spread over that range. Some 20 inputs
    /// are active in a typical position; with weights of up to 0.1 either way
    /// their sum strays about 0.25 from the bias, and biases a little above
    /// zero keep more than half of the neurons alive in any position. The
    /// output weights start small, so that the first predictions are close to
    /// even chances.
    pub fn random_weights(self, rng: &mut Rng) -> Vec<f32> {
        let mut weights = vec![0.0; self.parameters()];
        for (group, low, high) in [
            (self.feature_weights(), -0.1, 0.1),
            (self.feature_biases(), 0.0, 0.2),
            (self.output_weights(), -0.05, 0.05),
        ] {
            weights[group].fill_with(|| rng.between(low, high));
        }
        weights
    }
}

/// The squared error of the prediction that `output` stands for, and the
/// derivative of that error by `output`.
pub fn loss(output: f32, target: f32) -> (f32, f32) {
    let chances = sigmoid(output);
    let error = chances - target;
    // The logistic function's own derivative is p (1 - p).
    (error * error, 2.0 * error * chances * (1.0 - chances))
}

/// Runs the network on one position at a time.
pub struct Runner {
    shape: Shape,
    /// The sums of the hidden layer: the side to move's half, then the other's.
    sums: Vec<f32>,
}

impl Runner {
    /// Creates the working memory for networks of this shape.
    pub fn new(shape: Shape) -> Runner {
        Runner {
            shape,
            sums: vec![0.0; 2 * shape.hidden],
        }
    }

    /// The network's output for a position; its logistic function is the
    /// expected result for the side to move.
    pub fn forward(&mut self, weights: &[f32], features: &Features) -> f32 {
        let rows = &weights[self.shape.feature_weights()];
        let biases = &weights[self.shape.feature_biases()];
        let (us, them) = self.sums.split_at_mut(self.shape.hidden);
        for (sums, inputs) in [(us, features.us()), (them, features.them())] {
            sums.copy_from_slice(biases);
            add_rows(sums, rows, inputs);
        }
        let bucket = features.bucket();
        let output_weights = &weights[self.shape.bucket_weights(bucket)];
        let bias = weights[self.shape.output_biases().start + bucket];
        bias + weigh(&self.sums, output_weights)
    }

    /// Adds to `gradient` the derivative of the loss by every weight, for the
    /// position that `forward` has just seen. `slope` is the derivative of the
    /// loss by the network's output. Spoils the sums that `forward` left.
    pub fn backward(
        &mut self,
        weights: &[f32],
        features: &Features,
        slope: f32,
        gradient: &mut [f32],
    ) {
        let bucket = features.bucket();
        gradient[self.shape.output_biases().start + bucket] += slope;

        // The derivative by an output weight is its neuron's activation; the
        // derivative by a neuron's sum takes that sum's place.
        let output_weights = &weights[self.shape.bucket_weights(bucket)];
        let output_gradient = &mut gradient[self.shape.bucket_weights(bucket)];
        for ((sum, &weight), total) in self
            .sums
            .iter_mut()
            .zip(output_weights)
            .zip(output_gradient)
        {
            let clamped = sum.clamp(0.0, 1.0);
            *total += slope * clamped * clamped;
            // The activation is flat where the sum is clamped. Below zero the
            // factor `clamped` already says so.
            let steepness = if *sum < 1.0 { 2.0 * clamped } else { 0.0 };
            *sum = slope * weight * steepness;
        }

        // Every active input's row, and the biases, take part in the sums with
        // factor one, so each gets the derivative by the sums.
        let (rows, rest) = gradient.split_at_mut(self.shape.feature_weights().end);
        let biases = &mut rest[..self.shape.hidden];
        let (us, them) = self.sums.split_at(self.shape.hidden);
        for (slopes, inputs) in [(us, features.us()), (them, features.them())] {
            add(biases, slopes);
            for &input in inputs {
                add(
                    &mut rows[usize::from(input) * slopes.len()..][..slopes.len()],
                    slopes,
                );
            }
        }
    }
}

/// Adds `row` to `sums`.
fn add(sums: &mut [f32], row: &[f32]) {
    for (sum, value) in sums.iter_mut().zip(row) {
        *sum += value;
    }
}

/// Adds the rows of the active inputs to `sums`. Four rows at a time, which
/// saves most of the trips of the sums to memory and back.
fn add_rows(sums: &mut [f32], rows: &[f32], inputs: &[u16]) {
    let hidden = sums.len();
    let row = |input: u16| &rows[usize::from(input) * hidden..][..hidden];
    let (quads, rest) = inputs.as_chunks::<4>();
    for quad in quads {
        let [a, b, c, d] = quad.map(row);
        let values = a.iter().zip(b).zip(c.iter().zip(d));
        for (sum, ((a, b), (c, d))) in sums.iter_mut().zip(values) {
            *sum += (a + b) + (c + d);
        }
    }
    for &input in rest {
        add(sums, row(input));
    }
}

/// The sum of the neurons' activations times their output weights.
///
/// Floating-point additions may not be reordered by the compiler, so the sum
/// is kept in several lanes, which one vector instruction can add to at once.
fn weigh(sums: &[f32], weights: &[f32]) -> f32 {
    const LANES: usize = 16;
    let term = |sum: f32, weight: f32| {
        let clamped = sum.clamp(0.0, 1.0);
        clamped * clamped * weight
    };
    let (sum_chunks, sum_rest) = sums.as_chunks::<LANES>();
    let (weight_chunks, weight_rest) = weights.as_chunks::<LANES>();
    let mut lanes = [0.0; LANES];
    for (sums, weights) in sum_chunks.iter().zip(weight_chunks) {
        for ((lane, &sum), &weight) in lanes.iter_mut().zip(sums).zip(weights) {
            *lane += term(sum, weight);
        }
    }
    let rest = sum_rest.iter().zip(weight_rest);
    lanes.iter().sum::<f32>() + rest.map(|(&sum, &weight)| term(sum, weight)).sum::<f32>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::pack;
    use fishrod::board::Position;

    /// The loss for one position, worked out straight from the definition of
    /// the network and in double precision, so that tiny changes show.
    fn exact_loss(shape: Shape, weights: &[f64], features: &Features, target: f64) -> f64 {
        let hidden = shape.hidden;
        let bucket = features.bucket();
        let mut output = weights[shape.output_biases().start + bucket];
        for (side, inputs) in [features.us(), features.them()].into_iter().enumerate() {
            for neuron in 0..hidden {
                let mut sum = weights[shape.feature_biases().start + neuron];
                for &input in inputs {
                    sum += weights[usize::from(input) * hidden + neuron];
                }
                let index = shape.output_weights().start + (2 * bucket + side) * hidden + neuron;
                output += sum.clamp(0.0, 1.0).powi(2) * weights[index];
            }
        }
        (1.0 / (1.0 + (-output).exp()) - target).powi(2)
    }

    #[test]
    fn gradients_match_numerical_ones() {
        const TARGET: f32 = 0.9;
        const NUDGE: f64 = 1e-5;
        // A hidden layer of 4 is all remainder loop, 20 also fills a lane.
        for hidden in [4, 20] {
            let shape = Shape { hidden };
            let mut weights = shape.random_weights(&mut Rng::new(7));
            // Larger output weights than at the start of a training.
            for weight in &mut weights[shape.output_weights()] {
                *weight *= 20.0;
            }
            let mut runner = Runner::new(shape);
            for fen in [
                Position::STARTPOS_FEN,
                "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
                "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 b - - 0 1",
            ] {
                let features = Features::of(&pack(&Position::from_fen(fen).unwrap(), 0, 1));
                let mut gradient = vec![0.0; shape.parameters()];
                let output = runner.forward(&weights, &features);
                let (error, slope) = loss(output, TARGET);
                runner.backward(&weights, &features, slope, &mut gradient);

                let mut exact: Vec<f64> = weights.iter().map(|&weight| weight.into()).collect();
                let target = f64::from(TARGET);
                let expected = exact_loss(shape, &exact, &features, target);
                assert!((f64::from(error) - expected).abs() < 1e-6);

                // Every weight, in all four groups.
                let mut largest = [0.0f64; 4];
                for index in 0..weights.len() {
                    let original = exact[index];
                    let mut nudged = |nudge: f64| {
                        exact[index] = original + nudge;
                        exact_loss(shape, &exact, &features, target)
                    };
                    let numerical = (nudged(NUDGE) - nudged(-NUDGE)) / (2.0 * NUDGE);
                    exact[index] = original;
                    let analytic = f64::from(gradient[index]);
                    assert!(
                        (analytic - numerical).abs() < 1e-6 + 1e-3 * numerical.abs(),
                        "weight {index}: {analytic} against {numerical}"
                    );
                    let group = [
                        shape.feature_weights(),
                        shape.feature_biases(),
                        shape.output_weights(),
                        shape.output_biases(),
                    ]
                    .iter()
                    .position(|group| group.contains(&index))
                    .unwrap();
                    largest[group] = largest[group].max(analytic.abs());
                }
                // The comparison means nothing if the gradients vanish.
                assert!(largest.iter().all(|&size| size > 1e-3), "{largest:?}");
            }
        }
    }

    #[test]
    fn the_groups_fill_the_list() {
        let shape = Shape { hidden: 32 };
        assert_eq!(shape.feature_weights(), 0..768 * 32);
        assert_eq!(shape.feature_biases().len(), 32);
        assert_eq!(shape.output_weights().len(), 8 * 64);
        assert_eq!(shape.output_biases().len(), 8);
        assert_eq!(shape.parameters(), (768 + 1 + 16) * 32 + 8);
        assert_eq!(shape.bucket_weights(7).end, shape.output_weights().end);
    }
}

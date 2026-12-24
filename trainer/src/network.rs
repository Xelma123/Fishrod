//! The network as it is trained: its weights in floating point, its output for
//! a position, and how a change of each weight would change that output.
//!
//! Every active input adds its row of weights to the hidden layer, once for
//! each side's view of the board (the accumulators of the engine). Each sum is
//! clamped to 0..1, and the first half of a view's neurons is multiplied with
//! the second half, neuron by neuron: products let the network tell when two
//! things come together, which no weighted sum can. Two small dense layers
//! then turn the products of both views into the output. Their sums are
//! cheap to work out, so every number of pieces gets its own set of them.
//!
//! All weights live in one flat list, group after group, so that the optimizer
//! and the checkpoints need not know what they mean.

use std::ops::Range;

use fishrod::nnue::{FIRST, FIRST_OUT, INPUTS, OUTPUT_BUCKETS, SECOND};

use crate::rng::Rng;
use crate::sample::{Features, sigmoid};

/// Where the weights lie in the flat list, which depends only on the size of
/// the hidden layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Neurons for each of the two perspectives: an even number.
    pub hidden: usize,
}

impl Shape {
    /// The rows of the inputs, one after the other.
    pub fn feature_weights(self) -> Range<usize> {
        0..INPUTS * self.hidden
    }

    /// The biases of the hidden layer.
    pub fn feature_biases(self) -> Range<usize> {
        after(self.feature_weights(), self.hidden)
    }

    /// For each output bucket and each neuron of the first dense layer, the
    /// weights of the products. The side to move's products come first.
    pub fn first_weights(self) -> Range<usize> {
        after(self.feature_biases(), OUTPUT_BUCKETS * self.hidden * FIRST)
    }

    /// The biases of the first dense layer, for each output bucket.
    pub fn first_biases(self) -> Range<usize> {
        after(self.first_weights(), OUTPUT_BUCKETS * FIRST)
    }

    /// For each output bucket and each neuron of the second dense layer, the
    /// weights of what the first one hands on.
    pub fn second_weights(self) -> Range<usize> {
        after(self.first_biases(), OUTPUT_BUCKETS * FIRST_OUT * SECOND)
    }

    /// The biases of the second dense layer, for each output bucket.
    pub fn second_biases(self) -> Range<usize> {
        after(self.second_weights(), OUTPUT_BUCKETS * SECOND)
    }

    /// For each output bucket, the weights of the second dense layer's
    /// neurons.
    pub fn output_weights(self) -> Range<usize> {
        after(self.second_biases(), OUTPUT_BUCKETS * SECOND)
    }

    /// The bias of each output bucket.
    pub fn output_biases(self) -> Range<usize> {
        after(self.output_weights(), OUTPUT_BUCKETS)
    }

    /// All groups of weights and biases, in order.
    pub fn groups(self) -> [Range<usize>; 8] {
        [
            self.feature_weights(),
            self.feature_biases(),
            self.first_weights(),
            self.first_biases(),
            self.second_weights(),
            self.second_biases(),
            self.output_weights(),
            self.output_biases(),
        ]
    }

    /// The number of weights and biases together.
    pub fn parameters(self) -> usize {
        self.output_biases().end
    }

    /// Random weights to start the training from.
    ///
    /// A neuron only learns from positions in which its sum lies between 0 and
    /// 1, so the sums should start out spread over that range. Some 20 inputs
    /// are active in a typical position; with weights of up to 0.1 either way
    /// their sum strays about 0.25 from the bias, and biases a little above
    /// zero keep more than half of the neurons alive in any position. The
    /// dense layers are laid out by the same thinking. The output weights
    /// start small, so that the first predictions are close to even chances.
    pub fn random_weights(self, rng: &mut Rng) -> Vec<f32> {
        // More products add up to a wider spread.
        let first = 3.0 / (self.hidden as f32).sqrt();
        let mut weights = vec![0.0; self.parameters()];
        for (group, low, high) in [
            (self.feature_weights(), -0.1, 0.1),
            (self.feature_biases(), 0.1, 0.4),
            (self.first_weights(), -first, first),
            (self.first_biases(), -0.1, 0.4),
            (self.second_weights(), -0.3, 0.3),
            (self.second_biases(), 0.0, 0.4),
            (self.output_weights(), -0.1, 0.1),
        ] {
            weights[group].fill_with(|| rng.between(low, high));
        }
        weights
    }
}

/// The `length` places after `group`.
fn after(group: Range<usize>, length: usize) -> Range<usize> {
    group.end..group.end + length
}

/// The part of `group` that belongs to the output bucket `bucket`.
pub fn of_bucket(group: Range<usize>, bucket: usize) -> Range<usize> {
    let length = group.len() / OUTPUT_BUCKETS;
    let start = group.start + bucket * length;
    start..start + length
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
    /// The products of the side to move's neurons, then the other's, and the
    /// derivatives by them.
    products: Vec<f32>,
    product_slopes: Vec<f32>,
    /// The sums of the first dense layer, and what it hands on.
    first: [f32; FIRST],
    first_out: [f32; FIRST_OUT],
    /// The sums of the second dense layer, and what it hands on.
    second: [f32; SECOND],
    second_out: [f32; SECOND],
}

fn clamp(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// 1 where `clamp` rises, 0 where it is flat.
fn slope_of_clamp(x: f32) -> f32 {
    f32::from(u8::from(x > 0.0 && x < 1.0))
}

impl Runner {
    /// Creates the working memory for networks of this shape.
    pub fn new(shape: Shape) -> Runner {
        assert!(shape.hidden.is_multiple_of(2), "neurons go in pairs");
        Runner {
            shape,
            sums: vec![0.0; 2 * shape.hidden],
            products: vec![0.0; shape.hidden],
            product_slopes: vec![0.0; shape.hidden],
            first: [0.0; FIRST],
            first_out: [0.0; FIRST_OUT],
            second: [0.0; SECOND],
            second_out: [0.0; SECOND],
        }
    }

    /// The network's output for a position; its logistic function is the
    /// expected result for the side to move.
    pub fn forward(&mut self, weights: &[f32], features: &Features) -> f32 {
        let shape = self.shape;
        let bucket = features.bucket();
        let rows = &weights[shape.feature_weights()];
        let biases = &weights[shape.feature_biases()];
        let views = [features.us(), features.them()];
        let halves = self.sums.chunks_exact_mut(shape.hidden);
        let products = self.products.chunks_exact_mut(shape.hidden / 2);
        for ((sums, products), inputs) in halves.zip(products).zip(views) {
            sums.copy_from_slice(biases);
            add_rows(sums, rows, inputs);
            let (left, right) = sums.split_at(shape.hidden / 2);
            for ((product, &a), &b) in products.iter_mut().zip(left).zip(right) {
                *product = clamp(a) * clamp(b);
            }
        }

        dense(
            &mut self.first,
            &self.products,
            &weights[of_bucket(shape.first_weights(), bucket)],
            &weights[of_bucket(shape.first_biases(), bucket)],
        );
        let (clamped, squared) = self.first_out.split_at_mut(FIRST);
        for ((clamped, squared), &sum) in clamped.iter_mut().zip(squared).zip(&self.first) {
            *clamped = clamp(sum);
            *squared = (sum * sum).min(1.0);
        }
        dense(
            &mut self.second,
            &self.first_out,
            &weights[of_bucket(shape.second_weights(), bucket)],
            &weights[of_bucket(shape.second_biases(), bucket)],
        );
        for (out, &sum) in self.second_out.iter_mut().zip(&self.second) {
            *out = clamp(sum) * clamp(sum);
        }
        let output_weights = &weights[of_bucket(shape.output_weights(), bucket)];
        weights[shape.output_biases().start + bucket] + dot(&self.second_out, output_weights)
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
        let shape = self.shape;
        let bucket = features.bucket();

        // From the output back to the second dense layer. The derivative by a
        // weight is the input that it multiplies; the derivative by a neuron's
        // sum is what the next layer makes of it times the slope of the
        // neuron's activation.
        gradient[shape.output_biases().start + bucket] += slope;
        let output_weights = &weights[of_bucket(shape.output_weights(), bucket)];
        add_scaled(
            &mut gradient[of_bucket(shape.output_weights(), bucket)],
            &self.second_out,
            slope,
        );
        let mut second_slopes = [0.0; SECOND];
        for ((by_sum, &sum), &weight) in second_slopes
            .iter_mut()
            .zip(&self.second)
            .zip(output_weights)
        {
            *by_sum = slope * weight * 2.0 * clamp(sum) * slope_of_clamp(sum);
        }

        // To the first dense layer.
        let mut out_slopes = [0.0; FIRST_OUT];
        dense_backward(
            &second_slopes,
            &self.first_out,
            &weights[of_bucket(shape.second_weights(), bucket)],
            gradient,
            of_bucket(shape.second_weights(), bucket),
            of_bucket(shape.second_biases(), bucket),
            &mut out_slopes,
        );
        let mut first_slopes = [0.0; FIRST];
        let (by_clamped, by_squared) = out_slopes.split_at(FIRST);
        for (((by_sum, &sum), &by_clamped), &by_squared) in first_slopes
            .iter_mut()
            .zip(&self.first)
            .zip(by_clamped)
            .zip(by_squared)
        {
            let slope_of_square = if sum.abs() < 1.0 { 2.0 * sum } else { 0.0 };
            *by_sum = by_clamped * slope_of_clamp(sum) + by_squared * slope_of_square;
        }

        // To the products, and on to the sums of the hidden layer, where the
        // derivatives take the sums' place.
        dense_backward(
            &first_slopes,
            &self.products,
            &weights[of_bucket(shape.first_weights(), bucket)],
            gradient,
            of_bucket(shape.first_weights(), bucket),
            of_bucket(shape.first_biases(), bucket),
            &mut self.product_slopes,
        );
        let halves = self.sums.chunks_exact_mut(shape.hidden);
        let slopes = self.product_slopes.chunks_exact(shape.hidden / 2);
        for (sums, slopes) in halves.zip(slopes) {
            let (left, right) = sums.split_at_mut(shape.hidden / 2);
            for ((a, b), &by_product) in left.iter_mut().zip(right).zip(slopes) {
                let by_a = by_product * clamp(*b) * slope_of_clamp(*a);
                let by_b = by_product * clamp(*a) * slope_of_clamp(*b);
                (*a, *b) = (by_a, by_b);
            }
        }

        // Every active input's row, and the biases, take part in the sums with
        // factor one, so each gets the derivative by the sums.
        let (rows, rest) = gradient.split_at_mut(shape.feature_weights().end);
        let biases = &mut rest[..shape.hidden];
        let (us, them) = self.sums.split_at(shape.hidden);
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

/// The sums of a dense layer: for each neuron its bias plus the inputs, each
/// times its weight in the neuron's row.
fn dense(sums: &mut [f32], inputs: &[f32], weights: &[f32], biases: &[f32]) {
    let rows = weights.chunks_exact(inputs.len());
    for ((sum, row), &bias) in sums.iter_mut().zip(rows).zip(biases) {
        *sum = bias + dot(inputs, row);
    }
}

/// The reverse of `dense`: from the derivatives by its sums, `slopes`, adds up
/// those by its weights and biases in `gradient` and works out those by its
/// inputs.
fn dense_backward(
    slopes: &[f32],
    inputs: &[f32],
    weights: &[f32],
    gradient: &mut [f32],
    weight_range: Range<usize>,
    bias_range: Range<usize>,
    by_input: &mut [f32],
) {
    add(&mut gradient[bias_range], slopes);
    by_input.fill(0.0);
    let totals = gradient[weight_range].chunks_exact_mut(inputs.len());
    let rows = weights.chunks_exact(inputs.len());
    for ((&slope, totals), row) in slopes.iter().zip(totals).zip(rows) {
        // Silent neurons are common.
        if slope != 0.0 {
            add_scaled(totals, inputs, slope);
            add_scaled(by_input, row, slope);
        }
    }
}

/// Adds `row` to `sums`.
fn add(sums: &mut [f32], row: &[f32]) {
    for (sum, value) in sums.iter_mut().zip(row) {
        *sum += value;
    }
}

/// Adds `factor` times `row` to `sums`.
fn add_scaled(sums: &mut [f32], row: &[f32], factor: f32) {
    for (sum, value) in sums.iter_mut().zip(row) {
        *sum += factor * value;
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

/// The sum of the products of two lists' numbers.
///
/// Floating-point additions may not be reordered by the compiler, so the sum
/// is kept in several lanes, which one vector instruction can add to at once.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    const LANES: usize = 16;
    let (a_chunks, a_rest) = a.as_chunks::<LANES>();
    let (b_chunks, b_rest) = b.as_chunks::<LANES>();
    let mut lanes = [0.0; LANES];
    for (a, b) in a_chunks.iter().zip(b_chunks) {
        for ((lane, &a), &b) in lanes.iter_mut().zip(a).zip(b) {
            *lane += a * b;
        }
    }
    let rest = a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum::<f32>();
    lanes.iter().sum::<f32>() + rest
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
        let part = |group: Range<usize>| &weights[of_bucket(group, bucket)];
        let mut products = Vec::new();
        for inputs in [features.us(), features.them()] {
            let sum = |neuron: usize| {
                let rows = inputs
                    .iter()
                    .map(|&input| weights[usize::from(input) * hidden + neuron]);
                (weights[shape.feature_biases().start + neuron] + rows.sum::<f64>()).clamp(0.0, 1.0)
            };
            products.extend((0..hidden / 2).map(|neuron| sum(neuron) * sum(neuron + hidden / 2)));
        }
        let layer = |inputs: &[f64], weights: &[f64], biases: &[f64]| -> Vec<f64> {
            let size = biases.len();
            let sum = |neuron: usize| {
                let row = &weights[neuron * inputs.len()..][..inputs.len()];
                let terms = inputs.iter().zip(row);
                biases[neuron] + terms.map(|(x, weight)| x * weight).sum::<f64>()
            };
            (0..size).map(sum).collect()
        };
        let first = layer(
            &products,
            part(shape.first_weights()),
            part(shape.first_biases()),
        );
        let mut handed_on: Vec<f64> = first.iter().map(|sum| sum.clamp(0.0, 1.0)).collect();
        handed_on.extend(first.iter().map(|sum| (sum * sum).min(1.0)));
        let second = layer(
            &handed_on,
            part(shape.second_weights()),
            part(shape.second_biases()),
        );
        let second: Vec<f64> = second
            .iter()
            .map(|sum| sum.clamp(0.0, 1.0).powi(2))
            .collect();
        let output = layer(
            &second,
            part(shape.output_weights()),
            part(shape.output_biases()),
        )[0];
        (1.0 / (1.0 + (-output).exp()) - target).powi(2)
    }

    #[test]
    fn gradients_match_numerical_ones() {
        const TARGET: f32 = 0.9;
        const NUDGE: f64 = 1e-6;
        for hidden in [4, 20] {
            let shape = Shape { hidden };
            let mut weights = shape.random_weights(&mut Rng::new(7));
            // Larger output weights than at the start of a training.
            for weight in &mut weights[shape.output_weights()] {
                *weight *= 20.0;
            }
            let mut runner = Runner::new(shape);
            // Over several positions, every group should matter.
            let mut largest = [0.0f64; 8];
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
                        (analytic - numerical).abs() < 1e-5 + 1e-3 * numerical.abs(),
                        "weight {index}: {analytic} against {numerical}"
                    );
                    let group = shape
                        .groups()
                        .iter()
                        .position(|group| group.contains(&index))
                        .unwrap();
                    largest[group] = largest[group].max(analytic.abs());
                }
            }
            // The comparison means nothing if the gradients vanish.
            assert!(largest.iter().all(|&size| size > 1e-3), "{largest:?}");
        }
    }

    #[test]
    fn the_groups_fill_the_list() {
        let shape = Shape { hidden: 32 };
        let mut end = 0;
        for group in shape.groups() {
            assert_eq!(group.start, end);
            assert!(!group.is_empty());
            end = group.end;
        }
        assert_eq!(shape.parameters(), end);
        // Rows and biases of layers of 8 and 32 neurons, and of the output.
        let dense = (32 + 1) * 8 + (16 + 1) * 32 + (32 + 1);
        assert_eq!(shape.parameters(), 769 * 32 + 8 * dense);
        let last = of_bucket(shape.first_weights(), OUTPUT_BUCKETS - 1);
        assert_eq!(last.end, shape.first_weights().end);
    }
}

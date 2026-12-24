//! The optimizer: how the weights follow the gradient (AdamW).
//!
//! Plain gradient descent moves every weight in proportion to its gradient, so
//! the weights of rare inputs hardly move at all. Adam keeps two running
//! averages for each weight, of the gradient and of its square, and moves the
//! weight by the first divided by the root of the second: roughly one learning
//! rate per step, whatever the size of the gradient, as long as the gradient
//! keeps pointing the same way (Kingma and Ba, 2014). The "W" stands for
//! weight decay: besides, every weight shrinks a little towards zero in each
//! step, so that only what the positions keep confirming survives (Loshchilov
//! and Hutter, 2017).

use std::ops::Range;

use crate::network::Shape;

/// How much of the running averages each step keeps.
const MOMENTUM_KEPT: f32 = 0.9;
const VARIANCE_KEPT: f32 = 0.999;
/// Keeps the division sane for weights that have not seen a gradient yet.
const EPSILON: f32 = 1e-8;
/// The weights of the hidden layer stay within this range, so that the engine
/// can add up the rows of all pieces in 16 bits.
const MAX_WEIGHT: f32 = 1.98;
/// Those of the first dense layer stay within this one, as the engine needs it.
const MAX_FIRST_WEIGHT: f32 = fishrod::nnue::MAX_FIRST_WEIGHT as f32 / fishrod::nnue::QB as f32;
/// Averages closer to zero than this are set to zero. They no longer matter,
/// and the processor is very slow with numbers that are almost too small for
/// it.
const NEGLIGIBLE: f32 = 1e-30;

/// What one step of the optimizer goes by, apart from the gradient.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    /// The learning rate.
    rate: f32,
    /// The share of a weight that is taken off it, before the learning rate.
    decay: f32,
    /// The running averages start at zero, which makes them too small at
    /// first; these factors make up for it.
    momentum_scale: f32,
    variance_scale: f32,
}

impl Step {
    /// The `count`-th step of a training, starting with 1.
    pub fn new(rate: f32, decay: f32, count: u64) -> Step {
        let count = i32::try_from(count).unwrap_or(i32::MAX);
        let scale = |kept: f32| (1.0 / (1.0 - f64::from(kept).powi(count))) as f32;
        Step {
            rate,
            decay,
            momentum_scale: scale(MOMENTUM_KEPT),
            variance_scale: scale(VARIANCE_KEPT),
        }
    }
}

/// All that the optimizer works on: the weights and, for each of them, the
/// running averages of its gradient and of the gradient's square.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub weights: Vec<f32>,
    pub momentum: Vec<f32>,
    pub variance: Vec<f32>,
}

impl State {
    /// The state before the first step.
    pub fn new(weights: Vec<f32>) -> State {
        State {
            momentum: vec![0.0; weights.len()],
            variance: vec![0.0; weights.len()],
            weights,
        }
    }

    /// Cuts out the part in `range`.
    fn part(&self, range: &Range<usize>) -> State {
        let cut = |values: &[f32]| values[range.clone()].to_vec();
        State {
            weights: cut(&self.weights),
            momentum: cut(&self.momentum),
            variance: cut(&self.variance),
        }
    }
}

/// The share of the weights that one thread looks after.
pub struct Shard {
    pub range: Range<usize>,
    pub state: State,
    /// The gradient of the current step, summed up over all threads.
    gradient: Vec<f32>,
}

impl Shard {
    /// The share of `state` in `range`.
    pub fn new(state: &State, range: Range<usize>) -> Shard {
        Shard {
            state: state.part(&range),
            gradient: vec![0.0; range.len()],
            range,
        }
    }

    /// Moves the weights of this share one step along the sum of `gradients`,
    /// each of which covers all weights. The sum is first multiplied by
    /// `scale`.
    pub fn update<'a>(
        &mut self,
        shape: Shape,
        step: &Step,
        gradients: impl Iterator<Item = &'a [f32]>,
        scale: f32,
    ) {
        self.gradient.fill(0.0);
        for gradient in gradients {
            let part = &gradient[self.range.clone()];
            for (sum, value) in self.gradient.iter_mut().zip(part) {
                *sum += value;
            }
        }
        for sum in &mut self.gradient {
            *sum *= scale;
        }

        // Biases are free: decay is there to keep the network from relying on
        // single inputs, and only the weights must fit the engine's numbers.
        // Those of the last two layers have room enough there.
        let bias = (0.0, f32::INFINITY);
        let within = |limit| (step.decay, limit);
        let free = within(f32::INFINITY);
        let rules = [
            within(MAX_WEIGHT),
            bias,
            within(MAX_FIRST_WEIGHT),
            bias,
            free,
            bias,
            free,
            bias,
        ];
        for (group, (decay, limit)) in shape.groups().into_iter().zip(rules) {
            let start = group.start.max(self.range.start);
            let end = group.end.min(self.range.end);
            if start < end {
                let part = start - self.range.start..end - self.range.start;
                let step = Step { decay, ..*step };
                self.move_weights(part, &step, limit);
            }
        }
    }

    /// Moves the weights in `part`, a range within this share.
    fn move_weights(&mut self, part: Range<usize>, step: &Step, limit: f32) {
        let flush = |x: f32| if x.abs() < NEGLIGIBLE { 0.0 } else { x };
        let weights = self.state.weights[part.clone()].iter_mut();
        let momentum = self.state.momentum[part.clone()].iter_mut();
        let variance = self.state.variance[part.clone()].iter_mut();
        let gradient = &self.gradient[part];
        for (((weight, m), v), &g) in weights.zip(momentum).zip(variance).zip(gradient) {
            *m = flush(MOMENTUM_KEPT * *m + (1.0 - MOMENTUM_KEPT) * g);
            *v = flush(VARIANCE_KEPT * *v + (1.0 - VARIANCE_KEPT) * g * g);
            let direction =
                *m * step.momentum_scale / ((*v * step.variance_scale).sqrt() + EPSILON);
            let moved = *weight - step.rate * (direction + step.decay * *weight);
            *weight = moved.clamp(-limit, limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One optimizer step on a whole network whose gradient is `gradient`
    /// everywhere.
    fn step(state: &mut State, shape: Shape, gradient: f32, step: Step) {
        let mut shard = Shard::new(state, 0..shape.parameters());
        let half = vec![gradient; shape.parameters()];
        shard.update(shape, &step, [&half[..], &half[..]].into_iter(), 0.5);
        *state = shard.state;
    }

    #[test]
    fn a_steady_gradient_moves_weights_by_the_learning_rate() {
        let shape = Shape { hidden: 4 };
        // Tiny gradients count as much as large ones.
        for gradient in [-1e-4, 5.0] {
            let mut state = State::new(vec![0.2; shape.parameters()]);
            for count in 1..=10 {
                step(&mut state, shape, gradient, Step::new(0.01, 0.0, count));
            }
            let expected = 0.2 - 0.1 * gradient.signum();
            for weight in &state.weights {
                assert!((weight - expected).abs() < 1e-4, "{weight}");
            }
        }
    }

    #[test]
    fn weights_decay_and_stay_in_range_but_biases_are_free() {
        let shape = Shape { hidden: 4 };
        let mut state = State::new(vec![0.4; shape.parameters()]);
        step(&mut state, shape, 0.0, Step::new(0.1, 0.5, 1));
        // Weights and biases take turns.
        for (index, group) in shape.groups().into_iter().enumerate() {
            let expected = if index % 2 == 0 { 0.38 } else { 0.4 };
            assert!((state.weights[group.start] - expected).abs() < 1e-6);
        }

        for count in 2..=100 {
            step(&mut state, shape, -1.0, Step::new(0.1, 0.0, count));
        }
        assert_eq!(state.weights[0], MAX_WEIGHT);
        assert_eq!(state.weights[shape.first_weights().start], MAX_FIRST_WEIGHT);
        for group in &shape.groups()[3..] {
            assert!(state.weights[group.start] > 5.0);
        }
        assert!(state.weights[shape.feature_biases().start] > 5.0);
    }
}

//! The threads that do the arithmetic.
//!
//! One step of the training goes in two rounds. In the first, the threads
//! share out the positions of the batch, and each sums up the gradient of
//! those it got in a buffer of its own. In the second, they share out the
//! weights instead: each adds up all buffers for its share and moves those
//! weights. A barrier at the end of each round makes sure that all threads are
//! through before any goes on.
//!
//! The positions are handed out a few at a time to whoever is free, since the
//! cores of a processor are not equally fast. So which thread adds what in
//! which order changes from run to run, and with it the last bits of the sums:
//! the trained networks are equally good but not identical. With a single
//! thread they are.

use std::iter;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, RwLock};
use std::thread;

use crate::network::{Runner, Shape, loss};
use crate::optimizer::{Shard, State, Step};
use crate::sample::{Features, Sample, target};

/// Positions handed out at a time.
const GRAIN: usize = 64;
/// No thread panics while it holds a lock.
const HEALTHY: &str = "no worker has panicked";

/// Some of the positions of a shared list.
#[derive(Clone)]
pub struct Batch {
    pub samples: Arc<Vec<Sample>>,
    pub range: Range<usize>,
}

/// What the threads are to do next.
#[derive(Clone)]
enum Job {
    /// Moves the weights one step along the gradient of the batch.
    Train {
        batch: Batch,
        lambda: f32,
        step: Step,
    },
    /// Only sums up the loss of the batch.
    Measure {
        batch: Batch,
        lambda: f32,
    },
    Quit,
}

/// What one thread found out about its positions of the batch.
struct Findings {
    /// The sum of their losses.
    loss: f64,
    /// The sum of their gradients.
    gradient: Vec<f32>,
}

/// All that the threads share.
struct Shared {
    shape: Shape,
    job: RwLock<Job>,
    /// The first position of the batch that nobody has taken yet.
    next: AtomicUsize,
    /// Where all workers and the thread in charge wait for each other.
    barrier: Barrier,
    weights: RwLock<Vec<f32>>,
    /// One for each thread.
    findings: Vec<RwLock<Findings>>,
    shards: Vec<Mutex<Shard>>,
}

/// The thread in charge's handle to the workers.
pub struct Trainer<'a> {
    shared: &'a Shared,
}

/// Starts `threads` workers on the given state and hands `body` control over
/// them. They stop when it returns.
pub fn with_workers<R>(
    shape: Shape,
    threads: usize,
    state: State,
    body: impl FnOnce(&mut Trainer) -> R,
) -> R {
    let threads = threads.max(1);
    let parameters = shape.parameters();
    let share = |index: usize| parameters * index / threads;
    let shared = Shared {
        shape,
        job: RwLock::new(Job::Quit),
        next: AtomicUsize::new(0),
        barrier: Barrier::new(threads + 1),
        findings: iter::repeat_with(|| {
            RwLock::new(Findings {
                loss: 0.0,
                gradient: vec![0.0; parameters],
            })
        })
        .take(threads)
        .collect(),
        shards: (0..threads)
            .map(|index| Mutex::new(Shard::new(&state, share(index)..share(index + 1))))
            .collect(),
        weights: RwLock::new(state.weights),
    };
    thread::scope(|scope| {
        for index in 0..threads {
            let shared = &shared;
            scope.spawn(move || shared.work(index));
        }
        body(&mut Trainer { shared: &shared })
    })
}

impl Trainer<'_> {
    /// Trains on a batch, which must not be empty. Returns the mean loss before
    /// the step.
    pub fn train(&mut self, batch: Batch, lambda: f32, step: Step) -> f64 {
        let size = batch.range.len();
        self.start(Job::Train {
            batch,
            lambda,
            step,
        });
        // The end of the first round, then of the second.
        self.shared.barrier.wait();
        self.shared.barrier.wait();
        let mut weights = self.shared.weights.write().expect(HEALTHY);
        for shard in &self.shared.shards {
            let shard = shard.lock().expect(HEALTHY);
            weights[shard.range.clone()].copy_from_slice(&shard.state.weights);
        }
        self.total_loss() / size as f64
    }

    /// The mean loss over some positions, or `None` if there are none.
    pub fn measure(&mut self, samples: &Arc<Vec<Sample>>, lambda: f32) -> Option<f64> {
        self.start(Job::Measure {
            batch: Batch {
                samples: Arc::clone(samples),
                range: 0..samples.len(),
            },
            lambda,
        });
        self.shared.barrier.wait();
        (!samples.is_empty()).then(|| self.total_loss() / samples.len() as f64)
    }

    /// A copy of the weights and of the optimizer's averages.
    pub fn state(&self) -> State {
        let mut state = State::new(Vec::new());
        for shard in &self.shared.shards {
            let part = &shard.lock().expect(HEALTHY).state;
            state.weights.extend_from_slice(&part.weights);
            state.momentum.extend_from_slice(&part.momentum);
            state.variance.extend_from_slice(&part.variance);
        }
        state
    }

    /// Sets the workers going.
    fn start(&mut self, job: Job) {
        *self.shared.job.write().expect(HEALTHY) = job;
        self.shared.next.store(0, Ordering::Relaxed);
        self.shared.barrier.wait();
    }

    fn total_loss(&self) -> f64 {
        let losses = self.shared.findings.iter();
        losses.map(|found| found.read().expect(HEALTHY).loss).sum()
    }
}

impl Drop for Trainer<'_> {
    /// Sends the workers home, or their scope would wait for them forever.
    fn drop(&mut self) {
        self.start(Job::Quit);
    }
}

impl Shared {
    /// The life of worker number `index`.
    fn work(&self, index: usize) {
        let mut runner = Runner::new(self.shape);
        loop {
            self.barrier.wait();
            let job = self.job.read().expect(HEALTHY).clone();
            match job {
                Job::Train {
                    batch,
                    lambda,
                    step,
                } => {
                    self.sum_gradients(index, &mut runner, &batch, lambda);
                    self.barrier.wait();
                    self.move_weights(index, &step, batch.range.len());
                }
                Job::Measure { batch, lambda } => {
                    self.sum_losses(index, &mut runner, &batch, lambda);
                }
                Job::Quit => return,
            }
            self.barrier.wait();
        }
    }

    /// The positions of the batch that fall to the calling thread, a few at a
    /// time.
    fn grains<'a>(&'a self, batch: &'a Batch) -> impl Iterator<Item = &'a [Sample]> {
        let samples = &batch.samples[batch.range.clone()];
        iter::from_fn(move || {
            let start = self.next.fetch_add(GRAIN, Ordering::Relaxed);
            let end = samples.len().min(start + GRAIN);
            (start < end).then(|| &samples[start..end])
        })
    }

    /// The first round of a training step.
    fn sum_gradients(&self, index: usize, runner: &mut Runner, batch: &Batch, lambda: f32) {
        let weights = self.weights.read().expect(HEALTHY);
        let mut findings = self.findings[index].write().expect(HEALTHY);
        findings.loss = 0.0;
        findings.gradient.fill(0.0);
        for sample in self.grains(batch).flatten() {
            let features = Features::of(sample);
            let output = runner.forward(&weights, &features);
            let (error, slope) = loss(output, target(sample, lambda));
            runner.backward(&weights, &features, slope, &mut findings.gradient);
            findings.loss += f64::from(error);
        }
    }

    /// The second round: moves this thread's share of the weights.
    fn move_weights(&self, index: usize, step: &Step, batch_size: usize) {
        let findings: Vec<_> = self
            .findings
            .iter()
            .map(|found| found.read().expect(HEALTHY))
            .collect();
        let gradients = findings.iter().map(|found| &found.gradient[..]);
        let mut shard = self.shards[index].lock().expect(HEALTHY);
        shard.update(self.shape, step, gradients, 1.0 / batch_size as f32);
    }

    /// Sums up the loss without learning from it.
    fn sum_losses(&self, index: usize, runner: &mut Runner, batch: &Batch, lambda: f32) {
        let weights = self.weights.read().expect(HEALTHY);
        let mut total = 0.0;
        for sample in self.grains(batch).flatten() {
            let output = runner.forward(&weights, &Features::of(sample));
            total += f64::from(loss(output, target(sample, lambda)).0);
        }
        self.findings[index].write().expect(HEALTHY).loss = total;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;
    use crate::sample::material_samples;

    const SHAPE: Shape = Shape { hidden: 16 };
    const BATCH: usize = 500;
    /// The score alone is the target.
    const LAMBDA: f32 = 0.0;

    /// Trains a small network from scratch for some steps. Returns the loss of
    /// each step and the network.
    fn run(samples: &Arc<Vec<Sample>>, threads: usize, steps: usize) -> (Vec<f64>, State) {
        let state = State::new(SHAPE.random_weights(&mut Rng::new(1)));
        with_workers(SHAPE, threads, state, |trainer| {
            let losses = (0..steps).map(|index| {
                let start = index * BATCH % samples.len();
                let batch = Batch {
                    samples: Arc::clone(samples),
                    range: start..start + BATCH,
                };
                trainer.train(batch, LAMBDA, Step::new(0.01, 0.0, index as u64 + 1))
            });
            (losses.collect(), trainer.state())
        })
    }

    #[test]
    fn material_is_learnt() {
        let mut rng = Rng::new(2);
        let samples = Arc::new(material_samples(100 * BATCH, &mut rng));
        let (losses, state) = run(&samples, 3, 400);
        // Positions that the network has not seen.
        let others = Arc::new(material_samples(10_000, &mut rng));
        let loss = with_workers(SHAPE, 2, state, |trainer| trainer.measure(&others, LAMBDA));
        let loss = loss.unwrap();
        assert!(losses[0] > 0.05, "{}", losses[0]);
        assert!(loss < 0.05 * losses[0], "{} fell to {loss}", losses[0]);
    }

    #[test]
    fn the_number_of_threads_changes_only_the_rounding() {
        let samples = Arc::new(material_samples(5 * BATCH, &mut Rng::new(3)));
        let (losses, state) = run(&samples, 1, 20);
        // One thread does the same sums in the same order every time.
        let again = run(&samples, 1, 20);
        assert_eq!(again.0, losses);
        assert_eq!(again.1, state);
        for threads in [2, 5] {
            let (other_losses, other) = run(&samples, threads, 20);
            for (a, b) in losses.iter().zip(&other_losses) {
                assert!((a - b).abs() < 1e-4 * a, "{a} against {b}");
            }
            for (a, b) in state.weights.iter().zip(&other.weights) {
                assert!((a - b).abs() < 1e-3, "{a} against {b}");
            }
        }
    }

    #[test]
    fn measuring_agrees_with_training_and_changes_nothing() {
        let samples = Arc::new(material_samples(BATCH, &mut Rng::new(4)));
        let state = State::new(SHAPE.random_weights(&mut Rng::new(5)));
        with_workers(SHAPE, 2, state.clone(), |trainer| {
            let measured = trainer.measure(&samples, 0.5).unwrap();
            assert_eq!(trainer.state(), state);
            assert_eq!(trainer.measure(&Arc::new(Vec::new()), 0.5), None);
            let batch = Batch {
                samples: Arc::clone(&samples),
                range: 0..BATCH,
            };
            let trained = trainer.train(batch, 0.5, Step::new(0.01, 0.0, 1));
            assert!((measured - trained).abs() < 1e-9);
            assert!(trainer.measure(&samples, 0.5).unwrap() < measured);
        });
    }
}

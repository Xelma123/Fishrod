//! The course of a training: passes over the positions, reports and
//! checkpoints.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use crate::checkpoint::Checkpoint;
use crate::loader::{Dataset, Delivery, training_file, validation_file};
use crate::network::Shape;
use crate::optimizer::{State, Step};
use crate::quantised::measure_shifts;
use crate::rng::Rng;
use crate::sample::{Sample, target};
use crate::settings::{Schedule, Settings, parse};
use crate::workers::{Batch, Trainer, with_workers};

/// The validation loss is measured on at most this many positions.
const MAX_VALIDATION: usize = 2_000_000;
/// The effect of rounding is measured on at most this many of them.
const MAX_ROUNDING_CHECK: usize = 50_000;
/// Buffers of positions waiting to be used.
const WAITING_BUFFERS: usize = 2;
/// How often the progress within a pass is reported.
const REPORT_INTERVAL: Duration = Duration::from_secs(10);
/// A numbered copy of the network is kept after every so many passes.
const KEEP_INTERVAL: u64 = 5;

/// Everything that the command line decides, besides the files.
#[derive(Clone, Debug)]
pub struct Options {
    pub settings: Settings,
    pub threads: usize,
    /// Where to begin, if not with random weights.
    start: Option<Checkpoint>,
}

impl Options {
    /// Reads `key=value` words. Settings that are not mentioned come from the
    /// checkpoint if a training is resumed, else they have default values.
    pub fn from_words<'a>(words: impl IntoIterator<Item = &'a str>) -> Result<Options, String> {
        let mut settings = Vec::new();
        let mut threads = thread::available_parallelism().map_or(1, usize::from);
        let (mut resume, mut start_from) = (None, None);
        for word in words {
            let (key, value) = word
                .split_once('=')
                .ok_or_else(|| format!("expected <key>=<value>, not '{word}'"))?;
            match key {
                "threads" => threads = parse(key, value)?,
                "resume" => resume = Some(Checkpoint::load(Path::new(value))?),
                "start_from" => start_from = Some(Checkpoint::load(Path::new(value))?),
                _ => settings.push((key, value)),
            }
        }
        let mut options = Options {
            settings: Settings::default(),
            threads: threads.max(1),
            start: None,
        };
        match (resume, start_from) {
            (Some(_), Some(_)) => {
                return Err("resume and start_from cannot go together".to_string());
            }
            (Some(checkpoint), None) => {
                options.settings = checkpoint.settings.clone();
                options.start = Some(checkpoint);
            }
            // Only the weights are taken over.
            (None, Some(checkpoint)) => {
                options.settings.hidden = checkpoint.settings.hidden;
                options.start = Some(Checkpoint {
                    passes: 0,
                    steps: 0,
                    state: State::new(checkpoint.state.weights),
                    ..checkpoint
                });
            }
            (None, None) => {}
        }
        for (key, value) in settings {
            if !options.settings.set(key, value)? {
                return Err(format!("unknown setting '{key}'"));
            }
        }
        options.settings.check()?;
        if let Some(start) = &options.start {
            if start.settings.hidden != options.settings.hidden {
                return Err(format!(
                    "the checkpoint's hidden layer has {} neurons",
                    start.settings.hidden
                ));
            }
            if start.passes >= options.settings.passes as u64 {
                return Err(format!(
                    "all {} passes are done; give a larger number to go on",
                    start.passes
                ));
            }
        }
        Ok(options)
    }
}

/// Trains a network on the files that `prepare` made for each of `prefixes`,
/// and puts it into `folder`. `report` is given each line to print. After each
/// pass there are a checkpoint (`last.ckpt`) and a network for the engine
/// (`last.nnue`), and now and then a copy of the network with the number of
/// the pass in its name.
pub fn train(
    prefixes: &[PathBuf],
    folder: &Path,
    options: Options,
    mut report: impl FnMut(&str),
) -> Result<(), String> {
    let explain = |err: io::Error| err.to_string();
    let training = prefixes.iter().map(|prefix| training_file(prefix));
    let training = Dataset::open(training).map_err(explain)?;
    let validation = prefixes.iter().map(|prefix| validation_file(prefix));
    let validation = Dataset::open(validation).map_err(explain)?;
    let validation = validation.read_some(MAX_VALIDATION).map_err(explain)?;
    if training.len() == 0 {
        return Err("there are no training positions".to_string());
    }
    fs::create_dir_all(folder).map_err(|err| format!("{}: {err}", folder.display()))?;

    let settings = options.settings;
    let shape = Shape {
        hidden: settings.hidden,
    };
    let (passes, steps, state) = match options.start {
        Some(start) => (start.passes, start.steps, start.state),
        None => {
            let weights = shape.random_weights(&mut Rng::stream(settings.seed, 0));
            (0, 0, State::new(weights))
        }
    };
    let batch = settings.batch.min(training.len());
    let steps_per_pass = (training.len() / batch) as u64;
    let schedule = Schedule::new(&settings, steps_per_pass * settings.passes as u64);

    report(&settings.to_text());
    report(&format!(
        "{} training positions, {} steps per pass, {} threads",
        training.len(),
        steps_per_pass,
        options.threads
    ));
    // The loss at the end is what counts, so validation always uses the last
    // lambda: that way its losses can be compared from pass to pass.
    let last_lambda = settings.last_lambda();
    report(&format!(
        "{} validation positions, on which the best constant prediction has loss {:.6}",
        validation.len(),
        constant_loss(&validation, last_lambda)
    ));

    thread::scope(|scope| {
        let (send, deliveries) = sync_channel(WAITING_BUFFERS);
        let (dataset, seed) = (&training, settings.seed);
        let rest = passes as usize..settings.passes;
        scope.spawn(move || dataset.stream(rest, batch, seed, &send));
        with_workers(shape, options.threads, state, |trainer| {
            Course {
                folder,
                settings,
                schedule,
                batch,
                steps_per_pass,
                passes,
                steps,
                validation: Arc::new(validation),
                deliveries,
            }
            .run(trainer, &mut report)
        })
    })
}

/// The loss of always predicting the same: any network worth its name does
/// better.
fn constant_loss(samples: &[Sample], lambda: f32) -> f64 {
    let targets = || {
        samples
            .iter()
            .map(|sample| f64::from(target(sample, lambda)))
    };
    let count = samples.len().max(1) as f64;
    let mean = targets().sum::<f64>() / count;
    targets().map(|target| (target - mean).powi(2)).sum::<f64>() / count
}

/// A training under way.
struct Course<'a> {
    folder: &'a Path,
    settings: Settings,
    schedule: Schedule,
    batch: usize,
    steps_per_pass: u64,
    /// Passes and optimizer steps completed.
    passes: u64,
    steps: u64,
    validation: Arc<Vec<Sample>>,
    /// The training positions, as they are read.
    deliveries: Receiver<Delivery>,
}

impl Course<'_> {
    /// Goes through the passes that are left.
    fn run(mut self, trainer: &mut Trainer, report: &mut impl FnMut(&str)) -> Result<(), String> {
        let start = Instant::now();
        while self.passes < self.settings.passes as u64 {
            let pass_start = Instant::now();
            let loss = self.pass(trainer, report)?;
            let seconds = pass_start.elapsed().as_secs_f64();
            self.passes += 1;
            let validation = trainer.measure(&self.validation, self.settings.last_lambda());
            let validation = validation.map_or("-".to_string(), |loss| format!("{loss:.6}"));
            let last_step = self.passes * self.steps_per_pass - 1;
            let saved = self.save(trainer.state());
            report(&format!(
                "pass {}/{}  train {loss:.6}  valid {validation}  lr {:.6}  {}  {}",
                self.passes,
                self.settings.passes,
                self.schedule.rate(last_step),
                speed(self.steps_per_pass * self.batch as u64, seconds),
                clock(start.elapsed()),
            ));
            // A file that cannot be written is no reason to stop, as long as
            // the next pass will write it again.
            match saved {
                Err(problem) if self.passes < self.settings.passes as u64 => {
                    report(&format!("warning: could not save the network: {problem}"));
                }
                saved => saved?,
            }
        }
        Ok(())
    }

    /// Trains on every position once. Returns the mean loss.
    fn pass(
        &mut self,
        trainer: &mut Trainer,
        report: &mut impl FnMut(&str),
    ) -> Result<f64, String> {
        let first_step = self.passes * self.steps_per_pass;
        let mut total_loss = 0.0;
        let mut done = 0;
        let mut last_report = Instant::now();
        // The loss and the steps since the last report.
        let (mut recent_loss, mut recent_steps) = (0.0, 0);
        while done < self.steps_per_pass {
            let samples = self
                .deliveries
                .recv()
                .map_err(|_| "the training positions ended early".to_string())?
                .map_err(|err| format!("reading the training positions: {err}"))?;
            for start in (0..samples.len()).step_by(self.batch) {
                let batch = Batch {
                    samples: Arc::clone(&samples),
                    range: start..start + self.batch,
                };
                self.steps += 1;
                let rate = self.schedule.rate(first_step + done);
                let step = Step::new(rate, self.settings.decay, self.steps);
                let loss = trainer.train(batch, self.schedule.lambda(first_step + done), step);
                if !loss.is_finite() {
                    return Err("the training went astray: the loss is not a number".to_string());
                }
                done += 1;
                total_loss += loss;
                recent_loss += loss;
                recent_steps += 1;
                let elapsed = last_report.elapsed();
                if elapsed >= REPORT_INTERVAL {
                    report(&format!(
                        "  pass {} {:.0}%  loss {:.6}  lr {rate:.6}  {}",
                        self.passes + 1,
                        100.0 * done as f64 / self.steps_per_pass as f64,
                        recent_loss / recent_steps as f64,
                        speed(recent_steps * self.batch as u64, elapsed.as_secs_f64()),
                    ));
                    last_report = Instant::now();
                    (recent_loss, recent_steps) = (0.0, 0);
                }
            }
        }
        Ok(total_loss / self.steps_per_pass as f64)
    }

    /// Writes the checkpoint and the network.
    fn save(&self, state: State) -> Result<(), String> {
        let shape = Shape {
            hidden: self.settings.hidden,
        };
        // Spread over all validation positions, as they may come from several
        // files.
        let stride = self.validation.len().div_ceil(MAX_ROUNDING_CHECK).max(1);
        let checked = self.validation.iter().step_by(stride);
        let checkpoint = Checkpoint {
            settings: self.settings.clone(),
            passes: self.passes,
            steps: self.steps,
            shifts: measure_shifts(shape, &state.weights, checked),
            state,
        };
        let network = checkpoint.quantised();
        let mut names = vec!["last.nnue".to_string()];
        let is_last = self.passes == self.settings.passes as u64;
        if is_last || self.passes.is_multiple_of(KEEP_INTERVAL) {
            names.push(format!("pass-{:03}.nnue", self.passes));
        }
        let explain = |name: &str, err: io::Error| format!("{name}: {err}");
        checkpoint
            .save(&self.folder.join("last.ckpt"))
            .map_err(|err| explain("last.ckpt", err))?;
        names.iter().try_for_each(|name| {
            let saved = network.save(&self.folder.join(name));
            saved.map_err(|err| explain(name, err))
        })
    }
}

/// Positions per second, for reports.
fn speed(positions: u64, seconds: f64) -> String {
    let millions = positions as f64 / seconds.max(1e-9) / 1e6;
    format!("{millions:.2} M positions/s")
}

/// A duration as hours, minutes and seconds.
fn clock(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    format!("{hours}:{minutes:02}:{:02}", seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::test_folder;
    use crate::sample::material_samples;

    #[test]
    fn a_resumed_training_ends_the_same() {
        let folder = test_folder("train");
        let mut rng = Rng::new(6);
        // Two sets of files, the way games of two generations would come.
        let prefixes = [folder.join("a"), folder.join("b")];
        for (prefix, count) in prefixes.iter().zip([3_000, 1_100]) {
            for (path, count) in [
                (training_file(prefix), count),
                (validation_file(prefix), count / 10),
            ] {
                let samples = material_samples(count, &mut rng);
                fs::write(path, samples.as_flattened()).unwrap();
            }
        }

        // The checkpoint after the second of four passes is put aside.
        let words = "hidden=8 passes=4 batch=100 lr=0.01 final_lambda=0.8 threads=1";
        let options = Options::from_words(words.split(' ')).unwrap();
        let (whole, middle) = (folder.join("whole"), folder.join("middle.ckpt"));
        let mut lines = Vec::new();
        train(&prefixes, &whole, options, |line| {
            if line.starts_with("pass 2/4") {
                fs::copy(whole.join("last.ckpt"), &middle).unwrap();
            }
            lines.push(line.to_string());
        })
        .unwrap();
        assert!(lines[1].contains("4100 training positions, 41 steps"));
        assert_eq!(
            lines.iter().filter(|line| line.starts_with("pass")).count(),
            4
        );

        // Going on from there leads to the same end, down to the last bit.
        let resume = format!("resume={}", middle.display());
        let options = Options::from_words([resume.as_str(), "threads=1"]).unwrap();
        assert_eq!(options.settings.passes, 4);
        let resumed = folder.join("resumed");
        let mut passes = 0;
        train(&prefixes, &resumed, options, |line| {
            passes += usize::from(line.starts_with("pass"));
        })
        .unwrap();
        assert_eq!(passes, 2);
        for name in ["last.ckpt", "last.nnue", "pass-004.nnue"] {
            let read = |folder: &Path| fs::read(folder.join(name)).unwrap();
            assert_eq!(read(&whole), read(&resumed), "{name}");
        }
        let last = Checkpoint::load(&whole.join("last.ckpt")).unwrap();
        assert_eq!((last.passes, last.steps), (4, 4 * 41));

        // A new training may start from those weights, and from nothing else.
        let start_from = format!("start_from={}", middle.display());
        let options = Options::from_words([start_from.as_str(), "passes=2"]).unwrap();
        assert_eq!(options.settings.hidden, 8);
        assert_eq!(options.settings.lr, Settings::default().lr);
        let start = options.start.unwrap();
        assert_eq!((start.passes, start.steps), (0, 0));
        let weights = Checkpoint::load(&middle).unwrap().state.weights;
        assert_eq!(start.state, State::new(weights));

        // What cannot work is refused.
        for words in [
            vec![resume.as_str(), "hidden=16"],
            vec![resume.as_str(), "passes=2"],
            vec![resume.as_str(), start_from.as_str()],
            vec!["colour=red"],
            vec!["hidden"],
            vec!["resume=nothing.ckpt"],
        ] {
            assert!(Options::from_words(words).is_err());
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn durations_read_like_a_clock() {
        assert_eq!(clock(Duration::from_secs(59)), "0:00:59");
        assert_eq!(clock(Duration::from_secs(3 * 3600 + 7 * 60 + 5)), "3:07:05");
    }
}

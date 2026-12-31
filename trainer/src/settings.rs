//! The settings of a training run, and how the learning rate and the target
//! change in its course.

use std::f64::consts::PI;
use std::str::FromStr;

use fishrod::nnue::HIDDEN;

/// What decides the outcome of a training, besides the positions. Checkpoints
/// carry these along, so that a resumed training goes on as it began.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Neurons in the hidden layer, for each of the two perspectives. The
    /// engine only takes networks of its own size, the default.
    pub hidden: usize,
    /// How many times the training goes through all positions.
    pub passes: usize,
    /// Positions per step of the optimizer.
    pub batch: usize,
    /// The learning rate at the start and at the end.
    pub lr: f32,
    pub final_lr: f32,
    /// How much the game's result counts in the target, against the score, at
    /// the start and at the end. Without a final value it stays the same.
    pub lambda: f32,
    pub final_lambda: Option<f32>,
    /// AdamW's weight decay.
    pub decay: f32,
    /// Decides the first weights and the order of the positions.
    pub seed: u64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            hidden: HIDDEN,
            passes: 12,
            batch: 16_384,
            lr: 0.004,
            final_lr: 0.000_01,
            lambda: 0.15,
            final_lambda: None,
            decay: 0.01,
            seed: 1,
        }
    }
}

impl Settings {
    /// Changes the setting called `key`. `Ok(false)` if there is none.
    pub fn set(&mut self, key: &str, value: &str) -> Result<bool, String> {
        match key {
            "hidden" => self.hidden = parse(key, value)?,
            "passes" => self.passes = parse(key, value)?,
            "batch" => self.batch = parse(key, value)?,
            "lr" => self.lr = parse(key, value)?,
            "final_lr" => self.final_lr = parse(key, value)?,
            "lambda" => self.lambda = parse(key, value)?,
            "final_lambda" => self.final_lambda = Some(parse(key, value)?),
            "decay" => self.decay = parse(key, value)?,
            "seed" => self.seed = parse(key, value)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Makes sure that the settings make sense together.
    pub fn check(&self) -> Result<(), String> {
        let is_share = |value: f32| (0.0..=1.0).contains(&value);
        if self.hidden == 0 || self.passes == 0 || self.batch == 0 {
            return Err("hidden, passes and batch must be at least 1".to_string());
        }
        if !(self.lr > 0.0 && self.final_lr > 0.0 && self.lr.is_finite()) {
            return Err("lr and final_lr must be positive".to_string());
        }
        if !is_share(self.lambda) || !self.final_lambda.is_none_or(is_share) {
            return Err("lambda and final_lambda must be between 0 and 1".to_string());
        }
        if !(self.decay >= 0.0 && self.decay.is_finite()) {
            return Err("decay must not be negative".to_string());
        }
        Ok(())
    }

    /// All settings as `key=value` words, which `set` understands.
    pub fn to_text(&self) -> String {
        let mut text = format!(
            "hidden={} passes={} batch={} lr={} final_lr={} lambda={}",
            self.hidden, self.passes, self.batch, self.lr, self.final_lr, self.lambda
        );
        if let Some(final_lambda) = self.final_lambda {
            text.push_str(&format!(" final_lambda={final_lambda}"));
        }
        text.push_str(&format!(" decay={} seed={}", self.decay, self.seed));
        text
    }

    /// Reads what `to_text` wrote.
    pub fn from_text(text: &str) -> Result<Settings, String> {
        let mut settings = Settings::default();
        for word in text.split_whitespace() {
            let known = match word.split_once('=') {
                Some((key, value)) => settings.set(key, value)?,
                None => false,
            };
            if !known {
                return Err(format!("unknown setting '{word}'"));
            }
        }
        Ok(settings)
    }

    /// The value of lambda that the training ends with.
    pub fn last_lambda(&self) -> f32 {
        self.final_lambda.unwrap_or(self.lambda)
    }
}

/// Reads the value of a setting.
pub fn parse<T: FromStr>(key: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("'{value}' is no valid value for {key}"))
}

/// The learning rate and lambda at every step of a training.
#[derive(Clone, Debug)]
pub struct Schedule {
    settings: Settings,
    /// Steps in the whole training.
    steps: u64,
    /// Steps during which the learning rate climbs from zero.
    warm_up: u64,
}

impl Schedule {
    /// The longest warm-up, in steps.
    const MAX_WARM_UP: u64 = 200;

    /// The schedule for a training of `steps` steps.
    pub fn new(settings: &Settings, steps: u64) -> Schedule {
        Schedule {
            settings: settings.clone(),
            steps,
            warm_up: (steps / 100).min(Schedule::MAX_WARM_UP),
        }
    }

    /// How much of the training lies behind at `step`: 0 at the first step, 1
    /// at the last.
    fn progress(&self, step: u64) -> f64 {
        (step as f64 / (self.steps.max(2) - 1) as f64).min(1.0)
    }

    /// The learning rate at `step`, counted from 0. It falls along half a
    /// cosine wave: large steps find a good region, ever smaller ones settle in
    /// it. The first steps are held back, because the optimizer does not know
    /// the size of the gradients yet.
    pub fn rate(&self, step: u64) -> f32 {
        let first = f64::from(self.settings.lr);
        let last = f64::from(self.settings.final_lr);
        let fall = 0.5 * (1.0 + (PI * self.progress(step)).cos());
        let rate = last + (first - last) * fall;
        let climb = (step + 1) as f64 / (self.warm_up + 1) as f64;
        (rate * climb.min(1.0)) as f32
    }

    /// Lambda at `step`, on a straight line from its first to its last value.
    pub fn lambda(&self, step: u64) -> f32 {
        let (first, last) = (self.settings.lambda, self.settings.last_lambda());
        first + (last - first) * self.progress(step) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let mut settings = Settings::default();
        assert_eq!(
            Settings::from_text(&settings.to_text()),
            Ok(settings.clone())
        );
        settings.lr = 0.1 + 0.2;
        settings.final_lambda = Some(1.0 / 3.0);
        settings.seed = u64::MAX;
        assert_eq!(Settings::from_text(&settings.to_text()), Ok(settings));
    }

    #[test]
    fn bad_settings_are_refused() {
        let mut settings = Settings::default();
        assert_eq!(settings.set("colour", "red"), Ok(false));
        assert!(settings.set("hidden", "many").is_err());
        assert!(settings.check().is_ok());
        settings.set("lambda", "1.5").unwrap();
        assert!(settings.check().is_err());
        assert!(Settings::from_text("hidden").is_err());
    }

    #[test]
    fn the_rate_climbs_and_then_falls() {
        let mut settings = Settings::default();
        settings.set("lambda", "0.3").unwrap();
        settings.set("final_lambda", "0.9").unwrap();
        let schedule = Schedule::new(&settings, 10_001);
        assert_eq!(schedule.warm_up, 100);
        assert!(schedule.rate(0) < 0.02 * settings.lr);
        assert!((schedule.rate(100) - settings.lr).abs() < 0.01 * settings.lr);
        let middle = (settings.lr + settings.final_lr) / 2.0;
        assert!((schedule.rate(5_000) - middle).abs() < 1e-3 * middle);
        assert!((schedule.rate(10_000) - settings.final_lr).abs() < 1e-9);
        for step in 100..10_000 {
            assert!(schedule.rate(step + 1) <= schedule.rate(step));
        }
        assert_eq!(schedule.lambda(0), 0.3);
        assert!((schedule.lambda(5_000) - 0.6).abs() < 1e-6);
        assert!((schedule.lambda(10_000) - 0.9).abs() < 1e-6);
        // A training of a single step works too.
        assert!((Schedule::new(&settings, 1).rate(0) - settings.lr).abs() < 1e-9);
    }
}

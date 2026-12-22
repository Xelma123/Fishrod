//! How long to think: the time for a move follows how the search goes.
//!
//! Under a clock alone, `clock_scale` stretches or shortens the time planned
//! for the move. In games against people (`Limits::max_time`) the time moves
//! between a few steps instead (`Pace`), so that no move takes too long.

use std::time::Duration;

/// A search counts as in trouble from this depth on, when its score falls by
/// this many centipawns from one iteration to the next or is this many
/// centipawns below level.
const TROUBLE_MIN_DEPTH: u32 = 6;
const TROUBLE_DROP: i32 = 30;
const TROUBLE_SCORE: i32 = 100;
/// A change of best move from this depth on unsettles the search; the same
/// best move for this many iterations in a row makes it easy.
const UNSETTLED_MIN_DEPTH: u32 = 8;
const EASY_ITERATIONS: u32 = 6;
/// From this score on, the search never asks for more time.
const COMFORTABLE_SCORE: i32 = 250;

/// What to multiply the soft time limit with after an iteration under a clock.
///
/// `effort` is the share of all nodes that went into the best move. If it is
/// close to one, the other moves were refuted easily and thinking on would
/// hardly change the choice; if it is low, some other move comes close. A best
/// move that has stood for several iterations in a row also needs less time
/// than a new one.
pub(super) fn clock_scale(effort: f64, stable_iterations: u32) -> f64 {
    let stability = [1.2, 1.1, 1.0, 0.95, 0.9][stable_iterations.min(4) as usize];
    (1.55 - effort) * 1.4 * stability
}

/// How a search with adaptive time (`Limits::max_time`) is going, from the
/// least time needed to the most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Pace {
    /// The best move has stood for several iterations: no need to wait.
    Easy,
    Normal,
    /// The best move has just changed: the search may want a deeper look.
    Unsettled,
    /// The score has fallen, or the position is clearly worse.
    Trouble,
}

impl Pace {
    /// The pace after a completed iteration at `depth` that scored `score`
    /// after the previous iteration's `previous`, with the best move the same
    /// for `stable_iterations` iterations in a row. A search that has once
    /// needed more time keeps it; only a normal search becomes easy.
    pub(super) fn next(
        self,
        previous: i32,
        score: i32,
        depth: u32,
        stable_iterations: u32,
    ) -> Pace {
        // Far ahead, a wobbling score or a change of plan is no reason to
        // take longer: any of the winning moves will do.
        let comfortable = score >= COMFORTABLE_SCORE;
        let now = if !comfortable && is_trouble(previous, score, depth) {
            Pace::Trouble
        } else if !comfortable && depth >= UNSETTLED_MIN_DEPTH && stable_iterations == 0 {
            Pace::Unsettled
        } else if stable_iterations >= EASY_ITERATIONS {
            Pace::Easy
        } else {
            Pace::Normal
        };
        match (self, now) {
            (Pace::Easy | Pace::Normal, Pace::Easy) => Pace::Easy,
            _ => self.max(now),
        }
    }

    /// The soft and hard limits at this pace, from the plain ones and the
    /// most a move may take.
    pub(super) fn limits(
        self,
        soft: Duration,
        hard: Duration,
        max: Duration,
    ) -> (Duration, Duration) {
        let midway = (hard + max) / 2;
        match self {
            Pace::Easy => (soft / 2, hard),
            Pace::Normal => (soft, hard),
            Pace::Unsettled => (hard, midway),
            Pace::Trouble => (midway, max),
        }
    }
}

/// Whether a completed iteration at `depth`, scoring `score` after the
/// previous iteration scored `previous`, shows the search in trouble: its
/// score has just fallen clearly, or the position is clearly worse. Shallow
/// iterations are too unsettled to tell.
fn is_trouble(previous: i32, score: i32, depth: u32) -> bool {
    depth >= TROUBLE_MIN_DEPTH && (score <= previous - TROUBLE_DROP || score <= -TROUBLE_SCORE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_choices_take_less_time() {
        // Less for a move that takes up most of the search...
        assert!(clock_scale(0.9, 2) < 1.0 && clock_scale(0.4, 2) > 1.4);
        // ...and for one that has stood for long.
        assert!(clock_scale(0.6, 0) > clock_scale(0.6, 1));
        assert!(clock_scale(0.6, 3) > clock_scale(0.6, 4));
        assert_eq!(clock_scale(0.6, 4), clock_scale(0.6, 20));
        // The hard limit is six times the soft one, so it is never reached
        // by stretching alone.
        assert!(clock_scale(0.0, 0) < 6.0);
    }

    #[test]
    fn trouble_is_a_falling_score_or_a_worse_position() {
        assert!(is_trouble(20, -15, 8));
        assert!(is_trouble(0, -150, 8));
        // Small swings, rising scores and good positions are no trouble.
        assert!(!is_trouble(20, 0, 8));
        assert!(!is_trouble(-50, 40, 8));
        assert!(!is_trouble(300, 290, 12));
        // Shallow iterations do not count.
        assert!(!is_trouble(0, -500, TROUBLE_MIN_DEPTH - 1));
    }

    #[test]
    fn the_pace_follows_the_search() {
        use Pace::*;
        // A best move standing for six iterations makes an easy move...
        assert_eq!(Normal.next(10, 12, 12, EASY_ITERATIONS), Easy);
        assert_eq!(Normal.next(10, 12, 12, EASY_ITERATIONS - 1), Normal);
        // ...a new best move at depth 8 or more an unsettled one...
        assert_eq!(Easy.next(10, 12, 12, 0), Unsettled);
        assert_eq!(Normal.next(10, 12, UNSETTLED_MIN_DEPTH - 1, 0), Normal);
        // ...and a falling score trouble, which outranks the rest.
        assert_eq!(Unsettled.next(10, -40, 12, 0), Trouble);
        // Far ahead, neither a falling score nor a new best move needs time.
        assert_eq!(Normal.next(700, 600, 12, 0), Normal);
        assert_eq!(Normal.next(700, 650, 12, EASY_ITERATIONS), Easy);
        // Once more time was needed, it stays: no going back to easy.
        assert_eq!(Unsettled.next(10, 12, 14, EASY_ITERATIONS), Unsettled);
        assert_eq!(Trouble.next(10, 12, 14, EASY_ITERATIONS), Trouble);

        let ms = Duration::from_millis;
        let limits = |pace: Pace| pace.limits(ms(3000), ms(4000), ms(8000));
        assert_eq!(limits(Easy), (ms(1500), ms(4000)));
        assert_eq!(limits(Normal), (ms(3000), ms(4000)));
        assert_eq!(limits(Unsettled), (ms(4000), ms(6000)));
        assert_eq!(limits(Trouble), (ms(6000), ms(8000)));
    }
}

//! Playing below full strength (`UCI_LimitStrength`), and picking among
//! nearly equal moves for variety (`Variety`).
//!
//! One Elo setting turns two knobs. From `NODES_FROM_ELO` up, the search
//! looks at fewer positions per move and the best move is played. Below
//! that, the budget stays at its smallest and the move is drawn at random
//! among those that score not much worse than the best, closer ones more
//! likely, so that weak settings make plain mistakes now and then, much as
//! people do.
//!
//! The settings are ratings on the scale of the CCRL 40/4 list, so engine
//! ratings, not human ones. Version 0.1.0 was measured against Stockfish's
//! strength-limited mode, which is calibrated to that list; every later
//! version is measured against the one before at its various settings, since
//! a better evaluation or search is worth more nodes. Settings below 1300
//! were beyond Stockfish's range and are rougher.

use crate::rng::Rng;
use crate::types::Move;

/// Measured strengths of node-limited searches: (Elo, nodes per move), in
/// increasing order. Between two points the budget is interpolated on a log
/// scale, since each doubling of the budget adds about the same strength.
const NODE_BUDGETS: [(u32, u64); 7] = [
    (1420, 100),
    (1545, 300),
    (1715, 600),
    (1900, 1_000),
    (2115, 2_000),
    (2280, 3_500),
    (2425, 6_000),
];

/// The setting from which the node budget alone sets the strength.
const NODES_FROM_ELO: u32 = NODE_BUDGETS[0].0;

/// Below `NODES_FROM_ELO`: how far below the best score a move may fall and
/// still be played, in centipawns, at (Elo, margin) points in increasing
/// order, interpolated linearly in between.
const MARGINS: [(u32, i32); 7] = [
    (500, 255),
    (585, 215),
    (735, 150),
    (910, 100),
    (1245, 50),
    (1380, 25),
    (NODES_FROM_ELO, 0),
];

/// A playing strength between `MIN_ELO` and `MAX_ELO`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Strength {
    elo: u32,
}

impl Strength {
    pub(crate) const MIN_ELO: u32 = 500;
    pub(crate) const MAX_ELO: u32 = 2300;
    /// For measuring what a budget and a margin are worth, `tune` builds also
    /// take settings from `SPELLED_OUT` up, which give both directly: the
    /// margin in the last three digits and the nodes in front of them.
    #[cfg(feature = "tune")]
    const SPELLED_OUT: u32 = 100_000;
    /// The largest setting that is accepted.
    pub(crate) const LARGEST_SETTING: u32 = if cfg!(feature = "tune") {
        u32::MAX
    } else {
        Self::MAX_ELO
    };
    pub(crate) const DEFAULT_ELO: u32 = 1500;

    /// The strength for `elo`, brought into the supported range.
    pub(crate) fn new(elo: u32) -> Strength {
        #[cfg(feature = "tune")]
        if elo >= Self::SPELLED_OUT {
            return Strength { elo };
        }
        Strength {
            elo: elo.clamp(Self::MIN_ELO, Self::MAX_ELO),
        }
    }

    /// How many nodes a move may search.
    pub(crate) fn nodes(self) -> u64 {
        #[cfg(feature = "tune")]
        if self.elo >= Self::SPELLED_OUT {
            return u64::from(self.elo / 1000);
        }
        let Some(i) = NODE_BUDGETS.windows(2).position(|w| self.elo <= w[1].0) else {
            return NODE_BUDGETS[NODE_BUDGETS.len() - 1].1;
        };
        let ((low_elo, low_nodes), (high_elo, high_nodes)) = (NODE_BUDGETS[i], NODE_BUDGETS[i + 1]);
        if self.elo <= low_elo {
            return low_nodes;
        }
        let t = f64::from(self.elo - low_elo) / f64::from(high_elo - low_elo);
        let ratio = high_nodes as f64 / low_nodes as f64;
        (low_nodes as f64 * ratio.powf(t)).round() as u64
    }

    /// How far below the best score a move may fall and still be played, in
    /// centipawns; 0 from `NODES_FROM_ELO` up, where the best move is played.
    pub(crate) fn margin(self) -> i32 {
        #[cfg(feature = "tune")]
        if self.elo >= Self::SPELLED_OUT {
            return (self.elo % 1000) as i32;
        }
        let Some(i) = MARGINS.windows(2).position(|w| self.elo <= w[1].0) else {
            return 0;
        };
        let ((low_elo, low_margin), (high_elo, high_margin)) = (MARGINS[i], MARGINS[i + 1]);
        let t = (self.elo.max(low_elo) - low_elo) as i32;
        let span = (high_elo - low_elo) as i32;
        low_margin + (high_margin - low_margin) * t / span
    }
}

/// Picks a move from the scored root moves. Every move within `margin`
/// centipawns of the best can be picked, with a chance that grows the closer
/// it scores to the best; with a margin of 0, the best move. `None` if there
/// are no moves.
pub(crate) fn choose_near_best(scores: &[(Move, i32)], margin: i32, rng: &mut Rng) -> Option<Move> {
    let best = scores.iter().map(|&(_, score)| score).max()?;
    let candidates: Vec<(Move, u64)> = scores
        .iter()
        .filter(|&&(_, score)| best - score <= margin)
        .map(|&(mv, score)| (mv, (margin - (best - score) + 1) as u64))
        .collect();
    let total: u64 = candidates.iter().map(|&(_, weight)| weight).sum();
    let mut ticket = rng.next_u64() % total;
    for &(mv, weight) in &candidates {
        if ticket < weight {
            return Some(mv);
        }
        ticket -= weight;
    }
    candidates.last().map(|&(mv, _)| mv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{MoveKind, Square};

    #[test]
    fn the_budget_follows_the_measurements() {
        let nodes = |elo| Strength::new(elo).nodes();
        // At the measured points, the measured budgets.
        for (elo, budget) in NODE_BUDGETS {
            if elo <= Strength::MAX_ELO {
                assert_eq!(nodes(elo), budget);
            }
        }
        // Halfway between two points, the geometric mean.
        assert_eq!(nodes(1630), 424);
        // The weakest settings keep the smallest budget; the strongest stays
        // below the last point.
        assert_eq!(nodes(Strength::MIN_ELO), 100);
        assert!((3_500..6_000).contains(&nodes(2300)));
        // More Elo never means fewer nodes.
        let budgets: Vec<u64> = (Strength::MIN_ELO..=2300).map(nodes).collect();
        assert!(budgets.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn only_weak_settings_draw_their_moves() {
        let margin = |elo| Strength::new(elo).margin();
        assert_eq!(MARGINS[0].0, Strength::MIN_ELO);
        for (elo, points) in MARGINS {
            assert_eq!(margin(elo), points);
        }
        // In between, in proportion.
        assert_eq!(margin(1077), 76);
        assert_eq!(margin(2300), 0);
        let margins: Vec<i32> = (Strength::MIN_ELO..=2300).map(margin).collect();
        assert!(margins.windows(2).all(|w| w[0] >= w[1]));
        // Out-of-range values are brought into the range.
        assert_eq!(Strength::new(0), Strength::new(Strength::MIN_ELO));
        assert_eq!(Strength::new(9999), Strength::new(Strength::MAX_ELO));
    }

    #[test]
    fn choices_stay_within_the_margin() {
        let mv = |to| Move::new(Square::E2, to, MoveKind::Normal);
        let (good, close, blunder) = (mv(Square::E3), mv(Square::E4), mv(Square::D3));
        let scores = [(good, 100), (close, 20), (blunder, -500)];
        let mut rng = Rng::new(3);

        // A margin of 0 always plays the best move.
        for _ in 0..100 {
            assert_eq!(choose_near_best(&scores, 0, &mut rng), Some(good));
        }

        // The weakest setting varies between the two close moves, but never
        // throws away 600 centipawns.
        let weakest = Strength::new(Strength::MIN_ELO).margin();
        let picks: Vec<Move> = (0..1000)
            .map(|_| choose_near_best(&scores, weakest, &mut rng).unwrap())
            .collect();
        assert!(picks.contains(&good) && picks.contains(&close));
        assert!(!picks.contains(&blunder));
        // Closer moves are more likely: the best one is picked more often.
        let count = |mv| picks.iter().filter(|&&pick| pick == mv).count();
        assert!(count(good) > count(close));

        assert_eq!(choose_near_best(&[], weakest, &mut rng), None);
    }
}

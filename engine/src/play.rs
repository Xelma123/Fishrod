//! Playing against people: how long a move may take, and which of the
//! searched moves to play. Shared by the UCI front end and the web version,
//! so that the engine behaves the same in both.
//!
//! Against people the engine keeps a brisk pace (`Think Time`): a move
//! normally takes a few seconds, easy ones less and difficult ones up to
//! twice as long (see `search::Limits::max_time`). Early in the game it
//! draws its move from those nearly as good as the best (`Variety`), so that
//! games do not all open alike. At reduced strength it searches fewer nodes,
//! and at the weakest settings it draws from a wider choice.

use std::time::Duration;

use crate::board::Position;
use crate::rng::Rng;
use crate::search::strength::{Strength, choose_near_best};
use crate::search::{Limits, Outcome};
use crate::types::Move;

/// `Variety` applies up to this move number.
pub const VARIETY_MOVES: u16 = 10;
/// How many of the best moves it chooses from. More would hardly ever be as
/// good, and each takes time to find.
const VARIETY_LINES: usize = 3;
/// Finding that many takes about two and a half times the nodes that finding
/// the best one takes, at any depth from 3 to 12. A level of reduced strength
/// gets them on top, or it would play its openings below its level.
const VARIETY_NODES: (u64, u64) = (5, 2);

/// Shortens a clock's `limits` to `think` and lets the time adapt
/// (`Limits::max_time`): a move normally takes at most `think`, easy ones
/// less, and unsettled or difficult ones up to twice as long. The clock's
/// own limits still apply when they are shorter. No new iteration starts
/// after three quarters of `think`, since it would rarely finish in time.
pub fn with_think_time(limits: Limits, think: Duration) -> Limits {
    let (Some(soft), Some(hard)) = (limits.soft_time, limits.hard_time) else {
        return limits;
    };
    let capped_hard = hard.min(think);
    let max = hard.min(think * 2);
    Limits {
        soft_time: Some(soft.min(think * 3 / 4)),
        hard_time: Some(capped_hard),
        max_time: (max > capped_hard).then_some(max),
        ..limits
    }
}

/// The limits for a move that may take about `think`, without a clock: as
/// under a clock long enough never to be the shorter limit.
pub fn think_limits(think: Duration) -> Limits {
    let unlimited = Limits {
        soft_time: Some(Duration::MAX),
        hard_time: Some(Duration::MAX),
        ..Limits::default()
    };
    with_think_time(unlimited, think)
}

/// How the engine picks its moves.
#[derive(Clone, Copy, Debug, Default)]
pub struct Style {
    /// The playing strength in Elo (`UCI_LimitStrength` with `UCI_Elo`), or
    /// `None` for full strength.
    pub elo: Option<u32>,
    /// `Variety`, in centipawns; 0 turns it off.
    pub variety: u32,
}

/// A search fitted to a style, and how to pick its move.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// The limits to search with.
    pub limits: Limits,
    /// How far below the best a played move may score, if the move is drawn
    /// among several; `None` to play the best.
    margin: Option<i32>,
}

impl Style {
    /// Fits `limits` for a search of `pos` to the style. In an `analysis` (`go
    /// infinite`) no move is drawn: only the best one is of interest.
    ///
    /// At reduced strength the search looks at fewer nodes, and at the
    /// weakest settings the move is drawn from all those within the strength's
    /// margin. Otherwise, up to move `VARIETY_MOVES`, it is drawn from the
    /// best few within `variety`. When a move is drawn the time is not
    /// stretched: the best move changes often among nearly equal ones, which
    /// is no reason to think longer.
    pub fn plan(&self, pos: &Position, mut limits: Limits, analysis: bool) -> Plan {
        let strength = self.elo.map(Strength::new);
        if let Some(strength) = strength {
            let nodes = limits
                .nodes
                .map_or(strength.nodes(), |n| n.min(strength.nodes()));
            limits.nodes = Some(nodes);
        }
        let mut margin = None;
        if analysis {
            // As it is.
        } else if let Some(wide) = strength.map(Strength::margin).filter(|&m| m > 0) {
            margin = Some(wide);
            limits.exact_root_scores = true;
        } else if self.variety > 0 && pos.fullmove_number() <= VARIETY_MOVES {
            margin = Some(self.variety as i32);
            limits.lines = limits.lines.max(VARIETY_LINES);
            if strength.is_some() {
                let (times, over) = VARIETY_NODES;
                limits.nodes = limits.nodes.map(|nodes| nodes * times / over);
            }
        }
        if margin.is_some() {
            limits.max_time = None;
        }
        Plan { limits, margin }
    }
}

impl Plan {
    /// Whether the move will be drawn among several.
    pub fn draws_move(&self) -> bool {
        self.margin.is_some()
    }

    /// The move to play after the search: the best one, or one drawn near
    /// it using `seed`, which should differ from game to game.
    pub fn pick(&self, outcome: &Outcome, seed: u64) -> Option<Move> {
        match self.margin {
            Some(margin) => {
                let mut rng = Rng::new(seed);
                choose_near_best(&outcome.root_scores, margin, &mut rng).or(outcome.best_move)
            }
            None => outcome.best_move,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn think_limits_are_those_of_a_long_clock() {
        let ms = Duration::from_millis;
        let limits = think_limits(ms(4000));
        assert_eq!(
            (limits.soft_time, limits.hard_time, limits.max_time),
            (Some(ms(3000)), Some(ms(4000)), Some(ms(8000)))
        );
    }

    #[test]
    fn variety_and_strength_draw_the_move() {
        let start = Position::startpos();
        let later = Position::from_fen("4k3/8/8/8/8/8/8/4K2R w K - 0 11").unwrap();
        let clock = think_limits(Duration::from_millis(4000));
        let varied = Style {
            elo: None,
            variety: 10,
        };

        // Early in the game, the move is drawn from the best few, and the time
        // is not stretched.
        let plan = varied.plan(&start, clock, false);
        assert!(plan.draws_move() && !plan.limits.exact_root_scores);
        assert_eq!((plan.limits.lines, plan.limits.max_time), (3, None));
        // More of them if an analysis has asked for more anyway.
        let many = Limits { lines: 5, ..clock };
        assert_eq!(varied.plan(&start, many, false).limits.lines, 5);
        // Not later on, nor in an analysis, nor with variety off.
        assert!(!varied.plan(&later, clock, false).draws_move());
        assert!(!varied.plan(&start, clock, true).draws_move());
        assert!(!Style::default().plan(&start, clock, false).draws_move());
        assert_eq!(
            Style::default().plan(&start, clock, false).limits.max_time,
            clock.max_time
        );

        // Reduced strength limits the nodes. The weakest settings draw from
        // all moves at any point, but not in an analysis; stronger ones play
        // their best move, with the opening varied as at full strength.
        let weak = Style {
            elo: Some(800),
            variety: 0,
        };
        let plan = weak.plan(&later, clock, false);
        assert!(plan.draws_move() && plan.limits.exact_root_scores);
        assert_eq!((plan.limits.nodes, plan.limits.depth), (Some(100), None));
        let plan = weak.plan(&later, clock, true);
        assert!(!plan.draws_move() && !plan.limits.exact_root_scores);
        assert_eq!(plan.limits.nodes, Some(100));
        let club = Style {
            elo: Some(2000),
            variety: 10,
        };
        let plan = club.plan(&later, clock, false);
        assert!(!plan.draws_move());
        let budget = Strength::new(2000).nodes();
        assert_eq!(plan.limits.nodes, Some(budget));
        // The other lines come on top of the level's nodes.
        let plan = club.plan(&start, clock, false);
        assert!(plan.draws_move());
        assert_eq!(plan.limits.nodes, Some(budget * 5 / 2));
    }
}

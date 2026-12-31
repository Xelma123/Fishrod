//! What the search learns about moves as it goes.
//!
//! A move that refuted the opponent's move in one position often does so in
//! the positions next to it in the tree too. The search therefore remembers
//! which moves caused cutoffs, to try them early elsewhere:
//!
//! - the killer moves are the last two quiet moves that cut off at each ply;
//! - the quiet history scores every quiet move by its squares;
//! - the continuation history scores it by its piece and destination
//!   together with a move played shortly before: a good answer to a certain
//!   move, or a good follow-up to one of our own, tends to stay good.
//!
//! A score rises whenever the move causes a cutoff and falls whenever it is
//! tried in vain before another move does. The scores are kept for the whole
//! game, since the next search looks at much the same positions, but they fade
//! from one search to the next.

use crate::board::Position;
use crate::types::{Bitboard, Color, Move, Piece, Square};

/// Every score stays within `-MAX_HISTORY..=MAX_HISTORY`.
pub(super) const MAX_HISTORY: i32 = 16_384;

/// The killer moves of one ply, most recent first. `Move::NULL` marks an
/// empty slot: it never matches a legal move.
pub(super) type Killers = [Move; 2];

/// No killer moves, for a fresh ply and for quiescence.
pub(super) const NO_KILLERS: Killers = [Move::NULL; 2];

/// Records `mv` as the newest killer move.
pub(super) fn add_killer(killers: &mut Killers, mv: Move) {
    if killers[0] != mv {
        killers[1] = killers[0];
        killers[0] = mv;
    }
}

/// The history bonus for a cutoff at `depth`: deeper cutoffs say more, up to
/// a limit.
pub(super) fn history_bonus(depth: i32, scale: i32, limit: i32) -> i32 {
    (scale * depth * depth).min(limit)
}

/// Adds `bonus` (negative for a penalty) to `score`. The step shrinks as the
/// score nears its bound, so scores never leave it and recent results weigh
/// more than old ones.
fn learn(score: &mut i16, bonus: i32) {
    let old = i32::from(*score);
    let bonus = bonus.clamp(-MAX_HISTORY, MAX_HISTORY);
    *score = (old + bonus - old * bonus.abs() / MAX_HISTORY) as i16;
}

/// A move as the continuation history sees it: a piece arriving on a square.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Arrival {
    piece: Piece,
    to: Square,
}

impl Arrival {
    /// What `mv`, played in `pos`, looks like.
    pub(super) fn of(pos: &Position, mv: Move) -> Option<Arrival> {
        let piece = pos.piece_on(mv.from())?;
        Some(Arrival { piece, to: mv.to() })
    }

    pub(super) fn to(self) -> Square {
        self.to
    }

    fn index(self) -> usize {
        self.piece.index() * 64 + self.to.index()
    }
}

/// What a quiet move's history depends on besides the move itself.
#[derive(Clone, Copy)]
pub(super) struct Context {
    /// The last moves before the position, newest first: the opponent's and
    /// then our own. `None` where there was none, or a null move.
    pub(super) before: [Option<Arrival>; 2],
    /// The squares the opponent attacks. A move that takes a piece out of
    /// danger is a different matter from one that puts it there.
    pub(super) threats: Bitboard,
}

impl Context {
    /// Nothing known.
    pub(super) const NONE: Context = Context {
        before: [None; 2],
        threats: Bitboard::EMPTY,
    };

    /// 0 to 3, by whether a move's origin and destination are attacked.
    fn danger(&self, mv: Move) -> usize {
        usize::from(self.threats.contains(mv.from()))
            | usize::from(self.threats.contains(mv.to())) << 1
    }
}

/// The scores of the moves that follow one given move, by piece and
/// destination.
type FollowUps = [[i16; 64]; 12];

/// The follow-ups of no move at all.
static NO_FOLLOW_UPS: FollowUps = [[0; 64]; 12];

/// The part of the history that the quiet moves of one position look up.
pub(super) struct QuietScores<'a> {
    by_danger: &'a [[[i16; 64]; 64]; 4],
    follow_ups: [&'a FollowUps; 2],
    context: &'a Context,
}

impl QuietScores<'_> {
    /// The score of the quiet move `mv` in `pos`: the sum of what is known
    /// about it.
    #[inline(always)]
    pub(super) fn score(&self, pos: &Position, mv: Move) -> i32 {
        let (from, to) = (mv.from().index(), mv.to().index());
        let mut score = i32::from(self.by_danger[self.context.danger(mv)][from][to]);
        if let Some(piece) = pos.piece_on(mv.from()) {
            for follow_ups in self.follow_ups {
                score += i32::from(follow_ups[piece.index()][to]);
            }
        }
        score
    }
}

/// The history scores of all moves.
pub(super) struct History {
    /// By side to move, danger (see `Context`), origin and destination.
    quiets: Box<[[[[i16; 64]; 64]; 4]; 2]>,
    /// By the index of the earlier move's `Arrival`.
    continuations: Box<[FollowUps]>,
}

impl History {
    pub(super) fn new() -> History {
        History {
            quiets: Box::new([[[[0; 64]; 64]; 4]; 2]),
            continuations: vec![[[0; 64]; 12]; 12 * 64].into_boxed_slice(),
        }
    }

    /// Forgets everything, as for a new game.
    pub(super) fn clear(&mut self) {
        self.quiets
            .as_flattened_mut()
            .as_flattened_mut()
            .fill([0; 64]);
        self.continuations.as_flattened_mut().fill([0; 64]);
    }

    /// Forgets a quarter of everything, before the next search: what it finds
    /// out itself counts for more.
    pub(super) fn fade(&mut self) {
        let quiets = self.quiets.as_flattened_mut().as_flattened_mut();
        let continuations = self.continuations.as_flattened_mut();
        for scores in quiets.iter_mut().chain(continuations) {
            for score in scores {
                *score = *score / 4 * 3;
            }
        }
    }

    /// What is known about the quiet moves of `side` in `context`.
    pub(super) fn quiets_of<'a>(&'a self, side: Color, context: &'a Context) -> QuietScores<'a> {
        QuietScores {
            by_danger: &self.quiets[side.index()],
            follow_ups: context.before.map(|earlier| match earlier {
                Some(earlier) => &self.continuations[earlier.index()],
                None => &NO_FOLLOW_UPS,
            }),
            context,
        }
    }

    /// The score of the quiet move `mv` in `pos`.
    pub(super) fn quiet(&self, pos: &Position, mv: Move, context: &Context) -> i32 {
        self.quiets_of(pos.side_to_move(), context).score(pos, mv)
    }

    /// Adds `bonus` to the scores of the quiet move `mv` of `piece`.
    pub(super) fn update_quiet(&mut self, piece: Piece, mv: Move, context: &Context, bonus: i32) {
        let quiets = &mut self.quiets[piece.color().index()][context.danger(mv)];
        learn(&mut quiets[mv.from().index()][mv.to().index()], bonus);
        for earlier in context.before.iter().flatten() {
            let follow_ups = &mut self.continuations[earlier.index()];
            learn(&mut follow_ups[piece.index()][mv.to().index()], bonus);
        }
    }
}

/// How far the evaluation tends to be off in similar positions.
///
/// When a search shows a position to be better or worse than its evaluation
/// says, the difference is remembered for positions that have something in
/// common with it, and added to their evaluations from then on. What counts
/// as similar: the same pawns, and the same other pieces of one side
/// (Static Evaluation Correction History on the Chess Programming Wiki;
/// first used by the engine Caissa).
pub(super) struct Corrections {
    /// By side to move and key; one table per kind of similarity.
    tables: [Box<[[i16; Corrections::SIZE]; 2]>; Corrections::KINDS],
}

impl Corrections {
    /// Entries per table and side: a power of two.
    const SIZE: usize = 16_384;
    /// Pawns, white's pieces, black's pieces.
    const KINDS: usize = 3;
    /// Stored corrections are in this fraction of a centipawn. They are
    /// bounded like history scores, so to 128 centipawns.
    const GRAIN: i32 = 128;
    /// The largest single step.
    const MAX_STEP: i32 = MAX_HISTORY / 4;

    pub(super) fn new() -> Corrections {
        Corrections {
            tables: std::array::from_fn(|_| Box::new([[0; Corrections::SIZE]; 2])),
        }
    }

    pub(super) fn clear(&mut self) {
        for table in &mut self.tables {
            table.as_flattened_mut().fill(0);
        }
    }

    fn keys(pos: &Position) -> [u64; Corrections::KINDS] {
        [
            pos.pawn_key(),
            pos.pieces_key(Color::White),
            pos.pieces_key(Color::Black),
        ]
    }

    /// What to add to the evaluation of `pos`, in centipawns.
    pub(super) fn get(&self, pos: &Position) -> i32 {
        let side = pos.side_to_move().index();
        let sum: i32 = self
            .tables
            .iter()
            .zip(Corrections::keys(pos))
            .map(|(table, key)| i32::from(table[side][key as usize % Corrections::SIZE]))
            .sum();
        sum / Corrections::GRAIN
    }

    /// Moves the correction of every table for `pos` by `step`, in fractions
    /// of a centipawn, after a search scored the position that much better
    /// or worse than its corrected evaluation.
    pub(super) fn update(&mut self, pos: &Position, step: i32) {
        let side = pos.side_to_move().index();
        let step = step.clamp(-Corrections::MAX_STEP, Corrections::MAX_STEP);
        for (table, key) in self.tables.iter_mut().zip(Corrections::keys(pos)) {
            learn(&mut table[side][key as usize % Corrections::SIZE], step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notation::parse_move;
    use crate::types::MoveKind;

    fn quiet(from: Square, to: Square) -> Move {
        Move::new(from, to, MoveKind::Normal)
    }

    #[test]
    fn scores_stay_bounded() {
        let mut history = History::new();
        let pos = Position::startpos();
        let mv = quiet(Square::G1, Square::F3);
        let before = Context::NONE;
        for _ in 0..1000 {
            history.update_quiet(Piece::WhiteKnight, mv, &before, history_bonus(20, 16, 2048));
        }
        let high = history.quiet(&pos, mv, &before);
        assert!(
            (MAX_HISTORY * 9 / 10..=MAX_HISTORY).contains(&high),
            "{high}"
        );
        // The other side's score for the same squares is separate.
        let passed = pos.make_null_move();
        assert_eq!(history.quiet(&passed, mv, &before), 0);
        for _ in 0..1000 {
            history.update_quiet(
                Piece::WhiteKnight,
                mv,
                &before,
                -history_bonus(20, 16, 2048),
            );
        }
        let low = history.quiet(&pos, mv, &before);
        assert!(
            (-MAX_HISTORY..=-MAX_HISTORY * 9 / 10).contains(&low),
            "{low}"
        );
        history.fade();
        assert_eq!(history.quiet(&pos, mv, &before), low / 4 * 3);
        history.clear();
        assert_eq!(history.quiet(&pos, mv, &before), 0);
    }

    #[test]
    fn follow_ups_are_learned_separately() {
        let mut history = History::new();
        let start = Position::startpos();
        let e4 = parse_move(&start, "e2e4", false).unwrap();
        let after = start.make_move(e4);
        let reply = parse_move(&after, "e7e5", false).unwrap();
        let after_move = |mv| Context {
            before: [Arrival::of(&start, mv), None],
            ..Context::NONE
        };
        let before = after_move(e4);
        history.update_quiet(Piece::BlackPawn, reply, &before, 1000);
        // Known both by its squares and as an answer to 1.e4.
        assert_eq!(history.quiet(&after, reply, &before), 2000);
        let other = after_move(parse_move(&start, "d2d4", false).unwrap());
        assert_eq!(history.quiet(&after, reply, &other), 1000);
        // Elsewhere, with the pawn's square under attack, it is another matter.
        let attacked = Context {
            threats: Bitboard::from_square(Square::E7),
            ..Context::NONE
        };
        assert_eq!(history.quiet(&after, reply, &attacked), 0);
    }

    #[test]
    fn killers_keep_the_two_latest_distinct_moves() {
        let mut killers = NO_KILLERS;
        let (a, b, c) = (
            quiet(Square::A2, Square::A3),
            quiet(Square::B2, Square::B3),
            quiet(Square::C2, Square::C3),
        );
        add_killer(&mut killers, a);
        add_killer(&mut killers, a);
        assert_eq!(killers, [a, Move::NULL]);
        add_killer(&mut killers, b);
        add_killer(&mut killers, c);
        assert_eq!(killers, [c, b]);
    }

    #[test]
    fn corrections_follow_the_differences() {
        let mut corrections = Corrections::new();
        let pos = Position::startpos();
        assert_eq!(corrections.get(&pos), 0);
        // Searches keep finding the position 60 centipawns better.
        for _ in 0..200 {
            let error = 60 - corrections.get(&pos);
            corrections.update(&pos, 6 * error);
        }
        let learned = corrections.get(&pos);
        assert!((50..=60).contains(&learned), "{learned}");
        // The other side to move has its own entries.
        assert_eq!(corrections.get(&pos.make_null_move()), 0);
        for _ in 0..500 {
            corrections.update(&pos, -100_000);
        }
        assert!(corrections.get(&pos) >= -3 * 128);
        corrections.clear();
        assert_eq!(corrections.get(&pos), 0);
    }
}

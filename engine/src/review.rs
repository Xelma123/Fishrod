//! Why a move was a mistake: what should have been played, what follows the
//! move instead, and the tactic that makes the difference.
//!
//! The search tells how much a move costs. The reason is looked for in the
//! two lines that it gives, the best one and the one after the move: a mate,
//! material, or neither. Lines often stop in the middle of an exchange, so
//! material only counts once every capture that pays has been made.
//!
//! What comes out are plain facts, such as "a knight on c7 attacks the king
//! and a rook"; putting them into words is left to the user interface.

use crate::board::Position;
use crate::game::{Game, Status};
use crate::movegen::{attacks, legal_captures, legal_moves};
use crate::search::{Limits, SearchState, TranspositionTable, mate_in, search, see};
use crate::types::{Bitboard, Color, Move, MoveKind, PieceType, Square};
use std::sync::atomic::AtomicBool;

/// How many moves of a line are worked out, by both sides together.
const LINE: usize = 8;
/// A mate is shown to its end if it takes no more moves than this.
const LONGEST_MATE: usize = 8;
/// How deep exchanges are followed.
const EXCHANGE_DEPTH: u32 = 8;
/// A side with such a score, in centipawns, is winning anyway.
const WINNING: i32 = 400;

/// A line of best play.
#[derive(Clone, Debug, Default)]
pub struct Line {
    /// As the side that begins the line sees it.
    pub score: i32,
    pub depth: u32,
    pub moves: Vec<Move>,
}

/// A piece on a square.
pub type Man = (PieceType, Square);

/// How one side gets the better of the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tactic {
    /// A piece is simply taken: nothing defends it, or not well enough.
    Capture { victim: Man },
    /// One piece attacks several at once.
    Fork { by: Man, targets: Vec<Man> },
    /// A piece has to leave, and the one behind it is taken.
    Skewer { front: PieceType, victim: Man },
    /// The victim cannot leave because its king stands behind it.
    Pin { victim: Man },
    /// A piece moves out of the way of the one that then takes the victim.
    Discovery { by: PieceType, victim: Man },
    /// The same, but the piece behind gives check, and the one that has moved
    /// takes the victim while the king gets out of it.
    DiscoveredCheck { by: PieceType, victim: Man },
    /// What defended the victim is taken first.
    Defender { defender: PieceType, victim: Man },
    /// The victim is attacked and has nowhere to go.
    Trapped { victim: Man },
    /// A pawn gets through to promote.
    Promotion { square: Square },
    /// The king on its first rank, shut in by its own men, is mated along it.
    BackRankMate,
    /// A knight mates a king that its own men surround.
    SmotheredMate,
    /// Anything else, a longer combination or a mate of no special kind.
    Other,
}

/// Why the piece that is simply taken could be taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The move brought it there.
    Moved,
    /// It was attacked already, and the move did nothing about that.
    Ignored,
    /// The move gave up its defence or opened the way to it.
    Uncovered,
}

/// What makes a move a mistake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The opponent mates in so many moves.
    Mated { moves: i32, tactic: Tactic },
    /// There was a mate in so many moves.
    MissesMate { moves: i32, tactic: Tactic },
    /// It costs so many pawns' worth of material, after `plies` moves of the
    /// line that follows.
    Loses {
        pawns: i32,
        plies: usize,
        tactic: Tactic,
        cause: Option<Cause>,
    },
    /// So many pawns' worth of material could have been won, with the first
    /// `plies` moves of the best line.
    Misses {
        pawns: i32,
        plies: usize,
        tactic: Tactic,
    },
    /// It ends the game at once, as a draw.
    Ends(Status),
    /// Nothing that can be counted: the position just got worse. The line that
    /// follows may cost `pawns`, but so does the best one.
    Quiet { pawns: i32 },
}

/// See the module's description.
#[derive(Clone, Debug)]
pub struct Explanation {
    /// The line that should have been played.
    pub best: Line,
    /// The line after the move, beginning with the opponent's answer.
    pub reply: Line,
    pub reason: Reason,
}

/// Explains what was wrong with `played`, a legal move in the position of
/// `game`, looking at `nodes` positions before it and as many after it, and at
/// some more to follow both lines. `tt` and `state` are as for `search`.
pub fn explain(
    game: &Game,
    played: Move,
    nodes: u64,
    tt: &TranspositionTable,
    state: &mut SearchState,
) -> Explanation {
    let best = best_line(game, nodes, tt, state);
    let mut after = game.clone();
    after.play(played);
    let reply = best_line(&after, nodes, tt, state);
    let reason = match after.status() {
        Status::Ongoing => reason(game.position(), played, &best, &reply),
        Status::Checkmate => Reason::Quiet { pawns: 0 },
        ended => Reason::Ends(ended),
    };
    Explanation {
        best,
        reply,
        reason,
    }
}

/// How many pawns' worth of material `mv`, a legal move in `pos`, offers of its
/// own accord: what the opponent can win by taking a piece, less what the move
/// itself has taken. Only the exchange on that piece's square counts, since
/// what else the opponent would lose by it is the point of a sacrifice. A piece
/// that no move could have saved is no offer, nor are pawns. Whether it is any
/// good is for the search to say.
pub fn sacrifice(pos: &Position, mv: Move) -> i32 {
    // The best that the opponent can take after a move, and what it wins.
    let best_capture = |after: &Position| {
        let captures = legal_captures(after);
        let worth = captures
            .iter()
            .map(|&capture| (see(after, capture), capture));
        worth.max_by_key(|&(gain, _)| gain)
    };
    let costs = |mv: Move| {
        let after = pos.make_move(mv);
        let lost = best_capture(&after).map_or(0, |(gain, _)| gain.max(0));
        // What the move itself has won, for the side that makes it.
        let taken = -balance(&after) - balance(pos);
        lost / 100 - taken
    };
    let after = pos.make_move(mv);
    let victim = best_capture(&after).and_then(|(_, capture)| captured(&after, capture));
    let given = costs(mv);
    // A pawn that is taken as soon as it has promoted was still only a pawn.
    let is_promoted = matches!(mv.kind(), MoveKind::Promotion(_));
    let is_piece = victim.is_some_and(|(piece, square)| {
        piece != PieceType::Pawn && !(is_promoted && square == mv.to())
    });
    if given <= 0 || !is_piece {
        return 0;
    }
    let least = legal_moves(pos).iter().map(|&other| costs(other)).min();
    given - least.map_or(0, |least| least.max(0))
}

/// The best line in the position of `game`. The search often knows only its
/// beginning, so it is asked again from there on.
fn best_line(game: &Game, nodes: u64, tt: &TranspositionTable, state: &mut SearchState) -> Line {
    let mut game = game.clone();
    let mut line = Line::default();
    let mut length = LINE;
    while line.moves.len() < length && game.status() == Status::Ongoing {
        let is_first = line.moves.is_empty();
        let limits = Limits {
            nodes: Some(if is_first { nodes } else { nodes / 4 }),
            careful: true,
            ..Limits::default()
        };
        let stop = AtomicBool::new(false);
        let outcome = search(
            game.position(),
            game.history(),
            limits,
            tt,
            state,
            &stop,
            |_| {},
        );
        if is_first {
            line.score = outcome.score;
            line.depth = outcome.depth;
            let mate = mate_in(outcome.score).map_or(0, |moves| moves.unsigned_abs() as usize);
            if mate <= LONGEST_MATE {
                length = length.max(2 * mate);
            }
        }
        for mv in outcome.pv {
            if line.moves.len() == length || game.status() != Status::Ongoing {
                break;
            }
            game.play(mv);
            line.moves.push(mv);
        }
    }
    line
}

/// What was wrong with `played` in `pos`, given the best line there and the
/// one that follows the move.
fn reason(pos: &Position, played: Move, best: &Line, reply: &Line) -> Reason {
    let after = pos.make_move(played);
    let (had, have) = (mate_in(best.score), mate_in(reply.score));
    if let Some(moves) = have.filter(|&moves| moves > 0)
        && had.is_none_or(|moves| moves > 0)
    {
        let tactic = mating_tactic(&after, &reply.moves);
        return Reason::Mated { moves, tactic };
    }
    if let Some(moves) = had.filter(|&moves| moves > 0)
        && have.is_none_or(|moves| moves > 0)
    {
        let tactic = mating_tactic(pos, &best.moves);
        return Reason::MissesMate { moves, tactic };
    }
    // Whoever is winning anyway often gives something back to make it simple,
    // which does not mean that it was not won.
    let won = |pos: &Position, line: &Line| {
        let gain = gain(pos, &line.moves);
        match line.score >= WINNING {
            true => (gain.most, gain.most_plies),
            false => (gain.last, gain.last_plies),
        }
    };
    // Both for the side that made the move, counted from the same position.
    let (could, could_plies) = won(pos, best);
    let (theirs, their_plies) = won(&after, reply);
    let does = -balance(&after) - balance(pos) - theirs;
    if could - does < 1 {
        return Reason::Quiet {
            pawns: (-does).max(0),
        };
    }
    // If the best move just takes the same piece in another way, that is not
    // what has been missed.
    let takes = |mv| captured(pos, mv);
    let takes_same = takes(played).is_some() && takes(played) == takes(best.moves[0]);
    if (does < 0 && -does >= could) || (takes_same && theirs > 0) {
        let tactic = tactic(&after, &reply.moves, theirs);
        let cause = matches!(tactic, Tactic::Capture { .. })
            .then(|| cause(pos, played, reply.moves[0]))
            .flatten();
        Reason::Loses {
            pawns: if takes_same {
                could - does
            } else {
                could.min(0) - does
            },
            plies: their_plies,
            tactic,
            cause,
        }
    } else {
        Reason::Misses {
            pawns: could,
            plies: could_plies,
            tactic: tactic(pos, &best.moves, could),
        }
    }
}

/// Piece values as people count them, pawn to king. Nothing is worth more
/// than the king.
const VALUE: [i32; 6] = [1, 3, 3, 5, 9, 100];

const fn value(piece_type: PieceType) -> i32 {
    VALUE[piece_type.index()]
}

/// How many pawns' worth of pieces the side to move is ahead.
fn balance(pos: &Position) -> i32 {
    let us = pos.side_to_move();
    let count = |color, piece_type| pos.pieces_of(color, piece_type).popcount() as i32;
    PieceType::ALL
        .into_iter()
        .map(|piece_type| (count(us, piece_type) - count(!us, piece_type)) * value(piece_type))
        .sum()
}

/// The balance once both sides have made all captures that pay, and the side
/// in check has got out of it.
fn settled(pos: &Position, mut alpha: i32, beta: i32, depth: u32) -> i32 {
    let in_check = !pos.checkers().is_empty();
    let stand = balance(pos);
    if depth == 0 || (!in_check && stand >= beta) {
        return stand;
    }
    let mut moves = match in_check {
        true => legal_moves(pos),
        false => legal_captures(pos),
    };
    if moves.is_empty() {
        return stand;
    }
    // The biggest gains first, which spares most of the rest.
    moves.sort_by_key(|&mv| {
        let attacker = pos.piece_on(mv.from()).map_or(0, |p| value(p.piece_type()));
        attacker - 100 * captured(pos, mv).map_or(0, |(victim, _)| value(victim))
    });
    let mut best = if in_check { -i32::MAX } else { stand };
    for &mv in &moves {
        alpha = alpha.max(best);
        best = best.max(-settled(&pos.make_move(mv), -beta, -alpha, depth - 1));
        if best >= beta {
            break;
        }
    }
    best
}

/// What a line wins for the side that begins it, in pawns' worth of material.
struct Gain {
    /// At its end, and after how many moves that is certain.
    last: i32,
    last_plies: usize,
    /// The most along the way, and after how many moves.
    most: i32,
    most_plies: usize,
}

fn gain(pos: &Position, line: &[Move]) -> Gain {
    let start = balance(pos);
    let mut pos = *pos;
    let mut gains = Vec::with_capacity(line.len());
    for (i, &mv) in line.iter().enumerate() {
        pos = pos.make_move(mv);
        let settled = settled(&pos, -i32::MAX, i32::MAX, EXCHANGE_DEPTH);
        gains.push(if i % 2 == 0 { -settled } else { settled } - start);
    }
    let last = gains.last().copied().unwrap_or(0);
    let most = gains.iter().copied().max().unwrap_or(0);
    let plies = |least: i32| {
        let reached = gains.iter().position(|&gain| gain >= least);
        reached.map_or(0, |i| i + 1)
    };
    Gain {
        last,
        last_plies: plies(last),
        most,
        most_plies: plies(most),
    }
}

/// The piece that `mv` takes, and where it stands.
fn captured(pos: &Position, mv: Move) -> Option<Man> {
    let square = match mv.kind() {
        MoveKind::Castle => return None,
        MoveKind::EnPassant => Square::from_coords(mv.to().file(), mv.from().rank()),
        _ => mv.to(),
    };
    pos.piece_on(square)
        .map(|piece| (piece.piece_type(), square))
}

/// The squares that the piece on `sq` attacks.
fn attacks_from(pos: &Position, sq: Square) -> Bitboard {
    let occupied = pos.occupied();
    pos.piece_on(sq)
        .map_or(Bitboard::EMPTY, |piece| match piece.piece_type() {
            PieceType::Pawn => attacks::pawn_attacks(piece.color(), sq),
            PieceType::Knight => attacks::knight_attacks(sq),
            PieceType::Bishop => attacks::bishop_attacks(sq, occupied),
            PieceType::Rook => attacks::rook_attacks(sq, occupied),
            PieceType::Queen => attacks::queen_attacks(sq, occupied),
            PieceType::King => attacks::king_attacks(sq),
        })
}

/// What the piece on `sq` attacks and could take at a profit; the king counts
/// as well.
fn targets(pos: &Position, sq: Square) -> Vec<Man> {
    let Some(piece) = pos.piece_on(sq) else {
        return Vec::new();
    };
    let them = !piece.color();
    let theirs = pos.occupied_by(them);
    let without = pos.occupied().without(sq);
    let mut men = Vec::new();
    for target in attacks_from(pos, sq) & theirs {
        let Some(victim) = pos.piece_on(target).map(|victim| victim.piece_type()) else {
            continue;
        };
        let is_loose = (pos.attackers_to(target, without) & theirs).is_empty();
        if is_loose || value(victim) > value(piece.piece_type()) {
            men.push((victim, target));
        }
    }
    men.sort_by_key(|&(victim, _)| -value(victim));
    men
}

/// Whether the piece of `color` on `sq` is all that keeps an attack off its
/// king.
fn is_pinned(pos: &Position, color: Color, sq: Square) -> bool {
    let king = pos.king_square(color);
    let attackers = |occupied| pos.attackers_to(king, occupied) & pos.occupied_by(!color);
    king != sq
        && attackers(pos.occupied()).is_empty()
        && !attackers(pos.occupied().without(sq)).is_empty()
}

/// How the side to move wins the `gain` that `line` brings it.
fn tactic(pos: &Position, line: &[Move], gain: i32) -> Tactic {
    let Some(&first) = line.first() else {
        return Tactic::Other;
    };
    let us = pos.side_to_move();
    let taken = captured(pos, first);
    // Taking the piece explains it if that alone brings most of the gain.
    if let Some(victim) = taken
        && 3 * see(pos, first) >= 2 * 100 * gain
    {
        return Tactic::Capture { victim };
    }
    let promotion = line
        .iter()
        .step_by(2)
        .find(|mv| matches!(mv.kind(), MoveKind::Promotion(_)));
    let other = match promotion {
        Some(mv) => Tactic::Promotion { square: mv.to() },
        None => Tactic::Other,
    };
    let [_, second, third, ..] = *line else {
        return other;
    };
    let after = pos.make_move(first);
    let before = after.make_move(second);
    let Some((piece, square)) = captured(&before, third) else {
        return other;
    };
    let attacked = targets(&after, first.to());
    // A piece that is lost anyway often takes something on its way out, and
    // be it the piece that attacks it.
    let was_attacked = attacked.iter().any(|&(_, at)| at == second.from());
    let has_moved = second.to() == square && (square != first.to() || was_attacked);
    let square = if has_moved { second.from() } else { square };
    let victim = (piece, square);
    let type_on = |pos: &Position, sq| pos.piece_on(sq).map(|piece| piece.piece_type());

    if let Some((defender, at)) = taken
        && attacks_from(pos, at).contains(square)
    {
        return Tactic::Defender { defender, victim };
    }
    let is_attacked = attacked.contains(&victim);
    if third.from() == first.to() || has_moved {
        let behind = after.checkers().without(first.to());
        if let Some(by) = (!behind.is_empty())
            .then(|| type_on(&after, behind.lsb()))
            .flatten()
        {
            return Tactic::DiscoveredCheck { by, victim };
        }
        if let Some(by) = type_on(&after, first.to())
            && is_attacked
            && attacked.len() > 1
        {
            let by = (by, first.to());
            let targets = attacked;
            return Tactic::Fork { by, targets };
        }
        if let Some(front) = type_on(&after, second.from())
            && attacks::between(first.to(), square).contains(second.from())
        {
            return Tactic::Skewer { front, victim };
        }
    }
    if is_pinned(&after, !us, square) {
        return Tactic::Pin { victim };
    }
    if is_attacked {
        return Tactic::Trapped { victim };
    }
    if let Some(by) = type_on(&before, third.from())
        && attacks::between(third.from(), square).contains(first.from())
        && !attacks_from(pos, third.from()).contains(square)
    {
        return Tactic::Discovery { by, victim };
    }
    other
}

/// The kind of mate that `line` ends in.
fn mating_tactic(pos: &Position, line: &[Move]) -> Tactic {
    let end = line.iter().fold(*pos, |pos, &mv| pos.make_move(mv));
    let checkers = end.checkers();
    if checkers.is_empty() || !legal_moves(&end).is_empty() {
        return Tactic::Other;
    }
    let loser = end.side_to_move();
    let king = end.king_square(loser);
    let around = attacks::king_attacks(king);
    let own = around & end.occupied_by(loser);
    let checker = end.piece_on(checkers.lsb()).map(|piece| piece.piece_type());
    match checker {
        Some(PieceType::Knight) if !checkers.more_than_one() && own == around => {
            Tactic::SmotheredMate
        }
        Some(PieceType::Rook | PieceType::Queen)
            if king.rank() == loser.back_rank()
                && checkers.lsb().rank() == king.rank()
                && (own & !Bitboard::rank(king.rank())).more_than_one() =>
        {
            Tactic::BackRankMate
        }
        _ => Tactic::Other,
    }
}

/// Why the opponent can answer `played` with `capture`.
fn cause(pos: &Position, played: Move, capture: Move) -> Option<Cause> {
    let after = pos.make_move(played);
    let (_, square) = captured(&after, capture)?;
    if square == played.to() {
        return Some(Cause::Moved);
    }
    // What if it had been the opponent's turn before?
    let was_possible = pos.checkers().is_empty() && {
        let passed = pos.make_null_move();
        let same = legal_captures(&passed)
            .iter()
            .copied()
            .find(|mv| mv.from() == capture.from() && mv.to() == capture.to());
        same.is_some_and(|mv| gain(&passed, &[mv]).last > 0)
    };
    Some(match was_possible {
        true => Cause::Ignored,
        false => Cause::Uncovered,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notation::parse_san;

    const PAWN: PieceType = PieceType::Pawn;
    const KNIGHT: PieceType = PieceType::Knight;
    const BISHOP: PieceType = PieceType::Bishop;
    const ROOK: PieceType = PieceType::Rook;
    const QUEEN: PieceType = PieceType::Queen;
    const KING: PieceType = PieceType::King;

    fn man(piece: PieceType, square: &str) -> Man {
        (piece, square.parse().unwrap())
    }

    /// The game of the moves in `text`, from the usual position.
    fn game(text: &str) -> Game {
        let mut game = Game::default();
        for word in text.split_whitespace() {
            game.play(parse_san(game.position(), word).unwrap_or_else(|| panic!("{word}")));
        }
        game
    }

    fn line(pos: &Position, text: &str) -> Vec<Move> {
        let mut game = Game::new(*pos);
        for word in text.split_whitespace() {
            game.play(parse_san(game.position(), word).unwrap_or_else(|| panic!("{word}")));
        }
        game.moves().to_vec()
    }

    /// What the side to move in `fen` wins with the line `text`, and how.
    fn win(fen: &str, text: &str) -> (i32, Tactic) {
        let pos = Position::from_fen(fen).unwrap();
        let line = line(&pos, text);
        let pawns = gain(&pos, &line).last;
        (pawns, tactic(&pos, &line, pawns))
    }

    fn explain_move(game: &Game, played: &str) -> Reason {
        let played = parse_san(game.position(), played).unwrap();
        let tt = TranspositionTable::new(4).unwrap();
        let mut state = SearchState::new();
        explain(game, played, 20_000, &tt, &mut state).reason
    }

    #[test]
    fn pieces_that_are_simply_taken() {
        // Defended, but by a pawn that is worth less than the knight.
        let taken = win("4k3/2p5/3n4/4P3/8/8/8/4K3 w - - 0 1", "exd6 cxd6");
        let victim = man(KNIGHT, "d6");
        assert_eq!(taken, (2, Tactic::Capture { victim }));
        // En passant takes the pawn beside the target square.
        let taken = win("4k3/8/8/3Pp3/8/8/8/4K3 w - e6 0 1", "dxe6");
        let victim = man(PAWN, "e5");
        assert_eq!(taken, (1, Tactic::Capture { victim }));
    }

    #[test]
    fn forks() {
        let by = man(KNIGHT, "c7");
        let targets = vec![man(KING, "e8"), man(ROOK, "a8")];
        let forked = win("r3k3/8/8/1N6/8/8/8/4K3 w - - 0 1", "Nc7+ Kd7 Nxa8");
        assert_eq!(forked, (5, Tactic::Fork { by, targets }));
        // By a pawn. One of the knights takes something on its way out.
        let by = man(PAWN, "e5");
        let targets = vec![man(KNIGHT, "d6"), man(KNIGHT, "f6")];
        let text = "e5 Nc4 exf6 Nxb2";
        let forked = win("4k3/8/3n1n2/8/4P3/8/1P6/4K3 w - - 0 1", text);
        assert_eq!(forked, (2, Tactic::Fork { by, targets }));
    }

    #[test]
    fn pieces_behind_others() {
        // The king has to leave, and the queen behind it falls.
        let (front, victim) = (KING, man(QUEEN, "e8"));
        let skewer = win("4q3/8/8/4k3/8/8/8/R5K1 w - - 0 1", "Re1+ Kd6 Rxe8");
        assert_eq!(skewer, (9, Tactic::Skewer { front, victim }));
        // The knight cannot leave: the king is behind it.
        let victim = man(KNIGHT, "e7");
        let text = "Bb4 Kf7 Bxe7";
        let pin = win("4k3/4n3/8/8/8/8/3B4/4R1K1 w - - 0 1", text);
        assert_eq!(pin, (3, Tactic::Pin { victim }));
        // The bishop leaves the queen's file with check, at its own cost.
        let (by, victim) = (QUEEN, man(QUEEN, "d8"));
        let text = "Bh7+ Kxh7 Qxd8";
        let discovery = win("3q2k1/8/8/8/8/3B4/8/3Q2K1 w - - 0 1", text);
        assert_eq!(discovery, (6, Tactic::Discovery { by, victim }));
        // The rook gives check, and the bishop has time for the queen.
        let (by, victim) = (ROOK, man(QUEEN, "a7"));
        let text = "Bc5+ Kf7 Bxa7";
        let check = win("4k3/q7/8/8/8/4B3/8/4R1K1 w - - 0 1", text);
        assert_eq!(check, (9, Tactic::DiscoveredCheck { by, victim }));
    }

    #[test]
    fn pieces_without_defence_or_escape() {
        // The knight held the bishop.
        let (defender, victim) = (KNIGHT, man(BISHOP, "d5"));
        let text = "Bxf6 gxf6 Rxd5";
        let fen = "6k1/5ppp/5n2/3b2B1/8/8/5PPP/3R2K1 w - - 0 1";
        assert_eq!(win(fen, text), (3, Tactic::Defender { defender, victim }));
        // The bishop is shut in and sells itself for a pawn.
        let victim = man(BISHOP, "b3");
        let text = "c4 Bxc4 bxc4";
        let fen = "6k1/8/p2p4/1pp5/8/1B6/P1P5/6K1 b - - 0 1";
        assert_eq!(win(fen, text), (2, Tactic::Trapped { victim }));
        // Nothing stops the pawn.
        let square = "a8".parse().unwrap();
        let promotion = win("8/8/P6k/8/8/8/8/K7 w - - 0 1", "a7 Kg6 a8=Q");
        assert_eq!(promotion, (8, Tactic::Promotion { square }));
    }

    #[test]
    fn mates() {
        let mate = |fen: &str, text: &str| {
            let pos = Position::from_fen(fen).unwrap();
            mating_tactic(&pos, &line(&pos, text))
        };
        let fen = "6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1";
        assert_eq!(mate(fen, "Ra8#"), Tactic::BackRankMate);
        let fen = "6rk/6pp/7N/8/8/8/8/6K1 w - - 0 1";
        assert_eq!(mate(fen, "Nf7#"), Tactic::SmotheredMate);
        let fen = "6k1/8/6K1/8/8/8/8/R7 w - - 0 1";
        assert_eq!(mate(fen, "Ra8#"), Tactic::Other);
        assert_eq!(mate(fen, "Kf6"), Tactic::Other);
    }

    #[test]
    fn losing_a_piece() {
        let loses = |game: &Game, played: &str| match explain_move(game, played) {
            Reason::Loses {
                pawns,
                tactic: Tactic::Capture { victim },
                cause,
                ..
            } => (pawns, victim, cause.unwrap()),
            other => panic!("{played}: {other:?}"),
        };
        // Moved to where a pawn takes it.
        let result = loses(&game("e4 e5 Nf3 Nc6"), "Nd4");
        assert_eq!(result, (3, man(KNIGHT, "d4"), Cause::Moved));
        // Attacked before, and left there. White may get a pawn for it.
        let (pawns, victim, cause) = loses(&game("e4 e5 Nf3 Nc6 Bb5 a6 Ba4 b5"), "O-O");
        assert_eq!((victim, cause), (man(BISHOP, "a4"), Cause::Ignored));
        assert!((2..=3).contains(&pawns), "{pawns}");
        // The knight held the pawn.
        let result = loses(&game("e4 e5 Nf3 Nc6 d3"), "Nb8");
        assert_eq!(result, (1, man(PAWN, "e5"), Cause::Uncovered));
    }

    #[test]
    fn mates_allowed_and_missed() {
        let reason = explain_move(&game("f3 e5"), "g4");
        let tactic = Tactic::Other;
        assert_eq!(reason, Reason::Mated { moves: 1, tactic });
        let reason = explain_move(&game("e4 e5 Bc4 Nc6 Qh5 Nf6"), "Nc3");
        let tactic = Tactic::Other;
        assert_eq!(reason, Reason::MissesMate { moves: 1, tactic });
    }

    #[test]
    fn material_left_lying() {
        // Black has just left the queen where the knight takes it.
        let game = game("e4 e5 Nf3 Nc6 Nc3 Qg5");
        match explain_move(&game, "a3") {
            Reason::Misses { pawns, tactic, .. } => {
                let victim = man(QUEEN, "g5");
                assert_eq!(tactic, Tactic::Capture { victim });
                assert!((8..=9).contains(&pawns), "{pawns}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn taking_with_the_wrong_piece() {
        // The queen is taken back, the pawn would not have been.
        let game = game("e4 e5 Nf3 Nc6 Bb5 a6 Bxc6");
        match explain_move(&game, "Qe7") {
            Reason::Misses {
                pawns: 3, tactic, ..
            } => {
                let victim = man(BISHOP, "c6");
                assert_eq!(tactic, Tactic::Capture { victim });
            }
            other => panic!("{other:?}"),
        }
        let fen = "3qk3/8/2p5/3n4/4P3/8/8/3QK3 w - - 0 1";
        let game = Game::new(Position::from_fen(fen).unwrap());
        match explain_move(&game, "Qxd5") {
            Reason::Loses { tactic, cause, .. } => {
                let victim = man(QUEEN, "d5");
                assert_eq!(tactic, Tactic::Capture { victim });
                assert_eq!(cause, Some(Cause::Moved));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sacrifices() {
        let offer = |game: &Game, text: &str| {
            sacrifice(game.position(), parse_san(game.position(), text).unwrap())
        };
        // Morphy's in the opera: a knight for two pawns, and the queen for
        // nothing but mate. The rook between them is taken back.
        let text = "e4 e5 Nf3 d6 d4 Bg4 dxe5 Bxf3 Qxf3 dxe5 Bc4 Nf6 Qb3 Qe7 Nc3 c6 Bg5 b5";
        assert_eq!(offer(&game(text), "Nxb5"), 1);
        assert_eq!(offer(&game(text), "Be2"), 0);
        let text = format!("{text} Nxb5 cxb5 Bxb5+ Nbd7 O-O-O Rd8");
        assert_eq!(offer(&game(&text), "Rxd7"), 0);
        let text = format!("{text} Rxd7 Rxd7 Rd1 Qe6 Bxd7+ Nxd7");
        assert_eq!(offer(&game(&text), "Qb8+"), 9);
        // Légal's: the queen for a pawn, at least to those who take it.
        let text = "e4 e5 Nf3 d6 Bc4 Bg4 Nc3 g6";
        assert_eq!(offer(&game(text), "Nxe5"), 5);
        // An even trade, a pawn offered, and a piece taken for free are none.
        assert_eq!(offer(&game("e4 e5 Nf3 Nc6 Bb5 a6"), "Bxc6"), 0);
        assert_eq!(offer(&game("e4 e5"), "f4"), 0);
        assert_eq!(offer(&game("e4 e5 Nf3 Nc6 Nd4"), "Nxd4"), 0);
        let fen = "1r5k/P7/8/8/8/8/8/K7 w - - 0 1";
        let pawn = Game::new(Position::from_fen(fen).unwrap());
        assert_eq!(offer(&pawn, "a8=Q"), 0);
        // The bishop is lost whatever white does, so giving it up for a pawn is
        // the best of it and no offer.
        let fen = "6k1/8/p2p4/1p6/2p5/1B6/P1P5/6K1 w - - 0 1";
        let trapped = Game::new(Position::from_fen(fen).unwrap());
        assert_eq!(offer(&trapped, "Bxc4"), 0);
    }

    #[test]
    fn what_the_winning_side_gives_back() {
        // White is a queen up. Castling leaves the bishop to it, and that is
        // the mistake, even if white then gives the queen for a rook.
        let text = "e4 e5 Nf3 Nf6 Nxe5 Nxe4 Qe2 Nf6 Nc6+ Qe7 Nxe7 Bxe7 d4";
        let game = game(text);
        let pos = game.position();
        let castling = parse_san(pos, "O-O").unwrap();
        let after = pos.make_move(castling);
        let reply = Line {
            score: 700,
            depth: 10,
            moves: line(&after, "Qxe7 Nc6 Qxf8+ Kxf8"),
        };
        let best = Line {
            score: -550,
            depth: 10,
            moves: line(pos, "Nc6 Be3 O-O"),
        };
        let victim = man(BISHOP, "e7");
        let expected = Reason::Loses {
            pawns: 3,
            plies: 1,
            tactic: Tactic::Capture { victim },
            cause: Some(Cause::Uncovered),
        };
        assert_eq!(reason(pos, castling, &best, &reply), expected);
    }

    #[test]
    fn neither_material_nor_mate() {
        // Weak, but nothing is lost by it.
        let reason = explain_move(&game("e4 e5"), "Ke2");
        assert_eq!(reason, Reason::Quiet { pawns: 0 });
        // Stalemate with a queen up.
        let fen = "7k/8/6K1/8/8/8/8/5Q2 w - - 0 1";
        let game = Game::new(Position::from_fen(fen).unwrap());
        let reason = explain_move(&game, "Qf7");
        assert_eq!(reason, Reason::Ends(Status::Stalemate));
    }

    #[test]
    fn both_lines_are_worked_out() {
        let game = game("e4 e5 Nf3 Nc6");
        let played = parse_san(game.position(), "Nd4").unwrap();
        let tt = TranspositionTable::new(4).unwrap();
        let mut state = SearchState::new();
        let explained = explain(&game, played, 20_000, &tt, &mut state);
        assert_eq!(explained.best.moves.len(), LINE);
        assert_eq!(explained.reply.moves.len(), LINE);
        assert!(explained.best.score > -explained.reply.score + 200);
        // A mate is followed to its end.
        for fen in [
            "8/8/8/8/8/5k2/7r/5K2 b - - 0 1",
            "8/8/8/8/3k4/8/7r/5K2 b - - 0 1",
        ] {
            let game = Game::new(Position::from_fen(fen).unwrap());
            let line = best_line(&game, 50_000, &tt, &mut state);
            let moves = line.moves.iter();
            let end = moves.fold(*game.position(), |pos, &mv| pos.make_move(mv));
            let is_mate = legal_moves(&end).is_empty() && !end.checkers().is_empty();
            let is_near = mate_in(line.score).is_some_and(|moves| moves <= LONGEST_MATE as i32);
            assert_eq!(is_mate, is_near, "{fen}: {line:?}");
        }
    }
}

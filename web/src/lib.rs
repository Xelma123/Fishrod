//! The Fishrod engine for web pages.
//!
//! Compiled to WebAssembly (`cargo build --release --target wasm32-wasip1
//! -p fishrod-web`) and driven from JavaScript through one text command
//! interface. JavaScript asks for room with `fishrod_command_buffer(length)`,
//! writes a command there (UTF-8), calls `fishrod_run`, which returns the
//! length of the answer, and reads that at the address `fishrod_answer` gives.
//!
//! Many commands end with a game, written as its moves in UCI notation. It
//! starts from the usual position, unless `fen <fen> moves` stands before the
//! moves. Scores are `cp <centipawns>` or `mate <moves>`.
//!
//! - `state <game>`: the position after the moves. Answer, one per line:
//!   `fen <fen>`, `turn w|b`, `check 0|1`, `legal <moves>`, `status <s>` and
//!   `san <moves>`, the moves played in standard algebraic notation. `<s>` is
//!   `ongoing`, `checkmate`, `stalemate`, `fifty` (the fifty-move rule),
//!   `repetition` (threefold) or `material` (neither side can mate).
//! - `play <think ms> <variety cp> <elo, 0 for full strength> <seed> <game>`:
//!   the engine's move in that position, as against people in the UCI
//!   version (see `fishrod::play`). Answer: `bestmove <move> score <score>
//!   depth <d> nodes <n> time <ms>`, with `0000` when there is no legal move.
//!   The score is the engine's own view of its position.
//! - `analyse <lines> <nodes> <ms> <game>`: looks for the best `lines` moves in
//!   that position, at full strength, until so many nodes or milliseconds are
//!   used up; 0 stands for no limit. While it searches, each line found is
//!   written to the standard output as `line <number> depth <d> score <score>
//!   nodes <n> time <ms> pv <moves> san <moves>`: line 1 is the best, and a line
//!   replaces the last one of its number. Answer: the latest of every number,
//!   one below the other; none when there is no legal move. These scores are
//!   white's view: above zero white is better, `mate -3` is black's mate.
//! - `explain <nodes> <move> <game>`: why a move in that position is a mistake
//!   (see `fishrod::review`), worked out with so many nodes for the position
//!   and as many for the one after the move. Answer, one per line:
//!   - `best score <score> depth <d> pv <moves> san <moves>`: the best line,
//!   - `played ...`: the same for the line that begins with the move,
//!   - `reason <r>`, which is `mated <moves>`, `misses-mate <moves>`, `loses
//!     <pawns> <plies>`, `misses <pawns> <plies>` (material, and how much of the
//!     line it takes), `ends <status>` (a draw at once) or `quiet
//!     <pawns>` (none of these; what the best line would cost as well),
//!   - `tactic <t>`, unless the reason is one of the last two: `capture
//!     <victim>`, `fork <by> <targets>`, `skewer <front> <victim>`, `pin
//!     <victim>`, `discovery <by> <victim>`, `discovered-check <by> <victim>`,
//!     `defender <defender> <victim>`, `trapped <victim>`, `promotion <square>`,
//!     `back-rank`, `smothered` or `other`, with pieces as `N` or, on their
//!     squares, `Nf3`,
//!   - `cause <c>` for some captures: `moved`, `ignored` or `uncovered`.
//! - `sacrifice <game>`: how many pawns' worth of material the last move of the
//!   game offers of its own accord (see `fishrod::review::sacrifice`).
//! - `pgn <text>`: the games in the text of a PGN file. Answer, for each game:
//!   `game <result>`, then a `tag <name> <value>` for every tag, `fen <fen>` if
//!   the game has another start than the usual one, `moves <moves>`, `san
//!   <moves>`, and `problem <reason>` if it could not be read to its end.
//! - `newgame`: forgets what earlier searches found. Answer: `ok`.
//! - `bench`: the speed check of `fishrod bench`. Answer: `<n> nodes <n> nps`.
//! - `version`. Answer: the engine's version, such as `0.2.0`.
//!
//! Anything else, or a malformed command, answers `error <reason>`.

#![deny(unsafe_code)]

use std::fmt::Write;
use std::sync::atomic::AtomicBool;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use fishrod::bench;
use fishrod::board::Position;
use fishrod::game::{Game, Status};
use fishrod::movegen::legal_moves;
use fishrod::notation::{parse_move, san};
use fishrod::pgn;
use fishrod::play::{Style, think_limits};
use fishrod::review::{Cause, Line, Man, Reason, Tactic, explain, sacrifice};
use fishrod::search::{Limits, Report, SearchState, TranspositionTable, mate_in, search};
use fishrod::types::{Color, Move, PieceType};

/// What commands and answers pass through: a command until it is run, and its
/// answer from then on.
static BUFFER: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Kept from one move to the next for the whole game, like the UCI version's.
static TABLE: LazyLock<TranspositionTable> =
    LazyLock::new(|| TranspositionTable::new(16).expect("a 16 MiB hash table fits in memory"));
static STATE: LazyLock<Mutex<SearchState>> = LazyLock::new(|| Mutex::new(SearchState::new()));

fn search_state() -> MutexGuard<'static, SearchState> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn buffer() -> MutexGuard<'static, Vec<u8>> {
    BUFFER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Makes room for a command of `length` bytes and returns its address in the
/// module's memory. It stays valid until the command is run.
#[allow(unsafe_code)]
// SAFETY: `no_mangle` only keeps the name so that JavaScript can find the
// function; no other item of the program has this name.
#[unsafe(no_mangle)]
pub extern "C" fn fishrod_command_buffer(length: usize) -> usize {
    let mut buffer = buffer();
    *buffer = vec![0; length];
    buffer.as_ptr() as usize
}

/// Carries out the command in the buffer, replaces it with the answer and
/// returns the answer's length in bytes.
#[allow(unsafe_code)]
// SAFETY: as above: the name is unique.
#[unsafe(no_mangle)]
pub extern "C" fn fishrod_run() -> usize {
    let command = String::from_utf8_lossy(&buffer()).into_owned();
    let answer = run(&command, |line| println!("{line}"));
    let answer = answer.unwrap_or_else(|reason| format!("error {reason}"));
    let mut buffer = buffer();
    *buffer = answer.into_bytes();
    buffer.len()
}

/// The address of the last answer. It stays valid until the next command.
#[allow(unsafe_code)]
// SAFETY: as above: the name is unique.
#[unsafe(no_mangle)]
pub extern "C" fn fishrod_answer() -> usize {
    buffer().as_ptr() as usize
}

/// Carries out one command. `tell` gets what is known before the answer.
fn run(command: &str, tell: impl FnMut(&str)) -> Result<String, String> {
    let command = command.trim();
    let (name, args) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    let mut words = args.split_whitespace();
    let mut number = |name: &str| -> Result<u64, String> {
        words
            .next()
            .and_then(|word| word.parse().ok())
            .ok_or_else(|| format!("'{command}' needs a whole number for {name}"))
    };
    match name {
        "state" => Ok(describe(&read_game(words)?)),
        "play" => {
            let think = number("the think time")?;
            let variety = number("the variety")?;
            let elo = number("the Elo")?;
            let seed = number("the seed")?;
            let game = read_game(words)?;
            Ok(best_move(&game, think, variety, elo, seed))
        }
        "analyse" => {
            let lines = number("the lines")?;
            let nodes = number("the nodes")?;
            let millis = number("the time")?;
            let game = read_game(words)?;
            Ok(analyse(&game, lines, nodes, millis, tell))
        }
        "explain" => {
            let nodes = number("the nodes")?;
            let played = words.next().unwrap_or_default();
            let game = read_game(words)?;
            let played = parse_move(game.position(), played, false)
                .ok_or_else(|| format!("illegal or unknown move '{played}'"))?;
            Ok(describe_mistake(&game, played, nodes))
        }
        "sacrifice" => {
            let game = read_game(words)?;
            let (&last, earlier) = game.moves().split_last().ok_or("no move has been made")?;
            let before = earlier
                .iter()
                .fold(*game.start(), |pos, &mv| pos.make_move(mv));
            Ok(sacrifice(&before, last).to_string())
        }
        "pgn" => Ok(pgn::read(args).iter().map(describe_pgn).collect()),
        "newgame" => {
            TABLE.clear();
            search_state().clear();
            Ok("ok".to_string())
        }
        "bench" => {
            let summary = bench::run(bench::DEFAULT_DEPTH, |_, _, _| {});
            let millis = summary.time.as_millis().max(1);
            let nps = u128::from(summary.nodes) * 1000 / millis;
            Ok(format!("{} nodes {nps} nps", summary.nodes))
        }
        "version" => Ok(fishrod::VERSION.to_string()),
        "" => Err("empty command".to_string()),
        other => Err(format!("unknown command '{other}'")),
    }
}

/// Reads a game: `[fen <fen> moves] <moves>`.
fn read_game<'a>(words: impl Iterator<Item = &'a str>) -> Result<Game, String> {
    let mut words = words.peekable();
    let start = if words.next_if_eq(&"fen").is_some() {
        let fen: Vec<&str> = words.by_ref().take_while(|&word| word != "moves").collect();
        Position::from_fen(&fen.join(" ")).map_err(|err| format!("invalid FEN: {err}"))?
    } else {
        Position::startpos()
    };
    let mut game = Game::new(start);
    for text in words {
        let mv = parse_move(game.position(), text, false)
            .ok_or_else(|| format!("illegal or unknown move '{text}'"))?;
        game.play(mv);
    }
    Ok(game)
}

/// `moves`, played from `start`, in UCI and in algebraic notation.
fn write_moves(start: &Position, moves: &[Move]) -> [String; 2] {
    let mut pos = *start;
    let mut written = [String::new(), String::new()];
    for &mv in moves {
        for (text, mv) in written.iter_mut().zip([mv.to_uci(false), san(&pos, mv)]) {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&mv);
        }
        pos = pos.make_move(mv);
    }
    written
}

fn status_word(status: Status) -> &'static str {
    match status {
        Status::Ongoing => "ongoing",
        Status::Checkmate => "checkmate",
        Status::Stalemate => "stalemate",
        Status::FiftyMoves => "fifty",
        Status::Repetition => "repetition",
        Status::InsufficientMaterial => "material",
    }
}

/// The answer to `state`.
fn describe(game: &Game) -> String {
    let pos = game.position();
    let legal: Vec<String> = legal_moves(pos).iter().map(|mv| mv.to_uci(false)).collect();
    let turn = match pos.side_to_move() {
        Color::White => "w",
        Color::Black => "b",
    };
    let status = status_word(game.status());
    let [_, san] = write_moves(game.start(), game.moves());
    format!(
        "fen {}\nturn {turn}\ncheck {}\nlegal {}\nstatus {status}\nsan {san}",
        pos.to_fen(),
        u8::from(!pos.checkers().is_empty()),
        legal.join(" "),
    )
}

/// A score as text; with a `sign` of -1, as the other side sees it.
fn score_text(score: i32, sign: i32) -> String {
    match mate_in(score) {
        Some(moves) => format!("mate {}", sign * moves),
        None => format!("cp {}", sign * score),
    }
}

/// The answer to `play`.
fn best_move(game: &Game, think: u64, variety: u64, elo: u64, seed: u64) -> String {
    let style = Style {
        elo: (elo > 0).then_some(elo as u32),
        variety: variety as u32,
    };
    let pos = game.position();
    let limits = think_limits(Duration::from_millis(think.max(1)));
    let plan = style.plan(pos, limits, false);
    let start = Instant::now();
    let outcome = search(
        pos,
        game.history(),
        plan.limits,
        &TABLE,
        &mut search_state(),
        &AtomicBool::new(false),
        |_| {},
    );
    let time = start.elapsed().as_millis();
    let played = plan.pick(&outcome, pos.key() ^ seed);
    let best = played.map_or_else(|| "0000".to_string(), |mv| mv.to_uci(false));
    format!(
        "bestmove {best} score {} depth {} nodes {} time {time}",
        score_text(outcome.score, 1),
        outcome.depth,
        outcome.nodes
    )
}

/// The answer to `analyse`; `tell` gets every line as soon as it is found.
fn analyse(game: &Game, lines: u64, nodes: u64, millis: u64, mut tell: impl FnMut(&str)) -> String {
    let pos = game.position();
    let limits = Limits {
        lines: lines.clamp(1, 218) as usize,
        nodes: (nodes > 0).then_some(nodes),
        hard_time: (millis > 0).then(|| Duration::from_millis(millis)),
        careful: true,
        ..Limits::default()
    };
    let mut latest: Vec<String> = Vec::new();
    let report = |report: &Report| {
        let number = report.line.unwrap_or(1);
        let sign = match pos.side_to_move() {
            Color::White => 1,
            Color::Black => -1,
        };
        let [pv, san] = write_moves(pos, report.pv);
        let line = format!(
            "line {number} depth {} score {} nodes {} time {} pv {pv} san {san}",
            report.depth,
            score_text(report.score, sign),
            report.nodes,
            report.time.as_millis()
        );
        tell(&line);
        latest.resize(latest.len().max(number), String::new());
        latest[number - 1] = line;
    };
    search(
        pos,
        game.history(),
        limits,
        &TABLE,
        &mut search_state(),
        &AtomicBool::new(false),
        report,
    );
    latest.join("\n")
}

/// The answer to `explain`.
fn describe_mistake(game: &Game, played: Move, nodes: u64) -> String {
    let explained = explain(game, played, nodes, &TABLE, &mut search_state());
    let pos = game.position();
    let sign = match pos.side_to_move() {
        Color::White => 1,
        Color::Black => -1,
    };
    let line = |name: &str, line: &Line, sign: i32, first: Option<Move>| {
        let moves: Vec<Move> = first.iter().chain(&line.moves).copied().collect();
        let [pv, san] = write_moves(pos, &moves);
        let score = score_text(line.score, sign);
        format!(
            "{name} score {score} depth {} pv {pv} san {san}",
            line.depth
        )
    };
    let mut answer = vec![
        line("best", &explained.best, sign, None),
        line("played", &explained.reply, -sign, Some(played)),
    ];
    let (reason, tactic, cause) = match &explained.reason {
        Reason::Mated { moves, tactic } => (format!("mated {moves}"), Some(tactic), None),
        Reason::MissesMate { moves, tactic } => {
            (format!("misses-mate {moves}"), Some(tactic), None)
        }
        Reason::Loses {
            pawns,
            plies,
            tactic,
            cause,
        } => (format!("loses {pawns} {plies}"), Some(tactic), *cause),
        Reason::Misses {
            pawns,
            plies,
            tactic,
        } => (format!("misses {pawns} {plies}"), Some(tactic), None),
        Reason::Ends(status) => (format!("ends {}", status_word(*status)), None, None),
        Reason::Quiet { pawns } => (format!("quiet {pawns}"), None, None),
    };
    answer.push(format!("reason {reason}"));
    answer.extend(tactic.map(|tactic| format!("tactic {}", describe_tactic(tactic))));
    answer.extend(cause.map(|cause| {
        let word = match cause {
            Cause::Moved => "moved",
            Cause::Ignored => "ignored",
            Cause::Uncovered => "uncovered",
        };
        format!("cause {word}")
    }));
    answer.join("\n")
}

fn describe_tactic(tactic: &Tactic) -> String {
    let piece = |piece: PieceType| piece.to_char().to_ascii_uppercase();
    let man = |&(piece_type, square): &Man| format!("{}{square}", piece(piece_type));
    match tactic {
        Tactic::Capture { victim } => format!("capture {}", man(victim)),
        Tactic::Fork { by, targets } => {
            let targets: Vec<String> = targets.iter().map(man).collect();
            format!("fork {} {}", man(by), targets.join(" "))
        }
        Tactic::Skewer { front, victim } => format!("skewer {} {}", piece(*front), man(victim)),
        Tactic::Pin { victim } => format!("pin {}", man(victim)),
        Tactic::Discovery { by, victim } => format!("discovery {} {}", piece(*by), man(victim)),
        Tactic::DiscoveredCheck { by, victim } => {
            format!("discovered-check {} {}", piece(*by), man(victim))
        }
        Tactic::Defender { defender, victim } => {
            format!("defender {} {}", piece(*defender), man(victim))
        }
        Tactic::Trapped { victim } => format!("trapped {}", man(victim)),
        Tactic::Promotion { square } => format!("promotion {square}"),
        Tactic::BackRankMate => "back-rank".to_string(),
        Tactic::SmotheredMate => "smothered".to_string(),
        Tactic::Other => "other".to_string(),
    }
}

/// One game of the answer to `pgn`.
fn describe_pgn(pgn: &pgn::PgnGame) -> String {
    // Every entry has a line to itself, whatever the file put into it.
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = format!("game {}\n", pgn.result);
    for (name, value) in &pgn.tags {
        let _ = writeln!(text, "tag {} {}", one_line(name), one_line(value));
    }
    let start = pgn.game.start();
    if *start != Position::startpos() {
        let _ = writeln!(text, "fen {}", start.to_fen());
    }
    let [moves, san] = write_moves(start, pgn.game.moves());
    let _ = writeln!(text, "moves {moves}\nsan {san}");
    if let Some(problem) = &pgn.problem {
        let _ = writeln!(text, "problem {problem}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: &str) -> Result<String, String> {
        super::run(command, |_| {})
    }

    #[test]
    fn states_describe_the_game() {
        let start = run("state").unwrap();
        assert!(start.contains("\nturn w\n"));
        assert!(start.ends_with("\nstatus ongoing\nsan "));
        assert_eq!(start.lines().nth(3).unwrap().split(' ').count(), 21);

        // Fool's mate.
        let mate = run("state f2f3 e7e5 g2g4 d8h4").unwrap();
        assert!(
            mate.ends_with("\ncheck 1\nlegal \nstatus checkmate\nsan f3 e5 g4 Qh4#"),
            "{mate}"
        );
        // Knights out and back twice: the starting position a third time.
        let repeated = run("state g1f3 g8f6 f3g1 f6g8 g1f3 g8f6 f3g1 f6g8").unwrap();
        assert!(repeated.contains("status repetition"), "{repeated}");

        assert_eq!(
            run("state e2e5").unwrap_err(),
            "illegal or unknown move 'e2e5'"
        );
        assert!(run("dance").is_err());
        assert!(run("").is_err());
        assert_eq!(run("version").unwrap(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn games_can_start_anywhere() {
        let fen = "6k1/5ppp/8/8/8/8/5PPP/R5K1 b - - 0 30";
        let start = run(&format!("state fen {fen}")).unwrap();
        assert!(start.starts_with(&format!("fen {fen}\nturn b\n")));
        let later = run(&format!("state fen {fen} moves g8f8 a1a8")).unwrap();
        assert!(
            later.ends_with("\ncheck 1\nlegal f8e7\nstatus ongoing\nsan Kf8 Ra8+"),
            "{later}"
        );
        let error = run("state fen 8/8 w - - 0 1 moves e2e4").unwrap_err();
        assert!(error.starts_with("invalid FEN: "), "{error}");
        // The engine plays from there, too.
        let answer = run("play 100 0 0 1 fen 6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1").unwrap();
        assert!(
            answer.starts_with("bestmove a1a8 score mate 1 "),
            "{answer}"
        );
    }

    #[test]
    fn the_engine_plays_a_legal_move() {
        let answer = run("play 200 0 0 1 e2e4").unwrap();
        let mv = answer.split(' ').nth(1).unwrap();
        let after_e4 = read_game(["e2e4"].into_iter()).unwrap();
        assert!(
            parse_move(after_e4.position(), mv, false).is_some(),
            "{answer}"
        );
        assert!(answer.contains(" depth "));
        // A mate in one is played even with variety and at low strength.
        let moves = "f2f3 e7e5 g2g4";
        let mate = run(&format!("play 200 10 800 7 {moves}")).unwrap();
        assert!(mate.starts_with("bestmove d8h4 "), "{mate}");
        assert_eq!(
            run("play 200 0 x 1").unwrap_err(),
            "'play 200 0 x 1' needs a whole number for the Elo"
        );
    }

    #[test]
    fn an_analysis_tells_its_lines_as_it_finds_them() {
        let mut told = Vec::new();
        let answer = super::run("analyse 3 20000 0 e2e4 e7e5", |line| {
            told.push(line.to_string());
        });
        let answer = answer.unwrap();
        let last: Vec<&str> = answer.lines().collect();
        assert_eq!(last.len(), 3, "{answer}");
        for (index, line) in last.iter().enumerate() {
            assert!(line.starts_with(&format!("line {} depth ", index + 1)));
            assert!(told.iter().any(|earlier| earlier == line));
            // As many moves in one notation as in the other.
            let moves = line.split(" pv ").nth(1).unwrap();
            let (uci, san) = moves.split_once(" san ").unwrap();
            assert_eq!(uci.split(' ').count(), san.split(' ').count(), "{line}");
        }
        assert!(told.len() > 9 && told[0].starts_with("line 1 depth 1 "));
    }

    #[test]
    fn analysis_scores_are_whites_view() {
        // Black mates in one: after 1. f3 e5 2. g4, and as white to move with
        // the colors swapped, white does.
        let black = run("analyse 1 5000 0 f2f3 e7e5 g2g4").unwrap();
        assert!(black.contains(" score mate -1 "), "{black}");
        assert!(black.ends_with(" pv d8h4 san Qh4#"), "{black}");
        let white = run("analyse 1 5000 0 fen 6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1").unwrap();
        assert!(white.contains(" score mate 1 "), "{white}");
        // A queen up is good for white, whoever is to move.
        for side in ["w", "b"] {
            let fen = format!("rnb1kbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR {side} KQkq - 0 1");
            let answer = run(&format!("analyse 1 3000 0 fen {fen}")).unwrap();
            let score = answer.split(" score cp ").nth(1).unwrap();
            let score: i32 = score.split(' ').next().unwrap().parse().unwrap();
            assert!(score > 300, "{answer}");
        }
        // An advantage that cannot win is none, and zugzwang is recognized.
        let fortress = run("analyse 1 5000 0 fen 7k/8/5K2/7P/8/3B4/8/8 w - - 0 1").unwrap();
        assert!(fortress.contains(" score cp 0 "), "{fortress}");
        let zugzwang = "8/6B1/p5p1/Pp4kp/1P5r/5P1Q/4q1PK/8 w - - 0 32";
        let won = run(&format!("analyse 1 1000000 0 fen {zugzwang}")).unwrap();
        assert!(won.contains(" pv h3h4 "), "{won}");
        // Nothing to say about a finished game.
        assert_eq!(run("analyse 2 1000 0 f2f3 e7e5 g2g4 d8h4").unwrap(), "");
    }

    #[test]
    fn an_analysis_keeps_to_its_limits() {
        let start = Instant::now();
        run("analyse 1 0 100").unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(run("analyse 1 1000").is_err());
    }

    #[test]
    fn sacrifices_are_measured() {
        // The knight takes a pawn that is defended twice.
        assert_eq!(run("sacrifice e2e4 e7e5 g1f3 b8c6 f3e5").unwrap(), "2");
        assert_eq!(run("sacrifice e2e4 e7e5 g1f3").unwrap(), "0");
        assert!(run("sacrifice").is_err());
    }

    #[test]
    fn mistakes_are_explained() {
        let answer = run("explain 20000 f3d4 e2e4 e7e5 g1f3 b8c6").unwrap();
        let lines: Vec<&str> = answer.lines().collect();
        assert!(lines[0].starts_with("best score cp "), "{answer}");
        assert!(lines[1].starts_with("played score cp -"), "{answer}");
        assert!(lines[1].contains(" pv f3d4 ") && lines[1].contains(" san Nd4 "));
        // How much exactly depends on what other tests have left in the table.
        assert!(lines[2].starts_with("reason loses "), "{answer}");
        assert_eq!(lines[3..], ["tactic capture Nd4", "cause moved"]);
        // Scores are white's view, whoever made the mistake.
        let answer = run("explain 20000 g7g5 e2e4 f7f6 d2d4").unwrap();
        let lines: Vec<&str> = answer.lines().collect();
        assert!(lines[1].starts_with("played score mate 1 "), "{answer}");
        assert_eq!(lines[2..], ["reason mated 1", "tactic other"]);
        assert!(run("explain 20000 e2e5").is_err());
        assert!(run("explain 20000").is_err());
    }

    #[test]
    fn pgn_files_are_read() {
        let text = "[White \"Ayşe\"]\n[Black \"Fishrod (Zor)\"]\n\n1. e4 e5 2. Ke2 0-1\n\n\
                    [FEN \"6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1\"]\n\n1. Ra8# 1-0 1. e5";
        let expected = "game 0-1\ntag White Ayşe\ntag Black Fishrod (Zor)\n\
                        moves e2e4 e7e5 e1e2\nsan e4 e5 Ke2\n\
                        game 1-0\ntag FEN 6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1\n\
                        fen 6k1/5ppp/8/8/8/8/8/R5K1 w - - 0 1\nmoves a1a8\nsan Ra8#\n\
                        game *\nmoves \nsan \nproblem illegal or unknown move '1. e5'\n";
        assert_eq!(run(&format!("pgn {text}")).unwrap(), expected);
        assert_eq!(run("pgn").unwrap(), "");
    }

    #[test]
    fn commands_pass_through_the_buffer() {
        // One test for all of this: the buffer is shared.
        let ask = |command: &[u8]| {
            fishrod_command_buffer(command.len());
            buffer().copy_from_slice(command);
            let length = fishrod_run();
            assert_eq!(fishrod_answer(), buffer().as_ptr() as usize);
            let answer = buffer().clone();
            assert_eq!(answer.len(), length);
            String::from_utf8(answer).unwrap()
        };
        let after_e4 = "fen rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b";
        assert!(ask(b"state e2e4").starts_with(after_e4));
        assert_eq!(ask(b""), "error empty command");
        assert!(ask(b"\xff").starts_with("error unknown command"));
        // Longer than any fixed buffer: a file with many games.
        let file = format!("pgn {}", "1. e4 e5 2. Nf3 {a comment} *\n".repeat(5_000));
        assert_eq!(ask(file.as_bytes()).matches("game *").count(), 5_000);
    }
}

//! Command-line entry point of the Fishrod engine.

#![deny(unsafe_code)]

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use fishrod::board::{CastlingSide, Position};
use fishrod::movegen::{attacks, perft};
use fishrod::types::{Color, Square};
use fishrod::{bench, datagen, openings};

const USAGE: &str = "\
usage: fishrod                      UCI mode, for chess GUIs
       fishrod perft <depth> [<fen>]
       fishrod bench [<depth>]
       fishrod openings <count> [<seed>]
       fishrod datagen <file> <minutes> [<threads> [<nodes> [<seed>]]]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None => fishrod::uci::run().map_err(|err| format!("I/O error: {err}")),
        Some("perft") => run_perft(&args[1..]),
        Some("bench") => run_bench(&args[1..]),
        Some("openings") => run_openings(&args[1..]),
        Some("datagen") => run_datagen(&args[1..]),
        #[cfg(feature = "tune")]
        Some("tune") => run_tune(&args[1..]),
        Some(other) => Err(format!("unknown command '{other}'")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}

/// `bench [<depth>]`: searches the bench positions and prints the total
/// node count, which every commit records, on the last line.
fn run_bench(args: &[String]) -> Result<(), String> {
    let depth: u32 = match args.first() {
        Some(text) => text.parse().map_err(|_| "depth must be a whole number")?,
        None => bench::DEFAULT_DEPTH,
    };
    attacks::init();
    let summary = bench::run(depth, |index, pos, outcome| {
        let best = outcome
            .best_move
            .map_or_else(|| "0000".to_string(), |mv| mv.to_uci(true));
        println!(
            "{:>2}  {:>10} nodes  bestmove {best:<5}  {}",
            index + 1,
            outcome.nodes,
            pos.to_fen()
        );
    });
    let seconds = summary.time.as_secs_f64();
    println!();
    println!("Time: {seconds:.3} s");
    println!(
        "{} nodes {:.0} nps",
        summary.nodes,
        summary.nodes as f64 / seconds.max(1e-9)
    );
    Ok(())
}

/// `openings <count> [<seed>]`: prints balanced opening positions, one EPD
/// line each, for engine-versus-engine tests.
fn run_openings(args: &[String]) -> Result<(), String> {
    let count: usize = args
        .first()
        .ok_or("missing count")?
        .parse()
        .map_err(|_| "count must be a whole number")?;
    let seed: u64 = match args.get(1) {
        Some(text) => text.parse().map_err(|_| "seed must be a whole number")?,
        None => openings::DEFAULT_SEED,
    };
    attacks::init();
    for pos in openings::openings(seed, openings::DEFAULT_DEPTH).take(count) {
        println!("{}", openings::to_epd(&pos));
    }
    Ok(())
}

/// `datagen <file> <minutes> [<threads> [<nodes> [<seed>]]]`: plays games of
/// the engine against itself and appends them to the file, as training data
/// for the evaluation network. By default it uses every processor thread and
/// a seed taken from the clock.
fn run_datagen(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("missing file")?;
    let minutes: f64 = args
        .get(1)
        .ok_or("missing minutes")?
        .parse()
        .map_err(|_| "minutes must be a number")?;
    let duration =
        Duration::try_from_secs_f64(minutes * 60.0).map_err(|_| "minutes must be positive")?;
    let number = |index: usize, name: &str, default: u64| match args.get(index) {
        Some(text) => text
            .parse()
            .map_err(|_| format!("{name} must be a whole number")),
        None => Ok(default),
    };
    let threads = std::thread::available_parallelism().map_or(1, |count| count.get() as u64);
    let clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as u64);
    let config = datagen::Config {
        threads: number(2, "threads", threads)? as usize,
        nodes: number(3, "nodes", datagen::DEFAULT_NODES)?,
        duration,
        seed: number(4, "seed", clock)?,
    };
    attacks::init();
    println!(
        "{} threads, {} nodes per move, seed {}",
        config.threads, config.nodes, config.seed
    );
    datagen::run(Path::new(path), config, |totals, elapsed| {
        let seconds = elapsed.as_secs_f64();
        let percent = |count: u64| 100.0 * count as f64 / totals.games.max(1) as f64;
        let [white, draws, black] = totals.results.map(percent);
        println!(
            "{:.0} s: {} games, {} positions ({:.0}/s), {:.0} nodes per move, \
             white {white:.1}% draws {draws:.1}% black {black:.1}%",
            seconds,
            totals.games,
            totals.positions,
            totals.positions as f64 / seconds.max(1e-9),
            totals.nodes as f64 / totals.positions.max(1) as f64,
        );
    })
    .map_err(|err| format!("{path}: {err}"))
}

/// `tune <pairs> <nodes> [<threads> [<seed>]]`: tunes the search's numbers by
/// self-play and prints them about once a minute. Only in builds with the
/// `tune` feature.
#[cfg(feature = "tune")]
fn run_tune(args: &[String]) -> Result<(), String> {
    let number = |index: usize, default: Option<u64>| match args.get(index) {
        Some(text) => text.parse().map_err(|_| format!("'{text}' is no number")),
        None => default.ok_or("usage: fishrod tune <pairs> <nodes> [<threads> [<seed>]]".into()),
    };
    let threads = std::thread::available_parallelism().map_or(1, |count| count.get() as u64);
    let config = fishrod::tune::Config {
        pairs: number(0, None)?,
        nodes: number(1, None)?,
        threads: number(2, Some(threads))? as usize,
        seed: number(3, Some(1))?,
    };
    attacks::init();
    fishrod::tune::run(config, |pairs, values| {
        println!("{pairs} pairs");
        for (name, value, error) in values {
            match error {
                Some(error) => println!("  {name}: {value:+.1} +- {error:.1} Elo"),
                None => println!("  {name} = {value:.1}"),
            }
        }
    });
    Ok(())
}

/// `perft <depth> [<fen>]`: prints the node count below each legal move,
/// then the total, the time taken and the speed. Without a FEN it uses the
/// starting position.
fn run_perft(args: &[String]) -> Result<(), String> {
    let depth: u32 = args
        .first()
        .ok_or("missing depth")?
        .parse()
        .map_err(|_| "depth must be a whole number")?;
    let pos = match args.get(1..) {
        Some(fen) if !fen.is_empty() => {
            Position::from_fen(&fen.join(" ")).map_err(|err| format!("invalid FEN: {err}"))?
        }
        _ => Position::startpos(),
    };

    attacks::init();
    let start = Instant::now();
    let divided = perft::divide(&pos, depth);
    let seconds = start.elapsed().as_secs_f64();

    let chess960 = needs_chess960_notation(&pos);
    let mut lines: Vec<(String, u64)> = divided
        .iter()
        .map(|&(mv, nodes)| (mv.to_uci(chess960), nodes))
        .collect();
    lines.sort();
    for (mv, nodes) in &lines {
        println!("{mv}: {nodes}");
    }

    let total: u64 = if depth == 0 {
        1
    } else {
        lines.iter().map(|&(_, nodes)| nodes).sum()
    };
    println!();
    println!("Nodes: {total}");
    println!("Time: {seconds:.3} s");
    println!("NPS: {:.0}", total as f64 / seconds.max(1e-9));
    Ok(())
}

/// Whether castling moves must be written in Chess960 notation: some king or
/// castling rook stands off its standard square.
fn needs_chess960_notation(pos: &Position) -> bool {
    Color::ALL.into_iter().any(|color| {
        let rank = color.back_rank();
        CastlingSide::ALL.into_iter().any(|side| {
            let standard_rook_file = match side {
                CastlingSide::King => 7,
                CastlingSide::Queen => 0,
            };
            pos.castling_rook(color, side).is_some_and(|rook| {
                rook != Square::from_coords(standard_rook_file, rank)
                    || pos.king_square(color) != Square::from_coords(4, rank)
            })
        })
    })
}

//! Trains Fishrod's evaluation network on the engine's own games.
//!
//! `prepare` picks the positions to learn from out of recorded games, `train`
//! fits a network to them, and `quantise` rounds the result to the whole
//! numbers that the engine uses (`train` does so after every pass, too). `eval`
//! shows what a network thinks of given positions.

#![deny(unsafe_code)]

mod checkpoint;
mod files;
mod loader;
mod network;
mod optimizer;
mod prepare;
mod quantised;
mod rng;
mod sample;
mod settings;
mod train;
mod workers;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fishrod::board::Position;
use fishrod::movegen::attacks;
use fishrod::nnue::SCALE;

use crate::checkpoint::Checkpoint;
use crate::network::Runner;
use crate::sample::{Features, pack};
use crate::train::Options;

const USAGE: &str = "\
usage: fishrod-trainer prepare <out-prefix> <games.vf>... [seed=<n>]
       fishrod-trainer train <prefix>[,<prefix>...] <out-dir> [<key>=<value>...]
       fishrod-trainer quantise <checkpoint> <network.nnue>
       fishrod-trainer eval <checkpoint> [\"<fen>\"...]
train's keys and their defaults:
       hidden=512 passes=12 batch=16384 lr=0.001 final_lr=0.00001 lambda=0.15
       final_lambda=<lambda> decay=0.01 seed=1 threads=<all>
       resume=<checkpoint>      go on with an interrupted training
       start_from=<checkpoint>  begin a new training with these weights";

/// What `eval` looks at by default: the start, a tactical middlegame, white
/// to move and then black to move a queen up, a won and a drawn pawn ending,
/// and a rook ending.
const EVAL_FENS: [&str; 7] = [
    Position::STARTPOS_FEN,
    "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
    "rnb1kbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
    "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNB1KBNR b KQkq - 0 1",
    "8/8/8/4k3/8/3K4/3P4/8 b - - 0 1",
    "4k3/8/4K3/4P3/8/8/8/8 w - - 0 1",
    "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
];

fn main() -> ExitCode {
    attacks::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default();
    let result = match args.first().map(String::as_str) {
        Some("prepare") => run_prepare(rest),
        Some("train") => run_train(rest),
        Some("quantise") => run_quantise(rest),
        Some("eval") => run_eval(rest),
        Some(other) => Err(format!("unknown command '{other}'\n{USAGE}")),
        None => Err(format!("missing command\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Prints a line at once, even into a file that somebody is watching.
fn print_line(line: &str) {
    let mut out = std::io::stdout().lock();
    // Without anybody to read it, the output does not matter.
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

/// `prepare <out-prefix> <games.vf>... [seed=<n>]`: picks the positions to
/// train on and shuffles them.
fn run_prepare(args: &[String]) -> Result<(), String> {
    let mut seed = 1;
    let mut paths = Vec::new();
    for arg in args {
        match arg.strip_prefix("seed=") {
            Some(value) => seed = settings::parse("seed", value)?,
            None => paths.push(PathBuf::from(arg)),
        }
    }
    let (prefix, inputs) = paths.split_first().ok_or("missing output prefix")?;
    if inputs.is_empty() {
        return Err("missing files of games".to_string());
    }
    let warn = |text: &str| eprintln!("warning: {text}");
    let summary = prepare::prepare(prefix, inputs, seed, warn)?;
    print_line(&summary.to_string());
    Ok(())
}

/// `train <prefix>[,<prefix>...] <out-dir> [<key>=<value>...]`: trains a
/// network.
fn run_train(args: &[String]) -> Result<(), String> {
    let [prefixes, folder, words @ ..] = args else {
        return Err("train needs the prefix of its files and an output folder".to_string());
    };
    let prefixes: Vec<PathBuf> = prefixes.split(',').map(PathBuf::from).collect();
    let options = Options::from_words(words.iter().map(String::as_str))?;
    train::train(&prefixes, Path::new(folder), options, print_line)
}

/// `quantise <checkpoint> <network.nnue>`: writes a network for the engine.
fn run_quantise(args: &[String]) -> Result<(), String> {
    let [checkpoint, network] = args else {
        return Err("quantise needs a checkpoint and the file to write".to_string());
    };
    Checkpoint::load(Path::new(checkpoint))?
        .quantised()
        .save(Path::new(network))
        .map_err(|err| format!("{network}: {err}"))
}

/// `eval <checkpoint> ["<fen>"...]`: prints the evaluation of each position in
/// centipawns for the side to move, first in floating point and then as the
/// engine calculates it.
fn run_eval(args: &[String]) -> Result<(), String> {
    let (checkpoint, fens) = args.split_first().ok_or("missing checkpoint")?;
    let checkpoint = Checkpoint::load(Path::new(checkpoint))?;
    let weights = &checkpoint.state.weights;
    let quantised = checkpoint.quantised();
    let mut runner = Runner::new(checkpoint.shape());
    let mut fens: Vec<&str> = fens.iter().map(String::as_str).collect();
    if fens.is_empty() {
        fens.extend(EVAL_FENS);
    }

    let (mut largest, mut total) = (0.0f32, 0.0);
    print_line("   float  engine  position");
    for fen in &fens {
        let pos = Position::from_fen(fen).map_err(|err| format!("invalid FEN '{fen}': {err}"))?;
        let features = Features::of(&pack(&pos, 0, 1));
        let exact = runner.forward(weights, &features) * SCALE as f32;
        let rounded = quantised.evaluate(&features);
        print_line(&format!("{exact:8.1} {rounded:7}  {fen}"));
        let difference = (exact - rounded as f32).abs();
        largest = largest.max(difference);
        total += difference;
    }
    print_line(&format!(
        "difference: {largest:.2} at most, {:.2} on average",
        total / fens.len() as f32
    ));
    Ok(())
}

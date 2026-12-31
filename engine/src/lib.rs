//! Fishrod, a UCI chess engine.
//!
//! The library holds all engine logic; the `fishrod` binary is a thin
//! command-line front end over it.

#![deny(unsafe_code)]

pub mod bench;
pub mod board;
pub mod datagen;
pub mod endgame;
pub mod game;
pub mod movegen;
pub mod nnue;
pub mod notation;
pub mod openings;
pub mod pgn;
pub mod play;
pub mod review;
pub mod search;
pub mod selfplay;
#[cfg(feature = "tune")]
pub mod tune;
pub mod types;
pub mod uci;

mod rng;
mod simd;

/// Engine name reported to user interfaces.
pub const NAME: &str = "Fishrod";

/// Author line reported to user interfaces.
pub const AUTHOR: &str = "the Fishrod developers";

/// Engine version, taken from `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

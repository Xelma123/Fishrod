//! Move generation and the attack tables it is built on.

pub mod attacks;
mod checks;
mod legal;
mod magic;
pub mod perft;

pub(crate) use checks::Checks;
pub(crate) use legal::{fill_legal_captures, fill_legal_moves, has_legal_move_given, is_legal};
pub use legal::{has_legal_move, legal_captures, legal_moves};

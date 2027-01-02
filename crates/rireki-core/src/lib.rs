//! Domain model of Rireki, a job application tracker that AI agents share.

pub mod board;
pub mod latex;
pub mod model;
pub mod normalize;
pub mod ops;
mod store;

pub use store::{Env, PLACE, Rireki, Tx, files, open};

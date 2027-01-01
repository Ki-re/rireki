//! A SQLite store with typed operations that every interface offers with the same name, schema and
//! errors. It knows nothing about what a product keeps in it.
//!
//! Seeded from <https://github.com/Ki-re/buhin> at 7d710e3.

#[cfg(feature = "cli")]
pub mod cli;
pub mod database;
mod engine;
pub mod error;
pub mod home;
pub mod id;
pub mod idempotency;
mod json;
pub mod op;
#[cfg(feature = "testkit")]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test support reports a failure by panicking"
)]
pub mod testkit;
pub mod text;
pub mod time;
pub mod validate;

pub use engine::Engine;
pub use error::{Error, ErrorCode, Result};
pub use json::Json;
pub use op::{CallMeta, Op, Reply, Tx};

/// Compiles the example of the README.
#[cfg(all(doctest, feature = "cli"))]
#[doc = include_str!("../README.md")]
struct Readme;

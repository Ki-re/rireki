//! The `rireki` binary: the command line, batch mode and MCP server of the tracker.

mod guide;

use std::process::ExitCode;

use dodai::cli::{self, Product};
use rireki_core::{Env, PLACE, files, open, ops};

static PRODUCT: Product<Env> = Product {
    name: "rireki",
    version: env!("CARGO_PKG_VERSION"),
    about: "A job application tracker that AI agents share, so that no job is applied to twice.",
    place: PLACE,
    actor_variable: "RIREKI_ACTOR",
    instructions: guide::INSTRUCTIONS,
    guide: guide::GUIDE,
    registry: ops::registry,
    open,
    files,
    commands: &[],
    remote: None,
};

fn main() -> ExitCode {
    cli::main(&PRODUCT)
}

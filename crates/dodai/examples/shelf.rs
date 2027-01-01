//! The toy product "Shelf" as a program, for the tests of the command line, batch mode and MCP.

#[path = "../tests/common/toys.rs"]
mod toys;

fn main() -> std::process::ExitCode {
    dodai::cli::main(&toys::SHELF)
}

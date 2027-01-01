//! Running the Shelf example and talking to it.
#![cfg(test)]
#![allow(dead_code, reason = "each test uses a part of the helpers")]

use std::path::{Path, PathBuf};
use std::process::Command;

use dodai::testkit::process::{Conversation, Outcome, finish, finish_with_stdin};
use serde_json::{Value, json};

/// The binary of `examples/shelf.rs`, which `cargo test --all-features` builds.
/// `cargo test --test <name>` alone does not rebuild it and runs a stale one.
fn binary() -> PathBuf {
    let test = std::env::current_exe().unwrap();
    // Cargo puts examples in target/<profile>/examples; how deep below it a test lies differs.
    let name = format!("shelf{}", std::env::consts::EXE_SUFFIX);
    test.ancestors()
        .map(|directory| directory.join("examples").join(&name))
        .find(|binary| binary.is_file())
        .expect("build it with `cargo test --all-features`")
}

/// A call of `shelf` on this store, without what the environment of the tester says.
pub fn shelf(home: &Path) -> Command {
    let mut command = Command::new(binary());
    command.env_remove("SHELF_ACTOR").env("SHELF_HOME", home);
    command
}

pub fn run(home: &Path, arguments: &[&str]) -> Outcome {
    finish(shelf(home).args(arguments))
}

pub fn run_with_stdin(home: &Path, arguments: &[&str], stdin: &[u8]) -> Outcome {
    finish_with_stdin(shelf(home).args(arguments), stdin)
}

pub fn batch(home: &Path) -> Conversation {
    Conversation::start(shelf(home).arg("batch"))
}

pub fn batch_line(op: &str, input: Value, key: &str) -> Value {
    json!({"op": op, "input": input, "idempotency_key": key})
}

pub fn count(home: &Path) -> u64 {
    run(home, &["item_count"]).json()["items"].as_u64().unwrap()
}

/// Adds an item and returns its id.
pub fn add(home: &Path, name: &str, count: u32) -> String {
    let name = format!("name={name}");
    let added = run(home, &["item_add", &name, &format!("count={count}")]).json();
    added["item_id"].as_str().unwrap().to_owned()
}

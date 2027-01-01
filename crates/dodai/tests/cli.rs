//! One call per process: input, output, exit codes and the built-in commands.
#![cfg(test)]
#![cfg(all(feature = "cli", feature = "testkit"))]

mod common;
#[path = "common/toys.rs"]
mod toys;

use std::fs;

use dodai::testkit::TestHome;
use serde_json::{Value, json};

use common::{add, count, run, run_with_stdin, shelf};
use toys::shelf_registry;

#[test]
fn describing_the_operations_opens_no_store() {
    let test = TestHome::new();
    let home = test.path().join("none");
    let registry = shelf_registry();

    let ops = run(&home, &["ops"]);
    assert_eq!(ops.exit, 0);
    for (operation, kind) in registry.iter().zip(["W", "R", "W!", "W-", "R", "R"]) {
        let line = ops
            .stdout
            .lines()
            .find(|line| line.starts_with(operation.name))
            .unwrap();
        assert_eq!(line.split_whitespace().nth(1), Some(kind), "{line}");

        let schema = run(&home, &["schema", operation.name]);
        assert!(schema.stdout.is_ascii());
        let expected = json!({"input": operation.input_schema, "output": operation.output_schema});
        assert_eq!(schema.json(), expected);
        let help = run(&home, &[operation.name, "--help"]);
        assert_eq!((help.exit, help.stderr.as_str()), (0, ""));
        assert!(help.stdout.contains(operation.name));
    }
    let guide = run(&home, &["guide"]);
    assert!(guide.stdout.starts_with("Use item_add before item_take.\n"));
    assert!(guide.stdout.ends_with(&ops.stdout));
    let pretty = run(&home, &["schema", "item_get", "--pretty"]);
    assert!(pretty.stdout.starts_with("{\n  \"input\": {\n"));
    let help = run(&home, &["--help"]);
    assert_eq!((help.exit, help.stderr.as_str()), (0, ""));
    assert!(help.stdout.contains("Keeps what is on a shelf."));
    assert!(help.stdout.contains("SHELF_HOME"));
    assert_eq!(run(&home, &["--version"]).stdout, "shelf 1.2.3\n");
    assert!(!home.exists());
}

#[test]
fn values_are_text_where_the_schema_accepts_text() {
    let test = TestHome::new();
    let home = test.path();
    let added = run(
        home,
        &["item_add", "name=7805=a", "count=5", "labels={\"a\": 1}"],
    )
    .json();
    assert_eq!(added["name"], "7805=a");
    let id = format!("item_id={}", added["item_id"].as_str().unwrap());
    assert_eq!(run(home, &["item_get", &id]).json()["count"], 5);
}

#[test]
fn bad_arguments_name_the_field() {
    let test = TestHome::new();
    let home = test.path().join("none");
    for (arguments, field) in [
        (&["item_add", "name=a", "count=many"][..], "count"),
        (&["item_add", "name=a", "name=b"], "name"),
        (&["item_add", "name"], "arguments"),
        (&["item_add", "--colour"], "arguments"),
        (
            &["item_add", "--json", "{}", "--json-file", "x"],
            "arguments",
        ),
        (&["item_add", "--json", "{name: a}"], "json"),
        (&["item_add", "--json", "[1]"], "json"),
        (&[], "arguments"),
        (&["schema"], "arguments"),
        (&["ops", "--colour"], "arguments"),
    ] {
        let error = run(&home, arguments).error(2, "invalid_input");
        assert_eq!(error["details"]["field"], field, "{error}");
    }
    assert!(!home.exists());
    let error = run(test.path(), &["item_add", "name=a", "colour=red"]).error(2, "invalid_input");
    assert_eq!(error["details"]["field"], "*");
}

#[test]
fn json_input_comes_from_an_argument_stdin_or_a_file() {
    let test = TestHome::new();
    let home = test.path();
    let file = home.join("input.json");
    let file_name = file.to_str().unwrap();

    let inline = run(
        home,
        &["item_add", "--json", r#"{"name": "no"}"#, "name=Inline"],
    );
    assert_eq!(inline.json()["name"], "Inline");
    let stdin = r#"{"name": "Stdin Ω"}"#.as_bytes();
    let piped = run_with_stdin(home, &["item_add", "--json", "-"], stdin);
    assert_eq!(piped.json()["name"], "Stdin Ω");
    for text in [r#"{"name": "File"}"#, "\u{feff}{\"name\": \"Marked\"}"] {
        fs::write(&file, text).unwrap();
        run(home, &["item_add", "--json-file", file_name]).json();
    }
    assert_eq!(count(home), 4);
    run(home, &["item_add", "--json-file", "no-such-file.json"]).error(1, "io");
}

#[test]
fn every_class_of_error_has_its_exit_code() {
    let test = TestHome::new();
    let home = test.path();
    let id = format!("item_id={}", add(home, "Nail", 1));
    run(home, &["item_get", "item_id=1"]).error(2, "invalid_input");
    run(home, &["item_got", &id]).error(2, "unknown_op");
    run(home, &["item_take", &id, "count=1"]).error(2, "idempotency_key_required");
    run(home, &["item_lend", &id, "--idempotency-key", "k"]).error(2, "idempotency_key_refused");
    let unknown = "item_id=01940000-0000-7000-8000-000000000000";
    run(home, &["item_get", unknown]).error(3, "not_found");
    run(home, &["item_add", "name=Nail"]).error(4, "conflict");
    run(home, &["item_add", "name=a", "--idempotency-key", "k"]).json();
    run(home, &["item_add", "name=b", "--idempotency-key", "k"]).error(4, "idempotency_conflict");
    assert_eq!(count(home), 2);

    let foreign = TestHome::new();
    let text = "this is no database, but a text of some length";
    fs::write(foreign.path().join("shelf.db"), text).unwrap();
    run(foreign.path(), &["item_count"]).error(1, "store");
}

#[test]
fn a_repeated_call_with_the_same_key_is_replayed() {
    let test = TestHome::new();
    let home = test.path();
    let arguments = ["item_add", "name=a", "--idempotency-key", "k"];
    let first = run(home, &arguments).json();
    assert_eq!(first["replayed"], Value::Null);
    let second = run(home, &arguments).json();
    assert_eq!(second["replayed"], true);
    assert_eq!(second["item_id"], first["item_id"]);
    assert_eq!(count(home), 1);
}

#[test]
fn output_is_ascii_and_can_be_indented_or_raw() {
    let test = TestHome::new();
    let home = test.path();
    let created = run(home, &["item_add", "name=4.7 kΩ 10 µF"]);
    assert!(created.stdout.is_ascii());
    assert!(created.stdout.contains("4.7 k\\u03a9 10 \\u00b5F"));
    assert_eq!(created.stdout.lines().count(), 1);
    let id = format!("item_id={}", created.json()["item_id"].as_str().unwrap());

    let pretty = run(home, &["item_get", &id, "--pretty"]);
    assert!(pretty.stdout.starts_with("{\n  \""), "{pretty:?}");
    assert!(pretty.stdout.is_ascii());
    assert_eq!(pretty.json()["name"], "4.7 kΩ 10 µF");

    let raw = run(home, &["item_get", &id, "--raw", "name"]);
    assert_eq!((raw.exit, raw.stdout.as_str()), (0, "4.7 kΩ 10 µF"));

    // A field that cannot be printed is refused before anything is written.
    for field in ["prepared", "replayed", "nothing"] {
        let error = run(home, &["item_add", "name=b", "--raw", field]).error(2, "invalid_input");
        assert_eq!(error["details"]["field"], "raw");
    }
    assert_eq!(count(home), 1);
}

#[test]
fn an_unknown_operation_suggests_the_closest_one() {
    let test = TestHome::new();
    let home = test.path().join("none");
    for arguments in [&["item_ad", "name=a"][..], &["schema", "add_item"]] {
        let error = run(&home, arguments).error(2, "unknown_op");
        let hint = error["hint"].as_str().unwrap();
        assert!(hint.contains("`item_add`"), "{hint}");
    }
    assert!(!home.exists());
}

#[test]
fn flags_win_over_the_environment_and_the_later_flag_over_the_earlier() {
    let test = TestHome::new();
    let home = test.path();
    let mut names = 0;
    let mut actor = |before: &[&str], after: &[&str], variable: Option<&str>| {
        names += 1;
        let name = format!("name={names}");
        let mut command = shelf(home);
        command.args(before).args(["item_add", &name]).args(after);
        if let Some(variable) = variable {
            command.env("SHELF_ACTOR", variable);
        }
        dodai::testkit::process::finish(&mut command).json()["added_by"].take()
    };
    let (a, b) = (&["--actor", "a"][..], &["--actor", "b"][..]);
    assert_eq!(actor(&[], &[], Some("env")), "env");
    assert_eq!(actor(a, &[], Some("env")), "a");
    assert_eq!(actor(&[], b, Some("env")), "b");
    assert_eq!(actor(a, b, None), "b");
    assert_eq!(actor(&["--actor", ""], &[], Some("env")), "env");
    assert_eq!(actor(&[], &[], None), "");

    // `--home` wins over the variable of the product.
    let other = home.join("other");
    let other = other.to_str().unwrap();
    assert_eq!(
        run(home, &["--home", other, "item_count"]).json()["items"],
        0
    );
    assert_eq!(
        run(home, &["item_count", "--home", other]).json()["items"],
        0
    );
    assert_eq!(count(home), 6);
}

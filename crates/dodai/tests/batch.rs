//! `shelf batch`: one answer per line, in order, each call on its own.
#![cfg(test)]
#![cfg(all(feature = "cli", feature = "testkit"))]

mod common;

use dodai::testkit::TestHome;
use dodai::testkit::process::Conversation;
use serde_json::{Value, json};

use common::{batch, batch_line, count, run_with_stdin, shelf};

/// A line and, unless it succeeds, the code and the field of its error.
type Line<'a> = (&'a [u8], Option<(&'a str, Option<&'a str>)>);

fn answers(stdout: &str) -> Vec<Value> {
    let lines = stdout.lines().map(serde_json::from_str);
    lines.collect::<Result<_, _>>().unwrap()
}

#[test]
fn answers_each_line_before_the_next_is_sent() {
    let test = TestHome::new();
    let home = test.path();
    let mut batch = Conversation::start(shelf(home).arg("batch").args(["--actor", "robot"]));
    for name in ["Relay Ω", "Fuse", "Motor"] {
        let answer = batch.ask(&batch_line(
            "item_add",
            json!({"name": name}),
            name.split(' ').next().unwrap(),
        ));
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(answer["result"]["name"], name);
        assert_eq!(answer["result"]["added_by"], "robot");
    }
    let fuse = batch.ask(&batch_line("item_add", json!({"name": "Fuse"}), "Fuse"));
    assert_eq!(fuse["result"]["replayed"], true);
    // The key can be in the input.
    let input = json!({"name": "Fuse", "idempotency_key": "Fuse"});
    let again = batch.ask(&json!({"op": "item_add", "input": input}));
    assert_eq!(again["result"]["replayed"], true);
    assert!(batch.close().success());
    assert_eq!(count(home), 3);
}

#[test]
fn a_bad_line_gets_an_error_and_changes_nothing_else() {
    let test = TestHome::new();
    let home = test.path();
    let lines: [Line; 13] = {
        let malformed = Some(("invalid_input", Some("line")));
        [
            (br#"{"op": "item_add", "input": {"name": "First"}}"#, None),
            (b"{\"op\": ", malformed),
            (b"{\"op\": \"\xff\"}", malformed),
            (b"", malformed),
            (br#"["item_count", {}]"#, malformed),
            (br#"{"op": "item_count", "actor": "me"}"#, malformed),
            (br#"{"op": "item_count", "input": []}"#, malformed),
            (br#"{"input": {}}"#, malformed),
            (br#"{"op": "item_ad"}"#, Some(("unknown_op", None))),
            (
                br#"{"op": "item_get"}"#,
                Some(("invalid_input", Some("item_id"))),
            ),
            (
                br#"{"op": "item_add", "input": {"name": "First"}}"#,
                Some(("conflict", None)),
            ),
            (br#"{"op": "item_add", "input": {"name": "Second"}}"#, None),
            // The last line has no newline and still counts.
            (br#"{"op": "item_count"}"#, None),
        ]
    };
    let input = lines.map(|(line, _)| line).join(&b'\n');
    let outcome = run_with_stdin(home, &["batch"], &input);
    assert_eq!((outcome.exit, outcome.stderr.as_str()), (0, ""));
    let answers = answers(&outcome.stdout);
    assert_eq!(answers.len(), lines.len());
    for (answer, (_, expected)) in answers.iter().zip(lines) {
        match expected {
            None => assert_eq!(answer["ok"], true, "{answer}"),
            Some((code, field)) => {
                assert_eq!(answer["ok"], false, "{answer}");
                assert_eq!(answer["error"]["code"], code, "{answer}");
                let named = answer["error"]["details"]["field"].as_str();
                assert_eq!(named, field, "{answer}");
            }
        }
    }
    assert_eq!(answers[12]["result"]["items"], 2);
}

#[test]
fn the_store_is_created_by_the_first_call_of_a_known_operation() {
    let test = TestHome::new();
    let home = test.path().join("none");
    let empty = run_with_stdin(&home, &["batch"], b"");
    assert_eq!((empty.exit, empty.stdout.as_str()), (0, ""));

    let outcome = run_with_stdin(&home, &["batch"], b"nonsense\n{\"op\": \"add_item\"}\n");
    assert_eq!(outcome.exit, 0);
    let answers = answers(&outcome.stdout);
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0]["error"]["code"], "invalid_input");
    assert_eq!(answers[1]["error"]["code"], "unknown_op");
    let hint = answers[1]["error"]["hint"].as_str().unwrap();
    assert!(hint.contains("`item_add`"), "{hint}");
    assert!(!home.exists());
}

#[test]
fn an_unusable_store_is_the_error_of_each_line() {
    let test = TestHome::new();
    let database = test.path().join("shelf.db");
    std::fs::write(&database, "this is no database, but a text of some length").unwrap();
    let mut batch = batch(test.path());
    for _ in 0..2 {
        let answer = batch.ask(&json!({"op": "item_count"}));
        assert_eq!(answer["error"]["code"], "store", "{answer}");
    }
    // The next line tries to open the store again.
    std::fs::remove_file(&database).unwrap();
    assert_eq!(batch.ask(&json!({"op": "item_count"}))["ok"], true);
    assert!(batch.close().success());
}

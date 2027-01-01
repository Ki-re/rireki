//! Several processes on one store.
#![cfg(test)]
#![cfg(all(feature = "cli", feature = "testkit"))]

mod common;

use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use dodai::testkit::TestHome;
use dodai::testkit::process::{Conversation, wait};
use serde_json::{Value, json};

use common::{add, batch, batch_line, count, run, shelf};

const PROCESSES: usize = 4;

/// Starts the processes, then gives each its line at the same time. The answers are in order.
fn race(home: &Path, line: impl Fn(usize) -> Value) -> Vec<Value> {
    let mut batches: Vec<_> = (0..PROCESSES).map(|_| batch(home)).collect();
    // An answer to a malformed line proves that the process runs and has opened no store.
    for batch in &mut batches {
        batch.send_line("ready?");
    }
    for batch in &batches {
        assert_eq!(batch.receive()["ok"], false);
    }
    for (index, batch) in batches.iter_mut().enumerate() {
        batch.send(&line(index));
    }
    let answers = batches.iter().map(Conversation::receive).collect();
    for batch in batches {
        assert!(batch.close().success());
    }
    answers
}

#[test]
fn processes_create_the_store_together() {
    let test = TestHome::new();
    let home = test.path().join("new");
    let answers = race(&home, |index| {
        let name = format!("Item {index}");
        batch_line("item_add", json!({"name": name}), &name)
    });
    assert!(
        answers.iter().all(|answer| answer["ok"] == true),
        "{answers:?}"
    );
    assert_eq!(count(&home), PROCESSES as u64);
}

#[test]
fn one_key_from_every_process_has_one_effect() {
    let test = TestHome::new();
    let home = test.path();
    let id = add(home, "Nail", 9);
    let answers = race(home, |_| {
        batch_line("item_take", json!({"item_id": id, "count": 5}), "k")
    });
    assert!(
        answers.iter().all(|answer| answer["result"]["left"] == 4),
        "{answers:?}"
    );
    let replayed = answers.iter().filter(|a| a["result"]["replayed"] == true);
    assert_eq!(replayed.count(), PROCESSES - 1);
}

#[test]
fn racing_takes_never_take_more_than_there_is() {
    let test = TestHome::new();
    let home = test.path();
    let id = add(home, "Nail", 11);
    // Three times 3 fit into 11.
    let answers = race(home, |index| {
        let input = json!({"item_id": id, "count": 3});
        batch_line("item_take", input, &index.to_string())
    });
    let lost: Vec<_> = answers.iter().filter(|a| a["ok"] == false).collect();
    assert_eq!(lost.len(), 1, "{answers:?}");
    assert_eq!(lost[0]["error"]["code"], "conflict");
    let item = run(home, &["item_get", &format!("item_id={id}")]).json();
    assert_eq!(item["count"], 2);
}

#[test]
fn short_lived_processes_lose_no_write() {
    const CALLS: usize = 5;
    let test = TestHome::new();
    let home = test.path();
    thread::scope(|scope| {
        for thread in 0..PROCESSES {
            scope.spawn(move || {
                for call in 0..CALLS {
                    let name = format!("name={thread}/{call}");
                    run(home, &["item_add", &name]).json();
                }
            });
        }
    });
    assert_eq!(count(home), (PROCESSES * CALLS) as u64);
}

#[test]
fn a_killed_process_leaves_a_usable_store() {
    const LINES: usize = 40;
    const ACKNOWLEDGED: usize = 5;
    let test = TestHome::new();
    let home = test.path();
    let line = |index: usize| {
        let name = index.to_string();
        batch_line("item_add", json!({"name": name}), &name)
    };
    let mut first = batch(home);
    for index in 0..LINES {
        first.send(&line(index));
    }
    for _ in 0..ACKNOWLEDGED {
        assert_eq!(first.receive()["ok"], true);
    }
    first.kill();
    let kept = count(home);
    assert!(
        (ACKNOWLEDGED as u64..=LINES as u64).contains(&kept),
        "{kept}"
    );

    // Whoever does not know what was done sends everything again.
    let mut second = batch(home);
    for index in 0..LINES {
        let answer = second.ask(&line(index));
        let is_replayed = answer["result"]["replayed"] == true;
        assert_eq!(is_replayed, (index as u64) < kept, "{index}: {answer}");
    }
    assert!(second.close().success());
    assert_eq!(count(home), LINES as u64);
}

#[test]
fn a_child_that_hangs_is_stopped_and_reported() {
    let test = TestHome::new();
    // The server waits for input as long as its stdin is open.
    let mut child = shelf(test.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let limit = Duration::from_millis(200);
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wait(&mut child, limit)));
    let panic = panic.unwrap_err();
    let message = panic.downcast_ref::<String>().unwrap();
    assert_eq!(
        message,
        "the process did not exit within 200ms and was stopped"
    );
    assert!(!child.try_wait().unwrap().unwrap().success());
}

#[test]
#[ignore = "the child of the next test, which never reads its input"]
fn sleeper() {
    thread::sleep(Duration::from_secs(3));
}

#[test]
fn a_child_that_does_not_read_blocks_no_send() {
    let mut command = Command::new(std::env::current_exe().unwrap());
    let command = command.args(["--exact", "sleeper", "--ignored"]);
    let mut conversation = Conversation::start(command);
    // More than any pipe holds.
    conversation.send_bytes(&vec![b' '; 8 * 1024 * 1024]);
    conversation.kill();
}

//! The real binary: the command line, MCP, and a process that dies at the worst moment.
#![cfg(test)]

use std::path::Path;
use std::process::{Command, Stdio};

use dodai::testkit::TestHome;
use dodai::testkit::process::{Conversation, collect, finish, finish_with_stdin};
use serde_json::{Value, json};

fn rireki(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rireki"));
    command
        .env("RIREKI_HOME", home)
        .env_remove("RIREKI_ACTOR")
        .stdin(Stdio::null());
    command
}

#[track_caller]
fn call(home: &Path, op: &str, input: &Value, key: Option<&str>) -> Value {
    let mut command = rireki(home);
    command.args([op, "--json", "-"]);
    if let Some(key) = key {
        command.args(["--idempotency-key", key]);
    }
    finish_with_stdin(&mut command, input.to_string().as_bytes()).json()
}

fn id(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn listing(home: &Path) -> String {
    let ad = json!({"title": "Lighthouse keeper", "employer": "Example Coast",
        "url": "https://example.com/jobs/1?utm_source=x"});
    id(&call(home, "listing_add", &ad, None)["listing_id"])
}

/// A claim with an approval: the application and the approval.
fn approved(home: &Path) -> (String, String) {
    let input = json!({"listing_id": listing(home)});
    let application = id(&call(home, "application_begin", &input, Some("b"))["application_id"]);
    let input = json!({"application_id": application, "payload": {"note": "profile only"}});
    let preparation = id(&call(home, "application_prepare", &input, Some("p"))["preparation_id"]);
    let input = json!({"preparation_id": preparation, "approved_by": "Kim Example",
        "quote": "yes"});
    let approval = id(&call(home, "application_approve", &input, Some("a"))["approval_id"]);
    (application, approval)
}

#[test]
fn an_ad_is_found_by_its_address_on_the_command_line() {
    let home = TestHome::new();
    listing(home.path());
    let url = "url=https://www.example.com/jobs/1/";
    let found = finish(rireki(home.path()).args(["job_find", url])).json();
    assert_eq!(found["jobs"][0]["title"], "Lighthouse keeper");
    assert_eq!(found["jobs"][0]["status"], "open");
}

#[test]
fn of_eight_processes_one_gets_the_claim() {
    let home = TestHome::new();
    let listing = listing(home.path());
    let processes: Vec<_> = (0..8)
        .map(|index| {
            let (key, listing) = (format!("k{index}"), format!("listing_id={listing}"));
            rireki(home.path())
                .args(["application_begin", &listing, "--idempotency-key", &key])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut won = 0;
    for outcome in processes.into_iter().map(collect) {
        if outcome.exit == 0 {
            won += 1;
        } else {
            outcome.error(4, "already_applied");
        }
    }
    assert_eq!(won, 1);
}

#[test]
fn a_session_killed_after_the_start_of_a_send_leaves_it_unconfirmed() {
    let home = TestHome::new();
    let (application, approval) = approved(home.path());
    let mut session = Conversation::start(rireki(home.path()).arg("batch"));
    let start = json!({"application_id": application, "approval_id": approval});
    let answer = session.ask(&json!({"op": "application_send_start", "input": start}));
    assert_eq!(answer["ok"], true, "{answer}");
    session.kill();

    // The next session does not know what happened. It is told not to send.
    let again = finish_with_stdin(
        rireki(home.path()).args(["application_send_start", "--json", "-"]),
        start.to_string().as_bytes(),
    );
    let error = again.error(4, "unconfirmed");
    assert!(error["hint"].as_str().unwrap().contains("Check the site"));
    let list = call(home.path(), "application_list", &json!({}), None);
    let attempt = &list["applications"][0]["attempts"][0]["attempt_id"];
    assert_eq!(*attempt, answer["result"]["attempt_id"]);
    let input = json!({"attempt_id": attempt, "result": "submitted", "evidence": "mail"});
    let output = call(home.path(), "application_resolve", &input, None);
    assert_eq!(output["state"], "submitted");
}

#[test]
fn an_agent_sees_the_rule_and_the_refusals_over_mcp() {
    let home = TestHome::new();
    let listing = listing(home.path());
    let mut mcp = Conversation::start(rireki(home.path()).arg("mcp"));
    let mut ask = |method: &str, params: Value| {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        mcp.ask(&message)["result"].take()
    };
    let hello = ask(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "some-agent", "version": "1"}}),
    );
    let instructions = hello["instructions"].as_str().unwrap();
    assert!(instructions.starts_with("Before applying to any job, call `job_find`"));
    assert_eq!(hello["serverInfo"]["name"], "rireki");
    let tools = ask("tools/list", json!({}));
    assert_eq!(tools["tools"].as_array().unwrap().len(), 25);

    let mut begin = |key: &str| {
        let arguments = json!({"listing_id": listing, "idempotency_key": key});
        let result = ask(
            "tools/call",
            json!({"name": "application_begin", "arguments": arguments}),
        );
        let text = result["content"][0]["text"].as_str().unwrap();
        let answer: Value = serde_json::from_str(text).unwrap();
        (result["isError"] == true, answer)
    };
    assert!(!begin("1").0);
    let (is_error, error) = begin("2");
    assert!(is_error);
    assert_eq!(error["code"], "already_applied");
    assert_eq!(error["details"]["applications"][0]["actor"], "some-agent");
    assert!(error["hint"].as_str().unwrap().contains("Do not apply"));
}

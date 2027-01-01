//! What needs attention, and when.

use serde_json::{Value, json};

use crate::support::Store;

/// The day so many days from now.
fn day(store: &Store, days: i32) -> String {
    let connection = store.rireki.database().connection();
    let sql = "SELECT date('now', ?1 || ' days')";
    connection.query_row(sql, [days], |row| row.get(0)).unwrap()
}

fn titles(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| {
            let job = item.get("job").unwrap_or(item);
            job["title"].as_str().unwrap()
        })
        .collect()
}

#[test]
fn jobs_that_close_soon_are_listed_until_something_was_sent() {
    let store = Store::new();
    let closing = |name: &str, days: i32| {
        store.ad(
            json!({"title": name, "employer": name, "closes_on": day(&store, days),
            "url": format!("https://jobs.example.com/{name}")}),
        )
    };
    closing("Yesterday", -1);
    closing("Week", 7);
    closing("Later", 8);
    let today = closing("Today", 0);
    let claimed = closing("Claimed", 2);
    let sent = closing("Sent", 3);
    let skipped = closing("Skipped", 4);
    let dropped = closing("Dropped", 1);
    store.begin(&claimed.listing);
    store.begin(&dropped.listing);
    store.apply(&sent.listing);
    for job in [skipped.job, dropped.job] {
        let input = json!({"job_id": job, "disposition": "skipped", "skip_reason": "far"});
        store.ok("job_update", input);
    }
    // Of two ads of a job, the one that closes first counts.
    store.ad(
        json!({"title": "Today", "url": "https://jobs.example.com/again",
        "closes_on": day(&store, 5), "job_id": today.job, "basis": "stated"}),
    );

    let output = store.ok("attention_list", json!({}));
    assert_eq!(titles(&output["closing"]), ["Today", "Claimed", "Week"]);
    assert_eq!(output["closing_total"], 3);
    assert_eq!(output["closing"][0]["listing_id"], json!(today.listing));
    assert_eq!(output["closing"][0]["begin_refusal"], Value::Null);
    assert_eq!(output["closing"][1]["begin_refusal"], "already_applied");
    assert_eq!(titles(&output["unfinished"]), ["Claimed", "Dropped"]);

    let output = store.ok(
        "attention_list",
        json!({"closing_within_days": 8, "limit": 1}),
    );
    assert_eq!(titles(&output["closing"]), ["Today"]);
    assert_eq!(output["closing_total"], 4);
    let output = store.ok("attention_list", json!({"closing_within_days": 0}));
    assert_eq!(titles(&output["closing"]), ["Today"]);
}

#[test]
fn a_look_alike_of_an_application_is_listed_with_its_refusal() {
    let store = Store::new();
    let sent = store.ad(
        json!({"title": "Baker", "employer": "Example", "city": "Vigo",
        "url": "https://example.com/1"}),
    );
    store.apply(&sent.listing);
    store.ad(
        json!({"title": "Baker", "advertiser": "Hire Co", "city": "Vigo",
        "url": "https://example.org/1", "closes_on": day(&store, 1)}),
    );
    let output = store.ok("attention_list", json!({}));
    assert_eq!(output["closing"][0]["begin_refusal"], "possible_duplicate");
}

#[test]
fn an_application_is_silent_from_its_last_news() {
    let store = Store::new();
    let past = |name: &str, days: i32, result: Value, result_days: i32| {
        let ad = store.plain_ad(name);
        let mut application = json!({"state": "submitted", "evidence": "a mail",
            "on": day(&store, days)});
        if !result.is_null() {
            application["result"] = result;
            application["result_on"] = json!(day(&store, result_days));
        }
        store.ok(
            "application_record",
            json!({"listing_id": ad.listing, "application": application}),
        );
    };
    past("owl", -14, Value::Null, 0);
    past("fox", -13, Value::Null, 0);
    past("elk", -40, json!("viewed"), -20);
    past("bee", -40, json!("interview"), -2);
    past("ant", -40, json!("rejected"), -30);
    // An interview that is still to come.
    past("cat", -40, json!("interview"), 3);
    let output = store.ok("attention_list", json!({}));
    assert_eq!(titles(&output["silent"]), ["elk keeper", "owl keeper"]);
    assert_eq!(output["silent"][0]["since"], day(&store, -20));
    assert_eq!(output["silent_total"], 2);
    assert_eq!(output["unfinished_total"], 0);
    let output = store.ok("attention_list", json!({"silent_for_days": 2}));
    assert_eq!(output["silent_total"], 4);
}

#[test]
fn a_send_without_an_answer_is_unfinished_and_not_silent() {
    let store = Store::new();
    let (application, attempt) = store.send(&store.plain_ad("owl").listing);
    let output = store.ok("attention_list", json!({"silent_for_days": 0}));
    let found = &output["unfinished"][0]["application"];
    assert_eq!(found["application_id"], json!(application));
    assert_eq!(found["unconfirmed_attempt_ids"], json!([attempt]));
    assert_eq!(output["silent"], json!([]));
    for field in ["closing_within_days", "silent_for_days"] {
        store.fails("attention_list", json!({field: 366}), "invalid_input");
    }
}

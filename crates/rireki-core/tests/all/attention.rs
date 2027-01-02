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

#[test]
fn a_meeting_is_listed_until_its_day_has_passed() {
    let store = Store::new();
    let sent = |name: &str| store.apply(&store.plain_ad(name).listing);
    let record = |application: &str, result: &str, days: i32, note: &str| {
        store.ok(
            "application_outcome",
            json!({"application_id": application, "result": result,
            "on": day(&store, days), "note": note}),
        );
    };
    let (owl, fox, elk) = (sent("owl"), sent("fox"), sent("elk"));
    record(&owl, "interview", 6, "at 10:00");
    record(&fox, "screening", 0, "");
    record(&fox, "interview", -1, "");
    record(&elk, "interview", 3, "");
    record(&elk, "rejected", 0, "");

    let output = store.ok("attention_list", json!({}));
    assert_eq!(titles(&output["upcoming"]), ["fox keeper", "owl keeper"]);
    assert_eq!(output["upcoming_total"], 2);
    let next = &output["upcoming"][1];
    assert_eq!(
        (&next["on"], &next["note"], &next["result"]),
        (
            &json!(day(&store, 6)),
            &json!("at 10:00"),
            &json!("interview")
        )
    );
    // A second one does not hide the first.
    record(&owl, "interview", 9, "");
    let output = store.ok("attention_list", json!({"limit": 1}));
    assert_eq!(output["upcoming_total"], 3);
    assert_eq!(titles(&output["upcoming"]), ["fox keeper"]);
}

#[test]
fn a_meeting_that_was_moved_no_longer_counts_on_its_old_day() {
    let store = Store::new();
    let owl = store.apply(&store.plain_ad("owl").listing);
    let meet = |on: Option<i32>, moved_from: Option<i32>| {
        let day = |days: Option<i32>| days.map(|days| day(&store, days));
        json!({"application_id": owl, "result": "interview", "on": day(on),
            "moved_from": day(moved_from)})
    };
    let days = || -> Vec<Value> {
        let output = store.ok("attention_list", json!({}));
        let list = output["upcoming"].as_array().unwrap().clone();
        list.iter().map(|item| item["on"].clone()).collect()
    };
    let wait = || std::thread::sleep(std::time::Duration::from_millis(5));
    store.ok("application_outcome", meet(Some(20), None));
    wait();
    // Moved to a day that has passed by now.
    store.ok("application_outcome", meet(Some(-1), Some(20)));
    assert_eq!(days(), [Value::Null; 0]);
    wait();
    // And back to the first one.
    store.ok("application_outcome", meet(Some(20), Some(-1)));
    assert_eq!(days(), [json!(day(&store, 20))]);
    wait();
    store.ok("application_outcome", meet(None, Some(20)));
    assert_eq!(days(), [Value::Null; 0]);

    let error = store.fails("application_outcome", meet(None, Some(3)), "invalid_input");
    assert_eq!(json!(error)["details"]["field"], "moved_from");
    let mut input = meet(None, Some(20));
    input["result"] = json!("viewed");
    store.fails("application_outcome", input, "invalid_input");
}

#[test]
fn an_open_job_that_waits_for_a_comparison_is_listed() {
    let store = Store::new();
    let ad = |employer: Option<&str>, url: &str| {
        store.ad(
            json!({"title": "Baker", "employer": employer, "advertiser": "Hire Co",
            "city": "Vigo", "url": format!("https://example.com/{url}")}),
        )
    };
    let sent = ad(Some("Example"), "1");
    let (copy, skipped) = (ad(None, "2"), ad(None, "3"));
    store.plain_ad("owl");
    let list = || store.ok("attention_list", json!({}));
    // Nothing was sent yet, so nothing is in the way.
    assert_eq!(list()["unclear_total"], 0);
    store.apply(&sent.listing);
    store.ok(
        "job_update",
        json!({"job_id": skipped.job, "disposition": "skipped", "skip_reason": "far"}),
    );
    let output = list();
    assert_eq!(output["unclear_total"], 1);
    assert_eq!(output["unclear"][0]["job"]["job_id"], json!(copy.job));
    assert_eq!(output["unclear"][0]["same_as"], json!([sent.job]));
    let input = json!({"listing_id": copy.listing});
    store.fails("application_begin", input, "possible_duplicate");
    store.ok(
        "job_mark_distinct",
        json!({"job_id": copy.job, "other_job_id": sent.job, "reason": "other shop"}),
    );
    assert_eq!(list()["unclear_total"], 0);
}

#[test]
fn only_a_meeting_can_be_in_the_future() {
    let store = Store::new();
    let owl = store.apply(&store.plain_ad("owl").listing);
    let outcome = |result: &str, days: i32| {
        json!({"application_id": owl, "result": result,
        "on": day(&store, days)})
    };
    for (result, days) in [("viewed", 2), ("rejected", 2), ("interview", 367)] {
        let error = store.fails(
            "application_outcome",
            outcome(result, days),
            "invalid_input",
        );
        assert_eq!(json!(error)["details"]["field"], "on");
    }
    // East of the store's clock it is tomorrow already.
    store.ok("application_outcome", outcome("viewed", 1));
    store.ok("application_outcome", outcome("interview", 300));

    let fox = store.plain_ad("fox");
    let past = |on: i32, result: &str, result_on: i32| {
        json!({"state": "submitted", "evidence": "a mail",
        "on": day(&store, on), "result": result, "result_on": day(&store, result_on)})
    };
    for (application, field) in [
        (past(2, "viewed", 0), "on"),
        (past(-5, "viewed", 2), "result_on"),
    ] {
        let input = json!({"listing_id": fox.listing, "application": application});
        let error = store.fails("application_record", input, "invalid_input");
        assert_eq!(json!(error)["details"]["field"], field);
        let listing = json!({"title": "Elk", "url": "https://example.com/elk"});
        let rows = json!({"rows": [{"listing": listing, "application": application}]});
        assert_eq!(
            store.ok("import", rows)["failed"].as_array().unwrap().len(),
            1
        );
    }
    let input = json!({"listing_id": fox.listing, "application": past(-5, "interview", 4)});
    store.ok("application_record", input);
}

#[test]
fn a_claim_warns_when_the_ad_has_closed() {
    let store = Store::new();
    for (name, closes_on, expected) in [
        ("owl", json!(day(&store, -1)), json!(["ad_closed"])),
        ("fox", json!(day(&store, 0)), json!([])),
        ("elk", Value::Null, json!([])),
    ] {
        let ad = store.ad(
            json!({"title": name, "employer": name, "closes_on": closes_on,
            "url": format!("https://jobs.example.com/{name}")}),
        );
        let output = store.ok("application_begin", json!({"listing_id": ad.listing}));
        assert_eq!(output["warnings"], expected, "{name}");
    }
}

#[test]
fn a_list_of_applications_says_which_states_it_looked_at() {
    let store = Store::new();
    store.apply(&store.plain_ad("owl").listing);
    let output = store.ok("application_list", json!({}));
    assert_eq!(output["total"], 0);
    assert_eq!(output["states"], json!(["claimed", "unconfirmed"]));
    let output = store.ok("application_list", json!({"state": "submitted"}));
    assert_eq!(
        (&output["total"], &output["states"]),
        (&json!(1), &json!(["submitted"]))
    );
}

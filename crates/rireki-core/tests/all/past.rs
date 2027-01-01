//! Applications that happened outside, and the import.

use serde_json::{Value, json};

use crate::support::{Store, not_submitted, submitted, text};

fn row(number: u32, application: Value) -> Value {
    json!({
        "listing": {"title": format!("Role {number}"), "employer": format!("Employer {number}"),
            "url": format!("https://example.com/{number}")},
        "application": application,
    })
}

#[test]
fn a_dry_run_reports_and_changes_nothing() {
    let store = Store::new();
    let rows = json!([
        row(1, Value::Null),
        row(2, json!({"state": "submitted", "evidence": "applied list", "on": "2026-03-01"})),
        {"listing": {"title": "Salary estimate for bakers"}},
    ]);
    let before = store.snapshot();
    let dry = store.ok("import", json!({"rows": rows, "dry_run": true}));
    assert_eq!(store.snapshot(), before);
    assert_eq!(dry["listings_added"], 2);
    assert_eq!(dry["applications_added"], 1);
    assert_eq!(dry["failed"][0]["row"], 2);
    assert_eq!(dry["failed"][0]["error"]["code"], "invalid_input");

    let real = store.ok("import", json!({"rows": rows}));
    assert_eq!(real["listings_added"], 2);
    let first = store.snapshot();
    let again = store.ok("import", json!({"rows": rows}));
    assert_eq!(
        (&again["listings_added"], &again["listings_known"]),
        (&json!(0), &json!(2))
    );
    assert_eq!(again["applications_unchanged"], 1);
    assert_eq!(store.snapshot(), first);
}

#[test]
fn a_failed_row_leaves_nothing_behind() {
    let store = Store::new();
    // The ad is fine and its application is not.
    let rows = json!([row(1, json!({"state": "submitted"})), row(2, Value::Null)]);
    let output = store.ok("import", json!({"rows": rows}));
    assert_eq!(output["failed"][0]["error"]["details"]["field"], "evidence");
    let found = store.ok("job_find", json!({}));
    assert_eq!(found["total"], 1);
    assert_eq!(found["jobs"][0]["title"], "Role 2");
}

#[test]
fn an_import_reports_duplicates_and_joins_nothing() {
    let store = Store::new();
    let pay = json!({"min": 1, "max": 2, "currency": "EUR", "period": "hour"});
    let rows = json!([
        {"listing": {"title": "Baker", "employer": "Example", "url": "https://a.example.com/1",
            "pay": pay}},
        {"listing": {"title": "Baker", "advertiser": "Hire Co", "url": "https://b.example.com/1",
            "pay": pay}},
    ]);
    let output = store.ok("import", json!({"rows": rows}));
    assert_eq!(output["possible_duplicates"][1]["row"], 1);
    let rules = &output["possible_duplicates"][1]["candidates"][0]["rules"];
    assert_eq!(*rules, json!(["pay_title"]));
    assert_eq!(store.ok("job_find", json!({}))["total"], 2);
}

#[test]
fn every_past_application_blocks_until_it_is_settled() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let past = |key: &str| {
        let past = json!({"state": "unconfirmed", "history_key": key});
        let record = json!({"listing_id": ad.listing, "application": past});
        text(&store.ok("application_record", record)["application_id"])
    };
    let (first, second) = (past("a"), past("b"));
    assert_ne!(first, second);
    let begin = json!({"listing_id": ad.listing});
    let error = store.fails("application_begin", begin.clone(), "unconfirmed");
    let applications = error.details()["applications"].as_array().unwrap().clone();
    let attempts: Vec<_> = applications
        .iter()
        .map(|a| text(&a["unconfirmed_attempt_ids"][0]))
        .collect();
    assert_eq!(attempts.len(), 2);
    // A new session settles what it did not send.
    let output = store.ok("application_resolve", not_submitted(&attempts[0]));
    assert_eq!(output["state"], "abandoned");
    store.fails("application_begin", begin.clone(), "unconfirmed");
    store.ok("application_resolve", not_submitted(&attempts[1]));
    store.ok("application_begin", begin);
}

#[test]
fn stronger_evidence_is_taken_in_and_weaker_is_not() {
    let store = Store::new();
    let unknown = json!([row(1, json!({"state": "unconfirmed", "history_key": "h"}))]);
    let sent = json!([row(
        1,
        json!({"state": "submitted", "history_key": "h",
        "evidence": "mail", "result": "rejected", "result_on": "2026-04-01"})
    )]);
    store.ok("import", json!({"rows": unknown}));
    let job = text(&store.ok("job_find", json!({}))["jobs"][0]["job_id"]);
    assert_eq!(store.status(&job), "unconfirmed");

    // Settled as not sent, seen again as unknown: nothing changes.
    let view = store.ok("application_list", json!({}));
    let attempt = text(&view["applications"][0]["attempts"][0]["attempt_id"]);
    store.ok("application_resolve", not_submitted(&attempt));
    let output = store.ok("import", json!({"rows": unknown}));
    assert_eq!(output["applications_unchanged"], 1);
    assert_eq!(store.status(&job), "open");

    // Seen as sent: it was.
    let output = store.ok("import", json!({"rows": sent}));
    assert_eq!(output["applications_updated"], 1);
    assert_eq!(store.status(&job), "submitted");
    let output = store.ok("import", json!({"rows": unknown}));
    assert_eq!(output["applications_unchanged"], 1);
    assert_eq!(store.status(&job), "submitted");

    // A correction made here survives the next import.
    let view = store.ok("application_list", json!({"state": "submitted"}));
    let application = text(&view["applications"][0]["application_id"]);
    store.outcome(&application, "interview");
    let before = store.snapshot();
    let output = store.ok("import", json!({"rows": sent}));
    assert_eq!(output["applications_unchanged"], 1);
    assert_eq!(store.snapshot(), before);
}

#[test]
fn a_past_application_ends_a_claim_and_not_a_running_send() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let record = |key: &str| {
        json!({"listing_id": ad.listing, "application":
            {"state": "submitted", "evidence": "mail", "history_key": key}})
    };
    let application = store.begin(&ad.listing);
    let approval = store.approve(&store.prepare(&application));
    let output = store.ok("application_record", record("a"));
    assert_eq!(output["abandoned_claims"], json!([application]));
    let start = json!({"application_id": application, "approval_id": approval});
    store.fails("application_send_start", start, "wrong_state");

    let fox = store.plain_ad("fox");
    let (running, attempt) = store.send(&fox.listing);
    let past = json!({"state": "submitted", "evidence": "mail"});
    let record = json!({"listing_id": fox.listing, "application": past});
    let output = store.ok("application_record", record);
    assert_eq!(output["abandoned_claims"], json!([]));
    assert_eq!(store.status(&fox.job), "unconfirmed");
    // The send did not go out. Its claim is back, and the past one stops another send.
    let output = store.ok("application_resolve", not_submitted(&attempt));
    assert_eq!(output["state"], "claimed");
    let approval = store.approve(&store.prepare(&running));
    let start = json!({"application_id": running, "approval_id": approval});
    store.fails("application_send_start", start, "already_applied");
}

#[test]
fn a_past_unknown_does_not_freeze_links() {
    let store = Store::new();
    let (owl, fox) = (store.plain_ad("owl"), store.plain_ad("fox"));
    let record = json!({"listing_id": owl.listing, "application": {"state": "unconfirmed"}});
    store.ok("application_record", record);
    let input = json!({"listing_id": owl.listing, "job_id": fox.job, "basis": "stated",
        "note": "x"});
    store.ok("listing_move", input);
    store.fails(
        "application_begin",
        json!({"listing_id": fox.listing}),
        "unconfirmed",
    );
}

#[test]
fn a_past_rejection_allows_another_try_with_a_reason() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let record = json!({"listing_id": ad.listing, "application":
        {"state": "submitted", "evidence": "mail", "result": "rejected"}});
    store.ok("application_record", record);
    let begin = json!({"listing_id": ad.listing});
    store.fails("application_begin", begin, "already_applied");
    let begin = json!({"listing_id": ad.listing, "reapply_reason": "a year later"});
    let application = text(&store.ok("application_begin", begin)["application_id"]);
    let approval = store.approve(&store.prepare(&application));
    let attempt = store.start(&application, &approval);
    store.ok("application_resolve", submitted(&attempt));
}

#[test]
fn a_result_shows_that_it_was_sent() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let record = json!({"listing_id": ad.listing, "application":
        {"state": "unconfirmed", "result": "rejected"}});
    store.fails("application_record", record, "invalid_input");
    for rows in [json!([]), json!(vec![row(1, Value::Null); 501])] {
        store.fails("import", json!({"rows": rows}), "invalid_input");
    }
}

#[test]
fn a_history_key_of_another_job_is_refused() {
    let store = Store::new();
    let past = |state: &str| json!({"state": state, "evidence": "seen", "history_key": "1"});
    let output = store.ok(
        "import",
        json!({"rows": [row(1, past("submitted")), row(2, past("submitted"))]}),
    );
    assert_eq!(output["applications_added"], 1);
    assert_eq!(output["failed"][0]["row"], 1);
    assert_eq!(
        output["failed"][0]["error"]["details"]["reason"],
        "history_key_used"
    );
    let ad = store.plain_ad("owl");
    let input = json!({"listing_id": ad.listing, "application": past("submitted")});
    store.fails("application_record", input, "conflict");
    assert_eq!(store.status(&ad.job), "open");
}

#[test]
fn an_import_keeps_ads_with_two_ids_apart() {
    let store = Store::new();
    let row = |id: Value| {
        json!({"listing": {"title": "Baker", "url": "https://list.example.com/all",
            "external_id": id}, "application": {"state": "submitted", "evidence": "seen"}})
    };
    let rows = json!([row(Value::Null), row("X".into()), row("Y".into())]);
    let output = store.ok("import", json!({"rows": rows}));
    assert_eq!(output["listings_added"], 2);
    assert_eq!(output["applications_added"], 2);
}

#[test]
fn a_past_application_of_the_wrong_ad_is_taken_back() {
    let store = Store::new();
    let (owl, fox) = (store.plain_ad("owl"), store.plain_ad("fox"));
    let record = |listing: &str| {
        json!({"listing_id": listing, "application":
            {"state": "submitted", "evidence": "seen", "history_key": "k"}})
    };
    let wrong = store.ok("application_record", record(&owl.listing));
    store.fails("application_record", record(&fox.listing), "conflict");
    let input = json!({"job_id": owl.job});
    let job = store.ok("job_get", input);
    let attempt = text(&job["applications"][0]["attempts"][0]["attempt_id"]);
    store.ok("application_resolve", not_submitted(&attempt));
    assert_eq!(store.status(&owl.job), "open");
    let right = store.ok("application_record", record(&fox.listing));
    assert_eq!(right["action"], "added");
    assert_ne!(right["application_id"], wrong["application_id"]);
    assert_eq!(store.status(&fox.job), "submitted");
    store.fails("application_record", record(&owl.listing), "conflict");
}

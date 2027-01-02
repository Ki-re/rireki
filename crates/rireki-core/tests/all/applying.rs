//! The claim, the send and what comes back.

use dodai::CallMeta;
use rireki_core::open;
use serde_json::{Value, json};

use crate::support::{Store, approval, not_submitted, submitted, text};

#[test]
fn an_application_from_claim_to_answer() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    assert_eq!(store.status(&ad.job), "open");
    let application = store.begin(&ad.listing);
    assert_eq!(store.status(&ad.job), "claimed");
    let preparation = store.prepare(&application);
    let approval = store.approve(&preparation);
    let attempt = store.start(&application, &approval);
    assert_eq!(store.status(&ad.job), "unconfirmed");
    store.ok("application_resolve", submitted(&attempt));
    assert_eq!(store.status(&ad.job), "submitted");
    store.outcome(&application, "interview");

    let job = store.ok("job_get", json!({"job_id": ad.job}));
    let view = &job["applications"][0];
    assert_eq!(view["outcomes"][0]["result"], "interview");
    let payload = &view["attempts"][0]["payload"];
    assert_eq!(payload["note"], "the profile of the site");
    let kinds: Vec<_> = job["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| text(&event["kind"]))
        .collect();
    assert_eq!(
        kinds,
        [
            "listing_added",
            "application_begun",
            "application_prepared",
            "application_approved",
            "send_started",
            "attempt_resolved",
            "outcome_recorded"
        ]
    );
    assert!(job["history"][0]["actor"] == "tester");
}

#[test]
fn a_job_with_an_application_is_refused_in_every_state() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let again = || json!({"listing_id": ad.listing});
    let reapply = || json!({"listing_id": ad.listing, "reapply_reason": "please"});

    let application = store.begin(&ad.listing);
    let error = store.fails("application_begin", again(), "already_applied");
    assert_eq!(error.details()["applications"][0]["state"], "claimed");
    store.fails("application_begin", reapply(), "already_applied");

    let approval = store.approve(&store.prepare(&application));
    let attempt = store.start(&application, &approval);
    let error = store.fails("application_begin", again(), "unconfirmed");
    let ids = &error.details()["applications"][0]["unconfirmed_attempt_ids"];
    assert_eq!(*ids, json!([attempt]));
    store.fails("application_begin", reapply(), "unconfirmed");

    store.ok("application_resolve", submitted(&attempt));
    store.fails("application_begin", again(), "already_applied");
    store.fails("application_begin", reapply(), "already_applied");
    store.outcome(&application, "interview");
    store.fails("application_begin", reapply(), "already_applied");
}

#[test]
fn a_released_claim_frees_the_job_and_stops_its_session() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let application = store.begin(&ad.listing);
    let approval = store.approve(&store.prepare(&application));
    let release = json!({"application_id": application, "reason": "left behind"});
    let output = store.ok("application_release", release.clone());
    assert_eq!(output["job_status"], "open");
    store.fails("application_release", release, "wrong_state");
    let start = json!({"application_id": application, "approval_id": approval});
    store.fails("application_send_start", start, "wrong_state");

    let (application, _) = store.send(&ad.listing);
    let release = json!({"application_id": application, "reason": "x"});
    store.fails("application_release", release, "unconfirmed");
}

#[test]
fn nothing_is_sent_without_an_approval_of_what_is_sent() {
    let store = Store::new();
    let (owl, fox) = (store.plain_ad("owl"), store.plain_ad("fox"));
    let application = store.begin(&owl.listing);
    let first = store.prepare(&application);
    let first_approval = store.approve(&first);
    let start = |approval: &str| json!({"application_id": application, "approval_id": approval});

    // Prepared again, even with the same content: the approval was for the one before.
    let second = store.prepare(&application);
    store.fails(
        "application_send_start",
        start(&first_approval),
        "approval_required",
    );
    store.fails("application_approve", approval(&first), "approval_required");

    let other = store.begin(&fox.listing);
    let other_approval = store.approve(&store.prepare(&other));
    store.fails(
        "application_send_start",
        start(&other_approval),
        "approval_required",
    );
    let unknown = "0193f1c0-0000-7000-8000-000000000001";
    store.fails("application_send_start", start(unknown), "not_found");

    for (by, quote) in [("", "yes"), ("Kim", " ")] {
        let input = json!({"preparation_id": second, "approved_by": by, "quote": quote});
        store.fails("application_approve", input, "invalid_input");
    }
    assert_eq!(store.status(&owl.job), "claimed");
    store.start(&application, &store.approve(&second));
}

#[test]
fn one_approval_is_one_click() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let application = store.begin(&ad.listing);
    let preparation = store.prepare(&application);
    // Two approvals of one preparation are still one click.
    let (approval_1, approval_2) = (store.approve(&preparation), store.approve(&preparation));
    let attempt = store.start(&application, &approval_1);
    let start = |approval: &str| json!({"application_id": application, "approval_id": approval});
    for approval in [&approval_1, &approval_2] {
        let error = store.fails("application_send_start", start(approval), "unconfirmed");
        assert_eq!(error.details()["unconfirmed_attempt_ids"], json!([attempt]));
    }
    store.ok("application_resolve", not_submitted(&attempt));
    for approval in [&approval_1, &approval_2] {
        store.fails(
            "application_send_start",
            start(approval),
            "approval_required",
        );
    }
    store.fails(
        "application_approve",
        approval(&preparation),
        "approval_required",
    );
}

#[test]
fn a_send_takes_no_idempotency_key() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let application = store.begin(&ad.listing);
    let approval = store.approve(&store.prepare(&application));
    let input = json!({"application_id": application, "approval_id": approval});
    let meta = CallMeta {
        idempotency_key: Some("k".to_owned()),
        ..CallMeta::default()
    };
    let error = store
        .rireki
        .call("application_send_start", input, &meta)
        .unwrap_err();
    assert_eq!(error.code().as_str(), "idempotency_key_refused");
    assert_eq!(store.status(&ad.job), "claimed");
}

#[test]
fn not_submitted_needs_the_words_of_the_user() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let (application, attempt) = store.send(&ad.listing);
    for missing in ["confirmed_by", "confirmed_quote", "evidence"] {
        let mut input = not_submitted(&attempt);
        input[missing] = json!("  ");
        store.fails("application_resolve", input, "invalid_input");
    }
    assert_eq!(store.status(&ad.job), "unconfirmed");
    let output = store.ok("application_resolve", not_submitted(&attempt));
    assert_eq!(output["state"], "claimed");
    let again = store.ok("application_resolve", not_submitted(&attempt));
    assert_eq!(again["changed"], false);
    let approval = store.approve(&store.prepare(&application));
    store.start(&application, &approval);
}

#[test]
fn a_late_answer_about_an_old_attempt_does_not_settle_a_new_one() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let (application, first) = store.send(&ad.listing);
    store.ok("application_resolve", not_submitted(&first));
    let approval = store.approve(&store.prepare(&application));
    let second = store.start(&application, &approval);

    // A delayed repetition of the first answer changes nothing.
    let output = store.ok("application_resolve", not_submitted(&first));
    assert_eq!(
        (&output["changed"], &output["state"]),
        (&json!(false), &json!("unconfirmed"))
    );
    // The first one went out after all. The second one is still open.
    let output = store.ok("application_resolve", submitted(&first));
    assert_eq!(output["state"], "unconfirmed");
    // Now it cannot be taken back, and the second one cannot undo it.
    store.fails("application_resolve", not_submitted(&first), "wrong_state");
    let output = store.ok("application_resolve", not_submitted(&second));
    assert_eq!(output["state"], "submitted");
}

#[test]
fn proof_that_it_was_sent_counts_after_a_release() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let (application, attempt) = store.send(&ad.listing);
    store.ok("application_resolve", not_submitted(&attempt));
    let release = json!({"application_id": application, "reason": "no longer wanted"});
    store.ok("application_release", release);
    let other = store.begin(&ad.listing);
    let approval = store.approve(&store.prepare(&other));

    let output = store.ok("application_resolve", submitted(&attempt));
    assert_eq!(output["state"], "submitted");
    let start = json!({"application_id": other, "approval_id": approval});
    store.fails("application_send_start", start, "already_applied");
}

#[test]
fn applying_again_needs_an_end_and_a_reason() {
    for result in ["rejected", "withdrawn", "closed"] {
        let store = Store::new();
        let ad = store.plain_ad("owl");
        let first = store.apply(&ad.listing);
        store.outcome(&first, result);
        let error = store.fails(
            "application_begin",
            json!({"listing_id": ad.listing}),
            "already_applied",
        );
        assert!(error.hint().unwrap().contains("reapply_reason"));
        let input = json!({"listing_id": ad.listing, "reapply_reason": "new certificate"});
        let output = store.ok("application_begin", input);
        assert_eq!(output["supersedes"], json!([first]));
        let second = text(&output["application_id"]);
        let approval = store.approve(&store.prepare(&second));
        let attempt = store.start(&second, &approval);
        store.ok("application_resolve", submitted(&attempt));
    }
}

#[test]
fn a_rejection_that_is_corrected_stops_the_second_send() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let first = store.apply(&ad.listing);
    store.outcome(&first, "rejected");
    let input = json!({"listing_id": ad.listing, "reapply_reason": "new certificate"});
    let second = text(&store.ok("application_begin", input)["application_id"]);
    let approval = store.approve(&store.prepare(&second));
    store.outcome(&first, "interview");
    let start = json!({"application_id": second, "approval_id": approval});
    store.fails("application_send_start", start.clone(), "already_applied");
    store.outcome(&first, "rejected");

    // Another past application appears in between, with an end of its own. It was not looked at
    // when the claim was made, so it stops the send too.
    let past = json!({"state": "submitted", "evidence": "mail", "result": "rejected",
        "on": "2026-02-01"});
    let record = json!({"listing_id": ad.listing, "application": past});
    let output = store.ok("application_record", record);
    assert_eq!(output["abandoned_claims"], json!([second]));
    store.fails("application_send_start", start, "wrong_state");
}

#[test]
fn a_skipped_job_is_not_applied_to() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let skip =
        |reason: &str| json!({"job_id": ad.job, "disposition": "skipped", "skip_reason": reason});
    store.fails("job_update", skip(""), "invalid_input");
    let application = store.begin(&ad.listing);
    let approval = store.approve(&store.prepare(&application));
    store.ok("job_update", skip("too far"));
    let start = json!({"application_id": application, "approval_id": approval});
    store.fails("application_send_start", start, "job_skipped");
    let release = json!({"application_id": application, "reason": "skipped"});
    assert_eq!(
        store.ok("application_release", release)["job_status"],
        "skipped"
    );
    let begin = json!({"listing_id": ad.listing});
    store.fails("application_begin", begin, "job_skipped");
    store.ok(
        "job_update",
        json!({"job_id": ad.job, "disposition": "open"}),
    );
    store.begin(&ad.listing);
}

#[test]
fn a_new_session_finds_what_is_unfinished() {
    let store = Store::new();
    let (owl, fox, cat) = (
        store.plain_ad("owl"),
        store.plain_ad("fox"),
        store.plain_ad("cat"),
    );
    let claimed = store.begin(&owl.listing);
    let preparation = store.prepare(&claimed);
    let approval = store.approve(&preparation);
    let (_, attempt) = store.send(&fox.listing);
    store.apply(&cat.listing);

    let other = open(store.home.home()).unwrap();
    let list = other
        .call("application_list", json!({}), &CallMeta::default())
        .unwrap();
    assert_eq!(list["total"], 2);
    let of = |state: &str| -> Value {
        let all = list["applications"].as_array().unwrap();
        all.iter().find(|a| a["state"] == state).unwrap().clone()
    };
    assert_eq!(of("claimed")["prepared"]["preparation_id"], *preparation);
    assert_eq!(of("claimed")["prepared"]["approval_ids"], json!([approval]));
    assert_eq!(of("unconfirmed")["attempts"][0]["attempt_id"], *attempt);
    assert!(
        of("unconfirmed")["attempts"][0]
            .get("result")
            .unwrap()
            .is_null()
    );
}

#[test]
fn other_applications_at_the_employer_are_reported() {
    let store = Store::new();
    let ad = |title: &str, url: &str| {
        store.ad(json!({"title": title, "employer": "Example GmbH", "url": url}))
    };
    let baker = ad("Baker", "https://example.com/1");
    let pilot = ad("Pilot", "https://example.com/2");
    store.apply(&baker.listing);
    let output = store.ok("application_begin", json!({"listing_id": pilot.listing}));
    assert_eq!(output["same_employer"][0]["job_id"], *baker.job);
}

#[test]
fn a_payload_says_something_and_says_it_right() {
    let store = Store::new();
    let application = store.begin(&store.plain_ad("owl").listing);
    let hash = "ab".repeat(32);
    let file =
        |name: &str, hash: &str| json!({"files": [{"kind": "cv", "name": name, "sha256": hash}]});
    for payload in [
        json!({}),
        json!({"note": " "}),
        file("cv.pdf", "ab"),
        file("cv.pdf", &"xy".repeat(32)),
        file("C:\\cv.pdf", &hash),
        file("a/cv.pdf", &hash),
        file("", &hash),
        json!({"cover_letter": {}}),
        json!({"answers": [{"question": "", "answer": "x"}]}),
    ] {
        let input = json!({"application_id": application, "payload": payload});
        store.fails("application_prepare", input, "invalid_input");
    }
    let input = json!({"application_id": application, "payload": file("cv.pdf", &hash)});
    store.ok("application_prepare", input);
}

#[test]
fn a_result_needs_an_application_that_was_sent() {
    let store = Store::new();
    let application = store.begin(&store.plain_ad("owl").listing);
    let input = json!({"application_id": application, "result": "rejected"});
    store.fails("application_outcome", input, "wrong_state");
}

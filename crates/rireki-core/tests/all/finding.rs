//! Finding jobs and checking what an ad says.

use serde_json::{Value, json};

use crate::support::Store;

#[test]
fn a_job_is_found_by_address_words_employer_and_status() {
    let store = Store::new();
    let ad = store.ad(
        json!({"title": "Técnico de redes", "employer": "Éxample S.L.",
        "city": "A Coruña", "url": "https://example.com/jobs/7?id=3"}),
    );
    let other = store.plain_ad("owl");
    store.apply(&other.listing);
    // The ids of what is found, in order.
    let find = |input: Value| -> String {
        let output = store.ok("job_find", input);
        let jobs = output["jobs"].as_array().unwrap();
        jobs.iter()
            .map(|job| job["job_id"].as_str().unwrap())
            .collect::<Vec<_>>()
            .join(" ")
    };
    for input in [
        json!({"url": "http://www.example.com/jobs/7/?id=3&utm_campaign=x"}),
        json!({"query": "TECNICO coruna"}),
        json!({"employer": "example"}),
        json!({"status": "open"}),
        json!({"query": "redes", "employer": "Example SL", "status": "open"}),
    ] {
        assert_eq!(find(input.clone()), ad.job, "{input}");
    }
    assert_eq!(find(json!({"status": "submitted"})), other.job);
    for input in [
        json!({"query": "tecnico madrid"}),
        json!({"url": "https://example.com/jobs/7?id=4"}),
        json!({"employer": "exam"}),
    ] {
        assert!(find(input.clone()).is_empty(), "{input}");
    }
    // Newest first, in pages.
    assert_eq!(find(json!({"limit": 1})), other.job);
    assert_eq!(find(json!({"limit": 1, "offset": 1})), ad.job);
    assert_eq!(store.ok("job_find", json!({"limit": 1}))["total"], 2);
    store.fails("job_find", json!({"limit": 0}), "invalid_input");
}

#[test]
fn a_linkedin_ad_is_found_by_any_of_its_addresses() {
    let store = Store::new();
    store.ad(json!({"title": "Baker", "url": "https://www.linkedin.com/jobs/view/4012345678"}));
    let url = "https://pt.linkedin.com/jobs/view/baker-at-example-4012345678?refId=x";
    assert_eq!(store.ok("job_find", json!({"url": url}))["total"], 1);
}

#[test]
fn an_ad_has_to_be_one() {
    let store = Store::new();
    let url = "https://example.com/1";
    for ad in [
        json!({"title": "Baker"}),
        json!({"title": "Baker", "external_id": "7"}),
        json!({"title": "Baker", "source": "example.com"}),
        json!({"title": " ", "url": url}),
        json!({"title": "a\nb", "url": url}),
        json!({"title": "x".repeat(201), "url": url}),
        json!({"title": "Baker", "url": url, "description": "x".repeat(20_001)}),
        json!({"title": "Baker", "url": url, "posted_on": "2026-02-30"}),
        json!({"title": "Baker", "url": url, "posted_on": "yesterday"}),
        json!({"title": "Baker", "url": url, "pay": {"currency": "EUR", "period": "year"}}),
        json!({"title": "Baker", "url": url, "pay": {"min": 2, "max": 1, "currency": "EUR",
            "period": "year"}}),
        json!({"title": "Baker", "url": url, "pay": {"min": -1, "currency": "EUR",
            "period": "year"}}),
        json!({"title": "Baker", "url": url, "pay": {"min": 1, "currency": "eur",
            "period": "year"}}),
        json!({"title": "Baker", "url": url, "basis": "stated"}),
        json!({"title": "Baker", "url": url, "surprise": 1}),
    ] {
        store.fails("listing_add", ad, "invalid_input");
    }
    assert_eq!(store.ok("job_find", json!({}))["total"], 0);
    store.ad(json!({"title": "Baker", "external_id": "7", "source": "a letter"}));
}

#[test]
fn a_stored_ad_is_not_linked_twice() {
    let store = Store::new();
    let (owl, fox) = (store.plain_ad("owl"), store.plain_ad("fox"));
    let input = json!({"title": "owl keeper", "url": "https://jobs.example.com/owl",
        "job_id": fox.job, "basis": "stated"});
    let error = store.fails("listing_add", input, "conflict");
    assert_eq!(error.details()["job_id"], *owl.job);
}

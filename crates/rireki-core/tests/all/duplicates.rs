//! Which ads are the same, which jobs may be, and how a wrong link is undone.

use serde_json::{Value, json};

use crate::support::{Store, not_submitted, text};

/// The rules reported for the second of two ads.
fn rules(first: Value, second: Value) -> Vec<String> {
    let store = Store::new();
    store.ad(with_url(first, 1));
    let output = store.ok("listing_add", with_url(second, 2));
    assert_eq!(output["created"], true);
    let candidates = output["candidates"].as_array().unwrap();
    let rules = candidates.first().map(|c| c["rules"].clone());
    serde_json::from_value(rules.unwrap_or_else(|| json!([]))).unwrap()
}

fn with_url(mut ad: Value, number: u32) -> Value {
    if ad.get("url").is_none() {
        ad["url"] = json!(format!("https://site{number}.example.com/{number}"));
    }
    ad
}

fn pay(min: u32) -> Value {
    json!({"min": min, "max": 70000, "currency": "EUR", "period": "year"})
}

#[test]
fn each_rule_finds_its_pair_and_no_other() {
    let title = "Backend Engineer";
    let direct = json!({"title": title, "employer": "Example", "city": "Vigo", "pay": pay(60000)});
    let none: [&str; 0] = [];
    for (name, first, second, expected) in [
        (
            "the same employer and a similar title",
            direct.clone(),
            json!({"title": "Backend Engineer (m/f/d)", "employer": "Example GmbH"}),
            &["employer_title"][..],
        ),
        (
            "the same employer and another title",
            direct.clone(),
            json!({"title": "Office Manager", "employer": "Example"}),
            &none[..],
        ),
        (
            "a recruiter copy with the employer hidden",
            direct.clone(),
            json!({"title": title, "advertiser": "Hire Co", "pay": pay(60000), "city": "Vigo"}),
            &["pay_title"],
        ),
        (
            "the same with another city",
            direct.clone(),
            json!({"title": title, "advertiser": "Hire Co", "pay": pay(60000), "city": "Lugo"}),
            &none,
        ),
        (
            "the same with another pay",
            direct.clone(),
            json!({"title": title, "advertiser": "Hire Co", "pay": pay(50000)}),
            &none,
        ),
        (
            "two known employers with the same pay",
            direct.clone(),
            json!({"title": title, "employer": "Other", "pay": pay(60000)}),
            &none,
        ),
        (
            "two recruiter copies with the employer hidden on both",
            json!({"title": title, "advertiser": "Hire Co", "pay": pay(60000)}),
            json!({"title": title, "advertiser": "Staff Co", "pay": pay(60000)}),
            &["pay_title"],
        ),
        (
            "a reworded repost of a recruiter",
            json!({"title": title, "advertiser": "Hire Co", "pay": pay(60000)}),
            json!({"title": "Server Wizard", "advertiser": "Hire Co", "pay": pay(60000)}),
            &["advertiser_pay"],
        ),
        (
            "a repost without pay",
            json!({"title": title, "advertiser": "Hire Co"}),
            json!({"title": title, "advertiser": "Hire Co", "pay": pay(60000)}),
            &["advertiser_title"],
        ),
        (
            "the same recruiter, title and employer hidden, but two pays",
            json!({"title": title, "advertiser": "Hire Co", "pay": pay(50000)}),
            json!({"title": title, "advertiser": "Hire Co", "pay": pay(60000)}),
            &none,
        ),
        (
            "a recruiter copy that says neither employer nor pay",
            direct.clone(),
            json!({"title": title, "advertiser": "Hire Co", "city": "Vigo"}),
            &["city_title"],
        ),
        (
            "the same with a longer title",
            direct.clone(),
            json!({"title": format!("{title} Lead"), "advertiser": "Hire Co", "city": "Vigo"}),
            &none,
        ),
        (
            "the same without a city",
            direct.clone(),
            json!({"title": title, "advertiser": "Hire Co"}),
            &none,
        ),
        (
            "one address with two titles",
            json!({"title": "Baker", "url": "https://example.com/careers"}),
            json!({"title": "Pilot", "url": "https://www.example.com/careers/?utm_source=x"}),
            &["same_url"],
        ),
    ] {
        assert_eq!(rules(first.clone(), second.clone()), expected, "{name}");
        // The order in which they were found does not matter.
        assert_eq!(rules(second, first), expected, "{name}, reversed");
    }
}

#[test]
fn the_same_ad_is_one_listing() {
    let store = Store::new();
    let first = store.ad(json!({"title": "Baker", "url": "https://example.com/1", "city": "Vigo"}));
    for url in [
        "https://www.example.com/1/?utm_source=mail",
        "http://example.com/1#apply",
    ] {
        let output = store.ok(
            "listing_add",
            json!({"title": "baker", "url": url, "city": "VIGO"}),
        );
        assert_eq!(output["listing_id"], *first.listing, "{url}");
        assert_eq!(output["created"], false);
    }
    // Another city at the same address is another ad.
    let other = store.ad(json!({"title": "Baker", "url": "https://example.com/1", "city": "Lugo"}));
    assert_ne!(other.listing, first.listing);

    let view = store.ad(json!({"title": "Baker",
        "url": "https://www.linkedin.com/jobs/view/baker-at-example-4012345678?trk=x"}));
    let search = store.ad(json!({"title": "Baker (m/f/d)",
        "url": "https://www.linkedin.com/jobs/search/?currentJobId=4012345678"}));
    assert_eq!(view.listing, search.listing);
}

#[test]
fn two_ids_are_two_ads() {
    let store = Store::new();
    let ad = |id: Value| {
        store.ad(
            json!({"title": "Baker", "url": "https://example.com/careers",
            "external_id": id, "source": "example.com"}),
        )
    };
    let unknown = ad(Value::Null);
    let first = ad(json!("A-1"));
    assert_eq!(unknown.listing, first.listing);
    // The id was filled in, so another id is another ad.
    let second = ad(json!("A-2"));
    assert_ne!(first.listing, second.listing);
    assert_eq!(ad(json!("A-1")).listing, first.listing);
}

#[test]
fn a_second_look_fills_gaps_and_changes_nothing_else() {
    let store = Store::new();
    let url = "https://example.com/1";
    let first = store.ad(json!({"title": "Baker", "url": url, "employer": "Example"}));
    let output = store.ok(
        "listing_add",
        json!({"title": "Baker", "url": url, "employer": "Somebody Else",
            "description": "Bakes.", "pay": pay(60000), "work_mode": "onsite"}),
    );
    assert_eq!(output["filled"], json!(["description", "work_mode", "pay"]));
    let listing = store.ok("listing_get", json!({"listing_id": first.listing}));
    assert_eq!(listing["employer"], "Example");
    assert_eq!(listing["description"], "Bakes.");
}

#[test]
fn the_full_text_and_a_new_last_day_replace_the_old_ones() {
    let store = Store::new();
    let ad = |description: &str, closes: &str| {
        json!({"title": "Baker", "url": "https://example.com/1", "employer": "Example",
            "description": description, "closes_on": closes})
    };
    let first = store.ad(ad("Bakes ...", "2026-12-24"));
    for (input, filled, description, closes) in [
        (
            ad("Bakes ...", "2026-12-24"),
            json!([]),
            "Bakes ...",
            "2026-12-24",
        ),
        (
            ad("Bakes bread at night.", "2026-12-24"),
            json!(["description"]),
            "Bakes bread at night.",
            "2026-12-24",
        ),
        // A teaser on another page does not take the text away.
        (
            ad("Bakes", "2026-12-31"),
            json!(["closes_on"]),
            "Bakes bread at night.",
            "2026-12-31",
        ),
        (
            ad("", "2026-12-20"),
            json!(["closes_on"]),
            "Bakes bread at night.",
            "2026-12-20",
        ),
    ] {
        let output = store.ok("listing_add", input);
        assert_eq!(output["filled"], filled);
        assert_eq!(output["listing_id"], json!(first.listing));
        let listing = store.ok("listing_get", json!({"listing_id": first.listing}));
        assert_eq!(listing["description"], description);
        assert_eq!(listing["closes_on"], closes);
    }
    // Characters count, not bytes, and one at which C ends a text does not make it short.
    let other =
        |text: &str| json!({"title": "Baker", "url": "https://example.com/2", "description": text});
    let second = store.ad(other("A\u{0} long text"));
    let output = store.ok("listing_add", other("AB"));
    assert_eq!(output["filled"], json!([]), "{}", second.listing);
    let third =
        |text: &str| json!({"title": "Baker", "url": "https://example.com/3", "description": text});
    store.ad(third("Baker"));
    for (text, filled) in [
        ("日本", json!([])),
        ("日本のパン屋", json!(["description"])),
    ] {
        assert_eq!(store.ok("listing_add", third(text))["filled"], filled);
    }
    // The history says what changed, not the text.
    let job = store
        .ok("job_get", json!({"job_id": first.job}))
        .to_string();
    assert!(
        job.contains("listing_filled") && !job.contains("at night"),
        "{job}"
    );
    // An import adds and changes nothing.
    let longer = ad("Bakes bread and cakes every night.", "2027-01-31");
    store.ok("import", json!({"rows": [{"listing": longer}]}));
    let listing = store.ok("listing_get", json!({"listing_id": first.listing}));
    assert_eq!(listing["description"], "Bakes bread at night.");
    assert_eq!(listing["closes_on"], "2026-12-20");
}

#[test]
fn a_recruiter_copy_stops_the_second_application() {
    for (first, second) in [
        (
            json!({"title": "Backend Engineer", "employer": "Example", "pay": pay(60000)}),
            json!({"title": "Backend Engineer", "advertiser": "Hire Co", "pay": pay(60000)}),
        ),
        (
            json!({"title": "Backend Engineer", "advertiser": "Staff Co", "pay": pay(60000)}),
            json!({"title": "Backend Engineer", "advertiser": "Hire Co", "pay": pay(60000)}),
        ),
    ] {
        let store = Store::new();
        let first = store.ad(with_url(first, 1));
        let second = store.ad(with_url(second, 2));
        store.apply(&first.listing);
        let begin = json!({"listing_id": second.listing});
        let error = store.fails("application_begin", begin.clone(), "possible_duplicate");
        let candidate = &error.details()["candidates"][0];
        assert_eq!(candidate["job_id"], *first.job);
        assert_eq!(candidate["rules"], json!(["pay_title"]));
        // A reason to apply again is none to ignore a running application.
        let reapply = json!({"listing_id": second.listing, "reapply_reason": "x"});
        store.fails("application_begin", reapply, "possible_duplicate");

        let mark = json!({"job_id": second.job, "other_job_id": first.job});
        store.fails("job_mark_distinct", mark.clone(), "invalid_input");
        let mut with_reason = mark.clone();
        with_reason["reason"] = json!("two teams");
        store.ok("job_mark_distinct", with_reason);
        let job = store.ok("job_get", json!({"job_id": second.job}));
        assert_eq!(job["candidates"], json!([]));
        assert_eq!(job["distinct_from"], json!([first.job]));
        let application = store.begin(&second.listing);
        // Taken back before the send, the two stand in each other's way again.
        let approval = store.approve(&store.prepare(&application));
        let mut undo = mark;
        undo["undo"] = json!(true);
        store.ok("job_mark_distinct", undo);
        let start = json!({"application_id": application, "approval_id": approval});
        store.fails("application_send_start", start, "possible_duplicate");
    }
}

#[test]
fn what_is_concluded_about_the_employer_is_compared() {
    let store = Store::new();
    let direct = store.ad(with_url(
        json!({"title": "Baker", "employer": "Example"}),
        1,
    ));
    let hidden = store.ad(with_url(
        json!({"title": "Baker", "advertiser": "Hire Co"}),
        2,
    ));
    store.apply(&direct.listing);
    let update = json!({"job_id": hidden.job, "employer": "Example Inc", "basis": "inferred",
        "employer_note": "the recruiter named it"});
    let output = store.ok("job_update", update);
    assert_eq!(output["candidates"][0]["rules"], json!(["employer_title"]));
    assert_eq!(output["job"]["employer_basis"], "inferred");
    // The ad keeps what it says.
    let listing = store.ok("listing_get", json!({"listing_id": hidden.listing}));
    assert_eq!(listing["employer"], "");
    let begin = json!({"listing_id": hidden.listing});
    store.fails("application_begin", begin.clone(), "possible_duplicate");
    // Taking it back would let a second application through, so it needs a reason.
    let back = json!({"job_id": hidden.job, "employer": ""});
    store.fails("job_update", back.clone(), "possible_duplicate");
    let pair = json!({"job_id": hidden.job, "other_job_id": direct.job,
        "reason": "the recruiter meant another branch"});
    store.ok("job_mark_distinct", pair);
    store.ok("job_update", back);
    store.ok("application_begin", begin);
}

#[test]
fn an_alias_joins_two_names_and_can_be_taken_back() {
    let store = Store::new();
    store.ad(with_url(
        json!({"title": "Baker", "employer": "Example Holding"}),
        1,
    ));
    let brand = store.ad(with_url(
        json!({"title": "Baker", "employer": "Breadly"}),
        2,
    ));
    let count = || {
        let job = store.ok("job_get", json!({"job_id": brand.job}));
        job["candidates"].as_array().unwrap().len()
    };
    let alias = |employer: &str, alias: &str, remove: bool| json!({"employer": employer, "alias": alias, "remove": remove});
    assert_eq!(count(), 0);
    let set = |input| store.ok("employer_alias_set", input)["changed"] == true;
    assert!(set(alias("Example Holding", "BREADLY", false)));
    assert_eq!(count(), 1);
    assert!(!set(alias("Example Holding", "Breadly", false)));
    // The other way round says the same.
    assert!(!set(alias("Breadly", "Example Holding", false)));
    store.fails(
        "employer_alias_set",
        alias("Third", "Breadly", false),
        "conflict",
    );
    // A chain of names ends at one employer.
    assert!(set(alias("Third", "Example Holding", false)));
    let found = store.ok("job_find", json!({"employer": "third"}));
    assert_eq!(found["total"], 2);
    assert!(set(alias("Third", "Breadly", true)));
    assert_eq!(count(), 0);
}

#[test]
fn a_wrong_link_is_undone_with_both_histories() {
    let store = Store::new();
    let first = store.plain_ad("owl");
    let second = store.ad(
        json!({"title": "Owl keeper", "url": "https://board.example.com/7",
        "job_id": first.job, "basis": "inferred", "note": "same text"}),
    );
    assert_eq!(first.job, second.job);
    let application = store.apply(&second.listing);
    assert_eq!(store.status(&first.job), "submitted");

    let input = json!({"listing_id": second.listing, "basis": "stated", "note": "another office"});
    let output = store.ok("listing_move", input);
    let new = text(&output["to"]["job_id"]);
    // The application goes with the ad it was made through.
    assert_eq!(output["from"]["status"], "open");
    assert_eq!(
        output["to"]["applications"][0]["application_id"],
        *application
    );
    for job in [&first.job, &new] {
        let history = store.ok("job_get", json!({"job_id": job}))["history"].clone();
        let last = history.as_array().unwrap().last().unwrap().clone();
        assert_eq!(last["kind"], "listing_moved", "{history}");
        assert_eq!(last["detail"]["from"], *first.job);
    }
    let back = json!({"listing_id": second.listing, "job_id": first.job, "basis": "stated",
        "note": "it was right"});
    store.ok("listing_move", back);
    assert_eq!(store.status(&first.job), "submitted");
    // The job without ads is not found any more, and its history stays.
    assert_eq!(store.ok("job_find", json!({}))["total"], 1);
    store.ok("job_get", json!({"job_id": new}));
}

#[test]
fn a_running_send_freezes_the_links_of_its_job() {
    let store = Store::new();
    let (owl, fox) = (store.plain_ad("owl"), store.plain_ad("fox"));
    let (_, attempt) = store.send(&owl.listing);
    let to = |listing: &str, job: Option<&str>| {
        json!({"listing_id": listing, "job_id": job,
        "basis": "stated", "note": "x"})
    };
    store.fails("listing_move", to(&owl.listing, None), "unconfirmed");
    store.fails(
        "listing_move",
        to(&owl.listing, Some(&fox.job)),
        "unconfirmed",
    );
    store.fails(
        "listing_move",
        to(&fox.listing, Some(&owl.job)),
        "unconfirmed",
    );
    let mark = json!({"job_id": fox.job, "other_job_id": owl.job, "reason": "x"});
    store.fails("job_mark_distinct", mark, "unconfirmed");

    store.ok("application_resolve", not_submitted(&attempt));
    store.begin(&fox.listing);
    store.fails("listing_move", to(&fox.listing, Some(&owl.job)), "conflict");
}

#[test]
fn a_claim_moved_next_to_a_sent_one_cannot_be_sent() {
    let store = Store::new();
    let (owl, fox) = (store.plain_ad("owl"), store.plain_ad("fox"));
    store.apply(&owl.listing);
    let application = store.begin(&fox.listing);
    let approval = store.approve(&store.prepare(&application));
    let input = json!({"listing_id": fox.listing, "job_id": owl.job, "basis": "stated",
        "note": "the same"});
    store.ok("listing_move", input);
    let start = json!({"application_id": application, "approval_id": approval});
    store.fails("application_send_start", start, "already_applied");
}

/// A recruiter's copy with the employer hidden, which resembles the direct ad by its pay.
fn copy() -> Value {
    json!({"title": "Backend Engineer", "advertiser": "Hire Co", "pay": pay(60000),
        "url": "https://hire.example.com/1"})
}

/// Each change by which the copy would no longer resemble the direct ad, with a hidden employer or
/// one known by another name. The changes get the job of the copy.
#[test]
fn no_change_lets_a_second_application_through() {
    type Change = fn(&Store, &str) -> (&'static str, Value);
    let changes: [(&str, Change); 5] = [
        ("another employer", |_, job| {
            let other = json!({"job_id": job, "employer": "Fabrikam", "basis": "stated"});
            ("job_update", other)
        }),
        ("another ad that names one", |_, job| {
            let ad = json!({"title": "Backend Engineer", "employer": "Hire Co", "job_id": job,
                "basis": "inferred", "url": "https://hire.example.com/2"});
            ("listing_add", ad)
        }),
        ("an alias taken back", |store, job| {
            let employer = json!({"job_id": job, "employer": "Brand", "basis": "stated"});
            let alias = json!({"employer": "Example", "alias": "Brand"});
            store.ok("employer_alias_set", alias.clone());
            store.ok("job_update", employer);
            let mut back = alias;
            back["remove"] = true.into();
            ("employer_alias_set", back)
        }),
        ("the employer taken back", |store, job| {
            let employer = json!({"job_id": job, "employer": "Example", "basis": "stated"});
            store.ok("job_update", employer);
            let ad = json!({"title": "Backend Engineer", "employer": "Other", "job_id": job,
                "basis": "inferred", "url": "https://hire.example.com/2"});
            store.ok("listing_add", ad);
            ("job_update", json!({"job_id": job, "employer": ""}))
        }),
        ("the ad that resembles it moved away", |store, job| {
            let ad = json!({"title": "Server Wizard", "job_id": job, "basis": "inferred",
                "url": "https://hire.example.com/2"});
            store.ok("listing_add", ad);
            let seen = store.ok("listing_add", copy());
            let moved = json!({"listing_id": seen["listing_id"], "basis": "inferred",
                "note": "another opening"});
            ("listing_move", moved)
        }),
    ];
    for is_running in [true, false] {
        for (name, change) in changes {
            let store = Store::new();
            let direct = store.ad(with_url(
                json!({"title": "Backend Engineer", "employer": "Example", "pay": pay(60000)}),
                1,
            ));
            let other = store.ad(copy());
            if is_running {
                store.send(&direct.listing);
            } else {
                store.apply(&direct.listing);
            }
            let (op, input) = change(&store, &other.job);
            let before = store.snapshot();
            let code = if is_running {
                "unconfirmed"
            } else {
                "possible_duplicate"
            };
            let error = store.fails(op, input.clone(), code);
            assert_eq!(store.snapshot(), before, "{name}");
            let begin = json!({"listing_id": other.listing});
            store.fails("application_begin", begin.clone(), "possible_duplicate");
            if !is_running {
                // The way past says why.
                let mut pair = error.details()["pairs"][0].clone();
                pair["reason"] = "the user asked the recruiter".into();
                store.ok("job_mark_distinct", pair);
                store.ok(op, input);
                // Its first ad that is left; one that was moved took its resemblance along.
                let job = store.ok("job_get", json!({"job_id": other.job}));
                store.begin(&text(&job["listings"][0]["listing_id"]));
            }
        }
    }
}

#[test]
fn an_ad_seen_again_does_not_hide_a_duplicate() {
    let store = Store::new();
    let direct = store.ad(with_url(
        json!({"title": "Backend Engineer", "employer": "Example", "pay": pay(60000)}),
        1,
    ));
    let other = store.ad(copy());
    store.send(&direct.listing);
    let mut again = copy();
    again["employer"] = "Hire Co".into();
    again["description"] = "Bakes servers".into();
    let output = store.ok("listing_add", again);
    assert_eq!(output["filled"], json!(["description"]));
    assert_eq!(output["begin_refusal"], "possible_duplicate");
    let begin = json!({"listing_id": other.listing});
    store.fails("application_begin", begin, "possible_duplicate");
}

#[test]
fn an_ad_alone_on_its_job_is_not_split_off_again() {
    let store = Store::new();
    let owl = store.plain_ad("owl");
    let input = json!({"listing_id": owl.listing, "basis": "stated", "note": "its own opening"});
    store.fails("listing_move", input, "invalid_input");
}

#[test]
fn a_guess_at_the_employer_hides_no_ad() {
    let store = Store::new();
    let recruiter = store.ad(copy());
    store.apply(&recruiter.listing);
    let guess = json!({"job_id": recruiter.job, "employer": "Fabrikam", "basis": "inferred"});
    store.ok("job_update", guess);
    let direct = store.ad(with_url(
        json!({"title": "Backend Engineer", "employer": "Example", "pay": pay(60000)}),
        1,
    ));
    let begin = json!({"listing_id": direct.listing});
    store.fails("application_begin", begin, "possible_duplicate");
}

#[test]
fn a_fragment_hides_no_ad() {
    let store = Store::new();
    let ad = |url: &str| json!({"title": "Backend Engineer", "url": url});
    let first = store.ad(ad("https://example.com/jobs/1"));
    store.apply(&first.listing);
    let again = store.ok(
        "listing_add",
        ad("https://example.com/jobs/1#utm_source=mail"),
    );
    assert_eq!(again["created"], false);
    let part = store.ok("listing_add", ad("https://example.com/jobs/1#section-2"));
    assert_eq!(part["begin_refusal"], "possible_duplicate");
    let found = store.ok(
        "job_find",
        json!({"url": "https://example.com/jobs/1#other"}),
    );
    assert_eq!(found["total"], 2);
}

#[test]
fn two_ids_are_two_ads_whatever_the_source_of_the_first() {
    let store = Store::new();
    let ad = |extra: Value| {
        let mut ad = json!({"title": "Baker", "url": "https://example.com/careers"});
        for (name, value) in extra.as_object().unwrap() {
            ad[name] = value.clone();
        }
        store.ok("listing_add", ad)
    };
    ad(json!({"source": "newsletter"}));
    let one = ad(json!({"external_id": "1"}));
    let two = ad(json!({"external_id": "2"}));
    assert_eq!(
        (&one["created"], &two["created"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(two["candidates"].as_array().unwrap().len(), 2);
}

#[test]
fn a_move_says_what_it_lets_through() {
    let store = Store::new();
    let recruiter = store.ad(copy());
    store.apply(&recruiter.listing);
    let direct = store.ad(with_url(
        json!({"title": "Backend Engineer", "employer": "Example", "pay": pay(60000)}),
        1,
    ));
    let other = store.plain_ad("owl");
    let input = json!({"listing_id": recruiter.listing, "job_id": other.job, "basis": "stated",
        "note": "the recruiter said so"});
    let output = store.ok("listing_move", input);
    let pair = json!([{"job_id": recruiter.job, "other_job_id": direct.job}]);
    assert_eq!(output["no_longer_stopped"], pair);
}

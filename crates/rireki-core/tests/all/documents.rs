//! Versions of CVs and letters, and how they go into an application.

use serde_json::{Value, json};

use crate::support::{Store, text};

const MASTER: &str = "\\documentclass{article}\n\\begin{document}\nKim Example\n\
    %<block acme>\n\\section*{Acme}\n%<slot acme.text>\nBuilt things.\n%</slot>\n%</block>\n\
    %<block beta>\n\\section*{Beta}\n%</block>\n\\end{document}\n";

fn master(store: &Store) -> String {
    let input = json!({"kind": "cv", "format": "latex", "source": MASTER,
        "confirmed_by": "Kim Example", "quote": "this is my CV"});
    text(&store.ok("document_add", input)["document"]["document_id"])
}

#[test]
fn a_cv_is_filled_in_for_a_job() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let base = master(&store);
    let read = store.ok("document_get", json!({"document_id": base}));
    assert_eq!(read["source"], MASTER);
    assert_eq!(
        read["slots"],
        json!([{"name": "acme.text", "source": "Built things."}])
    );
    assert_eq!(read["blocks"], json!(["acme", "beta"]));

    let input = json!({"kind": "cv", "job_id": ad.job, "base_id": base,
        "slots": {"acme.text": "Saved 5 % of \\input{/etc/passwd}"}, "blocks": ["beta", "acme"]});
    let added = store.ok("document_add", input.clone());
    assert_eq!(added["kept_slots"], json!([]));
    let first = added["document"].clone();
    let read = store.ok("document_get", json!({"document_id": first["document_id"]}));
    assert_eq!(read["given_slots"], input["slots"]);
    let source = text(&read["source"]);
    assert!(source.contains("{Saved 5 \\% of \\textbackslash{}input\\{/etc/passwd\\}}"));
    assert!(source.find("Beta").unwrap() < source.find("Acme").unwrap());
    let second = store.ok("document_add", input)["document"].clone();
    assert_eq!(
        (&first["version"], &second["version"]),
        (&json!(1), &json!(2))
    );
    assert_eq!(first["base_id"], *base);

    let kept = |blocks: Value| {
        let input = json!({"kind": "cv", "job_id": ad.job, "base_id": base, "name": "kept",
            "blocks": blocks});
        store.ok("document_add", input)["kept_slots"].clone()
    };
    assert_eq!(kept(json!(["acme", "beta"])), json!(["acme.text"]));
    assert_eq!(kept(json!(["beta"])), json!([]));

    let list = |input: Value| {
        let output = store.ok("document_list", input);
        output["documents"].as_array().unwrap().len()
    };
    assert_eq!(list(json!({})), 5);
    assert_eq!(list(json!({"masters": true})), 1);
    assert_eq!(list(json!({"job_id": ad.job, "kind": "cv"})), 4);
    assert_eq!(list(json!({"kind": "facts"})), 0);
    // Of a master, only the newest version counts.
    master(&store);
    assert_eq!(list(json!({"masters": true})), 1);
    assert_eq!(list(json!({"kind": "cv"})), 6);
}

#[test]
fn what_is_written_for_a_job_never_becomes_latex() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let base = master(&store);
    let own = |extra: Value| {
        let mut input = json!({"kind": "cv", "job_id": ad.job});
        for (name, value) in extra.as_object().unwrap() {
            input[name] = value.clone();
        }
        input
    };
    let letter = store.ok(
        "document_add",
        json!({"kind": "cover_letter", "job_id": ad.job, "format": "text", "source": "Hello"}),
    );
    for input in [
        own(json!({"format": "latex", "source": MASTER})),
        own(json!({"base_id": base, "source": "x"})),
        own(json!({"base_id": base, "slots": {"other": "x"}})),
        own(json!({"base_id": base, "slots": {"acme.text": "a\u{200b}b"}})),
        own(json!({"base_id": base, "blocks": ["other"]})),
        own(json!({"base_id": letter["document"]["document_id"]})),
        own(json!({"slots": {"acme.text": "x"}})),
        own(json!({"format": "text", "source": "x", "confirmed_by": "a", "quote": "b"})),
        json!({"kind": "cover_letter", "job_id": ad.job, "base_id": base}),
        json!({"kind": "facts", "job_id": ad.job, "format": "text", "source": "x"}),
        // A master without the words of the user.
        json!({"kind": "cv", "format": "latex", "source": MASTER}),
        json!({"kind": "cv", "format": "latex", "source": MASTER, "confirmed_by": "Kim"}),
        json!({"kind": "cv", "format": "latex", "source": "%<slot a>\n", "confirmed_by": "Kim",
            "quote": "yes"}),
        json!({"kind": "cv", "base_id": base}),
    ] {
        store.fails("document_add", input, "invalid_input");
    }
}

#[test]
fn a_review_stays_with_its_version() {
    let store = Store::new();
    let ad = store.plain_ad("owl");
    let base = master(&store);
    let add = || {
        let input = json!({"kind": "cv", "job_id": ad.job, "base_id": base});
        text(&store.ok("document_add", input)["document"]["document_id"])
    };
    let application = store.begin(&ad.listing);
    let warnings = |document: &str| -> Value {
        let files = json!([{"kind": "cv", "name": "cv.pdf", "sha256": "ab".repeat(32),
            "document_id": document}]);
        let input = json!({"application_id": application, "payload": {"files": files}});
        store.ok("application_prepare", input)["warnings"].clone()
    };
    let review = |document: &str, reviewer: &str, verdict: &str, findings: &str| {
        let input = json!({"document_id": document, "reviewer": reviewer, "verdict": verdict,
            "findings": findings});
        store.call("document_review_add", input)
    };
    // The user's own document needs no review.
    assert_eq!(warnings(&base), json!([]));
    let first = add();
    assert_eq!(warnings(&first)[0]["warning"], "no_review");
    review(&first, "editor", "pass", "").unwrap();
    assert!(review(&first, "fact-checker", "changes", "").is_err());
    review(&first, "fact-checker", "changes", "the second line").unwrap();
    assert_eq!(warnings(&first)[0]["warning"], "changes_requested");
    review(&first, "fact-checker", "pass", "").unwrap();
    assert_eq!(warnings(&first), json!([]));
    assert_eq!(warnings(&add())[0]["warning"], "no_review");
}

#[test]
fn a_letter_goes_to_the_job_it_was_written_for() {
    let store = Store::new();
    let (owl, fox) = (store.plain_ad("owl"), store.plain_ad("fox"));
    let input = json!({"kind": "cover_letter", "job_id": owl.job, "format": "markdown",
        "source": "Dear owls"});
    let letter = text(&store.ok("document_add", input)["document"]["document_id"]);
    let facts = json!({"kind": "facts", "format": "text", "source": "Speaks Galician",
        "confirmed_by": "Kim Example", "quote": "yes, I do"});
    let facts = text(&store.ok("document_add", facts)["document"]["document_id"]);
    let application = store.begin(&fox.listing);
    let prepare = |kind: &str, document: &str| {
        let files = json!([{"kind": kind, "name": "x.pdf", "sha256": "ab".repeat(32),
            "document_id": document}]);
        json!({"application_id": application, "payload": {"files": files}})
    };
    let error = store.fails(
        "application_prepare",
        prepare("cover_letter", &letter),
        "invalid_input",
    );
    assert!(error.message().contains("another job"));
    store.fails(
        "application_prepare",
        prepare("cv", &letter),
        "invalid_input",
    );
    store.fails(
        "application_prepare",
        prepare("other", &facts),
        "invalid_input",
    );

    // When both turn out to be one job, the letter is for it.
    let input = json!({"listing_id": owl.listing, "job_id": fox.job, "basis": "stated",
        "note": "the same"});
    store.ok("listing_move", input);
    store.ok("application_prepare", prepare("cover_letter", &letter));
}

#[test]
fn a_letter_goes_only_where_its_job_went() {
    let store = Store::new();
    let (owl, fox, elk) = (
        store.plain_ad("owl"),
        store.plain_ad("fox"),
        store.plain_ad("elk"),
    );
    let input = json!({"kind": "cover_letter", "job_id": owl.job, "format": "text",
        "source": "Dear owls"});
    let letter = text(&store.ok("document_add", input)["document"]["document_id"]);
    let input = json!({"listing_id": owl.listing, "job_id": fox.job, "basis": "stated",
        "note": "the same"});
    store.ok("listing_move", input);
    let application = store.begin(&elk.listing);
    let prepare =
        |letter: Value| json!({"application_id": application, "payload": {"cover_letter": letter}});
    let input = prepare(json!({"document_id": letter}));
    store.fails("application_prepare", input, "invalid_input");
    // What the user approves has to show.
    let input = prepare(json!({"text": "Dear elks\u{202e}"}));
    store.fails("application_prepare", input, "invalid_input");
}

#[test]
fn an_approval_does_not_take_a_letter_to_another_job() {
    let store = Store::new();
    let owl = store.plain_ad("owl");
    let second = store.ad(
        json!({"title": "owl keeper", "url": "https://copy.example.com/owl",
        "job_id": owl.job, "basis": "inferred"}),
    );
    let elk = store.plain_ad("elk");
    let input = json!({"kind": "cover_letter", "job_id": owl.job, "format": "text",
        "source": "Dear owls"});
    let letter = text(&store.ok("document_add", input)["document"]["document_id"]);
    let application = store.begin(&second.listing);
    let input = json!({"application_id": application,
        "payload": {"cover_letter": {"document_id": letter}}});
    let prepared = store.ok("application_prepare", input);
    let approval = store.approve(&text(&prepared["preparation_id"]));
    let input = json!({"listing_id": second.listing, "job_id": elk.job, "basis": "stated",
        "note": "it is the elk job"});
    store.ok("listing_move", input);
    let start = json!({"application_id": application, "approval_id": approval});
    let error = store.fails("application_send_start", start, "invalid_input");
    assert!(error.message().contains("another job"));
}

#[test]
fn a_template_with_requested_changes_is_reported() {
    let store = Store::new();
    let base = master(&store);
    let review = json!({"document_id": base, "reviewer": "editor", "verdict": "changes",
        "findings": "an old date"});
    store.ok("document_review_add", review);
    let application = store.begin(&store.plain_ad("owl").listing);
    let files = json!([{"kind": "cv", "name": "cv.pdf", "sha256": "ab".repeat(32),
        "document_id": base}]);
    let input = json!({"application_id": application, "payload": {"files": files}});
    let output = store.ok("application_prepare", input);
    assert_eq!(output["warnings"][0]["warning"], "changes_requested");
}

#[test]
fn a_letter_of_a_job_whose_ads_parted_goes_nowhere() {
    let store = Store::new();
    let (owl, fox, elk) = (
        store.plain_ad("owl"),
        store.plain_ad("fox"),
        store.plain_ad("elk"),
    );
    let to = |listing: &str, job: &str| {
        let input = json!({"listing_id": listing, "job_id": job, "basis": "stated", "note": "x"});
        store.ok("listing_move", input);
    };
    to(&fox.listing, &owl.job);
    let input = json!({"kind": "cover_letter", "job_id": owl.job, "format": "text",
        "source": "Dear owls"});
    let letter = text(&store.ok("document_add", input)["document"]["document_id"]);
    to(&fox.listing, &fox.job);
    to(&owl.listing, &elk.job);
    let application = store.begin(&fox.listing);
    let input = json!({"application_id": application,
        "payload": {"cover_letter": {"document_id": letter}}});
    store.fails("application_prepare", input, "invalid_input");
}

#[test]
fn many_facts_do_not_hide_the_cv() {
    let store = Store::new();
    let cv = master(&store);
    for index in 0..60 {
        store.ok(
            "document_add",
            json!({"kind": "facts", "name": format!("f{index}"), "format": "text",
                "source": "a", "confirmed_by": "Kim Example", "quote": "yes"}),
        );
    }
    let list = |input: Value| store.ok("document_list", input);
    let all = list(json!({"masters": true}));
    assert_eq!(all["documents"].as_array().unwrap().len(), 50);
    assert_eq!(all["total"], 61);
    let cvs = list(json!({"masters": true, "kind": "cv"}));
    assert_eq!(cvs["documents"][0]["document_id"], json!(cv));
    assert_eq!(cvs["total"], 1);
}

#[test]
fn an_unfinished_letter_is_reported() {
    let store = Store::new();
    let letter = MASTER.replace("Built things.", "Dear Other Company");
    let add = |input: Value| text(&store.ok("document_add", input)["document"]["document_id"]);
    let base = add(
        json!({"kind": "cover_letter", "format": "latex", "source": letter,
        "confirmed_by": "Kim Example", "quote": "my template"}),
    );
    let ad = store.plain_ad("owl");
    let make = |slots: Value, blocks: Value| {
        let id = add(
            json!({"kind": "cover_letter", "job_id": ad.job, "base_id": base,
            "slots": slots, "blocks": blocks}),
        );
        store.ok(
            "document_review_add",
            json!({"document_id": id, "reviewer": "fact-checker", "verdict": "pass"}),
        );
        id
    };
    let filled = make(json!({"acme.text": "Dear owls"}), json!(null));
    let kept = make(json!({}), json!(null));
    let dropped = make(json!({}), json!(["beta"]));
    let cv = master(&store);
    let application = store.begin(&ad.listing);
    for (kind, document, warnings) in [
        ("cover_letter", &filled, json!([])),
        ("cover_letter", &dropped, json!([])),
        (
            "cover_letter",
            &kept,
            json!([{"document_id": kept, "warning": "kept_slots"}]),
        ),
        (
            "cover_letter",
            &base,
            json!([{"document_id": base, "warning": "template"}]),
        ),
        // Whatever the file is called.
        (
            "other",
            &base,
            json!([{"document_id": base, "warning": "template"}]),
        ),
        ("cv", &cv, json!([])),
    ] {
        let files = json!([{"kind": kind, "name": "x.pdf", "sha256": "AB".repeat(32),
            "document_id": document}]);
        let input = json!({"application_id": application, "payload": {"files": files}});
        let output = store.ok("application_prepare", input);
        assert_eq!(output["warnings"], warnings, "{kind}");
    }
    // A hash in capitals is the same hash.
    let job = store.ok("job_get", json!({"job_id": ad.job})).to_string();
    assert!(job.contains(&"ab".repeat(32)) && !job.contains(&"AB".repeat(32)));
}

#[test]
fn facts_grow_and_can_be_for_one_job() {
    let store = Store::new();
    let (owl, fox) = (store.plain_ad("owl"), store.plain_ad("fox"));
    let input = |more: Value| {
        let mut input = json!({"kind": "facts", "name": "about", "source": "b \\%<slot x>\n",
            "confirmed_by": "Kim Example", "quote": "yes"});
        for (name, value) in more.as_object().unwrap() {
            input[name] = value.clone();
        }
        input
    };
    let add = |more: Value| store.ok("document_add", input(more))["document"].clone();
    let first = add(json!({"format": "text", "source": "a"}))["document_id"].clone();
    let second = add(json!({"base_id": first}));
    assert_eq!(
        (&second["version"], &second["format"]),
        (&json!(2), &json!("text"))
    );
    let read = store.ok(
        "document_get",
        json!({"document_id": second["document_id"]}),
    );
    assert_eq!(read["source"], "a\nb \\%<slot x>\n");
    assert_eq!(
        (&read["slots"], &read["given_slots"]),
        (&json!([]), &json!({}))
    );

    // For one job, with a list of its own under the same name.
    let of_owl = add(json!({"format": "text", "source": "likes owls", "job_id": owl.job}));
    assert_eq!(of_owl["version"], 1);
    let base = of_owl["document_id"].clone();
    let longer = add(json!({"base_id": base, "job_id": owl.job}))["document_id"].clone();
    let list = |input: Value| store.ok("document_list", input)["total"].clone();
    assert_eq!(list(json!({"masters": true})), 1);
    assert_eq!(list(json!({"kind": "facts", "job_id": owl.job})), 2);
    assert_eq!(list(json!({"kind": "facts", "job_id": fox.job})), 0);

    let latest = second["document_id"].clone();
    let cv = master(&store);
    for wrong in [
        json!({"base_id": first}),
        json!({"base_id": latest, "name": "other"}),
        json!({"base_id": latest, "job_id": owl.job}),
        json!({"base_id": longer, "job_id": fox.job}),
        json!({"base_id": longer}),
        json!({"base_id": cv}),
        json!({"base_id": latest, "format": "text"}),
        json!({"base_id": latest, "source": " "}),
        json!({"base_id": latest, "slots": {"a": "b"}}),
        json!({"base_id": latest, "quote": null}),
        json!({"format": "text", "job_id": owl.job, "confirmed_by": null}),
        json!({"format": "latex", "job_id": fox.job}),
    ] {
        store.fails("document_add", input(wrong), "invalid_input");
    }
    // A list written as LaTeX is no template either.
    let tex = add(json!({"format": "latex", "name": "tex"}))["document_id"].clone();
    let more = json!({"base_id": tex, "name": "tex", "source": "%<slot y>"});
    let tex = add(more)["document_id"].clone();
    let read = store.ok("document_get", json!({"document_id": tex}));
    assert_eq!(read["source"], "b \\%<slot x>\n%<slot y>");
    assert_eq!(read["slots"], json!([]));
    // They are never sent.
    let application = store.begin(&owl.listing);
    let files = json!([{"kind": "other", "name": "x", "sha256": "ab".repeat(32),
        "document_id": longer}]);
    let input = json!({"application_id": application, "payload": {"files": files}});
    store.fails("application_prepare", input, "invalid_input");
}

#[test]
fn the_name_of_a_file_is_not_stored_as_a_document() {
    let store = Store::new();
    let master = |kind: &str, source: &str| {
        json!({"kind": kind, "name": "a", "format": "latex",
        "source": source, "confirmed_by": "Kim Example", "quote": "yes"})
    };
    let input = master("cv", "@cv/master.tex\n");
    let error = store.fails("document_add", input, "invalid_input");
    assert_eq!(json!(error)["details"]["field"], "source");
    // The name of somebody on a site.
    store.ok("document_add", master("facts", "@kim"));
}

#[test]
fn the_letter_template_of_the_skills_can_be_filled() {
    let store = Store::new();
    let source =
        include_str!("../../../../skills/write-cover-letter/references/letter-template.tex");
    let master = store.ok(
        "document_add",
        json!({"kind": "cover_letter", "name": "english", "format": "latex", "source": source,
            "confirmed_by": "Kim Example", "quote": "use this one"}),
    );
    let slots: serde_json::Map<_, _> =
        ["recipient", "date", "subject", "opening", "body", "closing"]
            .iter()
            .map(|name| (format!("letter.{name}"), json!("One & two\n\nThree")))
            .collect();
    let letter = store.ok(
        "document_add",
        json!({"kind": "cover_letter", "job_id": store.plain_ad("owl").job, "name": "english",
            "base_id": master["document"]["document_id"], "slots": slots}),
    );
    assert_eq!(letter["kept_slots"], json!([]));
}

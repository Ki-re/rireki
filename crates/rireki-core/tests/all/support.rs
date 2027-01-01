//! A store and short ways to call it.

use std::cell::Cell;

use dodai::testkit::TestHome;
use dodai::{CallMeta, Error};
use rireki_core::{Rireki, open};
use serde_json::{Value, json};

pub struct Store {
    pub home: TestHome,
    pub rireki: Rireki,
    keys: Cell<u32>,
}

impl Store {
    pub fn new() -> Self {
        Self::at(TestHome::new())
    }

    /// The store that is or will be in this directory.
    pub fn at(home: TestHome) -> Self {
        let rireki = open(home.home()).unwrap();
        Self {
            home,
            rireki,
            keys: Cell::new(0),
        }
    }

    /// Calls with a new key where the operation takes one.
    pub fn call(&self, op: &str, input: Value) -> Result<Value, Error> {
        self.keys.set(self.keys.get() + 1);
        let takes_key = rireki_core::ops::registry().get(op).unwrap().input_schema["properties"]
            .get("idempotency_key")
            .is_some();
        let meta = CallMeta {
            actor: "tester".to_owned(),
            idempotency_key: takes_key.then(|| format!("k{}", self.keys.get())),
        };
        self.rireki.call(op, input, &meta)
    }

    #[track_caller]
    pub fn ok(&self, op: &str, input: Value) -> Value {
        match self.call(op, input) {
            Ok(output) => output,
            Err(error) => panic!("{op}: {}", json!(error)),
        }
    }

    #[track_caller]
    pub fn fails(&self, op: &str, input: Value, code: &str) -> Error {
        match self.call(op, input) {
            Ok(output) => panic!("{op} did not fail with {code}: {output}"),
            Err(error) => {
                assert_eq!(error.code().as_str(), code, "{}", json!(error));
                error
            }
        }
    }

    /// Adds an ad and returns its listing and job.
    #[track_caller]
    pub fn ad(&self, ad: Value) -> Ids {
        let output = self.ok("listing_add", ad);
        Ids {
            listing: text(&output["listing_id"]),
            job: text(&output["job"]["job_id"]),
        }
    }

    /// An ad that resembles no other one.
    #[track_caller]
    pub fn plain_ad(&self, name: &str) -> Ids {
        self.ad(json!({
            "title": format!("{name} keeper"),
            "employer": format!("{name} Works"),
            "url": format!("https://jobs.example.com/{name}"),
        }))
    }

    #[track_caller]
    pub fn begin(&self, listing: &str) -> String {
        let output = self.ok("application_begin", json!({"listing_id": listing}));
        text(&output["application_id"])
    }

    #[track_caller]
    pub fn prepare(&self, application: &str) -> String {
        let payload = json!({"note": "the profile of the site"});
        let input = json!({"application_id": application, "payload": payload});
        text(&self.ok("application_prepare", input)["preparation_id"])
    }

    #[track_caller]
    pub fn approve(&self, preparation: &str) -> String {
        let output = self.ok("application_approve", approval(preparation));
        text(&output["approval_id"])
    }

    #[track_caller]
    pub fn start(&self, application: &str, approval: &str) -> String {
        let input = json!({"application_id": application, "approval_id": approval});
        text(&self.ok("application_send_start", input)["attempt_id"])
    }

    /// From a claim to a send that nobody has confirmed: the application and the attempt.
    #[track_caller]
    pub fn send(&self, listing: &str) -> (String, String) {
        let application = self.begin(listing);
        let approval = self.approve(&self.prepare(&application));
        let attempt = self.start(&application, &approval);
        (application, attempt)
    }

    /// A whole application, sent and confirmed.
    #[track_caller]
    pub fn apply(&self, listing: &str) -> String {
        let (application, attempt) = self.send(listing);
        let output = self.ok("application_resolve", submitted(&attempt));
        assert_eq!(output["state"], "submitted");
        application
    }

    #[track_caller]
    pub fn outcome(&self, application: &str, result: &str) {
        let input = json!({"application_id": application, "result": result});
        self.ok("application_outcome", input);
    }

    #[track_caller]
    pub fn status(&self, job: &str) -> String {
        text(&self.ok("job_get", json!({"job_id": job}))["status"])
    }

    /// Everything in the store except what a look at it changes.
    pub fn snapshot(&self) -> String {
        let connection = self.rireki.database().connection();
        let mut all = String::new();
        for table in [
            "jobs",
            "listings",
            "applications",
            "attempts",
            "preparations",
            "approvals",
            "outcomes",
            "distinct_jobs",
            "employer_aliases",
            "documents",
            "reviews",
            "events",
        ] {
            let mut query = connection
                .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
                .unwrap();
            let columns = query.column_count();
            let mut rows = query.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                for column in 0..columns {
                    all += &format!("{:?}|", row.get_ref(column).unwrap());
                }
                all.push('\n');
            }
        }
        all
    }
}

pub struct Ids {
    pub listing: String,
    pub job: String,
}

pub fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

pub fn approval(preparation: &str) -> Value {
    json!({"preparation_id": preparation, "approved_by": "Kim Example", "quote": "yes, send it"})
}

pub fn submitted(attempt: &str) -> Value {
    json!({"attempt_id": attempt, "result": "submitted", "evidence": "confirmation page"})
}

pub fn not_submitted(attempt: &str) -> Value {
    json!({
        "attempt_id": attempt,
        "result": "not_submitted",
        "evidence": "the site lists no application",
        "confirmed_by": "Kim Example",
        "confirmed_quote": "I closed the other session and the site shows nothing",
    })
}

//! Backups and exports.

use std::fs;

use dodai::testkit::TestHome;
use rireki_core::open;
use serde_json::json;

use crate::support::Store;

#[test]
fn a_backup_of_a_store_in_use_is_a_whole_store() {
    let store = Store::new();
    let owl = store.plain_ad("owl");
    store.apply(&owl.listing);
    let other = TestHome::new();
    let path = other.path().join("rireki.db");

    // Another session is in the middle of a change, which the backup must not have.
    let writer = open(store.home.home()).unwrap();
    let connection = writer.database().connection();
    connection
        .execute_batch("BEGIN IMMEDIATE; UPDATE jobs SET skip_reason = 'half done'")
        .unwrap();
    let output = store.ok("store_backup", json!({"path": path}));
    connection.execute_batch("ROLLBACK").unwrap();

    assert_eq!(
        (&output["jobs"], &output["applications"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(output["bytes"], fs::metadata(&path).unwrap().len());
    let check =
        rusqlite::Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0));
    assert_eq!(check.unwrap(), "ok");
    let files = || fs::read_dir(other.path()).unwrap().count();
    assert_eq!(files(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let snapshot = store.snapshot();
    let restored = Store::at(other);
    assert_eq!(restored.snapshot(), snapshot);
    assert_eq!(restored.status(&owl.job), "submitted");
    restored.plain_ad("fox");
}

#[test]
fn no_file_is_overwritten_and_a_failure_leaves_none() {
    let store = Store::new();
    let directory = TestHome::new();
    let path = directory.path().join("taken");
    fs::write(&path, "mine").unwrap();
    for op in ["store_backup", "job_export"] {
        let error = store.fails(op, json!({"path": path}), "conflict");
        assert_eq!(error.details()["reason"], "file_exists");
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
        store.fails(op, json!({"path": "relative.db"}), "invalid_input");
        let missing = directory.path().join("SECRET").join("x");
        let error = store.fails(op, json!({"path": missing}), "io");
        assert!(!json!(error).to_string().contains("SECRET"));
    }
    // SQLite would delete these next to a new database.
    for part in ["-journal", "-wal", "-shm"] {
        let beside = directory.path().join(format!("new{part}"));
        fs::write(&beside, "mine").unwrap();
        for op in ["store_backup", "job_export"] {
            let path = directory.path().join("new");
            store.fails(op, json!({"path": path}), "conflict");
            assert!(!path.exists());
            assert_eq!(fs::read_to_string(&beside).unwrap(), "mine");
            let part = store.home.path().join(format!("rireki.db{part}"));
            store.fails(op, json!({"path": part}), "invalid_input");
        }
        fs::remove_file(beside).unwrap();
    }
    let path = store.home.path().join("rireki.db-JOURNAL");
    store.fails("store_backup", json!({"path": path}), "invalid_input");
    #[cfg(windows)]
    {
        let path = store.home.path().join("rireki.db-journal.");
        store.fails("store_backup", json!({"path": path}), "invalid_input");
    }
    let own = store.home.path().join("rireki.db");
    store.fails(
        "store_backup",
        json!({"path": own, "overwrite": true}),
        "invalid_input",
    );
}

#[test]
fn a_file_is_replaced_only_when_asked_and_a_directory_gets_a_name() {
    let store = Store::new();
    store.plain_ad("owl");
    let directory = TestHome::new();
    for (op, name) in [
        ("store_backup", "rireki-backup.db"),
        ("job_export", "rireki-jobs.csv"),
    ] {
        let path = directory.path().join(name);
        fs::write(&path, "mine").unwrap();
        let input = json!({"path": directory.path()});
        store.fails(op, input, "conflict");
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
        let input = json!({"path": directory.path(), "overwrite": true});
        let output = store.ok(op, input);
        assert_eq!(output["path"], json!(path));
        assert!(fs::metadata(&path).unwrap().len() > 100);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}

/// Windows would offer the sign-in of the user to the host as soon as it looks at such a path.
#[cfg(windows)]
#[test]
fn no_file_is_written_to_another_machine() {
    let store = Store::new();
    for path in [
        r"\\127.0.0.1\SECRET\x.db",
        "//127.0.0.1/SECRET/x.db",
        r"\\?\UNC\127.0.0.1\SECRET\x.db",
        r"\\.\pipe\SECRET",
    ] {
        for op in ["store_backup", "job_export"] {
            let error = json!(store.fails(op, json!({"path": path}), "invalid_input"));
            let error = error.to_string();
            assert!(error.contains("local disk"), "{error}");
            assert!(!error.contains("SECRET"), "{error}");
        }
    }
}

#[test]
fn an_export_has_every_ad_and_runs_no_formula() {
    let store = Store::new();
    let directory = TestHome::new();
    let path = directory.path().join("jobs.csv");
    let evil = store.ad(
        json!({"title": "=HYPERLINK(\"https://evil.example\",\"x\")",
        "employer": "@Example, \"Inc\"", "city": "A Coruña", "url": "https://example.com/1",
        "pay": {"min": 30000, "currency": "EUR", "period": "year"}, "closes_on": "2026-12-24"}),
    );
    store.apply(&evil.listing);
    let claimed = store.plain_ad("owl");
    store.begin(&claimed.listing);
    store.plain_ad("fox");
    let output = store.ok("job_export", json!({"path": path}));
    assert_eq!(output["rows"], 3);
    let table = fs::read_to_string(&path).unwrap();
    let lines: Vec<_> = table.trim_start_matches('\u{feff}').lines().collect();
    assert_eq!(lines.len(), 4);
    let columns = lines[0].split(',').count();
    // Newest first.
    for line in &lines[1..3] {
        assert_eq!(line.split("\",\"").count(), columns, "{line}");
    }
    assert!(lines[3].contains(
        "\"'=HYPERLINK(\"\"https://evil.example\"\",\"\"x\"\")\",\"'@Example, \"\"Inc\"\"\""
    ));
    assert!(lines[3].contains("\"A Coruña\"") && lines[3].contains("\"30000\",\"\",\"EUR\""));
    assert!(lines[3].contains("\"2026-12-24\"") && lines[3].contains("\"submitted\""));
    // A claim has no day on which it was sent.
    assert!(lines[2].ends_with("\"claimed\",\"\",\"\""), "{}", lines[2]);
    assert!(lines[1].ends_with("\"\",\"\",\"\",\"\""), "{}", lines[1]);
}

#[test]
fn an_export_gives_a_day_of_sending_only_when_it_is_known() {
    let store = Store::new();
    let directory = TestHome::new();
    for (name, state, on) in [
        ("owl", "submitted", json!(null)),
        ("fox", "submitted", json!("2026-11-02")),
        ("elk", "unconfirmed", json!("2026-11-03")),
    ] {
        let application = json!({"state": state, "evidence": "a mail", "on": on});
        store.ok(
            "application_record",
            json!({"listing_id": store.plain_ad(name).listing, "application": application}),
        );
    }
    store.ad(json!({"title": "Foo;=1+1;\"x\"", "url": "https://example.com/1"}));
    let path = directory.path().join("jobs.csv");
    store.ok("job_export", json!({"path": path}));
    let table = fs::read_to_string(&path).unwrap();
    let lines: Vec<_> = table.lines().collect();
    assert!(lines[1].contains("\"Foo;'=1+1;\"\"x\"\"\""), "{}", lines[1]);
    for (line, end) in [
        (lines[2], "\"unconfirmed\",\"\",\"\""),
        (lines[3], "\"submitted\",\"2026-11-02\",\"\""),
        (lines[4], "\"submitted\",\"\",\"\""),
    ] {
        assert!(line.ends_with(end), "{line}");
    }
}

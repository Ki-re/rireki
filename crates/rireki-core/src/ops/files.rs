//! Copies of the store that the user keeps: a backup and a table.

use std::fs::{self, File};
use std::io::Write as _;
use std::path::Path;

use dodai::op::{OpKind, Paths};
use dodai::validate::invalid;
use dodai::{Error, Op, Result};
use rusqlite::Connection;
use rusqlite::backup::{Backup, StepResult};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::board::Board;
use crate::model::{Day, ListingId};
use crate::store::{Env, Tx};

/// Creates the file, which must not exist, and lets `fill` write it. A failure leaves none behind.
fn create<T>(path: &str, fill: impl FnOnce(File, &Path) -> Result<T>) -> Result<T> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(invalid("path", "must be an absolute path"));
    }
    // Windows drops dots and spaces at the end and has no capitals in names.
    let path = &std::path::absolute(path).map_err(|error| failed(&error))?;
    let name = path.to_string_lossy();
    // SQLite takes files with these endings for parts of the database next to them: it would delete
    // what is there, or a new file with such a name.
    let parts = ["-journal", "-wal", "-shm"];
    if parts
        .iter()
        .any(|part| name.to_ascii_lowercase().ends_with(part))
    {
        return Err(invalid("path", "must not end like a part of a database"));
    }
    for part in parts {
        if fs::symlink_metadata(format!("{name}{part}")).is_ok() {
            return Err(Error::conflict(
                "file_exists",
                format!("there is a file already whose name is `path` with `{part}`"),
            )
            .with_hint("It may hold data of a database. Choose another name."));
        }
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => {
            Error::conflict("file_exists", "there is a file at `path` already")
                .with_hint("Nothing is overwritten. Choose another name.")
        }
        _ => failed(&error),
    })?;
    let filled = fill(file, path);
    if filled.is_err() {
        // The first error says more than one about the cleanup.
        let _ = fs::remove_file(path);
    }
    filled
}

/// Names no path: an error does not repeat what was sent.
fn failed(error: &std::io::Error) -> Error {
    Error::io(format!("cannot write the file at `path`: {error}"))
        .with_hint("Check that its directory exists and can be written to.")
}

/// Writes a backup.
pub struct StoreBackup;

/// Where to.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StoreBackupInput {
    /// The absolute path of the new file, such as `/backups/rireki-2026-12-24.db`. Its directory
    /// has to exist, the file must not.
    pub path: String,
}

/// What the backup holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StoreBackupOutput {
    /// Its size.
    pub bytes: u64,
    /// The jobs in it.
    pub jobs: u32,
    /// The applications in it, with those given up.
    pub applications: u32,
}

impl Op<Env> for StoreBackup {
    const NAME: &'static str = "store_backup";
    const DESCRIPTION: &'static str = "Write a complete, checked copy of the store to a new file, \
        also while other sessions use it. It holds private data: call it when the user wants a \
        backup and put it where they say. `rireki guide` says how to restore one.";
    const KIND: OpKind = OpKind::Read;
    const PATHS: Paths = Paths::Writes;
    type Input = StoreBackupInput;
    type Output = StoreBackupOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &StoreBackupInput, (): ()) -> Result<StoreBackupOutput> {
        create(&input.path, |file, path| {
            drop(file);
            let (jobs, applications) = copy(tx, path).map_err(|error| match error {
                // The text of an error on opening has the path.
                rusqlite::Error::SqliteFailure(code, _) => {
                    Error::io(format!("cannot write the backup: {code}"))
                }
                _ => Error::io("cannot write the backup"),
            })?;
            let bytes = fs::metadata(path).map_err(|error| failed(&error))?.len();
            Ok(StoreBackupOutput {
                bytes,
                jobs,
                applications,
            })
        })
    }
}

/// Copies what this transaction sees, and reads the copy.
fn copy(tx: &Tx<'_>, path: &Path) -> rusqlite::Result<(u32, u32)> {
    let mut target = Connection::open(path)?;
    // All pages in one step. Nothing can lock a new file or what this transaction reads.
    if Backup::new(tx.conn(), &mut target)?.step(-1)? != StepResult::Done {
        return Err(rusqlite::Error::InvalidQuery);
    }
    // One file, without the two that the WAL mode of the store would put next to it.
    target.pragma_update_and_check(None, "journal_mode", "DELETE", |_| Ok(()))?;
    target.query_row("PRAGMA quick_check", [], |row| {
        match row.get::<_, String>(0)?.as_str() {
            "ok" => Ok(()),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    })?;
    target.query_row(
        "SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM applications)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// Writes a table of the jobs.
pub struct JobExport;

/// Where to.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobExportInput {
    /// The absolute path of the new CSV file, such as `/home/me/jobs.csv`. Its directory has to
    /// exist, the file must not.
    pub path: String,
}

/// What the table holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobExportOutput {
    /// Its rows, without the header.
    pub rows: u32,
}

const COLUMNS: &str = "job_id,title,employer,employer_basis,status,advertiser,city,source,url,\
    pay_min,pay_max,pay_currency,pay_period,posted_on,closes_on,application_id,application_state,\
    sent_on,result";

impl Op<Env> for JobExport {
    const NAME: &'static str = "job_export";
    const DESCRIPTION: &'static str = "Write a table of all ads, each with its job and its \
        application, as a CSV file for a spreadsheet. Texts of ads, letters and CVs are not in it, \
        nor are applications that were given up. It cannot be imported again: for a backup use \
        `store_backup`.";
    const KIND: OpKind = OpKind::Read;
    const PATHS: Paths = Paths::Writes;
    type Input = JobExportInput;
    type Output = JobExportOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &JobExportInput, (): ()) -> Result<JobExportOutput> {
        let (table, rows) = table(tx)?;
        create(&input.path, |mut file, _| {
            file.write_all(table.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|error| failed(&error))
        })?;
        Ok(JobExportOutput { rows })
    }
}

/// The table and the number of its rows: one for each ad, or for each application made through it.
fn table(tx: &Tx<'_>) -> Result<(String, u32)> {
    let board = Board::load(tx)?;
    let mut dates = tx
        .conn()
        .prepare_cached("SELECT posted_on, closes_on FROM listings WHERE id = ?1")?;
    // By the mark at the start, spreadsheets know that it is UTF-8.
    let mut table = format!("\u{feff}{COLUMNS}\r\n");
    let mut rows = 0;
    for job in board.jobs() {
        let (employer, basis) = board.employer(job).unzip();
        for ad in board.ads(job) {
            let (posted, closes): (Option<Day>, Option<Day>) =
                dates.query_row([ad.id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let text = |value: Option<String>| value.unwrap_or_default();
            let pay = ad.pay.as_ref();
            let of_ad = [
                job.to_string(),
                ad.title.clone(),
                text(employer.clone()),
                text(basis.map(|basis| basis.as_str().to_owned())),
                board.status(job).as_str().to_owned(),
                ad.advertiser.clone(),
                ad.city.clone(),
                ad.source.clone(),
                text(ad.url.clone()),
                text(pay.and_then(|pay| pay.min).map(|amount| amount.to_string())),
                text(pay.and_then(|pay| pay.max).map(|amount| amount.to_string())),
                text(pay.map(|pay| pay.currency.clone())),
                text(pay.map(|pay| pay.period.as_str().to_owned())),
                text(posted.map(|day| day.to_string())),
                text(closes.map(|day| day.to_string())),
            ];
            let made = |listing: ListingId| {
                let sent = board.sent(job).iter();
                sent.filter(move |sent| sent.listing == listing)
            };
            let mut applications: Vec<_> = made(ad.id)
                .map(|sent| {
                    let brief = &sent.brief;
                    [
                        sent.id.to_string(),
                        sent.state.as_str().to_owned(),
                        text(sent.sent_on.map(|day| day.to_string())),
                        text(brief.result.map(|result| result.as_str().to_owned())),
                    ]
                })
                .collect();
            if applications.is_empty() {
                applications.push(Default::default());
            }
            for application in applications {
                let fields: Vec<_> = of_ad.iter().chain(&application).map(|f| cell(f)).collect();
                table.push_str(&fields.join(","));
                table.push_str("\r\n");
                rows += 1;
            }
        }
    }
    Ok((table, rows))
}

/// A quoted field. An ad is written by a stranger, and a spreadsheet runs what starts like a
/// formula; an apostrophe in front makes it text. Where a spreadsheet separates fields by semicolons
/// or tabs, one can also start inside of this field.
fn cell(text: &str) -> String {
    let mut cell = String::from("\"");
    let mut is_start = true;
    for c in text.chars() {
        if is_start && "=+-@\t\r＝＋－＠".contains(c) {
            cell.push('\'');
        }
        if c == '"' {
            cell.push('"');
        }
        cell.push(c);
        is_start = [';', '\t', '\r', '\n'].contains(&c);
    }
    cell.push('"');
    cell
}

//! Copies of the store that the user keeps: a backup and a table.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::Path;

use dodai::op::{OpKind, Paths};
use dodai::validate::invalid;
use dodai::{Error, Op, Result};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, MAIN_DB};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::board::Board;
use crate::model::{Day, ListingId};
use crate::store::{Env, Tx};

/// Writes what `make` gives to the file `path`, or to `filename` in the directory `path`. Returns
/// where it is and what else `make` gives.
fn write<T>(
    tx: &Tx<'_>,
    path: &str,
    filename: &str,
    overwrite: bool,
    make: impl FnOnce() -> Result<(Vec<u8>, T)>,
) -> Result<(String, T)> {
    // SQLite takes files with these endings for parts of the database next to them.
    let parts = ["-journal", "-wal", "-shm"];
    let lower = path.to_ascii_lowercase();
    if parts.iter().any(|part| lower.ends_with(part)) {
        return Err(invalid("path", "must not end like a part of a database"));
    }
    let files = &tx.env().files;
    let mut made = None;
    let written = files.write_dest("path", path, filename, overwrite, |file| {
        // Only here is the path known to be on a local disk.
        let mut target = Path::new(path).to_owned();
        if target.is_dir() {
            target.push(filename);
        }
        for part in parts {
            let mut beside = target.clone().into_os_string();
            beside.push(part);
            if fs::symlink_metadata(beside).is_ok() {
                return Err(Error::conflict(
                    "file_exists",
                    format!("there is a file already whose name is that of `path` with `{part}`"),
                )
                .with_hint("It may hold data of a database. Choose another name."));
            }
        }
        let (content, rest) = make()?;
        made = Some(rest);
        make_private(file)
            .and_then(|()| file.write_all(&content))
            .map_err(|error| files.write_failed("path", &error))
    })?;
    let rest = made.ok_or_else(|| Error::internal("a file was written without its content"))?;
    Ok((written.to_string_lossy().into_owned(), rest))
}

/// Only the user may read a copy of the store. Windows goes by the directory.
fn make_private(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

/// Writes a backup.
pub struct StoreBackup;

/// Where to.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StoreBackupInput {
    /// The absolute path of the new file on a local disk, such as `/backups/rireki-2026-12-24.db`,
    /// or of a directory for `rireki-backup.db`. The directory has to exist.
    pub path: String,
    /// Replace a file that is there.
    #[serde(default)]
    pub overwrite: bool,
}

/// What the backup holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StoreBackupOutput {
    /// Where it is.
    pub path: String,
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
        let (path, (bytes, jobs, applications)) =
            write(tx, &input.path, "rireki-backup.db", input.overwrite, || {
                let (content, jobs, applications) =
                    copy(tx).map_err(|_| Error::io("cannot copy the store for the backup"))?;
                let bytes = content.len() as u64;
                Ok((content, (bytes, jobs, applications)))
            })?;
        Ok(StoreBackupOutput {
            path,
            bytes,
            jobs,
            applications,
        })
    }
}

/// Copies what this transaction sees, and reads the copy.
// ponytail: the copy is in memory, because SQLite opens no file handle. Stores are a few megabytes.
fn copy(tx: &Tx<'_>) -> rusqlite::Result<(Vec<u8>, u32, u32)> {
    let mut target = Connection::open_in_memory()?;
    // All pages in one step. Nothing can lock a new database or what this transaction reads.
    if Backup::new(tx.conn(), &mut target)?.step(-1)? != StepResult::Done {
        return Err(rusqlite::Error::InvalidQuery);
    }
    target.query_row("PRAGMA quick_check", [], |row| {
        match row.get::<_, String>(0)?.as_str() {
            "ok" => Ok(()),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    })?;
    let (jobs, applications) = target.query_row(
        "SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM applications)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok((target.serialize(MAIN_DB)?.to_vec(), jobs, applications))
}

/// Writes a table of the jobs.
pub struct JobExport;

/// Where to.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobExportInput {
    /// The absolute path of the new CSV file on a local disk, such as `/home/me/jobs.csv`, or of a
    /// directory for `rireki-jobs.csv`. The directory has to exist.
    pub path: String,
    /// Replace a file that is there.
    #[serde(default)]
    pub overwrite: bool,
}

/// What the table holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobExportOutput {
    /// Where it is.
    pub path: String,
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
        let (path, rows) = write(tx, &input.path, "rireki-jobs.csv", input.overwrite, || {
            let (table, rows) = table(tx)?;
            Ok((table.into_bytes(), rows))
        })?;
        Ok(JobExportOutput { path, rows })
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

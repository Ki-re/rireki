//! Applications that happened outside, one by one or in bulk with their ads.

use dodai::op::{Idempotency, OpKind, Paths};
use dodai::validate::{invalid, line};
use dodai::{Error, Op, Result, text_enum};
use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::board::Board;
use crate::model::{
    ApplicationId, ApplicationState, AttemptId, AttemptResult, Candidate, Day, ListingId, Outcome,
    optional_note, required_note,
};
use crate::ops::applications::{Application, check_day, set_state};
use crate::ops::listings::{ListingInput, job_of, save};
use crate::ops::sending::{add_outcome, settle};
use crate::store::{Env, Tx, event};

const MAX_ROWS: usize = 500;

text_enum! {
    /// What is known about a past application.
    PastState {
        /// It was sent.
        Submitted = "submitted",
        /// It may have been sent; nobody knows.
        Unconfirmed = "unconfirmed",
    }
}

/// An application that happened outside this tool.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PastApplication {
    /// What is known about it.
    pub state: PastState,
    /// What shows that, such as `listed under applied jobs`. Required for `submitted`.
    #[serde(default)]
    pub evidence: Option<String>,
    /// The day it was sent, when known.
    #[serde(default)]
    pub on: Option<Day>,
    /// The latest result, when known.
    #[serde(default)]
    pub result: Option<Outcome>,
    /// The day of the result. Of an interview or a screening the day it takes place.
    #[serde(default)]
    pub result_on: Option<Day>,
    /// Identifies this application in its source, so that it is recorded once. Default: the
    /// listing and the day.
    #[serde(default)]
    pub history_key: Option<String>,
    /// A note.
    #[serde(default)]
    pub note: Option<String>,
}

text_enum! {
    /// What recording a past application did.
    PastAction {
        /// It is a new record.
        Added = "added",
        /// The record existed and is now known to have been sent, or has its first result.
        Updated = "updated",
        /// The record existed and nothing is new.
        Unchanged = "unchanged",
    }
}

/// The record and what happened to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PastReply {
    /// The record.
    pub application_id: ApplicationId,
    /// What happened to it.
    pub action: PastAction,
    /// Claims on the same job that were given up because of it. Their sessions must not submit.
    pub abandoned_claims: Vec<ApplicationId>,
}

/// Records a past application, once per key. It blocks on its own and changes no other
/// application, except that it gives up a claim on the same job.
fn record(tx: &Tx<'_>, listing: ListingId, past: &PastApplication) -> Result<PastReply> {
    let note = optional_note("note", past.note.as_deref())?;
    let evidence = match past.state {
        PastState::Submitted => {
            required_note("evidence", past.evidence.as_deref().unwrap_or_default())?
        }
        PastState::Unconfirmed => optional_note("evidence", past.evidence.as_deref())?,
    };
    if past.result.is_some() && past.state != PastState::Submitted {
        return Err(invalid("result", "needs the state `submitted`")
            .with_hint("An answer shows that it was sent."));
    }
    check_day(tx, "on", past.on, None)?;
    check_day(tx, "result_on", past.result_on, past.result)?;
    let key = match past.history_key.as_deref().map(str::trim) {
        Some("") | None => {
            let day = past.on.map(|day| day.to_string()).unwrap_or_default();
            format!("{listing}@{day}")
        }
        Some(key) => {
            line("history_key", key)?;
            key.to_owned()
        }
    };
    let known: Option<ApplicationId> = tx
        .conn()
        .prepare_cached("SELECT id FROM applications WHERE history_key = ?1")?
        .query_row([&key], |row| row.get(0))
        .optional()?;
    let (application, mut action) = match known {
        Some(id) => {
            let application = Application::find(tx, id)?;
            if application.job == job_of(tx, listing)? {
                (application, PastAction::Unchanged)
            } else if application.state == ApplicationState::Abandoned {
                // It was taken back there, so the key is free for where it belongs.
                tx.conn().execute(
                    "UPDATE applications SET history_key = history_key || ' ' || id WHERE id = ?1",
                    [id],
                )?;
                (insert(tx, listing, past, &key, &note)?, PastAction::Added)
            } else {
                return Err(Error::conflict(
                    "history_key_used",
                    "this `history_key` is of an application to another job",
                )
                .with_detail("application_id", id)
                .with_detail("job_id", application.job)
                .with_hint(
                    "Use a key that is unique in its source, or leave it out. If it was \
                            recorded for the wrong ad, take it back there first with \
                            `application_resolve` and `not_submitted`.",
                ));
            }
        }
        None => (insert(tx, listing, past, &key, &note)?, PastAction::Added),
    };

    let is_sent = past.state == PastState::Submitted;
    if is_sent && application.state != ApplicationState::Submitted {
        let attempt: AttemptId = tx.conn().query_row(
            "SELECT id FROM attempts WHERE application_id = ?1 ORDER BY seq DESC LIMIT 1",
            [application.id],
            |row| row.get(0),
        )?;
        settle(tx, attempt, AttemptResult::Submitted, &evidence, None)?;
        set_state(tx, &application, ApplicationState::Submitted)?;
        if action == PastAction::Unchanged {
            action = PastAction::Updated;
        }
    }
    // A later correction here wins over what the source said first.
    let has_outcome: bool = tx.conn().query_row(
        "SELECT EXISTS (SELECT 1 FROM outcomes WHERE application_id = ?1)",
        [application.id],
        |row| row.get(0),
    )?;
    if let Some(result) = past.result
        && !has_outcome
    {
        add_outcome(tx, &application, result, (past.result_on, None), "")?;
        if action == PastAction::Unchanged {
            action = PastAction::Updated;
        }
    }

    let mut abandoned_claims = Vec::new();
    if action != PastAction::Unchanged {
        let detail = json!({"action": action, "state": past.state, "history_key": key});
        event(tx, "past_recorded", application.about(), &detail)?;
        abandoned_claims = abandon_claims(tx, &application)?;
    }
    Ok(PastReply {
        application_id: application.id,
        action,
        abandoned_claims,
    })
}

/// A new record. Until `record` settles its attempt it is unconfirmed.
fn insert(
    tx: &Tx<'_>,
    listing: ListingId,
    past: &PastApplication,
    key: &str,
    note: &str,
) -> Result<Application> {
    let id: ApplicationId = tx.new_id();
    tx.conn().execute(
        "INSERT INTO applications (id, listing_id, origin, state, history_key, happened_on, note,
           actor, created_at, updated_at)
         VALUES (?1, ?2, 'past', 'unconfirmed', ?3, ?4, ?5, ?6, ?7, ?7)",
        params![id, listing, key, past.on, note, tx.actor(), tx.now()],
    )?;
    let evidence = past.evidence.as_deref().unwrap_or_default().trim();
    tx.conn().execute(
        "INSERT INTO attempts (id, application_id, actor, started_at, evidence)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![tx.new_id::<AttemptId>(), id, tx.actor(), tx.now(), evidence],
    )?;
    Application::find(tx, id)
}

/// Gives up the claims on the job of this record. A send that runs stays as it is.
fn abandon_claims(tx: &Tx<'_>, record: &Application) -> Result<Vec<ApplicationId>> {
    let mut query = tx.conn().prepare_cached(
        "SELECT a.id FROM applications a JOIN listings l ON l.id = a.listing_id
         WHERE l.job_id = ?1 AND a.state = 'claimed'",
    )?;
    let claims: Vec<ApplicationId> = query
        .query_map([record.job], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in &claims {
        let claim = Application::find(tx, *id)?;
        tx.conn().execute(
            "UPDATE applications SET release_reason = ?2 WHERE id = ?1",
            params![id, "a past application to this job was recorded"],
        )?;
        set_state(tx, &claim, ApplicationState::Abandoned)?;
        let detail = json!({"because_of": record.id});
        event(tx, "application_released", claim.about(), &detail)?;
    }
    Ok(claims)
}

/// Records one past application.
pub struct ApplicationRecord;

/// To which ad, and what is known.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationRecordInput {
    /// The ad it was made through.
    pub listing_id: ListingId,
    /// What is known about it.
    pub application: PastApplication,
}

impl Op<Env> for ApplicationRecord {
    const NAME: &'static str = "application_record";
    const DESCRIPTION: &'static str = "Record an application that was made outside this tool, \
        such as by the user by hand. Use the state `unconfirmed` when nobody knows whether it \
        went out. Never use it in place of `application_begin` for an application you make.";
    const KIND: OpKind = OpKind::Write {
        idempotency: Idempotency::Required,
    };
    const PATHS: Paths = Paths::None;
    type Input = ApplicationRecordInput;
    type Output = PastReply;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &ApplicationRecordInput, (): ()) -> Result<PastReply> {
        job_of(tx, input.listing_id)?;
        record(tx, input.listing_id, &input.application)
    }
}

/// Adds many ads at once.
pub struct Import;

/// One ad, with what was sent for it.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportRow {
    /// The ad.
    pub listing: ListingInput,
    /// A past application made through it.
    #[serde(default)]
    pub application: Option<PastApplication>,
}

/// The rows.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportInput {
    /// At most 500 ads.
    pub rows: Vec<ImportRow>,
    /// Report what would happen and change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

/// What happened.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImportOutput {
    /// Whether nothing was changed because it was a dry run.
    pub dry_run: bool,
    /// Ads that were not stored before.
    pub listings_added: u32,
    /// Ads that were stored already. They were not changed.
    pub listings_known: u32,
    /// Past applications that were not recorded before.
    pub applications_added: u32,
    /// Records that are now known to have been sent, or have their first result.
    pub applications_updated: u32,
    /// Records with nothing new.
    pub applications_unchanged: u32,
    /// Rows that were left out, and why. The others took effect.
    pub failed: Vec<FailedRow>,
    /// Added ads whose job may be one that is stored too. Nothing was joined.
    pub possible_duplicates: Vec<ImportedDuplicate>,
    /// Claims that were given up because their job has a past application.
    pub abandoned_claims: Vec<ApplicationId>,
}

/// A row that was left out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FailedRow {
    /// Its place in `rows`, from 0.
    pub row: u32,
    /// The error.
    pub error: Value,
}

/// An added ad with the jobs that may be the same.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImportedDuplicate {
    /// Its place in `rows`, from 0.
    pub row: u32,
    /// The jobs. In a dry run a job that is new itself has an id that does not last.
    pub candidates: Vec<Candidate>,
}

impl Op<Env> for Import {
    const NAME: &'static str = "import";
    const DESCRIPTION: &'static str = "Add up to 500 ads at once, each with a past application \
        if there was one. Start with `dry_run: true`. Importing the same rows again changes \
        nothing. It joins nothing: it reports jobs that may be the same.";
    const KIND: OpKind = OpKind::Write {
        idempotency: Idempotency::Required,
    };
    const PATHS: Paths = Paths::None;
    type Input = ImportInput;
    type Output = ImportOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &ImportInput, (): ()) -> Result<ImportOutput> {
        if input.rows.is_empty() || input.rows.len() > MAX_ROWS {
            return Err(invalid("rows", "must have 1 to 500 entries"));
        }
        tx.conn().execute_batch("SAVEPOINT import")?;
        let output = import(tx, input)?;
        if input.dry_run {
            tx.conn().execute_batch("ROLLBACK TO import")?;
        }
        tx.conn().execute_batch("RELEASE import")?;
        Ok(output)
    }
}

fn import(tx: &Tx<'_>, input: &ImportInput) -> Result<ImportOutput> {
    let mut output = ImportOutput {
        dry_run: input.dry_run,
        ..ImportOutput::default()
    };
    let mut added = Vec::new();
    for (row, entry) in (0_u32..).zip(&input.rows) {
        // A row takes effect whole or not at all.
        tx.conn().execute_batch("SAVEPOINT import_row")?;
        let done = save(tx, &entry.listing, false).and_then(|saved| {
            let past = entry.application.as_ref();
            let past = past
                .map(|past| record(tx, saved.listing, past))
                .transpose()?;
            Ok((saved, past))
        });
        match done {
            Ok((saved, past)) => {
                if saved.is_new {
                    output.listings_added += 1;
                    added.push((row, saved.job));
                } else {
                    output.listings_known += 1;
                }
                if let Some(past) = past {
                    *match past.action {
                        PastAction::Added => &mut output.applications_added,
                        PastAction::Updated => &mut output.applications_updated,
                        PastAction::Unchanged => &mut output.applications_unchanged,
                    } += 1;
                    output.abandoned_claims.extend(past.abandoned_claims);
                }
            }
            Err(error) if is_of_the_row(&error) => {
                tx.conn().execute_batch("ROLLBACK TO import_row")?;
                let error = serde_json::to_value(&error)
                    .map_err(|error| Error::internal(format!("cannot write an error: {error}")))?;
                output.failed.push(FailedRow { row, error });
            }
            Err(error) => return Err(error),
        }
        tx.conn().execute_batch("RELEASE import_row")?;
    }
    let board = Board::load(tx)?;
    for (row, job) in added {
        let candidates = board.candidates(job);
        if !candidates.is_empty() {
            output
                .possible_duplicates
                .push(ImportedDuplicate { row, candidates });
        }
    }
    Ok(output)
}

/// Whether the caller can correct the row. Anything else is a problem of the store.
fn is_of_the_row(error: &Error) -> bool {
    (2..=4).contains(&error.code().exit_code())
}

//! Reading applications, and the one place that changes their state.

use dodai::op::{OpKind, Paths};
use dodai::time::Timestamp;
use dodai::validate::invalid;
use dodai::{Error, Json, Op, Result};
use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{
    ApplicationId, ApplicationState, ApprovalId, AttemptId, AttemptResult, Day, JobId, ListingId,
    Origin, Outcome, PreparationId, code,
};
use crate::ops::sending::Payload;
use crate::store::{About, Env, Tx};

/// What decides about an application.
#[derive(Debug, Clone)]
pub(crate) struct Application {
    pub id: ApplicationId,
    pub job: JobId,
    pub listing: ListingId,
    pub origin: Origin,
    pub state: ApplicationState,
    pub supersedes: Vec<ApplicationId>,
}

impl Application {
    pub(crate) fn find(tx: &Tx<'_>, id: ApplicationId) -> Result<Self> {
        tx.conn()
            .prepare_cached(
                "SELECT a.id, l.job_id, a.listing_id, a.origin, a.state, a.supersedes
                 FROM applications a JOIN listings l ON l.id = a.listing_id WHERE a.id = ?1",
            )?
            .query_row([id], |row| {
                let Json(supersedes) = row.get(5)?;
                Ok(Self {
                    id: row.get(0)?,
                    job: row.get(1)?,
                    listing: row.get(2)?,
                    origin: row.get(3)?,
                    state: row.get(4)?,
                    supersedes,
                })
            })
            .optional()?
            .ok_or_else(|| Error::not_found("application", id))
    }

    pub(crate) fn about(&self) -> About {
        About {
            job: Some(self.job),
            listing: Some(self.listing),
            application: Some(self.id),
        }
    }
}

/// Changes the state. The callers have checked that the change is allowed.
pub(crate) fn set_state(
    tx: &Tx<'_>,
    application: &Application,
    state: ApplicationState,
) -> Result<()> {
    tx.conn()
        .prepare_cached("UPDATE applications SET state = ?2, updated_at = ?3 WHERE id = ?1")?
        .execute(params![application.id, state, tx.now()])?;
    Ok(())
}

/// The error for a step that this state does not allow. `step` completes "cannot …".
pub(crate) fn wrong_state(tx: &Tx<'_>, application: &Application, step: &str) -> Error {
    let attempts: Vec<AttemptId> = match open_attempts(tx, application.id) {
        Ok(attempts) => attempts,
        Err(error) => return error,
    };
    let error = |code, message: String| {
        Error::new(code, message)
            .with_detail("application_id", application.id)
            .with_detail("state", application.state)
    };
    match application.state {
        ApplicationState::Unconfirmed => error(
            code::UNCONFIRMED,
            format!("cannot {step}: the application may have been sent already"),
        )
        .with_detail("unconfirmed_attempt_ids", attempts)
        .with_hint(
            "Do not send it again. Check the site and the user's mail, then call \
             `application_resolve` with the attempt_id and what you found.",
        ),
        ApplicationState::Claimed => error(
            code::WRONG_STATE,
            format!("cannot {step}: the application was not sent"),
        ),
        ApplicationState::Submitted => error(
            code::WRONG_STATE,
            format!("cannot {step}: the application was sent"),
        )
        .with_hint("Record what comes back with `application_outcome`."),
        ApplicationState::Abandoned => error(
            code::WRONG_STATE,
            format!("cannot {step}: the application was given up"),
        )
        .with_hint("Do not submit. To apply after all, call `application_begin` again."),
    }
}

fn open_attempts(tx: &Tx<'_>, application: ApplicationId) -> Result<Vec<AttemptId>> {
    let mut query = tx.conn().prepare_cached(
        "SELECT id FROM attempts WHERE application_id = ?1 AND result IS NULL ORDER BY seq",
    )?;
    let ids = query.query_map([application], |row| row.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// An application with everything recorded about it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationView {
    /// The application.
    pub application_id: ApplicationId,
    /// The job.
    pub job_id: JobId,
    /// The ad it was made through.
    pub listing_id: ListingId,
    /// The title of the ad.
    pub title: String,
    /// The address of the ad.
    pub url: Option<String>,
    /// Its state.
    pub state: ApplicationState,
    /// Whether it was claimed here or recorded afterwards.
    pub origin: Origin,
    /// The day a past one was sent, when known.
    pub happened_on: Option<Day>,
    /// Who made or recorded it.
    pub actor: String,
    /// When.
    pub created_at: Timestamp,
    /// Why the user applied again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reapply_reason: Option<String>,
    /// Why it was given up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_reason: Option<String>,
    /// A note on a past one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// What is prepared and not sent yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared: Option<Prepared>,
    /// The sends.
    pub attempts: Vec<Attempt>,
    /// What came back, oldest first. The last one is the current result.
    pub outcomes: Vec<OutcomeEntry>,
}

/// The latest preparation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Prepared {
    /// The preparation.
    pub preparation_id: PreparationId,
    /// Its approvals. `application_send_start` takes one.
    pub approval_ids: Vec<ApprovalId>,
    /// What would be sent; only in `job_get`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Payload>,
}

/// One send.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Attempt {
    /// The attempt. `application_resolve` takes it.
    pub attempt_id: AttemptId,
    /// Who started or recorded it.
    pub actor: String,
    /// When.
    pub started_at: Timestamp,
    /// Whether it went out. Absent while nobody knows.
    pub result: Option<AttemptResult>,
    /// What showed that.
    pub evidence: String,
    /// What was sent; only in `job_get`, and absent for a past application.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Payload>,
}

/// One thing that came back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeEntry {
    /// What.
    pub result: Outcome,
    /// The day, when known.
    pub on: Option<Day>,
    /// A note.
    pub note: String,
    /// When it was recorded.
    pub recorded_at: Timestamp,
}

/// Which applications to read.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Which {
    Job(JobId),
    States(&'static [ApplicationState]),
}

/// Reads applications, newest first.
pub(crate) fn read(
    tx: &Tx<'_>,
    which: Which,
    with_payload: bool,
    limit: u32,
) -> Result<Vec<ApplicationView>> {
    let (job, states) = match which {
        Which::Job(job) => (Some(job), ApplicationState::ALL),
        Which::States(states) => (None, states),
    };
    let mut query = tx.conn().prepare_cached(
        "SELECT a.id, l.job_id, a.listing_id, l.title, l.url, a.state, a.origin, a.happened_on,
           a.actor, a.created_at, a.reapply_reason, a.release_reason, a.note
         FROM applications a JOIN listings l ON l.id = a.listing_id
         WHERE (?1 IS NULL OR l.job_id = ?1)
           AND a.state IN (SELECT value FROM json_each(?2))
         ORDER BY a.seq DESC LIMIT ?3",
    )?;
    let rows = query.query_map(params![job, Json(states), limit], |row| {
        Ok(ApplicationView {
            application_id: row.get(0)?,
            job_id: row.get(1)?,
            listing_id: row.get(2)?,
            title: row.get(3)?,
            url: row.get(4)?,
            state: row.get(5)?,
            origin: row.get(6)?,
            happened_on: row.get(7)?,
            actor: row.get(8)?,
            created_at: row.get(9)?,
            reapply_reason: row.get(10)?,
            release_reason: row.get(11)?,
            note: row.get(12)?,
            prepared: None,
            attempts: Vec::new(),
            outcomes: Vec::new(),
        })
    })?;
    let mut views: Vec<ApplicationView> = rows.collect::<rusqlite::Result<_>>()?;
    for view in &mut views {
        view.prepared = match view.state {
            ApplicationState::Claimed => prepared(tx, view.application_id, with_payload)?,
            _ => None,
        };
        view.attempts = attempts(tx, view.application_id, with_payload)?;
        view.outcomes = outcomes(tx, view.application_id)?;
    }
    Ok(views)
}

/// The latest preparation, unless it was used.
fn prepared(
    tx: &Tx<'_>,
    application: ApplicationId,
    with_payload: bool,
) -> Result<Option<Prepared>> {
    let latest = tx
        .conn()
        .prepare_cached(
            "SELECT p.id, p.payload, EXISTS (SELECT 1 FROM attempts WHERE preparation_id = p.id),
               (SELECT json_group_array(v.id) FROM approvals v WHERE v.preparation_id = p.id)
             FROM preparations p WHERE p.application_id = ?1 ORDER BY p.seq DESC LIMIT 1",
        )?
        .query_row([application], |row| {
            let Json(payload) = row.get(1)?;
            let Json(approval_ids) = row.get(3)?;
            let prepared = Prepared {
                preparation_id: row.get(0)?,
                approval_ids,
                payload: with_payload.then_some(payload),
            };
            Ok((prepared, row.get::<_, bool>(2)?))
        })
        .optional()?;
    Ok(latest.and_then(|(prepared, is_used)| (!is_used).then_some(prepared)))
}

fn attempts(tx: &Tx<'_>, application: ApplicationId, with_payload: bool) -> Result<Vec<Attempt>> {
    let mut query = tx.conn().prepare_cached(
        "SELECT t.id, t.actor, t.started_at, t.result, t.evidence, p.payload
         FROM attempts t LEFT JOIN preparations p ON p.id = t.preparation_id
         WHERE t.application_id = ?1 ORDER BY t.seq",
    )?;
    let rows = query.query_map([application], |row| {
        let payload: Option<Json<Payload>> = row.get(5)?;
        Ok(Attempt {
            attempt_id: row.get(0)?,
            actor: row.get(1)?,
            started_at: row.get(2)?,
            result: row.get(3)?,
            evidence: row.get(4)?,
            payload: payload
                .map(|Json(payload)| payload)
                .filter(|_| with_payload),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn outcomes(tx: &Tx<'_>, application: ApplicationId) -> Result<Vec<OutcomeEntry>> {
    let mut query = tx.conn().prepare_cached(
        "SELECT result, on_date, note, created_at FROM outcomes
         WHERE application_id = ?1 ORDER BY seq",
    )?;
    let rows = query.query_map([application], |row| {
        Ok(OutcomeEntry {
            result: row.get(0)?,
            on: row.get(1)?,
            note: row.get(2)?,
            recorded_at: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Lists applications.
pub struct ApplicationList;

/// Which ones.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationListInput {
    /// Only this state. Default: the unfinished ones, `claimed` and `unconfirmed`.
    #[serde(default)]
    pub state: Option<ApplicationState>,
    /// The most to return, 1 to 200.
    #[serde(default = "default_limit")]
    pub limit: u32,
}

pub(crate) fn default_limit() -> u32 {
    50
}

pub(crate) fn check_limit(limit: u32) -> Result<()> {
    if (1..=200).contains(&limit) {
        return Ok(());
    }
    Err(invalid("limit", "must be from 1 to 200"))
}

/// The day so many days later.
pub(crate) fn shifted(tx: &Tx<'_>, day: Day, days: i64) -> Result<Day> {
    Ok(tx.conn().query_row(
        "SELECT date(?1, ?2 || ' days')",
        params![day, days],
        |row| row.get(0),
    )?)
}

/// Fails for a day that is still to come. Only an interview or a screening `result` has one.
pub(crate) fn check_day(
    tx: &Tx<'_>,
    field: &str,
    day: Option<Day>,
    result: Option<Outcome>,
) -> Result<()> {
    let is_planned = result.is_some_and(Outcome::is_meeting);
    // The store's days are in UTC, and where the user is it can be tomorrow already.
    let last = shifted(tx, Day::of(tx.now()), if is_planned { 366 } else { 1 })?;
    match day {
        Some(day) if day > last && is_planned => Err(invalid(field, "must be within a year")),
        Some(day) if day > last => Err(invalid(field, "must not be in the future").with_hint(
            "Only the day of an `interview` or `screening` can be one that is still to come.",
        )),
        _ => Ok(()),
    }
}

/// The applications, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationListOutput {
    /// The states that were looked at. Applications in others are not counted.
    pub states: Vec<ApplicationState>,
    /// How many there are in these states.
    pub total: u32,
    /// The newest of them, without what was sent.
    pub applications: Vec<ApplicationView>,
}

impl Op<Env> for ApplicationList {
    const NAME: &'static str = "application_list";
    const DESCRIPTION: &'static str = "List applications by state. Without a state it lists only \
        the unfinished ones, not those that were sent: call it after a restart or compaction. Continue a `claimed` one that is \
        yours; for an `unconfirmed` one check the site, then call `application_resolve`.";
    const KIND: OpKind = OpKind::Read;
    const PATHS: Paths = Paths::None;
    type Input = ApplicationListInput;
    type Output = ApplicationListOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &ApplicationListInput, (): ()) -> Result<ApplicationListOutput> {
        check_limit(input.limit)?;
        let states: &[ApplicationState] = match input.state {
            None => &[ApplicationState::Claimed, ApplicationState::Unconfirmed],
            Some(ApplicationState::Claimed) => &[ApplicationState::Claimed],
            Some(ApplicationState::Unconfirmed) => &[ApplicationState::Unconfirmed],
            Some(ApplicationState::Submitted) => &[ApplicationState::Submitted],
            Some(ApplicationState::Abandoned) => &[ApplicationState::Abandoned],
        };
        let total = tx.conn().query_row(
            "SELECT count(*) FROM applications
             WHERE state IN (SELECT value FROM json_each(?1))",
            [Json(states)],
            |row| row.get(0),
        )?;
        Ok(ApplicationListOutput {
            states: states.to_vec(),
            total,
            applications: read(tx, Which::States(states), false, input.limit)?,
        })
    }
}

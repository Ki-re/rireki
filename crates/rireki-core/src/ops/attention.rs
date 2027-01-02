//! What somebody should look at now.

use std::collections::{BTreeMap, HashMap};

use dodai::op::{OpKind, Paths};
use dodai::time::Timestamp;
use dodai::validate::invalid;
use dodai::{Op, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::board::{Board, Sent};
use crate::model::{
    ApplicationBrief, ApplicationId, ApplicationState, Day, JobId, JobStatus, JobSummary,
    ListingId, Outcome,
};
use crate::ops::applications::{check_limit, default_limit, shifted};
use crate::ops::claims::{Purpose, clear};
use crate::store::{Env, Tx};

/// Lists what needs attention.
pub struct AttentionList;

/// What counts as soon and as long. Days are in UTC.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttentionListInput {
    /// Jobs whose ad closes within this many days, 0 to 365. 0 is today.
    #[serde(default = "default_closing")]
    pub closing_within_days: u32,
    /// Applications without news for at least this many days, 0 to 365.
    #[serde(default = "default_silent")]
    pub silent_for_days: u32,
    /// The most to return in each list, 1 to 200.
    #[serde(default = "default_limit")]
    pub limit: u32,
}

fn default_closing() -> u32 {
    7
}

fn default_silent() -> u32 {
    14
}

/// What needs attention. A list may be shorter than its total.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionListOutput {
    /// The day this was worked out for.
    pub today: Day,
    /// How many applications are `claimed` or `unconfirmed`.
    pub unfinished_total: u32,
    /// Those, oldest first. Settle the `unconfirmed` ones by looking, never by sending again.
    pub unfinished: Vec<Waiting>,
    /// How many interviews and screenings are to come.
    pub upcoming_total: u32,
    /// Those, the next one first. Tell the user about them.
    pub upcoming: Vec<Upcoming>,
    /// How many jobs close soon.
    pub closing_total: u32,
    /// Jobs without a sent application whose ad closes soon, the first to close first.
    pub closing: Vec<Closing>,
    /// How many applications had no news for long.
    pub silent_total: u32,
    /// Sent applications without a final result and without news, the longest silence first. Ask
    /// the user whether to write to the employer.
    pub silent: Vec<Waiting>,
    /// How many open jobs may be the same as one with an application.
    pub unclear_total: u32,
    /// Those, newest first. Compare them with `job_get`, or ask the user.
    pub unclear: Vec<Unclear>,
}

/// An interview or a screening to come.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Upcoming {
    /// The job.
    pub job_id: JobId,
    /// The title of its first ad.
    pub title: String,
    /// Who hires, when known.
    pub employer: Option<String>,
    /// The application.
    pub application_id: ApplicationId,
    /// Which of the two it is.
    pub result: Outcome,
    /// The day.
    pub on: Day,
    /// What was noted, such as the hour.
    pub note: String,
    /// When it was recorded.
    pub recorded_at: Timestamp,
}

/// An open job that may be the same as one with an application.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Unclear {
    /// The job.
    pub job: JobSummary,
    /// The jobs with the applications.
    pub same_as: Vec<JobId>,
}

/// An application that waits for something.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Waiting {
    /// The job.
    pub job_id: JobId,
    /// The title of its first ad.
    pub title: String,
    /// Who hires, when known.
    pub employer: Option<String>,
    /// The application.
    pub application: ApplicationBrief,
    /// The day of the last news, else the day it was sent or recorded. For a past application
    /// without a known day this is the day it was recorded, so its silence may be longer.
    pub since: Day,
}

/// A job that closes soon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Closing {
    /// The job. Its status is `open` or `claimed`.
    pub job: JobSummary,
    /// The ad that closes first.
    pub listing_id: ListingId,
    /// Its last day to apply.
    pub closes_on: Day,
    /// The error code with which `application_begin` would refuse now, if it would.
    pub begin_refusal: Option<String>,
}

impl Op<Env> for AttentionList {
    const NAME: &'static str = "attention_list";
    const DESCRIPTION: &'static str = "List what needs attention: unfinished applications, \
        interviews to come, jobs whose ad closes soon, sent applications without news for long, \
        and open jobs that may be the same as one applied to. Call it when the user \
        asks what is open or what to do next. It is no permission to apply or to write to anyone.";
    const KIND: OpKind = OpKind::Read;
    const PATHS: Paths = Paths::None;
    type Input = AttentionListInput;
    type Output = AttentionListOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &AttentionListInput, (): ()) -> Result<AttentionListOutput> {
        check_limit(input.limit)?;
        check_days("closing_within_days", input.closing_within_days)?;
        check_days("silent_for_days", input.silent_for_days)?;
        let today = Day::of(tx.now());
        let board = Board::load(tx)?;
        let limit = input.limit as usize;

        let news = last_news(tx)?;
        let quiet_since = shifted(tx, today, -i64::from(input.silent_for_days))?;
        let (mut unfinished, mut silent) = (Vec::new(), Vec::new());
        for sent in board.jobs().flat_map(|job| board.sent(job)) {
            let day = sent.brief.date;
            let since = news.get(&sent.id).map_or(day, |news| day.max(*news));
            match sent.state {
                ApplicationState::Claimed | ApplicationState::Unconfirmed => {
                    unfinished.push((since, sent));
                }
                ApplicationState::Submitted if !sent.is_over() && since <= quiet_since => {
                    silent.push((since, sent));
                }
                ApplicationState::Submitted | ApplicationState::Abandoned => {}
            }
        }

        let upcoming = upcoming(tx, &board, today)?;
        let unclear = unclear(&board);
        let last = shifted(tx, today, i64::from(input.closing_within_days))?;
        let closing: Vec<_> = closing(tx, today, last)?
            .into_iter()
            .filter(|(job, ..)| !board.is_skipped(*job))
            .filter(|(job, ..)| matches!(board.status(*job), JobStatus::Open | JobStatus::Claimed))
            .collect();

        Ok(AttentionListOutput {
            today,
            unfinished_total: count(unfinished.len()),
            unfinished: waiting(&board, unfinished, limit),
            upcoming_total: count(upcoming.len()),
            upcoming: upcoming.into_iter().take(limit).collect(),
            closing_total: count(closing.len()),
            closing: closing
                .into_iter()
                .take(limit)
                .map(|(job, listing_id, closes_on)| Closing {
                    job: board.summary(job),
                    listing_id,
                    closes_on,
                    begin_refusal: clear(&board, job, Purpose::Begin { reapply: false })
                        .err()
                        .map(|error| error.code().as_str().to_owned()),
                })
                .collect(),
            silent_total: count(silent.len()),
            silent: waiting(&board, silent, limit),
            unclear_total: count(unclear.len()),
            unclear: unclear
                .into_iter()
                .take(limit)
                .map(|(job, same_as)| Unclear {
                    job: board.summary(job),
                    same_as,
                })
                .collect(),
        })
    }
}

fn check_days(field: &str, days: u32) -> Result<()> {
    if days <= 365 {
        return Ok(());
    }
    Err(invalid(field, "must be from 0 to 365"))
}

fn count(length: usize) -> u32 {
    u32::try_from(length).unwrap_or(u32::MAX)
}

/// The first ones by day.
fn waiting(board: &Board, mut found: Vec<(Day, &Sent)>, limit: usize) -> Vec<Waiting> {
    found.sort_by_key(|(since, sent)| (*since, sent.id));
    found.truncate(limit);
    found
        .into_iter()
        .map(|(since, sent)| {
            let job = board.summary(sent.job);
            Waiting {
                job_id: sent.job,
                title: job.title,
                employer: job.employer,
                application: sent.brief.clone(),
                since,
            }
        })
        .collect()
}

/// The meetings from `today` on, of applications that are not over.
fn upcoming(tx: &Tx<'_>, board: &Board, today: Day) -> Result<Vec<Upcoming>> {
    let running: HashMap<ApplicationId, JobId> = board
        .jobs()
        .flat_map(|job| board.sent(job))
        .filter(|sent| sent.state == ApplicationState::Submitted && !sent.is_over())
        .map(|sent| (sent.id, sent.job))
        .collect();
    let mut query = tx.conn().prepare_cached(&format!(
        "{OUTCOMES} SELECT application_id, result, on_date, note, created_at FROM standing
         WHERE on_date >= ?1 ORDER BY on_date, seq",
    ))?;
    let rows = query.query_map([today], |row| {
        Ok((
            row.get::<_, ApplicationId>(0)?,
            row.get::<_, Outcome>(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (application_id, result, on, note, recorded_at) = row?;
        let Some(&job_id) = running.get(&application_id) else {
            continue;
        };
        if result.is_meeting() {
            let job = board.summary(job_id);
            found.push(Upcoming {
                job_id,
                title: job.title,
                employer: job.employer,
                application_id,
                result,
                on,
                note,
                recorded_at,
            });
        }
    }
    Ok(found)
}

/// The open jobs that `clear` refuses as a possible duplicate, newest first, with the jobs whose
/// applications are in the way.
fn unclear(board: &Board) -> Vec<(JobId, Vec<JobId>)> {
    // From the jobs with applications, because there are far fewer of them than open ones. The rules
    // say the same of two jobs in either order.
    let mut found: BTreeMap<JobId, Vec<JobId>> = BTreeMap::new();
    for applied in board.jobs().filter(|job| !board.sent(*job).is_empty()) {
        for other in board.candidates(applied) {
            if other.status == JobStatus::Open {
                found.entry(other.job_id).or_default().push(applied);
            }
        }
    }
    found.into_iter().rev().collect()
}

/// The outcomes without the meetings that were moved to another day or called off later on.
const OUTCOMES: &str = "WITH moved AS MATERIALIZED (
       SELECT application_id, at, json_extract(detail, '$.moved_from') AS day FROM events
       WHERE kind = 'outcome_recorded' AND json_extract(detail, '$.moved_from') IS NOT NULL),
     standing AS (
       SELECT * FROM outcomes o WHERE NOT EXISTS (
         SELECT 1 FROM moved m WHERE m.application_id = o.application_id AND m.day = o.on_date
           AND m.at > o.created_at AND o.result IN ('interview', 'screening')))";

/// The day of the latest outcome of each application.
fn last_news(tx: &Tx<'_>) -> Result<HashMap<ApplicationId, Day>> {
    let mut query = tx.conn().prepare_cached(&format!(
        "{OUTCOMES} SELECT application_id, max(coalesce(on_date, date(created_at)))
         FROM standing GROUP BY application_id",
    ))?;
    let days = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(days.collect::<rusqlite::Result<_>>()?)
}

/// The jobs with an ad that closes in these days, each with the first of them.
fn closing(tx: &Tx<'_>, first: Day, last: Day) -> Result<Vec<(JobId, ListingId, Day)>> {
    // With `min`, SQLite takes the other columns from the row that has the minimum.
    let mut query = tx.conn().prepare_cached(
        "SELECT job_id, id, min(closes_on) FROM listings
         WHERE closes_on BETWEEN ?1 AND ?2 GROUP BY job_id ORDER BY 3, job_id",
    )?;
    let jobs = query.query_map([first, last], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    Ok(jobs.collect::<rusqlite::Result<_>>()?)
}

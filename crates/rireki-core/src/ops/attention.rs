//! What somebody should look at now.

use std::collections::HashMap;

use dodai::op::{OpKind, Paths};
use dodai::validate::invalid;
use dodai::{Op, Result};
use rusqlite::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::board::{Board, Sent};
use crate::model::{
    ApplicationBrief, ApplicationId, ApplicationState, Day, JobId, JobStatus, JobSummary, ListingId,
};
use crate::ops::applications::{check_limit, default_limit};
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
    /// How many jobs close soon.
    pub closing_total: u32,
    /// Jobs without a sent application whose ad closes soon, the first to close first.
    pub closing: Vec<Closing>,
    /// How many applications had no news for long.
    pub silent_total: u32,
    /// Sent applications without a final result and without news, the longest silence first. Ask
    /// the user whether to write to the employer.
    pub silent: Vec<Waiting>,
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
    const DESCRIPTION: &'static str = "List what needs attention: unfinished applications, jobs \
        whose ad closes soon, and sent applications without news for long. Call it when the user \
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

fn shifted(tx: &Tx<'_>, day: Day, days: i64) -> Result<Day> {
    Ok(tx.conn().query_row(
        "SELECT date(?1, ?2 || ' days')",
        params![day, days],
        |row| row.get(0),
    )?)
}

/// The day of the latest outcome of each application.
fn last_news(tx: &Tx<'_>) -> Result<HashMap<ApplicationId, Day>> {
    let mut query = tx.conn().prepare_cached(
        "SELECT application_id, max(coalesce(on_date, date(created_at)))
         FROM outcomes GROUP BY application_id",
    )?;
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

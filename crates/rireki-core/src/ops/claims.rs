//! Who may apply to what: the claim and the checks behind it.

use std::collections::BTreeSet;

use dodai::op::{Idempotency, OpKind, Paths};
use dodai::validate::invalid;
use dodai::{Error, Json, Op, Result};
use rusqlite::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::board::{Board, Sent};
use crate::model::{
    ApplicationBrief, ApplicationId, ApplicationState, Day, JobId, JobStatus, ListingId, code,
    required_note,
};
use crate::ops::applications::{Application, set_state, wrong_state};
use crate::ops::listings::job_of;
use crate::store::{About, Env, Tx, event};

/// What the way has to be clear for.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Purpose<'a> {
    /// A new claim; `reapply` when the caller gave a reason to apply again.
    Begin { reapply: bool },
    /// The send of this application, which may pass these earlier ones.
    Send {
        application: ApplicationId,
        supersedes: &'a [ApplicationId],
    },
}

/// Fails when something stands in the way. Returns the applications that were passed, which ended.
pub(crate) fn clear(board: &Board, job: JobId, purpose: Purpose<'_>) -> Result<Vec<ApplicationId>> {
    if board.is_skipped(job) {
        return Err(Error::new(code::JOB_SKIPPED, "the user skipped this job")
            .with_detail("job_id", job)
            .with_hint(
                "Do not apply. Only if the user changed their mind, call `job_update` with \
                 `disposition: open`.",
            ));
    }
    let mut passed = Vec::new();
    let mut stops = |sent: &Sent| {
        let may_pass = match purpose {
            Purpose::Begin { reapply } => reapply,
            Purpose::Send {
                application,
                supersedes,
            } => {
                if sent.id == application {
                    return false;
                }
                supersedes.contains(&sent.id)
            }
        };
        if may_pass && sent.is_over() {
            passed.push(sent.id);
            return false;
        }
        true
    };
    let mut in_the_way =
        |job| -> Vec<&Sent> { board.sent(job).iter().filter(|sent| stops(sent)).collect() };

    let own = in_the_way(job);
    if !own.is_empty() {
        let briefs: Vec<_> = own.iter().map(|sent| sent.brief.clone()).collect();
        if own
            .iter()
            .any(|sent| sent.state == ApplicationState::Unconfirmed)
        {
            return Err(unconfirmed(&briefs));
        }
        let hint = if own.iter().all(|sent| sent.is_over()) {
            "Do not apply, unless the user wants to apply again: then give `reapply_reason`."
        } else if own.iter().any(|sent| sent.is_claim()) {
            "Another session may be applying. Do not apply. To take over a claim that was left \
             behind, call `application_release` with a reason, then begin again."
        } else {
            "Do not apply."
        };
        return Err(
            Error::new(code::ALREADY_APPLIED, "this job has an application")
                .with_detail("job_id", job)
                .with_detail("applications", briefs)
                .with_hint(hint),
        );
    }

    let duplicates: Vec<_> = board
        .candidates(job)
        .into_iter()
        .filter_map(|candidate| {
            let sent = in_the_way(candidate.job_id);
            (!sent.is_empty()).then(|| {
                let briefs: Vec<_> = sent.iter().map(|sent| &sent.brief).collect();
                json!({
                    "job_id": candidate.job_id,
                    "rules": candidate.rules,
                    "applications": briefs,
                })
            })
        })
        .collect();
    if !duplicates.is_empty() {
        return Err(Error::new(
            code::POSSIBLE_DUPLICATE,
            "a job that may be the same one has an application",
        )
        .with_detail("job_id", job)
        .with_detail("candidates", duplicates)
        .with_hint(
            "Compare them with `job_get`. If it is the same job, do not apply; join them with \
             `listing_move`. If you are sure that it is not, call `job_mark_distinct` with the \
             reason. If you cannot tell, ask the user.",
        ));
    }
    Ok(passed)
}

/// Two jobs, the first with an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobPair {
    /// The job with the application.
    pub job_id: JobId,
    /// The other one.
    pub other_job_id: JobId,
}

/// Fails when a change of ads, employers or names made an application stop fewer ads than before.
/// Only `job_mark_distinct` does that, with a reason. An ad that is `moved` may leave, and take its
/// applications along, unless one of them may still be sent; what that lets through is returned.
/// The change touched only these `jobs`.
pub(crate) fn keep_stops(
    before: &Board,
    after: &Board,
    jobs: &BTreeSet<JobId>,
    moved: Option<ListingId>,
) -> Result<Vec<JobPair>> {
    let kept = after.stops(jobs);
    let mut running = Vec::new();
    let mut pairs = BTreeSet::new();
    let mut freed = BTreeSet::new();
    for ((application, ad), (sent, job)) in before.stops(jobs) {
        if kept.contains_key(&(application, ad)) {
            continue;
        }
        if sent.is_running() {
            running.push(sent.brief.clone());
        } else if moved == Some(ad) || moved == Some(sent.listing) {
            freed.insert((sent.job, job));
        } else {
            pairs.insert((sent.job, job));
        }
    }
    if !running.is_empty() {
        running.dedup_by_key(|brief| brief.application_id);
        return Err(unconfirmed(&running));
    }
    let list = |pairs: BTreeSet<(JobId, JobId)>| -> Vec<JobPair> {
        let pair = |(job_id, other_job_id)| JobPair {
            job_id,
            other_job_id,
        };
        pairs.into_iter().map(pair).collect()
    };
    if pairs.is_empty() {
        // Within one job there is nothing to compare.
        freed.retain(|(job, other)| job != other);
        return Ok(list(freed));
    }
    let pairs = list(pairs);
    Err(Error::new(
        code::POSSIBLE_DUPLICATE,
        "after this change, an application would no longer stop one to a job that may be the same",
    )
    .with_detail("pairs", pairs)
    .with_hint(
        "Compare each pair with `job_get`. If you are sure that they are two openings, call \
         `job_mark_distinct` with the reason, then repeat this call. If you cannot tell, ask the \
         user.",
    ))
}

/// The error for applications that may have been sent.
pub(crate) fn unconfirmed(applications: &[ApplicationBrief]) -> Error {
    Error::new(
        code::UNCONFIRMED,
        "an application may have been sent and nobody has confirmed it",
    )
    .with_detail("applications", applications)
    .with_hint(
        "Do not send anything. Check the site and the user's mail, then call \
         `application_resolve` with the attempt_id and what you found.",
    )
}

/// Claims a job.
pub struct ApplicationBegin;

/// What to apply to.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationBeginInput {
    /// The ad through which to apply, from `listing_add` or `job_get`.
    pub listing_id: ListingId,
    /// Why the user wants to apply again after a rejection, a withdrawal or a closed opening.
    #[serde(default)]
    pub reapply_reason: Option<String>,
}

/// The claim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationBeginOutput {
    /// The application. Every later step takes it.
    pub application_id: ApplicationId,
    /// The job it is for.
    pub job_id: JobId,
    /// Earlier applications that ended and that this one follows.
    pub supersedes: Vec<ApplicationId>,
    /// Applications to other jobs at the same employer. Tell the user about them.
    pub same_employer: Vec<OtherApplication>,
    /// `ad_closed` when the last day of this ad has passed. Look whether it still takes
    /// applications, and tell the user.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// What to do next.
    pub next: String,
}

/// An application to another job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OtherApplication {
    /// The other job.
    pub job_id: JobId,
    /// Its application.
    pub application: ApplicationBrief,
}

impl Op<Env> for ApplicationBegin {
    const NAME: &'static str = "application_begin";
    const DESCRIPTION: &'static str = "Claim a job before you apply to it. Always call this \
        before you fill in an application, on any site. If it refuses, do not apply. It refuses \
        when the job, or one that may be the same, has an application, and when the user skipped \
        the job. Tell the user about its `warnings`. Next: `application_prepare`, \
        `application_approve`, `application_send_start`, submit, `application_resolve`.";
    const KIND: OpKind = OpKind::Write {
        idempotency: Idempotency::Required,
    };
    const PATHS: Paths = Paths::None;
    type Input = ApplicationBeginInput;
    type Output = ApplicationBeginOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &ApplicationBeginInput, (): ()) -> Result<ApplicationBeginOutput> {
        let reason = match &input.reapply_reason {
            Some(reason) => Some(required_note("reapply_reason", reason)?),
            None => None,
        };
        let job = job_of(tx, input.listing_id)?;
        let board = Board::load(tx)?;
        let purpose = Purpose::Begin {
            reapply: reason.is_some(),
        };
        let supersedes = clear(&board, job, purpose)?;
        let id: ApplicationId = tx.new_id();
        tx.conn().execute(
            "INSERT INTO applications (id, listing_id, origin, state, reapply_reason, supersedes,
               actor, created_at, updated_at)
             VALUES (?1, ?2, 'claim', 'claimed', ?3, ?4, ?5, ?6, ?6)",
            params![
                id,
                input.listing_id,
                reason,
                Json(&supersedes),
                tx.actor(),
                tx.now()
            ],
        )?;
        let about = About {
            job: Some(job),
            listing: Some(input.listing_id),
            application: Some(id),
        };
        let detail = json!({"reapply_reason": reason, "supersedes": supersedes});
        event(tx, "application_begun", about, &detail)?;
        let is_closed: bool = tx.conn().query_row(
            "SELECT coalesce(closes_on < ?2, 0) FROM listings WHERE id = ?1",
            params![input.listing_id, Day::of(tx.now())],
            |row| row.get(0),
        )?;
        let same_employer = board
            .at_same_employer(job)
            .into_iter()
            .map(|sent| OtherApplication {
                job_id: sent.job,
                application: sent.brief.clone(),
            })
            .collect();
        Ok(ApplicationBeginOutput {
            application_id: id,
            job_id: job,
            supersedes,
            same_employer,
            warnings: is_closed
                .then(|| "ad_closed".to_owned())
                .into_iter()
                .collect(),
            next: "Call application_prepare with exactly what will be sent, show it to the user, \
                   then application_approve. Do not submit yet."
                .to_owned(),
        })
    }
}

/// Gives up a claim.
pub struct ApplicationRelease;

/// Which claim, and why.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationReleaseInput {
    /// The claimed application.
    pub application_id: ApplicationId,
    /// Why nothing will be sent.
    pub reason: String,
}

/// The application and its job afterwards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationReleaseOutput {
    /// The application.
    pub application_id: ApplicationId,
    /// Its state.
    pub state: ApplicationState,
    /// The job is free for another claim when this is `open`.
    pub job_status: JobStatus,
}

impl Op<Env> for ApplicationRelease {
    const NAME: &'static str = "application_release";
    const DESCRIPTION: &'static str = "Give up a claimed application that will not be sent. Also \
        for a claim that an ended session left behind. An unconfirmed application cannot be \
        released: find out with `application_resolve` whether it was sent.";
    const KIND: OpKind = OpKind::Write {
        idempotency: Idempotency::Optional,
    };
    const PATHS: Paths = Paths::None;
    type Input = ApplicationReleaseInput;
    type Output = ApplicationReleaseOutput;
    type Prepared = ();

    fn run(
        tx: &Tx<'_>,
        input: &ApplicationReleaseInput,
        (): (),
    ) -> Result<ApplicationReleaseOutput> {
        let reason = required_note("reason", &input.reason)
            .map_err(|_| invalid("reason", "must say why, in at most 10000 characters"))?;
        let application = Application::find(tx, input.application_id)?;
        if application.state != ApplicationState::Claimed {
            return Err(wrong_state(tx, &application, "release"));
        }
        tx.conn().execute(
            "UPDATE applications SET release_reason = ?2 WHERE id = ?1",
            params![application.id, reason],
        )?;
        set_state(tx, &application, ApplicationState::Abandoned)?;
        event(
            tx,
            "application_released",
            application.about(),
            &json!({"reason": reason}),
        )?;
        Ok(ApplicationReleaseOutput {
            application_id: application.id,
            state: ApplicationState::Abandoned,
            job_status: Board::load(tx)?.status(application.job),
        })
    }
}

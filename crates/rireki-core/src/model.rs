//! The shapes that operations share.

use std::fmt;
use std::str::FromStr;

use dodai::time::Timestamp;
use dodai::validate::{invalid, line, long_text, name};
use dodai::{Error, ErrorCode, Result, string_serde, text_enum};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

dodai::ids! {
    /// Identifies a job.
    JobId = "job_id";
    /// Identifies a listing.
    ListingId = "listing_id";
    /// Identifies an application.
    ApplicationId = "application_id";
    /// Identifies what was prepared to be sent.
    PreparationId = "preparation_id";
    /// Identifies an approval.
    ApprovalId = "approval_id";
    /// Identifies one send.
    AttemptId = "attempt_id";
    /// Identifies a document version.
    DocumentId = "document_id";
    /// Identifies a review.
    ReviewId = "review_id";
}

/// The error codes of this product.
pub mod code {
    use super::ErrorCode;

    /// The job has an application.
    pub const ALREADY_APPLIED: ErrorCode = ErrorCode::new("already_applied", 4);
    /// A job that may be the same has an application.
    pub const POSSIBLE_DUPLICATE: ErrorCode = ErrorCode::new("possible_duplicate", 4);
    /// The user does not want this job.
    pub const JOB_SKIPPED: ErrorCode = ErrorCode::new("job_skipped", 4);
    /// There is no unused approval of what would be sent.
    pub const APPROVAL_REQUIRED: ErrorCode = ErrorCode::new("approval_required", 4);
    /// A send was started and nobody knows yet whether it went out.
    pub const UNCONFIRMED: ErrorCode = ErrorCode::new("unconfirmed", 4);
    /// The application is not in the state this step needs.
    pub const WRONG_STATE: ErrorCode = ErrorCode::new("wrong_state", 4);
}

text_enum! {
    /// How sure a conclusion is: the ad says it, or it was worked out.
    Basis {
        /// The source says it.
        Stated = "stated",
        /// It was worked out.
        Inferred = "inferred",
    }
}

text_enum! {
    /// Where the work is done.
    WorkMode {
        /// At the workplace.
        Onsite = "onsite",
        /// Partly at home.
        Hybrid = "hybrid",
        /// Anywhere.
        Remote = "remote",
    }
}

text_enum! {
    /// What a pay is for.
    PayPeriod {
        /// A year.
        Year = "year",
        /// A month.
        Month = "month",
        /// A day.
        Day = "day",
        /// An hour.
        Hour = "hour",
    }
}

text_enum! {
    /// The state of an application.
    ApplicationState {
        /// An agent works on it; nothing was sent.
        Claimed = "claimed",
        /// A send was started, or may have happened in the past; nobody knows whether it went out.
        Unconfirmed = "unconfirmed",
        /// It was sent.
        Submitted = "submitted",
        /// Given up, nothing was sent.
        Abandoned = "abandoned",
    }
}

text_enum! {
    /// Where an application comes from.
    Origin {
        /// It was claimed here.
        Claim = "claim",
        /// It happened outside and was recorded later.
        Past = "past",
    }
}

text_enum! {
    /// The state of a job.
    JobStatus {
        /// No application and not skipped.
        Open = "open",
        /// The user does not want it.
        Skipped = "skipped",
        /// An agent works on an application.
        Claimed = "claimed",
        /// An application may have been sent: check the site.
        Unconfirmed = "unconfirmed",
        /// An application was sent.
        Submitted = "submitted",
    }
}

text_enum! {
    /// Whether an attempt went out.
    AttemptResult {
        /// It was sent.
        Submitted = "submitted",
        /// It was not sent.
        NotSubmitted = "not_submitted",
    }
}

text_enum! {
    /// What came back.
    Outcome {
        /// Somebody opened the application.
        Viewed = "viewed",
        /// It is being looked at.
        Screening = "screening",
        /// An interview was offered or held.
        Interview = "interview",
        /// The job was offered.
        Offer = "offer",
        /// The employer said no.
        Rejected = "rejected",
        /// The user withdrew.
        Withdrawn = "withdrawn",
        /// The opening was closed.
        Closed = "closed",
    }
}

impl Outcome {
    /// Whether it ends the application, so that another one can make sense.
    pub fn is_final(self) -> bool {
        matches!(self, Self::Rejected | Self::Withdrawn | Self::Closed)
    }

    /// Whether its day can be one that is still to come.
    pub fn is_meeting(self) -> bool {
        matches!(self, Self::Screening | Self::Interview)
    }
}

/// A day, written `2026-12-24`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day(Timestamp);

impl Day {
    /// The day of a moment, in UTC.
    pub fn of(at: Timestamp) -> Self {
        let day = Self(at).to_string();
        // What `Display` writes is always a day.
        day.parse().unwrap_or(Self(at))
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.0.to_string();
        f.write_str(text.split('T').next().unwrap_or_default())
    }
}

impl FromStr for Day {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        // The length keeps a time and an offset out.
        (text.len() == 10)
            .then(|| format!("{text}T00:00:00Z").parse().ok())
            .flatten()
            .map(Self)
            .ok_or_else(|| Error::invalid_input("date", "a date must be a day such as 2026-12-24"))
    }
}

string_serde!(Day, { "type": "string", "format": "date" });

/// The pay an ad states. Leave it out when the ad does not say it; never send an estimate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pay {
    /// The lowest amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// The highest amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// The currency as its three letters, such as `EUR`.
    pub currency: String,
    /// What the amounts are for.
    pub period: PayPeriod,
}

impl Pay {
    pub(crate) fn check(&self) -> Result<()> {
        if self.min.is_none() && self.max.is_none() {
            return Err(
                invalid("pay", "must have min or max").with_hint("Leave pay out when unknown.")
            );
        }
        for (field, amount) in [("pay.min", self.min), ("pay.max", self.max)] {
            if amount.is_some_and(|amount| !(0.0..=1e9).contains(&amount)) {
                return Err(invalid(field, "must be from 0 to 1000000000"));
            }
        }
        if let (Some(min), Some(max)) = (self.min, self.max)
            && min > max
        {
            return Err(invalid("pay.min", "must not be above pay.max"));
        }
        if self.currency.len() != 3 || !self.currency.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(invalid(
                "pay.currency",
                "must be three capital letters such as EUR",
            ));
        }
        Ok(())
    }
}

/// Why two jobs may be the same one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Candidate {
    /// The other job.
    pub job_id: JobId,
    /// The rules that matched: `same_url`, `employer_title`, `pay_title`, `advertiser_pay`,
    /// `advertiser_title`, `city_title`.
    pub rules: Vec<String>,
    /// The state of the other job.
    pub status: JobStatus,
}

/// A job in a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobSummary {
    /// The job.
    pub job_id: JobId,
    /// The title of its first ad.
    pub title: String,
    /// Who hires, when known.
    pub employer: Option<String>,
    /// How sure that is.
    pub employer_basis: Option<Basis>,
    /// What is going on with it.
    pub status: JobStatus,
    /// Its ads.
    pub listings: Vec<ListingBrief>,
    /// Its applications that were not given up.
    pub applications: Vec<ApplicationBrief>,
}

/// A listing in a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListingBrief {
    /// The listing.
    pub listing_id: ListingId,
    /// Where it was found.
    pub source: String,
    /// Its address.
    pub url: Option<String>,
    /// Its city, empty when the ad does not say it.
    pub city: String,
    /// Who placed it for the employer, if anyone.
    pub advertiser: String,
}

/// An application in a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationBrief {
    /// The application.
    pub application_id: ApplicationId,
    /// Its state.
    pub state: ApplicationState,
    /// The latest result.
    pub result: Option<Outcome>,
    /// The day it was sent when that is known, else the day it was recorded.
    pub date: Day,
    /// Who recorded it.
    pub actor: String,
    /// The sends that nobody has confirmed. Check the site, then call `application_resolve`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unconfirmed_attempt_ids: Vec<AttemptId>,
}

/// A short text that has to be there, without blanks around it.
pub(crate) fn required_line(field: &str, text: &str) -> Result<String> {
    name(field, text)?;
    Ok(text.trim().to_owned())
}

/// A short text; empty when not given.
pub(crate) fn optional_line(field: &str, text: Option<&str>) -> Result<String> {
    let text = text.unwrap_or_default().trim();
    line(field, text)?;
    Ok(text.to_owned())
}

/// A note that has to be there.
pub(crate) fn required_note(field: &str, text: &str) -> Result<String> {
    if text.trim().is_empty() {
        return Err(invalid(field, "must not be empty"));
    }
    long_text(field, text)?;
    Ok(text.trim().to_owned())
}

/// A note; empty when not given.
pub(crate) fn optional_note(field: &str, text: Option<&str>) -> Result<String> {
    let text = text.unwrap_or_default().trim();
    long_text(field, text)?;
    Ok(text.to_owned())
}

/// A recorded change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    /// When.
    pub at: Timestamp,
    /// Who.
    pub actor: String,
    /// What.
    pub kind: String,
    /// The listing it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_id: Option<ListingId>,
    /// The application it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application_id: Option<ApplicationId>,
    /// The facts.
    pub detail: Value,
}

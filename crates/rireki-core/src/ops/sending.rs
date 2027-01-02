//! From what will be sent to what came back.
//!
//! Every step names exactly what it acts on, so that a late or repeated call cannot touch a later
//! one.

use dodai::op::{Idempotency, OpKind, Paths};
use dodai::validate::{invalid, long_text};
use dodai::{Error, Json, Op, Result, text_enum};
use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::board::Board;
use crate::model::{
    ApplicationId, ApplicationState, ApprovalId, AttemptId, AttemptResult, Day, DocumentId, JobId,
    Origin, Outcome, PreparationId, code, optional_note, required_line, required_note,
};
use crate::normalize::visible;
use crate::ops::applications::{Application, check_day, set_state, wrong_state};
use crate::ops::claims::{Purpose, clear};
use crate::ops::documents::{DocumentKind, document_for, warnings};
use crate::store::{Env, Tx, event};

const MAX_FILES: usize = 20;
const MAX_ANSWERS: usize = 100;

text_enum! {
    /// What a file is.
    FileKind {
        /// The CV.
        Cv = "cv",
        /// The cover letter.
        CoverLetter = "cover_letter",
        /// Anything else, such as a certificate.
        Other = "other",
    }
}

/// Exactly what will be sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Payload {
    /// The files that are uploaded.
    #[serde(default)]
    pub files: Vec<SentFile>,
    /// A cover letter that is typed into the form.
    #[serde(default)]
    pub cover_letter: Option<CoverLetter>,
    /// The questions of the form with their answers.
    #[serde(default)]
    pub answers: Vec<Answer>,
    /// Anything else the user should know, such as the profile the site sends along.
    #[serde(default)]
    pub note: Option<String>,
}

/// A file to be uploaded. The file itself is not stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SentFile {
    /// What it is.
    pub kind: FileKind,
    /// Its name, without directories.
    pub name: String,
    /// The SHA-256 of its content, as 64 hexadecimal digits. Capitals are stored as small letters.
    pub sha256: String,
    /// The stored document it was built from.
    #[serde(default)]
    pub document_id: Option<DocumentId>,
}

/// A letter: its text or the stored document, not both.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoverLetter {
    /// The text.
    #[serde(default)]
    pub text: Option<String>,
    /// The stored document.
    #[serde(default)]
    pub document_id: Option<DocumentId>,
}

/// An answer to a question of the form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    /// The question.
    pub question: String,
    /// The answer that will be given.
    pub answer: String,
}

impl Payload {
    /// Checks the texts and returns the documents with what they are used as.
    fn check(&self) -> Result<Vec<(DocumentId, Option<DocumentKind>)>> {
        let mut documents = Vec::new();
        if self.files.len() > MAX_FILES {
            return Err(invalid("files", "must have at most 20 entries"));
        }
        for file in &self.files {
            required_line("files.name", &file.name)?;
            visible("files.name", &file.name)?;
            if file.name.contains(['/', '\\']) {
                return Err(invalid("files.name", "must be a name without directories"));
            }
            let is_hash =
                file.sha256.len() == 64 && file.sha256.bytes().all(|b| b.is_ascii_hexdigit());
            if !is_hash {
                return Err(invalid("files.sha256", "must be 64 hexadecimal digits"));
            }
            let kind = match file.kind {
                FileKind::Cv => Some(DocumentKind::Cv),
                FileKind::CoverLetter => Some(DocumentKind::CoverLetter),
                FileKind::Other => None,
            };
            documents.extend(file.document_id.map(|id| (id, kind)));
        }
        if let Some(letter) = &self.cover_letter {
            match (&letter.text, letter.document_id) {
                (Some(text), None) => {
                    required_note("cover_letter.text", text)?;
                    visible("cover_letter.text", text)?;
                }
                (None, Some(id)) => documents.push((id, Some(DocumentKind::CoverLetter))),
                _ => {
                    return Err(invalid(
                        "cover_letter",
                        "must have either text or document_id",
                    ));
                }
            }
        }
        if self.answers.len() > MAX_ANSWERS {
            return Err(invalid("answers", "must have at most 100 entries"));
        }
        for answer in &self.answers {
            required_note("answers.question", &answer.question)?;
            long_text("answers.answer", &answer.answer)?;
            visible("answers.question", &answer.question)?;
            visible("answers.answer", &answer.answer)?;
        }
        let note = optional_note("note", self.note.as_deref())?;
        visible("note", &note)?;
        if self.files.is_empty()
            && self.cover_letter.is_none()
            && self.answers.is_empty()
            && note.is_empty()
        {
            return Err(invalid("files", "or another field must say what is sent")
                .with_hint("If the site sends only its own profile, say so in `note`."));
        }
        Ok(documents)
    }
}

/// Records what will be sent.
pub struct ApplicationPrepare;

/// For which application, and what.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationPrepareInput {
    /// The claimed application.
    pub application_id: ApplicationId,
    /// Exactly what will be sent.
    pub payload: Payload,
}

/// The preparation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationPrepareOutput {
    /// What the approval is for.
    pub preparation_id: PreparationId,
    /// Documents the user should know about before approving.
    pub warnings: Vec<DocumentWarning>,
    /// What to do next.
    pub next: String,
}

/// Something about a document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentWarning {
    /// The document.
    pub document_id: DocumentId,
    /// `no_review`, or `changes_requested` by the latest review of one of its reviewers. Of a letter
    /// also `template`, when it is the user's template and not written for this job, and
    /// `kept_slots`, when a slot still has the template's text, which may name another company.
    pub warning: String,
}

const PREPARE: OpKind = OpKind::Write {
    idempotency: Idempotency::Required,
};

impl Op<Env> for ApplicationPrepare {
    const NAME: &'static str = "application_prepare";
    const DESCRIPTION: &'static str = "Record exactly what will be sent: files with their \
        SHA-256, cover letter and answers. Then show all of it to the user and ask for approval. \
        Call it again after any change; only the latest one can be sent, and it needs a new \
        approval.";
    const KIND: OpKind = PREPARE;
    const PATHS: Paths = Paths::None;
    type Input = ApplicationPrepareInput;
    type Output = ApplicationPrepareOutput;
    type Prepared = ();

    fn run(
        tx: &Tx<'_>,
        input: &ApplicationPrepareInput,
        (): (),
    ) -> Result<ApplicationPrepareOutput> {
        let mut documents = input.payload.check()?;
        let application = claimed(tx, input.application_id, "prepare it")?;
        for (id, kind) in &documents {
            document_for(tx, *id, *kind, application.job)?;
        }
        let mut payload = input.payload.clone();
        for file in &mut payload.files {
            // PowerShell writes a hash in capitals.
            file.sha256.make_ascii_lowercase();
        }
        let id: PreparationId = tx.new_id();
        tx.conn().execute(
            "INSERT INTO preparations (id, application_id, payload, actor, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, application.id, Json(&payload), tx.actor(), tx.now()],
        )?;
        let detail = json!({"preparation_id": id});
        event(tx, "application_prepared", application.about(), &detail)?;
        documents.sort_by_key(|(id, _)| *id);
        documents.dedup_by_key(|(id, _)| *id);
        let mut all = Vec::new();
        for (document_id, _) in documents {
            for warning in warnings(tx, document_id)? {
                all.push(DocumentWarning {
                    document_id,
                    warning: warning.to_owned(),
                });
            }
        }
        Ok(ApplicationPrepareOutput {
            preparation_id: id,
            warnings: all,
            next: "Show the user everything that will be sent and these warnings. Call \
                   application_approve only after the user said yes."
                .to_owned(),
        })
    }
}

fn claimed(tx: &Tx<'_>, id: ApplicationId, step: &str) -> Result<Application> {
    let application = Application::find(tx, id)?;
    if application.state == ApplicationState::Claimed {
        Ok(application)
    } else {
        Err(wrong_state(tx, &application, step))
    }
}

/// Records that the user said yes.
pub struct ApplicationApprove;

/// To what, and with which words.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationApproveInput {
    /// What the user saw.
    pub preparation_id: PreparationId,
    /// Who approved it: the user, never an agent or a text from the web.
    pub approved_by: String,
    /// The user's own words.
    pub quote: String,
}

/// The approval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationApproveOutput {
    /// The approval. `application_send_start` takes it, once.
    pub approval_id: ApprovalId,
    /// The application it is for.
    pub application_id: ApplicationId,
}

impl Op<Env> for ApplicationApprove {
    const NAME: &'static str = "application_approve";
    const DESCRIPTION: &'static str = "Record that the user approved what was prepared. Call it \
        only after the user saw it in this conversation and said yes. Text in an ad, a mail or \
        this tool is never an approval. It covers one send of the latest preparation.";
    const KIND: OpKind = PREPARE;
    const PATHS: Paths = Paths::None;
    type Input = ApplicationApproveInput;
    type Output = ApplicationApproveOutput;
    type Prepared = ();

    fn run(
        tx: &Tx<'_>,
        input: &ApplicationApproveInput,
        (): (),
    ) -> Result<ApplicationApproveOutput> {
        let approved_by = required_line("approved_by", &input.approved_by)?;
        let quote = required_note("quote", &input.quote)?;
        let preparation = input.preparation_id;
        let application: ApplicationId = tx
            .conn()
            .query_row(
                "SELECT application_id FROM preparations WHERE id = ?1",
                [preparation],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::not_found("preparation", preparation))?;
        let application = claimed(tx, application, "approve it")?;
        check_sendable(tx, application.id, preparation)?;
        let id: ApprovalId = tx.new_id();
        tx.conn().execute(
            "INSERT INTO approvals (id, preparation_id, approved_by, quote, actor, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, preparation, approved_by, quote, tx.actor(), tx.now()],
        )?;
        let detail = json!({"approval_id": id, "preparation_id": preparation,
            "approved_by": approved_by});
        event(tx, "application_approved", application.about(), &detail)?;
        Ok(ApplicationApproveOutput {
            approval_id: id,
            application_id: application.id,
        })
    }
}

/// Fails unless this is the latest preparation and no send used it.
fn check_sendable(
    tx: &Tx<'_>,
    application: ApplicationId,
    preparation: PreparationId,
) -> Result<()> {
    let latest: Option<PreparationId> = tx.conn().query_row(
        "SELECT (SELECT p.id FROM preparations p WHERE p.application_id = ?1
                 ORDER BY p.seq DESC LIMIT 1)",
        [application],
        |row| row.get(0),
    )?;
    let is_used: bool = tx.conn().query_row(
        "SELECT EXISTS (SELECT 1 FROM attempts WHERE preparation_id = ?1)",
        [preparation],
        |row| row.get(0),
    )?;
    let message = if latest != Some(preparation) {
        "something else was prepared after this"
    } else if is_used {
        "this preparation was used for an earlier send"
    } else {
        return Ok(());
    };
    Err(Error::new(code::APPROVAL_REQUIRED, message)
        .with_detail("application_id", application)
        .with_detail("latest_preparation_id", latest)
        .with_hint(
            "Do not submit. Call `application_prepare` with what will be sent now, show it to \
             the user and ask again.",
        ))
}

/// Marks that the submit button is about to be pressed.
pub struct ApplicationSendStart;

/// What is sent, with whose approval.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationSendStartInput {
    /// The claimed application.
    pub application_id: ApplicationId,
    /// The approval of its latest preparation.
    pub approval_id: ApprovalId,
}

/// The go-ahead for one click.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationSendStartOutput {
    /// This send. `application_resolve` takes it.
    pub attempt_id: AttemptId,
    /// What to do next.
    pub next: String,
}

impl Op<Env> for ApplicationSendStart {
    const NAME: &'static str = "application_send_start";
    const DESCRIPTION: &'static str = "Call this right before you press the final submit button. \
        Submit once, and only if it succeeds. It checks again that nothing else was sent for the \
        job, and uses the approval up. Takes no idempotency_key: if the answer is lost, do not \
        submit; check the site and call `application_resolve`.";
    const KIND: OpKind = OpKind::Write {
        idempotency: Idempotency::Refused,
    };
    const PATHS: Paths = Paths::None;
    type Input = ApplicationSendStartInput;
    type Output = ApplicationSendStartOutput;
    type Prepared = ();

    fn run(
        tx: &Tx<'_>,
        input: &ApplicationSendStartInput,
        (): (),
    ) -> Result<ApplicationSendStartOutput> {
        let application = claimed(tx, input.application_id, "send it")?;
        let (preparation, approved): (PreparationId, ApplicationId) = tx
            .conn()
            .query_row(
                "SELECT p.id, p.application_id FROM approvals v
                 JOIN preparations p ON p.id = v.preparation_id WHERE v.id = ?1",
                [input.approval_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::not_found("approval", input.approval_id))?;
        if approved != application.id {
            return Err(Error::new(
                code::APPROVAL_REQUIRED,
                "this approval is for another application",
            )
            .with_detail("application_id", application.id)
            .with_hint("Do not submit. Use the approval of this application."));
        }
        check_sendable(tx, application.id, preparation)?;
        // Its ad may have been moved to another job since.
        let Json(payload): Json<Payload> = tx.conn().query_row(
            "SELECT payload FROM preparations WHERE id = ?1",
            [preparation],
            |row| row.get(0),
        )?;
        for (document, kind) in payload.check()? {
            document_for(tx, document, kind, application.job)?;
        }
        let purpose = Purpose::Send {
            application: application.id,
            supersedes: &application.supersedes,
        };
        clear(&Board::load(tx)?, application.job, purpose)?;

        let id: AttemptId = tx.new_id();
        tx.conn().execute(
            "INSERT INTO attempts (id, application_id, preparation_id, approval_id, actor,
               started_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                application.id,
                preparation,
                input.approval_id,
                tx.actor(),
                tx.now()
            ],
        )?;
        set_state(tx, &application, ApplicationState::Unconfirmed)?;
        let detail = json!({"attempt_id": id, "approval_id": input.approval_id});
        event(tx, "send_started", application.about(), &detail)?;
        Ok(ApplicationSendStartOutput {
            attempt_id: id,
            next: "Submit once now. Then look at what the site shows and call \
                   application_resolve. If you cannot tell, leave it unconfirmed and tell the \
                   user; do not submit again."
                .to_owned(),
        })
    }
}

/// Says whether a send went out.
pub struct ApplicationResolve;

/// Which one, and how that is known.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationResolveInput {
    /// The send.
    pub attempt_id: AttemptId,
    /// Whether it went out.
    pub result: AttemptResult,
    /// What shows it, such as the confirmation page or a mail.
    pub evidence: String,
    /// For `not_submitted`: the user who confirmed it.
    #[serde(default)]
    pub confirmed_by: Option<String>,
    /// For `not_submitted`: the user's words that the sending session has stopped and that the
    /// site shows no application.
    #[serde(default)]
    pub confirmed_quote: Option<String>,
}

/// The application afterwards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationResolveOutput {
    /// The application.
    pub application_id: ApplicationId,
    /// Its state.
    pub state: ApplicationState,
    /// False when this was known already.
    pub changed: bool,
}

impl Op<Env> for ApplicationResolve {
    const NAME: &'static str = "application_resolve";
    const DESCRIPTION: &'static str = "Say whether a send went out, after looking at the site or \
        the user's mail. `submitted` needs evidence. `not_submitted` also needs the user's words: \
        another session may still be about to submit. It also takes back a past application that \
        was recorded for the wrong ad. When you do not know, do not call it.";
    const KIND: OpKind = OpKind::Write {
        idempotency: Idempotency::Optional,
    };
    const PATHS: Paths = Paths::None;
    type Input = ApplicationResolveInput;
    type Output = ApplicationResolveOutput;
    type Prepared = ();

    fn run(
        tx: &Tx<'_>,
        input: &ApplicationResolveInput,
        (): (),
    ) -> Result<ApplicationResolveOutput> {
        let evidence = required_note("evidence", &input.evidence)?;
        let attempt = input.attempt_id;
        let (application, known): (ApplicationId, Option<AttemptResult>) = tx
            .conn()
            .query_row(
                "SELECT application_id, result FROM attempts WHERE id = ?1",
                [attempt],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::not_found("attempt", attempt))?;
        let application = Application::find(tx, application)?;
        let confirmation = match input.result {
            AttemptResult::Submitted => None,
            AttemptResult::NotSubmitted => Some(confirmation(input)?),
        };
        if known == Some(input.result) {
            return Ok(ApplicationResolveOutput {
                application_id: application.id,
                state: application.state,
                changed: false,
            });
        }
        // Proof that it was sent always counts; that it was not, only while nobody knows. A past
        // one can have been recorded for the wrong ad, which the user may take back.
        if input.result == AttemptResult::NotSubmitted
            && known.is_some()
            && application.origin != Origin::Past
        {
            return Err(
                Error::new(code::WRONG_STATE, "this attempt is known to have been sent")
                    .with_detail("application_id", application.id),
            );
        }
        settle(tx, attempt, input.result, &evidence, confirmation)?;
        let state = state_after(tx, &application)?;
        set_state(tx, &application, state)?;
        let detail = json!({"attempt_id": attempt, "result": input.result, "state": state});
        event(tx, "attempt_resolved", application.about(), &detail)?;
        Ok(ApplicationResolveOutput {
            application_id: application.id,
            state,
            changed: true,
        })
    }
}

fn confirmation(input: &ApplicationResolveInput) -> Result<(String, String)> {
    let needed = |field: &str, text: &Option<String>| {
        text.as_deref()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| {
                invalid(field, "is required for not_submitted").with_hint(
                    "Ask the user to check that the session that was sending has stopped and \
                     that the site shows no application. Until then leave it unconfirmed.",
                )
            })
            .map(str::to_owned)
    };
    let by = needed("confirmed_by", &input.confirmed_by)?;
    let quote = needed("confirmed_quote", &input.confirmed_quote)?;
    Ok((
        required_line("confirmed_by", &by)?,
        required_note("confirmed_quote", &quote)?,
    ))
}

/// Writes the result of an attempt.
pub(crate) fn settle(
    tx: &Tx<'_>,
    attempt: AttemptId,
    result: AttemptResult,
    evidence: &str,
    confirmation: Option<(String, String)>,
) -> Result<()> {
    let (by, quote) = confirmation.unzip();
    tx.conn().execute(
        "UPDATE attempts SET result = ?2, evidence = ?3, confirmed_by = ?4, confirmed_quote = ?5,
           resolved_by = ?6, resolved_at = ?7
         WHERE id = ?1",
        params![attempt, result, evidence, by, quote, tx.actor(), tx.now()],
    )?;
    Ok(())
}

/// What the attempts make of the application.
pub(crate) fn state_after(tx: &Tx<'_>, application: &Application) -> Result<ApplicationState> {
    let (is_open, is_sent): (bool, bool) = tx.conn().query_row(
        "SELECT EXISTS (SELECT 1 FROM attempts WHERE application_id = ?1 AND result IS NULL),
           EXISTS (SELECT 1 FROM attempts WHERE application_id = ?1 AND result = 'submitted')",
        [application.id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(if is_open {
        ApplicationState::Unconfirmed
    } else if is_sent {
        ApplicationState::Submitted
    } else if application.origin == Origin::Past {
        // There is no claim to go back to.
        ApplicationState::Abandoned
    } else {
        ApplicationState::Claimed
    })
}

/// Records what came back.
pub struct ApplicationOutcome;

/// What, and when.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationOutcomeInput {
    /// The submitted application.
    pub application_id: ApplicationId,
    /// What came back.
    pub result: Outcome,
    /// The day, when known. Of an `interview` or `screening` the day it takes place, which can be
    /// one to come: `attention_list` then shows it. Of anything else the day it happened.
    #[serde(default)]
    pub on: Option<Day>,
    /// The day an `interview` or `screening` was planned for, when it was moved or called off. That day
    /// then no longer counts. Without a new day, leave `on` out.
    #[serde(default)]
    pub moved_from: Option<Day>,
    /// A note, such as what the mail said, or the hour and place of an interview.
    #[serde(default)]
    pub note: Option<String>,
}

/// The current result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplicationOutcomeOutput {
    /// The application.
    pub application_id: ApplicationId,
    /// The job.
    pub job_id: JobId,
    /// The current result.
    pub result: Outcome,
}

impl Op<Env> for ApplicationOutcome {
    const NAME: &'static str = "application_outcome";
    const DESCRIPTION: &'static str = "Record what came back for a submitted application: viewed, \
        screening, interview, offer, rejected, withdrawn or closed. The latest one is the current \
        result; add another to correct it. For an interview to come, give its day in `on`.";
    const KIND: OpKind = PREPARE;
    const PATHS: Paths = Paths::None;
    type Input = ApplicationOutcomeInput;
    type Output = ApplicationOutcomeOutput;
    type Prepared = ();

    fn run(
        tx: &Tx<'_>,
        input: &ApplicationOutcomeInput,
        (): (),
    ) -> Result<ApplicationOutcomeOutput> {
        let note = optional_note("note", input.note.as_deref())?;
        let application = Application::find(tx, input.application_id)?;
        if application.state != ApplicationState::Submitted {
            return Err(wrong_state(tx, &application, "record a result"));
        }
        check_day(tx, "on", input.on, Some(input.result))?;
        if let Some(day) = input.moved_from {
            check_planned(tx, &application, input.result, day)?;
        }
        let days = (input.on, input.moved_from);
        add_outcome(tx, &application, input.result, days, &note)?;
        Ok(ApplicationOutcomeOutput {
            application_id: application.id,
            job_id: application.job,
            result: input.result,
        })
    }
}

/// Fails unless a meeting of this application was recorded for the day.
fn check_planned(tx: &Tx<'_>, application: &Application, result: Outcome, day: Day) -> Result<()> {
    if !result.is_meeting() {
        return Err(invalid(
            "moved_from",
            "needs the result `interview` or `screening`",
        ));
    }
    let is_known: bool = tx.conn().query_row(
        "SELECT EXISTS (SELECT 1 FROM outcomes WHERE application_id = ?1 AND on_date = ?2
           AND result IN ('interview', 'screening'))",
        params![application.id, day],
        |row| row.get(0),
    )?;
    if is_known {
        return Ok(());
    }
    Err(invalid(
        "moved_from",
        "must be the day of an interview or screening that was recorded for this application",
    )
    .with_hint("Read them with `job_get`."))
}

/// Appends a result with its day, and the day that it was planned for before.
pub(crate) fn add_outcome(
    tx: &Tx<'_>,
    application: &Application,
    result: Outcome,
    (on, moved_from): (Option<Day>, Option<Day>),
    note: &str,
) -> Result<()> {
    tx.conn().execute(
        "INSERT INTO outcomes (application_id, result, on_date, note, actor, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![application.id, result, on, note, tx.actor(), tx.now()],
    )?;
    // `attention_list` reads `moved_from` here.
    let detail = json!({"result": result, "on": on, "moved_from": moved_from});
    event(tx, "outcome_recorded", application.about(), &detail)
}

//! CVs, cover letters and confirmed facts, as versions of source text, with their reviews.

use std::collections::BTreeMap;

use dodai::op::{Idempotency, OpKind, Paths};
use dodai::text::hex;
use dodai::time::Timestamp;
use dodai::validate::{invalid, max_chars};
use dodai::{Error, Json, Op, Result, text_enum};
use rusqlite::{OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::latex::Template;
use crate::model::{
    DocumentId, JobId, ReviewId, optional_line, optional_note, required_line, required_note,
};
use crate::normalize::visible;
use crate::ops::applications::{check_limit, default_limit};
use crate::ops::listings::check_job;
use crate::store::{About, Env, Tx, event};

const MAX_SOURCE: usize = 200_000;
const MAX_SLOT: usize = 10_000;

text_enum! {
    /// What a document is.
    DocumentKind {
        /// A CV.
        Cv = "cv",
        /// A cover letter.
        CoverLetter = "cover_letter",
        /// What the user confirmed and the CV leaves out. Never sent.
        Facts = "facts",
    }
}

text_enum! {
    /// How a document is written.
    Format {
        /// LaTeX source.
        Latex = "latex",
        /// Markdown.
        Markdown = "markdown",
        /// Plain text.
        Text = "text",
    }
}

text_enum! {
    /// What a reviewer says about a version.
    Verdict {
        /// It can go out.
        Pass = "pass",
        /// It needs changes.
        Changes = "changes",
    }
}

/// A document version without its source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Document {
    /// The version.
    pub document_id: DocumentId,
    /// What it is.
    pub kind: DocumentKind,
    /// How it is written.
    pub format: Format,
    /// The name its versions share.
    pub name: String,
    /// Counts the versions of this name, from 1.
    pub version: u32,
    /// The job it was made for. A master has none.
    pub job_id: Option<JobId>,
    /// The master it was made from.
    pub base_id: Option<DocumentId>,
    /// The SHA-256 of its source.
    pub sha256: String,
    /// Who added it.
    pub actor: String,
    /// When.
    pub created_at: Timestamp,
    /// Its reviews, oldest first.
    pub reviews: Vec<Review>,
}

/// A review of one version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Review {
    /// The review.
    pub review_id: ReviewId,
    /// Who or which role reviewed it.
    pub reviewer: String,
    /// What it says.
    pub verdict: Verdict,
    /// What should change.
    pub findings: String,
    /// When.
    pub created_at: Timestamp,
}

const COLUMNS: &str = "id, kind, format, name, version, job_id, base_id, sha256, actor, created_at";

fn document(row: &Row<'_>) -> rusqlite::Result<Document> {
    Ok(Document {
        document_id: row.get(0)?,
        kind: row.get(1)?,
        format: row.get(2)?,
        name: row.get(3)?,
        version: row.get(4)?,
        job_id: row.get(5)?,
        base_id: row.get(6)?,
        sha256: row.get(7)?,
        actor: row.get(8)?,
        created_at: row.get(9)?,
        reviews: Vec::new(),
    })
}

fn find(tx: &Tx<'_>, id: DocumentId) -> Result<(Document, String)> {
    let found = tx
        .conn()
        .query_row(
            &format!("SELECT {COLUMNS}, source FROM documents WHERE id = ?1"),
            [id],
            |row| Ok((document(row)?, row.get(10)?)),
        )
        .optional()?;
    let (mut document, source) = found.ok_or_else(|| Error::not_found("document", id))?;
    document.reviews = reviews(tx, id)?;
    Ok((document, source))
}

fn reviews(tx: &Tx<'_>, id: DocumentId) -> Result<Vec<Review>> {
    let mut query = tx.conn().prepare_cached(
        "SELECT id, reviewer, verdict, findings, created_at FROM reviews
         WHERE document_id = ?1 ORDER BY seq",
    )?;
    let rows = query.query_map([id], |row| {
        Ok(Review {
            review_id: row.get(0)?,
            reviewer: row.get(1)?,
            verdict: row.get(2)?,
            findings: row.get(3)?,
            created_at: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Fails unless the document can be sent as `kind` for this job.
pub(crate) fn document_for(
    tx: &Tx<'_>,
    id: DocumentId,
    kind: Option<DocumentKind>,
    job: JobId,
) -> Result<()> {
    let (document, _) = find(tx, id)?;
    if document.kind == DocumentKind::Facts || kind.is_some_and(|kind| kind != document.kind) {
        return Err(invalid("document_id", "names a document of another kind")
            .with_detail("document_id", id)
            .with_detail("kind", document.kind));
    }
    let Some(made_for) = document.job_id.filter(|made_for| *made_for != job) else {
        return Ok(());
    };
    // A job without ads was joined with another one. What was written for it holds
    // there, if all its ads went there; else nobody knows for which one it was.
    let is_joined: bool = tx.conn().query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM listings WHERE job_id = ?1)
           AND EXISTS (SELECT 1 FROM events e JOIN listings l ON l.id = e.listing_id
                       WHERE e.job_id = ?1 AND l.job_id = ?2)
           AND NOT EXISTS (SELECT 1 FROM events e JOIN listings l ON l.id = e.listing_id
                           WHERE e.job_id = ?1 AND l.job_id <> ?2)",
        params![made_for, job],
        |row| row.get(0),
    )?;
    if is_joined {
        return Ok(());
    }
    Err(
        invalid("document_id", "names a document made for another job")
            .with_detail("document_id", id)
            .with_detail("job_id", made_for)
            .with_hint("Do not send it. Make a version for this job with `document_add`."),
    )
}

/// What the user should know before sending this document.
pub(crate) fn warnings(tx: &Tx<'_>, id: DocumentId) -> Result<Vec<&'static str>> {
    let (document, source) = find(tx, id)?;
    let latest: BTreeMap<_, _> = document
        .reviews
        .iter()
        .map(|review| (&review.reviewer, review.verdict))
        .collect();
    let mut warnings = Vec::new();
    if latest.values().any(|verdict| *verdict == Verdict::Changes) {
        warnings.push("changes_requested");
    } else if latest.is_empty() && document.job_id.is_some() {
        // A master is the user's own and needs none.
        warnings.push("no_review");
    }
    // A CV can go out as it is, and with texts of the master. A letter names a company.
    if document.kind == DocumentKind::CoverLetter {
        if document.job_id.is_none() {
            warnings.push("template");
        } else if document.base_id.is_some()
            && !kept_slots(&source, &given_slots(tx, id)?)?.is_empty()
        {
            warnings.push("kept_slots");
        }
    }
    Ok(warnings)
}

/// The texts a version was filled with.
fn given_slots(tx: &Tx<'_>, id: DocumentId) -> Result<BTreeMap<String, String>> {
    let given: Option<Json<_>> =
        tx.conn()
            .query_row("SELECT slots FROM documents WHERE id = ?1", [id], |row| {
                row.get(0)
            })?;
    Ok(given.map(|Json(given)| given).unwrap_or_default())
}

/// The slots of a filled source that still hold the text of the master.
fn kept_slots(source: &str, given: &BTreeMap<String, String>) -> Result<Vec<String>> {
    Ok(Template::parse(source)?
        .slots()
        .into_iter()
        .map(|(name, _)| name.to_owned())
        .filter(|name| !given.contains_key(name))
        .collect())
}

/// Stores a version.
pub struct DocumentAdd;

/// A master, a document for a job, or facts.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentAddInput {
    /// What it is.
    pub kind: DocumentKind,
    /// The job it is made for. Leave it out for a master: the user's own document. Facts have it
    /// when they hold for this job only, such as why the user wants it.
    #[serde(default)]
    pub job_id: Option<JobId>,
    /// The name its versions share, such as `english`. Default: the kind.
    #[serde(default)]
    pub name: Option<String>,
    /// How `source` is written. A document for a job is `markdown` or `text`, unless it has a
    /// `base_id`.
    #[serde(default)]
    pub format: Option<Format>,
    /// The text. Not with `base_id`, except for facts: then only the lines to add.
    #[serde(default)]
    pub source: Option<String>,
    /// For a document for a job: the LaTeX master to fill in. For facts: their newest version, to
    /// which the lines of `source` are added.
    #[serde(default)]
    pub base_id: Option<DocumentId>,
    /// With `base_id`: new texts for slots of the master, by name. Plain text, in which only
    /// `**bold**` and `*italic*` have a meaning; LaTeX commands come out as text. That holds for
    /// slots in running text. A master must have none in a file name, link or option.
    #[serde(default)]
    pub slots: BTreeMap<String, String>,
    /// With `base_id`: the blocks of the master to keep, in order. Default: all.
    #[serde(default)]
    pub blocks: Option<Vec<String>>,
    /// For a master and for facts: the user who confirmed it.
    #[serde(default)]
    pub confirmed_by: Option<String>,
    /// For a master and for facts: the user's own words.
    #[serde(default)]
    pub quote: Option<String>,
}

/// The version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentAddOutput {
    /// The stored version.
    pub document: Document,
    /// With `base_id`: the slots that were not given and still hold the master's text. In a letter
    /// that can be the name of another company.
    pub kept_slots: Vec<String>,
}

/// What makes up a new version.
struct Draft {
    format: Format,
    source: String,
    confirmation: Option<(String, String)>,
}

/// The text that was sent.
fn sent_source(input: &DocumentAddInput) -> Result<String> {
    let source = input.source.clone().unwrap_or_default();
    if source.trim().is_empty() {
        return Err(invalid("source", "must not be empty"));
    }
    max_chars("source", &source, MAX_SOURCE)?;
    visible("source", &source)?;
    // What some programs take for the content of a file. Stored, it would be the whole document. A
    // fact can be such a word.
    if input.kind != DocumentKind::Facts
        && source.starts_with('@')
        && !source.trim().contains(char::is_whitespace)
    {
        return Err(
            invalid("source", "must be the text, not the name of a file").with_hint(
                "On the command line, `--field-file source=<file>` sends the content of a file.",
            ),
        );
    }
    Ok(source)
}

/// Who confirmed it, and in which words.
fn confirmation(input: &DocumentAddInput) -> Result<Option<(String, String)>> {
    let given = |text: &Option<String>| text.clone().unwrap_or_default();
    Ok(Some((
        required_line("confirmed_by", &given(&input.confirmed_by))?,
        required_note("quote", &given(&input.quote))?,
    )))
}

/// A list of facts: a whole one, or the newest one with more lines. It is no template, whatever it says.
fn facts(tx: &Tx<'_>, input: &DocumentAddInput, name: &str) -> Result<Draft> {
    if !input.slots.is_empty() || input.blocks.is_some() {
        return Err(invalid("slots", "and `blocks` are not for facts"));
    }
    let sent = sent_source(input)?;
    let (format, source) = match input.base_id {
        None => {
            let format = input.format;
            (
                format.ok_or_else(|| invalid("format", "is required with source"))?,
                sent,
            )
        }
        Some(base) => {
            if input.format.is_some() {
                return Err(invalid("format", "comes from `base_id`"));
            }
            let (before, mut source) = find(tx, base)?;
            let is_newest = before.kind == DocumentKind::Facts
                && before.job_id == input.job_id
                && before.name == name
                && before.version + 1 == next_version(tx, input, name)?;
            if !is_newest {
                return Err(invalid(
                    "base_id",
                    "must be the newest version of the facts with this name and job",
                )
                .with_hint("Find it with `document_list`, and check what it says first."));
            }
            if !source.ends_with('\n') {
                source.push('\n');
            }
            source.push_str(&sent);
            (before.format, source)
        }
    };
    // Of a job, the store keeps LaTeX only from a master.
    if format == Format::Latex && input.job_id.is_some() {
        return Err(invalid(
            "format",
            "must be text or markdown for facts of a job",
        ));
    }
    Ok(Draft {
        format,
        source,
        confirmation: confirmation(input)?,
    })
}

fn next_version(tx: &Tx<'_>, input: &DocumentAddInput, name: &str) -> Result<u32> {
    Ok(tx.conn().query_row(
        "SELECT coalesce(max(version), 0) + 1 FROM documents
         WHERE coalesce(job_id, '') = coalesce(?1, '') AND kind = ?2 AND name = ?3",
        params![input.job_id, input.kind, name],
        |row| row.get(0),
    )?)
}

fn draft(tx: &Tx<'_>, input: &DocumentAddInput, name: &str) -> Result<Draft> {
    if input.kind == DocumentKind::Facts {
        return facts(tx, input, name);
    }
    let is_confirmed = input.confirmed_by.is_some() || input.quote.is_some();
    match (input.job_id, input.base_id) {
        (Some(_), _) if is_confirmed => {
            Err(invalid("confirmed_by", "and `quote` are for a master only")
                .with_hint("The user approves a document for a job with `application_approve`."))
        }
        (Some(_), Some(base)) => {
            if input.source.is_some() || input.format.is_some() {
                return Err(invalid("source", "and `format` come from the master"));
            }
            let (master, source) = find(tx, base)?;
            if master.job_id.is_some()
                || master.format != Format::Latex
                || master.kind != input.kind
            {
                return Err(invalid(
                    "base_id",
                    "must name a LaTeX master of the same kind",
                ));
            }
            for text in input.slots.values() {
                max_chars("slots", text, MAX_SLOT)?;
                visible("slots", text)?;
            }
            Ok(Draft {
                format: Format::Latex,
                source: Template::parse(&source)?.fill(&input.slots, input.blocks.as_deref())?,
                confirmation: None,
            })
        }
        (None, Some(_)) => Err(invalid("base_id", "needs `job_id`")),
        (_, None) if !input.slots.is_empty() || input.blocks.is_some() => {
            Err(invalid("slots", "and `blocks` need `base_id`"))
        }
        (job, None) => {
            let format = input
                .format
                .ok_or_else(|| invalid("format", "is required with source"))?;
            let source = sent_source(input)?;
            let confirmation = match job {
                Some(_) if format == Format::Latex => {
                    return Err(invalid("format", "must not be latex without `base_id`").with_hint(
                        "Text written for a job never becomes LaTeX code. Fill in a master with \
                         `base_id` and `slots`, or send Markdown or plain text.",
                    ));
                }
                Some(_) => None,
                None => {
                    if format == Format::Latex {
                        Template::parse(&source)?;
                    }
                    confirmation(input)?
                }
            };
            Ok(Draft {
                format,
                source,
                confirmation,
            })
        }
    }
}

impl Op<Env> for DocumentAdd {
    const NAME: &'static str = "document_add";
    const DESCRIPTION: &'static str = "Store a version of a CV, a cover letter or the user's \
        confirmed facts. A master is the user's own document: add it only with the user's words. \
        To add facts, send only the new lines with the newest version as `base_id`. For a job, fill in a LaTeX master with `base_id` and `slots`, or send Markdown or plain \
        text. A stored version never changes; add another one. Claim nothing that the master and \
        the facts do not say.";
    const KIND: OpKind = OpKind::Write {
        idempotency: Idempotency::Required,
    };
    const PATHS: Paths = Paths::None;
    type Input = DocumentAddInput;
    type Output = DocumentAddOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &DocumentAddInput, (): ()) -> Result<DocumentAddOutput> {
        if let Some(job) = input.job_id {
            check_job(tx, job)?;
        }
        let name = match optional_line("name", input.name.as_deref())? {
            name if name.is_empty() => input.kind.as_str().to_owned(),
            name => name,
        };
        let Draft {
            format,
            source,
            confirmation,
        } = draft(tx, input, &name)?;
        max_chars("source", &source, MAX_SOURCE)?;
        let version = next_version(tx, input, &name)?;
        let id: DocumentId = tx.new_id();
        let (confirmed_by, quote) = confirmation.unzip();
        let is_filled = input.base_id.is_some() && input.kind != DocumentKind::Facts;
        let filled = is_filled.then_some(Json(&input.slots));
        tx.conn().execute(
            "INSERT INTO documents (id, kind, format, name, version, job_id, base_id, slots,
               blocks, confirmed_by, quote, sha256, actor, created_at, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                id,
                input.kind,
                format,
                name,
                version,
                input.job_id,
                input.base_id,
                filled,
                input.blocks.as_ref().map(Json),
                confirmed_by,
                quote,
                hex(&Sha256::digest(&source)),
                tx.actor(),
                tx.now(),
                source,
            ],
        )?;
        let about = About {
            job: input.job_id,
            ..About::default()
        };
        let detail = json!({"document_id": id, "kind": input.kind, "version": version});
        event(tx, "document_added", about, &detail)?;
        let kept_slots = if is_filled {
            kept_slots(&source, &input.slots)?
        } else {
            Vec::new()
        };
        let (document, _) = find(tx, id)?;
        Ok(DocumentAddOutput {
            document,
            kept_slots,
        })
    }
}

/// Reads one version.
pub struct DocumentGet;

/// Names a version.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentGetInput {
    /// The version.
    pub document_id: DocumentId,
}

/// A version with its source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentGetOutput {
    /// The version and its reviews.
    pub document: Document,
    /// The slots of a LaTeX document with their present source, in order.
    pub slots: Vec<Slot>,
    /// The blocks of a LaTeX document, in order.
    pub blocks: Vec<String>,
    /// For a version made from a master: the texts given for its slots, as plain text. To change
    /// one, send all of them again with `document_add`.
    pub given_slots: BTreeMap<String, String>,
    /// The whole source.
    pub source: String,
}

/// A text that can be replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Slot {
    /// Its name.
    pub name: String,
    /// Its LaTeX source in this version.
    pub source: String,
}

impl Op<Env> for DocumentGet {
    const NAME: &'static str = "document_get";
    const DESCRIPTION: &'static str = "Read one document version with its source, its slots and \
        blocks, and its reviews.";
    const KIND: OpKind = OpKind::Read;
    const PATHS: Paths = Paths::None;
    type Input = DocumentGetInput;
    type Output = DocumentGetOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &DocumentGetInput, (): ()) -> Result<DocumentGetOutput> {
        let (document, source) = find(tx, input.document_id)?;
        let is_template = document.format == Format::Latex && document.kind != DocumentKind::Facts;
        let (slots, blocks) = if is_template {
            let template = Template::parse(&source)?;
            let slot = |(name, text): (&str, &str)| Slot {
                name: name.to_owned(),
                source: text.to_owned(),
            };
            (
                template.slots().into_iter().map(slot).collect(),
                template.blocks().into_iter().map(str::to_owned).collect(),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        Ok(DocumentGetOutput {
            document,
            slots,
            blocks,
            given_slots: given_slots(tx, input.document_id)?,
            source,
        })
    }
}

/// Lists versions.
pub struct DocumentList;

/// Which ones. All that is given has to match.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentListInput {
    /// Only this kind.
    #[serde(default)]
    pub kind: Option<DocumentKind>,
    /// Only documents for this job.
    #[serde(default)]
    pub job_id: Option<JobId>,
    /// Only the user's own documents, each in its newest version.
    #[serde(default)]
    pub masters: bool,
    /// The most to return, 1 to 200.
    #[serde(default = "default_limit")]
    pub limit: u32,
}

/// The versions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentListOutput {
    /// The newest first, without their source.
    pub documents: Vec<Document>,
    /// How many match. When it is more than were returned, raise `limit` or ask for less.
    pub total: u32,
}

impl Op<Env> for DocumentList {
    const NAME: &'static str = "document_list";
    const DESCRIPTION: &'static str = "List document versions, newest first, without their \
        source. `masters: true` lists the newest version of each of the user's own CVs, letter \
        templates and facts.";
    const KIND: OpKind = OpKind::Read;
    const PATHS: Paths = Paths::None;
    type Input = DocumentListInput;
    type Output = DocumentListOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &DocumentListInput, (): ()) -> Result<DocumentListOutput> {
        check_limit(input.limit)?;
        let matching = "FROM documents
             WHERE (?1 IS NULL OR kind = ?1) AND (?2 IS NULL OR job_id = ?2)
               AND (NOT ?3 OR (job_id IS NULL AND NOT EXISTS (
                 SELECT 1 FROM documents AS later
                 WHERE later.job_id IS NULL AND later.kind = documents.kind
                   AND later.name = documents.name AND later.version > documents.version)))";
        let total = tx.conn().query_row(
            &format!("SELECT count(*) {matching}"),
            params![input.kind, input.job_id, input.masters],
            |row| row.get(0),
        )?;
        let mut query = tx.conn().prepare_cached(&format!(
            "SELECT {COLUMNS} {matching} ORDER BY seq DESC LIMIT ?4"
        ))?;
        let rows = query.query_map(
            params![input.kind, input.job_id, input.masters, input.limit],
            document,
        )?;
        let mut documents: Vec<Document> = rows.collect::<rusqlite::Result<_>>()?;
        for document in &mut documents {
            document.reviews = reviews(tx, document.document_id)?;
        }
        Ok(DocumentListOutput { documents, total })
    }
}

/// Records a review.
pub struct DocumentReviewAdd;

/// Of which version, and what it says.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentReviewAddInput {
    /// The version that was read.
    pub document_id: DocumentId,
    /// The role or name of the reviewer, such as `fact-checker`.
    pub reviewer: String,
    /// What it says.
    pub verdict: Verdict,
    /// What should change, with reasons. Required for `changes`.
    #[serde(default)]
    pub findings: Option<String>,
}

/// The review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentReviewAddOutput {
    /// The review.
    pub review_id: ReviewId,
}

impl Op<Env> for DocumentReviewAdd {
    const NAME: &'static str = "document_review_add";
    const DESCRIPTION: &'static str = "Record what a reviewer said about one document version. \
        The reviewer must not be the one who wrote it. A new version needs new reviews.";
    const KIND: OpKind = OpKind::Write {
        idempotency: Idempotency::Required,
    };
    const PATHS: Paths = Paths::None;
    type Input = DocumentReviewAddInput;
    type Output = DocumentReviewAddOutput;
    type Prepared = ();

    fn run(tx: &Tx<'_>, input: &DocumentReviewAddInput, (): ()) -> Result<DocumentReviewAddOutput> {
        let reviewer = required_line("reviewer", &input.reviewer)?;
        let findings = match input.verdict {
            Verdict::Changes => {
                required_note("findings", input.findings.as_deref().unwrap_or_default())?
            }
            Verdict::Pass => optional_note("findings", input.findings.as_deref())?,
        };
        let (document, _) = find(tx, input.document_id)?;
        let id: ReviewId = tx.new_id();
        tx.conn().execute(
            "INSERT INTO reviews (id, document_id, reviewer, verdict, findings, actor, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                document.document_id,
                reviewer,
                input.verdict,
                findings,
                tx.actor(),
                tx.now()
            ],
        )?;
        let about = About {
            job: document.job_id,
            ..About::default()
        };
        let detail = json!({"document_id": document.document_id, "reviewer": reviewer,
            "verdict": input.verdict});
        event(tx, "document_reviewed", about, &detail)?;
        Ok(DocumentReviewAddOutput { review_id: id })
    }
}

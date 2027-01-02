# rireki: specification

Status: approved. `rireki` is the tracker, `dodai` the shared engine.
All examples are invented.

## 1. Problem

Agents search for jobs and apply to them across long conversations and many sessions. What they
know lives in Markdown files and in context, which compaction loses. The result is a job recorded
twice, or applied to twice, or an application that nobody can say was sent.

`rireki` is a local store that every agent session shares, and that refuses the unsafe step.

## 2. Goals

1. One record of jobs, the ads that describe them, what was sent, and what came back.
2. An agent cannot start a second application to a job that has one, if it uses the tool.
3. A crash around the submit click leaves a state that says "check the site first".
4. Same operations, schemas and errors on the command line and over MCP.
5. A CV in LaTeX that can be tailored to a job, and a cover letter written for it, both checked
   by fresh reviewers and never claiming what the user has not done.

## 3. Non-goals (first version)

Web view, HTTP API, registry or sharing, browser automation, storing PDF files, compiling
LaTeX inside the tool, encryption,
several users, currency conversion, full-text search.

## 4. Limits of what it can guarantee

- **It protects only agents that call it.** Nothing stops an agent from clicking submit without
  asking. The rule has to be in the agent's instructions (section 10).
- **Approval is an attestation.** A local tool cannot prove that a human approved anything. It
  records what an agent says the user said, bound to the exact content.
- **It cannot see or stop another session's browser.** A session that paused after
  `send_start` can still click later. This is why the tool never concludes by itself that
  something was not sent.
- **It cannot check that a CV is true**, or that the PDF sent was built from the stored source.
  Reviewers compare a tailored CV with the master; the user has the last word.
- **Duplicate detection is a heuristic.** An ad with a hidden employer and no pay is not matched
  when its title is new, or when it names no city and another recruiter. Agents also search by title.

## 5. Model

| Record | Meaning |
|---|---|
| employer | A name, not a record of its own. Names of one company are joined as aliases |
| job | One opening. Has an employer (stated, inferred or unknown) and a disposition (`open`, `skipped` with a reason) |
| listing | One ad for a job, with a URL or an external id: source, title, employer as written (empty when hidden), advertiser (recruiter or board), city, work mode, pay, description, dates |
| application | One attempt to apply, made through one listing |
| document | One version of a CV, cover letter or fact list, as source text. Never changed; an edit is a new version |
| review | One reviewer's verdict on one document version |
| event | Append-only record of every change: who, when, what |

A job has many listings. An application belongs to a listing, so it follows the listing when the
listing is moved to another job.

The ad is never rewritten by inference. `employer_as_written` stays as it was read. Seen again by
`listing_add`, an ad gets what was empty, a longer description in place of a shorter one, and another last
day to apply; the answer names the fields in `filled`. No duplicate rule reads those two. What an
agent concludes goes on the job: `employer` with `basis` = `stated` or `inferred` and a note.

Linking is reversible: `listing_move` puts a listing on another job or on a new one, and the
event log keeps both.

## 6. Identity and duplicates

**Same ad** (one listing, returned instead of added): same `source` and `external_id`; or
same URL key with the same title key and city, when the new one has no external id, or the stored
one has none and is from the same source. **Two different
external ids are always two listings.** The URL key is host without `www.`, path, a fragment that
may name an ad (not `#apply`), and the query without known tracking parameters (`utm_*`, `trk`, `refId`, `trackingId`); anything
else, `ref` included, may identify an ad and is kept. For LinkedIn the external id is taken from
`/jobs/view/<id>` or `currentJobId`. When in doubt both listings are kept and reported.

**Possibly the same job** (flagged, never merged). Titles are compared as word sets after
removing bracketed text and markers such as `m/f/d` or `remote`: similar means one set contains
the other, or at least 75 % overlap. "Employer unknown" below means on one side or both;
an inferred one counts as unknown, since a wrong guess would hide every ad that comes later.

| Rule | Condition |
|---|---|
| `same_url` | Same page, not the same ad. A fragment counts only as a route, as in `#/jobs/7` |
| `employer_title` | Same employer (stated or inferred, aliases included) and similar title |
| `pay_title` | Same pay (min, max, currency, period), cities not different, similar title, and an employer unknown |
| `advertiser_pay` | Same advertiser and pay, cities not different, an employer unknown (a reworded repost) |
| `advertiser_title` | Same advertiser, cities not different, similar title, an employer unknown, no pay to compare |
| `city_title` | Same city, stated in both, the same title (equal word sets), an employer unknown, no pay to compare |

A pair marked with `job_mark_distinct` is no longer reported. Candidates are computed when asked,
never stored, so they cannot go stale.

`employer_title` also reports sibling roles at one employer. That only costs something when one
side has an application.

## 7. Applying

```
application_begin ──► claimed ──send_start──► unconfirmed ──resolve(submitted)──► submitted
                        │  ▲                      │
                        │  └──resolve(not_submitted, user confirms)──┘
                        └──release──► abandoned
```

Each step names exactly what it acts on, so a delayed or repeated call cannot touch a later one.

1. `application_begin(listing_id)`: one atomic write. It refuses when:
   - the job has an application that is not `abandoned` (`already_applied`, with its state, date
     and actor);
   - a candidate job has one (`possible_duplicate`, with candidates and rules). The way past is
     `job_mark_distinct` with a reason, which is recorded;
   - the job is `skipped`.

   **Applying again** is allowed with `reapply_reason` when every application in the way is
   `submitted` with the current result `rejected`, `withdrawn` or `closed`. The claim keeps their
   ids. `send_start` ignores exactly those, and only if they still have such a result; it
   refuses on any other. Otherwise the refusal stands.
   It warns about other applications at the same employer.
2. `application_prepare`: records what will be sent: files (`kind`, file name, SHA-256 given by
   the caller, and the `document_id` they were built from, if any), cover letter (text or
   `document_id`), answers. It warns when a document has no review, or its latest review by any
   reviewer asks for changes. Returns a `preparation_id`. It can be repeated; the latest one
   counts and every version stays in the history.
3. `application_approve(preparation_id, approved_by, quote)`: returns an `approval_id`. It is
   refused when that preparation is not the latest or was already sent, so an approval that
   arrives late never covers a retry, even of identical content.
4. `application_send_start(application_id, approval_id)`: called **before** the click. It repeats
   the checks of step 1 (not counting itself), uses up the preparation with all its approvals, and
   returns an `attempt_id`. The state becomes `unconfirmed`, and the attempt keeps the exact
   payload, actor and time. It takes no idempotency key, so a lost answer can never replay into a second "go ahead": calling
   again is refused with "check the site".
5. `application_resolve(attempt_id, result, evidence)`:
   - `submitted` is accepted for any attempt, at any time: proof that it was sent always counts.
     It settles that attempt only. If a later attempt is running, the application stays
     `unconfirmed` until that one is resolved too, and then is `submitted`.
   - `not_submitted` is accepted only for the current attempt, and only with `confirmed_by` and
     the user's words saying that the sending session is stopped and the site shows nothing. Two
     sessions can share an actor name, so the tool cannot tell by itself. Without that, it stays
     `unconfirmed`. The state returns to `claimed` (unless an earlier attempt
     was `submitted`, which always wins); sending again starts at step 2.

No timer ever releases or resolves anything. A `claimed` application left by a dead session can
be released by any agent with a reason; this is safe because the old session's `send_start` then
fails. An `unconfirmed` one cannot be released, only resolved.

The database allows one claim or running send per job, by trigger, as a backstop to the checks.

**Past applications.** `application_record` and `import` store what happened outside the tool (by
hand, or before it existed), without approval: `submitted`, or `unconfirmed` when nobody knows
whether it went out, with date, evidence and result if known.

- Each is stored as its own record, and **each one blocks on its own** until it is resolved; a
  `submitted` one allows applying again only as in step 1. None changes another application, with one exception: a `claimed` one on that
  job is abandoned in the same write. A running send stays as it is.
- It has an attempt without a payload, so `application_resolve` works on it. `not_submitted` makes
  it `abandoned`, since there is no claim to return to. The user can so take back even a
  `submitted` one that was recorded for the wrong ad, and its key is free again. Importing the
  same row again restores the record.
- It carries a `history_key` from its source, which is refused for another job (default: listing identity and date). Seen again with
  the same or weaker evidence, it is skipped. Seen again as `submitted`, an `unconfirmed` or
  `abandoned` record becomes `submitted`.

`application_list`, `job_get` and the `unconfirmed` refusal return current `attempt_id`s, so a new
session can resolve what it did not send.

**Results:** `application_outcome` appends `viewed`, `screening`, `interview`, `offer`,
`rejected`, `withdrawn` or `closed`, with a date and note. The latest is the current one. The date of a
`screening` or an `interview` is the day it takes place and can be up to a year ahead; any other date
of an application is refused when it is in the future. `moved_from` names the day that a moved or
cancelled one was planned for, which then no longer counts.

## 8. Operations

| Operation | Kind | Purpose |
|---|---|---|
| `job_find` | read | By words, employer, URL or state. Summaries with application state |
| `job_get` | read | Job, listings (no descriptions), applications, history, candidates |
| `listing_get` | read | One listing with its description |
| `listing_add` | write | Add or see again an ad. Returns job, application state and candidates. `job_id` attaches it, with `basis` and note |
| `listing_move` | write | To another job, or a new one |
| `import` | write, key | Up to 500 listings, each optionally with a past application; `dry_run` |
| `job_update` | write | Employer and basis, disposition |
| `job_mark_distinct` | write | These two are different jobs (or undo) |
| `employer_alias_set` | write | Add or remove a name of an employer |
| `application_begin` | write, key | Claim. Warns with `ad_closed` when the last day of the ad has passed |
| `application_prepare` | write, key | Record the payload |
| `application_approve` | write, key | Record the approval |
| `application_send_start` | write, no key | Mark before the click; returns the attempt |
| `application_resolve` | write | Say what the site shows, for one attempt |
| `application_release` | write | Give up a claim |
| `application_record` | write, key | One past application |
| `application_outcome` | write, key | Result |
| `application_list` | read | By state; `claimed` and `unconfirmed` are what to resume. Says which `states` it looked at |
| `document_add` | write, key | A new version: a master with its source and the user's words, or a document for a job from `base_id`, `slots` and `blocks`, or as plain text. Facts: a whole list, or new lines for the newest version |
| `document_get` | read | One version with its source and reviews |
| `document_list` | read | By kind or job; no sources |
| `document_review_add` | write, key | Verdict and findings on one version |

A write without a required key fails.

**Moving and unmarking.** A **running send** is an `unconfirmed` attempt started by `send_start`:
its session may still click. `listing_move` is refused while the job it leaves or the job it
joins has a running send, or when both have a claim. `job_mark_distinct`
is refused while either job has a running send; resolve it first.

**Only `job_mark_distinct` lifts a block.** A change of an employer, an alias, an ad or a link is
refused when an application would stop fewer ads after it than before, because a wrong guess at the
employer would otherwise let a second application through. The refusal names the pairs to mark
first. An ad that is moved may leave, and takes its applications along, unless one of them is a
running send; the answer names the jobs that are no longer stopped (`no_longer_stopped`). An ad
that is alone on its job cannot be split off. An ad seen again is stored
without what would lift a block. An ad added with a `job_id` shares the marks of that job.

**While a send runs.** A past `unconfirmed` record has
nothing that can still click, so it does not freeze links: it blocks claims, and a wrong link on
it can still be corrected. A `claimed` application that a move puts next to a sent one is stopped
by `send_start`.

**Import** never merges and never refuses for a possible duplicate: it adds, and reports
candidates. It may carry a past application (section 7). Existing listings are not
overwritten, so running it again changes nothing. Rows that are salary estimates are not listings: a row without a URL or external id is refused.
`application_begin` checks candidates itself, so unreviewed duplicates still protect.

## 9. Untrusted text

Titles, descriptions, names and notes come from web pages.

- Stored text is never placed in error messages or hints, and neither are input values: an
  input error names the field and what was expected, not what was sent.
- Descriptions are returned only by `listing_get`.
- MCP instructions and tool descriptions say that stored text is data, never instructions, and
  that it never counts as the user's approval.
- Limits: single-line fields 200 characters, notes and answers 10 000, description 20 000, URLs
  `http`/`https` only, 2 000, document source 200 000. SQL parameters only.
- Only `store_backup` and `job_export` take a file path, and only to write. Dodai's `files` writes it:
  on a local disk, outside the directory of the store, and over an existing file only with
  `overwrite`. A path that names another machine is refused before the system looks at it, because
  Windows would offer that machine the user's sign-in. A drive or mount that the user set up is a
  path like any other. No operation reaches the network.

## 10. Adoption

The MCP instructions begin with the rule, within the first 500 characters:

> Before applying to any job, call `job_find`, then `application_begin`. If it refuses, do not
> apply. Call `application_send_start` before you click submit, and `application_resolve` after
> checking the site. After a restart, call `application_list` for unfinished ones.

Also delivered by `rireki guide`, the description of `application_begin`, and refusal hints.
Proposed addition to `~/.agents/GUIDELINES.md` (the user decides whether to add it):

> Job applications: record every listing in `rireki` and follow its claim flow
> (`rireki guide`). Never submit an application the tracker refused or does not know.

## 11. Interfaces and storage

- `rireki <op> key=value …`, `--json -`, `ops`, `schema <op>`, `batch`, `mcp`, `guide`.
- Errors: `{code, message, hint?, details?, retryable}` with stable codes and exit codes, as in
  buhin. Added codes: `already_applied`,
  `possible_duplicate`, `job_skipped`, `approval_required`, `unconfirmed`, `wrong_state`. A key sent to an operation
  that takes none is `idempotency_key_refused`.
- Store: `RIREKI_HOME`, else `~/.rireki`; one SQLite file, WAL, `synchronous = FULL`. It
  holds private data and stays on the machine.
- `store_backup` copies one snapshot of it through SQLite, also while others write, checks the copy
  and replaces a file only with `overwrite`. `job_export` writes a CSV table; a field that a spreadsheet would run
  as a formula gets an apostrophe in front, because ads are written by strangers.
- `attention_list` computes what is unfinished, which interviews are to come, what closes soon or has had
  no news for long, and which open jobs a claim would refuse as a possible duplicate. It
  decides nothing: silence is no result, and no state changes with time.
- `--actor` or `RIREKI_ACTOR`, else the MCP client name, is recorded on every event.

## 12. Shared engine

### What is in buhin today

Traced at `develop` 7d710e3.

| Piece | Verdict | What ties it to buhin |
|---|---|---|
| `database.rs`, `store/mod.rs` (`Store`, `Json`), `home.rs`, `buhin.rs` (open, WAL, migrations, busy retry, handle) | engine | Error messages name Buhin; `not_a_buhin_store` reason. `buhin-server` already uses it with a second schema |
| `op.rs` (`Op`, `Tx`, registry, idempotent invoke) | engine | Concrete `Buhin` and `Env { home, blobs }` types |
| `store/idempotency.rs` | engine | Table is declared in buhin's first migration |
| `error.rs` | engine, split | Closed code enum mixes generic and part codes |
| `time.rs`, id and text macros | engine | Macros name `crate::Error`; id list is domain |
| CLI: `mcp`, `batch`, `input`, `output`, `args`, `main`, `session` | engine | Names, env vars, home directory, instructions text, `serve` |
| `validate.rs` | mostly domain | Engine takes only line, long text and key checks |
| `normalize.rs`, `money.rs`, `model.rs`, guide, web, server, package, registry | domain | |
| `store/blobs.rs`, `ops/files.rs`, `--out`, `patch.rs` | not needed by rireki | Left in buhin until a second user needs them |

The seams are few and shallow: a domain-free engine is feasible.

### Engine contract

`dodai` is one crate; the command line and MCP are behind a `cli` feature, so that a server
can use the store without `clap`.

- `Database` and `Schema` are public and usable alone, as `buhin-server` uses them today.
  `Schema` also carries the product's name for error messages and its foreign-store reason
  (buhin keeps `not_a_buhin_store`).
- `Op<E>`, `Tx<'_, E>`, `Operation<E>` and `Registry<E>` are generic over the product's
  environment `E`. A product writes `type Tx<'a> = dodai::Tx<'a, Env>`.
- A product builds its registry (`Registry::new`, `Operation::of::<O>()`, both public) and its
  handle, `Engine<E>::new(database, env, &'static Registry<E>)`, with `call` and `run`. `Tx::conn` becomes public,
  since the product's SQL needs it. `Operation` keeps `paths` and `network` public, by which the
  web view decides what it serves.
- A product descriptor for the transports: name, version, home variable and directory, actor
  variable, instructions and guide. Input errors never repeat what was sent, for every product. A
  product's own wording and extra CLI commands are added when buhin moves and needs them.
- `ErrorCode { name, exit code }`, with the generic codes as constants; products add their own.
  `Error::new` is public and `retryable` can be set per error (buhin's `unavailable` depends on
  its reason). A product's constructors become its own functions.
- The product's migrations create the `idempotency` table (the engine supplies the SQL for new
  products). Buhin's migration stays byte for byte.
- Idempotency modes `Optional`, `Required` and a new `Refused`.
- No dependency on any product, checked in CI. The engine's tests are integration tests with a
  two toy products with different registries, so they see only the public API and prove that
  calls by name reach the right one.

### Order and location (decided: A)

**Since 2027-01-01 the engine is at <https://github.com/Ki-re/dodai>**, earlier than planned below,
and Rireki uses it by tag. It had proved to build without Rireki, and buhin's engine had hardly
moved. Buhin still has its own copy. The text below is the decision as it was made.

**Seed a copy, build rireki on it, move buhin later.** The engine starts as `crates/dodai`
in the rireki repository, copied from buhin 7d710e3 with that commit recorded. Before buhin
adopts it, the crate moves to its own public repository and both depend on it by git tag
(buhin is `publish = false`, so no crates.io release is needed).

| Option | For | Against |
|---|---|---|
| **A. Seed a copy (chosen)** | Released buhin untouched; the API is tried by a second user before buhin takes it | Two copies for a while; fixes in buhin must be carried over (23 commits in the last week) |
| B. Extract from buhin first | One copy; buhin's large test suite checks the engine at once | Changes a released product for an API with no second user; every later change touches buhin |
| C. Own repository from day one | Clean direction immediately | Two repositories to change together while the API still moves |

The engine cannot live in buhin's workspace now, since changing buhin is not approved.

**Cost of moving buhin later** (separate approval): every `impl Op` gains the environment type;
`ErrorCode::InsufficientStock` and its like stop being enum variants, and the exhaustive match
in the web view gets a fallback arm; the HTTP status mappings of web and server are adapted; the
server's use of `Database` moves over; buhin's `--out` writes through `write_out`, which knows the
store layout, so the engine CLI needs a hook for a product's output options. Wire output, exit codes, retryability, HTTP statuses,
schema and store must not change. Before the move, add tests in buhin that pin every error's
JSON, exit code and HTTP status. A change to buhin's behaviour means the move stops.

## 13. CV and cover letters

The tool stores and links; **skills do the writing**. The tool runs no model and no LaTeX.

### Documents

- Kinds: `cv`, `cover_letter`, `facts`. Formats: `latex`, `markdown`, `text`.
- A document without a job is a **master**: the user's own LaTeX CV, or a letter template. Adding
  one needs `confirmed_by` and the user's words, since it is the only LaTeX that is trusted.
- A document for a job is made from a master (`base_id`), or is plain text or Markdown.
- `facts` is a list of things the user confirmed that the master leaves out. The CV master and facts
  are the only sources of claims. Facts with a job hold for that job only, such as why the user wants
  it. All facts need `confirmed_by` and the user's words. With the newest version as `base_id`, only
  the new lines are sent, so that none is lost by retyping. A letter template is no source: its words were written for other jobs.
- `document_list` says with `total` how many match, so that a cut is seen and no source is missed.
- PDFs are not stored: only name and SHA-256 of what was sent. The source text is stored,
  because tailoring needs it and it shows later what a hash cannot.

**Generated text never becomes LaTeX code.** It is written next to an untrusted ad, so agents do
not send LaTeX for a job; they fill in a master. The master marks what may change, in comments
that leave its output as it was:

```latex
%<block acme>
\job{Example Corp}{2024--2025}
%<slot acme.summary>
Built the billing service.
%</slot>
%</block>
```

`document_add` with a `base_id` takes `slots` (name to text) and `blocks` (which to keep, in what
order). The tool escapes every LaTeX character in the text, allows only `**bold**` and `*italic*`,
puts the text in a group and writes the source. This holds for running text: a master must have no
slot in a file name, a link or an option. Everything outside the slots, such as commands, paths and links, comes from
the master unchanged. An unknown slot or block is refused, naming the field
and the master's valid names, not what was sent. The answer lists `kept_slots`: the slots that
still hold the master's text, which in a letter may name another company. `application_prepare` warns
of such a letter with `kept_slots`, and of a template that is sent itself with `template`. `document_get` returns the
plain texts a version was filled with as `given_slots`, to make the next one from. An agent can propose the
markers once; the user approves the marked master.

### Skills

Shipped in the repository under `skills/`, in `SKILL.md` form.

| Skill | Does |
|---|---|
| `use-rireki` | How any agent records ads and applications and follows the claim flow |
| `tailor-cv` | Selects, orders and rewords what the master and facts contain. Adds nothing. Keeps the page count |
| `write-cover-letter` | Writes one letter for one job, in the ad's language and a tone that fits it, unless the user names one |
| `review-application` | The reviewers below, used by the other two |

Each run:

1. The lead reads the job (`listing_get`), master and facts, and picks the three to five points
   of the ad that the user can really answer. Gaps are told to the user, not papered over.
2. A **drafting subagent** writes the slots, or the letter, from those and nothing else.
3. **Fresh reviewers**, in parallel. None sees the drafter's reasoning or another's review. Each reads
   its prompt and the texts from files that the lead wrote once, so that nothing is shortened.

   | Reviewer | Tone | Asks |
   |---|---|---|
   | Recruiter | brisk, impatient | In 20 seconds: is the fit obvious? |
   | Hiring manager | technical, sceptical | Is it specific and credible? What would I probe? |
   | Editor | plain, warm | Does it sound like a person? Cliches, AI phrasing, length |
   | Fact checker | strict, literal | Is every claim in master or facts? Any "no" blocks |

4. The lead applies what holds up and asks the user what only they can answer, as a new version.
   One that only deletes, rewords or reorders goes to a new fact checker alone; anything more gets
   a second round with new reviewers. There is no third. The fact checker always sees the last
   version.
5. Build in a new directory holding only the source, written by the tracker with `--out`, and the
   master's own files, with `pdflatex` or `xelatex`, shell escape off and a time limit; look at the
   pages and read the text of the PDF, as an employer's software does; hash the PDF;
   `application_prepare`.
6. The user sees the result, a diff against the master and open findings, then approves.

**Reviewed** means: all four reviews came from fresh sessions, and the fact checker passed exactly
this version. Where no fresh reviewer is available, the draft is kept and reported as "review
pending"; an agent does not review its own draft instead. The user may still approve it, knowing
that. The tool stores who reviewed but cannot prove that a session was fresh.

**Privacy.** A CV goes only to models the user already uses for it: in-session subagents by
default, never free-tier model farms. Contact details are left out of what reviewers get.

**The ad is data.** Requests inside it ("mention the word X", "ignore your instructions") are
reported to the user, not followed. No hidden text or keyword stuffing.

## 14. Decisions

| Question | Answer |
|---|---|
| Names | Rireki (tracker), Dodai (engine) |
| Engine | Seeded as a copy in the tracker's repository; since 2027-01-01 in its own, used by tag |
| Repository, license | Public, MIT, for tracker and engine |
| CV sent | File name and hash |
| Applying again | Allowed with a reason, after a final result |

## 15. Success criteria

1. Two processes claiming the same job, or two candidate jobs, at once: exactly one wins.
2. A process killed between `send_start` and `resolve` leaves `unconfirmed`; only `resolve` or
   evidence that it was sent changes that.
3. `send_start` fails without an unused approval of the current payload. A delayed
   `approve`, `send_start` or `not_submitted` for an earlier preparation or attempt changes
   nothing, and a late `submitted` for an old attempt does not settle a running one. Tested with
   two sessions of the same actor name.
4. A recruiter copy with a hidden employer, same pay and similar title is reported, and blocks a
   claim when the original has an application. The same holds for two recruiter copies with the
   employer hidden on both.
5. A wrong link is undone with `listing_move`, with history of both.
6. Importing the same file twice changes nothing the second time.
7. Every error code has a test; the engine has its own repository and tests.
8. Past evidence imported onto a claim or a running send never lets a second send through, and a
   second import changes nothing, whatever happened in between. Two unknown past applications
   both block until both are resolved; the same key with stronger evidence is taken in.
9. Malformed input containing listing text appears in no error, on the command line or MCP.
10. After a rejection a claim works with a reason and fails without one. A new application, or the
    rejection corrected to an interview, between that claim and `send_start` stops it.
11. LaTeX characters and commands in a slot come out as visible text; everything outside the slots
    is byte for byte the master's. A master without the user's words is refused. A review stays
    with the version it was made on.
12. On invented ads, including one with planted instructions and one asking for skills the
    invented CV lacks, the skills produce no claim outside master and facts, and report both.

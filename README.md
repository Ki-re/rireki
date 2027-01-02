<p align="center">
  <img src="assets/logo.svg" width="112" alt="Rireki logo">
</p>

<h1 align="center">Rireki</h1>

<p align="center">
  <b>履歴</b> (<i>rireki</i>, "history, record") — a job application tracker that AI agents share.
</p>

---

## Why

Agents that search for jobs forget. What was found and what was sent lives in
long conversations, and after a restart the same job is recorded again, or
applied to twice, or nobody can say whether an application went out.

Rireki is the shared record. Every agent, in every session, sees the same jobs
and the same applications, and is refused when it is about to apply twice.

## What it does

- **One job, many ads.** The direct ad and the recruiter's copy with a hidden
  employer belong to one job. Look-alikes are reported with the reason, never
  merged by themselves, and every link can be undone.
- **A claim before every application.** Of two agents that want the same job, one
  gets it. A job that has an application, or that looks like one that has, is
  refused.
- **Nothing is sent unseen.** What will be sent is recorded, then approved with
  the user's words, and an approval is good for one send of exactly that.
- **A crash around the submit button is no mystery.** The send is marked before the
  click. If the session dies, the next one is told to check the site first.
- **CVs and letters for each job.** The user's own LaTeX CV is the master. Agents
  fill in the slots it marks; their text can never become LaTeX code.
  [Skills](#skills) tailor, write and review.
- **Local.** One SQLite file on your machine. No account, no network access.

It protects only against agents that ask it first, and it cannot prove that a
human gave an approval. [The specification](docs/SPEC.md#4-limits-of-what-it-can-guarantee)
says what it can and cannot guarantee.

## How agents use it

The same operations, with the same errors, are available three ways:

| Interface | Example |
|---|---|
| MCP server | `rireki mcp` offers one tool per operation |
| Command line | `rireki job_find query=lighthouse` |
| Batch | `rireki batch` answers one JSON line with one JSON line |

`rireki ops` lists the operations, `rireki schema <operation>` prints the input and output of
one, and `rireki guide` explains the flow.

An application goes through these steps. Each is refused when the one before is missing:

| Step | Operation | What it is for |
|---|---|---|
| Record | `listing_add` | Store the ad, or see that it is known, and what looks like it |
| Look | `job_find` | Is the job there from another site? Was it applied to? |
| Claim | `application_begin` | From here no other session can apply |
| Prepare | `application_prepare` | Exactly what will be sent |
| Approve | `application_approve` | Your words, for that and nothing else |
| Mark | `application_send_start` | Right before the click |
| Settle | `application_resolve` | What the site shows: sent, or not |
| Follow | `application_outcome` | What comes back |

## Quick start

Take the archive for Linux, Windows or macOS from the
[releases page](https://github.com/Ki-re/rireki/releases), put `rireki` on your `PATH`, and read
how agents are meant to use it with `rireki guide`. Checksums are in `SHA256SUMS`. Linux needs glibc 2.34
or later, so not Alpine. The binaries are not signed, so Windows and macOS may ask before they run one.

Or build it, with Rust from [rustup](https://rustup.rs) and a C compiler:

```sh
cargo install --git https://github.com/Ki-re/rireki rireki-cli --locked
```

Connect your agents with the line for yours:

```sh
claude mcp add --scope user rireki -- rireki mcp
codex mcp add rireki -- rireki mcp
copilot mcp add rireki -- rireki mcp
```

Most other MCP clients take this entry in their configuration:

```json
{ "mcpServers": { "rireki": { "command": "rireki", "args": ["mcp"] } } }
```

If the client does not find `rireki`, write its full path.

**Then tell them to use it.** An agent that does not ask the tracker is not stopped by it. Add this to the
instructions you give your agents, such as `AGENTS.md` or `CLAUDE.md`:

> Job applications: record every listing in `rireki` and follow its claim flow
> (`rireki guide`). Never submit an application the tracker refused or does not know.

### Try it

Record an ad. JSON goes in on stdin, because shells change quotes:

```sh
echo '{"title": "Lighthouse keeper", "employer": "Example Coast", "city": "Exampleton",
       "url": "https://example.com/jobs/1"}' | rireki listing_add --json - --pretty
```

Claim the job with the `listing_id` of the answer. A second claim, from any session, is refused
with the reason and what to do:

```sh
rireki application_begin listing_id=<listing-id> --idempotency-key first-claim
rireki application_begin listing_id=<listing-id> --idempotency-key second-claim
```

Give the claim up again, and see what is left open:

```sh
rireki application_release application_id=<application-id> reason="only a try"
rireki application_list
```

See what needs attention: unfinished applications, interviews to come, jobs that close soon,
applications without news for two weeks, and possible duplicates:

```sh
rireki attention_list --pretty
```

To try it without touching your real store, add `--home <directory>` to each call.

## Skills

Agents that support skills (`SKILL.md`) get more detailed guidance from [`skills/`](skills). Copy the
directories into your agent's skill directory, for example `~/.claude/skills`:

| Skill | Does |
|---|---|
| [`use-rireki`](skills/use-rireki/SKILL.md) | Records ads and applications and follows the claim flow. The guide for every agent |
| [`tailor-cv`](skills/tailor-cv/SKILL.md) | Adapts your LaTeX CV to one job, from what it and your confirmed facts say |
| [`write-cover-letter`](skills/write-cover-letter/SKILL.md) | Writes one letter for one job, in the language of the ad. Has a plain LaTeX template |
| [`review-application`](skills/review-application/SKILL.md) | Four fresh readers check a CV or letter: recruiter, hiring manager, editor and fact checker |

Copy all four: they hand over to each other. Building the PDF needs a LaTeX installation.

## Your data

The store is `~/.rireki/rireki.db`, or in the directory named by `RIREKI_HOME`. It holds private
data and is not encrypted. PDFs are not stored, only their names and SHA-256.

**Back it up** at any time, also while agents use it. Paths are absolute and nothing is
overwritten:

```sh
rireki store_backup path="$HOME/rireki-backup.db"
```

**Restore it** when no agent is running: move `rireki.db`, `rireki.db-wal` and `rireki.db-shm` out of
the directory of the store, and copy the backup there as `rireki.db`. Applications recorded after the
backup are then unknown to Rireki, and it cannot warn about them.

**Open it in a spreadsheet** with a table of every ad and its application:

```sh
rireki job_export path="$HOME/jobs.csv"
```

## Documents

| Read | For |
|---|---|
| [`docs/SPEC.md`](docs/SPEC.md) | What it guarantees, the duplicate rules and every decision |
| [`AGENTS.md`](AGENTS.md) | Changing Rireki, for humans and agents |
| [Dodai](https://github.com/Ki-re/dodai) | The engine below it: build your own tool for agents |

## License

[MIT](LICENSE)

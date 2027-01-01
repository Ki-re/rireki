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
  fill in the slots it marks; their text can never become LaTeX code. Skills for
  tailoring, letters and review are in [`skills/`](skills).
- **Local.** One SQLite file on your machine. No account, no network access.

It protects only against agents that ask it first, and it cannot prove that a
human gave an approval. [The specification](docs/SPEC.md#4-limits-of-what-it-can-guarantee)
says what it can and cannot guarantee.

## Quick start

Build it from source; the toolchain is pinned in `rust-toolchain.toml`:

```sh
cargo install --path crates/rireki-cli --locked
rireki guide
```

Connect it to your agents as an MCP server on stdin and stdout:

```json
{"mcpServers": {"rireki": {"command": "rireki", "args": ["mcp"]}}}
```

Or call it on the command line. Ads go in on stdin, because shells change quotes:

```sh
echo '{"title": "Lighthouse keeper", "employer": "Example Coast",
       "url": "https://example.com/jobs/1"}' | rireki listing_add --json -
rireki job_find query=lighthouse
```

`rireki ops` lists the operations and `rireki schema <operation>` prints the input
and output of one. The command line, `rireki batch` and the MCP server offer the
same operations with the same errors.

Agents follow the tracker only if they are told to. Add a line like this to the
instructions you give them:

> Job applications: record every listing in `rireki` and follow its claim flow
> (`rireki guide`). Never submit an application the tracker refused or does not know.

## Your data

The store is `~/.rireki/rireki.db`, or in the directory named by `RIREKI_HOME`. It
holds private data and is not encrypted. Back it up by copying the directory while
no process uses it. PDFs are not stored, only their names and SHA-256.

## Dodai

[`crates/dodai`](crates/dodai) is the engine: a SQLite store with typed operations
that are offered on the command line, in batch mode and over MCP with the same
names, schemas and errors. It knows nothing about jobs. It started as a copy of
the engine in [Buhin](https://github.com/Ki-re/buhin) at `7d710e3`.

## License

[MIT](LICENSE)

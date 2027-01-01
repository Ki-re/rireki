# Working on Rireki

To **use** Rireki, read [`skills/use-rireki/SKILL.md`](skills/use-rireki/SKILL.md) or run
`rireki guide`. The engine is [Dodai](https://github.com/Ki-re/dodai),
which has its own `AGENTS.md`. This file is for changing Rireki.

Rules for every contributor, human or agent. Read [`docs/SPEC.md`](docs/SPEC.md) before changing
code.

## Checks (all must pass)

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

## Structure

| Path | Holds |
|---|---|
| `crates/rireki-core` | Schema, keys, duplicate rules, LaTeX slots and every operation |
| `crates/rireki-cli` | The binary: its name, the instructions and the guide |
| [Dodai](https://github.com/Ki-re/dodai), by its tag in `Cargo.toml` | The engine: store, operations, command line, MCP. No word about jobs |
| `skills` | How agents use the tracker, tailor a CV, write a letter and review both |

## Rules

1. **A feature is an operation** in `crates/rireki-core/src/ops`. The interfaces pick it up from
   the registry and hold no rules of their own.
2. **Whether an application may begin or be sent is decided in `ops/claims.rs::clear`**, for both
   steps. The triggers in the migration are a backstop, not the check.
3. **Nothing concludes by itself that something was not sent.** No timer, no cleanup, no default.
4. **An error never repeats a text that was sent or stored.** Ads are written by others and may
   hold instructions. Name the field and what was expected. `tests/all/safety.rs` checks it; a
   new field of an input needs an entry there.
5. **Text written for a job never becomes LaTeX code.** It goes through `latex::escape`.
6. **Keys are computed in `normalize.rs`** and nowhere else.
7. Time, ids and the actor come from `Tx`. Every change writes an event.
8. The schema changes only by a new migration once a version has been used.
9. No new dependency without a reason that a few lines cannot answer.
10. Tests use `testkit::TestHome` and invented data. No real ads, names, pay or addresses in the
    repository.
11. No `unsafe`, `unwrap`, `expect`, `panic!` or indexing outside tests.
12. The engine changes in its own repository first. Then raise the tag here. To try a change of both,
    add `[patch."https://github.com/Ki-re/dodai"]` with `dodai = { path = "../dodai" }` and do not
    commit it.
13. No AI attribution in commits, pull requests, comments or docs.

# Dodai for agents

For agents that build a product on Dodai, and for those that change Dodai. The
[README](README.md) has a whole product to start from.

## Build a product

1. **Decide the operations first.** Each is one thing a caller wants done, named
   `<group>_<verb>`: `note_add`, `note_find`. If a caller always needs two calls in a row and the
   state between them is wrong, it is one operation.
2. **Write the schema** as a list of migrations. The first sets `PRAGMA application_id` to the
   number in `Schema`. `idempotency::TABLE` has to be in one of them. Once a version is in use, never edit
   a migration; add one.
3. **Implement `Op`** for each operation and list it in the `Registry`.
4. **Describe the product** in a `Product` and call `cli::main`.
5. **Test through the public API**: `Engine::run` for the rules, one process test for the binary.

### Operations

- `Input` has `#[serde(deny_unknown_fields)]`, so that a misspelled field is an error.
- `Output` has to be readable from its own JSON, because a retry returns the stored answer. In
  tests, `testkit::unreadable` has to find nothing.
- Doc comments on types and fields become the schema. Write them for the agent that calls: what
  goes in, and what to do with what comes out.
- `DESCRIPTION` says what it does **and when to use it**.
- Check everything in `run`. It is one transaction, and a write holds the lock from the start.
  A check before the call, or in an interface, can be out of date.
- Slow work, such as files and network, goes into `prepare`. It runs before the transaction and
  may run again, so repeating it must do no harm.
- Time, ids and the caller come from `Tx`: `now`, `new_id`, `actor`.

### Which idempotency

| Choose | When |
|---|---|
| `Optional` | Doing it twice is harmless or the tables prevent it |
| `Required` | Doing it twice is wrong and the store could not tell |
| `Refused` | The answer is a permission to act in the outside world. A repeated answer would permit it twice, so the caller has to read the state instead |

### Errors

- Use the constructors of `Error`. For a case of your product, define `ErrorCode::new(name, exit)`.
  Names are for good; exit codes: 2 correct the input, 3 not found, 4 the state does not allow
  it, 5 busy, 1 anything else.
- Give a hint with the next step whenever there is one. Agents follow hints, so a hint must never
  suggest a way around a refusal that is meant.
- Never put text that was sent or stored in an error. It may come from the web and read like an
  instruction. Name the field and the rule.

### Instructions and guide

Clients may cut the MCP instructions, so the rule that matters most is in the first 500
characters. Test that the instructions and the guide name only operations and fields that exist.

## Change Dodai

- It knows nothing about any product: no name, table, code or word of one.
- Something moves in when a second product needs it, not before.
- Names of fields, error codes, exit codes and the order of checks are what callers depend on.
  Changing one is a breaking change and has to be said in the commit.
- Every change is tested through the toy products, which see only the public API.
- It has to build without features: `cargo clippy -p dodai --lib -- -D warnings`.
- The code of the README is compiled by `cargo test -p dodai --all-features --doc`.
- No `unsafe`, `unwrap`, `expect`, `panic!` or indexing outside tests and `testkit`. No new dependency without a
  reason that a few lines cannot answer. No AI attribution anywhere.

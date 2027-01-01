//! Limits that every product shares.
//!
//! `field` is the field name that the error reports. No message repeats the value.

use crate::error::{Error, Result};

const MAX_LINE: usize = 200;
const MAX_LONG_TEXT: usize = 10_000;
const MAX_IDEMPOTENCY_KEY: usize = 128;

/// A name: 1 to 200 characters on one line, not blank.
pub fn name(field: &str, text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(invalid(field, "must not be empty"));
    }
    line(field, text)
}

/// A short text: at most 200 characters on one line.
pub fn line(field: &str, text: &str) -> Result<()> {
    if text.chars().any(char::is_control) {
        return Err(
            invalid(field, "must be a single line without control characters")
                .with_hint("Send it on one line, without control characters such as tabs."),
        );
    }
    max_chars(field, text, MAX_LINE).map_err(|error| error.with_hint("Send a shorter text."))
}

/// A note: at most 10 000 characters.
pub fn long_text(field: &str, text: &str) -> Result<()> {
    max_chars(field, text, MAX_LONG_TEXT)
}

/// An idempotency key: 1 to 128 printable ASCII characters.
pub fn idempotency_key(field: &str, key: &str) -> Result<()> {
    let valid = (1..=MAX_IDEMPOTENCY_KEY).contains(&key.len())
        && key.bytes().all(|b| matches!(b, b' '..=b'~'));
    if valid {
        return Ok(());
    }
    Err(invalid(
        field,
        "must be 1 to 128 printable ASCII characters",
    ))
}

/// At most `max` characters.
pub fn max_chars(field: &str, text: &str, max: usize) -> Result<()> {
    if text.chars().nth(max).is_none() {
        return Ok(());
    }
    Err(invalid(
        field,
        format!("must have at most {max} characters"),
    ))
}

/// An input error that names the field and the rule.
pub fn invalid(field: &str, rule: impl std::fmt::Display) -> Error {
    Error::invalid_input(field, format!("`{field}` {rule}"))
}

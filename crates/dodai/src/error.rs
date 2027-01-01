//! The error type every operation returns.

use std::fmt::Display;

use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

/// The result of anything in this crate that can fail.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A stable error code. The engine's own are constants here; a product adds its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorCode {
    name: &'static str,
    exit_code: u8,
}

impl ErrorCode {
    /// The input breaks a rule.
    pub const INVALID_INPUT: Self = Self::new("invalid_input", 2);
    /// There is no such operation in this interface.
    pub const UNKNOWN_OP: Self = Self::new("unknown_op", 2);
    /// The operation requires a key and got none.
    pub const IDEMPOTENCY_KEY_REQUIRED: Self = Self::new("idempotency_key_required", 2);
    /// The operation takes no key, because repeating its answer would be wrong.
    pub const IDEMPOTENCY_KEY_REFUSED: Self = Self::new("idempotency_key_refused", 2);
    /// Nothing has the given id.
    pub const NOT_FOUND: Self = Self::new("not_found", 3);
    /// The request conflicts with the current state.
    pub const CONFLICT: Self = Self::new("conflict", 4);
    /// The key was used with a different input.
    pub const IDEMPOTENCY_CONFLICT: Self = Self::new("idempotency_conflict", 4);
    /// The store was locked for too long.
    pub const BUSY: Self = Self::new("busy", 5);
    /// A file could not be read or written.
    pub const IO: Self = Self::new("io", 1);
    /// The store cannot be used.
    pub const STORE: Self = Self::new("store", 1);
    /// A bug.
    pub const INTERNAL: Self = Self::new("internal", 1);

    /// A code with its name in JSON and the exit code of the command line.
    pub const fn new(name: &'static str, exit_code: u8) -> Self {
        Self { name, exit_code }
    }

    /// The name used in JSON.
    pub const fn as_str(self) -> &'static str {
        self.name
    }

    /// The exit code of the command line for this error.
    pub const fn exit_code(self) -> u8 {
        self.exit_code
    }
}

/// An error with a stable code, a message and, where useful, a hint and details.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    code: ErrorCode,
    message: String,
    hint: Option<String>,
    details: Map<String, Value>,
    retryable: bool,
}

impl Error {
    /// An error that the same call would meet again.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            details: Map::new(),
            retryable: false,
        }
    }

    /// The value of the input field `field` breaks a rule. The message must not repeat the value:
    /// it may be text from elsewhere that reads like an instruction.
    pub fn invalid_input(field: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorCode::INVALID_INPUT, message).with_detail("field", field)
    }

    /// No operation has the given name.
    pub fn unknown_op() -> Self {
        Self::new(
            ErrorCode::UNKNOWN_OP,
            "there is no operation with this name in this interface",
        )
    }

    /// The operation was called without the idempotency key it requires.
    pub fn idempotency_key_required(op: &str) -> Self {
        Self::new(
            ErrorCode::IDEMPOTENCY_KEY_REQUIRED,
            format!("`{op}` requires an idempotency_key"),
        )
        .with_hint("Send a new unique idempotency_key; reuse it only to retry the same call.")
    }

    /// The operation was called with an idempotency key, which it never takes.
    pub fn idempotency_key_refused(op: &str) -> Self {
        Self::new(
            ErrorCode::IDEMPOTENCY_KEY_REFUSED,
            format!("`{op}` takes no idempotency_key; nothing was changed"),
        )
        .with_hint("Send the call without it. If an answer was lost, read the current state.")
    }

    /// Nothing of this kind (`item`, …) has this id.
    pub fn not_found(kind: &str, id: impl Display) -> Self {
        let id = id.to_string();
        Self::new(ErrorCode::NOT_FOUND, format!("there is no {kind} `{id}`"))
            .with_detail("kind", kind)
            .with_detail("id", id)
    }

    /// The request conflicts with the current state.
    pub fn conflict(reason: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorCode::CONFLICT, message).with_detail("reason", reason)
    }

    /// The idempotency key was already used with a different input.
    pub fn idempotency_conflict() -> Self {
        Self::new(
            ErrorCode::IDEMPOTENCY_CONFLICT,
            "this idempotency_key was already used with a different input",
        )
        .with_hint("Use a new idempotency_key for a new request.")
    }

    /// The store stayed locked for too long.
    pub fn busy() -> Self {
        Self::new(ErrorCode::BUSY, "the store is locked by another process")
            .with_hint("Send the same call again.")
            .with_retryable(true)
    }

    /// A file could not be read or written.
    pub fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::IO, message)
    }

    /// The store cannot be used.
    pub fn store(reason: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorCode::STORE, message).with_detail("reason", reason)
    }

    /// A bug.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::INTERNAL, message)
    }

    /// Says what the caller should do next.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Adds one entry to `details`.
    pub fn with_detail(mut self, key: &str, value: impl Serialize) -> Self {
        // An error must not fail to build, so an unserializable detail becomes its reason.
        let value =
            serde_json::to_value(value).unwrap_or_else(|error| Value::String(error.to_string()));
        self.details.insert(key.to_owned(), value);
        self
    }

    /// Says whether the same call can succeed later without any change.
    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    /// The stable code.
    pub fn code(&self) -> ErrorCode {
        self.code
    }

    /// What went wrong.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// What to do next.
    pub fn hint(&self) -> Option<&str> {
        self.hint.as_deref()
    }

    /// Structured facts about the error; empty when there are none.
    pub fn details(&self) -> &Map<String, Value> {
        &self.details
    }

    /// Whether the same call can succeed later without any change.
    pub fn retryable(&self) -> bool {
        self.retryable
    }
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct ErrorObject<'a> {
            code: &'a str,
            message: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            hint: Option<&'a str>,
            #[serde(skip_serializing_if = "Map::is_empty")]
            details: &'a Map<String, Value>,
            retryable: bool,
        }
        ErrorObject {
            code: self.code.as_str(),
            message: &self.message,
            hint: self.hint(),
            details: &self.details,
            retryable: self.retryable,
        }
        .serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn serializes_to_the_error_object() {
        assert_eq!(
            json!(Error::io("cannot read the file")),
            json!({"code": "io", "message": "cannot read the file", "retryable": false})
        );
        assert_eq!(
            json!(Error::invalid_input("name", "too long").with_hint("Shorten it.")),
            json!({
                "code": "invalid_input",
                "message": "too long",
                "hint": "Shorten it.",
                "details": {"field": "name"},
                "retryable": false,
            })
        );
        assert_eq!(json!(Error::busy())["retryable"], json!(true));
    }

    #[test]
    fn a_product_adds_codes_of_its_own() {
        const SOLD_OUT: ErrorCode = ErrorCode::new("sold_out", 4);
        let error = Error::new(SOLD_OUT, "m").with_retryable(true);
        assert_eq!(error.code(), SOLD_OUT);
        assert_eq!(error.code().exit_code(), 4);
        assert_eq!(json!(error)["code"], "sold_out");
        assert!(error.retryable());
    }

    #[test]
    fn displays_its_message() {
        let error: Box<dyn std::error::Error> = Box::new(Error::io("cannot read the file"));
        assert_eq!(error.to_string(), "cannot read the file");
    }
}

//! The remembered response of each keyed write. Only the registry uses this.

use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use crate::error::{Error, Result};
use crate::json::Json;
use crate::op::Tx;

/// The table that keeps them. A product has it in its first migration.
pub const TABLE: &str = "\
CREATE TABLE idempotency (
  op           TEXT NOT NULL,
  key          TEXT NOT NULL,
  request_hash TEXT NOT NULL,
  response     TEXT NOT NULL CHECK (json_valid(response)),
  created_at   TEXT NOT NULL,
  PRIMARY KEY (op, key)
) STRICT, WITHOUT ROWID;
";

/// The response stored under the key; an error when the key belongs to another request.
pub(crate) fn lookup<E>(
    tx: &Tx<'_, E>,
    op: &str,
    key: &str,
    request_hash: &str,
) -> Result<Option<Value>> {
    let stored: Option<(String, Json<Value>)> = tx
        .conn()
        .prepare_cached(
            "SELECT request_hash, response FROM idempotency WHERE op = ?1 AND key = ?2",
        )?
        .query_row([op, key], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    match stored {
        None => Ok(None),
        Some((hash, Json(response))) if hash == request_hash => Ok(Some(response)),
        Some(_) => Err(Error::idempotency_conflict()),
    }
}

/// Remembers the response to a request.
pub(crate) fn store<E>(
    tx: &Tx<'_, E>,
    op: &str,
    key: &str,
    request_hash: &str,
    response: &Value,
) -> Result<()> {
    tx.conn()
        .prepare_cached(
            "INSERT INTO idempotency (op, key, request_hash, response, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![op, key, request_hash, Json(response), tx.now()])?;
    Ok(())
}

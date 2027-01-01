//! Shared SQLite database open protocol, migrations and transactions.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{Connection, Transaction, TransactionBehavior, ffi};

use crate::error::{Error, ErrorCode, Result};

/// How long SQLite itself waits for a lock.
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a transaction may take to begin.
const BUSY_LIMIT: Duration = Duration::from_secs(30);

/// The identity and migrations of a SQLite database.
#[derive(Debug, Clone, Copy)]
pub struct Schema {
    /// The name of the product in messages, such as `Example`.
    pub product: &'static str,
    /// `details.reason` when the file belongs to another program, such as `not_an_example_store`.
    pub foreign_reason: &'static str,
    /// Expected `PRAGMA application_id` set by the first migration.
    pub application_id: i64,
    /// SQL scripts taking the schema from version `index` to `index + 1`.
    pub migrations: &'static [&'static str],
}

/// An open SQLite database following the WAL and locking protocol. One per thread.
#[derive(Debug)]
pub struct Database {
    conn: Connection,
    schema: Schema,
}

impl Database {
    /// Opens the database at `path`, checks ownership, configures WAL and applies migrations.
    pub fn open(path: &Path, schema: &Schema) -> Result<Self> {
        #[cfg(unix)]
        create_private(path)?;
        let conn = Connection::open(path)
            .map_err(|error| Error::io(format!("cannot open `{}`: {error}", path.display())))?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        retry_busy(&conn, BUSY_LIMIT, || prepare(&conn, path, schema))?;
        Ok(Self {
            conn,
            schema: *schema,
        })
    }

    /// Begins a transaction: deferred for a read, immediate for a write.
    pub fn begin(&self, behavior: TransactionBehavior) -> Result<Transaction<'_>> {
        retry_busy(&self.conn, BUSY_LIMIT, || {
            let transaction = Transaction::new_unchecked(&self.conn, behavior)?;
            if user_version(&transaction)? != self.schema.migrations.len() {
                let product = self.schema.product;
                return Err(Error::store(
                    "upgraded",
                    format!("a newer version of {product} upgraded the store while it was open"),
                )
                .with_hint(format!(
                    "Restart this program with the newer version of {product}."
                )));
            }
            Ok(transaction)
        })
    }

    /// Exposes the underlying SQLite connection for inspection.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Exposes the underlying SQLite connection mutably, e.g. to register a progress handler.
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// Everything between connecting and the first transaction. Safe to repeat.
fn prepare(conn: &Connection, path: &Path, schema: &Schema) -> Result<()> {
    // The table count and the id must come from one snapshot: between two, another process can
    // create the store. The snapshot has to end before the journal mode can change.
    check_owner(
        &*Transaction::new_unchecked(conn, TransactionBehavior::Deferred)?,
        path,
        schema,
    )?;

    let mode: String =
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    if mode != "wal" {
        return Err(
            Error::io("the file system of the store does not support SQLite's WAL mode")
                .with_hint("Move the directory to a local disk."),
        );
    }
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "recursive_triggers", true)?;

    let schema_version = schema.migrations.len();
    if user_version(conn)? < schema_version {
        migrate(conn, path, schema)?;
    }
    if user_version(conn)? > schema_version {
        let product = schema.product;
        return Err(Error::store(
            "too_new",
            format!("a newer version of {product} created this store"),
        )
        .with_hint(format!("Update {product} to open it.")));
    }
    Ok(())
}

fn migrate(conn: &Connection, path: &Path, schema: &Schema) -> Result<()> {
    let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // Another process can have created or migrated the store before the lock was held.
    check_owner(&transaction, path, schema)?;
    let version = user_version(&transaction)?;
    let schema_version = schema.migrations.len();
    if version < schema_version {
        for migration in schema.migrations.iter().skip(version) {
            transaction.execute_batch(migration)?;
        }
        transaction.execute_batch(&format!("PRAGMA user_version = {schema_version}"))?;
    }
    Ok(transaction.commit()?)
}

/// Fails when the database belongs to another program.
fn check_owner(conn: &Connection, path: &Path, schema: &Schema) -> Result<()> {
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("database");
    let foreign = || {
        Error::store(
            schema.foreign_reason,
            format!(
                "the file {filename} in this directory is not a database of {}",
                schema.product
            ),
        )
        .with_hint("Choose another directory.")
    };
    let objects: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))
        .map_err(|error| match failure(&error) {
            Some(ffi::ErrorCode::NotADatabase) => foreign(),
            _ => error.into(),
        })?;
    let application_id: i64 = conn.pragma_query_one(None, "application_id")?;
    let is_new = objects == 0 && application_id == 0;
    if !is_new && application_id != schema.application_id {
        return Err(foreign());
    }
    Ok(())
}

/// Creates the file closed to other users, whatever its directory allows. SQLite gives the files
/// beside it the same permissions.
#[cfg(unix)]
fn create_private(path: &Path) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let created = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path);
    match created {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => Err(Error::io(format!(
            "cannot create `{}`: {error}",
            path.display()
        ))),
        _ => Ok(()),
    }
}

fn user_version(conn: &Connection) -> Result<usize> {
    let version: i64 = conn.pragma_query_one(None, "user_version")?;
    Ok(usize::try_from(version).unwrap_or(0))
}

/// Repeats `attempt` while the database is locked, until `limit` has passed.
fn retry_busy<T>(
    conn: &Connection,
    limit: Duration,
    mut attempt: impl FnMut() -> Result<T>,
) -> Result<T> {
    let deadline = Instant::now() + limit;
    let mut longest_pause_ms = 10;
    loop {
        // SQLite must not wait past the deadline either.
        let left = deadline.saturating_duration_since(Instant::now());
        let result = if left < BUSY_TIMEOUT {
            conn.busy_timeout(left)?;
            let result = attempt();
            conn.busy_timeout(BUSY_TIMEOUT)?;
            result
        } else {
            attempt()
        };
        match result {
            Err(error) if error.code() == ErrorCode::BUSY && Instant::now() < deadline => {
                #[cfg(test)]
                before_retry::run();
                // The hasher is seeded at random, so waiting processes spread out.
                let random = RandomState::new().build_hasher().finish();
                thread::sleep(Duration::from_millis(1 + random % longest_pause_ms));
                longest_pause_ms = (longest_pause_ms * 2).min(500);
            }
            result => return result,
        }
    }
}

fn failure(error: &rusqlite::Error) -> Option<ffi::ErrorCode> {
    match error {
        rusqlite::Error::SqliteFailure(error, _) | rusqlite::Error::SqlInputError { error, .. } => {
            Some(error.code)
        }
        _ => None,
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::Error as Sql;

        let unreadable = matches!(
            error,
            Sql::FromSqlConversionFailure(..)
                | Sql::IntegralValueOutOfRange(..)
                | Sql::InvalidColumnType(..)
                | Sql::Utf8Error(..)
        );
        match failure(&error) {
            // The locking protocol fails when processes race to start using the WAL.
            Some(
                ffi::ErrorCode::DatabaseBusy
                | ffi::ErrorCode::DatabaseLocked
                | ffi::ErrorCode::FileLockingProtocolFailed,
            ) => Self::busy(),
            Some(
                ffi::ErrorCode::ReadOnly
                | ffi::ErrorCode::DiskFull
                | ffi::ErrorCode::SystemIoFailure
                | ffi::ErrorCode::CannotOpen,
            ) => Self::io(format!("cannot read or write the store: {error}")).with_hint(
                "Check that the disk of the store has free space and that its directory and files \
                 are writable, then send the same call again.",
            ),
            Some(ffi::ErrorCode::DatabaseCorrupt | ffi::ErrorCode::NotADatabase) => corrupt(&error),
            None if unreadable => corrupt(&error),
            // Its text has the whole SQL.
            _ if let Sql::SqlInputError { msg, .. } = &error => {
                Self::internal(format!("the store failed: {msg}"))
            }
            _ => Self::internal(format!("the store failed: {error}")),
        }
    }
}

/// The stored data cannot be what the product wrote.
pub fn corrupt(cause: impl std::fmt::Display) -> Error {
    Error::store("corrupt", format!("the store is damaged: {cause}"))
        .with_hint("Restore the store from a backup.")
}

/// Lets a test end what an attempt failed on before the next attempt, without a second thread.
#[cfg(test)]
pub(crate) mod before_retry {
    use std::cell::RefCell;

    thread_local! {
        static ACTION: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    /// Calls `work` and runs `action` before its first retry, which there has to be.
    pub(crate) fn call<T>(action: impl FnOnce() + 'static, work: impl FnOnce() -> T) -> T {
        ACTION.set(Some(Box::new(action)));
        let result = work();
        // Taken, so that what the action owns is dropped here and not when the thread ends.
        assert!(ACTION.take().is_none(), "nothing was retried");
        result
    }

    pub(crate) fn run() {
        if let Some(action) = ACTION.take() {
            action();
        }
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::types::Type;

    use super::*;

    const TEST_APP_ID: i64 = 0x5445_5354;
    const TEST_MIGRATIONS: [&str; 1] =
        ["PRAGMA application_id = 0x54455354; CREATE TABLE items (id INTEGER PRIMARY KEY) STRICT;"];
    const TEST_SCHEMA: Schema = Schema {
        product: "Test",
        foreign_reason: "not_a_test_store",
        application_id: TEST_APP_ID,
        migrations: &TEST_MIGRATIONS,
    };

    #[test]
    fn a_connection_has_the_documented_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let mut db = Database::open(&path, &TEST_SCHEMA).unwrap();
        let transaction = db.begin(TransactionBehavior::Deferred).unwrap();
        let number = |pragma: &str| -> i64 { transaction.pragma_query_one(None, pragma).unwrap() };
        assert_eq!(number("busy_timeout"), 10_000);
        assert_eq!(number("synchronous"), 2);
        assert_eq!(number("foreign_keys"), 1);
        assert_eq!(number("recursive_triggers"), 1);
        assert_eq!(number("application_id"), TEST_APP_ID);
        assert_eq!(number("user_version"), 1);
        let mode: String = transaction.pragma_query_one(None, "journal_mode").unwrap();
        assert_eq!(mode, "wal");
        drop(transaction);
        // `connection_mut` exposes the live connection for progress handlers and similar hooks.
        let count: i64 = db
            .connection_mut()
            .query_row("SELECT count(*) FROM items", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn a_foreign_or_newer_database_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let foreign_path = dir.path().join("foreign.db");
        let conn = Connection::open(&foreign_path).unwrap();
        conn.execute_batch("CREATE TABLE other (x INTEGER);")
            .unwrap();
        drop(conn);
        let error = Database::open(&foreign_path, &TEST_SCHEMA).unwrap_err();
        assert_eq!(error.code(), ErrorCode::STORE);
        assert_eq!(error.details()["reason"], "not_a_test_store");

        let newer_path = dir.path().join("newer.db");
        let db = Database::open(&newer_path, &TEST_SCHEMA).unwrap();
        db.connection()
            .execute_batch("PRAGMA user_version = 2")
            .unwrap();
        let error = Database::open(&newer_path, &TEST_SCHEMA).unwrap_err();
        assert_eq!(error.code(), ErrorCode::STORE);
        assert_eq!(error.details()["reason"], "too_new");
    }

    #[test]
    fn an_upgrade_between_open_and_begin_returns_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("upgraded.db");
        let db = Database::open(&path, &TEST_SCHEMA).unwrap();
        db.connection()
            .execute_batch("PRAGMA user_version = 2")
            .unwrap();
        for behavior in [
            TransactionBehavior::Deferred,
            TransactionBehavior::Immediate,
        ] {
            let error = db.begin(behavior).unwrap_err();
            assert_eq!(error.code(), ErrorCode::STORE);
            assert_eq!(error.details()["reason"], "upgraded");
        }
    }

    #[test]
    fn a_lock_is_waited_for_and_then_busy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("busy.db");
        let holder = Database::open(&path, &TEST_SCHEMA).unwrap();
        let waiter = Database::open(&path, &TEST_SCHEMA).unwrap();
        waiter.conn.busy_timeout(Duration::ZERO).unwrap();
        let lock = holder.begin(TransactionBehavior::Immediate).unwrap();
        let error = retry_busy(&waiter.conn, Duration::from_millis(50), || {
            Ok(Transaction::new_unchecked(
                &waiter.conn,
                TransactionBehavior::Immediate,
            )?)
        })
        .unwrap_err();
        assert_eq!(error.code(), ErrorCode::BUSY);
        assert!(error.retryable());

        drop(lock);

        // Without a wait inside SQLite, only the retry in `begin` can get the lock.
        waiter.conn.busy_timeout(Duration::ZERO).unwrap();
        holder.conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        before_retry::call(
            move || holder.conn.execute_batch("ROLLBACK").unwrap(),
            || waiter.begin(TransactionBehavior::Immediate),
        )
        .unwrap();
    }

    #[test]
    fn sqlite_does_not_wait_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limit.db");
        let holder = Database::open(&path, &TEST_SCHEMA).unwrap();
        let waiter = Database::open(&path, &TEST_SCHEMA).unwrap();
        let lock = holder.begin(TransactionBehavior::Immediate).unwrap();
        let limit = Duration::from_millis(200);
        let sqlite_waits =
            || -> i64 { waiter.conn.pragma_query_one(None, "busy_timeout").unwrap() };
        // Counted from the first attempt, so never before the deadline of `retry_busy`.
        let mut end = None;
        let mut is_last = false;
        let error = retry_busy(&waiter.conn, limit, || {
            assert!(!is_last, "retried after the limit");
            let now = Instant::now();
            is_last = now >= *end.get_or_insert(now + limit);
            assert!(u128::try_from(sqlite_waits()).unwrap() <= limit.as_millis());
            Ok(Transaction::new_unchecked(
                &waiter.conn,
                TransactionBehavior::Immediate,
            )?)
        })
        .unwrap_err();
        assert_eq!(error.code(), ErrorCode::BUSY);
        assert_eq!(sqlite_waits(), 10_000);
        drop(lock);
    }

    #[test]
    fn sqlite_errors_map_to_their_codes() {
        let sqlite =
            |code| Error::from(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None));
        for code in [
            ffi::SQLITE_BUSY,
            ffi::SQLITE_BUSY_SNAPSHOT,
            ffi::SQLITE_LOCKED,
            ffi::SQLITE_PROTOCOL,
        ] {
            assert_eq!(sqlite(code).code(), ErrorCode::BUSY);
        }
        for code in [
            ffi::SQLITE_READONLY,
            ffi::SQLITE_FULL,
            ffi::SQLITE_IOERR_WRITE,
            ffi::SQLITE_CANTOPEN,
        ] {
            let error = sqlite(code);
            assert_eq!(error.code(), ErrorCode::IO);
            assert!(error.hint().is_some());
        }
        let unreadable =
            rusqlite::Error::InvalidColumnType(0, "currency".to_owned(), Type::Integer);
        for error in [
            sqlite(ffi::SQLITE_CORRUPT),
            sqlite(ffi::SQLITE_NOTADB),
            unreadable.into(),
        ] {
            assert_eq!(error.code(), ErrorCode::STORE);
            assert_eq!(error.details()["reason"], "corrupt");
        }
        for error in [
            sqlite(ffi::SQLITE_CONSTRAINT),
            rusqlite::Error::QueryReturnedNoRows.into(),
        ] {
            assert_eq!(error.code(), ErrorCode::INTERNAL);
        }
    }
}

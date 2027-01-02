//! Opening the store, and the record of who changed what.

use dodai::database::{Database, Schema};
use dodai::files::Files;
use dodai::home::{Home, Place};
use dodai::{Engine, Result};
use rusqlite::params;
use serde_json::Value;

use crate::model::{ApplicationId, JobId, ListingId};
use crate::ops;

/// Where the store is unless told otherwise.
pub const PLACE: Place = Place {
    variable: "RIREKI_HOME",
    directory: ".rireki",
};

/// Each entry takes the schema from the version of its index to the next one.
const MIGRATIONS: [&str; 1] = [include_str!("../migrations/0001_init.sql")];
const SCHEMA: Schema = Schema {
    product: "Rireki",
    foreign_reason: "not_a_rireki_store",
    application_id: 0x5249_524B,
    migrations: &MIGRATIONS,
};

/// What the operations need besides the database: the rules for the files of a backup and an export.
/// They read no file and reach no network.
#[derive(Debug)]
pub struct Env {
    pub(crate) files: Files,
}

/// An open store. Open one per thread.
pub type Rireki = Engine<Env>;
/// The transaction an operation runs in.
pub type Tx<'a> = dodai::Tx<'a, Env>;

const DATABASE: &str = "rireki.db";

/// The rules for a new file: one of `--out`, a backup or an export.
pub fn files(home: Home) -> Files {
    Files {
        home,
        database: DATABASE,
        temporary: ".rireki-",
        stand_in: None,
    }
}

/// Opens the store in `home` and creates it when there is none.
pub fn open(home: &Home) -> Result<Rireki> {
    home.create()?;
    let database = Database::open(&home.root().join(DATABASE), &SCHEMA)?;
    let env = Env {
        files: files(home.clone()),
    };
    Ok(Engine::new(database, env, ops::registry()))
}

/// What an event is about.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct About {
    pub job: Option<JobId>,
    pub listing: Option<ListingId>,
    pub application: Option<ApplicationId>,
}

/// Records a change.
pub(crate) fn event(tx: &Tx<'_>, kind: &str, about: About, detail: &Value) -> Result<()> {
    tx.conn()
        .prepare_cached(
            "INSERT INTO events (at, actor, kind, job_id, listing_id, application_id, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            tx.now(),
            tx.actor(),
            kind,
            about.job,
            about.listing,
            about.application,
            dodai::Json(detail)
        ])?;
    Ok(())
}

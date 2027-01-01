//! An open store with the operations of one product.

use serde_json::Value;

use crate::database::Database;
use crate::error::{Error, Result};
use crate::op::{CallMeta, Op, Registry, Reply, invoke, to_json};

/// An open store. Open one per thread.
#[derive(Debug)]
pub struct Engine<E: 'static> {
    database: Database,
    env: E,
    registry: &'static Registry<E>,
}

impl<E> Engine<E> {
    /// Joins an open database, what the operations need besides it, and the operations.
    pub fn new(database: Database, env: E, registry: &'static Registry<E>) -> Self {
        Self {
            database,
            env,
            registry,
        }
    }

    /// Every operation, with its schemas.
    pub fn registry(&self) -> &'static Registry<E> {
        self.registry
    }

    /// Calls the operation named `op` with a JSON input.
    pub fn call(&self, op: &str, input: Value, meta: &CallMeta) -> Result<Value> {
        self.registry
            .get(op)
            .ok_or_else(Error::unknown_op)?
            .call(self, input, meta)
    }

    /// Calls the operation `O` with a typed input. The same rules apply as in `call`.
    pub fn run<O: Op<E>>(&self, input: O::Input, meta: &CallMeta) -> Result<Reply<O::Output>> {
        invoke::<E, O>(self, to_json(&input)?, meta)
    }

    /// The database, for what is not an operation.
    pub fn database(&self) -> &Database {
        &self.database
    }

    /// What the operations need besides the database.
    pub fn env(&self) -> &E {
        &self.env
    }
}

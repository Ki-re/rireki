//! Operations and the one way to call them.

use std::collections::HashSet;

use rusqlite::{Connection, TransactionBehavior};
use schemars::JsonSchema;
use schemars::generate::{Contract, SchemaSettings};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use serde_path_to_error::Segment;
use sha2::{Digest, Sha256};
use uuid::ContextV7;

use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::idempotency;
use crate::text::hex;
use crate::time::Timestamp;
use crate::validate;

const KEY_FIELD: &str = "idempotency_key";
const REPLAYED_FIELD: &str = "replayed";

/// Whether an operation changes the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    /// It changes nothing.
    Read,
    /// It changes the store, once per idempotency key.
    Write {
        /// Whether a key has to be given.
        idempotency: Idempotency,
    },
}

/// Whether a write needs an idempotency key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Idempotency {
    /// A key may be given.
    Optional,
    /// A key must be given.
    Required,
    /// No key may be given: a caller that lost the answer has to read the state, because the
    /// repeated answer would say again that it may go ahead.
    Refused,
}

/// Whether an operation takes a path of the local file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paths {
    /// It takes none, so it can be served over HTTP.
    None,
    /// It reads a file.
    Reads,
    /// It writes a file.
    Writes,
}

/// A capability of a product, offered with the same name and shape by every interface. `E` is what
/// the operations of the product need besides the database.
pub trait Op<E>: 'static {
    /// `<group>_<verb>` in snake_case.
    const NAME: &'static str;
    /// Tells an agent what the operation does and when to use it.
    const DESCRIPTION: &'static str;
    /// Whether it changes the store.
    const KIND: OpKind;
    /// Whether it takes a local path.
    const PATHS: Paths = Paths::None;
    /// Whether it reaches another machine or manages which ones are reached. Such an operation is
    /// not served over HTTP.
    const NETWORK: bool = false;
    /// A struct with `deny_unknown_fields`.
    type Input: DeserializeOwned + Serialize + JsonSchema;
    /// A struct that can be read back from its own JSON.
    type Output: Serialize + DeserializeOwned + JsonSchema;
    /// What `prepare` hands to `run`.
    type Prepared: Default;

    /// Slow, lock-free work: hash files, write blobs and read archives for a write, and the
    /// network I/O of a read or a write. Must be idempotent. Runs before the transaction.
    fn prepare(_env: &E, _input: &Self::Input) -> Result<Self::Prepared> {
        Ok(Self::Prepared::default())
    }

    /// The operation, inside exactly one transaction (deferred for `Read`,
    /// `BEGIN IMMEDIATE` for `Write`). Runs at most once per call.
    fn run(tx: &Tx<'_, E>, input: &Self::Input, prepared: Self::Prepared) -> Result<Self::Output>;
}

/// The transaction an operation runs in.
#[derive(Debug)]
pub struct Tx<'a, E> {
    conn: &'a Connection,
    env: &'a E,
    actor: &'a str,
    now: Timestamp,
    ids: ContextV7,
}

impl<'a, E> Tx<'a, E> {
    /// Wraps a transaction that has begun, so that the time is taken under its lock.
    pub(crate) fn new(conn: &'a Connection, env: &'a E, actor: &'a str) -> Self {
        Self {
            conn,
            env,
            actor,
            now: Timestamp::now(),
            ids: ContextV7::new(),
        }
    }

    /// The connection, for the SQL of the product.
    pub fn conn(&self) -> &Connection {
        self.conn
    }

    /// The time of the transaction.
    pub fn now(&self) -> Timestamp {
        self.now
    }

    /// Who makes the call; empty when not given.
    pub fn actor(&self) -> &str {
        self.actor
    }

    /// A new id with the time of the transaction. The ids of one transaction rise in the order
    /// they are made.
    pub fn new_id<T: Id>(&self) -> T {
        T::generate(self.now, &self.ids)
    }

    /// What the operations need besides the database.
    pub fn env(&self) -> &E {
        self.env
    }
}

/// What a caller says about a call besides its input.
#[derive(Debug, Clone, Default)]
pub struct CallMeta {
    /// Who makes the call; for the product to record.
    pub actor: String,
    /// The idempotency key of a write, unless the input has it. A read ignores it.
    pub idempotency_key: Option<String>,
}

/// The outcome of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply<T> {
    /// What the operation returned.
    pub output: T,
    /// Whether this is the remembered output of an earlier call with the same key.
    pub replayed: bool,
}

/// Every operation, in the order they are listed to callers.
#[derive(Debug)]
pub struct Registry<E: 'static> {
    operations: Vec<Operation<E>>,
}

impl<E> Registry<E> {
    /// The operations of a product.
    pub fn new(operations: Vec<Operation<E>>) -> Self {
        Self { operations }
    }

    /// Every operation.
    pub fn iter(&self) -> impl Iterator<Item = &Operation<E>> {
        self.operations.iter()
    }

    /// The operation with this name.
    pub fn get(&self, name: &str) -> Option<&Operation<E>> {
        self.iter().find(|operation| operation.name == name)
    }
}

/// An operation as interfaces see it.
#[derive(Debug)]
pub struct Operation<E: 'static> {
    /// Its name.
    pub name: &'static str,
    /// What it does and when to use it.
    pub description: &'static str,
    /// Whether it changes the store.
    pub kind: OpKind,
    /// Whether it takes a local path.
    pub paths: Paths,
    /// Whether it reaches another machine or manages which ones are reached.
    pub network: bool,
    /// The JSON Schema of its input, with the idempotency key of a write.
    pub input_schema: Value,
    /// The JSON Schema of its output, with the replay marker of a write.
    pub output_schema: Value,
    call: fn(&Engine<E>, Value, &CallMeta) -> Result<Value>,
    /// What `testkit::unreadable` finds in its output.
    #[cfg(feature = "testkit")]
    pub unreadable_outputs: Vec<String>,
}

impl<E> Operation<E> {
    /// The entry of `O`.
    pub fn of<O: Op<E>>() -> Self {
        let mut input_schema = schema_of::<O::Input>(Contract::Deserialize);
        let mut output_schema = schema_of::<O::Output>(Contract::Serialize);
        if let OpKind::Write { idempotency } = O::KIND
            && idempotency != Idempotency::Refused
        {
            let key = json!({
                "description": "Identifies this request. Repeat the call with the same key to \
                    retry it without repeating its effect; use a new random key \
                    for every new request, never one made from its input.",
                "type": "string",
                "minLength": 1,
                "maxLength": 128,
            });
            let is_required = idempotency == Idempotency::Required;
            add_property(&mut input_schema, KEY_FIELD, key, is_required);
            let replayed = json!({
                "description": "True when this is the result of an earlier call with the same \
                    idempotency_key and nothing was repeated.",
                "type": "boolean",
            });
            add_property(&mut output_schema, REPLAYED_FIELD, replayed, false);
        }
        Self {
            name: O::NAME,
            description: O::DESCRIPTION,
            kind: O::KIND,
            paths: O::PATHS,
            network: O::NETWORK,
            input_schema,
            output_schema,
            call: call::<E, O>,
            #[cfg(feature = "testkit")]
            unreadable_outputs: crate::testkit::unreadable::<O::Output>(),
        }
    }

    /// Calls the operation with a JSON input. `replayed: true` marks a remembered output.
    pub(crate) fn call(&self, engine: &Engine<E>, input: Value, meta: &CallMeta) -> Result<Value> {
        (self.call)(engine, input, meta)
    }
}

/// The schema of a type as it is read or written, with references inlined.
pub(crate) fn schema_of<T: JsonSchema>(contract: Contract) -> Value {
    let settings = SchemaSettings::draft2020_12().with(|settings| {
        settings.inline_subschemas = true;
        settings.contract = contract;
    });
    let generator = settings.into_generator();
    generator.into_root_schema_for::<T>().to_value()
}

fn add_property(schema: &mut Value, name: &str, property: Value, is_required: bool) {
    let Some(schema) = schema.as_object_mut() else {
        return;
    };
    let properties = schema.entry("properties").or_insert_with(|| json!({}));
    if let Some(properties) = properties.as_object_mut() {
        properties.insert(name.to_owned(), property);
    }
    if is_required {
        let required = schema.entry("required").or_insert_with(|| json!([]));
        if let Some(required) = required.as_array_mut() {
            required.push(name.into());
        }
    }
}

fn call<E, O: Op<E>>(engine: &Engine<E>, input: Value, meta: &CallMeta) -> Result<Value> {
    let Reply { output, replayed } = invoke::<E, O>(engine, input, meta)?;
    let mut output = to_json(&output)?;
    if replayed && let Some(output) = output.as_object_mut() {
        output.insert(REPLAYED_FIELD.to_owned(), true.into());
    }
    Ok(output)
}

/// The remembered identity of a keyed write.
struct Request {
    key: String,
    hash: String,
}

/// Every call of every interface runs through here.
pub(crate) fn invoke<E, O: Op<E>>(
    engine: &Engine<E>,
    input: Value,
    meta: &CallMeta,
) -> Result<Reply<O::Output>> {
    validate::line("actor", &meta.actor)?;
    let Value::Object(mut fields) = input else {
        return Err(Error::invalid_input(
            "input",
            "the input must be a JSON object",
        ));
    };
    let (behavior, key) = match O::KIND {
        OpKind::Read => (TransactionBehavior::Deferred, None),
        OpKind::Write { idempotency } => {
            let key = take_key(&mut fields, meta)?;
            if key.is_none() && idempotency == Idempotency::Required {
                return Err(Error::idempotency_key_required(O::NAME));
            }
            if key.is_some() && idempotency == Idempotency::Refused {
                return Err(Error::idempotency_key_refused(O::NAME));
            }
            (TransactionBehavior::Immediate, key)
        }
    };
    let input: O::Input = parse_input(fields)?;
    let request = match key {
        None => None,
        Some(key) => Some(Request {
            key,
            hash: request_hash(&input)?,
        }),
    };

    // A replay must not depend on what `prepare` needs, such as a file that is gone by now.
    if let Some(request) = &request
        && let Some(reply) = recorded::<E, O>(engine, request, meta)?
    {
        return Ok(reply);
    }
    let prepared = match O::prepare(engine.env(), &input) {
        Ok(prepared) => prepared,
        // The same call may have committed meanwhile and its caller removed the file. An error of
        // this lookup replaces that of `prepare`.
        Err(error) => {
            return match &request {
                Some(request) => recorded::<E, O>(engine, request, meta)?.ok_or(error),
                None => Err(error),
            };
        }
    };

    // Dropping the transaction on an error rolls everything back.
    let transaction = engine.database().begin(behavior)?;
    let tx = Tx::new(&transaction, engine.env(), &meta.actor);
    if let Some(request) = &request
        && let Some(reply) = replay::<E, O>(&tx, request)?
    {
        return Ok(reply);
    }
    let output = O::run(&tx, &input, prepared)?;
    if let Some(Request { key, hash }) = &request {
        idempotency::store(&tx, O::NAME, key, hash, &to_json(&output)?)?;
    }
    transaction.commit()?;
    Ok(Reply {
        output,
        replayed: false,
    })
}

/// The remembered reply to a request, read in a transaction of its own.
fn recorded<E, O: Op<E>>(
    engine: &Engine<E>,
    request: &Request,
    meta: &CallMeta,
) -> Result<Option<Reply<O::Output>>> {
    let transaction = engine.database().begin(TransactionBehavior::Deferred)?;
    replay::<E, O>(&Tx::new(&transaction, engine.env(), &meta.actor), request)
}

fn replay<E, O: Op<E>>(tx: &Tx<'_, E>, request: &Request) -> Result<Option<Reply<O::Output>>> {
    let Some(response) = idempotency::lookup(tx, O::NAME, &request.key, &request.hash)? else {
        return Ok(None);
    };
    let output = serde_json::from_value(response).map_err(|error| {
        Error::internal(format!("cannot read a remembered response: {error}")).with_hint(
            "The original call did take effect. Do not repeat it with a new idempotency_key; \
             read the current state instead.",
        )
    })?;
    Ok(Some(Reply {
        output,
        replayed: true,
    }))
}

/// Takes the idempotency key out of the input, or from the call.
fn take_key(fields: &mut Map<String, Value>, meta: &CallMeta) -> Result<Option<String>> {
    let given = match fields.remove(KEY_FIELD) {
        None => None,
        Some(Value::String(key)) => Some(key),
        Some(_) => {
            return Err(Error::invalid_input(
                KEY_FIELD,
                format!("`{KEY_FIELD}` must be a string"),
            ));
        }
    };
    let key = match (given, meta.idempotency_key.clone()) {
        (Some(given), Some(of_call)) if given != of_call => {
            return Err(Error::invalid_input(
                KEY_FIELD,
                format!("the call and its input have a different `{KEY_FIELD}`"),
            )
            .with_hint("Send the key in one place."));
        }
        (given, of_call) => given.or(of_call),
    };
    if let Some(key) = &key {
        validate::idempotency_key(KEY_FIELD, key)?;
    }
    Ok(key)
}

/// Reads the input. Its errors name fields and what was expected, never what was sent: that may be
/// text from elsewhere that reads like an instruction.
fn parse_input<T: DeserializeOwned + JsonSchema>(fields: Map<String, Value>) -> Result<T> {
    serde_path_to_error::deserialize(Value::Object(fields)).map_err(|error| {
        let known = property_names(&schema_of::<T>(Contract::Deserialize));
        let mut path = Vec::new();
        for segment in error.path() {
            match segment {
                Segment::Seq { index } => path.push(index.to_string()),
                // A key that no schema has was sent by the caller.
                Segment::Map { key } if known.contains(key) => path.push(key.clone()),
                Segment::Map { .. } => path.push("*".to_owned()),
                Segment::Enum { .. } | Segment::Unknown => {}
            }
        }
        let message = error.inner().to_string();
        // Serde reports a missing field at its parent.
        let missing = message
            .strip_prefix("missing field `")
            .and_then(|rest| rest.strip_suffix('`'));
        if let Some(name) = missing {
            path.push(name.to_owned());
        }
        let field = if path.is_empty() {
            "input".to_owned()
        } else {
            path.join(".")
        };
        // Without fields, serde names nothing it expected, and the last `, expected ` can be in
        // the name that was sent.
        let takes_none =
            message.starts_with("unknown field") && message.ends_with(", there are no fields");
        let what = match (missing, message.rsplit_once(", expected ")) {
            _ if takes_none => "takes no fields".to_owned(),
            (Some(_), _) => "is missing".to_owned(),
            (_, Some((got, expected))) if got.starts_with("unknown field") => {
                format!("is not a known field; expected {expected}")
            }
            (_, Some((got, expected))) if got.starts_with("unknown variant") => {
                format!("is not a known value; expected {expected}")
            }
            (_, Some((_, expected))) => format!("is not valid; expected {expected}"),
            // The types of the product say what they accept.
            (_, None) => format!("is not valid: {message}"),
        };
        Error::invalid_input(&field, format!("`{field}` {what}"))
    })
}

/// The names of all properties in a schema, nested ones included.
fn property_names(schema: &Value) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut rest = vec![schema];
    while let Some(schema) = rest.pop() {
        match schema {
            Value::Object(members) => {
                if let Some(Value::Object(properties)) = members.get("properties") {
                    names.extend(properties.keys().cloned());
                }
                rest.extend(members.values());
            }
            Value::Array(items) => rest.extend(items),
            _ => {}
        }
    }
    names
}

/// The same for every way to write the same request: defaults are filled in and keys sorted.
///
/// Because the hash covers the filled-in defaults, a retry across an upgrade that adds an input
/// field is an `idempotency_conflict` by design.
fn request_hash(input: &impl Serialize) -> Result<String> {
    // `Value` keeps the keys of its objects sorted.
    let canonical = to_json(input)?.to_string();
    Ok(hex(&Sha256::digest(canonical)))
}

pub(crate) fn to_json(value: &impl Serialize) -> Result<Value> {
    serde_json::to_value(value)
        .map_err(|error| Error::internal(format!("cannot write a value as JSON: {error}")))
}

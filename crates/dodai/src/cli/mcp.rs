//! A tools-only MCP server on stdin and stdout.
//!
//! It serves requests of the stateless form of the protocol ("modern") and of the form that
//! begins with `initialize` ("legacy") side by side, because clients use either:
//! <https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning>.

use std::io::{self, BufRead, Read, Write};

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::Product;
use super::output::write_line;
use super::session::Session;
use crate::op::{CallMeta, Idempotency, OpKind, Operation, Paths};
use crate::validate;

/// <https://modelcontextprotocol.io/specification/2026-07-28>
const MODERN: &str = "2026-07-28";
/// <https://modelcontextprotocol.io/specification/2025-11-25>, the answer to any other revision,
/// and <https://modelcontextprotocol.io/specification/2025-06-18>.
const LEGACY: [&str; 2] = [LATEST_LEGACY, "2025-06-18"];
const LATEST_LEGACY: &str = "2025-11-25";

const PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const UNSUPPORTED_PROTOCOL_VERSION: i32 = -32022;

/// The longest input line in bytes, without its newline.
const MAX_LINE: u64 = 8 * 1024 * 1024;
/// How long a client may keep the answers that are fixed when the binary is built.
const TTL_MS: u32 = 3_600_000;

/// Answers the messages on `input` until it ends. `actor` wins over the name of the client.
pub fn serve<E>(
    mut input: impl BufRead,
    mut output: impl Write,
    session: Session<E>,
    actor: Option<String>,
) -> io::Result<()> {
    let mut server = Server {
        session,
        actor,
        legacy: None,
    };
    loop {
        let answer = match read_line(&mut input, MAX_LINE)? {
            Line::End => return Ok(()),
            Line::TooLong => Some(failure(
                None,
                RpcError::new(INVALID_REQUEST, "the line is longer than 8 MiB"),
            )),
            Line::Message(line) => server.answer(&line),
        };
        if let Some(answer) = answer {
            write_line(&mut output, &answer)?;
        }
    }
}

enum Line {
    Message(Vec<u8>),
    TooLong,
    End,
}

/// Reads one line. Of a line longer than `limit` it keeps no more than that in memory.
fn read_line(input: &mut impl BufRead, limit: u64) -> io::Result<Line> {
    let mut line = Vec::new();
    // One byte more than the limit is room for the newline.
    let length = input.take(limit + 1).read_until(b'\n', &mut line)?;
    if length == 0 {
        return Ok(Line::End);
    }
    if length as u64 > limit && line.last() != Some(&b'\n') {
        input.skip_until(b'\n')?;
        return Ok(Line::TooLong);
    }
    Ok(Line::Message(line))
}

#[derive(Serialize)]
struct RpcError {
    code: i32,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

impl RpcError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    fn missing_meta(key: &str) -> Self {
        Self::new(
            INVALID_PARAMS,
            format!("Invalid params: missing _meta field {key}"),
        )
    }

    fn unknown_method() -> Self {
        Self::new(METHOD_NOT_FOUND, "Method not found")
    }
}

type Outcome<T = Value> = Result<T, RpcError>;

/// An error response. Without an id it answers a message that was no request.
fn failure(id: Option<&Value>, error: RpcError) -> Value {
    match id {
        Some(id) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        None => json!({"jsonrpc": "2.0", "error": error}),
    }
}

struct Request {
    id: Value,
    method: String,
    params: Value,
}

/// The client that sent `initialize`.
struct Legacy {
    client_name: Option<String>,
}

struct Server<E: 'static> {
    session: Session<E>,
    actor: Option<String>,
    legacy: Option<Legacy>,
}

impl<E> Server<E> {
    /// The message to send back, if any.
    fn answer(&mut self, line: &[u8]) -> Option<Value> {
        // Without the line break, the place of the error is always in line 1.
        let message = match serde_json::from_slice::<Value>(line.trim_ascii_end()) {
            Ok(message) => message,
            Err(error) => {
                let message = format!("Parse error: the line is not JSON: {error}");
                return Some(failure(None, RpcError::new(PARSE_ERROR, message)));
            }
        };
        if message.get("id").is_none() && message.get("method").is_some_and(Value::is_string) {
            return None; // A notification; none of them concerns this server.
        }
        let Some(request) = parse_request(message) else {
            let error = RpcError::new(
                INVALID_REQUEST,
                "Invalid request: expected one JSON-RPC 2.0 request with a string or integer id",
            );
            return Some(failure(None, error));
        };
        Some(match self.dispatch(&request) {
            Ok(Reply::Result(result)) => {
                json!({"jsonrpc": "2.0", "id": request.id, "result": result})
            }
            Ok(Reply::Acknowledgement) => json!({
                "jsonrpc": "2.0",
                "method": "notifications/subscriptions/acknowledged",
                "params": {"_meta": {SUBSCRIPTION_ID: request.id}, "notifications": {}},
            }),
            Err(error) => failure(Some(&request.id), error),
        })
    }

    fn dispatch(&mut self, request: &Request) -> Outcome<Reply> {
        let Request { method, params, .. } = request;
        if !params.is_object() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "Invalid params: `params` must be an object",
            ));
        }
        let meta = &params["_meta"];
        if let Some(version) = meta.get(PROTOCOL_VERSION) {
            return self.modern(method, params, meta, version);
        }
        let result = match (method.as_str(), &self.legacy) {
            ("initialize", _) => self.initialize(params),
            ("ping", _) => json!({}),
            ("server/discover", _) | (_, None) => {
                return Err(RpcError::missing_meta(PROTOCOL_VERSION));
            }
            ("tools/list", _) => json!({"tools": tools(self.session.product, params)?}),
            ("tools/call", Some(legacy)) => {
                let client_name = legacy.client_name.clone();
                self.call_tool(params, client_name)?
            }
            _ => return Err(RpcError::unknown_method()),
        };
        Ok(Reply::Result(result))
    }

    /// A request that says everything about itself in `_meta`.
    fn modern(
        &mut self,
        method: &str,
        params: &Value,
        meta: &Value,
        version: &Value,
    ) -> Outcome<Reply> {
        let Some(version) = version.as_str() else {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("Invalid params: _meta field {PROTOCOL_VERSION} must be a string"),
            ));
        };
        if version != MODERN {
            return Err(RpcError {
                code: UNSUPPORTED_PROTOCOL_VERSION,
                message: "Unsupported protocol version".to_owned(),
                data: Some(json!({"supported": [MODERN], "requested": version})),
            });
        }
        if !meta.get(CLIENT_CAPABILITIES).is_some_and(Value::is_object) {
            return Err(RpcError::missing_meta(CLIENT_CAPABILITIES));
        }
        let mut result = match method {
            "server/discover" => json!({
                "supportedVersions": [MODERN],
                "capabilities": {"tools": {}},
                "instructions": self.session.product.instructions,
                "ttlMs": TTL_MS,
                "cacheScope": "public",
            }),
            "tools/list" => json!({
                "tools": tools(self.session.product, params)?,
                "ttlMs": TTL_MS,
                "cacheScope": "public",
            }),
            "tools/call" => self.call_tool(params, usable_name(&meta[CLIENT_INFO]))?,
            // The list of tools never changes, so the subscription stays silent.
            "subscriptions/listen" if params["notifications"].is_object() => {
                return Ok(Reply::Acknowledgement);
            }
            "subscriptions/listen" => {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    "Invalid params: `notifications` must be an object",
                ));
            }
            _ => return Err(RpcError::unknown_method()),
        };
        if let Some(result) = result.as_object_mut() {
            result.insert("resultType".to_owned(), "complete".into());
            result.insert(
                "_meta".to_owned(),
                json!({SERVER_INFO: server_info(self.session.product)}),
            );
        }
        Ok(Reply::Result(result))
    }

    fn initialize(&mut self, params: &Value) -> Value {
        self.legacy = Some(Legacy {
            client_name: usable_name(&params["clientInfo"]),
        });
        let version = LEGACY
            .into_iter()
            .find(|version| params["protocolVersion"] == *version)
            .unwrap_or(LATEST_LEGACY);
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {}},
            "serverInfo": server_info(self.session.product),
            "instructions": self.session.product.instructions,
        })
    }

    /// Runs an operation. Its errors are results, so that the model sees them and can react.
    fn call_tool(&mut self, params: &Value, client_name: Option<String>) -> Outcome {
        let invalid = |message: String| RpcError::new(INVALID_PARAMS, message);
        let name = params["name"]
            .as_str()
            .ok_or_else(|| invalid("Invalid params: `name` must be a string".to_owned()))?;
        if (self.session.product.registry)().get(name).is_none() {
            return Err(invalid("Unknown tool".to_owned()));
        }
        let arguments = match params.get("arguments") {
            None => json!({}),
            Some(arguments) if arguments.is_object() => arguments.clone(),
            Some(_) => {
                return Err(invalid(
                    "Invalid params: `arguments` must be an object".to_owned(),
                ));
            }
        };
        let meta = CallMeta {
            actor: self.actor.clone().or(client_name).unwrap_or_default(),
            idempotency_key: None,
        };
        let (text, is_error) = match self.session.call(name, arguments, &meta) {
            Ok(result) => (result.to_string(), false),
            Err(error) => (json!(error).to_string(), true),
        };
        Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
    }
}

/// What a request is answered with.
enum Reply {
    Result(Value),
    /// The notification that opens a subscription, which stays open without a result.
    Acknowledgement,
}

/// `None` when the message is not a JSON-RPC request.
fn parse_request(message: Value) -> Option<Request> {
    let Value::Object(mut message) = message else {
        return None;
    };
    if message.get("jsonrpc")? != "2.0" {
        return None;
    }
    let id = message.remove("id")?;
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return None;
    }
    let Value::String(method) = message.remove("method")? else {
        return None;
    };
    let params = message.remove("params");
    Some(Request {
        id,
        method,
        params: params.unwrap_or_else(|| Value::Object(Map::new())),
    })
}

fn server_info<E>(product: &Product<E>) -> Value {
    json!({"name": product.name, "version": product.version})
}

/// The name in a client's `clientInfo`, when it can be recorded as the actor.
fn usable_name(client_info: &Value) -> Option<String> {
    let name = client_info["name"].as_str()?;
    let is_usable = !name.trim().is_empty() && validate::line("actor", name).is_ok();
    is_usable.then(|| name.to_owned())
}

/// Every operation as a tool, on one page.
fn tools<E>(product: &Product<E>, params: &Value) -> Outcome<Vec<Value>> {
    if params.get("cursor").is_some() {
        return Err(RpcError::new(
            INVALID_PARAMS,
            "Invalid params: unknown cursor; all tools are on the first page",
        ));
    }
    Ok((product.registry)().iter().map(tool).collect())
}

fn tool<E>(operation: &Operation<E>) -> Value {
    let is_read_only = operation.kind == OpKind::Read && operation.paths != Paths::Writes;
    let takes_no_key = matches!(
        operation.kind,
        OpKind::Write {
            idempotency: Idempotency::Refused
        }
    );
    let only_adds = operation.name.ends_with("_create") || operation.name.ends_with("_add");
    json!({
        "name": operation.name,
        "description": operation.description,
        "inputSchema": operation.input_schema,
        "annotations": {
            "readOnlyHint": is_read_only,
            "destructiveHint": !(is_read_only || only_adds),
            "idempotentHint": !takes_no_key,
            "openWorldHint": operation.network,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(mut input: &[u8], limit: u64) -> Vec<Option<Vec<u8>>> {
        let mut lines = Vec::new();
        loop {
            match read_line(&mut input, limit).unwrap() {
                Line::Message(line) => lines.push(Some(line)),
                Line::TooLong => lines.push(None),
                Line::End => return lines,
            }
        }
    }

    #[test]
    fn a_line_over_the_limit_is_skipped() {
        let message = |text: &str| Some(text.as_bytes().to_vec());
        assert_eq!(
            lines(b"1234\n12345\n123456789\n\nab", 4),
            [message("1234\n"), None, None, message("\n"), message("ab")]
        );
        assert_eq!(lines(b"1234", 4), [message("1234")]);
        assert_eq!(lines(b"12345", 4), [None]);
    }
}

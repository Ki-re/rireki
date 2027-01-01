//! The command line, batch mode and MCP server over the operations of a product.

mod args;
mod batch;
mod input;
mod mcp;
mod output;
mod session;

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use serde_json::json;

use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::home::{Home, Place};
use crate::op::{CallMeta, Idempotency, OpKind, Registry};

use args::{Cli, Command, Global, OpArgs};
use output::{ascii_json, write_error, write_line};
use session::Session;

/// What the interfaces need to know about a product.
#[derive(Debug)]
pub struct Product<E: 'static> {
    /// The name of the command and of the MCP server.
    pub name: &'static str,
    /// Its version.
    pub version: &'static str,
    /// One sentence for `--help`.
    pub about: &'static str,
    /// Where the store is unless told otherwise.
    pub place: Place,
    /// The environment variable that says who makes the calls.
    pub actor_variable: &'static str,
    /// The MCP instructions. Clients may cut them, so the first paragraph says what matters most.
    pub instructions: &'static str,
    /// How an agent should use the product; the list of operations is added.
    pub guide: &'static str,
    /// Every operation. Opens nothing.
    pub registry: fn() -> &'static Registry<E>,
    /// Opens the store in a directory and creates it when there is none.
    pub open: fn(&Home) -> Result<Engine<E>>,
}

/// Runs the command line of the product with the arguments of this process.
pub fn main<E>(product: &'static Product<E>) -> ExitCode {
    match run(product) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // There is nowhere left to report a stderr that cannot be written.
            let _ = write_line(&mut io::stderr().lock(), &error);
            ExitCode::from(error.code().exit_code())
        }
    }
}

fn run<E>(product: &'static Product<E>) -> Result<()> {
    let command = args::command(product);
    let Some(Cli { global, command }) = args::parse(command, std::env::args_os())? else {
        return Ok(());
    };
    let done = match command {
        Command::Op(argv) => return call(product, global, argv),
        Command::Ops => print(&operation_list((product.registry)())),
        Command::Guide => print(&format!(
            "{}\n{}",
            product.guide,
            operation_list((product.registry)())
        )),
        Command::Schema { op, pretty } => {
            let operation = session::operation(product, &op)?;
            let schemas = json!({
                "input": operation.input_schema,
                "output": operation.output_schema,
            });
            print(&(ascii_json(&schemas, pretty)? + "\n"))
        }
        Command::Batch => {
            let actor = global.actor(product.actor_variable).unwrap_or_default();
            let session = Session::new(product, global.home);
            batch::run(io::stdin().lock(), io::stdout().lock(), session, &actor)
        }
        Command::Mcp => {
            let actor = global.actor(product.actor_variable);
            let session = Session::new(product, global.home);
            mcp::serve(io::stdin().lock(), io::stdout().lock(), session, actor)
        }
    };
    done.map_err(|error| Error::io(format!("cannot use stdin or stdout: {error}")))
}

/// Calls one operation. The input and `--raw` are checked before the operation runs, so that a
/// write does not commit with nowhere to put its result.
fn call<E>(product: &'static Product<E>, outer: Global, argv: Vec<OsString>) -> Result<()> {
    let mut argv = argv.into_iter();
    let name = argv.next().unwrap_or_default();
    let operation = session::operation(product, &name.to_string_lossy())?;
    let command = args::op_command(product, operation);
    let Some(args) = args::parse::<OpArgs>(command, argv)? else {
        return Ok(());
    };
    if let Some(field) = &args.raw {
        output::check_raw(&operation.output_schema, field)?;
    }
    let input = input::read(&args, product.name, operation)?;
    let global = args.global.or(outer);
    let meta = CallMeta {
        actor: global.actor(product.actor_variable).unwrap_or_default(),
        idempotency_key: args.idempotency_key,
    };
    let engine = (product.open)(&Home::resolve(global.home, product.place)?)?;
    let result = engine.call(operation.name, input, &meta)?;
    let text = match &args.raw {
        Some(field) => output::raw(&result, field)?,
        None => ascii_json(&result, args.pretty)? + "\n",
    };
    print(&text).map_err(|error| {
        let error = write_error(&error);
        if operation.kind == OpKind::Read {
            return error;
        }
        error.with_hint("The operation did take effect. Read the current state; do not repeat it.")
    })
}

fn print(text: &str) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(text.as_bytes())?;
    stdout.flush()
}

/// One line per operation: name, kind and the first sentence of its description.
fn operation_list<E>(registry: &Registry<E>) -> String {
    let mut text = String::from(
        "Operations\n\n\
         R reads, W writes, W! requires an idempotency key, W- takes none.\n\n",
    );
    let width = registry.iter().map(|op| op.name.len()).max().unwrap_or(0);
    for operation in registry.iter() {
        let kind = match operation.kind {
            OpKind::Read => "R",
            OpKind::Write { idempotency } => match idempotency {
                Idempotency::Optional => "W",
                Idempotency::Required => "W!",
                Idempotency::Refused => "W-",
            },
        };
        let (summary, _) = operation
            .description
            .split_once(". ")
            .unwrap_or((operation.description.trim_end_matches('.'), ""));
        text += &format!("{:width$}  {kind:2}  {summary}.\n", operation.name);
    }
    text
}

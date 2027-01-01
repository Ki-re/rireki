//! The flags of the command line. Operations have none of their own: they come from the registry.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};

use super::Product;
use crate::error::{Error, Result};
use crate::op::Operation;

/// Flags accepted before and after the command.
#[derive(Debug, Default, Args)]
pub struct Global {
    /// Directory of the store
    #[arg(long, value_name = "DIR", global = true)]
    pub home: Option<PathBuf>,
    /// Who makes the calls, for the records
    #[arg(long, value_name = "NAME", global = true)]
    actor: Option<String>,
}

impl Global {
    /// These flags, with those of `outer` where one is not given.
    pub fn or(self, outer: Self) -> Self {
        Self {
            home: self.home.or(outer.home),
            actor: self.actor.or(outer.actor),
        }
    }

    /// The flag, else the environment. An empty name counts as not given.
    pub fn actor(&self, variable: &str) -> Option<String> {
        let variable = || Some(std::env::var_os(variable)?.to_string_lossy().into());
        let given = |name: &String| !name.is_empty();
        self.actor
            .clone()
            .filter(given)
            .or_else(variable)
            .filter(given)
    }
}

/// The whole command line. Its name and texts come from the product.
#[derive(Debug, Parser)]
#[command(arg_required_else_help = false)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Command,
}

/// The built-in commands; any other word is an operation.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// List the operations
    Ops,
    /// Print the input and output JSON Schema of an operation
    Schema {
        /// The operation
        op: String,
        /// Indent the JSON
        #[arg(long)]
        pretty: bool,
    },
    /// Read calls as JSON Lines from stdin and write their results as JSON Lines
    Batch,
    /// Serve the operations as MCP tools on stdin and stdout
    Mcp,
    /// Print how an agent should use this program
    Guide,
    #[command(external_subcommand)]
    Op(Vec<OsString>),
}

/// The flags of one operation call.
#[derive(Debug, Parser)]
#[command(no_binary_name = true)]
pub struct OpArgs {
    #[command(flatten)]
    pub global: Global,
    /// Input fields; each wins over the same field of the JSON input
    #[arg(value_name = "KEY=VALUE")]
    pub fields: Vec<String>,
    /// The input as a JSON object; `-` reads it from stdin
    #[arg(long, value_name = "TEXT", conflicts_with = "json_file")]
    pub json: Option<String>,
    /// A file with the input as a JSON object
    #[arg(long, value_name = "FILE")]
    pub json_file: Option<PathBuf>,
    /// Identifies this request, so that a retry with the same key has no second effect
    #[arg(long, value_name = "KEY")]
    pub idempotency_key: Option<String>,
    /// Print this text field of the result instead of JSON
    #[arg(long, value_name = "FIELD")]
    pub raw: Option<String>,
    /// Indent the JSON
    #[arg(long)]
    pub pretty: bool,
}

/// The parser of the whole command line.
pub fn command<E>(product: &Product<E>) -> clap::Command {
    let name = product.name;
    with_defaults(Cli::command(), product)
        .name(name)
        .bin_name(name)
        .version(product.version)
        .about(product.about)
        .override_usage(format!(
            "{name} [OPTIONS] <OPERATION> [KEY=VALUE]...\n       {name} [OPTIONS] <COMMAND>"
        ))
        .after_help(format!(
            "`{name} ops` lists the operations, `{name} <operation> --help` shows how to call one."
        ))
}

/// The parser of a call of `operation`.
pub fn op_command<E>(product: &Product<E>, operation: &Operation<E>) -> clap::Command {
    let (program, name) = (product.name, operation.name);
    with_defaults(OpArgs::command(), product)
        .bin_name(format!("{program} {name}"))
        .about(operation.description)
        .after_help(format!(
            "`{program} schema {name}` prints the input fields."
        ))
}

fn with_defaults<E>(command: clap::Command, product: &Product<E>) -> clap::Command {
    let place = product.place;
    command
        .mut_arg("home", |home| {
            home.help(format!(
                "Directory of the store [default: {}, else ~/{}]",
                place.variable, place.directory
            ))
        })
        .mut_arg("actor", |actor| {
            actor.help(format!(
                "Who makes the calls, for the records [default: {}]",
                product.actor_variable
            ))
        })
}

/// Parses the arguments. `None` means that help or the version was asked for and printed.
pub fn parse<T: FromArgMatches>(
    mut command: clap::Command,
    argv: impl IntoIterator<Item = OsString>,
) -> Result<Option<T>> {
    let parsed = command
        .try_get_matches_from_mut(argv)
        .and_then(|matches| T::from_arg_matches(&matches));
    let error = match parsed {
        Ok(args) => return Ok(Some(args)),
        Err(error) => error,
    };
    if matches!(
        error.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    ) {
        return error
            .print()
            .map(|()| None)
            .map_err(|error| Error::io(format!("cannot write to stdout: {error}")));
    }
    // Clap repeats what was typed, which may be text from elsewhere; its kind says enough.
    let message = error
        .kind()
        .as_str()
        .unwrap_or("the arguments are not valid");
    let program = command.get_bin_name().unwrap_or_default();
    Err(
        Error::invalid_input("arguments", message).with_hint(format!(
            "Run `{program} --help` for the accepted arguments."
        )),
    )
}

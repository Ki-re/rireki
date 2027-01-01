//! Support for tests: temporary directories and the check of output types.

use std::path::Path;

use schemars::JsonSchema;
use schemars::generate::Contract;
use serde_json::Value;
use tempfile::TempDir;

use crate::home::{Home, Place};
use crate::op::schema_of;

pub mod process;

/// A directory for a store, removed on drop.
#[derive(Debug)]
pub struct TestHome {
    home: Home,
    _dir: TempDir,
}

impl TestHome {
    /// An empty directory.
    #[allow(
        clippy::new_without_default,
        reason = "creating a directory is no default"
    )]
    pub fn new() -> Self {
        let dir = TempDir::new().expect("a temporary directory");
        let unused = Place {
            variable: "DODAI_UNUSED",
            directory: "unused",
        };
        let home = Home::resolve(Some(dir.path().to_owned()), unused).expect("a home");
        Self { home, _dir: dir }
    }

    /// The directory as a home.
    pub fn home(&self) -> &Home {
        &self.home
    }

    /// The directory.
    pub fn path(&self) -> &Path {
        self.home.root()
    }
}

/// The fields of an output type that may be left out when it is written but not when a remembered
/// response is read back.
pub fn unreadable<T: JsonSchema>() -> Vec<String> {
    let mut problems = Vec::new();
    compare(
        &schema_of::<T>(Contract::Deserialize),
        &schema_of::<T>(Contract::Serialize),
        "",
        &mut problems,
    );
    problems
}

/// Everything `read` requires, `written` must require at the same place.
fn compare(read: &Value, written: &Value, at: &str, problems: &mut Vec<String>) {
    match read {
        Value::Object(fields) => {
            for (name, value) in fields {
                let at = format!("{at}/{name}");
                match value.as_array().filter(|_| name == "required") {
                    Some(required) => {
                        let always = written.get(name).and_then(Value::as_array);
                        for field in required {
                            if !always.is_some_and(|always| always.contains(field)) {
                                problems.push(format!("{at}: {field}"));
                            }
                        }
                    }
                    None => compare(
                        value,
                        written.get(name).unwrap_or(&Value::Null),
                        &at,
                        problems,
                    ),
                }
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let written = written.get(index).unwrap_or(&Value::Null);
                compare(item, written, &format!("{at}/{index}"), problems);
            }
        }
        _ => {}
    }
}

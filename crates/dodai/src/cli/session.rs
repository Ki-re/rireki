//! Looking up operations, and a store that opens on the first call.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::Value;

use super::Product;
use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::home::Home;
use crate::op::{CallMeta, Operation};

/// How many operations a hint names.
const MAX_SUGGESTIONS: usize = 3;
/// The share of letter pairs two names have in common before one is suggested for the other.
const MIN_SIMILARITY: f64 = 0.5;

/// The operation with this name; the error names the closest ones.
pub fn operation<E>(product: &Product<E>, name: &str) -> Result<&'static Operation<E>> {
    let registry = (product.registry)();
    let program = product.name;
    registry.get(name).ok_or_else(|| {
        let closest = closest(name, registry.iter().map(|operation| operation.name));
        let hint = if closest.is_empty() {
            format!("Run `{program} ops` to list the operations.")
        } else {
            format!(
                "Did you mean `{}`? Run `{program} ops` to list the operations.",
                closest.join("` or `")
            )
        };
        Error::unknown_op().with_hint(hint)
    })
}

/// The most similar names, best first. Comparing letter pairs also finds a name whose words were swapped.
fn closest<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let pairs =
        |text: &str| -> BTreeSet<(char, char)> { text.chars().zip(text.chars().skip(1)).collect() };
    let wanted = pairs(name);
    let mut scored: Vec<(f64, &str)> = known
        .map(|known| {
            let pairs = pairs(known);
            let shared = pairs.intersection(&wanted).count();
            let similarity = 2.0 * shared as f64 / (pairs.len() + wanted.len()).max(1) as f64;
            (similarity, known)
        })
        .filter(|(similarity, _)| *similarity >= MIN_SIMILARITY)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.truncate(MAX_SUGGESTIONS);
    scored.into_iter().map(|(_, name)| name).collect()
}

/// A store that is opened, and created, by the first call of a known operation.
#[derive(Debug)]
pub struct Session<E: 'static> {
    pub product: &'static Product<E>,
    home: Option<PathBuf>,
    open: Option<Engine<E>>,
}

impl<E> Session<E> {
    /// A session on this directory, else on the default one.
    pub fn new(product: &'static Product<E>, home: Option<PathBuf>) -> Self {
        Self {
            product,
            home,
            open: None,
        }
    }

    /// Calls an operation. A store that failed to open is tried again by the next call.
    pub fn call(&mut self, name: &str, input: Value, meta: &CallMeta) -> Result<Value> {
        let operation = operation(self.product, name)?;
        let engine = match &self.open {
            Some(engine) => engine,
            None => {
                let home = Home::resolve(self.home.clone(), self.product.place)?;
                self.open.insert((self.product.open)(&home)?)
            }
        };
        engine.call(operation.name, input, meta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 5] = [
        "part_get",
        "part_create",
        "stock_add",
        "stock_remove",
        "project_create",
    ];

    #[test]
    fn suggests_the_closest_names_first() {
        for (typed, best) in [
            ("part_craete", "part_create"),
            ("create_part", "part_create"),
            ("stock-add", "stock_add"),
            ("partget", "part_get"),
        ] {
            assert_eq!(
                closest(typed, NAMES.into_iter()).first(),
                Some(&best),
                "{typed}"
            );
        }
    }

    #[test]
    fn suggests_nothing_for_an_unrelated_name() {
        for typed in ["", "x", "bom", "zzzzzz"] {
            assert!(closest(typed, NAMES.into_iter()).is_empty(), "{typed}");
        }
    }
}

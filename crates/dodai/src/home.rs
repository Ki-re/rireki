//! Where a store lives on disk.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Where a product keeps its store unless told otherwise.
#[derive(Debug, Clone, Copy)]
pub struct Place {
    /// The environment variable with the directory, such as `EXAMPLE_HOME`.
    pub variable: &'static str,
    /// The directory in the user's home, such as `.example`.
    pub directory: &'static str,
}

/// The directory of a store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    root: PathBuf,
}

impl Home {
    /// The given directory, else the one of the environment variable, else the one in the user's
    /// home, as an absolute path. Creates nothing.
    pub fn resolve(explicit: Option<PathBuf>, place: Place) -> Result<Self> {
        let root = choose(
            explicit,
            std::env::var_os(place.variable),
            std::env::home_dir(),
            place,
        )?;
        match std::path::absolute(&root) {
            Ok(root) => Ok(Self { root }),
            Err(error) => Err(Error::io(format!(
                "cannot resolve `{}`: {error}",
                root.display()
            ))),
        }
    }

    /// The directory itself.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Creates the directory unless it exists. On Unix a new one is closed to other users, which
    /// protects everything in it.
    pub fn create(&self) -> Result<()> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&self.root)
            .map_err(|error| Error::io(format!("cannot create `{}`: {error}", self.root.display())))
    }
}

fn choose(
    explicit: Option<PathBuf>,
    variable: Option<OsString>,
    user_home: Option<PathBuf>,
    place: Place,
) -> Result<PathBuf> {
    let not_empty = |path: &PathBuf| !path.as_os_str().is_empty();
    explicit
        .or_else(|| variable.map(PathBuf::from).filter(not_empty))
        .or_else(|| {
            user_home
                .filter(not_empty)
                .map(|home| home.join(place.directory))
        })
        .filter(not_empty)
        .ok_or_else(|| {
            Error::invalid_input("home", "there is no directory to keep the store in").with_hint(
                format!("Set {} to the directory of the store.", place.variable),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    const PLACE: Place = Place {
        variable: "DODAI_TEST_HOME",
        directory: ".toy",
    };

    fn choose(
        explicit: Option<&str>,
        variable: Option<&str>,
        home: Option<&str>,
    ) -> Result<PathBuf> {
        super::choose(
            explicit.map(PathBuf::from),
            variable.map(OsString::from),
            home.map(PathBuf::from),
            PLACE,
        )
    }

    #[test]
    fn explicit_then_variable_then_user_home() {
        for (explicit, variable, expected) in [
            (Some("a"), Some("b"), PathBuf::from("a")),
            (None, Some("b"), PathBuf::from("b")),
            (None, Some(""), Path::new("c").join(".toy")),
            (None, None, Path::new("c").join(".toy")),
        ] {
            assert_eq!(choose(explicit, variable, Some("c")).unwrap(), expected);
        }
    }

    #[test]
    fn no_directory_is_an_error() {
        for result in [
            choose(None, None, None),
            choose(None, None, Some("")),
            choose(Some(""), None, Some("c")),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error.code(), ErrorCode::INVALID_INPUT);
            assert_eq!(error.details()["field"], "home");
            assert!(error.hint().unwrap().contains("DODAI_TEST_HOME"));
        }
    }

    #[test]
    fn resolve_makes_the_explicit_path_absolute() {
        let home = Home::resolve(Some(PathBuf::from("a")), PLACE).unwrap();
        assert_eq!(home.root(), std::path::absolute("a").unwrap());
    }
}

//! Alembic loads its migration scripts by path from the `versions` directory of its script directory,
//! or from a subdirectory of it with `recursive_version_locations` or `version_locations`, and reads
//! their module-level revision identifiers and calls their `upgrade` and `downgrade` functions. Its
//! multidb template calls `upgrade_<name>` and `downgrade_<name>` for each database by a name it builds.
//!
//! A script directory is one with `env.py` and `script.py.mako`, as `alembic init` makes it: Alembic
//! runs the first and needs the second to write a migration. `script_location` of `alembic.ini` is not
//! read, as it is a path from the directory that Alembic is run from, or a package resource.

use std::path::Path;

use rustc_hash::FxHashSet;

use crate::definitions::{Definition, Kind};

use super::{Context, Rules, Settings, file_name, is_top_level};

/// The directory of a script directory that holds the migration scripts.
const VERSIONS: &str = "versions";
/// The file of a script directory that Alembic runs.
const ENVIRONMENT: &str = "env.py";
/// The files that make a directory a script directory of Alembic.
const SCRIPT_DIRECTORY_FILES: [&str; 2] = ["env.py", "script.py.mako"];
/// The module-level variables of a migration script that Alembic reads.
const MIGRATION_VARIABLES: [&str; 4] = ["revision", "down_revision", "branch_labels", "depends_on"];
/// The functions of a migration script that Alembic calls, also with `_<name>` after them in the
/// multidb template.
const MIGRATION_FUNCTIONS: [&str; 2] = ["upgrade", "downgrade"];

/// The rules of Alembic.
pub(super) struct Alembic {
    /// The migration scripts, by their indices.
    migrations: FxHashSet<usize>,
}

impl Rules for Alembic {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self {
            migrations: FxHashSet::default(),
        }
    }

    fn file(&mut self, context: &Context, module: usize) {
        if is_migration(context.path(module)) {
            self.migrations.insert(module);
        }
    }

    /// Alembic runs the `env.py` of a script directory, and loads its migration scripts by path.
    fn runs(&self, context: &Context, module: usize) -> bool {
        self.migrations.contains(&module) || is_environment(context.path(module))
    }

    /// Check whether Alembic reads or calls a definition of a migration script by itself.
    fn uses(&self, _context: &Context, definition: &Definition, module: usize) -> bool {
        let name = definition.name.as_str();
        self.migrations.contains(&module)
            && is_top_level(definition)
            && match definition.kind {
                Kind::Variable => MIGRATION_VARIABLES.contains(&name),
                Kind::Function => MIGRATION_FUNCTIONS.iter().any(|function| {
                    name.strip_prefix(function)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
                }),
                _ => false,
            }
    }
}

/// Check whether a file is a migration script: in a `versions` directory of a script directory, or in
/// a subdirectory of it.
pub(crate) fn is_migration(path: &Path) -> bool {
    path.ancestors().skip(1).any(|directory| {
        file_name(directory) == VERSIONS && directory.parent().is_some_and(is_script_directory)
    })
}

pub(crate) fn is_environment(path: &Path) -> bool {
    file_name(path) == ENVIRONMENT && path.parent().is_some_and(is_script_directory)
}

/// Check whether a directory is a script directory of Alembic.
fn is_script_directory(directory: &Path) -> bool {
    SCRIPT_DIRECTORY_FILES
        .iter()
        .all(|file| directory.join(file).is_file())
}

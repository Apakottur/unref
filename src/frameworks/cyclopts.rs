//! Cyclopts runs the functions that the `command` and `default` decorators of an application, an
//! `App`, register, and those of its meta application, `app.meta`.

use crate::definitions::Definition;

use super::registries::Registry;
use super::{Call, Context, Rules, Settings};

/// The class of Cyclopts's applications, as `cyclopts` gives it out, and where it is defined.
const CYCLOPTS_APPS: [&str; 2] = ["cyclopts.App", "cyclopts.core.App"];
/// The methods of an application, and of its meta application, that register the function they
/// decorate.
const CYCLOPTS_DECORATORS: [&str; 4] = ["command", "default", "meta.command", "meta.default"];

/// The rules of Cyclopts.
pub(super) struct Cyclopts {
    /// The applications.
    apps: Registry,
}

impl Rules for Cyclopts {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self {
            apps: Registry::new(&CYCLOPTS_APPS, &[]),
        }
    }

    fn variable_call(
        &mut self,
        context: &Context,
        module: usize,
        variable: &Definition,
        call: &Call,
    ) {
        self.apps.variable_call(context, module, variable, call);
    }

    /// Check whether Cyclopts runs a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        self.apps
            .registers(context, definition, module, &[&CYCLOPTS_DECORATORS])
    }
}

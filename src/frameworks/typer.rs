//! Typer runs the functions that the `command` and `callback` decorators of an application, a
//! `Typer`, register.

use crate::definitions::Definition;

use super::registries::Registry;
use super::{Call, Context, Rules, Settings};

/// The class of Typer's applications, as `typer` gives it out, and where it is defined.
const TYPER_APPS: [&str; 2] = ["typer.Typer", "typer.main.Typer"];
/// The methods of an application that register the function they decorate.
const TYPER_DECORATORS: [&str; 2] = ["command", "callback"];

/// The rules of Typer.
pub(super) struct Typer {
    /// The applications.
    apps: Registry,
}

impl Rules for Typer {
    fn new(context: &Context, _settings: &Settings) -> Self {
        Self {
            apps: Registry::new(context, &TYPER_APPS, &[]),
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

    /// Check whether Typer runs a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        self.apps
            .registers(context, definition, module, &[&TYPER_DECORATORS])
    }
}

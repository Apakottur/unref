//! Celery's workers run the tasks that `shared_task` registers, and those that the `task` decorator
//! of an application, a `Celery` or `current_app`, registers. A task runs by its name, such as from
//! the schedule of Celery beat, so it needs no reference. Celery calls the `run` method and the
//! handlers, such as `on_failure`, of the subclasses of `Task`, and the receivers that the `connect`
//! decorator of its signals, such as `task_prerun`, connects.

use crate::definitions::{Definition, Kind};

use super::registries::Registry;
use super::{Call, Context, Rules, Settings};

/// The class of Celery's applications, as `celery` gives it out, and where it is defined.
const CELERY_APPS: [&str; 3] = [
    "celery.Celery",
    "celery.app.Celery",
    "celery.app.base.Celery",
];
/// `current_app`, which stands for the application, as `celery` gives it out, and where it is defined.
const CELERY_CURRENT_APP: [&str; 3] = [
    "celery.current_app",
    "celery.app.current_app",
    "celery._state.current_app",
];
/// The decorator of an application that registers a task.
const CELERY_TASK_DECORATORS: [&str; 1] = ["task"];
/// The decorator that registers a task with every application, as `celery` gives it out, and where it
/// is defined.
const CELERY_SHARED_TASKS: [&str; 2] = ["celery.shared_task", "celery.app.shared_task"];
/// The class of Celery's tasks, as `celery` gives it out, and where it is defined.
const CELERY_TASKS: [&str; 3] = ["celery.Task", "celery.app.Task", "celery.app.task.Task"];
/// The methods of a task that Celery calls.
const CELERY_TASK_METHODS: [&str; 6] = [
    "run",
    "before_start",
    "on_success",
    "on_failure",
    "on_retry",
    "after_return",
];

/// The module of Celery's signals, each of whose `connect` method connects the function it decorates
/// as a receiver.
const CELERY_SIGNALS: &str = "celery.signals";

/// The rules of Celery.
pub(super) struct Celery {
    /// The applications.
    apps: Registry,
}

impl Rules for Celery {
    fn new(context: &Context, _settings: &Settings) -> Self {
        Self {
            apps: Registry::new(context, &CELERY_APPS, &CELERY_CURRENT_APP),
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

    /// Check whether Celery runs or calls a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        if definition.kind == Kind::Method
            && let Some(class) = context.class_name(definition, module)
            && CELERY_TASK_METHODS.contains(&definition.name.as_str())
            && context.inherits(module, class, &CELERY_TASKS)
        {
            return true;
        }
        (definition.kind.is_function()
            && context.is_decorated(definition, module, &CELERY_SHARED_TASKS))
            || self
                .apps
                .registers(context, definition, module, &[&CELERY_TASK_DECORATORS])
            || (definition.kind.is_function()
                && definition
                    .decorators
                    .iter()
                    .any(|decorator| connects_signal(context, module, decorator)))
    }
}

/// Check whether a decorator is the `connect` method of a signal of Celery, such as
/// `task_prerun.connect`.
fn connects_signal(context: &Context, module: usize, decorator: &str) -> bool {
    context
        .hierarchy
        .resolve(module, decorator)
        .iter()
        .any(|name| {
            name.strip_prefix(CELERY_SIGNALS)
                .and_then(|rest| rest.strip_prefix('.')?.strip_suffix(".connect"))
                .is_some_and(|signal| !signal.contains('.'))
        })
}

//! Celery's workers run the tasks that `shared_task` registers, and those that the `task` decorator
//! of an application, a `Celery` or `current_app`, registers. A task runs by its name, such as from
//! the schedule of Celery beat, so it needs no reference. Celery calls the `run` method and the
//! handlers, such as `on_failure`, of the subclasses of `Task`, and the receivers that the `connect`
//! decorator of its signals, such as `task_prerun`, connects.

use crate::definitions::Definition;

use super::decorators::Decorators;
use super::members::{Dotted, Members, Names};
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
/// The method of an application that imports the modules of tasks, and the name of such a module.
const CELERY_AUTODISCOVER: &str = "autodiscover_tasks";
const CELERY_TASKS_MODULE: &str = "tasks";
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
/// The members of Celery's tasks that it calls.
const CELERY_MEMBERS: &[Members] = &[Members::methods(
    Names::Are(&CELERY_TASK_METHODS),
    &[Dotted::Is(&CELERY_TASKS)],
)];

/// The decorators that register a function: `shared_task`, and the `connect` method of each signal
/// of `celery.signals`, which connects the function as a receiver.
const CELERY_DECORATORS: &[Decorators] = &[
    Decorators::functions(Dotted::Is(&CELERY_SHARED_TASKS)),
    Decorators::functions(Dotted::Ends("celery.signals", &[".connect"])),
];

/// The rules of Celery.
pub(super) struct Celery {
    /// The applications.
    apps: Registry,
    /// Whether the project calls `autodiscover_tasks`.
    autodiscovers: bool,
}

impl Rules for Celery {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self {
            apps: Registry::new(&CELERY_APPS, &CELERY_CURRENT_APP),
            autodiscovers: false,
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

    /// `autodiscover_tasks` imports the `tasks` module of each package that it is given, which are
    /// the applications of Django by default.
    fn runs(&self, context: &Context, module: usize) -> bool {
        let name = &context.module_names[module].name;
        self.autodiscovers && name.rsplit('.').next() == Some(CELERY_TASKS_MODULE)
    }

    fn file(&mut self, context: &Context, module: usize) {
        let references = context.files[module].references;
        let reads = references.reads.iter().map(|read| &read.attributes);
        let imported = references
            .imported_reads
            .iter()
            .map(|read| &read.attributes);
        self.autodiscovers |= reads
            .chain(imported)
            .any(|attributes| attributes.iter().any(|name| name == CELERY_AUTODISCOVER))
            || references
                .attributes
                .iter()
                .any(|(_, name)| name == CELERY_AUTODISCOVER);
    }

    fn members(&self) -> &'static [Members] {
        CELERY_MEMBERS
    }

    fn decorators(&self) -> &'static [Decorators] {
        CELERY_DECORATORS
    }

    /// Check whether Celery runs a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        self.apps
            .registers(context, definition, module, &[&CELERY_TASK_DECORATORS])
    }
}

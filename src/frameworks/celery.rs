//! Celery's workers run the tasks that `shared_task` registers, and those that the `task` decorator
//! of an application registers: of a variable that is set to `Celery()`, or to an instance of a
//! subclass of it, at the top level of a module, or in the function that the decorated function is
//! defined in, of a parameter of that function that is annotated as one, and of `current_app`. A
//! task runs by its name, such as from the schedule of Celery beat, so it needs no reference.
//! Celery calls the `run` method and the handlers, such as `on_failure`, of the subclasses of
//! `Task`, and the receivers that the `connect` decorator of its signals, such as `task_prerun`,
//! connects.

use crate::definitions::{Definition, Kind};

use super::{Call, Context, Instances, Rules, Settings, has_any};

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

/// The signals of Celery, with the method that connects the function it decorates as a receiver.
const CELERY_SIGNALS: [&str; 34] = [
    "celery.signals.before_task_publish",
    "celery.signals.after_task_publish",
    "celery.signals.task_received",
    "celery.signals.task_prerun",
    "celery.signals.task_postrun",
    "celery.signals.task_success",
    "celery.signals.task_retry",
    "celery.signals.task_failure",
    "celery.signals.task_internal_error",
    "celery.signals.task_revoked",
    "celery.signals.task_rejected",
    "celery.signals.task_unknown",
    "celery.signals.task_sent",
    "celery.signals.celeryd_init",
    "celery.signals.celeryd_after_setup",
    "celery.signals.import_modules",
    "celery.signals.worker_init",
    "celery.signals.worker_before_create_process",
    "celery.signals.worker_process_init",
    "celery.signals.worker_process_shutdown",
    "celery.signals.worker_ready",
    "celery.signals.worker_shutdown",
    "celery.signals.worker_shutting_down",
    "celery.signals.heartbeat_sent",
    "celery.signals.setup_logging",
    "celery.signals.after_setup_logger",
    "celery.signals.after_setup_task_logger",
    "celery.signals.beat_init",
    "celery.signals.beat_embedded_init",
    "celery.signals.eventlet_pool_started",
    "celery.signals.eventlet_pool_preshutdown",
    "celery.signals.eventlet_pool_postshutdown",
    "celery.signals.eventlet_pool_apply",
    "celery.signals.user_preload_options",
];
const CELERY_SIGNAL_DECORATORS: [&str; 1] = ["connect"];

/// The rules of Celery.
pub(super) struct Celery {
    /// The applications.
    apps: Instances,
    /// The signals.
    signals: Instances,
}

impl Rules for Celery {
    fn new(context: &Context, _settings: &Settings) -> Self {
        let mut locals = context.local_instances(&CELERY_APPS);
        locals.extend(context.annotated_parameters(&CELERY_APPS));
        Self {
            apps: Instances {
                variables: CELERY_CURRENT_APP.map(String::from).into_iter().collect(),
                locals,
            },
            signals: Instances {
                variables: CELERY_SIGNALS.map(String::from).into_iter().collect(),
                ..Instances::default()
            },
        }
    }

    fn variable_call(
        &mut self,
        context: &Context,
        module: usize,
        variable: &Definition,
        call: &Call,
    ) {
        if has_any(call.resolved(context, module), &CELERY_APPS) {
            let app = context.dotted_name(module, &variable.qualified_name);
            self.apps.variables.insert(app);
        }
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
            || context.registers(definition, module, &self.apps, &[&CELERY_TASK_DECORATORS])
            || context.registers(
                definition,
                module,
                &self.signals,
                &[&CELERY_SIGNAL_DECORATORS],
            )
    }
}

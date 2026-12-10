//! Locust imports a locustfile and runs each subclass of `User` in it, such as an `HttpUser`. A user
//! or a `TaskSet` runs the methods that `task` decorates, calls its `on_start` and `on_stop` methods,
//! and reads its options, such as `tasks` and `wait_time`. Locust calls the listeners that the
//! `add_listener` decorator of its events, such as `events.test_start`, adds.

use crate::definitions::{Definition, Kind};

use super::decorators::Decorators;
use super::members::{Dotted, Members, Names};
use super::{Context, Rules, Settings};

/// The package of Locust, and the ends of the names of its users, such as `HttpUser`, and of its task
/// sets, such as `SequentialTaskSet`.
const LOCUST: &str = "locust";
const LOCUST_USERS: [&str; 1] = ["User"];
const LOCUST_CLASSES: [&str; 2] = ["User", "TaskSet"];
/// The methods of a user or a task set that Locust calls, and its options that it reads.
const LOCUST_METHODS: [&str; 3] = ["on_start", "on_stop", "wait_time"];
const LOCUST_ATTRIBUTES: [&str; 17] = [
    "tasks",
    "wait_time",
    "weight",
    "fixed_count",
    "host",
    "abstract",
    "pool_manager",
    "network_timeout",
    "connection_timeout",
    "max_redirects",
    "max_retries",
    "insecure",
    "default_headers",
    "concurrency",
    "client_pool",
    "proxy_host",
    "proxy_port",
];
/// The members of Locust's users and task sets that it calls or reads.
const LOCUST_MEMBERS: &[Members] = &[
    Members::methods(
        Names::Are(&LOCUST_METHODS),
        &[Dotted::Ends(LOCUST, &LOCUST_CLASSES)],
    ),
    Members::attributes(
        Names::Are(&LOCUST_ATTRIBUTES),
        &[Dotted::Ends(LOCUST, &LOCUST_CLASSES)],
    ),
];

/// `task`, as `locust` gives it out, and where it is defined.
const LOCUST_TASKS: [&str; 3] = ["locust.task", "locust.user.task", "locust.user.task.task"];
/// The decorators that register a function: `task`, and the `add_listener` method of each event of
/// `locust.events`.
const LOCUST_DECORATORS: &[Decorators] = &[
    Decorators::methods(Dotted::Is(&LOCUST_TASKS)),
    Decorators::functions(Dotted::Ends("locust.events", &[".add_listener"])),
];

/// The rules of Locust.
pub(super) struct Locust;

impl Rules for Locust {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self
    }

    fn members(&self) -> &'static [Members] {
        LOCUST_MEMBERS
    }

    fn decorators(&self) -> &'static [Decorators] {
        LOCUST_DECORATORS
    }

    /// Check whether Locust runs a definition by itself: a user.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        definition.kind == Kind::Class
            && definition.owner.is_none()
            && context.inherits_end(module, &definition.name, LOCUST, &LOCUST_USERS)
    }
}

//! FastAPI calls the functions that the decorators of an application or a router register, such as
//! `app.get` or `router.websocket`: of a variable that is set to `FastAPI()` or `APIRouter()`, or
//! to an instance of a subclass of them, at the top level of a module, or in the function that the
//! decorated function is defined in, of a parameter of that function that is annotated as one, or
//! that pytest passes a fixture to that returns or yields one, of a variable that is set to what a
//! factory makes, a function at the top level that returns one, and of `self` in a method of a
//! subclass of them. A class with a method that it registers is used, as the decorator registers the
//! method when the class is defined.

use rustc_hash::FxHashSet;

use crate::definitions::{Definition, Kind};
use crate::references::Index;

use super::pytest::fixture_parameters;
use super::{Call, Context, HTTP_METHODS, Instances, Rules, Settings, has_any};

/// The classes of FastAPI's applications and routers, as `fastapi` gives them out, and where they are
/// defined.
const FASTAPI_ROUTERS: [&str; 4] = [
    "fastapi.FastAPI",
    "fastapi.applications.FastAPI",
    "fastapi.APIRouter",
    "fastapi.routing.APIRouter",
];
/// The methods of an application or a router that register the function they decorate, besides
/// those named after HTTP methods. `route` and `websocket_route` are Starlette's.
const FASTAPI_DECORATORS: [&str; 7] = [
    "api_route",
    "websocket",
    "on_event",
    "middleware",
    "exception_handler",
    "route",
    "websocket_route",
];
/// The methods of the webhooks of an application, as `app.webhooks.post`, which register the
/// function they decorate as the documentation of a webhook.
const FASTAPI_WEBHOOKS: [&str; 8] = [
    "webhooks.get",
    "webhooks.put",
    "webhooks.post",
    "webhooks.delete",
    "webhooks.options",
    "webhooks.head",
    "webhooks.patch",
    "webhooks.trace",
];

/// The rules of FastAPI.
pub(super) struct Fastapi {
    /// The applications and routers.
    routers: Instances,
    /// The factories of applications and routers, by their dotted names.
    factories: FxHashSet<String>,
    /// The classes with a method that a decorator of an application or a router registers, by their
    /// dotted names.
    route_classes: FxHashSet<String>,
}

impl Rules for Fastapi {
    fn new(context: &Context, _settings: &Settings) -> Self {
        let factories = context.factories(&FASTAPI_ROUTERS, None);
        let makes = |module, call: &str| {
            context.resolves_to(module, call, &FASTAPI_ROUTERS)
                || context.calls_any(module, call, &factories)
        };
        let mut locals = context.local_calls(makes);
        locals.extend(context.annotated_parameters(&FASTAPI_ROUTERS));
        locals.extend(fixture_parameters(context, makes));
        locals.extend(router_selves(context));
        Self {
            routers: Instances {
                locals,
                ..Instances::default()
            },
            factories,
            route_classes: FxHashSet::default(),
        }
    }

    fn variable_call(
        &mut self,
        context: &Context,
        module: usize,
        variable: &Definition,
        call: &Call,
    ) {
        if has_any(call.resolved(context, module), &FASTAPI_ROUTERS)
            || context.calls_any(module, call.written, &self.factories)
        {
            let router = context.dotted_name(module, &variable.qualified_name);
            self.routers.variables.insert(router);
        }
    }

    fn finish(&mut self, context: &Context) {
        for (module, file) in context.files.iter().enumerate() {
            for definition in file.definitions {
                if definition.kind == Kind::Method
                    && self.registers(context, definition, module)
                    && let Some(class) = context.class_name(definition, module)
                {
                    self.route_classes
                        .insert(context.dotted_name(module, class));
                }
            }
        }
    }

    /// Check whether FastAPI calls a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        if definition.kind == Kind::Class {
            return self
                .route_classes
                .contains(&context.dotted_name(module, &definition.qualified_name));
        }
        self.registers(context, definition, module)
    }
}

impl Fastapi {
    /// Check whether a decorator of an application or a router registers a definition of a module.
    fn registers(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        context.registers(
            definition,
            module,
            &self.routers,
            &[&HTTP_METHODS, &FASTAPI_DECORATORS, &FASTAPI_WEBHOOKS],
        )
    }
}

/// Find the `self` parameters of the methods of the subclasses of FastAPI's applications and routers.
fn router_selves(context: &Context) -> FxHashSet<(usize, Index, String)> {
    let mut selves = FxHashSet::default();
    for (module, file) in context.files.iter().enumerate() {
        for (index, definition) in file.definitions.iter().enumerate() {
            let index = Index::new(index);
            let receiver = (index, "self".to_string());
            if definition.kind == Kind::Method
                && file.hints.parameters.contains(&receiver)
                && context
                    .class_name(definition, module)
                    .is_some_and(|class| context.inherits(module, class, &FASTAPI_ROUTERS))
            {
                selves.insert((module, receiver.0, receiver.1));
            }
        }
    }
    selves
}

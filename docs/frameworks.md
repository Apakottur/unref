# Frameworks

Definitions discovered by a framework count as used, such as pytest tests or Django settings.
All framework integrations are enabled by default. Disable individual integrations in the
[configuration](configuration.md#frameworks):

```toml
[tool.unref.frameworks]
unittest = false
```

## `alembic`

- Revision identifiers and the `upgrade` and `downgrade` functions of migration scripts.

## `celery`

- Tasks, handlers of `Task` subclasses, and signal receivers.

## `click`

Covers click, rich-click and asyncclick.

- Commands, groups and result callbacks registered on a group.

## `cyclopts`

- Commands and defaults of an `App()`, and of its `app.meta`.

## `dataclasses`

- Fields of dataclasses, attrs classes and `NamedTuple`s.
- Fields of classes that `typing.dataclass_transform` applies to.

## `django`

- Settings, and the classes and functions they name, such as `MIDDLEWARE`.
- URL configurations, app configs and migrations.
- Fields and `Meta` of models, forms and django-filter filter sets.
- Handlers of class-based views, management commands and template tags.
- Signal receivers, custom lookups, admin options and classes that `admin.register` decorates.

Settings modules are discovered automatically. To specify them explicitly:

```toml
[tool.unref.frameworks.django]
settings = ["config/settings/production.py"]
```

## `factory-boy`

- Declarations of a factory, and its `Meta` and `Params` classes.
- Methods with decorators such as `post_generation` and `lazy_attribute`, and hooks such as `_create`.

## `fastapi`

- Route and event handlers of an application or router.

## `flask`

- Routes, error and request handlers, and CLI commands of an application or blueprint.
- App factories such as `create_app`, and `app` variables.
- Handlers of class-based views.
- Settings that `config.from_object` reads.
- Signal receivers.

## `flask-restful`

Covers Flask-RESTful and Flask-RESTX.

- Handlers of `Resource` subclasses.
- Resources, representations and error handlers registered on an `Api` or `Namespace`.

## `flask-sqlalchemy`

- Mapped columns and relationships of `db.Model` subclasses and their mixins, including SQLAlchemy
  names exposed through `db`, such as `db.Column`.
- `query_class` of models.
- Functions with SQLAlchemy decorators exposed through `db`, such as `db.validates`.

## `locust`

- Subclasses of `User`, such as `HttpUser`.
- `@task` methods, `on_start`, `on_stop` and options such as `tasks` and `wait_time` of users and task
  sets.
- Event listeners added with `add_listener`.

## `marshmallow`

- Fields of schemas and of the classes they inherit from, such as mixins, and options in `Meta`.
- Hooks such as `pre_load` and `validates`, and the methods that a `fields.Method` names.
- Members of schemas and field classes that Marshmallow calls, such as `handle_error` and `_serialize`.

## `pydantic`

- Fields and `model_config` of models.
- Validators, serializers and computed fields.

## `pytest`

- Tests, test classes, and setup and teardown functions in test files.
- Fixtures, `pytest_*` hooks and `pytest_plugins`.

If your project customizes `python_files`, `python_classes` or `python_functions`, add the custom
names with an [override](configuration.md#overrides).

## `rest-framework`

- Serializer fields, `validate_<field>` and `get_<field>` methods, and `Meta`.
- Handlers and configuration attributes of views and viewsets, and `action` methods.

## `sphinx`

- Settings and the `setup` function of Sphinx's `conf.py`.

Configuration files are discovered automatically. To specify them explicitly:

```toml
[tool.unref.frameworks.sphinx]
configuration = ["docs/conf.py"]
```

## `sqlalchemy`

- Mapped columns and relationships of declarative models and their mixins.
- Event listeners, validators and other functions with SQLAlchemy's decorators.

## `stdlib`

- Methods that the standard library calls by name, such as `visit_*` of `ast.NodeVisitor`, `do_*` of
  `cmd.Cmd` and `do_GET` of `http.server.BaseHTTPRequestHandler`.
- Overrides of built-in and C-implemented classes, such as `dict` or `io` streams.
- Functions registered with decorators such as `atexit.register` or `singledispatch`'s `register`.

## `strawberry`

- Fields and resolvers of Strawberry types, and members of Strawberry enums.

## `typer`

- Commands and callbacks of a `Typer()`.

## `unittest`

- `TestCase` subclasses with their `test*`, `runTest`, `setUp` and `tearDown` methods.

## `zope-interface`

- Members named in an interface from outside the project, in classes that implement or provide it with
  `@implementer`, `@implementer_only`, `@provider` or `classImplements`, and in their subclasses.
- Invariants of interfaces.

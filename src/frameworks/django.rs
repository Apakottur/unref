//! Django reads the settings of its settings modules: the names at the top level that are all
//! uppercase, and not the others. Its settings modules are those that `DJANGO_SETTINGS_MODULE` is
//! set to with `os.environ.setdefault`, as `startproject` writes in `manage.py`, `wsgi.py` and
//! `asgi.py`, those that the `settings` option of the `frameworks.django` table names, those that
//! `pytest-django` reads from the options of pytest, and the modules that they star import, such as
//! a `base.py` of split settings. It reads `urlpatterns` and the error handlers, such as
//! `handler404`, from the module that the `ROOT_URLCONF` setting names, also in tests with
//! `override_settings`, and `urlpatterns` and `app_name` from each module that `include` names by a
//! string, or by an f-string, which names the modules that match its literal parts. The server
//! loads the application that `get_wsgi_application()` or `get_asgi_application()` makes, by a
//! dotted path. Django imports the classes and functions that the strings of a settings module name
//! by their dotted paths, such as those of `MIDDLEWARE`, `AUTHENTICATION_BACKENDS` and `LOGGING`,
//! and those that the keyword arguments of `override_settings`, `modify_settings` and
//! `settings.configure` name, and calls the hooks of those classes for their setting, such as
//! `process_request` of a middleware. Django makes the subclasses of `AppConfig` of the installed
//! applications, reads their attributes such as `name`, and calls their `ready` method. Its
//! migration commands load the class named `Migration` of a migration module, a subclass of
//! `Migration`, and read its attributes, such as `operations`.
//!
//! The metaclass of a model, a subclass of `Model`, reads its fields, the attributes set to an
//! instance of a field class, and its managers, which Django's ORM, migrations, admin and forms then
//! use. Django uses the first manager of a model as its default manager, and calls its
//! `get_queryset` method for each query. It reads the options of the inner `Meta` class of a model,
//! and raises an error for any other attribute, and calls the `get_absolute_url` method of a model
//! in the admin and in `redirect`. The metaclass of a form reads its fields, and that of a
//! `ModelForm` reads its inner `Meta` class. A form calls its `clean_<field>` methods to clean each
//! field. Forms, widgets and the classes of the admin read the attributes of their inner `Media`
//! class. A class-based view, a subclass of `View`, calls the method named by the HTTP method of a
//! request, such as `get`. The `FilterSet` of `django-filter` reads its filters, the attributes set
//! to an instance of a filter class, and its inner `Meta` class, and calls the method of the filter
//! set that the `method` argument of a filter names.
//!
//! The admin reads the members that the options of its classes, such as `list_display`, name: those
//! of the class, and those of its model, which is not known, so they are matched by name among the
//! members of models. It reads the options, and calls the methods that `display` and `action`
//! decorate. The admin imports the `admin.py` of each application, where `register` registers
//! the classes that it decorates with a site.
//!
//! A field class registers the lookups and transforms that its `register_lookup` decorates, by their
//! `lookup_name`. Django compiles a lookup or an expression with its `as_sql` method, or with the
//! `as_<vendor>` method of the database, such as `as_postgresql`.
//!
//! `manage.py` runs the class named `Command` of a module of a `management/commands` package whose
//! name does not start with `_`, whatever its base, and calls the methods of a command such as
//! `handle`. Django loads the template libraries of the `templatetags` packages by their
//! `register` variable, a `Library()`, whose decorators, such as `filter` and `simple_tag`, register
//! the tags and filters that templates use by their names. A signal calls the receivers that its
//! `receiver` decorator connects.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::definitions::{Definition, Kind};
use crate::modules::resolve;
use crate::references::ClassString;

use super::decorators::Decorators;
use super::members::{Dotted, Members, Names};
use super::registries::Registry;
use super::{Call, Context, HTTP_METHODS, Rules, Settings, file_name, is_top_level, is_uppercase};

/// The environment variable that names the settings module of Django, and `os.environ.setdefault`,
/// which `startproject` sets it with.
const DJANGO_SETTINGS_VARIABLE: &str = "DJANGO_SETTINGS_MODULE";
const OS_ENVIRON_SETDEFAULT: [&str; 1] = ["os.environ.setdefault"];
/// The functions that change the settings of Django by their keyword arguments, as `django.test` gives
/// them out, where they are defined, and `configure` of the settings.
const DJANGO_SETTINGS_CALLS: [&str; 5] = [
    "django.test.override_settings",
    "django.test.utils.override_settings",
    "django.test.modify_settings",
    "django.test.utils.modify_settings",
    "django.conf.settings.configure",
];
/// The setting that names the module of the root URLs.
const DJANGO_ROOT_URLCONF: &str = "ROOT_URLCONF";
/// `include`, which names a module of URLs, as `django.urls` gives it out, where it is defined, and as
/// `django.conf.urls` gave it out before Django 4.
const DJANGO_INCLUDES: [&str; 3] = [
    "django.urls.include",
    "django.urls.conf.include",
    "django.conf.urls.include",
];
/// `override_settings`, as `django.test` gives it out, and where it is defined, which can set
/// `ROOT_URLCONF` in tests.
const DJANGO_OVERRIDE_SETTINGS: [&str; 2] = [
    "django.test.override_settings",
    "django.test.utils.override_settings",
];
/// The variables that Django reads from a module of URLs, and those that it reads from the module of
/// the root URLs only, or from an included one only.
const DJANGO_URLS_VARIABLES: [&str; 1] = ["urlpatterns"];
const DJANGO_ROOT_URLS_VARIABLES: [&str; 4] =
    ["handler400", "handler403", "handler404", "handler500"];
const DJANGO_INCLUDED_URLS_VARIABLES: [&str; 1] = ["app_name"];
/// The functions that make the application that a server loads.
const DJANGO_APPLICATIONS: [&str; 2] = [
    "django.core.wsgi.get_wsgi_application",
    "django.core.asgi.get_asgi_application",
];
/// `AppConfig`, as `django.apps` gives it out, and where it is defined, with the attributes and
/// methods of its subclasses that Django reads and calls.
const DJANGO_APP_CONFIGS: [&str; 2] = ["django.apps.AppConfig", "django.apps.config.AppConfig"];
const DJANGO_APP_CONFIG_ATTRIBUTES: [&str; 6] = [
    "name",
    "label",
    "verbose_name",
    "path",
    "default",
    "default_auto_field",
];
const DJANGO_APP_CONFIG_METHODS: [&str; 1] = ["ready"];
/// `Migration`, as `django.db.migrations` gives it out, and where it is defined, with the attributes
/// of its subclasses that Django reads.
const DJANGO_MIGRATIONS: [&str; 2] = [
    "django.db.migrations.Migration",
    "django.db.migrations.migration.Migration",
];
/// The name of the class that Django loads from a migration module.
const DJANGO_MIGRATION_CLASS: &str = "Migration";
const DJANGO_MIGRATION_ATTRIBUTES: [&str; 6] = [
    "operations",
    "dependencies",
    "run_before",
    "replaces",
    "initial",
    "atomic",
];

/// `Model`, as `django.db.models` gives it out, and where it is defined, and the abstract models of
/// users of `django.contrib.auth`, which a model inherits from without `Model` when Django is not
/// installed.
const DJANGO_MODELS: [&str; 5] = [
    "django.db.models.Model",
    "django.db.models.base.Model",
    "django.contrib.auth.models.AbstractUser",
    "django.contrib.auth.models.AbstractBaseUser",
    "django.contrib.auth.base_user.AbstractBaseUser",
];
/// The ends of the names of Django's field classes, of models and of forms, such as
/// `django.db.models.CharField` and `django.contrib.contenttypes.fields.GenericForeignKey`.
const DJANGO_FIELDS: [&str; 5] = [
    "Field",
    "ForeignKey",
    "ForeignObject",
    "GenericRelation",
    "CompositePrimaryKey",
];
/// `Manager`, as `django.db.models` gives it out, and where it is defined, and `QuerySet`, whose
/// `as_manager` makes a manager.
const DJANGO_MANAGERS: [&str; 3] = [
    "django.db.models.Manager",
    "django.db.models.manager.Manager",
    "django.db.models.manager.BaseManager",
];
const DJANGO_QUERY_SETS: [&str; 2] = [
    "django.db.models.QuerySet",
    "django.db.models.query.QuerySet",
];
const DJANGO_AS_MANAGER: &str = ".as_manager";
/// The methods of a manager and of a model that Django calls.
const DJANGO_MANAGER_METHODS: [&str; 1] = ["get_queryset"];
const DJANGO_MODEL_METHODS: [&str; 1] = ["get_absolute_url"];
/// The forms, as `django.forms` gives them out, and where they are defined, and the model forms,
/// which read their `Meta` class.
const DJANGO_FORMS: [&str; 6] = [
    "django.forms.BaseForm",
    "django.forms.forms.BaseForm",
    "django.forms.Form",
    "django.forms.forms.Form",
    "django.forms.ModelForm",
    "django.forms.models.ModelForm",
];
const DJANGO_MODEL_FORMS: [&str; 2] = ["django.forms.ModelForm", "django.forms.models.ModelForm"];
/// The classes besides forms that read their `Media` class: widgets and the classes of the admin.
const DJANGO_MEDIA_CLASSES: [&str; 8] = [
    "django.forms.Widget",
    "django.forms.widgets.Widget",
    "django.contrib.admin.ModelAdmin",
    "django.contrib.admin.options.BaseModelAdmin",
    "django.contrib.admin.TabularInline",
    "django.contrib.admin.StackedInline",
    "django.contrib.admin.options.InlineModelAdmin",
    "django.contrib.admin.options.ModelAdmin",
];
/// `View`, as `django.views` gives it out, and where it is defined, the package of its generic
/// views, and the HTTP methods that it dispatches to.
const DJANGO_VIEWS: [&str; 2] = ["django.views.View", "django.views.generic.base.View"];
const DJANGO_GENERIC_VIEWS: &str = "django.views.generic";
const DJANGO_VIEW_ENDS: [&str; 1] = ["View"];
/// The package of `django-filter`, with the ends of the names of its filter sets and its filters.
const DJANGO_FILTER: &str = "django_filters";
const DJANGO_FILTER_SETS: [&str; 1] = ["FilterSet"];
const DJANGO_FILTERS: [&str; 1] = ["Filter"];
/// The classes of the admin, as `django.contrib.admin` gives them out, and where they are defined,
/// with the options that it reads, and its decorators of the methods that it calls.
const DJANGO_ADMINS: [&str; 7] = [
    "django.contrib.admin.ModelAdmin",
    "django.contrib.admin.TabularInline",
    "django.contrib.admin.StackedInline",
    "django.contrib.admin.options.BaseModelAdmin",
    "django.contrib.admin.options.ModelAdmin",
    "django.contrib.admin.options.InlineModelAdmin",
    "django.contrib.admin.options.TabularInline",
];
const DJANGO_ADMIN_ATTRIBUTES: [&str; 20] = [
    "list_display",
    "list_display_links",
    "readonly_fields",
    "fields",
    "list_filter",
    "search_fields",
    "actions",
    "prepopulated_fields",
    "raw_id_fields",
    "autocomplete_fields",
    "fieldsets",
    "exclude",
    "ordering",
    "list_editable",
    "list_per_page",
    "date_hierarchy",
    "form",
    "model",
    "inlines",
    "extra",
];
const DJANGO_ADMIN_DECORATORS: [&str; 4] = [
    "django.contrib.admin.display",
    "django.contrib.admin.action",
    "django.contrib.admin.decorators.display",
    "django.contrib.admin.decorators.action",
];
/// The prefixes of the names in the options of the admin, such as `-` for a descending order and `^`
/// for a search from the start, and the separator of the fields of a lookup, such as `author__name`.
const DJANGO_ADMIN_PREFIXES: [char; 4] = ['-', '^', '=', '@'];
const DJANGO_LOOKUP_SEPARATOR: &str = "__";
/// `register` of the admin, as `django.contrib.admin` gives it out, and where it is defined.
const DJANGO_ADMIN_REGISTERS: [&str; 2] = [
    "django.contrib.admin.register",
    "django.contrib.admin.decorators.register",
];
/// The decorator of a field class that registers a lookup or a transform.
const DJANGO_REGISTER_LOOKUP: &str = ".register_lookup";
/// The ends of the names of Django's lookups and expressions, and the modules that hold the others,
/// such as `django.db.models.lookups.IContains`, with their attributes and methods that Django reads
/// and calls.
const DJANGO_EXPRESSION_ENDS: [&str; 5] =
    ["Lookup", "Transform", "Func", "Expression", "Aggregate"];
const DJANGO_EXPRESSION_MODULES: [&str; 4] = [
    "django.db.models.lookups",
    "django.db.models.expressions",
    "django.db.models.functions",
    "django.db.models.aggregates",
];
const DJANGO_EXPRESSION_ATTRIBUTES: [&str; 1] = ["lookup_name"];
const DJANGO_EXPRESSION_METHODS: [&str; 5] = [
    "as_sql",
    "as_postgresql",
    "as_mysql",
    "as_sqlite",
    "as_oracle",
];

/// `BaseCommand`, as `django.core.management` gives it out, and where it and its subclasses that make
/// commands of applications and labels are defined, with the attributes and methods of a command that
/// Django reads and calls.
const DJANGO_COMMANDS: [&str; 4] = [
    "django.core.management.BaseCommand",
    "django.core.management.base.BaseCommand",
    "django.core.management.base.AppCommand",
    "django.core.management.base.LabelCommand",
];
const DJANGO_COMMAND_ATTRIBUTES: [&str; 8] = [
    "help",
    "output_transaction",
    "requires_migrations_checks",
    "requires_system_checks",
    "stealth_options",
    "suppressed_base_arguments",
    "missing_args_message",
    "label",
];
const DJANGO_COMMAND_METHODS: [&str; 5] = [
    "handle",
    "add_arguments",
    "create_parser",
    "handle_app_config",
    "handle_label",
];
/// The name of the class that `manage.py` runs from a module of commands, and the packages that hold
/// those modules.
const DJANGO_COMMAND_CLASS: &str = "Command";
const DJANGO_COMMANDS_PACKAGES: [&str; 2] = ["management", "commands"];
/// `Library`, as `django.template` gives it out, and where it is defined, with the methods of a
/// library that register a tag or filter, and the variable that Django loads a library by.
const DJANGO_LIBRARIES: [&str; 2] = ["django.template.Library", "django.template.library.Library"];
const DJANGO_LIBRARY_METHODS: [&str; 5] = [
    "filter",
    "simple_tag",
    "simple_block_tag",
    "inclusion_tag",
    "tag",
];
const DJANGO_LIBRARY_VARIABLE: &str = "register";
/// `receiver`, as `django.dispatch` gives it out, and where it is defined.
const DJANGO_RECEIVERS: [&str; 2] = [
    "django.dispatch.receiver",
    "django.dispatch.dispatcher.receiver",
];

/// The hooks that Django calls on the classes that a setting names by their dotted paths, by the
/// setting: those that its documentation or base class asks a subclass to write.
const DJANGO_SETTING_MEMBERS: [(&str, &[&str]); 14] = [
    (
        "MIDDLEWARE",
        &[
            "process_request",
            "process_view",
            "process_response",
            "process_exception",
            "process_template_response",
        ],
    ),
    (
        "DATABASE_ROUTERS",
        &[
            "db_for_read",
            "db_for_write",
            "allow_relation",
            "allow_migrate",
        ],
    ),
    (
        "PASSWORD_HASHERS",
        &[
            "algorithm",
            "encode",
            "decode",
            "verify",
            "safe_summary",
            "must_update",
            "harden_runtime",
        ],
    ),
    (
        "TEST_RUNNER",
        &[
            "run_tests",
            "add_arguments",
            "build_suite",
            "run_suite",
            "get_resultclass",
            "test_suite",
            "parallel_test_suite",
        ],
    ),
    (
        "AUTHENTICATION_BACKENDS",
        &[
            "authenticate",
            "get_user",
            "has_perm",
            "has_module_perms",
            "get_all_permissions",
            "user_can_authenticate",
            "create_unknown_user",
        ],
    ),
    (
        "LOGGING",
        &["format", "formatTime", "converter", "filter", "emit"],
    ),
    ("STORAGES", DJANGO_STORAGE_MEMBERS),
    ("DEFAULT_FILE_STORAGE", DJANGO_STORAGE_MEMBERS),
    ("STATICFILES_STORAGE", DJANGO_STORAGE_MEMBERS),
    ("CACHES", &["add", "get", "set", "touch", "delete", "clear"]),
    ("EMAIL_BACKEND", &["open", "close", "send_messages"]),
    (
        "FILE_UPLOAD_HANDLERS",
        &[
            "new_file",
            "receive_data_chunk",
            "file_complete",
            "handle_raw_input",
            "upload_complete",
        ],
    ),
    ("TEMPLATES", &["get_template_sources", "get_contents"]),
    (
        "DEFAULT_EXCEPTION_REPORTER_FILTER",
        &[
            "hidden_settings",
            "is_active",
            "get_safe_settings",
            "get_post_parameters",
            "get_traceback_frame_variables",
        ],
    ),
];
/// The hooks of a storage, with those of the storages of static files.
const DJANGO_STORAGE_MEMBERS: &[&str] = &[
    "_open",
    "_save",
    "delete",
    "exists",
    "listdir",
    "size",
    "url",
    "post_process",
    "hashed_name",
];

/// The lookups and expressions of Django.
const DJANGO_EXPRESSIONS: &[Dotted] = &[
    Dotted::Ends("django", &DJANGO_EXPRESSION_ENDS),
    Dotted::Ends(DJANGO_EXPRESSION_MODULES[0], &[""]),
    Dotted::Ends(DJANGO_EXPRESSION_MODULES[1], &[""]),
    Dotted::Ends(DJANGO_EXPRESSION_MODULES[2], &[""]),
    Dotted::Ends(DJANGO_EXPRESSION_MODULES[3], &[""]),
];

/// The members of the subclasses of Django's classes that it reads and calls, with the
/// `clean_<field>` methods of a form.
const DJANGO_MEMBERS: &[Members] = &[
    Members::attributes(
        Names::Are(&DJANGO_APP_CONFIG_ATTRIBUTES),
        &[Dotted::Is(&DJANGO_APP_CONFIGS)],
    ),
    Members::methods(
        Names::Are(&DJANGO_APP_CONFIG_METHODS),
        &[Dotted::Is(&DJANGO_APP_CONFIGS)],
    ),
    Members::attributes(
        Names::Are(&DJANGO_COMMAND_ATTRIBUTES),
        &[Dotted::Is(&DJANGO_COMMANDS)],
    ),
    Members::methods(
        Names::Are(&DJANGO_COMMAND_METHODS),
        &[Dotted::Is(&DJANGO_COMMANDS)],
    ),
    Members::attributes(
        Names::Are(&DJANGO_MIGRATION_ATTRIBUTES),
        &[Dotted::Is(&DJANGO_MIGRATIONS)],
    ),
    Members::methods(
        Names::Are(&DJANGO_MODEL_METHODS),
        &[Dotted::Is(&DJANGO_MODELS)],
    ),
    Members::methods(
        Names::Are(&DJANGO_MANAGER_METHODS),
        &[Dotted::Is(&DJANGO_MANAGERS)],
    ),
    Members::methods(Names::Start(&["clean_"]), &[Dotted::Is(&DJANGO_FORMS)]),
    Members::methods(
        Names::Are(&HTTP_METHODS),
        &[
            Dotted::Is(&DJANGO_VIEWS),
            Dotted::Ends(DJANGO_GENERIC_VIEWS, &DJANGO_VIEW_ENDS),
        ],
    ),
    Members::attributes(
        Names::Are(&DJANGO_EXPRESSION_ATTRIBUTES),
        DJANGO_EXPRESSIONS,
    ),
    Members::methods(Names::Are(&DJANGO_EXPRESSION_METHODS), DJANGO_EXPRESSIONS),
    Members::attributes(
        Names::Are(&DJANGO_ADMIN_ATTRIBUTES),
        &[Dotted::Is(&DJANGO_ADMINS)],
    ),
    // The `Meta` class of a model, a model form or a filter set, and the `Media` class of a form, a
    // widget or a class of the admin.
    Members::inner(
        &["Meta"],
        &[
            Dotted::Is(&DJANGO_MODELS),
            Dotted::Is(&DJANGO_MODEL_FORMS),
            Dotted::Ends(DJANGO_FILTER, &DJANGO_FILTER_SETS),
        ],
    ),
    Members::inner(
        &["Media"],
        &[Dotted::Is(&DJANGO_FORMS), Dotted::Is(&DJANGO_MEDIA_CLASSES)],
    ),
];

/// The decorators that register a function, `receiver`, and a method of the admin.
const DJANGO_DECORATORS: &[Decorators] = &[
    Decorators::functions(Dotted::Is(&DJANGO_RECEIVERS)),
    Decorators::methods(Dotted::Is(&DJANGO_ADMIN_DECORATORS)),
];

/// The files that Django imports from each application by their names, and those that `startproject`
/// makes for a server or the command line to run.
const DJANGO_FOUND_FILES: [&str; 6] = [
    "admin.py",
    "apps.py",
    "models.py",
    "manage.py",
    "wsgi.py",
    "asgi.py",
];
/// The packages of an application whose modules Django imports by their names.
const DJANGO_FOUND_PACKAGES: [&str; 3] = ["migrations", "templatetags", "models"];

/// The rules of Django, with the modules that it reads by their names, by their indices.
pub(super) struct Django {
    /// The settings modules.
    settings: FxHashSet<usize>,
    /// The modules that the settings name by strings, and those of the objects that they name.
    named_modules: FxHashSet<usize>,
    /// The modules of the root URLs, which `ROOT_URLCONF` names.
    root_urls: FxHashSet<usize>,
    /// The modules of URLs that `include` names.
    included_urls: FxHashSet<usize>,
    /// The template libraries.
    libraries: Registry,
    /// The methods that the filters of filter sets name, each with the filter sets, by their modules
    /// and their names in them.
    filter_methods: FxHashMap<String, Vec<(usize, String)>>,
    /// The members that the options of the classes of the admin name, each with those classes, by
    /// their modules and their names in them.
    admin_members: FxHashMap<String, Vec<(usize, String)>>,
    /// The names that the options of the classes of the admin name, with each field of a lookup, which
    /// name members of models.
    model_members: FxHashSet<String>,
    /// The dotted names of the objects that the settings name by strings, through the modules of the
    /// project.
    named: FxHashSet<String>,
    /// The members that Django reads or calls of the classes that the settings name, each with those
    /// classes, by their modules and their names in them.
    setting_members: FxHashMap<String, Vec<(usize, String)>>,
}

impl Rules for Django {
    fn members(&self) -> &'static [Members] {
        DJANGO_MEMBERS
    }

    fn decorators(&self) -> &'static [Decorators] {
        DJANGO_DECORATORS
    }

    fn new(context: &Context, settings: &Settings) -> Self {
        django_modules(
            context,
            settings.django_setting_files,
            settings.django_setting_modules,
            Registry::new(&DJANGO_LIBRARIES, &[]),
        )
    }

    fn file(&mut self, context: &Context, module: usize) {
        let file = &context.files[module];
        for (class, string) in &file.hints.class_strings {
            let class = file.definitions[class.get()].qualified_name.as_str();
            match string {
                ClassString::Method(_, method) => {
                    if is_filter_set(context, module, class) {
                        let filter_set = (module, class.to_string());
                        self.filter_methods
                            .entry(method.clone())
                            .or_default()
                            .push(filter_set);
                    }
                }
                ClassString::AdminOption(option) => {
                    if context.inherits(module, class, &DJANGO_ADMINS) {
                        let name = option.trim_start_matches(DJANGO_ADMIN_PREFIXES);
                        let admin = (module, class.to_string());
                        self.admin_members
                            .entry(name.to_string())
                            .or_default()
                            .push(admin);
                        self.model_members
                            .extend(name.split(DJANGO_LOOKUP_SEPARATOR).map(ToString::to_string));
                    }
                }
            }
        }
    }

    fn variable_call(
        &mut self,
        context: &Context,
        module: usize,
        variable: &Definition,
        call: &Call,
    ) {
        self.libraries
            .variable_call(context, module, variable, call);
    }

    /// Django imports its settings and the modules that they name by strings, and, in a project with
    /// settings, the modules that it finds in each application by their names, the commands of
    /// `manage.py`, and the files that `startproject` makes for a server or the command line to run.
    fn runs(&self, context: &Context, module: usize) -> bool {
        if self.settings.contains(&module)
            || self.named_modules.contains(&module)
            || self.root_urls.contains(&module)
            || self.included_urls.contains(&module)
        {
            return true;
        }
        if self.settings.is_empty() {
            return false;
        }
        let path = context.path(module);
        DJANGO_FOUND_FILES.contains(&file_name(path))
            || is_command_module(path)
            || path
                .ancestors()
                .skip(1)
                .any(|directory| DJANGO_FOUND_PACKAGES.contains(&file_name(directory)))
    }

    /// Check whether Django or a server reads or calls a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        let name = definition.name.as_str();
        if !self.named.is_empty()
            && self
                .named
                .contains(&context.dotted_name(module, &definition.qualified_name))
        {
            return true;
        }
        if let Some(class) = context.class_name(definition, module) {
            return uses_member(context, definition, module, class)
                || self.uses_named_member(context, definition, module, class);
        }
        if definition.kind == Kind::Class {
            if definition
                .decorators
                .iter()
                .any(|decorator| decorator.ends_with(DJANGO_REGISTER_LOOKUP))
                || context.is_decorated(definition, module, &DJANGO_ADMIN_REGISTERS)
            {
                return true;
            }
            return definition.owner.is_none()
                && (context.inherits(module, name, &DJANGO_APP_CONFIGS)
                    || (name == DJANGO_MIGRATION_CLASS
                        && context.inherits(module, name, &DJANGO_MIGRATIONS))
                    || (name == DJANGO_COMMAND_CLASS && is_command_module(context.path(module))));
        }
        if definition.kind.is_function() {
            return self.libraries.registers(
                context,
                definition,
                module,
                &[&DJANGO_LIBRARY_METHODS],
            );
        }
        if definition.kind != Kind::Variable || definition.owner.is_some() {
            return false;
        }
        (self.settings.contains(&module) && is_uppercase(name))
            || ((self.root_urls.contains(&module) || self.included_urls.contains(&module))
                && DJANGO_URLS_VARIABLES.contains(&name))
            || (self.root_urls.contains(&module) && DJANGO_ROOT_URLS_VARIABLES.contains(&name))
            || (self.included_urls.contains(&module)
                && DJANGO_INCLUDED_URLS_VARIABLES.contains(&name))
            || (name == DJANGO_LIBRARY_VARIABLE
                && self
                    .libraries
                    .instances
                    .variables
                    .contains(&context.dotted_name(module, name)))
            || definition
                .call()
                .is_some_and(|call| context.resolves_to(module, call, &DJANGO_APPLICATIONS))
    }
}

impl Django {
    /// Check whether Django, `django-filter` or the admin reads or calls a definition of a class of a
    /// module, given by its name in the module, that a string names.
    fn uses_named_member(
        &self,
        context: &Context,
        definition: &Definition,
        module: usize,
        class: &str,
    ) -> bool {
        let name = definition.name.as_str();
        // The class that a string is in, or a subclass of it, has the member.
        let named_in = |classes: &FxHashMap<String, Vec<(usize, String)>>| {
            let Some(named_classes) = classes.get(name) else {
                return false;
            };
            let dotted = context.dotted_name(module, class);
            named_classes.iter().any(|(other, named)| {
                (*other == module && named == class)
                    || context.inherits(*other, named, &[dotted.as_str()])
            })
        };
        match definition.kind {
            Kind::Method => {
                named_in(&self.setting_members)
                    || named_in(&self.filter_methods)
                    || named_in(&self.admin_members)
                    || (self.model_members.contains(name)
                        && context.inherits(module, class, &DJANGO_MODELS))
            }
            Kind::Attribute => {
                named_in(&self.setting_members)
                    || named_in(&self.admin_members)
                    || (self.model_members.contains(name)
                        && context.inherits(module, class, &DJANGO_MODELS))
            }
            _ => false,
        }
    }
}

/// Check whether Django reads or calls a definition of a class of a module, given by its name in the
/// module.
fn uses_member(context: &Context, definition: &Definition, module: usize, class: &str) -> bool {
    let name = definition.name.as_str();
    match definition.kind {
        Kind::Attribute => {
            (DJANGO_COMMAND_ATTRIBUTES.contains(&name) && is_command_class(context, module, class))
                || (context.calls_end(definition, module, "django", &DJANGO_FIELDS)
                    && (context.inherits(module, class, &DJANGO_MODELS)
                        || context.inherits(module, class, &DJANGO_FORMS)))
                || (context.calls_end(definition, module, DJANGO_FILTER, &DJANGO_FILTERS)
                    && is_filter_set(context, module, class))
                || (definition.call().is_some()
                    && context.inherits(module, class, &DJANGO_MODELS)
                    && is_default_manager(context, definition, module))
        }
        Kind::Method => {
            DJANGO_COMMAND_METHODS.contains(&name) && is_command_class(context, module, class)
        }
        _ => false,
    }
}

/// Check whether a class of a module is the class named `Command` of a module of commands, which
/// `manage.py` runs whatever its base, such as a built-in command.
fn is_command_class(context: &Context, module: usize, class: &str) -> bool {
    class == DJANGO_COMMAND_CLASS && is_command_module(context.path(module))
}

/// Check whether a file is a module of commands of `manage.py`: a module of a `management/commands`
/// package whose name does not start with `_`.
fn is_command_module(path: &Path) -> bool {
    let mut parents = path.parent().into_iter().flat_map(Path::iter).rev();
    let packages = [parents.next(), parents.next()];
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| !stem.starts_with('_'))
        && packages
            .into_iter()
            .rev()
            .eq(DJANGO_COMMANDS_PACKAGES.map(|package| Some(OsStr::new(package))))
}

/// Check whether a class of a module is a filter set of `django-filter`.
fn is_filter_set(context: &Context, module: usize, class: &str) -> bool {
    context.inherits_end(module, class, DJANGO_FILTER, &DJANGO_FILTER_SETS)
}

/// Check whether an attribute of a model of a module is its default manager: the first attribute of
/// the model that is set to a manager.
fn is_default_manager(context: &Context, attribute: &Definition, module: usize) -> bool {
    is_manager(context, attribute, module) && {
        let line = context.line(attribute, module);
        !context
            .class_attributes(attribute, module)
            .any(|other| context.line(other, module) < line && is_manager(context, other, module))
    }
}

/// Check whether an attribute of a module is set to a manager: an instance of `Manager` or of a
/// subclass of it, or what `as_manager` of a `QuerySet` makes.
fn is_manager(context: &Context, attribute: &Definition, module: usize) -> bool {
    attribute.call().is_some_and(|call| {
        context.resolves_to(module, call, &DJANGO_MANAGERS)
            || call
                .strip_suffix(DJANGO_AS_MANAGER)
                .is_some_and(|query_set| context.resolves_to(module, query_set, &DJANGO_QUERY_SETS))
    })
}

/// Find the modules that Django reads by their names, given the settings modules that are given by
/// their resolved paths and by their dotted names.
fn django_modules(
    context: &Context,
    given: &FxHashSet<PathBuf>,
    named: &[String],
    libraries: Registry,
) -> Django {
    let (files, module_names, hierarchy) = (context.files, context.module_names, context.hierarchy);
    let mut by_name: FxHashMap<&str, Vec<usize>> = FxHashMap::default();
    for (module, name) in module_names.iter().enumerate() {
        by_name.entry(name.name.as_str()).or_default().push(module);
    }
    let modules = |name: &str| by_name.get(name).into_iter().flatten().copied();

    let mut pending: Vec<usize> = named.iter().flat_map(|name| modules(name)).collect();
    let mut root_urls = FxHashSet::default();
    let mut included_urls = FxHashSet::default();
    let mut strings: FxHashSet<(&str, &str)> = FxHashSet::default();
    for (module, file) in files.iter().enumerate() {
        for (called, names) in &file.hints.settings_calls {
            if hierarchy.resolves_to(module, called, &DJANGO_SETTINGS_CALLS) {
                strings.extend(
                    names
                        .iter()
                        .map(|(setting, name)| (setting.as_str(), name.as_str())),
                );
            }
        }
        if !given.is_empty() && given.contains(&resolve(file.path)) {
            pending.push(module);
        }
        for (called, arguments) in &file.hints.string_calls {
            let resolves_to = |names: &[&str]| hierarchy.resolves_to(module, called, names);
            match arguments.as_slice() {
                [variable, settings, ..]
                    if variable == DJANGO_SETTINGS_VARIABLE
                        && resolves_to(&OS_ENVIRON_SETDEFAULT) =>
                {
                    pending.extend(modules(settings));
                }
                [urls, ..] if resolves_to(&DJANGO_INCLUDES) => included_urls.extend(modules(urls)),
                _ => {}
            }
        }
        for (called, keyword, urls) in &file.hints.string_keywords {
            if keyword == DJANGO_ROOT_URLCONF
                && hierarchy.resolves_to(module, called, &DJANGO_OVERRIDE_SETTINGS)
            {
                root_urls.extend(modules(urls));
            }
        }
        for (called, pattern) in &file.hints.pattern_calls {
            if hierarchy.resolves_to(module, called, &DJANGO_INCLUDES) {
                included_urls.extend(context.pattern_modules(module, pattern));
            }
        }
    }

    // The modules that a settings module star imports give out their settings through it.
    let mut settings = FxHashSet::default();
    while let Some(module) = pending.pop() {
        if !settings.insert(module) {
            continue;
        }
        for import in &files[module].references.imports {
            if import.name == "*"
                && let Some(name) =
                    module_names[module].resolve(import.module.as_deref(), import.level)
            {
                pending.extend(modules(&name));
            }
        }
    }

    for &module in &settings {
        strings.extend(
            files[module]
                .hints
                .dotted_strings
                .iter()
                .map(|(setting, name)| (setting.as_str(), name.as_str())),
        );
        for definition in files[module].definitions {
            if definition.kind == Kind::Variable
                && is_top_level(definition)
                && definition.name == DJANGO_ROOT_URLCONF
                && let Some(urls) = definition.string()
            {
                root_urls.extend(modules(urls));
            }
        }
    }
    // A string that names nothing in the project, such as a class of Django, matches no definition.
    let mut named = FxHashSet::default();
    let mut named_modules = FxHashSet::default();
    let mut setting_members: FxHashMap<String, Vec<(usize, String)>> = FxHashMap::default();
    for (setting, string) in strings {
        let aliases = hierarchy.resolver().project_aliases(string);
        let members = DJANGO_SETTING_MEMBERS
            .iter()
            .find(|(name, _)| *name == setting)
            .map_or(&[][..], |(_, members)| *members);
        for alias in aliases.iter() {
            // The class of a module, by the longest name of a module that the dotted name starts with.
            let class = alias.match_indices('.').rev().find_map(|(dot, _)| {
                let module = modules(&alias[..dot]).next()?;
                Some((module, alias[dot + 1..].to_string()))
            });
            // Django imports the module that a string names, or the module of the object that it names.
            named_modules.extend(modules(alias));
            named_modules.extend(class.iter().map(|(module, _)| *module));
            if let Some(class) = class {
                for member in members {
                    setting_members
                        .entry((*member).to_string())
                        .or_default()
                        .push(class.clone());
                }
            }
        }
        named.extend(aliases.iter().cloned());
    }
    Django {
        settings,
        named_modules,
        root_urls,
        included_urls,
        libraries,
        filter_methods: FxHashMap::default(),
        admin_members: FxHashMap::default(),
        model_members: FxHashSet::default(),
        named,
        setting_members,
    }
}

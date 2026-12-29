//! pytest collects the files that match its `python_files` option, `test_*.py` and `*_test.py`, and
//! reads `conftest.py`. In such a file, it runs the functions that match `python_functions`,
//! `test*`, and the methods that match it in the classes that match `python_classes`, `Test*`. It
//! calls the setup and teardown functions of a module, class or method, the hooks of its plugins,
//! `pytest_*`, their `pytest_plugins`, and the fixtures, wherever they are.

use rustc_hash::FxHashSet;

use crate::definitions::{Definition, Kind};
use crate::models::fnmatch;
use crate::references::Index;

use super::decorators::Decorators;
use super::members::Dotted;
use super::{Context, Rules, Settings, file_name};

const PYTEST_FILES: [&str; 2] = ["test_*.py", "*_test.py"];
const PYTEST_CONFTEST: &str = "conftest.py";
/// The variable of a test module or `conftest.py` that names the plugins to load.
const PYTEST_PLUGINS: &str = "pytest_plugins";
/// `pytest.fixture` as `pytest` gives it out, and where it is defined, and the same for the fixtures of
/// pytest-asyncio.
pub(super) const PYTEST_FIXTURES: [&str; 4] = [
    "pytest.fixture",
    "_pytest.fixtures.fixture",
    "pytest_asyncio.fixture",
    "pytest_asyncio.plugin.fixture",
];
/// The fixtures, which pytest calls wherever they are.
const PYTEST_DECORATORS: &[Decorators] = &[Decorators::functions(Dotted::Is(&PYTEST_FIXTURES))];
/// The functions of a test module that pytest calls, besides the tests.
const PYTEST_MODULE_FUNCTIONS: [&str; 6] = [
    "setup_module",
    "teardown_module",
    "setUpModule",
    "tearDownModule",
    "setup_function",
    "teardown_function",
];
/// The methods of a test class that pytest calls, besides the tests.
const PYTEST_CLASS_METHODS: [&str; 4] = [
    "setup_class",
    "teardown_class",
    "setup_method",
    "teardown_method",
];
/// The variables that pytest reads from a test module or `conftest.py`, of which it reads
/// `pytestmark` from a test class too.
const PYTEST_MODULE_VARIABLES: [&str; 1] = ["pytestmark"];
/// The variables that pytest reads from `conftest.py` only.
const PYTEST_CONFTEST_VARIABLES: [&str; 2] = ["collect_ignore", "collect_ignore_glob"];

/// The rules of pytest.
#[derive(Default)]
pub(super) struct Pytest {
    /// The classes that the test classes inherit from, by their dotted names.
    bases: FxHashSet<String>,
    /// The modules that `pytest_plugins` names, by their dotted names.
    plugins: FxHashSet<String>,
}

impl Rules for Pytest {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self::default()
    }

    fn class(&mut self, context: &Context, module: usize, class: &Definition) {
        let name = &class.qualified_name;
        if context.pytest_file(module).collects_class(name) {
            self.bases
                .extend(context.hierarchy.ancestors(module, name).iter().cloned());
        }
    }

    fn decorators(&self) -> &'static [Decorators] {
        PYTEST_DECORATORS
    }

    fn file(&mut self, context: &Context, module: usize) {
        let strings = &context.files[module].hints.dotted_strings;
        self.plugins.extend(
            strings
                .iter()
                .filter(|(variable, _)| variable == PYTEST_PLUGINS)
                .map(|(_, plugin)| plugin.clone()),
        );
    }

    /// pytest imports the test files and each `conftest.py` by their paths, and the plugins that
    /// `pytest_plugins` names.
    fn runs(&self, context: &Context, module: usize) -> bool {
        context.pytest_file(module) != Collection::Other
            || self.plugins.contains(&context.module_names[module].name)
            || context.module_names[module]
                .root
                .as_ref()
                .is_some_and(|name| self.plugins.contains(name))
    }

    /// Check whether pytest finds and calls a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        let kind = definition.kind;
        let name = definition.name.as_str();
        // The hooks of a plugin, which can be any module or object that pytest registers.
        if kind.is_function() && name.starts_with("pytest_") {
            return true;
        }
        // pytest collects what is at the top level of a module or in a class there, not what is in
        // a function.
        if definition.owner.is_some() {
            return false;
        }

        let file = context.pytest_file(module);
        let Some(class) = context.class_name(definition, module) else {
            if kind == Kind::Variable && name == PYTEST_PLUGINS {
                return true;
            }
            if file == Collection::Conftest {
                return kind == Kind::Variable
                    && (PYTEST_MODULE_VARIABLES.contains(&name)
                        || PYTEST_CONFTEST_VARIABLES.contains(&name));
            }
            return file == Collection::Tests
                && ((kind == Kind::Function
                    && (name.starts_with("test") || PYTEST_MODULE_FUNCTIONS.contains(&name)))
                    || (kind == Kind::Class && name.starts_with("Test"))
                    || (kind == Kind::Variable && PYTEST_MODULE_VARIABLES.contains(&name)));
        };

        if kind == Kind::Class {
            return file.collects_class(&definition.qualified_name);
        }
        ((kind == Kind::Method
            && (name.starts_with("test") || PYTEST_CLASS_METHODS.contains(&name)))
            || (kind == Kind::Attribute && name == "pytestmark"))
            && (file.collects_class(class)
                || self.bases.contains(&context.dotted_name(module, class)))
    }
}

/// What pytest collects from a file by its name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Collection {
    Tests,
    Conftest,
    Other,
}

impl Collection {
    fn from_name(name: &str) -> Self {
        if name == PYTEST_CONFTEST {
            Self::Conftest
        } else if PYTEST_FILES.iter().any(|pattern| fnmatch(name, pattern)) {
            Self::Tests
        } else {
            Self::Other
        }
    }

    /// A test class is at the top level of a test file or nested in other test classes.
    fn collects_class(self, name: &str) -> bool {
        self == Self::Tests && name.split('.').all(|part| part.starts_with("Test"))
    }
}

impl Context<'_> {
    fn pytest_file(&self, module: usize) -> Collection {
        self.pytest_files.get_or_init(|| {
            self.files
                .iter()
                .map(|file| Collection::from_name(file_name(file.path)))
                .collect()
        })[module]
    }
}

/// The fixtures of the project and the parameters that pytest passes them to, which the frameworks
/// look through for the fixtures that return or yield an instance of their classes.
///
/// The tests and the fixtures are those that pytest's rules find, whether they apply or not, and
/// without the base classes of test classes, which pytest finds in the pass over the definitions,
/// after this.
pub(super) struct Fixtures {
    /// The fixtures, each by its module and its index.
    fixtures: Vec<(usize, Index)>,
    /// The parameters of the tests and the fixtures that are named as a fixture, each by its module,
    /// its function, and its name.
    parameters: FxHashSet<(usize, Index, String)>,
}

impl Fixtures {
    pub(super) fn new(context: &Context) -> Self {
        let pytest = Pytest::default();
        let mut fixtures = Vec::new();
        let mut names: FxHashSet<&str> = FxHashSet::default();
        // The tests and the fixtures, which pytest passes fixtures to, by their module and index.
        let mut tests_and_fixtures: FxHashSet<(usize, Index)> = FxHashSet::default();
        for (module, file) in context.files.iter().enumerate() {
            for (index, definition) in file.definitions.iter().enumerate() {
                let index = Index::new(index);
                if !definition.kind.is_function() {
                    continue;
                }
                let is_fixture = context.is_decorated(definition, module, &PYTEST_FIXTURES);
                if is_fixture || pytest.uses(context, definition, module) {
                    tests_and_fixtures.insert((module, index));
                }
                if is_fixture && definition.kind == Kind::Function {
                    fixtures.push((module, index));
                    names.insert(&definition.name);
                }
            }
        }
        let mut parameters = FxHashSet::default();
        for (module, file) in context.files.iter().enumerate() {
            for (function, name) in &file.hints.parameters {
                if names.contains(name.as_str())
                    && tests_and_fixtures.contains(&(module, *function))
                {
                    parameters.insert((module, *function, name.to_string()));
                }
            }
        }
        Self {
            fixtures,
            parameters,
        }
    }

    /// Get the names of the fixtures that return or yield a call that `makes` tells makes an
    /// instance, given the module it is in.
    pub(super) fn returning(
        &self,
        context: &Context,
        makes: impl Fn(usize, &str) -> bool,
    ) -> FxHashSet<String> {
        let mut names = FxHashSet::default();
        for &(module, index) in &self.fixtures {
            let file = &context.files[module];
            if file
                .hints
                .returned_calls
                .get(&index)
                .is_some_and(|calls| calls.iter().any(|call| makes(module, call)))
            {
                names.insert(file.definitions[index.get()].name.clone());
            }
        }
        names
    }

    /// Check whether pytest passes a fixture to a parameter of a function of a module, by its name.
    pub(super) fn passes(&self, module: usize, function: Index, name: &str) -> bool {
        self.parameters
            .contains(&(module, function, name.to_string()))
    }
}

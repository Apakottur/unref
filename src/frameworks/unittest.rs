//! unittest runs the methods named `test*` of the subclasses of `unittest.TestCase`, with their
//! setup and teardown methods. Its `discover` command loads the files that match `test*.py`, and
//! calls their module setup and teardown, and their `load_tests` function, as well as the
//! `load_tests` function of each package that it finds. These functions can be imported into the
//! files. It hides from tracebacks the frames of the modules that set `__unittest`.

use rustc_hash::FxHashSet;

use crate::definitions::{Definition, Kind};
use crate::models::fnmatch;

use super::{Context, Rules, Settings, file_name};

const UNITTEST_FILES: &str = "test*.py";
const PACKAGE_FILE: &str = "__init__.py";
/// `unittest.TestCase` as `unittest` gives it out, and where it is defined.
const UNITTEST_TEST_CASES: [&str; 2] = ["unittest.TestCase", "unittest.case.TestCase"];
const LOAD_TESTS: &str = "load_tests";
const UNITTEST_MODULE_FUNCTIONS: [&str; 3] = ["setUpModule", "tearDownModule", LOAD_TESTS];
const UNITTEST_METHODS: [&str; 7] = [
    "runTest",
    "setUp",
    "tearDown",
    "setUpClass",
    "tearDownClass",
    "asyncSetUp",
    "asyncTearDown",
];

/// The rules of unittest.
pub(super) struct Unittest {
    /// The classes that the test cases inherit from, by their dotted names.
    bases: FxHashSet<String>,
    /// The module functions that the files import, each by the dotted name of its module and its name.
    imported: FxHashSet<(String, String)>,
}

impl Rules for Unittest {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self {
            bases: FxHashSet::default(),
            imported: FxHashSet::default(),
        }
    }

    fn file(&mut self, context: &Context, module: usize) {
        let file = file_name(context.path(module));
        let is_test = fnmatch(file, UNITTEST_FILES);
        if !is_test && file != PACKAGE_FILE {
            return;
        }
        let module_name = &context.module_names[module];
        for (bound, bindings) in context.files[module].references.bindings.iter() {
            if !calls(bound, is_test) {
                continue;
            }
            for binding in bindings {
                if let Some(name) = &binding.name
                    && let Some(source) =
                        module_name.resolve(binding.module.as_deref(), binding.level)
                {
                    self.imported.insert((source, name.to_string()));
                }
            }
        }
    }

    fn class(&mut self, context: &Context, module: usize, class: &Definition) {
        let name = &class.qualified_name;
        if is_test_case(context, module, name) {
            self.bases
                .extend(context.hierarchy.ancestors(module, name).iter().cloned());
        }
    }

    /// `discover` imports the files that match `test*.py`. A file counts only if it has a test case or a
    /// `load_tests` function, since the name also matches files without tests, such as `testing.py`.
    fn runs(&self, context: &Context, module: usize) -> bool {
        fnmatch(file_name(context.path(module)), UNITTEST_FILES)
            && context.files[module].definitions.iter().any(|definition| {
                (definition.kind == Kind::Class || definition.name == LOAD_TESTS)
                    && self.uses(context, definition, module)
            })
    }

    /// Check whether unittest finds and calls a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        // unittest finds the test cases and the functions of a module, not those in a function. The
        // methods of a test case in a function still count, since the function can return the class.
        if definition.kind == Kind::Class {
            return definition.owner.is_none()
                && is_test_case(context, module, &definition.qualified_name);
        }
        let name = definition.name.as_str();
        let Some(class) = context.class_name(definition, module) else {
            if definition.owner.is_some() {
                return false;
            }
            if definition.kind == Kind::Variable {
                return name == "__unittest";
            }
            if definition.kind != Kind::Function || !UNITTEST_MODULE_FUNCTIONS.contains(&name) {
                return false;
            }
            let file = file_name(context.path(module));
            let is_test = fnmatch(file, UNITTEST_FILES);
            let is_imported = || {
                [
                    Some(&context.module_names[module].name),
                    context.module_names[module].root.as_ref(),
                ]
                .into_iter()
                .flatten()
                .any(|source| self.imported.contains(&(source.clone(), name.to_string())))
            };
            return (calls(name, is_test) && (is_test || file == PACKAGE_FILE)) || is_imported();
        };
        definition.kind == Kind::Method
            && (name.starts_with("test") || UNITTEST_METHODS.contains(&name))
            && (is_test_case(context, module, class)
                || self.bases.contains(&context.dotted_name(module, class)))
    }
}

/// Check whether unittest calls a module function of a test file, or of the `__init__.py` of a
/// package, which only has its `load_tests` called.
fn calls(name: &str, is_test: bool) -> bool {
    UNITTEST_MODULE_FUNCTIONS.contains(&name) && (is_test || name == LOAD_TESTS)
}

/// Check whether a class of a module is a subclass of `unittest.TestCase`.
fn is_test_case(context: &Context, module: usize, name: &str) -> bool {
    context.inherits(module, name, &UNITTEST_TEST_CASES)
}

//! The names that the imports of a module bind.

use ruff_python_ast as ast;
use ruff_python_ast::name::Name;
use rustc_hash::FxHashMap;

use super::scopes::ScopeKind;
use super::{Binding, Import, Read, Walker};

impl Walker<'_, '_> {
    /// Bind the names that an `import` statement imports.
    pub(super) fn visit_import(&mut self, import: &ast::StmtImport) {
        for alias in &import.names {
            if alias.asname.is_none() && alias.name.contains('.') {
                let binding = Binding {
                    module: Some(alias.name.id.clone()),
                    level: 0,
                    name: None,
                };
                self.references.dotted_imports.insert((self.owner, binding));
            }
        }
        let bindings = import.names.iter().map(|alias| match &alias.asname {
            // `import package.module` binds `package`.
            None => {
                let package = alias.name.split('.').next().unwrap_or_default();
                (
                    package.to_string(),
                    Binding {
                        module: Some(Name::new(package)),
                        level: 0,
                        name: None,
                    },
                )
            }
            Some(asname) => (
                asname.to_string(),
                Binding {
                    module: Some(alias.name.id.clone()),
                    level: 0,
                    name: None,
                },
            ),
        });
        let bindings = bindings.collect();
        self.bind_imports(bindings);
    }

    /// Add the names that a `from` import imports, and bind them.
    pub(super) fn visit_import_from(&mut self, import: &ast::StmtImportFrom) {
        let module = import.module.as_ref().map(|module| module.id.clone());
        let mut bindings = FxHashMap::default();
        for alias in &import.names {
            self.references.imports.insert(Import {
                owner: self.owner,
                module: module.clone(),
                level: import.level,
                name: alias.name.id.clone(),
            });
            if let Some(asname) = &alias.asname
                && matches!(alias.name.as_str(), "import_module" | "run_module")
            {
                self.loader_aliases.insert(asname.id.clone());
            }
            let bound = alias.asname.as_ref().unwrap_or(&alias.name).to_string();
            // `from module import name as name` at the top level re-exports the name, as `__all__`
            // does, which is the convention of type checkers. An import in a class body binds an
            // attribute of the class, which is not matched to its reads, so it is read by itself.
            let is_reexport = self.binder == 0
                && alias
                    .asname
                    .as_ref()
                    .is_some_and(|asname| asname.as_str() == alias.name.as_str());
            if is_reexport || self.scopes[self.binder].kind == ScopeKind::Class {
                let scope = self.scope;
                self.scopes[scope].reads.push(Read {
                    owner: self.owner,
                    root: bound.as_str().into(),
                    attributes: Vec::new(),
                    reads_object: false,
                    called: None,
                    passed: false,
                });
            }
            bindings.insert(
                bound,
                Binding {
                    module: module.clone(),
                    level: import.level,
                    name: Some(alias.name.id.clone()),
                },
            );
        }
        self.bind_imports(bindings);
    }
}

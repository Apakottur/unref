//! The unused definitions of a Python project, which are those that nothing references.

mod class_members;
mod findings;
mod graph;
mod imports;
mod name_patterns;
mod occurrences;
mod reveals;
mod roots;
mod uses;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::classes::ClassHierarchy;
use crate::config::Config;
use crate::definitions::Definition;
use crate::discover::discover;
use crate::external::ExternalModules;
use crate::files::{FileFacts, analyze_files};
use crate::frameworks::{FrameworkRules, ProjectFile, Settings};
use crate::models::{Finding, Framework};
use crate::modules::{ModuleName, module_name, resolve, root_name};
use crate::references::{Index, ModulePattern, Owner};
use crate::resolver::Resolver;
use crate::symbols::ModuleSymbols;
use crate::timings::Timings;

use class_members::Classes;
use findings::{findings, transitive_definitions};
use graph::{Graph, Reachable};
use imports::{import_siblings, is_external, is_external_import, search_path};
use name_patterns::expand_name_patterns;
use reveals::Revealer;
use roots::{Root, find_roots};
use uses::{AllUses, Uses, find_uses};

/// A definition of the project, by its index among the definitions of every file in order.
type DefinitionId = usize;

/// The code of a module or of a function of the project: the code of each module by its file, then
/// that of each function by the number of files plus its definition.
type CodeId = usize;

/// The modules of the project, by the index of their file.
struct Project {
    /// The files that parse.
    files: Vec<Arc<Path>>,
    /// What each file defines and refers to.
    facts: Vec<FileFacts>,
    /// The module name of each file.
    names: Vec<ModuleName>,
    /// The name that each file is also imported by from the project root, if it has one.
    root_names: Vec<Option<String>>,
    /// The files of each module name.
    files_by_name: FxHashMap<String, Vec<usize>>,
    /// The definitions of every file, in order.
    definitions: Vec<Definition>,
    /// The file of each definition.
    definition_files: Vec<usize>,
    /// The first definition of each file.
    first_definition: Vec<DefinitionId>,
}

/// Find the unused definitions of a Python project, made up of the given files and directories, which
/// are those that nothing references.
///
/// Returns a finding for each unused definition, for each problem with an ignore comment, and for each
/// file that does not parse or path that cannot be read, sorted by path, line and column. Measures the
/// wall time of each phase in the timings.
pub(crate) fn find_unused(
    options: &Config,
    paths: &[PathBuf],
    timings: &mut Timings,
) -> Vec<Finding> {
    let enabled: FxHashSet<Framework> = Framework::ALL
        .iter()
        .copied()
        .filter(|framework| options.frameworks.get(framework).copied().unwrap_or(true))
        .collect();

    let discovery = discover(paths, options);
    let discovered: Vec<Arc<Path>> = discovery.files.into_iter().map(Arc::from).collect();
    timings.end("discovery");
    let mut syntax_errors: FxHashMap<Arc<Path>, Finding> = FxHashMap::default();
    let mut files = Vec::new();
    let mut facts = Vec::new();
    for (path, result) in discovered.iter().zip(analyze_files(&discovered)) {
        match result {
            Ok(file_facts) => {
                files.push(path.clone());
                facts.push(file_facts);
            }
            Err(finding) => {
                syntax_errors.insert(path.clone(), finding);
            }
        }
    }
    timings.end("parse and walk");

    // Only a directory can have a namespace package under it. A hook of prek or pre-commit gives every
    // file of the project, and checking each directory against each of them takes quadratic time.
    let roots: Vec<PathBuf> = paths
        .iter()
        .map(|path| resolve(path))
        .filter(|root| root.is_dir())
        .collect();
    let mut names: Vec<ModuleName> = files.iter().map(|path| module_name(path, &roots)).collect();
    let mut files_by_name: FxHashMap<String, Vec<usize>> = FxHashMap::default();
    for (index, name) in names.iter().enumerate() {
        files_by_name
            .entry(name.name.clone())
            .or_default()
            .push(index);
    }
    let project_root = resolve(&options.root);
    let root_names: Vec<Option<String>> = files
        .iter()
        .zip(&names)
        .map(|(path, name)| root_name(path, name, &project_root))
        .collect();
    for (index, root_name) in root_names.iter().enumerate() {
        names[index].root.clone_from(root_name);
        for other in root_name.iter().chain(&names[index].inner) {
            files_by_name.entry(other.clone()).or_default().push(index);
        }
    }
    let mut external = ExternalModules::new(search_path(&files, &names, options.python.as_deref()));
    import_siblings(&mut facts, &names, &files_by_name, &mut external);
    timings.end("module names and sibling imports");

    let mut definitions = Vec::new();
    let mut definition_files = Vec::new();
    let mut first_definition = Vec::new();
    for (index, file_facts) in facts.iter_mut().enumerate() {
        first_definition.push(definitions.len());
        let file_definitions = std::mem::take(&mut file_facts.definitions);
        definition_files.extend(std::iter::repeat_n(index, file_definitions.len()));
        definitions.extend(file_definitions);
    }
    let mut project = Project {
        files,
        facts,
        names,
        root_names,
        files_by_name,
        definitions,
        definition_files,
        first_definition,
    };

    let modules: Vec<Arc<ModuleSymbols>> = (0..project.files.len())
        .map(|index| {
            let file_facts = &project.facts[index];
            Arc::new(ModuleSymbols::of(
                project.files[index].clone(),
                project.names[index].clone(),
                project.file_definitions(index),
                &file_facts.references,
                file_facts.lazy.clone(),
            ))
        })
        .collect();
    let resolver = Resolver::new(modules, project.files_by_name.clone(), external);
    let hierarchy = ClassHierarchy::new(resolver);
    // The hierarchy resolves the bases of each class when first asked, so the time to do it lands in
    // whichever of the phases below asks first.
    timings.end("symbols and class hierarchy");
    let classes = Classes::new(&project, &hierarchy);
    let mut facts = std::mem::take(&mut project.facts);
    expand_name_patterns(&mut facts, &project, &classes);
    project.facts = facts;
    timings.end("TypedDict and enum attributes, classes");

    let file_definitions: Vec<ProjectFile> = (0..project.files.len())
        .map(|index| ProjectFile {
            path: &project.files[index],
            definitions: project.file_definitions(index),
            references: &project.facts[index].references,
            hints: &project.facts[index].hints,
        })
        .collect();
    let sphinx_configuration: Option<FxHashSet<PathBuf>> = options
        .sphinx_configuration
        .as_ref()
        .map(|files| files.iter().map(|file| resolve(file)).collect());
    let django_settings: FxHashSet<PathBuf> = options
        .django_settings
        .iter()
        .map(|file| resolve(file))
        .collect();
    let rules = FrameworkRules::new(
        &enabled,
        &file_definitions,
        &project.names,
        &project.root_names,
        &hierarchy,
        &Settings {
            sphinx_configuration: sphinx_configuration.as_ref(),
            django_setting_files: &django_settings,
            django_setting_modules: &options.pytest_django_settings,
        },
    );
    timings.end("framework rules");
    let uses = find_uses(&project, &classes, &rules.typed_dict_reads());
    timings.end("uses");
    let (kept, ignored) = find_roots(&project, &hierarchy, options, &rules);
    timings.end("roots");

    let reveals = project
        .facts
        .iter()
        .any(|file_facts| !file_facts.reveal_comments.is_empty());
    // The experiment of issue 382 turns the option on from the environment too, for the comparison.
    let only_reachable = options.only_reachable_modules
        || std::env::var_os("UNREF_ONLY_REACHABLE_MODULES").is_some();
    let (reachable, kept_now) = if only_reachable {
        let (reachable, kept_now) = reachable_modules(&project, &kept);
        (Some(reachable), kept_now)
    } else {
        (None, kept.iter().map(|(id, _)| *id).collect())
    };
    let mut graph = Graph::new(&project, &uses, &classes, reveals, reachable);

    // An ignore comment is needed for a definition that is unused without it. Such a definition is
    // then used, and so is what it uses.
    let kept_used = graph.use_definitions(kept_now);
    let needed: Vec<DefinitionId> = ignored.into_iter().filter(|id| !kept_used[*id]).collect();
    let mut all_used = graph.use_definitions(needed.iter().copied());
    share_used(&project, &mut all_used);
    let overloads = overload_groups(&project);
    share_overloads(&overloads, &mut all_used);
    let unused: Vec<DefinitionId> = (0..project.definitions.len())
        .filter(|id| !all_used[*id])
        .collect();
    timings.end("graph reachability");
    let is_transitive = transitive_definitions(&project, &graph, &unused);
    timings.end("transitive findings");

    let revealer =
        reveals.then(|| Revealer::new(&project, &graph, &all_used, &rules, &kept, &needed));
    let mut findings = findings(
        &project,
        &discovered,
        &syntax_errors,
        &all_used,
        &needed,
        &is_transitive,
        &overloads,
        revealer.as_ref(),
    );
    if !discovery.errors.is_empty() {
        findings.extend(discovery.errors);
        findings.sort_by(|left, right| {
            (&left.path, left.line, left.column).cmp(&(&right.path, right.line, right.column))
        });
    }
    timings.end("findings");

    // The command exits after the check, and the system frees its memory at once, which is faster than
    // dropping the many small parts of these one by one, as clang does too. A caller that checks many
    // times in one process would need them dropped.
    std::mem::forget(graph);
    std::mem::forget(rules);
    std::mem::forget(file_definitions);
    std::mem::forget(uses);
    std::mem::forget(classes);
    std::mem::forget(hierarchy);
    std::mem::forget(project);

    findings
}

impl Project {
    /// Check whether a module is named by a pattern, by its name or by its name from the project root,
    /// given by the literal parts of the pattern, as `ModulePattern` holds them.
    fn matches_pattern(&self, file: usize, parts: &[String]) -> bool {
        ModulePattern::matches(parts, &self.names[file].name)
            || self.root_names[file]
                .as_ref()
                .is_some_and(|root_name| ModulePattern::matches(parts, root_name))
    }

    /// The definitions of a file, by their ids.
    fn ids_of_file(&self, file: usize) -> std::ops::Range<DefinitionId> {
        let start = self.first_definition[file];
        let end = self
            .first_definition
            .get(file + 1)
            .copied()
            .unwrap_or(self.definitions.len());
        start..end
    }

    /// The definitions of a file.
    fn file_definitions(&self, file: usize) -> &[Definition] {
        &self.definitions[self.ids_of_file(file)]
    }

    /// Every definition, with its id and its file.
    fn definitions_by_file(&self) -> impl Iterator<Item = (DefinitionId, usize, &Definition)> {
        self.definition_files
            .iter()
            .zip(&self.definitions)
            .enumerate()
            .map(|(id, (&file, definition))| (id, file, definition))
    }

    /// Get the id of a definition of a file, given by its index in the definitions of the file.
    fn id(&self, file: usize, index: Index) -> DefinitionId {
        self.first_definition[file] + index.get()
    }

    /// Get the class that a definition is in, by its id.
    fn class_of(&self, id: DefinitionId) -> Option<DefinitionId> {
        let class = self.definitions[id].class?;
        Some(self.id(self.definition_files[id], class))
    }

    /// Get the name in its module of the class that a definition is in.
    fn class_name(&self, id: DefinitionId) -> Option<&str> {
        let class = self.class_of(id)?;
        Some(&self.definitions[class].qualified_name)
    }

    /// Get the code of an owner of a file.
    fn code(&self, file: usize, owner: Owner) -> CodeId {
        match owner {
            None => file,
            Some(function) => self.function_code(self.id(file, function)),
        }
    }

    /// Get the code of a function, by its id.
    fn function_code(&self, function: DefinitionId) -> CodeId {
        self.files.len() + function
    }

    /// Check whether a dotted name is in a module of the project: whether a start of it, shorter than
    /// the whole, is the name of one.
    fn holds(&self, name: &str) -> bool {
        name.match_indices('.')
            .any(|(index, _)| self.files_by_name.contains_key(&name[..index]))
    }
}

/// Find the modules whose code runs whatever imports them, and split the roots into those that count
/// at once and those that count only once their module runs.
///
/// A module runs if an entry point names it, if it is a `__main__.py` or a script, or if a framework,
/// an option or an override makes one of its definitions used. A dunder, or a member that a base
/// class outside the project defines, is used only if its module runs.
fn reachable_modules(
    project: &Project,
    kept: &[(DefinitionId, Root)],
) -> (Reachable, Vec<DefinitionId>) {
    let mut is_root: Vec<bool> = (0..project.files.len())
        .map(|file| {
            project.facts[file].is_script
                || project.files[file]
                    .file_name()
                    .is_some_and(|name| name == "__main__.py")
        })
        .collect();
    let mut deferred: FxHashMap<usize, Vec<DefinitionId>> = FxHashMap::default();
    let mut now = Vec::new();
    for &(id, root) in kept {
        let file = project.definition_files[id];
        match root {
            Root::EntryPoint | Root::Framework | Root::Options | Root::Override => {
                is_root[file] = true;
                now.push(id);
            }
            Root::Dunder | Root::DummyVariable | Root::ExternalMember | Root::Registered => {
                deferred.entry(file).or_default().push(id);
            }
        }
    }
    let roots = (0..project.files.len())
        .filter(|&file| is_root[file])
        .collect();
    (Reachable { roots, deferred }, now)
}

/// Mark a definition used if it is used in another file of the same source. A link to a file is a
/// module of its own, with its own name, but deleting a definition from it deletes it from both.
fn share_used(project: &Project, used: &mut [bool]) {
    let mut by_source: FxHashMap<PathBuf, Vec<usize>> = FxHashMap::default();
    for (file, path) in project.files.iter().enumerate() {
        by_source.entry(resolve(path)).or_default().push(file);
    }
    for files in by_source.values().filter(|files| files.len() > 1) {
        // The files have the same source, so they have the same definitions in the same order.
        let starts: Vec<DefinitionId> = files
            .iter()
            .map(|&file| project.first_definition[file])
            .collect();
        for offset in 0..project.ids_of_file(files[0]).len() {
            if starts.iter().any(|start| used[start + offset]) {
                for start in &starts {
                    used[start + offset] = true;
                }
            }
        }
    }
}

/// Find the definition that stands for each definition of a function or method with `@overload`
/// stubs: the implementation after the stubs, or the first stub if there is none. Any other
/// definition stands for itself.
fn overload_groups(project: &Project) -> Vec<DefinitionId> {
    let mut group: Vec<DefinitionId> = (0..project.definitions.len()).collect();
    for file in 0..project.files.len() {
        let mut stubs: FxHashMap<&str, Vec<DefinitionId>> = FxHashMap::default();
        for id in project.ids_of_file(file) {
            let definition = &project.definitions[id];
            if !definition.kind.is_function() {
                continue;
            }
            let name = definition.qualified_name.as_str();
            if definition
                .decorators
                .iter()
                .any(|decorator| decorator.rsplit('.').next() == Some("overload"))
            {
                stubs.entry(name).or_default().push(id);
            } else if let Some(stubs) = stubs.remove(name) {
                for stub in stubs {
                    group[stub] = id;
                }
            }
        }
        for stubs in stubs.into_values() {
            for &stub in &stubs {
                group[stub] = stubs[0];
            }
        }
    }
    group
}

/// Mark the stubs and the implementation of an overloaded function used if one of them is used.
fn share_overloads(group: &[DefinitionId], used: &mut [bool]) {
    for (id, &representative) in group.iter().enumerate() {
        if used[id] {
            used[representative] = true;
        }
    }
    for (id, &representative) in group.iter().enumerate() {
        used[id] = used[representative];
    }
}

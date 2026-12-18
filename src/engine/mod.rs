//! The unused definitions of a Python project, which are those that nothing references.

mod cached;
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

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::cache::keys::{FileKeys, record_module_name};
use crate::classes::ClassHierarchy;
use crate::config::Config;
use crate::definitions::Definition;
use crate::discover::{PathPatterns, discover};
use crate::external::ExternalModules;
use crate::files::{FileFacts, analyze_files};
use crate::frameworks::{FrameworkRules, ProjectFile, Settings};
use crate::ignores::ignored_codes;
use crate::models::{Finding, Framework, Rule};
use crate::modules::{Directories, ModuleName, import_root, module_name, resolve, root_name};
use crate::names::Names as NameTable;
use crate::references::{FileReads, Index, ModulePattern, Owner};
use crate::resolver::Resolver;
use crate::symbols::ModuleSymbols;
use crate::timings::Timings;

use class_members::Classes;
use findings::{MODULE_LINE, findings, transitive_findings};
use graph::{Graph, Reachable};
use imports::{import_siblings, is_external, is_external_import, missing_packages, search_path};
use name_patterns::expand_name_patterns;
use reveals::Revealer;
use roots::{Root, entry_modules, find_roots};
use uses::{AllUses, Uses, find_uses};

/// The files that Python and its packaging tools run by their names: the one of a package that
/// `python -m` runs, and the build script of setuptools.
const RUN_FILES: [&str; 2] = ["__main__.py", "setup.py"];

/// A definition of the project, by its index among the definitions of every file in order.
type DefinitionId = usize;

/// The code of a module or of a function of the project: the code of each module by its file, then
/// that of each function by the number of files plus its definition.
type CodeId = usize;

/// The modules of the project, by the index of their file.
struct Project {
    /// The files that parse.
    files: Vec<Arc<Path>>,
    /// Each file, resolved: where it leads after its links.
    sources: Vec<PathBuf>,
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
    /// The names that the uses and the graph hold, and the names of the keys, numbered once for the
    /// check.
    table: Arc<NameTable>,
}

/// Find the unused definitions of a Python project, made up of the given files and directories, which
/// are those that nothing references.
///
/// Returns a finding for each unused definition, for each problem with an ignore comment, and for each
/// file that does not parse or path that cannot be read, sorted by path, line and column. Measures the
/// wall time of each phase in the timings.
///
/// With a cache, reads what it can of the last run from it, and writes what it found to it. The
/// findings are those of a check without a cache, always.
pub(crate) fn find_unused(
    options: &Config,
    paths: &[PathBuf],
    timings: &mut Timings,
    cache: Option<&Path>,
) -> Vec<Finding> {
    match cache {
        Some(cache) => cached::run(cache, options, paths, timings),
        None => check(options, paths, timings, false).findings,
    }
}

/// What a check finds, with what the cache keeps of it.
struct Check {
    findings: Vec<Finding>,
    /// The files of the project that parse, by their index.
    #[cfg_attr(not(test), expect(dead_code, reason = "only the tests read it"))]
    files: Vec<Arc<Path>>,
    /// The keys that the uses of each file read, by the index of the file.
    #[cfg_attr(not(test), expect(dead_code, reason = "only the tests read it"))]
    keys: FileKeys,
}

/// Check a project, as `find_unused` does without a cache, with the keys of the uses of each file
/// only if `record`.
fn check(options: &Config, paths: &[PathBuf], timings: &mut Timings, record: bool) -> Check {
    let discovery = discover(paths, options);
    let discovered: Vec<Arc<Path>> = discovery.files.into_iter().map(Arc::from).collect();
    timings.end("discovery");
    let analyzed = analyze_files(&discovered);
    timings.end("parse and walk");
    check_files(
        options,
        paths,
        timings,
        discovery.errors,
        &discovered,
        analyzed,
        None,
        record,
    )
}

/// Check a project of files that were found and analyzed, each in order, with the errors of finding
/// them, and with a cache if there is a session of it. The keys of the uses of each file are recorded
/// only if `record`, as a cache needs them.
fn check_files(
    options: &Config,
    paths: &[PathBuf],
    timings: &mut Timings,
    discovery_errors: Vec<Finding>,
    discovered: &[Arc<Path>],
    analyzed: impl IntoIterator<Item = Result<FileFacts, Finding>>,
    mut session: Option<&mut cached::Session>,
    record: bool,
) -> Check {
    let enabled: FxHashSet<Framework> = Framework::ALL
        .iter()
        .copied()
        .filter(|framework| options.frameworks.get(framework).copied().unwrap_or(true))
        .collect();

    let mut syntax_errors: FxHashMap<Arc<Path>, Finding> = FxHashMap::default();
    // The facts of a file are large, so their list is given its size at once.
    let mut files = Vec::with_capacity(discovered.len());
    let mut facts = Vec::with_capacity(discovered.len());
    for (path, result) in discovered.iter().zip(analyzed) {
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

    // Only a directory can have a namespace package under it. A hook of prek or pre-commit gives every
    // file of the project, and checking each directory against each of them takes quadratic time.
    let roots: Vec<PathBuf> = paths
        .iter()
        .map(|path| resolve(path))
        .filter(|root| root.is_dir())
        .collect();
    // Naming a module reads the directories above it, which takes most of the time of this phase.
    let directories = Directories::default();
    let mut names: Vec<ModuleName> = files
        .par_iter()
        .map(|path| module_name(path, &roots, &directories))
        .collect();
    let mut files_by_name: FxHashMap<String, Vec<usize>> = FxHashMap::default();
    for (index, name) in names.iter().enumerate() {
        files_by_name
            .entry(name.name.clone())
            .or_default()
            .push(index);
    }
    let project_root = resolve(&options.root);
    // Each file is resolved once, here, as it reads the links on the way to it.
    let sources: Vec<PathBuf> = files.par_iter().map(|path| resolve(path)).collect();
    let import_roots: Vec<PathBuf> = sources
        .iter()
        .zip(&names)
        .map(|(source, name)| import_root(source, name))
        .collect();
    let root_names: Vec<Option<String>> = import_roots
        .iter()
        .zip(&names)
        .map(|(import_root, name)| root_name(import_root, name, &project_root))
        .collect();
    for (index, root_name) in root_names.iter().enumerate() {
        names[index].root.clone_from(root_name);
        for other in root_name.iter().chain(&names[index].inner) {
            files_by_name.entry(other.clone()).or_default().push(index);
        }
    }
    if let Some(session) = session.as_deref_mut() {
        session.packages(directories.packages());
    }
    let (search, project_directories) =
        search_path(import_roots.clone(), options.python.as_deref());
    let modules = ExternalModules::new(search, project_directories);
    let mut external = match session.as_deref_mut() {
        Some(session) => session.externals(modules, import_roots),
        None => modules,
    };
    let mut siblings = match session.as_deref_mut() {
        Some(session) => import_siblings(
            &mut facts,
            &names,
            &files_by_name,
            &mut external,
            &mut |file, facts| session.keep_original(file, facts),
        ),
        None => import_siblings(
            &mut facts,
            &names,
            &files_by_name,
            &mut external,
            &mut |_, _| {},
        ),
    };
    timings.end("module names and sibling imports");

    // The lists are as long as the project is large, so they are given their size at once: a list that
    // grows holds up to twice what it needs.
    let count: usize = facts.iter().map(|facts| facts.definitions.len()).sum();
    let mut definitions = Vec::with_capacity(count);
    let mut definition_files = Vec::with_capacity(count);
    let mut first_definition = Vec::with_capacity(facts.len());
    for (index, file_facts) in facts.iter_mut().enumerate() {
        first_definition.push(definitions.len());
        let file_definitions = std::mem::take(&mut file_facts.definitions);
        definition_files.extend(std::iter::repeat_n(index, file_definitions.len()));
        definitions.extend(file_definitions);
    }
    let mut project = Project {
        files,
        sources,
        facts,
        names,
        root_names,
        files_by_name,
        definitions,
        definition_files,
        first_definition,
        table: session
            .as_deref()
            .map_or_else(Arc::default, |session| session.table.clone()),
    };
    let reused = session
        .as_deref_mut()
        .map_or_default(|session| session.plan(&mut project, &mut siblings, &mut external));
    // The reads that only the uses are found from are taken out of the facts, which are kept for the
    // whole check, so that those of each file are freed once its uses are found.
    let mut reads: Vec<FileReads> = project
        .facts
        .iter_mut()
        .map(|file_facts| std::mem::take(&mut file_facts.reads))
        .collect();

    let modules: Vec<Arc<ModuleSymbols>> = (0..project.files.len())
        .into_par_iter()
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
    let resolver = Resolver::new(
        modules,
        project.files_by_name.clone(),
        external,
        project.table.clone(),
    );
    let hierarchy = ClassHierarchy::new(resolver);
    // Without a cache, no unit records keys, so the caches keep none from the start.
    if !record {
        hierarchy.close_keys();
    }
    // The hierarchy resolves the bases of each class when first asked, so the time to do it lands in
    // whichever of the phases below asks first.
    timings.end("symbols and class hierarchy");
    let classes = Classes::new(&project, &hierarchy);
    // The cache keeps the reads as they were parsed.
    if let Some(session) = session.as_deref_mut() {
        for (file, file_reads) in reads.iter().enumerate() {
            if project.facts[file].references.has_name_patterns {
                session.keep_original_reads(file, file_reads);
            }
        }
    }
    expand_name_patterns(&mut reads, &project, &classes);
    timings.end("TypedDict and enum attributes, classes");

    let file_definitions: Vec<ProjectFile> = (0..project.files.len())
        .map(|index| ProjectFile {
            path: &project.files[index],
            definitions: project.file_definitions(index),
            positions: project.file_positions(index),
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
    let names = &*project.table;
    let (uses, keys, reads) = find_uses(
        &project,
        names,
        &classes,
        reads,
        &rules.typed_dict_reads(),
        reused,
        record,
    );
    // No unit records keys after the uses, so the caches forget the keys of their answers.
    hierarchy.close_keys();
    timings.end("uses");
    // The cache encodes and writes what it keeps of the files while the check goes on.
    let findings = std::thread::scope(|scope| {
        let (kept, ignored) = find_roots(&project, &hierarchy, options, &rules);
        timings.end("roots");
        // The roots keep the cores busy, and the reachability of the graph leaves most of them idle.
        let preparing = session.map(|session| {
            let (project, uses, keys) = (&project, &uses, &keys);
            scope.spawn(move || {
                session.prepare(project, uses, keys, reads);
                session
            })
        });

        let reveals = project
            .facts
            .iter()
            .any(|file_facts| !file_facts.reveal_comments.is_empty());
        // With `strict-entry-points`, only the modules that are reached from the roots run, and a
        // definition counts as used whatever references it only once its module runs.
        let reachable = options
            .strict_entry_points
            .then(|| reachable_modules(&project, options, &rules, &kept));
        let only_reachable = reachable.is_some();
        let kept_now: Vec<DefinitionId> = match reachable {
            Some(_) => Vec::new(),
            None => kept.iter().map(|(id, _)| *id).collect(),
        };
        let mut graph = Graph::new(&project, &uses, &classes, names, reveals, reachable);

        // An ignore comment is needed for a module that does not run without it, or for a definition that
        // is unused without it. Such a module then runs, such a definition is used, and so is what they
        // use.
        graph.use_definitions(kept_now);
        let needed_modules: Vec<usize> = (0..project.files.len())
            .filter(|&file| {
                only_reachable
                    && !graph.is_live(file)
                    && ignored_codes(&project.facts[file].ignore_comments)
                        .contains(&(MODULE_LINE, Rule::UnusedModule.name()))
            })
            .collect();
        graph.run_modules(needed_modules.iter().copied());
        let kept_used = graph.use_definitions([]);
        let needed: Vec<DefinitionId> = ignored.into_iter().filter(|id| !kept_used[*id]).collect();
        let mut all_used = graph.use_definitions(needed.iter().copied());
        share_used(&project, &mut all_used);
        let overloads = overload_groups(&project);
        share_overloads(&overloads, &mut all_used);
        let unused: Vec<DefinitionId> = (0..project.definitions.len())
            .filter(|id| !all_used[*id])
            .collect();
        let unused_modules: Vec<usize> = (0..project.files.len())
            .filter(|&file| only_reachable && !graph.is_live(file))
            .collect();
        timings.end("graph reachability");
        let is_transitive = transitive_findings(&project, &graph, &unused, &unused_modules);
        timings.end("transitive findings");

        let revealer =
            reveals.then(|| Revealer::new(&project, &graph, &all_used, &rules, &kept, &needed));
        let missing = missing_packages(&project, hierarchy.resolver());
        let (findings, anchors): (Vec<Finding>, Vec<Option<(usize, usize)>>) = findings(
            &project,
            &missing,
            discovered,
            &syntax_errors,
            &all_used,
            &needed,
            &needed_modules,
            &unused_modules,
            &is_transitive,
            &overloads,
            revealer.as_ref(),
        )
        .into_iter()
        .unzip();
        if let Some(preparing) = preparing {
            let session = preparing
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            session.finish(&project, &keys, &hierarchy, &findings, &anchors);
        }
        let findings = with_discovery_errors(findings, discovery_errors);
        timings.end("findings");
        std::mem::forget(graph);
        findings
    });
    let files = project.files.clone();

    // The command exits after the check, and the system frees its memory at once, which is faster than
    // dropping the many small parts of these one by one, as clang does too. A caller that checks many
    // times in one process would need them dropped.
    std::mem::forget(rules);
    std::mem::forget(file_definitions);
    std::mem::forget(uses);
    std::mem::forget(classes);
    std::mem::forget(hierarchy);
    std::mem::forget(project);

    Check {
        findings,
        files,
        keys,
    }
}

/// Add the errors of finding the files to the findings, in order.
fn with_discovery_errors(mut findings: Vec<Finding>, errors: Vec<Finding>) -> Vec<Finding> {
    if !errors.is_empty() {
        findings.extend(errors);
        findings.sort_by(|left, right| {
            (&left.path, left.line, left.column).cmp(&(&right.path, right.line, right.column))
        });
    }
    findings
}

impl Project {
    /// Check whether a module is named by a pattern, by its name or by its name from the project root,
    /// given by the literal parts of the pattern, as `ModulePattern` holds them.
    fn matches_pattern(&self, file: usize, parts: &[impl AsRef<str>]) -> bool {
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

    /// The line and column of the name of a definition.
    fn position(&self, id: DefinitionId) -> (u32, u32) {
        let file = self.definition_files[id];
        self.facts[file].positions[id - self.first_definition[file]]
    }

    /// The line and column of the name of each definition of a file.
    fn file_positions(&self, file: usize) -> &[(u32, u32)] {
        &self.facts[file].positions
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
        name.match_indices('.').any(|(index, _)| {
            record_module_name(&*self.table, &name[..index]);
            self.files_by_name.contains_key(&name[..index])
        })
    }
}

/// Find the modules whose code runs whatever imports them, and the roots that count once their
/// module runs, which are all of them.
///
/// A module runs if the patterns of `extra-entry-points` match it, if an entry point names it, if it is a
/// `__main__.py` or a `setup.py`, or if a framework runs it by itself.
fn reachable_modules(
    project: &Project,
    options: &Config,
    rules: &FrameworkRules,
    kept: &[(DefinitionId, Root)],
) -> Reachable {
    let patterns = PathPatterns::new(&options.extra_entry_points, &options.root);
    let mut is_root: Vec<bool> = (0..project.files.len())
        .map(|file| {
            let path = &project.files[file];
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| RUN_FILES.contains(&name))
                || rules.runs(file)
                || patterns.matches(path)
        })
        .collect();
    for file in entry_modules(project, options) {
        is_root[file] = true;
    }
    let mut deferred: FxHashMap<usize, Vec<DefinitionId>> = FxHashMap::default();
    for &(id, _) in kept {
        deferred
            .entry(project.definition_files[id])
            .or_default()
            .push(id);
    }
    let roots = (0..project.files.len())
        .filter(|&file| is_root[file])
        .collect();
    Reachable { roots, deferred }
}

/// Mark a definition used if it is used in another file of the same source. A link to a file is a
/// module of its own, with its own name, but deleting a definition from it deletes it from both.
fn share_used(project: &Project, used: &mut [bool]) {
    let mut by_source: FxHashMap<&Path, Vec<usize>> = FxHashMap::default();
    for (file, source) in project.sources.iter().enumerate() {
        by_source.entry(source.as_path()).or_default().push(file);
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

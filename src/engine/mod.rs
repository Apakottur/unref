//! The unused definitions of a Python project, which are those that nothing references.

mod cached;
mod class_members;
mod findings;
mod graph;
mod ids;
mod imports;
mod name_patterns;
mod occurrences;
mod reveals;
mod roots;
mod uses;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::cache::{Cache, Table, schedule};
use crate::classes::ClassHierarchy;
use crate::config::Config;
use crate::definitions::Definition;
use crate::discover::{PathPatterns, discover};
use crate::external::ExternalModules;
use crate::files::{FileFacts, analyze_files};
use crate::frameworks::{FrameworkRules, ProjectFile, Settings};
use crate::ignores::ignored_codes;
use crate::models::{Finding, Framework, Rule};
use crate::modules::{
    Directories, ModuleFiles, ModuleName, import_root, module_name, resolve, root_name,
};
use crate::references::{Index, LazyReads, Owner};
use crate::resolver::Resolver;
use crate::symbols::ModuleSymbols;
use crate::timings::Timings;

use class_members::{Classes, Inheritance};
use findings::{MODULE_LINE, findings, transitive_findings};
use graph::{Graph, Reachable};
pub(crate) use ids::FileId;
use ids::{CodeId, DefinitionId};
use imports::{import_siblings, is_external, is_external_import, missing_packages, search_path};
use name_patterns::expand_name_patterns;
use reveals::Revealer;
use roots::{Root, entry_modules, find_roots};
use uses::{AllUses, Uses, find_uses};

/// The files that Python and its packaging tools run by their names: the one of a package that
/// `python -m` runs, and the build script of setuptools.
const RUN_FILES: [&str; 2] = ["__main__.py", "setup.py"];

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
    /// The files of each module name, shared with the resolver.
    files_by_name: Arc<ModuleFiles>,
    /// The definitions of every file, in order.
    definitions: Vec<Definition>,
    /// The file of each definition.
    definition_files: Vec<FileId>,
    /// The first definition of each file.
    first_definition: Vec<usize>,
}

/// Find the unused definitions of a Python project, made up of the given files and directories, which
/// are those that nothing references.
///
/// Returns a finding for each unused definition, for each problem with an ignore comment, and for each
/// file that does not parse or path that cannot be read, sorted by path, line and column. Measures the
/// wall time of each phase in the timings. `exits` tells that the process exits after the check, which
/// then does not free its memory.
pub(crate) fn find_unused(
    options: &Config,
    paths: &[PathBuf],
    timings: &mut Timings,
    exits: bool,
) -> Vec<Finding> {
    // Write the cache while the check continues, but finish every write before returning.
    let (findings, background) =
        rayon::scope(|writes| check(options, paths, timings, exits, writes));
    // The writes overlap the other phases. Only the wait at the end adds to the total.
    if background {
        timings.end("wait for cache writes");
    }
    findings
}

fn check(
    options: &Config,
    paths: &[PathBuf],
    timings: &mut Timings,
    exits: bool,
    writes: &rayon::Scope<'_>,
) -> (Vec<Finding>, bool) {
    let enabled: FxHashSet<Framework> = Framework::ALL
        .iter()
        .copied()
        .filter(|framework| options.frameworks.get(framework).copied().unwrap_or(true))
        .collect();

    let cache = options.cache_dir.as_deref().and_then(Cache::open);
    let discovery = discover(paths, options, cache.as_ref());
    // Walking a directory already followed its links. Only files given directly may still
    // need resolving, which a pre-commit hook can give by the thousands.
    let (discovered, all_sources): (Vec<Arc<Path>>, Vec<PathBuf>) = discovery
        .files
        .into_par_iter()
        .map(|(path, source)| {
            let source = source.unwrap_or_else(|| resolve(&path));
            (path, source)
        })
        .unzip();
    timings.end("discovery");
    timings.note(concat!("unref ", env!("CARGO_PKG_VERSION")));
    timings.note(format!("threads: {}", rayon::current_num_threads()));
    timings.note(format!("files: {}", discovered.len()));
    // Only a directory can have a namespace package under it. A hook of prek or pre-commit gives every
    // file of the project, and checking each directory against each of them takes quadratic time.
    let roots: Vec<PathBuf> = paths
        .iter()
        .filter(|root| root.is_dir())
        .map(|path| resolve(path))
        .collect();
    let entry = cache
        .as_ref()
        .filter(|_| discovery.errors.is_empty())
        .and_then(|cache| cached::entry(cache, options));
    if cache.is_none() {
        timings.note("no cache");
    }
    let (mut keys, cached_findings) = match (&cache, &entry) {
        (Some(cache), Some(entry)) => {
            cached::read(entry, cache, &roots, &discovered, &all_sources, timings)
        }
        _ => Default::default(),
    };
    if let Some(findings) = cached_findings {
        if let Some(cache) = cache {
            cache.save();
        }
        timings.end("cached findings");
        return (findings, false);
    }
    let (mut parsed, syntax_errors) =
        parse_files(&discovered, all_sources, cache.as_ref(), &mut keys.current);
    let before = cache.as_ref().map_or_else(FxHashMap::default, |cache| {
        cached::facts_before(cache, &discovered, &keys)
    });
    timings.end("parse and walk");
    let background = cache.is_some() && rayon::current_num_threads() > 1;
    let externals = cache.as_ref().map(|cache| cache.externals.clone());
    let contents = cache.as_ref().map(|cache| cache.contents.clone());
    if let Some(cache) = cache {
        schedule(writes, move || cache.save());
        if !background {
            timings.end("write sources to the cache");
        }
    }

    let NamedModules {
        names,
        files_by_name,
        external,
        siblings,
    } = name_modules(options, &roots, &mut parsed, externals.clone());
    timings.end("module names and sibling imports");

    // The reads that only the uses are found from are taken out of the facts, which are kept for the
    // whole check, so that those of each file are freed once its uses are found.
    let mut reads: Vec<LazyReads> = parsed
        .facts
        .iter_mut()
        .map(|file_facts| std::mem::take(&mut file_facts.reads))
        .collect();
    let project = Project::new(parsed, names, files_by_name);

    let resolver = Resolver::new(
        module_symbols(&project),
        project.files_by_name.clone(),
        external,
    );
    let hierarchy = ClassHierarchy::new(resolver);
    timings.end("symbols");
    let file_definitions = project_files(&project);
    let sphinx_configuration: Option<FxHashSet<PathBuf>> = options
        .sphinx_configuration
        .as_ref()
        .map(|files| files.iter().map(|file| resolve(file)).collect());
    let django_settings: FxHashSet<PathBuf> = options
        .django_settings
        .iter()
        .map(|file| resolve(file))
        .collect();
    let inheritance = Inheritance::new(&project, &hierarchy);
    timings.end("class hierarchy");
    // The frameworks do not need the members of the classes, and neither keeps every thread busy.
    let (classes, rules) = rayon::join(
        || {
            let classes = Classes::new(&project, &hierarchy, inheritance);
            expand_name_patterns(&mut reads, &project, &classes);
            classes
        },
        || {
            FrameworkRules::new(
                &enabled,
                &file_definitions,
                &project.names,
                &hierarchy,
                &Settings {
                    sphinx_configuration: sphinx_configuration.as_ref(),
                    django_setting_files: &django_settings,
                    django_setting_modules: &options.pytest_django_settings,
                },
            )
        },
    );
    timings.end("class members and framework rules");
    let reveals = project
        .facts
        .iter()
        .any(|facts| !facts.reveal_comments.is_empty());
    let framework_reads = rules.typed_dict_reads();
    // Hash sets decoded from the cache can iterate in another order, changing the
    // first chain that explains a revealed usage.
    let snapshot = entry.as_ref().filter(|_| !reveals).and_then(|entry| {
        let sources = discovered
            .iter()
            .zip(&keys.current)
            .filter_map(|(path, &key)| (!syntax_errors.contains_key(path)).then_some(key));
        cached::CachedUses::new(
            entry,
            &project,
            &siblings,
            &framework_reads,
            sources,
            contents?,
            before,
        )
    });
    let (uses, reused) = find_uses(
        &project,
        &classes,
        reads,
        &framework_reads,
        snapshot,
        writes,
    );
    timings.end(if reused.is_some() {
        "cached uses"
    } else {
        "uses"
    });
    let (kept, ignored) = find_roots(&project, &hierarchy, options, &rules);
    timings.end("roots");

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
    let (mut graph, (missing, overloads)) = rayon::join(
        || Graph::new(&project, &uses, classes, reveals, reachable),
        || {
            rayon::join(
                || missing_packages(&project, hierarchy.resolver()),
                || overload_groups(&project),
            )
        },
    );

    let reached = follow_roots(
        &project,
        &mut graph,
        kept_now,
        ignored,
        overloads,
        only_reachable,
    );
    timings.end("graph reachability");
    let is_transitive =
        transitive_findings(&project, &graph, &reached.unused, &reached.unused_modules);
    timings.end("transitive findings");

    let revealer = reveals.then(|| {
        Revealer::new(
            &project,
            &graph,
            &reached.used,
            &rules,
            &kept,
            &reached.needed,
        )
    });
    let mut findings = findings(
        &project,
        &missing,
        &discovered,
        &syntax_errors,
        &reached,
        &is_transitive,
        revealer.as_ref(),
    );
    if !discovery.errors.is_empty() {
        findings.extend(discovery.errors);
        findings.sort_by(|left, right| {
            (&left.path, left.line, left.column).cmp(&(&right.path, right.line, right.column))
        });
    }
    timings.end("findings");
    if let Some(externals) = externals {
        schedule(writes, move || externals.save());
    }
    if let Some(entry) = entry
        && !syntax_errors
            .values()
            .any(|error| error.code == Rule::IoError)
    {
        let mut external = hierarchy.resolver().external_inputs();
        if let Some(previous) = reused {
            external.include(previous);
        }
        cached::write(
            &entry,
            keys.current,
            &discovered,
            &project,
            external,
            &findings,
        );
        timings.end("write findings to the cache");
    }

    release(graph, exits);
    release(rules, exits);
    release(file_definitions, exits);
    release(uses, exits);
    release(hierarchy, exits);
    release(project, exits);

    (findings, background)
}

/// The files that parse, each with what it leads to after its links and with its facts.
struct Parsed {
    files: Vec<Arc<Path>>,
    sources: Vec<PathBuf>,
    facts: Vec<FileFacts>,
}

/// Get the facts of the files that parse, and the findings of the others.
fn parse_files(
    discovered: &[Arc<Path>],
    discovered_sources: Vec<PathBuf>,
    cache: Option<&Cache>,
    keys: &mut Vec<u64>,
) -> (Parsed, FxHashMap<Arc<Path>, Finding>) {
    let mut syntax_errors: FxHashMap<Arc<Path>, Finding> = FxHashMap::default();
    let mut files = Vec::new();
    let mut facts = Vec::new();
    let mut sources = Vec::new();
    let results = analyze_files(discovered, cache, keys);
    for ((path, source), result) in discovered.iter().zip(discovered_sources).zip(results) {
        match result {
            Ok(file_facts) => {
                files.push(path.clone());
                sources.push(source);
                facts.push(file_facts);
            }
            Err(finding) => {
                syntax_errors.insert(path.clone(), finding);
            }
        }
    }
    let parsed = Parsed {
        files,
        sources,
        facts,
    };
    (parsed, syntax_errors)
}

/// The names of the modules of a project, with where its imports are looked for.
struct NamedModules {
    /// The module name of each file.
    names: Vec<ModuleName>,
    files_by_name: ModuleFiles,
    external: ExternalModules,
    /// The files whose imports of the modules next to them may have been rewritten.
    siblings: FxHashSet<FileId>,
}

/// Name the module of each file, and rewrite the imports of the modules that are next to a script.
fn name_modules(
    options: &Config,
    roots: &[PathBuf],
    parsed: &mut Parsed,
    externals: Option<Arc<Table>>,
) -> NamedModules {
    // Naming a module reads the directories above it, which takes most of the time of this phase.
    let directories = Directories::default();
    let mut names: Vec<ModuleName> = parsed
        .files
        .par_iter()
        .map(|path| module_name(path, roots, &directories))
        .collect();
    let mut files_by_name = ModuleFiles::default();
    for (index, name) in names.iter().enumerate() {
        files_by_name.insert(&name.name, FileId::new(index));
    }
    let project_root = resolve(&options.root);
    let import_roots: Vec<PathBuf> = parsed
        .sources
        .iter()
        .zip(&names)
        .map(|(source, name)| import_root(source, name))
        .collect();
    for (index, (import_root, name)) in import_roots.iter().zip(&mut names).enumerate() {
        name.root = root_name(import_root, name, &project_root);
        for other in name.root.iter().chain(&name.inner) {
            files_by_name.insert(other, FileId::new(index));
        }
    }
    let (search_path, project_directories) = search_path(
        import_roots,
        options.python.as_deref(),
        &options.working_directory,
    );
    let mut external = ExternalModules::new(search_path, project_directories, externals);
    let siblings = import_siblings(&mut parsed.facts, &names, &files_by_name, &mut external);
    NamedModules {
        names,
        files_by_name,
        external,
        siblings,
    }
}

/// Get what each module defines and binds, for the resolver.
fn module_symbols(project: &Project) -> Vec<Arc<ModuleSymbols>> {
    (0..project.files.len())
        .into_par_iter()
        .map(FileId::new)
        .map(|index| {
            let file_facts = &project.facts[index.get()];
            Arc::new(ModuleSymbols::of(
                project.files[index.get()].clone(),
                project.names[index.get()].clone(),
                project.file_definitions(index),
                &file_facts.references,
                file_facts.lazy.clone(),
            ))
        })
        .collect()
}

/// Get the files of a project as the frameworks see them.
fn project_files(project: &Project) -> Vec<ProjectFile<'_>> {
    (0..project.files.len())
        .map(FileId::new)
        .map(|index| ProjectFile {
            path: &project.files[index.get()],
            source: &project.sources[index.get()],
            definitions: project.file_definitions(index),
            references: &project.facts[index.get()].references,
            hints: &project.facts[index.get()].hints,
        })
        .collect()
}

/// What is used once the roots run, and the ignore comments that it needs.
struct Reached {
    /// Whether each definition is used.
    used: Vec<bool>,
    /// The definitions that are not used.
    unused: Vec<DefinitionId>,
    /// The definitions that are only used because of an ignore comment.
    needed: Vec<DefinitionId>,
    /// The modules that only run because of an ignore comment, in order.
    needed_modules: Vec<FileId>,
    /// The modules that do not run, in order.
    unused_modules: Vec<FileId>,
    /// The definition that stands for each definition, as `overload_groups` finds them.
    overloads: Vec<DefinitionId>,
}

/// Follow what the kept definitions use, then what the ignored modules and definitions do.
fn follow_roots(
    project: &Project,
    graph: &mut Graph,
    kept: Vec<DefinitionId>,
    ignored: Vec<DefinitionId>,
    overloads: Vec<DefinitionId>,
    only_reachable: bool,
) -> Reached {
    // An ignore comment is needed for a module that does not run without it, or for a definition that
    // is unused without it. Such a module then runs, such a definition is used, and so is what they
    // use.
    graph.use_definitions(kept);
    let needed_modules: Vec<FileId> = (0..project.files.len())
        .map(FileId::new)
        .filter(|&file| {
            only_reachable
                && !graph.is_live(file)
                && ignored_codes(&project.facts[file.get()].ignore_comments)
                    .contains(&(MODULE_LINE, Rule::UnusedModule.name()))
        })
        .collect();
    graph.run_modules(needed_modules.iter().copied());
    let kept_used = graph.use_definitions([]);
    let needed: Vec<DefinitionId> = ignored
        .into_iter()
        .filter(|id| !kept_used[id.get()])
        .collect();
    let mut used = graph.use_definitions(needed.iter().copied());
    share_used(project, &mut used);
    share_overloads(&overloads, &mut used);
    let unused: Vec<DefinitionId> = (0..project.definitions.len())
        .map(DefinitionId::new)
        .filter(|id| !used[id.get()])
        .collect();
    let unused_modules: Vec<FileId> = (0..project.files.len())
        .map(FileId::new)
        .filter(|&file| only_reachable && !graph.is_live(file))
        .collect();
    Reached {
        used,
        unused,
        needed,
        needed_modules,
        unused_modules,
        overloads,
    }
}

/// Drop a part of the check, unless the process exits after it. The system then frees its memory at
/// once, which is faster than dropping its many small parts one by one, as clang does too.
fn release<T>(part: T, exits: bool) {
    if exits {
        std::mem::forget(part);
    }
}

impl Project {
    /// Make a project of the files that parse. Moves their definitions out of their facts.
    fn new(mut parsed: Parsed, names: Vec<ModuleName>, files_by_name: ModuleFiles) -> Self {
        // The lists are as long as the project is large, so they are given their size at once: a list
        // that grows holds up to twice what it needs.
        let count: usize = parsed
            .facts
            .iter()
            .map(|facts| facts.definitions.len())
            .sum();
        let mut definitions = Vec::with_capacity(count);
        let mut definition_files = Vec::with_capacity(count);
        let mut first_definition = Vec::with_capacity(parsed.facts.len());
        for (index, file_facts) in parsed.facts.iter_mut().enumerate() {
            first_definition.push(definitions.len());
            let file_definitions = std::mem::take(&mut file_facts.definitions);
            definition_files.extend(std::iter::repeat_n(
                FileId::new(index),
                file_definitions.len(),
            ));
            definitions.extend(file_definitions);
        }
        Self {
            files: parsed.files,
            sources: parsed.sources,
            facts: parsed.facts,
            names,
            files_by_name: Arc::new(files_by_name),
            definitions,
            definition_files,
            first_definition,
        }
    }

    /// The contiguous storage occupied by a file, including empty files.
    fn definition_range(&self, file: FileId) -> std::ops::Range<usize> {
        let start = self.first_definition[file.get()];
        let end = self
            .first_definition
            .get(file.get() + 1)
            .copied()
            .unwrap_or(self.definitions.len());
        start..end
    }

    /// The definitions of a file, by their global ids.
    fn ids_of_file(&self, file: FileId) -> impl ExactSizeIterator<Item = DefinitionId> + use<> {
        self.definition_range(file).map(DefinitionId::new)
    }

    /// The definitions of a file.
    fn file_definitions(&self, file: FileId) -> &[Definition] {
        &self.definitions[self.definition_range(file)]
    }

    /// Every definition, with its id and its file.
    fn definitions_by_file(&self) -> impl Iterator<Item = (DefinitionId, FileId, &Definition)> {
        self.definition_files
            .iter()
            .zip(&self.definitions)
            .enumerate()
            .map(|(id, (&file, definition))| (DefinitionId::new(id), file, definition))
    }

    /// Get the id of a definition of a file, given by its index in the definitions of the file.
    fn id(&self, file: FileId, index: Index) -> DefinitionId {
        DefinitionId::new(self.first_definition[file.get()] + index.get())
    }

    /// Restore a cached file/local pair, rejecting a missing file or definition.
    fn restored_id(&self, file: FileId, index: usize) -> Option<DefinitionId> {
        self.first_definition.get(file.get())?;
        (index < self.definition_range(file).len()).then(|| self.id(file, Index::new(index)))
    }

    /// Get the class that a definition is in, by its id.
    fn class_of(&self, id: DefinitionId) -> Option<DefinitionId> {
        let class = self.definitions[id.get()].class?;
        Some(self.id(self.definition_files[id.get()], class))
    }

    /// Get the name in its module of the class that a definition is in.
    fn class_name(&self, id: DefinitionId) -> Option<&str> {
        let class = self.class_of(id)?;
        Some(&self.definitions[class.get()].qualified_name)
    }

    /// Get the code of an owner of a file.
    fn code(&self, file: FileId, owner: Owner) -> CodeId {
        match owner {
            None => self.module_code(file),
            Some(function) => self.function_code(self.id(file, function)),
        }
    }

    /// The number of slots needed to index all module and function code.
    fn code_count(&self) -> usize {
        self.files.len() + self.definitions.len()
    }

    /// Get the code of a function, by its id.
    fn function_code(&self, function: DefinitionId) -> CodeId {
        CodeId::new(self.files.len() + function.get())
    }

    /// The code run when a module is imported.
    fn module_code(&self, file: FileId) -> CodeId {
        debug_assert!(file.get() < self.files.len());
        CodeId::new(file.get())
    }

    /// The position of a global definition within its file.
    fn local_index(&self, id: DefinitionId) -> Index {
        Index::new(id.get() - self.first_definition[self.definition_files[id.get()].get()])
    }

    /// The definition whose code this is, or None for module code.
    fn function_of(&self, code: CodeId) -> Option<DefinitionId> {
        code.get()
            .checked_sub(self.files.len())
            .map(DefinitionId::new)
    }

    /// The file containing module or function code.
    fn file_of_code(&self, code: CodeId) -> FileId {
        self.function_of(code).map_or_else(
            || FileId::new(code.get()),
            |id| self.definition_files[id.get()],
        )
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
        .map(FileId::new)
        .map(|file| {
            let path = &project.files[file.get()];
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| RUN_FILES.contains(&name))
                || rules.runs(file.get())
                || patterns.matches(&project.sources[file.get()])
        })
        .collect();
    for file in entry_modules(project, options) {
        is_root[file.get()] = true;
    }
    let mut deferred: FxHashMap<FileId, Vec<DefinitionId>> = FxHashMap::default();
    for &(id, _) in kept {
        deferred
            .entry(project.definition_files[id.get()])
            .or_default()
            .push(id);
    }
    let roots = (0..project.files.len())
        .map(FileId::new)
        .filter(|&file| is_root[file.get()])
        .collect();
    Reachable { roots, deferred }
}

/// Mark a definition used if it is used in another file of the same source. A link to a file is a
/// module of its own, with its own name, but deleting a definition from it deletes it from both.
fn share_used(project: &Project, used: &mut [bool]) {
    let mut by_source: FxHashMap<&Path, Vec<FileId>> = FxHashMap::default();
    for (file, source) in project.sources.iter().enumerate() {
        let file = FileId::new(file);
        by_source.entry(source.as_path()).or_default().push(file);
    }
    for files in by_source.values().filter(|files| files.len() > 1) {
        // The files have the same source, so they have the same definitions in the same order.
        for offset in 0..project.ids_of_file(files[0]).len() {
            let index = Index::new(offset);
            if files
                .iter()
                .any(|&file| used[project.id(file, index).get()])
            {
                for &file in files {
                    used[project.id(file, index).get()] = true;
                }
            }
        }
    }
}

/// Find the definition that stands for each definition of a function or method with `@overload`
/// stubs: the implementation after the stubs, or the first stub if there is none. Any other
/// definition stands for itself.
fn overload_groups(project: &Project) -> Vec<DefinitionId> {
    let mut group: Vec<DefinitionId> = (0..project.definitions.len())
        .map(DefinitionId::new)
        .collect();
    for file in (0..project.files.len()).map(FileId::new) {
        let mut stubs: FxHashMap<&str, Vec<DefinitionId>> = FxHashMap::default();
        for id in project.ids_of_file(file) {
            let definition = &project.definitions[id.get()];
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
                    group[stub.get()] = id;
                }
            }
        }
        for stubs in stubs.into_values() {
            for &stub in &stubs {
                group[stub.get()] = stubs[0];
            }
        }
    }
    group
}

/// Mark the stubs and the implementation of an overloaded function used if one of them is used.
fn share_overloads(group: &[DefinitionId], used: &mut [bool]) {
    for (id, &representative) in group.iter().enumerate() {
        if used[id] {
            used[representative.get()] = true;
        }
    }
    for (id, &representative) in group.iter().enumerate() {
        used[id] = used[representative.get()];
    }
}

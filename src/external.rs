//! The modules that are imported from outside the project, and the environments they are found in.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use std::sync::Mutex;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::definitions::Definition;
use crate::files::analyze_symbols;
use crate::modules::{ModuleName, resolve};
use crate::references::{Binding, References};
use crate::symbols::ModuleSymbols;
use crate::sync::lock;

/// The suffixes of compiled modules, besides those with a tag such as `.cpython-313-x86_64-linux-gnu.so`.
const EXTENSION_SUFFIXES: [&str; 2] = ["so", "pyd"];

/// Where a module is found: its file, if it has one, and whether it is a package.
pub(crate) type Located = Option<(Option<PathBuf>, bool)>;

/// The source file of a module, with whether the module is a package.
type Source = (Arc<Path>, bool);

/// A module outside the project, whose symbols are read from its source once.
pub(crate) struct ExternalModule {
    /// The source to read, or None for a module without one, such as a compiled module.
    source: Option<Source>,
    symbols: OnceLock<Option<Arc<ModuleSymbols>>>,
}

impl ExternalModule {
    /// Get the symbols of the module, by its dotted name, or None if it has no source or does not
    /// parse. The first thread that asks reads the source, and the others wait for it: reading it in
    /// each of them takes as much time and memory again, and a generated module can be megabytes.
    pub(crate) fn symbols(
        &self,
        name: &str,
        records: Option<&ExternalRecords>,
    ) -> Option<Arc<ModuleSymbols>> {
        let read = || {
            let (file, is_package) = self.source.clone()?;
            read_source(name, file, is_package, records).map(Arc::new)
        };
        self.symbols.get_or_init(read).clone()
    }
}

/// The modules that are imported from outside the project.
///
/// A module is found on a search path the way Python finds it, and read from its source, but it is
/// never imported: its code does not run. A module without a Python source, such as a builtin or a
/// compiled module, is not read.
pub(crate) struct ExternalModules {
    /// The directories that modules are imported from, in order.
    search_path: Vec<PathBuf>,
    /// How many of the first directories of the search path are those of the project.
    project_directories: usize,
    modules: FxHashMap<String, Arc<ExternalModule>>,
    found: FxHashMap<String, Located>,
    /// The entries of each directory that was looked in, each with whether it is a directory.
    /// Each with the stamp of the directory, taken before it was listed, so that an entry added while
    /// it is listed changes a stamp that the cache kept.
    listings: FxHashMap<PathBuf, (Option<FileStamp>, FxHashMap<OsString, bool>)>,
    /// What the cache keeps of the modules that were read, if there is a cache.
    records: Option<Arc<ExternalRecords>>,
    /// Each top-level name that was looked for in the directories of the project, with whether it was
    /// found there.
    in_project: FxHashMap<String, bool>,
}

/// The size, modification time and identity of a file.
pub(crate) type FileStamp = (u64, u64, u64);

/// The size, modification time and identity of a file, as `file_stamp` and `file_identity` give them.
pub(crate) fn project_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let nanoseconds = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((
        metadata.len(),
        u64::try_from(nanoseconds).ok()?,
        file_identity(&metadata),
    ))
}

/// A hash of the inode and the change time of a file, which a write or rename that keeps its size
/// and modification time still changes, or 0 where the system has neither.
fn file_identity(metadata: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::hash::Hasher as _;
        use std::os::unix::fs::MetadataExt;
        let mut hasher = twox_hash::XxHash3_64::new();
        hasher.write(&metadata.dev().to_le_bytes());
        hasher.write(&metadata.ino().to_le_bytes());
        hasher.write(&metadata.ctime().to_le_bytes());
        hasher.write(&metadata.ctime_nsec().to_le_bytes());
        hasher.finish()
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0
    }
}

/// The size and modification time of a file, in nanoseconds since the epoch, if it has them.
pub(crate) fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let nanoseconds = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((metadata.len(), u64::try_from(nanoseconds).ok()?))
}

/// The symbols of modules outside the project that the cache kept, by the path of their source, and
/// those that this run read, for the cache to keep.
///
/// A record is what `read_source` reads of a module, as `postcard` of `ExternalFacts`, and holds for as
/// long as the size and modification time of the source are those that it was read with.
#[derive(Default)]
pub(crate) struct ExternalRecords {
    /// The records of the cache, each with the size and modification time of its source.
    stored: FxHashMap<PathBuf, (FileStamp, Vec<u8>)>,
    /// The sources that this run read whose records held, and those that it read again or anew.
    read: Mutex<(FxHashSet<PathBuf>, Vec<ExternalRecord>)>,
}

/// A record of a module outside the project: its source, with the size and modification time that it
/// was read with, and the record.
pub(crate) type ExternalRecord = (PathBuf, FileStamp, Vec<u8>);

/// What the cache keeps of a module outside the project: what `ModuleSymbols::of` takes, or None if it
/// does not parse.
#[derive(Serialize, Deserialize)]
struct ExternalFacts {
    definitions: Vec<Definition>,
    references: References,
    lazy: FxHashMap<String, Vec<Binding>>,
}

impl ExternalFacts {
    /// Read the facts of a module outside the project from its source, or None if it does not parse.
    fn read(file: &Path) -> Option<Self> {
        analyze_symbols(file).map(|facts| Self {
            definitions: facts.definitions,
            references: facts.references,
            lazy: Arc::unwrap_or_clone(facts.lazy),
        })
    }
}

impl ExternalRecords {
    /// Keep the records of the cache.
    pub(crate) fn new(stored: FxHashMap<PathBuf, (FileStamp, Vec<u8>)>) -> Self {
        Self {
            stored,
            read: Mutex::default(),
        }
    }

    /// The sources whose records held, and those that were read anew with their records.
    pub(crate) fn take_read(&self) -> (FxHashSet<PathBuf>, Vec<ExternalRecord>) {
        std::mem::take(&mut *lock(&self.read))
    }

    /// Read what `ModuleSymbols::of` takes of a source, from its record if it holds, and else from the
    /// source, keeping a record of it.
    fn facts(&self, file: &Arc<Path>) -> Option<ExternalFacts> {
        let stamp = project_stamp(file);
        if let Some(stamp) = stamp
            && let Some((stored, bytes)) = self.stored.get(&**file)
            && *stored == stamp
            && let Ok(facts) = postcard::from_bytes::<Option<ExternalFacts>>(bytes)
        {
            lock(&self.read).0.insert(file.to_path_buf());
            return facts;
        }
        let facts = ExternalFacts::read(file);
        if let Some(stamp) = stamp
            && let Ok(bytes) = postcard::to_allocvec(&facts)
        {
            lock(&self.read).1.push((file.to_path_buf(), stamp, bytes));
        }
        facts
    }
}

impl ExternalModules {
    pub(crate) fn new(search_path: Vec<PathBuf>, project_directories: usize) -> Self {
        Self {
            search_path,
            project_directories,
            modules: FxHashMap::default(),
            found: FxHashMap::default(),
            listings: FxHashMap::default(),
            records: None,
            in_project: FxHashMap::default(),
        }
    }

    /// Read the modules through the records of the cache, and keep records of those read anew.
    pub(crate) fn with_records(mut self, records: Arc<ExternalRecords>) -> Self {
        self.records = Some(records);
        self
    }

    /// The directories that modules are imported from, in order.
    pub(crate) fn search_path(&self) -> &[PathBuf] {
        &self.search_path
    }

    /// How many of the first directories of the search path are those of the project.
    pub(crate) fn project_directories(&self) -> usize {
        self.project_directories
    }

    /// The records of the cache that the modules are read through, if there is a cache.
    pub(crate) fn records(&self) -> Option<Arc<ExternalRecords>> {
        self.records.clone()
    }

    /// Every module that was looked for, with where it was found.
    pub(crate) fn located(&self) -> impl Iterator<Item = (&str, &Located)> {
        self.found
            .iter()
            .map(|(name, found)| (name.as_str(), found))
    }

    /// The directories that were looked in.
    pub(crate) fn listed(&self) -> impl Iterator<Item = (&Path, Option<FileStamp>)> {
        self.listings
            .iter()
            .map(|(directory, (stamp, _))| (directory.as_path(), *stamp))
    }

    /// Find a module, with its file and whether it is a package, as it is looked for when imported.
    pub(crate) fn find_module(&mut self, name: &str) -> Located {
        self.locate(name)
    }

    /// Tell whether a module is found, whether or not it has a source that can be read, such as a
    /// compiled module or a namespace package.
    pub(crate) fn exists(&mut self, name: &str) -> bool {
        self.locate(name).is_some()
    }

    /// Tell whether a top-level module or package is in a directory that the modules of the project
    /// are imported from, as a package of the project that is imported by a name the project does not
    /// know it by, such as `odoo` for a project whose root is the `odoo` directory itself.
    pub(crate) fn in_project_directories(&mut self, name: &str) -> bool {
        if let Some(&found) = self.in_project.get(name) {
            return found;
        }
        let directories = self.search_path[..self.project_directories].to_vec();
        let found = self.find(name, &directories).is_some();
        self.in_project.insert(name.to_string(), found);
        found
    }

    /// Every top-level name that was looked for in the directories of the project, with whether it
    /// was found there.
    pub(crate) fn in_project(&self) -> impl Iterator<Item = (&str, bool)> {
        self.in_project
            .iter()
            .map(|(name, &found)| (name.as_str(), found))
    }

    /// Get the module of a dotted name, which is read when it is first asked for.
    pub(crate) fn module(&mut self, name: &str) -> Arc<ExternalModule> {
        if let Some(module) = self.modules.get(name) {
            return module.clone();
        }
        // A module that is not found has no file, as a namespace package.
        let source = self.locate(name).and_then(|(file, is_package)| {
            let file = file?;
            let is_python = file.extension().is_some_and(|extension| extension == "py");
            is_python.then(|| (Arc::from(file), is_package))
        });
        let module = Arc::new(ExternalModule {
            source,
            symbols: OnceLock::new(),
        });
        self.modules.insert(name.to_string(), module.clone());
        module
    }

    /// Find a module, with its file and whether it is a package.
    fn locate(&mut self, name: &str) -> Located {
        if let Some(found) = self.found.get(name) {
            return found.clone();
        }
        // Each package of the name is looked for in turn, in the directories of the package above it.
        let parts: Vec<&str> = name.split('.').collect();
        let mut locations: Option<Vec<PathBuf>> = Some(self.search_path.clone());
        let mut result = None;
        for (index, part) in parts.iter().enumerate() {
            // A module that is not a package has no submodules.
            let Some(directories) = locations.take() else {
                break;
            };
            let Some((file, found_locations)) = self.find(part, &directories) else {
                break;
            };
            locations = found_locations;
            if index == parts.len() - 1 {
                result = Some((file, locations.is_some()));
            }
        }
        self.found.insert(name.to_string(), result.clone());
        result
    }

    /// The entries of a directory, each with whether it is a directory, following links.
    fn listing(&mut self, directory: &Path) -> &FxHashMap<OsString, bool> {
        &self
            .listings
            .entry(directory.to_path_buf())
            .or_insert_with(|| {
                let stamp = project_stamp(directory);
                let Ok(entries) = std::fs::read_dir(directory) else {
                    return (stamp, FxHashMap::default());
                };
                let entries = entries
                    .filter_map(Result::ok)
                    .map(|entry| {
                        let is_directory = match entry.file_type() {
                            Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
                            Ok(kind) => kind.is_dir(),
                            Err(_) => false,
                        };
                        (entry.file_name(), is_directory)
                    })
                    .collect();
                (stamp, entries)
            })
            .1
    }

    /// Find the file of a module in a directory, in the order that Python looks for it: a compiled
    /// module, a source, and a bytecode file.
    fn module_file(&mut self, directory: &Path, stem: &str) -> Option<PathBuf> {
        let listing = self.listing(directory);
        let is_file = |name: &str| listing.get(&OsString::from(name)) == Some(&false);
        let compiled = listing.iter().find_map(|(name, &is_directory)| {
            let name = name.to_str()?;
            let rest = name.strip_prefix(stem)?.strip_prefix('.')?;
            let compiled = !is_directory
                && EXTENSION_SUFFIXES.iter().any(|suffix| {
                    rest == *suffix
                        || rest
                            .strip_suffix(suffix)
                            .and_then(|tag| tag.strip_suffix('.'))
                            .is_some_and(|tag| !tag.is_empty() && !tag.contains('.'))
                });
            compiled.then(|| name.to_string())
        });
        let name = compiled
            .or_else(|| is_file(&format!("{stem}.py")).then(|| format!("{stem}.py")))
            .or_else(|| is_file(&format!("{stem}.pyc")).then(|| format!("{stem}.pyc")))?;
        Some(directory.join(name))
    }

    /// Find a module in the directories that it can be imported from, in the order that Python looks
    /// for it.
    ///
    /// `name` is the name of the module in its package, without dots, and `locations` the directories
    /// of the search path, or of the package of the module.
    ///
    /// Returns the file of the module, and the directories of its submodules if it is a package. A
    /// namespace package, which is a directory without an `__init__.py`, has no file, and is made of
    /// the directories of its name in every location. None if the module is not found.
    fn find(
        &mut self,
        name: &str,
        locations: &[PathBuf],
    ) -> Option<(Option<PathBuf>, Option<Vec<PathBuf>>)> {
        let mut portions = Vec::new();
        for location in locations {
            let is_directory = self.listing(location).get(&OsString::from(name)) == Some(&true);
            if is_directory {
                let directory = location.join(name);
                if let Some(init) = self.module_file(&directory, "__init__") {
                    return Some((Some(init), Some(vec![directory])));
                }
                portions.push(directory);
            }
            if let Some(file) = self.module_file(location, name) {
                return Some((Some(file), None));
            }
        }
        if portions.is_empty() {
            None
        } else {
            Some((None, Some(portions)))
        }
    }
}

/// Read the symbols of a module outside the project from its source, or None if it does not parse,
/// through the records of the cache if there are some.
pub(crate) fn read_source(
    name: &str,
    file: Arc<Path>,
    is_package: bool,
    records: Option<&ExternalRecords>,
) -> Option<ModuleSymbols> {
    let facts = match records {
        Some(records) => records.facts(&file)?,
        None => ExternalFacts::read(&file)?,
    };
    Some(ModuleSymbols::of(
        file,
        ModuleName {
            name: name.to_string(),
            is_package,
            root: None,
            inner: None,
        },
        &facts.definitions,
        &facts.references,
        Arc::new(facts.lazy),
    ))
}

/// Get the directories that a Python environment imports its installed modules from, without running
/// its interpreter.
///
/// They are its `site-packages`, followed by the directories that the `.pth` files there add, in the
/// order that Python's `site` module adds them. A line of a `.pth` file that imports code is not run.
///
/// `environment` is given as ty takes it: a virtual environment such as `.venv`, a `sys.prefix` such
/// as `/usr`, or an interpreter such as `.venv/bin/python`.
///
/// Returns the directories that exist, in order.
fn environment_paths(environment: &Path) -> Vec<PathBuf> {
    let environment = environment_directory(environment);
    let mut paths = site_paths(&environment);
    // An environment that `uv run --with` makes for one run adds its packages to those of the
    // environment of the project, which it names.
    if let Some(extended) = read_pyvenv_key(&environment, "extends-environment") {
        paths.extend(site_paths(Path::new(&extended)));
    }
    // `lib64` is often a link to `lib`.
    dedup_resolved(paths)
}

/// The `site-packages` of an environment, each followed by the directories that its `.pth` files add.
fn site_paths(environment: &Path) -> Vec<PathBuf> {
    let mut site_packages_directories = Vec::new();
    // `lib/python3.X/site-packages` on POSIX, and `Lib/site-packages` on Windows.
    for lib in sorted_entries(environment, |name| name.starts_with("lib")) {
        for version in sorted_entries(&lib, |name| name.starts_with("python3")) {
            let site_packages = version.join("site-packages");
            if site_packages.is_dir() {
                site_packages_directories.push(site_packages);
            }
        }
    }
    let windows = environment.join("Lib").join("site-packages");
    if windows.is_dir() {
        site_packages_directories.push(windows);
    }
    site_packages_directories.sort();
    site_packages_directories.dedup();

    let mut paths = Vec::new();
    for site_packages in site_packages_directories {
        paths.push(site_packages.clone());
        for pth in sorted_entries(&site_packages, |name| {
            Path::new(name)
                .extension()
                .is_some_and(|extension| extension == "pth")
        }) {
            let Ok(bytes) = std::fs::read(&pth) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            for line in text.lines() {
                if line.trim().is_empty()
                    || line.starts_with('#')
                    || line.starts_with("import ")
                    || line.starts_with("import\t")
                {
                    continue;
                }
                let directory = site_packages.join(line.trim_end());
                if directory.is_dir() {
                    paths.push(directory);
                }
            }
        }
    }
    paths
}

/// Get the directories of the environment of a project, with `environment_paths`, followed by those
/// of its standard library, with `standard_library`.
///
/// They are found once for each environment in a process, as both the cache and the check need them,
/// and finding them reads many directories.
pub(crate) fn python_paths(environment: Option<&Path>) -> Arc<[PathBuf]> {
    /// The directories of each environment, by the environment.
    type Found = Vec<(Option<PathBuf>, Arc<[PathBuf]>)>;
    static FOUND: Mutex<Found> = Mutex::new(Vec::new());
    let mut found = lock(&FOUND);
    if let Some((_, paths)) = found.iter().find(|(of, _)| of.as_deref() == environment) {
        return paths.clone();
    }
    let paths: Arc<[PathBuf]> = environment
        .map_or_default(environment_paths)
        .into_iter()
        .chain(standard_library(environment))
        .collect();
    found.push((environment.map(Path::to_path_buf), paths.clone()));
    paths
}

/// Get the directories of the standard library of the Python that a project runs on.
///
/// The Python of the environment of the project is used when there is one: the one that a virtual
/// environment is made from, which its `pyvenv.cfg` names, or the environment itself if it is a
/// `sys.prefix`. Otherwise it is the first `python3` or `python` on the `PATH`.
fn standard_library(environment: Option<&Path>) -> Vec<PathBuf> {
    let (prefixes, version) = match environment {
        Some(environment) => {
            let environment = environment_directory(environment);
            match read_pyvenv(&environment) {
                Some((home, version)) => {
                    let prefixes = home
                        .parent()
                        .map(Path::to_path_buf)
                        .into_iter()
                        .chain([home])
                        .collect();
                    (prefixes, version)
                }
                // The Python on the `PATH` is often a link into its prefix.
                None => (
                    std::iter::once(environment)
                        .chain(path_python_prefixes())
                        .collect(),
                    None,
                ),
            }
        }
        None => (path_python_prefixes(), None),
    };
    for prefix in prefixes {
        let found = standard_library_of(&prefix, version.as_deref());
        if !found.is_empty() {
            return dedup_resolved(found);
        }
    }
    Vec::new()
}

/// Find the standard library under a `sys.prefix`, preferring a given version such as `3.15`.
fn standard_library_of(prefix: &Path, version: Option<&str>) -> Vec<PathBuf> {
    // `Lib` on Windows.
    let windows = prefix.join("Lib");
    if windows.join("os.py").is_file() {
        return vec![windows, prefix.join("DLLs")]
            .into_iter()
            .filter(|path| path.is_dir())
            .collect();
    }
    let lib = prefix.join("lib");
    let mut candidates: Vec<PathBuf> = sorted_entries(&lib, |name| name.starts_with("python3"))
        .into_iter()
        .filter(|directory| directory.join("os.py").is_file())
        .collect();
    // The newest version, unless one is asked for.
    candidates.sort_by_key(|directory| {
        let name = directory
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let minor: u32 = name
            .trim_start_matches("python3.")
            .trim_end_matches('t')
            .parse()
            .unwrap_or(0);
        (
            version.is_some_and(|version| name == format!("python{version}")),
            minor,
        )
    });
    candidates.pop().map_or_default(|directory| {
        vec![directory.clone(), directory.join("lib-dynload")]
            .into_iter()
            .filter(|path| path.is_dir())
            .collect()
    })
}

/// Read the value of a key of the `pyvenv.cfg` of a virtual environment.
fn read_pyvenv_key(environment: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(environment.join("pyvenv.cfg")).ok()?;
    text.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then(|| value.trim().to_string())
    })
}

/// Read the `home` and the version of Python, such as `3.15`, of a virtual environment.
fn read_pyvenv(environment: &Path) -> Option<(PathBuf, Option<String>)> {
    let text = std::fs::read_to_string(environment.join("pyvenv.cfg")).ok()?;
    let mut home = None;
    let mut version = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "home" => home = Some(PathBuf::from(value)),
            "version" | "version_info" => {
                let mut parts = value.split('.');
                if let (Some(major), Some(minor)) = (parts.next(), parts.next()) {
                    version = Some(format!("{major}.{minor}"));
                }
            }
            _ => {}
        }
    }
    Some((home?, version))
}

/// The environment of the first `python3` or `python` on the `PATH`.
pub(crate) fn path_environment() -> Option<PathBuf> {
    let interpreter = path_pythons().into_iter().next()?;
    Some(interpreter_environment(&interpreter))
}

/// The Pythons on the `PATH`, in the order they are found.
fn path_pythons() -> Vec<PathBuf> {
    let Some(path) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    let names: &[&str] = if cfg!(windows) {
        &["python3.exe", "python.exe"]
    } else {
        &["python3", "python"]
    };
    let mut interpreters = Vec::new();
    for directory in std::env::split_paths(&path) {
        for name in names {
            let interpreter = directory.join(name);
            if interpreter.is_file() {
                interpreters.push(interpreter);
            }
        }
    }
    interpreters
}

/// The prefixes of the Pythons on the `PATH`, in the order they are found.
fn path_python_prefixes() -> Vec<PathBuf> {
    let mut prefixes = Vec::new();
    for interpreter in path_pythons() {
        let Ok(interpreter) = interpreter.canonicalize() else {
            continue;
        };
        let Some(parent) = interpreter.parent() else {
            continue;
        };
        // `bin/python3` on POSIX, and `python.exe` in the prefix itself on Windows.
        let prefix = if parent.file_name().is_some_and(|name| name == "bin") {
            parent.parent().unwrap_or(parent)
        } else {
            parent
        };
        prefixes.push(prefix.to_path_buf());
    }
    prefixes
}

/// The directory of an environment, given by the directory or by its interpreter.
fn environment_directory(environment: &Path) -> PathBuf {
    if !environment.is_file() {
        return environment.to_path_buf();
    }
    interpreter_environment(environment)
}

/// The environment of an interpreter, or of a command installed with it.
///
/// An interpreter is in the `bin` or `Scripts` directory of its environment, or, for a system Python
/// on Windows, directly in it. Its link is not followed: the interpreter of a virtual environment
/// links to the one it was created from.
pub(crate) fn interpreter_environment(interpreter: &Path) -> PathBuf {
    let parent = interpreter.parent().unwrap_or(Path::new(""));
    if parent
        .file_name()
        .is_some_and(|name| name == "bin" || name == "Scripts")
    {
        parent.parent().unwrap_or(parent).to_path_buf()
    } else {
        parent.to_path_buf()
    }
}

/// The entries of a directory whose name matches, sorted.
fn sorted_entries(directory: &Path, matches: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(&matches))
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

/// Resolve paths, and keep the first of each.
fn dedup_resolved(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = rustc_hash::FxHashSet::default();
    paths
        .into_iter()
        .map(|path| resolve(&path))
        .filter(|path| seen.insert(path.clone()))
        .collect()
}

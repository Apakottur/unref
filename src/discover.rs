//! The Python files of a project.

use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder, gitconfig_excludes_path};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use twox_hash::XxHash3_64;

use crate::cache::Cache;
use crate::config::Config;
use crate::models::{Finding, Rule};
use crate::modules::resolve;

/// The patterns that are excluded by default, before the `exclude` ones, and the cache.
const DEFAULT_EXCLUDE: [&str; 21] = [
    "**/.bzr/",
    "**/.direnv/",
    "**/.eggs/",
    "**/.git/",
    "**/.git-rewrite/",
    "**/.hg/",
    "**/.mypy_cache/",
    "**/.nox/",
    "**/.pants.d/",
    "**/.pytype/",
    "**/.ruff_cache/",
    "**/.svn/",
    "**/.tox/",
    "**/.unref_cache/",
    "**/.venv/",
    "**/__pypackages__/",
    "**/_build/",
    "**/buck-out/",
    "**/dist/",
    "**/node_modules/",
    "**/venv/",
];

/// The patterns of an ignore file, such as a `.gitignore` file, with the absolute directory that they
/// are relative to.
type IgnoreFile = Arc<IgnorePatterns>;

struct IgnorePatterns {
    directory: PathBuf,
    contents: Vec<u8>,
    /// Compiled for the first path to match, as a check that reuses every listing matches none.
    compiled: OnceLock<Gitignore>,
}

impl IgnorePatterns {
    /// An invalid line, such as a lone `!`, is skipped and the other lines still apply, as with git.
    fn compiled(&self) -> &Gitignore {
        self.compiled.get_or_init(|| {
            let mut builder = GitignoreBuilder::new(".");
            for line in String::from_utf8_lossy(&self.contents)
                .lines()
                .filter(|line| is_valid_pattern(line))
            {
                let _ = builder.add_line(None, line);
            }
            builder.build().unwrap_or_else(|_| Gitignore::empty())
        })
    }
}

/// What is selected in a directory: its Python files, each with the source that it leads to if it is a
/// link, and the directories to walk.
#[derive(Default, Serialize, Deserialize)]
struct Listing {
    files: Vec<(OsString, Option<PathBuf>)>,
    directories: Vec<OsString>,
}

/// The files selected for the check and the I/O errors encountered while finding them.
#[derive(Default)]
pub(crate) struct Discovery {
    /// Each path and, if already resolved for exclusion, the source it leads to after links.
    pub files: Vec<(Arc<Path>, Option<PathBuf>)>,
    pub errors: Vec<Finding>,
}

impl Discovery {
    /// Add the files and errors found elsewhere.
    fn extend(&mut self, other: Discovery) {
        self.files.extend(other.files);
        self.errors.extend(other.errors);
    }

    fn record_error(&mut self, path: &Path, error: &io::Error) {
        self.errors.push(Finding::new(
            path.to_path_buf(),
            1,
            1,
            Rule::IoError,
            error.to_string(),
        ));
    }
}

/// Find the Python files of a project.
///
/// A file in `paths` is taken as is, a directory is searched for Python files. The `exclude` patterns
/// of the options are those of the files and directories that are not part of the project, on top of
/// the default ones, in the syntax of `.gitignore`. They are anchored at the root of the project. With
/// `force_exclude`, a path that is given directly is left out too if it is excluded or ignored.
///
/// Returns the Python files and discovery errors, sorted by path.
pub(crate) fn discover(paths: &[PathBuf], options: &Config, cache: Option<&Cache>) -> Discovery {
    discover_files(paths, options, false, cache)
}

/// Find the files to list and diagnose explicit inputs that cannot be resolved.
pub(crate) fn discover_for_listing(paths: &[PathBuf], options: &Config) -> Discovery {
    discover_files(paths, options, true, None)
}

fn discover_files(
    paths: &[PathBuf],
    options: &Config,
    validate_explicit: bool,
    cache: Option<&Cache>,
) -> Discovery {
    let excluded = Exclude::new(&options.exclude, &options.root);
    let gitignore = options.respect_gitignore;
    let mut ignore_files = IgnoreFiles::default();
    let mut discovery = Discovery::default();
    for input in paths {
        // Cleaning removes suffixes such as `/.` that require a directory during lookup.
        let metadata = input.metadata();
        let path = clean(input);
        let is_directory = metadata.as_ref().is_ok_and(std::fs::Metadata::is_dir);
        let source = options.force_exclude.then(|| resolve(&path));
        if let Some(absolute) = &source
            && (is_given_excluded(absolute, is_directory, &excluded)
                || gitignore && ignore_files.ignores(absolute, is_directory))
        {
            continue;
        }
        match metadata {
            Ok(_) if is_directory => {
                let given = resolve(&path);
                let inherited = if gitignore {
                    ignore_files.above(&given).unwrap_or_default()
                } else {
                    Vec::new()
                };
                discovery.extend(walk_directory(
                    &path, &given, &excluded, gitignore, inherited, &given, cache,
                ));
            }
            Err(error) if validate_explicit => discovery.record_error(input, &error),
            // A file that is given directly is checked unless `force_exclude` is set. A normal check reports failures when it tries to read the file.
            _ => discovery.files.push((Arc::from(path), source)),
        }
    }
    discovery.files.par_sort_by(|a, b| a.0.cmp(&b.0));
    discovery.files.dedup_by(|a, b| a.0 == b.0);
    discovery
        .errors
        .sort_by(|left, right| (&left.path, &left.name).cmp(&(&right.path, &right.name)));
    discovery.errors.dedup();
    discovery
}

/// Check whether a path that is given directly is excluded, either itself or through one of the
/// directories above it.
fn is_given_excluded(absolute: &Path, given_is_directory: bool, excluded: &Exclude) -> bool {
    let is_directory = |candidate: &Path| candidate != absolute || given_is_directory;

    // Only the directories under the root of the project count, so that a project in a directory named
    // as a default pattern, such as `dist`, is still checked. A path outside of the root counts alone.
    let mut under_root: Vec<&Path> = absolute
        .ancestors()
        .take_while(|candidate| {
            *candidate != excluded.patterns.root && candidate.starts_with(&excluded.patterns.root)
        })
        .collect();
    if under_root.is_empty() {
        under_root.push(absolute);
    }
    under_root
        .iter()
        .any(|candidate| excluded.excludes(candidate, is_directory(candidate), Path::new("")))
}

/// Rebase a pattern that is relative to the current directory onto `root`, the root of the project, of
/// which the current directory is `directory`, relative to the root. The result is anchored, so that
/// `src` from `pkg` is `/pkg/src`, and `**/src` from `pkg` is `/pkg/**/src`. An absolute path under the
/// root is made relative to it, so that `/project/pkg/src` is `/pkg/src` for the root `/project`.
pub(crate) fn rebase(pattern: &str, directory: &Path, root: &Path) -> String {
    let (negation, body) = match pattern.strip_prefix('!') {
        Some(body) => ("!", body),
        None => ("", pattern),
    };
    if let Some(relative) = under_root(body, root) {
        return format!("{negation}/{relative}");
    }
    let body = body.strip_prefix("./").unwrap_or(body);
    let body = body.strip_prefix('/').unwrap_or(body);
    let prefix: String = directory
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(format!("/{}", escape_glob(&name.to_string_lossy()))),
            _ => None,
        })
        .collect();
    if prefix.is_empty() {
        return pattern.to_string();
    }
    format!("{negation}{prefix}/{body}")
}

/// The part of a pattern that is an absolute path under the root of the project, relative to the root,
/// such as `pkg/*.py` for `/project/pkg/*.py` and the root `/project`, or None if it is not one.
fn under_root(pattern: &str, root: &Path) -> Option<String> {
    let path = Path::new(pattern);
    if !path.is_absolute() {
        return None;
    }
    let relative = path.strip_prefix(resolve(root)).ok()?.to_string_lossy();
    let slash = if pattern.ends_with('/') { "/" } else { "" };
    Some(format!("{relative}{slash}"))
}

/// Escape the characters that are special in a pattern, so that a name matches only itself.
fn escape_glob(name: &str) -> String {
    let mut escaped = String::with_capacity(name.len());
    for character in name.chars() {
        if matches!(character, '*' | '?' | '[' | ']' | '\\') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Remove the `.` parts of a path, as Python's `pathlib` does: `./main.py` is `main.py`.
pub(crate) fn clean(path: &Path) -> PathBuf {
    let cleaned: PathBuf = path
        .components()
        .filter(|component| *component != Component::CurDir)
        .collect();
    if cleaned.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        cleaned
    }
}

/// Patterns of files and directories, anchored at the root of the project as the `exclude` ones are.
pub(crate) struct PathPatterns {
    patterns: Gitignore,
    root: PathBuf,
}

impl PathPatterns {
    pub(crate) fn new(patterns: &[String], root: &Path) -> Self {
        Self::anchored(patterns.iter().map(|pattern| anchor(pattern)), root)
    }

    /// Compile patterns that are already anchored.
    fn anchored(patterns: impl Iterator<Item = String>, root: &Path) -> Self {
        let mut builder = GitignoreBuilder::new(".");
        // An invalid pattern is skipped, as git skips it.
        for pattern in patterns.filter(|pattern| is_valid_pattern(pattern)) {
            let _ = builder.add_line(None, &pattern);
        }
        Self {
            patterns: builder.build().unwrap_or_else(|_| Gitignore::empty()),
            root: resolve(root),
        }
    }

    /// Check whether the patterns match a resolved file or one of its parent directories.
    /// The last pattern that matches decides, so a pattern that starts with `!` leaves a file out.
    pub(crate) fn matches(&self, absolute: &Path) -> bool {
        self.patterns
            .matched_path_or_any_parents(self.relative(absolute), false)
            .is_ignore()
    }

    /// A resolved path relative to the root of the project. A path outside of the root can still match
    /// the patterns that start with `**/`.
    fn relative(&self, absolute: &Path) -> PathBuf {
        absolute
            .strip_prefix(&self.root)
            .map_or_else(|_| without_root(absolute), Path::to_path_buf)
    }
}

/// The `exclude` patterns, with the default ones before them.
struct Exclude {
    patterns: PathPatterns,
    /// The patterns as they are written, which the listings of a check depend on.
    written: Vec<String>,
}

impl Hash for Exclude {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (&self.written, &self.patterns.root).hash(state);
    }
}

impl Exclude {
    fn new(patterns: &[String], root: &Path) -> Self {
        let all = DEFAULT_EXCLUDE
            .iter()
            .map(|pattern| (*pattern).to_string())
            .chain(patterns.iter().map(|pattern| anchor(pattern)));
        Self {
            patterns: PathPatterns::anchored(all, root),
            written: patterns.to_vec(),
        }
    }

    /// Check whether a resolved file or directory under a given directory, which is resolved too, is
    /// excluded. The last pattern that matches it decides.
    fn excludes(&self, absolute: &Path, is_directory: bool, given: &Path) -> bool {
        let relative = self.patterns.relative(absolute);
        let given = self.patterns.relative(given);
        matches!(
            matched(&self.patterns.patterns, &relative, is_directory, &given),
            Match::Ignore(())
        )
    }
}

/// Anchor a pattern at the root of the project: `src` matches
/// only the `src` there, `**/src` matches one at any depth.
fn anchor(pattern: &str) -> String {
    let (negation, body) = match pattern.strip_prefix('!') {
        Some(body) => ("!", body),
        None => ("", pattern),
    };
    let body = body.strip_prefix("./").unwrap_or(body);
    if body.starts_with('/') || body.starts_with("**/") {
        format!("{negation}{body}")
    } else {
        format!("{negation}/{body}")
    }
}

/// A path without its root, such as `home/user` for `/home/user`.
fn without_root(path: &Path) -> PathBuf {
    path.components()
        .filter(|component| matches!(component, Component::Normal(_)))
        .collect()
}

/// Add the Python files under a directory. Skips the excluded files and directories, and the ones
/// that git ignores. The given directory itself is always walked, even if it is excluded or ignored:
/// only a pattern that matches what is under it counts. `ignore_files` are the ones that apply from
/// above the directory, and its own is read only if `gitignore` is set. `absolute` is the directory
/// resolved.
fn walk_directory(
    directory: &Path,
    absolute: &Path,
    excluded: &Exclude,
    gitignore: bool,
    mut ignore_files: Vec<IgnoreFile>,
    given: &Path,
    cache: Option<&Cache>,
) -> Discovery {
    let mut discovery = Discovery::default();
    if gitignore {
        ignore_files.extend(read_ignore_file(&directory.join(".gitignore"), directory));
    }
    let mut patterns = XxHash3_64::new();
    (excluded, absolute, given, gitignore).hash(&mut patterns);
    for file in &ignore_files {
        (&file.directory, &file.contents).hash(&mut patterns);
    }
    // The files of the current directory are named without a leading `./`, as Python names them.
    let path_of = |name: &OsString| {
        if directory == Path::new(".") {
            PathBuf::from(name)
        } else {
            directory.join(name)
        }
    };
    let mut list = || {
        let mut listing = Listing::default();
        // Where a link leads can change without a change to the directory that it is in.
        let mut has_links = false;
        let entries = match std::fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) => {
                discovery.record_error(directory, &error);
                return (listing, false);
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    discovery.record_error(directory, &error);
                    continue;
                }
            };
            let name = entry.file_name();
            let path = path_of(&name);
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) => {
                    discovery.record_error(&path, &error);
                    continue;
                }
            };
            has_links |= kind.is_symlink();
            // A link to a directory is not walked into, as with Python's `os.walk`.
            let is_directory = kind.is_dir() || (kind.is_symlink() && path.is_dir());
            // Only a link needs resolving: any other entry is a name in the resolved directory.
            let source = kind.is_symlink().then(|| resolve(&path));
            let is_selected = || {
                let absolute = source.clone().unwrap_or_else(|| absolute.join(&name));
                !excluded.excludes(&absolute, is_directory, given)
                    && !is_ignored(&absolute, &ignore_files, is_directory, given)
            };
            if is_directory {
                if kind.is_dir() && is_selected() {
                    listing.directories.push(name);
                }
            } else if name.to_string_lossy().ends_with(".py") && is_selected() {
                listing.files.push((name, source));
            }
        }
        let is_own = !has_links && discovery.errors.is_empty();
        (listing, is_own)
    };
    let listing = match cache {
        Some(cache) => cache.listing(directory, patterns.finish(), list),
        None => list().0,
    };
    discovery
        .files
        .extend(listing.files.into_iter().map(|(name, source)| {
            let source = source.unwrap_or_else(|| absolute.join(&name));
            (Arc::from(path_of(&name)), Some(source))
        }));
    // The directories below are walked at once, each with the ignore files that it inherits.
    let below: Vec<Discovery> = listing
        .directories
        .par_iter()
        .map(|name| {
            walk_directory(
                &path_of(name),
                &absolute.join(name),
                excluded,
                gitignore,
                ignore_files.clone(),
                given,
                cache,
            )
        })
        .collect();
    for found in below {
        discovery.extend(found);
    }
    discovery
}

/// The ignore files that apply in each directory, shared by the paths that are given. The directories
/// are resolved.
#[derive(Default)]
struct IgnoreFiles {
    /// The ignore files that apply to what is in a directory, or None outside of a git repository.
    within: FxHashMap<PathBuf, Option<Vec<IgnoreFile>>>,
    /// Whether git ignores a directory.
    ignored: FxHashMap<PathBuf, bool>,
}

impl IgnoreFiles {
    /// Check whether git ignores a path, either itself or through one of the directories above it, up
    /// to the root of its repository.
    fn ignores(&mut self, absolute: &Path, is_directory: bool) -> bool {
        if is_directory && is_repository_root(absolute) {
            return false;
        }
        let Some(parent) = absolute.parent() else {
            return false;
        };
        self.ignores_directory(parent)
            || self
                .within(parent)
                .is_some_and(|files| is_ignored(absolute, &files, is_directory, Path::new("")))
    }

    fn ignores_directory(&mut self, directory: &Path) -> bool {
        if let Some(ignored) = self.ignored.get(directory) {
            return *ignored;
        }
        let ignored = self.ignores(directory, true);
        self.ignored.insert(directory.to_path_buf(), ignored);
        ignored
    }

    /// The ignore files that apply to a directory from above it: the global one of `core.excludesFile`
    /// and the `info/exclude` file of its git repository, then the `.gitignore` files of its parents, up
    /// to the root of the repository. They are in the order of git's precedence, the last one that
    /// matches a path decides. Outside a git repository no ignore file applies, as with git.
    fn above(&mut self, directory: &Path) -> Option<Vec<IgnoreFile>> {
        if !is_repository_root(directory) {
            return self.within(directory.parent()?);
        }
        let global = gitconfig_excludes_path();
        let exclude = git_directory(directory).map(|git| git.join("info").join("exclude"));
        // Their patterns are relative to the root of the repository, as those of its `.gitignore` file.
        let files = [global, exclude].into_iter().flatten();
        Some(
            files
                .filter_map(|file| read_ignore_file(&file, directory))
                .collect(),
        )
    }

    /// The ignore files that apply to what is in a directory: the ones above it, then its own.
    fn within(&mut self, directory: &Path) -> Option<Vec<IgnoreFile>> {
        if let Some(files) = self.within.get(directory) {
            return files.clone();
        }
        let mut files = self.above(directory);
        if let Some(files) = &mut files {
            files.extend(read_ignore_file(&directory.join(".gitignore"), directory));
        }
        self.within.insert(directory.to_path_buf(), files.clone());
        files
    }
}

/// The directory that holds the files of the git repository at a root, that of its `info/exclude`.
/// That is `.git` itself, or for a worktree or a submodule, whose `.git` is a file that points to its
/// own directory, the directory that its `commondir` file names if it has one, as git reads it.
fn git_directory(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let content = std::fs::read_to_string(&dot_git).ok()?;
    let own = root.join(content.lines().next()?.strip_prefix("gitdir:")?.trim());
    match std::fs::read_to_string(own.join("commondir")) {
        Ok(common) => Some(own.join(common.lines().next()?.trim())),
        Err(_) => Some(own),
    }
}

/// Check whether a directory is the root of a git repository.
fn is_repository_root(directory: &Path) -> bool {
    directory.join(".git").exists()
}

/// Read an ignore file, if it exists, whose patterns are relative to a directory.
fn read_ignore_file(path: &Path, directory: &Path) -> Option<IgnoreFile> {
    if !path.is_file() {
        return None;
    }
    Some(Arc::new(IgnorePatterns {
        directory: resolve(directory),
        contents: std::fs::read(path).ok()?,
        compiled: OnceLock::new(),
    }))
}

/// Check whether a line of a `.gitignore` file, or an `exclude` pattern, is valid.
fn is_valid_pattern(line: &str) -> bool {
    // A lone `!` negates nothing, where the `ignore` crate would take it as a pattern that brings
    // everything back.
    if line.trim_end() == "!" {
        return false;
    }
    let mut builder = GitignoreBuilder::new(".");
    builder.add_line(None, line).is_ok() && builder.build().is_ok()
}

/// Check whether git ignores a file or directory. A deeper `.gitignore` file overrides the ones above
/// it, and within a file the last matching pattern wins, so that `!pattern` can bring a path back.
/// `absolute` is the file or directory resolved.
fn is_ignored(
    absolute: &Path,
    ignore_files: &[IgnoreFile],
    is_directory: bool,
    given: &Path,
) -> bool {
    let mut ignored = false;
    for file in ignore_files {
        let base = &file.directory;
        let Ok(relative) = absolute.strip_prefix(base) else {
            continue;
        };
        let given = given.strip_prefix(base).unwrap_or(Path::new(""));
        match matched(file.compiled(), relative, is_directory, given) {
            Match::Ignore(()) => ignored = true,
            Match::Whitelist(()) => ignored = false,
            Match::None => {}
        }
    }
    ignored
}

/// Match a path under a given directory against patterns, both relative to the directory that the
/// patterns are relative to.
///
/// A pattern that matches the path only through the given directory or one of its parents does not
/// count, so that a directory given directly is checked even if it is excluded or ignored:
/// `generated/**` excludes nothing when `generated` is given. Such a pattern is found
/// by matching it against a path of the same depth under the given directory whose names no pattern
/// names.
fn matched(patterns: &Gitignore, path: &Path, is_directory: bool, given: &Path) -> Match<()> {
    let found = match patterns.matched(path, is_directory) {
        Match::None => return Match::None,
        Match::Ignore(_) => Match::Ignore(()),
        Match::Whitelist(_) => Match::Whitelist(()),
    };
    let Ok(rest) = path.strip_prefix(given) else {
        return found;
    };
    if given.as_os_str().is_empty() {
        return found;
    }
    let placeholder: PathBuf = given
        .iter()
        .chain(rest.iter().map(|_| std::ffi::OsStr::new(PLACEHOLDER)))
        .collect();
    if patterns.matched(&placeholder, is_directory).is_none() {
        found
    } else {
        Match::None
    }
}

/// A name that no pattern names, see `matched`.
const PLACEHOLDER: &str = "\u{1}unref";

#[cfg(test)]
mod tests {
    use super::{anchor, clean, rebase};
    use std::path::{Path, PathBuf};

    #[test]
    fn anchors() {
        assert_eq!(anchor("src"), "/src");
        assert_eq!(anchor("./src"), "/src");
        assert_eq!(anchor("**/src"), "**/src");
        assert_eq!(anchor("!src"), "!/src");
        assert_eq!(anchor("/src"), "/src");
    }

    #[test]
    fn rebases() {
        let root = Path::new("/unref-root");
        assert_eq!(rebase("src", Path::new(""), root), "src");
        assert_eq!(rebase("src", Path::new("pkg"), root), "/pkg/src");
        assert_eq!(rebase("./src/", Path::new("a/b"), root), "/a/b/src/");
        assert_eq!(rebase("/src", Path::new("pkg"), root), "/pkg/src");
        assert_eq!(rebase("**/src", Path::new("pkg"), root), "/pkg/**/src");
        assert_eq!(rebase("!src", Path::new("pkg"), root), "!/pkg/src");
        assert_eq!(rebase("src", Path::new("[a]*"), root), "/\\[a\\]\\*/src");
    }

    #[test]
    fn rebases_absolute_paths() {
        let root = Path::new("/unref-root");
        assert_eq!(
            rebase("/unref-root/pkg/src", Path::new("pkg"), root),
            "/pkg/src"
        );
        assert_eq!(
            rebase("/unref-root/pkg/src/", Path::new(""), root),
            "/pkg/src/"
        );
        assert_eq!(
            rebase("/unref-root/pkg/**/*.py", Path::new(""), root),
            "/pkg/**/*.py"
        );
        assert_eq!(rebase("!/unref-root/pkg", Path::new(""), root), "!/pkg");
        // An absolute path outside of the root stays a pattern anchored at the current directory.
        assert_eq!(
            rebase("/other/src", Path::new("pkg"), root),
            "/pkg/other/src"
        );
    }

    #[test]
    fn cleans() {
        assert_eq!(clean(Path::new("./main.py")), PathBuf::from("main.py"));
        assert_eq!(clean(Path::new(".")), PathBuf::from("."));
        assert_eq!(clean(Path::new("a/./b/")), PathBuf::from("a/b"));
    }
}

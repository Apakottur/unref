//! A check that reads what it can of the last run from the cache, and writes what it found to it.
//!
//! A run goes one of four ways, as `Path` names them:
//!
//! - unchanged: no file changed its size or modification time, none was added or removed, and every
//!   module outside the project that the last run looked for is found where it was, unchanged. The
//!   findings of the last run are given again.
//! - positions only: the files that changed have the reads and interface that they had, no ignore or
//!   reveal comment, before or after, and their definitions in the same order of positions. The findings
//!   of the last run are given again at the new positions of their definitions.
//! - partial: the files that changed are parsed, and the rest read from the cache. The uses of each
//!   file whose keys did not change are read from the cache too, and the rest of the check is done again.
//! - cold: there is no cache that can be read, and the whole check is done.
//!
//! The ignore and reveal comments are in no hash, so a file whose source changed is parsed again, and
//! its comments read again, whichever way the run goes.

use std::path::{Path as FilePath, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::cache::keys::{FileKeys, Key, UnitKeys};
use crate::cache::store::{
    Begin, ErrorRow, ExternalEntry, ExternalRow, FileRow, Globals, Index, Record, Store,
    StoredNames, Writing, WrittenIndex, decode_whole, encode,
};
use crate::cache::{
    Cache, Path, decode_facts, decode_reads, encode_facts, encode_facts_with, encode_reads, header,
    same_interface, same_reads,
};
use crate::classes::ClassHierarchy;
use crate::config::Config;
use crate::discover::discover;
use crate::external::{ExternalModules, ExternalRecords, FileStamp, Located, project_stamp};
use crate::files::{FileFacts, analyze_file};
use crate::models::Finding;
use crate::modules::{has_init, resolve};
use crate::names::{NameId, Names as NameTable};
use crate::references::FileReads;
use crate::timings::Timings;

use super::imports::{Siblings, search_path};
use super::uses::{AllUses, ExtraUses, FileFound, Uses};
use super::{Project, check_files, with_discovery_errors};

/// The size and modification time of a file.
type Stamp = (u64, u64);

/// The stamp of a file that could not be read, which no file has.
const NO_STAMP: Stamp = (u64::MAX, u64::MAX);

/// How long before the index was written a file must have been modified for its stamp to be trusted.
/// A file written in the same tick of the clock as the stamp that was kept, with the same size, would
/// have the same stamp, as git finds of its index, on file systems with coarse times too.
const RACY_NS: u64 = 2_000_000_000;

/// The count of names of a cache past which it is written again from scratch, far below what the
/// numbers of names hold.
const MAX_NAMES: usize = 1 << 24;

/// The owner of the uses of a module, rather than of a definition of it, in a stored code.
const MODULE: u32 = u32::MAX;

/// The kinds of keys, as they are stored.
const CONTEXT: u8 = 0;
const INTERFACE: u8 = 1;
const MODULE_NAME: u8 = 2;
const EXTERNAL: u8 = 3;

/// What the cache keeps of the uses of a file: the uses of each of its codes, by its owner, as the
/// index of a definition of the file or `MODULE`, and the keys that they were found from. A file is
/// kept by its id, a definition by the id of its file and its index there, and a name by its number.
#[derive(Default, Serialize, Deserialize)]
struct StoredUses {
    codes: Vec<(u32, StoredCode)>,
    keys: Vec<(u8, u32)>,
    /// Whether `import_siblings` looked at the imports of the file, which then depend on the project
    /// context.
    siblings: bool,
}

/// The uses of one code, as `Uses` holds them, kept as `StoredUses` says.
#[derive(Default, Serialize, Deserialize)]
struct StoredCode {
    names: Vec<(u32, u32)>,
    attributes: Vec<u32>,
    keys: Vec<u32>,
    objects: Vec<(u32, Vec<u32>)>,
    patterns: Vec<(Vec<u32>, u32)>,
    escaped: Vec<u32>,
    stars: Vec<u32>,
    definitions: Vec<(u32, u32)>,
}

/// Where the facts of a file that parses come from.
enum Origin {
    /// The record of a row of the cache, whose file did not change.
    Loaded(usize),
    /// The file, parsed in this run, with its row in the cache if it had one, its stamp, the records
    /// of its facts and of its reads once they are encoded, and what of it is as the cache kept it.
    ///
    /// The parse keeps every core busy, so the records are encoded later, while the check leaves most
    /// of them idle, by `Session::encode_parsed`: before the check changes the facts of the file, by
    /// `Session::keep_original`, or else once the check no longer does.
    Parsed {
        row: Option<usize>,
        stamp: FileStamp,
        facts: Option<Vec<u8>>,
        reads: Option<Vec<u8>>,
        same: Same,
    },
}

/// A file parsed in a run, or the finding that it does not parse, with what of it is as the cache kept
/// it.
type Parsed = (Result<FileFacts, Finding>, Same);

/// What of a file that was parsed again is as the cache kept it: its reads, and its interface. Neither
/// is for a file that the cache did not keep.
#[derive(Clone, Copy, Default)]
struct Same {
    reads: bool,
    interface: bool,
}

/// Compare a file that was parsed again with what the row of the cache kept of it.
fn same_as_kept(store: &Store, row: &FileRow, facts: &FileFacts) -> Same {
    let record = |record: Record| match record {
        Record::Stored { offset, length } => store.record_alone(offset, length),
        Record::Pending(_) => None,
    };
    let interface = record(row.records[0])
        .and_then(|bytes| decode_facts(&bytes))
        .is_some_and(|kept| same_interface(&kept, facts));
    let reads = record(row.records[1])
        .and_then(|bytes| decode_reads(&bytes))
        .is_some_and(|kept| same_reads(&kept, &facts.reads));
    Same { reads, interface }
}

/// What a run with a cache writes to it.
struct Written<'a> {
    files: Vec<FileRow>,
    globals: Globals,
    findings: Vec<Finding>,
    /// The new records, as the rows refer to them while they are `Pending`.
    records: Vec<Vec<u8>>,
    /// The write that already wrote the records of the files, while the check went on, if it began.
    /// The rows then refer to them as `Stored`, and `records` holds those of the modules outside the
    /// project.
    writing: Option<Writing<'a>>,
}

/// The rows of the files of a run, with their records written while the check goes on, by
/// `Session::prepare`.
struct Prepared<'a> {
    files: Vec<FileRow>,
    /// The write under way, or None if the cache is not written: another run is writing it, or wrote
    /// it since this one began, or it failed.
    writing: Option<Writing<'a>>,
}

/// A check with a cache: what it read of the cache, and what it writes to it.
pub(super) struct Session<'a> {
    cache: &'a Cache,
    began: &'a Begin,
    store: Option<&'a Store>,
    /// The table of names of the check, which starts with the names of the cache, by their numbers.
    pub(super) table: Arc<NameTable>,
    /// Where the facts of each file that parses come from, by its index in the project, which keeps
    /// the files that parse in the order they were found.
    origins: Vec<Option<Origin>>,
    /// The modules outside the project that the last run looked for and that are found as they were.
    unchanged_externals: FxHashSet<String>,
    /// What each of those modules is found as now.
    entries: Vec<ExternalEntry>,
    /// The directories that were looked in to find them.
    listed: Vec<DirectoryStamp>,
    /// Each top-level name that the last run looked for in the directories of the project, with
    /// whether it is found there now.
    in_project: Vec<(String, bool)>,
    /// Whether a module outside the project that the last run looked for is found otherwise, or a
    /// top-level name is found otherwise in the directories of the project.
    externals_changed: bool,
    options: &'a Config,
    records: Arc<ExternalRecords>,
    /// The import roots of the project, each once, in order.
    import_roots: Vec<PathBuf>,
    /// The id of each file of the project, by its index.
    ids: Vec<u32>,
    /// Whether the uses of each file were read from the cache.
    reused: Vec<bool>,
    /// The files whose imports `import_siblings` looked at.
    siblings: FxHashSet<usize>,
    /// The hash of the imports that `import_siblings` made relative, of each file with any.
    rewritten: FxHashMap<usize, u64>,
    /// Each directory that was checked for an `__init__.py`, with whether it had one, sorted.
    packages: Vec<(String, bool)>,
    prepared: Option<Prepared<'a>>,
    /// The bytes of the table of names, as `prepare` found it, which are written if no name was added
    /// since.
    names: Option<Vec<u8>>,
    written: Option<Written<'a>>,
}

/// Run a check with the cache in `directory`, as `find_unused` does.
pub(super) fn run(
    directory: &std::path::Path,
    options: &Config,
    paths: &[PathBuf],
    timings: &mut Timings,
) -> Vec<Finding> {
    // Finding what the cache is for reads the directories of the environment, and the cache is read,
    // while the files of the project are found.
    let (opened, discovery) = rayon::join(
        || {
            let header = header(options, paths)?;
            let began = Store::open(directory, &header);
            Some((Cache::new(directory.to_path_buf(), header), began))
        },
        || discover(paths, options),
    );
    let Some((cache, began)) = opened else {
        // The cache is not used if the version of unref cannot be told.
        return super::check(options, paths, timings, false).findings;
    };
    let cache = &cache;
    let discovered: Vec<Arc<FilePath>> = discovery.files.into_iter().map(Arc::from).collect();
    let stamps: Vec<Option<FileStamp>> = discovered
        .par_iter()
        .map(|path| project_stamp(path))
        .collect();
    timings.end("discovery");

    let mut store = began.store();
    let index = store.map(Store::index);
    let rows: FxHashMap<&str, usize> = index.map_or_default(|index| {
        index
            .files
            .iter()
            .enumerate()
            .map(|(row, file)| (file.path.as_str(), row))
            .collect()
    });
    let errors: FxHashMap<&str, usize> = index.map_or_default(|index| {
        index
            .globals
            .errors
            .iter()
            .enumerate()
            .map(|(row, error)| (error.path.as_str(), row))
            .collect()
    });

    // Each file is the row of the cache that it was, an error that it was, or else is parsed. A stamp
    // is trusted only if the file was modified well before the index was written, as a file written
    // again in the same tick, with the same size, keeps its modification time.
    //
    // Known misses: a file that the check reads besides the Python files, which is only the
    // `script.py.mako` that tells an Alembic migration directory, and a link to a file that is made to
    // lead to another file of the same size, modification time and identity.
    let trusted_before = index.map_or(0, |index| index.globals.written_ns.saturating_sub(RACY_NS));
    let holds = |size: u64, mtime: u64, identity: u64, stamp: FileStamp| {
        (size, mtime, identity) == stamp && mtime < trusted_before
    };
    let seen: Vec<Seen> = discovered
        .iter()
        .zip(&stamps)
        .map(|(path, stamp)| {
            let Some(stamp) = *stamp else {
                return Seen::New;
            };
            let Some(text) = path.to_str() else {
                return Seen::New;
            };
            if let Some(&row) = rows.get(text) {
                let file = &index.expect("rows of an index").files[row];
                if holds(file.size, file.mtime_ns, file.identity, stamp) {
                    return Seen::Row(row);
                }
            } else if let Some(&error) = errors.get(text) {
                let file = &index.expect("errors of an index").globals.errors[error];
                if holds(file.size, file.mtime_ns, file.identity, stamp) {
                    return Seen::Error(error);
                }
            }
            Seen::New
        })
        .collect();
    let to_parse: Vec<usize> = (0..discovered.len())
        .filter(|&file| matches!(seen[file], Seen::New))
        .collect();
    // The files that are parsed, by their index, which are None for the others.
    let parsed: Vec<Option<Parsed>> = (0..discovered.len())
        .into_par_iter()
        .map(|file| {
            if !matches!(seen[file], Seen::New) {
                return None;
            }
            let path = &discovered[file];
            let result = analyze_file(path);
            let kept = path
                .to_str()
                .and_then(|text| Some(&index?.files[*rows.get(text)?]));
            let same = match (store, kept, &result) {
                (Some(store), Some(row), Ok(facts)) => same_as_kept(store, row, facts),
                _ => Same::default(),
            };
            Some((result, same))
        })
        .collect();
    timings.end("parse and walk");

    if let Some(store) = store {
        let index = store.index();
        let rows_seen = seen
            .iter()
            .filter(|seen| matches!(seen, Seen::Row(_)))
            .count();
        let errors_seen = seen
            .iter()
            .filter(|seen| matches!(seen, Seen::Error(_)))
            .count();
        let same_files =
            rows_seen == index.files.len() && errors_seen == index.globals.errors.len();
        if same_files
            && to_parse.is_empty()
            && index.globals.anchors.len() == index.findings.len()
            && packages_unchanged(index)
            && let Some(listings) = externals_unchanged(index, &index.globals.externals, options)
        {
            timings.path(Path::Unchanged);
            timings.end("cache check");
            // New stamps of the directories are kept, so that the next run need not look again.
            if let Some(listings) = listings {
                let written = Written {
                    files: index.files.clone(),
                    globals: Globals {
                        listings,
                        ..index.globals.clone()
                    },
                    findings: index.findings.clone(),
                    records: Vec::new(),
                    writing: None,
                };
                write(cache, &began, index.names.same(), written);
            }
            return with_discovery_errors(index.findings.clone(), discovery.errors);
        }
        if let Some((findings, written)) = positions_only(
            store,
            options,
            &discovered,
            &stamps,
            &rows,
            &to_parse,
            &parsed,
            errors_seen == index.globals.errors.len(),
        ) {
            timings.path(Path::Positions);
            timings.end("cache check");
            let names = index.names.same();
            write(cache, &began, names, written);
            return with_discovery_errors(findings, discovery.errors);
        }
    }
    // The names of the cache start the table of the check, so that the numbers in its records hold. A
    // cache whose names cannot be read is not read, nor one whose names grew past what a run needs,
    // as names are never taken out of it, so that it is written again from what this run finds.
    let table = match store.map(|store| store.index().names.table()) {
        Some(Some(table)) if table.len() < MAX_NAMES => table,
        Some(_) => {
            store = None;
            Arc::default()
        }
        None => Arc::default(),
    };
    timings.path(if store.is_some() {
        Path::Partial
    } else {
        Path::Cold
    });

    // The facts of each file, read from the cache or parsed. The facts of the files are large, so the
    // facts read from the cache are put where the parsed ones are, and all are moved once, to the
    // check.
    let mut parsed = parsed;
    let origins: Vec<Option<Origin>> = parsed
        .par_iter_mut()
        .enumerate()
        .map(|(file, parsed)| {
            let path = &discovered[file];
            let parsed_origin = |same| Origin::Parsed {
                row: match seen[file] {
                    Seen::Row(row) => Some(row),
                    Seen::Error(_) | Seen::New => {
                        path.to_str().and_then(|text| rows.get(text).copied())
                    }
                },
                stamp: stamps[file].unwrap_or((u64::MAX, u64::MAX, u64::MAX)),
                facts: None,
                reads: None,
                same,
            };
            match (seen[file], &*parsed) {
                (_, Some((_, same))) => Some(parsed_origin(*same)),
                (Seen::Error(error), None) => {
                    let finding = index.expect("errors of an index").globals.errors[error]
                        .finding
                        .clone();
                    *parsed = Some((Err(finding), Same::default()));
                    None
                }
                (Seen::Row(row), None) => {
                    let loaded = store.and_then(|store| {
                        let Record::Stored { offset, length } = store.index().files[row].records[0]
                        else {
                            return None;
                        };
                        decode_facts(store.record(offset, length)?)
                    });
                    if let Some(facts) = loaded {
                        *parsed = Some((Ok(facts), Same::default()));
                        Some(Origin::Loaded(row))
                    } else {
                        // A file whose record cannot be read is parsed again.
                        *parsed = Some((analyze_file(path), Same::default()));
                        Some(parsed_origin(Same::default()))
                    }
                }
                (Seen::New, None) => unreachable!("a new file is parsed"),
            }
        })
        .collect();
    let analyzed = || {
        parsed
            .iter()
            .map(|parsed| &parsed.as_ref().expect("each file is parsed or read").0)
    };
    // Only the files that parse are in the project.
    let origins: Vec<Option<Origin>> = analyzed()
        .zip(origins)
        .filter(|(result, _)| result.is_ok())
        .map(|(_, origin)| origin)
        .collect();
    let error_rows: Vec<ErrorRow> = analyzed()
        .enumerate()
        .filter_map(|(file, result)| {
            let finding = result.as_ref().err()?;
            let stamp = stamps[file]?;
            Some(ErrorRow {
                path: discovered[file].to_str()?.to_string(),
                size: stamp.0,
                mtime_ns: stamp.1,
                identity: stamp.2,
                finding: finding.clone(),
            })
        })
        .collect();
    timings.end("cache read");

    let records = Arc::new(ExternalRecords::new(stored_external_records(store)));
    let mut session = Session {
        cache,
        began: &began,
        store,
        table: table.clone(),
        origins,
        unchanged_externals: FxHashSet::default(),
        entries: Vec::new(),
        in_project: Vec::new(),
        listed: Vec::new(),
        externals_changed: false,
        options,
        records,
        import_roots: Vec::new(),
        ids: Vec::new(),
        reused: Vec::new(),
        siblings: FxHashSet::default(),
        rewritten: FxHashMap::default(),
        packages: Vec::new(),
        prepared: None,
        names: None,
        written: None,
    };
    let checked = check_files(
        options,
        paths,
        timings,
        discovery.errors,
        &discovered,
        parsed
            .into_iter()
            .map(|parsed| parsed.expect("each file is parsed or read").0),
        Some(&mut session),
        true,
    );
    if let Some(mut written) = session.written.take() {
        written.globals.errors = error_rows;
        // The bytes of the names start with their count.
        let names = match session.names.take() {
            Some(bytes) if bytes.get(..4) == Some(&table.count_bytes()) => {
                StoredNames::Bytes(bytes)
            }
            _ => StoredNames::Table(table),
        };
        write(cache, &began, names, written);
    }
    timings.end("cache write");
    checked.findings
}

/// What a file of a run was in the cache.
#[derive(Clone, Copy)]
enum Seen {
    /// A row, whose file did not change.
    Row(usize),
    /// An error, whose file did not change.
    Error(usize),
    /// Nothing that holds: the file is parsed.
    New,
}

/// Write what a run found to the cache. A failure leaves the cache as it was, or treated as missing.
fn write(cache: &Cache, began: &Begin, names: StoredNames, mut written: Written<'_>) {
    // Taken after every stamp of the run, so that a file written since is never trusted.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|now| u64::try_from(now.as_nanos()).ok())
        .unwrap_or(u64::MAX);
    written.globals.written_ns = now;
    // A stamp from the last moments before the write is not kept, as what changes in the same tick
    // keeps it: the directory is listed again, the module looked for again, and its source read again.
    let fresh = |mtime: u64| mtime >= now.saturating_sub(RACY_NS);
    let globals = &mut written.globals;
    for (_, mtime, identity) in &mut globals.listings {
        if fresh(*mtime) {
            (*mtime, *identity) = NO_STAMP;
        }
    }
    for entry in &mut globals.externals {
        if let Some((Some((_, mtime, identity)), _)) = &mut entry.found
            && fresh(*mtime)
        {
            (*mtime, *identity) = NO_STAMP;
        }
    }
    globals.external_modules.retain(|row| !fresh(row.mtime_ns));
    let index = Index {
        header: cache.header.clone(),
        files: written.files,
        names,
        globals: written.globals,
        findings: written.findings,
    };
    let records: Vec<&[u8]> = written.records.iter().map(Vec::as_slice).collect();
    let _ = match written.writing {
        Some(writing) => write_rest(writing, index, &records),
        None => Store::write(&cache.directory, &index, &records, began),
    };
}

/// End a write that wrote the records of the files already: write the records of the modules outside
/// the project, and then the index.
fn write_rest(
    mut writing: Writing<'_>,
    mut index: Index,
    records: &[&[u8]],
) -> std::io::Result<()> {
    let globals = &mut index.globals;
    writing.store(
        globals
            .external_modules
            .iter_mut()
            .map(|row| &mut row.record),
        records,
    )?;
    writing.finish(&WrittenIndex {
        header: &index.header,
        files: &index.files,
        names: &index.names,
        globals: &index.globals,
        findings: &index.findings,
    })
}

/// The records of the modules outside the project that the cache kept, by their source.
fn stored_external_records(store: Option<&Store>) -> FxHashMap<PathBuf, (FileStamp, Vec<u8>)> {
    let Some(store) = store else {
        return FxHashMap::default();
    };
    store
        .index()
        .globals
        .external_modules
        .iter()
        .filter_map(|row| {
            let Record::Stored { offset, length } = row.record else {
                return None;
            };
            let bytes = store.record(offset, length)?.to_vec();
            Some((
                PathBuf::from(&row.path),
                ((row.size, row.mtime_ns, row.identity), bytes),
            ))
        })
        .collect()
}

/// What a module outside the project is found as, as the cache keeps it.
fn entry(name: &str, located: &Located) -> ExternalEntry {
    ExternalEntry {
        name: name.to_string(),
        found: located.as_ref().map(|(file, is_package)| {
            let file = file.as_ref().map(|file| {
                let (mtime, identity) = mark(project_stamp(file));
                (file.to_string_lossy().into_owned(), mtime, identity)
            });
            (file, *is_package)
        }),
    }
}

/// Look for each module outside the project that the last run looked for again, on a search path, and
/// tell those that are found as they were from the others. Returns them with the directories that
/// were looked in.
fn relocate(
    index: &Index,
    externals: &[ExternalEntry],
    search: Vec<PathBuf>,
    project_directories: usize,
) -> Relocated {
    let mut modules = ExternalModules::new(search, project_directories);
    let entries = externals
        .iter()
        .map(|old| {
            let new = entry(&old.name, &modules.find_module(&old.name));
            let same = new == *old;
            (new, same)
        })
        .collect();
    let in_project = index
        .globals
        .in_project
        .iter()
        .map(|(name, had)| {
            let found = modules.in_project_directories(name);
            ((name.clone(), found), found == *had)
        })
        .collect();
    Relocated {
        entries,
        in_project,
        listed: directory_stamps(modules.listed()),
    }
}

/// What the modules outside the project that the last run looked for are found as now: each with
/// whether it is found as it was, each top-level name looked for in the directories of the project
/// with whether it is found there as it was, and the directories that were looked in.
struct Relocated {
    entries: Vec<(ExternalEntry, bool)>,
    in_project: Vec<((String, bool), bool)>,
    listed: Vec<DirectoryStamp>,
}

impl Relocated {
    /// Tell whether everything is found as it was.
    fn unchanged(&self) -> bool {
        self.entries.iter().all(|(_, same)| *same) && self.in_project.iter().all(|(_, same)| *same)
    }
}

/// A directory, with its modification time and identity, as `Globals::listings` keeps it.
type DirectoryStamp = (String, u64, u64);

/// The modification time and identity of a stamp, or `NO_STAMP` for a file without one.
fn mark(stamp: Option<FileStamp>) -> Stamp {
    stamp.map_or(NO_STAMP, |(_, mtime, identity)| (mtime, identity))
}

/// The directories that were looked in, with the stamps taken before they were listed.
fn directory_stamps<'a>(
    listed: impl Iterator<Item = (&'a FilePath, Option<FileStamp>)>,
) -> Vec<DirectoryStamp> {
    listed
        .map(|(directory, stamp)| {
            let (mtime, identity) = mark(stamp);
            (directory.to_string_lossy().into_owned(), mtime, identity)
        })
        .collect()
}

/// Tell whether the directories that the last run looked in for modules outside the project, and the
/// files of the modules that it found, are as they were, on the search path of the last run. A module
/// is then found as it was, since what is in a directory changes its modification time.
fn listings_unchanged(
    index: &Index,
    externals: &[ExternalEntry],
    search: &[PathBuf],
    options: &Config,
) -> bool {
    let globals = &index.globals;
    let roots = globals.import_roots.iter().map(PathBuf::from).collect();
    search == search_path(roots, options.python.as_deref()).0
        && globals
            .listings
            .par_iter()
            .all(|(directory, mtime, identity)| {
                (*mtime, *identity) != NO_STAMP
                    && mark(project_stamp(FilePath::new(directory))) == (*mtime, *identity)
            })
        && externals.par_iter().all(|entry| {
            let Some((Some((file, mtime, identity)), _)) = &entry.found else {
                return true;
            };
            (*mtime, *identity) != NO_STAMP
                && mark(project_stamp(FilePath::new(file))) == (*mtime, *identity)
        })
}

/// The stamps of the directories looked in for modules outside the project, when they changed but every
/// module that the last run looked for is still found as it was, or None when they did not change.
type Listings = Option<Vec<DirectoryStamp>>;

/// Tell whether every module outside the project that the last run looked for is found as it was, on
/// the search path of the last run, as it is now, with the new stamps of the directories looked in if
/// they changed, such as by a file written beside a module of the project.
fn externals_unchanged(
    index: &Index,
    externals: &[ExternalEntry],
    options: &Config,
) -> Option<Listings> {
    let roots: Vec<PathBuf> = index
        .globals
        .import_roots
        .iter()
        .map(PathBuf::from)
        .collect();
    let (search, project_directories) = search_path(roots, options.python.as_deref());
    if listings_unchanged(index, externals, &search, options) {
        return Some(None);
    }
    let relocated = relocate(index, externals, search, project_directories);
    relocated.unchanged().then_some(Some(relocated.listed))
}

/// Tell whether each directory that the last run checked for an `__init__.py` still has one, or still
/// has none, so that the modules are named as they were. Only whether the file is there counts, so
/// its stamp is not kept.
fn packages_unchanged(index: &Index) -> bool {
    index
        .globals
        .packages
        .par_iter()
        .all(|(directory, had)| has_init(FilePath::new(directory)) == *had)
}

/// Tell the order of a list of positions: the rank of each among them, the same for the same
/// positions.
fn ranks(positions: &[(u32, u32)]) -> Vec<u32> {
    let mut sorted: Vec<(u32, u32)> = positions.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    positions
        .iter()
        .map(|position| {
            u32::try_from(sorted.binary_search(position).unwrap_or(0)).unwrap_or(u32::MAX)
        })
        .collect()
}

/// Give the findings of the last run at the new positions of their definitions, if only the positions
/// of the changed files changed, as the module documentation says. Returns them with what to write.
fn positions_only(
    store: &Store,
    options: &Config,
    discovered: &[Arc<FilePath>],
    stamps: &[Option<FileStamp>],
    rows: &FxHashMap<&str, usize>,
    to_parse: &[usize],
    parsed: &[Option<Parsed>],
    same_errors: bool,
) -> Option<(Vec<Finding>, Written<'static>)> {
    let index = store.index();
    let globals = &index.globals;
    if globals.reveals
        || !same_errors
        || to_parse.is_empty()
        || globals.anchors.len() != index.findings.len()
    {
        return None;
    }
    let mut files = index.files.clone();
    let mut records = Vec::new();
    let mut positions: FxHashMap<u32, &[(u32, u32)]> = FxHashMap::default();
    for &file in to_parse {
        let (result, same) = parsed[file].as_ref().expect("the file was parsed");
        let row = *rows.get(discovered[file].to_str()?)?;
        let facts = result.as_ref().ok()?;
        let old_row = &index.files[row];
        if !same.reads || !same.interface || has_comments(facts) {
            return None;
        }
        let Record::Stored { offset, length } = old_row.records[0] else {
            return None;
        };
        let old = decode_facts(&store.record_alone(offset, length)?)?;
        if has_comments(&old) || ranks(&old.positions) != ranks(&facts.positions) {
            return None;
        }
        positions.insert(old_row.id, &facts.positions);
        let stamp = stamps[file]?;
        let new_row = &mut files[row];
        new_row.size = stamp.0;
        new_row.mtime_ns = stamp.1;
        new_row.identity = stamp.2;
        new_row.records[0] = Record::Pending(records.len());
        records.push(encode_facts(facts));
        new_row.records[1] = Record::Pending(records.len());
        records.push(encode_reads(&facts.reads));
    }
    // Every file that did not change is as it was, so a row that is not seen was removed.
    let seen = discovered
        .iter()
        .filter(|path| path.to_str().is_some_and(|text| rows.contains_key(text)))
        .count();
    if seen != index.files.len() || !packages_unchanged(index) {
        return None;
    }
    // A module that the last run looked for on the search path can be a file of the project, as a
    // package of the project imported by a name it is not known by. A file whose positions alone changed
    // gives the same symbols, so it is found as it was, with its new stamp.
    let moved: FxHashSet<PathBuf> = to_parse
        .iter()
        .map(|&file| resolve(&discovered[file]))
        .collect();
    let externals: Vec<ExternalEntry> = globals
        .externals
        .iter()
        .map(|old| match &old.found {
            Some((Some((file, _, _)), is_package)) if moved.contains(FilePath::new(file)) => {
                let (mtime, identity) = mark(project_stamp(FilePath::new(file)));
                ExternalEntry {
                    name: old.name.clone(),
                    found: Some((Some((file.clone(), mtime, identity)), *is_package)),
                }
            }
            _ => old.clone(),
        })
        .collect();
    let listings = externals_unchanged(index, &externals, options)?;

    let mut findings = index.findings.clone();
    let mut anchors = globals.anchors.clone();
    for (finding, anchor) in findings.iter_mut().zip(&globals.anchors) {
        if let Some((file, definition)) = anchor
            && let Some(positions) = positions.get(file)
        {
            (finding.line, finding.column) = *positions.get(*definition as usize)?;
        }
    }
    // The findings of each file are sorted again as `findings` sorts them. Their order of positions
    // is the one they had, so the findings at the same position stay in the order they were in.
    let mut start = 0;
    while start < findings.len() {
        let mut end = start + 1;
        while end < findings.len() && findings[end].path == findings[start].path {
            end += 1;
        }
        let mut file: Vec<(Finding, Option<(u32, u32)>)> = findings[start..end]
            .iter()
            .cloned()
            .zip(anchors[start..end].iter().copied())
            .collect();
        file.sort_by_key(|(finding, _)| (finding.line, finding.column, finding.code.name()));
        for (offset, (finding, anchor)) in file.into_iter().enumerate() {
            findings[start + offset] = finding;
            anchors[start + offset] = anchor;
        }
        start = end;
    }
    let written = Written {
        files,
        globals: Globals {
            anchors,
            listings: listings.unwrap_or_else(|| globals.listings.clone()),
            externals,
            ..globals.clone()
        },
        findings: findings.clone(),
        records,
        writing: None,
    };
    Some((findings, written))
}

/// Tell whether a file has an ignore or reveal comment, or a finding about one.
fn has_comments(facts: &FileFacts) -> bool {
    !facts.ignore_comments.is_empty()
        || !facts.ignore_findings.is_empty()
        || !facts.reveal_comments.is_empty()
        || !facts.reveal_findings.is_empty()
}

impl Session<'_> {
    /// Look for the modules outside the project that the last run looked for again, on the search path
    /// of this run, and read the modules through the records of the cache.
    pub(super) fn externals(
        &mut self,
        modules: ExternalModules,
        import_roots: Vec<PathBuf>,
    ) -> ExternalModules {
        let mut seen = FxHashSet::default();
        self.import_roots = import_roots
            .into_iter()
            .filter(|root| seen.insert(root.clone()))
            .collect();
        if let Some(store) = self.store {
            let index = store.index();
            if listings_unchanged(
                index,
                &index.globals.externals,
                modules.search_path(),
                self.options,
            ) {
                self.entries.clone_from(&index.globals.externals);
                self.in_project.clone_from(&index.globals.in_project);
                self.listed.clone_from(&index.globals.listings);
                self.unchanged_externals = self
                    .entries
                    .iter()
                    .map(|entry| entry.name.clone())
                    .collect();
            } else {
                let relocated = relocate(
                    index,
                    &index.globals.externals,
                    modules.search_path().to_vec(),
                    modules.project_directories(),
                );
                for (entry, same) in relocated.entries {
                    if same {
                        self.unchanged_externals.insert(entry.name.clone());
                    } else {
                        self.externals_changed = true;
                    }
                    self.entries.push(entry);
                }
                for (looked, same) in relocated.in_project {
                    self.externals_changed |= !same;
                    self.in_project.push(looked);
                }
                self.listed = relocated.listed;
            }
        }
        modules.with_records(self.records.clone())
    }

    /// Keep the directories that naming the modules checked for an `__init__.py`.
    pub(super) fn packages(&mut self, packages: Vec<(PathBuf, bool)>) {
        self.packages = packages
            .into_iter()
            .map(|(directory, had)| (directory.to_string_lossy().into_owned(), had))
            .collect();
        self.packages.sort_unstable();
    }

    /// Number the files of the project, find the keys that changed since the last run, and get the
    /// uses of each file whose keys did not, from the cache. The reads of the other files that were not
    /// parsed are read from the cache, so that their uses are found again.
    pub(super) fn plan(
        &mut self,
        project: &mut Project,
        siblings: &mut Siblings,
        external: &mut ExternalModules,
    ) -> Vec<Option<FileFound>> {
        self.siblings.clone_from(&siblings.visited);
        self.rewritten.clone_from(&siblings.rewritten);
        let count = project.files.len();
        assert_eq!(
            self.origins.len(),
            count,
            "an origin for each file that parses"
        );
        let row_of: Vec<Option<usize>> = self
            .origins
            .iter()
            .map(|origin| match origin {
                Some(Origin::Loaded(row)) => Some(*row),
                Some(Origin::Parsed { row, .. }) => *row,
                None => None,
            })
            .collect();
        let Some(store) = self.store else {
            self.ids = (0..count)
                .map(|file| u32::try_from(file).expect("fewer files than u32::MAX"))
                .collect();
            self.reused = vec![false; count];
            return Vec::new();
        };
        let index = store.index();
        let mut next = index
            .files
            .iter()
            .map(|row| row.id)
            .max()
            .map_or(0, |id| id + 1);
        self.ids = row_of
            .iter()
            .map(|row| {
                if let Some(row) = row {
                    index.files[*row].id
                } else {
                    next += 1;
                    next - 1
                }
            })
            .collect();

        // The interfaces that changed, of the files that changed or were removed.
        let mut present = vec![false; index.files.len()];
        let mut changed_interfaces: FxHashSet<u32> = FxHashSet::default();
        for (file, row) in row_of.iter().enumerate() {
            if let Some(row) = *row {
                present[row] = true;
                // An import that `import_siblings` made relative, or no longer does, changes what the
                // file stands for to those that import from it, as its interface does.
                let same_interface = match &self.origins[file] {
                    Some(Origin::Parsed { same, .. }) => same.interface,
                    Some(Origin::Loaded(_)) | None => true,
                };
                if !same_interface || siblings.hash_of(file) != index.files[row].siblings_hash {
                    changed_interfaces.insert(index.files[row].id);
                }
            }
        }
        for (row, present) in present.iter().enumerate() {
            if !present {
                changed_interfaces.insert(index.files[row].id);
            }
        }
        let added = row_of.iter().any(Option::is_none);

        // The module names whose files changed.
        let mut old_names: FxHashMap<&str, Vec<u32>> = FxHashMap::default();
        let names_kept = index.globals.module_names.len() == index.files.len();
        if names_kept {
            for (row, (name, _, root, inner)) in index.globals.module_names.iter().enumerate() {
                for name in std::iter::once(name).chain(root).chain(inner) {
                    old_names
                        .entry(name.as_str())
                        .or_default()
                        .push(index.files[row].id);
                }
            }
        }
        let mut new_names: FxHashMap<&str, Vec<u32>> = FxHashMap::default();
        for (file, name) in project.names.iter().enumerate() {
            for name in std::iter::once(&name.name)
                .chain(&name.root)
                .chain(&name.inner)
            {
                new_names
                    .entry(name.as_str())
                    .or_default()
                    .push(self.ids[file]);
            }
        }
        for ids in old_names.values_mut().chain(new_names.values_mut()) {
            ids.sort_unstable();
        }
        let changed_names: FxHashSet<&str> = old_names
            .iter()
            .filter(|(name, ids)| new_names.get(*name) != Some(*ids))
            .map(|(name, _)| *name)
            .chain(
                new_names
                    .iter()
                    .filter(|(name, ids)| old_names.get(*name) != Some(*ids))
                    .map(|(name, _)| *name),
            )
            .collect();
        // A directory that gained or lost an `__init__.py` names modules otherwise, even one that is
        // above the checked paths or excluded, which is not a file of the project.
        let packages_changed = index.globals.packages != self.packages;
        // A module outside the project that is found elsewhere, or whose file changed, changes the
        // context too. What is looked up outside the project before the units are computed, such as
        // to build the class hierarchy, need then not be recorded in each unit that reads it. A
        // directory that was listed again, with every module found as it was, changes no lookup.
        let context_changed = !names_kept
            || added
            || packages_changed
            || self.externals_changed
            || !changed_interfaces.is_empty()
            || !changed_names.is_empty();

        let file_of: FxHashMap<u32, usize> = self
            .ids
            .iter()
            .enumerate()
            .map(|(file, id)| (*id, file))
            .collect();
        let changes = Changes {
            context: context_changed,
            interfaces: &changed_interfaces,
            names: &changed_names,
            externals: &self.unchanged_externals,
            file_of: &file_of,
            table: &self.table,
        };
        let project_ref = &*project;
        let reused: Vec<Option<FileFound>> = (0..count)
            .into_par_iter()
            .map(|file| {
                let row_index = row_of[file]?;
                let row = &index.files[row_index];
                // A file that is named otherwise resolves its relative imports otherwise.
                let name = &project_ref.names[file];
                let (old_name, old_package, old_root, old_inner) =
                    index.globals.module_names.get(row_index)?;
                if (old_name, *old_package, old_root, old_inner)
                    != (&name.name, name.is_package, &name.root, &name.inner)
                {
                    return None;
                }
                if let Some(Origin::Parsed { same, .. }) = &self.origins[file]
                    && !(same.reads && same.interface)
                {
                    return None;
                }
                let Record::Stored { offset, length } = row.records[2] else {
                    return None;
                };
                let stored: StoredUses = decode_whole(store.record(offset, length)?)?;
                // The imports that `import_siblings` makes relative depend on the project context.
                if (stored.siblings || self.siblings.contains(&file)) && changes.context {
                    return None;
                }
                changes.uses(project_ref, file, stored)
            })
            .collect();
        self.reused = reused.iter().map(Option::is_some).collect();

        // The files whose uses are found again need their reads.
        let reads: Vec<(usize, Option<FileReads>)> = (0..count)
            .into_par_iter()
            .filter(|&file| {
                !self.reused[file] && matches!(&self.origins[file], Some(Origin::Loaded(_)))
            })
            .map(|file| {
                let row = &index.files[row_of[file].expect("a loaded file has a row")];
                let reads = match row.records[1] {
                    Record::Stored { offset, length } => {
                        store.record(offset, length).and_then(decode_reads)
                    }
                    Record::Pending(_) => None,
                };
                // Reads that cannot be read from the cache are read from the file again.
                let reads = reads.or_else(|| {
                    analyze_file(&project_ref.files[file])
                        .ok()
                        .map(|facts| facts.reads)
                });
                (file, reads)
            })
            .collect();
        for (file, reads) in reads {
            let mut reads = reads.unwrap_or_default();
            siblings.relative_reads(&project.names, file, &mut reads, external);
            project.facts[file].reads = reads;
        }
        reused
    }

    /// Encode the reads of a file that was parsed before the check changes them, as it does those that
    /// read a name built when the code runs.
    pub(super) fn keep_original_reads(&mut self, file: usize, reads: &FileReads) {
        if let Some(Origin::Parsed {
            reads: kept_reads, ..
        }) = &mut self.origins[file]
        {
            kept_reads.get_or_insert_with(|| encode_reads(reads));
        }
    }

    /// Encode the facts of a file that was parsed, and its reads, before the check changes them. The
    /// check makes the imports of a script relative, and of the modules beside it that it imports.
    pub(super) fn keep_original(&mut self, file: usize, facts: &FileFacts) {
        if let Some(Origin::Parsed {
            facts: kept_facts,
            reads: kept_reads,
            ..
        }) = &mut self.origins[file]
        {
            kept_facts.get_or_insert_with(|| encode_facts(facts));
            kept_reads.get_or_insert_with(|| encode_reads(&facts.reads));
        }
    }

    /// Encode the facts, the reads and the uses of the files, make their rows, and write their records
    /// to the cache. It runs while the check goes on, after the uses, which is all that it needs, while
    /// the reachability of the graph leaves most cores idle.
    ///
    /// `reads` are those of the files, which the uses were found from. The facts and the reads of the
    /// files that were parsed are encoded as they were parsed: but for those that the check changed,
    /// which were encoded before it did, they are as the check no longer changes them.
    ///
    /// The files are encoded a few at a time, and their records written, so that the records of only a
    /// few are held at once.
    pub(super) fn prepare(
        &mut self,
        project: &Project,
        uses: &AllUses,
        keys: &FileKeys,
        reads: Vec<FileReads>,
    ) {
        const FILES_AT_ONCE: usize = 2048;
        let index = self.store.map(Store::index);
        let old_row = |origin: &Origin| {
            match *origin {
                Origin::Loaded(row) => Some(row),
                Origin::Parsed { row, .. } => row,
            }
            .and_then(|row| Some(&index?.files[row]))
        };
        // The records of the cache that the rows keep: those of the files that did not change, and the
        // uses that were not found again.
        let kept: Vec<Record> = self
            .origins
            .iter()
            .zip(&self.reused)
            .flat_map(|(origin, &reused)| {
                let origin = origin.as_ref().expect("a file that parses has an origin");
                let row = old_row(origin);
                let loaded = matches!(origin, Origin::Loaded(_));
                let row = row.map(|row| row.records);
                [
                    row.filter(|_| loaded).map(|records| records[0]),
                    row.filter(|_| loaded).map(|records| records[1]),
                    row.filter(|_| reused).map(|records| records[2]),
                ]
            })
            .flatten()
            .collect();
        let Some(mut writing) = Writing::begin(
            &self.cache.directory,
            &self.cache.header,
            self.began,
            kept.iter(),
        )
        .ok()
        .flatten() else {
            // The cache is not written, so nothing is encoded.
            self.prepared = Some(Prepared {
                files: Vec::new(),
                writing: None,
            });
            return;
        };

        let count = project.files.len();
        let mut files = Vec::with_capacity(count);
        let mut reads = reads.into_iter();
        let mut failed = false;
        for start in (0..count).step_by(FILES_AT_ONCE) {
            let end = (start + FILES_AT_ONCE).min(count);
            let some_reads: Vec<FileReads> = reads.by_ref().take(end - start).collect();
            let encoded: Vec<[Option<Vec<u8>>; 3]> = (start..end)
                .into_par_iter()
                .map(|file| {
                    let (facts, reads) = match &self.origins[file] {
                        Some(Origin::Parsed { facts, reads, .. }) => (
                            facts.is_none().then(|| {
                                encode_facts_with(
                                    project.file_definitions(file),
                                    &project.facts[file],
                                )
                            }),
                            reads
                                .is_none()
                                .then(|| encode_reads(&some_reads[file - start])),
                        ),
                        _ => (None, None),
                    };
                    let uses = (!self.reused[file]).then(|| {
                        self.encode_uses(project, uses, keys, file)
                            .map_or_default(|stored| encode(&stored))
                    });
                    [facts, reads, uses]
                })
                .collect();
            drop(some_reads);
            let mut records: Vec<Vec<u8>> = vec![Vec::new()];
            let first = files.len();
            for (file, [facts_bytes, reads_bytes, uses_bytes]) in (start..end).zip(encoded) {
                let origin = self.origins[file]
                    .take()
                    .expect("a file that parses has an origin");
                let old_row = old_row(&origin);
                let mut pending = |bytes: Vec<u8>| {
                    records.push(bytes);
                    Record::Pending(records.len() - 1)
                };
                let (stamp, facts_record, reads_record) = match origin {
                    Origin::Loaded(_) => {
                        let row = old_row.expect("a loaded file has a row");
                        (
                            (row.size, row.mtime_ns, row.identity),
                            row.records[0],
                            row.records[1],
                        )
                    }
                    Origin::Parsed {
                        stamp,
                        facts,
                        reads,
                        ..
                    } => (
                        stamp,
                        pending(facts.or(facts_bytes).expect("facts are encoded")),
                        pending(reads.or(reads_bytes).expect("reads are encoded")),
                    ),
                };
                let uses_record = match uses_bytes {
                    Some(bytes) => pending(bytes),
                    None => old_row.expect("reused uses have a row").records[2],
                };
                files.push(FileRow {
                    id: self.ids[file],
                    path: project.files[file].to_string_lossy().into_owned(),
                    size: stamp.0,
                    mtime_ns: stamp.1,
                    identity: stamp.2,
                    siblings_hash: self.rewritten.get(&file).copied().unwrap_or(0),
                    records: [facts_record, reads_record, uses_record, Record::Pending(0)],
                });
            }
            if !failed {
                let slices: Vec<&[u8]> = records.iter().map(Vec::as_slice).collect();
                failed = writing
                    .store(
                        files[first..].iter_mut().flat_map(|row| &mut row.records),
                        &slices,
                    )
                    .is_err();
            }
        }
        self.prepared = Some(Prepared {
            files,
            writing: (!failed).then_some(writing),
        });
        // Few names, if any, are added after the uses, so the names are written as they are now.
        self.names = Some(self.table.to_bytes());
    }

    /// Keep what the check found, to write it to the cache, with the rows that `prepare` made.
    pub(super) fn finish(
        &mut self,
        project: &Project,
        keys: &FileKeys,
        hierarchy: &ClassHierarchy,
        findings: &[Finding],
        anchors: &[Option<(usize, usize)>],
    ) {
        let index = self.store.map(Store::index);
        let Some(Prepared { files, writing }) = self.prepared.take() else {
            return;
        };
        // The cache is not written if its write could not begin.
        let Some(writing) = writing else {
            return;
        };
        let mut records: Vec<Vec<u8>> = Vec::new();

        // The modules outside the project that this run looked for, and those that the last run did.
        let mut entries: FxHashMap<String, ExternalEntry> = self
            .entries
            .drain(..)
            .map(|entry| (entry.name.clone(), entry))
            .collect();
        // A unit can record a module outside the project that it does not look for itself, such as an
        // import of a script, which is looked for here so that the next run can tell whether it changed.
        let recorded: FxHashSet<&str> = (0..project.files.len())
            .flat_map(|file| keys.of(file))
            .filter_map(|key| match key {
                Key::External(name) => Some(self.table.text(name)),
                _ => None,
            })
            .collect();
        let mut in_project: FxHashMap<String, bool> = self.in_project.drain(..).collect();
        let mut listed = std::mem::take(&mut self.listed);
        hierarchy.resolver().with_external(|external| {
            for name in recorded {
                if !entries.contains_key(name) {
                    let located = external.find_module(name);
                    entries.insert(name.to_string(), entry(name, &located));
                }
            }
            for (name, located) in external.located() {
                entries
                    .entry(name.to_string())
                    .or_insert_with(|| entry(name, located));
            }
            for (name, found) in external.in_project() {
                in_project.entry(name.to_string()).or_insert(found);
            }
            listed.extend(directory_stamps(external.listed()));
        });
        // A directory listed twice, by this run and to check the last one, keeps the stamp taken first.
        listed.sort_by(|left, right| left.0.cmp(&right.0));
        listed.dedup_by(|later, first| later.0 == first.0);
        let listings = listed;
        let mut externals: Vec<ExternalEntry> = entries.into_values().collect();
        externals.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        let sources: FxHashSet<&str> = externals
            .iter()
            .filter_map(|entry| Some(entry.found.as_ref()?.0.as_ref()?.0.as_str()))
            .collect();
        let (held, read) = self.records.take_read();
        let read_paths: FxHashSet<&FilePath> = read.iter().map(|(path, _, _)| &**path).collect();
        // A record is kept if it held, or if this run did not read its module and the module is still
        // found there.
        let mut external_modules: Vec<ExternalRow> = index.map_or_default(|index| {
            index
                .globals
                .external_modules
                .iter()
                .filter(|row| {
                    let path = FilePath::new(&row.path);
                    held.contains(path)
                        || (!read_paths.contains(path) && sources.contains(row.path.as_str()))
                })
                .cloned()
                .collect()
        });
        for (path, (size, mtime_ns, identity), bytes) in read {
            records.push(bytes);
            external_modules.push(ExternalRow {
                path: path.to_string_lossy().into_owned(),
                size,
                mtime_ns,
                identity,
                record: Record::Pending(records.len() - 1),
            });
        }

        let globals = Globals {
            module_names: project
                .names
                .iter()
                .map(|name| {
                    (
                        name.name.clone(),
                        name.is_package,
                        name.root.clone(),
                        name.inner.clone(),
                    )
                })
                .collect(),
            import_roots: self
                .import_roots
                .iter()
                .map(|root| root.to_string_lossy().into_owned())
                .collect(),
            externals,
            listings,
            packages: std::mem::take(&mut self.packages),
            in_project: {
                let mut in_project: Vec<(String, bool)> = in_project.into_iter().collect();
                in_project.sort_unstable();
                in_project
            },
            external_modules,
            errors: Vec::new(),
            anchors: anchors
                .iter()
                .map(|anchor| {
                    anchor.map(|(file, definition)| {
                        (
                            self.ids[file],
                            u32::try_from(definition).expect("fewer definitions than u32::MAX"),
                        )
                    })
                })
                .collect(),
            written_ns: 0,
            reveals: project
                .facts
                .iter()
                .any(|facts| !facts.reveal_comments.is_empty()),
        };
        self.written = Some(Written {
            files,
            globals,
            findings: findings.to_vec(),
            records,
            writing: Some(writing),
        });
    }

    /// The uses of a file as the cache keeps them, or None if they refer to what it cannot keep.
    fn encode_uses(
        &self,
        project: &Project,
        uses: &AllUses,
        keys: &FileKeys,
        file: usize,
    ) -> Option<StoredUses> {
        let file_id = |file: usize| self.ids.get(file).copied();
        let definition = |id: usize| {
            let file = *project.definition_files.get(id)?;
            Some((
                file_id(file)?,
                u32::try_from(id - project.first_definition[file]).ok()?,
            ))
        };
        let empty = ExtraUses::default();
        let code = |uses: &Uses| -> Option<StoredCode> {
            let extra = uses.extra.as_deref().unwrap_or(&empty);
            let number = |name: &NameId| name.number();
            Some(StoredCode {
                names: uses
                    .names
                    .iter()
                    .map(|(file, name)| Some((file_id(*file)?, name.number())))
                    .collect::<Option<_>>()?,
                attributes: uses.attributes.iter().map(number).collect(),
                keys: extra.keys.iter().map(number).collect(),
                objects: extra
                    .objects
                    .iter()
                    .map(|(file, parts)| {
                        Some((file_id(*file)?, parts.iter().map(number).collect()))
                    })
                    .collect::<Option<_>>()?,
                patterns: extra
                    .patterns
                    .iter()
                    .map(|(parts, name)| (parts.iter().map(number).collect(), name.number()))
                    .collect(),
                escaped: extra
                    .escaped
                    .iter()
                    .map(|file| file_id(*file))
                    .collect::<Option<_>>()?,
                stars: extra
                    .stars
                    .iter()
                    .map(|file| file_id(*file))
                    .collect::<Option<_>>()?,
                definitions: uses
                    .definitions
                    .iter()
                    .map(|id| definition(*id))
                    .collect::<Option<_>>()?,
            })
        };
        let mut codes = Vec::new();
        if let Some(module) = uses.get(file) {
            codes.push((MODULE, code(module)?));
        }
        let first = project.first_definition[file];
        for id in project.ids_of_file(file) {
            if let Some(function) = uses.get(project.function_code(id)) {
                codes.push((u32::try_from(id - first).ok()?, code(function)?));
            }
        }
        let keys = keys
            .of(file)
            .map(|key| {
                Some(match key {
                    Key::Context => (CONTEXT, 0),
                    Key::Interface(file) => (INTERFACE, file_id(file as usize)?),
                    Key::ModuleName(name) => (MODULE_NAME, name.number()),
                    Key::External(name) => (EXTERNAL, name.number()),
                })
            })
            .collect::<Option<_>>()?;
        Some(StoredUses {
            codes,
            keys,
            siblings: self.siblings.contains(&file),
        })
    }
}

/// What changed since the last run, to tell whether the stored uses of a file still hold.
struct Changes<'a> {
    context: bool,
    interfaces: &'a FxHashSet<u32>,
    names: &'a FxHashSet<&'a str>,
    /// The modules outside the project that are found as they were.
    externals: &'a FxHashSet<String>,
    /// The index of each file of the project by its id.
    file_of: &'a FxHashMap<u32, usize>,
    table: &'a NameTable,
}

impl Changes<'_> {
    /// The uses of a file that the cache kept, with their keys, if none of the keys changed and all
    /// that they refer to is still there.
    fn uses(&self, project: &Project, file: usize, stored: StoredUses) -> Option<FileFound> {
        let name = |number: u32| self.table.id(number);
        let file_of = |id: u32| self.file_of.get(&id).copied();
        let mut keys = Vec::with_capacity(stored.keys.len());
        for (kind, value) in stored.keys {
            keys.push(match kind {
                CONTEXT if !self.context => Key::Context,
                INTERFACE if !self.interfaces.contains(&value) => {
                    Key::Interface(u32::try_from(file_of(value)?).ok()?)
                }
                MODULE_NAME => {
                    let id = name(value)?;
                    if self.names.contains(self.table.text(id)) {
                        return None;
                    }
                    Key::ModuleName(id)
                }
                EXTERNAL => {
                    let id = name(value)?;
                    if !self.externals.contains(self.table.text(id)) {
                        return None;
                    }
                    Key::External(id)
                }
                _ => return None,
            });
        }
        let definition = |(id, index): (u32, u32)| {
            let file = file_of(id)?;
            let index = index as usize;
            (index < project.ids_of_file(file).len())
                .then(|| project.first_definition[file] + index)
        };
        let names = |numbers: Vec<u32>| -> Option<Box<[NameId]>> {
            numbers.into_iter().map(name).collect()
        };
        let own = project.ids_of_file(file).len();
        let mut codes = Vec::with_capacity(stored.codes.len());
        for (owner, code) in stored.codes {
            let owner = if owner == MODULE {
                None
            } else if (owner as usize) < own {
                Some(crate::references::Index::new(owner as usize))
            } else {
                return None;
            };
            let uses = Uses {
                names: code
                    .names
                    .into_iter()
                    .map(|(id, number)| Some((file_of(id)?, name(number)?)))
                    .collect::<Option<_>>()?,
                attributes: code
                    .attributes
                    .into_iter()
                    .map(name)
                    .collect::<Option<_>>()?,
                extra: if code.keys.is_empty()
                    && code.objects.is_empty()
                    && code.patterns.is_empty()
                    && code.escaped.is_empty()
                    && code.stars.is_empty()
                {
                    None
                } else {
                    Some(Box::new(ExtraUses {
                        keys: code.keys.into_iter().map(name).collect::<Option<_>>()?,
                        objects: code
                            .objects
                            .into_iter()
                            .map(|(id, parts)| Some((file_of(id)?, names(parts)?)))
                            .collect::<Option<_>>()?,
                        patterns: code
                            .patterns
                            .into_iter()
                            .map(|(parts, last)| Some((names(parts)?, name(last)?)))
                            .collect::<Option<_>>()?,
                        escaped: code
                            .escaped
                            .into_iter()
                            .map(file_of)
                            .collect::<Option<_>>()?,
                        stars: code.stars.into_iter().map(file_of).collect::<Option<_>>()?,
                    }))
                },
                definitions: code
                    .definitions
                    .into_iter()
                    .map(definition)
                    .collect::<Option<_>>()?,
            };
            codes.push((owner, uses));
        }
        Some((codes, UnitKeys::from_keys(keys)))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, SystemTime};

    use super::*;

    /// A project in a directory of its own, with a cache beside it.
    struct Project {
        root: tempfile::TempDir,
        cache: tempfile::TempDir,
        /// The next modification time to give a file, so that each write changes it.
        time: SystemTime,
        /// The Python environment of the project, if it has one.
        python: Option<PathBuf>,
        /// The directory of the project that is checked, if not all of it.
        checked: Option<&'static str>,
    }

    impl Project {
        fn new(files: &[(&str, &str)]) -> Project {
            let mut project = Project {
                root: tempfile::tempdir().unwrap(),
                cache: tempfile::tempdir().unwrap(),
                time: SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000),
                python: None,
                checked: None,
            };
            for (path, text) in files {
                project.write(path, text);
            }
            project
        }

        fn write(&mut self, path: &str, text: &str) {
            self.time += Duration::from_secs(1);
            self.write_at(path, text, self.time);
        }

        /// Write a file with a modification time.
        fn write_at(&self, path: &str, text: &str, time: SystemTime) {
            let path = self.root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(time)
                .unwrap();
        }

        /// Check the project with its cache, and check that it finds what a check without one finds.
        /// Returns the way the run went and its findings.
        fn check(&self) -> (Path, Vec<String>) {
            let options = Config {
                root: self.root.path().to_path_buf(),
                python: self.python.clone(),
                ..Config::default()
            };
            let paths = vec![self.root.path().join(self.checked.unwrap_or(""))];
            let mut timings = Timings::new(true);
            let warm = run(self.cache.path(), &options, &paths, &mut timings);
            let cold =
                super::super::check(&options, &paths, &mut Timings::new(false), false).findings;
            assert_eq!(
                warm, cold,
                "the cache gives the findings of a check without it"
            );
            let shown = warm
                .iter()
                .map(|finding| {
                    let path = finding.path.strip_prefix(self.root.path()).unwrap();
                    format!(
                        "{}:{}:{} {}",
                        path.display(),
                        finding.line,
                        finding.column,
                        finding.name
                    )
                })
                .collect();
            (timings.taken().expect("a run with a cache"), shown)
        }
    }

    const A: &str = "from b import used\n\n\ndef unused_a():\n    return used()\n";
    const B: &str = "def used():\n    return 1\n\n\ndef unused_b():\n    pass\n";

    #[test]
    fn unchanged_project_gives_findings_of_last_run() {
        let project = Project::new(&[("a.py", A), ("b.py", B)]);
        let (path, cold) = project.check();
        assert_eq!(path, Path::Cold);
        // `used` is used only by `unused_a`, so it is unused too.
        assert_eq!(
            cold,
            ["a.py:4:5 unused_a", "b.py:1:5 used", "b.py:5:5 unused_b"]
        );
        let (path, warm) = project.check();
        assert_eq!(path, Path::Unchanged);
        assert_eq!(warm, cold);
    }

    #[test]
    fn comment_moves_findings() {
        let mut project = Project::new(&[("a.py", A), ("b.py", B)]);
        project.check();
        project.write("b.py", &format!("# A comment.\n{B}"));
        let (path, findings) = project.check();
        assert_eq!(path, Path::Positions);
        assert_eq!(
            findings,
            ["a.py:4:5 unused_a", "b.py:2:5 used", "b.py:6:5 unused_b"]
        );
        assert_eq!(project.check().0, Path::Unchanged);
    }

    #[test]
    fn ignore_comment_changes_findings() {
        let mut project = Project::new(&[("a.py", A), ("b.py", B)]);
        project.check();
        let ignored = B.replace(
            "def unused_b():",
            "def unused_b():  # unref: ignore[unused-function]",
        );
        project.write("b.py", &ignored);
        let (path, findings) = project.check();
        assert_eq!(path, Path::Partial);
        assert_eq!(findings, ["a.py:4:5 unused_a", "b.py:1:5 used"]);
        // Another code in the comment ignores nothing, which is a finding of its own.
        project.write("b.py", &ignored.replace("unused-function", "unused-class"));
        let (_, findings) = project.check();
        assert_eq!(findings.len(), 4);
        project.write("b.py", B);
        let (_, findings) = project.check();
        assert_eq!(
            findings,
            ["a.py:4:5 unused_a", "b.py:1:5 used", "b.py:5:5 unused_b"]
        );
    }

    #[test]
    fn edits_give_findings_of_a_check_without_cache() {
        let mut project = Project::new(&[("a.py", A), ("b.py", B)]);
        project.check();
        // A body that reads another definition.
        project.write(
            "a.py",
            &A.replace("return used()", "return used(), unused_b"),
        );
        let (path, _) = project.check();
        assert_eq!(path, Path::Partial);
        // A new definition.
        project.write("b.py", &format!("{B}\n\ndef new():\n    pass\n"));
        let (_, findings) = project.check();
        assert!(findings.contains(&"b.py:9:5 new".to_string()));
        // A removed import.
        project.write("a.py", "def unused_a():\n    return 1\n");
        project.check();
        // A new file, and a removed one.
        project.write("c.py", "from b import new\nnew()\n");
        let (_, findings) = project.check();
        assert!(!findings.contains(&"b.py:9:5 new".to_string()));
        fs::remove_file(project.root.path().join("c.py")).unwrap();
        let (_, findings) = project.check();
        assert!(findings.contains(&"b.py:9:5 new".to_string()));
        assert_eq!(project.check().0, Path::Unchanged);
    }

    #[test]
    fn file_that_does_not_parse_is_kept() {
        let mut project = Project::new(&[("a.py", A), ("b.py", B)]);
        project.write("c.py", "def (:\n");
        let (_, cold) = project.check();
        assert_eq!(cold.len(), 4);
        let (path, warm) = project.check();
        assert_eq!(path, Path::Unchanged);
        assert_eq!(warm, cold);
        project.write("c.py", "def fixed():\n    pass\n");
        let (_, findings) = project.check();
        assert!(findings.contains(&"c.py:1:5 fixed".to_string()));
    }

    #[test]
    fn same_size_and_modification_time_is_not_trusted_alone() {
        let project = Project::new(&[("a.py", A), ("b.py", B)]);
        project.check();
        // As fast a rewrite as a formatter or a checkout makes: the same size and the same time.
        let renamed = B.replace("unused_b", "unused_c");
        project.write_at("b.py", &renamed, project.time);
        let (path, findings) = project.check();
        assert_ne!(path, Path::Unchanged);
        assert_eq!(
            findings,
            ["a.py:4:5 unused_a", "b.py:1:5 used", "b.py:5:5 unused_c"]
        );
    }

    #[test]
    fn file_modified_just_before_the_cache_was_written_is_parsed_again() {
        let project = Project::new(&[("a.py", A), ("b.py", B)]);
        project.write_at("b.py", B, SystemTime::now());
        let (_, cold) = project.check();
        let (path, warm) = project.check();
        assert_ne!(path, Path::Unchanged);
        assert_eq!(warm, cold);
    }

    #[test]
    fn module_added_to_a_listed_directory_is_found() {
        let mut project = Project::new(&[
            ("pkg/__init__.py", ""),
            ("pkg/helpers.py", "def x():\n    pass\n"),
            (
                "pkg/run.py",
                "from helpers import x\n\nx()\n\nif __name__ == \"__main__\":\n    pass\n",
            ),
        ]);
        let environment = tempfile::tempdir().unwrap();
        let site_packages = environment.path().join("lib/python3.12/site-packages");
        fs::create_dir_all(&site_packages).unwrap();
        let old = project.time;
        let set_time = |path: &std::path::Path| {
            fs::File::open(path).unwrap().set_modified(old).unwrap();
        };
        set_time(&site_packages);
        project.python = Some(environment.path().to_path_buf());
        let (_, cold) = project.check();
        assert!(!cold.iter().any(|finding| finding.ends_with(" x")));
        assert_eq!(project.check().0, Path::Unchanged);
        // A module of the name appears outside the project, and the directory keeps its modification
        // time, as when it is added in the tick that the directory was stamped in.
        let module = site_packages.join("helpers.py");
        fs::write(&module, "def other():\n    pass\n").unwrap();
        set_time(&module);
        set_time(&site_packages);
        let (path, warm) = project.check();
        assert_ne!(path, Path::Unchanged);
        assert!(warm.contains(&"pkg/helpers.py:1:5 x".to_string()));
    }

    #[test]
    fn package_marker_above_the_checked_paths_is_watched() {
        let mut project = Project::new(&[
            ("pkg/sub/__init__.py", ""),
            ("pkg/sub/a.py", "from sub.b import f\n\nf()\n"),
            ("pkg/sub/b.py", "def f():\n    pass\n"),
        ]);
        project.checked = Some("pkg/sub");
        let (_, cold) = project.check();
        assert_eq!(cold, Vec::<String>::new());
        assert_eq!(project.check().0, Path::Unchanged);
        // An `__init__.py` above the checked directory, which discovery does not see, names the
        // modules again, so that `sub.b` is no longer one of them.
        project.write("pkg/__init__.py", "");
        let (path, warm) = project.check();
        assert_ne!(path, Path::Unchanged);
        assert_eq!(warm, ["pkg/sub/b.py:1:5 f"]);
        assert_eq!(project.check().0, Path::Unchanged);
        fs::remove_file(project.root.path().join("pkg/__init__.py")).unwrap();
        let (path, warm) = project.check();
        assert_ne!(path, Path::Unchanged);
        assert_eq!(warm, Vec::<String>::new());
    }

    #[test]
    fn package_marker_with_a_changed_file_is_watched() {
        let mut project = Project::new(&[
            ("pkg/sub/__init__.py", ""),
            ("pkg/sub/a.py", "from sub.b import f\n\nf()\n"),
            ("pkg/sub/b.py", "def f():\n    pass\n"),
        ]);
        project.checked = Some("pkg/sub");
        project.check();
        // Only the positions of a file change, beside the new `__init__.py`.
        project.write("pkg/__init__.py", "");
        project.write("pkg/sub/b.py", "\ndef f():\n    pass\n");
        let (path, warm) = project.check();
        assert_ne!(path, Path::Positions);
        assert_eq!(warm, ["pkg/sub/b.py:2:5 f"]);
    }

    const RUN: &str = "from helpers import helper\n\nif __name__ == \"__main__\":\n    pass\n";
    const MAIN: &str = "from pkg.run import helper\n\nhelper()\n";
    const HELPERS: &str = "def helper():\n    pass\n\n\ndef other():\n    pass\n";

    #[test]
    fn sibling_added_beside_a_script_is_imported() {
        let mut project = Project::new(&[
            ("pkg/__init__.py", ""),
            ("pkg/run.py", RUN),
            ("main.py", MAIN),
        ]);
        let (_, cold) = project.check();
        assert_eq!(cold, Vec::<String>::new());
        // `from helpers import helper` in the script now imports the module beside it.
        project.write("pkg/helpers.py", HELPERS);
        let (_, warm) = project.check();
        assert_eq!(warm, ["pkg/helpers.py:5:5 other"]);
        fs::remove_file(project.root.path().join("pkg/helpers.py")).unwrap();
        let (_, warm) = project.check();
        assert_eq!(warm, cold);
    }

    #[test]
    fn records_keep_the_imports_that_a_script_and_its_siblings_were_parsed_with() {
        // The check makes the imports of the script, and of the module beside it that it imports,
        // relative, and the cache keeps them as they are written, which the next run makes relative.
        let project = Project::new(&[
            ("pkg/__init__.py", ""),
            ("pkg/run.py", RUN),
            (
                "pkg/helpers.py",
                "from tools import tool\n\n\ndef helper():\n    tool()\n",
            ),
            ("pkg/tools.py", "def tool():\n    pass\n"),
            ("main.py", MAIN),
        ]);
        project.check();
        let options = Config {
            root: project.root.path().to_path_buf(),
            ..Config::default()
        };
        let paths = vec![project.root.path().join("")];
        let header = header(&options, &paths).unwrap();
        let began = Store::open(project.cache.path(), &header);
        let store = began.store().expect("the cache was written");
        for row in &store.index().files {
            let facts = analyze_file(&Arc::from(FilePath::new(&row.path))).unwrap();
            let kept: Vec<Vec<u8>> = row.records[..2]
                .iter()
                .map(|record| {
                    let Record::Stored { offset, length } = *record else {
                        panic!("a record of a written cache is stored")
                    };
                    store.record(offset, length).unwrap().to_vec()
                })
                .collect();
            assert_eq!(kept[0], encode_facts(&facts), "{}", row.path);
            assert_eq!(kept[1], encode_reads(&facts.reads), "{}", row.path);
        }
    }

    #[test]
    fn module_outside_the_project_takes_the_import_of_a_script() {
        let mut project = Project::new(&[
            ("pkg/__init__.py", ""),
            ("pkg/run.py", RUN),
            ("pkg/helpers.py", HELPERS),
            ("main.py", MAIN),
        ]);
        let environment = tempfile::tempdir().unwrap();
        let site_packages = environment.path().join("lib/python3.12/site-packages");
        fs::create_dir_all(&site_packages).unwrap();
        let old = project.time;
        let set_time = |path: &std::path::Path| {
            fs::File::open(path).unwrap().set_modified(old).unwrap();
        };
        set_time(&site_packages);
        project.python = Some(environment.path().to_path_buf());
        let (_, cold) = project.check();
        assert_eq!(cold, ["pkg/helpers.py:5:5 other"]);
        // A module of the name outside the project comes first, so the script imports it instead.
        let module = site_packages.join("helpers.py");
        fs::write(&module, "def helper():\n    pass\n").unwrap();
        set_time(&module);
        let (_, warm) = project.check();
        assert_eq!(
            warm,
            ["pkg/helpers.py:1:5 helper", "pkg/helpers.py:5:5 other"]
        );
        fs::remove_file(&module).unwrap();
        let (_, warm) = project.check();
        assert_eq!(warm, cold);
    }

    #[test]
    fn class_outside_the_project_that_gains_a_method_is_read_again() {
        let mut project = Project::new(&[
            (
                "a.py",
                "from outside import Base\n\n\nclass C(Base):\n    def run(self):\n        pass\n\n\nC()\n",
            ),
            ("b.py", "from a import C\n\n\ndef go(c: C):\n    c.run()\n"),
        ]);
        let environment = tempfile::tempdir().unwrap();
        let site_packages = environment.path().join("lib/python3.12/site-packages");
        fs::create_dir_all(&site_packages).unwrap();
        let old = project.time;
        let set_time = |path: &std::path::Path| {
            fs::File::open(path).unwrap().set_modified(old).unwrap();
        };
        // The base class is from a module that the module imported by the project imports.
        let outside = site_packages.join("outside.py");
        fs::write(&outside, "from deep import Base\n").unwrap();
        set_time(&outside);
        set_time(&site_packages);
        project.python = Some(environment.path().to_path_buf());
        let (_, cold) = project.check();
        assert_eq!(cold, ["a.py:5:9 run", "b.py:4:5 go"]);
        assert_eq!(project.check().0, Path::Unchanged);
        // The base class appears, and calls the method itself.
        let deep = site_packages.join("deep.py");
        fs::write(
            &deep,
            "class Base:\n    def __init__(self):\n        self.run()\n\n    def run(self):\n        pass\n",
        )
        .unwrap();
        set_time(&deep);
        set_time(&site_packages);
        let (path, warm) = project.check();
        assert_eq!(path, Path::Partial);
        assert_eq!(warm, ["b.py:4:5 go"]);
        // It no longer has the method.
        fs::write(&deep, "class Base:\n    pass\n").unwrap();
        set_time(&deep);
        let (_, warm) = project.check();
        assert_eq!(warm, cold);
    }

    #[test]
    fn unreadable_cache_gives_a_cold_run() {
        let project = Project::new(&[("a.py", A), ("b.py", B)]);
        project.check();
        for entry in fs::read_dir(project.cache.path()).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                fs::write(entry.path().join("data"), b"UNREFD02 garbage").unwrap();
            }
        }
        let (path, _) = project.check();
        assert_eq!(path, Path::Cold);
        assert_eq!(project.check().0, Path::Unchanged);
    }
}

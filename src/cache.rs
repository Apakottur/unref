//! Cache what the parser and the syntax tree walk find in each source file.
//! Separate entries hold the symbols of the modules outside the project, the resolved uses and the
//! findings of the last check.

use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rustc_hash::FxHashMap;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tempfile::NamedTempFile;
use twox_hash::XxHash3_64;

use crate::files::FileFacts;
use crate::sync::lock;

/// How many files the facts of the sources are spread over. Creating a file for each source takes longer
/// than parsing it, and one file for all of them would be rewritten on each edit.
const SHARDS: usize = 64;

/// Batch many small records into each write.
const WRITE_BUFFER: usize = 128 * 1024;

/// Let a worker write the cache while the check continues. With one thread, write it now to
/// free the encoded records before the next phase of the check.
pub(crate) fn schedule<'scope>(scope: &rayon::Scope<'scope>, write: impl FnOnce() + Send + 'scope) {
    if rayon::current_num_threads() == 1 {
        write();
    } else {
        scope.spawn(move |_| write());
    }
}

/// The cache is optional. Any failure to read or write it leaves the check working as usual.
pub(crate) struct Cache {
    directory: PathBuf,
    build: u64,
    shards: Vec<Table>,
    /// The symbols of the modules outside the project, which seldom change and share one file.
    pub(crate) externals: Arc<Table>,
    pub(crate) contents: Arc<Contents>,
    listings: Table,
}

impl Cache {
    pub(crate) fn open(root: &Path) -> Option<Self> {
        // Development builds can change what the walk finds without changing the version.
        let binary = fs::metadata(std::env::current_exe().ok()?).ok()?;
        // Semantic fingerprint revision: older entries must not share interface identities.
        let version = format!(
            "semantic-v1-{}-{}-{:?}",
            env!("CARGO_PKG_VERSION"),
            binary.len(),
            binary.modified().ok()?
        );
        let directory = root.join("unref-v2");
        if !directory.is_dir() {
            fs::create_dir_all(&directory).ok()?;
            // The layout before this one had a file for each source.
            let _ = fs::remove_dir_all(root.join("unref-v1"));
        }
        if let Ok(mut ignore) = fs::File::create_new(directory.join(".gitignore")) {
            let _ = ignore.write_all(b"*\n");
        }
        let build = XxHash3_64::oneshot(version.as_bytes());
        let shards = (0..SHARDS)
            .map(|index| Table::new(directory.join(format!("sources-{index:02x}")), build))
            .collect();
        let externals = Arc::new(Table::new(directory.join("externals"), build));
        // A file made now has the time of the file system, which the times of the sources are compared with.
        let clock = NamedTempFile::new_in(&directory)
            .ok()
            .and_then(|file| change_of(&file.as_file().metadata().ok()?));
        let listings = Table::new(directory.join("listings"), build);
        let contents = Arc::new(Contents {
            table: Table::new(directory.join("contents"), build),
            clock,
        });
        Some(Self {
            directory,
            build,
            shards,
            externals,
            contents,
            listings,
        })
    }

    /// The last check in this directory. Sharing a directory can evict a check, but the
    /// key still has to match for another check to reuse its findings.
    pub(crate) fn findings(&self, key: u64) -> Entry {
        Entry {
            file: self.directory.join("findings"),
            key: self.build ^ key,
        }
    }

    /// The key of a source, by the hash of its contents.
    pub(crate) fn source_key(&self, path: &Path, contents: u64) -> u64 {
        XxHash3_64::oneshot_with_seed(self.build ^ path_hash(path), &contents.to_le_bytes())
    }

    /// The facts of a source, encoded, if they were kept with this key.
    pub(crate) fn source(&self, path: &Path, key: u64) -> Option<Vec<u8>> {
        let (shard, name) = self.shard_of(path);
        shard.read(name, key, |data| Some(data.to_vec()))
    }

    /// Decode the facts of a source, if they were kept with this key.
    pub(crate) fn facts(&self, path: &Path, key: u64) -> Option<FileFacts> {
        let (shard, name) = self.shard_of(path);
        shard.get(name, key)
    }

    /// Keep the facts of a source, in place of those that it had before. They are written by `save`.
    pub(crate) fn keep(&self, path: &Path, key: u64, facts: &FileFacts) {
        let (shard, name) = self.shard_of(path);
        shard.keep(name, key, facts);
    }

    /// Write the shards that have new facts, with the facts that they had of other sources.
    /// One worker writes them in turn so the rest can analyze the project.
    pub(crate) fn save(self) {
        for shard in &self.shards {
            shard.save();
        }
        self.contents.table.save();
        self.listings.save();
    }

    /// Get what some patterns select in a directory, from the last check if the directory did not change
    /// since. `list` also tells whether what it finds depends on nothing outside the directory.
    pub(crate) fn listing<T: Serialize + DeserializeOwned>(
        &self,
        directory: &Path,
        patterns: u64,
        list: impl FnOnce() -> (T, bool),
    ) -> T {
        let Some((stamp, is_settled)) = self.contents.stamp(directory) else {
            return list().0;
        };
        let (name, key) = (path_hash(directory), stamp ^ patterns);
        if let Some(listing) = self.listings.get(name, key) {
            return listing;
        }
        let (listing, is_own) = list();
        if is_settled && is_own {
            self.listings.keep(name, key, &listing);
        }
        listing
    }

    /// The shard of a source, and its name in it.
    fn shard_of(&self, path: &Path) -> (&Table, u64) {
        let name = path_hash(path);
        let index = usize::try_from(name % SHARDS as u64).unwrap_or(0);
        (&self.shards[index], name)
    }
}

fn path_hash(path: &Path) -> u64 {
    XxHash3_64::oneshot(path.as_os_str().as_encoded_bytes())
}

/// The hash of the contents of each file that a check read, by a stamp of the file, so that a file with the
/// same stamp is not read again.
pub(crate) struct Contents {
    table: Table,
    /// The change of a file made when the check started.
    clock: Option<Change>,
}

/// The last change of a file, and its stamp.
#[cfg_attr(not(unix), allow(dead_code, reason = "only made on Unix"))]
struct Change {
    device: u64,
    time: Duration,
    stamp: u64,
}

/// An edit can preserve the size and the modification time of a file, but not the time of its last change,
/// which only the system sets.
#[cfg(unix)]
fn change_of(metadata: &fs::Metadata) -> Option<Change> {
    use std::os::unix::fs::MetadataExt;
    let time = Duration::new(
        metadata.ctime().try_into().ok()?,
        metadata.ctime_nsec().try_into().ok()?,
    );
    let mut hash = XxHash3_64::new();
    (metadata.dev(), metadata.ino(), metadata.size(), time).hash(&mut hash);
    (metadata.mtime(), metadata.mtime_nsec()).hash(&mut hash);
    Some(Change {
        device: metadata.dev(),
        time,
        stamp: hash.finish(),
    })
}

/// Other systems do not give the time of the last change, so every file is read.
#[cfg(not(unix))]
fn change_of(_: &fs::Metadata) -> Option<Change> {
    None
}

impl Contents {
    /// Get the hash of the contents of a file, with the contents if they had to be read.
    pub(crate) fn hash(&self, path: &Path) -> io::Result<(u64, Option<Vec<u8>>)> {
        let name = path_hash(path);
        // Taken before the read, as a change during the read gives the file another stamp.
        let stamp = self.stamp(path);
        if let Some((stamp, _)) = stamp
            && let Some(hash) = self.table.get(name, stamp)
        {
            return Ok((hash, None));
        }
        let contents = fs::read(path)?;
        let hash = XxHash3_64::oneshot(&contents);
        if let Some((stamp, true)) = stamp {
            self.table.keep(name, stamp, &hash);
        }
        Ok((hash, Some(contents)))
    }

    /// The stamp of a file or directory, and whether it can be kept. One that changed in the same tick of the
    /// clock of the file system as the start of the check could change again with the same stamp, the problem
    /// that git calls "racy", so only one that changed in an earlier tick is kept. One on another file system
    /// can have ticks of another length, so it is not kept.
    fn stamp(&self, path: &Path) -> Option<(u64, bool)> {
        let change = change_of(&fs::metadata(path).ok()?)?;
        let is_settled = self
            .clock
            .as_ref()
            .is_some_and(|clock| clock.device == change.device && change.time < clock.time);
        Some((change.stamp, is_settled))
    }
}

/// A file of records, each kept by a name with the key that it is valid for.
pub(crate) struct Table {
    file: PathBuf,
    build: u64,
    /// The records that the file had when it was first asked for one.
    stored: OnceLock<Stored>,
    /// The records to write, by their names.
    new: Mutex<FxHashMap<u64, Vec<u8>>>,
}

impl Table {
    fn new(file: PathBuf, build: u64) -> Self {
        Self {
            file,
            build,
            stored: OnceLock::new(),
            new: Mutex::default(),
        }
    }

    /// Decode a record, if it was kept with this key.
    pub(crate) fn get<T: DeserializeOwned>(&self, name: u64, key: u64) -> Option<T> {
        self.read(name, key, |data| postcard::from_bytes(data).ok())
    }

    fn read<T>(&self, name: u64, key: u64, decode: impl Fn(&[u8]) -> Option<T>) -> Option<T> {
        let stored = self.stored().get(name);
        if let Some(data) = stored.and_then(|record| verified(record, key)) {
            return decode(data);
        }
        decode(verified(lock(&self.new).get(&name)?, key)?)
    }

    /// Keep a record in place of the one that the name had before. It is written by `save`.
    pub(crate) fn keep(&self, name: u64, key: u64, value: &impl Serialize) {
        if let Some(record) = record(value, key) {
            lock(&self.new).insert(name, record);
        }
    }

    /// Write the new records, if there are any, with those that the file had by other names.
    pub(crate) fn save(&self) {
        let new = std::mem::take(&mut *lock(&self.new));
        if new.is_empty() {
            return;
        }
        let stored = self.stored();
        let mut records: Vec<(u64, &[u8])> = stored
            .records
            .iter()
            .filter(|(name, _)| !new.contains_key(name))
            .map(|(&name, range)| (name, &stored.bytes[range.clone()]))
            .chain(new.iter().map(|(&name, record)| (name, record.as_slice())))
            .collect();
        records.sort_unstable_by_key(|&(name, _)| name);
        let sizes: Vec<(u64, usize)> = records
            .iter()
            .map(|(name, record)| (*name, record.len()))
            .collect();
        let Some(header) = record(&sizes, self.build) else {
            return;
        };
        persist(&self.file, |temp| {
            let mut file = BufWriter::with_capacity(WRITE_BUFFER, temp);
            file.write_all(&(header.len() as u64).to_le_bytes())?;
            file.write_all(&header)?;
            for (_, record) in records {
                file.write_all(record)?;
            }
            file.flush()
        });
    }

    fn stored(&self) -> &Stored {
        self.stored
            .get_or_init(|| Stored::read(&self.file, self.build).unwrap_or_default())
    }
}

/// The contents of the file of a table: the size of its header, the header, which has the name and the
/// size of each record, and the records.
#[derive(Default)]
struct Stored {
    bytes: Vec<u8>,
    records: FxHashMap<u64, Range<usize>>,
}

impl Stored {
    /// Read a table, or None if it is not there, is damaged or is of another build. Each record is
    /// verified when it is asked for.
    fn read(file: &Path, build: u64) -> Option<Self> {
        let bytes = fs::read(file).ok()?;
        let (size, rest) = bytes.split_first_chunk::<8>()?;
        let size = usize::try_from(u64::from_le_bytes(*size)).ok()?;
        let header = verified(rest.get(..size)?, build)?;
        let sizes: Vec<(u64, usize)> = postcard::from_bytes(header).ok()?;
        let mut start = 8 + size;
        let mut records = FxHashMap::default();
        for (name, size) in sizes {
            let end = start.checked_add(size)?;
            if end > bytes.len() {
                return None;
            }
            records.insert(name, start..end);
            start = end;
        }
        Some(Self { bytes, records })
    }

    fn get(&self, name: u64) -> Option<&[u8]> {
        Some(&self.bytes[self.records.get(&name)?.clone()])
    }
}

/// Encode a value, followed by a checksum of it and of its key.
fn record(value: &impl Serialize, key: u64) -> Option<Vec<u8>> {
    let mut data = postcard::to_allocvec(value).ok()?;
    let checksum = XxHash3_64::oneshot_with_seed(key, &data);
    data.extend_from_slice(&checksum.to_le_bytes());
    Some(data)
}

/// The data of a record, or None if it is damaged or has another key.
fn verified(record: &[u8], key: u64) -> Option<&[u8]> {
    let (data, checksum) = record.split_last_chunk::<8>()?;
    (XxHash3_64::oneshot_with_seed(key, data) == u64::from_le_bytes(*checksum)).then_some(data)
}

/// Replace a file at once, as a concurrent check should see either the previous one or the new one.
fn persist(file: &Path, write: impl FnOnce(&mut NamedTempFile) -> io::Result<()>) {
    if let Ok(mut temp) = NamedTempFile::new_in(file.parent().expect("file under cache"))
        && write(&mut temp).is_ok()
    {
        let _ = temp.persist(file);
    }
}

pub(crate) struct Entry {
    file: PathBuf,
    key: u64,
}

impl Entry {
    /// Keep the large table of resolved uses separate so an unchanged check never reads it.
    pub(crate) fn uses(&self, project: u64) -> Self {
        Self {
            file: self.file.with_file_name("uses"),
            key: self.key ^ project,
        }
    }

    /// Verify the entry key and the encoded data together before decoding anything.
    pub(crate) fn read_bytes(&self) -> Option<Vec<u8>> {
        let mut bytes = fs::read(&self.file).ok()?;
        let size = verified(&bytes, self.key)?.len();
        bytes.truncate(size);
        Some(bytes)
    }

    pub(crate) fn write(&self, value: &impl Serialize) {
        if let Some(data) = record(value, self.key) {
            persist(&self.file, |temp| temp.write_all(&data));
        }
    }

    /// The uses of each file were encoded in parallel. Stream them into one entry without
    /// allocating a second copy of the whole table.
    pub(crate) fn write_parts<'a>(
        &self,
        header: &impl Serialize,
        parts: impl Iterator<Item = &'a [u8]>,
    ) {
        let Ok(header) = postcard::to_allocvec(header) else {
            return;
        };
        persist(&self.file, |temp| {
            let mut file = BufWriter::with_capacity(WRITE_BUFFER, temp);
            let mut hash = XxHash3_64::with_seed(self.key);
            hash.write(&header);
            file.write_all(&header)?;
            for part in parts {
                hash.write(part);
                file.write_all(part)?;
            }
            file.write_all(&hash.finish().to_le_bytes())?;
            file.flush()
        });
    }
}

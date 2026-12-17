//! The cache on disk: an `index` of the files and a `data` file of their records.
//!
//! The cache root holds a `.gitignore` of `*` and one subdirectory, named by a hash of the version of
//! unref and the hash of its configuration as sixteen hex digits. Writing one removes the other
//! directories named so, and nothing else. A writer holds a lock on `lock` in it from checking that
//! `index` is the one it read to renaming the new one; a run that finds it held does not write. In it:
//!
//! - `index` is the magic number `UNREFC03`, the postcard of the identifier of `data` and of the
//!   [`Index`], and the xxh3 of that postcard. It is written to `index.tmp` and renamed over `index`, so an
//!   interrupted run leaves either the old or the new one.
//! - `data` is the magic number `UNREFD03`, a random identifier, and then the records, which the rows of
//!   the index point into. Each record is the xxh3 of its bytes and then its bytes. New records are appended. When more than half of `data` is not referenced, the
//!   referenced records are copied into a new `data` with a new identifier, which is renamed over the old
//!   one before the new `index` is. An index whose identifier does not match `data` is not read, so a run
//!   interrupted between the two renames leaves a cache that is treated as missing.
//!
//! Records past the end of what an index refers to, left by an interrupted run, are never read, and the
//! next compaction drops them. Reading the cache never fails the check: any problem gives `None`.
//!
//! The files are not synced to disk, as a sync of `data` takes longer than the rest of the write. A
//! crash of the system can then leave an `index` whose records were not all written: a record whose
//! bytes do not match its hash, as an `index` that does not match its own, is not read, so it is
//! computed again.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::Hasher as _;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use rayon::prelude::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use twox_hash::XxHash3_64;

use crate::models::Finding;
use crate::names::Names;

const INDEX_MAGIC: &[u8; 8] = b"UNREFC03";
const DATA_MAGIC: &[u8; 8] = b"UNREFD03";
/// The length of the hash that starts each record.
const CHECK: usize = 8;
/// The length of the magic number and the identifier at the start of `data`.
const DATA_HEADER: usize = 16;

/// What a cache was written for. A cache written for another header is not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Header {
    pub version: String,
    pub config_hash: u64,
    pub search_path_hash: u64,
}

impl Header {
    /// The name of the subdirectory of the cache root for this version and configuration.
    fn directory(&self, root: &Path) -> PathBuf {
        let mut hasher = XxHash3_64::new();
        hasher.write(self.version.as_bytes());
        hasher.write(&[0]);
        hasher.write(&self.config_hash.to_le_bytes());
        root.join(format!("{:016x}", hasher.finish()))
    }
}

/// Where a record of a file is in `data`.
///
/// A row read from the cache has its records `Stored`. To give a row a new record, the caller pushes its
/// bytes to the list it passes to [`Store::write`] and sets the record to `Pending` with their position in
/// that list; `write` appends the bytes to `data` and stores the row with the offset they land at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Record {
    Stored { offset: u64, length: u32 },
    Pending(usize),
}

/// A file in the cache: what it was when read, its hashes, and its records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileRow {
    pub id: u32,
    pub path: String,
    pub size: u64,
    pub mtime_ns: u64,
    /// A hash of the inode and the change time of the file, where the system has them.
    pub identity: u64,
    /// A hash of the imports that `import_siblings` made relative in the file, or 0 for none. They
    /// change what the file stands for to the files that import from it, as its interface does.
    pub siblings_hash: u64,
    /// The interface, reads, uses and roots of the file.
    pub records: [Record; 4],
}

/// What the cache keeps of the whole project, beyond its files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Globals {
    /// The module names of each file, by its row: its name, whether it is a package, and its names
    /// from the project root and from the innermost directory without an `__init__.py`.
    pub module_names: Vec<(String, bool, Option<String>, Option<String>)>,
    /// The directories of the project that modules are imported from, which start the search path.
    pub import_roots: Vec<String>,
    /// Each module outside the project that the last run looked for, and what it found.
    pub externals: Vec<ExternalEntry>,
    /// The directories that were looked in for modules outside the project, each with its
    /// modification time and identity, taken before it was listed, or `u64::MAX` twice for one that
    /// is listed again.
    pub listings: Vec<(String, u64, u64)>,
    /// Each directory that naming the modules checked for an `__init__.py`, with whether it had one.
    pub packages: Vec<(String, bool)>,
    /// Each top-level name that was looked for in the directories of the project, with whether it was
    /// found there.
    pub in_project: Vec<(String, bool)>,
    /// The modules outside the project that were read, each with its record.
    pub external_modules: Vec<ExternalRow>,
    /// The files that could not be read or do not parse, with their findings.
    pub errors: Vec<ErrorRow>,
    /// For each of the findings, the file, by its id, and the index of the definition that it is at,
    /// if it is at one.
    pub anchors: Vec<Option<(u32, u32)>>,
    /// Whether any file has a reveal comment.
    pub reveals: bool,
    /// When the index was written, in nanoseconds since the epoch. It is not in the header, which
    /// a cache must match to be read.
    pub written_ns: u64,
}

/// A module outside the project that was looked for: its dotted name, and where it was found, if it
/// was: its file, if it has one, with the modification time and identity of the file, and whether it
/// is a package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ExternalEntry {
    pub name: String,
    pub found: Option<(Option<StampedFile>, bool)>,
}

/// A file, with its size and modification time.
pub(crate) type StampedFile = (String, u64, u64);

/// The source of a module outside the project, with its record: its size and modification time when
/// it was read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ExternalRow {
    pub path: String,
    pub size: u64,
    pub mtime_ns: u64,
    pub identity: u64,
    pub record: Record,
}

/// A file that could not be read or does not parse, with its size and modification time then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ErrorRow {
    pub path: String,
    pub size: u64,
    pub mtime_ns: u64,
    pub identity: u64,
    pub finding: Finding,
}

/// Everything in `index`.
#[derive(Serialize, Deserialize)]
pub(crate) struct Index {
    pub header: Header,
    pub files: Vec<FileRow>,
    pub names: StoredNames,
    pub globals: Globals,
    pub findings: Vec<Finding>,
}

/// The names of an index: their bytes as `Names::to_bytes` writes them, which are read into a table only
/// when a run needs it, or a table to write.
pub(crate) enum StoredNames {
    Bytes(Vec<u8>),
    Table(Arc<Names>),
}

impl StoredNames {
    /// The table of the names, or None if their bytes do not read as one.
    pub(crate) fn table(&self) -> Option<Arc<Names>> {
        match self {
            StoredNames::Bytes(bytes) => Names::from_bytes(bytes).map(Arc::new),
            StoredNames::Table(table) => Some(table.clone()),
        }
    }

    /// The names, to write them again as they are.
    pub(crate) fn same(&self) -> StoredNames {
        match self {
            StoredNames::Bytes(bytes) => StoredNames::Bytes(bytes.clone()),
            StoredNames::Table(table) => StoredNames::Table(table.clone()),
        }
    }
}

impl Serialize for StoredNames {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            StoredNames::Bytes(bytes) => serializer.serialize_bytes(bytes),
            StoredNames::Table(table) => serializer.serialize_bytes(&table.to_bytes()),
        }
    }
}

impl<'de> Deserialize<'de> for StoredNames {
    /// Read the bytes borrowed from the input, so a length in them never allocates more than the input.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<StoredNames, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = StoredNames;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<StoredNames, E> {
                Ok(StoredNames::Bytes(bytes.to_vec()))
            }
        }
        deserializer.deserialize_bytes(Visitor)
    }
}

/// The length and modification time of `index`, to tell whether another run replaced it.
pub(crate) type Stamp = (u64, Option<SystemTime>);

fn stamp(path: &Path) -> Option<Stamp> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()))
}

/// Decode the body of `index` with a limit on what it may claim, as `decode` does.
fn decode_index(body: &[u8]) -> Option<((u64, Index), usize)> {
    decode(body)
}

/// Decode postcard, returning the value and the count of bytes read. Every length in postcard is
/// checked against the bytes left before anything is borrowed or read, and serde allocates a sequence
/// only as its elements decode, each of which takes at least a byte, so a garbage length fails rather
/// than allocating more than about the size of the input.
pub(crate) fn decode<T: serde::de::DeserializeOwned>(body: &[u8]) -> Option<(T, usize)> {
    let (value, rest) = postcard::take_from_bytes(body).ok()?;
    Some((value, body.len() - rest.len()))
}

/// Decode a whole record, or None if it does not decode or has bytes left over.
pub(crate) fn decode_whole<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    let (value, read) = decode(bytes)?;
    (read == bytes.len()).then_some(value)
}

/// Encode a record.
pub(crate) fn encode<T: Serialize + ?Sized>(value: &T) -> Vec<u8> {
    postcard::to_allocvec(value).unwrap_or_default()
}

/// A cache read from disk.
///
/// `index` is read whole into memory, and `data` too when a record is first asked for, as a run that
/// finds nothing changed reads none. Mapping them would avoid the copy, but needs `unsafe`, which the
/// crate forbids.
pub(crate) struct Store {
    index: Index,
    data_id: u64,
    data_path: PathBuf,
    /// The length of `data` when it was opened. The records that `index` refers to are in it.
    data_length: u64,
    /// `data`, once read, or None if it could not be read again as it was.
    data: OnceLock<Option<Vec<u8>>>,
    index_stamp: Stamp,
}

/// What a run found of the cache when it began, which [`Store::write`] checks is still there.
pub(crate) enum Begin {
    /// A cache that was read.
    Read(Box<Store>),
    /// No `index` at all.
    Absent,
    /// An `index` that could not be read, or was written for another header. A write replaces it if it
    /// is still the same file.
    Unreadable(Stamp),
}

impl Begin {
    pub(crate) fn store(&self) -> Option<&Store> {
        match self {
            Begin::Read(store) => Some(store),
            Begin::Absent | Begin::Unreadable(_) => None,
        }
    }
}

impl Store {
    /// Read the cache under `root` for `header`. If it is missing, cannot be read, or was written for
    /// another header, say so instead.
    pub(crate) fn open(root: &Path, header: &Header) -> Begin {
        let directory = header.directory(root);
        let index_path = directory.join("index");
        let Some(index_stamp) = stamp(&index_path) else {
            return Begin::Absent;
        };
        Self::read(&directory, &index_path, header, index_stamp)
            .map_or(Begin::Unreadable(index_stamp), |store| {
                Begin::Read(Box::new(store))
            })
    }

    fn read(
        directory: &Path,
        index_path: &Path,
        header: &Header,
        index_stamp: Stamp,
    ) -> Option<Store> {
        let bytes = fs::read(index_path).ok()?;
        let body = bytes.strip_prefix(INDEX_MAGIC)?;
        let (body, check) = body.split_at_checked(body.len().checked_sub(CHECK)?)?;
        if check != checksum(body) {
            return None;
        }
        let ((data_id, index), read) = decode_index(body)?;
        if read != body.len() || index.header != *header {
            return None;
        }
        let data_path = directory.join("data");
        let mut file = fs::File::open(&data_path).ok()?;
        let mut first = [0; DATA_HEADER];
        file.read_exact(&mut first).ok()?;
        if data_identifier(&first)? != data_id {
            return None;
        }
        let data_length = file.metadata().ok()?.len();
        Some(Store {
            index,
            data_id,
            data_path,
            data_length,
            data: OnceLock::new(),
            index_stamp,
        })
    }

    pub(crate) fn index(&self) -> &Index {
        &self.index
    }

    /// The whole of `data`, read when first asked for, if it is still the one that was opened.
    fn data(&self) -> Option<&[u8]> {
        self.data
            .get_or_init(|| {
                let data = fs::read(&self.data_path).ok()?;
                (data_identifier(&data)? == self.data_id).then_some(data)
            })
            .as_deref()
    }

    /// The bytes of a record, or `None` if they run past the end of `data` or do not match their hash.
    pub(crate) fn record(&self, offset: u64, length: u32) -> Option<&[u8]> {
        let start = usize::try_from(offset).ok()?;
        if start < DATA_HEADER {
            return None;
        }
        checked(
            self.data()?
                .get(start..start.checked_add(length as usize)?)?,
        )
    }

    /// The bytes of one record, read from disk on their own if `data` was not read whole yet.
    pub(crate) fn record_alone(&self, offset: u64, length: u32) -> Option<Vec<u8>> {
        if let Some(Some(_)) = self.data.get() {
            return self.record(offset, length).map(<[u8]>::to_vec);
        }
        let end = offset.checked_add(u64::from(length))?;
        if offset < DATA_HEADER as u64 || end > self.data_length {
            return None;
        }
        let mut file = fs::File::open(&self.data_path).ok()?;
        let mut first = [0; DATA_HEADER];
        file.read_exact(&mut first).ok()?;
        if data_identifier(&first)? != self.data_id {
            return None;
        }
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = vec![0; length as usize];
        file.read_exact(&mut bytes).ok()?;
        checked(&bytes)?;
        bytes.drain(..CHECK);
        Some(bytes)
    }

    /// Write `index` under `root`, appending `new_records` to `data` for the records that are `Pending`.
    ///
    /// `began` is what the run found at its start. If `index` changed on disk since then, another run
    /// wrote it, and this does nothing. It also does nothing while another run is writing: the write
    /// holds a lock on `lock` from the check of `index` to its rename.
    pub(crate) fn write(
        root: &Path,
        index: &Index,
        new_records: &[&[u8]],
        began: &Begin,
    ) -> io::Result<()> {
        let mut files = index.files.clone();
        let mut globals = index.globals.clone();
        let referenced = records(&files, &globals).copied().collect::<Vec<_>>();
        let Some(mut writing) = Writing::begin(root, &index.header, began, referenced.iter())?
        else {
            return Ok(());
        };
        writing.store(records_mut(&mut files, &mut globals), new_records)?;
        writing.finish(&WrittenIndex {
            header: &index.header,
            files: &files,
            names: &index.names,
            globals: &globals,
            findings: &index.findings,
        })
    }
}

/// A write of the cache that is under way: its lock is held, and its records are written to `data`
/// as they come, before the index that refers to them is.
pub(crate) struct Writing<'a> {
    root: PathBuf,
    directory: PathBuf,
    lock: fs::File,
    /// The cache that the run read, whose `data` the records are appended to or copied from.
    began: Option<&'a Store>,
    data_id: u64,
    file: io::BufWriter<fs::File>,
    /// Where the next record goes in `data`.
    end: u64,
    /// The new `data`, to rename over the old one, if the records are copied to one.
    temporary: Option<PathBuf>,
    /// Where each record of the old `data` was copied to in the new one.
    moved: HashMap<(u64, u32), u64>,
}

impl<'a> Writing<'a> {
    /// Start a write of the cache under `root`, with the records of `data` that the new index refers
    /// to, among `records`. None if the cache is not written: another run is writing it, or wrote it
    /// since `began`.
    ///
    /// The new records are appended to `data` if it is still the one the run read, and the records
    /// are copied to a new `data` otherwise or when more than half of it would not be referenced.
    pub(crate) fn begin<'r>(
        root: &Path,
        header: &Header,
        began: &'a Begin,
        records: impl Iterator<Item = &'r Record>,
    ) -> io::Result<Option<Self>> {
        let directory = header.directory(root);
        let index_path = directory.join("index");
        fs::create_dir_all(&directory)?;
        let gitignore = root.join(".gitignore");
        if !gitignore.exists() {
            fs::write(&gitignore, "*\n")?;
        }
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
        let current = stamp(&index_path);
        let unchanged = match began {
            Begin::Read(store) => current == Some(store.index_stamp),
            Begin::Absent => current.is_none(),
            Begin::Unreadable(before) => current == Some(*before),
        };
        if !unchanged {
            return Ok(None);
        }
        // A write that failed before its rename leaves its temporary files, which no other run is
        // writing while this one holds the lock.
        for name in ["index.tmp", "data.tmp"] {
            let _ = fs::remove_file(directory.join(name));
        }
        let began = began.store();

        // Several rows can share a record, so it is counted once.
        let old_length = began.map_or(0, |store| store.data_length);
        let mut referenced: u64 = 0;
        let mut seen = HashSet::new();
        for record in records {
            if let Record::Stored { offset, length } = *record
                && seen.insert((offset, length))
            {
                offset
                    .checked_add(u64::from(length))
                    .filter(|end| offset >= DATA_HEADER as u64 && *end <= old_length)
                    .ok_or_else(|| io::Error::other("a record is not in data"))?;
                referenced += u64::from(length);
            }
        }

        let data_path = directory.join("data");
        let on_disk = began.and_then(|store| {
            let mut file = fs::OpenOptions::new()
                .read(true)
                .append(true)
                .open(&data_path)
                .ok()?;
            let mut header = [0; DATA_HEADER];
            file.read_exact(&mut header).ok()?;
            if data_identifier(&header) != Some(store.data_id) {
                return None;
            }
            let end = file.seek(SeekFrom::End(0)).ok()?;
            Some((file, store.data_id, end))
        });
        let writing = |file, data_id, end, temporary| Writing {
            root: root.to_path_buf(),
            directory: directory.clone(),
            lock,
            began,
            data_id,
            file: io::BufWriter::with_capacity(1 << 20, file),
            end,
            temporary,
            moved: HashMap::new(),
        };
        Ok(Some(match on_disk {
            Some((file, data_id, end)) if end - DATA_HEADER as u64 <= 2 * referenced => {
                writing(file, data_id, end, None)
            }
            _ => {
                let data_id = new_identifier();
                let temporary = directory.join("data.tmp");
                let mut file = fs::File::create(&temporary)?;
                file.write_all(DATA_MAGIC)?;
                file.write_all(&data_id.to_le_bytes())?;
                writing(file, data_id, DATA_HEADER as u64, Some(temporary))
            }
        }))
    }

    /// Write the records that are `Pending`, from `new_records`, and copy the stored ones if the
    /// records go to a new `data`, and make them all `Stored` where they are now.
    pub(crate) fn store<'r>(
        &mut self,
        records: impl Iterator<Item = &'r mut Record>,
        new_records: &[&[u8]],
    ) -> io::Result<()> {
        let mut written: HashMap<usize, u64> = HashMap::new();
        for record in records {
            let (offset, length) = match *record {
                Record::Pending(position) => {
                    let bytes = new_records.get(position).copied().ok_or_else(|| {
                        io::Error::other("a pending record is not in the new records")
                    })?;
                    let length = (CHECK + bytes.len()) as u64;
                    // Several rows can share a record, so it is written once.
                    let offset = if let Some(&offset) = written.get(&position) {
                        offset
                    } else {
                        write_record(&mut self.file, bytes)?;
                        written.insert(position, self.end);
                        self.end += length;
                        self.end - length
                    };
                    (offset, length)
                }
                Record::Stored { offset, length } if self.temporary.is_some() => {
                    let offset = if let Some(&moved) = self.moved.get(&(offset, length)) {
                        moved
                    } else {
                        let content = self.stored(offset, length)?;
                        self.file.write_all(content)?;
                        self.moved.insert((offset, length), self.end);
                        self.end += u64::from(length);
                        self.end - u64::from(length)
                    };
                    (offset, u64::from(length))
                }
                Record::Stored { .. } => continue,
            };
            *record = Record::Stored {
                offset,
                length: record_length(usize::try_from(length).map_err(io::Error::other)?)?,
            };
        }
        Ok(())
    }

    /// The bytes of a record of the old `data`, with its hash, to copy.
    fn stored(&self, offset: u64, length: u32) -> io::Result<&'a [u8]> {
        let old = self
            .began
            .map_or(Some(&[][..]), Store::data)
            .ok_or_else(|| io::Error::other("data cannot be read again"))?;
        let start = usize::try_from(offset).map_err(io::Error::other)?;
        let end = start
            .checked_add(length as usize)
            .ok_or_else(|| io::Error::other("a record runs past the end of memory"))?;
        (start >= DATA_HEADER)
            .then(|| old.get(start..end))
            .flatten()
            .ok_or_else(|| io::Error::other("a record is not in data"))
    }

    /// Write the index, whose records must all be stored, and end the write.
    pub(crate) fn finish(mut self, index: &WrittenIndex<'_>) -> io::Result<()> {
        if records(index.files, index.globals).any(|record| matches!(record, Record::Pending(_))) {
            return Err(io::Error::other("a record of the index was not written"));
        }
        self.file.flush()?;
        drop(self.file);
        if let Some(temporary) = &self.temporary {
            // A crash between this rename and the one of `index` leaves an index whose identifier
            // does not match `data`, which is read as a cold cache.
            fs::rename(temporary, self.directory.join("data"))?;
        }
        let mut bytes = encode_index(self.data_id, index)?;
        let check = checksum(&bytes[INDEX_MAGIC.len()..]);
        bytes.extend_from_slice(&check);
        replace(
            &self.directory.join("index.tmp"),
            &self.directory.join("index"),
            &bytes,
        )?;
        drop(self.lock);
        remove_siblings(&self.root, &self.directory);
        Ok(())
    }
}

/// The bytes of `index`, after its magic, as postcard encodes `(data_id, index)`.
///
/// Postcard encodes a tuple or a struct as its parts one after the other, so the large parts are
/// encoded at once, each on its own thread, and then put together.
fn encode_index(data_id: u64, index: &WrittenIndex<'_>) -> io::Result<Vec<u8>> {
    fn part<T: Serialize + ?Sized>(value: &T) -> io::Result<Vec<u8>> {
        postcard::to_allocvec(value).map_err(io::Error::other)
    }
    // The findings are many, so they are encoded a part at a time too: postcard encodes a list as its
    // length and then its elements.
    let findings = || -> io::Result<Vec<u8>> {
        let parts: Vec<io::Result<Vec<u8>>> = index
            .findings
            .par_chunks(1 << 10)
            .map(|findings| part(&Elements(findings)))
            .collect();
        let mut bytes = part(&index.findings.len())?;
        for part in parts {
            bytes.extend_from_slice(&part?);
        }
        Ok(bytes)
    };
    let ((files, names), (globals, findings)) = rayon::join(
        || rayon::join(|| part(index.files), || part(index.names)),
        || rayon::join(|| part(index.globals), findings),
    );
    let mut bytes = postcard::to_extend(&(data_id, index.header), INDEX_MAGIC.to_vec())
        .map_err(io::Error::other)?;
    for part in [files, names, globals, findings] {
        bytes.extend_from_slice(&part?);
    }
    Ok(bytes)
}

/// The elements of a list, which postcard encodes one after the other without its length, as a tuple.
struct Elements<'a, T>(&'a [T]);

impl<T: Serialize> Serialize for Elements<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple as _;
        let mut tuple = serializer.serialize_tuple(self.0.len())?;
        for element in self.0 {
            tuple.serialize_element(element)?;
        }
        tuple.end()
    }
}

/// The records of the files and of the modules outside the project.
fn records<'a>(files: &'a [FileRow], globals: &'a Globals) -> impl Iterator<Item = &'a Record> {
    files
        .iter()
        .flat_map(|row| &row.records)
        .chain(globals.external_modules.iter().map(|row| &row.record))
}

/// The records of the files and of the modules outside the project, to change.
fn records_mut<'a>(
    files: &'a mut [FileRow],
    globals: &'a mut Globals,
) -> impl Iterator<Item = &'a mut Record> {
    files.iter_mut().flat_map(|row| &mut row.records).chain(
        globals
            .external_modules
            .iter_mut()
            .map(|row| &mut row.record),
    )
}

/// The index as written, with the rows whose records are all stored. It is laid out as `Index`.
#[derive(Serialize)]
pub(crate) struct WrittenIndex<'a> {
    pub header: &'a Header,
    pub files: &'a [FileRow],
    pub names: &'a StoredNames,
    pub globals: &'a Globals,
    pub findings: &'a [Finding],
}

fn record_length(length: usize) -> io::Result<u32> {
    u32::try_from(length).map_err(io::Error::other)
}

/// The xxh3 of some bytes, as it is written before them.
fn checksum(bytes: &[u8]) -> [u8; CHECK] {
    twox_hash::XxHash3_64::oneshot(bytes).to_le_bytes()
}

/// Write a record: its hash and then its bytes.
fn write_record(file: &mut impl io::Write, bytes: &[u8]) -> io::Result<()> {
    file.write_all(&checksum(bytes))?;
    file.write_all(bytes)
}

/// The bytes of a record as it is written, after its hash, or None if they do not match it.
fn checked(record: &[u8]) -> Option<&[u8]> {
    let (check, bytes) = record.split_at_checked(CHECK)?;
    (check == checksum(bytes)).then_some(bytes)
}

/// The identifier of `data` from its first bytes, if they start with the magic number.
fn data_identifier(data: &[u8]) -> Option<u64> {
    let rest = data.strip_prefix(DATA_MAGIC)?;
    Some(u64::from_le_bytes(rest.get(..8)?.try_into().ok()?))
}

/// An identifier for a new `data`, different from the last with all but certainty.
fn new_identifier() -> u64 {
    let mut hasher = XxHash3_64::new();
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    hasher.write(&now.as_nanos().to_le_bytes());
    hasher.write(&std::process::id().to_le_bytes());
    hasher.finish()
}

/// Write `bytes` to `temporary` and rename it over `path`.
fn replace(temporary: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::write(temporary, bytes)?;
    fs::rename(temporary, path)
}

/// Whether a name is that of a subdirectory for a version and configuration: sixteen hex digits.
fn is_version_directory(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.len() == 16
            && name
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// Remove the subdirectories of `root` other than `keep`, written for other versions or configurations.
/// Nothing else is touched, and a failure is ignored.
fn remove_siblings(root: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && is_version_directory(&entry.file_name())
            && entry.path() != keep
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Rule;

    fn header() -> Header {
        Header {
            version: "1.0".to_string(),
            config_hash: 7,
            search_path_hash: 9,
        }
    }

    fn row(id: u32, records: [Record; 4]) -> FileRow {
        FileRow {
            id,
            path: format!("f{id}.py"),
            size: 10,
            mtime_ns: 20,
            identity: 25,
            siblings_hash: 0,
            records,
        }
    }

    fn pending(first: usize) -> [Record; 4] {
        [0, 1, 2, 3].map(|i| Record::Pending(first + i))
    }

    fn index(files: Vec<FileRow>) -> Index {
        let names = Names::default();
        names.intern("alpha");
        Index {
            header: header(),
            files,
            names: StoredNames::Table(Arc::new(names)),
            globals: Globals::default(),
            findings: vec![Finding::new(
                PathBuf::from("a.py"),
                1,
                2,
                Rule::UnusedFunction,
                "f".to_string(),
            )],
        }
    }

    fn opened(root: &Path) -> Begin {
        let begin = Store::open(root, &header());
        assert!(begin.store().is_some(), "the cache reads back");
        begin
    }

    fn records_of(store: &Begin, row: &FileRow) -> Vec<Vec<u8>> {
        row.records
            .iter()
            .map(|record| match *record {
                Record::Stored { offset, length } => store
                    .store()
                    .unwrap()
                    .record(offset, length)
                    .unwrap()
                    .to_vec(),
                Record::Pending(_) => panic!("pending record in a stored index"),
            })
            .collect()
    }

    #[test]
    fn index_parts_encode_as_the_whole() {
        let mut index = index(vec![row(
            3,
            [0, 1, 2, 3].map(|i| Record::Stored {
                offset: 100 + i,
                length: 5,
            }),
        )]);
        // More findings than are encoded at once.
        index.findings = (0..2500)
            .map(|line| {
                Finding::new(
                    PathBuf::from("a.py"),
                    line,
                    2,
                    Rule::UnusedFunction,
                    format!("f{line}"),
                )
            })
            .collect();
        let written = WrittenIndex {
            header: &index.header,
            files: &index.files,
            names: &index.names,
            globals: &index.globals,
            findings: &index.findings,
        };
        let whole = postcard::to_extend(&(77_u64, &written), INDEX_MAGIC.to_vec()).unwrap();
        assert_eq!(encode_index(77, &written).unwrap(), whole);
    }

    #[test]
    fn store_round_trips() {
        let root = tempfile::tempdir().unwrap();
        let new: Vec<&[u8]> = vec![b"a", b"bb", b"ccc", b"", b"x", b"y", b"z", b"w"];
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0)), row(1, pending(4))]),
            &new,
            &Begin::Absent,
        )
        .unwrap();
        let store = opened(root.path());
        let rows = &store.store().unwrap().index().files;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].path, "f1.py");
        assert_eq!(
            records_of(&store, &rows[0]),
            [&b"a"[..], b"bb", b"ccc", b""]
        );
        assert_eq!(records_of(&store, &rows[1]), [&b"x"[..], b"y", b"z", b"w"]);
        assert_eq!(
            store
                .store()
                .unwrap()
                .index()
                .names
                .table()
                .unwrap()
                .get("alpha")
                .map(crate::names::NameId::number),
            Some(Names::default().intern("alpha").number())
        );
        assert_eq!(store.store().unwrap().index().findings.len(), 1);
        assert_eq!(
            fs::read_to_string(root.path().join(".gitignore")).unwrap(),
            "*\n"
        );
    }

    #[test]
    fn store_with_another_header_is_none() {
        let root = tempfile::tempdir().unwrap();
        Store::write(root.path(), &index(vec![]), &[], &Begin::Absent).unwrap();
        let mut other = header();
        other.search_path_hash = 1;
        assert!(Store::open(root.path(), &other).store().is_none());
        other = header();
        other.config_hash = 1;
        assert!(Store::open(root.path(), &other).store().is_none());
        assert!(Store::open(root.path(), &header()).store().is_some());
    }

    #[test]
    fn store_with_truncated_index_is_none() {
        let root = tempfile::tempdir().unwrap();
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &[b"1", b"2", b"3", b"4"],
            &Begin::Absent,
        )
        .unwrap();
        let path = header().directory(root.path()).join("index");
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 3]).unwrap();
        assert!(Store::open(root.path(), &header()).store().is_none());
    }

    #[test]
    fn store_ignores_half_written_tail_of_data() {
        let root = tempfile::tempdir().unwrap();
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &[b"1", b"2", b"3", b"4"],
            &Begin::Absent,
        )
        .unwrap();
        let path = header().directory(root.path()).join("data");
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"half a rec").unwrap();
        let store = opened(root.path());
        assert_eq!(
            records_of(&store, &store.store().unwrap().index().files[0]),
            [&b"1"[..], b"2", b"3", b"4"]
        );
    }

    #[test]
    fn store_compacts_data() {
        let root = tempfile::tempdir().unwrap();
        let record = [7u8; 100];
        let new: Vec<&[u8]> = vec![&record; 4];
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0)), row(1, pending(0))]),
            &new,
            &Begin::Absent,
        )
        .unwrap();
        for _ in 0..20 {
            let store = opened(root.path());
            // Keep row 0 and rewrite row 1.
            let kept = store.store().unwrap().index().files[0].clone();
            Store::write(
                root.path(),
                &index(vec![kept, row(1, pending(0))]),
                &new,
                &store,
            )
            .unwrap();
            let length = fs::metadata(header().directory(root.path()).join("data"))
                .unwrap()
                .len();
            assert!(
                length < 2 * 800 + DATA_HEADER as u64 + 400,
                "data is {length} bytes"
            );
        }
        let store = opened(root.path());
        for row in &store.store().unwrap().index().files {
            assert_eq!(records_of(&store, row), vec![record.to_vec(); 4]);
        }
    }

    #[test]
    fn store_compacts_empty_record_before_another() {
        // An empty record is stored at the offset of the record after it, and both are kept when
        // `data` is compacted.
        let root = tempfile::tempdir().unwrap();
        let big = [7u8; 1000];
        let junk = [9u8; 1000];
        let new: Vec<&[u8]> = vec![
            b"a", b"b", b"c", b"", &big, b"x", b"y", b"z", &junk, &junk, &junk, &junk,
        ];
        Store::write(
            root.path(),
            &index(vec![
                row(0, pending(0)),
                row(1, pending(4)),
                row(2, pending(8)),
            ]),
            &new,
            &Begin::Absent,
        )
        .unwrap();
        let store = opened(root.path());
        let rows = store.store().unwrap().index().files.clone();
        // Row 2 is dropped, so that most of `data` is not referenced, and it is compacted.
        let mut empty = row(0, pending(0));
        empty.records = [rows[0].records[3]; 4];
        let kept = vec![empty, rows[1].clone()];
        Store::write(root.path(), &index(kept), &[], &store).unwrap();
        let store = opened(root.path());
        let rows = &store.store().unwrap().index().files;
        assert_eq!(records_of(&store, &rows[0]), vec![Vec::<u8>::new(); 4]);
        assert_eq!(records_of(&store, &rows[1]), [&big[..], b"x", b"y", b"z"]);
    }

    #[cfg(unix)]
    #[test]
    fn store_replaces_index_by_rename() {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().unwrap();
        Store::write(root.path(), &index(vec![]), &[], &Begin::Absent).unwrap();
        let path = header().directory(root.path()).join("index");
        let before = fs::metadata(&path).unwrap().ino();
        let store = opened(root.path());
        Store::write(root.path(), &index(vec![]), &[], &store).unwrap();
        assert_ne!(fs::metadata(&path).unwrap().ino(), before);
        assert!(!path.with_file_name("index.tmp").exists());
    }

    #[test]
    fn store_removes_temporary_files_left_by_a_failed_write() {
        let root = tempfile::tempdir().unwrap();
        Store::write(root.path(), &index(vec![]), &[], &Begin::Absent).unwrap();
        let directory = header().directory(root.path());
        fs::write(directory.join("index.tmp"), b"stale").unwrap();
        fs::write(directory.join("data.tmp"), b"stale").unwrap();
        let store = opened(root.path());
        Store::write(root.path(), &index(vec![]), &[], &store).unwrap();
        assert!(!directory.join("index.tmp").exists());
        assert!(!directory.join("data.tmp").exists());
    }

    #[test]
    fn store_is_not_written_when_index_changed_since_read() {
        let root = tempfile::tempdir().unwrap();
        Store::write(root.path(), &index(vec![]), &[], &Begin::Absent).unwrap();
        let first = opened(root.path());
        let second = opened(root.path());
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &[b"1", b"2", b"3", b"4"],
            &first,
        )
        .unwrap();
        Store::write(root.path(), &index(vec![]), &[], &second).unwrap();
        let store = opened(root.path());
        assert_eq!(store.store().unwrap().index().files.len(), 1);
    }

    #[test]
    fn store_removes_other_versions() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("0123456789abcdef");
        let other = root.path().join("keep-me");
        let short = root.path().join("0123abcd");
        for directory in [&old, &other, &short] {
            fs::create_dir(directory).unwrap();
        }
        Store::write(root.path(), &index(vec![]), &[], &Begin::Absent).unwrap();
        assert!(!old.exists());
        assert!(other.exists());
        assert!(short.exists());
    }

    #[test]
    fn store_appends_to_data_without_compacting() {
        let root = tempfile::tempdir().unwrap();
        let record = [5u8; 100];
        let new: Vec<&[u8]> = vec![&record; 4];
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &new,
            &Begin::Absent,
        )
        .unwrap();
        let data_path = header().directory(root.path()).join("data");
        let before = fs::read(&data_path).unwrap();
        let store = opened(root.path());
        let kept = store.store().unwrap().index().files[0].clone();
        let added: Vec<&[u8]> = vec![b"n1", b"n2", b"n3", b"n4"];
        Store::write(
            root.path(),
            &index(vec![kept.clone(), row(1, pending(0))]),
            &added,
            &store,
        )
        .unwrap();
        let after = fs::read(&data_path).unwrap();
        assert!(
            after.starts_with(&before),
            "data was rewritten, not appended to"
        );
        assert_eq!(after.len(), before.len() + 4 * (CHECK + 2));
        let store = opened(root.path());
        let rows = &store.store().unwrap().index().files;
        assert_eq!(rows[0], kept);
        assert_eq!(records_of(&store, &rows[0]), vec![record.to_vec(); 4]);
        assert_eq!(
            records_of(&store, &rows[1]),
            [&b"n1"[..], b"n2", b"n3", b"n4"]
        );
    }

    #[test]
    fn store_with_a_changed_byte_in_index_is_none() {
        let root = tempfile::tempdir().unwrap();
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &[b"1", b"2", b"3", b"4"],
            &Begin::Absent,
        )
        .unwrap();
        let path = header().directory(root.path()).join("index");
        let good = fs::read(&path).unwrap();
        for at in INDEX_MAGIC.len()..good.len() {
            let mut bytes = good.clone();
            bytes[at] ^= 1;
            fs::write(&path, &bytes).unwrap();
            assert!(Store::open(root.path(), &header()).store().is_none());
        }
    }

    #[test]
    fn record_with_a_changed_byte_is_none() {
        // As a crash of the system can leave a record that was never written.
        let root = tempfile::tempdir().unwrap();
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &[b"one", b"two", b"three", b"four"],
            &Begin::Absent,
        )
        .unwrap();
        let path = header().directory(root.path()).join("data");
        let good = fs::read(&path).unwrap();
        for at in DATA_HEADER..good.len() {
            let mut bytes = good.clone();
            bytes[at] ^= 1;
            fs::write(&path, &bytes).unwrap();
            let store = opened(root.path());
            let store = store.store().unwrap();
            let changed = store.index().files[0]
                .records
                .iter()
                .filter(|record| {
                    let Record::Stored { offset, length } = **record else {
                        return false;
                    };
                    store.record(offset, length).is_none()
                        && store.record_alone(offset, length).is_none()
                })
                .count();
            assert_eq!(changed, 1, "byte {at}");
        }
    }

    #[test]
    fn store_with_another_data_is_none() {
        let root = tempfile::tempdir().unwrap();
        Store::write(root.path(), &index(vec![]), &[], &Begin::Absent).unwrap();
        let path = header().directory(root.path()).join("data");
        let mut bytes = fs::read(&path).unwrap();
        bytes[8] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert!(Store::open(root.path(), &header()).store().is_none());
    }

    #[test]
    fn store_with_garbage_index_is_none() {
        let root = tempfile::tempdir().unwrap();
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &[b"1", b"2", b"3", b"4"],
            &Begin::Absent,
        )
        .unwrap();
        let path = header().directory(root.path()).join("index");
        let good = fs::read(&path).unwrap();
        let good = &good[INDEX_MAGIC.len()..good.len() - CHECK];
        // The garbage is given its hash, so that it is decoded.
        let write_index = |body: &[u8]| {
            let mut bytes = INDEX_MAGIC.to_vec();
            bytes.extend_from_slice(body);
            bytes.extend_from_slice(&checksum(body));
            fs::write(&path, &bytes).unwrap();
        };
        // A huge length right after the magic number, then at every later position: the largest
        // varint of a `u64` and of a `u32`, and one too long for any.
        let huge: [&[u8]; 3] = [
            &[255, 255, 255, 255, 255, 255, 255, 255, 255, 1],
            &[255, 255, 255, 255, 15],
            &[255; 11],
        ];
        for at in 0..good.len() {
            for length in huge {
                let mut bytes = good[..at].to_vec();
                bytes.extend_from_slice(length);
                bytes.extend_from_slice(&good[at..]);
                write_index(&bytes);
                let _ = Store::open(root.path(), &header());
            }
        }
        for seed in [1u64, 2, 3, 42, 0xdead_beef] {
            let mut state = seed;
            for length in [0, 1, 7, 64, 1000, 10_000] {
                let mut bytes = Vec::new();
                for _ in 0..length {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    bytes.push(state.to_le_bytes()[0]);
                }
                write_index(&bytes);
                assert!(Store::open(root.path(), &header()).store().is_none());
            }
        }
        assert!(Names::from_bytes(&[255, 255, 255, 255]).is_none());
        assert!(Names::from_bytes(&[1, 0, 0, 0, 255, 255, 255, 255]).is_none());
    }

    #[test]
    fn store_is_not_written_while_locked() {
        let root = tempfile::tempdir().unwrap();
        Store::write(root.path(), &index(vec![]), &[], &Begin::Absent).unwrap();
        let store = opened(root.path());
        let lock = fs::File::open(header().directory(root.path()).join("lock")).unwrap();
        lock.lock().unwrap();
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &[b"1", b"2", b"3", b"4"],
            &store,
        )
        .unwrap();
        lock.unlock().unwrap();
        assert_eq!(opened(root.path()).store().unwrap().index().files.len(), 0);
    }

    #[test]
    fn cold_store_is_not_written_over_one_written_since() {
        let root = tempfile::tempdir().unwrap();
        let began = Store::open(root.path(), &header());
        assert!(matches!(began, Begin::Absent));
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &[b"1", b"2", b"3", b"4"],
            &Begin::Absent,
        )
        .unwrap();
        Store::write(root.path(), &index(vec![]), &[], &began).unwrap();
        assert_eq!(opened(root.path()).store().unwrap().index().files.len(), 1);
    }

    #[test]
    fn unreadable_store_is_replaced() {
        let root = tempfile::tempdir().unwrap();
        let directory = header().directory(root.path());
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("index"), b"junk").unwrap();
        let began = Store::open(root.path(), &header());
        assert!(matches!(began, Begin::Unreadable(_)));
        Store::write(
            root.path(),
            &index(vec![row(0, pending(0))]),
            &[b"1", b"2", b"3", b"4"],
            &began,
        )
        .unwrap();
        assert_eq!(opened(root.path()).store().unwrap().index().files.len(), 1);
    }
}

//! Cache what the parser and the syntax tree walk find in each source file.
//! Resolving imports and deciding which definitions are used still run on the whole project.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;
use twox_hash::XxHash3_64;

use crate::files::FileFacts;

/// The cache is optional. Any failure to read or write it leaves the check working as usual.
pub(crate) struct Cache {
    directory: PathBuf,
    build: u64,
}

impl Cache {
    pub(crate) fn open(root: &Path) -> Option<Self> {
        // Development builds can change what the walk finds without changing the version.
        let binary = fs::metadata(std::env::current_exe().ok()?).ok()?;
        let version = format!(
            "{}-{}-{:?}",
            env!("CARGO_PKG_VERSION"),
            binary.len(),
            binary.modified().ok()?
        );
        let directory = root.join("unref-v1");
        fs::create_dir_all(&directory).ok()?;
        if let Ok(mut ignore) = fs::File::create_new(directory.join(".gitignore")) {
            let _ = ignore.write_all(b"*\n");
        }
        Some(Self {
            directory,
            build: XxHash3_64::oneshot(version.as_bytes()),
        })
    }

    /// Keep one entry per path. Check the source itself, as even a change of the same length
    /// within the resolution of the modification time can change a definition or its position.
    pub(crate) fn entry(&self, path: &Path, source: &[u8]) -> Entry {
        let name = XxHash3_64::oneshot(path.as_os_str().as_encoded_bytes());
        Entry {
            file: self.directory.join(format!("{name:016x}")),
            key: XxHash3_64::oneshot_with_seed(self.build ^ name, source),
        }
    }
}

pub(crate) struct Entry {
    file: PathBuf,
    key: u64,
}

impl Entry {
    /// The checksum covers the build, the path, the source and the encoded facts. Check it
    /// before decoding so that stale or damaged entries are just misses.
    pub(crate) fn read(&self) -> Option<FileFacts> {
        let bytes = fs::read(&self.file).ok()?;
        let (data, checksum) = bytes.split_last_chunk::<8>()?;
        if XxHash3_64::oneshot_with_seed(self.key, data) != u64::from_le_bytes(*checksum) {
            return None;
        }
        postcard::from_bytes(data).ok()
    }

    pub(crate) fn write(&self, facts: &FileFacts) {
        let Ok(mut data) = postcard::to_allocvec(facts) else {
            return;
        };
        let checksum = XxHash3_64::oneshot_with_seed(self.key, &data);
        data.extend_from_slice(&checksum.to_le_bytes());
        // A concurrent check should see either the previous entry or the complete new one.
        if let Ok(mut temp) = NamedTempFile::new_in(self.file.parent().expect("entry under cache"))
            && temp.write_all(&data).is_ok()
        {
            let _ = temp.persist(&self.file);
        }
    }
}

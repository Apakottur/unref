//! Cache what the parser and the syntax tree walk find in each source file.
//! A separate entry holds the findings of the last check.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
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

    /// The last check in this directory. Sharing a directory can evict a check, but the
    /// key still has to match for another check to reuse its findings.
    pub(crate) fn findings(&self, key: u64) -> Entry {
        Entry {
            file: self.directory.join("findings"),
            key: self.build ^ key,
        }
    }

    /// Even an edit that preserves both length and modification time can change a finding.
    pub(crate) fn source_key(&self, path: &Path, source: &[u8]) -> u64 {
        let name = XxHash3_64::oneshot(path.as_os_str().as_encoded_bytes());
        XxHash3_64::oneshot_with_seed(self.build ^ name, source)
    }

    /// Keep one entry per path, replacing it on edits.
    pub(crate) fn entry(&self, path: &Path, key: u64) -> Entry {
        let name = XxHash3_64::oneshot(path.as_os_str().as_encoded_bytes());
        Entry {
            file: self.directory.join(format!("{name:016x}")),
            key,
        }
    }
}

pub(crate) struct Entry {
    file: PathBuf,
    key: u64,
}

impl Entry {
    pub(crate) fn read(&self) -> Option<FileFacts> {
        postcard::from_bytes(&self.read_bytes()?).ok()
    }

    /// Verify the entry key and the encoded data together before decoding anything.
    pub(crate) fn read_bytes(&self) -> Option<Vec<u8>> {
        let mut bytes = fs::read(&self.file).ok()?;
        let (data, checksum) = bytes.split_last_chunk::<8>()?;
        if XxHash3_64::oneshot_with_seed(self.key, data) != u64::from_le_bytes(*checksum) {
            return None;
        }
        bytes.truncate(data.len());
        Some(bytes)
    }

    pub(crate) fn write(&self, value: &impl Serialize) {
        let Ok(mut data) = postcard::to_allocvec(value) else {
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

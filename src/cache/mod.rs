//! The on-disk cache of what each file defines and refers to, kept between runs.

pub(crate) mod keys;
mod records;
pub(crate) mod store;

use std::hash::Hasher as _;
use std::path::PathBuf;

use twox_hash::XxHash3_64;

use crate::config::Config;
use crate::external::{environment_paths, file_stamp, standard_library};

pub(crate) use records::{
    decode_facts, decode_reads, encode_facts, encode_reads, hash_of, same_interface, same_reads,
};
pub(crate) use store::Header;

/// Where the cache of a check is, and what it is for.
pub(crate) struct Cache {
    /// The root of the cache, which holds a subdirectory for each version and configuration.
    pub directory: PathBuf,
    /// The version, configuration and search path that the cache is written for.
    pub header: Header,
}

impl Cache {
    pub(crate) fn new(directory: PathBuf, header: Header) -> Cache {
        Cache { directory, header }
    }
}

/// The way a run with a cache went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Path {
    /// No file changed: the findings of the last run are given again.
    Unchanged,
    /// Only the positions of definitions changed: the findings of the last run are given again at
    /// their new positions.
    Positions,
    /// The changed files were parsed, and the rest read from the cache.
    Partial,
    /// There was no cache that could be read.
    Cold,
}

impl Path {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Path::Unchanged => "unchanged",
            Path::Positions => "positions only",
            Path::Partial => "partial",
            Path::Cold => "cold",
        }
    }
}

/// The header of the cache of a check with a configuration and paths: the version of unref and the
/// build of its binary, the hash of the configuration, and the hash of the paths and of what the
/// search path outside the project is made of. None if the binary cannot be told from another build,
/// and the run then goes without the cache.
pub(crate) fn header(options: &Config, paths: &[PathBuf]) -> Option<Header> {
    // The hash of a value with `Hash` may differ between two builds, so a binary that is built again
    // reads no cache of another, by its size and modification time.
    let build = file_stamp(&std::env::current_exe().ok()?)?;
    let version = format!("{} {:x}-{:x}", env!("CARGO_PKG_VERSION"), build.0, build.1);
    // How the findings are printed changes none of them.
    let mut config = options.clone();
    config.output_format = Config::default().output_format;
    config.show_transitive = false;
    // Where the cache is does not change what it holds.
    config.cache_dir = None;
    let mut frameworks: Vec<String> = config
        .frameworks
        .drain()
        .map(|framework| format!("{framework:?}"))
        .collect();
    frameworks.sort_unstable();
    let mut rules: Vec<String> = config
        .rules
        .drain()
        .map(|rule| format!("{rule:?}"))
        .collect();
    rules.sort_unstable();
    let mut hasher = XxHash3_64::new();
    hasher.write(format!("{config:?}").as_bytes());
    hasher.write(format!("{frameworks:?}").as_bytes());
    hasher.write(format!("{rules:?}").as_bytes());
    let config_hash = hasher.finish();

    let mut hasher = XxHash3_64::new();
    hasher.write(format!("{paths:?}").as_bytes());
    // `PYTHONPATH` need not be UTF-8, and its `Debug` string keeps every byte of it, and tells an
    // unset one from an empty one.
    hasher.write(format!("{:?}", std::env::var_os("PYTHONPATH")).as_bytes());
    let python = options.python.as_deref();
    let installed = python.map_or_default(environment_paths);
    hasher.write(format!("{installed:?}").as_bytes());
    hasher.write(format!("{:?}", standard_library(python)).as_bytes());
    Some(Header {
        version,
        config_hash,
        search_path_hash: hasher.finish(),
    })
}

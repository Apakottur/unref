//! An extremely fast Python dead code finder, written in Rust.

mod cache;
mod classes;
mod config;
mod definitions;
mod discover;
mod engine;
mod external;
mod files;
mod frameworks;
mod ignores;
mod models;
mod modules;
mod names;
mod positions;
mod references;
mod resolver;
mod reveals;
mod symbols;
mod sync;
mod timings;
mod transitive;

use std::ffi::OsString;
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;

use crate::cache::Cache;
use crate::config::{OutputFormat, load_config};
use crate::discover::{discover_for_listing, rebase};
use crate::engine::find_unused;
use crate::external::{interpreter_environment, path_environment};
use crate::models::{Finding, Level, Rule};
use crate::modules::resolve;
use crate::timings::Timings;

// The check makes many small allocations, which these serve faster than the allocator of the system.
#[cfg(not(all(target_os = "linux", target_arch = "aarch64", target_env = "gnu")))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"))]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

/// An extremely fast Python dead code finder, written in Rust.
///
/// Exits with status 1 when findings are reported as errors. Warnings do not affect the exit status.
#[derive(Parser)]
#[command(name = "unref", version, about)]
struct Cli {
    /// Files and directories to check. Defaults to the root of the project.
    paths: Vec<PathBuf>,

    /// Configuration file. Searches from the current directory up for the closest pyproject.toml
    /// with a [tool.unref] table, falling back to the closest pyproject.toml.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Number of threads. Defaults to one for each CPU.
    #[arg(long, short, value_parser = parse_jobs)]
    jobs: Option<NonZeroUsize>,

    /// Python environment or interpreter of the project. Defaults to the active virtual or Conda environment, or else the .venv of the project root, or else the one that unref is installed in, or else the Python on the PATH.
    #[arg(long)]
    python: Option<PathBuf>,

    /// Output format of the findings. Defaults to concise.
    #[arg(long, value_enum)]
    output_format: Option<OutputFormat>,

    /// Also print the unused definitions that only other unused definitions reach.
    #[arg(long, overrides_with = "no_show_transitive")]
    show_transitive: bool,

    /// Print only the unused definitions that are not reached from other unused definitions.
    #[arg(long, overrides_with = "show_transitive")]
    no_show_transitive: bool,

    /// Exit with status 0, even if something is found.
    #[arg(long, short)]
    exit_zero: bool,

    /// Print the files that would be checked, and exit.
    #[arg(long)]
    show_files: bool,

    /// Files and directories to leave out, in place of the `exclude` option. Relative to the current
    /// directory: `gen` is only `./gen`, `**/gen` is one at any depth.
    #[arg(
        long,
        value_name = "FILE_PATTERN",
        value_delimiter = ',',
        help_heading = "File selection"
    )]
    exclude: Option<Vec<String>>,

    /// Files and directories to leave out, on top of the `exclude` option. Relative to the current
    /// directory: `gen` is only `./gen`, `**/gen` is one at any depth.
    #[arg(
        long,
        value_name = "FILE_PATTERN",
        value_delimiter = ',',
        help_heading = "File selection"
    )]
    extend_exclude: Vec<String>,

    /// Leave out the files and directories that are excluded or ignored even when they are given
    /// directly.
    #[arg(
        long,
        overrides_with = "no_force_exclude",
        help_heading = "File selection"
    )]
    force_exclude: bool,

    /// Check the files and directories that are given directly even when they are excluded or ignored.
    #[arg(
        long,
        overrides_with = "force_exclude",
        help_heading = "File selection"
    )]
    no_force_exclude: bool,

    /// Leave out the files and directories that git ignores.
    #[arg(
        long,
        overrides_with = "no_respect_gitignore",
        help_heading = "File selection"
    )]
    respect_gitignore: bool,

    /// Check the files and directories that git ignores too.
    #[arg(
        long,
        overrides_with = "respect_gitignore",
        help_heading = "File selection"
    )]
    no_respect_gitignore: bool,

    /// Directory of the cache. Defaults to .unref_cache in the root of the project.
    #[arg(long, value_name = "PATH")]
    cache_dir: Option<PathBuf>,

    /// Neither read nor write the cache.
    #[arg(long)]
    no_cache: bool,

    /// Print the wall time of each phase of the check to the standard error, after the findings.
    #[arg(long, hide = true)]
    timings: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let mut options = match load_config(cli.config.as_deref()) {
        Ok(options) => options,
        Err(error) => return fail(&error),
    };

    // The patterns of the command line are relative to the current directory, which is under the root
    // of the project, and those of the configuration to the root.
    let directory = directory_under_root(&options.root);
    if let Some(exclude) = &cli.exclude {
        options.exclude = exclude
            .iter()
            .map(|pattern| rebase(pattern, &directory, &options.root))
            .collect();
    }
    options.exclude.extend(
        cli.extend_exclude
            .iter()
            .map(|pattern| rebase(pattern, &directory, &options.root)),
    );
    options.force_exclude = flag(
        cli.force_exclude,
        cli.no_force_exclude,
        options.force_exclude,
    );
    options.respect_gitignore = flag(
        cli.respect_gitignore,
        cli.no_respect_gitignore,
        options.respect_gitignore,
    );
    let paths = if cli.paths.is_empty() {
        vec![options.root.clone()]
    } else {
        cli.paths
    };

    if cli.show_files {
        let discovery = discover_for_listing(&paths, &options);
        let mut stdout = std::io::BufWriter::new(std::io::stdout().lock());
        for file in &discovery.files {
            if writeln!(stdout, "{}", file.display()).is_err() {
                break;
            }
        }
        let _ = stdout.flush();
        let mut stderr = std::io::stderr().lock();
        for error in &discovery.errors {
            let _ = writeln!(stderr, "{error}");
        }
        return if discovery.errors.is_empty() || cli.exit_zero {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    let environment = match cli.python.or_else(|| options.python.clone()) {
        None => find_environment(&options.root),
        Some(environment) if !environment.exists() => {
            return fail(&format!(
                "The Python environment {} does not exist",
                environment.display()
            ));
        }
        Some(environment) => Some(environment),
    };

    let mut pool = rayon::ThreadPoolBuilder::new().stack_size(16 * 1024 * 1024);
    if let Some(jobs) = cli.jobs {
        pool = pool.num_threads(jobs.get());
    }
    let pool = match pool.build() {
        Ok(pool) => pool,
        Err(error) => return fail(&format!("Cannot start the threads of the check: {error}")),
    };

    options.python = environment;
    let mut timings = Timings::new(cli.timings);
    let cache = if cli.no_cache {
        None
    } else {
        let directory = cli
            .cache_dir
            .or_else(|| options.cache_dir.clone())
            .unwrap_or_else(|| options.root.join(".unref_cache"));
        cache::header(&options, &paths).map(|header| Cache::new(directory, header))
    };
    let findings = pool.install(|| find_unused(&options, &paths, &mut timings, cache.as_ref()));
    // A debugging aid: the findings of the cache are checked against those of a check without it.
    if cache.is_some() && std::env::var_os("UNREF_CHECK_CACHE").is_some() {
        let cold = pool.install(|| find_unused(&options, &paths, &mut Timings::new(false), None));
        if cold != findings {
            report_cache_difference(&findings, &cold, timings.taken());
            return ExitCode::from(CHECK_CACHE_FAILED);
        }
    }

    let output_format = cli.output_format.unwrap_or(options.output_format);
    let show_transitive = flag(
        cli.show_transitive,
        cli.no_show_transitive,
        options.show_transitive,
    );
    let mut stdout = std::io::BufWriter::new(std::io::stdout().lock());
    let mut failed = false;
    let mut missing = Vec::new();
    for finding in &findings {
        let level = options.level(finding.code);
        if level == Level::Ignore || (finding.transitive && !show_transitive) {
            continue;
        }
        // The packages that are not found are one warning, after the findings.
        if finding.code == Rule::ImportNotFound && level == Level::Warn {
            missing.push(finding.name.as_str());
            continue;
        }
        failed |= level == Level::Error;
        let line = match output_format {
            OutputFormat::Concise => concise(finding, level),
            OutputFormat::Github => github(finding, level),
        };
        if writeln!(stdout, "{line}").is_err() {
            break;
        }
    }
    let _ = stdout.flush();
    if !missing.is_empty() {
        missing.sort_unstable();
        warn_missing(&missing);
    }
    timings.print();

    // The command fails for the findings that are printed as errors.
    if failed && !cli.exit_zero {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// The value of an option that the command line can turn on or off, or else the one of the
/// configuration.
fn flag(on: bool, off: bool, configured: bool) -> bool {
    if on {
        true
    } else if off {
        false
    } else {
        configured
    }
}

/// The current directory relative to the root of the project, which is the current directory or one of
/// the directories above it, such as `pkg` for the root `..`.
fn directory_under_root(root: &Path) -> PathBuf {
    let depth = root
        .components()
        .filter(|component| *component == Component::ParentDir)
        .count();
    if depth == 0 {
        return PathBuf::new();
    }
    let Ok(current) = std::env::current_dir() else {
        return PathBuf::new();
    };
    let names: Vec<_> = current.components().collect();
    names[names.len().saturating_sub(depth)..].iter().collect()
}

/// Parse the number of threads, which is at least 1.
fn parse_jobs(value: &str) -> Result<NonZeroUsize, String> {
    let jobs: usize = value.parse().map_err(|error| format!("{error}"))?;
    NonZeroUsize::new(jobs).ok_or_else(|| "the number of jobs must be at least 1".to_string())
}

/// The exit status of a run whose cache gives other findings than a check without it, under
/// `UNREF_CHECK_CACHE`.
const CHECK_CACHE_FAILED: u8 = 3;

/// Print which findings the cache gave that a check without it does not, and the other way around,
/// with the way that the run went with its cache.
#[expect(clippy::print_stderr, reason = "the difference is for the user")]
fn report_cache_difference(cached: &[Finding], cold: &[Finding], path: Option<cache::Path>) {
    let line = |finding: &Finding| {
        let transitive = if finding.transitive {
            " (transitive)"
        } else {
            ""
        };
        format!("{finding}{transitive}")
    };
    let cached_lines: Vec<String> = cached.iter().map(line).collect();
    let cold_lines: Vec<String> = cold.iter().map(line).collect();
    eprintln!(
        "Error: UNREF_CHECK_CACHE: the cache ({}) gave {} findings where a check without it gives {}",
        path.map_or("no path", cache::Path::name),
        cached.len(),
        cold.len()
    );
    for added in cached_lines
        .iter()
        .filter(|line| !cold_lines.contains(line))
    {
        eprintln!("  added: {added}");
    }
    for missing in cold_lines
        .iter()
        .filter(|line| !cached_lines.contains(line))
    {
        eprintln!("  missing: {missing}");
    }
    if cached_lines.iter().all(|line| cold_lines.contains(line))
        && cold_lines.iter().all(|line| cached_lines.contains(line))
    {
        eprintln!("  the same findings, in another order or with other details");
    }
}

/// Print an error and give the exit status of an error.
#[expect(clippy::print_stderr, reason = "the error is for the user")]
fn fail(message: &str) -> ExitCode {
    eprintln!("Error: {message}");
    ExitCode::from(2)
}

/// Warn of the packages that base classes are imported from and that are not found.
#[expect(clippy::print_stderr, reason = "the warning is for the user")]
fn warn_missing(packages: &[&str]) {
    eprintln!(
        "Warning: The following packages were not found in the Python environment: {}. Classes that \
         inherit from them may get wrong results.",
        packages.join(", ")
    );
}

/// Find the environment that the project runs in, in the order that ty looks for it: the active
/// virtual environment, or else the active Conda environment, or else the `.venv` of the root of the
/// project, or else the base Conda environment, or else the first Python on the `PATH`.
///
/// A hook of prek or pre-commit runs in an environment of its own, which it activates, so an active
/// environment that holds the command itself is not taken first. The environment that the command is
/// installed in, if it is a virtual one, comes before the Python on the `PATH`, which is seldom the
/// one of the project.
fn find_environment(root: &Path) -> Option<PathBuf> {
    let own = own_environment();
    if let Some(active) = std::env::var_os("VIRTUAL_ENV").filter(|active| !active.is_empty()) {
        let active = PathBuf::from(active);
        if Some(resolve(&active)) != own {
            return Some(active);
        }
    }
    let conda = conda_environment();
    if let Some((environment, false)) = &conda {
        return Some(environment.clone());
    }
    let venv = if root == Path::new(".") {
        PathBuf::from(".venv")
    } else {
        root.join(".venv")
    };
    if venv.is_dir() {
        return Some(venv);
    }
    if let Some((environment, true)) = conda {
        return Some(environment);
    }
    own.filter(|environment| environment.join("pyvenv.cfg").is_file())
        .or_else(path_environment)
}

/// The active Conda environment, which Pixi sets as well, and whether it is the base one, which every
/// shell of a default Conda installation activates.
fn conda_environment() -> Option<(PathBuf, bool)> {
    let variable = |name| std::env::var_os(name).filter(|value: &OsString| !value.is_empty());
    let environment = PathBuf::from(variable("CONDA_PREFIX")?);
    if !environment.is_dir() {
        return None;
    }
    let base = variable("_CONDA_ROOT").is_some_and(|root| Path::new(&root) == environment)
        || variable("CONDA_DEFAULT_ENV").is_some_and(|name| name == "base" || name == "root");
    Some((environment, base))
}

/// The environment that the command is installed in, the one above its `bin` or `Scripts` directory.
fn own_environment() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    Some(resolve(&interpreter_environment(&executable)))
}

/// Format a finding as one line, `path:line:column: code 'name'`, with `warning:` before the code of a
/// finding that is a warning.
fn concise(finding: &Finding, level: Level) -> String {
    let line = finding.to_string();
    if level != Level::Warn {
        return line;
    }
    let place = format!(
        "{}:{}:{}: ",
        finding.path.display(),
        finding.line,
        finding.column
    );
    format!("{place}warning: {}", &line[place.len()..])
}

/// Format a finding as a GitHub Actions workflow command, which shows it as an annotation, laid out as
/// ruff's `github` output format lays out its diagnostics. A finding has no end, so the command has no
/// `endLine` and `endColumn`.
fn github(finding: &Finding, level: Level) -> String {
    let command = if level == Level::Warn {
        "warning"
    } else {
        "error"
    };
    let title = escape_property(&format!("unref ({})", finding.code));
    let file = escape_property(&finding.path.display().to_string());
    format!(
        "::{command} title={title},file={file},line={},col={}::{}",
        finding.line,
        finding.column,
        escape_data(&finding.to_string())
    )
}

/// Escape the message of a workflow command, as the `@actions/core` toolkit of GitHub does.
fn escape_data(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// Escape a property of a workflow command, as the `@actions/core` toolkit of GitHub does.
fn escape_property(text: &str) -> String {
    escape_data(text).replace(':', "%3A").replace(',', "%2C")
}

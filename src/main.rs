//! An extremely fast Python dead code finder, written in Rust.

mod cache;
mod classes;
mod config;
mod definitions;
mod directives;
mod discover;
mod engine;
mod external;
mod files;
mod frameworks;
mod ignores;
mod models;
mod modules;
mod positions;
mod references;
mod resolver;
mod reveals;
mod server;
mod symbols;
mod sync;
mod timings;
mod transitive;

use std::ffi::OsString;
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Args, Parser, Subcommand};
use serde::Serialize;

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
#[derive(Parser)]
#[command(name = "unref", version, about, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check the given files and directories for dead code.
    ///
    /// Exits with status 1 when findings are reported as errors. Warnings do not affect the exit
    /// status.
    Check(CheckArgs),
    /// Start the language server, which editors run to show the findings.
    Server(ServerArgs),
}

/// The options of `unref server`.
#[derive(Args)]
struct ServerArgs {
    /// Configuration file, relative to each folder that is open. Searches from the folder up for the
    /// closest pyproject.toml with a [tool.unref] table, falling back to the closest pyproject.toml.
    #[arg(long)]
    config: Option<PathBuf>,
}

/// The options of `unref check`.
#[derive(Args)]
struct CheckArgs {
    /// Files and directories to check. Defaults to the root of the project.
    paths: Vec<PathBuf>,

    /// Configuration file. Searches from the current directory up for the closest pyproject.toml
    /// with a [tool.unref] table, falling back to the closest pyproject.toml.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Directory where unref stores its cache. Defaults to .unref_cache in the project root.
    #[arg(long)]
    cache_dir: Option<PathBuf>,

    /// Skip reading and writing the cache.
    #[arg(long)]
    no_cache: bool,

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

    /// Print the wall time of each phase of the check to the standard error, and only the number of the
    /// findings, so that the output can be shared.
    #[arg(long, hide = true)]
    timings: bool,
}

fn main() -> ExitCode {
    let cli = Cli::try_parse().unwrap_or_else(|mut error| {
        // Paths were given without a command before `check` was one, so a path that is not a command,
        // nor close to one, is pointed to it.
        if error.kind() == ErrorKind::InvalidSubcommand
            && error.get(ContextKind::SuggestedSubcommand).is_none()
            && let Some(ContextValue::String(name)) = error.get(ContextKind::InvalidSubcommand)
        {
            let tip = format!("to check '{name}', use 'unref check {name}'");
            error.insert(
                ContextKind::Suggested,
                ContextValue::StyledStrs(vec![tip.into()]),
            );
        }
        error.exit()
    });
    match cli.command {
        Command::Check(arguments) => check(arguments),
        Command::Server(arguments) => server::serve(arguments.config),
    }
}

/// Check the given files and directories, print the findings, and give the exit status.
fn check(cli: CheckArgs) -> ExitCode {
    let mut options = match load_config(cli.config.as_deref(), Path::new(".")) {
        Ok(options) => options,
        Err(error) => return fail(&error),
    };

    // The patterns of the command line are relative to the current directory, which is under the root
    // of the project, and those of the configuration to the root.
    let directory = directory_under_root(&options.root, &options.working_directory);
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
        for (file, _) in &discovery.files {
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

    let given = cli.python.or_else(|| options.python.take());
    options.python = match project_environment(given, &options.root, &options.working_directory) {
        Ok(environment) => environment,
        Err(error) => return fail(&error),
    };
    let pool = match thread_pool(cli.jobs) {
        Ok(pool) => pool,
        Err(error) => return fail(&error),
    };
    options.cache_dir = (!cli.no_cache).then(|| {
        cli.cache_dir
            .or(options.cache_dir)
            .unwrap_or_else(|| default_cache_directory(&options.root))
    });
    let mut timings = Timings::new(cli.timings);
    let findings = pool.install(|| find_unused(&options, &paths, &mut timings, true));

    let output_format = cli.output_format.unwrap_or(options.output_format);
    let show_transitive = flag(
        cli.show_transitive,
        cli.no_show_transitive,
        options.show_transitive,
    );
    let mut stdout = std::io::BufWriter::new(std::io::stdout().lock());
    let mut failed = false;
    let mut count = 0;
    let mut missing = Vec::new();
    let mut json = Vec::new();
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
        count += 1;
        if cli.timings {
            continue;
        }
        let line = match output_format {
            OutputFormat::Concise => concise(finding, level),
            OutputFormat::Github => github(finding, level),
            OutputFormat::Json => {
                json.push(JsonFinding::new(finding, level));
                continue;
            }
        };
        if writeln!(stdout, "{line}").is_err() {
            break;
        }
    }
    // The JSON output is one array, printed even when it is empty.
    if output_format == OutputFormat::Json && !cli.timings {
        let _ = serde_json::to_writer_pretty(&mut stdout, &json).map(|()| writeln!(stdout));
    }
    let _ = stdout.flush();
    if !missing.is_empty() && !cli.timings {
        missing.sort_unstable();
        warn_missing(&missing);
    }
    timings.note(format!("findings: {count}"));
    timings.print();

    // The command fails for the findings that are printed as errors.
    if failed && !cli.exit_zero {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Start the threads that a check runs on, one for each CPU unless a number is given.
fn thread_pool(jobs: Option<NonZeroUsize>) -> Result<rayon::ThreadPool, String> {
    let mut pool = rayon::ThreadPoolBuilder::new().stack_size(16 * 1024 * 1024);
    if let Some(jobs) = jobs {
        pool = pool.num_threads(jobs.get());
    }
    pool.build()
        .map_err(|error| format!("Cannot start the threads of the check: {error}"))
}

/// The directory of the cache when none is configured.
fn default_cache_directory(root: &Path) -> PathBuf {
    root.join(".unref_cache")
}

/// The Python environment of a project: the one that is given, which must exist, or else the one that
/// is found.
fn project_environment(
    given: Option<PathBuf>,
    root: &Path,
    directory: &Path,
) -> Result<Option<PathBuf>, String> {
    match given {
        None => Ok(find_environment(root, directory)),
        Some(environment) if environment.exists() => Ok(Some(environment)),
        Some(environment) => Err(format!(
            "The Python environment {} does not exist",
            environment.display()
        )),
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
fn directory_under_root(root: &Path, current: &Path) -> PathBuf {
    let depth = root
        .components()
        .filter(|component| *component == Component::ParentDir)
        .count();
    if depth == 0 {
        return PathBuf::new();
    }
    let names: Vec<_> = current.components().collect();
    names[names.len().saturating_sub(depth)..].iter().collect()
}

/// Parse the number of threads, which is at least 1.
fn parse_jobs(value: &str) -> Result<NonZeroUsize, String> {
    let jobs: usize = value.parse().map_err(|error| format!("{error}"))?;
    NonZeroUsize::new(jobs).ok_or_else(|| "the number of jobs must be at least 1".to_string())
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

/// Find the environment that the project runs in, in this order: the active
/// virtual environment, or else the active Conda environment, or else the `.venv` of the root of the
/// project, or else the base Conda environment, or else the first Python on the `PATH`.
///
/// A hook of prek or pre-commit runs in an environment of its own, which it activates, so an active
/// environment that holds the command itself is not taken first. The environment that the command is
/// installed in, if it is a virtual one, comes before the Python on the `PATH`, which is seldom the
/// one of the project.
fn find_environment(root: &Path, directory: &Path) -> Option<PathBuf> {
    let own = own_environment();
    if let Some(active) = std::env::var_os("VIRTUAL_ENV").filter(|active| !active.is_empty()) {
        let active = directory.join(active);
        if Some(resolve(&active)) != own {
            return Some(active);
        }
    }
    let conda = conda_environment(directory);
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
        .or_else(|| path_environment(directory))
}

/// The active Conda environment, which Pixi sets as well, and whether it is the base one, which every
/// shell of a default Conda installation activates.
fn conda_environment(directory: &Path) -> Option<(PathBuf, bool)> {
    let variable = |name| std::env::var_os(name).filter(|value: &OsString| !value.is_empty());
    let environment = directory.join(variable("CONDA_PREFIX")?);
    if !environment.is_dir() {
        return None;
    }
    let base = variable("_CONDA_ROOT").is_some_and(|root| directory.join(root) == environment)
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
    if level != Level::Warn {
        return finding.to_string();
    }
    format!(
        "{}:{}:{}: warning: {}",
        finding.path.display(),
        finding.line,
        finding.column,
        finding.message()
    )
}

/// Format a finding as a GitHub Actions workflow command, which shows it as an annotation.
fn github(finding: &Finding, level: Level) -> String {
    let command = if level == Level::Warn {
        "warning"
    } else {
        "error"
    };
    let title = escape_property(&format!("unref ({})", finding.code));
    let file = escape_property(&finding.path.display().to_string());
    format!(
        "::{command} title={title},file={file},line={},col={},endLine={},endColumn={}::{}",
        finding.line,
        finding.column,
        finding.end_line,
        finding.end_column,
        escape_data(&finding.to_string())
    )
}

/// A finding in the `json` output format. A finding is not in a notebook cell and has no fix.
#[derive(Serialize)]
struct JsonFinding {
    cell: Option<u32>,
    code: &'static str,
    end_location: JsonLocation,
    filename: String,
    fix: Option<()>,
    location: JsonLocation,
    message: String,
    noqa_row: Option<u32>,
    severity: &'static str,
    url: String,
}

/// A line and a column of a finding in the `json` output format.
#[derive(Serialize)]
struct JsonLocation {
    column: u32,
    row: u32,
}

impl JsonFinding {
    /// Lay out a finding for the `json` output format.
    fn new(finding: &Finding, level: Level) -> Self {
        Self {
            cell: None,
            code: finding.code.name(),
            end_location: JsonLocation {
                column: finding.end_column,
                row: finding.end_line,
            },
            // The file is absolute. A path that is not UTF-8 has its invalid bytes replaced, so that
            // the output stays JSON.
            filename: std::path::absolute(&finding.path)
                .as_deref()
                .unwrap_or(&finding.path)
                .to_string_lossy()
                .into_owned(),
            fix: None,
            location: JsonLocation {
                column: finding.column,
                row: finding.line,
            },
            message: finding.sentence(),
            // The line where an ignore comment ignores the finding.
            noqa_row: finding.code.can_be_ignored().then_some(finding.line),
            severity: if level == Level::Warn {
                "warning"
            } else {
                "error"
            },
            url: finding.code.url(),
        }
    }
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

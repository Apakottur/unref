//! The language server, which shows the findings of the projects that are open in an editor.
//!
//! The main thread reads the messages of the editor, and another one runs the checks. A finding depends
//! on the whole project, so each check covers every folder, and the cache makes an unchanged one fast.
//! The files are read from the disk, so edits count once they are saved.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use lsp_server::{Connection, ErrorCode, Message, Response};
use lsp_types::notification::{
    DidChangeWatchedFiles, DidChangeWorkspaceFolders, DidSaveTextDocument, Notification,
    PublishDiagnostics, ShowMessage,
};
use lsp_types::request::{RegisterCapability, Request};
use lsp_types::{
    CodeDescription, Diagnostic, DiagnosticSeverity, DiagnosticTag,
    DidChangeWatchedFilesRegistrationOptions, DidChangeWorkspaceFoldersParams, FileSystemWatcher,
    GlobPattern, InitializeParams, InitializeResult, MessageType, NumberOrString, OneOf, Position,
    PublishDiagnosticsParams, Range, Registration, RegistrationParams, SaveOptions,
    ServerCapabilities, ServerInfo, ShowMessageParams, TextDocumentSyncCapability,
    TextDocumentSyncOptions, TextDocumentSyncSaveOptions, Uri, WorkspaceFoldersServerCapabilities,
    WorkspaceServerCapabilities,
};
use url::Url;

use crate::config::load_config;
use crate::engine::find_unused;
use crate::files::decode_source;
use crate::models::{Finding, Level, Rule};
use crate::positions::SourcePositions;
use crate::timings::Timings;
use crate::{default_cache_directory, fail, project_environment, thread_pool};

/// The files that a check reads, which the editor watches for changes from outside it.
const WATCHED: [&str; 4] = [
    "**/*.py",
    "**/pyproject.toml",
    "**/.gitignore",
    "**/script.py.mako",
];

/// The diagnostics of each file that has any.
type Diagnostics = BTreeMap<PathBuf, Vec<Diagnostic>>;

/// Run the language server on the standard input and output until the editor stops it, with a
/// configuration file if one is given.
pub(crate) fn serve(config: Option<PathBuf>) -> ExitCode {
    let pool = match thread_pool(None) {
        Ok(pool) => pool,
        Err(error) => return fail(&error),
    };
    // The threads of the connection and of the checks are not waited for: once the editor asks the
    // server to exit, no answer is left to write.
    let (connection, _threads) = Connection::stdio();
    let connection = Arc::new(connection);
    match run(&connection, pool, config) {
        Ok(true) => ExitCode::SUCCESS,
        // The editor is gone without a request to shut down.
        Ok(false) => ExitCode::FAILURE,
        Err(error) => fail(&error),
    }
}

/// Answer the editor until it stops the server. Returns whether it asked to shut down first.
fn run(
    connection: &Arc<Connection>,
    pool: rayon::ThreadPool,
    config: Option<PathBuf>,
) -> Result<bool, String> {
    let (id, params) = connection
        .initialize_start()
        .map_err(|error| error.to_string())?;
    let params: InitializeParams =
        serde_json::from_value(params).map_err(|error| error.to_string())?;
    let result = serde_json::to_value(initialize_result()).map_err(|error| error.to_string())?;
    connection
        .initialize_finish(id, result)
        .map_err(|error| error.to_string())?;
    if watches_files(&params) {
        register_watchers(connection, config.as_deref());
    }

    let mut folders = initial_folders(&params);
    let (checks, requested) = channel();
    let checker = Checker {
        connection: Arc::clone(connection),
        pool,
        config,
        published: Diagnostics::new(),
        errors: BTreeSet::new(),
    };
    std::thread::spawn(move || checker.run(&requested));
    let _ = checks.send(folders.clone());

    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection
                    .handle_shutdown(&request)
                    .map_err(|error| error.to_string())?
                {
                    return Ok(true);
                }
                let response = Response::new_err(
                    request.id,
                    ErrorCode::MethodNotFound as i32,
                    format!("unknown request {}", request.method),
                );
                let _ = connection.sender.send(response.into());
            }
            Message::Notification(notification) => match notification.method.as_str() {
                "exit" => return Ok(false),
                DidSaveTextDocument::METHOD | DidChangeWatchedFiles::METHOD => {
                    let _ = checks.send(folders.clone());
                }
                DidChangeWorkspaceFolders::METHOD => {
                    let Ok(DidChangeWorkspaceFoldersParams { event }) =
                        serde_json::from_value(notification.params)
                    else {
                        continue;
                    };
                    let removed: Vec<PathBuf> = event
                        .removed
                        .iter()
                        .filter_map(|folder| to_path(&folder.uri))
                        .collect();
                    folders.retain(|folder| !removed.contains(folder));
                    folders.extend(event.added.iter().filter_map(|folder| to_path(&folder.uri)));
                    let _ = checks.send(folders.clone());
                }
                _ => {}
            },
            // The only request of the server is to watch files. An editor that refuses it still tells
            // when a file is saved.
            Message::Response(_) => {}
        }
    }
    Ok(false)
}

/// What the server can do.
fn initialize_result() -> InitializeResult {
    InitializeResult {
        capabilities: ServerCapabilities {
            text_document_sync: Some(TextDocumentSyncCapability::Options(
                TextDocumentSyncOptions {
                    open_close: Some(true),
                    save: Some(TextDocumentSyncSaveOptions::SaveOptions(
                        SaveOptions::default(),
                    )),
                    ..TextDocumentSyncOptions::default()
                },
            )),
            workspace: Some(WorkspaceServerCapabilities {
                workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                    supported: Some(true),
                    change_notifications: Some(OneOf::Left(true)),
                }),
                file_operations: None,
            }),
            ..ServerCapabilities::default()
        },
        server_info: Some(ServerInfo {
            name: "unref".to_string(),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
    }
}

/// Whether the editor can watch files for the server.
fn watches_files(params: &InitializeParams) -> bool {
    params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.did_change_watched_files)
        .and_then(|watched| watched.dynamic_registration)
        .unwrap_or(false)
}

/// Ask the editor to watch the files that a check reads, with the configuration file that is given.
fn register_watchers(connection: &Connection, config: Option<&Path>) {
    let config = config
        .and_then(Path::file_name)
        .map(|name| format!("**/{}", name.display()));
    let options = DidChangeWatchedFilesRegistrationOptions {
        watchers: WATCHED
            .into_iter()
            .map(str::to_string)
            .chain(config)
            .map(|pattern| FileSystemWatcher {
                glob_pattern: GlobPattern::String(pattern),
                kind: None,
            })
            .collect(),
    };
    let request = lsp_server::Request::new(
        "watch-files".to_string().into(),
        RegisterCapability::METHOD.to_string(),
        RegistrationParams {
            registrations: vec![Registration {
                id: "watch-files".to_string(),
                method: DidChangeWatchedFiles::METHOD.to_string(),
                register_options: serde_json::to_value(options).ok(),
            }],
        },
    );
    let _ = connection.sender.send(request.into());
}

/// The folders that are open when the server starts.
fn initial_folders(params: &InitializeParams) -> Vec<PathBuf> {
    // Editors without workspace folders give a root.
    #[expect(deprecated, reason = "older editors only give the root")]
    let root = params.root_uri.as_ref();
    match &params.workspace_folders {
        Some(folders) => folders
            .iter()
            .filter_map(|folder| to_path(&folder.uri))
            .collect(),
        None => root.and_then(to_path).into_iter().collect(),
    }
}

/// The path of a file or folder of the editor, or None if it is not on the disk.
fn to_path(uri: &Uri) -> Option<PathBuf> {
    Url::parse(uri.as_str()).ok()?.to_file_path().ok()
}

/// The name that the editor knows a file by.
fn to_uri(path: &Path) -> Option<Uri> {
    Url::from_file_path(path).ok()?.as_str().parse().ok()
}

/// Runs the checks, and sends the editor what changes from one to the next.
struct Checker {
    connection: Arc<Connection>,
    pool: rayon::ThreadPool,
    /// The configuration file that is given, in place of the one of each folder.
    config: Option<PathBuf>,
    /// The diagnostics that the editor shows.
    published: Diagnostics,
    /// The errors of the last check, which are not shown again while they last.
    errors: BTreeSet<String>,
}

impl Checker {
    /// Check the folders each time it is asked. The requests that come during a check are one.
    fn run(mut self, requested: &Receiver<Vec<PathBuf>>) {
        while let Ok(mut folders) = requested.recv() {
            while let Ok(later) = requested.try_recv() {
                folders = later;
            }
            self.check(&folders);
        }
    }

    /// Check each folder as a project of its own, and publish the diagnostics of all of them.
    fn check(&mut self, folders: &[PathBuf]) {
        let mut diagnostics = Diagnostics::new();
        let mut errors = BTreeSet::new();
        for folder in folders {
            // A bug that a project runs into should not stop the server.
            let result = catch_unwind(AssertUnwindSafe(|| {
                check_folder(folder, self.config.as_deref(), &self.pool)
            }))
            .unwrap_or_else(|_| Err("The check crashed".to_string()));
            match result {
                Ok(found) => merge(&mut diagnostics, found),
                Err(error) => {
                    errors.insert(format!("unref: {}: {error}", folder.display()));
                }
            }
        }
        for error in errors.difference(&self.errors) {
            self.notify::<ShowMessage>(ShowMessageParams {
                typ: MessageType::ERROR,
                message: error.clone(),
            });
        }
        self.errors = errors;
        self.publish(diagnostics);
    }

    /// Send the diagnostics of each file whose diagnostics changed, including one that has none left.
    fn publish(&mut self, diagnostics: Diagnostics) {
        for path in self.published.keys() {
            if !diagnostics.contains_key(path) {
                self.publish_file(path, Vec::new());
            }
        }
        for (path, found) in &diagnostics {
            if self.published.get(path) != Some(found) {
                self.publish_file(path, found.clone());
            }
        }
        self.published = diagnostics;
    }

    fn publish_file(&self, path: &Path, diagnostics: Vec<Diagnostic>) {
        if let Some(uri) = to_uri(path) {
            self.notify::<PublishDiagnostics>(PublishDiagnosticsParams {
                uri,
                diagnostics,
                version: None,
            });
        }
    }

    fn notify<N: Notification>(&self, params: N::Params) {
        let notification = lsp_server::Notification::new(N::METHOD.to_string(), params);
        let _ = self.connection.sender.send(notification.into());
    }
}

/// Add the diagnostics of a folder to those of the folders before it. Folders can overlap, and what
/// both find in a file is shown once.
fn merge(diagnostics: &mut Diagnostics, found: Diagnostics) {
    for (path, found) in found {
        match diagnostics.entry(path) {
            Entry::Vacant(entry) => {
                entry.insert(found);
            }
            Entry::Occupied(mut entry) => {
                for diagnostic in found {
                    if !entry.get().contains(&diagnostic) {
                        entry.get_mut().push(diagnostic);
                    }
                }
            }
        }
    }
}

/// Check the project of a folder, as `unref check` does in it.
fn check_folder(
    folder: &Path,
    config: Option<&Path>,
    pool: &rayon::ThreadPool,
) -> Result<Diagnostics, String> {
    let mut options = load_config(config, folder)?;
    options.python = project_environment(
        options.python.take(),
        &options.root,
        &options.working_directory,
    )?;
    options
        .cache_dir
        .get_or_insert_with(|| default_cache_directory(&options.root));
    let paths = [options.root.clone()];
    let findings = pool.install(|| find_unused(&options, &paths, &mut Timings::new(false), false));

    let mut by_file: BTreeMap<&Path, Vec<(&Finding, Level)>> = BTreeMap::new();
    for finding in &findings {
        let level = options.level(finding.code);
        if level != Level::Ignore && (!finding.transitive || options.show_transitive) {
            by_file
                .entry(&finding.path)
                .or_default()
                .push((finding, level));
        }
    }
    Ok(by_file
        .into_iter()
        .map(|(path, findings)| {
            // The file may have changed or gone since the check, which then runs again.
            let text = std::fs::read(path)
                .ok()
                .and_then(|bytes| decode_source(&bytes).ok())
                .unwrap_or_default();
            let positions = SourcePositions::new(&text);
            let diagnostics = findings
                .into_iter()
                .map(|(finding, level)| diagnostic(finding, level, &positions))
                .collect();
            (path.to_path_buf(), diagnostics)
        })
        .collect())
}

/// A finding as the editor shows it.
fn diagnostic(finding: &Finding, level: Level, positions: &SourcePositions) -> Diagnostic {
    let position = |line, column| {
        let (line, character) = positions.utf16(line, column);
        Position { line, character }
    };
    // Editors fade the names of the definitions. An unused module has no name to fade.
    let is_faded = matches!(
        finding.code,
        Rule::UnusedFunction
            | Rule::UnusedClass
            | Rule::UnusedMethod
            | Rule::UnusedVariable
            | Rule::UnusedAttribute
    );
    Diagnostic {
        range: Range {
            start: position(finding.line, finding.column),
            end: position(finding.end_line, finding.end_column),
        },
        severity: Some(if level == Level::Warn {
            DiagnosticSeverity::WARNING
        } else {
            DiagnosticSeverity::ERROR
        }),
        code: Some(NumberOrString::String(finding.code.name().to_string())),
        code_description: finding
            .code
            .url()
            .parse()
            .ok()
            .map(|href| CodeDescription { href }),
        source: Some("unref".to_string()),
        message: finding.sentence(),
        tags: is_faded.then(|| vec![DiagnosticTag::UNNECESSARY]),
        ..Diagnostic::default()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::check_folder;

    #[test]
    fn checks_leave_the_process_directory_unchanged() {
        let current = std::env::current_dir().unwrap();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        for (folder, used) in [(first.path(), "first"), (second.path(), "second")] {
            fs::create_dir(folder.join("linters")).unwrap();
            fs::write(
                folder.join("linters/unref.toml"),
                format!("used-names = [\"{used}\"]\ncache-dir = \"cache\"\n"),
            )
            .unwrap();
            fs::write(
                folder.join("main.py"),
                "def first(): pass\ndef second(): pass\n",
            )
            .unwrap();
        }
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        let check = |folder: &Path| {
            check_folder(folder, Some(Path::new("linters/unref.toml")), &pool).unwrap()
        };
        // Both cold checks and cache hits must be independent of other folders and the caller.
        for _ in 0..2 {
            let (a, b) = rayon::join(|| check(first.path()), || check(second.path()));
            assert_eq!(
                a[&first.path().join("main.py")][0].message,
                "Function 'second' is unused"
            );
            assert_eq!(
                b[&second.path().join("main.py")][0].message,
                "Function 'first' is unused"
            );
            assert_eq!(std::env::current_dir().unwrap(), current);
        }
        assert!(first.path().join("cache").is_dir());
        assert!(second.path().join("cache").is_dir());
        assert!(check_folder(first.path(), Some(Path::new("missing.toml")), &pool).is_err());
        assert_eq!(std::env::current_dir().unwrap(), current);
    }
}

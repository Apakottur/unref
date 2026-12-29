//! Tests of `unref server`, which talk to it as an editor does.

use std::fs;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use lsp_server::{Message, Notification, Request};
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;

/// How long to wait for a message that has to come.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait to tell that no message comes.
const QUIET: Duration = Duration::from_millis(1500);

struct Editor {
    server: Child,
    input: ChildStdin,
    messages: Receiver<Message>,
}

impl Editor {
    /// Start the server with the given parameters, and finish the handshake.
    fn start(params: Value) -> Self {
        Self::start_with(&[], params)
    }

    /// Start the server with the given options and parameters, and finish the handshake.
    fn start_with(options: &[&str], params: Value) -> Self {
        Self::start_with_environment(options, params, &[])
    }

    fn start_with_environment(
        options: &[&str],
        params: Value,
        environment: &[(&str, &str)],
    ) -> Self {
        let mut server = Command::new(env!("CARGO_BIN_EXE_unref"))
            .arg("server")
            .args(options)
            .envs(environment.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = server.stdin.take().unwrap();
        let mut output = BufReader::new(server.stdout.take().unwrap());
        let (sender, messages) = channel();
        std::thread::spawn(move || {
            while let Ok(Some(message)) = Message::read(&mut output) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        let mut editor = Self {
            server,
            input,
            messages,
        };
        editor.request("initialize", params);
        let Message::Response(response) = editor.receive() else {
            panic!("expected a response");
        };
        let result = serde_json::to_value(response).unwrap();
        assert_eq!(result["result"]["serverInfo"]["name"], "unref");
        editor.send("initialized", json!({}));
        editor
    }

    /// Start the server on some folders.
    fn open(folders: &[&Path]) -> Self {
        let folders: Vec<Value> = folders.iter().map(|path| folder(path)).collect();
        Self::start(json!({"capabilities": {}, "workspaceFolders": folders}))
    }

    fn request(&mut self, method: &str, params: Value) {
        let request = Request::new(1.into(), method.to_string(), params);
        Message::from(request).write(&mut self.input).unwrap();
    }

    fn send(&mut self, method: &str, params: Value) {
        let notification = Notification::new(method.to_string(), params);
        Message::from(notification).write(&mut self.input).unwrap();
    }

    fn save(&mut self, path: &Path) {
        self.send(
            "textDocument/didSave",
            json!({"textDocument": {"uri": uri(path)}}),
        );
    }

    fn receive(&self) -> Message {
        self.messages.recv_timeout(TIMEOUT).unwrap()
    }

    fn notification(&self, method: &str) -> Value {
        match self.receive() {
            Message::Notification(notification) if notification.method == method => {
                notification.params
            }
            other => panic!("expected {method}, got {other:?}"),
        }
    }

    /// The file and the diagnostics of the next message, which has to publish some.
    fn published(&self) -> (PathBuf, Vec<Value>) {
        let params = self.notification("textDocument/publishDiagnostics");
        let path = Url::parse(params["uri"].as_str().unwrap())
            .unwrap()
            .to_file_path()
            .unwrap();
        (path, params["diagnostics"].as_array().unwrap().clone())
    }

    /// The file and the messages of the next diagnostics.
    fn published_messages(&self) -> (PathBuf, Vec<String>) {
        let (path, diagnostics) = self.published();
        let messages = diagnostics
            .iter()
            .map(|diagnostic| diagnostic["message"].as_str().unwrap().to_string())
            .collect();
        (path, messages)
    }

    fn assert_quiet(&self) {
        let message = self.messages.recv_timeout(QUIET);
        assert!(
            matches!(message, Err(RecvTimeoutError::Timeout)),
            "{message:?}"
        );
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

fn uri(path: &Path) -> String {
    Url::from_file_path(path).unwrap().to_string()
}

fn folder(path: &Path) -> Value {
    json!({"uri": uri(path), "name": "project"})
}

/// Make a project of the given files.
fn project(files: &[(&str, &str)]) -> TempDir {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("pyproject.toml"), "").unwrap();
    for (name, text) in files {
        fs::write(directory.path().join(name), text).unwrap();
    }
    directory
}

fn unused(name: &str) -> Vec<String> {
    vec![format!("Function '{name}' is unused")]
}

#[test]
fn diagnostic() {
    // The name takes two UTF-16 code units for each of its characters.
    let project = project(&[("main.py", "def \u{1d4b3}\u{1d4b4}():\n    pass\n")]);
    let editor = Editor::open(&[project.path()]);

    let (path, diagnostics) = editor.published();

    assert_eq!(path, project.path().join("main.py"));
    // Python reads the name in its normal form, which the message shows.
    assert_eq!(
        diagnostics,
        [json!({
            "range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 8}},
            "severity": 1,
            "code": "unused-function",
            "codeDescription": {
                "href": "https://unref.readthedocs.io/en/latest/rules/#unused-function"
            },
            "source": "unref",
            "message": "Function 'XY' is unused",
            "tags": [1],
        })]
    );
}

#[test]
fn levels() {
    let project = project(&[(
        "main.py",
        "from missing_package import Base\n\n\nclass Child(Base):\n    pass\n\n\nx = 1\nprint(Child)\n",
    )]);
    fs::write(
        project.path().join("pyproject.toml"),
        "[tool.unref.rules]\nunused-variable = \"ignore\"\n",
    )
    .unwrap();
    let editor = Editor::open(&[project.path()]);

    let (_, diagnostics) = editor.published();

    // The missing package is a warning at the class, and the ignored rule is left out.
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0]["code"], "import-not-found");
    assert_eq!(diagnostics[0]["severity"], 2);
    assert_eq!(diagnostics[0]["range"]["start"]["line"], 3);
    assert_eq!(diagnostics[0].get("tags"), None);
}

#[test]
fn save_changes_other_files() {
    let project = project(&[
        ("a.py", "from b import helper\n\nhelper()\n"),
        ("b.py", "def helper():\n    pass\n"),
    ]);
    let (a, b) = (project.path().join("a.py"), project.path().join("b.py"));
    let mut editor = Editor::open(&[project.path()]);
    editor.assert_quiet();

    fs::write(&a, "print(1)\n").unwrap();
    editor.save(&a);
    assert_eq!(editor.published_messages(), (b.clone(), unused("helper")));

    // A check that finds the same sends nothing.
    editor.save(&a);
    editor.assert_quiet();

    fs::write(&a, "from b import helper\n\nhelper()\n").unwrap();
    editor.save(&a);
    assert_eq!(editor.published_messages(), (b, Vec::new()));
}

#[test]
fn watched_files() {
    let project = project(&[("main.py", "def unused():\n    pass\n")]);
    let mut editor = Editor::start(json!({
        "capabilities": {"workspace": {"didChangeWatchedFiles": {"dynamicRegistration": true}}},
        "workspaceFolders": [folder(project.path())],
    }));
    let Message::Request(request) = editor.receive() else {
        panic!("expected a request");
    };
    assert_eq!(request.method, "client/registerCapability");
    assert_eq!(
        request.params["registrations"][0]["registerOptions"]["watchers"][0]["globPattern"],
        "**/*.py"
    );
    // The first check is over before the new file is written, or it could find the file too.
    assert_eq!(
        editor.published_messages(),
        (project.path().join("main.py"), unused("unused"))
    );

    let new = project.path().join("new.py");
    fs::write(&new, "def function():\n    pass\n").unwrap();
    editor.send(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": uri(&new), "type": 1}]}),
    );
    assert_eq!(
        editor.published_messages(),
        (new.clone(), unused("function"))
    );

    // The diagnostics of a file that is deleted are cleared.
    fs::remove_file(&new).unwrap();
    editor.send(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": uri(&new), "type": 3}]}),
    );
    assert_eq!(editor.published_messages(), (new, Vec::new()));
}

#[test]
fn folders() {
    // Each folder is a project of its own, so a name used in one is still unused in the other.
    let first = project(&[("first.py", "def function():\n    pass\n")]);
    let second = project(&[("second.py", "def function():\n    pass\n\n\nfunction()\n")]);
    let third = project(&[("third.py", "def other():\n    pass\n")]);
    let mut editor = Editor::open(&[first.path(), second.path()]);
    let first_file = first.path().join("first.py");
    assert_eq!(
        editor.published_messages(),
        (first_file.clone(), unused("function"))
    );

    editor.send(
        "workspace/didChangeWorkspaceFolders",
        json!({"event": {"added": [folder(third.path())], "removed": [folder(first.path())]}}),
    );
    assert_eq!(editor.published_messages(), (first_file, Vec::new()));
    assert_eq!(
        editor.published_messages(),
        (third.path().join("third.py"), unused("other"))
    );
    editor.assert_quiet();
}

#[test]
fn folder_under_root() {
    // The project of a folder is the one that it is in, and a finding of two folders is shown once.
    let project = project(&[("main.py", "def function():\n    pass\n")]);
    let below = project.path().join("below");
    fs::create_dir(&below).unwrap();
    let editor = Editor::open(&[project.path(), &below]);

    assert_eq!(
        editor.published_messages(),
        (project.path().join("main.py"), unused("function"))
    );
    editor.assert_quiet();
}

#[test]
fn given_configuration() {
    // The file is relative to the folder, in place of its `pyproject.toml`, and so are its paths.
    let project = project(&[
        ("main.py", "def function():\n    pass\n"),
        ("generated.py", "def other():\n    pass\n"),
    ]);
    let pyproject = "[tool.unref]\nused-names = [\"function\"]\n";
    fs::write(project.path().join("pyproject.toml"), pyproject).unwrap();
    fs::create_dir(project.path().join("linters")).unwrap();
    let config = project.path().join("linters").join("unref.toml");
    fs::write(&config, "exclude = [\"generated.py\"]\n").unwrap();
    let mut editor = Editor::start_with(
        &["--config", "linters/unref.toml"],
        json!({
            "capabilities": {"workspace": {"didChangeWatchedFiles": {"dynamicRegistration": true}}},
            "workspaceFolders": [folder(project.path())],
        }),
    );

    let Message::Request(request) = editor.receive() else {
        panic!("expected a request");
    };
    let watchers = &request.params["registrations"][0]["registerOptions"]["watchers"];
    let last = watchers.as_array().unwrap().last().unwrap();
    assert_eq!(last["globPattern"], "**/unref.toml");
    let main = project.path().join("main.py");
    assert_eq!(
        editor.published_messages(),
        (main.clone(), unused("function"))
    );
    editor.assert_quiet();

    fs::write(
        &config,
        "exclude = [\"generated.py\"]\nused-names = [\"function\"]\n",
    )
    .unwrap();
    editor.send(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": uri(&config), "type": 2}]}),
    );
    assert_eq!(editor.published_messages(), (main, Vec::new()));
}

#[test]
fn invalid_configuration() {
    let project = project(&[("main.py", "def function():\n    pass\n")]);
    let config = project.path().join("pyproject.toml");
    fs::write(&config, "[tool.unref]\noutput-format = 1\n").unwrap();
    let mut editor = Editor::open(&[project.path()]);

    let message = editor.notification("window/showMessage");
    assert_eq!(message["type"], 1);
    assert!(
        message["message"]
            .as_str()
            .unwrap()
            .contains("Option 'output-format'"),
        "{message}"
    );

    // The error is shown once while it lasts, and the check runs once it is fixed.
    editor.save(&config);
    editor.assert_quiet();
    fs::write(&config, "").unwrap();
    editor.save(&config);
    assert_eq!(
        editor.published_messages(),
        (project.path().join("main.py"), unused("function"))
    );
}

#[test]
fn shutdown() {
    let project = project(&[]);
    let mut editor = Editor::open(&[project.path()]);
    // A request that the server does not know gets an error, and the server goes on.
    editor.request("textDocument/hover", json!({}));
    let Message::Response(response) = editor.receive() else {
        panic!("expected a response");
    };
    assert_eq!(
        serde_json::to_value(response).unwrap()["error"]["code"],
        -32601
    );

    editor.request("shutdown", Value::Null);
    assert!(matches!(editor.receive(), Message::Response(_)));
    editor.send("exit", Value::Null);
    assert!(editor.server.wait().unwrap().success());
}

#[test]
fn closed_input() {
    // The server stops with the editor, even if the editor does not say so.
    let mut server = Command::new(env!("CARGO_BIN_EXE_unref"))
        .arg("server")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    server.stdin.take().unwrap().flush().unwrap();
    assert!(!server.wait().unwrap().success());
}

#[cfg(unix)]
#[test]
fn linked_workspace_paths() {
    use std::os::unix::fs::symlink;

    let project = project(&[("main.py", "def function():\n    pass\n")]);
    let links = tempfile::tempdir().unwrap();
    let linked = links.path().join("workspace");
    symlink(project.path(), &linked).unwrap();
    let editor = Editor::open(&[&linked]);
    assert_eq!(
        editor.published_messages(),
        (linked.join("main.py"), unused("function"))
    );
    editor.assert_quiet();

    // Discovery above a linked folder follows the physical parent, not the link's parent.
    let below = project.path().join("below");
    fs::create_dir(&below).unwrap();
    let linked_below = links.path().join("below");
    symlink(&below, &linked_below).unwrap();
    let editor = Editor::open(&[&linked_below]);
    assert_eq!(
        editor.published_messages(),
        (
            project.path().canonicalize().unwrap().join("main.py"),
            unused("function")
        )
    );
    editor.assert_quiet();
}

#[test]
fn relative_python_path_in_each_workspace() {
    let source =
        "from dependency import Base\nclass Child(Base):\n    def hook(self): pass\nChild()\n";
    let first = project(&[("main.py", source)]);
    let second = project(&[("main.py", source)]);
    for (project, base) in [
        (&first, "class Base:\n    def hook(self): pass\n"),
        (&second, "class Base: pass\n"),
    ] {
        fs::create_dir(project.path().join("dependencies")).unwrap();
        fs::write(project.path().join("dependencies/dependency.py"), base).unwrap();
        fs::write(
            project.path().join("pyproject.toml"),
            "[tool.unref]\nexclude = [\"dependencies\"]\n",
        )
        .unwrap();
    }
    let editor = Editor::start_with_environment(
        &[],
        json!({"capabilities": {}, "workspaceFolders": [folder(first.path()), folder(second.path())]}),
        &[("PYTHONPATH", "dependencies")],
    );
    assert_eq!(
        editor.published_messages(),
        (
            second.path().join("main.py"),
            vec!["Method 'hook' is unused".to_string()]
        )
    );
    editor.assert_quiet();
}

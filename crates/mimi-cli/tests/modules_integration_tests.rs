//! `mimi modules`, through the binary.

mod mock_ollama;

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use mock_ollama::{MockOllama, NO_GRAPH};
use predicates::prelude::*;

/// `mimi modules ...` looking for modules in `root` only.
fn modules(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("mimi").unwrap();
    command
        .env("MIMI_MODULES_DIR", root)
        .arg("modules")
        .args(args);
    command
}

fn module(root: &Path, name: &str, manifest: &str) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("module.toml"), manifest).unwrap();
}

/// The `modules/` folder of this repository.
fn shipped() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules")
}

#[test]
fn test_the_modules_of_a_folder_are_listed_with_the_broken_ones() {
    let root = tempfile::tempdir().unwrap();
    module(
        root.path(),
        "game",
        "description = 'Plays a game'\ncommand = ['game-server']\n",
    );
    module(root.path(), "half", "description = 'No command'\n");

    modules(root.path(), &["list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("game  Plays a game"))
        .stdout(
            predicate::str::contains("Not a module:")
                .and(predicate::str::contains("missing field `command`")),
        );
}

#[test]
fn test_listing_as_json_gives_a_document() {
    let root = tempfile::tempdir().unwrap();
    module(
        root.path(),
        "game",
        "description = 'Plays a game'\ncommand = ['game-server', '--port', '9000']\n",
    );

    let output = modules(root.path(), &["--output", "json", "list"])
        .output()
        .unwrap();

    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["modules"][0]["name"], "game");
    assert_eq!(
        document["modules"][0]["command"],
        serde_json::json!(["game-server", "--port", "9000"])
    );
    assert_eq!(document["broken"], serde_json::json!([]));
}

#[test]
fn test_a_folder_without_modules_says_so_and_succeeds() {
    let root = tempfile::tempdir().unwrap();

    modules(root.path(), &["list"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("There are no modules in "));
}

#[test]
fn test_a_module_that_is_not_there_exits_with_not_found() {
    let root = tempfile::tempdir().unwrap();

    modules(root.path(), &["tools", "mindustry"])
        .assert()
        .code(6)
        .stderr(predicate::str::contains(
            "there is no module named `mindustry`",
        ))
        .stderr(predicate::str::contains("mimi modules list"));
}

#[test]
fn test_a_module_with_a_wrong_manifest_says_what_is_wrong_with_it() {
    let root = tempfile::tempdir().unwrap();
    module(root.path(), "half", "description = 'No command'\n");

    modules(root.path(), &["tools", "half"])
        .assert()
        .code(3)
        .stderr(predicate::str::contains(
            "module.toml: missing field `command`",
        ));
}

#[test]
fn test_a_module_whose_program_is_missing_names_the_command() {
    let root = tempfile::tempdir().unwrap();
    module(
        root.path(),
        "ghost",
        "description = 'x'\ncommand = ['mimi-no-such-program', '--now']\n",
    );

    modules(root.path(), &["tools", "ghost"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "could not be started with `mimi-no-such-program --now`",
        ));
}

#[test]
fn test_arguments_that_are_not_a_json_object_are_a_usage_error() {
    let root = tempfile::tempdir().unwrap();
    module(
        root.path(),
        "game",
        "description = 'x'\ncommand = ['never-started']\n",
    );

    modules(root.path(), &["call", "game", "build", "x=3"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("JSON object"));
}

/// The example module is a Python script, started as `python3`.
#[cfg(unix)]
mod the_example_module {
    use super::*;

    #[test]
    fn test_it_is_listed_and_shows_its_tools() {
        modules(&shipped(), &["list"])
            .assert()
            .success()
            .stdout(predicate::str::starts_with("example  "));

        modules(&shipped(), &["tools", "example"])
            .assert()
            .success()
            .stdout("echo(text)  Says the text back.\nadd(a, b)  Adds two numbers.\n");
    }

    #[test]
    fn test_its_tools_run() {
        modules(
            &shipped(),
            &["call", "example", "echo", r#"{"text": "olá, MiMi"}"#],
        )
        .assert()
        .success()
        .stdout("olá, MiMi\n");

        modules(
            &shipped(),
            &["call", "example", "add", r#"{"a": 2, "b": 40}"#],
        )
        .assert()
        .success()
        .stdout("42\n");
    }

    #[test]
    fn test_a_tool_that_fails_says_why_and_fails_the_command() {
        modules(&shipped(), &["call", "example", "add", r#"{"a": 2}"#])
            .assert()
            .code(1)
            .stdout("add needs the argument 'b'\n");

        let output = modules(
            &shipped(),
            &[
                "--output",
                "json",
                "call",
                "example",
                "add",
                r#"{"a": "x", "b": 1}"#,
            ],
        )
        .output()
        .unwrap();
        let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(document["is_error"], true);
        assert_eq!(output.status.code(), Some(1));
    }

    #[test]
    fn test_a_tool_it_does_not_have_is_refused_by_the_module() {
        modules(&shipped(), &["call", "example", "dig"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                "refused tools/call: there is no tool named 'dig'",
            ));
    }
}

/// `mimi modules ask`, against the stand-in model server.
mod the_model_chooses_a_tool {
    use super::*;

    /// `mimi modules ask ...` with the stand-in at `endpoint` as the only model server.
    fn ask(endpoint: &str, root: &Path, args: &[&str]) -> Command {
        let mut command = modules(root, &["ask"]);
        command
            .args(args)
            .env("MIMI_ADAPTER_TYPE", "ollama")
            .env("MIMI_ADAPTER_ENDPOINT", endpoint)
            .env("OLLAMA_MODEL", "mock-model")
            .env("MIMI_ADAPTER_FALLBACK", "off")
            .env(NO_GRAPH.0, NO_GRAPH.1);
        command
    }

    #[test]
    fn test_the_tool_the_model_names_is_run_with_the_arguments_it_gives() {
        let ollama = MockOllama::start(r#"{"tool": "add", "arguments": {"a": 2, "b": 40}}"#);

        ask(&ollama.url, &shipped(), &["example", "What is 2 plus 40?"])
            .assert()
            .success()
            .stdout("add\n42\n");

        // The schema sent to the model offers only the module's own tools.
        let chat = &ollama.chats()[0];
        assert_eq!(
            chat["format"]["properties"]["tool"]["enum"],
            serde_json::json!(["echo", "add"])
        );
    }

    #[test]
    fn test_the_reason_the_model_gives_is_shown_with_the_tool() {
        let ollama = MockOllama::start(
            r#"{"tool": "echo", "arguments": {"text": "oi"}, "reason": "it only has to answer"}"#,
        );

        ask(&ollama.url, &shipped(), &["example", "say oi"])
            .assert()
            .success()
            .stdout("echo (it only has to answer)\noi\n");
    }

    #[test]
    fn test_a_tool_the_module_does_not_have_fails_the_command() {
        let ollama = MockOllama::start(r#"{"tool": "dig", "arguments": {}}"#);

        ask(&ollama.url, &shipped(), &["example", "dig a hole"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("not one of the tools offered"));
    }

    #[test]
    fn test_prose_instead_of_the_document_asked_for_fails_the_command() {
        // The Ollama client itself refuses this before `decide` ever sees it.
        let ollama = MockOllama::start("Sure, I would call the add tool.");

        ask(&ollama.url, &shipped(), &["example", "add 2 and 2"])
            .assert()
            .code(4)
            .stderr(predicate::str::contains("did not answer with JSON"));
    }

    #[test]
    fn test_a_module_with_no_tools_is_not_asked_at_all() {
        let root = tempfile::tempdir().unwrap();
        module(
            root.path(),
            "idle",
            "description = 'x'\ncommand = ['python3', 'server.py']\n",
        );
        std::fs::write(
            root.path().join("idle").join("server.py"),
            "import sys, json\nfor line in sys.stdin:\n    message = json.loads(line)\n    if 'id' not in message:\n        continue\n    if message['method'] == 'server/discover':\n        result = {'supportedVersions': ['2026-07-28']}\n    else:\n        result = {'tools': []}\n    print(json.dumps({'jsonrpc': '2.0', 'id': message['id'], 'result': result}))\n    sys.stdout.flush()\n",
)
        .unwrap();
        // The mock is started so a call to it would fail this test, even unreached.
        let ollama = MockOllama::failing("500 Internal Server Error", "should not be called");

        ask(&ollama.url, root.path(), &["idle", "x"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("no tools to choose from"));
    }
}

//! A session with a real process: the example module that ships with this crate.

use std::path::Path;
use std::time::{Duration, Instant};

use mimi_modules::{Module, ModuleError, Session, MANIFEST};
use serde_json::json;

const EXAMPLE: &str = env!("CARGO_BIN_EXE_mimi-example-module");

fn toml_string(text: &str) -> String {
    format!("'{text}'")
}

/// A module in `root` that runs `program` with `arguments`.
fn module(root: &Path, program: &str, arguments: &[&str], more: &str) -> Module {
    let dir = root.join("example");
    std::fs::create_dir_all(&dir).unwrap();
    let command: Vec<String> = std::iter::once(program)
        .chain(arguments.iter().copied())
        .map(toml_string)
        .collect();
    let manifest = format!(
        "description = 'An example'\ncommand = [{}]\n{more}",
        command.join(", ")
    );
    std::fs::write(dir.join(MANIFEST), manifest).unwrap();
    Module::load(&dir).unwrap()
}

#[tokio::test]
async fn the_example_module_lists_its_tools_and_runs_them() {
    let root = tempfile::tempdir().unwrap();
    let mut session = Session::start(&module(root.path(), EXAMPLE, &[], ""))
        .await
        .unwrap();

    let tools = session.tools().await.unwrap();
    let echoed = session
        .call("echo", json!({ "text": "olá, módulo" }))
        .await
        .unwrap();
    let added = session
        .call("add", json!({ "a": 2, "b": 40.5 }))
        .await
        .unwrap();
    let wrong = session.call("add", json!({ "a": "two" })).await.unwrap();
    let unknown = session.call("dig", json!({})).await.unwrap_err();
    session.close().await;

    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["echo", "add"]);
    assert_eq!(tools[0].input_schema["required"], json!(["text"]));
    assert_eq!(
        (echoed.text.as_str(), echoed.is_error),
        ("olá, módulo", false)
    );
    assert_eq!(added.text, "42.5");
    assert!(wrong.is_error);
    assert!(wrong.text.contains("needs the numbers"), "{}", wrong.text);
    assert!(matches!(unknown, ModuleError::Refused { .. }), "{unknown}");
}

#[tokio::test]
async fn the_example_module_is_reached_as_a_legacy_server_too() {
    let root = tempfile::tempdir().unwrap();
    let asked = module(root.path(), EXAMPLE, &["--legacy"], "");
    let told = module(root.path(), EXAMPLE, &["--legacy"], "era = 'legacy'\n");

    for module in [asked, told] {
        let mut session = Session::start(&module).await.unwrap();
        let outcome = session
            .call("add", json!({ "a": 1, "b": 2 }))
            .await
            .unwrap();
        session.close().await;
        assert_eq!(outcome.text, "3");
    }
}

#[tokio::test]
async fn a_program_that_does_not_exist_is_named_with_its_command() {
    let root = tempfile::tempdir().unwrap();
    let module = module(root.path(), "mimi-no-such-program", &["--now"], "");

    let error = Session::start(&module).await.err().unwrap();

    assert!(matches!(error, ModuleError::Spawn { .. }), "{error}");
    assert!(
        error.to_string().contains("`mimi-no-such-program --now`"),
        "{error}"
    );
}

#[tokio::test]
async fn a_program_that_stops_is_reported_with_what_it_said() {
    let root = tempfile::tempdir().unwrap();
    let module = module(root.path(), EXAMPLE, &["--verbose"], "");

    let error = Session::start(&module).await.err().unwrap();

    assert!(matches!(error, ModuleError::Exited { .. }), "{error}");
    assert!(
        error.to_string().contains("unknown argument --verbose"),
        "{error}"
    );
}

#[tokio::test]
async fn a_module_sees_its_own_variables_and_not_the_keys_of_mimi() {
    // The module here is a shell, so the test can ask it what it sees.
    #[cfg(unix)]
    {
        let root = tempfile::tempdir().unwrap();
        let script = r#"read line; printf '{"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2026-07-28"]}}\n'; read line; printf '{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"%s|%s|%s"}]}}\n' "$GAME_PORT" "${MIMI_TEST_SECRET:-unset}" "$(basename "$PWD")""#;
        std::fs::write(root.path().join("probe.sh"), script).unwrap();
        let script_path = root.path().join("probe.sh");
        let module = module(
            root.path(),
            "sh",
            &[script_path.to_str().unwrap()],
            "[env]\nGAME_PORT = '9000'\n",
        );
        // SAFETY: no other test of this binary reads or writes this variable.
        unsafe { std::env::set_var("MIMI_TEST_SECRET", "do-not-leak") };

        let mut session = Session::start(&module).await.unwrap();
        let seen = session.call("anything", json!({})).await.unwrap();
        session.close().await;

        assert_eq!(seen.text, "9000|unset|example");
    }
}

#[tokio::test]
async fn closing_a_session_lets_the_module_leave_at_once() {
    let root = tempfile::tempdir().unwrap();
    let session = Session::start(&module(root.path(), EXAMPLE, &[], ""))
        .await
        .unwrap();

    let started = Instant::now();
    session.close().await;

    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
}

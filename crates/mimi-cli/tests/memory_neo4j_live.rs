//! Memories through the built binary: kept in a real Neo4j, embedded by the local
//! stand-in for the model server, so every vector is the same on every run.
//!
//! Needs a Neo4j with no memories stored. The test stops before it writes when it finds
//! any, and removes what it wrote.
//!
//! ```bash
//! docker run -d --rm --name mimi-neo4j-test -p 127.0.0.1:17687:7687 \
//!     -e NEO4J_AUTH=neo4j/mimi-password neo4j:5.15-community
//! NEO4J_URI=bolt://127.0.0.1:17687 \
//!     cargo test -p mimi-cli --test memory_neo4j_live -- --ignored
//! ```

mod mock_ollama;

use assert_cmd::Command;
use mock_ollama::{messages, MockOllama};
use predicates::prelude::*;
use serde_json::Value;

const REPLY: &str = "pong from the mock model";
// The stand-in compares texts by the words they share, so these share none.
const DOOR: &str = "Office door code: 5829.";
const DOG: &str = "Faísca, a podengo, is my dog.";
const STAGING: &str = "Staging server listens on port 8443.";

/// `mimi` with the stand-in as its only model server. The graph is the one the
/// environment of the test names.
fn mimi(ollama: &MockOllama) -> Command {
    let mut command = Command::cargo_bin("mimi").unwrap();
    command
        .env("MIMI_ADAPTER_TYPE", "ollama")
        .env("MIMI_ADAPTER_ENDPOINT", &ollama.url)
        .env("OLLAMA_MODEL", "mock-model")
        .env("OLLAMA_EMBED_MODEL", "mock-embedder")
        .env("MIMI_ADAPTER_FALLBACK", "off")
        .env_remove("MIMI_MEMORY")
        .env_remove("MIMI_MEMORY_LIMIT")
        .env_remove("MIMI_MEMORY_MIN_SIMILARITY");
    command
}

fn stdout_of(command: &mut Command) -> String {
    let output = command.assert().success().get_output().stdout.clone();
    String::from_utf8(output).expect("text output")
}

fn listed(ollama: &MockOllama) -> Vec<Value> {
    let text = stdout_of(mimi(ollama).args(["--output", "json", "memory", "list"]));
    serde_json::from_str(&text).expect("a JSON list of memories")
}

/// The system message of a chat request, when it has one.
fn system_of(chat: &Value) -> Option<String> {
    messages(chat)
        .into_iter()
        .find(|(role, _)| role == "system")
        .map(|(_, content)| content)
}

/// Forgets every memory this test wrote, also when an assertion fails on the way.
struct Written<'a> {
    ollama: &'a MockOllama,
}

impl Drop for Written<'_> {
    fn drop(&mut self) {
        for text in [DOOR, DOG, STAGING] {
            let id = id_of(self.ollama, text);
            if let Some(id) = id {
                let _ = mimi(self.ollama).args(["memory", "forget", &id]).output();
            }
        }
    }
}

fn id_of(ollama: &MockOllama, text: &str) -> Option<String> {
    let output = mimi(ollama)
        .args(["--output", "json", "memory", "list", "--limit", "1000"])
        .output()
        .ok()?;
    let memories: Vec<Value> = serde_json::from_slice(&output.stdout).ok()?;
    memories
        .iter()
        .find(|memory| memory["text"] == text)
        .and_then(|memory| memory["id"].as_str().map(str::to_string))
}

#[test]
#[ignore = "requires running Neo4j at NEO4J_URI, with no memories stored"]
fn memories_are_kept_found_and_given_to_the_model() {
    let ollama = MockOllama::start(REPLY);
    assert_eq!(
        listed(&ollama),
        Vec::<Value>::new(),
        "this test needs a Neo4j without memories; it forgets none that it did not write"
    );
    let _written = Written { ollama: &ollama };

    // Remembered once, however often it is told.
    let told = stdout_of(mimi(&ollama).args(["memory", "add", DOOR]));
    assert!(told.starts_with("Remembered (mem:"), "{told}");
    assert_eq!(stdout_of(mimi(&ollama).args(["memory", "add", DOOR])), told);
    mimi(&ollama)
        .args(["memory", "add", DOG])
        .assert()
        .success();
    mimi(&ollama)
        .args(["memory", "add", STAGING])
        .assert()
        .success();
    let memories = listed(&ollama);
    assert_eq!(memories.len(), 3);
    assert_eq!(memories[0]["text"], STAGING, "newest first");

    // Found by what it is about, closest first.
    let found = stdout_of(mimi(&ollama).args(["memory", "search", "staging server port?"]));
    let first = found.lines().next().unwrap_or_default();
    assert!(first.ends_with(STAGING), "{found}");
    assert_eq!(found.lines().count(), 3, "{found}");

    // `exec` hands the model what is close to the task, and nothing else.
    mimi(&ollama)
        .args(["exec", "office door code?"])
        .assert()
        .success()
        .stdout(predicate::str::contains(REPLY));
    let system = system_of(ollama.chats().last().unwrap()).expect("a system message");
    assert!(system.contains(DOOR), "{system}");
    assert!(!system.contains(DOG), "{system}");
    assert!(!system.contains(STAGING), "{system}");

    // So does `query --include-context`; a plain `query` is the bare model.
    mimi(&ollama)
        .args(["query", "--include-context", "my dog?"])
        .assert()
        .success();
    let system = system_of(ollama.chats().last().unwrap()).expect("a system message");
    assert!(system.contains(DOG), "{system}");
    mimi(&ollama).args(["query", "my dog?"]).assert().success();
    assert_eq!(system_of(ollama.chats().last().unwrap()), None);

    // A session recalls for each message, and `.remember` adds to what it recalls.
    let before = ollama.chats().len();
    let session = stdout_of(
        mimi(&ollama)
            .args(["repl", "--no-history"])
            .write_stdin("staging server port?\nhello there\n.status\n"),
    );
    assert!(
        session.contains("Memory        3 memories, embedded with mock-embedder"),
        "{session}"
    );
    let chats = ollama.chats();
    let about_staging = system_of(&chats[before]).expect("a system message");
    assert!(about_staging.contains(STAGING), "{about_staging}");
    assert!(!about_staging.contains(DOOR), "{about_staging}");
    assert_eq!(
        system_of(&chats[before + 1]),
        None,
        "nothing stored is close to a greeting"
    );

    // Switched off, nothing is recalled and nothing is embedded.
    let embedded = ollama.embedded().len();
    mimi(&ollama)
        .args(["exec", "office door code?"])
        .env("MIMI_MEMORY", "off")
        .assert()
        .success();
    let system = system_of(ollama.chats().last().unwrap()).unwrap_or_default();
    assert!(!system.contains(DOOR), "{system}");
    assert_eq!(ollama.embedded().len(), embedded);

    // Another embedding model is told apart, and `reembed` moves the memories to it.
    mimi(&ollama)
        .args(["memory", "search", "door"])
        .env("OLLAMA_EMBED_MODEL", "another-embedder")
        .assert()
        .code(3)
        .stderr(
            predicate::str::contains("mock-embedder")
                .and(predicate::str::contains("mimi memory reembed")),
        );
    let moved = stdout_of(
        mimi(&ollama)
            .args(["memory", "reembed"])
            .env("OLLAMA_EMBED_MODEL", "another-embedder"),
    );
    assert_eq!(moved, "3 memories embedded again with another-embedder.\n");
    let found = stdout_of(
        mimi(&ollama)
            .args(["memory", "search", "office door code", "--limit", "1"])
            .env("OLLAMA_EMBED_MODEL", "another-embedder"),
    );
    assert!(found.trim_end().ends_with(DOOR), "{found}");
    mimi(&ollama).args(["memory", "reembed"]).assert().success();

    // Listing compares nothing, so it works with an adapter that cannot embed.
    let cannot_embed = [
        ("MIMI_ADAPTER_TYPE", "gemini"),
        ("GEMINI_API_KEY", "unused"),
    ];
    mimi(&ollama)
        .args(["memory", "list"])
        .envs(cannot_embed)
        .assert()
        .success()
        .stdout(predicate::str::contains(STAGING));
    mimi(&ollama)
        .args(["memory", "search", "office door code"])
        .envs(cannot_embed)
        .assert()
        .code(3)
        .stderr(predicate::str::contains(
            "no adapter in use has an embedding model",
        ));

    // Forgotten memories are gone for the model as well.
    let door = id_of(&ollama, DOOR).expect("the door is still remembered");
    assert_eq!(
        stdout_of(mimi(&ollama).args(["memory", "forget", &door])),
        "Forgotten.\n"
    );
    mimi(&ollama)
        .args(["memory", "forget", &door])
        .assert()
        .code(6);
    mimi(&ollama)
        .args(["exec", "office door code?"])
        .assert()
        .success();
    let system = system_of(ollama.chats().last().unwrap()).unwrap_or_default();
    assert!(!system.contains(DOOR), "{system}");
    assert_eq!(listed(&ollama).len(), 2);
}

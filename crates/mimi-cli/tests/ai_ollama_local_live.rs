//! Live tests against a local Ollama server (GPU).
//!
//! Ignored by default: they need `ollama serve` on `localhost:11434` with the
//! default local model pulled. Run with:
//!
//! ```bash
//! ollama pull qwen3.5:4b-q4_K_M
//! cargo test -p mimi-cli --test ai_ollama_local_live -- --ignored
//! ```

use mimi_cli::ai::ollama_client::OllamaMode;
use mimi_cli::ai::{AdapterConfig, AdapterFallbacks, AiAdapter, AiRequest, OllamaAdapter};

fn local_config(model: &str) -> AdapterConfig {
    let vars = [("OLLAMA_MODEL", model)];
    AdapterConfig::resolve_with(&AdapterFallbacks::default(), |key| {
        vars.iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.to_string())
    })
    .expect("local config resolves without credentials")
}

fn request(prompt: &str, system_context: Option<&str>) -> AiRequest {
    AiRequest {
        prompt: prompt.to_string(),
        model: None,
        temperature: Some(0.0),
        max_tokens: Some(64),
        system_context: system_context.map(str::to_string),
    }
}

#[tokio::test]
#[ignore = "needs a local Ollama server with the default model pulled"]
async fn local_model_answers_from_the_injected_system_context() {
    let adapter = OllamaAdapter::new(local_config(OllamaMode::Local.profile().model));
    adapter.health_check().await.expect("Ollama is reachable");

    let response = adapter
        .invoke(request(
            "What is the project codename? Answer with the codename only.",
            Some("Known context:\n- [ctx-17] The project codename is HELIODOR."),
        ))
        .await
        .expect("local model responds");

    assert!(
        response.content.contains("HELIODOR"),
        "system context did not reach the model: {:?}",
        response.content
    );
    assert!(response.tokens_used > 0, "token usage should be reported");
}

#[tokio::test]
#[ignore = "needs a local Ollama server"]
async fn missing_local_model_explains_how_to_pull_it() {
    let adapter = OllamaAdapter::new(local_config("mimi-test-model-that-does-not-exist:1b"));

    let error = adapter
        .invoke(request("hello", None))
        .await
        .expect_err("unknown model must fail");

    assert!(
        error
            .to_string()
            .contains("ollama pull mimi-test-model-that-does-not-exist:1b"),
        "error should tell the user what to run: {error}"
    );
}

#[tokio::test]
#[ignore = "needs a local Ollama server with the default model pulled"]
async fn local_model_streams_its_answer_in_pieces() {
    let adapter = OllamaAdapter::new(local_config(OllamaMode::Local.profile().model));
    let mut pieces: Vec<String> = Vec::new();
    let mut on_text = |text: &str| pieces.push(text.to_string());

    let response = adapter
        .invoke_streaming(
            request("Count from one to eight in words.", None),
            &mut on_text,
        )
        .await
        .expect("local model responds");

    assert!(pieces.len() > 1, "expected several pieces, got {pieces:?}");
    assert_eq!(pieces.concat(), response.content);
    assert!(response.tokens_used > 0, "token usage should be reported");
}

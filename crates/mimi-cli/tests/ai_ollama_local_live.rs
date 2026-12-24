//! Live tests against a local Ollama server (GPU).
//!
//! Ignored by default: they need `ollama serve` on `localhost:11434` with the
//! default local model pulled. Run with:
//!
//! ```bash
//! ollama pull qwen3.5:4b-q4_K_M
//! ollama pull embeddinggemma:300m-qat-q8_0
//! cargo test -p mimi-cli --test ai_ollama_local_live -- --ignored
//! ```

use mimi_cli::ai::ollama_client::OllamaMode;
use mimi_cli::ai::{
    AdapterConfig, AdapterFallbacks, AiAdapter, AiRequest, Exchange, OllamaAdapter,
};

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
        history: Vec::new(),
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

#[tokio::test]
#[ignore = "needs a local Ollama server with the default model pulled"]
async fn local_model_answers_in_the_requested_json_shape() {
    let adapter = OllamaAdapter::new(local_config(OllamaMode::Local.profile().model));
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "intent": { "type": "string", "enum": ["question", "command", "smalltalk"] },
            "language": { "type": "string", "enum": ["pt", "en"] }
        },
        "required": ["intent", "language"]
    });

    let answer = adapter
        .invoke_structured(
            request(
                "Classify this message: \"Apaga os ficheiros temporários da pasta build.\"",
                None,
            ),
            &schema,
        )
        .await
        .expect("local model responds with JSON");

    assert_eq!(answer["intent"], "command", "answer: {answer}");
    assert_eq!(answer["language"], "pt", "answer: {answer}");
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    dot / (norm(a) * norm(b))
}

#[tokio::test]
#[ignore = "needs a local Ollama server with the default embedding model pulled"]
async fn local_embeddings_place_a_question_next_to_its_answer_across_languages() {
    let adapter = OllamaAdapter::new(local_config(OllamaMode::Local.profile().model));
    let texts = [
        "Em que porta está o Bolt?",
        "Neo4j accepts Bolt connections on port 7687.",
        "A receita do bacalhau à Brás leva batata palha, ovos e azeitonas.",
    ]
    .map(str::to_string);

    let vectors = adapter
        .embed(&texts)
        .await
        .expect("embedding model responds");

    let [question, answer, unrelated] = vectors.as_slice() else {
        panic!("expected three vectors, got {}", vectors.len());
    };
    assert_eq!(question.len(), 768);
    assert!(
        cosine(question, answer) > cosine(question, unrelated),
        "the answer should be closer to the question than the recipe"
    );
}

#[tokio::test]
#[ignore = "needs a local Ollama server with the default model pulled"]
async fn local_model_uses_what_was_said_earlier_in_the_conversation() {
    let adapter = OllamaAdapter::new(local_config(OllamaMode::Local.profile().model));
    let question = "Qual é o meu número secreto? Responde só com o número.";
    let told_before = AiRequest {
        history: vec![Exchange {
            user: "O meu número secreto é 7341. Responde só: anotado.".to_string(),
            assistant: "anotado".to_string(),
        }],
        ..request(question, None)
    };

    let with_history = adapter.invoke(told_before).await.expect("model responds");
    let without = adapter
        .invoke(request(question, None))
        .await
        .expect("model responds");

    assert!(
        with_history.content.contains("7341"),
        "answer with history: {}",
        with_history.content
    );
    assert!(
        !without.content.contains("7341"),
        "the number can only come from the history: {}",
        without.content
    );
}

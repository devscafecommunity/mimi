use super::error::{AdapterError, AdapterResult};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::Mutex;

/// Adapter initialization parameters
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdapterInitParams {
    pub api_key: String,
    pub endpoint: Option<String>,
    pub timeout_ms: u64,
    pub max_retries: u32,
}

/// An earlier question of a conversation and the answer it got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exchange {
    pub user: String,
    pub assistant: String,
}

/// AI model request
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiRequest {
    pub prompt: String,
    pub model: Option<String>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub system_context: Option<String>,
    /// What was said before `prompt`, oldest first. Empty for a one-off question.
    #[serde(default)]
    pub history: Vec<Exchange>,
}

impl AiRequest {
    /// A one-off question, answered with the adapter's own model and settings.
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            model: None,
            temperature: None,
            max_tokens: None,
            system_context: None,
            history: Vec::new(),
        }
    }
}

/// AI model response
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiResponse {
    pub content: String,
    pub model: String,
    pub tokens_used: u32,
    pub cached: bool,
}

/// Adapter capabilities
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdapterCapabilities {
    pub supports_streaming: bool,
    pub supports_caching: bool,
    pub max_context_tokens: u32,
    pub supported_models: Vec<String>,
}

/// Receives an answer piece by piece while it is being generated.
pub type TextSink<'a> = dyn FnMut(&str) + Send + 'a;

/// Core AI adapter trait
#[async_trait::async_trait]
pub trait AiAdapter: Send + Sync {
    /// Initialize adapter with parameters
    async fn initialize(&self, params: AdapterInitParams) -> AdapterResult<()>;

    /// Get adapter capabilities
    async fn capabilities(&self) -> AdapterResult<AdapterCapabilities>;

    /// Invoke AI model with a request
    async fn invoke(&self, request: AiRequest) -> AdapterResult<AiResponse>;

    /// Like [`invoke`](Self::invoke), but hands the answer to `on_text` in pieces while it
    /// is being generated. A backend that cannot stream delivers it as one piece.
    async fn invoke_streaming(
        &self,
        request: AiRequest,
        on_text: &mut TextSink<'_>,
    ) -> AdapterResult<AiResponse> {
        let response = self.invoke(request).await?;
        on_text(&response.content);
        Ok(response)
    }

    /// Ask for an answer that is a JSON document following `schema` (a JSON Schema).
    async fn invoke_structured(
        &self,
        _request: AiRequest,
        _schema: &serde_json::Value,
    ) -> AdapterResult<serde_json::Value> {
        Err(AdapterError::Unsupported {
            adapter: self.adapter_name(),
            feature: "structured output",
        })
    }

    /// One embedding vector per input text, in the same order.
    async fn embed(&self, _inputs: &[String]) -> AdapterResult<Vec<Vec<f32>>> {
        Err(AdapterError::Unsupported {
            adapter: self.adapter_name(),
            feature: "embeddings",
        })
    }

    /// Health check - verify adapter is functioning
    async fn health_check(&self) -> AdapterResult<()>;

    /// Cleanup - release resources
    async fn cleanup(&self) -> AdapterResult<()>;

    /// Get adapter name/identifier
    fn adapter_name(&self) -> String;
}

/// Shared adapter instance
pub type SharedAdapter = Arc<Mutex<dyn AiAdapter>>;

#[cfg(test)]
mod tests {
    use super::*;

    /// Implements only what the trait requires.
    struct WholeAnswers;

    #[async_trait::async_trait]
    impl AiAdapter for WholeAnswers {
        async fn initialize(&self, _params: AdapterInitParams) -> AdapterResult<()> {
            Ok(())
        }

        async fn capabilities(&self) -> AdapterResult<AdapterCapabilities> {
            Err(AdapterError::Unknown("not needed".to_string()))
        }

        async fn invoke(&self, request: AiRequest) -> AdapterResult<AiResponse> {
            Ok(AiResponse {
                content: format!("answer to {}", request.prompt),
                model: "whole".to_string(),
                tokens_used: 3,
                cached: false,
            })
        }

        async fn health_check(&self) -> AdapterResult<()> {
            Ok(())
        }

        async fn cleanup(&self) -> AdapterResult<()> {
            Ok(())
        }

        fn adapter_name(&self) -> String {
            "whole".to_string()
        }
    }

    fn request() -> AiRequest {
        AiRequest::new("ping")
    }

    #[tokio::test]
    async fn an_adapter_that_cannot_stream_delivers_the_answer_as_one_piece() {
        let mut pieces = Vec::new();
        let mut on_text = |text: &str| pieces.push(text.to_string());

        let response = WholeAnswers
            .invoke_streaming(request(), &mut on_text)
            .await
            .unwrap();

        assert_eq!(pieces, ["answer to ping"]);
        assert_eq!(response.content, "answer to ping");
    }

    #[tokio::test]
    async fn optional_abilities_are_refused_by_name_when_a_backend_lacks_them() {
        let structured = WholeAnswers
            .invoke_structured(request(), &serde_json::json!({ "type": "object" }))
            .await
            .unwrap_err();
        let embedding = WholeAnswers.embed(&["text".to_string()]).await.unwrap_err();

        assert_eq!(
            structured.to_string(),
            "whole does not support structured output"
        );
        assert_eq!(embedding.to_string(), "whole does not support embeddings");
    }
}

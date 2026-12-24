use async_trait::async_trait;
use std::sync::Arc;
use tokio::sync::Mutex;

use super::ollama_client::{
    OllamaClient, OllamaClientError, OllamaMode, OllamaRequest, OllamaResponse,
    OllamaRuntimeOptions,
};
use super::{
    AdapterCapabilities, AdapterConfig, AdapterError, AdapterInitParams, AdapterResult, AiAdapter,
    AiRequest, AiResponse, TextSink,
};

pub struct OllamaAdapter {
    client: Arc<Mutex<Option<OllamaClient>>>,
    config: AdapterConfig,
    initialized: Arc<Mutex<bool>>,
}

impl OllamaAdapter {
    pub fn new(config: AdapterConfig) -> Self {
        OllamaAdapter {
            client: Arc::new(Mutex::new(None)),
            config,
            initialized: Arc::new(Mutex::new(false)),
        }
    }

    async fn get_or_create_client(&self) -> AdapterResult<OllamaClient> {
        let mut client_lock = self.client.lock().await;

        if let Some(client) = client_lock.as_ref() {
            return Ok(client.clone());
        }

        let endpoint = self
            .config
            .endpoint
            .as_ref()
            .ok_or_else(|| AdapterError::ConfigError("Endpoint not configured".to_string()))?
            .clone();

        let client = build_client(
            self.config.api_key.as_deref(),
            endpoint,
            self.config.timeout_ms,
        )?;

        *client_lock = Some(client.clone());
        Ok(client)
    }

    /// The request as Ollama wants it; the configured model unless the caller names one.
    fn ollama_request(&self, request: AiRequest) -> OllamaRequest {
        OllamaRequest {
            model: request.model.unwrap_or_else(|| self.config.model.clone()),
            prompt: request.prompt,
            temperature: request.temperature,
            max_tokens: request.max_tokens,
            system_context: request.system_context,
            history: request.history,
        }
    }
}

impl From<OllamaResponse> for AiResponse {
    fn from(response: OllamaResponse) -> Self {
        AiResponse {
            content: response.text,
            model: response.model,
            tokens_used: response.tokens_used,
            cached: false,
        }
    }
}

/// Keeps the kind of failure, so callers can tell a server that is down from a missing
/// model or a rejected key.
impl From<OllamaClientError> for AdapterError {
    fn from(err: OllamaClientError) -> Self {
        match err {
            OllamaClientError::Timeout(ms) => AdapterError::Timeout(ms),
            OllamaClientError::RateLimited(secs) => AdapterError::RateLimited(secs),
            OllamaClientError::AuthenticationFailed(msg) => AdapterError::AuthenticationFailed(msg),
            OllamaClientError::ModelNotFound { model, hint } => {
                AdapterError::ModelNotFound { model, hint }
            },
            OllamaClientError::InvalidRequest(msg) => AdapterError::InvalidRequest(msg),
            unreachable @ (OllamaClientError::Unreachable { .. }
            | OllamaClientError::RequestFailed(_)) => {
                AdapterError::NetworkError(unreachable.to_string())
            },
            answer @ (OllamaClientError::ApiError(_) | OllamaClientError::ParseError(_)) => {
                AdapterError::ApiError(answer.to_string())
            },
        }
    }
}

/// A non-empty API key selects cloud authentication; tuning follows where the endpoint runs.
fn build_client(
    api_key: Option<&str>,
    endpoint: String,
    timeout_ms: u64,
) -> AdapterResult<OllamaClient> {
    let mode = OllamaMode::for_endpoint(&endpoint);
    let options = OllamaRuntimeOptions::from_env(mode);
    let embedding_model = mode.embedding_model(|key| std::env::var(key).ok());

    let client = match api_key.filter(|key| !key.is_empty()) {
        Some(key) => OllamaClient::new_cloud(key.to_string(), endpoint, timeout_ms),
        None => OllamaClient::new_local(endpoint, timeout_ms),
    };

    client
        .map(|client| {
            client
                .with_options(options)
                .with_embedding_model(embedding_model)
        })
        .map_err(|e| AdapterError::InitializationError(e.to_string()))
}

#[async_trait]
impl AiAdapter for OllamaAdapter {
    async fn initialize(&self, params: AdapterInitParams) -> AdapterResult<()> {
        let endpoint = params
            .endpoint
            .clone()
            .or_else(|| self.config.endpoint.clone())
            .ok_or_else(|| AdapterError::ConfigError("Endpoint must be configured".to_string()))?;

        let client = build_client(Some(&params.api_key), endpoint, params.timeout_ms)?;

        client
            .health_check()
            .await
            .map_err(|e| AdapterError::InitializationError(e.to_string()))?;

        let mut client_lock = self.client.lock().await;
        *client_lock = Some(client);

        let mut initialized = self.initialized.lock().await;
        *initialized = true;

        Ok(())
    }

    async fn invoke(&self, request: AiRequest) -> AdapterResult<AiResponse> {
        let client = self.get_or_create_client().await?;
        let response = client.invoke(self.ollama_request(request)).await?;
        Ok(response.into())
    }

    async fn invoke_streaming(
        &self,
        request: AiRequest,
        on_text: &mut TextSink<'_>,
    ) -> AdapterResult<AiResponse> {
        let client = self.get_or_create_client().await?;
        let response = client
            .invoke_streaming(self.ollama_request(request), on_text)
            .await?;
        Ok(response.into())
    }

    async fn invoke_structured(
        &self,
        request: AiRequest,
        schema: &serde_json::Value,
    ) -> AdapterResult<serde_json::Value> {
        let client = self.get_or_create_client().await?;
        Ok(client
            .invoke_structured(self.ollama_request(request), schema)
            .await?)
    }

    async fn embed(&self, inputs: &[String]) -> AdapterResult<Vec<Vec<f32>>> {
        let client = self.get_or_create_client().await?;
        Ok(client.embed(inputs).await?)
    }

    async fn capabilities(&self) -> AdapterResult<AdapterCapabilities> {
        Ok(AdapterCapabilities {
            supported_models: vec![
                "llama2".to_string(),
                "codellama".to_string(),
                "mistral".to_string(),
                "neural-chat".to_string(),
            ],
            supports_streaming: true,
            supports_caching: false,
            max_context_tokens: 4096,
        })
    }

    async fn health_check(&self) -> AdapterResult<()> {
        let client = self.get_or_create_client().await?;
        Ok(client.health_check().await?)
    }

    async fn cleanup(&self) -> AdapterResult<()> {
        let mut client_lock = self.client.lock().await;
        *client_lock = None;

        let mut initialized = self.initialized.lock().await;
        *initialized = false;

        Ok(())
    }

    fn adapter_name(&self) -> String {
        "ollama".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_config_local() -> AdapterConfig {
        AdapterConfig {
            adapter_type: "ollama".to_string(),
            api_key: None,
            model: "llama2".to_string(),
            timeout_ms: 5000,
            endpoint: Some("http://localhost:11434".to_string()),
            max_retries: 3,
        }
    }

    fn create_test_config_cloud() -> AdapterConfig {
        AdapterConfig {
            adapter_type: "ollama".to_string(),
            api_key: Some("test-api-key".to_string()),
            model: "llama2".to_string(),
            timeout_ms: 5000,
            endpoint: Some("https://ollama.com".to_string()),
            max_retries: 3,
        }
    }

    #[test]
    fn test_ollama_adapter_creation_local() {
        let config = create_test_config_local();
        let adapter = OllamaAdapter::new(config);
        assert_eq!(adapter.config.adapter_type, "ollama");
        assert_eq!(adapter.config.model, "llama2");
    }

    #[test]
    fn test_ollama_adapter_creation_cloud() {
        let config = create_test_config_cloud();
        let adapter = OllamaAdapter::new(config);
        assert_eq!(adapter.config.adapter_type, "ollama");
        assert_eq!(adapter.config.api_key, Some("test-api-key".to_string()));
    }

    #[tokio::test]
    async fn test_capabilities() {
        let config = create_test_config_local();
        let adapter = OllamaAdapter::new(config);
        let caps = adapter.capabilities().await.unwrap();

        assert!(caps.supported_models.contains(&"llama2".to_string()));
        assert!(caps.supported_models.contains(&"codellama".to_string()));
        assert!(caps.supports_streaming);
        assert!(!caps.supports_caching);
        assert_eq!(caps.max_context_tokens, 4096);
    }

    #[tokio::test]
    async fn test_adapter_name() {
        let config = create_test_config_local();
        let adapter = OllamaAdapter::new(config);
        assert_eq!(adapter.adapter_name(), "ollama");
    }

    #[test]
    fn test_client_errors_keep_their_kind() {
        let timeout: AdapterError = OllamaClientError::Timeout(300_000).into();
        assert!(matches!(timeout, AdapterError::Timeout(300_000)));

        let limited: AdapterError = OllamaClientError::RateLimited(30).into();
        assert!(matches!(limited, AdapterError::RateLimited(30)));

        let rejected: AdapterError =
            OllamaClientError::AuthenticationFailed("bad key".to_string()).into();
        assert!(matches!(rejected, AdapterError::AuthenticationFailed(msg) if msg == "bad key"));

        let missing: AdapterError = OllamaClientError::ModelNotFound {
            model: "m".to_string(),
            hint: "run `ollama pull m`".to_string(),
        }
        .into();
        assert!(matches!(missing, AdapterError::ModelNotFound { model, .. } if model == "m"));

        let unreachable: AdapterError = OllamaClientError::Unreachable {
            endpoint: "http://localhost:11434".to_string(),
            cause: "Connection refused".to_string(),
            hint: "start it",
        }
        .into();
        assert!(unreachable.is_retryable());
        assert!(unreachable.to_string().contains("http://localhost:11434"));

        let garbled: AdapterError = OllamaClientError::ParseError("no content".to_string()).into();
        assert!(matches!(garbled, AdapterError::ApiError(_)));
        assert!(!garbled.is_retryable());
    }
}

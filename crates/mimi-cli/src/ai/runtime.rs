use super::{
    adapter::AiRequest,
    config::{AdapterConfig, AdapterFallbacks},
    error::AdapterError,
    AdapterFactory, AdapterResult,
};
use crate::config::defaults::Config;

pub fn adapter_to_cli(err: AdapterError) -> crate::cli::error::CliError {
    match err {
        AdapterError::ConfigError(msg) | AdapterError::InitializationError(msg) => {
            crate::cli::error::CliError::ConfigError(msg)
        },
        AdapterError::AdapterNotFound(msg) => crate::cli::error::CliError::NotFound(msg),
        AdapterError::Timeout(ms) => {
            crate::cli::error::CliError::NetworkError(format!("adapter timeout after {}ms", ms))
        },
        AdapterError::RateLimited(secs) => crate::cli::error::CliError::NetworkError(format!(
            "rate limited, retry after {}s",
            secs
        )),
        AdapterError::NetworkError(msg) | AdapterError::ApiError(msg) => {
            crate::cli::error::CliError::NetworkError(msg)
        },
        other => crate::cli::error::CliError::ExecutionError(other.to_string()),
    }
}

/// Merge TOML defaults with `OLLAMA_*` / `MIMI_*` environment variables (environment wins).
pub fn resolve_adapter_config(file: &Config) -> AdapterResult<AdapterConfig> {
    AdapterConfig::resolve(&AdapterFallbacks {
        adapter_type: file.adapter.default.clone(),
        ollama_endpoint: file.adapter.ollama.url.clone(),
        gemini_model: file.adapter.gemini.model.clone(),
    })
}

pub async fn invoke_prompt(
    config: &AdapterConfig,
    prompt: &str,
) -> AdapterResult<super::AiResponse> {
    invoke_prompt_with_context(config, prompt, None).await
}

pub async fn invoke_prompt_with_context(
    config: &AdapterConfig,
    prompt: &str,
    system_context: Option<String>,
) -> AdapterResult<super::AiResponse> {
    let adapter = AdapterFactory::create(config).await?;
    let guard = adapter.lock().await;
    guard
        .invoke(AiRequest {
            prompt: prompt.to_string(),
            model: None,
            temperature: None,
            max_tokens: None,
            system_context,
        })
        .await
}

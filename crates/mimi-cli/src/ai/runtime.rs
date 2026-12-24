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
        AdapterError::AuthenticationFailed(msg) => crate::cli::error::CliError::AuthError(msg),
        AdapterError::AdapterNotFound(msg) => crate::cli::error::CliError::NotFound(msg),
        missing @ AdapterError::ModelNotFound { .. } => {
            crate::cli::error::CliError::NotFound(missing.to_string())
        },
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
    AdapterConfig::resolve(&adapter_fallbacks(file))
}

/// The primary adapter of [`resolve_adapter_config`] followed by its stand-ins.
pub fn resolve_adapter_chain(file: &Config) -> AdapterResult<Vec<AdapterConfig>> {
    AdapterConfig::resolve_chain(&adapter_fallbacks(file))
}

fn adapter_fallbacks(file: &Config) -> AdapterFallbacks {
    AdapterFallbacks {
        adapter_type: file.adapter.default.clone(),
        ollama_endpoint: file.adapter.ollama.url.clone(),
        gemini_model: file.adapter.gemini.model.clone(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::error::{
        EXIT_AUTH_ERROR, EXIT_CONFIG_ERROR, EXIT_GENERAL_ERROR, EXIT_NETWORK_ERROR, EXIT_NOT_FOUND,
    };

    #[test]
    fn test_each_kind_of_adapter_failure_has_its_exit_code() {
        let cases = [
            (AdapterError::ConfigError("c".into()), EXIT_CONFIG_ERROR),
            (
                AdapterError::AuthenticationFailed("a".into()),
                EXIT_AUTH_ERROR,
            ),
            (AdapterError::NetworkError("n".into()), EXIT_NETWORK_ERROR),
            (AdapterError::Timeout(1), EXIT_NETWORK_ERROR),
            (AdapterError::RateLimited(1), EXIT_NETWORK_ERROR),
            (
                AdapterError::ModelNotFound {
                    model: "m".into(),
                    hint: "run `ollama pull m`".into(),
                },
                EXIT_NOT_FOUND,
            ),
            (
                AdapterError::AllAdaptersFailed("x".into()),
                EXIT_GENERAL_ERROR,
            ),
        ];

        for (error, exit_code) in cases {
            let shown = error.to_string();
            assert_eq!(
                adapter_to_cli(error).exit_code(),
                exit_code,
                "error: {shown}"
            );
        }
    }

    #[test]
    fn test_a_missing_model_tells_the_user_how_to_get_it() {
        let cli = adapter_to_cli(AdapterError::ModelNotFound {
            model: "qwen3.5:4b-q4_K_M".into(),
            hint: "run `ollama pull qwen3.5:4b-q4_K_M`".into(),
        });

        assert!(cli.user_message().contains("ollama pull qwen3.5:4b-q4_K_M"));
    }
}

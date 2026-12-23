use super::error::{AdapterError, AdapterResult};
use super::ollama_client::OllamaMode;
use serde::{Deserialize, Serialize};

const ENDPOINT_VARS: &[&str] = &["MIMI_ADAPTER_ENDPOINT", "OLLAMA_ENDPOINT"];
const REMOTE_TIMEOUT_MS: u64 = 60_000;
const DEFAULT_MAX_RETRIES: u32 = 3;

/// Adapter configuration
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdapterConfig {
    pub adapter_type: String, // "gemini", "ollama", etc.
    pub api_key: Option<String>,
    pub endpoint: Option<String>,
    pub timeout_ms: u64,
    pub max_retries: u32,
    pub model: String,
}

/// Values used for settings the environment leaves unset (typically the TOML config).
#[derive(Clone, Debug)]
pub struct AdapterFallbacks {
    pub adapter_type: String,
    /// `None` picks the endpoint from the credentials: local unless an API key is set.
    pub ollama_endpoint: Option<String>,
    pub gemini_model: String,
}

impl Default for AdapterFallbacks {
    fn default() -> Self {
        Self {
            adapter_type: "ollama".to_string(),
            ollama_endpoint: None,
            gemini_model: "gemini-pro".to_string(),
        }
    }
}

/// The settings whose source and default depend on the backend.
struct BackendSettings {
    api_key: Option<String>,
    endpoint: Option<String>,
    model: String,
    timeout_ms: u64,
}

impl AdapterConfig {
    /// Validate configuration
    pub fn validate(&self) -> AdapterResult<()> {
        if self.adapter_type.is_empty() {
            return Err(AdapterError::ConfigError(
                "adapter_type cannot be empty".to_string(),
            ));
        }

        if self.model.is_empty() {
            return Err(AdapterError::ConfigError(
                "model cannot be empty".to_string(),
            ));
        }

        if self.timeout_ms == 0 {
            return Err(AdapterError::ConfigError(
                "timeout_ms must be > 0".to_string(),
            ));
        }

        match self.adapter_type.as_str() {
            "gemini" => {
                if self.api_key.is_none() {
                    return Err(AdapterError::ConfigError(
                        "gemini adapter requires api_key".to_string(),
                    ));
                }
            },
            "ollama" => {
                let Some(endpoint) = self.endpoint.as_deref() else {
                    return Err(AdapterError::ConfigError(
                        "ollama adapter requires endpoint".to_string(),
                    ));
                };
                if OllamaMode::for_endpoint(endpoint) == OllamaMode::Cloud && self.api_key.is_none()
                {
                    return Err(AdapterError::ConfigError(
                        "ollama cloud requires OLLAMA_API_KEY (or MIMI_API_KEY)".to_string(),
                    ));
                }
            },
            _ => {},
        }

        Ok(())
    }

    /// Load from environment variables
    pub fn from_env() -> AdapterResult<Self> {
        Self::resolve(&AdapterFallbacks::default())
    }

    /// Environment variables win; `fallbacks` fill in what they leave unset.
    pub fn resolve(fallbacks: &AdapterFallbacks) -> AdapterResult<Self> {
        Self::resolve_with(fallbacks, |key| std::env::var(key).ok())
    }

    /// [`Self::resolve`] against an arbitrary variable source.
    pub fn resolve_with(
        fallbacks: &AdapterFallbacks,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> AdapterResult<Self> {
        // A blank value (`OLLAMA_API_KEY=` in a `.env` file) counts as unset.
        let first = |keys: &[&str]| {
            keys.iter()
                .find_map(|key| lookup(key).filter(|value| !value.trim().is_empty()))
        };

        let adapter_type =
            first(&["MIMI_ADAPTER_TYPE"]).unwrap_or_else(|| fallbacks.adapter_type.clone());

        let backend = match adapter_type.as_str() {
            "ollama" => ollama_settings(&first, fallbacks),
            _ => remote_settings(&first, fallbacks),
        };

        let config = AdapterConfig {
            adapter_type,
            api_key: backend.api_key,
            endpoint: backend.endpoint,
            timeout_ms: first(&["MIMI_ADAPTER_TIMEOUT"])
                .and_then(|raw| raw.parse().ok())
                .unwrap_or(backend.timeout_ms),
            max_retries: first(&["MIMI_ADAPTER_MAX_RETRIES"])
                .and_then(|raw| raw.parse().ok())
                .unwrap_or(DEFAULT_MAX_RETRIES),
            model: backend.model,
        };

        config.validate()?;
        Ok(config)
    }
}

/// Ollama runs locally unless told otherwise; model and timeout follow the endpoint.
fn ollama_settings(
    first: &impl Fn(&[&str]) -> Option<String>,
    fallbacks: &AdapterFallbacks,
) -> BackendSettings {
    let api_key = first(&["OLLAMA_API_KEY", "MIMI_API_KEY"]);

    let endpoint = first(ENDPOINT_VARS)
        .or_else(|| fallbacks.ollama_endpoint.clone())
        .unwrap_or_else(|| {
            OllamaMode::for_credentials(api_key.is_some())
                .profile()
                .endpoint
                .to_string()
        });
    let profile = OllamaMode::for_endpoint(&endpoint).profile();

    BackendSettings {
        api_key,
        model: first(&["OLLAMA_MODEL", "MIMI_MODEL"]).unwrap_or_else(|| profile.model.to_string()),
        timeout_ms: profile.timeout_ms,
        endpoint: Some(endpoint),
    }
}

fn remote_settings(
    first: &impl Fn(&[&str]) -> Option<String>,
    fallbacks: &AdapterFallbacks,
) -> BackendSettings {
    BackendSettings {
        api_key: first(&["MIMI_API_KEY", "GEMINI_API_KEY"]),
        endpoint: first(ENDPOINT_VARS),
        model: first(&["MIMI_MODEL"]).unwrap_or_else(|| fallbacks.gemini_model.clone()),
        timeout_ms: REMOTE_TIMEOUT_MS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(
        vars: &[(&str, &str)],
        fallbacks: &AdapterFallbacks,
    ) -> AdapterResult<AdapterConfig> {
        AdapterConfig::resolve_with(fallbacks, |key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn test_empty_environment_resolves_to_the_local_gpu() {
        let config = resolve(&[], &AdapterFallbacks::default()).unwrap();
        let local = OllamaMode::Local.profile();

        assert_eq!(config.adapter_type, "ollama");
        assert_eq!(config.endpoint.as_deref(), Some(local.endpoint));
        assert_eq!(config.model, local.model);
        assert_eq!(config.timeout_ms, local.timeout_ms);
        assert_eq!(config.api_key, None);
    }

    #[test]
    fn test_api_key_alone_resolves_to_ollama_cloud() {
        let config = resolve(&[("OLLAMA_API_KEY", "key")], &AdapterFallbacks::default()).unwrap();
        let cloud = OllamaMode::Cloud.profile();

        assert_eq!(config.endpoint.as_deref(), Some(cloud.endpoint));
        assert_eq!(config.model, cloud.model);
        assert_eq!(config.timeout_ms, cloud.timeout_ms);
        assert_eq!(config.api_key.as_deref(), Some("key"));
    }

    #[test]
    fn test_blank_api_key_counts_as_unset() {
        let config = resolve(&[("OLLAMA_API_KEY", " ")], &AdapterFallbacks::default()).unwrap();

        assert_eq!(config.api_key, None);
        assert_eq!(
            config.endpoint.as_deref(),
            Some(OllamaMode::Local.profile().endpoint)
        );
    }

    #[test]
    fn test_explicit_local_endpoint_keeps_local_defaults_despite_api_key() {
        let vars = [
            ("OLLAMA_API_KEY", "key"),
            ("OLLAMA_ENDPOINT", "http://192.168.1.100:11434"),
        ];
        let config = resolve(&vars, &AdapterFallbacks::default()).unwrap();

        assert_eq!(
            config.endpoint.as_deref(),
            Some("http://192.168.1.100:11434")
        );
        assert_eq!(config.model, OllamaMode::Local.profile().model);
    }

    #[test]
    fn test_environment_overrides_model_timeout_and_retries() {
        let vars = [
            ("OLLAMA_MODEL", "gemma4:e2b-it-q4_K_M"),
            ("MIMI_ADAPTER_TIMEOUT", "1500"),
            ("MIMI_ADAPTER_MAX_RETRIES", "7"),
        ];
        let config = resolve(&vars, &AdapterFallbacks::default()).unwrap();

        assert_eq!(config.model, "gemma4:e2b-it-q4_K_M");
        assert_eq!(config.timeout_ms, 1500);
        assert_eq!(config.max_retries, 7);
    }

    #[test]
    fn test_fallback_endpoint_applies_only_when_environment_is_silent() {
        let fallbacks = AdapterFallbacks {
            ollama_endpoint: Some("http://gpu-box:11434".to_string()),
            ..AdapterFallbacks::default()
        };

        let from_file = resolve(&[], &fallbacks).unwrap();
        assert_eq!(from_file.endpoint.as_deref(), Some("http://gpu-box:11434"));

        let from_env = resolve(&[("OLLAMA_ENDPOINT", "http://localhost:11434")], &fallbacks);
        assert_eq!(
            from_env.unwrap().endpoint.as_deref(),
            Some("http://localhost:11434")
        );
    }

    #[test]
    fn test_cloud_endpoint_without_api_key_is_rejected() {
        let result = resolve(
            &[("OLLAMA_ENDPOINT", "https://ollama.com")],
            &AdapterFallbacks::default(),
        );

        match result {
            Err(AdapterError::ConfigError(msg)) => assert!(msg.contains("OLLAMA_API_KEY")),
            other => panic!("expected ConfigError, got {other:?}"),
        }
    }

    #[test]
    fn test_gemini_uses_its_own_key_and_model() {
        let vars = [
            ("MIMI_ADAPTER_TYPE", "gemini"),
            ("GEMINI_API_KEY", "g-key"),
            ("OLLAMA_MODEL", "qwen3.5:4b-q4_K_M"),
        ];
        let config = resolve(&vars, &AdapterFallbacks::default()).unwrap();

        assert_eq!(config.adapter_type, "gemini");
        assert_eq!(config.api_key.as_deref(), Some("g-key"));
        assert_eq!(config.model, "gemini-pro");
        assert_eq!(config.endpoint, None);
        assert_eq!(config.timeout_ms, REMOTE_TIMEOUT_MS);
    }

    #[test]
    fn test_fallback_adapter_type_is_used_without_environment_override() {
        let fallbacks = AdapterFallbacks {
            adapter_type: "gemini".to_string(),
            gemini_model: "gemini-2.0-flash".to_string(),
            ..AdapterFallbacks::default()
        };
        let config = resolve(&[("GEMINI_API_KEY", "g-key")], &fallbacks).unwrap();

        assert_eq!(config.adapter_type, "gemini");
        assert_eq!(config.model, "gemini-2.0-flash");
    }
}

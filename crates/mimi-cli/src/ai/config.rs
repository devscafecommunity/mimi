use super::error::{AdapterError, AdapterResult};
use super::ollama_client::{OllamaMode, OllamaRuntimeOptions};
use serde::{Deserialize, Serialize};

const ENDPOINT_VARS: &[&str] = &["MIMI_ADAPTER_ENDPOINT", "OLLAMA_ENDPOINT"];
const REMOTE_TIMEOUT_MS: u64 = 60_000;
const DEFAULT_MAX_RETRIES: u32 = 3;

/// Set to one of [`FALLBACK_OFF`] to keep every prompt on the primary adapter.
const FALLBACK_VAR: &str = "MIMI_ADAPTER_FALLBACK";
const FALLBACK_OFF: &[&str] = &["off", "none", "false", "0"];

/// Looks up the first of several variables that is set.
type FirstSet<'a> = dyn Fn(&[&str]) -> Option<String> + 'a;

/// Context assumed for a backend that does not say how much it reads.
const DEFAULT_CONTEXT_TOKENS: u32 = 8192;

/// The backends MiMi can talk to. Two adapters of the same kind are not a fallback
/// for each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackendKind {
    OllamaLocal,
    OllamaCloud,
    Gemini,
}

/// Builds a stand-in adapter, or `None` when it lacks what it needs.
type Alternate = fn(&FirstSet, &AdapterFallbacks) -> Option<AdapterConfig>;

/// Stand-ins tried in this order after the primary adapter. Each is built from its own
/// credentials and defaults, never from the primary's, and is left out when it lacks
/// what it needs.
const ALTERNATES: &[(BackendKind, Alternate)] = &[
    (BackendKind::OllamaLocal, local_ollama_alternate),
    (BackendKind::OllamaCloud, ollama_cloud_alternate),
    (BackendKind::Gemini, gemini_alternate),
];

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
    /// `None` is the local server.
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

    /// The primary adapter followed by the other backends that can stand in for it.
    pub fn resolve_chain(fallbacks: &AdapterFallbacks) -> AdapterResult<Vec<Self>> {
        Self::resolve_chain_with(fallbacks, |key| std::env::var(key).ok())
    }

    /// [`Self::resolve_chain`] against an arbitrary variable source.
    pub fn resolve_chain_with(
        fallbacks: &AdapterFallbacks,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> AdapterResult<Vec<Self>> {
        let primary = Self::resolve_with(fallbacks, &lookup)?;
        let first = first_set(&lookup);

        let fallback_is_off = first(&[FALLBACK_VAR]).is_some_and(|value| {
            FALLBACK_OFF.contains(&value.trim().to_ascii_lowercase().as_str())
        });
        if fallback_is_off {
            return Ok(vec![primary]);
        }

        let primary_kind = primary.backend_kind();
        let alternates: Vec<Self> = ALTERNATES
            .iter()
            .filter(|(kind, _)| Some(*kind) != primary_kind)
            .filter_map(|(_, build)| build(&first, fallbacks))
            .collect();

        Ok(std::iter::once(primary).chain(alternates).collect())
    }

    fn backend_kind(&self) -> Option<BackendKind> {
        match self.adapter_type.as_str() {
            "gemini" => Some(BackendKind::Gemini),
            "ollama" => Some(
                match OllamaMode::for_endpoint(self.endpoint.as_deref().unwrap_or_default()) {
                    OllamaMode::Local => BackendKind::OllamaLocal,
                    OllamaMode::Cloud => BackendKind::OllamaCloud,
                },
            ),
            _ => None,
        }
    }

    /// Tokens the model reads at once, as far as MiMi knows: the context it asks an
    /// Ollama server for (`OLLAMA_NUM_CTX`), and a cautious figure for a backend that
    /// sizes the context itself.
    pub fn context_window(&self) -> u32 {
        self.context_window_with(|key| std::env::var(key).ok())
    }

    /// [`Self::context_window`] against an arbitrary variable source.
    pub fn context_window_with(&self, lookup: impl Fn(&str) -> Option<String>) -> u32 {
        let ollama = (self.adapter_type == "ollama")
            .then(|| OllamaMode::for_endpoint(self.endpoint.as_deref().unwrap_or_default()));

        ollama
            .and_then(|mode| OllamaRuntimeOptions::from_lookup(mode, lookup).num_ctx)
            .unwrap_or(DEFAULT_CONTEXT_TOKENS)
    }

    /// The model this adapter embeds texts with, when it has one: a local Ollama server
    /// by default, any Ollama server when `OLLAMA_EMBED_MODEL` names a model.
    pub fn embedding_model_with(&self, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
        (self.adapter_type == "ollama")
            .then(|| OllamaMode::for_endpoint(self.endpoint.as_deref().unwrap_or_default()))
            .and_then(|mode| mode.embedding_model(lookup))
    }

    /// The model and where it runs, for a status display.
    pub fn described(&self) -> String {
        format!("{} at {}", self.model, self.label())
    }

    /// How error messages name this adapter: the endpoint tells two Ollama servers apart.
    pub fn label(&self) -> String {
        match (self.adapter_type.as_str(), self.endpoint.as_deref()) {
            ("ollama", Some(endpoint)) => format!("ollama ({endpoint})"),
            (adapter, _) => adapter.to_string(),
        }
    }

    /// [`Self::resolve`] against an arbitrary variable source.
    pub fn resolve_with(
        fallbacks: &AdapterFallbacks,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> AdapterResult<Self> {
        let first = first_set(&lookup);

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

/// The first of `keys` with a value. A blank one (`OLLAMA_API_KEY=` in a `.env` file)
/// counts as unset.
fn first_set<'a>(
    lookup: &'a impl Fn(&str) -> Option<String>,
) -> impl Fn(&[&str]) -> Option<String> + 'a {
    move |keys| {
        keys.iter()
            .find_map(|key| lookup(key).filter(|value| !value.trim().is_empty()))
    }
}

/// A local server needs no credentials, so it can always be tried.
fn local_ollama_alternate(_: &FirstSet, _: &AdapterFallbacks) -> Option<AdapterConfig> {
    Some(ollama_alternate(OllamaMode::Local, None))
}

fn ollama_cloud_alternate(first: &FirstSet, _: &AdapterFallbacks) -> Option<AdapterConfig> {
    first(&["OLLAMA_API_KEY"]).map(|key| ollama_alternate(OllamaMode::Cloud, Some(key)))
}

fn gemini_alternate(first: &FirstSet, fallbacks: &AdapterFallbacks) -> Option<AdapterConfig> {
    first(&["GEMINI_API_KEY"]).map(|key| AdapterConfig {
        adapter_type: "gemini".to_string(),
        api_key: Some(key),
        endpoint: None,
        timeout_ms: REMOTE_TIMEOUT_MS,
        max_retries: DEFAULT_MAX_RETRIES,
        model: fallbacks.gemini_model.clone(),
    })
}

fn ollama_alternate(mode: OllamaMode, api_key: Option<String>) -> AdapterConfig {
    let profile = mode.profile();
    AdapterConfig {
        adapter_type: "ollama".to_string(),
        api_key,
        endpoint: Some(profile.endpoint.to_string()),
        timeout_ms: profile.timeout_ms,
        max_retries: DEFAULT_MAX_RETRIES,
        model: profile.model.to_string(),
    }
}

/// Ollama runs locally unless an endpoint says otherwise: an API key alone does not
/// move the primary adapter to the cloud. Model and timeout follow the endpoint, and
/// the key is kept only for Ollama Cloud, whose key it is.
fn ollama_settings(
    first: &impl Fn(&[&str]) -> Option<String>,
    fallbacks: &AdapterFallbacks,
) -> BackendSettings {
    let endpoint = first(ENDPOINT_VARS)
        .or_else(|| fallbacks.ollama_endpoint.clone())
        .unwrap_or_else(|| OllamaMode::Local.profile().endpoint.to_string());
    let mode = OllamaMode::for_endpoint(&endpoint);
    let profile = mode.profile();

    BackendSettings {
        api_key: first(&["OLLAMA_API_KEY", "MIMI_API_KEY"]).filter(|_| mode == OllamaMode::Cloud),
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
    fn test_an_api_key_alone_leaves_the_local_model_first() {
        let config = resolve(&[("OLLAMA_API_KEY", "key")], &AdapterFallbacks::default()).unwrap();
        let local = OllamaMode::Local.profile();

        assert_eq!(config.endpoint.as_deref(), Some(local.endpoint));
        assert_eq!(config.model, local.model);
        assert_eq!(config.timeout_ms, local.timeout_ms);
        assert_eq!(
            config.api_key, None,
            "the local server is not given the cloud's key"
        );
    }

    #[test]
    fn test_the_cloud_is_first_only_when_the_endpoint_says_so() {
        let cloud = OllamaMode::Cloud.profile();
        let from_environment = resolve(
            &[
                ("OLLAMA_API_KEY", "key"),
                ("OLLAMA_ENDPOINT", cloud.endpoint),
            ],
            &AdapterFallbacks::default(),
        )
        .unwrap();
        let from_file = resolve(
            &[("OLLAMA_API_KEY", "key")],
            &AdapterFallbacks {
                ollama_endpoint: Some(cloud.endpoint.to_string()),
                ..AdapterFallbacks::default()
            },
        )
        .unwrap();

        for config in [from_environment, from_file] {
            assert_eq!(config.endpoint.as_deref(), Some(cloud.endpoint));
            assert_eq!(config.model, cloud.model);
            assert_eq!(config.timeout_ms, cloud.timeout_ms);
            assert_eq!(config.api_key.as_deref(), Some("key"));
        }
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
        assert_eq!(
            config.api_key, None,
            "a self-hosted server is not given the cloud's key"
        );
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

    type Vars<'a> = &'a [(&'a str, &'a str)];

    fn chain(vars: Vars) -> Vec<AdapterConfig> {
        AdapterConfig::resolve_chain_with(&AdapterFallbacks::default(), |key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
        })
        .unwrap()
    }

    fn kinds(chain: &[AdapterConfig]) -> Vec<BackendKind> {
        chain
            .iter()
            .map(|config| config.backend_kind().unwrap())
            .collect()
    }

    #[test]
    fn test_chain_without_credentials_is_the_local_model_alone() {
        assert_eq!(kinds(&chain(&[])), [BackendKind::OllamaLocal]);
    }

    #[test]
    fn test_chain_adds_each_backend_that_has_its_own_credentials() {
        let cases: [(Vars, &[BackendKind]); 5] = [
            (
                &[("OLLAMA_API_KEY", "k")],
                &[BackendKind::OllamaLocal, BackendKind::OllamaCloud],
            ),
            (
                &[("GEMINI_API_KEY", "g")],
                &[BackendKind::OllamaLocal, BackendKind::Gemini],
            ),
            (
                &[("OLLAMA_API_KEY", "k"), ("GEMINI_API_KEY", "g")],
                &[
                    BackendKind::OllamaLocal,
                    BackendKind::OllamaCloud,
                    BackendKind::Gemini,
                ],
            ),
            (
                &[
                    ("OLLAMA_ENDPOINT", "https://ollama.com"),
                    ("OLLAMA_API_KEY", "k"),
                    ("GEMINI_API_KEY", "g"),
                ],
                &[
                    BackendKind::OllamaCloud,
                    BackendKind::OllamaLocal,
                    BackendKind::Gemini,
                ],
            ),
            (
                &[("MIMI_ADAPTER_TYPE", "gemini"), ("GEMINI_API_KEY", "g")],
                &[BackendKind::Gemini, BackendKind::OllamaLocal],
            ),
        ];

        for (vars, expected) in cases {
            assert_eq!(kinds(&chain(vars)), expected, "variables: {vars:?}");
        }
    }

    #[test]
    fn test_chain_stand_ins_use_their_own_settings_not_the_primary_ones() {
        let chain = chain(&[
            ("OLLAMA_ENDPOINT", "http://gpu-box:11434"),
            ("OLLAMA_MODEL", "custom-local-model"),
            ("MIMI_ADAPTER_TIMEOUT", "1234"),
            ("OLLAMA_API_KEY", "ollama-key"),
            ("GEMINI_API_KEY", "gemini-key"),
        ]);
        let [primary, cloud, gemini] = chain.as_slice() else {
            panic!("expected three adapters, got {chain:?}");
        };
        let cloud_profile = OllamaMode::Cloud.profile();

        assert_eq!(primary.model, "custom-local-model");
        assert_eq!(primary.endpoint.as_deref(), Some("http://gpu-box:11434"));

        assert_eq!(cloud.endpoint.as_deref(), Some(cloud_profile.endpoint));
        assert_eq!(cloud.model, cloud_profile.model);
        assert_eq!(cloud.timeout_ms, cloud_profile.timeout_ms);
        assert_eq!(cloud.api_key.as_deref(), Some("ollama-key"));

        assert_eq!(gemini.api_key.as_deref(), Some("gemini-key"));
        assert_eq!(gemini.model, AdapterFallbacks::default().gemini_model);
        assert_eq!(gemini.endpoint, None);
    }

    #[test]
    fn test_chain_members_are_all_valid_configurations() {
        let chain = chain(&[("OLLAMA_API_KEY", "k"), ("GEMINI_API_KEY", "g")]);

        for config in &chain {
            config.validate().unwrap();
        }
    }

    #[test]
    fn test_chain_ignores_blank_credentials() {
        let chain = chain(&[
            ("OLLAMA_ENDPOINT", "http://localhost:11434"),
            ("OLLAMA_API_KEY", "  "),
            ("GEMINI_API_KEY", ""),
        ]);

        assert_eq!(kinds(&chain), [BackendKind::OllamaLocal]);
    }

    #[test]
    fn test_fallback_can_be_switched_off() {
        for off in ["off", "OFF", "none", "false", "0"] {
            let chain = chain(&[
                ("OLLAMA_API_KEY", "k"),
                ("GEMINI_API_KEY", "g"),
                ("MIMI_ADAPTER_FALLBACK", off),
            ]);
            assert_eq!(kinds(&chain), [BackendKind::OllamaLocal], "value: {off}");
        }

        let on = chain(&[("GEMINI_API_KEY", "g"), ("MIMI_ADAPTER_FALLBACK", "auto")]);
        assert_eq!(kinds(&on), [BackendKind::OllamaLocal, BackendKind::Gemini]);
    }

    #[test]
    fn test_labels_tell_two_ollama_servers_apart() {
        let chain = chain(&[("OLLAMA_API_KEY", "k"), ("GEMINI_API_KEY", "g")]);
        let labels: Vec<String> = chain.iter().map(AdapterConfig::label).collect();

        assert_eq!(
            labels,
            [
                "ollama (http://localhost:11434)",
                "ollama (https://ollama.com)",
                "gemini"
            ]
        );
    }

    #[test]
    fn test_context_window_is_what_ollama_is_asked_for_and_a_default_elsewhere() {
        let cases: [(Vars, u32); 5] = [
            (&[], 8192),
            (&[("OLLAMA_NUM_CTX", "4096")], 4096),
            (
                &[
                    ("OLLAMA_ENDPOINT", "https://ollama.com"),
                    ("OLLAMA_API_KEY", "k"),
                ],
                DEFAULT_CONTEXT_TOKENS,
            ),
            (
                &[
                    ("OLLAMA_ENDPOINT", "https://ollama.com"),
                    ("OLLAMA_API_KEY", "k"),
                    ("OLLAMA_NUM_CTX", "16384"),
                ],
                16384,
            ),
            (
                &[
                    ("MIMI_ADAPTER_TYPE", "gemini"),
                    ("GEMINI_API_KEY", "g"),
                    ("OLLAMA_NUM_CTX", "4096"),
                ],
                DEFAULT_CONTEXT_TOKENS,
            ),
        ];

        for (vars, expected) in cases {
            let primary = chain(vars).remove(0);
            let window = primary.context_window_with(|key| {
                vars.iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| value.to_string())
            });

            assert_eq!(window, expected, "variables: {vars:?}");
        }
    }
}

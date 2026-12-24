pub mod adapter;
pub mod adaptive_timeout;
pub mod config;
pub mod error;
pub mod factory;
pub mod gemini_adapter;
pub mod gemini_client;
pub mod guarded_invoke;
pub mod health;
pub mod health_checker;
pub mod ollama_adapter;
pub mod ollama_client;
pub mod performance;
pub mod performance_tracker;
pub mod play;
pub mod priority_config;
pub mod prompt_templates;
pub mod registry;
pub mod retry_strategy;
pub mod runtime;
pub mod tool_choice;

pub use adapter::{
    AdapterCapabilities, AdapterInitParams, AiAdapter, AiRequest, AiResponse, Exchange,
    SharedAdapter, TextSink,
};
pub use config::{AdapterConfig, AdapterFallbacks};
pub use error::{AdapterError, AdapterResult};
pub use factory::AdapterFactory;
pub use gemini_adapter::GeminiAdapter;
pub use guarded_invoke::{
    invoke_ai_with_fallback, stream_ai_with_fallback, structured_ai_with_fallback,
};
pub use health::AdapterHealth;
pub use health_checker::HealthChecker;
pub use ollama_adapter::OllamaAdapter;
pub use performance_tracker::PerformanceTracker;
pub use play::play_turn;
pub use priority_config::AdapterPriority;
pub use registry::AdapterRegistry;
pub use runtime::{
    adapter_to_cli, invoke_prompt, invoke_prompt_with_context, resolve_adapter_chain,
    resolve_adapter_config,
};
pub use tool_choice::{decide, Decision};
// `invoke_prompt` kept exported for debug adapter test and legacy callers.

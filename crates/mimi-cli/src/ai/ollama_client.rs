use reqwest::{Client, ClientBuilder, RequestBuilder, Response};
use serde_json::{json, Map, Value};
use std::time::Duration;
use thiserror::Error;

use super::adapter::Exchange;

/// Ollama API request/response types
#[derive(Debug, Clone)]
pub struct OllamaRequest {
    pub prompt: String,
    pub model: String,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub system_context: Option<String>,
    /// Earlier exchanges of the conversation, oldest first.
    pub history: Vec<Exchange>,
}

#[derive(Debug, Clone)]
pub struct OllamaResponse {
    pub text: String,
    pub model: String,
    pub tokens_used: u32,
}

/// Ollama API connection mode
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OllamaMode {
    /// Self-hosted Ollama instance (http://localhost:11434)
    Local,
    /// Cloud Ollama API (https://ollama.com)
    Cloud,
}

/// Whether a reasoning-capable model runs a thinking pass before answering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkMode {
    Off,
    On,
    /// Leave the `think` field out and let the model decide.
    ModelDefault,
}

/// Defaults that differ between a self-hosted GPU and Ollama Cloud.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OllamaProfile {
    pub endpoint: &'static str,
    pub model: &'static str,
    pub timeout_ms: u64,
    /// Context window requested per call; `None` leaves it to the server.
    pub num_ctx: Option<u32>,
    pub think: ThinkMode,
    /// Sampling temperature per call; `None` leaves the model its own.
    pub temperature: Option<f64>,
    /// Model behind [`OllamaClient::embed`]; `None` when the profile has no default.
    pub embedding_model: Option<&'static str>,
}

/// Sized for an 8 GB GPU shared with a desktop session: the model stays fully on
/// the GPU at this context length and leaves room for an embedding model.
static LOCAL_PROFILE: OllamaProfile = OllamaProfile {
    endpoint: "http://localhost:11434",
    model: "qwen3.5:4b-q4_K_M",
    // The very first load of a model can take over a minute.
    timeout_ms: 300_000,
    num_ctx: Some(8192),
    // Thinking turns a sub-second answer into tens of seconds on a small GPU.
    think: ThinkMode::Off,
    // The model ships with temperature 1. There its answers to one test prompt went
    // astray about one time in ten (a refusal, a guessing game, nonsense) and no longer
    // did at 0.4, where answers to an open request still differ from run to run.
    temperature: Some(0.4),
    // Multilingual, 768 dimensions, and small enough to stay on the GPU next to the
    // chat model. It reads at most 2048 tokens per text.
    embedding_model: Some("embeddinggemma:300m-qat-q8_0"),
};

static CLOUD_PROFILE: OllamaProfile = OllamaProfile {
    endpoint: "https://ollama.com",
    model: "gemma4:31b",
    timeout_ms: 60_000,
    num_ctx: None,
    think: ThinkMode::ModelDefault,
    temperature: None,
    embedding_model: None,
};

impl OllamaMode {
    /// Ollama Cloud is the host `ollama.com` and its subdomains. Anything else is
    /// treated as self-hosted, including an address that merely mentions that name:
    /// this decides which server is sent the API key.
    pub fn for_endpoint(endpoint: &str) -> Self {
        let host = reqwest::Url::parse(endpoint)
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase));

        match host.as_deref() {
            Some(host) if host == CLOUD_HOST || host.ends_with(CLOUD_SUBDOMAINS) => Self::Cloud,
            _ => Self::Local,
        }
    }

    pub fn profile(self) -> &'static OllamaProfile {
        match self {
            Self::Local => &LOCAL_PROFILE,
            Self::Cloud => &CLOUD_PROFILE,
        }
    }

    fn missing_model_hint(self, model: &str) -> String {
        match self {
            Self::Local => format!("run `ollama pull {model}`"),
            Self::Cloud => "list available models at https://ollama.com/api/tags".to_string(),
        }
    }

    /// The embedding model for this mode: `OLLAMA_EMBED_MODEL` when set, else the
    /// profile's own.
    pub fn embedding_model(self, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
        lookup("OLLAMA_EMBED_MODEL")
            .map(|raw| raw.trim().to_string())
            .filter(|model| !model.is_empty())
            .or_else(|| self.profile().embedding_model.map(str::to_string))
    }

    fn unreachable_hint(self) -> &'static str {
        match self {
            Self::Local => {
                "start it with `ollama serve`, or point OLLAMA_ENDPOINT at a running server"
            },
            Self::Cloud => "check the network connection",
        }
    }
}

impl ThinkMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "false" | "0" | "off" => Some(Self::Off),
            "true" | "1" | "on" => Some(Self::On),
            "auto" => Some(Self::ModelDefault),
            _ => None,
        }
    }

    fn as_flag(self) -> Option<bool> {
        match self {
            Self::Off => Some(false),
            Self::On => Some(true),
            Self::ModelDefault => None,
        }
    }
}

/// Tuning sent with every chat request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OllamaRuntimeOptions {
    pub num_ctx: Option<u32>,
    pub think: ThinkMode,
    /// Used when the request does not ask for a temperature of its own.
    pub temperature: Option<f64>,
}

/// Temperatures Ollama samples with. A value outside is a typo, not a setting.
const TEMPERATURES: std::ops::RangeInclusive<f64> = 0.0..=2.0;

impl OllamaRuntimeOptions {
    pub fn for_mode(mode: OllamaMode) -> Self {
        let profile = mode.profile();
        Self {
            num_ctx: profile.num_ctx,
            think: profile.think,
            temperature: profile.temperature,
        }
    }

    /// Profile defaults for `mode`, overridden by `OLLAMA_NUM_CTX`, `OLLAMA_THINK` and
    /// `OLLAMA_TEMPERATURE`.
    pub fn from_env(mode: OllamaMode) -> Self {
        Self::from_lookup(mode, |key| std::env::var(key).ok())
    }

    pub fn from_lookup(mode: OllamaMode, lookup: impl Fn(&str) -> Option<String>) -> Self {
        let defaults = Self::for_mode(mode);
        Self {
            num_ctx: lookup("OLLAMA_NUM_CTX")
                .and_then(|raw| raw.trim().parse().ok())
                .or(defaults.num_ctx),
            think: lookup("OLLAMA_THINK")
                .and_then(|raw| ThinkMode::parse(&raw))
                .unwrap_or(defaults.think),
            temperature: lookup("OLLAMA_TEMPERATURE")
                .and_then(|raw| raw.trim().parse().ok())
                .filter(|temperature| TEMPERATURES.contains(temperature))
                .or(defaults.temperature),
        }
    }
}

const CLOUD_HOST: &str = "ollama.com";
const CLOUD_SUBDOMAINS: &str = ".ollama.com";
const CHAT_PATH: &str = "/api/chat";
const EMBED_PATH: &str = "/api/embed";

/// Low-level Ollama API client supporting both local and cloud modes
#[derive(Clone)]
pub struct OllamaClient {
    client: Client,
    endpoint: String,
    api_key: Option<String>,
    mode: OllamaMode,
    timeout: Duration,
    options: OllamaRuntimeOptions,
    embedding_model: Option<String>,
}

#[derive(Error, Debug)]
pub enum OllamaClientError {
    #[error("HTTP request failed: {0}")]
    RequestFailed(String),

    #[error("API returned error: {0}")]
    ApiError(String),

    #[error("Failed to parse response: {0}")]
    ParseError(String),

    #[error("Timeout after {0}ms")]
    Timeout(u64),

    /// Seconds, as sent in the `Retry-After` header.
    #[error("Rate limited, retry after {0}s")]
    RateLimited(u64),

    #[error("cannot reach Ollama at {endpoint} ({cause}): {hint}")]
    Unreachable {
        endpoint: String,
        cause: String,
        hint: &'static str,
    },

    #[error("Invalid request: {0}")]
    InvalidRequest(String),

    #[error("Authentication failed: {0}")]
    AuthenticationFailed(String),

    #[error("Model '{model}' is not available: {hint}")]
    ModelNotFound { model: String, hint: String },
}

impl OllamaClient {
    /// Create a new Ollama API client for local mode
    pub fn new_local(endpoint: String, timeout_ms: u64) -> Result<Self, OllamaClientError> {
        Self::build(endpoint, None, OllamaMode::Local, timeout_ms)
    }

    /// A client for whatever server `endpoint` is. `api_key` is Ollama Cloud's: it is
    /// kept when the endpoint is Ollama Cloud and dropped otherwise, so no other server
    /// is ever sent it.
    pub fn for_endpoint(
        endpoint: String,
        api_key: Option<String>,
        timeout_ms: u64,
    ) -> Result<Self, OllamaClientError> {
        let mode = OllamaMode::for_endpoint(&endpoint);
        let api_key = api_key.filter(|key| mode == OllamaMode::Cloud && !key.is_empty());
        Self::build(endpoint, api_key, mode, timeout_ms)
    }

    /// Create a new Ollama API client for cloud mode
    pub fn new_cloud(
        api_key: String,
        endpoint: String,
        timeout_ms: u64,
    ) -> Result<Self, OllamaClientError> {
        if api_key.is_empty() {
            return Err(OllamaClientError::AuthenticationFailed(
                "API key cannot be empty for cloud mode".to_string(),
            ));
        }

        Self::build(endpoint, Some(api_key), OllamaMode::Cloud, timeout_ms)
    }

    fn build(
        endpoint: String,
        api_key: Option<String>,
        mode: OllamaMode,
        timeout_ms: u64,
    ) -> Result<Self, OllamaClientError> {
        if endpoint.is_empty() {
            return Err(OllamaClientError::InvalidRequest(
                "Endpoint cannot be empty".to_string(),
            ));
        }

        let client = ClientBuilder::new()
            .timeout(Duration::from_millis(timeout_ms))
            .connection_verbose(false)
            .build()
            .map_err(|e| OllamaClientError::RequestFailed(e.to_string()))?;

        let profile = OllamaMode::for_endpoint(&endpoint).profile();

        Ok(OllamaClient {
            client,
            options: OllamaRuntimeOptions::for_mode(OllamaMode::for_endpoint(&endpoint)),
            embedding_model: profile.embedding_model.map(str::to_string),
            endpoint,
            api_key,
            mode,
            timeout: Duration::from_millis(timeout_ms),
        })
    }

    /// Replace the per-request tuning (context window, thinking).
    pub fn with_options(mut self, options: OllamaRuntimeOptions) -> Self {
        self.options = options;
        self
    }

    /// Replace the model used by [`embed`](Self::embed).
    pub fn with_embedding_model(mut self, model: Option<String>) -> Self {
        self.embedding_model = model;
        self
    }

    /// Send a request to Ollama API and get response
    pub async fn invoke(
        &self,
        request: OllamaRequest,
    ) -> Result<OllamaResponse, OllamaClientError> {
        let body = chat_body(&request, &self.options);

        let json = self.post_json(CHAT_PATH, &body, &request.model).await?;
        self.parse_response(&json, &request.model)
    }

    /// Ask for an answer that is a JSON document following `schema` (a JSON Schema).
    ///
    /// A local server constrains the model to the schema. Ollama Cloud does not, so
    /// there the result is only guaranteed to be JSON.
    pub async fn invoke_structured(
        &self,
        request: OllamaRequest,
        schema: &Value,
    ) -> Result<Value, OllamaClientError> {
        let mut body = chat_body(&request, &self.options);
        body["format"] = schema.clone();

        let json = self.post_json(CHAT_PATH, &body, &request.model).await?;
        let answer = self.parse_response(&json, &request.model)?;
        parse_structured(&answer.text)
    }

    /// One embedding vector per input text, in the same order.
    pub async fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, OllamaClientError> {
        let model = self.embedding_model.as_deref().ok_or_else(|| {
            OllamaClientError::InvalidRequest(
                "no embedding model is configured: set OLLAMA_EMBED_MODEL".to_string(),
            )
        })?;
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        let body = json!({ "model": model, "input": inputs });
        let json = self.post_json(EMBED_PATH, &body, model).await?;
        parse_embeddings(&json, inputs.len())
    }

    /// Like [`invoke`](Self::invoke), but hands the answer to `on_text` in pieces while
    /// the model generates it. Returns the complete answer at the end.
    pub async fn invoke_streaming(
        &self,
        request: OllamaRequest,
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<OllamaResponse, OllamaClientError> {
        let mut body = chat_body(&request, &self.options);
        body["stream"] = json!(true);

        let mut response = self.post(CHAT_PATH, &body, &request.model).await?;
        let mut answer = ChatStream::default();
        let mut deliver = |text: String| {
            if !text.is_empty() {
                on_text(&text);
            }
        };

        while let Some(bytes) = response
            .chunk()
            .await
            .map_err(|e| self.transport_error(e))?
        {
            deliver(answer.push(&bytes)?);
        }
        // A last line without a line break is still a line.
        deliver(answer.push(b"\n")?);

        answer.finish(&request.model)
    }

    /// POST `body` to `path` and read the answer as JSON.
    async fn post_json(
        &self,
        path: &str,
        body: &Value,
        model: &str,
    ) -> Result<Value, OllamaClientError> {
        self.post(path, body, model)
            .await?
            .json()
            .await
            .map_err(|e| OllamaClientError::ParseError(e.to_string()))
    }

    /// POST `body` to `path`; anything but a 200 becomes an error about `model`.
    async fn post(
        &self,
        path: &str,
        body: &Value,
        model: &str,
    ) -> Result<Response, OllamaClientError> {
        let response = self
            .authorised(self.client.post(format!("{}{}", self.endpoint, path)))
            .json(body)
            .send()
            .await
            .map_err(|e| self.transport_error(e))?;

        if response.status().as_u16() != 200 {
            return Err(self.error_for(response, model).await);
        }
        Ok(response)
    }

    /// Adds the API key when the client talks to Ollama Cloud.
    fn authorised(&self, request: RequestBuilder) -> RequestBuilder {
        match (&self.api_key, self.mode) {
            (Some(api_key), OllamaMode::Cloud) => {
                request.header("Authorization", format!("Bearer {}", api_key))
            },
            _ => request,
        }
    }

    /// Map a request that never got an HTTP answer to a client error.
    fn transport_error(&self, err: reqwest::Error) -> OllamaClientError {
        if err.is_timeout() {
            return OllamaClientError::Timeout(self.timeout.as_millis() as u64);
        }
        if err.is_connect() {
            return OllamaClientError::Unreachable {
                endpoint: self.endpoint.clone(),
                cause: root_cause(&err),
                hint: OllamaMode::for_endpoint(&self.endpoint).unreachable_hint(),
            };
        }
        OllamaClientError::RequestFailed(root_cause(&err))
    }

    /// Map a non-200 chat response to a client error.
    async fn error_for(&self, response: Response, model: &str) -> OllamaClientError {
        let status = response.status().as_u16();

        if status == 429 {
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(1);
            return OllamaClientError::RateLimited(retry_after);
        }

        let message = response.json::<Value>().await.ok().and_then(|json| {
            json.get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        let message_or = |fallback: &str| message.clone().unwrap_or_else(|| fallback.to_string());

        match status {
            401 | 403 => OllamaClientError::AuthenticationFailed(message_or("Unauthorized")),
            // A 404 without a model in the message is a wrong URL, not a missing model.
            404 if message.as_deref().is_some_and(|m| m.contains("model")) => {
                OllamaClientError::ModelNotFound {
                    model: model.to_string(),
                    hint: OllamaMode::for_endpoint(&self.endpoint).missing_model_hint(model),
                }
            },
            400..=499 => OllamaClientError::ApiError(message_or("Unknown client error")),
            500..=599 => OllamaClientError::ApiError(message_or("Unknown server error")),
            _ => OllamaClientError::ApiError(format!("Unexpected status code: {}", status)),
        }
    }

    /// Parse Ollama API response
    fn parse_response(
        &self,
        json: &Value,
        model: &str,
    ) -> Result<OllamaResponse, OllamaClientError> {
        let text = json
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .ok_or_else(|| OllamaClientError::ParseError("No content in response".to_string()))?
            .to_string();

        Ok(OllamaResponse {
            text,
            model: model.to_string(),
            tokens_used: usage_tokens(json),
        })
    }

    /// Check API connectivity
    pub async fn health_check(&self) -> Result<(), OllamaClientError> {
        let response = self
            .authorised(self.client.get(format!("{}/api/tags", self.endpoint)))
            .send()
            .await
            .map_err(|e| self.transport_error(e))?;

        match response.status().as_u16() {
            200 => Ok(()),
            401 | 403 => Err(OllamaClientError::AuthenticationFailed(
                "Invalid API key or insufficient permissions".to_string(),
            )),
            _ => Err(OllamaClientError::ApiError(format!(
                "Health check failed with status: {}",
                response.status()
            ))),
        }
    }
}

/// Reassembles a streamed `/api/chat` answer. The server sends one JSON object per line
/// and the transport may cut the bytes anywhere, even inside a character.
#[derive(Default)]
struct ChatStream {
    pending: Vec<u8>,
    text: String,
    tokens_used: u32,
    done: bool,
}

impl ChatStream {
    /// Takes the next bytes off the wire and returns the text they completed.
    fn push(&mut self, bytes: &[u8]) -> Result<String, OllamaClientError> {
        self.pending.extend_from_slice(bytes);

        let mut fresh = String::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            fresh.push_str(&self.read_line(&line)?);
        }

        self.text.push_str(&fresh);
        Ok(fresh)
    }

    fn read_line(&mut self, line: &[u8]) -> Result<String, OllamaClientError> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(String::new());
        }

        let record: Value = serde_json::from_slice(line)
            .map_err(|e| OllamaClientError::ParseError(e.to_string()))?;
        if let Some(message) = record.get("error").and_then(Value::as_str) {
            return Err(OllamaClientError::ApiError(message.to_string()));
        }
        if record.get("done").and_then(Value::as_bool) == Some(true) {
            self.done = true;
            self.tokens_used = usage_tokens(&record);
        }

        Ok(record
            .pointer("/message/content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// The whole answer, provided the server sent its closing record.
    fn finish(self, model: &str) -> Result<OllamaResponse, OllamaClientError> {
        if !self.done {
            return Err(OllamaClientError::ParseError(
                "the stream ended before the answer was complete".to_string(),
            ));
        }

        Ok(OllamaResponse {
            text: self.text,
            model: model.to_string(),
            tokens_used: self.tokens_used,
        })
    }
}

/// The JSON document a structured request was answered with.
fn parse_structured(text: &str) -> Result<Value, OllamaClientError> {
    serde_json::from_str(text).map_err(|e| {
        let start: String = text.chars().take(80).collect();
        OllamaClientError::ParseError(format!(
            "the model did not answer with JSON ({e}); it began with {start:?}"
        ))
    })
}

/// The vectors of an `/api/embed` answer, which must hold one per input.
fn parse_embeddings(json: &Value, expected: usize) -> Result<Vec<Vec<f32>>, OllamaClientError> {
    let vectors: Vec<Vec<f32>> = json
        .get("embeddings")
        .cloned()
        .ok_or_else(|| OllamaClientError::ParseError("no embeddings in response".to_string()))
        .and_then(|value| {
            serde_json::from_value(value).map_err(|e| OllamaClientError::ParseError(e.to_string()))
        })?;

    if vectors.len() != expected {
        return Err(OllamaClientError::ParseError(format!(
            "asked for {expected} embeddings, got {}",
            vectors.len()
        )));
    }
    Ok(vectors)
}

/// Prompt plus completion tokens; zero when the server leaves usage out.
fn usage_tokens(json: &Value) -> u32 {
    let tokens: u64 = ["prompt_eval_count", "eval_count"]
        .iter()
        .filter_map(|key| json.get(*key).and_then(Value::as_u64))
        .sum();
    u32::try_from(tokens).unwrap_or(u32::MAX)
}

/// The innermost error: reqwest's own message stops at "error sending request".
fn root_cause(err: &dyn std::error::Error) -> String {
    let mut cause = err;
    while let Some(next) = cause.source() {
        cause = next;
    }
    cause.to_string()
}

/// Build the `/api/chat` payload. Sampling settings go under `options`: Ollama
/// silently ignores them at the top level.
fn chat_body(request: &OllamaRequest, tuning: &OllamaRuntimeOptions) -> Value {
    let system = request
        .system_context
        .as_deref()
        .filter(|context| !context.trim().is_empty());

    let earlier = request.history.iter().flat_map(|exchange| {
        [
            ("user", exchange.user.as_str()),
            ("assistant", exchange.assistant.as_str()),
        ]
    });
    let messages: Vec<Value> = system
        .map(|content| ("system", content))
        .into_iter()
        .chain(earlier)
        .chain([("user", request.prompt.as_str())])
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect();

    let options: Map<String, Value> = [
        (
            "temperature",
            request
                .temperature
                .map(f64::from)
                .or(tuning.temperature)
                .map(Value::from),
        ),
        ("num_predict", request.max_tokens.map(Value::from)),
        ("num_ctx", tuning.num_ctx.map(Value::from)),
    ]
    .into_iter()
    .filter_map(|(key, value)| value.map(|value| (key.to_string(), value)))
    .collect();

    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "stream": false,
    });
    if !options.is_empty() {
        body["options"] = Value::Object(options);
    }
    if let Some(think) = tuning.think.as_flag() {
        body["think"] = json!(think);
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(system_context: Option<&str>) -> OllamaRequest {
        OllamaRequest {
            prompt: "What is the codename?".to_string(),
            model: "qwen3.5:4b-q4_K_M".to_string(),
            temperature: None,
            max_tokens: None,
            system_context: system_context.map(str::to_string),
            history: Vec::new(),
        }
    }

    fn lookup<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
        }
    }

    #[test]
    fn test_ollama_client_creation_local_with_valid_endpoint() {
        let client = OllamaClient::new_local("http://localhost:11434".to_string(), 30000);
        assert!(client.is_ok());
        let c = client.unwrap();
        assert_eq!(c.mode, OllamaMode::Local);
        assert_eq!(c.api_key, None);
    }

    #[test]
    fn test_ollama_client_creation_local_with_empty_endpoint() {
        let client = OllamaClient::new_local(String::new(), 30000);
        assert!(client.is_err());
        match client {
            Err(OllamaClientError::InvalidRequest(msg)) => {
                assert!(msg.contains("Endpoint cannot be empty"));
            },
            _ => panic!("Expected InvalidRequest error"),
        }
    }

    #[test]
    fn test_ollama_client_creation_cloud_with_valid_key() {
        let client = OllamaClient::new_cloud(
            "test-api-key".to_string(),
            "https://ollama.com".to_string(),
            30000,
        );
        assert!(client.is_ok());
        let c = client.unwrap();
        assert_eq!(c.mode, OllamaMode::Cloud);
        assert_eq!(c.api_key, Some("test-api-key".to_string()));
    }

    #[test]
    fn test_ollama_client_creation_cloud_with_empty_key() {
        let client =
            OllamaClient::new_cloud(String::new(), "https://ollama.com".to_string(), 30000);
        assert!(client.is_err());
        match client {
            Err(OllamaClientError::AuthenticationFailed(msg)) => {
                assert!(msg.contains("API key cannot be empty"));
            },
            _ => panic!("Expected AuthenticationFailed error"),
        }
    }

    #[test]
    fn test_parse_valid_response() {
        let client = OllamaClient::new_local("http://localhost:11434".to_string(), 30000).unwrap();
        let json = json!({
            "message": {
                "content": "Hello, world!"
            }
        });

        let result = client.parse_response(&json, "llama2");
        assert!(result.is_ok());
        let response = result.unwrap();
        assert_eq!(response.text, "Hello, world!");
        assert_eq!(response.model, "llama2");
    }

    #[test]
    fn test_parse_invalid_response() {
        let client = OllamaClient::new_local("http://localhost:11434".to_string(), 30000).unwrap();
        let json = json!({"invalid": "response"});

        let result = client.parse_response(&json, "llama2");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_response_sums_prompt_and_completion_tokens() {
        let client = OllamaClient::new_local("http://localhost:11434".to_string(), 30000).unwrap();
        let json = json!({
            "message": { "content": "ok" },
            "prompt_eval_count": 70,
            "eval_count": 19,
        });

        assert_eq!(client.parse_response(&json, "m").unwrap().tokens_used, 89);
    }

    #[test]
    fn test_parse_response_without_usage_reports_zero_tokens() {
        let client = OllamaClient::new_local("http://localhost:11434".to_string(), 30000).unwrap();
        let json = json!({ "message": { "content": "ok" } });

        assert_eq!(client.parse_response(&json, "m").unwrap().tokens_used, 0);
    }

    #[test]
    fn test_chat_body_sends_system_context_before_the_prompt() {
        let tuning = OllamaRuntimeOptions::for_mode(OllamaMode::Cloud);
        let body = chat_body(&request(Some("Codename: HELIODOR")), &tuning);

        assert_eq!(
            body["messages"],
            json!([
                { "role": "system", "content": "Codename: HELIODOR" },
                { "role": "user", "content": "What is the codename?" },
            ])
        );
    }

    #[test]
    fn test_chat_body_omits_blank_system_context() {
        let tuning = OllamaRuntimeOptions::for_mode(OllamaMode::Cloud);

        for context in [None, Some("  \n")] {
            let body = chat_body(&request(context), &tuning);
            assert_eq!(body["messages"].as_array().unwrap().len(), 1);
            assert_eq!(body["messages"][0]["role"], "user");
        }
    }

    #[test]
    fn test_chat_body_places_sampling_settings_under_options() {
        let tuning = OllamaRuntimeOptions {
            num_ctx: Some(8192),
            think: ThinkMode::Off,
            temperature: Some(0.4),
        };
        let mut req = request(None);
        req.temperature = Some(0.5);
        req.max_tokens = Some(256);

        let body = chat_body(&req, &tuning);

        assert_eq!(
            body["options"]["temperature"],
            json!(0.5),
            "what the request asks for wins over the tuning"
        );
        assert_eq!(body["options"]["num_predict"], json!(256));
        assert_eq!(body["options"]["num_ctx"], json!(8192));
        assert_eq!(body["think"], json!(false));
        assert!(body.get("temperature").is_none());
        assert_eq!(body["stream"], json!(false));
    }

    #[test]
    fn test_chat_body_leaves_out_unset_tuning() {
        let tuning = OllamaRuntimeOptions {
            num_ctx: None,
            think: ThinkMode::ModelDefault,
            temperature: None,
        };

        let body = chat_body(&request(None), &tuning);

        assert!(body.get("options").is_none());
        assert!(body.get("think").is_none());
    }

    #[test]
    fn test_only_the_ollama_com_host_is_the_cloud() {
        let cases = [
            ("https://ollama.com", OllamaMode::Cloud),
            ("https://ollama.com/", OllamaMode::Cloud),
            ("https://OLLAMA.com", OllamaMode::Cloud),
            ("https://api.ollama.com", OllamaMode::Cloud),
            ("http://localhost:11434", OllamaMode::Local),
            ("http://192.168.1.100:11434", OllamaMode::Local),
            // The name appears, but another host would be sent the request.
            ("http://localhost:11434/ollama.com", OllamaMode::Local),
            ("https://ollama.com.example.org", OllamaMode::Local),
            ("https://notollama.com", OllamaMode::Local),
            (
                "https://example.org/?next=https://ollama.com",
                OllamaMode::Local,
            ),
            ("ollama.com", OllamaMode::Local),
            ("", OllamaMode::Local),
        ];

        for (endpoint, expected) in cases {
            assert_eq!(OllamaMode::for_endpoint(endpoint), expected, "{endpoint}");
        }
    }

    /// The `Authorization` header a client would send, if any.
    fn authorization(client: &OllamaClient) -> Option<String> {
        let request = client
            .authorised(client.client.get(format!("{}/api/tags", client.endpoint)))
            .build()
            .unwrap();
        request
            .headers()
            .get("authorization")
            .map(|value| value.to_str().unwrap().to_string())
    }

    #[test]
    fn test_the_api_key_is_sent_to_ollama_cloud_and_to_no_other_server() {
        let key = || Some("cloud-key".to_string());
        let client = |endpoint: &str| {
            OllamaClient::for_endpoint(endpoint.to_string(), key(), 30000).unwrap()
        };

        assert_eq!(
            authorization(&client("https://ollama.com")).as_deref(),
            Some("Bearer cloud-key")
        );
        for elsewhere in [
            "http://localhost:11434",
            "http://gpu-box:11434",
            "https://ollama.com.example.org",
        ] {
            let client = client(elsewhere);
            assert_eq!(authorization(&client), None, "{elsewhere}");
            assert_eq!(client.api_key, None, "{elsewhere}");
            assert_eq!(client.mode, OllamaMode::Local, "{elsewhere}");
        }
    }

    #[test]
    fn test_runtime_options_default_to_the_mode_profile() {
        let local = OllamaRuntimeOptions::from_lookup(OllamaMode::Local, lookup(&[]));
        assert_eq!(local.num_ctx, Some(8192));
        assert_eq!(local.think, ThinkMode::Off);
        assert_eq!(local.temperature, Some(0.4));

        let cloud = OllamaRuntimeOptions::from_lookup(OllamaMode::Cloud, lookup(&[]));
        assert_eq!(cloud.num_ctx, None);
        assert_eq!(cloud.think, ThinkMode::ModelDefault);
        assert_eq!(
            cloud.temperature, None,
            "a cloud model keeps its own temperature"
        );
    }

    #[test]
    fn test_the_tuned_temperature_is_sent_when_the_request_names_none() {
        let local = OllamaRuntimeOptions::for_mode(OllamaMode::Local);
        let cloud = OllamaRuntimeOptions::for_mode(OllamaMode::Cloud);

        assert_eq!(
            chat_body(&request(None), &local)["options"]["temperature"],
            json!(0.4)
        );
        assert!(chat_body(&request(None), &cloud)
            .pointer("/options/temperature")
            .is_none());
    }

    #[test]
    fn test_temperature_comes_from_the_environment_when_it_is_one() {
        let cases = [
            ("1", Some(1.0)),
            (" 0.7 ", Some(0.7)),
            ("0", Some(0.0)),
            ("2", Some(2.0)),
            // Not temperatures: the profile's value stays.
            ("warm", Some(0.4)),
            ("-0.5", Some(0.4)),
            ("7", Some(0.4)),
            ("NaN", Some(0.4)),
            ("", Some(0.4)),
        ];

        for (raw, expected) in cases {
            let vars = [("OLLAMA_TEMPERATURE", raw)];
            let options = OllamaRuntimeOptions::from_lookup(OllamaMode::Local, lookup(&vars));
            assert_eq!(options.temperature, expected, "OLLAMA_TEMPERATURE={raw:?}");
        }

        let cloud = OllamaRuntimeOptions::from_lookup(
            OllamaMode::Cloud,
            lookup(&[("OLLAMA_TEMPERATURE", "0.2")]),
        );
        assert_eq!(cloud.temperature, Some(0.2));
    }

    #[test]
    fn test_runtime_options_environment_overrides_profile() {
        let vars = [("OLLAMA_NUM_CTX", "16384"), ("OLLAMA_THINK", "true")];
        let options = OllamaRuntimeOptions::from_lookup(OllamaMode::Local, lookup(&vars));

        assert_eq!(options.num_ctx, Some(16384));
        assert_eq!(options.think, ThinkMode::On);
    }

    #[test]
    fn test_runtime_options_ignore_unparseable_values() {
        let vars = [("OLLAMA_NUM_CTX", "lots"), ("OLLAMA_THINK", "maybe")];
        let options = OllamaRuntimeOptions::from_lookup(OllamaMode::Local, lookup(&vars));

        assert_eq!(options, OllamaRuntimeOptions::for_mode(OllamaMode::Local));
    }

    #[test]
    fn test_think_mode_parsing() {
        let cases = [
            ("false", Some(ThinkMode::Off)),
            ("OFF", Some(ThinkMode::Off)),
            ("0", Some(ThinkMode::Off)),
            ("true", Some(ThinkMode::On)),
            (" on ", Some(ThinkMode::On)),
            ("1", Some(ThinkMode::On)),
            ("auto", Some(ThinkMode::ModelDefault)),
            ("", None),
            ("maybe", None),
        ];

        for (raw, expected) in cases {
            assert_eq!(ThinkMode::parse(raw), expected, "input {raw:?}");
        }
    }

    #[test]
    fn test_missing_model_hint_matches_where_the_model_would_come_from() {
        assert!(OllamaMode::Local
            .missing_model_hint("qwen3.5:4b-q4_K_M")
            .contains("ollama pull qwen3.5:4b-q4_K_M"));
        assert!(OllamaMode::Cloud
            .missing_model_hint("gemma4:31b")
            .contains("ollama.com/api/tags"));
    }

    /// A local port nothing listens on: reserved by binding it, then released.
    fn closed_port_endpoint() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    }

    #[tokio::test]
    async fn test_a_server_that_is_not_running_is_reported_as_unreachable() {
        let endpoint = closed_port_endpoint();
        let client = OllamaClient::new_local(endpoint.clone(), 5000).unwrap();

        for error in [
            client.invoke(request(None)).await.unwrap_err(),
            client.health_check().await.unwrap_err(),
        ] {
            let OllamaClientError::Unreachable {
                endpoint: reported,
                hint,
                ..
            } = &error
            else {
                panic!("expected Unreachable, got {error:?}");
            };
            assert_eq!(reported, &endpoint);
            assert!(hint.contains("ollama serve"));
            assert!(error.to_string().contains(&endpoint));
        }
    }

    #[test]
    fn test_unreachable_hint_matches_where_the_server_runs() {
        assert!(OllamaMode::Local
            .unreachable_hint()
            .contains("ollama serve"));
        assert!(!OllamaMode::Cloud
            .unreachable_hint()
            .contains("ollama serve"));
    }

    fn piece(content: &str) -> String {
        json!({ "message": { "role": "assistant", "content": content }, "done": false }).to_string()
            + "\n"
    }

    fn closing_record() -> String {
        json!({
            "message": { "role": "assistant", "content": "" },
            "done": true,
            "prompt_eval_count": 12,
            "eval_count": 30,
        })
        .to_string()
            + "\n"
    }

    #[test]
    fn test_stream_returns_text_as_lines_complete() {
        let mut stream = ChatStream::default();

        assert_eq!(stream.push(piece("Olá").as_bytes()).unwrap(), "Olá");
        assert_eq!(
            stream
                .push((piece(", ") + &piece("mundo")).as_bytes())
                .unwrap(),
            ", mundo"
        );
        assert_eq!(stream.push(closing_record().as_bytes()).unwrap(), "");

        let answer = stream.finish("m").unwrap();
        assert_eq!(answer.text, "Olá, mundo");
        assert_eq!(answer.tokens_used, 42);
        assert_eq!(answer.model, "m");
    }

    #[test]
    fn test_stream_survives_cuts_anywhere_even_inside_a_character() {
        let wire = piece("ação") + &piece(" 🚀") + &closing_record();
        let bytes = wire.as_bytes();

        for cut_every in 1..=7 {
            let mut stream = ChatStream::default();
            let mut seen = String::new();
            for chunk in bytes.chunks(cut_every) {
                seen.push_str(&stream.push(chunk).unwrap());
            }

            assert_eq!(seen, "ação 🚀", "chunks of {cut_every} bytes");
            assert_eq!(stream.finish("m").unwrap().text, "ação 🚀");
        }
    }

    #[test]
    fn test_stream_reads_a_last_line_without_a_line_break() {
        let mut stream = ChatStream::default();
        let unterminated = closing_record();
        stream.push(piece("fim").as_bytes()).unwrap();
        stream.push(unterminated.trim_end().as_bytes()).unwrap();

        assert_eq!(stream.push(b"\n").unwrap(), "");
        assert_eq!(stream.finish("m").unwrap().text, "fim");
    }

    #[test]
    fn test_stream_cut_short_is_an_error_not_a_short_answer() {
        let mut stream = ChatStream::default();
        stream.push(piece("meia resposta").as_bytes()).unwrap();

        assert!(matches!(
            stream.finish("m"),
            Err(OllamaClientError::ParseError(_))
        ));
    }

    #[test]
    fn test_stream_reports_an_error_sent_in_the_middle() {
        let mut stream = ChatStream::default();
        stream.push(piece("início").as_bytes()).unwrap();

        let error = stream
            .push(b"{\"error\":\"model runner has unexpectedly stopped\"}\n")
            .unwrap_err();

        assert!(
            matches!(error, OllamaClientError::ApiError(message) if message.contains("unexpectedly stopped"))
        );
    }

    #[test]
    fn test_stream_ignores_thinking_and_keeps_the_answer() {
        let mut stream = ChatStream::default();
        let thinking =
            json!({ "message": { "role": "assistant", "content": "", "thinking": "hmm" }, "done": false })
                .to_string()
                + "\n";

        assert_eq!(stream.push(thinking.as_bytes()).unwrap(), "");
        assert_eq!(stream.push(piece("42").as_bytes()).unwrap(), "42");
    }

    #[test]
    fn test_embedding_model_comes_from_the_environment_or_the_profile() {
        let unset = |_: &str| None;
        let custom = |key: &str| (key == "OLLAMA_EMBED_MODEL").then(|| " bge-m3 ".to_string());
        let blank = |key: &str| (key == "OLLAMA_EMBED_MODEL").then(|| "  ".to_string());

        assert_eq!(
            OllamaMode::Local.embedding_model(unset).as_deref(),
            LOCAL_PROFILE.embedding_model
        );
        assert_eq!(
            OllamaMode::Local.embedding_model(custom).as_deref(),
            Some("bge-m3")
        );
        assert_eq!(
            OllamaMode::Local.embedding_model(blank).as_deref(),
            LOCAL_PROFILE.embedding_model
        );
        assert_eq!(OllamaMode::Cloud.embedding_model(unset), None);
        assert_eq!(
            OllamaMode::Cloud.embedding_model(custom).as_deref(),
            Some("bge-m3")
        );
    }

    #[tokio::test]
    async fn test_embed_without_a_model_says_how_to_configure_one() {
        let client = OllamaClient::new_local("http://localhost:11434".to_string(), 5000)
            .unwrap()
            .with_embedding_model(None);

        let error = client.embed(&["text".to_string()]).await.unwrap_err();

        assert!(
            matches!(error, OllamaClientError::InvalidRequest(message) if message.contains("OLLAMA_EMBED_MODEL"))
        );
    }

    #[tokio::test]
    async fn test_embed_of_nothing_is_nothing_and_needs_no_server() {
        let client = OllamaClient::new_local(closed_port_endpoint(), 5000).unwrap();

        assert!(client.embed(&[]).await.unwrap().is_empty());
    }

    #[test]
    fn test_embeddings_are_parsed_one_per_input() {
        let answer = json!({ "model": "m", "embeddings": [[0.5, -0.25], [1.0, 0.0]] });

        assert_eq!(
            parse_embeddings(&answer, 2).unwrap(),
            [vec![0.5, -0.25], vec![1.0, 0.0]]
        );
        assert!(matches!(
            parse_embeddings(&answer, 3),
            Err(OllamaClientError::ParseError(message)) if message.contains("asked for 3")
        ));
        assert!(matches!(
            parse_embeddings(&json!({ "error": "x" }), 1),
            Err(OllamaClientError::ParseError(_))
        ));
    }

    #[test]
    fn test_structured_answer_must_be_json() {
        assert_eq!(
            parse_structured(r#"{"intent":"query","confidence":0.9}"#).unwrap(),
            json!({ "intent": "query", "confidence": 0.9 })
        );

        let error = parse_structured("Sure! Here is the JSON you asked for").unwrap_err();
        assert!(
            matches!(error, OllamaClientError::ParseError(message) if message.contains("Sure! Here is"))
        );
    }

    #[test]
    fn test_chat_body_places_earlier_exchanges_between_the_system_message_and_the_question() {
        let conversation = OllamaRequest {
            history: vec![
                Exchange {
                    user: "My secret number is 7341.".to_string(),
                    assistant: "Noted.".to_string(),
                },
                Exchange {
                    user: "And my colour is teal.".to_string(),
                    assistant: "Noted as well.".to_string(),
                },
            ],
            ..request(Some("Answer briefly."))
        };

        let body = chat_body(
            &conversation,
            &OllamaRuntimeOptions::for_mode(OllamaMode::Local),
        );

        assert_eq!(
            body["messages"],
            json!([
                { "role": "system", "content": "Answer briefly." },
                { "role": "user", "content": "My secret number is 7341." },
                { "role": "assistant", "content": "Noted." },
                { "role": "user", "content": "And my colour is teal." },
                { "role": "assistant", "content": "Noted as well." },
                { "role": "user", "content": "What is the codename?" },
            ])
        );
    }
}

//! AI invocation behind the circuit breaker, with stand-in adapters (M3.3.3).

use mimi_core::{CircuitBreaker, CircuitBreakerSnapshot};
use tracing::warn;

use super::{
    adapter::{AiRequest, SharedAdapter, TextSink},
    config::AdapterConfig,
    error::{AdapterError, AdapterResult},
    AdapterFactory, AiResponse,
};

/// One adapter of the chain, with the name error messages use for it.
struct Candidate {
    label: String,
    adapter: SharedAdapter,
}

struct Failure {
    label: String,
    error: AdapterError,
}

/// Ask the adapters of `chain` in order and return the first answer.
///
/// The circuit breaker guards the first adapter, the primary: while it is open the
/// primary is skipped. When nobody answers the error says why each adapter failed,
/// and a chain of one keeps that adapter's own error.
pub async fn invoke_ai_with_fallback(
    breaker: &CircuitBreaker,
    chain: &[AdapterConfig],
    request: AiRequest,
) -> AdapterResult<AiResponse> {
    let candidates = candidates(chain).await?;
    first_answer(breaker, &candidates, &request, None).await
}

/// [`invoke_ai_with_fallback`] that hands the answer to `on_text` while it is generated.
///
/// Once an adapter has delivered part of an answer its failure is final: another
/// adapter would start a second answer after the first one.
pub async fn stream_ai_with_fallback(
    breaker: &CircuitBreaker,
    chain: &[AdapterConfig],
    request: AiRequest,
    on_text: &mut TextSink<'_>,
) -> AdapterResult<AiResponse> {
    let candidates = candidates(chain).await?;
    first_answer(breaker, &candidates, &request, Some(on_text)).await
}

/// Like [`invoke_ai_with_fallback`], but the answer is a JSON document following
/// `schema` instead of text.
///
/// An adapter that does not support structured output is a failure like any other, so
/// the next one in the chain is tried.
pub async fn structured_ai_with_fallback(
    breaker: &CircuitBreaker,
    chain: &[AdapterConfig],
    request: AiRequest,
    schema: &serde_json::Value,
) -> AdapterResult<serde_json::Value> {
    let candidates = candidates(chain).await?;
    first_structured(breaker, &candidates, &request, schema).await
}

async fn first_structured(
    breaker: &CircuitBreaker,
    candidates: &[Candidate],
    request: &AiRequest,
    schema: &serde_json::Value,
) -> AdapterResult<serde_json::Value> {
    let mut failures = Vec::new();

    for (position, candidate) in candidates.iter().enumerate() {
        let guarded = position == 0;
        if guarded && !breaker.allow_request() {
            breaker.record_fallback();
            failures.push(Failure {
                label: candidate.label.clone(),
                error: AdapterError::ApiError(
                    "not called: circuit open after repeated failures".to_string(),
                ),
            });
            continue;
        }

        let adapter = candidate.adapter.lock().await;
        let outcome = adapter.invoke_structured(request.clone(), schema).await;
        drop(adapter);
        if guarded {
            match &outcome {
                Ok(_) => breaker.record_success(),
                Err(_) => breaker.record_failure(),
            }
        }

        match outcome {
            Ok(document) => return Ok(document),
            Err(error) => {
                warn!(target: "circuit.ai", adapter = %candidate.label, %error, "adapter failed");
                failures.push(Failure {
                    label: candidate.label.clone(),
                    error,
                });
            },
        }
    }

    Err(summarise(failures))
}

async fn candidates(chain: &[AdapterConfig]) -> AdapterResult<Vec<Candidate>> {
    let mut candidates = Vec::with_capacity(chain.len());
    for config in chain {
        candidates.push(Candidate {
            label: config.label(),
            adapter: AdapterFactory::create(config).await?,
        });
    }
    Ok(candidates)
}

async fn first_answer(
    breaker: &CircuitBreaker,
    candidates: &[Candidate],
    request: &AiRequest,
    mut on_text: Option<&mut TextSink<'_>>,
) -> AdapterResult<AiResponse> {
    let mut failures = Vec::new();

    for (position, candidate) in candidates.iter().enumerate() {
        let guarded = position == 0;
        if guarded && !breaker.allow_request() {
            breaker.record_fallback();
            failures.push(Failure {
                label: candidate.label.clone(),
                error: AdapterError::ApiError(
                    "not called: circuit open after repeated failures".to_string(),
                ),
            });
            continue;
        }

        let mut delivered = false;
        let outcome = ask(candidate, request, on_text.as_deref_mut(), &mut delivered).await;
        if guarded {
            record(breaker, &outcome);
        }

        match outcome {
            Ok(response) => return Ok(response),
            Err(error) if delivered => return Err(error),
            Err(error) => {
                warn!(target: "circuit.ai", adapter = %candidate.label, %error, "adapter failed");
                failures.push(Failure {
                    label: candidate.label.clone(),
                    error,
                });
            },
        }
    }

    Err(summarise(failures))
}

/// One adapter's attempt. `delivered` tells whether any text reached `on_text`.
async fn ask(
    candidate: &Candidate,
    request: &AiRequest,
    on_text: Option<&mut TextSink<'_>>,
    delivered: &mut bool,
) -> AdapterResult<AiResponse> {
    let adapter = candidate.adapter.lock().await;
    let Some(on_text) = on_text else {
        return adapter.invoke(request.clone()).await;
    };

    let mut forward = |text: &str| {
        *delivered = true;
        on_text(text);
    };
    adapter
        .invoke_streaming(request.clone(), &mut forward)
        .await
}

fn record(breaker: &CircuitBreaker, outcome: &AdapterResult<AiResponse>) {
    match outcome {
        Ok(_) => breaker.record_success(),
        Err(_) => breaker.record_failure(),
    }
}

/// A lone failure keeps its own type, and with it the exit code the CLI derives from it.
fn summarise(mut failures: Vec<Failure>) -> AdapterError {
    if failures.len() == 1 {
        return failures.remove(0).error;
    }

    let causes: Vec<String> = failures
        .iter()
        .map(|failure| format!("{}: {}", failure.label, failure.error))
        .collect();
    AdapterError::AllAdaptersFailed(causes.join("; "))
}

pub fn ai_breaker_snapshot(breaker: &CircuitBreaker) -> CircuitBreakerSnapshot {
    breaker.snapshot()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{AdapterCapabilities, AdapterInitParams, AiAdapter};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Mutex;

    type Reply = Result<&'static str, fn() -> AdapterError>;

    /// Answers every call the same way and counts the calls. When streaming it first
    /// delivers `pieces`, whatever the final outcome.
    struct Scripted {
        pieces: &'static [&'static str],
        reply: Reply,
        calls: Arc<AtomicUsize>,
        structured: Option<Reply>,
    }

    #[async_trait::async_trait]
    impl AiAdapter for Scripted {
        async fn initialize(&self, _params: AdapterInitParams) -> AdapterResult<()> {
            Ok(())
        }

        async fn capabilities(&self) -> AdapterResult<AdapterCapabilities> {
            Err(AdapterError::Unknown("not scripted".to_string()))
        }

        async fn invoke(&self, _request: AiRequest) -> AdapterResult<AiResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match &self.reply {
                Ok(content) => Ok(AiResponse {
                    content: (*content).to_string(),
                    model: "scripted".to_string(),
                    tokens_used: 1,
                    cached: false,
                }),
                Err(error) => Err(error()),
            }
        }

        async fn invoke_streaming(
            &self,
            request: AiRequest,
            on_text: &mut TextSink<'_>,
        ) -> AdapterResult<AiResponse> {
            for piece in self.pieces {
                on_text(piece);
            }
            self.invoke(request).await
        }

        async fn health_check(&self) -> AdapterResult<()> {
            Ok(())
        }

        async fn cleanup(&self) -> AdapterResult<()> {
            Ok(())
        }

        fn adapter_name(&self) -> String {
            "scripted".to_string()
        }

        async fn invoke_structured(
            &self,
            _request: AiRequest,
            schema: &serde_json::Value,
        ) -> AdapterResult<serde_json::Value> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.structured {
                Some(Ok(document)) => {
                    Ok(serde_json::json!({ "document": document, "schema": schema }))
                },
                Some(Err(error)) => Err(error()),
                None => Err(AdapterError::Unsupported {
                    adapter: self.adapter_name(),
                    feature: "structured output",
                }),
            }
        }
    }

    fn candidate(label: &str, reply: Reply) -> (Candidate, Arc<AtomicUsize>) {
        streaming_candidate(label, &[], reply)
    }

    fn structured_candidate(label: &str, reply: Reply) -> (Candidate, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let adapter: SharedAdapter = Arc::new(Mutex::new(Scripted {
            pieces: &[],
            reply: Err(down),
            calls: Arc::clone(&calls),
            structured: Some(reply),
        }));
        (
            Candidate {
                label: label.to_string(),
                adapter,
            },
            calls,
        )
    }

    fn streaming_candidate(
        label: &str,
        pieces: &'static [&'static str],
        reply: Reply,
    ) -> (Candidate, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let adapter: SharedAdapter = Arc::new(Mutex::new(Scripted {
            pieces,
            reply,
            calls: Arc::clone(&calls),
            structured: None,
        }));
        (
            Candidate {
                label: label.to_string(),
                adapter,
            },
            calls,
        )
    }

    fn request() -> AiRequest {
        AiRequest::new("ping")
    }

    fn breaker() -> CircuitBreaker {
        CircuitBreaker::new(3, Duration::from_secs(60))
    }

    fn down() -> AdapterError {
        AdapterError::NetworkError("connection refused".to_string())
    }

    fn slow() -> AdapterError {
        AdapterError::Timeout(300_000)
    }

    #[tokio::test]
    async fn a_working_primary_is_the_only_adapter_called() {
        let (primary, _) = candidate("primary", Ok("from primary"));
        let (alternate, alternate_calls) = candidate("alternate", Ok("from alternate"));

        let response = first_answer(&breaker(), &[primary, alternate], &request(), None)
            .await
            .unwrap();

        assert_eq!(response.content, "from primary");
        assert_eq!(alternate_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn the_next_adapter_answers_when_the_primary_fails() {
        let (primary, primary_calls) = candidate("primary", Err(down));
        let (alternate, _) = candidate("alternate", Ok("from alternate"));

        let response = first_answer(&breaker(), &[primary, alternate], &request(), None)
            .await
            .unwrap();

        assert_eq!(response.content, "from alternate");
        assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn when_nobody_answers_the_error_names_every_adapter_and_its_cause() {
        let (primary, _) = candidate("ollama (http://localhost:11434)", Err(down));
        let (alternate, _) = candidate("gemini", Err(slow));

        let error = first_answer(&breaker(), &[primary, alternate], &request(), None)
            .await
            .unwrap_err();

        let AdapterError::AllAdaptersFailed(causes) = error else {
            panic!("expected AllAdaptersFailed, got {error:?}");
        };
        assert!(
            causes.contains("ollama (http://localhost:11434): network error: connection refused")
        );
        assert!(causes.contains("gemini: timeout after 300000ms"));
    }

    #[tokio::test]
    async fn a_lone_adapter_keeps_its_own_error() {
        let (primary, _) = candidate("primary", Err(slow));

        let error = first_answer(&breaker(), &[primary], &request(), None)
            .await
            .unwrap_err();

        assert!(matches!(error, AdapterError::Timeout(300_000)));
    }

    #[tokio::test]
    async fn an_open_circuit_skips_the_primary_but_not_the_alternates() {
        let open = CircuitBreaker::new(1, Duration::from_secs(60));
        open.record_failure();
        assert!(!open.allow_request());

        let (primary, primary_calls) = candidate("primary", Ok("from primary"));
        let (alternate, _) = candidate("alternate", Ok("from alternate"));

        let response = first_answer(&open, &[primary, alternate], &request(), None)
            .await
            .unwrap();

        assert_eq!(response.content, "from alternate");
        assert_eq!(primary_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn only_the_primary_moves_the_circuit_breaker() {
        let breaker = CircuitBreaker::new(1, Duration::from_secs(60));
        let (primary, _) = candidate("primary", Ok("from primary"));
        let (alternate, _) = candidate("alternate", Err(down));

        first_answer(&breaker, &[primary, alternate], &request(), None)
            .await
            .unwrap();
        assert!(breaker.allow_request());

        let (primary, _) = candidate("primary", Err(down));
        let (alternate, _) = candidate("alternate", Ok("from alternate"));
        first_answer(&breaker, &[primary, alternate], &request(), None)
            .await
            .unwrap();
        assert!(!breaker.allow_request());
    }

    #[tokio::test]
    async fn a_streamed_answer_reaches_the_caller_piece_by_piece() {
        let (primary, _) =
            streaming_candidate("primary", &["Olá", ", ", "mundo"], Ok("Olá, mundo"));
        let mut pieces = Vec::new();
        let mut on_text = |text: &str| pieces.push(text.to_string());

        let response = first_answer(&breaker(), &[primary], &request(), Some(&mut on_text))
            .await
            .unwrap();

        assert_eq!(pieces, ["Olá", ", ", "mundo"]);
        assert_eq!(response.content, "Olá, mundo");
    }

    #[tokio::test]
    async fn a_stream_that_fails_before_any_text_falls_back() {
        let (primary, _) = streaming_candidate("primary", &[], Err(down));
        let (alternate, _) = streaming_candidate("alternate", &["from ", "alternate"], Ok("x"));
        let mut seen = String::new();
        let mut on_text = |text: &str| seen.push_str(text);

        first_answer(
            &breaker(),
            &[primary, alternate],
            &request(),
            Some(&mut on_text),
        )
        .await
        .unwrap();

        assert_eq!(seen, "from alternate");
    }

    #[tokio::test]
    async fn a_stream_that_fails_after_part_of_an_answer_does_not_start_a_second_one() {
        let (primary, _) = streaming_candidate("primary", &["half an ans"], Err(down));
        let (alternate, alternate_calls) = streaming_candidate("alternate", &["second"], Ok("x"));
        let mut seen = String::new();
        let mut on_text = |text: &str| seen.push_str(text);

        let error = first_answer(
            &breaker(),
            &[primary, alternate],
            &request(),
            Some(&mut on_text),
        )
        .await
        .unwrap_err();

        assert!(matches!(error, AdapterError::NetworkError(_)));
        assert_eq!(seen, "half an ans");
        assert_eq!(alternate_calls.load(Ordering::SeqCst), 0);
    }

    fn schema() -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }

    #[tokio::test]
    async fn structured_output_from_the_primary_is_the_only_call_made() {
        let (primary, _) = structured_candidate("primary", Ok(r#"{"tool": "echo"}"#));
        let (alternate, alternate_calls) = structured_candidate("alternate", Ok("{}"));

        let document = first_structured(&breaker(), &[primary, alternate], &request(), &schema())
            .await
            .unwrap();

        assert_eq!(document["document"], r#"{"tool": "echo"}"#);
        assert_eq!(document["schema"], schema());
        assert_eq!(alternate_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_adapter_that_does_not_support_structured_output_falls_back() {
        let (primary, _) = candidate("primary", Ok("prose, not asked for"));
        let (alternate, _) = structured_candidate("alternate", Ok("{}"));

        let document = first_structured(&breaker(), &[primary, alternate], &request(), &schema())
            .await
            .unwrap();

        assert_eq!(document["document"], "{}");
    }

    #[tokio::test]
    async fn when_every_adapter_fails_structured_output_the_error_names_them_all() {
        let (primary, _) = structured_candidate("primary", Err(down));
        let (alternate, _) = structured_candidate("alternate", Err(slow));

        let error = first_structured(&breaker(), &[primary, alternate], &request(), &schema())
            .await
            .unwrap_err();

        let AdapterError::AllAdaptersFailed(causes) = error else {
            panic!("expected AllAdaptersFailed, got {error:?}");
        };
        assert!(causes.contains("primary: network error: connection refused"));
        assert!(causes.contains("alternate: timeout after 300000ms"));
    }
}

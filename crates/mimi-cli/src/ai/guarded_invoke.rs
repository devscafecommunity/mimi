//! AI invocation behind the circuit breaker, with stand-in adapters (M3.3.3).

use mimi_core::{CircuitBreaker, CircuitBreakerSnapshot};
use tracing::warn;

use super::{
    adapter::{AiRequest, SharedAdapter},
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
    prompt: &str,
    system_context: Option<String>,
) -> AdapterResult<AiResponse> {
    let candidates = candidates(chain).await?;
    let request = AiRequest {
        prompt: prompt.to_string(),
        model: None,
        temperature: None,
        max_tokens: None,
        system_context,
    };
    first_answer(breaker, &candidates, &request).await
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

        let outcome = candidate.adapter.lock().await.invoke(request.clone()).await;
        if guarded {
            record(breaker, &outcome);
        }

        match outcome {
            Ok(response) => return Ok(response),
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

    /// Answers every call the same way and counts the calls.
    struct Scripted {
        reply: Result<&'static str, fn() -> AdapterError>,
        calls: Arc<AtomicUsize>,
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

        async fn health_check(&self) -> AdapterResult<()> {
            Ok(())
        }

        async fn cleanup(&self) -> AdapterResult<()> {
            Ok(())
        }

        fn adapter_name(&self) -> String {
            "scripted".to_string()
        }
    }

    fn candidate(
        label: &str,
        reply: Result<&'static str, fn() -> AdapterError>,
    ) -> (Candidate, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let adapter: SharedAdapter = Arc::new(Mutex::new(Scripted {
            reply,
            calls: Arc::clone(&calls),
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
        AiRequest {
            prompt: "ping".to_string(),
            model: None,
            temperature: None,
            max_tokens: None,
            system_context: None,
        }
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

        let response = first_answer(&breaker(), &[primary, alternate], &request())
            .await
            .unwrap();

        assert_eq!(response.content, "from primary");
        assert_eq!(alternate_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn the_next_adapter_answers_when_the_primary_fails() {
        let (primary, primary_calls) = candidate("primary", Err(down));
        let (alternate, _) = candidate("alternate", Ok("from alternate"));

        let response = first_answer(&breaker(), &[primary, alternate], &request())
            .await
            .unwrap();

        assert_eq!(response.content, "from alternate");
        assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn when_nobody_answers_the_error_names_every_adapter_and_its_cause() {
        let (primary, _) = candidate("ollama (http://localhost:11434)", Err(down));
        let (alternate, _) = candidate("gemini", Err(slow));

        let error = first_answer(&breaker(), &[primary, alternate], &request())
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

        let error = first_answer(&breaker(), &[primary], &request())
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

        let response = first_answer(&open, &[primary, alternate], &request())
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

        first_answer(&breaker, &[primary, alternate], &request())
            .await
            .unwrap();
        assert!(breaker.allow_request());

        let (primary, _) = candidate("primary", Err(down));
        let (alternate, _) = candidate("alternate", Ok("from alternate"));
        first_answer(&breaker, &[primary, alternate], &request())
            .await
            .unwrap();
        assert!(!breaker.allow_request());
    }
}

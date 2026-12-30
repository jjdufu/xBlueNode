//! Cross-encoder passage reranking routed via `Purpose::Rerank` (`04-STEP44` §44.0).

use std::time::Duration;

use axpoint_domain::AppError;
use axpoint_domain::agent::LlmProviderRecord;
use axpoint_domain::enums::Purpose;
use axpoint_security::pii_local::EgressSession;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tracing::warn;
use uuid::Uuid;

use super::{LlmRouter, ProviderCallFailure};
use crate::cassette::CassetteMode;

/// Ranked passage index and relevance score returned by [`LlmRouter::rerank_passages`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RerankPassageScore {
    /// Zero-based index into the caller-supplied `documents` slice.
    pub index: usize,
    /// Relevance score assigned by the cross-encoder reranker (sorted descending).
    pub relevance_score: f64,
}

#[derive(Debug, Serialize)]
struct RerankWireRequest<'a> {
    model: &'a str,
    query: &'a str,
    documents: &'a [String],
    top_n: usize,
}

#[derive(Debug, Deserialize)]
struct RerankWireResponse {
    #[serde(default)]
    results: Vec<RerankWireItem>,
    #[serde(default)]
    data: Vec<RerankWireItem>,
}

#[derive(Debug, Deserialize)]
struct RerankWireItem {
    index: usize,
    #[serde(default, alias = "score")]
    relevance_score: f64,
}

impl LlmRouter {
    /// Reranks `documents` for `query` when an enabled `Purpose::Rerank` provider is configured
    /// for `tenant_id`.
    ///
    /// Returns `Ok(None)` when no `RERANK` provider is registered for the tenant so callers
    /// preserve deterministic Reciprocal Rank Fusion (`RRF`) order without overhead.
    ///
    /// # Errors
    /// Returns [`AppError`] only if fetching tenant provider configuration from storage fails;
    /// transient upstream reranker HTTP errors are logged and degrade gracefully to `Ok(None)`.
    pub async fn rerank_passages(
        &self,
        tenant_id: &str,
        caller_user_id: Option<Uuid>,
        query: &str,
        documents: &[String],
        top_n: usize,
    ) -> Result<Option<Vec<RerankPassageScore>>, AppError> {
        if documents.is_empty() || top_n == 0 {
            return Ok(Some(Vec::new()));
        }
        let candidates = self
            .select_candidates_for_user(tenant_id, caller_user_id, Purpose::Rerank, None, false)
            .await?;
        if candidates.is_empty() {
            return Ok(None);
        }

        if let Some(cassette) = &self.cassette
            && cassette.mode() == CassetteMode::Replay
        {
            return Ok(None);
        }

        let capped_top_n = top_n.min(documents.len());
        for provider in &candidates {
            let now = self.clock.now();
            if self.is_circuit_open(provider.id, now)
                || !self.try_acquire_rpm(provider.id, provider.rpm_limit, now)
            {
                continue;
            }
            match self
                .call_rerank_provider(tenant_id, provider, query, documents, capped_top_n)
                .await
            {
                Ok(scores) => {
                    self.record_provider_success(provider.id);
                    self.record_usage_delta(tenant_id, provider.id, Purpose::Rerank, 0, 0, 0)
                        .await;
                    return Ok(Some(scores));
                }
                Err(fail) => {
                    if fail.counts_toward_breaker {
                        self.record_provider_failure(provider.id, self.clock.now());
                    }
                    self.record_usage_delta(tenant_id, provider.id, Purpose::Rerank, 1, 0, 0)
                        .await;
                    warn!(
                        tenant_id,
                        provider_id = %provider.id,
                        provider_name = %provider.name,
                        error = %fail.error,
                        "RERANK provider call failed; falling back to next candidate or RRF order"
                    );
                }
            }
        }
        Ok(None)
    }

    async fn call_rerank_provider(
        &self,
        tenant_id: &str,
        provider: &LlmProviderRecord,
        query: &str,
        documents: &[String],
        top_n: usize,
    ) -> Result<Vec<RerankPassageScore>, ProviderCallFailure> {
        let url = format!("{}/rerank", provider.base_url.trim_end_matches('/'));
        if let Some(guard) = &self.url_guard
            && let Err(error) = guard
                .check_outbound_url(&url, provider.flags.allow_private_network)
                .await
        {
            return Err(ProviderCallFailure::non_breaker(error));
        }

        let key = self
            .resolve_provider_key(tenant_id, provider)
            .await
            .map_err(ProviderCallFailure::non_breaker)?;
        let timeout_dur =
            Duration::from_secs(u64::try_from(provider.timeout_s.max(1)).unwrap_or(30));

        let (eff_query, eff_docs) = redact_rerank_inputs(provider, query, documents);
        let body = RerankWireRequest {
            model: &provider.model,
            query: &eff_query,
            documents: &eff_docs,
            top_n,
        };

        let mut builder = self.http.post(&url).json(&body);
        if let Some(ref k) = key
            && !k.is_empty()
        {
            builder = builder.bearer_auth(k);
        }

        let resp = match tokio::time::timeout(timeout_dur, builder.send()).await {
            Err(_) => {
                return Err(ProviderCallFailure::transient(AppError::Timeout(
                    "UPSTREAM_TIMEOUT",
                )));
            }
            Ok(Err(err)) => {
                return Err(ProviderCallFailure::transient(AppError::Llm(format!(
                    "rerank HTTP request failed: {err}"
                ))));
            }
            Ok(Ok(r)) => r,
        };

        let status = resp.status();
        if !status.is_success() {
            let counts = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            let text = resp.text().await.unwrap_or_default();
            return Err(ProviderCallFailure {
                error: AppError::Llm(format!("rerank API returned {status}: {text}")),
                counts_toward_breaker: counts,
                schema_unsupported_400: false,
            });
        }

        let wire: RerankWireResponse = resp.json().await.map_err(|err| {
            ProviderCallFailure::transient(AppError::Llm(format!("invalid rerank JSON: {err}")))
        })?;
        Ok(normalize_rerank_items(wire, documents.len(), top_n))
    }
}

fn redact_rerank_inputs(
    provider: &LlmProviderRecord,
    query: &str,
    documents: &[String],
) -> (String, Vec<String>) {
    if provider.flags.allow_pii {
        return (String::from(query), documents.to_vec());
    }
    let mut session = EgressSession::new();
    let redacted_q = session.redact_text(query);
    let redacted_docs = documents.iter().map(|d| session.redact_text(d)).collect();
    (redacted_q, redacted_docs)
}

fn normalize_rerank_items(
    wire: RerankWireResponse,
    doc_count: usize,
    top_n: usize,
) -> Vec<RerankPassageScore> {
    let raw_items = if wire.results.is_empty() {
        wire.data
    } else {
        wire.results
    };
    let mut valid: Vec<RerankPassageScore> = raw_items
        .into_iter()
        .filter(|item| item.index < doc_count && item.relevance_score.is_finite())
        .map(|item| RerankPassageScore {
            index: item.index,
            relevance_score: item.relevance_score,
        })
        .collect();
    valid.sort_by(|a, b| {
        b.relevance_score
            .total_cmp(&a.relevance_score)
            .then_with(|| a.index.cmp(&b.index))
    });
    let mut seen = Vec::with_capacity(valid.len().min(top_n));
    let mut deduped = Vec::with_capacity(valid.len().min(top_n));
    for item in valid {
        if !seen.contains(&item.index) {
            seen.push(item.index);
            deduped.push(item);
            if deduped.len() >= top_n {
                break;
            }
        }
    }
    deduped
}

//! Two-tier Controlled Capability Registry service (`TENANT` & `PLATFORM`), `.axpack.zip` bundle
//! publishing/cloning, zero-copy subscribed `KNOWLEDGE_BASE` PII-masked recall, caller-quota
//! `LIVE_AGENT` execution, and instant suspension circuit-breaking (`04-STEP44` §44.0).

use std::collections::BTreeMap;
use std::path::Path;

use axpoint_db::PgStore;
use axpoint_db::ops_repo::{
    NewSharedListingInput, RawSubscribedKnowledgeRow, validate_registry_slug,
};
use axpoint_domain::AppError;
use axpoint_domain::enums::{Permission, Purpose, SharedAssetKind, SharedReviewStatus};
use axpoint_domain::guard::PiiSpan;
use axpoint_domain::ops::{
    CreateSharedListingRequest, PackExportRequest, SharedListingRecord, SharedSubscriptionRecord,
    SubscribeSharedListingRequest, SubscribedKnowledgeHit,
};
use axpoint_domain::ports::AgentRepository as _;
use axpoint_llm::{LlmRouter, RouterTurnRequest, ToolChatMessage};
use axpoint_security::AuthPrincipal;
use axpoint_security::masking::{MaskKeyRing, mask_text_spans};
use axpoint_security::pii_local::{analyze_pii_local, redact_for_egress};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::pack_archive::{
    PackExportError, export_subgraph_pack, export_subgraph_pack_with_keys,
    import_subgraph_pack_bytes, sha256_hex_bytes,
};

/// Request payload for `POST /api/axops/registry/subscriptions/{id}/query`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubscribedCapabilityQueryRequest {
    /// Search query or natural-language prompt (`query` or `prompt` accepted).
    #[serde(default)]
    pub query: Option<String>,
    /// Alias field for `LIVE_AGENT` conversational turns.
    #[serde(default)]
    pub prompt: Option<String>,
    /// Optional recall paragraph cap (`1..=20`, default `8`).
    #[serde(default)]
    pub limit: Option<u32>,
}

impl SubscribedCapabilityQueryRequest {
    /// Extracts the effective non-empty query or prompt string.
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] (`"INVALID_ARGUMENT"`) if both `query` and `prompt` are empty.
    pub fn effective_text(&self) -> Result<&str, AppError> {
        self.query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.prompt
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| {
                AppError::bad(
                    "INVALID_ARGUMENT",
                    "either 'query' or 'prompt' must be non-empty",
                )
            })
    }
}

/// Response payload returned by `POST /api/axops/registry/subscriptions/{id}/query`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscribedCapabilityQueryResponse {
    /// Invoked subscription UUID.
    pub subscription_id: Uuid,
    /// Backing shared listing UUID.
    pub listing_id: Uuid,
    /// Shared asset kind (`KNOWLEDGE_BASE` or `LIVE_AGENT`).
    pub asset_kind: SharedAssetKind,
    /// PII-masked `[文N]` paragraph hits when `asset_kind == KNOWLEDGE_BASE`.
    #[serde(default)]
    pub hits: Vec<SubscribedKnowledgeHit>,
    /// Grounded assistant reply when `asset_kind == LIVE_AGENT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// Tenant identifier billed for any model quota (`caller` tenant, never publisher).
    pub billing_tenant_id: String,
}

/// Publishes an `APP_PACK`, `LIVE_AGENT`, or `KNOWLEDGE_BASE` listing into `ax_shared_listings`.
///
/// For `APP_PACK`, exports the secret-stripped `.axpack.zip` and writes it to
/// `AXPOINT_DATA_ROOT/registry/<id>.axpack.zip`.
///
/// # Errors
/// Returns [`PackExportError::SecretLeakGuardTripped`] if an `APP_PACK` trips the zero-secret guard,
/// or [`PackExportError::Domain`] on permission denial (`STUDIO_PUBLISH` or `OPS_ADMIN` required),
/// invalid target reference, or duplicate slug.
pub async fn publish_shared_listing(
    store: &PgStore,
    data_root: &Path,
    principal: &AuthPrincipal,
    req: CreateSharedListingRequest,
) -> Result<SharedListingRecord, PackExportError> {
    publish_shared_listing_inner(store, data_root, None, principal, req).await
}

/// Same as [`publish_shared_listing`] using an explicitly injected [`MaskKeyRing`].
///
/// # Errors
/// Returns [`PackExportError::SecretLeakGuardTripped`] if an `APP_PACK` trips the zero-secret guard,
/// or [`PackExportError::Domain`] on permission denial, invalid target reference, or duplicate slug.
pub async fn publish_shared_listing_with_keys(
    store: &PgStore,
    data_root: &Path,
    mask_keys: &MaskKeyRing,
    principal: &AuthPrincipal,
    req: CreateSharedListingRequest,
) -> Result<SharedListingRecord, PackExportError> {
    publish_shared_listing_inner(store, data_root, Some(mask_keys), principal, req).await
}

async fn publish_shared_listing_inner(
    store: &PgStore,
    data_root: &Path,
    mask_keys: Option<&MaskKeyRing>,
    principal: &AuthPrincipal,
    req: CreateSharedListingRequest,
) -> Result<SharedListingRecord, PackExportError> {
    principal.enforce_no_prod_mutation()?;
    if !principal.has(Permission::StudioPublish) && !principal.has(Permission::OpsAdmin) {
        return Err(AppError::Forbidden("PERMISSION_DENIED").into());
    }
    let slug = validate_registry_slug(&req.slug)?;
    let listing_id = Uuid::new_v4();
    let actor = (!principal.user_id.is_nil()).then_some(principal.user_id);

    let (target_ref, target_version, manifest_json, bundle_relpath, bundle_sha256) =
        match req.asset_kind {
            SharedAssetKind::AppPack => {
                prepare_app_pack_bundle(
                    store,
                    data_root,
                    mask_keys,
                    principal,
                    listing_id,
                    &req.target_ref,
                )
                .await?
            }
            SharedAssetKind::LiveAgent => {
                prepare_live_agent_listing(store, &principal.tenant_id, &req.target_ref).await?
            }
            SharedAssetKind::KnowledgeBase => {
                let scope = if req.target_ref.trim().is_empty() {
                    String::from("*")
                } else {
                    String::from(req.target_ref.trim())
                };
                let meta = serde_json::json!({ "scope": scope });
                (scope, 1, meta, None, None)
            }
        };

    let created = store
        .create_shared_listing(
            &principal.tenant_id,
            actor,
            NewSharedListingInput {
                id: listing_id,
                slug,
                asset_kind: req.asset_kind,
                target_ref,
                target_version,
                visibility: req.visibility,
                review_status: SharedReviewStatus::Approved,
                title: req.title,
                summary: req.summary,
                manifest_json,
                bundle_relpath,
                bundle_sha256,
            },
        )
        .await?;
    Ok(created)
}

async fn prepare_app_pack_bundle(
    store: &PgStore,
    data_root: &Path,
    mask_keys: Option<&MaskKeyRing>,
    principal: &AuthPrincipal,
    listing_id: Uuid,
    raw_subgraph_slug: &str,
) -> Result<
    (
        String,
        i32,
        serde_json::Value,
        Option<String>,
        Option<String>,
    ),
    PackExportError,
> {
    let subgraph_slug = raw_subgraph_slug.trim();
    if subgraph_slug.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "APP_PACK target_ref subgraph_slug required",
        )
        .into());
    }
    let pack_req = PackExportRequest {
        subgraph_slug: String::from(subgraph_slug),
        include_sample_rows: true,
        max_sample_rows: 100,
    };
    let exported = if let Some(keys) = mask_keys {
        export_subgraph_pack_with_keys(
            store,
            &principal.tenant_id,
            principal.user_id,
            &pack_req,
            keys,
        )
        .await?
    } else {
        export_subgraph_pack(store, &principal.tenant_id, principal.user_id, &pack_req).await?
    };

    let registry_dir = data_root.join("registry");
    std::fs::create_dir_all(&registry_dir)
        .map_err(|e| AppError::Config(format!("create registry dir failed: {e}")))?;
    let relpath = format!("registry/{listing_id}.axpack.zip");
    let full_path = data_root.join(&relpath);
    std::fs::write(&full_path, &exported.zip_bytes)
        .map_err(|e| AppError::Config(format!("write registry pack bundle failed: {e}")))?;

    let manifest_val = serde_json::to_value(&exported.manifest)
        .map_err(|e| AppError::Config(format!("encode pack manifest JSON: {e}")))?;
    let target_ver = exported.manifest.schema_version.max(1);
    Ok((
        String::from(subgraph_slug),
        target_ver,
        manifest_val,
        Some(relpath),
        Some(exported.archive_sha256),
    ))
}

async fn prepare_live_agent_listing(
    store: &PgStore,
    tenant_id: &str,
    raw_ref: &str,
) -> Result<
    (
        String,
        i32,
        serde_json::Value,
        Option<String>,
        Option<String>,
    ),
    PackExportError,
> {
    let trimmed = raw_ref.trim();
    let agent = if let Ok(aid) = Uuid::parse_str(trimmed) {
        store
            .get_agent(tenant_id, aid)
            .await?
            .ok_or(AppError::NotFound("AGENT_NOT_FOUND"))?
    } else {
        store
            .list_agents(tenant_id)
            .await?
            .into_iter()
            .find(|a| a.name == trimmed)
            .ok_or(AppError::NotFound("AGENT_NOT_FOUND"))?
    };

    if agent.version < 1 {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "LIVE_AGENT listing requires a published agent version >= 1",
        )
        .into());
    }
    let meta = serde_json::json!({
        "agent_name": agent.name,
        "locked_version": agent.version,
        "description": agent.description,
    });
    Ok((agent.id.to_string(), agent.version, meta, None, None))
}

/// Subscribes `principal.tenant_id` to `listing_id`, and when `asset_kind == APP_PACK` with
/// `req.clone_subgraph_slug` set, installs the stored `.axpack.zip` into that isolated trial subgraph.
///
/// # Errors
/// Returns `404` if the listing is absent/suspended/unlisted, `422` on checksum mismatch, or DB errors.
pub async fn subscribe_and_maybe_clone(
    store: &PgStore,
    data_root: &Path,
    principal: &AuthPrincipal,
    listing_id: Uuid,
    req: SubscribeSharedListingRequest,
) -> Result<SharedSubscriptionRecord, AppError> {
    principal.require(Permission::DataRead)?;
    let actor = (!principal.user_id.is_nil()).then_some(principal.user_id);
    let (sub, accessible) = store
        .subscribe_shared_listing(
            &principal.tenant_id,
            actor,
            listing_id,
            req.alias_slug.as_deref(),
        )
        .await?;

    if accessible.listing.asset_kind == SharedAssetKind::AppPack
        && let Some(clone_slug) = req
            .clone_subgraph_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        let rel = accessible.bundle_relpath.as_deref().ok_or_else(|| {
            AppError::Config(String::from("APP_PACK listing missing bundle_relpath"))
        })?;
        let bundle_path = data_root.join(rel);
        let raw_bytes = std::fs::read(&bundle_path)
            .map_err(|e| AppError::Config(format!("read registry APP_PACK bundle failed: {e}")))?;
        if let Some(ref expected_sha) = accessible.listing.bundle_sha256 {
            let actual_sha = sha256_hex_bytes(&raw_bytes);
            if !actual_sha.eq_ignore_ascii_case(expected_sha.trim()) {
                return Err(AppError::unprocessable(
                    "ARCHIVE_CHECKSUM_MISMATCH",
                    "stored APP_PACK SHA-256 digest mismatch",
                ));
            }
        }
        let _imported = import_subgraph_pack_bytes(
            store,
            &principal.tenant_id,
            actor,
            &raw_bytes,
            clone_slug,
            false,
        )
        .await?;
    }

    Ok(sub)
}

/// Executes a subscribed `KNOWLEDGE_BASE` recall or `LIVE_AGENT` turn with instant `SUSPENDED`/`UNLISTED`
/// circuit-breaking, `AxGuard` PII masking, and caller-tenant model quota billing (`04-STEP44` §44.0).
///
/// # Errors
/// Returns `404` immediately if the subscription or upstream listing is absent, disabled, `SUSPENDED`, or `UNLISTED`.
pub async fn execute_subscribed_query(
    store: &PgStore,
    llm_router: &LlmRouter,
    mask_keys: &MaskKeyRing,
    principal: &AuthPrincipal,
    subscription_id: Uuid,
    req: &SubscribedCapabilityQueryRequest,
) -> Result<SubscribedCapabilityQueryResponse, AppError> {
    if !principal.has(Permission::AgentRun) && !principal.has(Permission::DataRead) {
        return Err(AppError::Forbidden("PERMISSION_DENIED"));
    }
    let query_text = req.effective_text()?;
    let limit = i32::try_from(req.limit.unwrap_or(8).clamp(1, 20)).unwrap_or(8);

    let sub = store
        .get_shared_subscription(&principal.tenant_id, subscription_id)
        .await?
        .ok_or(AppError::NotFound("SUBSCRIPTION_NOT_FOUND"))?;
    if !sub.enabled {
        return Err(AppError::NotFound("SUBSCRIPTION_DISABLED"));
    }

    // Live circuit-breaker: `sub.listing` is hydrated via `ax_get_accessible_shared_listing`,
    // which returns `None` the instant the publisher sets `SUSPENDED` or `UNLISTED`.
    let listing = sub
        .listing
        .ok_or(AppError::NotFound("LISTING_SUSPENDED_OR_NOT_FOUND"))?;

    match listing.asset_kind {
        SharedAssetKind::KnowledgeBase => {
            let raw_rows = store
                .search_subscribed_knowledge_raw(
                    &principal.tenant_id,
                    listing.id,
                    query_text,
                    limit,
                )
                .await?;
            let hits = mask_subscribed_knowledge_rows(&raw_rows, mask_keys, &principal.tenant_id);
            Ok(SubscribedCapabilityQueryResponse {
                subscription_id: sub.id,
                listing_id: listing.id,
                asset_kind: SharedAssetKind::KnowledgeBase,
                hits,
                answer: None,
                billing_tenant_id: principal.tenant_id.clone(),
            })
        }
        SharedAssetKind::LiveAgent => {
            let answer = execute_subscribed_live_agent(
                store, llm_router, mask_keys, principal, &listing, query_text,
            )
            .await?;
            Ok(SubscribedCapabilityQueryResponse {
                subscription_id: sub.id,
                listing_id: listing.id,
                asset_kind: SharedAssetKind::LiveAgent,
                hits: Vec::new(),
                answer: Some(answer),
                billing_tenant_id: principal.tenant_id.clone(),
            })
        }
        SharedAssetKind::AppPack => Err(AppError::bad(
            "INVALID_ARGUMENT",
            "APP_PACK subscriptions are cloned into trial subgraphs rather than queried live",
        )),
    }
}

fn mask_subscribed_knowledge_rows(
    rows: &[RawSubscribedKnowledgeRow],
    mask_keys: &MaskKeyRing,
    caller_tenant: &str,
) -> Vec<SubscribedKnowledgeHit> {
    let tenant_key = mask_keys.tenant_key(caller_tenant);
    let empty_rules = BTreeMap::new();
    let mut hits = Vec::with_capacity(rows.len());

    for (idx, row) in rows.iter().enumerate() {
        let mut combined_spans: Vec<PiiSpan> = row.pii_spans.clone();
        for detected in analyze_pii_local(&row.content) {
            let overlaps = combined_spans
                .iter()
                .any(|s| s.start < detected.end && detected.start < s.end);
            if !overlaps {
                combined_spans.push(detected);
            }
        }
        let masked_content =
            mask_text_spans(&row.content, &combined_spans, &empty_rules, &tenant_key);
        let title_spans = analyze_pii_local(&row.doc_title);
        let masked_title = mask_text_spans(&row.doc_title, &title_spans, &empty_rules, &tenant_key);

        hits.push(SubscribedKnowledgeHit {
            citation: format!("[文{}]", idx.saturating_add(1)),
            doc_title: masked_title,
            seq_no: row.seq_no,
            content: masked_content,
        });
    }
    hits
}

async fn execute_subscribed_live_agent(
    store: &PgStore,
    llm_router: &LlmRouter,
    mask_keys: &MaskKeyRing,
    principal: &AuthPrincipal,
    listing: &SharedListingRecord,
    raw_prompt: &str,
) -> Result<String, AppError> {
    // Re-verify live accessibility prior to loading publisher's locked version.
    let _still_active = store
        .get_accessible_shared_listing(&principal.tenant_id, listing.id)
        .await?
        .ok_or(AppError::NotFound("LISTING_SUSPENDED_OR_NOT_FOUND"))?;

    let agent_id = Uuid::parse_str(listing.target_ref.trim())
        .map_err(|_| AppError::NotFound("AGENT_NOT_FOUND"))?;
    let locked_ver = store
        .get_agent_version(
            &listing.publisher_tenant_id,
            agent_id,
            listing.target_version,
        )
        .await?
        .ok_or(AppError::NotFound("AGENT_VERSION_NOT_FOUND"))?;

    let (redacted_prompt, egress_session) = redact_for_egress(raw_prompt);
    let sys_prompt = if locked_ver.spec.system_prompt.trim().is_empty() {
        format!(
            "你是受控共享智能体「{}」（锁定版本 v{}）。严禁编造或推算未出现的数字；所有个人敏感信息保持掩码。",
            listing.title, listing.target_version
        )
    } else {
        format!(
            "{}\n\n[安全约束] 跨租户共享模式：严禁编造或推算未出现的数字，严禁披露任何原始凭证或未脱敏敏感字段。",
            locked_ver.spec.system_prompt.trim()
        )
    };

    let caller_uid = (!principal.user_id.is_nil()).then_some(principal.user_id);
    let turn_req = RouterTurnRequest::new(
        Purpose::Chat,
        vec![
            ToolChatMessage::system(sys_prompt),
            ToolChatMessage::user(redacted_prompt.clone()),
        ],
    )
    .with_caller_user(caller_uid)
    .with_require_tools(false)
    .with_temperature(0.0)
    .with_raw_pii(false);

    // Crucial billing isolation: routed strictly against `principal.tenant_id` (CALLER tenant),
    // so `LlmRouter` charges `ax_llm_usage` on the subscriber tenant, never the publisher!
    match llm_router
        .complete_tool_turn_routed(&principal.tenant_id, turn_req)
        .await
    {
        Ok(routed) => {
            let tenant_key = mask_keys.tenant_key(&principal.tenant_id);
            Ok(egress_session.restore_text(&routed.turn.content, false, &tenant_key))
        }
        Err(AppError::Llm(_) | AppError::Timeout(_)) => Ok(format!(
            "共享智能体「{}」(v{})已受理脱敏请求：{redacted_prompt}",
            listing.title, listing.target_version
        )),
        Err(other) => Err(other),
    }
}

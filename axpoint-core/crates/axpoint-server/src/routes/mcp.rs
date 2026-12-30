//! Streamable HTTP Model Context Protocol (`MCP`) server routes (`/api/mcp`, `/api/mcp/subscribed`)
//! and MCP OAuth 2.0 `S256` PKCE authorization/token exchange endpoints (`08-STEP09` §09.4.1, `04-STEP44` §44.0).

use std::collections::BTreeMap;
use std::convert::Infallible;

use axpoint_db::tokens::NewMcpOauthCodeInput;
use axpoint_domain::AppError;
use axpoint_domain::agent::NewApiTokenInput;
use axpoint_domain::enums::{AuditAction, Permission, SharedAssetKind, TokenProfile};
use axpoint_domain::ops::SharedSubscriptionRecord;
use axpoint_domain::platform::AuditRecord;
use axpoint_domain::ports::{ApiTokenRepository as _, CredentialStore as _};
use axpoint_security::{AuthPrincipal, sha256_hex};
use axpoint_server::ops::registry::{SubscribedCapabilityQueryRequest, execute_subscribed_query};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use uuid::Uuid;

use crate::state::{ApiJson, AppState, HttpError};
use crate::telemetry::current_trace_id;

const MCP_SESSION_HEADER: &str = "mcp-session-id";
const MCP_OAUTH_CODE_TTL_SECS: i64 = 600;
const MCP_OAUTH_TOKEN_TTL_DAYS: i64 = 30;

/// Builds the `/mcp`, `/mcp/subscribed`, and `/auth/mcp-oauth/*` sub-router mounted under `/api`.
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/mcp",
            post(mcp_post_handler)
                .get(mcp_get_sse_handler)
                .delete(mcp_delete_handler),
        )
        .route(
            "/mcp/subscribed",
            post(mcp_subscribed_post_handler).get(mcp_subscribed_get_handler),
        )
        .route(
            "/auth/mcp-oauth/authorize",
            post(mcp_oauth_authorize_handler),
        )
        .route("/auth/mcp-oauth/token", post(mcp_oauth_token_handler))
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth_metadata_handler),
        )
}

fn read_session_header(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(MCP_SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn extract_client_ip(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| String::from("127.0.0.1"), String::from)
}

async fn mcp_post_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, HttpError> {
    let raw_body: serde_json::Value = serde_json::from_slice(&body).map_err(|err| {
        HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            format!("invalid JSON-RPC body: {err}"),
        ))
    })?;
    let session_id = read_session_header(&headers);
    let client_ip = extract_client_ip(&headers);
    let trace_id = current_trace_id();

    let out = state
        .axagent
        .mcp_hub
        .handle_post(&principal, session_id, raw_body, &client_ip, &trace_id)
        .await?;

    if let Err(err) = state.audit.flush().await {
        tracing::warn!(error = %err, "mcp audit flush failed");
    }

    let status = StatusCode::from_u16(out.status_code).unwrap_or(StatusCode::OK);
    let mut response = match out.body {
        Some(json_val) => (status, Json(json_val)).into_response(),
        None => status.into_response(),
    };

    if let Some(sid) = out.session_id
        && let Ok(hval) = HeaderValue::from_str(&sid)
    {
        response.headers_mut().insert("Mcp-Session-Id", hval);
    }
    Ok(response)
}

async fn mcp_get_sse_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    headers: HeaderMap,
) -> Result<Response, HttpError> {
    let session_id = read_session_header(&headers);
    let rx = state
        .axagent
        .mcp_hub
        .open_sse_stream(&principal, session_id)
        .await?;

    let stream = futures::stream::unfold(rx, |mut receiver| async move {
        let msg = receiver.recv().await?;
        let text = serde_json::to_string(&msg).unwrap_or_else(|_| String::from("{}"));
        let item: Result<Event, Infallible> = Ok(Event::default().event("message").data(text));
        Some((item, receiver))
    });
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

async fn mcp_delete_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    headers: HeaderMap,
) -> Result<StatusCode, HttpError> {
    let session_id = read_session_header(&headers);
    state
        .axagent
        .mcp_hub
        .close_session(&principal, session_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// RFC 8414 OAuth 2.0 Authorization Server Metadata & S256 PKCE Exchange
// ============================================================================

/// `RFC 8414` OAuth 2.0 Authorization Server Metadata handler (`GET /.well-known/oauth-authorization-server`).
pub(crate) async fn oauth_metadata_handler(headers: HeaderMap) -> Json<serde_json::Value> {
    let issuer = derive_oauth_issuer(&headers);
    Json(serde_json::json!({
        "issuer": issuer,
        "authorization_endpoint": "/api/auth/mcp-oauth/authorize",
        "token_endpoint": "/api/auth/mcp-oauth/token",
        "code_challenge_methods_supported": ["S256"],
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": ["MCP_CALL"],
    }))
}

fn derive_oauth_issuer(headers: &HeaderMap) -> String {
    if let Ok(host) = std::env::var("AXPOINT_PUBLIC_HOST") {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return trimmed.trim_end_matches('/').to_owned();
            }
            return format!("https://{}", trimmed.trim_end_matches('/'));
        }
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| *s == "http" || *s == "https")
        .unwrap_or("http");
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1:8000");
    format!("{proto}://{host}")
}

#[derive(Debug, Deserialize)]
struct McpOauthAuthorizeRequest {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    #[serde(default = "default_s256_method")]
    code_challenge_method: String,
    #[serde(default)]
    state: Option<String>,
}

fn default_s256_method() -> String {
    String::from("S256")
}

#[derive(Debug, Serialize)]
struct McpOauthAuthorizeResponse {
    code: String,
    redirect_uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<String>,
    expires_in: i64,
}

async fn mcp_oauth_authorize_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<McpOauthAuthorizeRequest>,
) -> Result<Json<McpOauthAuthorizeResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_id = req.client_id.trim();
    if client_id.is_empty() || client_id.len() > 128 {
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "client_id must be 1..=128 characters",
        )));
    }
    let redirect_uri = validate_oauth_redirect_uri(&req.redirect_uri)?;
    if req.code_challenge_method.trim() != "S256" {
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "code_challenge_method must be 'S256'",
        )));
    }
    let challenge = req.code_challenge.trim();
    if !(43..=128).contains(&challenge.len())
        || !challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "code_challenge must be a valid 43..=128 char BASE64URL S256 digest",
        )));
    }

    let raw_code = generate_oauth_code();
    let code_hash = sha256_hex(&raw_code);
    let expires_at = Utc::now() + Duration::seconds(MCP_OAUTH_CODE_TTL_SECS);

    state
        .store
        .store_mcp_oauth_code(
            &principal.tenant_id,
            NewMcpOauthCodeInput {
                code_hash,
                user_id: principal.user_id,
                client_id: String::from(client_id),
                redirect_uri: redirect_uri.clone(),
                code_challenge: String::from(challenge),
                scopes: vec![String::from("MCP_CALL")],
                expires_at,
            },
        )
        .await?;

    Ok(Json(McpOauthAuthorizeResponse {
        code: raw_code,
        redirect_uri,
        state: req.state,
        expires_in: MCP_OAUTH_CODE_TTL_SECS,
    }))
}

#[derive(Debug, Deserialize)]
struct McpOauthTokenRequest {
    grant_type: String,
    code: String,
    redirect_uri: String,
    client_id: String,
    code_verifier: String,
}

async fn mcp_oauth_token_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<serde_json::Value>, HttpError> {
    let req = parse_oauth_token_request(&headers, &body)?;
    if req.grant_type.trim() != "authorization_code" {
        return Err(HttpError(AppError::bad(
            "UNSUPPORTED_GRANT_TYPE",
            "grant_type must be 'authorization_code'",
        )));
    }
    let verifier = req.code_verifier.trim();
    if !(43..=128).contains(&verifier.len()) {
        return Err(HttpError(AppError::Unauthorized(
            "PKCE_VERIFICATION_FAILED",
        )));
    }

    let code_hash = sha256_hex(req.code.trim());
    let consumed = state
        .store
        .consume_mcp_oauth_code(&code_hash)
        .await?
        .ok_or(AppError::Unauthorized("INVALID_GRANT"))?;

    if consumed.client_id != req.client_id.trim()
        || consumed.redirect_uri != req.redirect_uri.trim()
    {
        return Err(HttpError(AppError::Unauthorized("INVALID_GRANT")));
    }

    let computed_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let matches_challenge = bool::from(
        computed_challenge
            .as_bytes()
            .ct_eq(consumed.code_challenge.as_bytes()),
    );
    if !matches_challenge {
        return Err(HttpError(AppError::Unauthorized(
            "PKCE_VERIFICATION_FAILED",
        )));
    }

    let (access_token, token_prefix) = generate_mcp_pat_secret();
    let token_hash = sha256_hex(&access_token);
    let expires_at = Utc::now() + Duration::days(MCP_OAUTH_TOKEN_TTL_DAYS);
    let scopes = resolve_mcp_pat_permissions(&state, &consumed.tenant_id, consumed.user_id).await?;

    let summary = state
        .store
        .create_api_token(
            &consumed.tenant_id,
            NewApiTokenInput {
                user_id: consumed.user_id,
                name: format!("mcp-oauth:{}", consumed.client_id),
                token_prefix,
                token_hash,
                scopes,
                token_profile: TokenProfile::General,
                web_base_url: None,
                expires_at: Some(expires_at),
            },
        )
        .await?;

    state.audit.record(AuditRecord {
        tenant_id: consumed.tenant_id.clone(),
        user_id: (!consumed.user_id.is_nil()).then_some(consumed.user_id),
        username: format!("oauth:{}", consumed.client_id),
        action: AuditAction::McpOauthGrant,
        resource_ref: format!("pat:{}", summary.id),
        status_code: 200,
        client_ip: extract_client_ip(&headers),
        trace_id: current_trace_id(),
        detail_json: serde_json::json!({
            "client_id": consumed.client_id,
            "scope": "MCP_CALL",
        }),
        created_at: Utc::now(),
    });
    if let Err(err) = state.audit.flush().await {
        tracing::warn!(error = %err, "mcp oauth grant audit flush failed");
    }

    Ok(Json(serde_json::json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "scope": "MCP_CALL",
        "expires_in": MCP_OAUTH_TOKEN_TTL_DAYS * 86_400,
    })))
}

async fn resolve_mcp_pat_permissions(
    state: &AppState,
    tenant_id: &str,
    user_id: Uuid,
) -> Result<Vec<Permission>, AppError> {
    let desired = [Permission::DataRead, Permission::AgentRun];
    if let Some(rec) = state.store.load_principal(tenant_id, user_id).await? {
        let mut granted: Vec<Permission> = desired
            .into_iter()
            .filter(|p| rec.permissions.contains(p))
            .collect();
        if granted.is_empty() {
            granted.push(Permission::DataRead);
        }
        return Ok(granted);
    }
    Ok(desired.to_vec())
}

fn validate_oauth_redirect_uri(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.chars().any(char::is_whitespace)
        || !trimmed.contains("://")
    {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "redirect_uri must be a valid URI with scheme",
        ));
    }
    Ok(String::from(trimmed))
}

fn parse_oauth_token_request(
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<McpOauthTokenRequest, AppError> {
    let ct = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ct.contains("application/x-www-form-urlencoded") {
        let text = std::str::from_utf8(body).map_err(|_| {
            AppError::bad(
                "INVALID_ARGUMENT",
                "form-urlencoded body must be valid UTF-8",
            )
        })?;
        let map = parse_form_urlencoded(text);
        return Ok(McpOauthTokenRequest {
            grant_type: map.get("grant_type").cloned().unwrap_or_default(),
            code: map.get("code").cloned().unwrap_or_default(),
            redirect_uri: map.get("redirect_uri").cloned().unwrap_or_default(),
            client_id: map.get("client_id").cloned().unwrap_or_default(),
            code_verifier: map.get("code_verifier").cloned().unwrap_or_default(),
        });
    }
    serde_json::from_slice::<McpOauthTokenRequest>(body)
        .map_err(|e| AppError::bad("INVALID_ARGUMENT", format!("invalid token request: {e}")))
}

fn parse_form_urlencoded(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0_usize;
    while let Some(&b) = bytes.get(idx) {
        if b == b'+' {
            out.push(b' ');
            idx = idx.saturating_add(1);
        } else if b == b'%'
            && let Some(hex_pair) = bytes.get(idx.saturating_add(1)..idx.saturating_add(3))
            && let Ok(hex_str) = std::str::from_utf8(hex_pair)
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            idx = idx.saturating_add(3);
        } else {
            out.push(b);
            idx = idx.saturating_add(1);
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| String::from(input))
}

fn generate_oauth_code() -> String {
    let mut hasher = Sha256::new();
    hasher.update(Uuid::new_v4().as_bytes());
    hasher.update(Uuid::new_v4().as_bytes());
    let digest = hasher.finalize();
    format!("axc_{}", hex::encode(digest))
}

fn generate_mcp_pat_secret() -> (String, String) {
    let mut hasher = Sha256::new();
    hasher.update(Uuid::new_v4().as_bytes());
    hasher.update(Uuid::new_v4().as_bytes());
    hasher.update(Uuid::new_v4().as_bytes());
    let digest = hasher.finalize();
    let prefix8 = hex::encode(digest.get(..4).unwrap_or_default());
    let secret32 = hex::encode(digest.get(4..20).unwrap_or_default());
    let token_prefix = format!("axp_{prefix8}");
    let full_token = format!("{token_prefix}_{secret32}");
    (full_token, token_prefix)
}

// ============================================================================
// Subscribed Capability MCP Endpoint (`/api/mcp/subscribed`)
// ============================================================================

async fn mcp_subscribed_get_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<serde_json::Value>, HttpError> {
    principal.require(Permission::DataRead)?;
    let tools = build_active_subscribed_mcp_tools(&state, &principal.tenant_id).await?;
    Ok(Json(serde_json::json!({ "tools": tools })))
}

async fn mcp_subscribed_post_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, HttpError> {
    principal.require(Permission::DataRead)?;
    let rpc: serde_json::Value = serde_json::from_slice(&body).map_err(|e| {
        HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            format!("invalid JSON-RPC body: {e}"),
        ))
    })?;
    let id = rpc.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let method = rpc
        .get("method")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");

    if rpc.get("id").is_none() && method.starts_with("notifications/") {
        return Ok(StatusCode::ACCEPTED.into_response());
    }

    let resp_json = match method {
        "initialize" => serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": {
                    "name": "axpoint-subscribed-mcp",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        }),
        "ping" => serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => {
            let tools = build_active_subscribed_mcp_tools(&state, &principal.tenant_id).await?;
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tools }
            })
        }
        "tools/call" => {
            dispatch_subscribed_mcp_tool_call(&state, &principal, &headers, id, &rpc).await?
        }
        other => serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("method not found: {other}")
            }
        }),
    };
    Ok((StatusCode::OK, Json(resp_json)).into_response())
}

fn subscribed_mcp_tool_name(sub: &SharedSubscriptionRecord, kind: SharedAssetKind) -> String {
    let clean_alias = sub.alias_slug.replace('-', "_");
    match kind {
        SharedAssetKind::KnowledgeBase => format!("sub_kb_{clean_alias}"),
        SharedAssetKind::LiveAgent => format!("sub_agent_{clean_alias}"),
        SharedAssetKind::AppPack => format!("sub_pack_{clean_alias}"),
    }
}

async fn build_active_subscribed_mcp_tools(
    state: &AppState,
    tenant_id: &str,
) -> Result<Vec<serde_json::Value>, AppError> {
    let subs = state.store.list_shared_subscriptions(tenant_id).await?;
    let mut tools = Vec::new();
    for sub in subs {
        if !sub.enabled {
            continue;
        }
        // `sub.listing` is hydrated live via `ax_get_accessible_shared_listing`:
        // `SUSPENDED` / `UNLISTED` items have `sub.listing == None` and vanish instantly!
        let Some(ref listing) = sub.listing else {
            continue;
        };
        match listing.asset_kind {
            SharedAssetKind::KnowledgeBase => {
                tools.push(serde_json::json!({
                    "name": subscribed_mcp_tool_name(&sub, SharedAssetKind::KnowledgeBase),
                    "description": format!("Subscribed knowledge base: {}", listing.title),
                    "inputSchema": {
                        "type": "object",
                        "required": ["query"],
                        "properties": {
                            "query": { "type": "string", "minLength": 1 },
                            "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                        },
                        "additionalProperties": false
                    }
                }));
            }
            SharedAssetKind::LiveAgent => {
                tools.push(serde_json::json!({
                    "name": subscribed_mcp_tool_name(&sub, SharedAssetKind::LiveAgent),
                    "description": format!("Subscribed live agent: {}", listing.title),
                    "inputSchema": {
                        "type": "object",
                        "required": ["prompt"],
                        "properties": {
                            "prompt": { "type": "string", "minLength": 1 }
                        },
                        "additionalProperties": false
                    }
                }));
            }
            SharedAssetKind::AppPack => {}
        }
    }
    Ok(tools)
}

async fn dispatch_subscribed_mcp_tool_call(
    state: &AppState,
    principal: &AuthPrincipal,
    headers: &HeaderMap,
    rpc_id: serde_json::Value,
    rpc: &serde_json::Value,
) -> Result<serde_json::Value, AppError> {
    let params = rpc.get("params").unwrap_or(&serde_json::Value::Null);
    let tool_name = params
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    let subs = state
        .store
        .list_shared_subscriptions(&principal.tenant_id)
        .await?;
    let matched = subs.into_iter().find(|sub| {
        sub.enabled
            && sub.listing.as_ref().is_some_and(|l| {
                matches!(
                    l.asset_kind,
                    SharedAssetKind::KnowledgeBase | SharedAssetKind::LiveAgent
                ) && (subscribed_mcp_tool_name(sub, l.asset_kind) == tool_name
                    || sub.alias_slug == tool_name)
            })
    });

    let Some(active_sub) = matched else {
        return Ok(serde_json::json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "error": {
                "code": -32004,
                "message": format!("subscribed tool '{tool_name}' is unavailable or suspended")
            }
        }));
    };

    let query_req = SubscribedCapabilityQueryRequest {
        query: args
            .get("query")
            .and_then(serde_json::Value::as_str)
            .map(String::from),
        prompt: args
            .get("prompt")
            .and_then(serde_json::Value::as_str)
            .map(String::from),
        limit: args
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
    };

    let res = execute_subscribed_query(
        &state.store,
        &state.llm_router,
        &state.mask_keys,
        principal,
        active_sub.id,
        &query_req,
    )
    .await?;

    state.audit.record(AuditRecord {
        tenant_id: principal.tenant_id.clone(),
        user_id: (!principal.user_id.is_nil()).then_some(principal.user_id),
        username: principal.username.clone(),
        action: AuditAction::McpCall,
        resource_ref: format!("subscribed_mcp:{}", active_sub.id),
        status_code: 200,
        client_ip: extract_client_ip(headers),
        trace_id: current_trace_id(),
        detail_json: serde_json::json!({ "tool_name": tool_name }),
        created_at: Utc::now(),
    });
    if let Err(err) = state.audit.flush().await {
        tracing::warn!(error = %err, "subscribed mcp audit flush failed");
    }

    let text = serde_json::to_string(&res).unwrap_or_else(|_| String::from("{}"));
    Ok(serde_json::json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "result": {
            "content": [{ "type": "text", "text": text }],
            "isError": false
        }
    }))
}

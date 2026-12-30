//! `AxOps` operations, deep health, retention, backups, industry templates,
//! demo scenarios, and delivery work-item routes (`/api/axops/*`, `12-STEP14` `§14.8`).

use axpoint_domain::AppError;
use axpoint_domain::axhub::PaginatedList;
use axpoint_domain::enums::{
    AuditAction, JobKind, Permission, RetentionTarget, SharedReviewStatus, SharedVisibility,
};
use axpoint_domain::ops::{
    BackupRecord, CreateBackupRequest, CreateSharedListingRequest, CreateWorkItemCommentRequest,
    CreateWorkItemRequest, DeepHealthReport, DemoLoadResponse, DemoScenario, ExtensionPackSummary,
    InstallTemplateRequest, OnboardingStatusResponse, OutboxStats, PackExportRequest,
    PackImportResponse, PatchWorkItemRequest, PlatformPulseResponse, PutExtensionPackStateRequest,
    PutRetentionPolicyRequest, RetentionPolicyRecord, SharedListingRecord,
    SharedSubscriptionRecord, ShowcaseLoadResponse, SubscribeSharedListingRequest,
    SystemInfoResponse, TemplateInstallRecord, TemplateManifest, TemplatePackDetail,
    TemplatePlanRequest, TemplatePreviewResponse, TemplateUninstallResponse,
    UpdateSharedListingStatusRequest, WorkItem, WorkItemDetail, WorkItemEvent, WorkItemListQuery,
};
use axpoint_domain::platform::{AuditRecord, JobListQuery, JobListResponse, JobRecord, NewJob};
use axpoint_domain::ports::{
    JobQueuePort as _, OnboardingAndPackagingPort as _, OpsRepository as _, StudioRepository as _,
};
use axpoint_security::AuthPrincipal;
use axpoint_server::ops::backup::BackupAuditContext;
use axpoint_server::ops::demo::ShowcaseLoadContext;
use axpoint_server::ops::pack_archive::{
    PackExportError, PackImportRequest, export_subgraph_pack_with_keys, import_subgraph_pack,
};
use axpoint_server::ops::packs::PackStateAuditContext;
use axpoint_server::ops::registry::{
    SubscribedCapabilityQueryRequest, SubscribedCapabilityQueryResponse, execute_subscribed_query,
    publish_shared_listing_with_keys, subscribe_and_maybe_clone,
};
use axpoint_server::ops::sdk_codegen::{
    TypedSdkCodeResponse, TypedSdkLanguage, generate_typed_sdk,
};
use axpoint_server::ops::templates::TemplateAuditContext;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE, HeaderValue};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::routes::auth::extract_client_ip;
use crate::state::{ApiJson, ApiPath, ApiQuery, AppState, HttpError};
use crate::telemetry::current_trace_id;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupsListQuery {
    limit: Option<u32>,
    cursor: Option<String>,
}

/// Builds the `/axops/*` sub-router mounted under `/api` (28 routes per `A4` §11).
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .merge(jobs_and_health_router())
        .merge(retention_and_backups_router())
        .merge(templates_and_demo_router())
        .merge(work_items_router())
        .merge(registry_and_sdk_router())
}

fn jobs_and_health_router() -> Router<AppState> {
    Router::new()
        .route("/axops/pulse", get(pulse_handler))
        .route("/axops/onboarding-status", get(onboarding_status_handler))
        .route("/axops/jobs", get(list_jobs_handler))
        .route("/axops/jobs/rollup-now", post(rollup_now_handler))
        .route("/axops/jobs/{id}", get(get_job_handler))
        .route("/axops/jobs/{id}/retry", post(retry_job_handler))
        .route("/axops/jobs/{id}/cancel", post(cancel_job_handler))
        .route("/axops/health/deep", get(deep_health_handler))
        .route("/axops/outbox/stats", get(outbox_stats_handler))
        .route("/axops/system/info", get(system_info_handler))
}

fn retention_and_backups_router() -> Router<AppState> {
    Router::new()
        .route("/axops/retention", get(list_retention_handler))
        .route("/axops/retention/run-now", post(retention_run_now_handler))
        .route("/axops/retention/{target}", put(put_retention_handler))
        .route(
            "/axops/backups",
            get(list_backups_handler).post(create_backup_handler),
        )
        .route("/axops/backups/{id}", get(get_backup_handler))
}

fn templates_and_demo_router() -> Router<AppState> {
    Router::new()
        .route("/axops/templates", get(list_templates_handler))
        .route("/axops/templates/export", post(export_pack_archive_handler))
        .route("/axops/templates/import", post(import_pack_archive_handler))
        .route(
            "/axops/templates/installs",
            get(list_template_installs_handler),
        )
        .route("/axops/templates/{pack_id}", get(get_template_handler))
        .route(
            "/axops/templates/{pack_id}/preview",
            get(preview_template_handler),
        )
        .route(
            "/axops/templates/{pack_id}/plan",
            post(plan_template_handler),
        )
        .route(
            "/axops/templates/{pack_id}/install",
            post(install_template_handler),
        )
        .route(
            "/axops/templates/installs/{id}/apply",
            post(apply_template_handler),
        )
        .route(
            "/axops/templates/installs/{id}/uninstall",
            post(uninstall_template_handler),
        )
        .route(
            "/axops/demo/showcase/load",
            post(load_showcase_demo_handler),
        )
        .route("/axops/demo/{scenario}/load", post(load_demo_handler))
        .route("/axops/packs", get(list_extension_packs_handler))
        .route(
            "/axops/packs/{pack_id}/state",
            put(put_extension_pack_state_handler),
        )
}

fn work_items_router() -> Router<AppState> {
    Router::new()
        .route(
            "/axops/work-items",
            get(list_work_items_handler).post(create_work_item_handler),
        )
        .route(
            "/axops/work-items/{id}",
            get(get_work_item_handler).patch(patch_work_item_handler),
        )
        .route(
            "/axops/work-items/{id}/comments",
            post(add_work_item_comment_handler),
        )
}

fn actor_opt(principal: &AuthPrincipal) -> Option<Uuid> {
    (!principal.user_id.is_nil()).then_some(principal.user_id)
}

fn parse_optional_json<T>(body: &Bytes) -> Result<T, HttpError>
where
    T: Default + DeserializeOwned,
{
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice::<T>(body)
        .map_err(|err| HttpError(AppError::bad("INVALID_ARGUMENT", err.to_string())))
}

async fn pulse_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<PlatformPulseResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    let resp = state
        .store
        .fetch_platform_pulse(&principal.tenant_id)
        .await?;
    Ok(Json(resp))
}

async fn list_jobs_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiQuery(query): ApiQuery<JobListQuery>,
) -> Result<Json<JobListResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    let resp = state.store.list_jobs(&principal.tenant_id, query).await?;
    Ok(Json(resp))
}

async fn get_job_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<JobRecord>, HttpError> {
    principal.require(Permission::DataRead)?;
    let job = state
        .store
        .get_job(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("JOB_NOT_FOUND"))?;
    Ok(Json(job))
}

async fn retry_job_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<JobRecord>, HttpError> {
    principal.require(Permission::OpsAdmin)?;
    let job = state
        .store
        .retry_job(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("JOB_NOT_FOUND"))?;
    Ok(Json(job))
}

async fn cancel_job_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<JobRecord>, HttpError> {
    principal.require(Permission::OpsAdmin)?;
    let job = state
        .store
        .cancel_job(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("JOB_NOT_FOUND"))?;
    Ok(Json(job))
}

async fn rollup_now_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<(StatusCode, Json<serde_json::Value>), HttpError> {
    principal.require(Permission::OpsAdmin)?;
    let job_id = state
        .store
        .enqueue(
            &principal.tenant_id,
            NewJob::new(JobKind::Rollup, serde_json::json!({ "trigger": "manual" })),
        )
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({ "job_id": job_id })),
    ))
}

async fn deep_health_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<DeepHealthReport>, HttpError> {
    principal.require(Permission::OpsAdmin)?;
    let report = Box::pin(state.ops.probe_deep_health(&principal.tenant_id)).await;
    Ok(Json(report))
}

async fn outbox_stats_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<OutboxStats>, HttpError> {
    principal.require(Permission::OpsAdmin)?;
    let outbox = state.store.query_outbox_stats(&principal.tenant_id).await?;
    Ok(Json(outbox))
}

async fn system_info_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<SystemInfoResponse>, HttpError> {
    principal.require(Permission::OpsAdmin)?;
    Ok(Json(state.ops.get_system_info(&principal.tenant_id)))
}

async fn list_retention_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<PaginatedList<RetentionPolicyRecord>>, HttpError> {
    principal.require(Permission::OpsAdmin)?;
    let items = state
        .store
        .list_retention_policies(&principal.tenant_id)
        .await?;
    Ok(Json(PaginatedList {
        items,
        next_cursor: None,
    }))
}

async fn put_retention_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(target): ApiPath<RetentionTarget>,
    ApiJson(req): ApiJson<PutRetentionPolicyRequest>,
) -> Result<Json<RetentionPolicyRecord>, HttpError> {
    principal.require(Permission::OpsAdmin)?;
    if req.keep_days <= 0 || req.keep_days > 36_500 {
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "keep_days must be in 1..=36500",
        )));
    }
    let updated = state
        .store
        .upsert_retention_policy(&principal.tenant_id, target, req.keep_days)
        .await?;
    Ok(Json(updated))
}

async fn retention_run_now_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<(StatusCode, Json<serde_json::Value>), HttpError> {
    principal.require(Permission::OpsAdmin)?;
    let job_id = state
        .store
        .enqueue(
            &principal.tenant_id,
            NewJob::new(
                JobKind::Retention,
                serde_json::json!({ "trigger": "manual" }),
            ),
        )
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({ "job_id": job_id })),
    ))
}

async fn list_backups_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiQuery(query): ApiQuery<BackupsListQuery>,
) -> Result<Json<PaginatedList<BackupRecord>>, HttpError> {
    let page = state
        .ops
        .list_backups(&principal, query.limit, query.cursor.as_deref())
        .await?;
    Ok(Json(page))
}

async fn create_backup_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    body: Bytes,
) -> Result<(StatusCode, Json<BackupRecord>), HttpError> {
    let req: CreateBackupRequest = parse_optional_json(&body)?;
    let client_ip = extract_client_ip(&headers);
    let trace_id = current_trace_id();
    let created = state
        .ops
        .trigger_backup(
            &principal,
            BackupAuditContext {
                client_ip: &client_ip,
                trace_id: &trace_id,
            },
            req,
        )
        .await?;
    Ok((StatusCode::ACCEPTED, Json(created)))
}

async fn get_backup_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<BackupRecord>, HttpError> {
    let rec = state.ops.get_backup(&principal, id).await?;
    Ok(Json(rec))
}

async fn list_templates_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<PaginatedList<TemplateManifest>>, HttpError> {
    principal.require(Permission::DataRead)?;
    Ok(Json(state.ops.list_templates()?))
}

async fn get_template_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(pack_id): ApiPath<String>,
) -> Result<Json<TemplatePackDetail>, HttpError> {
    principal.require(Permission::DataRead)?;
    Ok(Json(state.ops.get_template(&pack_id)?))
}

async fn onboarding_status_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<OnboardingStatusResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    let status = state
        .store
        .get_onboarding_status(&principal.tenant_id)
        .await?;
    Ok(Json(status))
}

async fn preview_template_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(pack_id): ApiPath<String>,
) -> Result<Json<TemplatePreviewResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    Ok(Json(state.ops.preview_template(&pack_id)?))
}

async fn install_template_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath(pack_id): ApiPath<String>,
    body: Bytes,
) -> Result<Json<TemplateInstallRecord>, HttpError> {
    principal.enforce_no_prod_mutation()?;
    principal.require(Permission::OpsAdmin)?;
    let req: InstallTemplateRequest = parse_optional_json(&body)?;
    let planned = state
        .ops
        .plan_template_install(
            &principal.tenant_id,
            actor_opt(&principal),
            &pack_id,
            Some(req.on_conflict),
        )
        .await?;
    if req.dry_run {
        return Ok(Json(planned));
    }
    let client_ip = extract_client_ip(&headers);
    let trace_id = current_trace_id();
    let installed = state
        .ops
        .apply_template_install(
            &principal,
            TemplateAuditContext {
                client_ip: &client_ip,
                trace_id: &trace_id,
            },
            planned.id,
        )
        .await?;
    Ok(Json(installed))
}

async fn list_template_installs_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<PaginatedList<TemplateInstallRecord>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let list = state
        .ops
        .list_template_installs(&principal.tenant_id)
        .await?;
    Ok(Json(list))
}

async fn plan_template_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(pack_id): ApiPath<String>,
    body: Bytes,
) -> Result<Json<TemplateInstallRecord>, HttpError> {
    principal.enforce_no_prod_mutation()?;
    principal.require(Permission::OpsAdmin)?;
    let req: TemplatePlanRequest = parse_optional_json(&body)?;
    let planned = state
        .ops
        .plan_template_install(
            &principal.tenant_id,
            actor_opt(&principal),
            &pack_id,
            req.on_conflict,
        )
        .await?;
    Ok(Json(planned))
}

async fn apply_template_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<TemplateInstallRecord>, HttpError> {
    principal.enforce_no_prod_mutation()?;
    principal.require(Permission::OpsAdmin)?;
    let client_ip = extract_client_ip(&headers);
    let trace_id = current_trace_id();
    let installed = state
        .ops
        .apply_template_install(
            &principal,
            TemplateAuditContext {
                client_ip: &client_ip,
                trace_id: &trace_id,
            },
            id,
        )
        .await?;
    Ok(Json(installed))
}

async fn uninstall_template_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<TemplateUninstallResponse>, HttpError> {
    principal.enforce_no_prod_mutation()?;
    principal.require(Permission::OpsAdmin)?;
    let res = state
        .ops
        .uninstall_template(&principal.tenant_id, actor_opt(&principal), id)
        .await?;
    Ok(Json(res))
}

async fn load_demo_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath(scenario): ApiPath<DemoScenario>,
) -> Result<Json<DemoLoadResponse>, HttpError> {
    principal.enforce_no_prod_mutation()?;
    principal.require(Permission::OpsAdmin)?;
    axpoint_server::ops::demo::ensure_demo_enabled()?;
    let client_ip = extract_client_ip(&headers);
    let trace_id = current_trace_id();
    let res = state
        .ops
        .load_demo_scenario(
            &principal,
            TemplateAuditContext {
                client_ip: &client_ip,
                trace_id: &trace_id,
            },
            scenario,
        )
        .await?;
    Ok(Json(res))
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .trim();
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn resolve_local_core_base_url(headers: &HeaderMap) -> String {
    if let Ok(bind_raw) = std::env::var("AXPOINT_BIND_ADDR")
        && let Ok(addr) = bind_raw.trim().parse::<std::net::SocketAddr>()
        && addr.port() != 0
    {
        return format!("http://127.0.0.1:{}", addr.port());
    }
    if let Ok(env_url) = std::env::var("CORE_BASE_URL") {
        let trimmed = env_url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return String::from(trimmed);
        }
    }
    if let Some(host_val) = headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some((_, port_str)) = host_val.rsplit_once(':')
            && let Ok(port) = port_str.parse::<u16>()
            && port != 0
        {
            return format!("http://127.0.0.1:{port}");
        }
        return format!("http://{host_val}");
    }
    String::from("http://127.0.0.1:9995")
}

async fn load_showcase_demo_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
) -> Result<Json<ShowcaseLoadResponse>, HttpError> {
    principal.enforce_no_prod_mutation()?;
    principal.require(Permission::OpsAdmin)?;
    axpoint_server::ops::demo::ensure_demo_enabled()?;
    let client_ip = extract_client_ip(&headers);
    let trace_id = current_trace_id();
    let core_base_url = resolve_local_core_base_url(&headers);
    let caller_token = extract_bearer_token(&headers);
    let res = state
        .ops
        .load_showcase_demo(
            &principal,
            ShowcaseLoadContext {
                client_ip: &client_ip,
                trace_id: &trace_id,
                core_base_url: &core_base_url,
                caller_bearer_token: caller_token,
            },
        )
        .await?;
    Ok(Json(res))
}

async fn list_work_items_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiQuery(query): ApiQuery<WorkItemListQuery>,
) -> Result<Json<PaginatedList<WorkItem>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let page = state
        .ops
        .list_work_items(&principal.tenant_id, query)
        .await?;
    Ok(Json(page))
}

async fn create_work_item_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<CreateWorkItemRequest>,
) -> Result<(StatusCode, Json<WorkItem>), HttpError> {
    principal.require(Permission::FlowRun)?;
    let created = state
        .ops
        .create_work_item(&principal.tenant_id, actor_opt(&principal), req)
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn get_work_item_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<WorkItemDetail>, HttpError> {
    principal.require(Permission::DataRead)?;
    let detail = state.ops.get_work_item(&principal.tenant_id, id).await?;
    Ok(Json(detail))
}

async fn patch_work_item_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<PatchWorkItemRequest>,
) -> Result<Json<WorkItem>, HttpError> {
    principal.require(Permission::FlowRun)?;
    let updated = state
        .ops
        .patch_work_item(&principal.tenant_id, id, actor_opt(&principal), req)
        .await?;
    Ok(Json(updated))
}

async fn add_work_item_comment_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<CreateWorkItemCommentRequest>,
) -> Result<(StatusCode, Json<WorkItemEvent>), HttpError> {
    principal.require(Permission::FlowRun)?;
    let ev = state
        .ops
        .add_work_item_comment(&principal.tenant_id, id, actor_opt(&principal), req)
        .await?;
    Ok((StatusCode::CREATED, Json(ev)))
}

async fn list_extension_packs_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<PaginatedList<ExtensionPackSummary>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let page = state.ops.list_extension_packs(&principal.tenant_id).await?;
    Ok(Json(page))
}

async fn put_extension_pack_state_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath(pack_id): ApiPath<String>,
    ApiJson(req): ApiJson<PutExtensionPackStateRequest>,
) -> Result<Json<ExtensionPackSummary>, HttpError> {
    principal.enforce_no_prod_mutation()?;
    principal.require(Permission::OpsAdmin)?;
    let client_ip = extract_client_ip(&headers);
    let trace_id = current_trace_id();
    let updated = state
        .ops
        .put_extension_pack_state(
            &principal,
            PackStateAuditContext {
                client_ip: &client_ip,
                trace_id: &trace_id,
            },
            &pack_id,
            req,
        )
        .await?;
    Ok(Json(updated))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryScopeQuery {
    #[serde(default)]
    scope: Option<SharedVisibility>,
}

#[derive(Debug, Serialize)]
struct ItemsEnvelope<T> {
    items: Vec<T>,
}

fn registry_and_sdk_router() -> Router<AppState> {
    Router::new()
        .route(
            "/axops/registry/listings",
            get(list_registry_listings_handler).post(publish_registry_listing_handler),
        )
        .route(
            "/axops/registry/listings/{id}/status",
            post(update_registry_listing_status_handler),
        )
        .route(
            "/axops/registry/listings/{id}/subscribe",
            post(subscribe_registry_listing_handler),
        )
        .route(
            "/axops/registry/subscriptions",
            get(list_registry_subscriptions_handler),
        )
        .route(
            "/axops/registry/subscriptions/{id}",
            delete(delete_registry_subscription_handler),
        )
        .route(
            "/axops/registry/subscriptions/{id}/query",
            post(query_registry_subscription_handler),
        )
        .route(
            "/xblue/subgraphs/{slug}/sdk/{lang}",
            get(download_typed_sdk_handler),
        )
}

async fn emit_axops_audit(
    state: &AppState,
    principal: &AuthPrincipal,
    headers: &HeaderMap,
    action: AuditAction,
    resource_ref: String,
    status_code: i32,
    detail_json: serde_json::Value,
) {
    state.audit.record(AuditRecord {
        tenant_id: principal.tenant_id.clone(),
        user_id: actor_opt(principal),
        username: principal.username.clone(),
        action,
        resource_ref,
        status_code,
        client_ip: extract_client_ip(headers),
        trace_id: current_trace_id(),
        detail_json,
        created_at: Utc::now(),
    });
    if let Err(err) = state.audit.flush().await {
        tracing::warn!(error = %err, "axops step44 audit flush failed");
    }
}

fn secret_leak_guard_http_response(detail: &str) -> Response {
    tracing::error!(reason = %detail, "SECRET_LEAK_GUARD_TRIPPED during .axpack.zip export");
    let body = serde_json::json!({
        "error_code": "SECRET_LEAK_GUARD_TRIPPED",
        "message": "pack export aborted by zero-secret byte/JSON guard",
        "trace_id": current_trace_id(),
    });
    (StatusCode::INTERNAL_SERVER_ERROR, Json(body)).into_response()
}

async fn export_pack_archive_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    body: Bytes,
) -> Result<Response, HttpError> {
    principal.require(Permission::OpsAdmin)?;
    let req: PackExportRequest = if body.iter().all(u8::is_ascii_whitespace) {
        PackExportRequest {
            subgraph_slug: String::from("main"),
            include_sample_rows: false,
            max_sample_rows: 200,
        }
    } else {
        serde_json::from_slice(&body)
            .map_err(|err| HttpError(AppError::bad("INVALID_ARGUMENT", err.to_string())))?
    };

    let exported = match export_subgraph_pack_with_keys(
        &state.store,
        &principal.tenant_id,
        principal.user_id,
        &req,
        &state.mask_keys,
    )
    .await
    {
        Ok(res) => res,
        Err(PackExportError::SecretLeakGuardTripped(msg)) => {
            return Ok(secret_leak_guard_http_response(&msg));
        }
        Err(PackExportError::Domain(err)) => return Err(HttpError(err)),
    };

    emit_axops_audit(
        &state,
        &principal,
        &headers,
        AuditAction::PackExport,
        format!("subgraph:{}", exported.manifest.subgraph_slug),
        200,
        serde_json::json!({
            "filename": exported.filename,
            "sha256": exported.archive_sha256,
            "files_count": exported.manifest.files.len(),
        }),
    )
    .await;

    let cd_raw = format!("attachment; filename=\"{}\"", exported.filename);
    let cd_val = HeaderValue::from_str(&cd_raw)
        .map_err(|e| AppError::Config(format!("invalid Content-Disposition header: {e}")))?;
    let mut resp = (StatusCode::OK, exported.zip_bytes).into_response();
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    resp.headers_mut().insert(CONTENT_DISPOSITION, cd_val);
    Ok(resp)
}

async fn import_pack_archive_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<PackImportRequest>,
) -> Result<Json<PackImportResponse>, HttpError> {
    principal.enforce_no_prod_mutation()?;
    principal.require(Permission::OpsAdmin)?;
    let outcome = import_subgraph_pack(
        &state.store,
        &principal.tenant_id,
        actor_opt(&principal),
        &req,
    )
    .await?;

    emit_axops_audit(
        &state,
        &principal,
        &headers,
        AuditAction::PackImport,
        format!("subgraph:{}", outcome.target_subgraph_slug),
        200,
        serde_json::json!({
            "dry_run": outcome.dry_run,
            "source_subgraph": outcome.manifest.subgraph_slug,
            "node_types_count": outcome.node_types_count,
        }),
    )
    .await;
    Ok(Json(outcome))
}

async fn list_registry_listings_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiQuery(query): ApiQuery<RegistryScopeQuery>,
) -> Result<Json<ItemsEnvelope<SharedListingRecord>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let scope = query.scope.unwrap_or(SharedVisibility::Tenant);
    let items = state
        .store
        .list_shared_listings(&principal.tenant_id, scope)
        .await?;
    Ok(Json(ItemsEnvelope { items }))
}

async fn publish_registry_listing_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<CreateSharedListingRequest>,
) -> Result<Response, HttpError> {
    let created = match publish_shared_listing_with_keys(
        &state.store,
        &state.data_root,
        &state.mask_keys,
        &principal,
        req,
    )
    .await
    {
        Ok(rec) => rec,
        Err(PackExportError::SecretLeakGuardTripped(msg)) => {
            return Ok(secret_leak_guard_http_response(&msg));
        }
        Err(PackExportError::Domain(err)) => return Err(HttpError(err)),
    };

    emit_axops_audit(
        &state,
        &principal,
        &headers,
        AuditAction::RegistryPublish,
        format!("listing:{}", created.id),
        201,
        serde_json::json!({
            "slug": created.slug,
            "asset_kind": created.asset_kind,
            "visibility": created.visibility,
        }),
    )
    .await;
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

async fn update_registry_listing_status_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<UpdateSharedListingStatusRequest>,
) -> Result<Json<SharedListingRecord>, HttpError> {
    principal.enforce_no_prod_mutation()?;
    principal.require(Permission::OpsAdmin)?;
    let updated = state
        .store
        .update_shared_listing_status(
            &principal.tenant_id,
            id,
            actor_opt(&principal),
            req.review_status,
        )
        .await?
        .ok_or(AppError::NotFound("LISTING_NOT_FOUND"))?;

    let audit_action = match req.review_status {
        SharedReviewStatus::Suspended | SharedReviewStatus::Unlisted => AuditAction::RegistryRevoke,
        SharedReviewStatus::Approved | SharedReviewStatus::PendingReview => {
            AuditAction::RegistryPublish
        }
    };
    emit_axops_audit(
        &state,
        &principal,
        &headers,
        audit_action,
        format!("listing:{id}"),
        200,
        serde_json::json!({ "review_status": updated.review_status }),
    )
    .await;
    Ok(Json(updated))
}

async fn list_registry_subscriptions_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<ItemsEnvelope<SharedSubscriptionRecord>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let items = state
        .store
        .list_shared_subscriptions(&principal.tenant_id)
        .await?;
    Ok(Json(ItemsEnvelope { items }))
}

async fn subscribe_registry_listing_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    body: Bytes,
) -> Result<Json<SharedSubscriptionRecord>, HttpError> {
    let req: SubscribeSharedListingRequest = parse_optional_json(&body)?;
    let clone_slug = req.clone_subgraph_slug.clone();
    let sub =
        subscribe_and_maybe_clone(&state.store, &state.data_root, &principal, id, req).await?;

    emit_axops_audit(
        &state,
        &principal,
        &headers,
        AuditAction::RegistrySubscribe,
        format!("subscription:{}", sub.id),
        200,
        serde_json::json!({
            "listing_id": id,
            "alias_slug": sub.alias_slug,
            "clone_subgraph_slug": clone_slug,
        }),
    )
    .await;
    Ok(Json(sub))
}

async fn delete_registry_subscription_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<serde_json::Value>, HttpError> {
    principal.require(Permission::DataRead)?;
    let deleted = state
        .store
        .delete_shared_subscription(&principal.tenant_id, id)
        .await?;
    if !deleted {
        return Err(HttpError(AppError::NotFound("SUBSCRIPTION_NOT_FOUND")));
    }

    emit_axops_audit(
        &state,
        &principal,
        &headers,
        AuditAction::RegistryRevoke,
        format!("subscription:{id}"),
        200,
        serde_json::json!({ "deleted": true }),
    )
    .await;
    Ok(Json(serde_json::json!({ "deleted": true })))
}

async fn query_registry_subscription_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<SubscribedCapabilityQueryRequest>,
) -> Result<Json<SubscribedCapabilityQueryResponse>, HttpError> {
    let resp = execute_subscribed_query(
        &state.store,
        &state.llm_router,
        &state.mask_keys,
        &principal,
        id,
        &req,
    )
    .await?;
    Ok(Json(resp))
}

async fn download_typed_sdk_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath((slug, lang_raw)): ApiPath<(String, String)>,
) -> Result<Json<TypedSdkCodeResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    let lang = TypedSdkLanguage::parse_lang(&lang_raw)?;
    let trimmed_slug = slug.trim();
    if trimmed_slug.is_empty() {
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "subgraph slug cannot be empty",
        )));
    }
    if trimmed_slug != "main" {
        let subgraphs = state.store.list_subgraphs(&principal.tenant_id).await?;
        if !subgraphs.iter().any(|sg| sg.slug == trimmed_slug) {
            return Err(HttpError(AppError::NotFound("SUBGRAPH_NOT_FOUND")));
        }
    }

    let published = state
        .store
        .get_published_schema(&principal.tenant_id, trimmed_slug)
        .await?;
    let doc = if published.version > 0 || !published.doc.node_types.is_empty() {
        published.doc
    } else {
        state
            .store
            .list_drafts(&principal.tenant_id, trimmed_slug, None)
            .await?
            .into_iter()
            .next()
            .map(|d| d.schema_doc)
            .unwrap_or(published.doc)
    };

    Ok(Json(generate_typed_sdk(trimmed_slug, &doc, lang)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn axops_templates_router_builds_without_param_conflict() {
        let _router = super::router();
    }
}

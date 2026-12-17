//! `AxAnalytics` OLAP SQL, pivot, semantic layer, saved queries, NL2SQL, and AI transform routes (`05-STEP04`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use axpoint_analytics::nl2sql::schema_link::SchemaLinkExtras;
use axpoint_analytics::{
    AskPipelineInput, CatalogDatasetEntry, LiveConnectionSpec, MetricExecuteOptions,
    PivotExecuteOptions, TenantCatalog, TenantDb, compile_ontology_join_edges,
    ensure_no_dependency_cycle, execute_metric_query, execute_multi_metric_query, execute_pivot,
    generate_transform_sql, guard_and_rewrite, preview_transform_sql, run_grounding_eval_suite,
    validate_corrected_sql, validate_create_metric_request, validate_metric_def,
    validate_target_dataset_name,
};
use axpoint_domain::agent::{EndpointListQuery, EndpointSpec};
use axpoint_domain::analytics::{
    AnalyticsCatalogResponse, AnalyticsPrincipal, ApplyTransformResponse, AskContext,
    AskFeedbackRequest, AskIntent, AskRequest, AskResponse, AskTurnRecord, AxqlCompilePlan,
    AxqlQueryRequest, AxqlQueryResponse, CatalogDatasetNode, CreateMetricRequest,
    CreateSavedQueryRequest, CreateTransformDraftRequest, ExplainResult, FewShotTurn,
    ForecastRunRecord, ForecastRunRequest, ForecastRunResponse, GroundingEvalRunRecord,
    GroundingEvalRunResponse, LiveConnectionNode, MetricDef, MetricQuery, MetricQueryResult,
    MultiMetricQuery, NewAskTurnInput, NewQueryHistoryEntry, NewScoreModelInput,
    NewTransformDraftInput, PivotResult, PivotSpec, PlatformViewNode, PromoteScoreModelResponse,
    QueryColumn, QueryHistoryEntry, QueryHistoryKind, QueryHistoryListQuery, QueryHistoryStatus,
    QueryRequest, QueryResult, RunSavedQueryRequest, SavedQuery, SavedQueryKind,
    ScoreModelListQuery, ScoreModelRecord, TransformDraft, TransformDraftStatus,
    UpdateMetricRequest, UpdateSavedQueryRequest, UpdateTransformDraftRequest,
};
use axpoint_domain::axhub::{
    CreateDatasetRequest, Dataset, DatasetListQuery, DatasetStatus, PaginatedList, SchemaPolicy,
};
use axpoint_domain::enums::{
    AuditAction, DataType, EndpointKind, Environment, ForecastModelKind, Permission, PiiCategory,
    SourceKind, SyncMode,
};
use axpoint_domain::guard::GrantResourceKind;
use axpoint_domain::platform::AuditRecord;
use axpoint_domain::ports::{
    AgentRepository as _, AnalyticsQueryPort, AnalyticsRepository as _, ConnectionRepository as _,
    DatasetRepository as _, FlowRepository as _, GuardRepository as _, SidecarPort,
    StudioRepository as _,
};
use axpoint_domain::studio::SchemaDoc;
use axpoint_domain::{AppError, ChatQueryScope};
use axpoint_security::AuthPrincipal;
use axum::extract::State;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use uuid::Uuid;

use crate::state::{ApiJson, ApiPath, ApiQuery, AppState, HttpError};
use crate::telemetry::current_trace_id;

/// Builds the `/analytics/*` sub-router mounted under `/api`.
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/analytics/catalog", get(get_catalog_handler))
        .route("/analytics/sql/run", post(run_sql_handler))
        .route("/analytics/sql/explain", post(explain_sql_handler))
        .route("/analytics/axql/compile", post(compile_axql_handler))
        .route("/analytics/axql/run", post(run_axql_handler))
        .route("/analytics/pivot", post(run_pivot_handler))
        .route(
            "/analytics/metrics",
            get(list_metrics_handler).post(create_metric_handler),
        )
        .route(
            "/analytics/metrics/query-multi",
            post(query_multi_metrics_handler),
        )
        .route(
            "/analytics/metrics/{name}",
            get(get_metric_handler)
                .patch(update_metric_handler)
                .delete(delete_metric_handler),
        )
        .route(
            "/analytics/metrics/{name}/query",
            post(query_metric_handler),
        )
        .route(
            "/analytics/saved-queries",
            get(list_saved_queries_handler).post(create_saved_query_handler),
        )
        .route(
            "/analytics/saved-queries/{id}",
            get(get_saved_query_handler)
                .patch(update_saved_query_handler)
                .delete(delete_saved_query_handler),
        )
        .route(
            "/analytics/saved-queries/{id}/run",
            post(run_saved_query_handler),
        )
        .route("/analytics/ask", post(ask_data_handler))
        .route(
            "/analytics/ask/{turn_id}/feedback",
            post(submit_ask_feedback_handler),
        )
        .route(
            "/analytics/ask/sessions/{session_id}",
            get(get_ask_session_handler),
        )
        .route(
            "/analytics/transform/draft",
            post(create_transform_draft_handler),
        )
        .route(
            "/analytics/transform/{id}",
            patch(update_transform_draft_handler),
        )
        .route(
            "/analytics/transform/{id}/apply",
            post(apply_transform_draft_handler),
        )
        .route(
            "/analytics/transform/{id}/discard",
            post(discard_transform_draft_handler),
        )
        .route("/analytics/history", get(list_history_handler))
        .route(
            "/analytics/grounding-eval/run",
            post(run_grounding_eval_handler),
        )
        .route(
            "/analytics/grounding-eval/runs",
            get(list_grounding_eval_runs_handler),
        )
        .route(
            "/analytics/score-models",
            get(list_score_models_handler).post(register_score_model_handler),
        )
        .route("/analytics/score-models/{id}", get(get_score_model_handler))
        .route(
            "/analytics/score-models/{id}/promote",
            post(promote_score_model_handler),
        )
        .route("/analytics/forecast/run", post(run_forecast_handler))
        .route("/analytics/forecast/runs", get(list_forecast_runs_handler))
}

/// Loads all active datasets, column metadata, and live-query connection specs for `tenant_id`.
pub(crate) async fn load_tenant_catalog_and_live(
    state: &AppState,
    tenant_id: &str,
    has_live_permission: bool,
) -> Result<
    (
        TenantCatalog,
        Vec<Dataset>,
        Vec<CatalogDatasetNode>,
        Vec<LiveConnectionSpec>,
    ),
    AppError,
> {
    let mut all_datasets = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = state
            .store
            .list_datasets(
                tenant_id,
                DatasetListQuery {
                    limit: Some(500),
                    cursor,
                    ..DatasetListQuery::default()
                },
            )
            .await?;
        all_datasets.extend(page.items);
        if page.next_cursor.is_none() {
            break;
        }
        cursor = page.next_cursor;
    }

    let mut catalog = TenantCatalog::new(tenant_id);
    catalog.has_live_permission = has_live_permission;
    let mut nodes = Vec::new();

    for ds in &all_datasets {
        if ds.status == DatasetStatus::Disabled {
            continue;
        }
        let col_metas = state.store.list_columns(tenant_id, ds.id).await?;
        let entry = CatalogDatasetEntry::from_dataset(ds, &col_metas);
        let mut sorted_cols: Vec<_> = entry.columns.values().cloned().collect();
        sorted_cols.sort_by(|a, b| {
            a.ordinal
                .cmp(&b.ordinal)
                .then_with(|| a.column_name.cmp(&b.column_name))
        });
        nodes.push(CatalogDatasetNode {
            id: entry.id,
            name: entry.name.clone(),
            display_name: entry.display_name.clone(),
            lake_table: entry.lake_table.clone(),
            schema_version: entry.schema_version,
            row_count: entry.row_count,
            columns: sorted_cols,
        });
        catalog.insert_dataset(entry);
    }

    let conns = state.store.list_connections(tenant_id).await?;
    let live_specs = LiveConnectionSpec::from_connections(&conns);
    for spec in &live_specs {
        catalog.insert_live_connection(&spec.name);
        catalog.register_live_connection_meta(spec.id, &spec.name, spec.default_schema_name());
    }

    populate_catalog_registered_views(state, tenant_id, Uuid::nil(), false, &mut catalog).await?;

    let published_schemas = load_published_tenant_schemas(state, tenant_id, &catalog).await;
    catalog.allowed_joins = compile_ontology_join_edges(&published_schemas);
    catalog.published_schemas = published_schemas;

    Ok((catalog, all_datasets, nodes, live_specs))
}

async fn populate_catalog_registered_views(
    state: &AppState,
    tenant_id: &str,
    caller_user_id: Uuid,
    include_all_saved: bool,
    catalog: &mut TenantCatalog,
) -> Result<(), AppError> {
    catalog.registered_views.clear();
    let data_apis = state.store.list_data_apis(tenant_id).await?;
    for api in data_apis {
        catalog.insert_registered_view(axpoint_analytics::RegisteredViewSpec {
            slug: api.slug,
            sql_template: api.sql_template,
            params_schema: api.params_schema,
            enabled: api.enabled,
        });
    }
    let saved_queries = state
        .store
        .list_saved_queries(tenant_id, caller_user_id, include_all_saved)
        .await?;
    for sq in saved_queries {
        if matches!(sq.kind, SavedQueryKind::Sql | SavedQueryKind::Ask)
            && let Some(sql_text) = sq.spec.get("sql").and_then(serde_json::Value::as_str)
            && catalog.registered_view(&sq.name).is_none()
        {
            catalog.insert_registered_view(axpoint_analytics::RegisteredViewSpec {
                slug: sq.name,
                sql_template: String::from(sql_text),
                params_schema: sq.parameters,
                enabled: true,
            });
        }
    }
    Ok(())
}

fn normalize_schema_doc_mappings(doc: &mut SchemaDoc, catalog: &TenantCatalog) {
    for m in &mut doc.mappings {
        if m.source_mode == axpoint_domain::enums::MappingSourceMode::LakeDataset
            && let Ok(ds_uuid) = Uuid::parse_str(m.dataset.trim())
            && let Some(entry) = catalog.dataset_by_id(ds_uuid)
        {
            m.dataset.clone_from(&entry.name);
        }
    }
}

async fn load_published_tenant_schemas(
    state: &AppState,
    tenant_id: &str,
    catalog: &TenantCatalog,
) -> Vec<SchemaDoc> {
    let mut slugs = vec![String::from("main")];
    if let Ok(subs) = state.store.list_subgraphs(tenant_id).await {
        for sg in subs {
            if !slugs.iter().any(|s| s == &sg.slug) {
                slugs.push(sg.slug);
            }
        }
    }
    let mut out = Vec::new();
    for slug in &slugs {
        if let Some(doc) = load_single_published_schema(state, tenant_id, slug, catalog).await {
            out.push(doc);
        }
    }
    out
}

pub(crate) async fn load_single_published_schema(
    state: &AppState,
    tenant_id: &str,
    slug: &str,
    catalog: &TenantCatalog,
) -> Option<SchemaDoc> {
    let resp = state
        .store
        .get_published_schema(tenant_id, slug)
        .await
        .ok()?;
    let mut doc = resp.doc;
    normalize_schema_doc_mappings(&mut doc, catalog);
    (!doc.node_types.is_empty() || !doc.mappings.is_empty()).then_some(doc)
}

/// Acquires or initializes the hardened `TenantDb` session for `tenant_id` with a fresh catalog.
pub(crate) async fn acquire_tenant_session(
    state: &AppState,
    tenant_id: &str,
    has_live_permission: bool,
) -> Result<(Arc<TenantDb>, TenantCatalog), AppError> {
    let (session, snap, _) =
        acquire_tenant_session_with_datasets(state, tenant_id, has_live_permission).await?;
    Ok((session, snap))
}

pub(crate) async fn acquire_tenant_session_with_datasets(
    state: &AppState,
    tenant_id: &str,
    has_live_permission: bool,
) -> Result<(Arc<TenantDb>, TenantCatalog, Vec<Dataset>), AppError> {
    let (catalog, all_datasets, _, live_specs) =
        load_tenant_catalog_and_live(state, tenant_id, has_live_permission).await?;
    let session = state
        .analytics_pool
        .get_or_try_init(tenant_id, catalog, &live_specs)
        .await?;
    let mut snap = session.catalog();
    snap.has_live_permission = has_live_permission;
    Ok((session, snap, all_datasets))
}

/// Refreshes the cached `TenantCatalog` inside `SessionPool` if `tenant_id` has an active session.
pub(crate) async fn refresh_cached_tenant_catalog(state: &AppState, tenant_id: &str) {
    if state.analytics_pool.get_cached(tenant_id).await.is_some()
        && let Ok((catalog, _, _, _)) = load_tenant_catalog_and_live(state, tenant_id, false).await
    {
        let _ = state
            .analytics_pool
            .refresh_catalog(tenant_id, catalog)
            .await;
    }
}

fn build_platform_view_nodes() -> Vec<PlatformViewNode> {
    let col = |name: &str, data_type: DataType| QueryColumn {
        name: String::from(name),
        data_type,
        pii_category: PiiCategory::None,
        masked: false,
    };
    vec![
        PlatformViewNode {
            name: String::from("ax.nodes"),
            description: String::from("业务图谱节点只读联邦视图"),
            columns: vec![
                col("id", DataType::String),
                col("type_name", DataType::String),
                col("node_key", DataType::String),
                col("title", DataType::String),
                col("status", DataType::String),
                col("props", DataType::Json),
                col("metrics", DataType::Json),
                col("tags", DataType::List),
                col("updated_at", DataType::Timestamp),
            ],
        },
        PlatformViewNode {
            name: String::from("ax.links"),
            description: String::from("业务图谱关系边只读联邦视图"),
            columns: vec![
                col("id", DataType::String),
                col("link_type", DataType::String),
                col("from_id", DataType::String),
                col("to_id", DataType::String),
                col("weight", DataType::Float64),
                col("props", DataType::Json),
                col("metrics", DataType::Json),
                col("created_at", DataType::Timestamp),
                col("updated_at", DataType::Timestamp),
            ],
        },
        PlatformViewNode {
            name: String::from("ax.metric_points"),
            description: String::from("节点时序指标明细只读联邦视图"),
            columns: vec![
                col("node_id", DataType::String),
                col("metric", DataType::String),
                col("ts", DataType::Timestamp),
                col("value", DataType::Float64),
                col("labels", DataType::Json),
            ],
        },
        PlatformViewNode {
            name: String::from("ax.metric_rollups"),
            description: String::from("节点时序预聚合只读联邦视图"),
            columns: vec![
                col("node_id", DataType::String),
                col("metric", DataType::String),
                col("grain", DataType::String),
                col("bucket", DataType::Timestamp),
                col("cnt", DataType::Int64),
                col("sum_val", DataType::Float64),
                col("min_val", DataType::Float64),
                col("max_val", DataType::Float64),
                col("last_val", DataType::Float64),
            ],
        },
    ]
}

fn error_http_status_i32(err: &AppError) -> i32 {
    match err {
        AppError::BadRequest { .. } => 400,
        AppError::Unauthorized(_) => 401,
        AppError::Forbidden(_) => 403,
        AppError::NotFound(_) => 404,
        AppError::Conflict(_) => 409,
        AppError::PayloadTooLarge(_) => 413,
        AppError::Unsupported(_) => 415,
        AppError::Unprocessable { .. } | AppError::UnprocessableDetails { .. } => 422,
        AppError::RateLimited => 429,
        AppError::Timeout(_) => 504,
        AppError::Config(_) | AppError::Database(_) => 500,
        AppError::Llm(_) | AppError::Parser(_) | AppError::Upstream(_) => 502,
    }
}

fn classify_history_status(err: &AppError) -> QueryHistoryStatus {
    if matches!(
        err.error_code(),
        "SQL_REJECTED" | "JOIN_PATH_UNGROUNDED" | "AXQL_UNMAPPED_SYMBOL"
    ) || matches!(err, AppError::Forbidden(_))
    {
        QueryHistoryStatus::Rejected
    } else if matches!(err, AppError::Timeout(_)) {
        QueryHistoryStatus::Timeout
    } else {
        QueryHistoryStatus::Failed
    }
}

#[derive(Clone)]
struct CallerCtx<'a> {
    tenant_id: &'a str,
    user_id: Uuid,
    username: &'a str,
    has_live: bool,
    has_pii_raw: bool,
    has_data_admin: bool,
    client_ip: String,
    auth: Option<&'a AuthPrincipal>,
    analytics: Option<&'a AnalyticsPrincipal>,
}

impl<'a> CallerCtx<'a> {
    fn from_auth(p: &'a AuthPrincipal) -> Self {
        Self::from_auth_with_ip(p, String::from("127.0.0.1"))
    }

    fn from_auth_with_ip(p: &'a AuthPrincipal, client_ip: String) -> Self {
        Self {
            tenant_id: &p.tenant_id,
            user_id: p.user_id,
            username: &p.username,
            has_live: p.has(Permission::DataSync),
            has_pii_raw: p.has(Permission::PiiRawRead),
            has_data_admin: p.has(Permission::DataAdmin),
            client_ip,
            auth: Some(p),
            analytics: None,
        }
    }

    fn from_analytics(p: &'a AnalyticsPrincipal) -> Self {
        Self {
            tenant_id: &p.tenant_id,
            user_id: p.user_id,
            username: &p.username,
            has_live: p.has_permission(Permission::DataSync),
            has_pii_raw: p.has_permission(Permission::PiiRawRead),
            has_data_admin: p.has_permission(Permission::DataAdmin),
            client_ip: String::from("127.0.0.1"),
            auth: None,
            analytics: Some(p),
        }
    }
}

async fn build_caller_policy(
    state: &AppState,
    caller: &CallerCtx<'_>,
    reveal_pii: bool,
) -> Result<axpoint_domain::guard::PolicyContext, AppError> {
    build_caller_policy_for_subgraph(state, caller, "main", reveal_pii).await
}

async fn build_caller_policy_for_subgraph(
    state: &AppState,
    caller: &CallerCtx<'_>,
    subgraph_slug: &str,
    reveal_pii: bool,
) -> Result<axpoint_domain::guard::PolicyContext, AppError> {
    let resolved_owned;
    let auth_ref: &AuthPrincipal = if let Some(auth) = caller.auth {
        auth
    } else if let Some(ap) = caller.analytics {
        resolved_owned = crate::agent_bridge::resolve_auth_principal(state, ap).await?;
        &resolved_owned
    } else {
        return Err(AppError::Unauthorized("TOKEN_INVALID"));
    };

    let profile =
        axpoint_server::policy::load_effective_guard_profile(&state.store, auth_ref).await?;
    let has_global_pii_raw = profile.permissions.contains(&Permission::PiiRawRead);

    if reveal_pii && !has_global_pii_raw {
        match axpoint_server::policy::build_policy_context_for_subgraph(
            &state.store,
            &state.cedar,
            auth_ref,
            subgraph_slug,
            true,
            &caller.client_ip,
        )
        .await
        {
            Ok(mut pol) => {
                let _edge_exempt = state
                    .store
                    .enrich_policy_context_with_edge_types(
                        caller.tenant_id,
                        subgraph_slug,
                        &profile,
                        true,
                        &mut pol,
                    )
                    .await?;
                Ok(pol)
            }
            Err(AppError::Forbidden("PERMISSION_DENIED")) => {
                let mut pol = axpoint_server::policy::build_policy_context_for_subgraph(
                    &state.store,
                    &state.cedar,
                    auth_ref,
                    subgraph_slug,
                    false,
                    &caller.client_ip,
                )
                .await?;
                let edge_exempt = state
                    .store
                    .enrich_policy_context_with_edge_types(
                        caller.tenant_id,
                        subgraph_slug,
                        &profile,
                        true,
                        &mut pol,
                    )
                    .await?;
                if !edge_exempt {
                    return Err(AppError::Forbidden("PERMISSION_DENIED"));
                }
                pol.reveal_pii_authorized = true;
                Ok(pol)
            }
            Err(other) => Err(other),
        }
    } else {
        let mut pol = axpoint_server::policy::build_policy_context_for_subgraph(
            &state.store,
            &state.cedar,
            auth_ref,
            subgraph_slug,
            reveal_pii,
            &caller.client_ip,
        )
        .await?;
        let _edge_exempt = state
            .store
            .enrich_policy_context_with_edge_types(
                caller.tenant_id,
                subgraph_slug,
                &profile,
                reveal_pii,
                &mut pol,
            )
            .await?;
        Ok(pol)
    }
}

async fn record_audit_and_flush(
    state: &AppState,
    caller: &CallerCtx<'_>,
    action: AuditAction,
    resource_ref: String,
    status_code: i32,
    detail_json: serde_json::Value,
) {
    let user_id = (!caller.user_id.is_nil()).then_some(caller.user_id);
    state.audit.record(AuditRecord {
        tenant_id: String::from(caller.tenant_id),
        user_id,
        username: String::from(caller.username),
        action,
        resource_ref,
        status_code,
        client_ip: caller.client_ip.clone(),
        trace_id: current_trace_id(),
        detail_json,
        created_at: Utc::now(),
    });
    if let Err(err) = state.audit.flush().await {
        tracing::warn!(error = %err, "analytics audit flush failed");
    }
}

async fn get_catalog_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<AnalyticsCatalogResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    let (_, _, datasets, live_specs) = load_tenant_catalog_and_live(
        &state,
        &principal.tenant_id,
        principal.has(Permission::DataSync),
    )
    .await?;

    let live_connections = live_specs
        .into_iter()
        .map(|s| LiveConnectionNode {
            id: s.id,
            alias: format!("live_{}", s.name),
            name: s.name,
            connector_type: s.connector_type,
        })
        .collect();

    Ok(Json(AnalyticsCatalogResponse {
        datasets,
        platform_views: build_platform_view_nodes(),
        live_connections,
    }))
}

async fn execute_sql_with_telemetry(
    state: &AppState,
    caller: CallerCtx<'_>,
    req: QueryRequest,
) -> Result<QueryResult, AppError> {
    let started = Instant::now();
    let (session, _) = acquire_tenant_session(state, caller.tenant_id, caller.has_live).await?;

    let exec_outcome = async {
        let policy = build_caller_policy(state, &caller, req.reveal_pii).await?;
        let raw_pii = policy.reveal_pii_authorized;
        let out = session
            .execute_sql_with_policy(
                &req,
                caller.has_live,
                caller.has_pii_raw || raw_pii,
                Some(&policy),
            )
            .await?;
        Ok::<_, AppError>((out, raw_pii))
    }
    .await;

    match exec_outcome {
        Ok((out, raw_pii)) => {
            if let Err(err) = state
                .store
                .record_query_history(
                    caller.tenant_id,
                    NewQueryHistoryEntry {
                        user_id: (!caller.user_id.is_nil()).then_some(caller.user_id),
                        kind: QueryHistoryKind::Sql,
                        sql_text: req.sql.clone(),
                        status: QueryHistoryStatus::Succeeded,
                        row_count: i64::try_from(out.result.row_count).ok(),
                        duration_ms: i64::try_from(out.result.duration_ms).ok(),
                        error_code: None,
                    },
                )
                .await
            {
                tracing::warn!(error = %err, "record_query_history failed");
            }
            record_audit_and_flush(
                state,
                &caller,
                AuditAction::QuerySql,
                String::from("analytics:sql"),
                200,
                serde_json::json!({
                    "row_count": out.result.row_count,
                    "truncated": out.result.truncated,
                    "reveal_pii": req.reveal_pii,
                    "raw_pii": raw_pii,
                }),
            )
            .await;
            Ok(out.result)
        }
        Err(err) => {
            let elapsed_ms = i64::try_from(started.elapsed().as_millis()).ok();
            if let Err(hist_err) = state
                .store
                .record_query_history(
                    caller.tenant_id,
                    NewQueryHistoryEntry {
                        user_id: (!caller.user_id.is_nil()).then_some(caller.user_id),
                        kind: QueryHistoryKind::Sql,
                        sql_text: req.sql,
                        status: classify_history_status(&err),
                        row_count: None,
                        duration_ms: elapsed_ms,
                        error_code: Some(String::from(err.error_code())),
                    },
                )
                .await
            {
                tracing::warn!(error = %hist_err, "record_query_history failed");
            }
            record_audit_and_flush(
                state,
                &caller,
                AuditAction::QuerySql,
                String::from("analytics:sql"),
                error_http_status_i32(&err),
                serde_json::json!({ "error_code": err.error_code() }),
            )
            .await;
            Err(err)
        }
    }
}

/// Executes guarded SQL for an authenticated principal (used by `routes/data_api.rs`).
pub(crate) async fn execute_sql_for_auth(
    state: &AppState,
    principal: &AuthPrincipal,
    client_ip: String,
    req: QueryRequest,
) -> Result<QueryResult, AppError> {
    execute_sql_with_telemetry(
        state,
        CallerCtx::from_auth_with_ip(principal, client_ip),
        req,
    )
    .await
}

/// Validates a parameterized Data API SQL template against tenant catalog + `sql_guard` using typed sample params.
pub(crate) async fn validate_data_api_sql(
    state: &AppState,
    tenant_id: &str,
    sql_template: &str,
    params_schema: &[axpoint_domain::analytics::QueryParamSpec],
) -> Result<(), AppError> {
    let trimmed = sql_template.trim();
    if trimmed.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "sql_template cannot be empty",
        ));
    }
    let (catalog, _, _, _) = load_tenant_catalog_and_live(state, tenant_id, false).await?;
    let mut sample_params = BTreeMap::new();
    for spec in params_schema {
        let val = spec
            .default
            .clone()
            .unwrap_or_else(|| match spec.data_type {
                DataType::Int64 => serde_json::json!(0),
                DataType::Float64 | DataType::Decimal => serde_json::json!(0.0),
                DataType::Boolean => serde_json::json!(false),
                DataType::Date => serde_json::json!("2026-01-01"),
                DataType::Timestamp => serde_json::json!("2026-01-01T00:00:00Z"),
                _ => serde_json::json!(""),
            });
        sample_params.insert(spec.name.clone(), val);
    }
    let _guarded = axpoint_analytics::guard(
        trimmed,
        &catalog,
        &axpoint_analytics::GuardOptions {
            max_rows: 100,
            allow_live: false,
            params: sample_params,
            policy: None,
            ..axpoint_analytics::GuardOptions::default()
        },
    )?;
    Ok(())
}

async fn run_sql_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<QueryRequest>,
) -> Result<Json<QueryResult>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_ip = crate::routes::auth::extract_client_ip(&headers);
    let res = execute_sql_with_telemetry(
        &state,
        CallerCtx::from_auth_with_ip(&principal, client_ip),
        req,
    )
    .await?;
    Ok(Json(res))
}

async fn explain_sql_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<QueryRequest>,
) -> Result<Json<ExplainResult>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_ip = crate::routes::auth::extract_client_ip(&headers);
    let policy = axpoint_server::policy::build_policy_context_for_store(
        &state.store,
        &state.cedar,
        &principal,
        false,
        &client_ip,
    )
    .await?;
    let has_live = principal.has(Permission::DataSync);
    let (session, _) = acquire_tenant_session(&state, &principal.tenant_id, has_live).await?;
    let explained = session
        .explain_sql_with_policy(&req, has_live, Some(&policy))
        .await?;
    Ok(Json(explained))
}

async fn execute_pivot_with_telemetry(
    state: &AppState,
    caller: CallerCtx<'_>,
    spec: PivotSpec,
) -> Result<PivotResult, AppError> {
    let started = Instant::now();
    let (session, catalog) = acquire_tenant_session(state, caller.tenant_id, false).await?;
    let exec_outcome = async {
        let policy = build_caller_policy(state, &caller, false).await?;
        execute_pivot(
            &session,
            &catalog,
            &spec,
            PivotExecuteOptions {
                timeout_ms: None,
                reveal_pii: false,
                has_pii_raw_read: caller.has_pii_raw,
                policy: Some(policy),
            },
        )
        .await
    }
    .await;

    match exec_outcome {
        Ok(res) => {
            if let Err(err) = state
                .store
                .record_query_history(
                    caller.tenant_id,
                    NewQueryHistoryEntry {
                        user_id: (!caller.user_id.is_nil()).then_some(caller.user_id),
                        kind: QueryHistoryKind::Pivot,
                        sql_text: res.sql.clone(),
                        status: QueryHistoryStatus::Succeeded,
                        row_count: i64::try_from(res.cells.len()).ok(),
                        duration_ms: i64::try_from(res.duration_ms).ok(),
                        error_code: None,
                    },
                )
                .await
            {
                tracing::warn!(error = %err, "record_query_history failed");
            }
            Ok(res)
        }
        Err(err) => {
            if let Err(hist_err) = state
                .store
                .record_query_history(
                    caller.tenant_id,
                    NewQueryHistoryEntry {
                        user_id: (!caller.user_id.is_nil()).then_some(caller.user_id),
                        kind: QueryHistoryKind::Pivot,
                        sql_text: format!("PIVOT {}", spec.dataset),
                        status: classify_history_status(&err),
                        row_count: None,
                        duration_ms: i64::try_from(started.elapsed().as_millis()).ok(),
                        error_code: Some(String::from(err.error_code())),
                    },
                )
                .await
            {
                tracing::warn!(error = %hist_err, "record_query_history failed");
            }
            Err(err)
        }
    }
}

async fn run_pivot_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiJson(spec): ApiJson<PivotSpec>,
) -> Result<Json<PivotResult>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_ip = crate::routes::auth::extract_client_ip(&headers);
    let res = execute_pivot_with_telemetry(
        &state,
        CallerCtx::from_auth_with_ip(&principal, client_ip),
        spec,
    )
    .await?;
    Ok(Json(res))
}

async fn list_metrics_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<Vec<MetricDef>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let metrics = state.store.list_metrics(&principal.tenant_id).await?;
    Ok(Json(metrics))
}

async fn get_metric_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(name): ApiPath<String>,
) -> Result<Json<MetricDef>, HttpError> {
    principal.require(Permission::DataRead)?;
    let metric = state
        .store
        .get_metric_by_name(&principal.tenant_id, &name)
        .await?
        .ok_or(AppError::NotFound("METRIC_NOT_FOUND"))?;
    Ok(Json(metric))
}

async fn create_metric_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<CreateMetricRequest>,
) -> Result<Json<MetricDef>, HttpError> {
    principal.require(Permission::StudioEdit)?;
    if req.certified {
        principal.require(Permission::StudioPublish)?;
    }
    let (catalog, _, _, _) =
        load_tenant_catalog_and_live(&state, &principal.tenant_id, false).await?;
    let schema_version = validate_create_metric_request(&req, &catalog)?;
    let created = state
        .store
        .create_metric(
            &principal.tenant_id,
            Some(principal.user_id),
            schema_version,
            req,
        )
        .await?;
    Ok(Json(created))
}

async fn update_metric_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(name): ApiPath<String>,
    ApiJson(req): ApiJson<UpdateMetricRequest>,
) -> Result<Json<MetricDef>, HttpError> {
    principal.require(Permission::StudioEdit)?;
    if req.certified.is_some() {
        principal.require(Permission::StudioPublish)?;
    }

    let existing = state
        .store
        .get_metric_by_name(&principal.tenant_id, &name)
        .await?
        .ok_or(AppError::NotFound("METRIC_NOT_FOUND"))?;

    let (catalog, _, _, _) =
        load_tenant_catalog_and_live(&state, &principal.tenant_id, false).await?;
    let ds_entry = catalog
        .dataset_by_id(existing.dataset_id)
        .ok_or(AppError::NotFound("DATASET_NOT_FOUND"))?;

    let mut preview_def = existing.clone();
    if let Some(ref d) = req.display_name {
        preview_def.display_name.clone_from(d);
    }
    if let Some(ref d) = req.description {
        preview_def.description.clone_from(d);
    }
    if let Some(ref e) = req.expression {
        preview_def.expression.clone_from(e);
    }
    if let Some(ref f) = req.filter_sql {
        preview_def.filter_sql.clone_from(f);
    }
    if let Some(ref tc) = req.time_column {
        preview_def.time_column.clone_from(tc);
    }
    if let Some(g) = req.default_grain {
        preview_def.default_grain = g;
    }
    if let Some(ref dims) = req.dimensions {
        preview_def.dimensions.clone_from(dims);
    }
    validate_metric_def(&preview_def, &catalog)?;

    let updated = state
        .store
        .update_metric(&principal.tenant_id, &name, ds_entry.schema_version, req)
        .await?
        .ok_or(AppError::NotFound("METRIC_NOT_FOUND"))?;
    Ok(Json(updated))
}

async fn delete_metric_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(name): ApiPath<String>,
) -> Result<Json<serde_json::Value>, HttpError> {
    principal.require(Permission::StudioEdit)?;
    let deleted = state
        .store
        .delete_metric(&principal.tenant_id, &name)
        .await?;
    if !deleted {
        return Err(HttpError(AppError::NotFound("METRIC_NOT_FOUND")));
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

async fn execute_metric_def_with_telemetry(
    state: &AppState,
    caller: &CallerCtx<'_>,
    metric: &MetricDef,
    query: MetricQuery,
) -> Result<MetricQueryResult, AppError> {
    let policy = build_caller_policy(state, caller, false).await?;
    let (session, catalog) = acquire_tenant_session(state, caller.tenant_id, false).await?;
    let res = execute_metric_query(
        &session,
        &catalog,
        metric,
        &query,
        MetricExecuteOptions {
            timeout_ms: None,
            reveal_pii: false,
            has_pii_raw_read: caller.has_pii_raw,
            policy: Some(policy),
        },
    )
    .await?;
    if let Err(err) = state
        .store
        .record_query_history(
            caller.tenant_id,
            NewQueryHistoryEntry {
                user_id: (!caller.user_id.is_nil()).then_some(caller.user_id),
                kind: QueryHistoryKind::Metric,
                sql_text: res.sql.clone(),
                status: QueryHistoryStatus::Succeeded,
                row_count: i64::try_from(res.rows.len()).ok(),
                duration_ms: i64::try_from(res.duration_ms).ok(),
                error_code: None,
            },
        )
        .await
    {
        tracing::warn!(error = %err, "record_query_history failed");
    }
    Ok(res)
}

async fn execute_single_metric_with_telemetry(
    state: &AppState,
    caller: &CallerCtx<'_>,
    name: &str,
    query: MetricQuery,
) -> Result<MetricQueryResult, AppError> {
    let metric = state
        .store
        .get_metric_by_name(caller.tenant_id, name)
        .await?
        .ok_or(AppError::NotFound("METRIC_NOT_FOUND"))?;
    execute_metric_def_with_telemetry(state, caller, &metric, query).await
}

/// Executes a semantic metric against either a `PROD`-pinned [`MetricDef`] snapshot or live `an_metrics`.
pub(crate) async fn execute_published_metric(
    state: &AppState,
    principal: &AnalyticsPrincipal,
    metric_name: &str,
    pinned_snapshot: Option<&MetricDef>,
    query: MetricQuery,
) -> Result<MetricQueryResult, AppError> {
    if !principal.has_permission(Permission::DataRead) {
        return Err(AppError::Forbidden("PERMISSION_DENIED"));
    }
    let caller = CallerCtx::from_analytics(principal);
    if let Some(pinned) = pinned_snapshot {
        return execute_metric_def_with_telemetry(state, &caller, pinned, query).await;
    }
    execute_single_metric_with_telemetry(state, &caller, metric_name, query).await
}

async fn query_metric_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiPath(name): ApiPath<String>,
    ApiJson(query): ApiJson<MetricQuery>,
) -> Result<Json<MetricQueryResult>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_ip = crate::routes::auth::extract_client_ip(&headers);
    let caller = CallerCtx::from_auth_with_ip(&principal, client_ip);
    let res = execute_single_metric_with_telemetry(&state, &caller, &name, query).await?;
    Ok(Json(res))
}

async fn query_multi_metrics_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiJson(query): ApiJson<MultiMetricQuery>,
) -> Result<Json<MetricQueryResult>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_ip = crate::routes::auth::extract_client_ip(&headers);
    let policy = axpoint_server::policy::build_policy_context_for_store(
        &state.store,
        &state.cedar,
        &principal,
        false,
        &client_ip,
    )
    .await?;
    let all_metrics = state.store.list_metrics(&principal.tenant_id).await?;
    let (session, catalog) = acquire_tenant_session(&state, &principal.tenant_id, false).await?;
    let res = execute_multi_metric_query(
        &session,
        &catalog,
        &all_metrics,
        &query,
        MetricExecuteOptions {
            timeout_ms: None,
            reveal_pii: false,
            has_pii_raw_read: principal.has(Permission::PiiRawRead),
            policy: Some(policy),
        },
    )
    .await?;
    if let Err(err) = state
        .store
        .record_query_history(
            &principal.tenant_id,
            NewQueryHistoryEntry {
                user_id: Some(principal.user_id),
                kind: QueryHistoryKind::Metric,
                sql_text: res.sql.clone(),
                status: QueryHistoryStatus::Succeeded,
                row_count: i64::try_from(res.rows.len()).ok(),
                duration_ms: i64::try_from(res.duration_ms).ok(),
                error_code: None,
            },
        )
        .await
    {
        tracing::warn!(error = %err, "record_query_history failed");
    }
    Ok(Json(res))
}

async fn list_saved_queries_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<Vec<SavedQuery>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let list = state
        .store
        .list_saved_queries(
            &principal.tenant_id,
            principal.user_id,
            principal.has(Permission::DataAdmin),
        )
        .await?;
    Ok(Json(list))
}

async fn get_saved_query_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<SavedQuery>, HttpError> {
    principal.require(Permission::DataRead)?;
    let sq = state
        .store
        .get_saved_query(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("SAVED_QUERY_NOT_FOUND"))?;
    if !sq.shared
        && sq.owner_user_id != Some(principal.user_id)
        && !principal.has(Permission::DataAdmin)
    {
        return Err(HttpError(AppError::NotFound("SAVED_QUERY_NOT_FOUND")));
    }
    Ok(Json(sq))
}

async fn create_saved_query_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<CreateSavedQueryRequest>,
) -> Result<Json<SavedQuery>, HttpError> {
    principal.require(Permission::ViewEdit)?;
    let created = state
        .store
        .create_saved_query(&principal.tenant_id, Some(principal.user_id), req)
        .await?;
    Ok(Json(created))
}

async fn update_saved_query_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<UpdateSavedQueryRequest>,
) -> Result<Json<SavedQuery>, HttpError> {
    principal.require(Permission::ViewEdit)?;
    let existing = state
        .store
        .get_saved_query(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("SAVED_QUERY_NOT_FOUND"))?;
    if existing.owner_user_id != Some(principal.user_id) && !principal.has(Permission::DataAdmin) {
        return Err(HttpError(AppError::Forbidden("PERMISSION_DENIED")));
    }
    let updated = state
        .store
        .update_saved_query(&principal.tenant_id, id, req)
        .await?
        .ok_or(AppError::NotFound("SAVED_QUERY_NOT_FOUND"))?;
    Ok(Json(updated))
}

async fn delete_saved_query_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<serde_json::Value>, HttpError> {
    principal.require(Permission::ViewEdit)?;
    let existing = state
        .store
        .get_saved_query(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("SAVED_QUERY_NOT_FOUND"))?;
    if existing.owner_user_id != Some(principal.user_id) && !principal.has(Permission::DataAdmin) {
        return Err(HttpError(AppError::Forbidden("PERMISSION_DENIED")));
    }
    let deleted = state
        .store
        .delete_saved_query(&principal.tenant_id, id)
        .await?;
    if !deleted {
        return Err(HttpError(AppError::NotFound("SAVED_QUERY_NOT_FOUND")));
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

async fn execute_saved_query_def(
    state: &AppState,
    caller: CallerCtx<'_>,
    sq: SavedQuery,
    mut params: BTreeMap<String, serde_json::Value>,
) -> Result<serde_json::Value, AppError> {
    for decl in &sq.parameters {
        if !params.contains_key(&decl.name)
            && let Some(ref def_val) = decl.default
        {
            params.insert(decl.name.clone(), def_val.clone());
        }
    }

    match sq.kind {
        SavedQueryKind::Sql | SavedQueryKind::Ask => {
            let sql_text = sq
                .spec
                .get("sql")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| AppError::bad("INVALID_ARGUMENT", "saved query spec missing sql"))?
                .to_owned();
            let qr = execute_sql_with_telemetry(
                state,
                caller,
                QueryRequest {
                    sql: sql_text,
                    params,
                    ..QueryRequest::default()
                },
            )
            .await?;
            serde_json::to_value(qr)
                .map_err(|err| AppError::Config(format!("serialize QueryResult failed: {err}")))
        }
        SavedQueryKind::Pivot => {
            let spec: PivotSpec = serde_json::from_value(sq.spec).map_err(|err| {
                AppError::bad("INVALID_ARGUMENT", format!("invalid pivot spec: {err}"))
            })?;
            let pr = execute_pivot_with_telemetry(state, caller, spec).await?;
            serde_json::to_value(pr)
                .map_err(|err| AppError::Config(format!("serialize PivotResult failed: {err}")))
        }
        SavedQueryKind::Metric => {
            let metric_name = sq
                .spec
                .get("metric_name")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    AppError::bad("INVALID_ARGUMENT", "saved metric query missing metric_name")
                })?
                .to_owned();
            let query: MetricQuery = sq
                .spec
                .get("query")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|err| {
                    AppError::bad("INVALID_ARGUMENT", format!("invalid metric query: {err}"))
                })?
                .unwrap_or_default();
            let mr =
                execute_single_metric_with_telemetry(state, &caller, &metric_name, query).await?;
            serde_json::to_value(mr).map_err(|err| {
                AppError::Config(format!("serialize MetricQueryResult failed: {err}"))
            })
        }
    }
}

async fn run_saved_query_inner(
    state: &AppState,
    caller: CallerCtx<'_>,
    id: Uuid,
    params: BTreeMap<String, serde_json::Value>,
) -> Result<serde_json::Value, AppError> {
    let sq = state
        .store
        .get_saved_query(caller.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("SAVED_QUERY_NOT_FOUND"))?;
    if !sq.shared && sq.owner_user_id != Some(caller.user_id) && !caller.has_data_admin {
        return Err(AppError::NotFound("SAVED_QUERY_NOT_FOUND"));
    }
    execute_saved_query_def(state, caller, sq, params).await
}

/// Executes a published saved query against either a `PROD`-pinned [`SavedQuery`] snapshot or live `an_saved_queries`.
pub(crate) async fn execute_published_saved_query(
    state: &AppState,
    principal: &AnalyticsPrincipal,
    saved_id: Uuid,
    pinned_snapshot: Option<&SavedQuery>,
    params: BTreeMap<String, serde_json::Value>,
) -> Result<serde_json::Value, AppError> {
    if !principal.has_permission(Permission::DataRead) {
        return Err(AppError::Forbidden("PERMISSION_DENIED"));
    }
    let caller = CallerCtx::from_analytics(principal);
    if let Some(pinned) = pinned_snapshot {
        return execute_saved_query_def(state, caller, pinned.clone(), params).await;
    }
    let sq = state
        .store
        .get_saved_query(caller.tenant_id, saved_id)
        .await?
        .ok_or(AppError::NotFound("SAVED_QUERY_NOT_FOUND"))?;
    execute_saved_query_def(state, caller, sq, params).await
}

async fn run_saved_query_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<RunSavedQueryRequest>,
) -> Result<Json<serde_json::Value>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_ip = crate::routes::auth::extract_client_ip(&headers);
    let val = run_saved_query_inner(
        &state,
        CallerCtx::from_auth_with_ip(&principal, client_ip),
        id,
        req.params,
    )
    .await?;
    Ok(Json(val))
}

/// Extracts and normalizes [`ChatQueryScope`] fields from an [`AskContext`] (`06-STEP20` §20.2.1).
pub(crate) fn scope_from_ask_context(ctx: Option<&AskContext>) -> Option<ChatQueryScope> {
    let c = ctx?;
    ChatQueryScope {
        dataset_ids: c.dataset_ids.clone(),
        doc_ids: c.doc_ids.clone(),
        doc_title_prefix: c.doc_title_prefix.clone(),
        subgraph_slug: c.subgraph_slug.clone(),
        endpoint_slugs: c.endpoint_slugs.clone(),
    }
    .normalized()
}

/// Converts a normalized [`ChatQueryScope`] into an [`AskContext`] (`06-STEP20` §20.2.1).
pub(crate) fn ask_context_from_scope(scope: Option<&ChatQueryScope>) -> Option<AskContext> {
    let s = scope?;
    Some(AskContext {
        dataset_ids: s.dataset_ids.clone(),
        doc_ids: s.doc_ids.clone(),
        doc_title_prefix: s.doc_title_prefix.clone(),
        subgraph_slug: s.subgraph_slug.clone(),
        endpoint_slugs: s.endpoint_slugs.clone(),
        ..AskContext::default()
    })
}

/// Borrowed governance and catalog snapshot used when validating [`ChatQueryScope`] (`06-STEP20` §20.2.2).
pub(crate) struct ScopeAuthContext<'a> {
    pub(crate) client_ip: &'a str,
    pub(crate) catalog: &'a TenantCatalog,
    pub(crate) all_datasets: &'a [Dataset],
    pub(crate) policy: &'a axpoint_domain::guard::PolicyContext,
}

fn map_forbidden_to_policy_denied<T>(res: Result<T, AppError>) -> Result<T, AppError> {
    res.map_err(|err| match err {
        AppError::Forbidden(_) => AppError::Forbidden("POLICY_DENIED"),
        other => other,
    })
}

async fn authorize_dataset_id_for_scope(
    state: &AppState,
    principal: &AuthPrincipal,
    ds_id: Uuid,
    ctx: &ScopeAuthContext<'_>,
) -> Result<(), AppError> {
    let Some(ds) = ctx
        .all_datasets
        .iter()
        .find(|d| d.id == ds_id && d.status != DatasetStatus::Disabled)
    else {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    };
    let ds_id_str = ds_id.to_string();
    if ctx.policy.denied_datasets.contains(&ds_id_str)
        || ctx
            .policy
            .denied_datasets
            .contains(&ds.name.to_ascii_lowercase())
    {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    }
    let _res = map_forbidden_to_policy_denied(
        axpoint_server::policy::authorize_resource_for_store(
            &state.store,
            &state.cedar,
            principal,
            Permission::DataRead,
            GrantResourceKind::Dataset,
            &ds_id_str,
            ctx.client_ip,
        )
        .await,
    )?;
    Ok(())
}

/// Enforces `AxGuard` `ABAC` intersection on `scope` (`403 POLICY_DENIED` on missing/denied datasets,
/// subgraphs, or endpoints) and returns pruned `PROD` [`EndpointSpec`]s (`06-STEP20` §20.2.2).
pub(crate) async fn authorize_and_resolve_query_scope(
    state: &AppState,
    principal: &AuthPrincipal,
    scope: Option<&ChatQueryScope>,
    ctx: &ScopeAuthContext<'_>,
) -> Result<Vec<EndpointSpec>, AppError> {
    let Some(s) = scope else {
        return Ok(Vec::new());
    };

    for ds_id in &s.dataset_ids {
        authorize_dataset_id_for_scope(state, principal, *ds_id, ctx).await?;
    }

    if let Some(ref sg) = s.subgraph_slug {
        let clean_sg = sg.trim();
        if !clean_sg.is_empty() && clean_sg != "main" {
            let exists = state
                .store
                .resolve_resource_ref(&principal.tenant_id, GrantResourceKind::Subgraph, clean_sg)
                .await?
                .is_some();
            if !exists {
                return Err(AppError::Forbidden("POLICY_DENIED"));
            }
            let _res = map_forbidden_to_policy_denied(
                axpoint_server::policy::authorize_resource_for_store(
                    &state.store,
                    &state.cedar,
                    principal,
                    Permission::DataRead,
                    GrantResourceKind::Subgraph,
                    clean_sg,
                    ctx.client_ip,
                )
                .await,
            )?;
        }
    }

    resolve_scoped_prod_endpoints(state, principal, &s.endpoint_slugs, ctx).await
}

/// Resolves, enforces live `AxGuard` `ABAC` on backing targets, and prunes `PROD` [`EndpointSpec`]s (`06-STEP20` §20.2.2).
pub(crate) async fn resolve_scoped_prod_endpoints(
    state: &AppState,
    principal: &AuthPrincipal,
    endpoint_slugs: &[String],
    ctx: &ScopeAuthContext<'_>,
) -> Result<Vec<EndpointSpec>, AppError> {
    if endpoint_slugs.is_empty() {
        return Ok(Vec::new());
    }
    let profile =
        axpoint_server::policy::load_effective_guard_profile(&state.store, principal).await?;
    let prod_eps = state
        .store
        .list_endpoints(
            &principal.tenant_id,
            EndpointListQuery {
                environment: Some(Environment::Prod),
                ..EndpointListQuery::default()
            },
        )
        .await?;

    let mut matched = Vec::with_capacity(endpoint_slugs.len());
    for raw_slug in endpoint_slugs {
        let clean_slug = raw_slug.trim();
        if clean_slug.is_empty() {
            return Err(AppError::Forbidden("POLICY_DENIED"));
        }
        let Some(ep) = prod_eps
            .iter()
            .find(|candidate| candidate.enabled && candidate.slug.eq_ignore_ascii_case(clean_slug))
        else {
            return Err(AppError::Forbidden("POLICY_DENIED"));
        };
        if !profile.permissions.contains(&ep.required_scope) {
            return Err(AppError::Forbidden("POLICY_DENIED"));
        }
        authorize_endpoint_backing_target(state, principal, &profile, ep, ctx).await?;
        matched.push(ep.clone());
    }
    Ok(matched)
}

async fn authorize_endpoint_backing_target(
    state: &AppState,
    principal: &AuthPrincipal,
    profile: &axpoint_domain::guard::GuardPrincipalProfile,
    ep: &EndpointSpec,
    ctx: &ScopeAuthContext<'_>,
) -> Result<(), AppError> {
    let target_id = ep.target_id.trim();
    if target_id.is_empty() {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    }
    match ep.kind {
        EndpointKind::Agent => {
            let agent_id =
                Uuid::parse_str(target_id).map_err(|_| AppError::Forbidden("POLICY_DENIED"))?;
            if state
                .store
                .get_agent(&principal.tenant_id, agent_id)
                .await?
                .is_none()
            {
                return Err(AppError::Forbidden("POLICY_DENIED"));
            }
            let _res = map_forbidden_to_policy_denied(
                axpoint_server::policy::authorize_resource_for_store(
                    &state.store,
                    &state.cedar,
                    principal,
                    ep.required_scope,
                    GrantResourceKind::Agent,
                    &agent_id.to_string(),
                    ctx.client_ip,
                )
                .await,
            )?;
            Ok(())
        }
        EndpointKind::ObjectType => {
            authorize_object_type_endpoint(state, principal, profile, ep, target_id, ctx).await
        }
        EndpointKind::Metric => {
            authorize_metric_endpoint(state, principal, profile, ep, target_id, ctx).await
        }
        EndpointKind::SavedQuery => {
            authorize_saved_query_endpoint(state, principal, profile, ep, target_id, ctx).await
        }
        EndpointKind::Flow => authorize_flow_endpoint(state, principal, target_id, ctx).await,
    }
}

async fn authorize_object_type_endpoint(
    state: &AppState,
    principal: &AuthPrincipal,
    profile: &axpoint_domain::guard::GuardPrincipalProfile,
    ep: &EndpointSpec,
    target_type: &str,
    ctx: &ScopeAuthContext<'_>,
) -> Result<(), AppError> {
    if !profile.permissions.contains(&Permission::DataRead) {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    }
    let has_snap = ep
        .target_snapshot
        .as_ref()
        .and_then(|v| {
            serde_json::from_value::<axpoint_domain::studio::NodeTypeSpec>(v.clone()).ok()
        })
        .is_some();
    let in_schema = ctx
        .catalog
        .published_schemas
        .iter()
        .any(|s| s.node_types.iter().any(|n| n.name == target_type));
    let in_guard = state
        .store
        .resolve_resource_ref(
            &principal.tenant_id,
            GrantResourceKind::NodeType,
            target_type,
        )
        .await?
        .is_some();
    if !has_snap && !in_schema && !in_guard {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    }
    let _res = map_forbidden_to_policy_denied(
        axpoint_server::policy::authorize_resource_for_store(
            &state.store,
            &state.cedar,
            principal,
            ep.required_scope,
            GrantResourceKind::NodeType,
            target_type,
            ctx.client_ip,
        )
        .await,
    )?;
    Ok(())
}

async fn authorize_metric_endpoint(
    state: &AppState,
    principal: &AuthPrincipal,
    profile: &axpoint_domain::guard::GuardPrincipalProfile,
    ep: &EndpointSpec,
    metric_name: &str,
    ctx: &ScopeAuthContext<'_>,
) -> Result<(), AppError> {
    if !profile.permissions.contains(&Permission::DataRead) {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    }
    let Some(metric) = state
        .store
        .get_metric_by_name(&principal.tenant_id, metric_name)
        .await?
    else {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    };
    authorize_dataset_id_for_scope(state, principal, metric.dataset_id, ctx).await?;
    if let Some(snap_metric) = ep
        .target_snapshot
        .as_ref()
        .and_then(|v| serde_json::from_value::<MetricDef>(v.clone()).ok())
        && snap_metric.dataset_id != metric.dataset_id
    {
        authorize_dataset_id_for_scope(state, principal, snap_metric.dataset_id, ctx).await?;
    }
    Ok(())
}

async fn authorize_saved_query_endpoint(
    state: &AppState,
    principal: &AuthPrincipal,
    profile: &axpoint_domain::guard::GuardPrincipalProfile,
    ep: &EndpointSpec,
    target_id: &str,
    ctx: &ScopeAuthContext<'_>,
) -> Result<(), AppError> {
    if !profile.permissions.contains(&Permission::DataRead) {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    }
    let sq_id = Uuid::parse_str(target_id).map_err(|_| AppError::Forbidden("POLICY_DENIED"))?;
    let Some(sq) = state
        .store
        .get_saved_query(&principal.tenant_id, sq_id)
        .await?
    else {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    };
    authorize_saved_query_datasets(state, principal, &sq, ctx).await?;
    if let Some(snap_sq) = ep
        .target_snapshot
        .as_ref()
        .and_then(|v| serde_json::from_value::<SavedQuery>(v.clone()).ok())
    {
        authorize_saved_query_datasets(state, principal, &snap_sq, ctx).await?;
    }
    Ok(())
}

async fn authorize_saved_query_datasets(
    state: &AppState,
    principal: &AuthPrincipal,
    sq: &SavedQuery,
    ctx: &ScopeAuthContext<'_>,
) -> Result<(), AppError> {
    match sq.kind {
        SavedQueryKind::Sql | SavedQueryKind::Ask => {
            let sql_text = sq
                .spec
                .get("sql")
                .and_then(serde_json::Value::as_str)
                .ok_or(AppError::Forbidden("POLICY_DENIED"))?;
            let guarded = guard_and_rewrite(sql_text, ctx.catalog, 1)
                .map_err(|_| AppError::Forbidden("POLICY_DENIED"))?;
            for ds_id in guarded.referenced_datasets {
                authorize_dataset_id_for_scope(state, principal, ds_id, ctx).await?;
            }
            Ok(())
        }
        SavedQueryKind::Pivot => {
            let spec: PivotSpec = serde_json::from_value(sq.spec.clone())
                .map_err(|_| AppError::Forbidden("POLICY_DENIED"))?;
            let rel = spec.dataset.trim();
            if !rel.to_ascii_lowercase().starts_with("ax.") {
                let entry = ctx
                    .catalog
                    .dataset(rel)
                    .ok_or(AppError::Forbidden("POLICY_DENIED"))?;
                authorize_dataset_id_for_scope(state, principal, entry.id, ctx).await?;
            }
            Ok(())
        }
        SavedQueryKind::Metric => {
            let metric_name = sq
                .spec
                .get("metric_name")
                .and_then(serde_json::Value::as_str)
                .ok_or(AppError::Forbidden("POLICY_DENIED"))?;
            let Some(metric) = state
                .store
                .get_metric_by_name(&principal.tenant_id, metric_name.trim())
                .await?
            else {
                return Err(AppError::Forbidden("POLICY_DENIED"));
            };
            authorize_dataset_id_for_scope(state, principal, metric.dataset_id, ctx).await
        }
    }
}

async fn authorize_flow_endpoint(
    state: &AppState,
    principal: &AuthPrincipal,
    target_id: &str,
    ctx: &ScopeAuthContext<'_>,
) -> Result<(), AppError> {
    let flow_id = Uuid::parse_str(target_id).map_err(|_| AppError::Forbidden("POLICY_DENIED"))?;
    let Some(flow) = state.store.get_flow(&principal.tenant_id, flow_id).await? else {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    };
    if state
        .store
        .get_flow_deployment(&principal.tenant_id, flow_id, Environment::Prod)
        .await?
        .is_none()
    {
        return Err(AppError::Forbidden("POLICY_DENIED"));
    }
    for node in &flow.nodes {
        if let Some(ds_str) = node
            .config
            .get("dataset_id")
            .and_then(serde_json::Value::as_str)
            && let Ok(ds_id) = Uuid::parse_str(ds_str.trim())
        {
            authorize_dataset_id_for_scope(state, principal, ds_id, ctx).await?;
        }
    }
    Ok(())
}

/// Prunes `catalog` datasets/schemas and `all_metrics` to `scope`, returning excluded dataset names (`06-STEP20` §20.2.2).
pub(crate) async fn prune_catalog_and_metrics_for_scope(
    state: &AppState,
    tenant_id: &str,
    catalog: &mut TenantCatalog,
    all_datasets: &[Dataset],
    all_metrics: &mut Vec<MetricDef>,
    scope: Option<&ChatQueryScope>,
) -> Vec<String> {
    let Some(s) = scope else {
        return Vec::new();
    };

    let restrict_set: BTreeSet<Uuid> = s.dataset_ids.iter().copied().collect();
    let mut excluded_names = Vec::new();
    if !restrict_set.is_empty() {
        let mut seen_lower = BTreeSet::new();
        for ds in all_datasets {
            if ds.status == DatasetStatus::Disabled || restrict_set.contains(&ds.id) {
                continue;
            }
            if seen_lower.insert(ds.name.trim().to_lowercase()) {
                excluded_names.push(ds.name.clone());
            }
            let disp = ds.display_name.trim();
            if !disp.is_empty() && seen_lower.insert(disp.to_lowercase()) {
                excluded_names.push(String::from(disp));
            }
        }
        catalog.datasets.retain(|_, d| restrict_set.contains(&d.id));
        all_metrics.retain(|m| restrict_set.contains(&m.dataset_id));
    }

    if let Some(ref sg) = s.subgraph_slug {
        let clean_sg = sg.trim();
        if !clean_sg.is_empty() {
            let scoped_schemas = load_single_published_schema(state, tenant_id, clean_sg, catalog)
                .await
                .into_iter()
                .collect::<Vec<_>>();
            catalog.published_schemas = scoped_schemas;
        }
    }

    if !restrict_set.is_empty() || s.subgraph_slug.is_some() {
        catalog.allowed_joins = compile_ontology_join_edges(&catalog.published_schemas)
            .into_iter()
            .filter(|e| {
                catalog.dataset(&e.left_dataset).is_some()
                    && catalog.dataset(&e.right_dataset).is_some()
            })
            .collect();
    }

    excluded_names
}

fn filter_few_shots_for_excluded_datasets(
    few_shots: Vec<FewShotTurn>,
    excluded_dataset_names: &[String],
) -> Vec<FewShotTurn> {
    if excluded_dataset_names.is_empty() {
        return few_shots;
    }
    let lowered: Vec<String> = excluded_dataset_names
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.len() >= 3)
        .collect();
    few_shots
        .into_iter()
        .filter(|fs| {
            let sql_low = fs.sql_text.to_lowercase();
            !lowered.iter().any(|ex| sql_low.contains(ex))
        })
        .collect()
}

async fn build_ask_link_extras(
    session: &TenantDb,
    catalog: &TenantCatalog,
    all_metrics: Vec<MetricDef>,
    restrict_ids: Vec<Uuid>,
    excluded_dataset_names: Vec<String>,
    policy: &axpoint_domain::guard::PolicyContext,
) -> SchemaLinkExtras {
    let sample_rows_by_dataset =
        collect_sample_rows_by_dataset(session, catalog, &restrict_ids, policy).await;
    let enforce_ontology_joins = catalog
        .published_schemas
        .iter()
        .any(|s| !s.mappings.is_empty());
    SchemaLinkExtras {
        all_metrics,
        sample_rows_by_dataset,
        restrict_dataset_ids: restrict_ids,
        excluded_dataset_names,
        prior_session_sqls: Vec::new(),
        published_schemas: catalog.published_schemas.clone(),
        enforce_ontology_joins,
    }
}

async fn collect_sample_rows_by_dataset(
    session: &TenantDb,
    catalog: &TenantCatalog,
    restrict_ids: &[Uuid],
    policy: &axpoint_domain::guard::PolicyContext,
) -> HashMap<Uuid, Vec<serde_json::Map<String, serde_json::Value>>> {
    let mut out = HashMap::new();
    let mut count = 0_usize;
    for entry in catalog.datasets.values() {
        if !restrict_ids.is_empty() && !restrict_ids.contains(&entry.id) {
            continue;
        }
        if policy.denied_datasets.contains(&entry.id.to_string())
            || policy
                .denied_datasets
                .contains(&entry.name.to_ascii_lowercase())
        {
            continue;
        }
        if entry.row_count <= 0 {
            continue;
        }
        let sample_req = QueryRequest {
            sql: format!(
                "SELECT * FROM \"{}\" LIMIT 3",
                entry.name.replace('"', "\"\"")
            ),
            max_rows: Some(3),
            timeout_ms: Some(2_000),
            ..QueryRequest::default()
        };
        if let Ok(res) = session
            .execute_sql_with_policy(&sample_req, false, false, Some(policy))
            .await
        {
            out.insert(entry.id, res.result.rows);
        }
        count = count.saturating_add(1);
        if count >= 5 {
            break;
        }
    }
    out
}

async fn persist_ask_turn_and_history(
    state: &AppState,
    principal: &AuthPrincipal,
    question: &str,
    persist_turn: bool,
    duration_ms: u64,
    repair_rounds: usize,
    resp: &mut AskResponse,
) -> Result<(), AppError> {
    if persist_turn {
        let preview = (!resp.sql.is_empty()).then(|| {
            serde_json::json!({
                "columns": resp.columns,
                "rows": resp.rows,
                "truncated": resp.truncated,
                "chart": resp.chart,
            })
        });
        let turn_row = state
            .store
            .insert_ask_turn(
                &principal.tenant_id,
                NewAskTurnInput {
                    session_id: resp.session_id,
                    user_id: (!principal.user_id.is_nil()).then_some(principal.user_id),
                    question: question.trim().to_owned(),
                    intent: resp.intent,
                    linked_objects: resp.linked_objects.clone(),
                    sql_text: (!resp.sql.is_empty()).then(|| resp.sql.clone()),
                    result_preview: preview,
                    answer: resp.answer.clone(),
                    citations: resp.citations.clone(),
                    model_name: String::from("axpoint-llm"),
                    grounding_mode: resp.grounding_mode,
                    verified_numbers: resp.verified_numbers,
                    verified_citations: resp.verified_citations,
                    abstained: resp.abstained,
                    slot_payload: resp.slot_payload.clone(),
                },
            )
            .await?;
        resp.turn_id = turn_row.id;
    }

    if (!resp.sql.is_empty()
        || matches!(
            resp.status,
            QueryHistoryStatus::Failed | QueryHistoryStatus::Rejected
        ))
        && let Err(err) = state
            .store
            .record_query_history(
                &principal.tenant_id,
                NewQueryHistoryEntry {
                    user_id: (!principal.user_id.is_nil()).then_some(principal.user_id),
                    kind: QueryHistoryKind::Ask,
                    sql_text: if resp.sql.is_empty() {
                        String::from(question)
                    } else {
                        resp.sql.clone()
                    },
                    status: resp.status,
                    row_count: i64::try_from(resp.rows.len()).ok(),
                    duration_ms: i64::try_from(duration_ms).ok(),
                    error_code: match resp.status {
                        QueryHistoryStatus::Rejected => Some(String::from("JOIN_PATH_UNGROUNDED")),
                        QueryHistoryStatus::Failed => Some(String::from("SQL_REPAIR_EXHAUSTED")),
                        _ => None,
                    },
                },
            )
            .await
    {
        tracing::warn!(error = %err, "record_query_history failed");
    }

    let caller = CallerCtx::from_auth(principal);
    record_audit_and_flush(
        state,
        &caller,
        AuditAction::AskData,
        format!("ask_turn:{}", resp.turn_id),
        200,
        serde_json::json!({
            "session_id": resp.session_id,
            "intent": resp.intent,
            "status": resp.status,
            "repair_rounds": repair_rounds,
        }),
    )
    .await;
    Ok(())
}

/// Runs the controlled NL2SQL pipeline for `principal`, persisting `an_ask_turns` (when `persist_turn`
/// is `true`), `an_query_history`, and `AuditAction::AskData`.
pub(crate) async fn execute_ask_for_principal(
    state: &AppState,
    principal: &AuthPrincipal,
    req: AskRequest,
    force_intent: Option<AskIntent>,
    persist_turn: bool,
) -> Result<AskResponse, AppError> {
    execute_ask_for_principal_with_ip(
        state,
        principal,
        "127.0.0.1",
        req,
        force_intent,
        persist_turn,
    )
    .await
}

struct PreparedScopedAskContext {
    session: Arc<TenantDb>,
    catalog: TenantCatalog,
    policy: axpoint_domain::guard::PolicyContext,
    db_recall: axpoint_domain::analytics::SchemaRecallBundle,
    link_extras: SchemaLinkExtras,
    few_shots: Vec<FewShotTurn>,
    session_turns: Vec<AskTurnRecord>,
    timezone: String,
}

async fn prepare_scoped_ask_context(
    state: &AppState,
    principal: &AuthPrincipal,
    client_ip: &str,
    req: &AskRequest,
) -> Result<PreparedScopedAskContext, AppError> {
    let scope = scope_from_ask_context(req.context.as_ref());
    let subgraph_slug = scope
        .as_ref()
        .and_then(|s| s.subgraph_slug.as_deref())
        .unwrap_or("main");
    let policy = axpoint_server::policy::build_policy_context_for_subgraph(
        &state.store,
        &state.cedar,
        principal,
        subgraph_slug,
        false,
        client_ip,
    )
    .await?;
    let (session, mut catalog, all_datasets) =
        acquire_tenant_session_with_datasets(state, &principal.tenant_id, false).await?;
    let _pinned_endpoints = authorize_and_resolve_query_scope(
        state,
        principal,
        scope.as_ref(),
        &ScopeAuthContext {
            client_ip,
            catalog: &catalog,
            all_datasets: &all_datasets,
            policy: &policy,
        },
    )
    .await?;

    let restrict_ids: Vec<Uuid> = scope
        .as_ref()
        .map_or_else(Vec::new, |s| s.dataset_ids.clone());
    let recall_subgraph = scope.as_ref().and_then(|s| s.subgraph_slug.as_deref());
    let q_embed = state
        .ai
        .embed_one(req.question.trim())
        .await
        .ok()
        .map(|(v, _)| v);

    let (db_recall, mut all_metrics, raw_few_shots, timezone) = tokio::try_join!(
        state.store.recall_schema_candidates_scoped(
            &principal.tenant_id,
            req.question.trim(),
            q_embed.as_deref(),
            &restrict_ids,
            recall_subgraph,
        ),
        state.store.list_metrics(&principal.tenant_id),
        state
            .store
            .search_few_shot_turns(&principal.tenant_id, req.question.trim(), 5),
        state.store.get_tenant_timezone(&principal.tenant_id),
    )?;

    let excluded_names = prune_catalog_and_metrics_for_scope(
        state,
        &principal.tenant_id,
        &mut catalog,
        &all_datasets,
        &mut all_metrics,
        scope.as_ref(),
    )
    .await;
    let few_shots = filter_few_shots_for_excluded_datasets(raw_few_shots, &excluded_names);
    let session_turns = match req.session_id {
        Some(sid) => {
            state
                .store
                .list_session_turns(&principal.tenant_id, sid)
                .await?
        }
        None => Vec::new(),
    };
    let link_extras = build_ask_link_extras(
        &session,
        &catalog,
        all_metrics,
        restrict_ids,
        excluded_names,
        &policy,
    )
    .await;

    Ok(PreparedScopedAskContext {
        session,
        catalog,
        policy,
        db_recall,
        link_extras,
        few_shots,
        session_turns,
        timezone,
    })
}

pub(crate) async fn execute_ask_for_principal_with_ip(
    state: &AppState,
    principal: &AuthPrincipal,
    client_ip: &str,
    req: AskRequest,
    force_intent: Option<AskIntent>,
    persist_turn: bool,
) -> Result<AskResponse, AppError> {
    if req.question.trim().is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "question cannot be empty",
        ));
    }

    let ctx = prepare_scoped_ask_context(state, principal, client_ip, &req).await?;
    let nl2sql_ai = state
        .ai
        .for_tenant(&principal.tenant_id)
        .for_user(principal.user_id)
        .with_purpose_override(axpoint_domain::enums::Purpose::Nl2Sql);
    let out = axpoint_analytics::nl2sql::run_ask_pipeline_with_policy(
        &nl2sql_ai,
        &ctx.session,
        &AskPipelineInput {
            request: &req,
            catalog: &ctx.catalog,
            db_recall: &ctx.db_recall,
            link_extras: &ctx.link_extras,
            few_shots: &ctx.few_shots,
            session_turns: &ctx.session_turns,
            timezone: &ctx.timezone,
            now_rfc3339_override: None,
            timeout_ms: None,
            force_intent,
        },
        Some(&ctx.policy),
    )
    .await?;

    let mut resp = out.response;
    persist_ask_turn_and_history(
        state,
        principal,
        &req.question,
        persist_turn,
        out.duration_ms,
        out.repair_rounds,
        &mut resp,
    )
    .await?;

    Ok(resp)
}

async fn ask_data_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<AskRequest>,
) -> Result<Json<AskResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_ip = crate::routes::auth::extract_client_ip(&headers);
    let resp =
        execute_ask_for_principal_with_ip(&state, &principal, &client_ip, req, None, true).await?;
    Ok(Json(resp))
}

async fn submit_ask_feedback_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(turn_id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<AskFeedbackRequest>,
) -> Result<Json<AskTurnRecord>, HttpError> {
    principal.require(Permission::DataRead)?;
    let cleaned_sql = if let Some(ref raw_sql) = req.corrected_sql {
        let (catalog, _, _, _) =
            load_tenant_catalog_and_live(&state, &principal.tenant_id, false).await?;
        Some(validate_corrected_sql(raw_sql, &catalog)?)
    } else {
        None
    };

    let updated = state
        .store
        .update_ask_feedback(
            &principal.tenant_id,
            turn_id,
            req.feedback,
            cleaned_sql.as_deref(),
        )
        .await?
        .ok_or(AppError::NotFound("ASK_TURN_NOT_FOUND"))?;
    Ok(Json(updated))
}

async fn get_ask_session_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(session_id): ApiPath<Uuid>,
) -> Result<Json<Vec<AskTurnRecord>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let turns = state
        .store
        .list_session_turns(&principal.tenant_id, session_id)
        .await?;
    Ok(Json(turns))
}

struct TransformIncrementalOpts {
    cursor_column: Option<String>,
    primary_key: Vec<String>,
    schedule_cron: Option<String>,
}

fn validate_transform_incremental_opts(
    req: &CreateTransformDraftRequest,
) -> Result<TransformIncrementalOpts, AppError> {
    let schedule_cron = req
        .schedule_cron
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if let Some(ref cron_expr) = schedule_cron {
        let _ = crate::routes::to_six_field_cron(cron_expr)?;
    }
    let cursor_column = req
        .cursor_column
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let primary_key: Vec<String> = req
        .primary_key
        .iter()
        .map(|k| k.trim())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if req.sync_mode == SyncMode::Append && cursor_column.is_none() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "APPEND derived view requires cursor_column",
        ));
    }
    if req.sync_mode == SyncMode::Upsert && primary_key.is_empty() && cursor_column.is_none() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "UPSERT derived view requires primary_key or cursor_column",
        ));
    }
    Ok(TransformIncrementalOpts {
        cursor_column,
        primary_key,
        schedule_cron,
    })
}

async fn create_transform_draft_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<CreateTransformDraftRequest>,
) -> Result<Json<TransformDraft>, HttpError> {
    principal.require(Permission::DataSync)?;
    let (session, catalog) = acquire_tenant_session(&state, &principal.tenant_id, false).await?;
    validate_target_dataset_name(&req.target_dataset_name, &catalog)?;

    let direct_sql = req
        .sql_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let generated_sql = if let Some(sql) = direct_sql {
        String::from(sql)
    } else {
        if req.instruction.trim().is_empty() {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "either instruction or sql_text must be non-empty",
            )
            .into());
        }
        let transform_ai = state
            .ai
            .for_tenant(&principal.tenant_id)
            .for_user(principal.user_id)
            .with_purpose_override(axpoint_domain::enums::Purpose::Nl2Sql);
        generate_transform_sql(
            &transform_ai,
            &req.instruction,
            &req.source_datasets,
            &catalog,
        )
        .await?
    };
    let instruction_label = {
        let trimmed = req.instruction.trim();
        if trimmed.is_empty() {
            String::from("Direct SQL transform")
        } else {
            trimmed.to_owned()
        }
    };
    let plan = preview_transform_sql(
        &session,
        &catalog,
        &generated_sql,
        &req.source_datasets,
        None,
    )
    .await?;

    if let Err(err) = state
        .store
        .record_query_history(
            &principal.tenant_id,
            NewQueryHistoryEntry {
                user_id: Some(principal.user_id),
                kind: QueryHistoryKind::Transform,
                sql_text: plan.clean_sql.clone(),
                status: QueryHistoryStatus::Succeeded,
                row_count: i64::try_from(plan.preview.rows.len()).ok(),
                duration_ms: None,
                error_code: None,
            },
        )
        .await
    {
        tracing::warn!(error = %err, "record_query_history for transform draft failed");
    }

    let inc = validate_transform_incremental_opts(&req)?;

    let draft = state
        .store
        .create_transform_draft(
            &principal.tenant_id,
            NewTransformDraftInput {
                user_id: Some(principal.user_id),
                instruction: instruction_label,
                source_dataset_ids: req.source_datasets,
                sql_text: plan.clean_sql,
                preview: plan.preview,
                target_dataset_name: req.target_dataset_name,
                sync_mode: req.sync_mode,
                cursor_column: inc.cursor_column,
                primary_key: inc.primary_key,
                schedule_cron: inc.schedule_cron,
            },
        )
        .await?;
    Ok(Json(draft))
}

async fn update_transform_draft_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<UpdateTransformDraftRequest>,
) -> Result<Json<TransformDraft>, HttpError> {
    principal.require(Permission::DataSync)?;
    let existing = state
        .store
        .get_transform_draft(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("TRANSFORM_DRAFT_NOT_FOUND"))?;
    if existing.status != TransformDraftStatus::Draft {
        return Err(HttpError(AppError::Conflict("TRANSFORM_NOT_EDITABLE")));
    }

    let (session, catalog) = acquire_tenant_session(&state, &principal.tenant_id, false).await?;
    let plan = preview_transform_sql(
        &session,
        &catalog,
        &req.sql_text,
        &existing.source_dataset_ids,
        None,
    )
    .await?;

    let updated = state
        .store
        .update_transform_draft(&principal.tenant_id, id, &plan.clean_sql, &plan.preview)
        .await?
        .ok_or(AppError::NotFound("TRANSFORM_DRAFT_NOT_FOUND"))?;
    Ok(Json(updated))
}

fn extract_existing_derived_deps(datasets: &[Dataset]) -> HashMap<Uuid, Vec<Uuid>> {
    let mut map = HashMap::new();
    for ds in datasets {
        if ds.source_kind != SourceKind::DerivedView {
            continue;
        }
        let deps: Vec<Uuid> = ds
            .source_ref
            .get("depends_on")
            .and_then(serde_json::Value::as_array)
            .map_or_else(Vec::new, |arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_str)
                    .filter_map(|s| Uuid::parse_str(s).ok())
                    .collect()
            });
        map.insert(ds.id, deps);
    }
    map
}

async fn apply_transform_draft_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<ApplyTransformResponse>, HttpError> {
    principal.require(Permission::DataSync)?;
    let existing = state
        .store
        .get_transform_draft(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("TRANSFORM_DRAFT_NOT_FOUND"))?;
    if existing.status != TransformDraftStatus::Draft {
        return Err(HttpError(AppError::Conflict("TRANSFORM_NOT_EDITABLE")));
    }

    let (catalog, all_datasets, _, live_specs) =
        load_tenant_catalog_and_live(&state, &principal.tenant_id, false).await?;
    validate_target_dataset_name(&existing.target_dataset_name, &catalog)?;

    let session = state
        .analytics_pool
        .get_or_try_init(&principal.tenant_id, catalog.clone(), &live_specs)
        .await?;
    let plan = preview_transform_sql(
        &session,
        &catalog,
        &existing.sql_text,
        &existing.source_dataset_ids,
        None,
    )
    .await?;

    let existing_deps = extract_existing_derived_deps(&all_datasets);
    ensure_no_dependency_cycle(Uuid::new_v4(), &plan.depends_on, &existing_deps)?;

    let dataset = state
        .store
        .create_dataset(
            &principal.tenant_id,
            Some(principal.user_id),
            CreateDatasetRequest {
                connection_id: None,
                name: existing.target_dataset_name.clone(),
                display_name: existing.target_dataset_name.clone(),
                description: existing.instruction.clone(),
                source_kind: SourceKind::DerivedView,
                source_ref: serde_json::json!({
                    "sql": plan.materialized_sql,
                    "clean_sql": plan.clean_sql,
                    "depends_on": plan.depends_on,
                }),
                sync_mode: existing.sync_mode,
                primary_key: existing.primary_key.clone(),
                cursor_column: existing.cursor_column.clone(),
                delete_column: None,
                schema_policy: SchemaPolicy::Evolve,
                schedule_cron: existing.schedule_cron.clone(),
                continuous_stream: false,
                cdc_slot_meta: serde_json::json!({}),
                tags: if existing.sync_mode == SyncMode::Snapshot {
                    vec![String::from("derived")]
                } else {
                    vec![String::from("derived"), String::from("incremental")]
                },
            },
        )
        .await?;

    let via = format!("transform:{id}");
    for dep_id in &plan.depends_on {
        if let Err(err) = state
            .store
            .upsert_lineage(
                &principal.tenant_id,
                "DATASET",
                &dep_id.to_string(),
                "DATASET",
                &dataset.id.to_string(),
                &via,
            )
            .await
        {
            tracing::warn!(error = %err, "upsert_lineage for transform failed");
        }
    }

    let sync_res = state
        .store
        .enqueue_sync_job(&principal.tenant_id, dataset.id)
        .await?;
    let draft = state
        .store
        .mark_transform_applied(&principal.tenant_id, id, dataset.id)
        .await?
        .ok_or(AppError::NotFound("TRANSFORM_DRAFT_NOT_FOUND"))?;

    refresh_cached_tenant_catalog(&state, &principal.tenant_id).await;

    Ok(Json(ApplyTransformResponse {
        draft,
        dataset,
        job_id: sync_res.job_id,
    }))
}

async fn discard_transform_draft_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<TransformDraft>, HttpError> {
    principal.require(Permission::DataSync)?;
    let discarded = state
        .store
        .mark_transform_discarded(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("TRANSFORM_DRAFT_NOT_FOUND"))?;
    Ok(Json(discarded))
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct GroundingEvalRunsQuery {
    #[serde(default)]
    limit: Option<u32>,
}

async fn run_grounding_eval_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<GroundingEvalRunResponse>, HttpError> {
    if !principal.has(Permission::GuardAdmin) && !principal.has(Permission::OpsAdmin) {
        return Err(HttpError(AppError::Forbidden("PERMISSION_DENIED")));
    }
    let [cloud_inp, local_inp] = tokio::task::spawn_blocking(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| AppError::Config(format!("build eval runtime failed: {e}")))?;
        rt.block_on(run_grounding_eval_suite())
    })
    .await
    .map_err(|e| {
        HttpError(AppError::Config(format!(
            "grounding eval task join failed: {e}"
        )))
    })??;
    let cloud_rec = state
        .store
        .insert_grounding_eval_run(&principal.tenant_id, cloud_inp)
        .await?;
    let local_rec = state
        .store
        .insert_grounding_eval_run(&principal.tenant_id, local_inp)
        .await?;
    Ok(Json(GroundingEvalRunResponse {
        runs: vec![cloud_rec, local_rec],
    }))
}

async fn list_grounding_eval_runs_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiQuery(query): ApiQuery<GroundingEvalRunsQuery>,
) -> Result<Json<serde_json::Value>, HttpError> {
    principal.require(Permission::DataRead)?;
    let limit = query.limit.unwrap_or(20).clamp(1, 200);
    let items: Vec<GroundingEvalRunRecord> = state
        .store
        .list_grounding_eval_runs(&principal.tenant_id, limit)
        .await?;
    Ok(Json(serde_json::json!({ "items": items })))
}

async fn list_history_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiQuery(query): ApiQuery<QueryHistoryListQuery>,
) -> Result<Json<PaginatedList<QueryHistoryEntry>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let only_user_id = if principal.has(Permission::DataAdmin) {
        None
    } else {
        Some(principal.user_id)
    };
    let page = state
        .store
        .list_query_history(&principal.tenant_id, only_user_id, query)
        .await?;
    Ok(Json(page))
}

fn normalize_axql_subgraph(raw: Option<&str>) -> &str {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
}

async fn authorize_caller_subgraph(
    state: &AppState,
    caller: &CallerCtx<'_>,
    subgraph_slug: &str,
) -> Result<(), AppError> {
    if subgraph_slug == "main" {
        return Ok(());
    }
    if let Some(auth) = caller.auth {
        let _res = axpoint_server::policy::authorize_resource_for_store(
            &state.store,
            &state.cedar,
            auth,
            Permission::DataRead,
            GrantResourceKind::Subgraph,
            subgraph_slug,
            &caller.client_ip,
        )
        .await?;
        return Ok(());
    }
    if let Some(ap) = caller.analytics {
        let resolved = crate::agent_bridge::resolve_auth_principal(state, ap).await?;
        let _res = axpoint_server::policy::authorize_resource_for_store(
            &state.store,
            &state.cedar,
            &resolved,
            Permission::DataRead,
            GrantResourceKind::Subgraph,
            subgraph_slug,
            &caller.client_ip,
        )
        .await?;
        return Ok(());
    }
    Err(AppError::Unauthorized("TOKEN_INVALID"))
}

async fn resolve_axql_knowledge_map(
    state: &AppState,
    tenant_id: &str,
    subgraph_slug: &str,
    calls: &[axpoint_analytics::ResolvedKnowledgeCall],
    policy: &axpoint_domain::guard::PolicyContext,
) -> Result<BTreeMap<usize, Vec<Uuid>>, AppError> {
    let mut map = BTreeMap::new();
    for call in calls {
        let para_ids: Vec<Uuid> = match crate::routes::documents::recall_knowledge_hits(
            state,
            tenant_id,
            &call.query_text,
            call.top_k,
            None,
        )
        .await
        {
            Ok((hits, _)) => hits.into_iter().map(|h| h.para_id).collect(),
            Err(AppError::Llm(_) | AppError::Upstream(_) | AppError::Config(_)) => state
                .store
                .recall_with_scope(
                    tenant_id,
                    &call.query_text,
                    None,
                    i64::try_from(call.top_k).unwrap_or(10),
                    None,
                )
                .await?
                .into_iter()
                .map(|c| c.para_id)
                .collect(),
            Err(other) => return Err(other),
        };
        let related = state
            .store
            .list_related_nodes_in_subgraph(tenant_id, &para_ids, &[], subgraph_slug)
            .await?;
        let mut node_ids: Vec<Uuid> = related.into_iter().map(|n| n.id).collect();
        if !node_ids.is_empty() {
            let visible = state
                .store
                .filter_visible_subgraph_node_ids(tenant_id, subgraph_slug, &node_ids, policy)
                .await?;
            node_ids.retain(|id| visible.contains(id));
        }
        map.insert(call.call_id, node_ids);
    }
    Ok(map)
}

async fn compile_axql_artifact_for_caller(
    state: &AppState,
    caller: &CallerCtx<'_>,
    req: &AxqlQueryRequest,
    catalog: &TenantCatalog,
    duckpgq_available: bool,
) -> Result<(axpoint_analytics::CompiledAxqlArtifact, bool), AppError> {
    Box::pin(async move {
        let (parsed, knowledge_calls) = axpoint_analytics::extract_axql_knowledge_requests(req)?;
        let subgraph_slug = normalize_axql_subgraph(req.subgraph_slug.as_deref());
        authorize_caller_subgraph(state, caller, subgraph_slug).await?;
        let mut effective_catalog = catalog.clone();
        effective_catalog.has_live_permission = caller.has_live;
        populate_catalog_registered_views(
            state,
            caller.tenant_id,
            caller.user_id,
            caller.has_data_admin,
            &mut effective_catalog,
        )
        .await?;

        let (published, policy) = tokio::try_join!(
            state
                .store
                .get_published_schema(caller.tenant_id, subgraph_slug),
            build_caller_policy_for_subgraph(state, caller, subgraph_slug, req.reveal_pii),
        )?;
        let mut schema_doc = published.doc;
        normalize_schema_doc_mappings(&mut schema_doc, &effective_catalog);

        let knowledge_map = resolve_axql_knowledge_map(
            state,
            caller.tenant_id,
            subgraph_slug,
            &knowledge_calls,
            &policy,
        )
        .await?;
        let raw_pii = policy.reveal_pii_authorized;
        let compile_env = axpoint_analytics::AxqlCompileEnv {
            schema_doc: &schema_doc,
            catalog: &effective_catalog,
            policy: Some(&policy),
            has_pii_raw_read: caller.has_pii_raw || raw_pii,
            knowledge_results: &knowledge_map,
            options: axpoint_analytics::CompileAxqlOptions { duckpgq_available },
        };
        let first_artifact =
            axpoint_analytics::compile_parsed_axql_with_options(&parsed, req, compile_env)?;
        let is_builder_token = caller
            .auth
            .is_some_and(|p| p.token_profile == axpoint_domain::enums::TokenProfile::Builder);
        let artifact = if is_builder_token
            && !first_artifact.plan.federated_live_sources.is_empty()
            && first_artifact.guarded.effective_max_rows > 500
        {
            let capped_req = AxqlQueryRequest {
                max_rows: Some(500),
                ..req.clone()
            };
            axpoint_analytics::compile_parsed_axql_with_options(&parsed, &capped_req, compile_env)?
        } else {
            first_artifact
        };
        Ok((artifact, raw_pii))
    })
    .await
}

async fn compile_axql_with_caller(
    state: &AppState,
    caller: CallerCtx<'_>,
    req: AxqlQueryRequest,
) -> Result<AxqlCompilePlan, AppError> {
    let (catalog, _, _, _) =
        load_tenant_catalog_and_live(state, caller.tenant_id, caller.has_live).await?;
    let duckpgq_available = axpoint_analytics::probe_duckpgq_available();
    let (artifact, _) =
        compile_axql_artifact_for_caller(state, &caller, &req, &catalog, duckpgq_available).await?;
    Ok(artifact.plan)
}

async fn execute_axql_with_telemetry(
    state: &AppState,
    caller: CallerCtx<'_>,
    req: AxqlQueryRequest,
) -> Result<AxqlQueryResponse, AppError> {
    let started = Instant::now();
    let (session, catalog) =
        acquire_tenant_session(state, caller.tenant_id, caller.has_live).await?;
    let duckpgq_available = session.duckpgq_available();

    let outcome = async {
        let (artifact, raw_pii) =
            compile_axql_artifact_for_caller(state, &caller, &req, &catalog, duckpgq_available)
                .await?;
        let resp = axpoint_analytics::execute_compiled_axql(
            &session,
            artifact,
            &catalog,
            req.timeout_ms,
            req.reveal_pii,
            caller.has_pii_raw || raw_pii,
        )
        .await?;
        Ok::<_, AppError>((resp, raw_pii))
    }
    .await;

    match outcome {
        Ok((resp, raw_pii)) => {
            record_axql_history_and_audit_ok(state, &caller, &req, &resp, raw_pii).await;
            Ok(resp)
        }
        Err(err) => {
            let elapsed = i64::try_from(started.elapsed().as_millis()).ok();
            record_axql_history_and_audit_err(state, &caller, &req.axql, elapsed, &err).await;
            Err(err)
        }
    }
}

async fn record_axql_history_and_audit_ok(
    state: &AppState,
    caller: &CallerCtx<'_>,
    req: &AxqlQueryRequest,
    resp: &AxqlQueryResponse,
    raw_pii: bool,
) {
    if let Err(err) = state
        .store
        .record_query_history(
            caller.tenant_id,
            NewQueryHistoryEntry {
                user_id: (!caller.user_id.is_nil()).then_some(caller.user_id),
                kind: QueryHistoryKind::Sql,
                sql_text: req.axql.clone(),
                status: QueryHistoryStatus::Succeeded,
                row_count: i64::try_from(resp.result.row_count).ok(),
                duration_ms: i64::try_from(resp.result.duration_ms).ok(),
                error_code: None,
            },
        )
        .await
    {
        tracing::warn!(error = %err, "record_query_history for axql failed");
    }
    record_audit_and_flush(
        state,
        caller,
        AuditAction::QuerySql,
        String::from("analytics:axql"),
        200,
        serde_json::json!({
            "row_count": resp.result.row_count,
            "truncated": resp.result.truncated,
            "fanout_protected": resp.plan.fanout_protected,
            "reveal_pii": req.reveal_pii,
            "raw_pii": raw_pii,
        }),
    )
    .await;
}

async fn record_axql_history_and_audit_err(
    state: &AppState,
    caller: &CallerCtx<'_>,
    axql_text: &str,
    elapsed_ms: Option<i64>,
    err: &AppError,
) {
    if let Err(hist_err) = state
        .store
        .record_query_history(
            caller.tenant_id,
            NewQueryHistoryEntry {
                user_id: (!caller.user_id.is_nil()).then_some(caller.user_id),
                kind: QueryHistoryKind::Sql,
                sql_text: String::from(axql_text),
                status: classify_history_status(err),
                row_count: None,
                duration_ms: elapsed_ms,
                error_code: Some(String::from(err.error_code())),
            },
        )
        .await
    {
        tracing::warn!(error = %hist_err, "record_query_history for axql error failed");
    }
    record_audit_and_flush(
        state,
        caller,
        AuditAction::QuerySql,
        String::from("analytics:axql"),
        error_http_status_i32(err),
        serde_json::json!({ "error_code": err.error_code() }),
    )
    .await;
}

async fn compile_axql_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<AxqlQueryRequest>,
) -> Result<Json<AxqlCompilePlan>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_ip = crate::routes::auth::extract_client_ip(&headers);
    let plan = compile_axql_with_caller(
        &state,
        CallerCtx::from_auth_with_ip(&principal, client_ip),
        req,
    )
    .await?;
    Ok(Json(plan))
}

async fn run_axql_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<AxqlQueryRequest>,
) -> Result<Json<AxqlQueryResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    let client_ip = crate::routes::auth::extract_client_ip(&headers);
    let resp = execute_axql_with_telemetry(
        &state,
        CallerCtx::from_auth_with_ip(&principal, client_ip),
        req,
    )
    .await?;
    Ok(Json(resp))
}

impl AnalyticsQueryPort for AppState {
    async fn run_sql(
        &self,
        principal: &AnalyticsPrincipal,
        req: QueryRequest,
    ) -> Result<QueryResult, AppError> {
        if !principal.has_permission(Permission::DataRead) {
            return Err(AppError::Forbidden("PERMISSION_DENIED"));
        }
        execute_sql_with_telemetry(self, CallerCtx::from_analytics(principal), req).await
    }

    async fn run_saved(
        &self,
        principal: &AnalyticsPrincipal,
        id: Uuid,
        params: BTreeMap<String, serde_json::Value>,
    ) -> Result<serde_json::Value, AppError> {
        if !principal.has_permission(Permission::DataRead) {
            return Err(AppError::Forbidden("PERMISSION_DENIED"));
        }
        run_saved_query_inner(self, CallerCtx::from_analytics(principal), id, params).await
    }

    async fn run_metric(
        &self,
        principal: &AnalyticsPrincipal,
        name: &str,
        query: MetricQuery,
    ) -> Result<MetricQueryResult, AppError> {
        if !principal.has_permission(Permission::DataRead) {
            return Err(AppError::Forbidden("PERMISSION_DENIED"));
        }
        let caller = CallerCtx::from_analytics(principal);
        execute_single_metric_with_telemetry(self, &caller, name, query).await
    }

    async fn run_pivot(
        &self,
        principal: &AnalyticsPrincipal,
        spec: PivotSpec,
    ) -> Result<PivotResult, AppError> {
        if !principal.has_permission(Permission::DataRead) {
            return Err(AppError::Forbidden("PERMISSION_DENIED"));
        }
        execute_pivot_with_telemetry(self, CallerCtx::from_analytics(principal), spec).await
    }

    async fn compile_axql(
        &self,
        principal: &AnalyticsPrincipal,
        req: AxqlQueryRequest,
    ) -> Result<AxqlCompilePlan, AppError> {
        if !principal.has_permission(Permission::DataRead) {
            return Err(AppError::Forbidden("PERMISSION_DENIED"));
        }
        compile_axql_with_caller(self, CallerCtx::from_analytics(principal), req).await
    }

    async fn run_axql(
        &self,
        principal: &AnalyticsPrincipal,
        req: AxqlQueryRequest,
    ) -> Result<AxqlQueryResponse, AppError> {
        if !principal.has_permission(Permission::DataRead) {
            return Err(AppError::Forbidden("PERMISSION_DENIED"));
        }
        execute_axql_with_telemetry(self, CallerCtx::from_analytics(principal), req).await
    }

    async fn execute_panel_replay(
        &self,
        principal: &AnalyticsPrincipal,
        spec: &axpoint_domain::sim::PanelReplaySpec,
        output_series_lake_table: Option<&str>,
    ) -> Result<axpoint_domain::sim::PanelReplayExecutionOutput, AppError> {
        if !principal.has_permission(Permission::DataRead) {
            return Err(AppError::Forbidden("PERMISSION_DENIED"));
        }
        let caller = CallerCtx::from_analytics(principal);
        let policy = build_caller_policy(self, &caller, false).await?;
        let (catalog, _, _, live_specs) =
            load_tenant_catalog_and_live(self, &principal.tenant_id, caller.has_live).await?;
        axpoint_analytics::execute_panel_replay_with_pool(
            &self.analytics_pool,
            &principal.tenant_id,
            catalog,
            &live_specs,
            Some(&policy),
            spec,
            output_series_lake_table,
        )
        .await
    }

    async fn load_replay_series(
        &self,
        principal: &AnalyticsPrincipal,
        replay_id: Uuid,
        series_lake_table: &str,
    ) -> Result<axpoint_domain::sim::SimReplaySeriesResponse, AppError> {
        if !principal.has_permission(Permission::DataRead) {
            return Err(AppError::Forbidden("PERMISSION_DENIED"));
        }
        axpoint_analytics::load_replay_series_with_pool(
            &self.analytics_pool,
            &principal.tenant_id,
            replay_id,
            series_lake_table,
        )
        .await
    }

    async fn evaluate_tabular_score(
        &self,
        tenant_id: &str,
        req: &axpoint_domain::analytics::SidecarScoreEvaluateRequest,
    ) -> Result<axpoint_domain::analytics::SidecarScoreEvaluateResponse, AppError> {
        SidecarPort::evaluate_tabular_score(&*self.sidecar, tenant_id, req).await
    }

    async fn train_tabular_ranker(
        &self,
        tenant_id: &str,
        req: &axpoint_domain::analytics::SidecarScoreTrainRequest,
    ) -> Result<axpoint_domain::analytics::SidecarScoreTrainResponse, AppError> {
        SidecarPort::train_tabular_ranker(&*self.sidecar, tenant_id, req).await
    }
}

impl axpoint_domain::ports::FlowSqlMaterializePort for AppState {
    fn materialize_sql_dataset<'a>(
        &'a self,
        principal: &'a AnalyticsPrincipal,
        dataset_name: &'a str,
        sql: &'a str,
    ) -> axpoint_domain::platform::BoxFuture<'a, Uuid> {
        Box::pin(async move {
            if !principal.has_permission(Permission::DataSync) {
                return Err(AppError::Forbidden("PERMISSION_DENIED"));
            }

            let (catalog, all_datasets, _, live_specs) =
                load_tenant_catalog_and_live(self, &principal.tenant_id, false).await?;

            if let Some(existing) = all_datasets.iter().find(|ds| ds.name == dataset_name) {
                if existing.source_kind != SourceKind::DerivedView {
                    return Err(AppError::Conflict("NAME_CONFLICT"));
                }
                let _ = self
                    .store
                    .enqueue_sync_job(&principal.tenant_id, existing.id)
                    .await?;
                return Ok(existing.id);
            }

            validate_target_dataset_name(dataset_name, &catalog)?;
            let session = self
                .analytics_pool
                .get_or_try_init(&principal.tenant_id, catalog.clone(), &live_specs)
                .await?;
            let plan = preview_transform_sql(&session, &catalog, sql, &[], None).await?;

            let existing_deps = extract_existing_derived_deps(&all_datasets);
            ensure_no_dependency_cycle(Uuid::new_v4(), &plan.depends_on, &existing_deps)?;

            let dataset = self
                .store
                .create_dataset(
                    &principal.tenant_id,
                    Some(principal.user_id),
                    CreateDatasetRequest {
                        connection_id: None,
                        name: String::from(dataset_name),
                        display_name: String::from(dataset_name),
                        description: String::from("Materialized by AxFlow SQL_TRANSFORM"),
                        source_kind: SourceKind::DerivedView,
                        source_ref: serde_json::json!({
                            "sql": plan.materialized_sql,
                            "clean_sql": plan.clean_sql,
                            "depends_on": plan.depends_on,
                        }),
                        sync_mode: SyncMode::Snapshot,
                        primary_key: Vec::new(),
                        cursor_column: None,
                        delete_column: None,
                        schema_policy: SchemaPolicy::Evolve,
                        schedule_cron: None,
                        continuous_stream: false,
                        cdc_slot_meta: serde_json::json!({}),
                        tags: vec![String::from("derived"), String::from("axflow")],
                    },
                )
                .await?;

            let _ = self
                .store
                .enqueue_sync_job(&principal.tenant_id, dataset.id)
                .await?;
            refresh_cached_tenant_catalog(self, &principal.tenant_id).await;
            Ok(dataset.id)
        })
    }
}

async fn list_score_models_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiQuery(query): ApiQuery<ScoreModelListQuery>,
) -> Result<Json<PaginatedList<ScoreModelRecord>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let list = state
        .store
        .list_score_models(&principal.tenant_id, query)
        .await?;
    Ok(Json(list))
}

async fn get_score_model_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<ScoreModelRecord>, HttpError> {
    principal.require(Permission::DataRead)?;
    let rec = state
        .store
        .get_score_model(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("SCORE_MODEL_NOT_FOUND"))?;
    Ok(Json(rec))
}

async fn register_score_model_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiJson(mut req): ApiJson<NewScoreModelInput>,
) -> Result<(axum::http::StatusCode, Json<ScoreModelRecord>), HttpError> {
    principal.require(Permission::DataAdmin)?;
    if req.horizon_steps < 1 || req.embargo_steps < req.horizon_steps {
        return Err(HttpError(AppError::bad(
            "INVALID_ARGUMENT",
            "embargo_steps must be >= horizon_steps and horizon_steps >= 1",
        )));
    }
    req.maturity = axpoint_domain::enums::DesignMaturity::Proposed;
    req.created_by = (!principal.user_id.is_nil()).then_some(principal.user_id);
    let rec = state
        .store
        .register_score_model(&principal.tenant_id, req)
        .await?;
    Ok((axum::http::StatusCode::CREATED, Json(rec)))
}

async fn promote_score_model_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<PromoteScoreModelResponse>, HttpError> {
    principal.require(Permission::DataAdmin)?;
    if principal.token_profile == axpoint_domain::enums::TokenProfile::Builder {
        return Err(HttpError(AppError::Forbidden(
            "BUILDER_TOKEN_PROD_FORBIDDEN",
        )));
    }
    let resp = state
        .store
        .promote_score_model(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("SCORE_MODEL_NOT_FOUND"))?;
    state.audit.record(AuditRecord {
        tenant_id: principal.tenant_id.clone(),
        user_id: (!principal.user_id.is_nil()).then_some(principal.user_id),
        username: principal.username.clone(),
        action: AuditAction::ScoreModelPromote,
        resource_ref: format!("score_model:{}", resp.model.id),
        status_code: 200,
        client_ip: String::from("127.0.0.1"),
        trace_id: current_trace_id(),
        detail_json: serde_json::json!({
            "model_key": resp.model.model_key,
            "demoted_model_id": resp.demoted_model_id,
        }),
        created_at: Utc::now(),
    });
    if let Err(err) = state.audit.flush().await {
        tracing::warn!(error = %err, "score model promote audit flush failed");
    }
    Ok(Json(resp))
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ListForecastRunsQuery {
    limit: Option<u32>,
}

/// Validates embargo invariants, executes `SidecarPort::run_forecast`, and persists [`ForecastRunRecord`].
///
/// # Errors
/// Returns `400 INVALID_ARGUMENT` on malformed fields or anti-leakage embargo violation, or
/// upstream/database errors.
pub(crate) async fn execute_forecast_run_with_sidecar<S: SidecarPort>(
    store: &axpoint_db::PgStore,
    sidecar: &S,
    tenant_id: &str,
    created_by: Option<Uuid>,
    req: &ForecastRunRequest,
) -> Result<ForecastRunResponse, AppError> {
    validate_forecast_run_request(req)?;
    let mut resp = sidecar.run_forecast(tenant_id, req).await?;
    let spec_json = serde_json::to_value(req).map_err(|err| {
        AppError::bad(
            "INVALID_ARGUMENT",
            format!("serialize forecast spec: {err}"),
        )
    })?;
    let record = ForecastRunRecord {
        id: Uuid::new_v4(),
        dataset_name: req.dataset_name.trim().to_owned(),
        model_kind: req.model_kind,
        reconciliation: req.reconciliation,
        horizon_steps: req.horizon_steps,
        embargo_steps: req.embargo_steps,
        conformal_alpha: req.conformal_alpha,
        status: String::from("SUCCEEDED"),
        spec_json,
        metrics_json: resp.metrics_json.clone(),
        output_dataset: resp
            .output_dataset
            .clone()
            .or_else(|| req.output_dataset.clone()),
        created_by,
        created_at: Utc::now(),
    };
    let saved = store.save_forecast_run(tenant_id, &record).await?;
    resp.run_id = Some(saved.id);
    Ok(resp)
}

fn validate_forecast_run_request(req: &ForecastRunRequest) -> Result<(), AppError> {
    if req.dataset_name.trim().is_empty()
        || req.time_col.trim().is_empty()
        || req.entity_col.trim().is_empty()
        || req.value_col.trim().is_empty()
    {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "dataset_name, time_col, entity_col, and value_col must be non-empty",
        ));
    }
    if !(1..=365).contains(&req.horizon_steps) {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!(
                "horizon_steps must be in 1..=365, got {}",
                req.horizon_steps
            ),
        ));
    }
    if req.embargo_steps < 0 {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "embargo_steps must be >= 0",
        ));
    }
    if req.model_kind == ForecastModelKind::LightgbmConformal
        && req.embargo_steps < req.horizon_steps
    {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!(
                "embargo_steps ({}) must be >= horizon_steps ({}) for LIGHTGBM_CONFORMAL",
                req.embargo_steps, req.horizon_steps
            ),
        ));
    }
    if let Some(alpha) = req.conformal_alpha
        && (!alpha.is_finite() || alpha <= 0.0 || alpha >= 0.5)
    {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("conformal_alpha must be in (0.0, 0.5), got {alpha}"),
        ));
    }
    Ok(())
}

async fn run_forecast_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<ForecastRunRequest>,
) -> Result<Json<ForecastRunResponse>, HttpError> {
    principal.require(Permission::DataRead)?;
    let user_id = (!principal.user_id.is_nil()).then_some(principal.user_id);
    let resp = execute_forecast_run_with_sidecar(
        &state.store,
        state.sidecar.as_ref(),
        &principal.tenant_id,
        user_id,
        &req,
    )
    .await?;

    state.audit.record(AuditRecord {
        tenant_id: principal.tenant_id.clone(),
        user_id,
        username: principal.username.clone(),
        action: AuditAction::ForecastRun,
        resource_ref: format!("forecast:{}", req.dataset_name.trim()),
        status_code: 200,
        client_ip: crate::routes::auth::extract_client_ip(&headers),
        trace_id: current_trace_id(),
        detail_json: serde_json::json!({
            "run_id": resp.run_id,
            "model_kind": resp.model_kind,
            "horizon_steps": req.horizon_steps,
            "embargo_steps": req.embargo_steps,
        }),
        created_at: Utc::now(),
    });
    if let Err(err) = state.audit.flush().await {
        tracing::warn!(error = %err, "forecast run audit flush failed");
    }
    Ok(Json(resp))
}

async fn list_forecast_runs_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiQuery(query): ApiQuery<ListForecastRunsQuery>,
) -> Result<Json<Vec<ForecastRunRecord>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let runs = state
        .store
        .list_forecast_runs(&principal.tenant_id, query.limit.unwrap_or(50))
        .await?;
    Ok(Json(runs))
}

#[cfg(test)]
mod step49_unit_tests {
    use super::*;
    use axpoint_domain::enums::ForecastReconciliation;

    #[test]
    fn lightgbm_conformal_enforces_embargo_ge_horizon() {
        let bad_req = ForecastRunRequest {
            dataset_name: String::from("sales_daily"),
            time_col: String::from("dt"),
            entity_col: String::from("sku"),
            value_col: String::from("qty"),
            model_kind: ForecastModelKind::LightgbmConformal,
            reconciliation: ForecastReconciliation::None,
            horizon_steps: 14,
            embargo_steps: 7,
            conformal_alpha: Some(0.1),
            hierarchy_edges: Vec::new(),
            season_length: Some(7),
            output_dataset: None,
            random_seed: 42,
        };
        let err = validate_forecast_run_request(&bad_req);
        assert!(matches!(
            err,
            Err(AppError::BadRequest {
                code: "INVALID_ARGUMENT",
                ..
            })
        ));

        let ok_req = ForecastRunRequest {
            embargo_steps: 14,
            ..bad_req
        };
        assert!(validate_forecast_run_request(&ok_req).is_ok());
    }
}

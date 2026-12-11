//! Parameterized Data API publishing, runtime JSON/CSV/GeoJSON consumer endpoints,
//! `OpenAPI` 3.1 generator, and built-in reference dimension installer routes.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axpoint_domain::AppError;
use axpoint_domain::analytics::{
    CreateDataApiRequest, DataApiCallLog, DataApiEndpoint, NewDataApiCallInput, QueryParamSpec,
    QueryRequest, QueryResult, UpdateDataApiRequest,
};
use axpoint_domain::axhub::{
    CreateDatasetRequest, DatasetListQuery, InstallReferenceResponse,
    InstallReferenceSidecarRequest, ReferenceDatasetItem, SchemaPolicy, UpdateColumnMetaRequest,
};
use axpoint_domain::enums::{DataType, Permission, PiiCategory, SourceKind, SyncMode};
use axpoint_domain::ports::{AnalyticsRepository as _, DatasetRepository as _, SidecarPort as _};
use axpoint_security::AuthPrincipal;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use uuid::Uuid;

use crate::routes::analytics::{
    execute_sql_for_auth, refresh_cached_tenant_catalog, validate_data_api_sql,
};
use crate::routes::auth::extract_client_ip;
use crate::state::{ApiJson, ApiPath, ApiQuery, AppState, HttpError};

static DATA_API_RPM_BUCKETS: LazyLock<Mutex<HashMap<String, VecDeque<Instant>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Builds Data API + Reference Dimension sub-router mounted under `/api`.
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/analytics/data-apis",
            get(list_data_apis_handler).post(create_data_api_handler),
        )
        .route(
            "/analytics/data-apis/{id}",
            get(get_data_api_handler)
                .patch(update_data_api_handler)
                .delete(delete_data_api_handler),
        )
        .route(
            "/analytics/data-apis/{id}/test",
            post(test_data_api_handler),
        )
        .route(
            "/analytics/data-apis/{id}/calls",
            get(list_data_api_calls_handler),
        )
        .route(
            "/data-api/{tenant_id}/{slug}",
            get(invoke_data_api_get_handler).post(invoke_data_api_post_handler),
        )
        .route(
            "/data-api/{tenant_id}/{slug}/openapi",
            get(data_api_openapi_handler),
        )
        .route(
            "/axhub/reference-datasets",
            get(list_reference_datasets_handler),
        )
        .route(
            "/axhub/reference-datasets/{key}/install",
            post(install_reference_dataset_handler),
        )
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CallsLimitQuery {
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TestDataApiRequest {
    #[serde(default)]
    params: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

fn check_rate_limit(bucket_key: &str, rpm_limit: i32) -> Result<(), AppError> {
    let cap = usize::try_from(rpm_limit.max(1)).unwrap_or(120);
    let now = Instant::now();
    let window = Duration::from_secs(60);
    let mut guard = DATA_API_RPM_BUCKETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let ring = guard.entry(bucket_key.to_owned()).or_default();
    while ring
        .front()
        .is_some_and(|ts| now.duration_since(*ts) >= window)
    {
        let _ = ring.pop_front();
    }
    if ring.len() >= cap {
        return Err(AppError::RateLimited);
    }
    ring.push_back(now);
    Ok(())
}

async fn list_data_apis_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<Vec<DataApiEndpoint>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let items = state.store.list_data_apis(&principal.tenant_id).await?;
    Ok(Json(items))
}

async fn get_data_api_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<DataApiEndpoint>, HttpError> {
    principal.require(Permission::DataRead)?;
    let item = state
        .store
        .get_data_api(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("DATA_API_NOT_FOUND"))?;
    Ok(Json(item))
}

async fn create_data_api_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiJson(req): ApiJson<CreateDataApiRequest>,
) -> Result<(StatusCode, Json<DataApiEndpoint>), HttpError> {
    principal.require(Permission::DataSync)?;
    validate_data_api_sql(
        &state,
        &principal.tenant_id,
        &req.sql_template,
        &req.params_schema,
    )
    .await?;
    let created = state
        .store
        .create_data_api(&principal.tenant_id, Some(principal.user_id), req)
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_data_api_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<UpdateDataApiRequest>,
) -> Result<Json<DataApiEndpoint>, HttpError> {
    principal.require(Permission::DataSync)?;
    let existing = state
        .store
        .get_data_api(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("DATA_API_NOT_FOUND"))?;
    let next_sql = req
        .sql_template
        .as_deref()
        .unwrap_or(&existing.sql_template);
    let next_params = req
        .params_schema
        .as_deref()
        .unwrap_or(&existing.params_schema);
    validate_data_api_sql(&state, &principal.tenant_id, next_sql, next_params).await?;

    let updated = state
        .store
        .update_data_api(&principal.tenant_id, id, req)
        .await?
        .ok_or(AppError::NotFound("DATA_API_NOT_FOUND"))?;
    Ok(Json(updated))
}

async fn delete_data_api_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<serde_json::Value>, HttpError> {
    principal.require(Permission::DataSync)?;
    let deleted = state
        .store
        .delete_data_api(&principal.tenant_id, id)
        .await?;
    if !deleted {
        return Err(HttpError(AppError::NotFound("DATA_API_NOT_FOUND")));
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

async fn list_data_api_calls_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiQuery(q): ApiQuery<CallsLimitQuery>,
) -> Result<Json<Vec<DataApiCallLog>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let logs = state
        .store
        .list_data_api_calls(&principal.tenant_id, id, q.limit.unwrap_or(50))
        .await?;
    Ok(Json(logs))
}

async fn test_data_api_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<TestDataApiRequest>,
) -> Result<Response, HttpError> {
    principal.require(Permission::DataRead)?;
    let api = state
        .store
        .get_data_api(&principal.tenant_id, id)
        .await?
        .ok_or(AppError::NotFound("DATA_API_NOT_FOUND"))?;
    let format = normalize_output_format(req.format.as_deref())?;
    let ip = extract_client_ip(&headers);
    execute_and_render_data_api(&state, &principal, ip, &api, req.params, format, req.limit).await
}

async fn invoke_data_api_get_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath((tenant_id, slug)): ApiPath<(String, String)>,
    Query(raw_query): Query<BTreeMap<String, String>>,
) -> Result<Response, HttpError> {
    let api = authorize_runtime_api(&state, &principal, &tenant_id, &slug).await?;
    let mut format_raw = raw_query.get("_format").map(String::as_str);
    let declared_names: std::collections::BTreeSet<&str> =
        api.params_schema.iter().map(|p| p.name.as_str()).collect();
    if format_raw.is_none() && !declared_names.contains("format") {
        format_raw = raw_query.get("format").map(String::as_str);
    }
    let format = normalize_output_format(format_raw)?;
    let limit_override = raw_query
        .get("_limit")
        .and_then(|s| s.trim().parse::<u32>().ok());

    let mut params = BTreeMap::new();
    for (k, v) in &raw_query {
        if k.starts_with('_') || (k == "format" && !declared_names.contains("format")) {
            continue;
        }
        let coerced = coerce_query_string_param(k, v, &api.params_schema)?;
        params.insert(k.clone(), coerced);
    }

    let ip = extract_client_ip(&headers);
    execute_and_render_data_api(&state, &principal, ip, &api, params, format, limit_override).await
}

async fn invoke_data_api_post_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    principal: AuthPrincipal,
    ApiPath((tenant_id, slug)): ApiPath<(String, String)>,
    Query(raw_query): Query<BTreeMap<String, String>>,
    body: Bytes,
) -> Result<Response, HttpError> {
    let api = authorize_runtime_api(&state, &principal, &tenant_id, &slug).await?;
    let mut body_map: BTreeMap<String, serde_json::Value> =
        if body.is_empty() || body.iter().all(u8::is_ascii_whitespace) {
            BTreeMap::new()
        } else {
            serde_json::from_slice(&body).map_err(|err| {
                AppError::bad("INVALID_ARGUMENT", format!("invalid JSON payload: {err}"))
            })?
        };

    let format_from_body = body_map
        .remove("_format")
        .and_then(|v| v.as_str().map(String::from));
    let format_raw = format_from_body
        .as_deref()
        .or_else(|| raw_query.get("_format").map(String::as_str))
        .or_else(|| raw_query.get("format").map(String::as_str));
    let format = normalize_output_format(format_raw)?;

    let limit_override = body_map
        .remove("_limit")
        .and_then(|v| v.as_u64().and_then(|n| u32::try_from(n).ok()))
        .or_else(|| {
            raw_query
                .get("_limit")
                .and_then(|s| s.trim().parse::<u32>().ok())
        });

    let ip = extract_client_ip(&headers);
    execute_and_render_data_api(
        &state,
        &principal,
        ip,
        &api,
        body_map,
        format,
        limit_override,
    )
    .await
}

async fn authorize_runtime_api(
    state: &AppState,
    principal: &AuthPrincipal,
    tenant_id: &str,
    slug: &str,
) -> Result<DataApiEndpoint, AppError> {
    principal.require(Permission::DataRead)?;
    if principal.tenant_id != tenant_id.trim() {
        return Err(AppError::Forbidden("TENANT_MISMATCH"));
    }
    let api = state
        .store
        .get_data_api_by_slug(&principal.tenant_id, slug)
        .await?
        .ok_or(AppError::NotFound("DATA_API_NOT_FOUND"))?;
    if !api.enabled {
        return Err(AppError::NotFound("DATA_API_DISABLED"));
    }
    let bucket_key = format!("{}:{}:{}", principal.tenant_id, api.slug, principal.user_id);
    check_rate_limit(&bucket_key, api.rate_limit_rpm)?;
    Ok(api)
}

fn normalize_output_format(raw: Option<&str>) -> Result<&'static str, AppError> {
    match raw.map_or("json", str::trim).to_ascii_lowercase().as_str() {
        "" | "json" => Ok("json"),
        "csv" => Ok("csv"),
        "geojson" => Ok("geojson"),
        other => Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("unsupported format '{other}': expected json, csv, or geojson"),
        )),
    }
}

fn coerce_query_string_param(
    key: &str,
    raw: &str,
    schema: &[QueryParamSpec],
) -> Result<serde_json::Value, AppError> {
    let dt = schema.iter().find(|p| p.name == key).map(|p| p.data_type);
    match dt {
        Some(DataType::Int64) => raw
            .trim()
            .parse::<i64>()
            .map(serde_json::Value::from)
            .map_err(|_| AppError::bad("INVALID_ARGUMENT", format!("param '{key}' must be INT64"))),
        Some(DataType::Float64 | DataType::Decimal) => raw
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(serde_json::Value::Number)
            .ok_or_else(|| {
                AppError::bad("INVALID_ARGUMENT", format!("param '{key}' must be FLOAT64"))
            }),
        Some(DataType::Boolean) => match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Ok(serde_json::Value::Bool(true)),
            "false" | "0" => Ok(serde_json::Value::Bool(false)),
            _ => Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!("param '{key}' must be BOOLEAN"),
            )),
        },
        _ => Ok(serde_json::Value::String(raw.to_owned())),
    }
}

fn bind_and_validate_params(
    mut incoming: BTreeMap<String, serde_json::Value>,
    schema: &[QueryParamSpec],
) -> Result<BTreeMap<String, serde_json::Value>, AppError> {
    for decl in schema {
        if !incoming.contains_key(&decl.name) {
            if let Some(ref def_val) = decl.default {
                incoming.insert(decl.name.clone(), def_val.clone());
            } else {
                return Err(AppError::bad(
                    "MISSING_PARAMETER",
                    format!("required parameter '{}' is missing", decl.name),
                ));
            }
        }
    }
    Ok(incoming)
}

struct CallLogDraft<'a> {
    api_id: Uuid,
    format: &'a str,
    status_code: i32,
    row_count: i32,
    started: Instant,
    params_json: serde_json::Value,
    error_code: Option<&'a str>,
}

async fn execute_and_render_data_api(
    state: &AppState,
    principal: &AuthPrincipal,
    client_ip: String,
    api: &DataApiEndpoint,
    raw_params: BTreeMap<String, serde_json::Value>,
    format: &'static str,
    limit_override: Option<u32>,
) -> Result<Response, HttpError> {
    let started = Instant::now();
    let params = match bind_and_validate_params(raw_params, &api.params_schema) {
        Ok(p) => p,
        Err(err) => {
            log_api_call_best_effort(
                state,
                principal,
                CallLogDraft {
                    api_id: api.id,
                    format,
                    status_code: 400,
                    row_count: 0,
                    started,
                    params_json: serde_json::json!({}),
                    error_code: Some(err.error_code()),
                },
            )
            .await;
            return Err(HttpError(err));
        }
    };
    let params_snapshot = serde_json::to_value(&params).unwrap_or_else(|_| serde_json::json!({}));
    let api_max = u32::try_from(api.max_rows.clamp(1, 50_000)).unwrap_or(1_000);
    let eff_limit = limit_override.map_or(api_max, |l| l.clamp(1, api_max));

    let qr = match execute_sql_for_auth(
        state,
        principal,
        client_ip,
        QueryRequest {
            sql: api.sql_template.clone(),
            params,
            max_rows: Some(eff_limit),
            ..QueryRequest::default()
        },
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            log_api_call_best_effort(
                state,
                principal,
                CallLogDraft {
                    api_id: api.id,
                    format,
                    status_code: 400,
                    row_count: 0,
                    started,
                    params_json: params_snapshot,
                    error_code: Some(err.error_code()),
                },
            )
            .await;
            return Err(HttpError(err));
        }
    };

    let row_count_i32 = i32::try_from(qr.row_count).unwrap_or(i32::MAX);
    log_api_call_best_effort(
        state,
        principal,
        CallLogDraft {
            api_id: api.id,
            format,
            status_code: 200,
            row_count: row_count_i32,
            started,
            params_json: params_snapshot,
            error_code: None,
        },
    )
    .await;

    let resp = match format {
        "csv" => render_csv_response(&api.slug, &qr),
        "geojson" => render_geojson_response(&api.slug, &qr)?,
        _ => Json(serde_json::json!({
            "api": api.slug,
            "name": api.name,
            "format": "json",
            "columns": qr.columns,
            "rows": qr.rows,
            "row_count": qr.row_count,
            "truncated": qr.truncated,
            "duration_ms": qr.duration_ms,
        }))
        .into_response(),
    };
    Ok(resp)
}

async fn log_api_call_best_effort(
    state: &AppState,
    principal: &AuthPrincipal,
    draft: CallLogDraft<'_>,
) {
    let duration_ms = i64::try_from(draft.started.elapsed().as_millis()).unwrap_or(0);
    if let Err(err) = state
        .store
        .record_data_api_call(
            &principal.tenant_id,
            NewDataApiCallInput {
                api_id: draft.api_id,
                caller_user_id: (!principal.user_id.is_nil()).then_some(principal.user_id),
                format: String::from(draft.format),
                status_code: draft.status_code,
                row_count: draft.row_count,
                duration_ms,
                params_json: draft.params_json,
                error_code: draft.error_code.map(String::from),
            },
        )
        .await
    {
        tracing::warn!(error = %err, api_id = %draft.api_id, "record_data_api_call failed");
    }
}

fn csv_escape_cell(val: &serde_json::Value) -> String {
    let raw = match val {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        other => other.to_string(),
    };
    if raw.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", raw.replace('"', "\"\""))
    } else {
        raw
    }
}

fn render_csv_response(slug: &str, qr: &QueryResult) -> Response {
    let mut buf = String::from("\u{FEFF}");
    for (idx, col) in qr.columns.iter().enumerate() {
        if idx > 0 {
            buf.push(',');
        }
        buf.push_str(&csv_escape_cell(&serde_json::Value::String(
            col.name.clone(),
        )));
    }
    buf.push_str("\r\n");

    for row in &qr.rows {
        for (idx, col) in qr.columns.iter().enumerate() {
            if idx > 0 {
                buf.push(',');
            }
            let cell = row.get(&col.name).unwrap_or(&serde_json::Value::Null);
            buf.push_str(&csv_escape_cell(cell));
        }
        buf.push_str("\r\n");
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{slug}.csv\"")) {
        headers.insert(CONTENT_DISPOSITION, cd);
    }
    (StatusCode::OK, headers, buf).into_response()
}

fn detect_geo_columns(qr: &QueryResult) -> Option<(String, String)> {
    const CANDIDATE_PAIRS: &[(&str, &str)] = &[
        ("lng", "lat"),
        ("lng", "lat_deg"),
        ("center_lng", "center_lat"),
        ("last_lng", "last_lat"),
        ("start_lng", "start_lat"),
        ("end_lng", "end_lat"),
        ("lon", "lat"),
        ("longitude", "latitude"),
    ];
    let lower_map: HashMap<String, String> = qr
        .columns
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c.name.clone()))
        .collect();
    for (lng_k, lat_k) in CANDIDATE_PAIRS {
        if let (Some(lng_c), Some(lat_c)) = (lower_map.get(*lng_k), lower_map.get(*lat_k)) {
            return Some((lng_c.clone(), lat_c.clone()));
        }
    }
    None
}

fn render_geojson_response(slug: &str, qr: &QueryResult) -> Result<Response, AppError> {
    let Some((lng_col, lat_col)) = detect_geo_columns(qr) else {
        return Err(AppError::bad(
            "GEO_COLUMNS_MISSING",
            "GeoJSON export requires coordinate columns such as (lng, lat) or (center_lng, center_lat)",
        ));
    };
    let mut features = Vec::with_capacity(qr.rows.len());
    for row in &qr.rows {
        let lng = row.get(&lng_col).and_then(serde_json::Value::as_f64);
        let lat = row.get(&lat_col).and_then(serde_json::Value::as_f64);
        let geometry = match (lng, lat) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => serde_json::json!({
                "type": "Point",
                "coordinates": [x, y],
            }),
            _ => serde_json::Value::Null,
        };
        features.push(serde_json::json!({
            "type": "Feature",
            "geometry": geometry,
            "properties": row,
        }));
    }
    let fc = serde_json::json!({
        "type": "FeatureCollection",
        "name": slug,
        "features": features,
    });
    let payload = serde_json::to_string(&fc)
        .map_err(|err| AppError::Config(format!("serialize geojson failed: {err}")))?;
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/geo+json; charset=utf-8"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{slug}.geojson\"")) {
        headers.insert(CONTENT_DISPOSITION, cd);
    }
    Ok((StatusCode::OK, headers, payload).into_response())
}

async fn data_api_openapi_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath((tenant_id, slug)): ApiPath<(String, String)>,
) -> Result<Json<serde_json::Value>, HttpError> {
    principal.require(Permission::DataRead)?;
    if principal.tenant_id != tenant_id.trim() {
        return Err(HttpError(AppError::Forbidden("TENANT_MISMATCH")));
    }
    let api = state
        .store
        .get_data_api_by_slug(&principal.tenant_id, &slug)
        .await?
        .ok_or(AppError::NotFound("DATA_API_NOT_FOUND"))?;

    let mut query_params = vec![
        serde_json::json!({
            "name": "_format",
            "in": "query",
            "required": false,
            "schema": { "type": "string", "enum": ["json", "csv", "geojson"], "default": "json" },
            "description": "Response serialization format"
        }),
        serde_json::json!({
            "name": "_limit",
            "in": "query",
            "required": false,
            "schema": { "type": "integer", "minimum": 1, "maximum": api.max_rows, "default": api.max_rows },
            "description": "Maximum number of rows to return"
        }),
    ];
    let mut body_props = serde_json::Map::new();
    let mut required_props = Vec::new();
    for p in &api.params_schema {
        let oa_type = match p.data_type {
            DataType::Int64 => "integer",
            DataType::Float64 | DataType::Decimal => "number",
            DataType::Boolean => "boolean",
            _ => "string",
        };
        let mut schema_obj = serde_json::json!({ "type": oa_type });
        if let Some(ref def) = p.default
            && let Some(m) = schema_obj.as_object_mut()
        {
            m.insert(String::from("default"), def.clone());
        } else {
            required_props.push(serde_json::Value::String(p.name.clone()));
        }
        query_params.push(serde_json::json!({
            "name": p.name,
            "in": "query",
            "required": p.default.is_none(),
            "schema": schema_obj,
        }));
        body_props.insert(p.name.clone(), schema_obj);
    }

    let path_key = format!("/api/data-api/{}/{}", principal.tenant_id, api.slug);
    let doc = serde_json::json!({
        "openapi": "3.1.0",
        "info": {
            "title": api.name,
            "description": api.description,
            "version": "1.0.0",
        },
        "components": {
            "securitySchemes": {
                "BearerAuth": { "type": "http", "scheme": "bearer" },
                "ApiKeyAuth": { "type": "apiKey", "in": "header", "name": "X-API-Key" }
            }
        },
        "security": [{ "BearerAuth": [] }, { "ApiKeyAuth": [] }],
        "paths": {
            path_key: {
                "get": {
                    "summary": api.name,
                    "parameters": query_params,
                    "responses": { "200": { "description": "Query result (JSON / CSV / GeoJSON)" } }
                },
                "post": {
                    "summary": api.name,
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": body_props,
                                    "required": required_props
                                }
                            }
                        }
                    },
                    "responses": { "200": { "description": "Query result (JSON / CSV / GeoJSON)" } }
                }
            }
        }
    });
    Ok(Json(doc))
}

async fn list_reference_datasets_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Json<Vec<ReferenceDatasetItem>>, HttpError> {
    principal.require(Permission::DataRead)?;
    let catalog = state.sidecar.list_reference_catalog().await?;
    let existing = state
        .store
        .list_datasets(
            &principal.tenant_id,
            DatasetListQuery {
                limit: Some(200),
                ..DatasetListQuery::default()
            },
        )
        .await?;
    let by_name: HashMap<String, Uuid> =
        existing.items.into_iter().map(|d| (d.name, d.id)).collect();

    let items = catalog
        .into_iter()
        .map(|spec| {
            let ds_id = by_name.get(&spec.dataset_name).copied();
            ReferenceDatasetItem {
                installed: ds_id.is_some(),
                dataset_id: ds_id,
                spec,
            }
        })
        .collect();
    Ok(Json(items))
}

async fn persist_reference_column_descriptions(
    state: &AppState,
    tenant_id: &str,
    dataset_id: Uuid,
    schema: &[axpoint_domain::axhub::ColumnProfile],
) {
    for col in schema {
        if let Err(err) = state
            .store
            .update_column_meta(
                tenant_id,
                dataset_id,
                &col.name,
                UpdateColumnMetaRequest {
                    pii_category: Some(PiiCategory::None),
                    pii_confirmed: Some(true),
                    business_term: None,
                    description: (!col.source_comment.is_empty())
                        .then(|| col.source_comment.clone()),
                    unit: None,
                },
            )
            .await
        {
            tracing::warn!(column = %col.name, error = %err, "reference column meta update failed");
        }
    }
}

async fn install_reference_dataset_handler(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    ApiPath(key): ApiPath<String>,
) -> Result<Json<InstallReferenceResponse>, HttpError> {
    principal.require(Permission::DataSync)?;
    let catalog = state.sidecar.list_reference_catalog().await?;
    let spec = catalog
        .into_iter()
        .find(|s| s.key == key.trim())
        .ok_or(AppError::NotFound("REFERENCE_NOT_FOUND"))?;

    let existing = state
        .store
        .list_datasets(
            &principal.tenant_id,
            DatasetListQuery {
                limit: Some(200),
                ..DatasetListQuery::default()
            },
        )
        .await?;
    let ds = if let Some(found) = existing
        .items
        .into_iter()
        .find(|d| d.name == spec.dataset_name)
    {
        found
    } else {
        state
            .store
            .create_dataset(
                &principal.tenant_id,
                Some(principal.user_id),
                CreateDatasetRequest {
                    connection_id: None,
                    name: spec.dataset_name.clone(),
                    display_name: spec.display_name.clone(),
                    description: spec.description.clone(),
                    source_kind: SourceKind::FileTable,
                    source_ref: serde_json::json!({
                        "reference_key": spec.key,
                        "category": spec.category,
                    }),
                    sync_mode: SyncMode::Snapshot,
                    primary_key: Vec::new(),
                    cursor_column: None,
                    delete_column: None,
                    schema_policy: SchemaPolicy::Evolve,
                    schedule_cron: None,
                    continuous_stream: false,
                    cdc_slot_meta: serde_json::json!({}),
                    tags: spec.tags.clone(),
                },
            )
            .await?
    };

    let tz = state
        .store
        .get_tenant_timezone(&principal.tenant_id)
        .await?;
    let sidecar_res = state
        .sidecar
        .install_reference_dataset(
            &principal.tenant_id,
            &tz,
            &InstallReferenceSidecarRequest {
                tenant_id: principal.tenant_id.clone(),
                dataset_id: ds.id.to_string(),
                key: spec.key.clone(),
                lake_table: ds.lake_table.clone(),
                batch_id: Uuid::new_v4().to_string(),
            },
        )
        .await?;

    let updated = state
        .store
        .apply_reference_sync_result(&principal.tenant_id, ds.id, &sidecar_res)
        .await?;

    persist_reference_column_descriptions(
        &state,
        &principal.tenant_id,
        updated.id,
        &sidecar_res.schema,
    )
    .await;

    refresh_cached_tenant_catalog(&state, &principal.tenant_id).await;

    Ok(Json(InstallReferenceResponse {
        rows_written: sidecar_res.rows_written,
        snapshot_id: Some(sidecar_res.snapshot_id),
        dataset: updated,
    }))
}

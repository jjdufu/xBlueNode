//! Step 44 integration tests verifying `.axpack.zip` secret-stripped export & checksum-verified
//! import, two-tier `TENANT`/`PLATFORM` Controlled Capability Registry with caller-tenant LLM
//! billing and instant `SUSPENDED` circuit-breaking (`/query` + `/api/mcp/subscribed`),
//! zero-dependency TypeScript & Python typed SDK generation, MCP OAuth 2.0 `S256` PKCE token
//! exchange, and `xBlueView` incremental Copilot patching with snapshot rollback.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axpoint_agent::validate_instance_against_schema;
use axpoint_domain::enums::{DataType, PiiCategory};
use axpoint_domain::ops::{
    PackArchiveFileEntry, PackArchiveManifest, PackImportResponse, SharedListingRecord,
    SharedSubscriptionRecord,
};
use axpoint_domain::studio::{
    ActionParamSpec, ActionSpec, EdgeTypeSpec, MappingSpec, NodeTypeSpec, PropertyKind,
    PropertySpec, SchemaDoc,
};
use axpoint_domain::view::{DashboardDetail, DashboardSnapshotRecord, ViewCopilotResponse};
use axpoint_security::sha256_hex;
use axpoint_server::ops::pack_archive::{
    scan_json_for_secret_leak, sha256_hex_bytes, verify_and_unpack_archive, write_stored_zip,
};
use axpoint_server::ops::sdk_codegen::{TypedSdkLanguage, generate_typed_sdk};
use axpoint_server::view::copilot::view_copilot_response_schema;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use reqwest::StatusCode;
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DEFAULT_APP_URL: &str = "postgres://axpoint_app:axpoint_app_secret@127.0.0.1:5432/xbluenode";
const DEFAULT_OWNER_URL: &str = "postgres://axpoint:axpoint_secret@127.0.0.1:5432/xbluenode";

struct ServerGuard {
    child: Child,
    data_root: PathBuf,
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        if let Err(err) = self.child.kill() {
            tracing::debug!(error = %err, "axpoint-server test child already exited");
        }
        if let Err(err) = self.child.wait() {
            tracing::debug!(error = %err, "axpoint-server test child wait failed");
        }
        let _rm = std::fs::remove_dir_all(&self.data_root);
    }
}

struct MockTaskGuard {
    handle: JoinHandle<()>,
}

impl Drop for MockTaskGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

struct SpawnedTestEnv {
    base_url: String,
    data_root: PathBuf,
    _server: ServerGuard,
    _sidecar: MockTaskGuard,
}

fn sample_factory_schema_doc() -> SchemaDoc {
    let status_prop = PropertySpec {
        name: String::from("dispatch_state"),
        display_name: String::from("Dispatch State"),
        kind: PropertyKind::Attribute,
        data_type: DataType::String,
        required: true,
        pii_category: PiiCategory::None,
        allowed_values: Some(vec![String::from("STANDBY"), String::from("DISPATCHED")]),
        ..PropertySpec::default()
    };
    let phone_prop = PropertySpec {
        name: String::from("operator_phone"),
        display_name: String::from("Operator Phone"),
        kind: PropertyKind::Attribute,
        data_type: DataType::String,
        required: false,
        pii_category: PiiCategory::Phone,
        ..PropertySpec::default()
    };
    let load_metric = PropertySpec {
        name: String::from("active_load_mw"),
        display_name: String::from("Active Load (MW)"),
        kind: PropertyKind::Metric,
        data_type: DataType::Float64,
        unit: Some(String::from("MW")),
        required: false,
        pii_category: PiiCategory::None,
        ..PropertySpec::default()
    };
    let dispatch_action = ActionSpec {
        name: String::from("dispatch_setpoint"),
        display_name: String::from("Dispatch Setpoint"),
        description: String::from("Updates active dispatch setpoint on a turbine unit"),
        parameters: vec![
            ActionParamSpec {
                name: String::from("target_mw"),
                display_name: String::from("Target MW"),
                data_type: DataType::Float64,
                required: true,
                ..ActionParamSpec::default()
            },
            ActionParamSpec {
                name: String::from("reason_note"),
                display_name: String::from("Reason Note"),
                data_type: DataType::String,
                required: false,
                ..ActionParamSpec::default()
            },
        ],
        ..ActionSpec::default()
    };
    let turbine = NodeTypeSpec {
        name: String::from("TurbineUnit"),
        display_name: String::from("Turbine Unit"),
        title_template: String::from("{prop.dispatch_state}"),
        properties: vec![status_prop, phone_prop, load_metric],
        actions: vec![dispatch_action],
        ..NodeTypeSpec::default()
    };
    let substation = NodeTypeSpec {
        name: String::from("SubstationBay"),
        display_name: String::from("Substation Bay"),
        ..NodeTypeSpec::default()
    };
    let edge = EdgeTypeSpec {
        name: String::from("FEEDS_BAY"),
        src_type_name: String::from("TurbineUnit"),
        dst_type_name: String::from("SubstationBay"),
        ..EdgeTypeSpec::default()
    };
    SchemaDoc {
        node_types: vec![turbine, substation],
        edge_types: vec![edge],
        mappings: Vec::new(),
    }
}

fn find_optional_binary(env_key: &str, candidates: &[&str]) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(env_key) {
        let path = PathBuf::from(explicit.trim());
        if path.is_file() {
            return Some(path);
        }
    }
    for raw in candidates {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for raw in candidates {
                if let Some(name) = Path::new(raw).file_name() {
                    let full = dir.join(name);
                    if full.is_file() {
                        return Some(full);
                    }
                }
            }
        }
    }
    None
}

#[test]
fn local_axpack_zip_secret_scanner_and_checksum_verification() -> TestResult {
    for bad_payload in [
        serde_json::json!({ "config": { "password": "plain-db-password" } }),
        serde_json::json!({ "oauth": { "client_secret": "top-secret" } }),
        serde_json::json!({ "tls": { "private_key": "-----BEGIN PRIVATE KEY-----" } }),
        serde_json::json!({ "headers": { "auth": "Bearer eyJhbGciOiJIUzI1NiJ9" } }),
        serde_json::json!({ "provider_token": "sk-live-1234567890abcdef" }),
        serde_json::json!({ "pat": "axp_live_1234567890abcdef" }),
    ] {
        let res = scan_json_for_secret_leak("test.json", &bad_payload);
        if res.is_ok() {
            return Err(format!("expected secret scanner to reject {bad_payload}").into());
        }
    }

    let safe_schema = serde_json::to_vec_pretty(&sample_factory_schema_doc())?;
    let schema_sha = sha256_hex_bytes(&safe_schema);
    let schema_len = safe_schema.len();
    let manifest = PackArchiveManifest {
        format_version: 1,
        subgraph_slug: String::from("wind_farm"),
        exported_at: chrono::Utc::now(),
        schema_version: 2,
        connection_slots: Vec::new(),
        files: vec![PackArchiveFileEntry {
            path: String::from("schema.json"),
            sha256: schema_sha,
            bytes: schema_len,
        }],
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    let zip_bytes = write_stored_zip(&[
        (String::from("manifest.json"), manifest_bytes),
        (String::from("schema.json"), safe_schema),
    ])?;

    let (parsed_manifest, unpacked) = verify_and_unpack_archive(&zip_bytes)?;
    if parsed_manifest.subgraph_slug != "wind_farm" || !unpacked.contains_key("schema.json") {
        return Err("unpacked archive missing expected manifest or schema.json".into());
    }

    let mut tampered = zip_bytes;
    if let Some(byte_pos) = tampered
        .windows(11)
        .position(|w| w == b"TurbineUnit")
        .and_then(|idx| tampered.get_mut(idx))
    {
        *byte_pos = b'X';
    } else {
        return Err("failed to locate TurbineUnit payload inside stored zip".into());
    }
    let tamper_res = verify_and_unpack_archive(&tampered);
    if tamper_res.is_ok() {
        return Err("expected ARCHIVE_CHECKSUM_MISMATCH on tampered zip payload".into());
    }
    Ok(())
}

#[test]
fn local_typed_sdk_typescript_and_python_compile_strict() -> TestResult {
    let doc = sample_factory_schema_doc();
    let ts_sdk = generate_typed_sdk("wind-farm", &doc, TypedSdkLanguage::Typescript);
    let py_sdk = generate_typed_sdk("wind-farm", &doc, TypedSdkLanguage::Python);

    if ts_sdk.code.contains(": any")
        || ts_sdk.code.contains("<any>")
        || ts_sdk.code.contains("as any")
    {
        return Err("TypeScript SDK must contain zero `any` types".into());
    }
    if !py_sdk
        .code
        .starts_with("from __future__ import annotations")
        || py_sdk.code.contains(": Any")
    {
        return Err("Python SDK must start with future annotations and avoid `Any`".into());
    }

    let temp_dir = std::env::temp_dir().join(format!("axpoint_step44_sdk_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir)?;
    let ts_path = temp_dir.join(&ts_sdk.filename);
    let py_path = temp_dir.join(&py_sdk.filename);
    std::fs::write(&ts_path, &ts_sdk.code)?;
    std::fs::write(&py_path, &py_sdk.code)?;

    let tsc_candidates = [
        "../../../xbluenode-web/node_modules/.bin/tsc",
        "../../../../xBlueNode/xbluenode-web/node_modules/.bin/tsc",
        "tsc",
    ];
    if let Some(tsc_bin) = find_optional_binary("AXPOINT_TSC_BIN", &tsc_candidates) {
        let out = Command::new(tsc_bin)
            .args([
                "--strict",
                "--noImplicitAny",
                "--exactOptionalPropertyTypes",
                "--target",
                "ES2022",
                "--lib",
                "ES2022,DOM",
                "--noEmit",
            ])
            .arg(&ts_path)
            .output()?;
        if !out.status.success() {
            let _rm = std::fs::remove_dir_all(&temp_dir);
            return Err(format!(
                "tsc --strict failed: stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
    }

    if let Some(py_bin) = find_optional_binary("PYTHON3_BIN", &["python3"]) {
        let out = Command::new(py_bin)
            .args(["-m", "py_compile"])
            .arg(&py_path)
            .output()?;
        if !out.status.success() {
            let _rm = std::fs::remove_dir_all(&temp_dir);
            return Err(format!(
                "python3 -m py_compile failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
    }

    if let Some(mypy_bin) = find_optional_binary(
        "AXPOINT_MYPY_BIN",
        &["../../../axpoint-parser/.venv/bin/mypy", "mypy"],
    ) {
        let out = Command::new(mypy_bin)
            .arg("--strict")
            .arg(&py_path)
            .output()?;
        if !out.status.success() {
            let _rm = std::fs::remove_dir_all(&temp_dir);
            return Err(format!(
                "mypy --strict failed: stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
    }

    let _rm = std::fs::remove_dir_all(&temp_dir);
    Ok(())
}

#[test]
fn local_view_copilot_json_schema_is_strict_draft_2020_12() -> TestResult {
    let spec = view_copilot_response_schema();
    if spec.schema.get("additionalProperties") != Some(&serde_json::Value::Bool(false)) {
        return Err("view_copilot_response_schema root must forbid additionalProperties".into());
    }
    let valid_sample = serde_json::json!({
        "summary": "Added turbine load trend chart",
        "ops": [{
            "op": "ADD_WIDGET",
            "widget_id": null,
            "widget_kind": "LINE_CHART",
            "title": "Turbine Load Trend",
            "sql": "SELECT type_name, COUNT(*) AS cnt FROM ax.nodes GROUP BY type_name",
            "position": { "x": 0, "y": 4, "w": 6, "h": 4 }
        }]
    });
    validate_instance_against_schema(&spec.schema, &valid_sample)?;
    Ok(())
}

async fn test_pools() -> Result<Option<(String, PgPool, PgPool)>, Box<dyn std::error::Error>> {
    let has_explicit_db = std::env::var("DATABASE_URL").is_ok_and(|s| !s.trim().is_empty());
    let require_db = has_explicit_db
        || std::env::var("AXPOINT_REQUIRE_DB_TESTS")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    let app_url = std::env::var("DATABASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| String::from(DEFAULT_APP_URL));
    let owner_url = std::env::var("MIGRATION_DATABASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| String::from(DEFAULT_OWNER_URL));

    let app_pool = match PgPoolOptions::new()
        .max_connections(4)
        .connect(&app_url)
        .await
    {
        Ok(p) => p,
        Err(err) if require_db => return Err(Box::new(err)),
        Err(_) => return Ok(None),
    };
    let owner_pool = match PgPoolOptions::new()
        .max_connections(4)
        .connect(&owner_url)
        .await
    {
        Ok(p) => p,
        Err(err) if require_db => return Err(Box::new(err)),
        Err(_) => return Ok(None),
    };

    sqlx::migrate!("../../../deploy/migrations")
        .run(&owner_pool)
        .await?;

    Ok(Some((app_url, app_pool, owner_pool)))
}

fn unique_tenant(prefix: &str) -> String {
    let hex_id = Uuid::new_v4().simple().to_string();
    let short: String = hex_id.chars().take(10).collect();
    format!("{prefix}_{short}")
}

async fn spawn_mock_sidecar() -> Result<(String, MockTaskGuard), Box<dyn std::error::Error>> {
    let app = Router::new().route(
        "/connectors/test",
        post(|| async {
            Json(serde_json::json!({
                "ok": true,
                "message": "ok",
                "latency_ms": 1
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _res = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), MockTaskGuard { handle }))
}

async fn spawn_mock_llm_server() -> Result<(String, MockTaskGuard), Box<dyn std::error::Error>> {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|Json(payload): Json<serde_json::Value>| async move {
            let user_text = payload
                .get("messages")
                .and_then(serde_json::Value::as_array)
                .and_then(|arr| arr.last())
                .and_then(|m| m.get("content"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("ok");
            Json(serde_json::json!({
                "id": "chatcmpl-step44",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": format!("Grounded response for: {user_text}")
                    },
                    "finish_reason": "stop"
                }],
                "usage": {
                    "prompt_tokens": 24,
                    "completion_tokens": 12,
                    "total_tokens": 36
                }
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _res = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}/v1"), MockTaskGuard { handle }))
}

async fn spawn_test_server(app_url: &str) -> Result<SpawnedTestEnv, Box<dyn std::error::Error>> {
    let (parser_url, sidecar_guard) = spawn_mock_sidecar().await?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let bind_addr = listener.local_addr()?;
    drop(listener);

    let metrics_listener = TcpListener::bind("127.0.0.1:0")?;
    let metrics_addr = metrics_listener.local_addr()?;
    drop(metrics_listener);

    let data_root = std::env::temp_dir().join(format!("axpoint_step44_test_{}", Uuid::new_v4()));
    let templates_dir = data_root.join("templates");
    std::fs::create_dir_all(&templates_dir)?;

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axpoint-server"));
    cmd.env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .env_remove("AXPOINT_LAKE_CATALOG_DSN")
        .env("AXPOINT_ENV", "test")
        .env("DATABASE_URL", app_url)
        .env("AXPOINT_BIND_ADDR", bind_addr.to_string())
        .env("AXPOINT_METRICS_ADDR", metrics_addr.to_string())
        .env("AXPOINT_DATA_ROOT", &data_root)
        .env("AXPOINT_TEMPLATES_DIR", &templates_dir)
        .env("PARSER_BASE_URL", &parser_url)
        .env(
            "AXPOINT_DEV_TOKEN",
            "0123456789abcdef0123456789abcdef_step44_dev",
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let child = cmd.spawn()?;
    let guard = ServerGuard {
        child,
        data_root: data_root.clone(),
    };
    let base_url = format!("http://{bind_addr}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;

    let mut ready = false;
    for _ in 0..60_u8 {
        if let Ok(resp) = client.get(format!("{base_url}/api/health")).send().await
            && resp.status().is_success()
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !ready {
        return Err("axpoint-server failed to become healthy within 6s".into());
    }

    Ok(SpawnedTestEnv {
        base_url,
        data_root,
        _server: guard,
        _sidecar: sidecar_guard,
    })
}

const FULL_ADMIN_PERMS: &[&str] = &[
    "DATA_READ",
    "DATA_SYNC",
    "DATA_ADMIN",
    "STUDIO_EDIT",
    "STUDIO_PUBLISH",
    "FLOW_EDIT",
    "FLOW_RUN",
    "FLOW_PUBLISH",
    "AGENT_EDIT",
    "AGENT_RUN",
    "SIM_RUN",
    "SIM_APPLY",
    "VIEW_EDIT",
    "VIEW_SHARE",
    "OPS_ADMIN",
    "GUARD_ADMIN",
];

async fn provision_api_token(
    owner_pool: &PgPool,
    tenant_id: &str,
    username: &str,
    permissions: &[&str],
) -> Result<(Uuid, String), Box<dyn std::error::Error>> {
    sqlx::query(
        "INSERT INTO sec_tenants (tenant_id, display_name)
         VALUES ($1, $1)
         ON CONFLICT (tenant_id) DO NOTHING",
    )
    .bind(tenant_id)
    .execute(owner_pool)
    .await?;

    let role_id = Uuid::new_v4();
    let role_name = format!("ROLE_{username}_{}", Uuid::new_v4().simple());
    let perms_vec: Vec<String> = permissions.iter().map(|p| (*p).to_owned()).collect();
    sqlx::query(
        "INSERT INTO sec_roles (id, tenant_id, name, permissions, is_builtin)
         VALUES ($1, $2, $3, $4, FALSE)",
    )
    .bind(role_id)
    .bind(tenant_id)
    .bind(&role_name)
    .bind(&perms_vec)
    .execute(owner_pool)
    .await?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sec_users (id, tenant_id, username, display_name, clearance)
         VALUES ($1, $2, $3, $3, 'SECRET')",
    )
    .bind(user_id)
    .bind(tenant_id)
    .bind(username)
    .execute(owner_pool)
    .await?;

    sqlx::query(
        "INSERT INTO sec_user_roles (tenant_id, user_id, role_id)
         VALUES ($1, $2, $3)",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(role_id)
    .execute(owner_pool)
    .await?;

    let raw_secret = Uuid::new_v4().simple().to_string();
    let raw_token = format!("axp_step4400_{raw_secret}");
    let token_hash = sha256_hex(&raw_token);
    sqlx::query(
        "INSERT INTO sec_api_tokens (tenant_id, user_id, name, token_prefix, token_hash, scopes)
         VALUES ($1, $2, $3, 'step4400', $4, $5)",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(username)
    .bind(&token_hash)
    .bind(&perms_vec)
    .execute(owner_pool)
    .await?;

    Ok((user_id, raw_token))
}

async fn publish_test_subgraph(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    slug: &str,
    doc: &SchemaDoc,
) -> TestResult {
    if slug != "main" {
        let create_resp = client
            .post(format!("{base_url}/api/xblue/subgraphs"))
            .bearer_auth(token)
            .json(&serde_json::json!({
                "slug": slug,
                "display_name": format!("Subgraph {slug}"),
                "description": "Step 44 test subgraph"
            }))
            .send()
            .await?;
        if !create_resp.status().is_success() && create_resp.status() != StatusCode::CONFLICT {
            return Err(format!(
                "create subgraph {slug} failed: {}",
                create_resp.text().await?
            )
            .into());
        }
    }
    let pub_resp = client
        .post(format!("{base_url}/api/xblue/schema?subgraph={slug}"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "node_types": doc.node_types,
            "edge_types": doc.edge_types,
            "mappings": doc.mappings,
            "change_summary": "step44 publish",
            "force": true
        }))
        .send()
        .await?;
    if !pub_resp.status().is_success() {
        return Err(format!("publish schema {slug} failed: {}", pub_resp.text().await?).into());
    }
    Ok(())
}

async fn seed_secret_connection_and_pii_node(
    owner_pool: &PgPool,
    tenant_id: &str,
    subgraph_slug: &str,
) -> Result<(Uuid, String), Box<dyn std::error::Error>> {
    let cred_id = Uuid::new_v4();
    let secret_marker = String::from("SUPER_SECRET_DB_PASS_step44_never_export");
    sqlx::query(
        "INSERT INTO ds_credentials (id, tenant_id, key_version, nonce, ciphertext)
         VALUES ($1, $2, 1, $3, $4)",
    )
    .bind(cred_id)
    .bind(tenant_id)
    .bind(vec![7_u8; 12])
    .bind(secret_marker.as_bytes())
    .execute(owner_pool)
    .await?;

    let conn_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO ds_connections (id, tenant_id, name, connector_type, config, credential_id)
         VALUES ($1, $2, 'scada_pg_live', 'POSTGRES', $3, $4)",
    )
    .bind(conn_id)
    .bind(tenant_id)
    .bind(serde_json::json!({ "host": "10.0.0.15", "port": 5432, "database": "scada" }))
    .bind(cred_id)
    .execute(owner_pool)
    .await?;

    let ds_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO ds_datasets (
             id, tenant_id, connection_id, name, display_name, source_kind, source_ref,
             schema_policy, lake_schema, lake_table, status, schema_json
         )
         VALUES ($1, $2, $3, 'turbine_feed', 'Turbine Feed', 'SQL_TABLE', $4, 'EVOLVE', 'main', 'turbine_feed', 'READY', $5)",
    )
    .bind(ds_id)
    .bind(tenant_id)
    .bind(conn_id)
    .bind(serde_json::json!({ "table": "turbine_feed" }))
    .bind(serde_json::json!([{ "name": "unit_id", "ordinal": 0, "data_type": "STRING", "nullable": false }]))
    .execute(owner_pool)
    .await?;

    sqlx::query(
        "INSERT INTO xb_nodes (tenant_id, subgraph_slug, type_name, node_key, title, properties)
         VALUES ($1, $2, 'TurbineUnit', 'T-001', 'Turbine 001', $3)",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .bind(serde_json::json!({
        "dispatch_state": "DISPATCHED",
        "operator_phone": "13812345678"
    }))
    .execute(owner_pool)
    .await?;

    Ok((conn_id, secret_marker))
}

#[tokio::test]
async fn step44_axpack_export_strips_secrets_and_imports_cleanly() -> TestResult {
    let Some((app_url, _app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };
    let env = spawn_test_server(&app_url).await?;
    let tenant = unique_tenant("s44_pack");
    let (_uid, token) =
        provision_api_token(&owner_pool, &tenant, "pack_admin", FULL_ADMIN_PERMS).await?;
    let client = reqwest::Client::new();

    let mut doc = sample_factory_schema_doc();
    publish_test_subgraph(&client, &env.base_url, &token, "wind_src", &doc).await?;
    let (conn_id, secret_marker) =
        seed_secret_connection_and_pii_node(&owner_pool, &tenant, "wind_src").await?;

    doc.mappings.push(MappingSpec {
        name: String::from("map_turbine_feed"),
        dataset: String::from("turbine_feed"),
        node_type: String::from("TurbineUnit"),
        key_column: String::from("unit_id"),
        title: String::from("{unit_id}"),
        live_connection_id: Some(conn_id),
        ..MappingSpec::default()
    });
    publish_test_subgraph(&client, &env.base_url, &token, "wind_src", &doc).await?;

    let exp_resp = client
        .post(format!("{}/api/axops/templates/export", env.base_url))
        .bearer_auth(&token)
        .json(&serde_json::json!({
            "subgraph_slug": "wind_src",
            "include_sample_rows": true
        }))
        .send()
        .await?;
    if exp_resp.status() != StatusCode::OK {
        return Err(format!("export failed: {}", exp_resp.text().await?).into());
    }
    let zip_bytes = exp_resp.bytes().await?.to_vec();
    let raw_lossy = String::from_utf8_lossy(&zip_bytes);
    if raw_lossy.contains(&secret_marker)
        || raw_lossy.contains(&conn_id.to_string())
        || raw_lossy.contains("13812345678")
    {
        return Err(
            "exported .axpack.zip leaked credential, connection UUID, or phone PII!".into(),
        );
    }
    let (manifest, files) = verify_and_unpack_archive(&zip_bytes)?;
    if manifest.connection_slots.is_empty() || !files.contains_key("samples/nodes.json") {
        return Err("expected symbolic connection_slots and masked samples/nodes.json".into());
    }

    verify_pack_import_tamper_and_roundtrip(&client, &env.base_url, &token, &zip_bytes).await
}

async fn verify_pack_import_tamper_and_roundtrip(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    zip_bytes: &[u8],
) -> TestResult {
    let mut tampered = zip_bytes.to_vec();
    if let Some(b) = tampered
        .windows(11)
        .position(|w| w == b"TurbineUnit")
        .and_then(|idx| tampered.get_mut(idx))
    {
        *b = b'Z';
    }
    let bad_resp = client
        .post(format!("{base_url}/api/axops/templates/import"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "archive_base64": BASE64_STD.encode(&tampered),
            "target_subgraph_slug": "wind_tampered",
            "dry_run": true
        }))
        .send()
        .await?;
    if bad_resp.status() != StatusCode::UNPROCESSABLE_ENTITY {
        return Err(format!("expected 422 on checksum tamper, got {}", bad_resp.status()).into());
    }

    let b64 = BASE64_STD.encode(zip_bytes);
    let dry_resp: PackImportResponse = client
        .post(format!("{base_url}/api/axops/templates/import"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "archive_base64": b64,
            "target_subgraph_slug": "wind_imported",
            "dry_run": true
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if !dry_resp.dry_run {
        return Err("expected dry_run=true response".into());
    }

    let live_resp: PackImportResponse = client
        .post(format!("{base_url}/api/axops/templates/import"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "archive_base64": b64,
            "target_subgraph_slug": "wind_imported",
            "dry_run": false
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if live_resp.dry_run || live_resp.target_subgraph_slug != "wind_imported" {
        return Err("live import response mismatch".into());
    }
    Ok(())
}

async fn seed_publisher_knowledge_and_agent(
    owner_pool: &PgPool,
    client: &reqwest::Client,
    base_url: &str,
    tenant_a: &str,
    token_a: &str,
) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let doc_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO hg_docs (id, tenant_id, title, source_name, summary)
         VALUES ($1, $2, 'Turbine Maintenance SOP', 'sop.md', 'Bearing thermal threshold guide')",
    )
    .bind(doc_id)
    .bind(tenant_a)
    .execute(owner_pool)
    .await?;

    sqlx::query(
        "INSERT INTO hg_paras (id, doc_id, tenant_id, seq_no, content)
         VALUES ($1, $2, $3, 1, 'When bearing temperature exceeds 85C, contact duty engineer 13987654321 or ops@wind.example immediately.')",
    )
    .bind(Uuid::new_v4())
    .bind(doc_id)
    .bind(tenant_a)
    .execute(owner_pool)
    .await?;

    let create_agent: serde_json::Value = client
        .post(format!("{base_url}/api/axagent/agents"))
        .bearer_auth(token_a)
        .json(&serde_json::json!({
            "name": "grid_dispatch_advisor",
            "description": "Cross-tenant shared diagnostic advisor",
            "spec": {
                "system_prompt": "Answer concisely based on grid operating standards.",
                "tools": [],
                "knowledge_scope": {},
                "max_steps": 2,
                "temperature": 0.0
            }
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let agent_id_str = create_agent
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing agent id")?;
    let agent_id = Uuid::parse_str(agent_id_str)?;

    client
        .post(format!("{base_url}/api/axagent/agents/{agent_id}/publish"))
        .bearer_auth(token_a)
        .json(&serde_json::json!({ "note": "v1 release" }))
        .send()
        .await?
        .error_for_status()?;

    Ok((doc_id, agent_id))
}

async fn seed_mock_llm_provider(
    owner_pool: &PgPool,
    tenant_id: &str,
    llm_base_url: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let provider_id = Uuid::new_v4();
    let purposes = vec![
        String::from("CHAT"),
        String::from("AGENT"),
        String::from("NL2SQL"),
        String::from("SUMMARIZE"),
    ];
    sqlx::query(
        "INSERT INTO ax_llm_providers
            (id, tenant_id, name, base_url, model, purposes, priority, temperature, max_tokens, allow_private_network, enabled)
         VALUES ($1, $2, 'mock_loopback', $3, 'mock-gpt', $4, 10, 0.0, 1024, TRUE, TRUE)",
    )
    .bind(provider_id)
    .bind(tenant_id)
    .bind(llm_base_url)
    .bind(&purposes)
    .execute(owner_pool)
    .await?;
    Ok(provider_id)
}

#[tokio::test]
async fn step44_platform_registry_cross_tenant_billing_and_instant_circuit_breaker() -> TestResult {
    let Some((app_url, _app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };
    let env = spawn_test_server(&app_url).await?;
    let (llm_url, _llm_guard) = spawn_mock_llm_server().await?;
    let tenant_a = unique_tenant("s44_pub");
    let tenant_b = unique_tenant("s44_sub");
    let (_ua, token_a) =
        provision_api_token(&owner_pool, &tenant_a, "pub_admin", FULL_ADMIN_PERMS).await?;
    let (_ub, token_b) =
        provision_api_token(&owner_pool, &tenant_b, "sub_admin", FULL_ADMIN_PERMS).await?;
    let client = reqwest::Client::new();

    publish_test_subgraph(
        &client,
        &env.base_url,
        &token_a,
        "pack_src",
        &sample_factory_schema_doc(),
    )
    .await?;
    let (doc_id, agent_id) = seed_publisher_knowledge_and_agent(
        &owner_pool,
        &client,
        &env.base_url,
        &tenant_a,
        &token_a,
    )
    .await?;
    let _prov_b = seed_mock_llm_provider(&owner_pool, &tenant_b, &llm_url).await?;

    let (kb_id, agent_listing_id, pack_id) =
        publish_platform_test_listings(&client, &env.base_url, &token_a, doc_id, agent_id).await?;
    if !env
        .data_root
        .join("registry")
        .join(format!("{pack_id}.axpack.zip"))
        .is_file()
    {
        return Err("expected APP_PACK archive stored under AXPOINT_DATA_ROOT/registry/".into());
    }

    verify_subscriber_queries_mcp_and_suspension(
        &owner_pool,
        &client,
        &env.base_url,
        (&tenant_a, &token_a),
        (&tenant_b, &token_b),
        (kb_id, agent_listing_id, pack_id),
    )
    .await
}

async fn publish_platform_test_listings(
    client: &reqwest::Client,
    base_url: &str,
    token_a: &str,
    doc_id: Uuid,
    agent_id: Uuid,
) -> Result<(Uuid, Uuid, Uuid), Box<dyn std::error::Error>> {
    let kb_listing: SharedListingRecord = client
        .post(format!("{base_url}/api/axops/registry/listings"))
        .bearer_auth(token_a)
        .json(&serde_json::json!({
            "slug": "turbine-sop-kb",
            "asset_kind": "KNOWLEDGE_BASE",
            "target_ref": doc_id.to_string(),
            "visibility": "PLATFORM",
            "title": "Turbine SOP Knowledge",
            "summary": "Bearing thermal thresholds"
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let agent_listing: SharedListingRecord = client
        .post(format!("{base_url}/api/axops/registry/listings"))
        .bearer_auth(token_a)
        .json(&serde_json::json!({
            "slug": "grid-advisor-agent",
            "asset_kind": "LIVE_AGENT",
            "target_ref": agent_id.to_string(),
            "target_version": 1,
            "visibility": "PLATFORM",
            "title": "Grid Dispatch Advisor",
            "summary": "Shared live agent"
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let pack_listing: SharedListingRecord = client
        .post(format!("{base_url}/api/axops/registry/listings"))
        .bearer_auth(token_a)
        .json(&serde_json::json!({
            "slug": "wind-turbine-pack",
            "asset_kind": "APP_PACK",
            "target_ref": "pack_src",
            "visibility": "PLATFORM",
            "title": "Wind Turbine App Pack",
            "summary": "Full subgraph bundle"
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    Ok((kb_listing.id, agent_listing.id, pack_listing.id))
}

async fn verify_subscriber_queries_mcp_and_suspension(
    owner_pool: &PgPool,
    client: &reqwest::Client,
    base_url: &str,
    (tenant_a, token_a): (&str, &str),
    (tenant_b, token_b): (&str, &str),
    (kb_id, agent_listing_id, pack_id): (Uuid, Uuid, Uuid),
) -> TestResult {
    let kb_sub: SharedSubscriptionRecord = client
        .post(format!(
            "{base_url}/api/axops/registry/listings/{kb_id}/subscribe"
        ))
        .bearer_auth(token_b)
        .json(&serde_json::json!({ "alias_slug": "shared-sop-kb" }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let agent_sub: SharedSubscriptionRecord = client
        .post(format!(
            "{base_url}/api/axops/registry/listings/{agent_listing_id}/subscribe"
        ))
        .bearer_auth(token_b)
        .json(&serde_json::json!({ "alias_slug": "shared-grid-agent" }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let _pack_sub: SharedSubscriptionRecord = client
        .post(format!(
            "{base_url}/api/axops/registry/listings/{pack_id}/subscribe"
        ))
        .bearer_auth(token_b)
        .json(&serde_json::json!({
            "alias_slug": "shared-wind-pack",
            "clone_subgraph_slug": "trial_wind_clone"
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let kb_res: serde_json::Value = client
        .post(format!(
            "{base_url}/api/axops/registry/subscriptions/{}/query",
            kb_sub.id
        ))
        .bearer_auth(token_b)
        .json(&serde_json::json!({ "query": "bearing", "limit": 5 }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let kb_dump = serde_json::to_string(&kb_res)?;
    if kb_dump.contains("13987654321")
        || kb_dump.contains("ops@wind.example")
        || !kb_dump.contains("[文1]")
    {
        return Err(
            format!("expected masked PII and [文1] citation in KB query: {kb_dump}").into(),
        );
    }

    assert_live_agent_caller_billing(
        owner_pool,
        client,
        base_url,
        tenant_a,
        (tenant_b, token_b),
        agent_sub.id,
    )
    .await?;

    verify_instant_suspension_circuit_breaker(
        client,
        base_url,
        token_a,
        token_b,
        (kb_id, agent_listing_id),
        (kb_sub.id, agent_sub.id),
    )
    .await
}

async fn assert_live_agent_caller_billing(
    owner_pool: &PgPool,
    client: &reqwest::Client,
    base_url: &str,
    tenant_a: &str,
    (tenant_b, token_b): (&str, &str),
    agent_sub_id: Uuid,
) -> TestResult {
    let agent_res: serde_json::Value = client
        .post(format!(
            "{base_url}/api/axops/registry/subscriptions/{agent_sub_id}/query"
        ))
        .bearer_auth(token_b)
        .json(&serde_json::json!({ "prompt": "Check turbine bearing alert" }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if agent_res
        .get("billing_tenant_id")
        .and_then(serde_json::Value::as_str)
        != Some(tenant_b)
    {
        return Err("expected LIVE_AGENT billing_tenant_id to match caller tenant_b".into());
    }
    let (pub_reqs, sub_reqs): (i64, i64) = sqlx::query_as(
        "SELECT
            COALESCE((SELECT SUM(requests)::BIGINT FROM ax_llm_usage WHERE tenant_id = $1), 0),
            COALESCE((SELECT SUM(requests)::BIGINT FROM ax_llm_usage WHERE tenant_id = $2), 0)",
    )
    .bind(tenant_a)
    .bind(tenant_b)
    .fetch_one(owner_pool)
    .await?;
    if pub_reqs != 0 || sub_reqs < 1 {
        return Err(format!(
            "expected 0 publisher LLM usage and >=1 subscriber usage, got ({pub_reqs}, {sub_reqs})"
        )
        .into());
    }
    Ok(())
}

async fn verify_instant_suspension_circuit_breaker(
    client: &reqwest::Client,
    base_url: &str,
    token_a: &str,
    token_b: &str,
    (kb_id, agent_listing_id): (Uuid, Uuid),
    (kb_sub_id, agent_sub_id): (Uuid, Uuid),
) -> TestResult {
    let mcp_before: serde_json::Value = client
        .post(format!("{base_url}/api/mcp/subscribed"))
        .bearer_auth(token_b)
        .json(&serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let tools_before = mcp_before
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    if tools_before < 2 {
        return Err(format!("expected >=2 active subscribed MCP tools, got {tools_before}").into());
    }

    for lid in [kb_id, agent_listing_id] {
        client
            .post(format!(
                "{base_url}/api/axops/registry/listings/{lid}/status"
            ))
            .bearer_auth(token_a)
            .json(&serde_json::json!({ "review_status": "SUSPENDED" }))
            .send()
            .await?
            .error_for_status()?;
    }

    for sub_id in [kb_sub_id, agent_sub_id] {
        let q_resp = client
            .post(format!(
                "{base_url}/api/axops/registry/subscriptions/{sub_id}/query"
            ))
            .bearer_auth(token_b)
            .json(&serde_json::json!({ "query": "bearing" }))
            .send()
            .await?;
        if q_resp.status() != StatusCode::NOT_FOUND {
            return Err(format!(
                "expected 404 after SUSPENDED circuit-break, got {}",
                q_resp.status()
            )
            .into());
        }
    }

    let mcp_after: serde_json::Value = client
        .post(format!("{base_url}/api/mcp/subscribed"))
        .bearer_auth(token_b)
        .json(&serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let tools_after = mcp_after
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    if tools_after != 0 {
        return Err(
            format!("expected 0 subscribed MCP tools after SUSPENDED, got {tools_after}").into(),
        );
    }
    Ok(())
}

#[tokio::test]
async fn step44_sdk_http_endpoints_mcp_oauth_pkce_and_view_copilot_rollback() -> TestResult {
    let Some((app_url, _app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };
    let env = spawn_test_server(&app_url).await?;
    let tenant = unique_tenant("s44_oauth");
    let (_uid, token) =
        provision_api_token(&owner_pool, &tenant, "oauth_admin", FULL_ADMIN_PERMS).await?;
    let client = reqwest::Client::new();

    publish_test_subgraph(
        &client,
        &env.base_url,
        &token,
        "sdk_sub",
        &sample_factory_schema_doc(),
    )
    .await?;
    for lang in ["typescript", "python"] {
        let sdk_resp: serde_json::Value = client
            .get(format!(
                "{}/api/xblue/subgraphs/sdk_sub/sdk/{lang}",
                env.base_url
            ))
            .bearer_auth(&token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let code = sdk_resp
            .get("code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if !code.contains("SubgraphClient") {
            return Err(format!("SDK endpoint for {lang} missing SubgraphClient").into());
        }
    }

    verify_mcp_oauth_pkce_flow(&client, &env.base_url, &token).await?;
    verify_view_copilot_patch_and_rollback(&client, &env.base_url, &token).await
}

async fn issue_pkce_auth_code(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    verifier: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let auth_resp: serde_json::Value = client
        .post(format!("{base_url}/api/auth/mcp-oauth/authorize"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "client_id": "claude-desktop-test",
            "redirect_uri": "http://127.0.0.1:43110/callback",
            "code_challenge": challenge,
            "code_challenge_method": "S256",
            "state": "st-1"
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let code = auth_resp
        .get("code")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing oauth code")?
        .to_owned();
    Ok(code)
}

async fn verify_mcp_oauth_pkce_flow(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
) -> TestResult {
    let meta: serde_json::Value = client
        .get(format!(
            "{base_url}/api/.well-known/oauth-authorization-server"
        ))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if meta
        .get("token_endpoint")
        .and_then(serde_json::Value::as_str)
        != Some("/api/auth/mcp-oauth/token")
    {
        return Err("unexpected RFC 8414 token_endpoint metadata".into());
    }

    let verifier_one = "step44_pkce_code_verifier_one_0123456789abcdef0123456789";
    let code_one = issue_pkce_auth_code(client, base_url, token, verifier_one).await?;
    let bad_exchange = client
        .post(format!("{base_url}/api/auth/mcp-oauth/token"))
        .json(&serde_json::json!({
            "grant_type": "authorization_code",
            "code": code_one,
            "redirect_uri": "http://127.0.0.1:43110/callback",
            "client_id": "claude-desktop-test",
            "code_verifier": "wrong_pkce_code_verifier_value_0123456789abcdef0123456789"
        }))
        .send()
        .await?;
    if bad_exchange.status() != StatusCode::UNAUTHORIZED {
        return Err(format!(
            "expected 401 on wrong PKCE verifier, got {}",
            bad_exchange.status()
        )
        .into());
    }

    let verifier_two = "step44_pkce_code_verifier_two_0123456789abcdef0123456789";
    let code_two = issue_pkce_auth_code(client, base_url, token, verifier_two).await?;
    let tok_resp: serde_json::Value = client
        .post(format!("{base_url}/api/auth/mcp-oauth/token"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(format!(
            "grant_type=authorization_code&code={code_two}&redirect_uri=http%3A%2F%2F127.0.0.1%3A43110%2Fcallback&client_id=claude-desktop-test&code_verifier={verifier_two}"
        ))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let issued_pat = tok_resp
        .get("access_token")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing access_token")?;
    if !issued_pat.starts_with("axp_") {
        return Err("expected issued MCP OAuth access_token to use axp_ prefix".into());
    }

    client
        .post(format!("{base_url}/api/mcp/subscribed"))
        .bearer_auth(issued_pat)
        .json(&serde_json::json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" }))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

async fn verify_view_copilot_patch_and_rollback(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
) -> TestResult {
    let dash: DashboardDetail = client
        .post(format!("{base_url}/api/xblueview/dashboards"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "name": "Step 44 Wind Cockpit",
            "slug": "step44-wind-cockpit",
            "description": "Incremental copilot test"
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let dash_id = dash.dashboard.id;
    let initial_count = dash.widgets.len();

    let reject_sql = client
        .post(format!(
            "{base_url}/api/xblueview/dashboards/{dash_id}/copilot"
        ))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "prompt": "新增表格「危险操作」: DROP TABLE blue_nodes"
        }))
        .send()
        .await?;
    if reject_sql.status() != StatusCode::BAD_REQUEST {
        return Err(format!(
            "expected 400 SQL_REJECTED on DROP TABLE, got {}",
            reject_sql.status()
        )
        .into());
    }

    let patched: ViewCopilotResponse = client
        .post(format!("{base_url}/api/xblueview/dashboards/{dash_id}/copilot"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "prompt": "新增折线图「风机出力分布」: SELECT type_name, COUNT(*) AS cnt FROM ax.nodes GROUP BY type_name"
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if patched.widgets.len() != initial_count.saturating_add(1) {
        return Err("expected ADD_WIDGET copilot patch to increment widget count by 1".into());
    }

    let snaps_val: serde_json::Value = client
        .get(format!(
            "{base_url}/api/xblueview/dashboards/{dash_id}/snapshots"
        ))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let snaps: Vec<DashboardSnapshotRecord> = serde_json::from_value(
        snaps_val
            .get("items")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
    )?;
    if !snaps.iter().any(|s| s.id == patched.snapshot_id) {
        return Err("expected snapshot_id to appear in GET /snapshots".into());
    }

    let restored: DashboardDetail = client
        .post(format!(
            "{base_url}/api/xblueview/dashboards/{dash_id}/snapshots/{}/restore",
            patched.snapshot_id
        ))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if restored.widgets.len() != initial_count {
        return Err("expected snapshot restore to roll back widget count to initial state".into());
    }
    Ok(())
}

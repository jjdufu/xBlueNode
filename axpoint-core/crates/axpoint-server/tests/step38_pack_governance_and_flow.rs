//! Step 38 integration tests verifying `AxOps` extension pack runtime governance (`ax_pack_states`),
//! `AXPOINT_ALLOWED_PACKS` process guardrails, atomic flow deployment suspension preserving
//! `DuckLake` & graph state, `EXTENSION_FEED` immediate disabling, cross-tenant RLS isolation,
//! `AxFlow` operator catalog (`TABULAR_SCORE` + `PANEL_REPLAY`), and `AxSim` panel replay CRUD + RBAC.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axpoint_domain::axhub::PaginatedList;
use axpoint_domain::ops::{ExtensionPackSummary, TemplateInstallRecord, TemplateInstallStatus};
use axpoint_domain::sim::{ScenarioStatus, SimReplayRecord, SimReplaySeriesResponse};
use axpoint_security::sha256_hex;
use axum::routing::post;
use axum::{Json, Router};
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

struct MockSidecarGuard {
    handle: JoinHandle<()>,
}

impl Drop for MockSidecarGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

struct SpawnedTestEnv {
    base_url: String,
    _server: ServerGuard,
    _sidecar: MockSidecarGuard,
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

async fn spawn_mock_sidecar() -> Result<(String, MockSidecarGuard), Box<dyn std::error::Error>> {
    let app = Router::new()
        .route(
            "/parse/unified",
            post(|| async {
                Json(serde_json::json!({
                    "parse_id": Uuid::new_v4().to_string(),
                    "title": "grid_units",
                    "source_format": "csv",
                    "engine": "mock",
                    "sha256": "0000",
                    "markdown": "",
                    "tables": [{
                        "table_name": "grid_units",
                        "origin": "csv",
                        "row_count": 3,
                        "staging_path": "staging/grid_units.parquet",
                        "columns": [
                            { "name": "unit_id", "ordinal": 0, "data_type": "STRING", "nullable": false },
                            { "name": "zone", "ordinal": 1, "data_type": "STRING", "nullable": false },
                            { "name": "capacity_mw", "ordinal": 2, "data_type": "FLOAT64", "nullable": false }
                        ]
                    }],
                    "warnings": []
                }))
            }),
        )
        .route(
            "/lake/commit_staging",
            post(|Json(req): Json<serde_json::Value>| async move {
                let ds_id = req
                    .get("items")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|i| i.get("dataset_id"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("00000000-0000-0000-0000-000000000000")
                    .to_owned();
                Json(serde_json::json!([{
                    "dataset_id": ds_id,
                    "rows_read": 3,
                    "rows_written": 3,
                    "rows_deleted": 0,
                    "total_rows": 3,
                    "cursor_to": null,
                    "snapshot_id": 1,
                    "schema": [
                        { "name": "unit_id", "ordinal": 0, "data_type": "STRING", "nullable": false },
                        { "name": "zone", "ordinal": 1, "data_type": "STRING", "nullable": false },
                        { "name": "capacity_mw", "ordinal": 2, "data_type": "FLOAT64", "nullable": false }
                    ],
                    "schema_change": {},
                    "quality": { "passed": true, "blocked": false, "rules": [] }
                }]))
            }),
        )
        .route(
            "/connectors/test",
            post(|| async {
                Json(serde_json::json!({
                    "ok": true,
                    "message": "extension feed reachable",
                    "latency_ms": 2
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _res = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), MockSidecarGuard { handle }))
}

async fn spawn_test_server(
    app_url: &str,
    templates_dir: &Path,
    allowed_packs: Option<&str>,
    precreated_data_root: Option<PathBuf>,
) -> Result<SpawnedTestEnv, Box<dyn std::error::Error>> {
    let (parser_url, sidecar_guard) = spawn_mock_sidecar().await?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let bind_addr = listener.local_addr()?;
    drop(listener);

    let metrics_listener = TcpListener::bind("127.0.0.1:0")?;
    let metrics_addr = metrics_listener.local_addr()?;
    drop(metrics_listener);

    let data_root = match precreated_data_root {
        Some(dir) => dir,
        None => std::env::temp_dir().join(format!("axpoint_step38_test_{}", Uuid::new_v4())),
    };
    std::fs::create_dir_all(&data_root)?;

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axpoint-server"));
    cmd.env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .env_remove("AXPOINT_LAKE_CATALOG_DSN")
        .env("AXPOINT_ENV", "test")
        .env("DATABASE_URL", app_url)
        .env("AXPOINT_BIND_ADDR", bind_addr.to_string())
        .env("AXPOINT_METRICS_ADDR", metrics_addr.to_string())
        .env("AXPOINT_DATA_ROOT", &data_root)
        .env("AXPOINT_TEMPLATES_DIR", templates_dir)
        .env("PARSER_BASE_URL", &parser_url)
        .env(
            "AXPOINT_DEV_TOKEN",
            "0123456789abcdef0123456789abcdef_step38_dev",
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(allow_val) = allowed_packs {
        cmd.env("AXPOINT_ALLOWED_PACKS", allow_val);
    } else {
        cmd.env_remove("AXPOINT_ALLOWED_PACKS");
    }

    let child = cmd.spawn()?;
    let guard = ServerGuard {
        child,
        data_root: data_root.clone(),
    };
    let base_url = format!("http://{bind_addr}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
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
        _server: guard,
        _sidecar: sidecar_guard,
    })
}

async fn provision_api_token(
    owner_pool: &PgPool,
    tenant_id: &str,
    username: &str,
    permissions: &[&str],
) -> Result<String, Box<dyn std::error::Error>> {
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
    let raw_token = format!("axp_step3800_{raw_secret}");
    let token_hash = sha256_hex(&raw_token);
    sqlx::query(
        "INSERT INTO sec_api_tokens (tenant_id, user_id, name, token_prefix, token_hash, scopes)
         VALUES ($1, $2, $3, 'step3800', $4, $5)",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(username)
    .bind(&token_hash)
    .bind(&perms_vec)
    .execute(owner_pool)
    .await?;

    Ok(raw_token)
}

fn write_pack_file(
    pack_dir: &Path,
    rel_path: &str,
    content: &[u8],
    sha_map: &mut BTreeMap<String, String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let full = pack_dir.join(rel_path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&full, content)?;
    sha_map.insert(String::from(rel_path), hex::encode(Sha256::digest(content)));
    Ok(())
}

fn create_fixture_catalog() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("axpoint_step38_packs_{}", Uuid::new_v4()));
    let packs_dir = root.join("packs");
    write_extension_fixture_pack(&packs_dir)?;
    write_standard_fixture_pack(&packs_dir)?;
    Ok(root)
}

fn write_extension_fixture_pack(packs_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let ext_dir = packs_dir.join("grid_spot_pack");
    std::fs::create_dir_all(&ext_dir)?;

    let mut ext_sha = BTreeMap::new();
    write_pack_file(
        &ext_dir,
        "schema.json",
        serde_json::to_vec_pretty(&serde_json::json!({
            "node_types": [{
                "name": "GridUnit",
                "display_name": "Grid Unit",
                "description": "Dispatchable regional grid unit",
                "icon": "zap",
                "color": "#0891b2",
                "title_template": "{prop.zone}",
                "properties": [
                    { "name": "zone", "display_name": "Zone", "kind": "ATTRIBUTE", "data_type": "STRING", "required": false, "pii_category": "NONE" },
                    { "name": "capacity_mw", "display_name": "Capacity", "kind": "METRIC", "data_type": "FLOAT64", "required": false, "pii_category": "NONE" }
                ],
                "agg_rules": [],
                "derived_rules": [],
                "sync_to_knowledge": false,
                "pos_x": 80.0,
                "pos_y": 120.0
            }],
            "edge_types": [],
            "mappings": []
        }))?
        .as_slice(),
        &mut ext_sha,
    )?;
    write_pack_file(
        &ext_dir,
        "datasets/grid_units.csv",
        b"unit_id,zone,capacity_mw\nGU-01,EAST,320.0\nGU-02,NORTH,280.0\nGU-03,SOUTH,410.0\n",
        &mut ext_sha,
    )?;
    write_pack_file(
        &ext_dir,
        "flows/hourly_dispatch.json",
        serde_json::to_vec_pretty(&serde_json::json!({
            "key": "hourly_dispatch",
            "name": "Grid Hourly Dispatch",
            "slug": "grid-hourly-dispatch",
            "description": "Scheduled dispatch evaluation flow",
            "nodes": [{
                "id": "agg_root",
                "kind": "AGG_TRIGGER",
                "label": "Trigger Rollup",
                "pos": { "x": 120.0, "y": 120.0 },
                "config": { "full": true }
            }],
            "edges": [],
            "trigger_cfg": {
                "type": "CRON",
                "cron": "0 * * * *",
                "timezone": "UTC"
            }
        }))?
        .as_slice(),
        &mut ext_sha,
    )?;
    write_pack_file(
        &ext_dir,
        "dashboards/cockpit.json",
        serde_json::to_vec_pretty(&serde_json::json!({
            "key": "cockpit",
            "name": "Grid Spot Cockpit",
            "slug": "grid-spot-cockpit",
            "description": "Operational twin view",
            "widgets": []
        }))?
        .as_slice(),
        &mut ext_sha,
    )?;
    let ext_manifest = serde_json::json!({
        "id": "grid_spot_pack",
        "name": "Grid Spot Operations Pack",
        "version": "1.0.0",
        "industry": "Energy",
        "description": "Controlled extension pack for regional grid dispatch",
        "pack_kind": "EXTENSION",
        "contents": {
            "schema": "schema.json",
            "datasets": [{
                "key": "grid_units_sample",
                "name": "grid_units_sample",
                "file": "datasets/grid_units.csv",
                "sync_mode": "SNAPSHOT"
            }],
            "flows": ["flows/hourly_dispatch.json"],
            "dashboards": ["dashboards/cockpit.json"]
        },
        "sha256": ext_sha
    });
    std::fs::write(
        ext_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&ext_manifest)?,
    )?;
    Ok(())
}

fn write_standard_fixture_pack(packs_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let std_dir = packs_dir.join("warehouse_static_pack");
    std::fs::create_dir_all(&std_dir)?;
    let mut std_sha = BTreeMap::new();
    write_pack_file(
        &std_dir,
        "schema.json",
        br#"{"node_types":[],"edge_types":[],"mappings":[]}"#,
        &mut std_sha,
    )?;
    let std_manifest = serde_json::json!({
        "id": "warehouse_static_pack",
        "name": "Warehouse Static Sample Pack",
        "version": "1.0.0",
        "industry": "Logistics",
        "description": "Standard static sample template pack",
        "pack_kind": "STANDARD",
        "contents": { "schema": "schema.json" },
        "sha256": std_sha
    });
    std::fs::write(
        std_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&std_manifest)?,
    )?;
    Ok(())
}

fn admin_perm_strs() -> Vec<&'static str> {
    axpoint_domain::enums::Permission::ALL
        .iter()
        .map(|p| p.as_str())
        .collect()
}

async fn verify_preconditions_and_rbac(
    client: &reqwest::Client,
    base_url: &str,
    admin_token: &str,
    viewer_token: &str,
) -> TestResult {
    let packs_resp: PaginatedList<ExtensionPackSummary> = client
        .get(format!("{base_url}/api/axops/packs"))
        .bearer_auth(admin_token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if packs_resp.items.len() != 1 {
        return Err(format!("expected 1 extension pack, got {}", packs_resp.items.len()).into());
    }
    let first = packs_resp.items.first().ok_or("missing extension pack")?;
    if first.pack_id != "grid_spot_pack" || first.enabled || first.active_flow_count != 0 {
        return Err("extension pack must default to enabled=false and active_flow_count=0".into());
    }
    if first.primary_dashboard_slug.as_deref() != Some("grid-spot-cockpit") {
        return Err("unexpected primary_dashboard_slug".into());
    }

    let disabled_install = client
        .post(format!(
            "{base_url}/api/axops/templates/grid_spot_pack/install"
        ))
        .bearer_auth(admin_token)
        .json(&serde_json::json!({}))
        .send()
        .await?;
    if disabled_install.status() != StatusCode::UNPROCESSABLE_ENTITY {
        return Err(format!(
            "expected 422 on disabled install, got {}",
            disabled_install.status()
        )
        .into());
    }
    let err_json: serde_json::Value = disabled_install.json().await?;
    if err_json
        .get("error_code")
        .and_then(serde_json::Value::as_str)
        != Some("ACTION_PRECONDITION_FAILED")
    {
        return Err(format!("unexpected error code: {err_json}").into());
    }

    let std_plan = client
        .post(format!(
            "{base_url}/api/axops/templates/warehouse_static_pack/plan"
        ))
        .bearer_auth(admin_token)
        .json(&serde_json::json!({}))
        .send()
        .await?;
    if !std_plan.status().is_success() {
        return Err("STANDARD pack plan must succeed without enablement precondition".into());
    }

    let viewer_put = client
        .put(format!("{base_url}/api/axops/packs/grid_spot_pack/state"))
        .bearer_auth(viewer_token)
        .json(&serde_json::json!({ "enabled": true }))
        .send()
        .await?;
    if viewer_put.status() != StatusCode::FORBIDDEN {
        return Err("viewer without OPS_ADMIN must receive 403 on pack state mutation".into());
    }

    let missing_cred_put = client
        .put(format!("{base_url}/api/axops/packs/grid_spot_pack/state"))
        .bearer_auth(admin_token)
        .json(&serde_json::json!({
            "enabled": true,
            "credential_id": Uuid::new_v4()
        }))
        .send()
        .await?;
    if missing_cred_put.status() != StatusCode::NOT_FOUND {
        return Err("unknown credential_id must return 404 CREDENTIAL_NOT_FOUND".into());
    }
    Ok(())
}

async fn create_extension_feed_connection(
    client: &reqwest::Client,
    owner_pool: &PgPool,
    base_url: &str,
    admin_token: &str,
    tenant_id: &str,
) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let resp = client
        .post(format!("{base_url}/api/axhub/connections"))
        .bearer_auth(admin_token)
        .json(&serde_json::json!({
            "name": "grid_feed_conn",
            "connector_type": "EXTENSION_FEED",
            "config": {
                "pack_id": "grid_spot_pack",
                "feed_key": "regional_tariffs",
                "api_key": "TOP_SECRET_GRID_TOKEN_999"
            }
        }))
        .send()
        .await?
        .error_for_status()?;
    let conn_json: serde_json::Value = resp.json().await?;
    let conn_id_str = conn_json
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing connection id")?;
    let conn_id = Uuid::parse_str(conn_id_str)?;

    let cred_id: Uuid = sqlx::query_scalar(
        "SELECT credential_id FROM ds_connections WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(conn_id)
    .fetch_one(owner_pool)
    .await?;
    Ok((conn_id, cred_id))
}

async fn verify_suspend_preserves_lake_and_blocks_feed(
    client: &reqwest::Client,
    owner_pool: &PgPool,
    base_url: &str,
    admin_token: &str,
    tenant_a: &str,
    conn_id: Uuid,
    cred_id: Uuid,
) -> TestResult {
    let scheduled_before: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ax_scheduled_flows() WHERE tenant_id = $1")
            .bind(tenant_a)
            .fetch_one(owner_pool)
            .await?;
    if scheduled_before != 1 {
        return Err(format!("expected 1 active scheduled flow, got {scheduled_before}").into());
    }

    let test_ok = client
        .post(format!("{base_url}/api/axhub/connections/{conn_id}/test"))
        .bearer_auth(admin_token)
        .send()
        .await?;
    if !test_ok.status().is_success() {
        return Err("EXTENSION_FEED test must succeed when pack is enabled".into());
    }

    let disable_resp: ExtensionPackSummary = client
        .put(format!("{base_url}/api/axops/packs/grid_spot_pack/state"))
        .bearer_auth(admin_token)
        .json(&serde_json::json!({
            "enabled": false,
            "credential_id": cred_id,
            "config_json": { "region": "east" }
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if disable_resp.enabled || disable_resp.active_flow_count != 0 {
        return Err("pack must report enabled=false and active_flow_count=0 after freeze".into());
    }

    let scheduled_after: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ax_scheduled_flows() WHERE tenant_id = $1")
            .bind(tenant_a)
            .fetch_one(owner_pool)
            .await?;
    if scheduled_after != 0 {
        return Err("ax_scheduled_flows() must exclude suspended pack flows".into());
    }

    let feed_blocked = client
        .post(format!("{base_url}/api/axhub/connections/{conn_id}/test"))
        .bearer_auth(admin_token)
        .send()
        .await?;
    if feed_blocked.status() != StatusCode::FORBIDDEN {
        return Err(format!(
            "expected 403 PACK_DISABLED on feed test, got {}",
            feed_blocked.status()
        )
        .into());
    }

    let (ds_rows, node_cnt, audit_cnt): (i64, i64, i64) = sqlx::query_as(
        "SELECT
            COALESCE((SELECT sum(row_count)::bigint FROM ds_datasets WHERE tenant_id = $1), 0),
            (SELECT count(*) FROM xb_nodes WHERE tenant_id = $1),
            (SELECT count(*) FROM sec_audit_logs WHERE tenant_id = $1 AND action = 'PACK_STATE_CHANGE')",
    )
    .bind(tenant_a)
    .fetch_one(owner_pool)
    .await?;
    if ds_rows != 3 || node_cnt != 1 {
        return Err(format!(
            "data loss detected on suspend: ds_rows={ds_rows}, node_cnt={node_cnt}"
        )
        .into());
    }
    if audit_cnt < 2 {
        return Err(format!("expected >= 2 PACK_STATE_CHANGE audit logs, got {audit_cnt}").into());
    }
    Ok(())
}

#[tokio::test]
async fn extension_pack_governance_lifecycle_atomic_freeze_and_rls_isolation() -> TestResult {
    let Some((app_url, _app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };
    let catalog_root = create_fixture_catalog()?;
    let env = spawn_test_server(&app_url, &catalog_root, None, None).await?;
    let client = reqwest::Client::new();

    let tenant_a = unique_tenant("s38_ta");
    let tenant_b = unique_tenant("s38_tb");
    let admin_perms = admin_perm_strs();
    let admin_a = provision_api_token(&owner_pool, &tenant_a, "ops_admin_a", &admin_perms).await?;
    let viewer_a = provision_api_token(&owner_pool, &tenant_a, "viewer_a", &["DATA_READ"]).await?;
    let admin_b = provision_api_token(&owner_pool, &tenant_b, "ops_admin_b", &admin_perms).await?;

    verify_preconditions_and_rbac(&client, &env.base_url, &admin_a, &viewer_a).await?;

    let (conn_id, cred_id) =
        create_extension_feed_connection(&client, &owner_pool, &env.base_url, &admin_a, &tenant_a)
            .await?;

    let enable_raw = client
        .put(format!(
            "{}/api/axops/packs/grid_spot_pack/state",
            env.base_url
        ))
        .bearer_auth(&admin_a)
        .json(&serde_json::json!({
            "enabled": true,
            "credential_id": cred_id,
            "config_json": { "region": "east" }
        }))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(!enable_raw.contains("TOP_SECRET_GRID_TOKEN_999"));
    let enabled_summary: ExtensionPackSummary = serde_json::from_str(&enable_raw)?;
    assert!(enabled_summary.enabled);
    assert_eq!(enabled_summary.credential_id, Some(cred_id));
    assert_eq!(
        enabled_summary.credential_name.as_deref(),
        Some("grid_feed_conn")
    );

    // Cross-tenant RLS check on ax_pack_states: tenant_b still sees enabled = false.
    let packs_b: PaginatedList<ExtensionPackSummary> = client
        .get(format!("{}/api/axops/packs", env.base_url))
        .bearer_auth(&admin_b)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let b_item = packs_b.items.first().ok_or("missing pack on tenant_b")?;
    assert!(!b_item.enabled);
    assert!(b_item.credential_id.is_none());

    let installed: TemplateInstallRecord = client
        .post(format!(
            "{}/api/axops/templates/grid_spot_pack/install",
            env.base_url
        ))
        .bearer_auth(&admin_a)
        .json(&serde_json::json!({}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(installed.status, TemplateInstallStatus::Installed);

    sqlx::query(
        "INSERT INTO xb_nodes (id, tenant_id, subgraph_slug, type_name, node_key, title, metrics)
         VALUES ($1, $2, 'main', 'GridUnit', 'GU-01', 'East Unit 01', '{\"capacity_mw\":320.0}'::jsonb)",
    )
    .bind(Uuid::new_v4())
    .bind(&tenant_a)
    .execute(&owner_pool)
    .await?;

    verify_suspend_preserves_lake_and_blocks_feed(
        &client,
        &owner_pool,
        &env.base_url,
        &admin_a,
        &tenant_a,
        conn_id,
        cred_id,
    )
    .await?;

    let _cleanup = std::fs::remove_dir_all(&catalog_root);
    Ok(())
}

#[tokio::test]
async fn process_guardrail_allowed_packs_none_hides_and_blocks_extension_packs() -> TestResult {
    let Some((app_url, _app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };
    let catalog_root = create_fixture_catalog()?;
    let env = spawn_test_server(&app_url, &catalog_root, Some("none"), None).await?;
    let client = reqwest::Client::new();

    let tenant = unique_tenant("s38_guard");
    let admin_perms = admin_perm_strs();
    let admin = provision_api_token(&owner_pool, &tenant, "guard_admin", &admin_perms).await?;

    let packs_resp: PaginatedList<ExtensionPackSummary> = client
        .get(format!("{}/api/axops/packs", env.base_url))
        .bearer_auth(&admin)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(packs_resp.items.len(), 0);

    let tpl_list: serde_json::Value = client
        .get(format!("{}/api/axops/templates", env.base_url))
        .bearer_auth(&admin)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let tpl_ids: Vec<&str> = tpl_list
        .get("items")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |arr| {
            arr.iter()
                .filter_map(|i| i.get("id").and_then(serde_json::Value::as_str))
                .collect()
        });
    assert!(tpl_ids.contains(&"warehouse_static_pack"));
    assert!(!tpl_ids.contains(&"grid_spot_pack"));

    let put_state = client
        .put(format!(
            "{}/api/axops/packs/grid_spot_pack/state",
            env.base_url
        ))
        .bearer_auth(&admin)
        .json(&serde_json::json!({ "enabled": true }))
        .send()
        .await?;
    assert_eq!(put_state.status(), StatusCode::FORBIDDEN);
    let put_err: serde_json::Value = put_state.json().await?;
    assert_eq!(
        put_err
            .get("error_code")
            .and_then(serde_json::Value::as_str),
        Some("PACK_DISABLED")
    );

    let inst = client
        .post(format!(
            "{}/api/axops/templates/grid_spot_pack/install",
            env.base_url
        ))
        .bearer_auth(&admin)
        .json(&serde_json::json!({}))
        .send()
        .await?;
    assert_eq!(inst.status(), StatusCode::FORBIDDEN);

    let _cleanup = std::fs::remove_dir_all(&catalog_root);
    Ok(())
}

fn seed_local_ducklake_panel(
    data_root: &Path,
    tenant_id: &str,
    table_name: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(data_root)?;
    let canon_root = std::fs::canonicalize(data_root).unwrap_or_else(|_| data_root.to_path_buf());
    let lake_dir = canon_root.join("lake");
    std::fs::create_dir_all(&lake_dir)?;
    let catalog_file = canon_root.join("lake_catalog.ducklake");

    let conn = axpoint_analytics::duckdb::Connection::open_in_memory()?;
    let sql = format!(
        "LOAD ducklake;
         ATTACH 'ducklake:{cat}' AS lake_seed (DATA_PATH '{lake}/');
         CREATE SCHEMA IF NOT EXISTS lake_seed.\"tenant_{tenant}\";
         CREATE TABLE lake_seed.\"tenant_{tenant}\".\"{tbl}\" AS
             SELECT '2026-03-01' AS step_key, 'U-01' AS entity_key, 'NORTH' AS group_key,
                    0.95::DOUBLE AS rank_score, 10.0::DOUBLE AS entry_price, 10.6::DOUBLE AS mark_price,
                    'REGIME_STEADY' AS regime_code, FALSE AS entry_blocked, FALSE AS exit_blocked
             UNION ALL
             SELECT '2026-03-01', 'U-02', 'SOUTH', 0.82::DOUBLE, 20.0::DOUBLE, 20.4::DOUBLE,
                    'REGIME_STEADY', FALSE, FALSE
             UNION ALL
             SELECT '2026-03-02', 'U-01', 'NORTH', 0.96::DOUBLE, 10.6::DOUBLE, 11.4::DOUBLE,
                    'REGIME_STEADY', FALSE, FALSE
             UNION ALL
             SELECT '2026-03-02', 'U-02', 'SOUTH', 0.78::DOUBLE, 20.4::DOUBLE, 21.0::DOUBLE,
                    'REGIME_STEADY', FALSE, FALSE;
         DETACH lake_seed;",
        cat = catalog_file.to_string_lossy().replace('\'', "''"),
        lake = lake_dir.to_string_lossy().replace('\'', "''"),
        tenant = tenant_id,
        tbl = table_name,
    );
    conn.execute_batch(&sql)?;
    Ok(())
}

async fn register_seeded_panel_dataset(
    owner_pool: &PgPool,
    tenant_id: &str,
    table_name: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query(
        "INSERT INTO ds_datasets (
            id, tenant_id, name, display_name, description, source_kind, source_ref,
            sync_mode, schema_policy, lake_schema, lake_table, schema_json, row_count, status
         ) VALUES (
            $1, $2, $3, $3, 'Seeded panel dataset', 'FILE_TABLE', '{}'::jsonb,
            'SNAPSHOT', 'EVOLVE', $4, $3, '[]'::jsonb, 4, 'READY'
         )",
    )
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(table_name)
    .bind(format!("tenant_{tenant_id}"))
    .execute(owner_pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn axflow_operators_and_axsim_panel_replays_crud_rbac_and_rls() -> TestResult {
    let Some((app_url, _app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };
    let catalog_root = create_fixture_catalog()?;
    let tenant_a = unique_tenant("s38_ra");
    let tenant_b = unique_tenant("s38_rb");
    let sim_a =
        provision_api_token(&owner_pool, &tenant_a, "sim_a", &["DATA_READ", "SIM_RUN"]).await?;
    let viewer_a = provision_api_token(&owner_pool, &tenant_a, "ro_a", &["DATA_READ"]).await?;
    let sim_b =
        provision_api_token(&owner_pool, &tenant_b, "sim_b", &["DATA_READ", "SIM_RUN"]).await?;

    let data_root = std::env::temp_dir().join(format!("axpoint_step38_replay_{}", Uuid::new_v4()));
    seed_local_ducklake_panel(&data_root, &tenant_a, "grid_panel_obs")?;
    register_seeded_panel_dataset(&owner_pool, &tenant_a, "grid_panel_obs").await?;

    let env = spawn_test_server(&app_url, &catalog_root, None, Some(data_root)).await?;
    let client = reqwest::Client::new();

    // 1. /api/axflow/operators exposes TABULAR_SCORE and PANEL_REPLAY.
    let ops_json: serde_json::Value = client
        .get(format!("{}/api/axflow/operators", env.base_url))
        .bearer_auth(&viewer_a)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let kinds: Vec<&str> = ops_json
        .get("items")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |arr| {
            arr.iter()
                .filter_map(|o| o.get("kind").and_then(serde_json::Value::as_str))
                .collect()
        });
    assert!(kinds.contains(&"TABULAR_SCORE"));
    assert!(kinds.contains(&"PANEL_REPLAY"));

    // 2. RBAC: viewer without SIM_RUN receives 403 on POST /api/axsim/replays.
    let replay_body = serde_json::json!({
        "name": "Regional Slot Dispatch Replay",
        "subgraph_slug": "main",
        "spec": {
            "panel_dataset": "grid_panel_obs",
            "slot_count": 2,
            "rebalance_interval_steps": 1,
            "tenure_steps": 2,
            "initial_budget": 10000.0,
            "unit_quantum": 10.0
        }
    });
    let ro_post = client
        .post(format!("{}/api/axsim/replays", env.base_url))
        .bearer_auth(&viewer_a)
        .json(&replay_body)
        .send()
        .await?;
    assert_eq!(ro_post.status(), StatusCode::FORBIDDEN);

    // 3. Create, list, get, series, cross-tenant RLS, RBAC delete, and delete.
    let create_resp = client
        .post(format!("{}/api/axsim/replays", env.base_url))
        .bearer_auth(&sim_a)
        .json(&replay_body)
        .send()
        .await?;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let created: SimReplayRecord = create_resp.json().await?;
    assert_eq!(created.status, ScenarioStatus::Succeeded);

    verify_replay_read_rls_and_delete(
        &client,
        &owner_pool,
        &ReplayCheckCtx {
            base_url: &env.base_url,
            tenant_a: &tenant_a,
            sim_a: &sim_a,
            viewer_a: &viewer_a,
            sim_b: &sim_b,
            replay_id: created.id,
        },
    )
    .await?;
    let _cleanup = std::fs::remove_dir_all(&catalog_root);
    Ok(())
}

struct ReplayCheckCtx<'a> {
    base_url: &'a str,
    tenant_a: &'a str,
    sim_a: &'a str,
    viewer_a: &'a str,
    sim_b: &'a str,
    replay_id: Uuid,
}

async fn verify_replay_read_rls_and_delete(
    client: &reqwest::Client,
    owner_pool: &PgPool,
    ctx: &ReplayCheckCtx<'_>,
) -> TestResult {
    let base_url = ctx.base_url;
    let replay_id = ctx.replay_id;

    let listed: PaginatedList<SimReplayRecord> = client
        .get(format!("{base_url}/api/axsim/replays"))
        .bearer_auth(ctx.viewer_a)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if !listed.items.iter().any(|r| r.id == replay_id) {
        return Err("created replay missing from GET /api/axsim/replays".into());
    }

    let fetched: SimReplayRecord = client
        .get(format!("{base_url}/api/axsim/replays/{replay_id}"))
        .bearer_auth(ctx.viewer_a)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if fetched.name != "Regional Slot Dispatch Replay" {
        return Err("unexpected replay name on GET /api/axsim/replays/{id}".into());
    }

    let series_resp: SimReplaySeriesResponse = client
        .get(format!("{base_url}/api/axsim/replays/{replay_id}/series"))
        .bearer_auth(ctx.viewer_a)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if series_resp.replay_id != replay_id || series_resp.series.len() != 2 {
        return Err(format!(
            "expected 2 replay series points, got {}",
            series_resp.series.len()
        )
        .into());
    }

    // Cross-tenant RLS isolation: tenant_b cannot see or fetch tenant_a's replay.
    let list_b: PaginatedList<SimReplayRecord> = client
        .get(format!("{base_url}/api/axsim/replays"))
        .bearer_auth(ctx.sim_b)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if list_b.items.iter().any(|r| r.id == replay_id) {
        return Err("cross-tenant leak in GET /api/axsim/replays".into());
    }
    let get_b = client
        .get(format!("{base_url}/api/axsim/replays/{replay_id}"))
        .bearer_auth(ctx.sim_b)
        .send()
        .await?;
    if get_b.status() != StatusCode::NOT_FOUND {
        return Err("tenant_b GET /api/axsim/replays/{id} must return 404".into());
    }

    // RBAC on DELETE: viewer without SIM_RUN gets 403.
    let ro_del = client
        .delete(format!("{base_url}/api/axsim/replays/{replay_id}"))
        .bearer_auth(ctx.viewer_a)
        .send()
        .await?;
    if ro_del.status() != StatusCode::FORBIDDEN {
        return Err("viewer DELETE /api/axsim/replays/{id} must return 403".into());
    }

    let audit_cnt: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sec_audit_logs WHERE tenant_id = $1 AND action = 'SIM_REPLAY_RUN'",
    )
    .bind(ctx.tenant_a)
    .fetch_one(owner_pool)
    .await?;
    if audit_cnt < 1 {
        return Err("missing SIM_REPLAY_RUN audit record".into());
    }

    let del_ok = client
        .delete(format!("{base_url}/api/axsim/replays/{replay_id}"))
        .bearer_auth(ctx.sim_a)
        .send()
        .await?;
    if !del_ok.status().is_success() {
        return Err("authorized DELETE /api/axsim/replays/{id} failed".into());
    }

    let after_del = client
        .get(format!("{base_url}/api/axsim/replays/{replay_id}"))
        .bearer_auth(ctx.sim_a)
        .send()
        .await?;
    if after_del.status() != StatusCode::NOT_FOUND {
        return Err("deleted replay must return 404".into());
    }
    Ok(())
}

//! Step 36 integration tests covering:
//! 1. `ASOF JOIN` backward temporal alignment, `400 SQL_REJECTED` anti-lookahead rejection,
//!    cross-sectional window functions, and dynamic PII masking over live HTTP `/api/analytics/sql/*`;
//! 2. `an_score_models` registration (`PROPOSED`), `embargo_steps >= horizon_steps` enforcement,
//!    `BUILDER` token guard, atomic `promote` (`CONFIRMED` + prior demotion + `SCORE_MODEL_PROMOTE` audit),
//!    and strict cross-tenant RLS isolation;
//! 3. `DuckLake` Arrow panel + benchmark streaming, next-step `open_val` execution, `exit_blocked` deferral,
//!    halt/unavailable cash retention, multi-core `Rayon` `ALL_ORIGINS` (`1,500` origins over `1,600` steps),
//!    and `load_replay_series` materialization roundtrip.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axpoint_analytics::{
    AnalyticsConfig, CatalogDatasetEntry, SessionPool, TenantCatalog,
    execute_panel_replay_with_pool, load_replay_series_with_pool,
};
use axpoint_db::PgStore;
use axpoint_domain::AppError;
use axpoint_domain::analytics::{PromoteScoreModelResponse, QueryResult, ScoreModelRecord};
use axpoint_domain::axhub::{ColumnMeta, PaginatedList};
use axpoint_domain::enums::{DataType, DesignMaturity, PiiCategory, ReplayOriginMode};
use axpoint_domain::ports::AnalyticsRepository as _;
use axpoint_domain::sim::{PanelColumnMapping, PanelReplaySpec};
use axpoint_security::sha256_hex;
use reqwest::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use sqlx::Row as _;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DEFAULT_ADMIN_DB_URL: &str = "postgres://axpoint:axpoint_secret@127.0.0.1:5432/postgres";

struct IsolatedPgDb {
    admin_url: String,
    db_name: String,
    app_url: String,
    owner_pool: PgPool,
    app_pool: PgPool,
}

impl IsolatedPgDb {
    async fn bootstrap() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let require_db = std::env::var("AXPOINT_REQUIRE_DB_TESTS")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let admin_url = resolve_admin_postgres_url();

        let admin_pool = match PgPoolOptions::new()
            .max_connections(2)
            .connect(&admin_url)
            .await
        {
            Ok(p) => p,
            Err(err) if require_db => return Err(Box::new(err)),
            Err(_) => return Ok(None),
        };

        let short_id: String = Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(12)
            .collect();
        let db_name = format!("axpoint_step36_{short_id}");
        let create_sql = format!("CREATE DATABASE \"{db_name}\"");
        sqlx::query(sqlx::AssertSqlSafe(create_sql))
            .execute(&admin_pool)
            .await?;
        admin_pool.close().await;

        let owner_url = replace_url_db_name(&admin_url, &db_name);
        let app_url = owner_url.replace("axpoint:axpoint_secret", "axpoint_app:axpoint_app_secret");

        let owner_pool = PgPoolOptions::new()
            .max_connections(4)
            .connect(&owner_url)
            .await?;
        sqlx::migrate!("../../../deploy/migrations")
            .run(&owner_pool)
            .await?;

        let app_pool = PgPoolOptions::new()
            .max_connections(4)
            .connect(&app_url)
            .await?;

        Ok(Some(Self {
            admin_url,
            db_name,
            app_url,
            owner_pool,
            app_pool,
        }))
    }

    async fn teardown(self) {
        self.app_pool.close().await;
        self.owner_pool.close().await;
        if let Ok(admin_pool) = PgPoolOptions::new()
            .max_connections(1)
            .connect(&self.admin_url)
            .await
        {
            let drop_sql = format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.db_name);
            if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(drop_sql))
                .execute(&admin_pool)
                .await
            {
                tracing::debug!(error = %err, db = %self.db_name, "drop isolated test db failed");
            }
            admin_pool.close().await;
        }
    }
}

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
        if let Err(err) = std::fs::remove_dir_all(&self.data_root) {
            tracing::debug!(error = %err, "cleanup temp data_root failed");
        }
    }
}

fn resolve_admin_postgres_url() -> String {
    if let Ok(mig) = std::env::var("MIGRATION_DATABASE_URL")
        && !mig.trim().is_empty()
    {
        return replace_url_db_name(mig.trim(), "postgres");
    }
    String::from(DEFAULT_ADMIN_DB_URL)
}

fn replace_url_db_name(url: &str, new_db: &str) -> String {
    let (before_q, q_opt) = match url.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (url, None),
    };
    let base = match before_q.rfind('/') {
        Some(pos) => before_q.get(..pos).unwrap_or(before_q),
        None => before_q,
    };
    match q_opt {
        Some(q) => format!("{base}/{new_db}?{q}"),
        None => format!("{base}/{new_db}"),
    }
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn escape_sql_str(raw: &str) -> String {
    raw.replace('\'', "''")
}

async fn spawn_test_server(
    app_url: &str,
    data_root: PathBuf,
) -> Result<(String, ServerGuard), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let bind_addr = listener.local_addr()?;
    drop(listener);

    let metrics_listener = TcpListener::bind("127.0.0.1:0")?;
    let metrics_addr = metrics_listener.local_addr()?;
    drop(metrics_listener);

    let child = Command::new(env!("CARGO_BIN_EXE_axpoint-server"))
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .env_remove("AXPOINT_LAKE_CATALOG_DSN")
        .env("AXPOINT_ENV", "test")
        .env("DATABASE_URL", app_url)
        .env("AXPOINT_BIND_ADDR", bind_addr.to_string())
        .env("AXPOINT_METRICS_ADDR", metrics_addr.to_string())
        .env("AXPOINT_DATA_ROOT", &data_root)
        .env("PARSER_BASE_URL", "http://127.0.0.1:9")
        .env(
            "AXPOINT_DEV_TOKEN",
            "0123456789abcdef0123456789abcdef_step36_dev",
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let guard = ServerGuard { child, data_root };
    let base_url = format!("http://{bind_addr}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;

    let mut ready = false;
    for _ in 0..80_u8 {
        if let Ok(resp) = client.get(format!("{base_url}/api/health")).send().await
            && resp.status().is_success()
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !ready {
        return Err("axpoint-server failed to become healthy within 8s".into());
    }
    Ok((base_url, guard))
}

async fn provision_token_with_profile(
    owner_pool: &PgPool,
    tenant_id: &str,
    username: &str,
    permissions: &[&str],
    token_profile: &str,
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
    let raw_token = format!("axp_step3600_{raw_secret}");
    let token_hash = sha256_hex(&raw_token);
    sqlx::query(
        "INSERT INTO sec_api_tokens (tenant_id, user_id, name, token_prefix, token_hash, scopes, token_profile)
         VALUES ($1, $2, $3, 'step3600', $4, $5, $6)",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(username)
    .bind(&token_hash)
    .bind(&perms_vec)
    .bind(token_profile)
    .execute(owner_pool)
    .await?;

    Ok(raw_token)
}

fn seed_ducklake_asof_tables(data_root: &Path, tenant_id: &str) -> Result<(), AppError> {
    let raw_lake = data_root.join("lake");
    std::fs::create_dir_all(&raw_lake)
        .map_err(|err| AppError::Config(format!("create lake dir failed: {err}")))?;
    let canon_root = canonical_or_owned(data_root);
    let canon_lake = canonical_or_owned(&raw_lake);
    let catalog_path = canon_root.join("lake_catalog.ducklake");
    let esc_cat = escape_sql_str(&catalog_path.to_string_lossy());
    let esc_lake = escape_sql_str(&canon_lake.to_string_lossy());
    let schema_ident = format!("tenant_{tenant_id}");

    let conn = axpoint_analytics::duckdb::Connection::open_in_memory()
        .map_err(|err| AppError::Config(format!("open in-memory duckdb failed: {err}")))?;
    let sql = format!(
        "LOAD ducklake;
         ATTACH 'ducklake:{esc_cat}' AS lake_rw (DATA_PATH '{esc_lake}/');
         CREATE SCHEMA IF NOT EXISTS lake_rw.\"{schema_ident}\";
         CREATE OR REPLACE TABLE lake_rw.\"{schema_ident}\".\"entity_panel\" (
             entity_key VARCHAR,
             obs_ts INTEGER,
             open_val DOUBLE,
             close_val DOUBLE,
             group_key VARCHAR
         );
         INSERT INTO lake_rw.\"{schema_ident}\".\"entity_panel\" VALUES
             ('E1', 10, 100.0, 102.0, 'G_A'),
             ('E1', 20, 103.0, 106.0, 'G_A'),
             ('E2', 20, 50.0, 52.0, 'G_B');
         CREATE OR REPLACE TABLE lake_rw.\"{schema_ident}\".\"fundamental_snapshots\" (
             entity_key VARCHAR,
             effective_ts INTEGER,
             factor_val DOUBLE,
             contact_email VARCHAR
         );
         INSERT INTO lake_rw.\"{schema_ident}\".\"fundamental_snapshots\" VALUES
             ('E1', 8, 12.5, 'ops_alpha@example.com'),
             ('E1', 15, 24.0, 'ops_alpha@example.com'),
             ('E1', 30, 999.0, 'future_leak@example.com'),
             ('E2', 12, 18.0, 'ops_beta@example.com');
         DETACH lake_rw;"
    );
    conn.execute_batch(&sql)
        .map_err(|err| AppError::Database(format!("seed ducklake asof tables failed: {err}")))
}

async fn register_pg_catalog_datasets(
    owner_pool: &PgPool,
    tenant_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let panel_id = Uuid::new_v4();
    let snap_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO sec_tenants (tenant_id, display_name)
         VALUES ($1, $1)
         ON CONFLICT (tenant_id) DO NOTHING",
    )
    .bind(tenant_id)
    .execute(owner_pool)
    .await?;

    let lake_schema = format!("tenant_{tenant_id}");
    for (ds_id, name, rows) in [
        (panel_id, "entity_panel", 3_i64),
        (snap_id, "fundamental_snapshots", 4_i64),
    ] {
        sqlx::query(
            "INSERT INTO ds_datasets (
                 id, tenant_id, name, display_name, source_kind, source_ref,
                 lake_schema, lake_table, status, row_count
             )
             VALUES ($1, $2, $3, $3, 'FILE_TABLE', '{}'::jsonb, $4, $3, 'READY', $5)",
        )
        .bind(ds_id)
        .bind(tenant_id)
        .bind(name)
        .bind(&lake_schema)
        .bind(rows)
        .execute(owner_pool)
        .await?;
    }

    for (ord, (col, dt)) in [
        ("entity_key", "STRING"),
        ("obs_ts", "INT64"),
        ("open_val", "FLOAT64"),
        ("close_val", "FLOAT64"),
        ("group_key", "STRING"),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO ds_column_meta (dataset_id, tenant_id, column_name, data_type, pii_category, ordinal)
             VALUES ($1, $2, $3, $4, 'NONE', $5)",
        )
        .bind(panel_id)
        .bind(tenant_id)
        .bind(col)
        .bind(dt)
        .bind(i32::try_from(ord).unwrap_or(0))
        .execute(owner_pool)
        .await?;
    }

    for (ord, (col, dt, pii)) in [
        ("entity_key", "STRING", "NONE"),
        ("effective_ts", "INT64", "NONE"),
        ("factor_val", "FLOAT64", "NONE"),
        ("contact_email", "STRING", "EMAIL"),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO ds_column_meta (dataset_id, tenant_id, column_name, data_type, pii_category, pii_confirmed, ordinal)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(snap_id)
        .bind(tenant_id)
        .bind(col)
        .bind(dt)
        .bind(pii)
        .bind(pii != "NONE")
        .bind(i32::try_from(ord).unwrap_or(0))
        .execute(owner_pool)
        .await?;
    }
    Ok(())
}

async fn verify_http_asof_and_windows(base_url: &str, token_a: &str) -> TestResult {
    let client = reqwest::Client::new();

    // 1. Valid backward ASOF JOIN (`>=`) aligns point-in-time values without leaking effective_ts=30 (999.0) and masks PII!
    let valid_resp = client
        .post(format!("{base_url}/api/analytics/sql/run"))
        .bearer_auth(token_a)
        .json(&json!({
            "sql": "SELECT o.entity_key, o.obs_ts, s.effective_ts, s.factor_val, s.contact_email \
                    FROM entity_panel o \
                    ASOF JOIN fundamental_snapshots s \
                      ON o.entity_key = s.entity_key AND o.obs_ts >= s.effective_ts \
                    ORDER BY o.entity_key ASC, o.obs_ts ASC"
        }))
        .send()
        .await?;
    assert_eq!(valid_resp.status(), StatusCode::OK);
    let qr: QueryResult = valid_resp.json().await?;
    assert_eq!(qr.row_count, 3);
    assert_eq!(
        qr.rows.first().and_then(|r| r.get("factor_val")),
        Some(&json!(12.5))
    );
    assert_eq!(
        qr.rows.get(1).and_then(|r| r.get("factor_val")),
        Some(&json!(24.0))
    );
    assert_eq!(
        qr.rows.get(2).and_then(|r| r.get("factor_val")),
        Some(&json!(18.0))
    );
    let masked_email = qr
        .rows
        .first()
        .and_then(|r| r.get("contact_email"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(
        masked_email.contains('*') && !masked_email.contains("ops_alpha"),
        "expected masked email, got {masked_email}"
    );

    // 2. Reversed `s.effective_ts <= o.obs_ts` and cross-sectional window functions also succeed!
    let win_resp = client
        .post(format!("{base_url}/api/analytics/sql/run"))
        .bearer_auth(token_a)
        .json(&json!({
            "sql": "SELECT o.entity_key, o.obs_ts, \
                    percent_rank() OVER (PARTITION BY o.obs_ts ORDER BY s.factor_val) AS pr, \
                    quantile_cont(s.factor_val, 0.5) OVER (PARTITION BY o.obs_ts) AS med \
                    FROM entity_panel o \
                    ASOF LEFT JOIN fundamental_snapshots s \
                      ON o.entity_key = s.entity_key AND s.effective_ts <= o.obs_ts \
                    ORDER BY o.obs_ts ASC, o.entity_key ASC"
        }))
        .send()
        .await?;
    assert_eq!(win_resp.status(), StatusCode::OK);

    // 3. Future-referencing ASOF inequalities (`<`, `<=`, reversed `>`) are rejected with 400 SQL_REJECTED!
    for bad_sql in [
        "SELECT o.entity_key, s.factor_val FROM entity_panel o ASOF JOIN fundamental_snapshots s ON o.entity_key = s.entity_key AND o.obs_ts < s.effective_ts",
        "SELECT o.entity_key, s.factor_val FROM entity_panel o ASOF JOIN fundamental_snapshots s ON o.entity_key = s.entity_key AND o.obs_ts <= s.effective_ts",
        "SELECT o.entity_key, s.factor_val FROM entity_panel o ASOF JOIN fundamental_snapshots s ON o.entity_key = s.entity_key AND s.effective_ts > o.obs_ts",
    ] {
        let rej = client
            .post(format!("{base_url}/api/analytics/sql/run"))
            .bearer_auth(token_a)
            .json(&json!({ "sql": bad_sql }))
            .send()
            .await?;
        assert_eq!(rej.status(), StatusCode::BAD_REQUEST, "sql: {bad_sql}");
        let body: serde_json::Value = rej.json().await?;
        assert_eq!(body.get("error_code"), Some(&json!("SQL_REJECTED")));
    }

    Ok(())
}

async fn verify_score_models_lifecycle_and_rls(
    base_url: &str,
    owner_pool: &PgPool,
    app_pool: &PgPool,
    tenant_a: &str,
    primary_admin_token: &str,
    primary_builder_token: &str,
    other_tenant_token: &str,
) -> TestResult {
    let client = reqwest::Client::new();
    let store = PgStore::new(app_pool.clone());

    // 1. embargo_steps < horizon_steps rejected with 400 INVALID_ARGUMENT
    let bad_embargo = client
        .post(format!("{base_url}/api/analytics/score-models"))
        .bearer_auth(primary_admin_token)
        .json(&json!({
            "model_key": "panel_ranker_core",
            "display_name": "Invalid Embargo Model",
            "horizon_steps": 10,
            "embargo_steps": 5,
            "spec_json": {"kind": "RANKER"}
        }))
        .send()
        .await?;
    assert_eq!(bad_embargo.status(), StatusCode::BAD_REQUEST);
    let bad_body: serde_json::Value = bad_embargo.json().await?;
    assert_eq!(bad_body.get("error_code"), Some(&json!("INVALID_ARGUMENT")));

    // 2. Register v1 -> 201 PROPOSED
    let v1_resp = client
        .post(format!("{base_url}/api/analytics/score-models"))
        .bearer_auth(primary_admin_token)
        .json(&json!({
            "model_key": "panel_ranker_core",
            "display_name": "Ranker v1",
            "horizon_steps": 10,
            "embargo_steps": 12,
            "spec_json": {"version": 1},
            "metrics_json": {"rank_ic_mean": 0.08}
        }))
        .send()
        .await?;
    assert_eq!(v1_resp.status(), StatusCode::CREATED);
    let v1: ScoreModelRecord = v1_resp.json().await?;
    assert_eq!(v1.maturity, DesignMaturity::Proposed);
    assert!(
        store
            .get_confirmed_score_model(tenant_a, "panel_ranker_core")
            .await?
            .is_none()
    );

    // 3. BUILDER token is forbidden from promoting to CONFIRMED
    let builder_promote = client
        .post(format!(
            "{base_url}/api/analytics/score-models/{}/promote",
            v1.id
        ))
        .bearer_auth(primary_builder_token)
        .send()
        .await?;
    assert_eq!(builder_promote.status(), StatusCode::FORBIDDEN);

    // 4. Promote v1 -> CONFIRMED + SCORE_MODEL_PROMOTE audit
    let prom_v1_resp = client
        .post(format!(
            "{base_url}/api/analytics/score-models/{}/promote",
            v1.id
        ))
        .bearer_auth(primary_admin_token)
        .send()
        .await?;
    assert_eq!(prom_v1_resp.status(), StatusCode::OK);
    let prom_v1: PromoteScoreModelResponse = prom_v1_resp.json().await?;
    assert_eq!(prom_v1.model.maturity, DesignMaturity::Confirmed);
    assert_eq!(prom_v1.demoted_model_id, None);

    let v2_id = verify_score_model_v2_demotion(
        base_url,
        &client,
        owner_pool,
        tenant_a,
        primary_admin_token,
        v1.id,
    )
    .await?;

    verify_score_models_rls_isolation(base_url, &client, other_tenant_token, v2_id).await
}

async fn verify_score_model_v2_demotion(
    base_url: &str,
    client: &reqwest::Client,
    owner_pool: &PgPool,
    tenant_a: &str,
    primary_admin_token: &str,
    v1_id: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let v2: ScoreModelRecord = client
        .post(format!("{base_url}/api/analytics/score-models"))
        .bearer_auth(primary_admin_token)
        .json(&json!({
            "model_key": "panel_ranker_core",
            "display_name": "Ranker v2",
            "horizon_steps": 10,
            "embargo_steps": 15,
            "spec_json": {"version": 2}
        }))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(v2.maturity, DesignMaturity::Proposed);

    let prom_v2: PromoteScoreModelResponse = client
        .post(format!(
            "{base_url}/api/analytics/score-models/{}/promote",
            v2.id
        ))
        .bearer_auth(primary_admin_token)
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(prom_v2.model.id, v2.id);
    assert_eq!(prom_v2.model.maturity, DesignMaturity::Confirmed);
    assert_eq!(prom_v2.demoted_model_id, Some(v1_id));

    let v1_reloaded: ScoreModelRecord = client
        .get(format!("{base_url}/api/analytics/score-models/{v1_id}"))
        .bearer_auth(primary_admin_token)
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(v1_reloaded.maturity, DesignMaturity::Proposed);

    let audit_cnt: i64 = sqlx::query(
        "SELECT count(*) AS cnt FROM sec_audit_logs WHERE tenant_id = $1 AND action = 'SCORE_MODEL_PROMOTE'",
    )
    .bind(tenant_a)
    .fetch_one(owner_pool)
    .await?
    .get("cnt");
    assert!(
        audit_cnt >= 2,
        "expected >= 2 SCORE_MODEL_PROMOTE audits, got {audit_cnt}"
    );
    Ok(v2.id)
}

async fn verify_score_models_rls_isolation(
    base_url: &str,
    client: &reqwest::Client,
    other_tenant_token: &str,
    target_model_id: Uuid,
) -> TestResult {
    let b_list: PaginatedList<ScoreModelRecord> = client
        .get(format!("{base_url}/api/analytics/score-models"))
        .bearer_auth(other_tenant_token)
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(b_list.items.len(), 0);

    let b_get = client
        .get(format!(
            "{base_url}/api/analytics/score-models/{target_model_id}"
        ))
        .bearer_auth(other_tenant_token)
        .send()
        .await?;
    assert_eq!(b_get.status(), StatusCode::NOT_FOUND);

    let b_prom = client
        .post(format!(
            "{base_url}/api/analytics/score-models/{target_model_id}/promote"
        ))
        .bearer_auth(other_tenant_token)
        .send()
        .await?;
    assert_eq!(b_prom.status(), StatusCode::NOT_FOUND);

    Ok(())
}

#[tokio::test]
async fn step36_http_asof_guard_and_score_models_rls() -> TestResult {
    let Some(db) = IsolatedPgDb::bootstrap().await? else {
        return Ok(());
    };
    let tenant_a = "t36a";
    let tenant_b = "t36b";
    let data_root = std::env::temp_dir().join(format!("axpoint_step36_http_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&data_root)?;

    let run_res: TestResult = async {
        seed_ducklake_asof_tables(&data_root, tenant_a)?;
        register_pg_catalog_datasets(&db.owner_pool, tenant_a).await?;

        let primary_admin_token = provision_token_with_profile(
            &db.owner_pool,
            tenant_a,
            "admin_a",
            &["DATA_READ", "DATA_ADMIN"],
            "GENERAL",
        )
        .await?;
        let primary_builder_token = provision_token_with_profile(
            &db.owner_pool,
            tenant_a,
            "builder_a",
            &["DATA_READ", "DATA_ADMIN"],
            "BUILDER",
        )
        .await?;
        let other_tenant_token = provision_token_with_profile(
            &db.owner_pool,
            tenant_b,
            "admin_b",
            &["DATA_READ", "DATA_ADMIN"],
            "GENERAL",
        )
        .await?;

        let (base_url, _srv) = spawn_test_server(&db.app_url, data_root.clone()).await?;
        verify_http_asof_and_windows(&base_url, &primary_admin_token).await?;
        verify_score_models_lifecycle_and_rls(
            &base_url,
            &db.owner_pool,
            &db.app_pool,
            tenant_a,
            &primary_admin_token,
            &primary_builder_token,
            &other_tenant_token,
        )
        .await?;
        run_python_gate_verifier(&base_url, &primary_admin_token)?;
        Ok(())
    }
    .await;

    db.teardown().await;
    run_res
}

fn run_python_gate_verifier(base_url: &str, token: &str) -> TestResult {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let script_path =
        manifest_dir.join("../../../scripts/gate/tools/verify_step36_asof_and_replay.py");
    let status = Command::new("python3")
        .arg(&script_path)
        .arg("--core-url")
        .arg(base_url)
        .arg("--token")
        .arg(token)
        .status()?;
    assert!(status.success(), "verify_step36_asof_and_replay.py failed");
    Ok(())
}

fn build_replay_catalog(tenant_id: &str) -> TenantCatalog {
    let mut panel_ds =
        CatalogDatasetEntry::simple(Uuid::from_u128(101), "replay_panel", "replay_panel");
    for (idx, col) in [
        "step_key",
        "entity_key",
        "group_key",
        "rank_score",
        "open_val",
        "close_val",
        "regime_code",
        "entry_blocked",
        "exit_blocked",
    ]
    .into_iter()
    .enumerate()
    {
        panel_ds.columns.insert(
            String::from(col),
            ColumnMeta {
                dataset_id: panel_ds.id,
                column_name: String::from(col),
                data_type: DataType::String,
                pii_category: PiiCategory::None,
                pii_confirmed: false,
                description: String::new(),
                business_term: String::new(),
                unit: String::new(),
                ordinal: i32::try_from(idx).unwrap_or(0),
            },
        );
    }

    let bench_ds =
        CatalogDatasetEntry::simple(Uuid::from_u128(102), "bench_series", "bench_series");
    TenantCatalog::new(tenant_id)
        .with_dataset(panel_ds)
        .with_dataset(bench_ds)
}

fn seed_small_mechanics_ducklake(data_root: &Path, tenant_id: &str) -> Result<(), AppError> {
    let raw_lake = data_root.join("lake");
    std::fs::create_dir_all(&raw_lake)
        .map_err(|err| AppError::Config(format!("create mechanics lake dir failed: {err}")))?;
    let canon_root = canonical_or_owned(data_root);
    let canon_lake = canonical_or_owned(&raw_lake);
    let cat_file = canon_root.join("lake_catalog.ducklake");
    let esc_cat = escape_sql_str(&cat_file.to_string_lossy());
    let esc_lake = escape_sql_str(&canon_lake.to_string_lossy());
    let schema_ident = format!("tenant_{tenant_id}");

    // Step 0: E1 top-ranked (90.0), Step 1: E1 enters at next-step open_val=20.0 (1_000 / (20*10)*10 = 50 units -> cash=0, mark=22 -> equity=1100).
    // Step 1: regime='HALT_MODE' -> Step 2 rotation (rebalance_interval=1, slot_count=1): E1 exits at Step 2 open_val=25.0 (50*25=1250 cash),
    // and because Step 1 was HALT_MODE, NO new entry is opened on Step 2 (active_slots == 0, cash == 1250.0 retained!).
    // Step 2: regime='NORMAL', E1 & E2 both entry_blocked=TRUE on Step 3 -> Step 3 still retains cash == 1250.0 (slot_unavailable!).
    let conn = axpoint_analytics::duckdb::Connection::open_in_memory()
        .map_err(|err| AppError::Config(format!("open mechanics duckdb failed: {err}")))?;
    let sql = format!(
        "LOAD ducklake;
         ATTACH 'ducklake:{esc_cat}' AS lake_rw (DATA_PATH '{esc_lake}/');
         CREATE SCHEMA IF NOT EXISTS lake_rw.\"{schema_ident}\";
         CREATE OR REPLACE TABLE lake_rw.\"{schema_ident}\".\"replay_panel\" (
             step_key VARCHAR,
             entity_key VARCHAR,
             group_key VARCHAR,
             rank_score DOUBLE,
             open_val DOUBLE,
             close_val DOUBLE,
             regime_code VARCHAR,
             entry_blocked BOOLEAN,
             exit_blocked BOOLEAN
         );
         INSERT INTO lake_rw.\"{schema_ident}\".\"replay_panel\" VALUES
             ('s0', 'E1', 'G1', 90.0, 15.0, 16.0, 'NORMAL', FALSE, FALSE),
             ('s1', 'E1', 'G1', 90.0, 20.0, 22.0, 'HALT_MODE', FALSE, FALSE),
             ('s2', 'E1', 'G1', 90.0, 25.0, 26.0, 'NORMAL', FALSE, FALSE),
             ('s3', 'E1', 'G1', 90.0, 30.0, 31.0, 'NORMAL', TRUE, FALSE);
         CREATE OR REPLACE TABLE lake_rw.\"{schema_ident}\".\"bench_series\" (
             step_key VARCHAR,
             bench_key VARCHAR,
             step_return DOUBLE
         );
         INSERT INTO lake_rw.\"{schema_ident}\".\"bench_series\" VALUES
             ('s0', 'BM_REF', 0.0),
             ('s1', 'BM_REF', 0.02),
             ('s2', 'BM_REF', 0.01),
             ('s3', 'BM_REF', -0.01);
         DETACH lake_rw;"
    );
    conn.execute_batch(&sql)
        .map_err(|err| AppError::Database(format!("seed small mechanics failed: {err}")))
}

fn seed_1600_step_panel_ducklake(data_root: &Path, tenant_id: &str) -> Result<(), AppError> {
    let raw_lake = data_root.join("lake");
    std::fs::create_dir_all(&raw_lake)
        .map_err(|err| AppError::Config(format!("create 1600-step lake dir failed: {err}")))?;
    let canon_root = canonical_or_owned(data_root);
    let canon_lake = canonical_or_owned(&raw_lake);
    let cat_file = canon_root.join("lake_catalog.ducklake");
    let esc_cat = escape_sql_str(&cat_file.to_string_lossy());
    let esc_lake = escape_sql_str(&canon_lake.to_string_lossy());
    let schema_ident = format!("tenant_{tenant_id}");

    let conn = axpoint_analytics::duckdb::Connection::open_in_memory()
        .map_err(|err| AppError::Config(format!("open 1600-step duckdb failed: {err}")))?;
    let sql = format!(
        "LOAD ducklake;
         ATTACH 'ducklake:{esc_cat}' AS lake_rw (DATA_PATH '{esc_lake}/');
         CREATE SCHEMA IF NOT EXISTS lake_rw.\"{schema_ident}\";
         CREATE OR REPLACE TABLE lake_rw.\"{schema_ident}\".\"replay_panel\" AS
         SELECT
             printf('step_%04d', s.t) AS step_key,
             printf('ENT_%02d', e.k) AS entity_key,
             printf('GRP_%d', e.k % 3) AS group_key,
             CAST(100.0 + ((s.t + e.k * 3) % 13) - e.k * 0.2 AS DOUBLE) AS rank_score,
             CAST(20.0 + s.t * 0.02 + e.k * 0.1 AS DOUBLE) AS open_val,
             CAST(20.05 + s.t * 0.02 + e.k * 0.1 AS DOUBLE) AS close_val,
             CASE WHEN s.t > 0 AND s.t % 200 = 0 THEN 'HALT_MODE' ELSE 'NORMAL' END AS regime_code,
             (s.t + e.k) % 61 = 0 AS entry_blocked,
             (s.t + e.k) % 113 = 0 AS exit_blocked
         FROM generate_series(0, 1599) AS s(t)
         CROSS JOIN generate_series(0, 5) AS e(k);
         CREATE OR REPLACE TABLE lake_rw.\"{schema_ident}\".\"bench_series\" AS
         SELECT
             printf('step_%04d', s.t) AS step_key,
             'BM_REF' AS bench_key,
             CAST(100.0 + s.t * 0.05 AS DOUBLE) AS level
         FROM generate_series(0, 1599) AS s(t);
         DETACH lake_rw;"
    );
    conn.execute_batch(&sql)
        .map_err(|err| AppError::Database(format!("seed 1600-step panel failed: {err}")))
}

async fn verify_small_replay_mechanics_and_series(catalog: &TenantCatalog) -> TestResult {
    let dir_small = std::env::temp_dir().join(format!("axpoint_step36_small_{}", Uuid::new_v4()));
    seed_small_mechanics_ducklake(&dir_small, "default")?;
    let pool_small = SessionPool::new(AnalyticsConfig {
        data_root: dir_small.clone(),
        ..AnalyticsConfig::default()
    });

    let spec_single = PanelReplaySpec {
        panel_dataset: String::from("replay_panel"),
        benchmark_dataset: Some(String::from("bench_series")),
        benchmark_keys: vec![String::from("BM_REF")],
        columns: PanelColumnMapping {
            entry_price_col: String::from("open_val"),
            mark_price_col: String::from("close_val"),
            ..PanelColumnMapping::default()
        },
        origin_mode: ReplayOriginMode::SingleOrigin,
        slot_count: 1,
        rebalance_interval_steps: 1,
        tenure_steps: 1,
        initial_budget: 1_000.0,
        unit_quantum: 10.0,
        retain_top_k: 0,
        halt_regimes: vec![String::from("HALT_MODE")],
        ..PanelReplaySpec::default()
    };

    let out_single = execute_panel_replay_with_pool(
        &pool_small,
        "default",
        catalog.clone(),
        &[],
        None,
        &spec_single,
        Some("replay_series_out"),
    )
    .await?;

    assert_eq!(
        out_single.primary.series.get(1).map(|p| p.equity),
        Some(1_100.0)
    );
    assert_eq!(
        out_single.primary.series.get(2).map(|p| p.active_slots),
        Some(0)
    );
    assert_eq!(
        out_single.primary.series.get(2).map(|p| p.cash),
        Some(1_250.0)
    );
    assert_eq!(
        out_single.primary.series.get(3).map(|p| p.active_slots),
        Some(0)
    );
    assert_eq!(
        out_single.primary.series.get(3).map(|p| p.cash),
        Some(1_250.0)
    );

    let replay_id = Uuid::new_v4();
    let loaded =
        load_replay_series_with_pool(&pool_small, "default", replay_id, "replay_series_out")
            .await?;
    assert_eq!(loaded.replay_id, replay_id);
    assert_eq!(loaded.series, out_single.primary.series);
    assert_eq!(loaded.final_slots, out_single.primary.final_slots);

    let missing_err =
        load_replay_series_with_pool(&pool_small, "default", replay_id, "nonexistent_series").await;
    assert!(matches!(
        missing_err,
        Err(AppError::NotFound("REPLAY_SERIES_NOT_FOUND"))
    ));
    if let Err(err) = std::fs::remove_dir_all(&dir_small) {
        tracing::debug!(error = %err, "cleanup dir_small failed");
    }
    Ok(())
}

async fn verify_1500_origins_ducklake_replay(catalog: TenantCatalog) -> TestResult {
    let dir_1600 = std::env::temp_dir().join(format!("axpoint_step36_1600_{}", Uuid::new_v4()));
    seed_1600_step_panel_ducklake(&dir_1600, "default")?;
    let pool_1600 = SessionPool::new(AnalyticsConfig {
        data_root: dir_1600.clone(),
        ..AnalyticsConfig::default()
    });

    let spec_all = PanelReplaySpec {
        panel_dataset: String::from("replay_panel"),
        benchmark_dataset: Some(String::from("bench_series")),
        benchmark_keys: vec![String::from("BM_REF")],
        columns: PanelColumnMapping {
            entry_price_col: String::from("open_val"),
            mark_price_col: String::from("close_val"),
            ..PanelColumnMapping::default()
        },
        origin_mode: ReplayOriginMode::AllOrigins,
        eval_window_steps: Some(101),
        slot_count: 4,
        rebalance_interval_steps: 5,
        tenure_steps: 101,
        initial_budget: 100_000.0,
        unit_quantum: 10.0,
        retain_top_k: 3,
        halt_regimes: vec![String::from("HALT_MODE")],
        ..PanelReplaySpec::default()
    };

    let out_all =
        execute_panel_replay_with_pool(&pool_1600, "default", catalog, &[], None, &spec_all, None)
            .await?;
    let cohort = out_all
        .cohort
        .ok_or("expected AllOriginsCohortStats for ALL_ORIGINS")?;
    assert_eq!(cohort.origin_count, 1_500);
    assert!(cohort.terminal_multiple_p10 <= cohort.terminal_multiple_p50);
    assert!(cohort.terminal_multiple_p50 <= cohort.terminal_multiple_p90);
    assert!(cohort.mean_benchmark_excess.contains_key("BM_REF"));
    if let Err(err) = std::fs::remove_dir_all(&dir_1600) {
        tracing::debug!(error = %err, "cleanup dir_1600 failed");
    }
    Ok(())
}

#[tokio::test]
async fn step36_ducklake_panel_replay_mechanics_series_roundtrip_and_1500_origins() -> TestResult {
    let catalog = build_replay_catalog("default");
    verify_small_replay_mechanics_and_series(&catalog).await?;
    verify_1500_origins_ducklake_replay(catalog).await?;
    Ok(())
}

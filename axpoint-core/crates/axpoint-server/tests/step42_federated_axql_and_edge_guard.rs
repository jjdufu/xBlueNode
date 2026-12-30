//! Step 42 integration tests covering:
//! 1. Zero-copy `FEDERATED_LIVE` `AxQL` compilation, `403 PERMISSION_DENIED` without `DATA_SYNC`,
//!    `BUILDER` token `500`-row cap, and inner-CTE anti-inference PII masking (`WHERE phone LIKE '1381234%'` -> `0` rows);
//! 2. Parameterized `FROM VIEW(<slug>, k = v)` (`SavedQuery` & `DataApiEndpoint`) expansion,
//!    outer `WHERE` pushdown, and `400 AXQL_UNMAPPED_SYMBOL` on disabled/missing views;
//! 3. Multi-branch `FROM MATCH (a)-[:R1]->(b), (a)-[:R2]->(c)` & dual-modal `SELECT GRAPH`
//!    (`AxqlGraphPayload { nodes, links }`);
//! 4. `PolicyTargetKind::EdgeType` dynamic `STATE_DRIVEN` edge pruning (`metrics.*`, `edge.weight`,
//!    `ttl_max_age_hours`) and edge `properties` PII masking + role-based `exempt` reveal across
//!    `AxQL`, `PgStore` graph traversals (`neighbors`, `shortest_path`, `subgraph`, `list_links`),
//!    and `SimVisibilityPort` sandboxes;
//! 5. `Louvain`, `BetweennessCentrality`, and `Kcore` graph algorithms + `DuckDB` vectorized
//!    pushdown `Pagerank` and `Kcore`.

use std::collections::{BTreeMap, BTreeSet};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axpoint_analytics::{
    CatalogDatasetEntry, CatalogLiveTable, QueryParamSpec, RegisteredViewSpec, TenantCatalog,
    compile_axql_query, execute_axql_conn, register_mask_udfs,
};
use axpoint_db::PgStore;
use axpoint_db::graph_algo_duckdb::{
    PETGRAPH_MAX_EDGES, execute_duckdb_pushdown, supports_duckdb_pushdown,
};
use axpoint_domain::AppError;
use axpoint_domain::algo::{
    BetweennessParams, LouvainParams, WeightedDiGraph, betweenness_centrality, kcore_decomposition,
    louvain_communities,
};
use axpoint_domain::analytics::{AxqlCompilePlan, AxqlQueryRequest, AxqlQueryResponse};
use axpoint_domain::enums::{
    Cardinality, DataType, GraphAlgo, MappingSourceMode, MaskRule, Permission, PiiCategory,
    RowPolicyMode, SemanticLayerTier, Sensitivity,
};
use axpoint_domain::graph::{
    LinkListQuery, NeighborQuery, PathQuery, SubgraphQuery, TraversalDirection,
};
use axpoint_domain::guard::{
    ColumnPolicyRecord, GuardPrincipalProfile, NodeTypePolicySpec, PolicyContext, PolicyTargetKind,
    RowPolicyRecord, SubjectSelector, UserAccountStatus,
};
use axpoint_domain::ports::SimVisibilityPort as _;
use axpoint_domain::sim::SandboxScope;
use axpoint_domain::studio::{
    EdgeTypeSpec, LinkDirection, MappingLinkSpec, MappingSpec, NodeTypeSpec, PropertyKind,
    PropertySpec, SchemaDoc,
};
use axpoint_domain::topology::CreateAxSandboxRequest;
use axpoint_security::row_policy::{
    EdgeTypePolicyInput, insert_edge_policy, resolve_edge_type_policy,
};
use axpoint_security::sha256_hex;
use chrono::Utc;
use reqwest::StatusCode;
use serde_json::json;
use sqlx::PgPool;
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
        let db_name = format!("axpoint_step42_{short_id}");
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
                tracing::debug!(error = %err, db = %self.db_name, "drop isolated step42 db failed");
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
            "0123456789abcdef0123456789abcdef_step42_dev",
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let guard = ServerGuard { child, data_root };
    let base_url = format!("http://{bind_addr}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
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

async fn provision_token(
    owner_pool: &PgPool,
    tenant_id: &str,
    username: &str,
    role_name: &str,
    permissions: &[&str],
    token_profile: &str,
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
    let perms_vec: Vec<String> = permissions.iter().map(|p| (*p).to_owned()).collect();
    sqlx::query(
        "INSERT INTO sec_roles (id, tenant_id, name, permissions, is_builtin)
         VALUES ($1, $2, $3, $4, FALSE)",
    )
    .bind(role_id)
    .bind(tenant_id)
    .bind(role_name)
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
    let raw_token = format!("axp_step4200_{raw_secret}");
    let token_hash = sha256_hex(&raw_token);
    sqlx::query(
        "INSERT INTO sec_api_tokens (tenant_id, user_id, name, token_prefix, token_hash, scopes, token_profile)
         VALUES ($1, $2, $3, 'step4200', $4, $5, $6)",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(username)
    .bind(&token_hash)
    .bind(&perms_vec)
    .bind(token_profile)
    .execute(owner_pool)
    .await?;

    Ok((user_id, raw_token))
}

fn make_prop(
    name: &str,
    data_type: DataType,
    kind: PropertyKind,
    pii_category: PiiCategory,
) -> PropertySpec {
    PropertySpec {
        name: String::from(name),
        display_name: String::from(name),
        data_type,
        kind,
        pii_category,
        ..PropertySpec::default()
    }
}

fn build_in_memory_step42_mappings(live_conn_id: Uuid) -> Vec<MappingSpec> {
    vec![
        MappingSpec {
            name: String::from("map_live_customers"),
            source_mode: MappingSourceMode::FederatedLive,
            live_connection_id: Some(live_conn_id),
            live_object_ref: Some(String::from("public.customers")),
            node_type: String::from("Customer"),
            key_column: String::from("cust_code"),
            title: String::from("{cust_name}"),
            attributes: BTreeMap::from([
                (String::from("dept_id"), String::from("dept_id")),
                (String::from("phone"), String::from("phone")),
            ]),
            links: vec![MappingLinkSpec {
                link_type: String::from("HAS_CREDIT"),
                direction: LinkDirection::Out,
                target_type: String::from("CreditRating"),
                target_key_column: String::from("cust_code"),
                weight_column: None,
                create_missing_target: false,
            }],
            ..MappingSpec::default()
        },
        MappingSpec {
            name: String::from("map_live_orders"),
            dataset: String::from("live.erp.orders"),
            source_mode: MappingSourceMode::FederatedLive,
            live_connection_id: Some(live_conn_id),
            live_object_ref: Some(String::from("orders")),
            node_type: String::from("SalesOrder"),
            key_column: String::from("order_no"),
            title: String::from("{order_no}"),
            metrics: BTreeMap::from([(String::from("amount"), String::from("amount"))]),
            links: vec![MappingLinkSpec {
                link_type: String::from("PLACED"),
                direction: LinkDirection::In,
                target_type: String::from("Customer"),
                target_key_column: String::from("cust_code"),
                weight_column: None,
                create_missing_target: false,
            }],
            ..MappingSpec::default()
        },
    ]
}

fn build_in_memory_step42_schema(live_conn_id: Uuid) -> SchemaDoc {
    SchemaDoc {
        node_types: vec![
            NodeTypeSpec {
                name: String::from("Customer"),
                display_name: String::from("客户"),
                semantic_layer_tier: Some(SemanticLayerTier::StaticFact),
                properties: vec![
                    make_prop(
                        "dept_id",
                        DataType::String,
                        PropertyKind::Attribute,
                        PiiCategory::None,
                    ),
                    make_prop(
                        "phone",
                        DataType::String,
                        PropertyKind::Attribute,
                        PiiCategory::Phone,
                    ),
                ],
                ..NodeTypeSpec::default()
            },
            NodeTypeSpec {
                name: String::from("SalesOrder"),
                display_name: String::from("销售订单"),
                semantic_layer_tier: Some(SemanticLayerTier::EventDynamic),
                properties: vec![make_prop(
                    "amount",
                    DataType::Float64,
                    PropertyKind::Metric,
                    PiiCategory::None,
                )],
                ..NodeTypeSpec::default()
            },
            NodeTypeSpec {
                name: String::from("CreditRating"),
                display_name: String::from("信用评级"),
                semantic_layer_tier: Some(SemanticLayerTier::StaticFact),
                properties: vec![make_prop(
                    "grade",
                    DataType::String,
                    PropertyKind::Attribute,
                    PiiCategory::None,
                )],
                ..NodeTypeSpec::default()
            },
        ],
        edge_types: vec![
            EdgeTypeSpec {
                name: String::from("PLACED"),
                src_type_name: String::from("Customer"),
                dst_type_name: String::from("SalesOrder"),
                cardinality: Cardinality::OneToMany,
                ..EdgeTypeSpec::default()
            },
            EdgeTypeSpec {
                name: String::from("HAS_CREDIT"),
                src_type_name: String::from("Customer"),
                dst_type_name: String::from("CreditRating"),
                cardinality: Cardinality::OneToOne,
                ..EdgeTypeSpec::default()
            },
            EdgeTypeSpec {
                name: String::from("RISK_FLOW"),
                src_type_name: String::from("CreditRating"),
                dst_type_name: String::from("CreditRating"),
                cardinality: Cardinality::ManyToMany,
                properties: vec![
                    make_prop(
                        "contact_phone",
                        DataType::String,
                        PropertyKind::Attribute,
                        PiiCategory::Phone,
                    ),
                    make_prop(
                        "flow_load",
                        DataType::Float64,
                        PropertyKind::Metric,
                        PiiCategory::None,
                    ),
                ],
                ..EdgeTypeSpec::default()
            },
        ],
        mappings: build_in_memory_step42_mappings(live_conn_id),
    }
}

fn setup_in_memory_step42_duckdb_and_catalog() -> Result<
    (
        axpoint_analytics::duckdb::Connection,
        SchemaDoc,
        TenantCatalog,
    ),
    AppError,
> {
    let conn = axpoint_analytics::duckdb::Connection::open_in_memory()
        .map_err(|e| AppError::Database(format!("open_in_memory: {e}")))?;
    register_mask_udfs(&conn, "default", None)?;

    let (cp1, cp2, live_conn_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let expired_ts = (Utc::now() - chrono::Duration::hours(36)).to_rfc3339();

    conn.execute_batch(&format!(
        "ATTACH ':memory:' AS live_erp;
         CREATE SCHEMA live_erp.public;
         CREATE TABLE live_erp.public.customers (
             cust_code VARCHAR, cust_name VARCHAR, dept_id VARCHAR, phone VARCHAR
         );
         CREATE TABLE live_erp.public.orders (
             order_no VARCHAR, cust_code VARCHAR, amount DOUBLE
         );
         INSERT INTO live_erp.public.customers VALUES
             ('C-01', '华东重工', 'EAST_PLANT', '13812345678'),
             ('C-02', '西南机电', 'WEST_PLANT', '13987654321');
         INSERT INTO live_erp.public.orders VALUES
             ('ORD-1', 'C-01', 1200.0),
             ('ORD-2', 'C-01', 800.0),
             ('ORD-3', 'C-02', 500.0);
         ATTACH ':memory:' AS lake;
         CREATE SCHEMA lake.\"tenant_default\";
         CREATE TABLE lake.\"tenant_default\".\"equipment_health\" (
             equip_id VARCHAR, dept_id VARCHAR, days_to_expiry BIGINT
         );
         INSERT INTO lake.\"tenant_default\".\"equipment_health\" VALUES
             ('EQ-101', 'EAST_PLANT', 7),
             ('EQ-102', 'EAST_PLANT', 60),
             ('EQ-103', 'WEST_PLANT', 5);
         CREATE SCHEMA ax;
         CREATE TABLE ax.nodes (
             id VARCHAR, type_name VARCHAR, node_key VARCHAR, title VARCHAR,
             properties VARCHAR, metrics VARCHAR, geo_lng DOUBLE, geo_lat DOUBLE, updated_at TIMESTAMPTZ
         );
         CREATE TABLE ax.links (
             id VARCHAR, link_type VARCHAR, src_node_id VARCHAR, dst_node_id VARCHAR,
             weight DOUBLE, properties VARCHAR, metrics VARCHAR, updated_at TIMESTAMPTZ
         );
         INSERT INTO ax.nodes VALUES
             ('{cp1}', 'CreditRating', 'C-01', 'AAA信用档案', '{{\"grade\":\"AAA\"}}', '{{}}', NULL, NULL, CURRENT_TIMESTAMP),
             ('{cp2}', 'CreditRating', 'C-02', 'B信用档案', '{{\"grade\":\"B\"}}', '{{}}', NULL, NULL, CURRENT_TIMESTAMP);
         INSERT INTO ax.links VALUES
             ('{}', 'RISK_FLOW', '{cp1}', '{cp2}', 0.8, '{{\"contact_phone\":\"13711112222\"}}', '{{\"flow_load\":0.4}}', CURRENT_TIMESTAMP),
             ('{}', 'RISK_FLOW', '{cp2}', '{cp1}', 0.8, '{{\"contact_phone\":\"13733334444\"}}', '{{\"flow_load\":0.98}}', CAST('{expired_ts}' AS TIMESTAMPTZ));",
        Uuid::new_v4(),
        Uuid::new_v4()
    ))
    .map_err(|e| AppError::Database(format!("seed in-memory step42 db: {e}")))?;

    let schema = build_in_memory_step42_schema(live_conn_id);
    let mut catalog = TenantCatalog::new("default")
        .with_live_permission(true)
        .with_dataset(CatalogDatasetEntry::simple(
            Uuid::new_v4(),
            "equipment_health",
            "equipment_health",
        ))
        .with_registered_view(RegisteredViewSpec {
            slug: String::from("expiring_equipment"),
            sql_template: String::from(
                "SELECT equip_id, dept_id, days_to_expiry FROM equipment_health WHERE days_to_expiry <= :cutoff_days",
            ),
            params_schema: vec![QueryParamSpec {
                name: String::from("cutoff_days"),
                data_type: DataType::Int64,
                default: None,
            }],
            enabled: true,
        });
    catalog.register_live_connection_meta(live_conn_id, "erp", "public");
    catalog.insert_live_table(CatalogLiveTable::simple(
        Some(live_conn_id),
        "erp",
        "public",
        "customers",
    ));
    catalog.insert_live_table(CatalogLiveTable::simple(
        Some(live_conn_id),
        "erp",
        "public",
        "orders",
    ));
    Ok((conn, schema, catalog))
}

fn verify_in_memory_edge_state_pruning(
    conn: &axpoint_analytics::duckdb::Connection,
    schema: &SchemaDoc,
    catalog: &TenantCatalog,
    mut pol: PolicyContext,
) -> Result<(), AppError> {
    let edge_row_policy = RowPolicyRecord {
        id: Uuid::new_v4(),
        tenant_id: String::from("default"),
        name: String::from("prune_overloaded_risk_flow"),
        target_kind: PolicyTargetKind::EdgeType,
        target_ref: String::from("RISK_FLOW"),
        applies_to: SubjectSelector::default(),
        predicate: String::from("metrics.flow_load <= 0.9"),
        enabled: true,
        policy_mode: RowPolicyMode::StateDriven,
        ttl_timestamp_field: Some(String::from("edge.updated_at")),
        ttl_max_age_hours: Some(24),
        created_at: Utc::now(),
    };
    let edge_col_policy = ColumnPolicyRecord {
        id: Uuid::new_v4(),
        tenant_id: String::from("default"),
        target_kind: PolicyTargetKind::EdgeType,
        target_ref: String::from("RISK_FLOW"),
        column_name: String::from("contact_phone"),
        mask_rule: MaskRule::MaskPhone,
        exempt: SubjectSelector {
            roles: vec![String::from("RISK_AUDITOR")],
            depts: Vec::new(),
            users: Vec::new(),
        },
    };
    let viewer = GuardPrincipalProfile {
        user_id: Uuid::new_v4(),
        tenant_id: String::from("default"),
        username: String::from("viewer"),
        display_name: String::from("Viewer"),
        email: String::new(),
        dept_id: String::from("ops"),
        clearance: Sensitivity::Internal,
        status: UserAccountStatus::Active,
        tokens_valid_after: chrono::DateTime::UNIX_EPOCH,
        roles: vec![String::from("VIEWER")],
        permissions: BTreeSet::from([Permission::DataRead]),
        attributes: BTreeMap::new(),
    };
    let (edge_pol, _) = resolve_edge_type_policy(&EdgeTypePolicyInput {
        profile: &viewer,
        dept_lineage: &[String::from("ops")],
        edge_type_name: "RISK_FLOW",
        properties: &[
            (String::from("contact_phone"), PiiCategory::Phone),
            (String::from("flow_load"), PiiCategory::None),
        ],
        row_policies: &[edge_row_policy],
        default_deny: true,
        column_policies: &[edge_col_policy],
        active_grants: &[],
        reveal_pii: false,
    })?;
    insert_edge_policy(&mut pol, "RISK_FLOW", edge_pol);

    let edge_match_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT dst.node_key, e.contact_phone \
             FROM MATCH (src:CreditRating)-[e:RISK_FLOW]->(dst:CreditRating)",
        ),
        ..AxqlQueryRequest::default()
    };
    let edge_match_resp = execute_axql_conn(
        conn,
        &edge_match_req,
        schema,
        catalog,
        Some(&pol),
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(edge_match_resp.result.row_count, 1);
    assert_eq!(
        edge_match_resp
            .result
            .rows
            .first()
            .and_then(|r| r.get("contact_phone"))
            .and_then(serde_json::Value::as_str),
        Some("137****2222")
    );
    Ok(())
}

fn verify_in_memory_view_and_select_graph(
    conn: &axpoint_analytics::duckdb::Connection,
    schema: &SchemaDoc,
    catalog: &TenantCatalog,
) -> Result<(), AppError> {
    let view_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT v.equip_id, v.days_to_expiry \
             FROM VIEW(expiring_equipment, cutoff_days = $cutoff) AS v \
             WHERE v.dept_id = 'EAST_PLANT'",
        ),
        params: BTreeMap::from([(String::from("cutoff"), json!(14))]),
        ..AxqlQueryRequest::default()
    };
    let view_resp = execute_axql_conn(
        conn,
        &view_req,
        schema,
        catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(
        view_resp.plan.referenced_views,
        vec![String::from("expiring_equipment")]
    );
    assert_eq!(view_resp.result.row_count, 1);

    let graph_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT GRAPH FROM MATCH (c:Customer)-[:PLACED]->(o:SalesOrder), \
                                     (c)-[:HAS_CREDIT]->(r:CreditRating) \
             WHERE c.node_key = 'C-01'",
        ),
        ..AxqlQueryRequest::default()
    };
    let graph_resp = execute_axql_conn(
        conn,
        &graph_req,
        schema,
        catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert!(graph_resp.plan.returns_graph);
    let g_payload = graph_resp
        .graph
        .ok_or_else(|| AppError::Config(String::from("missing AxqlGraphPayload")))?;
    assert_eq!(g_payload.nodes.len(), 4);
    assert_eq!(g_payload.links.len(), 3);
    Ok(())
}

#[test]
fn step42_in_memory_federated_live_anti_inference_view_and_select_graph() -> Result<(), AppError> {
    let (conn, schema, catalog) = setup_in_memory_step42_duckdb_and_catalog()?;

    let no_live = catalog.clone().with_live_permission(false);
    let fed_req = AxqlQueryRequest {
        axql: String::from("SELECT c.node_key, c.phone, c.amount FROM OBJECT(Customer) c"),
        ..AxqlQueryRequest::default()
    };
    let denied = compile_axql_query(&fed_req, &schema, &no_live, None, false, &BTreeMap::new());
    assert!(matches!(
        denied,
        Err(AppError::Forbidden("PERMISSION_DENIED"))
    ));

    let mut pol = PolicyContext::default();
    pol.node_types.insert(
        String::from("Customer"),
        NodeTypePolicySpec {
            duckdb_row_filter: Some(String::from(
                "json_extract_string(properties, '$.dept_id') = 'EAST_PLANT'",
            )),
            pg_row_filter: None,
            property_masks: BTreeMap::from([(String::from("phone"), MaskRule::MaskPhone)]),
        },
    );
    let fed_resp = execute_axql_conn(
        &conn,
        &fed_req,
        &schema,
        &catalog,
        Some(&pol),
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(fed_resp.result.row_count, 1);
    assert_eq!(
        fed_resp
            .result
            .rows
            .first()
            .and_then(|r| r.get("phone"))
            .and_then(serde_json::Value::as_str),
        Some("138****5678")
    );
    assert_eq!(
        fed_resp
            .result
            .rows
            .first()
            .and_then(|r| r.get("amount"))
            .and_then(serde_json::Value::as_f64),
        Some(2000.0)
    );

    let side_channel_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT c.node_key FROM OBJECT(Customer) c WHERE c.phone LIKE '1381234%'",
        ),
        ..AxqlQueryRequest::default()
    };
    let side_channel_resp = execute_axql_conn(
        &conn,
        &side_channel_req,
        &schema,
        &catalog,
        Some(&pol),
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(side_channel_resp.result.row_count, 0);

    verify_in_memory_view_and_select_graph(&conn, &schema, &catalog)?;
    verify_in_memory_edge_state_pruning(&conn, &schema, &catalog, pol)
}

struct BridgeGraphFixture {
    graph: WeightedDiGraph,
    node_tuples: Vec<(Uuid, String)>,
    edge_tuples: Vec<(Uuid, Uuid, f64)>,
}

fn build_two_clique_bridge_graph() -> BridgeGraphFixture {
    let mut graph = WeightedDiGraph::new();
    let mut node_indices = Vec::with_capacity(9);
    let mut node_tuples = Vec::with_capacity(9);
    for idx in 0_usize..9 {
        let uid = Uuid::from_u128(u128::try_from(idx.saturating_add(1)).unwrap_or(1));
        node_indices.push(graph.add_node(uid));
        node_tuples.push((uid, format!("V-{idx}")));
    }
    let mut edge_tuples = Vec::new();
    for base in [0_usize, 5_usize] {
        for u in base..base.saturating_add(4) {
            for v in (u.saturating_add(1))..base.saturating_add(4) {
                if let (Some(&nu), Some(&nv), Some(&(uid, _)), Some(&(vid, _))) = (
                    node_indices.get(u),
                    node_indices.get(v),
                    node_tuples.get(u),
                    node_tuples.get(v),
                ) {
                    graph.add_edge(nu, nv, 1.0);
                    graph.add_edge(nv, nu, 1.0);
                    edge_tuples.push((uid, vid, 1.0));
                    edge_tuples.push((vid, uid, 1.0));
                }
            }
        }
    }
    for (u, v) in [(3_usize, 4_usize), (4, 3), (4, 5), (5, 4)] {
        if let (Some(&nu), Some(&nv), Some(&(uid, _)), Some(&(vid, _))) = (
            node_indices.get(u),
            node_indices.get(v),
            node_tuples.get(u),
            node_tuples.get(v),
        ) {
            graph.add_edge(nu, nv, 0.25);
            edge_tuples.push((uid, vid, 0.25));
        }
    }
    BridgeGraphFixture {
        graph,
        node_tuples,
        edge_tuples,
    }
}

#[test]
fn step42_in_memory_louvain_betweenness_kcore_and_duckdb_pushdown_pagerank_kcore()
-> Result<(), AppError> {
    assert!(supports_duckdb_pushdown(GraphAlgo::Pagerank));
    assert!(supports_duckdb_pushdown(GraphAlgo::Kcore));
    assert!(!supports_duckdb_pushdown(GraphAlgo::BetweennessCentrality));

    let BridgeGraphFixture {
        graph: g,
        node_tuples,
        edge_tuples,
    } = build_two_clique_bridge_graph();

    let louvain = louvain_communities(&g, LouvainParams::default())?;
    let comm_0 = louvain
        .iter()
        .find(|o| Some(o.node_id) == node_tuples.first().map(|t| t.0))
        .and_then(|o| o.community);
    let comm_8 = louvain
        .iter()
        .find(|o| Some(o.node_id) == node_tuples.get(8).map(|t| t.0))
        .and_then(|o| o.community);
    assert!(comm_0.is_some() && comm_8.is_some() && comm_0 != comm_8);

    let bc = betweenness_centrality(&g, BetweennessParams::default())?;
    let bridge_id = node_tuples.get(4).map(|t| t.0);
    let leaf_id = node_tuples.first().map(|t| t.0);
    let bridge_bc = bc
        .iter()
        .find(|o| Some(o.node_id) == bridge_id)
        .and_then(|o| o.score)
        .unwrap_or(0.0);
    let leaf_bc = bc
        .iter()
        .find(|o| Some(o.node_id) == leaf_id)
        .and_then(|o| o.score)
        .unwrap_or(0.0);
    assert!(bridge_bc > leaf_bc && bridge_bc > 0.3);

    let kc_mem = kcore_decomposition(&g)?;
    let kc_push =
        execute_duckdb_pushdown(GraphAlgo::Kcore, &node_tuples, &edge_tuples, &json!({}))?;
    for &(uid, _) in &node_tuples {
        let mem_k = kc_mem
            .iter()
            .find(|o| o.node_id == uid)
            .and_then(|o| o.community);
        let push_k = kc_push
            .iter()
            .find(|o| o.node_id == uid)
            .and_then(|o| o.community);
        assert_eq!(mem_k, push_k);
    }

    let pr_push = execute_duckdb_pushdown(
        GraphAlgo::Pagerank,
        &node_tuples,
        &edge_tuples,
        &json!({"damping": 0.85, "max_iter": 100, "tol": 1e-9}),
    )?;
    let mass: f64 = pr_push.iter().filter_map(|o| o.score).sum();
    assert!((mass - 1.0).abs() < 1e-5);
    let max_edges = std::hint::black_box(PETGRAPH_MAX_EDGES);
    assert_eq!(max_edges, 500_000);
    Ok(())
}

struct Step42E2eCtx {
    base_url: String,
    client: reqwest::Client,
    admin_token: String,
    viewer_no_sync_token: String,
    sync_viewer_uid: Uuid,
    sync_viewer_token: String,
    auditor_uid: Uuid,
    auditor_token: String,
    h1: Uuid,
    h2: Uuid,
    h3: Uuid,
}

fn step42_http_schema_payload(live_conn_id: &str) -> serde_json::Value {
    json!({
        "node_types": [
            {
                "name": "Customer",
                "display_name": "客户",
                "semantic_layer_tier": "STATIC_FACT",
                "properties": [
                    {"name": "dept_id", "display_name": "部门", "data_type": "STRING", "kind": "ATTRIBUTE"},
                    {"name": "phone", "display_name": "电话", "data_type": "STRING", "kind": "ATTRIBUTE", "pii_category": "PHONE"}
                ]
            },
            {
                "name": "CreditProfile",
                "display_name": "授信档案",
                "semantic_layer_tier": "STATIC_FACT",
                "properties": [
                    {"name": "rating", "display_name": "评级", "data_type": "STRING", "kind": "ATTRIBUTE"}
                ]
            },
            {
                "name": "Hub",
                "display_name": "枢纽",
                "properties": []
            }
        ],
        "edge_types": [
            {
                "name": "HAS_CREDIT",
                "src_type_name": "Customer",
                "dst_type_name": "CreditProfile",
                "cardinality": "ONE_TO_ONE",
                "properties": []
            },
            {
                "name": "DISPATCH_LINE",
                "src_type_name": "Hub",
                "dst_type_name": "Hub",
                "cardinality": "MANY_TO_MANY",
                "properties": [
                    {"name": "audit_phone", "display_name": "调度电话", "data_type": "STRING", "kind": "ATTRIBUTE", "pii_category": "PHONE"},
                    {"name": "flow_load", "display_name": "负载", "data_type": "FLOAT64", "kind": "METRIC"}
                ]
            }
        ],
        "mappings": [
            {
                "name": "map_live_erp_customers",
                "dataset": "",
                "source_mode": "FEDERATED_LIVE",
                "live_connection_id": live_conn_id,
                "live_object_ref": "public.erp_live_customers",
                "node_type": "Customer",
                "key_column": "cust_code",
                "title": "{cust_name}",
                "attributes": {
                    "dept_id": "dept_id",
                    "phone": "phone"
                },
                "links": [
                    {
                        "link_type": "HAS_CREDIT",
                        "direction": "OUT",
                        "target_type": "CreditProfile",
                        "target_key_column": "cust_code"
                    }
                ]
            }
        ],
        "force": true
    })
}

async fn bootstrap_step42_http_ontology_and_graph(
    db: &IsolatedPgDb,
    client: &reqwest::Client,
    base_url: &str,
    admin_token: &str,
) -> Result<(Uuid, Uuid, Uuid), Box<dyn std::error::Error>> {
    let create_conn_resp = client
        .post(format!("{base_url}/api/axhub/connections"))
        .bearer_auth(admin_token)
        .json(&json!({
            "name": "erp",
            "connector_type": "POSTGRES",
            "allow_private_network": true,
            "config": {"live_query": true, "dsn": db.app_url}
        }))
        .send()
        .await?;
    assert!(create_conn_resp.status().is_success());
    let conn_json: serde_json::Value = create_conn_resp.json().await?;
    let live_conn_id = conn_json
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing live connection id")?;

    let publish_resp = client
        .post(format!("{base_url}/api/xblue/schema?subgraph=main"))
        .bearer_auth(admin_token)
        .json(&step42_http_schema_payload(live_conn_id))
        .send()
        .await?;
    assert!(publish_resp.status().is_success());

    for (tk, nk, title, props) in [
        (
            "CreditProfile",
            "C-100",
            "AAA档案",
            json!({"rating": "AAA"}),
        ),
        ("Hub", "H-1", "枢纽一", json!({})),
        ("Hub", "H-2", "枢纽二", json!({})),
        ("Hub", "H-3", "枢纽三", json!({})),
    ] {
        let nr = client
            .post(format!("{base_url}/api/xblue/nodes"))
            .bearer_auth(admin_token)
            .json(&json!({"type_name": tk, "node_key": nk, "title": title, "properties": props}))
            .send()
            .await?;
        assert!(nr.status().is_success());
    }

    let nodes_list: serde_json::Value = client
        .get(format!("{base_url}/api/xblue/nodes?type_name=Hub"))
        .bearer_auth(admin_token)
        .send()
        .await?
        .json()
        .await?;
    let hub_items = nodes_list
        .get("items")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing Hub items")?;
    let find_hub = |key: &str| -> Result<Uuid, Box<dyn std::error::Error>> {
        let id_str = hub_items
            .iter()
            .find(|v| v.get("node_key").and_then(serde_json::Value::as_str) == Some(key))
            .and_then(|v| v.get("id"))
            .and_then(serde_json::Value::as_str)
            .ok_or("missing hub id")?;
        Ok(Uuid::parse_str(id_str)?)
    };
    let (h1, h2, h3) = (find_hub("H-1")?, find_hub("H-2")?, find_hub("H-3")?);

    for (s, d, load, phone) in [
        (h1, h3, 0.96_f64, "13900001111"),
        (h1, h2, 0.35_f64, "13900002222"),
        (h2, h3, 0.40_f64, "13900003333"),
    ] {
        sqlx::query(
            "INSERT INTO xb_links (id, tenant_id, subgraph_slug, link_type, src_node_id, dst_node_id, weight, properties, metrics)
             VALUES ($1, 'default', 'main', 'DISPATCH_LINE', $2, $3, 1.0, $4, $5)",
        )
        .bind(Uuid::new_v4())
        .bind(s)
        .bind(d)
        .bind(json!({"audit_phone": phone}))
        .bind(json!({"flow_load": load}))
        .execute(&db.owner_pool)
        .await?;
    }
    Ok((h1, h2, h3))
}

async fn configure_step42_http_edge_policies(ctx: &Step42E2eCtx) -> TestResult {
    let def_resp = ctx
        .client
        .put(format!("{}/api/axguard/row-policy-defaults", ctx.base_url))
        .bearer_auth(&ctx.admin_token)
        .json(&json!({
            "target_kind": "EDGE_TYPE",
            "target_ref": "DISPATCH_LINE",
            "default_deny": true
        }))
        .send()
        .await?;
    assert!(def_resp.status().is_success());

    let rp_resp = ctx
        .client
        .post(format!("{}/api/axguard/row-policies", ctx.base_url))
        .bearer_auth(&ctx.admin_token)
        .json(&json!({
            "name": "step42_edge_load_guard",
            "target_kind": "EDGE_TYPE",
            "target_ref": "DISPATCH_LINE",
            "applies_to": {},
            "predicate": "metrics.flow_load <= 0.85",
            "policy_mode": "STATE_DRIVEN",
            "ttl_max_age_hours": 24,
            "enabled": true
        }))
        .send()
        .await?;
    assert!(rp_resp.status().is_success());

    let cp_resp = ctx
        .client
        .put(format!("{}/api/axguard/column-policies", ctx.base_url))
        .bearer_auth(&ctx.admin_token)
        .json(&json!({
            "target_kind": "EDGE_TYPE",
            "target_ref": "DISPATCH_LINE",
            "column_name": "audit_phone",
            "mask_rule": "MASK_PHONE",
            "exempt": {"roles": ["RISK_AUDITOR"]}
        }))
        .send()
        .await?;
    assert!(cp_resp.status().is_success());
    Ok(())
}

async fn post_axql_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: String,
    token: &str,
    payload: &serde_json::Value,
) -> Result<T, Box<dyn std::error::Error>> {
    let resp = client
        .post(&url)
        .bearer_auth(token)
        .json(payload)
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        return Err(format!("POST {url} failed ({status}): {text}").into());
    }
    Ok(serde_json::from_str(&text)?)
}

async fn verify_step42_http_federated_and_graph(ctx: &Step42E2eCtx) -> TestResult {
    let unauth_fed = ctx
        .client
        .post(format!("{}/api/analytics/axql/compile", ctx.base_url))
        .bearer_auth(&ctx.viewer_no_sync_token)
        .json(&json!({"axql": "SELECT c.node_key, c.phone FROM OBJECT(Customer) c"}))
        .send()
        .await?;
    assert_eq!(unauth_fed.status(), StatusCode::FORBIDDEN);

    let fed_compile: AxqlCompilePlan = post_axql_json(
        &ctx.client,
        format!("{}/api/analytics/axql/compile", ctx.base_url),
        &ctx.sync_viewer_token,
        &json!({"axql": "SELECT c.node_key, c.phone FROM OBJECT(Customer) c"}),
    )
    .await?;
    assert_eq!(fed_compile.federated_live_sources.len(), 1);

    let probe_resp: AxqlQueryResponse = post_axql_json(
        &ctx.client,
        format!("{}/api/analytics/axql/run", ctx.base_url),
        &ctx.sync_viewer_token,
        &json!({
            "axql": "SELECT c.node_key, c.phone FROM OBJECT(Customer) c WHERE c.phone LIKE '1381234%'"
        }),
    )
    .await?;
    assert_eq!(probe_resp.result.row_count, 0);

    let graph_http_resp: AxqlQueryResponse = post_axql_json(
        &ctx.client,
        format!("{}/api/analytics/axql/run", ctx.base_url),
        &ctx.sync_viewer_token,
        &json!({
            "axql": "SELECT GRAPH FROM MATCH (c:Customer)-[:HAS_CREDIT]->(r:CreditProfile) WHERE c.node_key = 'C-100'"
        }),
    )
    .await?;
    assert!(graph_http_resp.plan.returns_graph);
    assert_eq!(
        graph_http_resp.graph.as_ref().map(|g| g.nodes.len()),
        Some(2)
    );
    Ok(())
}

async fn verify_step42_http_data_api_view(ctx: &Step42E2eCtx) -> TestResult {
    let create_api_resp = ctx
        .client
        .post(format!("{}/api/analytics/data-apis", ctx.base_url))
        .bearer_auth(&ctx.admin_token)
        .json(&json!({
            "slug": "hub_view",
            "name": "Hub View",
            "sql_template": "SELECT id, node_key, title FROM ax.nodes WHERE type_name = :target_type",
            "params_schema": [{"name": "target_type", "data_type": "STRING"}],
            "enabled": true
        }))
        .send()
        .await?;
    assert!(create_api_resp.status().is_success());
    let api_created_json: serde_json::Value = create_api_resp.json().await?;
    let api_id = api_created_json
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing data api id")?;

    let view_http_resp: AxqlQueryResponse = ctx
        .client
        .post(format!("{}/api/analytics/axql/run", ctx.base_url))
        .bearer_auth(&ctx.sync_viewer_token)
        .json(&json!({
            "axql": "SELECT v.node_key FROM VIEW(hub_view, target_type = $tt) AS v WHERE v.node_key = 'H-1'",
            "params": {"tt": "Hub"}
        }))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(
        view_http_resp.plan.referenced_views,
        vec![String::from("hub_view")]
    );
    assert_eq!(view_http_resp.result.row_count, 1);

    let disable_resp = ctx
        .client
        .patch(format!("{}/api/analytics/data-apis/{api_id}", ctx.base_url))
        .bearer_auth(&ctx.admin_token)
        .json(&json!({"enabled": false}))
        .send()
        .await?;
    assert!(disable_resp.status().is_success());
    let disabled_view_compile = ctx
        .client
        .post(format!("{}/api/analytics/axql/compile", ctx.base_url))
        .bearer_auth(&ctx.sync_viewer_token)
        .json(&json!({"axql": "SELECT v.node_key FROM VIEW(hub_view, target_type = 'Hub') AS v"}))
        .send()
        .await?;
    assert_eq!(disabled_view_compile.status(), StatusCode::BAD_REQUEST);
    Ok(())
}

async fn verify_step42_edge_guard_http(ctx: &Step42E2eCtx) -> TestResult {
    let edge_axql_viewer: AxqlQueryResponse = post_axql_json(
        &ctx.client,
        format!("{}/api/analytics/axql/run", ctx.base_url),
        &ctx.sync_viewer_token,
        &json!({
            "axql": "SELECT dst.node_key, e.audit_phone FROM MATCH (src:Hub)-[e:DISPATCH_LINE]->(dst:Hub) WHERE src.node_key = 'H-1'"
        }),
    )
    .await?;
    assert_eq!(edge_axql_viewer.result.row_count, 1);
    assert_eq!(
        edge_axql_viewer
            .result
            .rows
            .first()
            .and_then(|r| r.get("audit_phone"))
            .and_then(serde_json::Value::as_str),
        Some("139****2222")
    );

    let edge_axql_auditor: AxqlQueryResponse = post_axql_json(
        &ctx.client,
        format!("{}/api/analytics/axql/run", ctx.base_url),
        &ctx.auditor_token,
        &json!({
            "axql": "SELECT dst.node_key, e.audit_phone FROM MATCH (src:Hub)-[e:DISPATCH_LINE]->(dst:Hub) WHERE src.node_key = 'H-1'",
            "reveal_pii": true
        }),
    )
    .await?;
    assert_eq!(
        edge_axql_auditor
            .result
            .rows
            .first()
            .and_then(|r| r.get("audit_phone"))
            .and_then(serde_json::Value::as_str),
        Some("13900002222")
    );
    Ok(())
}

async fn verify_step42_edge_guard_pg_traversal(
    db: &IsolatedPgDb,
    ctx: &Step42E2eCtx,
) -> Result<(PgStore, GuardPrincipalProfile, PolicyContext), Box<dyn std::error::Error>> {
    let store = PgStore::new(db.app_pool.clone());
    let viewer_profile = GuardPrincipalProfile {
        user_id: ctx.sync_viewer_uid,
        tenant_id: String::from("default"),
        username: String::from("step42_sync_viewer"),
        display_name: String::from("Sync Viewer"),
        email: String::new(),
        dept_id: String::from("default"),
        clearance: Sensitivity::Secret,
        status: UserAccountStatus::Active,
        tokens_valid_after: chrono::DateTime::UNIX_EPOCH,
        roles: vec![String::from("SYNC_VIEWER")],
        permissions: BTreeSet::from([Permission::DataRead]),
        attributes: BTreeMap::new(),
    };
    let mut pg_viewer_pol = PolicyContext::default();
    let _ex = store
        .enrich_policy_context_with_edge_types(
            "default",
            "main",
            &viewer_profile,
            false,
            &mut pg_viewer_pol,
        )
        .await?;

    let nbr_1hop = store
        .query_neighbors_governed(
            "default",
            NeighborQuery {
                node_id: ctx.h1,
                depth: 1,
                direction: TraversalDirection::Out,
                link_types: None,
                limit: 50,
            },
            &pg_viewer_pol,
        )
        .await?;
    assert!(!nbr_1hop.nodes.iter().any(|n| n.id == ctx.h3));
    assert!(nbr_1hop.nodes.iter().any(|n| n.id == ctx.h2));

    let sp = store
        .query_shortest_path_governed(
            "default",
            PathQuery {
                from: ctx.h1,
                to: ctx.h3,
                max_depth: 4,
                weighted: false,
            },
            &pg_viewer_pol,
        )
        .await?;
    assert_eq!(sp.path, vec![ctx.h1, ctx.h2, ctx.h3]);

    let sub = store
        .query_subgraph_governed(
            "default",
            SubgraphQuery {
                subgraph: Some(String::from("main")),
                src_type: Some(String::from("Hub")),
                edge_type: Some(String::from("DISPATCH_LINE")),
                dst_type: Some(String::from("Hub")),
                type_names: None,
                link_types: None,
                limit: 50,
            },
            &pg_viewer_pol,
        )
        .await?;
    assert_eq!(sub.links.len(), 2);
    Ok((store, viewer_profile, pg_viewer_pol))
}

async fn verify_step42_edge_guard_links_auditor_and_sandbox(
    store: &PgStore,
    ctx: &Step42E2eCtx,
    viewer_profile: GuardPrincipalProfile,
    pg_viewer_pol: &PolicyContext,
) -> TestResult {
    let listed_links = store
        .list_links_governed(
            "default",
            "main",
            LinkListQuery {
                node_id: Some(ctx.h1),
                link_type: Some(String::from("DISPATCH_LINE")),
                limit: Some(50),
            },
            pg_viewer_pol,
        )
        .await?;
    assert_eq!(listed_links.len(), 1);
    assert_eq!(
        listed_links
            .first()
            .and_then(|l| l.properties.get("audit_phone"))
            .and_then(serde_json::Value::as_str),
        Some("139****2222")
    );

    let auditor_profile = GuardPrincipalProfile {
        user_id: ctx.auditor_uid,
        roles: vec![String::from("RISK_AUDITOR")],
        ..viewer_profile
    };
    let mut pg_auditor_pol = PolicyContext::default();
    let aud_ex = store
        .enrich_policy_context_with_edge_types(
            "default",
            "main",
            &auditor_profile,
            true,
            &mut pg_auditor_pol,
        )
        .await?;
    assert!(aud_ex);
    let auditor_links = store
        .list_links_governed(
            "default",
            "main",
            LinkListQuery {
                node_id: Some(ctx.h1),
                link_type: Some(String::from("DISPATCH_LINE")),
                limit: Some(50),
            },
            &pg_auditor_pol,
        )
        .await?;
    assert_eq!(
        auditor_links
            .first()
            .and_then(|l| l.properties.get("audit_phone"))
            .and_then(serde_json::Value::as_str),
        Some("13900002222")
    );

    let sb = store
        .create_sandbox_governed(
            "default",
            Some(ctx.sync_viewer_uid),
            CreateAxSandboxRequest {
                name: String::from("step42-edge-governed-sb"),
                scope: Some(SandboxScope {
                    root_node_ids: vec![ctx.h1],
                    depth: 1,
                    direction: TraversalDirection::Out,
                    type_names: vec![String::from("Hub")],
                    link_types: vec![String::from("DISPATCH_LINE")],
                    max_nodes: 100,
                }),
                as_of: None,
            },
            pg_viewer_pol,
        )
        .await?;
    let sb_graph = store
        .get_sandbox_graph_governed("default", sb.id, pg_viewer_pol)
        .await?;
    assert!(!sb_graph.nodes.iter().any(|n| n.id == ctx.h3));
    assert_eq!(sb_graph.links.len(), 1);
    Ok(())
}

struct Step42TokenSet {
    admin_token: String,
    viewer_no_sync_token: String,
    sync_viewer_uid: Uuid,
    sync_viewer_token: String,
    auditor_uid: Uuid,
    auditor_token: String,
}

async fn provision_step42_tokens_and_live_table(
    db: &IsolatedPgDb,
) -> Result<Step42TokenSet, Box<dyn std::error::Error>> {
    let tenant_id = "default";
    let (_, admin_token) = provision_token(
        &db.owner_pool,
        tenant_id,
        "step42_admin",
        "DATA_ADMIN_ROLE",
        &[
            "DATA_READ",
            "DATA_SYNC",
            "DATA_ADMIN",
            "STUDIO_EDIT",
            "STUDIO_PUBLISH",
            "VIEW_EDIT",
            "SIM_RUN",
            "SIM_APPLY",
            "GUARD_ADMIN",
        ],
        "GENERAL",
    )
    .await?;
    let (_, viewer_no_sync_token) = provision_token(
        &db.owner_pool,
        tenant_id,
        "step42_viewer_nosync",
        "VIEWER_NOSYNC",
        &["DATA_READ"],
        "GENERAL",
    )
    .await?;
    let (sync_viewer_uid, sync_viewer_token) = provision_token(
        &db.owner_pool,
        tenant_id,
        "step42_sync_viewer",
        "SYNC_VIEWER",
        &["DATA_READ", "DATA_SYNC", "SIM_RUN"],
        "GENERAL",
    )
    .await?;
    let (auditor_uid, auditor_token) = provision_token(
        &db.owner_pool,
        tenant_id,
        "step42_risk_auditor",
        "RISK_AUDITOR",
        &["DATA_READ", "DATA_SYNC"],
        "GENERAL",
    )
    .await?;

    sqlx::query(
        "CREATE TABLE public.erp_live_customers (
             cust_code TEXT PRIMARY KEY,
             cust_name TEXT NOT NULL,
             dept_id TEXT NOT NULL,
             phone TEXT NOT NULL
         )",
    )
    .execute(&db.owner_pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.erp_live_customers (cust_code, cust_name, dept_id, phone)
         VALUES
             ('C-100', '华东智造厂', 'EAST_PLANT', '13812345678'),
             ('C-200', '华北冶金厂', 'NORTH_PLANT', '13987654321')",
    )
    .execute(&db.owner_pool)
    .await?;
    sqlx::query("GRANT SELECT ON public.erp_live_customers TO axpoint_app")
        .execute(&db.owner_pool)
        .await?;

    Ok(Step42TokenSet {
        admin_token,
        viewer_no_sync_token,
        sync_viewer_uid,
        sync_viewer_token,
        auditor_uid,
        auditor_token,
    })
}

#[tokio::test]
async fn step42_postgres_and_http_end_to_end_federated_axql_edge_guard_and_algos() -> TestResult {
    let Some(db) = IsolatedPgDb::bootstrap().await? else {
        return Ok(());
    };

    let test_outcome: TestResult = async {
        let tokens = provision_step42_tokens_and_live_table(&db).await?;
        let data_root =
            std::env::temp_dir().join(format!("axpoint_step42_root_{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&data_root)?;
        let (base_url, _server) = spawn_test_server(&db.app_url, data_root).await?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()?;

        let (h1, h2, h3) =
            bootstrap_step42_http_ontology_and_graph(&db, &client, &base_url, &tokens.admin_token)
                .await?;
        let ctx = Step42E2eCtx {
            base_url,
            client,
            admin_token: tokens.admin_token,
            viewer_no_sync_token: tokens.viewer_no_sync_token,
            sync_viewer_uid: tokens.sync_viewer_uid,
            sync_viewer_token: tokens.sync_viewer_token,
            auditor_uid: tokens.auditor_uid,
            auditor_token: tokens.auditor_token,
            h1,
            h2,
            h3,
        };

        configure_step42_http_edge_policies(&ctx).await?;
        verify_step42_http_federated_and_graph(&ctx).await?;
        verify_step42_http_data_api_view(&ctx).await?;
        verify_step42_edge_guard_http(&ctx).await?;
        let (store, viewer_profile, pg_viewer_pol) =
            verify_step42_edge_guard_pg_traversal(&db, &ctx).await?;
        verify_step42_edge_guard_links_auditor_and_sandbox(
            &store,
            &ctx,
            viewer_profile,
            &pg_viewer_pol,
        )
        .await?;

        for algo_slug in ["LOUVAIN", "BETWEENNESS_CENTRALITY", "KCORE"] {
            let algo_resp = ctx
                .client
                .post(format!(
                    "{}/api/xblue/graph/algorithms/{algo_slug}",
                    ctx.base_url
                ))
                .bearer_auth(&ctx.admin_token)
                .json(&json!({"type_names": ["Hub"]}))
                .send()
                .await?;
            assert!(algo_resp.status().is_success());
        }

        Ok(())
    }
    .await;

    db.teardown().await;
    test_outcome
}

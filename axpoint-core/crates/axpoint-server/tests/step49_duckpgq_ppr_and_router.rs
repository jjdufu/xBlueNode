//! Step 49 integration and verification tests covering:
//! 1. `DuckPGQ` CSR vs `DuckdbCte` security equivalence (`AxGuard` `EDGE_TYPE` pruning & PII masking)
//! 2. Malloy symmetric aggregates anti-fanout on `MANY_TO_MANY` bridge joins
//! 3. `LogicalFormPlan` structured schema multi-step query planning
//! 4. Pure Safe Rust `HippoRAG 2` Personalized `PageRank` (`ppr.rs`) and 6-way bitemporal recall
//! 5. Four-backend graph algorithm router (`PETGRAPH_MEMORY`, `DUCKDB_PUSHDOWN`, `DUCKPGQ_CSR`,
//!    `SIDECAR_SCIENCE`) with `AxGuard` pre-pruning, zero-PII `SidecarPort` dispatch, and persistence
//! 6. `AnalyticsRepository::{save_forecast_run, list_forecast_runs}` embargo enforcement.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use axpoint_analytics::duckdb::Connection;
use axpoint_analytics::{
    AxqlCompileEnv, CompileAxqlOptions, MAX_LOGICAL_FORM_STEPS, TenantCatalog,
    compile_axql_query_with_options, compile_logical_form_plan_by_rules,
    execute_compiled_axql_conn, logical_form_plan_json_schema, probe_duckpgq_available,
    register_mask_udfs, validate_logical_form_plan,
};
use axpoint_db::analytics_repo::BitemporalRecallQuery;
use axpoint_db::graph_query::select_graph_algo_backend;
use axpoint_db::{DocumentIngestPayload, ParaIngestInput, PgStore};
use axpoint_domain::algo::{
    AlgoEdge, PersonalizedPageRankParams, build_weighted_digraph, hipporag_bipartite_ppr,
    personalized_pagerank,
};
use axpoint_domain::analytics::{
    AxqlQueryRequest, ForecastRunRecord, ForecastRunRequest, ForecastRunResponse,
    LogicalFormStepKind, MaterializeRequest,
};
use axpoint_domain::axhub::{
    CommitStagingRequest, ConnectionTestResult, ConnectorSpecDto, DiscoveredObject,
    LakeMaintenanceRequest, LakeMaintenanceResult, LakePreviewRequest, LakeSnapshotInfo,
    PreviewResponse, SidecarConnectorRequest, SidecarPreviewRequest, SidecarSyncRequest,
    SidecarSyncResult, UnifiedParseResponse,
};
use axpoint_domain::enums::{
    AxqlExecutionBackend, Cardinality, DataType, ExportFormat, ForecastModelKind,
    ForecastReconciliation, GraphAlgo, GraphAlgoBackend, PiiCategory,
};
use axpoint_domain::export::{RenderChartRequest, SidecarExportRequest, SidecarExportResponse};
use axpoint_domain::graph::{
    AlgoResultsQuery, AlgoRunRequest, SidecarGraphNodeScore, SidecarGraphScienceRequest,
    SidecarGraphScienceResponse,
};
use axpoint_domain::guard::{
    NodeTypePolicySpec, PiiAnalyzeRequest, PiiAnalyzeResponse, PiiAnonymizeRequest,
    PiiAnonymizeResponse, PolicyContext,
};
use axpoint_domain::ports::{AnalyticsRepository as _, GraphQueryPort as _, SidecarPort};
use axpoint_domain::studio::{EdgeTypeSpec, NodeTypeSpec, PropertyKind, PropertySpec, SchemaDoc};
use axpoint_domain::{AppError, ExtractedTriple, RecallChannel};
use axpoint_security::row_policy::insert_edge_policy;
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DEFAULT_ADMIN_DB_URL: &str = "postgres://axpoint:axpoint_secret@127.0.0.1:5432/postgres";

struct IsolatedPgDb {
    admin_url: String,
    db_name: String,
    app_pool: PgPool,
    owner_pool: PgPool,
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
        let db_name = format!("axpoint_step49_{short_id}");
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
            app_pool,
            owner_pool,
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
            let _res = sqlx::query(sqlx::AssertSqlSafe(drop_sql))
                .execute(&admin_pool)
                .await;
            admin_pool.close().await;
        }
    }
}

fn resolve_admin_postgres_url() -> String {
    if let Ok(raw) = std::env::var("AXPOINT_TEST_ADMIN_DATABASE_URL") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return String::from(trimmed);
        }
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

#[derive(Clone, Default)]
struct CapturingMockSidecar {
    captured_science: Arc<Mutex<Vec<SidecarGraphScienceRequest>>>,
}

impl SidecarPort for CapturingMockSidecar {
    fn parse_unified(
        &self,
        _tenant_id: &str,
        _timezone: &str,
        _filename: &str,
        _bytes: Vec<u8>,
        _options: &BTreeMap<String, String>,
    ) -> impl Future<Output = Result<UnifiedParseResponse, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn parse_unified_by_path(
        &self,
        _tenant_id: &str,
        _timezone: &str,
        _relative_path: &str,
        _filename: &str,
        _options: &BTreeMap<String, String>,
    ) -> impl Future<Output = Result<UnifiedParseResponse, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn list_connector_types(
        &self,
        _tenant_id: &str,
    ) -> impl Future<Output = Result<Vec<ConnectorSpecDto>, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn test_connector(
        &self,
        _tenant_id: &str,
        _req: &SidecarConnectorRequest,
    ) -> impl Future<Output = Result<ConnectionTestResult, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn discover_connector(
        &self,
        _tenant_id: &str,
        _req: &SidecarConnectorRequest,
    ) -> impl Future<Output = Result<Vec<DiscoveredObject>, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn preview_connector(
        &self,
        _tenant_id: &str,
        _req: &SidecarPreviewRequest,
    ) -> impl Future<Output = Result<PreviewResponse, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn sync_dataset(
        &self,
        _tenant_id: &str,
        _timezone: &str,
        _req: &SidecarSyncRequest,
        _timeout_secs: u64,
    ) -> impl Future<Output = Result<SidecarSyncResult, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn commit_staging(
        &self,
        _tenant_id: &str,
        _timezone: &str,
        _req: &CommitStagingRequest,
    ) -> impl Future<Output = Result<Vec<SidecarSyncResult>, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn preview_lake(
        &self,
        _tenant_id: &str,
        _req: &LakePreviewRequest,
    ) -> impl Future<Output = Result<PreviewResponse, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn list_snapshots(
        &self,
        _tenant_id: &str,
        _lake_table: &str,
    ) -> impl Future<Output = Result<Vec<LakeSnapshotInfo>, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn run_maintenance(
        &self,
        _tenant_id: &str,
        _req: &LakeMaintenanceRequest,
    ) -> impl Future<Output = Result<LakeMaintenanceResult, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn drop_lake_table(
        &self,
        _tenant_id: &str,
        _lake_table: &str,
    ) -> impl Future<Output = Result<(), AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn materialize_derived_view(
        &self,
        _tenant_id: &str,
        _timezone: &str,
        _req: &MaterializeRequest,
    ) -> impl Future<Output = Result<SidecarSyncResult, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn render_chart(
        &self,
        _tenant_id: &str,
        _req: &RenderChartRequest,
    ) -> impl Future<Output = Result<Vec<u8>, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn export_document(
        &self,
        _tenant_id: &str,
        _timezone: &str,
        _format: ExportFormat,
        _req: &SidecarExportRequest,
    ) -> impl Future<Output = Result<SidecarExportResponse, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn analyze_pii(
        &self,
        _tenant_id: &str,
        _req: &PiiAnalyzeRequest,
    ) -> impl Future<Output = Result<PiiAnalyzeResponse, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn anonymize_pii(
        &self,
        _tenant_id: &str,
        _req: &PiiAnonymizeRequest,
    ) -> impl Future<Output = Result<PiiAnonymizeResponse, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("MOCK")))
    }

    fn run_science_graph_algo(
        &self,
        _tenant_id: &str,
        req: &SidecarGraphScienceRequest,
    ) -> impl Future<Output = Result<SidecarGraphScienceResponse, AppError>> + Send {
        if let Ok(mut guard) = self.captured_science.lock() {
            guard.push(req.clone());
        }
        let mut results = Vec::with_capacity(req.nodes.len());
        for (idx, &node_id) in req.nodes.iter().enumerate() {
            let comm = i64::try_from(idx % 2).unwrap_or(0);
            results.push(SidecarGraphNodeScore {
                node_id,
                score: Some(1.0 / f64::from(u32::try_from(idx.saturating_add(1)).unwrap_or(1))),
                community: Some(comm),
                hierarchy_path: Vec::new(),
            });
        }
        std::future::ready(Ok(SidecarGraphScienceResponse {
            algo: req.algo,
            engine_used: String::from("raphtory+leidenalg"),
            duration_ms: 4,
            summary: json!({ "layers": 1 }),
            results,
        }))
    }

    fn run_forecast(
        &self,
        _tenant_id: &str,
        req: &ForecastRunRequest,
    ) -> impl Future<Output = Result<ForecastRunResponse, AppError>> + Send {
        std::future::ready(Ok(ForecastRunResponse {
            run_id: None,
            model_kind: req.model_kind,
            reconciliation: req.reconciliation,
            empirical_coverage: Some(0.91),
            max_reconciliation_error: 0.0,
            points: Vec::new(),
            metrics_json: json!({ "rmse": 1.25 }),
            output_dataset: req.output_dataset.clone(),
            duration_ms: 12,
        }))
    }
}

fn supply_schema_doc() -> SchemaDoc {
    SchemaDoc {
        node_types: vec![NodeTypeSpec {
            name: String::from("Company"),
            display_name: String::from("Company"),
            properties: vec![
                PropertySpec {
                    name: String::from("revenue"),
                    display_name: String::from("revenue"),
                    data_type: DataType::Float64,
                    kind: PropertyKind::Metric,
                    pii_category: PiiCategory::None,
                    ..PropertySpec::default()
                },
                PropertySpec {
                    name: String::from("phone"),
                    display_name: String::from("phone"),
                    data_type: DataType::String,
                    kind: PropertyKind::Attribute,
                    pii_category: PiiCategory::Phone,
                    ..PropertySpec::default()
                },
            ],
            ..NodeTypeSpec::default()
        }],
        edge_types: vec![EdgeTypeSpec {
            name: String::from("SUPPLIES"),
            src_type_name: String::from("Company"),
            dst_type_name: String::from("Company"),
            cardinality: Cardinality::ManyToMany,
            ..EdgeTypeSpec::default()
        }],
        ..SchemaDoc::default()
    }
}

fn open_supply_duckdb() -> Result<Connection, AppError> {
    let conn = Connection::open_in_memory().map_err(|e| AppError::Database(e.to_string()))?;
    register_mask_udfs(&conn, "t1", None)?;
    conn.execute_batch(
        "CREATE SCHEMA ax;
         CREATE TABLE ax.nodes (
             id VARCHAR, type_name VARCHAR, node_key VARCHAR, title VARCHAR,
             properties VARCHAR, metrics VARCHAR, updated_at TIMESTAMP
         );
         CREATE TABLE ax.links (
             id VARCHAR, link_type VARCHAR, src_node_id VARCHAR, dst_node_id VARCHAR,
             weight DOUBLE, properties VARCHAR, metrics VARCHAR, updated_at TIMESTAMP
         );
         INSERT INTO ax.nodes VALUES
             ('11111111-1111-1111-1111-111111111111', 'Company', 'C1', 'Alpha', '{\"phone\":\"13811112222\"}', '{\"revenue\":100.0}', NOW()),
             ('22222222-2222-2222-2222-222222222222', 'Company', 'C2', 'Beta',  '{\"phone\":\"13933334444\"}', '{\"revenue\":200.0}', NOW()),
             ('33333333-3333-3333-3333-333333333333', 'Company', 'C3', 'Gamma', '{\"phone\":\"13755556666\"}', '{\"revenue\":300.0}', NOW()),
             ('44444444-4444-4444-4444-444444444444', 'Company', 'C4', 'Delta', '{\"phone\":\"13677778888\"}', '{\"revenue\":400.0}', NOW());
         INSERT INTO ax.links VALUES
             ('e1', 'SUPPLIES', '11111111-1111-1111-1111-111111111111', '22222222-2222-2222-2222-222222222222', 1.0, '{\"status\":\"ACTIVE\"}', '{}', NOW()),
             ('e2', 'SUPPLIES', '22222222-2222-2222-2222-222222222222', '33333333-3333-3333-3333-333333333333', 1.0, '{\"status\":\"REVOKED\"}', '{}', NOW()),
             ('e3', 'SUPPLIES', '22222222-2222-2222-2222-222222222222', '44444444-4444-4444-4444-444444444444', 1.0, '{\"status\":\"ACTIVE\"}', '{}', NOW()),
             ('e4', 'SUPPLIES', '11111111-1111-1111-1111-111111111111', '44444444-4444-4444-4444-444444444444', 1.0, '{\"status\":\"ACTIVE\"}', '{}', NOW());",
    )
    .map_err(|e| AppError::Database(e.to_string()))?;
    Ok(conn)
}

#[test]
fn step49_duckpgq_csr_and_cte_equivalence_under_edge_guard_and_masking() -> TestResult {
    let _probe = probe_duckpgq_available();
    let conn = open_supply_duckdb()?;
    let schema = supply_schema_doc();
    let catalog = TenantCatalog::new("t1");
    let mut policy = PolicyContext::default();
    insert_edge_policy(
        &mut policy,
        "SUPPLIES",
        NodeTypePolicySpec {
            duckdb_row_filter: Some(String::from(
                "json_extract_string(properties, '$.status') = 'ACTIVE'",
            )),
            ..NodeTypePolicySpec::default()
        },
    );

    let req = AxqlQueryRequest {
        axql: String::from(
            "SELECT a.title AS src, b.title AS dst, b.phone AS dst_phone \
             FROM MATCH ANY SHORTEST (a:Company)-[:SUPPLIES*1..3]->(b:Company) \
             WHERE a.title = 'Alpha' \
             ORDER BY b.title ASC",
        ),
        ..AxqlQueryRequest::default()
    };

    let cte_artifact = compile_axql_query_with_options(
        &req,
        AxqlCompileEnv {
            schema_doc: &schema,
            catalog: &catalog,
            policy: Some(&policy),
            has_pii_raw_read: false,
            knowledge_results: &BTreeMap::new(),
            options: CompileAxqlOptions {
                duckpgq_available: false,
            },
        },
    )?;
    assert_eq!(
        cte_artifact.plan.execution_backend,
        AxqlExecutionBackend::DuckdbCte
    );

    let csr_artifact = compile_axql_query_with_options(
        &req,
        AxqlCompileEnv {
            schema_doc: &schema,
            catalog: &catalog,
            policy: Some(&policy),
            has_pii_raw_read: false,
            knowledge_results: &BTreeMap::new(),
            options: CompileAxqlOptions {
                duckpgq_available: true,
            },
        },
    )?;
    assert_eq!(
        csr_artifact.plan.execution_backend,
        AxqlExecutionBackend::DuckpgqCsr
    );

    let cte_resp = execute_compiled_axql_conn(&conn, cte_artifact, &catalog, false, false)?;
    let csr_resp = execute_compiled_axql_conn(&conn, csr_artifact, &catalog, false, false)?;
    assert_eq!(cte_resp.result.rows, csr_resp.result.rows);

    let dsts: Vec<&str> = csr_resp
        .result
        .rows
        .iter()
        .filter_map(|r| r.get("dst").and_then(|v| v.as_str()))
        .collect();
    assert_eq!(dsts, vec!["Beta", "Delta"]);
    Ok(())
}

#[test]
fn step49_malloy_symmetric_aggregates_and_logical_form_plan() -> TestResult {
    let conn = open_supply_duckdb()?;
    let schema = supply_schema_doc();
    let catalog = TenantCatalog::new("t1");
    let req = AxqlQueryRequest {
        axql: String::from(
            "SELECT SUM(a.revenue) AS total_src_rev, AVG(a.revenue) AS avg_src_rev \
             FROM MATCH (a:Company)-[:SUPPLIES]->(b:Company)",
        ),
        ..AxqlQueryRequest::default()
    };
    let artifact = compile_axql_query_with_options(
        &req,
        AxqlCompileEnv {
            schema_doc: &schema,
            catalog: &catalog,
            policy: None,
            has_pii_raw_read: false,
            knowledge_results: &BTreeMap::new(),
            options: CompileAxqlOptions::default(),
        },
    )?;
    assert!(artifact.plan.fanout_protected);
    let resp = execute_compiled_axql_conn(&conn, artifact, &catalog, false, false)?;
    let row = resp
        .result
        .rows
        .first()
        .ok_or("expected single aggregate row")?;
    let total = row
        .get("total_src_rev")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(-1.0);
    let avg = row
        .get("avg_src_rev")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(-1.0);
    assert!((total - 300.0).abs() < 1e-6);
    assert!((avg - 150.0).abs() < 1e-6);

    let schema_spec = logical_form_plan_json_schema();
    assert_eq!(schema_spec.name, "logical_form_plan");
    let plan = compile_logical_form_plan_by_rules(
        "依据供应链合规规定，统计下游路径金额汇总并做断供仿真推演",
        true,
    );
    validate_logical_form_plan(&plan)?;
    assert!(plan.steps.len() <= MAX_LOGICAL_FORM_STEPS);
    assert_eq!(
        plan.steps.iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![
            LogicalFormStepKind::RetrieveDocs,
            LogicalFormStepKind::GraphTraverse,
            LogicalFormStepKind::MetricAgg,
            LogicalFormStepKind::SimQuery,
        ]
    );
    Ok(())
}

#[test]
fn step49_pure_rust_hipporag_ppr_ranks_multihop_bridge_paragraph_above_distractor() -> TestResult {
    let seed_ent = Uuid::new_v4();
    let bridge_ent = Uuid::new_v4();
    let bridge_para = Uuid::new_v4();
    let noise_ent = Uuid::new_v4();
    let noise_para = Uuid::new_v4();

    let mut seed_weights = BTreeMap::new();
    seed_weights.insert(seed_ent, 1.0);

    let ranked = hipporag_bipartite_ppr(
        &[seed_ent, bridge_ent, noise_ent],
        &[bridge_para, noise_para],
        &[(bridge_para, bridge_ent, 1.0), (noise_para, noise_ent, 1.0)],
        &[(seed_ent, bridge_ent, 1.0)],
        &PersonalizedPageRankParams {
            seed_weights: seed_weights.clone(),
            ..PersonalizedPageRankParams::default()
        },
    )?;

    assert_eq!(ranked.first().map(|o| o.node_id), Some(bridge_para));
    let bridge_score = ranked.first().and_then(|o| o.score).unwrap_or(0.0);
    let noise_score = ranked.get(1).and_then(|o| o.score).unwrap_or(0.0);
    assert!(bridge_score > noise_score);

    let dg = build_weighted_digraph(
        &[seed_ent, bridge_ent],
        &[AlgoEdge {
            src: seed_ent,
            dst: bridge_ent,
            weight: 2.0,
        }],
    );
    let ppr_out = personalized_pagerank(
        &dg,
        &PersonalizedPageRankParams {
            seed_weights,
            ..PersonalizedPageRankParams::default()
        },
    )?;
    assert_eq!(ppr_out.len(), 2);
    Ok(())
}

#[test]
fn step49_four_backend_router_selection_rules() {
    assert_eq!(
        select_graph_algo_backend(GraphAlgo::Pagerank, 100, &json!({})),
        GraphAlgoBackend::PetgraphMemory
    );
    assert_eq!(
        select_graph_algo_backend(GraphAlgo::Pagerank, 600_000, &json!({})),
        GraphAlgoBackend::DuckdbPushdown
    );
    assert_eq!(
        select_graph_algo_backend(GraphAlgo::Degree, 50, &json!({"local_clustering": true})),
        GraphAlgoBackend::DuckpgqCsr
    );
    for algo in [
        GraphAlgo::LeidenMultiplex,
        GraphAlgo::TemporalMotif,
        GraphAlgo::MaxFlowMinCut,
        GraphAlgo::HypergraphCentrality,
        GraphAlgo::NestedSbm,
        GraphAlgo::WeightedBetweennessApprox,
    ] {
        assert_eq!(
            select_graph_algo_backend(algo, 10, &json!({})),
            GraphAlgoBackend::SidecarScience
        );
    }
}

#[tokio::test]
async fn step49_db_bitemporal_ppr_four_backend_router_and_forecast_embargo() -> TestResult {
    let Some(db) = IsolatedPgDb::bootstrap().await? else {
        return Ok(());
    };
    let store = PgStore::new(db.app_pool.clone());
    let tenant_id = "tenant_step49";

    let res = async {
        seed_tenant(&db.owner_pool, tenant_id).await?;
        verify_bitemporal_and_ppr_recall(&store, tenant_id).await?;
        verify_governed_four_backend_routing(&db.owner_pool, &store, tenant_id).await?;
        verify_forecast_embargo_persistence(&store, tenant_id).await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    }
    .await;

    db.teardown().await;
    res
}

async fn seed_tenant(owner_pool: &PgPool, tenant_id: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO sec_tenants (tenant_id, display_name) VALUES ($1, $2) ON CONFLICT (tenant_id) DO NOTHING",
    )
    .bind(tenant_id)
    .bind("Step 49 Tenant")
    .execute(owner_pool)
    .await?;
    Ok(())
}

async fn verify_bitemporal_and_ppr_recall(store: &PgStore, tenant_id: &str) -> TestResult {
    let v1 = store
        .ingest_document(DocumentIngestPayload {
            tenant_id: String::from(tenant_id),
            title: String::from("Credit Limit Policy"),
            source_name: String::from("policy_v1.md"),
            summary: String::from("Credit policy v1"),
            doc_embedding: None,
            embed_model: String::from("mock"),
            embed_dim: 4,
            paras: vec![ParaIngestInput {
                seq_no: 0,
                content: String::from("Acme Corp connects to Tier1 Hub which sets legacy cap."),
                triples: vec![ExtractedTriple {
                    subject: String::from("Acme Corp"),
                    subject_type: String::from("ORG"),
                    predicate: String::from("RELATES"),
                    object: String::from("Tier1 Hub"),
                    object_type: String::from("HUB"),
                    fact: String::from("Acme Corp connects to Tier1 Hub"),
                    confidence: 0.9,
                }],
                embedding: vec![0.1, 0.2, 0.3, 0.4],
                pii_spans: Vec::new(),
            }],
        })
        .await?;

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let as_of_v1 = Utc::now();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let v2 = store
        .ingest_document(DocumentIngestPayload {
            tenant_id: String::from(tenant_id),
            title: String::from("Credit Limit Policy"),
            source_name: String::from("policy_v2.md"),
            summary: String::from("Credit policy v2"),
            doc_embedding: None,
            embed_model: String::from("mock"),
            embed_dim: 4,
            paras: vec![ParaIngestInput {
                seq_no: 0,
                content: String::from("Acme Corp supersedes legacy cap via Tier2 Hub."),
                triples: vec![ExtractedTriple {
                    subject: String::from("Acme Corp"),
                    subject_type: String::from("ORG"),
                    predicate: String::from("RELATES"),
                    object: String::from("Tier2 Hub"),
                    object_type: String::from("HUB"),
                    fact: String::from("Acme Corp supersedes legacy cap via Tier2 Hub"),
                    confidence: 0.95,
                }],
                embedding: vec![0.2, 0.2, 0.3, 0.4],
                pii_spans: Vec::new(),
            }],
        })
        .await?;

    let closed = store
        .close_superseded_hg_edges_for_doc(tenant_id, v2.doc_id, "Credit Limit Policy")
        .await?;
    assert!(closed >= 1);

    let default_hits = store
        .recall_bitemporal_with_scope(
            tenant_id,
            BitemporalRecallQuery {
                query_text: "Acme Corp credit policy",
                query_embedding: Some(&[0.2, 0.2, 0.3, 0.4]),
                seed_entities: &[String::from("Acme Corp")],
                limit_per_channel: 10,
                doc_scope: None,
                as_of: None,
            },
        )
        .await?;
    assert!(default_hits.iter().any(|c| c.doc_id == v2.doc_id));
    assert!(!default_hits.iter().any(|c| c.doc_id == v1.doc_id));
    assert!(
        default_hits
            .iter()
            .any(|c| c.channel == RecallChannel::PprMultihop)
    );

    let historical_hits = store
        .recall_bitemporal_with_scope(
            tenant_id,
            BitemporalRecallQuery {
                query_text: "Acme Corp credit policy",
                query_embedding: Some(&[0.1, 0.2, 0.3, 0.4]),
                seed_entities: &[String::from("Acme Corp")],
                limit_per_channel: 10,
                doc_scope: None,
                as_of: Some(as_of_v1),
            },
        )
        .await?;
    assert!(historical_hits.iter().any(|c| c.doc_id == v1.doc_id));
    Ok(())
}

async fn verify_governed_four_backend_routing(
    owner_pool: &PgPool,
    store: &PgStore,
    tenant_id: &str,
) -> TestResult {
    let n1 = Uuid::new_v4();
    let n2 = Uuid::new_v4();
    let n3 = Uuid::new_v4();
    for (nid, key, title) in [
        (n1, "C1", "SecretPhone13800001111"),
        (n2, "C2", "NodeBeta"),
        (n3, "C3", "NodeGamma"),
    ] {
        sqlx::query(
            "INSERT INTO xb_nodes (id, tenant_id, subgraph_slug, type_name, node_key, title, properties, metrics)
             VALUES ($1, $2, 'main', 'Company', $3, $4, '{\"phone\":\"13800001111\"}'::jsonb, '{}'::jsonb)",
        )
        .bind(nid)
        .bind(tenant_id)
        .bind(key)
        .bind(title)
        .execute(owner_pool)
        .await?;
    }
    for (src, dst, status) in [(n1, n2, "ACTIVE"), (n2, n3, "BLOCKED")] {
        sqlx::query(
            "INSERT INTO xb_links (id, tenant_id, subgraph_slug, link_type, src_node_id, dst_node_id, weight, properties)
             VALUES ($1, $2, 'main', 'SUPPLIES', $3, $4, 1.5, jsonb_build_object('status', $5))",
        )
        .bind(Uuid::new_v4())
        .bind(tenant_id)
        .bind(src)
        .bind(dst)
        .bind(status)
        .execute(owner_pool)
        .await?;
    }

    let mut policy = PolicyContext::default();
    insert_edge_policy(
        &mut policy,
        "SUPPLIES",
        NodeTypePolicySpec {
            pg_row_filter: Some(String::from("properties->>'status' = 'ACTIVE'")),
            ..NodeTypePolicySpec::default()
        },
    );

    let mock_sidecar = CapturingMockSidecar::default();
    let sci_resp = store
        .run_algorithm_routed(
            tenant_id,
            GraphAlgo::LeidenMultiplex,
            AlgoRunRequest::default(),
            Some(&policy),
            Some(&mock_sidecar),
        )
        .await?;
    assert_eq!(sci_resp.backend, GraphAlgoBackend::SidecarScience);
    assert_eq!(sci_resp.edge_count, 1);

    {
        let captured = mock_sidecar
            .captured_science
            .lock()
            .map_err(|_| "mutex poisoned")?;
        let sent_req = captured
            .first()
            .ok_or("expected captured SidecarGraphScienceRequest")?;
        assert_eq!(sent_req.edges.len(), 1);
        let serialized = serde_json::to_string(sent_req)?;
        assert!(!serialized.contains("13800001111"));
        assert!(!serialized.contains("SecretPhone"));
    }

    let persisted = store
        .list_algorithm_results(
            tenant_id,
            GraphAlgo::LeidenMultiplex,
            AlgoResultsQuery {
                params_hash: Some(sci_resp.params_hash.clone()),
                ..AlgoResultsQuery::default()
            },
        )
        .await?;
    assert_eq!(persisted.items.len(), 3);

    let csr_resp = store
        .run_algorithm_routed(
            tenant_id,
            GraphAlgo::Degree,
            AlgoRunRequest {
                params: json!({ "local_clustering": true }),
                ..AlgoRunRequest::default()
            },
            Some(&policy),
            Some(&mock_sidecar),
        )
        .await?;
    assert_eq!(csr_resp.backend, GraphAlgoBackend::DuckpgqCsr);
    Ok(())
}

async fn verify_forecast_embargo_persistence(store: &PgStore, tenant_id: &str) -> TestResult {
    let invalid_rec = ForecastRunRecord {
        id: Uuid::new_v4(),
        dataset_name: String::from("sales_daily"),
        model_kind: ForecastModelKind::LightgbmConformal,
        reconciliation: ForecastReconciliation::None,
        horizon_steps: 14,
        embargo_steps: 7,
        conformal_alpha: Some(0.1),
        status: String::from("SUCCEEDED"),
        spec_json: json!({}),
        metrics_json: json!({}),
        output_dataset: None,
        created_by: None,
        created_at: Utc::now() - Duration::minutes(1),
    };
    let bad = store.save_forecast_run(tenant_id, &invalid_rec).await;
    assert!(matches!(
        bad,
        Err(AppError::BadRequest {
            code: "INVALID_ARGUMENT",
            ..
        })
    ));

    let valid_rec = ForecastRunRecord {
        embargo_steps: 14,
        ..invalid_rec
    };
    let saved = store.save_forecast_run(tenant_id, &valid_rec).await?;
    let listed = store.list_forecast_runs(tenant_id, 10).await?;
    assert!(listed.iter().any(|r| r.id == saved.id));
    Ok(())
}

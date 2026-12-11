//! Step 43 integration tests verifying:
//! 1. Explicit `StateMachineSpec` guards (`422 INVALID_STATE_TRANSITION`);
//! 2. Multi-source `authority_rank` & `authoritative_mappings` truth arbitration (`skipped_lower_authority_fields`);
//! 3. `ActionSpec.trigger_flow_slug` outbox dispatch, `EXT_SYNC_FAILED` compensation, and `/retry-sync`;
//! 4. Bitemporal `as_of` point-in-time queries & historical `AxSim` sandbox cloning + `base_schema_hash` drift;
//! 5. Three-stage `SIM_APPLY` partial merge (`selected_node_ids`, `selected_metrics`) + `409 SEMANTIC_STATE_CONFLICT`
//!    on `FROZEN` protected nodes / unacknowledged schema drift + `impact-scan` (`409 SCHEMA_BREAKING_CHANGE`);
//! 6. Automated in-memory `ablation-verify` (`ABLATION_INVARIANT_VIOLATED` on fake unused rule,
//!    4-grid holdout TP/FP/FN/Abstentions, and byte-identical double-run SHA-256 hashes).

use std::collections::BTreeMap;
use std::future::{Future, ready};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axpoint_db::PgStore;
use axpoint_domain::AppError;
use axpoint_domain::analytics::{QueryColumn, QueryResult};
use axpoint_domain::axhub::PaginatedList;
use axpoint_domain::enums::{
    AblationRunStatus, ActionSideEffectTier, ActionSyncStatus, DataType, Environment, FlowOperator,
    OutboxTopic, PiiCategory, RunStatus, StepStatus, TriggerType,
};
use axpoint_domain::flow::{
    ActionListQuery, ActionLogRecord, ActionLogStatus, ApprovalDecision, ApprovalListQuery,
    ApprovalRecord, ApprovalSourceKind, ApprovalStatus, DecideApprovalParams, DeployFlowRequest,
    EventFlowItem, FlowDeploymentRecord, FlowListQuery, FlowNode, FlowVersionRecord,
    FlowVersionsListResponse, JoinMode, NewActionLogInput, NewApprovalInput, OnFailure, Pos,
    ProgressionPlannerFn, PublishFlowVersionRequest, ResolvedFlowHook, RetryPolicy, RunListQuery,
    RunRecord, ScheduledFlowItem, StartRunParams, StepMutation, StepRecord, TriggerCfg,
    UpdateAxFlowRequest,
};
use axpoint_domain::platform::OutboxEvent;
use axpoint_domain::ports::{LakeInternalQueryPort, StudioExecutionPort as _};
use axpoint_domain::rollup::MapMaterializeJobPayload;
use axpoint_domain::studio::{
    AblationCaseSpec, AblationMutationKind, AblationRunRecord, AblationVerifyRequest, ActionSpec,
    DerivedRuleSpec, DomainObjectListResponse, HoldoutAssertionSpec, MappingMode, MappingSpec,
    MutationStepSpec, NodeTypeSpec, PropertyKind, PropertySpec, SchemaDoc, SchemaImpactReport,
    StateMachineSpec, StateTransitionSpec,
};
use axpoint_domain::topology::{AxFlowDef, AxSandboxRecord, CreateAxFlowRequest};
use axpoint_flow::FlowOutboxTriggerSubscriber;
use axpoint_security::sha256_hex;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use reqwest::StatusCode;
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
        if let Err(err) = std::fs::remove_dir_all(&self.data_root) {
            tracing::debug!(error = %err, "remove temp data_root failed");
        }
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

#[derive(Default)]
struct InMemTriggerRepoState {
    flows: Vec<AxFlowDef>,
    prod_deployments: BTreeMap<Uuid, FlowDeploymentRecord>,
    started_runs: Vec<StartRunParams>,
    recorded_logs: Vec<NewActionLogInput>,
}

#[derive(Clone, Default)]
struct InMemTriggerRepo {
    state: Arc<Mutex<InMemTriggerRepoState>>,
}

impl InMemTriggerRepo {
    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, InMemTriggerRepoState>, AppError> {
        self.state
            .lock()
            .map_err(|_| AppError::Database(String::from("in-mem trigger mutex poisoned")))
    }
}

impl axpoint_domain::ports::FlowRepository for InMemTriggerRepo {
    fn list_flows(
        &self,
        _tenant_id: &str,
        _query: FlowListQuery,
    ) -> impl Future<Output = Result<PaginatedList<AxFlowDef>, AppError>> + Send {
        let res = self.lock_state().map(|g| PaginatedList {
            items: g.flows.clone(),
            next_cursor: None,
        });
        ready(res)
    }

    fn get_flow(
        &self,
        _: &str,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<AxFlowDef>, AppError>> + Send {
        let res = self
            .lock_state()
            .map(|g| g.flows.iter().find(|f| f.id == id).cloned());
        ready(res)
    }

    fn create_flow(
        &self,
        _: &str,
        _: Option<Uuid>,
        _: CreateAxFlowRequest,
    ) -> impl Future<Output = Result<AxFlowDef, AppError>> + Send {
        ready(Err(AppError::NotFound("UNIMPLEMENTED_STUB")))
    }

    fn update_flow(
        &self,
        _: &str,
        _: Uuid,
        _: UpdateAxFlowRequest,
    ) -> impl Future<Output = Result<Option<AxFlowDef>, AppError>> + Send {
        ready(Ok(None))
    }

    fn delete_flow(&self, _: &str, _: Uuid) -> impl Future<Output = Result<bool, AppError>> + Send {
        ready(Ok(false))
    }

    fn publish_flow_version(
        &self,
        _: &str,
        _: Uuid,
        _: Option<Uuid>,
        _: PublishFlowVersionRequest,
    ) -> impl Future<Output = Result<FlowVersionRecord, AppError>> + Send {
        ready(Err(AppError::NotFound("UNIMPLEMENTED_STUB")))
    }

    fn list_flow_versions(
        &self,
        _: &str,
        _: Uuid,
    ) -> impl Future<Output = Result<FlowVersionsListResponse, AppError>> + Send {
        ready(Ok(FlowVersionsListResponse {
            items: Vec::new(),
            deployments: Vec::new(),
            next_cursor: None,
        }))
    }

    fn get_flow_version(
        &self,
        _: &str,
        _: Uuid,
        _: i32,
    ) -> impl Future<Output = Result<Option<FlowVersionRecord>, AppError>> + Send {
        ready(Ok(None))
    }

    fn deploy_flow(
        &self,
        _: &str,
        _: Uuid,
        _: Option<Uuid>,
        _: DeployFlowRequest,
    ) -> impl Future<Output = Result<FlowDeploymentRecord, AppError>> + Send {
        ready(Err(AppError::NotFound("UNIMPLEMENTED_STUB")))
    }

    fn get_flow_deployment(
        &self,
        _: &str,
        flow_id: Uuid,
        env: Environment,
    ) -> impl Future<Output = Result<Option<FlowDeploymentRecord>, AppError>> + Send {
        let res = self.lock_state().map(|g| {
            if env == Environment::Prod {
                g.prod_deployments.get(&flow_id).cloned()
            } else {
                None
            }
        });
        ready(res)
    }

    fn start_flow_run(
        &self,
        _: &str,
        params: StartRunParams,
    ) -> impl Future<Output = Result<(RunRecord, bool), AppError>> + Send {
        let res = self.lock_state().map(|mut g| {
            let now = Utc::now();
            let rec = RunRecord {
                id: Uuid::new_v4(),
                flow_id: params.flow_id,
                version: params.explicit_version.unwrap_or(1),
                environment: params.environment,
                trigger_source: params.trigger_source,
                trigger_payload: params.trigger_payload.clone(),
                idempotency_key: params.idempotency_key.clone(),
                status: RunStatus::Running,
                outputs: serde_json::json!({}),
                error_message: None,
                started_by: params.started_by,
                created_at: now,
                started_at: Some(now),
                finished_at: None,
            };
            g.started_runs.push(params);
            (rec, false)
        });
        ready(res)
    }

    fn get_flow_run(
        &self,
        _: &str,
        _: Uuid,
    ) -> impl Future<Output = Result<Option<RunRecord>, AppError>> + Send {
        ready(Ok(None))
    }

    fn list_flow_runs(
        &self,
        _: &str,
        _: Uuid,
        _: RunListQuery,
    ) -> impl Future<Output = Result<PaginatedList<RunRecord>, AppError>> + Send {
        ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }

    fn list_run_steps(
        &self,
        _: &str,
        _: Uuid,
    ) -> impl Future<Output = Result<Vec<StepRecord>, AppError>> + Send {
        ready(Ok(Vec::new()))
    }

    fn list_latest_run_steps(
        &self,
        _: &str,
        _: Uuid,
    ) -> impl Future<Output = Result<Vec<StepRecord>, AppError>> + Send {
        ready(Ok(Vec::new()))
    }

    fn mark_step_running(
        &self,
        _: &str,
        run_id: Uuid,
        node_id: &str,
        attempt: i32,
        job_id: Option<Uuid>,
        input: &serde_json::Value,
    ) -> impl Future<Output = Result<StepRecord, AppError>> + Send {
        ready(Ok(StepRecord {
            id: 1,
            run_id,
            node_id: String::from(node_id),
            attempt,
            status: StepStatus::Running,
            job_id,
            input: input.clone(),
            output: None,
            output_ref: None,
            error_code: None,
            error_message: None,
            started_at: Some(Utc::now()),
            finished_at: None,
        }))
    }

    fn find_cached_step_output(
        &self,
        _: &str,
        _: Uuid,
        _: &str,
        _: &serde_json::Value,
    ) -> impl Future<Output = Result<Option<serde_json::Value>, AppError>> + Send {
        ready(Ok(None))
    }

    fn apply_step_mutation_and_progress(
        &self,
        _: &str,
        _: Uuid,
        _: StepMutation,
        _: ProgressionPlannerFn<'_>,
    ) -> impl Future<Output = Result<RunRecord, AppError>> + Send {
        ready(Err(AppError::NotFound("UNIMPLEMENTED_STUB")))
    }

    fn cancel_flow_run(
        &self,
        _: &str,
        _: Uuid,
    ) -> impl Future<Output = Result<RunRecord, AppError>> + Send {
        ready(Err(AppError::NotFound("UNIMPLEMENTED_STUB")))
    }

    fn retry_flow_run(
        &self,
        _: &str,
        _: Uuid,
    ) -> impl Future<Output = Result<RunRecord, AppError>> + Send {
        ready(Err(AppError::NotFound("UNIMPLEMENTED_STUB")))
    }

    fn create_or_get_approval(
        &self,
        _: &str,
        input: NewApprovalInput,
    ) -> impl Future<Output = Result<ApprovalRecord, AppError>> + Send {
        ready(Ok(ApprovalRecord {
            id: Uuid::new_v4(),
            run_id: input.run_id,
            node_id: input.node_id,
            source_kind: ApprovalSourceKind::Flow,
            source_ref: input.source_ref,
            title: input.title,
            detail: input.detail,
            assignee_roles: input.assignee_roles,
            assignee_users: input.assignee_users,
            status: ApprovalStatus::Pending,
            decided_by: None,
            decided_at: None,
            comment: String::new(),
            expires_at: input.expires_at,
            created_at: Utc::now(),
        }))
    }

    fn get_approval(
        &self,
        _: &str,
        _: Uuid,
    ) -> impl Future<Output = Result<Option<ApprovalRecord>, AppError>> + Send {
        ready(Ok(None))
    }

    fn list_approvals(
        &self,
        _: &str,
        _: Uuid,
        _: &[String],
        _: ApprovalListQuery,
    ) -> impl Future<Output = Result<PaginatedList<ApprovalRecord>, AppError>> + Send {
        ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }

    fn decide_approval(
        &self,
        _: &str,
        _: DecideApprovalParams,
    ) -> impl Future<Output = Result<ApprovalRecord, AppError>> + Send {
        ready(Err(AppError::NotFound("UNIMPLEMENTED_STUB")))
    }

    fn expire_overdue_approvals(
        &self,
        _: &str,
    ) -> impl Future<Output = Result<u64, AppError>> + Send {
        ready(Ok(0))
    }

    fn record_action_log(
        &self,
        _: &str,
        input: NewActionLogInput,
    ) -> impl Future<Output = Result<(ActionLogRecord, bool), AppError>> + Send {
        let res = self.lock_state().map(|mut g| {
            let rec = ActionLogRecord {
                id: 1,
                run_id: input.run_id,
                node_id: input.node_id.clone(),
                source_kind: input.source_kind,
                action_kind: input.action_kind,
                target: input.target.clone(),
                payload: input.payload.clone(),
                status: input.status,
                idempotency_key: input.idempotency_key.clone(),
                error_message: input.error_message.clone(),
                sync_status: ActionSyncStatus::ExtSyncFailed,
                sync_flow_run_id: None,
                sync_error: input.error_message.clone(),
                created_at: Utc::now(),
            };
            g.recorded_logs.push(input);
            (rec, false)
        });
        ready(res)
    }

    fn get_action_log_by_key(
        &self,
        _: &str,
        _: &str,
    ) -> impl Future<Output = Result<Option<ActionLogRecord>, AppError>> + Send {
        ready(Ok(None))
    }

    fn list_action_logs(
        &self,
        _: &str,
        _: ActionListQuery,
    ) -> impl Future<Output = Result<PaginatedList<ActionLogRecord>, AppError>> + Send {
        ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }

    fn upsert_flow_hook(
        &self,
        _: &str,
        _: Uuid,
        _: Uuid,
    ) -> impl Future<Output = Result<(Uuid, DateTime<Utc>), AppError>> + Send {
        ready(Ok((Uuid::new_v4(), Utc::now())))
    }

    fn resolve_flow_hook(
        &self,
        _: &str,
        _: &str,
    ) -> impl Future<Output = Result<Option<ResolvedFlowHook>, AppError>> + Send {
        ready(Ok(None))
    }

    fn list_scheduled_flows(
        &self,
    ) -> impl Future<Output = Result<Vec<ScheduledFlowItem>, AppError>> + Send {
        ready(Ok(Vec::new()))
    }

    fn list_event_flows(
        &self,
        _: &str,
    ) -> impl Future<Output = Result<Vec<EventFlowItem>, AppError>> + Send {
        ready(Ok(Vec::new()))
    }

    fn list_active_tenants(&self) -> impl Future<Output = Result<Vec<String>, AppError>> + Send {
        ready(Ok(Vec::new()))
    }
}

struct MockLakePort {
    columns: Vec<QueryColumn>,
    rows: Vec<serde_json::Map<String, serde_json::Value>>,
}

impl LakeInternalQueryPort for MockLakePort {
    fn query_internal(
        &self,
        _tenant_id: &str,
        sql: &str,
        max_rows: usize,
    ) -> impl Future<Output = Result<QueryResult, AppError>> + Send {
        if sql.contains("table_changes(") {
            return ready(Err(AppError::Database(String::from("no change feed"))));
        }
        let rows = if max_rows == 0 || sql.contains("LIMIT 0") {
            Vec::new()
        } else {
            self.rows.clone()
        };
        let row_count = rows.len();
        ready(Ok(QueryResult {
            columns: self.columns.clone(),
            rows,
            row_count,
            truncated: false,
            sql: String::from(sql),
            duration_ms: 1,
        }))
    }

    fn invalidate_tenant_session(&self, _tenant_id: &str) -> impl Future<Output = bool> + Send {
        ready(true)
    }
}

#[tokio::test]
async fn outbox_subscriber_handles_object_action_triggered_and_missing_prod_compensation()
-> TestResult {
    let repo = Arc::new(InMemTriggerRepo::default());
    let subscriber = FlowOutboxTriggerSubscriber::new(Arc::clone(&repo));

    let missing_ev = OutboxEvent {
        id: 101,
        tenant_id: String::from("t_step43_unit"),
        topic: OutboxTopic::ObjectActionTriggered,
        payload: serde_json::json!({
            "action_log_id": 42_i64,
            "subgraph_slug": "main",
            "type_name": "CreditAccount",
            "node_key": "ACC-01",
            "action_name": "approve",
            "trigger_flow_slug": "erp-writeback",
            "inputs": {},
        }),
        claimed_by: None,
        claimed_until: None,
        created_at: Utc::now(),
    };
    let started_missing = subscriber.dispatch_event(&missing_ev).await?;
    assert_eq!(started_missing, 0);
    {
        let g = repo.lock_state()?;
        assert_eq!(g.recorded_logs.len(), 1);
        let first_log = g.recorded_logs.first().ok_or("expected compensation log")?;
        assert_eq!(first_log.target, "__sync_fail__:42");
        assert_eq!(first_log.status, ActionLogStatus::Failed);
    }

    let flow_id = Uuid::new_v4();
    {
        let mut g = repo.lock_state()?;
        g.flows.push(AxFlowDef {
            id: flow_id,
            name: String::from("ERP Writeback"),
            description: String::new(),
            slug: Some(String::from("erp-writeback")),
            nodes: vec![FlowNode {
                id: String::from("root"),
                kind: FlowOperator::AggTrigger,
                label: String::from("root"),
                config: serde_json::json!({}),
                retry: RetryPolicy::default(),
                timeout_s: 60,
                on_failure: OnFailure::FailRun,
                join: JoinMode::AllSuccess,
                pos: Pos { x: 0.0, y: 0.0 },
            }],
            edges: Vec::new(),
            trigger_cfg: TriggerCfg::manual(),
            status: String::from("PUBLISHED"),
            last_run_at: None,
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            issues: Vec::new(),
        });
        g.prod_deployments.insert(
            flow_id,
            FlowDeploymentRecord {
                flow_id,
                environment: Environment::Prod,
                version: 3,
                suspended: false,
                deployed_by: None,
                deployed_at: Utc::now(),
            },
        );
    }

    let ok_ev = OutboxEvent {
        id: 102,
        ..missing_ev
    };
    let started_ok = subscriber.dispatch_event(&ok_ev).await?;
    assert_eq!(started_ok, 1);
    let g = repo.lock_state()?;
    let run_req = g.started_runs.first().ok_or("expected started run")?;
    assert_eq!(run_req.flow_id, flow_id);
    assert_eq!(run_req.environment, Environment::Prod);
    assert_eq!(run_req.explicit_version, Some(3));
    assert_eq!(run_req.trigger_source, TriggerType::OutboxEvent);
    assert_eq!(
        run_req
            .trigger_payload
            .get("action_log_id")
            .and_then(serde_json::Value::as_i64),
        Some(42)
    );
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

async fn spawn_mock_sidecar() -> Result<(String, MockSidecarGuard), Box<dyn std::error::Error>> {
    let app = Router::new().route(
        "/connectors/test",
        post(|| async {
            Json(serde_json::json!({ "ok": true, "message": "ok", "latency_ms": 1 }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _res = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), MockSidecarGuard { handle }))
}

async fn spawn_test_server(app_url: &str) -> Result<SpawnedTestEnv, Box<dyn std::error::Error>> {
    let (parser_url, sidecar_guard) = spawn_mock_sidecar().await?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let bind_addr = listener.local_addr()?;
    drop(listener);

    let metrics_listener = TcpListener::bind("127.0.0.1:0")?;
    let metrics_addr = metrics_listener.local_addr()?;
    drop(metrics_listener);

    let data_root = std::env::temp_dir().join(format!("axpoint_step43_test_{}", Uuid::new_v4()));
    let templates_dir = data_root.join("templates");
    std::fs::create_dir_all(&templates_dir)?;

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axpoint-server"));
    cmd.env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .env_remove("AXPOINT_LAKE_CATALOG_DSN")
        .env_remove("AXPOINT_ALLOWED_PACKS")
        .env("AXPOINT_ENV", "test")
        .env("DATABASE_URL", app_url)
        .env("AXPOINT_BIND_ADDR", bind_addr.to_string())
        .env("AXPOINT_METRICS_ADDR", metrics_addr.to_string())
        .env("AXPOINT_DATA_ROOT", &data_root)
        .env("AXPOINT_TEMPLATES_DIR", &templates_dir)
        .env("PARSER_BASE_URL", &parser_url)
        .env(
            "AXPOINT_DEV_TOKEN",
            "0123456789abcdef0123456789abcdef_step43_dev",
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let child = cmd.spawn()?;
    let guard = ServerGuard { child, data_root };
    let base_url = format!("http://{bind_addr}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;

    let mut ready_ok = false;
    for _ in 0..80_u8 {
        if let Ok(resp) = client.get(format!("{base_url}/api/health")).send().await
            && resp.status().is_success()
        {
            ready_ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !ready_ok {
        return Err("axpoint-server failed to become healthy within 8s".into());
    }

    Ok(SpawnedTestEnv {
        base_url,
        _server: guard,
        _sidecar: sidecar_guard,
    })
}

async fn provision_full_admin_token(
    owner_pool: &PgPool,
    tenant_id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    sqlx::query(
        "INSERT INTO sec_tenants (tenant_id, display_name)
         VALUES ($1, $1)
         ON CONFLICT (tenant_id) DO NOTHING",
    )
    .bind(tenant_id)
    .execute(owner_pool)
    .await?;

    let all_perms: Vec<String> = axpoint_domain::enums::Permission::ALL
        .iter()
        .map(|p| p.as_str().to_owned())
        .collect();

    let role_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sec_roles (id, tenant_id, name, permissions, is_builtin)
         VALUES ($1, $2, 'ADMIN', $3, TRUE)
         ON CONFLICT (tenant_id, name) DO UPDATE SET permissions = EXCLUDED.permissions
         RETURNING id",
    )
    .bind(role_id)
    .bind(tenant_id)
    .bind(&all_perms)
    .execute(owner_pool)
    .await?;
    let actual_role_id: Uuid =
        sqlx::query_scalar("SELECT id FROM sec_roles WHERE tenant_id = $1 AND name = 'ADMIN'")
            .bind(tenant_id)
            .fetch_one(owner_pool)
            .await?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sec_users (id, tenant_id, username, display_name, clearance)
         VALUES ($1, $2, 'step43_admin', 'Step43 Admin', 'SECRET')",
    )
    .bind(user_id)
    .bind(tenant_id)
    .execute(owner_pool)
    .await?;

    sqlx::query("INSERT INTO sec_user_roles (tenant_id, user_id, role_id) VALUES ($1, $2, $3)")
        .bind(tenant_id)
        .bind(user_id)
        .bind(actual_role_id)
        .execute(owner_pool)
        .await?;

    let raw_token = format!("axp_step4300_{}", Uuid::new_v4().simple());
    let token_hash = sha256_hex(&raw_token);
    sqlx::query(
        "INSERT INTO sec_api_tokens (tenant_id, user_id, name, token_prefix, token_hash, scopes)
         VALUES ($1, $2, 'step43_admin', 'step4300', $3, $4)",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(&token_hash)
    .bind(&all_perms)
    .execute(owner_pool)
    .await?;

    Ok(raw_token)
}

async fn seed_dummy_dataset(
    owner_pool: &PgPool,
    tenant_id: &str,
    name: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let schema_json = serde_json::json!([
        {"name": "acct_id", "ordinal": 0, "data_type": "STRING", "nullable": false},
        {"name": "title", "ordinal": 1, "data_type": "STRING", "nullable": false},
        {"name": "lifecycle_state", "ordinal": 2, "data_type": "STRING", "nullable": true},
        {"name": "kyc_tier", "ordinal": 3, "data_type": "STRING", "nullable": true},
        {"name": "crm_note", "ordinal": 4, "data_type": "STRING", "nullable": true},
        {"name": "credit_limit", "ordinal": 5, "data_type": "FLOAT64", "nullable": true}
    ]);
    let ds_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ds_datasets (
             tenant_id, name, source_kind, sync_mode, schema_policy, status,
             lake_schema, lake_table, schema_json, schema_version, last_snapshot_id
         )
         VALUES ($1, $2, 'FILE_TABLE', 'SNAPSHOT', 'EVOLVE', 'READY', 'main', $2, $3, 1, 1)
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(name)
    .bind(schema_json)
    .fetch_one(owner_pool)
    .await?;
    Ok(ds_id)
}

fn build_credit_account_node_type(flow_slug: &str) -> NodeTypeSpec {
    let mut auth_mappings = BTreeMap::new();
    auth_mappings.insert(String::from("kyc_tier"), String::from("erp_master"));

    NodeTypeSpec {
        name: String::from("CreditAccount"),
        display_name: String::from("Credit Account"),
        title_template: String::from("{node_key}"),
        properties: vec![
            PropertySpec {
                name: String::from("lifecycle_state"),
                data_type: DataType::String,
                kind: PropertyKind::Attribute,
                ..PropertySpec::default()
            },
            PropertySpec {
                name: String::from("kyc_tier"),
                data_type: DataType::String,
                kind: PropertyKind::Attribute,
                ..PropertySpec::default()
            },
            PropertySpec {
                name: String::from("crm_note"),
                data_type: DataType::String,
                kind: PropertyKind::Attribute,
                ..PropertySpec::default()
            },
            PropertySpec {
                name: String::from("credit_limit"),
                data_type: DataType::Float64,
                kind: PropertyKind::Metric,
                ..PropertySpec::default()
            },
            PropertySpec {
                name: String::from("exposure_score"),
                data_type: DataType::Float64,
                kind: PropertyKind::Metric,
                ..PropertySpec::default()
            },
            PropertySpec {
                name: String::from("dead_bonus"),
                data_type: DataType::Float64,
                kind: PropertyKind::Metric,
                ..PropertySpec::default()
            },
        ],
        derived_rules: vec![
            DerivedRuleSpec {
                target_metric: String::from("exposure_score"),
                expression: String::from("credit_limit * 0.5"),
                enabled: true,
                maturity: axpoint_domain::enums::DesignMaturity::Confirmed,
            },
            DerivedRuleSpec {
                target_metric: String::from("dead_bonus"),
                expression: String::from("credit_limit * 0.1"),
                enabled: true,
                maturity: axpoint_domain::enums::DesignMaturity::Confirmed,
            },
        ],
        state_machine: Some(StateMachineSpec {
            state_property: String::from("lifecycle_state"),
            states: vec![
                String::from("OPEN"),
                String::from("APPROVED"),
                String::from("FROZEN"),
            ],
            initial_state: String::from("OPEN"),
            sim_protected_states: vec![String::from("FROZEN")],
            transitions: vec![
                StateTransitionSpec {
                    from_states: vec![String::from("OPEN")],
                    to_state: String::from("APPROVED"),
                    via_action: String::from("approve"),
                },
                StateTransitionSpec {
                    from_states: vec![String::from("APPROVED")],
                    to_state: String::from("FROZEN"),
                    via_action: String::from("freeze"),
                },
            ],
        }),
        authoritative_mappings: auth_mappings,
        actions: build_credit_account_actions(flow_slug),
        ..NodeTypeSpec::default()
    }
}

fn build_credit_account_actions(flow_slug: &str) -> Vec<ActionSpec> {
    vec![
        ActionSpec {
            name: String::from("approve"),
            display_name: String::from("Approve Account"),
            required_permission: String::from("FLOW_RUN"),
            side_effect_tier: ActionSideEffectTier::ExternalEffect,
            trigger_flow_slug: Some(String::from(flow_slug)),
            mutations: vec![MutationStepSpec {
                target: String::from("self.lifecycle_state"),
                expression: String::from("'APPROVED'"),
                filter: None,
            }],
            ..ActionSpec::default()
        },
        ActionSpec {
            name: String::from("freeze"),
            display_name: String::from("Freeze Account"),
            required_permission: String::from("FLOW_RUN"),
            side_effect_tier: ActionSideEffectTier::SelfOnly,
            mutations: vec![MutationStepSpec {
                target: String::from("self.lifecycle_state"),
                expression: String::from("'FROZEN'"),
                filter: None,
            }],
            ..ActionSpec::default()
        },
    ]
}

fn build_step43_schema_doc(erp_ds: &str, crm_ds: &str, flow_slug: &str) -> SchemaDoc {
    let mut erp_attrs = BTreeMap::new();
    erp_attrs.insert(
        String::from("lifecycle_state"),
        String::from("lifecycle_state"),
    );
    erp_attrs.insert(String::from("kyc_tier"), String::from("kyc_tier"));
    let mut erp_metrics = BTreeMap::new();
    erp_metrics.insert(String::from("credit_limit"), String::from("credit_limit"));

    let mut crm_attrs = BTreeMap::new();
    crm_attrs.insert(String::from("kyc_tier"), String::from("kyc_tier"));
    crm_attrs.insert(String::from("crm_note"), String::from("crm_note"));
    let mut crm_metrics = BTreeMap::new();
    crm_metrics.insert(String::from("credit_limit"), String::from("credit_limit"));

    SchemaDoc {
        node_types: vec![build_credit_account_node_type(flow_slug)],
        edge_types: Vec::new(),
        mappings: vec![
            MappingSpec {
                name: String::from("erp_master"),
                dataset: String::from(erp_ds),
                node_type: String::from("CreditAccount"),
                key_column: String::from("acct_id"),
                title: String::from("{title}"),
                attributes: erp_attrs,
                metrics: erp_metrics,
                authority_rank: 900,
                ..MappingSpec::default()
            },
            MappingSpec {
                name: String::from("crm_low_rank"),
                dataset: String::from(crm_ds),
                node_type: String::from("CreditAccount"),
                key_column: String::from("acct_id"),
                title: String::from("{title}"),
                attributes: crm_attrs,
                metrics: crm_metrics,
                authority_rank: 150,
                ..MappingSpec::default()
            },
        ],
    }
}

fn mock_account_lake_columns() -> Vec<QueryColumn> {
    let col = |name: &str, data_type: DataType| QueryColumn {
        name: String::from(name),
        data_type,
        pii_category: PiiCategory::None,
        masked: false,
    };
    vec![
        col("acct_id", DataType::String),
        col("title", DataType::String),
        col("lifecycle_state", DataType::String),
        col("kyc_tier", DataType::String),
        col("crm_note", DataType::String),
        col("credit_limit", DataType::Float64),
    ]
}

async fn verify_authority_rank_arbitration(
    store: &PgStore,
    tenant_id: &str,
    base_url: &str,
    token: &str,
    client: &reqwest::Client,
) -> TestResult {
    let mappings_page: serde_json::Value = client
        .get(format!("{base_url}/api/xblue/mappings"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mappings = mappings_page
        .get("items")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing mappings items array")?;
    let erp_id = mappings
        .iter()
        .find(|m| m.get("name").and_then(serde_json::Value::as_str) == Some("erp_master"))
        .and_then(|m| m.get("id"))
        .and_then(serde_json::Value::as_str)
        .ok_or("missing erp_master mapping")?
        .parse::<Uuid>()?;
    let crm_id = mappings
        .iter()
        .find(|m| m.get("name").and_then(serde_json::Value::as_str) == Some("crm_low_rank"))
        .and_then(|m| m.get("id"))
        .and_then(serde_json::Value::as_str)
        .ok_or("missing crm_low_rank mapping")?
        .parse::<Uuid>()?;

    let cols = mock_account_lake_columns();
    let erp_rows: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_value(
        serde_json::json!([
            {"acct_id": "ACC-01", "title": "Alpha Master", "lifecycle_state": "OPEN", "kyc_tier": "AAA", "credit_limit": 400.0},
            {"acct_id": "ACC-02", "title": "Beta Master", "lifecycle_state": "APPROVED", "kyc_tier": "AA", "credit_limit": 200.0}
        ]),
    )?;
    let erp_lake = MockLakePort {
        columns: cols.clone(),
        rows: erp_rows,
    };
    let erp_run = store
        .execute_mapping_materialize(
            tenant_id,
            Uuid::new_v4(),
            &MapMaterializeJobPayload {
                mapping_id: erp_id,
                mode: MappingMode::Full,
                schema_version: None,
            },
            &erp_lake,
        )
        .await?;
    assert_eq!(erp_run.skipped_lower_authority_fields, 0);

    let crm_rows: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_value(
        serde_json::json!([
            {"acct_id": "ACC-01", "title": "CRM Stale Title", "kyc_tier": "CCC", "crm_note": "lead_ok", "credit_limit": 25.0}
        ]),
    )?;
    let crm_lake = MockLakePort {
        columns: cols,
        rows: crm_rows,
    };
    let crm_run = store
        .execute_mapping_materialize(
            tenant_id,
            Uuid::new_v4(),
            &MapMaterializeJobPayload {
                mapping_id: crm_id,
                mode: MappingMode::Full,
                schema_version: None,
            },
            &crm_lake,
        )
        .await?;
    assert!(crm_run.skipped_lower_authority_fields >= 2);

    let obj: serde_json::Value = client
        .get(format!("{base_url}/api/xblue/objects/CreditAccount/ACC-01"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(
        obj.get("metrics")
            .and_then(|m| m.get("credit_limit"))
            .and_then(serde_json::Value::as_f64),
        Some(400.0)
    );
    assert_eq!(
        obj.get("attributes")
            .and_then(|a| a.get("kyc_tier"))
            .and_then(serde_json::Value::as_str),
        Some("AAA")
    );
    assert_eq!(
        obj.get("attributes")
            .and_then(|a| a.get("crm_note"))
            .and_then(serde_json::Value::as_str),
        Some("lead_ok")
    );
    Ok(())
}

async fn deploy_prod_sync_flow(
    base_url: &str,
    token: &str,
    flow_slug: &str,
    client: &reqwest::Client,
) -> TestResult {
    let created_flow: AxFlowDef = client
        .post(format!("{base_url}/api/axflow/flows"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "name": flow_slug,
            "slug": flow_slug,
            "nodes": [
                {
                    "id": "sync_agg",
                    "kind": "AGG_TRIGGER",
                    "label": "Sync Agg",
                    "config": {}
                }
            ],
            "edges": [],
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let ver: FlowVersionRecord = client
        .post(format!(
            "{base_url}/api/axflow/flows/{}/versions",
            created_flow.id
        ))
        .bearer_auth(token)
        .json(&serde_json::json!({ "note": "v1" }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let _dep: serde_json::Value = client
        .post(format!(
            "{base_url}/api/axflow/flows/{}/deploy",
            created_flow.id
        ))
        .bearer_auth(token)
        .json(&serde_json::json!({ "environment": "PROD", "version": ver.version }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(())
}

async fn verify_state_machine_and_action_sync(
    base_url: &str,
    token: &str,
    flow_slug: &str,
    client: &reqwest::Client,
) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    tokio::time::sleep(Duration::from_millis(30)).await;
    let t_before_approve = Utc::now();
    tokio::time::sleep(Duration::from_millis(30)).await;

    let illegal_res = client
        .post(format!(
            "{base_url}/api/xblue/objects/CreditAccount/ACC-01/actions/freeze"
        ))
        .bearer_auth(token)
        .json(&serde_json::json!({ "idempotency_key": "illegal_freeze_1", "inputs": {} }))
        .send()
        .await?;
    assert_eq!(illegal_res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let illegal_body: serde_json::Value = illegal_res.json().await?;
    assert_eq!(
        illegal_body
            .get("error_code")
            .and_then(serde_json::Value::as_str),
        Some("INVALID_STATE_TRANSITION")
    );

    let approve_res: serde_json::Value = client
        .post(format!(
            "{base_url}/api/xblue/objects/CreditAccount/ACC-01/actions/approve"
        ))
        .bearer_auth(token)
        .json(&serde_json::json!({ "idempotency_key": "approve_acc01_1", "inputs": {} }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let action_log_id = approve_res
        .get("action_log_id")
        .and_then(serde_json::Value::as_i64)
        .ok_or("missing action_log_id")?;

    let failed_sync: ActionLogRecord = client
        .post(format!(
            "{base_url}/api/axflow/actions/{action_log_id}/retry-sync"
        ))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(failed_sync.sync_status, ActionSyncStatus::ExtSyncFailed);
    assert!(failed_sync.sync_error.is_some());

    deploy_prod_sync_flow(base_url, token, flow_slug, client).await?;

    let retried: ActionLogRecord = client
        .post(format!(
            "{base_url}/api/axflow/actions/{action_log_id}/retry-sync"
        ))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(retried.sync_flow_run_id.is_some());
    assert!(retried.sync_error.is_none());

    let mut reached_synced = retried.sync_status == ActionSyncStatus::Synced;
    for _ in 0..40 {
        if reached_synced {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        let actions_page: PaginatedList<ActionLogRecord> = client
            .get(format!("{base_url}/api/axflow/actions?limit=20"))
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if let Some(found) = actions_page.items.iter().find(|a| a.id == action_log_id)
            && found.sync_status == ActionSyncStatus::Synced
        {
            reached_synced = true;
            break;
        }
    }
    assert!(
        reached_synced,
        "expected action_log {action_log_id} to reach SYNCED"
    );

    Ok(t_before_approve)
}

async fn verify_asof_queries_and_sandbox(
    base_url: &str,
    token: &str,
    t_before_approve: DateTime<Utc>,
    client: &reqwest::Client,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let as_of_q = t_before_approve.to_rfc3339();
    let hist_objs: DomainObjectListResponse = client
        .get(format!("{base_url}/api/xblue/objects/CreditAccount"))
        .query(&[("as_of", as_of_q.as_str())])
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let hist_acc01 = hist_objs
        .items
        .iter()
        .find(|i| i.node_key == "ACC-01")
        .ok_or("ACC-01 missing in historical as_of response")?;
    assert_eq!(
        hist_acc01
            .attributes
            .get("lifecycle_state")
            .and_then(serde_json::Value::as_str),
        Some("OPEN")
    );

    let hist_nodes: axpoint_domain::graph::NodeListResponse = client
        .get(format!("{base_url}/api/xblue/nodes"))
        .query(&[
            ("type_name", "CreditAccount"),
            ("limit", "20"),
            ("as_of", as_of_q.as_str()),
        ])
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let hist_node_acc01 = hist_nodes
        .items
        .iter()
        .find(|n| n.node_key == "ACC-01")
        .ok_or("ACC-01 missing in historical /api/xblue/nodes?as_of=")?;
    assert_eq!(
        hist_node_acc01
            .properties
            .get("lifecycle_state")
            .and_then(serde_json::Value::as_str),
        Some("OPEN")
    );

    let hist_sb: AxSandboxRecord = client
        .post(format!("{base_url}/api/axsim/sandboxes"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "name": "hist_asof_sb",
            "scope": { "type_names": ["CreditAccount"] },
            "as_of": as_of_q,
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(hist_sb.as_of_ts.is_some());
    assert_ne!(hist_sb.base_schema_hash, "");
    assert!(!hist_sb.schema_drifted);
    Ok(hist_acc01.id)
}

async fn freeze_account_node(
    base_url: &str,
    token: &str,
    node_key: &str,
    client: &reqwest::Client,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let frz_resp: serde_json::Value = client
        .post(format!(
            "{base_url}/api/xblue/objects/CreditAccount/{node_key}/actions/freeze"
        ))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "idempotency_key": format!("freeze_{node_key}_1"),
            "inputs": {},
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let id = frz_resp
        .get("node")
        .and_then(|n| n.get("id"))
        .and_then(serde_json::Value::as_str)
        .ok_or("missing frozen node id")?
        .parse::<Uuid>()?;
    Ok(id)
}

async fn verify_asof_and_partial_merge(
    base_url: &str,
    token: &str,
    t_before_approve: DateTime<Utc>,
    client: &reqwest::Client,
) -> TestResult {
    let acc01_id =
        verify_asof_queries_and_sandbox(base_url, token, t_before_approve, client).await?;
    let acc02_id = freeze_account_node(base_url, token, "ACC-02", client).await?;

    let live_sb: AxSandboxRecord = client
        .post(format!("{base_url}/api/axsim/sandboxes"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "name": "live_merge_sb",
            "scope": { "type_names": ["CreditAccount"] },
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let sc: serde_json::Value = client
        .post(format!(
            "{base_url}/api/axsim/sandboxes/{}/scenarios",
            live_sb.id
        ))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "name": "adjust_limits",
            "actions": [
                { "target_node_id": acc01_id, "metric_key": "credit_limit", "mode": "ABSOLUTE", "value": 900.0 },
                { "target_node_id": acc02_id, "metric_key": "credit_limit", "mode": "ABSOLUTE", "value": 950.0 }
            ]
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let sc_id = sc
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing scenario id")?;

    let blocked_res = client
        .post(format!("{base_url}/api/axsim/scenarios/{sc_id}/decisions"))
        .bearer_auth(token)
        .json(&serde_json::json!({ "title": "blocked_by_frozen" }))
        .send()
        .await?;
    assert_eq!(blocked_res.status(), StatusCode::CONFLICT);
    let blocked_json: serde_json::Value = blocked_res.json().await?;
    assert_eq!(
        blocked_json
            .get("error_code")
            .and_then(serde_json::Value::as_str),
        Some("SEMANTIC_STATE_CONFLICT")
    );

    let partial_dec: serde_json::Value = client
        .post(format!("{base_url}/api/axsim/scenarios/{sc_id}/decisions"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "title": "partial_merge_acc01",
            "selected_node_ids": [acc01_id],
            "selected_metrics": ["credit_limit"],
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(
        partial_dec
            .get("changes")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let approval_id = partial_dec
        .get("approval_id")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing approval_id")?;
    let _approved: serde_json::Value = client
        .post(format!(
            "{base_url}/api/axflow/approvals/{approval_id}/decide"
        ))
        .bearer_auth(token)
        .json(&serde_json::json!({ "decision": ApprovalDecision::Approve }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(())
}

async fn verify_ablation_4grid_and_repro(
    base_url: &str,
    token: &str,
    client: &reqwest::Client,
) -> TestResult {
    let report_violated: AblationRunRecord = client
        .post(format!(
            "{base_url}/api/xblue/subgraphs/main/ablation-verify"
        ))
        .bearer_auth(token)
        .json(&AblationVerifyRequest {
            draft_id: None,
            cases: vec![
                AblationCaseSpec {
                    case_name: String::from("active_exposure"),
                    mutation_kind: AblationMutationKind::DropRule,
                    target_type: String::from("CreditAccount"),
                    target_member: Some(String::from("exposure_score")),
                    expected_changed_metric: String::from("exposure_score"),
                },
                AblationCaseSpec {
                    case_name: String::from("fake_unused_rule"),
                    mutation_kind: AblationMutationKind::DropRule,
                    target_type: String::from("CreditAccount"),
                    target_member: Some(String::from("dead_bonus")),
                    expected_changed_metric: String::from("exposure_score"),
                },
            ],
            holdout_assertions: vec![
                HoldoutAssertionSpec {
                    type_name: String::from("CreditAccount"),
                    node_key: String::from("ACC-01"),
                    metric: String::from("exposure_score"),
                    threshold: 150.0,
                    expected_positive: true,
                },
                HoldoutAssertionSpec {
                    type_name: String::from("CreditAccount"),
                    node_key: String::from("ACC-02"),
                    metric: String::from("exposure_score"),
                    threshold: 50.0,
                    expected_positive: false,
                },
                HoldoutAssertionSpec {
                    type_name: String::from("CreditAccount"),
                    node_key: String::from("ACC-02"),
                    metric: String::from("exposure_score"),
                    threshold: 999.0,
                    expected_positive: true,
                },
                HoldoutAssertionSpec {
                    type_name: String::from("CreditAccount"),
                    node_key: String::from("ACC-MISSING"),
                    metric: String::from("exposure_score"),
                    threshold: 100.0,
                    expected_positive: true,
                },
            ],
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(
        report_violated.status,
        AblationRunStatus::AblationInvariantViolated
    );
    assert_eq!(
        report_violated.repro_hash_run1,
        report_violated.repro_hash_run2
    );
    assert_eq!(report_violated.true_positives, 1);
    assert_eq!(report_violated.false_positives, 1);
    assert_eq!(report_violated.false_negatives, 1);
    assert_eq!(report_violated.abstentions, 1);
    Ok(())
}

async fn verify_impact_scan_and_ablation(
    owner_pool: &PgPool,
    tenant_id: &str,
    base_url: &str,
    token: &str,
    base_doc: &SchemaDoc,
    client: &reqwest::Client,
) -> TestResult {
    verify_ablation_4grid_and_repro(base_url, token, client).await?;

    sqlx::query(
        "INSERT INTO an_saved_queries (tenant_id, name, kind, spec)
         VALUES ($1, 'q_credit_exposure', 'SQL', $2)",
    )
    .bind(tenant_id)
    .bind(serde_json::json!({ "sql": "SELECT kyc_tier FROM CreditAccount" }))
    .execute(owner_pool)
    .await?;

    let mut breaking_doc = base_doc.clone();
    if let Some(nt) = breaking_doc.node_types.first_mut() {
        nt.properties.retain(|p| p.name != "kyc_tier");
        nt.authoritative_mappings.remove("kyc_tier");
    }
    for m in &mut breaking_doc.mappings {
        m.attributes.remove("kyc_tier");
    }
    let b_draft: serde_json::Value = client
        .post(format!("{base_url}/api/xblue/drafts"))
        .bearer_auth(token)
        .json(&serde_json::json!({ "title": "drop_kyc_tier", "schema_doc": breaking_doc }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let b_draft_id = b_draft
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing breaking draft id")?;

    let impact: SchemaImpactReport = client
        .post(format!("{base_url}/api/xblue/subgraphs/main/impact-scan"))
        .bearer_auth(token)
        .json(&serde_json::json!({ "draft_id": b_draft_id }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(impact.has_breaking_impacts);
    assert_ne!(impact.impacted_assets.len(), 0);

    let pub_blocked = client
        .post(format!("{base_url}/api/xblue/drafts/{b_draft_id}/publish"))
        .bearer_auth(token)
        .json(&serde_json::json!({ "change_summary": "unforced breaking", "force": false }))
        .send()
        .await?;
    assert_eq!(pub_blocked.status(), StatusCode::CONFLICT);
    let pub_err: serde_json::Value = pub_blocked.json().await?;
    assert_eq!(
        pub_err
            .get("error_code")
            .and_then(serde_json::Value::as_str),
        Some("SCHEMA_BREAKING_CHANGE")
    );
    Ok(())
}

#[tokio::test]
async fn step43_end_to_end_state_truth_bitemporal_sim_and_ablation() -> TestResult {
    let Some((app_url, app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };

    let tenant_id = unique_tenant("t_step43_e2e");
    let token = provision_full_admin_token(&owner_pool, &tenant_id).await?;
    let _erp_ds_id = seed_dummy_dataset(&owner_pool, &tenant_id, "erp_accounts").await?;
    let _crm_ds_id = seed_dummy_dataset(&owner_pool, &tenant_id, "crm_accounts").await?;
    let store = PgStore::new(app_pool.clone());
    let env = spawn_test_server(&app_url).await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;

    let flow_slug = "erp-credit-sync";
    let schema_doc = build_step43_schema_doc("erp_accounts", "crm_accounts", flow_slug);
    let draft_resp: serde_json::Value = client
        .post(format!("{}/api/xblue/drafts", env.base_url))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "title": "step43_v1", "schema_doc": schema_doc }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let draft_id = draft_resp
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing draft id")?;
    let pub_raw = client
        .post(format!(
            "{}/api/xblue/drafts/{draft_id}/publish",
            env.base_url
        ))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "change_summary": "initial v1", "force": true }))
        .send()
        .await?;
    if !pub_raw.status().is_success() {
        return Err(format!(
            "publish v1 failed ({}): {}",
            pub_raw.status(),
            pub_raw.text().await?
        )
        .into());
    }

    verify_authority_rank_arbitration(&store, &tenant_id, &env.base_url, &token, &client).await?;
    let t_before_approve =
        verify_state_machine_and_action_sync(&env.base_url, &token, flow_slug, &client).await?;
    verify_asof_and_partial_merge(&env.base_url, &token, t_before_approve, &client).await?;
    verify_impact_scan_and_ablation(
        &owner_pool,
        &tenant_id,
        &env.base_url,
        &token,
        &schema_doc,
        &client,
    )
    .await?;

    let row_cnt: i64 =
        sqlx::query_scalar("SELECT count(*) FROM xb_node_history WHERE tenant_id = $1")
            .bind(&tenant_id)
            .fetch_one(&owner_pool)
            .await?;
    assert!(row_cnt >= 3);

    Ok(())
}

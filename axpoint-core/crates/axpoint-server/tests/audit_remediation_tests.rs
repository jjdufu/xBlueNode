//! Black-box regression tests for Milestone M1 audit remediations (`#7`, `#8`, `#10`, `#22`).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axpoint_agent::publish::{CapabilityPublisher, PublishedInvokeOutcome};
use axpoint_analytics::{AnalyticsConfig, SessionPool};
use axpoint_db::PgStore;
use axpoint_domain::AppError;
use axpoint_domain::FusedHit;
use axpoint_domain::agent::{
    AgentSpec, CreateAgentRequest, CreateEndpointRequest, NewConversationInput,
};
use axpoint_domain::analytics::{
    AnalyticsPrincipal, CreateMetricRequest, MaterializeRequest, MetricDef, MetricQuery,
    MetricQueryResult, QueryColumn, QueryResult, SavedQuery,
};
use axpoint_domain::axhub::{
    CatalogSearchHit, ColumnMeta, CommitStagingRequest, ConnectionTestResult, CreateDatasetRequest,
    CreateGlossaryTermRequest, CreateQualityRuleRequest, CreateWebhookRequest, Dataset,
    DatasetListQuery, DiscoveredObject, GlossaryTerm, LakeMaintenanceRequest,
    LakeMaintenanceResult, LakePreviewRequest, LakeSnapshotInfo, LineageEdge, NewUploadInput,
    PaginatedList, PreviewResponse, QualityRule, ResolvedWebhook, ScheduledDataset, SchemaPolicy,
    SealedCredential, SidecarConnectorRequest, SidecarPreviewRequest, SidecarSyncRequest,
    SidecarSyncResult, SyncDatasetResponse, SyncJob, UnifiedParseResponse, UpdateColumnMetaRequest,
    UpdateDatasetRequest, UploadRecord, WebhookBufferItem, WebhookConfig,
};
use axpoint_domain::enums::{
    ConversationChannel, ConversationStatus, DataType, EndpointKind, Environment, ExportFormat,
    JobKind, JobStatus, MaskRule, Permission, PiiCategory, RollupGrain, RunStatus, SourceKind,
    SyncMode, TokenKind, TokenProfile, TriggerType,
};
use axpoint_domain::export::{
    CreateExportJobParams, ExportOptions, ExportSource, RenderChartRequest, SidecarExportRequest,
    SidecarExportResponse,
};
use axpoint_domain::flow::{
    ActionListQuery, ActionLogRecord, ApprovalListQuery, ApprovalRecord, DecideApprovalParams,
    DeployFlowRequest, EventFlowItem, FlowDeploymentRecord, FlowListQuery, FlowVersionRecord,
    FlowVersionsListResponse, NewActionLogInput, NewApprovalInput, ProgressionPlannerFn,
    PublishFlowVersionRequest, ResolvedFlowHook, RunListQuery, RunRecord, ScheduledFlowItem,
    StartRunParams, StepMutation, StepRecord, TriggerCfg, UpdateAxFlowRequest,
};
use axpoint_domain::guard::{
    PiiAnalyzeRequest, PiiAnalyzeResponse, PiiAnonymizeRequest, PiiAnonymizeResponse,
};
use axpoint_domain::platform::{BoxFuture, JobHandler, LeasedJob};
use axpoint_domain::ports::{
    AgentCapabilityPort, AgentRepository as _, AnalyticsRepository as _, DatasetRepository,
    FlowRepository, SidecarPort, ViewRepository as _,
};
use axpoint_domain::studio::NodeTypeSpec;
use axpoint_domain::topology::{AxFlowDef, CreateAxFlowRequest};
use axpoint_domain::view::{CanvasConfig, CreateDashboardRequest, DashboardTheme};
use axpoint_flow::{FlowCronScheduler, parse_timezone_offset};
use axpoint_llm::LlmConfig;
use axpoint_llm::router::{LlmRouter, preview_egress_filter_with_key};
use axpoint_security::cedar_authz::CedarAuthorizer;
use axpoint_security::masking::{MaskKeyRing, apply_mask_rule};
use axpoint_security::{AuditWriter, AuthPrincipal};
use axpoint_server::view::cache::ViewCache;
use axpoint_server::view::export::ExportJobHandler;
use chrono::{DateTime, TimeZone as _, Utc};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DEFAULT_APP_URL: &str = "postgres://axpoint_app:axpoint_app_secret@127.0.0.1:5432/xbluenode";
const DEFAULT_OWNER_URL: &str = "postgres://axpoint:axpoint_secret@127.0.0.1:5432/xbluenode";

async fn test_pools() -> Result<Option<(PgPool, PgPool)>, Box<dyn std::error::Error>> {
    let require_db = std::env::var("AXPOINT_REQUIRE_DB_TESTS")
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
        .acquire_timeout(std::time::Duration::from_secs(if require_db {
            30
        } else {
            2
        }))
        .connect(&app_url)
        .await
    {
        Ok(pool) => pool,
        Err(err) if require_db => return Err(Box::new(err)),
        Err(_) => return Ok(None),
    };
    let owner_pool = match PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(std::time::Duration::from_secs(if require_db {
            30
        } else {
            2
        }))
        .connect(&owner_url)
        .await
    {
        Ok(pool) => pool,
        Err(err) if require_db => return Err(Box::new(err)),
        Err(_) => return Ok(None),
    };

    Ok(Some((app_pool, owner_pool)))
}

fn unique_tenant(prefix: &str) -> String {
    let short: String = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(10)
        .collect();
    format!("{prefix}_{short}")
}

fn make_principal(
    tenant_id: &str,
    user_id: Uuid,
    roles: Vec<&str>,
    permissions: BTreeSet<Permission>,
) -> AuthPrincipal {
    AuthPrincipal {
        user_id,
        tenant_id: String::from(tenant_id),
        username: String::from("audit_tester"),
        dept_id: String::from("default"),
        roles: roles.into_iter().map(String::from).collect(),
        permissions,
        token_kind: TokenKind::Access,
        token_profile: TokenProfile::General,
        web_base_url: None,
    }
}

#[test]
fn mask_key_ring_rejects_missing_or_invalid_in_production_and_wires_egress() -> TestResult {
    // #7: Production mode must reject missing/blank/malformed AXPOINT_MASK_KEYS without dev_default().
    let err_missing = MaskKeyRing::from_env_with_mode("production", None);
    assert!(matches!(err_missing, Err(AppError::Config(_))));

    let err_blank = MaskKeyRing::from_env_with_mode("production", Some("   "));
    assert!(matches!(err_blank, Err(AppError::Config(_))));

    let err_malformed = MaskKeyRing::from_env_with_mode("production", Some("1:not-valid-base64"));
    assert!(matches!(err_malformed, Err(AppError::Config(_))));

    let dev_ring = MaskKeyRing::from_env_with_mode("development", None)?;

    let mut key_map = BTreeMap::new();
    key_map.insert(1_i16, [0x7A_u8; 32]);
    let prod_ring = MaskKeyRing::from_keys(key_map)?;

    let preview_prod = preview_egress_filter_with_key("联系 13812345678", "t_audit", &prod_ring);
    assert!(!preview_prod.masked.contains("13812345678"));
    assert!(!preview_prod.outbound.contains("13812345678"));
    assert_eq!(preview_prod.outbound, "联系 ⟨PHONE_1⟩");
    assert_eq!(preview_prod.restored, "联系 13812345678");

    let prod_key = prod_ring.tenant_key("t_audit");
    let dev_key = dev_ring.tenant_key("t_audit");
    assert_ne!(prod_key, dev_key);
    assert_ne!(
        apply_mask_rule(MaskRule::HmacHash, "13812345678", &prod_key),
        apply_mask_rule(MaskRule::HmacHash, "13812345678", &dev_key),
    );

    // Ensure LlmRouter::with_mask_keys accepts explicit startup MaskKeyRing cleanly.
    let _router = LlmRouter::new(LlmConfig {
        api_base: String::from("http://127.0.0.1:9"),
        api_key: String::from("test-key"),
        model: String::from("qwen-max"),
    })
    .with_mask_keys(Arc::new(prod_ring));

    Ok(())
}

struct MockCronStore {
    scheduled: Vec<ScheduledFlowItem>,
    fail_next_start: Mutex<bool>,
    started_calls: Mutex<Vec<(Uuid, Option<String>)>>,
}

impl MockCronStore {
    fn new(scheduled: Vec<ScheduledFlowItem>, fail_first: bool) -> Self {
        Self {
            scheduled,
            fail_next_start: Mutex::new(fail_first),
            started_calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(Uuid, Option<String>)> {
        self.started_calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl DatasetRepository for MockCronStore {
    fn list_datasets(
        &self,
        _tenant_id: &str,
        _query: DatasetListQuery,
    ) -> impl Future<Output = Result<PaginatedList<Dataset>, AppError>> + Send {
        std::future::ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }
    fn get_dataset(
        &self,
        _tenant_id: &str,
        _id: Uuid,
    ) -> impl Future<Output = Result<Option<Dataset>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn get_dataset_by_name(
        &self,
        _tenant_id: &str,
        _name: &str,
    ) -> impl Future<Output = Result<Option<Dataset>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn create_dataset(
        &self,
        _tenant_id: &str,
        _owner_user_id: Option<Uuid>,
        _req: CreateDatasetRequest,
    ) -> impl Future<Output = Result<Dataset, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn update_dataset(
        &self,
        _tenant_id: &str,
        _id: Uuid,
        _req: UpdateDatasetRequest,
    ) -> impl Future<Output = Result<Option<Dataset>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn delete_dataset(
        &self,
        _tenant_id: &str,
        _id: Uuid,
    ) -> impl Future<Output = Result<Option<Dataset>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn enqueue_sync_job(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
    ) -> impl Future<Output = Result<SyncDatasetResponse, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn start_sync_execution(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
        _job_id: Uuid,
    ) -> impl Future<Output = Result<SyncJob, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn complete_sync_execution(
        &self,
        _tenant_id: &str,
        _sync_job_id: Uuid,
        _dataset_id: Uuid,
        _result: &SidecarSyncResult,
    ) -> impl Future<Output = Result<(), AppError>> + Send {
        std::future::ready(Ok(()))
    }
    fn fail_sync_execution(
        &self,
        _tenant_id: &str,
        _sync_job_id: Uuid,
        _dataset_id: Uuid,
        _error_code: &str,
        _error_message: &str,
        _terminal: bool,
    ) -> impl Future<Output = Result<(), AppError>> + Send {
        std::future::ready(Ok(()))
    }
    fn list_sync_jobs(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
        _limit: u32,
        _cursor: Option<&str>,
    ) -> impl Future<Output = Result<PaginatedList<SyncJob>, AppError>> + Send {
        std::future::ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }
    fn get_stream_offsets(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
    ) -> impl Future<Output = Result<BTreeMap<String, String>, AppError>> + Send {
        std::future::ready(Ok(BTreeMap::new()))
    }
    fn list_columns(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
    ) -> impl Future<Output = Result<Vec<ColumnMeta>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn update_column_meta(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
        _column_name: &str,
        _req: UpdateColumnMetaRequest,
    ) -> impl Future<Output = Result<Option<ColumnMeta>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn list_quality_rules(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
    ) -> impl Future<Output = Result<Vec<QualityRule>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn create_quality_rule(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
        _req: CreateQualityRuleRequest,
    ) -> impl Future<Output = Result<QualityRule, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn delete_quality_rule(
        &self,
        _tenant_id: &str,
        _rule_id: Uuid,
    ) -> impl Future<Output = Result<bool, AppError>> + Send {
        std::future::ready(Ok(false))
    }
    fn find_committed_upload_by_sha(
        &self,
        _tenant_id: &str,
        _sha256: &str,
    ) -> impl Future<Output = Result<Option<UploadRecord>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn create_upload(
        &self,
        _tenant_id: &str,
        _input: NewUploadInput,
    ) -> impl Future<Output = Result<UploadRecord, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn get_upload(
        &self,
        _tenant_id: &str,
        _id: Uuid,
    ) -> impl Future<Output = Result<Option<UploadRecord>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn complete_upload(
        &self,
        _tenant_id: &str,
        _upload_id: Uuid,
        _parse_id: Uuid,
        _doc_id: Option<Uuid>,
        _dataset_ids: &[Uuid],
    ) -> impl Future<Output = Result<(), AppError>> + Send {
        std::future::ready(Ok(()))
    }
    fn fail_upload(
        &self,
        _tenant_id: &str,
        _upload_id: Uuid,
        _error_code: &str,
    ) -> impl Future<Output = Result<(), AppError>> + Send {
        std::future::ready(Ok(()))
    }
    fn create_webhook(
        &self,
        _tenant_id: &str,
        _owner_user_id: Option<Uuid>,
        _req: &CreateWebhookRequest,
        _credential: SealedCredential,
    ) -> impl Future<Output = Result<(WebhookConfig, Dataset), AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn list_webhooks(
        &self,
        _tenant_id: &str,
    ) -> impl Future<Output = Result<Vec<WebhookConfig>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn delete_webhook(
        &self,
        _tenant_id: &str,
        _id: Uuid,
    ) -> impl Future<Output = Result<bool, AppError>> + Send {
        std::future::ready(Ok(false))
    }
    fn resolve_webhook(
        &self,
        _tenant_id: &str,
        _slug: &str,
    ) -> impl Future<Output = Result<Option<ResolvedWebhook>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn get_webhook_by_dataset(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
    ) -> impl Future<Output = Result<Option<WebhookConfig>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn ingest_webhook_event(
        &self,
        _tenant_id: &str,
        _webhook_id: Uuid,
        _delivery_id: &str,
        _payload: serde_json::Value,
    ) -> impl Future<Output = Result<bool, AppError>> + Send {
        std::future::ready(Ok(false))
    }
    fn list_pending_webhook_events(
        &self,
        _tenant_id: &str,
        _webhook_id: Uuid,
        _limit: u32,
    ) -> impl Future<Output = Result<Vec<WebhookBufferItem>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn mark_webhook_events_flushed(
        &self,
        _tenant_id: &str,
        _ids: &[i64],
    ) -> impl Future<Output = Result<(), AppError>> + Send {
        std::future::ready(Ok(()))
    }
    fn upsert_lineage(
        &self,
        _tenant_id: &str,
        _src_kind: &str,
        _src_id: &str,
        _dst_kind: &str,
        _dst_id: &str,
        _via: &str,
    ) -> impl Future<Output = Result<(), AppError>> + Send {
        std::future::ready(Ok(()))
    }
    fn get_dataset_lineage(
        &self,
        _tenant_id: &str,
        _dataset_id: Uuid,
        _depth: u32,
    ) -> impl Future<Output = Result<Vec<LineageEdge>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn search_catalog(
        &self,
        _tenant_id: &str,
        _query: &str,
        _limit: u32,
    ) -> impl Future<Output = Result<PaginatedList<CatalogSearchHit>, AppError>> + Send {
        std::future::ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }
    fn list_glossary(
        &self,
        _tenant_id: &str,
    ) -> impl Future<Output = Result<Vec<GlossaryTerm>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn create_glossary_term(
        &self,
        _tenant_id: &str,
        _req: CreateGlossaryTermRequest,
    ) -> impl Future<Output = Result<GlossaryTerm, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn delete_glossary_term(
        &self,
        _tenant_id: &str,
        _id: Uuid,
    ) -> impl Future<Output = Result<bool, AppError>> + Send {
        std::future::ready(Ok(false))
    }
    fn list_scheduled_datasets(
        &self,
    ) -> impl Future<Output = Result<Vec<ScheduledDataset>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn get_tenant_timezone(
        &self,
        _tenant_id: &str,
    ) -> impl Future<Output = Result<String, AppError>> + Send {
        std::future::ready(Ok(String::from("UTC")))
    }
    fn get_lake_snapshot_keep_days(
        &self,
        _tenant_id: &str,
    ) -> impl Future<Output = Result<i32, AppError>> + Send {
        std::future::ready(Ok(30))
    }
}

impl FlowRepository for MockCronStore {
    fn list_flows(
        &self,
        _tenant_id: &str,
        _query: FlowListQuery,
    ) -> impl Future<Output = Result<PaginatedList<AxFlowDef>, AppError>> + Send {
        std::future::ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }
    fn get_flow(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
    ) -> impl Future<Output = Result<Option<AxFlowDef>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn create_flow(
        &self,
        _tenant_id: &str,
        _created_by: Option<Uuid>,
        _req: CreateAxFlowRequest,
    ) -> impl Future<Output = Result<AxFlowDef, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn update_flow(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
        _req: UpdateAxFlowRequest,
    ) -> impl Future<Output = Result<Option<AxFlowDef>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn delete_flow(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
    ) -> impl Future<Output = Result<bool, AppError>> + Send {
        std::future::ready(Ok(false))
    }
    fn publish_flow_version(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
        _published_by: Option<Uuid>,
        _req: PublishFlowVersionRequest,
    ) -> impl Future<Output = Result<FlowVersionRecord, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn list_flow_versions(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
    ) -> impl Future<Output = Result<FlowVersionsListResponse, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn get_flow_version(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
        _version: i32,
    ) -> impl Future<Output = Result<Option<FlowVersionRecord>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn deploy_flow(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
        _deployed_by: Option<Uuid>,
        _req: DeployFlowRequest,
    ) -> impl Future<Output = Result<FlowDeploymentRecord, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn get_flow_deployment(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
        _environment: Environment,
    ) -> impl Future<Output = Result<Option<FlowDeploymentRecord>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn start_flow_run(
        &self,
        _tenant_id: &str,
        params: StartRunParams,
    ) -> impl Future<Output = Result<(RunRecord, bool), AppError>> + Send {
        let should_fail = {
            let mut guard = self
                .fail_next_start
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cur = *guard;
            *guard = false;
            cur
        };
        if should_fail {
            return std::future::ready(Err(AppError::Database(String::from("transient db err"))));
        }
        self.started_calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((params.flow_id, params.idempotency_key.clone()));
        let now = Utc::now();
        std::future::ready(Ok((
            RunRecord {
                id: Uuid::new_v4(),
                flow_id: params.flow_id,
                version: params.explicit_version.unwrap_or(1),
                environment: params.environment,
                status: RunStatus::Running,
                outputs: serde_json::json!({}),
                trigger_source: params.trigger_source,
                trigger_payload: params.trigger_payload,
                idempotency_key: params.idempotency_key,
                started_by: params.started_by,
                started_at: Some(now),
                finished_at: None,
                error_message: None,
                created_at: now,
            },
            false,
        )))
    }
    fn get_flow_run(
        &self,
        _tenant_id: &str,
        _run_id: Uuid,
    ) -> impl Future<Output = Result<Option<RunRecord>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn list_flow_runs(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
        _query: RunListQuery,
    ) -> impl Future<Output = Result<PaginatedList<RunRecord>, AppError>> + Send {
        std::future::ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }
    fn list_run_steps(
        &self,
        _tenant_id: &str,
        _run_id: Uuid,
    ) -> impl Future<Output = Result<Vec<StepRecord>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn list_latest_run_steps(
        &self,
        _tenant_id: &str,
        _run_id: Uuid,
    ) -> impl Future<Output = Result<Vec<StepRecord>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn mark_step_running(
        &self,
        _tenant_id: &str,
        _run_id: Uuid,
        _node_id: &str,
        _attempt: i32,
        _job_id: Option<Uuid>,
        _rendered_input: &serde_json::Value,
    ) -> impl Future<Output = Result<StepRecord, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn find_cached_step_output(
        &self,
        _tenant_id: &str,
        _run_id: Uuid,
        _node_id: &str,
        _rendered_input: &serde_json::Value,
    ) -> impl Future<Output = Result<Option<serde_json::Value>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn apply_step_mutation_and_progress(
        &self,
        _tenant_id: &str,
        _run_id: Uuid,
        _mutation: StepMutation,
        _planner: ProgressionPlannerFn<'_>,
    ) -> impl Future<Output = Result<RunRecord, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn cancel_flow_run(
        &self,
        _tenant_id: &str,
        _run_id: Uuid,
    ) -> impl Future<Output = Result<RunRecord, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn retry_flow_run(
        &self,
        _tenant_id: &str,
        _run_id: Uuid,
    ) -> impl Future<Output = Result<RunRecord, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn create_or_get_approval(
        &self,
        _tenant_id: &str,
        _input: NewApprovalInput,
    ) -> impl Future<Output = Result<ApprovalRecord, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn get_approval(
        &self,
        _tenant_id: &str,
        _approval_id: Uuid,
    ) -> impl Future<Output = Result<Option<ApprovalRecord>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn list_approvals(
        &self,
        _tenant_id: &str,
        _viewer_user_id: Uuid,
        _viewer_roles: &[String],
        _query: ApprovalListQuery,
    ) -> impl Future<Output = Result<PaginatedList<ApprovalRecord>, AppError>> + Send {
        std::future::ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }
    fn decide_approval(
        &self,
        _tenant_id: &str,
        _params: DecideApprovalParams,
    ) -> impl Future<Output = Result<ApprovalRecord, AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn expire_overdue_approvals(
        &self,
        _tenant_id: &str,
    ) -> impl Future<Output = Result<u64, AppError>> + Send {
        std::future::ready(Ok(0))
    }
    fn record_action_log(
        &self,
        _tenant_id: &str,
        _input: NewActionLogInput,
    ) -> impl Future<Output = Result<(ActionLogRecord, bool), AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn get_action_log_by_key(
        &self,
        _tenant_id: &str,
        _idempotency_key: &str,
    ) -> impl Future<Output = Result<Option<ActionLogRecord>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn list_action_logs(
        &self,
        _tenant_id: &str,
        _query: ActionListQuery,
    ) -> impl Future<Output = Result<PaginatedList<ActionLogRecord>, AppError>> + Send {
        std::future::ready(Ok(PaginatedList {
            items: Vec::new(),
            next_cursor: None,
        }))
    }
    fn upsert_flow_hook(
        &self,
        _tenant_id: &str,
        _flow_id: Uuid,
        _credential_id: Uuid,
    ) -> impl Future<Output = Result<(Uuid, DateTime<Utc>), AppError>> + Send {
        std::future::ready(Err(AppError::Unsupported("STUB")))
    }
    fn resolve_flow_hook(
        &self,
        _tenant_id: &str,
        _slug: &str,
    ) -> impl Future<Output = Result<Option<ResolvedFlowHook>, AppError>> + Send {
        std::future::ready(Ok(None))
    }
    fn list_scheduled_flows(
        &self,
    ) -> impl Future<Output = Result<Vec<ScheduledFlowItem>, AppError>> + Send {
        std::future::ready(Ok(self.scheduled.clone()))
    }
    fn list_event_flows(
        &self,
        _topic: &str,
    ) -> impl Future<Output = Result<Vec<EventFlowItem>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
    fn list_active_tenants(&self) -> impl Future<Output = Result<Vec<String>, AppError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
}

#[tokio::test]
async fn flow_cron_scheduler_skips_invalid_tz_and_defers_last_checked_on_failure() -> TestResult {
    // #22: parse_timezone_offset rejects invalid/unknown timezones cleanly.
    assert!(parse_timezone_offset("Mars/Olympus_Mons").is_err());
    assert!(parse_timezone_offset("").is_err());
    assert!(parse_timezone_offset("+99:00").is_err());
    assert!(parse_timezone_offset("Asia/Shanghai").is_ok());

    let bad_tz_flow_id = Uuid::new_v4();
    let valid_tz_flow_id = Uuid::new_v4();
    let t0 = Utc
        .with_ymd_and_hms(2026, 12, 17, 12, 0, 10)
        .single()
        .ok_or("bad t0")?;
    let t1 = Utc
        .with_ymd_and_hms(2026, 12, 17, 12, 1, 10)
        .single()
        .ok_or("bad t1")?;
    let t2 = Utc
        .with_ymd_and_hms(2026, 12, 17, 12, 1, 40)
        .single()
        .ok_or("bad t2")?;

    let store = Arc::new(MockCronStore::new(
        vec![
            ScheduledFlowItem {
                tenant_id: String::from("t_cron"),
                flow_id: bad_tz_flow_id,
                version: 1,
                trigger_cfg: TriggerCfg {
                    kind: TriggerType::Cron,
                    cron: Some(String::from("* * * * *")),
                    timezone: Some(String::from("Mars/Invalid_Zone")),
                    catch_up: Some(true),
                    topic: None,
                    filter: None,
                },
                last_run_at: Some(t0),
            },
            ScheduledFlowItem {
                tenant_id: String::from("t_cron"),
                flow_id: valid_tz_flow_id,
                version: 1,
                trigger_cfg: TriggerCfg {
                    kind: TriggerType::Cron,
                    cron: Some(String::from("* * * * *")),
                    timezone: Some(String::from("UTC")),
                    catch_up: Some(true),
                    topic: None,
                    filter: None,
                },
                last_run_at: Some(t0),
            },
        ],
        true,
    ));
    let scheduler = FlowCronScheduler::new(Arc::clone(&store));

    // Tick 1 at 12:01:10Z: invalid TZ is skipped; valid TZ fails transiently, so last_checked does NOT advance.
    let started_t1 = scheduler.tick_once(t1).await?;
    assert_eq!(started_t1, 0);
    assert_eq!(store.calls().len(), 0);

    // Tick 2 at 12:01:40Z: because last_checked stayed at t0 (12:00:10Z), the 12:01 slot is retried & triggered.
    let started_t2 = scheduler.tick_once(t2).await?;
    assert_eq!(started_t2, 1);
    let calls = store.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls.first().map(|c| c.0), Some(valid_tz_flow_id));
    assert_eq!(
        calls.first().and_then(|c| c.1.as_deref()),
        Some("cron:2026-12-17T12:01Z")
    );

    Ok(())
}

#[derive(Clone, Default)]
struct MockExportSidecar {
    fail_mode: Arc<Mutex<Option<AppError>>>,
}

impl SidecarPort for MockExportSidecar {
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
    ) -> impl Future<Output = Result<Vec<axpoint_domain::axhub::ConnectorSpecDto>, AppError>> + Send
    {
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
        std::future::ready(Ok(()))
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
        tenant_id: &str,
        _timezone: &str,
        _format: ExportFormat,
        req: &SidecarExportRequest,
    ) -> impl Future<Output = Result<SidecarExportResponse, AppError>> + Send {
        let maybe_err = self
            .fail_mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(err) = maybe_err {
            return std::future::ready(Err(err));
        }
        std::future::ready(Ok(SidecarExportResponse {
            file_name: String::from("ok.pdf"),
            file_path: format!("tenants/{tenant_id}/exports/{}.pdf", req.job_id),
            file_size: 128,
            sha256: "a".repeat(64),
        }))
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
}

#[derive(Default)]
struct CountingCapabilityPort {
    metric_calls: AtomicUsize,
}

impl AgentCapabilityPort for CountingCapabilityPort {
    fn search_knowledge<'a>(
        &'a self,
        _tenant_id: &'a str,
        _query: &'a str,
        _top_k: usize,
        _doc_title_prefix: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<FusedHit>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn ask_data<'a>(
        &'a self,
        _principal: &'a AnalyticsPrincipal,
        _question: &'a str,
        _dataset_names: &'a [String],
    ) -> BoxFuture<'a, serde_json::Value> {
        Box::pin(async { Ok(serde_json::json!({})) })
    }
    fn run_sql_bounded<'a>(
        &'a self,
        _principal: &'a AnalyticsPrincipal,
        _sql: &'a str,
        _max_rows: usize,
    ) -> BoxFuture<'a, QueryResult> {
        Box::pin(async { Err(AppError::Unsupported("MOCK")) })
    }
    fn run_metric_endpoint<'a>(
        &'a self,
        principal: &'a AnalyticsPrincipal,
        metric_name: &'a str,
        _pinned_snapshot: Option<&'a MetricDef>,
        _query: MetricQuery,
    ) -> BoxFuture<'a, MetricQueryResult> {
        let count = self.metric_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let perm_count = principal.permissions.len();
        Box::pin(async move {
            let mut row = serde_json::Map::new();
            row.insert(String::from("call"), serde_json::json!(count));
            row.insert(String::from("perm_count"), serde_json::json!(perm_count));
            Ok(MetricQueryResult {
                metrics: vec![String::from(metric_name)],
                columns: vec![QueryColumn {
                    name: String::from("call"),
                    data_type: DataType::Int64,
                    pii_category: PiiCategory::None,
                    masked: false,
                }],
                rows: vec![row],
                sql: String::from("SELECT 1"),
                duration_ms: 1,
            })
        })
    }
    fn run_saved_endpoint<'a>(
        &'a self,
        _principal: &'a AnalyticsPrincipal,
        _saved_id: Uuid,
        _pinned_snapshot: Option<&'a SavedQuery>,
        _params: BTreeMap<String, serde_json::Value>,
    ) -> BoxFuture<'a, serde_json::Value> {
        Box::pin(async { Ok(serde_json::json!({})) })
    }
    fn query_domain_objects<'a>(
        &'a self,
        _principal: &'a AnalyticsPrincipal,
        _type_name: &'a str,
        _pinned_snapshot: Option<&'a NodeTypeSpec>,
        _payload: &'a serde_json::Value,
    ) -> BoxFuture<'a, serde_json::Value> {
        Box::pin(async { Ok(serde_json::json!({})) })
    }
}

async fn setup_tenant_user_with_perms(
    owner_pool: &PgPool,
    tenant_id: &str,
    user_id: Uuid,
    perms: &[&str],
) -> TestResult {
    sqlx::query(
        "INSERT INTO sec_tenants (tenant_id, display_name) VALUES ($1, $1) ON CONFLICT DO NOTHING",
    )
    .bind(tenant_id)
    .execute(owner_pool)
    .await?;

    sqlx::query(
        "INSERT INTO sec_users (id, tenant_id, username, display_name, dept_id)
         VALUES ($1, $2, $3, $3, 'default')
         ON CONFLICT DO NOTHING",
    )
    .bind(user_id)
    .bind(tenant_id)
    .bind(format!("u_{user_id}"))
    .execute(owner_pool)
    .await?;

    let role_id = Uuid::new_v4();
    let perms_vec: Vec<String> = perms.iter().map(|s| (*s).to_owned()).collect();
    sqlx::query(
        "INSERT INTO sec_roles (id, tenant_id, name, permissions, is_builtin)
         VALUES ($1, $2, $3, $4, FALSE)",
    )
    .bind(role_id)
    .bind(tenant_id)
    .bind(format!("ROLE_{role_id}"))
    .bind(&perms_vec)
    .execute(owner_pool)
    .await?;

    sqlx::query(
        "INSERT INTO sec_user_roles (tenant_id, user_id, role_id)
         VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(role_id)
    .execute(owner_pool)
    .await?;

    Ok(())
}

fn build_test_export_handler(
    store: &PgStore,
    sidecar: &Arc<MockExportSidecar>,
) -> Result<ExportJobHandler<PgStore, MockExportSidecar>, Box<dyn std::error::Error>> {
    let data_root = std::env::temp_dir().join(format!("axpoint_audit_exp_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&data_root)?;
    Ok(ExportJobHandler {
        store: store.clone(),
        analytics_pool: Arc::new(SessionPool::new(AnalyticsConfig {
            data_root: data_root.clone(),
            ..AnalyticsConfig::default()
        })),
        cache: Arc::new(ViewCache::new()),
        cedar: Arc::new(CedarAuthorizer::new()?),
        sidecar: Arc::clone(sidecar),
        audit: AuditWriter::new(store.clone()),
        data_root,
    })
}

#[tokio::test]
async fn export_job_handler_leaves_transient_errors_retryable_and_fails_terminal_errors()
-> TestResult {
    let Some((app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };

    let tenant_id = unique_tenant("t_audit_exp");
    let user_id = Uuid::new_v4();
    setup_tenant_user_with_perms(
        &owner_pool,
        &tenant_id,
        user_id,
        &["DATA_READ", "VIEW_EDIT"],
    )
    .await?;

    let store = PgStore::new(app_pool);
    let dash = store
        .create_dashboard(
            &tenant_id,
            Some(user_id),
            CreateDashboardRequest {
                name: String::from("Audit Export Dash"),
                slug: format!("audit-dash-{}", Uuid::new_v4().simple()),
                description: String::new(),
                filters: Vec::new(),
                theme: DashboardTheme::default(),
                canvas: CanvasConfig::default(),
                zone_layout: None,
            },
        )
        .await?;

    let export_job = store
        .create_export_job(
            &tenant_id,
            CreateExportJobParams {
                export_format: ExportFormat::Pdf,
                source: ExportSource::Dashboard {
                    dashboard_id: dash.dashboard.id,
                    filters: BTreeMap::new(),
                },
                options: ExportOptions::default(),
                template_id: None,
                created_by: user_id,
            },
        )
        .await?;

    let sidecar = Arc::new(MockExportSidecar::default());
    let handler = build_test_export_handler(&store, &sidecar)?;

    let base_job = LeasedJob {
        id: export_job.job_id.unwrap_or_else(Uuid::new_v4),
        tenant_id: tenant_id.clone(),
        kind: JobKind::Export,
        payload: serde_json::json!({ "export_id": export_job.id }),
        status: JobStatus::Running,
        priority: 0,
        attempt: 1,
        max_attempts: 3,
        next_run_at: Utc::now(),
        lease_owner: String::from("audit-test"),
        lease_until: Utc::now(),
        idempotency_key: Some(export_job.id.to_string()),
        last_error: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };

    // #8a: Transient error on attempt 1 (< max_attempts=3) must NOT mark xv_export_jobs as FAILED.
    *sidecar
        .fail_mode
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(AppError::Upstream(String::from("sidecar 503")));
    let res_transient = handler.handle(&base_job).await;
    assert!(matches!(res_transient, Err(AppError::Upstream(_))));
    let after_transient = store
        .get_export_job(&tenant_id, export_job.id)
        .await?
        .ok_or("export job missing after transient error")?;
    assert_eq!(after_transient.status, JobStatus::Running);

    // #8b: Terminal BadRequest error on attempt 2 must mark xv_export_jobs as FAILED immediately.
    let mut attempt2_job = base_job;
    attempt2_job.attempt = 2;
    *sidecar
        .fail_mode
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(AppError::bad("INVALID_ARGUMENT", "bad export payload"));
    let res_terminal = handler.handle(&attempt2_job).await;
    assert!(matches!(res_terminal, Err(AppError::BadRequest { .. })));
    let after_terminal = store
        .get_export_job(&tenant_id, export_job.id)
        .await?
        .ok_or("export job missing after terminal error")?;
    assert_eq!(after_terminal.status, JobStatus::Failed);

    Ok(())
}

#[tokio::test]
async fn claim_waiting_approval_conversation_is_atomic() -> TestResult {
    let Some((app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };

    let tenant_id = unique_tenant("t_audit_cas");
    let user_id = Uuid::new_v4();
    setup_tenant_user_with_perms(&owner_pool, &tenant_id, user_id, &["DATA_READ"]).await?;

    let store = PgStore::new(app_pool);
    let agent = store
        .create_agent(
            &tenant_id,
            Some(user_id),
            CreateAgentRequest {
                name: format!("agent_{}", Uuid::new_v4().simple()),
                description: String::new(),
                spec: AgentSpec::default(),
            },
        )
        .await?;
    let conv = store
        .create_conversation(
            &tenant_id,
            NewConversationInput {
                agent_id: agent.id,
                agent_version: 0,
                user_id: Some(user_id),
                channel: ConversationChannel::Workbench,
                embed_id: None,
                im_connector_id: None,
                external_chat_id: None,
                title: String::from("approval race check"),
            },
        )
        .await?;
    let _ = store
        .update_conversation_status(&tenant_id, conv.id, ConversationStatus::WaitingApproval)
        .await?;

    let (claim_a, claim_b) = tokio::join!(
        store.claim_waiting_approval_conversation(&tenant_id, conv.id),
        store.claim_waiting_approval_conversation(&tenant_id, conv.id)
    );
    let claimed_count = [claim_a?, claim_b?]
        .into_iter()
        .flatten()
        .filter(|rec| rec.status == ConversationStatus::Active)
        .count();
    assert_eq!(claimed_count, 1);

    Ok(())
}

async fn seed_published_metric_endpoint(
    store: &Arc<PgStore>,
    publisher: &CapabilityPublisher<PgStore>,
    tenant_id: &str,
    user_id: Uuid,
    principal: &AuthPrincipal,
) -> Result<Uuid, AppError> {
    let ds = store
        .create_dataset(
            tenant_id,
            Some(user_id),
            CreateDatasetRequest {
                name: format!("ds_audit_{}", Uuid::new_v4().simple()),
                display_name: String::from("Audit Dataset"),
                description: String::new(),
                connection_id: None,
                source_kind: SourceKind::FileTable,
                source_ref: serde_json::json!({}),
                sync_mode: SyncMode::Snapshot,
                primary_key: Vec::new(),
                cursor_column: None,
                delete_column: None,
                schema_policy: SchemaPolicy::Additive,
                schedule_cron: None,
                continuous_stream: false,
                cdc_slot_meta: serde_json::json!({}),
                tags: Vec::new(),
            },
        )
        .await?;

    let metric_name = format!("m_audit_{}", Uuid::new_v4().simple());
    let _metric = store
        .create_metric(
            tenant_id,
            Some(user_id),
            1,
            CreateMetricRequest {
                name: metric_name.clone(),
                display_name: String::from("Audit Metric"),
                description: String::new(),
                dataset_id: ds.id,
                expression: String::from("SUM(amount)"),
                filter_sql: String::new(),
                time_column: None,
                default_grain: RollupGrain::Day,
                dimensions: Vec::new(),
                unit: String::new(),
                format: String::new(),
                synonyms: Vec::new(),
                certified: true,
            },
        )
        .await?;

    let ep = publisher
        .publish_endpoint(
            principal,
            CreateEndpointRequest {
                slug: format!("ep-audit-{}", Uuid::new_v4().simple()),
                environment: Environment::Test,
                kind: EndpointKind::Metric,
                target_id: metric_name,
                title: String::from("Audit Metric App"),
                description: String::new(),
                input_schema: None,
                output_shape: None,
                required_scope: Permission::DataRead,
                rate_limit_rpm: 120,
                cache_ttl_s: 60,
                expose_mcp: false,
                show_as_app: true,
                enabled: true,
            },
        )
        .await?;
    Ok(ep.id)
}

#[tokio::test]
async fn capability_publisher_separates_cache_by_scope() -> TestResult {
    let Some((app_pool, owner_pool)) = test_pools().await? else {
        return Ok(());
    };

    let tenant_id = unique_tenant("t_audit_cap");
    let user_id = Uuid::new_v4();
    setup_tenant_user_with_perms(
        &owner_pool,
        &tenant_id,
        user_id,
        &["DATA_READ", "STUDIO_PUBLISH"],
    )
    .await?;

    let store = Arc::new(PgStore::new(app_pool));
    let capability = Arc::new(CountingCapabilityPort::default());
    let cap_clone = Arc::clone(&capability);
    let cap_trait: Arc<dyn AgentCapabilityPort> = cap_clone;
    let publisher = CapabilityPublisher::new(Arc::clone(&store), cap_trait, None);

    let principal_analyst = make_principal(
        &tenant_id,
        user_id,
        vec!["ANALYST"],
        BTreeSet::from([
            Permission::DataRead,
            Permission::StudioPublish,
            Permission::DataSync,
        ]),
    );
    let principal_viewer = make_principal(
        &tenant_id,
        user_id,
        vec!["VIEWER"],
        BTreeSet::from([Permission::DataRead]),
    );

    let ep_id =
        seed_published_metric_endpoint(&store, &publisher, &tenant_id, user_id, &principal_analyst)
            .await?;

    let out_analyst_1 = publisher
        .invoke_as_app(&principal_analyst, ep_id, serde_json::json!({}))
        .await?;
    let out_viewer = publisher
        .invoke_as_app(&principal_viewer, ep_id, serde_json::json!({}))
        .await?;
    let out_analyst_2 = publisher
        .invoke_as_app(&principal_analyst, ep_id, serde_json::json!({}))
        .await?;

    assert_eq!(capability.metric_calls.load(Ordering::SeqCst), 2);
    assert_ne!(
        out_analyst_1.into_json_value(),
        out_viewer.into_json_value()
    );
    assert_eq!(out_analyst_1_or_cached_perm_count(out_analyst_2), Some(3));

    Ok(())
}

fn out_analyst_1_or_cached_perm_count(outcome: PublishedInvokeOutcome) -> Option<u64> {
    outcome
        .into_json_value()
        .pointer("/rows/0/perm_count")
        .and_then(serde_json::Value::as_u64)
}

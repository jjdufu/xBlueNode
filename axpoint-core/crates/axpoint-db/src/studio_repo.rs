//! PostgreSQL persistence for `xBlueStudio` subgraphs, drafts, schema versions, merges, mappings,
//! and published domain object queries (`06-STEP05-06` §05.4–§05.7).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::str::FromStr;

use axpoint_domain::AppError;
use axpoint_domain::axhub::ColumnProfile;
use axpoint_domain::builder::{
    CompetencyQuestionOutcome, CompetencyQuestionSpec, CompetencySuiteRecord,
    DevSubgraphResetResponse, HarnessGapDiagnostic, HarnessRunRecord, UpsertCompetencySuiteRequest,
    resolve_deep_links,
};
use axpoint_domain::enums::{
    AblationRunStatus, AggFn, AuditAction, Cardinality, DataType, DesignMaturity, ErDecision,
    ErMode, HarnessRunStatus, JobKind, MappingSourceMode, OutboxTopic, PropagationPathKind,
    SemanticLayerTier,
};
use axpoint_domain::expr::{EvalEnv, Expr, ExprValue, eval as eval_expr, parse as parse_expr};
use axpoint_domain::geo_ops::{H3NodeSample, H3RollupRequest};
use axpoint_domain::graph::GeoPoint;
use axpoint_domain::guard::NodeTypePolicySpec;
use axpoint_domain::platform::{AuditRecord, NewJob, NewOutboxEvent};
use axpoint_domain::ports::StudioRepository;
use axpoint_domain::rollup::{FourPathDependencyPlan, FourPathRuleStep};
use axpoint_domain::studio::{
    AblationCaseOutcome, AblationCaseSpec, AblationMutationKind, AblationRunRecord,
    AblationVerifyRequest, AggRuleSpec, CertifySubgraphRequest, ConfirmProposalsRequest,
    CreateDraftRequest, CreateSubgraphRequest, DatasetValidationMeta, DecideErCandidateRequest,
    DerivedRuleSpec, DocEntityGroup, DomainObjectListQuery, DownstreamConsumerBinding,
    DownstreamConsumerKind, DraftSnapshotReason, DraftSnapshotSummary, DraftSource, DraftStatus,
    EdgeAggRuleSpec, EdgeDerivedRuleSpec, EdgeTypeSpec, ErCandidateRecord, ErRunRecord,
    HoldoutAssertionSpec, ImpactScanRequest, InvokeObjectActionRequest, InvokeObjectActionResponse,
    IssueSeverity, LinkDirection, MappingMode, MappingRecord, MappingRejectSample,
    MappingRunRecord, MappingRunStatus, MappingSpec, MergePreview, MergePreviewRequest,
    MergeSubgraphRequest, NodeTypeSpec, PropertySpec, PublishDraftRequest, PublishDraftResponse,
    PublishedSchemaResponse, RuntimeCertReport, SaveSchemaDirectRequest, SchemaDiff, SchemaDoc,
    SchemaDraft, SchemaImpactItem, SchemaImpactReport, SchemaVersionDetail, SchemaVersionSummary,
    SubgraphInfo, TriggerMappingRunRequest, TriggerMappingRunResponse, UpdateDraftRequest,
    UpdateSubgraphRequest, ValidationContext, ValidationIssue, apply_merge, diff_schema,
    preview_merge, validate_with_metrics,
};
use axpoint_domain::topology::BlueNode;
use chrono::{DateTime, Utc};
use sqlx::{Postgres, QueryBuilder, Row, Transaction};
use uuid::Uuid;

use crate::PgStore;
use crate::jobs::enqueue_job_tx;
use crate::nodes::append_pg_row_policy_case;
use crate::outbox::insert_outbox_tx;
use crate::tenant::begin_tenant_tx;

/// Key used to batch 1-hop neighbor queries across multiple parent nodes (`DataLoader` & REST).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NeighborBatchKey {
    /// Source or destination parent `xb_nodes.id`.
    pub parent_id: Uuid,
    /// `EdgeTypeSpec.name` (`xb_links.link_type`).
    pub link_type: String,
    /// Traversal direction (`OUT` or `IN`).
    pub direction: LinkDirection,
    /// Neighbor `NodeTypeSpec.name` (`xb_nodes.type_name`).
    pub target_type: String,
    /// Per-parent neighbor limit (`1..=200`).
    pub limit: u32,
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .is_some_and(|code| code == "23505")
}

fn is_valid_subgraph_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if bytes.len() > 63 || !first.is_ascii_lowercase() {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

async fn ensure_main_subgraph_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO xb_subgraphs (tenant_id, slug, display_name, is_main)
         VALUES ($1, 'main', '企业主图', TRUE)
         ON CONFLICT (tenant_id, slug) DO NOTHING",
    )
    .bind(tenant_id)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("ensure main subgraph failed: {err}")))?;

    let head_opt = sqlx::query(
        "SELECT current_version FROM xb_schema_heads WHERE tenant_id = $1 AND subgraph_slug = 'main'",
    )
    .bind(tenant_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("query main schema head failed: {err}")))?;

    if head_opt.is_none() {
        let existing_doc = load_schema_doc_tx(tx, tenant_id, "main").await?;
        let init_ver = i32::from(!is_doc_empty(&existing_doc));
        sqlx::query(
            "INSERT INTO xb_schema_heads (tenant_id, subgraph_slug, current_version)
             VALUES ($1, 'main', $2)
             ON CONFLICT (tenant_id, subgraph_slug) DO NOTHING",
        )
        .bind(tenant_id)
        .bind(init_ver)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("init main schema head failed: {err}")))?;

        if init_ver == 1 {
            let doc_json = serde_json::to_value(&existing_doc)
                .map_err(|err| AppError::Database(format!("serialize baseline doc: {err}")))?;
            sqlx::query(
                "INSERT INTO xb_schema_versions (tenant_id, subgraph_slug, version, schema_doc, change_summary)
                 VALUES ($1, 'main', 1, $2, 'baseline')
                 ON CONFLICT (tenant_id, subgraph_slug, version) DO NOTHING",
            )
            .bind(tenant_id)
            .bind(doc_json)
            .execute(&mut **tx)
            .await
            .map_err(|err| AppError::Database(format!("init baseline version failed: {err}")))?;
        }
    }

    Ok(())
}

pub(crate) async fn require_subgraph_exists_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    slug: &str,
) -> Result<i32, AppError> {
    if slug == "main" {
        ensure_main_subgraph_tx(tx, tenant_id).await?;
    }
    let row = sqlx::query(
        "SELECT COALESCE(h.current_version, 0) AS current_version
           FROM xb_subgraphs s
           LEFT JOIN xb_schema_heads h
             ON h.tenant_id = s.tenant_id AND h.subgraph_slug = s.slug
          WHERE s.tenant_id = $1 AND s.slug = $2",
    )
    .bind(tenant_id)
    .bind(slug)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("check subgraph exists failed: {err}")))?
    .ok_or(AppError::NotFound("SUBGRAPH_NOT_FOUND"))?;

    Ok(row.get("current_version"))
}

fn decode_subgraph_info(row: &sqlx::postgres::PgRow) -> SubgraphInfo {
    SubgraphInfo {
        id: row.get("id"),
        slug: row.get("slug"),
        display_name: row.get("display_name"),
        description: row.get("description"),
        owner_dept: row.get("owner_dept"),
        is_main: row.get("is_main"),
        is_dev_sandbox: row.try_get("is_dev_sandbox").unwrap_or(false),
        source_template_id: row.try_get("source_template_id").unwrap_or(None),
        last_reset_at: row.try_get("last_reset_at").unwrap_or(None),
        current_version: row.get("current_version"),
        created_by: row.get("created_by"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    }
}

fn decode_published_node_type(r: &sqlx::postgres::PgRow) -> NodeTypeSpec {
    let props: Vec<PropertySpec> = serde_json::from_value(r.get("properties")).unwrap_or_default();
    let agg_rules: Vec<AggRuleSpec> =
        serde_json::from_value(r.get("agg_rules")).unwrap_or_default();
    let derived_rules: Vec<DerivedRuleSpec> =
        serde_json::from_value(r.get("derived_rules")).unwrap_or_default();
    let actions: Vec<axpoint_domain::studio::ActionSpec> =
        serde_json::from_value(r.get("actions")).unwrap_or_default();
    let raw_tier: Option<String> = r.get("semantic_layer_tier");
    let semantic_layer_tier = raw_tier
        .as_deref()
        .and_then(|s| SemanticLayerTier::from_str(s).ok());
    let state_machine: Option<axpoint_domain::studio::StateMachineSpec> = r
        .try_get::<Option<serde_json::Value>, _>("state_machine")
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok());
    let authoritative_mappings: BTreeMap<String, String> = r
        .try_get::<serde_json::Value, _>("authoritative_mappings")
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    NodeTypeSpec {
        id: Some(r.get("id")),
        name: r.get("name"),
        display_name: r.get("display_name"),
        description: r.get("description"),
        icon: r.get("icon"),
        color: r.get("color"),
        title_template: r.get("title_template"),
        properties: props,
        agg_rules,
        derived_rules,
        sync_to_knowledge: r.get("sync_to_knowledge"),
        pos_x: r.get("pos_x"),
        pos_y: r.get("pos_y"),
        maturity: DesignMaturity::Confirmed,
        semantic_layer_tier,
        domain_group: r.get("domain_group"),
        actions,
        state_machine,
        authoritative_mappings,
    }
}

fn decode_published_edge_type(r: &sqlx::postgres::PgRow) -> EdgeTypeSpec {
    let card_raw: String = r.get("cardinality");
    let cardinality = Cardinality::from_str(&card_raw).unwrap_or(Cardinality::ManyToMany);
    let properties: Vec<PropertySpec> =
        serde_json::from_value(r.get("properties")).unwrap_or_default();
    let spec_json: serde_json::Value = r.get("spec");
    let derived_rules: Vec<EdgeDerivedRuleSpec> = spec_json
        .get("derived_rules")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let agg_rules: Vec<EdgeAggRuleSpec> = spec_json
        .get("agg_rules")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    EdgeTypeSpec {
        id: Some(r.get("id")),
        name: r.get("name"),
        src_type_name: r.get("src_type_name"),
        dst_type_name: r.get("dst_type_name"),
        impact_weight: r.get("impact_weight"),
        cardinality,
        description: r.get("description"),
        properties,
        propagation: r.get("propagation"),
        maturity: DesignMaturity::Confirmed,
        derived_rules,
        agg_rules,
    }
}

pub(crate) async fn load_schema_doc_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
) -> Result<SchemaDoc, AppError> {
    let node_rows = sqlx::query(
        "SELECT id, name, display_name, description, icon, color, title_template,
                properties, agg_rules, derived_rules, sync_to_knowledge, pos_x, pos_y,
                semantic_layer_tier, domain_group, actions, state_machine, authoritative_mappings
           FROM xb_node_types
          WHERE tenant_id = $1 AND subgraph_slug = $2
          ORDER BY created_at ASC, name ASC",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load xb_node_types failed: {err}")))?;
    let node_types = node_rows.iter().map(decode_published_node_type).collect();

    let edge_rows = sqlx::query(
        "SELECT id, name, src_type_name, dst_type_name, impact_weight,
                cardinality, description, properties, propagation, spec
           FROM xb_edge_types
          WHERE tenant_id = $1 AND subgraph_slug = $2
          ORDER BY created_at ASC, name ASC",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load xb_edge_types failed: {err}")))?;
    let edge_types = edge_rows.iter().map(decode_published_edge_type).collect();

    let map_rows = sqlx::query(
        "SELECT spec FROM xb_mappings
          WHERE tenant_id = $1 AND subgraph_slug = $2
          ORDER BY created_at ASC, name ASC",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load xb_mappings failed: {err}")))?;

    let mut mappings = Vec::with_capacity(map_rows.len());
    for r in map_rows {
        let spec_val: serde_json::Value = r.get("spec");
        let spec: MappingSpec = serde_json::from_value(spec_val)
            .map_err(|err| AppError::Database(format!("decode MappingSpec failed: {err}")))?;
        mappings.push(spec);
    }

    Ok(SchemaDoc {
        node_types,
        edge_types,
        mappings,
    })
}

fn is_doc_empty(doc: &SchemaDoc) -> bool {
    doc.node_types.is_empty() && doc.edge_types.is_empty() && doc.mappings.is_empty()
}

pub(crate) async fn load_validation_context_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
) -> Result<ValidationContext, AppError> {
    let head_ver = require_subgraph_exists_tx(tx, tenant_id, subgraph_slug).await?;
    let current_doc_loaded = load_schema_doc_tx(tx, tenant_id, subgraph_slug).await?;
    let current_doc = if head_ver > 0 || !is_doc_empty(&current_doc_loaded) {
        Some(current_doc_loaded)
    } else {
        None
    };

    let mut main_node_types = BTreeMap::new();
    if subgraph_slug != "main" {
        let main_doc = load_schema_doc_tx(tx, tenant_id, "main").await?;
        for nt in main_doc.node_types {
            main_node_types.insert(nt.name.clone(), nt);
        }
    }

    let mut existing_node_counts = BTreeMap::new();
    let mut existing_link_counts = BTreeMap::new();
    let mut cardinality_violations = BTreeSet::new();

    if subgraph_slug == "main" {
        let n_rows = sqlx::query(
            "SELECT type_name, COUNT(*) AS cnt
               FROM xb_nodes
              WHERE tenant_id = $1 AND subgraph_slug = 'main'
              GROUP BY type_name",
        )
        .bind(tenant_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("count xb_nodes failed: {err}")))?;
        for r in n_rows {
            existing_node_counts.insert(r.get("type_name"), r.get("cnt"));
        }

        let l_rows = sqlx::query(
            "SELECT link_type, COUNT(*) AS cnt
               FROM xb_links
              WHERE tenant_id = $1 AND subgraph_slug = 'main'
              GROUP BY link_type",
        )
        .bind(tenant_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("count xb_links failed: {err}")))?;
        for r in l_rows {
            existing_link_counts.insert(r.get("link_type"), r.get("cnt"));
        }

        let cv_rows = sqlx::query(
            "SELECT DISTINCT link_type
               FROM xb_links
              WHERE tenant_id = $1 AND subgraph_slug = 'main'
              GROUP BY link_type, dst_node_id
             HAVING COUNT(*) > 1",
        )
        .bind(tenant_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("check cardinality failed: {err}")))?;
        for r in cv_rows {
            cardinality_violations.insert(r.get("link_type"));
        }
    }

    let datasets = load_datasets_validation_meta_tx(tx, tenant_id).await?;

    Ok(ValidationContext {
        subgraph_slug: String::from(subgraph_slug),
        main_node_types,
        current_doc,
        existing_node_counts,
        existing_link_counts,
        datasets,
        cardinality_violations,
    })
}

async fn load_datasets_validation_meta_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
) -> Result<BTreeMap<String, DatasetValidationMeta>, AppError> {
    let ds_rows = sqlx::query(
        "SELECT id, name, status, row_count, schema_version, primary_key, schema_json
           FROM ds_datasets
          WHERE tenant_id = $1",
    )
    .bind(tenant_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load ds_datasets meta failed: {err}")))?;

    let cm_rows = sqlx::query(
        "SELECT dataset_id, column_name, data_type
           FROM ds_column_meta
          WHERE tenant_id = $1",
    )
    .bind(tenant_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load ds_column_meta failed: {err}")))?;

    let mut col_meta_by_ds: HashMap<Uuid, BTreeMap<String, DataType>> = HashMap::new();
    for r in cm_rows {
        let dsid: Uuid = r.get("dataset_id");
        let cname: String = r.get("column_name");
        let dt_raw: String = r.get("data_type");
        if let Ok(dt) = DataType::from_str(&dt_raw) {
            col_meta_by_ds.entry(dsid).or_default().insert(cname, dt);
        }
    }

    let mut out = BTreeMap::new();
    for r in ds_rows {
        let id: Uuid = r.get("id");
        let name: String = r.get("name");
        let status: String = r.get("status");
        let row_count: i64 = r.get("row_count");
        let schema_version: i32 = r.get("schema_version");
        let pk_cols: Vec<String> = r.get("primary_key");
        let profiles: Vec<ColumnProfile> =
            serde_json::from_value(r.get("schema_json")).unwrap_or_default();

        let mut columns = col_meta_by_ds.remove(&id).unwrap_or_default();
        for p in &profiles {
            columns.entry(p.name.clone()).or_insert(p.data_type);
        }

        let has_null_stats = row_count > 0
            && profiles
                .iter()
                .any(|p| p.distinct_estimate > 0 || p.null_count > 0);
        let has_strict_not_null = profiles.iter().any(|p| !p.nullable);

        let mut non_null_columns = BTreeSet::new();
        if has_null_stats || has_strict_not_null {
            for pk in pk_cols {
                non_null_columns.insert(pk);
            }
            for p in &profiles {
                if !p.nullable || (has_null_stats && p.null_count == 0 && p.null_ratio <= 0.0) {
                    non_null_columns.insert(p.name.clone());
                }
            }
        }

        let meta = DatasetValidationMeta {
            id,
            name: name.clone(),
            status,
            row_count,
            schema_version,
            columns,
            non_null_columns,
        };
        out.insert(id.to_string(), meta.clone());
        out.insert(name, meta);
    }
    Ok(out)
}

fn decode_draft_row(row: &sqlx::postgres::PgRow) -> Result<SchemaDraft, AppError> {
    let source = DraftSource::from_str(&row.get::<String, _>("source"))?;
    let status = DraftStatus::from_str(&row.get::<String, _>("status"))?;
    let schema_doc: SchemaDoc = serde_json::from_value(row.get("schema_doc"))
        .map_err(|err| AppError::Database(format!("decode draft schema_doc failed: {err}")))?;
    let issues: Vec<ValidationIssue> =
        serde_json::from_value(row.get("issues")).unwrap_or_default();
    let pass_count = u32::try_from(row.get::<i32, _>("pass_count").max(0)).unwrap_or(0);

    Ok(SchemaDraft {
        id: row.get("id"),
        subgraph_slug: row.get("subgraph_slug"),
        title: row.get("title"),
        source,
        base_version: row.get("base_version"),
        schema_doc,
        ai_context: row.get("ai_context"),
        issues,
        pass_count,
        status,
        created_by: row.get("created_by"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn decode_mapping_row(row: &sqlx::postgres::PgRow) -> Result<MappingRecord, AppError> {
    let spec: MappingSpec = serde_json::from_value(row.get("spec"))
        .map_err(|err| AppError::Database(format!("decode xb_mappings.spec failed: {err}")))?;
    let dataset_id = row
        .try_get::<Option<Uuid>, _>("dataset_id")
        .ok()
        .flatten()
        .unwrap_or_else(Uuid::nil);
    let dataset_name = row
        .try_get::<Option<String>, _>("dataset_name")
        .ok()
        .flatten()
        .unwrap_or_else(|| {
            spec.live_object_ref
                .clone()
                .unwrap_or_else(|| spec.dataset.clone())
        });
    Ok(MappingRecord {
        id: row.get("id"),
        subgraph_slug: row.get("subgraph_slug"),
        name: row.get("name"),
        dataset_id,
        dataset_name,
        node_type: row.get("node_type"),
        spec,
        enabled: row.get("enabled"),
        schema_version: row.get("schema_version"),
        last_snapshot_id: row.get("last_snapshot_id"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn decode_mapping_run_row(row: &sqlx::postgres::PgRow) -> Result<MappingRunRecord, AppError> {
    let mode = MappingMode::from_str(&row.get::<String, _>("mode"))?;
    let status = MappingRunStatus::from_str(&row.get::<String, _>("status"))?;
    let reject_samples: Vec<MappingRejectSample> =
        serde_json::from_value(row.get("reject_samples")).unwrap_or_default();

    Ok(MappingRunRecord {
        id: row.get("id"),
        mapping_id: row.get("mapping_id"),
        job_id: row.get("job_id"),
        mode,
        from_snapshot: row.get("from_snapshot"),
        to_snapshot: row.get("to_snapshot"),
        nodes_upserted: row.get("nodes_upserted"),
        nodes_deleted: row.get("nodes_deleted"),
        links_upserted: row.get("links_upserted"),
        points_written: row.get("points_written"),
        rows_rejected: row.get("rows_rejected"),
        reject_samples,
        skipped_lower_authority_fields: row.try_get("skipped_lower_authority_fields").unwrap_or(0),
        status,
        error_message: row.get("error_message"),
        started_at: row.get("started_at"),
        finished_at: row.get("finished_at"),
    })
}

async fn insert_draft_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    actor_user_id: Option<Uuid>,
    req: CreateDraftRequest,
) -> Result<SchemaDraft, AppError> {
    let title = req.title.trim();
    if title.is_empty() || title.chars().count() > 128 {
        return Err(AppError::bad(
            "NAME_INVALID",
            "draft title must be between 1 and 128 characters",
        ));
    }
    let head_ver = require_subgraph_exists_tx(tx, tenant_id, subgraph_slug).await?;
    let ctx = load_validation_context_tx(tx, tenant_id, subgraph_slug).await?;
    let val_summary = validate_with_metrics(&req.schema_doc, &ctx);
    let pass_count_i32 = i32::try_from(val_summary.pass_count).unwrap_or(i32::MAX);

    let base_version = req.base_version.unwrap_or(head_ver);
    let source = req.source.unwrap_or(DraftSource::Manual);
    let ai_context = req
        .ai_context
        .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
    let doc_json = serde_json::to_value(&req.schema_doc)
        .map_err(|err| AppError::bad("INVALID_ARGUMENT", format!("invalid schema_doc: {err}")))?;
    let issues_json = serde_json::to_value(&val_summary.issues)
        .map_err(|err| AppError::Database(format!("serialize issues failed: {err}")))?;

    let row = sqlx::query(
        "INSERT INTO xb_schema_drafts (
             tenant_id, subgraph_slug, title, source, base_version,
             schema_doc, ai_context, issues, pass_count, status, created_by
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'DRAFT', $10)
         RETURNING *",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .bind(title)
    .bind(source.as_str())
    .bind(base_version)
    .bind(doc_json)
    .bind(ai_context)
    .bind(issues_json)
    .bind(pass_count_i32)
    .bind(actor_user_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("insert xb_schema_drafts failed: {err}")))?;

    decode_draft_row(&row)
}

fn verify_publish_issues(issues: &[ValidationIssue], force: bool) -> Result<(), AppError> {
    if issues.iter().any(|i| i.severity == IssueSeverity::Error) {
        let summary = issues
            .iter()
            .filter(|i| i.severity == IssueSeverity::Error)
            .map(|i| format!("{}: {} ({})", i.code, i.message, i.path))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(AppError::bad("SCHEMA_INVALID", summary));
    }
    if !force && issues.iter().any(|i| i.code == "BREAKING_CHANGE") {
        return Err(AppError::Conflict("SCHEMA_BREAKING_CHANGE"));
    }
    Ok(())
}

async fn publish_draft_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    draft_id: Uuid,
    actor_user_id: Option<Uuid>,
    req: &PublishDraftRequest,
) -> Result<PublishDraftResponse, AppError> {
    let draft = lock_editable_draft_tx(tx, tenant_id, draft_id).await?;
    if draft.schema_doc.has_unconfirmed_proposals() {
        return Err(AppError::bad(
            "UNCONFIRMED_PROPOSALS_REMAIN",
            "draft contains unconfirmed PROPOSED elements; confirm proposals before publishing",
        ));
    }

    let lock_key = format!("{tenant_id}:xblue_publish:{}", draft.subgraph_slug);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1)::bigint)")
        .bind(&lock_key)
        .execute(&mut **tx)
        .await
        .map_err(|err| {
            AppError::Database(format!("acquire publish advisory lock failed: {err}"))
        })?;

    let current_version = require_subgraph_exists_tx(tx, tenant_id, &draft.subgraph_slug).await?;
    if current_version != draft.base_version {
        return Err(AppError::Conflict("VERSION_CONFLICT"));
    }

    let ctx = load_validation_context_tx(tx, tenant_id, &draft.subgraph_slug).await?;
    let val_summary = validate_with_metrics(&draft.schema_doc, &ctx);
    let pass_count_i32 = i32::try_from(val_summary.pass_count).unwrap_or(i32::MAX);
    verify_publish_issues(&val_summary.issues, req.force)?;
    let issues_json = serde_json::to_value(&val_summary.issues)
        .map_err(|err| AppError::Database(format!("serialize publish issues failed: {err}")))?;

    let prev_doc = ctx.current_doc.unwrap_or_default();
    if !req.force {
        let impact = scan_schema_impact_against_doc_tx(
            tx,
            tenant_id,
            &draft.subgraph_slug,
            Some(draft.id),
            &prev_doc,
            &draft.schema_doc,
        )
        .await?;
        if impact.has_breaking_impacts {
            return Err(AppError::Conflict("SCHEMA_BREAKING_CHANGE"));
        }
    }
    let diff = diff_schema(&prev_doc, &draft.schema_doc);

    let mut published_doc = draft.schema_doc.clone();
    apply_node_and_edge_tables_tx(
        tx,
        tenant_id,
        &draft.subgraph_slug,
        &mut published_doc,
        &diff,
        req.force && req.cascade,
    )
    .await?;
    let upserted_mappings =
        apply_mappings_table_tx(tx, tenant_id, &draft.subgraph_slug, &published_doc).await?;

    let new_version = current_version.saturating_add(1);
    persist_published_version_tx(
        tx,
        tenant_id,
        PublishVersionRecord {
            draft: &draft,
            new_version,
            published_doc: &published_doc,
            diff: &diff,
            issues_json: &issues_json,
            pass_count: pass_count_i32,
            change_summary: &req.change_summary,
            actor_user_id,
        },
    )
    .await?;

    let (mapping_jobs, aggregate_jobs) = if draft.subgraph_slug == "main" {
        enqueue_main_publish_jobs_tx(
            tx,
            tenant_id,
            PublishJobContext {
                new_version,
                prev_doc: &prev_doc,
                published_doc: &published_doc,
                diff: &diff,
                upserted_mappings: &upserted_mappings,
            },
        )
        .await?
    } else {
        (Vec::new(), Vec::new())
    };

    Ok(PublishDraftResponse {
        subgraph_slug: draft.subgraph_slug,
        version: new_version,
        draft_id: draft.id,
        schema_doc: published_doc,
        diff,
        mapping_jobs,
        aggregate_jobs,
    })
}

async fn apply_node_and_edge_tables_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    doc: &mut SchemaDoc,
    diff: &SchemaDiff,
    cascade_runtime: bool,
) -> Result<(), AppError> {
    let keep_node_names: Vec<String> = doc.node_types.iter().map(|nt| nt.name.clone()).collect();
    sqlx::query(
        "DELETE FROM xb_node_types
          WHERE tenant_id = $1 AND subgraph_slug = $2 AND NOT (name = ANY($3))",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .bind(&keep_node_names)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("delete removed xb_node_types failed: {err}")))?;

    if subgraph_slug == "main" && cascade_runtime && !diff.node_types.removed.is_empty() {
        cascade_delete_removed_runtime_nodes_tx(tx, tenant_id, &diff.node_types.removed).await?;
    }

    for nt in &mut doc.node_types {
        let props_json = serde_json::to_value(&nt.properties)
            .map_err(|err| AppError::Database(format!("serialize properties: {err}")))?;
        let agg_json = serde_json::to_value(&nt.agg_rules)
            .map_err(|err| AppError::Database(format!("serialize agg_rules: {err}")))?;
        let derived_json = serde_json::to_value(&nt.derived_rules)
            .map_err(|err| AppError::Database(format!("serialize derived_rules: {err}")))?;
        let actions_json = serde_json::to_value(&nt.actions)
            .map_err(|err| AppError::Database(format!("serialize actions: {err}")))?;
        let sm_json = nt
            .state_machine
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|err| AppError::Database(format!("serialize state_machine: {err}")))?;
        let auth_map_json = serde_json::to_value(&nt.authoritative_mappings).map_err(|err| {
            AppError::Database(format!("serialize authoritative_mappings: {err}"))
        })?;

        let row = sqlx::query(
            "INSERT INTO xb_node_types (
                 tenant_id, subgraph_slug, name, display_name, description, icon, color,
                 title_template, properties, agg_rules, derived_rules, sync_to_knowledge, pos_x, pos_y,
                 semantic_layer_tier, domain_group, actions, state_machine, authoritative_mappings
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)
             ON CONFLICT (tenant_id, subgraph_slug, name) DO UPDATE SET
                 display_name = EXCLUDED.display_name,
                 description = EXCLUDED.description,
                 icon = EXCLUDED.icon,
                 color = EXCLUDED.color,
                 title_template = EXCLUDED.title_template,
                 properties = EXCLUDED.properties,
                 agg_rules = EXCLUDED.agg_rules,
                 derived_rules = EXCLUDED.derived_rules,
                 sync_to_knowledge = EXCLUDED.sync_to_knowledge,
                 pos_x = EXCLUDED.pos_x,
                 pos_y = EXCLUDED.pos_y,
                 semantic_layer_tier = EXCLUDED.semantic_layer_tier,
                 domain_group = EXCLUDED.domain_group,
                 actions = EXCLUDED.actions,
                 state_machine = EXCLUDED.state_machine,
                 authoritative_mappings = EXCLUDED.authoritative_mappings,
                 updated_at = NOW()
             RETURNING id",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(&nt.name)
        .bind(&nt.display_name)
        .bind(&nt.description)
        .bind(&nt.icon)
        .bind(&nt.color)
        .bind(&nt.title_template)
        .bind(props_json)
        .bind(agg_json)
        .bind(derived_json)
        .bind(nt.sync_to_knowledge)
        .bind(nt.pos_x)
        .bind(nt.pos_y)
        .bind(nt.semantic_layer_tier.map(SemanticLayerTier::as_str))
        .bind(&nt.domain_group)
        .bind(actions_json)
        .bind(sm_json)
        .bind(auth_map_json)
        .fetch_one(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("upsert xb_node_types failed: {err}")))?;
        nt.id = Some(row.get("id"));
    }

    sync_edge_types_table_tx(tx, tenant_id, subgraph_slug, doc, diff, cascade_runtime).await
}

async fn sync_edge_types_table_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    doc: &mut SchemaDoc,
    diff: &SchemaDiff,
    cascade_runtime: bool,
) -> Result<(), AppError> {
    let existing_edges = sqlx::query(
        "SELECT id, name, src_type_name, dst_type_name
           FROM xb_edge_types WHERE tenant_id = $1 AND subgraph_slug = $2",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("list existing xb_edge_types failed: {err}")))?;

    for r in existing_edges {
        let eid: Uuid = r.get("id");
        let name: String = r.get("name");
        let src: String = r.get("src_type_name");
        let dst: String = r.get("dst_type_name");
        let keep = doc
            .edge_types
            .iter()
            .any(|e| e.name == name && e.src_type_name == src && e.dst_type_name == dst);
        if !keep {
            sqlx::query("DELETE FROM xb_edge_types WHERE tenant_id = $1 AND id = $2")
                .bind(tenant_id)
                .bind(eid)
                .execute(&mut **tx)
                .await
                .map_err(|err| AppError::Database(format!("delete xb_edge_types failed: {err}")))?;
        }
    }

    if subgraph_slug == "main" && cascade_runtime && !diff.edge_types.removed.is_empty() {
        let removed_names: Vec<String> = diff
            .edge_types
            .removed
            .iter()
            .map(|k| k.split(':').next().unwrap_or(k.as_str()).to_owned())
            .collect();
        sqlx::query(
            "DELETE FROM xb_links
              WHERE tenant_id = $1 AND subgraph_slug = 'main' AND link_type = ANY($2)",
        )
        .bind(tenant_id)
        .bind(&removed_names)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("cascade delete xb_links failed: {err}")))?;
    }

    for et in &mut doc.edge_types {
        let props_json = serde_json::to_value(&et.properties)
            .map_err(|err| AppError::Database(format!("serialize edge properties: {err}")))?;
        let spec_json = serde_json::json!({
            "derived_rules": et.derived_rules,
            "agg_rules": et.agg_rules,
        });
        let row = sqlx::query(
            "INSERT INTO xb_edge_types (
                 tenant_id, subgraph_slug, name, src_type_name, dst_type_name,
                 impact_weight, cardinality, description, properties, propagation, spec
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             ON CONFLICT (tenant_id, subgraph_slug, name, src_type_name, dst_type_name) DO UPDATE SET
                 impact_weight = EXCLUDED.impact_weight,
                 cardinality = EXCLUDED.cardinality,
                 description = EXCLUDED.description,
                 properties = EXCLUDED.properties,
                 propagation = EXCLUDED.propagation,
                 spec = EXCLUDED.spec,
                 updated_at = NOW()
             RETURNING id",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(&et.name)
        .bind(&et.src_type_name)
        .bind(&et.dst_type_name)
        .bind(et.impact_weight)
        .bind(et.cardinality.as_str())
        .bind(&et.description)
        .bind(props_json)
        .bind(&et.propagation)
        .bind(spec_json)
        .fetch_one(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("upsert xb_edge_types failed: {err}")))?;
        et.id = Some(row.get("id"));
    }

    Ok(())
}

async fn cascade_delete_removed_runtime_nodes_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    removed_types: &[String],
) -> Result<(), AppError> {
    sqlx::query(
        "DELETE FROM xb_links
          WHERE tenant_id = $1
            AND subgraph_slug = 'main'
            AND (src_node_id IN (SELECT id FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = 'main' AND type_name = ANY($2))
              OR dst_node_id IN (SELECT id FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = 'main' AND type_name = ANY($2)))",
    )
    .bind(tenant_id)
    .bind(removed_types)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("cascade delete node links failed: {err}")))?;

    sqlx::query(
        "DELETE FROM xb_metric_series
          WHERE tenant_id = $1
            AND node_id IN (SELECT id FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = 'main' AND type_name = ANY($2))",
    )
    .bind(tenant_id)
    .bind(removed_types)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("cascade delete node metrics failed: {err}")))?;

    sqlx::query(
        "DELETE FROM xb_nodes
          WHERE tenant_id = $1 AND subgraph_slug = 'main' AND type_name = ANY($2)",
    )
    .bind(tenant_id)
    .bind(removed_types)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("cascade delete xb_nodes failed: {err}")))?;
    Ok(())
}

async fn apply_mappings_table_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    doc: &SchemaDoc,
) -> Result<BTreeMap<String, Uuid>, AppError> {
    let keep_names: Vec<String> = doc.mappings.iter().map(|m| m.name.clone()).collect();
    sqlx::query(
        "DELETE FROM xb_mappings
          WHERE tenant_id = $1 AND subgraph_slug = $2 AND NOT (name = ANY($3))",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .bind(&keep_names)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("delete removed xb_mappings failed: {err}")))?;

    if subgraph_slug == "main" {
        sqlx::query(
            "DELETE FROM ds_lineage
              WHERE tenant_id = $1
                AND src_kind = 'DATASET'
                AND dst_kind = 'NODE_TYPE'
                AND via LIKE 'mapping:%'",
        )
        .bind(tenant_id)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("clean mapping lineage failed: {err}")))?;
    }

    let mut id_by_name = BTreeMap::new();
    for m in &doc.mappings {
        let (dataset_id, ds_schema_version) =
            resolve_mapping_dataset_binding_tx(tx, tenant_id, m).await?;
        let spec_json = serde_json::to_value(m)
            .map_err(|err| AppError::Database(format!("serialize MappingSpec: {err}")))?;
        let authority_rank = m.authority_rank.clamp(1, 1000);

        let m_row = sqlx::query(
            "INSERT INTO xb_mappings (
                 tenant_id, subgraph_slug, name, dataset_id, node_type, spec, enabled,
                 schema_version, source_mode, live_connection_id, live_object_ref, authority_rank
             )
             VALUES ($1, $2, $3, $4, $5, $6, TRUE, $7, $8, $9, $10, $11)
             ON CONFLICT (tenant_id, subgraph_slug, name) DO UPDATE SET
                 dataset_id = EXCLUDED.dataset_id,
                 node_type = EXCLUDED.node_type,
                 spec = EXCLUDED.spec,
                 schema_version = EXCLUDED.schema_version,
                 source_mode = EXCLUDED.source_mode,
                 live_connection_id = EXCLUDED.live_connection_id,
                 live_object_ref = EXCLUDED.live_object_ref,
                 authority_rank = EXCLUDED.authority_rank,
                 updated_at = NOW()
             RETURNING id",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(&m.name)
        .bind(dataset_id)
        .bind(&m.node_type)
        .bind(spec_json)
        .bind(ds_schema_version)
        .bind(m.source_mode.as_str())
        .bind(m.live_connection_id)
        .bind(&m.live_object_ref)
        .bind(authority_rank)
        .fetch_one(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("upsert xb_mappings failed: {err}")))?;

        let mapping_id: Uuid = m_row.get("id");
        id_by_name.insert(m.name.clone(), mapping_id);

        if subgraph_slug == "main"
            && let Some(ds_id) = dataset_id
        {
            sqlx::query(
                "INSERT INTO ds_lineage (tenant_id, src_kind, src_id, dst_kind, dst_id, via)
                 VALUES ($1, 'DATASET', $2, 'NODE_TYPE', $3, $4)
                 ON CONFLICT (tenant_id, src_kind, src_id, dst_kind, dst_id)
                 DO UPDATE SET via = EXCLUDED.via",
            )
            .bind(tenant_id)
            .bind(ds_id.to_string())
            .bind(&m.node_type)
            .bind(format!("mapping:{}", m.name))
            .execute(&mut **tx)
            .await
            .map_err(|err| AppError::Database(format!("insert mapping lineage failed: {err}")))?;
        }
    }

    Ok(id_by_name)
}

async fn resolve_mapping_dataset_binding_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    m: &MappingSpec,
) -> Result<(Option<Uuid>, i32), AppError> {
    let ds_trimmed = m.dataset.trim();
    if m.source_mode == MappingSourceMode::FederatedLive && ds_trimmed.is_empty() {
        return Ok((None, 1));
    }
    let ds_uuid = Uuid::parse_str(ds_trimmed).ok();
    let ds_opt = sqlx::query(
        "SELECT id, schema_version FROM ds_datasets
          WHERE tenant_id = $1 AND (name = $2 OR ($3::uuid IS NOT NULL AND id = $3))
          LIMIT 1",
    )
    .bind(tenant_id)
    .bind(ds_trimmed)
    .bind(ds_uuid)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("resolve mapping dataset failed: {err}")))?;

    match ds_opt {
        Some(ds_row) => Ok((Some(ds_row.get("id")), ds_row.get("schema_version"))),
        None if m.source_mode == MappingSourceMode::FederatedLive => Ok((None, 1)),
        None => Err(AppError::bad(
            "MAPPING_INVALID",
            format!("dataset '{}' not found", m.dataset),
        )),
    }
}

struct PublishVersionRecord<'a> {
    draft: &'a SchemaDraft,
    new_version: i32,
    published_doc: &'a SchemaDoc,
    diff: &'a SchemaDiff,
    issues_json: &'a serde_json::Value,
    pass_count: i32,
    change_summary: &'a str,
    actor_user_id: Option<Uuid>,
}

async fn persist_published_version_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    rec: PublishVersionRecord<'_>,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO xb_schema_heads (tenant_id, subgraph_slug, current_version, updated_at)
         VALUES ($1, $2, $3, NOW())
         ON CONFLICT (tenant_id, subgraph_slug) DO UPDATE SET
             current_version = EXCLUDED.current_version,
             updated_at = NOW()",
    )
    .bind(tenant_id)
    .bind(&rec.draft.subgraph_slug)
    .bind(rec.new_version)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("update xb_schema_heads failed: {err}")))?;

    let doc_json = serde_json::to_value(rec.published_doc)
        .map_err(|err| AppError::Database(format!("serialize published SchemaDoc: {err}")))?;
    let diff_json = serde_json::to_value(rec.diff)
        .map_err(|err| AppError::Database(format!("serialize SchemaDiff: {err}")))?;

    sqlx::query(
        "INSERT INTO xb_schema_versions (
             tenant_id, subgraph_slug, version, schema_doc, diff, change_summary, published_by
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(tenant_id)
    .bind(&rec.draft.subgraph_slug)
    .bind(rec.new_version)
    .bind(doc_json)
    .bind(diff_json)
    .bind(rec.change_summary)
    .bind(rec.actor_user_id)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("insert xb_schema_versions failed: {err}")))?;

    sqlx::query(
        "UPDATE xb_schema_drafts
            SET status = 'PUBLISHED',
                issues = $1,
                pass_count = $2,
                updated_at = NOW()
          WHERE tenant_id = $3 AND id = $4",
    )
    .bind(rec.issues_json)
    .bind(rec.pass_count)
    .bind(tenant_id)
    .bind(rec.draft.id)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("mark draft PUBLISHED failed: {err}")))?;

    Ok(())
}

struct PublishJobContext<'a> {
    new_version: i32,
    prev_doc: &'a SchemaDoc,
    published_doc: &'a SchemaDoc,
    diff: &'a SchemaDiff,
    upserted_mappings: &'a BTreeMap<String, Uuid>,
}

async fn enqueue_main_publish_jobs_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    ctx: PublishJobContext<'_>,
) -> Result<(Vec<Uuid>, Vec<Uuid>), AppError> {
    let mut mapping_jobs = Vec::new();
    let mut changed_mapping_names: BTreeSet<&str> = BTreeSet::new();
    for m in &ctx.diff.mappings.added {
        changed_mapping_names.insert(m.as_str());
    }
    for m in &ctx.diff.mappings.changed {
        changed_mapping_names.insert(m.name.as_str());
    }

    for m_name in changed_mapping_names {
        if let Some(&mapping_id) = ctx.upserted_mappings.get(m_name) {
            let job = NewJob {
                kind: JobKind::MapMaterialize,
                payload: serde_json::json!({
                    "mapping_id": mapping_id,
                    "mode": "FULL",
                    "schema_version": ctx.new_version,
                }),
                priority: 0,
                max_attempts: 3,
                next_run_at: None,
                idempotency_key: Some(format!("map_pub:{mapping_id}:v{}", ctx.new_version)),
            };
            let job_id = enqueue_job_tx(tx, tenant_id, &job).await?;
            mapping_jobs.push(job_id);
        }
    }

    let mut aggregate_jobs = Vec::new();
    if rules_modified_in_publish(ctx.published_doc, ctx.diff) {
        let job = NewJob {
            kind: JobKind::GraphAggregate,
            payload: serde_json::json!({
                "full": true,
                "schema_version": ctx.new_version,
            }),
            priority: 0,
            max_attempts: 3,
            next_run_at: None,
            idempotency_key: Some(format!("graph_agg_pub:{tenant_id}:v{}", ctx.new_version)),
        };
        let job_id = enqueue_job_tx(tx, tenant_id, &job).await?;
        aggregate_jobs.push(job_id);
    }

    let newly_synced = newly_enabled_knowledge_types(ctx.prev_doc, ctx.published_doc);
    if !newly_synced.is_empty() {
        let job = NewJob {
            kind: JobKind::KnowledgeSync,
            payload: serde_json::json!({
                "type_names": newly_synced,
                "schema_version": ctx.new_version,
            }),
            priority: 0,
            max_attempts: 3,
            next_run_at: None,
            idempotency_key: Some(format!(
                "knowledge_sync_pub:{tenant_id}:v{}",
                ctx.new_version
            )),
        };
        let _ = enqueue_job_tx(tx, tenant_id, &job).await?;
    }

    Ok((mapping_jobs, aggregate_jobs))
}

fn rules_modified_in_publish(published_doc: &SchemaDoc, diff: &SchemaDiff) -> bool {
    for added_name in &diff.node_types.added {
        if let Some(nt) = published_doc
            .node_types
            .iter()
            .find(|n| n.name == *added_name)
            && (!nt.agg_rules.is_empty() || nt.derived_rules.iter().any(|r| r.enabled))
        {
            return true;
        }
    }
    for changed_nt in &diff.node_types.changed {
        if changed_nt
            .fields
            .iter()
            .any(|f| f.path.starts_with("agg_rules[") || f.path.starts_with("derived_rules["))
        {
            return true;
        }
    }
    for added_edge in &diff.edge_types.added {
        let edge_name = added_edge.split(':').next().unwrap_or(added_edge.as_str());
        if published_doc.edge_types.iter().any(|e| {
            e.name == edge_name
                && (!e.agg_rules.is_empty() || e.derived_rules.iter().any(|r| r.enabled))
        }) {
            return true;
        }
    }
    for changed_et in &diff.edge_types.changed {
        if changed_et
            .fields
            .iter()
            .any(|f| f.path.starts_with("agg_rules[") || f.path.starts_with("derived_rules["))
        {
            return true;
        }
    }
    false
}

fn newly_enabled_knowledge_types(prev_doc: &SchemaDoc, next_doc: &SchemaDoc) -> Vec<String> {
    let prev_synced: BTreeSet<&str> = prev_doc
        .node_types
        .iter()
        .filter(|n| n.sync_to_knowledge)
        .map(|n| n.name.as_str())
        .collect();
    next_doc
        .node_types
        .iter()
        .filter(|n| n.sync_to_knowledge && !prev_synced.contains(n.name.as_str()))
        .map(|n| n.name.clone())
        .collect()
}

fn decode_blue_node_row(row: &sqlx::postgres::PgRow) -> BlueNode {
    let p_val: serde_json::Value = row.get("properties");
    let properties = match p_val {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let m_val: serde_json::Value = row.get("metrics");
    let metrics: BTreeMap<String, f64> = serde_json::from_value(m_val).unwrap_or_default();
    let geo_lng: Option<f64> = row.get("geo_lng");
    let geo_lat: Option<f64> = row.get("geo_lat");
    let geo = match (geo_lng, geo_lat) {
        (Some(lng), Some(lat)) => Some(GeoPoint { lng, lat }),
        _ => None,
    };
    let geo_shape = row
        .try_get::<Option<serde_json::Value>, _>("geo_shape")
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok());
    BlueNode {
        id: row.get("id"),
        type_name: row.get("type_name"),
        node_key: row.get("node_key"),
        title: row.get("title"),
        properties,
        metrics,
        geo,
        geo_shape,
        source_dataset_id: row.get("source_dataset_id"),
        source_row_key: row.get("source_row_key"),
        row_version: row.get("row_version"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    }
}

fn parse_object_cursor(raw: &str) -> Result<(DateTime<Utc>, Uuid), AppError> {
    let (ts_part, id_part) = raw
        .split_once('|')
        .ok_or_else(|| AppError::bad("INVALID_ARGUMENT", "invalid pagination cursor"))?;
    let ts = DateTime::parse_from_rfc3339(ts_part)
        .map_err(|err| AppError::bad("INVALID_ARGUMENT", format!("invalid cursor ts: {err}")))?
        .with_timezone(&Utc);
    let id = Uuid::parse_str(id_part)
        .map_err(|err| AppError::bad("INVALID_ARGUMENT", format!("invalid cursor id: {err}")))?;
    Ok((ts, id))
}

impl PgStore {
    /// Queries paginated `xb_nodes` for a published domain object type (`/api/xblue/objects/{type_name}` & GraphQL).
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] on invalid `filter` JSON or `cursor`, or [`AppError::Database`] on SQL failure.
    pub async fn query_domain_objects_list(
        &self,
        tenant_id: &str,
        type_name: &str,
        query: &DomainObjectListQuery,
    ) -> Result<(Vec<BlueNode>, Option<String>), AppError> {
        self.query_domain_objects_list_as_of(tenant_id, type_name, query, None)
            .await
    }

    /// Queries paginated live (`xb_nodes`) or point-in-time (`xb_node_history` at `as_of`) domain objects (`03-STEP43` §43.0).
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] on invalid `filter` JSON or `cursor`, or [`AppError::Database`] on SQL failure.
    pub async fn query_domain_objects_list_as_of(
        &self,
        tenant_id: &str,
        type_name: &str,
        query: &DomainObjectListQuery,
        as_of: Option<DateTime<Utc>>,
    ) -> Result<(Vec<BlueNode>, Option<String>), AppError> {
        let limit = query.limit.unwrap_or(50).clamp(1, 200);
        let fetch_limit = i64::from(limit).saturating_add(1);

        let filter_json: Option<serde_json::Value> = match query.filter.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => {
                let parsed: serde_json::Value = serde_json::from_str(s).map_err(|err| {
                    AppError::bad("INVALID_ARGUMENT", format!("invalid filter JSON: {err}"))
                })?;
                if !parsed.is_object() {
                    return Err(AppError::bad(
                        "INVALID_ARGUMENT",
                        "filter must be a JSON object",
                    ));
                }
                Some(parsed)
            }
            _ => None,
        };

        let cursor_pair = match query.cursor.as_deref().map(str::trim) {
            Some(c) if !c.is_empty() => Some(parse_object_cursor(c)?),
            _ => None,
        };

        let q_like = query
            .q
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{s}%"));

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let rows = fetch_domain_object_rows_tx(
            &mut tx,
            tenant_id,
            type_name,
            q_like.as_deref(),
            filter_json.as_ref(),
            cursor_pair,
            (fetch_limit, as_of),
        )
        .await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit query_domain_objects_list tx failed: {err}"))
        })?;

        let limit_usize = usize::try_from(limit).unwrap_or(50);
        let mut nodes: Vec<BlueNode> = rows.iter().map(decode_blue_node_row).collect();
        let next_cursor = if nodes.len() > limit_usize {
            nodes.truncate(limit_usize);
            nodes
                .last()
                .map(|last| format!("{}|{}", last.updated_at.to_rfc3339(), last.id))
        } else {
            None
        };

        Ok((nodes, next_cursor))
    }

    /// Fetches a single runtime `BlueNode` by `(tenant_id, type_name, node_key)`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if querying `xb_nodes` fails.
    pub async fn get_domain_object_by_key(
        &self,
        tenant_id: &str,
        type_name: &str,
        node_key: &str,
    ) -> Result<Option<BlueNode>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let row_opt = sqlx::query(
            "SELECT id, type_name, node_key, title, properties, metrics,
                    geo_lng, geo_lat, source_dataset_id, source_row_key,
                    row_version, created_at, updated_at
               FROM xb_nodes
              WHERE tenant_id = $1 AND subgraph_slug = 'main' AND type_name = $2 AND node_key = $3",
        )
        .bind(tenant_id)
        .bind(type_name)
        .bind(node_key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("get domain object by key failed: {err}")))?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit get_domain_object_by_key tx failed: {err}"))
        })?;

        Ok(row_opt.as_ref().map(decode_blue_node_row))
    }

    /// Batches 1-hop neighbor lookups across multiple parent node IDs into one `ANY($3)` SQL query per
    /// `(link_type, direction, target_type)` group (`06-STEP05-06` §05.6 N+1 elimination).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if executing batched neighbor queries fails.
    pub async fn batch_load_neighbors(
        &self,
        tenant_id: &str,
        keys: &[NeighborBatchKey],
    ) -> Result<HashMap<NeighborBatchKey, Vec<BlueNode>>, AppError> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }

        let mut groups: HashMap<(String, LinkDirection, String), (Vec<Uuid>, u32)> = HashMap::new();
        for k in keys {
            let entry = groups
                .entry((k.link_type.clone(), k.direction, k.target_type.clone()))
                .or_insert_with(|| (Vec::new(), 1));
            if !entry.0.contains(&k.parent_id) {
                entry.0.push(k.parent_id);
            }
            entry.1 = entry.1.max(k.limit.clamp(1, 200));
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let mut by_parent_group: HashMap<(Uuid, String, LinkDirection, String), Vec<BlueNode>> =
            HashMap::new();

        for ((link_type, direction, target_type), (parent_ids, max_limit)) in groups {
            let rows = sqlx::query(batch_neighbor_sql(direction))
                .bind(tenant_id)
                .bind(&link_type)
                .bind(&parent_ids)
                .bind(&target_type)
                .bind(i64::from(max_limit))
                .fetch_all(&mut *tx)
                .await
                .map_err(|err| {
                    AppError::Database(format!("batch_load_neighbors query failed: {err}"))
                })?;

            for r in rows {
                let pid: Uuid = r.get("parent_id");
                let node = decode_blue_node_row(&r);
                by_parent_group
                    .entry((pid, link_type.clone(), direction, target_type.clone()))
                    .or_default()
                    .push(node);
            }
        }

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit batch_load_neighbors tx failed: {err}"))
        })?;

        let mut result = HashMap::with_capacity(keys.len());
        for k in keys {
            let cap = usize::try_from(k.limit.clamp(1, 200)).unwrap_or(50);
            let items = by_parent_group
                .get(&(
                    k.parent_id,
                    k.link_type.clone(),
                    k.direction,
                    k.target_type.clone(),
                ))
                .map_or_default(|list| list.iter().take(cap).cloned().collect());
            result.insert(k.clone(), items);
        }
        Ok(result)
    }
}

const fn batch_neighbor_sql(direction: LinkDirection) -> &'static str {
    match direction {
        LinkDirection::Out => {
            "SELECT sub.parent_id, sub.id, sub.type_name, sub.node_key, sub.title,
                    sub.properties, sub.metrics, sub.geo_lng, sub.geo_lat,
                    sub.source_dataset_id, sub.source_row_key, sub.row_version,
                    sub.created_at, sub.updated_at
               FROM (
                   SELECT l.src_node_id AS parent_id,
                          n.id, n.type_name, n.node_key, n.title,
                          n.properties, n.metrics, n.geo_lng, n.geo_lat,
                          n.source_dataset_id, n.source_row_key, n.row_version,
                          n.created_at, n.updated_at,
                          ROW_NUMBER() OVER (PARTITION BY l.src_node_id ORDER BY n.node_key ASC, n.id ASC) AS rn
                     FROM xb_links l
                     JOIN xb_nodes n ON n.tenant_id = l.tenant_id AND n.id = l.dst_node_id
                    WHERE l.tenant_id = $1
                      AND l.subgraph_slug = 'main'
                      AND n.subgraph_slug = 'main'
                      AND l.link_type = $2
                      AND l.src_node_id = ANY($3)
                      AND n.type_name = $4
               ) sub
              WHERE sub.rn <= $5
              ORDER BY sub.parent_id, sub.rn"
        }
        LinkDirection::In => {
            "SELECT sub.parent_id, sub.id, sub.type_name, sub.node_key, sub.title,
                    sub.properties, sub.metrics, sub.geo_lng, sub.geo_lat,
                    sub.source_dataset_id, sub.source_row_key, sub.row_version,
                    sub.created_at, sub.updated_at
               FROM (
                   SELECT l.dst_node_id AS parent_id,
                          n.id, n.type_name, n.node_key, n.title,
                          n.properties, n.metrics, n.geo_lng, n.geo_lat,
                          n.source_dataset_id, n.source_row_key, n.row_version,
                          n.created_at, n.updated_at,
                          ROW_NUMBER() OVER (PARTITION BY l.dst_node_id ORDER BY n.node_key ASC, n.id ASC) AS rn
                     FROM xb_links l
                     JOIN xb_nodes n ON n.tenant_id = l.tenant_id AND n.id = l.src_node_id
                    WHERE l.tenant_id = $1
                      AND l.subgraph_slug = 'main'
                      AND n.subgraph_slug = 'main'
                      AND l.link_type = $2
                      AND l.dst_node_id = ANY($3)
                      AND n.type_name = $4
               ) sub
              WHERE sub.rn <= $5
              ORDER BY sub.parent_id, sub.rn"
        }
    }
}

impl StudioRepository for PgStore {
    async fn list_subgraphs(&self, tenant_id: &str) -> Result<Vec<SubgraphInfo>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        ensure_main_subgraph_tx(&mut tx, tenant_id).await?;

        let rows = sqlx::query(
            "SELECT s.id, s.slug, s.display_name, s.description, s.owner_dept,
                    s.is_main, s.is_dev_sandbox, s.source_template_id, s.last_reset_at,
                    s.created_by, s.created_at, s.updated_at,
                    COALESCE(h.current_version, 0) AS current_version
               FROM xb_subgraphs s
               LEFT JOIN xb_schema_heads h
                 ON h.tenant_id = s.tenant_id AND h.subgraph_slug = s.slug
              WHERE s.tenant_id = $1
              ORDER BY s.is_main DESC, s.created_at ASC, s.slug ASC",
        )
        .bind(tenant_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("list_subgraphs failed: {err}")))?;

        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit list_subgraphs tx failed: {err}")))?;

        Ok(rows.iter().map(decode_subgraph_info).collect())
    }

    async fn create_subgraph(
        &self,
        tenant_id: &str,
        actor_user_id: Option<Uuid>,
        req: CreateSubgraphRequest,
    ) -> Result<SubgraphInfo, AppError> {
        let slug = req.slug.trim();
        if slug == "main" {
            return Err(AppError::Conflict("NAME_TAKEN"));
        }
        if !is_valid_subgraph_slug(slug) {
            return Err(AppError::bad(
                "NAME_INVALID",
                "subgraph slug must match ^[a-z][a-z0-9_-]{0,62}$",
            ));
        }
        let display_name = req.display_name.trim();
        if display_name.is_empty() || display_name.chars().count() > 64 {
            return Err(AppError::bad(
                "NAME_INVALID",
                "display_name must be between 1 and 64 characters",
            ));
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        ensure_main_subgraph_tx(&mut tx, tenant_id).await?;

        let insert_res = sqlx::query(
            "INSERT INTO xb_subgraphs (
                 tenant_id, slug, display_name, description, owner_dept, is_main,
                 is_dev_sandbox, source_template_id, created_by
             )
             VALUES ($1, $2, $3, $4, $5, FALSE, $6, $7, $8)
             RETURNING id, slug, display_name, description, owner_dept, is_main,
                       is_dev_sandbox, source_template_id, last_reset_at,
                       created_by, created_at, updated_at, 0 AS current_version",
        )
        .bind(tenant_id)
        .bind(slug)
        .bind(display_name)
        .bind(req.description.trim())
        .bind(req.owner_dept.trim())
        .bind(req.is_dev_sandbox)
        .bind(&req.source_template_id)
        .bind(actor_user_id)
        .fetch_one(&mut *tx)
        .await;

        let mut info = match insert_res {
            Ok(row) => decode_subgraph_info(&row),
            Err(err) if is_unique_violation(&err) => {
                return Err(AppError::Conflict("NAME_TAKEN"));
            }
            Err(err) => {
                return Err(AppError::Database(format!(
                    "insert xb_subgraphs failed: {err}"
                )));
            }
        };

        sqlx::query(
            "INSERT INTO xb_schema_heads (tenant_id, subgraph_slug, current_version)
             VALUES ($1, $2, 0)
             ON CONFLICT (tenant_id, subgraph_slug) DO NOTHING",
        )
        .bind(tenant_id)
        .bind(slug)
        .execute(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("init subgraph head failed: {err}")))?;

        let should_seed = req.seed_from_main
            || req
                .seed_node_types
                .as_ref()
                .is_some_and(|list| !list.is_empty());
        if should_seed {
            let seeded_ver =
                seed_subgraph_from_main_tx(&mut tx, tenant_id, slug, actor_user_id, &req).await?;
            info.current_version = seeded_ver;
        }

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit create_subgraph tx failed: {err}"))
        })?;
        Ok(info)
    }

    async fn update_subgraph(
        &self,
        tenant_id: &str,
        slug: &str,
        req: UpdateSubgraphRequest,
    ) -> Result<SubgraphInfo, AppError> {
        if let Some(dn) = &req.display_name {
            let trimmed = dn.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 64 {
                return Err(AppError::bad(
                    "NAME_INVALID",
                    "display_name must be between 1 and 64 characters",
                ));
            }
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        ensure_main_subgraph_tx(&mut tx, tenant_id).await?;

        let row = sqlx::query(
            "UPDATE xb_subgraphs s
                SET display_name = COALESCE($3, s.display_name),
                    description  = COALESCE($4, s.description),
                    owner_dept   = COALESCE($5, s.owner_dept),
                    updated_at   = NOW()
              WHERE s.tenant_id = $1 AND s.slug = $2
             RETURNING s.id, s.slug, s.display_name, s.description, s.owner_dept,
                       s.is_main, s.is_dev_sandbox, s.source_template_id, s.last_reset_at,
                       s.created_by, s.created_at, s.updated_at,
                       COALESCE((SELECT current_version FROM xb_schema_heads h
                                  WHERE h.tenant_id = s.tenant_id AND h.subgraph_slug = s.slug), 0) AS current_version",
        )
        .bind(tenant_id)
        .bind(slug)
        .bind(req.display_name.as_deref().map(str::trim))
        .bind(req.description.as_deref().map(str::trim))
        .bind(req.owner_dept.as_deref().map(str::trim))
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("update xb_subgraphs failed: {err}")))?
        .ok_or(AppError::NotFound("SUBGRAPH_NOT_FOUND"))?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit update_subgraph tx failed: {err}"))
        })?;
        Ok(decode_subgraph_info(&row))
    }

    async fn delete_subgraph(&self, tenant_id: &str, slug: &str) -> Result<(), AppError> {
        if slug == "main" {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "enterprise main subgraph cannot be deleted",
            ));
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _ = require_subgraph_exists_tx(&mut tx, tenant_id, slug).await?;

        for stmt in [
            "DELETE FROM xb_metric_series WHERE tenant_id = $1 AND node_id IN (SELECT id FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = $2)",
            "DELETE FROM xb_links WHERE tenant_id = $1 AND subgraph_slug = $2",
            "DELETE FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = $2",
            "DELETE FROM xb_mappings WHERE tenant_id = $1 AND subgraph_slug = $2",
            "DELETE FROM xb_edge_types WHERE tenant_id = $1 AND subgraph_slug = $2",
            "DELETE FROM xb_node_types WHERE tenant_id = $1 AND subgraph_slug = $2",
            "DELETE FROM xb_schema_drafts WHERE tenant_id = $1 AND subgraph_slug = $2",
            "DELETE FROM xb_schema_versions WHERE tenant_id = $1 AND subgraph_slug = $2",
            "DELETE FROM xb_schema_heads WHERE tenant_id = $1 AND subgraph_slug = $2",
            "DELETE FROM xb_subgraphs WHERE tenant_id = $1 AND slug = $2",
        ] {
            sqlx::query(stmt)
                .bind(tenant_id)
                .bind(slug)
                .execute(&mut *tx)
                .await
                .map_err(|err| {
                    AppError::Database(format!("delete subgraph cascade failed: {err}"))
                })?;
        }

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit delete_subgraph tx failed: {err}"))
        })?;
        Ok(())
    }

    async fn reset_dev_subgraph_nodes(
        &self,
        tenant_id: &str,
        slug: &str,
        web_base_url: Option<&str>,
    ) -> Result<DevSubgraphResetResponse, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        ensure_main_subgraph_tx(&mut tx, tenant_id).await?;

        let meta_row = sqlx::query(
            "SELECT is_main, is_dev_sandbox
               FROM xb_subgraphs
              WHERE tenant_id = $1 AND slug = $2
              FOR UPDATE",
        )
        .bind(tenant_id)
        .bind(slug)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("lock xb_subgraphs for reset failed: {err}")))?
        .ok_or(AppError::NotFound("SUBGRAPH_NOT_FOUND"))?;

        let is_main: bool = meta_row.get("is_main");
        let is_dev_sandbox: bool = meta_row.get("is_dev_sandbox");
        if is_main || !is_dev_sandbox {
            return Err(AppError::bad(
                "DEV_SANDBOX_REQUIRED",
                "target subgraph must be a non-main dev sandbox",
            ));
        }

        let series_res = sqlx::query(
            "DELETE FROM xb_metric_series
              WHERE tenant_id = $1
                AND node_id IN (SELECT id FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = $2)",
        )
        .bind(tenant_id)
        .bind(slug)
        .execute(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("reset sandbox xb_metric_series failed: {err}")))?;

        let links_res =
            sqlx::query("DELETE FROM xb_links WHERE tenant_id = $1 AND subgraph_slug = $2")
                .bind(tenant_id)
                .bind(slug)
                .execute(&mut *tx)
                .await
                .map_err(|err| {
                    AppError::Database(format!("reset sandbox xb_links failed: {err}"))
                })?;

        let nodes_res =
            sqlx::query("DELETE FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = $2")
                .bind(tenant_id)
                .bind(slug)
                .execute(&mut *tx)
                .await
                .map_err(|err| {
                    AppError::Database(format!("reset sandbox xb_nodes failed: {err}"))
                })?;

        let reset_row = sqlx::query(
            "UPDATE xb_subgraphs
                SET last_reset_at = NOW(), updated_at = NOW()
              WHERE tenant_id = $1 AND slug = $2
             RETURNING last_reset_at",
        )
        .bind(tenant_id)
        .bind(slug)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| {
            AppError::Database(format!("update xb_subgraphs.last_reset_at failed: {err}"))
        })?;
        let last_reset_at: DateTime<Utc> = reset_row.get("last_reset_at");

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit reset_dev_subgraph_nodes tx failed: {err}"))
        })?;

        Ok(DevSubgraphResetResponse {
            subgraph_slug: String::from(slug),
            nodes_deleted: nodes_res.rows_affected(),
            links_deleted: links_res.rows_affected(),
            series_points_deleted: series_res.rows_affected(),
            last_reset_at,
            deep_links: resolve_deep_links(web_base_url, None, slug, None, None, None),
        })
    }

    async fn get_published_schema(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
    ) -> Result<PublishedSchemaResponse, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let version = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let doc = load_schema_doc_tx(&mut tx, tenant_id, subgraph_slug).await?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit get_published_schema tx failed: {err}"))
        })?;

        Ok(PublishedSchemaResponse {
            subgraph_slug: String::from(subgraph_slug),
            version,
            doc,
        })
    }

    async fn save_schema_direct(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        actor_user_id: Option<Uuid>,
        req: SaveSchemaDirectRequest,
    ) -> Result<PublishedSchemaResponse, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let head_ver = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;

        let draft = insert_draft_tx(
            &mut tx,
            tenant_id,
            subgraph_slug,
            actor_user_id,
            CreateDraftRequest {
                title: String::from("direct schema save"),
                base_version: Some(req.base_version.unwrap_or(head_ver)),
                schema_doc: req.doc,
                source: Some(DraftSource::Manual),
                ai_context: None,
                subgraph_slug: None,
            },
        )
        .await?;

        let pub_resp = publish_draft_tx(
            &mut tx,
            tenant_id,
            draft.id,
            actor_user_id,
            &PublishDraftRequest {
                change_summary: req
                    .change_summary
                    .unwrap_or_else(|| String::from("direct schema save")),
                force: req.force,
                cascade: req.cascade,
            },
        )
        .await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit save_schema_direct tx failed: {err}"))
        })?;

        Ok(PublishedSchemaResponse {
            subgraph_slug: pub_resp.subgraph_slug,
            version: pub_resp.version,
            doc: pub_resp.schema_doc,
        })
    }

    async fn load_validation_context(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
    ) -> Result<ValidationContext, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let ctx = load_validation_context_tx(&mut tx, tenant_id, subgraph_slug).await?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit load_validation_context tx failed: {err}"))
        })?;
        Ok(ctx)
    }

    async fn list_schema_versions(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
    ) -> Result<Vec<SchemaVersionSummary>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _ = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;

        let rows = sqlx::query(
            "SELECT id, subgraph_slug, version, change_summary, published_by, published_at
               FROM xb_schema_versions
              WHERE tenant_id = $1 AND subgraph_slug = $2
              ORDER BY version DESC",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("list_schema_versions failed: {err}")))?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit list_schema_versions tx failed: {err}"))
        })?;

        Ok(rows
            .into_iter()
            .map(|r| SchemaVersionSummary {
                id: r.get("id"),
                subgraph_slug: r.get("subgraph_slug"),
                version: r.get("version"),
                change_summary: r.get("change_summary"),
                published_by: r.get("published_by"),
                published_at: r.get("published_at"),
            })
            .collect())
    }

    async fn get_schema_version(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        version: i32,
    ) -> Result<Option<SchemaVersionDetail>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _ = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;

        let row_opt = sqlx::query(
            "SELECT id, subgraph_slug, version, schema_doc, diff,
                    change_summary, published_by, published_at
               FROM xb_schema_versions
              WHERE tenant_id = $1 AND subgraph_slug = $2 AND version = $3",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(version)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("get_schema_version failed: {err}")))?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit get_schema_version tx failed: {err}"))
        })?;

        let Some(r) = row_opt else {
            return Ok(None);
        };
        let schema_doc: SchemaDoc = serde_json::from_value(r.get("schema_doc"))
            .map_err(|err| AppError::Database(format!("decode version schema_doc: {err}")))?;
        let diff: SchemaDiff = serde_json::from_value(r.get("diff")).unwrap_or_default();

        Ok(Some(SchemaVersionDetail {
            id: r.get("id"),
            subgraph_slug: r.get("subgraph_slug"),
            version: r.get("version"),
            schema_doc,
            diff,
            change_summary: r.get("change_summary"),
            published_by: r.get("published_by"),
            published_at: r.get("published_at"),
        }))
    }

    async fn diff_schema_versions(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        from_version: i32,
        to_version: i32,
    ) -> Result<SchemaDiff, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _ = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;

        let from_doc =
            fetch_version_doc_tx(&mut tx, tenant_id, subgraph_slug, from_version).await?;
        let to_doc = fetch_version_doc_tx(&mut tx, tenant_id, subgraph_slug, to_version).await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit diff_schema_versions tx failed: {err}"))
        })?;

        Ok(diff_schema(&from_doc, &to_doc))
    }

    async fn restore_schema_version(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        version: i32,
        actor_user_id: Option<Uuid>,
    ) -> Result<SchemaDraft, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let head_ver = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let target_doc = fetch_version_doc_tx(&mut tx, tenant_id, subgraph_slug, version).await?;

        let draft = insert_draft_tx(
            &mut tx,
            tenant_id,
            subgraph_slug,
            actor_user_id,
            CreateDraftRequest {
                title: format!("Restore v{version}"),
                base_version: Some(head_ver),
                schema_doc: target_doc,
                source: Some(DraftSource::Restore),
                ai_context: None,
                subgraph_slug: None,
            },
        )
        .await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit restore_schema_version tx failed: {err}"))
        })?;
        Ok(draft)
    }

    async fn list_drafts(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        status: Option<DraftStatus>,
    ) -> Result<Vec<SchemaDraft>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _ = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;

        let rows = sqlx::query(
            "SELECT * FROM xb_schema_drafts
              WHERE tenant_id = $1
                AND subgraph_slug = $2
                AND ($3::text IS NULL OR status = $3)
              ORDER BY updated_at DESC",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(status.map(DraftStatus::as_str))
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("list_drafts failed: {err}")))?;

        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit list_drafts tx failed: {err}")))?;

        rows.iter().map(decode_draft_row).collect()
    }

    async fn get_draft(
        &self,
        tenant_id: &str,
        draft_id: Uuid,
    ) -> Result<Option<SchemaDraft>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let row_opt =
            sqlx::query("SELECT * FROM xb_schema_drafts WHERE tenant_id = $1 AND id = $2")
                .bind(tenant_id)
                .bind(draft_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|err| AppError::Database(format!("get_draft failed: {err}")))?;

        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit get_draft tx failed: {err}")))?;

        row_opt.as_ref().map(decode_draft_row).transpose()
    }

    async fn create_draft(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        actor_user_id: Option<Uuid>,
        req: CreateDraftRequest,
    ) -> Result<SchemaDraft, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let draft = insert_draft_tx(&mut tx, tenant_id, subgraph_slug, actor_user_id, req).await?;
        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit create_draft tx failed: {err}")))?;
        Ok(draft)
    }

    async fn update_draft(
        &self,
        tenant_id: &str,
        draft_id: Uuid,
        req: UpdateDraftRequest,
    ) -> Result<SchemaDraft, AppError> {
        if let Some(t) = &req.title {
            let trimmed = t.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 128 {
                return Err(AppError::bad(
                    "NAME_INVALID",
                    "draft title must be between 1 and 128 characters",
                ));
            }
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let existing_row = sqlx::query(
            "SELECT * FROM xb_schema_drafts WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(tenant_id)
        .bind(draft_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("select draft for update failed: {err}")))?
        .ok_or(AppError::NotFound("DRAFT_NOT_FOUND"))?;

        let existing = decode_draft_row(&existing_row)?;
        if existing.status != DraftStatus::Draft {
            return Err(AppError::Conflict("VERSION_CONFLICT"));
        }

        let ctx = load_validation_context_tx(&mut tx, tenant_id, &existing.subgraph_slug).await?;
        let val_summary = validate_with_metrics(&req.schema_doc, &ctx);
        let pass_count_i32 = i32::try_from(val_summary.pass_count).unwrap_or(i32::MAX);
        let doc_json = serde_json::to_value(&req.schema_doc).map_err(|err| {
            AppError::bad("INVALID_ARGUMENT", format!("invalid schema_doc: {err}"))
        })?;
        let issues_json = serde_json::to_value(&val_summary.issues)
            .map_err(|err| AppError::Database(format!("serialize draft issues: {err}")))?;

        let updated_row = sqlx::query(
            "UPDATE xb_schema_drafts
                SET title = COALESCE($3, title),
                    schema_doc = $4,
                    issues = $5,
                    pass_count = $6,
                    updated_at = NOW()
              WHERE tenant_id = $1 AND id = $2
             RETURNING *",
        )
        .bind(tenant_id)
        .bind(draft_id)
        .bind(req.title.as_deref().map(str::trim))
        .bind(doc_json)
        .bind(issues_json)
        .bind(pass_count_i32)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("update xb_schema_drafts failed: {err}")))?;

        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit update_draft tx failed: {err}")))?;
        decode_draft_row(&updated_row)
    }

    async fn discard_draft(
        &self,
        tenant_id: &str,
        draft_id: Uuid,
    ) -> Result<SchemaDraft, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let existing_row = sqlx::query(
            "SELECT * FROM xb_schema_drafts WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(tenant_id)
        .bind(draft_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("select draft for discard failed: {err}")))?
        .ok_or(AppError::NotFound("DRAFT_NOT_FOUND"))?;

        let existing = decode_draft_row(&existing_row)?;
        if existing.status != DraftStatus::Draft {
            return Err(AppError::Conflict("VERSION_CONFLICT"));
        }

        let row = sqlx::query(
            "UPDATE xb_schema_drafts
                SET status = 'DISCARDED', updated_at = NOW()
              WHERE tenant_id = $1 AND id = $2
             RETURNING *",
        )
        .bind(tenant_id)
        .bind(draft_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("discard draft failed: {err}")))?;

        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit discard_draft tx failed: {err}")))?;
        decode_draft_row(&row)
    }

    async fn publish_draft(
        &self,
        tenant_id: &str,
        draft_id: Uuid,
        actor_user_id: Option<Uuid>,
        req: PublishDraftRequest,
    ) -> Result<PublishDraftResponse, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let resp = publish_draft_tx(&mut tx, tenant_id, draft_id, actor_user_id, &req).await?;
        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit publish_draft tx failed: {err}")))?;
        Ok(resp)
    }

    async fn preview_subgraph_merge(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        req: MergePreviewRequest,
    ) -> Result<MergePreview, AppError> {
        if subgraph_slug == "main" {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "cannot preview merging main into itself",
            ));
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let main_version = require_subgraph_exists_tx(&mut tx, tenant_id, "main").await?;
        let sub_version = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let main_doc = load_schema_doc_tx(&mut tx, tenant_id, "main").await?;
        let sub_doc = load_schema_doc_tx(&mut tx, tenant_id, subgraph_slug).await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit preview_subgraph_merge tx failed: {err}"))
        })?;

        Ok(preview_merge(
            subgraph_slug,
            sub_version,
            &sub_doc,
            main_version,
            &main_doc,
            &req,
            None,
        ))
    }

    async fn merge_subgraph_into_main(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        actor_user_id: Option<Uuid>,
        req: MergeSubgraphRequest,
    ) -> Result<PublishDraftResponse, AppError> {
        if subgraph_slug == "main" {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "cannot merge main into itself",
            ));
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let main_version = require_subgraph_exists_tx(&mut tx, tenant_id, "main").await?;
        let sub_version = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;

        if let Some(expected_main) = req.base_main_version
            && expected_main != main_version
        {
            return Err(AppError::Conflict("VERSION_CONFLICT"));
        }

        let sub_doc = load_schema_doc_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let main_doc = load_schema_doc_tx(&mut tx, tenant_id, "main").await?;

        let merged_doc = apply_merge(subgraph_slug, &sub_doc, &main_doc, &req, None)?;
        let summary = if req.change_summary.trim().is_empty() {
            format!("merge subgraph {subgraph_slug}@v{sub_version}")
        } else {
            req.change_summary.trim().to_owned()
        };

        let merge_draft = insert_draft_tx(
            &mut tx,
            tenant_id,
            "main",
            actor_user_id,
            CreateDraftRequest {
                title: format!("Merge {subgraph_slug}@v{sub_version}"),
                base_version: Some(main_version),
                schema_doc: merged_doc,
                source: Some(DraftSource::Merge),
                ai_context: Some(serde_json::json!({
                    "source_subgraph": subgraph_slug,
                    "source_version": sub_version,
                    "default_strategy": req.default_strategy,
                })),
                subgraph_slug: None,
            },
        )
        .await?;

        let resp = publish_draft_tx(
            &mut tx,
            tenant_id,
            merge_draft.id,
            actor_user_id,
            &PublishDraftRequest {
                change_summary: summary,
                force: req.force,
                cascade: false,
            },
        )
        .await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit merge_subgraph_into_main tx failed: {err}"))
        })?;
        Ok(resp)
    }

    async fn list_mappings(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
    ) -> Result<Vec<MappingRecord>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _ = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;

        let rows = sqlx::query(
            "SELECT m.*, d.name AS dataset_name
               FROM xb_mappings m
               LEFT JOIN ds_datasets d ON d.tenant_id = m.tenant_id AND d.id = m.dataset_id
              WHERE m.tenant_id = $1 AND m.subgraph_slug = $2
              ORDER BY m.created_at ASC, m.name ASC",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("list_mappings failed: {err}")))?;

        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit list_mappings tx failed: {err}")))?;

        rows.iter().map(decode_mapping_row).collect()
    }

    async fn get_mapping(
        &self,
        tenant_id: &str,
        mapping_id: Uuid,
    ) -> Result<Option<MappingRecord>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let row_opt = sqlx::query(
            "SELECT m.*, d.name AS dataset_name
               FROM xb_mappings m
               LEFT JOIN ds_datasets d ON d.tenant_id = m.tenant_id AND d.id = m.dataset_id
              WHERE m.tenant_id = $1 AND m.id = $2",
        )
        .bind(tenant_id)
        .bind(mapping_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("get_mapping failed: {err}")))?;

        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit get_mapping tx failed: {err}")))?;

        row_opt.as_ref().map(decode_mapping_row).transpose()
    }

    async fn list_mapping_runs(
        &self,
        tenant_id: &str,
        mapping_id: Uuid,
        limit: u32,
    ) -> Result<Vec<MappingRunRecord>, AppError> {
        let capped = i64::from(limit.clamp(1, 200));
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;

        let exists = sqlx::query("SELECT 1 FROM xb_mappings WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(mapping_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|err| AppError::Database(format!("check mapping exists failed: {err}")))?;
        if exists.is_none() {
            return Err(AppError::NotFound("MAPPING_NOT_FOUND"));
        }

        let rows = sqlx::query(
            "SELECT * FROM xb_mapping_runs
              WHERE tenant_id = $1 AND mapping_id = $2
              ORDER BY started_at DESC
              LIMIT $3",
        )
        .bind(tenant_id)
        .bind(mapping_id)
        .bind(capped)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("list_mapping_runs failed: {err}")))?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit list_mapping_runs tx failed: {err}"))
        })?;

        rows.iter().map(decode_mapping_run_row).collect()
    }

    async fn enqueue_mapping_run(
        &self,
        tenant_id: &str,
        mapping_id: Uuid,
        req: TriggerMappingRunRequest,
    ) -> Result<TriggerMappingRunResponse, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _row = sqlx::query("SELECT id FROM xb_mappings WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(mapping_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|err| AppError::Database(format!("select mapping for run failed: {err}")))?
            .ok_or(AppError::NotFound("MAPPING_NOT_FOUND"))?;

        let job = NewJob {
            kind: JobKind::MapMaterialize,
            payload: serde_json::json!({
                "mapping_id": mapping_id,
                "mode": req.mode.as_str(),
            }),
            priority: 0,
            max_attempts: 3,
            next_run_at: None,
            idempotency_key: None,
        };
        let job_id = enqueue_job_tx(&mut tx, tenant_id, &job).await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit enqueue_mapping_run tx failed: {err}"))
        })?;

        Ok(TriggerMappingRunResponse {
            job_id,
            mapping_id,
            mode: req.mode,
        })
    }

    async fn load_doc_entity_groups(
        &self,
        tenant_id: &str,
        doc_ids: &[Uuid],
    ) -> Result<Vec<DocEntityGroup>, AppError> {
        if doc_ids.is_empty() {
            return Ok(Vec::new());
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let ent_rows = sqlx::query(
            "SELECT DISTINCT ent.id, ent.name, ent.entity_type, ent.occur_count
               FROM hg_paras p
               JOIN hg_edges m
                 ON m.tenant_id = p.tenant_id AND m.src_id = p.id AND m.rel_type = 'MENTIONS'
                AND m.valid_to IS NULL
               JOIN hg_entities ent
                 ON ent.tenant_id = p.tenant_id AND ent.id = m.dst_id
              WHERE p.tenant_id = $1
                AND p.doc_id = ANY($2)
              ORDER BY ent.entity_type ASC, ent.occur_count DESC, ent.name ASC",
        )
        .bind(tenant_id)
        .bind(doc_ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("load_doc_entity_groups entities: {err}")))?;

        let mut entity_ids = Vec::with_capacity(ent_rows.len());
        let mut groups: BTreeMap<String, DocEntityGroup> = BTreeMap::new();
        for r in ent_rows {
            let eid: Uuid = r.get("id");
            let name: String = r.get("name");
            let etype: String = r.get("entity_type");
            entity_ids.push(eid);
            let g = groups
                .entry(etype.clone())
                .or_insert_with(|| DocEntityGroup {
                    entity_type: etype,
                    entity_names: Vec::new(),
                    relations: Vec::new(),
                });
            if g.entity_names.len() < 20 && !g.entity_names.contains(&name) {
                g.entity_names.push(name);
            }
        }

        if !entity_ids.is_empty() {
            let rel_rows = sqlx::query(
                "SELECT e1.entity_type AS src_type,
                        e2.entity_type AS dst_type,
                        COALESCE(rel.fact, '') AS fact
                   FROM hg_edges rel
                   JOIN hg_entities e1 ON e1.tenant_id = rel.tenant_id AND e1.id = rel.src_id
                   JOIN hg_entities e2 ON e2.tenant_id = rel.tenant_id AND e2.id = rel.dst_id
                  WHERE rel.tenant_id = $1
                    AND rel.rel_type = 'RELATES'
                    AND rel.valid_to IS NULL
                    AND rel.src_id = ANY($2)
                    AND rel.dst_id = ANY($2)
                  ORDER BY rel.weight DESC
                  LIMIT 100",
            )
            .bind(tenant_id)
            .bind(&entity_ids)
            .fetch_all(&mut *tx)
            .await
            .map_err(|err| {
                AppError::Database(format!("load_doc_entity_groups relations: {err}"))
            })?;

            for r in rel_rows {
                let src_t: String = r.get("src_type");
                let dst_t: String = r.get("dst_type");
                let fact: String = r.get("fact");
                if let Some(g) = groups.get_mut(&src_t)
                    && g.relations.len() < 15
                {
                    g.relations.push((src_t, dst_t, fact));
                }
            }
        }

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit load_doc_entity_groups tx failed: {err}"))
        })?;
        Ok(groups.into_values().collect())
    }

    async fn list_draft_snapshots(
        &self,
        tenant_id: &str,
        draft_id: Uuid,
        limit: u32,
    ) -> Result<Vec<DraftSnapshotSummary>, AppError> {
        let capped = i64::from(limit.clamp(1, 100));
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;

        let exists = sqlx::query("SELECT 1 FROM xb_schema_drafts WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(draft_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|err| AppError::Database(format!("check draft exists failed: {err}")))?;
        if exists.is_none() {
            return Err(AppError::NotFound("DRAFT_NOT_FOUND"));
        }

        let rows = sqlx::query(
            "SELECT id, draft_id, snapshot_no, reason, created_by, created_at
               FROM xb_schema_draft_snapshots
              WHERE tenant_id = $1 AND draft_id = $2
              ORDER BY snapshot_no DESC
              LIMIT $3",
        )
        .bind(tenant_id)
        .bind(draft_id)
        .bind(capped)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("list_draft_snapshots failed: {err}")))?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit list_draft_snapshots tx failed: {err}"))
        })?;

        rows.iter().map(decode_snapshot_summary_row).collect()
    }

    async fn apply_copilot_patch_with_snapshot(
        &self,
        tenant_id: &str,
        draft_id: Uuid,
        actor_user_id: Option<Uuid>,
        patched_doc: SchemaDoc,
    ) -> Result<(DraftSnapshotSummary, SchemaDraft), AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let existing = lock_editable_draft_tx(&mut tx, tenant_id, draft_id).await?;

        let snap = insert_draft_snapshot_tx(
            &mut tx,
            tenant_id,
            draft_id,
            DraftSnapshotReason::CopilotPatch,
            &existing.schema_doc,
            actor_user_id,
        )
        .await?;

        let updated = persist_draft_doc_tx(
            &mut tx,
            tenant_id,
            draft_id,
            &existing.subgraph_slug,
            &patched_doc,
        )
        .await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!(
                "commit apply_copilot_patch_with_snapshot tx failed: {err}"
            ))
        })?;

        Ok((snap, updated))
    }

    async fn restore_draft_snapshot(
        &self,
        tenant_id: &str,
        draft_id: Uuid,
        snapshot_id: Uuid,
    ) -> Result<SchemaDraft, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let existing = lock_editable_draft_tx(&mut tx, tenant_id, draft_id).await?;

        let snap_row = sqlx::query(
            "SELECT schema_doc FROM xb_schema_draft_snapshots
              WHERE tenant_id = $1 AND draft_id = $2 AND id = $3",
        )
        .bind(tenant_id)
        .bind(draft_id)
        .bind(snapshot_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("load draft snapshot failed: {err}")))?
        .ok_or(AppError::NotFound("STUDIO_SNAPSHOT_NOT_FOUND"))?;

        let restored_doc: SchemaDoc = serde_json::from_value(snap_row.get("schema_doc"))
            .map_err(|err| AppError::Database(format!("decode snapshot schema_doc: {err}")))?;

        let updated = persist_draft_doc_tx(
            &mut tx,
            tenant_id,
            draft_id,
            &existing.subgraph_slug,
            &restored_doc,
        )
        .await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit restore_draft_snapshot tx failed: {err}"))
        })?;

        Ok(updated)
    }

    async fn confirm_draft_proposals(
        &self,
        tenant_id: &str,
        draft_id: Uuid,
        actor_user_id: Option<Uuid>,
        req: ConfirmProposalsRequest,
    ) -> Result<SchemaDraft, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let existing = lock_editable_draft_tx(&mut tx, tenant_id, draft_id).await?;

        let _ = insert_draft_snapshot_tx(
            &mut tx,
            tenant_id,
            draft_id,
            DraftSnapshotReason::BatchConfirm,
            &existing.schema_doc,
            actor_user_id,
        )
        .await?;

        let mut confirmed_doc = existing.schema_doc.clone();
        confirmed_doc.confirm_proposals(&req);

        let updated = persist_draft_doc_tx(
            &mut tx,
            tenant_id,
            draft_id,
            &existing.subgraph_slug,
            &confirmed_doc,
        )
        .await?;

        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit confirm_draft_proposals tx failed: {err}"))
        })?;

        Ok(updated)
    }

    async fn list_node_downstream_consumers(
        &self,
        tenant_id: &str,
        node_type: &str,
    ) -> Result<Vec<DownstreamConsumerBinding>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let mut out = Vec::new();
        query_rule_consumers_tx(&mut tx, tenant_id, node_type, &mut out).await?;
        query_endpoint_consumers_tx(&mut tx, tenant_id, node_type, &mut out).await?;
        query_dashboard_consumers_tx(&mut tx, tenant_id, node_type, &mut out).await?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!(
                "commit list_node_downstream_consumers tx failed: {err}"
            ))
        })?;
        Ok(out)
    }

    async fn invoke_object_action(
        &self,
        tenant_id: &str,
        actor_user_id: Option<Uuid>,
        type_name: &str,
        node_key: &str,
        action_name: &str,
        req: InvokeObjectActionRequest,
    ) -> Result<InvokeObjectActionResponse, AppError> {
        crate::action_exec::invoke_object_action_impl(
            self,
            tenant_id,
            actor_user_id,
            (type_name, node_key, action_name),
            req,
        )
        .await
    }

    async fn certify_subgraph_runtime(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        actor_user_id: Option<Uuid>,
        req: CertifySubgraphRequest,
    ) -> Result<RuntimeCertReport, AppError> {
        crate::action_exec::certify_subgraph_runtime_impl(
            self,
            tenant_id,
            subgraph_slug,
            actor_user_id,
            req,
        )
        .await
    }

    async fn get_competency_suite(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
    ) -> Result<CompetencySuiteRecord, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _head = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let row_opt = sqlx::query(
            "SELECT subgraph_slug, questions, updated_by, updated_at
               FROM xb_competency_suites
              WHERE tenant_id = $1 AND subgraph_slug = $2",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("load xb_competency_suites failed: {err}")))?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit get_competency_suite tx failed: {err}"))
        })?;

        if let Some(row) = row_opt {
            decode_competency_suite_row(&row)
        } else {
            Ok(CompetencySuiteRecord {
                subgraph_slug: String::from(subgraph_slug),
                questions: Vec::new(),
                updated_by: None,
                updated_at: Utc::now(),
            })
        }
    }

    async fn upsert_competency_suite(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        actor_user_id: Option<Uuid>,
        req: UpsertCompetencySuiteRequest,
    ) -> Result<CompetencySuiteRecord, AppError> {
        if req.questions.len() > 200 {
            return Err(AppError::bad(
                "LIMIT_OUT_OF_RANGE",
                "competency suite cannot exceed 200 questions",
            ));
        }
        for q in &req.questions {
            if q.id.trim().is_empty() || q.question.trim().is_empty() {
                return Err(AppError::bad(
                    "INVALID_ARGUMENT",
                    "competency question id and question text must be non-empty",
                ));
            }
            if !q.tolerance.is_finite() || q.tolerance < 0.0 {
                return Err(AppError::bad(
                    "INVALID_ARGUMENT",
                    "competency question tolerance must be finite and non-negative",
                ));
            }
        }
        let questions_json = serde_json::to_value(&req.questions).map_err(|err| {
            AppError::bad(
                "INVALID_ARGUMENT",
                format!("serialize competency questions failed: {err}"),
            )
        })?;

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _head = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let row = sqlx::query(
            "INSERT INTO xb_competency_suites (tenant_id, subgraph_slug, questions, updated_by, updated_at)
             VALUES ($1, $2, $3, $4, NOW())
             ON CONFLICT (tenant_id, subgraph_slug) DO UPDATE
               SET questions = EXCLUDED.questions,
                   updated_by = EXCLUDED.updated_by,
                   updated_at = NOW()
             RETURNING subgraph_slug, questions, updated_by, updated_at",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(questions_json)
        .bind(actor_user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("upsert xb_competency_suites failed: {err}")))?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit upsert_competency_suite tx failed: {err}"))
        })?;

        decode_competency_suite_row(&row)
    }

    async fn record_harness_run(
        &self,
        tenant_id: &str,
        run: &HarnessRunRecord,
    ) -> Result<HarnessRunRecord, AppError> {
        let gaps_json = serde_json::to_value(&run.gap_diagnostics).map_err(|err| {
            AppError::Database(format!("serialize harness gap_diagnostics failed: {err}"))
        })?;
        let results_json = serde_json::to_value(&run.results).map_err(|err| {
            AppError::Database(format!("serialize harness results failed: {err}"))
        })?;

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let row = sqlx::query(
            "INSERT INTO xb_harness_runs (
                 id, tenant_id, subgraph_slug, total_questions, passed_count,
                 status, gap_diagnostics, results_json, triggered_by
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             RETURNING id, subgraph_slug, total_questions, passed_count, status,
                       gap_diagnostics, results_json, triggered_by, created_at",
        )
        .bind(run.id)
        .bind(tenant_id)
        .bind(&run.subgraph_slug)
        .bind(run.total_questions)
        .bind(run.passed_count)
        .bind(run.status.as_str())
        .bind(gaps_json)
        .bind(results_json)
        .bind(run.triggered_by)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("insert xb_harness_runs failed: {err}")))?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit record_harness_run tx failed: {err}"))
        })?;

        decode_harness_run_row(&row)
    }

    async fn list_harness_runs(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        limit: u32,
    ) -> Result<Vec<HarnessRunRecord>, AppError> {
        let capped = i64::from(limit.clamp(1, 100));
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let rows = sqlx::query(
            "SELECT id, subgraph_slug, total_questions, passed_count, status,
                    gap_diagnostics, results_json, triggered_by, created_at
               FROM xb_harness_runs
              WHERE tenant_id = $1 AND subgraph_slug = $2
              ORDER BY created_at DESC, id DESC
              LIMIT $3",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(capped)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("list xb_harness_runs failed: {err}")))?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit list_harness_runs tx failed: {err}"))
        })?;

        rows.iter().map(decode_harness_run_row).collect()
    }

    async fn create_er_run(
        &self,
        tenant_id: &str,
        run: &ErRunRecord,
        candidates: &[ErCandidateRecord],
    ) -> Result<ErRunRecord, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let run_row = sqlx::query(
            "INSERT INTO xb_er_runs (
                 id, tenant_id, subgraph_slug, mode, status, spec_json,
                 summary_json, candidate_count, created_by, created_at
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             RETURNING id, subgraph_slug, mode, status, spec_json,
                       summary_json, candidate_count, created_by, created_at",
        )
        .bind(run.id)
        .bind(tenant_id)
        .bind(&run.subgraph_slug)
        .bind(run.mode.as_str())
        .bind(&run.status)
        .bind(&run.spec_json)
        .bind(&run.summary_json)
        .bind(run.candidate_count)
        .bind(run.created_by)
        .bind(run.created_at)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("insert xb_er_runs failed: {err}")))?;

        if !candidates.is_empty() {
            insert_er_candidates_batch_tx(&mut tx, tenant_id, candidates).await?;
        }
        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit create_er_run tx failed: {err}")))?;
        decode_er_run_row(&run_row)
    }

    async fn list_er_candidates(
        &self,
        tenant_id: &str,
        run_id: Uuid,
        limit: u32,
    ) -> Result<Vec<ErCandidateRecord>, AppError> {
        let capped = i64::from(limit.clamp(1, 500));
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let rows = sqlx::query(
            "SELECT id, run_id, left_source, left_key, right_source, right_key,
                    match_probability, match_weight, cluster_id, bayes_breakdown,
                    decision, decided_by, decided_at
               FROM xb_er_candidates
              WHERE tenant_id = $1 AND run_id = $2
              ORDER BY match_probability DESC, id ASC
              LIMIT $3",
        )
        .bind(tenant_id)
        .bind(run_id)
        .bind(capped)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("list xb_er_candidates failed: {err}")))?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit list_er_candidates tx failed: {err}"))
        })?;
        rows.iter().map(decode_er_candidate_row).collect()
    }

    async fn decide_er_candidate(
        &self,
        tenant_id: &str,
        candidate_id: Uuid,
        actor_user_id: Option<Uuid>,
        req: DecideErCandidateRequest,
    ) -> Result<Option<ErCandidateRecord>, AppError> {
        if !matches!(
            req.decision,
            ErDecision::Merged | ErDecision::Bridged | ErDecision::Rejected
        ) {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "decision must be MERGED, BRIDGED, or REJECTED",
            ));
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let lock_opt = sqlx::query(
            "SELECT c.id, c.run_id, c.left_source, c.left_key, c.right_source, c.right_key,
                    c.match_probability, r.subgraph_slug
               FROM xb_er_candidates c
               JOIN xb_er_runs r ON r.id = c.run_id AND r.tenant_id = c.tenant_id
              WHERE c.tenant_id = $1 AND c.id = $2
              FOR UPDATE OF c",
        )
        .bind(tenant_id)
        .bind(candidate_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("lock xb_er_candidates failed: {err}")))?;

        let Some(existing) = lock_opt else {
            return Ok(None);
        };
        let updated_row = sqlx::query(
            "UPDATE xb_er_candidates
                SET decision = $3,
                    decided_by = $4,
                    decided_at = NOW()
              WHERE tenant_id = $1 AND id = $2
              RETURNING id, run_id, left_source, left_key, right_source, right_key,
                        match_probability, match_weight, cluster_id, bayes_breakdown,
                        decision, decided_by, decided_at",
        )
        .bind(tenant_id)
        .bind(candidate_id)
        .bind(req.decision.as_str())
        .bind(actor_user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("update xb_er_candidates failed: {err}")))?;

        let record = decode_er_candidate_row(&updated_row)?;
        if matches!(req.decision, ErDecision::Merged | ErDecision::Bridged) {
            let subgraph_slug: String = existing.get("subgraph_slug");
            link_er_merged_entities_tx(&mut tx, tenant_id, &subgraph_slug, &record).await?;
        }
        record_er_decision_audit_tx(&mut tx, tenant_id, actor_user_id, &record, req.reason).await?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit decide_er_candidate tx failed: {err}"))
        })?;
        Ok(Some(record))
    }
}

async fn insert_er_candidates_batch_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    candidates: &[ErCandidateRecord],
) -> Result<(), AppError> {
    let cap = candidates.len();
    let mut ids = Vec::with_capacity(cap);
    let mut run_ids = Vec::with_capacity(cap);
    let mut left_sources = Vec::with_capacity(cap);
    let mut left_keys = Vec::with_capacity(cap);
    let mut right_sources = Vec::with_capacity(cap);
    let mut right_keys = Vec::with_capacity(cap);
    let mut probs = Vec::with_capacity(cap);
    let mut weights = Vec::with_capacity(cap);
    let mut clusters = Vec::with_capacity(cap);
    let mut breakdowns = Vec::with_capacity(cap);
    let mut decisions = Vec::with_capacity(cap);
    for c in candidates {
        ids.push(c.id);
        run_ids.push(c.run_id);
        left_sources.push(c.left_source.clone());
        left_keys.push(c.left_key.clone());
        right_sources.push(c.right_source.clone());
        right_keys.push(c.right_key.clone());
        probs.push(c.match_probability.clamp(0.0, 1.0));
        weights.push(c.match_weight);
        clusters.push(c.cluster_id.clone());
        breakdowns.push(c.bayes_breakdown.clone());
        decisions.push(String::from(c.decision.as_str()));
    }
    sqlx::query(
        "INSERT INTO xb_er_candidates (
             id, tenant_id, run_id, left_source, left_key, right_source, right_key,
             match_probability, match_weight, cluster_id, bayes_breakdown, decision
         )
         SELECT u.id, $1, u.run_id, u.left_source, u.left_key, u.right_source, u.right_key,
                u.match_probability, u.match_weight, u.cluster_id, u.bayes_breakdown, u.decision
           FROM UNNEST(
               $2::uuid[], $3::uuid[], $4::text[], $5::text[], $6::text[], $7::text[],
               $8::float8[], $9::float8[], $10::text[], $11::jsonb[], $12::text[]
           ) AS u(
               id, run_id, left_source, left_key, right_source, right_key,
               match_probability, match_weight, cluster_id, bayes_breakdown, decision
           )",
    )
    .bind(tenant_id)
    .bind(&ids)
    .bind(&run_ids)
    .bind(&left_sources)
    .bind(&left_keys)
    .bind(&right_sources)
    .bind(&right_keys)
    .bind(&probs)
    .bind(&weights)
    .bind(&clusters)
    .bind(&breakdowns)
    .bind(&decisions)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("bulk insert xb_er_candidates failed: {err}")))?;
    Ok(())
}

async fn link_er_merged_entities_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    record: &ErCandidateRecord,
) -> Result<(), AppError> {
    let left_node: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM xb_nodes
          WHERE tenant_id = $1 AND subgraph_slug = $2 AND node_key = $3
          ORDER BY CASE WHEN type_name = $4 THEN 0 ELSE 1 END, updated_at DESC
          LIMIT 1",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .bind(&record.left_key)
    .bind(&record.left_source)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("lookup left xb_node for ER failed: {err}")))?;

    let right_node: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM xb_nodes
          WHERE tenant_id = $1 AND subgraph_slug = $2 AND node_key = $3
          ORDER BY CASE WHEN type_name = $4 THEN 0 ELSE 1 END, updated_at DESC
          LIMIT 1",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .bind(&record.right_key)
    .bind(&record.right_source)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("lookup right xb_node for ER failed: {err}")))?;

    if let (Some(src_id), Some(dst_id)) = (left_node, right_node)
        && src_id != dst_id
    {
        let props = serde_json::json!({
            "er_candidate_id": record.id,
            "er_run_id": record.run_id,
            "decision": record.decision.as_str(),
            "cluster_id": record.cluster_id,
        });
        sqlx::query(
            "INSERT INTO xb_links (
                 tenant_id, subgraph_slug, link_type, src_node_id, dst_node_id, weight, properties
             )
             VALUES ($1, $2, 'SAME_ENTITY_AS', $3, $4, $5, $6)
             ON CONFLICT (tenant_id, subgraph_slug, link_type, src_node_id, dst_node_id) DO UPDATE SET
                 weight = EXCLUDED.weight,
                 properties = xb_links.properties || EXCLUDED.properties,
                 row_version = xb_links.row_version + 1,
                 updated_at = NOW()",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(src_id)
        .bind(dst_id)
        .bind(record.match_probability)
        .bind(props)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("upsert SAME_ENTITY_AS xb_links failed: {err}")))?;
    }

    if let Some(target_nid) = right_node.or(left_node) {
        let ent_opt: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM hg_entities
              WHERE tenant_id = $1 AND (name_norm = lower(btrim($2)) OR name_norm = lower(btrim($3)))
              ORDER BY occur_count DESC
              LIMIT 1",
        )
        .bind(tenant_id)
        .bind(&record.left_key)
        .bind(&record.right_key)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("lookup hg_entities for ER failed: {err}")))?;

        if let Some(eid) = ent_opt {
            sqlx::query(
                "INSERT INTO xb_entity_links (
                     tenant_id, entity_id, node_id, match_method, confidence, confirmed, rejected
                 )
                 VALUES ($1, $2, $3, 'MANUAL', $4, TRUE, FALSE)
                 ON CONFLICT (entity_id, node_id) DO UPDATE SET
                     confidence = GREATEST(xb_entity_links.confidence, EXCLUDED.confidence),
                     confirmed = TRUE,
                     rejected = FALSE",
            )
            .bind(tenant_id)
            .bind(eid)
            .bind(target_nid)
            .bind(record.match_probability)
            .execute(&mut **tx)
            .await
            .map_err(|err| {
                AppError::Database(format!("upsert ER xb_entity_links failed: {err}"))
            })?;
        }
    }
    Ok(())
}

async fn record_er_decision_audit_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    actor_user_id: Option<Uuid>,
    record: &ErCandidateRecord,
    reason: Option<String>,
) -> Result<(), AppError> {
    let ev = NewOutboxEvent {
        topic: OutboxTopic::NodeMetricsChanged,
        payload: serde_json::json!({
            "kind": "ER_CANDIDATE_DECIDED",
            "candidate_id": record.id,
            "run_id": record.run_id,
            "decision": record.decision.as_str(),
        }),
    };
    let _ = insert_outbox_tx(tx, tenant_id, &ev).await?;

    crate::audit::insert_chained_audit_tx(
        tx,
        &AuditRecord {
            tenant_id: String::from(tenant_id),
            user_id: actor_user_id,
            username: actor_user_id.map_or_else(|| String::from("system"), |u| u.to_string()),
            action: AuditAction::ErCandidateDecide,
            resource_ref: format!("er_candidate:{}", record.id),
            status_code: 200,
            client_ip: String::new(),
            trace_id: String::new(),
            detail_json: serde_json::json!({
                "run_id": record.run_id,
                "decision": record.decision.as_str(),
                "reason": reason,
                "left_key": record.left_key,
                "right_key": record.right_key,
            }),
            created_at: Utc::now(),
        },
    )
    .await
}

fn decode_er_run_row(row: &sqlx::postgres::PgRow) -> Result<ErRunRecord, AppError> {
    let mode = ErMode::from_str(&row.get::<String, _>("mode"))?;
    Ok(ErRunRecord {
        id: row.get("id"),
        subgraph_slug: row.get("subgraph_slug"),
        mode,
        status: row.get("status"),
        spec_json: row.get("spec_json"),
        summary_json: row.get("summary_json"),
        candidate_count: row.get("candidate_count"),
        created_by: row.get("created_by"),
        created_at: row.get("created_at"),
    })
}

fn decode_er_candidate_row(row: &sqlx::postgres::PgRow) -> Result<ErCandidateRecord, AppError> {
    let decision = ErDecision::from_str(&row.get::<String, _>("decision"))?;
    Ok(ErCandidateRecord {
        id: row.get("id"),
        run_id: row.get("run_id"),
        left_source: row.get("left_source"),
        left_key: row.get("left_key"),
        right_source: row.get("right_source"),
        right_key: row.get("right_key"),
        match_probability: row.get("match_probability"),
        match_weight: row.get("match_weight"),
        cluster_id: row.get("cluster_id"),
        bayes_breakdown: row.get("bayes_breakdown"),
        decision,
        decided_by: row.get("decided_by"),
        decided_at: row.get("decided_at"),
    })
}

impl PgStore {
    /// Loads row-policy-filtered spatial samples for `POST /api/xblue/geo/h3-rollup` (`04-STEP50` §50.0).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if querying `xb_nodes` fails.
    pub async fn query_h3_rollup_nodes(
        &self,
        tenant_id: &str,
        req: &H3RollupRequest,
        node_type_policies: &BTreeMap<String, NodeTypePolicySpec>,
    ) -> Result<Vec<H3NodeSample>, AppError> {
        let subgraph_slug = req
            .subgraph
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("main");
        let metric_key = req
            .metric
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
            "SELECT geo_lng, geo_lat, h3_res7, h3_res9, metrics
               FROM xb_nodes
              WHERE tenant_id = ",
        );
        qb.push_bind(String::from(tenant_id));
        qb.push(" AND subgraph_slug = ");
        qb.push_bind(String::from(subgraph_slug));
        qb.push(" AND (geo_lng IS NOT NULL OR h3_res7 IS NOT NULL OR h3_res9 IS NOT NULL)");
        if let Some(tname) = req
            .type_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            qb.push(" AND type_name = ");
            qb.push_bind(String::from(tname));
        }
        append_pg_row_policy_case(&mut qb, node_type_policies);
        qb.push(" ORDER BY id ASC LIMIT 50000");

        let rows =
            qb.build().fetch_all(&mut *tx).await.map_err(|err| {
                AppError::Database(format!("query H3 rollup xb_nodes failed: {err}"))
            })?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit query_h3_rollup_nodes tx failed: {err}"))
        })?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let h3_i64 = if req.resolution <= 7 {
                r.get::<Option<i64>, _>("h3_res7")
            } else {
                r.get::<Option<i64>, _>("h3_res9")
            };
            let metrics: serde_json::Value = r.get("metrics");
            let metric_value = metric_key.and_then(|mk| {
                metrics
                    .get(mk)
                    .and_then(serde_json::Value::as_f64)
                    .filter(|v| v.is_finite())
            });
            out.push(H3NodeSample {
                lng: r.get("geo_lng"),
                lat: r.get("geo_lat"),
                h3_i64,
                metric_value,
            });
        }
        Ok(out)
    }

    /// Loads row-policy-filtered `xb_nodes` and `xb_links` in `subgraph_slug` as EDB predicates
    /// for `POST /api/xblue/subgraphs/{slug}/datalog-eval` (`04-STEP50` §50.0).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if querying `xb_nodes` or `xb_links` fails.
    pub async fn load_subgraph_datalog_facts(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        node_type_policies: &BTreeMap<String, NodeTypePolicySpec>,
    ) -> Result<BTreeMap<String, Vec<Vec<String>>>, AppError> {
        let clean_slug = {
            let trimmed = subgraph_slug.trim();
            if trimmed.is_empty() { "main" } else { trimmed }
        };
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
            "SELECT id, type_name, node_key, properties
               FROM xb_nodes
              WHERE tenant_id = ",
        );
        qb.push_bind(String::from(tenant_id));
        qb.push(" AND subgraph_slug = ");
        qb.push_bind(String::from(clean_slug));
        append_pg_row_policy_case(&mut qb, node_type_policies);
        qb.push(" ORDER BY id ASC LIMIT 20000");

        let node_rows =
            qb.build().fetch_all(&mut *tx).await.map_err(|err| {
                AppError::Database(format!("load datalog xb_nodes failed: {err}"))
            })?;
        let mut visible_ids = BTreeSet::new();
        let mut node_tuples = Vec::with_capacity(node_rows.len());
        let mut blocked_tuples = Vec::new();
        for r in node_rows {
            let id: Uuid = r.get("id");
            let tname: String = r.get("type_name");
            let nkey: String = r.get("node_key");
            let props: serde_json::Value = r.get("properties");
            visible_ids.insert(id);
            node_tuples.push(vec![id.to_string(), tname, nkey]);
            if props
                .get("blocked")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                blocked_tuples.push(vec![id.to_string()]);
            }
        }

        let link_rows = sqlx::query(
            "SELECT link_type, src_node_id, dst_node_id, COALESCE(weight, 1.0) AS weight
               FROM xb_links
              WHERE tenant_id = $1 AND subgraph_slug = $2
              ORDER BY id ASC
              LIMIT 50000",
        )
        .bind(tenant_id)
        .bind(clean_slug)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("load datalog xb_links failed: {err}")))?;
        tx.commit().await.map_err(|err| {
            AppError::Database(format!(
                "commit load_subgraph_datalog_facts tx failed: {err}"
            ))
        })?;

        let mut edge_tuples = Vec::new();
        for r in link_rows {
            let src: Uuid = r.get("src_node_id");
            let dst: Uuid = r.get("dst_node_id");
            if visible_ids.contains(&src) && visible_ids.contains(&dst) {
                let lt: String = r.get("link_type");
                let w: f64 = r.get("weight");
                edge_tuples.push(vec![lt, src.to_string(), dst.to_string(), format!("{w}")]);
            }
        }

        let mut facts = BTreeMap::new();
        facts.insert(String::from("node"), node_tuples);
        facts.insert(String::from("edge"), edge_tuples);
        if !blocked_tuples.is_empty() {
            facts.insert(String::from("blocked"), blocked_tuples);
        }
        Ok(facts)
    }
}

fn decode_competency_suite_row(
    row: &sqlx::postgres::PgRow,
) -> Result<CompetencySuiteRecord, AppError> {
    let questions: Vec<CompetencyQuestionSpec> = serde_json::from_value(row.get("questions"))
        .map_err(|err| AppError::Database(format!("decode competency questions failed: {err}")))?;
    Ok(CompetencySuiteRecord {
        subgraph_slug: row.get("subgraph_slug"),
        questions,
        updated_by: row.get("updated_by"),
        updated_at: row.get("updated_at"),
    })
}

fn decode_harness_run_row(row: &sqlx::postgres::PgRow) -> Result<HarnessRunRecord, AppError> {
    let status = HarnessRunStatus::from_str(&row.get::<String, _>("status"))?;
    let gap_diagnostics: Vec<HarnessGapDiagnostic> =
        serde_json::from_value(row.get("gap_diagnostics")).unwrap_or_default();
    let results: Vec<CompetencyQuestionOutcome> =
        serde_json::from_value(row.get("results_json")).unwrap_or_default();
    Ok(HarnessRunRecord {
        id: row.get("id"),
        subgraph_slug: row.get("subgraph_slug"),
        total_questions: row.get("total_questions"),
        passed_count: row.get("passed_count"),
        status,
        gap_diagnostics,
        results,
        triggered_by: row.get("triggered_by"),
        created_at: row.get("created_at"),
    })
}

const MAX_DRAFT_SNAPSHOTS_RETAINED: i32 = 20;

fn decode_snapshot_summary_row(
    row: &sqlx::postgres::PgRow,
) -> Result<DraftSnapshotSummary, AppError> {
    let reason = DraftSnapshotReason::from_str(&row.get::<String, _>("reason"))?;
    Ok(DraftSnapshotSummary {
        id: row.get("id"),
        draft_id: row.get("draft_id"),
        snapshot_no: row.get("snapshot_no"),
        reason,
        created_by: row.get("created_by"),
        created_at: row.get("created_at"),
    })
}

async fn lock_editable_draft_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    draft_id: Uuid,
) -> Result<SchemaDraft, AppError> {
    let row =
        sqlx::query("SELECT * FROM xb_schema_drafts WHERE tenant_id = $1 AND id = $2 FOR UPDATE")
            .bind(tenant_id)
            .bind(draft_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|err| AppError::Database(format!("lock xb_schema_drafts failed: {err}")))?
            .ok_or(AppError::NotFound("DRAFT_NOT_FOUND"))?;

    let draft = decode_draft_row(&row)?;
    if draft.status != DraftStatus::Draft {
        return Err(AppError::Conflict("VERSION_CONFLICT"));
    }
    Ok(draft)
}

async fn insert_draft_snapshot_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    draft_id: Uuid,
    reason: DraftSnapshotReason,
    pre_doc: &SchemaDoc,
    actor_user_id: Option<Uuid>,
) -> Result<DraftSnapshotSummary, AppError> {
    let next_row = sqlx::query(
        "SELECT COALESCE(MAX(snapshot_no), 0) + 1 AS next_no
           FROM xb_schema_draft_snapshots
          WHERE tenant_id = $1 AND draft_id = $2",
    )
    .bind(tenant_id)
    .bind(draft_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("compute next snapshot_no failed: {err}")))?;
    let next_no: i32 = next_row.get("next_no");

    let doc_json = serde_json::to_value(pre_doc)
        .map_err(|err| AppError::Database(format!("serialize snapshot schema_doc: {err}")))?;

    let snap_row = sqlx::query(
        "INSERT INTO xb_schema_draft_snapshots (
             tenant_id, draft_id, snapshot_no, reason, schema_doc, created_by
         )
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id, draft_id, snapshot_no, reason, created_by, created_at",
    )
    .bind(tenant_id)
    .bind(draft_id)
    .bind(next_no)
    .bind(reason.as_str())
    .bind(doc_json)
    .bind(actor_user_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("insert xb_schema_draft_snapshots failed: {err}")))?;

    let prune_cutoff = next_no.saturating_sub(MAX_DRAFT_SNAPSHOTS_RETAINED);
    if prune_cutoff > 0 {
        sqlx::query(
            "DELETE FROM xb_schema_draft_snapshots
              WHERE tenant_id = $1 AND draft_id = $2 AND snapshot_no <= $3",
        )
        .bind(tenant_id)
        .bind(draft_id)
        .bind(prune_cutoff)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("prune draft snapshots failed: {err}")))?;
    }

    decode_snapshot_summary_row(&snap_row)
}

async fn persist_draft_doc_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    draft_id: Uuid,
    subgraph_slug: &str,
    next_doc: &SchemaDoc,
) -> Result<SchemaDraft, AppError> {
    let ctx = load_validation_context_tx(tx, tenant_id, subgraph_slug).await?;
    let val_summary = validate_with_metrics(next_doc, &ctx);
    let pass_count_i32 = i32::try_from(val_summary.pass_count).unwrap_or(i32::MAX);
    let doc_json = serde_json::to_value(next_doc)
        .map_err(|err| AppError::bad("INVALID_ARGUMENT", format!("invalid schema_doc: {err}")))?;
    let issues_json = serde_json::to_value(&val_summary.issues)
        .map_err(|err| AppError::Database(format!("serialize draft issues: {err}")))?;

    let row = sqlx::query(
        "UPDATE xb_schema_drafts
            SET schema_doc = $3,
                issues = $4,
                pass_count = $5,
                updated_at = NOW()
          WHERE tenant_id = $1 AND id = $2
         RETURNING *",
    )
    .bind(tenant_id)
    .bind(draft_id)
    .bind(doc_json)
    .bind(issues_json)
    .bind(pass_count_i32)
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("update xb_schema_drafts failed: {err}")))?;

    decode_draft_row(&row)
}

async fn query_rule_consumers_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    node_type: &str,
    out: &mut Vec<DownstreamConsumerBinding>,
) -> Result<(), AppError> {
    let rows = sqlx::query(
        "SELECT name, description, title_template, target->>'metric' AS metric
           FROM ax_rules
          WHERE tenant_id = $1
            AND scope_kind = 'METRIC'
            AND (target->>'type_name' = $2 OR target->>'type_name' IS NULL)
          ORDER BY name ASC",
    )
    .bind(tenant_id)
    .bind(node_type)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("query ax_rules consumers failed: {err}")))?;

    for r in rows {
        let name: String = r.get("name");
        let desc: String = r.get("description");
        let title_tpl: String = r.get("title_template");
        let metric_opt: Option<String> = r.get("metric");
        let label = if !desc.trim().is_empty() {
            desc
        } else if !title_tpl.trim().is_empty() {
            title_tpl
        } else {
            name.clone()
        };
        out.push(DownstreamConsumerBinding {
            id: format!("rule:{name}"),
            label,
            consumer_kind: DownstreamConsumerKind::AlertRule,
            target_metric: metric_opt.filter(|m| !m.trim().is_empty()),
        });
    }
    Ok(())
}

async fn query_endpoint_consumers_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    node_type: &str,
    out: &mut Vec<DownstreamConsumerBinding>,
) -> Result<(), AppError> {
    let rows = sqlx::query(
        "SELECT slug, environment
           FROM ax_published_endpoints
          WHERE tenant_id = $1
            AND kind = 'OBJECT_TYPE'
            AND target_id = $2
          ORDER BY slug ASC, environment ASC",
    )
    .bind(tenant_id)
    .bind(node_type)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| {
        AppError::Database(format!(
            "query ax_published_endpoints consumers failed: {err}"
        ))
    })?;

    let mut seen_ids = BTreeSet::new();
    for r in rows {
        let slug: String = r.get("slug");
        let env: String = r.get("environment");
        let base_id = format!("ep:{slug}");
        let id = if seen_ids.insert(base_id.clone()) {
            base_id
        } else {
            format!("ep:{slug}:{}", env.to_ascii_lowercase())
        };
        out.push(DownstreamConsumerBinding {
            id,
            label: format!("{slug} ({env})"),
            consumer_kind: DownstreamConsumerKind::Endpoint,
            target_metric: None,
        });
    }
    Ok(())
}

async fn query_dashboard_consumers_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    node_type: &str,
    out: &mut Vec<DownstreamConsumerBinding>,
) -> Result<(), AppError> {
    let rows = sqlx::query(
        "SELECT DISTINCT d.slug, d.name
           FROM xv_dashboards d
           JOIN xv_widgets w
             ON w.tenant_id = d.tenant_id AND w.dashboard_id = d.id
          WHERE d.tenant_id = $1
            AND jsonb_typeof(w.deps->'type_names') = 'array'
            AND (w.deps->'type_names') ? $2
          ORDER BY d.slug ASC",
    )
    .bind(tenant_id)
    .bind(node_type)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("query xv_dashboards consumers failed: {err}")))?;

    for r in rows {
        let slug: String = r.get("slug");
        let name: String = r.get("name");
        out.push(DownstreamConsumerBinding {
            id: format!("dash:{slug}"),
            label: name,
            consumer_kind: DownstreamConsumerKind::Dashboard,
            target_metric: None,
        });
    }
    Ok(())
}

async fn fetch_version_doc_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    version: i32,
) -> Result<SchemaDoc, AppError> {
    let row = sqlx::query(
        "SELECT schema_doc FROM xb_schema_versions
          WHERE tenant_id = $1 AND subgraph_slug = $2 AND version = $3",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .bind(version)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("fetch schema version {version} failed: {err}")))?
    .ok_or(AppError::NotFound("VERSION_NOT_FOUND"))?;

    serde_json::from_value(row.get("schema_doc"))
        .map_err(|err| AppError::Database(format!("decode version {version} schema_doc: {err}")))
}

async fn seed_subgraph_from_main_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    actor_user_id: Option<Uuid>,
    req: &CreateSubgraphRequest,
) -> Result<i32, AppError> {
    let main_doc = load_schema_doc_tx(tx, tenant_id, "main").await?;
    let selected_nodes: Vec<NodeTypeSpec> = if let Some(subset) = &req.seed_node_types {
        let mut out = Vec::with_capacity(subset.len());
        for wanted in subset {
            let mut found = main_doc
                .node_types
                .iter()
                .find(|nt| nt.name == *wanted)
                .cloned()
                .ok_or_else(|| {
                    AppError::bad(
                        "TYPE_NOT_FOUND",
                        format!("seed node type '{wanted}' does not exist in main"),
                    )
                })?;
            found.id = None;
            out.push(found);
        }
        out
    } else {
        main_doc
            .node_types
            .into_iter()
            .map(|mut nt| {
                nt.id = None;
                nt
            })
            .collect()
    };

    if selected_nodes.is_empty() {
        return Ok(0);
    }

    let kept_names: BTreeSet<&str> = selected_nodes.iter().map(|n| n.name.as_str()).collect();
    let selected_edges: Vec<EdgeTypeSpec> = main_doc
        .edge_types
        .into_iter()
        .filter(|e| {
            kept_names.contains(e.src_type_name.as_str())
                && kept_names.contains(e.dst_type_name.as_str())
        })
        .map(|mut e| {
            e.id = None;
            e
        })
        .collect();

    let draft = insert_draft_tx(
        tx,
        tenant_id,
        subgraph_slug,
        actor_user_id,
        CreateDraftRequest {
            title: String::from("Initial seed from main"),
            base_version: Some(0),
            schema_doc: SchemaDoc {
                node_types: selected_nodes,
                edge_types: selected_edges,
                mappings: Vec::new(),
            },
            source: Some(DraftSource::Manual),
            ai_context: None,
            subgraph_slug: None,
        },
    )
    .await?;

    let pub_resp = publish_draft_tx(
        tx,
        tenant_id,
        draft.id,
        actor_user_id,
        &PublishDraftRequest {
            change_summary: String::from("seed from main"),
            force: true,
            cascade: false,
        },
    )
    .await?;
    Ok(pub_resp.version)
}

#[derive(Default)]
struct ObjectRowQueryOpts<'a> {
    q_like: Option<&'a str>,
    filter_json: Option<&'a serde_json::Value>,
    cursor_pair: Option<(DateTime<Utc>, Uuid)>,
    fetch_limit: i64,
    as_of: Option<DateTime<Utc>>,
}

async fn fetch_domain_object_rows_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    type_name: &str,
    q_like: Option<&str>,
    filter_json: Option<&serde_json::Value>,
    cursor_pair: Option<(DateTime<Utc>, Uuid)>,
    opts_tail: (i64, Option<DateTime<Utc>>),
) -> Result<Vec<sqlx::postgres::PgRow>, AppError> {
    let opts = ObjectRowQueryOpts {
        q_like,
        filter_json,
        cursor_pair,
        fetch_limit: opts_tail.0,
        as_of: opts_tail.1,
    };
    if let Some(ts) = opts.as_of {
        sqlx::query(
            "SELECT id, type_name, node_key, title, properties, metrics,
                    geo_lng, geo_lat, source_dataset_id, source_row_key,
                    row_version, created_at, updated_at
               FROM (
                   SELECT DISTINCT ON (node_id)
                          node_id AS id, type_name, node_key, title, properties, metrics,
                          NULL::float8 AS geo_lng, NULL::float8 AS geo_lat,
                          NULL::uuid AS source_dataset_id, NULL::text AS source_row_key,
                          row_version, valid_from AS created_at, valid_from AS updated_at
                     FROM xb_node_history
                    WHERE tenant_id = $1
                      AND subgraph_slug = 'main'
                      AND valid_from <= $8
                      AND (valid_to IS NULL OR valid_to > $8)
                      AND op_kind != 'DELETE'
                    ORDER BY node_id, valid_from DESC, id DESC
               ) h
              WHERE type_name = $2
                AND ($3::text IS NULL OR node_key ILIKE $3 OR title ILIKE $3)
                AND ($4::jsonb IS NULL OR properties @> $4)
                AND ($5::timestamptz IS NULL OR (updated_at, id) < ($5, $6::uuid))
              ORDER BY updated_at DESC, id DESC
              LIMIT $7",
        )
        .bind(tenant_id)
        .bind(type_name)
        .bind(opts.q_like)
        .bind(opts.filter_json)
        .bind(opts.cursor_pair.map(|(t, _)| t))
        .bind(opts.cursor_pair.map(|(_, id)| id))
        .bind(opts.fetch_limit)
        .bind(ts)
        .fetch_all(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("query historical domain objects failed: {err}")))
    } else {
        sqlx::query(
            "SELECT id, type_name, node_key, title, properties, metrics,
                    geo_lng, geo_lat, source_dataset_id, source_row_key,
                    row_version, created_at, updated_at
               FROM xb_nodes
              WHERE tenant_id = $1
                AND subgraph_slug = 'main'
                AND type_name = $2
                AND ($3::text IS NULL OR node_key ILIKE $3 OR title ILIKE $3)
                AND ($4::jsonb IS NULL OR properties @> $4)
                AND ($5::timestamptz IS NULL OR (updated_at, id) < ($5, $6::uuid))
              ORDER BY updated_at DESC, id DESC
              LIMIT $7",
        )
        .bind(tenant_id)
        .bind(type_name)
        .bind(opts.q_like)
        .bind(opts.filter_json)
        .bind(opts.cursor_pair.map(|(t, _)| t))
        .bind(opts.cursor_pair.map(|(_, id)| id))
        .bind(opts.fetch_limit)
        .fetch_all(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("query domain objects failed: {err}")))
    }
}

#[derive(Clone)]
enum BrokenSymbol {
    TypeOrEdge {
        symbol: String,
        reason: String,
    },
    Member {
        owner: String,
        member: String,
        symbol: String,
        reason: String,
    },
}

impl BrokenSymbol {
    fn symbol(&self) -> &str {
        match self {
            Self::TypeOrEdge { symbol, .. } | Self::Member { symbol, .. } => symbol,
        }
    }

    fn reason(&self) -> &str {
        match self {
            Self::TypeOrEdge { reason, .. } | Self::Member { reason, .. } => reason,
        }
    }

    fn matches_text(&self, haystack: &str) -> bool {
        match self {
            Self::TypeOrEdge { symbol, .. } => contains_ident_token(haystack, symbol),
            Self::Member {
                owner,
                member,
                symbol,
                ..
            } => {
                haystack.contains(symbol.as_str())
                    || (contains_ident_token(haystack, owner)
                        && contains_ident_token(haystack, member))
            }
        }
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn contains_ident_token(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let h_bytes = haystack.as_bytes();
    let n_len = needle.len();
    for (idx, _) in haystack.match_indices(needle) {
        let prev_ok = idx == 0
            || h_bytes
                .get(idx.saturating_sub(1))
                .is_none_or(|&b| !is_ident_byte(b));
        let end = idx.saturating_add(n_len);
        let next_ok = h_bytes.get(end).is_none_or(|&b| !is_ident_byte(b));
        if prev_ok && next_ok {
            return true;
        }
    }
    false
}

fn collect_broken_symbols(prev_doc: &SchemaDoc, next_doc: &SchemaDoc) -> Vec<BrokenSymbol> {
    let mut map: BTreeMap<String, BrokenSymbol> = BTreeMap::new();
    let next_nodes: BTreeMap<&str, &NodeTypeSpec> = next_doc
        .node_types
        .iter()
        .map(|n| (n.name.as_str(), n))
        .collect();

    for prev_nt in &prev_doc.node_types {
        let Some(&next_nt) = next_nodes.get(prev_nt.name.as_str()) else {
            map.insert(
                prev_nt.name.clone(),
                BrokenSymbol::TypeOrEdge {
                    symbol: prev_nt.name.clone(),
                    reason: format!("node type '{}' removed", prev_nt.name),
                },
            );
            continue;
        };
        collect_broken_props(
            &prev_nt.name,
            &prev_nt.properties,
            &next_nt.properties,
            &mut map,
        );
    }

    for prev_et in &prev_doc.edge_types {
        let matching_next = next_doc.edge_types.iter().find(|e| e.name == prev_et.name);
        let Some(next_et) = matching_next else {
            map.insert(
                prev_et.name.clone(),
                BrokenSymbol::TypeOrEdge {
                    symbol: prev_et.name.clone(),
                    reason: format!("edge type '{}' removed", prev_et.name),
                },
            );
            continue;
        };
        collect_broken_props(
            &prev_et.name,
            &prev_et.properties,
            &next_et.properties,
            &mut map,
        );
    }

    map.into_values().collect()
}

fn collect_broken_props(
    owner: &str,
    prev_props: &[PropertySpec],
    next_props: &[PropertySpec],
    out: &mut BTreeMap<String, BrokenSymbol>,
) {
    let next_by_name: BTreeMap<&str, &PropertySpec> =
        next_props.iter().map(|p| (p.name.as_str(), p)).collect();
    for p in prev_props {
        let sym = format!("{owner}.{}", p.name);
        match next_by_name.get(p.name.as_str()) {
            None => {
                out.insert(
                    sym.clone(),
                    BrokenSymbol::Member {
                        owner: String::from(owner),
                        member: p.name.clone(),
                        symbol: sym,
                        reason: format!("property '{owner}.{}' removed", p.name),
                    },
                );
            }
            Some(&np) if np.kind != p.kind || np.data_type != p.data_type => {
                out.insert(
                    sym.clone(),
                    BrokenSymbol::Member {
                        owner: String::from(owner),
                        member: p.name.clone(),
                        symbol: sym,
                        reason: format!(
                            "property '{owner}.{}' narrowed ({:?}/{:?} -> {:?}/{:?})",
                            p.name, p.kind, p.data_type, np.kind, np.data_type
                        ),
                    },
                );
            }
            Some(_) => {}
        }
    }
}

async fn scan_table_json_impacts_tx(
    tx: &mut Transaction<'_, Postgres>,
    sql: &'static str,
    tenant_id: &str,
    asset_kind: &str,
    broken: &[BrokenSymbol],
    out: &mut Vec<SchemaImpactItem>,
) -> Result<(), AppError> {
    let rows = sqlx::query(sql)
        .bind(tenant_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("impact scan {asset_kind} failed: {err}")))?;

    for r in rows {
        let asset_id: String = r.get("asset_id");
        let asset_name: String = r.get("asset_name");
        let body_text: String = r.get("body_text");
        for sym in broken {
            if sym.matches_text(&body_text) {
                out.push(SchemaImpactItem {
                    asset_kind: String::from(asset_kind),
                    asset_id: asset_id.clone(),
                    asset_name: asset_name.clone(),
                    broken_symbol: String::from(sym.symbol()),
                    reason: String::from(sym.reason()),
                });
            }
        }
    }
    Ok(())
}

pub(crate) async fn scan_schema_impact_against_doc_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    draft_id: Option<Uuid>,
    prev_doc: &SchemaDoc,
    target_doc: &SchemaDoc,
) -> Result<SchemaImpactReport, AppError> {
    let broken = collect_broken_symbols(prev_doc, target_doc);
    let removed_symbols: Vec<String> = broken.iter().map(|b| String::from(b.symbol())).collect();
    if broken.is_empty() {
        return Ok(SchemaImpactReport {
            subgraph_slug: String::from(subgraph_slug),
            draft_id,
            removed_symbols,
            has_breaking_impacts: false,
            impacted_assets: Vec::new(),
        });
    }

    let queries: [(&str, &str); 9] = [
        (
            "METRIC",
            "SELECT id::text AS asset_id, name AS asset_name,
                    (name || ' ' || expression || ' ' || filter_sql || ' ' || dimensions::text) AS body_text
               FROM an_metrics WHERE tenant_id = $1 ORDER BY name ASC",
        ),
        (
            "SAVED_QUERY",
            "SELECT id::text AS asset_id, name AS asset_name, spec::text AS body_text
               FROM an_saved_queries WHERE tenant_id = $1 ORDER BY name ASC",
        ),
        (
            "DATA_API",
            "SELECT slug AS asset_id, name AS asset_name, sql_template AS body_text
               FROM an_data_apis WHERE tenant_id = $1 ORDER BY slug ASC",
        ),
        (
            "FLOW",
            "SELECT id::text AS asset_id, name AS asset_name, to_jsonb(ax_flows)::text AS body_text
               FROM ax_flows WHERE tenant_id = $1 ORDER BY name ASC",
        ),
        (
            "RULE",
            "SELECT id::text AS asset_id, name AS asset_name, (target::text || ' ' || condition::text) AS body_text
               FROM ax_rules WHERE tenant_id = $1 ORDER BY name ASC",
        ),
        (
            "DASHBOARD",
            "SELECT d.slug AS asset_id, d.name AS asset_name,
                    COALESCE(string_agg(w.deps::text || ' ' || w.data_source::text || ' ' || w.encoding::text || ' ' || w.options::text, ' '), '') AS body_text
               FROM xv_dashboards d
               LEFT JOIN xv_widgets w ON w.tenant_id = d.tenant_id AND w.dashboard_id = d.id
              WHERE d.tenant_id = $1
              GROUP BY d.id, d.slug, d.name
              ORDER BY d.slug ASC",
        ),
        (
            "CHART",
            "SELECT id::text AS asset_id, name AS asset_name,
                    (data_source::text || ' ' || encoding::text || ' ' || options::text) AS body_text
               FROM xv_charts WHERE tenant_id = $1 ORDER BY name ASC",
        ),
        (
            "PUBLISHED_ENDPOINT",
            "SELECT slug AS asset_id, title AS asset_name,
                    (kind || ' ' || target_id || ' ' || COALESCE(target_snapshot::text, '') || ' ' || input_schema::text) AS body_text
               FROM ax_published_endpoints WHERE tenant_id = $1 ORDER BY slug ASC",
        ),
        (
            "AGENT",
            "SELECT id::text AS asset_id, name AS asset_name, spec::text AS body_text
               FROM ax_agents WHERE tenant_id = $1 ORDER BY name ASC",
        ),
    ];

    let mut impacted_assets = Vec::new();
    for (kind, sql) in queries {
        scan_table_json_impacts_tx(tx, sql, tenant_id, kind, &broken, &mut impacted_assets).await?;
    }

    Ok(SchemaImpactReport {
        subgraph_slug: String::from(subgraph_slug),
        draft_id,
        removed_symbols,
        has_breaking_impacts: !impacted_assets.is_empty(),
        impacted_assets,
    })
}

#[derive(Clone)]
struct AblationMemNode {
    id: Uuid,
    type_name: String,
    node_key: String,
    properties: serde_json::Map<String, serde_json::Value>,
    metrics: BTreeMap<String, f64>,
    field_sources: serde_json::Map<String, serde_json::Value>,
    source_dataset_id: Option<Uuid>,
    updated_at: DateTime<Utc>,
}

#[derive(Clone)]
struct AblationMemLink {
    id: Uuid,
    link_type: String,
    src_node_id: Uuid,
    dst_node_id: Uuid,
    weight: f64,
    properties: serde_json::Map<String, serde_json::Value>,
    metrics: BTreeMap<String, f64>,
    source_dataset_id: Option<Uuid>,
    updated_at: DateTime<Utc>,
}

async fn load_ablation_snapshot_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
) -> Result<
    (
        BTreeMap<Uuid, AblationMemNode>,
        BTreeMap<Uuid, AblationMemLink>,
        BTreeMap<String, Uuid>,
    ),
    AppError,
> {
    let node_rows = sqlx::query(
        "SELECT id, type_name, node_key, properties, metrics,
                COALESCE(field_sources, '{}'::jsonb) AS field_sources,
                source_dataset_id, updated_at
           FROM xb_nodes
          WHERE tenant_id = $1 AND subgraph_slug = $2
          ORDER BY id ASC",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load ablation xb_nodes failed: {err}")))?;

    let mut nodes = BTreeMap::new();
    for r in node_rows {
        let id: Uuid = r.get("id");
        let properties = r
            .get::<serde_json::Value, _>("properties")
            .as_object()
            .cloned()
            .unwrap_or_default();
        let metrics: BTreeMap<String, f64> =
            serde_json::from_value(r.get("metrics")).unwrap_or_default();
        let field_sources = r
            .get::<serde_json::Value, _>("field_sources")
            .as_object()
            .cloned()
            .unwrap_or_default();
        nodes.insert(
            id,
            AblationMemNode {
                id,
                type_name: r.get("type_name"),
                node_key: r.get("node_key"),
                properties,
                metrics,
                field_sources,
                source_dataset_id: r.get("source_dataset_id"),
                updated_at: r.get("updated_at"),
            },
        );
    }

    let link_rows = sqlx::query(
        "SELECT id, link_type, src_node_id, dst_node_id, COALESCE(weight, 1.0) AS weight,
                properties, metrics, source_dataset_id, updated_at
           FROM xb_links
          WHERE tenant_id = $1 AND subgraph_slug = $2
          ORDER BY id ASC",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load ablation xb_links failed: {err}")))?;

    let mut links = BTreeMap::new();
    for r in link_rows {
        let id: Uuid = r.get("id");
        let properties = r
            .get::<serde_json::Value, _>("properties")
            .as_object()
            .cloned()
            .unwrap_or_default();
        let metrics: BTreeMap<String, f64> =
            serde_json::from_value(r.get("metrics")).unwrap_or_default();
        links.insert(
            id,
            AblationMemLink {
                id,
                link_type: r.get("link_type"),
                src_node_id: r.get("src_node_id"),
                dst_node_id: r.get("dst_node_id"),
                weight: r.get("weight"),
                properties,
                metrics,
                source_dataset_id: r.get("source_dataset_id"),
                updated_at: r.get("updated_at"),
            },
        );
    }

    let map_rows = sqlx::query(
        "SELECT name, dataset_id FROM xb_mappings
          WHERE tenant_id = $1 AND subgraph_slug = $2 AND dataset_id IS NOT NULL",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load ablation xb_mappings failed: {err}")))?;
    let mut mapping_ds = BTreeMap::new();
    for r in map_rows {
        if let Some(ds_id) = r.get::<Option<Uuid>, _>("dataset_id") {
            mapping_ds.insert(r.get("name"), ds_id);
        }
    }

    Ok((nodes, links, mapping_ds))
}

fn strip_rule_outputs_for_ablation(
    doc: &SchemaDoc,
    nodes: &mut BTreeMap<Uuid, AblationMemNode>,
    links: &mut BTreeMap<Uuid, AblationMemLink>,
) {
    let mut node_rule_targets: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for nt in &doc.node_types {
        let entry = node_rule_targets.entry(nt.name.as_str()).or_default();
        for r in &nt.agg_rules {
            entry.insert(r.target_metric.as_str());
        }
        for d in &nt.derived_rules {
            if d.enabled {
                entry.insert(d.target_metric.as_str());
            }
        }
    }
    for n in nodes.values_mut() {
        if let Some(targets) = node_rule_targets.get(n.type_name.as_str()) {
            for &m in targets {
                let _prev = n.metrics.remove(m);
            }
        }
    }

    let mut edge_rule_targets: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for et in &doc.edge_types {
        let entry = edge_rule_targets.entry(et.name.as_str()).or_default();
        for r in &et.agg_rules {
            entry.insert(r.target_metric.as_str());
        }
        for d in &et.derived_rules {
            if d.enabled {
                entry.insert(d.target_metric.as_str());
            }
        }
    }
    for l in links.values_mut() {
        if let Some(targets) = edge_rule_targets.get(l.link_type.as_str()) {
            for &m in targets {
                let _prev = l.metrics.remove(m);
            }
        }
    }
}

fn run_ablation_propagation(
    doc: &SchemaDoc,
    nodes: &mut BTreeMap<Uuid, AblationMemNode>,
    links: &mut BTreeMap<Uuid, AblationMemLink>,
) {
    let plan = FourPathDependencyPlan::from_schema(doc);
    for step in &plan.steps {
        match step {
            FourPathRuleStep::NodeDerived {
                type_name,
                target_metric,
                expression,
                ..
            } => apply_ablation_node_derived(type_name, target_metric, expression, nodes),
            FourPathRuleStep::NodeAgg {
                parent_type,
                rule,
                path_kind,
            } => apply_ablation_node_agg(parent_type, rule, *path_kind, nodes, links),
            FourPathRuleStep::EdgeDerived {
                link_type, rule, ..
            } => apply_ablation_edge_derived(link_type, rule, nodes, links),
            FourPathRuleStep::EdgeAgg {
                link_type, rule, ..
            } => apply_ablation_edge_agg(link_type, rule, links),
        }
    }
}

fn apply_ablation_node_derived(
    type_name: &str,
    target_metric: &str,
    expression: &str,
    nodes: &mut BTreeMap<Uuid, AblationMemNode>,
) {
    let Ok(ast) = parse_expr(expression) else {
        return;
    };
    for n in nodes.values_mut().filter(|n| n.type_name == type_name) {
        let mut env = EvalEnv::default();
        crate::aggregate_exec::add_runtime_scope(&mut env, "self", &n.metrics, &n.properties, true);
        if let ExprValue::Number(v) = eval_expr(&ast, &env).value
            && v.is_finite()
        {
            n.metrics.insert(String::from(target_metric), v);
        }
    }
}

fn apply_ablation_node_agg(
    parent_type: &str,
    rule: &AggRuleSpec,
    path_kind: PropagationPathKind,
    nodes: &mut BTreeMap<Uuid, AblationMemNode>,
    links: &BTreeMap<Uuid, AblationMemLink>,
) {
    let filter_ast = rule
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|f| parse_expr(f).ok());
    let parent_ids: Vec<Uuid> = nodes
        .values()
        .filter(|n| n.type_name == parent_type)
        .map(|n| n.id)
        .collect();
    let mut updates = Vec::with_capacity(parent_ids.len());
    for pid in parent_ids {
        let val = if path_kind == PropagationPathKind::EdgeToVertex {
            eval_ablation_e2v(pid, rule, filter_ast.as_ref(), links)
        } else {
            eval_ablation_v2v(pid, rule, filter_ast.as_ref(), nodes, links)
        };
        if let Some(v) = val {
            updates.push((pid, v));
        }
    }
    for (pid, v) in updates {
        if let Some(n) = nodes.get_mut(&pid) {
            n.metrics.insert(rule.target_metric.clone(), v);
        }
    }
}

fn eval_ablation_v2v(
    pid: Uuid,
    rule: &AggRuleSpec,
    filter_ast: Option<&Expr>,
    nodes: &BTreeMap<Uuid, AblationMemNode>,
    links: &BTreeMap<Uuid, AblationMemLink>,
) -> Option<f64> {
    let mut samples: Vec<(Option<f64>, f64, DateTime<Utc>, String)> = Vec::new();
    for l in links.values() {
        if l.link_type != rule.via_link_type {
            continue;
        }
        let child_id = match rule.direction {
            LinkDirection::Out if l.src_node_id == pid => l.dst_node_id,
            LinkDirection::In if l.dst_node_id == pid => l.src_node_id,
            _ => continue,
        };
        let Some(c) = nodes.get(&child_id) else {
            continue;
        };
        if c.type_name != rule.source_type_name {
            continue;
        }
        if let Some(ast) = filter_ast {
            let mut env = EvalEnv::default();
            crate::aggregate_exec::add_runtime_scope(
                &mut env,
                "self",
                &c.metrics,
                &c.properties,
                true,
            );
            if !matches!(eval_expr(ast, &env).value, ExprValue::Bool(true)) {
                continue;
            }
        }
        samples.push((
            c.metrics.get(&rule.source_metric).copied(),
            l.weight,
            c.updated_at,
            c.node_key.clone(),
        ));
    }
    reduce_ablation_agg_samples(&samples, rule.op, rule.weight_by_link)
}

fn eval_ablation_e2v(
    pid: Uuid,
    rule: &AggRuleSpec,
    filter_ast: Option<&Expr>,
    links: &BTreeMap<Uuid, AblationMemLink>,
) -> Option<f64> {
    let mut samples: Vec<(Option<f64>, f64, DateTime<Utc>, String)> = Vec::new();
    for l in links.values() {
        if l.link_type != rule.via_link_type {
            continue;
        }
        let matches_dir = match rule.direction {
            LinkDirection::Out => l.src_node_id == pid,
            LinkDirection::In => l.dst_node_id == pid,
        };
        if !matches_dir {
            continue;
        }
        if let Some(ast) = filter_ast {
            let mut env = EvalEnv::default();
            env.metrics.insert(String::from("weight"), l.weight);
            env.properties
                .insert(String::from("self.weight"), ExprValue::Number(l.weight));
            crate::aggregate_exec::add_runtime_scope(
                &mut env,
                "self",
                &l.metrics,
                &l.properties,
                true,
            );
            if !matches!(eval_expr(ast, &env).value, ExprValue::Bool(true)) {
                continue;
            }
        }
        samples.push((
            l.metrics.get(&rule.source_metric).copied(),
            l.weight,
            l.updated_at,
            l.id.to_string(),
        ));
    }
    reduce_ablation_agg_samples(&samples, rule.op, rule.weight_by_link)
}

fn apply_ablation_edge_derived(
    link_type: &str,
    rule: &EdgeDerivedRuleSpec,
    nodes: &BTreeMap<Uuid, AblationMemNode>,
    links: &mut BTreeMap<Uuid, AblationMemLink>,
) {
    let Ok(ast) = parse_expr(&rule.expression) else {
        return;
    };
    let link_ids: Vec<Uuid> = links
        .values()
        .filter(|l| l.link_type == link_type)
        .map(|l| l.id)
        .collect();
    let mut updates = Vec::with_capacity(link_ids.len());
    for lid in link_ids {
        if let Some(l) = links.get(&lid) {
            let mut env = EvalEnv::default();
            env.metrics.insert(String::from("weight"), l.weight);
            env.properties
                .insert(String::from("self.weight"), ExprValue::Number(l.weight));
            crate::aggregate_exec::add_runtime_scope(
                &mut env,
                "self",
                &l.metrics,
                &l.properties,
                true,
            );
            if rule.path_kind == PropagationPathKind::VertexToEdge {
                if let Some(s) = nodes.get(&l.src_node_id) {
                    crate::aggregate_exec::add_runtime_scope(
                        &mut env,
                        "src",
                        &s.metrics,
                        &s.properties,
                        false,
                    );
                }
                if let Some(d) = nodes.get(&l.dst_node_id) {
                    crate::aggregate_exec::add_runtime_scope(
                        &mut env,
                        "dst",
                        &d.metrics,
                        &d.properties,
                        false,
                    );
                }
            }
            if let ExprValue::Number(v) = eval_expr(&ast, &env).value
                && v.is_finite()
            {
                updates.push((lid, v));
            }
        }
    }
    for (lid, v) in updates {
        if let Some(l) = links.get_mut(&lid) {
            l.metrics.insert(rule.target_metric.clone(), v);
        }
    }
}

fn apply_ablation_edge_agg(
    link_type: &str,
    rule: &EdgeAggRuleSpec,
    links: &mut BTreeMap<Uuid, AblationMemLink>,
) {
    let as_node_agg = AggRuleSpec {
        target_metric: rule.target_metric.clone(),
        op: rule.op,
        via_link_type: rule.via_link_type.clone(),
        direction: rule.direction,
        source_type_name: rule.via_link_type.clone(),
        source_metric: rule.source_metric.clone(),
        filter: rule.filter.clone(),
        weight_by_link: false,
        maturity: rule.maturity,
    };
    let filter_ast = rule
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|f| parse_expr(f).ok());
    let target_ids: Vec<Uuid> = links
        .values()
        .filter(|l| l.link_type == link_type)
        .map(|l| l.id)
        .collect();
    let mut updates = Vec::new();
    for lid in target_ids {
        if let Some(l) = links.get(&lid) {
            let anchor = match rule.direction {
                LinkDirection::Out => l.dst_node_id,
                LinkDirection::In => l.src_node_id,
            };
            if let Some(v) = eval_ablation_e2v(anchor, &as_node_agg, filter_ast.as_ref(), links) {
                updates.push((lid, v));
            }
        }
    }
    for (lid, v) in updates {
        if let Some(l) = links.get_mut(&lid) {
            l.metrics.insert(rule.target_metric.clone(), v);
        }
    }
}

fn reduce_ablation_agg_samples(
    samples: &[(Option<f64>, f64, DateTime<Utc>, String)],
    op: AggFn,
    weight_by_link: bool,
) -> Option<f64> {
    if samples.is_empty() {
        return match op {
            AggFn::Sum | AggFn::Count => Some(0.0),
            _ => None,
        };
    }
    if op == AggFn::Count {
        return Some(f64::from(u32::try_from(samples.len()).unwrap_or(u32::MAX)));
    }
    let pairs: Vec<(f64, f64, DateTime<Utc>, &str)> = samples
        .iter()
        .filter_map(|(v_opt, w, ts, key)| {
            v_opt
                .filter(|v| v.is_finite())
                .map(|v| (v, *w, *ts, key.as_str()))
        })
        .collect();
    if pairs.is_empty() {
        return match op {
            AggFn::Sum => Some(0.0),
            _ => None,
        };
    }
    match op {
        AggFn::Sum => Some(if weight_by_link {
            pairs.iter().map(|(v, w, _, _)| v * w).sum()
        } else {
            pairs.iter().map(|(v, _, _, _)| *v).sum()
        }),
        AggFn::Avg => {
            if weight_by_link {
                let w_sum: f64 = pairs.iter().map(|(_, w, _, _)| *w).sum();
                (w_sum > 0.0).then(|| pairs.iter().map(|(v, w, _, _)| v * w).sum::<f64>() / w_sum)
            } else {
                let cnt = f64::from(u32::try_from(pairs.len()).unwrap_or(1));
                Some(pairs.iter().map(|(v, _, _, _)| *v).sum::<f64>() / cnt)
            }
        }
        AggFn::Min => pairs.iter().map(|(v, _, _, _)| *v).reduce(f64::min),
        AggFn::Max => pairs.iter().map(|(v, _, _, _)| *v).reduce(f64::max),
        AggFn::Median => {
            let mut vals: Vec<f64> = pairs.iter().map(|(v, _, _, _)| *v).collect();
            vals.sort_by(f64::total_cmp);
            let mid = vals.len() / 2;
            if vals.len() % 2 == 1 {
                vals.get(mid).copied()
            } else {
                let lo = vals.get(mid.saturating_sub(1)).copied()?;
                let hi = vals.get(mid).copied()?;
                Some(f64::midpoint(lo, hi))
            }
        }
        AggFn::CountDistinct => {
            let distinct: BTreeSet<u64> = pairs
                .iter()
                .map(|(v, _, _, _)| (if *v == 0.0 { 0.0 } else { *v }).to_bits())
                .collect();
            Some(f64::from(u32::try_from(distinct.len()).unwrap_or(u32::MAX)))
        }
        AggFn::Last => pairs
            .iter()
            .max_by(|a, b| a.2.cmp(&b.2).then_with(|| a.3.cmp(b.3)))
            .map(|(v, _, _, _)| *v),
        AggFn::Count => None,
    }
}

fn canonical_ablation_state_hash(
    nodes: &BTreeMap<Uuid, AblationMemNode>,
    links: &BTreeMap<Uuid, AblationMemLink>,
) -> String {
    use sha2::{Digest as _, Sha256};

    let mut hasher = Sha256::new();
    for n in nodes.values() {
        hasher.update(n.id.as_bytes());
        hasher.update(b"|");
        hasher.update(n.type_name.as_bytes());
        hasher.update(b"|");
        hasher.update(n.node_key.as_bytes());
        for (mk, &mv) in &n.metrics {
            let norm = if mv == 0.0 { 0.0 } else { mv };
            hasher.update(b"|m:");
            hasher.update(mk.as_bytes());
            hasher.update(b"=");
            hasher.update(norm.to_bits().to_le_bytes());
        }
        hasher.update(b"\n");
    }
    for l in links.values() {
        hasher.update(b"L:");
        hasher.update(l.id.as_bytes());
        for (mk, &mv) in &l.metrics {
            let norm = if mv == 0.0 { 0.0 } else { mv };
            hasher.update(b"|m:");
            hasher.update(mk.as_bytes());
            hasher.update(b"=");
            hasher.update(norm.to_bits().to_le_bytes());
        }
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

fn apply_ablation_case(
    case: &AblationCaseSpec,
    base_doc: &SchemaDoc,
    mapping_ds: &BTreeMap<String, Uuid>,
    nodes: &mut BTreeMap<Uuid, AblationMemNode>,
    links: &mut BTreeMap<Uuid, AblationMemLink>,
) -> SchemaDoc {
    let mut doc = base_doc.clone();
    match case.mutation_kind {
        AblationMutationKind::DropRule => {
            let member = case.target_member.as_deref();
            for nt in &mut doc.node_types {
                if nt.name == case.target_type {
                    nt.derived_rules
                        .retain(|r| member.is_some_and(|m| r.target_metric != m));
                    nt.agg_rules
                        .retain(|r| member.is_some_and(|m| r.target_metric != m));
                }
            }
            for et in &mut doc.edge_types {
                if et.name == case.target_type {
                    et.derived_rules
                        .retain(|r| member.is_some_and(|m| r.target_metric != m));
                    et.agg_rules
                        .retain(|r| member.is_some_and(|m| r.target_metric != m));
                }
            }
        }
        AblationMutationKind::DisconnectMapping => {
            disconnect_mapping_in_snapshot(&case.target_type, &mut doc, mapping_ds, nodes, links);
        }
        AblationMutationKind::ClearNodeType => {
            let removed_ids: BTreeSet<Uuid> = nodes
                .values()
                .filter(|n| n.type_name == case.target_type)
                .map(|n| n.id)
                .collect();
            nodes.retain(|id, _| !removed_ids.contains(id));
            links.retain(|_, l| {
                !removed_ids.contains(&l.src_node_id) && !removed_ids.contains(&l.dst_node_id)
            });
        }
    }
    doc
}

fn disconnect_mapping_in_snapshot(
    mapping_name: &str,
    doc: &mut SchemaDoc,
    mapping_ds: &BTreeMap<String, Uuid>,
    nodes: &mut BTreeMap<Uuid, AblationMemNode>,
    links: &mut BTreeMap<Uuid, AblationMemLink>,
) {
    let matched_spec = doc
        .mappings
        .iter()
        .find(|m| m.name == mapping_name)
        .cloned();
    doc.mappings.retain(|m| m.name != mapping_name);
    let ds_id_opt = mapping_ds.get(mapping_name).copied();

    for n in nodes.values_mut() {
        let sourced_fields: Vec<String> = n
            .field_sources
            .iter()
            .filter(|(_, meta)| {
                meta.get("mapping_name").and_then(serde_json::Value::as_str) == Some(mapping_name)
            })
            .map(|(f, _)| f.clone())
            .collect();
        for f in &sourced_fields {
            let _p = n.properties.remove(f);
            let _m = n.metrics.remove(f);
        }
        if let Some(ref spec) = matched_spec
            && n.type_name == spec.node_type
        {
            for mk in spec.metrics.keys() {
                let owned_by_other = n
                    .field_sources
                    .get(mk)
                    .and_then(|v| v.get("mapping_name"))
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|other| other != mapping_name);
                if !owned_by_other {
                    let _m = n.metrics.remove(mk);
                }
            }
        }
    }
    if let Some(ds_id) = ds_id_opt {
        let orphan_node_ids: BTreeSet<Uuid> = nodes
            .values()
            .filter(|n| n.source_dataset_id == Some(ds_id) && n.field_sources.is_empty())
            .map(|n| n.id)
            .collect();
        nodes.retain(|id, _| !orphan_node_ids.contains(id));
        links.retain(|_, l| {
            l.source_dataset_id != Some(ds_id)
                && !orphan_node_ids.contains(&l.src_node_id)
                && !orphan_node_ids.contains(&l.dst_node_id)
        });
    }
}

fn evaluate_ablation_case_diff(
    case: &AblationCaseSpec,
    baseline_nodes: &BTreeMap<Uuid, AblationMemNode>,
    ablated_nodes: &BTreeMap<Uuid, AblationMemNode>,
) -> AblationCaseOutcome {
    let mut all_ids: BTreeSet<Uuid> = baseline_nodes.keys().copied().collect();
    all_ids.extend(ablated_nodes.keys().copied());

    let mut changed_nodes: usize = 0;
    let mut max_abs_diff: f64 = 0.0;
    let metric = case.expected_changed_metric.as_str();

    for nid in all_ids {
        let base_val = baseline_nodes
            .get(&nid)
            .and_then(|n| n.metrics.get(metric))
            .copied();
        let ablated_val = ablated_nodes
            .get(&nid)
            .and_then(|n| n.metrics.get(metric))
            .copied();
        let diff = match (base_val, ablated_val) {
            (Some(b), Some(a)) => (b - a).abs(),
            (Some(b), None) => b.abs(),
            (None, Some(a)) => a.abs(),
            (None, None) => 0.0,
        };
        if diff > 1e-9 {
            changed_nodes = changed_nodes.saturating_add(1);
            if diff > max_abs_diff {
                max_abs_diff = diff;
            }
        }
    }

    AblationCaseOutcome {
        case_name: case.case_name.clone(),
        changed_nodes,
        max_abs_diff,
        invariant_satisfied: changed_nodes > 0,
    }
}

fn score_holdout_assertions(
    assertions: &[HoldoutAssertionSpec],
    baseline_nodes: &BTreeMap<Uuid, AblationMemNode>,
) -> (i32, i32, i32, i32) {
    let by_type_key: BTreeMap<(&str, &str), &AblationMemNode> = baseline_nodes
        .values()
        .map(|n| ((n.type_name.as_str(), n.node_key.as_str()), n))
        .collect();

    let mut tp: i32 = 0;
    let mut fp: i32 = 0;
    let mut fn_cnt: i32 = 0;
    let mut abstentions: i32 = 0;

    for a in assertions {
        let val_opt = by_type_key
            .get(&(a.type_name.as_str(), a.node_key.as_str()))
            .and_then(|n| n.metrics.get(&a.metric))
            .copied()
            .filter(|v| v.is_finite());
        let Some(val) = val_opt else {
            abstentions = abstentions.saturating_add(1);
            continue;
        };
        let pred_pos = val >= a.threshold;
        match (pred_pos, a.expected_positive) {
            (true, true) => tp = tp.saturating_add(1),
            (true, false) => fp = fp.saturating_add(1),
            (false, true) => fn_cnt = fn_cnt.saturating_add(1),
            (false, false) => {}
        }
    }
    (tp, fp, fn_cnt, abstentions)
}

impl PgStore {
    /// Scans all 9 cross-platform downstream consumer tables for breaking schema impacts (`03-STEP43` §43.0).
    ///
    /// # Errors
    /// Returns [`AppError::NotFound`] if `subgraph_slug` or `req.draft_id` does not exist,
    /// or [`AppError::Database`] on SQL query failure.
    pub async fn scan_subgraph_impact(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        req: ImpactScanRequest,
    ) -> Result<SchemaImpactReport, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _ver = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let prev_doc = load_schema_doc_tx(&mut tx, tenant_id, subgraph_slug).await?;

        let (target_doc, resolved_draft_id) = if let Some(did) = req.draft_id {
            let drow = sqlx::query(
                "SELECT schema_doc FROM xb_schema_drafts
                  WHERE tenant_id = $1 AND id = $2 AND subgraph_slug = $3",
            )
            .bind(tenant_id)
            .bind(did)
            .bind(subgraph_slug)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|err| AppError::Database(format!("load draft for impact-scan: {err}")))?
            .ok_or(AppError::NotFound("DRAFT_NOT_FOUND"))?;
            let doc: SchemaDoc = serde_json::from_value(drow.get("schema_doc"))
                .map_err(|err| AppError::Database(format!("decode draft schema_doc: {err}")))?;
            (doc, Some(did))
        } else {
            let latest_opt = sqlx::query(
                "SELECT id, schema_doc FROM xb_schema_drafts
                  WHERE tenant_id = $1 AND subgraph_slug = $2 AND status = 'DRAFT'
                  ORDER BY updated_at DESC LIMIT 1",
            )
            .bind(tenant_id)
            .bind(subgraph_slug)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|err| AppError::Database(format!("load latest active draft: {err}")))?;
            if let Some(drow) = latest_opt {
                let did: Uuid = drow.get("id");
                let doc: SchemaDoc = serde_json::from_value(drow.get("schema_doc"))
                    .map_err(|err| AppError::Database(format!("decode draft schema_doc: {err}")))?;
                (doc, Some(did))
            } else {
                (prev_doc.clone(), None)
            }
        };

        let report = scan_schema_impact_against_doc_tx(
            &mut tx,
            tenant_id,
            subgraph_slug,
            resolved_draft_id,
            &prev_doc,
            &target_doc,
        )
        .await?;
        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit scan_subgraph_impact tx: {err}")))?;
        Ok(report)
    }

    /// Runs isolated in-memory double-run reproducibility, causal ablation, and 4-grid holdout verification (`03-STEP43` §43.0).
    ///
    /// # Errors
    /// Returns [`AppError::NotFound`] if `subgraph_slug` or `req.draft_id` does not exist,
    /// or [`AppError::Database`] on SQL failure.
    pub async fn verify_subgraph_ablation(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        actor_user_id: Option<Uuid>,
        req: AblationVerifyRequest,
    ) -> Result<AblationRunRecord, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let _ver = require_subgraph_exists_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let base_doc = if let Some(did) = req.draft_id {
            let drow = sqlx::query(
                "SELECT schema_doc FROM xb_schema_drafts
                  WHERE tenant_id = $1 AND id = $2 AND subgraph_slug = $3",
            )
            .bind(tenant_id)
            .bind(did)
            .bind(subgraph_slug)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|err| AppError::Database(format!("load draft for ablation-verify: {err}")))?
            .ok_or(AppError::NotFound("DRAFT_NOT_FOUND"))?;
            serde_json::from_value(drow.get("schema_doc"))
                .map_err(|err| AppError::Database(format!("decode draft schema_doc: {err}")))?
        } else {
            load_schema_doc_tx(&mut tx, tenant_id, subgraph_slug).await?
        };

        let (mut raw_nodes, mut raw_links, mapping_ds) =
            load_ablation_snapshot_tx(&mut tx, tenant_id, subgraph_slug).await?;
        strip_rule_outputs_for_ablation(&base_doc, &mut raw_nodes, &mut raw_links);

        let mut run1_nodes = raw_nodes.clone();
        let mut run1_links = raw_links.clone();
        run_ablation_propagation(&base_doc, &mut run1_nodes, &mut run1_links);
        let repro_hash_run1 = canonical_ablation_state_hash(&run1_nodes, &run1_links);

        let mut run2_nodes = raw_nodes.clone();
        let mut run2_links = raw_links.clone();
        run_ablation_propagation(&base_doc, &mut run2_nodes, &mut run2_links);
        let repro_hash_run2 = canonical_ablation_state_hash(&run2_nodes, &run2_links);

        let (tp, fp, fn_cnt, abstentions) =
            score_holdout_assertions(&req.holdout_assertions, &run1_nodes);

        let mut diff_report = Vec::with_capacity(req.cases.len());
        for case in &req.cases {
            let mut case_nodes = raw_nodes.clone();
            let mut case_links = raw_links.clone();
            let ablated_doc = apply_ablation_case(
                case,
                &base_doc,
                &mapping_ds,
                &mut case_nodes,
                &mut case_links,
            );
            run_ablation_propagation(&ablated_doc, &mut case_nodes, &mut case_links);
            diff_report.push(evaluate_ablation_case_diff(case, &run1_nodes, &case_nodes));
        }

        let has_positive_holdout = req.holdout_assertions.iter().any(|h| h.expected_positive);
        let status = if repro_hash_run1 != repro_hash_run2 {
            AblationRunStatus::ReproducibilityFailed
        } else if diff_report.iter().any(|c| !c.invariant_satisfied) {
            AblationRunStatus::AblationInvariantViolated
        } else if has_positive_holdout && tp == 0 && (fp > 0 || fn_cnt > 0 || abstentions > 0) {
            AblationRunStatus::HoldoutFailed
        } else {
            AblationRunStatus::Pass
        };

        persist_ablation_run_tx(
            tx,
            tenant_id,
            subgraph_slug,
            req.draft_id,
            actor_user_id,
            (
                status,
                (tp, fp, fn_cnt, abstentions),
                (repro_hash_run1, repro_hash_run2),
            ),
            diff_report,
        )
        .await
    }
}

type HoldoutCounts = (i32, i32, i32, i32);

async fn persist_ablation_run_tx(
    mut tx: Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    draft_id: Option<Uuid>,
    actor_user_id: Option<Uuid>,
    verdict: (AblationRunStatus, HoldoutCounts, (String, String)),
    diff_report: Vec<AblationCaseOutcome>,
) -> Result<AblationRunRecord, AppError> {
    let (status, (tp, fp, fn_cnt, abstentions), (repro_hash_run1, repro_hash_run2)) = verdict;
    let diff_json = serde_json::to_value(&diff_report)
        .map_err(|err| AppError::Database(format!("serialize ablation diff_report: {err}")))?;

    let row = sqlx::query(
        "INSERT INTO xb_ablation_runs (
             tenant_id, subgraph_slug, draft_id, status,
             true_positives, false_positives, false_negatives, abstentions,
             repro_hash_run1, repro_hash_run2, diff_report_json, created_by
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         RETURNING id, created_at",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .bind(draft_id)
    .bind(status.as_str())
    .bind(tp)
    .bind(fp)
    .bind(fn_cnt)
    .bind(abstentions)
    .bind(&repro_hash_run1)
    .bind(&repro_hash_run2)
    .bind(diff_json)
    .bind(actor_user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| AppError::Database(format!("insert xb_ablation_runs failed: {err}")))?;

    let id: Uuid = row.get("id");
    let created_at: DateTime<Utc> = row.get("created_at");
    tx.commit()
        .await
        .map_err(|err| AppError::Database(format!("commit verify_subgraph_ablation tx: {err}")))?;

    Ok(AblationRunRecord {
        id,
        subgraph_slug: String::from(subgraph_slug),
        draft_id,
        status,
        true_positives: tp,
        false_positives: fp,
        false_negatives: fn_cnt,
        abstentions,
        repro_hash_run1,
        repro_hash_run2,
        diff_report,
        created_by: actor_user_id,
        created_at,
    })
}

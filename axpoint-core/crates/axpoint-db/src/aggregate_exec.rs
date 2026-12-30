//! Derived metric and dynamic neighbor aggregation executor & explainability (`06-STEP05-06` §06.3–§06.4).

use std::collections::{BTreeMap, BTreeSet};
use std::num::FpCategory;

use axpoint_domain::AppError;
use axpoint_domain::enums::{AggFn, JobKind, OutboxTopic, PropagationPathKind};
use axpoint_domain::expr::{
    BinaryOp, EvalEnv, EvalWarningCode, Expr, ExprValue, UnaryOp, collect_references,
    eval as eval_expr, parse as parse_expr,
};
use axpoint_domain::platform::{NewJob, NewOutboxEvent};
use axpoint_domain::rollup::{
    DirtyInstance, ExplainInputItem, FourPathDependencyPlan, FourPathRuleStep,
    GraphAggregateJobPayload, LinkMetricExplainResponse, MetricDependencyPlan,
    MetricExplainResponse, MetricProducer, MetricRuleStep, MetricVertex, PropagationVertex,
};
use axpoint_domain::studio::{
    AggRuleSpec, DerivedRuleSpec, EdgeAggRuleSpec, EdgeDerivedRuleSpec, LinkDirection,
    PropertyKind, SchemaDoc,
};
use axpoint_domain::topology::BlueNode;
use chrono::{DateTime, Timelike, Utc};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::PgStore;
use crate::jobs::enqueue_job_tx;
use crate::nodes::decode_blue_node;
use crate::outbox::insert_outbox_tx;
use crate::tenant::begin_tenant_tx;

const RELATIVE_TOLERANCE: f64 = 1e-12;
const BATCH_LIMIT: usize = 5_000;
const MAX_EXPLAIN_INPUTS: i64 = 200;

struct RollupExecStats {
    changed_nodes: BTreeSet<Uuid>,
    changed_metrics: BTreeSet<String>,
    points_written: usize,
}

struct ChildMetricSample {
    node_id: Uuid,
    node_key: String,
    type_name: String,
    title: String,
    properties: serde_json::Map<String, serde_json::Value>,
    metrics: BTreeMap<String, f64>,
    link_weight: f64,
    updated_at: DateTime<Utc>,
}

struct TargetResolveCtx<'a> {
    subgraph_slug: &'a str,
    is_full_all: bool,
    full_type_opt: Option<&'a str>,
    direct_seed_by_type: &'a BTreeMap<String, BTreeSet<Uuid>>,
    dirty_instances: &'a BTreeSet<DirtyInstance>,
}

struct StepExecScope<'a> {
    tenant_id: &'a str,
    subgraph_slug: &'a str,
    batch_id: Uuid,
}

struct MetricUpdateCtx<'a> {
    tenant_id: &'a str,
    batch_id: Uuid,
    target_v: &'a MetricVertex,
    source_tag: &'a str,
}

/// Enqueues a `JobKind::GraphAggregate` job, coalescing into an existing `PENDING` job when matching (`06-STEP05-06` §06.3.3).
///
/// # Errors
/// Returns [`AppError::Database`] if enqueueing into `ax_jobs` fails.
pub async fn enqueue_graph_aggregate_impl(
    store: &PgStore,
    tenant_id: &str,
    payload: GraphAggregateJobPayload,
    idempotency_key: Option<String>,
) -> Result<Uuid, AppError> {
    let base_key = idempotency_key
        .map(|k| String::from(k.trim()))
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| format!("agg:{}", payload.canonical_hash()));

    let payload_json = serde_json::to_value(&payload)
        .map_err(|err| AppError::Database(format!("serialize GraphAggregateJobPayload: {err}")))?;

    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;
    let pending_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM ax_jobs
          WHERE tenant_id = $1
            AND kind = 'GRAPH_AGGREGATE'
            AND status = 'PENDING'
            AND (idempotency_key = $2 OR idempotency_key LIKE ($2 || ':%'))
          ORDER BY created_at DESC
          LIMIT 1",
    )
    .bind(tenant_id)
    .bind(&base_key)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|err| AppError::Database(format!("check pending graph_aggregate job: {err}")))?;

    if let Some(existing_id) = pending_id {
        tx.commit().await.map_err(|err| {
            AppError::Database(format!("commit coalesced graph_aggregate job: {err}"))
        })?;
        return Ok(existing_id);
    }

    let key_taken: bool = sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM ax_jobs
              WHERE tenant_id = $1 AND kind = 'GRAPH_AGGREGATE' AND idempotency_key = $2
         )",
    )
    .bind(tenant_id)
    .bind(&base_key)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| AppError::Database(format!("check historical graph_aggregate key: {err}")))?;

    let effective_key = if key_taken {
        format!("{base_key}:{}", Uuid::new_v4())
    } else {
        base_key
    };

    let job =
        NewJob::new(JobKind::GraphAggregate, payload_json).with_idempotency_key(effective_key);
    let job_id = enqueue_job_tx(&mut tx, tenant_id, &job).await?;
    tx.commit()
        .await
        .map_err(|err| AppError::Database(format!("commit enqueue graph_aggregate job: {err}")))?;
    Ok(job_id)
}

/// RAII guard for a session-level `pg_advisory_lock(hashtext($1))` connection.
///
/// Only explicit [`HashedAdvisoryLockGuard::unlock`] returns the underlying `PoolConnection`
/// back to `PgPool`; any early `?` return, unlock failure, or Tokio task cancellation drops
/// `conn.detach()`, closing the physical PostgreSQL session instead of returning a locked session.
struct HashedAdvisoryLockGuard {
    conn: Option<sqlx::pool::PoolConnection<Postgres>>,
    lock_name: String,
}

impl HashedAdvisoryLockGuard {
    async fn acquire(pool: &sqlx::PgPool, lock_name: String) -> Result<Self, AppError> {
        let mut conn = pool.acquire().await.map_err(|err| {
            AppError::Database(format!("acquire advisory lock connection: {err}"))
        })?;
        sqlx::query("SELECT pg_advisory_lock(hashtext($1))")
            .bind(&lock_name)
            .execute(&mut *conn)
            .await
            .map_err(|err| AppError::Database(format!("acquire pg_advisory_lock failed: {err}")))?;
        Ok(Self {
            conn: Some(conn),
            lock_name,
        })
    }

    async fn unlock(mut self) -> Result<(), AppError> {
        let Some(mut conn) = self.conn.take() else {
            return Ok(());
        };
        if let Err(err) = sqlx::query("SELECT pg_advisory_unlock(hashtext($1))")
            .bind(&self.lock_name)
            .execute(&mut *conn)
            .await
        {
            drop(conn.detach());
            return Err(AppError::Database(format!(
                "release pg_advisory_lock '{}' failed: {err}",
                self.lock_name
            )));
        }
        Ok(())
    }
}

impl Drop for HashedAdvisoryLockGuard {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            drop(conn.detach());
        }
    }
}

/// Executes `GRAPH_AGGREGATE` under session-level `pg_advisory_lock(hashtext('xb_agg:' || tenant))` (`06-STEP05-06` §06.3.2).
///
/// # Errors
/// Returns [`AppError::Database`] if acquiring the advisory lock or executing rollup SQL fails.
pub async fn execute_graph_aggregate_impl(
    store: &PgStore,
    tenant_id: &str,
    payload: &GraphAggregateJobPayload,
) -> Result<serde_json::Value, AppError> {
    let lock_name = format!("xb_agg:{tenant_id}");
    let lock_guard = HashedAdvisoryLockGuard::acquire(store.pool(), lock_name.clone()).await?;

    let exec_result = run_graph_aggregate_locked(store, tenant_id, payload).await;

    if let Err(unlock_err) = lock_guard.unlock().await {
        tracing::warn!(
            tenant_id = tenant_id,
            lock_name = %lock_name,
            error = %unlock_err,
            "failed to release pg_advisory_lock cleanly"
        );
    }

    exec_result
}

/// Acquires the tenant-scoped `xb_agg:{tenant_id}` transaction advisory lock so synchronous
/// 4-path mutations (`write_link_metrics`, `invoke_object_action`, `Trial Tick`) serialize
/// cleanly with background `GRAPH_AGGREGATE` workers without lock-order inversion (`04-STEP26`).
pub(crate) async fn acquire_tenant_agg_xact_lock(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
) -> Result<(), AppError> {
    let lock_name = format!("xb_agg:{tenant_id}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(&lock_name)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("acquire xb_agg xact advisory lock: {err}")))?;
    Ok(())
}

async fn run_graph_aggregate_locked(
    store: &PgStore,
    tenant_id: &str,
    payload: &GraphAggregateJobPayload,
) -> Result<serde_json::Value, AppError> {
    let subgraph_slug = payload.effective_subgraph();
    let doc = load_subgraph_schema_doc(store, tenant_id, subgraph_slug).await?;
    if has_four_path_edge_rules(&doc) {
        return run_four_path_aggregate_locked(store, tenant_id, subgraph_slug, &doc).await;
    }
    let plan = MetricDependencyPlan::from_schema(&doc);
    let layers = plan.layers();
    if layers.is_empty() {
        return Ok(serde_json::json!({ "nodes_changed": 0, "points_written": 0 }));
    }

    let full_type_opt = payload
        .full_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_full_all = payload.full && full_type_opt.is_none();

    let (mut dirty_instances, direct_seed_by_type) =
        initialize_dirty_seeds(store, tenant_id, &doc, payload, is_full_all, full_type_opt).await?;

    let mut stats = RollupExecStats {
        changed_nodes: BTreeSet::new(),
        changed_metrics: BTreeSet::new(),
        points_written: 0,
    };
    let batch_id = Uuid::new_v4();
    let scope = StepExecScope {
        tenant_id,
        subgraph_slug,
        batch_id,
    };

    for layer in &layers {
        for step in layer {
            let resolve_ctx = TargetResolveCtx {
                subgraph_slug,
                is_full_all,
                full_type_opt,
                direct_seed_by_type: &direct_seed_by_type,
                dirty_instances: &dirty_instances,
            };
            let target_ids = resolve_step_targets(store, tenant_id, step, &resolve_ctx).await?;
            if target_ids.is_empty() {
                continue;
            }
            execute_rule_step_batches(
                store,
                &scope,
                step,
                &target_ids,
                &mut dirty_instances,
                &mut stats,
            )
            .await?;
        }
    }

    if !stats.changed_nodes.is_empty() {
        emit_aggregate_outbox_and_rollup(store, tenant_id, &stats).await?;
    }

    Ok(serde_json::json!({
        "nodes_changed": stats.changed_nodes.len(),
        "points_written": stats.points_written,
    }))
}

async fn initialize_dirty_seeds(
    store: &PgStore,
    tenant_id: &str,
    doc: &SchemaDoc,
    payload: &GraphAggregateJobPayload,
    is_full_all: bool,
    full_type_opt: Option<&str>,
) -> Result<(BTreeSet<DirtyInstance>, BTreeMap<String, BTreeSet<Uuid>>), AppError> {
    if is_full_all {
        return Ok((BTreeSet::new(), BTreeMap::new()));
    }

    let declared_metrics: BTreeMap<&str, Vec<String>> = doc
        .node_types
        .iter()
        .map(|nt| {
            let ms = nt
                .properties
                .iter()
                .filter(|p| p.kind == PropertyKind::Metric)
                .map(|p| p.name.clone())
                .collect();
            (nt.name.as_str(), ms)
        })
        .collect();

    let subgraph_slug = payload.effective_subgraph();
    let mut dirty = BTreeSet::new();
    let mut direct_by_type: BTreeMap<String, BTreeSet<Uuid>> = BTreeMap::new();
    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;

    if let Some(ft) = full_type_opt {
        let rows = sqlx::query(
            "SELECT id FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = $2 AND type_name = $3",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(ft)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("load full_type seed nodes: {err}")))?;
        let ms = declared_metrics.get(ft).cloned().unwrap_or_default();
        for r in rows {
            let nid: Uuid = r.get("id");
            direct_by_type
                .entry(String::from(ft))
                .or_default()
                .insert(nid);
            for m in &ms {
                dirty.insert(DirtyInstance {
                    node_id: nid,
                    type_name: String::from(ft),
                    metric: m.clone(),
                });
            }
        }
    }

    if !payload.node_ids.is_empty() {
        let rows = sqlx::query(
            "SELECT id, type_name, metrics FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = $2 AND id = ANY($3)",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(&payload.node_ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("load payload seed nodes: {err}")))?;

        for r in rows {
            let nid: Uuid = r.get("id");
            let tname: String = r.get("type_name");
            if payload.metrics.is_empty() {
                direct_by_type.entry(tname.clone()).or_default().insert(nid);
                let mut all_m: BTreeSet<String> = declared_metrics
                    .get(tname.as_str())
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                let cur_m: BTreeMap<String, f64> =
                    serde_json::from_value(r.get("metrics")).unwrap_or_default();
                all_m.extend(cur_m.into_keys());
                for m in all_m {
                    dirty.insert(DirtyInstance {
                        node_id: nid,
                        type_name: tname.clone(),
                        metric: m,
                    });
                }
            } else {
                for m in &payload.metrics {
                    dirty.insert(DirtyInstance {
                        node_id: nid,
                        type_name: tname.clone(),
                        metric: m.clone(),
                    });
                }
            }
        }
    }

    tx.commit()
        .await
        .map_err(|err| AppError::Database(format!("commit initialize_dirty_seeds: {err}")))?;
    Ok((dirty, direct_by_type))
}

async fn resolve_step_targets(
    store: &PgStore,
    tenant_id: &str,
    step: &MetricRuleStep,
    ctx: &TargetResolveCtx<'_>,
) -> Result<BTreeSet<Uuid>, AppError> {
    let target_v = step.target_vertex();
    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;

    if ctx.is_full_all || ctx.full_type_opt == Some(target_v.type_name.as_str()) {
        let rows = sqlx::query(
            "SELECT id FROM xb_nodes WHERE tenant_id = $1 AND subgraph_slug = $2 AND type_name = $3",
        )
        .bind(tenant_id)
        .bind(ctx.subgraph_slug)
        .bind(&target_v.type_name)
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("load full target nodes: {err}")))?;
        let out: BTreeSet<Uuid> = rows.into_iter().map(|r| r.get("id")).collect();
        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit full target lookup: {err}")))?;
        return Ok(out);
    }

    let mut targets: BTreeSet<Uuid> = ctx
        .direct_seed_by_type
        .get(&target_v.type_name)
        .cloned()
        .unwrap_or_default();

    match step {
        MetricRuleStep::Derived { type_name, .. } => {
            for d in ctx.dirty_instances {
                let sv = MetricVertex::new(d.type_name.clone(), d.metric.clone());
                if d.type_name == *type_name && step.depends_on(&sv) {
                    targets.insert(d.node_id);
                }
            }
        }
        MetricRuleStep::Aggregation { parent_type, rule } => {
            let dirty_children: Vec<Uuid> = ctx
                .dirty_instances
                .iter()
                .filter(|d| {
                    let sv = MetricVertex::new(d.type_name.clone(), d.metric.clone());
                    step.depends_on(&sv)
                })
                .map(|d| d.node_id)
                .collect();

            if !dirty_children.is_empty() {
                let sql = match rule.direction {
                    LinkDirection::Out => {
                        "SELECT DISTINCT p.id
                           FROM xb_links l
                           JOIN xb_nodes p ON p.tenant_id = l.tenant_id AND p.id = l.src_node_id
                          WHERE l.tenant_id = $1
                            AND l.subgraph_slug = $2
                            AND p.subgraph_slug = $2
                            AND l.link_type = $3
                            AND l.dst_node_id = ANY($4)
                            AND p.type_name = $5"
                    }
                    LinkDirection::In => {
                        "SELECT DISTINCT p.id
                           FROM xb_links l
                           JOIN xb_nodes p ON p.tenant_id = l.tenant_id AND p.id = l.dst_node_id
                          WHERE l.tenant_id = $1
                            AND l.subgraph_slug = $2
                            AND p.subgraph_slug = $2
                            AND l.link_type = $3
                            AND l.src_node_id = ANY($4)
                            AND p.type_name = $5"
                    }
                };
                let rows = sqlx::query(sql)
                    .bind(tenant_id)
                    .bind(ctx.subgraph_slug)
                    .bind(&rule.via_link_type)
                    .bind(&dirty_children)
                    .bind(parent_type)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(|err| {
                        AppError::Database(format!("lookup dirty parent nodes: {err}"))
                    })?;
                for r in rows {
                    targets.insert(r.get("id"));
                }
            }
        }
    }

    tx.commit()
        .await
        .map_err(|err| AppError::Database(format!("commit resolve_step_targets: {err}")))?;
    Ok(targets)
}

async fn execute_rule_step_batches(
    store: &PgStore,
    scope: &StepExecScope<'_>,
    step: &MetricRuleStep,
    target_ids: &BTreeSet<Uuid>,
    dirty_instances: &mut BTreeSet<DirtyInstance>,
    stats: &mut RollupExecStats,
) -> Result<(), AppError> {
    let all_ids: Vec<Uuid> = target_ids.iter().copied().collect();
    let target_v = step.target_vertex();
    let source_tag = match step {
        MetricRuleStep::Derived { .. } => "DERIVED",
        MetricRuleStep::Aggregation { .. } => "AGGREGATION",
    };

    for chunk in all_ids.chunks(BATCH_LIMIT) {
        let mut tx = begin_tenant_tx(store.pool(), scope.tenant_id).await?;
        let computed = match step {
            MetricRuleStep::Derived { expression, .. } => {
                compute_derived_batch_tx(&mut tx, scope.tenant_id, chunk, expression).await?
            }
            MetricRuleStep::Aggregation { rule, .. } => {
                compute_aggregation_batch_tx(
                    &mut tx,
                    scope.tenant_id,
                    scope.subgraph_slug,
                    chunk,
                    rule,
                )
                .await?
            }
        };

        let upd_ctx = MetricUpdateCtx {
            tenant_id: scope.tenant_id,
            batch_id: scope.batch_id,
            target_v: &target_v,
            source_tag,
        };
        apply_computed_metric_updates_tx(&mut tx, &upd_ctx, &computed, dirty_instances, stats)
            .await?;

        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit rule step batch failed: {err}")))?;
    }
    Ok(())
}

async fn compute_derived_batch_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    node_ids: &[Uuid],
    expression: &str,
) -> Result<BTreeMap<Uuid, Option<f64>>, AppError> {
    let ast =
        parse_expr(expression).map_err(|issue| AppError::bad("EXPR_INVALID", issue.message))?;

    let rows = sqlx::query(
        "SELECT id, properties, metrics
           FROM xb_nodes
          WHERE tenant_id = $1 AND id = ANY($2)",
    )
    .bind(tenant_id)
    .bind(node_ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load nodes for derived batch: {err}")))?;

    let mut out = BTreeMap::new();
    for r in rows {
        let nid: Uuid = r.get("id");
        let props_map = match r.get::<serde_json::Value, _>("properties") {
            serde_json::Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let metrics_map: BTreeMap<String, f64> =
            serde_json::from_value(r.get("metrics")).unwrap_or_default();
        let env = EvalEnv::from_node(&metrics_map, &props_map);
        let rep = eval_expr(&ast, &env);
        let val = match rep.value {
            ExprValue::Number(v) if v.is_finite() => Some(normalize_zero(v)),
            _ => None,
        };
        out.insert(nid, val);
    }
    Ok(out)
}

async fn compute_aggregation_batch_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    parent_ids: &[Uuid],
    rule: &AggRuleSpec,
) -> Result<BTreeMap<Uuid, Option<f64>>, AppError> {
    let filter_ast = match rule.filter.as_deref().map(str::trim) {
        Some(f) if !f.is_empty() => {
            Some(parse_expr(f).map_err(|issue| AppError::bad("EXPR_INVALID", issue.message))?)
        }
        _ => None,
    };

    if rule.op != AggFn::Last {
        let pg_filter = match &filter_ast {
            None => Some(String::from("TRUE")),
            Some(ast) => try_translate_pg_child_filter(ast),
        };
        if let Some(where_pred) = pg_filter {
            return compute_aggregation_sql_tx(
                tx,
                tenant_id,
                subgraph_slug,
                parent_ids,
                rule,
                &where_pred,
            )
            .await;
        }
    }

    compute_aggregation_fallback_tx(tx, tenant_id, parent_ids, rule, filter_ast.as_ref()).await
}

async fn compute_aggregation_sql_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    parent_ids: &[Uuid],
    rule: &AggRuleSpec,
    where_pred: &str,
) -> Result<BTreeMap<Uuid, Option<f64>>, AppError> {
    let mv = "(c.metrics ->> $5)::double precision";
    let lw = "COALESCE(l.weight, 1.0)";
    let agg_expr = match (rule.op, rule.weight_by_link) {
        (AggFn::Sum, false) => format!(
            "CASE WHEN COUNT(c.id) = 0 THEN 0.0::double precision ELSE COALESCE(SUM({mv}), 0.0::double precision) END"
        ),
        (AggFn::Sum, true) => format!(
            "CASE WHEN COUNT(c.id) = 0 THEN 0.0::double precision ELSE COALESCE(SUM(({mv}) * ({lw})), 0.0::double precision) END"
        ),
        (AggFn::Count, _) => String::from("COUNT(c.id)::double precision"),
        (AggFn::Avg, false) => format!("AVG({mv})"),
        (AggFn::Avg, true) => format!(
            "CASE WHEN COALESCE(SUM(CASE WHEN {mv} IS NOT NULL THEN {lw} ELSE 0.0 END), 0.0) > 0.0 \
             THEN SUM(({mv}) * ({lw})) / SUM(CASE WHEN {mv} IS NOT NULL THEN {lw} ELSE 0.0 END) \
             ELSE NULL END"
        ),
        (AggFn::Min, _) => format!("MIN({mv})"),
        (AggFn::Max, _) => format!("MAX({mv})"),
        (AggFn::CountDistinct, _) => format!(
            "CASE WHEN COUNT({mv}) = 0 THEN NULL ELSE COUNT(DISTINCT {mv})::double precision END"
        ),
        (AggFn::Median, _) => format!("percentile_cont(0.5) WITHIN GROUP (ORDER BY {mv})"),
        (AggFn::Last, _) => String::from("NULL::double precision"),
    };

    let join_cond = match rule.direction {
        LinkDirection::Out => "l.src_node_id = p.parent_id AND c.id = l.dst_node_id",
        LinkDirection::In => "l.dst_node_id = p.parent_id AND c.id = l.src_node_id",
    };

    let sql = format!(
        "SELECT p.parent_id, ({agg_expr}) AS agg_val
           FROM UNNEST($2::uuid[]) AS p(parent_id)
           LEFT JOIN (
               xb_links l
               JOIN xb_nodes c
                 ON c.tenant_id = l.tenant_id
                AND c.subgraph_slug = l.subgraph_slug
                AND c.type_name = $4
                AND ({where_pred})
           ) ON l.tenant_id = $1
            AND l.subgraph_slug = $6
            AND l.link_type = $3
            AND {join_cond}
          GROUP BY p.parent_id"
    );

    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(tenant_id)
        .bind(parent_ids)
        .bind(&rule.via_link_type)
        .bind(&rule.source_type_name)
        .bind(&rule.source_metric)
        .bind(subgraph_slug)
        .fetch_all(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("execute SQL neighbor aggregation: {err}")))?;

    let mut out = BTreeMap::new();
    for r in rows {
        let pid: Uuid = r.get("parent_id");
        let val: Option<f64> = r.get("agg_val");
        out.insert(pid, val.filter(|v| v.is_finite()).map(normalize_zero));
    }
    Ok(out)
}

async fn compute_aggregation_fallback_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    parent_ids: &[Uuid],
    rule: &AggRuleSpec,
    filter_ast: Option<&Expr>,
) -> Result<BTreeMap<Uuid, Option<f64>>, AppError> {
    let grouped = fetch_neighbor_samples_tx(tx, tenant_id, parent_ids, rule, None).await?;
    let mut out = BTreeMap::new();
    for &pid in parent_ids {
        let samples = grouped.get(&pid).map_or(&[][..], Vec::as_slice);
        let filtered: Vec<&ChildMetricSample> = samples
            .iter()
            .filter(|s| {
                filter_ast.is_none_or(|ast| {
                    let env = EvalEnv::from_node(&s.metrics, &s.properties);
                    matches!(eval_expr(ast, &env).value, ExprValue::Bool(true))
                })
            })
            .collect();
        out.insert(pid, eval_agg_samples(&filtered, rule));
    }
    Ok(out)
}

fn eval_agg_samples(samples: &[&ChildMetricSample], rule: &AggRuleSpec) -> Option<f64> {
    if samples.is_empty() {
        return match rule.op {
            AggFn::Sum | AggFn::Count => Some(0.0),
            _ => None,
        };
    }
    if rule.op == AggFn::Count {
        let cnt = u32::try_from(samples.len()).map_or_else(
            |_| samples.len().to_string().parse::<f64>().unwrap_or(0.0),
            f64::from,
        );
        return Some(cnt);
    }

    let mut pairs: Vec<(f64, f64, DateTime<Utc>, &str)> = Vec::new();
    for s in samples {
        if let Some(&v) = s.metrics.get(&rule.source_metric)
            && v.is_finite()
        {
            let ts = extract_metric_ts(&s.properties, &rule.source_metric).unwrap_or(s.updated_at);
            pairs.push((v, s.link_weight, ts, s.node_key.as_str()));
        }
    }

    if pairs.is_empty() {
        return match rule.op {
            AggFn::Sum => Some(0.0),
            _ => None,
        };
    }

    let res = match rule.op {
        AggFn::Sum => {
            if rule.weight_by_link {
                Some(pairs.iter().map(|(v, w, _, _)| v * w).sum())
            } else {
                Some(pairs.iter().map(|(v, _, _, _)| *v).sum())
            }
        }
        AggFn::Avg => {
            if rule.weight_by_link {
                let w_sum: f64 = pairs.iter().map(|(_, w, _, _)| *w).sum();
                if w_sum > 0.0 {
                    Some(pairs.iter().map(|(v, w, _, _)| v * w).sum::<f64>() / w_sum)
                } else {
                    None
                }
            } else {
                let cnt = u32::try_from(pairs.len()).map_or_else(
                    |_| pairs.len().to_string().parse::<f64>().unwrap_or(1.0),
                    f64::from,
                );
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
                .map(|(v, _, _, _)| normalize_zero(*v).to_bits())
                .collect();
            u32::try_from(distinct.len()).map_or_else(
                |_| distinct.len().to_string().parse::<f64>().ok(),
                |n| Some(f64::from(n)),
            )
        }
        AggFn::Last => pairs
            .iter()
            .max_by(|a, b| a.2.cmp(&b.2).then_with(|| a.3.cmp(b.3)))
            .map(|(v, _, _, _)| *v),
        AggFn::Count => None,
    };

    res.filter(|v| v.is_finite()).map(normalize_zero)
}

async fn fetch_neighbor_samples_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    parent_ids: &[Uuid],
    rule: &AggRuleSpec,
    row_limit: Option<i64>,
) -> Result<BTreeMap<Uuid, Vec<ChildMetricSample>>, AppError> {
    let join_sql = match rule.direction {
        LinkDirection::Out => {
            "SELECT l.src_node_id AS parent_id, c.id, c.node_key, c.type_name, c.title,
                    c.properties, c.metrics, COALESCE(l.weight, 1.0) AS link_weight, c.updated_at
               FROM xb_links l
               JOIN xb_nodes c ON c.tenant_id = l.tenant_id AND c.id = l.dst_node_id
              WHERE l.tenant_id = $1
                AND l.link_type = $2
                AND l.src_node_id = ANY($3)
                AND c.type_name = $4
              ORDER BY c.node_key ASC
              LIMIT $5"
        }
        LinkDirection::In => {
            "SELECT l.dst_node_id AS parent_id, c.id, c.node_key, c.type_name, c.title,
                    c.properties, c.metrics, COALESCE(l.weight, 1.0) AS link_weight, c.updated_at
               FROM xb_links l
               JOIN xb_nodes c ON c.tenant_id = l.tenant_id AND c.id = l.src_node_id
              WHERE l.tenant_id = $1
                AND l.link_type = $2
                AND l.dst_node_id = ANY($3)
                AND c.type_name = $4
              ORDER BY c.node_key ASC
              LIMIT $5"
        }
    };

    let limit_val = row_limit.unwrap_or(1_000_000_000_i64);
    let rows = sqlx::query(join_sql)
        .bind(tenant_id)
        .bind(&rule.via_link_type)
        .bind(parent_ids)
        .bind(&rule.source_type_name)
        .bind(limit_val)
        .fetch_all(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("fetch neighbor samples failed: {err}")))?;

    let mut out: BTreeMap<Uuid, Vec<ChildMetricSample>> = BTreeMap::new();
    for r in rows {
        let pid: Uuid = r.get("parent_id");
        let props = match r.get::<serde_json::Value, _>("properties") {
            serde_json::Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let metrics: BTreeMap<String, f64> =
            serde_json::from_value(r.get("metrics")).unwrap_or_default();
        out.entry(pid).or_default().push(ChildMetricSample {
            node_id: r.get("id"),
            node_key: r.get("node_key"),
            type_name: r.get("type_name"),
            title: r.get("title"),
            properties: props,
            metrics,
            link_weight: r.get("link_weight"),
            updated_at: r.get("updated_at"),
        });
    }
    Ok(out)
}

async fn apply_computed_metric_updates_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &MetricUpdateCtx<'_>,
    computed: &BTreeMap<Uuid, Option<f64>>,
    dirty_instances: &mut BTreeSet<DirtyInstance>,
    stats: &mut RollupExecStats,
) -> Result<(), AppError> {
    if computed.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = computed.keys().copied().collect();
    let rows = sqlx::query(
        "SELECT id, properties, metrics
           FROM xb_nodes
          WHERE tenant_id = $1 AND id = ANY($2)
          ORDER BY id
          FOR UPDATE",
    )
    .bind(ctx.tenant_id)
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("lock xb_nodes for computed update: {err}")))?;

    let now = Utc::now();
    let now_rfc = now.to_rfc3339();
    let m_name = ctx.target_v.metric.as_str();

    let mut upd_ids = Vec::new();
    let mut upd_props = Vec::new();
    let mut upd_metrics = Vec::new();
    let mut series_ids = Vec::new();
    let mut series_vals = Vec::new();

    for r in rows {
        let nid: Uuid = r.get("id");
        let Some(&new_val) = computed.get(&nid) else {
            continue;
        };
        let mut metrics_map: BTreeMap<String, f64> =
            serde_json::from_value(r.get("metrics")).unwrap_or_default();
        let old_val = metrics_map.get(m_name).copied();

        if values_effectively_equal(old_val, new_val) {
            continue;
        }

        let mut props_map = match r.get::<serde_json::Value, _>("properties") {
            serde_json::Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let mut ts_obj = match props_map.remove("__metric_ts") {
            Some(serde_json::Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };

        if let Some(v) = new_val {
            metrics_map.insert(String::from(m_name), v);
            ts_obj.insert(
                String::from(m_name),
                serde_json::Value::String(now_rfc.clone()),
            );
            series_ids.push(nid);
            series_vals.push(v);
        } else {
            let _ = metrics_map.remove(m_name);
            let _ = ts_obj.remove(m_name);
        }

        if !ts_obj.is_empty() {
            props_map.insert(
                String::from("__metric_ts"),
                serde_json::Value::Object(ts_obj),
            );
        }

        upd_ids.push(nid);
        upd_props.push(serde_json::Value::Object(props_map));
        upd_metrics.push(
            serde_json::to_value(&metrics_map)
                .map_err(|err| AppError::Database(format!("serialize updated metrics: {err}")))?,
        );

        dirty_instances.insert(DirtyInstance {
            node_id: nid,
            type_name: ctx.target_v.type_name.clone(),
            metric: ctx.target_v.metric.clone(),
        });
        stats.changed_nodes.insert(nid);
        stats.changed_metrics.insert(ctx.target_v.metric.clone());
    }

    if !upd_ids.is_empty() {
        persist_node_and_series_batch_tx(
            tx,
            ctx,
            now,
            (&upd_ids, &upd_props, &upd_metrics),
            (&series_ids, &series_vals),
            stats,
        )
        .await?;
    }
    Ok(())
}

async fn persist_node_and_series_batch_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &MetricUpdateCtx<'_>,
    now: DateTime<Utc>,
    node_batch: (&[Uuid], &[serde_json::Value], &[serde_json::Value]),
    series_batch: (&[Uuid], &[f64]),
    stats: &mut RollupExecStats,
) -> Result<(), AppError> {
    let (upd_ids, upd_props, upd_metrics) = node_batch;
    sqlx::query(
        "UPDATE xb_nodes AS n
            SET properties = u.properties,
                metrics = u.metrics,
                row_version = n.row_version + 1,
                updated_at = NOW()
           FROM UNNEST($2::uuid[], $3::jsonb[], $4::jsonb[])
                AS u(id, properties, metrics)
          WHERE n.tenant_id = $1 AND n.id = u.id",
    )
    .bind(ctx.tenant_id)
    .bind(upd_ids)
    .bind(upd_props)
    .bind(upd_metrics)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("batch update xb_nodes computed metrics: {err}")))?;

    let (series_ids, series_vals) = series_batch;
    if !series_ids.is_empty() && is_valid_series_metric_name(&ctx.target_v.metric) {
        sqlx::query(
            "INSERT INTO xb_metric_series (
                 tenant_id, node_id, metric, ts, value, source_tag, batch_id
             )
             SELECT $1, u.node_id, $2, $3, u.val, $4, $5
               FROM UNNEST($6::uuid[], $7::float8[]) AS u(node_id, val)
             ON CONFLICT (tenant_id, node_id, metric, ts, source_tag) DO UPDATE SET
                 value = EXCLUDED.value,
                 batch_id = EXCLUDED.batch_id",
        )
        .bind(ctx.tenant_id)
        .bind(&ctx.target_v.metric)
        .bind(now)
        .bind(ctx.source_tag)
        .bind(ctx.batch_id)
        .bind(series_ids)
        .bind(series_vals)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("insert computed xb_metric_series: {err}")))?;

        let minute_start = now
            .with_second(0)
            .and_then(|t| t.with_nanosecond(0))
            .unwrap_or(now);
        sqlx::query(
            "INSERT INTO xb_rollup_dirty (tenant_id, node_id, metric, minute_start)
             SELECT $1, u.node_id, $2, $3
               FROM UNNEST($4::uuid[]) AS u(node_id)
             ON CONFLICT DO NOTHING",
        )
        .bind(ctx.tenant_id)
        .bind(&ctx.target_v.metric)
        .bind(minute_start)
        .bind(series_ids)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("insert computed xb_rollup_dirty: {err}")))?;

        stats.points_written = stats.points_written.saturating_add(series_ids.len());
    }

    Ok(())
}

async fn emit_aggregate_outbox_and_rollup(
    store: &PgStore,
    tenant_id: &str,
    stats: &RollupExecStats,
) -> Result<(), AppError> {
    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;
    let node_ids: Vec<Uuid> = stats.changed_nodes.iter().copied().collect();
    let metrics: Vec<String> = stats.changed_metrics.iter().cloned().collect();

    let ev = NewOutboxEvent {
        topic: OutboxTopic::NodeMetricsChanged,
        payload: serde_json::json!({
            "node_ids": node_ids,
            "metrics": metrics,
            "origin": "AGGREGATE",
        }),
    };
    let _ = insert_outbox_tx(&mut tx, tenant_id, &ev).await?;

    if stats.points_written > 0 {
        let minute_key = format!("{tenant_id}:{}", Utc::now().format("%Y-%m-%dT%H:%MZ"));
        let rollup_job =
            NewJob::new(JobKind::Rollup, serde_json::json!({})).with_idempotency_key(minute_key);
        let _ = enqueue_job_tx(&mut tx, tenant_id, &rollup_job).await?;
    }

    tx.commit()
        .await
        .map_err(|err| AppError::Database(format!("commit aggregate outbox tx failed: {err}")))?;
    Ok(())
}

/// Explains the provenance, rule, inputs, and warnings of `metric` on `node_id` (`06-STEP05-06` §06.4).
///
/// # Errors
/// Returns [`AppError::NotFound`] if the node does not exist in `tenant_id`, or [`AppError::Database`] on SQL failure.
pub async fn explain_node_metric_impl(
    store: &PgStore,
    tenant_id: &str,
    node_id: Uuid,
    metric: &str,
) -> Result<MetricExplainResponse, AppError> {
    let metric_name = metric.trim();
    if metric_name.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "metric name must not be empty",
        ));
    }

    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;
    let nrow = sqlx::query(
        "SELECT id, subgraph_slug, type_name, node_key, title, properties, metrics,
                geo_lng, geo_lat, source_dataset_id, source_row_key, row_version,
                created_at, updated_at
           FROM xb_nodes
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(node_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|err| AppError::Database(format!("load node for metric explain: {err}")))?
    .ok_or(AppError::NotFound("NODE_NOT_FOUND"))?;

    let subgraph_slug: String = nrow.get("subgraph_slug");
    let node = decode_blue_node(&nrow);
    let value = node.metrics.get(metric_name).copied();
    let doc = crate::studio_repo::load_schema_doc_tx(&mut tx, tenant_id, &subgraph_slug).await?;
    let nt_opt = doc
        .node_types
        .iter()
        .find(|nt| nt.name == node.type_name)
        .cloned();
    let plan = FourPathDependencyPlan::from_schema(&doc);
    let chain = plan.build_rule_chain(&PropagationVertex::node(&node.type_name, metric_name));

    let series_rows = sqlx::query(
        "SELECT ts, value, source_tag
           FROM xb_metric_series
          WHERE tenant_id = $1 AND node_id = $2 AND metric = $3
          ORDER BY ts DESC
          LIMIT 2",
    )
    .bind(tenant_id)
    .bind(node_id)
    .bind(metric_name)
    .fetch_all(&mut *tx)
    .await
    .map_err(|err| {
        AppError::Database(format!("load latest xb_metric_series for explain: {err}"))
    })?;

    let latest_series = series_rows.first();
    let computed_at = extract_metric_ts(&node.properties, metric_name)
        .or_else(|| latest_series.map(|r| r.get("ts")));
    let latest_tag: Option<String> = latest_series.map(|r| r.get("source_tag"));
    let prev_val = extract_metric_prev(&node.properties, metric_name)
        .or_else(|| series_rows.get(1).and_then(|r| r.get("value")));

    let mut response = if let Some(drule) = nt_opt.as_ref().and_then(|nt| {
        nt.derived_rules
            .iter()
            .find(|r| r.enabled && r.target_metric == metric_name)
    }) {
        build_derived_explain(&node, metric_name, value, computed_at, drule)?
    } else if let Some(arule) = nt_opt
        .as_ref()
        .and_then(|nt| nt.agg_rules.iter().find(|r| r.target_metric == metric_name))
    {
        build_agg_explain_tx(
            &mut tx,
            tenant_id,
            &subgraph_slug,
            &doc,
            &node,
            (metric_name, value, computed_at),
            arule,
        )
        .await?
    } else {
        build_non_rule_explain_tx(
            &mut tx,
            (tenant_id, &subgraph_slug),
            &node,
            metric_name,
            value,
            computed_at,
            latest_tag.as_deref(),
        )
        .await?
    };

    if !chain.is_empty() {
        response.rule_chain = chain;
    }
    response.previous_value = prev_val;
    response.current_value = value;
    response.delta = prev_val.zip(value).map(|(p, c)| normalize_zero(c - p));

    tx.commit()
        .await
        .map_err(|err| AppError::Database(format!("commit explain_node_metric tx: {err}")))?;
    Ok(response)
}

fn build_derived_explain(
    node: &BlueNode,
    metric_name: &str,
    value: Option<f64>,
    computed_at: Option<DateTime<Utc>>,
    drule: &DerivedRuleSpec,
) -> Result<MetricExplainResponse, AppError> {
    let rule_json = serde_json::to_value(drule)
        .map_err(|err| AppError::Database(format!("serialize derived rule explain: {err}")))?;

    let mut inputs = Vec::new();
    let mut warnings: Vec<EvalWarningCode> = Vec::new();

    if let Ok(ast) = parse_expr(&drule.expression) {
        let mut env = EvalEnv::default();
        add_runtime_scope(&mut env, "self", &node.metrics, &node.properties, true);
        let rep = eval_expr(&ast, &env);
        warnings = rep.warnings;

        let (ref_metrics, ref_props) = collect_references(&ast);
        for rm in ref_metrics {
            inputs.push(ExplainInputItem {
                node_id: node.id,
                node_key: node.node_key.clone(),
                type_name: node.type_name.clone(),
                title: node.title.clone(),
                metric: rm.clone(),
                value: node.metrics.get(&rm).copied(),
                weight: None,
            });
        }
        for rp in ref_props {
            let clean_key = rp
                .strip_prefix("self.prop.")
                .or_else(|| rp.strip_prefix("self.metric."))
                .or_else(|| rp.strip_prefix("self."))
                .unwrap_or(&rp);
            let num_val = node
                .metrics
                .get(clean_key)
                .copied()
                .or_else(|| {
                    node.properties
                        .get(clean_key)
                        .and_then(serde_json::Value::as_f64)
                })
                .filter(|v| v.is_finite());
            inputs.push(ExplainInputItem {
                node_id: node.id,
                node_key: node.node_key.clone(),
                type_name: node.type_name.clone(),
                title: node.title.clone(),
                metric: if rp.contains('.') {
                    rp
                } else {
                    format!("prop.{rp}")
                },
                value: num_val,
                weight: None,
            });
        }
    }

    let snapshot = serde_json::json!({
        "node_id": node.id,
        "node_key": node.node_key,
        "metrics": node.metrics,
    });

    Ok(MetricExplainResponse {
        node_id: node.id,
        metric: String::from(metric_name),
        value,
        producer: MetricProducer::Derived,
        rule: Some(rule_json),
        inputs,
        computed_at,
        warnings,
        rule_chain: vec![format!(
            "{}.{metric_name} = {}",
            node.type_name, drule.expression
        )],
        previous_value: None,
        current_value: value,
        delta: None,
        input_snapshot: snapshot,
    })
}

async fn build_agg_explain_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    doc: &SchemaDoc,
    node: &BlueNode,
    meta: (&str, Option<f64>, Option<DateTime<Utc>>),
    arule: &AggRuleSpec,
) -> Result<MetricExplainResponse, AppError> {
    let (metric_name, value, computed_at) = meta;
    let rule_json = serde_json::to_value(arule)
        .map_err(|err| AppError::Database(format!("serialize agg rule explain: {err}")))?;

    let is_e2v = !arule.via_link_type.trim().is_empty()
        && (arule.source_type_name == arule.via_link_type
            || (arule.source_type_name.trim().is_empty()
                && doc.edge_types.iter().any(|e| e.name == arule.via_link_type)));

    if is_e2v {
        return build_edge_to_vertex_explain_tx(
            tx,
            tenant_id,
            subgraph_slug,
            node,
            meta,
            arule,
            rule_json,
        )
        .await;
    }

    let filter_ast = arule
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|f| parse_expr(f).ok());

    let grouped =
        fetch_neighbor_samples_tx(tx, tenant_id, &[node.id], arule, Some(MAX_EXPLAIN_INPUTS))
            .await?;

    let mut inputs = Vec::new();
    let mut warnings_set = BTreeSet::new();
    if let Some(samples) = grouped.get(&node.id) {
        for s in samples {
            if let Some(ast) = &filter_ast {
                let env = EvalEnv::from_node(&s.metrics, &s.properties);
                let rep = eval_expr(ast, &env);
                warnings_set.extend(rep.warnings);
                if !matches!(rep.value, ExprValue::Bool(true)) {
                    continue;
                }
            }
            inputs.push(ExplainInputItem {
                node_id: s.node_id,
                node_key: s.node_key.clone(),
                type_name: s.type_name.clone(),
                title: s.title.clone(),
                metric: arule.source_metric.clone(),
                value: s.metrics.get(&arule.source_metric).copied(),
                weight: if arule.weight_by_link {
                    Some(s.link_weight)
                } else {
                    None
                },
            });
        }
    }

    let snapshot = serde_json::json!({ "neighbors": &inputs });

    Ok(MetricExplainResponse {
        node_id: node.id,
        metric: String::from(metric_name),
        value,
        producer: MetricProducer::Agg,
        rule: Some(rule_json),
        inputs,
        computed_at,
        warnings: warnings_set.into_iter().collect(),
        rule_chain: vec![format!(
            "{}.{metric_name} = {}({}.{} via {})",
            node.type_name,
            arule.op,
            arule.source_type_name,
            arule.source_metric,
            arule.via_link_type
        )],
        previous_value: None,
        current_value: value,
        delta: None,
        input_snapshot: snapshot,
    })
}

async fn build_edge_to_vertex_explain_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    node: &BlueNode,
    meta: (&str, Option<f64>, Option<DateTime<Utc>>),
    arule: &AggRuleSpec,
    rule_json: serde_json::Value,
) -> Result<MetricExplainResponse, AppError> {
    let (metric_name, value, computed_at) = meta;
    let sql = match arule.direction {
        LinkDirection::Out => {
            "SELECT l.id AS link_id, l.metrics AS link_metrics, COALESCE(l.weight, 1.0) AS weight,
                    c.id AS peer_id, c.node_key, c.type_name, c.title
               FROM xb_links l
               JOIN xb_nodes c ON c.tenant_id = l.tenant_id AND c.id = l.dst_node_id
              WHERE l.tenant_id = $1 AND l.subgraph_slug = $2
                AND l.link_type = $3 AND l.src_node_id = $4
              ORDER BY c.node_key ASC LIMIT $5"
        }
        LinkDirection::In => {
            "SELECT l.id AS link_id, l.metrics AS link_metrics, COALESCE(l.weight, 1.0) AS weight,
                    c.id AS peer_id, c.node_key, c.type_name, c.title
               FROM xb_links l
               JOIN xb_nodes c ON c.tenant_id = l.tenant_id AND c.id = l.src_node_id
              WHERE l.tenant_id = $1 AND l.subgraph_slug = $2
                AND l.link_type = $3 AND l.dst_node_id = $4
              ORDER BY c.node_key ASC LIMIT $5"
        }
    };
    let rows = sqlx::query(sql)
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(&arule.via_link_type)
        .bind(node.id)
        .bind(MAX_EXPLAIN_INPUTS)
        .fetch_all(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("fetch E->V explain links: {err}")))?;

    let mut inputs = Vec::new();
    let mut snap_links = Vec::new();
    for r in rows {
        let link_id: Uuid = r.get("link_id");
        let lm: BTreeMap<String, f64> =
            serde_json::from_value(r.get("link_metrics")).unwrap_or_default();
        let w: f64 = r.get("weight");
        let val = lm.get(&arule.source_metric).copied();
        inputs.push(ExplainInputItem {
            node_id: r.get("peer_id"),
            node_key: r.get("node_key"),
            type_name: arule.via_link_type.clone(),
            title: r.get("title"),
            metric: arule.source_metric.clone(),
            value: val,
            weight: arule.weight_by_link.then_some(w),
        });
        snap_links.push(serde_json::json!({ "link_id": link_id, "value": val, "weight": w }));
    }

    Ok(MetricExplainResponse {
        node_id: node.id,
        metric: String::from(metric_name),
        value,
        producer: MetricProducer::Agg,
        rule: Some(rule_json),
        inputs,
        computed_at,
        warnings: Vec::new(),
        rule_chain: vec![format!(
            "EDGE_TO_VERTEX: {}.{metric_name} = {}({}.{})",
            node.type_name, arule.op, arule.via_link_type, arule.source_metric
        )],
        previous_value: None,
        current_value: value,
        delta: None,
        input_snapshot: serde_json::json!({ "incident_links": snap_links }),
    })
}

async fn build_non_rule_explain_tx(
    tx: &mut Transaction<'_, Postgres>,
    scope: (&str, &str),
    node: &BlueNode,
    metric_name: &str,
    value: Option<f64>,
    computed_at: Option<DateTime<Utc>>,
    latest_tag: Option<&str>,
) -> Result<MetricExplainResponse, AppError> {
    let (tenant_id, subgraph_slug) = scope;
    let mapping_row = if let Some(ds_id) = node.source_dataset_id {
        sqlx::query(
            "SELECT m.id, m.name, d.name AS dataset_name, m.spec
               FROM xb_mappings m
               JOIN ds_datasets d ON d.id = m.dataset_id AND d.tenant_id = m.tenant_id
              WHERE m.tenant_id = $1
                AND m.subgraph_slug = $2
                AND m.dataset_id = $3
                AND m.node_type = $4
              ORDER BY m.enabled DESC, m.name ASC
              LIMIT 1",
        )
        .bind(tenant_id)
        .bind(subgraph_slug)
        .bind(ds_id)
        .bind(&node.type_name)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("lookup mapping for explain: {err}")))?
    } else {
        None
    };

    let producer = match latest_tag {
        Some("SYNC") => MetricProducer::Sync,
        Some("ACTION") => MetricProducer::Action,
        Some("ALGORITHM") => MetricProducer::Algorithm,
        Some("AGGREGATION") => MetricProducer::Agg,
        Some("DERIVED") => MetricProducer::Derived,
        _ => {
            if mapping_row.is_some() {
                MetricProducer::Sync
            } else {
                MetricProducer::Manual
            }
        }
    };

    let rule = mapping_row.map(|mr| {
        let m_id: Uuid = mr.get("id");
        let m_name: String = mr.get("name");
        let ds_name: String = mr.get("dataset_name");
        let spec_v: serde_json::Value = mr.get("spec");
        let src_col = spec_v
            .get("metrics")
            .and_then(|m| m.get(metric_name))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        serde_json::json!({
            "mapping_id": m_id,
            "mapping_name": m_name,
            "dataset": ds_name,
            "source_column": src_col,
        })
    });

    Ok(MetricExplainResponse {
        node_id: node.id,
        metric: String::from(metric_name),
        value,
        producer,
        rule,
        inputs: Vec::new(),
        computed_at,
        warnings: Vec::new(),
        rule_chain: vec![format!("{}.{metric_name} <- {producer:?}", node.type_name)],
        previous_value: None,
        current_value: value,
        delta: None,
        input_snapshot: serde_json::json!({}),
    })
}

async fn load_subgraph_schema_doc(
    store: &PgStore,
    tenant_id: &str,
    subgraph_slug: &str,
) -> Result<SchemaDoc, AppError> {
    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;
    let doc = crate::studio_repo::load_schema_doc_tx(&mut tx, tenant_id, subgraph_slug).await?;
    tx.commit().await.map_err(|err| {
        AppError::Database(format!(
            "commit load_subgraph_schema_doc({subgraph_slug}): {err}"
        ))
    })?;
    Ok(doc)
}

fn has_four_path_edge_rules(doc: &SchemaDoc) -> bool {
    doc.edge_types
        .iter()
        .any(|e| !e.derived_rules.is_empty() || !e.agg_rules.is_empty())
        || doc.node_types.iter().any(|nt| {
            nt.agg_rules.iter().any(|r| {
                !r.via_link_type.trim().is_empty()
                    && (r.source_type_name == r.via_link_type
                        || r.source_type_name.trim().is_empty())
            })
        })
}

async fn run_four_path_aggregate_locked(
    store: &PgStore,
    tenant_id: &str,
    subgraph_slug: &str,
    doc: &SchemaDoc,
) -> Result<serde_json::Value, AppError> {
    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;
    let stats = propagate_subgraph_4path_tx(&mut tx, tenant_id, subgraph_slug, doc).await?;
    tx.commit()
        .await
        .map_err(|err| AppError::Database(format!("commit run_four_path_aggregate: {err}")))?;

    if !stats.changed_nodes.is_empty() {
        let legacy_stats = RollupExecStats {
            changed_nodes: stats.changed_nodes.clone(),
            changed_metrics: stats.changed_node_metrics.clone(),
            points_written: stats.points_written,
        };
        emit_aggregate_outbox_and_rollup(store, tenant_id, &legacy_stats).await?;
    }

    Ok(serde_json::json!({
        "nodes_changed": stats.changed_nodes.len(),
        "links_changed": stats.changed_links.len(),
        "points_written": stats.points_written,
    }))
}

fn try_translate_pg_child_filter(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Literal(ExprValue::Bool(b)) => Some(if *b {
            String::from("TRUE")
        } else {
            String::from("FALSE")
        }),
        Expr::Literal(ExprValue::Number(v)) if v.is_finite() => Some(format!("{v}")),
        Expr::Literal(ExprValue::Text(s)) => Some(format!("'{}'", s.replace('\'', "''"))),
        Expr::MetricRef(m) if is_safe_json_key(m) => {
            Some(format!("((c.metrics ->> '{m}')::double precision)"))
        }
        Expr::PropRef(p) if is_safe_json_key(p) => Some(format!("(c.properties ->> '{p}')")),
        Expr::Unary {
            op: UnaryOp::Not,
            expr: inner,
        } => Some(format!("(NOT ({}))", try_translate_pg_child_filter(inner)?)),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } => Some(format!("(-({}))", try_translate_pg_child_filter(inner)?)),
        Expr::Binary { op, left, right } => translate_pg_binary(*op, left, right),
        Expr::Call { name, args } if name == "is_null" && args.len() == 1 => {
            let arg = args.first()?;
            match arg {
                Expr::MetricRef(m) if is_safe_json_key(m) => {
                    Some(format!("((c.metrics ->> '{m}') IS NULL)"))
                }
                Expr::PropRef(p) if is_safe_json_key(p) => {
                    Some(format!("((c.properties ->> '{p}') IS NULL)"))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn translate_pg_binary(op: BinaryOp, left: &Expr, right: &Expr) -> Option<String> {
    // Only push down PropRef comparisons when compared against Text literals (avoiding text vs numeric mismatch in SQL;
    // numeric/boolean PropRef filters fall back cleanly to the exact Rust evaluator!).
    if matches!(left, Expr::PropRef(_)) && !matches!(right, Expr::Literal(ExprValue::Text(_))) {
        return None;
    }
    if matches!(right, Expr::PropRef(_)) && !matches!(left, Expr::Literal(ExprValue::Text(_))) {
        return None;
    }

    let l = try_translate_pg_child_filter(left)?;
    let r = try_translate_pg_child_filter(right)?;
    let sql_op = match op {
        BinaryOp::Or => "OR",
        BinaryOp::And => "AND",
        BinaryOp::Eq => "=",
        BinaryOp::Ne => "<>",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div | BinaryOp::Mod | BinaryOp::Pow => return None,
    };
    Some(format!("({l} {sql_op} {r})"))
}

fn is_safe_json_key(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_valid_series_metric_name(metric: &str) -> bool {
    let bytes = metric.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    bytes.len() <= 63
        && first.is_ascii_lowercase()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn extract_metric_ts(
    props: &serde_json::Map<String, serde_json::Value>,
    metric: &str,
) -> Option<DateTime<Utc>> {
    props
        .get("__metric_ts")
        .and_then(serde_json::Value::as_object)
        .and_then(|m| m.get(metric))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

fn extract_metric_prev(
    props: &serde_json::Map<String, serde_json::Value>,
    metric: &str,
) -> Option<f64> {
    props
        .get("__metric_prev")
        .and_then(serde_json::Value::as_object)
        .and_then(|m| m.get(metric))
        .and_then(serde_json::Value::as_f64)
        .filter(|v| v.is_finite())
}

pub(crate) fn record_metric_snapshot_delta(
    props: &mut serde_json::Map<String, serde_json::Value>,
    metric: &str,
    old_val: Option<f64>,
    ts_rfc: &str,
) {
    let mut ts_obj = match props.remove("__metric_ts") {
        Some(serde_json::Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    ts_obj.insert(
        String::from(metric),
        serde_json::Value::String(String::from(ts_rfc)),
    );
    props.insert(
        String::from("__metric_ts"),
        serde_json::Value::Object(ts_obj),
    );

    if let Some(prev) = old_val.filter(|v| v.is_finite()) {
        let mut prev_obj = match props.remove("__metric_prev") {
            Some(serde_json::Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };
        if let Some(num) = serde_json::Number::from_f64(prev) {
            prev_obj.insert(String::from(metric), serde_json::Value::Number(num));
        }
        props.insert(
            String::from("__metric_prev"),
            serde_json::Value::Object(prev_obj),
        );
    }
}

pub(crate) fn add_runtime_scope(
    env: &mut EvalEnv,
    prefix: &str,
    metrics: &BTreeMap<String, f64>,
    props: &serde_json::Map<String, serde_json::Value>,
    include_bare: bool,
) {
    for (k, &v) in metrics {
        if !v.is_finite() {
            continue;
        }
        let nv = normalize_zero(v);
        if include_bare {
            env.metrics.insert(k.clone(), nv);
        }
        env.properties
            .insert(format!("{prefix}.{k}"), ExprValue::Number(nv));
        env.properties
            .insert(format!("{prefix}.metric.{k}"), ExprValue::Number(nv));
    }
    for (k, v) in props {
        if k.starts_with("__") {
            continue;
        }
        let ev = match v {
            serde_json::Value::Number(n) => n
                .as_f64()
                .filter(|f| f.is_finite())
                .map_or(ExprValue::Null, |f| ExprValue::Number(normalize_zero(f))),
            serde_json::Value::String(s) => ExprValue::Text(s.clone()),
            serde_json::Value::Bool(b) => ExprValue::Bool(*b),
            serde_json::Value::Null
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_) => ExprValue::Null,
        };
        if include_bare {
            env.properties.insert(k.clone(), ev.clone());
        }
        env.properties.insert(format!("{prefix}.{k}"), ev.clone());
        env.properties.insert(format!("{prefix}.prop.{k}"), ev);
    }
}

#[derive(Debug, Default)]
pub(crate) struct FourPathExecStats {
    pub recomputed_metrics: usize,
    pub triggered_rules: usize,
    pub changed_nodes: BTreeSet<Uuid>,
    pub changed_links: BTreeSet<Uuid>,
    pub changed_node_metrics: BTreeSet<String>,
    pub points_written: usize,
}

struct MemNode {
    id: Uuid,
    type_name: String,
    node_key: String,
    properties: serde_json::Map<String, serde_json::Value>,
    metrics: BTreeMap<String, f64>,
    updated_at: DateTime<Utc>,
    dirty_metrics: BTreeMap<String, (f64, &'static str)>,
}

struct MemLink {
    id: Uuid,
    link_type: String,
    src_node_id: Uuid,
    dst_node_id: Uuid,
    weight: f64,
    properties: serde_json::Map<String, serde_json::Value>,
    metrics: BTreeMap<String, f64>,
    updated_at: DateTime<Utc>,
    dirty_metrics: BTreeMap<String, (f64, &'static str)>,
}

/// Evaluates all 4 propagation paths (`V->V`, `V->E`, `E->V`, `E->E`) synchronously inside `tx`.
pub(crate) async fn propagate_subgraph_4path_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
    doc: &SchemaDoc,
) -> Result<FourPathExecStats, AppError> {
    let plan = FourPathDependencyPlan::from_schema(doc);
    if plan.steps.is_empty() {
        return Ok(FourPathExecStats::default());
    }

    let mut nodes = load_subgraph_mem_nodes_tx(tx, tenant_id, subgraph_slug).await?;
    let mut links = load_subgraph_mem_links_tx(tx, tenant_id, subgraph_slug).await?;
    let mut stats = FourPathExecStats::default();
    let now = Utc::now();
    let now_rfc = now.to_rfc3339();

    for step in &plan.steps {
        stats.triggered_rules = stats.triggered_rules.saturating_add(1);
        apply_four_path_step(step, &mut nodes, &mut links, &now_rfc, &mut stats);
    }

    persist_dirty_mem_nodes_tx(tx, tenant_id, now, &nodes, &mut stats).await?;
    persist_dirty_mem_links_tx(tx, tenant_id, now, &links, &mut stats).await?;
    Ok(stats)
}

async fn load_subgraph_mem_nodes_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
) -> Result<BTreeMap<Uuid, MemNode>, AppError> {
    let rows = sqlx::query(
        "SELECT id, type_name, node_key, properties, metrics, updated_at
           FROM xb_nodes
          WHERE tenant_id = $1 AND subgraph_slug = $2
          ORDER BY id
          FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load subgraph nodes for 4-path: {err}")))?;

    let mut map = BTreeMap::new();
    for r in rows {
        let id: Uuid = r.get("id");
        let props = match r.get::<serde_json::Value, _>("properties") {
            serde_json::Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let metrics: BTreeMap<String, f64> =
            serde_json::from_value(r.get("metrics")).unwrap_or_default();
        map.insert(
            id,
            MemNode {
                id,
                type_name: r.get("type_name"),
                node_key: r.get("node_key"),
                properties: props,
                metrics,
                updated_at: r.get("updated_at"),
                dirty_metrics: BTreeMap::new(),
            },
        );
    }
    Ok(map)
}

async fn load_subgraph_mem_links_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    subgraph_slug: &str,
) -> Result<BTreeMap<Uuid, MemLink>, AppError> {
    let rows = sqlx::query(
        "SELECT id, link_type, src_node_id, dst_node_id, COALESCE(weight, 1.0) AS weight,
                properties, metrics, updated_at
           FROM xb_links
          WHERE tenant_id = $1 AND subgraph_slug = $2
          ORDER BY id
          FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(subgraph_slug)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load subgraph links for 4-path: {err}")))?;

    let mut map = BTreeMap::new();
    for r in rows {
        let id: Uuid = r.get("id");
        let props = match r.get::<serde_json::Value, _>("properties") {
            serde_json::Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let metrics: BTreeMap<String, f64> =
            serde_json::from_value(r.get("metrics")).unwrap_or_default();
        map.insert(
            id,
            MemLink {
                id,
                link_type: r.get("link_type"),
                src_node_id: r.get("src_node_id"),
                dst_node_id: r.get("dst_node_id"),
                weight: r.get("weight"),
                properties: props,
                metrics,
                updated_at: r.get("updated_at"),
                dirty_metrics: BTreeMap::new(),
            },
        );
    }
    Ok(map)
}

fn apply_four_path_step(
    step: &FourPathRuleStep,
    nodes: &mut BTreeMap<Uuid, MemNode>,
    links: &mut BTreeMap<Uuid, MemLink>,
    now_rfc: &str,
    stats: &mut FourPathExecStats,
) {
    match step {
        FourPathRuleStep::NodeDerived {
            type_name,
            target_metric,
            expression,
            ..
        } => {
            let Ok(ast) = parse_expr(expression) else {
                return;
            };
            let target_ids: Vec<Uuid> = nodes
                .values()
                .filter(|n| n.type_name == *type_name)
                .map(|n| n.id)
                .collect();
            for nid in target_ids {
                if let Some(n) = nodes.get_mut(&nid) {
                    let mut env = EvalEnv::default();
                    add_runtime_scope(&mut env, "self", &n.metrics, &n.properties, true);
                    if let ExprValue::Number(v) = eval_expr(&ast, &env).value
                        && v.is_finite()
                    {
                        update_mem_node_metric(n, target_metric, v, "DERIVED", now_rfc, stats);
                    }
                }
            }
        }
        FourPathRuleStep::NodeAgg {
            parent_type,
            rule,
            path_kind,
        } => apply_node_agg_step(parent_type, rule, *path_kind, nodes, links, now_rfc, stats),
        FourPathRuleStep::EdgeDerived {
            link_type, rule, ..
        } => apply_edge_derived_step(link_type, rule, nodes, links, now_rfc, stats),
        FourPathRuleStep::EdgeAgg {
            link_type, rule, ..
        } => apply_edge_agg_step(link_type, rule, links, now_rfc, stats),
    }
}

fn apply_node_agg_step(
    parent_type: &str,
    rule: &AggRuleSpec,
    path_kind: PropagationPathKind,
    nodes: &mut BTreeMap<Uuid, MemNode>,
    links: &BTreeMap<Uuid, MemLink>,
    now_rfc: &str,
    stats: &mut FourPathExecStats,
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

    let mut computed: Vec<(Uuid, Option<f64>)> = Vec::with_capacity(parent_ids.len());
    for &pid in &parent_ids {
        let val = if path_kind == PropagationPathKind::EdgeToVertex {
            eval_e2v_for_node(pid, rule, filter_ast.as_ref(), links)
        } else {
            eval_v2v_for_node(pid, rule, filter_ast.as_ref(), nodes, links)
        };
        computed.push((pid, val));
    }

    for (pid, new_opt) in computed {
        if let (Some(n), Some(v)) = (nodes.get_mut(&pid), new_opt) {
            update_mem_node_metric(n, &rule.target_metric, v, "AGGREGATION", now_rfc, stats);
        }
    }
}

fn eval_v2v_for_node(
    pid: Uuid,
    rule: &AggRuleSpec,
    filter_ast: Option<&Expr>,
    nodes: &BTreeMap<Uuid, MemNode>,
    links: &BTreeMap<Uuid, MemLink>,
) -> Option<f64> {
    let mut owned_samples: Vec<ChildMetricSample> = Vec::new();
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
            add_runtime_scope(&mut env, "self", &c.metrics, &c.properties, true);
            if !matches!(eval_expr(ast, &env).value, ExprValue::Bool(true)) {
                continue;
            }
        }
        owned_samples.push(ChildMetricSample {
            node_id: c.id,
            node_key: c.node_key.clone(),
            type_name: c.type_name.clone(),
            title: String::new(),
            properties: c.properties.clone(),
            metrics: c.metrics.clone(),
            link_weight: l.weight,
            updated_at: c.updated_at,
        });
    }
    let refs: Vec<&ChildMetricSample> = owned_samples.iter().collect();
    eval_agg_samples(&refs, rule)
}

fn eval_e2v_for_node(
    pid: Uuid,
    rule: &AggRuleSpec,
    filter_ast: Option<&Expr>,
    links: &BTreeMap<Uuid, MemLink>,
) -> Option<f64> {
    let mut owned_samples: Vec<ChildMetricSample> = Vec::new();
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
            let env = build_link_eval_env(l, None, None, PropagationPathKind::EdgeToEdge);
            if !matches!(eval_expr(ast, &env).value, ExprValue::Bool(true)) {
                continue;
            }
        }
        owned_samples.push(ChildMetricSample {
            node_id: l.id,
            node_key: l.id.to_string(),
            type_name: l.link_type.clone(),
            title: String::new(),
            properties: l.properties.clone(),
            metrics: l.metrics.clone(),
            link_weight: l.weight,
            updated_at: l.updated_at,
        });
    }
    let refs: Vec<&ChildMetricSample> = owned_samples.iter().collect();
    eval_agg_samples(&refs, rule)
}

fn build_link_eval_env(
    link: &MemLink,
    src: Option<&MemNode>,
    dst: Option<&MemNode>,
    path_kind: PropagationPathKind,
) -> EvalEnv {
    let mut env = EvalEnv::default();
    env.metrics.insert(String::from("weight"), link.weight);
    env.properties
        .insert(String::from("self.weight"), ExprValue::Number(link.weight));
    add_runtime_scope(&mut env, "self", &link.metrics, &link.properties, true);
    if path_kind == PropagationPathKind::VertexToEdge {
        if let Some(s) = src {
            add_runtime_scope(&mut env, "src", &s.metrics, &s.properties, false);
        }
        if let Some(d) = dst {
            add_runtime_scope(&mut env, "dst", &d.metrics, &d.properties, false);
        }
    }
    env
}

fn apply_edge_derived_step(
    link_type: &str,
    rule: &EdgeDerivedRuleSpec,
    nodes: &BTreeMap<Uuid, MemNode>,
    links: &mut BTreeMap<Uuid, MemLink>,
    now_rfc: &str,
    stats: &mut FourPathExecStats,
) {
    let Ok(ast) = parse_expr(&rule.expression) else {
        return;
    };
    let target_ids: Vec<Uuid> = links
        .values()
        .filter(|l| l.link_type == link_type)
        .map(|l| l.id)
        .collect();

    let mut computed = Vec::with_capacity(target_ids.len());
    for lid in target_ids {
        if let Some(l) = links.get(&lid) {
            let src = nodes.get(&l.src_node_id);
            let dst = nodes.get(&l.dst_node_id);
            let env = build_link_eval_env(l, src, dst, rule.path_kind);
            if let ExprValue::Number(v) = eval_expr(&ast, &env).value
                && v.is_finite()
            {
                computed.push((lid, v));
            }
        }
    }

    for (lid, val) in computed {
        if let Some(l) = links.get_mut(&lid) {
            update_mem_link_metric(l, &rule.target_metric, val, "DERIVED", now_rfc, stats);
        }
    }
}

fn apply_edge_agg_step(
    link_type: &str,
    rule: &EdgeAggRuleSpec,
    links: &mut BTreeMap<Uuid, MemLink>,
    now_rfc: &str,
    stats: &mut FourPathExecStats,
) {
    let filter_ast = rule
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|f| parse_expr(f).ok());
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

    let target_ids: Vec<Uuid> = links
        .values()
        .filter(|l| l.link_type == link_type)
        .map(|l| l.id)
        .collect();
    let mut computed = Vec::with_capacity(target_ids.len());
    for lid in target_ids {
        let Some(target_l) = links.get(&lid) else {
            continue;
        };
        let mut owned_samples = Vec::new();
        for cand in links.values() {
            if cand.id == lid || cand.link_type != rule.via_link_type {
                continue;
            }
            let pivot_ok = match rule.direction {
                LinkDirection::In => cand.dst_node_id == target_l.src_node_id,
                LinkDirection::Out => cand.src_node_id == target_l.dst_node_id,
            };
            if !pivot_ok {
                continue;
            }
            if let Some(ast) = &filter_ast {
                let env = build_link_eval_env(cand, None, None, PropagationPathKind::EdgeToEdge);
                if !matches!(eval_expr(ast, &env).value, ExprValue::Bool(true)) {
                    continue;
                }
            }
            owned_samples.push(ChildMetricSample {
                node_id: cand.id,
                node_key: cand.id.to_string(),
                type_name: cand.link_type.clone(),
                title: String::new(),
                properties: cand.properties.clone(),
                metrics: cand.metrics.clone(),
                link_weight: cand.weight,
                updated_at: cand.updated_at,
            });
        }
        let refs: Vec<&ChildMetricSample> = owned_samples.iter().collect();
        if let Some(v) = eval_agg_samples(&refs, &as_node_agg) {
            computed.push((lid, v));
        }
    }

    for (lid, val) in computed {
        if let Some(l) = links.get_mut(&lid) {
            update_mem_link_metric(l, &rule.target_metric, val, "AGGREGATION", now_rfc, stats);
        }
    }
}

fn update_mem_node_metric(
    node: &mut MemNode,
    metric: &str,
    raw_val: f64,
    tag: &'static str,
    now_rfc: &str,
    stats: &mut FourPathExecStats,
) {
    let val = normalize_zero(raw_val);
    let old = node.metrics.get(metric).copied();
    if values_effectively_equal(old, Some(val)) {
        return;
    }
    record_metric_snapshot_delta(&mut node.properties, metric, old, now_rfc);
    node.metrics.insert(String::from(metric), val);
    node.dirty_metrics.insert(String::from(metric), (val, tag));
    stats.recomputed_metrics = stats.recomputed_metrics.saturating_add(1);
    stats.changed_nodes.insert(node.id);
    stats.changed_node_metrics.insert(String::from(metric));
}

fn update_mem_link_metric(
    link: &mut MemLink,
    metric: &str,
    raw_val: f64,
    tag: &'static str,
    now_rfc: &str,
    stats: &mut FourPathExecStats,
) {
    let val = normalize_zero(raw_val);
    let old = link.metrics.get(metric).copied();
    if values_effectively_equal(old, Some(val)) {
        return;
    }
    record_metric_snapshot_delta(&mut link.properties, metric, old, now_rfc);
    link.metrics.insert(String::from(metric), val);
    link.dirty_metrics.insert(String::from(metric), (val, tag));
    stats.recomputed_metrics = stats.recomputed_metrics.saturating_add(1);
    stats.changed_links.insert(link.id);
}

async fn persist_dirty_mem_nodes_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    now: DateTime<Utc>,
    nodes: &BTreeMap<Uuid, MemNode>,
    stats: &mut FourPathExecStats,
) -> Result<(), AppError> {
    let dirty: Vec<&MemNode> = nodes
        .values()
        .filter(|n| !n.dirty_metrics.is_empty())
        .collect();
    if dirty.is_empty() {
        return Ok(());
    }

    let mut ids = Vec::with_capacity(dirty.len());
    let mut props = Vec::with_capacity(dirty.len());
    let mut metrics = Vec::with_capacity(dirty.len());
    let mut s_ids = Vec::new();
    let mut s_metrics = Vec::new();
    let mut s_vals = Vec::new();
    let mut s_tags = Vec::new();

    for n in dirty {
        ids.push(n.id);
        props.push(serde_json::Value::Object(n.properties.clone()));
        metrics.push(
            serde_json::to_value(&n.metrics)
                .map_err(|e| AppError::Database(format!("serialize 4-path node metrics: {e}")))?,
        );
        for (m, &(v, tag)) in &n.dirty_metrics {
            if is_valid_series_metric_name(m) {
                s_ids.push(n.id);
                s_metrics.push(m.clone());
                s_vals.push(v);
                s_tags.push(String::from(tag));
            }
        }
    }

    sqlx::query(
        "UPDATE xb_nodes AS n
            SET properties = u.properties,
                metrics = u.metrics,
                row_version = n.row_version + 1,
                updated_at = NOW()
           FROM UNNEST($2::uuid[], $3::jsonb[], $4::jsonb[]) AS u(id, properties, metrics)
          WHERE n.tenant_id = $1 AND n.id = u.id",
    )
    .bind(tenant_id)
    .bind(&ids)
    .bind(&props)
    .bind(&metrics)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("update 4-path xb_nodes failed: {err}")))?;

    if !s_ids.is_empty() {
        let batch_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO xb_metric_series (tenant_id, node_id, metric, ts, value, source_tag, batch_id)
             SELECT $1, u.node_id, u.metric, $2, u.val, u.tag, $3
               FROM UNNEST($4::uuid[], $5::text[], $6::float8[], $7::text[])
                    AS u(node_id, metric, val, tag)
             ON CONFLICT (tenant_id, node_id, metric, ts, source_tag) DO UPDATE SET
                 value = EXCLUDED.value, batch_id = EXCLUDED.batch_id",
        )
        .bind(tenant_id)
        .bind(now)
        .bind(batch_id)
        .bind(&s_ids)
        .bind(&s_metrics)
        .bind(&s_vals)
        .bind(&s_tags)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("insert 4-path xb_metric_series: {err}")))?;
        stats.points_written = stats.points_written.saturating_add(s_ids.len());
    }
    Ok(())
}

async fn persist_dirty_mem_links_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    now: DateTime<Utc>,
    links: &BTreeMap<Uuid, MemLink>,
    stats: &mut FourPathExecStats,
) -> Result<(), AppError> {
    let dirty: Vec<&MemLink> = links
        .values()
        .filter(|l| !l.dirty_metrics.is_empty())
        .collect();
    if dirty.is_empty() {
        return Ok(());
    }

    let mut ids = Vec::with_capacity(dirty.len());
    let mut props = Vec::with_capacity(dirty.len());
    let mut metrics = Vec::with_capacity(dirty.len());
    let mut s_ids = Vec::new();
    let mut s_metrics = Vec::new();
    let mut s_vals = Vec::new();
    let mut s_tags = Vec::new();

    for l in dirty {
        ids.push(l.id);
        props.push(serde_json::Value::Object(l.properties.clone()));
        metrics.push(
            serde_json::to_value(&l.metrics)
                .map_err(|e| AppError::Database(format!("serialize 4-path link metrics: {e}")))?,
        );
        for (m, &(v, tag)) in &l.dirty_metrics {
            if is_valid_series_metric_name(m) {
                s_ids.push(l.id);
                s_metrics.push(m.clone());
                s_vals.push(v);
                s_tags.push(String::from(tag));
            }
        }
    }

    sqlx::query(
        "UPDATE xb_links AS l
            SET properties = u.properties,
                metrics = u.metrics,
                row_version = l.row_version + 1,
                updated_at = NOW()
           FROM UNNEST($2::uuid[], $3::jsonb[], $4::jsonb[]) AS u(id, properties, metrics)
          WHERE l.tenant_id = $1 AND l.id = u.id",
    )
    .bind(tenant_id)
    .bind(&ids)
    .bind(&props)
    .bind(&metrics)
    .execute(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("update 4-path xb_links failed: {err}")))?;

    if !s_ids.is_empty() {
        sqlx::query(
            "INSERT INTO xb_link_metric_series (tenant_id, link_id, metric_key, ts, val_num, source_tag)
             SELECT $1, u.link_id, u.metric_key, $2, u.val_num, u.tag
               FROM UNNEST($3::uuid[], $4::text[], $5::float8[], $6::text[])
                    AS u(link_id, metric_key, val_num, tag)
             ON CONFLICT (tenant_id, link_id, metric_key, ts) DO UPDATE SET
                 val_num = EXCLUDED.val_num, source_tag = EXCLUDED.source_tag",
        )
        .bind(tenant_id)
        .bind(now)
        .bind(&s_ids)
        .bind(&s_metrics)
        .bind(&s_vals)
        .bind(&s_tags)
        .execute(&mut **tx)
        .await
        .map_err(|err| AppError::Database(format!("insert 4-path xb_link_metric_series: {err}")))?;
        stats.points_written = stats.points_written.saturating_add(s_ids.len());
    }
    Ok(())
}

/// Link subgraph and endpoint metadata `(subgraph_slug, src_id, src_type, dst_id, dst_type)`
/// used by HTTP routes for ABAC and row-policy checks before returning link provenance.
pub type LinkAuthzMeta = (String, Uuid, Option<String>, Uuid, Option<String>);

impl PgStore {
    /// Loads `(subgraph_slug, src_node_id, src_type_name, dst_node_id, dst_type_name)` for `link_id`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if querying `xb_links` / `xb_nodes` fails.
    pub async fn get_link_authz_meta(
        &self,
        tenant_id: &str,
        link_id: Uuid,
    ) -> Result<Option<LinkAuthzMeta>, AppError> {
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let row_opt = sqlx::query(
            "SELECT l.subgraph_slug, l.src_node_id, s.type_name AS src_type,
                    l.dst_node_id, d.type_name AS dst_type
               FROM xb_links l
               LEFT JOIN xb_nodes s ON s.tenant_id = l.tenant_id AND s.id = l.src_node_id
               LEFT JOIN xb_nodes d ON d.tenant_id = l.tenant_id AND d.id = l.dst_node_id
              WHERE l.tenant_id = $1 AND l.id = $2",
        )
        .bind(tenant_id)
        .bind(link_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("load xb_links authz meta: {err}")))?;
        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit get_link_authz_meta tx: {err}")))?;
        Ok(row_opt.map(|r| {
            (
                r.get("subgraph_slug"),
                r.get("src_node_id"),
                r.get("src_type"),
                r.get("dst_node_id"),
                r.get("dst_type"),
            )
        }))
    }

    /// Explains how edge `metric` on `link_id` was produced with 3-track provenance (`WHY`, `DELTA`, `INPUTS`, `04-STEP26` §26.3).
    ///
    /// # Errors
    /// Returns [`AppError::NotFound`] (`LINK_NOT_FOUND`) when `link_id` does not exist in `tenant_id`,
    /// [`AppError::BadRequest`] when `metric` is empty, or [`AppError::Database`] on SQL failure.
    pub async fn explain_link_metric(
        &self,
        tenant_id: &str,
        link_id: Uuid,
        metric: &str,
    ) -> Result<LinkMetricExplainResponse, AppError> {
        let metric_name = metric.trim();
        if metric_name.is_empty() {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "metric name must not be empty",
            ));
        }

        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        let lrow = sqlx::query(
            "SELECT id, subgraph_slug, link_type, src_node_id, dst_node_id,
                    COALESCE(weight, 1.0) AS weight, properties, metrics, updated_at
               FROM xb_links
              WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(link_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("load xb_links for explain: {err}")))?
        .ok_or(AppError::NotFound("LINK_NOT_FOUND"))?;

        let resp = build_link_explain_tx(&mut tx, tenant_id, &lrow, metric_name).await?;
        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit explain_link_metric tx: {err}")))?;
        Ok(resp)
    }
}

async fn build_link_explain_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    lrow: &sqlx::postgres::PgRow,
    metric_name: &str,
) -> Result<LinkMetricExplainResponse, AppError> {
    let link_id: Uuid = lrow.get("id");
    let subgraph_slug: String = lrow.get("subgraph_slug");
    let link_type: String = lrow.get("link_type");
    let src_id: Uuid = lrow.get("src_node_id");
    let dst_id: Uuid = lrow.get("dst_node_id");
    let weight: f64 = lrow.get("weight");
    let props = match lrow.get::<serde_json::Value, _>("properties") {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    let metrics: BTreeMap<String, f64> =
        serde_json::from_value(lrow.get("metrics")).unwrap_or_default();
    let value = metrics.get(metric_name).copied();

    let (src_snap, src_mem) = fetch_endpoint_mem_tx(tx, tenant_id, src_id).await?;
    let (dst_snap, dst_mem) = fetch_endpoint_mem_tx(tx, tenant_id, dst_id).await?;
    let doc = crate::studio_repo::load_schema_doc_tx(tx, tenant_id, &subgraph_slug).await?;
    let plan = FourPathDependencyPlan::from_schema(&doc);
    let mut chain = plan.build_rule_chain(&PropagationVertex::edge(&link_type, metric_name));

    let series = sqlx::query(
        "SELECT ts, val_num, source_tag FROM xb_link_metric_series
          WHERE tenant_id = $1 AND link_id = $2 AND metric_key = $3
          ORDER BY ts DESC LIMIT 2",
    )
    .bind(tenant_id)
    .bind(link_id)
    .bind(metric_name)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("load xb_link_metric_series explain: {err}")))?;

    let computed_at =
        extract_metric_ts(&props, metric_name).or_else(|| series.first().map(|r| r.get("ts")));
    let prev_val = extract_metric_prev(&props, metric_name)
        .or_else(|| series.get(1).and_then(|r| r.get("val_num")));
    let latest_tag: Option<String> = series.first().map(|r| r.get("source_tag"));

    let et_opt = match (src_mem.as_ref(), dst_mem.as_ref()) {
        (Some(sm), Some(dm)) => doc
            .edge_types
            .iter()
            .find(|e| {
                e.name == link_type
                    && e.src_type_name == sm.type_name
                    && e.dst_type_name == dm.type_name
            })
            .or_else(|| doc.edge_types.iter().find(|e| e.name == link_type)),
        _ => doc.edge_types.iter().find(|e| e.name == link_type),
    };
    let mem_link = MemLink {
        id: link_id,
        link_type: link_type.clone(),
        src_node_id: src_id,
        dst_node_id: dst_id,
        weight,
        properties: props,
        metrics: metrics.clone(),
        updated_at: lrow.get("updated_at"),
        dirty_metrics: BTreeMap::new(),
    };

    let (producer, path_kind, rule_val, warnings) = resolve_link_rule_meta(
        et_opt,
        metric_name,
        latest_tag.as_deref(),
        &mem_link,
        src_mem.as_ref(),
        dst_mem.as_ref(),
    )?;
    if chain.is_empty() {
        chain.push(format!("{link_type}.{metric_name} <- {producer:?}"));
    }

    Ok(LinkMetricExplainResponse {
        link_id,
        link_type,
        metric: String::from(metric_name),
        value,
        producer,
        path_kind,
        rule: rule_val,
        rule_chain: chain,
        previous_value: prev_val,
        current_value: value,
        delta: prev_val.zip(value).map(|(p, c)| normalize_zero(c - p)),
        input_snapshot: serde_json::json!({
            "src": src_snap,
            "dst": dst_snap,
            "edge": { "weight": weight, "metrics": metrics },
        }),
        computed_at,
        warnings,
    })
}

async fn fetch_endpoint_mem_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    node_id: Uuid,
) -> Result<(serde_json::Value, Option<MemNode>), AppError> {
    let row_opt = sqlx::query(
        "SELECT id, type_name, node_key, properties, metrics, updated_at
           FROM xb_nodes WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(node_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| AppError::Database(format!("fetch endpoint node for link explain: {err}")))?;

    let Some(r) = row_opt else {
        return Ok((serde_json::Value::Null, None));
    };
    let props = match r.get::<serde_json::Value, _>("properties") {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    let metrics: BTreeMap<String, f64> =
        serde_json::from_value(r.get("metrics")).unwrap_or_default();
    let type_name: String = r.get("type_name");
    let node_key: String = r.get("node_key");
    let snap = serde_json::json!({
        "node_id": node_id,
        "type_name": type_name,
        "node_key": node_key,
        "metrics": metrics,
    });
    Ok((
        snap,
        Some(MemNode {
            id: node_id,
            type_name,
            node_key,
            properties: props,
            metrics,
            updated_at: r.get("updated_at"),
            dirty_metrics: BTreeMap::new(),
        }),
    ))
}

fn resolve_link_rule_meta(
    et_opt: Option<&axpoint_domain::studio::EdgeTypeSpec>,
    metric_name: &str,
    latest_tag: Option<&str>,
    mem_link: &MemLink,
    src: Option<&MemNode>,
    dst: Option<&MemNode>,
) -> Result<
    (
        MetricProducer,
        PropagationPathKind,
        Option<serde_json::Value>,
        Vec<EvalWarningCode>,
    ),
    AppError,
> {
    if let Some(drule) = et_opt.and_then(|et| {
        et.derived_rules
            .iter()
            .find(|r| r.enabled && r.target_metric == metric_name)
    }) {
        let mut warnings = Vec::new();
        if let Ok(ast) = parse_expr(&drule.expression) {
            let env = build_link_eval_env(mem_link, src, dst, drule.path_kind);
            warnings = eval_expr(&ast, &env).warnings;
        }
        let rv = serde_json::to_value(drule)
            .map_err(|e| AppError::Database(format!("serialize edge derived rule: {e}")))?;
        return Ok((MetricProducer::Derived, drule.path_kind, Some(rv), warnings));
    }
    if let Some(arule) =
        et_opt.and_then(|et| et.agg_rules.iter().find(|r| r.target_metric == metric_name))
    {
        let rv = serde_json::to_value(arule)
            .map_err(|e| AppError::Database(format!("serialize edge agg rule: {e}")))?;
        return Ok((
            MetricProducer::Agg,
            PropagationPathKind::EdgeToEdge,
            Some(rv),
            Vec::new(),
        ));
    }
    let prod = match latest_tag {
        Some("ACTION") => MetricProducer::Action,
        Some("SYNC") => MetricProducer::Sync,
        Some("DERIVED") => MetricProducer::Derived,
        Some("AGGREGATION") => MetricProducer::Agg,
        _ => MetricProducer::Manual,
    };
    Ok((prod, PropagationPathKind::VertexToEdge, None, Vec::new()))
}

const fn normalize_zero(v: f64) -> f64 {
    if matches!(v.classify(), FpCategory::Zero) {
        0.0
    } else {
        v
    }
}

fn values_effectively_equal(old_val: Option<f64>, new_val: Option<f64>) -> bool {
    match (old_val, new_val) {
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
        (Some(a), Some(b)) => {
            let diff = (a - b).abs();
            let scale = a.abs().max(b.abs()).max(1.0);
            diff / scale < RELATIVE_TOLERANCE
        }
    }
}

/// Signed Z-Set weight record (`old_val -> -1`, `new_val -> +1`) for incremental rollup maintenance.
#[derive(Debug, Clone, PartialEq)]
pub struct ZSetWeightRecord {
    /// Child node identifier.
    pub node_id: Uuid,
    /// Metric key associated with the record.
    pub metric: String,
    /// Numeric value present in this retracted/inserted tuple.
    pub value: f64,
    /// Multiplicity weight: `-1` for retraction, `+1` for insertion.
    pub weight: i8,
}

/// Single-node or CDC metric change submitted to Z-Set incremental `FourPath` maintenance.
#[derive(Debug, Clone)]
pub struct ZSetNodeDelta {
    /// Identifier of the mutated child node.
    pub node_id: Uuid,
    /// Schema type name of the mutated child node.
    pub type_name: String,
    /// Metric name that changed.
    pub metric: String,
    /// Value before mutation (`None` when newly added).
    pub old_value: Option<f64>,
    /// Value after mutation (`None` when removed or null).
    pub new_value: Option<f64>,
    /// Node properties before mutation (used for `AggRuleSpec.filter` transitions).
    pub old_properties: serde_json::Map<String, serde_json::Value>,
    /// Node properties after mutation (used for `AggRuleSpec.filter` transitions).
    pub new_properties: serde_json::Map<String, serde_json::Value>,
}

/// Summary returned by [`reconcile_zset_vs_full_in_memory`] and [`PgStore::apply_zset_cdc_rollup`].
#[derive(Debug, Clone, Default)]
pub struct ZSetRollupResult {
    /// Signed `(-1, +1)` Z-Set weight records constructed from the input deltas.
    pub weight_records: Vec<ZSetWeightRecord>,
    /// Parent/ancestor node IDs actually modified by incremental propagation.
    pub affected_parents: BTreeSet<Uuid>,
    /// Total parent metric updates persisted or applied.
    pub updated_metrics: usize,
}

/// In-memory node state for Z-Set incremental `FourPath` rollup reconciliation.
#[derive(Debug, Clone)]
pub struct ZSetNodeSnapshot {
    /// Node UUID.
    pub id: Uuid,
    /// Schema node type name.
    pub type_name: String,
    /// Node business key.
    pub node_key: String,
    /// Arbitrary JSON properties map.
    pub properties: serde_json::Map<String, serde_json::Value>,
    /// Current metric map (`metric -> value`).
    pub metrics: BTreeMap<String, f64>,
    /// Last update timestamp.
    pub updated_at: DateTime<Utc>,
}

/// In-memory link state for Z-Set incremental `FourPath` rollup reconciliation.
#[derive(Debug, Clone)]
pub struct ZSetLinkSnapshot {
    /// Link UUID.
    pub id: Uuid,
    /// Schema link type name.
    pub link_type: String,
    /// Source node UUID.
    pub src_node_id: Uuid,
    /// Destination node UUID.
    pub dst_node_id: Uuid,
    /// Link weight (default `1.0`).
    pub weight: f64,
}

/// Summary comparing Z-Set incremental `FourPath` execution with full recomputation.
#[derive(Debug, Clone)]
pub struct ZSetReconciliationReport {
    /// Summary of incremental Z-Set updates.
    pub incremental: ZSetRollupResult,
    /// Final metric maps per node from Z-Set maintenance.
    pub zset_metrics: BTreeMap<Uuid, BTreeMap<String, f64>>,
    /// Final metric maps per node from full topological recomputation.
    pub full_metrics: BTreeMap<Uuid, BTreeMap<String, f64>>,
}

/// Builds signed `(-1, +1)` Z-Set weight records from a [`ZSetNodeDelta`] (`04-STEP50` §50.0).
#[must_use]
pub fn build_zset_weight_records(delta: &ZSetNodeDelta) -> Vec<ZSetWeightRecord> {
    let mut records = Vec::with_capacity(2);
    if let Some(old_v) = delta.old_value.filter(|v| v.is_finite()) {
        records.push(ZSetWeightRecord {
            node_id: delta.node_id,
            metric: delta.metric.clone(),
            value: normalize_zero(old_v),
            weight: -1,
        });
    }
    if let Some(new_v) = delta.new_value.filter(|v| v.is_finite()) {
        records.push(ZSetWeightRecord {
            node_id: delta.node_id,
            metric: delta.metric.clone(),
            value: normalize_zero(new_v),
            weight: 1,
        });
    }
    records
}

/// Reconciles incremental Z-Set `SUM`/`COUNT` `FourPath` deltas against pure in-memory full recomputation (`04-STEP50` §50.0).
#[must_use]
pub fn reconcile_zset_vs_full_in_memory(
    doc: &SchemaDoc,
    initial_nodes: &[ZSetNodeSnapshot],
    links: &[ZSetLinkSnapshot],
    deltas: &[ZSetNodeDelta],
) -> ZSetReconciliationReport {
    let now_rfc = Utc::now().to_rfc3339();
    let mut link_map: BTreeMap<Uuid, MemLink> = links
        .iter()
        .map(|l| {
            (
                l.id,
                MemLink {
                    id: l.id,
                    link_type: l.link_type.clone(),
                    src_node_id: l.src_node_id,
                    dst_node_id: l.dst_node_id,
                    weight: l.weight,
                    properties: serde_json::Map::new(),
                    metrics: BTreeMap::new(),
                    updated_at: Utc::now(),
                    dirty_metrics: BTreeMap::new(),
                },
            )
        })
        .collect();

    let mut base_nodes = BTreeMap::new();
    for n in initial_nodes {
        base_nodes.insert(
            n.id,
            MemNode {
                id: n.id,
                type_name: n.type_name.clone(),
                node_key: n.node_key.clone(),
                properties: n.properties.clone(),
                metrics: n.metrics.clone(),
                updated_at: n.updated_at,
                dirty_metrics: BTreeMap::new(),
            },
        );
    }

    let plan = FourPathDependencyPlan::from_schema(doc);
    let mut init_stats = FourPathExecStats::default();
    for step in &plan.steps {
        apply_four_path_step(
            step,
            &mut base_nodes,
            &mut link_map,
            &now_rfc,
            &mut init_stats,
        );
    }

    let mut zset_nodes = clone_mem_nodes(&base_nodes);
    let mut full_nodes = clone_mem_nodes(&base_nodes);
    for d in deltas {
        for map in [&mut zset_nodes, &mut full_nodes] {
            if let Some(node) = map.get_mut(&d.node_id) {
                match d.new_value.filter(|v| v.is_finite()) {
                    Some(nv) => {
                        node.metrics.insert(d.metric.clone(), normalize_zero(nv));
                    }
                    None => {
                        node.metrics.remove(&d.metric);
                    }
                }
                node.properties.clone_from(&d.new_properties);
            }
        }
    }

    let incremental =
        apply_zset_four_path_deltas(doc, &mut zset_nodes, &link_map, deltas, &now_rfc);
    let mut full_stats = FourPathExecStats::default();
    for step in &plan.steps {
        apply_four_path_step(
            step,
            &mut full_nodes,
            &mut link_map,
            &now_rfc,
            &mut full_stats,
        );
    }

    ZSetReconciliationReport {
        incremental,
        zset_metrics: zset_nodes
            .into_iter()
            .map(|(id, n)| (id, n.metrics))
            .collect(),
        full_metrics: full_nodes
            .into_iter()
            .map(|(id, n)| (id, n.metrics))
            .collect(),
    }
}

fn clone_mem_nodes(src: &BTreeMap<Uuid, MemNode>) -> BTreeMap<Uuid, MemNode> {
    src.iter()
        .map(|(&id, n)| {
            (
                id,
                MemNode {
                    id: n.id,
                    type_name: n.type_name.clone(),
                    node_key: n.node_key.clone(),
                    properties: n.properties.clone(),
                    metrics: n.metrics.clone(),
                    updated_at: n.updated_at,
                    dirty_metrics: BTreeMap::new(),
                },
            )
        })
        .collect()
}

struct ZSetExecState<'a> {
    nodes: &'a mut BTreeMap<Uuid, MemNode>,
    links: &'a BTreeMap<Uuid, MemLink>,
    now_rfc: &'a str,
    pending: BTreeMap<(String, String), Vec<ZSetNodeDelta>>,
    result: ZSetRollupResult,
    stats: FourPathExecStats,
}

fn apply_zset_four_path_deltas(
    doc: &SchemaDoc,
    nodes: &mut BTreeMap<Uuid, MemNode>,
    links: &BTreeMap<Uuid, MemLink>,
    deltas: &[ZSetNodeDelta],
    now_rfc: &str,
) -> ZSetRollupResult {
    let mut weight_records = Vec::new();
    let mut pending: BTreeMap<(String, String), Vec<ZSetNodeDelta>> = BTreeMap::new();
    for delta in deltas {
        weight_records.extend(build_zset_weight_records(delta));
        pending
            .entry((delta.type_name.clone(), delta.metric.clone()))
            .or_default()
            .push(delta.clone());
    }

    let plan = FourPathDependencyPlan::from_schema(doc);
    let mut state = ZSetExecState {
        nodes,
        links,
        now_rfc,
        pending,
        result: ZSetRollupResult {
            weight_records,
            affected_parents: BTreeSet::new(),
            updated_metrics: 0,
        },
        stats: FourPathExecStats::default(),
    };

    for step in &plan.steps {
        match step {
            FourPathRuleStep::NodeAgg {
                parent_type,
                rule,
                path_kind: PropagationPathKind::VertexToVertex,
            } => apply_zset_v2v_step(parent_type, rule, &mut state),
            FourPathRuleStep::NodeDerived {
                type_name,
                target_metric,
                expression,
                ..
            } => apply_zset_derived_step(type_name, target_metric, expression, &mut state),
            _ => {}
        }
    }

    state.result
}

fn filter_passes_snapshot(
    filter_ast: Option<&Expr>,
    metric: &str,
    val: Option<f64>,
    props: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    let Some(ast) = filter_ast else {
        return true;
    };
    let mut metrics = BTreeMap::new();
    if let Some(v) = val.filter(|f| f.is_finite()) {
        metrics.insert(String::from(metric), v);
    }
    let mut env = EvalEnv::default();
    add_runtime_scope(&mut env, "self", &metrics, props, true);
    matches!(eval_expr(ast, &env).value, ExprValue::Bool(true))
}

fn compute_zset_contribution(
    op: AggFn,
    weight_by_link: bool,
    link_weight: f64,
    val: Option<f64>,
    filter_ok: bool,
) -> f64 {
    if !filter_ok {
        return 0.0;
    }
    let Some(v) = val.filter(|f| f.is_finite()) else {
        return 0.0;
    };
    match op {
        AggFn::Sum => {
            let eff_w = if weight_by_link && link_weight.is_finite() {
                link_weight
            } else {
                1.0
            };
            v * eff_w
        }
        AggFn::Count => 1.0,
        _ => 0.0,
    }
}

fn apply_zset_v2v_step(parent_type: &str, rule: &AggRuleSpec, state: &mut ZSetExecState<'_>) {
    let child_deltas = state
        .pending
        .get(&(rule.source_type_name.clone(), rule.source_metric.clone()))
        .cloned()
        .unwrap_or_default();
    if child_deltas.is_empty() {
        return;
    }

    let filter_ast = rule
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|f| parse_expr(f).ok());

    let delta_by_child: BTreeMap<Uuid, &ZSetNodeDelta> =
        child_deltas.iter().map(|d| (d.node_id, d)).collect();
    let mut parent_adjustments: BTreeMap<Uuid, f64> = BTreeMap::new();
    let mut touched_parents: BTreeSet<Uuid> = BTreeSet::new();

    for link in state.links.values() {
        if link.link_type != rule.via_link_type {
            continue;
        }
        let (parent_id, child_id) = match rule.direction {
            LinkDirection::Out => (link.src_node_id, link.dst_node_id),
            LinkDirection::In => (link.dst_node_id, link.src_node_id),
        };
        let Some(delta) = delta_by_child.get(&child_id) else {
            continue;
        };
        if state
            .nodes
            .get(&parent_id)
            .is_none_or(|p| p.type_name != parent_type)
        {
            continue;
        }
        touched_parents.insert(parent_id);

        if matches!(rule.op, AggFn::Sum | AggFn::Count) {
            let old_ok = filter_passes_snapshot(
                filter_ast.as_ref(),
                &rule.source_metric,
                delta.old_value,
                &delta.old_properties,
            );
            let new_ok = filter_passes_snapshot(
                filter_ast.as_ref(),
                &rule.source_metric,
                delta.new_value,
                &delta.new_properties,
            );
            let old_contrib = compute_zset_contribution(
                rule.op,
                rule.weight_by_link,
                link.weight,
                delta.old_value,
                old_ok,
            );
            let new_contrib = compute_zset_contribution(
                rule.op,
                rule.weight_by_link,
                link.weight,
                delta.new_value,
                new_ok,
            );
            let entry = parent_adjustments.entry(parent_id).or_insert(0.0);
            *entry += new_contrib - old_contrib;
        }
    }

    for pid in touched_parents {
        let new_val_opt = if matches!(rule.op, AggFn::Sum | AggFn::Count) {
            let adj = parent_adjustments.get(&pid).copied().unwrap_or(0.0);
            let prev = state
                .nodes
                .get(&pid)
                .and_then(|n| n.metrics.get(&rule.target_metric).copied())
                .unwrap_or(0.0);
            Some(prev + adj)
        } else {
            eval_v2v_for_node(pid, rule, filter_ast.as_ref(), state.nodes, state.links)
        };
        if let Some(new_val) = new_val_opt {
            record_zset_parent_update(pid, &rule.target_metric, new_val, "AGGREGATION", state);
        }
    }
}

fn apply_zset_derived_step(
    type_name: &str,
    target_metric: &str,
    expression: &str,
    state: &mut ZSetExecState<'_>,
) {
    let Ok(ast) = parse_expr(expression) else {
        return;
    };
    let (ref_metrics, _ref_props) = collect_references(&ast);
    let candidate_ids: BTreeSet<Uuid> = ref_metrics
        .iter()
        .filter_map(|m| state.pending.get(&(String::from(type_name), m.clone())))
        .flat_map(|list| list.iter().map(|d| d.node_id))
        .collect();
    if candidate_ids.is_empty() {
        return;
    }

    for nid in candidate_ids {
        let computed = state.nodes.get(&nid).and_then(|n| {
            if n.type_name != type_name {
                return None;
            }
            let mut env = EvalEnv::default();
            add_runtime_scope(&mut env, "self", &n.metrics, &n.properties, true);
            match eval_expr(&ast, &env).value {
                ExprValue::Number(v) if v.is_finite() => Some(v),
                _ => None,
            }
        });
        if let Some(val) = computed {
            record_zset_parent_update(nid, target_metric, val, "DERIVED", state);
        }
    }
}

fn record_zset_parent_update(
    node_id: Uuid,
    target_metric: &str,
    raw_val: f64,
    tag: &'static str,
    state: &mut ZSetExecState<'_>,
) {
    let Some(node) = state.nodes.get_mut(&node_id) else {
        return;
    };
    let val = normalize_zero(raw_val);
    let old = node.metrics.get(target_metric).copied();
    if values_effectively_equal(old, Some(val)) {
        return;
    }
    let old_props = node.properties.clone();
    update_mem_node_metric(
        node,
        target_metric,
        val,
        tag,
        state.now_rfc,
        &mut state.stats,
    );
    let new_props = node.properties.clone();
    state.result.affected_parents.insert(node_id);
    state.result.updated_metrics = state.result.updated_metrics.saturating_add(1);
    state
        .pending
        .entry((node.type_name.clone(), String::from(target_metric)))
        .or_default()
        .push(ZSetNodeDelta {
            node_id,
            type_name: node.type_name.clone(),
            metric: String::from(target_metric),
            old_value: old,
            new_value: Some(val),
            old_properties: old_props,
            new_properties: new_props,
        });
}

impl PgStore {
    /// Applies incremental Z-Set `SUM`/`COUNT` `FourPath` deltas in PostgreSQL under `acquire_tenant_agg_xact_lock`,
    /// touching only affected ancestor nodes and emitting `NodeMetricsChanged` outbox events (`04-STEP50` §50.0).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if loading schema, nodes, links, or persisting updates fails.
    pub async fn apply_zset_cdc_rollup(
        &self,
        tenant_id: &str,
        subgraph_slug: &str,
        deltas: &[ZSetNodeDelta],
    ) -> Result<ZSetRollupResult, AppError> {
        if deltas.is_empty() {
            return Ok(ZSetRollupResult::default());
        }
        let mut tx = begin_tenant_tx(self.pool(), tenant_id).await?;
        acquire_tenant_agg_xact_lock(&mut tx, tenant_id).await?;

        let doc = crate::studio_repo::load_schema_doc_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let plan = FourPathDependencyPlan::from_schema(&doc);
        if plan.steps.is_empty() {
            tx.commit()
                .await
                .map_err(|err| AppError::Database(format!("commit empty zset rollup tx: {err}")))?;
            return Ok(ZSetRollupResult::default());
        }

        let mut nodes = load_subgraph_mem_nodes_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let links = load_subgraph_mem_links_tx(&mut tx, tenant_id, subgraph_slug).await?;
        let now = Utc::now();
        let now_rfc = now.to_rfc3339();
        let mut state = ZSetExecState {
            nodes: &mut nodes,
            links: &links,
            now_rfc: &now_rfc,
            pending: BTreeMap::new(),
            result: ZSetRollupResult {
                weight_records: deltas.iter().flat_map(build_zset_weight_records).collect(),
                affected_parents: BTreeSet::new(),
                updated_metrics: 0,
            },
            stats: FourPathExecStats::default(),
        };
        for d in deltas {
            state
                .pending
                .entry((d.type_name.clone(), d.metric.clone()))
                .or_default()
                .push(d.clone());
        }
        for step in &plan.steps {
            match step {
                FourPathRuleStep::NodeAgg {
                    parent_type,
                    rule,
                    path_kind: PropagationPathKind::VertexToVertex,
                } => apply_zset_v2v_step(parent_type, rule, &mut state),
                FourPathRuleStep::NodeDerived {
                    type_name,
                    target_metric,
                    expression,
                    ..
                } => apply_zset_derived_step(type_name, target_metric, expression, &mut state),
                _ => {}
            }
        }
        let result = state.result;
        let mut exec_stats = state.stats;
        persist_dirty_mem_nodes_tx(&mut tx, tenant_id, now, &nodes, &mut exec_stats).await?;

        if !result.affected_parents.is_empty() {
            let node_ids: Vec<Uuid> = result.affected_parents.iter().copied().collect();
            let metrics: Vec<String> = exec_stats.changed_node_metrics.iter().cloned().collect();
            let ev = NewOutboxEvent {
                topic: OutboxTopic::NodeMetricsChanged,
                payload: serde_json::json!({
                    "node_ids": node_ids,
                    "metrics": metrics,
                    "origin": "ZSET_INCREMENTAL",
                }),
            };
            let _ = insert_outbox_tx(&mut tx, tenant_id, &ev).await?;
        }

        tx.commit()
            .await
            .map_err(|err| AppError::Database(format!("commit apply_zset_cdc_rollup tx: {err}")))?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_sample(key: &str, val: f64, weight: f64, sec: i64) -> ChildMetricSample {
        let ts = DateTime::<Utc>::from_timestamp(1_700_000_000 + sec, 0).unwrap_or_else(Utc::now);
        ChildMetricSample {
            node_id: Uuid::new_v4(),
            node_key: String::from(key),
            type_name: String::from("Order"),
            title: String::from(key),
            properties: serde_json::Map::new(),
            metrics: BTreeMap::from([(String::from("demand"), val)]),
            link_weight: weight,
            updated_at: ts,
        }
    }

    fn mk_agg_rule(op: AggFn, weight_by_link: bool) -> AggRuleSpec {
        AggRuleSpec {
            target_metric: String::from("out"),
            op,
            via_link_type: String::from("FULFILLS"),
            direction: LinkDirection::Out,
            source_type_name: String::from("Order"),
            source_metric: String::from("demand"),
            filter: None,
            weight_by_link,
            maturity: axpoint_domain::enums::DesignMaturity::Confirmed,
        }
    }

    #[test]
    fn aggregate_exec_evaluates_all_eight_ops_weights_and_empty_sets() {
        let empty: Vec<&ChildMetricSample> = Vec::new();
        assert_eq!(
            eval_agg_samples(&empty, &mk_agg_rule(AggFn::Sum, false)),
            Some(0.0)
        );
        assert_eq!(
            eval_agg_samples(&empty, &mk_agg_rule(AggFn::Count, false)),
            Some(0.0)
        );
        assert_eq!(
            eval_agg_samples(&empty, &mk_agg_rule(AggFn::Avg, false)),
            None
        );
        assert_eq!(
            eval_agg_samples(&empty, &mk_agg_rule(AggFn::Median, false)),
            None
        );

        let s1 = mk_sample("O-1", 10.0, 2.0, 1);
        let s2 = mk_sample("O-2", 20.0, 3.0, 5);
        let s3 = mk_sample("O-3", 20.0, 5.0, 3);
        let refs = vec![&s1, &s2, &s3];

        assert_eq!(
            eval_agg_samples(&refs, &mk_agg_rule(AggFn::Sum, false)),
            Some(50.0)
        );
        assert_eq!(
            eval_agg_samples(&refs, &mk_agg_rule(AggFn::Sum, true)),
            Some(180.0)
        );
        assert_eq!(
            eval_agg_samples(&refs, &mk_agg_rule(AggFn::Avg, true)),
            Some(18.0)
        );
        assert_eq!(
            eval_agg_samples(&refs, &mk_agg_rule(AggFn::Min, false)),
            Some(10.0)
        );
        assert_eq!(
            eval_agg_samples(&refs, &mk_agg_rule(AggFn::Max, false)),
            Some(20.0)
        );
        assert_eq!(
            eval_agg_samples(&refs, &mk_agg_rule(AggFn::Count, false)),
            Some(3.0)
        );
        assert_eq!(
            eval_agg_samples(&refs, &mk_agg_rule(AggFn::CountDistinct, false)),
            Some(2.0)
        );
        assert_eq!(
            eval_agg_samples(&refs, &mk_agg_rule(AggFn::Median, false)),
            Some(20.0)
        );
        assert_eq!(
            eval_agg_samples(&refs, &mk_agg_rule(AggFn::Last, false)),
            Some(20.0)
        );

        assert!(values_effectively_equal(Some(100.0), Some(100.0 + 1e-13)));
        assert!(!values_effectively_equal(Some(100.0), Some(100.001)));
        assert!(!values_effectively_equal(Some(0.0), None));
    }

    #[test]
    fn zset_incremental_sum_and_count_update_only_affected_ancestors_and_reconcile() {
        let doc = build_zset_test_schema();
        let now = Utc::now();
        let (r1, _r2, w1, _w2, s1) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let (r2, w2, s2, s3) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let mk_node = |id: Uuid, ty: &str, key: &str, qty: Option<f64>| {
            let mut metrics = BTreeMap::new();
            if let Some(v) = qty {
                metrics.insert(String::from("qty"), v);
            }
            ZSetNodeSnapshot {
                id,
                type_name: String::from(ty),
                node_key: String::from(key),
                properties: serde_json::Map::new(),
                metrics,
                updated_at: now,
            }
        };
        let mk_link = |lt: &str, src: Uuid, dst: Uuid| ZSetLinkSnapshot {
            id: Uuid::new_v4(),
            link_type: String::from(lt),
            src_node_id: src,
            dst_node_id: dst,
            weight: 1.0,
        };
        let nodes = vec![
            mk_node(r1, "Region", "R1", None),
            mk_node(r2, "Region", "R2", None),
            mk_node(w1, "Warehouse", "W1", None),
            mk_node(w2, "Warehouse", "W2", None),
            mk_node(s1, "Sku", "S1", Some(10.0)),
            mk_node(s2, "Sku", "S2", Some(20.0)),
            mk_node(s3, "Sku", "S3", Some(50.0)),
        ];
        let links = vec![
            mk_link("HAS_WH", r1, w1),
            mk_link("HAS_WH", r2, w2),
            mk_link("STORES", w1, s1),
            mk_link("STORES", w1, s2),
            mk_link("STORES", w2, s3),
        ];

        let delta = ZSetNodeDelta {
            node_id: s1,
            type_name: String::from("Sku"),
            metric: String::from("qty"),
            old_value: Some(10.0),
            new_value: Some(35.0),
            old_properties: serde_json::Map::new(),
            new_properties: serde_json::Map::new(),
        };
        let report = reconcile_zset_vs_full_in_memory(&doc, &nodes, &links, &[delta]);
        assert_eq!(report.incremental.weight_records.len(), 2);
        assert_eq!(
            report.incremental.weight_records.first().map(|r| r.weight),
            Some(-1)
        );
        assert_eq!(
            report.incremental.weight_records.get(1).map(|r| r.weight),
            Some(1)
        );
        assert_eq!(
            report.incremental.affected_parents,
            BTreeSet::from([w1, r1])
        );
        assert_eq!(report.zset_metrics, report.full_metrics);
    }

    fn build_zset_test_schema() -> SchemaDoc {
        use axpoint_domain::enums::DesignMaturity;
        use axpoint_domain::studio::NodeTypeSpec;

        let make_agg =
            |target: &str, op: AggFn, via: &str, src_type: &str, src_m: &str| AggRuleSpec {
                target_metric: String::from(target),
                op,
                via_link_type: String::from(via),
                direction: LinkDirection::Out,
                source_type_name: String::from(src_type),
                source_metric: String::from(src_m),
                filter: None,
                weight_by_link: false,
                maturity: DesignMaturity::Confirmed,
            };
        SchemaDoc {
            node_types: vec![
                NodeTypeSpec {
                    name: String::from("Region"),
                    agg_rules: vec![
                        make_agg(
                            "total_stock",
                            AggFn::Sum,
                            "HAS_WH",
                            "Warehouse",
                            "stock_sum",
                        ),
                        make_agg(
                            "active_wh_total",
                            AggFn::Sum,
                            "HAS_WH",
                            "Warehouse",
                            "sku_cnt",
                        ),
                    ],
                    ..NodeTypeSpec::default()
                },
                NodeTypeSpec {
                    name: String::from("Warehouse"),
                    agg_rules: vec![
                        make_agg("stock_sum", AggFn::Sum, "STORES", "Sku", "qty"),
                        make_agg("sku_cnt", AggFn::Count, "STORES", "Sku", "qty"),
                    ],
                    ..NodeTypeSpec::default()
                },
                NodeTypeSpec {
                    name: String::from("Sku"),
                    ..NodeTypeSpec::default()
                },
            ],
            ..SchemaDoc::default()
        }
    }
}

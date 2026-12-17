//! Join-free `AxQL` ontology compiler (`OBJECT(...)`, multi-branch `MATCH (...)`, `SELECT GRAPH`,
//! `FROM VIEW(...)`, `SUM_BY_ENTITY`, `MATCH_KNOWLEDGE`) and guarded `DuckDB` execution
//! (`05-STEP27` §27.2 & `02-STEP42` §42.1).

pub mod fanout_guard;
mod field_rewriter;
pub mod match_plan;
mod match_syntax;
pub mod object_plan;
pub mod parser;
pub mod rewriter;
pub mod view_plan;

use std::collections::{BTreeMap, BTreeSet};

use axpoint_domain::AppError;
use axpoint_domain::analytics::{
    AxqlCompilePlan, AxqlGraphLink, AxqlGraphNode, AxqlGraphPayload, AxqlQueryRequest,
    AxqlQueryResponse, QueryResult,
};
use axpoint_domain::enums::AxqlExecutionBackend;
use axpoint_domain::guard::PolicyContext;
use axpoint_domain::studio::SchemaDoc;
use sqlparser::ast::Statement;
use sqlparser::dialect::DuckDbDialect;
use sqlparser::parser::Parser;
use uuid::Uuid;

use crate::axql::match_plan::DuckpgqCsrPlan;
use crate::axql::object_plan::push_unique;
use crate::axql::parser::bad_axql;
pub use crate::axql::parser::{
    AxqlFromSource, DEFAULT_MATCH_KNOWLEDGE_TOP_K, KnowledgeCallSpec, KnowledgeQueryArg,
    MAX_MATCH_KNOWLEDGE_TOP_K, MatchHopPat, MatchNodePat, MatchPathSpec, ParsedAxql, ViewArgValue,
    ViewLiteral, parse_axql,
};
use crate::axql::rewriter::{RewriteAxqlCtx, rewrite_parsed_axql};
use crate::result::{ResultSerializeOptions, batches_to_query_result};
use crate::session::{DuckpgqBatchExec, TenantDb, run_duckpgq_on_conn};
use crate::sql_guard::{GuardOptions, GuardedSql, TenantCatalog, guard_with_ceiling};

/// Default `max_rows` cap for `AxQL` queries (`05-STEP27` §27.2.4).
pub const AXQL_DEFAULT_MAX_ROWS: u32 = 1_000;

/// Maximum `max_rows` cap for `AxQL` queries (`05-STEP27` §27.2.4).
pub const AXQL_MAX_ROWS_CAP: u32 = 50_000;

/// Default `timeout_ms` for `AxQL` execution (`05-STEP27` §27.2.4).
pub const AXQL_DEFAULT_TIMEOUT_MS: u64 = 15_000;

/// Minimum `timeout_ms` for `AxQL` execution.
pub const AXQL_MIN_TIMEOUT_MS: u64 = 100;

/// Maximum `timeout_ms` for `AxQL` execution (`05-STEP27` §27.2.4).
pub const AXQL_MAX_TIMEOUT_MS: u64 = 60_000;

/// Resolved `MATCH_KNOWLEDGE` recall request ready for 5-way hypergraph RRF execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedKnowledgeCall {
    /// Zero-based call index matching `KnowledgeCallSpec.call_id`.
    pub call_id: usize,
    /// Resolved question text (from literal or `$param`).
    pub query_text: String,
    /// Candidate limit (`1..=100`).
    pub top_k: usize,
}

/// Optional backend capabilities supplied to the `AxQL` compiler.
#[derive(Debug, Clone, Copy, Default)]
pub struct CompileAxqlOptions {
    /// Whether `DuckPGQ` CSR acceleration is enabled in the target `DuckDB` session.
    pub duckpgq_available: bool,
}

/// Compiled `AxQL` artifact containing both [`AxqlCompilePlan`] and [`GuardedSql`].
#[derive(Debug, Clone)]
pub struct CompiledAxqlArtifact {
    /// Public compilation plan returned by `/api/analytics/axql/compile` and `/run`.
    pub plan: AxqlCompilePlan,
    /// Guarded SQL ready for `TenantDb::execute_guarded` or in-memory `DuckDB`.
    pub guarded: GuardedSql,
    /// Optional `DuckPGQ` CSR execution plan with deterministic fallback to `guarded`.
    pub duckpgq_csr: Option<DuckpgqCsrPlan>,
}

/// Extracts and resolves all `MATCH_KNOWLEDGE(...)` calls in `req.axql` using `req.params`.
///
/// # Errors
/// Returns `AppError::BadRequest` (`SQL_REJECTED` or `LIMIT_OUT_OF_RANGE`) on syntax or missing
/// parameter errors.
pub fn extract_axql_knowledge_requests(
    req: &AxqlQueryRequest,
) -> Result<(ParsedAxql, Vec<ResolvedKnowledgeCall>), AppError> {
    let parsed = parse_axql(&req.axql)?;
    let norm_params = normalize_axql_params(&req.params);
    let mut resolved = Vec::with_capacity(parsed.knowledge_calls.len());

    for call in &parsed.knowledge_calls {
        let query_text = match &call.query_arg {
            KnowledgeQueryArg::Literal(lit) => lit.clone(),
            KnowledgeQueryArg::Param(p) => {
                let Some(val) = norm_params.get(p) else {
                    return Err(bad_axql(
                        "SQL_REJECTED",
                        format!("missing parameter '${p}' for MATCH_KNOWLEDGE"),
                    ));
                };
                let Some(s) = val.as_str() else {
                    return Err(bad_axql(
                        "SQL_REJECTED",
                        format!("MATCH_KNOWLEDGE parameter '${p}' must be a string"),
                    ));
                };
                String::from(s)
            }
        };
        if query_text.trim().is_empty() {
            return Err(bad_axql(
                "SQL_REJECTED",
                "MATCH_KNOWLEDGE question string cannot be empty",
            ));
        }
        resolved.push(ResolvedKnowledgeCall {
            call_id: call.call_id,
            query_text,
            top_k: call.top_k,
        });
    }

    Ok((parsed, resolved))
}

/// Shared environment context passed into [`compile_parsed_axql_with_options`] and
/// [`compile_axql_query_with_options`].
#[derive(Debug, Clone, Copy)]
pub struct AxqlCompileEnv<'a> {
    /// Target subgraph `SchemaDoc`.
    pub schema_doc: &'a SchemaDoc,
    /// Tenant `DuckLake` & view catalog.
    pub catalog: &'a TenantCatalog,
    /// Optional compiled `AxGuard` policy context.
    pub policy: Option<&'a PolicyContext>,
    /// Whether caller holds global `Permission::PiiRawRead` (or authorized reveal).
    pub has_pii_raw_read: bool,
    /// Pre-resolved `MATCH_KNOWLEDGE` UUID candidate lists keyed by `call_id`.
    pub knowledge_results: &'a BTreeMap<usize, Vec<Uuid>>,
    /// Compiler backend feature options (`duckpgq_available`, etc.).
    pub options: CompileAxqlOptions,
}

/// Compiles a pre-parsed [`ParsedAxql`] against `schema_doc`, `catalog`, and `policy`, passing
/// the expanded SQL through `sql_guard` AST verification and row/column policy injection.
///
/// # Errors
/// - Returns `AppError::Forbidden("PERMISSION_DENIED")` if `req.reveal_pii` is unauthorized.
/// - Returns `AppError::Forbidden("POLICY_DENIED")` if a referenced dataset is denied.
/// - Returns `AppError::BadRequest` (`AXQL_UNMAPPED_SYMBOL`, `JOIN_PATH_UNGROUNDED`,
///   `LIMIT_OUT_OF_RANGE`, or `SQL_REJECTED`) on compilation or guard errors.
pub fn compile_parsed_axql(
    parsed: &ParsedAxql,
    req: &AxqlQueryRequest,
    schema_doc: &SchemaDoc,
    catalog: &TenantCatalog,
    policy: Option<&PolicyContext>,
    has_pii_raw_read: bool,
    knowledge_results: &BTreeMap<usize, Vec<Uuid>>,
) -> Result<CompiledAxqlArtifact, AppError> {
    compile_parsed_axql_with_options(
        parsed,
        req,
        AxqlCompileEnv {
            schema_doc,
            catalog,
            policy,
            has_pii_raw_read,
            knowledge_results,
            options: CompileAxqlOptions::default(),
        },
    )
}

/// Compiles a pre-parsed [`ParsedAxql`] with explicit [`CompileAxqlOptions`] (e.g. `DuckPGQ` CSR).
///
/// # Errors
/// Propagates all permission, policy, AST validation, and `sql_guard` errors.
pub fn compile_parsed_axql_with_options(
    parsed: &ParsedAxql,
    req: &AxqlQueryRequest,
    env: AxqlCompileEnv<'_>,
) -> Result<CompiledAxqlArtifact, AppError> {
    let pii_allowed = env.has_pii_raw_read || env.policy.is_some_and(|p| p.reveal_pii_authorized);
    if req.reveal_pii && !pii_allowed {
        return Err(AppError::Forbidden("PERMISSION_DENIED"));
    }
    let effective_max_rows = validate_axql_max_rows(req.max_rows)?;
    let _timeout = validate_axql_timeout_ms(req.timeout_ms)?;
    let norm_params = normalize_axql_params(&req.params);

    let rewritten = rewrite_parsed_axql(
        parsed,
        RewriteAxqlCtx {
            schema_doc: env.schema_doc,
            catalog: env.catalog,
            policy: env.policy,
            reveal_pii: req.reveal_pii,
            has_pii_raw_read: pii_allowed,
            outer_params: &norm_params,
            knowledge_results: env.knowledge_results,
            duckpgq_available: env.options.duckpgq_available,
        },
    )?;
    let mut plan = rewritten.plan;

    if !plan.federated_live_sources.is_empty() && !env.catalog.has_live_permission {
        return Err(AppError::Forbidden("PERMISSION_DENIED"));
    }

    let allow_live = !plan.federated_live_sources.is_empty()
        || (!plan.referenced_views.is_empty() && env.catalog.has_live_permission);
    let guard_opts = GuardOptions {
        max_rows: effective_max_rows,
        allow_live,
        params: norm_params,
        policy: env.policy.cloned(),
        strict_ontology_join: false,
        allowed_joins: env.catalog.allowed_joins.clone(),
    };
    let guarded = guard_with_ceiling(&rewritten.sql, env.catalog, &guard_opts, AXQL_MAX_ROWS_CAP)?;
    for ds_name in &guarded.referenced_dataset_names {
        push_unique(&mut plan.referenced_datasets, ds_name);
    }
    if !plan.referenced_views.is_empty() {
        for conn in &guarded.referenced_live_connections {
            let live_label = format!("live.{conn}");
            push_unique(&mut plan.federated_live_sources, &live_label);
        }
    }
    plan.compiled_sql.clone_from(&guarded.sql);

    let duckpgq_csr = if let Some(mut csr) = rewritten.duckpgq_csr {
        let staging_opts = GuardOptions {
            max_rows: AXQL_MAX_ROWS_CAP,
            allow_live: false,
            params: BTreeMap::new(),
            policy: env.policy.cloned(),
            strict_ontology_join: false,
            allowed_joins: Vec::new(),
        };
        let nodes_guarded = guard_with_ceiling(
            &csr.guarded_nodes_sql,
            env.catalog,
            &staging_opts,
            AXQL_MAX_ROWS_CAP,
        )?;
        let edges_guarded = guard_with_ceiling(
            &csr.guarded_edges_sql,
            env.catalog,
            &staging_opts,
            AXQL_MAX_ROWS_CAP,
        )?;
        csr.guarded_nodes_sql = nodes_guarded.sql;
        csr.guarded_edges_sql = edges_guarded.sql;
        csr.query_sql = splice_duckpgq_query_sql(&guarded.sql, &csr.base_cte_sql)?;
        plan.compiled_sql.clone_from(&csr.query_sql);
        Some(csr)
    } else {
        None
    };

    Ok(CompiledAxqlArtifact {
        plan,
        guarded,
        duckpgq_csr,
    })
}

fn splice_duckpgq_query_sql(guarded_sql: &str, base_cte_sql: &str) -> Result<String, AppError> {
    let mut stmts = Parser::parse_sql(&DuckDbDialect {}, guarded_sql).map_err(|err| {
        bad_axql(
            "SQL_REJECTED",
            format!("failed to parse guarded CTE for DuckPGQ splice: {err}"),
        )
    })?;
    let Some(Statement::Query(mut query)) = stmts.pop() else {
        return Err(bad_axql(
            "SQL_REJECTED",
            "expected SELECT query in DuckPGQ splice",
        ));
    };
    let mut cte_parts = vec![String::from(base_cte_sql)];
    if let Some(with_clause) = query.with.take() {
        for cte in with_clause.cte_tables {
            if cte.alias.name.value != "__axql_path" && cte.alias.name.value != "__axql_base" {
                cte_parts.push(cte.to_string());
            }
        }
    }
    Ok(format!("WITH {} {query}", cte_parts.join(", ")))
}

/// Convenience one-shot `AxQL` compiler when no external `MATCH_KNOWLEDGE` recall is needed
/// (or with pre-populated `knowledge_results`).
///
/// # Errors
/// Propagates errors from [`parse_axql`] and [`compile_parsed_axql`].
pub fn compile_axql_query(
    req: &AxqlQueryRequest,
    schema_doc: &SchemaDoc,
    catalog: &TenantCatalog,
    policy: Option<&PolicyContext>,
    has_pii_raw_read: bool,
    knowledge_results: &BTreeMap<usize, Vec<Uuid>>,
) -> Result<CompiledAxqlArtifact, AppError> {
    let (parsed, _) = extract_axql_knowledge_requests(req)?;
    compile_parsed_axql(
        &parsed,
        req,
        schema_doc,
        catalog,
        policy,
        has_pii_raw_read,
        knowledge_results,
    )
}

/// Convenience one-shot `AxQL` compiler accepting [`AxqlCompileEnv`] (including `DuckPGQ` flags).
///
/// # Errors
/// Propagates errors from [`extract_axql_knowledge_requests`] and [`compile_parsed_axql_with_options`].
pub fn compile_axql_query_with_options(
    req: &AxqlQueryRequest,
    env: AxqlCompileEnv<'_>,
) -> Result<CompiledAxqlArtifact, AppError> {
    let (parsed, _) = extract_axql_knowledge_requests(req)?;
    compile_parsed_axql_with_options(&parsed, req, env)
}

/// Executes a [`CompiledAxqlArtifact`] against an async [`TenantDb`] session, using `DuckPGQ` CSR
/// when available and falling back deterministically to `DuckdbCte` on unsupported syntax/runtime.
///
/// # Errors
/// Returns `PERMISSION_DENIED`, `QUERY_TIMEOUT`, `SQL_REJECTED`, or `Database`.
pub async fn execute_compiled_axql(
    session: &TenantDb,
    mut artifact: CompiledAxqlArtifact,
    catalog: &TenantCatalog,
    timeout_ms: Option<u64>,
    reveal_pii: bool,
    has_pii_raw_read: bool,
) -> Result<AxqlQueryResponse, AppError> {
    let effective_timeout = validate_axql_timeout_ms(timeout_ms)?;
    if session.duckpgq_available()
        && let Some(csr) = artifact.duckpgq_csr.take()
    {
        let setup_sqls = vec![
            format!(
                "CREATE OR REPLACE TEMP TABLE \"__axpgq_nodes\" AS ({})",
                csr.guarded_nodes_sql
            ),
            format!(
                "CREATE OR REPLACE TEMP TABLE \"__axpgq_edges\" AS ({})",
                csr.guarded_edges_sql
            ),
            csr.create_pg_sql,
        ];
        match session
            .execute_duckpgq_statements(DuckpgqBatchExec {
                setup_sqls,
                query_sql: csr.query_sql,
                cleanup_sqls: csr.cleanup_sqls,
                timeout_ms: Some(effective_timeout),
                catalog,
                guarded: &artifact.guarded,
                reveal_pii,
                has_pii_raw_read,
            })
            .await
        {
            Ok(out) => {
                let graph = artifact
                    .plan
                    .returns_graph
                    .then(|| extract_axql_graph_payload(&out.result));
                return Ok(AxqlQueryResponse {
                    plan: artifact.plan,
                    graph,
                    result: out.result,
                });
            }
            Err(AppError::Timeout(code)) => return Err(AppError::Timeout(code)),
            Err(err) => {
                tracing::warn!(error = %err, "duckpgq CSR execution failed; falling back to DuckDB CTE");
                artifact.plan.execution_backend = AxqlExecutionBackend::DuckdbCte;
                artifact.plan.compiled_sql.clone_from(&artifact.guarded.sql);
            }
        }
    } else if artifact.plan.execution_backend == AxqlExecutionBackend::DuckpgqCsr {
        artifact.plan.execution_backend = AxqlExecutionBackend::DuckdbCte;
        artifact.plan.compiled_sql.clone_from(&artifact.guarded.sql);
    }

    let out = session
        .execute_guarded(
            &artifact.guarded,
            catalog,
            Some(effective_timeout),
            reveal_pii,
            has_pii_raw_read,
        )
        .await?;
    let graph = artifact
        .plan
        .returns_graph
        .then(|| extract_axql_graph_payload(&out.result));
    Ok(AxqlQueryResponse {
        plan: artifact.plan,
        graph,
        result: out.result,
    })
}

/// Synchronous helper executing an `AxQL` query against a direct `duckdb::Connection`
/// (used in unit tests).
///
/// # Errors
/// Returns any compilation, `DuckDB` execution, or Arrow serialization error.
pub fn execute_axql_conn(
    conn: &duckdb::Connection,
    req: &AxqlQueryRequest,
    schema_doc: &SchemaDoc,
    catalog: &TenantCatalog,
    policy: Option<&PolicyContext>,
    has_pii_raw_read: bool,
    knowledge_results: &BTreeMap<usize, Vec<Uuid>>,
) -> Result<AxqlQueryResponse, AppError> {
    let pii_allowed = has_pii_raw_read || policy.is_some_and(|p| p.reveal_pii_authorized);
    let artifact = compile_axql_query(
        req,
        schema_doc,
        catalog,
        policy,
        pii_allowed,
        knowledge_results,
    )?;
    execute_compiled_axql_conn(conn, artifact, catalog, req.reveal_pii, pii_allowed)
}

/// Executes a pre-compiled [`CompiledAxqlArtifact`] synchronously against `conn` (used in tests).
///
/// # Errors
/// Returns any `DuckDB` execution or Arrow serialization error.
pub fn execute_compiled_axql_conn(
    conn: &duckdb::Connection,
    mut artifact: CompiledAxqlArtifact,
    catalog: &TenantCatalog,
    reveal_pii: bool,
    has_pii_raw_read: bool,
) -> Result<AxqlQueryResponse, AppError> {
    if let Some(csr) = artifact.duckpgq_csr.take() {
        let setup_sqls = vec![
            format!(
                "CREATE OR REPLACE TEMP TABLE \"__axpgq_nodes\" AS ({})",
                csr.guarded_nodes_sql
            ),
            format!(
                "CREATE OR REPLACE TEMP TABLE \"__axpgq_edges\" AS ({})",
                csr.guarded_edges_sql
            ),
            csr.create_pg_sql,
        ];
        if let Ok((schema, batches)) =
            run_duckpgq_on_conn(conn, &setup_sqls, &csr.query_sql, &csr.cleanup_sqls)
        {
            let serialized = batches_to_query_result(
                &schema,
                &batches,
                ResultSerializeOptions {
                    effective_max_rows: artifact.guarded.effective_max_rows,
                    sql: csr.query_sql,
                    duration_ms: 0,
                    reveal_pii,
                    has_pii_raw_read,
                    catalog,
                    guarded: &artifact.guarded,
                },
            )?;
            let graph = artifact
                .plan
                .returns_graph
                .then(|| extract_axql_graph_payload(&serialized.result));
            return Ok(AxqlQueryResponse {
                plan: artifact.plan,
                graph,
                result: serialized.result,
            });
        }
        artifact.plan.execution_backend = AxqlExecutionBackend::DuckdbCte;
        artifact.plan.compiled_sql.clone_from(&artifact.guarded.sql);
    }

    let mut stmt = conn
        .prepare(&artifact.guarded.sql)
        .map_err(|e| AppError::Database(format!("duckdb prepare failed: {e}")))?;
    let arrow_stream = stmt
        .query_arrow([])
        .map_err(|e| AppError::Database(format!("duckdb query_arrow failed: {e}")))?;
    let schema = arrow_stream.get_schema();
    let batches: Vec<_> = arrow_stream.collect();
    let serialized = batches_to_query_result(
        &schema,
        &batches,
        ResultSerializeOptions {
            effective_max_rows: artifact.guarded.effective_max_rows,
            sql: artifact.guarded.sql.clone(),
            duration_ms: 0,
            reveal_pii,
            has_pii_raw_read,
            catalog,
            guarded: &artifact.guarded,
        },
    )?;
    let graph = artifact
        .plan
        .returns_graph
        .then(|| extract_axql_graph_payload(&serialized.result));
    Ok(AxqlQueryResponse {
        plan: artifact.plan,
        graph,
        result: serialized.result,
    })
}

/// Extracts deduplicated [`AxqlGraphPayload`] vertices and directed edges from a `SELECT GRAPH`
/// [`QueryResult`] (`02-STEP42` §42.1).
#[must_use]
pub fn extract_axql_graph_payload(result: &QueryResult) -> AxqlGraphPayload {
    let col_names: BTreeSet<&str> = result.columns.iter().map(|c| c.name.as_str()).collect();

    let mut vertex_slots = Vec::new();
    let mut v_idx: usize = 0;
    loop {
        let id_k = format!("__graph_v{v_idx}__id");
        let type_k = format!("__graph_v{v_idx}__type_name");
        let key_k = format!("__graph_v{v_idx}__node_key");
        let title_k = format!("__graph_v{v_idx}__title");
        let alias_k = format!("__graph_v{v_idx}__alias");
        if col_names.contains(id_k.as_str())
            && col_names.contains(type_k.as_str())
            && col_names.contains(key_k.as_str())
            && col_names.contains(title_k.as_str())
        {
            vertex_slots.push((id_k, type_k, key_k, title_k, alias_k));
            v_idx = v_idx.saturating_add(1);
        } else {
            break;
        }
    }

    let mut edge_slots = Vec::new();
    let mut e_idx: usize = 0;
    loop {
        let src_k = format!("__graph_e{e_idx}__source");
        let dst_k = format!("__graph_e{e_idx}__target");
        let lt_k = format!("__graph_e{e_idx}__link_type");
        if col_names.contains(src_k.as_str())
            && col_names.contains(dst_k.as_str())
            && col_names.contains(lt_k.as_str())
        {
            edge_slots.push((src_k, dst_k, lt_k));
            e_idx = e_idx.saturating_add(1);
        } else {
            break;
        }
    }

    let mut seen_nodes = BTreeSet::new();
    let mut nodes = Vec::new();
    let mut seen_links = BTreeSet::new();
    let mut links = Vec::new();

    for row in &result.rows {
        for (id_k, type_k, key_k, title_k, alias_k) in &vertex_slots {
            let Some(id) = json_cell_str(row.get(id_k.as_str())) else {
                continue;
            };
            if id.is_empty() || !seen_nodes.insert(id.clone()) {
                continue;
            }
            let type_name = json_cell_str(row.get(type_k.as_str())).unwrap_or_default();
            let node_key = json_cell_str(row.get(key_k.as_str())).unwrap_or_else(|| id.clone());
            let title =
                json_cell_str(row.get(title_k.as_str())).unwrap_or_else(|| node_key.clone());
            let alias = json_cell_str(row.get(alias_k.as_str())).unwrap_or_default();
            nodes.push(AxqlGraphNode {
                id,
                type_name,
                node_key,
                title,
                alias,
            });
        }
        for (src_k, dst_k, lt_k) in &edge_slots {
            let (Some(source), Some(target), Some(link_type)) = (
                json_cell_str(row.get(src_k.as_str())),
                json_cell_str(row.get(dst_k.as_str())),
                json_cell_str(row.get(lt_k.as_str())),
            ) else {
                continue;
            };
            if source.is_empty()
                || target.is_empty()
                || link_type.is_empty()
                || !seen_links.insert((source.clone(), target.clone(), link_type.clone()))
            {
                continue;
            }
            links.push(AxqlGraphLink {
                source,
                target,
                link_type,
            });
        }
    }

    AxqlGraphPayload { nodes, links }
}

fn json_cell_str(val: Option<&serde_json::Value>) -> Option<String> {
    match val? {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// Validates `AxQL` `max_rows` (`1..=50_000`, default `1_000`).
///
/// # Errors
/// Returns `AppError::BadRequest` (`LIMIT_OUT_OF_RANGE`) if outside `1..=50_000`.
pub fn validate_axql_max_rows(max_rows: Option<u32>) -> Result<u32, AppError> {
    let rows = max_rows.unwrap_or(AXQL_DEFAULT_MAX_ROWS);
    if !(1..=AXQL_MAX_ROWS_CAP).contains(&rows) {
        return Err(bad_axql(
            "LIMIT_OUT_OF_RANGE",
            format!("max_rows must be in 1..={AXQL_MAX_ROWS_CAP}, got {rows}"),
        ));
    }
    Ok(rows)
}

/// Validates `AxQL` `timeout_ms` (`100..=60_000`, default `15_000`).
///
/// # Errors
/// Returns `AppError::BadRequest` (`LIMIT_OUT_OF_RANGE`) if outside `100..=60_000`.
pub fn validate_axql_timeout_ms(timeout_ms: Option<u64>) -> Result<u64, AppError> {
    let ms = timeout_ms.unwrap_or(AXQL_DEFAULT_TIMEOUT_MS);
    if !(AXQL_MIN_TIMEOUT_MS..=AXQL_MAX_TIMEOUT_MS).contains(&ms) {
        return Err(bad_axql(
            "LIMIT_OUT_OF_RANGE",
            format!(
                "timeout_ms must be in {AXQL_MIN_TIMEOUT_MS}..={AXQL_MAX_TIMEOUT_MS}, got {ms}"
            ),
        ));
    }
    Ok(ms)
}

fn normalize_axql_params(
    params: &BTreeMap<String, serde_json::Value>,
) -> BTreeMap<String, serde_json::Value> {
    let mut out = BTreeMap::new();
    for (k, v) in params {
        let clean = k
            .trim()
            .strip_prefix('$')
            .or_else(|| k.trim().strip_prefix(':'))
            .unwrap_or(k.trim());
        out.insert(String::from(clean), v.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axpoint_domain::enums::{Cardinality, DataType, PiiCategory};
    use axpoint_domain::guard::NodeTypePolicySpec;
    use axpoint_domain::studio::{EdgeTypeSpec, NodeTypeSpec, PropertyKind, PropertySpec};

    fn test_supply_schema() -> SchemaDoc {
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
                        name: String::from("contact_phone"),
                        display_name: String::from("contact_phone"),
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

    fn setup_supply_conn() -> Result<duckdb::Connection, AppError> {
        let conn =
            duckdb::Connection::open_in_memory().map_err(|e| AppError::Database(e.to_string()))?;
        crate::session::register_mask_udfs(&conn, "t1", None)?;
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
                 ('11111111-1111-1111-1111-111111111111', 'Company', 'C1', 'Alpha', '{\"contact_phone\":\"13800001111\"}', '{\"revenue\":100.0}', NOW()),
                 ('22222222-2222-2222-2222-222222222222', 'Company', 'C2', 'Beta',  '{\"contact_phone\":\"13800002222\"}', '{\"revenue\":200.0}', NOW()),
                 ('33333333-3333-3333-3333-333333333333', 'Company', 'C3', 'Gamma', '{\"contact_phone\":\"13800003333\"}', '{\"revenue\":300.0}', NOW()),
                 ('44444444-4444-4444-4444-444444444444', 'Company', 'C4', 'Delta', '{\"contact_phone\":\"13800004444\"}', '{\"revenue\":400.0}', NOW());
             INSERT INTO ax.links VALUES
                 ('e1', 'SUPPLIES', '11111111-1111-1111-1111-111111111111', '22222222-2222-2222-2222-222222222222', 1.0, '{\"status\":\"ACTIVE\"}', '{}', NOW()),
                 ('e2', 'SUPPLIES', '22222222-2222-2222-2222-222222222222', '33333333-3333-3333-3333-333333333333', 1.0, '{\"status\":\"BLOCKED\"}', '{}', NOW()),
                 ('e3', 'SUPPLIES', '22222222-2222-2222-2222-222222222222', '44444444-4444-4444-4444-444444444444', 1.0, '{\"status\":\"ACTIVE\"}', '{}', NOW()),
                 ('e4', 'SUPPLIES', '11111111-1111-1111-1111-111111111111', '44444444-4444-4444-4444-444444444444', 1.0, '{\"status\":\"ACTIVE\"}', '{}', NOW());",
        )
        .map_err(|e| AppError::Database(e.to_string()))?;
        Ok(conn)
    }

    #[test]
    fn variable_hop_and_any_shortest_respect_edge_guard_and_pii_masking_and_csr_fallback()
    -> Result<(), AppError> {
        let conn = setup_supply_conn()?;
        let schema = test_supply_schema();
        let catalog = TenantCatalog::new("t1");
        let mut policy = PolicyContext::default();
        policy.node_types.insert(
            String::from("EDGE_TYPE:SUPPLIES"),
            NodeTypePolicySpec {
                duckdb_row_filter: Some(String::from(
                    "json_extract_string(properties, '$.status') = 'ACTIVE'",
                )),
                ..NodeTypePolicySpec::default()
            },
        );
        let req = AxqlQueryRequest {
            axql: String::from(
                "SELECT a.title AS src_title, b.title AS dst_title, b.contact_phone AS phone \
                 FROM MATCH ANY SHORTEST (a:Company)-[:SUPPLIES*1..3]->(b:Company) \
                 WHERE a.title = 'Alpha' \
                 ORDER BY b.title ASC",
            ),
            ..AxqlQueryRequest::default()
        };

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
        let csr = csr_artifact
            .duckpgq_csr
            .as_ref()
            .ok_or_else(|| AppError::bad("TEST", "expected DuckpgqCsrPlan"))?;
        assert!(csr.query_sql.contains("GRAPH_TABLE"));
        assert!(csr.query_sql.contains("ANY SHORTEST"));
        assert!(csr.guarded_edges_sql.contains("ACTIVE"));
        assert!(csr.guarded_nodes_sql.contains("ax_mask_phone"));

        let resp = execute_compiled_axql_conn(&conn, csr_artifact, &catalog, false, false)?;
        let titles: Vec<&str> = resp
            .result
            .rows
            .iter()
            .filter_map(|r| r.get("dst_title").and_then(|v| v.as_str()))
            .collect();
        // C3 is blocked by EDGE_TYPE:SUPPLIES STATE_DRIVEN filter; only Beta & Delta remain.
        assert_eq!(titles, vec!["Beta", "Delta"]);
        for row in &resp.result.rows {
            let phone = row
                .get("phone")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            assert!(phone.contains("****"), "expected masked phone, got {phone}");
        }
        Ok(())
    }

    #[test]
    fn malloy_symmetric_aggregate_prevents_many_to_many_double_counting() -> Result<(), AppError> {
        let conn = setup_supply_conn()?;
        let schema = test_supply_schema();
        let catalog = TenantCatalog::new("t1");
        let req = AxqlQueryRequest {
            axql: String::from(
                "SELECT SUM(a.revenue) AS total_src_revenue \
                 FROM MATCH (a:Company)-[:SUPPLIES]->(b:Company)",
            ),
            ..AxqlQueryRequest::default()
        };
        let resp = execute_axql_conn(
            &conn,
            &req,
            &schema,
            &catalog,
            None,
            false,
            &BTreeMap::new(),
        )?;
        assert!(resp.plan.fanout_protected);
        // Alpha (100) has 2 outgoing SUPPLIES edges; Beta (200) has 2 outgoing SUPPLIES edges.
        // Without Malloy symmetric aggregate dedup, raw join sum would be 100*2 + 200*2 = 600.
        // Deduplicated parent entity sum MUST be 100 + 200 = 300!
        let val = resp
            .result
            .rows
            .first()
            .and_then(|r| r.get("total_src_revenue"))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(-1.0);
        assert!((val - 300.0).abs() < 1e-6, "expected 300.0, got {val}");
        Ok(())
    }
}

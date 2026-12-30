//! `AxQL` AST rewriter assembling cross-tier `OBJECT(...)` folding, multi-branch `MATCH` graph
//! expansion, `SELECT GRAPH`, `FROM VIEW(...)`, `MATCH_KNOWLEDGE(...)` `IN (...)` pushdown, and
//! `SUM_BY_ENTITY` window CTEs (`05-STEP27` §27.2 & `02-STEP42` §42.1).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

use axpoint_domain::AppError;
use axpoint_domain::analytics::AxqlCompilePlan;
use axpoint_domain::enums::AxqlExecutionBackend;
use axpoint_domain::guard::PolicyContext;
use axpoint_domain::studio::{EdgeTypeSpec, SchemaDoc};
use sqlparser::ast::{
    Cte, Expr, GroupByExpr, Ident, ObjectName, OrderByExpr, Select, SelectItem, SetExpr,
    TableAlias, TableFactor, TableWithJoins, VisitMut, With,
};
use uuid::Uuid;

use crate::axql::fanout_guard::{
    apply_symmetric_aggregate_guard, build_ranked_cte, has_unprotected_fanout_agg, parse_cte,
    restore_order_by_exprs, rewrite_by_entity_aggregations, take_order_by_exprs,
};
use crate::axql::field_rewriter::{FieldRewriter, SourceBindMode, rewrite_outer_clauses};
use crate::axql::match_plan::{
    DuckpgqCsrPlan, MatchBuildCtx, MatchFieldBinding, MatchOutputMode, ValidatedMatchPath,
    build_duckpgq_csr_plan, build_match_base_cte, validate_match_path,
};
use crate::axql::object_plan::{
    ObjectBuildCtx, ObjectFieldBinding, build_object_ctes, lookup_node_type,
};
use crate::axql::parser::{AxqlFromSource, KnowledgeCallSpec, ParsedAxql, bad_axql};
use crate::axql::view_plan::{ViewRewriteInput, rewrite_view_query};
use crate::sql_guard::TenantCatalog;

/// Context bundle passed into [`rewrite_parsed_axql`].
#[derive(Debug, Clone, Copy)]
pub struct RewriteAxqlCtx<'a> {
    /// Target subgraph `SchemaDoc`.
    pub schema_doc: &'a SchemaDoc,
    /// Tenant `DuckLake`, live connection, and registered view catalog.
    pub catalog: &'a TenantCatalog,
    /// Optional compiled `AxGuard` policy context.
    pub policy: Option<&'a PolicyContext>,
    /// Whether unmasked PII was explicitly requested by the caller.
    pub reveal_pii: bool,
    /// Whether caller holds global `Permission::PiiRawRead` (or authorized reveal).
    pub has_pii_raw_read: bool,
    /// Normalized outer request parameters (`req.params` without `$`/`:`).
    pub outer_params: &'a BTreeMap<String, serde_json::Value>,
    /// Pre-resolved `MATCH_KNOWLEDGE` UUID candidate lists keyed by `call_id`.
    pub knowledge_results: &'a BTreeMap<usize, Vec<Uuid>>,
    /// Whether `DuckPGQ` CSR acceleration is loaded and available in the `DuckDB` session.
    pub duckpgq_available: bool,
}

/// Output of rewriting a parsed `AxQL` query before `sql_guard` wrapping.
#[derive(Debug, Clone)]
pub struct RewrittenAxql {
    /// Compiled `DuckDB` SQL ready for `sql_guard`.
    pub sql: String,
    /// Public [`AxqlCompilePlan`] metadata.
    pub plan: AxqlCompilePlan,
    /// Optional `DuckPGQ` CSR execution plan for eligible variable-length / shortest-path queries.
    pub duckpgq_csr: Option<DuckpgqCsrPlan>,
}

/// Rewrites a [`ParsedAxql`] into raw `DuckDB` SQL (prior to `sql_guard` wrapping) and
/// collects [`AxqlCompilePlan`] metadata.
///
/// # Errors
/// Returns `AppError::BadRequest` (`AXQL_UNMAPPED_SYMBOL`, `JOIN_PATH_UNGROUNDED`, or `SQL_REJECTED`)
/// on any ontology symbol, edge path, view parameter, or syntax violation.
pub fn rewrite_parsed_axql(
    parsed: &ParsedAxql,
    ctx: RewriteAxqlCtx<'_>,
) -> Result<RewrittenAxql, AppError> {
    let mut query = parsed.query.clone();
    if query.with.is_some() {
        return Err(bad_axql(
            "SQL_REJECTED",
            "manual WITH clauses are not supported in AxQL",
        ));
    }
    let mut order_by_exprs = take_order_by_exprs(&mut query.order_by);
    let SetExpr::Select(ref mut select_box) = *query.body else {
        return Err(bad_axql(
            "SQL_REJECTED",
            "AxQL top-level query body must be SELECT",
        ));
    };
    let select: &mut Select = select_box.as_mut();
    let select_aliases = collect_select_aliases(select);

    match &parsed.source {
        AxqlFromSource::Object { type_name, alias } => {
            let (sql, plan) = rewrite_object_query(
                &mut query,
                order_by_exprs,
                &select_aliases,
                ObjectRewriteInput {
                    type_name,
                    alias,
                    knowledge_calls: &parsed.knowledge_calls,
                    knowledge_results: ctx.knowledge_results,
                    schema_doc: ctx.schema_doc,
                    catalog: ctx.catalog,
                    policy: ctx.policy,
                    reveal_pii: ctx.reveal_pii,
                    has_pii_raw_read: ctx.has_pii_raw_read,
                },
            )?;
            Ok(RewrittenAxql {
                sql,
                plan,
                duckpgq_csr: None,
            })
        }
        AxqlFromSource::Match(path_spec) => {
            let validated = validate_match_path(ctx.schema_doc, path_spec)?;
            rewrite_match_query(
                &mut query,
                &mut order_by_exprs,
                &select_aliases,
                MatchRewriteInput {
                    path_spec,
                    validated: &validated,
                    knowledge_calls: &parsed.knowledge_calls,
                    knowledge_results: ctx.knowledge_results,
                    schema_doc: ctx.schema_doc,
                    catalog: ctx.catalog,
                    policy: ctx.policy,
                    reveal_pii: ctx.reveal_pii,
                    has_pii_raw_read: ctx.has_pii_raw_read,
                    returns_graph: parsed.returns_graph,
                    preferred_backend: if ctx.duckpgq_available {
                        AxqlExecutionBackend::DuckpgqCsr
                    } else {
                        AxqlExecutionBackend::DuckdbCte
                    },
                },
            )
        }
        AxqlFromSource::View { slug, args, alias } => {
            if !parsed.knowledge_calls.is_empty() {
                return Err(bad_axql(
                    "SQL_REJECTED",
                    "MATCH_KNOWLEDGE is only supported with FROM OBJECT(...) or FROM MATCH (...)",
                ));
            }
            let (sql, plan) = rewrite_view_query(
                &mut query,
                order_by_exprs,
                &select_aliases,
                ViewRewriteInput {
                    slug,
                    args,
                    alias,
                    outer_params: ctx.outer_params,
                    catalog: ctx.catalog,
                },
            )?;
            Ok(RewrittenAxql {
                sql,
                plan,
                duckpgq_csr: None,
            })
        }
    }
}

#[derive(Clone, Copy)]
struct ObjectRewriteInput<'a> {
    type_name: &'a str,
    alias: &'a str,
    knowledge_calls: &'a [KnowledgeCallSpec],
    knowledge_results: &'a BTreeMap<usize, Vec<Uuid>>,
    schema_doc: &'a SchemaDoc,
    catalog: &'a TenantCatalog,
    policy: Option<&'a PolicyContext>,
    reveal_pii: bool,
    has_pii_raw_read: bool,
}

#[derive(Clone, Copy)]
struct MatchRewriteInput<'a> {
    path_spec: &'a crate::axql::parser::MatchPathSpec,
    validated: &'a ValidatedMatchPath,
    knowledge_calls: &'a [KnowledgeCallSpec],
    knowledge_results: &'a BTreeMap<usize, Vec<Uuid>>,
    schema_doc: &'a SchemaDoc,
    catalog: &'a TenantCatalog,
    policy: Option<&'a PolicyContext>,
    reveal_pii: bool,
    has_pii_raw_read: bool,
    returns_graph: bool,
    preferred_backend: AxqlExecutionBackend,
}

fn rewrite_object_query(
    query: &mut sqlparser::ast::Query,
    mut order_by_exprs: Vec<OrderByExpr>,
    select_aliases: &BTreeSet<String>,
    inp: ObjectRewriteInput<'_>,
) -> Result<(String, AxqlCompilePlan), AppError> {
    let main_spec = lookup_node_type(inp.schema_doc, inp.type_name)?;
    let bound_aliases = BTreeSet::from([String::from(inp.alias)]);
    let mut bindings: BTreeMap<String, ObjectFieldBinding> = BTreeMap::new();
    let mut recalled_set: BTreeSet<Uuid> = BTreeSet::new();

    let SetExpr::Select(ref mut select_box) = *query.body else {
        return Err(bad_axql("SQL_REJECTED", "expected SELECT"));
    };
    let select = select_box.as_mut();

    let rewritten_where = if let Some(mut w_expr) = select.selection.take() {
        let mut vis = FieldRewriter {
            mode: SourceBindMode::Object {
                schema_doc: inp.schema_doc,
                main_spec,
                alias: inp.alias,
                bindings: &mut bindings,
            },
            table_qualifier: "__base",
            select_aliases: &BTreeSet::new(),
            knowledge_calls: inp.knowledge_calls,
            knowledge_results: inp.knowledge_results,
            bound_aliases: &bound_aliases,
            default_knowledge_alias: inp.alias,
            recalled_nodes: &mut recalled_set,
            in_by_entity_second_arg: false,
            in_projection: false,
        };
        if let ControlFlow::Break(err) = VisitMut::visit(&mut w_expr, &mut vis) {
            return Err(err);
        }
        Some(w_expr)
    } else {
        None
    };

    {
        let mut vis = FieldRewriter {
            mode: SourceBindMode::Object {
                schema_doc: inp.schema_doc,
                main_spec,
                alias: inp.alias,
                bindings: &mut bindings,
            },
            table_qualifier: "__ranked",
            select_aliases,
            knowledge_calls: inp.knowledge_calls,
            knowledge_results: inp.knowledge_results,
            bound_aliases: &bound_aliases,
            default_knowledge_alias: inp.alias,
            recalled_nodes: &mut recalled_set,
            in_by_entity_second_arg: false,
            in_projection: false,
        };
        rewrite_outer_clauses(select, &mut order_by_exprs, &mut vis)?;
    }

    let dedup_entities =
        rewrite_by_entity_aggregations(select, &mut order_by_exprs, &bound_aliases, "__ranked")?;

    let effective_catalog = if inp.knowledge_calls.is_empty() {
        inp.catalog.clone()
    } else {
        TenantCatalog::new(&inp.catalog.tenant_id)
    };
    let obj_plan = build_object_ctes(
        ObjectBuildCtx {
            schema_doc: inp.schema_doc,
            catalog: &effective_catalog,
            policy: inp.policy,
            reveal_pii: inp.reveal_pii,
            has_pii_raw_read: inp.has_pii_raw_read,
        },
        main_spec,
        inp.alias,
        &bindings,
    )?;

    let mut ctes = obj_plan.ctes;
    let fanout_protected = obj_plan.folded_child_tiers || !dedup_entities.is_empty();
    finalize_query_ctes(
        query,
        order_by_exprs,
        &mut ctes,
        rewritten_where,
        &dedup_entities,
        false,
    )?;

    let sql = query.to_string();
    let plan = AxqlCompilePlan {
        compiled_sql: sql.clone(),
        referenced_node_types: obj_plan.referenced_node_types,
        referenced_edge_types: obj_plan.referenced_edge_types,
        referenced_datasets: obj_plan.referenced_relations,
        federated_live_sources: obj_plan.federated_live_sources,
        dedup_entities,
        knowledge_recall_nodes: recalled_set.len(),
        fanout_protected,
        ..AxqlCompilePlan::default()
    };
    Ok((sql, plan))
}

fn rewrite_match_clauses(
    select: &mut Select,
    order_by_exprs: &mut [OrderByExpr],
    select_aliases: &BTreeSet<String>,
    inp: MatchRewriteInput<'_>,
    field_bindings: &mut BTreeMap<(String, String), MatchFieldBinding>,
    recalled_set: &mut BTreeSet<Uuid>,
) -> Result<Option<Expr>, AppError> {
    let head_alias = inp
        .validated
        .vertices
        .first()
        .map_or("", |(a, _)| a.as_str());

    let rewritten_where = if let Some(mut w_expr) = select.selection.take() {
        let mut vis = FieldRewriter {
            mode: SourceBindMode::Match {
                validated: inp.validated,
                bindings: field_bindings,
            },
            table_qualifier: "__base",
            select_aliases: &BTreeSet::new(),
            knowledge_calls: inp.knowledge_calls,
            knowledge_results: inp.knowledge_results,
            bound_aliases: &inp.validated.vertex_aliases,
            default_knowledge_alias: head_alias,
            recalled_nodes: recalled_set,
            in_by_entity_second_arg: false,
            in_projection: false,
        };
        if let ControlFlow::Break(err) = VisitMut::visit(&mut w_expr, &mut vis) {
            return Err(err);
        }
        Some(w_expr)
    } else {
        None
    };

    let mut vis = FieldRewriter {
        mode: SourceBindMode::Match {
            validated: inp.validated,
            bindings: field_bindings,
        },
        table_qualifier: "__ranked",
        select_aliases,
        knowledge_calls: inp.knowledge_calls,
        knowledge_results: inp.knowledge_results,
        bound_aliases: &inp.validated.vertex_aliases,
        default_knowledge_alias: head_alias,
        recalled_nodes: recalled_set,
        in_by_entity_second_arg: false,
        in_projection: false,
    };
    rewrite_outer_clauses(select, order_by_exprs, &mut vis)?;
    Ok(rewritten_where)
}

fn rewrite_match_query(
    query: &mut sqlparser::ast::Query,
    order_by_exprs: &mut Vec<OrderByExpr>,
    select_aliases: &BTreeSet<String>,
    inp: MatchRewriteInput<'_>,
) -> Result<RewrittenAxql, AppError> {
    let mut field_bindings: BTreeMap<(String, String), MatchFieldBinding> = BTreeMap::new();
    let mut recalled_set: BTreeSet<Uuid> = BTreeSet::new();

    let SetExpr::Select(ref mut select_box) = *query.body else {
        return Err(bad_axql("SQL_REJECTED", "expected SELECT"));
    };
    let select = select_box.as_mut();

    let rewritten_where = rewrite_match_clauses(
        select,
        order_by_exprs,
        select_aliases,
        inp,
        &mut field_bindings,
        &mut recalled_set,
    )?;

    let dedup_entities = prepare_match_dedup_entities(select, order_by_exprs, inp)?;
    let output_mode = if inp.returns_graph {
        MatchOutputMode::Graph
    } else {
        MatchOutputMode::Tabular
    };
    let match_plan = build_match_base_cte(
        MatchBuildCtx {
            schema_doc: inp.schema_doc,
            catalog: inp.catalog,
            policy: inp.policy,
            reveal_pii: inp.reveal_pii,
            has_pii_raw_read: inp.has_pii_raw_read,
            has_knowledge_recall: !inp.knowledge_calls.is_empty(),
            output_mode,
        },
        inp.validated,
        &field_bindings,
    )?;

    let (dedup_entities, fanout_protected) =
        finalize_match_dedup(select, order_by_exprs, inp, dedup_entities);
    let mut ctes = match_plan.ctes;
    let taken_order = std::mem::take(order_by_exprs);
    finalize_query_ctes(
        query,
        taken_order,
        &mut ctes,
        rewritten_where,
        &dedup_entities,
        match_plan.has_recursive_cte,
    )?;

    let use_duckpgq =
        match_plan.duckpgq_eligible && inp.preferred_backend == AxqlExecutionBackend::DuckpgqCsr;
    let execution_backend = if use_duckpgq {
        AxqlExecutionBackend::DuckpgqCsr
    } else {
        AxqlExecutionBackend::DuckdbCte
    };
    let duckpgq_csr = if use_duckpgq {
        Some(build_csr_for_match_query(
            inp,
            output_mode,
            &field_bindings,
            query,
        )?)
    } else {
        None
    };

    let sql = query.to_string();
    let plan = AxqlCompilePlan {
        compiled_sql: sql.clone(),
        referenced_node_types: match_plan.referenced_node_types,
        referenced_edge_types: match_plan.referenced_edge_types,
        referenced_datasets: match_plan.referenced_relations,
        federated_live_sources: match_plan.federated_live_sources,
        returns_graph: inp.returns_graph,
        dedup_entities,
        knowledge_recall_nodes: recalled_set.len(),
        fanout_protected,
        execution_backend,
        ..AxqlCompilePlan::default()
    };
    Ok(RewrittenAxql {
        sql,
        plan,
        duckpgq_csr,
    })
}

fn prepare_match_dedup_entities(
    select: &mut Select,
    order_by_exprs: &mut [OrderByExpr],
    inp: MatchRewriteInput<'_>,
) -> Result<Vec<String>, AppError> {
    if inp.returns_graph {
        if matches!(select.group_by, GroupByExpr::Expressions(ref g, _) if !g.is_empty())
            || select.having.is_some()
        {
            return Err(bad_axql(
                "SQL_REJECTED",
                "GROUP BY and HAVING are not supported with SELECT GRAPH",
            ));
        }
        replace_projection_with_graph_columns(
            select,
            inp.validated.vertices.len(),
            inp.validated.edges.len(),
        );
        return Ok(Vec::new());
    }
    rewrite_by_entity_aggregations(
        select,
        order_by_exprs,
        &inp.validated.vertex_aliases,
        "__ranked",
    )
}

fn finalize_match_dedup(
    select: &mut Select,
    order_by_exprs: &mut [OrderByExpr],
    inp: MatchRewriteInput<'_>,
    dedup_entities: Vec<String>,
) -> (Vec<String>, bool) {
    let resolved_edges: Vec<EdgeTypeSpec> = inp
        .validated
        .edges
        .iter()
        .map(|h| h.edge_spec.clone())
        .collect();
    let mut dedup_set: BTreeSet<String> = dedup_entities.into_iter().collect();
    if !inp.returns_graph {
        let auto_dedup = apply_symmetric_aggregate_guard(
            select,
            order_by_exprs,
            inp.path_spec,
            &resolved_edges,
            "__ranked",
        );
        dedup_set.extend(auto_dedup);
    }
    let final_entities: Vec<String> = dedup_set.into_iter().collect();
    let unprotected =
        has_unprotected_fanout_agg(select, inp.path_spec, &resolved_edges, "__ranked");
    let fanout_protected = !final_entities.is_empty() && !unprotected;
    (final_entities, fanout_protected)
}

fn build_csr_for_match_query(
    inp: MatchRewriteInput<'_>,
    output_mode: MatchOutputMode,
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
    query: &sqlparser::ast::Query,
) -> Result<DuckpgqCsrPlan, AppError> {
    let outer_ctes = query
        .with
        .as_ref()
        .map_or(&[][..], |w| w.cte_tables.as_slice());
    let mut q_outer = query.clone();
    q_outer.with = None;
    let outer_select_sql = q_outer.to_string();
    build_duckpgq_csr_plan(
        MatchBuildCtx {
            schema_doc: inp.schema_doc,
            catalog: inp.catalog,
            policy: inp.policy,
            reveal_pii: inp.reveal_pii,
            has_pii_raw_read: inp.has_pii_raw_read,
            has_knowledge_recall: !inp.knowledge_calls.is_empty(),
            output_mode,
        },
        inp.validated,
        field_bindings,
        outer_ctes,
        &outer_select_sql,
    )
}

fn replace_projection_with_graph_columns(
    select: &mut Select,
    vertex_count: usize,
    edge_count: usize,
) {
    let mut items = Vec::with_capacity(
        vertex_count
            .saturating_mul(5)
            .saturating_add(edge_count.saturating_mul(3)),
    );
    for v_idx in 0..vertex_count {
        for suffix in ["id", "type_name", "node_key", "title", "alias"] {
            let col = format!("__graph_v{v_idx}__{suffix}");
            items.push(SelectItem::ExprWithAlias {
                expr: Expr::CompoundIdentifier(vec![
                    Ident::with_quote('"', "__ranked"),
                    Ident::with_quote('"', col.clone()),
                ]),
                alias: Ident::with_quote('"', col),
            });
        }
    }
    for e_idx in 0..edge_count {
        for suffix in ["source", "target", "link_type"] {
            let col = format!("__graph_e{e_idx}__{suffix}");
            items.push(SelectItem::ExprWithAlias {
                expr: Expr::CompoundIdentifier(vec![
                    Ident::with_quote('"', "__ranked"),
                    Ident::with_quote('"', col.clone()),
                ]),
                alias: Ident::with_quote('"', col),
            });
        }
    }
    select.projection = items;
}

fn finalize_query_ctes(
    query: &mut sqlparser::ast::Query,
    order_by_exprs: Vec<OrderByExpr>,
    ctes: &mut Vec<Cte>,
    rewritten_where: Option<Expr>,
    dedup_entities: &[String],
    recursive_ctes: bool,
) -> Result<(), AppError> {
    let filtered_cte_name = if let Some(w_expr) = rewritten_where {
        let filtered_sql = format!("SELECT * FROM \"__axql_base\" AS \"__base\" WHERE {w_expr}");
        ctes.push(parse_cte("__axql_filtered", &filtered_sql)?);
        "__axql_filtered"
    } else {
        "__axql_base"
    };

    let SetExpr::Select(ref mut select_box) = *query.body else {
        return Err(bad_axql("SQL_REJECTED", "expected SELECT"));
    };
    let select = select_box.as_mut();

    let final_cte_name = if dedup_entities.is_empty() {
        filtered_cte_name
    } else {
        ctes.push(build_ranked_cte(
            "__axql_ranked",
            filtered_cte_name,
            dedup_entities,
            select,
            "__ranked",
        )?);
        "__axql_ranked"
    };

    select.from = vec![TableWithJoins {
        relation: TableFactor::Table {
            name: ObjectName::from(vec![Ident::with_quote('"', final_cte_name)]),
            alias: Some(TableAlias {
                explicit: true,
                name: Ident::with_quote('"', "__ranked"),
                columns: Vec::new(),
                at: None,
            }),
            args: None,
            with_hints: Vec::new(),
            version: None,
            with_ordinality: false,
            partitions: Vec::new(),
            json_path: None,
            sample: None,
            index_directives: Vec::new(),
            inheritance: None,
        },
        joins: Vec::new(),
    }];

    query.with = Some(With {
        with_token: sqlparser::ast::helpers::attached_token::AttachedToken::empty(),
        recursive: recursive_ctes,
        cte_tables: std::mem::take(ctes),
    });
    restore_order_by_exprs(&mut query.order_by, order_by_exprs);
    Ok(())
}

fn collect_select_aliases(select: &Select) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for item in &select.projection {
        if let SelectItem::ExprWithAlias { alias, .. } = item {
            out.insert(alias.value.to_ascii_lowercase());
        }
    }
    out
}

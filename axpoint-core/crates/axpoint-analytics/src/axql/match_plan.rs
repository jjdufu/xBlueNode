//! `FROM MATCH (a:TypeA)-[:REL]->(b:TypeB)[, (a)-[:REL2]->(c:TypeC)]...` multi-branch ontology
//! graph verifier, `EDGE_TYPE` row/column guard, and hybrid `DuckLake` / `FEDERATED_LIVE` /
//! `ax.nodes` CTE builder (`05-STEP27` §27.2.2 & `02-STEP42` §42.1–§42.2).

use std::collections::{BTreeMap, BTreeSet};

use axpoint_domain::AppError;
use axpoint_domain::guard::PolicyContext;
use axpoint_domain::studio::{
    EdgeTypeSpec, LinkDirection, MappingSpec, NodeTypeSpec, PropertySpec, SchemaDoc,
};
use axpoint_security::lookup_edge_policy;
use sqlparser::ast::Cte;

use crate::axql::fanout_guard::parse_cte;
use crate::axql::object_plan::{
    BUILTIN_NODE_FIELDS, ResolvedMappedSource, ax_edge_property_sql, ax_node_property_sql,
    build_governed_ax_links_subquery, build_governed_mapped_source_cte, escape_ident,
    lookup_node_type, push_unique, resolve_active_mappings,
};
use crate::axql::parser::{MatchPathSpec, bad_axql};
use crate::sql_guard::TenantCatalog;

const BUILTIN_EDGE_FIELDS: &[&str] = &["id", "link_type", "weight", "src_node_id", "dst_node_id"];

/// Resolved field on a `MATCH` vertex or relationship variable.
#[derive(Debug, Clone)]
pub enum MatchFieldBinding {
    /// Built-in node column (`id`, `node_key`, `title`, `type_name`, `updated_at`).
    NodeBuiltin(String),
    /// Declared property on a vertex `NodeTypeSpec`.
    NodeProperty(PropertySpec),
    /// Built-in edge column (`id`, `link_type`, `weight`, `src_node_id`, `dst_node_id`).
    EdgeBuiltin(String),
    /// Declared property on an `EdgeTypeSpec`.
    EdgeProperty(PropertySpec),
}

impl MatchFieldBinding {
    /// Canonical field name exposed on the variable alias.
    #[must_use]
    pub fn canonical_name(&self) -> &str {
        match self {
            Self::NodeBuiltin(n) | Self::EdgeBuiltin(n) => n,
            Self::NodeProperty(p) | Self::EdgeProperty(p) => &p.name,
        }
    }
}

/// Validated directed hop connecting `(left_vertex_idx, right_vertex_idx)` in [`ValidatedMatchPath`].
#[derive(Debug, Clone)]
pub struct ValidatedMatchHop {
    /// Hop index (`0..edges.len()`).
    pub hop_idx: usize,
    /// Left vertex index in `ValidatedMatchPath::vertices`.
    pub left_vertex_idx: usize,
    /// Right vertex index in `ValidatedMatchPath::vertices`.
    pub right_vertex_idx: usize,
    /// Optional edge variable alias (`[r:REL]`).
    pub edge_alias: Option<String>,
    /// Declared hop direction (`Out` = `left -> right`, `In` = `right -> left`).
    pub direction: LinkDirection,
    /// Verified `EdgeTypeSpec` from `SchemaDoc` (or representative spec for wildcard hops).
    pub edge_spec: EdgeTypeSpec,
    /// `true` when the edge type was omitted (`-[*1..k]->`).
    pub edge_type_wildcard: bool,
    /// Minimum path hop count (`1` for fixed single-hop patterns).
    pub min_hops: u32,
    /// Maximum path hop count (`1` for fixed single-hop patterns).
    pub max_hops: u32,
}

/// Validated `FROM MATCH` single-chain or multi-branch pattern metadata.
#[derive(Debug)]
pub struct ValidatedMatchPath {
    /// Unique `(vertex_alias, NodeTypeSpec)` pairs in encounter order.
    pub vertices: Vec<(String, NodeTypeSpec)>,
    /// Validated directed hops across all branches.
    pub edges: Vec<ValidatedMatchHop>,
    /// Set of vertex aliases (eligible for `SUM_BY_ENTITY` / `MATCH_KNOWLEDGE`).
    pub vertex_aliases: BTreeSet<String>,
    /// `true` when `FROM MATCH ANY SHORTEST (...)` was requested.
    pub shortest_path: bool,
}

impl ValidatedMatchPath {
    /// Returns `true` when the pattern requires variable-length recursion or shortest-path semantics.
    #[must_use]
    pub fn requires_variable_path(&self) -> bool {
        self.shortest_path
            || self
                .edges
                .iter()
                .any(|h| h.min_hops != 1 || h.max_hops != 1)
    }
}

/// Output projection mode for [`MatchBuildCtx`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchOutputMode {
    /// Standard tabular `SELECT` projection.
    Tabular,
    /// Dual-modal `SELECT GRAPH` topology + tabular projection (`02-STEP42` §42.1).
    Graph,
}

/// Context passed into [`build_match_base_cte`].
#[derive(Debug, Clone, Copy)]
pub struct MatchBuildCtx<'a> {
    /// Target subgraph `SchemaDoc`.
    pub schema_doc: &'a SchemaDoc,
    /// Tenant `DuckLake` & live connection catalog.
    pub catalog: &'a TenantCatalog,
    /// Optional compiled `AxGuard` policy context.
    pub policy: Option<&'a PolicyContext>,
    /// Whether unmasked PII was explicitly requested by the caller.
    pub reveal_pii: bool,
    /// Whether caller holds global `Permission::PiiRawRead` (or authorized reveal).
    pub has_pii_raw_read: bool,
    /// Whether `MATCH_KNOWLEDGE(...)` recall UUID pushdown is present.
    pub has_knowledge_recall: bool,
    /// Output projection mode (`Tabular` vs `Graph`).
    pub output_mode: MatchOutputMode,
}

/// Output of compiling `FROM MATCH (...)` into CTEs ending with `"__axql_base"`.
#[derive(Debug)]
pub struct MatchCtePlan {
    /// Generated CTEs ending with `"__axql_base"`.
    pub ctes: Vec<Cte>,
    /// Referenced ontology node type names.
    pub referenced_node_types: Vec<String>,
    /// Referenced ontology edge type names.
    pub referenced_edge_types: Vec<String>,
    /// Referenced dataset or `ax.*` relation names.
    pub referenced_relations: Vec<String>,
    /// Referenced `FEDERATED_LIVE` `live.<conn>.<table>` sources (`02-STEP42` §42.1).
    pub federated_live_sources: Vec<String>,
    /// `true` when `ctes` includes a `WITH RECURSIVE` path CTE.
    pub has_recursive_cte: bool,
    /// `true` when the variable-length or shortest-path pattern qualifies for `DuckPGQ` CSR execution.
    pub duckpgq_eligible: bool,
}

/// Controlled `DuckPGQ` CSR execution plan materialized over `AxGuard`-filtered temp tables.
#[derive(Debug, Clone)]
pub struct DuckpgqCsrPlan {
    /// `sql_guard`-validated node projection query (`ax.nodes`) used to populate `__axpgq_nodes`.
    pub guarded_nodes_sql: String,
    /// `sql_guard`-validated edge projection query (`ax.links`) used to populate `__axpgq_edges`.
    pub guarded_edges_sql: String,
    /// `CREATE OR REPLACE PROPERTY GRAPH` DDL referencing temp tables `__axpgq_nodes` & `__axpgq_edges`.
    pub create_pg_sql: String,
    /// `"__axql_base" AS (...)` `GRAPH_TABLE` CTE definition.
    pub base_cte_sql: String,
    /// Final query substituting `"__axql_base"` with `GRAPH_TABLE (...)`.
    pub query_sql: String,
    /// Cleanup statements to drop session temporary graph and staging tables after execution.
    pub cleanup_sqls: Vec<String>,
}

/// Validates all vertices and directed hops of `path` against `schema_doc`.
///
/// # Errors
/// - Returns `AppError::BadRequest` (`AXQL_UNMAPPED_SYMBOL`) if a vertex `NodeTypeSpec` is missing
///   or an alias is duplicated.
/// - Returns `AppError::BadRequest` (`JOIN_PATH_UNGROUNDED`) if any hop lacks a matching `EdgeTypeSpec`.
pub fn validate_match_path(
    schema_doc: &SchemaDoc,
    path: &MatchPathSpec,
) -> Result<ValidatedMatchPath, AppError> {
    let mut seen_aliases = BTreeSet::new();
    let mut vertices = Vec::with_capacity(path.nodes.len());
    let mut vertex_aliases = BTreeSet::new();

    for v in &path.nodes {
        if !seen_aliases.insert(v.alias.to_ascii_lowercase()) {
            return Err(bad_axql(
                "SQL_REJECTED",
                format!("duplicate alias '{}' in FROM MATCH", v.alias),
            ));
        }
        let spec = lookup_node_type(schema_doc, &v.type_name)?.clone();
        vertex_aliases.insert(v.alias.clone());
        vertices.push((v.alias.clone(), spec));
    }

    let mut edges = Vec::with_capacity(path.hops.len());
    for (idx, hop) in path.hops.iter().enumerate() {
        if let Some(ref ea) = hop.edge_alias
            && !seen_aliases.insert(ea.to_ascii_lowercase())
        {
            return Err(bad_axql(
                "SQL_REJECTED",
                format!("duplicate edge alias '{ea}' in FROM MATCH"),
            ));
        }
        let (left_idx, right_idx) = path
            .hop_endpoints
            .get(idx)
            .copied()
            .unwrap_or((idx, idx.saturating_add(1)));
        let Some((_, left_spec)) = vertices.get(left_idx) else {
            return Err(bad_axql("JOIN_PATH_UNGROUNDED", "missing source vertex"));
        };
        let Some((_, right_spec)) = vertices.get(right_idx) else {
            return Err(bad_axql("JOIN_PATH_UNGROUNDED", "missing target vertex"));
        };
        let is_var = hop.min_hops != 1 || hop.max_hops != 1;
        if is_var && hop.edge_alias.is_some() {
            return Err(bad_axql(
                "SQL_REJECTED",
                "edge alias cannot be bound on variable-length MATCH hop",
            ));
        }
        let (expected_src, expected_dst) = match hop.direction {
            LinkDirection::Out => (&left_spec.name, &right_spec.name),
            LinkDirection::In => (&right_spec.name, &left_spec.name),
        };
        let (edge_spec, edge_type_wildcard) = resolve_validated_hop_edge_spec(
            schema_doc,
            hop.edge_type.as_deref(),
            expected_src,
            expected_dst,
            is_var,
        )?;
        edges.push(ValidatedMatchHop {
            hop_idx: idx,
            left_vertex_idx: left_idx,
            right_vertex_idx: right_idx,
            edge_alias: hop.edge_alias.clone(),
            direction: hop.direction,
            edge_spec,
            edge_type_wildcard,
            min_hops: hop.min_hops,
            max_hops: hop.max_hops,
        });
    }

    Ok(ValidatedMatchPath {
        vertices,
        edges,
        vertex_aliases,
        shortest_path: path.shortest_path,
    })
}

fn resolve_validated_hop_edge_spec(
    schema_doc: &SchemaDoc,
    edge_type: Option<&str>,
    expected_src: &str,
    expected_dst: &str,
    is_var: bool,
) -> Result<(EdgeTypeSpec, bool), AppError> {
    if let Some(et_name) = edge_type {
        let exact = schema_doc.edge_types.iter().find(|et| {
            et.name.eq_ignore_ascii_case(et_name)
                && et.src_type_name == expected_src
                && et.dst_type_name == expected_dst
        });
        let found = exact
            .or_else(|| {
                if is_var {
                    schema_doc
                        .edge_types
                        .iter()
                        .find(|et| et.name.eq_ignore_ascii_case(et_name))
                } else {
                    None
                }
            })
            .cloned()
            .ok_or_else(|| {
                bad_axql(
                    "JOIN_PATH_UNGROUNDED",
                    format!(
                        "JOIN_PATH_UNGROUNDED: edge '{et_name}' connecting '{expected_src}' -> '{expected_dst}' is not declared in SchemaDoc"
                    ),
                )
            })?;
        return Ok((found, false));
    }

    let wildcard_spec = schema_doc
        .edge_types
        .iter()
        .find(|et| et.src_type_name == expected_src && et.dst_type_name == expected_dst)
        .or_else(|| {
            schema_doc
                .edge_types
                .iter()
                .find(|et| et.src_type_name == expected_src || et.dst_type_name == expected_dst)
        })
        .or_else(|| schema_doc.edge_types.first())
        .cloned()
        .ok_or_else(|| {
            bad_axql(
                "JOIN_PATH_UNGROUNDED",
                format!(
                    "JOIN_PATH_UNGROUNDED: no edge types declared in SchemaDoc for wildcard hop '{expected_src}' -> '{expected_dst}'"
                ),
            )
        })?;
    Ok((wildcard_spec, true))
}

/// Resolves `(alias, field)` against a validated `MATCH` path.
///
/// # Errors
/// Returns `AppError::BadRequest` (`AXQL_UNMAPPED_SYMBOL`) if `alias` or `field` is unknown.
pub fn resolve_match_qualified_field(
    validated: &ValidatedMatchPath,
    alias: &str,
    field: &str,
) -> Result<(String, MatchFieldBinding), AppError> {
    if let Some((v_alias, v_spec)) = validated
        .vertices
        .iter()
        .find(|(a, _)| a.eq_ignore_ascii_case(alias))
    {
        let lower = field.to_ascii_lowercase();
        if BUILTIN_NODE_FIELDS.contains(&lower.as_str()) {
            return Ok((v_alias.clone(), MatchFieldBinding::NodeBuiltin(lower)));
        }
        if let Some(prop) = v_spec
            .properties
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(field))
        {
            return Ok((
                v_alias.clone(),
                MatchFieldBinding::NodeProperty(prop.clone()),
            ));
        }
        return Err(bad_axql(
            "AXQL_UNMAPPED_SYMBOL",
            format!(
                "AXQL_UNMAPPED_SYMBOL: field '{field}' is not declared on '{}'",
                v_spec.name
            ),
        ));
    }

    if let Some(hop) = validated.edges.iter().find(|h| {
        h.edge_alias
            .as_deref()
            .is_some_and(|a| a.eq_ignore_ascii_case(alias))
    }) && let Some(ref e_alias) = hop.edge_alias
    {
        let lower = field.to_ascii_lowercase();
        if BUILTIN_EDGE_FIELDS.contains(&lower.as_str()) {
            return Ok((e_alias.clone(), MatchFieldBinding::EdgeBuiltin(lower)));
        }
        if let Some(prop) = hop
            .edge_spec
            .properties
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(field))
        {
            return Ok((
                e_alias.clone(),
                MatchFieldBinding::EdgeProperty(prop.clone()),
            ));
        }
        return Err(bad_axql(
            "AXQL_UNMAPPED_SYMBOL",
            format!(
                "AXQL_UNMAPPED_SYMBOL: edge property '{field}' is not declared on '{}'",
                hop.edge_spec.name
            ),
        ));
    }

    Err(bad_axql(
        "AXQL_UNMAPPED_SYMBOL",
        format!("AXQL_UNMAPPED_SYMBOL: unknown alias '{alias}' in MATCH query"),
    ))
}

/// Resolves an unqualified `field` when uniquely declared on exactly one vertex in `validated`.
///
/// # Errors
/// Returns `AppError::BadRequest` (`AXQL_UNMAPPED_SYMBOL`) if `field` is unknown or ambiguous.
pub fn resolve_match_unqualified_field(
    validated: &ValidatedMatchPath,
    field: &str,
) -> Result<(String, MatchFieldBinding), AppError> {
    let mut hits = Vec::new();
    for (v_alias, v_spec) in &validated.vertices {
        if let Some(prop) = v_spec
            .properties
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(field))
        {
            hits.push((
                v_alias.clone(),
                MatchFieldBinding::NodeProperty(prop.clone()),
            ));
        }
    }
    if let [single] = hits.as_slice() {
        return Ok(single.clone());
    }
    Err(bad_axql(
        "AXQL_UNMAPPED_SYMBOL",
        format!(
            "AXQL_UNMAPPED_SYMBOL: unqualified or ambiguous symbol '{field}' in MATCH query; qualify as <alias>.{field}"
        ),
    ))
}

/// Compiles `validated` and its referenced `field_bindings` into CTEs ending with `"__axql_base"`.
///
/// # Errors
/// Returns `AppError::BadRequest` if CTE construction fails.
pub fn build_match_base_cte(
    ctx: MatchBuildCtx<'_>,
    validated: &ValidatedMatchPath,
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
) -> Result<MatchCtePlan, AppError> {
    if validated.requires_variable_path() {
        return build_variable_path_ax_nodes_cte(ctx, validated, field_bindings);
    }
    if !ctx.has_knowledge_recall
        && let Some(mapped) = try_build_mapped_or_hybrid_match_cte(ctx, validated, field_bindings)?
    {
        return Ok(mapped);
    }
    build_ax_nodes_match_cte(ctx, validated, field_bindings)
}

enum VertexBacking<'a> {
    Mapped {
        map: &'a MappingSpec,
        source: ResolvedMappedSource,
        cte_name: String,
    },
    AxNodes,
}

fn resolve_hybrid_vertex_backings<'a>(
    ctx: MatchBuildCtx<'a>,
    validated: &ValidatedMatchPath,
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
) -> Option<Vec<VertexBacking<'a>>> {
    let mut backings: Vec<VertexBacking<'a>> = Vec::with_capacity(validated.vertices.len());
    let mut any_mapped = false;
    for (v_idx, (_, v_spec)) in validated.vertices.iter().enumerate() {
        let active = resolve_active_mappings(ctx.schema_doc, ctx.catalog, &v_spec.name);
        if let Some((m, src)) = active.first() {
            any_mapped = true;
            backings.push(VertexBacking::Mapped {
                map: m,
                source: src.clone(),
                cte_name: format!("__axql_vsrc_{v_idx}"),
            });
        } else {
            backings.push(VertexBacking::AxNodes);
        }
    }
    if !any_mapped {
        return None;
    }

    for hop in &validated.edges {
        let both_ax_nodes = matches!(
            (
                backings.get(hop.left_vertex_idx),
                backings.get(hop.right_vertex_idx)
            ),
            (Some(VertexBacking::AxNodes), Some(VertexBacking::AxNodes))
        );
        if !both_ax_nodes {
            if let Some(ref ea) = hop.edge_alias
                && field_bindings
                    .keys()
                    .any(|(a, _)| a.eq_ignore_ascii_case(ea))
            {
                return None;
            }
            let has_non_false_edge_filter = ctx.policy.is_some_and(|pol| {
                !pol.bypass_row_policies
                    && lookup_edge_policy(pol, &hop.edge_spec.name)
                        .and_then(|ep| ep.duckdb_row_filter.as_deref())
                        .is_some_and(|f| !f.trim().eq_ignore_ascii_case("FALSE"))
            });
            if has_non_false_edge_filter {
                return None;
            }
        }
    }
    Some(backings)
}

struct HybridJoinState {
    joins: Vec<String>,
    wheres: Vec<String>,
    ref_edges: Vec<String>,
    ref_rels: Vec<String>,
}

fn build_hybrid_hop_joins(
    ctx: MatchBuildCtx<'_>,
    validated: &ValidatedMatchPath,
    backings: &[VertexBacking<'_>],
    state: &mut HybridJoinState,
) -> Result<bool, AppError> {
    let join_order = order_connected_match_hops(validated.vertices.len(), &validated.edges)?;
    let mut bound_vertices = BTreeSet::from([0_usize]);

    for hop_idx in join_order {
        let Some(hop) = validated.edges.get(hop_idx) else {
            return Ok(false);
        };
        push_unique(&mut state.ref_edges, &hop.edge_spec.name);
        let (Some(left_b), Some(right_b)) = (
            backings.get(hop.left_vertex_idx),
            backings.get(hop.right_vertex_idx),
        ) else {
            return Ok(false);
        };

        let left_bound = bound_vertices.contains(&hop.left_vertex_idx);
        let right_bound = bound_vertices.contains(&hop.right_vertex_idx);

        if matches!(
            (left_b, right_b),
            (VertexBacking::AxNodes, VertexBacking::AxNodes)
        ) {
            push_unique(&mut state.ref_rels, "ax.links");
            append_ax_links_hop_join(
                hop,
                ctx.policy,
                left_bound,
                right_bound,
                &mut bound_vertices,
                &mut state.joins,
                &mut state.wheres,
            )?;
            continue;
        }

        if ctx.policy.is_some_and(|pol| {
            !pol.bypass_row_policies
                && lookup_edge_policy(pol, &hop.edge_spec.name)
                    .and_then(|ep| ep.duckdb_row_filter.as_deref())
                    .is_some_and(|f| f.trim().eq_ignore_ascii_case("FALSE"))
        }) {
            state.wheres.push(String::from("FALSE"));
        }

        let (Some((_, left_spec)), Some((_, right_spec))) = (
            validated.vertices.get(hop.left_vertex_idx),
            validated.vertices.get(hop.right_vertex_idx),
        ) else {
            return Ok(false);
        };
        let Some((left_key_expr, right_key_expr)) = resolve_hybrid_hop_join_exprs(&HybridHopCtx {
            left_idx: hop.left_vertex_idx,
            left_backing: left_b,
            left_type_name: &left_spec.name,
            right_idx: hop.right_vertex_idx,
            right_backing: right_b,
            right_type_name: &right_spec.name,
            direction: hop.direction,
            edge_name: &hop.edge_spec.name,
        }) else {
            return Ok(false);
        };

        match (left_bound, right_bound) {
            (true, false) => {
                let target_rel = vertex_from_relation_sql(right_b);
                let r_idx = hop.right_vertex_idx;
                state.joins.push(format!(
                    " INNER JOIN {target_rel} AS \"__v{r_idx}\" ON {left_key_expr} = {right_key_expr}"
                ));
                bound_vertices.insert(r_idx);
            }
            (false, true) => {
                let target_rel = vertex_from_relation_sql(left_b);
                let l_idx = hop.left_vertex_idx;
                state.joins.push(format!(
                    " INNER JOIN {target_rel} AS \"__v{l_idx}\" ON {left_key_expr} = {right_key_expr}"
                ));
                bound_vertices.insert(l_idx);
            }
            (true, true) => state
                .wheres
                .push(format!("{left_key_expr} = {right_key_expr}")),
            (false, false) => return Ok(false),
        }
    }
    Ok(true)
}

fn try_build_mapped_or_hybrid_match_cte(
    ctx: MatchBuildCtx<'_>,
    validated: &ValidatedMatchPath,
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
) -> Result<Option<MatchCtePlan>, AppError> {
    let Some(backings) = resolve_hybrid_vertex_backings(ctx, validated, field_bindings) else {
        return Ok(None);
    };

    let mut ctes = Vec::new();
    let mut ref_nodes = Vec::new();
    let mut fed_sources = Vec::new();
    let mut select_cols = Vec::new();
    let mut jstate = HybridJoinState {
        joins: Vec::with_capacity(validated.edges.len()),
        wheres: Vec::new(),
        ref_edges: Vec::new(),
        ref_rels: Vec::new(),
    };

    for (v_idx, (v_alias, v_spec)) in validated.vertices.iter().enumerate() {
        push_unique(&mut ref_nodes, &v_spec.name);
        let esc_v_alias = escape_ident(v_alias);
        match backings.get(v_idx) {
            Some(VertexBacking::Mapped {
                map,
                source,
                cte_name,
            }) => {
                ctes.push(build_governed_mapped_source_cte(
                    cte_name,
                    map,
                    source,
                    Some(v_spec),
                    ctx.policy,
                    ctx.reveal_pii,
                    ctx.has_pii_raw_read,
                )?);
                push_unique(&mut jstate.ref_rels, source.relation_label());
                if let Some(live_ref) = source.live_canonical_ref() {
                    push_unique(&mut fed_sources, live_ref);
                }
                select_cols.push(format!(
                    "CAST(\"__v{v_idx}\".\"{}\" AS VARCHAR) AS \"{esc_v_alias}____entity_id\"",
                    escape_ident(&map.key_column)
                ));
            }
            Some(VertexBacking::AxNodes) => {
                push_unique(&mut jstate.ref_rels, "ax.nodes");
                select_cols.push(format!(
                    "\"__v{v_idx}\".\"id\" AS \"{esc_v_alias}____entity_id\""
                ));
                jstate.wheres.push(format!(
                    "\"__v{v_idx}\".\"type_name\" = '{}'",
                    v_spec.name.replace('\'', "''")
                ));
            }
            None => return Ok(None),
        }
    }

    if !build_hybrid_hop_joins(ctx, validated, &backings, &mut jstate)?
        || !append_hybrid_match_projections(
            ctx,
            validated,
            &backings,
            field_bindings,
            &mut select_cols,
        )
    {
        return Ok(None);
    }
    if ctx.output_mode == MatchOutputMode::Graph
        && !append_hybrid_graph_projections(validated, &backings, &mut select_cols)
    {
        return Ok(None);
    }

    let Some(first_b) = backings.first() else {
        return Ok(None);
    };
    let where_sql = if jstate.wheres.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", jstate.wheres.join(" AND "))
    };
    let base_sql = format!(
        "SELECT {} FROM {} AS \"__v0\"{}{}",
        select_cols.join(", "),
        vertex_from_relation_sql(first_b),
        jstate.joins.join(""),
        where_sql
    );
    ctes.push(parse_cte("__axql_base", &base_sql)?);

    Ok(Some(MatchCtePlan {
        ctes,
        referenced_node_types: ref_nodes,
        referenced_edge_types: jstate.ref_edges,
        referenced_relations: jstate.ref_rels,
        federated_live_sources: fed_sources,
        has_recursive_cte: false,
        duckpgq_eligible: false,
    }))
}

fn vertex_from_relation_sql(backing: &VertexBacking<'_>) -> String {
    match backing {
        VertexBacking::Mapped { cte_name, .. } => format!("\"{}\"", escape_ident(cte_name)),
        VertexBacking::AxNodes => String::from("ax.nodes"),
    }
}

struct HybridHopCtx<'a> {
    left_idx: usize,
    left_backing: &'a VertexBacking<'a>,
    left_type_name: &'a str,
    right_idx: usize,
    right_backing: &'a VertexBacking<'a>,
    right_type_name: &'a str,
    direction: LinkDirection,
    edge_name: &'a str,
}

fn resolve_hybrid_hop_join_exprs(hop: &HybridHopCtx<'_>) -> Option<(String, String)> {
    let inv_dir = match hop.direction {
        LinkDirection::Out => LinkDirection::In,
        LinkDirection::In => LinkDirection::Out,
    };
    match (hop.left_backing, hop.right_backing) {
        (VertexBacking::Mapped { map: left_m, .. }, VertexBacking::Mapped { map: right_m, .. }) => {
            if let Some(link) = left_m.links.iter().find(|l| {
                l.link_type.eq_ignore_ascii_case(hop.edge_name)
                    && l.target_type.eq_ignore_ascii_case(&right_m.node_type)
                    && l.direction == hop.direction
            }) {
                return Some((
                    format!(
                        "CAST(\"__v{}\".\"{}\" AS VARCHAR)",
                        hop.left_idx,
                        escape_ident(&link.target_key_column)
                    ),
                    format!(
                        "CAST(\"__v{}\".\"{}\" AS VARCHAR)",
                        hop.right_idx,
                        escape_ident(&right_m.key_column)
                    ),
                ));
            }
            if let Some(link) = right_m.links.iter().find(|l| {
                l.link_type.eq_ignore_ascii_case(hop.edge_name)
                    && l.target_type.eq_ignore_ascii_case(&left_m.node_type)
                    && l.direction == inv_dir
            }) {
                return Some((
                    format!(
                        "CAST(\"__v{}\".\"{}\" AS VARCHAR)",
                        hop.left_idx,
                        escape_ident(&left_m.key_column)
                    ),
                    format!(
                        "CAST(\"__v{}\".\"{}\" AS VARCHAR)",
                        hop.right_idx,
                        escape_ident(&link.target_key_column)
                    ),
                ));
            }
            None
        }
        (VertexBacking::Mapped { map: left_m, .. }, VertexBacking::AxNodes) => {
            let link = left_m.links.iter().find(|l| {
                l.link_type.eq_ignore_ascii_case(hop.edge_name)
                    && l.target_type.eq_ignore_ascii_case(hop.right_type_name)
                    && l.direction == hop.direction
            })?;
            Some((
                format!(
                    "CAST(\"__v{}\".\"{}\" AS VARCHAR)",
                    hop.left_idx,
                    escape_ident(&link.target_key_column)
                ),
                format!("CAST(\"__v{}\".\"node_key\" AS VARCHAR)", hop.right_idx),
            ))
        }
        (VertexBacking::AxNodes, VertexBacking::Mapped { map: right_m, .. }) => {
            let link = right_m.links.iter().find(|l| {
                l.link_type.eq_ignore_ascii_case(hop.edge_name)
                    && l.target_type.eq_ignore_ascii_case(hop.left_type_name)
                    && l.direction == inv_dir
            })?;
            Some((
                format!("CAST(\"__v{}\".\"node_key\" AS VARCHAR)", hop.left_idx),
                format!(
                    "CAST(\"__v{}\".\"{}\" AS VARCHAR)",
                    hop.right_idx,
                    escape_ident(&link.target_key_column)
                ),
            ))
        }
        (VertexBacking::AxNodes, VertexBacking::AxNodes) => None,
    }
}

fn mapped_vertex_title_expr(v_idx: usize, map: &MappingSpec) -> String {
    if let Some(col) = map
        .title
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        && !col.contains('{')
    {
        format!("CAST(\"__v{v_idx}\".\"{}\" AS VARCHAR)", escape_ident(col))
    } else {
        format!(
            "CAST(\"__v{v_idx}\".\"{}\" AS VARCHAR)",
            escape_ident(&map.key_column)
        )
    }
}

fn vertex_graph_id_expr(
    v_idx: usize,
    v_spec: &NodeTypeSpec,
    backing: &VertexBacking<'_>,
) -> String {
    match backing {
        VertexBacking::Mapped { map, .. } => format!(
            "CONCAT('{}:', CAST(\"__v{v_idx}\".\"{}\" AS VARCHAR))",
            v_spec.name.replace('\'', "''"),
            escape_ident(&map.key_column)
        ),
        VertexBacking::AxNodes => format!("CAST(\"__v{v_idx}\".\"id\" AS VARCHAR)"),
    }
}

fn append_hybrid_match_projections(
    ctx: MatchBuildCtx<'_>,
    validated: &ValidatedMatchPath,
    backings: &[VertexBacking<'_>],
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
    select_cols: &mut Vec<String>,
) -> bool {
    for ((alias, field_key), binding) in field_bindings {
        let esc_alias = escape_ident(alias);
        let esc_field = escape_ident(field_key);
        if let Some(v_idx) = validated.vertices.iter().position(|(a, _)| a == alias) {
            let (Some(backing), Some((_, v_spec))) =
                (backings.get(v_idx), validated.vertices.get(v_idx))
            else {
                return false;
            };
            let sql_expr = match backing {
                VertexBacking::Mapped { map, .. } => match binding {
                    MatchFieldBinding::NodeBuiltin(b) => match b.as_str() {
                        "id" | "node_key" => format!(
                            "CAST(\"__v{v_idx}\".\"{}\" AS VARCHAR)",
                            escape_ident(&map.key_column)
                        ),
                        "title" => mapped_vertex_title_expr(v_idx, map),
                        "type_name" => format!("'{}'", v_spec.name.replace('\'', "''")),
                        "updated_at" => match map.metric_time_column.as_deref() {
                            Some(tc) if !tc.trim().is_empty() => format!(
                                "TRY_CAST(\"__v{v_idx}\".\"{}\" AS TIMESTAMPTZ)",
                                escape_ident(tc.trim())
                            ),
                            _ => String::from("CURRENT_TIMESTAMP"),
                        },
                        _ => return false,
                    },
                    MatchFieldBinding::NodeProperty(prop_spec) => {
                        let Some(col) = map
                            .attributes
                            .get(&prop_spec.name)
                            .or_else(|| map.metrics.get(&prop_spec.name))
                            .or_else(|| {
                                map.attributes
                                    .iter()
                                    .chain(map.metrics.iter())
                                    .find(|(k, _)| k.eq_ignore_ascii_case(&prop_spec.name))
                                    .map(|(_, v)| v)
                            })
                        else {
                            return false;
                        };
                        format!("\"__v{v_idx}\".\"{}\"", escape_ident(col))
                    }
                    _ => return false,
                },
                VertexBacking::AxNodes => {
                    let tbl = format!("__v{v_idx}");
                    match binding {
                        MatchFieldBinding::NodeBuiltin(b) => {
                            format!("\"{tbl}\".\"{}\"", escape_ident(b))
                        }
                        MatchFieldBinding::NodeProperty(prop_spec) => ax_node_property_sql(
                            &tbl,
                            &v_spec.name,
                            prop_spec,
                            ctx.policy,
                            ctx.reveal_pii,
                            ctx.has_pii_raw_read,
                        ),
                        _ => return false,
                    }
                }
            };
            select_cols.push(format!("{sql_expr} AS \"{esc_alias}__{esc_field}\""));
        } else if let Some(hop) = validated
            .edges
            .iter()
            .find(|h| h.edge_alias.as_deref() == Some(alias.as_str()))
        {
            if !matches!(
                (
                    backings.get(hop.left_vertex_idx),
                    backings.get(hop.right_vertex_idx)
                ),
                (Some(VertexBacking::AxNodes), Some(VertexBacking::AxNodes))
            ) {
                return false;
            }
            let tbl = format!("__e{}", hop.hop_idx);
            let expr = match binding {
                MatchFieldBinding::EdgeBuiltin(b) => {
                    format!("\"{tbl}\".\"{}\"", escape_ident(b))
                }
                MatchFieldBinding::EdgeProperty(prop_spec) => ax_edge_property_sql(
                    &tbl,
                    &hop.edge_spec,
                    prop_spec,
                    ctx.policy,
                    ctx.reveal_pii,
                    ctx.has_pii_raw_read,
                ),
                _ => return false,
            };
            select_cols.push(format!("{expr} AS \"{esc_alias}__{esc_field}\""));
        } else {
            return false;
        }
    }
    true
}

fn append_hybrid_graph_projections(
    validated: &ValidatedMatchPath,
    backings: &[VertexBacking<'_>],
    select_cols: &mut Vec<String>,
) -> bool {
    for (v_idx, (v_alias, v_spec)) in validated.vertices.iter().enumerate() {
        let Some(backing) = backings.get(v_idx) else {
            return false;
        };
        let id_expr = vertex_graph_id_expr(v_idx, v_spec, backing);
        let (type_expr, key_expr, title_expr) = match backing {
            VertexBacking::Mapped { map, .. } => (
                format!("'{}'", v_spec.name.replace('\'', "''")),
                format!(
                    "CAST(\"__v{v_idx}\".\"{}\" AS VARCHAR)",
                    escape_ident(&map.key_column)
                ),
                mapped_vertex_title_expr(v_idx, map),
            ),
            VertexBacking::AxNodes => (
                format!("CAST(\"__v{v_idx}\".\"type_name\" AS VARCHAR)"),
                format!("CAST(\"__v{v_idx}\".\"node_key\" AS VARCHAR)"),
                format!("CAST(\"__v{v_idx}\".\"title\" AS VARCHAR)"),
            ),
        };
        let alias_expr = format!("'{}'", v_alias.replace('\'', "''"));
        select_cols.push(format!("{id_expr} AS \"__graph_v{v_idx}__id\""));
        select_cols.push(format!("{type_expr} AS \"__graph_v{v_idx}__type_name\""));
        select_cols.push(format!("{key_expr} AS \"__graph_v{v_idx}__node_key\""));
        select_cols.push(format!("{title_expr} AS \"__graph_v{v_idx}__title\""));
        select_cols.push(format!("{alias_expr} AS \"__graph_v{v_idx}__alias\""));
    }

    for hop in &validated.edges {
        let h_idx = hop.hop_idx;
        let both_ax = matches!(
            (
                backings.get(hop.left_vertex_idx),
                backings.get(hop.right_vertex_idx)
            ),
            (Some(VertexBacking::AxNodes), Some(VertexBacking::AxNodes))
        );
        if both_ax {
            select_cols.push(format!(
                "CAST(\"__e{h_idx}\".\"src_node_id\" AS VARCHAR) AS \"__graph_e{h_idx}__source\""
            ));
            select_cols.push(format!(
                "CAST(\"__e{h_idx}\".\"dst_node_id\" AS VARCHAR) AS \"__graph_e{h_idx}__target\""
            ));
            select_cols.push(format!(
                "CAST(\"__e{h_idx}\".\"link_type\" AS VARCHAR) AS \"__graph_e{h_idx}__link_type\""
            ));
        } else {
            let (src_idx, dst_idx) = match hop.direction {
                LinkDirection::Out => (hop.left_vertex_idx, hop.right_vertex_idx),
                LinkDirection::In => (hop.right_vertex_idx, hop.left_vertex_idx),
            };
            let (Some(src_b), Some((_, src_spec)), Some(dst_b), Some((_, dst_spec))) = (
                backings.get(src_idx),
                validated.vertices.get(src_idx),
                backings.get(dst_idx),
                validated.vertices.get(dst_idx),
            ) else {
                return false;
            };
            let src_expr = vertex_graph_id_expr(src_idx, src_spec, src_b);
            let dst_expr = vertex_graph_id_expr(dst_idx, dst_spec, dst_b);
            let lt_expr = format!("'{}'", hop.edge_spec.name.replace('\'', "''"));
            select_cols.push(format!("{src_expr} AS \"__graph_e{h_idx}__source\""));
            select_cols.push(format!("{dst_expr} AS \"__graph_e{h_idx}__target\""));
            select_cols.push(format!("{lt_expr} AS \"__graph_e{h_idx}__link_type\""));
        }
    }
    true
}

fn order_connected_match_hops(
    vertex_count: usize,
    edges: &[ValidatedMatchHop],
) -> Result<Vec<usize>, AppError> {
    if edges.is_empty() {
        return Ok(Vec::new());
    }
    let mut bound = BTreeSet::from([0_usize]);
    let mut remaining: Vec<usize> = (0..edges.len()).collect();
    let mut ordered = Vec::with_capacity(edges.len());

    while !remaining.is_empty() {
        let next_pos = remaining.iter().position(|&hop_idx| {
            edges.get(hop_idx).is_some_and(|h| {
                bound.contains(&h.left_vertex_idx) || bound.contains(&h.right_vertex_idx)
            })
        });
        let Some(pos) = next_pos else {
            return Err(bad_axql(
                "JOIN_PATH_UNGROUNDED",
                "JOIN_PATH_UNGROUNDED: disconnected graph branches in FROM MATCH are forbidden",
            ));
        };
        let hop_idx = remaining.remove(pos);
        if let Some(h) = edges.get(hop_idx) {
            bound.insert(h.left_vertex_idx);
            bound.insert(h.right_vertex_idx);
        }
        ordered.push(hop_idx);
    }

    if bound.len() < vertex_count {
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            "JOIN_PATH_UNGROUNDED: disconnected vertex in FROM MATCH pattern",
        ));
    }
    Ok(ordered)
}

fn append_ax_links_hop_join(
    hop: &ValidatedMatchHop,
    policy: Option<&PolicyContext>,
    left_bound: bool,
    right_bound: bool,
    bound_vertices: &mut BTreeSet<usize>,
    joins: &mut Vec<String>,
    wheres: &mut Vec<String>,
) -> Result<(), AppError> {
    let h_idx = hop.hop_idx;
    let l_idx = hop.left_vertex_idx;
    let r_idx = hop.right_vertex_idx;
    let (left_fk, right_fk) = match hop.direction {
        LinkDirection::Out => ("src_node_id", "dst_node_id"),
        LinkDirection::In => ("dst_node_id", "src_node_id"),
    };
    let links_rel = build_governed_ax_links_subquery(&hop.edge_spec.name, policy);

    match (left_bound, right_bound) {
        (true, false) => {
            joins.push(format!(
                " INNER JOIN {links_rel} AS \"__e{h_idx}\" ON \"__e{h_idx}\".\"{left_fk}\" = \"__v{l_idx}\".\"id\" \
                 INNER JOIN ax.nodes AS \"__v{r_idx}\" ON \"__v{r_idx}\".\"id\" = \"__e{h_idx}\".\"{right_fk}\""
            ));
            bound_vertices.insert(r_idx);
        }
        (false, true) => {
            joins.push(format!(
                " INNER JOIN {links_rel} AS \"__e{h_idx}\" ON \"__e{h_idx}\".\"{right_fk}\" = \"__v{r_idx}\".\"id\" \
                 INNER JOIN ax.nodes AS \"__v{l_idx}\" ON \"__v{l_idx}\".\"id\" = \"__e{h_idx}\".\"{left_fk}\""
            ));
            bound_vertices.insert(l_idx);
        }
        (true, true) => {
            joins.push(format!(
                " INNER JOIN {links_rel} AS \"__e{h_idx}\" ON \"__e{h_idx}\".\"{left_fk}\" = \"__v{l_idx}\".\"id\" \
                 AND \"__e{h_idx}\".\"{right_fk}\" = \"__v{r_idx}\".\"id\""
            ));
        }
        (false, false) => {
            return Err(bad_axql(
                "JOIN_PATH_UNGROUNDED",
                "JOIN_PATH_UNGROUNDED: disconnected hop in FROM MATCH",
            ));
        }
    }
    wheres.push(format!(
        "\"__e{h_idx}\".\"link_type\" = '{}'",
        hop.edge_spec.name.replace('\'', "''")
    ));
    Ok(())
}

fn build_ax_nodes_match_cte(
    ctx: MatchBuildCtx<'_>,
    validated: &ValidatedMatchPath,
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
) -> Result<MatchCtePlan, AppError> {
    let mut select_cols = Vec::new();
    let mut joins = Vec::new();
    let mut wheres = Vec::new();
    let mut ref_nodes = Vec::new();
    let mut ref_edges = Vec::new();

    for (idx, (v_alias, v_spec)) in validated.vertices.iter().enumerate() {
        let esc_v_alias = escape_ident(v_alias);
        push_unique(&mut ref_nodes, &v_spec.name);
        select_cols.push(format!(
            "\"__v{idx}\".\"id\" AS \"{esc_v_alias}____entity_id\""
        ));
        wheres.push(format!(
            "\"__v{idx}\".\"type_name\" = '{}'",
            v_spec.name.replace('\'', "''")
        ));
    }

    let join_order = order_connected_match_hops(validated.vertices.len(), &validated.edges)?;
    let mut bound_vertices = BTreeSet::from([0_usize]);
    for hop_idx in join_order {
        let Some(hop) = validated.edges.get(hop_idx) else {
            return Err(bad_axql(
                "JOIN_PATH_UNGROUNDED",
                "missing hop in FROM MATCH",
            ));
        };
        push_unique(&mut ref_edges, &hop.edge_spec.name);
        let left_bound = bound_vertices.contains(&hop.left_vertex_idx);
        let right_bound = bound_vertices.contains(&hop.right_vertex_idx);
        append_ax_links_hop_join(
            hop,
            ctx.policy,
            left_bound,
            right_bound,
            &mut bound_vertices,
            &mut joins,
            &mut wheres,
        )?;
    }

    append_ax_nodes_field_projections(ctx, validated, field_bindings, &mut select_cols);
    if ctx.output_mode == MatchOutputMode::Graph {
        append_ax_nodes_graph_projections(validated, &mut select_cols);
    }

    let sql = format!(
        "SELECT {} FROM ax.nodes AS \"__v0\"{} WHERE {}",
        select_cols.join(", "),
        joins.join(""),
        wheres.join(" AND ")
    );
    Ok(MatchCtePlan {
        ctes: vec![parse_cte("__axql_base", &sql)?],
        referenced_node_types: ref_nodes,
        referenced_edge_types: ref_edges,
        referenced_relations: vec![String::from("ax.nodes"), String::from("ax.links")],
        federated_live_sources: Vec::new(),
        has_recursive_cte: false,
        duckpgq_eligible: false,
    })
}

fn build_governed_wildcard_ax_links_subquery(
    schema_doc: &SchemaDoc,
    policy: Option<&PolicyContext>,
) -> String {
    let Some(pol) = policy.filter(|p| !p.bypass_row_policies) else {
        return String::from("ax.links");
    };
    let mut branches = Vec::with_capacity(schema_doc.edge_types.len());
    let mut any_edge_policy = false;
    for et in &schema_doc.edge_types {
        let lt_lit = et.name.replace('\'', "''");
        let pred = lookup_edge_policy(pol, &et.name)
            .and_then(|ep| ep.duckdb_row_filter.as_deref())
            .map(str::trim)
            .filter(|f| !f.is_empty());
        match pred {
            Some(filter) => {
                any_edge_policy = true;
                branches.push(format!("(\"link_type\" = '{lt_lit}' AND ({filter}))"));
            }
            None => {
                branches.push(format!("(\"link_type\" = '{lt_lit}')"));
            }
        }
    }
    if branches.is_empty() || !any_edge_policy {
        return String::from("ax.links");
    }
    format!("(SELECT * FROM ax.links WHERE {})", branches.join(" OR "))
}

struct VariablePathSqlParts {
    links_rel: String,
    edge_type_filter: String,
    src_fk: &'static str,
    dst_fk: &'static str,
    start_type: String,
    end_type: String,
}

fn build_var_path_recursive_sql(hop: &ValidatedMatchHop, parts: &VariablePathSqlParts) -> String {
    let base_branch = if hop.min_hops == 0 {
        format!(
            "SELECT \"__start\".\"id\" AS \"start_id\", \"__start\".\"id\" AS \"end_id\", \
             0 AS \"hop_depth\", \
             CONCAT('/', CAST(\"__start\".\"id\" AS VARCHAR), '/') AS \"visited_path\" \
             FROM ax.nodes AS \"__start\" \
             WHERE \"__start\".\"type_name\" = '{}'",
            parts.start_type
        )
    } else {
        format!(
            "SELECT \"__start\".\"id\" AS \"start_id\", \"__e\".\"{}\" AS \"end_id\", \
             1 AS \"hop_depth\", \
             CONCAT('/', CAST(\"__start\".\"id\" AS VARCHAR), '/', CAST(\"__e\".\"{}\" AS VARCHAR), '/') AS \"visited_path\" \
             FROM ax.nodes AS \"__start\" \
             INNER JOIN {} AS \"__e\" ON \"__e\".\"{}\" = \"__start\".\"id\"{} \
             INNER JOIN ax.nodes AS \"__mid_n\" ON \"__mid_n\".\"id\" = \"__e\".\"{}\" \
             WHERE \"__start\".\"type_name\" = '{}'",
            parts.dst_fk,
            parts.dst_fk,
            parts.links_rel,
            parts.src_fk,
            parts.edge_type_filter,
            parts.dst_fk,
            parts.start_type,
        )
    };
    let start_depth = u32::from(hop.min_hops != 0);
    if hop.max_hops <= start_depth {
        return base_branch;
    }
    format!(
        "{base_branch} UNION ALL \
         SELECT \"__p\".\"start_id\", \"__e\".\"{}\" AS \"end_id\", \
         \"__p\".\"hop_depth\" + 1 AS \"hop_depth\", \
         CONCAT(\"__p\".\"visited_path\", CAST(\"__e\".\"{}\" AS VARCHAR), '/') AS \"visited_path\" \
         FROM \"__axql_path\" AS \"__p\" \
         INNER JOIN {} AS \"__e\" ON \"__e\".\"{}\" = \"__p\".\"end_id\"{} \
         INNER JOIN ax.nodes AS \"__mid_n\" ON \"__mid_n\".\"id\" = \"__e\".\"{}\" \
         WHERE \"__p\".\"hop_depth\" < {} \
         AND STRPOS(\"__p\".\"visited_path\", CONCAT('/', CAST(\"__e\".\"{}\" AS VARCHAR), '/')) = 0",
        parts.dst_fk,
        parts.dst_fk,
        parts.links_rel,
        parts.src_fk,
        parts.edge_type_filter,
        parts.dst_fk,
        hop.max_hops,
        parts.dst_fk,
    )
}

fn build_variable_path_ax_nodes_cte(
    ctx: MatchBuildCtx<'_>,
    validated: &ValidatedMatchPath,
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
) -> Result<MatchCtePlan, AppError> {
    if validated.edges.len() != 1 {
        return Err(bad_axql(
            "SQL_REJECTED",
            "variable-length or ANY SHORTEST MATCH requires a single edge traversal pattern",
        ));
    }
    let Some(hop) = validated.edges.first() else {
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            "missing hop in variable-length MATCH",
        ));
    };
    let (Some((left_alias, left_spec)), Some((right_alias, right_spec))) = (
        validated.vertices.get(hop.left_vertex_idx),
        validated.vertices.get(hop.right_vertex_idx),
    ) else {
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            "missing endpoints in variable-length MATCH",
        ));
    };
    let (src_fk, dst_fk) = match hop.direction {
        LinkDirection::Out => ("src_node_id", "dst_node_id"),
        LinkDirection::In => ("dst_node_id", "src_node_id"),
    };
    let parts = VariablePathSqlParts {
        links_rel: if hop.edge_type_wildcard {
            build_governed_wildcard_ax_links_subquery(ctx.schema_doc, ctx.policy)
        } else {
            build_governed_ax_links_subquery(&hop.edge_spec.name, ctx.policy)
        },
        edge_type_filter: if hop.edge_type_wildcard {
            String::new()
        } else {
            format!(
                " AND \"__e\".\"link_type\" = '{}'",
                hop.edge_spec.name.replace('\'', "''")
            )
        },
        src_fk,
        dst_fk,
        start_type: left_spec.name.replace('\'', "''"),
        end_type: right_spec.name.replace('\'', "''"),
    };
    assemble_var_path_plan(&VarPathAssembleCtx {
        ctx,
        validated,
        hop,
        left_alias,
        left_type: &left_spec.name,
        right_alias,
        right_type: &right_spec.name,
        field_bindings,
        parts: &parts,
    })
}

struct VarPathAssembleCtx<'a> {
    ctx: MatchBuildCtx<'a>,
    validated: &'a ValidatedMatchPath,
    hop: &'a ValidatedMatchHop,
    left_alias: &'a str,
    left_type: &'a str,
    right_alias: &'a str,
    right_type: &'a str,
    field_bindings: &'a BTreeMap<(String, String), MatchFieldBinding>,
    parts: &'a VariablePathSqlParts,
}

fn assemble_var_path_plan(v: &VarPathAssembleCtx<'_>) -> Result<MatchCtePlan, AppError> {
    let path_sql = build_var_path_recursive_sql(v.hop, v.parts);
    let l_idx = v.hop.left_vertex_idx;
    let r_idx = v.hop.right_vertex_idx;
    let mut select_cols = vec![
        format!(
            "\"__v{l_idx}\".\"id\" AS \"{}____entity_id\"",
            escape_ident(v.left_alias)
        ),
        format!(
            "\"__v{r_idx}\".\"id\" AS \"{}____entity_id\"",
            escape_ident(v.right_alias)
        ),
    ];
    append_ax_nodes_field_projections(v.ctx, v.validated, v.field_bindings, &mut select_cols);
    if v.ctx.output_mode == MatchOutputMode::Graph {
        append_ax_nodes_graph_projections(v.validated, &mut select_cols);
    }
    let qualify_sql = if v.validated.shortest_path {
        format!(
            " QUALIFY ROW_NUMBER() OVER (PARTITION BY \"__v{l_idx}\".\"id\", \"__v{r_idx}\".\"id\" \
             ORDER BY \"__p\".\"hop_depth\" ASC) = 1"
        )
    } else {
        String::new()
    };
    let base_sql = format!(
        "SELECT {} FROM \"__axql_path\" AS \"__p\" \
         INNER JOIN ax.nodes AS \"__v{l_idx}\" ON \"__v{l_idx}\".\"id\" = \"__p\".\"start_id\" \
         INNER JOIN ax.nodes AS \"__v{r_idx}\" ON \"__v{r_idx}\".\"id\" = \"__p\".\"end_id\" \
         WHERE \"__v{l_idx}\".\"type_name\" = '{}' \
         AND \"__v{r_idx}\".\"type_name\" = '{}' \
         AND \"__p\".\"hop_depth\" BETWEEN {} AND {}{qualify_sql}",
        select_cols.join(", "),
        v.parts.start_type,
        v.parts.end_type,
        v.hop.min_hops,
        v.hop.max_hops,
    );

    let mut ref_nodes = Vec::new();
    push_unique(&mut ref_nodes, v.left_type);
    push_unique(&mut ref_nodes, v.right_type);
    let ref_edges = if v.hop.edge_type_wildcard {
        v.ctx
            .schema_doc
            .edge_types
            .iter()
            .map(|e| e.name.clone())
            .collect()
    } else {
        vec![v.hop.edge_spec.name.clone()]
    };

    Ok(MatchCtePlan {
        ctes: vec![
            parse_cte("__axql_path", &path_sql)?,
            parse_cte("__axql_base", &base_sql)?,
        ],
        referenced_node_types: ref_nodes,
        referenced_edge_types: ref_edges,
        referenced_relations: vec![String::from("ax.nodes"), String::from("ax.links")],
        federated_live_sources: Vec::new(),
        has_recursive_cte: true,
        duckpgq_eligible: v.hop.edge_alias.is_none()
            && (v.hop.max_hops >= 2 || v.validated.shortest_path),
    })
}

struct DuckpgqProj {
    nodes: Vec<String>,
    graph_table: Vec<String>,
    base_select: Vec<String>,
}

fn collect_duckpgq_projections(
    ctx: MatchBuildCtx<'_>,
    left_alias: &str,
    left_spec: &NodeTypeSpec,
    right_alias: &str,
    right_spec: &NodeTypeSpec,
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
) -> DuckpgqProj {
    let mut cols = DuckpgqProj {
        nodes: vec![
            String::from("\"__n\".\"id\""),
            String::from("\"__n\".\"type_name\""),
            String::from("\"__n\".\"node_key\""),
            String::from("\"__n\".\"title\""),
        ],
        graph_table: vec![
            String::from("\"__v0\".\"type_name\" AS \"__v0_type\""),
            String::from("\"__v1\".\"type_name\" AS \"__v1_type\""),
            format!(
                "\"__v0\".\"id\" AS \"{}____entity_id\"",
                escape_ident(left_alias)
            ),
            format!(
                "\"__v1\".\"id\" AS \"{}____entity_id\"",
                escape_ident(right_alias)
            ),
        ],
        base_select: vec![
            format!("\"__gt\".\"{}____entity_id\"", escape_ident(left_alias)),
            format!("\"__gt\".\"{}____entity_id\"", escape_ident(right_alias)),
        ],
    };
    for ((alias, field_key), binding) in field_bindings {
        let esc_alias = escape_ident(alias);
        let esc_field = escape_ident(field_key);
        let stage_col = format!("__vcol_{esc_alias}__{esc_field}");
        let out_col = format!("{esc_alias}__{esc_field}");
        let (v_var, v_spec) = if alias == left_alias {
            ("__v0", left_spec)
        } else if alias == right_alias {
            ("__v1", right_spec)
        } else {
            continue;
        };
        let raw_expr = match binding {
            MatchFieldBinding::NodeBuiltin(b) => format!("\"__n\".\"{}\"", escape_ident(b)),
            MatchFieldBinding::NodeProperty(prop_spec) => ax_node_property_sql(
                "__n",
                &v_spec.name,
                prop_spec,
                ctx.policy,
                ctx.reveal_pii,
                ctx.has_pii_raw_read,
            ),
            _ => continue,
        };
        let vt = v_spec.name.replace('\'', "''");
        cols.nodes.push(format!(
            "CASE WHEN \"__n\".\"type_name\" = '{vt}' THEN {raw_expr} ELSE NULL END AS \"{stage_col}\""
        ));
        cols.graph_table
            .push(format!("\"{v_var}\".\"{stage_col}\" AS \"{out_col}\""));
        cols.base_select.push(format!("\"__gt\".\"{out_col}\""));
    }
    if ctx.output_mode == MatchOutputMode::Graph {
        append_duckpgq_graph_cols(
            left_alias,
            right_alias,
            &mut cols.graph_table,
            &mut cols.base_select,
        );
    }
    cols
}

/// Builds raw `ax.nodes`/`ax.links` staging queries and `GRAPH_TABLE` query parts for `DuckPGQ` CSR execution.
///
/// The caller must pass `guarded_nodes_sql` and `guarded_edges_sql` through `sql_guard` before
/// materializing `__axpgq_nodes` and `__axpgq_edges`.
///
/// # Errors
/// Returns `AppError::BadRequest` if the validated path is not a single-edge CSR pattern.
pub fn build_duckpgq_csr_plan(
    ctx: MatchBuildCtx<'_>,
    validated: &ValidatedMatchPath,
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
    outer_ctes_after_base: &[Cte],
    outer_select_sql: &str,
) -> Result<DuckpgqCsrPlan, AppError> {
    if validated.edges.len() != 1 {
        return Err(bad_axql(
            "SQL_REJECTED",
            "DuckPGQ CSR plan requires a single variable-length or shortest-path edge",
        ));
    }
    let Some(hop) = validated.edges.first() else {
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            "missing hop for DuckPGQ CSR",
        ));
    };
    let (Some((left_alias, left_spec)), Some((right_alias, right_spec))) = (
        validated.vertices.get(hop.left_vertex_idx),
        validated.vertices.get(hop.right_vertex_idx),
    ) else {
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            "missing endpoints for DuckPGQ CSR",
        ));
    };

    let cols = collect_duckpgq_projections(
        ctx,
        left_alias,
        left_spec,
        right_alias,
        right_spec,
        field_bindings,
    );
    let guarded_nodes_sql = format!("SELECT {} FROM ax.nodes AS \"__n\"", cols.nodes.join(", "));
    let edge_filter = if hop.edge_type_wildcard {
        build_governed_wildcard_ax_links_subquery(ctx.schema_doc, ctx.policy)
    } else {
        build_governed_ax_links_subquery(&hop.edge_spec.name, ctx.policy)
    };
    let edge_type_pred = if hop.edge_type_wildcard {
        String::new()
    } else {
        format!(
            " WHERE \"__e\".\"link_type\" = '{}'",
            hop.edge_spec.name.replace('\'', "''")
        )
    };
    let guarded_edges_sql = format!(
        "SELECT \"__e\".\"id\", \"__e\".\"src_node_id\", \"__e\".\"dst_node_id\", \
         \"__e\".\"link_type\", \"__e\".\"weight\" \
         FROM {edge_filter} AS \"__e\"{edge_type_pred}"
    );
    let create_pg_sql = String::from(
        "CREATE OR REPLACE PROPERTY GRAPH \"__axpgq_graph\" \
         VERTEX TABLES (\"__axpgq_nodes\") \
         EDGE TABLES (\"__axpgq_edges\" SOURCE KEY (\"src_node_id\") REFERENCES \"__axpgq_nodes\" (\"id\") \
         DESTINATION KEY (\"dst_node_id\") REFERENCES \"__axpgq_nodes\" (\"id\"))",
    );
    let shortest_kw = if validated.shortest_path {
        "ANY SHORTEST "
    } else {
        ""
    };
    let quant = format!("{{{},{}}}", hop.min_hops, hop.max_hops);
    let edge_pat = match hop.direction {
        LinkDirection::Out => format!("-[\"__e\":\"__axpgq_edges\"]{quant}->"),
        LinkDirection::In => format!("<-[\"__e\":\"__axpgq_edges\"]{quant}-"),
    };
    let base_cte_sql = format!(
        "\"__axql_base\" AS (\
         SELECT {} FROM GRAPH_TABLE (\"__axpgq_graph\" \
         MATCH {shortest_kw}(\"__v0\":\"__axpgq_nodes\"){edge_pat}(\"__v1\":\"__axpgq_nodes\") \
         COLUMNS ({})) AS \"__gt\" \
         WHERE \"__gt\".\"__v0_type\" = '{}' AND \"__gt\".\"__v1_type\" = '{}')",
        cols.base_select.join(", "),
        cols.graph_table.join(", "),
        left_spec.name.replace('\'', "''"),
        right_spec.name.replace('\'', "''"),
    );

    let mut cte_parts = vec![base_cte_sql.clone()];
    for cte in outer_ctes_after_base {
        if cte.alias.name.value != "__axql_path" && cte.alias.name.value != "__axql_base" {
            cte_parts.push(cte.to_string());
        }
    }
    let query_sql = format!("WITH {} {outer_select_sql}", cte_parts.join(", "));
    let cleanup_sqls = vec![
        String::from("DROP PROPERTY GRAPH IF EXISTS \"__axpgq_graph\""),
        String::from("DROP TABLE IF EXISTS \"__axpgq_edges\""),
        String::from("DROP TABLE IF EXISTS \"__axpgq_nodes\""),
    ];

    Ok(DuckpgqCsrPlan {
        guarded_nodes_sql,
        guarded_edges_sql,
        create_pg_sql,
        base_cte_sql,
        query_sql,
        cleanup_sqls,
    })
}

fn append_duckpgq_graph_cols(
    left_alias: &str,
    right_alias: &str,
    gt_cols: &mut Vec<String>,
    base_cols: &mut Vec<String>,
) {
    for (v_idx, (v_var, v_alias)) in [("__v0", left_alias), ("__v1", right_alias)]
        .into_iter()
        .enumerate()
    {
        let alias_lit = v_alias.replace('\'', "''");
        for col in ["id", "type_name", "node_key", "title"] {
            let out = format!("__graph_v{v_idx}__{col}");
            gt_cols.push(format!(
                "CAST(\"{v_var}\".\"{col}\" AS VARCHAR) AS \"{out}\""
            ));
            base_cols.push(format!("\"__gt\".\"{out}\""));
        }
        let alias_out = format!("__graph_v{v_idx}__alias");
        base_cols.push(format!("'{alias_lit}' AS \"{alias_out}\""));
    }
    gt_cols.push(String::from(
        "CAST(\"__v0\".\"id\" AS VARCHAR) AS \"__graph_e0__source\"",
    ));
    gt_cols.push(String::from(
        "CAST(\"__v1\".\"id\" AS VARCHAR) AS \"__graph_e0__target\"",
    ));
    base_cols.push(String::from("\"__gt\".\"__graph_e0__source\""));
    base_cols.push(String::from("\"__gt\".\"__graph_e0__target\""));
    base_cols.push(String::from("'PATH' AS \"__graph_e0__link_type\""));
}

fn append_ax_nodes_field_projections(
    ctx: MatchBuildCtx<'_>,
    validated: &ValidatedMatchPath,
    field_bindings: &BTreeMap<(String, String), MatchFieldBinding>,
    select_cols: &mut Vec<String>,
) {
    for ((alias, field_key), binding) in field_bindings {
        let esc_alias = escape_ident(alias);
        let esc_field = escape_ident(field_key);
        if let Some((v_idx, (_, v_spec))) = validated
            .vertices
            .iter()
            .enumerate()
            .find(|(_, (a, _))| a == alias)
        {
            let tbl = format!("__v{v_idx}");
            let expr = match binding {
                MatchFieldBinding::NodeBuiltin(b) => format!("\"{tbl}\".\"{}\"", escape_ident(b)),
                MatchFieldBinding::NodeProperty(prop_spec) => ax_node_property_sql(
                    &tbl,
                    &v_spec.name,
                    prop_spec,
                    ctx.policy,
                    ctx.reveal_pii,
                    ctx.has_pii_raw_read,
                ),
                _ => continue,
            };
            select_cols.push(format!("{expr} AS \"{esc_alias}__{esc_field}\""));
        } else if let Some(hop) = validated
            .edges
            .iter()
            .find(|h| h.edge_alias.as_deref() == Some(alias.as_str()))
        {
            let tbl = format!("__e{}", hop.hop_idx);
            let expr = match binding {
                MatchFieldBinding::EdgeBuiltin(b) => format!("\"{tbl}\".\"{}\"", escape_ident(b)),
                MatchFieldBinding::EdgeProperty(prop_spec) => ax_edge_property_sql(
                    &tbl,
                    &hop.edge_spec,
                    prop_spec,
                    ctx.policy,
                    ctx.reveal_pii,
                    ctx.has_pii_raw_read,
                ),
                _ => continue,
            };
            select_cols.push(format!("{expr} AS \"{esc_alias}__{esc_field}\""));
        }
    }
}

fn append_ax_nodes_graph_projections(
    validated: &ValidatedMatchPath,
    select_cols: &mut Vec<String>,
) {
    for (v_idx, (v_alias, _)) in validated.vertices.iter().enumerate() {
        let alias_lit = v_alias.replace('\'', "''");
        select_cols.push(format!(
            "CAST(\"__v{v_idx}\".\"id\" AS VARCHAR) AS \"__graph_v{v_idx}__id\""
        ));
        select_cols.push(format!(
            "CAST(\"__v{v_idx}\".\"type_name\" AS VARCHAR) AS \"__graph_v{v_idx}__type_name\""
        ));
        select_cols.push(format!(
            "CAST(\"__v{v_idx}\".\"node_key\" AS VARCHAR) AS \"__graph_v{v_idx}__node_key\""
        ));
        select_cols.push(format!(
            "CAST(\"__v{v_idx}\".\"title\" AS VARCHAR) AS \"__graph_v{v_idx}__title\""
        ));
        select_cols.push(format!("'{alias_lit}' AS \"__graph_v{v_idx}__alias\""));
    }
    for hop in &validated.edges {
        let h_idx = hop.hop_idx;
        select_cols.push(format!(
            "CAST(\"__e{h_idx}\".\"src_node_id\" AS VARCHAR) AS \"__graph_e{h_idx}__source\""
        ));
        select_cols.push(format!(
            "CAST(\"__e{h_idx}\".\"dst_node_id\" AS VARCHAR) AS \"__graph_e{h_idx}__target\""
        ));
        select_cols.push(format!(
            "CAST(\"__e{h_idx}\".\"link_type\" AS VARCHAR) AS \"__graph_e{h_idx}__link_type\""
        ));
    }
}

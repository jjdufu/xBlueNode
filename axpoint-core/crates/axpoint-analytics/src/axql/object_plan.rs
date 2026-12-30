//! `FROM OBJECT(<MainType>) <alias>` ontology symbol resolution, cross-tier 1:1 folding,
//! `FEDERATED_LIVE` zero-copy virtual source CTEs, and inner-CTE anti-inference `AxGuard`
//! row/column masking (`05-STEP27` §27.2.1 & `02-STEP42` §42.1).

use std::collections::BTreeMap;
use std::ops::ControlFlow;

use axpoint_domain::AppError;
use axpoint_domain::enums::{
    AggFn, DataType, MappingSourceMode, MaskRule, PiiCategory, SemanticLayerTier,
};
use axpoint_domain::guard::{DatasetPolicySpec, PolicyContext};
use axpoint_domain::studio::{
    EdgeTypeSpec, LinkDirection, MappingSpec, NodeTypeSpec, PropertyKind, PropertySpec, SchemaDoc,
};
use axpoint_security::{is_edge_policy_key, lookup_edge_policy};
use sqlparser::ast::{
    Cte, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, Statement, Value, VisitMut,
    VisitorMut,
};
use sqlparser::dialect::DuckDbDialect;
use sqlparser::parser::Parser;

use crate::axql::fanout_guard::parse_cte;
use crate::axql::parser::bad_axql;
use crate::sql_guard::{CatalogDatasetEntry, CatalogLiveTable, TenantCatalog};

pub(crate) const BUILTIN_NODE_FIELDS: &[&str] =
    &["id", "node_key", "title", "type_name", "updated_at"];

/// Resolved field classification on an `OBJECT(<MainType>)` projection.
#[derive(Debug, Clone)]
pub enum ObjectFieldBinding {
    /// Built-in node identity / metadata column (`id`, `node_key`, `title`, `type_name`, `updated_at`).
    Builtin(String),
    /// Property declared directly on `<MainType>`.
    DirectProperty(PropertySpec),
    /// Folded 1-hop child metric from a `STATIC_FACT` <-> `EVENT_DYNAMIC`/`CUBE_ROLLUP` neighbor or `AggRuleSpec`.
    FoldedChildMetric {
        /// Output field name on `<MainType>`.
        field_name: String,
        /// Aggregation function (`SUM`, `AVG`, `COUNT`, `MIN`, `MAX`).
        agg_op: AggFn,
        /// Connecting `EdgeTypeSpec.name`.
        edge_type: String,
        /// Direction relative to `<MainType>` (`Out` = `Main -> Child`, `In` = `Child -> Main`).
        direction: LinkDirection,
        /// Neighbor `NodeTypeSpec.name`.
        child_type: String,
        /// Source metric property name on `child_type`.
        child_metric: String,
    },
}

impl ObjectFieldBinding {
    /// Canonical field name exposed on the object alias.
    #[must_use]
    pub fn canonical_name(&self) -> &str {
        match self {
            Self::Builtin(n) => n,
            Self::DirectProperty(p) => &p.name,
            Self::FoldedChildMetric { field_name, .. } => field_name,
        }
    }
}

/// Output of compiling `FROM OBJECT(<MainType>) <alias>` into CTEs.
#[derive(Debug)]
pub struct ObjectCtePlan {
    /// Generated CTEs ending with `"__axql_base"`.
    pub ctes: Vec<Cte>,
    /// Referenced ontology node type names.
    pub referenced_node_types: Vec<String>,
    /// Referenced ontology edge type names (from folded 1-hop child tiers).
    pub referenced_edge_types: Vec<String>,
    /// Referenced dataset or `ax.*` relation names.
    pub referenced_relations: Vec<String>,
    /// Referenced `FEDERATED_LIVE` `live.<conn>.<table>` sources (`02-STEP42` §42.1).
    pub federated_live_sources: Vec<String>,
    /// `true` when 1:1 pre-aggregated CTE folding was applied across tiers.
    pub folded_child_tiers: bool,
}

/// Context passed into [`build_object_ctes`].
#[derive(Debug, Clone, Copy)]
pub struct ObjectBuildCtx<'a> {
    /// Target subgraph `SchemaDoc`.
    pub schema_doc: &'a SchemaDoc,
    /// Tenant `DuckLake` & live connection catalog.
    pub catalog: &'a TenantCatalog,
    /// Optional compiled `AxGuard` policy context.
    pub policy: Option<&'a PolicyContext>,
    /// Whether unmasked PII was explicitly requested by the caller.
    pub reveal_pii: bool,
    /// Whether the caller holds global `Permission::PiiRawRead` (or authorized reveal).
    pub has_pii_raw_read: bool,
}

/// Physical storage backing a [`MappingSpec`] resolved against [`TenantCatalog`].
#[derive(Debug, Clone)]
pub(crate) enum ResolvedMappedSource {
    /// Registered `DuckLake` dataset (`lake."tenant_<id>"."<lake_table>"`).
    Lake { dataset: CatalogDatasetEntry },
    /// Zero-copy external `FEDERATED_LIVE` table (`live_<conn>.<schema>.<table>` or `live.<conn>.<table>`).
    FederatedLive {
        canonical_ref: String,
        sql_relation: String,
        live_table: Option<CatalogLiveTable>,
    },
}

impl ResolvedMappedSource {
    pub(crate) fn relation_label(&self) -> &str {
        match self {
            Self::Lake { dataset } => &dataset.name,
            Self::FederatedLive { canonical_ref, .. } => canonical_ref,
        }
    }

    pub(crate) fn sql_from_target(&self) -> String {
        match self {
            Self::Lake { dataset } => format!("\"{}\"", escape_ident(&dataset.name)),
            Self::FederatedLive { sql_relation, .. } => sql_relation.clone(),
        }
    }

    pub(crate) fn live_canonical_ref(&self) -> Option<&str> {
        match self {
            Self::Lake { .. } => None,
            Self::FederatedLive { canonical_ref, .. } => Some(canonical_ref.as_str()),
        }
    }
}

struct FoldChildSpec<'a> {
    fold_idx: usize,
    agg_op: AggFn,
    edge_type: &'a str,
    direction: LinkDirection,
    child_type: &'a str,
    child_metric: &'a str,
}

/// Finds a `NodeTypeSpec` in `schema_doc` by name, returning `400 AXQL_UNMAPPED_SYMBOL` when absent.
///
/// # Errors
/// Returns `AppError::BadRequest` (`AXQL_UNMAPPED_SYMBOL`) if `type_name` is not in `schema_doc`.
pub fn lookup_node_type<'a>(
    schema_doc: &'a SchemaDoc,
    type_name: &str,
) -> Result<&'a NodeTypeSpec, AppError> {
    schema_doc
        .node_types
        .iter()
        .find(|nt| nt.name == type_name)
        .or_else(|| {
            schema_doc
                .node_types
                .iter()
                .find(|nt| nt.name.eq_ignore_ascii_case(type_name))
        })
        .ok_or_else(|| {
            bad_axql(
                "AXQL_UNMAPPED_SYMBOL",
                format!("AXQL_UNMAPPED_SYMBOL: unknown ontology node type '{type_name}'"),
            )
        })
}

/// Resolves a field referenced on `OBJECT(<MainType>)` against built-in fields, declared
/// `NodeTypeSpec.properties`, `AggRuleSpec`s, and 1-hop `EVENT_DYNAMIC`/`CUBE_ROLLUP` neighbors.
///
/// # Errors
/// Returns `AppError::BadRequest` (`AXQL_UNMAPPED_SYMBOL`) if `field` is undeclared or ambiguous.
pub fn resolve_object_field(
    schema_doc: &SchemaDoc,
    main_spec: &NodeTypeSpec,
    field: &str,
) -> Result<ObjectFieldBinding, AppError> {
    let lower = field.to_ascii_lowercase();
    if BUILTIN_NODE_FIELDS.contains(&lower.as_str()) {
        return Ok(ObjectFieldBinding::Builtin(lower));
    }
    if let Some(prop) = main_spec
        .properties
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(field))
    {
        return Ok(ObjectFieldBinding::DirectProperty(prop.clone()));
    }
    if let Some(rule) = main_spec
        .agg_rules
        .iter()
        .find(|r| r.target_metric.eq_ignore_ascii_case(field) && !r.via_link_type.is_empty())
    {
        return Ok(ObjectFieldBinding::FoldedChildMetric {
            field_name: rule.target_metric.clone(),
            agg_op: rule.op,
            edge_type: rule.via_link_type.clone(),
            direction: rule.direction,
            child_type: rule.source_type_name.clone(),
            child_metric: rule.source_metric.clone(),
        });
    }

    let candidates = find_foldable_1hop_metrics(schema_doc, main_spec, field);
    if let [single] = candidates.as_slice() {
        return Ok(single.clone());
    }
    if candidates.len() > 1 {
        return Err(bad_axql(
            "AXQL_UNMAPPED_SYMBOL",
            format!(
                "AXQL_UNMAPPED_SYMBOL: ambiguous cross-tier metric '{field}' on '{}'; use FROM MATCH to disambiguate",
                main_spec.name
            ),
        ));
    }
    Err(bad_axql(
        "AXQL_UNMAPPED_SYMBOL",
        format!(
            "AXQL_UNMAPPED_SYMBOL: property or metric '{field}' is not declared on '{}'",
            main_spec.name
        ),
    ))
}

fn find_foldable_1hop_metrics(
    schema_doc: &SchemaDoc,
    main_spec: &NodeTypeSpec,
    field: &str,
) -> Vec<ObjectFieldBinding> {
    let mut matches = Vec::new();
    for edge in &schema_doc.edge_types {
        let (direction, neighbor_name) = if edge.src_type_name == main_spec.name {
            (LinkDirection::Out, edge.dst_type_name.as_str())
        } else if edge.dst_type_name == main_spec.name {
            (LinkDirection::In, edge.src_type_name.as_str())
        } else {
            continue;
        };
        let Some(neighbor) = schema_doc
            .node_types
            .iter()
            .find(|nt| nt.name == neighbor_name)
        else {
            continue;
        };
        let is_foldable_tier = matches!(
            neighbor.semantic_layer_tier,
            Some(SemanticLayerTier::EventDynamic | SemanticLayerTier::CubeRollup)
        );
        if !is_foldable_tier {
            continue;
        }
        if let Some(prop) = neighbor
            .properties
            .iter()
            .find(|p| p.kind == PropertyKind::Metric && p.name.eq_ignore_ascii_case(field))
        {
            matches.push(ObjectFieldBinding::FoldedChildMetric {
                field_name: prop.name.clone(),
                agg_op: AggFn::Sum,
                edge_type: edge.name.clone(),
                direction,
                child_type: neighbor.name.clone(),
                child_metric: prop.name.clone(),
            });
        }
    }
    matches
}

/// Builds the CTE chain (`__axql_src_*` + `__axql_fold_*` + `__axql_base`) for `FROM OBJECT(<MainType>) <alias>`.
///
/// # Errors
/// Returns `AppError::BadRequest` if any mapped column or generated CTE is invalid.
pub fn build_object_ctes(
    ctx: ObjectBuildCtx<'_>,
    main_spec: &NodeTypeSpec,
    alias: &str,
    bindings: &BTreeMap<String, ObjectFieldBinding>,
) -> Result<ObjectCtePlan, AppError> {
    if let Some(mapped_plan) =
        try_build_mapped_dataset_object_ctes(ctx, main_spec, alias, bindings)?
    {
        return Ok(mapped_plan);
    }
    build_ax_nodes_object_ctes(ctx, main_spec, alias, bindings)
}

pub(crate) fn resolve_active_mappings<'a>(
    schema_doc: &'a SchemaDoc,
    catalog: &TenantCatalog,
    type_name: &str,
) -> Vec<(&'a MappingSpec, ResolvedMappedSource)> {
    let mut matches: Vec<(&'a MappingSpec, ResolvedMappedSource)> = schema_doc
        .mappings
        .iter()
        .filter(|m| m.node_type.eq_ignore_ascii_case(type_name))
        .filter_map(|m| resolve_mapping_source(m, catalog).map(|src| (m, src)))
        .collect();
    matches.sort_by_key(|entry| std::cmp::Reverse(entry.0.authority_rank));
    matches
}

pub(crate) fn resolve_mapping_source(
    map: &MappingSpec,
    catalog: &TenantCatalog,
) -> Option<ResolvedMappedSource> {
    let ds_trim = map.dataset.trim();
    let ds_low = ds_trim.to_ascii_lowercase();
    let is_fed = map.source_mode == MappingSourceMode::FederatedLive
        || map.live_connection_id.is_some()
        || map
            .live_object_ref
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || ds_low.starts_with("live.")
        || ds_low.starts_with("live_");

    if is_fed {
        return resolve_federated_live_mapping(map, catalog);
    }
    catalog
        .dataset(ds_trim)
        .cloned()
        .map(|dataset| ResolvedMappedSource::Lake { dataset })
}

fn resolve_federated_live_mapping(
    map: &MappingSpec,
    catalog: &TenantCatalog,
) -> Option<ResolvedMappedSource> {
    let raw_obj = map
        .live_object_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| map.dataset.trim());

    if !raw_obj.is_empty()
        && let Some(lt) = catalog.live_table(raw_obj)
    {
        let sql_relation = format!(
            "\"live_{}\".\"{}\".\"{}\"",
            escape_ident(&lt.connection_name),
            escape_ident(&lt.schema_name),
            escape_ident(&lt.table_name)
        );
        return Some(ResolvedMappedSource::FederatedLive {
            canonical_ref: lt.canonical_source_ref(),
            sql_relation,
            live_table: Some(lt.clone()),
        });
    }

    if let Some(cid) = map.live_connection_id {
        return resolve_federated_live_by_conn_id(cid, raw_obj, catalog);
    }

    resolve_federated_live_by_parts(raw_obj, catalog)
}

fn resolve_federated_live_by_conn_id(
    cid: uuid::Uuid,
    raw_obj: &str,
    catalog: &TenantCatalog,
) -> Option<ResolvedMappedSource> {
    let conn_meta = catalog
        .live_connection_schemas
        .get(&cid)
        .cloned()
        .or_else(|| {
            catalog
                .live_tables
                .values()
                .find(|lt| lt.connection_id == Some(cid))
                .map(|lt| (lt.connection_name.clone(), lt.schema_name.clone()))
        });
    let (conn_name, def_schema) =
        conn_meta.unwrap_or_else(|| (String::from("unknown"), String::from("public")));
    let parts: Vec<&str> = raw_obj
        .split('.')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let (schema_name, table_name) = match parts.as_slice() {
        [only] => (def_schema.as_str(), *only),
        [sch, tbl] | [_, sch, tbl] => (*sch, *tbl),
        _ => return None,
    };
    let lookup = format!("live.{conn_name}.{table_name}");
    let lt_opt = catalog.live_table(&lookup).cloned();
    let sql_relation = format!(
        "\"live_{}\".\"{}\".\"{}\"",
        escape_ident(&conn_name),
        escape_ident(schema_name),
        escape_ident(table_name)
    );
    Some(ResolvedMappedSource::FederatedLive {
        canonical_ref: lookup,
        sql_relation,
        live_table: lt_opt,
    })
}

fn resolve_federated_live_by_parts(
    raw_obj: &str,
    catalog: &TenantCatalog,
) -> Option<ResolvedMappedSource> {
    let parts: Vec<&str> = raw_obj
        .split('.')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    match parts.as_slice() {
        [first, second, third] if first.eq_ignore_ascii_case("live") => {
            let conn_low = second.to_ascii_lowercase();
            let canonical_ref = format!("live.{conn_low}.{third}");
            let lt_opt = catalog.live_table(&canonical_ref).cloned();
            let sql_relation = if let Some(ref lt) = lt_opt {
                format!(
                    "\"live_{}\".\"{}\".\"{}\"",
                    escape_ident(&lt.connection_name),
                    escape_ident(&lt.schema_name),
                    escape_ident(&lt.table_name)
                )
            } else if let Some(def_s) = catalog.live_default_schemas.get(&conn_low) {
                format!(
                    "\"live_{}\".\"{}\".\"{}\"",
                    escape_ident(&conn_low),
                    escape_ident(def_s),
                    escape_ident(third)
                )
            } else {
                format!(
                    "\"live\".\"{}\".\"{}\"",
                    escape_ident(&conn_low),
                    escape_ident(third)
                )
            };
            Some(ResolvedMappedSource::FederatedLive {
                canonical_ref,
                sql_relation,
                live_table: lt_opt,
            })
        }
        [first, second, third] if first.to_ascii_lowercase().starts_with("live_") => {
            let first_low = first.to_ascii_lowercase();
            let conn_low = first_low.strip_prefix("live_").unwrap_or(&first_low);
            if conn_low.is_empty() {
                return None;
            }
            let canonical_ref = format!("live.{conn_low}.{third}");
            let lt_opt = catalog
                .live_table(&format!("live_{conn_low}.{second}.{third}"))
                .or_else(|| catalog.live_table(&canonical_ref))
                .cloned();
            let sql_relation = format!(
                "\"live_{}\".\"{}\".\"{}\"",
                escape_ident(conn_low),
                escape_ident(second),
                escape_ident(third)
            );
            Some(ResolvedMappedSource::FederatedLive {
                canonical_ref,
                sql_relation,
                live_table: lt_opt,
            })
        }
        [conn, tbl] => {
            let conn_low = conn.to_ascii_lowercase();
            let canonical_ref = format!("live.{conn_low}.{tbl}");
            let lt_opt = catalog.live_table(&canonical_ref).cloned();
            let def_s = lt_opt
                .as_ref()
                .map(|lt| lt.schema_name.as_str())
                .or_else(|| {
                    catalog
                        .live_default_schemas
                        .get(&conn_low)
                        .map(String::as_str)
                })
                .unwrap_or("public");
            let sql_relation = format!(
                "\"live_{}\".\"{}\".\"{}\"",
                escape_ident(&conn_low),
                escape_ident(def_s),
                escape_ident(tbl)
            );
            Some(ResolvedMappedSource::FederatedLive {
                canonical_ref,
                sql_relation,
                live_table: lt_opt,
            })
        }
        _ => None,
    }
}

pub(crate) fn build_governed_mapped_source_cte(
    cte_name: &str,
    map: &MappingSpec,
    source: &ResolvedMappedSource,
    node_spec: Option<&NodeTypeSpec>,
    policy: Option<&PolicyContext>,
    reveal_pii: bool,
    has_pii_raw_read: bool,
) -> Result<Cte, AppError> {
    let lake_ds_pol = match (source, policy) {
        (ResolvedMappedSource::Lake { dataset }, Some(pol)) => {
            lookup_dataset_policy_in_ctx(pol, &dataset.id.to_string(), &dataset.name)
        }
        _ => None,
    };
    let live_ds_pol = match (source, policy) {
        (ResolvedMappedSource::FederatedLive { canonical_ref, .. }, Some(pol)) => {
            lookup_dataset_policy_in_ctx(pol, canonical_ref, &map.dataset)
        }
        _ => None,
    };
    let wheres = collect_governed_source_wheres(map, live_ds_pol, policy)?;
    let unmasked_authorized =
        reveal_pii && (has_pii_raw_read || policy.is_some_and(|p| p.reveal_pii_authorized));
    let mut replace_map = collect_property_and_live_policy_masks(
        map,
        node_spec,
        policy,
        lake_ds_pol,
        live_ds_pol,
        reveal_pii,
        has_pii_raw_read,
    );
    if !unmasked_authorized {
        collect_default_pii_column_masks(source, lake_ds_pol, &mut replace_map);
    }

    let proj = if replace_map.is_empty() {
        String::from("*")
    } else {
        let items: Vec<String> = replace_map
            .into_values()
            .map(|(col_name, udf)| {
                let esc = escape_ident(&col_name);
                format!("{udf}(CAST(\"{esc}\" AS VARCHAR)) AS \"{esc}\"")
            })
            .collect();
        format!("* REPLACE ({})", items.join(", "))
    };
    let where_clause = if wheres.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", wheres.join(" AND "))
    };
    let sql = format!(
        "SELECT {proj} FROM {}{where_clause}",
        source.sql_from_target()
    );
    parse_cte(cte_name, &sql)
}

fn collect_governed_source_wheres(
    map: &MappingSpec,
    live_ds_pol: Option<&DatasetPolicySpec>,
    policy: Option<&PolicyContext>,
) -> Result<Vec<String>, AppError> {
    let mut wheres = Vec::new();
    if let Some(mf) = map
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
    {
        wheres.push(format!("({mf})"));
    }
    if let Some(pol) = policy
        && !pol.bypass_row_policies
    {
        if let Some(ds_pol) = live_ds_pol
            && let Some(ref df) = ds_pol.duckdb_row_filter
        {
            wheres.push(format!("({df})"));
        }
        if let Some(nt_pol) = lookup_node_policy_in_ctx(pol, &map.node_type)
            && let Some(ref nf) = nt_pol.duckdb_row_filter
        {
            let adapted = adapt_node_row_filter_to_mapping(nf, map, &map.node_type)?;
            wheres.push(format!("({adapted})"));
        }
    }
    Ok(wheres)
}

fn collect_property_and_live_policy_masks(
    map: &MappingSpec,
    node_spec: Option<&NodeTypeSpec>,
    policy: Option<&PolicyContext>,
    lake_ds_pol: Option<&DatasetPolicySpec>,
    live_ds_pol: Option<&DatasetPolicySpec>,
    reveal_pii: bool,
    has_pii_raw_read: bool,
) -> BTreeMap<String, (String, &'static str)> {
    let mut replace_map: BTreeMap<String, (String, &'static str)> = BTreeMap::new();
    if let Some(spec) = node_spec {
        for prop in &spec.properties {
            let Some(col_name) = map
                .attributes
                .get(&prop.name)
                .or_else(|| map.metrics.get(&prop.name))
            else {
                continue;
            };
            let rule = resolve_effective_property_mask(
                &spec.name,
                prop,
                policy,
                reveal_pii,
                has_pii_raw_read,
            );
            if let Some(udf) = mask_rule_udf(rule)
                && !is_already_sql_masked_by_dataset_policy(lake_ds_pol, col_name)
            {
                replace_map.insert(col_name.to_ascii_lowercase(), (col_name.clone(), udf));
            }
        }
    }
    if let Some(ds_pol) = live_ds_pol {
        for (col_key, &rule) in &ds_pol.column_masks {
            if let Some(udf) = mask_rule_udf(rule) {
                replace_map
                    .entry(col_key.to_ascii_lowercase())
                    .or_insert_with(|| (col_key.clone(), udf));
            }
        }
    }
    replace_map
}

fn collect_default_pii_column_masks(
    source: &ResolvedMappedSource,
    lake_ds_pol: Option<&DatasetPolicySpec>,
    replace_map: &mut BTreeMap<String, (String, &'static str)>,
) {
    match source {
        ResolvedMappedSource::Lake { dataset } => {
            for meta in dataset.columns.values() {
                let rule = default_mask_for_pii(meta.pii_category);
                if let Some(udf) = mask_rule_udf(rule)
                    && !is_already_sql_masked_by_dataset_policy(lake_ds_pol, &meta.column_name)
                {
                    replace_map
                        .entry(meta.column_name.to_ascii_lowercase())
                        .or_insert_with(|| (meta.column_name.clone(), udf));
                }
            }
        }
        ResolvedMappedSource::FederatedLive {
            live_table: Some(lt),
            ..
        } => {
            for meta in lt.columns.values() {
                let rule = default_mask_for_pii(meta.pii_category);
                if let Some(udf) = mask_rule_udf(rule) {
                    replace_map
                        .entry(meta.column_name.to_ascii_lowercase())
                        .or_insert_with(|| (meta.column_name.clone(), udf));
                }
            }
        }
        ResolvedMappedSource::FederatedLive {
            live_table: None, ..
        } => {}
    }
}

fn is_already_sql_masked_by_dataset_policy(
    ds_pol: Option<&DatasetPolicySpec>,
    col_name: &str,
) -> bool {
    let Some(spec) = ds_pol else {
        return false;
    };
    let lower = col_name.to_ascii_lowercase();
    spec.column_masks
        .get(&lower)
        .or_else(|| {
            spec.column_masks
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(col_name))
                .map(|(_, v)| v)
        })
        .is_some_and(|&r| r != MaskRule::None)
}

fn lookup_dataset_policy_in_ctx<'a>(
    pol: &'a PolicyContext,
    primary_key: &str,
    secondary_name: &str,
) -> Option<&'a DatasetPolicySpec> {
    let lower_primary = primary_key.to_ascii_lowercase();
    let lower_sec = secondary_name.trim().to_ascii_lowercase();
    pol.datasets
        .get(primary_key)
        .or_else(|| pol.datasets.get(&lower_primary))
        .or_else(|| pol.datasets.get(&lower_sec))
        .or_else(|| pol.datasets.get(secondary_name.trim()))
}

pub(crate) fn lookup_node_policy_in_ctx<'a>(
    pol: &'a PolicyContext,
    type_name: &str,
) -> Option<&'a axpoint_domain::guard::NodeTypePolicySpec> {
    if is_edge_policy_key(type_name) {
        return None;
    }
    pol.node_types.get(type_name).or_else(|| {
        pol.node_types
            .iter()
            .find(|(k, _)| !is_edge_policy_key(k) && k.eq_ignore_ascii_case(type_name))
            .map(|(_, v)| v)
    })
}

fn adapt_node_row_filter_to_mapping(
    raw_filter: &str,
    map: &MappingSpec,
    type_name: &str,
) -> Result<String, AppError> {
    let trimmed = raw_filter.trim();
    if trimmed.eq_ignore_ascii_case("FALSE") {
        return Ok(String::from("FALSE"));
    }
    if trimmed.eq_ignore_ascii_case("TRUE") {
        return Ok(String::from("TRUE"));
    }
    let wrapper = format!("SELECT 1 WHERE {trimmed}");
    let mut stmts = Parser::parse_sql(&DuckDbDialect {}, &wrapper).map_err(|err| {
        bad_axql(
            "SQL_REJECTED",
            format!("invalid compiled row policy filter on '{type_name}': {err}"),
        )
    })?;
    let Some(Statement::Query(mut q)) = stmts.pop() else {
        return Err(bad_axql("SQL_REJECTED", "expected row filter SELECT"));
    };
    let sqlparser::ast::SetExpr::Select(ref mut sel) = *q.body else {
        return Err(bad_axql("SQL_REJECTED", "expected row filter SELECT body"));
    };
    let Some(ref mut pred) = sel.selection else {
        return Ok(String::from(trimmed));
    };

    let mut adapter = MappedNodeFilterAdapter { map, type_name };
    let _flow = VisitMut::visit(pred, &mut adapter);
    Ok(pred.to_string())
}

struct MappedNodeFilterAdapter<'a> {
    map: &'a MappingSpec,
    type_name: &'a str,
}

impl VisitorMut for MappedNodeFilterAdapter<'_> {
    type Break = ();

    fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<Self::Break> {
        if let Expr::Function(func) = expr {
            let fn_name = func.name.to_string();
            let clean_fn = fn_name.trim_matches('"');
            if clean_fn.eq_ignore_ascii_case("json_extract_string")
                && let FunctionArguments::List(ref list) = func.args
                && list.args.len() == 2
                && let (
                    Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Identifier(col_id)))),
                    Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(path_val)))),
                ) = (list.args.first(), list.args.get(1))
                && let Value::SingleQuotedString(ref json_path) = path_val.value
                && let Some(prop_key) = json_path.strip_prefix("$.")
            {
                let bucket_low = col_id.value.to_ascii_lowercase();
                let mapped_col = if bucket_low == "metrics" {
                    self.map
                        .metrics
                        .get(prop_key)
                        .or_else(|| self.map.attributes.get(prop_key))
                } else {
                    self.map
                        .attributes
                        .get(prop_key)
                        .or_else(|| self.map.metrics.get(prop_key))
                }
                .or_else(|| {
                    self.map
                        .attributes
                        .iter()
                        .chain(self.map.metrics.iter())
                        .find(|(k, _)| k.eq_ignore_ascii_case(prop_key))
                        .map(|(_, v)| v)
                });
                let repl_sql = match mapped_col {
                    Some(c) => format!("CAST(\"{}\" AS VARCHAR)", escape_ident(c)),
                    None => String::from("CAST(NULL AS VARCHAR)"),
                };
                if let Ok(parsed_e) = parse_single_sql_expr(&repl_sql) {
                    *expr = parsed_e;
                }
                return ControlFlow::Continue(());
            }
        }

        if let Expr::Identifier(ident) = expr {
            let lower = ident.value.to_ascii_lowercase();
            let repl_opt = match lower.as_str() {
                "node_key" | "id" => Some(format!(
                    "CAST(\"{}\" AS VARCHAR)",
                    escape_ident(&self.map.key_column)
                )),
                "title" => Some(unqualified_mapped_title_expr(self.map)),
                "type_name" => Some(format!("'{}'", self.type_name.replace('\'', "''"))),
                "updated_at" => Some(match self.map.metric_time_column.as_deref() {
                    Some(tc) if !tc.trim().is_empty() => {
                        format!("TRY_CAST(\"{}\" AS TIMESTAMPTZ)", escape_ident(tc.trim()))
                    }
                    _ => String::from("CURRENT_TIMESTAMP"),
                }),
                _ => None,
            };
            if let Some(sql_s) = repl_opt
                && let Ok(parsed_e) = parse_single_sql_expr(&sql_s)
            {
                *expr = parsed_e;
            }
        }
        ControlFlow::Continue(())
    }
}

fn unqualified_mapped_title_expr(map: &MappingSpec) -> String {
    if let Some(col) = map
        .title
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        && !col.contains('{')
    {
        format!("CAST(\"{}\" AS VARCHAR)", escape_ident(col))
    } else {
        format!("CAST(\"{}\" AS VARCHAR)", escape_ident(&map.key_column))
    }
}

fn parse_single_sql_expr(expr_sql: &str) -> Result<Expr, AppError> {
    let mut parser = Parser::new(&DuckDbDialect {})
        .try_with_sql(expr_sql)
        .map_err(|e| bad_axql("SQL_REJECTED", format!("expr tokenize error: {e}")))?;
    parser
        .parse_expr()
        .map_err(|e| bad_axql("SQL_REJECTED", format!("expr parse error: {e}")))
}

struct MappedObjectPlanAcc<'a> {
    main_spec: &'a NodeTypeSpec,
    main_map: &'a MappingSpec,
    side_maps: &'a [(&'a MappingSpec, ResolvedMappedSource)],
    esc_alias: String,
    ctes: Vec<Cte>,
    ref_nodes: Vec<String>,
    ref_edges: Vec<String>,
    ref_rels: Vec<String>,
    fed_sources: Vec<String>,
    side_cte_created: Vec<bool>,
    join_clauses: Vec<String>,
    proj_cols: Vec<String>,
    fold_idx: usize,
}

impl MappedObjectPlanAcc<'_> {
    fn append_binding(
        &mut self,
        ctx: ObjectBuildCtx<'_>,
        field_key: &str,
        binding: &ObjectFieldBinding,
    ) -> Result<bool, AppError> {
        let esc_field = escape_ident(field_key);
        match binding {
            ObjectFieldBinding::Builtin(b) => {
                let expr = mapped_builtin_expr(b, self.main_map, &self.main_spec.name);
                self.proj_cols
                    .push(format!("{expr} AS \"{}__{esc_field}\"", self.esc_alias));
                Ok(true)
            }
            ObjectFieldBinding::DirectProperty(prop) => {
                self.append_direct_property(ctx, &esc_field, prop)
            }
            ObjectFieldBinding::FoldedChildMetric {
                agg_op,
                edge_type,
                direction,
                child_type,
                child_metric,
                ..
            } => {
                let spec = FoldChildSpec {
                    fold_idx: self.fold_idx,
                    agg_op: *agg_op,
                    edge_type,
                    direction: *direction,
                    child_type,
                    child_metric,
                };
                let Some(fold_out) = compile_mapped_fold_join(ctx, self.main_map, &spec)? else {
                    return Ok(false);
                };
                let fold_alias = format!("__fold_{}", self.fold_idx);
                self.ctes.extend(fold_out.ctes);
                self.join_clauses.push(fold_out.join_sql);
                self.proj_cols.push(format!(
                    "\"{fold_alias}\".\"__val\" AS \"{}__{esc_field}\"",
                    self.esc_alias
                ));
                push_unique(&mut self.ref_nodes, child_type);
                push_unique(&mut self.ref_edges, edge_type);
                push_unique(&mut self.ref_rels, &fold_out.child_relation);
                if let Some(ref live_ref) = fold_out.live_source {
                    push_unique(&mut self.fed_sources, live_ref);
                }
                self.fold_idx = self.fold_idx.saturating_add(1);
                Ok(true)
            }
        }
    }

    fn append_direct_property(
        &mut self,
        ctx: ObjectBuildCtx<'_>,
        esc_field: &str,
        prop: &PropertySpec,
    ) -> Result<bool, AppError> {
        if let Some(col_name) = self
            .main_map
            .attributes
            .get(&prop.name)
            .or_else(|| self.main_map.metrics.get(&prop.name))
        {
            self.proj_cols.push(format!(
                "\"__m\".\"{}\" AS \"{}__{esc_field}\"",
                escape_ident(col_name),
                self.esc_alias
            ));
            return Ok(true);
        }
        let Some((s_idx, (s_map, s_src, s_col))) =
            self.side_maps
                .iter()
                .enumerate()
                .find_map(|(idx, (sm, ssrc))| {
                    sm.attributes
                        .get(&prop.name)
                        .or_else(|| sm.metrics.get(&prop.name))
                        .map(|col| (idx, (*sm, ssrc, col)))
                })
        else {
            return Ok(false);
        };
        let side_cte_name = format!("__axql_src_side_{s_idx}");
        let side_alias = format!("__side_{s_idx}");
        if self.side_cte_created.get(s_idx) == Some(&false) {
            self.ctes.push(build_governed_mapped_source_cte(
                &side_cte_name,
                s_map,
                s_src,
                Some(self.main_spec),
                ctx.policy,
                ctx.reveal_pii,
                ctx.has_pii_raw_read,
            )?);
            self.join_clauses.push(format!(
                " LEFT JOIN \"{side_cte_name}\" AS \"{side_alias}\" ON CAST(\"__m\".\"{}\" AS VARCHAR) = CAST(\"{side_alias}\".\"{}\" AS VARCHAR)",
                escape_ident(&self.main_map.key_column),
                escape_ident(&s_map.key_column)
            ));
            push_unique(&mut self.ref_rels, s_src.relation_label());
            if let Some(live_ref) = s_src.live_canonical_ref() {
                push_unique(&mut self.fed_sources, live_ref);
            }
            if let Some(flag) = self.side_cte_created.get_mut(s_idx) {
                *flag = true;
            }
        }
        self.proj_cols.push(format!(
            "\"{side_alias}\".\"{}\" AS \"{}__{esc_field}\"",
            escape_ident(s_col),
            self.esc_alias
        ));
        Ok(true)
    }
}

fn try_build_mapped_dataset_object_ctes(
    ctx: ObjectBuildCtx<'_>,
    main_spec: &NodeTypeSpec,
    alias: &str,
    bindings: &BTreeMap<String, ObjectFieldBinding>,
) -> Result<Option<ObjectCtePlan>, AppError> {
    let all_main_maps = resolve_active_mappings(ctx.schema_doc, ctx.catalog, &main_spec.name);
    let Some((main_map, main_src)) = all_main_maps.first() else {
        return Ok(None);
    };
    let side_maps = all_main_maps.get(1..).unwrap_or(&[]);

    let esc_alias = escape_ident(alias);
    let mut fed_sources = Vec::new();
    if let Some(live_ref) = main_src.live_canonical_ref() {
        push_unique(&mut fed_sources, live_ref);
    }
    let main_src_cte = build_governed_mapped_source_cte(
        "__axql_src_main",
        main_map,
        main_src,
        Some(main_spec),
        ctx.policy,
        ctx.reveal_pii,
        ctx.has_pii_raw_read,
    )?;

    let mut acc = MappedObjectPlanAcc {
        main_spec,
        main_map,
        side_maps,
        proj_cols: vec![format!(
            "CAST(\"__m\".\"{}\" AS VARCHAR) AS \"{esc_alias}____entity_id\"",
            escape_ident(&main_map.key_column)
        )],
        esc_alias,
        ctes: vec![main_src_cte],
        ref_nodes: vec![main_spec.name.clone()],
        ref_edges: Vec::new(),
        ref_rels: vec![String::from(main_src.relation_label())],
        fed_sources,
        side_cte_created: vec![false; side_maps.len()],
        join_clauses: Vec::new(),
        fold_idx: 0,
    };

    for (field_key, binding) in bindings {
        if !acc.append_binding(ctx, field_key, binding)? {
            return Ok(None);
        }
    }

    let base_sql = format!(
        "SELECT {} FROM \"__axql_src_main\" AS \"__m\"{}",
        acc.proj_cols.join(", "),
        acc.join_clauses.join(""),
    );
    acc.ctes.push(parse_cte("__axql_base", &base_sql)?);

    Ok(Some(ObjectCtePlan {
        ctes: acc.ctes,
        referenced_node_types: acc.ref_nodes,
        referenced_edge_types: acc.ref_edges,
        referenced_relations: acc.ref_rels,
        federated_live_sources: acc.fed_sources,
        folded_child_tiers: acc.fold_idx > 0,
    }))
}

struct MappedFoldJoinOut {
    ctes: Vec<Cte>,
    join_sql: String,
    child_relation: String,
    live_source: Option<String>,
}

fn compile_mapped_fold_join(
    ctx: ObjectBuildCtx<'_>,
    main_map: &MappingSpec,
    spec: &FoldChildSpec<'_>,
) -> Result<Option<MappedFoldJoinOut>, AppError> {
    let child_maps = resolve_active_mappings(ctx.schema_doc, ctx.catalog, spec.child_type);
    let Some((child_map, child_src)) = child_maps.first() else {
        return Ok(None);
    };
    let metric_col = if spec.agg_op == AggFn::Count && spec.child_metric.is_empty() {
        &child_map.key_column
    } else if let Some(c) = child_map
        .metrics
        .get(spec.child_metric)
        .or_else(|| child_map.attributes.get(spec.child_metric))
    {
        c
    } else {
        return Ok(None);
    };

    let (main_join_col, child_group_col) = if let Some(link) = child_map
        .links
        .iter()
        .find(|l| l.link_type == spec.edge_type && l.target_type == main_map.node_type)
    {
        (
            main_map.key_column.as_str(),
            link.target_key_column.as_str(),
        )
    } else if let Some(link) = main_map
        .links
        .iter()
        .find(|l| l.link_type == spec.edge_type && l.target_type == child_map.node_type)
    {
        (
            link.target_key_column.as_str(),
            child_map.key_column.as_str(),
        )
    } else {
        return Ok(None);
    };

    let child_spec = ctx
        .schema_doc
        .node_types
        .iter()
        .find(|nt| nt.name.eq_ignore_ascii_case(spec.child_type));
    let src_cte_name = format!("__axql_src_fold_{}", spec.fold_idx);
    let src_cte = build_governed_mapped_source_cte(
        &src_cte_name,
        child_map,
        child_src,
        child_spec,
        ctx.policy,
        ctx.reveal_pii,
        ctx.has_pii_raw_read,
    )?;

    let edge_denied = ctx.policy.is_some_and(|pol| {
        !pol.bypass_row_policies
            && lookup_edge_policy(pol, spec.edge_type)
                .and_then(|ep| ep.duckdb_row_filter.as_deref())
                .is_some_and(|f| f.trim().eq_ignore_ascii_case("FALSE"))
    });
    let where_edge = if edge_denied { " WHERE FALSE" } else { "" };

    let cte_name = format!("__axql_fold_{}", spec.fold_idx);
    let fold_alias = format!("__fold_{}", spec.fold_idx);
    let agg_expr = render_agg_sql(
        spec.agg_op,
        &format!("\"__c\".\"{}\"", escape_ident(metric_col)),
    );
    let fold_sql = format!(
        "SELECT CAST(\"__c\".\"{cg}\" AS VARCHAR) AS \"__join_key\", {agg_expr} AS \"__val\" \
         FROM \"{src_cte_name}\" AS \"__c\"{where_edge} GROUP BY CAST(\"__c\".\"{cg}\" AS VARCHAR)",
        cg = escape_ident(child_group_col),
    );
    let fold_cte = parse_cte(&cte_name, &fold_sql)?;
    let join_sql = format!(
        " LEFT JOIN \"{cte_name}\" AS \"{fold_alias}\" ON CAST(\"__m\".\"{}\" AS VARCHAR) = \"{fold_alias}\".\"__join_key\"",
        escape_ident(main_join_col)
    );
    Ok(Some(MappedFoldJoinOut {
        ctes: vec![src_cte, fold_cte],
        join_sql,
        child_relation: String::from(child_src.relation_label()),
        live_source: child_src.live_canonical_ref().map(String::from),
    }))
}

struct AxNodesObjectPlanAcc<'a> {
    main_spec: &'a NodeTypeSpec,
    side_maps: Vec<(&'a MappingSpec, ResolvedMappedSource)>,
    esc_alias: String,
    ctes: Vec<Cte>,
    ref_nodes: Vec<String>,
    ref_edges: Vec<String>,
    ref_rels: Vec<String>,
    fed_sources: Vec<String>,
    side_cte_created: Vec<bool>,
    join_clauses: Vec<String>,
    proj_cols: Vec<String>,
    fold_idx: usize,
}

impl AxNodesObjectPlanAcc<'_> {
    fn append_binding(
        &mut self,
        ctx: ObjectBuildCtx<'_>,
        field_key: &str,
        binding: &ObjectFieldBinding,
    ) -> Result<(), AppError> {
        let esc_field = escape_ident(field_key);
        match binding {
            ObjectFieldBinding::Builtin(b) => {
                let esc_b = escape_ident(b);
                self.proj_cols.push(format!(
                    "\"__n\".\"{esc_b}\" AS \"{}__{esc_field}\"",
                    self.esc_alias
                ));
            }
            ObjectFieldBinding::DirectProperty(prop) => {
                self.append_direct_property(ctx, &esc_field, prop)?;
            }
            ObjectFieldBinding::FoldedChildMetric {
                agg_op,
                edge_type,
                direction,
                child_type,
                child_metric,
                ..
            } => {
                let spec = FoldChildSpec {
                    fold_idx: self.fold_idx,
                    agg_op: *agg_op,
                    edge_type,
                    direction: *direction,
                    child_type,
                    child_metric,
                };
                let fold_alias = format!("__fold_{}", self.fold_idx);
                if let Some(mapped_child_fold) =
                    try_build_hybrid_ax_node_mapped_child_fold(ctx, &self.main_spec.name, &spec)?
                {
                    self.ctes.extend(mapped_child_fold.ctes);
                    self.join_clauses.push(mapped_child_fold.join_sql);
                    self.proj_cols.push(format!(
                        "\"{fold_alias}\".\"__val\" AS \"{}__{esc_field}\"",
                        self.esc_alias
                    ));
                    push_unique(&mut self.ref_nodes, child_type);
                    push_unique(&mut self.ref_edges, edge_type);
                    push_unique(&mut self.ref_rels, &mapped_child_fold.child_relation);
                    if let Some(ref live_ref) = mapped_child_fold.live_source {
                        push_unique(&mut self.fed_sources, live_ref);
                    }
                } else {
                    let (fold_cte, join_sql) = build_ax_nodes_fold_cte(&spec, ctx.policy)?;
                    self.ctes.push(fold_cte);
                    self.join_clauses.push(join_sql);
                    self.proj_cols.push(format!(
                        "\"{fold_alias}\".\"__val\" AS \"{}__{esc_field}\"",
                        self.esc_alias
                    ));
                    push_unique(&mut self.ref_nodes, child_type);
                    push_unique(&mut self.ref_edges, edge_type);
                    push_unique(&mut self.ref_rels, "ax.links");
                }
                self.fold_idx = self.fold_idx.saturating_add(1);
            }
        }
        Ok(())
    }

    fn append_direct_property(
        &mut self,
        ctx: ObjectBuildCtx<'_>,
        esc_field: &str,
        prop: &PropertySpec,
    ) -> Result<(), AppError> {
        if let Some((s_idx, (s_map, s_src, s_col))) =
            self.side_maps
                .iter()
                .enumerate()
                .find_map(|(idx, (sm, ssrc))| {
                    sm.attributes
                        .get(&prop.name)
                        .or_else(|| sm.metrics.get(&prop.name))
                        .map(|col| (idx, (*sm, ssrc.clone(), col.clone())))
                })
        {
            let side_cte_name = format!("__axql_src_side_{s_idx}");
            let side_alias = format!("__side_{s_idx}");
            if self.side_cte_created.get(s_idx) == Some(&false) {
                self.ctes.push(build_governed_mapped_source_cte(
                    &side_cte_name,
                    s_map,
                    &s_src,
                    Some(self.main_spec),
                    ctx.policy,
                    ctx.reveal_pii,
                    ctx.has_pii_raw_read,
                )?);
                self.join_clauses.push(format!(
                    " LEFT JOIN \"{side_cte_name}\" AS \"{side_alias}\" ON \"__n\".\"node_key\" = CAST(\"{side_alias}\".\"{}\" AS VARCHAR)",
                    escape_ident(&s_map.key_column)
                ));
                push_unique(&mut self.ref_rels, s_src.relation_label());
                if let Some(live_ref) = s_src.live_canonical_ref() {
                    push_unique(&mut self.fed_sources, live_ref);
                }
                if let Some(flag) = self.side_cte_created.get_mut(s_idx) {
                    *flag = true;
                }
            }
            self.proj_cols.push(format!(
                "\"{side_alias}\".\"{}\" AS \"{}__{esc_field}\"",
                escape_ident(&s_col),
                self.esc_alias
            ));
        } else {
            let expr = ax_node_property_sql(
                "__n",
                &self.main_spec.name,
                prop,
                ctx.policy,
                ctx.reveal_pii,
                ctx.has_pii_raw_read,
            );
            self.proj_cols
                .push(format!("{expr} AS \"{}__{esc_field}\"", self.esc_alias));
        }
        Ok(())
    }
}

fn build_ax_nodes_object_ctes(
    ctx: ObjectBuildCtx<'_>,
    main_spec: &NodeTypeSpec,
    alias: &str,
    bindings: &BTreeMap<String, ObjectFieldBinding>,
) -> Result<ObjectCtePlan, AppError> {
    let esc_alias = escape_ident(alias);
    let side_maps = resolve_active_mappings(ctx.schema_doc, ctx.catalog, &main_spec.name);
    let side_len = side_maps.len();
    let mut acc = AxNodesObjectPlanAcc {
        main_spec,
        side_maps,
        proj_cols: vec![format!("\"__n\".\"id\" AS \"{esc_alias}____entity_id\"")],
        esc_alias,
        ctes: Vec::new(),
        ref_nodes: vec![main_spec.name.clone()],
        ref_edges: Vec::new(),
        ref_rels: vec![String::from("ax.nodes")],
        fed_sources: Vec::new(),
        side_cte_created: vec![false; side_len],
        join_clauses: Vec::new(),
        fold_idx: 0,
    };

    for (field_key, binding) in bindings {
        acc.append_binding(ctx, field_key, binding)?;
    }

    let escaped_type = main_spec.name.replace('\'', "''");
    let base_sql = format!(
        "SELECT {} FROM ax.nodes AS \"__n\"{} WHERE \"__n\".\"type_name\" = '{escaped_type}'",
        acc.proj_cols.join(", "),
        acc.join_clauses.join("")
    );
    acc.ctes.push(parse_cte("__axql_base", &base_sql)?);

    Ok(ObjectCtePlan {
        ctes: acc.ctes,
        referenced_node_types: acc.ref_nodes,
        referenced_edge_types: acc.ref_edges,
        referenced_relations: acc.ref_rels,
        federated_live_sources: acc.fed_sources,
        folded_child_tiers: acc.fold_idx > 0,
    })
}

fn try_build_hybrid_ax_node_mapped_child_fold(
    ctx: ObjectBuildCtx<'_>,
    main_type_name: &str,
    spec: &FoldChildSpec<'_>,
) -> Result<Option<MappedFoldJoinOut>, AppError> {
    let child_maps = resolve_active_mappings(ctx.schema_doc, ctx.catalog, spec.child_type);
    let Some((child_map, child_src)) = child_maps.first() else {
        return Ok(None);
    };
    let Some(link) = child_map.links.iter().find(|l| {
        l.link_type.eq_ignore_ascii_case(spec.edge_type)
            && l.target_type.eq_ignore_ascii_case(main_type_name)
    }) else {
        return Ok(None);
    };
    let metric_col = if spec.agg_op == AggFn::Count && spec.child_metric.is_empty() {
        &child_map.key_column
    } else if let Some(c) = child_map
        .metrics
        .get(spec.child_metric)
        .or_else(|| child_map.attributes.get(spec.child_metric))
    {
        c
    } else {
        return Ok(None);
    };

    let child_spec = ctx
        .schema_doc
        .node_types
        .iter()
        .find(|nt| nt.name.eq_ignore_ascii_case(spec.child_type));
    let src_cte_name = format!("__axql_src_fold_{}", spec.fold_idx);
    let src_cte = build_governed_mapped_source_cte(
        &src_cte_name,
        child_map,
        child_src,
        child_spec,
        ctx.policy,
        ctx.reveal_pii,
        ctx.has_pii_raw_read,
    )?;

    let cte_name = format!("__axql_fold_{}", spec.fold_idx);
    let fold_alias = format!("__fold_{}", spec.fold_idx);
    let agg_expr = render_agg_sql(
        spec.agg_op,
        &format!("\"__c\".\"{}\"", escape_ident(metric_col)),
    );
    let fold_sql = format!(
        "SELECT CAST(\"__c\".\"{cg}\" AS VARCHAR) AS \"__join_key\", {agg_expr} AS \"__val\" \
         FROM \"{src_cte_name}\" AS \"__c\" GROUP BY CAST(\"__c\".\"{cg}\" AS VARCHAR)",
        cg = escape_ident(&link.target_key_column),
    );
    let fold_cte = parse_cte(&cte_name, &fold_sql)?;
    let join_sql = format!(
        " LEFT JOIN \"{cte_name}\" AS \"{fold_alias}\" ON \"__n\".\"node_key\" = \"{fold_alias}\".\"__join_key\""
    );
    Ok(Some(MappedFoldJoinOut {
        ctes: vec![src_cte, fold_cte],
        join_sql,
        child_relation: String::from(child_src.relation_label()),
        live_source: child_src.live_canonical_ref().map(String::from),
    }))
}

fn build_ax_nodes_fold_cte(
    spec: &FoldChildSpec<'_>,
    policy: Option<&PolicyContext>,
) -> Result<(Cte, String), AppError> {
    let cte_name = format!("__axql_fold_{}", spec.fold_idx);
    let fold_alias = format!("__fold_{}", spec.fold_idx);
    let (parent_fk, child_fk) = match spec.direction {
        LinkDirection::Out => ("src_node_id", "dst_node_id"),
        LinkDirection::In => ("dst_node_id", "src_node_id"),
    };
    let val_expr = if spec.agg_op == AggFn::Count && spec.child_metric.is_empty() {
        String::from("\"__c\".\"id\"")
    } else {
        let escaped_m = spec.child_metric.replace('\'', "''");
        format!("TRY_CAST(json_extract_string(\"__c\".\"metrics\", '$.{escaped_m}') AS DOUBLE)")
    };
    let agg_sql = render_agg_sql(spec.agg_op, &val_expr);
    let escaped_edge = spec.edge_type.replace('\'', "''");
    let escaped_child = spec.child_type.replace('\'', "''");
    let links_source = build_governed_ax_links_subquery(spec.edge_type, policy);
    let body = format!(
        "SELECT \"__l\".\"{parent_fk}\" AS \"__join_key\", {agg_sql} AS \"__val\" \
         FROM {links_source} AS \"__l\" \
         INNER JOIN ax.nodes AS \"__c\" ON \"__c\".\"id\" = \"__l\".\"{child_fk}\" \
         WHERE \"__l\".\"link_type\" = '{escaped_edge}' AND \"__c\".\"type_name\" = '{escaped_child}' \
         GROUP BY \"__l\".\"{parent_fk}\""
    );
    let cte = parse_cte(&cte_name, &body)?;
    let join_sql = format!(
        " LEFT JOIN \"{cte_name}\" AS \"{fold_alias}\" ON \"__n\".\"id\" = \"{fold_alias}\".\"__join_key\""
    );
    Ok((cte, join_sql))
}

pub(crate) fn build_governed_ax_links_subquery(
    edge_type: &str,
    policy: Option<&PolicyContext>,
) -> String {
    let escaped_edge = edge_type.replace('\'', "''");
    if let Some(pol) = policy
        && !pol.bypass_row_policies
        && let Some(edge_pol) = lookup_edge_policy(pol, edge_type)
        && let Some(ref ef) = edge_pol.duckdb_row_filter
    {
        return format!(
            "(SELECT * FROM ax.links WHERE \"link_type\" = '{escaped_edge}' AND ({ef}))"
        );
    }
    String::from("ax.links")
}

pub(crate) fn ax_node_property_sql(
    table_alias: &str,
    type_name: &str,
    prop: &PropertySpec,
    policy: Option<&PolicyContext>,
    reveal_pii: bool,
    has_pii_raw_read: bool,
) -> String {
    let escaped_p = prop.name.replace('\'', "''");
    let esc_tbl = escape_ident(table_alias);
    let mask_rule =
        resolve_effective_property_mask(type_name, prop, policy, reveal_pii, has_pii_raw_read);
    if prop.kind == PropertyKind::Metric {
        let raw_metric = format!("json_extract_string(\"{esc_tbl}\".\"metrics\", '$.{escaped_p}')");
        if let Some(udf) = mask_rule_udf(mask_rule) {
            return format!("{udf}({raw_metric})");
        }
        return format!("TRY_CAST({raw_metric} AS DOUBLE)");
    }
    let raw_str = format!("json_extract_string(\"{esc_tbl}\".\"properties\", '$.{escaped_p}')");
    if let Some(udf) = mask_rule_udf(mask_rule) {
        return format!("{udf}({raw_str})");
    }
    cast_unmasked_json_str(&raw_str, prop.data_type)
}

pub(crate) fn ax_edge_property_sql(
    table_alias: &str,
    edge_spec: &EdgeTypeSpec,
    prop: &PropertySpec,
    policy: Option<&PolicyContext>,
    reveal_pii: bool,
    has_pii_raw_read: bool,
) -> String {
    let escaped_p = prop.name.replace('\'', "''");
    let esc_tbl = escape_ident(table_alias);
    let mask_rule = resolve_effective_edge_property_mask(
        &edge_spec.name,
        prop,
        policy,
        reveal_pii,
        has_pii_raw_read,
    );
    if prop.kind == PropertyKind::Metric {
        let raw_metric = format!("json_extract_string(\"{esc_tbl}\".\"metrics\", '$.{escaped_p}')");
        if let Some(udf) = mask_rule_udf(mask_rule) {
            return format!("{udf}({raw_metric})");
        }
        return format!("TRY_CAST({raw_metric} AS DOUBLE)");
    }
    let raw_str = format!("json_extract_string(\"{esc_tbl}\".\"properties\", '$.{escaped_p}')");
    if let Some(udf) = mask_rule_udf(mask_rule) {
        return format!("{udf}({raw_str})");
    }
    cast_unmasked_json_str(&raw_str, prop.data_type)
}

fn cast_unmasked_json_str(raw_str: &str, data_type: DataType) -> String {
    match data_type {
        DataType::Int64 => format!("TRY_CAST({raw_str} AS BIGINT)"),
        DataType::Float64 | DataType::Decimal => format!("TRY_CAST({raw_str} AS DOUBLE)"),
        DataType::Boolean => format!("TRY_CAST({raw_str} AS BOOLEAN)"),
        DataType::Date => format!("TRY_CAST({raw_str} AS DATE)"),
        DataType::Timestamp => format!("TRY_CAST({raw_str} AS TIMESTAMPTZ)"),
        _ => String::from(raw_str),
    }
}

pub(crate) fn resolve_effective_property_mask(
    type_name: &str,
    prop: &PropertySpec,
    policy: Option<&PolicyContext>,
    reveal_pii: bool,
    has_pii_raw_read: bool,
) -> MaskRule {
    if let Some(pol) = policy
        && let Some(nt_pol) = lookup_node_policy_in_ctx(pol, type_name)
    {
        if let Some(&rule) = nt_pol.property_masks.get(&prop.name).or_else(|| {
            nt_pol
                .property_masks
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&prop.name))
                .map(|(_, v)| v)
        }) {
            return rule;
        }
        if reveal_pii && (has_pii_raw_read || pol.reveal_pii_authorized) {
            return MaskRule::None;
        }
        return default_mask_for_pii(prop.pii_category);
    }
    if reveal_pii && has_pii_raw_read {
        return MaskRule::None;
    }
    default_mask_for_pii(prop.pii_category)
}

pub(crate) fn resolve_effective_edge_property_mask(
    edge_type_name: &str,
    prop: &PropertySpec,
    policy: Option<&PolicyContext>,
    reveal_pii: bool,
    has_pii_raw_read: bool,
) -> MaskRule {
    if let Some(pol) = policy
        && let Some(et_pol) = lookup_edge_policy(pol, edge_type_name)
    {
        if let Some(&rule) = et_pol.property_masks.get(&prop.name).or_else(|| {
            et_pol
                .property_masks
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&prop.name))
                .map(|(_, v)| v)
        }) {
            return rule;
        }
        if reveal_pii && (has_pii_raw_read || pol.reveal_pii_authorized) {
            return MaskRule::None;
        }
        return default_mask_for_pii(prop.pii_category);
    }
    if reveal_pii && has_pii_raw_read {
        return MaskRule::None;
    }
    default_mask_for_pii(prop.pii_category)
}

const fn default_mask_for_pii(cat: PiiCategory) -> MaskRule {
    match cat {
        PiiCategory::None => MaskRule::None,
        PiiCategory::Phone => MaskRule::MaskPhone,
        PiiCategory::IdCard => MaskRule::MaskIdCard,
        PiiCategory::Email => MaskRule::MaskEmail,
        PiiCategory::BankCard => MaskRule::MaskBankCard,
        PiiCategory::Name => MaskRule::MaskName,
        PiiCategory::Address => MaskRule::MaskAddress,
        PiiCategory::Secret => MaskRule::Redact,
    }
}

const fn mask_rule_udf(rule: MaskRule) -> Option<&'static str> {
    match rule {
        MaskRule::None => None,
        MaskRule::MaskPhone => Some("ax_mask_phone"),
        MaskRule::MaskIdCard => Some("ax_mask_id_card"),
        MaskRule::MaskEmail => Some("ax_mask_email"),
        MaskRule::MaskBankCard => Some("ax_mask_bank_card"),
        MaskRule::MaskName => Some("ax_mask_name"),
        MaskRule::MaskAddress => Some("ax_mask_address"),
        MaskRule::HmacHash => Some("ax_mask_hmac_hash"),
        MaskRule::Redact => Some("ax_mask_redact"),
    }
}

fn render_agg_sql(op: AggFn, expr: &str) -> String {
    match op {
        AggFn::Sum => format!("SUM({expr})"),
        AggFn::Avg => format!("AVG({expr})"),
        AggFn::Count => format!("COUNT({expr})"),
        AggFn::CountDistinct => format!("COUNT(DISTINCT {expr})"),
        AggFn::Min => format!("MIN({expr})"),
        AggFn::Max => format!("MAX({expr})"),
        AggFn::Median => format!("MEDIAN({expr})"),
        AggFn::Last => format!("ANY_VALUE({expr})"),
    }
}

fn mapped_builtin_expr(builtin: &str, map: &MappingSpec, type_name: &str) -> String {
    let key_col = format!("\"__m\".\"{}\"", escape_ident(&map.key_column));
    match builtin {
        "id" | "node_key" => format!("CAST({key_col} AS VARCHAR)"),
        "title" => {
            if let Some(col) = map
                .title
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                && !col.contains('{')
            {
                format!("CAST(\"__m\".\"{}\" AS VARCHAR)", escape_ident(col))
            } else {
                format!("CAST({key_col} AS VARCHAR)")
            }
        }
        "type_name" => format!("'{}'", type_name.replace('\'', "''")),
        _ => String::from("CURRENT_TIMESTAMP"),
    }
}

pub(crate) fn escape_ident(ident: &str) -> String {
    ident.replace('"', "\"\"")
}

pub(crate) fn push_unique(vec: &mut Vec<String>, val: &str) {
    if !vec.iter().any(|existing| existing == val) {
        vec.push(String::from(val));
    }
}

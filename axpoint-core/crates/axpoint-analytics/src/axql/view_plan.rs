//! `FROM VIEW(<slug> [, param = $p | literal, ...]) [AS] <alias>` parameterized business view
//! expander and `DuckDB` CTE compiler (`02-STEP42` §42.1).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

use axpoint_domain::AppError;
use axpoint_domain::analytics::{AxqlCompilePlan, QueryParamSpec};
use axpoint_domain::enums::DataType;
use sqlparser::ast::{
    Cte, Expr, GroupByExpr, Ident, InTarget, ObjectName, OrderByExpr, Query, Select, SelectItem,
    SetExpr, Statement, TableAlias, TableFactor, TableWithJoins, Value, ValueWithSpan, VisitMut,
    VisitorMut, With,
};
use sqlparser::dialect::DuckDbDialect;
use sqlparser::parser::Parser;

use crate::axql::fanout_guard::{parse_cte, restore_order_by_exprs};
use crate::axql::object_plan::escape_ident;
use crate::axql::parser::{ViewArgValue, bad_axql, is_valid_ident};
use crate::sql_guard::{RegisteredViewSpec, TenantCatalog, json_value_to_sql_expr};

/// Input bundle for [`rewrite_view_query`].
#[derive(Clone, Copy)]
pub struct ViewRewriteInput<'a> {
    /// Target registered view slug.
    pub slug: &'a str,
    /// Call-site `param = value` bindings from `FROM VIEW(...)`.
    pub args: &'a [(String, ViewArgValue)],
    /// Bound SQL table alias in the outer query.
    pub alias: &'a str,
    /// Normalized outer request parameters (`req.params` without `$`/`:`).
    pub outer_params: &'a BTreeMap<String, serde_json::Value>,
    /// Tenant catalog holding `registered_views`.
    pub catalog: &'a TenantCatalog,
}

/// Expands `FROM VIEW(<slug>, ...)` into `WITH "__view_<alias>" AS (<bound_view_sql>) SELECT ...`
/// so `DuckDB` automatically pushes outer `WHERE` filters down into the guarded view CTE (`02-STEP42` §42.1).
///
/// # Errors
/// - Returns `AppError::BadRequest` (`AXQL_UNMAPPED_SYMBOL`) if `slug` is unknown, disabled, or
///   an unprojected column / wildcard is referenced.
/// - Returns `AppError::BadRequest` (`SQL_REJECTED` or `JOIN_PATH_UNGROUNDED`) on invalid/missing
///   parameters, type mismatches, or forbidden subqueries.
pub fn rewrite_view_query(
    query: &mut Query,
    mut order_by_exprs: Vec<OrderByExpr>,
    select_aliases: &BTreeSet<String>,
    inp: ViewRewriteInput<'_>,
) -> Result<(String, AxqlCompilePlan), AppError> {
    let Some(view_spec) = inp.catalog.registered_view(inp.slug) else {
        return Err(bad_axql(
            "AXQL_UNMAPPED_SYMBOL",
            format!(
                "AXQL_UNMAPPED_SYMBOL: unknown registered view '{}'",
                inp.slug
            ),
        ));
    };
    if !view_spec.enabled {
        return Err(bad_axql(
            "AXQL_UNMAPPED_SYMBOL",
            format!(
                "AXQL_UNMAPPED_SYMBOL: registered view '{}' is disabled",
                view_spec.slug
            ),
        ));
    }

    let bound_params = resolve_view_parameters(view_spec, inp.args, inp.outer_params)?;
    let (bound_view_sql, known_cols_opt) =
        compile_bound_view_template(&view_spec.sql_template, &bound_params, inp.catalog)?;

    let cte_name = format!("__view_{}", inp.alias);
    let view_cte: Cte = parse_cte(&cte_name, &bound_view_sql)?;

    let SetExpr::Select(ref mut select_box) = *query.body else {
        return Err(bad_axql("SQL_REJECTED", "expected SELECT"));
    };
    let select = select_box.as_mut();

    validate_and_retarget_outer_view_select(
        select,
        &mut order_by_exprs,
        inp.alias,
        known_cols_opt.as_ref(),
        select_aliases,
    )?;

    select.from = vec![TableWithJoins {
        relation: TableFactor::Table {
            name: ObjectName::from(vec![Ident::with_quote('"', cte_name)]),
            alias: Some(TableAlias {
                explicit: true,
                name: Ident::with_quote('"', inp.alias),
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
        recursive: false,
        cte_tables: vec![view_cte],
    });
    restore_order_by_exprs(&mut query.order_by, order_by_exprs);

    let sql = query.to_string();
    let plan = AxqlCompilePlan {
        compiled_sql: sql.clone(),
        referenced_views: vec![view_spec.slug.clone()],
        ..AxqlCompilePlan::default()
    };
    Ok((sql, plan))
}

fn resolve_view_parameters(
    view_spec: &RegisteredViewSpec,
    args: &[(String, ViewArgValue)],
    outer_params: &BTreeMap<String, serde_json::Value>,
) -> Result<BTreeMap<String, serde_json::Value>, AppError> {
    let mut resolved = BTreeMap::new();
    for decl in &view_spec.params_schema {
        let clean = decl
            .name
            .trim()
            .strip_prefix('$')
            .or_else(|| decl.name.trim().strip_prefix(':'))
            .unwrap_or(decl.name.trim());
        if let Some(ref def_val) = decl.default {
            validate_param_type(clean, def_val, decl.data_type)?;
            resolved.insert(String::from(clean), def_val.clone());
        }
    }

    for (arg_key, arg_val) in args {
        let matched_decl = view_spec.params_schema.iter().find(|p| {
            let clean = p
                .name
                .trim()
                .strip_prefix('$')
                .or_else(|| p.name.trim().strip_prefix(':'))
                .unwrap_or(p.name.trim());
            clean.eq_ignore_ascii_case(arg_key)
        });
        if !view_spec.params_schema.is_empty() && matched_decl.is_none() {
            return Err(bad_axql(
                "SQL_REJECTED",
                format!(
                    "unknown parameter '{}' for FROM VIEW({})",
                    arg_key, view_spec.slug
                ),
            ));
        }

        let val = match arg_val {
            ViewArgValue::Param(p) => outer_params.get(p).cloned().ok_or_else(|| {
                bad_axql(
                    "SQL_REJECTED",
                    format!(
                        "missing outer parameter '${p}' bound in FROM VIEW({})",
                        view_spec.slug
                    ),
                )
            })?,
            ViewArgValue::Literal(lit) => lit.to_json_value()?,
        };

        let canon_key = if let Some(decl) = matched_decl {
            let clean = decl
                .name
                .trim()
                .strip_prefix('$')
                .or_else(|| decl.name.trim().strip_prefix(':'))
                .unwrap_or(decl.name.trim());
            validate_param_type(clean, &val, decl.data_type)?;
            String::from(clean)
        } else {
            arg_key.clone()
        };
        resolved.insert(canon_key, val);
    }

    for decl in &view_spec.params_schema {
        let clean = decl
            .name
            .trim()
            .strip_prefix('$')
            .or_else(|| decl.name.trim().strip_prefix(':'))
            .unwrap_or(decl.name.trim());
        if !resolved.contains_key(clean) && is_param_required(decl) {
            return Err(bad_axql(
                "SQL_REJECTED",
                format!(
                    "missing required parameter '{clean}' for FROM VIEW({})",
                    view_spec.slug
                ),
            ));
        }
    }

    Ok(resolved)
}

const fn is_param_required(decl: &QueryParamSpec) -> bool {
    decl.default.is_none()
}

fn validate_param_type(
    name: &str,
    val: &serde_json::Value,
    expected: DataType,
) -> Result<(), AppError> {
    if val.is_null() {
        return Ok(());
    }
    let ok = match expected {
        DataType::String | DataType::Date | DataType::Timestamp => val.is_string(),
        DataType::Int64 => val.as_i64().is_some() || val.as_u64().is_some(),
        DataType::Float64 | DataType::Decimal => val.is_number(),
        DataType::Boolean => val.is_boolean(),
        _ => true,
    };
    if !ok {
        return Err(bad_axql(
            "SQL_REJECTED",
            format!(
                "parameter '{name}' in FROM VIEW expects type {}, got {val}",
                expected.as_str()
            ),
        ));
    }
    Ok(())
}

fn normalize_view_template_placeholders(raw_sql: &str) -> Result<String, AppError> {
    let trimmed = raw_sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(bad_axql(
            "SQL_REJECTED",
            "registered view SQL template is empty",
        ));
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut out = String::with_capacity(trimmed.len().saturating_add(8));
    let mut i = 0_usize;
    while let Some(&ch) = chars.get(i) {
        if ch == '\'' || ch == '"' {
            let quote = ch;
            out.push(quote);
            i = i.saturating_add(1);
            while let Some(&c) = chars.get(i) {
                out.push(c);
                i = i.saturating_add(1);
                if c == quote {
                    if chars.get(i) == Some(&quote) {
                        out.push(quote);
                        i = i.saturating_add(1);
                    } else {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == ';' {
            return Err(bad_axql(
                "SQL_REJECTED",
                "multiple statements are forbidden in registered view SQL template",
            ));
        }
        if ch == '$' {
            let mut j = i.saturating_add(1);
            let mut name = String::new();
            while let Some(&c) = chars.get(j) {
                if c.is_ascii_alphanumeric() || c == '_' {
                    name.push(c);
                    j = j.saturating_add(1);
                } else {
                    break;
                }
            }
            if !is_valid_ident(&name) {
                return Err(bad_axql(
                    "SQL_REJECTED",
                    format!("invalid placeholder '${name}' in registered view SQL template"),
                ));
            }
            out.push(':');
            out.push_str(&name);
            i = j;
            continue;
        }
        out.push(ch);
        i = i.saturating_add(1);
    }
    Ok(out)
}

fn compile_bound_view_template(
    raw_template: &str,
    bound_params: &BTreeMap<String, serde_json::Value>,
    catalog: &TenantCatalog,
) -> Result<(String, Option<BTreeSet<String>>), AppError> {
    let normalized = normalize_view_template_placeholders(raw_template)?;
    let mut stmts = Parser::parse_sql(&DuckDbDialect {}, &normalized).map_err(|err| {
        bad_axql(
            "SQL_REJECTED",
            format!("invalid registered view SQL template: {err}"),
        )
    })?;
    if stmts.len() != 1 {
        return Err(bad_axql(
            "SQL_REJECTED",
            "registered view SQL template must be a single SELECT query",
        ));
    }
    let Some(Statement::Query(mut view_q)) = stmts.pop() else {
        return Err(bad_axql(
            "SQL_REJECTED",
            "registered view SQL template must be a SELECT query",
        ));
    };

    let mut binder = ViewParamBinder {
        params: bound_params,
    };
    if let ControlFlow::Break(err) = VisitMut::visit(&mut view_q, &mut binder) {
        return Err(err);
    }

    let known_cols = extract_view_output_columns(&view_q, catalog);
    Ok((view_q.to_string(), known_cols))
}

struct ViewParamBinder<'a> {
    params: &'a BTreeMap<String, serde_json::Value>,
}

impl VisitorMut for ViewParamBinder<'_> {
    type Break = AppError;

    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<Self::Break> {
        if let Expr::Value(val_span) = expr
            && let Value::Placeholder(raw) = &val_span.value
        {
            let name = raw
                .strip_prefix(':')
                .or_else(|| raw.strip_prefix('$'))
                .unwrap_or(raw.as_str());
            let found = self.params.get(name).or_else(|| {
                self.params
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v)
            });
            let Some(val) = found else {
                return ControlFlow::Break(bad_axql(
                    "SQL_REJECTED",
                    format!("missing view parameter '{name}'"),
                ));
            };
            match json_value_to_sql_expr(val) {
                Ok(bound_expr) => *expr = bound_expr,
                Err(err) => return ControlFlow::Break(err),
            }
        }
        ControlFlow::Continue(())
    }

    fn post_visit_value(&mut self, value: &mut ValueWithSpan) -> ControlFlow<Self::Break> {
        if let Value::Placeholder(raw) = &value.value {
            let name = raw
                .strip_prefix(':')
                .or_else(|| raw.strip_prefix('$'))
                .unwrap_or(raw.as_str());
            let found = self.params.get(name).or_else(|| {
                self.params
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v)
            });
            let Some(val) = found else {
                return ControlFlow::Break(bad_axql(
                    "SQL_REJECTED",
                    format!("missing view parameter '{name}'"),
                ));
            };
            match json_value_to_sql_expr(val) {
                Ok(Expr::Value(v)) => *value = v,
                Ok(_) => {
                    return ControlFlow::Break(bad_axql(
                        "SQL_REJECTED",
                        "non-scalar view parameter in LIMIT/OFFSET",
                    ));
                }
                Err(err) => return ControlFlow::Break(err),
            }
        }
        ControlFlow::Continue(())
    }
}

fn extract_view_output_columns(query: &Query, catalog: &TenantCatalog) -> Option<BTreeSet<String>> {
    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };
    let mut cols = BTreeSet::new();
    for item in &select.projection {
        match item {
            SelectItem::ExprWithAlias { alias, .. } => {
                cols.insert(alias.value.to_ascii_lowercase());
            }
            SelectItem::UnnamedExpr(Expr::Identifier(id)) => {
                cols.insert(id.value.to_ascii_lowercase());
            }
            SelectItem::UnnamedExpr(Expr::CompoundIdentifier(parts)) => {
                let last = parts.last()?;
                cols.insert(last.value.to_ascii_lowercase());
            }
            SelectItem::Wildcard(_) => {
                if select.from.len() == 1
                    && let Some(twj) = select.from.first()
                    && twj.joins.is_empty()
                    && let TableFactor::Table { name, .. } = &twj.relation
                    && name.0.len() == 1
                    && let Some(ds_name) = name.0.first().and_then(|p| p.as_ident())
                    && let Some(ds) = catalog.dataset(&ds_name.value)
                    && !ds.columns.is_empty()
                {
                    cols.extend(ds.columns.keys().cloned());
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    (!cols.is_empty()).then_some(cols)
}

fn validate_and_retarget_outer_view_select(
    select: &mut Select,
    order_by_exprs: &mut [OrderByExpr],
    alias: &str,
    known_cols: Option<&BTreeSet<String>>,
    select_aliases: &BTreeSet<String>,
) -> Result<(), AppError> {
    let mut proj_vis = OuterViewVisitor {
        alias,
        known_cols,
        select_aliases,
        in_projection: true,
    };
    for item in &mut select.projection {
        match item {
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => {
                return Err(bad_axql(
                    "AXQL_UNMAPPED_SYMBOL",
                    "AXQL_UNMAPPED_SYMBOL: wildcard SELECT * is forbidden in AxQL; list explicit view fields",
                ));
            }
            SelectItem::UnnamedExpr(expr) => {
                let direct_name = match expr {
                    Expr::CompoundIdentifier(idents) => idents.last().map(|i| i.value.clone()),
                    Expr::Identifier(id) => Some(id.value.clone()),
                    _ => None,
                };
                if let ControlFlow::Break(err) = VisitMut::visit(expr, &mut proj_vis) {
                    return Err(err);
                }
                if let Some(col_alias) = direct_name {
                    *item = SelectItem::ExprWithAlias {
                        expr: expr.clone(),
                        alias: Ident::with_quote('"', escape_ident(&col_alias)),
                    };
                }
            }
            SelectItem::ExprWithAlias { expr, .. } | SelectItem::ExprWithAliases { expr, .. } => {
                if let ControlFlow::Break(err) = VisitMut::visit(expr, &mut proj_vis) {
                    return Err(err);
                }
            }
        }
    }

    let mut clause_vis = OuterViewVisitor {
        alias,
        known_cols,
        select_aliases,
        in_projection: false,
    };
    if let Some(ref mut w_expr) = select.selection {
        let mut where_vis = OuterViewVisitor {
            alias,
            known_cols,
            select_aliases: &BTreeSet::new(),
            in_projection: false,
        };
        if let ControlFlow::Break(err) = VisitMut::visit(w_expr, &mut where_vis) {
            return Err(err);
        }
    }
    if let GroupByExpr::Expressions(ref mut g_exprs, _) = select.group_by {
        for ge in g_exprs {
            if let ControlFlow::Break(err) = VisitMut::visit(ge, &mut clause_vis) {
                return Err(err);
            }
        }
    }
    if let Some(ref mut having) = select.having
        && let ControlFlow::Break(err) = VisitMut::visit(having, &mut clause_vis)
    {
        return Err(err);
    }
    for ob in order_by_exprs {
        if let ControlFlow::Break(err) = VisitMut::visit(&mut ob.expr, &mut clause_vis) {
            return Err(err);
        }
    }
    Ok(())
}

struct OuterViewVisitor<'a> {
    alias: &'a str,
    known_cols: Option<&'a BTreeSet<String>>,
    select_aliases: &'a BTreeSet<String>,
    in_projection: bool,
}

impl VisitorMut for OuterViewVisitor<'_> {
    type Break = AppError;

    fn pre_visit_query(&mut self, _query: &mut Query) -> ControlFlow<Self::Break> {
        ControlFlow::Break(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            "JOIN_PATH_UNGROUNDED: subqueries are forbidden in AxQL",
        ))
    }

    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<Self::Break> {
        if matches!(
            expr,
            Expr::Subquery(_)
                | Expr::Exists { .. }
                | Expr::In {
                    target: InTarget::Subquery(_) | InTarget::Table { .. },
                    ..
                }
        ) {
            return ControlFlow::Break(bad_axql(
                "JOIN_PATH_UNGROUNDED",
                "JOIN_PATH_UNGROUNDED: subqueries are forbidden in AxQL",
            ));
        }

        match expr {
            Expr::CompoundIdentifier(idents) => {
                let [tbl, col] = idents.as_slice() else {
                    return ControlFlow::Break(bad_axql(
                        "AXQL_UNMAPPED_SYMBOL",
                        "AXQL_UNMAPPED_SYMBOL: expected <alias>.<column> reference in FROM VIEW query",
                    ));
                };
                if !tbl.value.eq_ignore_ascii_case(self.alias) {
                    return ControlFlow::Break(bad_axql(
                        "AXQL_UNMAPPED_SYMBOL",
                        format!("AXQL_UNMAPPED_SYMBOL: unknown view alias '{}'", tbl.value),
                    ));
                }
                if let Some(cols) = self.known_cols
                    && !cols.contains(&col.value.to_ascii_lowercase())
                {
                    return ControlFlow::Break(bad_axql(
                        "AXQL_UNMAPPED_SYMBOL",
                        format!(
                            "AXQL_UNMAPPED_SYMBOL: column '{}' is not projected by view '{}'",
                            col.value, self.alias
                        ),
                    ));
                }
                let col_name = col.value.clone();
                *expr = Expr::CompoundIdentifier(vec![
                    Ident::with_quote('"', self.alias),
                    Ident::with_quote('"', col_name),
                ]);
            }
            Expr::Identifier(ident) => {
                let lower = ident.value.to_ascii_lowercase();
                if !self.in_projection && self.select_aliases.contains(&lower) {
                    return ControlFlow::Continue(());
                }
                if let Some(cols) = self.known_cols
                    && !cols.contains(&lower)
                {
                    return ControlFlow::Break(bad_axql(
                        "AXQL_UNMAPPED_SYMBOL",
                        format!(
                            "AXQL_UNMAPPED_SYMBOL: column '{}' is not projected by view '{}'",
                            ident.value, self.alias
                        ),
                    ));
                }
                let col_name = ident.value.clone();
                *expr = Expr::CompoundIdentifier(vec![
                    Ident::with_quote('"', self.alias),
                    Ident::with_quote('"', col_name),
                ]);
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

//! Conversational incremental `xBlueView` dashboard Copilot (`POST /api/xblueview/dashboards/{id}/copilot`)
//! with mandatory pre-mutation snapshot (`xv_dashboard_snapshots`), `temperature = 0.0` JSON Schema
//! constrained decoding, deterministic offline intent parser fallback, and `sql_guard` AST validation (`04-STEP44` §44.0).

use std::fmt::Write as _;

use axpoint_analytics::{GuardOptions, guard};
use axpoint_db::PgStore;
use axpoint_domain::AppError;
use axpoint_domain::enums::{Purpose, WidgetKind};
use axpoint_domain::json_schema::JsonSchemaSpec;
use axpoint_domain::ports::ViewRepository as _;
use axpoint_domain::view::{
    CreateWidgetRecordParams, DashboardDetail, DashboardPatchOp, DashboardPatchOpKind,
    LayoutUpdateItem, RefreshMode, UpdateWidgetRecordParams, ViewCopilotRequest,
    ViewCopilotResponse, WidgetDataSource, WidgetPosition, WidgetRecord,
};
use axpoint_llm::{LlmRouter, RouterTurnRequest, ToolChatMessage};
use axpoint_security::AuthPrincipal;
use axpoint_security::pii_local::redact_for_egress;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::ai_gen::{
    DashboardGenContext, collect_dashboard_gen_context_for_user, validate_widget_position,
};
use super::deps::compute_widget_deps;

/// System prompt tag identifying `xBlueView` incremental Copilot turns.
pub const VIEW_COPILOT_PURPOSE_TAG: &str = "PURPOSE:VIEW_COPILOT_PATCH";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CopilotEnvelope {
    ops: Vec<DashboardPatchOp>,
    summary: String,
}

/// Builds the strict Draft 2020-12 [`JsonSchemaSpec`] constraining `xBlueView` Copilot output (`temperature = 0.0`).
#[must_use]
pub fn view_copilot_response_schema() -> JsonSchemaSpec {
    JsonSchemaSpec::new_strict(
        "xblueview_copilot_patch",
        "Structured incremental widget patch operations for an xBlueView dashboard.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string" },
                "ops": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "op": {
                                "type": "string",
                                "enum": ["ADD_WIDGET", "UPDATE_WIDGET", "REMOVE_WIDGET", "REFLOW_LAYOUT"]
                            },
                            "widget_id": { "type": ["string", "null"] },
                            "widget_kind": {
                                "type": ["string", "null"],
                                "enum": [
                                    "KPI_CARD", "TABLE", "PIVOT_TABLE", "LINE_CHART", "BAR_CHART",
                                    "PIE_CHART", "SCATTER", "SANKEY", "HEATMAP", "GAUGE", "RADAR",
                                    "ALERT_LIST", "MARKDOWN_NOTE", null
                                ]
                            },
                            "title": { "type": ["string", "null"] },
                            "sql": { "type": ["string", "null"] },
                            "position": {
                                "anyOf": [
                                    { "type": "null" },
                                    {
                                        "type": "object",
                                        "properties": {
                                            "x": { "type": "integer" },
                                            "y": { "type": "integer" },
                                            "w": { "type": "integer" },
                                            "h": { "type": "integer" }
                                        },
                                        "required": ["x", "y", "w", "h"],
                                        "additionalProperties": false
                                    }
                                ]
                            }
                        },
                        "required": ["op", "widget_id", "widget_kind", "title", "sql", "position"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["summary", "ops"],
            "additionalProperties": false
        }),
    )
}

/// Executes an incremental `xBlueView` Copilot patch turn against `dashboard_id`:
/// 1. Validates prompt & loads current dashboard draft + tenant `sql_guard` catalog;
/// 2. Redacts PII from `req.prompt` and resolves [`DashboardPatchOp`]s via `LlmRouter` (`temperature = 0.0`,
///    strict JSON Schema) with deterministic rule-based intent parser fallback when offline;
/// 3. Validates every operation (target widget existence, 24-col grid bounds, `sql_guard` AST check);
/// 4. Persists a pre-mutation rollback snapshot in `xv_dashboard_snapshots`;
/// 5. Applies the incremental mutations and returns [`ViewCopilotResponse`].
///
/// # Errors
/// Returns `400` on empty prompt, invalid grid geometry, or `SQL_REJECTED`, `404` on unknown
/// dashboard/widget, or storage errors.
pub async fn run_view_copilot_patch(
    store: &PgStore,
    llm_router: &LlmRouter,
    principal: &AuthPrincipal,
    dashboard_id: Uuid,
    req: &ViewCopilotRequest,
) -> Result<ViewCopilotResponse, AppError> {
    let raw_prompt = req.prompt.trim();
    if raw_prompt.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "copilot prompt cannot be empty",
        ));
    }

    let detail = store
        .get_dashboard(&principal.tenant_id, dashboard_id, false)
        .await?
        .ok_or(AppError::NotFound("DASHBOARD_NOT_FOUND"))?;

    if let Some(fid) = req.focused_widget_id
        && !detail.widgets.iter().any(|w| w.id == fid)
    {
        return Err(AppError::NotFound("WIDGET_NOT_FOUND"));
    }

    let ctx =
        collect_dashboard_gen_context_for_user(store, &principal.tenant_id, principal.user_id)
            .await?;

    let (redacted_prompt, _egress_session) = redact_for_egress(raw_prompt);
    let envelope = resolve_patch_envelope(
        llm_router,
        principal,
        &detail,
        &ctx,
        &redacted_prompt,
        req.focused_widget_id,
    )
    .await?;

    if envelope.ops.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "copilot produced zero patch operations for prompt",
        ));
    }

    // Pre-validate every operation (including `sql_guard` AST verification!) BEFORE mutating storage.
    validate_patch_ops(&envelope.ops, &detail, &ctx)?;

    // Save mandatory pre-mutation rollback point in `xv_dashboard_snapshots`.
    let actor = (!principal.user_id.is_nil()).then_some(principal.user_id);
    let snapshot = store
        .create_dashboard_snapshot(&principal.tenant_id, dashboard_id, "COPILOT_PATCH", actor)
        .await?;

    apply_validated_patch_ops(store, &principal.tenant_id, &detail, &ctx, &envelope.ops).await?;

    let updated = store
        .get_dashboard(&principal.tenant_id, dashboard_id, false)
        .await?
        .ok_or(AppError::NotFound("DASHBOARD_NOT_FOUND"))?;

    Ok(ViewCopilotResponse {
        snapshot_id: snapshot.id,
        applied_ops: envelope.ops,
        summary: envelope.summary,
        widgets: updated.widgets,
    })
}

async fn resolve_patch_envelope(
    llm_router: &LlmRouter,
    principal: &AuthPrincipal,
    detail: &DashboardDetail,
    ctx: &DashboardGenContext,
    redacted_prompt: &str,
    focused_widget_id: Option<Uuid>,
) -> Result<CopilotEnvelope, AppError> {
    // If prompt contains an explicit `SELECT ...` SQL statement or explicit structured command,
    // check if live LLM provider succeeds; on offline/unreachable LLM, fall back deterministically!
    let (sys_prompt, usr_prompt) =
        build_copilot_prompts(detail, ctx, redacted_prompt, focused_widget_id);
    let caller_uid = (!principal.user_id.is_nil()).then_some(principal.user_id);
    let turn_req = RouterTurnRequest::new(
        Purpose::Extract,
        vec![
            ToolChatMessage::system(sys_prompt),
            ToolChatMessage::user(usr_prompt),
        ],
    )
    .with_caller_user(caller_uid)
    .with_response_schema(view_copilot_response_schema())
    .with_temperature(0.0)
    .with_require_tools(false)
    .with_raw_pii(false);

    if let Ok(routed) = llm_router
        .complete_tool_turn_routed(&principal.tenant_id, turn_req)
        .await
        && let Ok(parsed) = serde_json::from_str::<CopilotEnvelope>(&routed.turn.content)
        && !parsed.ops.is_empty()
        && validate_patch_ops(&parsed.ops, detail, ctx).is_ok()
    {
        return Ok(parsed);
    }

    Ok(parse_deterministic_copilot_intent(
        detail,
        redacted_prompt,
        focused_widget_id,
    ))
}

fn build_copilot_prompts(
    detail: &DashboardDetail,
    ctx: &DashboardGenContext,
    redacted_prompt: &str,
    focused_widget_id: Option<Uuid>,
) -> (String, String) {
    let sys = format!(
        "{VIEW_COPILOT_PURPOSE_TAG}\n\
         You are the xBlueView incremental dashboard Copilot.\n\
         Output strict JSON {{\"summary\":\"...\",\"ops\":[...]}} applying minimal incremental edits.\n\
         严禁编造或推算未出现的数字；SQL 必须仅查询下方列出的已授权数据集。"
    );
    let mut usr = String::with_capacity(1024);
    let _w = writeln!(
        usr,
        "dashboard: {} ({})",
        detail.dashboard.name, detail.dashboard.slug
    );
    if let Some(fid) = focused_widget_id {
        let _w = writeln!(usr, "focused_widget_id: {fid}");
    }
    let _w = writeln!(usr, "existing_widgets:");
    for w in &detail.widgets {
        let _w = writeln!(
            usr,
            "- id={} kind={} title={:?} pos=({},{},{},{})",
            w.id,
            w.widget_kind.as_str(),
            w.title,
            w.position.x,
            w.position.y,
            w.position.w,
            w.position.h
        );
    }
    let _w = writeln!(usr, "datasets:");
    for ds in &ctx.datasets {
        let _w = writeln!(usr, "- {}", ds.name);
    }
    let _w = writeln!(usr, "instruction: {redacted_prompt}");
    (sys, usr)
}

fn validate_patch_ops(
    ops: &[DashboardPatchOp],
    detail: &DashboardDetail,
    ctx: &DashboardGenContext,
) -> Result<(), AppError> {
    for op in ops {
        if let Some(ref pos) = op.position {
            validate_widget_position(pos)?;
        }
        if let Some(ref raw_sql) = op.sql {
            let trimmed = raw_sql.trim();
            if trimmed.is_empty() {
                return Err(AppError::bad("SQL_REJECTED", "widget SQL cannot be empty"));
            }
            // Mandatory `sql_guard` AST & catalog whitelist check prior to writing draft widgets!
            let _guarded = guard(trimmed, &ctx.catalog, &GuardOptions::default())?;
        }
        match op.op {
            DashboardPatchOpKind::UpdateWidget | DashboardPatchOpKind::RemoveWidget => {
                let wid = op.widget_id.ok_or_else(|| {
                    AppError::bad(
                        "INVALID_ARGUMENT",
                        "UPDATE_WIDGET and REMOVE_WIDGET require widget_id",
                    )
                })?;
                if !detail.widgets.iter().any(|w| w.id == wid) {
                    return Err(AppError::NotFound("WIDGET_NOT_FOUND"));
                }
            }
            DashboardPatchOpKind::AddWidget | DashboardPatchOpKind::ReflowLayout => {}
        }
    }
    Ok(())
}

async fn apply_validated_patch_ops(
    store: &PgStore,
    tenant_id: &str,
    detail: &DashboardDetail,
    ctx: &DashboardGenContext,
    ops: &[DashboardPatchOp],
) -> Result<(), AppError> {
    let mut next_y = detail
        .widgets
        .iter()
        .map(|w| w.position.y.saturating_add(w.position.h))
        .max()
        .unwrap_or(0);

    for op in ops {
        match op.op {
            DashboardPatchOpKind::AddWidget => {
                let kind = op.widget_kind.unwrap_or(WidgetKind::BarChart);
                let pos = op.position.clone().unwrap_or_else(|| {
                    let p = default_position_for_kind(kind, next_y);
                    next_y = p.y.saturating_add(p.h);
                    p
                });
                let title = op
                    .title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("新增{}组件", kind.as_str()));
                let ds = resolve_data_source_for_add(op.sql.as_deref(), ctx);
                let deps = compute_widget_deps(store, tenant_id, &ds).await?;
                let _created = store
                    .create_widget(
                        tenant_id,
                        CreateWidgetRecordParams {
                            dashboard_id: detail.dashboard.id,
                            widget_kind: kind,
                            title,
                            position: pos,
                            data_source: ds,
                            encoding: serde_json::json!({}),
                            options: serde_json::json!({}),
                            drill: Vec::new(),
                            refresh_mode: RefreshMode::Live,
                            refresh_seconds: 60,
                            deps,
                        },
                    )
                    .await?;
            }
            DashboardPatchOpKind::UpdateWidget => {
                if let Some(wid) = op.widget_id {
                    apply_update_widget_op(store, tenant_id, wid, op).await?;
                }
            }
            DashboardPatchOpKind::RemoveWidget => {
                if let Some(wid) = op.widget_id {
                    let _deleted = store.delete_widget(tenant_id, wid).await?;
                }
            }
            DashboardPatchOpKind::ReflowLayout => {
                apply_reflow_layout_op(store, tenant_id, detail.dashboard.id).await?;
            }
        }
    }
    Ok(())
}

async fn apply_update_widget_op(
    store: &PgStore,
    tenant_id: &str,
    widget_id: Uuid,
    op: &DashboardPatchOp,
) -> Result<(), AppError> {
    let (data_source, deps) = if let Some(ref raw_sql) = op.sql {
        let ds = WidgetDataSource::Sql {
            sql: String::from(raw_sql.trim()),
        };
        let computed = compute_widget_deps(store, tenant_id, &ds).await?;
        (Some(ds), Some(computed))
    } else {
        (None, None)
    };

    let _updated = store
        .update_widget(
            tenant_id,
            widget_id,
            UpdateWidgetRecordParams {
                widget_kind: op.widget_kind,
                title: op.title.clone(),
                position: op.position.clone(),
                data_source,
                deps,
                ..UpdateWidgetRecordParams::default()
            },
        )
        .await?;
    Ok(())
}

async fn apply_reflow_layout_op(
    store: &PgStore,
    tenant_id: &str,
    dashboard_id: Uuid,
) -> Result<(), AppError> {
    let Some(current) = store.get_dashboard(tenant_id, dashboard_id, false).await? else {
        return Ok(());
    };
    let cols = current.dashboard.canvas.cols.clamp(12, 24);
    let mut cur_x = 0_i32;
    let mut cur_y = 0_i32;
    let mut row_max_h = 0_i32;
    let mut items = Vec::with_capacity(current.widgets.len());

    for w in &current.widgets {
        let span_w = w.position.w.clamp(1, cols);
        let span_h = w.position.h.max(2);
        if cur_x.saturating_add(span_w) > cols {
            cur_x = 0;
            cur_y = cur_y.saturating_add(row_max_h);
            row_max_h = 0;
        }
        items.push(LayoutUpdateItem {
            id: w.id,
            position: WidgetPosition {
                x: cur_x,
                y: cur_y,
                w: span_w,
                h: span_h,
            },
        });
        cur_x = cur_x.saturating_add(span_w);
        row_max_h = row_max_h.max(span_h);
    }

    if !items.is_empty() {
        let _updated = store
            .update_dashboard_layout(tenant_id, dashboard_id, &items)
            .await?;
    }
    Ok(())
}

fn resolve_data_source_for_add(
    explicit_sql: Option<&str>,
    ctx: &DashboardGenContext,
) -> WidgetDataSource {
    if let Some(raw_sql) = explicit_sql {
        return WidgetDataSource::Sql {
            sql: String::from(raw_sql.trim()),
        };
    }
    if let Some(metric) = ctx.metrics.first() {
        return WidgetDataSource::Metric {
            metric: metric.name.clone(),
            dimensions: Vec::new(),
            time_grain: None,
            time_range: None,
        };
    }
    if let Some(ds) = ctx.datasets.first() {
        let candidate_sql = format!("SELECT * FROM {} LIMIT 50", ds.name);
        if guard(&candidate_sql, &ctx.catalog, &GuardOptions::default()).is_ok() {
            return WidgetDataSource::Sql { sql: candidate_sql };
        }
    }
    WidgetDataSource::Alerts {
        status: vec![String::from("OPEN"), String::from("ACK")],
        severity: Vec::new(),
        limit: Some(20),
    }
}

fn default_position_for_kind(kind: WidgetKind, start_y: i32) -> WidgetPosition {
    let (w, h) = match kind {
        WidgetKind::KpiCard | WidgetKind::Gauge => (6, 4),
        WidgetKind::Table | WidgetKind::PivotTable => (12, 7),
        _ => (12, 6),
    };
    WidgetPosition {
        x: 0,
        y: start_y,
        w,
        h,
    }
}

// ============================================================================
// Deterministic Rule-Based Intent Parser Fallback (Offline & Gate Deterministic)
// ============================================================================

fn parse_deterministic_copilot_intent(
    detail: &DashboardDetail,
    prompt: &str,
    focused_widget_id: Option<Uuid>,
) -> CopilotEnvelope {
    let lower = prompt.to_ascii_lowercase();
    let extracted_sql = extract_inline_sql(prompt);
    let inferred_kind = infer_widget_kind_from_prompt(prompt, &lower);
    let inferred_title = extract_quoted_title(prompt);

    if is_remove_intent(prompt, &lower)
        && let Some(target_id) =
            focused_widget_id.or_else(|| match_widget_by_title(&detail.widgets, prompt))
    {
        return CopilotEnvelope {
            summary: String::from("已移除目标看板组件并保存回退快照"),
            ops: vec![DashboardPatchOp {
                op: DashboardPatchOpKind::RemoveWidget,
                widget_id: Some(target_id),
                widget_kind: None,
                title: None,
                sql: None,
                position: None,
            }],
        };
    }

    if is_reflow_intent(prompt, &lower) && !is_add_intent(prompt, &lower) {
        return CopilotEnvelope {
            summary: String::from("已紧凑重排看板组件网格布局"),
            ops: vec![DashboardPatchOp {
                op: DashboardPatchOpKind::ReflowLayout,
                widget_id: None,
                widget_kind: None,
                title: None,
                sql: None,
                position: None,
            }],
        };
    }

    if !is_add_intent(prompt, &lower)
        && let Some(fid) = focused_widget_id
    {
        let title_update = inferred_title.or_else(|| {
            if prompt.contains("标题") || lower.contains("rename") || lower.contains("title") {
                Some(clean_fallback_title(prompt))
            } else {
                None
            }
        });
        return CopilotEnvelope {
            summary: String::from("已增量更新选中组件配置并保存快照"),
            ops: vec![DashboardPatchOp {
                op: DashboardPatchOpKind::UpdateWidget,
                widget_id: Some(fid),
                widget_kind: inferred_kind,
                title: title_update,
                sql: extracted_sql,
                position: None,
            }],
        };
    }

    let add_kind = inferred_kind.unwrap_or(WidgetKind::BarChart);
    let add_title = inferred_title.unwrap_or_else(|| clean_fallback_title(prompt));
    let next_y = detail
        .widgets
        .iter()
        .map(|w| w.position.y.saturating_add(w.position.h))
        .max()
        .unwrap_or(0);
    let pos = default_position_for_kind(add_kind, next_y);

    CopilotEnvelope {
        summary: format!("已增量添加组件「{add_title}」并保存快照"),
        ops: vec![DashboardPatchOp {
            op: DashboardPatchOpKind::AddWidget,
            widget_id: None,
            widget_kind: Some(add_kind),
            title: Some(add_title),
            sql: extracted_sql,
            position: Some(pos),
        }],
    }
}

fn is_remove_intent(prompt: &str, lower: &str) -> bool {
    prompt.contains("删除")
        || prompt.contains("移除")
        || lower.contains("remove ")
        || lower.contains("delete ")
}

fn is_reflow_intent(prompt: &str, lower: &str) -> bool {
    prompt.contains("重排")
        || prompt.contains("对齐")
        || prompt.contains("紧凑")
        || lower.contains("reflow")
        || lower.contains("rearrange")
}

fn is_add_intent(prompt: &str, lower: &str) -> bool {
    prompt.contains("新增")
        || prompt.contains("添加")
        || prompt.contains("增加")
        || lower.starts_with("add ")
        || lower.contains(" add ")
}

fn infer_widget_kind_from_prompt(prompt: &str, lower: &str) -> Option<WidgetKind> {
    if prompt.contains("折线") || lower.contains("line_chart") || lower.contains("line chart") {
        Some(WidgetKind::LineChart)
    } else if prompt.contains("柱状") || lower.contains("bar_chart") || lower.contains("bar chart")
    {
        Some(WidgetKind::BarChart)
    } else if prompt.contains("饼图") || lower.contains("pie_chart") || lower.contains("pie chart")
    {
        Some(WidgetKind::PieChart)
    } else if prompt.contains("表格") || lower.contains("table") {
        Some(WidgetKind::Table)
    } else if prompt.contains("指标卡") || lower.contains("kpi") {
        Some(WidgetKind::KpiCard)
    } else if prompt.contains("告警") || lower.contains("alert") {
        Some(WidgetKind::AlertList)
    } else {
        None
    }
}

fn extract_quoted_title(prompt: &str) -> Option<String> {
    for (open, close) in [('「', '」'), ('“', '”'), ('"', '"'), ('\'', '\'')] {
        if let Some(start_idx) = prompt.find(open) {
            let after = start_idx.saturating_add(open.len_utf8());
            if let Some(rest) = prompt.get(after..)
                && let Some(end_rel) = rest.find(close)
                && let Some(extracted) = rest.get(..end_rel)
            {
                let trimmed = extracted.trim();
                // Do not mistake an inline SQL statement for a quoted title!
                if !trimmed.is_empty()
                    && !trimmed.to_ascii_uppercase().starts_with("SELECT ")
                    && !trimmed.to_ascii_uppercase().starts_with("DROP ")
                {
                    return Some(String::from(trimmed));
                }
            }
        }
    }
    None
}

fn extract_inline_sql(prompt: &str) -> Option<String> {
    if let Some(idx) = prompt.find("```sql") {
        let rest = prompt.get(idx.saturating_add(6)..)?;
        let end = rest.find("```").unwrap_or(rest.len());
        let candidate = rest.get(..end)?.trim().trim_end_matches(';').trim();
        if !candidate.is_empty() {
            return Some(String::from(candidate));
        }
    }
    let upper = prompt.to_ascii_uppercase();
    for kw in ["SELECT ", "DROP ", "DELETE ", "UPDATE ", "INSERT "] {
        if let Some(pos) = upper.find(kw)
            && (pos == 0
                || prompt.get(..pos).is_some_and(|p| {
                    p.ends_with(|c: char| c.is_whitespace() || c == ':' || c == '`')
                }))
            && let Some(tail) = prompt.get(pos..)
        {
            let cleaned = tail.trim().trim_matches('`').trim_end_matches(';').trim();
            if cleaned.contains(' ') {
                return Some(String::from(cleaned));
            }
        }
    }
    None
}

fn match_widget_by_title(widgets: &[WidgetRecord], prompt: &str) -> Option<Uuid> {
    widgets
        .iter()
        .find(|w| !w.title.is_empty() && prompt.contains(&w.title))
        .map(|w| w.id)
}

fn clean_fallback_title(prompt: &str) -> String {
    let head = prompt
        .split(['\n', ';', '：', ':'])
        .next()
        .unwrap_or(prompt)
        .trim();
    let capped: String = head.chars().take(32).collect();
    if capped.is_empty() {
        String::from("增量看板组件")
    } else {
        capped
    }
}

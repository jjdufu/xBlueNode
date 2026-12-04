//! `PANEL_REPLAY` operator executing constrained panel-slot trajectory simulations via
//! `AxAnalytics` and persisting summary metrics in `ax_sim_replays` (`03-STEP38` §38.2).

use std::collections::BTreeMap;
use std::sync::Arc;

use axpoint_domain::AppError;
use axpoint_domain::analytics::{AnalyticsPrincipal, QueryRequest};
use axpoint_domain::axhub::{CreateDatasetRequest, Dataset, DatasetListQuery, SchemaPolicy};
use axpoint_domain::enums::{FlowOperator, Permission, SourceKind, SyncMode};
use axpoint_domain::flow::{Operator, OperatorContext, OperatorOutcome};
use axpoint_domain::platform::BoxFuture;
use axpoint_domain::ports::{AnalyticsQueryPort, DatasetRepository, SimRepository};
use axpoint_domain::sim::CreateSimReplayRequest;
use axpoint_domain::sim::replay::{
    PanelEntityBar, PanelReplayExecutionOutput, PanelReplaySpec, PanelStepSlice,
    execute_replay_sequential,
};
use uuid::Uuid;

use super::{parse_optional_string_any, parse_required_string};

/// Studio palette display name for `PANEL_REPLAY`.
pub const DISPLAY_NAME: &str = "面板分槽轨迹回放";

/// Studio palette short description for `PANEL_REPLAY`.
pub const DESCRIPTION: &str = "基于时序面板数据集执行受约束分槽轮换与状态熔断模拟回放并归档指标";

/// Returns the JSON Schema validating `PANEL_REPLAY` node `config`.
#[must_use]
pub fn config_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "replay_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "subgraph_slug": { "type": "string", "minLength": 1, "maxLength": 64 },
            "spec": { "type": "object" },
            "output_series_dataset": { "type": "string", "minLength": 1, "maxLength": 128 }
        },
        "required": ["replay_name", "spec"],
        "additionalProperties": false
    })
}

/// `PANEL_REPLAY` operator generic over [`DatasetRepository`] + [`SimRepository`] and [`AnalyticsQueryPort`].
pub struct PanelReplayOperator<R, Q> {
    store: Arc<R>,
    analytics: Arc<Q>,
}

impl<R, Q> PanelReplayOperator<R, Q>
where
    R: DatasetRepository + SimRepository + 'static,
    Q: AnalyticsQueryPort + 'static,
{
    /// Constructs a new [`PanelReplayOperator`].
    #[must_use]
    pub const fn new(store: Arc<R>, analytics: Arc<Q>) -> Self {
        Self { store, analytics }
    }

    async fn run(&self, ctx: &OperatorContext) -> Result<OperatorOutcome, AppError> {
        if ctx.is_canceled() {
            return Err(AppError::Conflict("RUN_CANCELED"));
        }
        let replay_name = parse_required_string(&ctx.config, "replay_name")?;
        let subgraph_slug = parse_optional_string_any(&ctx.config, &["subgraph_slug"])?
            .unwrap_or_else(|| String::from("main"));
        let output_series_dataset =
            parse_optional_string_any(&ctx.config, &["output_series_dataset"])?;

        let raw_spec = ctx.config.get("spec").cloned().ok_or_else(|| {
            AppError::bad("INVALID_ARGUMENT", "PANEL_REPLAY requires 'spec' object")
        })?;
        let spec: PanelReplaySpec = serde_json::from_value(raw_spec).map_err(|err| {
            AppError::bad(
                "INVALID_ARGUMENT",
                format!("invalid PANEL_REPLAY spec: {err}"),
            )
        })?;
        spec.validate()?;

        let actor = (!ctx.principal.user_id.is_nil()).then_some(ctx.principal.user_id);
        let series_table = self
            .resolve_series_table(
                &ctx.tenant_id,
                actor,
                output_series_dataset.as_deref(),
                &replay_name,
            )
            .await?;

        let create_req = CreateSimReplayRequest {
            name: replay_name,
            subgraph_slug,
            spec: spec.clone(),
            output_series_dataset,
        };
        let running = self
            .store
            .create_sim_replay(&ctx.tenant_id, actor, &create_req, &series_table)
            .await?;

        let mut perms = ctx.principal.permissions.clone();
        perms.insert(Permission::DataRead);
        perms.insert(Permission::SimRun);
        let principal = AnalyticsPrincipal {
            user_id: ctx.principal.user_id,
            tenant_id: ctx.tenant_id.clone(),
            username: ctx.principal.username.clone(),
            permissions: perms,
        };

        let exec_out = match self
            .execute_with_fallback(&principal, &spec, &series_table)
            .await
        {
            Ok(out) => out,
            Err(err) => {
                if let Err(fail_err) = self
                    .store
                    .fail_sim_replay(&ctx.tenant_id, running.id, &err.client_message())
                    .await
                {
                    tracing::warn!(replay_id = %running.id, error = %fail_err, "fail_sim_replay update failed");
                }
                return Err(err);
            }
        };

        let summary_json = build_replay_summary_json(&exec_out)?;
        let completed = self
            .store
            .complete_sim_replay(&ctx.tenant_id, running.id, summary_json, &series_table)
            .await?;

        Ok(OperatorOutcome::Completed(serde_json::json!({
            "replay_id": completed.id,
            "terminal_multiple": exec_out.primary.terminal_multiple,
            "max_drawdown": exec_out.primary.max_drawdown,
            "retention_rate": exec_out.primary.retention_rate,
            "cagr": exec_out.primary.cagr,
            "step_count": exec_out.primary.step_count,
        })))
    }

    async fn find_dataset_by_name(
        &self,
        tenant_id: &str,
        name: &str,
    ) -> Result<Option<Dataset>, AppError> {
        if let Some(ds) = self.store.get_dataset_by_name(tenant_id, name).await? {
            return Ok(Some(ds));
        }
        let page = self
            .store
            .list_datasets(
                tenant_id,
                DatasetListQuery {
                    limit: Some(500),
                    ..DatasetListQuery::default()
                },
            )
            .await?;
        Ok(page.items.into_iter().find(|d| d.name == name))
    }

    async fn resolve_series_table(
        &self,
        tenant_id: &str,
        actor: Option<Uuid>,
        output_ds_name: Option<&str>,
        replay_name: &str,
    ) -> Result<String, AppError> {
        let Some(ds_name) = output_ds_name.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(format!("sim_replay_{}", Uuid::new_v4().simple()));
        };
        if let Some(existing) = self.find_dataset_by_name(tenant_id, ds_name).await? {
            return Ok(existing.lake_table);
        }
        let created = self
            .store
            .create_dataset(
                tenant_id,
                actor,
                CreateDatasetRequest {
                    connection_id: None,
                    name: String::from(ds_name),
                    display_name: String::from(ds_name),
                    description: format!("Panel replay trajectory series for '{replay_name}'"),
                    source_kind: SourceKind::DerivedView,
                    source_ref: serde_json::json!({
                        "operator": "PANEL_REPLAY",
                        "replay_name": replay_name,
                    }),
                    sync_mode: SyncMode::Snapshot,
                    primary_key: Vec::new(),
                    cursor_column: None,
                    delete_column: None,
                    schema_policy: SchemaPolicy::Evolve,
                    schedule_cron: None,
                    continuous_stream: false,
                    cdc_slot_meta: serde_json::json!({}),
                    tags: vec![String::from("axflow"), String::from("panel_replay")],
                },
            )
            .await?;
        Ok(created.lake_table)
    }

    async fn execute_with_fallback(
        &self,
        principal: &AnalyticsPrincipal,
        spec: &PanelReplaySpec,
        series_table: &str,
    ) -> Result<PanelReplayExecutionOutput, AppError> {
        match self
            .analytics
            .execute_panel_replay(principal, spec, Some(series_table))
            .await
        {
            Ok(out) => return Ok(out),
            Err(AppError::Unsupported("PANEL_REPLAY_UNSUPPORTED")) => {}
            Err(other) => return Err(other),
        }

        let sql = build_panel_select_sql(spec)?;
        let qr = self
            .analytics
            .run_sql(
                principal,
                QueryRequest {
                    sql,
                    max_rows: Some(100_000),
                    ..QueryRequest::default()
                },
            )
            .await?;
        let slices = rows_to_panel_slices(&qr.rows);
        execute_replay_sequential(spec, &slices)
    }
}

fn is_valid_sql_ident(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(first) = trimmed.bytes().next() else {
        return false;
    };
    trimmed.len() <= 63
        && (first.is_ascii_alphabetic() || first == b'_')
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn build_panel_select_sql(spec: &PanelReplaySpec) -> Result<String, AppError> {
    if !is_valid_sql_ident(&spec.panel_dataset) {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "panel_dataset must be a valid dataset identifier",
        ));
    }
    let c = &spec.columns;
    for (label, ident) in [
        ("time_col", c.time_col.as_str()),
        ("entity_col", c.entity_col.as_str()),
        ("rank_score_col", c.rank_score_col.as_str()),
        ("entry_price_col", c.entry_price_col.as_str()),
        ("mark_price_col", c.mark_price_col.as_str()),
    ] {
        if !is_valid_sql_ident(ident) {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!("invalid column identifier for {label}: '{ident}'"),
            ));
        }
    }
    let group_expr = optional_varchar_col_expr(c.group_col.as_deref(), "group_col", "group_key")?;
    let regime_expr =
        optional_varchar_col_expr(c.regime_col.as_deref(), "regime_col", "regime_code")?;
    let eb_expr = optional_bool_col_expr(
        c.entry_blocked_col.as_deref(),
        "entry_blocked_col",
        "entry_blocked",
    )?;
    let xb_expr = optional_bool_col_expr(
        c.exit_blocked_col.as_deref(),
        "exit_blocked_col",
        "exit_blocked",
    )?;

    Ok(format!(
        "SELECT CAST({t} AS VARCHAR) AS step_key, CAST({e} AS VARCHAR) AS entity_key, \
         {group_expr}, {rs} AS rank_score, {ep} AS entry_price, {mp} AS mark_price, \
         {regime_expr}, {eb_expr}, {xb_expr} \
         FROM {ds} ORDER BY 1 ASC, 2 ASC",
        t = c.time_col,
        e = c.entity_col,
        rs = c.rank_score_col,
        ep = c.entry_price_col,
        mp = c.mark_price_col,
        ds = spec.panel_dataset.trim(),
    ))
}

fn optional_varchar_col_expr(
    col_opt: Option<&str>,
    label: &str,
    alias: &str,
) -> Result<String, AppError> {
    match col_opt.map(str::trim).filter(|s| !s.is_empty()) {
        Some(col) if is_valid_sql_ident(col) => Ok(format!("CAST({col} AS VARCHAR) AS {alias}")),
        Some(col) => Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("invalid {label} '{col}'"),
        )),
        None => Ok(format!("'' AS {alias}")),
    }
}

fn optional_bool_col_expr(
    col_opt: Option<&str>,
    label: &str,
    alias: &str,
) -> Result<String, AppError> {
    match col_opt.map(str::trim).filter(|s| !s.is_empty()) {
        Some(col) if is_valid_sql_ident(col) => Ok(format!("{col} AS {alias}")),
        Some(col) => Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("invalid {label} '{col}'"),
        )),
        None => Ok(format!("FALSE AS {alias}")),
    }
}

fn json_val_to_f64(val: Option<&serde_json::Value>) -> Option<f64> {
    match val? {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn json_val_to_bool(val: Option<&serde_json::Value>) -> bool {
    match val {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Number(n)) => n.as_i64().is_some_and(|i| i != 0),
        Some(serde_json::Value::String(s)) => {
            matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "t")
        }
        _ => false,
    }
}

fn rows_to_panel_slices(
    rows: &[serde_json::Map<String, serde_json::Value>],
) -> Vec<PanelStepSlice> {
    let mut slices: Vec<PanelStepSlice> = Vec::new();
    for row in rows {
        let step_key = row
            .get("step_key")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let entity_key = row
            .get("entity_key")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if step_key.is_empty() || entity_key.is_empty() {
            continue;
        }
        let (Some(entry_price), Some(mark_price)) = (
            json_val_to_f64(row.get("entry_price")),
            json_val_to_f64(row.get("mark_price")),
        ) else {
            continue;
        };
        let regime_code = row
            .get("regime_code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();
        let bar = PanelEntityBar {
            entity_key,
            group_key: row
                .get("group_key")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned(),
            rank_score: json_val_to_f64(row.get("rank_score")),
            entry_price,
            mark_price,
            entry_blocked: json_val_to_bool(row.get("entry_blocked")),
            exit_blocked: json_val_to_bool(row.get("exit_blocked")),
        };
        if let Some(last) = slices.last_mut().filter(|s| s.step_key == step_key) {
            if last.regime_code.is_empty() && !regime_code.is_empty() {
                last.regime_code = regime_code;
            }
            last.entities.push(bar);
        } else {
            slices.push(PanelStepSlice {
                step_key,
                regime_code,
                entities: vec![bar],
                benchmarks: BTreeMap::new(),
            });
        }
    }
    slices
}

fn build_replay_summary_json(
    out: &PanelReplayExecutionOutput,
) -> Result<serde_json::Value, AppError> {
    let mut val = serde_json::to_value(out).map_err(|err| {
        AppError::Database(format!("serialize PanelReplayExecutionOutput: {err}"))
    })?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            String::from("terminal_equity"),
            serde_json::json!(out.primary.terminal_equity),
        );
        obj.insert(
            String::from("terminal_multiple"),
            serde_json::json!(out.primary.terminal_multiple),
        );
        obj.insert(String::from("cagr"), serde_json::json!(out.primary.cagr));
        obj.insert(
            String::from("max_drawdown"),
            serde_json::json!(out.primary.max_drawdown),
        );
        obj.insert(
            String::from("max_underwater_steps"),
            serde_json::json!(out.primary.max_underwater_steps),
        );
        obj.insert(
            String::from("turnover_trades"),
            serde_json::json!(out.primary.turnover_trades),
        );
        obj.insert(
            String::from("annualized_turnover"),
            serde_json::json!(out.primary.annualized_turnover),
        );
        obj.insert(
            String::from("retention_rate"),
            serde_json::json!(out.primary.retention_rate),
        );
        obj.insert(
            String::from("step_count"),
            serde_json::json!(out.primary.step_count),
        );
    }
    Ok(val)
}

impl<R, Q> Operator for PanelReplayOperator<R, Q>
where
    R: DatasetRepository + SimRepository + 'static,
    Q: AnalyticsQueryPort + 'static,
{
    fn kind(&self) -> FlowOperator {
        FlowOperator::PanelReplay
    }

    fn display_name(&self) -> &'static str {
        DISPLAY_NAME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn config_schema(&self) -> serde_json::Value {
        config_schema()
    }

    fn execute<'a>(&'a self, ctx: &'a OperatorContext) -> BoxFuture<'a, OperatorOutcome> {
        Box::pin(self.run(ctx))
    }
}

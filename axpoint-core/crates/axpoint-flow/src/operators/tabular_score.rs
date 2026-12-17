//! `TABULAR_SCORE` operator evaluating point-in-time cross-sectional scorecards, discrete
//! regime boundaries, or training `PROPOSED` purged walk-forward rankers (`03-STEP38` §38.2).

use std::collections::BTreeMap;
use std::sync::Arc;

use axpoint_domain::AppError;
use axpoint_domain::analytics::{
    NewScoreModelInput, ScoreModelListQuery, ScoreModelRecord, SidecarScoreEvaluateRequest,
    SidecarScoreTrainRequest,
};
use axpoint_domain::axhub::{
    ColumnProfile, CreateDatasetRequest, Dataset, DatasetListQuery, QualityReport, SchemaChange,
    SchemaPolicy, SidecarSyncResult,
};
use axpoint_domain::enums::{DesignMaturity, Environment, FlowOperator, SourceKind, SyncMode};
use axpoint_domain::flow::{Operator, OperatorContext, OperatorOutcome};
use axpoint_domain::platform::BoxFuture;
use axpoint_domain::ports::{AnalyticsQueryPort, AnalyticsRepository, DatasetRepository};
use uuid::Uuid;

use super::{
    TEMPLATE_EXPR_PATTERN, parse_optional_bool, parse_optional_i64_any, parse_optional_string_any,
    parse_optional_string_vec, parse_required_string, templated_bool_schema,
};

/// Studio palette display name for `TABULAR_SCORE`.
pub const DISPLAY_NAME: &str = "截面特征评分与状态判定";

/// Studio palette short description for `TABULAR_SCORE`.
pub const DESCRIPTION: &str =
    "通过 Sidecar 受控执行防前视偏差截面评分、状态区间判定或训练待确认排序模型";

/// Returns the JSON Schema validating `TABULAR_SCORE` node `config`.
#[must_use]
pub fn config_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "model_key": { "type": "string", "minLength": 1, "maxLength": 128 },
            "input_dataset": { "type": "string", "minLength": 1, "maxLength": 128 },
            "output_dataset": { "type": "string", "minLength": 1, "maxLength": 128 },
            "regime_output_dataset": { "type": "string", "minLength": 1, "maxLength": 128 },
            "mode": {
                "oneOf": [
                    { "type": "string", "enum": ["EVALUATE", "TRAIN_PROPOSED"] },
                    { "type": "string", "pattern": TEMPLATE_EXPR_PATTERN }
                ]
            },
            "allow_proposed": templated_bool_schema(),
            "display_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "train_spec": { "type": "object" }
        },
        "required": ["model_key", "input_dataset"],
        "additionalProperties": false
    })
}

/// `TABULAR_SCORE` operator generic over [`DatasetRepository`] + [`AnalyticsRepository`] and [`AnalyticsQueryPort`].
pub struct TabularScoreOperator<R, Q> {
    store: Arc<R>,
    analytics: Arc<Q>,
}

impl<R, Q> TabularScoreOperator<R, Q>
where
    R: DatasetRepository + AnalyticsRepository + 'static,
    Q: AnalyticsQueryPort + 'static,
{
    /// Constructs a new [`TabularScoreOperator`].
    #[must_use]
    pub const fn new(store: Arc<R>, analytics: Arc<Q>) -> Self {
        Self { store, analytics }
    }

    async fn run(&self, ctx: &OperatorContext) -> Result<OperatorOutcome, AppError> {
        if ctx.is_canceled() {
            return Err(AppError::Conflict("RUN_CANCELED"));
        }
        let model_key = parse_required_string(&ctx.config, "model_key")?;
        let input_name = parse_required_string(&ctx.config, "input_dataset")?;
        let mode = parse_optional_string_any(&ctx.config, &["mode"])?
            .unwrap_or_else(|| String::from("EVALUATE"));

        let input_ds = self
            .find_dataset_by_name(&ctx.tenant_id, &input_name)
            .await?
            .ok_or(AppError::NotFound("DATASET_NOT_FOUND"))?;

        match mode.trim().to_ascii_uppercase().as_str() {
            "EVALUATE" => self.run_evaluate(ctx, &model_key, &input_ds).await,
            "TRAIN_PROPOSED" => self.run_train_proposed(ctx, &model_key, &input_ds).await,
            other => Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!(
                    "unsupported TABULAR_SCORE mode '{other}'; expected EVALUATE or TRAIN_PROPOSED"
                ),
            )),
        }
    }

    async fn run_evaluate(
        &self,
        ctx: &OperatorContext,
        model_key: &str,
        input_ds: &Dataset,
    ) -> Result<OperatorOutcome, AppError> {
        let output_name = parse_required_string(&ctx.config, "output_dataset")?;
        let regime_output_name =
            parse_optional_string_any(&ctx.config, &["regime_output_dataset"])?;
        let allow_proposed = parse_optional_bool(&ctx.config, "allow_proposed")?.unwrap_or(false);

        let model = self
            .resolve_score_model(ctx, model_key, allow_proposed)
            .await?;
        let actor = (!ctx.principal.user_id.is_nil()).then_some(ctx.principal.user_id);
        let out_ds = self
            .ensure_output_dataset(&ctx.tenant_id, actor, &output_name, model_key)
            .await?;
        let reg_ds = if let Some(ref reg_name) = regime_output_name {
            Some(
                self.ensure_output_dataset(&ctx.tenant_id, actor, reg_name, model_key)
                    .await?,
            )
        } else {
            None
        };

        let eval_req = SidecarScoreEvaluateRequest {
            tenant_id: ctx.tenant_id.clone(),
            model_key: model.model_key.clone(),
            input_lake_table: input_ds.lake_table.clone(),
            output_lake_table: out_ds.lake_table.clone(),
            regime_output_lake_table: reg_ds.as_ref().map(|d| d.lake_table.clone()),
            spec_json: model.spec_json.clone(),
            artifact_relpath: model.artifact_relpath.clone(),
            conformal_alpha: None,
        };
        let evaluated = self
            .analytics
            .evaluate_tabular_score(&ctx.tenant_id, &eval_req)
            .await?;

        self.commit_output_sync(
            &ctx.tenant_id,
            &out_ds,
            evaluated.scored_rows,
            evaluated.snapshot_id,
            evaluated.schema,
        )
        .await?;
        if let Some(ref rds) = reg_ds {
            self.commit_output_sync(
                &ctx.tenant_id,
                rds,
                1,
                evaluated.snapshot_id,
                evaluated.regime_schema,
            )
            .await?;
        }

        Ok(OperatorOutcome::Completed(serde_json::json!({
            "scored_rows": evaluated.scored_rows,
            "regime_code": evaluated.regime_code,
            "boundary_margin": evaluated.boundary_margin,
            "model_id": model.id,
            "maturity": model.maturity,
            "output_dataset": out_ds.name,
            "snapshot_id": evaluated.snapshot_id,
        })))
    }

    async fn run_train_proposed(
        &self,
        ctx: &OperatorContext,
        model_key: &str,
        input_ds: &Dataset,
    ) -> Result<OperatorOutcome, AppError> {
        let (train_req, display_name, spec_json) =
            parse_train_request(&ctx.tenant_id, model_key, &input_ds.lake_table, &ctx.config)?;

        let trained = self
            .analytics
            .train_tabular_ranker(&ctx.tenant_id, &train_req)
            .await?;

        let actor = (!ctx.principal.user_id.is_nil()).then_some(ctx.principal.user_id);
        let registered = self
            .store
            .register_score_model(
                &ctx.tenant_id,
                NewScoreModelInput {
                    model_key: String::from(model_key),
                    display_name,
                    maturity: DesignMaturity::Proposed,
                    horizon_steps: train_req.horizon_steps,
                    embargo_steps: train_req.embargo_steps,
                    spec_json,
                    metrics_json: trained.metrics_json.clone(),
                    artifact_relpath: trained.artifact_relpath,
                    created_by: actor,
                },
            )
            .await?;

        Ok(OperatorOutcome::Completed(serde_json::json!({
            "model_id": registered.id,
            "maturity": "PROPOSED",
            "purged_train_rows": trained.purged_train_rows,
            "embargo_dropped_rows": trained.embargo_dropped_rows,
            "metrics": trained.metrics_json,
        })))
    }

    async fn resolve_score_model(
        &self,
        ctx: &OperatorContext,
        model_key: &str,
        allow_proposed: bool,
    ) -> Result<ScoreModelRecord, AppError> {
        if let Some(confirmed) = self
            .store
            .get_confirmed_score_model(&ctx.tenant_id, model_key)
            .await?
        {
            return Ok(confirmed);
        }
        if allow_proposed || ctx.environment == Environment::Test {
            let page = self
                .store
                .list_score_models(
                    &ctx.tenant_id,
                    ScoreModelListQuery {
                        model_key: Some(String::from(model_key)),
                        limit: Some(20),
                        ..ScoreModelListQuery::default()
                    },
                )
                .await?;
            if let Some(found) = page.items.into_iter().find(|m| m.model_key == model_key) {
                return Ok(found);
            }
        }
        Err(AppError::NotFound("SCORE_MODEL_NOT_FOUND"))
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

    async fn ensure_output_dataset(
        &self,
        tenant_id: &str,
        actor: Option<Uuid>,
        name: &str,
        model_key: &str,
    ) -> Result<Dataset, AppError> {
        if let Some(existing) = self.find_dataset_by_name(tenant_id, name).await? {
            return Ok(existing);
        }
        self.store
            .create_dataset(
                tenant_id,
                actor,
                CreateDatasetRequest {
                    connection_id: None,
                    name: String::from(name),
                    display_name: String::from(name),
                    description: format!("Tabular score output for '{model_key}'"),
                    source_kind: SourceKind::DerivedView,
                    source_ref: serde_json::json!({
                        "operator": "TABULAR_SCORE",
                        "model_key": model_key,
                    }),
                    sync_mode: SyncMode::Snapshot,
                    primary_key: Vec::new(),
                    cursor_column: None,
                    delete_column: None,
                    schema_policy: SchemaPolicy::Evolve,
                    schedule_cron: None,
                    continuous_stream: false,
                    cdc_slot_meta: serde_json::json!({}),
                    tags: vec![String::from("axflow"), String::from("tabular_score")],
                },
            )
            .await
    }

    async fn commit_output_sync(
        &self,
        tenant_id: &str,
        ds: &Dataset,
        rows_written: i64,
        snapshot_id: i64,
        schema: Vec<ColumnProfile>,
    ) -> Result<(), AppError> {
        let sj = self
            .store
            .start_sync_execution(tenant_id, ds.id, Uuid::new_v4())
            .await?;
        self.store
            .complete_sync_execution(
                tenant_id,
                sj.id,
                ds.id,
                &SidecarSyncResult {
                    dataset_id: ds.id.to_string(),
                    rows_read: rows_written,
                    rows_written,
                    rows_deleted: 0,
                    total_rows: Some(rows_written),
                    cursor_to: None,
                    stream_offsets: BTreeMap::new(),
                    cdc_slot_meta: serde_json::json!({}),
                    deleted_primary_keys: Vec::new(),
                    snapshot_id,
                    schema,
                    schema_change: SchemaChange::default(),
                    quality: QualityReport::default(),
                },
            )
            .await
    }
}

fn parse_train_request(
    tenant_id: &str,
    model_key: &str,
    source_table: &str,
    config: &serde_json::Value,
) -> Result<(SidecarScoreTrainRequest, String, serde_json::Value), AppError> {
    let ts = config.get("train_spec").ok_or_else(|| {
        AppError::bad(
            "INVALID_ARGUMENT",
            "TABULAR_SCORE mode TRAIN_PROPOSED requires 'train_spec' object",
        )
    })?;
    let time_col =
        parse_optional_string_any(ts, &["time_col"])?.unwrap_or_else(|| String::from("step_key"));
    let entity_col = parse_optional_string_any(ts, &["entity_col"])?
        .unwrap_or_else(|| String::from("entity_key"));
    let group_col = parse_optional_string_any(ts, &["group_col"])?;
    let feature_cols = parse_optional_string_vec(ts, "feature_cols")?;
    if feature_cols.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "train_spec.feature_cols must contain at least one feature column",
        ));
    }
    let label_col = parse_required_string(ts, "label_col")?;
    let horizon_i64 = parse_optional_i64_any(ts, &["horizon_steps"])?.unwrap_or(1);
    let horizon_steps = i32::try_from(horizon_i64)
        .map_err(|_| AppError::bad("INVALID_ARGUMENT", "horizon_steps out of i32 range"))?;
    let embargo_i64 = parse_optional_i64_any(ts, &["embargo_steps"])?.unwrap_or(horizon_i64);
    let embargo_steps = i32::try_from(embargo_i64)
        .map_err(|_| AppError::bad("INVALID_ARGUMENT", "embargo_steps out of i32 range"))?;
    if horizon_steps < 1 || embargo_steps < horizon_steps {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "embargo_steps must be >= horizon_steps and horizon_steps >= 1",
        ));
    }
    let train_end_step = parse_required_string(ts, "train_end_step")?;
    let validation_windows = parse_validation_windows(ts)?;
    let deterministic_seed =
        parse_optional_i64_any(ts, &["deterministic_seed"])?.unwrap_or(202_605);

    let display_name = parse_optional_string_any(config, &["display_name"])?
        .or_else(|| {
            parse_optional_string_any(ts, &["display_name"])
                .ok()
                .flatten()
        })
        .unwrap_or_else(|| format!("{model_key} (PROPOSED)"));
    let spec_json = ts.get("spec_json").cloned().unwrap_or_else(|| {
        serde_json::json!({
            "kind": "TABULAR_RANKER",
            "time_col": time_col,
            "entity_col": entity_col,
            "group_col": group_col,
            "feature_cols": feature_cols,
            "label_col": label_col,
        })
    });

    Ok((
        SidecarScoreTrainRequest {
            tenant_id: String::from(tenant_id),
            model_key: String::from(model_key),
            source_table: String::from(source_table),
            time_col,
            entity_col,
            group_col,
            feature_cols,
            label_col,
            horizon_steps,
            embargo_steps,
            train_end_step,
            validation_windows,
            deterministic_seed,
        },
        display_name,
        spec_json,
    ))
}

fn parse_validation_windows(ts: &serde_json::Value) -> Result<Vec<(String, String)>, AppError> {
    let arr = ts
        .get("validation_windows")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            AppError::bad(
                "INVALID_ARGUMENT",
                "train_spec.validation_windows must be a non-empty array",
            )
        })?;
    if arr.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "train_spec.validation_windows must contain at least one [start, end] window",
        ));
    }
    let mut windows = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(pair) = item.as_array()
            && let (Some(s), Some(e)) = (
                pair.first().and_then(serde_json::Value::as_str),
                pair.get(1).and_then(serde_json::Value::as_str),
            )
        {
            windows.push((String::from(s.trim()), String::from(e.trim())));
        } else if let (Some(s), Some(e)) = (
            item.get("start").and_then(serde_json::Value::as_str),
            item.get("end").and_then(serde_json::Value::as_str),
        ) {
            windows.push((String::from(s.trim()), String::from(e.trim())));
        } else {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "each validation_windows entry must be [start, end] or {start, end}",
            ));
        }
    }
    Ok(windows)
}

impl<R, Q> Operator for TabularScoreOperator<R, Q>
where
    R: DatasetRepository + AnalyticsRepository + 'static,
    Q: AnalyticsQueryPort + 'static,
{
    fn kind(&self) -> FlowOperator {
        FlowOperator::TabularScore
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

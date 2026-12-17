//! `FORECAST_SERIES` operator calling Sidecar time-series forecasting with hierarchical
//! reconciliation, anti-leakage embargo enforcement, and `an_forecast_runs` persistence (`04-STEP50` §50.0).

use std::sync::Arc;

use axpoint_domain::AppError;
use axpoint_domain::analytics::{ForecastHierarchyEdge, ForecastRunRecord, ForecastRunRequest};
use axpoint_domain::enums::{FlowOperator, ForecastModelKind, ForecastReconciliation};
use axpoint_domain::flow::{Operator, OperatorContext, OperatorOutcome};
use axpoint_domain::platform::BoxFuture;
use axpoint_domain::ports::{AnalyticsRepository, DatasetRepository, SidecarPort};
use chrono::Utc;
use uuid::Uuid;

use super::{
    TEMPLATE_EXPR_PATTERN, parse_optional_f64, parse_optional_i64_any, parse_optional_string_any,
    parse_optional_u32, parse_optional_u64, parse_required_string, templated_int_schema,
};

/// Studio palette display name for `FORECAST_SERIES`.
pub const DISPLAY_NAME: &str = "分层时序预测";

/// Studio palette short description for `FORECAST_SERIES`.
pub const DESCRIPTION: &str =
    "执行带共形预测区间、防未来泄漏 Embargo 护栏和层次一致性校准的时间序列预测";

/// Returns the JSON Schema validating `FORECAST_SERIES` node `config`.
#[must_use]
pub fn config_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "dataset_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "time_col": { "type": "string", "minLength": 1, "maxLength": 128 },
            "entity_col": { "type": "string", "minLength": 1, "maxLength": 128 },
            "value_col": { "type": "string", "minLength": 1, "maxLength": 128 },
            "model_kind": {
                "oneOf": [
                    {
                        "type": "string",
                        "enum": [
                            "AUTO_ARIMA",
                            "AUTO_ETS",
                            "AUTO_THETA",
                            "SEASONAL_NAIVE",
                            "LIGHTGBM_CONFORMAL"
                        ]
                    },
                    { "type": "string", "pattern": TEMPLATE_EXPR_PATTERN }
                ]
            },
            "reconciliation": {
                "oneOf": [
                    {
                        "type": "string",
                        "enum": ["NONE", "BOTTOM_UP", "TOP_DOWN", "MINT_SHRINK"]
                    },
                    { "type": "string", "pattern": TEMPLATE_EXPR_PATTERN }
                ]
            },
            "horizon_steps": templated_int_schema(1, 365),
            "embargo_steps": templated_int_schema(0, 730),
            "conformal_alpha": { "type": "number", "exclusiveMinimum": 0.0, "exclusiveMaximum": 0.5 },
            "hierarchy_edges": { "type": "array", "items": { "type": "object" } },
            "season_length": { "type": "integer", "minimum": 1, "maximum": 366 },
            "output_dataset": { "type": "string", "minLength": 1, "maxLength": 128 },
            "random_seed": { "type": "integer", "minimum": 0 }
        },
        "required": ["dataset_name", "horizon_steps"],
        "additionalProperties": false
    })
}

/// `FORECAST_SERIES` operator generic over [`DatasetRepository`] + [`AnalyticsRepository`] and [`SidecarPort`].
pub struct ForecastSeriesOperator<R, S> {
    store: Arc<R>,
    sidecar: Arc<S>,
}

impl<R, S> ForecastSeriesOperator<R, S>
where
    R: DatasetRepository + AnalyticsRepository + 'static,
    S: SidecarPort + 'static,
{
    /// Constructs a new [`ForecastSeriesOperator`].
    #[must_use]
    pub const fn new(store: Arc<R>, sidecar: Arc<S>) -> Self {
        Self { store, sidecar }
    }

    async fn run(&self, ctx: &OperatorContext) -> Result<OperatorOutcome, AppError> {
        if ctx.is_canceled() {
            return Err(AppError::Conflict("RUN_CANCELED"));
        }
        let req = parse_forecast_config(&ctx.config)?;
        let resp = self.sidecar.run_forecast(&ctx.tenant_id, &req).await?;

        let actor = (!ctx.principal.user_id.is_nil()).then_some(ctx.principal.user_id);
        let spec_json = serde_json::to_value(&req).map_err(|err| {
            AppError::bad("INVALID_ARGUMENT", format!("serialize forecast req: {err}"))
        })?;
        let saved = self
            .store
            .save_forecast_run(
                &ctx.tenant_id,
                &ForecastRunRecord {
                    id: Uuid::new_v4(),
                    dataset_name: req.dataset_name,
                    model_kind: req.model_kind,
                    reconciliation: req.reconciliation,
                    horizon_steps: req.horizon_steps,
                    embargo_steps: req.embargo_steps,
                    conformal_alpha: req.conformal_alpha,
                    status: String::from("SUCCEEDED"),
                    spec_json,
                    metrics_json: resp.metrics_json.clone(),
                    output_dataset: resp.output_dataset.clone(),
                    created_by: actor,
                    created_at: Utc::now(),
                },
            )
            .await?;

        Ok(OperatorOutcome::Completed(serde_json::json!({
            "run_id": saved.id,
            "dataset_name": saved.dataset_name,
            "model_kind": saved.model_kind,
            "reconciliation": saved.reconciliation,
            "horizon_steps": saved.horizon_steps,
            "empirical_coverage": resp.empirical_coverage,
            "max_reconciliation_error": resp.max_reconciliation_error,
            "points_count": resp.points.len(),
            "metrics_json": resp.metrics_json,
            "output_dataset": resp.output_dataset,
            "duration_ms": resp.duration_ms,
        })))
    }
}

fn parse_forecast_config(raw: &serde_json::Value) -> Result<ForecastRunRequest, AppError> {
    let dataset_name = parse_required_string(raw, "dataset_name")?;
    let time_col =
        parse_optional_string_any(raw, &["time_col"])?.unwrap_or_else(|| String::from("ds"));
    let entity_col = parse_optional_string_any(raw, &["entity_col"])?
        .unwrap_or_else(|| String::from("unique_id"));
    let value_col =
        parse_optional_string_any(raw, &["value_col"])?.unwrap_or_else(|| String::from("y"));
    let model_kind = match parse_optional_string_any(raw, &["model_kind"])? {
        Some(s) => s.parse::<ForecastModelKind>()?,
        None => ForecastModelKind::AutoArima,
    };
    let reconciliation = match parse_optional_string_any(raw, &["reconciliation"])? {
        Some(s) => s.parse::<ForecastReconciliation>()?,
        None => ForecastReconciliation::None,
    };
    let horizon_i64 = parse_optional_i64_any(raw, &["horizon_steps"])?
        .ok_or_else(|| AppError::bad("INVALID_ARGUMENT", "missing 'horizon_steps'"))?;
    let horizon_steps = i32::try_from(horizon_i64)
        .map_err(|_| AppError::bad("LIMIT_OUT_OF_RANGE", "horizon_steps must be in 1..=365"))?;
    if !(1..=365).contains(&horizon_steps) {
        return Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            format!("horizon_steps must be in 1..=365, got {horizon_steps}"),
        ));
    }
    let embargo_steps = match parse_optional_i64_any(raw, &["embargo_steps"])? {
        Some(v) => i32::try_from(v)
            .map_err(|_| AppError::bad("INVALID_ARGUMENT", "embargo_steps out of range"))?,
        None => 0,
    };
    if model_kind == ForecastModelKind::LightgbmConformal && embargo_steps < horizon_steps {
        return Err(AppError::bad(
            "EMBARGO_REQUIRED",
            format!(
                "LIGHTGBM_CONFORMAL requires embargo_steps ({embargo_steps}) >= horizon_steps ({horizon_steps})"
            ),
        ));
    }
    let conformal_alpha = parse_optional_f64(raw, "conformal_alpha")?;
    if let Some(alpha) = conformal_alpha
        && (!(alpha > 0.0 && alpha < 0.5))
    {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "conformal_alpha must be strictly inside (0.0, 0.5)",
        ));
    }
    let hierarchy_edges: Vec<ForecastHierarchyEdge> = match raw.get("hierarchy_edges") {
        Some(val) => serde_json::from_value(val.clone()).map_err(|err| {
            AppError::bad(
                "INVALID_ARGUMENT",
                format!("invalid hierarchy_edges: {err}"),
            )
        })?,
        None => Vec::new(),
    };
    let season_length = parse_optional_u32(raw, "season_length")?;
    let output_dataset = parse_optional_string_any(raw, &["output_dataset"])?;
    let random_seed = parse_optional_u64(raw, "random_seed")?.unwrap_or(42);

    Ok(ForecastRunRequest {
        dataset_name,
        time_col,
        entity_col,
        value_col,
        model_kind,
        reconciliation,
        horizon_steps,
        embargo_steps,
        conformal_alpha,
        hierarchy_edges,
        season_length,
        output_dataset,
        random_seed,
    })
}

impl<R, S> Operator for ForecastSeriesOperator<R, S>
where
    R: DatasetRepository + AnalyticsRepository + 'static,
    S: SidecarPort + 'static,
{
    fn kind(&self) -> FlowOperator {
        FlowOperator::ForecastSeries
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

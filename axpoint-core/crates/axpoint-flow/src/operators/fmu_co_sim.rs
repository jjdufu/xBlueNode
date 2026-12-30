//! `FMU_CO_SIM` operator validating registered `.fmu` assets (`ax_sim_fmu_models`) and
//! invoking Sidecar `FMPy` FMI 2.0/3.0 co-simulation (`04-STEP50` §50.0).

use std::collections::BTreeMap;
use std::sync::Arc;

use axpoint_domain::AppError;
use axpoint_domain::enums::FlowOperator;
use axpoint_domain::flow::{Operator, OperatorContext, OperatorOutcome};
use axpoint_domain::platform::BoxFuture;
use axpoint_domain::ports::{SidecarPort, SimRepository};
use axpoint_domain::sim::FmuSimulateRequest;

use super::{
    parse_optional_f64, parse_optional_string_any, parse_optional_string_vec, parse_required_f64,
    parse_required_string, templated_number_schema,
};

const MAX_FMU_CO_SIM_STEPS: f64 = 10_000.0;

/// Studio palette display name for `FMU_CO_SIM`.
pub const DISPLAY_NAME: &str = "FMI 物理联合仿真";

/// Studio palette short description for `FMU_CO_SIM`.
pub const DESCRIPTION: &str =
    "校验租户受控 FMI 2.0/3.0 模型资产与 SHA-256 摘要，并调度 Sidecar FMPy 执行物理协同仿真";

/// Returns the JSON Schema validating `FMU_CO_SIM` node `config`.
#[must_use]
pub fn config_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "subgraph_slug": { "type": "string", "minLength": 1, "maxLength": 64 },
            "model_slug": { "type": "string", "minLength": 1, "maxLength": 64 },
            "start_time": templated_number_schema(),
            "stop_time": templated_number_schema(),
            "step_size": templated_number_schema(),
            "start_values": {
                "type": "object",
                "additionalProperties": { "type": "number" }
            },
            "input_series": {
                "type": "object",
                "additionalProperties": {
                    "type": "array",
                    "items": { "type": "number" }
                }
            },
            "output_vars": { "type": "array", "items": { "type": "string" } }
        },
        "required": ["model_slug", "stop_time", "step_size"],
        "additionalProperties": false
    })
}

/// `FMU_CO_SIM` operator generic over [`SimRepository`] and [`SidecarPort`].
pub struct FmuCoSimOperator<R, S> {
    store: Arc<R>,
    sidecar: Arc<S>,
}

impl<R, S> FmuCoSimOperator<R, S>
where
    R: SimRepository + 'static,
    S: SidecarPort + 'static,
{
    /// Constructs a new [`FmuCoSimOperator`].
    #[must_use]
    pub const fn new(store: Arc<R>, sidecar: Arc<S>) -> Self {
        Self { store, sidecar }
    }

    async fn run(&self, ctx: &OperatorContext) -> Result<OperatorOutcome, AppError> {
        if ctx.is_canceled() {
            return Err(AppError::Conflict("RUN_CANCELED"));
        }
        let subgraph_slug = parse_optional_string_any(&ctx.config, &["subgraph_slug"])?
            .unwrap_or_else(|| String::from("main"));
        let model_slug = parse_required_string(&ctx.config, "model_slug")?;
        let start_time = parse_optional_f64(&ctx.config, "start_time")?.unwrap_or(0.0);
        let stop_time = parse_required_f64(&ctx.config, "stop_time")?;
        let step_size = parse_required_f64(&ctx.config, "step_size")?;
        validate_fmu_window(start_time, stop_time, step_size)?;

        let start_values: BTreeMap<String, f64> = match ctx.config.get("start_values") {
            Some(val) if !val.is_null() => serde_json::from_value(val.clone()).map_err(|err| {
                AppError::bad("INVALID_ARGUMENT", format!("invalid start_values: {err}"))
            })?,
            _ => BTreeMap::new(),
        };
        let input_series: BTreeMap<String, Vec<f64>> = match ctx.config.get("input_series") {
            Some(val) if !val.is_null() => serde_json::from_value(val.clone()).map_err(|err| {
                AppError::bad("INVALID_ARGUMENT", format!("invalid input_series: {err}"))
            })?,
            _ => BTreeMap::new(),
        };
        let output_vars = parse_optional_string_vec(&ctx.config, "output_vars")?;

        let Some(model) = self
            .store
            .get_fmu_model(&ctx.tenant_id, &subgraph_slug, &model_slug)
            .await?
        else {
            return Err(AppError::NotFound("FMU_MODEL_NOT_FOUND"));
        };

        let req = FmuSimulateRequest {
            model_slug: model.slug.clone(),
            storage_rel_path: Some(model.storage_rel_path),
            sha256_hex: Some(model.sha256_hex),
            start_time,
            stop_time,
            step_size,
            start_values,
            input_series,
            output_vars,
        };
        let resp = self.sidecar.run_fmu_simulate(&ctx.tenant_id, &req).await?;

        Ok(OperatorOutcome::Completed(serde_json::json!({
            "model_slug": model.slug,
            "fmi_version": resp.fmi_version,
            "step_count": resp.timestamps.len(),
            "timestamps": resp.timestamps,
            "outputs": resp.outputs,
            "duration_ms": resp.duration_ms,
        })))
    }
}

fn validate_fmu_window(start_time: f64, stop_time: f64, step_size: f64) -> Result<(), AppError> {
    if !start_time.is_finite() || !stop_time.is_finite() || !step_size.is_finite() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "FMU start_time, stop_time, and step_size must be finite",
        ));
    }
    if step_size <= 0.0 || stop_time <= start_time {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "FMU requires step_size > 0 and stop_time > start_time",
        ));
    }
    let steps = (stop_time - start_time) / step_size;
    if steps > MAX_FMU_CO_SIM_STEPS {
        return Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            format!("FMU step count ({steps:.1}) exceeds cap of {MAX_FMU_CO_SIM_STEPS}"),
        ));
    }
    Ok(())
}

impl<R, S> Operator for FmuCoSimOperator<R, S>
where
    R: SimRepository + 'static,
    S: SidecarPort + 'static,
{
    fn kind(&self) -> FlowOperator {
        FlowOperator::FmuCoSim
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

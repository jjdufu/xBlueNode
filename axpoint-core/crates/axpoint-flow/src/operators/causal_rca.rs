//! `CAUSAL_RCA` operator running Sidecar counterfactual anomaly / distribution-shift RCA
//! or causal discovery (`04-STEP50` §50.0).

use std::collections::BTreeMap;
use std::sync::Arc;

use axpoint_domain::AppError;
use axpoint_domain::enums::{CausalRunKind, FlowOperator};
use axpoint_domain::flow::{Operator, OperatorContext, OperatorOutcome};
use axpoint_domain::platform::BoxFuture;
use axpoint_domain::ports::{SidecarPort, SimRepository, StudioRepository};
use axpoint_domain::sim::{CausalDagEdge, CausalRcaRequest, CausalRunRecord};
use chrono::Utc;
use uuid::Uuid;

use super::{
    TEMPLATE_EXPR_PATTERN, parse_optional_string_any, parse_optional_u64, parse_required_string,
};

/// Studio palette display name for `CAUSAL_RCA`.
pub const DISPLAY_NAME: &str = "反事实根因归因";

/// Studio palette short description for `CAUSAL_RCA`.
pub const DESCRIPTION: &str =
    "基于 xBlueStudio 因果图拓扑通过 DoWhy-GCM 执行反事实异常/分布漂移根因归因并落库审计";

/// Returns the JSON Schema validating `CAUSAL_RCA` node `config`.
#[must_use]
pub fn config_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "subgraph_slug": { "type": "string", "minLength": 1, "maxLength": 64 },
            "run_kind": {
                "oneOf": [
                    {
                        "type": "string",
                        "enum": [
                            "RCA_ANOMALY",
                            "RCA_DISTRIBUTION_SHIFT",
                            "DISCOVERY_PCMCI",
                            "DISCOVERY_LPCMCI",
                            "INFLUENCE_MEU"
                        ]
                    },
                    { "type": "string", "pattern": TEMPLATE_EXPR_PATTERN }
                ]
            },
            "target_node": { "type": "string", "minLength": 1, "maxLength": 128 },
            "lake_table": { "type": "string", "minLength": 1, "maxLength": 128 },
            "dag_edges": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "src": { "type": "string", "minLength": 1 },
                        "dst": { "type": "string", "minLength": 1 }
                    },
                    "required": ["src", "dst"],
                    "additionalProperties": false
                }
            },
            "baseline_rows": { "type": "array", "items": { "type": "object" } },
            "anomaly_rows": { "type": "array", "items": { "type": "object" } },
            "random_seed": { "type": "integer", "minimum": 0 }
        },
        "required": ["target_node"],
        "additionalProperties": false
    })
}

/// `CAUSAL_RCA` operator generic over [`SimRepository`] + [`StudioRepository`] and [`SidecarPort`].
pub struct CausalRcaOperator<R, S> {
    store: Arc<R>,
    sidecar: Arc<S>,
}

impl<R, S> CausalRcaOperator<R, S>
where
    R: SimRepository + StudioRepository + 'static,
    S: SidecarPort + 'static,
{
    /// Constructs a new [`CausalRcaOperator`].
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
        let run_kind = match parse_optional_string_any(&ctx.config, &["run_kind"])? {
            Some(raw) => raw.parse::<CausalRunKind>()?,
            None => CausalRunKind::RcaAnomaly,
        };
        let target_node = parse_required_string(&ctx.config, "target_node")?;
        let lake_table = parse_optional_string_any(&ctx.config, &["lake_table"])?;
        let random_seed = parse_optional_u64(&ctx.config, "random_seed")?.unwrap_or(42);

        let mut dag_edges: Vec<CausalDagEdge> = match ctx.config.get("dag_edges") {
            Some(val) => serde_json::from_value(val.clone()).map_err(|err| {
                AppError::bad("INVALID_ARGUMENT", format!("invalid dag_edges: {err}"))
            })?,
            None => Vec::new(),
        };
        if dag_edges.is_empty() {
            let published = self
                .store
                .get_published_schema(&ctx.tenant_id, &subgraph_slug)
                .await?;
            for et in &published.doc.edge_types {
                dag_edges.push(CausalDagEdge {
                    src: et.src_type_name.clone(),
                    dst: et.dst_type_name.clone(),
                });
            }
        }
        let baseline_rows: Vec<BTreeMap<String, f64>> = match ctx.config.get("baseline_rows") {
            Some(val) => serde_json::from_value(val.clone()).map_err(|err| {
                AppError::bad("INVALID_ARGUMENT", format!("invalid baseline_rows: {err}"))
            })?,
            None => Vec::new(),
        };
        let anomaly_rows: Vec<BTreeMap<String, f64>> = match ctx.config.get("anomaly_rows") {
            Some(val) => serde_json::from_value(val.clone()).map_err(|err| {
                AppError::bad("INVALID_ARGUMENT", format!("invalid anomaly_rows: {err}"))
            })?,
            None => Vec::new(),
        };

        let req = CausalRcaRequest {
            subgraph_slug: subgraph_slug.clone(),
            run_kind,
            dag_edges,
            target_node,
            baseline_rows,
            anomaly_rows,
            lake_table,
            random_seed,
        };
        let resp = self.sidecar.run_causal_rca(&ctx.tenant_id, &req).await?;

        let actor = (!ctx.principal.user_id.is_nil()).then_some(ctx.principal.user_id);
        let spec_json = serde_json::to_value(&req).map_err(|err| {
            AppError::bad(
                "INVALID_ARGUMENT",
                format!("serialize causal RCA req: {err}"),
            )
        })?;
        let result_json = serde_json::to_value(&resp)
            .map_err(|err| AppError::Database(format!("serialize causal RCA response: {err}")))?;
        let saved = self
            .store
            .save_causal_run(
                &ctx.tenant_id,
                &CausalRunRecord {
                    id: Uuid::new_v4(),
                    subgraph_slug,
                    run_kind,
                    status: String::from("SUCCEEDED"),
                    spec_json,
                    result_json,
                    proposed_draft_id: None,
                    duration_ms: resp.duration_ms,
                    created_by: actor,
                    created_at: Utc::now(),
                },
            )
            .await?;

        Ok(OperatorOutcome::Completed(serde_json::json!({
            "run_id": saved.id,
            "run_kind": saved.run_kind,
            "target_node": resp.target_node,
            "attributions": resp.attributions,
            "duration_ms": resp.duration_ms,
        })))
    }
}

impl<R, S> Operator for CausalRcaOperator<R, S>
where
    R: SimRepository + StudioRepository + 'static,
    S: SidecarPort + 'static,
{
    fn kind(&self) -> FlowOperator {
        FlowOperator::CausalRca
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

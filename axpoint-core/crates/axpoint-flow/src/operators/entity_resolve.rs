//! `ENTITY_RESOLVE` operator running Sidecar Fellegi-Sunter probabilistic entity resolution
//! (`xb_er_runs` + `xb_er_candidates`, `04-STEP50` §50.0).

use std::sync::Arc;

use axpoint_domain::AppError;
use axpoint_domain::enums::{ErDecision, ErMode, FlowOperator};
use axpoint_domain::flow::{Operator, OperatorContext, OperatorOutcome};
use axpoint_domain::platform::BoxFuture;
use axpoint_domain::ports::{SidecarPort, StudioRepository};
use axpoint_domain::studio::{
    ErCandidateRecord, ErComparisonRule, ErRunRecord, SidecarErLinkRequest,
};
use chrono::Utc;
use uuid::Uuid;

use super::{
    TEMPLATE_EXPR_PATTERN, parse_optional_f64, parse_optional_string_any,
    parse_optional_string_vec, parse_optional_u32, parse_optional_u64, parse_required_string,
};

/// Studio palette display name for `ENTITY_RESOLVE`.
pub const DISPLAY_NAME: &str = "概率实体消歧";

/// Studio palette short description for `ENTITY_RESOLVE`.
pub const DESCRIPTION: &str =
    "调用 Sidecar Splink 执行 Fellegi-Sunter 贝叶斯实体解析，生成可审计的合并/桥接候选集";

/// Returns the JSON Schema validating `ENTITY_RESOLVE` node `config`.
#[must_use]
pub fn config_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "subgraph_slug": { "type": "string", "minLength": 1, "maxLength": 64 },
            "mode": {
                "oneOf": [
                    { "type": "string", "enum": ["DEDUPE", "LINK"] },
                    { "type": "string", "pattern": TEMPLATE_EXPR_PATTERN }
                ]
            },
            "left_lake_table": { "type": "string", "minLength": 1, "maxLength": 128 },
            "right_lake_table": { "type": "string", "minLength": 1, "maxLength": 128 },
            "id_column": { "type": "string", "minLength": 1, "maxLength": 128 },
            "blocking_rules": { "type": "array", "items": { "type": "string" } },
            "comparisons": { "type": "array", "items": { "type": "object" } },
            "match_threshold": { "type": "number", "minimum": 0.5, "maximum": 1.0 },
            "auto_merge_threshold": { "type": "number", "minimum": 0.5, "maximum": 1.0 },
            "max_candidates": { "type": "integer", "minimum": 1, "maximum": 5000 },
            "random_seed": { "type": "integer", "minimum": 0 }
        },
        "required": ["left_lake_table", "id_column"],
        "additionalProperties": false
    })
}

/// `ENTITY_RESOLVE` operator generic over [`StudioRepository`] and [`SidecarPort`].
pub struct EntityResolveOperator<R, S> {
    store: Arc<R>,
    sidecar: Arc<S>,
}

impl<R, S> EntityResolveOperator<R, S>
where
    R: StudioRepository + 'static,
    S: SidecarPort + 'static,
{
    /// Constructs a new [`EntityResolveOperator`].
    #[must_use]
    pub const fn new(store: Arc<R>, sidecar: Arc<S>) -> Self {
        Self { store, sidecar }
    }

    async fn run(&self, ctx: &OperatorContext) -> Result<OperatorOutcome, AppError> {
        if ctx.is_canceled() {
            return Err(AppError::Conflict("RUN_CANCELED"));
        }
        let (subgraph_slug, sidecar_req) = parse_er_op_config(&ctx.tenant_id, &ctx.config)?;
        let mode = sidecar_req.mode;
        let resp = self
            .sidecar
            .run_er_link(&ctx.tenant_id, &sidecar_req)
            .await?;

        let run_id = Uuid::new_v4();
        let actor = (!ctx.principal.user_id.is_nil()).then_some(ctx.principal.user_id);
        let cand_records: Vec<ErCandidateRecord> = resp
            .candidates
            .iter()
            .map(|c| ErCandidateRecord {
                id: Uuid::new_v4(),
                run_id,
                left_source: c.left_source.clone(),
                left_key: c.left_key.clone(),
                right_source: c.right_source.clone(),
                right_key: c.right_key.clone(),
                match_probability: c.match_probability.clamp(0.0, 1.0),
                match_weight: c.match_weight,
                cluster_id: c.cluster_id.clone(),
                bayes_breakdown: c.bayes_breakdown.clone(),
                decision: ErDecision::Pending,
                decided_by: None,
                decided_at: None,
            })
            .collect();
        let cand_count = i32::try_from(cand_records.len()).unwrap_or(i32::MAX);
        let spec_json = serde_json::to_value(&sidecar_req).map_err(|err| {
            AppError::bad("INVALID_ARGUMENT", format!("serialize ER request: {err}"))
        })?;
        let summary_json = serde_json::json!({
            "pairs_evaluated": resp.pairs_evaluated,
            "candidates": cand_records.len(),
            "model_params": resp.model_params_json,
            "duration_ms": resp.duration_ms,
        });
        let run_record = ErRunRecord {
            id: run_id,
            subgraph_slug,
            mode,
            status: String::from("SUCCEEDED"),
            spec_json,
            summary_json: summary_json.clone(),
            candidate_count: cand_count,
            created_by: actor,
            created_at: Utc::now(),
        };
        let saved = self
            .store
            .create_er_run(&ctx.tenant_id, &run_record, &cand_records)
            .await?;

        Ok(OperatorOutcome::Completed(serde_json::json!({
            "run_id": saved.id,
            "mode": saved.mode,
            "candidate_count": saved.candidate_count,
            "summary": summary_json,
        })))
    }
}

fn parse_er_op_config(
    tenant_id: &str,
    raw: &serde_json::Value,
) -> Result<(String, SidecarErLinkRequest), AppError> {
    let subgraph_slug =
        parse_optional_string_any(raw, &["subgraph_slug"])?.unwrap_or_else(|| String::from("main"));
    let mode = match parse_optional_string_any(raw, &["mode"])? {
        Some(raw_m) => raw_m.parse::<ErMode>()?,
        None => ErMode::Dedupe,
    };
    let left_table = parse_required_string(raw, "left_lake_table")?;
    let right_table = parse_optional_string_any(raw, &["right_lake_table"])?;
    let id_column = parse_required_string(raw, "id_column")?;

    let mut lake_tables = vec![left_table];
    if let Some(rt) = right_table {
        lake_tables.push(rt);
    }
    if mode == ErMode::Link && lake_tables.len() < 2 {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "LINK mode requires both left_lake_table and right_lake_table",
        ));
    }

    let blocking_rules = parse_optional_string_vec(raw, "blocking_rules")?;
    let comparisons: Vec<ErComparisonRule> = match raw.get("comparisons") {
        Some(val) => serde_json::from_value(val.clone()).map_err(|err| {
            AppError::bad("INVALID_ARGUMENT", format!("invalid comparisons: {err}"))
        })?,
        None => Vec::new(),
    };
    let match_threshold = parse_optional_f64(raw, "match_threshold")?.unwrap_or(0.65);
    let auto_merge_threshold = parse_optional_f64(raw, "auto_merge_threshold")?.unwrap_or(0.95);
    let max_candidates = parse_optional_u32(raw, "max_candidates")?.unwrap_or(500);
    let random_seed = parse_optional_u64(raw, "random_seed")?.unwrap_or(42);

    Ok((
        subgraph_slug,
        SidecarErLinkRequest {
            tenant_id: String::from(tenant_id),
            mode,
            lake_tables,
            inline_records: Vec::new(),
            unique_id_column: id_column,
            blocking_rules,
            comparisons,
            match_threshold,
            auto_merge_threshold,
            max_candidates,
            random_seed,
        },
    ))
}

impl<R, S> Operator for EntityResolveOperator<R, S>
where
    R: StudioRepository + 'static,
    S: SidecarPort + 'static,
{
    fn kind(&self) -> FlowOperator {
        FlowOperator::EntityResolve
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

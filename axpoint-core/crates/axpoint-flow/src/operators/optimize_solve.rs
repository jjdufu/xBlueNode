//! `OPTIMIZE_SOLVE` operator executing Sidecar constrained optimization with mandatory
//! Rust forward-kernel re-verification (`04-STEP50` §50.0–§50.1).

use std::sync::Arc;

use axpoint_domain::AppError;
use axpoint_domain::enums::{FlowOperator, OptimizeSolverKind, OptimizeStatus};
use axpoint_domain::flow::{Operator, OperatorContext, OperatorOutcome};
use axpoint_domain::platform::BoxFuture;
use axpoint_domain::ports::{SidecarPort, SimRepository};
use axpoint_domain::sim::uncertainty::solve_indexed_with_events;
use axpoint_domain::sim::{
    DeadlineDiagnostic, IndexedSimGraph, OptimizeSolveRequest, OptimizeSolveResponse, SimMode,
    SimOptimizationRecord, SimParams,
};
use chrono::Utc;
use uuid::Uuid;

use super::{
    TEMPLATE_EXPR_PATTERN, parse_optional_string_any, parse_required_uuid, templated_uuid_schema,
};

/// Studio palette display name for `OPTIMIZE_SOLVE`.
pub const DISPLAY_NAME: &str = "处方级约束优化";

/// Studio palette short description for `OPTIMIZE_SOLVE`.
pub const DESCRIPTION: &str =
    "调用 Sidecar 运筹优化求解器反求最优干预动作，并使用 Rust 前向推演内核复核红线约束";

/// Returns the JSON Schema validating `OPTIMIZE_SOLVE` node `config`.
#[must_use]
pub fn config_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "sandbox_id": templated_uuid_schema(),
            "solver_kind": {
                "oneOf": [
                    {
                        "type": "string",
                        "enum": ["ORTOOLS_CPSAT", "ORTOOLS_VRP", "HIGHS_MIP", "SCIP_MINLP", "CASADI_NMPC"]
                    },
                    { "type": "string", "pattern": TEMPLATE_EXPR_PATTERN }
                ]
            },
            "spec": { "type": "object" }
        },
        "required": ["sandbox_id", "spec"],
        "additionalProperties": false
    })
}

/// `OPTIMIZE_SOLVE` operator generic over [`SimRepository`] and [`SidecarPort`].
pub struct OptimizeSolveOperator<R, S> {
    store: Arc<R>,
    sidecar: Arc<S>,
}

impl<R, S> OptimizeSolveOperator<R, S>
where
    R: SimRepository + 'static,
    S: SidecarPort + 'static,
{
    /// Constructs a new [`OptimizeSolveOperator`].
    #[must_use]
    pub const fn new(store: Arc<R>, sidecar: Arc<S>) -> Self {
        Self { store, sidecar }
    }

    async fn run(&self, ctx: &OperatorContext) -> Result<OperatorOutcome, AppError> {
        if ctx.is_canceled() {
            return Err(AppError::Conflict("RUN_CANCELED"));
        }
        let (sandbox_id, mut solve_req) = parse_optimize_config(&ctx.config)?;

        let Some(_sandbox) = self.store.get_sandbox(&ctx.tenant_id, sandbox_id).await? else {
            return Err(AppError::NotFound("SANDBOX_NOT_FOUND"));
        };
        let graph = self.store.load_graph(&ctx.tenant_id, sandbox_id).await?;
        let indexed = IndexedSimGraph::from_sim_graph(&graph)?;

        let mut solver_resp = self
            .sidecar
            .run_optimize_solve(&ctx.tenant_id, &solve_req)
            .await?;
        verify_proposal_with_forward_kernel(&indexed, &solve_req, &mut solver_resp)?;

        if solve_req.name.trim().is_empty() {
            solve_req.name = String::from("flow-optimization");
        }
        let actor = (!ctx.principal.user_id.is_nil()).then_some(ctx.principal.user_id);
        let opt_id = Uuid::new_v4();
        let spec_json = serde_json::to_value(&solve_req).map_err(|err| {
            AppError::bad(
                "INVALID_ARGUMENT",
                format!("serialize optimize spec: {err}"),
            )
        })?;
        let now = Utc::now();
        let saved = self
            .store
            .save_sim_optimization(
                &ctx.tenant_id,
                &SimOptimizationRecord {
                    id: opt_id,
                    sandbox_id,
                    name: solve_req.name,
                    solver_kind: solve_req.solver_kind,
                    status: solver_resp.status,
                    spec_json,
                    proposed_actions: solver_resp.proposed_actions.clone(),
                    objective_value: solver_resp.objective_value,
                    optimality_gap: solver_resp.optimality_gap,
                    diagnostics_json: solver_resp.diagnostics_json.clone(),
                    linked_scenario_id: None,
                    duration_ms: solver_resp.duration_ms,
                    created_by: actor,
                    created_at: now,
                    completed_at: Some(now),
                },
            )
            .await?;

        Ok(OperatorOutcome::Completed(serde_json::json!({
            "optimization_id": saved.id,
            "sandbox_id": sandbox_id,
            "status": saved.status,
            "objective_value": saved.objective_value,
            "proposed_actions": saved.proposed_actions,
            "verified_by_forward_kernel": solver_resp.verified_by_forward_kernel,
            "residual_breaches": solver_resp.residual_breaches,
        })))
    }
}

fn parse_optimize_config(
    raw: &serde_json::Value,
) -> Result<(Uuid, OptimizeSolveRequest), AppError> {
    let sandbox_id = parse_required_uuid(raw, "sandbox_id")?;
    let mut spec_val = raw
        .get("spec")
        .cloned()
        .ok_or_else(|| AppError::bad("INVALID_ARGUMENT", "missing 'spec' object"))?;
    if !spec_val.is_object() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "'spec' must be an object",
        ));
    }
    if let Some(sk_str) = parse_optional_string_any(raw, &["solver_kind"])?
        && let Some(obj) = spec_val.as_object_mut()
        && !obj.contains_key("solver_kind")
    {
        let sk: OptimizeSolverKind = sk_str.parse()?;
        obj.insert(
            String::from("solver_kind"),
            serde_json::Value::String(String::from(sk.as_str())),
        );
    }
    if let Some(obj) = spec_val.as_object_mut()
        && !obj.contains_key("name")
    {
        obj.insert(
            String::from("name"),
            serde_json::Value::String(String::from("flow-optimization")),
        );
    }
    let req: OptimizeSolveRequest = serde_json::from_value(spec_val).map_err(|err| {
        AppError::bad(
            "INVALID_ARGUMENT",
            format!("invalid OPTIMIZE_SOLVE spec: {err}"),
        )
    })?;
    Ok((sandbox_id, req))
}

fn verify_proposal_with_forward_kernel(
    indexed: &IndexedSimGraph,
    req: &OptimizeSolveRequest,
    resp: &mut OptimizeSolveResponse,
) -> Result<(), AppError> {
    let feasible = matches!(
        resp.status,
        OptimizeStatus::Optimal | OptimizeStatus::Feasible
    );
    if !feasible || resp.proposed_actions.is_empty() {
        resp.verified_by_forward_kernel = false;
        resp.residual_breaches.clear();
        return Ok(());
    }

    let mut params = SimParams::default();
    if req.constraints.is_empty() && !resp.proposed_actions.iter().any(|a| a.at_step > 0) {
        params.mode = SimMode::Steady;
    } else {
        params.mode = SimMode::Stepped;
    }
    let forward = solve_indexed_with_events(
        indexed,
        &resp.proposed_actions,
        &params,
        &[],
        &req.constraints,
    )?;
    let breaches: Vec<DeadlineDiagnostic> = forward
        .deadline_report
        .map_or_default(|rep| rep.items.into_iter().filter(|d| d.breached).collect());
    resp.verified_by_forward_kernel = breaches.is_empty();
    resp.residual_breaches = breaches;
    if let Some(obj) = resp.diagnostics_json.as_object_mut() {
        obj.insert(
            String::from("verified_by_forward_kernel"),
            serde_json::Value::Bool(resp.verified_by_forward_kernel),
        );
        obj.insert(
            String::from("residual_breaches_count"),
            serde_json::Value::from(resp.residual_breaches.len()),
        );
    }
    Ok(())
}

impl<R, S> Operator for OptimizeSolveOperator<R, S>
where
    R: SimRepository + 'static,
    S: SidecarPort + 'static,
{
    fn kind(&self) -> FlowOperator {
        FlowOperator::OptimizeSolve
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

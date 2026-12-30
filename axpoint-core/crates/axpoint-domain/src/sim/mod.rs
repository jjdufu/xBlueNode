//! `AxSim` Copy-on-Write causal simulation kernel, scenarios, checkpoints, and decision contracts (`09-STEP10`).

pub mod action;
pub mod deadline;
pub mod explain;
pub mod graph;
pub mod preflight;
pub mod replay;
pub mod scc;
pub mod sensitivity;
pub mod steady;
pub mod stepped;
pub mod uncertainty;

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::enums::{
    CausalRunKind, DeadlineWindowStatus, FmiVersion, InterventionMode, MonteCarloSamplerKind,
    OptimizeSolverKind, OptimizeStatus, PhysicsEngineKind, SimEventTriggerKind, SimThresholdOp,
};
use crate::geo_ops::{GeoShapeDto, SpatialFilterSpec};
use crate::graph::{GeoPoint, TraversalDirection};
use crate::topology::{AxSandboxRecord, AxSimAction};

pub use action::{NormalizedAction, normalize_actions, normalize_actions_indexed};
pub use explain::{
    ImpactPathExplanation, PathStepDetail, compute_hop_distances, compute_top_paths,
    explain_impact_path,
};
pub use graph::{
    CompiledEdge, EdgeSaturation, IndexedSimGraph, IndexedSimNode, NodeIdx, PropagationClamp,
    PropagationCurve, PropagationRule, PropagationSpec, SimGraph, SimLink, SimNode, aggregate_kpis,
    apply_clamp, eval_edge_delta, merge_clamps,
};
pub use preflight::{
    ScopeBoundaryEdgeGroup, ScopeInducedEdgeGroup, ScopePreflightReport, ScopePreflightRequest,
    ScopePreflightSlice, ScopeReadinessGrade, TruncatedEdgeDiagnostic, evaluate_scope_preflight,
};
pub use replay::{
    AllOriginsCohortStats, CreateSimReplayRequest, PanelColumnMapping, PanelEntityBar,
    PanelReplayExecutionOutput, PanelReplaySpec, PanelStepSlice, ReplaySlotSnapshot,
    ReplayStepPoint, SimReplayRecord, SimReplaySeriesResponse, SingleOriginReplayResult,
    eligible_origin_indices, execute_replay_sequential, quantile_f64, run_single_origin_replay,
    summarize_cohort_runs,
};
pub use scc::{SccGraph, is_cyclic_component, tarjan_scc_topo};
pub use sensitivity::{analyze_sensitivity, analyze_sensitivity_indexed};

/// Default maximum node count permitted when cloning an `AxSim` sandbox without explicit truncation.
pub const DEFAULT_SANDBOX_MAX_NODES: usize = 50_000;

/// Maximum recursive traversal depth permitted when scoping an `AxSim` sandbox clone.
pub const MAX_SANDBOX_SCOPE_DEPTH: u32 = 6;

/// Default `SimParams::damping` factor (`α ∈ (0, 1]`).
pub const DEFAULT_SIM_DAMPING: f64 = 0.85;

/// Default `SimParams::tolerance` infinity-norm convergence threshold.
pub const DEFAULT_SIM_TOLERANCE: f64 = 1e-9;

/// Default `SimParams::max_iterations` inside cyclic strongly connected components.
pub const DEFAULT_SIM_MAX_ITERATIONS: u32 = 500;

/// Default `SimParams::min_effect` relative change filter below which impacts are omitted.
pub const DEFAULT_SIM_MIN_EFFECT: f64 = 1e-6;

/// Default `SimParams::horizon_steps` for stepped temporal simulation (`1..=104`).
pub const DEFAULT_SIM_HORIZON_STEPS: u32 = 12;

/// Default `SimParams::checkpoint_every` interval.
pub const DEFAULT_SIM_CHECKPOINT_EVERY: u32 = 1;

/// Sandbox provisioning lifecycle status (`ax_sandboxes.status`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum SandboxStatus {
    /// Background scope clone is currently in progress.
    #[serde(rename = "CLONING")]
    Cloning,
    /// Baseline snapshot is captured and ready for overlay edits and scenarios.
    #[default]
    #[serde(rename = "READY")]
    Ready,
    /// Sandbox has been archived and is read-only.
    #[serde(rename = "ARCHIVED")]
    Archived,
}

impl SandboxStatus {
    /// Returns the canonical `SCREAMING_SNAKE_CASE` wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloning => "CLONING",
            Self::Ready => "READY",
            Self::Archived => "ARCHIVED",
        }
    }
}

/// Simulation execution mode (`STEADY`, `STEPPED`, or prescriptive `OPTIMIZE`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum SimMode {
    /// Solve steady-state equilibrium across SCCs using damped Jacobi iteration.
    #[default]
    #[serde(rename = "STEADY")]
    Steady,
    /// Solve step-by-step propagation across `t = 0..=horizon_steps` with lag support.
    #[serde(rename = "STEPPED")]
    Stepped,
    /// Prescriptive inverse optimization solving optimal `AxSimAction` proposals under redline constraints (`04-STEP50` §50.0).
    #[serde(rename = "OPTIMIZE")]
    Optimize,
}

impl SimMode {
    /// Returns the canonical `SCREAMING_SNAKE_CASE` wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Steady => "STEADY",
            Self::Stepped => "STEPPED",
            Self::Optimize => "OPTIMIZE",
        }
    }
}

/// Scenario execution lifecycle status (`ax_sim_scenarios.status`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum ScenarioStatus {
    /// Queued for execution.
    #[default]
    #[serde(rename = "PENDING")]
    Pending,
    /// Currently solving propagation.
    #[serde(rename = "RUNNING")]
    Running,
    /// Completed and impacts persisted.
    #[serde(rename = "SUCCEEDED")]
    Succeeded,
    /// Execution failed (e.g., `SIM_DIVERGENT` or invalid action).
    #[serde(rename = "FAILED")]
    Failed,
}

impl ScenarioStatus {
    /// Returns the canonical `SCREAMING_SNAKE_CASE` wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Running => "RUNNING",
            Self::Succeeded => "SUCCEEDED",
            Self::Failed => "FAILED",
        }
    }
}

/// Decision writeback lifecycle status (`ax_sim_decisions.status`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum DecisionStatus {
    /// Waiting for `ax_approvals` decision (`SIM_APPLY`).
    #[default]
    #[serde(rename = "PENDING_APPROVAL")]
    PendingApproval,
    /// Approval granted; awaiting conflict check and apply.
    #[serde(rename = "APPROVED")]
    Approved,
    /// Atomically applied to production nodes, time series, action log, and outbox.
    #[serde(rename = "APPLIED")]
    Applied,
    /// Rejected or expired during approval.
    #[serde(rename = "REJECTED")]
    Rejected,
    /// Aborted because production values drifted beyond `tolerance_ratio`.
    #[serde(rename = "CONFLICT")]
    Conflict,
    /// Execution failed unexpectedly during apply.
    #[serde(rename = "FAILED")]
    Failed,
}

impl DecisionStatus {
    /// Returns the canonical `SCREAMING_SNAKE_CASE` wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PendingApproval => "PENDING_APPROVAL",
            Self::Approved => "APPROVED",
            Self::Applied => "APPLIED",
            Self::Rejected => "REJECTED",
            Self::Conflict => "CONFLICT",
            Self::Failed => "FAILED",
        }
    }
}

/// Natural-language intent for `POST /api/axsim/ask` (`09-STEP10` §10.7.3).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum SimAskIntent {
    /// Parse a hypothetical "what-if" intervention, create/run a scenario, and explain impacts.
    #[default]
    #[serde(rename = "WHAT_IF")]
    WhatIf,
    /// Query existing scenario `ax_sim_impacts` via in-memory `DuckDB` NL2SQL.
    #[serde(rename = "QUERY_RESULT")]
    QueryResult,
}

/// Subgraph extraction scope for cloning a production slice into an `AxSim` sandbox (`§10.2.1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxScope {
    /// Optional seed node UUIDs to expand from; empty clones all matching tenant nodes.
    #[serde(default)]
    pub root_node_ids: Vec<Uuid>,
    /// BFS expansion hop depth (`0..=6`, default `3` when `root_node_ids` is non-empty).
    #[serde(default = "default_scope_depth")]
    pub depth: u32,
    /// Link traversal direction (`OUT`, `IN`, or `BOTH`).
    #[serde(default = "default_scope_direction")]
    pub direction: TraversalDirection,
    /// Optional node `type_name` whitelist.
    #[serde(default)]
    pub type_names: Vec<String>,
    /// Optional link `link_type` whitelist.
    #[serde(default)]
    pub link_types: Vec<String>,
    /// Hard maximum node cap (default `50_000`); exceeding returns `400 LIMIT_OUT_OF_RANGE`.
    #[serde(default = "default_max_nodes")]
    pub max_nodes: usize,
}

impl Default for SandboxScope {
    fn default() -> Self {
        Self {
            root_node_ids: Vec::new(),
            depth: default_scope_depth(),
            direction: default_scope_direction(),
            type_names: Vec::new(),
            link_types: Vec::new(),
            max_nodes: DEFAULT_SANDBOX_MAX_NODES,
        }
    }
}

/// Monte-Carlo coefficient perturbation configuration (`§10.6`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UncertaintyConfig {
    /// Number of Monte-Carlo draws (`1..=500`).
    #[serde(default = "default_uncertainty_samples")]
    pub samples: u32,
    /// Coefficient of variation `σ` applied multiplicatively as `max(0, 1 + N(0, cv))`.
    #[serde(default = "default_uncertainty_cv")]
    pub coefficient_cv: f64,
    /// Deterministic PRNG seed for `ChaCha8Rng` or Sobol QMC scramble seed.
    #[serde(default = "default_uncertainty_seed")]
    pub seed: u64,
    /// Sampling strategy (`SOBOL_QMC` low-discrepancy default vs `PSEUDO_RANDOM`; `04-STEP50` §50.0).
    #[serde(default)]
    pub sampler_kind: MonteCarloSamplerKind,
}

impl Default for UncertaintyConfig {
    fn default() -> Self {
        Self {
            samples: default_uncertainty_samples(),
            coefficient_cv: default_uncertainty_cv(),
            seed: default_uncertainty_seed(),
            sampler_kind: MonteCarloSamplerKind::SobolQmc,
        }
    }
}

/// Causal simulation execution parameters (`§10.3.3`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimParams {
    /// Propagation solver mode (`STEADY` or `STEPPED`).
    #[serde(default)]
    pub mode: SimMode,
    /// Jacobi damping coefficient `α ∈ (0, 1]` (default `0.85`).
    #[serde(default = "default_damping")]
    pub damping: f64,
    /// Convergence tolerance under infinity norm (default `1e-9`).
    #[serde(default = "default_tolerance")]
    pub tolerance: f64,
    /// Maximum Jacobi iterations per cyclic SCC (default `500`).
    #[serde(default = "default_max_iterations")]
    pub max_iterations: u32,
    /// Minimum relative/absolute effect threshold to retain in output (default `1e-6`).
    #[serde(default = "default_min_effect")]
    pub min_effect: f64,
    /// Optional hop-distance cap from intervention sources (`None` = unlimited).
    #[serde(default)]
    pub max_hops: Option<u32>,
    /// Number of time steps in `STEPPED` mode (`1..=104`, default `12`).
    #[serde(default = "default_horizon_steps")]
    pub horizon_steps: u32,
    /// Optional Monte-Carlo uncertainty sampling configuration.
    #[serde(default)]
    pub uncertainty: Option<UncertaintyConfig>,
    /// Checkpoint persistence stride (`1` = every step in `STEPPED`; power-of-two iterations in `STEADY`).
    #[serde(default = "default_checkpoint_every")]
    pub checkpoint_every: u32,
}

impl Default for SimParams {
    fn default() -> Self {
        Self {
            mode: SimMode::Steady,
            damping: DEFAULT_SIM_DAMPING,
            tolerance: DEFAULT_SIM_TOLERANCE,
            max_iterations: DEFAULT_SIM_MAX_ITERATIONS,
            min_effect: DEFAULT_SIM_MIN_EFFECT,
            max_hops: None,
            horizon_steps: DEFAULT_SIM_HORIZON_STEPS,
            uncertainty: None,
            checkpoint_every: DEFAULT_SIM_CHECKPOINT_EVERY,
        }
    }
}

/// Non-fatal simulation diagnostic warning (e.g., `METRIC_MISSING` on an intermediate node).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimWarning {
    /// Affected node UUID.
    pub node_id: Uuid,
    /// Machine-readable warning code (e.g., `METRIC_MISSING`).
    pub code: String,
    /// Human-readable explanation.
    pub message: String,
}

/// Single time-step value in a `STEPPED` simulation series (`§10.5`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepSeriesPoint {
    /// Zero-based simulation time step.
    pub step: u32,
    /// Metric value at `step`.
    pub value: f64,
}

/// Single node/metric causal impact entry (`§10.4`–`§10.7`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImpactRow {
    /// Node UUID.
    pub node_id: Uuid,
    /// Node `type_name`.
    pub type_name: String,
    /// Node display title.
    pub title: String,
    /// Affected metric key.
    #[serde(alias = "metric_key")]
    pub metric: String,
    /// Baseline value before intervention (`None` when `ABSOLUTE` intervenes on a missing metric).
    pub before_val: Option<f64>,
    /// Simulated value after propagation and clamping.
    pub after_val: f64,
    /// Absolute difference (`after_val - before_val`), `None` if `before_val` is missing.
    pub delta: Option<f64>,
    /// Relative ratio `(after_val - before_val) / before_val`, `None` if `before_val` is missing or zero.
    pub delta_ratio: Option<f64>,
    /// 10th percentile under uncertainty sampling, if enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p10: Option<f64>,
    /// 90th percentile under uncertainty sampling, if enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p90: Option<f64>,
    /// Shortest hop distance from any intervention target (`0` = intervened node).
    pub hop_distance: u32,
    /// Dominant causal propagation path `[source_node_id, ..., node_id]` maximizing `Π |W|`.
    #[serde(default)]
    pub top_path: Vec<Uuid>,
    /// Time-step series populated for top 50 impacted nodes in `STEPPED` mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<StepSeriesPoint>,
}

/// Per-`(type_name, metric)` aggregated KPI summary across affected nodes (`§10.7.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimKpiRow {
    /// Node type name.
    pub type_name: String,
    /// Metric key.
    pub metric: String,
    /// Sum of baseline values across impacted nodes with numeric baseline.
    pub before_sum: f64,
    /// Sum of simulated values across impacted nodes.
    pub after_sum: f64,
    /// Total absolute change (`after_sum - before_sum`).
    pub delta: f64,
    /// Relative change across the group (`delta / before_sum`), `None` if `before_sum == 0`.
    pub delta_ratio: Option<f64>,
    /// Number of impacted nodes of this type/metric.
    pub affected_nodes: usize,
}

/// Incremental replay checkpoint snapshot (`ax_sim_checkpoints`, `§10.5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Sequential checkpoint index (`0..=horizon_steps` or iteration sample index).
    pub seq: i32,
    /// Human-readable checkpoint label (e.g., `"t=0"` or `"iter=4"`).
    pub label: String,
    /// Sparse map `{node_id: {metric: value}}` containing only values changed since previous checkpoint.
    pub changes: serde_json::Value,
}

/// Scheduled (`AT_STEP`) or conditional (`METRIC_THRESHOLD`) event queued in `STEPPED` simulation (`06-STEP28` §28.0 & §28.2.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimEventSpec {
    /// Stable event identifier within the scenario (e.g., `"ev_port_recover"`).
    pub id: String,
    /// Optional human-readable event label.
    #[serde(default)]
    pub name: String,
    /// Activation trigger kind (`AT_STEP` or `METRIC_THRESHOLD`).
    #[serde(default)]
    pub trigger_kind: SimEventTriggerKind,
    /// Target discrete step `t` when `trigger_kind == AT_STEP`.
    #[serde(default)]
    pub at_step: Option<u32>,
    /// Watched business node UUID when `trigger_kind == METRIC_THRESHOLD`.
    #[serde(default)]
    pub watch_node_id: Option<Uuid>,
    /// Watched metric key on `watch_node_id` when `trigger_kind == METRIC_THRESHOLD`.
    #[serde(default)]
    pub watch_metric: Option<String>,
    /// Threshold comparison operator (`LT | LTE | GT | GTE`) evaluated against step `t - 1` value.
    #[serde(default)]
    pub op: Option<SimThresholdOp>,
    /// Numeric threshold value when `trigger_kind == METRIC_THRESHOLD`.
    #[serde(default)]
    pub threshold: Option<f64>,
    /// Minimum discrete steps between consecutive firings (`0` = allowed on consecutive steps).
    #[serde(default)]
    pub cooldown_steps: u32,
    /// Maximum number of times this conditional trigger may fire (`1` default when `0` is omitted via `default_max_fires`).
    #[serde(default = "default_event_max_fires")]
    pub max_fires: u32,
    /// Interventions injected at activation step `t`.
    #[serde(default)]
    pub actions: Vec<AxSimAction>,
}

const fn default_event_max_fires() -> u32 {
    1
}

/// Recorded event activation emitted during `STEPPED` simulation (`06-STEP28` §28.2.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FiredEventRecord {
    /// Originating `SimEventSpec.id`.
    pub event_id: String,
    /// Originating `SimEventSpec.name`.
    #[serde(default)]
    pub event_name: String,
    /// Trigger category (`AT_STEP` or `METRIC_THRESHOLD`).
    pub trigger_kind: SimEventTriggerKind,
    /// Simulation step `t` at which the event fired.
    pub step: u32,
    /// Observed watched metric value from step `t - 1` that triggered firing (`None` for `AT_STEP`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_value: Option<f64>,
    /// Count of `AxSimAction` perturbations applied when this event fired.
    pub applied_actions: usize,
}

/// Goal redline constraint evaluated across all simulation steps to derive `deadline_step` (`06-STEP28` §28.0 & §28.2.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimGoalConstraint {
    /// Stable constraint identifier within the scenario (e.g., `"goal_order_sla"`).
    pub id: String,
    /// Optional human-readable goal title.
    #[serde(default)]
    pub name: String,
    /// Optional single target node UUID to monitor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_node_id: Option<Uuid>,
    /// Optional node `type_name` selector (monitors all matching in-scope nodes when `target_node_id` is `None`).
    #[serde(default, alias = "type_name", skip_serializing_if = "Option::is_none")]
    pub target_type_name: Option<String>,
    /// Required metric key that must satisfy `value <op> threshold` across `t = 0..=horizon_steps`.
    #[serde(alias = "metric")]
    pub metric_key: String,
    /// Required invariant comparison operator (e.g., `Gte` with `threshold = 0.90` requires `x(t) >= 0.90`).
    #[serde(default = "default_goal_gte_op")]
    pub op: SimThresholdOp,
    /// Redline threshold value `τ`.
    pub threshold: f64,
    /// Optional spatial geofence (`Polygon` or `DWithin` circle) restricting monitored target nodes (`06-STEP28` §28.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spatial_filter: Option<SpatialFilterSpec>,
    /// Optional candidate controllable upstream node UUIDs `U_ctrl`; empty considers all upstream reachable nodes with incoming/controllable channels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controllable_node_ids: Vec<Uuid>,
}

const fn default_goal_gte_op() -> SimThresholdOp {
    SimThresholdOp::Gte
}

/// Per-constraint breach and latest actionable intervention window diagnostic (`06-STEP28` §28.2.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeadlineDiagnostic {
    /// Originating `SimGoalConstraint.id`.
    pub constraint_id: String,
    /// Originating `SimGoalConstraint.name`.
    #[serde(default)]
    pub constraint_name: String,
    /// `true` when at least one monitored node violated the constraint within `0..=horizon_steps`.
    pub breached: bool,
    /// Node UUID that experienced the earliest redline breach, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breach_node_id: Option<Uuid>,
    /// Earliest simulation step `t_breach` where the constraint failed, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breach_step: Option<u32>,
    /// Simulated metric value at `breach_step`, if breached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breach_value: Option<f64>,
    /// Minimum total causal propagation lag `L_min` from controllable upstream nodes to `(breach_node_id, metric_key)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_lag_steps: Option<u32>,
    /// Latest effective intervention step `t_deadline = t_breach - L_min - 1` (`None` when satisfied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_step: Option<i32>,
    /// Actionability status (`SATISFIED`, `ACTIONABLE_WINDOW`, or `IMMEDIATE_BREACH_UNAVOIDABLE_BY_LAG`).
    pub status: DeadlineWindowStatus,
    /// Upstream controllable node UUIDs achieving `min_lag_steps`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recommended_sources: Vec<Uuid>,
}

/// Aggregate goal-constraint and `deadline_step` report persisted on `ax_sim_scenarios.deadline_report` (`06-STEP28` §28.1 & §28.2.2).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeadlineReport {
    /// `true` when every configured `SimGoalConstraint` remained satisfied across the horizon.
    pub all_satisfied: bool,
    /// Minimum `breach_step` across all breached constraints, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_breach_step: Option<u32>,
    /// Minimum `deadline_step` across all breached constraints, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_deadline_step: Option<i32>,
    /// Worst-case status across all evaluated constraints.
    #[serde(default)]
    pub status: DeadlineWindowStatus,
    /// Per-constraint diagnostics in declaration order.
    #[serde(default)]
    pub items: Vec<DeadlineDiagnostic>,
}

/// Full output returned by the pure `AxSim` solver kernel (`steady::solve` / `stepped::solve` / `uncertainty::solve`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimResult {
    /// Impact rows ordered by `|delta|` descending.
    pub impacts: Vec<ImpactRow>,
    /// Total affected `(node, metric)` entries.
    pub affected_count: usize,
    /// Aggregated KPIs grouped by `(type_name, metric)`.
    #[serde(default)]
    pub kpis: Vec<SimKpiRow>,
    /// Diagnostic warnings emitted during propagation (e.g., `METRIC_MISSING`).
    #[serde(default)]
    pub warnings: Vec<SimWarning>,
    /// Whether cyclic SCC iteration converged within `max_iterations`.
    #[serde(default = "default_true")]
    pub converged: bool,
    /// Optional non-convergence reason (`"DIVERGENT"` or `"MAX_ITER"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Maximum Jacobi iteration count executed across SCCs (or step count in `STEPPED` mode).
    #[serde(default)]
    pub iterations: u32,
    /// Incremental replay checkpoints generated during simulation.
    #[serde(default)]
    pub checkpoints: Vec<Checkpoint>,
    /// Scheduled and conditional events activated during `STEPPED` simulation (`06-STEP28` §28.2.1).
    #[serde(default)]
    pub fired_events: Vec<FiredEventRecord>,
    /// Goal redline breach and `deadline_step` diagnostics (`06-STEP28` §28.2.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_report: Option<DeadlineReport>,
}

/// Compact summary persisted on `ax_sim_scenarios.result` (top 200 impacts + KPIs + convergence metadata).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScenarioSummary {
    /// Total affected entries across the full run.
    pub affected_count: usize,
    /// Aggregated KPIs by `(type_name, metric)`.
    #[serde(default)]
    pub kpis: Vec<SimKpiRow>,
    /// Top 200 impact rows sorted by `|delta|` descending.
    #[serde(default)]
    pub top_impacts: Vec<ImpactRow>,
    /// Non-fatal warnings recorded during execution.
    #[serde(default)]
    pub warnings: Vec<SimWarning>,
    /// Whether solver converged.
    #[serde(default = "default_true")]
    pub converged: bool,
    /// Optional non-convergence reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Iteration count executed.
    #[serde(default)]
    pub iterations: u32,
    /// Scheduled and conditional events fired during execution (`06-STEP28` §28.2.1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fired_events: Vec<FiredEventRecord>,
    /// Goal redline breach and `deadline_step` report (`06-STEP28` §28.2.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_report: Option<DeadlineReport>,
}

/// Request payload for `POST /api/axsim/sandboxes/{id}/scenarios` (`§10.7.1` & `06-STEP28` §28.0).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateScenarioRequest {
    /// Scenario name (unique within sandbox).
    pub name: String,
    /// Optional description.
    #[serde(default)]
    pub description: String,
    /// Interventions to apply (`may be empty when scheduled_events or goal_constraints are supplied`).
    #[serde(default)]
    pub actions: Vec<AxSimAction>,
    /// Simulation solver parameters (defaults to steady-state).
    #[serde(default)]
    pub params: SimParams,
    /// Optional scheduled (`AT_STEP`) and conditional (`METRIC_THRESHOLD`) event queue (`06-STEP28` §28.2.1).
    #[serde(default)]
    pub scheduled_events: Vec<SimEventSpec>,
    /// Optional redline goal constraints evaluated for `deadline_step` diagnostics (`06-STEP28` §28.2.2).
    #[serde(default)]
    pub goal_constraints: Vec<SimGoalConstraint>,
}

/// Persisted `ax_sim_scenarios` record (`§10.7.1` & `06-STEP28` §28.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioRecord {
    /// Scenario UUID.
    pub id: Uuid,
    /// Parent sandbox UUID.
    pub sandbox_id: Uuid,
    /// Scenario name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Configured actions.
    pub actions: Vec<AxSimAction>,
    /// Solver parameters.
    pub params: SimParams,
    /// Configured scheduled/conditional events (`06-STEP28` §28.1).
    #[serde(default)]
    pub scheduled_events: Vec<SimEventSpec>,
    /// Configured redline goal constraints (`06-STEP28` §28.1).
    #[serde(default)]
    pub goal_constraints: Vec<SimGoalConstraint>,
    /// Events activated during the latest execution (`06-STEP28` §28.1).
    #[serde(default)]
    pub fired_events: Vec<FiredEventRecord>,
    /// Latest goal constraint and `deadline_step` report (`06-STEP28` §28.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_report: Option<DeadlineReport>,
    /// Overlay hash captured at last execution.
    pub overlay_hash: String,
    /// `true` when the sandbox overlay has mutated since `overlay_hash` was recorded.
    pub is_stale: bool,
    /// Compact execution summary (Top 200 impacts & KPIs).
    pub result: Option<ScenarioSummary>,
    /// Lifecycle status.
    pub status: ScenarioStatus,
    /// Error message when `status == FAILED`.
    pub error_message: Option<String>,
    /// Creator user UUID.
    pub created_by: Option<Uuid>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Completion timestamp.
    pub finished_at: Option<DateTime<Utc>>,
}

/// Query parameters for `GET /api/axsim/scenarios/{id}/impacts` (`§10.9`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactListQuery {
    /// Optional `type_name` filter.
    #[serde(default)]
    pub type_name: Option<String>,
    /// Optional `metric` filter.
    #[serde(default)]
    pub metric: Option<String>,
    /// Page size (`1..=500`, default `50`).
    #[serde(default)]
    pub limit: Option<u32>,
    /// Opaque pagination cursor.
    #[serde(default)]
    pub cursor: Option<String>,
}

/// Response payload for `GET /api/axsim/scenarios/{id}/checkpoints` (`§10.5`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointsResponse {
    /// Ordered checkpoint frames.
    pub items: Vec<Checkpoint>,
}

/// Query parameters for `GET /api/axsim/scenarios/compare` (`§10.7.2`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareScenariosQuery {
    /// Comma-separated 2..=5 scenario UUIDs within the same sandbox.
    pub ids: String,
    /// Optional comma-separated metric whitelist.
    #[serde(default)]
    pub metrics: Option<String>,
    /// Optional `type_name` filter.
    #[serde(default)]
    pub type_name: Option<String>,
    /// When `true`, invokes `SUMMARIZE` LLM to generate grounded comparison briefing.
    #[serde(default)]
    pub briefing: Option<bool>,
}

/// Scenario column header in `CompareScenariosResponse`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareScenarioColumn {
    /// Scenario UUID.
    pub id: Uuid,
    /// Scenario name.
    pub name: String,
    /// Scenario status.
    pub status: ScenarioStatus,
    /// Whether overlay changed since run.
    pub is_stale: bool,
}

/// Aggregated KPI comparison row across scenarios (`§10.7.2`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareKpiRow {
    /// Node type name.
    pub type_name: String,
    /// Metric key.
    pub metric: String,
    /// Baseline sum.
    pub before_sum: f64,
    /// Per-scenario simulated sum & delta keyed by scenario UUID string.
    pub values: BTreeMap<String, CompareKpiCell>,
}

/// Per-scenario KPI cell in `CompareKpiRow`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareKpiCell {
    /// Simulated sum.
    pub after_sum: f64,
    /// Absolute change vs baseline.
    pub delta: f64,
    /// Relative change vs baseline.
    pub delta_ratio: Option<f64>,
    /// Affected node count.
    pub affected_nodes: usize,
}

/// Per-scenario node value in `CompareNodeRow`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareNodeCell {
    /// Simulated value.
    pub after_val: f64,
    /// Relative delta vs baseline.
    pub delta_ratio: Option<f64>,
    /// Absolute delta vs baseline.
    pub delta: Option<f64>,
}

/// Node-level comparison row sorted by maximum cross-scenario spread (`§10.7.2`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareNodeRow {
    /// Node UUID.
    pub node_id: Uuid,
    /// Node type name.
    pub type_name: String,
    /// Node title.
    pub title: String,
    /// Metric key.
    pub metric: String,
    /// Baseline value.
    pub before_val: Option<f64>,
    /// Simulated values keyed by scenario UUID string.
    pub values: BTreeMap<String, CompareNodeCell>,
    /// Maximum `after_val` spread across compared scenarios.
    pub max_spread: f64,
}

/// Grounded AI executive briefing generated when `briefing=true` (`§10.7.2`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareBriefing {
    /// Executive summary grounded in input numbers.
    pub summary: String,
    /// Recommended scenario UUID (must be one of the compared scenarios).
    pub recommended_scenario_id: Option<Uuid>,
    /// Supporting reasons.
    #[serde(default)]
    pub reasons: Vec<String>,
    /// Highlighted risks or trade-offs.
    #[serde(default)]
    pub risks: Vec<String>,
    /// Present when LLM output failed grounding/schema verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Response payload for `GET /api/axsim/scenarios/compare` (`§10.7.2`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareScenariosResponse {
    /// Shared sandbox UUID.
    pub sandbox_id: Uuid,
    /// Compared scenario headers.
    pub scenarios: Vec<CompareScenarioColumn>,
    /// Aggregated KPI comparison table.
    pub kpis: Vec<CompareKpiRow>,
    /// Top 200 node-level comparison rows sorted by divergence across scenarios.
    pub nodes: Vec<CompareNodeRow>,
    /// Optional AI executive briefing (`briefing=true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub briefing: Option<CompareBriefing>,
}

/// Node item returned in `GET /api/axsim/sandboxes/{id}/graph` (`§10.2.2` & `§10.9`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxGraphNode {
    /// Node UUID.
    pub id: Uuid,
    /// Node type name.
    pub type_name: String,
    /// Business node key.
    pub node_key: String,
    /// Display title.
    pub title: String,
    /// Effective merged metrics.
    pub metrics: BTreeMap<String, f64>,
    /// Effective merged properties.
    pub properties: serde_json::Map<String, serde_json::Value>,
    /// Optional WGS-84 coordinate (`06-STEP28` §28.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geo: Option<GeoPoint>,
    /// Optional `GeoJSON` geometry (`06-STEP28` §28.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geo_shape: Option<GeoShapeDto>,
    /// `true` if modified in overlay (excluding newly created nodes).
    pub is_modified: bool,
    /// `true` if created inside the sandbox overlay.
    pub is_new: bool,
}

/// Link item returned in `GET /api/axsim/sandboxes/{id}/graph` (`§10.2.2` & `§10.9`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxGraphLink {
    /// Link UUID.
    pub id: Uuid,
    /// Relationship type name.
    pub link_type: String,
    /// Source node UUID.
    pub src_node_id: Uuid,
    /// Destination node UUID.
    pub dst_node_id: Uuid,
    /// Effective propagation weight.
    pub weight: f64,
    /// `true` if modified in overlay.
    pub is_modified: bool,
    /// `true` if created inside the sandbox overlay.
    pub is_new: bool,
}

/// Merged Copy-on-Write sandbox graph view (`GET /api/axsim/sandboxes/{id}/graph`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxGraphResponse {
    /// Sandbox UUID.
    pub sandbox_id: Uuid,
    /// Effective merged nodes (deleted excluded).
    pub nodes: Vec<SandboxGraphNode>,
    /// Effective merged links (deleted excluded).
    pub links: Vec<SandboxGraphLink>,
    /// Current canonical overlay hash.
    pub overlay_hash: String,
}

/// Request payload for `PATCH /api/axsim/sandboxes/{id}/nodes/{node_id}` (`§10.2.3`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchOverlayNodeRequest {
    /// Optional replacement title.
    #[serde(default)]
    pub title: Option<String>,
    /// Optional key-level metric patch merged onto baseline metrics.
    #[serde(default)]
    pub metrics: Option<BTreeMap<String, f64>>,
    /// Optional key-level property patch merged onto baseline properties.
    #[serde(default)]
    pub properties: Option<serde_json::Map<String, serde_json::Value>>,
    /// Optional WGS-84 coordinate patch (`06-STEP28` §28.3).
    #[serde(default)]
    pub geo: Option<GeoPoint>,
    /// Optional `GeoJSON` geometry patch (`06-STEP28` §28.3).
    #[serde(default)]
    pub geo_shape: Option<GeoShapeDto>,
}

/// Request payload for `POST /api/axsim/sandboxes/{id}/nodes` (`§10.2.3`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateOverlayNodeRequest {
    /// Node type name.
    pub type_name: String,
    /// Business node key.
    pub node_key: String,
    /// Display title.
    pub title: String,
    /// Initial numeric metrics.
    #[serde(default)]
    pub metrics: BTreeMap<String, f64>,
    /// Initial static properties.
    #[serde(default)]
    pub properties: serde_json::Map<String, serde_json::Value>,
    /// Optional WGS-84 coordinate (`06-STEP28` §28.3).
    #[serde(default)]
    pub geo: Option<GeoPoint>,
    /// Optional `GeoJSON` geometry (`06-STEP28` §28.3).
    #[serde(default)]
    pub geo_shape: Option<GeoShapeDto>,
}

/// Request payload for `POST /api/axsim/sandboxes/{id}/links` (`§10.2.3`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateOverlayLinkRequest {
    /// Relationship type name.
    pub link_type: String,
    /// Source node UUID (must exist in effective sandbox graph).
    pub src_node_id: Uuid,
    /// Destination node UUID (must exist in effective sandbox graph).
    pub dst_node_id: Uuid,
    /// Propagation weight.
    #[serde(default = "default_link_weight")]
    pub weight: f64,
}

/// Request payload for `PATCH /api/axsim/sandboxes/{id}/links/{link_id}` (`§10.2.3`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchOverlayLinkRequest {
    /// Optional replacement relationship type name.
    #[serde(default)]
    pub link_type: Option<String>,
    /// Optional replacement propagation weight.
    #[serde(default)]
    pub weight: Option<f64>,
}

/// Response payload for `POST /api/axsim/sandboxes/{id}/refresh-base` (`§10.2.3`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshBaseResponse {
    /// Updated sandbox metadata after re-cloning production baseline.
    pub sandbox: AxSandboxRecord,
    /// Overlay node IDs whose baseline production node no longer exists in scope.
    pub orphaned_node_ids: Vec<Uuid>,
    /// Overlay link IDs whose baseline production link no longer exists in scope.
    pub orphaned_link_ids: Vec<Uuid>,
}

/// Request payload for `POST /api/axsim/ask` (`§10.7.3`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimAskRequest {
    /// Natural-language question or hypothetical what-if prompt.
    pub question: String,
    /// Target sandbox UUID.
    pub sandbox_id: Uuid,
    /// Optional existing scenario UUID (triggers `QUERY_RESULT` when referencing scenario results).
    #[serde(default)]
    pub scenario_id: Option<Uuid>,
}

/// Disambiguation candidate returned when `WHAT_IF` node resolution matches multiple nodes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimAskCandidate {
    /// Candidate node UUID.
    pub node_id: Uuid,
    /// Node type name.
    pub type_name: String,
    /// Node key.
    pub node_key: String,
    /// Node title.
    pub title: String,
}

/// Response payload for `POST /api/axsim/ask` (`§10.7.3`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimAskResponse {
    /// Classified intent (`WHAT_IF` or `QUERY_RESULT`).
    pub intent: SimAskIntent,
    /// Created or queried scenario UUID, if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario_id: Option<Uuid>,
    /// Grounded natural-language answer.
    pub answer: String,
    /// Executed `DuckDB` SQL when `intent == QUERY_RESULT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
    /// Query result columns when `intent == QUERY_RESULT`.
    #[serde(default)]
    pub columns: Vec<crate::analytics::QueryColumn>,
    /// Query result rows when `intent == QUERY_RESULT`.
    #[serde(default)]
    pub rows: Vec<serde_json::Map<String, serde_json::Value>>,
    /// `true` when multiple sandbox nodes matched and user clarification is required.
    #[serde(default)]
    pub need_clarification: bool,
    /// Candidate nodes when `need_clarification == true`.
    #[serde(default)]
    pub candidates: Vec<SimAskCandidate>,
    /// Top impact rows when `intent == WHAT_IF`.
    #[serde(default)]
    pub impacts: Vec<ImpactRow>,
    /// Summary KPIs when `intent == WHAT_IF`.
    #[serde(default)]
    pub kpis: Vec<SimKpiRow>,
}

/// Single proposed metric writeback item in `ax_sim_decisions.changes` (`§10.8`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionChangeItem {
    /// Target production `xb_nodes.id`.
    pub node_id: Uuid,
    /// Target metric key.
    pub metric: String,
    /// Baseline value captured in the sandbox at proposal time (`None` if metric was absent).
    #[serde(default)]
    pub base_value: Option<f64>,
    /// Target value to write to production upon approval.
    pub target_value: f64,
}

/// Input change item accepted by `POST /api/axsim/scenarios/{id}/decisions`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionChangeInput {
    /// Target `xb_nodes.id`.
    pub node_id: Uuid,
    /// Target metric key.
    pub metric: String,
    /// Target value to apply.
    pub target_value: f64,
}

/// Request payload for `POST /api/axsim/scenarios/{id}/decisions` (`§10.8`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDecisionRequest {
    /// Human-readable decision proposal title.
    pub title: String,
    /// Optional explicit changes; defaults to converting the scenario's interventions to target values.
    #[serde(default)]
    pub changes: Option<Vec<DecisionChangeInput>>,
    /// Relative drift tolerance before triggering `CONFLICT` (`0.0` = exact match).
    #[serde(default)]
    pub tolerance_ratio: f64,
    /// Optional `ax_flows.id` (`PROD` deployment) launched once changes are applied.
    #[serde(default)]
    pub trigger_flow_id: Option<Uuid>,
    /// Optional node UUID subset for partial merge (`03-STEP43` §43.0).
    #[serde(default)]
    pub selected_node_ids: Option<Vec<Uuid>>,
    /// Optional metric key subset for partial merge (`03-STEP43` §43.0).
    #[serde(default)]
    pub selected_metrics: Option<Vec<String>>,
    /// Explicit acknowledgement permitting merge despite `schema_drifted == true` (`03-STEP43` §43.1).
    #[serde(default)]
    pub allow_schema_drift: bool,
}

/// Conflict entry recorded in `ax_sim_decisions.conflict_report` when production drifted (`§10.8`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionConflictItem {
    /// Conflicting node UUID.
    pub node_id: Uuid,
    /// Conflicting metric key.
    pub metric: String,
    /// Sandbox baseline value recorded in proposal.
    pub base_value: Option<f64>,
    /// Current production value locked by `SELECT ... FOR UPDATE`.
    pub current_value: Option<f64>,
    /// Requested target value.
    pub target_value: f64,
    /// Observed relative drift ratio.
    pub drift_ratio: f64,
    /// Conflict diagnostic reason.
    pub reason: String,
}

/// Persisted `ax_sim_decisions` record (`§10.8`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionRecord {
    /// Decision UUID.
    pub id: Uuid,
    /// Source scenario UUID.
    pub scenario_id: Uuid,
    /// Proposal title.
    pub title: String,
    /// Proposed changes with captured `base_value`.
    pub changes: Vec<DecisionChangeItem>,
    /// Optional downstream `AxFlow` UUID triggered after apply.
    pub trigger_flow_id: Option<Uuid>,
    /// Current lifecycle status.
    pub status: DecisionStatus,
    /// Linked `ax_approvals.id` (`source_kind = SIM_APPLY`).
    pub approval_id: Option<Uuid>,
    /// Conflict details when `status == CONFLICT`.
    pub conflict_report: Vec<DecisionConflictItem>,
    /// Drift tolerance ratio.
    pub tolerance_ratio: f64,
    /// Creator user UUID.
    pub created_by: Option<Uuid>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Production application timestamp.
    pub applied_at: Option<DateTime<Utc>>,
    /// Approving/applying user UUID.
    pub applied_by: Option<Uuid>,
}

const fn default_scope_depth() -> u32 {
    3
}

const fn default_scope_direction() -> TraversalDirection {
    TraversalDirection::Both
}

const fn default_max_nodes() -> usize {
    DEFAULT_SANDBOX_MAX_NODES
}

const fn default_uncertainty_samples() -> u32 {
    100
}

const fn default_uncertainty_cv() -> f64 {
    0.2
}

const fn default_uncertainty_seed() -> u64 {
    42
}

const fn default_damping() -> f64 {
    DEFAULT_SIM_DAMPING
}

const fn default_tolerance() -> f64 {
    DEFAULT_SIM_TOLERANCE
}

const fn default_max_iterations() -> u32 {
    DEFAULT_SIM_MAX_ITERATIONS
}

const fn default_min_effect() -> f64 {
    DEFAULT_SIM_MIN_EFFECT
}

const fn default_horizon_steps() -> u32 {
    DEFAULT_SIM_HORIZON_STEPS
}

const fn default_checkpoint_every() -> u32 {
    DEFAULT_SIM_CHECKPOINT_EVERY
}

const fn default_link_weight() -> f64 {
    1.0
}

const fn default_true() -> bool {
    true
}

const fn default_optimize_time_limit_sec() -> u32 {
    30
}

const fn default_optimize_workers() -> u32 {
    2
}

const fn default_science_seed() -> u64 {
    42
}

const fn default_sensitivity_top_k() -> usize {
    10
}

/// Global Morris / Saltelli-Sobol variance sensitivity ranking for a single causal edge (`04-STEP50` §50.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeSensitivityRank {
    /// Relationship type name.
    pub link_type: String,
    /// Source node UUID.
    pub src_node_id: Uuid,
    /// Destination node UUID.
    pub dst_node_id: Uuid,
    /// Source metric key on the propagation rule.
    pub src_metric: String,
    /// Destination metric key on the propagation rule.
    pub dst_metric: String,
    /// Morris elementary effect mean absolute magnitude (`mu*`).
    pub morris_mu_star: f64,
    /// Morris elementary effect standard deviation (`sigma`).
    pub morris_sigma: f64,
    /// First-order Saltelli-Sobol sensitivity index (`S1`).
    pub sobol_s1: f64,
    /// Total-effect Saltelli-Sobol sensitivity index (`ST`).
    pub sobol_st: f64,
}

/// Request payload for Sobol/Morris global sensitivity analysis on an `AxSim` sandbox (`04-STEP50` §50.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SensitivityAnalysisRequest {
    /// Target node UUID whose output variance is decomposed.
    pub target_node_id: Uuid,
    /// Target metric key monitored on `target_node_id`.
    pub target_metric: String,
    /// Interventions evaluated during sensitivity screening.
    #[serde(default)]
    pub actions: Vec<AxSimAction>,
    /// Solver parameters (including uncertainty sample budget and `sampler_kind`).
    #[serde(default)]
    pub params: SimParams,
    /// Maximum number of top sensitive causal edges to return (`1..=50`, default `10`).
    #[serde(default = "default_sensitivity_top_k")]
    pub top_k: usize,
}

/// Response payload for Sobol/Morris global sensitivity analysis (`04-STEP50` §50.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensitivityAnalysisResponse {
    /// Target node UUID.
    pub target_node_id: Uuid,
    /// Target metric key.
    pub target_metric: String,
    /// Sampling strategy used (`SOBOL_QMC` or `PSEUDO_RANDOM`).
    pub sampler_kind: MonteCarloSamplerKind,
    /// Baseline mean simulated value across draws.
    pub mean_value: f64,
    /// Simulated 10th percentile.
    pub p10: f64,
    /// Simulated 50th percentile (median).
    pub p50: f64,
    /// Simulated 90th percentile.
    pub p90: f64,
    /// Top-K dominant causal edges ranked by `sobol_st` descending.
    pub rankings: Vec<EdgeSensitivityRank>,
}

/// Objective optimization sense (`MINIMIZE` vs `MAXIMIZE`, `02-STEP48` §48.0).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum OptimizeDirection {
    /// Minimize the objective expression.
    #[default]
    #[serde(rename = "MINIMIZE")]
    Minimize,
    /// Maximize the objective expression.
    #[serde(rename = "MAXIMIZE")]
    Maximize,
}

/// Tunable decision variable domain for prescriptive `AxSim` optimization (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptimizeVariableDomain {
    /// Target controllable node UUID.
    pub target_node_id: Uuid,
    /// Target controllable metric key.
    pub metric_key: String,
    /// Intervention perturbation mode (`RATIO`, `ADD`, or `ABSOLUTE`).
    #[serde(default = "default_ratio_mode")]
    pub mode: InterventionMode,
    /// Lower bound of the tunable variable.
    pub min_value: f64,
    /// Upper bound of the tunable variable.
    pub max_value: f64,
    /// Optional discrete step increment (enforces integer grid when set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_size: Option<f64>,
    /// Optional explicit discrete choice set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discrete_values: Vec<f64>,
    /// Optional discrete application step (`0` default).
    #[serde(default)]
    pub at_step: u32,
}

const fn default_ratio_mode() -> InterventionMode {
    InterventionMode::Ratio
}

/// Objective function target for prescriptive `AxSim` optimization (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptimizeObjectiveSpec {
    /// Optional single target node UUID (aggregates across `target_type_name` when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_node_id: Option<Uuid>,
    /// Optional target node type name selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_type_name: Option<String>,
    /// Metric key optimized by the solver.
    pub metric_key: String,
    /// Optimization direction (`MINIMIZE` or `MAXIMIZE`).
    #[serde(default)]
    pub direction: OptimizeDirection,
}

/// Request payload for `POST /api/axsim/sandboxes/{id}/optimize` and Sidecar `POST /optimize/solve` (`02-STEP48` & `04-STEP50`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptimizeSolveRequest {
    /// Human-readable optimization task name.
    pub name: String,
    /// Optimization solver backend (`ORTOOLS_CPSAT`, `ORTOOLS_VRP`, `HIGHS_MIP`, `SCIP_MINLP`, `CASADI_NMPC`).
    #[serde(default)]
    pub solver_kind: OptimizeSolverKind,
    /// Objective function specification.
    pub objective: OptimizeObjectiveSpec,
    /// Controllable action variable domains.
    #[serde(default)]
    pub variables: Vec<OptimizeVariableDomain>,
    /// Hard/soft redline goal constraints enforced during solving.
    #[serde(default)]
    pub constraints: Vec<SimGoalConstraint>,
    /// Optional solver-specific structured payload (e.g. VRP distance matrix, NMPC horizon dynamics).
    #[serde(default = "default_empty_json_object")]
    pub solver_payload: serde_json::Value,
    /// Solver time limit in seconds (`1..=60`, default `30`).
    #[serde(default = "default_optimize_time_limit_sec")]
    pub time_limit_sec: u32,
    /// Maximum solver worker threads (`1..=4`, default `2`).
    #[serde(default = "default_optimize_workers")]
    pub num_workers: u32,
    /// Deterministic solver seed (default `42`).
    #[serde(default = "default_science_seed")]
    pub random_seed: u64,
}

/// Response payload from prescriptive optimization with mandatory Rust forward-kernel verification (`04-STEP50` §50.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OptimizeSolveResponse {
    /// Persisted `ax_sim_optimizations.id`, when stored by Core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimization_id: Option<Uuid>,
    /// Linked `PROPOSED` scenario UUID instantiated from `proposed_actions`, if feasible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_scenario_id: Option<Uuid>,
    /// Solver termination status (`OPTIMAL`, `FEASIBLE`, `INFEASIBLE`, `TIMEOUT`, `FAILED`).
    pub status: OptimizeStatus,
    /// Achieved objective value when feasible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective_value: Option<f64>,
    /// Relative MIP/optimality gap when reported by the solver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimality_gap: Option<f64>,
    /// Proposed optimal `AxSimAction` interventions (always empty when `INFEASIBLE`).
    #[serde(default)]
    pub proposed_actions: Vec<AxSimAction>,
    /// Active constraints binding at the optimum (or minimal infeasible subset on `INFEASIBLE`).
    #[serde(default)]
    pub binding_constraints: Vec<String>,
    /// Dual shadow prices keyed by constraint ID when applicable (LP/MIP/NLP).
    #[serde(default)]
    pub shadow_prices: BTreeMap<String, f64>,
    /// `true` only after pure Rust `axpoint-domain::sim` independently verified zero residual redline breaches (`04-STEP50` §50.1).
    #[serde(default)]
    pub verified_by_forward_kernel: bool,
    /// Any residual redline breaches detected by the independent forward-kernel re-check.
    #[serde(default)]
    pub residual_breaches: Vec<DeadlineDiagnostic>,
    /// Additional solver diagnostics JSON.
    #[serde(default)]
    pub diagnostics_json: serde_json::Value,
    /// Wall-clock solver duration in milliseconds.
    pub duration_ms: i32,
}

/// Persisted `ax_sim_optimizations` row (`01-STEP47` §47.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimOptimizationRecord {
    /// Optimization task UUID.
    pub id: Uuid,
    /// Parent sandbox UUID.
    pub sandbox_id: Uuid,
    /// Human-readable task name.
    pub name: String,
    /// Solver backend used.
    pub solver_kind: OptimizeSolverKind,
    /// Execution status.
    pub status: OptimizeStatus,
    /// Serialized optimization specification JSON.
    pub spec_json: serde_json::Value,
    /// Proposed actions JSON array.
    pub proposed_actions: Vec<AxSimAction>,
    /// Objective value, if feasible.
    pub objective_value: Option<f64>,
    /// Optimality gap, if applicable.
    pub optimality_gap: Option<f64>,
    /// Diagnostics and forward-verification metadata JSON.
    pub diagnostics_json: serde_json::Value,
    /// Linked `ax_sim_scenarios.id`, if created.
    pub linked_scenario_id: Option<Uuid>,
    /// Duration in milliseconds.
    pub duration_ms: i32,
    /// Creator user UUID.
    pub created_by: Option<Uuid>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Completion timestamp.
    pub completed_at: Option<DateTime<Utc>>,
}

/// Request payload for `POST /api/axsim/causal/discover` and Sidecar `POST /causal/discover` (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CausalDiscoverRequest {
    /// Target subgraph slug (`"main"` default).
    #[serde(default = "default_main_subgraph")]
    pub subgraph_slug: String,
    /// Source `DuckLake` panel dataset name.
    pub lake_table: String,
    /// Monotonically increasing time step column name.
    pub time_col: String,
    /// Ordered numeric metric columns analyzed for lagged causal links.
    pub variable_cols: Vec<String>,
    /// Discovery method (`DISCOVERY_PCMCI` or `DISCOVERY_LPCMCI`).
    #[serde(default)]
    pub run_kind: CausalRunKind,
    /// Conditional independence test (`PARCORR` or `GPDC`, default `"PARCORR"`).
    #[serde(default = "default_ci_test")]
    pub ci_test: String,
    /// Minimum lag steps (`>= 0`, default `1`).
    #[serde(default = "default_tau_min")]
    pub tau_min: u32,
    /// Maximum lag steps (`1..=24`, default `4`).
    #[serde(default = "default_tau_max")]
    pub tau_max: u32,
    /// Benjamini-Hochberg FDR significance threshold (default `0.05`).
    #[serde(default = "default_fdr_alpha")]
    pub fdr_alpha: f64,
    /// Deterministic seed (default `42`).
    #[serde(default = "default_science_seed")]
    pub random_seed: u64,
}

fn default_main_subgraph() -> String {
    String::from("main")
}

fn default_empty_json_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

fn default_empty_json_array() -> serde_json::Value {
    serde_json::Value::Array(Vec::new())
}

fn default_ci_test() -> String {
    String::from("PARCORR")
}

const fn default_tau_min() -> u32 {
    1
}

const fn default_tau_max() -> u32 {
    4
}

const fn default_fdr_alpha() -> f64 {
    0.05
}

/// Discovered lagged causal edge mapped 1:1 to a `PROPOSED` `PropagationRule` draft (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CausalDiscoveredEdge {
    /// Source variable / metric key.
    pub src_metric: String,
    /// Destination variable / metric key.
    pub dst_metric: String,
    /// Estimated causal lag in discrete steps.
    pub lag_steps: u32,
    /// Estimated partial correlation / linear propagation coefficient.
    pub coefficient: f64,
    /// FDR-adjusted p-value.
    pub p_value: f64,
    /// Always `"PROPOSED"` to enforce draft isolation.
    pub maturity: String,
}

/// Response payload from lagged temporal causal discovery (`02-STEP48` & `04-STEP50`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CausalDiscoverResponse {
    /// Persisted `ax_causal_runs.id`, when saved by Core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<Uuid>,
    /// Created `PROPOSED` `xBlueStudio` schema draft UUID, when drafted by Core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_draft_id: Option<Uuid>,
    /// Number of valid observations analyzed.
    pub sample_count: usize,
    /// Discovered statistically significant lagged causal edges.
    pub edges: Vec<CausalDiscoveredEdge>,
    /// Execution duration in milliseconds.
    pub duration_ms: i32,
}

/// Directed causal DAG edge supplied to `DoWhy-GCM` root-cause attribution (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalDagEdge {
    /// Source node/variable key.
    pub src: String,
    /// Destination node/variable key.
    pub dst: String,
}

/// Request payload for `POST /api/axsim/causal/rca` and Sidecar `POST /causal/rca` (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CausalRcaRequest {
    /// Subgraph slug (`"main"` default).
    #[serde(default = "default_main_subgraph")]
    pub subgraph_slug: String,
    /// Attribution kind (`RCA_ANOMALY` or `RCA_DISTRIBUTION_SHIFT`).
    #[serde(default = "default_rca_kind")]
    pub run_kind: CausalRunKind,
    /// Directed causal graph edges from `xBlueStudio`.
    pub dag_edges: Vec<CausalDagEdge>,
    /// Target anomalous metric/node key.
    pub target_node: String,
    /// Baseline observations (array of variable maps) or `DuckLake` table reference.
    #[serde(default)]
    pub baseline_rows: Vec<BTreeMap<String, f64>>,
    /// Anomaly observation(s) or shifted comparison window rows.
    #[serde(default)]
    pub anomaly_rows: Vec<BTreeMap<String, f64>>,
    /// Optional `DuckLake` table name when reading baseline/anomaly windows directly from lake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lake_table: Option<String>,
    /// Deterministic bootstrap seed (default `42`).
    #[serde(default = "default_science_seed")]
    pub random_seed: u64,
}

const fn default_rca_kind() -> CausalRunKind {
    CausalRunKind::RcaAnomaly
}

/// Single upstream node attribution score returned by counterfactual `DoWhy-GCM` RCA (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CausalRcaNodeAttribution {
    /// Upstream causal node/variable key.
    pub node: String,
    /// Attribution contribution score (higher magnitude = stronger root cause).
    pub contribution: f64,
    /// Optional lower confidence bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_low: Option<f64>,
    /// Optional upper confidence bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_high: Option<f64>,
    /// Normalized share of total absolute attribution (`[0.0, 1.0]`).
    pub share: f64,
}

/// Response payload from counterfactual root-cause attribution (`02-STEP48` & `04-STEP50`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CausalRcaResponse {
    /// Persisted `ax_causal_runs.id`, when saved by Core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<Uuid>,
    /// Target anomalous node key.
    pub target_node: String,
    /// Ranked node attributions sorted by `|contribution|` descending.
    pub attributions: Vec<CausalRcaNodeAttribution>,
    /// Execution duration in milliseconds.
    pub duration_ms: i32,
}

/// Request payload for `POST /api/axsim/causal/influence` and Sidecar `POST /causal/influence-diagram` (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InfluenceDiagramRequest {
    /// Subgraph slug (`"main"` default).
    #[serde(default = "default_main_subgraph")]
    pub subgraph_slug: String,
    /// Declarative `pyAgrum` chance nodes (with CPTs), decision nodes, utility tables, and arcs.
    pub diagram_spec: serde_json::Value,
    /// Optional observed evidence map (`{ variable: state }`).
    #[serde(default)]
    pub evidence: BTreeMap<String, String>,
}

/// Optimal decision rule entry derived from a Bayesian influence diagram (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InfluenceDecisionPolicy {
    /// Decision node identifier.
    pub decision_node: String,
    /// Recommended optimal action state.
    pub recommended_state: String,
    /// Expected utility achieved by selecting `recommended_state`.
    pub expected_utility: f64,
    /// Expected utilities across all candidate states.
    #[serde(default)]
    pub state_utilities: BTreeMap<String, f64>,
}

/// Response payload from `pyAgrum` influence diagram MEU inference (`02-STEP48` & `04-STEP50`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InfluenceDiagramResponse {
    /// Persisted `ax_causal_runs.id`, when saved by Core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<Uuid>,
    /// Maximum expected utility (MEU) scalar.
    pub max_expected_utility: f64,
    /// Optimal decision policies per decision node.
    pub policies: Vec<InfluenceDecisionPolicy>,
    /// Execution duration in milliseconds.
    pub duration_ms: i32,
}

/// Persisted `ax_causal_runs` record (`01-STEP47` §47.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CausalRunRecord {
    /// Run UUID.
    pub id: Uuid,
    /// Subgraph slug.
    pub subgraph_slug: String,
    /// Causal task kind.
    pub run_kind: CausalRunKind,
    /// Execution status (`PENDING`, `RUNNING`, `SUCCEEDED`, `FAILED`).
    pub status: String,
    /// Input specification JSON.
    pub spec_json: serde_json::Value,
    /// Result payload JSON.
    pub result_json: serde_json::Value,
    /// Optional created `PROPOSED` schema draft UUID.
    pub proposed_draft_id: Option<Uuid>,
    /// Duration in milliseconds.
    pub duration_ms: i32,
    /// Creator user UUID.
    pub created_by: Option<Uuid>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// Persisted `ax_sim_fmu_models` FMI 2.0/3.0 physical model asset (`02-STEP48` §48.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FmuModelRecord {
    /// Model asset UUID.
    pub id: Uuid,
    /// Owning subgraph slug.
    pub subgraph_slug: String,
    /// Unique model slug within `(tenant_id, subgraph_slug)`.
    pub slug: String,
    /// Human-readable display title.
    pub display_name: String,
    /// FMI specification version (`2.0` or `3.0`).
    pub fmi_version: FmiVersion,
    /// Controlled tenant-relative `.fmu` archive path under `AXPOINT_DATA_ROOT`.
    pub storage_rel_path: String,
    /// Expected SHA-256 hex digest verified before extraction.
    pub sha256_hex: String,
    /// Declared FMI input variable descriptors JSON array.
    pub input_vars_json: serde_json::Value,
    /// Declared FMI output variable descriptors JSON array.
    pub output_vars_json: serde_json::Value,
    /// Creator user UUID.
    pub created_by: Option<Uuid>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// Request payload to register an FMI `.fmu` physical model asset (`04-STEP50` §50.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterFmuModelRequest {
    /// Subgraph slug (`"main"` default).
    #[serde(default = "default_main_subgraph")]
    pub subgraph_slug: String,
    /// Unique model slug.
    pub slug: String,
    /// Human-readable display title.
    pub display_name: String,
    /// FMI specification version (`2.0` or `3.0`).
    #[serde(default)]
    pub fmi_version: FmiVersion,
    /// Controlled tenant-relative path to uploaded `.fmu` file.
    pub storage_rel_path: String,
    /// SHA-256 hex digest of the `.fmu` file.
    pub sha256_hex: String,
    /// Input variable descriptors JSON array.
    #[serde(default = "default_empty_json_array")]
    pub input_vars_json: serde_json::Value,
    /// Output variable descriptors JSON array.
    #[serde(default = "default_empty_json_array")]
    pub output_vars_json: serde_json::Value,
}

/// Request payload for `POST /api/axsim/sandboxes/{id}/fmu-run` and Sidecar `POST /twin/fmu/simulate` (`02-STEP48` & `04-STEP50`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FmuSimulateRequest {
    /// Registered `.fmu` model slug or relative storage path.
    pub model_slug: String,
    /// Controlled tenant-relative `.fmu` storage path (populated by Core for Sidecar calls).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_rel_path: Option<String>,
    /// Expected SHA-256 hex digest verified before extraction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256_hex: Option<String>,
    /// Simulation start time (seconds).
    #[serde(default)]
    pub start_time: f64,
    /// Simulation stop time (seconds, `> start_time`).
    pub stop_time: f64,
    /// Fixed communication step size (seconds; total steps capped at `<= 10_000`).
    pub step_size: f64,
    /// Initial parameter overrides (`{ var_name: value }`).
    #[serde(default)]
    pub start_values: BTreeMap<String, f64>,
    /// Time-indexed input trajectories (`{ var_name: [v0, v1, ...] }`).
    #[serde(default)]
    pub input_series: BTreeMap<String, Vec<f64>>,
    /// Requested output variable names.
    #[serde(default)]
    pub output_vars: Vec<String>,
}

/// Response payload from FMI 2.0/3.0 co-simulation (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FmuSimulateResponse {
    /// FMI version detected in modelDescription.xml.
    pub fmi_version: FmiVersion,
    /// Simulation timestamps.
    pub timestamps: Vec<f64>,
    /// Output trajectories keyed by variable name.
    pub outputs: BTreeMap<String, Vec<f64>>,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: i32,
}

/// Request payload for tenant-gated industry physics simulation (`POST /twin/industry/run`, `02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndustryPhysicsRequest {
    /// Extension pack identifier required to authorize this engine (e.g. `"power_grid"`, `"semi_supply"`).
    pub pack_id: String,
    /// Industry physics engine kind (`PANDAPOWER_AC_PF`, `PANDAPOWER_DC_OPF`, `PYSD_ODE`, `SIMPY_DES`).
    pub engine_kind: PhysicsEngineKind,
    /// Engine-specific structured model payload.
    pub spec_json: serde_json::Value,
    /// Deterministic seed (default `42`).
    #[serde(default = "default_science_seed")]
    pub random_seed: u64,
}

/// Response payload from tenant-gated industry physics simulation (`02-STEP48` §48.0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndustryPhysicsResponse {
    /// Engine executed.
    pub engine_kind: PhysicsEngineKind,
    /// Whether the physical solver converged cleanly.
    pub converged: bool,
    /// Structured simulation output metrics/trajectories/violations JSON.
    pub result_json: serde_json::Value,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: i32,
}

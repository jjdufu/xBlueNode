//! Domain-neutral constrained panel-slot trajectory replay kernel (`01-STEP36` §36.2).
//!
//! Models multi-slot resource allocation across discrete temporal panels with staggered
//! ramp-up, discrete `unit_quantum` sizing, per-group capacity caps, bidirectional
//! entry/exit block masks, friction & slippage costs, in-band zero-friction retention,
//! regime-driven allocation halts, and short-horizon backfill anti-churn guards.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppError;
use crate::enums::ReplayOriginMode;
use crate::sim::ScenarioStatus;

const fn default_slot_count() -> u32 {
    12
}

const fn default_rebalance_interval() -> u32 {
    5
}

const fn default_initial_budget() -> f64 {
    300_000.0
}

const fn default_unit_quantum() -> f64 {
    100.0
}

const fn default_steps_per_year() -> u32 {
    242
}

fn default_time_col() -> String {
    String::from("step_key")
}

fn default_entity_col() -> String {
    String::from("entity_key")
}

fn default_rank_score_col() -> String {
    String::from("rank_score")
}

fn default_entry_price_col() -> String {
    String::from("entry_price")
}

fn default_mark_price_col() -> String {
    String::from("mark_price")
}

/// Column binding overrides mapping a `DuckLake` panel dataset into [`PanelStepSlice`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelColumnMapping {
    /// Discrete step timestamp or date column (ordered ascending).
    #[serde(default = "default_time_col")]
    pub time_col: String,
    /// Unique entity identifier column within each step.
    #[serde(default = "default_entity_col")]
    pub entity_col: String,
    /// Optional grouping/category column enforced against `group_capacity_limit`.
    #[serde(default)]
    pub group_col: Option<String>,
    /// Candidate score column (`NULL` indicates non-eligible for new entry on that step).
    #[serde(default = "default_rank_score_col")]
    pub rank_score_col: String,
    /// Execution price column at step open/entry.
    #[serde(default = "default_entry_price_col")]
    pub entry_price_col: String,
    /// Valuation mark-to-market price column at step close.
    #[serde(default = "default_mark_price_col")]
    pub mark_price_col: String,
    /// Optional discrete system regime column evaluated against `halt_regimes`.
    #[serde(default)]
    pub regime_col: Option<String>,
    /// Optional boolean column blocking new entries on the current step.
    #[serde(default)]
    pub entry_blocked_col: Option<String>,
    /// Optional boolean column deferring exits on the current step.
    #[serde(default)]
    pub exit_blocked_col: Option<String>,
}

impl Default for PanelColumnMapping {
    fn default() -> Self {
        Self {
            time_col: default_time_col(),
            entity_col: default_entity_col(),
            group_col: Some(String::from("group_key")),
            rank_score_col: default_rank_score_col(),
            entry_price_col: default_entry_price_col(),
            mark_price_col: default_mark_price_col(),
            regime_col: Some(String::from("regime_code")),
            entry_blocked_col: Some(String::from("entry_blocked")),
            exit_blocked_col: Some(String::from("exit_blocked")),
        }
    }
}

/// Declarative specification for constrained panel-slot trajectory replay (`01-STEP36` §36.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelReplaySpec {
    /// Backing `DuckLake` panel dataset machine name (may be empty for pure in-memory runs).
    #[serde(default)]
    pub panel_dataset: String,
    /// Optional `DuckLake` benchmark series dataset machine name.
    #[serde(default)]
    pub benchmark_dataset: Option<String>,
    /// Optional benchmark series identifiers to align and compute excess curves against.
    #[serde(default)]
    pub benchmark_keys: Vec<String>,
    /// Column name bindings for `panel_dataset`.
    #[serde(default)]
    pub columns: PanelColumnMapping,
    /// Origin sweep mode (`SINGLE_ORIGIN` or `ALL_ORIGINS`).
    #[serde(default)]
    pub origin_mode: ReplayOriginMode,
    /// Optional starting step key when `origin_mode == SINGLE_ORIGIN` (`None` starts at index `0`).
    #[serde(default)]
    pub origin_step: Option<String>,
    /// Optional fixed evaluation window length per origin (`None` runs to the end of the panel).
    #[serde(default)]
    pub eval_window_steps: Option<u32>,
    /// Total numbered allocation slots `K` (`>= 1`).
    #[serde(default = "default_slot_count")]
    pub slot_count: u32,
    /// Steps between consecutive slot rotations `Δ` (`>= 1`).
    #[serde(default = "default_rebalance_interval")]
    pub rebalance_interval_steps: u32,
    /// Target holding period `H` (`0` defaults to `slot_count * rebalance_interval_steps`).
    #[serde(default)]
    pub tenure_steps: u32,
    /// Initial unallocated pool budget (`> 0.0`).
    #[serde(default = "default_initial_budget")]
    pub initial_budget: f64,
    /// Discrete minimum allocation quantum (`> 0.0`, e.g., `1.0` or `100.0`).
    #[serde(default = "default_unit_quantum")]
    pub unit_quantum: f64,
    /// Maximum concurrent slots sharing the same non-empty `group_key` (`0` = unlimited).
    #[serde(default)]
    pub group_capacity_limit: u32,
    /// Top-K rank threshold allowing zero-friction in-band slot retention (`0` = disabled).
    #[serde(default)]
    pub retain_top_k: u32,
    /// System regime codes on step `t - 1` that suspend new slot allocations at step `t`.
    #[serde(default)]
    pub halt_regimes: Vec<String>,
    /// Minimum steps remaining until an empty slot's own fixed turn required to allow backfill.
    #[serde(default)]
    pub min_backfill_remaining_steps: u32,
    /// Entry proportional friction fee in basis points (`1 bps = 0.0001`).
    #[serde(default)]
    pub entry_fee_bps: f64,
    /// Exit proportional friction fee in basis points (`1 bps = 0.0001`).
    #[serde(default)]
    pub exit_fee_bps: f64,
    /// Bidirectional impact slippage in basis points (`1 bps = 0.0001`).
    #[serde(default)]
    pub slippage_bps: f64,
    /// Minimum fixed friction cost per entry or exit transaction (`>= 0.0`).
    #[serde(default)]
    pub min_fixed_cost: f64,
    /// Steps per calendar year used for annualized growth and turnover metrics (`>= 1`).
    #[serde(default = "default_steps_per_year")]
    pub steps_per_year: u32,
}

impl Default for PanelReplaySpec {
    fn default() -> Self {
        Self {
            panel_dataset: String::new(),
            benchmark_dataset: None,
            benchmark_keys: Vec::new(),
            columns: PanelColumnMapping::default(),
            origin_mode: ReplayOriginMode::SingleOrigin,
            origin_step: None,
            eval_window_steps: None,
            slot_count: default_slot_count(),
            rebalance_interval_steps: default_rebalance_interval(),
            tenure_steps: 60,
            initial_budget: default_initial_budget(),
            unit_quantum: default_unit_quantum(),
            group_capacity_limit: 2,
            retain_top_k: 12,
            halt_regimes: Vec::new(),
            min_backfill_remaining_steps: 10,
            entry_fee_bps: 0.0,
            exit_fee_bps: 0.0,
            slippage_bps: 0.0,
            min_fixed_cost: 0.0,
            steps_per_year: default_steps_per_year(),
        }
    }
}

impl PanelReplaySpec {
    /// Returns the effective holding tenure `max(tenure_steps, slot_count * rebalance_interval_steps)`.
    #[must_use]
    pub fn effective_tenure_steps(&self) -> u32 {
        let cycle_product = self
            .slot_count
            .saturating_mul(self.rebalance_interval_steps);
        self.tenure_steps.max(cycle_product).max(1)
    }

    /// Validates all numeric invariants before running a replay.
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] (`INVALID_ARGUMENT`) when counts, budgets, quanta, or fees are invalid.
    pub fn validate(&self) -> Result<(), AppError> {
        if self.slot_count == 0 || self.slot_count > 1_024 {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "slot_count must be in 1..=1024",
            ));
        }
        if self.rebalance_interval_steps == 0 || self.rebalance_interval_steps > 1_000 {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "rebalance_interval_steps must be in 1..=1000",
            ));
        }
        if !self.initial_budget.is_finite() || self.initial_budget <= 0.0 {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "initial_budget must be finite and > 0",
            ));
        }
        if !self.unit_quantum.is_finite() || self.unit_quantum <= 0.0 {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "unit_quantum must be finite and > 0",
            ));
        }
        for (name, val) in [
            ("entry_fee_bps", self.entry_fee_bps),
            ("exit_fee_bps", self.exit_fee_bps),
            ("slippage_bps", self.slippage_bps),
            ("min_fixed_cost", self.min_fixed_cost),
        ] {
            if !val.is_finite() || val < 0.0 {
                return Err(AppError::bad(
                    "INVALID_ARGUMENT",
                    format!("{name} must be finite and >= 0"),
                ));
            }
        }
        if self.steps_per_year == 0 {
            return Err(AppError::bad("INVALID_ARGUMENT", "steps_per_year >= 1"));
        }
        Ok(())
    }
}

/// Single entity observation bar on a discrete time step (`01-STEP36` §36.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelEntityBar {
    /// Entity business identifier.
    pub entity_key: String,
    /// Optional group/category identifier enforced against `group_capacity_limit`.
    #[serde(default)]
    pub group_key: String,
    /// Cross-sectional candidate score observed at step end (`None` = ineligible for new entry).
    #[serde(default)]
    pub rank_score: Option<f64>,
    /// Execution price at the start of this step.
    pub entry_price: f64,
    /// Valuation price at the close of this step.
    pub mark_price: f64,
    /// When `true`, new entries into this entity on this step are skipped.
    #[serde(default)]
    pub entry_blocked: bool,
    /// When `true`, scheduled exits from this entity on this step are deferred.
    #[serde(default)]
    pub exit_blocked: bool,
}

/// Cross-sectional panel slice at a single discrete time step.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PanelStepSlice {
    /// Monotonic step label (e.g., ISO date `"2026-03-16"`).
    pub step_key: String,
    /// System regime label observed at the end of this step.
    #[serde(default)]
    pub regime_code: String,
    /// Entity bars present on this step.
    #[serde(default)]
    pub entities: Vec<PanelEntityBar>,
    /// Raw benchmark index levels keyed by `benchmark_key` on this step.
    #[serde(default)]
    pub benchmarks: BTreeMap<String, f64>,
}

/// Active holding snapshot inside a single numbered slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaySlotSnapshot {
    /// Zero-based slot index (`0..slot_count`).
    pub slot_index: u32,
    /// Held entity key.
    pub entity_key: String,
    /// Entity group key.
    pub group_key: String,
    /// Discrete allocated units (integer multiple of `unit_quantum`).
    pub units: f64,
    /// Effective entry price including slippage.
    pub cost_price: f64,
    /// Latest mark-to-market price.
    pub mark_price: f64,
    /// Elapsed steps held since initial entry.
    pub held_steps: u32,
    /// Number of times this position was retained in-band without turnover.
    pub retained_cycles: u32,
    /// `true` when maturity exit was blocked and is awaiting an unblocked step.
    pub pending_exit: bool,
}

/// Per-step trajectory point emitted by [`run_single_origin_replay`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayStepPoint {
    /// Zero-based step offset from the replay origin.
    pub step_index: u32,
    /// Step label from the panel timeline.
    pub step_key: String,
    /// Regime code active on this step.
    pub regime_code: String,
    /// Whether new allocations were halted by `halt_regimes` on this step.
    pub is_halted: bool,
    /// Number of currently occupied slots at step close.
    pub active_slots: u32,
    /// Unallocated cash balance at step close.
    pub cash: f64,
    /// Total net asset value (`cash + holdings_mark_value`) at step close.
    pub equity: f64,
    /// Normalized cumulative multiple (`equity / initial_budget`).
    pub nav_multiple: f64,
    /// Underwater drawdown ratio (`<= 0.0`, `(equity - peak_equity) / peak_equity`).
    pub drawdown: f64,
    /// Normalized cumulative multiples (`level_t / level_0`) for each benchmark.
    #[serde(default)]
    pub benchmark_multiples: BTreeMap<String, f64>,
    /// Cumulative excess multiples (`nav_multiple - benchmark_multiple`) per benchmark.
    #[serde(default)]
    pub excess_multiples: BTreeMap<String, f64>,
}

/// Summary and full trajectory for a single starting step (`SINGLE_ORIGIN`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SingleOriginReplayResult {
    /// Starting step label.
    pub origin_step: String,
    /// Ending step label.
    pub terminal_step: String,
    /// Number of evaluated steps (`>= 1`).
    pub step_count: u32,
    /// Terminal net asset value.
    pub terminal_equity: f64,
    /// Terminal multiple (`terminal_equity / initial_budget`).
    pub terminal_multiple: f64,
    /// Compound annualized growth rate across evaluated steps.
    pub cagr: f64,
    /// Peak-to-trough maximum drawdown magnitude (`>= 0.0`).
    pub max_drawdown: f64,
    /// Longest consecutive steps below prior equity peak.
    pub max_underwater_steps: u32,
    /// Total executed entry + exit transactions.
    pub turnover_trades: u32,
    /// Annualized transaction count.
    pub annualized_turnover: f64,
    /// Count of matured slot checks retained in-band without friction.
    pub retained_count: u32,
    /// Total matured slot rotation checks evaluated.
    pub retention_opportunities: u32,
    /// In-band retention ratio in `[0.0, 1.0]`.
    pub retention_rate: f64,
    /// Terminal excess multiple (`terminal_multiple - benchmark_terminal_multiple`) per benchmark.
    #[serde(default)]
    pub benchmark_excess: BTreeMap<String, f64>,
    /// Final occupied slot snapshots at `terminal_step`.
    #[serde(default)]
    pub final_slots: Vec<ReplaySlotSnapshot>,
    /// Chronological step-by-step trajectory points.
    #[serde(default)]
    pub series: Vec<ReplayStepPoint>,
}

/// Cohort distribution summary across all eligible starting steps (`ALL_ORIGINS`, `01-STEP36` §36.2.1).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AllOriginsCohortStats {
    /// Number of eligible starting steps evaluated.
    pub origin_count: usize,
    /// Arithmetic mean of terminal multiples across all origins.
    pub terminal_multiple_mean: f64,
    /// 10th percentile terminal multiple.
    pub terminal_multiple_p10: f64,
    /// Median (50th percentile) terminal multiple.
    pub terminal_multiple_p50: f64,
    /// 90th percentile terminal multiple.
    pub terminal_multiple_p90: f64,
    /// Arithmetic mean of compound annualized growth rates.
    pub cagr_mean: f64,
    /// Median compound annualized growth rate.
    pub cagr_p50: f64,
    /// Median maximum drawdown magnitude (`>= 0.0`).
    pub max_drawdown_p50: f64,
    /// 90th percentile maximum drawdown magnitude (`>= 0.0`).
    pub max_drawdown_p90: f64,
    /// 90th percentile longest consecutive underwater steps.
    pub max_underwater_steps_p90: u32,
    /// Mean annualized transaction count across origins.
    pub annualized_turnover_mean: f64,
    /// Aggregate in-band retention rate across all origins.
    pub retention_rate: f64,
    /// Mean terminal excess multiple per benchmark key across origins.
    #[serde(default)]
    pub mean_benchmark_excess: BTreeMap<String, f64>,
    /// Fraction of origins outperforming each benchmark (`terminal_excess > 0`).
    #[serde(default)]
    pub positive_excess_win_rate: BTreeMap<String, f64>,
}

/// Unified execution output persisted in `ax_sim_replays` and returned by `AnalyticsQueryPort`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelReplayExecutionOutput {
    /// Executed origin mode (`SINGLE_ORIGIN` or `ALL_ORIGINS`).
    pub origin_mode: ReplayOriginMode,
    /// Primary single-origin result (the requested `origin_step`, or earliest origin `0` in `ALL_ORIGINS`).
    pub primary: SingleOriginReplayResult,
    /// Cohort percentile statistics populated when `origin_mode == ALL_ORIGINS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cohort: Option<AllOriginsCohortStats>,
    /// Execution wall time in milliseconds.
    #[serde(default)]
    pub duration_ms: u64,
}

/// Request payload for `POST /api/axsim/replays` (`03-STEP38` §38.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSimReplayRequest {
    /// Human-readable replay run title.
    pub name: String,
    /// Target `xBlueStudio` subgraph slug (`"main"` default).
    #[serde(default = "default_main_subgraph")]
    pub subgraph_slug: String,
    /// Constrained panel-slot replay specification.
    pub spec: PanelReplaySpec,
    /// Optional `DuckLake` table name to materialize trajectory series into.
    #[serde(default)]
    pub output_series_dataset: Option<String>,
}

fn default_main_subgraph() -> String {
    String::from("main")
}

/// Persisted `ax_sim_replays` record (`01-STEP36` §36.1 & `03-STEP38` §38.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimReplayRecord {
    /// Replay UUID.
    pub id: Uuid,
    /// Subgraph slug (`"main"` default).
    pub subgraph_slug: String,
    /// Replay display name.
    pub name: String,
    /// Replay input specification.
    pub spec: PanelReplaySpec,
    /// Execution lifecycle status (`PENDING`, `RUNNING`, `SUCCEEDED`, `FAILED`).
    pub status: ScenarioStatus,
    /// Summary statistics JSON (`primary` metrics + optional `cohort` stats).
    pub summary_json: serde_json::Value,
    /// Backing `DuckLake` table holding trajectory series rows, if materialized.
    pub series_lake_table: String,
    /// Diagnostic error message when `status == FAILED`.
    pub error_message: Option<String>,
    /// Creator user UUID.
    pub created_by: Option<Uuid>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Completion timestamp.
    pub finished_at: Option<DateTime<Utc>>,
}

/// Trajectory series response returned by `GET /api/axsim/replays/{id}/series`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimReplaySeriesResponse {
    /// Replay UUID.
    pub replay_id: Uuid,
    /// Ordered step-by-step trajectory points.
    pub series: Vec<ReplayStepPoint>,
    /// Final slot holdings snapshot.
    #[serde(default)]
    pub final_slots: Vec<ReplaySlotSnapshot>,
}

#[derive(Debug, Clone)]
struct SlotState {
    activated: bool,
    holding: Option<ReplaySlotSnapshot>,
}

#[derive(Debug, Clone)]
struct ReplayCounters {
    cash: f64,
    peak_equity: f64,
    max_drawdown: f64,
    cur_underwater: u32,
    max_underwater: u32,
    turnover_trades: u32,
    retained_count: u32,
    retention_opportunities: u32,
}

fn usize_to_f64(val: usize) -> f64 {
    f64::from(u32::try_from(val).unwrap_or(u32::MAX))
}

/// Runs the deterministic constrained panel-slot state machine from `origin_idx`.
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`INVALID_ARGUMENT`) if `spec` is invalid or `steps` has fewer than 2 slices.
pub fn run_single_origin_replay(
    spec: &PanelReplaySpec,
    steps: &[PanelStepSlice],
    origin_idx: usize,
) -> Result<SingleOriginReplayResult, AppError> {
    spec.validate()?;
    let tail = steps
        .get(origin_idx..)
        .ok_or_else(|| AppError::bad("INVALID_ARGUMENT", "origin_idx out of panel bounds"))?;
    let window = if let Some(limit) = spec.eval_window_steps {
        let cap = usize::try_from(limit).unwrap_or(usize::MAX).max(2);
        tail.get(..cap.min(tail.len())).unwrap_or(tail)
    } else {
        tail
    };
    let first_slice = window.first().ok_or_else(|| {
        AppError::bad(
            "INVALID_ARGUMENT",
            "panel must contain at least 1 step slice",
        )
    })?;
    if window.len() < 2 {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "panel replay requires at least 2 time steps",
        ));
    }

    let k_usize = usize::try_from(spec.slot_count).unwrap_or(1);
    let mut slots = vec![
        SlotState {
            activated: false,
            holding: None,
        };
        k_usize
    ];
    let mut cnt = ReplayCounters {
        cash: spec.initial_budget,
        peak_equity: spec.initial_budget,
        max_drawdown: 0.0,
        cur_underwater: 0,
        max_underwater: 0,
        turnover_trades: 0,
        retained_count: 0,
        retention_opportunities: 0,
    };
    let base_bench = extract_base_benchmarks(first_slice, &spec.benchmark_keys);
    let halt_set: BTreeSet<&str> = spec.halt_regimes.iter().map(String::as_str).collect();
    let mut series = Vec::with_capacity(window.len());
    series.push(build_step_point(
        0,
        first_slice,
        halt_set.contains(first_slice.regime_code.as_str()),
        &slots,
        &cnt,
        spec.initial_budget,
        &base_bench,
    ));

    for rel in 1..window.len() {
        let (Some(prev_slice), Some(cur_slice)) = (window.get(rel - 1), window.get(rel)) else {
            break;
        };
        let cur_map: BTreeMap<&str, &PanelEntityBar> = cur_slice
            .entities
            .iter()
            .map(|b| (b.entity_key.as_str(), b))
            .collect();
        settle_deferred_exits(spec, &mut slots, &cur_map, &mut cnt);

        let rel_u32 = u32::try_from(rel).unwrap_or(u32::MAX);
        let prev_halted = halt_set.contains(prev_slice.regime_code.as_str());
        if (rel_u32 - 1).is_multiple_of(spec.rebalance_interval_steps) {
            let cycle_idx = (rel_u32 - 1) / spec.rebalance_interval_steps;
            let due_slot = cycle_idx % spec.slot_count;
            process_rotation_step(
                spec,
                due_slot,
                prev_halted,
                prev_slice,
                &cur_map,
                &mut slots,
                &mut cnt,
            );
        }
        mark_slots_to_market(&mut slots, &cur_map);
        let step_pt = update_drawdown_and_point(
            rel_u32,
            cur_slice,
            prev_halted,
            &slots,
            &mut cnt,
            spec.initial_budget,
            &base_bench,
        );
        series.push(step_pt);
    }

    Ok(finalize_single_result(
        spec,
        first_slice,
        window,
        &slots,
        &cnt,
        series,
    ))
}

fn extract_base_benchmarks(
    first_slice: &PanelStepSlice,
    benchmark_keys: &[String],
) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    if benchmark_keys.is_empty() {
        for (k, &v) in &first_slice.benchmarks {
            if v.is_finite() && v > 0.0 {
                out.insert(k.clone(), v);
            }
        }
    } else {
        for k in benchmark_keys {
            if let Some(&v) = first_slice.benchmarks.get(k)
                && v.is_finite()
                && v > 0.0
            {
                out.insert(k.clone(), v);
            }
        }
    }
    out
}

fn compute_exit_net_proceeds(spec: &PanelReplaySpec, units: f64, raw_entry_price: f64) -> f64 {
    let slip = (spec.slippage_bps / 10_000.0).clamp(0.0, 0.5);
    let fee_rate = (spec.exit_fee_bps / 10_000.0).max(0.0);
    let gross = units * raw_entry_price * (1.0 - slip);
    let fee = (gross * fee_rate).max(spec.min_fixed_cost);
    (gross - fee).max(0.0)
}

fn settle_deferred_exits(
    spec: &PanelReplaySpec,
    slots: &mut [SlotState],
    cur_map: &BTreeMap<&str, &PanelEntityBar>,
    cnt: &mut ReplayCounters,
) {
    for slot in slots.iter_mut() {
        let should_close = slot.holding.as_ref().and_then(|pos| {
            if !pos.pending_exit {
                return None;
            }
            let bar = cur_map.get(pos.entity_key.as_str())?;
            if bar.exit_blocked || !bar.entry_price.is_finite() || bar.entry_price <= 0.0 {
                None
            } else {
                Some(compute_exit_net_proceeds(spec, pos.units, bar.entry_price))
            }
        });
        if let Some(proceeds) = should_close {
            cnt.cash += proceeds;
            cnt.turnover_trades = cnt.turnover_trades.saturating_add(1);
            slot.holding = None;
        }
    }
}

fn rank_candidates(prev_slice: &PanelStepSlice) -> Vec<&PanelEntityBar> {
    let mut cands: Vec<&PanelEntityBar> = prev_slice
        .entities
        .iter()
        .filter(|b| b.rank_score.is_some_and(f64::is_finite))
        .collect();
    cands.sort_by(|a, b| {
        let sa = a.rank_score.unwrap_or(f64::NEG_INFINITY);
        let sb = b.rank_score.unwrap_or(f64::NEG_INFINITY);
        sb.total_cmp(&sa)
            .then_with(|| a.entity_key.cmp(&b.entity_key))
    });
    cands
}

fn count_group_holdings(slots: &[SlotState], group_key: &str) -> u32 {
    if group_key.is_empty() {
        return 0;
    }
    let count = slots
        .iter()
        .filter_map(|s| s.holding.as_ref())
        .filter(|h| h.group_key == group_key)
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn process_rotation_step(
    spec: &PanelReplaySpec,
    due_slot: u32,
    prev_halted: bool,
    prev_slice: &PanelStepSlice,
    cur_map: &BTreeMap<&str, &PanelEntityBar>,
    slots: &mut [SlotState],
    cnt: &mut ReplayCounters,
) {
    let ranked = rank_candidates(prev_slice);
    let top_k_limit = usize::try_from(spec.retain_top_k).unwrap_or(0);
    let top_k_keys: BTreeSet<&str> = ranked
        .iter()
        .take(top_k_limit)
        .map(|b| b.entity_key.as_str())
        .collect();

    let due_idx = usize::try_from(due_slot).unwrap_or(0);
    let group_occ = slots
        .get(due_idx)
        .and_then(|s| s.holding.as_ref())
        .map_or(0, |h| count_group_holdings(slots, &h.group_key));

    if let Some(slot_ref) = slots.get_mut(due_idx) {
        slot_ref.activated = true;
        if let Some(pos) = slot_ref.holding.as_mut()
            && !pos.pending_exit
        {
            cnt.retention_opportunities = cnt.retention_opportunities.saturating_add(1);
            let within_cap =
                spec.group_capacity_limit == 0 || group_occ <= spec.group_capacity_limit;
            if !prev_halted
                && spec.retain_top_k > 0
                && top_k_keys.contains(pos.entity_key.as_str())
                && within_cap
            {
                pos.retained_cycles = pos.retained_cycles.saturating_add(1);
                cnt.retained_count = cnt.retained_count.saturating_add(1);
            } else if let Some(bar) = cur_map.get(pos.entity_key.as_str())
                && !bar.exit_blocked
                && bar.entry_price.is_finite()
                && bar.entry_price > 0.0
            {
                cnt.cash += compute_exit_net_proceeds(spec, pos.units, bar.entry_price);
                cnt.turnover_trades = cnt.turnover_trades.saturating_add(1);
                slot_ref.holding = None;
            } else {
                pos.pending_exit = true;
            }
        }
    }

    if prev_halted {
        return;
    }

    let target_slots = collect_fillable_slots(spec, due_slot, slots);
    allocate_into_slots(spec, &target_slots, &ranked, cur_map, slots, cnt);
}

fn collect_fillable_slots(
    spec: &PanelReplaySpec,
    due_slot: u32,
    slots: &[SlotState],
) -> Vec<usize> {
    let mut out = Vec::new();
    let due_idx = usize::try_from(due_slot).unwrap_or(0);
    if slots.get(due_idx).is_some_and(|s| s.holding.is_none()) {
        out.push(due_idx);
    }
    for (idx, slot) in slots.iter().enumerate() {
        if idx == due_idx || !slot.activated || slot.holding.is_some() {
            continue;
        }
        let s_u32 = u32::try_from(idx).unwrap_or(0);
        let cycles_rem = (s_u32 + spec.slot_count - due_slot) % spec.slot_count;
        let steps_rem = cycles_rem.saturating_mul(spec.rebalance_interval_steps);
        if steps_rem >= spec.min_backfill_remaining_steps {
            out.push(idx);
        }
    }
    out
}

fn compute_discrete_entry(
    spec: &PanelReplaySpec,
    slot_budget: f64,
    raw_entry_price: f64,
) -> Option<(f64, f64, f64)> {
    let slip = (spec.slippage_bps / 10_000.0).max(0.0);
    let fee_rate = (spec.entry_fee_bps / 10_000.0).max(0.0);
    let exec_price = raw_entry_price * (1.0 + slip);
    let unit_bundle_cost = exec_price * spec.unit_quantum * (1.0 + fee_rate);
    if !unit_bundle_cost.is_finite() || unit_bundle_cost <= 0.0 || slot_budget < unit_bundle_cost {
        return None;
    }
    let mut quanta = (slot_budget / unit_bundle_cost).floor();
    while quanta >= 1.0 {
        let units = quanta * spec.unit_quantum;
        let notional = units * exec_price;
        let fee = (notional * fee_rate).max(spec.min_fixed_cost);
        let total_cost = notional + fee;
        if total_cost <= slot_budget + 1e-9 {
            return Some((units, exec_price, total_cost));
        }
        quanta -= 1.0;
    }
    None
}

fn allocate_into_slots(
    spec: &PanelReplaySpec,
    target_slots: &[usize],
    ranked: &[&PanelEntityBar],
    cur_map: &BTreeMap<&str, &PanelEntityBar>,
    slots: &mut [SlotState],
    cnt: &mut ReplayCounters,
) {
    for &slot_idx in target_slots {
        let empty_slots = slots.iter().filter(|s| s.holding.is_none()).count();
        if empty_slots == 0 || cnt.cash <= 0.0 {
            break;
        }
        let slot_budget = cnt.cash / usize_to_f64(empty_slots);
        let held_entities: BTreeSet<String> = slots
            .iter()
            .filter_map(|s| s.holding.as_ref().map(|h| h.entity_key.clone()))
            .collect();

        let mut chosen: Option<(ReplaySlotSnapshot, f64)> = None;
        for cand in ranked {
            if held_entities.contains(&cand.entity_key) {
                continue;
            }
            if spec.group_capacity_limit > 0
                && !cand.group_key.is_empty()
                && count_group_holdings(slots, &cand.group_key) >= spec.group_capacity_limit
            {
                continue;
            }
            let Some(cur_bar) = cur_map.get(cand.entity_key.as_str()) else {
                continue;
            };
            if cur_bar.entry_blocked
                || !cur_bar.entry_price.is_finite()
                || cur_bar.entry_price <= 0.0
            {
                continue;
            }
            let Some((units, exec_price, total_cost)) =
                compute_discrete_entry(spec, slot_budget, cur_bar.entry_price)
            else {
                continue;
            };
            let mark = if cur_bar.mark_price.is_finite() && cur_bar.mark_price > 0.0 {
                cur_bar.mark_price
            } else {
                cur_bar.entry_price
            };
            chosen = Some((
                ReplaySlotSnapshot {
                    slot_index: u32::try_from(slot_idx).unwrap_or(0),
                    entity_key: cand.entity_key.clone(),
                    group_key: cand.group_key.clone(),
                    units,
                    cost_price: exec_price,
                    mark_price: mark,
                    held_steps: 0,
                    retained_cycles: 0,
                    pending_exit: false,
                },
                total_cost,
            ));
            break;
        }

        if let (Some((snap, cost)), Some(slot_mut)) = (chosen, slots.get_mut(slot_idx)) {
            cnt.cash = (cnt.cash - cost).max(0.0);
            cnt.turnover_trades = cnt.turnover_trades.saturating_add(1);
            slot_mut.holding = Some(snap);
        }
    }
}

fn mark_slots_to_market(slots: &mut [SlotState], cur_map: &BTreeMap<&str, &PanelEntityBar>) {
    for slot in slots.iter_mut() {
        if let Some(pos) = slot.holding.as_mut() {
            if let Some(bar) = cur_map.get(pos.entity_key.as_str())
                && bar.mark_price.is_finite()
                && bar.mark_price > 0.0
            {
                pos.mark_price = bar.mark_price;
            }
            pos.held_steps = pos.held_steps.saturating_add(1);
        }
    }
}

fn update_drawdown_and_point(
    step_index: u32,
    cur_slice: &PanelStepSlice,
    is_halted: bool,
    slots: &[SlotState],
    cnt: &mut ReplayCounters,
    initial_budget: f64,
    base_bench: &BTreeMap<String, f64>,
) -> ReplayStepPoint {
    let holdings_val: f64 = slots
        .iter()
        .filter_map(|s| s.holding.as_ref())
        .map(|p| p.units * p.mark_price)
        .sum();
    let equity = cnt.cash + holdings_val;
    if equity >= cnt.peak_equity - 1e-9 {
        cnt.peak_equity = cnt.peak_equity.max(equity);
        cnt.cur_underwater = 0;
    } else {
        cnt.cur_underwater = cnt.cur_underwater.saturating_add(1);
        cnt.max_underwater = cnt.max_underwater.max(cnt.cur_underwater);
    }
    let dd = if cnt.peak_equity > 0.0 {
        ((equity - cnt.peak_equity) / cnt.peak_equity).min(0.0)
    } else {
        0.0
    };
    cnt.max_drawdown = cnt.max_drawdown.max(-dd);

    build_step_point(
        step_index,
        cur_slice,
        is_halted,
        slots,
        cnt,
        initial_budget,
        base_bench,
    )
}

fn build_step_point(
    step_index: u32,
    slice: &PanelStepSlice,
    is_halted: bool,
    slots: &[SlotState],
    cnt: &ReplayCounters,
    initial_budget: f64,
    base_bench: &BTreeMap<String, f64>,
) -> ReplayStepPoint {
    let holdings_val: f64 = slots
        .iter()
        .filter_map(|s| s.holding.as_ref())
        .map(|p| p.units * p.mark_price)
        .sum();
    let active_slots =
        u32::try_from(slots.iter().filter(|s| s.holding.is_some()).count()).unwrap_or(0);
    let equity = cnt.cash + holdings_val;
    let nav_multiple = equity / initial_budget;
    let drawdown = if cnt.peak_equity > 0.0 {
        ((equity - cnt.peak_equity) / cnt.peak_equity).min(0.0)
    } else {
        0.0
    };
    let mut benchmark_multiples = BTreeMap::new();
    let mut excess_multiples = BTreeMap::new();
    for (bk, &base_val) in base_bench {
        if let Some(&cur_val) = slice.benchmarks.get(bk)
            && cur_val.is_finite()
            && base_val > 0.0
        {
            let bm = cur_val / base_val;
            benchmark_multiples.insert(bk.clone(), bm);
            excess_multiples.insert(bk.clone(), nav_multiple - bm);
        }
    }
    ReplayStepPoint {
        step_index,
        step_key: slice.step_key.clone(),
        regime_code: slice.regime_code.clone(),
        is_halted,
        active_slots,
        cash: cnt.cash,
        equity,
        nav_multiple,
        drawdown,
        benchmark_multiples,
        excess_multiples,
    }
}

fn finalize_single_result(
    spec: &PanelReplaySpec,
    first_slice: &PanelStepSlice,
    window: &[PanelStepSlice],
    slots: &[SlotState],
    cnt: &ReplayCounters,
    series: Vec<ReplayStepPoint>,
) -> SingleOriginReplayResult {
    let last_pt = series.last();
    let terminal_equity = last_pt.map_or(spec.initial_budget, |p| p.equity);
    let terminal_multiple = terminal_equity / spec.initial_budget;
    let terminal_step = window
        .last()
        .map_or_else(|| first_slice.step_key.clone(), |s| s.step_key.clone());
    let step_count = u32::try_from(window.len()).unwrap_or(1);
    let elapsed_periods = f64::from(step_count.saturating_sub(1).max(1));
    let years = elapsed_periods / f64::from(spec.steps_per_year.max(1));
    let cagr = if terminal_multiple > 0.0 && years > 0.0 {
        terminal_multiple.powf(1.0 / years) - 1.0
    } else {
        -1.0
    };
    let annualized_turnover = if years > 0.0 {
        f64::from(cnt.turnover_trades) / years
    } else {
        0.0
    };
    let retention_rate = if cnt.retention_opportunities > 0 {
        f64::from(cnt.retained_count) / f64::from(cnt.retention_opportunities)
    } else {
        0.0
    };
    let benchmark_excess = last_pt.map_or_default(|p| p.excess_multiples.clone());
    let final_slots = slots.iter().filter_map(|s| s.holding.clone()).collect();

    SingleOriginReplayResult {
        origin_step: first_slice.step_key.clone(),
        terminal_step,
        step_count,
        terminal_equity,
        terminal_multiple,
        cagr,
        max_drawdown: cnt.max_drawdown,
        max_underwater_steps: cnt.max_underwater,
        turnover_trades: cnt.turnover_trades,
        annualized_turnover,
        retained_count: cnt.retained_count,
        retention_opportunities: cnt.retention_opportunities,
        retention_rate,
        benchmark_excess,
        final_slots,
        series,
    }
}

/// Computes an interpolated quantile (`q` in `[0.0, 1.0]`) on a non-empty slice of values.
#[must_use]
pub fn quantile_f64(values: &[f64], q: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.sort_by(f64::total_cmp);
    let last_idx = sorted.len().saturating_sub(1);
    let pos = q.clamp(0.0, 1.0) * usize_to_f64(last_idx);
    let lo_f = pos.floor();
    let frac = pos - lo_f;
    let lo = (0..=last_idx)
        .find(|&i| usize_to_f64(i) >= lo_f - 1e-9)
        .unwrap_or(last_idx);
    let hi = (lo + 1).min(last_idx);
    let v_lo = sorted.get(lo).copied().unwrap_or(0.0);
    let v_hi = sorted.get(hi).copied().unwrap_or(v_lo);
    v_lo + (v_hi - v_lo) * frac
}

/// Aggregates a slice of per-origin replay runs into [`AllOriginsCohortStats`].
#[must_use]
pub fn summarize_cohort_runs(runs: &[SingleOriginReplayResult]) -> AllOriginsCohortStats {
    if runs.is_empty() {
        return AllOriginsCohortStats::default();
    }
    let n_f64 = usize_to_f64(runs.len());
    let multiples: Vec<f64> = runs.iter().map(|r| r.terminal_multiple).collect();
    let cagrs: Vec<f64> = runs.iter().map(|r| r.cagr).collect();
    let dds: Vec<f64> = runs.iter().map(|r| r.max_drawdown).collect();
    let uw_f64: Vec<f64> = runs
        .iter()
        .map(|r| f64::from(r.max_underwater_steps))
        .collect();

    let total_retained: u64 = runs.iter().map(|r| u64::from(r.retained_count)).sum();
    let total_opps: u64 = runs
        .iter()
        .map(|r| u64::from(r.retention_opportunities))
        .sum();
    let retention_rate = if total_opps > 0 {
        let ret_f = f64::from(u32::try_from(total_retained).unwrap_or(u32::MAX));
        let opp_f = f64::from(u32::try_from(total_opps).unwrap_or(u32::MAX));
        ret_f / opp_f
    } else {
        0.0
    };

    let mut bench_sums: BTreeMap<String, (f64, u32, u32)> = BTreeMap::new();
    for run in runs {
        for (bk, &ex) in &run.benchmark_excess {
            let entry = bench_sums.entry(bk.clone()).or_insert((0.0, 0, 0));
            entry.0 += ex;
            entry.1 = entry.1.saturating_add(1);
            if ex > 0.0 {
                entry.2 = entry.2.saturating_add(1);
            }
        }
    }
    let mut mean_benchmark_excess = BTreeMap::new();
    let mut positive_excess_win_rate = BTreeMap::new();
    for (bk, (sum_ex, cnt_ex, win_ex)) in bench_sums {
        if cnt_ex > 0 {
            mean_benchmark_excess.insert(bk.clone(), sum_ex / f64::from(cnt_ex));
            positive_excess_win_rate.insert(bk, f64::from(win_ex) / f64::from(cnt_ex));
        }
    }

    let p90_uw_raw = quantile_f64(&uw_f64, 0.90).round().max(0.0);
    let max_underwater_steps_p90 = (0..=1_000_000_u32)
        .find(|&v| f64::from(v) >= p90_uw_raw - 1e-9)
        .unwrap_or(1_000_000);

    AllOriginsCohortStats {
        origin_count: runs.len(),
        terminal_multiple_mean: multiples.iter().sum::<f64>() / n_f64,
        terminal_multiple_p10: quantile_f64(&multiples, 0.10),
        terminal_multiple_p50: quantile_f64(&multiples, 0.50),
        terminal_multiple_p90: quantile_f64(&multiples, 0.90),
        cagr_mean: cagrs.iter().sum::<f64>() / n_f64,
        cagr_p50: quantile_f64(&cagrs, 0.50),
        max_drawdown_p50: quantile_f64(&dds, 0.50),
        max_drawdown_p90: quantile_f64(&dds, 0.90),
        max_underwater_steps_p90,
        annualized_turnover_mean: runs.iter().map(|r| r.annualized_turnover).sum::<f64>() / n_f64,
        retention_rate,
        mean_benchmark_excess,
        positive_excess_win_rate,
    }
}

/// Returns the valid starting step indices for `ALL_ORIGINS` (`remaining_steps >= tenure_steps + 1` or `>= tenure_steps`).
#[must_use]
pub fn eligible_origin_indices(spec: &PanelReplaySpec, total_steps: usize) -> Vec<usize> {
    let min_len = usize::try_from(spec.effective_tenure_steps())
        .unwrap_or(2)
        .max(2);
    if total_steps < min_len {
        return Vec::new();
    }
    (0..=(total_steps - min_len)).collect()
}

/// Pure sequential entry point evaluating either `SINGLE_ORIGIN` or `ALL_ORIGINS` on `steps`.
///
/// Parallel multi-core `ALL_ORIGINS` execution over `DuckLake` panels is provided in
/// `axpoint-analytics::replay_exec` using [`run_single_origin_replay`] + [`summarize_cohort_runs`].
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`INVALID_ARGUMENT`) when `spec` is invalid or no eligible origins exist.
pub fn execute_replay_sequential(
    spec: &PanelReplaySpec,
    steps: &[PanelStepSlice],
) -> Result<PanelReplayExecutionOutput, AppError> {
    spec.validate()?;
    match spec.origin_mode {
        ReplayOriginMode::SingleOrigin => {
            let origin_idx = if let Some(target_key) = &spec.origin_step {
                steps
                    .iter()
                    .position(|s| &s.step_key == target_key)
                    .ok_or_else(|| {
                        AppError::bad(
                            "INVALID_ARGUMENT",
                            format!("origin_step '{target_key}' not found in panel"),
                        )
                    })?
            } else {
                0
            };
            let primary = run_single_origin_replay(spec, steps, origin_idx)?;
            Ok(PanelReplayExecutionOutput {
                origin_mode: ReplayOriginMode::SingleOrigin,
                primary,
                cohort: None,
                duration_ms: 0,
            })
        }
        ReplayOriginMode::AllOrigins => {
            let origins = eligible_origin_indices(spec, steps.len());
            if origins.is_empty() {
                return Err(AppError::bad(
                    "INVALID_ARGUMENT",
                    format!(
                        "panel length {} is shorter than effective tenure_steps {}",
                        steps.len(),
                        spec.effective_tenure_steps()
                    ),
                ));
            }
            let mut runs = Vec::with_capacity(origins.len());
            for idx in origins {
                runs.push(run_single_origin_replay(spec, steps, idx)?);
            }
            let cohort = summarize_cohort_runs(&runs);
            let primary = runs.into_iter().next().ok_or_else(|| {
                AppError::bad("INVALID_ARGUMENT", "no replay origin results produced")
            })?;
            Ok(PanelReplayExecutionOutput {
                origin_mode: ReplayOriginMode::AllOrigins,
                primary,
                cohort: Some(cohort),
                duration_ms: 0,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bar(
        entity: &str,
        group: &str,
        score: Option<f64>,
        price: f64,
        entry_blocked: bool,
        exit_blocked: bool,
    ) -> PanelEntityBar {
        PanelEntityBar {
            entity_key: String::from(entity),
            group_key: String::from(group),
            rank_score: score,
            entry_price: price,
            mark_price: price,
            entry_blocked,
            exit_blocked,
        }
    }

    #[test]
    fn staggered_ramp_discrete_quantum_and_group_cap_are_enforced() -> Result<(), AppError> {
        let spec = PanelReplaySpec {
            slot_count: 3,
            rebalance_interval_steps: 2,
            tenure_steps: 6,
            initial_budget: 30_000.0,
            unit_quantum: 100.0,
            group_capacity_limit: 1,
            retain_top_k: 0,
            min_backfill_remaining_steps: 2,
            ..PanelReplaySpec::default()
        };

        let mut steps = Vec::new();
        for t in 0..8_u32 {
            let p = 12.0 + f64::from(t) * 0.5;
            steps.push(PanelStepSlice {
                step_key: format!("t{t:02}"),
                regime_code: String::from("ACTIVE"),
                entities: vec![
                    make_bar("E1", "G_A", Some(95.0), p, false, false),
                    make_bar("E2", "G_A", Some(90.0), p, false, false),
                    make_bar("E3", "G_B", Some(85.0), p, true, false),
                    make_bar("E4", "G_B", Some(80.0), p, false, false),
                    make_bar("E5", "G_C", Some(75.0), p, false, false),
                ],
                benchmarks: BTreeMap::from([(String::from("BM_CORE"), 100.0 + f64::from(t) * 2.0)]),
            });
        }

        let res = run_single_origin_replay(&spec, &steps, 0)?;
        // Step 1 activates only slot 0 (`active_slots == 1`), budget 10_000 at price 12.5 => floor(10000 / 1250)*100 = 800 units.
        assert_eq!(res.series.get(1).map(|p| p.active_slots), Some(1));
        assert_eq!(res.series.get(2).map(|p| p.active_slots), Some(1));
        // Step 3 activates slot 1 (`active_slots == 2`); E2 skipped by group cap on G_A, E3 skipped by entry_blocked, so E4 selected!
        assert_eq!(res.series.get(3).map(|p| p.active_slots), Some(2));
        // Step 5 activates slot 2 (`active_slots == 3`, E5 in G_C).
        assert_eq!(res.series.get(5).map(|p| p.active_slots), Some(3));
        assert!(res.terminal_multiple > 1.0);
        for slot in &res.final_slots {
            assert!((slot.units % 100.0).abs() < 1e-9);
        }
        Ok(())
    }

    #[test]
    fn in_band_retention_zero_friction_and_exit_block_deferral() -> Result<(), AppError> {
        let spec = PanelReplaySpec {
            slot_count: 2,
            rebalance_interval_steps: 2,
            tenure_steps: 4,
            initial_budget: 20_000.0,
            unit_quantum: 10.0,
            group_capacity_limit: 2,
            retain_top_k: 2,
            entry_fee_bps: 50.0,
            exit_fee_bps: 50.0,
            slippage_bps: 20.0,
            ..PanelReplaySpec::default()
        };

        // Steps 0..=4: E1 stays top-2 at step 4 -> retained in slot 0 at step 5 without exit/entry trades!
        // At step 6 (decision for step 7), E2 drops out of top-2, and at step 7 E2 has exit_blocked=true, settling at step 8!
        let mut steps = Vec::new();
        for t in 0..9_u32 {
            let e2_score = if t == 6 { Some(10.0) } else { Some(88.0) };
            let e2_exit_blocked = t == 7;
            steps.push(PanelStepSlice {
                step_key: format!("s{t}"),
                regime_code: String::from("NORMAL"),
                entities: vec![
                    make_bar("E1", "G1", Some(99.0), 10.0, false, false),
                    make_bar("E2", "G2", e2_score, 10.0, false, e2_exit_blocked),
                    make_bar("E3", "G3", Some(85.0), 10.0, false, false),
                ],
                benchmarks: BTreeMap::new(),
            });
        }

        let res = run_single_origin_replay(&spec, &steps, 0)?;
        assert_eq!(res.retained_count, 1);
        assert!(res.retention_rate > 0.0);
        // Step 1 open E1 (1), Step 3 open E2 (2), Step 5 E1 retained in-band (still 2 trades!),
        // Step 7 E2 exit deferred (`pending_exit`), Step 8 E2 settled (3 trades total).
        assert_eq!(res.turnover_trades, 3);
        Ok(())
    }

    #[test]
    fn halt_regime_pauses_entries_and_anti_churn_skips_short_backfill() -> Result<(), AppError> {
        let spec = PanelReplaySpec {
            slot_count: 3,
            rebalance_interval_steps: 2,
            tenure_steps: 6,
            initial_budget: 30_000.0,
            unit_quantum: 10.0,
            group_capacity_limit: 0,
            retain_top_k: 0,
            halt_regimes: vec![String::from("HALT_STANDBY")],
            min_backfill_remaining_steps: 4,
            ..PanelReplaySpec::default()
        };

        let mut steps = Vec::new();
        for t in 0..10_u32 {
            // Halt on step 6 -> at step 7 (slot 0 due), slot 0 liquidates to cash and opens NO new position!
            // Resume at step 8 -> at step 9 (slot 1 due): slot 0 has ((0+3-1)%3)*2 = 4 >= 4 steps remaining, so backfilled!
            let regime = if t == 6 { "HALT_STANDBY" } else { "ACTIVE" };
            steps.push(PanelStepSlice {
                step_key: format!("d{t}"),
                regime_code: String::from(regime),
                entities: vec![
                    make_bar("A", "G1", Some(90.0), 10.0, false, false),
                    make_bar("B", "G2", Some(80.0), 10.0, false, false),
                    make_bar("C", "G3", Some(70.0), 10.0, false, false),
                    make_bar("D", "G4", Some(60.0), 10.0, false, false),
                ],
                benchmarks: BTreeMap::new(),
            });
        }

        let res = run_single_origin_replay(&spec, &steps, 0)?;
        // At step 7 (after halt on step 6), slot 0 liquidated and did not re-enter -> active_slots drops from 3 to 2.
        assert_eq!(res.series.get(7).map(|p| p.active_slots), Some(2));
        // At step 9 (after resume on step 8), slot 1 rotates AND slot 0 backfills -> active_slots returns to 3.
        assert_eq!(res.series.get(9).map(|p| p.active_slots), Some(3));
        Ok(())
    }

    #[test]
    fn all_origins_cohort_and_zero_future_leakage_invariant() -> Result<(), AppError> {
        let spec = PanelReplaySpec {
            origin_mode: ReplayOriginMode::AllOrigins,
            slot_count: 2,
            rebalance_interval_steps: 2,
            tenure_steps: 4,
            initial_budget: 20_000.0,
            unit_quantum: 10.0,
            ..PanelReplaySpec::default()
        };

        let mut clean_steps = Vec::new();
        for t in 0..8_u32 {
            clean_steps.push(PanelStepSlice {
                step_key: format!("p{t}"),
                regime_code: String::from("ACTIVE"),
                entities: vec![
                    make_bar("X1", "G1", Some(95.0), 10.0 + f64::from(t), false, false),
                    make_bar(
                        "X2",
                        "G2",
                        Some(85.0),
                        10.0 + f64::from(t) * 0.5,
                        false,
                        false,
                    ),
                ],
                benchmarks: BTreeMap::from([(String::from("BM1"), 100.0 + f64::from(t) * 3.0)]),
            });
        }

        let out = execute_replay_sequential(&spec, &clean_steps)?;
        let cohort = out
            .cohort
            .ok_or_else(|| AppError::bad("INVALID_ARGUMENT", "expected cohort stats"))?;
        assert_eq!(cohort.origin_count, 5); // 8 - 4 + 1 = 5 origins (0..=4)
        assert!(cohort.terminal_multiple_p10 <= cohort.terminal_multiple_p50);
        assert!(cohort.terminal_multiple_p50 <= cohort.terminal_multiple_p90);

        // Red-team anti-lookahead: corrupt future steps 5..8 with extreme values and verify steps 0..=4 match bit-for-bit!
        let mut mutated_steps = clean_steps.clone();
        for future_idx in 5..8_usize {
            if let Some(slice) = mutated_steps.get_mut(future_idx) {
                for bar in &mut slice.entities {
                    bar.entry_price = 999_999.0;
                    bar.mark_price = 0.001;
                    bar.rank_score = Some(-9999.0);
                }
            }
        }
        let r_clean = run_single_origin_replay(&spec, &clean_steps, 0)?;
        let r_mut = run_single_origin_replay(&spec, &mutated_steps, 0)?;
        assert_eq!(r_clean.series.get(..5), r_mut.series.get(..5));
        Ok(())
    }
}

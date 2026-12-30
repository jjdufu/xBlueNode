//! Monte-Carlo and Owen-scrambled Sobol QMC edge-weight uncertainty sampling (`09-STEP10` §10.6, `06-STEP28` §28.2 & `04-STEP50` §50.0).

use std::collections::HashMap;

use openqmc::SobolSampler;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use rayon::prelude::*;
use uuid::Uuid;

use crate::AppError;
use crate::enums::MonteCarloSamplerKind;
use crate::sim::action::normalize_actions_indexed;
use crate::sim::deadline::evaluate_goal_constraints;
use crate::sim::graph::IndexedSimGraph;
use crate::sim::scc::tarjan_scc_topo;
use crate::sim::steady::{
    build_channel_adj, build_channel_system_with_extra_seeds, solve_steady_numeric,
};
use crate::sim::stepped::{
    SteppedNumericInput, build_chan_lookup, collect_event_seed_channels, compile_scheduled_events,
    solve_stepped_numeric_with_events,
};
use crate::sim::{
    SimEventSpec, SimGoalConstraint, SimGraph, SimMode, SimParams, SimResult, UncertaintyConfig,
};
use crate::topology::AxSimAction;

/// Maximum Monte-Carlo sample count permitted per simulation (`§10.3.3`).
pub const MAX_UNCERTAINTY_SAMPLES: u32 = 500;

/// Runs deterministic solve plus optional Monte-Carlo `P10` / `P90` uncertainty quantification (`§10.6`).
///
/// # Errors
/// Propagates any validation or divergence error from [`crate::sim::steady::solve`] or
/// [`crate::sim::stepped::solve`], or returns [`AppError::BadRequest`] (`INVALID_ARGUMENT`) if
/// `uncertainty` parameters are invalid.
pub fn solve(
    graph: &SimGraph,
    actions: &[AxSimAction],
    params: &SimParams,
) -> Result<SimResult, AppError> {
    solve_with_events(graph, actions, params, &[], &[])
}

/// Runs deterministic solve plus optional Monte-Carlo `P10` / `P90` on a pre-compiled [`IndexedSimGraph`].
///
/// # Errors
/// Propagates any validation or divergence error from [`crate::sim::steady::solve_indexed`] or
/// [`crate::sim::stepped::solve_indexed`].
pub fn solve_indexed(
    indexed: &IndexedSimGraph,
    actions: &[AxSimAction],
    params: &SimParams,
) -> Result<SimResult, AppError> {
    solve_indexed_with_events(indexed, actions, params, &[], &[])
}

/// Runs deterministic solve with scheduled/conditional events and `deadline_step` goal constraints,
/// plus optional Monte-Carlo `P10` / `P90` uncertainty quantification (`06-STEP28` §28.2).
///
/// # Errors
/// Propagates any validation, geometry, or divergence error from the underlying solver.
pub fn solve_with_events(
    graph: &SimGraph,
    actions: &[AxSimAction],
    params: &SimParams,
    scheduled_events: &[SimEventSpec],
    goal_constraints: &[SimGoalConstraint],
) -> Result<SimResult, AppError> {
    let indexed = IndexedSimGraph::from_sim_graph(graph)?;
    solve_indexed_with_events(
        &indexed,
        actions,
        params,
        scheduled_events,
        goal_constraints,
    )
}

/// Runs deterministic solve with events and goal constraints plus optional Monte-Carlo sampling on [`IndexedSimGraph`].
///
/// # Errors
/// Propagates any validation, geometry, or divergence error from the underlying solver.
pub fn solve_indexed_with_events(
    indexed: &IndexedSimGraph,
    actions: &[AxSimAction],
    params: &SimParams,
    scheduled_events: &[SimEventSpec],
    goal_constraints: &[SimGoalConstraint],
) -> Result<SimResult, AppError> {
    let use_stepped = params.mode == SimMode::Stepped || !scheduled_events.is_empty();
    let mut det_result = if use_stepped {
        crate::sim::stepped::solve_indexed_with_events(
            indexed,
            actions,
            params,
            scheduled_events,
            goal_constraints,
        )?
    } else {
        let mut res = crate::sim::steady::solve_indexed(indexed, actions, params)?;
        if !goal_constraints.is_empty() {
            res.deadline_report =
                evaluate_steady_goals(indexed, actions, params, goal_constraints)?;
        }
        res
    };

    let Some(uc) = &params.uncertainty else {
        return Ok(det_result);
    };
    validate_uncertainty_config(uc)?;

    if det_result.impacts.is_empty() {
        return Ok(det_result);
    }

    run_monte_carlo_band(
        indexed,
        actions,
        params,
        scheduled_events,
        use_stepped,
        uc,
        &mut det_result,
    )?;
    Ok(det_result)
}

fn evaluate_steady_goals(
    indexed: &IndexedSimGraph,
    actions: &[AxSimAction],
    params: &SimParams,
    goal_constraints: &[SimGoalConstraint],
) -> Result<Option<crate::sim::DeadlineReport>, AppError> {
    let normalized = normalize_actions_indexed(indexed, actions)?;
    let system = build_channel_system_with_extra_seeds(indexed, &normalized, &[], params.max_hops);
    if system.vertices.is_empty() {
        return evaluate_goal_constraints(indexed, &system, &[Vec::new()], 0, goal_constraints);
    }
    let adj = build_channel_adj(&system, false);
    let scc = tarjan_scc_topo(system.vertices.len(), &adj);
    let edge_scales = vec![1.0_f64; system.edges.len()];
    let out = solve_steady_numeric(indexed, &system, &adj, &scc, params, &edge_scales, false)?;
    evaluate_goal_constraints(indexed, &system, &[out.after_vals], 0, goal_constraints)
}

fn run_monte_carlo_band(
    indexed: &IndexedSimGraph,
    actions: &[AxSimAction],
    params: &SimParams,
    scheduled_events: &[SimEventSpec],
    use_stepped: bool,
    uc: &UncertaintyConfig,
    det_result: &mut SimResult,
) -> Result<(), AppError> {
    let normalized = normalize_actions_indexed(indexed, actions)?;
    let compiled_events = compile_scheduled_events(indexed, scheduled_events)?;
    let extra_seeds = collect_event_seed_channels(indexed, &compiled_events);
    let system =
        build_channel_system_with_extra_seeds(indexed, &normalized, &extra_seeds, params.max_hops);
    let chan_lookup = build_chan_lookup(&system);
    let steady_adj = (!use_stepped).then(|| build_channel_adj(&system, false));
    let steady_scc = steady_adj
        .as_ref()
        .map(|adj| tarjan_scc_topo(system.vertices.len(), adj));

    let eval_ctx = DrawEvalContext {
        indexed,
        system: &system,
        chan_lookup: &chan_lookup,
        steady_adj: steady_adj.as_ref(),
        steady_scc: steady_scc.as_ref(),
        params,
        compiled_events: &compiled_events,
        use_stepped,
    };

    let draws: Vec<Vec<f64>> = match uc.sampler_kind {
        MonteCarloSamplerKind::PseudoRandom => {
            let mut master_rng = ChaCha8Rng::seed_from_u64(uc.seed);
            let sample_seeds: Vec<u64> = (0..uc.samples).map(|_| master_rng.random()).collect();
            sample_seeds
                .into_par_iter()
                .map(|seed| {
                    let edge_scales =
                        sample_edge_scales(seed, system.edges.len(), uc.coefficient_cv);
                    evaluate_single_draw(&eval_ctx, &edge_scales)
                })
                .collect::<Result<Vec<Vec<f64>>, AppError>>()?
        }
        MonteCarloSamplerKind::SobolQmc => {
            let indices: Vec<u32> = (0..uc.samples).collect();
            indices
                .into_par_iter()
                .map(|sample_idx| {
                    let edge_scales = sample_sobol_edge_scales(
                        uc.seed,
                        sample_idx,
                        system.edges.len(),
                        uc.coefficient_cv,
                    );
                    evaluate_single_draw(&eval_ctx, &edge_scales)
                })
                .collect::<Result<Vec<Vec<f64>>, AppError>>()?
        }
    };

    annotate_percentiles(indexed, &system, &draws, det_result)
}

pub(crate) struct DrawEvalContext<'a> {
    pub(crate) indexed: &'a IndexedSimGraph,
    pub(crate) system: &'a crate::sim::steady::ChannelSystem,
    pub(crate) chan_lookup: &'a HashMap<(usize, String), usize>,
    pub(crate) steady_adj: Option<&'a Vec<Vec<usize>>>,
    pub(crate) steady_scc: Option<&'a crate::sim::SccGraph>,
    pub(crate) params: &'a SimParams,
    pub(crate) compiled_events: &'a [crate::sim::stepped::CompiledSimEvent],
    pub(crate) use_stepped: bool,
}

pub(crate) fn evaluate_single_draw(
    ctx: &DrawEvalContext<'_>,
    edge_scales: &[f64],
) -> Result<Vec<f64>, AppError> {
    if ctx.use_stepped {
        let out = solve_stepped_numeric_with_events(&SteppedNumericInput {
            indexed: ctx.indexed,
            system: ctx.system,
            chan_lookup: ctx.chan_lookup,
            params: ctx.params,
            edge_scales,
            events: ctx.compiled_events,
            record_series: false,
        })?;
        Ok(out.final_after_vals)
    } else {
        let (Some(adj), Some(scc)) = (ctx.steady_adj, ctx.steady_scc) else {
            return Ok(Vec::new());
        };
        let out = solve_steady_numeric(
            ctx.indexed,
            ctx.system,
            adj,
            scc,
            ctx.params,
            edge_scales,
            false,
        )?;
        Ok(out.after_vals)
    }
}

pub(crate) fn validate_uncertainty_config(uc: &UncertaintyConfig) -> Result<(), AppError> {
    if uc.samples == 0 || uc.samples > MAX_UNCERTAINTY_SAMPLES {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("uncertainty.samples must be in 1..={MAX_UNCERTAINTY_SAMPLES}"),
        ));
    }
    if !uc.coefficient_cv.is_finite() || uc.coefficient_cv < 0.0 {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "uncertainty.coefficient_cv must be finite and >= 0.0",
        ));
    }
    Ok(())
}

pub(crate) fn sample_sobol_edge_scales(
    seed: u64,
    sample_idx: u32,
    edge_count: usize,
    cv: f64,
) -> Vec<f64> {
    if cv <= 0.0 || edge_count == 0 {
        return vec![1.0_f64; edge_count];
    }
    let uniforms = sample_sobol_unit_vector(seed, sample_idx, edge_count);
    uniforms
        .into_iter()
        .map(|u| (1.0 + cv * inv_normal_cdf(u)).max(0.0))
        .collect()
}

pub(crate) fn sample_sobol_unit_vector(seed: u64, sample_idx: u32, dim: usize) -> Vec<f64> {
    if dim == 0 {
        return Vec::new();
    }
    let [b0, b1, b2, b3, b4, b5, b6, b7] = seed.to_le_bytes();
    let seed_lo = i32::from_le_bytes([b0, b1, b2, b3]);
    let seed_hi = i32::from_le_bytes([b4, b5, b6, b7]);
    let idx_i32 = i32::try_from(sample_idx).unwrap_or(i32::MAX);
    let root = SobolSampler::new(seed_lo, seed_hi, 0, idx_i32);

    let mut out = Vec::with_capacity(dim);
    let blocks = dim.div_ceil(4);
    for block_idx in 0..blocks {
        let domain_key = i32::try_from(block_idx).unwrap_or(i32::MAX);
        let raw = root.new_domain(domain_key).draw_sample::<4>();
        for &val in &raw {
            if out.len() >= dim {
                break;
            }
            let u = (f64::from(val) + 0.5) / 4_294_967_296.0_f64;
            out.push(u.clamp(1e-12, 1.0 - 1e-12));
        }
    }
    out
}

/// Rational approximation to the inverse standard normal CDF (Acklam's algorithm, max error `< 1.15e-9`).
#[must_use]
pub(crate) fn inv_normal_cdf(p: f64) -> f64 {
    const A: [f64; 6] = [
        -3.969_683_028_665_376e1,
        2.209_460_984_245_205e2,
        -2.759_285_104_469_687e2,
        1.383_577_518_672_69e2,
        -3.066_479_806_614_716e1,
        2.506_628_277_459_239e0,
    ];
    const B: [f64; 5] = [
        -5.447_609_879_822_406e1,
        1.615_858_368_580_409e2,
        -1.556_989_798_598_866e2,
        6.680_131_188_771_972e1,
        -1.328_068_155_288_572e1,
    ];
    const C: [f64; 6] = [
        -7.784_894_002_430_293e-3,
        -3.223_964_580_411_365e-1,
        -2.400_758_277_161_838e0,
        -2.549_732_539_343_734e0,
        4.374_664_141_464_968e0,
        2.938_163_982_698_783e0,
    ];
    const D: [f64; 4] = [
        7.784_695_709_041_462e-3,
        3.224_671_290_700_398e-1,
        2.445_134_137_142_996e0,
        3.754_408_661_907_416e0,
    ];
    const P_LOW: f64 = 0.024_25;
    const P_HIGH: f64 = 1.0 - P_LOW;

    let [a0, a1, a2, a3, a4, a5] = A;
    let [b0, b1, b2, b3, b4] = B;
    let [c0, c1, c2, c3, c4, c5] = C;
    let [d0, d1, d2, d3] = D;

    let p_clamped = p.clamp(1e-12, 1.0 - 1e-12);
    if p_clamped < P_LOW {
        let q = (-2.0 * p_clamped.ln()).sqrt();
        let num = (((((c0 * q + c1) * q + c2) * q + c3) * q + c4) * q) + c5;
        let den = ((((d0 * q + d1) * q + d2) * q + d3) * q) + 1.0;
        num / den
    } else if p_clamped <= P_HIGH {
        let q = p_clamped - 0.5;
        let r = q * q;
        let num = ((((((a0 * r + a1) * r + a2) * r + a3) * r + a4) * r) + a5) * q;
        let den = (((((b0 * r + b1) * r + b2) * r + b3) * r + b4) * r) + 1.0;
        num / den
    } else {
        let q = (-2.0 * (1.0 - p_clamped).ln()).sqrt();
        let num = (((((c0 * q + c1) * q + c2) * q + c3) * q + c4) * q) + c5;
        let den = ((((d0 * q + d1) * q + d2) * q + d3) * q) + 1.0;
        -(num / den)
    }
}

pub(crate) fn sample_edge_scales(seed: u64, edge_count: usize, cv: f64) -> Vec<f64> {
    if cv <= 0.0 {
        return vec![1.0_f64; edge_count];
    }
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let mut spare: Option<f64> = None;
    let mut scales = Vec::with_capacity(edge_count);
    for _ in 0..edge_count {
        let z = next_standard_normal(&mut rng, &mut spare);
        scales.push((1.0 + cv * z).max(0.0));
    }
    scales
}

fn next_standard_normal(rng: &mut ChaCha8Rng, spare: &mut Option<f64>) -> f64 {
    if let Some(z) = spare.take() {
        return z;
    }
    let u1_raw: f64 = rng.random();
    let u1 = (1.0 - u1_raw).max(f64::MIN_POSITIVE);
    let u2: f64 = rng.random();
    let mag = (-2.0 * u1.ln()).sqrt();
    let angle = std::f64::consts::TAU * u2;
    *spare = Some(mag * angle.sin());
    mag * angle.cos()
}

pub(crate) struct QuantileWeights {
    lo: usize,
    hi: usize,
    frac: f64,
}

impl QuantileWeights {
    pub(crate) fn for_len(len: usize, p: f64) -> Self {
        if len <= 1 {
            return Self {
                lo: 0,
                hi: 0,
                frac: 0.0,
            };
        }
        let max_idx_u32 = u32::try_from(len.saturating_sub(1)).unwrap_or(u32::MAX);
        let pos = p * f64::from(max_idx_u32);
        let mut lo = 0_usize;
        while lo.saturating_add(1) < len
            && f64::from(u32::try_from(lo.saturating_add(1)).unwrap_or(u32::MAX)) <= pos
        {
            lo = lo.saturating_add(1);
        }
        let hi = lo.saturating_add(1).min(len.saturating_sub(1));
        let frac = (pos - f64::from(u32::try_from(lo).unwrap_or(u32::MAX))).clamp(0.0, 1.0);
        Self { lo, hi, frac }
    }

    pub(crate) fn eval(&self, sorted: &[f64]) -> Option<f64> {
        let v_lo = sorted.get(self.lo).copied()?;
        let v_hi = sorted.get(self.hi).copied()?;
        Some(v_lo + self.frac * (v_hi - v_lo))
    }
}

fn annotate_percentiles(
    indexed: &IndexedSimGraph,
    system: &crate::sim::steady::ChannelSystem,
    draws: &[Vec<f64>],
    det_result: &mut SimResult,
) -> Result<(), AppError> {
    let mut chan_lookup: HashMap<(Uuid, &str), usize> =
        HashMap::with_capacity(system.vertices.len());
    for (u, vert) in system.vertices.iter().enumerate() {
        if let Some(node) = indexed.nodes.get(vert.node_idx) {
            chan_lookup.insert((node.id, vert.metric.as_str()), u);
        }
    }

    let sample_count = draws.len();
    let w10 = QuantileWeights::for_len(sample_count, 0.10);
    let w90 = QuantileWeights::for_len(sample_count, 0.90);
    let mut scratch = Vec::with_capacity(sample_count);

    for row in &mut det_result.impacts {
        let Some(&chan_idx) = chan_lookup.get(&(row.node_id, row.metric.as_str())) else {
            continue;
        };
        scratch.clear();
        for draw in draws {
            if let Some(&val) = draw.get(chan_idx) {
                if !val.is_finite() {
                    return Err(AppError::bad(
                        "SIM_DIVERGENT",
                        "uncertainty sample produced non-finite value",
                    ));
                }
                scratch.push(val);
            }
        }
        scratch.sort_by(f64::total_cmp);
        row.p10 = w10.eval(&scratch);
        row.p90 = w90.eval(&scratch);
    }

    Ok(())
}

#[cfg(test)]
mod qmc_tests {
    use super::*;

    fn mean_and_std(samples: &[f64]) -> (f64, f64) {
        let count_f = u32::try_from(samples.len()).map_or(1.0, f64::from);
        let mean = samples.iter().sum::<f64>() / count_f;
        let var = samples.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / count_f;
        (mean, var.sqrt())
    }

    #[test]
    fn sobol_qmc_is_deterministic_and_reduces_monte_carlo_variance_under_500_samples() {
        let a = sample_sobol_edge_scales(42, 0, 3, 0.25);
        let b = sample_sobol_edge_scales(42, 0, 3, 0.25);
        assert_eq!(a, b);

        let mut sobol_means = Vec::new();
        let mut prng_means = Vec::new();
        for batch in 0_u64..8 {
            let batch_seed = 1000 + batch * 17;
            let mut rng = ChaCha8Rng::seed_from_u64(batch_seed);
            let mut s_acc = 0.0_f64;
            let mut p_acc = 0.0_f64;
            for i in 0_u32..64 {
                let s_vec = sample_sobol_edge_scales(batch_seed, i, 2, 0.25);
                s_acc += s_vec.iter().sum::<f64>() / 2.0;
                let p_vec = sample_edge_scales(rng.random(), 2, 0.25);
                p_acc += p_vec.iter().sum::<f64>() / 2.0;
            }
            sobol_means.push(s_acc / 64.0);
            prng_means.push(p_acc / 64.0);
        }

        let (_, sobol_std) = mean_and_std(&sobol_means);
        let (_, prng_std) = mean_and_std(&prng_means);
        assert!(
            sobol_std < prng_std,
            "expected Sobol QMC std ({sobol_std}) < PseudoRandom std ({prng_std})"
        );
    }
}

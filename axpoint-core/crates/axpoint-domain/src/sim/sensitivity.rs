//! Pure Rust global variance sensitivity analysis: Morris elementary-effects screening (`mu_star`,
//! `sigma`) and Saltelli-Sobol first-order (`S1`) & total-order (`ST`) indices (`04-STEP50` §50.0).

use std::collections::{HashSet, VecDeque};

use rand::seq::SliceRandom as _;
use rand::{Rng as _, SeedableRng as _};
use rand_chacha::ChaCha8Rng;
use rayon::prelude::*;
use uuid::Uuid;

use crate::AppError;
use crate::enums::MonteCarloSamplerKind;
use crate::sim::action::normalize_actions_indexed;
use crate::sim::graph::IndexedSimGraph;
use crate::sim::scc::tarjan_scc_topo;
use crate::sim::steady::{
    ChannelSystem, build_channel_adj, build_channel_system_with_extra_seeds, validate_common_params,
};
use crate::sim::stepped::{build_chan_lookup, validate_stepped_params};
use crate::sim::uncertainty::{
    DrawEvalContext, QuantileWeights, evaluate_single_draw, inv_normal_cdf, sample_edge_scales,
    sample_sobol_edge_scales, sample_sobol_unit_vector, validate_uncertainty_config,
};
use crate::sim::{
    EdgeSensitivityRank, SensitivityAnalysisRequest, SensitivityAnalysisResponse, SimGraph,
    SimMode, UncertaintyConfig,
};

const MAX_SENSITIVITY_TOP_K: usize = 50;

/// Executes Morris screening and Saltelli-Sobol global sensitivity analysis on `graph` (`04-STEP50` §50.0).
///
/// # Errors
/// Returns [`AppError::BadRequest`] if parameters or actions are invalid, [`AppError::NotFound`]
/// if `target_node_id` is absent from `graph`, or propagates solver divergence errors.
pub fn analyze_sensitivity(
    graph: &SimGraph,
    req: &SensitivityAnalysisRequest,
) -> Result<SensitivityAnalysisResponse, AppError> {
    let indexed = IndexedSimGraph::from_sim_graph(graph)?;
    analyze_sensitivity_indexed(&indexed, req)
}

/// Executes Morris screening and Saltelli-Sobol global sensitivity analysis on a pre-compiled
/// [`IndexedSimGraph`] (`04-STEP50` §50.0).
///
/// # Errors
/// Returns [`AppError::BadRequest`] if parameters or actions are invalid, [`AppError::NotFound`]
/// if `target_node_id` is absent from `indexed`, or propagates solver divergence errors.
pub fn analyze_sensitivity_indexed(
    indexed: &IndexedSimGraph,
    req: &SensitivityAnalysisRequest,
) -> Result<SensitivityAnalysisResponse, AppError> {
    let (target_metric, target_node_idx, use_stepped, uc) =
        validate_sensitivity_inputs(indexed, req)?;

    let normalized = normalize_actions_indexed(indexed, &req.actions)?;
    let system =
        build_channel_system_with_extra_seeds(indexed, &normalized, &[], req.params.max_hops);
    let chan_lookup = build_chan_lookup(&system);

    let Some(&target_chan) = chan_lookup.get(&(target_node_idx, String::from(target_metric)))
    else {
        let base = indexed
            .nodes
            .get(target_node_idx)
            .and_then(|n| n.metrics.get(target_metric))
            .copied()
            .unwrap_or(0.0);
        return Ok(SensitivityAnalysisResponse {
            target_node_id: req.target_node_id,
            target_metric: String::from(target_metric),
            sampler_kind: uc.sampler_kind,
            mean_value: base,
            p10: base,
            p50: base,
            p90: base,
            rankings: Vec::new(),
        });
    };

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
        params: &req.params,
        compiled_events: &[],
        use_stepped,
    };

    let (mean_value, p10, p50, p90) = compute_target_distribution(&eval_ctx, target_chan, &uc)?;

    let active_edge_indices = collect_ancestor_edge_indices(&system, target_chan);
    if active_edge_indices.is_empty() {
        return Ok(SensitivityAnalysisResponse {
            target_node_id: req.target_node_id,
            target_metric: String::from(target_metric),
            sampler_kind: uc.sampler_kind,
            mean_value,
            p10,
            p50,
            p90,
            rankings: Vec::new(),
        });
    }

    let (morris_stats, sobol_stats) = if uc.coefficient_cv <= 0.0 {
        (
            vec![(0.0_f64, 0.0_f64); active_edge_indices.len()],
            vec![(0.0_f64, 0.0_f64); active_edge_indices.len()],
        )
    } else {
        let morris = compute_morris_screening(&eval_ctx, target_chan, &active_edge_indices, &uc)?;
        let sobol = compute_saltelli_sobol(&eval_ctx, target_chan, &active_edge_indices, &uc)?;
        (morris, sobol)
    };

    let rankings = build_sorted_edge_rankings(
        indexed,
        &system,
        &active_edge_indices,
        &morris_stats,
        &sobol_stats,
        req.top_k,
    );

    Ok(SensitivityAnalysisResponse {
        target_node_id: req.target_node_id,
        target_metric: String::from(target_metric),
        sampler_kind: uc.sampler_kind,
        mean_value,
        p10,
        p50,
        p90,
        rankings,
    })
}

fn validate_sensitivity_inputs<'a>(
    indexed: &IndexedSimGraph,
    req: &'a SensitivityAnalysisRequest,
) -> Result<(&'a str, usize, bool, UncertaintyConfig), AppError> {
    if req.top_k == 0 || req.top_k > MAX_SENSITIVITY_TOP_K {
        return Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            format!("top_k must be in 1..={MAX_SENSITIVITY_TOP_K}"),
        ));
    }
    let target_metric = req.target_metric.trim();
    if target_metric.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "target_metric must not be empty",
        ));
    }
    let Some(&target_node_idx) = indexed.node_index.get(&req.target_node_id) else {
        return Err(AppError::NotFound("NODE_NOT_FOUND"));
    };
    let use_stepped = req.params.mode == SimMode::Stepped;
    if use_stepped {
        validate_stepped_params(&req.params)?;
    } else {
        validate_common_params(&req.params)?;
    }
    let uc = req.params.uncertainty.clone().unwrap_or_default();
    validate_uncertainty_config(&uc)?;
    Ok((target_metric, target_node_idx, use_stepped, uc))
}

fn build_sorted_edge_rankings(
    indexed: &IndexedSimGraph,
    system: &ChannelSystem,
    active_edge_indices: &[usize],
    morris_stats: &[(f64, f64)],
    sobol_stats: &[(f64, f64)],
    top_k: usize,
) -> Vec<EdgeSensitivityRank> {
    let mut rankings = Vec::with_capacity(active_edge_indices.len());
    for (pos, &edge_idx) in active_edge_indices.iter().enumerate() {
        let Some(meta) = resolve_edge_rank_meta(indexed, system, edge_idx) else {
            continue;
        };
        let (mu_star, sigma) = morris_stats.get(pos).copied().unwrap_or((0.0, 0.0));
        let (s1, st) = sobol_stats.get(pos).copied().unwrap_or((0.0, 0.0));
        rankings.push(EdgeSensitivityRank {
            link_type: meta.link_type,
            src_node_id: meta.src_node_id,
            dst_node_id: meta.dst_node_id,
            src_metric: meta.src_metric,
            dst_metric: meta.dst_metric,
            morris_mu_star: mu_star,
            morris_sigma: sigma,
            sobol_s1: s1,
            sobol_st: st,
        });
    }

    rankings.sort_by(|a, b| {
        b.sobol_st
            .total_cmp(&a.sobol_st)
            .then_with(|| b.morris_mu_star.total_cmp(&a.morris_mu_star))
            .then_with(|| a.link_type.cmp(&b.link_type))
            .then_with(|| a.src_node_id.cmp(&b.src_node_id))
            .then_with(|| a.dst_node_id.cmp(&b.dst_node_id))
    });
    rankings.truncate(top_k);
    rankings
}

struct EdgeRankMeta {
    link_type: String,
    src_node_id: Uuid,
    dst_node_id: Uuid,
    src_metric: String,
    dst_metric: String,
}

fn resolve_edge_rank_meta(
    indexed: &IndexedSimGraph,
    system: &ChannelSystem,
    edge_idx: usize,
) -> Option<EdgeRankMeta> {
    let ce = system.edges.get(edge_idx)?;
    let src_vert = system.vertices.get(ce.src_chan)?;
    let dst_vert = system.vertices.get(ce.dst_chan)?;
    let src_node = indexed.nodes.get(src_vert.node_idx)?;
    let dst_node = indexed.nodes.get(dst_vert.node_idx)?;
    Some(EdgeRankMeta {
        link_type: ce.edge_type.clone(),
        src_node_id: src_node.id,
        dst_node_id: dst_node.id,
        src_metric: src_vert.metric.clone(),
        dst_metric: dst_vert.metric.clone(),
    })
}

fn collect_ancestor_edge_indices(system: &ChannelSystem, target_chan: usize) -> Vec<usize> {
    let mut visited_chans: HashSet<usize> = HashSet::new();
    let mut edge_set: HashSet<usize> = HashSet::new();
    let mut queue: VecDeque<usize> = VecDeque::new();
    visited_chans.insert(target_chan);
    queue.push_back(target_chan);

    while let Some(chan) = queue.pop_front() {
        let Some(in_list) = system.in_edges.get(chan) else {
            continue;
        };
        for &ei in in_list {
            let Some(edge) = system.edges.get(ei) else {
                continue;
            };
            edge_set.insert(ei);
            if visited_chans.insert(edge.src_chan) {
                queue.push_back(edge.src_chan);
            }
        }
    }

    let mut out: Vec<usize> = edge_set.into_iter().collect();
    out.sort_unstable();
    out
}

fn eval_target_with_scales(
    ctx: &DrawEvalContext<'_>,
    target_chan: usize,
    edge_scales: &[f64],
) -> Result<f64, AppError> {
    let vals = evaluate_single_draw(ctx, edge_scales)?;
    let val = vals.get(target_chan).copied().unwrap_or(0.0);
    if !val.is_finite() {
        return Err(AppError::bad(
            "SIM_DIVERGENT",
            "sensitivity evaluation produced non-finite value",
        ));
    }
    Ok(val)
}

fn compute_target_distribution(
    ctx: &DrawEvalContext<'_>,
    target_chan: usize,
    uc: &UncertaintyConfig,
) -> Result<(f64, f64, f64, f64), AppError> {
    let edge_count = ctx.system.edges.len();
    let mut samples: Vec<f64> = match uc.sampler_kind {
        MonteCarloSamplerKind::PseudoRandom => {
            let mut master_rng = ChaCha8Rng::seed_from_u64(uc.seed);
            let seeds: Vec<u64> = (0..uc.samples).map(|_| master_rng.random()).collect();
            seeds
                .into_par_iter()
                .map(|seed| {
                    let scales = sample_edge_scales(seed, edge_count, uc.coefficient_cv);
                    eval_target_with_scales(ctx, target_chan, &scales)
                })
                .collect::<Result<Vec<f64>, AppError>>()?
        }
        MonteCarloSamplerKind::SobolQmc => {
            let indices: Vec<u32> = (0..uc.samples).collect();
            indices
                .into_par_iter()
                .map(|sample_idx| {
                    let scales = sample_sobol_edge_scales(
                        uc.seed,
                        sample_idx,
                        edge_count,
                        uc.coefficient_cv,
                    );
                    eval_target_with_scales(ctx, target_chan, &scales)
                })
                .collect::<Result<Vec<f64>, AppError>>()?
        }
    };

    if samples.is_empty() {
        return Ok((0.0, 0.0, 0.0, 0.0));
    }
    let count_f = u32::try_from(samples.len()).map_or(1.0, f64::from);
    let mean = samples.iter().sum::<f64>() / count_f;
    samples.sort_by(f64::total_cmp);
    let p10 = QuantileWeights::for_len(samples.len(), 0.10)
        .eval(&samples)
        .unwrap_or(mean);
    let p50 = QuantileWeights::for_len(samples.len(), 0.50)
        .eval(&samples)
        .unwrap_or(mean);
    let p90 = QuantileWeights::for_len(samples.len(), 0.90)
        .eval(&samples)
        .unwrap_or(mean);
    Ok((mean, p10, p50, p90))
}

fn morris_unit_to_scale(u: f64, cv: f64) -> f64 {
    (1.0 + cv * (4.0 * u - 2.0)).max(0.0)
}

fn compute_morris_screening(
    ctx: &DrawEvalContext<'_>,
    target_chan: usize,
    active_edges: &[usize],
    uc: &UncertaintyConfig,
) -> Result<Vec<(f64, f64)>, AppError> {
    const DELTA: f64 = 2.0 / 3.0;
    let d = active_edges.len();
    let total_edges = ctx.system.edges.len();
    let r_trajectories =
        (usize::try_from(uc.samples).unwrap_or(100) / (d.saturating_add(1))).clamp(4, 16);

    let mut traj_specs: Vec<(Vec<f64>, Vec<usize>)> = Vec::with_capacity(r_trajectories);
    let mut rng = ChaCha8Rng::seed_from_u64(uc.seed ^ 0x9E37_79B9_7F4A_7C15);
    for _ in 0..r_trajectories {
        let mut base = Vec::with_capacity(d);
        for _ in 0..d {
            let level = rng.random_range(0_u8..4_u8);
            let u = f64::from(level) / 3.0;
            base.push(u);
        }
        let mut order: Vec<usize> = (0..d).collect();
        order.shuffle(&mut rng);
        traj_specs.push((base, order));
    }

    let traj_effects: Vec<Vec<f64>> = traj_specs
        .into_par_iter()
        .map(|(mut u_vec, order)| {
            let mut ee = vec![0.0_f64; d];
            let mut scales = vec![1.0_f64; total_edges];
            for (local_i, &ei) in active_edges.iter().enumerate() {
                if let (Some(slot), Some(&u_val)) = (scales.get_mut(ei), u_vec.get(local_i)) {
                    *slot = morris_unit_to_scale(u_val, uc.coefficient_cv);
                }
            }
            let mut prev_y = eval_target_with_scales(ctx, target_chan, &scales)?;

            for local_i in order {
                let Some(u_cur) = u_vec.get(local_i).copied() else {
                    continue;
                };
                let signed_delta = if u_cur + DELTA <= 1.0 + 1e-9 {
                    DELTA
                } else {
                    -DELTA
                };
                let u_next = (u_cur + signed_delta).clamp(0.0, 1.0);
                if let Some(slot) = u_vec.get_mut(local_i) {
                    *slot = u_next;
                }
                if let Some(&ei) = active_edges.get(local_i)
                    && let Some(slot) = scales.get_mut(ei)
                {
                    *slot = morris_unit_to_scale(u_next, uc.coefficient_cv);
                }
                let next_y = eval_target_with_scales(ctx, target_chan, &scales)?;
                if let Some(slot) = ee.get_mut(local_i) {
                    *slot = (next_y - prev_y) / signed_delta;
                }
                prev_y = next_y;
            }
            Ok(ee)
        })
        .collect::<Result<Vec<Vec<f64>>, AppError>>()?;

    let mut out = Vec::with_capacity(d);
    let r_f = u32::try_from(traj_effects.len()).map_or(1.0, f64::from);
    for local_i in 0..d {
        let vals: Vec<f64> = traj_effects
            .iter()
            .filter_map(|row| row.get(local_i).copied())
            .collect();
        let mu_star = vals.iter().map(|v| v.abs()).sum::<f64>() / r_f;
        let mean_ee = vals.iter().sum::<f64>() / r_f;
        let sigma = if vals.len() > 1 {
            let denom = u32::try_from(vals.len().saturating_sub(1)).map_or(1.0, f64::from);
            let var = vals
                .iter()
                .map(|v| {
                    let diff = v - mean_ee;
                    diff * diff
                })
                .sum::<f64>()
                / denom;
            var.sqrt()
        } else {
            0.0
        };
        out.push((mu_star, sigma));
    }
    Ok(out)
}

fn compute_saltelli_sobol(
    ctx: &DrawEvalContext<'_>,
    target_chan: usize,
    active_edges: &[usize],
    uc: &UncertaintyConfig,
) -> Result<Vec<(f64, f64)>, AppError> {
    let d = active_edges.len();
    let total_edges = ctx.system.edges.len();
    let n_base = (usize::try_from(uc.samples).unwrap_or(100) / 2).clamp(32, 128);

    let (mat_a, mat_b) = build_saltelli_matrices(uc, n_base, d);

    let f_a: Vec<f64> = mat_a
        .par_iter()
        .map(|row| {
            let scales = build_full_scales_from_active(total_edges, active_edges, row);
            eval_target_with_scales(ctx, target_chan, &scales)
        })
        .collect::<Result<Vec<f64>, AppError>>()?;

    let f_b: Vec<f64> = mat_b
        .par_iter()
        .map(|row| {
            let scales = build_full_scales_from_active(total_edges, active_edges, row);
            eval_target_with_scales(ctx, target_chan, &scales)
        })
        .collect::<Result<Vec<f64>, AppError>>()?;

    let total_var = combined_variance(&f_a, &f_b);
    if total_var <= 1e-18 {
        return Ok(vec![(0.0, 0.0); d]);
    }

    let n_f = u32::try_from(n_base).map_or(1.0, f64::from);

    let indices: Vec<usize> = (0..d).collect();
    let results: Vec<(f64, f64)> = indices
        .into_par_iter()
        .map(|dim_i| {
            let mut first_order_acc = 0.0_f64;
            let mut total_order_acc = 0.0_f64;
            for k in 0..n_base {
                let Some(row_a) = mat_a.get(k) else {
                    continue;
                };
                let Some(row_b) = mat_b.get(k) else {
                    continue;
                };
                let mut mixed_row = row_a.clone();
                if let (Some(slot), Some(&b_val)) = (mixed_row.get_mut(dim_i), row_b.get(dim_i)) {
                    *slot = b_val;
                }
                let scales = build_full_scales_from_active(total_edges, active_edges, &mixed_row);
                let val_mixed = eval_target_with_scales(ctx, target_chan, &scales)?;
                let val_a = f_a.get(k).copied().unwrap_or(0.0);
                let val_b = f_b.get(k).copied().unwrap_or(0.0);

                first_order_acc += val_b * (val_mixed - val_a);
                let diff_total = val_a - val_mixed;
                total_order_acc += diff_total * diff_total;
            }
            let s1 = (first_order_acc / (n_f * total_var)).clamp(0.0, 1.0);
            let st = (0.5 * total_order_acc / (n_f * total_var)).clamp(0.0, 1.0);
            Ok((s1, st))
        })
        .collect::<Result<Vec<(f64, f64)>, AppError>>()?;

    Ok(results)
}

fn build_saltelli_matrices(
    uc: &UncertaintyConfig,
    n_base: usize,
    d: usize,
) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let mut mat_a = Vec::with_capacity(n_base);
    let mut mat_b = Vec::with_capacity(n_base);

    match uc.sampler_kind {
        MonteCarloSamplerKind::SobolQmc => {
            let total_dim = d.saturating_mul(2);
            for k in 0..n_base {
                let idx_u32 = u32::try_from(k).unwrap_or(u32::MAX);
                let u_all = sample_sobol_unit_vector(uc.seed, idx_u32, total_dim);
                let mut row_a = Vec::with_capacity(d);
                let mut row_b = Vec::with_capacity(d);
                for j in 0..d {
                    let ua = u_all.get(j).copied().unwrap_or(0.5);
                    let ub = u_all.get(d.saturating_add(j)).copied().unwrap_or(0.5);
                    row_a.push((1.0 + uc.coefficient_cv * inv_normal_cdf(ua)).max(0.0));
                    row_b.push((1.0 + uc.coefficient_cv * inv_normal_cdf(ub)).max(0.0));
                }
                mat_a.push(row_a);
                mat_b.push(row_b);
            }
        }
        MonteCarloSamplerKind::PseudoRandom => {
            let mut rng = ChaCha8Rng::seed_from_u64(uc.seed ^ 0xA5A5_5A5A_1234_5678);
            for _ in 0..n_base {
                let seed_a: u64 = rng.random();
                let seed_b: u64 = rng.random();
                mat_a.push(sample_edge_scales(seed_a, d, uc.coefficient_cv));
                mat_b.push(sample_edge_scales(seed_b, d, uc.coefficient_cv));
            }
        }
    }

    (mat_a, mat_b)
}

fn build_full_scales_from_active(
    total_edges: usize,
    active_edges: &[usize],
    active_scales: &[f64],
) -> Vec<f64> {
    let mut scales = vec![1.0_f64; total_edges];
    for (&ei, &val) in active_edges.iter().zip(active_scales.iter()) {
        if let Some(slot) = scales.get_mut(ei) {
            *slot = val;
        }
    }
    scales
}

fn combined_variance(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().saturating_add(b.len());
    if n <= 1 {
        return 0.0;
    }
    let n_f = u32::try_from(n).map_or(1.0, f64::from);
    let mean = (a.iter().sum::<f64>() + b.iter().sum::<f64>()) / n_f;
    let sum_sq: f64 = a
        .iter()
        .chain(b.iter())
        .map(|&v| {
            let d = v - mean;
            d * d
        })
        .sum();
    sum_sq / n_f
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::enums::InterventionMode;
    use crate::sim::{PropagationRule, PropagationSpec, SimLink, SimNode, SimParams};
    use crate::topology::AxSimAction;

    fn make_test_node(id: Uuid, key: &str, val: f64) -> SimNode {
        SimNode {
            id,
            type_name: String::from("Node"),
            node_key: String::from(key),
            title: String::from(key),
            metrics: BTreeMap::from([(String::from("v"), val)]),
            properties: serde_json::Map::new(),
            geo: None,
            geo_shape: None,
            row_version: 1,
        }
    }

    #[test]
    fn sensitivity_ranks_strong_edge_above_weak_edge() -> Result<(), AppError> {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let t = Uuid::new_v4();
        let graph = SimGraph {
            nodes: vec![
                make_test_node(a, "A", 100.0),
                make_test_node(b, "B", 100.0),
                make_test_node(t, "T", 100.0),
            ],
            links: vec![
                SimLink {
                    id: Uuid::new_v4(),
                    link_type: String::from("STRONG_LINK"),
                    src_node_id: a,
                    dst_node_id: t,
                    weight: 0.85,
                },
                SimLink {
                    id: Uuid::new_v4(),
                    link_type: String::from("WEAK_LINK"),
                    src_node_id: b,
                    dst_node_id: t,
                    weight: 0.05,
                },
            ],
            edge_specs: BTreeMap::from([
                (
                    String::from("STRONG_LINK"),
                    PropagationSpec {
                        rules: vec![PropagationRule {
                            src_metric: String::from("v"),
                            dst_metric: String::from("v"),
                            mode: InterventionMode::Ratio,
                            coefficient: Some(0.85),
                            lag_steps: 0,
                        }],
                        ..PropagationSpec::default()
                    },
                ),
                (
                    String::from("WEAK_LINK"),
                    PropagationSpec {
                        rules: vec![PropagationRule {
                            src_metric: String::from("v"),
                            dst_metric: String::from("v"),
                            mode: InterventionMode::Ratio,
                            coefficient: Some(0.05),
                            lag_steps: 0,
                        }],
                        ..PropagationSpec::default()
                    },
                ),
            ]),
        };

        let req = SensitivityAnalysisRequest {
            target_node_id: t,
            target_metric: String::from("v"),
            actions: vec![
                AxSimAction {
                    target_node_id: a,
                    metric_key: String::from("v"),
                    mode: Some(InterventionMode::Ratio),
                    value: Some(0.5),
                    delta_ratio: None,
                    at_step: 0,
                },
                AxSimAction {
                    target_node_id: b,
                    metric_key: String::from("v"),
                    mode: Some(InterventionMode::Ratio),
                    value: Some(0.5),
                    delta_ratio: None,
                    at_step: 0,
                },
            ],
            params: SimParams {
                uncertainty: Some(UncertaintyConfig {
                    samples: 128,
                    coefficient_cv: 0.25,
                    seed: 42,
                    sampler_kind: MonteCarloSamplerKind::SobolQmc,
                }),
                ..SimParams::default()
            },
            top_k: 5,
        };

        let resp = analyze_sensitivity(&graph, &req)?;
        assert_eq!(resp.rankings.len(), 2);
        let first = resp
            .rankings
            .first()
            .ok_or(AppError::Config(String::from("missing rank 0")))?;
        assert_eq!(first.link_type, "STRONG_LINK");
        assert!(first.sobol_st > 0.5);
        assert!(first.morris_mu_star > 0.0);
        Ok(())
    }
}

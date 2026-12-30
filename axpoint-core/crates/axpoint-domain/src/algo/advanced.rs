//! Modularity-optimizing `Louvain` community detection, exact Brandes shortest-path
//! betweenness centrality, and iterative `k`-core decomposition (`02-STEP42` §42.0).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use petgraph::Direction;
use petgraph::visit::EdgeRef as _;

use super::{
    IndexedNodes, NodeAlgoOutput, WeightedDiGraph, parse_optional_bool, parse_optional_f64,
    parse_optional_usize, sort_by_community_size_desc, sort_by_score_desc, usize_to_f64,
    usize_to_i64,
};
use crate::AppError;

/// Parameters for [`louvain_communities`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LouvainParams {
    /// Modularity resolution parameter `gamma > 0.0` (defaults to `1.0`).
    pub resolution: f64,
    /// Maximum local-moving passes in `1..=200` (defaults to `25`).
    pub max_passes: usize,
}

impl Default for LouvainParams {
    fn default() -> Self {
        Self {
            resolution: 1.0,
            max_passes: 25,
        }
    }
}

impl LouvainParams {
    /// Parses optional `resolution` and `max_passes` fields from a JSON object map.
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] if parameters are out of valid bounds.
    pub fn from_json_map(
        map: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Result<Self, AppError> {
        let resolution = parse_optional_f64(map, "resolution")?.unwrap_or(1.0);
        if !(resolution > 0.0 && resolution <= 100.0 && resolution.is_finite()) {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "params.resolution must be finite in (0.0, 100.0]",
            ));
        }
        let max_passes = parse_optional_usize(map, "max_passes")?.unwrap_or(25);
        if !(1..=200).contains(&max_passes) {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "params.max_passes must be in 1..=200",
            ));
        }
        Ok(Self {
            resolution,
            max_passes,
        })
    }
}

/// Parameters for [`betweenness_centrality`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BetweennessParams {
    /// Whether shortest paths respect edge orientation (defaults to `true`).
    pub directed: bool,
    /// Whether raw pair dependency scores are normalized to `[0.0, 1.0]` (defaults to `true`).
    pub normalized: bool,
}

impl Default for BetweennessParams {
    fn default() -> Self {
        Self {
            directed: true,
            normalized: true,
        }
    }
}

impl BetweennessParams {
    /// Parses optional `directed` and `normalized` flags from a JSON object map.
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] if flags are not booleans.
    pub fn from_json_map(
        map: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Result<Self, AppError> {
        let directed = parse_optional_bool(map, "directed")?.unwrap_or(true);
        let normalized = parse_optional_bool(map, "normalized")?.unwrap_or(true);
        Ok(Self {
            directed,
            normalized,
        })
    }
}

fn build_symmetric_weighted_adj(
    graph: &WeightedDiGraph,
    indexed: &IndexedNodes,
) -> (Vec<BTreeMap<usize, f64>>, Vec<f64>, f64) {
    let n = indexed.nodes.len();
    let mut adj: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); n];
    let mut node_weight = vec![0.0_f64; n];
    let mut total_two_m = 0.0_f64;

    for (u_rank, &(_, u_idx)) in indexed.nodes.iter().enumerate() {
        for edge in graph.edges_directed(u_idx, Direction::Outgoing) {
            let w = (*edge.weight()).max(0.0);
            if w <= 0.0 || !w.is_finite() {
                continue;
            }
            let Some(&v_rank) = indexed.rank_by_idx.get(&edge.target()) else {
                continue;
            };
            if u_rank == v_rank {
                continue;
            }
            if let Some(u_map) = adj.get_mut(u_rank) {
                let entry = u_map.entry(v_rank).or_insert(0.0);
                *entry += w;
            }
            if let Some(v_map) = adj.get_mut(v_rank) {
                let entry = v_map.entry(u_rank).or_insert(0.0);
                *entry += w;
            }
            if let Some(ku) = node_weight.get_mut(u_rank) {
                *ku += w;
            }
            if let Some(kv) = node_weight.get_mut(v_rank) {
                *kv += w;
            }
            total_two_m += 2.0 * w;
        }
    }

    (adj, node_weight, total_two_m)
}

fn run_louvain_local_moving(
    adj: &[BTreeMap<usize, f64>],
    node_weight: &[f64],
    total_two_m: f64,
    params: LouvainParams,
) -> Vec<usize> {
    let n = node_weight.len();
    let mut comm_of: Vec<usize> = (0..n).collect();
    let mut comm_tot: Vec<f64> = node_weight.to_vec();

    if total_two_m <= 0.0 {
        return comm_of;
    }

    for _ in 0..params.max_passes {
        let mut moved_any = false;
        for i in 0..n {
            let ki = node_weight.get(i).copied().unwrap_or(0.0);
            if ki <= 0.0 {
                continue;
            }
            let old_c = comm_of.get(i).copied().unwrap_or(i);
            if let Some(slot) = comm_tot.get_mut(old_c) {
                *slot = (*slot - ki).max(0.0);
            }

            let mut weight_to_comm: BTreeMap<usize, f64> = BTreeMap::new();
            weight_to_comm.insert(old_c, 0.0);
            if let Some(neighbors) = adj.get(i) {
                for (&nbr, &w) in neighbors {
                    let c_nbr = comm_of.get(nbr).copied().unwrap_or(nbr);
                    let entry = weight_to_comm.entry(c_nbr).or_insert(0.0);
                    *entry += w;
                }
            }

            let base_k_in = weight_to_comm.get(&old_c).copied().unwrap_or(0.0);
            let base_tot = comm_tot.get(old_c).copied().unwrap_or(0.0);
            let base_gain = base_k_in - params.resolution * base_tot * ki / total_two_m;

            let mut best_c = old_c;
            let mut best_gain = base_gain;

            for (&cand_c, &k_in) in &weight_to_comm {
                let sigma_tot = comm_tot.get(cand_c).copied().unwrap_or(0.0);
                let gain = k_in - params.resolution * sigma_tot * ki / total_two_m;
                if gain > best_gain + 1e-12
                    || ((gain - best_gain).abs() <= 1e-12 && cand_c < best_c)
                {
                    best_gain = gain;
                    best_c = cand_c;
                }
            }

            if let Some(slot) = comm_tot.get_mut(best_c) {
                *slot += ki;
            }
            if best_c != old_c {
                if let Some(c_slot) = comm_of.get_mut(i) {
                    *c_slot = best_c;
                }
                moved_any = true;
            }
        }
        if !moved_any {
            break;
        }
    }

    comm_of
}

/// Runs deterministic modularity-optimizing `Louvain` community detection on `graph`.
///
/// # Errors
/// Returns [`AppError::BadRequest`] if node counts exceed numeric conversion bounds.
pub fn louvain_communities(
    graph: &WeightedDiGraph,
    params: LouvainParams,
) -> Result<Vec<NodeAlgoOutput>, AppError> {
    let indexed = IndexedNodes::from_graph(graph);
    let n = indexed.nodes.len();
    if n == 0 {
        return Ok(Vec::new());
    }

    let (adj, node_weight, total_two_m) = build_symmetric_weighted_adj(graph, &indexed);
    let comm_of = run_louvain_local_moving(&adj, &node_weight, total_two_m, params);

    // Canonicalize community IDs by ascending minimum member rank (0, 1, 2, ...).
    let mut canonical_id: BTreeMap<usize, i64> = BTreeMap::new();
    let mut next_comm: usize = 0;
    let mut outputs = Vec::with_capacity(n);

    for (rank, &(node_id, _)) in indexed.nodes.iter().enumerate() {
        let raw_c = comm_of.get(rank).copied().unwrap_or(rank);
        let cid = if let Some(&existing) = canonical_id.get(&raw_c) {
            existing
        } else {
            let assigned = usize_to_i64(next_comm)?;
            next_comm = next_comm.saturating_add(1);
            canonical_id.insert(raw_c, assigned);
            assigned
        };
        let ki = node_weight.get(rank).copied().unwrap_or(0.0);
        let norm_score = if total_two_m > 0.0 {
            ki / total_two_m
        } else {
            0.0
        };
        outputs.push(NodeAlgoOutput {
            node_id,
            score: Some(norm_score),
            community: Some(cid),
        });
    }

    sort_by_community_size_desc(&mut outputs);
    Ok(outputs)
}

fn accumulate_brandes_source(s: usize, adj: &[Vec<usize>], cb: &mut [f64]) {
    let n = adj.len();
    let mut stack: Vec<usize> = Vec::with_capacity(n);
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut sigma = vec![0.0_f64; n];
    let mut dist: Vec<i64> = vec![-1; n];

    if let Some(s_sig) = sigma.get_mut(s) {
        *s_sig = 1.0;
    }
    if let Some(s_dist) = dist.get_mut(s) {
        *s_dist = 0;
    }

    let mut queue: VecDeque<usize> = VecDeque::new();
    queue.push_back(s);

    while let Some(v) = queue.pop_front() {
        stack.push(v);
        let dv = dist.get(v).copied().unwrap_or(0);
        let sv = sigma.get(v).copied().unwrap_or(0.0);
        if let Some(neighbors) = adj.get(v) {
            for &w in neighbors {
                let dw = dist.get(w).copied().unwrap_or(-1);
                if dw < 0 {
                    queue.push_back(w);
                    if let Some(w_dist) = dist.get_mut(w) {
                        *w_dist = dv.saturating_add(1);
                    }
                }
                if dist.get(w).copied().unwrap_or(-1) == dv.saturating_add(1) {
                    if let Some(w_sig) = sigma.get_mut(w) {
                        *w_sig += sv;
                    }
                    if let Some(w_preds) = preds.get_mut(w) {
                        w_preds.push(v);
                    }
                }
            }
        }
    }

    let mut delta = vec![0.0_f64; n];
    while let Some(w) = stack.pop() {
        let sw = sigma.get(w).copied().unwrap_or(0.0);
        let dw_delta = delta.get(w).copied().unwrap_or(0.0);
        if sw > 0.0
            && let Some(w_preds) = preds.get(w)
        {
            for &v in w_preds {
                let sv = sigma.get(v).copied().unwrap_or(0.0);
                if let Some(v_delta) = delta.get_mut(v) {
                    *v_delta += (sv / sw) * (1.0 + dw_delta);
                }
            }
        }
        if w != s
            && let Some(cb_slot) = cb.get_mut(w)
        {
            *cb_slot += dw_delta;
        }
    }
}

/// Computes exact Brandes unweighted shortest-path betweenness centrality on `graph`.
///
/// # Errors
/// Returns [`AppError::BadRequest`] if node counts exceed numeric conversion bounds.
pub fn betweenness_centrality(
    graph: &WeightedDiGraph,
    params: BetweennessParams,
) -> Result<Vec<NodeAlgoOutput>, AppError> {
    let indexed = IndexedNodes::from_graph(graph);
    let n = indexed.nodes.len();
    if n == 0 {
        return Ok(Vec::new());
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (u_rank, &(_, u_idx)) in indexed.nodes.iter().enumerate() {
        let mut nbr_set = BTreeSet::new();
        for edge in graph.edges_directed(u_idx, Direction::Outgoing) {
            if let Some(&v_rank) = indexed.rank_by_idx.get(&edge.target())
                && v_rank != u_rank
            {
                nbr_set.insert(v_rank);
            }
        }
        if !params.directed {
            for edge in graph.edges_directed(u_idx, Direction::Incoming) {
                if let Some(&v_rank) = indexed.rank_by_idx.get(&edge.source())
                    && v_rank != u_rank
                {
                    nbr_set.insert(v_rank);
                }
            }
        }
        if let Some(slot) = adj.get_mut(u_rank) {
            slot.extend(nbr_set);
        }
    }

    let mut cb = vec![0.0_f64; n];
    for s in 0..n {
        accumulate_brandes_source(s, &adj, &mut cb);
    }

    let scale = if params.directed { 1.0 } else { 0.5 };
    let norm_factor = if params.normalized && n > 2 {
        let n_f = usize_to_f64(n)?;
        let denom = if params.directed {
            (n_f - 1.0) * (n_f - 2.0)
        } else {
            (n_f - 1.0) * (n_f - 2.0) / 2.0
        };
        if denom > 0.0 { 1.0 / denom } else { 1.0 }
    } else {
        1.0
    };

    let mut outputs = Vec::with_capacity(n);
    for (rank, &(node_id, _)) in indexed.nodes.iter().enumerate() {
        let raw = cb.get(rank).copied().unwrap_or(0.0) * scale * norm_factor;
        outputs.push(NodeAlgoOutput {
            node_id,
            score: Some(raw),
            community: None,
        });
    }

    sort_by_score_desc(&mut outputs);
    Ok(outputs)
}

/// Computes iterative undirected `k`-core degeneracy coreness for every vertex in `graph`.
///
/// # Errors
/// Returns [`AppError::BadRequest`] if node counts exceed numeric conversion bounds.
pub fn kcore_decomposition(graph: &WeightedDiGraph) -> Result<Vec<NodeAlgoOutput>, AppError> {
    let indexed = IndexedNodes::from_graph(graph);
    let n = indexed.nodes.len();
    if n == 0 {
        return Ok(Vec::new());
    }

    let mut adj: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    for (u_rank, &(_, u_idx)) in indexed.nodes.iter().enumerate() {
        for edge in graph.edges_directed(u_idx, Direction::Outgoing) {
            if let Some(&v_rank) = indexed.rank_by_idx.get(&edge.target())
                && u_rank != v_rank
            {
                if let Some(u_set) = adj.get_mut(u_rank) {
                    u_set.insert(v_rank);
                }
                if let Some(v_set) = adj.get_mut(v_rank) {
                    v_set.insert(u_rank);
                }
            }
        }
    }

    let mut deg: Vec<usize> = adj.iter().map(BTreeSet::len).collect();
    let mut removed = vec![false; n];
    let mut core = vec![0_usize; n];
    let mut active_set: BTreeSet<(usize, usize)> = deg
        .iter()
        .copied()
        .enumerate()
        .map(|(idx, d)| (d, idx))
        .collect();

    while let Some(&(cur_d, u)) = active_set.iter().next() {
        active_set.remove(&(cur_d, u));
        if removed.get(u).copied().unwrap_or(true) {
            continue;
        }
        if let Some(r_slot) = removed.get_mut(u) {
            *r_slot = true;
        }
        if let Some(c_slot) = core.get_mut(u) {
            *c_slot = cur_d;
        }
        let neighbors: Vec<usize> = adj.get(u).map_or_default(|s| s.iter().copied().collect());
        for v in neighbors {
            if removed.get(v).copied().unwrap_or(true) {
                continue;
            }
            let dv = deg.get(v).copied().unwrap_or(0);
            if dv > cur_d {
                active_set.remove(&(dv, v));
                let new_d = dv.saturating_sub(1);
                if let Some(d_slot) = deg.get_mut(v) {
                    *d_slot = new_d;
                }
                active_set.insert((new_d, v));
            }
        }
    }

    let mut outputs = Vec::with_capacity(n);
    for (rank, &(node_id, _)) in indexed.nodes.iter().enumerate() {
        let k = core.get(rank).copied().unwrap_or(0);
        let core_score = usize_to_f64(k)?;
        let core_level = usize_to_i64(k)?;
        outputs.push(NodeAlgoOutput {
            node_id,
            score: Some(core_score),
            community: Some(core_level),
        });
    }

    sort_by_score_desc(&mut outputs);
    Ok(outputs)
}

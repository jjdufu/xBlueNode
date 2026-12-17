//! Deterministic power-iteration Personalized `PageRank` (`HippoRAG 2`) over weighted directed
//! graphs and bipartite `hg_entities <-> hg_paras` hypergraphs (`03-STEP49` §49.0).

use std::collections::{BTreeMap, BTreeSet};

use petgraph::Direction;
use petgraph::visit::EdgeRef as _;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    AlgoEdge, IndexedNodes, NodeAlgoOutput, WeightedDiGraph, build_weighted_digraph,
    sort_by_score_desc, usize_to_f64,
};
use crate::AppError;

/// Default damping factor (`alpha = 0.85`) for Personalized `PageRank`.
pub const DEFAULT_PPR_DAMPING: f64 = 0.85;

/// Default L1 residual convergence tolerance (`1e-9`) for Personalized `PageRank`.
pub const DEFAULT_PPR_TOL: f64 = 1e-9;

/// Hard upper bound on Personalized `PageRank` power-iteration steps.
pub const MAX_PPR_ITER: usize = 500;

/// Configuration parameters for deterministic Personalized `PageRank`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonalizedPageRankParams {
    /// Damping factor strictly inside `(0.0, 1.0)` (default `0.85`).
    pub damping: f64,
    /// Maximum power-iteration rounds in `1..=500` (default `200`).
    pub max_iter: usize,
    /// L1 residual convergence threshold `> 0.0` (default `1e-9`).
    pub tol: f64,
    /// Non-negative restart seed weights keyed by node [`Uuid`] (normalized automatically).
    #[serde(default)]
    pub seed_weights: BTreeMap<Uuid, f64>,
}

impl Default for PersonalizedPageRankParams {
    fn default() -> Self {
        Self {
            damping: DEFAULT_PPR_DAMPING,
            max_iter: 200,
            tol: DEFAULT_PPR_TOL,
            seed_weights: BTreeMap::new(),
        }
    }
}

impl PersonalizedPageRankParams {
    /// Validates `damping`, `max_iter`, `tol`, and `seed_weights` invariants.
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] (`INVALID_ARGUMENT`) if any hyperparameter is non-finite or
    /// out of bounds, or if any seed weight is negative or non-finite.
    pub fn validate(&self) -> Result<(), AppError> {
        if !self.damping.is_finite() || self.damping <= 0.0 || self.damping >= 1.0 {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!("damping must be in (0.0, 1.0), got {}", self.damping),
            ));
        }
        if self.max_iter == 0 || self.max_iter > MAX_PPR_ITER {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!(
                    "max_iter must be in 1..={MAX_PPR_ITER}, got {}",
                    self.max_iter
                ),
            ));
        }
        if !self.tol.is_finite() || self.tol <= 0.0 {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!("tol must be finite and > 0.0, got {}", self.tol),
            ));
        }
        for (&node_id, &w) in &self.seed_weights {
            if !w.is_finite() || w < 0.0 {
                return Err(AppError::bad(
                    "INVALID_ARGUMENT",
                    format!("seed_weights[{node_id}] must be finite and >= 0.0, got {w}"),
                ));
            }
        }
        Ok(())
    }
}

fn build_normalized_teleport(
    indexed: &IndexedNodes,
    seed_weights: &BTreeMap<Uuid, f64>,
    n: usize,
    n_f64: f64,
) -> Vec<f64> {
    let mut teleport = vec![0.0_f64; n];
    let mut seed_sum = 0.0_f64;
    for (&node_id, &raw_w) in seed_weights {
        if raw_w > 0.0
            && raw_w.is_finite()
            && let Some(&rank) = indexed.rank_by_uuid.get(&node_id)
            && let Some(slot) = teleport.get_mut(rank)
        {
            *slot += raw_w;
            seed_sum += raw_w;
        }
    }

    if seed_sum > 0.0 && seed_sum.is_finite() {
        for val in &mut teleport {
            *val /= seed_sum;
        }
    } else {
        let uniform = 1.0 / n_f64;
        teleport.fill(uniform);
    }
    teleport
}

fn build_outgoing_transitions(
    graph: &WeightedDiGraph,
    indexed: &IndexedNodes,
) -> Vec<Vec<(usize, f64)>> {
    let mut outgoing = Vec::with_capacity(indexed.nodes.len());
    for &(_, node_idx) in &indexed.nodes {
        let mut by_target: BTreeMap<usize, f64> = BTreeMap::new();
        let mut positive_sum = 0.0_f64;

        for edge in graph.edges_directed(node_idx, Direction::Outgoing) {
            let w = *edge.weight();
            if w.is_finite()
                && w > 0.0
                && let Some(&dst_rank) = indexed.rank_by_idx.get(&edge.target())
            {
                let entry = by_target.entry(dst_rank).or_insert(0.0);
                *entry += w;
                positive_sum += w;
            }
        }

        if positive_sum > 0.0 && positive_sum.is_finite() {
            let normalized = by_target
                .into_iter()
                .map(|(dst_rank, w)| (dst_rank, w / positive_sum))
                .collect();
            outgoing.push(normalized);
        } else {
            outgoing.push(Vec::new());
        }
    }
    outgoing
}

/// Computes deterministic Personalized `PageRank` (`PPR`) via power iteration over `graph`.
///
/// Nodes are sorted deterministically by ascending [`Uuid`]. Outgoing edge weights are normalized
/// per source node, and dangling nodes redistribute their probability mass according to the
/// normalized personalization vector `seed_weights` (falling back to uniform when `seed_weights`
/// has zero positive overlap with `graph`).
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`INVALID_ARGUMENT` or `LIMIT_OUT_OF_RANGE`) if `params` fails
/// validation or the graph node count exceeds `u32::MAX`.
pub fn personalized_pagerank(
    graph: &WeightedDiGraph,
    params: &PersonalizedPageRankParams,
) -> Result<Vec<NodeAlgoOutput>, AppError> {
    params.validate()?;

    let indexed = IndexedNodes::from_graph(graph);
    let n = indexed.nodes.len();
    if n == 0 {
        return Ok(Vec::new());
    }

    let n_f64 = usize_to_f64(n)?;
    let teleport = build_normalized_teleport(&indexed, &params.seed_weights, n, n_f64);
    let outgoing = build_outgoing_transitions(graph, &indexed);
    let mut rank = teleport.clone();

    for _ in 0..params.max_iter {
        let dangling_mass: f64 = rank
            .iter()
            .zip(&outgoing)
            .filter_map(|(&r, trans)| if trans.is_empty() { Some(r) } else { None })
            .sum();

        let teleport_scale = (1.0 - params.damping) + params.damping * dangling_mass;
        let mut next_rank: Vec<f64> = teleport.iter().map(|&t| teleport_scale * t).collect();

        for (&r_u, trans) in rank.iter().zip(&outgoing) {
            let scaled = params.damping * r_u;
            for &(dst_rank, prob) in trans {
                if let Some(slot) = next_rank.get_mut(dst_rank) {
                    *slot += scaled * prob;
                }
            }
        }

        let sum_next: f64 = next_rank.iter().copied().sum();
        if sum_next > 0.0 && sum_next.is_finite() {
            for val in &mut next_rank {
                *val /= sum_next;
            }
        }

        let l1_residual: f64 = next_rank
            .iter()
            .zip(&rank)
            .map(|(&next_v, &prev_v)| (next_v - prev_v).abs())
            .sum();

        rank = next_rank;
        if l1_residual < params.tol {
            break;
        }
    }

    let mut outputs = Vec::with_capacity(n);
    for (&(node_id, _), &score) in indexed.nodes.iter().zip(&rank) {
        outputs.push(NodeAlgoOutput {
            node_id,
            score: Some(score),
            community: None,
        });
    }
    sort_by_score_desc(&mut outputs);
    Ok(outputs)
}

/// Runs `HippoRAG 2` Personalized `PageRank` over an induced bipartite `hg_entities <-> hg_paras`
/// subgraph (with optional `RELATES` entity-to-entity edges) and returns ranked paragraph outputs.
///
/// `mentions` holds `(para_id, entity_id, weight)` edges; `entity_relations` holds
/// `(src_entity_id, dst_entity_id, weight)` edges. Both edge sets are expanded bidirectionally
/// so probability mass diffuses from seeded `hg_entities` through multi-hop entity bridges
/// into connected `hg_paras`.
///
/// # Errors
/// Returns [`AppError::BadRequest`] if `params` validation fails or node count overflows `u32`.
pub fn hipporag_bipartite_ppr(
    entity_ids: &[Uuid],
    para_ids: &[Uuid],
    mentions: &[(Uuid, Uuid, f64)],
    entity_relations: &[(Uuid, Uuid, f64)],
    params: &PersonalizedPageRankParams,
) -> Result<Vec<NodeAlgoOutput>, AppError> {
    if para_ids.is_empty() {
        return Ok(Vec::new());
    }

    let para_set: BTreeSet<Uuid> = para_ids.iter().copied().collect();
    let mut all_nodes: BTreeSet<Uuid> = entity_ids.iter().copied().collect();
    all_nodes.extend(para_ids.iter().copied());
    for &(p_id, e_id, _) in mentions {
        all_nodes.insert(p_id);
        all_nodes.insert(e_id);
    }
    for &(u, v, _) in entity_relations {
        all_nodes.insert(u);
        all_nodes.insert(v);
    }

    let nodes_vec: Vec<Uuid> = all_nodes.into_iter().collect();
    let mut edges = Vec::with_capacity(
        mentions
            .len()
            .saturating_mul(2)
            .saturating_add(entity_relations.len().saturating_mul(2)),
    );
    for &(p_id, e_id, w) in mentions {
        if w.is_finite() && w > 0.0 {
            edges.push(AlgoEdge {
                src: p_id,
                dst: e_id,
                weight: w,
            });
            edges.push(AlgoEdge {
                src: e_id,
                dst: p_id,
                weight: w,
            });
        }
    }
    for &(u, v, w) in entity_relations {
        if w.is_finite() && w > 0.0 {
            edges.push(AlgoEdge {
                src: u,
                dst: v,
                weight: w,
            });
            edges.push(AlgoEdge {
                src: v,
                dst: u,
                weight: w,
            });
        }
    }

    let graph = build_weighted_digraph(&nodes_vec, &edges);
    let all_ranked = personalized_pagerank(&graph, params)?;
    let mut para_outputs: Vec<NodeAlgoOutput> = all_ranked
        .into_iter()
        .filter(|o| para_set.contains(&o.node_id))
        .collect();
    sort_by_score_desc(&mut para_outputs);
    Ok(para_outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn ppr_converges_with_personalization_bias_and_normalized_seeds() -> Result<(), AppError> {
        // Two symmetric 2-node components: (1 <-> 2) and (3 <-> 4), plus weak cross link 2 -> 3.
        let nodes = vec![id(4), id(2), id(1), id(3)];
        let edges = vec![
            AlgoEdge {
                src: id(1),
                dst: id(2),
                weight: 1.0,
            },
            AlgoEdge {
                src: id(2),
                dst: id(1),
                weight: 1.0,
            },
            AlgoEdge {
                src: id(3),
                dst: id(4),
                weight: 1.0,
            },
            AlgoEdge {
                src: id(4),
                dst: id(3),
                weight: 1.0,
            },
            AlgoEdge {
                src: id(2),
                dst: id(3),
                weight: 0.05,
            },
        ];
        let graph = build_weighted_digraph(&nodes, &edges);

        // Unnormalized seed_weights (10.0 on node 1) must normalize cleanly to 1.0.
        let params = PersonalizedPageRankParams {
            seed_weights: BTreeMap::from([(id(1), 10.0)]),
            ..PersonalizedPageRankParams::default()
        };
        let out = personalized_pagerank(&graph, &params)?;
        let total: f64 = out.iter().filter_map(|o| o.score).sum();
        assert!((total - 1.0).abs() < 1e-9);

        let by_id: BTreeMap<Uuid, f64> = out
            .iter()
            .filter_map(|o| o.score.map(|s| (o.node_id, s)))
            .collect();
        let s1 = by_id.get(&id(1)).copied().unwrap_or(0.0);
        let s2 = by_id.get(&id(2)).copied().unwrap_or(0.0);
        let s3 = by_id.get(&id(3)).copied().unwrap_or(0.0);
        assert!(s1 > s2);
        assert!(s2 > s3);
        Ok(())
    }

    #[test]
    fn ppr_tie_breaking_is_deterministic_across_node_insertion_orders() -> Result<(), AppError> {
        let edges = vec![
            AlgoEdge {
                src: id(10),
                dst: id(20),
                weight: 1.0,
            },
            AlgoEdge {
                src: id(10),
                dst: id(30),
                weight: 1.0,
            },
            AlgoEdge {
                src: id(20),
                dst: id(10),
                weight: 1.0,
            },
            AlgoEdge {
                src: id(30),
                dst: id(10),
                weight: 1.0,
            },
        ];
        let g_asc = build_weighted_digraph(&[id(10), id(20), id(30)], &edges);
        let g_desc = build_weighted_digraph(&[id(30), id(20), id(10)], &edges);
        let params = PersonalizedPageRankParams {
            seed_weights: BTreeMap::from([(id(10), 1.0)]),
            ..PersonalizedPageRankParams::default()
        };
        let out_a = personalized_pagerank(&g_asc, &params)?;
        let out_b = personalized_pagerank(&g_desc, &params)?;
        assert_eq!(out_a, out_b);
        // Nodes 20 and 30 tie in score; ascending Uuid places 20 before 30.
        assert_eq!(out_a.get(1).map(|o| o.node_id), Some(id(20)));
        assert_eq!(out_a.get(2).map(|o| o.node_id), Some(id(30)));
        Ok(())
    }

    #[test]
    fn ppr_respects_edge_weights_and_bipartite_multihop_recall() -> Result<(), AppError> {
        let e1 = id(101);
        let e2 = id(102);
        let e3 = id(103);
        let p_near = id(201);
        let p_bridge_high = id(202);
        let p_bridge_low = id(203);

        let mentions = vec![
            (p_near, e1, 1.0),
            (p_bridge_high, e2, 5.0),
            (p_bridge_low, e3, 1.0),
        ];
        let relations = vec![(e1, e2, 4.0), (e1, e3, 0.2)];
        let params = PersonalizedPageRankParams {
            seed_weights: BTreeMap::from([(e1, 1.0)]),
            ..PersonalizedPageRankParams::default()
        };
        let ranked = hipporag_bipartite_ppr(
            &[e1, e2, e3],
            &[p_near, p_bridge_high, p_bridge_low],
            &mentions,
            &relations,
            &params,
        )?;
        assert_eq!(ranked.len(), 3);
        let scores: BTreeMap<Uuid, f64> = ranked
            .iter()
            .filter_map(|o| o.score.map(|s| (o.node_id, s)))
            .collect();
        let s_high = scores.get(&p_bridge_high).copied().unwrap_or(0.0);
        let s_low = scores.get(&p_bridge_low).copied().unwrap_or(0.0);
        assert!(s_high > s_low);
        Ok(())
    }
}

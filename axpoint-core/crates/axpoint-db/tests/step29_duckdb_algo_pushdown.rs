//! Integration tests for `07-STEP29` §29.3 (`> 500,000` edge `DuckDB` graph algorithm pushdown).

use std::time::Instant;

use axpoint_db::graph_algo_duckdb::{PETGRAPH_MAX_EDGES, execute_duckdb_pushdown};
use axpoint_domain::AppError;
use axpoint_domain::enums::GraphAlgo;
use uuid::Uuid;

type SyntheticGraph = (Vec<(Uuid, String)>, Vec<(Uuid, Uuid, f64)>);

fn build_550k_two_cluster_graph() -> SyntheticGraph {
    // Two disjoint dense clusters of 2,000 nodes each (4,000 nodes total, 550,000 directed edges).
    let cluster_size: usize = 2_000;
    let total_nodes = cluster_size.saturating_mul(2);
    let mut nodes = Vec::with_capacity(total_nodes);
    for idx in 0..total_nodes {
        let uid = Uuid::from_u128(u128::try_from(idx.saturating_add(1)).unwrap_or(1));
        nodes.push((uid, format!("Node-{idx}")));
    }

    // 275,000 edges inside cluster A (0..2000) + 275,000 edges inside cluster B (2000..4000) = 550,000 edges.
    let edges_per_cluster: usize = 275_000;
    let mut edges = Vec::with_capacity(edges_per_cluster.saturating_mul(2));

    for base in [0_usize, cluster_size] {
        let mut emitted = 0_usize;
        for step in 1..cluster_size {
            if emitted >= edges_per_cluster {
                break;
            }
            for offset in 0..cluster_size {
                if emitted >= edges_per_cluster {
                    break;
                }
                let u_idx = base.saturating_add(offset);
                let v_idx = base.saturating_add((offset.saturating_add(step)) % cluster_size);
                if let (Some(&(u_id, _)), Some(&(v_id, _))) = (nodes.get(u_idx), nodes.get(v_idx)) {
                    edges.push((u_id, v_id, 1.0));
                    emitted = emitted.saturating_add(1);
                }
            }
        }
    }

    (nodes, edges)
}

#[test]
fn duckdb_pushdown_solves_550k_edge_degree_cc_and_lpa_within_budget() -> Result<(), AppError> {
    let (nodes, edges) = build_550k_two_cluster_graph();
    assert!(edges.len() > PETGRAPH_MAX_EDGES);
    assert_eq!(edges.len(), 550_000);

    let budget_secs: f64 = if cfg!(debug_assertions) { 30.0 } else { 8.0 };
    let t_deg = Instant::now();
    let deg_top = execute_duckdb_pushdown(
        GraphAlgo::Degree,
        &nodes,
        &edges,
        &serde_json::json!({"direction": "BOTH"}),
    )?;
    assert!(
        t_deg.elapsed().as_secs_f64() < budget_secs,
        "Degree pushdown exceeded budget"
    );
    assert_eq!(deg_top.len(), 50);
    assert!(
        deg_top
            .first()
            .and_then(|e| e.score)
            .is_some_and(|s| (s - 1.0).abs() < 1e-6)
    );

    let t_cc = Instant::now();
    let cc_top = execute_duckdb_pushdown(
        GraphAlgo::ConnectedComponents,
        &nodes,
        &edges,
        &serde_json::json!({"weak": true}),
    )?;
    assert!(
        t_cc.elapsed().as_secs_f64() < budget_secs,
        "ConnectedComponents pushdown exceeded budget"
    );
    assert_eq!(cc_top.len(), 50);
    assert_eq!(cc_top.first().and_then(|e| e.community), Some(0));

    let t_lpa = Instant::now();
    let lpa_top = execute_duckdb_pushdown(
        GraphAlgo::LabelPropagation,
        &nodes,
        &edges,
        &serde_json::json!({"max_iter": 10}),
    )?;
    assert!(
        t_lpa.elapsed().as_secs_f64() < budget_secs,
        "LabelPropagation pushdown exceeded budget"
    );
    assert_eq!(lpa_top.len(), 50);
    assert!(lpa_top.first().and_then(|e| e.community).is_some());

    let t_pagerank = Instant::now();
    let pr_top = execute_duckdb_pushdown(
        GraphAlgo::Pagerank,
        &nodes,
        &edges,
        &serde_json::json!({"damping": 0.85, "max_iter": 30, "tol": 1e-6}),
    )?;
    assert!(
        t_pagerank.elapsed().as_secs_f64() < budget_secs,
        "Pagerank pushdown exceeded budget"
    );
    assert_eq!(pr_top.len(), 50);
    assert!(
        pr_top
            .first()
            .and_then(|e| e.score)
            .is_some_and(|s| (s - 0.00025).abs() < 1e-5)
    );

    let t_kcore = Instant::now();
    let kc_top = execute_duckdb_pushdown(GraphAlgo::Kcore, &nodes, &edges, &serde_json::json!({}))?;
    assert!(
        t_kcore.elapsed().as_secs_f64() < budget_secs,
        "Kcore pushdown exceeded budget"
    );
    assert_eq!(kc_top.len(), 50);
    assert!(
        kc_top
            .first()
            .and_then(|e| e.community)
            .is_some_and(|k| k >= 274)
    );
    assert!(
        kc_top
            .first()
            .and_then(|e| e.score)
            .is_some_and(|s| s >= 274.0)
    );

    let unsupported = execute_duckdb_pushdown(
        GraphAlgo::BetweennessCentrality,
        &nodes,
        &edges,
        &serde_json::json!({}),
    );
    assert!(matches!(unsupported, Err(AppError::BadRequest { .. })));

    Ok(())
}

#[test]
fn duckdb_pushdown_pagerank_and_kcore_match_analytical_reference() -> Result<(), AppError> {
    // 1. 5-cycle (0->1->2->3->4->0) + dangling sink (0->5): verify DuckDB PageRank against exact stationary vector.
    let nodes: Vec<(Uuid, String)> = (0_usize..6)
        .map(|i| {
            (
                Uuid::from_u128(u128::try_from(i.saturating_add(1)).unwrap_or(1)),
                format!("N-{i}"),
            )
        })
        .collect();
    let mut edges = Vec::new();
    for (u, v) in [(0_usize, 1_usize), (1, 2), (2, 3), (3, 4), (4, 0), (0, 5)] {
        if let (Some(&(uid, _)), Some(&(vid, _))) = (nodes.get(u), nodes.get(v)) {
            edges.push((uid, vid, 1.0));
        }
    }
    let pr = execute_duckdb_pushdown(
        GraphAlgo::Pagerank,
        &nodes,
        &edges,
        &serde_json::json!({"damping": 0.85, "max_iter": 200, "tol": 1e-11}),
    )?;
    assert_eq!(pr.len(), 6);
    let total_mass: f64 = pr.iter().filter_map(|e| e.score).sum();
    assert!((total_mass - 1.0).abs() < 1e-6);

    let d = 0.85_f64;
    let r0_per_b = (1.0 + d + d.powi(2) + d.powi(3) + d.powi(4)) / (1.0 - 0.5 * d.powi(5));
    let r1_per_b = 1.0 + 0.5 * d * r0_per_b;
    let r2_per_b = 1.0 + d * r1_per_b;
    let r3_per_b = 1.0 + d * r2_per_b;
    let r4_per_b = 1.0 + d * r3_per_b;
    let r5_per_b = r1_per_b;
    let b = 1.0 / (r0_per_b + r1_per_b + r2_per_b + r3_per_b + r4_per_b + r5_per_b);
    let expected_by_title = [
        ("N-0", b * r0_per_b),
        ("N-1", b * r1_per_b),
        ("N-2", b * r2_per_b),
        ("N-3", b * r3_per_b),
        ("N-4", b * r4_per_b),
        ("N-5", b * r5_per_b),
    ];
    for (title, exp) in expected_by_title {
        let got = pr
            .iter()
            .find(|e| e.title == title)
            .and_then(|e| e.score)
            .unwrap_or(0.0);
        assert!(
            (got - exp).abs() < 1e-5,
            "DuckDB PageRank mismatch on {title}: got={got}, expected={exp}"
        );
    }

    // 2. K-Core: K4 clique (nodes 0..4, core=3) + attached tail (3-4-5, core=1).
    let mut kc_edges = Vec::new();
    for u in 0_usize..4 {
        for v in (u.saturating_add(1))..4 {
            if let (Some(&(uid, _)), Some(&(vid, _))) = (nodes.get(u), nodes.get(v)) {
                kc_edges.push((uid, vid, 1.0));
            }
        }
    }
    for (u, v) in [(3_usize, 4_usize), (4, 5)] {
        if let (Some(&(uid, _)), Some(&(vid, _))) = (nodes.get(u), nodes.get(v)) {
            kc_edges.push((uid, vid, 1.0));
        }
    }
    let kc = execute_duckdb_pushdown(GraphAlgo::Kcore, &nodes, &kc_edges, &serde_json::json!({}))?;
    for i in 0_usize..4 {
        let title = format!("N-{i}");
        assert_eq!(
            kc.iter()
                .find(|e| e.title == title)
                .and_then(|e| e.community),
            Some(3)
        );
    }
    for i in 4_usize..6 {
        let title = format!("N-{i}");
        assert_eq!(
            kc.iter()
                .find(|e| e.title == title)
                .and_then(|e| e.community),
            Some(1)
        );
    }

    Ok(())
}

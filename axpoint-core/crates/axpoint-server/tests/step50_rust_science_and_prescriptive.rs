//! Step 50 verification suite covering Sobol QMC, Morris/Sobol sensitivity, `h3o` spatial
//! indexing, stratified Semi-Naive Datalog, Z-Set incremental `FourPath` reconciliation,
//! `OptimizeSolve` forward-kernel re-verification, and `AxFlow` Step 50 operator DAG validation
//! (`04-STEP50` §50.0–§50.2).

use std::collections::{BTreeMap, BTreeSet};

use axpoint_db::aggregate_exec::{
    ZSetLinkSnapshot, ZSetNodeDelta, ZSetNodeSnapshot, reconcile_zset_vs_full_in_memory,
};
use axpoint_domain::enums::{
    AggFn, DesignMaturity, FlowOperator, InterventionMode, MonteCarloSamplerKind, SimThresholdOp,
};
use axpoint_domain::flow::{
    FlowEdge, FlowGraph, FlowNode, JoinMode, OnFailure, Pos, RetryPolicy, TriggerCfg,
};
use axpoint_domain::geo_ops::{
    H3NodeSample, H3RollupRequest, build_h3_rollup, geo_to_h3, geo_to_h3_i64, h3_cell_boundary,
    h3_k_ring, i64_to_h3,
};
use axpoint_domain::rules::datalog::{
    EquityEdge, evaluate_datalog, evaluate_equity_ubo, evaluate_shortest_blocking_hops,
};
use axpoint_domain::sim::sensitivity::analyze_sensitivity;
use axpoint_domain::sim::uncertainty::{solve_indexed_with_events, solve_with_events};
use axpoint_domain::sim::{
    IndexedSimGraph, SensitivityAnalysisRequest, SimGoalConstraint, SimGraph, SimLink, SimMode,
    SimNode, SimParams, UncertaintyConfig,
};
use axpoint_domain::studio::{
    AggRuleSpec, DatalogAtom, DatalogEvalRequest, DatalogRuleSpec, LinkDirection, NodeTypeSpec,
    SchemaDoc,
};
use axpoint_domain::topology::AxSimAction;
use axpoint_flow::{default_operator_specs, validate_flow_default};
use chrono::Utc;
use uuid::Uuid;

type BoxErr = Box<dyn std::error::Error>;

fn make_sim_node(id: Uuid, ty: &str, key: &str, metric: &str, val: f64) -> SimNode {
    SimNode {
        id,
        type_name: String::from(ty),
        node_key: String::from(key),
        title: String::from(key),
        metrics: BTreeMap::from([(String::from(metric), val)]),
        properties: serde_json::Map::new(),
        geo: None,
        geo_shape: None,
        row_version: 1,
    }
}

fn make_sim_link(lt: &str, src: Uuid, dst: Uuid, weight: f64) -> SimLink {
    SimLink {
        id: Uuid::new_v4(),
        link_type: String::from(lt),
        src_node_id: src,
        dst_node_id: dst,
        weight,
    }
}

#[test]
fn step50_sobol_qmc_and_morris_sobol_sensitivity_rank() -> Result<(), BoxErr> {
    let src_a = Uuid::new_v4();
    let src_b = Uuid::new_v4();
    let sink = Uuid::new_v4();
    let graph = SimGraph {
        nodes: vec![
            make_sim_node(src_a, "Supplier", "SUP_A", "v", 100.0),
            make_sim_node(src_b, "Supplier", "SUP_B", "v", 100.0),
            make_sim_node(sink, "Factory", "FAC", "v", 200.0),
        ],
        links: vec![
            make_sim_link("MAJOR_FEED", src_a, sink, 0.9),
            make_sim_link("MINOR_FEED", src_b, sink, 0.1),
        ],
        edge_specs: BTreeMap::new(),
    };
    let actions = vec![
        AxSimAction {
            target_node_id: src_a,
            metric_key: String::from("v"),
            mode: Some(InterventionMode::Ratio),
            value: Some(0.5),
            delta_ratio: None,
            at_step: 0,
        },
        AxSimAction {
            target_node_id: src_b,
            metric_key: String::from("v"),
            mode: Some(InterventionMode::Ratio),
            value: Some(0.5),
            delta_ratio: None,
            at_step: 0,
        },
    ];
    let qmc_params = SimParams {
        mode: SimMode::Steady,
        uncertainty: Some(UncertaintyConfig {
            samples: 128,
            seed: 2026,
            coefficient_cv: 0.25,
            sampler_kind: MonteCarloSamplerKind::SobolQmc,
        }),
        ..SimParams::default()
    };
    let res1 = solve_with_events(&graph, &actions, &qmc_params, &[], &[])?;
    let res2 = solve_with_events(&graph, &actions, &qmc_params, &[], &[])?;
    assert_eq!(res1.impacts, res2.impacts);
    let sink_row = res1
        .impacts
        .iter()
        .find(|r| r.node_id == sink)
        .ok_or("missing sink impact")?;
    assert!(sink_row.p10.unwrap_or(0.0) <= sink_row.after_val);
    assert!(sink_row.after_val <= sink_row.p90.unwrap_or(0.0));

    let sens = analyze_sensitivity(
        &graph,
        &SensitivityAnalysisRequest {
            target_node_id: sink,
            target_metric: String::from("v"),
            actions,
            params: qmc_params,
            top_k: 5,
        },
    )?;
    assert_eq!(sens.rankings.len(), 2);
    let top = sens.rankings.first().ok_or("missing top rank")?;
    assert_eq!(top.link_type, "MAJOR_FEED");
    assert!(top.sobol_st > sens.rankings.get(1).map_or(0.0, |r| r.sobol_st));
    Ok(())
}

#[test]
fn step50_h3o_hex_indexing_k_ring_and_geojson_rollup() -> Result<(), BoxErr> {
    let cell = geo_to_h3(121.4737, 31.2304, 7)?;
    let cell_i64 = geo_to_h3_i64(121.4737, 31.2304, 7)?;
    assert_eq!(i64_to_h3(cell_i64)?, cell);

    let ring = h3_k_ring(&cell, 1)?;
    assert_eq!(ring.len(), 7);
    assert!(ring.contains(&cell));
    let boundary = h3_cell_boundary(&cell)?;
    assert!(boundary.len() >= 7);

    let samples = vec![
        H3NodeSample {
            h3_i64: Some(cell_i64),
            lng: Some(121.4737),
            lat: Some(31.2304),
            metric_value: Some(120.0),
        },
        H3NodeSample {
            h3_i64: Some(cell_i64),
            lng: Some(121.4740),
            lat: Some(31.2309),
            metric_value: Some(80.0),
        },
        H3NodeSample {
            h3_i64: None,
            lng: Some(-73.9857),
            lat: Some(40.7484),
            metric_value: Some(500.0),
        },
    ];
    let rollup = build_h3_rollup(
        &H3RollupRequest {
            subgraph: None,
            type_name: None,
            resolution: 7,
            metric: Some(String::from("load")),
            agg: Some(AggFn::Sum),
            bbox: Some([120.0, 30.0, 122.0, 32.0]),
            k_ring_center: Some(cell),
            k_ring_radius: Some(1),
        },
        &samples,
    )?;
    assert_eq!(rollup.total_nodes, 2);
    assert_eq!(rollup.buckets.len(), 1);
    assert_eq!(
        rollup.buckets.first().and_then(|b| b.metric_value),
        Some(200.0)
    );
    assert_eq!(
        rollup
            .geojson
            .get("type")
            .and_then(serde_json::Value::as_str),
        Some("FeatureCollection")
    );
    Ok(())
}

#[test]
fn step50_datalog_ubo_cycles_and_zset_incremental_reconciliation() -> Result<(), BoxErr> {
    let stakes = evaluate_equity_ubo(
        &[
            EquityEdge {
                owner: String::from("HoldCo"),
                target: String::from("OpCoA"),
                ratio: 0.6,
            },
            EquityEdge {
                owner: String::from("OpCoA"),
                target: String::from("OpCoB"),
                ratio: 0.5,
            },
            EquityEdge {
                owner: String::from("OpCoB"),
                target: String::from("OpCoA"),
                ratio: 0.2,
            },
        ],
        32,
    )?;
    let eff_b = stakes
        .iter()
        .find(|s| s.owner == "HoldCo" && s.target == "OpCoB")
        .map_or(0.0, |s| s.effective_ratio);
    assert!((eff_b - (1.0 / 3.0)).abs() < 1e-6);

    let hops = evaluate_shortest_blocking_hops(
        &[
            (String::from("S"), String::from("M1")),
            (String::from("M1"), String::from("T")),
            (String::from("S"), String::from("M2")),
            (String::from("M2"), String::from("T")),
        ],
        &[String::from("M1")],
        &[String::from("S")],
        16,
    )?;
    assert_eq!(hops.get("T"), Some(&2));

    let dl = evaluate_datalog(&DatalogEvalRequest {
        subgraph_slug: String::from("main"),
        rules: vec![DatalogRuleSpec {
            name: String::from("reach_non_blocked"),
            head: DatalogAtom {
                predicate: String::from("reach"),
                terms: vec![String::from("?x"), String::from("?y")],
                negated: false,
            },
            body: vec![
                DatalogAtom {
                    predicate: String::from("edge"),
                    terms: vec![String::from("?x"), String::from("?y")],
                    negated: false,
                },
                DatalogAtom {
                    predicate: String::from("blocked"),
                    terms: vec![String::from("?y")],
                    negated: true,
                },
            ],
        }],
        base_facts: BTreeMap::from([
            (
                String::from("edge"),
                vec![
                    vec![String::from("A"), String::from("B")],
                    vec![String::from("A"), String::from("C")],
                ],
            ),
            (String::from("blocked"), vec![vec![String::from("B")]]),
        ]),
        query_predicate: Some(String::from("reach")),
        max_iterations: 32,
    })?;
    assert!(dl.converged);
    assert_eq!(
        dl.derived_facts.get("reach"),
        Some(&vec![vec![String::from("A"), String::from("C")]])
    );
    Ok(())
}

#[test]
fn step50_zset_incremental_reconciliation() {
    let doc = build_zset_reconciliation_schema();
    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();
    let c1 = Uuid::new_v4();
    let c2 = Uuid::new_v4();
    let now = Utc::now();
    let nodes = vec![
        ZSetNodeSnapshot {
            id: p1,
            type_name: String::from("Hub"),
            node_key: String::from("HUB_1"),
            properties: serde_json::Map::new(),
            metrics: BTreeMap::new(),
            updated_at: now,
        },
        ZSetNodeSnapshot {
            id: p2,
            type_name: String::from("Hub"),
            node_key: String::from("HUB_2"),
            properties: serde_json::Map::new(),
            metrics: BTreeMap::new(),
            updated_at: now,
        },
        ZSetNodeSnapshot {
            id: c1,
            type_name: String::from("Line"),
            node_key: String::from("L1"),
            properties: serde_json::Map::new(),
            metrics: BTreeMap::from([(String::from("flow"), 10.0)]),
            updated_at: now,
        },
        ZSetNodeSnapshot {
            id: c2,
            type_name: String::from("Line"),
            node_key: String::from("L2"),
            properties: serde_json::Map::new(),
            metrics: BTreeMap::from([(String::from("flow"), 25.0)]),
            updated_at: now,
        },
    ];
    let links = vec![
        ZSetLinkSnapshot {
            id: Uuid::new_v4(),
            link_type: String::from("FEEDS"),
            src_node_id: p1,
            dst_node_id: c1,
            weight: 1.0,
        },
        ZSetLinkSnapshot {
            id: Uuid::new_v4(),
            link_type: String::from("FEEDS"),
            src_node_id: p2,
            dst_node_id: c2,
            weight: 1.0,
        },
    ];
    let rep = reconcile_zset_vs_full_in_memory(
        &doc,
        &nodes,
        &links,
        &[ZSetNodeDelta {
            node_id: c1,
            type_name: String::from("Line"),
            metric: String::from("flow"),
            old_value: Some(10.0),
            new_value: Some(42.0),
            old_properties: serde_json::Map::new(),
            new_properties: serde_json::Map::new(),
        }],
    );
    assert_eq!(rep.incremental.affected_parents, BTreeSet::from([p1]));
    assert!(!rep.incremental.affected_parents.contains(&p2));
    assert_eq!(rep.zset_metrics, rep.full_metrics);
}

fn build_zset_reconciliation_schema() -> SchemaDoc {
    SchemaDoc {
        node_types: vec![
            NodeTypeSpec {
                name: String::from("Hub"),
                agg_rules: vec![
                    AggRuleSpec {
                        target_metric: String::from("total_flow"),
                        op: AggFn::Sum,
                        via_link_type: String::from("FEEDS"),
                        direction: LinkDirection::Out,
                        source_type_name: String::from("Line"),
                        source_metric: String::from("flow"),
                        filter: None,
                        weight_by_link: false,
                        maturity: DesignMaturity::Confirmed,
                    },
                    AggRuleSpec {
                        target_metric: String::from("line_count"),
                        op: AggFn::Count,
                        via_link_type: String::from("FEEDS"),
                        direction: LinkDirection::Out,
                        source_type_name: String::from("Line"),
                        source_metric: String::from("flow"),
                        filter: None,
                        weight_by_link: false,
                        maturity: DesignMaturity::Confirmed,
                    },
                ],
                ..NodeTypeSpec::default()
            },
            NodeTypeSpec {
                name: String::from("Line"),
                ..NodeTypeSpec::default()
            },
        ],
        ..SchemaDoc::default()
    }
}

#[test]
fn step50_forward_kernel_reverification_and_flow_science_schemas() -> Result<(), BoxErr> {
    let src = Uuid::new_v4();
    let dst = Uuid::new_v4();
    let graph = SimGraph {
        nodes: vec![
            make_sim_node(src, "Plant", "P1", "v", 100.0),
            make_sim_node(dst, "Port", "PT1", "v", 100.0),
        ],
        links: vec![make_sim_link("SHIPS", src, dst, 1.0)],
        edge_specs: BTreeMap::new(),
    };
    let indexed = IndexedSimGraph::from_sim_graph(&graph)?;
    let constraints = vec![SimGoalConstraint {
        id: String::from("port_min"),
        name: String::from("Port Floor"),
        target_node_id: Some(dst),
        target_type_name: None,
        metric_key: String::from("v"),
        op: SimThresholdOp::Gte,
        threshold: 80.0,
        spatial_filter: None,
        controllable_node_ids: Vec::new(),
    }];
    let params = SimParams {
        mode: SimMode::Stepped,
        ..SimParams::default()
    };

    // Unverified under-target action must trigger a residual redline breach.
    let bad_action = vec![AxSimAction {
        target_node_id: src,
        metric_key: String::from("v"),
        mode: Some(InterventionMode::Absolute),
        value: Some(50.0),
        delta_ratio: None,
        at_step: 0,
    }];
    let bad_sim = solve_indexed_with_events(&indexed, &bad_action, &params, &[], &constraints)?;
    let breaches = bad_sim
        .deadline_report
        .as_ref()
        .map_or(0, |r| r.items.iter().filter(|d| d.breached).count());
    assert!(breaches >= 1);

    // Verified action clears the redline cleanly.
    let ok_action = vec![AxSimAction {
        target_node_id: src,
        metric_key: String::from("v"),
        mode: Some(InterventionMode::Absolute),
        value: Some(95.0),
        delta_ratio: None,
        at_step: 0,
    }];
    let ok_sim = solve_indexed_with_events(&indexed, &ok_action, &params, &[], &constraints)?;
    let ok_breaches = ok_sim
        .deadline_report
        .as_ref()
        .map_or(0, |r| r.items.iter().filter(|d| d.breached).count());
    assert_eq!(ok_breaches, 0);

    // All 5 Step 50 scientific AxFlow operators must expose real schemas and validate in DAGs.
    let specs = default_operator_specs();
    assert_eq!(specs.len(), FlowOperator::ALL.len());
    for op in [
        FlowOperator::OptimizeSolve,
        FlowOperator::CausalRca,
        FlowOperator::EntityResolve,
        FlowOperator::ForecastSeries,
        FlowOperator::FmuCoSim,
    ] {
        let dto = specs
            .iter()
            .find(|s| s.kind == op)
            .ok_or("missing Step 50 operator spec")?;
        assert!(dto.config_schema.get("required").is_some());
    }

    let flow_graph = build_step50_flow_graph(dst);
    let report = validate_flow_default(&flow_graph, &TriggerCfg::default(), None);
    assert!(report.valid, "flow validation issues: {:?}", report.issues);
    Ok(())
}

fn make_flow_node(
    id: &str,
    kind: FlowOperator,
    label: &str,
    config: serde_json::Value,
) -> FlowNode {
    FlowNode {
        id: String::from(id),
        kind,
        label: String::from(label),
        config,
        retry: RetryPolicy::default(),
        timeout_s: 600,
        on_failure: OnFailure::default(),
        join: JoinMode::default(),
        pos: Pos::default(),
    }
}

fn build_step50_flow_graph(dst: Uuid) -> FlowGraph {
    FlowGraph {
        nodes: vec![
            make_flow_node(
                "rca",
                FlowOperator::CausalRca,
                "RCA",
                serde_json::json!({ "target_node": "PORT_DELAY" }),
            ),
            make_flow_node(
                "opt",
                FlowOperator::OptimizeSolve,
                "Optimize",
                serde_json::json!({
                    "sandbox_id": Uuid::new_v4(),
                    "solver_kind": "ORTOOLS_CPSAT",
                    "spec": {
                        "name": "auto-remedy",
                        "objective": { "target_node_id": dst, "metric_key": "v", "direction": "MAXIMIZE" }
                    }
                }),
            ),
            make_flow_node(
                "fc",
                FlowOperator::ForecastSeries,
                "Forecast",
                serde_json::json!({
                    "dataset_name": "grid_load",
                    "model_kind": "LIGHTGBM_CONFORMAL",
                    "horizon_steps": 7,
                    "embargo_steps": 7
                }),
            ),
            make_flow_node(
                "er",
                FlowOperator::EntityResolve,
                "EntityResolve",
                serde_json::json!({
                    "left_lake_table": "suppliers",
                    "id_column": "id"
                }),
            ),
            make_flow_node(
                "fmu",
                FlowOperator::FmuCoSim,
                "FmuCoSim",
                serde_json::json!({
                    "model_slug": "boiler",
                    "start_time": 0.0,
                    "stop_time": 10.0,
                    "step_size": 1.0
                }),
            ),
        ],
        edges: vec![FlowEdge {
            from: String::from("rca"),
            to: String::from("opt"),
            when: None,
        }],
    }
}

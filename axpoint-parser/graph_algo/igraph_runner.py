from __future__ import annotations

import math
from collections import defaultdict
from typing import Any

import igraph as ig
import leidenalg as la

from schemas import (
    SidecarGraphEdgeInput,
    SidecarGraphNodeScore,
    SidecarGraphScienceRequest,
    SidecarGraphScienceResponse,
)
from security import SidecarError


def _collect_node_index(
    nodes: list[str],
    edges: list[SidecarGraphEdgeInput],
) -> tuple[list[str], dict[str, int]]:
    ordered = list(dict.fromkeys(nodes))
    seen = set(ordered)
    for e in edges:
        if e.src not in seen:
            ordered.append(e.src)
            seen.add(e.src)
        if e.dst not in seen:
            ordered.append(e.dst)
            seen.add(e.dst)
    idx = {nid: i for i, nid in enumerate(ordered)}
    return ordered, idx


def _build_igraph(
    node_list: list[str],
    node_idx: dict[str, int],
    edges: list[SidecarGraphEdgeInput],
    *,
    directed: bool,
) -> ig.Graph:
    g = ig.Graph(n=len(node_list), directed=directed)
    g.vs["name"] = node_list
    if edges:
        edge_pairs = [(node_idx[e.src], node_idx[e.dst]) for e in edges]
        g.add_edges(edge_pairs)
        g.es["weight"] = [max(0.0, float(e.weight)) for e in edges]
    else:
        g.es["weight"] = []
    return g


def _run_leiden_multiplex(
    req: SidecarGraphScienceRequest,
    node_list: list[str],
    node_idx: dict[str, int],
) -> tuple[list[SidecarGraphNodeScore], dict[str, Any]]:
    objective = str(req.params.get("objective", "MODULARITY")).strip().upper()
    if objective not in {"MODULARITY", "CPM"}:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"unsupported Leiden objective {objective!r}; expected MODULARITY or CPM",
        )
    resolution = float(req.params.get("resolution", 1.0))
    directed = bool(req.params.get("directed", False))
    layer_by = str(req.params.get("layer_by", "edge_type")).strip().lower()

    partition_cls: Any = (
        la.CPMVertexPartition if objective == "CPM" else la.RBConfigurationVertexPartition
    )

    layers: dict[str, list[SidecarGraphEdgeInput]] = defaultdict(list)
    if layer_by == "event_ts":
        for e in req.edges:
            key = e.event_ts.strftime("%Y-%m-%d") if e.event_ts is not None else "static"
            layers[key].append(e)
    else:
        for e in req.edges:
            layers[e.edge_type or "default"].append(e)

    if not layers:
        layers["default"] = []

    layer_names = sorted(layers.keys())
    layer_graphs = [
        _build_igraph(node_list, node_idx, layers[lname], directed=directed)
        for lname in layer_names
    ]

    if len(layer_graphs) == 1:
        part = la.find_partition(
            layer_graphs[0],
            partition_cls,
            weights="weight" if layer_graphs[0].ecount() > 0 else None,
            resolution_parameter=resolution,
            seed=req.random_seed,
        )
        membership = [int(m) for m in part.membership]
        quality = float(part.quality())
    else:
        membership_raw, quality_raw = la.find_partition_multiplex(
            layer_graphs,
            partition_cls,
            resolution_parameter=resolution,
            seed=req.random_seed,
        )
        membership = [int(m) for m in membership_raw]
        quality = float(quality_raw)

    scores = [
        SidecarGraphNodeScore(
            node_id=nid,
            score=None,
            community=membership[i],
            hierarchy_path=[membership[i]],
        )
        for i, nid in enumerate(node_list)
    ]
    diagnostics: dict[str, Any] = {
        "objective": objective,
        "resolution": resolution,
        "layer_count": len(layer_graphs),
        "layers": layer_names,
        "community_count": len(set(membership)),
        "quality": round(quality, 6),
    }
    return scores, diagnostics


def _run_max_flow_min_cut(
    req: SidecarGraphScienceRequest,
    node_list: list[str],
    node_idx: dict[str, int],
) -> tuple[list[SidecarGraphNodeScore], dict[str, Any]]:
    if len(node_list) < 2:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "MAX_FLOW_MIN_CUT requires at least 2 nodes",
        )

    source_id = str(req.params.get("source") or node_list[0]).strip()
    target_id = str(req.params.get("target") or node_list[-1]).strip()
    if source_id not in node_idx or target_id not in node_idx:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"source={source_id!r} or target={target_id!r} not in graph nodes",
        )
    if source_id == target_id:
        raise SidecarError(400, "INVALID_ARGUMENT", "source and target must be distinct nodes")

    g = _build_igraph(node_list, node_idx, req.edges, directed=True)
    if g.ecount() == 0:
        max_flow_val = 0.0
        part0 = {node_idx[source_id]}
        cut_edge_indices: list[int] = []
    else:
        mf = g.maxflow(node_idx[source_id], node_idx[target_id], capacity="weight")
        max_flow_val = float(mf.value)
        part0 = set(int(v) for v in mf.partition[0])
        cut_edge_indices = [int(e_idx) for e_idx in mf.cut]

    cut_edges = [
        {
            "src": node_list[g.es[e_idx].source],
            "dst": node_list[g.es[e_idx].target],
            "capacity": float(g.es[e_idx]["weight"]),
        }
        for e_idx in cut_edge_indices
    ]

    scores = [
        SidecarGraphNodeScore(
            node_id=nid,
            score=max_flow_val if nid == source_id else (0.0 if i in part0 else 1.0),
            community=0 if i in part0 else 1,
        )
        for i, nid in enumerate(node_list)
    ]
    diagnostics: dict[str, Any] = {
        "source": source_id,
        "target": target_id,
        "max_flow_value": round(max_flow_val, 8),
        "min_cut_edge_count": len(cut_edges),
        "min_cut_edges": cut_edges,
    }
    return scores, diagnostics


def _run_weighted_betweenness(
    req: SidecarGraphScienceRequest,
    node_list: list[str],
    node_idx: dict[str, int],
) -> tuple[list[SidecarGraphNodeScore], dict[str, Any]]:
    directed = bool(req.params.get("directed", True))
    cutoff_raw = req.params.get("cutoff")
    cutoff = float(cutoff_raw) if cutoff_raw is not None else None
    g = _build_igraph(node_list, node_idx, req.edges, directed=directed)

    if g.vcount() == 0:
        return [], {"cutoff": cutoff, "directed": directed}

    # Positive weights represent traversal cost in igraph shortest paths
    weights_arg: list[float] | None = None
    if g.ecount() > 0:
        weights_arg = [max(1e-9, float(w)) for w in g.es["weight"]]

    raw_bc = g.betweenness(directed=directed, weights=weights_arg, cutoff=cutoff)
    n = g.vcount()
    if directed and n > 2:
        denom = float((n - 1) * (n - 2))
    else:
        denom = float(max(1, (n - 1) * (n - 2) // 2))
    scores: list[SidecarGraphNodeScore] = []
    for i, nid in enumerate(node_list):
        val = float(raw_bc[i])
        norm = val / denom if (n > 2 and math.isfinite(val)) else 0.0
        scores.append(SidecarGraphNodeScore(node_id=nid, score=round(norm, 8)))

    return scores, {
        "directed": directed,
        "cutoff": cutoff,
        "normalized": True,
    }


def _run_standard_igraph_algo(
    req: SidecarGraphScienceRequest,
    node_list: list[str],
    node_idx: dict[str, int],
) -> tuple[list[SidecarGraphNodeScore], dict[str, Any]]:
    algo = req.algo
    directed = bool(req.params.get("directed", algo in {"PAGERANK", "STRONGLY_CONNECTED"}))
    g = _build_igraph(node_list, node_idx, req.edges, directed=directed)

    if algo == "DEGREE":
        degs = g.degree()
        return [
            SidecarGraphNodeScore(node_id=nid, score=float(degs[i]))
            for i, nid in enumerate(node_list)
        ], {"directed": directed}

    if algo == "PAGERANK":
        damping = float(req.params.get("damping", 0.85))
        prs = g.pagerank(
            directed=directed,
            damping=damping,
            weights="weight" if g.ecount() > 0 else None,
        )
        return [
            SidecarGraphNodeScore(node_id=nid, score=round(float(prs[i]), 8))
            for i, nid in enumerate(node_list)
        ], {"damping": damping, "directed": directed}

    if algo in {"CONNECTED_COMPONENTS", "WEAKLY_CONNECTED"}:
        comps = g.connected_components(mode="weak")
        mem = comps.membership
        return [
            SidecarGraphNodeScore(node_id=nid, community=int(mem[i]))
            for i, nid in enumerate(node_list)
        ], {"component_count": len(comps)}

    if algo == "STRONGLY_CONNECTED":
        comps = g.connected_components(mode="strong")
        mem = comps.membership
        return [
            SidecarGraphNodeScore(node_id=nid, community=int(mem[i]))
            for i, nid in enumerate(node_list)
        ], {"component_count": len(comps)}

    if algo == "LABEL_PROPAGATION":
        ug = g.as_undirected(combine_edges="sum") if g.is_directed() else g
        part = ug.community_label_propagation(weights="weight" if ug.ecount() > 0 else None)
        mem = part.membership
        return [
            SidecarGraphNodeScore(node_id=nid, community=int(mem[i]))
            for i, nid in enumerate(node_list)
        ], {"community_count": len(part)}

    if algo == "LOUVAIN":
        ug = g.as_undirected(combine_edges="sum") if g.is_directed() else g
        part = ug.community_multilevel(weights="weight" if ug.ecount() > 0 else None)
        mem = part.membership
        return [
            SidecarGraphNodeScore(node_id=nid, community=int(mem[i]))
            for i, nid in enumerate(node_list)
        ], {"community_count": len(part), "modularity": round(float(part.modularity), 6)}

    if algo == "KCORE":
        ug = g.as_undirected(combine_edges="sum") if g.is_directed() else g
        cores = ug.coreness()
        return [
            SidecarGraphNodeScore(node_id=nid, score=float(cores[i]))
            for i, nid in enumerate(node_list)
        ], {"max_core": max(cores) if cores else 0}

    raise SidecarError(400, "INVALID_ARGUMENT", f"unsupported igraph algorithm: {algo!r}")


def run_igraph_algo(req: SidecarGraphScienceRequest) -> SidecarGraphScienceResponse:
    """Execute igraph + leidenalg graph science algorithms."""
    node_list, node_idx = _collect_node_index(req.nodes, req.edges)

    if req.algo == "LEIDEN_MULTIPLEX":
        scores, diag = _run_leiden_multiplex(req, node_list, node_idx)
        engine = "igraph+leidenalg"
    elif req.algo == "MAX_FLOW_MIN_CUT":
        scores, diag = _run_max_flow_min_cut(req, node_list, node_idx)
        engine = "igraph"
    elif req.algo in {"WEIGHTED_BETWEENNESS_APPROX", "BETWEENNESS_CENTRALITY"}:
        scores, diag = _run_weighted_betweenness(req, node_list, node_idx)
        engine = "igraph"
    else:
        scores, diag = _run_standard_igraph_algo(req, node_list, node_idx)
        engine = "igraph"

    return SidecarGraphScienceResponse(
        algo=req.algo,
        engine=engine,
        node_count=len(node_list),
        edge_count=len(req.edges),
        scores=scores,
        diagnostics_json=diag,
        duration_ms=0,
    )

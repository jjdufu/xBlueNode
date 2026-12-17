from __future__ import annotations

from collections import defaultdict
from typing import Any

import hypernetx as hnx

from schemas import (
    SidecarGraphNodeScore,
    SidecarGraphScienceRequest,
    SidecarGraphScienceResponse,
)
from security import SidecarError


def run_hypernetx_algo(req: SidecarGraphScienceRequest) -> SidecarGraphScienceResponse:
    """Compute HyperNetX s-centrality and s-connected components over hyperedges."""
    s_order = int(req.params.get("s", 1))
    if s_order < 1:
        raise SidecarError(400, "INVALID_ARGUMENT", "hypergraph s parameter must be >= 1")

    centrality_kind = str(req.params.get("centrality", "betweenness")).strip().lower()
    if centrality_kind not in {"betweenness", "closeness", "harmonic", "degree"}:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"unsupported hypergraph centrality {centrality_kind!r}",
        )

    hyperedges: dict[str, set[str]] = defaultdict(set)
    ordered_nodes = list(dict.fromkeys(req.nodes))
    seen_nodes = set(ordered_nodes)

    for _idx, edge in enumerate(req.edges):
        he_id = (
            edge.hyperedge_id.strip()
            if edge.hyperedge_id and edge.hyperedge_id.strip()
            else f"{edge.edge_type or 'he'}_{edge.src}"
        )
        hyperedges[he_id].add(edge.src)
        hyperedges[he_id].add(edge.dst)
        if edge.src not in seen_nodes:
            ordered_nodes.append(edge.src)
            seen_nodes.add(edge.src)
        if edge.dst not in seen_nodes:
            ordered_nodes.append(edge.dst)
            seen_nodes.add(edge.dst)

    if not hyperedges:
        return SidecarGraphScienceResponse(
            algo=req.algo,
            engine="hypernetx",
            node_count=len(ordered_nodes),
            edge_count=0,
            scores=[
                SidecarGraphNodeScore(node_id=nid, score=0.0, community=i)
                for i, nid in enumerate(ordered_nodes)
            ],
            diagnostics_json={
                "s": s_order,
                "hyperedge_count": 0,
                "component_count": len(ordered_nodes),
            },
            duration_ms=0,
        )

    inc_dict = {he_id: sorted(members) for he_id, members in sorted(hyperedges.items())}
    hg = hnx.Hypergraph(inc_dict)

    if centrality_kind == "closeness":
        raw_scores: dict[Any, float] = hnx.s_closeness_centrality(
            hg, s=s_order, edges=False, return_singletons=True
        )
    elif centrality_kind == "harmonic":
        raw_scores = hnx.s_harmonic_centrality(
            hg, s=s_order, edges=False, normalized=True, return_singletons=True
        )
    elif centrality_kind == "degree":
        raw_scores = {str(n): float(hg.degree(n, s=s_order)) for n in hg.nodes}
    else:
        raw_scores = hnx.s_betweenness_centrality(
            hg, s=s_order, edges=False, normalized=True, return_singletons=True
        )

    score_map = {str(k): float(v) for k, v in raw_scores.items()}

    comps = list(hg.s_connected_components(s=s_order, edges=False, return_singletons=True))
    comp_map: dict[str, int] = {}
    for cid, comp in enumerate(comps):
        for member in comp:
            comp_map[str(member)] = cid

    next_cid = len(comps)
    scores: list[SidecarGraphNodeScore] = []
    for nid in ordered_nodes:
        cid_val = comp_map.get(nid)
        if cid_val is None:
            cid_val = next_cid
            next_cid += 1
        scores.append(
            SidecarGraphNodeScore(
                node_id=nid,
                score=round(score_map.get(nid, 0.0), 8),
                community=cid_val,
            )
        )

    return SidecarGraphScienceResponse(
        algo=req.algo,
        engine="hypernetx",
        node_count=len(ordered_nodes),
        edge_count=len(hyperedges),
        scores=scores,
        diagnostics_json={
            "s": s_order,
            "centrality": centrality_kind,
            "hyperedge_count": len(hyperedges),
            "s_component_count": len(comps),
        },
        duration_ms=0,
    )

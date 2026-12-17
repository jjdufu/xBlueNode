from __future__ import annotations

import importlib
from typing import Any

from schemas import (
    SidecarGraphNodeScore,
    SidecarGraphScienceRequest,
    SidecarGraphScienceResponse,
)
from security import SidecarError


def run_nested_sbm(req: SidecarGraphScienceRequest) -> SidecarGraphScienceResponse:
    """Execute Bayesian Nested Stochastic Block Model via optional graph-tool package."""
    try:
        gt: Any = importlib.import_module("graph_tool.all")
    except ImportError as exc:
        raise SidecarError(
            501,
            "ENGINE_NOT_INSTALLED",
            "NESTED_SBM requires optional 'graph-tool' package (full image tier)",
        ) from exc

    ordered_nodes = list(dict.fromkeys(req.nodes))
    seen = set(ordered_nodes)
    for edge in req.edges:
        if edge.src not in seen:
            ordered_nodes.append(edge.src)
            seen.add(edge.src)
        if edge.dst not in seen:
            ordered_nodes.append(edge.dst)
            seen.add(edge.dst)

    gt.seed_rng(int(req.random_seed))
    directed = bool(req.params.get("directed", True))
    g = gt.Graph(directed=directed)
    v_map: dict[str, Any] = {nid: g.add_vertex() for nid in ordered_nodes}
    for edge in req.edges:
        g.add_edge(v_map[edge.src], v_map[edge.dst])

    state = gt.minimize_nested_blockmodel_dl(g)
    dl_entropy = float(state.entropy())
    levels = state.get_levels()
    b0 = levels[0].get_blocks()

    scores: list[SidecarGraphNodeScore] = []
    for nid in ordered_nodes:
        v = v_map[nid]
        curr_idx = int(v)
        h_path: list[int] = []
        for lvl in levels:
            blocks = lvl.get_blocks()
            blk = int(blocks[curr_idx])
            h_path.append(blk)
            curr_idx = blk
        scores.append(
            SidecarGraphNodeScore(
                node_id=nid,
                score=None,
                community=int(b0[v]),
                hierarchy_path=h_path,
            )
        )

    return SidecarGraphScienceResponse(
        algo=req.algo,
        engine="graph-tool",
        node_count=len(ordered_nodes),
        edge_count=len(req.edges),
        scores=scores,
        diagnostics_json={
            "dl_entropy": round(dl_entropy, 6),
            "hierarchy_depth": len(levels),
        },
        duration_ms=0,
    )

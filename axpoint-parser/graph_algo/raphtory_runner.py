from __future__ import annotations

from datetime import datetime
from typing import Any

import raphtory
import raphtory.algorithms as ra

from schemas import (
    SidecarGraphNodeScore,
    SidecarGraphScienceRequest,
    SidecarGraphScienceResponse,
)
from security import SidecarError


def _to_epoch_ms(ts: datetime | int | float | str | None, fallback: int) -> int:
    if ts is None:
        return fallback
    if isinstance(ts, int):
        return ts
    if isinstance(ts, float):
        return int(ts)
    if isinstance(ts, datetime):
        return int(ts.timestamp() * 1000)
    raw = str(ts).strip()
    try:
        return int(raw)
    except ValueError:
        pass
    try:
        dt = datetime.fromisoformat(raw[:-1] + "+00:00" if raw.endswith("Z") else raw)
        return int(dt.timestamp() * 1000)
    except ValueError as exc:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"invalid temporal timestamp parameter {ts!r}: {exc}",
        ) from exc


def _build_raphtory_graph(
    req: SidecarGraphScienceRequest,
) -> tuple[raphtory.Graph, list[str], list[int]]:
    g = raphtory.Graph()
    ordered_nodes = list(dict.fromkeys(req.nodes))
    seen = set(ordered_nodes)
    timestamps: list[int] = []

    for idx, edge in enumerate(req.edges):
        ts_val = _to_epoch_ms(edge.event_ts, idx + 1)
        timestamps.append(ts_val)
        g.add_edge(
            ts_val,
            edge.src,
            edge.dst,
            {"weight": float(edge.weight), "edge_type": edge.edge_type},
        )
        if edge.src not in seen:
            ordered_nodes.append(edge.src)
            seen.add(edge.src)
        if edge.dst not in seen:
            ordered_nodes.append(edge.dst)
            seen.add(edge.dst)

    for nid in ordered_nodes:
        if g.node(nid) is None:
            g.add_node(timestamps[0] if timestamps else 0, nid)

    return g, ordered_nodes, timestamps


def _apply_temporal_view(g: raphtory.Graph, params: dict[str, Any]) -> tuple[Any, str]:
    """Select at(t), window(start, end), rolling(step), or full graph view."""
    if "at" in params and params["at"] is not None:
        t_ms = _to_epoch_ms(params["at"], 0)
        return g.at(t_ms), f"at({t_ms})"

    window_cfg = params.get("window")
    if isinstance(window_cfg, dict) and "start" in window_cfg and "end" in window_cfg:
        s_ms = _to_epoch_ms(window_cfg["start"], 0)
        e_ms = _to_epoch_ms(window_cfg["end"], s_ms + 1)
        return g.window(s_ms, e_ms), f"window({s_ms},{e_ms})"
    if (
        "start" in params
        and "end" in params
        and params["start"] is not None
        and params["end"] is not None
    ):
        s_ms = _to_epoch_ms(params["start"], 0)
        e_ms = _to_epoch_ms(params["end"], s_ms + 1)
        return g.window(s_ms, e_ms), f"window({s_ms},{e_ms})"

    return g, "full"


def run_raphtory_algo(req: SidecarGraphScienceRequest) -> SidecarGraphScienceResponse:
    """Execute Raphtory temporal motif counting and temporal PageRank over time-travel views."""
    g, ordered_nodes, timestamps = _build_raphtory_graph(req)
    view, view_desc = _apply_temporal_view(g, req.params)

    mode = str(req.params.get("mode", "")).strip().upper()
    want_pagerank = req.algo == "PAGERANK" or mode == "TEMPORAL_PAGERANK"

    rolling_snapshots: list[dict[str, Any]] = []
    rolling_step = req.params.get("rolling")
    if rolling_step is not None:
        step_val = int(rolling_step)
        if step_val <= 0:
            raise SidecarError(400, "INVALID_ARGUMENT", "rolling step must be > 0")
        for win_view in g.rolling(step_val):
            pr_map = {
                n.name: float(val["pagerank_score"])
                for n, val in ra.pagerank(win_view).items()
            }
            rolling_snapshots.append(
                {
                    "earliest_time": str(getattr(win_view, "earliest_time", "")),
                    "latest_time": str(getattr(win_view, "latest_time", "")),
                    "edge_count": int(win_view.count_edges()),
                    "top_node": max(pr_map, key=lambda k: pr_map[k]) if pr_map else None,
                }
            )

    if want_pagerank:
        damping = float(req.params.get("damping", 0.85))
        iter_count = int(req.params.get("iter_count", 20))
        pr_res = ra.pagerank(view, iter_count=iter_count, damping_factor=damping)
        pr_by_node = {n.name: float(vals["pagerank_score"]) for n, vals in pr_res.items()}
        scores = [
            SidecarGraphNodeScore(
                node_id=nid,
                score=round(pr_by_node.get(nid, 0.0), 8),
            )
            for nid in ordered_nodes
        ]
        diag: dict[str, Any] = {
            "view": view_desc,
            "mode": "TEMPORAL_PAGERANK",
            "damping": damping,
            "active_edges": int(view.count_edges()),
            "rolling_snapshots": rolling_snapshots,
        }
        return SidecarGraphScienceResponse(
            algo=req.algo,
            engine="raphtory",
            node_count=len(ordered_nodes),
            edge_count=len(req.edges),
            scores=scores,
            diagnostics_json=diag,
            duration_ms=0,
        )

    # TEMPORAL_MOTIF (3-node temporal motif counting)
    default_delta = (
        max(1, max(timestamps) - min(timestamps) + 1)
        if len(timestamps) >= 2
        else 86_400_000
    )
    delta = int(req.params.get("delta", default_delta))
    if delta <= 0:
        raise SidecarError(400, "INVALID_ARGUMENT", "motif delta must be > 0")

    global_motifs = [int(x) for x in ra.global_temporal_three_node_motif(view, delta=delta)]
    local_res: Any = ra.local_temporal_three_node_motifs(view, delta=delta)
    local_by_node: dict[str, list[int]] = {}
    for n, vals in local_res.items():
        raw_cnts = vals.get("motif_counter", []) if isinstance(vals, dict) else vals
        local_by_node[n.name] = [int(c) for c in raw_cnts]

    scores = [
        SidecarGraphNodeScore(
            node_id=nid,
            score=float(sum(local_by_node.get(nid, []))),
        )
        for nid in ordered_nodes
    ]
    diag = {
        "view": view_desc,
        "mode": "TEMPORAL_MOTIF",
        "delta": delta,
        "active_edges": int(view.count_edges()),
        "total_motifs": int(sum(global_motifs)),
        "global_motif_counts": global_motifs,
        "rolling_snapshots": rolling_snapshots,
    }
    return SidecarGraphScienceResponse(
        algo=req.algo,
        engine="raphtory",
        node_count=len(ordered_nodes),
        edge_count=len(req.edges),
        scores=scores,
        diagnostics_json=diag,
        duration_ms=0,
    )

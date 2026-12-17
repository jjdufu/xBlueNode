from __future__ import annotations

import asyncio
import time

from fastapi import APIRouter, Request

from graph_algo.hypernetx_runner import run_hypernetx_algo
from graph_algo.igraph_runner import run_igraph_algo
from graph_algo.raphtory_runner import run_raphtory_algo
from graph_algo.sbm_runner import run_nested_sbm
from schemas import SidecarGraphScienceRequest, SidecarGraphScienceResponse
from security import SidecarError, validate_tenant_id

router = APIRouter(prefix="/graph/science", tags=["graph_algo"])


def _verify_tenant(request: Request, body_tenant: str) -> str:
    raw_hdr = request.headers.get("x-axpoint-tenant", "").strip()
    clean_body = validate_tenant_id(body_tenant)
    if raw_hdr:
        hdr_tenant = validate_tenant_id(raw_hdr)
        if hdr_tenant != clean_body:
            raise SidecarError(
                403,
                "PERMISSION_DENIED",
                "x-axpoint-tenant header does not match request tenant_id",
            )
    return clean_body


def _dispatch_graph_science(req: SidecarGraphScienceRequest) -> SidecarGraphScienceResponse:
    t0 = time.perf_counter()
    algo = req.algo
    has_temporal_edges = any(e.event_ts is not None for e in req.edges)
    has_temporal_params = any(
        k in req.params and req.params[k] is not None
        for k in ("at", "window", "start", "end", "rolling", "delta")
    ) or str(req.params.get("mode", "")).strip().upper() == "TEMPORAL_PAGERANK"

    if algo == "NESTED_SBM":
        res = run_nested_sbm(req)
    elif algo == "HYPERGRAPH_CENTRALITY":
        res = run_hypernetx_algo(req)
    elif algo == "TEMPORAL_MOTIF" or (
        algo == "PAGERANK" and (has_temporal_edges or has_temporal_params)
    ):
        res = run_raphtory_algo(req)
    else:
        res = run_igraph_algo(req)

    elapsed_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return res.model_copy(update={"duration_ms": elapsed_ms})


@router.post("/run", response_model=SidecarGraphScienceResponse)
async def post_graph_science_run(
    request: Request, req: SidecarGraphScienceRequest
) -> SidecarGraphScienceResponse:
    """Execute igraph/leidenalg, Raphtory, HyperNetX, or Nested SBM graph science algorithms."""
    _verify_tenant(request, req.tenant_id)
    if req.timeout_sec < 1 or req.timeout_sec > 120:
        raise SidecarError(400, "INVALID_ARGUMENT", "timeout_sec must be between 1 and 120")

    try:
        return await asyncio.wait_for(
            asyncio.to_thread(_dispatch_graph_science, req),
            timeout=float(req.timeout_sec),
        )
    except TimeoutError as exc:
        raise SidecarError(
            504,
            "UPSTREAM_TIMEOUT",
            f"graph science algorithm {req.algo} exceeded timeout_sec={req.timeout_sec}",
        ) from exc

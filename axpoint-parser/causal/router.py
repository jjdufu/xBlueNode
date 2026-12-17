from __future__ import annotations

from fastapi import APIRouter, Request

from schemas import (
    CausalDiscoverRequest,
    CausalDiscoverResponse,
    CausalRcaRequest,
    CausalRcaResponse,
    InfluenceDiagramRequest,
    InfluenceDiagramResponse,
)
from security import SidecarError, validate_tenant_id

router = APIRouter(prefix="/causal", tags=["causal"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


@router.post("/discover", response_model=CausalDiscoverResponse)
async def post_causal_discover(
    request: Request, req: CausalDiscoverRequest
) -> CausalDiscoverResponse:
    """L28 contract stub for Tigramite PCMCI+ / LPCMCI temporal causal discovery (Step 48)."""
    _header_tenant(request)
    _ = req
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /causal/discover contract stub; causal discovery engine lands in Step 48",
    )


@router.post("/rca", response_model=CausalRcaResponse)
async def post_causal_rca(request: Request, req: CausalRcaRequest) -> CausalRcaResponse:
    """L28 contract stub for DoWhy-GCM counterfactual root-cause attribution (Step 48)."""
    _header_tenant(request)
    _ = req
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /causal/rca contract stub; causal RCA engine lands in Step 48",
    )


@router.post("/influence-diagram", response_model=InfluenceDiagramResponse)
async def post_causal_influence_diagram(
    request: Request, req: InfluenceDiagramRequest
) -> InfluenceDiagramResponse:
    """L28 contract stub for pyAgrum MEU Bayesian influence diagram inference (Step 48)."""
    _header_tenant(request)
    _ = req
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /causal/influence-diagram contract stub; influence engine lands in Step 48",
    )

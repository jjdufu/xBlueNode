from __future__ import annotations

import asyncio

from fastapi import APIRouter, Request

from causal.dowhy_rca import run_causal_rca
from causal.pyagrum_decision import run_influence_diagram
from causal.tigramite_discovery import run_causal_discover
from schemas import (
    CausalDiscoverRequest,
    CausalDiscoverResponse,
    CausalRcaRequest,
    CausalRcaResponse,
    InfluenceDiagramRequest,
    InfluenceDiagramResponse,
)
from security import validate_tenant_id

router = APIRouter(prefix="/causal", tags=["causal"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


@router.post("/discover", response_model=CausalDiscoverResponse)
async def post_causal_discover(
    request: Request, req: CausalDiscoverRequest
) -> CausalDiscoverResponse:
    """Run Tigramite PCMCI+ / LPCMCI lagged causal discovery on tenant DuckLake panel."""
    tenant_id = _header_tenant(request)
    return await asyncio.to_thread(run_causal_discover, tenant_id, req)


@router.post("/rca", response_model=CausalRcaResponse)
async def post_causal_rca(request: Request, req: CausalRcaRequest) -> CausalRcaResponse:
    """Run DoWhy-GCM counterfactual anomaly or distribution-shift root-cause attribution."""
    tenant_id = _header_tenant(request)
    return await asyncio.to_thread(run_causal_rca, tenant_id, req)


@router.post("/influence-diagram", response_model=InfluenceDiagramResponse)
async def post_causal_influence_diagram(
    request: Request, req: InfluenceDiagramRequest
) -> InfluenceDiagramResponse:
    """Run pyAgrum LIMID Shafer-Shenoy MEU inference on a declarative influence diagram."""
    tenant_id = _header_tenant(request)
    return await asyncio.to_thread(run_influence_diagram, tenant_id, req)

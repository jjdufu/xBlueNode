from __future__ import annotations

from fastapi import APIRouter, Request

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


@router.post("/run", response_model=SidecarGraphScienceResponse)
async def post_graph_science_run(
    request: Request, req: SidecarGraphScienceRequest
) -> SidecarGraphScienceResponse:
    """L28 contract stub for igraph / leidenalg / Raphtory / HyperNetX (Step 47)."""
    _verify_tenant(request, req.tenant_id)
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /graph/science/run contract stub; scientific graph engine lands in Step 47",
    )

from __future__ import annotations

from fastapi import APIRouter, Request

from schemas import (
    FmuSimulateRequest,
    FmuSimulateResponse,
    IndustryPhysicsRequest,
    IndustryPhysicsResponse,
)
from security import SidecarError, validate_tenant_id

router = APIRouter(prefix="/twin", tags=["twin"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


def _verify_enabled_pack(request: Request, pack_id: str) -> str:
    hdr_val = (
        request.headers.get("x-axpoint-enabled-pack", "").strip()
        or request.headers.get("x-axpoint-pack-enabled", "").strip()
    )
    if not hdr_val or hdr_val != pack_id.strip():
        raise SidecarError(
            403,
            "PERMISSION_DENIED",
            "Missing or mismatched X-AxPoint-Enabled-Pack header for industry physics pack",
        )
    return hdr_val


@router.post("/fmu/simulate", response_model=FmuSimulateResponse)
async def post_twin_fmu_simulate(
    request: Request, req: FmuSimulateRequest
) -> FmuSimulateResponse:
    """L28 contract stub for FMPy FMI 2.0/3.0 co-simulation (Step 48)."""
    _header_tenant(request)
    _ = req
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /twin/fmu/simulate contract stub; FMU co-simulation engine lands in Step 48",
    )


@router.post("/industry/run", response_model=IndustryPhysicsResponse)
async def post_twin_industry_run(
    request: Request, req: IndustryPhysicsRequest
) -> IndustryPhysicsResponse:
    """L28 contract stub for tenant-gated pandapower / PySD / SimPy engines (Step 48)."""
    _header_tenant(request)
    _verify_enabled_pack(request, req.pack_id)
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /twin/industry/run contract stub; industry physics engine lands in Step 48",
    )

from __future__ import annotations

import asyncio

from fastapi import APIRouter, Request

from schemas import (
    FmuSimulateRequest,
    FmuSimulateResponse,
    IndustryPhysicsRequest,
    IndustryPhysicsResponse,
)
from security import SidecarError, validate_tenant_id
from twin.fmu_runner import run_fmu_simulate
from twin.industry_physics import run_industry_physics

router = APIRouter(prefix="/twin", tags=["twin"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


def _verify_enabled_pack(request: Request, pack_id: str) -> str:
    """Strictly verify X-AxPoint-Pack-Enabled and X-AxPoint-Enabled-Pack headers."""
    target_pack = pack_id.strip()
    pack_enabled_hdr = request.headers.get("x-axpoint-pack-enabled", "").strip()
    enabled_pack_hdr = request.headers.get("x-axpoint-enabled-pack", "").strip()

    if not target_pack:
        raise SidecarError(
            403,
            "PACK_DISABLED",
            "Missing pack_id for industry physics pack",
        )
    if pack_enabled_hdr.lower() in {"false", "0", "no", "off"}:
        raise SidecarError(
            403,
            "PACK_DISABLED",
            f"Extension pack {target_pack!r} is disabled for this tenant",
        )
    if not pack_enabled_hdr and not enabled_pack_hdr:
        raise SidecarError(
            403,
            "PACK_DISABLED",
            "Missing X-AxPoint-Pack-Enabled / X-AxPoint-Enabled-Pack header",
        )
    if enabled_pack_hdr and enabled_pack_hdr != target_pack:
        raise SidecarError(
            403,
            "PACK_DISABLED",
            f"Mismatched X-AxPoint-Enabled-Pack header for pack {target_pack!r}",
        )
    if (
        pack_enabled_hdr
        and pack_enabled_hdr.lower() not in {"true", "1", "yes", "on"}
        and pack_enabled_hdr != target_pack
    ):
        raise SidecarError(
            403,
            "PACK_DISABLED",
            f"Mismatched X-AxPoint-Pack-Enabled header for pack {target_pack!r}",
        )
    if pack_enabled_hdr.lower() in {"true", "1", "yes", "on"} and not enabled_pack_hdr:
        raise SidecarError(
            403,
            "PACK_DISABLED",
            "X-AxPoint-Pack-Enabled=true requires matching X-AxPoint-Enabled-Pack header",
        )
    return enabled_pack_hdr or target_pack


@router.post("/fmu/simulate", response_model=FmuSimulateResponse)
async def post_twin_fmu_simulate(
    request: Request, req: FmuSimulateRequest
) -> FmuSimulateResponse:
    """Run FMPy FMI 2.0/3.0 co-simulation in a tenant-isolated temporary sandbox."""
    tenant_id = _header_tenant(request)
    return await asyncio.to_thread(run_fmu_simulate, tenant_id, req)


@router.post("/industry/run", response_model=IndustryPhysicsResponse)
async def post_twin_industry_run(
    request: Request, req: IndustryPhysicsRequest
) -> IndustryPhysicsResponse:
    """Run tenant-gated Pandapower / PySD / SimPy industry physics simulation."""
    tenant_id = _header_tenant(request)
    _verify_enabled_pack(request, req.pack_id)
    return await asyncio.to_thread(run_industry_physics, tenant_id, req)

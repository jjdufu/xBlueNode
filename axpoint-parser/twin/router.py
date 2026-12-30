from __future__ import annotations

import asyncio

from fastapi import APIRouter, Request

from schemas import (
    FmuSimulateRequest,
    FmuSimulateResponse,
    IndustryPhysicsRequest,
    IndustryPhysicsResponse,
)
from security import verify_enabled_pack, verify_tenant_header
from twin.fmu_runner import run_fmu_simulate
from twin.industry_physics import run_industry_physics

router = APIRouter(prefix="/twin", tags=["twin"])


@router.post("/fmu/simulate", response_model=FmuSimulateResponse)
async def post_twin_fmu_simulate(
    request: Request, req: FmuSimulateRequest
) -> FmuSimulateResponse:
    """Run FMPy FMI 2.0/3.0 co-simulation in a tenant-isolated temporary sandbox."""
    tenant_id = verify_tenant_header(request)
    return await asyncio.to_thread(run_fmu_simulate, tenant_id, req)


@router.post("/industry/run", response_model=IndustryPhysicsResponse)
async def post_twin_industry_run(
    request: Request, req: IndustryPhysicsRequest
) -> IndustryPhysicsResponse:
    """Run tenant-gated Pandapower / PySD / SimPy industry physics simulation."""
    tenant_id = verify_tenant_header(request)
    verify_enabled_pack(request, req.pack_id, required=True)
    return await asyncio.to_thread(run_industry_physics, tenant_id, req)

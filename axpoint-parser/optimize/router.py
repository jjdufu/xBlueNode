from __future__ import annotations

import asyncio

from fastapi import APIRouter, Request

from optimize.cpsat_solver import solve_cpsat, solve_vrp
from optimize.mip_solver import solve_highs_mip, solve_scip_minlp
from optimize.nmpc_solver import solve_casadi_nmpc
from schemas import OptimizeSolveRequest, OptimizeSolveResponse
from security import SidecarError, validate_tenant_id

router = APIRouter(prefix="/optimize", tags=["optimize"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


def dispatch_optimize_solve(
    tenant_id: str, req: OptimizeSolveRequest
) -> OptimizeSolveResponse:
    """Dispatch prescriptive optimization request to the configured mathematical solver."""
    validate_tenant_id(tenant_id)
    if req.solver_kind == "ORTOOLS_CPSAT":
        return solve_cpsat(req)
    if req.solver_kind == "ORTOOLS_VRP":
        return solve_vrp(req)
    if req.solver_kind == "HIGHS_MIP":
        return solve_highs_mip(req)
    if req.solver_kind == "SCIP_MINLP":
        return solve_scip_minlp(req)
    if req.solver_kind == "CASADI_NMPC":
        return solve_casadi_nmpc(req)
    raise SidecarError(
        400,
        "INVALID_ARGUMENT",
        f"unsupported solver_kind: {req.solver_kind!r}",
    )


@router.post("/solve", response_model=OptimizeSolveResponse)
async def post_optimize_solve(
    request: Request, req: OptimizeSolveRequest
) -> OptimizeSolveResponse:
    """Solve prescriptive AxSim optimization via OR-Tools / HiGHS / SCIP / CasADi."""
    tenant_id = _header_tenant(request)
    return await asyncio.to_thread(dispatch_optimize_solve, tenant_id, req)

from __future__ import annotations

from fastapi import APIRouter, Request

from schemas import OptimizeSolveRequest, OptimizeSolveResponse
from security import SidecarError, validate_tenant_id

router = APIRouter(prefix="/optimize", tags=["optimize"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


@router.post("/solve", response_model=OptimizeSolveResponse)
async def post_optimize_solve(
    request: Request, req: OptimizeSolveRequest
) -> OptimizeSolveResponse:
    """L28 contract stub for OR-Tools / HiGHS / SCIP / CasADi solvers (Step 48)."""
    _header_tenant(request)
    _ = req
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /optimize/solve contract stub; prescriptive optimizer lands in Step 48",
    )

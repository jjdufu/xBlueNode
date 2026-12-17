from __future__ import annotations

from fastapi import APIRouter, Request

from schemas import ForecastRunRequest, ForecastRunResponse
from security import SidecarError, validate_tenant_id

router = APIRouter(prefix="/forecast", tags=["forecast"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


@router.post("/run", response_model=ForecastRunResponse)
async def post_forecast_run(request: Request, req: ForecastRunRequest) -> ForecastRunResponse:
    """L28 contract stub for StatsForecast / MAPIE / HierarchicalForecast (Step 47)."""
    _header_tenant(request)
    _ = req
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /forecast/run contract stub; forecasting engine lands in Step 47",
    )

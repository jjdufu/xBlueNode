from __future__ import annotations

import asyncio

from fastapi import APIRouter, Request

from forecast.engine import run_forecast
from schemas import ForecastRunRequest, ForecastRunResponse
from security import validate_tenant_id

router = APIRouter(prefix="/forecast", tags=["forecast"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


@router.post("/run", response_model=ForecastRunResponse)
async def post_forecast_run(request: Request, req: ForecastRunRequest) -> ForecastRunResponse:
    """Execute StatsForecast / LightGBM-Conformal + HierarchicalForecast MinT reconciliation."""
    tenant_id = _header_tenant(request)
    return await asyncio.to_thread(run_forecast, req, tenant_id=tenant_id)

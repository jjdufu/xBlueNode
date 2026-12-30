from __future__ import annotations

import asyncio

from fastapi import APIRouter, Query, Request

from er.specs import MAX_ER_TIMEOUT_SEC
from er.splink_engine import run_probabilistic_er
from schemas import SidecarErLinkRequest, SidecarErLinkResponse
from security import SidecarError, verify_tenant_header

router = APIRouter(prefix="/er", tags=["er"])


@router.post("/link", response_model=SidecarErLinkResponse)
async def post_er_link(
    request: Request,
    req: SidecarErLinkRequest,
    timeout_sec: int = Query(default=60, ge=1, le=MAX_ER_TIMEOUT_SEC),
) -> SidecarErLinkResponse:
    """Execute Splink Fellegi-Sunter probabilistic entity resolution over DuckDB."""
    verify_tenant_header(request, req.tenant_id)
    allow_raw_pii = request.headers.get("x-axpoint-pii-raw", "").strip().lower() == "true"

    try:
        return await asyncio.wait_for(
            asyncio.to_thread(
                run_probabilistic_er,
                req,
                timeout_sec=timeout_sec,
                allow_raw_pii=allow_raw_pii,
            ),
            timeout=float(timeout_sec),
        )
    except TimeoutError as exc:
        raise SidecarError(
            504,
            "UPSTREAM_TIMEOUT",
            f"probabilistic ER execution exceeded timeout_sec={timeout_sec}",
        ) from exc

from __future__ import annotations

import asyncio

from fastapi import APIRouter, Query, Request

from er.specs import MAX_ER_TIMEOUT_SEC
from er.splink_engine import run_probabilistic_er
from schemas import SidecarErLinkRequest, SidecarErLinkResponse
from security import SidecarError, validate_tenant_id

router = APIRouter(prefix="/er", tags=["er"])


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


@router.post("/link", response_model=SidecarErLinkResponse)
async def post_er_link(
    request: Request,
    req: SidecarErLinkRequest,
    timeout_sec: int = Query(default=60, ge=1, le=MAX_ER_TIMEOUT_SEC),
) -> SidecarErLinkResponse:
    """Execute Splink Fellegi-Sunter probabilistic entity resolution over DuckDB."""
    _verify_tenant(request, req.tenant_id)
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

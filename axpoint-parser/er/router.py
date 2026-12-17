from __future__ import annotations

from fastapi import APIRouter, Request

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
async def post_er_link(request: Request, req: SidecarErLinkRequest) -> SidecarErLinkResponse:
    """L28 contract stub for Splink probabilistic entity resolution (Step 47)."""
    _verify_tenant(request, req.tenant_id)
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /er/link contract stub; probabilistic ER engine lands in Step 47",
    )

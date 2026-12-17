from __future__ import annotations

from fastapi import APIRouter, Request

from schemas import (
    OntologyExportRequest,
    OntologyExportResponse,
    OntologyImportRequest,
    OntologyImportResponse,
)
from security import SidecarError, validate_tenant_id

router = APIRouter(prefix="/ontology", tags=["ontology"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


@router.post("/export", response_model=OntologyExportResponse)
async def post_ontology_export(
    request: Request, req: OntologyExportRequest
) -> OntologyExportResponse:
    """L28 contract stub for LinkML / OWL / JSON Schema / SHACL export (Step 47)."""
    _header_tenant(request)
    _ = req
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /ontology/export contract stub; LinkML exporter lands in Step 47",
    )


@router.post("/import", response_model=OntologyImportResponse)
async def post_ontology_import(
    request: Request, req: OntologyImportRequest
) -> OntologyImportResponse:
    """L28 contract stub for LinkML / OWL import into PROPOSED SchemaDoc (Step 47)."""
    _header_tenant(request)
    _ = req
    raise SidecarError(
        501,
        "ENGINE_NOT_INSTALLED",
        "POST /ontology/import contract stub; LinkML importer lands in Step 47",
    )

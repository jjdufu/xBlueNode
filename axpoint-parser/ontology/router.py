from __future__ import annotations

import asyncio

from fastapi import APIRouter, Request

from ontology.linkml_bridge import export_ontology, import_ontology
from schemas import (
    OntologyExportRequest,
    OntologyExportResponse,
    OntologyImportRequest,
    OntologyImportResponse,
)
from security import validate_tenant_id

router = APIRouter(prefix="/ontology", tags=["ontology"])


def _header_tenant(request: Request) -> str:
    raw = request.headers.get("x-axpoint-tenant", "default").strip() or "default"
    return validate_tenant_id(raw)


@router.post("/export", response_model=OntologyExportResponse)
async def post_ontology_export(
    request: Request, req: OntologyExportRequest
) -> OntologyExportResponse:
    """Export SchemaDoc to LinkML YAML, OWL Turtle, JSON Schema, or SHACL."""
    _header_tenant(request)
    return await asyncio.to_thread(export_ontology, req)


@router.post("/import", response_model=OntologyImportResponse)
async def post_ontology_import(
    request: Request, req: OntologyImportRequest
) -> OntologyImportResponse:
    """Import LinkML YAML, OWL Turtle, JSON Schema, or SHACL into PROPOSED SchemaDoc."""
    _header_tenant(request)
    return await asyncio.to_thread(import_ontology, req)

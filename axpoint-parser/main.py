from __future__ import annotations

import asyncio
import logging
import os
import time
from collections.abc import AsyncIterator, Callable, Mapping
from contextlib import asynccontextmanager
from typing import Annotated, Any, TypeVar

import orjson
from fastapi import FastAPI, File, Form, Query, Request, UploadFile
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse, Response
from starlette.exceptions import HTTPException as StarletteHTTPException

from causal.router import router as causal_router
from charts import render_chart_bytes, shutdown_chart_pool
from connectors.base import arrow_table_to_preview
from connectors.mqtt_stream import shutdown_mqtt_subscriber_pool
from connectors.registry import create_connector, list_connector_specs
from er.router import router as er_router
from exporters import export_document, normalize_export_format
from forecast.router import router as forecast_router
from graph_algo.router import router as graph_algo_router
from lake.decompose import preview_wide_table_decomposition
from lake.maintenance import run_maintenance
from lake.reference import install_reference_dataset, list_reference_catalog
from lake.writer import (
    commit_staging,
    drop_lake_table,
    list_snapshots,
    materialize_derived_view,
    preview_lake,
    sync_dataset,
)
from ontology.router import router as ontology_router
from optimize.router import router as optimize_router
from parsers.engine import (
    parse_bytes_to_markdown,
    parse_preview,
    parse_unified,
    parse_unified_by_path,
)
from pii import analyze_texts, anonymize_texts
from schemas import (
    CommitStagingRequest,
    ConnectorActionRequest,
    ConnectorPreviewRequest,
    ConnectorSpecModel,
    DecomposePreviewRequest,
    DecomposePreviewResponse,
    DiscoveredObject,
    DropLakeTableRequest,
    InstallReferenceRequest,
    LakeMaintenanceRequest,
    LakeMaintenanceResult,
    LakePreviewRequest,
    LakeSnapshotInfo,
    MaterializeRequest,
    ParseByPathRequest,
    ParseResponse,
    PiiAnalyzeRequest,
    PiiAnalyzeResponse,
    PiiAnonymizeRequest,
    PiiAnonymizeResponse,
    PreviewResponse,
    ReferenceDatasetSpec,
    RenderChartRequest,
    SidecarExportRequest,
    SidecarExportResponse,
    SyncRequest,
    SyncResult,
    TestResult,
    UnifiedParseResponse,
)
from scoring import (
    SidecarScoreEvaluateRequest,
    SidecarScoreEvaluateResponse,
    SidecarScoreTrainRequest,
    SidecarScoreTrainResponse,
    evaluate_tabular_score,
    train_purged_ranker,
)
from security import (
    InternalTokenMiddleware,
    SidecarError,
    configure_logging,
    error_json_response,
    read_limited,
    verify_enabled_pack,
    verify_tenant_header,
)
from settings import get_model_path, get_parse_timeout_s
from twin.router import router as twin_router

configure_logging()
logger = logging.getLogger(__name__)

_STATUS_ERROR_CODES: dict[int, str] = {
    400: "INVALID_ARGUMENT",
    401: "TOKEN_INVALID",
    403: "PERMISSION_DENIED",
    404: "ROUTE_NOT_FOUND",
    405: "ROUTE_NOT_FOUND",
    409: "CONFLICT",
    413: "UPLOAD_TOO_LARGE",
    415: "UNSUPPORTED_FORMAT",
    422: "PARSE_FAILED",
    429: "RATE_LIMITED",
    501: "ENGINE_NOT_INSTALLED",
    502: "UPSTREAM_PARSER",
    504: "UPSTREAM_TIMEOUT",
}


@asynccontextmanager
async def _lifespan(_app: FastAPI) -> AsyncIterator[None]:
    os.environ.setdefault("HF_HUB_OFFLINE", "1")
    if (get_model_path() / "mineru").is_dir():
        os.environ.setdefault("MINERU_MODEL_SOURCE", "local")
    yield
    await asyncio.to_thread(shutdown_mqtt_subscriber_pool)
    await asyncio.to_thread(shutdown_chart_pool)


app = FastAPI(
    title="AxPoint Document & Data Parser Sidecar",
    version="0.5.0",
    lifespan=_lifespan,
)
app.add_middleware(InternalTokenMiddleware)
app.include_router(er_router)
app.include_router(ontology_router)
app.include_router(forecast_router)
app.include_router(graph_algo_router)
app.include_router(causal_router)
app.include_router(optimize_router)
app.include_router(twin_router)


@app.exception_handler(SidecarError)
async def handle_sidecar_error(request: Request, exc: SidecarError) -> JSONResponse:
    return error_json_response(
        status_code=exc.status_code,
        error_code=exc.error_code,
        message=exc.message,
        request=request,
    )


@app.exception_handler(StarletteHTTPException)
async def handle_http_exception(request: Request, exc: StarletteHTTPException) -> JSONResponse:
    if isinstance(exc.detail, Mapping) and "error_code" in exc.detail:
        error_code = str(exc.detail["error_code"])
        message = str(exc.detail.get("message", ""))
    else:
        error_code = _STATUS_ERROR_CODES.get(
            exc.status_code, "INTERNAL" if exc.status_code >= 500 else "INVALID_ARGUMENT"
        )
        message = "internal error" if exc.status_code >= 500 else str(exc.detail)
    return error_json_response(
        status_code=exc.status_code,
        error_code=error_code,
        message=message,
        request=request,
    )


@app.exception_handler(RequestValidationError)
async def handle_validation_error(request: Request, exc: RequestValidationError) -> JSONResponse:
    errors = exc.errors()
    summary = "; ".join(
        f"{'.'.join(str(loc) for loc in err.get('loc', ()))}: {err.get('msg', 'invalid')}"
        for err in errors
    )
    return error_json_response(
        status_code=400,
        error_code="INVALID_ARGUMENT",
        message=summary or "invalid request parameters",
        request=request,
    )


@app.exception_handler(Exception)
async def handle_unexpected_exception(request: Request, exc: Exception) -> JSONResponse:
    logger.exception("Unhandled sidecar exception on %s: %s", request.url.path, type(exc).__name__)
    return error_json_response(
        status_code=500,
        error_code="INTERNAL",
        message="internal error",
        request=request,
    )


_T = TypeVar("_T")


async def _run_blocking(
    fn: Callable[..., _T],
    *args: Any,
    timeout_s: float | None = None,
    **kwargs: Any,
) -> _T:
    """Run synchronous I/O or CPU work on a worker thread with a bounded timeout."""
    limit = float(timeout_s if timeout_s is not None else get_parse_timeout_s())
    eff_limit = max(1.0, limit)
    try:
        return await asyncio.wait_for(
            asyncio.to_thread(fn, *args, **kwargs),
            timeout=eff_limit,
        )
    except TimeoutError as exc:
        raise SidecarError(
            504,
            "UPSTREAM_TIMEOUT",
            f"operation timed out after {int(eff_limit)}s",
        ) from exc


def _header_tenant(request: Request) -> str:
    return verify_tenant_header(request)


def _header_timezone(request: Request) -> str:
    return request.headers.get("x-axpoint-timezone", "Asia/Shanghai").strip() or "Asia/Shanghai"


def _header_enabled_pack(request: Request, body_enabled_pack: str | None = None) -> str | None:
    """Extract verified X-AxPoint-Enabled-Pack strictly from HTTP header (never body-forged)."""
    return verify_enabled_pack(request, body_enabled_pack, required=False)


@app.get("/health")
def health() -> dict[str, object]:
    model_path = get_model_path()
    easyocr_ready = (model_path / "easyocr").is_dir()
    return {
        "status": "ok",
        "service": "axpoint-parser",
        "version": app.version,
        "model_path": str(model_path),
        "model_dir": str(model_path),
        "easyocr_models_present": easyocr_ready,
        "model_dir_ready": model_path.exists(),
    }


@app.post("/parse", response_model=ParseResponse)
async def parse_document(
    file: Annotated[UploadFile, File(...)],
    parser_engine: Annotated[str | None, Form()] = None,
) -> ParseResponse:
    raw = await read_limited(file)
    if not raw:
        raise SidecarError(400, "INVALID_ARGUMENT", "Uploaded file is empty")
    title, markdown, engine = await _run_blocking(
        parse_bytes_to_markdown,
        file.filename or "document.txt",
        raw,
        parser_engine=parser_engine,
    )
    return ParseResponse(title=title, markdown=markdown, engine=engine)


def _merge_parse_options(
    options: str | None,
    *,
    log_format: str | None = None,
    json_explode: str | None = None,
    ocr: str | None = None,
    record_tag: str | None = None,
    split_by: str | None = None,
    parse_nested_json: str | None = None,
    parser_engine: str | None = None,
) -> dict[str, str]:
    merged_opts: dict[str, str] = {}
    if options:
        try:
            parsed_opts = orjson.loads(options)
        except orjson.JSONDecodeError as exc:
            raise SidecarError(400, "INVALID_ARGUMENT", f"invalid options JSON: {exc}") from exc
        if not isinstance(parsed_opts, dict):
            raise SidecarError(400, "INVALID_ARGUMENT", "options must be a JSON object")
        for k, v in parsed_opts.items():
            if v is not None:
                merged_opts[str(k)] = str(v)

    for key, val in (
        ("log_format", log_format),
        ("json_explode", json_explode),
        ("ocr", ocr),
        ("record_tag", record_tag),
        ("split_by", split_by),
        ("parse_nested_json", parse_nested_json),
        ("parser_engine", parser_engine),
    ):
        if val is not None and val != "":
            merged_opts[key] = val
    return merged_opts


@app.post("/parse/unified", response_model=UnifiedParseResponse)
async def parse_unified_endpoint(
    request: Request,
    file: Annotated[UploadFile, File(...)],
    options: Annotated[str | None, Form()] = None,
    log_format: Annotated[str | None, Form()] = None,
    json_explode: Annotated[str | None, Form()] = None,
    ocr: Annotated[str | None, Form()] = None,
    record_tag: Annotated[str | None, Form()] = None,
    split_by: Annotated[str | None, Form()] = None,
    parse_nested_json: Annotated[str | None, Form()] = None,
    parser_engine: Annotated[str | None, Form()] = None,
) -> UnifiedParseResponse:
    tenant_id = _header_tenant(request)
    tz = _header_timezone(request)
    raw = await read_limited(file)
    if not raw:
        raise SidecarError(400, "INVALID_ARGUMENT", "Uploaded file is empty")

    merged_opts = _merge_parse_options(
        options,
        log_format=log_format,
        json_explode=json_explode,
        ocr=ocr,
        record_tag=record_tag,
        split_by=split_by,
        parse_nested_json=parse_nested_json,
        parser_engine=parser_engine,
    )

    return await _run_blocking(
        parse_unified,
        file.filename or "document.txt",
        raw,
        tenant_id=tenant_id,
        timezone=tz,
        options=merged_opts,
    )


@app.post("/parse/unified_by_path", response_model=UnifiedParseResponse)
async def parse_unified_by_path_endpoint(
    request: Request,
    body: ParseByPathRequest,
) -> UnifiedParseResponse:
    tenant_id = _header_tenant(request)
    tz = _header_timezone(request)
    return await _run_blocking(
        parse_unified_by_path,
        body.relative_path,
        body.filename,
        tenant_id=tenant_id,
        timezone=tz,
        options=body.options,
    )


@app.post("/parse/preview", response_model=UnifiedParseResponse)
async def parse_preview_endpoint(
    request: Request,
    file: Annotated[UploadFile, File(...)],
    options: Annotated[str | None, Form()] = None,
    log_format: Annotated[str | None, Form()] = None,
    json_explode: Annotated[str | None, Form()] = None,
    ocr: Annotated[str | None, Form()] = None,
    record_tag: Annotated[str | None, Form()] = None,
    split_by: Annotated[str | None, Form()] = None,
    parse_nested_json: Annotated[str | None, Form()] = None,
    parser_engine: Annotated[str | None, Form()] = None,
) -> UnifiedParseResponse:
    tenant_id = _header_tenant(request)
    tz = _header_timezone(request)
    raw = await read_limited(file)
    if not raw:
        raise SidecarError(400, "INVALID_ARGUMENT", "Uploaded file is empty")

    merged_opts = _merge_parse_options(
        options,
        log_format=log_format,
        json_explode=json_explode,
        ocr=ocr,
        record_tag=record_tag,
        split_by=split_by,
        parse_nested_json=parse_nested_json,
        parser_engine=parser_engine,
    )

    return await _run_blocking(
        parse_preview,
        file.filename or "document.txt",
        raw,
        tenant_id=tenant_id,
        timezone=tz,
        options=merged_opts,
    )


def _run_connector_test(
    req: ConnectorActionRequest,
    *,
    tenant_id: str,
    enabled_pack: str | None,
) -> TestResult:
    t0 = time.perf_counter()
    conn = create_connector(
        req.connector_type,
        req.config,
        req.secrets,
        allow_private_network=req.allow_private_network,
        tenant_id=tenant_id,
        enabled_pack=enabled_pack,
    )
    try:
        ok, msg = conn.test()
    finally:
        conn.close()
    latency_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return TestResult(ok=ok, message=msg, latency_ms=latency_ms)


def _run_connector_discover(
    req: ConnectorActionRequest,
    *,
    tenant_id: str,
    enabled_pack: str | None,
) -> list[DiscoveredObject]:
    conn = create_connector(
        req.connector_type,
        req.config,
        req.secrets,
        allow_private_network=req.allow_private_network,
        tenant_id=tenant_id,
        enabled_pack=enabled_pack,
    )
    try:
        return conn.discover()
    finally:
        conn.close()


def _run_connector_preview(
    req: ConnectorPreviewRequest,
    *,
    tenant_id: str,
    tz: str,
    enabled_pack: str | None,
) -> PreviewResponse:
    conn = create_connector(
        req.connector_type,
        req.config,
        req.secrets,
        allow_private_network=req.allow_private_network,
        tenant_id=tenant_id,
        enabled_pack=enabled_pack,
    )
    try:
        arrow_tbl = conn.preview(req.ref, req.limit)
    finally:
        conn.close()
    return arrow_table_to_preview(arrow_tbl, limit=req.limit, timezone_str=tz)


@app.get("/connectors/types", response_model=list[ConnectorSpecModel])
async def get_connector_types(request: Request) -> list[ConnectorSpecModel]:
    _header_tenant(request)
    return list_connector_specs()


@app.post("/connectors/test", response_model=TestResult)
async def post_connector_test(request: Request, req: ConnectorActionRequest) -> TestResult:
    tenant_id = _header_tenant(request)
    enabled_pack = _header_enabled_pack(request, req.enabled_pack)
    return await _run_blocking(
        _run_connector_test,
        req,
        tenant_id=tenant_id,
        enabled_pack=enabled_pack,
    )


@app.post("/connectors/discover", response_model=list[DiscoveredObject])
async def post_connector_discover(
    request: Request, req: ConnectorActionRequest
) -> list[DiscoveredObject]:
    tenant_id = _header_tenant(request)
    enabled_pack = _header_enabled_pack(request, req.enabled_pack)
    return await _run_blocking(
        _run_connector_discover,
        req,
        tenant_id=tenant_id,
        enabled_pack=enabled_pack,
    )


@app.post("/connectors/preview", response_model=PreviewResponse)
async def post_connector_preview(request: Request, req: ConnectorPreviewRequest) -> PreviewResponse:
    tenant_id = _header_tenant(request)
    tz = _header_timezone(request)
    enabled_pack = _header_enabled_pack(request, req.enabled_pack)
    return await _run_blocking(
        _run_connector_preview,
        req,
        tenant_id=tenant_id,
        tz=tz,
        enabled_pack=enabled_pack,
    )


@app.post(
    "/connectors/sync",
    response_model=SyncResult,
    response_model_by_alias=True,
)
async def post_connector_sync(request: Request, req: SyncRequest) -> SyncResult:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    tz = _header_timezone(request)
    enabled_pack = _header_enabled_pack(request, req.enabled_pack)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant, "enabled_pack": enabled_pack})
    return await _run_blocking(
        sync_dataset,
        eff_req,
        timezone_str=tz,
        raise_on_quality_block=True,
        timeout_s=max(get_parse_timeout_s(), 1800),
    )


@app.post(
    "/lake/commit_staging",
    response_model=list[SyncResult],
    response_model_by_alias=True,
)
async def post_lake_commit_staging(request: Request, req: CommitStagingRequest) -> list[SyncResult]:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    tz = _header_timezone(request)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant})
    return await _run_blocking(
        commit_staging,
        eff_req,
        timezone_str=tz,
        timeout_s=max(get_parse_timeout_s(), 1800),
    )


@app.post(
    "/lake/materialize",
    response_model=SyncResult,
    response_model_by_alias=True,
)
async def post_lake_materialize(request: Request, req: MaterializeRequest) -> SyncResult:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    tz = _header_timezone(request)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant})
    return await _run_blocking(materialize_derived_view, eff_req, timezone_str=tz)


@app.get("/reference/catalog", response_model=list[ReferenceDatasetSpec])
async def get_reference_catalog() -> list[ReferenceDatasetSpec]:
    return list_reference_catalog()


@app.post(
    "/reference/install",
    response_model=SyncResult,
    response_model_by_alias=True,
)
async def post_reference_install(request: Request, req: InstallReferenceRequest) -> SyncResult:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    tz = _header_timezone(request)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant})
    return await _run_blocking(install_reference_dataset, eff_req, timezone_str=tz)


@app.post("/lake/preview", response_model=PreviewResponse)
async def post_lake_preview(request: Request, req: LakePreviewRequest) -> PreviewResponse:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    tz = _header_timezone(request)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant})
    return await _run_blocking(preview_lake, eff_req, timezone_str=tz)


@app.post("/lake/decompose_preview", response_model=DecomposePreviewResponse)
async def post_lake_decompose_preview(
    request: Request, req: DecomposePreviewRequest
) -> DecomposePreviewResponse:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant})
    return await _run_blocking(preview_wide_table_decomposition, eff_req)


@app.get("/lake/snapshots", response_model=list[LakeSnapshotInfo])
async def get_lake_snapshots(
    request: Request,
    lake_table: Annotated[str, Query()],
    tenant_id: Annotated[str | None, Query()] = None,
) -> list[LakeSnapshotInfo]:
    eff_tenant = verify_tenant_header(request, tenant_id)
    return await _run_blocking(list_snapshots, eff_tenant, lake_table)


@app.post("/lake/maintenance", response_model=LakeMaintenanceResult)
async def post_lake_maintenance(
    request: Request, req: LakeMaintenanceRequest
) -> LakeMaintenanceResult:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant})
    return await _run_blocking(run_maintenance, eff_req)


@app.post("/lake/drop_table")
async def post_lake_drop_table(request: Request, req: DropLakeTableRequest) -> dict[str, bool]:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    dropped = await _run_blocking(drop_lake_table, eff_tenant, req.lake_table)
    return {"dropped": dropped}


@app.delete("/lake/drop_table")
async def delete_lake_drop_table(
    request: Request,
    lake_table: Annotated[str, Query()],
    tenant_id: Annotated[str | None, Query()] = None,
) -> dict[str, bool]:
    eff_tenant = verify_tenant_header(request, tenant_id)
    dropped = await _run_blocking(drop_lake_table, eff_tenant, lake_table)
    return {"dropped": dropped}


@app.delete("/lake/tables/{lake_table}")
async def delete_lake_table_by_path(
    request: Request,
    lake_table: str,
    tenant_id: Annotated[str | None, Query()] = None,
) -> dict[str, bool]:
    eff_tenant = verify_tenant_header(request, tenant_id)
    dropped = await _run_blocking(drop_lake_table, eff_tenant, lake_table)
    return {"dropped": dropped}


@app.post("/render/chart")
async def post_render_chart(request: Request, req: RenderChartRequest) -> Response:
    _header_tenant(request)
    img_bytes, mime = await _run_blocking(render_chart_bytes, req)
    return Response(content=img_bytes, media_type=mime)


@app.post("/export/{export_format}", response_model=SidecarExportResponse)
async def post_export_document(
    export_format: str,
    request: Request,
    req: SidecarExportRequest,
) -> SidecarExportResponse:
    fmt = normalize_export_format(export_format)
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant})
    return await _run_blocking(export_document, fmt, eff_req)


@app.post("/pii/analyze", response_model=PiiAnalyzeResponse)
async def post_pii_analyze(request: Request, req: PiiAnalyzeRequest) -> PiiAnalyzeResponse:
    _header_tenant(request)
    return await _run_blocking(analyze_texts, req)


@app.post("/pii/anonymize", response_model=PiiAnonymizeResponse)
async def post_pii_anonymize(request: Request, req: PiiAnonymizeRequest) -> PiiAnonymizeResponse:
    declared = req.tenant_id if "tenant_id" in req.model_fields_set else None
    eff_tenant = verify_tenant_header(request, declared)
    return await _run_blocking(anonymize_texts, req, eff_tenant)


@app.post(
    "/scoring/evaluate",
    response_model=SidecarScoreEvaluateResponse,
    response_model_by_alias=True,
)
async def post_scoring_evaluate(
    request: Request, req: SidecarScoreEvaluateRequest
) -> SidecarScoreEvaluateResponse:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant})
    tz = _header_timezone(request)
    return await _run_blocking(evaluate_tabular_score, eff_req, timezone_str=tz)


@app.post("/scoring/train", response_model=SidecarScoreTrainResponse)
async def post_scoring_train(
    request: Request, req: SidecarScoreTrainRequest
) -> SidecarScoreTrainResponse:
    eff_tenant = verify_tenant_header(request, req.tenant_id)
    eff_req = req.model_copy(update={"tenant_id": eff_tenant})
    return await _run_blocking(train_purged_ranker, eff_req)


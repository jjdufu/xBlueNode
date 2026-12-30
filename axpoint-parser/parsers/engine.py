from __future__ import annotations

import hashlib
import os
import tempfile
import uuid
from pathlib import Path

from parsers.base import ParseContext
from parsers.registry import resolve_parser
from schemas import UnifiedParseResponse
from security import SidecarError, resolve_path_under_root, safe_tenant_dir, validate_tenant_id
from settings import get_data_root, get_upload_max_bytes

DEFAULT_MODEL_PATH = os.getenv("AXPOINT_MODEL_PATH", "/var/lib/axpoint/models")


def parse_unified(
    filename: str,
    content: bytes,
    *,
    tenant_id: str = "default",
    timezone: str = "Asia/Shanghai",
    options: dict[str, str] | None = None,
    data_root: Path | None = None,
) -> UnifiedParseResponse:
    """Execute full dual-track parsing (Markdown + staged Parquet tables)."""
    if not content:
        raise SidecarError(400, "INVALID_ARGUMENT", "Uploaded file is empty")

    valid_tenant = validate_tenant_id(tenant_id)
    parse_id = str(uuid.uuid4())
    staging_dir = safe_tenant_dir(
        valid_tenant,
        "staging",
        parse_id,
        data_root=data_root or get_data_root(),
        create=True,
    )
    sha256_hex = hashlib.sha256(content).hexdigest()

    ctx = ParseContext(
        tenant_id=valid_tenant,
        parse_id=parse_id,
        staging_dir=staging_dir,
        filename=filename or "document.txt",
        options=dict(options or {}),
        timezone=timezone or "Asia/Shanghai",
        write_staging=True,
    )
    parser = resolve_parser(content, ctx)
    result = parser.parse(content, ctx)

    return UnifiedParseResponse(
        parse_id=parse_id,
        title=result.title,
        source_format=result.source_format,
        engine=result.engine,
        sha256=sha256_hex,
        markdown=result.markdown,
        tables=result.tables,
        warnings=ctx.warnings,
    )


def _sha256_file_streaming(path: Path) -> str:
    """Compute SHA-256 hex digest in bounded 1 MiB chunks without loading file into RAM."""
    stem = path.name.lower()
    if len(stem) == 64 and all(ch in "0123456789abcdef" for ch in stem):
        return stem
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def parse_unified_by_path(
    relative_path: str,
    filename: str,
    *,
    tenant_id: str = "default",
    timezone: str = "Asia/Shanghai",
    options: dict[str, str] | None = None,
    data_root: Path | None = None,
) -> UnifiedParseResponse:
    """Zero-copy streaming unified parse directly from a persisted tenant upload file on disk."""
    root = (data_root or get_data_root()).resolve()
    valid_tenant = validate_tenant_id(tenant_id)
    uploads_prefix = safe_tenant_dir(valid_tenant, "uploads", data_root=root, create=False)
    abs_path = resolve_path_under_root(
        relative_path, data_root=root, required_prefix=uploads_prefix
    )
    if not abs_path.is_file():
        raise SidecarError(404, "RESOURCE_NOT_FOUND", f"upload file not found: {relative_path}")

    file_size = abs_path.stat().st_size
    if file_size <= 0:
        raise SidecarError(400, "INVALID_ARGUMENT", "Uploaded file is empty")

    parse_id = str(uuid.uuid4())
    staging_dir = safe_tenant_dir(
        valid_tenant,
        "staging",
        parse_id,
        data_root=root,
        create=True,
    )
    sha256_hex = _sha256_file_streaming(abs_path)

    ctx = ParseContext(
        tenant_id=valid_tenant,
        parse_id=parse_id,
        staging_dir=staging_dir,
        filename=filename or abs_path.name or "document.txt",
        options=dict(options or {}),
        timezone=timezone or "Asia/Shanghai",
        write_staging=True,
    )
    with abs_path.open("rb") as fh:
        head_bytes = fh.read(65_536)
    parser = resolve_parser(head_bytes, ctx)

    parse_path_fn = getattr(parser, "parse_path", None)
    if callable(parse_path_fn):
        result = parse_path_fn(abs_path, ctx)
    else:
        max_bytes = get_upload_max_bytes()
        if file_size > max_bytes:
            raise SidecarError(
                413,
                "UPLOAD_TOO_LARGE",
                f"file format {Path(ctx.filename).suffix or 'binary'} exceeds in-memory limit "
                f"({file_size} > {max_bytes} bytes); convert to CSV/JSON/Parquet for streaming",
            )
        result = parser.parse(abs_path.read_bytes(), ctx)

    return UnifiedParseResponse(
        parse_id=parse_id,
        title=result.title,
        source_format=result.source_format,
        engine=result.engine,
        sha256=sha256_hex,
        markdown=result.markdown,
        tables=result.tables,
        warnings=ctx.warnings,
    )


def parse_preview(
    filename: str,
    content: bytes,
    *,
    tenant_id: str = "default",
    timezone: str = "Asia/Shanghai",
    options: dict[str, str] | None = None,
    preview_limit: int = 2000,
) -> UnifiedParseResponse:
    """Execute lightweight dry-run parse preview without writing staged Parquet files."""
    if not content:
        raise SidecarError(400, "INVALID_ARGUMENT", "Uploaded file is empty")

    valid_tenant = validate_tenant_id(tenant_id)
    parse_id = str(uuid.uuid4())
    sha256_hex = hashlib.sha256(content).hexdigest()
    merged_opts = dict(options or {})
    merged_opts.setdefault("preview_limit", str(max(1, preview_limit)))

    with tempfile.TemporaryDirectory() as tmp_str:
        ctx = ParseContext(
            tenant_id=valid_tenant,
            parse_id=parse_id,
            staging_dir=Path(tmp_str),
            filename=filename or "document.txt",
            options=merged_opts,
            timezone=timezone or "Asia/Shanghai",
            write_staging=False,
        )
        parser = resolve_parser(content, ctx)
        result = parser.parse(content, ctx)

    return UnifiedParseResponse(
        parse_id=parse_id,
        title=result.title,
        source_format=result.source_format,
        engine=result.engine,
        sha256=sha256_hex,
        markdown=result.markdown,
        tables=result.tables,
        warnings=ctx.warnings,
    )


def parse_bytes_to_markdown(
    filename: str,
    content: bytes,
    *,
    parser_engine: str | None = None,
) -> tuple[str, str, str]:
    """Convert uploaded file bytes into (title, markdown, engine_used) without staging Parquet."""
    path = Path(filename or "document.txt")
    suffix = path.suffix.lower()
    title = path.stem or "untitled"

    # Preserve Step 00 lightweight plain-utf8 behavior for text-like suffixes
    if suffix in {".md", ".markdown", ".txt", ".csv", ".json"} and not content.startswith(
        (b"PK\x03\x04", b"%PDF-")
    ):
        text = content.decode("utf-8", errors="replace").strip()
        return title, text, "plain-utf8"

    options: dict[str, str] = {}
    if parser_engine is not None and parser_engine.strip():
        options["parser_engine"] = parser_engine.strip()

    with tempfile.TemporaryDirectory() as tmp_str:
        ctx = ParseContext(
            tenant_id="default",
            parse_id=str(uuid.uuid4()),
            staging_dir=Path(tmp_str),
            filename=filename or "document.txt",
            options=options,
            timezone="Asia/Shanghai",
            write_staging=False,
        )
        parser = resolve_parser(content, ctx)
        res = parser.parse(content, ctx)
        return res.title, res.markdown, res.engine

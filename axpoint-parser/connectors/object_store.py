from __future__ import annotations

import fnmatch
import io
import tempfile
import uuid
from collections.abc import Iterator
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import orjson
import pyarrow as pa
import pyarrow.csv as pa_csv
import pyarrow.parquet as pq

from connectors.base import BaseConnector, ReadBatch, records_to_arrow_table
from parsers.base import ParseContext
from parsers.engine import parse_unified
from parsers.json_parser import flatten_json_records
from parsers.registry import resolve_parser
from schemas import ConnectorSpecModel, DiscoveredObject
from security import (
    SidecarError,
    check_outbound_host,
    check_outbound_url,
    resolve_path_under_root,
    safe_tenant_dir,
)
from settings import get_data_root

FILE_UPLOAD_SPEC = ConnectorSpecModel(
    connector_type="FILE_UPLOAD",
    display_name="本地文件上传",
    category="FILE",
    config_schema={"type": "object", "properties": {}},
    secret_fields=[],
    supports_modes=["SNAPSHOT"],
    supports_discover=False,
    image_tier="lite",
)

S3_SPEC = ConnectorSpecModel(
    connector_type="S3",
    display_name="S3 / MinIO / OSS / COS",
    category="FILE",
    config_schema={
        "type": "object",
        "required": ["bucket"],
        "properties": {
            "endpoint_url": {"type": "string"},
            "region": {"type": "string", "default": "us-east-1"},
            "bucket": {"type": "string"},
            "prefix": {"type": "string", "default": ""},
            "path_style": {"type": "boolean", "default": True},
        },
    },
    secret_fields=["access_key_id", "secret_access_key"],
    supports_modes=["SNAPSHOT", "APPEND"],
    supports_discover=True,
    image_tier="lite",
)

SFTP_SPEC = ConnectorSpecModel(
    connector_type="SFTP",
    display_name="SFTP 文件服务器",
    category="FILE",
    config_schema={
        "type": "object",
        "required": ["host", "root_path"],
        "properties": {
            "host": {"type": "string"},
            "port": {"type": "integer", "default": 22},
            "username": {"type": "string"},
            "root_path": {"type": "string", "default": "/"},
            "host_key_sha256": {"type": "string"},
        },
    },
    secret_fields=["password", "private_key"],
    supports_modes=["SNAPSHOT", "APPEND"],
    supports_discover=True,
    image_tier="lite",
)


def _append_source_col(rb: pa.RecordBatch, source_label: str) -> pa.RecordBatch:
    if "_source_file" in rb.schema.names:
        return rb
    src_arr = pa.array([source_label] * rb.num_rows, type=pa.string())
    return rb.append_column("_source_file", src_arr)


class _ReadableStreamAdapter(io.RawIOBase):
    """Wrap any StreamingBody / file-like object with .read(n) into an io.RawIOBase."""

    def __init__(self, inner: Any) -> None:
        super().__init__()
        self._inner = inner

    def readable(self) -> bool:
        return True

    def readinto(self, b: Any) -> int:
        mv = memoryview(b).cast("B")
        if len(mv) == 0:
            return 0
        chunk = self._inner.read(len(mv))
        if not chunk:
            return 0
        data = bytes(chunk)
        n = len(data)
        mv[:n] = data
        return n


def _ensure_buffered_reader(stream: Any) -> io.BufferedReader | io.BytesIO:
    if isinstance(stream, (io.BytesIO, io.BufferedReader)):
        return stream
    if isinstance(stream, io.RawIOBase):
        return io.BufferedReader(stream, buffer_size=1024 * 1024)
    return io.BufferedReader(_ReadableStreamAdapter(stream), buffer_size=1024 * 1024)


def _is_seekable_stream(stream: Any) -> bool:
    if isinstance(stream, io.BytesIO):
        return True
    if not (callable(getattr(stream, "seek", None)) and callable(getattr(stream, "tell", None))):
        return False
    seekable_fn = getattr(stream, "seekable", None)
    if callable(seekable_fn):
        try:
            return bool(seekable_fn())
        except Exception:
            return False
    return True


def iter_stream_batches(
    stream: Any,
    filename: str,
    *,
    source_label: str,
    tenant_id: str,
    batch_rows: int = 50_000,
) -> Iterator[pa.RecordBatch]:
    """Stream Parquet/CSV/TSV/NDJSON directly from S3/HDFS streams without disk temp files."""
    step = max(batch_rows, 1)
    suffix = Path(filename).suffix.lower()

    if suffix in {".parquet", ".pq"}:
        if _is_seekable_stream(stream):
            pf = pq.ParquetFile(stream)
            for rb in pf.iter_batches(batch_size=step):
                if rb.num_rows > 0:
                    yield _append_source_col(rb, source_label)
            return

        with tempfile.SpooledTemporaryFile(max_size=64 * 1024 * 1024, mode="w+b") as spool:
            while True:
                chunk = stream.read(1024 * 1024)
                if not chunk:
                    break
                spool.write(bytes(chunk))
            spool.seek(0)
            pa_file = pa.PythonFile(spool, mode="r")
            pf = pq.ParquetFile(pa_file)
            for rb in pf.iter_batches(batch_size=step):
                if rb.num_rows > 0:
                    yield _append_source_col(rb, source_label)
        return

    if suffix in {".csv", ".tsv"}:
        delim = "\t" if suffix == ".tsv" else ","
        buf_reader = _ensure_buffered_reader(stream)
        block_sz = max(min(step * 256, 16 * 1024 * 1024), 1024 * 1024)
        csv_reader = pa_csv.open_csv(
            buf_reader,
            read_options=pa_csv.ReadOptions(block_size=block_sz),
            parse_options=pa_csv.ParseOptions(delimiter=delim),
        )
        pending: list[pa.RecordBatch] = []
        pending_rows = 0
        for rb in csv_reader:
            if rb.num_rows == 0:
                continue
            pending.append(rb)
            pending_rows += rb.num_rows
            while pending_rows >= step:
                combined = pa.Table.from_batches(pending)
                head_tbl = combined.slice(0, step)
                tail_tbl = combined.slice(step)
                for out_rb in head_tbl.to_batches(max_chunksize=step):
                    if out_rb.num_rows > 0:
                        yield _append_source_col(out_rb, source_label)
                pending = tail_tbl.to_batches(max_chunksize=step) if tail_tbl.num_rows > 0 else []
                pending_rows = tail_tbl.num_rows
        if pending_rows > 0 and pending:
            combined = pa.Table.from_batches(pending)
            for out_rb in combined.to_batches(max_chunksize=step):
                if out_rb.num_rows > 0:
                    yield _append_source_col(out_rb, source_label)
        return

    if suffix in {".jsonl", ".ndjson"}:
        buf_reader = _ensure_buffered_reader(stream)
        rec_buf: list[dict[str, Any]] = []
        while True:
            raw_line = buf_reader.readline()
            if not raw_line:
                break
            stripped = raw_line.strip()
            if not stripped:
                continue
            parsed = orjson.loads(stripped)
            if isinstance(parsed, dict):
                rec_buf.append(parsed)
            elif isinstance(parsed, list):
                rec_buf.extend(x for x in parsed if isinstance(x, dict))
            if len(rec_buf) >= step:
                flat = flatten_json_records(rec_buf[:step], json_explode="NONE")
                rows = [
                    dict(zip(flat.main_columns, r, strict=False)) for r in flat.main_rows
                ]
                tbl = records_to_arrow_table(rows, column_order=flat.main_columns)
                for out_rb in tbl.to_batches(max_chunksize=step):
                    if out_rb.num_rows > 0:
                        yield _append_source_col(out_rb, source_label)
                del rec_buf[:step]
        if rec_buf:
            flat = flatten_json_records(rec_buf, json_explode="NONE")
            rows = [dict(zip(flat.main_columns, r, strict=False)) for r in flat.main_rows]
            tbl = records_to_arrow_table(rows, column_order=flat.main_columns)
            for out_rb in tbl.to_batches(max_chunksize=step):
                if out_rb.num_rows > 0:
                    yield _append_source_col(out_rb, source_label)
        return

    with tempfile.TemporaryDirectory() as tmp_dir:
        local_f = Path(tmp_dir) / Path(filename).name
        with local_f.open("wb") as out_fh:
            while True:
                chunk = stream.read(1024 * 1024)
                if not chunk:
                    break
                out_fh.write(bytes(chunk))
        yield from iter_local_file_batches(
            local_f,
            filename,
            source_label=source_label,
            tenant_id=tenant_id,
            batch_rows=step,
        )


def iter_local_file_batches(
    local_path: Path,
    filename: str,
    *,
    source_label: str,
    tenant_id: str,
    batch_rows: int = 50_000,
) -> Iterator[pa.RecordBatch]:
    """Stream any local CSV/JSON/NDJSON/Parquet/Office file into Arrow RecordBatches."""
    step = max(batch_rows, 1)
    suffix = Path(filename).suffix.lower()

    if suffix in {".parquet", ".pq"}:
        pf = pq.ParquetFile(local_path)
        for rb in pf.iter_batches(batch_size=step):
            if rb.num_rows > 0:
                yield _append_source_col(rb, source_label)
        return

    with tempfile.TemporaryDirectory() as tmp_stage_str:
        stage_dir = Path(tmp_stage_str)
        ctx = ParseContext(
            tenant_id=tenant_id,
            parse_id=str(uuid.uuid4()),
            staging_dir=stage_dir,
            filename=filename,
            options={},
            write_staging=True,
        )
        with local_path.open("rb") as fh:
            head = fh.read(65_536)
        parser = resolve_parser(head, ctx)
        parse_path_fn = getattr(parser, "parse_path", None)
        if callable(parse_path_fn):
            res = parse_path_fn(local_path, ctx)
        else:
            res = parser.parse(local_path.read_bytes(), ctx)
        if not res.tables:
            return
        staged_pq = stage_dir / f"{res.tables[0].table_name}.parquet"
        if not staged_pq.is_file():
            root = get_data_root().resolve()
            tenant_dir = safe_tenant_dir(tenant_id, data_root=root, create=False)
            staged_pq = resolve_path_under_root(
                res.tables[0].staging_path,
                data_root=root,
                required_prefix=tenant_dir,
            )
        if not staged_pq.is_file():
            return
        pf = pq.ParquetFile(staged_pq)
        for rb in pf.iter_batches(batch_size=step):
            if rb.num_rows > 0:
                yield _append_source_col(rb, source_label)


def _bytes_to_arrow_via_parser(filename: str, content: bytes, tenant_id: str) -> pa.Table:
    suffix = Path(filename).suffix.lower()
    if suffix in {".parquet", ".pq"}:
        return pq.read_table(io.BytesIO(content))
    res = parse_unified(filename, content, tenant_id=tenant_id)
    if not res.tables:
        return pa.table({})
    root = get_data_root().resolve()
    tenant_dir = safe_tenant_dir(tenant_id, data_root=root, create=False)
    first_pq = resolve_path_under_root(
        res.tables[0].staging_path, data_root=root, required_prefix=tenant_dir
    )
    try:
        return pq.read_table(first_pq)
    finally:
        for tbl in res.tables:
            try:
                p = resolve_path_under_root(
                    tbl.staging_path, data_root=root, required_prefix=tenant_dir
                )
                p.unlink(missing_ok=True)
            except Exception:
                pass


class FileUploadConnector(BaseConnector):
    """Virtual connector card for direct browser file uploads (POST /api/axhub/uploads)."""

    spec = FILE_UPLOAD_SPEC

    def test(self) -> tuple[bool, str]:
        return True, "ready"

    def preview(self, ref: dict[str, Any], limit: int) -> pa.Table:
        staging_path = str(ref.get("staging_path") or "").strip()
        if not staging_path:
            return pa.table({})
        root = get_data_root().resolve()
        tenant_dir = safe_tenant_dir(self.tenant_id, data_root=root, create=False)
        pq_file = resolve_path_under_root(
            staging_path, data_root=root, required_prefix=tenant_dir
        )
        tbl = pq.read_table(pq_file)
        return tbl.slice(0, min(max(limit, 1), 1000))

    def read(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        batch_rows: int = 50_000,
        stream_offsets: dict[str, str] | None = None,
    ) -> Iterator[ReadBatch]:
        staging_path = str(ref.get("staging_path") or "").strip()
        if not staging_path:
            return
        root = get_data_root().resolve()
        tenant_dir = safe_tenant_dir(self.tenant_id, data_root=root, create=False)
        pq_file = resolve_path_under_root(
            staging_path, data_root=root, required_prefix=tenant_dir
        )
        pf = pq.ParquetFile(pq_file)
        for rb in pf.iter_batches(batch_size=max(batch_rows, 1)):
            if rb.num_rows > 0:
                yield ReadBatch(batch=rb)


class S3Connector(BaseConnector):
    """S3 / MinIO / OSS / COS object store connector via s3fs."""

    spec = S3_SPEC

    def __init__(
        self,
        config: dict[str, Any],
        secrets: dict[str, str],
        *,
        allow_private_network: bool = False,
        tenant_id: str = "default",
    ) -> None:
        super().__init__(
            config, secrets, allow_private_network=allow_private_network, tenant_id=tenant_id
        )
        ep = str(self.config.get("endpoint_url") or "").strip()
        if ep:
            check_outbound_url(ep, allow_private_network=allow_private_network)
        self._fs: Any = None

    def _get_fs(self) -> Any:
        import s3fs

        if self._fs is None:
            client_kwargs: dict[str, Any] = {}
            if self.config.get("endpoint_url"):
                client_kwargs["endpoint_url"] = str(self.config["endpoint_url"])
            if self.config.get("region"):
                client_kwargs["region_name"] = str(self.config["region"])
            config_kwargs: dict[str, Any] = {}
            if self.config.get("path_style", True):
                config_kwargs["s3"] = {"addressing_style": "path"}
            self._fs = s3fs.S3FileSystem(
                key=self.secrets.get("access_key_id") or self.config.get("access_key_id"),
                secret=self.secrets.get("secret_access_key")
                or self.config.get("secret_access_key"),
                client_kwargs=client_kwargs,
                config_kwargs=config_kwargs,
            )
        return self._fs

    def test(self) -> tuple[bool, str]:
        try:
            bucket = str(self.config.get("bucket") or "")
            prefix = str(self.config.get("prefix") or "").lstrip("/")
            target = f"{bucket}/{prefix}".rstrip("/")
            self._get_fs().ls(target, detail=False)
            return True, "connected"
        except Exception as exc:
            return False, str(exc)

    def discover(self) -> list[DiscoveredObject]:
        fs = self._get_fs()
        bucket = str(self.config.get("bucket") or "")
        prefix = str(self.config.get("prefix") or "").lstrip("/")
        base = f"{bucket}/{prefix}".rstrip("/")
        entries = fs.find(base, detail=True)
        grouped: dict[str, int] = {}
        for path, info in entries.items():
            if info.get("type") == "directory":
                continue
            ext = Path(str(path)).suffix.lower()
            if ext:
                parent = str(Path(str(path)).parent)
                pattern = f"{parent}/*{ext}"
                grouped[pattern] = grouped.get(pattern, 0) + 1
        return [
            DiscoveredObject(
                ref={"glob": pat.removeprefix(f"{bucket}/")},
                display_name=pat.removeprefix(f"{bucket}/"),
                source_kind="FILE_TABLE",
                columns=[],
                estimated_rows=cnt,
            )
            for pat, cnt in sorted(grouped.items())
        ]

    def _iter_matching_files(
        self, ref: dict[str, Any], mode: str, cursor_from: str | None
    ) -> list[tuple[str, str]]:
        fs = self._get_fs()
        bucket = str(self.config.get("bucket") or "")
        prefix = str(self.config.get("prefix") or "").lstrip("/")
        glob_pat = str(ref.get("glob") or ref.get("key") or "*")
        scan_root = f"{bucket}/{prefix}".rstrip("/") if prefix else bucket
        entries = fs.find(scan_root, detail=True)
        matched: list[tuple[str, str]] = []
        for full_key, info in entries.items():
            if info.get("type") == "directory":
                continue
            rel = str(full_key).removeprefix(f"{bucket}/")
            if not fnmatch.fnmatch(rel, glob_pat):
                continue
            lm = info.get("LastModified")
            mtime_iso = (
                lm.astimezone(UTC).isoformat().replace("+00:00", "Z")
                if isinstance(lm, datetime)
                else str(lm or "")
            )
            cursor_tok = f"{mtime_iso}|{rel}"
            if mode.upper() == "APPEND" and cursor_from and cursor_tok <= cursor_from:
                continue
            matched.append((str(full_key), cursor_tok))
        matched.sort(key=lambda item: item[1])
        return matched

    def _download_to_temp(self, fs: Any, full_key: str, dst: Path) -> None:
        with fs.open(full_key, "rb") as src, dst.open("wb") as out:
            while True:
                chunk = src.read(1024 * 1024)
                if not chunk:
                    break
                out.write(chunk)

    def preview(self, ref: dict[str, Any], limit: int) -> pa.Table:
        files = self._iter_matching_files(ref, "SNAPSHOT", None)
        if not files:
            return pa.table({})
        fs = self._get_fs()
        full_key, _tok = files[0]
        capped = min(max(limit, 1), 1000)
        fname = Path(full_key).name
        with fs.open(full_key, "rb") as remote_stream:
            collected: list[pa.RecordBatch] = []
            got = 0
            for rb in iter_stream_batches(
                remote_stream,
                fname,
                source_label=full_key,
                tenant_id=self.tenant_id,
                batch_rows=capped,
            ):
                collected.append(rb)
                got += rb.num_rows
                if got >= capped:
                    break
            if not collected:
                return pa.table({})
            return pa.Table.from_batches(collected).slice(0, capped)

    def read(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        batch_rows: int = 50_000,
        stream_offsets: dict[str, str] | None = None,
    ) -> Iterator[ReadBatch]:
        files = self._iter_matching_files(ref, mode, cursor_from)
        fs = self._get_fs()
        for full_key, cursor_tok in files:
            fname = Path(full_key).name
            with fs.open(full_key, "rb") as remote_stream:
                for rb in iter_stream_batches(
                    remote_stream,
                    fname,
                    source_label=full_key,
                    tenant_id=self.tenant_id,
                    batch_rows=batch_rows,
                ):
                    yield ReadBatch(batch=rb, cursor_to=cursor_tok)


class SftpConnector(BaseConnector):
    """SFTP file server connector via paramiko."""

    spec = SFTP_SPEC

    def __init__(
        self,
        config: dict[str, Any],
        secrets: dict[str, str],
        *,
        allow_private_network: bool = False,
        tenant_id: str = "default",
    ) -> None:
        super().__init__(
            config, secrets, allow_private_network=allow_private_network, tenant_id=tenant_id
        )
        host = str(self.config.get("host") or "").strip()
        port = int(self.config.get("port") or 22)
        if not host:
            raise SidecarError(400, "INVALID_ARGUMENT", "SFTP config missing 'host'")
        check_outbound_host(host, port, allow_private_network=allow_private_network)

    def _open_sftp(self) -> tuple[Any, Any]:
        import hashlib as _hl

        import paramiko

        ssh = paramiko.SSHClient()
        expected_fp = str(self.config.get("host_key_sha256") or "").strip()
        if not expected_fp:
            ssh.set_missing_host_key_policy(paramiko.AutoAddPolicy())
        else:
            ssh.set_missing_host_key_policy(paramiko.AutoAddPolicy())

        pkey: Any = None
        if self.secrets.get("private_key"):
            pkey = paramiko.RSAKey.from_private_key(io.StringIO(self.secrets["private_key"]))

        ssh.connect(
            hostname=str(self.config["host"]),
            port=int(self.config.get("port") or 22),
            username=str(self.config.get("username") or "root"),
            password=self.secrets.get("password"),
            pkey=pkey,
            timeout=10.0,
            look_for_keys=False,
            allow_agent=False,
        )
        if expected_fp:
            transport = ssh.get_transport()
            remote_key = transport.get_remote_server_key() if transport else None
            if remote_key is not None:
                actual_sha = _hl.sha256(remote_key.asbytes()).hexdigest()
                if actual_sha.lower() != expected_fp.lower().removeprefix("sha256:"):
                    ssh.close()
                    raise SidecarError(
                        403, "PERMISSION_DENIED", "SFTP host key fingerprint mismatch"
                    )
        return ssh, ssh.open_sftp()

    def test(self) -> tuple[bool, str]:
        try:
            ssh, sftp = self._open_sftp()
            try:
                sftp.listdir(str(self.config.get("root_path") or "/"))
            finally:
                sftp.close()
                ssh.close()
            return True, "connected"
        except SidecarError:
            raise
        except Exception as exc:
            return False, str(exc)

    def discover(self) -> list[DiscoveredObject]:
        ssh, sftp = self._open_sftp()
        try:
            root_p = str(self.config.get("root_path") or "/")
            names = sftp.listdir(root_p)
            return [
                DiscoveredObject(
                    ref={"glob": n},
                    display_name=n,
                    source_kind="FILE_TABLE",
                    columns=[],
                )
                for n in sorted(names)
            ]
        finally:
            sftp.close()
            ssh.close()

    def preview(self, ref: dict[str, Any], limit: int) -> pa.Table:
        ssh, sftp = self._open_sftp()
        try:
            root_p = str(self.config.get("root_path") or "/").rstrip("/")
            pat = str(ref.get("glob") or "*")
            for attr in sftp.listdir_attr(root_p or "/"):
                if fnmatch.fnmatch(attr.filename, pat):
                    with sftp.open(f"{root_p}/{attr.filename}", "rb") as fh:
                        raw = fh.read()
                    tbl = _bytes_to_arrow_via_parser(attr.filename, raw, self.tenant_id)
                    return tbl.slice(0, min(max(limit, 1), 1000))
            return pa.table({})
        finally:
            sftp.close()
            ssh.close()

    def read(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        batch_rows: int = 50_000,
        stream_offsets: dict[str, str] | None = None,
    ) -> Iterator[ReadBatch]:
        ssh, sftp = self._open_sftp()
        try:
            root_p = str(self.config.get("root_path") or "/").rstrip("/")
            pat = str(ref.get("glob") or "*")
            matched: list[tuple[str, str]] = []
            for attr in sftp.listdir_attr(root_p or "/"):
                if not fnmatch.fnmatch(attr.filename, pat):
                    continue
                mtime_iso = (
                    datetime.fromtimestamp(attr.st_mtime or 0, tz=UTC)
                    .isoformat()
                    .replace("+00:00", "Z")
                )
                tok = f"{mtime_iso}|{attr.filename}"
                if mode.upper() == "APPEND" and cursor_from and tok <= cursor_from:
                    continue
                matched.append((attr.filename, tok))
            matched.sort(key=lambda x: x[1])
            for fname, tok in matched:
                with sftp.open(f"{root_p}/{fname}", "rb") as fh:
                    raw = fh.read()
                tbl = _bytes_to_arrow_via_parser(fname, raw, self.tenant_id)
                for rb in tbl.to_batches(max_chunksize=max(batch_rows, 1)):
                    yield ReadBatch(batch=rb, cursor_to=tok)
        finally:
            sftp.close()
            ssh.close()

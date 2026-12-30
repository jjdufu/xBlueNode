from __future__ import annotations

import fnmatch
import io
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any
from urllib.parse import quote, urljoin

import httpx
import pyarrow as pa

from connectors.base import BaseConnector, ReadBatch
from connectors.object_store import iter_stream_batches
from schemas import ConnectorSpecModel, DiscoveredObject
from security import SidecarError, check_outbound_url


class _ByteChunkRawStream(io.RawIOBase):
    """Adapt an httpx streaming byte iterator into an io.RawIOBase reader."""

    def __init__(self, chunks: Iterator[bytes]) -> None:
        super().__init__()
        self._chunks = chunks
        self._leftover = memoryview(b"")

    def readable(self) -> bool:
        return True

    def readinto(self, b: Any) -> int:
        mv = memoryview(b).cast("B")
        target_len = len(mv)
        if target_len == 0:
            return 0
        while len(self._leftover) == 0:
            try:
                nxt = next(self._chunks)
            except StopIteration:
                return 0
            if nxt:
                self._leftover = memoryview(nxt)
        take = min(target_len, len(self._leftover))
        mv[:take] = self._leftover[:take]
        self._leftover = self._leftover[take:]
        return take

HDFS_SPEC = ConnectorSpecModel(
    connector_type="HDFS",
    display_name="Apache HDFS (WebHDFS)",
    category="FILE",
    config_schema={
        "type": "object",
        "required": ["namenode_url"],
        "properties": {
            "namenode_url": {
                "type": "string",
                "description": "WebHDFS NameNode URL (e.g. http://namenode:9870)",
            },
            "base_path": {"type": "string", "default": "/"},
            "user": {"type": "string", "default": "hadoop"},
            "auth": {
                "type": "string",
                "enum": ["SIMPLE", "TOKEN", "BASIC"],
                "default": "SIMPLE",
            },
            "verify_tls": {"type": "boolean", "default": True},
        },
    },
    secret_fields=["token", "keytab_b64", "password"],
    supports_modes=["SNAPSHOT", "APPEND"],
    supports_discover=True,
    image_tier="lite",
)


class HdfsConnector(BaseConnector):
    """Streaming Apache HDFS connector over WebHDFS REST API (supports Parquet/JSON/NDJSON/CSV)."""

    spec = HDFS_SPEC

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
        raw_url = str(self.config.get("namenode_url") or "").strip().rstrip("/")
        if not raw_url:
            raise SidecarError(400, "INVALID_ARGUMENT", "HDFS config missing 'namenode_url'")
        check_outbound_url(raw_url, allow_private_network=allow_private_network)
        self._namenode_url = raw_url
        self._base_path = "/" + str(self.config.get("base_path") or "/").strip("/")
        self._user = str(self.config.get("user") or "hadoop").strip() or "hadoop"
        self._auth_mode = str(self.config.get("auth") or "SIMPLE").strip().upper()
        self._verify_tls = bool(self.config.get("verify_tls", True))
        self._client: httpx.Client | None = None

    def _get_client(self) -> httpx.Client:
        if self._client is None:
            headers: dict[str, str] = {}
            auth: httpx.BasicAuth | None = None
            tok = self.secrets.get("token")
            if self._auth_mode == "TOKEN" and tok:
                headers["Authorization"] = f"Bearer {tok}"
            elif self._auth_mode == "BASIC" and self.secrets.get("password"):
                auth = httpx.BasicAuth(self._user, self.secrets["password"])
            self._client = httpx.Client(
                headers=headers,
                auth=auth,
                timeout=httpx.Timeout(connect=10.0, read=120.0, write=30.0, pool=10.0),
                follow_redirects=False,
                verify=self._verify_tls,
            )
        return self._client

    def _webhdfs_url(self, hdfs_path: str, op: str) -> str:
        clean = "/" + hdfs_path.lstrip("/")
        encoded_path = quote(clean, safe="/")
        params = [f"op={op}"]
        if self._auth_mode == "SIMPLE":
            params.append(f"user.name={quote(self._user)}")
        tok = self.secrets.get("token")
        if self._auth_mode == "TOKEN" and tok:
            params.append(f"delegation={quote(tok)}")
        return f"{self._namenode_url}/webhdfs/v1{encoded_path}?{'&'.join(params)}"

    def _request_json(self, hdfs_path: str, op: str) -> dict[str, Any]:
        url = self._webhdfs_url(hdfs_path, op)
        check_outbound_url(url, allow_private_network=self.allow_private_network)
        resp = self._get_client().get(url)
        if resp.status_code >= 400:
            detail = resp.text[:300]
            raise SidecarError(
                422,
                "CONNECTOR_QUERY_FAILED",
                f"WebHDFS {op} on {hdfs_path!r} failed (HTTP {resp.status_code}): {detail}",
            )
        data = resp.json()
        if not isinstance(data, dict):
            raise SidecarError(422, "CONNECTOR_QUERY_FAILED", "unexpected WebHDFS JSON payload")
        return data

    def _walk_files(
        self, directory: str, *, max_depth: int = 3, max_files: int = 5000
    ) -> list[tuple[str, int]]:
        results: list[tuple[str, int]] = []

        def _visit(cur: str, depth: int) -> None:
            if len(results) >= max_files:
                return
            payload = self._request_json(cur, "LISTSTATUS")
            statuses = payload.get("FileStatuses", {}).get("FileStatus", [])
            for item in statuses:
                if len(results) >= max_files:
                    return
                suffix = str(item.get("pathSuffix") or "")
                full = f"{cur.rstrip('/')}/{suffix}" if suffix else cur
                kind = str(item.get("type") or "").upper()
                if kind == "DIRECTORY":
                    if depth < max_depth:
                        _visit(full, depth + 1)
                elif kind == "FILE":
                    mtime_ms = int(item.get("modificationTime") or 0)
                    results.append((full, mtime_ms))

        _visit(directory, 0)
        return results

    def test(self) -> tuple[bool, str]:
        try:
            payload = self._request_json(self._base_path, "GETFILESTATUS")
            st = payload.get("FileStatus", {})
            kind = str(st.get("type") or "UNKNOWN")
            return True, f"connected ({self._base_path}: {kind})"
        except SidecarError as exc:
            return False, exc.message
        except Exception as exc:
            return False, str(exc)

    def discover(self) -> list[DiscoveredObject]:
        files = self._walk_files(self._base_path, max_depth=3, max_files=2000)
        grouped: dict[str, int] = {}
        base_prefix = self._base_path.rstrip("/") + "/"
        for full_path, _mtime in files:
            ext = Path(full_path).suffix.lower()
            if not ext:
                continue
            parent = str(Path(full_path).parent)
            pat = f"{parent.rstrip('/')}/*{ext}"
            rel_pat = pat.removeprefix(base_prefix).lstrip("/") if self._base_path != "/" else pat
            grouped[rel_pat] = grouped.get(rel_pat, 0) + 1
        return [
            DiscoveredObject(
                ref={"glob": pat},
                display_name=pat,
                source_kind="FILE_TABLE",
                columns=[],
                estimated_rows=cnt,
            )
            for pat, cnt in sorted(grouped.items())
        ]

    def _iter_matching_files(
        self, ref: dict[str, Any], mode: str, cursor_from: str | None
    ) -> list[tuple[str, str]]:
        glob_pat = str(ref.get("glob") or ref.get("path") or "*").strip()
        target_dir = self._base_path
        if glob_pat.startswith("/"):
            # Explicit absolute HDFS path or glob
            parent = str(Path(glob_pat).parent)
            if "*" not in parent and "?" not in parent:
                target_dir = parent
        files = self._walk_files(target_dir, max_depth=3, max_files=5000)
        base_prefix = self._base_path.rstrip("/") + "/"
        matched: list[tuple[str, str]] = []
        for full_path, mtime_ms in files:
            rel = (
                full_path.removeprefix(base_prefix).lstrip("/")
                if self._base_path != "/"
                else full_path.lstrip("/")
            )
            if not (fnmatch.fnmatch(full_path, glob_pat) or fnmatch.fnmatch(rel, glob_pat)):
                continue
            cursor_tok = f"{mtime_ms:016d}|{full_path}"
            if mode.upper() == "APPEND" and cursor_from and cursor_tok <= cursor_from:
                continue
            matched.append((full_path, cursor_tok))
        matched.sort(key=lambda item: item[1])
        return matched

    @contextmanager
    def _open_webhdfs_stream(self, hdfs_path: str) -> Iterator[io.RawIOBase]:
        url = self._webhdfs_url(hdfs_path, "OPEN")
        client = self._get_client()
        for _hop in range(5):
            check_outbound_url(url, allow_private_network=self.allow_private_network)
            with client.stream("GET", url) as resp:
                if resp.status_code in {301, 302, 303, 307, 308}:
                    loc = resp.headers.get("location")
                    if not loc:
                        raise SidecarError(
                            422,
                            "CONNECTOR_QUERY_FAILED",
                            "WebHDFS redirect missing Location header",
                        )
                    url = urljoin(url, loc)
                    continue
                if resp.status_code >= 400:
                    raise SidecarError(
                        422,
                        "CONNECTOR_QUERY_FAILED",
                        f"WebHDFS OPEN {hdfs_path!r} failed with HTTP {resp.status_code}",
                    )
                yield _ByteChunkRawStream(resp.iter_bytes(chunk_size=1024 * 1024))
                return
        raise SidecarError(
            422, "CONNECTOR_QUERY_FAILED", "WebHDFS OPEN exceeded redirect hop limit"
        )

    def preview(self, ref: dict[str, Any], limit: int) -> pa.Table:
        files = self._iter_matching_files(ref, "SNAPSHOT", None)
        if not files:
            return pa.table({})
        full_path, _tok = files[0]
        capped = min(max(limit, 1), 1000)
        fname = Path(full_path).name
        with self._open_webhdfs_stream(full_path) as hdfs_stream:
            collected: list[pa.RecordBatch] = []
            got = 0
            for rb in iter_stream_batches(
                hdfs_stream,
                fname,
                source_label=full_path,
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
        for full_path, cursor_tok in files:
            fname = Path(full_path).name
            with self._open_webhdfs_stream(full_path) as hdfs_stream:
                for rb in iter_stream_batches(
                    hdfs_stream,
                    fname,
                    source_label=full_path,
                    tenant_id=self.tenant_id,
                    batch_rows=batch_rows,
                ):
                    yield ReadBatch(batch=rb, cursor_to=cursor_tok)

    def close(self) -> None:
        if self._client is not None:
            self._client.close()
            self._client = None

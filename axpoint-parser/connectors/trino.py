from __future__ import annotations

import re
import time
from collections.abc import Iterator
from typing import Any

import httpx
import pyarrow as pa

from connectors.base import (
    BaseConnector,
    ReadBatch,
    build_select_sql,
    format_cursor_value,
    records_to_arrow_table,
    suggest_cursor_column,
)
from connectors.sql_family import extract_schema_and_table
from connectors.typemap import map_native_type
from schemas import ConnectorSpecModel, DiscoveredColumn, DiscoveredObject
from security import SidecarError, check_outbound_url, validate_sql_ident

TRINO_SPEC = ConnectorSpecModel(
    connector_type="TRINO",
    display_name="Trino / Presto (Hive / Iceberg / Paimon)",
    category="ANALYTIC",
    config_schema={
        "type": "object",
        "required": ["host"],
        "properties": {
            "host": {"type": "string"},
            "port": {"type": "integer", "default": 8080},
            "scheme": {"type": "string", "enum": ["http", "https"], "default": "http"},
            "catalog": {"type": "string", "default": "hive"},
            "schema": {"type": "string", "default": "default"},
            "username": {"type": "string", "default": "axpoint"},
            "verify_tls": {"type": "boolean", "default": True},
        },
    },
    secret_fields=["password", "token"],
    supports_modes=["SNAPSHOT", "APPEND", "UPSERT"],
    supports_discover=True,
    image_tier="lite",
)


_TRINO_NUM_CURSOR_RE = re.compile(r"^-?\d+(?:\.\d+)?$")


def _format_trino_cursor_literal(cursor_from: str) -> str:
    cleaned = cursor_from.strip()
    if not cleaned:
        raise SidecarError(400, "INVALID_ARGUMENT", "Trino cursor_from must not be empty")
    if _TRINO_NUM_CURSOR_RE.fullmatch(cleaned):
        return cleaned
    return "'" + cleaned.replace("'", "''") + "'"


class TrinoConnector(BaseConnector):
    """Pure-HTTP Trino/Presto REST connector over /v1/statement (Hive/Iceberg/Paimon)."""

    spec = TRINO_SPEC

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
        if not host:
            raise SidecarError(400, "INVALID_ARGUMENT", "Trino config missing 'host'")
        port = int(self.config.get("port") or 8080)
        scheme = str(self.config.get("scheme") or "http").strip().lower()
        if scheme not in {"http", "https"}:
            scheme = "http"
        self._base_url = f"{scheme}://{host}:{port}"
        check_outbound_url(self._base_url, allow_private_network=allow_private_network)
        self._catalog = str(self.config.get("catalog") or "hive").strip() or "hive"
        self._schema = str(self.config.get("schema") or "default").strip() or "default"
        self._user = str(self.config.get("username") or "axpoint").strip() or "axpoint"
        self._verify_tls = bool(self.config.get("verify_tls", True))
        self._client: httpx.Client | None = None

    def _get_client(self) -> httpx.Client:
        if self._client is None:
            headers: dict[str, str] = {
                "X-Trino-User": self._user,
                "X-Trino-Catalog": self._catalog,
                "X-Trino-Schema": self._schema,
                "X-Presto-User": self._user,
                "X-Presto-Catalog": self._catalog,
                "X-Presto-Schema": self._schema,
            }
            auth: httpx.BasicAuth | None = None
            tok = self.secrets.get("token")
            if tok:
                headers["Authorization"] = f"Bearer {tok}"
            elif self.secrets.get("password"):
                auth = httpx.BasicAuth(self._user, self.secrets["password"])
            self._client = httpx.Client(
                headers=headers,
                auth=auth,
                timeout=httpx.Timeout(connect=10.0, read=120.0, write=30.0, pool=10.0),
                verify=self._verify_tls,
            )
        return self._client

    def _iter_statement_pages(self, sql: str) -> Iterator[tuple[list[str], list[list[Any]]]]:
        client = self._get_client()
        url = f"{self._base_url}/v1/statement"
        check_outbound_url(url, allow_private_network=self.allow_private_network)
        resp = client.post(url, content=sql.encode("utf-8"))
        if resp.status_code >= 400:
            raise SidecarError(
                422,
                "CONNECTOR_QUERY_FAILED",
                f"Trino statement submission failed (HTTP {resp.status_code}): {resp.text[:300]}",
            )
        payload = resp.json()
        col_names: list[str] = []

        while True:
            err = payload.get("error")
            if err:
                msg = str(err.get("message") or err)
                raise SidecarError(422, "CONNECTOR_QUERY_FAILED", f"Trino query error: {msg}")
            if not col_names and payload.get("columns"):
                col_names = [
                    str(c.get("name") or f"c{idx}")
                    for idx, c in enumerate(payload["columns"])
                ]
            rows = payload.get("data")
            if rows and col_names:
                yield col_names, rows
            next_uri = payload.get("nextUri")
            if not next_uri:
                break
            check_outbound_url(str(next_uri), allow_private_network=self.allow_private_network)
            if not rows:
                time.sleep(0.05)
            resp = client.get(str(next_uri))
            if resp.status_code >= 400:
                raise SidecarError(
                    422,
                    "CONNECTOR_QUERY_FAILED",
                    f"Trino nextUri failed (HTTP {resp.status_code}): {resp.text[:300]}",
                )
            payload = resp.json()

    def _fetchall(self, sql: str) -> tuple[list[str], list[list[Any]]]:
        cols: list[str] = []
        all_rows: list[list[Any]] = []
        for page_cols, page_rows in self._iter_statement_pages(sql):
            if not cols:
                cols = page_cols
            all_rows.extend(page_rows)
        return cols, all_rows

    def test(self) -> tuple[bool, str]:
        try:
            _cols, rows = self._fetchall("SELECT 1")
            if rows:
                return True, f"connected ({self._catalog}.{self._schema})"
            return True, "connected"
        except SidecarError as exc:
            return False, exc.message
        except Exception as exc:
            return False, str(exc)

    def discover(self) -> list[DiscoveredObject]:
        validate_sql_ident(self._catalog)
        validate_sql_ident(self._schema)
        _cols, tbl_rows = self._fetchall(f'SHOW TABLES FROM "{self._catalog}"."{self._schema}"')
        out: list[DiscoveredObject] = []
        for r in tbl_rows[:200]:
            t_name = str(r[0] or "").strip()
            if not t_name:
                continue
            try:
                validate_sql_ident(t_name)
            except SidecarError:
                continue
            _dc, desc_rows = self._fetchall(
                f'DESCRIBE "{self._catalog}"."{self._schema}"."{t_name}"'
            )
            cols: list[DiscoveredColumn] = []
            typed_pairs: list[tuple[str, Any]] = []
            for dr in desc_rows:
                c_name = str(dr[0] or "").strip()
                c_type = str(dr[1] or "").strip()
                if not c_name:
                    continue
                dt = map_native_type(c_type, dialect="hive")
                cols.append(
                    DiscoveredColumn(
                        name=c_name,
                        native_type=c_type,
                        data_type=dt,
                        nullable=True,
                    )
                )
                typed_pairs.append((c_name, dt))
            out.append(
                DiscoveredObject(
                    ref={"schema": self._schema, "table": t_name},
                    display_name=f"{self._schema}.{t_name}",
                    source_kind="SQL_TABLE",
                    columns=cols,
                    primary_key=[],
                    suggested_cursor=suggest_cursor_column(typed_pairs),
                    estimated_rows=None,
                )
            )
        return out

    def preview(self, ref: dict[str, Any], limit: int) -> pa.Table:
        schema, table, query = extract_schema_and_table(ref, self._schema)
        sql = build_select_sql(
            schema=schema,
            table=table,
            custom_query=query,
            columns=None,
            mode="SNAPSHOT",
            cursor_column=None,
            has_cursor_from=False,
            dialect="postgres",
            limit=min(max(limit, 1), 1000),
        )
        cols, rows = self._fetchall(sql)
        if not rows:
            return pa.table({})
        recs = [dict(zip(cols, r, strict=False)) for r in rows]
        return records_to_arrow_table(recs, column_order=cols)

    def read(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        batch_rows: int = 50_000,
        stream_offsets: dict[str, str] | None = None,
    ) -> Iterator[ReadBatch]:
        schema, table, query = extract_schema_and_table(ref, self._schema)
        upper_mode = mode.upper()
        eff_cursor_col = cursor_column if upper_mode in {"APPEND", "UPSERT"} else None
        has_cur = eff_cursor_col is not None and cursor_from is not None
        placeholder = (
            _format_trino_cursor_literal(cursor_from)
            if has_cur and cursor_from is not None
            else ":cursor_from"
        )
        sql = build_select_sql(
            schema=schema,
            table=table,
            custom_query=query,
            columns=None,
            mode=upper_mode,
            cursor_column=eff_cursor_col,
            has_cursor_from=has_cur,
            dialect="postgres",
            param_placeholder=placeholder,
        )
        step = max(batch_rows, 1)
        buf: list[dict[str, Any]] = []
        col_names: list[str] = []

        def _flush() -> ReadBatch:
            tbl = records_to_arrow_table(buf)
            max_c: str | None = None
            if cursor_column and cursor_column in tbl.column_names and tbl.num_rows > 0:
                vals = [v for v in tbl[cursor_column].to_pylist() if v is not None]
                if vals:
                    max_c = format_cursor_value(vals[-1])
            buf.clear()
            batches = tbl.to_batches(max_chunksize=step)
            return ReadBatch(batch=batches[0], cursor_to=max_c)

        for page_cols, page_rows in self._iter_statement_pages(sql):
            if not col_names:
                col_names = page_cols
            for row in page_rows:
                buf.append(dict(zip(col_names, row, strict=False)))
                if len(buf) >= step:
                    yield _flush()

        if buf:
            yield _flush()

    def close(self) -> None:
        if self._client is not None:
            self._client.close()
            self._client = None

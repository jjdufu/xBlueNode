from __future__ import annotations

import base64
import os
import subprocess
import sys
import tempfile
from collections.abc import Iterator
from pathlib import Path
from typing import Any, NoReturn

import clickhouse_connect
import orjson
import pyarrow as pa

from connectors.base import (
    BaseConnector,
    ReadBatch,
    build_select_sql,
    coerce_cursor_param,
    format_cursor_value,
    records_to_arrow_table,
    suggest_cursor_column,
)
from connectors.sql_family import SqlAlchemyFamilyConnector, extract_schema_and_table
from connectors.typemap import map_native_type
from schemas import ConnectorSpecModel, DiscoveredColumn, DiscoveredObject
from security import SidecarError, check_outbound_host, validate_sql_ident

CLICKHOUSE_SPEC = ConnectorSpecModel(
    connector_type="CLICKHOUSE",
    display_name="ClickHouse",
    category="ANALYTIC",
    config_schema={
        "type": "object",
        "required": ["host"],
        "properties": {
            "host": {"type": "string"},
            "port": {"type": "integer", "default": 8123},
            "database": {"type": "string", "default": "default"},
            "username": {"type": "string", "default": "default"},
            "secure": {"type": "boolean", "default": False},
        },
    },
    secret_fields=["password"],
    supports_modes=["SNAPSHOT", "APPEND", "UPSERT"],
    supports_discover=True,
    image_tier="lite",
)

DORIS_SPEC = ConnectorSpecModel(
    connector_type="DORIS",
    display_name="Apache Doris",
    category="ANALYTIC",
    config_schema={
        "type": "object",
        "required": ["host", "database"],
        "properties": {
            "host": {"type": "string"},
            "query_port": {"type": "integer", "default": 9030},
            "port": {"type": "integer", "default": 9030},
            "database": {"type": "string"},
            "username": {"type": "string", "default": "root"},
            "flight_port": {"type": "integer"},
        },
    },
    secret_fields=["password"],
    supports_modes=["SNAPSHOT", "APPEND", "UPSERT"],
    supports_discover=True,
    image_tier="lite",
)

STARROCKS_SPEC = ConnectorSpecModel(
    connector_type="STARROCKS",
    display_name="StarRocks",
    category="ANALYTIC",
    config_schema={
        "type": "object",
        "required": ["host", "database"],
        "properties": {
            "host": {"type": "string"},
            "query_port": {"type": "integer", "default": 9030},
            "port": {"type": "integer", "default": 9030},
            "database": {"type": "string"},
            "username": {"type": "string", "default": "root"},
            "flight_port": {"type": "integer"},
        },
    },
    secret_fields=["password"],
    supports_modes=["SNAPSHOT", "APPEND", "UPSERT"],
    supports_discover=True,
    image_tier="lite",
)

HIVE_SPEC = ConnectorSpecModel(
    connector_type="HIVE",
    display_name="Apache Hive",
    category="ANALYTIC",
    config_schema={
        "type": "object",
        "required": ["host"],
        "properties": {
            "host": {"type": "string"},
            "port": {"type": "integer", "default": 10000},
            "database": {"type": "string", "default": "default"},
            "username": {"type": "string"},
            "auth": {"type": "string", "default": "NONE"},
            "kerberos_service_name": {"type": "string"},
            "kerberos_principal": {"type": "string"},
        },
    },
    secret_fields=["password", "keytab_b64"],
    supports_modes=["SNAPSHOT", "APPEND"],
    supports_discover=True,
    image_tier="full",
)


class ClickHouseConnector(BaseConnector):
    """ClickHouse analytical connector using clickhouse-connect Arrow streaming."""

    spec = CLICKHOUSE_SPEC

    def __init__(
        self,
        config: dict[str, Any],
        secrets: dict[str, str],
        *,
        allow_private_network: bool = False,
        tenant_id: str = "default",
    ) -> None:
        super().__init__(
            config,
            secrets,
            allow_private_network=allow_private_network,
            tenant_id=tenant_id,
        )
        host = str(self.config.get("host") or "").strip()
        port = int(self.config.get("port") or 8123)
        if not host:
            raise SidecarError(400, "INVALID_ARGUMENT", "ClickHouse config missing 'host'")
        check_outbound_host(host, port, allow_private_network=allow_private_network)
        self._client: Any = None

    def _get_client(self) -> Any:
        if self._client is None:
            self._client = clickhouse_connect.get_client(
                host=str(self.config["host"]),
                port=int(self.config.get("port") or 8123),
                username=str(self.config.get("username") or "default"),
                password=str(self.secrets.get("password") or ""),
                database=str(self.config.get("database") or "default"),
                secure=bool(self.config.get("secure", False)),
                connect_timeout=10,
                send_receive_timeout=min(max(int(self.config.get("timeout_s") or 60), 1), 600),
            )
        return self._client

    def test(self) -> tuple[bool, str]:
        try:
            cli = self._get_client()
            cli.command("SELECT 1")
            return True, "connected"
        except Exception as exc:
            return False, str(exc)

    def discover(self) -> list[DiscoveredObject]:
        cli = self._get_client()
        db = str(self.config.get("database") or "default")
        tbl_res = cli.query(
            "SELECT name, total_rows, primary_key FROM system.tables "
            "WHERE database = {db:String} AND not is_temporary ORDER BY name",
            parameters={"db": db},
        )
        col_res = cli.query(
            "SELECT table, name, type FROM system.columns "
            "WHERE database = {db:String} ORDER BY table, position",
            parameters={"db": db},
        )
        cols_by_tbl: dict[str, list[tuple[str, str]]] = {}
        for t_name, c_name, c_type in col_res.result_rows:
            cols_by_tbl.setdefault(str(t_name), []).append((str(c_name), str(c_type)))

        objects: list[DiscoveredObject] = []
        for t_name, total_rows, pk_expr in tbl_res.result_rows:
            t_str = str(t_name)
            try:
                validate_sql_ident(t_str)
            except SidecarError:
                continue
            disc_cols: list[DiscoveredColumn] = []
            typed_pairs: list[tuple[str, Any]] = []
            for c_name, c_type in cols_by_tbl.get(t_str, []):
                dt = map_native_type(c_type, dialect="clickhouse")
                disc_cols.append(
                    DiscoveredColumn(
                        name=c_name,
                        native_type=c_type,
                        data_type=dt,
                        nullable=c_type.lower().startswith("nullable("),
                    )
                )
                typed_pairs.append((c_name, dt))
            pks = [p.strip() for p in str(pk_expr or "").split(",") if p.strip()]
            objects.append(
                DiscoveredObject(
                    ref={"schema": db, "table": t_str},
                    display_name=f"{db}.{t_str}",
                    source_kind="SQL_TABLE",
                    columns=disc_cols,
                    primary_key=pks,
                    suggested_cursor=suggest_cursor_column(typed_pairs),
                    estimated_rows=int(total_rows) if total_rows is not None else None,
                )
            )
        return objects

    def preview(self, ref: dict[str, Any], limit: int) -> pa.Table:
        cli = self._get_client()
        schema, table, query = extract_schema_and_table(
            ref, str(self.config.get("database") or "default")
        )
        sql = build_select_sql(
            schema=schema,
            table=table,
            custom_query=query,
            columns=None,
            mode="SNAPSHOT",
            cursor_column=None,
            has_cursor_from=False,
            dialect="clickhouse",
            limit=min(max(limit, 1), 1000),
        )
        return cli.query_arrow(sql)

    def read(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        batch_rows: int = 50_000,
        stream_offsets: dict[str, str] | None = None,
    ) -> Iterator[ReadBatch]:
        cli = self._get_client()
        schema, table, query = extract_schema_and_table(
            ref, str(self.config.get("database") or "default")
        )
        has_cur = cursor_from is not None and cursor_column is not None
        sql = build_select_sql(
            schema=schema,
            table=table,
            custom_query=query,
            columns=None,
            mode=mode,
            cursor_column=cursor_column,
            has_cursor_from=has_cur,
            dialect="clickhouse",
            param_placeholder="%(cursor_from)s",
        )
        params = {"cursor_from": coerce_cursor_param(cursor_from)} if has_cur else None
        step = max(batch_rows, 1)
        with cli.query_arrow_stream(sql, parameters=params) as stream:
            for arrow_chunk in stream:
                tbl = (
                    arrow_chunk
                    if isinstance(arrow_chunk, pa.Table)
                    else pa.Table.from_batches([arrow_chunk])
                )
                max_c: str | None = None
                if cursor_column and cursor_column in tbl.column_names and tbl.num_rows > 0:
                    col_vals = [v for v in tbl[cursor_column].to_pylist() if v is not None]
                    if col_vals:
                        max_c = format_cursor_value(col_vals[-1])
                for rb in tbl.to_batches(max_chunksize=step):
                    yield ReadBatch(batch=rb, cursor_to=max_c)

    def close(self) -> None:
        if self._client is not None:
            self._client.close()
            self._client = None


class DorisConnector(SqlAlchemyFamilyConnector):
    spec = DORIS_SPEC
    dialect_name = "mysql"
    default_port = 9030
    default_schema_name = None

    def __init__(
        self,
        config: dict[str, Any],
        secrets: dict[str, str],
        *,
        allow_private_network: bool = False,
        tenant_id: str = "default",
    ) -> None:
        merged = dict(config)
        if "query_port" in merged and "port" not in merged:
            merged["port"] = merged["query_port"]
        super().__init__(
            merged,
            secrets,
            allow_private_network=allow_private_network,
            tenant_id=tenant_id,
        )

    def _try_flight_sql_batches(
        self, sql: str, batch_rows: int
    ) -> Iterator[pa.RecordBatch] | None:
        flight_port = self.config.get("flight_port")
        if not flight_port:
            return None
        try:
            import pyarrow.flight as flight
        except ImportError:
            return None

        host = str(self.config.get("host") or "").strip()
        fport = int(flight_port)
        check_outbound_host(host, fport, allow_private_network=self.allow_private_network)
        user = str(self.config.get("username") or "root")
        pw = str(self.secrets.get("password") or "")
        client = flight.FlightClient(f"grpc://{host}:{fport}")
        try:
            token_pair = client.authenticate_basic_token(user, pw)
            opts = flight.FlightCallOptions(headers=[token_pair])
            desc = flight.FlightDescriptor.for_command(sql.encode("utf-8"))
            info = client.get_flight_info(desc, opts)
            if not info.endpoints:
                client.close()
                return None

            def _gen() -> Iterator[pa.RecordBatch]:
                try:
                    for ep in info.endpoints:
                        reader = client.do_get(ep.ticket, opts)
                        for chunk in reader:
                            rb = chunk.data
                            if rb.num_rows > 0:
                                yield from pa.Table.from_batches([rb]).to_batches(
                                    max_chunksize=max(batch_rows, 1)
                                )
                finally:
                    client.close()

            return _gen()
        except Exception:
            client.close()
            return None

    def read(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        batch_rows: int = 50_000,
        stream_offsets: dict[str, str] | None = None,
    ) -> Iterator[ReadBatch]:
        if self.config.get("flight_port"):
            schema, table, query = extract_schema_and_table(ref, self.default_schema_name)
            upper_mode = mode.upper()
            eff_cur_col = cursor_column if upper_mode in {"APPEND", "UPSERT"} else None
            has_cur = eff_cur_col is not None and cursor_from is not None
            cur_lit = ":cursor_from"
            if has_cur and cursor_from is not None:
                cleaned_c = cursor_from.strip()
                if cleaned_c.lstrip("-").replace(".", "", 1).isdigit():
                    cur_lit = cleaned_c
                else:
                    cur_lit = "'" + cleaned_c.replace("'", "''") + "'"
            sql = build_select_sql(
                schema=schema,
                table=table,
                custom_query=query,
                columns=None,
                mode=upper_mode,
                cursor_column=eff_cur_col,
                has_cursor_from=has_cur,
                dialect="mysql",
                param_placeholder=cur_lit,
            )
            flight_iter = self._try_flight_sql_batches(sql, batch_rows)
            if flight_iter is not None:
                for rb in flight_iter:
                    max_c: str | None = None
                    if cursor_column and cursor_column in rb.schema.names and rb.num_rows > 0:
                        vals = [v for v in rb[cursor_column].to_pylist() if v is not None]
                        if vals:
                            max_c = format_cursor_value(vals[-1])
                    yield ReadBatch(batch=rb, cursor_to=max_c)
                return
        yield from super().read(
            ref,
            mode,
            cursor_column,
            cursor_from,
            batch_rows=batch_rows,
            stream_offsets=stream_offsets,
        )


class StarRocksConnector(DorisConnector):
    spec = STARROCKS_SPEC


class HiveConnector(BaseConnector):
    """Apache HiveServer2 connector via pyhive (full image tier)."""

    spec = HIVE_SPEC

    def __init__(
        self,
        config: dict[str, Any],
        secrets: dict[str, str],
        *,
        allow_private_network: bool = False,
        tenant_id: str = "default",
    ) -> None:
        super().__init__(
            config,
            secrets,
            allow_private_network=allow_private_network,
            tenant_id=tenant_id,
        )
        host = str(self.config.get("host") or "").strip()
        port = int(self.config.get("port") or 10000)
        if not host:
            raise SidecarError(400, "INVALID_ARGUMENT", "Hive config missing 'host'")
        check_outbound_host(host, port, allow_private_network=allow_private_network)
        self._krb_tmp_dir: tempfile.TemporaryDirectory[str] | None = None
        self._krb_cc_path: Path | None = None

    def _build_connect_kwargs(self) -> dict[str, Any]:
        auth = str(self.config.get("auth") or "NONE").upper()
        kwargs: dict[str, Any] = {
            "host": str(self.config["host"]),
            "port": int(self.config.get("port") or 10000),
            "database": str(self.config.get("database") or "default"),
            "auth": auth,
        }
        if self.config.get("username"):
            kwargs["username"] = str(self.config["username"])
        if auth == "LDAP" and self.secrets.get("password"):
            kwargs["password"] = str(self.secrets["password"])
        if auth == "KERBEROS" and self.config.get("kerberos_service_name"):
            kwargs["kerberos_service_name"] = str(self.config["kerberos_service_name"])
        return kwargs

    def _uses_kerberos_keytab(self) -> bool:
        auth = str(self.config.get("auth") or "NONE").upper()
        return auth == "KERBEROS" and bool(self.secrets.get("keytab_b64"))

    def _prepare_kerberos_keytab(self) -> Path | None:
        if self._krb_cc_path is not None:
            return self._krb_cc_path
        keytab_b64 = self.secrets.get("keytab_b64")
        if not keytab_b64:
            return None
        principal = str(
            self.config.get("kerberos_principal") or self.config.get("username") or ""
        ).strip()
        if not principal:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                "Hive KERBEROS keytab_b64 requires kerberos_principal or username",
            )
        try:
            raw_kt = base64.b64decode(keytab_b64, validate=True)
        except Exception as exc:
            raise SidecarError(400, "INVALID_ARGUMENT", f"invalid keytab_b64: {exc}") from exc

        tmp_dir = tempfile.TemporaryDirectory(prefix="ax_krb_")
        kt_path = Path(tmp_dir.name) / "client.keytab"
        cc_path = Path(tmp_dir.name) / "krb5cc"
        kt_path.write_bytes(raw_kt)
        os.chmod(kt_path, 0o600)
        env = dict(os.environ)
        env["KRB5CCNAME"] = f"FILE:{cc_path}"
        proc = subprocess.run(
            ["kinit", "-kt", str(kt_path), principal],
            env=env,
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        if proc.returncode != 0:
            tmp_dir.cleanup()
            raise SidecarError(
                422,
                "CONNECTOR_AUTH_FAILED",
                f"kinit failed (rc={proc.returncode}): {proc.stderr.strip()[:200]}",
            )
        self._krb_tmp_dir = tmp_dir
        self._krb_cc_path = cc_path
        return cc_path

    def _krb_sub_env(self, cc_path: Path) -> dict[str, str]:
        parser_root = str(Path(__file__).resolve().parent.parent)
        env = dict(os.environ)
        env["KRB5CCNAME"] = f"FILE:{cc_path}"
        existing_pp = env.get("PYTHONPATH", "")
        if existing_pp:
            env["PYTHONPATH"] = f"{parser_root}{os.pathsep}{existing_pp}"
        else:
            env["PYTHONPATH"] = parser_root
        return env

    @staticmethod
    def _raise_krb_error(err_obj: dict[str, Any]) -> NoReturn:
        if err_obj.get("error_kind") == "SidecarError":
            raise SidecarError(
                int(err_obj.get("status_code") or 502),
                str(err_obj.get("error_code") or "UPSTREAM_CONNECTOR"),
                str(err_obj.get("message") or "Hive Kerberos worker error"),
            )
        raise RuntimeError(str(err_obj.get("message") or "Hive Kerberos worker error"))

    def _run_krb_op(self, payload: dict[str, Any]) -> dict[str, Any]:
        cc_path = self._prepare_kerberos_keytab()
        assert cc_path is not None
        parser_root = Path(__file__).resolve().parent.parent
        proc = subprocess.run(
            [
                sys.executable,
                "-c",
                "from connectors.analytic import _krb_worker_main; _krb_worker_main()",
            ],
            input=orjson.dumps(payload),
            env=self._krb_sub_env(cc_path),
            cwd=str(parser_root),
            capture_output=True,
            timeout=min(max(int(self.config.get("timeout_s") or 60), 5), 600),
            check=False,
        )
        lines = [ln for ln in proc.stdout.splitlines() if ln.strip()]
        if not lines:
            err_msg = proc.stderr.decode("utf-8", errors="replace").strip()[:300]
            raise RuntimeError(err_msg or f"Hive worker exited with rc={proc.returncode}")
        resp: dict[str, Any] = orjson.loads(lines[-1])
        if not resp.get("ok"):
            self._raise_krb_error(resp)
        return resp

    def _connect(self) -> Any:
        try:
            from pyhive import hive
        except ImportError as exc:
            raise SidecarError(
                422,
                "CONNECTOR_DRIVER_UNAVAILABLE",
                "pyhive driver is not available in lite image",
            ) from exc

        return hive.connect(**self._build_connect_kwargs())

    def close(self) -> None:
        if self._krb_tmp_dir is not None:
            self._krb_tmp_dir.cleanup()
            self._krb_tmp_dir = None
            self._krb_cc_path = None

    def test(self) -> tuple[bool, str]:
        if self._uses_kerberos_keytab():
            try:
                self._run_krb_op({"op": "test", "kwargs": self._build_connect_kwargs()})
                return True, "connected"
            except SidecarError:
                raise
            except Exception as exc:
                return False, str(exc)
        try:
            conn = self._connect()
            try:
                cur = conn.cursor()
                cur.execute("SELECT 1")
                cur.fetchone()
            finally:
                conn.close()
            return True, "connected"
        except SidecarError:
            raise
        except Exception as exc:
            return False, str(exc)

    def discover(self) -> list[DiscoveredObject]:
        if self._uses_kerberos_keytab():
            resp = self._run_krb_op({"op": "discover", "kwargs": self._build_connect_kwargs()})
            raw_tables: list[dict[str, Any]] = list(resp.get("tables") or [])
            krb_out: list[DiscoveredObject] = []
            for item in raw_tables:
                t_name = str(item["table"])
                cols: list[DiscoveredColumn] = []
                typed_pairs: list[tuple[str, Any]] = []
                for c_name, c_type in item.get("cols", []):
                    dt = map_native_type(str(c_type), dialect="hive")
                    cols.append(
                        DiscoveredColumn(
                            name=str(c_name),
                            native_type=str(c_type),
                            data_type=dt,
                            nullable=True,
                        )
                    )
                    typed_pairs.append((str(c_name), dt))
                krb_out.append(
                    DiscoveredObject(
                        ref={"table": t_name},
                        display_name=t_name,
                        source_kind="SQL_TABLE",
                        columns=cols,
                        primary_key=[],
                        suggested_cursor=suggest_cursor_column(typed_pairs),
                        estimated_rows=None,
                    )
                )
            return krb_out

        conn = self._connect()
        try:
            cur = conn.cursor()
            cur.execute("SHOW TABLES")
            tables = [str(r[0]) for r in cur.fetchall()]
            out: list[DiscoveredObject] = []
            for t_name in tables:
                try:
                    validate_sql_ident(t_name)
                except SidecarError:
                    continue
                cur.execute(f"DESCRIBE `{t_name}`")
                cols = []
                typed_pairs = []
                for row in cur.fetchall():
                    c_name = str(row[0] or "").strip()
                    c_type = str(row[1] or "").strip()
                    if not c_name or c_name.startswith("#"):
                        break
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
                        ref={"table": t_name},
                        display_name=t_name,
                        source_kind="SQL_TABLE",
                        columns=cols,
                        primary_key=[],
                        suggested_cursor=suggest_cursor_column(typed_pairs),
                        estimated_rows=None,
                    )
                )
            return out
        finally:
            conn.close()

    def preview(self, ref: dict[str, Any], limit: int) -> pa.Table:
        _schema, table, query = extract_schema_and_table(ref, None)
        sql = build_select_sql(
            schema=None,
            table=table,
            custom_query=query,
            columns=None,
            mode="SNAPSHOT",
            cursor_column=None,
            has_cursor_from=False,
            dialect="hive",
            limit=min(max(limit, 1), 1000),
        )
        if self._uses_kerberos_keytab():
            resp = self._run_krb_op(
                {"op": "preview", "kwargs": self._build_connect_kwargs(), "sql": sql}
            )
            return _decode_arrow_ipc_b64(str(resp["ipc_b64"]))
        conn = self._connect()
        try:
            cur = conn.cursor()
            cur.execute(sql)
            cols = [str(d[0]).split(".")[-1] for d in (cur.description or [])]
            rows = [dict(zip(cols, r, strict=False)) for r in cur.fetchall()]
            return records_to_arrow_table(rows, column_order=cols)
        finally:
            conn.close()

    def read(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        batch_rows: int = 50_000,
        stream_offsets: dict[str, str] | None = None,
    ) -> Iterator[ReadBatch]:
        _schema, table, query = extract_schema_and_table(ref, None)
        has_cur = cursor_from is not None and cursor_column is not None
        sql = build_select_sql(
            schema=None,
            table=table,
            custom_query=query,
            columns=None,
            mode=mode,
            cursor_column=cursor_column,
            has_cursor_from=has_cur,
            dialect="hive",
            param_placeholder="%(cursor_from)s",
        )
        step = max(batch_rows, 1)
        if self._uses_kerberos_keytab():
            cc_path = self._prepare_kerberos_keytab()
            assert cc_path is not None
            parser_root = Path(__file__).resolve().parent.parent
            payload = {
                "op": "read",
                "kwargs": self._build_connect_kwargs(),
                "sql": sql,
                "has_cur": has_cur,
                "cursor_from": cursor_from,
                "cursor_column": cursor_column,
                "batch_rows": step,
            }
            proc = subprocess.Popen(
                [
                    sys.executable,
                    "-c",
                    "from connectors.analytic import _krb_worker_main; _krb_worker_main()",
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                env=self._krb_sub_env(cc_path),
                cwd=str(parser_root),
            )
            try:
                assert proc.stdin is not None
                assert proc.stdout is not None
                proc.stdin.write(orjson.dumps(payload))
                proc.stdin.close()
                for raw_line in proc.stdout:
                    stripped = raw_line.strip()
                    if not stripped:
                        continue
                    msg: dict[str, Any] = orjson.loads(stripped)
                    if not msg.get("ok"):
                        self._raise_krb_error(msg)
                    if msg.get("done"):
                        break
                    pa_tbl = _decode_arrow_ipc_b64(str(msg["ipc_b64"]))
                    max_c: str | None = msg.get("max_c")
                    for rb in pa_tbl.to_batches(max_chunksize=step):
                        yield ReadBatch(batch=rb, cursor_to=max_c)
            finally:
                for pipe in (proc.stdin, proc.stdout, proc.stderr):
                    if pipe is not None:
                        try:
                            pipe.close()
                        except OSError:
                            pass
                if proc.poll() is None:
                    proc.kill()
                proc.wait(timeout=5)
            return

        conn = self._connect()
        try:
            cur = conn.cursor()
            if has_cur:
                cur.execute(sql, {"cursor_from": coerce_cursor_param(cursor_from)})
            else:
                cur.execute(sql)
            cols = [str(d[0]).split(".")[-1] for d in (cur.description or [])]
            while True:
                chunk = cur.fetchmany(step)
                if not chunk:
                    break
                dicts = [dict(zip(cols, r, strict=False)) for r in chunk]
                max_c = None
                if cursor_column:
                    vals = [d.get(cursor_column) for d in dicts if d.get(cursor_column) is not None]
                    if vals:
                        max_c = format_cursor_value(vals[-1])
                pa_tbl = records_to_arrow_table(dicts, column_order=cols)
                for rb in pa_tbl.to_batches(max_chunksize=step):
                    yield ReadBatch(batch=rb, cursor_to=max_c)
        finally:
            conn.close()


def _encode_arrow_ipc_b64(tbl: pa.Table) -> str:
    sink = pa.BufferOutputStream()
    with pa.ipc.new_stream(sink, tbl.schema) as writer:
        writer.write_table(tbl)
    return base64.b64encode(sink.getvalue().to_pybytes()).decode("ascii")


def _decode_arrow_ipc_b64(ipc_b64: str) -> pa.Table:
    raw = base64.b64decode(ipc_b64)
    with pa.ipc.open_stream(raw) as reader:
        tbl: pa.Table = reader.read_all()
        return tbl


def _krb_worker_main() -> None:
    """Isolated subprocess entrypoint for Kerberos-authenticated Hive pyhive calls."""
    def _emit(obj: dict[str, Any]) -> None:
        sys.stdout.buffer.write(orjson.dumps(obj) + b"\n")
        sys.stdout.buffer.flush()

    try:
        req: dict[str, Any] = orjson.loads(sys.stdin.buffer.read())
        try:
            from pyhive import hive
        except ImportError as exc:
            raise SidecarError(
                422,
                "CONNECTOR_DRIVER_UNAVAILABLE",
                "pyhive driver is not available in lite image",
            ) from exc

        conn = hive.connect(**req["kwargs"])
        try:
            op = str(req["op"])
            cur = conn.cursor()
            if op == "test":
                cur.execute("SELECT 1")
                cur.fetchone()
                _emit({"ok": True, "message": "connected"})
            elif op == "discover":
                cur.execute("SHOW TABLES")
                tables = [str(r[0]) for r in cur.fetchall()]
                found: list[dict[str, Any]] = []
                for t_name in tables:
                    try:
                        validate_sql_ident(t_name)
                    except SidecarError:
                        continue
                    cur.execute(f"DESCRIBE `{t_name}`")
                    discover_rows: list[list[str]] = []
                    for row in cur.fetchall():
                        c_name = str(row[0] or "").strip()
                        c_type = str(row[1] or "").strip()
                        if not c_name or c_name.startswith("#"):
                            break
                        discover_rows.append([c_name, c_type])
                    found.append({"table": t_name, "cols": discover_rows})
                _emit({"ok": True, "tables": found})
            elif op == "preview":
                cur.execute(str(req["sql"]))
                col_names = [str(d[0]).split(".")[-1] for d in (cur.description or [])]
                rows = [dict(zip(col_names, r, strict=False)) for r in cur.fetchall()]
                tbl = records_to_arrow_table(rows, column_order=col_names)
                _emit({"ok": True, "ipc_b64": _encode_arrow_ipc_b64(tbl)})
            elif op == "read":
                sql = str(req["sql"])
                if req.get("has_cur"):
                    cur.execute(sql, {"cursor_from": coerce_cursor_param(req.get("cursor_from"))})
                else:
                    cur.execute(sql)
                read_cols = [str(d[0]).split(".")[-1] for d in (cur.description or [])]
                step = max(int(req.get("batch_rows") or 50_000), 1)
                cursor_col = req.get("cursor_column")
                while True:
                    chunk = cur.fetchmany(step)
                    if not chunk:
                        break
                    dicts = [dict(zip(read_cols, r, strict=False)) for r in chunk]
                    max_c: str | None = None
                    if cursor_col:
                        c_key = str(cursor_col)
                        vals = [d.get(c_key) for d in dicts if d.get(c_key) is not None]
                        if vals:
                            max_c = format_cursor_value(vals[-1])
                    pa_tbl = records_to_arrow_table(dicts, column_order=read_cols)
                    _emit({"ok": True, "ipc_b64": _encode_arrow_ipc_b64(pa_tbl), "max_c": max_c})
                _emit({"ok": True, "done": True})
        finally:
            conn.close()
    except SidecarError as exc:
        _emit(
            {
                "ok": False,
                "error_kind": "SidecarError",
                "status_code": exc.status_code,
                "error_code": exc.error_code,
                "message": exc.message,
            }
        )
        raise SystemExit(1) from exc
    except Exception as exc:
        _emit({"ok": False, "error_kind": "Exception", "message": str(exc)})
        raise SystemExit(1) from exc

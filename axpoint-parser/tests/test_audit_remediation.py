from __future__ import annotations

import base64
import logging
import os
import socket
import subprocess
import sys
import types
from contextlib import contextmanager
from datetime import UTC, date, datetime
from decimal import Decimal
from pathlib import Path
from typing import Any
from zoneinfo import ZoneInfo

import polars as pl
import pyarrow as pa
import pyarrow.parquet as pq
import pytest
from starlette.requests import Request

from causal.tigramite_discovery import _coerce_time_step
from charts.renderer import ChartRendererPool
from connectors.analytic import HiveConnector
from connectors.base import compare_cursor_values, max_cursor_value
from connectors.cdc_mysql import MYSQL_TYPE_DATETIME, MYSQL_TYPE_DATETIME2, _decode_mysql_cell
from connectors.graphql_api import GraphqlConnector
from connectors.mqtt_stream import DurableMqttSubscription
from connectors.streams import PulsarConnector
from lake import writer as lake_writer
from lake.catalog import lake_connection as orig_lake_connection
from parsers.base import ParseContext
from parsers.csv_parser import CsvParser
from parsers.log_parser import _parse_any_log_ts
from parsers.pdf_parser import PdfAndImageParser
from parsers.text_parser import TextParser
from schemas import CommitItem, CommitStagingRequest, RenderChartRequest
from security import SidecarError, verify_enabled_pack, verify_tenant_header


def _make_request(headers: dict[str, str]) -> Request:
    raw_headers = [
        (k.lower().encode("latin-1"), v.encode("latin-1")) for k, v in headers.items()
    ]
    scope: dict[str, Any] = {
        "type": "http",
        "method": "POST",
        "path": "/test",
        "headers": raw_headers,
    }
    return Request(scope)


def test_hive_connector_does_not_mutate_global_krb5ccname(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#3: HiveConnector runs kinit/worker in subprocesses without touching os.environ."""
    monkeypatch.delenv("KRB5CCNAME", raising=False)
    seen_envs: list[dict[str, str]] = []

    def fake_run(
        cmd: list[str],
        *,
        env: dict[str, str] | None = None,
        **_kwargs: Any,
    ) -> subprocess.CompletedProcess[bytes]:
        if env is not None:
            seen_envs.append(dict(env))
        if cmd and cmd[0] == "kinit":
            return subprocess.CompletedProcess(cmd, 0, stdout=b"", stderr=b"")
        return subprocess.CompletedProcess(cmd, 0, stdout=b'{"ok": true}\n', stderr=b"")

    monkeypatch.setattr(subprocess, "run", fake_run)
    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        lambda _host, port, *_args, **_kwargs: [
            (
                socket.AF_INET,
                socket.SOCK_STREAM,
                socket.IPPROTO_TCP,
                "",
                ("10.0.0.10", int(port or 10000)),
            )
        ],
    )

    conn = HiveConnector(
        {
            "host": "hive.internal.example",
            "port": 10000,
            "auth": "KERBEROS",
            "kerberos_principal": "svc/hive@EXAMPLE.COM",
        },
        {"keytab_b64": base64.b64encode(b"fake-keytab-bytes").decode("ascii")},
        allow_private_network=True,
    )
    try:
        ok, msg = conn.test()
        assert ok is True
        assert msg == "connected"
        assert "KRB5CCNAME" not in os.environ
        assert len(seen_envs) == 2
        assert seen_envs[0]["KRB5CCNAME"].startswith("FILE:")
        assert seen_envs[1]["KRB5CCNAME"] == seen_envs[0]["KRB5CCNAME"]
        tmp_dir_obj = conn._krb_tmp_dir
        assert tmp_dir_obj is not None
        tmp_path = Path(tmp_dir_obj.name)
        assert tmp_path.exists()
    finally:
        conn.close()

    assert not tmp_path.exists()
    assert "KRB5CCNAME" not in os.environ


def test_chart_renderer_pool_disposes_mismatched_worker_before_idle(tmp_path: Path) -> None:
    """#4: Mismatched worker response kills worker and never returns it to _idle."""
    script = (
        "import json, sys\n"
        "for line in sys.stdin:\n"
        "    req = json.loads(line)\n"
        "    sys.stdout.write(json.dumps({'id': 'wrong-' + req['id'], 'ok': True}) + '\\n')\n"
        "    sys.stdout.flush()\n"
    )
    pool = ChartRendererPool(
        num_workers=1,
        worker_cmd=[sys.executable, "-u", "-c", script],
        cwd=tmp_path,
    )
    try:
        bad_pids_before = pool.active_pids()
        assert len(bad_pids_before) == 1
        bad_pid = bad_pids_before[0]

        with pytest.raises(SidecarError) as exc_info:
            pool.render(
                RenderChartRequest(
                    option={"series": [{"type": "bar", "data": [1, 2, 3]}]},
                ),
                timeout_s=5.0,
            )
        assert exc_info.value.status_code == 502
        assert exc_info.value.error_code == "UPSTREAM_PARSER"
        assert "mismatch" in exc_info.value.message

        pids_after = pool.active_pids()
        assert len(pids_after) == 1
        assert pids_after[0] != bad_pid
        idle_worker = pool._idle.get_nowait()
        assert idle_worker.pid == pids_after[0]
        pool._idle.put(idle_worker)
    finally:
        pool.shutdown()


def test_pulsar_connector_defers_ack_and_preview_never_acks(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#5: PulsarConnector defers acknowledge() to commit_offsets(); preview() never acks."""
    acked_ids: list[str] = []
    closed_resources: list[str] = []

    class _FakeMsg:
        def __init__(self, mid: str, payload: bytes) -> None:
            self._mid = mid
            self._payload = payload

        def message_id(self) -> str:
            return self._mid

        def publish_timestamp(self) -> int:
            return 1_700_000_000_000

        def data(self) -> bytes:
            return self._payload

    class _FakeConsumer:
        def __init__(self) -> None:
            self._msgs = [_FakeMsg("m-1", b'{"v": 1}'), _FakeMsg("m-2", b'{"v": 2}')]

        def receive(self, timeout_millis: int = 500) -> _FakeMsg:
            if not self._msgs:
                raise TimeoutError("empty")
            return self._msgs.pop(0)

        def acknowledge(self, msg: _FakeMsg) -> None:
            acked_ids.append(msg.message_id())

        def close(self) -> None:
            closed_resources.append("consumer")

    class _FakeClient:
        def subscribe(self, *_args: Any, **_kwargs: Any) -> _FakeConsumer:
            return _FakeConsumer()

        def close(self) -> None:
            closed_resources.append("client")

    class _FakePulsarMod:
        class InitialPosition:
            Earliest = "Earliest"

    monkeypatch.setitem(sys.modules, "pulsar", _FakePulsarMod())
    monkeypatch.setattr(
        PulsarConnector,
        "_create_client",
        lambda _self: _FakeClient(),
    )

    conn = PulsarConnector(
        {"service_url": "pulsar://127.0.0.1:6650", "max_wait_s": 0.1},
        {},
        allow_private_network=True,
    )
    tbl = conn.preview({"topic": "persistent://public/default/orders"}, limit=10)
    assert tbl.num_rows == 2
    assert acked_ids == []
    assert closed_resources == ["consumer", "client"]

    batches = list(
        conn.read({"topic": "persistent://public/default/orders"}, "APPEND", None, None)
    )
    assert sum(b.batch.num_rows for b in batches) == 2
    assert acked_ids == []

    conn.commit_offsets()
    assert acked_ids == ["m-1", "m-2"]
    conn.close()
    assert closed_resources.count("consumer") == 2
    assert closed_resources.count("client") == 2


def test_commit_staging_prevalidates_all_items_before_partial_writes(tmp_path: Path) -> None:
    """#5: Invalid second item rejects commit_staging before writing the first item."""
    staging_dir = tmp_path / "tenants" / "default" / "staging" / "parse-1"
    staging_dir.mkdir(parents=True, exist_ok=True)
    pq_one = staging_dir / "tbl_one.parquet"
    pq.write_table(pa.table({"id": [1, 2], "qty": [10, 20]}), pq_one)

    req = CommitStagingRequest(
        tenant_id="default",
        parse_id="parse-1",
        items=[
            CommitItem(
                staging_path="tenants/default/staging/parse-1/tbl_one.parquet",
                dataset_id="ds-1",
                lake_table="staging_one",
                batch_id="b-1",
            ),
            CommitItem(
                staging_path="tenants/default/staging/parse-1/missing.parquet",
                dataset_id="ds-2",
                lake_table="staging_two",
                batch_id="b-2",
            ),
        ],
    )

    with pytest.raises(SidecarError) as exc_info:
        lake_writer.commit_staging(req, data_root=tmp_path)
    assert exc_info.value.status_code == 404
    assert exc_info.value.error_code == "DATASET_NOT_FOUND"

    assert not (tmp_path / "tenants" / "default" / "lake").exists()
    assert not (tmp_path / "catalog.ducklake").exists()


def test_write_df_to_ducklake_keeps_geo_line_merge_inside_single_lock(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """#5: _load_existing_geo_points and DuckLake write share one lake_connection scope."""
    events: list[str] = []
    orig_load_geo = lake_writer._load_existing_geo_points

    @contextmanager
    def tracked_lake_conn(*args: Any, **kwargs: Any) -> Any:
        events.append("enter_lock")
        try:
            with orig_lake_connection(*args, **kwargs) as con:
                yield con
        finally:
            events.append("exit_lock")

    def tracked_load_geo(*args: Any, **kwargs: Any) -> pl.DataFrame | None:
        events.append("load_existing_geo")
        return orig_load_geo(*args, **kwargs)

    monkeypatch.setattr("lake.writer.lake_connection", tracked_lake_conn)
    monkeypatch.setattr(lake_writer, "_load_existing_geo_points", tracked_load_geo)

    geo_cfg: dict[str, Any] = {
        "entity_key": "truck_id",
        "ts_column": "ts",
        "lng_column": "lng",
        "lat_column": "lat",
        "target_column": "route_geojson",
    }
    df1 = pl.DataFrame(
        {
            "truck_id": ["T1"],
            "ts": ["2026-01-01T00:00:00Z"],
            "lng": [120.1],
            "lat": [30.2],
        }
    )
    lake_writer._write_df_to_ducklake(
        tenant_id="default",
        dataset_id="ds-geo",
        batch_id="b-1",
        lake_table="fleet_pts",
        sync_mode="APPEND",
        primary_key=[],
        cursor_column=None,
        delete_column=None,
        schema_policy="ADDITIVE",
        expected_schema=[],
        quality_rules=[],
        raw_df=df1,
        rows_read=1,
        observed_cursor_to=None,
        stream_offsets={},
        geo_line_merge=geo_cfg,
        data_root=tmp_path,
    )

    events.clear()
    df2 = pl.DataFrame(
        {
            "truck_id": ["T1"],
            "ts": ["2026-01-01T01:00:00Z"],
            "lng": [120.5],
            "lat": [30.6],
        }
    )
    lake_writer._write_df_to_ducklake(
        tenant_id="default",
        dataset_id="ds-geo",
        batch_id="b-2",
        lake_table="fleet_pts",
        sync_mode="APPEND",
        primary_key=[],
        cursor_column=None,
        delete_column=None,
        schema_policy="ADDITIVE",
        expected_schema=[],
        quality_rules=[],
        raw_df=df2,
        rows_read=1,
        observed_cursor_to=None,
        stream_offsets={},
        geo_line_merge=geo_cfg,
        data_root=tmp_path,
    )
    assert events == ["enter_lock", "load_existing_geo", "exit_lock"]


def test_typed_cursor_ordering_and_graphql_max_cursor(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#6: compare_cursor_values / max_cursor_value and GraphQLApiConnector use typed max."""
    assert compare_cursor_values("10", "9") > 0
    assert compare_cursor_values(10, "9") > 0
    assert compare_cursor_values(Decimal("10.5"), "9.9") > 0
    assert max_cursor_value(["2", "10", "9"]) == "10"
    assert (
        compare_cursor_values("2026-01-01T01:00:00Z", "2026-01-01T00:30:00+00:00") > 0
    )
    assert max_cursor_value(["10", "NaN", "20"]) == "20"
    assert max_cursor_value(["10", "inf", "20"]) == "20"
    mixed_a = max_cursor_value([20, "2026-01-01T00:00:00Z", "3"])
    mixed_b = max_cursor_value(["2026-01-01T00:00:00Z", "3", 20])
    mixed_c = max_cursor_value(["3", 20, "2026-01-01T00:00:00Z"])
    assert mixed_a == mixed_b == mixed_c

    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        lambda _host, port, *_args, **_kwargs: [
            (
                socket.AF_INET,
                socket.SOCK_STREAM,
                socket.IPPROTO_TCP,
                "",
                ("93.184.216.34", int(port or 443)),
            )
        ],
    )
    conn = GraphqlConnector(
        {"endpoint": "https://api.example.com/graphql"},
        {},
        allow_private_network=True,
    )
    monkeypatch.setattr(
        conn,
        "_exec_gql",
        lambda _q, _v: {
            "data": {
                "orders": [
                    {"seq": "10", "name": "tenth"},
                    {"seq": "2", "name": "second"},
                    {"seq": "9", "name": "ninth"},
                ]
            }
        },
    )
    batches = list(
        conn.read(
            {"query": "{ orders { seq name } }", "record_path": "$.data.orders"},
            "APPEND",
            "seq",
            "8",
        )
    )
    assert len(batches) == 1
    assert batches[0].batch.num_rows == 2
    assert batches[0].cursor_to == "10"


def test_pdf_ocr_runtime_error_vs_import_error_and_mqtt_on_connect(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    caplog: pytest.LogCaptureFixture,
) -> None:
    """#11: PDF OCR distinguishes ImportError vs RuntimeError; MQTT records on_connect error."""
    parser = PdfAndImageParser()
    ctx = ParseContext(
        tenant_id="default",
        parse_id="p-ocr",
        staging_dir=tmp_path,
        filename="scan.pdf",
        write_staging=False,
    )

    monkeypatch.setitem(sys.modules, "mineru", None)
    monkeypatch.setitem(sys.modules, "mineru.cli", None)
    monkeypatch.setitem(sys.modules, "mineru.cli.common", None)
    assert parser._try_mineru(b"%PDF-1.4", suffix=".pdf", stem="scan", ctx=ctx) is None
    assert ctx.warnings == []

    mineru_pkg: Any = types.ModuleType("mineru")
    mineru_cli_pkg: Any = types.ModuleType("mineru.cli")
    mineru_common_mod: Any = types.ModuleType("mineru.cli.common")

    def _boom_do_parse(**_kwargs: Any) -> None:
        raise RuntimeError("cuda oom")

    mineru_common_mod.do_parse = _boom_do_parse
    mineru_cli_pkg.common = mineru_common_mod
    mineru_pkg.cli = mineru_cli_pkg

    monkeypatch.setitem(sys.modules, "mineru", mineru_pkg)
    monkeypatch.setitem(sys.modules, "mineru.cli", mineru_cli_pkg)
    monkeypatch.setitem(sys.modules, "mineru.cli.common", mineru_common_mod)
    with caplog.at_level(logging.WARNING):
        res_auto = parser._try_mineru(
            b"%PDF-1.4",
            suffix=".pdf",
            stem="scan",
            ctx=ctx,
            raise_on_error=False,
        )
    assert res_auto is None
    assert any(w.code == "OCR_LOW_CONFIDENCE" for w in ctx.warnings)
    assert "cuda oom" in caplog.text

    with pytest.raises(SidecarError) as exc_info:
        parser._try_mineru(
            b"%PDF-1.4",
            suffix=".pdf",
            stem="scan",
            ctx=ctx,
            raise_on_error=True,
        )
    assert exc_info.value.status_code == 502
    assert exc_info.value.error_code == "UPSTREAM_PARSER"

    class _FailingMqttClient:
        def __init__(self) -> None:
            self.fail = True

        def subscribe(self, _topic: str, qos: int = 0) -> None:
            _ = qos
            if self.fail:
                raise RuntimeError("broker refused subscribe")

    client = _FailingMqttClient()
    sub = DurableMqttSubscription(
        key=("default", "b1", "cid-1", "sensors/#"),
        qos=1,
        idle_ttl_seconds=60.0,
        ring_maxlen=16,
        auth_fingerprint="fp",
        client=client,
    )
    sub.on_connect(client)
    assert sub.last_error == "broker refused subscribe"
    client.fail = False
    sub.on_connect(client)
    assert sub.last_error is None


def test_boundary_fixes_dates_mysql_zero_date_blank_html_and_tigramite_utc(
    tmp_path: Path,
) -> None:
    """#13: log_parser invalid date, cdc_mysql zero-date, blank HTML, and UTC date epoch."""
    utc_zi = ZoneInfo("UTC")
    assert _parse_any_log_ts("31/Feb/2026:12:00:00 +0000", 2026, utc_zi) is None
    assert _parse_any_log_ts("2026-02-30T12:00:00Z", 2026, utc_zi) is None

    dt1_val, dt1_pos = _decode_mysql_cell(b"\x00" * 8, 0, MYSQL_TYPE_DATETIME, 0)
    assert dt1_val is None
    assert dt1_pos == 8

    # MYSQL_TYPE_DATETIME2 with year=0, month=2, day=1 (encoded with 0x8000000000 bias)
    dt2_raw = (0x8000000000 + ((2 << 22) | (1 << 17))).to_bytes(5, "big")
    dt2_val, dt2_pos = _decode_mysql_cell(dt2_raw, 0, MYSQL_TYPE_DATETIME2, 0)
    assert dt2_val is None
    assert dt2_pos == 5

    txt_parser = TextParser()
    html_ctx = ParseContext(
        tenant_id="default",
        parse_id="p-html",
        staging_dir=tmp_path,
        filename="empty.html",
        write_staging=False,
    )
    parsed_blank = txt_parser._parse_html("   \n\t ", "empty", html_ctx)
    assert parsed_blank.source_format == "html"
    assert parsed_blank.tables == []

    expected_epoch = datetime(2026, 1, 15, 0, 0, 0, tzinfo=UTC).timestamp()
    assert _coerce_time_step(date(2026, 1, 15)) == expected_epoch
    assert _coerce_time_step(datetime(2026, 1, 15, 0, 0, 0)) == expected_epoch


def test_unified_security_tenant_and_pack_helpers() -> None:
    """#14: verify_tenant_header and verify_enabled_pack enforce single-source rules."""
    req_match = _make_request({"X-AxPoint-Tenant": "t_alpha"})
    assert verify_tenant_header(req_match, "t_alpha") == "t_alpha"
    assert verify_tenant_header(_make_request({}), "t_beta") == "t_beta"
    assert verify_tenant_header(_make_request({}), None) == "default"

    with pytest.raises(SidecarError) as exc_tenant:
        verify_tenant_header(req_match, "t_other")
    assert exc_tenant.value.status_code == 403
    assert exc_tenant.value.error_code == "PERMISSION_DENIED"

    req_pack_ok = _make_request(
        {"X-AxPoint-Pack-Enabled": "true", "X-AxPoint-Enabled-Pack": "supply_chain"}
    )
    assert verify_enabled_pack(req_pack_ok, "supply_chain", required=True) == "supply_chain"

    assert (
        verify_enabled_pack(
            _make_request({"X-AxPoint-Pack-Enabled": "false"}),
            "supply_chain",
            required=False,
        )
        is None
    )

    with pytest.raises(SidecarError) as exc_pack_missing:
        verify_enabled_pack(_make_request({}), "supply_chain", required=True)
    assert exc_pack_missing.value.status_code == 403
    assert exc_pack_missing.value.error_code == "PACK_DISABLED"

    with pytest.raises(SidecarError) as exc_pack_mismatch:
        verify_enabled_pack(
            _make_request({"X-AxPoint-Enabled-Pack": "other_pack"}),
            "supply_chain",
            required=True,
        )
    assert exc_pack_mismatch.value.status_code == 403
    assert exc_pack_mismatch.value.error_code == "PACK_DISABLED"


def test_large_csv_duckdb_normalizes_columns_and_cleans_up_on_failure(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """#15: DuckDB large CSV normalizes column names and removes partial parquet on error."""
    csv_path = tmp_path / "orders.csv"
    csv_path.write_text(
        '""q""col, spaced ,Order ID\n1,42.5,A1\n2,99.0,A2\n',
        encoding="utf-8",
    )

    parser = CsvParser()
    staging = tmp_path / "staging"
    ctx_ok = ParseContext(
        tenant_id="default",
        parse_id="p-csv-ok",
        staging_dir=staging,
        filename="orders.csv",
        write_staging=True,
    )
    res = parser._parse_large_duckdb_path(csv_path, ctx_ok, source_format="csv")
    assert res.engine == "duckdb-copy-csv"
    assert len(res.tables) == 1
    col_names = [c.name for c in res.tables[0].columns]
    assert col_names == ["qcol", "spaced", "Order ID"]
    assert any(w.code == "COLUMN_RENAMED" for w in ctx_ok.warnings)
    pq_file = staging / "orders.parquet"
    assert pq_file.is_file()
    assert pq.read_table(pq_file).column_names == ["qcol", "spaced", "Order ID"]

    ctx_no_stage = ParseContext(
        tenant_id="default",
        parse_id="p-csv-nostage",
        staging_dir=tmp_path / "staging_nostage",
        filename="orders.csv",
        write_staging=False,
    )
    parser._parse_large_duckdb_path(csv_path, ctx_no_stage, source_format="csv")
    assert not (tmp_path / "staging_nostage" / "orders.parquet").exists()

    ctx_fail = ParseContext(
        tenant_id="default",
        parse_id="p-csv-fail",
        staging_dir=tmp_path / "staging_fail",
        filename="orders.csv",
        write_staging=True,
    )

    def _boom_profile(*_args: Any, **_kwargs: Any) -> Any:
        raise RuntimeError("simulated profiling crash")

    monkeypatch.setattr("parsers.csv_parser.profile_polars_df", _boom_profile)
    with pytest.raises(RuntimeError, match="simulated profiling crash"):
        parser._parse_large_duckdb_path(csv_path, ctx_fail, source_format="csv")
    assert not (tmp_path / "staging_fail" / "orders.parquet").exists()

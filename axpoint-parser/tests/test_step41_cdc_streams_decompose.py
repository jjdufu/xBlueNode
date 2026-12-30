from __future__ import annotations

import io
import json
import socket
import struct
import tempfile
import threading
from datetime import UTC, datetime
from decimal import Decimal
from pathlib import Path
from typing import Any

import httpx
import pyarrow as pa
import pyarrow.parquet as pq
import pymysql
import pytest
from fastapi.testclient import TestClient

from connectors.cdc_mysql import (
    BINLOG_DUMP_NON_BLOCK,
    COM_BINLOG_DUMP,
    MYSQL_DELETE_ROWS_EVENT_V2,
    MYSQL_FORMAT_DESCRIPTION_EVENT,
    MYSQL_ROTATE_EVENT,
    MYSQL_TABLE_MAP_EVENT,
    MYSQL_TYPE_DATETIME2,
    MYSQL_TYPE_LONGLONG,
    MYSQL_TYPE_NEWDECIMAL,
    MYSQL_TYPE_VARCHAR,
    MYSQL_UPDATE_ROWS_EVENT_V2,
    MYSQL_WRITE_ROWS_EVENT_V1,
    MYSQL_WRITE_ROWS_EVENT_V2,
    build_com_binlog_dump_packet,
    frame_mysql_packet,
    parse_mysql_row_binlog_stream,
    read_mysql_cdc,
    stream_mysql_binlog_cdc,
)
from connectors.cdc_pg import (
    SNAPSHOT_PK_DIFF_MAX_ROWS,
    peek_postgres_cdc,
    read_postgres_cdc,
)
from connectors.hdfs import HdfsConnector
from connectors.mqtt_stream import (
    MQTT_RING_BUFFER_MAXLEN,
    MqttSubscriberPool,
    get_mqtt_subscriber_pool,
    shutdown_mqtt_subscriber_pool,
)
from connectors.nosql import RedisConnector
from connectors.object_store import S3Connector, iter_stream_batches
from connectors.sql_family import PostgresConnector
from connectors.trino import TrinoConnector
from lake.writer import apply_cdc_events, preview_lake, sync_dataset
from main import app
from schemas import (
    LakePreviewRequest,
    QualityRule,
    SyncRequest,
)
from security import SidecarError

TEST_INTERNAL_TOKEN = "step41-internal-token-0123456789abcdef0123456789"


def _make_binlog_event(
    event_type: int,
    log_pos: int,
    body: bytes,
    *,
    timestamp: int = 1767225600,
    checksum: bytes = b"",
) -> bytes:
    total_len = 19 + len(body) + len(checksum)
    hdr = struct.pack("<IBIIIH", timestamp, event_type, 77, total_len, log_pos, 0)
    return hdr + body + checksum


def _encode_newdecimal_10_2(cents: int) -> bytes:
    """Encode signed cents into MySQL DECIMAL(10, 2) binary format (intg=8 -> 4B, frac=2 -> 1B)."""
    negative = cents < 0
    abs_cents = abs(cents)
    int_part, frac_part = divmod(abs_cents, 100)
    raw = bytearray(int_part.to_bytes(4, "big") + frac_part.to_bytes(1, "big"))
    raw[0] ^= 0x80
    if negative:
        for idx in range(len(raw)):
            raw[idx] ^= 0xFF
    return bytes(raw)


def _encode_datetime2_fsp0(dt: datetime) -> bytes:
    ym = dt.year * 13 + dt.month
    val = (
        0x8000000000
        | ((ym & 0x1FFFF) << 22)
        | ((dt.day & 0x1F) << 17)
        | ((dt.hour & 0x1F) << 12)
        | ((dt.minute & 0x3F) << 6)
        | (dt.second & 0x3F)
    )
    return val.to_bytes(5, "big")


def _encode_real_mysql_row(
    order_id: int,
    customer_code: str | None,
    amount_cents: int,
    created_dt: datetime,
) -> bytes:
    null_bits = 0
    if customer_code is None:
        null_bits |= 1 << 1
    parts = [bytes([null_bits]), struct.pack("<Q", order_id)]
    if customer_code is not None:
        raw_s = customer_code.encode("utf-8")
        parts.append(bytes([len(raw_s)]) + raw_s)
    parts.append(_encode_newdecimal_10_2(amount_cents))
    parts.append(_encode_datetime2_fsp0(created_dt))
    return b"".join(parts)


def _build_fde_event_with_crc32(log_pos: int = 120) -> bytes:
    post_hdr_lens = bytes([8] * 40)
    body = (
        struct.pack("<H", 4)
        + b"8.0.36-axpoint".ljust(50, b"\x00")
        + struct.pack("<I", 1767225600)
        + bytes([19])
        + post_hdr_lens
        + bytes([1])  # checksum_alg = CRC32
        + b"\xaa\xbb\xcc\xdd"
    )
    return _make_binlog_event(MYSQL_FORMAT_DESCRIPTION_EVENT, log_pos, body)


def _build_table_map_body(
    table_id: int,
    schema: str,
    table: str,
    *,
    include_optional_tlv: bool = True,
) -> bytes:
    db_b = schema.encode("utf-8")
    tbl_b = table.encode("utf-8")
    col_types = bytes(
        [
            MYSQL_TYPE_LONGLONG,
            MYSQL_TYPE_VARCHAR,
            MYSQL_TYPE_NEWDECIMAL,
            MYSQL_TYPE_DATETIME2,
        ]
    )
    # Metadata: LONGLONG(0B), VARCHAR(2B=64), NEWDECIMAL(2B: prec=10, scale=2), DATETIME2(1B: fsp=0)
    meta = struct.pack("<H", 64) + bytes([10, 2, 0])
    null_bmap = bytes([0x02])  # col 1 nullable
    tlv = b""
    if include_optional_tlv:
        # Type 1 = SIGNEDNESS: col 0 (LONGLONG) is unsigned -> MSB 0x80
        tlv += bytes([1, 1, 0x80])
    return (
        table_id.to_bytes(6, "little")
        + struct.pack("<H", 0)
        + bytes([len(db_b)])
        + db_b
        + b"\x00"
        + bytes([len(tbl_b)])
        + tbl_b
        + b"\x00"
        + bytes([len(col_types)])
        + col_types
        + bytes([len(meta)])
        + meta
        + null_bmap
        + tlv
    )


def test_mysql_row_binlog_protocol_decoder_and_socket_stream(tmp_path: Path) -> None:
    crc_tail = b"\x11\x22\x33\x44"
    dt1 = datetime(2026, 5, 1, 8, 30, 0, tzinfo=UTC)
    dt2 = datetime(2026, 5, 1, 9, 15, 0, tzinfo=UTC)

    rotate_body = struct.pack("<Q", 4) + b"mysql-bin.000007"
    tmap_body = _build_table_map_body(109, "erp", "orders")

    row_v2_prefix = (109).to_bytes(6, "little") + struct.pack("<HH", 0, 2) + bytes([4, 0x0F])
    write_body = (
        row_v2_prefix
        + _encode_real_mysql_row(1001, "CUST-A", 128050, dt1)
        + _encode_real_mysql_row(1002, None, 45000, dt1)
    )
    upd_prefix = (109).to_bytes(6, "little") + struct.pack("<HH", 0, 2) + bytes([4, 0x0F, 0x0F])
    update_body = upd_prefix + _encode_real_mysql_row(
        1001, "CUST-A", 128050, dt1
    ) + _encode_real_mysql_row(1001, "CUST-A-VIP", 159900, dt2)
    delete_body = row_v2_prefix + _encode_real_mysql_row(1002, None, 45000, dt1)

    # Also test V1 WRITE_ROWS_EVENT (0x17, 8-byte post-header without extra_data_len)
    row_v1_prefix = (109).to_bytes(6, "little") + struct.pack("<H", 0) + bytes([4, 0x0F])
    write_v1_body = row_v1_prefix + _encode_real_mysql_row(1003, "CUST-C", 8800, dt2)

    frames = [
        _make_binlog_event(MYSQL_ROTATE_EVENT, 0, rotate_body, timestamp=0),
        _build_fde_event_with_crc32(120),
        _make_binlog_event(MYSQL_TABLE_MAP_EVENT, 210, tmap_body, checksum=crc_tail),
        _make_binlog_event(MYSQL_WRITE_ROWS_EVENT_V2, 340, write_body, checksum=crc_tail),
        _make_binlog_event(MYSQL_UPDATE_ROWS_EVENT_V2, 490, update_body, checksum=crc_tail),
        _make_binlog_event(MYSQL_DELETE_ROWS_EVENT_V2, 580, delete_body, checksum=crc_tail),
        _make_binlog_event(MYSQL_WRITE_ROWS_EVENT_V1, 660, write_v1_body, checksum=crc_tail),
    ]

    col_names = ["order_id", "customer_code", "amount", "created_at"]
    events, meta = parse_mysql_row_binlog_stream(
        frames,
        column_names=col_names,
        primary_key=["order_id"],
        target_schema="erp",
        target_table="orders",
    )
    assert [(e.op, e.pk["order_id"]) for e in events] == [
        ("I", 1001),
        ("I", 1002),
        ("U", 1001),
        ("D", 1002),
        ("I", 1003),
    ]
    assert events[0].row_after is not None
    assert events[0].row_after["amount"] == Decimal("1280.50")
    assert events[0].row_after["created_at"] == dt1
    assert events[2].row_after is not None
    assert events[2].row_after["customer_code"] == "CUST-A-VIP"
    assert events[2].row_after["amount"] == Decimal("1599.00")
    assert meta["binlog_file"] == "mysql-bin.000007"
    assert meta["binlog_pos"] == 660
    assert meta["checksum_bytes"] == 4

    # Verify COM_BINLOG_DUMP (0x12) wire packet framing and real socket streaming
    dump_pkt = build_com_binlog_dump_packet(
        "mysql-bin.000006", 4, server_id=9001, flags=BINLOG_DUMP_NON_BLOCK
    )
    assert dump_pkt[4] == COM_BINLOG_DUMP
    unpacked_pos, unpacked_flags, unpacked_srv = struct.unpack("<IHI", dump_pkt[5:15])
    assert (unpacked_pos, unpacked_flags, unpacked_srv) == (4, BINLOG_DUMP_NON_BLOCK, 9001)
    assert dump_pkt[15:] == b"mysql-bin.000006"

    client_sock, server_sock = socket.socketpair()
    sent_wire_commands: list[bytes] = []

    def _fake_mysql_master() -> None:
        try:
            req_bytes = server_sock.recv(256)
            sent_wire_commands.append(req_bytes)
            wire_frames = [
                _make_binlog_event(
                    MYSQL_ROTATE_EVENT, 0, rotate_body, timestamp=0, checksum=crc_tail
                ),
                *frames[1:],
            ]
            for idx, ev in enumerate(wire_frames, start=1):
                net_pkt = frame_mysql_packet(b"\x00" + ev, sequence_id=idx)
                server_sock.sendall(net_pkt)
            eof_pkt = frame_mysql_packet(
                b"\xfe\x00\x00\x02\x00", sequence_id=len(wire_frames) + 1
            )
            server_sock.sendall(eof_pkt)
        finally:
            server_sock.close()

    srv_thread = threading.Thread(target=_fake_mysql_master, daemon=True)
    srv_thread.start()

    class _FakeCursor:
        def __init__(self) -> None:
            self._last_sql = ""

        def __enter__(self) -> _FakeCursor:
            return self

        def __exit__(self, *_args: Any) -> None:
            return None

        def execute(self, sql: str, _params: Any = None) -> None:
            self._last_sql = sql.upper()

        def fetchone(self) -> Any:
            if "BINLOG_FORMAT" in self._last_sql:
                return ("ROW", "FULL")
            if "BINLOG_CHECKSUM" in self._last_sql:
                return ("CRC32",)
            if "BINARY LOG STATUS" in self._last_sql or "MASTER STATUS" in self._last_sql:
                return ("mysql-bin.000006", 4)
            return None

        def fetchall(self) -> Any:
            if "INFORMATION_SCHEMA.COLUMNS" in self._last_sql:
                return [
                    ("order_id", "bigint unsigned"),
                    ("customer_code", "varchar(16)"),
                    ("amount", "decimal(10,2)"),
                    ("created_at", "datetime"),
                ]
            return []

    class _FakePyMySqlConn:
        def __init__(self, sock: socket.socket) -> None:
            self._sock = sock
            self._rfile = sock.makefile("rb")

        def cursor(self) -> _FakeCursor:
            return _FakeCursor()

        def close(self) -> None:
            self._rfile.close()
            self._sock.close()

    class _UnusedEngine:
        url = None

    streamed_events, streamed_meta = stream_mysql_binlog_cdc(
        _UnusedEngine(),  # type: ignore[arg-type]
        database="erp",
        table="orders",
        primary_key=["order_id"],
        cdc_slot_meta={"server_id": 9001},
        connection_factory=lambda: _FakePyMySqlConn(client_sock),
    )
    srv_thread.join(timeout=3.0)

    assert len(sent_wire_commands) == 1
    assert sent_wire_commands[0][4] == COM_BINLOG_DUMP
    assert [(e.op, e.pk["order_id"]) for e in streamed_events] == [
        ("I", 1001),
        ("I", 1002),
        ("U", 1001),
        ("D", 1002),
        ("I", 1003),
    ]
    assert streamed_meta["binlog_file"] == "mysql-bin.000007"
    assert streamed_meta["binlog_pos"] == 660

    dsn = f"ducklake:{tmp_path / 'mysql_cdc.ducklake'}"
    res = apply_cdc_events(
        tenant_id="default",
        dataset_id="ds-mysql-orders",
        batch_id="b-mysql-1",
        lake_table="mysql_orders_cdc",
        primary_key=["order_id"],
        schema_policy="ADDITIVE",
        expected_schema=[],
        quality_rules=[],
        events=streamed_events,
        cdc_slot_meta=streamed_meta,
        data_root=tmp_path,
        catalog_dsn=dsn,
    )
    assert res.rows_written == 2
    assert res.total_rows == 2
    prev = preview_lake(
        LakePreviewRequest(tenant_id="default", lake_table="mysql_orders_cdc", limit=10),
        data_root=tmp_path,
        catalog_dsn=dsn,
    )
    by_id = {int(r["order_id"]): r for r in prev.rows}
    assert set(by_id.keys()) == {1001, 1003}
    assert by_id[1001]["customer_code"] == "CUST-A-VIP"


def test_mysql_cdc_rejects_non_row_binlog_and_missing_privileges() -> None:
    class _BadFormatCursor:
        def __enter__(self) -> _BadFormatCursor:
            return self

        def __exit__(self, *_args: Any) -> None:
            return None

        def execute(self, _sql: str, _params: Any = None) -> None:
            return None

        def fetchone(self) -> Any:
            return ("STATEMENT", "MINIMAL")

    class _BadFormatConn:
        def cursor(self) -> _BadFormatCursor:
            return _BadFormatCursor()

        def close(self) -> None:
            return None

    with pytest.raises(SidecarError) as exc_info:
        stream_mysql_binlog_cdc(
            object(),  # type: ignore[arg-type]
            database="erp",
            table="orders",
            primary_key=["order_id"],
            cdc_slot_meta={},
            connection_factory=_BadFormatConn,
        )
    assert exc_info.value.status_code == 422
    assert exc_info.value.error_code == "MYSQL_BINLOG_ROW_REQUIRED"

    class _NoPrivCursor:
        def __init__(self) -> None:
            self._sql = ""

        def __enter__(self) -> _NoPrivCursor:
            return self

        def __exit__(self, *_args: Any) -> None:
            return None

        def execute(self, sql: str, _params: Any = None) -> None:
            self._sql = sql.upper()
            if "BINARY LOG STATUS" in self._sql or "MASTER STATUS" in self._sql:
                raise pymysql.err.OperationalError(
                    1227, "Access denied; need REPLICATION CLIENT privilege"
                )

        def fetchone(self) -> Any:
            if "BINLOG_FORMAT" in self._sql:
                return ("ROW", "FULL")
            return ("NONE",)

        def fetchall(self) -> Any:
            return [("order_id", "bigint")]

    class _NoPrivConn:
        def cursor(self) -> _NoPrivCursor:
            return _NoPrivCursor()

        def close(self) -> None:
            return None

    with pytest.raises(SidecarError) as priv_exc:
        stream_mysql_binlog_cdc(
            object(),  # type: ignore[arg-type]
            database="erp",
            table="orders",
            primary_key=["order_id"],
            cdc_slot_meta={},
            connection_factory=_NoPrivConn,
        )
    assert priv_exc.value.status_code == 422
    assert priv_exc.value.error_code == "CDC_SLOT_UNAVAILABLE"


def test_postgres_advancing_logical_slot_only_after_ducklake_commit(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    dsn = f"ducklake:{tmp_path / 'pg_cdc.ducklake'}"

    class _FakePgState:
        def __init__(self) -> None:
            self.wal_level = "logical"
            self.slot_exists = True
            self.confirmed_lsn = "0/16B3000"
            self.lag_bytes = 16384
            self.advance_calls: list[tuple[str, str]] = []
            self.table_scan_attempted = False
            self.peek_rows: list[tuple[str, str]] = [
                (
                    "0/16B3748",
                    "table public.orders: INSERT: order_id[integer]:10 "
                    "status[text]:'PAID' amount[numeric]:200.0",
                ),
                (
                    "0/16B3900",
                    "table public.orders: INSERT: order_id[integer]:20 "
                    "status[text]:'NEW' amount[numeric]:90.0",
                ),
            ]

    state = _FakePgState()

    class _FakeResult:
        def __init__(self, rows: list[tuple[Any, ...]], keys: list[str] | None = None) -> None:
            self._rows = rows
            self._keys = keys or []

        def fetchone(self) -> tuple[Any, ...] | None:
            return self._rows[0] if self._rows else None

        def fetchall(self) -> list[tuple[Any, ...]]:
            return list(self._rows)

        def keys(self) -> list[str]:
            return list(self._keys)

    class _FakePgConn:
        def __enter__(self) -> _FakePgConn:
            return self

        def __exit__(self, *_args: Any) -> None:
            return None

        def execute(self, clause: Any, params: dict[str, Any] | None = None) -> _FakeResult:
            sql = str(clause)
            p = params or {}
            if "SHOW wal_level" in sql:
                return _FakeResult([(state.wal_level,)])
            if "FROM pg_replication_slots" in sql:
                if not state.slot_exists:
                    return _FakeResult([])
                return _FakeResult([("test_decoding", state.confirmed_lsn, state.lag_bytes)])
            if "pg_logical_slot_peek_changes" in sql:
                return _FakeResult(state.peek_rows)
            if "pg_replication_slot_advance" in sql:
                state.advance_calls.append((str(p["slot"]), str(p["lsn"])))
                state.confirmed_lsn = str(p["lsn"])
                state.lag_bytes = 0
                return _FakeResult([(p["slot"], p["lsn"])])
            if "SELECT * FROM" in sql:
                state.table_scan_attempted = True
                return _FakeResult([])
            return _FakeResult([])

        def commit(self) -> None:
            return None

    class _FakePgEngine:
        def connect(self) -> _FakePgConn:
            return _FakePgConn()

        def dispose(self) -> None:
            return None

    fake_engine = _FakePgEngine()
    monkeypatch.setattr(PostgresConnector, "_get_engine", lambda self: fake_engine)

    # 1. Guard: missing slot_name or non-logical wal_level raises 422 CDC_SLOT_UNAVAILABLE
    state.wal_level = "replica"
    with pytest.raises(SidecarError) as wal_exc:
        read_postgres_cdc(
            fake_engine,  # type: ignore[arg-type]
            schema="public",
            table="orders",
            primary_key=["order_id"],
            cdc_slot_meta={"slot_name": "axpoint_orders_slot"},
        )
    assert wal_exc.value.status_code == 422
    assert wal_exc.value.error_code == "CDC_SLOT_UNAVAILABLE"
    assert state.table_scan_attempted is False

    state.wal_level = "logical"
    state.slot_exists = False
    with pytest.raises(SidecarError) as slot_exc:
        read_postgres_cdc(
            fake_engine,  # type: ignore[arg-type]
            schema="public",
            table="orders",
            primary_key=["order_id"],
            cdc_slot_meta={"slot_name": "axpoint_orders_slot"},
        )
    assert slot_exc.value.status_code == 422
    assert slot_exc.value.error_code == "CDC_SLOT_UNAVAILABLE"
    assert state.table_scan_attempted is False

    # 2. Verify peek_postgres_cdc does NOT advance slot before DuckLake commit
    state.slot_exists = True
    peeked = peek_postgres_cdc(
        fake_engine,  # type: ignore[arg-type]
        schema="public",
        table="orders",
        primary_key=["order_id"],
        cdc_slot_meta={"slot_name": "axpoint_orders_slot"},
    )
    assert len(peeked.events) == 2
    assert state.advance_calls == []
    assert peeked.cdc_slot_meta["slot_advanced"] is False
    assert peeked.cdc_slot_meta["lag_bytes"] == 16384

    # 3. Verify failed/blocked DuckLake commit does NOT advance PostgreSQL slot LSN
    state.peek_rows = [
        (
            "0/16B3748",
            "table public.orders: INSERT: order_id[integer]:10 "
            "status[text]:null amount[numeric]:5.0",
        )
    ]
    blocked_req = SyncRequest(
        tenant_id="default",
        dataset_id="ds-pg-cdc",
        batch_id="b-pg-blocked",
        connector_type="POSTGRES",
        config={"host": "127.0.0.1", "database": "erp"},
        allow_private_network=True,
        source_ref={"schema": "public", "table": "orders"},
        sync_mode="LOG_CDC",
        primary_key=["order_id"],
        cdc_slot_meta={"slot_name": "axpoint_orders_slot"},
        lake_table="pg_orders_cdc",
        quality_rules=[
            QualityRule(rule_kind="NOT_NULL", column_name="status", on_fail="BLOCK")
        ],
    )
    with pytest.raises(SidecarError) as q_exc:
        sync_dataset(
            blocked_req,
            data_root=tmp_path,
            catalog_dsn=dsn,
            raise_on_quality_block=True,
        )
    assert q_exc.value.error_code == "QUALITY_BLOCKED"
    assert state.advance_calls == []
    assert state.confirmed_lsn == "0/16B3000"

    # 4. Valid batch commits to DuckLake and THEN advances PG slot LSN + records lag_bytes=0
    state.peek_rows = [
        (
            "0/16B3748",
            "table public.orders: INSERT: order_id[integer]:10 "
            "status[text]:'PAID' amount[numeric]:200.0",
        ),
        (
            "0/16B3900",
            "table public.orders: INSERT: order_id[integer]:20 "
            "status[text]:'SHIPPED' amount[numeric]:90.0",
        ),
    ]
    ok_req = blocked_req.model_copy(update={"batch_id": "b-pg-1"})
    res1 = sync_dataset(
        ok_req,
        data_root=tmp_path,
        catalog_dsn=dsn,
        raise_on_quality_block=True,
    )
    assert res1.rows_written == 2
    assert state.advance_calls == [("axpoint_orders_slot", "0/16B3900")]
    assert res1.cdc_slot_meta["confirmed_lsn"] == "0/16B3900"
    assert res1.cdc_slot_meta["lag_bytes"] == 0
    assert res1.cdc_slot_meta["slot_advanced"] is True

    # Batch 2: hard DELETE order 10 -> advances slot to 0/16B4200
    state.peek_rows = [
        ("0/16B4200", "table public.orders: DELETE: order_id[integer]:10"),
    ]
    req2 = ok_req.model_copy(
        update={"batch_id": "b-pg-2", "cdc_slot_meta": res1.cdc_slot_meta}
    )
    res2 = sync_dataset(req2, data_root=tmp_path, catalog_dsn=dsn)
    assert res2.rows_deleted == 1
    assert res2.total_rows == 1
    assert state.advance_calls[-1] == ("axpoint_orders_slot", "0/16B4200")
    assert res2.cdc_slot_meta["confirmed_lsn"] == "0/16B4200"


def test_snapshot_pk_diff_enforces_200k_row_cap() -> None:
    class _OverCapResult:
        def fetchone(self) -> tuple[int]:
            return (SNAPSHOT_PK_DIFF_MAX_ROWS + 1,)

        def fetchall(self) -> list[Any]:
            return []

        def keys(self) -> list[str]:
            return ["id"]

    class _OverCapConn:
        def __enter__(self) -> _OverCapConn:
            return self

        def __exit__(self, *_args: Any) -> None:
            return None

        def execute(self, *_args: Any, **_kwargs: Any) -> _OverCapResult:
            return _OverCapResult()

    class _OverCapEngine:
        def connect(self) -> _OverCapConn:
            return _OverCapConn()

    with pytest.raises(SidecarError) as pg_cap_exc:
        read_postgres_cdc(
            _OverCapEngine(),  # type: ignore[arg-type]
            schema="public",
            table="huge_orders",
            primary_key=["id"],
            cdc_slot_meta={},
            sync_mode="SNAPSHOT_PK_DIFF",
        )
    assert pg_cap_exc.value.status_code == 422
    assert pg_cap_exc.value.error_code == "SNAPSHOT_PK_DIFF_LIMIT_EXCEEDED"

    with pytest.raises(SidecarError) as my_cap_exc:
        read_mysql_cdc(
            _OverCapEngine(),  # type: ignore[arg-type]
            database="erp",
            table="huge_orders",
            primary_key=["id"],
            cdc_slot_meta={},
            sync_mode="SNAPSHOT_PK_DIFF",
        )
    assert my_cap_exc.value.status_code == 422
    assert my_cap_exc.value.error_code == "SNAPSHOT_PK_DIFF_LIMIT_EXCEEDED"


def test_persistent_mqtt_ring_buffer_zero_drop_across_sync_intervals(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    import paho.mqtt.client as mqtt

    shutdown_mqtt_subscriber_pool()
    created_clients: list[Any] = []

    class _FakeMqttMsg:
        def __init__(self, topic: str, payload: bytes, mid: int) -> None:
            self.topic = topic
            self.payload = payload
            self.mid = mid

    class _FakePahoClient:
        def __init__(
            self,
            _cb_version: Any = None,
            *,
            client_id: str = "",
            clean_session: bool | None = None,
        ) -> None:
            self.client_id = client_id
            self.clean_session = clean_session
            self.on_connect: Any = None
            self.on_message: Any = None
            self.subscribed: list[tuple[str, int]] = []
            self.disconnected = False
            created_clients.append(self)

        def username_pw_set(self, _u: str, _p: str | None = None) -> None:
            return None

        def connect(self, _host: str, _port: int, keepalive: int = 30) -> int:
            assert keepalive >= 5
            return 0

        def subscribe(self, topic: str, qos: int = 0) -> tuple[int, int]:
            self.subscribed.append((topic, qos))
            return (0, 1)

        def loop_start(self) -> None:
            return None

        def loop_stop(self) -> None:
            return None

        def disconnect(self) -> None:
            self.disconnected = True

    monkeypatch.setattr(mqtt, "Client", _FakePahoClient)

    dsn = f"ducklake:{tmp_path / 'mqtt_durable.ducklake'}"
    base_req = SyncRequest(
        tenant_id="tenant_iot",
        dataset_id="ds-mqtt-sensors",
        batch_id="mqtt-b1",
        connector_type="MQTT",
        config={
            "host": "127.0.0.1",
            "port": 1883,
            "qos": 1,
            "client_id": "axpoint_tenant_iot_sensors",
            "sample_seconds": 0.05,
            "idle_ttl_seconds": 30.0,
        },
        allow_private_network=True,
        source_ref={"topic": "factory/line1/telemetry"},
        sync_mode="APPEND",
        lake_table="mqtt_telemetry",
    )

    # Tick 0: establishes persistent subscription in pool (clean_session=False, qos=1)
    r0 = sync_dataset(base_req, data_root=tmp_path, catalog_dsn=dsn)
    assert r0.rows_written == 0
    assert len(created_clients) == 1
    live_cli = created_clients[0]
    assert live_cli.clean_session is False
    assert live_cli.subscribed == [("factory/line1/telemetry", 1)]
    assert live_cli.disconnected is False

    pool = get_mqtt_subscriber_pool()
    assert len(pool.active_keys) == 1
    sub = pool.get(pool.active_keys[0])
    assert sub is not None
    assert sub._ring.maxlen == MQTT_RING_BUFFER_MAXLEN

    # Publish 60 messages BETWEEN polling intervals while NO sync request is running
    for seq in range(60):
        payload = json.dumps({"seq": seq, "temp": 20.0 + seq * 0.1}).encode("utf-8")
        live_cli.on_message(live_cli, None, _FakeMqttMsg("factory/line1/telemetry", payload, seq))

    assert sub.buffered_count == 60

    # Tick 1: drains all 60 buffered messages without opening a second client
    r1 = sync_dataset(
        base_req.model_copy(update={"batch_id": "mqtt-b2"}),
        data_root=tmp_path,
        catalog_dsn=dsn,
    )
    assert len(created_clients) == 1
    assert r1.rows_written == 60
    assert r1.stream_offsets == {"0": "60"}

    # Publish another 40 messages during the next polling gap
    for seq in range(60, 100):
        payload = json.dumps({"seq": seq, "temp": 20.0 + seq * 0.1}).encode("utf-8")
        live_cli.on_message(live_cli, None, _FakeMqttMsg("factory/line1/telemetry", payload, seq))

    # Tick 2: drains remaining 40 messages -> 100 total rows in DuckLake, zero drop
    r2 = sync_dataset(
        base_req.model_copy(
            update={"batch_id": "mqtt-b3", "stream_offsets": r1.stream_offsets}
        ),
        data_root=tmp_path,
        catalog_dsn=dsn,
    )
    assert len(created_clients) == 1
    assert r2.rows_written == 40
    assert r2.total_rows == 100
    assert r2.stream_offsets == {"0": "100"}

    # Verify idle TTL eviction closes and disconnects cleanly
    local_pool = MqttSubscriberPool()
    ev_sub = local_pool.acquire(
        tenant_id="t1",
        host="127.0.0.1",
        port=1883,
        tls=False,
        username=None,
        auth_token=None,
        client_id="cid_ttl",
        topic_filter="sensors/#",
        idle_ttl_seconds=10.0,
        client_factory=lambda cid, cs: _FakePahoClient(client_id=cid, clean_session=cs),
        now_monotonic=100.0,
    )
    assert local_pool.evict_idle(now_monotonic=105.0) == 0
    assert local_pool.evict_idle(now_monotonic=111.0) == 1
    assert ev_sub.is_closed is True
    shutdown_mqtt_subscriber_pool()


def test_streaming_s3_hdfs_trino_and_redis_chunked_readers(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # 1. Non-seekable StreamingBody Parquet + CSV chunk streaming without disk temp files
    src_tbl = pa.table(
        {
            "event_id": list(range(120)),
            "station": [f"ST-{i % 6}" for i in range(120)],
            "load_mw": [float(i) * 1.25 for i in range(120)],
        }
    )
    pq_buf = io.BytesIO()
    pq.write_table(src_tbl, pq_buf, row_group_size=30)
    pq_bytes = pq_buf.getvalue()

    class _NonSeekableStreamingBody:
        def __init__(self, raw: bytes) -> None:
            self._bio = io.BytesIO(raw)

        def read(self, amt: int | None = None) -> bytes:
            return self._bio.read(-1 if amt is None else amt)

    pq_batches = list(
        iter_stream_batches(
            _NonSeekableStreamingBody(pq_bytes),
            "grid_metrics.parquet",
            source_label="s3://axpoint-bucket/grid_metrics.parquet",
            tenant_id="default",
            batch_rows=25,
        )
    )
    assert sum(rb.num_rows for rb in pq_batches) == 120
    assert all(rb.num_rows <= 25 for rb in pq_batches)
    assert "_source_file" in pq_batches[0].schema.names

    # S3Connector streaming read via fake s3fs (verifying no temp files are created)
    class _FakeS3Fs:
        def find(self, _root: str, detail: bool = True) -> dict[str, Any]:
            assert detail is True
            return {
                "ax-bucket/lake/part1.parquet": {
                    "type": "file",
                    "LastModified": datetime(2026, 5, 1, 0, 0, tzinfo=UTC),
                }
            }

        def open(self, _key: str, _mode: str = "rb") -> io.BytesIO:
            return io.BytesIO(pq_bytes)

    s3_conn = S3Connector(config={"bucket": "ax-bucket"}, secrets={})
    assert not hasattr(s3_conn, "_download_to_temp")
    monkeypatch.setattr(s3_conn, "_get_fs", lambda: _FakeS3Fs())
    monkeypatch.setattr(
        tempfile,
        "NamedTemporaryFile",
        lambda *_a, **_k: (_ for _ in ()).throw(AssertionError("temp file creation forbidden")),
    )
    monkeypatch.setattr(
        tempfile,
        "mkstemp",
        lambda *_a, **_k: (_ for _ in ()).throw(AssertionError("temp file creation forbidden")),
    )
    s3_batches = list(
        s3_conn.read({"glob": "lake/*.parquet"}, "SNAPSHOT", None, None, batch_rows=40)
    )
    assert [b.batch.num_rows for b in s3_batches] == [40, 40, 40]

    # 2. HDFS WebHDFS redirect + chunked Parquet stream
    def _webhdfs_handler(request: httpx.Request) -> httpx.Response:
        op = request.url.params.get("op")
        if op == "LISTSTATUS":
            return httpx.Response(
                200,
                json={
                    "FileStatuses": {
                        "FileStatus": [
                            {
                                "pathSuffix": "part-000.parquet",
                                "type": "FILE",
                                "modificationTime": 1767225600000,
                            }
                        ]
                    }
                },
            )
        if op == "OPEN" and request.url.port == 9870:
            return httpx.Response(
                307,
                headers={
                    "Location": "http://127.0.0.1:9864/webhdfs/v1/warehouse/part-000.parquet?op=OPEN"
                },
            )
        return httpx.Response(200, content=pq_bytes)

    hdfs_conn = HdfsConnector(
        config={"namenode_url": "http://127.0.0.1:9870", "base_path": "/warehouse"},
        secrets={},
        allow_private_network=True,
    )
    hdfs_conn._client = httpx.Client(transport=httpx.MockTransport(_webhdfs_handler))
    try:
        hdfs_batches = list(
            hdfs_conn.read({"glob": "*.parquet"}, "SNAPSHOT", None, None, batch_rows=25)
        )
        assert sum(b.batch.num_rows for b in hdfs_batches) == 120
    finally:
        hdfs_conn.close()

    # 3. Trino /v1/statement multi-page streaming with APPEND cursor pushdown
    trino_sql_seen: list[str] = []

    def _trino_handler(request: httpx.Request) -> httpx.Response:
        if request.method == "POST" and request.url.path == "/v1/statement":
            trino_sql_seen.append(request.content.decode("utf-8"))
            return httpx.Response(
                200,
                json={
                    "id": "q1",
                    "columns": [{"name": "event_id"}, {"name": "station"}],
                    "data": [[101, "ST-1"], [102, "ST-2"]],
                    "nextUri": "http://127.0.0.1:8080/v1/statement/q1/2",
                },
            )
        return httpx.Response(
            200,
            json={
                "id": "q1",
                "columns": [{"name": "event_id"}, {"name": "station"}],
                "data": [[103, "ST-3"]],
            },
        )

    trino_conn = TrinoConnector(
        config={"host": "127.0.0.1", "port": 8080, "catalog": "hive", "schema": "ods"},
        secrets={},
        allow_private_network=True,
    )
    trino_conn._client = httpx.Client(transport=httpx.MockTransport(_trino_handler))
    try:
        trino_batches = list(
            trino_conn.read(
                {"table": "grid_events"},
                "APPEND",
                "event_id",
                "100",
                batch_rows=2,
            )
        )
        assert [b.batch.num_rows for b in trino_batches] == [2, 1]
        assert trino_batches[-1].cursor_to == "103"
        assert 'WHERE "event_id" > 100' in trino_sql_seen[0]
    finally:
        trino_conn.close()

    # 4. Redis cursor-batched SCAN + pipeline chunk streaming
    pipeline_exec_calls = 0

    class _FakeRedisPipeline:
        def __init__(self, store: dict[str, dict[str, str]]) -> None:
            self._store = store
            self._ops: list[tuple[str, str]] = []

        def type(self, k: str) -> None:
            self._ops.append(("type", k))

        def hgetall(self, k: str) -> None:
            self._ops.append(("hgetall", k))

        def execute(self) -> list[Any]:
            nonlocal pipeline_exec_calls
            pipeline_exec_calls += 1
            out: list[Any] = []
            for op, k in self._ops:
                out.append("hash" if op == "type" else dict(self._store[k]))
            self._ops.clear()
            return out

    class _FakeRedisClient:
        def __init__(self) -> None:
            self.store = {f"dev:{i:03d}": {"cpu": str(i), "zone": "A"} for i in range(45)}
            self._keys = sorted(self.store.keys())

        def scan(
            self, cursor: int | str = 0, match: str = "*", count: int = 100
        ) -> tuple[int, list[str]]:
            assert match == "dev:*" and count >= 1
            idx = int(cursor)
            nxt = idx + 20
            if nxt >= len(self._keys):
                return 0, self._keys[idx:]
            return nxt, self._keys[idx:nxt]

        def pipeline(self, transaction: bool = False) -> _FakeRedisPipeline:
            assert transaction is False
            return _FakeRedisPipeline(self.store)

        def close(self) -> None:
            return None

    redis_conn = RedisConnector(
        config={"host": "127.0.0.1", "port": 6379},
        secrets={},
        allow_private_network=True,
    )
    monkeypatch.setattr(redis_conn, "_get_client", _FakeRedisClient)
    redis_batches = list(
        redis_conn.read({"pattern": "dev:*"}, "SNAPSHOT", None, None, batch_rows=15)
    )
    assert [b.batch.num_rows for b in redis_batches] == [15, 15, 15]
    assert pipeline_exec_calls == 6  # 3 SCAN pages x 2 pipelines (TYPE + HGETALL)


def test_wide_table_24_col_decomposition_and_geo_line_merge(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    dsn = f"ducklake:{tmp_path / 'step41_wide.ducklake'}"
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_INTERNAL_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.setenv("AXPOINT_LAKE_CATALOG_DSN", dsn)

    # 1. Seed a 24-column wide supply-chain ERP table into DuckLake (240 rows)
    wide_items: list[dict[str, Any]] = []
    for idx in range(240):
        cid = idx % 20
        wid = (idx * 7 + idx // 20) % 6
        sid = (idx * 3 + idx // 20) % 10
        wide_items.append(
            {
                "delivery_id": f"w-{idx}",
                "payload": [
                    {
                        # order_* (6 columns -> 240 distinct keys -> EVENT_DYNAMIC)
                        "order_id": f"ORD-{idx:04d}",
                        "order_ts": f"2026-05-{(idx % 28) + 1:02d}T10:00:00Z",
                        "order_status": "PAID" if idx % 3 else "SHIPPED",
                        "order_channel": "B2B" if idx % 2 == 0 else "DIRECT",
                        "order_amount": float(100 + idx * 7.5),
                        "order_priority": "HIGH" if idx % 5 == 0 else "NORMAL",
                        # customer_* (6 columns -> 20 distinct keys -> STATIC_FACT)
                        "customer_id": f"CUST-{cid:03d}",
                        "customer_name": f"Enterprise-{cid:03d}",
                        "customer_tier": "STRATEGIC" if cid < 5 else "STANDARD",
                        "customer_city": f"City-{cid % 8}",
                        "customer_segment": "MANUFACTURING" if cid % 2 == 0 else "RETAIL",
                        "customer_credit_grade": "AAA" if cid < 10 else "AA",
                        # warehouse_* (6 columns -> 6 distinct keys -> STATIC_FACT)
                        "warehouse_id": f"WH-{wid:02d}",
                        "warehouse_name": f"Hub-{wid:02d}",
                        "warehouse_region": ["EAST", "WEST", "SOUTH"][wid % 3],
                        "warehouse_capacity": 10000 + wid * 2500,
                        "warehouse_manager": f"Mgr-{wid:02d}",
                        "warehouse_type": "COLD_CHAIN" if wid % 2 else "AMBIENT",
                        # supplier_* (6 columns -> 10 distinct keys -> STATIC_FACT)
                        "supplier_id": f"SUP-{sid:02d}",
                        "supplier_name": f"Vendor-{sid:02d}",
                        "supplier_country": "CN" if sid < 8 else "DE",
                        "supplier_rating": round(4.1 + (sid % 5) * 0.15, 2),
                        "supplier_lead_days": 3 + (sid % 7),
                        "supplier_tier": "TIER_1" if sid < 4 else "TIER_2",
                    }
                ],
            }
        )

    client = TestClient(app)
    headers = {
        "X-AxPoint-Internal-Token": TEST_INTERNAL_TOKEN,
        "X-AxPoint-Tenant": "acme",
    }

    seed_resp = client.post(
        "/connectors/sync",
        headers=headers,
        json={
            "tenant_id": "acme",
            "dataset_id": "ds-wide-erp",
            "batch_id": "b-wide-1",
            "connector_type": "WEBHOOK",
            "config": {"record_path": "$[*]"},
            "source_ref": {"items": wide_items},
            "sync_mode": "SNAPSHOT",
            "lake_table": "erp_supply_wide",
        },
    )
    assert seed_resp.status_code == 200
    assert seed_resp.json()["rows_written"] == 240

    # Cross-tenant header mismatch must return 403 PERMISSION_DENIED
    forbidden_resp = client.post(
        "/lake/decompose_preview",
        headers=headers,
        json={"tenant_id": "other_tenant", "lake_table": "erp_supply_wide"},
    )
    assert forbidden_resp.status_code == 403

    dec_resp = client.post(
        "/lake/decompose_preview",
        headers=headers,
        json={
            "tenant_id": "acme",
            "lake_table": "erp_supply_wide",
            "sample_rows": 5000,
            "purity_threshold": 0.98,
        },
    )
    assert dec_resp.status_code == 200
    plan = dec_resp.json()
    assert plan["lake_table"] == "erp_supply_wide"
    assert plan["sampled_rows"] == 240
    assert plan["total_columns"] == 24

    entities_by_name = {e["entity_name"]: e for e in plan["suggested_entities"]}
    assert set(entities_by_name.keys()) == {"order", "customer", "warehouse", "supplier"}
    assert entities_by_name["order"]["tier"] == "EVENT_DYNAMIC"
    assert entities_by_name["order"]["distinct_keys"] == 240
    for dim_name, expected_dk in (("customer", 20), ("warehouse", 6), ("supplier", 10)):
        ent = entities_by_name[dim_name]
        assert ent["tier"] == "STATIC_FACT"
        assert ent["distinct_keys"] == expected_dk
        assert ent["functional_purity"] >= 0.98
        assert len(ent["columns"]) == 6

    link_tuples = {
        (lk["src_entity"], lk["dst_entity"], lk["src_key_column"], lk["fk_column"])
        for lk in plan["suggested_links"]
    }
    assert link_tuples == {
        ("order", "customer", "order_id", "customer_id"),
        ("order", "warehouse", "order_id", "warehouse_id"),
        ("order", "supplier", "order_id", "supplier_id"),
    }

    # Execute every generated derived_sql directly through POST /lake/materialize
    for ent_name, expected_rows in (
        ("customer", 20),
        ("warehouse", 6),
        ("supplier", 10),
        ("order", 240),
    ):
        mat_resp = client.post(
            "/lake/materialize",
            headers=headers,
            json={
                "tenant_id": "acme",
                "dataset_id": f"ds-{ent_name}",
                "lake_table": f"norm_{ent_name}",
                "sql": entities_by_name[ent_name]["derived_sql"],
                "batch_id": f"b-norm-{ent_name}",
                "sync_mode": "SNAPSHOT",
            },
        )
        assert mat_resp.status_code == 200
        assert mat_resp.json()["total_rows"] == expected_rows

    # 2. Trajectory geo_line_merge sorting out-of-order GPS points into GeoJSON LineString
    gps_batch_1 = [
        {
            "delivery_id": "g-1",
            "payload": [
                {"vehicle_id": "V-01", "ts": "2026-05-01T10:02:00Z", "lng": 106.56, "lat": 29.58},
                {"vehicle_id": "V-01", "ts": "2026-05-01T10:00:00Z", "lng": 106.50, "lat": 29.55},
                {"vehicle_id": "V-01", "ts": "2026-05-01T10:01:00Z", "lng": 106.53, "lat": 29.56},
                # Consecutive duplicate point at t=10:01:30 must be cleanly deduplicated
                {"vehicle_id": "V-01", "ts": "2026-05-01T10:01:30Z", "lng": 106.53, "lat": 29.56},
                {"vehicle_id": "V-02", "ts": "2026-05-01T10:05:00Z", "lng": 121.49, "lat": 31.24},
                {"vehicle_id": "V-02", "ts": "2026-05-01T10:00:00Z", "lng": 121.47, "lat": 31.23},
            ],
        }
    ]
    geo_cfg = {
        "entity_key": "vehicle_id",
        "ts_column": "ts",
        "lng_column": "lng",
        "lat_column": "lat",
    }
    geo_sync_1 = client.post(
        "/connectors/sync",
        headers=headers,
        json={
            "tenant_id": "acme",
            "dataset_id": "ds-vehicle-traj",
            "batch_id": "b-geo-1",
            "connector_type": "WEBHOOK",
            "config": {"record_path": "$[*]"},
            "source_ref": {"items": gps_batch_1},
            "sync_mode": "APPEND",
            "geo_line_merge": geo_cfg,
            "lake_table": "vehicle_trajectories",
        },
    )
    assert geo_sync_1.status_code == 200

    # Incremental APPEND batch adding t=10:03:00 for V-01 via source_ref.geo_line_merge
    gps_batch_2 = [
        {
            "delivery_id": "g-2",
            "payload": [
                {"vehicle_id": "V-01", "ts": "2026-05-01T10:03:00Z", "lng": 106.60, "lat": 29.60},
            ],
        }
    ]
    geo_sync_2 = client.post(
        "/connectors/sync",
        headers=headers,
        json={
            "tenant_id": "acme",
            "dataset_id": "ds-vehicle-traj",
            "batch_id": "b-geo-2",
            "connector_type": "WEBHOOK",
            "config": {"record_path": "$[*]"},
            "source_ref": {"items": gps_batch_2, "geo_line_merge": geo_cfg},
            "sync_mode": "APPEND",
            "lake_table": "vehicle_trajectories",
        },
    )
    assert geo_sync_2.status_code == 200

    traj_prev = client.post(
        "/lake/preview",
        headers=headers,
        json={"tenant_id": "acme", "lake_table": "vehicle_trajectories", "limit": 20},
    )
    assert traj_prev.status_code == 200
    rows = traj_prev.json()["rows"]
    v1_rows = [r for r in rows if r["vehicle_id"] == "V-01"]
    v2_rows = [r for r in rows if r["vehicle_id"] == "V-02"]
    assert json.loads(v1_rows[0]["geo_shape"]) == {
        "type": "LineString",
        "coordinates": [[106.5, 29.55], [106.53, 29.56], [106.56, 29.58]],
    }
    assert json.loads(v1_rows[-1]["geo_shape"]) == {
        "type": "LineString",
        "coordinates": [[106.5, 29.55], [106.53, 29.56], [106.56, 29.58], [106.6, 29.6]],
    }
    assert json.loads(v2_rows[-1]["geo_shape"]) == {
        "type": "LineString",
        "coordinates": [[121.47, 31.23], [121.49, 31.24]],
    }

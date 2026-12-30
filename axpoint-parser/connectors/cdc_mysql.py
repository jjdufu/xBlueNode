from __future__ import annotations

import struct
from collections.abc import Callable, Iterable, Sequence
from dataclasses import dataclass, field
from datetime import UTC, date, datetime, timedelta
from decimal import Decimal
from typing import Any

import pymysql
from sqlalchemy import text
from sqlalchemy.engine import Engine

from connectors.cdc_pg import (
    SNAPSHOT_PK_DIFF_MAX_ROWS,
    CdcChangeEvent,
    CdcOp,
    compute_pk_digest_diff,
    validate_cdc_ident,
)
from security import SidecarError, quote_sql_ident

# MySQL replication command & flags
COM_BINLOG_DUMP = 0x12
BINLOG_DUMP_NON_BLOCK = 0x0001

# MySQL Binlog v4 event type codes
MYSQL_ROTATE_EVENT = 0x04
MYSQL_FORMAT_DESCRIPTION_EVENT = 0x0F
MYSQL_TABLE_MAP_EVENT = 0x13
MYSQL_WRITE_ROWS_EVENT_V1 = 0x17
MYSQL_UPDATE_ROWS_EVENT_V1 = 0x18
MYSQL_DELETE_ROWS_EVENT_V1 = 0x19
MYSQL_WRITE_ROWS_EVENT_V2 = 0x1E
MYSQL_UPDATE_ROWS_EVENT_V2 = 0x1F
MYSQL_DELETE_ROWS_EVENT_V2 = 0x20

_WRITE_ROW_EVENTS = frozenset({MYSQL_WRITE_ROWS_EVENT_V1, MYSQL_WRITE_ROWS_EVENT_V2})
_UPDATE_ROW_EVENTS = frozenset({MYSQL_UPDATE_ROWS_EVENT_V1, MYSQL_UPDATE_ROWS_EVENT_V2})
_DELETE_ROW_EVENTS = frozenset({MYSQL_DELETE_ROWS_EVENT_V1, MYSQL_DELETE_ROWS_EVENT_V2})
_V2_ROW_EVENTS = frozenset(
    {MYSQL_WRITE_ROWS_EVENT_V2, MYSQL_UPDATE_ROWS_EVENT_V2, MYSQL_DELETE_ROWS_EVENT_V2}
)
_ALL_ROW_EVENTS = _WRITE_ROW_EVENTS | _UPDATE_ROW_EVENTS | _DELETE_ROW_EVENTS

# MySQL wire column type codes (field_types.h)
MYSQL_TYPE_DECIMAL = 0x00
MYSQL_TYPE_TINY = 0x01
MYSQL_TYPE_SHORT = 0x02
MYSQL_TYPE_LONG = 0x03
MYSQL_TYPE_FLOAT = 0x04
MYSQL_TYPE_DOUBLE = 0x05
MYSQL_TYPE_NULL = 0x06
MYSQL_TYPE_TIMESTAMP = 0x07
MYSQL_TYPE_LONGLONG = 0x08
MYSQL_TYPE_INT24 = 0x09
MYSQL_TYPE_DATE = 0x0A
MYSQL_TYPE_TIME = 0x0B
MYSQL_TYPE_DATETIME = 0x0C
MYSQL_TYPE_YEAR = 0x0D
MYSQL_TYPE_NEWDATE = 0x0E
MYSQL_TYPE_VARCHAR = 0x0F
MYSQL_TYPE_BIT = 0x10
MYSQL_TYPE_TIMESTAMP2 = 0x11
MYSQL_TYPE_DATETIME2 = 0x12
MYSQL_TYPE_TIME2 = 0x13
MYSQL_TYPE_JSON = 0xF5
MYSQL_TYPE_NEWDECIMAL = 0xF6
MYSQL_TYPE_ENUM = 0xF7
MYSQL_TYPE_SET = 0xF8
MYSQL_TYPE_TINY_BLOB = 0xF9
MYSQL_TYPE_MEDIUM_BLOB = 0xFA
MYSQL_TYPE_LONG_BLOB = 0xFB
MYSQL_TYPE_BLOB = 0xFC
MYSQL_TYPE_VAR_STRING = 0xFD
MYSQL_TYPE_STRING = 0xFE
MYSQL_TYPE_GEOMETRY = 0xFF

_NUMERIC_TYPES_FOR_SIGNEDNESS = frozenset(
    {
        MYSQL_TYPE_TINY,
        MYSQL_TYPE_SHORT,
        MYSQL_TYPE_INT24,
        MYSQL_TYPE_LONG,
        MYSQL_TYPE_LONGLONG,
        MYSQL_TYPE_FLOAT,
        MYSQL_TYPE_DOUBLE,
        MYSQL_TYPE_NEWDECIMAL,
        MYSQL_TYPE_DECIMAL,
    }
)
_DIG_TO_BYTES: tuple[int, ...] = (0, 1, 1, 2, 2, 3, 3, 4, 4, 4)


@dataclass(frozen=True)
class MysqlTableMap:
    """Decoded TABLE_MAP_EVENT descriptor cached per table_id in a binlog stream."""

    table_id: int
    schema_name: str
    table_name: str
    column_types: tuple[int, ...]
    column_meta: tuple[int, ...]
    null_bitmap: bytes
    unsigned_cols: frozenset[int] = frozenset()
    embedded_column_names: tuple[str, ...] = ()


@dataclass(frozen=True)
class MysqlBinlogRowRecord:
    """Raw decoded row mutation emitted by MysqlBinlogStreamDecoder."""

    op: CdcOp
    schema: str
    table: str
    row: dict[str, Any]
    row_before: dict[str, Any] | None
    binlog_file: str
    binlog_pos: int


def frame_mysql_packet(payload: bytes, *, sequence_id: int = 0) -> bytes:
    """Frame a MySQL wire packet (3-byte little-endian length + 1-byte sequence_id + payload)."""
    length = len(payload)
    if length >= 0xFFFFFF:
        raise ValueError("single-frame builder only supports payloads < 16 MiB")
    hdr = length.to_bytes(3, "little") + bytes([sequence_id & 0xFF])
    return hdr + payload


def build_com_binlog_dump_packet(
    binlog_file: str,
    binlog_pos: int = 4,
    *,
    server_id: int = 541239,
    flags: int = BINLOG_DUMP_NON_BLOCK,
    sequence_id: int = 0,
) -> bytes:
    """Construct framed MySQL COM_BINLOG_DUMP (0x12) replication request packet."""
    clean_pos = max(int(binlog_pos), 4)
    clean_srv = max(int(server_id), 1) & 0xFFFFFFFF
    file_bytes = binlog_file.strip().encode("utf-8")
    payload = (
        bytes([COM_BINLOG_DUMP])
        + struct.pack("<IHI", clean_pos, flags & 0xFFFF, clean_srv)
        + file_bytes
    )
    return frame_mysql_packet(payload, sequence_id=sequence_id)


def read_mysql_packet(read_exact: Callable[[int], bytes]) -> bytes | None:
    """Read and reassemble one MySQL wire packet; return None on clean EOF at packet boundary."""
    hdr = read_exact(4)
    if not hdr:
        return None
    if len(hdr) < 4:
        raise SidecarError(502, "UPSTREAM_CONNECTOR", "truncated MySQL packet header")

    chunks: list[bytes] = []
    while True:
        pkt_len = int.from_bytes(hdr[:3], "little")
        if pkt_len == 0:
            break
        body = read_exact(pkt_len)
        if len(body) < pkt_len:
            raise SidecarError(502, "UPSTREAM_CONNECTOR", "truncated MySQL packet body")
        chunks.append(body)
        if pkt_len < 0xFFFFFF:
            break
        hdr = read_exact(4)
        if len(hdr) < 4:
            raise SidecarError(
                502, "UPSTREAM_CONNECTOR", "truncated MySQL continuation packet header"
            )
    return b"".join(chunks)


def _read_lenenc_int(buf: bytes, pos: int) -> tuple[int, int]:
    first = buf[pos]
    pos += 1
    if first < 0xFB:
        return first, pos
    if first == 0xFC:
        return int.from_bytes(buf[pos : pos + 2], "little"), pos + 2
    if first == 0xFD:
        return int.from_bytes(buf[pos : pos + 3], "little"), pos + 3
    if first == 0xFE:
        return int.from_bytes(buf[pos : pos + 8], "little"), pos + 8
    return 0, pos


def _parse_column_metadata(
    col_types: Sequence[int], meta_bytes: bytes
) -> tuple[list[int], list[int]]:
    """Decode MySQL TABLE_MAP per-column metadata array and normalize real column types."""
    real_types: list[int] = []
    metas: list[int] = []
    mpos = 0
    mlen = len(meta_bytes)

    for ctype in col_types:
        if ctype in {
            MYSQL_TYPE_FLOAT,
            MYSQL_TYPE_DOUBLE,
            MYSQL_TYPE_BLOB,
            MYSQL_TYPE_TINY_BLOB,
            MYSQL_TYPE_MEDIUM_BLOB,
            MYSQL_TYPE_LONG_BLOB,
            MYSQL_TYPE_JSON,
            MYSQL_TYPE_GEOMETRY,
            MYSQL_TYPE_TIME2,
            MYSQL_TYPE_DATETIME2,
            MYSQL_TYPE_TIMESTAMP2,
        }:
            val = meta_bytes[mpos] if mpos < mlen else 0
            mpos += 1
            real_types.append(ctype)
            metas.append(val)
        elif ctype in {MYSQL_TYPE_VARCHAR, MYSQL_TYPE_VAR_STRING}:
            val = int.from_bytes(meta_bytes[mpos : mpos + 2], "little") if mpos + 2 <= mlen else 0
            mpos += 2
            real_types.append(ctype)
            metas.append(val)
        elif ctype == MYSQL_TYPE_BIT:
            if mpos + 2 <= mlen:
                bits = meta_bytes[mpos]
                bytes_part = meta_bytes[mpos + 1]
                val = bytes_part * 8 + bits
            else:
                val = 8
            mpos += 2
            real_types.append(ctype)
            metas.append(val)
        elif ctype == MYSQL_TYPE_NEWDECIMAL:
            if mpos + 2 <= mlen:
                prec = meta_bytes[mpos]
                scale = meta_bytes[mpos + 1]
                val = (prec << 8) | scale
            else:
                val = (10 << 8) | 0
            mpos += 2
            real_types.append(ctype)
            metas.append(val)
        elif ctype == MYSQL_TYPE_STRING:
            if mpos + 2 <= mlen:
                b0 = meta_bytes[mpos]
                b1 = meta_bytes[mpos + 1]
            else:
                b0, b1 = MYSQL_TYPE_STRING, 0
            mpos += 2
            if b0 in {MYSQL_TYPE_ENUM, MYSQL_TYPE_SET}:
                real_types.append(b0)
                metas.append(b1)
            elif (b0 | 0x30) in {MYSQL_TYPE_ENUM, MYSQL_TYPE_SET} and (b0 & 0x30) != 0x30:
                cand = b0 | 0x30
                if cand in {MYSQL_TYPE_ENUM, MYSQL_TYPE_SET} and b1 in {1, 2, 3, 4, 8}:
                    # Distinguish CHAR(>255) from ENUM/SET: in MySQL 5.6+, ENUM=0xf7, SET=0xf8
                    if b0 in {0xF7, 0xF8}:
                        real_types.append(b0)
                        metas.append(b1)
                    else:
                        max_len = (((b0 & 0x30) ^ 0x30) << 4) | b1
                        real_types.append(MYSQL_TYPE_STRING)
                        metas.append(max_len)
                else:
                    max_len = (((b0 & 0x30) ^ 0x30) << 4) | b1
                    real_types.append(MYSQL_TYPE_STRING)
                    metas.append(max_len)
            else:
                max_len = (((b0 & 0x30) ^ 0x30) << 4) | b1
                real_types.append(MYSQL_TYPE_STRING)
                metas.append(max_len)
        elif ctype in {MYSQL_TYPE_ENUM, MYSQL_TYPE_SET}:
            if mpos + 2 <= mlen:
                val = meta_bytes[mpos + 1]
                mpos += 2
            else:
                val = meta_bytes[mpos] if mpos < mlen else 1
                mpos += 1
            real_types.append(ctype)
            metas.append(val)
        else:
            real_types.append(ctype)
            metas.append(0)

    return real_types, metas


def _parse_optional_table_map_tlv(
    tail: bytes, col_types: Sequence[int]
) -> tuple[frozenset[int], tuple[str, ...]]:
    """Extract MySQL 8.0 optional TABLE_MAP TLV fields (SIGNEDNESS=1, COLUMN_NAME=4)."""
    unsigned_set: set[int] = set()
    col_names: list[str] = []
    pos = 0
    numeric_indices = [
        idx for idx, ct in enumerate(col_types) if ct in _NUMERIC_TYPES_FOR_SIGNEDNESS
    ]

    while pos < len(tail):
        tlv_type = tail[pos]
        pos += 1
        if pos >= len(tail):
            break
        tlv_len, pos = _read_lenenc_int(tail, pos)
        if pos + tlv_len > len(tail):
            break
        val = tail[pos : pos + tlv_len]
        pos += tlv_len

        if tlv_type == 1:  # SIGNEDNESS (MSB-first bitmap across numeric columns)
            for bit_idx, col_idx in enumerate(numeric_indices):
                byte_i = bit_idx // 8
                if byte_i < len(val) and (val[byte_i] & (0x80 >> (bit_idx % 8))):
                    unsigned_set.add(col_idx)
        elif tlv_type == 4:  # COLUMN_NAME
            cpos = 0
            while cpos < len(val):
                nlen, cpos = _read_lenenc_int(val, cpos)
                if cpos + nlen > len(val):
                    break
                col_names.append(val[cpos : cpos + nlen].decode("utf-8", errors="replace"))
                cpos += nlen

    return frozenset(unsigned_set), tuple(col_names)


def _decode_newdecimal(buf: bytes, pos: int, meta: int) -> tuple[Decimal, int]:
    precision = (meta >> 8) & 0xFF
    scale = meta & 0xFF
    intg = max(precision - scale, 0)
    intg0, intg0x = divmod(intg, 9)
    frac0, frac0x = divmod(scale, 9)
    total_len = intg0 * 4 + _DIG_TO_BYTES[intg0x] + frac0 * 4 + _DIG_TO_BYTES[frac0x]

    raw = bytearray(buf[pos : pos + total_len])
    pos += total_len
    if not raw:
        return Decimal("0"), pos

    is_positive = bool(raw[0] & 0x80)
    raw[0] ^= 0x80
    if not is_positive:
        for i in range(len(raw)):
            raw[i] ^= 0xFF

    rpos = 0
    int_parts: list[str] = []
    lead_bytes = _DIG_TO_BYTES[intg0x]
    if lead_bytes > 0:
        v = int.from_bytes(raw[rpos : rpos + lead_bytes], "big")
        rpos += lead_bytes
        int_parts.append(str(v))
    for _ in range(intg0):
        v = int.from_bytes(raw[rpos : rpos + 4], "big")
        rpos += 4
        int_parts.append(f"{v:09d}" if int_parts else str(v))
    int_str = "".join(int_parts).lstrip("0") or "0"

    frac_parts: list[str] = []
    for _ in range(frac0):
        v = int.from_bytes(raw[rpos : rpos + 4], "big")
        rpos += 4
        frac_parts.append(f"{v:09d}")
    tail_bytes = _DIG_TO_BYTES[frac0x]
    if tail_bytes > 0:
        v = int.from_bytes(raw[rpos : rpos + tail_bytes], "big")
        rpos += tail_bytes
        frac_parts.append(f"{v:0{frac0x}d}")

    sign = "" if is_positive else "-"
    if scale > 0:
        frac_str = "".join(frac_parts)[:scale].ljust(scale, "0")
        return Decimal(f"{sign}{int_str}.{frac_str}"), pos
    return Decimal(f"{sign}{int_str}"), pos


def _decode_frac_microseconds(buf: bytes, pos: int, fsp: int) -> tuple[int, int]:
    nbytes = (min(max(fsp, 0), 6) + 1) // 2
    if nbytes == 0:
        return 0, pos
    raw_val = int.from_bytes(buf[pos : pos + nbytes], "big")
    pos += nbytes
    if nbytes == 1:
        return raw_val * 10_000, pos
    if nbytes == 2:
        return raw_val * 100, pos
    return raw_val, pos


def _decode_mysql_cell(
    buf: bytes,
    pos: int,
    ctype: int,
    meta: int,
    *,
    unsigned: bool = False,
) -> tuple[Any, int]:
    """Decode one non-null cell value from a MySQL ROW binlog image."""
    if ctype == MYSQL_TYPE_TINY:
        fmt = "<B" if unsigned else "<b"
        return struct.unpack(fmt, buf[pos : pos + 1])[0], pos + 1
    if ctype == MYSQL_TYPE_SHORT:
        fmt = "<H" if unsigned else "<h"
        return struct.unpack(fmt, buf[pos : pos + 2])[0], pos + 2
    if ctype == MYSQL_TYPE_INT24:
        val = int.from_bytes(buf[pos : pos + 3], "little", signed=not unsigned)
        return val, pos + 3
    if ctype == MYSQL_TYPE_LONG:
        fmt = "<I" if unsigned else "<i"
        return struct.unpack(fmt, buf[pos : pos + 4])[0], pos + 4
    if ctype == MYSQL_TYPE_LONGLONG:
        fmt = "<Q" if unsigned else "<q"
        return struct.unpack(fmt, buf[pos : pos + 8])[0], pos + 8
    if ctype == MYSQL_TYPE_FLOAT:
        return float(struct.unpack("<f", buf[pos : pos + 4])[0]), pos + 4
    if ctype == MYSQL_TYPE_DOUBLE:
        return float(struct.unpack("<d", buf[pos : pos + 8])[0]), pos + 8
    if ctype == MYSQL_TYPE_NEWDECIMAL:
        return _decode_newdecimal(buf, pos, meta)
    if ctype in {MYSQL_TYPE_VARCHAR, MYSQL_TYPE_VAR_STRING, MYSQL_TYPE_STRING}:
        if meta < 256:
            slen = buf[pos]
            pos += 1
        else:
            slen = int.from_bytes(buf[pos : pos + 2], "little")
            pos += 2
        raw = buf[pos : pos + slen]
        pos += slen
        try:
            return raw.decode("utf-8"), pos
        except UnicodeDecodeError:
            return raw, pos
    if ctype in {
        MYSQL_TYPE_BLOB,
        MYSQL_TYPE_TINY_BLOB,
        MYSQL_TYPE_MEDIUM_BLOB,
        MYSQL_TYPE_LONG_BLOB,
        MYSQL_TYPE_JSON,
        MYSQL_TYPE_GEOMETRY,
    }:
        pack_len = max(min(meta, 4), 1)
        blen = int.from_bytes(buf[pos : pos + pack_len], "little")
        pos += pack_len
        raw = buf[pos : pos + blen]
        pos += blen
        if ctype == MYSQL_TYPE_GEOMETRY:
            return raw, pos
        try:
            return raw.decode("utf-8"), pos
        except UnicodeDecodeError:
            return raw, pos
    if ctype in {MYSQL_TYPE_ENUM, MYSQL_TYPE_SET}:
        pack_len = max(min(meta, 8), 1)
        val = int.from_bytes(buf[pos : pos + pack_len], "little")
        return val, pos + pack_len
    if ctype == MYSQL_TYPE_BIT:
        nbytes = max((meta + 7) // 8, 1)
        val = int.from_bytes(buf[pos : pos + nbytes], "big")
        return val, pos + nbytes
    if ctype == MYSQL_TYPE_YEAR:
        raw_y = buf[pos]
        return (1900 + raw_y if raw_y > 0 else 0), pos + 1
    if ctype in {MYSQL_TYPE_DATE, MYSQL_TYPE_NEWDATE}:
        val = int.from_bytes(buf[pos : pos + 3], "little")
        pos += 3
        day = val & 0x1F
        month = (val >> 5) & 0x0F
        year = val >> 9
        if year == 0 or month == 0 or day == 0:
            return None, pos
        try:
            return date(year, month, day), pos
        except ValueError:
            return None, pos
    if ctype == MYSQL_TYPE_TIMESTAMP:
        sec = struct.unpack("<I", buf[pos : pos + 4])[0]
        pos += 4
        return (datetime.fromtimestamp(sec, tz=UTC) if sec > 0 else None), pos
    if ctype == MYSQL_TYPE_TIMESTAMP2:
        sec = struct.unpack(">I", buf[pos : pos + 4])[0]
        pos += 4
        usec, pos = _decode_frac_microseconds(buf, pos, meta)
        if sec == 0:
            return None, pos
        return datetime.fromtimestamp(sec, tz=UTC) + timedelta(microseconds=usec), pos
    if ctype == MYSQL_TYPE_DATETIME:
        raw_dt = struct.unpack("<Q", buf[pos : pos + 8])[0]
        pos += 8
        if raw_dt == 0:
            return None, pos
        d_part, t_part = divmod(raw_dt, 1_000_000)
        year, rem = divmod(d_part, 10_000)
        month, day = divmod(rem, 100)
        hour, rem_t = divmod(t_part, 10_000)
        minute, second = divmod(rem_t, 100)
        if year == 0 or month == 0 or day == 0:
            return None, pos
        try:
            dt_val = datetime(
                int(year),
                int(month),
                int(day),
                int(hour),
                int(minute),
                int(second),
                tzinfo=UTC,
            )
            return dt_val, pos
        except ValueError:
            return None, pos
    if ctype == MYSQL_TYPE_DATETIME2:
        packed = int.from_bytes(buf[pos : pos + 5], "big")
        pos += 5
        usec, pos = _decode_frac_microseconds(buf, pos, meta)
        if packed == 0 or packed == 0x8000000000:
            return None, pos
        val = packed - 0x8000000000 if packed >= 0x8000000000 else packed
        ym = (val >> 22) & 0x1FFFF
        year, month = divmod(ym, 13)
        day = (val >> 17) & 0x1F
        hour = (val >> 12) & 0x1F
        minute = (val >> 6) & 0x3F
        second = val & 0x3F
        if year == 0 or month == 0 or day == 0:
            return None, pos
        try:
            return datetime(year, month, day, hour, minute, second, usec, tzinfo=UTC), pos
        except ValueError:
            return None, pos
    if ctype == MYSQL_TYPE_TIME:
        val = int.from_bytes(buf[pos : pos + 3], "little", signed=True)
        pos += 3
        sign = "-" if val < 0 else ""
        aval = abs(val)
        hh, rem = divmod(aval, 10_000)
        mm, ss = divmod(rem, 100)
        return f"{sign}{hh:02d}:{mm:02d}:{ss:02d}", pos
    if ctype == MYSQL_TYPE_TIME2:
        packed = int.from_bytes(buf[pos : pos + 3], "big")
        pos += 3
        usec, pos = _decode_frac_microseconds(buf, pos, meta)
        is_neg = packed < 0x800000
        val = (0x800000 - packed) if is_neg else (packed - 0x800000)
        hh = (val >> 12) & 0x3FF
        mm = (val >> 6) & 0x3F
        ss = val & 0x3F
        sign = "-" if is_neg else ""
        suffix = f".{usec:06d}" if meta > 0 else ""
        return f"{sign}{hh:02d}:{mm:02d}:{ss:02d}{suffix}", pos
    if ctype == MYSQL_TYPE_NULL:
        return None, pos
    raise SidecarError(
        422, "PARSE_FAILED", f"unsupported MySQL binlog column type code: 0x{ctype:02x}"
    )


@dataclass
class MysqlBinlogStreamDecoder:
    """Pure Python MySQL v4 Row-Based Binlog protocol stream state machine."""

    binlog_file: str = "mysql-bin.000001"
    binlog_pos: int = 4
    checksum_bytes: int = 0
    column_names_by_table: dict[tuple[str, str], tuple[str, ...]] = field(default_factory=dict)
    unsigned_by_table: dict[tuple[str, str], frozenset[int]] = field(default_factory=dict)
    table_maps: dict[int, MysqlTableMap] = field(default_factory=dict)

    def register_table_schema(
        self,
        schema: str,
        table: str,
        column_names: Sequence[str],
        *,
        unsigned_indices: Iterable[int] = (),
    ) -> None:
        key = (schema, table)
        self.column_names_by_table[key] = tuple(column_names)
        self.unsigned_by_table[key] = frozenset(unsigned_indices)

    def feed_network_packet(self, payload: bytes) -> tuple[bool, list[MysqlBinlogRowRecord]]:
        """Process one MySQL replication response packet; return (is_eof, decoded_records)."""
        if not payload:
            return True, []
        marker = payload[0]
        if marker == 0xFE and len(payload) < 9:
            return True, []
        if marker == 0xFF:
            errno = int.from_bytes(payload[1:3], "little") if len(payload) >= 3 else 0
            msg_bytes = payload[9:] if len(payload) >= 9 and payload[3:4] == b"#" else payload[3:]
            errmsg = msg_bytes.decode("utf-8", errors="replace")
            if errno in {1045, 1142, 1227}:
                raise SidecarError(
                    422,
                    "CDC_SLOT_UNAVAILABLE",
                    f"MySQL replication privilege denied ({errno}): {errmsg}",
                )
            raise SidecarError(
                422,
                "CDC_SLOT_UNAVAILABLE",
                f"MySQL COM_BINLOG_DUMP error ({errno}): {errmsg}",
            )
        if marker == 0x00:
            return False, self.feed_event(payload[1:])
        return False, self.feed_event(payload)

    def feed_event(self, event_bytes: bytes) -> list[MysqlBinlogRowRecord]:
        """Parse one 19-byte-headed MySQL v4 binlog event frame into row records."""
        if len(event_bytes) < 19:
            return []
        _ts, event_type, _srv_id, _ev_len, log_pos, _flags = struct.unpack(
            "<IBIIIH", event_bytes[:19]
        )

        if event_type == MYSQL_FORMAT_DESCRIPTION_EVENT:
            body_raw = event_bytes[19:]
            if len(body_raw) >= 57 + 27 + 5:
                hdr_len = body_raw[56]
                if hdr_len == 19 and body_raw[-5] in {0, 1}:
                    self.checksum_bytes = 4 if body_raw[-5] == 1 else 0
            if log_pos > 0:
                self.binlog_pos = int(log_pos)
            return []

        end_idx = (
            len(event_bytes) - self.checksum_bytes
            if self.checksum_bytes > 0 and len(event_bytes) >= 19 + self.checksum_bytes
            else len(event_bytes)
        )
        body = event_bytes[19:end_idx]

        if event_type == MYSQL_ROTATE_EVENT:
            if len(body) >= 8:
                new_pos = struct.unpack("<Q", body[:8])[0]
                new_file = body[8:].decode("utf-8", errors="replace").rstrip("\x00")
                if new_file:
                    self.binlog_file = new_file
                self.binlog_pos = int(new_pos)
            elif log_pos > 0:
                self.binlog_pos = int(log_pos)
            return []

        if log_pos > 0:
            self.binlog_pos = int(log_pos)

        if event_type == MYSQL_TABLE_MAP_EVENT:
            self._decode_table_map(body)
            return []

        if event_type in _ALL_ROW_EVENTS:
            return self._decode_rows_event(event_type, body)

        return []

    def _decode_table_map(self, body: bytes) -> None:
        if len(body) < 10:
            return
        table_id = int.from_bytes(body[:6], "little")
        pos = 8  # 6-byte table_id + 2-byte flags
        db_len = body[pos]
        pos += 1
        schema_name = body[pos : pos + db_len].decode("utf-8", errors="replace")
        pos += db_len + 1
        tbl_len = body[pos]
        pos += 1
        table_name = body[pos : pos + tbl_len].decode("utf-8", errors="replace")
        pos += tbl_len + 1

        ncols, pos = _read_lenenc_int(body, pos)
        raw_col_types = list(body[pos : pos + ncols])
        pos += ncols

        if pos < len(body):
            meta_len, pos = _read_lenenc_int(body, pos)
            meta_bytes = body[pos : pos + meta_len]
            pos += meta_len
        else:
            meta_bytes = b""

        real_types, parsed_meta = _parse_column_metadata(raw_col_types, meta_bytes)
        null_len = (ncols + 7) // 8
        null_bmap = body[pos : pos + null_len]
        pos += null_len

        tlv_unsigned, tlv_names = _parse_optional_table_map_tlv(body[pos:], real_types)
        known_unsigned = self.unsigned_by_table.get((schema_name, table_name), frozenset())

        self.table_maps[table_id] = MysqlTableMap(
            table_id=table_id,
            schema_name=schema_name,
            table_name=table_name,
            column_types=tuple(real_types),
            column_meta=tuple(parsed_meta),
            null_bitmap=null_bmap,
            unsigned_cols=tlv_unsigned | known_unsigned,
            embedded_column_names=tlv_names,
        )

    def _resolve_col_names(self, tmap: MysqlTableMap, ncols: int) -> tuple[str, ...]:
        reg = self.column_names_by_table.get((tmap.schema_name, tmap.table_name))
        if reg and len(reg) >= ncols:
            return reg[:ncols]
        if tmap.embedded_column_names and len(tmap.embedded_column_names) >= ncols:
            return tmap.embedded_column_names[:ncols]
        base = list(reg or tmap.embedded_column_names)
        while len(base) < ncols:
            base.append(f"col_{len(base)}")
        return tuple(base[:ncols])

    def _decode_row_image(
        self,
        body: bytes,
        pos: int,
        tmap: MysqlTableMap,
        ncols: int,
        present_bmap: bytes,
        col_names: Sequence[str],
    ) -> tuple[dict[str, Any], int]:
        present_indices = [
            idx
            for idx in range(min(ncols, len(tmap.column_types)))
            if (present_bmap[idx // 8] & (1 << (idx % 8))) != 0
        ]
        null_len = (len(present_indices) + 7) // 8
        null_bits = body[pos : pos + null_len]
        pos += null_len

        row: dict[str, Any] = {}
        for p_ord, col_idx in enumerate(present_indices):
            c_name = col_names[col_idx]
            is_null = bool(null_bits[p_ord // 8] & (1 << (p_ord % 8)))
            if is_null:
                row[c_name] = None
                continue
            val, pos = _decode_mysql_cell(
                body,
                pos,
                tmap.column_types[col_idx],
                tmap.column_meta[col_idx],
                unsigned=(col_idx in tmap.unsigned_cols),
            )
            row[c_name] = val
        return row, pos

    def _decode_rows_event(self, event_type: int, body: bytes) -> list[MysqlBinlogRowRecord]:
        min_hdr = 10 if event_type in _V2_ROW_EVENTS else 8
        if len(body) < min_hdr:
            return []
        table_id = int.from_bytes(body[:6], "little")
        tmap = self.table_maps.get(table_id)
        if tmap is None:
            return []

        if event_type in _V2_ROW_EVENTS:
            extra_len = struct.unpack("<H", body[8:10])[0]
            pos = 8 + max(extra_len, 2)
        else:
            pos = 8

        ncols, pos = _read_lenenc_int(body, pos)
        bmap_len = (ncols + 7) // 8
        present_1 = body[pos : pos + bmap_len]
        pos += bmap_len
        present_2 = present_1
        if event_type in _UPDATE_ROW_EVENTS:
            present_2 = body[pos : pos + bmap_len]
            pos += bmap_len

        col_names = self._resolve_col_names(tmap, ncols)
        out: list[MysqlBinlogRowRecord] = []

        while pos < len(body):
            row1, pos = self._decode_row_image(body, pos, tmap, ncols, present_1, col_names)
            if event_type in _WRITE_ROW_EVENTS:
                out.append(
                    MysqlBinlogRowRecord(
                        op="I",
                        schema=tmap.schema_name,
                        table=tmap.table_name,
                        row=row1,
                        row_before=None,
                        binlog_file=self.binlog_file,
                        binlog_pos=self.binlog_pos,
                    )
                )
            elif event_type in _DELETE_ROW_EVENTS:
                out.append(
                    MysqlBinlogRowRecord(
                        op="D",
                        schema=tmap.schema_name,
                        table=tmap.table_name,
                        row=row1,
                        row_before=row1,
                        binlog_file=self.binlog_file,
                        binlog_pos=self.binlog_pos,
                    )
                )
            else:
                row2, pos = self._decode_row_image(body, pos, tmap, ncols, present_2, col_names)
                out.append(
                    MysqlBinlogRowRecord(
                        op="U",
                        schema=tmap.schema_name,
                        table=tmap.table_name,
                        row=row2,
                        row_before=row1,
                        binlog_file=self.binlog_file,
                        binlog_pos=self.binlog_pos,
                    )
                )
        return out


def _records_to_cdc_events(
    records: Iterable[MysqlBinlogRowRecord],
    pk_cols: Sequence[str],
    target_schema: str | None,
    target_table: str,
) -> list[CdcChangeEvent]:
    events: list[CdcChangeEvent] = []
    for rec in records:
        if target_schema and rec.schema and rec.schema != target_schema:
            continue
        if rec.table != target_table:
            continue
        lsn_tag = f"{rec.binlog_file}:{rec.binlog_pos}"
        if rec.op == "I":
            if all(pk in rec.row for pk in pk_cols):
                events.append(
                    CdcChangeEvent(
                        op="I",
                        pk={pk: rec.row[pk] for pk in pk_cols},
                        row_after=dict(rec.row),
                        lsn=lsn_tag,
                    )
                )
        elif rec.op == "D":
            src = rec.row_before or rec.row
            if all(pk in src for pk in pk_cols):
                events.append(
                    CdcChangeEvent(
                        op="D",
                        pk={pk: src[pk] for pk in pk_cols},
                        row_after=None,
                        lsn=lsn_tag,
                    )
                )
        elif rec.op == "U":
            if (
                rec.row_before is not None
                and all(pk in rec.row_before and pk in rec.row for pk in pk_cols)
            ):
                old_pk = {pk: rec.row_before[pk] for pk in pk_cols}
                new_pk = {pk: rec.row[pk] for pk in pk_cols}
                if old_pk != new_pk:
                    events.append(CdcChangeEvent(op="D", pk=old_pk, row_after=None, lsn=lsn_tag))
                    events.append(
                        CdcChangeEvent(op="I", pk=new_pk, row_after=dict(rec.row), lsn=lsn_tag)
                    )
                    continue
            if all(pk in rec.row for pk in pk_cols):
                events.append(
                    CdcChangeEvent(
                        op="U",
                        pk={pk: rec.row[pk] for pk in pk_cols},
                        row_after=dict(rec.row),
                        lsn=lsn_tag,
                    )
                )
    return events


def parse_mysql_row_binlog_stream(
    frames: Sequence[bytes],
    *,
    column_names: Sequence[str],
    primary_key: Sequence[str],
    target_schema: str,
    target_table: str,
    binlog_file: str = "mysql-bin.000001",
    binlog_pos: int = 4,
    checksum_bytes: int = 0,
    unsigned_indices: Iterable[int] = (),
    network_prefixed: bool = False,
) -> tuple[list[CdcChangeEvent], dict[str, Any]]:
    """Decode authentic MySQL v4 ROW binlog event frames into CdcChangeEvent items."""
    pk_cols = [validate_cdc_ident(pk) for pk in primary_key]
    decoder = MysqlBinlogStreamDecoder(
        binlog_file=binlog_file,
        binlog_pos=binlog_pos,
        checksum_bytes=checksum_bytes,
    )
    decoder.register_table_schema(
        target_schema, target_table, column_names, unsigned_indices=unsigned_indices
    )

    raw_records: list[MysqlBinlogRowRecord] = []
    for frame in frames:
        if network_prefixed:
            is_eof, recs = decoder.feed_network_packet(frame)
            raw_records.extend(recs)
            if is_eof:
                break
        else:
            raw_records.extend(decoder.feed_event(frame))

    events = _records_to_cdc_events(raw_records, pk_cols, target_schema, target_table)
    return events, {
        "mode": "mysql_binlog_row",
        "binlog_file": decoder.binlog_file,
        "binlog_pos": decoder.binlog_pos,
        "checksum_bytes": decoder.checksum_bytes,
    }


def parse_mysql_cdc_records(
    raw_events: Iterable[dict[str, Any]],
    primary_key: Sequence[str],
    target_schema: str | None,
    target_table: str,
    *,
    initial_meta: dict[str, Any] | None = None,
) -> tuple[list[CdcChangeEvent], dict[str, Any]]:
    """Normalize structured MySQL ROW binlog event dicts into CdcChangeEvent items."""
    pk_cols = [validate_cdc_ident(pk) for pk in primary_key]
    meta: dict[str, Any] = dict(initial_meta or {})
    events: list[CdcChangeEvent] = []

    for ev in raw_events:
        ev_schema = str(ev.get("schema") or ev.get("database") or "")
        ev_table = str(ev.get("table") or "")
        if target_schema and ev_schema and ev_schema != target_schema:
            continue
        if ev_table and ev_table != target_table:
            continue

        bfile = ev.get("binlog_file") or ev.get("log_file")
        bpos = ev.get("binlog_pos") or ev.get("log_pos")
        if bfile:
            meta["binlog_file"] = str(bfile)
        if bpos is not None:
            meta["binlog_pos"] = int(bpos)

        raw_type = str(ev.get("event_type") or ev.get("op") or "").upper()
        if raw_type in {"WRITE_ROWS", "INSERT", "I"}:
            row_after = dict(ev.get("values") or ev.get("after_values") or ev.get("row") or {})
            if all(pk in row_after for pk in pk_cols):
                events.append(
                    CdcChangeEvent(
                        op="I",
                        pk={pk: row_after[pk] for pk in pk_cols},
                        row_after=row_after,
                    )
                )
        elif raw_type in {"UPDATE_ROWS", "UPDATE", "U"}:
            row_after = dict(ev.get("after_values") or ev.get("values") or ev.get("row") or {})
            row_before = dict(ev.get("before_values") or {})
            if row_before and all(pk in row_before and pk in row_after for pk in pk_cols):
                old_pk = {pk: row_before[pk] for pk in pk_cols}
                new_pk = {pk: row_after[pk] for pk in pk_cols}
                if old_pk != new_pk:
                    events.append(CdcChangeEvent(op="D", pk=old_pk, row_after=None))
                    events.append(CdcChangeEvent(op="I", pk=new_pk, row_after=row_after))
                    continue
            if all(pk in row_after for pk in pk_cols):
                events.append(
                    CdcChangeEvent(
                        op="U",
                        pk={pk: row_after[pk] for pk in pk_cols},
                        row_after=row_after,
                    )
                )
        elif raw_type in {"DELETE_ROWS", "DELETE", "D"}:
            row_before = dict(ev.get("values") or ev.get("before_values") or ev.get("row") or {})
            if all(pk in row_before for pk in pk_cols):
                events.append(
                    CdcChangeEvent(
                        op="D",
                        pk={pk: row_before[pk] for pk in pk_cols},
                        row_after=None,
                    )
                )

    meta["mode"] = "mysql_binlog_row"
    return events, meta


def decode_mysql_binlog_v4_packets(
    packets: Sequence[bytes],
    column_names: Sequence[str],
    primary_key: Sequence[str],
    target_schema: str,
    target_table: str,
    *,
    binlog_file: str = "mysql-bin.000001",
) -> tuple[list[CdcChangeEvent], dict[str, Any]]:
    """Decode compact MySQL v4 ROW binlog packets (19-byte header + TABLE_MAP / ROWS_V2)."""
    pk_cols = [validate_cdc_ident(pk) for pk in primary_key]
    table_map: dict[int, tuple[str, str]] = {}
    events: list[CdcChangeEvent] = []
    last_pos = 4

    for pkt in packets:
        if len(pkt) < 19:
            continue
        _ts, event_type, _srv_id, _ev_len, next_pos, _flags = struct.unpack("<IBIIIH", pkt[:19])
        last_pos = int(next_pos)
        body = pkt[19:]

        if event_type == MYSQL_TABLE_MAP_EVENT and len(body) >= 10:
            table_id = int.from_bytes(body[:6], "little")
            pos = 8
            db_len = body[pos]
            pos += 1
            db_name = body[pos : pos + db_len].decode("utf-8")
            pos += db_len + 1
            tbl_len = body[pos]
            pos += 1
            tbl_name = body[pos : pos + tbl_len].decode("utf-8")
            table_map[table_id] = (db_name, tbl_name)

        elif (
            event_type
            in {
                MYSQL_WRITE_ROWS_EVENT_V2,
                MYSQL_UPDATE_ROWS_EVENT_V2,
                MYSQL_DELETE_ROWS_EVENT_V2,
            }
            and len(body) >= 10
        ):
            table_id = int.from_bytes(body[:6], "little")
            mapped = table_map.get(table_id)
            if mapped is None or mapped != (target_schema, target_table):
                continue
            extra_len = struct.unpack("<H", body[8:10])[0]
            pos = 8 + max(extra_len, 2)
            ncols = body[pos]
            pos += 1
            bitmap_len = (ncols + 7) // 8
            pos += bitmap_len
            if event_type == MYSQL_UPDATE_ROWS_EVENT_V2:
                pos += bitmap_len

            while pos < len(body):
                pos, row1 = _decode_compact_row(body, pos, column_names[:ncols])
                if event_type == MYSQL_WRITE_ROWS_EVENT_V2:
                    if all(pk in row1 for pk in pk_cols):
                        events.append(
                            CdcChangeEvent(
                                op="I",
                                pk={pk: row1[pk] for pk in pk_cols},
                                row_after=row1,
                            )
                        )
                elif event_type == MYSQL_DELETE_ROWS_EVENT_V2:
                    if all(pk in row1 for pk in pk_cols):
                        events.append(
                            CdcChangeEvent(
                                op="D",
                                pk={pk: row1[pk] for pk in pk_cols},
                                row_after=None,
                            )
                        )
                else:
                    pos, row2 = _decode_compact_row(body, pos, column_names[:ncols])
                    if all(pk in row2 for pk in pk_cols):
                        events.append(
                            CdcChangeEvent(
                                op="U",
                                pk={pk: row2[pk] for pk in pk_cols},
                                row_after=row2,
                            )
                        )

    return events, {
        "mode": "mysql_binlog_row",
        "binlog_file": binlog_file,
        "binlog_pos": last_pos,
    }


def _decode_compact_row(
    buf: bytes, start: int, col_names: Sequence[str]
) -> tuple[int, dict[str, Any]]:
    ncols = len(col_names)
    null_len = (ncols + 7) // 8
    null_bits = buf[start : start + null_len]
    pos = start + null_len
    out: dict[str, Any] = {}
    for idx, c_name in enumerate(col_names):
        is_null = bool(null_bits[idx // 8] & (1 << (idx % 8)))
        if is_null:
            out[c_name] = None
            continue
        tag = buf[pos]
        pos += 1
        if tag == 0x01:
            out[c_name] = struct.unpack("<q", buf[pos : pos + 8])[0]
            pos += 8
        elif tag == 0x02:
            out[c_name] = struct.unpack("<d", buf[pos : pos + 8])[0]
            pos += 8
        else:
            slen = struct.unpack("<H", buf[pos : pos + 2])[0]
            pos += 2
            out[c_name] = buf[pos : pos + slen].decode("utf-8")
            pos += slen
    return pos, out


def _open_dedicated_pymysql(
    engine: Engine,
    connect_params: dict[str, Any] | None = None,
) -> Any:
    if connect_params:
        return pymysql.connect(**connect_params)
    url = engine.url
    kwargs: dict[str, Any] = {
        "host": url.host or "127.0.0.1",
        "port": int(url.port or 3306),
        "user": url.username or "root",
        "database": url.database or "",
        "charset": str(url.query.get("charset") or "utf8mb4"),
        "connect_timeout": 10,
        "read_timeout": 10,
    }
    if url.password is not None:
        kwargs["password"] = url.password
    return pymysql.connect(**kwargs)


def _read_exact_from_pymysql_conn(raw_conn: Any, nbytes: int) -> bytes:
    rfile = getattr(raw_conn, "_rfile", None)
    if rfile is not None:
        buf = bytearray()
        while len(buf) < nbytes:
            chunk = rfile.read(nbytes - len(buf))
            if not chunk:
                break
            buf.extend(chunk)
        return bytes(buf)

    sock = getattr(raw_conn, "_sock", None)
    if sock is None:
        raise SidecarError(502, "UPSTREAM_CONNECTOR", "MySQL connection socket is closed")
    buf = bytearray()
    while len(buf) < nbytes:
        chunk = sock.recv(nbytes - len(buf))
        if not chunk:
            break
        buf.extend(chunk)
    return bytes(buf)


def _write_raw_to_pymysql_conn(raw_conn: Any, data: bytes) -> None:
    write_fn = getattr(raw_conn, "_write_bytes", None)
    if callable(write_fn):
        write_fn(data)
        return
    sock = getattr(raw_conn, "_sock", None)
    if sock is None:
        raise SidecarError(502, "UPSTREAM_CONNECTOR", "MySQL connection socket is closed")
    sock.sendall(data)


def stream_mysql_binlog_cdc(
    engine: Engine,
    *,
    database: str | None,
    table: str,
    primary_key: Sequence[str],
    cdc_slot_meta: dict[str, Any],
    batch_rows: int = 50_000,
    connect_params: dict[str, Any] | None = None,
    connection_factory: Callable[[], Any] | None = None,
) -> tuple[list[CdcChangeEvent], dict[str, Any]]:
    """Stream real MySQL ROW binlog events via COM_BINLOG_DUMP (0x12) over raw pymysql socket."""
    if not primary_key:
        raise SidecarError(400, "INVALID_ARGUMENT", "LOG_CDC requires non-empty primary_key")
    valid_table = validate_cdc_ident(table)
    valid_db = validate_cdc_ident(database) if database else ""
    if not valid_db:
        raise SidecarError(
            400, "INVALID_ARGUMENT", "MySQL LOG_CDC requires target database/schema name"
        )
    pk_cols = [validate_cdc_ident(pk) for pk in primary_key]
    capped = max(min(batch_rows, 500_000), 1)

    raw_conn = (
        connection_factory()
        if connection_factory is not None
        else _open_dedicated_pymysql(engine, connect_params)
    )
    try:
        with raw_conn.cursor() as cur:
            cur.execute("SELECT @@binlog_format, @@binlog_row_image")
            fmt_row = cur.fetchone()
            binlog_fmt = str(fmt_row[0] or "").strip().upper() if fmt_row else ""
            row_img = str(fmt_row[1] or "").strip().upper() if fmt_row and len(fmt_row) > 1 else ""
            if binlog_fmt != "ROW" or row_img != "FULL":
                raise SidecarError(
                    422,
                    "MYSQL_BINLOG_ROW_REQUIRED",
                    f"MySQL LOG_CDC requires binlog_format=ROW and binlog_row_image=FULL "
                    f"(got binlog_format={binlog_fmt!r}, binlog_row_image={row_img!r}); "
                    "reconfigure MySQL or use sync_mode='SNAPSHOT_PK_DIFF'",
                )

            checksum_bytes = 0
            try:
                cur.execute("SELECT @@GLOBAL.binlog_checksum")
                cs_row = cur.fetchone()
                cs_name = str(cs_row[0] or "NONE").strip().upper() if cs_row else "NONE"
                if cs_name == "CRC32":
                    cur.execute("SET @master_binlog_checksum = @@global.binlog_checksum")
                    checksum_bytes = 4
            except Exception:
                checksum_bytes = 0

            cur.execute(
                "SELECT COLUMN_NAME, COLUMN_TYPE "
                "FROM information_schema.COLUMNS "
                "WHERE TABLE_SCHEMA = %s AND TABLE_NAME = %s "
                "ORDER BY ORDINAL_POSITION",
                (valid_db, valid_table),
            )
            col_rows = cur.fetchall() or ()
            col_names = [str(r[0]) for r in col_rows]
            unsigned_indices = [
                idx
                for idx, r in enumerate(col_rows)
                if len(r) > 1 and "unsigned" in str(r[1] or "").lower()
            ]

            binlog_file = str(cdc_slot_meta.get("binlog_file") or "").strip()
            raw_pos = cdc_slot_meta.get("binlog_pos")
            binlog_pos = max(int(raw_pos), 4) if raw_pos is not None else 4

            if not binlog_file:
                status_found = False
                last_perm_err: Exception | None = None
                for status_sql in ("SHOW BINARY LOG STATUS", "SHOW MASTER STATUS"):
                    try:
                        cur.execute(status_sql)
                        st_row = cur.fetchone()
                        if st_row and len(st_row) >= 2 and st_row[0]:
                            binlog_file = str(st_row[0]).strip()
                            if raw_pos is None and cdc_slot_meta.get("start_at_latest"):
                                binlog_pos = max(int(st_row[1]), 4)
                            status_found = True
                            break
                    except pymysql.err.MySQLError as exc:
                        errno = int(exc.args[0]) if exc.args else 0
                        if errno in {1045, 1142, 1227}:
                            last_perm_err = exc
                            break
                        continue
                if last_perm_err is not None:
                    raise SidecarError(
                        422,
                        "CDC_SLOT_UNAVAILABLE",
                        "MySQL user lacks REPLICATION CLIENT / REPLICATION SLAVE privileges; "
                        "grant replication privileges or switch sync_mode to SNAPSHOT_PK_DIFF",
                    ) from last_perm_err
                if not status_found or not binlog_file:
                    raise SidecarError(
                        422,
                        "MYSQL_BINLOG_ROW_REQUIRED",
                        "MySQL binary log status is unavailable; ensure log_bin is enabled",
                    )

        server_id = int(cdc_slot_meta.get("server_id") or 541239)
        non_blocking = bool(cdc_slot_meta.get("non_blocking", True))
        dump_flags = BINLOG_DUMP_NON_BLOCK if non_blocking else 0
        idle_timeout_s = max(float(cdc_slot_meta.get("idle_timeout_ms") or 500.0) / 1000.0, 0.05)

        dump_pkt = build_com_binlog_dump_packet(
            binlog_file,
            binlog_pos,
            server_id=server_id,
            flags=dump_flags,
        )
        _write_raw_to_pymysql_conn(raw_conn, dump_pkt)

        sock = getattr(raw_conn, "_sock", None)
        if sock is not None and hasattr(sock, "settimeout"):
            sock.settimeout(idle_timeout_s)

        decoder = MysqlBinlogStreamDecoder(
            binlog_file=binlog_file,
            binlog_pos=binlog_pos,
            checksum_bytes=checksum_bytes,
        )
        if col_names:
            decoder.register_table_schema(
                valid_db, valid_table, col_names, unsigned_indices=unsigned_indices
            )

        events: list[CdcChangeEvent] = []
        while len(events) < capped:
            try:
                pkt = read_mysql_packet(lambda n: _read_exact_from_pymysql_conn(raw_conn, n))
            except TimeoutError:
                break
            except OSError as exc:
                if "timed out" in str(exc).lower():
                    break
                raise
            if pkt is None:
                break
            is_eof, row_records = decoder.feed_network_packet(pkt)
            if row_records:
                events.extend(_records_to_cdc_events(row_records, pk_cols, valid_db, valid_table))
            if is_eof:
                break

        next_meta = dict(cdc_slot_meta)
        next_meta.update(
            {
                "mode": "mysql_binlog_row",
                "binlog_file": decoder.binlog_file,
                "binlog_pos": decoder.binlog_pos,
                "binlog_format": "ROW",
                "binlog_row_image": "FULL",
                "checksum_bytes": decoder.checksum_bytes,
            }
        )
        return events[:capped], next_meta
    finally:
        close_fn = getattr(raw_conn, "close", None)
        if callable(close_fn):
            try:
                close_fn()
            except Exception:
                pass


def read_mysql_pk_diff(
    engine: Engine,
    *,
    database: str | None,
    table: str,
    primary_key: Sequence[str],
    cdc_slot_meta: dict[str, Any],
    max_rows: int = SNAPSHOT_PK_DIFF_MAX_ROWS,
) -> tuple[list[CdcChangeEvent], dict[str, Any]]:
    """Explicit opt-in MySQL SNAPSHOT_PK_DIFF reader strictly bounded to <= 200,000 rows."""
    if not primary_key:
        raise SidecarError(
            400, "INVALID_ARGUMENT", "SNAPSHOT_PK_DIFF requires non-empty primary_key"
        )
    valid_table = validate_cdc_ident(table)
    valid_db = validate_cdc_ident(database) if database else None
    pk_cols = [validate_cdc_ident(pk) for pk in primary_key]
    hard_cap = min(max(max_rows, 1), SNAPSHOT_PK_DIFF_MAX_ROWS)
    probe_limit = hard_cap + 1

    q_tbl = quote_sql_ident(valid_table, dialect="mysql")
    from_expr = f"{quote_sql_ident(valid_db, dialect='mysql')}.{q_tbl}" if valid_db else q_tbl
    order_pks = ", ".join(quote_sql_ident(pk, dialect="mysql") for pk in pk_cols)

    with engine.connect() as conn:
        cnt_row = conn.execute(
            text(f"SELECT count(*) FROM (SELECT 1 FROM {from_expr} LIMIT :lim) AS _ax_cnt"),
            {"lim": probe_limit},
        ).fetchone()
        probed_count = int(cnt_row[0]) if cnt_row and cnt_row[0] is not None else 0
        if probed_count > hard_cap:
            raise SidecarError(
                422,
                "SNAPSHOT_PK_DIFF_LIMIT_EXCEEDED",
                f"table {valid_table} exceeds SNAPSHOT_PK_DIFF limit of {hard_cap} rows; "
                "enable MySQL ROW binlog with LOG_CDC instead",
            )

        res = conn.execute(
            text(f"SELECT * FROM {from_expr} ORDER BY {order_pks} LIMIT :lim"),
            {"lim": probe_limit},
        )
        col_names = list(res.keys())
        rows = [dict(zip(col_names, r, strict=False)) for r in res.fetchall()]
        if len(rows) > hard_cap:
            raise SidecarError(
                422,
                "SNAPSHOT_PK_DIFF_LIMIT_EXCEEDED",
                f"table {valid_table} exceeds SNAPSHOT_PK_DIFF limit of {hard_cap} rows; "
                "enable MySQL ROW binlog with LOG_CDC instead",
            )

    return compute_pk_digest_diff(
        rows,
        pk_cols,
        cdc_slot_meta,
        mode_tag="mysql_snapshot_pk_diff",
        extra_meta={"row_cap": hard_cap},
    )


def read_mysql_cdc(
    engine: Engine,
    *,
    database: str | None,
    table: str,
    primary_key: Sequence[str],
    cdc_slot_meta: dict[str, Any],
    batch_rows: int = 50_000,
    sync_mode: str = "LOG_CDC",
    connect_params: dict[str, Any] | None = None,
    connection_factory: Callable[[], Any] | None = None,
) -> tuple[list[CdcChangeEvent], dict[str, Any]]:
    """Dispatch MySQL LOG_CDC to true ROW binlog stream and SNAPSHOT_PK_DIFF to bounded PK diff."""
    if sync_mode.strip().upper() == "SNAPSHOT_PK_DIFF":
        return read_mysql_pk_diff(
            engine,
            database=database,
            table=table,
            primary_key=primary_key,
            cdc_slot_meta=cdc_slot_meta,
        )
    return stream_mysql_binlog_cdc(
        engine,
        database=database,
        table=table,
        primary_key=primary_key,
        cdc_slot_meta=cdc_slot_meta,
        batch_rows=batch_rows,
        connect_params=connect_params,
        connection_factory=connection_factory,
    )

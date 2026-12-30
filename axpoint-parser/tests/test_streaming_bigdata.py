from __future__ import annotations

import json
import uuid
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq
import pytest

from lake.writer import commit_staging
from parsers.base import ParseContext
from parsers.engine import parse_unified_by_path
from parsers.json_parser import JsonParser
from schemas import CommitItem, CommitStagingRequest
from security import SidecarError


def test_ndjson_of_arrays_streaming_parse_by_path_and_commit(tmp_path: Path) -> None:
    tenant = "t_stream"
    upload_id = str(uuid.uuid4())
    sha_hex = "a" * 64
    rel = f"tenants/{tenant}/uploads/{upload_id}/{sha_hex}"
    abs_path = tmp_path / rel
    abs_path.parent.mkdir(parents=True, exist_ok=True)

    # Simulate Hadoop multi-array-per-line GPS dump
    lines = []
    for batch_idx in range(10):
        arr = [
            {
                "posTime": 1779465600 + batch_idx * 10 + j,
                "accCode": 500000,
                "vno": f"渝D{batch_idx:02d}{j:03d}",
                "alarm": 2048 if j == 0 else 0,
                "lon": 106542415 + j,
                "curCode": 500103,
                "v1": 55 if j % 2 == 0 else 0,
                "state": "524291",
                "v3": 1000 + j,
                "lat": 29730205 + j,
                "direction": 90,
                "height": 240,
            }
            for j in range(20)
        ]
        lines.append(json.dumps(arr, ensure_ascii=False))
    abs_path.write_text("\n".join(lines) + "\n", encoding="utf-8")

    # Also exercise the direct streaming path directly
    stream_stage = tmp_path / "stream_check"
    stream_ctx = ParseContext(
        tenant_id=tenant,
        parse_id=str(uuid.uuid4()),
        staging_dir=stream_stage,
        filename="locationChongqing-2026052300.json",
        write_staging=True,
    )
    stream_res = JsonParser()._parse_large_path_streaming(abs_path, stream_ctx)
    assert stream_res.engine == "orjson-stream-parquet"
    assert len(stream_res.tables) == 1
    assert stream_res.tables[0].row_count == 200

    res = parse_unified_by_path(
        rel,
        "locationChongqing-2026052300.json",
        tenant_id=tenant,
        data_root=tmp_path,
    )
    assert len(res.tables) == 1
    tbl = res.tables[0]
    assert tbl.row_count == 200
    col_by_name = {c.name.lower(): c for c in tbl.columns}
    assert {"postime", "vno", "lon", "lat", "alarm", "state"} <= set(col_by_name)
    assert col_by_name["vno"].pii_category == "NONE"

    # Commit staged Parquet into DuckLake via zero-memory-load path
    ds_id = str(uuid.uuid4())
    commit_res = commit_staging(
        CommitStagingRequest(
            tenant_id=tenant,
            parse_id=res.parse_id,
            items=[
                CommitItem(
                    staging_path=tbl.staging_path,
                    dataset_id=ds_id,
                    lake_table="gps_test",
                    batch_id=str(uuid.uuid4()),
                    schema_policy="EVOLVE",
                    expected_schema=[],
                )
            ],
        ),
        data_root=tmp_path,
        catalog_dsn="",
    )
    assert len(commit_res) == 1
    assert commit_res[0].rows_written == 200
    assert commit_res[0].total_rows == 200


def test_direct_parquet_upload_parse_by_path(tmp_path: Path) -> None:
    tenant = "t_pq"
    upload_id = str(uuid.uuid4())
    sha_hex = "b" * 64
    rel = f"tenants/{tenant}/uploads/{upload_id}/{sha_hex}"
    abs_path = tmp_path / rel
    abs_path.parent.mkdir(parents=True, exist_ok=True)

    pa_tbl = pa.table({"vno": ["渝D00001", "渝A79192D"], "speed": [62, 0]})
    pq.write_table(pa_tbl, abs_path, compression="zstd")

    res = parse_unified_by_path(
        rel,
        "gps_hour.parquet",
        tenant_id=tenant,
        data_root=tmp_path,
    )
    assert res.source_format == "parquet"
    assert res.engine == "parquet-direct"
    assert len(res.tables) == 1
    assert res.tables[0].row_count == 2


def test_parse_by_path_rejects_traversal(tmp_path: Path) -> None:
    with pytest.raises(SidecarError):
        parse_unified_by_path(
            "tenants/other_tenant/uploads/x/y",
            "evil.json",
            tenant_id="t_one",
            data_root=tmp_path,
        )

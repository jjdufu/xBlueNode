from __future__ import annotations

import uuid
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq

from lake.reference import install_reference_dataset, list_reference_catalog
from lake.writer import commit_staging, materialize_derived_view
from schemas import (
    CommitItem,
    CommitStagingRequest,
    InstallReferenceRequest,
    MaterializeRequest,
)


def _seed_source_table(
    tmp_path: Path, tenant: str, table: str, rows: dict[str, list[object]]
) -> None:
    pid = str(uuid.uuid4())
    rel = f"tenants/{tenant}/staging/{pid}/{table}.parquet"
    abs_p = tmp_path / rel
    abs_p.parent.mkdir(parents=True, exist_ok=True)
    pq.write_table(pa.table(rows), abs_p, compression="zstd")
    commit_staging(
        CommitStagingRequest(
            tenant_id=tenant,
            parse_id=pid,
            items=[
                CommitItem(
                    staging_path=rel,
                    dataset_id=str(uuid.uuid4()),
                    lake_table=table,
                    batch_id=str(uuid.uuid4()),
                    schema_policy="EVOLVE",
                    expected_schema=[],
                )
            ],
        ),
        data_root=tmp_path,
        catalog_dsn="",
    )


def test_incremental_append_and_upsert_derived_views(tmp_path: Path) -> None:
    tenant = "t_inc"
    schema_q = f'lake."tenant_{tenant}"'

    # Batch 1: 3 rows up to ts=300
    _seed_source_table(
        tmp_path,
        tenant,
        "gps_raw",
        {
            "vno": ["渝A00001", "渝A00002", "渝A00003"],
            "pos_time": [100, 200, 300],
            "speed": [50, 60, 70],
        },
    )

    # 1) APPEND initial load
    r1 = materialize_derived_view(
        MaterializeRequest(
            tenant_id=tenant,
            dataset_id=str(uuid.uuid4()),
            lake_table="gps_dwd_append",
            sql=f'SELECT vno, pos_time, speed FROM {schema_q}."gps_raw"',
            batch_id=str(uuid.uuid4()),
            sync_mode="APPEND",
            cursor_column="pos_time",
            cursor_from=None,
        ),
        data_root=tmp_path,
        catalog_dsn="",
    )
    assert r1.rows_written == 3
    assert r1.total_rows == 3
    assert r1.cursor_to == "300"

    # 2) APPEND idempotent re-run with no new rows -> 0 written
    r2 = materialize_derived_view(
        MaterializeRequest(
            tenant_id=tenant,
            dataset_id=str(uuid.uuid4()),
            lake_table="gps_dwd_append",
            sql=f'SELECT vno, pos_time, speed FROM {schema_q}."gps_raw"',
            batch_id=str(uuid.uuid4()),
            sync_mode="APPEND",
            cursor_column="pos_time",
            cursor_from=r1.cursor_to,
        ),
        data_root=tmp_path,
        catalog_dsn="",
    )
    assert r2.rows_written == 0
    assert r2.total_rows == 3
    assert r2.cursor_to == "300"

    # Batch 2: add 2 newer rows (ts=400, 500)
    _seed_source_table(
        tmp_path,
        tenant,
        "gps_raw",
        {"vno": ["渝A00001", "渝A00004"], "pos_time": [400, 500], "speed": [88, 92]},
    )

    # 3) APPEND incremental -> only processes the 2 new rows!
    r3 = materialize_derived_view(
        MaterializeRequest(
            tenant_id=tenant,
            dataset_id=str(uuid.uuid4()),
            lake_table="gps_dwd_append",
            sql=f'SELECT vno, pos_time, speed FROM {schema_q}."gps_raw"',
            batch_id=str(uuid.uuid4()),
            sync_mode="APPEND",
            cursor_column="pos_time",
            cursor_from=r2.cursor_to,
        ),
        data_root=tmp_path,
        catalog_dsn="",
    )
    assert r3.rows_written == 2
    assert r3.total_rows == 5
    assert r3.cursor_to == "500"

    # 4) UPSERT merge by vno with {{watermark}} macro over accumulated gps_dwd_append
    u1 = materialize_derived_view(
        MaterializeRequest(
            tenant_id=tenant,
            dataset_id=str(uuid.uuid4()),
            lake_table="gps_latest_by_vno",
            sql=(
                f"SELECT vno, MAX(pos_time) AS last_ts, ARG_MAX(speed, pos_time) AS last_speed "
                f'FROM {schema_q}."gps_dwd_append" WHERE pos_time > {{{{watermark}}}} GROUP BY vno'
            ),
            batch_id=str(uuid.uuid4()),
            sync_mode="UPSERT",
            cursor_column="last_ts",
            cursor_from=None,
            primary_key=["vno"],
        ),
        data_root=tmp_path,
        catalog_dsn="",
    )
    assert u1.rows_written == 4
    assert u1.total_rows == 4
    assert u1.cursor_to == "500"

    # Update existing vehicle 渝A00002 at ts=600 -> append to gps_dwd_append then UPSERT merge
    _seed_source_table(
        tmp_path,
        tenant,
        "gps_raw",
        {"vno": ["渝A00002"], "pos_time": [600], "speed": [110]},
    )
    r4 = materialize_derived_view(
        MaterializeRequest(
            tenant_id=tenant,
            dataset_id=str(uuid.uuid4()),
            lake_table="gps_dwd_append",
            sql=f'SELECT vno, pos_time, speed FROM {schema_q}."gps_raw"',
            batch_id=str(uuid.uuid4()),
            sync_mode="APPEND",
            cursor_column="pos_time",
            cursor_from=r3.cursor_to,
        ),
        data_root=tmp_path,
        catalog_dsn="",
    )
    assert r4.rows_written == 1
    assert r4.total_rows == 6

    u2 = materialize_derived_view(
        MaterializeRequest(
            tenant_id=tenant,
            dataset_id=str(uuid.uuid4()),
            lake_table="gps_latest_by_vno",
            sql=(
                f"SELECT vno, MAX(pos_time) AS last_ts, ARG_MAX(speed, pos_time) AS last_speed "
                f'FROM {schema_q}."gps_dwd_append" WHERE pos_time > {{{{watermark}}}} GROUP BY vno'
            ),
            batch_id=str(uuid.uuid4()),
            sync_mode="UPSERT",
            cursor_column="last_ts",
            cursor_from=u1.cursor_to,
            primary_key=["vno"],
        ),
        data_root=tmp_path,
        catalog_dsn="",
    )
    assert u2.rows_written == 1
    assert u2.rows_deleted == 1
    assert u2.total_rows == 4
    assert u2.cursor_to == "600"


def test_install_cn_admin_divisions_reference(tmp_path: Path) -> None:
    catalog = list_reference_catalog()
    keys = {c.key for c in catalog}
    assert {"cn_admin_divisions", "jtt808_alarm_dict"} <= keys

    res = install_reference_dataset(
        InstallReferenceRequest(
            tenant_id="t_ref",
            dataset_id=str(uuid.uuid4()),
            key="cn_admin_divisions",
            lake_table="dim_cn_admin_divisions",
            batch_id=str(uuid.uuid4()),
        ),
        data_root=tmp_path,
        catalog_dsn="",
    )
    assert res.total_rows is not None and res.total_rows >= 3400
    assert all(c.pii_category == "NONE" for c in res.columns_schema)
    col_names = {c.name for c in res.columns_schema}
    expected_cols = {
        "admin_code",
        "prov_code",
        "prov_name",
        "city_name",
        "county_name",
        "full_name",
    }
    assert expected_cols <= col_names

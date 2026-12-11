from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import polars as pl

from lake.catalog import (
    lake_connection,
    quote_lake_col,
    quote_lake_table,
    tenant_schema,
    tenant_schema_name,
)
from lake.evolve import duckdb_type_to_datatype
from lake.writer import (
    _current_snapshot_id,
    _get_existing_lake_columns,
    _table_exists,
)
from parsers.profiler import profile_polars_df
from schemas import (
    ColumnProfile,
    DataType,
    InstallReferenceRequest,
    QualityReport,
    ReferenceDatasetSpec,
    SchemaChange,
    SyncResult,
)
from security import SidecarError, validate_lake_table, validate_tenant_id

_REF_DATA_DIR = Path(__file__).resolve().parent.parent / "reference_data"


@dataclass(frozen=True)
class _ReferenceEntry:
    key: str
    dataset_name: str
    display_name: str
    description: str
    category: str
    filename: str
    row_count: int
    tags: tuple[str, ...]
    schema_overrides: dict[str, pl.DataType]
    column_comments: dict[str, str]


_REGISTRY: dict[str, _ReferenceEntry] = {
    "cn_admin_divisions": _ReferenceEntry(
        key="cn_admin_divisions",
        dataset_name="dim_cn_admin_divisions",
        display_name="中国 GB/T 2260 行政区划维表（省/市/区县）",
        description=(
            "国家统计局/民政部 GB/T 2260 6位行政区划标准维表（34省+地级市+区县及直管市/"
            "兵团/历史兼容码，共3,435行），可直接关联 GPS curCode / provCode 翻译中文地名。"
        ),
        category="GEOGRAPHY",
        filename="cn_admin_divisions.csv",
        row_count=3435,
        tags=("reference", "builtin", "geo", "gb2260"),
        schema_overrides={
            "admin_code": pl.Int64(),
            "prov_code": pl.Int64(),
            "city_code": pl.Int64(),
            "prov_name": pl.String(),
            "city_name": pl.String(),
            "county_name": pl.String(),
            "full_name": pl.String(),
            "level": pl.String(),
            "region": pl.String(),
            "is_municipality": pl.Int64(),
        },
        column_comments={
            "admin_code": "6位 GB/T 2260 行政区划代码（主键，关联 curCode）",
            "prov_code": "所属省级 6位行政区划代码",
            "city_code": "所属地级市 6位行政区划代码",
            "prov_name": "省级行政区名称",
            "city_name": "地级市名称",
            "county_name": "区县名称",
            "full_name": "省市区县全称",
            "level": "层级（PROVINCE / CITY / COUNTY）",
            "region": "地理大区（西南/华东/华南/华中/华北/西北/东北/港澳台）",
            "is_municipality": "是否直辖市（1=是，0=否）",
        },
    ),
    "jtt808_alarm_dict": _ReferenceEntry(
        key="jtt808_alarm_dict",
        dataset_name="dim_jtt808_alarm_dict",
        display_name="JT/T 808 营运车辆国标报警位图字典",
        description=(
            "交通运输部 JT/T 808 协议 32位报警标志位图字典（Bit0–Bit31 掩码、分类、"
            "严重级别与业务释义），用于与车载 GPS 报警位图按位关联分析。"
        ),
        category="TRANSPORT",
        filename="jtt808_alarm_dict.csv",
        row_count=29,
        tags=("reference", "builtin", "jtt808", "transport"),
        schema_overrides={
            "bit_index": pl.Int64(),
            "bit_mask": pl.Int64(),
            "alarm_name": pl.String(),
            "category": pl.String(),
            "severity": pl.String(),
            "description": pl.String(),
        },
        column_comments={
            "bit_index": "报警标志位序号（0-31）",
            "bit_mask": "对应2^bit_index 整数位掩码（支持 (alarm & bit_mask) > 0 关联）",
            "alarm_name": "国标报警中文名称",
            "category": (
                "业务分类（DRIVING / TAMPER_DEVICE / SAFETY / GEOFENCE / "
                "DEVICE / OPERATION / COMPLIANCE）"
            ),
            "severity": "风险等级（HIGH / MEDIUM / LOW）",
            "description": "国标触发条件与风控说明",
        },
    ),
}


def list_reference_catalog() -> list[ReferenceDatasetSpec]:
    """Return all built-in standard reference dimension tables."""
    return [
        ReferenceDatasetSpec(
            key=e.key,
            dataset_name=e.dataset_name,
            display_name=e.display_name,
            description=e.description,
            category=e.category,
            row_count=e.row_count,
            tags=list(e.tags),
        )
        for e in _REGISTRY.values()
    ]


def install_reference_dataset(
    req: InstallReferenceRequest,
    *,
    timezone_str: str = "Asia/Shanghai",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> SyncResult:
    """Install or refresh a built-in reference dimension table into tenant DuckLake."""
    entry = _REGISTRY.get(req.key.strip())
    if entry is None:
        raise SidecarError(
            404, "REFERENCE_NOT_FOUND", f"unknown reference dataset key: {req.key!r}"
        )

    csv_path = _REF_DATA_DIR / entry.filename
    if not csv_path.is_file():
        raise SidecarError(500, "INTERNAL", f"reference data file missing: {entry.filename}")

    valid_tenant = validate_tenant_id(req.tenant_id)
    valid_table = validate_lake_table(req.lake_table)
    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)
    full_tbl = f"lake.{s_q}.{t_q}"
    safe_bid = "'" + req.batch_id.replace("'", "''") + "'"

    df = pl.read_csv(
        csv_path,
        schema_overrides=entry.schema_overrides,
        null_values=[],
    )
    arrow_tbl = df.to_arrow()
    row_count = int(df.height)

    with lake_connection(
        data_root=data_root,
        catalog_dsn=catalog_dsn,
        lake_only_dirs=True,
    ) as con:
        con.execute(f"CREATE SCHEMA IF NOT EXISTS lake.{s_q}")
        con.register("_ax_ref_src", arrow_tbl)
        try:
            exists = _table_exists(con, s_raw, valid_table)
            user_cols_sql = ", ".join(quote_lake_col(c) for c in df.columns)
            con.execute("BEGIN")
            try:
                if exists:
                    con.execute(f"DROP TABLE {full_tbl}")
                con.execute(
                    f"CREATE TABLE {full_tbl} AS "
                    f"SELECT {user_cols_sql}, "
                    f'{safe_bid}::VARCHAR AS "_ax_batch_id", '
                    f'now()::TIMESTAMPTZ AS "_ax_synced_at" '
                    f"FROM _ax_ref_src"
                )
                con.execute("COMMIT")
            except Exception:
                try:
                    con.execute("ROLLBACK")
                except Exception:
                    pass
                raise
        finally:
            try:
                con.unregister("_ax_ref_src")
            except Exception:
                pass

        snap_id = _current_snapshot_id(con)
        committed_cols = [
            (c_name, c_type)
            for c_name, c_type in _get_existing_lake_columns(con, s_raw, valid_table)
            if not c_name.startswith("_ax_")
        ]
        type_map: dict[str, DataType] = {
            c_name: duckdb_type_to_datatype(c_type) for c_name, c_type in committed_cols
        }

    profiles: list[ColumnProfile] = profile_polars_df(
        df,
        timezone_str=timezone_str,
        type_overrides=type_map,
        source_comments=entry.column_comments,
    )
    # Reference lookup tables never contain personal PII.
    for prof in profiles:
        prof.pii_category = "NONE"

    return SyncResult(
        dataset_id=req.dataset_id,
        rows_read=row_count,
        rows_written=row_count,
        rows_deleted=0,
        total_rows=row_count,
        cursor_to=None,
        stream_offsets={},
        snapshot_id=snap_id,
        schema=profiles,
        schema_change=SchemaChange(),
        quality=QualityReport(),
    )

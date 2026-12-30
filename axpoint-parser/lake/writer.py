from __future__ import annotations

import re
import tempfile
from collections.abc import Callable, Sequence
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import duckdb
import polars as pl
import pyarrow as pa
import pyarrow.parquet as pq
import sqlglot
from sqlglot import exp

from connectors.base import arrow_table_to_preview, format_cursor_value, records_to_arrow_table
from connectors.cdc_pg import (
    CdcChangeEvent,
    canonical_pk_key,
    normalize_cdc_scalar,
    validate_cdc_ident,
)
from connectors.registry import create_connector
from connectors.sql_family import MySqlConnector, PostgresConnector
from connectors.stream_worker import drain_stream_microbatch
from lake.catalog import (
    lake_connection,
    quote_lake_col,
    quote_lake_table,
    tenant_schema,
    tenant_schema_name,
)
from lake.decompose import synthesize_geo_line_merge
from lake.evolve import (
    apply_ddl_evolution_to_table,
    datatype_to_duckdb_sql,
    duckdb_type_to_datatype,
    evaluate_schema_evolution,
)
from lake.quality import evaluate_quality
from parsers.profiler import profile_polars_df
from schemas import (
    ColumnProfile,
    CommitItem,
    CommitStagingRequest,
    DataType,
    LakePreviewRequest,
    LakeSnapshotInfo,
    MaterializeRequest,
    PreviewResponse,
    QualityReport,
    QualityRule,
    SchemaChange,
    SchemaPolicy,
    SyncMode,
    SyncRequest,
    SyncResult,
)
from security import (
    SidecarError,
    resolve_path_under_root,
    safe_tenant_dir,
    validate_lake_table,
    validate_tenant_id,
)
from settings import get_data_root


def _table_exists(con: duckdb.DuckDBPyConnection, schema_name: str, table_name: str) -> bool:
    row = con.execute(
        "SELECT 1 FROM information_schema.tables "
        "WHERE table_catalog = 'lake' AND table_schema = ? AND table_name = ? LIMIT 1",
        [schema_name, table_name],
    ).fetchone()
    return row is not None


def _get_existing_lake_columns(
    con: duckdb.DuckDBPyConnection, schema_name: str, table_name: str
) -> list[tuple[str, str]]:
    rows = con.execute(
        "SELECT column_name, data_type FROM information_schema.columns "
        "WHERE table_catalog = 'lake' AND table_schema = ? AND table_name = ? "
        "ORDER BY ordinal_position",
        [schema_name, table_name],
    ).fetchall()
    return [(str(r[0]), str(r[1])) for r in rows]


def _current_snapshot_id(con: duckdb.DuckDBPyConnection) -> int:
    rows = con.execute("SELECT * FROM ducklake_current_snapshot('lake')").fetchall()
    return int(rows[0][0]) if rows and rows[0][0] is not None else 0


def _build_projection_select(
    source_view: str,
    target_user_schema: Sequence[ColumnProfile],
    incoming_cols: set[str],
    *,
    include_msg_id: bool,
    batch_id: str,
) -> tuple[list[str], str]:
    """Build (quoted_cols, SELECT_sql) casting incoming columns and NULL-padding missing cols."""
    target_col_idents: list[str] = []
    select_exprs: list[str] = []

    for col_prof in target_user_schema:
        q_c = quote_lake_col(col_prof.name)
        sql_t = datatype_to_duckdb_sql(col_prof.data_type)
        target_col_idents.append(q_c)
        if col_prof.name in incoming_cols:
            select_exprs.append(f"CAST({q_c} AS {sql_t}) AS {q_c}")
        else:
            select_exprs.append(f"CAST(NULL AS {sql_t}) AS {q_c}")

    if include_msg_id:
        q_mid = quote_lake_col("_ax_msg_id")
        target_col_idents.append(q_mid)
        if "_ax_msg_id" in incoming_cols:
            select_exprs.append(f"CAST({q_mid} AS VARCHAR) AS {q_mid}")
        else:
            select_exprs.append(f"CAST(NULL AS VARCHAR) AS {q_mid}")

    safe_bid = "'" + batch_id.replace("'", "''") + "'"
    target_col_idents.append(quote_lake_col("_ax_batch_id"))
    select_exprs.append(f'{safe_bid}::VARCHAR AS "_ax_batch_id"')

    target_col_idents.append(quote_lake_col("_ax_synced_at"))
    select_exprs.append('now()::TIMESTAMPTZ AS "_ax_synced_at"')

    select_sql = f"SELECT {', '.join(select_exprs)} FROM {source_view}"
    return target_col_idents, select_sql


def _load_existing_geo_points(
    con: duckdb.DuckDBPyConnection,
    full_tbl: str,
    existing_col_names: set[str],
    work_df: pl.DataFrame,
    geo_cfg: dict[str, Any],
) -> pl.DataFrame | None:
    entity_key = str(geo_cfg.get("entity_key") or "").strip()
    ts_col = str(geo_cfg.get("ts_column") or "").strip()
    lng_col = str(geo_cfg.get("lng_column") or "").strip()
    lat_col = str(geo_cfg.get("lat_column") or "").strip()
    req_cols = (entity_key, ts_col, lng_col, lat_col)
    if not all(c and c in existing_col_names and c in work_df.columns for c in req_cols):
        return None
    ek_vals = [v for v in work_df[entity_key].drop_nulls().unique().to_list() if v is not None]
    if not ek_vals or len(ek_vals) > 2_000:
        return None
    q_cols = ", ".join(quote_lake_col(c) for c in req_cols)
    q_ek = quote_lake_col(entity_key)
    placeholders = ", ".join("?" for _ in ek_vals)
    pt_rows = con.execute(
        f"SELECT {q_cols} FROM {full_tbl} WHERE {q_ek} IN ({placeholders}) LIMIT 100000",
        ek_vals,
    ).fetchall()
    if not pt_rows:
        return None
    return pl.DataFrame(pt_rows, schema=list(req_cols), orient="row")


def _write_df_to_ducklake(
    *,
    tenant_id: str,
    dataset_id: str,
    batch_id: str,
    lake_table: str,
    sync_mode: SyncMode,
    primary_key: Sequence[str],
    cursor_column: str | None,
    delete_column: str | None,
    schema_policy: SchemaPolicy,
    expected_schema: Sequence[ColumnProfile],
    quality_rules: Sequence[QualityRule],
    raw_df: pl.DataFrame,
    rows_read: int,
    observed_cursor_to: str | None,
    stream_offsets: dict[str, str],
    geo_line_merge: dict[str, Any] | None = None,
    timezone_str: str = "Asia/Shanghai",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
    raise_on_quality_block: bool = False,
) -> SyncResult:
    """Core transactional DuckLake writer shared by /connectors/sync and /lake/commit_staging."""
    valid_tenant = validate_tenant_id(tenant_id)
    valid_table = validate_lake_table(lake_table)
    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)
    full_tbl = f"lake.{s_q}.{t_q}"

    if sync_mode == "UPSERT" and not primary_key:
        raise SidecarError(400, "INVALID_ARGUMENT", "UPSERT mode requires non-empty primary_key")

    has_msg_id = "_ax_msg_id" in raw_df.columns
    work_df = raw_df

    # 1. Deduplicate _ax_msg_id within incoming batch for stream/webhook idempotency
    if has_msg_id and work_df.height > 0:
        work_df = work_df.unique(subset=["_ax_msg_id"], keep="first", maintain_order=True)

    with lake_connection(data_root=data_root, catalog_dsn=catalog_dsn) as con:
        con.execute(f"CREATE SCHEMA IF NOT EXISTS lake.{s_q}")
        exists = _table_exists(con, s_raw, valid_table)

        existing_geo_pts: pl.DataFrame | None = None
        if geo_line_merge is not None and work_df.height > 0:
            if sync_mode in {"APPEND", "UPSERT"} and exists:
                ex_names = {c[0] for c in _get_existing_lake_columns(con, s_raw, valid_table)}
                existing_geo_pts = _load_existing_geo_points(
                    con, full_tbl, ex_names, work_df, geo_line_merge
                )
            work_df = synthesize_geo_line_merge(
                work_df, geo_line_merge, existing_points_df=existing_geo_pts
            )

        # 2. Deduplicate UPSERT batch by primary_key (keep latest row)
        if sync_mode == "UPSERT" and work_df.height > 0:
            missing_pks = [pk for pk in primary_key if pk not in work_df.columns]
            if missing_pks:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"primary_key columns {missing_pks} missing from incoming data",
                )
            if cursor_column and cursor_column in work_df.columns:
                work_df = work_df.sort(cursor_column)
            work_df = work_df.unique(subset=list(primary_key), keep="last", maintain_order=True)

        # Separate user columns from _ax_* system columns
        user_cols = [c for c in work_df.columns if not c.startswith("_ax_")]
        user_df = work_df.select(user_cols) if user_cols else pl.DataFrame()
        incoming_profiles = (
            profile_polars_df(user_df, timezone_str=timezone_str)
            if user_cols
            else list(expected_schema)
        )

        # Resolve baseline schema from DuckLake catalog if caller passed empty on existing table
        effective_expected = list(expected_schema)
        if not effective_expected and exists:
            existing_cols = _get_existing_lake_columns(con, s_raw, valid_table)
            effective_expected = [
                ColumnProfile(
                    name=c_name,
                    ordinal=idx,
                    data_type=duckdb_type_to_datatype(c_type),
                    nullable=True,
                )
                for idx, (c_name, c_type) in enumerate(existing_cols)
                if not c_name.startswith("_ax_")
            ]

        # If APPEND / UPSERT produced 0 rows from source, evaluate ROW_COUNT_MIN if any, else no-op
        if (
            work_df.height == 0
            and sync_mode in {"APPEND", "UPSERT"}
            and (exists or not effective_expected)
        ):
            q_rep = evaluate_quality(user_df, quality_rules)
            if q_rep.blocked:
                if raise_on_quality_block:
                    raise SidecarError(
                        422, "QUALITY_BLOCKED", "quality block rule failed on empty batch"
                    )
                return SyncResult(
                    dataset_id=dataset_id,
                    rows_read=rows_read,
                    rows_written=0,
                    rows_deleted=0,
                    total_rows=0 if not exists else None,
                    cursor_to=observed_cursor_to,
                    stream_offsets=stream_offsets,
                    snapshot_id=_current_snapshot_id(con),
                    schema=effective_expected,
                    schema_change=SchemaChange(),
                    quality=q_rep,
                )
            return SyncResult(
                dataset_id=dataset_id,
                rows_read=rows_read,
                rows_written=0,
                rows_deleted=0,
                total_rows=0 if not exists else None,
                cursor_to=observed_cursor_to,
                stream_offsets=stream_offsets,
                snapshot_id=_current_snapshot_id(con),
                schema=effective_expected,
                schema_change=SchemaChange(),
                quality=q_rep,
            )

        # Evaluate Schema Evolution (raises 422 SCHEMA_DRIFT_BLOCKED on policy violation)
        schema_change, resolved_schema = evaluate_schema_evolution(
            effective_expected, incoming_profiles, schema_policy
        )

        # Split UPSERT soft-deletes before evaluating quality on active rows
        soft_del_df: pl.DataFrame | None = None
        active_work_df = work_df
        if (
            sync_mode == "UPSERT"
            and delete_column
            and delete_column in work_df.columns
            and work_df.height > 0
        ):
            del_mask = work_df[delete_column].cast(pl.Boolean).fill_null(False)
            soft_del_df = work_df.filter(del_mask).select(list(primary_key))
            active_work_df = work_df.filter(~del_mask)

        eval_user_df = (
            active_work_df.select([c for c in active_work_df.columns if not c.startswith("_ax_")])
            if user_cols
            else pl.DataFrame()
        )
        quality_report = evaluate_quality(eval_user_df, quality_rules)
        if quality_report.blocked:
            if raise_on_quality_block:
                failed_details = "; ".join(
                    f"{r.rule_kind}({r.column_name or '*'}): {r.detail}"
                    for r in quality_report.rules
                    if not r.passed and r.on_fail == "BLOCK"
                )
                raise SidecarError(
                    422,
                    "QUALITY_BLOCKED",
                    f"dataset quality block rule failed: {failed_details}",
                )
            return SyncResult(
                dataset_id=dataset_id,
                rows_read=rows_read,
                rows_written=0,
                rows_deleted=0,
                cursor_to=None,
                stream_offsets={},
                snapshot_id=_current_snapshot_id(con),
                schema=effective_expected or resolved_schema,
                schema_change=schema_change,
                quality=quality_report,
            )

        rows_written = 0
        rows_deleted = 0
        existing_has_msg_id = False
        if exists:
            existing_col_names = {c[0] for c in _get_existing_lake_columns(con, s_raw, valid_table)}
            existing_has_msg_id = "_ax_msg_id" in existing_col_names

        include_msg_id = has_msg_id or existing_has_msg_id

        con.execute("BEGIN")
        try:
            if sync_mode == "SNAPSHOT" or not exists or not effective_expected:
                if exists:
                    con.execute(f"DROP TABLE {full_tbl}")
                if active_work_df.height == 0 and not resolved_schema:
                    con.execute(
                        f"CREATE TABLE {full_tbl} "
                        '("_ax_batch_id" VARCHAR, "_ax_synced_at" TIMESTAMPTZ)'
                    )
                else:
                    arrow_in = active_work_df.to_arrow()
                    con.register("_ax_src_batch", arrow_in)
                    try:
                        _cols_q, sel_sql = _build_projection_select(
                            "_ax_src_batch",
                            resolved_schema,
                            set(active_work_df.columns),
                            include_msg_id=include_msg_id,
                            batch_id=batch_id,
                        )
                        con.execute(f"CREATE TABLE {full_tbl} AS {sel_sql}")
                    finally:
                        con.unregister("_ax_src_batch")
                rows_written = active_work_df.height

            elif sync_mode == "APPEND":
                # 1) Retry idempotency: purge any rows previously written with same batch_id
                con.execute(f'DELETE FROM {full_tbl} WHERE "_ax_batch_id" = ?', [batch_id])

                # Apply DDL evolution if needed (plus add _ax_msg_id if newly introduced)
                apply_ddl_evolution_to_table(con, full_tbl, schema_change, schema_policy)
                if has_msg_id and not existing_has_msg_id:
                    con.execute(f'ALTER TABLE {full_tbl} ADD COLUMN "_ax_msg_id" VARCHAR')
                    existing_has_msg_id = True

                arrow_in = active_work_df.to_arrow()
                con.register("_ax_raw_append", arrow_in)
                try:
                    where_clauses: list[str] = []
                    # 2) Cursor crash-recovery deduplication against lake max(cursor)
                    if cursor_column and cursor_column in active_work_df.columns:
                        q_cur = quote_lake_col(cursor_column)
                        max_in_lake_row = con.execute(
                            f"SELECT max({q_cur}) FROM {full_tbl}"
                        ).fetchone()
                        if max_in_lake_row and max_in_lake_row[0] is not None:
                            where_clauses.append(
                                f"r.{q_cur} > (SELECT max({q_cur}) FROM {full_tbl})"
                            )

                    if has_msg_id and existing_has_msg_id:
                        where_clauses.append(
                            'r."_ax_msg_id" NOT IN '
                            f'(SELECT "_ax_msg_id" FROM {full_tbl} WHERE "_ax_msg_id" IS NOT NULL)'
                        )

                    flt_sql = (
                        f"SELECT r.* FROM _ax_raw_append r WHERE {' AND '.join(where_clauses)}"
                        if where_clauses
                        else "SELECT * FROM _ax_raw_append"
                    )
                    con.execute(f"CREATE TEMP TABLE _ax_filtered_append AS {flt_sql}")
                    try:
                        cnt_row = con.execute("SELECT count(*) FROM _ax_filtered_append").fetchone()
                        rows_written = int(cnt_row[0]) if cnt_row else 0
                        if rows_written > 0:
                            cols_q, sel_sql = _build_projection_select(
                                "_ax_filtered_append",
                                resolved_schema,
                                set(active_work_df.columns),
                                include_msg_id=include_msg_id,
                                batch_id=batch_id,
                            )
                            con.execute(f"INSERT INTO {full_tbl} ({', '.join(cols_q)}) {sel_sql}")
                    finally:
                        con.execute("DROP TABLE IF EXISTS _ax_filtered_append")
                finally:
                    con.unregister("_ax_raw_append")

            elif sync_mode == "UPSERT":
                apply_ddl_evolution_to_table(con, full_tbl, schema_change, schema_policy)
                pk_join = " AND ".join(
                    f"t.{quote_lake_col(pk)} IS NOT DISTINCT FROM s.{quote_lake_col(pk)}"
                    for pk in primary_key
                )

                # Handle soft-deleted keys
                if soft_del_df is not None and soft_del_df.height > 0:
                    con.register("_ax_del_keys", soft_del_df.to_arrow())
                    try:
                        del_cnt_row = con.execute(
                            f"SELECT count(*) FROM {full_tbl} t "
                            f"WHERE EXISTS (SELECT 1 FROM _ax_del_keys s WHERE {pk_join})"
                        ).fetchone()
                        rows_deleted = int(del_cnt_row[0]) if del_cnt_row else 0
                        if rows_deleted > 0:
                            con.execute(
                                f"DELETE FROM {full_tbl} t USING _ax_del_keys s WHERE {pk_join}"
                            )
                    finally:
                        con.unregister("_ax_del_keys")

                # Upsert active rows (transactional DELETE matching PKs + INSERT)
                if active_work_df.height > 0:
                    con.register("_ax_upsert_src", active_work_df.to_arrow())
                    try:
                        con.execute(
                            f"DELETE FROM {full_tbl} t USING _ax_upsert_src s WHERE {pk_join}"
                        )
                        cols_q, sel_sql = _build_projection_select(
                            "_ax_upsert_src",
                            resolved_schema,
                            set(active_work_df.columns),
                            include_msg_id=include_msg_id,
                            batch_id=batch_id,
                        )
                        con.execute(f"INSERT INTO {full_tbl} ({', '.join(cols_q)}) {sel_sql}")
                        rows_written = active_work_df.height
                    finally:
                        con.unregister("_ax_upsert_src")

            con.execute("COMMIT")
        except Exception:
            try:
                con.execute("ROLLBACK")
            except Exception:
                pass
            raise

        snap_id = _current_snapshot_id(con)
        total_cnt_row = con.execute(f"SELECT count(*) FROM {full_tbl}").fetchone()
        total_rows = int(total_cnt_row[0]) if total_cnt_row else 0

        # Re-compute user column profiles on latest committed data (up to 100k sample)
        if resolved_schema:
            sel_user = ", ".join(quote_lake_col(c.name) for c in resolved_schema)
            committed_arrow = (
                con.cursor().sql(f"SELECT {sel_user} FROM {full_tbl} LIMIT 100000").to_arrow_table()
            )
            committed_pl = pl.from_arrow(committed_arrow)
            assert isinstance(committed_pl, pl.DataFrame)
            type_map = {c.name: c.data_type for c in resolved_schema}
            final_profiles = profile_polars_df(
                committed_pl, timezone_str=timezone_str, type_overrides=type_map
            )
        else:
            final_profiles = []

        # Determine final cursor_to
        final_cursor_to = observed_cursor_to
        if (
            final_cursor_to is None
            and cursor_column
            and cursor_column in active_work_df.columns
            and active_work_df.height > 0
        ):
            non_null_c = active_work_df[cursor_column].drop_nulls()
            if non_null_c.len() > 0:
                final_cursor_to = format_cursor_value(non_null_c.max())

        return SyncResult(
            dataset_id=dataset_id,
            rows_read=rows_read,
            rows_written=rows_written,
            rows_deleted=rows_deleted,
            total_rows=total_rows,
            cursor_to=final_cursor_to,
            stream_offsets=stream_offsets,
            snapshot_id=snap_id,
            schema=final_profiles,
            schema_change=schema_change,
            quality=quality_report,
        )


def _delete_pk_rows_parameterized(
    con: duckdb.DuckDBPyConnection,
    full_tbl: str,
    pk_cols: Sequence[str],
    pk_dicts: Sequence[dict[str, Any]],
) -> int:
    """Delete matching PK rows inside an active DuckLake transaction via ? parameter binding."""
    if not pk_dicts:
        return 0
    valid_pks = [validate_cdc_ident(pk) for pk in pk_cols]
    deleted_total = 0

    if len(valid_pks) == 1:
        pk_col = valid_pks[0]
        q_pk = quote_lake_col(pk_col)
        values = [d[pk_col] for d in pk_dicts if pk_col in d and d[pk_col] is not None]
        for start in range(0, len(values), 500):
            chunk = values[start : start + 500]
            placeholders = ", ".join("?" for _ in chunk)
            cnt_row = con.execute(
                f"SELECT count(*) FROM {full_tbl} WHERE {q_pk} IN ({placeholders})",
                chunk,
            ).fetchone()
            cnt = int(cnt_row[0]) if cnt_row else 0
            if cnt > 0:
                con.execute(
                    f"DELETE FROM {full_tbl} WHERE {q_pk} IN ({placeholders})",
                    chunk,
                )
                deleted_total += cnt
        return deleted_total

    where_sql = " AND ".join(f"{quote_lake_col(pk)} = ?" for pk in valid_pks)
    for item in pk_dicts:
        params = [item.get(pk) for pk in valid_pks]
        cnt_row = con.execute(
            f"SELECT count(*) FROM {full_tbl} WHERE {where_sql}",
            params,
        ).fetchone()
        cnt = int(cnt_row[0]) if cnt_row else 0
        if cnt > 0:
            con.execute(f"DELETE FROM {full_tbl} WHERE {where_sql}", params)
            deleted_total += cnt
    return deleted_total


def apply_cdc_events(
    *,
    tenant_id: str,
    dataset_id: str,
    batch_id: str,
    lake_table: str,
    primary_key: Sequence[str],
    schema_policy: SchemaPolicy,
    expected_schema: Sequence[ColumnProfile],
    quality_rules: Sequence[QualityRule],
    events: Sequence[CdcChangeEvent],
    cdc_slot_meta: dict[str, Any],
    geo_line_merge: dict[str, Any] | None = None,
    timezone_str: str = "Asia/Shanghai",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
    raise_on_quality_block: bool = False,
) -> SyncResult:
    """Apply normalized (I, U, D) CDC events in a single atomic DuckLake transaction."""
    valid_tenant = validate_tenant_id(tenant_id)
    valid_table = validate_lake_table(lake_table)
    if not primary_key:
        raise SidecarError(400, "INVALID_ARGUMENT", "LOG_CDC mode requires non-empty primary_key")
    pk_cols = [validate_cdc_ident(pk) for pk in primary_key]

    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)
    full_tbl = f"lake.{s_q}.{t_q}"

    active_by_pk: dict[str, dict[str, Any]] = {}
    hard_deletes_by_pk: dict[str, dict[str, Any]] = {}
    upsert_pks_by_key: dict[str, dict[str, Any]] = {}

    for ev in events:
        pk_key = canonical_pk_key(pk_cols, ev.pk)
        if ev.op == "D":
            active_by_pk.pop(pk_key, None)
            upsert_pks_by_key.pop(pk_key, None)
            hard_deletes_by_pk[pk_key] = dict(ev.pk)
        else:
            hard_deletes_by_pk.pop(pk_key, None)
            row_after = dict(ev.row_after or {})
            for pk in pk_cols:
                if pk not in row_after and pk in ev.pk:
                    row_after[pk] = ev.pk[pk]
            active_by_pk[pk_key] = row_after
            upsert_pks_by_key[pk_key] = {pk: row_after[pk] for pk in pk_cols}

    active_records = list(active_by_pk.values())
    if active_records:
        arrow_tbl = records_to_arrow_table(active_records)
        active_df = pl.from_arrow(arrow_tbl)
        assert isinstance(active_df, pl.DataFrame)
        if geo_line_merge is not None and active_df.height > 0:
            active_df = synthesize_geo_line_merge(active_df, geo_line_merge)
    else:
        active_df = pl.DataFrame()

    user_cols = [c for c in active_df.columns if not c.startswith("_ax_")]
    user_df = active_df.select(user_cols) if user_cols else pl.DataFrame()
    incoming_profiles = (
        profile_polars_df(user_df, timezone_str=timezone_str)
        if user_cols
        else list(expected_schema)
    )

    with lake_connection(data_root=data_root, catalog_dsn=catalog_dsn) as con:
        con.execute(f"CREATE SCHEMA IF NOT EXISTS lake.{s_q}")
        exists = _table_exists(con, s_raw, valid_table)

        effective_expected = list(expected_schema)
        if not effective_expected and exists:
            existing_cols = _get_existing_lake_columns(con, s_raw, valid_table)
            effective_expected = [
                ColumnProfile(
                    name=c_name,
                    ordinal=idx,
                    data_type=duckdb_type_to_datatype(c_type),
                    nullable=True,
                )
                for idx, (c_name, c_type) in enumerate(existing_cols)
                if not c_name.startswith("_ax_")
            ]

        if not events and exists:
            total_cnt_row = con.execute(f"SELECT count(*) FROM {full_tbl}").fetchone()
            total_rows_noop = int(total_cnt_row[0]) if total_cnt_row else 0
            return SyncResult(
                dataset_id=dataset_id,
                rows_read=0,
                rows_written=0,
                rows_deleted=0,
                total_rows=total_rows_noop,
                cdc_slot_meta=cdc_slot_meta,
                deleted_primary_keys=[],
                snapshot_id=_current_snapshot_id(con),
                schema=effective_expected,
                schema_change=SchemaChange(),
                quality=evaluate_quality(user_df, quality_rules),
            )

        if not user_cols:
            incoming_profiles = list(effective_expected)

        schema_change, resolved_schema = evaluate_schema_evolution(
            effective_expected, incoming_profiles, schema_policy
        )
        quality_report = (
            evaluate_quality(user_df, quality_rules) if user_cols else QualityReport()
        )
        if quality_report.blocked:
            if raise_on_quality_block:
                raise SidecarError(422, "QUALITY_BLOCKED", "LOG_CDC quality block rule failed")
            return SyncResult(
                dataset_id=dataset_id,
                rows_read=len(events),
                rows_written=0,
                rows_deleted=0,
                cdc_slot_meta={},
                deleted_primary_keys=[],
                snapshot_id=_current_snapshot_id(con),
                schema=effective_expected or resolved_schema,
                schema_change=schema_change,
                quality=quality_report,
            )

        existing_has_msg_id = False
        if exists:
            existing_col_names = {c[0] for c in _get_existing_lake_columns(con, s_raw, valid_table)}
            existing_has_msg_id = "_ax_msg_id" in existing_col_names

        rows_written = 0
        rows_deleted = 0

        con.execute("BEGIN")
        try:
            if not exists:
                if active_df.height == 0 and not resolved_schema:
                    con.execute(
                        f"CREATE TABLE {full_tbl} "
                        '("_ax_batch_id" VARCHAR, "_ax_synced_at" TIMESTAMPTZ)'
                    )
                elif active_df.height == 0:
                    col_defs = [
                        f"{quote_lake_col(c.name)} {datatype_to_duckdb_sql(c.data_type)}"
                        for c in resolved_schema
                    ]
                    col_defs.extend(['"_ax_batch_id" VARCHAR', '"_ax_synced_at" TIMESTAMPTZ'])
                    con.execute(f"CREATE TABLE {full_tbl} ({', '.join(col_defs)})")
                else:
                    con.register("_ax_cdc_init", active_df.to_arrow())
                    try:
                        _cols_q, sel_sql = _build_projection_select(
                            "_ax_cdc_init",
                            resolved_schema,
                            set(active_df.columns),
                            include_msg_id=existing_has_msg_id,
                            batch_id=batch_id,
                        )
                        con.execute(f"CREATE TABLE {full_tbl} AS {sel_sql}")
                    finally:
                        con.unregister("_ax_cdc_init")
                rows_written = active_df.height
            else:
                apply_ddl_evolution_to_table(con, full_tbl, schema_change, schema_policy)
                if hard_deletes_by_pk:
                    rows_deleted = _delete_pk_rows_parameterized(
                        con, full_tbl, pk_cols, list(hard_deletes_by_pk.values())
                    )
                if upsert_pks_by_key:
                    _delete_pk_rows_parameterized(
                        con, full_tbl, pk_cols, list(upsert_pks_by_key.values())
                    )
                if active_df.height > 0:
                    con.register("_ax_cdc_upsert", active_df.to_arrow())
                    try:
                        cols_q, sel_sql = _build_projection_select(
                            "_ax_cdc_upsert",
                            resolved_schema,
                            set(active_df.columns),
                            include_msg_id=existing_has_msg_id,
                            batch_id=batch_id,
                        )
                        con.execute(f"INSERT INTO {full_tbl} ({', '.join(cols_q)}) {sel_sql}")
                        rows_written = active_df.height
                    finally:
                        con.unregister("_ax_cdc_upsert")

            con.execute("COMMIT")
        except Exception:
            try:
                con.execute("ROLLBACK")
            except Exception:
                pass
            raise

        snap_id = _current_snapshot_id(con)
        total_cnt_row = con.execute(f"SELECT count(*) FROM {full_tbl}").fetchone()
        total_rows = int(total_cnt_row[0]) if total_cnt_row else 0

        if resolved_schema:
            sel_user = ", ".join(quote_lake_col(c.name) for c in resolved_schema)
            committed_arrow = (
                con.cursor().sql(f"SELECT {sel_user} FROM {full_tbl} LIMIT 100000").to_arrow_table()
            )
            committed_pl = pl.from_arrow(committed_arrow)
            assert isinstance(committed_pl, pl.DataFrame)
            type_map = {c.name: c.data_type for c in resolved_schema}
            final_profiles = profile_polars_df(
                committed_pl, timezone_str=timezone_str, type_overrides=type_map
            )
        else:
            final_profiles = []

        deleted_pks_out: list[dict[str, Any]] = [
            {pk: normalize_cdc_scalar(d.get(pk)) for pk in pk_cols}
            for d in hard_deletes_by_pk.values()
        ]
        return SyncResult(
            dataset_id=dataset_id,
            rows_read=len(events),
            rows_written=rows_written,
            rows_deleted=rows_deleted,
            total_rows=total_rows,
            cdc_slot_meta=cdc_slot_meta,
            deleted_primary_keys=deleted_pks_out,
            snapshot_id=snap_id,
            schema=final_profiles,
            schema_change=schema_change,
            quality=quality_report,
        )


def _commit_parquet_with_connection(
    con: duckdb.DuckDBPyConnection,
    *,
    pq_path: Path,
    valid_tenant: str,
    dataset_id: str,
    batch_id: str,
    valid_table: str,
    sync_mode: SyncMode,
    cursor_column: str | None,
    schema_policy: SchemaPolicy,
    expected_schema: Sequence[ColumnProfile],
    quality_rules: Sequence[QualityRule],
    rows_read: int,
    observed_cursor_to: str | None,
    stream_offsets: dict[str, str],
    timezone_str: str,
    raise_on_quality_block: bool,
    manage_tx: bool,
) -> SyncResult:
    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)
    full_tbl = f"lake.{s_q}.{t_q}"

    pq_file = pq.ParquetFile(pq_path)
    parquet_rows = int(pq_file.metadata.num_rows)
    all_cols = list(pq_file.schema_arrow.names)
    has_msg_id = "_ax_msg_id" in all_cols
    user_cols = [c for c in all_cols if not c.startswith("_ax_")]

    sample_df = pl.read_parquet(pq_path, n_rows=100_000) if parquet_rows > 0 else pl.DataFrame()
    user_sample_df = (
        sample_df.select(user_cols) if (user_cols and sample_df.height > 0) else pl.DataFrame()
    )
    incoming_profiles = (
        profile_polars_df(user_sample_df, timezone_str=timezone_str)
        if user_cols and sample_df.height > 0
        else list(expected_schema)
    )

    pq_sql_lit = "'" + str(pq_path.resolve()).replace("'", "''") + "'"
    src_view = f"read_parquet({pq_sql_lit})"

    if manage_tx:
        con.execute(f"CREATE SCHEMA IF NOT EXISTS lake.{s_q}")
    exists = _table_exists(con, s_raw, valid_table)

    effective_expected = list(expected_schema)
    if not effective_expected and exists:
        existing_cols = _get_existing_lake_columns(con, s_raw, valid_table)
        effective_expected = [
            ColumnProfile(
                name=c_name,
                ordinal=idx,
                data_type=duckdb_type_to_datatype(c_type),
                nullable=True,
            )
            for idx, (c_name, c_type) in enumerate(existing_cols)
            if not c_name.startswith("_ax_")
        ]

    schema_change, resolved_schema = evaluate_schema_evolution(
        effective_expected, incoming_profiles, schema_policy
    )
    quality_report = (
        evaluate_quality(user_sample_df, quality_rules) if quality_rules else QualityReport()
    )
    if quality_report.blocked:
        if raise_on_quality_block:
            raise SidecarError(422, "QUALITY_BLOCKED", "dataset quality block rule failed")
        return SyncResult(
            dataset_id=dataset_id,
            rows_read=rows_read,
            rows_written=0,
            rows_deleted=0,
            cursor_to=None,
            stream_offsets={},
            snapshot_id=_current_snapshot_id(con),
            schema=effective_expected or resolved_schema,
            schema_change=schema_change,
            quality=quality_report,
        )

    existing_has_msg_id = False
    if exists:
        existing_col_names = {c[0] for c in _get_existing_lake_columns(con, s_raw, valid_table)}
        existing_has_msg_id = "_ax_msg_id" in existing_col_names
    include_msg_id = has_msg_id or existing_has_msg_id
    incoming_col_set = set(all_cols)
    rows_written = 0

    def _run_dml() -> int:
        written = 0
        if sync_mode == "SNAPSHOT" or not exists:
            if exists:
                con.execute(f"DROP TABLE {full_tbl}")
            if parquet_rows == 0 and not resolved_schema:
                con.execute(
                    f"CREATE TABLE {full_tbl} "
                    '("_ax_batch_id" VARCHAR, "_ax_synced_at" TIMESTAMPTZ)'
                )
            else:
                _cols_q, sel_sql = _build_projection_select(
                    src_view,
                    resolved_schema,
                    incoming_col_set,
                    include_msg_id=include_msg_id,
                    batch_id=batch_id,
                )
                con.execute(f"CREATE TABLE {full_tbl} AS {sel_sql}")
            written = parquet_rows
        elif sync_mode == "APPEND":
            nonlocal existing_has_msg_id
            con.execute(f'DELETE FROM {full_tbl} WHERE "_ax_batch_id" = ?', [batch_id])
            apply_ddl_evolution_to_table(con, full_tbl, schema_change, schema_policy)
            if has_msg_id and not existing_has_msg_id:
                con.execute(f'ALTER TABLE {full_tbl} ADD COLUMN "_ax_msg_id" VARCHAR')
                existing_has_msg_id = True

            where_clauses: list[str] = []
            if cursor_column and cursor_column in incoming_col_set:
                q_cur = quote_lake_col(cursor_column)
                max_in_lake_row = con.execute(f"SELECT max({q_cur}) FROM {full_tbl}").fetchone()
                if max_in_lake_row and max_in_lake_row[0] is not None:
                    where_clauses.append(f"r.{q_cur} > (SELECT max({q_cur}) FROM {full_tbl})")
            if has_msg_id and existing_has_msg_id:
                where_clauses.append(
                    'r."_ax_msg_id" NOT IN '
                    f'(SELECT "_ax_msg_id" FROM {full_tbl} WHERE "_ax_msg_id" IS NOT NULL)'
                )

            cols_q, base_sel = _build_projection_select(
                f"{src_view} r",
                resolved_schema,
                incoming_col_set,
                include_msg_id=include_msg_id,
                batch_id=batch_id,
            )
            if where_clauses:
                ins_sql = f"{base_sel} WHERE {' AND '.join(where_clauses)}"
                cnt_row = con.execute(
                    f"SELECT count(*) FROM {src_view} r WHERE {' AND '.join(where_clauses)}"
                ).fetchone()
                written = int(cnt_row[0]) if cnt_row else 0
            else:
                ins_sql = base_sel
                written = parquet_rows
            if written > 0:
                con.execute(f"INSERT INTO {full_tbl} ({', '.join(cols_q)}) {ins_sql}")
        return written

    if manage_tx:
        con.execute("BEGIN")
        try:
            rows_written = _run_dml()
            con.execute("COMMIT")
        except Exception:
            try:
                con.execute("ROLLBACK")
            except Exception:
                pass
            raise
    else:
        rows_written = _run_dml()

    snap_id = _current_snapshot_id(con)
    total_cnt_rows = con.execute(f"SELECT count(*) FROM {full_tbl}").fetchall()
    total_rows = int(total_cnt_rows[0][0]) if total_cnt_rows else 0

    final_cursor_to = observed_cursor_to
    if (
        final_cursor_to is None
        and cursor_column
        and cursor_column in incoming_col_set
        and parquet_rows > 0
    ):
        q_cur = quote_lake_col(cursor_column)
        c_rows = con.execute(f"SELECT max({q_cur}) FROM {src_view}").fetchall()
        if c_rows and c_rows[0][0] is not None:
            final_cursor_to = format_cursor_value(c_rows[0][0])

    if resolved_schema:
        sel_user = ", ".join(quote_lake_col(c.name) for c in resolved_schema)
        committed_arrow = con.execute(
            f"SELECT {sel_user} FROM {full_tbl} LIMIT 100000"
        ).to_arrow_table()
        committed_pl = pl.from_arrow(committed_arrow)
        assert isinstance(committed_pl, pl.DataFrame)
        type_map = {c.name: c.data_type for c in resolved_schema}
        final_profiles = profile_polars_df(
            committed_pl, timezone_str=timezone_str, type_overrides=type_map
        )
    else:
        final_profiles = []

    return SyncResult(
        dataset_id=dataset_id,
        rows_read=rows_read,
        rows_written=rows_written,
        rows_deleted=0,
        total_rows=total_rows,
        cursor_to=final_cursor_to,
        stream_offsets=stream_offsets,
        snapshot_id=snap_id,
        schema=final_profiles,
        schema_change=schema_change,
        quality=quality_report,
    )


def _commit_parquet_to_ducklake(
    *,
    pq_path: Path,
    tenant_id: str,
    dataset_id: str,
    batch_id: str,
    lake_table: str,
    sync_mode: SyncMode,
    cursor_column: str | None,
    schema_policy: SchemaPolicy,
    expected_schema: Sequence[ColumnProfile],
    quality_rules: Sequence[QualityRule],
    rows_read: int,
    observed_cursor_to: str | None,
    stream_offsets: dict[str, str],
    timezone_str: str = "Asia/Shanghai",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
    raise_on_quality_block: bool = False,
    con: duckdb.DuckDBPyConnection | None = None,
    manage_tx: bool = True,
) -> SyncResult:
    """Out-of-core DuckDB streaming commit from a Parquet file directly into DuckLake."""
    valid_tenant = validate_tenant_id(tenant_id)
    valid_table = validate_lake_table(lake_table)
    if con is not None:
        return _commit_parquet_with_connection(
            con,
            pq_path=pq_path,
            valid_tenant=valid_tenant,
            dataset_id=dataset_id,
            batch_id=batch_id,
            valid_table=valid_table,
            sync_mode=sync_mode,
            cursor_column=cursor_column,
            schema_policy=schema_policy,
            expected_schema=expected_schema,
            quality_rules=quality_rules,
            rows_read=rows_read,
            observed_cursor_to=observed_cursor_to,
            stream_offsets=stream_offsets,
            timezone_str=timezone_str,
            raise_on_quality_block=raise_on_quality_block,
            manage_tx=manage_tx,
        )
    with lake_connection(data_root=data_root, catalog_dsn=catalog_dsn) as owned_con:
        return _commit_parquet_with_connection(
            owned_con,
            pq_path=pq_path,
            valid_tenant=valid_tenant,
            dataset_id=dataset_id,
            batch_id=batch_id,
            valid_table=valid_table,
            sync_mode=sync_mode,
            cursor_column=cursor_column,
            schema_policy=schema_policy,
            expected_schema=expected_schema,
            quality_rules=quality_rules,
            rows_read=rows_read,
            observed_cursor_to=observed_cursor_to,
            stream_offsets=stream_offsets,
            timezone_str=timezone_str,
            raise_on_quality_block=raise_on_quality_block,
            manage_tx=manage_tx,
        )


def sync_dataset(
    req: SyncRequest,
    *,
    timezone_str: str = "Asia/Shanghai",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
    raise_on_quality_block: bool = False,
) -> SyncResult:
    """Execute full source read -> schema evolve -> quality check -> DuckLake atomic commit."""
    valid_tenant = validate_tenant_id(req.tenant_id)
    connector = create_connector(
        req.connector_type,
        req.config,
        req.secrets,
        allow_private_network=req.allow_private_network,
        tenant_id=valid_tenant,
        enabled_pack=req.enabled_pack,
    )

    eff_geo_cfg = req.geo_line_merge
    if eff_geo_cfg is None:
        ref_geo = req.source_ref.get("geo_line_merge")
        if isinstance(ref_geo, dict):
            eff_geo_cfg = ref_geo

    if req.sync_mode in {"LOG_CDC", "SNAPSHOT_PK_DIFF"}:
        advance_cb: Callable[[], dict[str, Any]] | None = None
        try:
            if isinstance(connector, PostgresConnector):
                peeked = connector.peek_cdc(
                    req.source_ref,
                    list(req.primary_key),
                    dict(req.cdc_slot_meta),
                    batch_rows=req.batch_rows,
                    sync_mode=req.sync_mode,
                )
                cdc_events = peeked.events
                next_meta = peeked.cdc_slot_meta
                advance_cb = peeked.advance_callback
            elif isinstance(connector, MySqlConnector):
                cdc_events, next_meta = connector.read_cdc(
                    req.source_ref,
                    list(req.primary_key),
                    dict(req.cdc_slot_meta),
                    batch_rows=req.batch_rows,
                    sync_mode=req.sync_mode,
                )
            else:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"connector {req.connector_type} does not support {req.sync_mode} mode",
                )

            cdc_res = apply_cdc_events(
                tenant_id=valid_tenant,
                dataset_id=req.dataset_id,
                batch_id=req.batch_id,
                lake_table=req.lake_table,
                primary_key=req.primary_key,
                schema_policy=req.schema_policy,
                expected_schema=req.expected_schema,
                quality_rules=req.quality_rules,
                events=cdc_events,
                cdc_slot_meta=next_meta,
                geo_line_merge=eff_geo_cfg,
                timezone_str=timezone_str,
                data_root=data_root,
                catalog_dsn=catalog_dsn,
                raise_on_quality_block=raise_on_quality_block,
            )
            if not cdc_res.quality.blocked and advance_cb is not None:
                advanced_meta = advance_cb()
                cdc_res = cdc_res.model_copy(update={"cdc_slot_meta": advanced_meta})
            return cdc_res
        finally:
            connector.close()

    batches: list[pa.RecordBatch] = []
    max_cursor_to: str | None = None
    merged_offsets: dict[str, str] = dict(req.stream_offsets)
    rows_read = 0
    spill_threshold = 100_000
    can_spill = req.sync_mode in {"SNAPSHOT", "APPEND"} and eff_geo_cfg is None
    spill_path: Path | None = None
    spill_writer: pq.ParquetWriter | None = None

    try:
        try:
            if req.continuous_stream and req.connector_type in {"KAFKA", "MQTT", "PULSAR"}:
                rb_iterable = iter(
                    drain_stream_microbatch(
                        connector,
                        req.source_ref,
                        req.stream_offsets,
                        max_batch_rows=min(req.batch_rows, 2_000),
                        flush_window_ms=1_000,
                    )
                )
            else:
                rb_iterable = connector.read(
                    req.source_ref,
                    req.sync_mode,
                    req.cursor_column,
                    req.cursor_from,
                    batch_rows=req.batch_rows,
                    stream_offsets=req.stream_offsets,
                )

            for rb_item in rb_iterable:
                if rb_item.batch.num_rows > 0:
                    rows_read += rb_item.batch.num_rows
                    if spill_writer is not None:
                        spill_writer.write_batch(rb_item.batch)
                    else:
                        batches.append(rb_item.batch)
                        if can_spill and rows_read >= spill_threshold:
                            tmp_f = tempfile.NamedTemporaryFile(suffix=".parquet", delete=False)
                            tmp_f.close()
                            spill_path = Path(tmp_f.name)
                            first_tbl = pa.Table.from_batches(batches)
                            spill_writer = pq.ParquetWriter(
                                spill_path, first_tbl.schema, compression="zstd"
                            )
                            spill_writer.write_table(first_tbl)
                            batches.clear()
                if rb_item.cursor_to is not None:
                    max_cursor_to = rb_item.cursor_to
                if rb_item.offsets:
                    merged_offsets.update(rb_item.offsets)
        except Exception:
            if spill_writer is not None:
                spill_writer.close()
            if spill_path is not None:
                spill_path.unlink(missing_ok=True)
            raise

        if spill_writer is not None and spill_path is not None:
            spill_writer.close()
            try:
                res = _commit_parquet_to_ducklake(
                    pq_path=spill_path,
                    tenant_id=valid_tenant,
                    dataset_id=req.dataset_id,
                    batch_id=req.batch_id,
                    lake_table=req.lake_table,
                    sync_mode=req.sync_mode,
                    cursor_column=req.cursor_column,
                    schema_policy=req.schema_policy,
                    expected_schema=req.expected_schema,
                    quality_rules=req.quality_rules,
                    rows_read=rows_read,
                    observed_cursor_to=max_cursor_to,
                    stream_offsets=merged_offsets,
                    timezone_str=timezone_str,
                    data_root=data_root,
                    catalog_dsn=catalog_dsn,
                    raise_on_quality_block=raise_on_quality_block,
                )
            finally:
                spill_path.unlink(missing_ok=True)
        else:
            if batches:
                arrow_tbl = pa.Table.from_batches(batches)
                raw_df = pl.from_arrow(arrow_tbl)
                assert isinstance(raw_df, pl.DataFrame)
            else:
                raw_df = pl.DataFrame()

            res = _write_df_to_ducklake(
                tenant_id=valid_tenant,
                dataset_id=req.dataset_id,
                batch_id=req.batch_id,
                lake_table=req.lake_table,
                sync_mode=req.sync_mode,
                primary_key=req.primary_key,
                cursor_column=req.cursor_column,
                delete_column=req.delete_column,
                schema_policy=req.schema_policy,
                expected_schema=req.expected_schema,
                quality_rules=req.quality_rules,
                raw_df=raw_df,
                rows_read=rows_read,
                observed_cursor_to=max_cursor_to,
                stream_offsets=merged_offsets,
                geo_line_merge=eff_geo_cfg,
                timezone_str=timezone_str,
                data_root=data_root,
                catalog_dsn=catalog_dsn,
                raise_on_quality_block=raise_on_quality_block,
            )

        if not res.quality.blocked:
            connector.commit_offsets()
        return res
    finally:
        connector.close()


def commit_staging(
    req: CommitStagingRequest,
    *,
    timezone_str: str = "Asia/Shanghai",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> list[SyncResult]:
    """Commit staged Parquet tables produced by /parse/unified into DuckLake atomically."""
    root = (data_root or get_data_root()).resolve()
    valid_tenant = validate_tenant_id(req.tenant_id)
    staging_dir = safe_tenant_dir(
        valid_tenant, "staging", req.parse_id, data_root=root, create=False
    )

    prepared: list[tuple[CommitItem, Path, int]] = []
    for item in req.items:
        validate_lake_table(item.lake_table)
        pq_path = resolve_path_under_root(
            item.staging_path,
            data_root=root,
            required_prefix=staging_dir,
        )
        if not pq_path.is_file():
            raise SidecarError(
                404,
                "DATASET_NOT_FOUND",
                f"staging parquet file not found: {item.staging_path}",
            )
        try:
            pq_rows = int(pq.ParquetFile(pq_path).metadata.num_rows)
        except Exception as exc:
            raise SidecarError(
                422,
                "PARSE_MALFORMED",
                f"invalid staging parquet file {item.staging_path}: {exc}",
            ) from exc
        prepared.append((item, pq_path, pq_rows))

    if not prepared:
        return []

    s_q = tenant_schema(valid_tenant)
    with lake_connection(data_root=root, catalog_dsn=catalog_dsn) as con:
        con.execute(f"CREATE SCHEMA IF NOT EXISTS lake.{s_q}")
        con.execute("BEGIN")
        try:
            results: list[SyncResult] = []
            for item, pq_path, pq_rows in prepared:
                res = _commit_parquet_to_ducklake(
                    pq_path=pq_path,
                    tenant_id=valid_tenant,
                    dataset_id=item.dataset_id,
                    batch_id=item.batch_id,
                    lake_table=item.lake_table,
                    sync_mode="SNAPSHOT",
                    cursor_column=None,
                    schema_policy=item.schema_policy,
                    expected_schema=item.expected_schema,
                    quality_rules=[],
                    rows_read=pq_rows,
                    observed_cursor_to=None,
                    stream_offsets={},
                    timezone_str=timezone_str,
                    data_root=root,
                    catalog_dsn=catalog_dsn,
                    con=con,
                    manage_tx=False,
                )
                results.append(res)
            con.execute("COMMIT")
            snap_id = _current_snapshot_id(con)
            return [r.model_copy(update={"snapshot_id": snap_id}) for r in results]
        except Exception:
            try:
                con.execute("ROLLBACK")
            except Exception:
                pass
            raise


def preview_lake(
    req: LakePreviewRequest,
    *,
    timezone_str: str = "Asia/Shanghai",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> PreviewResponse:
    """Preview rows from a DuckLake table (supporting AT VERSION snapshot time-travel)."""
    valid_tenant = validate_tenant_id(req.tenant_id)
    valid_table = validate_lake_table(req.lake_table)
    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)
    capped = min(max(req.limit, 1), 1000)

    with lake_connection(data_root=data_root, catalog_dsn=catalog_dsn) as con:
        if not _table_exists(con, s_raw, valid_table) and req.snapshot_id is None:
            raise SidecarError(404, "DATASET_NOT_FOUND", f"lake table {valid_table!r} not found")

        at_clause = (
            f" AT (VERSION => {int(req.snapshot_id)})" if req.snapshot_id is not None else ""
        )
        try:
            arrow_all = (
                con.cursor()
                .sql(f"SELECT * FROM lake.{s_q}.{t_q}{at_clause} LIMIT {capped}")
                .to_arrow_table()
            )
        except Exception as exc:
            raise SidecarError(
                404, "DATASET_NOT_FOUND", f"unable to read lake snapshot: {exc}"
            ) from exc

    assert isinstance(arrow_all, pa.Table)
    visible_cols = [c for c in arrow_all.column_names if not c.startswith("_ax_")]
    visible_tbl = arrow_all.select(visible_cols) if visible_cols else pa.table({})
    return arrow_table_to_preview(visible_tbl, limit=capped, timezone_str=timezone_str)


def list_snapshots(
    tenant_id: str,
    lake_table: str,
    *,
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> list[LakeSnapshotInfo]:
    """List DuckLake snapshots relevant to a tenant table in reverse chronological order."""
    valid_tenant = validate_tenant_id(tenant_id)
    valid_table = validate_lake_table(lake_table)
    s_raw = tenant_schema_name(valid_tenant)
    qualified_marker = f"{s_raw}.{valid_table}"

    with lake_connection(data_root=data_root, catalog_dsn=catalog_dsn) as con:
        rows = con.execute(
            "SELECT snapshot_id, snapshot_time, changes FROM ducklake_snapshots('lake') "
            "ORDER BY snapshot_id DESC"
        ).fetchall()

    snapshots: list[LakeSnapshotInfo] = []
    for snap_id, snap_time, changes in rows:
        sid = int(snap_id)
        if sid == 0:
            continue
        changes_dict = changes if isinstance(changes, dict) else {}
        changes_str = str(changes_dict)
        # Filter snapshots touching this table when markers exist
        if changes_dict:
            tables_touched = (
                changes_dict.get("tables_created", [])
                + changes_dict.get("tables_inserted_into", [])
                + changes_dict.get("tables_deleted_from", [])
                + changes_dict.get("tables_altered", [])
            )
            if (
                tables_touched
                and qualified_marker not in [str(x) for x in tables_touched]
                and valid_table not in [str(x) for x in tables_touched]
            ):
                continue
            if (
                not tables_touched
                and "schemas_created" in changes_dict
                and "inlined" not in changes_str
            ):
                continue

        if isinstance(snap_time, datetime):
            ts_iso = snap_time.astimezone(UTC).isoformat().replace("+00:00", "Z")
        else:
            ts_iso = str(snap_time)

        snapshots.append(
            LakeSnapshotInfo(
                snapshot_id=sid,
                committed_at=ts_iso,
                rows_added=0,
                rows_deleted=0,
            )
        )
    return snapshots


def drop_lake_table(
    tenant_id: str,
    lake_table: str,
    *,
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> bool:
    """Drop a tenant's DuckLake table if it exists."""
    valid_tenant = validate_tenant_id(tenant_id)
    valid_table = validate_lake_table(lake_table)
    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)

    with lake_connection(data_root=data_root, catalog_dsn=catalog_dsn) as con:
        if not _table_exists(con, s_raw, valid_table):
            return False
        con.execute(f"DROP TABLE IF EXISTS lake.{s_q}.{t_q}")
        return True


_ALLOWED_TABLE_FUNCTIONS: frozenset[str] = frozenset({"range", "generate_series", "unnest"})

_FORBIDDEN_EXACT_FUNCTIONS: frozenset[str] = frozenset(
    {
        "glob",
        "query",
        "query_table",
        "postgres_query",
        "getenv",
        "current_setting",
        "read_text",
        "read_blob",
        "load_extension",
        "sql_auto_complete",
        "postgres_attach",
        "sqlite_attach",
        "mysql_attach",
    }
)

_FORBIDDEN_FUNCTION_PREFIXES: tuple[str, ...] = (
    "read_csv",
    "read_parquet",
    "read_json",
    "read_ndjson",
    "ducklake_",
    "iceberg_",
    "delta_",
    "pg_",
    "duckdb_",
    "pragma_",
    "__internal",
)

_FORBIDDEN_AST_NODES: tuple[type[exp.Expr], ...] = (
    exp.DDL,
    exp.DML,
    exp.Command,
    exp.Pragma,
    exp.Set,
    exp.Copy,
    exp.Use,
    exp.LoadData,
    exp.Into,
    exp.Describe,
    exp.Show,
    exp.Summarize,
)

_DUCKDB_CLIENT_SQL_ERRORS: tuple[type[BaseException], ...] = (
    duckdb.ProgrammingError,
    duckdb.DataError,
    duckdb.PermissionException,
    duckdb.IntegrityError,
    duckdb.NotSupportedError,
)


def _extract_func_name(node: exp.Func | exp.Anonymous) -> str:
    if isinstance(node, exp.Anonymous):
        return str(node.name).strip().lower()
    return str(node.sql_name()).strip().lower()


def _is_forbidden_function_name(fn_name: str) -> bool:
    if not fn_name:
        return True
    if fn_name in _FORBIDDEN_EXACT_FUNCTIONS:
        return True
    if fn_name.endswith("_scan"):
        return True
    return fn_name.startswith(_FORBIDDEN_FUNCTION_PREFIXES)


def _collect_tables_with_lexical_ctes(
    node: exp.Expr,
    active_ctes: frozenset[str],
) -> list[tuple[exp.Table, frozenset[str]]]:
    """Walk AST tracking lexically in-scope CTE names at every exp.Table node."""
    collected: list[tuple[exp.Table, frozenset[str]]] = []
    local_ctes = set(active_ctes)

    with_clause = node.args.get("with_")
    if isinstance(with_clause, exp.With):
        is_recursive = bool(with_clause.args.get("recursive"))
        if is_recursive:
            for cte in with_clause.expressions:
                if isinstance(cte, exp.CTE) and cte.alias:
                    local_ctes.add(str(cte.alias).lower())
            for cte in with_clause.expressions:
                collected.extend(_collect_tables_with_lexical_ctes(cte, frozenset(local_ctes)))
        else:
            for cte in with_clause.expressions:
                collected.extend(_collect_tables_with_lexical_ctes(cte, frozenset(local_ctes)))
                if isinstance(cte, exp.CTE) and cte.alias:
                    local_ctes.add(str(cte.alias).lower())

    if isinstance(node, exp.Table):
        collected.append((node, frozenset(local_ctes)))

    current_scope = frozenset(local_ctes)
    for key, val in node.args.items():
        if key == "with_":
            continue
        if isinstance(val, exp.Expr):
            collected.extend(_collect_tables_with_lexical_ctes(val, current_scope))
        elif isinstance(val, list):
            for item in val:
                if isinstance(item, exp.Expr):
                    collected.extend(_collect_tables_with_lexical_ctes(item, current_scope))

    return collected


def _check_allowed_table_func(node: exp.Func | exp.Anonymous) -> None:
    fn_name = _extract_func_name(node)
    if fn_name not in _ALLOWED_TABLE_FUNCTIONS:
        raise SidecarError(
            400,
            "SQL_REJECTED",
            f"table function {fn_name!r} is not permitted",
        )


def _validate_materialize_sql(raw_sql: str, valid_tenant: str) -> str:
    """Validate derived view SQL AST via sqlglot (DuckDB dialect) before execution."""
    stripped = raw_sql.strip()
    if not stripped:
        raise SidecarError(400, "SQL_REJECTED", "derived SQL query must not be empty")

    try:
        statements = sqlglot.parse(
            stripped,
            read="duckdb",
            error_level=sqlglot.ErrorLevel.RAISE,
        )
    except Exception as exc:
        raise SidecarError(400, "SQL_REJECTED", f"invalid DuckDB SQL syntax: {exc}") from exc

    if len(statements) != 1 or statements[0] is None:
        raise SidecarError(
            400,
            "SQL_REJECTED",
            "derived SQL must contain exactly one read-only query statement",
        )

    stmt = statements[0]
    if not isinstance(stmt, exp.Query):
        raise SidecarError(
            400,
            "SQL_REJECTED",
            f"statement root {type(stmt).__name__} is not a read-only query",
        )

    for node in stmt.walk():
        if isinstance(node, exp.Subquery) and not isinstance(node.this, exp.Query):
            raise SidecarError(
                400,
                "SQL_REJECTED",
                "subquery must wrap a read-only query expression",
            )

        if isinstance(node, _FORBIDDEN_AST_NODES):
            raise SidecarError(
                400,
                "SQL_REJECTED",
                f"forbidden SQL construct: {type(node).__name__}",
            )

        if isinstance(node, (exp.From, exp.Join)):
            src = node.this
            if isinstance(src, (exp.Func, exp.Anonymous)):
                _check_allowed_table_func(src)
            elif isinstance(src, exp.Lateral):
                lat_inner = src.this
                if isinstance(lat_inner, (exp.Func, exp.Anonymous)):
                    _check_allowed_table_func(lat_inner)
                elif not isinstance(lat_inner, (exp.Subquery, exp.Table)):
                    raise SidecarError(400, "SQL_REJECTED", "unsupported LATERAL source")
            elif isinstance(src, exp.TableFromRows):
                for row_expr in src.expressions:
                    if isinstance(row_expr, (exp.Func, exp.Anonymous)):
                        _check_allowed_table_func(row_expr)
                    elif not isinstance(row_expr, exp.Table):
                        raise SidecarError(400, "SQL_REJECTED", "unsupported ROWS FROM source")
            elif not isinstance(src, (exp.Table, exp.Subquery, exp.Values)):
                raise SidecarError(
                    400,
                    "SQL_REJECTED",
                    f"unsupported table source construct: {type(src).__name__}",
                )

        if isinstance(node, exp.TableFromRows):
            for row_expr in node.expressions:
                if isinstance(row_expr, (exp.Func, exp.Anonymous)):
                    _check_allowed_table_func(row_expr)
                elif not isinstance(row_expr, exp.Table):
                    raise SidecarError(400, "SQL_REJECTED", "unsupported ROWS FROM expression")

        if isinstance(node, (exp.Func, exp.Anonymous)):
            fn_name = _extract_func_name(node)
            if _is_forbidden_function_name(fn_name):
                raise SidecarError(
                    400,
                    "SQL_REJECTED",
                    f"function {fn_name!r} is forbidden in derived queries",
                )

    # Check all exp.Table nodes with lexical CTE scope resolution
    expected_db = tenant_schema_name(valid_tenant)
    for table, active_ctes in _collect_tables_with_lexical_ctes(stmt, frozenset()):
        if table.args.get("rows_from"):
            if table.catalog or table.db or table.this is not None:
                raise SidecarError(400, "SQL_REJECTED", "qualified ROWS FROM is forbidden")
            continue

        if isinstance(table.this, (exp.Func, exp.Anonymous)):
            if table.catalog or table.db:
                raise SidecarError(
                    400,
                    "SQL_REJECTED",
                    "schema-qualified table functions are forbidden",
                )
            _check_allowed_table_func(table.this)
            continue

        tbl_name = str(table.name)
        if not isinstance(table.this, exp.Identifier) or not tbl_name:
            raise SidecarError(
                400,
                "SQL_REJECTED",
                f"invalid table reference: {table.sql(dialect='duckdb')}",
            )

        if not table.catalog and not table.db and tbl_name.lower() in active_ctes:
            continue

        if str(table.catalog).lower() != "lake" or str(table.db) != expected_db:
            raise SidecarError(
                400,
                "SQL_REJECTED",
                f"table reference {table.sql(dialect='duckdb')!r} outside lake.{expected_db}",
            )

        try:
            validate_lake_table(tbl_name)
        except SidecarError as exc:
            raise SidecarError(
                400,
                "SQL_REJECTED",
                f"invalid lake table identifier in SQL: {tbl_name!r}",
            ) from exc

    clean_sql = stripped[:-1].rstrip() if stripped.endswith(";") else stripped
    if not clean_sql or clean_sql.endswith(";"):
        raise SidecarError(400, "SQL_REJECTED", "invalid trailing semicolons in SQL")
    return clean_sql


_NUMERIC_WATERMARK_RE = re.compile(r"^-?\d+(?:\.\d+)?$")


def _format_watermark_literal(cursor_val: str, duckdb_type: str | None) -> str:
    """Format a validated cursor value into a safe DuckDB SQL literal matching column type."""
    cleaned = cursor_val.strip()
    if not cleaned:
        raise SidecarError(400, "INVALID_ARGUMENT", "cursor_from must not be empty")
    upper_t = (duckdb_type or "").upper()
    is_num_type = any(
        tok in upper_t for tok in ("INT", "DECIMAL", "NUMERIC", "FLOAT", "DOUBLE", "REAL")
    )
    if is_num_type or (duckdb_type is None and _NUMERIC_WATERMARK_RE.match(cleaned)):
        if not _NUMERIC_WATERMARK_RE.match(cleaned):
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"numeric cursor_from value is invalid: {cleaned!r}",
            )
        return cleaned
    escaped = "'" + cleaned.replace("'", "''") + "'"
    if "TIMESTAMP" in upper_t:
        target_t = "TIMESTAMPTZ" if "TZ" in upper_t else "TIMESTAMP"
        return f"CAST({escaped} AS {target_t})"
    if upper_t == "DATE":
        return f"CAST({escaped} AS DATE)"
    return escaped


def _substitute_watermark_macros(raw_sql: str, cursor_from: str | None) -> tuple[str, bool]:
    """Expand optional {{watermark}} / {{watermark_str}} macros safely prior to SQL validation."""
    used = False
    out = raw_sql
    if "{{watermark}}" in out:
        used = True
        lit = _format_watermark_literal(cursor_from, None) if cursor_from else "0"
        out = out.replace("{{watermark}}", lit)
    if "{{watermark_str}}" in out:
        used = True
        lit = _format_watermark_literal(cursor_from, "VARCHAR") if cursor_from else "''"
        out = out.replace("{{watermark_str}}", lit)
    return out, used


def materialize_derived_view(
    req: MaterializeRequest,
    *,
    timezone_str: str = "Asia/Shanghai",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> SyncResult:
    """Validate and materialize a DERIVED_VIEW (SNAPSHOT / APPEND / UPSERT) into DuckLake."""
    valid_tenant = validate_tenant_id(req.tenant_id)
    valid_table = validate_lake_table(req.lake_table)
    sync_mode = (req.sync_mode or "SNAPSHOT").upper()
    if sync_mode not in ("SNAPSHOT", "APPEND", "UPSERT"):
        raise SidecarError(400, "INVALID_ARGUMENT", f"unsupported sync_mode: {sync_mode!r}")

    cursor_col = req.cursor_column.strip() if req.cursor_column else None
    cursor_from = req.cursor_from.strip() if req.cursor_from else None
    pk_cols = [c.strip() for c in (req.primary_key or []) if c.strip()]

    expanded_sql, used_macro = _substitute_watermark_macros(req.sql, cursor_from)
    clean_sql = _validate_materialize_sql(expanded_sql, valid_tenant)

    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)
    full_tbl = f"lake.{s_q}.{t_q}"
    safe_bid = "'" + req.batch_id.replace("'", "''") + "'"

    with lake_connection(
        data_root=data_root,
        catalog_dsn=catalog_dsn,
        lake_only_dirs=True,
    ) as con:
        con.execute(f"CREATE SCHEMA IF NOT EXISTS lake.{s_q}")
        exists = _table_exists(con, s_raw, valid_table)
        existing_cols: list[tuple[str, str]] = (
            _get_existing_lake_columns(con, s_raw, valid_table) if exists else []
        )
        existing_type_map = {c_name: c_type for c_name, c_type in existing_cols}
        prev_profiles: list[ColumnProfile] = [
            ColumnProfile(
                name=c_name,
                ordinal=idx,
                data_type=duckdb_type_to_datatype(c_type),
                nullable=True,
            )
            for idx, (c_name, c_type) in enumerate(existing_cols)
            if not c_name.startswith("_ax_")
        ]

        # When incremental mode is active on an existing table and caller did not embed
        # an explicit {{watermark}} macro, wrap the query with a pushdown watermark predicate.
        exec_sql = clean_sql
        if (
            sync_mode in ("APPEND", "UPSERT")
            and exists
            and cursor_col
            and cursor_from
            and not used_macro
        ):
            cursor_type = existing_type_map.get(cursor_col)
            wm_lit = _format_watermark_literal(cursor_from, cursor_type)
            q_cur = quote_lake_col(cursor_col)
            exec_sql = f"SELECT * FROM ({clean_sql}) AS _ax_inc_src WHERE {q_cur} > {wm_lit}"

        batch_rows = 0
        rows_deleted = 0
        new_cursor_to = cursor_from
        try:
            try:
                con.execute(f"CREATE TEMP TABLE _ax_mat_tmp AS ({exec_sql})")
            except _DUCKDB_CLIENT_SQL_ERRORS as exc:
                msg = str(exc).splitlines()[0] if str(exc) else "derived SQL execution failed"
                raise SidecarError(400, "SQL_REJECTED", msg) from exc

            desc_rows = con.execute("DESCRIBE _ax_mat_tmp").fetchall()
            user_col_defs: list[tuple[str, str]] = [
                (str(r[0]), str(r[1])) for r in desc_rows if not str(r[0]).startswith("_ax_")
            ]
            if not user_col_defs:
                raise SidecarError(
                    400,
                    "SQL_REJECTED",
                    "derived query must produce at least one user column",
                )
            user_col_names = {c_name for c_name, _ in user_col_defs}

            if cursor_col and cursor_col not in user_col_names:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"cursor_column {cursor_col!r} not present in derived query output",
                )
            for pk in pk_cols:
                if pk not in user_col_names:
                    raise SidecarError(
                        400,
                        "INVALID_ARGUMENT",
                        f"primary_key column {pk!r} not present in derived query output",
                    )

            batch_cnt_row = con.execute("SELECT count(*) FROM _ax_mat_tmp").fetchone()
            batch_rows = int(batch_cnt_row[0]) if batch_cnt_row else 0

            if cursor_col and batch_rows > 0:
                q_cur = quote_lake_col(cursor_col)
                wm_row = con.execute(
                    f"SELECT CAST(MAX({q_cur}) AS VARCHAR) FROM _ax_mat_tmp"
                ).fetchone()
                if wm_row and wm_row[0] is not None:
                    new_cursor_to = str(wm_row[0])

            user_select_exprs: list[str] = []
            for c_name, c_type in user_col_defs:
                q_c = quote_lake_col(c_name)
                if c_type.strip().upper() in {'"NULL"', "NULL", "SQLNULL"}:
                    user_select_exprs.append(f"CAST({q_c} AS VARCHAR) AS {q_c}")
                else:
                    user_select_exprs.append(q_c)
            user_cols_sql = ", ".join(user_select_exprs)

            if sync_mode == "SNAPSHOT" or not exists:
                con.execute("BEGIN")
                try:
                    if exists:
                        con.execute(f"DROP TABLE {full_tbl}")
                    con.execute(
                        f"CREATE TABLE {full_tbl} AS "
                        f"SELECT {user_cols_sql}, "
                        f'{safe_bid}::VARCHAR AS "_ax_batch_id", '
                        f'now()::TIMESTAMPTZ AS "_ax_synced_at" '
                        f"FROM _ax_mat_tmp"
                    )
                    con.execute("COMMIT")
                except Exception:
                    try:
                        con.execute("ROLLBACK")
                    except Exception:
                        pass
                    raise
            elif batch_rows > 0:
                existing_user_names = [
                    c_name for c_name, _ in existing_cols if not c_name.startswith("_ax_")
                ]
                if [c for c, _ in user_col_defs] != existing_user_names:
                    raise SidecarError(
                        422,
                        "SCHEMA_DRIFT_BLOCKED",
                        "incremental derived view output columns changed; run a SNAPSHOT rebuild",
                    )
                insert_cols_sql = ", ".join(
                    [quote_lake_col(c) for c in existing_user_names]
                    + ['"_ax_batch_id"', '"_ax_synced_at"']
                )
                con.execute("BEGIN")
                try:
                    if sync_mode == "UPSERT":
                        merge_keys = pk_cols or ([cursor_col] if cursor_col else [])
                        if not merge_keys:
                            raise SidecarError(
                                400,
                                "INVALID_ARGUMENT",
                                "UPSERT derived view requires primary_key or cursor_column",
                            )
                        cond = " AND ".join(
                            f"_t.{quote_lake_col(k)} IS NOT DISTINCT FROM _s.{quote_lake_col(k)}"
                            for k in merge_keys
                        )
                        del_cnt_row = con.execute(
                            f"SELECT count(*) FROM {full_tbl} AS _t "
                            f"WHERE EXISTS (SELECT 1 FROM _ax_mat_tmp AS _s WHERE {cond})"
                        ).fetchone()
                        rows_deleted = int(del_cnt_row[0]) if del_cnt_row else 0
                        if rows_deleted > 0:
                            con.execute(
                                f"DELETE FROM {full_tbl} AS _t "
                                f"WHERE EXISTS (SELECT 1 FROM _ax_mat_tmp AS _s WHERE {cond})"
                            )
                    con.execute(
                        f"INSERT INTO {full_tbl} ({insert_cols_sql}) "
                        f"SELECT {user_cols_sql}, "
                        f'{safe_bid}::VARCHAR AS "_ax_batch_id", '
                        f'now()::TIMESTAMPTZ AS "_ax_synced_at" '
                        f"FROM _ax_mat_tmp"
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
                con.execute("DROP TABLE IF EXISTS _ax_mat_tmp")
            except Exception:
                pass

        snap_id = _current_snapshot_id(con)
        total_cnt_row = con.execute(f"SELECT count(*) FROM {full_tbl}").fetchone()
        total_rows = int(total_cnt_row[0]) if total_cnt_row else 0

        committed_cols = [
            (c_name, c_type)
            for c_name, c_type in _get_existing_lake_columns(con, s_raw, valid_table)
            if not c_name.startswith("_ax_")
        ]
        type_map: dict[str, DataType] = {
            c_name: duckdb_type_to_datatype(c_type) for c_name, c_type in committed_cols
        }
        sel_user = ", ".join(quote_lake_col(c_name) for c_name, _ in committed_cols)
        committed_arrow = (
            con.cursor().sql(f"SELECT {sel_user} FROM {full_tbl} LIMIT 100000").to_arrow_table()
        )
        committed_pl = pl.from_arrow(committed_arrow)
        assert isinstance(committed_pl, pl.DataFrame)
        final_profiles = profile_polars_df(
            committed_pl,
            timezone_str=timezone_str,
            type_overrides=type_map,
        )
        schema_change, _ = evaluate_schema_evolution(prev_profiles, final_profiles, "EVOLVE")

        return SyncResult(
            dataset_id=req.dataset_id,
            rows_read=batch_rows,
            rows_written=batch_rows,
            rows_deleted=rows_deleted,
            total_rows=total_rows,
            cursor_to=new_cursor_to,
            stream_offsets={},
            snapshot_id=snap_id,
            schema=final_profiles,
            schema_change=schema_change,
            quality=QualityReport(),
        )


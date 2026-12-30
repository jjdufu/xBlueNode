from __future__ import annotations

import math
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Literal

import duckdb
import orjson
import polars as pl

from lake.catalog import (
    lake_connection,
    quote_lake_col,
    quote_lake_table,
    tenant_schema,
    tenant_schema_name,
)
from schemas import (
    DecomposeEntitySuggestion,
    DecomposeLinkSuggestion,
    DecomposePreviewRequest,
    DecomposePreviewResponse,
)
from security import SidecarError, validate_lake_table, validate_tenant_id

_NON_ENTITY_PREFIXES: frozenset[str] = frozenset(
    {
        "is",
        "has",
        "can",
        "should",
        "num",
        "cnt",
        "count",
        "total",
        "sum",
        "avg",
        "min",
        "max",
        "pct",
        "rate",
        "ratio",
        "raw",
        "ext",
        "meta",
        "sys",
        "tmp",
        "geo",
        "lat",
        "lng",
        "lon",
        "created",
        "updated",
        "modified",
        "deleted",
        "valid",
        "effective",
        "expired",
        "start",
        "end",
    }
)

_KEY_SUFFIXES: tuple[str, ...] = (
    "_id",
    "_code",
    "_key",
    "_no",
    "_sku",
    "_uid",
    "_uuid",
    "_num",
    "_pk",
)

_EVENT_NOUNS: frozenset[str] = frozenset(
    {
        "order",
        "orders",
        "event",
        "events",
        "tx",
        "transaction",
        "transactions",
        "shipment",
        "shipments",
        "log",
        "logs",
        "ticket",
        "tickets",
        "invoice",
        "invoices",
        "delivery",
        "deliveries",
        "trade",
        "trades",
        "visit",
        "visits",
        "telemetry",
        "dispatch",
        "line",
        "item",
    }
)

_GEOM_EPS_SQ = 1e-24


@dataclass
class _EntityCandidate:
    entity_name: str
    key_column: str
    distinct_keys: int
    prefix_columns: list[str]
    tier: Literal["STATIC_FACT", "EVENT_DYNAMIC"] = "STATIC_FACT"
    member_columns: list[str] = field(default_factory=list)
    purities: list[float] = field(default_factory=list)


def _table_exists_in_lake(
    con: duckdb.DuckDBPyConnection, schema_name: str, table_name: str
) -> bool:
    row = con.execute(
        "SELECT 1 FROM information_schema.tables "
        "WHERE table_catalog = 'lake' AND table_schema = ? AND table_name = ? LIMIT 1",
        [schema_name, table_name],
    ).fetchone()
    return row is not None


def _get_user_columns(
    con: duckdb.DuckDBPyConnection, schema_name: str, table_name: str
) -> list[str]:
    rows = con.execute(
        "SELECT column_name FROM information_schema.columns "
        "WHERE table_catalog = 'lake' AND table_schema = ? AND table_name = ? "
        "ORDER BY ordinal_position",
        [schema_name, table_name],
    ).fetchall()
    return [str(r[0]) for r in rows if not str(r[0]).startswith("_ax_")]


def compute_functional_purity(
    df: pl.DataFrame, key_col: str, target_col: str
) -> tuple[float, float]:
    """Compute (COUNT(DISTINCT key) / COUNT(DISTINCT (key, col)), non_null_co_occurrence)."""
    if key_col == target_col:
        return 1.0, 1.0
    sub = df.filter(pl.col(key_col).is_not_null())
    if sub.height == 0:
        return 0.0, 0.0
    dk = int(sub[key_col].n_unique())
    if dk <= 0:
        return 0.0, 0.0
    non_null_target = int(sub[target_col].is_not_null().sum())
    co_occ = float(non_null_target) / float(sub.height)
    dk_pair = int(sub.select([key_col, target_col]).n_unique())
    purity = min(float(dk) / float(max(dk_pair, 1)), 1.0)
    return purity, co_occ


def _pick_prefix_key_column(
    df: pl.DataFrame,
    prefix: str,
    group_cols: list[str],
    purity_threshold: float,
) -> str | None:
    lower_map = {c.lower(): c for c in group_cols}
    for suf in _KEY_SUFFIXES:
        exact_cand = f"{prefix}{suf}"
        if exact_cand in lower_map:
            col = lower_map[exact_cand]
            if int(df[col].drop_nulls().n_unique()) >= 1:
                return col

    for c in group_cols:
        cl = c.lower()
        if any(cl.endswith(suf) for suf in _KEY_SUFFIXES):
            if int(df[c].drop_nulls().n_unique()) >= 1:
                return c

    if len(group_cols) < 3:
        return None

    best_col: str | None = None
    best_dk = -1
    for cand in group_cols:
        dt = df.schema[cand]
        if dt.is_float():
            continue
        non_null = df[cand].drop_nulls()
        dk = int(non_null.n_unique())
        if dk < 2:
            continue
        others = [o for o in group_cols if o != cand]
        if all(
            compute_functional_purity(df, cand, o)[0] >= purity_threshold for o in others
        ):
            if dk > best_dk:
                best_dk = dk
                best_col = cand
    return best_col


def _singularize_table_stem(name: str) -> str:
    low = name.strip().lower()
    if low.endswith("_wide"):
        low = low[:-5]
    if low.endswith("ies") and len(low) > 4:
        return low[:-3] + "y"
    if low.endswith("s") and not low.endswith("ss") and len(low) > 3:
        return low[:-1]
    return low or "record"


def preview_wide_table_decomposition(
    req: DecomposePreviewRequest,
    *,
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> DecomposePreviewResponse:
    """Analyze wide DuckLake table prefix clusters & functional dependencies into 3NF entities."""
    valid_tenant = validate_tenant_id(req.tenant_id)
    valid_table = validate_lake_table(req.lake_table)
    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)
    full_tbl = f"lake.{s_q}.{t_q}"
    capped_sample = min(max(int(req.sample_rows), 10), 20_000)

    with lake_connection(
        data_root=data_root, catalog_dsn=catalog_dsn, lake_only_dirs=True
    ) as con:
        if not _table_exists_in_lake(con, s_raw, valid_table):
            raise SidecarError(
                404, "DATASET_NOT_FOUND", f"lake table {valid_table!r} not found"
            )
        user_cols = _get_user_columns(con, s_raw, valid_table)
        total_columns = len(user_cols)
        if total_columns == 0:
            return DecomposePreviewResponse(
                lake_table=valid_table,
                sampled_rows=0,
                total_columns=0,
                suggested_entities=[],
                suggested_links=[],
            )
        proj_sql = ", ".join(quote_lake_col(c) for c in user_cols)
        sample_arrow = (
            con.cursor()
            .sql(f"SELECT {proj_sql} FROM {full_tbl} LIMIT {capped_sample}")
            .to_arrow_table()
        )

    df = pl.from_arrow(sample_arrow)
    assert isinstance(df, pl.DataFrame)
    sampled_rows = df.height
    if sampled_rows == 0:
        return DecomposePreviewResponse(
            lake_table=valid_table,
            sampled_rows=0,
            total_columns=total_columns,
            suggested_entities=[],
            suggested_links=[],
        )

    prefix_groups: dict[str, list[str]] = {}
    unprefixed_cols: list[str] = []
    for col in user_cols:
        if "_" in col:
            raw_prefix, _rest = col.split("_", 1)
            p = raw_prefix.strip().lower()
            if len(p) >= 2 and p not in _NON_ENTITY_PREFIXES:
                prefix_groups.setdefault(p, []).append(col)
                continue
        unprefixed_cols.append(col)

    candidates: list[_EntityCandidate] = []
    claimed_keys: set[str] = set()

    for prefix, g_cols in prefix_groups.items():
        if len(g_cols) < 2:
            unprefixed_cols.extend(g_cols)
            continue
        key_col = _pick_prefix_key_column(df, prefix, g_cols, req.purity_threshold)
        if key_col is None:
            unprefixed_cols.extend(g_cols)
            continue
        dk = int(df[key_col].drop_nulls().n_unique())
        if dk <= 0:
            unprefixed_cols.extend(g_cols)
            continue
        claimed_keys.add(key_col)
        candidates.append(
            _EntityCandidate(
                entity_name=prefix,
                key_column=key_col,
                distinct_keys=dk,
                prefix_columns=list(g_cols),
            )
        )

    # Check if an unprefixed row-grain primary key exists when no prefixed candidate hits row grain
    max_prefixed_dk = max((c.distinct_keys for c in candidates), default=0)
    if max_prefixed_dk < int(sampled_rows * 0.8):
        for cand_pk in ("id", "record_id", "row_id", "event_id", "tx_id"):
            matching = [
                c for c in user_cols if c.lower() == cand_pk and c not in claimed_keys
            ]
            if matching:
                pk_col = matching[0]
                pk_dk = int(df[pk_col].drop_nulls().n_unique())
                if pk_dk > max_prefixed_dk and pk_dk >= int(sampled_rows * 0.5):
                    stem = _singularize_table_stem(valid_table)
                    existing_names = {c.entity_name for c in candidates}
                    ent_name = stem if stem not in existing_names else f"{stem}_event"
                    claimed_keys.add(pk_col)
                    candidates.append(
                        _EntityCandidate(
                            entity_name=ent_name,
                            key_column=pk_col,
                            distinct_keys=pk_dk,
                            prefix_columns=[pk_col],
                        )
                    )
                    break

    if not candidates:
        return DecomposePreviewResponse(
            lake_table=valid_table,
            sampled_rows=sampled_rows,
            total_columns=total_columns,
            suggested_entities=[],
            suggested_links=[],
        )

    max_dk = max(c.distinct_keys for c in candidates)
    min_dk = min(c.distinct_keys for c in candidates)

    for cand in candidates:
        if len(candidates) == 1:
            is_ev = cand.entity_name in _EVENT_NOUNS or cand.distinct_keys >= int(
                sampled_rows * 0.8
            )
            cand.tier = "EVENT_DYNAMIC" if is_ev else "STATIC_FACT"
        elif cand.distinct_keys == max_dk and (
            max_dk > min_dk
            or cand.entity_name in _EVENT_NOUNS
            or cand.distinct_keys >= int(sampled_rows * 0.5)
        ):
            cand.tier = "EVENT_DYNAMIC"
        elif cand.entity_name in _EVENT_NOUNS and cand.distinct_keys >= int(sampled_rows * 0.5):
            cand.tier = "EVENT_DYNAMIC"
        else:
            cand.tier = "STATIC_FACT"

    # Ensure at least one EVENT_DYNAMIC grain entity if any entity has event semantics or max_dk
    if not any(c.tier == "EVENT_DYNAMIC" for c in candidates) and len(candidates) >= 2:
        top = max(candidates, key=lambda c: (c.distinct_keys, c.entity_name in _EVENT_NOUNS))
        top.tier = "EVENT_DYNAMIC"

    # 1) Assign same-prefix functionally dependent columns
    assigned_cols: set[str] = set(claimed_keys)
    for cand in candidates:
        cand.member_columns.append(cand.key_column)
        for col in cand.prefix_columns:
            if col == cand.key_column or col in claimed_keys:
                continue
            purity, _co_occ = compute_functional_purity(df, cand.key_column, col)
            if purity >= req.purity_threshold:
                cand.member_columns.append(col)
                cand.purities.append(purity)
                assigned_cols.add(col)

    # 2) Assign remaining non-prefixed columns (preferring grain EVENT_DYNAMIC entity)
    event_cands = sorted(
        [c for c in candidates if c.tier == "EVENT_DYNAMIC"],
        key=lambda c: (-c.distinct_keys, c.entity_name),
    )
    static_cands = sorted(
        [c for c in candidates if c.tier == "STATIC_FACT"],
        key=lambda c: (c.distinct_keys, c.entity_name),
    )

    for col in user_cols:
        if col in assigned_cols:
            continue
        placed = False
        for ev_c in event_cands:
            purity, co_occ = compute_functional_purity(df, ev_c.key_column, col)
            all_null = df[col].null_count() == sampled_rows
            if purity >= req.purity_threshold and (co_occ > 0.0 or all_null):
                ev_c.member_columns.append(col)
                ev_c.purities.append(purity)
                assigned_cols.add(col)
                placed = True
                break
        if not placed:
            col_distinct = int(df[col].drop_nulls().n_unique())
            if col_distinct >= 2:
                for st_c in static_cands:
                    purity, co_occ = compute_functional_purity(df, st_c.key_column, col)
                    if purity >= req.purity_threshold and co_occ > 0.5:
                        st_c.member_columns.append(col)
                        st_c.purities.append(purity)
                        assigned_cols.add(col)
                        break

    # 3) Detect foreign-key functional dependencies between entities and apply transitive reduction
    by_name = {c.entity_name: c for c in candidates}

    def _entity_rank(c: _EntityCandidate) -> tuple[int, int, str]:
        return (1 if c.tier == "EVENT_DYNAMIC" else 0, c.distinct_keys, c.entity_name)

    raw_edges: set[tuple[str, str]] = set()
    for src in candidates:
        for dst in candidates:
            if src.entity_name == dst.entity_name:
                continue
            if _entity_rank(src) <= _entity_rank(dst):
                continue
            if src.distinct_keys < dst.distinct_keys:
                continue
            fk_purity, fk_co_occ = compute_functional_purity(
                df, src.key_column, dst.key_column
            )
            if fk_purity >= req.purity_threshold and fk_co_occ > 0.0:
                raw_edges.add((src.entity_name, dst.entity_name))

    reduced_edges: list[tuple[str, str]] = []
    for src_name, dst_name in sorted(raw_edges):
        has_mid = any(
            mid != src_name
            and mid != dst_name
            and (src_name, mid) in raw_edges
            and (mid, dst_name) in raw_edges
            for mid in by_name
        )
        if not has_mid:
            reduced_edges.append((src_name, dst_name))

    suggested_links: list[DecomposeLinkSuggestion] = []
    for src_name, dst_name in reduced_edges:
        src_ent = by_name[src_name]
        dst_ent = by_name[dst_name]
        if dst_ent.key_column not in src_ent.member_columns:
            src_ent.member_columns.append(dst_ent.key_column)
            fk_p, _ = compute_functional_purity(df, src_ent.key_column, dst_ent.key_column)
            src_ent.purities.append(fk_p)
        suggested_links.append(
            DecomposeLinkSuggestion(
                link_name=f"{src_ent.entity_name}_{dst_ent.entity_name}",
                src_entity=src_ent.entity_name,
                dst_entity=dst_ent.entity_name,
                src_key_column=src_ent.key_column,
                fk_column=dst_ent.key_column,
            )
        )

    # Order entities deterministically: EVENT_DYNAMIC first, then STATIC_FACT sorted by name
    ordered_cands = sorted(
        candidates,
        key=lambda c: (0 if c.tier == "EVENT_DYNAMIC" else 1, c.entity_name),
    )

    col_order_index = {c: idx for idx, c in enumerate(user_cols)}
    suggested_entities: list[DecomposeEntitySuggestion] = []
    for cand in ordered_cands:
        rest_cols = sorted(
            [c for c in cand.member_columns if c != cand.key_column],
            key=lambda c: col_order_index.get(c, 999_999),
        )
        ordered_cols = [cand.key_column, *rest_cols]
        cols_sql = ", ".join(quote_lake_col(c) for c in ordered_cols)
        q_key = quote_lake_col(cand.key_column)
        derived_sql = f"SELECT DISTINCT {cols_sql} FROM {full_tbl} WHERE {q_key} IS NOT NULL"
        min_purity = round(min(cand.purities), 6) if cand.purities else 1.0
        suggested_entities.append(
            DecomposeEntitySuggestion(
                entity_name=cand.entity_name,
                key_column=cand.key_column,
                tier=cand.tier,
                columns=ordered_cols,
                distinct_keys=cand.distinct_keys,
                functional_purity=min(max(min_purity, 0.0), 1.0),
                derived_sql=derived_sql,
            )
        )

    return DecomposePreviewResponse(
        lake_table=valid_table,
        sampled_rows=sampled_rows,
        total_columns=total_columns,
        suggested_entities=suggested_entities,
        suggested_links=suggested_links,
    )


def _to_finite_wgs84(raw_lng: Any, raw_lat: Any) -> list[float] | None:
    if raw_lng is None or raw_lat is None:
        return None
    try:
        lng = float(raw_lng)
        lat = float(raw_lat)
    except (TypeError, ValueError):
        return None
    if not (math.isfinite(lng) and math.isfinite(lat)):
        return None
    if not (-180.0 <= lng <= 180.0 and -90.0 <= lat <= 90.0):
        return None
    return [lng, lat]


def synthesize_geo_line_merge(
    raw_df: pl.DataFrame,
    geo_cfg: dict[str, Any],
    *,
    existing_points_df: pl.DataFrame | None = None,
) -> pl.DataFrame:
    """Sort points per entity_key by ts_column and synthesize GeoJSON LineString geo_shape."""
    entity_key = str(geo_cfg.get("entity_key") or "").strip()
    ts_column = str(geo_cfg.get("ts_column") or "").strip()
    lng_column = str(geo_cfg.get("lng_column") or "").strip()
    lat_column = str(geo_cfg.get("lat_column") or "").strip()
    target_col = (
        str(geo_cfg.get("target_column") or geo_cfg.get("output_column") or "geo_shape").strip()
        or "geo_shape"
    )

    if not (entity_key and ts_column and lng_column and lat_column):
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "geo_line_merge requires 'entity_key', 'ts_column', 'lng_column', and 'lat_column'",
        )

    if raw_df.height == 0:
        return raw_df

    req_cols = (entity_key, ts_column, lng_column, lat_column)
    missing = [c for c in req_cols if c not in raw_df.columns]
    if missing:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"geo_line_merge columns missing from ingested records: {missing}",
        )

    sorted_df = raw_df.sort([entity_key, ts_column], nulls_last=True)

    point_frames: list[pl.DataFrame] = []
    if (
        existing_points_df is not None
        and existing_points_df.height > 0
        and all(c in existing_points_df.columns for c in req_cols)
    ):
        point_frames.append(
            existing_points_df.select(
                [
                    pl.col(entity_key).cast(pl.String).alias("_ek"),
                    pl.col(ts_column).cast(pl.String).alias("_ts"),
                    pl.col(lng_column).cast(pl.Float64, strict=False).alias("_lng"),
                    pl.col(lat_column).cast(pl.Float64, strict=False).alias("_lat"),
                ]
            )
        )

    point_frames.append(
        sorted_df.select(
            [
                pl.col(entity_key).cast(pl.String).alias("_ek"),
                pl.col(ts_column).cast(pl.String).alias("_ts"),
                pl.col(lng_column).cast(pl.Float64, strict=False).alias("_lng"),
                pl.col(lat_column).cast(pl.Float64, strict=False).alias("_lat"),
            ]
        )
    )

    combined_pts = pl.concat(point_frames, how="vertical")
    if len(point_frames) > 1:
        # Sort combined history + incoming batch chronologically per entity
        combined_pts = combined_pts.sort(["_ek", "_ts"], nulls_last=True)

    coords_by_entity: dict[str, list[list[float]]] = {}
    for ek_val, _ts_val, lng_val, lat_val in combined_pts.iter_rows():
        if ek_val is None:
            continue
        ek_str = str(ek_val)
        pt = _to_finite_wgs84(lng_val, lat_val)
        if pt is None:
            continue
        seq = coords_by_entity.setdefault(ek_str, [])
        if seq:
            prev = seq[-1]
            dist_sq = (pt[0] - prev[0]) ** 2 + (pt[1] - prev[1]) ** 2
            if dist_sq <= _GEOM_EPS_SQ:
                continue
        seq.append(pt)

    geojson_by_entity: dict[str, str | None] = {}
    for ek_str, coords in coords_by_entity.items():
        if len(coords) >= 2:
            geojson_by_entity[ek_str] = orjson.dumps(
                {"type": "LineString", "coordinates": coords}
            ).decode("utf-8")
        elif len(coords) == 1:
            geojson_by_entity[ek_str] = orjson.dumps(
                {"type": "Point", "coordinates": coords[0]}
            ).decode("utf-8")
        else:
            geojson_by_entity[ek_str] = None

    ek_series = sorted_df[entity_key].cast(pl.String).to_list()
    shape_values: list[str | None] = [
        None if k is None else geojson_by_entity.get(str(k)) for k in ek_series
    ]
    out_df = sorted_df.with_columns(
        pl.Series(name=target_col, values=shape_values, dtype=pl.String)
    )

    if bool(geo_cfg.get("collapse_by_entity", False)):
        out_df = out_df.unique(subset=[entity_key], keep="last", maintain_order=True)
    return out_df

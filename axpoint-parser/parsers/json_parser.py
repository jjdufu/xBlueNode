from __future__ import annotations

import io
import tempfile
from collections import deque
from collections.abc import Iterable, Sequence
from dataclasses import dataclass, field
from decimal import Decimal
from pathlib import Path
from typing import Any

import duckdb
import ijson
import orjson
import polars as pl
import pyarrow as pa
import pyarrow.parquet as pq
from genson import SchemaBuilder

from parsers.base import ParseContext, ParseResult
from parsers.blocks import (
    normalize_column_names,
    normalize_table_name,
    render_markdown_table,
)
from parsers.profiler import profile_polars_df
from parsers.staging import write_rows_to_staging
from schemas import ExtractedTable
from security import SidecarError

_STREAM_THRESHOLD_BYTES = 32 * 1024 * 1024
_STREAM_BATCH_ROWS = 100_000
_MAX_FLATTEN_DEPTH = 6
_MAX_SPLIT_GROUPS = 32
_DISCRIMINATOR_CANDIDATES: tuple[str, ...] = (
    "api_code",
    "event_type",
    "msg_type",
    "log_type",
    "interface_code",
    "action",
    "type",
    "kind",
    "topic",
    "event_name",
)


def _try_parse_nested_json_str(val: str) -> dict[str, Any] | list[Any] | None:
    """Parse a JSON-encoded object or array stored inside a string field."""
    stripped = val.strip()
    if len(stripped) < 2:
        return None
    if not (
        (stripped[0] == "{" and stripped[-1] == "}")
        or (stripped[0] == "[" and stripped[-1] == "]")
    ):
        return None
    try:
        parsed = orjson.loads(stripped)
    except orjson.JSONDecodeError:
        return None
    if isinstance(parsed, (dict, list)):
        return parsed
    return None


def _extract_split_key(rec: dict[str, Any], field_path: str) -> str | None:
    """Extract a scalar grouping key by dotted path from a JSON record."""
    cur: Any = rec
    for seg in field_path.split("."):
        if not isinstance(cur, dict):
            return None
        cur = cur.get(seg)
    if cur is None or isinstance(cur, (dict, list)):
        return None
    val = str(cur).strip()
    return val if val else None


def _record_schema_keys(rec: dict[str, Any], parse_nested_json: bool) -> set[str]:
    """Collect effective leaf key paths (up to depth 3) to estimate schema heterogeneity."""
    keys: set[str] = set()

    def _walk(obj: dict[str, Any], prefix: str, depth: int) -> None:
        for k, v in obj.items():
            full = f"{prefix}.{k}" if prefix else str(k)
            if isinstance(v, dict) and depth < 3:
                if v:
                    _walk(v, full, depth + 1)
                else:
                    keys.add(full)
            elif isinstance(v, str) and parse_nested_json and depth < 3:
                nested = _try_parse_nested_json_str(v)
                if isinstance(nested, dict) and nested:
                    _walk(nested, full, depth + 1)
                else:
                    keys.add(full)
            else:
                keys.add(full)

    _walk(rec, "", 1)
    return keys


def _resolve_split_field(
    records: Sequence[dict[str, Any]],
    requested: str,
    *,
    parse_nested_json: bool,
) -> str | None:
    """Resolve explicit or AUTO discriminator field for heterogeneous JSON log demuxing."""
    req = requested.strip()
    if not req or req.upper() in {"OFF", "NONE", "FALSE"}:
        return None
    if req.upper() != "AUTO":
        return req

    if len(records) < 4:
        return None

    sample = records[:500]
    n_sample = len(sample)
    all_top_keys: list[str] = []
    seen_top: set[str] = set()
    for rec in sample[:50]:
        for k in rec:
            if k not in seen_top:
                seen_top.add(k)
                all_top_keys.append(k)

    ordered_keys = [k for k in _DISCRIMINATOR_CANDIDATES if k in seen_top] + [
        k for k in all_top_keys if k not in _DISCRIMINATOR_CANDIDATES
    ]

    schema_sample = sample[:200]
    row_key_sets = [_record_schema_keys(r, parse_nested_json) for r in schema_sample]
    union_keys: set[str] = set()
    for ks in row_key_sets:
        union_keys.update(ks)
    if len(union_keys) < 8:
        return None

    for key in ordered_keys:
        vals: list[str] = []
        valid_len = True
        for rec in sample:
            v = rec.get(key)
            if v is None or isinstance(v, (dict, list, bool)):
                continue
            s = str(v).strip()
            if not s:
                continue
            if len(s) > 64:
                valid_len = False
                break
            vals.append(s)
        if not valid_len or len(vals) / n_sample < 0.90:
            continue
        distinct = set(vals)
        if not (2 <= len(distinct) <= _MAX_SPLIT_GROUPS):
            continue

        group_unions: dict[str, set[str]] = {}
        for rec, ks in zip(schema_sample, row_key_sets, strict=True):
            gv = _extract_split_key(rec, key)
            if gv is not None:
                group_unions.setdefault(gv, set()).update(ks)
        if len(group_unions) < 2:
            continue
        avg_group_cols = sum(len(s) for s in group_unions.values()) / len(group_unions)
        if avg_group_cols / len(union_keys) <= 0.72:
            return key

    return None


@dataclass
class FlattenedJsonTables:
    """Result of flattening semi-structured JSON records with child-array explosion."""

    main_columns: list[str]
    main_rows: list[list[Any]]
    child_tables: dict[str, tuple[list[str], list[list[Any]]]] = field(default_factory=dict)
    depth_limit_hit: bool = False


def _json_default(obj: Any) -> Any:
    if isinstance(obj, Decimal):
        return float(obj)
    return str(obj)


def locate_record_array(root: Any) -> tuple[list[dict[str, Any]], str]:
    """Locate record collection inside parsed JSON per Step 01 §01.9 (BFS)."""
    if isinstance(root, list):
        records = [item if isinstance(item, dict) else {"value": item} for item in root]
        return records, "$"

    if isinstance(root, dict):
        queue: deque[tuple[str, Any]] = deque([("$", root)])
        while queue:
            cur_path, node = queue.popleft()
            if isinstance(node, dict):
                for k, v in node.items():
                    child_path = f"{cur_path}.{k}"
                    if (
                        isinstance(v, list)
                        and len(v) >= 2
                        and all(isinstance(el, dict) for el in v)
                    ):
                        return list(v), child_path
                    if isinstance(v, (dict, list)):
                        queue.append((child_path, v))
            elif isinstance(node, list):
                for idx, el in enumerate(node):
                    if isinstance(el, (dict, list)):
                        queue.append((f"{cur_path}[{idx}]", el))
        return [root], "$"

    return [{"value": root}], "$"


def flatten_json_records(
    records: Sequence[dict[str, Any]],
    *,
    json_explode: str = "AUTO",
    max_depth: int = _MAX_FLATTEN_DEPTH,
    parse_nested_json: bool = False,
) -> FlattenedJsonTables:
    """Flatten nested objects with '.' up to depth 6 and handle array fields per json_explode."""
    mode = json_explode.upper()
    if mode not in {"AUTO", "NONE", "ALL"}:
        mode = "AUTO"

    depth_hit = False
    main_dicts: list[dict[str, Any]] = []
    main_col_order: list[str] = []
    child_dicts: dict[str, list[dict[str, Any]]] = {}
    child_col_orders: dict[str, list[str]] = {}

    def _register_col(order: list[str], key: str) -> None:
        if key not in order:
            order.append(key)

    def _flatten_obj(
        obj: dict[str, Any],
        prefix: str,
        depth: int,
        out: dict[str, Any],
        col_order: list[str],
        parent_row_idx: int | None,
    ) -> list[tuple[str, list[dict[str, Any]]]]:
        nonlocal depth_hit
        cartesian_arrays: list[tuple[str, list[dict[str, Any]]]] = []

        for k, raw_v in obj.items():
            full_key = f"{prefix}.{k}" if prefix else str(k)
            v: Any = raw_v
            if isinstance(raw_v, str) and parse_nested_json and depth < max_depth:
                parsed_nested = _try_parse_nested_json_str(raw_v)
                if parsed_nested is not None:
                    v = parsed_nested

            if isinstance(v, dict):
                if not v:
                    out[full_key] = None
                    _register_col(col_order, full_key)
                elif depth >= max_depth:
                    depth_hit = True
                    out[full_key] = orjson.dumps(v, default=_json_default).decode("utf-8")
                    _register_col(col_order, full_key)
                else:
                    cartesian_arrays.extend(
                        _flatten_obj(v, full_key, depth + 1, out, col_order, parent_row_idx)
                    )
            elif isinstance(v, list):
                if mode == "NONE":
                    out[full_key] = orjson.dumps(v, default=_json_default).decode("utf-8")
                    _register_col(col_order, full_key)
                elif v and all(isinstance(el, dict) for el in v):
                    if mode == "ALL" and parent_row_idx is not None:
                        cartesian_arrays.append((full_key, list(v)))
                    elif parent_row_idx is not None:
                        # AUTO: explode object array into child table
                        c_key = full_key.replace(".", "_")
                        c_rows = child_dicts.setdefault(c_key, [])
                        c_cols = child_col_orders.setdefault(c_key, ["_parent_row"])
                        for elem in v:
                            c_flat: dict[str, Any] = {"_parent_row": parent_row_idx}
                            _flatten_obj(elem, "", 1, c_flat, c_cols, None)
                            c_rows.append(c_flat)
                    else:
                        out[full_key] = orjson.dumps(v, default=_json_default).decode("utf-8")
                        _register_col(col_order, full_key)
                elif not v:
                    # Empty list: wait to see if other rows populate child table vs scalar list
                    if full_key not in child_dicts:
                        out[full_key] = []
                        _register_col(col_order, full_key)
                else:
                    # Scalar or mixed list -> keep as list for LIST column
                    out[full_key] = v
                    _register_col(col_order, full_key)
            else:
                out[full_key] = v
                _register_col(col_order, full_key)

        return cartesian_arrays

    for row_idx, rec in enumerate(records):
        base_flat: dict[str, Any] = {}
        cart_fields = _flatten_obj(rec, "", 1, base_flat, main_col_order, row_idx)
        if not cart_fields:
            main_dicts.append(base_flat)
        else:
            # Cartesian expansion for json_explode == ALL
            expanded: list[dict[str, Any]] = [base_flat]
            for arr_key, dict_items in cart_fields:
                next_expanded: list[dict[str, Any]] = []
                for partial in expanded:
                    if not dict_items:
                        next_expanded.append(partial)
                    else:
                        for d_item in dict_items:
                            merged = dict(partial)
                            _flatten_obj(d_item, arr_key, 2, merged, main_col_order, None)
                            next_expanded.append(merged)
                expanded = next_expanded
            main_dicts.extend(expanded)

    # Remove any column from main_col_order that ended up exploded into child_dicts
    exploded_keys = set(child_dicts.keys())
    final_main_cols = [c for c in main_col_order if c.replace(".", "_") not in exploded_keys]
    main_rows = [[d.get(c) for c in final_main_cols] for d in main_dicts]

    child_tables: dict[str, tuple[list[str], list[list[Any]]]] = {}
    for c_key, c_list in child_dicts.items():
        c_cols = child_col_orders[c_key]
        c_matrix = [[cd.get(col) for col in c_cols] for cd in c_list]
        child_tables[c_key] = (c_cols, c_matrix)

    return FlattenedJsonTables(
        main_columns=final_main_cols,
        main_rows=main_rows,
        child_tables=child_tables,
        depth_limit_hit=depth_hit,
    )


def build_json_schema_dict(
    records: Iterable[dict[str, Any]], max_sample: int = 500
) -> dict[str, Any]:
    """Generate JSON Schema using genson over sampled records."""
    builder = SchemaBuilder()
    builder.add_schema({"type": "object", "properties": {}})
    for idx, rec in enumerate(records):
        if idx >= max_sample:
            break
        builder.add_object(rec)
    schema_obj: dict[str, Any] = builder.to_schema()
    return schema_obj


class JsonParser:
    """Parser for .json, .jsonl, and .ndjson files (Step 01 §01.9)."""

    suffixes: tuple[str, ...] = (".json", ".jsonl", ".ndjson")

    def parse(self, data: bytes, ctx: ParseContext) -> ParseResult:
        suffix = Path(ctx.filename).suffix.lower()
        stem = Path(ctx.filename).stem or "json_data"
        is_jsonl = suffix in {".jsonl", ".ndjson", ".log"}
        source_format = "jsonl" if is_jsonl else "json"
        explode_raw = ctx.options.get("json_explode", "AUTO").strip().upper()
        explode_mode = (
            "NONE"
            if explode_raw in {"NONE", "FALSE", "0", "OFF"}
            else ("ALL" if explode_raw == "ALL" else "AUTO")
        )
        parse_nested_raw = ctx.options.get("parse_nested_json", "AUTO").strip().upper()
        parse_nested = parse_nested_raw not in {"OFF", "NONE", "FALSE", "0"}
        split_by_opt = ctx.options.get("split_by", "").strip()
        preview_limit_raw = ctx.options.get("preview_limit", "").strip()
        preview_limit = int(preview_limit_raw) if preview_limit_raw.isdigit() else 0

        if is_jsonl and len(data) <= _STREAM_THRESHOLD_BYTES:
            records, origin = self._read_jsonl(data, ctx)
            engine = "orjson-jsonl"
        elif len(data) > _STREAM_THRESHOLD_BYTES:
            suffix = Path(ctx.filename).suffix.lower() or ".json"
            with tempfile.NamedTemporaryFile(suffix=suffix, delete=True) as tmp:
                tmp.write(data)
                tmp.flush()
                return self._parse_large_path_streaming(Path(tmp.name), ctx)
        else:
            try:
                parsed = orjson.loads(data)
            except orjson.JSONDecodeError as exc:
                # Could be NDJSON uploaded with .json suffix
                lines = [ln for ln in data.splitlines() if ln.strip()]
                if len(lines) >= 2:
                    records, origin = self._read_jsonl(data, ctx)
                    source_format = "jsonl"
                    engine = "orjson-jsonl"
                else:
                    raise SidecarError(
                        422, "PARSE_MALFORMED", f"invalid JSON syntax: {exc}"
                    ) from exc
            else:
                records, rec_path = locate_record_array(parsed)
                origin = f"record_path={rec_path}"
                engine = "orjson"

        if preview_limit > 0 and len(records) > preview_limit:
            step = max(1, len(records) // preview_limit)
            records = records[::step][:preview_limit]

        base_norm_name = normalize_table_name(stem)
        split_field = _resolve_split_field(
            records, split_by_opt, parse_nested_json=parse_nested
        )
        if split_field is not None:
            return self._parse_split_records(
                records,
                ctx,
                base_norm_name=base_norm_name,
                stem=stem,
                source_format=source_format,
                engine=engine,
                origin=origin,
                explode_mode=explode_mode,
                parse_nested=parse_nested,
                split_field=split_field,
            )

        flat = flatten_json_records(
            records,
            json_explode=explode_mode,
            parse_nested_json=parse_nested,
        )
        if flat.depth_limit_hit:
            ctx.add_warning(
                "NESTED_DEPTH_LIMIT",
                f"nested JSON object exceeded max flatten depth {_MAX_FLATTEN_DEPTH}",
            )

        norm_cols, comments, renamed = normalize_column_names(flat.main_columns)
        for orig, new in renamed:
            ctx.add_warning("COLUMN_RENAMED", f"column {orig!r} normalized to {new!r}")

        tables: list[ExtractedTable] = []
        md_sections: list[str] = [f"# {stem}"]

        if norm_cols:
            main_tbl = write_rows_to_staging(
                ctx,
                base_norm_name,
                norm_cols,
                flat.main_rows,
                origin=origin,
                source_comments=comments,
                already_normalized_cols=True,
            )
            tables.append(main_tbl)
            md_sections.append(
                f"- **主表**：`{main_tbl.table_name}`（{main_tbl.row_count} 行，`{origin}`）\n\n"
                + render_markdown_table([norm_cols, *flat.main_rows], max_rows=20)
            )

            if ctx.write_staging:
                schema_dict = build_json_schema_dict(records)
                ctx.staging_dir.mkdir(parents=True, exist_ok=True)
                schema_file = ctx.staging_dir / f"{main_tbl.table_name}.schema.json"
                schema_file.write_bytes(orjson.dumps(schema_dict, option=orjson.OPT_INDENT_2))

        for child_field, (c_cols_raw, c_rows) in flat.child_tables.items():
            c_cols, c_comments, c_renamed = normalize_column_names(c_cols_raw)
            for orig, new in c_renamed:
                ctx.add_warning("COLUMN_RENAMED", f"child column {orig!r} normalized to {new!r}")
            child_raw_name = f"{base_norm_name}__{child_field}"
            child_tbl = write_rows_to_staging(
                ctx,
                child_raw_name,
                c_cols,
                c_rows,
                origin=f"{origin};child={child_field}",
                source_comments=c_comments,
                already_normalized_cols=True,
            )
            tables.append(child_tbl)
            md_sections.append(
                f"## 子表 `{child_tbl.table_name}`（{child_tbl.row_count} 行）\n\n"
                + render_markdown_table([c_cols, *c_rows], max_rows=20)
            )

        return ParseResult(
            title=stem,
            source_format=source_format,
            engine=engine,
            markdown="\n\n".join(md_sections),
            tables=tables,
        )

    def _parse_split_records(
        self,
        records: Sequence[dict[str, Any]],
        ctx: ParseContext,
        *,
        base_norm_name: str,
        stem: str,
        source_format: str,
        engine: str,
        origin: str,
        explode_mode: str,
        parse_nested: bool,
        split_field: str,
    ) -> ParseResult:
        """Demux heterogeneous JSON records by `split_field` into envelope + per-group tables."""
        grouped: dict[str, list[dict[str, Any]]] = {}
        for rec in records:
            gval = _extract_split_key(rec, split_field) or "other"
            grouped.setdefault(gval, []).append(rec)

        if len(grouped) > _MAX_SPLIT_GROUPS:
            ordered_groups = sorted(grouped.items(), key=lambda kv: (-len(kv[1]), kv[0]))
            kept: dict[str, list[dict[str, Any]]] = {}
            overflow: list[dict[str, Any]] = []
            for idx, (gk, grecs) in enumerate(ordered_groups):
                if idx < _MAX_SPLIT_GROUPS - 1:
                    kept[gk] = grecs
                else:
                    overflow.extend(grecs)
            if overflow:
                kept.setdefault("other", []).extend(overflow)
            grouped = kept

        tables: list[ExtractedTable] = []
        summary_rows: list[list[Any]] = [["group", "table_name", "row_count", "columns"]]

        # 1. Envelope table with common top-level scalar fields across all records
        probe = records[:300]
        n_probe = max(1, len(probe))
        key_hits: dict[str, int] = {}
        key_is_complex: set[str] = set()
        key_order: list[str] = []
        for rec in probe:
            for k, v in rec.items():
                if k not in key_hits:
                    key_hits[k] = 0
                    key_order.append(k)
                if v is None:
                    continue
                if isinstance(v, (dict, list)):
                    key_is_complex.add(k)
                    continue
                if (
                    isinstance(v, str)
                    and parse_nested
                    and _try_parse_nested_json_str(v) is not None
                ):
                    key_is_complex.add(k)
                    continue
                key_hits[k] += 1

        env_raw_cols = [
            k
            for k in key_order
            if k not in key_is_complex and (key_hits[k] / n_probe >= 0.50 or k == split_field)
        ]
        if env_raw_cols:
            env_cols, env_comments, env_renamed = normalize_column_names(env_raw_cols)
            for orig, new in env_renamed:
                ctx.add_warning("COLUMN_RENAMED", f"envelope column {orig!r} normalized to {new!r}")
            env_rows = [
                [
                    None if isinstance(rec.get(k), (dict, list)) else rec.get(k)
                    for k in env_raw_cols
                ]
                for rec in records
            ]
            env_tbl = write_rows_to_staging(
                ctx,
                f"{base_norm_name}__envelope",
                env_cols,
                env_rows,
                origin=f"{origin};envelope=true;split_by={split_field}",
                source_comments=env_comments,
                already_normalized_cols=True,
            )
            tables.append(env_tbl)
            summary_rows.append(
                ["__envelope__", env_tbl.table_name, env_tbl.row_count, len(env_cols)]
            )

        # 2. Per-group clean flattened subtables
        for gval, grecs in sorted(grouped.items()):
            g_flat = flatten_json_records(
                grecs,
                json_explode=explode_mode,
                parse_nested_json=parse_nested,
            )
            if g_flat.depth_limit_hit:
                ctx.add_warning(
                    "NESTED_DEPTH_LIMIT",
                    f"group {gval!r} exceeded max flatten depth {_MAX_FLATTEN_DEPTH}",
                )
            if not g_flat.main_columns:
                continue
            g_cols, g_comments, g_renamed = normalize_column_names(g_flat.main_columns)
            for orig, new in g_renamed:
                ctx.add_warning(
                    "COLUMN_RENAMED",
                    f"group {gval!r} column {orig!r} normalized to {new!r}",
                )
            group_slug = normalize_table_name(gval)
            g_tbl = write_rows_to_staging(
                ctx,
                f"{base_norm_name}__{group_slug}",
                g_cols,
                g_flat.main_rows,
                origin=f"{origin};split_by={split_field}={gval}",
                source_comments=g_comments,
                already_normalized_cols=True,
            )
            tables.append(g_tbl)
            summary_rows.append([gval, g_tbl.table_name, g_tbl.row_count, len(g_cols)])

        summary_line = (
            f"- **解析引擎**：`{engine}`（按 `{split_field}` 分流，"
            f"共 {len(records)} 条记录，产出 {len(tables)} 张表）"
        )
        md = "\n\n".join(
            [
                f"# {stem}",
                summary_line,
                "## 分流数据表清单\n\n" + render_markdown_table(summary_rows, max_rows=40),
            ]
        )
        return ParseResult(
            title=stem,
            source_format=source_format,
            engine=f"{engine}+split",
            markdown=md,
            tables=tables,
        )

    def parse_path(self, path: Path, ctx: ParseContext) -> ParseResult:
        """Stream-parse multi-GB JSON/JSONL/NDJSON-of-arrays directly from disk to Parquet."""
        file_size = path.stat().st_size
        split_by_opt = ctx.options.get("split_by", "").strip()
        is_jsonl_opt = ctx.options.get("log_format", "").strip().lower() == "jsonl"
        if file_size <= _STREAM_THRESHOLD_BYTES and not (
            is_jsonl_opt and file_size > 16 * 1024 * 1024
        ):
            return self.parse(path.read_bytes(), ctx)
        if split_by_opt and split_by_opt.upper() not in {"OFF", "NONE", "FALSE", "AUTO"}:
            if file_size <= 128 * 1024 * 1024:
                return self.parse(path.read_bytes(), ctx)
        return self._parse_large_path_streaming(path, ctx)

    def _detect_ndjson_of_arrays(self, path: Path) -> bool:
        """Return True if the file contains multiple lines each holding a JSON array."""
        non_empty = 0
        array_lines = 0
        with path.open("rb") as fh:
            for _ in range(16):
                raw_line = fh.readline()
                if not raw_line:
                    break
                line = raw_line.strip()
                if not line:
                    continue
                non_empty += 1
                if line.startswith(b"[") and line.endswith(b"]"):
                    array_lines += 1
        return non_empty >= 2 and array_lines == non_empty

    def _parse_large_path_streaming(self, path: Path, ctx: ParseContext) -> ParseResult:
        stem = Path(ctx.filename).stem or "table"
        table_name = normalize_table_name(stem, ctx.used_table_names)
        ctx.staging_dir.mkdir(parents=True, exist_ok=True)
        out_pq = ctx.staging_dir / f"{table_name}.parquet"

        is_array_lines = self._detect_ndjson_of_arrays(path)
        source_format = (
            "jsonl"
            if is_array_lines or path.suffix.lower() in {".jsonl", ".ndjson"}
            else "json"
        )
        if is_array_lines:
            raw_cols, norm_cols, comments, total_rows = self._stream_ndjson_to_parquet(
                path, out_pq, ctx, array_lines=True
            )
            engine = "orjson-stream-parquet"
            origin = "record_path=$[*][*]"
        else:
            raw_cols, norm_cols, comments, total_rows, engine = self._stream_duckdb_or_pyarrow_json(
                path, out_pq, ctx
            )
            origin = "record_path=$[*]"

        sample_df = pl.read_parquet(out_pq, n_rows=100_000)
        if norm_cols != list(sample_df.columns) and len(norm_cols) == len(sample_df.columns):
            sample_df = sample_df.rename(dict(zip(sample_df.columns, norm_cols, strict=True)))

        profiles = profile_polars_df(
            sample_df,
            timezone_str=ctx.timezone,
            source_comments=comments,
        )
        preview_rows = [sample_df.columns, *[list(r) for r in sample_df.head(20).iter_rows()]]
        md_preview = render_markdown_table(preview_rows, max_rows=20)
        rel_path = f"tenants/{ctx.tenant_id}/staging/{ctx.parse_id}/{table_name}.parquet"

        if not ctx.write_staging and out_pq.exists():
            out_pq.unlink(missing_ok=True)

        extracted = ExtractedTable(
            table_name=table_name,
            origin=origin,
            row_count=total_rows,
            staging_path=rel_path,
            columns=profiles,
            header_rows=1,
        )
        col_summary = ", ".join(f"`{c.name}` ({c.data_type})" for c in profiles)
        md = (
            f"# {stem}\n\n"
            f"- **文件名**：`{ctx.filename}`\n"
            f"- **解析引擎**：`{engine}`（流式列存，共 {total_rows} 行）\n"
            f"- **列清单**：{col_summary}\n\n"
            f"{md_preview}"
        )
        return ParseResult(
            title=stem,
            source_format=source_format,
            engine=engine,
            markdown=md,
            tables=[extracted],
        )

    def _stream_duckdb_or_pyarrow_json(
        self, path: Path, out_pq: Path, ctx: ParseContext
    ) -> tuple[list[str], list[str], list[str], int, str]:
        """Use DuckDB read_json_auto -> Parquet, falling back to line-streaming PyArrow."""
        try:
            con = duckdb.connect()
            try:
                src_q = "'" + str(path).replace("'", "''") + "'"
                dst_q = "'" + str(out_pq).replace("'", "''") + "'"
                desc_rows = con.execute(
                    f"DESCRIBE SELECT * FROM read_json_auto({src_q}, "
                    f"maximum_object_size=67108864, ignore_errors=true)"
                ).fetchall()
                raw_cols = [str(r[0]) for r in desc_rows]
                if not raw_cols:
                    raise ValueError("no columns detected by read_json_auto")
                norm_cols, comments, renamed = normalize_column_names(raw_cols)
                for orig, new in renamed:
                    ctx.add_warning("COLUMN_RENAMED", f"column {orig!r} normalized to {new!r}")
                proj = ", ".join(
                    f'"{orig.replace(chr(34), chr(34) * 2)}" AS '
                    f'"{new.replace(chr(34), chr(34) * 2)}"'
                    for orig, new in zip(raw_cols, norm_cols, strict=True)
                )
                con.execute(
                    f"COPY (SELECT {proj} FROM read_json_auto({src_q}, "
                    f"maximum_object_size=67108864, ignore_errors=true)) "
                    f"TO {dst_q} (FORMAT PARQUET, COMPRESSION ZSTD)"
                )
            finally:
                con.close()
            total_rows = int(pq.ParquetFile(out_pq).metadata.num_rows)
            return raw_cols, norm_cols, comments, total_rows, "duckdb-copy-json"
        except Exception:
            raw_cols, norm_cols, comments, total_rows = self._stream_ndjson_to_parquet(
                path, out_pq, ctx, array_lines=False
            )
            return raw_cols, norm_cols, comments, total_rows, "orjson-stream-parquet"

    def _stream_ndjson_to_parquet(
        self,
        path: Path,
        out_pq: Path,
        ctx: ParseContext,
        *,
        array_lines: bool,
    ) -> tuple[list[str], list[str], list[str], int]:
        """Stream NDJSON or NDJSON-of-arrays line-by-line into Zstd Parquet with bounded RAM."""
        sample_records: list[dict[str, Any]] = []
        with path.open("rb") as fh:
            for raw_line in fh:
                line = raw_line.strip()
                if not line:
                    continue
                try:
                    parsed = orjson.loads(line)
                except orjson.JSONDecodeError:
                    continue
                if isinstance(parsed, list):
                    for item in parsed:
                        sample_records.append(item if isinstance(item, dict) else {"value": item})
                        if len(sample_records) >= 4_000:
                            break
                elif isinstance(parsed, dict):
                    sample_records.append(parsed)
                if len(sample_records) >= 4_000:
                    break

        if not sample_records:
            raise SidecarError(422, "PARSE_MALFORMED", "no valid JSON records found in stream")

        raw_cols, arrow_types = _infer_stream_arrow_schema(sample_records)
        norm_cols, comments, renamed = normalize_column_names(raw_cols)
        for orig, new in renamed:
            ctx.add_warning("COLUMN_RENAMED", f"column {orig!r} normalized to {new!r}")

        pa_schema = pa.schema(
            [
                pa.field(nc, atype, nullable=True)
                for nc, atype in zip(norm_cols, arrow_types, strict=True)
            ]
        )
        col_buffers: list[list[Any]] = [[] for _ in raw_cols]
        col_specs = list(zip(raw_cols, arrow_types, col_buffers, strict=True))
        buffered = 0
        total_rows = 0
        malformed = 0

        writer = pq.ParquetWriter(out_pq, pa_schema, compression="zstd")
        try:
            with path.open("rb") as fh:
                for raw_line in fh:
                    line = raw_line.strip()
                    if not line:
                        continue
                    try:
                        parsed = orjson.loads(line)
                    except orjson.JSONDecodeError:
                        malformed += 1
                        continue

                    if isinstance(parsed, list):
                        row_iter = parsed
                    elif isinstance(parsed, dict):
                        row_iter = [parsed]
                    elif not array_lines:
                        row_iter = [{"value": parsed}]
                    else:
                        malformed += 1
                        continue

                    for rec in row_iter:
                        rec_dict = rec if isinstance(rec, dict) else {"value": rec}
                        for raw_k, atype, buf in col_specs:
                            buf.append(_coerce_stream_scalar(rec_dict.get(raw_k), atype))
                        buffered += 1
                        total_rows += 1
                        if buffered >= _STREAM_BATCH_ROWS:
                            arrays = [
                                pa.array(buf, type=atype)
                                for _rk, atype, buf in col_specs
                            ]
                            writer.write_table(pa.Table.from_arrays(arrays, schema=pa_schema))
                            for _rk, _at, buf in col_specs:
                                buf.clear()
                            buffered = 0

            if buffered > 0:
                arrays = [pa.array(buf, type=atype) for _rk, atype, buf in col_specs]
                writer.write_table(pa.Table.from_arrays(arrays, schema=pa_schema))
                for _rk, _at, buf in col_specs:
                    buf.clear()
        finally:
            writer.close()

        if malformed > 0:
            ctx.add_warning("ROW_MALFORMED", f"skipped {malformed} malformed JSON lines")
        return raw_cols, norm_cols, comments, total_rows

    def _read_jsonl(self, data: bytes, ctx: ParseContext) -> tuple[list[dict[str, Any]], str]:
        records: list[dict[str, Any]] = []
        malformed = 0
        for raw_line in data.splitlines():
            line = raw_line.strip()
            if not line:
                continue
            try:
                obj = orjson.loads(line)
            except orjson.JSONDecodeError:
                malformed += 1
                continue
            if isinstance(obj, dict):
                records.append(obj)
            elif isinstance(obj, list):
                for item in obj:
                    records.append(item if isinstance(item, dict) else {"value": item})
            else:
                records.append({"value": obj})

        if malformed > 0:
            ctx.add_warning("ROW_MALFORMED", f"skipped {malformed} malformed JSONL lines")
        if not records and malformed > 0:
            raise SidecarError(422, "PARSE_MALFORMED", "no valid JSONL records found")
        return records, "record_path=$[*]"

    def _read_large_ijson(self, data: bytes) -> tuple[list[dict[str, Any]], str]:
        records: list[dict[str, Any]] = []
        try:
            for item in ijson.items(io.BytesIO(data), "item"):
                records.append(item if isinstance(item, dict) else {"value": item})
        except Exception as exc:
            raise SidecarError(
                422, "PARSE_MALFORMED", f"streaming JSON parse error: {exc}"
            ) from exc
        return records, "record_path=$[*]"


def _infer_stream_arrow_schema(
    sample_records: Sequence[dict[str, Any]],
) -> tuple[list[str], list[pa.DataType]]:
    """Infer ordered column names and Arrow types from sampled JSON records."""
    col_order: list[str] = []
    seen_types: dict[str, set[str]] = {}
    for rec in sample_records:
        for k, v in rec.items():
            if k not in seen_types:
                seen_types[k] = set()
                col_order.append(k)
            if v is None:
                continue
            if isinstance(v, bool):
                seen_types[k].add("bool")
            elif isinstance(v, int):
                seen_types[k].add("int")
            elif isinstance(v, float):
                seen_types[k].add("float")
            elif isinstance(v, str):
                seen_types[k].add("str")
            else:
                seen_types[k].add("json")

    arrow_types: list[pa.DataType] = []
    for col in col_order:
        kinds = seen_types[col]
        if kinds == {"int"}:
            arrow_types.append(pa.int64())
        elif kinds <= {"int", "float"} and kinds:
            arrow_types.append(pa.float64())
        elif kinds == {"bool"}:
            arrow_types.append(pa.bool_())
        else:
            arrow_types.append(pa.string())
    return col_order, arrow_types


def _coerce_stream_scalar(val: Any, target_type: pa.DataType) -> Any:
    """Coerce a JSON value cleanly to target Arrow scalar type without failing on drift."""
    if val is None:
        return None
    if pa.types.is_int64(target_type):
        if isinstance(val, bool):
            return int(val)
        if isinstance(val, int):
            return val
        try:
            return int(val)
        except (ValueError, TypeError):
            return None
    if pa.types.is_float64(target_type):
        if isinstance(val, (int, float)) and not isinstance(val, bool):
            return float(val)
        try:
            return float(val)
        except (ValueError, TypeError):
            return None
    if pa.types.is_boolean(target_type):
        if isinstance(val, bool):
            return val
        return str(val).strip().lower() in {"true", "1", "yes"}
    if isinstance(val, str):
        return val
    if isinstance(val, (dict, list)):
        return orjson.dumps(val).decode("utf-8")
    return str(val)

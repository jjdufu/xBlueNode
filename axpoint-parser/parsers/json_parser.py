from __future__ import annotations

import io
from collections import deque
from collections.abc import Iterable, Sequence
from dataclasses import dataclass, field
from decimal import Decimal
from pathlib import Path
from typing import Any

import ijson
import orjson
from genson import SchemaBuilder

from parsers.base import ParseContext, ParseResult
from parsers.blocks import (
    normalize_column_names,
    normalize_table_name,
    render_markdown_table,
)
from parsers.staging import write_rows_to_staging
from schemas import ExtractedTable
from security import SidecarError

_STREAM_THRESHOLD_BYTES = 64 * 1024 * 1024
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

        if is_jsonl:
            records, origin = self._read_jsonl(data, ctx)
            engine = "orjson-jsonl"
        elif len(data) > _STREAM_THRESHOLD_BYTES:
            records, origin = self._read_large_ijson(data)
            engine = "ijson-stream"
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

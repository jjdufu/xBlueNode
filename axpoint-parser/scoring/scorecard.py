from __future__ import annotations

import math
import re
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import UTC, date, datetime
from decimal import Decimal
from typing import Any

import orjson
import polars as pl

from scoring.specs import (
    SCORING_IDENT_RE,
    CompositeScorecardSpec,
    RuleBucketSpec,
    validate_scoring_ident,
)
from security import SidecarError

_CLAUSE_SPLIT_OR_RE = re.compile(r"\s+(?:OR|or)\s+")
_CLAUSE_SPLIT_AND_RE = re.compile(r"\s+(?:AND|and)\s+")
_IS_NULL_RE = re.compile(
    r"^\s*([a-z][a-z0-9_]{0,62})\s+is\s+(not\s+)?null\s*$",
    re.IGNORECASE,
)
_CMP_CLAUSE_RE = re.compile(
    r"^\s*([a-z][a-z0-9_]{0,62})\s*(==|!=|>=|<=|>|<)\s*(.+?)\s*$"
)
_UNARY_BOOL_RE = re.compile(
    r"^\s*(?:(!|not\s+)\s*)?([a-z][a-z0-9_]{0,62})\s*$",
    re.IGNORECASE,
)


@dataclass(frozen=True)
class ScorecardEvaluationResult:
    """Output of vectorized CompositeScorecardSpec evaluation."""

    df: pl.DataFrame
    group_score_cols: list[str]


def _clean_float_expr(col_name: str, dtype: pl.DataType) -> pl.Expr:
    """Cast column to Float64 and normalize NaN / Inf to null."""
    casted = pl.col(col_name).cast(pl.Float64, strict=False)
    if dtype.is_float() or not dtype.is_numeric():
        return (
            pl.when(casted.is_null() | casted.is_nan() | casted.is_infinite())
            .then(None)
            .otherwise(casted)
        )
    return casted


def _clean_bool_expr(col_name: str, dtype: pl.DataType) -> pl.Expr:
    """Convert boolean, numeric, or string flag column into nullable Boolean."""
    if dtype == pl.Boolean:
        return pl.col(col_name)
    if dtype.is_numeric():
        f_expr = _clean_float_expr(col_name, dtype)
        return pl.when(f_expr.is_null()).then(None).otherwise(f_expr != 0.0)
    lowered = pl.col(col_name).cast(pl.Utf8, strict=False).str.strip_chars().str.to_lowercase()
    return (
        pl.when(lowered.is_null() | (lowered == ""))
        .then(None)
        .when(lowered.is_in(["true", "1", "yes", "y", "t"]))
        .then(True)
        .when(lowered.is_in(["false", "0", "no", "n", "f"]))
        .then(False)
        .otherwise(None)
    )


def _missing_mask_expr(col_name: str, dtype: pl.DataType) -> pl.Expr:
    """Return True where source column is null, NaN, or non-finite."""
    if dtype.is_float():
        return (
            pl.col(col_name).is_null()
            | pl.col(col_name).is_nan()
            | pl.col(col_name).is_infinite()
        )
    return pl.col(col_name).is_null()


def _compile_atomic_mute_clause(clause: str, schema: pl.Schema) -> pl.Expr:
    """Compile a single safe boolean/comparison mute clause into a Polars Boolean Expr."""
    m_null = _IS_NULL_RE.fullmatch(clause)
    if m_null:
        col = m_null.group(1)
        is_neg = m_null.group(2) is not None
        if col not in schema:
            raise SidecarError(
                400, "INVALID_ARGUMENT", f"muted_when_expr references unknown column {col!r}"
            )
        miss = _missing_mask_expr(col, schema[col])
        return (~miss) if is_neg else miss

    m_cmp = _CMP_CLAUSE_RE.fullmatch(clause)
    if m_cmp:
        col, op, rhs_raw = m_cmp.group(1), m_cmp.group(2), m_cmp.group(3).strip()
        if col not in schema:
            raise SidecarError(
                400, "INVALID_ARGUMENT", f"muted_when_expr references unknown column {col!r}"
            )
        rhs_low = rhs_raw.lower()
        lhs_expr: pl.Expr
        rhs_expr: pl.Expr
        if rhs_low in {"true", "false"}:
            lhs_expr = _clean_bool_expr(col, schema[col])
            rhs_expr = pl.lit(rhs_low == "true")
        elif (rhs_raw.startswith("'") and rhs_raw.endswith("'")) or (
            rhs_raw.startswith('"') and rhs_raw.endswith('"')
        ):
            lhs_expr = pl.col(col).cast(pl.Utf8, strict=False)
            rhs_expr = pl.lit(rhs_raw[1:-1])
        else:
            try:
                rhs_num = float(rhs_raw)
            except ValueError as exc:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"invalid literal {rhs_raw!r} in muted_when_expr",
                ) from exc
            lhs_expr = _clean_float_expr(col, schema[col])
            rhs_expr = pl.lit(rhs_num)

        if op == "==":
            cmp_expr = lhs_expr.eq(rhs_expr)
        elif op == "!=":
            cmp_expr = lhs_expr.ne(rhs_expr)
        elif op == ">=":
            cmp_expr = lhs_expr.ge(rhs_expr)
        elif op == "<=":
            cmp_expr = lhs_expr.le(rhs_expr)
        elif op == ">":
            cmp_expr = lhs_expr.gt(rhs_expr)
        else:
            cmp_expr = lhs_expr.lt(rhs_expr)
        return cmp_expr.fill_null(False)

    m_unary = _UNARY_BOOL_RE.fullmatch(clause)
    if m_unary:
        neg_tok, col = m_unary.group(1), m_unary.group(2)
        if not SCORING_IDENT_RE.fullmatch(col) or col not in schema:
            raise SidecarError(
                400, "INVALID_ARGUMENT", f"muted_when_expr references unknown column {col!r}"
            )
        b_expr = _clean_bool_expr(col, schema[col]).fill_null(False)
        return (~b_expr) if neg_tok else b_expr

    raise SidecarError(
        400,
        "INVALID_ARGUMENT",
        f"unsupported muted_when_expr syntax: {clause!r}",
    )


def compile_safe_mute_expr(expr_text: str, schema: pl.Schema) -> pl.Expr:
    """Compile safe declarative muted_when_expr without eval() into a Polars Boolean Expr."""
    cleaned = expr_text.strip()
    if not cleaned:
        return pl.lit(False)
    or_parts = _CLAUSE_SPLIT_OR_RE.split(cleaned)
    or_exprs: list[pl.Expr] = []
    for or_part in or_parts:
        and_parts = _CLAUSE_SPLIT_AND_RE.split(or_part.strip())
        and_exprs = [_compile_atomic_mute_clause(p.strip(), schema) for p in and_parts if p.strip()]
        if not and_exprs:
            raise SidecarError(400, "INVALID_ARGUMENT", f"empty clause in {expr_text!r}")
        combined_and = and_exprs[0]
        for nxt in and_exprs[1:]:
            combined_and = combined_and & nxt
        or_exprs.append(combined_and)
    combined_or = or_exprs[0]
    for nxt in or_exprs[1:]:
        combined_or = combined_or | nxt
    return combined_or.fill_null(False)


def _json_safe_raw_value(val: Any) -> Any:
    if val is None:
        return None
    if isinstance(val, bool):
        return val
    if isinstance(val, int):
        return val
    if isinstance(val, float):
        return val if math.isfinite(val) else None
    if isinstance(val, Decimal):
        return float(val) if val.is_finite() else None
    if isinstance(val, datetime):
        dt_u = val.astimezone(UTC) if val.tzinfo else val.replace(tzinfo=UTC)
        return dt_u.isoformat().replace("+00:00", "Z")
    if isinstance(val, date):
        return val.isoformat()
    if isinstance(val, str):
        return val
    return str(val)


def _build_rule_exprs(
    rule: RuleBucketSpec,
    *,
    mute_alias: str,
    pts_alias: str,
    schema: pl.Schema,
    part_cols: list[str],
) -> tuple[pl.Expr, pl.Expr]:
    src = validate_scoring_ident(rule.source_col, field_name="source_col")
    if src not in schema:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"scorecard rule {rule.key!r} references missing column {src!r}",
        )
    dtype = schema[src]

    mute_expr: pl.Expr = pl.lit(False)
    if rule.mute_when_null:
        mute_expr = mute_expr | _missing_mask_expr(src, dtype)
    if rule.muted_when_expr:
        mute_expr = mute_expr | compile_safe_mute_expr(rule.muted_when_expr, schema)
    mute_expr = mute_expr.fill_null(False)

    if rule.expr_kind == "RANGE":
        f_col = _clean_float_expr(src, dtype)
        cond = f_col.is_not_null()
        if rule.low is not None:
            cond = cond & (f_col >= float(rule.low))
        if rule.high is not None:
            cond = cond & (
                (f_col <= float(rule.high))
                if rule.high_inclusive
                else (f_col < float(rule.high))
            )
        pts_expr = (
            pl.when(mute_expr)
            .then(0.0)
            .when(cond.fill_null(False))
            .then(float(rule.points))
            .otherwise(0.0)
        )
    elif rule.expr_kind == "PERCENTILE_BAND":
        f_col = _clean_float_expr(src, dtype)
        valid_cnt = f_col.count().over(part_cols) if part_cols else f_col.count()
        rk = (
            f_col.rank(method="average").over(part_cols)
            if part_cols
            else f_col.rank(method="average")
        )
        pct_unit = (
            pl.when(f_col.is_null())
            .then(None)
            .when(valid_cnt > 1)
            .then((rk - 1.0) / (valid_cnt.cast(pl.Float64) - 1.0))
            .otherwise(0.5)
        )
        use_pct_100 = (rule.low is not None and rule.low > 1.0) or (
            rule.high is not None and rule.high > 1.0
        )
        pct_val = (pct_unit * 100.0) if use_pct_100 else pct_unit
        cond = pct_val.is_not_null()
        if rule.low is not None:
            cond = cond & (pct_val >= float(rule.low))
        if rule.high is not None:
            cond = cond & (
                (pct_val <= float(rule.high))
                if rule.high_inclusive
                else (pct_val < float(rule.high))
            )
        pts_expr = (
            pl.when(mute_expr)
            .then(0.0)
            .when(cond.fill_null(False))
            .then(float(rule.points))
            .otherwise(0.0)
        )
    else:
        b_col = _clean_bool_expr(src, dtype)
        pts_expr = (
            pl.when(mute_expr)
            .then(0.0)
            .when(b_col.fill_null(False))
            .then(float(rule.points))
            .otherwise(0.0)
        )

    return mute_expr.alias(mute_alias), pts_expr.cast(pl.Float64).alias(pts_alias)


def evaluate_composite_scorecard(
    df: pl.DataFrame,
    spec: CompositeScorecardSpec,
    *,
    time_col: str = "step_key",
    entity_col: str = "entity_key",
    group_col: str | None = None,
    shap_payloads: Sequence[dict[str, Any]] | None = None,
) -> ScorecardEvaluationResult:
    """Vectorized Polars evaluation of CompositeScorecardSpec with strict sum identity."""
    validate_scoring_ident(time_col, field_name="time_col")
    validate_scoring_ident(entity_col, field_name="entity_col")
    if group_col is not None:
        validate_scoring_ident(group_col, field_name="group_col")
    if spec.baseline_col is not None:
        validate_scoring_ident(spec.baseline_col, field_name="baseline_col")

    group_score_cols = [f"{grp.group_key}_score" for grp in spec.groups]

    if df.height == 0:
        empty_cols: list[pl.Series] = [pl.Series("baseline_score", [], dtype=pl.Float64)]
        for g_col in group_score_cols:
            empty_cols.append(pl.Series(g_col, [], dtype=pl.Float64))
        empty_cols.extend(
            [
                pl.Series("unclipped_score", [], dtype=pl.Float64),
                pl.Series("scorecard_score", [], dtype=pl.Float64),
                pl.Series("total_score", [], dtype=pl.Float64),
                pl.Series("attribution_json", [], dtype=pl.Utf8),
            ]
        )
        return ScorecardEvaluationResult(
            df=df.with_columns(empty_cols),
            group_score_cols=group_score_cols,
        )

    schema = df.schema
    if spec.baseline_col is not None and spec.baseline_col not in schema:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"baseline_col {spec.baseline_col!r} missing from input table",
        )

    part_cols: list[str] = []
    if time_col in schema:
        part_cols.append(time_col)
    if group_col is not None and group_col in schema:
        part_cols.append(group_col)

    rule_exprs: list[pl.Expr] = []
    temp_cols: list[str] = []
    rule_meta: list[tuple[int, RuleBucketSpec, str, str]] = []

    for g_idx, grp in enumerate(spec.groups):
        for r_idx, rule in enumerate(grp.items):
            m_col = f"__ax_sc_mute_{g_idx}_{r_idx}"
            p_col = f"__ax_sc_pts_{g_idx}_{r_idx}"
            m_expr, p_expr = _build_rule_exprs(
                rule,
                mute_alias=m_col,
                pts_alias=p_col,
                schema=schema,
                part_cols=part_cols,
            )
            rule_exprs.extend([m_expr, p_expr])
            temp_cols.extend([m_col, p_col])
            rule_meta.append((g_idx, rule, m_col, p_col))

    work = df.with_columns(rule_exprs) if rule_exprs else df.clone()

    group_sub_exprs: list[pl.Expr] = []
    for g_idx, grp in enumerate(spec.groups):
        g_pts_cols = [
            pl.col(f"__ax_sc_pts_{g_idx}_{r_idx}") for r_idx in range(len(grp.items))
        ]
        if g_pts_cols:
            group_sub_exprs.append(
                pl.sum_horizontal(g_pts_cols).cast(pl.Float64).alias(f"{grp.group_key}_score")
            )
        else:
            group_sub_exprs.append(pl.lit(0.0, dtype=pl.Float64).alias(f"{grp.group_key}_score"))

    if group_sub_exprs:
        work = work.with_columns(group_sub_exprs)

    raw_sum_col = "__ax_sc_raw_groups_sum"
    temp_cols.append(raw_sum_col)
    if group_score_cols:
        work = work.with_columns(
            pl.sum_horizontal([pl.col(c) for c in group_score_cols])
            .cast(pl.Float64)
            .alias(raw_sum_col)
        )
    else:
        work = work.with_columns(pl.lit(0.0, dtype=pl.Float64).alias(raw_sum_col))

    if spec.baseline_mode == "FIXED":
        baseline_expr = pl.lit(float(spec.fixed_baseline), dtype=pl.Float64)
    elif spec.baseline_col is not None:
        b_src = _clean_float_expr(spec.baseline_col, schema[spec.baseline_col])
        med_expr = b_src.median().over(part_cols) if part_cols else b_src.median()
        baseline_expr = med_expr.fill_null(float(spec.fixed_baseline)).cast(pl.Float64)
    else:
        med_raw = (
            pl.col(raw_sum_col).median().over(part_cols)
            if part_cols
            else pl.col(raw_sum_col).median()
        )
        baseline_expr = (
            pl.lit(float(spec.fixed_baseline), dtype=pl.Float64)
            - med_raw.fill_null(0.0).cast(pl.Float64)
        )

    work = work.with_columns(baseline_expr.alias("baseline_score"))
    work = work.with_columns(
        (pl.col("baseline_score") + pl.col(raw_sum_col))
        .cast(pl.Float64)
        .alias("unclipped_score")
    )
    work = work.with_columns(
        pl.col("unclipped_score")
        .clip(float(spec.min_score), float(spec.max_score))
        .cast(pl.Float64)
        .alias("scorecard_score")
    )
    work = work.with_columns(pl.col("scorecard_score").alias("total_score"))

    n_rows = work.height
    baselines = work["baseline_score"].to_list()
    unclipped_vals = work["unclipped_score"].to_list()
    total_vals = work["total_score"].to_list()
    group_sub_lists: list[list[float]] = [work[c].to_list() for c in group_score_cols]

    raw_col_cache: dict[str, list[Any]] = {}
    for _, rule, _, _ in rule_meta:
        if rule.source_col not in raw_col_cache:
            raw_col_cache[rule.source_col] = work[rule.source_col].to_list()

    mute_lists: dict[str, list[bool]] = {
        m_col: work[m_col].to_list() for _, _, m_col, _ in rule_meta
    }
    pts_lists: dict[str, list[float]] = {
        p_col: work[p_col].to_list() for _, _, _, p_col in rule_meta
    }

    rules_by_group: list[list[tuple[RuleBucketSpec, str, str]]] = [
        [] for _ in range(len(spec.groups))
    ]
    for g_idx, rule, m_col, p_col in rule_meta:
        rules_by_group[g_idx].append((rule, m_col, p_col))

    min_s = float(spec.min_score)
    max_s = float(spec.max_score)
    attributions: list[str] = []

    for row_idx in range(n_rows):
        b_val = float(baselines[row_idx])
        u_val = float(unclipped_vals[row_idx])
        t_val = float(total_vals[row_idx])

        groups_out: list[dict[str, Any]] = []
        flat_items_out: list[dict[str, Any]] = []
        sum_group_subs = 0.0

        for g_idx, grp in enumerate(spec.groups):
            g_sub = float(group_sub_lists[g_idx][row_idx])
            g_items_out: list[dict[str, Any]] = []
            sum_item_pts = 0.0

            for rule, m_col, p_col in rules_by_group[g_idx]:
                is_muted = bool(mute_lists[m_col][row_idx])
                pts = 0.0 if is_muted else float(pts_lists[p_col][row_idx])
                sum_item_pts += pts
                raw_v = _json_safe_raw_value(raw_col_cache[rule.source_col][row_idx])
                item_obj: dict[str, Any] = {
                    "key": rule.key,
                    "label": rule.label_zh or rule.label_en,
                    "label_zh": rule.label_zh,
                    "label_en": rule.label_en,
                    "group_key": grp.group_key,
                    "status": "MUTED" if is_muted else "ACTIVE",
                    "raw_value": raw_v,
                    "points": pts,
                }
                g_items_out.append(item_obj)
                flat_items_out.append(item_obj)

            if abs(g_sub - sum_item_pts) >= 1e-9:
                raise SidecarError(
                    500,
                    "INTERNAL",
                    f"scorecard group {grp.group_key!r} sum identity violated at row {row_idx}",
                )
            sum_group_subs += g_sub
            groups_out.append(
                {
                    "group_key": grp.group_key,
                    "title_zh": grp.title_zh,
                    "title_en": grp.title_en,
                    "subtotal": g_sub,
                    "items": g_items_out,
                }
            )

        if abs(u_val - (b_val + sum_group_subs)) >= 1e-9:
            raise SidecarError(
                500,
                "INTERNAL",
                f"scorecard unclipped total identity violated at row {row_idx}",
            )
        expected_clipped = min(max(u_val, min_s), max_s)
        if abs(t_val - expected_clipped) >= 1e-9:
            raise SidecarError(
                500,
                "INTERNAL",
                f"scorecard clipped total identity violated at row {row_idx}",
            )

        payload: dict[str, Any] = {
            "baseline": b_val,
            "unclipped_total": u_val,
            "total_score": t_val,
            "groups": groups_out,
            "items": flat_items_out,
        }
        if shap_payloads is not None and row_idx < len(shap_payloads):
            payload.update(shap_payloads[row_idx])

        attributions.append(orjson.dumps(payload).decode("utf-8"))

    final_df = work.drop(temp_cols).with_columns(
        pl.Series("attribution_json", attributions, dtype=pl.Utf8)
    )
    return ScorecardEvaluationResult(df=final_df, group_score_cols=group_score_cols)

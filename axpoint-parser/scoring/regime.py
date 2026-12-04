from __future__ import annotations

import math
from dataclasses import dataclass
from typing import Any

import orjson
import polars as pl

from scoring.specs import (
    DiscreteRegimeSpec,
    RegimeThresholdCondition,
    validate_scoring_ident,
)
from security import SidecarError


@dataclass(frozen=True)
class RegimeClassificationResult:
    """Step-level discrete regime classification output and latest step summary."""

    step_df: pl.DataFrame
    latest_regime_code: str | None
    latest_boundary_margin: float | None


def _cond_scale(cond: RegimeThresholdCondition, threshold: float) -> float:
    if cond.scale is not None and cond.scale > 0.0:
        return float(cond.scale)
    if cond.low is not None and cond.high is not None and cond.high > cond.low:
        return float(cond.high - cond.low)
    return max(abs(threshold), 1.0)


def _condition_matches(val: float | None, cond: RegimeThresholdCondition) -> bool:
    if val is None or not math.isfinite(val):
        return False
    if cond.low is not None and val < float(cond.low):
        return False
    if cond.high is not None:
        if cond.high_inclusive and val > float(cond.high):
            return False
        if not cond.high_inclusive and val >= float(cond.high):
            return False
    return True


def _violated_bounds(
    val: float | None, cond: RegimeThresholdCondition
) -> list[tuple[float, float, float]]:
    """Return list of (abs_norm_dist, threshold, scale) for bounds violated by `val`."""
    if val is None or not math.isfinite(val):
        return []
    out: list[tuple[float, float, float]] = []
    if cond.low is not None and val < float(cond.low):
        thr = float(cond.low)
        sc = _cond_scale(cond, thr)
        out.append((abs(val - thr) / sc, thr, sc))
    if cond.high is not None:
        thr = float(cond.high)
        breached = (val > thr) if cond.high_inclusive else (val >= thr)
        if breached:
            sc = _cond_scale(cond, thr)
            out.append((abs(val - thr) / sc, thr, sc))
    return out


def _interior_bounds(
    val: float | None, cond: RegimeThresholdCondition
) -> list[tuple[float, float, float]]:
    """Return list of (abs_norm_dist, threshold, scale) for active rule's own switching bounds."""
    if val is None or not math.isfinite(val):
        return []
    out: list[tuple[float, float, float]] = []
    if cond.low is not None:
        thr = float(cond.low)
        sc = _cond_scale(cond, thr)
        out.append((abs(val - thr) / sc, thr, sc))
    if cond.high is not None:
        thr = float(cond.high)
        sc = _cond_scale(cond, thr)
        out.append((abs(val - thr) / sc, thr, sc))
    return out


def classify_discrete_regimes(
    df: pl.DataFrame,
    spec: DiscreteRegimeSpec,
    *,
    time_col: str = "step_key",
) -> RegimeClassificationResult:
    """Classify discrete step-level system regimes and normalized boundary margins."""
    valid_time_col = validate_scoring_ident(time_col, field_name="time_col")
    if df.height == 0:
        empty_df = pl.DataFrame(
            schema={
                valid_time_col: df.schema.get(valid_time_col, pl.Utf8),
                "regime_code": pl.Utf8,
                "regime_label": pl.Utf8,
                "allow_new_entries": pl.Boolean,
                "boundary_margin": pl.Float64,
                "diagnostics_json": pl.Utf8,
            }
        )
        return RegimeClassificationResult(
            step_df=empty_df,
            latest_regime_code=None,
            latest_boundary_margin=None,
        )

    if valid_time_col not in df.schema:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"regime time_col {valid_time_col!r} missing from input table",
        )

    indicator_cols: list[str] = []
    seen_cols: set[str] = set()
    resolved_rules = [(rule, rule.resolved_conditions()) for rule in spec.rules]
    for _rule, conds in resolved_rules:
        for cond in conds:
            c_name = validate_scoring_ident(cond.source_col, field_name="source_col")
            if c_name not in df.schema:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"regime indicator column {c_name!r} missing from input table",
                )
            if c_name not in seen_cols:
                seen_cols.add(c_name)
                indicator_cols.append(c_name)

    agg_exprs: list[pl.Expr] = []
    for c_name in indicator_cols:
        casted = pl.col(c_name).cast(pl.Float64, strict=False)
        clean_c = (
            pl.when(casted.is_null() | casted.is_nan() | casted.is_infinite())
            .then(None)
            .otherwise(casted)
        )
        if spec.agg_mode == "MEDIAN":
            agg_exprs.append(clean_c.median().alias(c_name))
        elif spec.agg_mode == "FIRST":
            agg_exprs.append(clean_c.drop_nulls().first().alias(c_name))
        else:
            agg_exprs.append(clean_c.mean().alias(c_name))

    step_agg = (
        df.filter(pl.col(valid_time_col).is_not_null())
        .group_by(valid_time_col, maintain_order=True)
        .agg(agg_exprs)
        .sort(valid_time_col)
    )

    n_steps = step_agg.height
    if n_steps == 0:
        empty_df = pl.DataFrame(
            schema={
                valid_time_col: df.schema[valid_time_col],
                "regime_code": pl.Utf8,
                "regime_label": pl.Utf8,
                "allow_new_entries": pl.Boolean,
                "boundary_margin": pl.Float64,
                "diagnostics_json": pl.Utf8,
            }
        )
        return RegimeClassificationResult(
            step_df=empty_df,
            latest_regime_code=None,
            latest_boundary_margin=None,
        )

    col_values: dict[str, list[float | None]] = {
        c_name: step_agg[c_name].to_list() for c_name in indicator_cols
    }

    regime_codes: list[str] = []
    regime_labels: list[str] = []
    allow_entries: list[bool] = []
    boundary_margins: list[float] = []
    diagnostics_list: list[str] = []

    for s_idx in range(n_steps):
        snap: dict[str, float | None] = {}
        for c_name in indicator_cols:
            raw_v = col_values[c_name][s_idx]
            snap[c_name] = (
                float(raw_v) if raw_v is not None and math.isfinite(float(raw_v)) else None
            )

        matched_idx: int | None = None
        for r_idx, (_rule, conds) in enumerate(resolved_rules):
            if all(_condition_matches(snap[c.source_col], c) for c in conds):
                matched_idx = r_idx
                break

        candidates: list[tuple[float, str, float, float, float]] = []

        if matched_idx is not None:
            active_rule, active_conds = resolved_rules[matched_idx]
            r_code = active_rule.regime_code
            r_label = active_rule.label_zh or active_rule.label_en or r_code
            r_allow = active_rule.allow_new_entries

            # 1) Distance to active rule's own exit thresholds
            active_low_by_col: dict[str, float] = {}
            active_high_by_col: dict[str, float] = {}
            for cond in active_conds:
                if cond.low is not None:
                    prev_l = active_low_by_col.get(cond.source_col)
                    active_low_by_col[cond.source_col] = (
                        float(cond.low) if prev_l is None else max(prev_l, float(cond.low))
                    )
                if cond.high is not None:
                    prev_h = active_high_by_col.get(cond.source_col)
                    active_high_by_col[cond.source_col] = (
                        float(cond.high) if prev_h is None else min(prev_h, float(cond.high))
                    )
                obs = snap[cond.source_col]
                if obs is not None:
                    for dist, thr, sc in _interior_bounds(obs, cond):
                        candidates.append((dist, cond.source_col, thr, obs, sc))

            # 2) Distance to higher-priority rules cutting strictly inside active rule's bounds
            for prev_idx in range(matched_idx):
                _p_rule, p_conds = resolved_rules[prev_idx]
                violated_all: list[tuple[float, str, float, float, float]] = []
                possible = True
                for cond in p_conds:
                    obs = snap[cond.source_col]
                    if obs is None:
                        possible = False
                        break
                    v_b = _violated_bounds(obs, cond)
                    for dist, thr, sc in v_b:
                        violated_all.append((dist, cond.source_col, thr, obs, sc))
                if possible and len(violated_all) == 1:
                    dist, v_col, v_thr, v_obs, v_sc = violated_all[0]
                    act_h = active_high_by_col.get(v_col)
                    act_l = active_low_by_col.get(v_col)
                    if v_thr > v_obs and act_h is not None and act_h <= v_thr:
                        continue
                    if v_thr < v_obs and act_l is not None and act_l >= v_thr:
                        continue
                    candidates.append((dist, v_col, v_thr, v_obs, v_sc))
        else:
            r_code = spec.default_regime_code
            r_label = spec.default_label_zh or spec.default_label_en or r_code
            r_allow = spec.default_allow_new_entries

            # In fallback default state, compute distance to nearest rule trigger boundary
            for _p_rule, p_conds in resolved_rules:
                violated_all = []
                possible = True
                for cond in p_conds:
                    obs = snap[cond.source_col]
                    if obs is None:
                        possible = False
                        break
                    v_b = _violated_bounds(obs, cond)
                    for dist, thr, sc in v_b:
                        violated_all.append((dist, cond.source_col, thr, obs, sc))
                if possible and violated_all:
                    # For an AND rule to fire, all violated bounds must be crossed (max dist)
                    bottleneck = max(violated_all, key=lambda item: item[0])
                    candidates.append(bottleneck)

        if candidates:
            nearest = min(candidates, key=lambda item: item[0])
            abs_dist, near_col, near_thr, near_obs, near_scale = nearest
            signed_margin = 0.0 if abs_dist == 0.0 else (abs_dist if r_allow else -abs_dist)
            diag_payload: dict[str, Any] = {
                "regime_code": r_code,
                "regime_label": r_label,
                "allow_new_entries": r_allow,
                "boundary_margin": round(signed_margin, 10),
                "nearest_col": near_col,
                "nearest_threshold": near_thr,
                "observed_value": near_obs,
                "raw_signed_delta": near_obs - near_thr,
                "scale": near_scale,
                "indicators": snap,
            }
        else:
            signed_margin = 0.0
            diag_payload = {
                "regime_code": r_code,
                "regime_label": r_label,
                "allow_new_entries": r_allow,
                "boundary_margin": 0.0,
                "nearest_col": None,
                "nearest_threshold": None,
                "observed_value": None,
                "raw_signed_delta": None,
                "scale": None,
                "indicators": snap,
            }

        regime_codes.append(r_code)
        regime_labels.append(r_label)
        allow_entries.append(r_allow)
        boundary_margins.append(float(signed_margin))
        diagnostics_list.append(orjson.dumps(diag_payload).decode("utf-8"))

    step_out = step_agg.select([valid_time_col]).with_columns(
        [
            pl.Series("regime_code", regime_codes, dtype=pl.Utf8),
            pl.Series("regime_label", regime_labels, dtype=pl.Utf8),
            pl.Series("allow_new_entries", allow_entries, dtype=pl.Boolean),
            pl.Series("boundary_margin", boundary_margins, dtype=pl.Float64),
            pl.Series("diagnostics_json", diagnostics_list, dtype=pl.Utf8),
        ]
    )

    return RegimeClassificationResult(
        step_df=step_out,
        latest_regime_code=regime_codes[-1],
        latest_boundary_margin=boundary_margins[-1],
    )

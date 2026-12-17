from __future__ import annotations

import math
import uuid
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import UTC, date, datetime
from pathlib import Path
from typing import Any
from zoneinfo import ZoneInfo

import lightgbm as lgb
import numpy as np
import orjson
import polars as pl
from pydantic import ValidationError
from scipy.stats import spearmanr

from lake.catalog import (
    lake_connection,
    quote_lake_table,
    tenant_schema,
    tenant_schema_name,
)
from lake.writer import _table_exists, _write_df_to_ducklake
from schemas import ColumnProfile
from scoring.conformal import (
    conformalize_point_forecasts,
    enforce_embargo_constraint,
    validate_conformal_alpha,
)
from scoring.regime import classify_discrete_regimes
from scoring.scorecard import evaluate_composite_scorecard
from scoring.specs import (
    MODEL_KEY_RE,
    SidecarScoreEvaluateRequest,
    SidecarScoreEvaluateResponse,
    SidecarScoreTrainResponse,
    TabularModelFullSpec,
    TemporalRankerTrainRequest,
    validate_scoring_ident,
)
from security import (
    SidecarError,
    resolve_path_under_root,
    validate_lake_table,
    validate_tenant_id,
)
from settings import get_data_root


@dataclass(frozen=True)
class BoosterInferenceResult:
    """Predictions and exact TreeSHAP feature attributions from LightGBM Booster."""

    predictions: np.ndarray
    shap_bias: np.ndarray
    shap_payloads: list[dict[str, Any]]


def _finite_float(val: float) -> float:
    return float(val) if math.isfinite(val) else 0.0


def _read_tenant_lake_df(
    tenant_id: str,
    lake_table: str,
    *,
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> pl.DataFrame:
    """Read all user columns from a tenant's DuckLake table into a Polars DataFrame."""
    valid_tenant = validate_tenant_id(tenant_id)
    valid_table = validate_lake_table(lake_table)
    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)

    with lake_connection(data_root=data_root, catalog_dsn=catalog_dsn) as con:
        if not _table_exists(con, s_raw, valid_table):
            raise SidecarError(
                404,
                "DATASET_NOT_FOUND",
                f"DuckLake table {valid_table!r} not found for tenant {valid_tenant!r}",
            )
        arrow_tbl = con.cursor().sql(f"SELECT * FROM lake.{s_q}.{t_q}").to_arrow_table()

    visible_cols = [c for c in arrow_tbl.column_names if not c.startswith("_ax_")]
    if not visible_cols:
        return pl.DataFrame()
    pl_df = pl.from_arrow(arrow_tbl.select(visible_cols))
    assert isinstance(pl_df, pl.DataFrame)
    return pl_df


def _parse_step_bound(raw: str, dtype: pl.DataType, *, field_name: str) -> Any:
    """Parse a string step boundary to match the native Polars dtype of `time_col`."""
    txt = raw.strip()
    if not txt:
        raise SidecarError(400, "INVALID_ARGUMENT", f"{field_name} must not be empty")
    try:
        if dtype.is_integer():
            return int(txt)
        if dtype.is_float():
            return float(txt)
        if dtype == pl.Date:
            return date.fromisoformat(txt[:10])
        if isinstance(dtype, pl.Datetime):
            norm = txt[:-1] + "+00:00" if txt.endswith("Z") else txt
            dt = datetime.fromisoformat(norm)
            if dtype.time_zone:
                tz = UTC if dtype.time_zone.upper() == "UTC" else ZoneInfo(dtype.time_zone)
                return dt.astimezone(tz) if dt.tzinfo else dt.replace(tzinfo=tz)
            return dt.replace(tzinfo=None) if dt.tzinfo else dt
    except ValueError as exc:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"cannot parse {field_name}={raw!r} as {dtype}: {exc}",
        ) from exc
    return txt


def _extract_feature_matrix(df: pl.DataFrame, feature_cols: Sequence[str]) -> np.ndarray:
    """Extract (n_rows, n_features) float64 matrix preserving NaN for missing values."""
    cols_np: list[np.ndarray] = []
    for f_col in feature_cols:
        valid_c = validate_scoring_ident(f_col, field_name="feature_col")
        if valid_c not in df.schema:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"feature column {valid_c!r} missing from table",
            )
        arr = df[valid_c].cast(pl.Float64, strict=False).to_numpy()
        arr_f = np.asarray(arr, dtype=np.float64)
        arr_f = np.where(np.isfinite(arr_f), arr_f, np.nan)
        cols_np.append(arr_f)
    if not cols_np:
        raise SidecarError(400, "INVALID_ARGUMENT", "feature_cols must not be empty")
    return np.column_stack(cols_np)


def _compute_step_ic_metrics(
    preds: np.ndarray, labels: np.ndarray
) -> tuple[float | None, float | None, float | None]:
    """Compute (spearman_ic, pearson_ic, top_decile_spread) for a single step cross-section."""
    valid_mask = np.isfinite(preds) & np.isfinite(labels)
    p = preds[valid_mask]
    y = labels[valid_mask]
    n = int(p.size)
    if n < 2:
        return None, None, None

    p_std = float(np.std(p))
    y_std = float(np.std(y))
    if p_std < 1e-12 or y_std < 1e-12:
        sp_ic = 0.0
        pr_ic = 0.0
    else:
        sp_res = spearmanr(p, y)
        sp_val = float(sp_res.statistic)
        sp_ic = sp_val if math.isfinite(sp_val) else 0.0
        pr_mat = np.corrcoef(p, y)
        pr_val = float(pr_mat[0, 1])
        pr_ic = pr_val if math.isfinite(pr_val) else 0.0

    bucket_n = max(1, int(round(0.10 * n)))
    order = np.argsort(p, kind="mergesort")
    bottom_mean = float(np.mean(y[order[:bucket_n]]))
    top_mean = float(np.mean(y[order[-bucket_n:]]))
    spread = _finite_float(top_mean - bottom_mean)
    return sp_ic, pr_ic, spread


def _evaluate_validation_window(
    df: pl.DataFrame,
    booster: lgb.Booster,
    *,
    time_col: str,
    feature_cols: Sequence[str],
    label_col: str,
    w_start_raw: str,
    w_end_raw: str,
    window_index: int,
) -> tuple[dict[str, Any], list[float], list[float], list[float]]:
    dtype = df.schema[time_col]
    w_start = _parse_step_bound(w_start_raw, dtype, field_name="validation_window.start")
    w_end = _parse_step_bound(w_end_raw, dtype, field_name="validation_window.end")
    if w_start > w_end:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"validation_windows[{window_index}] start ({w_start_raw!r}) > end ({w_end_raw!r})",
        )

    win_df = df.filter((pl.col(time_col) >= w_start) & (pl.col(time_col) <= w_end))
    label_cast = pl.col(label_col).cast(pl.Float64, strict=False)
    win_df = win_df.filter(
        label_cast.is_not_null() & (~label_cast.is_nan()) & (~label_cast.is_infinite())
    )

    if win_df.height == 0:
        return (
            {
                "window_index": window_index,
                "start_step": w_start_raw,
                "end_step": w_end_raw,
                "eval_rows": 0,
                "eval_steps": 0,
                "rank_ic": 0.0,
                "pearson_ic": 0.0,
                "top_decile_spread": 0.0,
            },
            [],
            [],
            [],
        )

    x_win = _extract_feature_matrix(win_df, feature_cols)
    preds = np.asarray(booster.predict(x_win), dtype=np.float64)
    labels = np.asarray(
        win_df[label_col].cast(pl.Float64, strict=False).to_numpy(), dtype=np.float64
    )

    scored_win = win_df.select([time_col]).with_columns(
        [
            pl.Series("__pred", preds, dtype=pl.Float64),
            pl.Series("__label", labels, dtype=pl.Float64),
        ]
    )

    step_sp_ics: list[float] = []
    step_pr_ics: list[float] = []
    step_spreads: list[float] = []

    for step_part in scored_win.partition_by(time_col, maintain_order=True):
        sp_ic, pr_ic, spread = _compute_step_ic_metrics(
            np.asarray(step_part["__pred"].to_numpy(), dtype=np.float64),
            np.asarray(step_part["__label"].to_numpy(), dtype=np.float64),
        )
        if sp_ic is not None:
            step_sp_ics.append(sp_ic)
        if pr_ic is not None:
            step_pr_ics.append(pr_ic)
        if spread is not None:
            step_spreads.append(spread)

    if not step_sp_ics and win_df.height >= 2:
        sp_ic, pr_ic, spread = _compute_step_ic_metrics(preds, labels)
        if sp_ic is not None:
            step_sp_ics.append(sp_ic)
        if pr_ic is not None:
            step_pr_ics.append(pr_ic)
        if spread is not None:
            step_spreads.append(spread)

    win_rank_ic = _finite_float(float(np.mean(step_sp_ics))) if step_sp_ics else 0.0
    win_pr_ic = _finite_float(float(np.mean(step_pr_ics))) if step_pr_ics else 0.0
    win_spread = _finite_float(float(np.mean(step_spreads))) if step_spreads else 0.0

    n_steps = int(win_df[time_col].n_unique())
    return (
        {
            "window_index": window_index,
            "start_step": w_start_raw,
            "end_step": w_end_raw,
            "eval_rows": int(win_df.height),
            "eval_steps": n_steps,
            "rank_ic": round(win_rank_ic, 8),
            "pearson_ic": round(win_pr_ic, 8),
            "top_decile_spread": round(win_spread, 8),
        },
        step_sp_ics,
        step_pr_ics,
        step_spreads,
    )


def _safe_model_artifact_dir(
    tenant_id: str,
    model_key: str,
    *,
    data_root: Path | None = None,
) -> tuple[Path, Path]:
    """Resolve path-traversal-guarded `<AXPOINT_DATA_ROOT>/models/<tenant_id>/<model_key>`."""
    valid_tenant = validate_tenant_id(tenant_id)
    cleaned_key = model_key.strip()
    if not MODEL_KEY_RE.fullmatch(cleaned_key):
        raise SidecarError(400, "INVALID_ARGUMENT", f"invalid model_key: {model_key!r}")
    root = (data_root or get_data_root()).resolve()
    models_root = (root / "models").resolve()
    target_dir = (models_root / valid_tenant / cleaned_key).resolve()
    if not target_dir.is_relative_to(models_root):
        raise SidecarError(403, "PERMISSION_DENIED", "model directory escapes AXPOINT_DATA_ROOT")
    target_dir.mkdir(parents=True, exist_ok=True)
    return root, target_dir


def train_purged_ranker(
    req: TemporalRankerTrainRequest,
    *,
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> SidecarScoreTrainResponse:
    """Train walk-forward purged LightGBM ranker with strict embargo tail cutoff."""
    if req.embargo_steps < req.horizon_steps:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "embargo_steps must be >= horizon_steps to prevent label leakage",
        )
    if not req.validation_windows:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "at least one out-of-sample validation window is required",
        )

    valid_tenant = validate_tenant_id(req.tenant_id)
    valid_source = validate_lake_table(req.source_table)
    valid_time_col = validate_scoring_ident(req.time_col, field_name="time_col")
    valid_entity_col = validate_scoring_ident(req.entity_col, field_name="entity_col")
    valid_label_col = validate_scoring_ident(req.label_col, field_name="label_col")
    valid_features = [validate_scoring_ident(c, field_name="feature_col") for c in req.feature_cols]
    if req.group_col is not None:
        validate_scoring_ident(req.group_col, field_name="group_col")

    df = _read_tenant_lake_df(
        valid_tenant, valid_source, data_root=data_root, catalog_dsn=catalog_dsn
    )
    if df.height == 0:
        raise SidecarError(422, "INVALID_ARGUMENT", f"source table {valid_source!r} is empty")

    required_cols = [valid_time_col, valid_entity_col, valid_label_col, *valid_features]
    if req.group_col is not None:
        required_cols.append(req.group_col)
    missing = [c for c in required_cols if c not in df.schema]
    if missing:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"columns missing from source_table {valid_source!r}: {missing}",
        )

    # Sort deterministically for bit-exact LightGBM reproducibility across runs
    df = df.filter(pl.col(valid_time_col).is_not_null()).sort([valid_time_col, valid_entity_col])

    time_dtype = df.schema[valid_time_col]
    cutoff_val = _parse_step_bound(
        req.train_end_step, time_dtype, field_name="train_end_step"
    )

    for idx, (w_start_raw, w_end_raw) in enumerate(req.validation_windows):
        w_start_val = _parse_step_bound(
            w_start_raw, time_dtype, field_name=f"validation_windows[{idx}].start"
        )
        w_end_val = _parse_step_bound(
            w_end_raw, time_dtype, field_name=f"validation_windows[{idx}].end"
        )
        if w_start_val > w_end_val:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"validation_windows[{idx}] start ({w_start_raw!r}) > end ({w_end_raw!r})",
            )
        if w_start_val <= cutoff_val:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"validation_windows[{idx}] start ({w_start_raw!r}) must be strictly after "
                f"train_end_step ({req.train_end_step!r})",
            )

    # Candidate pre-embargo steps depend ONLY on history <= train_end_step (zero lookahead!)
    candidate_steps = (
        df.filter(pl.col(valid_time_col) <= cutoff_val)
        .select(pl.col(valid_time_col).unique().sort())
        .to_series()
        .to_list()
    )
    if len(candidate_steps) <= req.embargo_steps:
        raise SidecarError(
            422,
            "INVALID_ARGUMENT",
            f"insufficient distinct steps ({len(candidate_steps)}) <= train_end_step "
            f"to purge embargo_steps={req.embargo_steps}",
        )

    purged_steps = candidate_steps[-req.embargo_steps :]
    retained_steps = candidate_steps[: -req.embargo_steps]

    embargo_dropped_rows = int(
        df.filter(pl.col(valid_time_col).is_in(purged_steps)).height
    )

    label_float = pl.col(valid_label_col).cast(pl.Float64, strict=False)
    train_df = df.filter(pl.col(valid_time_col).is_in(retained_steps)).filter(
        label_float.is_not_null() & (~label_float.is_nan()) & (~label_float.is_infinite())
    )
    purged_train_rows = int(train_df.height)
    if purged_train_rows < 2:
        raise SidecarError(
            422,
            "INVALID_ARGUMENT",
            f"insufficient valid training rows ({purged_train_rows}) after embargo purge",
        )

    x_train = _extract_feature_matrix(train_df, valid_features)
    y_train = np.asarray(
        train_df[valid_label_col].cast(pl.Float64, strict=False).to_numpy(),
        dtype=np.float64,
    )

    seed32 = int(req.deterministic_seed) & 0x7FFF_FFFF
    params: dict[str, Any] = {
        "objective": "regression",
        "metric": "l2",
        "learning_rate": 0.05,
        "num_leaves": min(31, max(3, purged_train_rows // 3)),
        "min_data_in_leaf": max(1, min(10, purged_train_rows // 4)),
        "feature_pre_filter": False,
        "seed": seed32,
        "data_random_seed": seed32,
        "feature_fraction_seed": seed32,
        "bagging_seed": seed32,
        "deterministic": True,
        "force_col_wise": True,
        "num_threads": 1,
        "verbose": -1,
    }
    dtrain = lgb.Dataset(
        x_train,
        label=y_train,
        feature_name=list(valid_features),
        free_raw_data=False,
    )
    booster = lgb.train(params, dtrain, num_boost_round=40)

    window_metrics: list[dict[str, Any]] = []
    all_sp_ics: list[float] = []
    all_pr_ics: list[float] = []
    all_spreads: list[float] = []

    for idx, (w_start_raw, w_end_raw) in enumerate(req.validation_windows):
        w_summary, sp_ics, pr_ics, spreads = _evaluate_validation_window(
            df,
            booster,
            time_col=valid_time_col,
            feature_cols=valid_features,
            label_col=valid_label_col,
            w_start_raw=w_start_raw,
            w_end_raw=w_end_raw,
            window_index=idx,
        )
        window_metrics.append(w_summary)
        all_sp_ics.extend(sp_ics)
        all_pr_ics.extend(pr_ics)
        all_spreads.extend(spreads)

    rank_ic_mean = _finite_float(float(np.mean(all_sp_ics))) if all_sp_ics else 0.0
    pearson_ic_mean = _finite_float(float(np.mean(all_pr_ics))) if all_pr_ics else 0.0
    ic_std = _finite_float(float(np.std(all_sp_ics))) if len(all_sp_ics) >= 2 else 0.0
    ic_ir = _finite_float(rank_ic_mean / ic_std) if ic_std > 1e-12 else 0.0
    top_decile_spread = _finite_float(float(np.mean(all_spreads))) if all_spreads else 0.0

    root, model_dir = _safe_model_artifact_dir(
        valid_tenant, req.model_key, data_root=data_root
    )
    artifact_file = model_dir / f"{uuid.uuid4().hex}.lgb.txt"
    booster.save_model(str(artifact_file))
    artifact_relpath = artifact_file.relative_to(root).as_posix()

    metrics_json: dict[str, Any] = {
        "rank_ic_mean": round(rank_ic_mean, 8),
        "pearson_ic_mean": round(pearson_ic_mean, 8),
        "ic_std": round(ic_std, 8),
        "ic_ir": round(ic_ir, 8),
        "top_decile_spread": round(top_decile_spread, 8),
        "purged_train_rows": purged_train_rows,
        "embargo_dropped_rows": embargo_dropped_rows,
        "retained_step_count": len(retained_steps),
        "purged_step_count": len(purged_steps),
        "horizon_steps": req.horizon_steps,
        "embargo_steps": req.embargo_steps,
        "train_end_step": req.train_end_step,
        "feature_names": list(valid_features),
        "window_metrics": window_metrics,
    }

    return SidecarScoreTrainResponse(
        artifact_relpath=artifact_relpath,
        purged_train_rows=purged_train_rows,
        embargo_dropped_rows=embargo_dropped_rows,
        metrics_json=metrics_json,
    )


def _resolve_model_artifact_path(
    tenant_id: str,
    artifact_relpath: str,
    *,
    data_root: Path | None = None,
) -> Path:
    """Resolve and authorize a model artifact path strictly under AXPOINT_DATA_ROOT/models."""
    valid_tenant = validate_tenant_id(tenant_id)
    root = (data_root or get_data_root()).resolve()
    models_root = (root / "models").resolve()
    resolved = resolve_path_under_root(
        artifact_relpath,
        data_root=root,
        required_prefix=models_root,
    )
    rel_parts = resolved.relative_to(models_root).parts
    if rel_parts and rel_parts[0] not in {valid_tenant, "shared"}:
        raise SidecarError(
            403,
            "PERMISSION_DENIED",
            "cross-tenant model artifact access is forbidden",
        )
    if not resolved.is_file():
        raise SidecarError(
            404,
            "MODEL_ARTIFACT_NOT_FOUND",
            f"model artifact not found: {artifact_relpath!r}",
        )
    return resolved


def predict_booster_with_shap(
    df: pl.DataFrame,
    *,
    artifact_path: Path,
    feature_cols: Sequence[str],
    top_k: int = 16,
) -> BoosterInferenceResult:
    """Run LightGBM Booster inference and exact TreeSHAP decomposition (pred_contrib=True)."""
    booster = lgb.Booster(model_file=str(artifact_path))
    eff_features = list(feature_cols) if feature_cols else list(booster.feature_name())
    if not eff_features:
        raise SidecarError(400, "INVALID_ARGUMENT", "unable to resolve booster feature columns")

    if df.height == 0:
        return BoosterInferenceResult(
            predictions=np.zeros(0, dtype=np.float64),
            shap_bias=np.zeros(0, dtype=np.float64),
            shap_payloads=[],
        )

    x_mat = _extract_feature_matrix(df, eff_features)
    preds = np.asarray(booster.predict(x_mat), dtype=np.float64)
    contribs = np.asarray(booster.predict(x_mat, pred_contrib=True), dtype=np.float64)
    if contribs.ndim == 1:
        contribs = contribs.reshape(1, -1)

    expected_cols = len(eff_features) + 1
    if contribs.shape != (df.height, expected_cols):
        raise SidecarError(
            500,
            "INTERNAL",
            f"unexpected SHAP shape {contribs.shape}, expected {(df.height, expected_cols)}",
        )

    max_err = float(np.max(np.abs(np.sum(contribs, axis=1) - preds)))
    if not math.isfinite(max_err) or max_err >= 1e-6:
        raise SidecarError(
            500,
            "INTERNAL",
            f"TreeSHAP additivity check failed: max_err={max_err}",
        )

    bias_vec = contribs[:, -1]
    feat_contribs = contribs[:, :-1]
    capped_k = max(1, min(int(top_k), len(eff_features)))
    payloads: list[dict[str, Any]] = []

    for row_idx in range(df.height):
        row_c = feat_contribs[row_idx]
        row_x = x_mat[row_idx]
        order = np.argsort(-np.abs(row_c), kind="mergesort")[:capped_k]
        top_features: list[dict[str, Any]] = []
        for f_idx in order:
            c_val = float(row_c[f_idx])
            x_val = float(row_x[f_idx])
            top_features.append(
                {
                    "feature": eff_features[int(f_idx)],
                    "raw_value": x_val if math.isfinite(x_val) else None,
                    "contribution": c_val,
                    "direction": "POSITIVE" if c_val >= 0.0 else "NEGATIVE",
                }
            )
        payloads.append(
            {
                "ranker_pred": float(preds[row_idx]),
                "shap_bias": float(bias_vec[row_idx]),
                "shap_sum_contributions": float(np.sum(row_c)),
                "shap_top_features": top_features,
            }
        )

    return BoosterInferenceResult(
        predictions=preds,
        shap_bias=bias_vec,
        shap_payloads=payloads,
    )


def _apply_optional_conformal_calibration(
    raw_df: pl.DataFrame,
    work_df: pl.DataFrame,
    req: SidecarScoreEvaluateRequest,
    *,
    time_col: str,
    entity_col: str,
    has_booster: bool,
) -> tuple[pl.DataFrame, float | None]:
    """Attach MAPIE conformal bounds (`pred_lower`, `pred_upper`) when calibration data exists."""
    if req.conformal_alpha is None:
        return work_df, None

    alpha = validate_conformal_alpha(req.conformal_alpha)
    ranker_raw = req.spec_json.get("ranker")
    ranker_dict: dict[str, Any] = ranker_raw if isinstance(ranker_raw, dict) else {}

    raw_horizon = req.spec_json.get("horizon_steps", ranker_dict.get("horizon_steps", 1))
    raw_embargo = req.spec_json.get("embargo_steps", ranker_dict.get("embargo_steps"))
    horizon_steps = int(raw_horizon) if raw_horizon is not None else 1
    embargo_steps = int(raw_embargo) if raw_embargo is not None else horizon_steps
    enforce_embargo_constraint(
        embargo_steps=embargo_steps,
        horizon_steps=horizon_steps,
        context="scoring conformal calibration",
    )

    if work_df.height == 0:
        return work_df, None

    point_col = "ranker_pred" if has_booster else "rank_score"
    y_pred_all = np.asarray(
        work_df[point_col].cast(pl.Float64, strict=False).to_numpy(),
        dtype=np.float64,
    )

    cal_y_true_raw = req.spec_json.get(
        "calibration_y_true", ranker_dict.get("calibration_y_true")
    )
    cal_y_pred_raw = req.spec_json.get(
        "calibration_y_pred", ranker_dict.get("calibration_y_pred")
    )
    if cal_y_true_raw is not None and cal_y_pred_raw is not None:
        y_cal_true = np.asarray(cal_y_true_raw, dtype=np.float64).reshape(-1)
        y_cal_pred = np.asarray(cal_y_pred_raw, dtype=np.float64).reshape(-1)
        if y_cal_true.shape[0] != y_cal_pred.shape[0]:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                "calibration_y_true and calibration_y_pred must have equal length",
            )
        if not np.all(np.isfinite(y_pred_all)):
            raise SidecarError(
                422,
                "INVALID_ARGUMENT",
                "point predictions contain non-finite values during conformal calibration",
            )
        conf_res = conformalize_point_forecasts(
            y_cal_true=y_cal_true,
            y_cal_pred=y_cal_pred,
            y_test_pred=y_pred_all,
            y_test_true=None,
            alpha=alpha,
            horizon_steps=horizon_steps,
            embargo_steps=embargo_steps,
        )
        updated_df = work_df.with_columns(
            [
                pl.Series("pred_lower", conf_res.pred_lower, dtype=pl.Float64),
                pl.Series("pred_upper", conf_res.pred_upper, dtype=pl.Float64),
            ]
        )
        return updated_df, conf_res.empirical_coverage

    raw_label_col = req.spec_json.get("label_col", ranker_dict.get("label_col"))
    if isinstance(raw_label_col, str) and raw_label_col.strip():
        valid_label_col = validate_scoring_ident(raw_label_col, field_name="label_col")
        if valid_label_col in raw_df.schema:
            y_true_all = np.asarray(
                raw_df[valid_label_col].cast(pl.Float64, strict=False).to_numpy(),
                dtype=np.float64,
            )
            finite_mask = np.isfinite(y_true_all) & np.isfinite(y_pred_all)
            min_cal = max(3, int(math.floor(1.0 / min(alpha, 1.0 - alpha))) + 1)
            if int(np.sum(finite_mask)) >= min_cal and np.all(np.isfinite(y_pred_all)):
                order_cols = [time_col]
                if entity_col in raw_df.schema:
                    order_cols.append(entity_col)
                idx_df = (
                    raw_df.select([c for c in order_cols if c in raw_df.schema])
                    .with_columns(pl.Series("__row_idx", np.arange(raw_df.height, dtype=np.int64)))
                    .filter(pl.Series(finite_mask))
                    .sort([c for c in order_cols if c in raw_df.schema])
                )
                ordered_idx: np.ndarray = idx_df["__row_idx"].to_numpy()
                cal_idx: np.ndarray = ordered_idx
                holdout_idx: np.ndarray = np.zeros(0, dtype=np.int64)

                if time_col in idx_df.schema:
                    steps = idx_df[time_col].unique(maintain_order=True).to_list()
                    if len(steps) >= embargo_steps + 3:
                        step_to_pos = {s: i for i, s in enumerate(steps)}
                        step_vals = idx_df[time_col].to_list()
                        cutoff_pos: int | None = None
                        for cand_pos in range(len(steps) - embargo_steps - 1):
                            cnt = sum(1 for s in step_vals if step_to_pos[s] <= cand_pos)
                            if cnt >= min_cal:
                                cutoff_pos = cand_pos
                                break
                        if cutoff_pos is not None:
                            holdout_start = cutoff_pos + embargo_steps + 1
                            cal_mask = np.array(
                                [step_to_pos[s] <= cutoff_pos for s in step_vals], dtype=bool
                            )
                            hold_mask = np.array(
                                [step_to_pos[s] >= holdout_start for s in step_vals], dtype=bool
                            )
                            if int(np.sum(cal_mask)) >= min_cal and int(np.sum(hold_mask)) >= 1:
                                cal_idx = ordered_idx[cal_mask]
                                holdout_idx = ordered_idx[hold_mask]

                if holdout_idx.size == 0 and ordered_idx.size >= min_cal + 1:
                    split_at = max(min_cal, ordered_idx.size // 2)
                    cal_idx = ordered_idx[:split_at]
                    holdout_idx = ordered_idx[split_at:]

                conf_res = conformalize_point_forecasts(
                    y_cal_true=y_true_all[cal_idx],
                    y_cal_pred=y_pred_all[cal_idx],
                    y_test_pred=y_pred_all,
                    y_test_true=None,
                    alpha=alpha,
                    horizon_steps=horizon_steps,
                    embargo_steps=embargo_steps,
                )
                emp_cov = conf_res.empirical_coverage
                if holdout_idx.size > 0:
                    covered = (y_true_all[holdout_idx] >= conf_res.pred_lower[holdout_idx]) & (
                        y_true_all[holdout_idx] <= conf_res.pred_upper[holdout_idx]
                    )
                    emp_cov = float(np.mean(covered))
                updated_df = work_df.with_columns(
                    [
                        pl.Series("pred_lower", conf_res.pred_lower, dtype=pl.Float64),
                        pl.Series("pred_upper", conf_res.pred_upper, dtype=pl.Float64),
                    ]
                )
                return updated_df, emp_cov

    return work_df, None


def evaluate_tabular_score(
    req: SidecarScoreEvaluateRequest,
    *,
    timezone_str: str = "Asia/Shanghai",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> SidecarScoreEvaluateResponse:
    """Evaluate scorecard, discrete regime, and optional LightGBM ranker, committing to DuckLake."""
    valid_tenant = validate_tenant_id(req.tenant_id)
    validate_lake_table(req.input_lake_table)
    validate_lake_table(req.output_lake_table)
    if req.regime_output_lake_table is not None:
        validate_lake_table(req.regime_output_lake_table)

    try:
        full_spec = TabularModelFullSpec.model_validate(req.spec_json)
    except ValidationError as exc:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"invalid spec_json for scoring evaluation: {exc}",
        ) from exc

    has_artifact = bool(req.artifact_relpath.strip())
    if full_spec.scorecard is None and full_spec.regime is None and not has_artifact:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "spec_json must configure at least one of scorecard, regime, or artifact_relpath",
        )

    raw_df = _read_tenant_lake_df(
        valid_tenant,
        req.input_lake_table,
        data_root=data_root,
        catalog_dsn=catalog_dsn,
    )

    time_col = validate_scoring_ident(full_spec.time_col, field_name="time_col")
    entity_col = validate_scoring_ident(full_spec.entity_col, field_name="entity_col")
    group_col = (
        validate_scoring_ident(full_spec.group_col, field_name="group_col")
        if full_spec.group_col is not None
        else None
    )

    booster_res: BoosterInferenceResult | None = None
    ranker_spec = full_spec.effective_ranker_spec()
    if has_artifact:
        artifact_path = _resolve_model_artifact_path(
            valid_tenant, req.artifact_relpath, data_root=data_root
        )
        booster_res = predict_booster_with_shap(
            raw_df,
            artifact_path=artifact_path,
            feature_cols=ranker_spec.feature_cols,
            top_k=ranker_spec.shap_top_k,
        )

    work_df = raw_df
    if full_spec.scorecard is not None:
        sc_res = evaluate_composite_scorecard(
            work_df,
            full_spec.scorecard,
            time_col=time_col,
            entity_col=entity_col,
            group_col=group_col,
            shap_payloads=booster_res.shap_payloads if booster_res is not None else None,
        )
        work_df = sc_res.df
        min_s = float(full_spec.scorecard.min_score)
        max_s = float(full_spec.scorecard.max_score)
    else:
        min_s = 0.0
        max_s = 200.0
        if booster_res is not None:
            preds_series = pl.Series("ranker_pred", booster_res.predictions, dtype=pl.Float64)
            attr_strs = [
                orjson.dumps(
                    {
                        "baseline": 0.0,
                        "unclipped_total": float(booster_res.predictions[i]),
                        "total_score": float(booster_res.predictions[i]),
                        "groups": [],
                        "items": [],
                        **booster_res.shap_payloads[i],
                    }
                ).decode("utf-8")
                for i in range(work_df.height)
            ]
            work_df = work_df.with_columns(
                [
                    pl.lit(0.0, dtype=pl.Float64).alias("baseline_score"),
                    preds_series.alias("unclipped_score"),
                    preds_series.alias("scorecard_score"),
                    preds_series.alias("total_score"),
                    pl.Series("attribution_json", attr_strs, dtype=pl.Utf8),
                ]
            )
        else:
            attr_strs = [
                orjson.dumps(
                    {
                        "baseline": 0.0,
                        "unclipped_total": 0.0,
                        "total_score": 0.0,
                        "groups": [],
                        "items": [],
                    }
                ).decode("utf-8")
                for _ in range(work_df.height)
            ]
            work_df = work_df.with_columns(
                [
                    pl.lit(0.0, dtype=pl.Float64).alias("baseline_score"),
                    pl.lit(0.0, dtype=pl.Float64).alias("unclipped_score"),
                    pl.lit(0.0, dtype=pl.Float64).alias("scorecard_score"),
                    pl.lit(0.0, dtype=pl.Float64).alias("total_score"),
                    pl.Series("attribution_json", attr_strs, dtype=pl.Utf8),
                ]
            )

    if booster_res is not None:
        work_df = work_df.with_columns(
            pl.Series("ranker_pred", booster_res.predictions, dtype=pl.Float64)
        )
        if full_spec.scorecard is not None:
            w = float(ranker_spec.blend_weight)
            if ranker_spec.blend_mode == "RAW":
                blend_expr = (1.0 - w) * pl.col("total_score") + w * pl.col("ranker_pred")
            else:
                part_keys = [time_col] if time_col in work_df.schema else []
                cnt = (
                    pl.col("ranker_pred").count().over(part_keys)
                    if part_keys
                    else pl.col("ranker_pred").count()
                )
                rk = (
                    pl.col("ranker_pred").rank(method="average").over(part_keys)
                    if part_keys
                    else pl.col("ranker_pred").rank(method="average")
                )
                pct = (
                    pl.when(cnt > 1)
                    .then((rk - 1.0) / (cnt.cast(pl.Float64) - 1.0))
                    .otherwise(0.5)
                )
                scaled_rank = min_s + pct * (max_s - min_s)
                blend_expr = (1.0 - w) * pl.col("total_score") + w * scaled_rank
            work_df = work_df.with_columns(blend_expr.cast(pl.Float64).alias("rank_score"))
        else:
            work_df = work_df.with_columns(pl.col("ranker_pred").alias("rank_score"))
    else:
        work_df = work_df.with_columns(
            [
                pl.lit(None, dtype=pl.Float64).alias("ranker_pred"),
                pl.col("total_score").cast(pl.Float64).alias("rank_score"),
            ]
        )

    work_df, empirical_coverage = _apply_optional_conformal_calibration(
        raw_df,
        work_df,
        req,
        time_col=time_col,
        entity_col=entity_col,
        has_booster=booster_res is not None,
    )

    latest_regime: str | None = None
    latest_margin: float | None = None
    regime_schema: list[ColumnProfile] = []

    if full_spec.regime is not None:
        reg_res = classify_discrete_regimes(raw_df, full_spec.regime, time_col=time_col)
        latest_regime = reg_res.latest_regime_code
        latest_margin = reg_res.latest_boundary_margin

        regime_join_cols = reg_res.step_df.select(
            [
                time_col,
                "regime_code",
                "regime_label",
                "allow_new_entries",
                "boundary_margin",
            ]
        )
        drop_overlap = [
            c
            for c in ("regime_code", "regime_label", "allow_new_entries", "boundary_margin")
            if c in work_df.schema
        ]
        if drop_overlap:
            work_df = work_df.drop(drop_overlap)
        work_df = work_df.join(regime_join_cols, on=time_col, how="left")

        if req.regime_output_lake_table is not None:
            reg_batch_id = f"score_reg_{uuid.uuid4().hex[:12]}"
            reg_sync = _write_df_to_ducklake(
                tenant_id=valid_tenant,
                dataset_id=req.regime_output_lake_table,
                batch_id=reg_batch_id,
                lake_table=req.regime_output_lake_table,
                sync_mode="SNAPSHOT",
                primary_key=[],
                cursor_column=None,
                delete_column=None,
                schema_policy="EVOLVE",
                expected_schema=[],
                quality_rules=[],
                raw_df=reg_res.step_df,
                rows_read=reg_res.step_df.height,
                observed_cursor_to=None,
                stream_offsets={},
                timezone_str=timezone_str,
                data_root=data_root,
                catalog_dsn=catalog_dsn,
            )
            regime_schema = reg_sync.columns_schema

    out_batch_id = f"score_eval_{uuid.uuid4().hex[:12]}"
    out_sync = _write_df_to_ducklake(
        tenant_id=valid_tenant,
        dataset_id=req.output_lake_table,
        batch_id=out_batch_id,
        lake_table=req.output_lake_table,
        sync_mode="SNAPSHOT",
        primary_key=[],
        cursor_column=None,
        delete_column=None,
        schema_policy="EVOLVE",
        expected_schema=[],
        quality_rules=[],
        raw_df=work_df,
        rows_read=work_df.height,
        observed_cursor_to=None,
        stream_offsets={},
        timezone_str=timezone_str,
        data_root=data_root,
        catalog_dsn=catalog_dsn,
    )

    return SidecarScoreEvaluateResponse(
        scored_rows=out_sync.rows_written,
        regime_code=latest_regime,
        boundary_margin=latest_margin,
        snapshot_id=out_sync.snapshot_id,
        schema=out_sync.columns_schema,
        regime_schema=regime_schema,
        empirical_coverage=empirical_coverage,
    )

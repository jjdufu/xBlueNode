from __future__ import annotations

import math
import time
import uuid
from collections import defaultdict, deque
from pathlib import Path
from typing import Any

import lightgbm as lgb
import numpy as np
import pandas as pd  # type: ignore[import-untyped]
import polars as pl
from hierarchicalforecast.core import HierarchicalReconciliation
from hierarchicalforecast.methods import BottomUp, MinTrace, TopDown
from statsforecast import StatsForecast
from statsforecast.models import AutoARIMA, AutoETS, AutoTheta, SeasonalNaive

from lake.catalog import (
    lake_connection,
    quote_lake_table,
    tenant_schema,
    tenant_schema_name,
)
from lake.writer import _table_exists, _write_df_to_ducklake
from schemas import (
    ForecastHierarchyEdgeModel,
    ForecastPointModel,
    ForecastRunRequest,
    ForecastRunResponse,
)
from scoring.conformal import (
    calibrate_split_conformal,
    conformalize_point_forecasts,
    enforce_embargo_constraint,
    validate_conformal_alpha,
)
from scoring.specs import validate_scoring_ident
from security import SidecarError, validate_lake_table, validate_tenant_id


def _read_forecast_table(
    tenant_id: str,
    dataset_name: str,
    *,
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> pd.DataFrame:
    valid_tenant = validate_tenant_id(tenant_id)
    valid_table = validate_lake_table(dataset_name)
    s_raw = tenant_schema_name(valid_tenant)
    s_q = tenant_schema(valid_tenant)
    t_q = quote_lake_table(valid_table)

    with lake_connection(data_root=data_root, catalog_dsn=catalog_dsn) as con:
        if not _table_exists(con, s_raw, valid_table):
            raise SidecarError(
                404,
                "DATASET_NOT_FOUND",
                f"DuckLake dataset {valid_table!r} not found for tenant {valid_tenant!r}",
            )
        arrow_tbl = con.cursor().sql(f"SELECT * FROM lake.{s_q}.{t_q}").to_arrow_table()

    visible_cols = [c for c in arrow_tbl.column_names if not c.startswith("_ax_")]
    tbl = arrow_tbl.select(visible_cols) if visible_cols else arrow_tbl
    return tbl.to_pandas()


def _normalize_time_column(series: pd.Series) -> tuple[pd.Series, str | int, bool]:
    """Normalize time column for StatsForecast and return (normalized_series, freq, is_int)."""
    if pd.api.types.is_integer_dtype(series):
        return series.astype("int64"), 1, True

    if pd.api.types.is_datetime64_any_dtype(series):
        dt = pd.to_datetime(series)
    else:
        # Try numeric integer first, then datetime
        try:
            numeric = pd.to_numeric(series, errors="raise")
            if np.all(np.isfinite(numeric)) and np.all(np.floor(numeric) == numeric):
                return numeric.astype("int64"), 1, True
        except (TypeError, ValueError):
            pass
        try:
            dt = pd.to_datetime(series, errors="raise")
        except Exception as exc:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"unable to parse time column into datetime or integer steps: {exc}",
            ) from exc

    if getattr(dt.dt, "tz", None) is not None:
        dt = dt.dt.tz_convert(None)

    uniq = pd.Series(dt.dropna().unique()).sort_values()
    freq: str = "D"
    if len(uniq) >= 3:
        inferred = pd.infer_freq(uniq)
        if inferred:
            freq = str(inferred)
        else:
            diffs = uniq.diff().dropna()
            med_sec = float(diffs.median().total_seconds())
            if med_sec <= 90:
                freq = "min"
            elif med_sec <= 7200:
                freq = "h"
            elif med_sec <= 86400 * 2:
                freq = "D"
            elif med_sec <= 86400 * 10:
                freq = "W"
            else:
                freq = "MS"
    elif len(uniq) == 2:
        delta_sec = float((uniq.iloc[1] - uniq.iloc[0]).total_seconds())
        freq = "h" if delta_sec <= 7200 else ("W" if delta_sec >= 86400 * 5 else "D")

    return dt, freq, False


def _format_step(val: Any, is_int: bool) -> str:
    if is_int:
        return str(int(val))
    if isinstance(val, pd.Timestamp):
        if val.hour == 0 and val.minute == 0 and val.second == 0:
            return str(val.strftime("%Y-%m-%d"))
        return str(val.isoformat())
    return str(val)


def _build_hierarchy_structure(
    edges: list[ForecastHierarchyEdgeModel],
) -> tuple[dict[str, list[str]], list[str], list[str], pd.DataFrame, dict[str, np.ndarray]]:
    """Validate hierarchy DAG and build (children_map, topo_order, leaves, S_df, tags)."""
    children_map: dict[str, list[str]] = defaultdict(list)
    all_nodes: set[str] = set()
    in_degree: dict[str, int] = defaultdict(int)

    for edge in edges:
        p = edge.parent_id.strip()
        c = edge.child_id.strip()
        if not p or not c or p == c:
            raise SidecarError(400, "INVALID_ARGUMENT", f"invalid hierarchy edge {p!r} -> {c!r}")
        all_nodes.add(p)
        all_nodes.add(c)
        if c not in children_map[p]:
            children_map[p].append(c)
            in_degree[c] += 1
        in_degree.setdefault(p, in_degree.get(p, 0))

    # Topological sort (Kahn's algorithm) to detect cycles and order parents
    queue: deque[str] = deque(sorted(n for n in all_nodes if in_degree.get(n, 0) == 0))
    topo: list[str] = []
    indeg_mut = dict(in_degree)
    while queue:
        u = queue.popleft()
        topo.append(u)
        for v in children_map.get(u, []):
            indeg_mut[v] -= 1
            if indeg_mut[v] == 0:
                queue.append(v)

    if len(topo) != len(all_nodes):
        raise SidecarError(400, "INVALID_ARGUMENT", "hierarchy_edges contains a cycle")

    leaves = sorted(n for n in all_nodes if not children_map.get(n))
    parents = [n for n in topo if children_map.get(n)]
    if not leaves:
        raise SidecarError(400, "INVALID_ARGUMENT", "hierarchy_edges has no leaf nodes")

    # Compute descendant leaves per node (bottom-up along reversed topo order)
    desc_leaves: dict[str, set[str]] = {}
    for n in reversed(topo):
        if n in leaves:
            desc_leaves[n] = {n}
        else:
            acc: set[str] = set()
            for ch in children_map[n]:
                acc |= desc_leaves[ch]
            desc_leaves[n] = acc

    ordered_nodes = parents + leaves
    s_data: dict[str, Any] = {"unique_id": ordered_nodes}
    for leaf in leaves:
        s_data[leaf] = [1.0 if leaf in desc_leaves[n] else 0.0 for n in ordered_nodes]
    s_df = pd.DataFrame(s_data)

    tags: dict[str, np.ndarray] = {}
    for p in parents:
        tags[f"agg_{p}"] = np.array([p], dtype=object)
    tags["bottom"] = np.array(leaves, dtype=object)

    return dict(children_map), topo, leaves, s_df, tags


def _synthesize_missing_hierarchy_parents(
    df: pd.DataFrame,
    children_map: dict[str, list[str]],
    topo: list[str],
) -> pd.DataFrame:
    """Populate missing parent aggregate series by summing child series per timestamp."""
    existing_ids = set(df["unique_id"].astype(str).unique().tolist())
    frames_by_id: dict[str, pd.DataFrame] = {
        str(uid): grp[["ds", "y"]].copy()
        for uid, grp in df.groupby("unique_id", sort=False)
    }

    for node in reversed(topo):
        children = children_map.get(node, [])
        if not children or node in existing_ids:
            continue
        missing_ch = [c for c in children if c not in frames_by_id]
        if missing_ch:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"hierarchy node {node!r} references missing series: {missing_ch}",
            )
        merged = pd.concat([frames_by_id[c] for c in children], ignore_index=True)
        agg = merged.groupby("ds", as_index=False)["y"].sum()
        frames_by_id[node] = agg

    out_parts: list[pd.DataFrame] = []
    for uid, sub in frames_by_id.items():
        part = sub.copy()
        part["unique_id"] = uid
        out_parts.append(part[["unique_id", "ds", "y"]])
    return pd.concat(out_parts, ignore_index=True).sort_values(["unique_id", "ds"]).reset_index(
        drop=True
    )


def _compute_max_reconciliation_error(
    pred_df: pd.DataFrame,
    value_col: str,
    children_map: dict[str, list[str]],
) -> float:
    if not children_map or pred_df.empty:
        return 0.0
    lookup: dict[tuple[str, Any], float] = {
        (str(row["unique_id"]), row["ds"]): float(row[value_col])
        for row in pred_df[["unique_id", "ds", value_col]].to_dict(orient="records")
    }
    steps = pred_df["ds"].unique().tolist()
    max_err = 0.0
    for p, ch_list in children_map.items():
        for st in steps:
            if (p, st) not in lookup:
                continue
            p_val = lookup[(p, st)]
            c_sum = sum(lookup.get((c, st), 0.0) for c in ch_list)
            err = abs(p_val - c_sum)
            if err > max_err:
                max_err = err
    return float(max_err)


def _make_lgb_lag_features(values: np.ndarray, n_lags: int) -> tuple[np.ndarray, np.ndarray]:
    xs: list[list[float]] = []
    ys: list[float] = []
    for idx in range(n_lags, len(values)):
        window = values[idx - n_lags : idx]
        feats = [
            *window.tolist(),
            float(np.mean(window)),
            float(np.std(window)),
            float(idx),
        ]
        xs.append(feats)
        ys.append(float(values[idx]))
    return np.asarray(xs, dtype=np.float64), np.asarray(ys, dtype=np.float64)


def _forecast_lightgbm_conformal(
    df: pd.DataFrame,
    *,
    horizon_steps: int,
    embargo_steps: int,
    alpha: float,
    freq: str | int,
    is_int: bool,
    random_seed: int,
) -> tuple[pd.DataFrame, pd.DataFrame, float | None]:
    """Run LightGBM multi-step forecast + MAPIE SplitConformalRegressor per entity."""
    enforce_embargo_constraint(
        embargo_steps=embargo_steps,
        horizon_steps=horizon_steps,
        context="LIGHTGBM_CONFORMAL forecast",
    )
    rng_seed = int(random_seed) & 0x7FFF_FFFF

    hat_rows: list[dict[str, Any]] = []
    fitted_rows: list[dict[str, Any]] = []
    coverages: list[float] = []

    for uid, grp in df.groupby("unique_id", sort=True):
        grp_s = grp.sort_values("ds").reset_index(drop=True)
        y_vals = grp_s["y"].to_numpy(dtype=np.float64)
        ds_vals = grp_s["ds"].tolist()
        n = len(y_vals)
        if n < 8:
            raise SidecarError(
                422,
                "INVALID_ARGUMENT",
                f"entity {uid!r} has only {n} points; LIGHTGBM_CONFORMAL requires >= 8",
            )

        n_lags = min(6, max(2, n // 4))
        x_all, y_all = _make_lgb_lag_features(y_vals, n_lags)
        n_samples = x_all.shape[0]
        min_cal = int(math.floor(1.0 / min(alpha, 1.0 - alpha))) + 1
        cal_size = max(min_cal, n_samples // 3)
        if cal_size > n_samples - 3:
            cal_size = max(3, n_samples - 3)
        train_end = n_samples - cal_size - embargo_steps
        if train_end < 3:
            train_end = max(3, n_samples - cal_size)
            x_train, y_train = x_all[:train_end], y_all[:train_end]
            x_cal, y_cal = x_all[train_end:], y_all[train_end:]
        else:
            x_train, y_train = x_all[:train_end], y_all[:train_end]
            x_cal, y_cal = x_all[train_end + embargo_steps :], y_all[train_end + embargo_steps :]
            if x_cal.shape[0] < min_cal:
                x_cal, y_cal = x_all[-min_cal:], y_all[-min_cal:]

        model = lgb.LGBMRegressor(
            n_estimators=40,
            learning_rate=0.08,
            num_leaves=min(15, max(3, len(y_train) // 2)),
            min_child_samples=1,
            random_state=rng_seed,
            deterministic=True,
            n_jobs=1,
            verbose=-1,
        )
        model.fit(x_train, y_train)

        # In-sample fitted predictions for hierarchical MinT residuals
        insample_preds = model.predict(x_all)
        for idx_s in range(n_samples):
            fitted_rows.append(
                {
                    "unique_id": str(uid),
                    "ds": ds_vals[idx_s + n_lags],
                    "y": float(y_all[idx_s]),
                    "LIGHTGBM_CONFORMAL": float(insample_preds[idx_s]),
                }
            )

        # Roll forward horizon_steps autoregressively
        hist_buf = list(y_vals.tolist())
        last_ds = ds_vals[-1]
        future_x: list[list[float]] = []
        future_ds: list[Any] = []
        step_preds: list[float] = []

        for h in range(1, horizon_steps + 1):
            win = np.asarray(hist_buf[-n_lags:], dtype=np.float64)
            feat = [
                *win.tolist(),
                float(np.mean(win)),
                float(np.std(win)),
                float(n + h - 1),
            ]
            future_x.append(feat)
            pred_h = float(model.predict(np.asarray([feat], dtype=np.float64))[0])
            step_preds.append(pred_h)
            hist_buf.append(pred_h)
            if is_int:
                future_ds.append(int(last_ds) + h)
            else:
                offset = pd.tseries.frequencies.to_offset(str(freq))
                future_ds.append(pd.Timestamp(last_ds) + offset * h)

        conf_res = calibrate_split_conformal(
            estimator=model,
            x_cal=x_cal,
            y_cal=y_cal,
            x_test=np.asarray(future_x, dtype=np.float64),
            alpha=alpha,
            horizon_steps=horizon_steps,
            embargo_steps=embargo_steps,
            prefit=True,
        )

        # Estimate empirical coverage on second half of calibration residuals
        min_half = int(math.floor(1.0 / min(alpha, 1.0 - alpha))) + 1
        if x_cal.shape[0] >= max(6, min_half * 2):
            mid = x_cal.shape[0] // 2
            cov_check = calibrate_split_conformal(
                estimator=model,
                x_cal=x_cal[:mid],
                y_cal=y_cal[:mid],
                x_test=x_cal[mid:],
                y_test=y_cal[mid:],
                alpha=alpha,
                horizon_steps=horizon_steps,
                embargo_steps=embargo_steps,
                prefit=True,
            )
            if cov_check.empirical_coverage is not None:
                coverages.append(cov_check.empirical_coverage)
        else:
            cal_preds = np.asarray(model.predict(x_cal), dtype=np.float64)
            half_w = float(np.mean(conf_res.pred_upper - conf_res.pred_lower)) / 2.0
            in_band = np.abs(y_cal - cal_preds) <= max(half_w, 1e-9)
            coverages.append(float(np.mean(in_band)))

        for h_idx in range(horizon_steps):
            hat_rows.append(
                {
                    "unique_id": str(uid),
                    "ds": future_ds[h_idx],
                    "LIGHTGBM_CONFORMAL": float(conf_res.y_pred[h_idx]),
                    "pred_lower": float(conf_res.pred_lower[h_idx]),
                    "pred_upper": float(conf_res.pred_upper[h_idx]),
                }
            )

    emp_cov = float(np.mean(coverages)) if coverages else None
    return pd.DataFrame(hat_rows), pd.DataFrame(fitted_rows), emp_cov


def run_forecast(
    req: ForecastRunRequest,
    *,
    tenant_id: str = "default",
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> ForecastRunResponse:
    """Execute StatsForecast / LightGBM-Conformal + HierarchicalForecast MinT reconciliation."""
    t0 = time.perf_counter()
    valid_tenant = validate_tenant_id(tenant_id)
    valid_dataset = validate_lake_table(req.dataset_name)
    time_col = validate_scoring_ident(req.time_col, field_name="time_col")
    entity_col = validate_scoring_ident(req.entity_col, field_name="entity_col")
    value_col = validate_scoring_ident(req.value_col, field_name="value_col")

    if req.output_dataset is not None:
        validate_lake_table(req.output_dataset)

    if req.conformal_alpha is not None:
        validate_conformal_alpha(req.conformal_alpha)

    if req.model_kind == "LIGHTGBM_CONFORMAL" or req.conformal_alpha is not None:
        enforce_embargo_constraint(
            embargo_steps=req.embargo_steps,
            horizon_steps=req.horizon_steps,
            context=f"forecast ({req.model_kind})",
        )

    raw_df = _read_forecast_table(
        valid_tenant,
        valid_dataset,
        data_root=data_root,
        catalog_dsn=catalog_dsn,
    )
    if raw_df.empty:
        raise SidecarError(422, "INVALID_ARGUMENT", f"dataset {valid_dataset!r} is empty")

    for col in (time_col, entity_col, value_col):
        if col not in raw_df.columns:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"column {col!r} missing from dataset {valid_dataset!r}",
            )

    norm_ds, freq, is_int = _normalize_time_column(raw_df[time_col])
    sf_df = pd.DataFrame(
        {
            "unique_id": raw_df[entity_col].astype(str),
            "ds": norm_ds,
            "y": pd.to_numeric(raw_df[value_col], errors="coerce"),
        }
    ).dropna(subset=["unique_id", "ds", "y"])

    if sf_df.empty:
        raise SidecarError(422, "INVALID_ARGUMENT", "no valid numeric observations in dataset")

    # Deduplicate any duplicate (unique_id, ds) deterministically
    sf_df = (
        sf_df.groupby(["unique_id", "ds"], as_index=False)["y"]
        .mean()
        .sort_values(["unique_id", "ds"])
        .reset_index(drop=True)
    )

    children_map: dict[str, list[str]] = {}
    s_df: pd.DataFrame | None = None
    tags: dict[str, np.ndarray] | None = None

    if req.hierarchy_edges:
        children_map, topo, _leaves, s_df, tags = _build_hierarchy_structure(req.hierarchy_edges)
        sf_df = _synthesize_missing_hierarchy_parents(sf_df, children_map, topo)

    season_len = int(req.season_length or (7 if freq == "D" else (24 if freq == "h" else 1)))
    min_len = int(sf_df.groupby("unique_id")["y"].count().min())
    if min_len <= season_len:
        season_len = max(1, min_len // 2)

    empirical_coverage: float | None = None
    model_col_name: str
    hat_df: pd.DataFrame
    fitted_df: pd.DataFrame | None = None

    if req.model_kind == "LIGHTGBM_CONFORMAL":
        alpha = float(req.conformal_alpha or 0.1)
        hat_df, fitted_df, empirical_coverage = _forecast_lightgbm_conformal(
            sf_df,
            horizon_steps=req.horizon_steps,
            embargo_steps=req.embargo_steps,
            alpha=alpha,
            freq=freq,
            is_int=is_int,
            random_seed=req.random_seed,
        )
        model_col_name = "LIGHTGBM_CONFORMAL"
    else:
        sf_model: Any
        if req.model_kind == "AUTO_ARIMA":
            sf_model = AutoARIMA(season_length=season_len)
        elif req.model_kind == "AUTO_ETS":
            sf_model = AutoETS(season_length=season_len)
        elif req.model_kind == "AUTO_THETA":
            sf_model = AutoTheta(season_length=season_len)
        elif req.model_kind == "SEASONAL_NAIVE":
            sf_model = SeasonalNaive(season_length=season_len)
        else:
            raise SidecarError(400, "INVALID_ARGUMENT", f"unknown model_kind: {req.model_kind!r}")

        model_col_name = sf_model.__class__.__name__
        sf: Any = StatsForecast(models=[sf_model], freq=freq, n_jobs=1)
        need_fitted = bool(
            (req.hierarchy_edges and req.reconciliation != "NONE")
            or req.conformal_alpha is not None
        )
        hat_df = sf.forecast(df=sf_df, h=req.horizon_steps, fitted=need_fitted)
        if need_fitted:
            fitted_df = sf.forecast_fitted_values()

        if req.conformal_alpha is not None and fitted_df is not None:
            alpha = float(req.conformal_alpha)
            lower_map: dict[tuple[str, Any], float] = {}
            upper_map: dict[tuple[str, Any], float] = {}
            covs: list[float] = []

            for uid, f_grp in fitted_df.groupby("unique_id", sort=True):
                f_grp_s = f_grp.sort_values("ds")
                y_true_cal = f_grp_s["y"].to_numpy(dtype=np.float64)
                y_pred_cal = f_grp_s[model_col_name].to_numpy(dtype=np.float64)
                test_sub = hat_df[hat_df["unique_id"] == uid].sort_values("ds")
                y_pred_test = test_sub[model_col_name].to_numpy(dtype=np.float64)

                # Purge trailing embargo_steps from calibration if enough residuals exist
                if len(y_true_cal) > req.embargo_steps + 3:
                    y_true_cal = y_true_cal[: -req.embargo_steps]
                    y_pred_cal = y_pred_cal[: -req.embargo_steps]

                if len(y_true_cal) >= 3 and len(y_pred_test) > 0:
                    c_res = conformalize_point_forecasts(
                        y_cal_true=y_true_cal,
                        y_cal_pred=y_pred_cal,
                        y_test_pred=y_pred_test,
                        alpha=alpha,
                        horizon_steps=req.horizon_steps,
                        embargo_steps=req.embargo_steps,
                    )
                    if c_res.empirical_coverage is not None:
                        covs.append(c_res.empirical_coverage)
                    for ds_val, lo, hi in zip(
                        test_sub["ds"].tolist(),
                        c_res.pred_lower.tolist(),
                        c_res.pred_upper.tolist(),
                        strict=True,
                    ):
                        lower_map[(str(uid), ds_val)] = float(lo)
                        upper_map[(str(uid), ds_val)] = float(hi)

            hat_df["pred_lower"] = [
                lower_map.get((str(r["unique_id"]), r["ds"])) for r in hat_df.to_dict("records")
            ]
            hat_df["pred_upper"] = [
                upper_map.get((str(r["unique_id"]), r["ds"])) for r in hat_df.to_dict("records")
            ]
            if covs:
                empirical_coverage = float(np.mean(covs))

    # Hierarchical Reconciliation
    reconciled_col = model_col_name
    max_reconciliation_error = 0.0
    if (
        req.hierarchy_edges
        and req.reconciliation != "NONE"
        and s_df is not None
        and tags is not None
    ):
        reconciler: Any
        if req.reconciliation == "BOTTOM_UP":
            reconciler = BottomUp()
        elif req.reconciliation == "TOP_DOWN":
            reconciler = TopDown(method="forecast_proportions")
        else:
            reconciler = MinTrace(method="mint_shrink")

        hat_base = hat_df[["unique_id", "ds", model_col_name]].copy()
        y_fit_arg = (
            fitted_df[["unique_id", "ds", "y", model_col_name]].copy()
            if fitted_df is not None
            else None
        )
        try:
            rec_df = HierarchicalReconciliation(reconcilers=[reconciler]).reconcile(
                Y_hat_df=hat_base,
                Y_df=y_fit_arg,
                S_df=s_df,
                tags=tags,
            )
        except Exception:
            # Fallback to MinT-OLS if residuals are identically zero or negative proportions
            rec_df = HierarchicalReconciliation(
                reconcilers=[MinTrace(method="ols")]
            ).reconcile(
                Y_hat_df=hat_base,
                Y_df=y_fit_arg,
                S_df=s_df,
                tags=tags,
            )

        rec_cols = [c for c in rec_df.columns if c.startswith(f"{model_col_name}/")]
        if rec_cols:
            reconciled_col = rec_cols[0]
            # Preserve conformal half-widths centered around reconciled y_hat
            if "pred_lower" in hat_df.columns and "pred_upper" in hat_df.columns:
                merged = hat_df.merge(
                    rec_df[["unique_id", "ds", reconciled_col]],
                    on=["unique_id", "ds"],
                    how="left",
                )
                delta = merged[reconciled_col] - merged[model_col_name]
                merged["pred_lower"] = merged["pred_lower"] + delta
                merged["pred_upper"] = merged["pred_upper"] + delta
                hat_df = merged
            else:
                hat_df = hat_df.merge(
                    rec_df[["unique_id", "ds", reconciled_col]],
                    on=["unique_id", "ds"],
                    how="left",
                )

            max_reconciliation_error = _compute_max_reconciliation_error(
                hat_df, reconciled_col, children_map
            )

    points: list[ForecastPointModel] = []
    out_rows: list[dict[str, Any]] = []
    hat_sorted = hat_df.sort_values(["unique_id", "ds"]).reset_index(drop=True)
    for row in hat_sorted.to_dict(orient="records"):
        uid_s = str(row["unique_id"])
        step_s = _format_step(row["ds"], is_int)
        yhat_val = float(row[reconciled_col])
        if not math.isfinite(yhat_val):
            yhat_val = 0.0
        lo_raw = row.get("pred_lower")
        hi_raw = row.get("pred_upper")
        lo_val = float(lo_raw) if lo_raw is not None and pd.notna(lo_raw) else None
        hi_val = float(hi_raw) if hi_raw is not None and pd.notna(hi_raw) else None
        points.append(
            ForecastPointModel(
                entity_id=uid_s,
                step=step_s,
                y_hat=round(yhat_val, 8),
                pred_lower=round(lo_val, 8) if lo_val is not None else None,
                pred_upper=round(hi_val, 8) if hi_val is not None else None,
            )
        )
        out_rows.append(
            {
                entity_col: uid_s,
                time_col: step_s,
                "y_hat": yhat_val,
                "pred_lower": lo_val,
                "pred_upper": hi_val,
            }
        )

    output_ds_written: str | None = None
    if req.output_dataset and out_rows:
        out_pl = pl.DataFrame(out_rows)
        _write_df_to_ducklake(
            tenant_id=valid_tenant,
            dataset_id=req.output_dataset,
            batch_id=f"fcst_{uuid.uuid4().hex[:12]}",
            lake_table=req.output_dataset,
            sync_mode="SNAPSHOT",
            primary_key=[],
            cursor_column=None,
            delete_column=None,
            schema_policy="EVOLVE",
            expected_schema=[],
            quality_rules=[],
            raw_df=out_pl,
            rows_read=out_pl.height,
            observed_cursor_to=None,
            stream_offsets={},
            data_root=data_root,
            catalog_dsn=catalog_dsn,
        )
        output_ds_written = req.output_dataset

    elapsed_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return ForecastRunResponse(
        run_id=str(uuid.uuid4()),
        model_kind=req.model_kind,
        reconciliation=req.reconciliation,
        empirical_coverage=round(empirical_coverage, 6) if empirical_coverage is not None else None,
        max_reconciliation_error=round(max_reconciliation_error, 12),
        points=points,
        metrics_json={
            "series_count": int(sf_df["unique_id"].nunique()),
            "observation_count": int(len(sf_df)),
            "horizon_steps": req.horizon_steps,
            "embargo_steps": req.embargo_steps,
            "season_length": season_len,
            "reconciled_column": reconciled_col,
        },
        output_dataset=output_ds_written,
        duration_ms=elapsed_ms,
    )

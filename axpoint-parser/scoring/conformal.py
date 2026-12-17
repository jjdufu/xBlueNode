from __future__ import annotations

import math
from dataclasses import dataclass
from typing import Any

import numpy as np
from mapie.regression import SplitConformalRegressor
from sklearn.base import BaseEstimator, RegressorMixin  # type: ignore[import-untyped]

from security import SidecarError


@dataclass(frozen=True)
class ConformalIntervalResult:
    """Distribution-free conformal prediction point estimates and uncertainty bounds."""

    y_pred: np.ndarray
    pred_lower: np.ndarray
    pred_upper: np.ndarray
    alpha: float
    confidence_level: float
    empirical_coverage: float | None
    calibration_size: int


class _IdentityPointEstimator(BaseEstimator, RegressorMixin):  # type: ignore[misc]
    """Prefit identity regressor wrapping pre-computed point predictions for MAPIE."""

    def __init__(self) -> None:
        self.is_fitted_: bool = True
        self.n_features_in_: int = 1

    def fit(self, X: np.ndarray, y: np.ndarray | None = None) -> _IdentityPointEstimator:
        _ = y
        self.is_fitted_ = True
        self.n_features_in_ = int(X.shape[1]) if X.ndim == 2 else 1
        return self

    def predict(self, X: np.ndarray) -> np.ndarray:
        arr = np.asarray(X, dtype=np.float64)
        if arr.ndim == 2:
            return arr[:, 0].astype(np.float64, copy=False)
        return arr.reshape(-1).astype(np.float64, copy=False)


def enforce_embargo_constraint(
    *,
    embargo_steps: int,
    horizon_steps: int,
    context: str = "conformal calibration",
) -> None:
    """Enforce embargo_steps >= horizon_steps to prevent future label leakage."""
    if horizon_steps < 1:
        raise SidecarError(400, "INVALID_ARGUMENT", "horizon_steps must be >= 1")
    if embargo_steps < horizon_steps:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"{context} requires embargo_steps ({embargo_steps}) >= "
            f"horizon_steps ({horizon_steps}) to prevent future leakage",
        )


def validate_conformal_alpha(alpha: float) -> float:
    """Validate conformal significance level alpha in (0.0, 0.5)."""
    val = float(alpha)
    if not math.isfinite(val) or val <= 0.0 or val >= 0.5:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"conformal_alpha must be in (0.0, 0.5), got {alpha!r}",
        )
    return val


def calibrate_split_conformal(
    *,
    estimator: Any,
    x_cal: np.ndarray,
    y_cal: np.ndarray,
    x_test: np.ndarray,
    y_test: np.ndarray | None = None,
    alpha: float = 0.1,
    horizon_steps: int = 1,
    embargo_steps: int = 1,
    prefit: bool = True,
) -> ConformalIntervalResult:
    """Calibrate an estimator with MAPIE SplitConformalRegressor and emit prediction intervals."""
    enforce_embargo_constraint(
        embargo_steps=embargo_steps,
        horizon_steps=horizon_steps,
        context="MAPIE split conformal prediction",
    )
    valid_alpha = validate_conformal_alpha(alpha)
    conf_level = 1.0 - valid_alpha

    x_cal_arr = np.asarray(x_cal, dtype=np.float64)
    y_cal_arr = np.asarray(y_cal, dtype=np.float64).reshape(-1)
    x_test_arr = np.asarray(x_test, dtype=np.float64)

    min_samples_for_alpha = int(math.floor(1.0 / min(valid_alpha, 1.0 - valid_alpha))) + 1
    if x_cal_arr.shape[0] < max(3, min_samples_for_alpha) or y_cal_arr.shape[0] < 3:
        raise SidecarError(
            422,
            "INVALID_ARGUMENT",
            f"at least {max(3, min_samples_for_alpha)} calibration samples are required "
            f"for conformal_alpha={valid_alpha}",
        )
    if x_test_arr.shape[0] == 0:
        raise SidecarError(400, "INVALID_ARGUMENT", "x_test must not be empty")

    conformal = SplitConformalRegressor(
        estimator=estimator,
        confidence_level=conf_level,
        conformity_score="absolute",
        prefit=prefit,
    )
    conformal.conformalize(x_cal_arr, y_cal_arr)
    y_pred_raw, y_pis_raw = conformal.predict_interval(x_test_arr)

    y_pred = np.asarray(y_pred_raw, dtype=np.float64).reshape(-1)
    y_pis = np.asarray(y_pis_raw, dtype=np.float64)
    pred_lower = y_pis[:, 0, 0]
    pred_upper = y_pis[:, 1, 0]

    # Ensure numerical monotonicity lower <= y_hat <= upper
    pred_lower = np.minimum(pred_lower, y_pred)
    pred_upper = np.maximum(pred_upper, y_pred)

    empirical_cov: float | None = None
    if y_test is not None:
        y_test_arr = np.asarray(y_test, dtype=np.float64).reshape(-1)
        if y_test_arr.shape[0] == y_pred.shape[0] and y_test_arr.shape[0] > 0:
            covered = (y_test_arr >= pred_lower) & (y_test_arr <= pred_upper)
            empirical_cov = float(np.mean(covered))

    return ConformalIntervalResult(
        y_pred=y_pred,
        pred_lower=pred_lower,
        pred_upper=pred_upper,
        alpha=valid_alpha,
        confidence_level=conf_level,
        empirical_coverage=empirical_cov,
        calibration_size=int(y_cal_arr.shape[0]),
    )


def conformalize_point_forecasts(
    *,
    y_cal_true: np.ndarray,
    y_cal_pred: np.ndarray,
    y_test_pred: np.ndarray,
    y_test_true: np.ndarray | None = None,
    alpha: float = 0.1,
    horizon_steps: int = 1,
    embargo_steps: int = 1,
) -> ConformalIntervalResult:
    """Wrap pre-computed time-series forecasts with MAPIE SplitConformalRegressor."""
    enforce_embargo_constraint(
        embargo_steps=embargo_steps,
        horizon_steps=horizon_steps,
        context="time-series conformal calibration",
    )
    cal_pred_col = np.asarray(y_cal_pred, dtype=np.float64).reshape(-1, 1)
    cal_true_vec = np.asarray(y_cal_true, dtype=np.float64).reshape(-1)
    test_pred_col = np.asarray(y_test_pred, dtype=np.float64).reshape(-1, 1)

    res = calibrate_split_conformal(
        estimator=_IdentityPointEstimator(),
        x_cal=cal_pred_col,
        y_cal=cal_true_vec,
        x_test=test_pred_col,
        y_test=y_test_true,
        alpha=alpha,
        horizon_steps=horizon_steps,
        embargo_steps=embargo_steps,
        prefit=True,
    )

    min_req = int(math.floor(1.0 / min(res.alpha, 1.0 - res.alpha))) + 1
    if res.empirical_coverage is None and cal_true_vec.shape[0] >= 4:
        mid = cal_true_vec.shape[0] // 2
        if mid >= min_req and (cal_true_vec.shape[0] - mid) >= 1:
            check = calibrate_split_conformal(
                estimator=_IdentityPointEstimator(),
                x_cal=cal_pred_col[:mid],
                y_cal=cal_true_vec[:mid],
                x_test=cal_pred_col[mid:],
                y_test=cal_true_vec[mid:],
                alpha=alpha,
                horizon_steps=horizon_steps,
                embargo_steps=embargo_steps,
                prefit=True,
            )
            emp_cov = check.empirical_coverage
        else:
            half_w = float(np.mean(res.pred_upper - res.pred_lower)) / 2.0
            emp_cov = float(np.mean(np.abs(cal_true_vec - y_cal_pred) <= max(half_w, 1e-9)))
        return ConformalIntervalResult(
            y_pred=res.y_pred,
            pred_lower=res.pred_lower,
            pred_upper=res.pred_upper,
            alpha=res.alpha,
            confidence_level=res.confidence_level,
            empirical_coverage=emp_cov,
            calibration_size=res.calibration_size,
        )

    return res

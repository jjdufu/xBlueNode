from __future__ import annotations

import math
import time
from datetime import UTC, date, datetime
from typing import Any

import duckdb
import numpy as np
from scipy.stats import false_discovery_control
from tigramite import data_processing as pp
from tigramite.independence_tests.parcorr import ParCorr
from tigramite.lpcmci import LPCMCI
from tigramite.pcmci import PCMCI

from lake.catalog import (
    lake_connection,
    quote_lake_col,
    quote_lake_table,
    tenant_schema,
    tenant_schema_name,
)
from schemas import CausalDiscoveredEdge, CausalDiscoverRequest, CausalDiscoverResponse
from scoring.specs import validate_scoring_ident
from security import SidecarError, validate_lake_table, validate_tenant_id


def _coerce_time_step(val: Any) -> float:
    if val is None:
        raise SidecarError(400, "INVALID_ARGUMENT", "time_col contains NULL values")
    if isinstance(val, datetime):
        dt = val.astimezone(UTC) if val.tzinfo is not None else val.replace(tzinfo=UTC)
        return float(dt.timestamp())
    if isinstance(val, date):
        return float(datetime(val.year, val.month, val.day, tzinfo=UTC).timestamp())
    if isinstance(val, (int, float)):
        fval = float(val)
        if not math.isfinite(fval):
            raise SidecarError(400, "INVALID_ARGUMENT", "time_col contains non-finite values")
        return fval
    if isinstance(val, str):
        cleaned = val.strip()
        try:
            dt = datetime.fromisoformat(cleaned.replace("Z", "+00:00"))
            if dt.tzinfo is None:
                dt = dt.replace(tzinfo=UTC)
            return float(dt.timestamp())
        except ValueError:
            try:
                fval = float(cleaned)
                if math.isfinite(fval):
                    return fval
            except ValueError:
                pass
    raise SidecarError(400, "INVALID_ARGUMENT", f"unsupported time_col value: {val!r}")


def _build_ci_test(ci_test_name: str) -> Any:
    key = ci_test_name.strip().upper()
    if key == "PARCORR":
        return ParCorr(significance="analytic")
    if key == "GPDC":
        try:
            from tigramite.independence_tests.gpdc import GPDC
        except Exception as exc:
            raise SidecarError(
                501,
                "ENGINE_NOT_INSTALLED",
                f"GPDC conditional independence test is unavailable: {exc}",
            ) from exc
        return GPDC(significance="analytic")
    raise SidecarError(
        400,
        "INVALID_ARGUMENT",
        f"unsupported ci_test {ci_test_name!r}; expected PARCORR or GPDC",
    )


def _impute_and_validate_matrix(
    raw_rows: list[tuple[Any, ...]],
    var_names: list[str],
    min_samples: int,
) -> np.ndarray:
    n_rows = len(raw_rows)
    if n_rows < min_samples:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"insufficient samples ({n_rows} < required {min_samples})",
        )

    time_vals = [_coerce_time_step(row[0]) for row in raw_rows]
    for idx in range(1, len(time_vals)):
        if time_vals[idx] <= time_vals[idx - 1]:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                "time_col must be strictly monotonically increasing with no duplicates",
            )

    n_vars = len(var_names)
    mat = np.full((n_rows, n_vars), np.nan, dtype=np.float64)
    for r_idx, row in enumerate(raw_rows):
        for c_idx in range(n_vars):
            raw_v = row[c_idx + 1]
            if raw_v is not None:
                try:
                    fval = float(raw_v)
                except (TypeError, ValueError) as exc:
                    raise SidecarError(
                        400,
                        "INVALID_ARGUMENT",
                        f"non-numeric value in variable_col {var_names[c_idx]!r}: {raw_v!r}",
                    ) from exc
                if math.isfinite(fval):
                    mat[r_idx, c_idx] = fval

    x_idx = np.arange(n_rows, dtype=np.float64)
    for c_idx, col_name in enumerate(var_names):
        col = mat[:, c_idx]
        valid_mask = np.isfinite(col)
        valid_cnt = int(np.sum(valid_mask))
        if valid_cnt < min_samples or (valid_cnt / n_rows) < 0.7:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"variable column {col_name!r} has too many missing values ({valid_cnt}/{n_rows})",
            )
        if not np.all(valid_mask):
            mat[:, c_idx] = np.interp(x_idx, x_idx[valid_mask], col[valid_mask])
        if float(np.std(mat[:, c_idx])) < 1e-12:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"degenerate zero-variance variable column: {col_name!r}",
            )

    return mat


def _bh_correct_p_matrix(
    p_matrix: np.ndarray,
    *,
    tau_min: int,
    tau_max: int,
) -> np.ndarray:
    n_vars = p_matrix.shape[0]
    q_matrix = np.ones_like(p_matrix, dtype=np.float64)
    coords: list[tuple[int, int, int]] = []
    pvals: list[float] = []
    for i in range(n_vars):
        for j in range(n_vars):
            for tau in range(tau_min, tau_max + 1):
                if tau == 0 and i == j:
                    continue
                if i == j:
                    continue
                p_val = float(p_matrix[i, j, tau])
                if not math.isfinite(p_val):
                    p_val = 1.0
                coords.append((i, j, tau))
                pvals.append(min(1.0, max(0.0, p_val)))
    if not pvals:
        return q_matrix
    adjusted = false_discovery_control(np.asarray(pvals, dtype=np.float64), method="bh")
    for (i, j, tau), q_val in zip(coords, adjusted, strict=True):
        q_matrix[i, j, tau] = float(q_val)
    return q_matrix


def run_causal_discover(tenant_id: str, req: CausalDiscoverRequest) -> CausalDiscoverResponse:
    """Run Tigramite PCMCI+ / LPCMCI lagged causal discovery on tenant DuckLake panel."""
    t0 = time.perf_counter()
    valid_tenant = validate_tenant_id(tenant_id)
    valid_table = validate_lake_table(req.lake_table)
    valid_time_col = validate_scoring_ident(req.time_col, field_name="time_col")

    if req.tau_min > req.tau_max:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"tau_min ({req.tau_min}) must be <= tau_max ({req.tau_max})",
        )
    if req.run_kind not in {"DISCOVERY_PCMCI", "DISCOVERY_LPCMCI"}:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"invalid discovery run_kind: {req.run_kind!r}",
        )

    valid_vars: list[str] = []
    seen_vars: set[str] = set()
    for col in req.variable_cols:
        vcol = validate_scoring_ident(col, field_name="variable_col")
        if vcol == valid_time_col:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"time_col {valid_time_col!r} cannot also appear in variable_cols",
            )
        if vcol in seen_vars:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"duplicate variable_col: {vcol!r}",
            )
        seen_vars.add(vcol)
        valid_vars.append(vcol)

    if len(valid_vars) < 2:
        raise SidecarError(400, "INVALID_ARGUMENT", "variable_cols must contain at least 2 columns")

    s_name = tenant_schema_name(valid_tenant)
    schema_sql = tenant_schema(valid_tenant)
    table_sql = quote_lake_table(valid_table)
    cols_sql = ", ".join(
        [quote_lake_col(valid_time_col), *(quote_lake_col(c) for c in valid_vars)]
    )

    try:
        with lake_connection(lake_only_dirs=True) as con:
            exists = con.execute(
                "SELECT 1 FROM information_schema.tables "
                "WHERE table_catalog = 'lake' AND table_schema = ? AND table_name = ? LIMIT 1",
                [s_name, valid_table],
            ).fetchone()
            if exists is None:
                raise SidecarError(
                    404,
                    "DATASET_NOT_FOUND",
                    f"DuckLake table {valid_table!r} not found for tenant {valid_tenant!r}",
                )
            raw_rows = con.execute(
                f"SELECT {cols_sql} FROM lake.{schema_sql}.{table_sql}"
            ).fetchall()
    except SidecarError:
        raise
    except duckdb.CatalogException as exc:
        raise SidecarError(
            404,
            "DATASET_NOT_FOUND",
            f"DuckLake table {valid_table!r} not found for tenant {valid_tenant!r}",
        ) from exc
    except duckdb.BinderException as exc:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"invalid column selection in {valid_table!r}: {exc}",
        ) from exc

    min_samples = max(30, 5 * req.tau_max)
    data_matrix = _impute_and_validate_matrix(raw_rows, valid_vars, min_samples)

    np.random.seed(req.random_seed)
    cond_ind_test = _build_ci_test(req.ci_test)
    dataframe = pp.DataFrame(data_matrix, var_names=valid_vars)

    if req.run_kind == "DISCOVERY_PCMCI":
        pcmci = PCMCI(dataframe=dataframe, cond_ind_test=cond_ind_test, verbosity=0)
        res = pcmci.run_pcmciplus(
            tau_min=req.tau_min,
            tau_max=req.tau_max,
            pc_alpha=req.fdr_alpha,
            fdr_method="none",
        )
        q_matrix = _bh_correct_p_matrix(
            np.asarray(res["p_matrix"], dtype=np.float64),
            tau_min=req.tau_min,
            tau_max=req.tau_max,
        )
    else:
        lpcmci = LPCMCI(dataframe=dataframe, cond_ind_test=cond_ind_test, verbosity=0)
        res = lpcmci.run_lpcmci(
            tau_min=req.tau_min,
            tau_max=req.tau_max,
            pc_alpha=req.fdr_alpha,
        )
        q_matrix = _bh_correct_p_matrix(
            np.asarray(res["p_matrix"], dtype=np.float64),
            tau_min=req.tau_min,
            tau_max=req.tau_max,
        )

    graph = res["graph"]
    val_matrix = np.asarray(res["val_matrix"], dtype=np.float64)

    discovered_edges: list[CausalDiscoveredEdge] = []
    n_vars = len(valid_vars)
    for i in range(n_vars):
        for j in range(n_vars):
            if i == j:
                continue
            for tau in range(req.tau_min, req.tau_max + 1):
                link_sym = str(graph[i, j, tau]).strip()
                if link_sym not in {"-->", "o->"}:
                    continue
                q_val = float(q_matrix[i, j, tau])
                if not math.isfinite(q_val) or q_val > req.fdr_alpha:
                    continue
                coeff = float(val_matrix[i, j, tau])
                if not math.isfinite(coeff):
                    continue
                discovered_edges.append(
                    CausalDiscoveredEdge(
                        src_metric=valid_vars[i],
                        dst_metric=valid_vars[j],
                        lag_steps=tau,
                        coefficient=round(coeff, 6),
                        p_value=min(1.0, max(0.0, q_val)),
                        maturity="PROPOSED",
                    )
                )

    discovered_edges.sort(
        key=lambda e: (e.p_value, -abs(e.coefficient), e.src_metric, e.dst_metric, e.lag_steps)
    )
    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return CausalDiscoverResponse(
        sample_count=int(data_matrix.shape[0]),
        edges=discovered_edges,
        duration_ms=duration_ms,
    )

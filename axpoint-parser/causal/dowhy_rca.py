from __future__ import annotations

import math
import random
import time
from typing import Any

import dowhy.gcm as gcm
import duckdb
import networkx as nx  # type: ignore[import-untyped]
import numpy as np
import pandas as pd  # type: ignore[import-untyped]

from lake.catalog import (
    lake_connection,
    quote_lake_col,
    quote_lake_table,
    tenant_schema,
    tenant_schema_name,
)
from schemas import CausalRcaNodeAttribution, CausalRcaRequest, CausalRcaResponse
from scoring.specs import validate_scoring_ident
from security import SidecarError, validate_lake_table, validate_tenant_id


def _load_lake_rows(
    tenant_id: str,
    table_name: str,
    node_cols: list[str],
) -> pd.DataFrame:
    valid_tenant = validate_tenant_id(tenant_id)
    valid_table = validate_lake_table(table_name)
    valid_cols = [validate_scoring_ident(c, field_name="node") for c in node_cols]
    s_name = tenant_schema_name(valid_tenant)
    schema_sql = tenant_schema(valid_tenant)
    table_sql = quote_lake_table(valid_table)
    cols_sql = ", ".join(quote_lake_col(c) for c in valid_cols)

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
            rows = con.execute(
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
            f"invalid columns in {valid_table!r}: {exc}",
        ) from exc

    return pd.DataFrame(rows, columns=valid_cols)


def _rows_to_numeric_df(
    rows: list[dict[str, float]],
    node_cols: list[str],
    *,
    label: str,
) -> pd.DataFrame:
    if not rows:
        raise SidecarError(400, "INVALID_ARGUMENT", f"{label} cannot be empty")
    records: list[dict[str, float]] = []
    for idx, row in enumerate(rows):
        rec: dict[str, float] = {}
        for col in node_cols:
            if col not in row:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"{label}[{idx}] is missing required node column {col!r}",
                )
            val = float(row[col])
            if not math.isfinite(val):
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"{label}[{idx}][{col!r}] contains non-finite value",
                )
            rec[col] = val
        records.append(rec)
    return pd.DataFrame.from_records(records, columns=node_cols)


def run_causal_rca(tenant_id: str, req: CausalRcaRequest) -> CausalRcaResponse:
    """Run DoWhy-GCM counterfactual anomaly or distribution-shift root-cause attribution."""
    t0 = time.perf_counter()
    valid_tenant = validate_tenant_id(tenant_id)

    if req.run_kind not in {"RCA_ANOMALY", "RCA_DISTRIBUTION_SHIFT"}:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            (
                f"invalid RCA run_kind: {req.run_kind!r}; "
                "expected RCA_ANOMALY or RCA_DISTRIBUTION_SHIFT"
            ),
        )
    if not req.dag_edges:
        raise SidecarError(400, "INVALID_ARGUMENT", "dag_edges must be non-empty")

    graph = nx.DiGraph()
    for edge in req.dag_edges:
        src = edge.src.strip()
        dst = edge.dst.strip()
        if not src or not dst or src == dst:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"invalid causal edge: {edge.src!r}->{edge.dst!r}",
            )
        graph.add_edge(src, dst)

    if not nx.is_directed_acyclic_graph(graph):
        raise SidecarError(400, "INVALID_ARGUMENT", "dag_edges must form a directed acyclic graph")

    target_node = req.target_node.strip()
    if target_node not in graph.nodes:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"target_node {target_node!r} is not present in dag_edges",
        )

    node_cols = sorted(str(n) for n in graph.nodes)

    if req.baseline_rows:
        baseline_df = _rows_to_numeric_df(req.baseline_rows, node_cols, label="baseline_rows")
    elif req.lake_table:
        baseline_df = _load_lake_rows(valid_tenant, req.lake_table, node_cols).dropna()
    else:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "either baseline_rows or lake_table must be provided",
        )

    if len(baseline_df) < 10:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"baseline data must have at least 10 rows (got {len(baseline_df)})",
        )

    anomaly_df = _rows_to_numeric_df(req.anomaly_rows, node_cols, label="anomaly_rows")
    if req.run_kind == "RCA_DISTRIBUTION_SHIFT" and len(anomaly_df) < 5:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"RCA_DISTRIBUTION_SHIFT requires at least 5 anomaly_rows (got {len(anomaly_df)})",
        )

    random.seed(req.random_seed)
    np.random.seed(req.random_seed)

    if hasattr(gcm, "config") and hasattr(gcm.config, "disable_progress_bars"):
        gcm.config.disable_progress_bars()

    num_samples = min(1000, max(200, len(baseline_df) * 5))
    raw_stats: dict[str, tuple[float, float | None, float | None]] = {}

    if req.run_kind == "RCA_ANOMALY":
        scm = gcm.InvertibleStructuralCausalModel(graph)
        gcm.auto.assign_causal_mechanisms(
            scm, baseline_df, quality=gcm.auto.AssignmentQuality.GOOD
        )
        gcm.fit(scm, baseline_df)
        raw_attr: dict[Any, np.ndarray] = gcm.attribute_anomalies(
            scm,
            target_node,
            anomaly_df,
            num_distribution_samples=num_samples,
        )
        for node_key, vals in raw_attr.items():
            arr = np.asarray(vals, dtype=np.float64).reshape(-1)
            finite = arr[np.isfinite(arr)]
            if finite.size == 0:
                raw_stats[str(node_key)] = (0.0, None, None)
                continue
            mean_val = float(np.mean(finite))
            if finite.size >= 2:
                se = float(np.std(finite, ddof=1) / math.sqrt(finite.size))
                ci_low = mean_val - 1.96 * se
                ci_high = mean_val + 1.96 * se
            else:
                ci_low = None
                ci_high = None
            raw_stats[str(node_key)] = (mean_val, ci_low, ci_high)
    else:
        prob_scm = gcm.ProbabilisticCausalModel(graph)
        gcm.auto.assign_causal_mechanisms(
            prob_scm, baseline_df, quality=gcm.auto.AssignmentQuality.GOOD
        )
        gcm.fit(prob_scm, baseline_df)
        shift_attr = gcm.distribution_change(
            prob_scm,
            baseline_df,
            anomaly_df,
            target_node,
            num_samples=num_samples,
        )
        shift_map = shift_attr[0] if isinstance(shift_attr, tuple) else shift_attr
        for node_key, score_val in shift_map.items():
            fval = float(score_val)
            raw_stats[str(node_key)] = (fval if math.isfinite(fval) else 0.0, None, None)

    total_abs = sum(abs(val[0]) for val in raw_stats.values())
    attributions: list[CausalRcaNodeAttribution] = []
    for node_name, (contrib, ci_low, ci_high) in raw_stats.items():
        share = min(1.0, max(0.0, abs(contrib) / total_abs)) if total_abs > 1e-12 else 0.0
        attributions.append(
            CausalRcaNodeAttribution(
                node=node_name,
                contribution=round(contrib, 6),
                ci_low=round(ci_low, 6) if ci_low is not None else None,
                ci_high=round(ci_high, 6) if ci_high is not None else None,
                share=round(share, 6),
            )
        )

    attributions.sort(key=lambda item: (-abs(item.contribution), item.node))
    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return CausalRcaResponse(
        target_node=target_node,
        attributions=attributions,
        duration_ms=duration_ms,
    )

from __future__ import annotations

import logging
import math
import time
from pathlib import Path
from typing import Any

import duckdb
import pandas as pd  # type: ignore[import-untyped]
import pyarrow as pa
import splink.comparison_level_library as cll
import splink.comparison_library as cl
from splink import DuckDBAPI, Linker, SettingsCreator, block_on

from er.specs import ValidatedErSpec, validate_er_request
from lake.catalog import (
    lake_connection,
    quote_lake_table,
    tenant_schema,
    tenant_schema_name,
)
from lake.writer import _table_exists
from pii.engine import get_pii_engine
from schemas import (
    ErComparisonRuleModel,
    SidecarErCandidate,
    SidecarErLinkRequest,
    SidecarErLinkResponse,
)
from scoring.specs import validate_scoring_ident
from security import SidecarError

logger = logging.getLogger(__name__)


def _read_lake_arrow_readonly(
    tenant_id: str,
    lake_table: str,
    *,
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> pa.Table:
    """Read a tenant DuckLake table in read-only mode into an in-memory Arrow table."""
    s_raw = tenant_schema_name(tenant_id)
    s_q = tenant_schema(tenant_id)
    t_q = quote_lake_table(lake_table)

    with lake_connection(data_root=data_root, catalog_dsn=catalog_dsn) as con:
        if not _table_exists(con, s_raw, lake_table):
            raise SidecarError(
                404,
                "DATASET_NOT_FOUND",
                f"DuckLake table {lake_table!r} not found for tenant {tenant_id!r}",
            )
        tbl = con.cursor().sql(f"SELECT * FROM lake.{s_q}.{t_q}").to_arrow_table()

    visible_cols = [c for c in tbl.column_names if not c.startswith("_ax_")]
    return tbl.select(visible_cols) if visible_cols else tbl


def _build_splink_comparison(rule: ErComparisonRuleModel) -> Any:
    col = rule.column
    if rule.kind == "EXACT":
        return cl.ExactMatch(col).configure(term_frequency_adjustments=True)

    if rule.kind == "JARO_WINKLER":
        thrs = sorted({float(t) for t in rule.thresholds if 0.0 < float(t) < 1.0}, reverse=True)
        if not thrs:
            thrs = [0.9, 0.7]
        return cl.JaroWinklerAtThresholds(col, thrs)

    if rule.kind == "LEVENSHTEIN":
        thrs_int = sorted({max(1, int(round(t))) for t in rule.thresholds})
        if not thrs_int:
            thrs_int = [1, 2]
        return cl.LevenshteinAtThresholds(col, thrs_int)

    # NUMERIC_TOLERANCE
    tols = sorted({abs(float(t)) for t in rule.thresholds if float(t) >= 0.0})
    if not tols:
        tols = [0.01, 1.0]
    levels: list[Any] = [cll.NullLevel(col)]
    for tol in tols:
        levels.append(cll.AbsoluteDifferenceLevel(col, tol))
    levels.append(cll.ElseLevel())
    return cl.CustomComparison(levels, output_column_name=col)


def _mask_preview_value(val: Any, *, allow_raw_pii: bool, tenant_id: str) -> str | None:
    if val is None:
        return None
    if isinstance(val, float) and math.isnan(val):
        return None
    text = str(val)
    if allow_raw_pii or not text:
        return text
    pii = get_pii_engine()
    return pii.anonymize_text(text, tenant_id=tenant_id)


def _build_inline_frames(
    req: SidecarErLinkRequest,
    spec: ValidatedErSpec,
) -> tuple[list[pd.DataFrame], list[str]]:
    if not req.inline_records:
        raise SidecarError(400, "INVALID_ARGUMENT", "inline_records is empty")

    # Validate all keys in inline records
    for idx, row in enumerate(req.inline_records):
        if spec.unique_id_column not in row:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"inline_records[{idx}] missing unique_id_column {spec.unique_id_column!r}",
            )
        for key in row:
            if key not in {"source_dataset", "_source"}:
                validate_scoring_ident(key, field_name="inline_records key")

    df = pd.DataFrame(req.inline_records)
    if spec.mode == "LINK":
        source_col = "source_dataset" if "source_dataset" in df.columns else (
            "_source" if "_source" in df.columns else None
        )
        if source_col is not None:
            unique_sources = [str(s) for s in df[source_col].dropna().unique().tolist()]
            if len(unique_sources) == 2:
                left_df = df[df[source_col].astype(str) == unique_sources[0]].drop(
                    columns=[source_col]
                )
                right_df = df[df[source_col].astype(str) == unique_sources[1]].drop(
                    columns=[source_col]
                )
                return (
                    [left_df.reset_index(drop=True), right_df.reset_index(drop=True)],
                    unique_sources,
                )
        mid = len(df) // 2
        if mid == 0 or mid >= len(df):
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                "LINK mode with inline_records requires >= 2 records or explicit _source",
            )
        return [
            df.iloc[:mid].reset_index(drop=True),
            df.iloc[mid:].reset_index(drop=True),
        ], ["inline_left", "inline_right"]

    return [df], ["inline"]


def _extract_model_params(linker: Any) -> dict[str, Any]:
    settings_dict = linker._settings_obj.as_dict()
    comp_summaries: list[dict[str, Any]] = []
    for comp in settings_dict.get("comparisons", []):
        levels_out: list[dict[str, Any]] = []
        for lvl in comp.get("comparison_levels", []):
            levels_out.append(
                {
                    "label": lvl.get("label_for_charts"),
                    "m_probability": lvl.get("m_probability"),
                    "u_probability": lvl.get("u_probability"),
                    "is_null_level": bool(lvl.get("is_null_level", False)),
                }
            )
        comp_summaries.append(
            {
                "output_column_name": comp.get("output_column_name"),
                "levels": levels_out,
            }
        )
    return {
        "link_type": settings_dict.get("link_type"),
        "probability_two_random_records_match": settings_dict.get(
            "probability_two_random_records_match"
        ),
        "comparisons": comp_summaries,
    }


def _safe_float(val: Any, default: float = 0.0) -> float:
    if val is None:
        return default
    try:
        f = float(val)
    except (TypeError, ValueError):
        return default
    return f if math.isfinite(f) else default


def run_probabilistic_er(
    req: SidecarErLinkRequest,
    *,
    timeout_sec: int = 60,
    allow_raw_pii: bool = False,
    data_root: Path | None = None,
    catalog_dsn: str | None = None,
) -> SidecarErLinkResponse:
    """Execute Splink Fellegi-Sunter probabilistic record linkage / deduplication on DuckDB."""
    t0 = time.perf_counter()
    spec = validate_er_request(req, timeout_sec=timeout_sec)

    input_frames: list[pd.DataFrame] = []
    source_names: list[str] = []

    if spec.lake_tables:
        for tbl_name in spec.lake_tables:
            arrow_tbl = _read_lake_arrow_readonly(
                spec.tenant_id,
                tbl_name,
                data_root=data_root,
                catalog_dsn=catalog_dsn,
            )
            pdf = arrow_tbl.to_pandas()
            if spec.unique_id_column not in pdf.columns:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"table {tbl_name!r} missing unique_id_column {spec.unique_id_column!r}",
                )
            for comp in spec.comparisons:
                if comp.column not in pdf.columns:
                    raise SidecarError(
                        400,
                        "INVALID_ARGUMENT",
                        f"table {tbl_name!r} missing comparison column {comp.column!r}",
                    )
            input_frames.append(pdf)
            source_names.append(tbl_name)
    else:
        input_frames, source_names = _build_inline_frames(req, spec)

    total_rows = sum(len(df) for df in input_frames)
    if total_rows < 2:
        lt = "dedupe_only" if spec.mode == "DEDUPE" else "link_only"
        return SidecarErLinkResponse(
            pairs_evaluated=0,
            candidates=[],
            model_params_json={"link_type": lt},
            duration_ms=max(0, int((time.perf_counter() - t0) * 1000)),
        )

    # Ensure unique_id and string-compared columns have consistent DuckDB VARCHAR types
    # (prevents Binder Error: levenshtein(BIGINT, BIGINT) when numeric IDs are inferred as BIGINT).
    for df in input_frames:
        df[spec.unique_id_column] = df[spec.unique_id_column].astype(str)
        for comp in spec.comparisons:
            if comp.column not in df.columns:
                continue
            if comp.kind in {"JARO_WINKLER", "LEVENSHTEIN", "EXACT"}:
                df[comp.column] = df[comp.column].map(
                    lambda v: None if pd.isna(v) else str(v)
                )
            elif comp.kind == "NUMERIC_TOLERANCE":
                df[comp.column] = pd.to_numeric(df[comp.column], errors="coerce")

    link_type = "link_only" if spec.mode == "LINK" else "dedupe_only"
    splink_comparisons = [_build_splink_comparison(c) for c in spec.comparisons]
    splink_blocking: list[Any] = [block_on(*cols) for cols in spec.blocking_columns]

    # Calibrated initial prior so tiny datasets don't get crushed by 1e-4 default prior
    init_prior = min(0.15, max(0.0001, 1.0 / max(total_rows, 2)))

    settings = SettingsCreator(
        link_type=link_type,  # type: ignore[arg-type]
        unique_id_column_name=spec.unique_id_column,
        comparisons=splink_comparisons,
        blocking_rules_to_generate_predictions=splink_blocking,
        probability_two_random_records_match=init_prior,
        retain_intermediate_calculation_columns=True,
        retain_matching_columns=True,
        max_iterations=25,
    )

    mem_con = duckdb.connect(":memory:")
    try:
        db_api = DuckDBAPI(mem_con)
        splink_tables = [
            db_api.register(frame, table_name=f"er_src_{idx}_{src}")
            for idx, (frame, src) in enumerate(zip(input_frames, source_names, strict=True))
        ]
        linker_input: Any = splink_tables[0] if len(splink_tables) == 1 else splink_tables
        linker = Linker(linker_input, settings, log_level=40)

        max_u_pairs = min(100_000, max(100, total_rows * (total_rows - 1) // 2))
        linker.training.estimate_u_using_random_sampling(
            max_pairs=max_u_pairs,
            seed=spec.random_seed,
        )

        # Estimate EM parameters across specified blocking rules, plus non-blocking comparison cols
        em_rules: list[Any] = list(splink_blocking)
        blocked_flat = {c for cols in spec.blocking_columns for c in cols}
        for comp in spec.comparisons:
            if comp.column not in blocked_flat:
                em_rules.append(block_on(comp.column))
        # Ensure blocked columns themselves can also receive EM updates if >1 comparison exists
        if len(spec.comparisons) >= 2:
            for comp in spec.comparisons:
                if comp.column in blocked_flat:
                    other_cols = [c.column for c in spec.comparisons if c.column != comp.column]
                    if other_cols:
                        em_rules.append(block_on(other_cols[0]))

        seen_rule_sql: set[str] = set()
        for rule in em_rules:
            try:
                rule_sql = str(getattr(rule, "blocking_rule_sql", repr(rule)))
                if rule_sql in seen_rule_sql:
                    continue
                seen_rule_sql.add(rule_sql)
                linker.training.estimate_parameters_using_expectation_maximisation(rule)
            except Exception as exc:
                logger.debug("Skipping EM pass on %s: %s", rule, exc)

        # Evaluate all pairs above 0.0 so we know pairs_evaluated, then filter by match_threshold
        all_preds: Any = linker.inference.predict(threshold_match_probability=0.0)
        all_df = all_preds.as_pandas_dataframe()
        pairs_evaluated = int(len(all_df))

        cluster_map: dict[tuple[str, str], str] = {}
        if pairs_evaluated > 0:
            clusters: Any = linker.clustering.cluster_pairwise_predictions_at_threshold(
                all_preds,
                threshold_match_probability=spec.match_threshold,
            )
            cluster_df = clusters.as_pandas_dataframe()
            for row in cluster_df.to_dict(orient="records"):
                src_ds = str(row.get("source_dataset") or source_names[0])
                uid_val = str(row.get(spec.unique_id_column) or "")
                cid_val = str(row.get("cluster_id") or uid_val)
                cluster_map[(src_ds, uid_val)] = cid_val

        filtered_df = (
            all_df[all_df["match_probability"] >= spec.match_threshold]
            .sort_values(by=["match_probability", "match_weight"], ascending=[False, False])
            .head(spec.max_candidates)
        )

        id_l_col = f"{spec.unique_id_column}_l"
        id_r_col = f"{spec.unique_id_column}_r"
        candidates: list[SidecarErCandidate] = []

        for row in filtered_df.to_dict(orient="records"):
            left_src = str(row.get("source_dataset_l") or source_names[0])
            right_src = str(row.get("source_dataset_r") or source_names[-1])
            left_key = str(row.get(id_l_col) or "")
            right_key = str(row.get(id_r_col) or "")

            cid = (
                cluster_map.get((left_src, left_key))
                or cluster_map.get((right_src, right_key))
                or f"cl_{left_key}_{right_key}"
            )

            field_factors: list[dict[str, Any]] = []
            for comp in spec.comparisons:
                c = comp.column
                gamma_val = row.get(f"gamma_{c}")
                mw_val = _safe_float(row.get(f"mw_{c}"), 0.0)
                tf_adj_raw = row.get(f"mw_tf_adj_{c}")
                tf_adj = _safe_float(tf_adj_raw, 0.0) if tf_adj_raw is not None else 0.0
                total_field_mw = mw_val + tf_adj
                bayes_factor = 2.0 ** max(min(total_field_mw, 30.0), -30.0)
                field_factors.append(
                    {
                        "column": c,
                        "kind": comp.kind,
                        "gamma_level": int(gamma_val) if gamma_val is not None else None,
                        "match_weight": round(mw_val, 6),
                        "tf_adjustment": round(tf_adj, 6),
                        "bayes_factor": round(bayes_factor, 6),
                        "left_preview": _mask_preview_value(
                            row.get(f"{c}_l"),
                            allow_raw_pii=allow_raw_pii,
                            tenant_id=spec.tenant_id,
                        ),
                        "right_preview": _mask_preview_value(
                            row.get(f"{c}_r"),
                            allow_raw_pii=allow_raw_pii,
                            tenant_id=spec.tenant_id,
                        ),
                    }
                )

            m_prob = max(0.0, min(1.0, _safe_float(row.get("match_probability"), 0.0)))
            m_weight = _safe_float(row.get("match_weight"), 0.0)

            candidates.append(
                SidecarErCandidate(
                    left_source=left_src,
                    left_key=left_key,
                    right_source=right_src,
                    right_key=right_key,
                    match_probability=round(m_prob, 6),
                    match_weight=round(m_weight, 6),
                    cluster_id=cid,
                    bayes_breakdown={
                        "prior_probability": init_prior,
                        "auto_merge": m_prob >= spec.auto_merge_threshold,
                        "fields": field_factors,
                    },
                )
            )

        model_params = _extract_model_params(linker)
    finally:
        mem_con.close()

    elapsed_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return SidecarErLinkResponse(
        pairs_evaluated=pairs_evaluated,
        candidates=candidates,
        model_params_json=model_params,
        duration_ms=elapsed_ms,
    )

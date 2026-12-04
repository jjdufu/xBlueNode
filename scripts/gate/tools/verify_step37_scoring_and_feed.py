#!/usr/bin/env python3
"""Step 37 end-to-end verification tool for tabular scoring, purged embargo ranker,
PROPOSED model governance isolation, and EXTENSION_FEED pack gate."""

from __future__ import annotations

import argparse
import csv
import io
import json
import math
import os
import random
import sys
import uuid
from typing import Any

import httpx


def _fail(assertion: str, detail: str) -> None:
    print(f"VERIFY step37 FAIL [{assertion}]: {detail}", file=sys.stderr)
    raise SystemExit(1)


def _seed_panel_csv_bytes(*, spike_at_65: float) -> bytes:
    """Generate deterministic domain-neutral 95-step x 6-entity CSV bytes."""
    rng = random.Random(20260537)
    horizon = 20
    total_steps = 95
    entities = 6

    shocks = [rng.gauss(0.0, 0.02) for _ in range(total_steps + horizon + 4)]
    shocks[65] += spike_at_65

    feats: dict[tuple[int, int], tuple[float, float, float]] = {}
    step_contrib: dict[tuple[int, int], float] = {}
    for s in range(total_steps + horizon + 2):
        for e in range(entities):
            f_eff = rng.gauss(0.25 * (e - 2.5), 0.5)
            f_thr = rng.gauss(0.0, 0.7)
            f_cost = abs(rng.gauss(0.0, 1.0)) + 1.0 + 0.15 * e
            feats[(s, e)] = (f_eff, f_thr, f_cost)
            step_contrib[(s, e)] = 0.05 * f_eff - 0.03 * f_thr + shocks[s]

    buf = io.StringIO()
    writer = csv.writer(buf)
    writer.writerow(
        [
            "step_key",
            "entity_key",
            "group_key",
            "efficiency_ratio",
            "throughput_growth",
            "relative_cost_metric",
            "utilization_flag",
            "stress_index",
            "forward_gain",
        ]
    )
    for s in range(total_steps):
        stress = 0.7 + 1.6 * math.sin(s / 8.0)
        if s >= 65 and spike_at_65 != 0.0:
            stress += spike_at_65
        for e in range(entities):
            f_eff, f_thr, f_cost = feats[(s, e)]
            fwd_sum = sum(step_contrib[(s + k, e)] for k in range(1, horizon + 1))
            fwd_gain = 0.60 * f_eff - 0.40 * f_thr + fwd_sum
            eff_cell = "" if (s == 2 and e == 0) else f"{f_eff:.8f}"
            writer.writerow(
                [
                    str(s),
                    f"unit_{e:02d}",
                    "cluster_a" if e < 3 else "cluster_b",
                    eff_cell,
                    f"{f_thr:.8f}",
                    f"{f_cost:.8f}",
                    "true" if (e % 2 == 0) else "false",
                    f"{stress:.8f}",
                    f"{fwd_gain:.8f}",
                ]
            )
    return buf.getvalue().encode("utf-8")


def _stage_and_commit_csv(
    sidecar: httpx.Client,
    sidecar_headers: dict[str, str],
    *,
    lake_table: str,
    csv_bytes: bytes,
) -> None:
    p_resp = sidecar.post(
        "/parse/unified",
        headers=sidecar_headers,
        files={"file": (f"{lake_table}.csv", csv_bytes, "text/csv")},
    )
    if p_resp.status_code != 200:
        _fail("seed-parse", f"status={p_resp.status_code} body={p_resp.text}")
    parsed = p_resp.json()
    tables = parsed.get("tables", [])
    if not tables:
        _fail("seed-parse", "no extracted tables from CSV")

    c_resp = sidecar.post(
        "/lake/commit_staging",
        headers=sidecar_headers,
        json={
            "tenant_id": "default",
            "parse_id": parsed["parse_id"],
            "items": [
                {
                    "staging_path": tables[0]["staging_path"],
                    "dataset_id": lake_table,
                    "lake_table": lake_table,
                    "batch_id": f"gate37_{uuid.uuid4().hex[:8]}",
                    "schema_policy": "EVOLVE",
                }
            ],
        },
    )
    if c_resp.status_code != 200:
        _fail("seed-commit", f"status={c_resp.status_code} body={c_resp.text}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify Step 37 scoring, embargo, and feed gates.")
    parser.add_argument("--core-url", required=True, help="Core base URL (e.g. http://127.0.0.1:9995)")
    parser.add_argument(
        "--parser-url",
        default=os.getenv("PARSER_BASE_URL", "http://127.0.0.1:8001"),
        help="Sidecar base URL (e.g. http://127.0.0.1:8001)",
    )
    parser.add_argument("--token", required=True, help="Core bearer token")
    parser.add_argument(
        "--internal-token",
        default=os.getenv("AXPOINT_INTERNAL_TOKEN", ""),
        help="Sidecar internal token",
    )
    args = parser.parse_args()

    if not args.internal_token:
        _fail("config", "AXPOINT_INTERNAL_TOKEN is required in environment or --internal-token")

    run_tag = uuid.uuid4().hex[:8]
    tbl_clean = f"s37_panel_clean_{run_tag}"
    tbl_poison = f"s37_panel_poison_{run_tag}"
    tbl_scored_clean = f"s37_scored_clean_{run_tag}"
    tbl_scored_poison = f"s37_scored_poison_{run_tag}"
    tbl_regime_clean = f"s37_regime_clean_{run_tag}"
    model_key = f"s37_ranker_{run_tag}"

    core_headers = {
        "Authorization": f"Bearer {args.token}",
        "Accept": "application/json",
    }
    sidecar_headers = {
        "X-AxPoint-Internal-Token": args.internal_token,
        "X-AxPoint-Tenant": "default",
    }

    with (
        httpx.Client(base_url=args.core_url.rstrip("/"), timeout=60.0) as core,
        httpx.Client(base_url=args.parser_url.rstrip("/"), timeout=60.0) as sidecar,
    ):
        try:
            # 1. Seed clean & future-poisoned panels
            _stage_and_commit_csv(
                sidecar,
                sidecar_headers,
                lake_table=tbl_clean,
                csv_bytes=_seed_panel_csv_bytes(spike_at_65=0.0),
            )
            _stage_and_commit_csv(
                sidecar,
                sidecar_headers,
                lake_table=tbl_poison,
                csv_bytes=_seed_panel_csv_bytes(spike_at_65=100.0),
            )

            # 2. Verify embargo_steps < horizon_steps rejected with 400 on Sidecar
            bad_train = sidecar.post(
                "/scoring/train",
                headers=sidecar_headers,
                json={
                    "tenant_id": "default",
                    "model_key": model_key,
                    "source_table": tbl_clean,
                    "time_col": "step_key",
                    "entity_col": "entity_key",
                    "feature_cols": ["efficiency_ratio", "throughput_growth", "relative_cost_metric"],
                    "label_col": "forward_gain",
                    "horizon_steps": 20,
                    "embargo_steps": 10,
                    "train_end_step": "60",
                    "validation_windows": [["61", "90"]],
                },
            )
            if bad_train.status_code != 400:
                _fail("embargo-zero-leakage", f"expected 400 for embargo<horizon, got {bad_train.status_code}")

            # 3. Train on clean vs poisoned (+100.0 at T+5=65) with horizon=20, embargo=20, T=60
            train_base: dict[str, Any] = {
                "tenant_id": "default",
                "model_key": model_key,
                "time_col": "step_key",
                "entity_col": "entity_key",
                "group_col": "group_key",
                "feature_cols": ["efficiency_ratio", "throughput_growth", "relative_cost_metric"],
                "label_col": "forward_gain",
                "horizon_steps": 20,
                "embargo_steps": 20,
                "train_end_step": "60",
                "validation_windows": [["61", "90"]],
                "deterministic_seed": 202605,
            }
            tr_clean = sidecar.post(
                "/scoring/train",
                headers=sidecar_headers,
                json={**train_base, "source_table": tbl_clean},
            )
            tr_poison = sidecar.post(
                "/scoring/train",
                headers=sidecar_headers,
                json={**train_base, "source_table": tbl_poison},
            )
            if tr_clean.status_code != 200 or tr_poison.status_code != 200:
                _fail(
                    "embargo-zero-leakage",
                    f"train failed: clean={tr_clean.status_code} {tr_clean.text}, poison={tr_poison.status_code} {tr_poison.text}",
                )
            b_clean = tr_clean.json()
            b_poison = tr_poison.json()
            if b_clean["embargo_dropped_rows"] <= 0 or b_clean["purged_train_rows"] <= 0:
                _fail("embargo-zero-leakage", f"unexpected row counts: {b_clean}")
            if b_clean["embargo_dropped_rows"] != b_poison["embargo_dropped_rows"]:
                _fail("embargo-zero-leakage", "embargo_dropped_rows mismatch")

            # 4. Evaluate scorecard + regime + ranker on both panels
            spec_json: dict[str, Any] = {
                "time_col": "step_key",
                "entity_col": "entity_key",
                "group_col": "group_key",
                "feature_cols": ["efficiency_ratio", "throughput_growth", "relative_cost_metric"],
                "blend_weight": 0.35,
                "scorecard": {
                    "baseline_mode": "CROSS_SECTION_MEDIAN",
                    "fixed_baseline": 100.0,
                    "min_score": 0.0,
                    "max_score": 200.0,
                    "groups": [
                        {
                            "group_key": "left_col",
                            "title_zh": "效率与成本栏",
                            "title_en": "Efficiency & Cost",
                            "items": [
                                {
                                    "key": "eff_high",
                                    "label_zh": "高效率加分",
                                    "label_en": "High Efficiency",
                                    "expr_kind": "RANGE",
                                    "source_col": "efficiency_ratio",
                                    "low": 0.15,
                                    "points": 20.0,
                                    "mute_when_null": True,
                                },
                                {
                                    "key": "low_cost_band",
                                    "label_zh": "低成本分位",
                                    "label_en": "Low Cost Band",
                                    "expr_kind": "PERCENTILE_BAND",
                                    "source_col": "relative_cost_metric",
                                    "low": 0.0,
                                    "high": 0.5,
                                    "points": 12.0,
                                },
                            ],
                        },
                        {
                            "group_key": "right_col",
                            "title_zh": "运行状态栏",
                            "title_en": "Operational Signals",
                            "items": [
                                {
                                    "key": "active_util",
                                    "label_zh": "高利用状态",
                                    "label_en": "Active Utilization",
                                    "expr_kind": "BOOLEAN_FLAG",
                                    "source_col": "utilization_flag",
                                    "points": 10.0,
                                }
                            ],
                        },
                    ],
                },
                "regime": {
                    "agg_mode": "MEAN",
                    "default_regime_code": "NORMAL",
                    "default_label_zh": "正常",
                    "default_label_en": "Normal",
                    "default_allow_new_entries": True,
                    "rules": [
                        {
                            "regime_code": "STRESS_HALT",
                            "label_zh": "负荷熔断",
                            "label_en": "Stress Halt",
                            "allow_new_entries": False,
                            "source_col": "stress_index",
                            "low": 2.0,
                            "scale": 2.0,
                        }
                    ],
                },
            }

            ev_clean = sidecar.post(
                "/scoring/evaluate",
                headers=sidecar_headers,
                json={
                    "tenant_id": "default",
                    "model_key": model_key,
                    "input_lake_table": tbl_clean,
                    "output_lake_table": tbl_scored_clean,
                    "regime_output_lake_table": tbl_regime_clean,
                    "spec_json": spec_json,
                    "artifact_relpath": b_clean["artifact_relpath"],
                },
            )
            ev_poison = sidecar.post(
                "/scoring/evaluate",
                headers=sidecar_headers,
                json={
                    "tenant_id": "default",
                    "model_key": model_key,
                    "input_lake_table": tbl_poison,
                    "output_lake_table": tbl_scored_poison,
                    "spec_json": spec_json,
                    "artifact_relpath": b_poison["artifact_relpath"],
                },
            )
            if ev_clean.status_code != 200 or ev_poison.status_code != 200:
                _fail(
                    "scorecard-breakdown-exact",
                    f"evaluate failed: clean={ev_clean.status_code} {ev_clean.text}, poison={ev_poison.status_code} {ev_poison.text}",
                )

            prev_c = sidecar.post(
                "/lake/preview",
                headers=sidecar_headers,
                json={"tenant_id": "default", "lake_table": tbl_scored_clean, "limit": 1000},
            ).json()["rows"]
            prev_p = sidecar.post(
                "/lake/preview",
                headers=sidecar_headers,
                json={"tenant_id": "default", "lake_table": tbl_scored_poison, "limit": 1000},
            ).json()["rows"]

            saw_muted = False
            for row in prev_c:
                attr = json.loads(row["attribution_json"])
                g_sum = 0.0
                for grp in attr["groups"]:
                    i_sum = sum(float(it["points"]) for it in grp["items"])
                    if abs(float(grp["subtotal"]) - i_sum) >= 1e-9:
                        _fail("scorecard-breakdown-exact", f"group subtotal mismatch: {grp}")
                    g_sum += float(grp["subtotal"])
                if abs(float(attr["unclipped_total"]) - (float(attr["baseline"]) + g_sum)) >= 1e-9:
                    _fail("scorecard-breakdown-exact", f"unclipped sum mismatch: {attr}")
                clipped = min(max(float(attr["unclipped_total"]), 0.0), 200.0)
                if abs(float(row["total_score"]) - clipped) >= 1e-9:
                    _fail("scorecard-breakdown-exact", f"clipped total mismatch: {row}")
                for it in attr["items"]:
                    if it["status"] == "MUTED":
                        saw_muted = True
                        if float(it["points"]) != 0.0:
                            _fail("scorecard-breakdown-exact", f"muted item nonzero: {it}")
                shap_sum = sum(float(f["contribution"]) for f in attr["shap_top_features"]) + float(
                    attr["shap_bias"]
                )
                if abs(shap_sum - float(row["ranker_pred"])) >= 1e-6:
                    _fail("scorecard-breakdown-exact", "SHAP additivity failed")

            if not saw_muted:
                _fail("scorecard-breakdown-exact", "expected at least one null MUTED item")

            t60_c = sorted(
                [r for r in prev_c if int(r["step_key"]) == 60], key=lambda r: r["entity_key"]
            )
            t60_p = sorted(
                [r for r in prev_p if int(r["step_key"]) == 60], key=lambda r: r["entity_key"]
            )
            if not t60_c or len(t60_c) != len(t60_p):
                _fail("embargo-zero-leakage", "missing step 60 rows")
            for rc, rp in zip(t60_c, t60_p, strict=True):
                if (
                    rc["ranker_pred"] != rp["ranker_pred"]
                    or rc["rank_score"] != rp["rank_score"]
                    or rc["attribution_json"] != rp["attribution_json"]
                ):
                    _fail("embargo-zero-leakage", f"step 60 leaked future spike: {rc} vs {rp}")

            # 5. Core governance check: PROPOSED draft isolation & promote atomic swap
            bad_core_reg = core.post(
                "/api/analytics/score-models",
                headers=core_headers,
                json={
                    "model_key": model_key,
                    "display_name": "Invalid Embargo Model",
                    "horizon_steps": 20,
                    "embargo_steps": 10,
                    "spec_json": spec_json,
                },
            )
            if bad_core_reg.status_code != 400:
                _fail(
                    "score-model-proposed-isolated",
                    f"expected 400 from Core on embargo<horizon, got {bad_core_reg.status_code}",
                )

            reg_a = core.post(
                "/api/analytics/score-models",
                headers=core_headers,
                json={
                    "model_key": model_key,
                    "display_name": "Baseline Model v1",
                    "maturity": "CONFIRMED",  # Core must still force PROPOSED on registration!
                    "horizon_steps": 20,
                    "embargo_steps": 20,
                    "spec_json": spec_json,
                    "metrics_json": b_clean["metrics_json"],
                    "artifact_relpath": b_clean["artifact_relpath"],
                },
            )
            if reg_a.status_code != 201:
                _fail(
                    "score-model-proposed-isolated",
                    f"register model A expected 201, got {reg_a.status_code} {reg_a.text}",
                )
            model_a = reg_a.json()
            if model_a["maturity"] != "PROPOSED":
                _fail("score-model-proposed-isolated", f"new model must be PROPOSED, got {model_a}")

            prom_a = core.post(
                f"/api/analytics/score-models/{model_a['id']}/promote",
                headers=core_headers,
            )
            if prom_a.status_code != 200 or prom_a.json()["model"]["maturity"] != "CONFIRMED":
                _fail(
                    "score-model-proposed-isolated",
                    f"promote model A failed: {prom_a.status_code} {prom_a.text}",
                )

            # Register candidate model B under same model_key: must stay PROPOSED without overwriting A
            reg_b = core.post(
                "/api/analytics/score-models",
                headers=core_headers,
                json={
                    "model_key": model_key,
                    "display_name": "Candidate Model v2",
                    "horizon_steps": 20,
                    "embargo_steps": 20,
                    "spec_json": spec_json,
                    "metrics_json": b_poison["metrics_json"],
                    "artifact_relpath": b_poison["artifact_relpath"],
                },
            )
            if reg_b.status_code != 201 or reg_b.json()["maturity"] != "PROPOSED":
                _fail("score-model-proposed-isolated", f"register model B failed: {reg_b.text}")
            model_b = reg_b.json()

            confirmed_list = core.get(
                "/api/analytics/score-models",
                headers=core_headers,
                params={"model_key": model_key, "maturity": "CONFIRMED"},
            )
            if confirmed_list.status_code != 200:
                _fail("score-model-proposed-isolated", f"list confirmed failed: {confirmed_list.text}")
            c_items = confirmed_list.json().get("items", [])
            if len(c_items) != 1 or c_items[0]["id"] != model_a["id"]:
                _fail(
                    "score-model-proposed-isolated",
                    f"PROPOSED model B polluted active CONFIRMED model: {c_items}",
                )

            prom_b = core.post(
                f"/api/analytics/score-models/{model_b['id']}/promote",
                headers=core_headers,
            )
            if prom_b.status_code != 200:
                _fail("score-model-proposed-isolated", f"promote B failed: {prom_b.text}")
            prom_b_body = prom_b.json()
            if (
                prom_b_body["model"]["maturity"] != "CONFIRMED"
                or prom_b_body.get("demoted_model_id") != model_a["id"]
            ):
                _fail("score-model-proposed-isolated", f"unexpected promote B response: {prom_b_body}")

            # 6. Verify EXTENSION_FEED blocked with 403 PACK_DISABLED on both Core & Sidecar
            conn_create = core.post(
                "/api/axhub/connections",
                headers=core_headers,
                json={
                    "name": f"step37_ext_blocked_{run_tag}",
                    "connector_type": "EXTENSION_FEED",
                    "config": {
                        "pack_id": "unactivated_pack",
                        "provider_key": "sensor_feed",
                    },
                },
            )
            if conn_create.status_code not in (200, 201):
                _fail(
                    "extension-feed-disabled-403",
                    f"create connection failed: {conn_create.status_code} {conn_create.text}",
                )
            conn_id = conn_create.json()["id"]
            try:
                conn_test = core.post(
                    f"/api/axhub/connections/{conn_id}/test",
                    headers=core_headers,
                )
                if (
                    conn_test.status_code != 403
                    or conn_test.json().get("error_code") != "PACK_DISABLED"
                ):
                    _fail(
                        "extension-feed-disabled-403",
                        f"expected Core 403 PACK_DISABLED, got {conn_test.status_code} {conn_test.text}",
                    )
            finally:
                core.delete(f"/api/axhub/connections/{conn_id}", headers=core_headers)

            sc_blocked = sidecar.post(
                "/connectors/test",
                headers=sidecar_headers,
                json={
                    "connector_type": "EXTENSION_FEED",
                    "config": {"pack_id": "unactivated_pack", "provider_key": "sensor_feed"},
                    "enabled_pack": "unactivated_pack",
                },
            )
            if (
                sc_blocked.status_code != 403
                or sc_blocked.json().get("error_code") != "PACK_DISABLED"
            ):
                _fail(
                    "extension-feed-disabled-403",
                    f"expected Sidecar 403 PACK_DISABLED, got {sc_blocked.status_code} {sc_blocked.text}",
                )
        finally:
            for tbl in (
                tbl_clean,
                tbl_poison,
                tbl_scored_clean,
                tbl_scored_poison,
                tbl_regime_clean,
            ):
                sidecar.post(
                    "/lake/drop_table",
                    headers=sidecar_headers,
                    json={"tenant_id": "default", "lake_table": tbl},
                )

    print("verify_step37_scoring_and_feed: ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

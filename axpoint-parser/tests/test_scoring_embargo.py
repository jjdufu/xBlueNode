from __future__ import annotations

import math
from pathlib import Path
from typing import Any

import httpx
import numpy as np
import orjson
import polars as pl
import pytest
from httpx import ASGITransport
from pydantic import ValidationError

from lake.writer import _write_df_to_ducklake
from main import app
from scoring import (
    CompositeScorecardSpec,
    DiscreteRegimeSpec,
    RegimeRuleSpec,
    RuleBucketSpec,
    ScorecardGroupSpec,
    TemporalRankerTrainRequest,
    classify_discrete_regimes,
    evaluate_composite_scorecard,
)

TEST_TOKEN = "step37-scoring-internal-token-0123456789abcdef"


def _seed_lake_table(
    tmp_path: Path,
    tenant_id: str,
    table_name: str,
    df: pl.DataFrame,
) -> None:
    _write_df_to_ducklake(
        tenant_id=tenant_id,
        dataset_id=table_name,
        batch_id=f"seed_{table_name}",
        lake_table=table_name,
        sync_mode="SNAPSHOT",
        primary_key=[],
        cursor_column=None,
        delete_column=None,
        schema_policy="EVOLVE",
        expected_schema=[],
        quality_rules=[],
        raw_df=df,
        rows_read=df.height,
        observed_cursor_to=None,
        stream_offsets={},
        data_root=tmp_path,
    )


def _build_synthetic_panel_df(
    *,
    total_steps: int = 105,
    entities_per_step: int = 8,
    horizon_steps: int = 20,
    future_spike_step: int = 65,
    future_spike_value: float = 0.0,
) -> pl.DataFrame:
    """Build deterministic domain-neutral temporal panel with forward H-step labels."""
    rng = np.random.default_rng(20260537)
    rows: list[dict[str, Any]] = []

    # Pre-generate causal per-(step, entity) base features and step-level shocks
    step_shocks = rng.normal(loc=0.0, scale=0.02, size=total_steps + horizon_steps + 5)
    step_shocks[future_spike_step] += future_spike_value

    entity_feats: dict[tuple[int, int], tuple[float, float, float]] = {}
    entity_step_deltas: dict[tuple[int, int], float] = {}
    for s in range(total_steps + horizon_steps + 2):
        for e in range(entities_per_step):
            f_eff = float(rng.normal(loc=0.2 * (e - 3.5), scale=0.5))
            f_thr = float(rng.normal(loc=0.0, scale=0.8))
            f_noise = float(rng.normal(loc=0.0, scale=1.0))
            entity_feats[(s, e)] = (f_eff, f_thr, f_noise)
            # True causal signal generated at step s manifests smoothly over next steps
            entity_step_deltas[(s, e)] = float(
                0.04 * f_eff - 0.025 * f_thr + rng.normal(loc=0.0, scale=0.01) + step_shocks[s]
            )

    for s in range(total_steps):
        stress_idx = 0.6 + 1.8 * math.sin(s / 9.0)
        if s >= future_spike_step and future_spike_value != 0.0:
            stress_idx += future_spike_value
        for e in range(entities_per_step):
            f_eff, f_thr, f_noise = entity_feats[(s, e)]
            # Forward H-step cumulative outcome spans steps (s + 1 .. s + horizon_steps)
            fwd_sum = sum(
                entity_step_deltas[(s + k, e)] for k in range(1, horizon_steps + 1)
            )
            # Signal tied to current features plus any future shock in (s, s+H]
            fwd_label = 0.65 * f_eff - 0.45 * f_thr + fwd_sum
            rows.append(
                {
                    "step_key": s,
                    "entity_key": f"unit_{e:02d}",
                    "group_key": "cluster_a" if e < entities_per_step // 2 else "cluster_b",
                    "efficiency_ratio": None if (s == 2 and e == 0) else f_eff,
                    "throughput_growth": float("nan") if (s == 3 and e == 1) else f_thr,
                    "relative_cost_metric": abs(f_noise) + 1.0 + 0.2 * e,
                    "utilization_flag": bool(e % 2 == 0),
                    "sensor_fault_flag": bool(s == 4 and e == 2),
                    "stress_index": stress_idx,
                    "forward_gain": fwd_label,
                }
            )
    return pl.DataFrame(rows)


def test_composite_scorecard_sum_identity_and_muted_items() -> None:
    df = pl.DataFrame(
        {
            "step_key": ["2026-01-01"] * 6 + ["2026-01-02"] * 6,
            "entity_key": [f"unit_{i}" for i in range(6)] * 2,
            "group_key": (["grp_north"] * 3 + ["grp_south"] * 3) * 2,
            "efficiency_ratio": [
                0.28,
                0.15,
                None,
                0.35,
                float("nan"),
                0.05,
                0.95,
                0.85,
                0.75,
                -0.50,
                -0.60,
                -0.80,
            ],
            "relative_cost_metric": [
                10.0,
                20.0,
                30.0,
                12.0,
                25.0,
                40.0,
                11.0,
                19.0,
                35.0,
                15.0,
                22.0,
                50.0,
            ],
            "utilization_flag": [
                True,
                False,
                True,
                True,
                False,
                False,
                True,
                True,
                True,
                False,
                False,
                False,
            ],
            "sensor_fault_flag": [
                False,
                True,
                False,
                False,
                False,
                False,
                False,
                False,
                False,
                False,
                False,
                True,
            ],
        }
    )

    spec = CompositeScorecardSpec(
        baseline_mode="CROSS_SECTION_MEDIAN",
        fixed_baseline=100.0,
        min_score=0.0,
        max_score=200.0,
        groups=[
            ScorecardGroupSpec(
                group_key="left_col",
                title_zh="效率与成本栏",
                title_en="Efficiency & Cost",
                items=[
                    RuleBucketSpec(
                        key="high_efficiency",
                        label_zh="高效率区间",
                        label_en="High Efficiency",
                        expr_kind="RANGE",
                        source_col="efficiency_ratio",
                        low=0.20,
                        high=2.00,
                        points=85.0,
                        mute_when_null=True,
                    ),
                    RuleBucketSpec(
                        key="low_efficiency_penalty",
                        label_zh="低效率扣减",
                        label_en="Low Efficiency Penalty",
                        expr_kind="RANGE",
                        source_col="efficiency_ratio",
                        low=-5.0,
                        high=-0.40,
                        points=-130.0,
                        mute_when_null=True,
                    ),
                    RuleBucketSpec(
                        key="cost_band_bonus",
                        label_zh="低成本分位加分",
                        label_en="Low Cost Percentile",
                        expr_kind="PERCENTILE_BAND",
                        source_col="relative_cost_metric",
                        low=0.0,
                        high=0.5,
                        points=30.0,
                    ),
                ],
            ),
            ScorecardGroupSpec(
                group_key="right_col",
                title_zh="运行状态栏",
                title_en="Operational Signals",
                items=[
                    RuleBucketSpec(
                        key="active_utilization",
                        label_zh="高利用标识",
                        label_en="Active Utilization",
                        expr_kind="BOOLEAN_FLAG",
                        source_col="utilization_flag",
                        points=25.0,
                        muted_when_expr="sensor_fault_flag == true",
                    ),
                ],
            ),
        ],
    )

    res = evaluate_composite_scorecard(
        df,
        spec,
        time_col="step_key",
        entity_col="entity_key",
        group_col="group_key",
    )
    scored = res.df
    assert scored.height == 12

    # Check cross-sectional median centering on unclipped_score per (step_key, group_key)
    for part_df in scored.partition_by(["step_key", "group_key"]):
        med_unclipped = float(part_df["unclipped_score"].median())  # type: ignore[arg-type]
        assert abs(med_unclipped - 100.0) < 1e-9

    rows = scored.to_dicts()
    saw_clipped_high = False
    saw_clipped_low = False
    saw_null_muted = False
    saw_expr_muted = False

    for row in rows:
        attr = orjson.loads(row["attribution_json"])
        groups = attr["groups"]
        assert len(groups) == 2

        group_sum = 0.0
        for g in groups:
            item_sum = sum(float(it["points"]) for it in g["items"])
            assert abs(float(g["subtotal"]) - item_sum) < 1e-9
            assert abs(float(row[f"{g['group_key']}_score"]) - float(g["subtotal"])) < 1e-9
            group_sum += float(g["subtotal"])

        assert abs(float(attr["unclipped_total"]) - (float(attr["baseline"]) + group_sum)) < 1e-9
        clipped = min(max(float(attr["unclipped_total"]), 0.0), 200.0)
        assert abs(float(attr["total_score"]) - clipped) < 1e-9
        assert abs(float(row["total_score"]) - clipped) < 1e-9

        if float(attr["unclipped_total"]) > 200.0:
            saw_clipped_high = True
            assert float(row["total_score"]) == 200.0
        if float(attr["unclipped_total"]) < 0.0:
            saw_clipped_low = True
            assert float(row["total_score"]) == 0.0

        by_key = {it["key"]: it for it in attr["items"]}
        if row["efficiency_ratio"] is None or (
            isinstance(row["efficiency_ratio"], float) and math.isnan(row["efficiency_ratio"])
        ):
            saw_null_muted = True
            assert by_key["high_efficiency"]["status"] == "MUTED"
            assert by_key["high_efficiency"]["points"] == 0.0
            assert by_key["high_efficiency"]["raw_value"] is None

        if row["sensor_fault_flag"] is True:
            saw_expr_muted = True
            assert by_key["active_utilization"]["status"] == "MUTED"
            assert by_key["active_utilization"]["points"] == 0.0

    assert saw_null_muted
    assert saw_expr_muted
    # Also verify FIXED baseline clipping behavior explicitly
    fixed_spec = spec.model_copy(update={"baseline_mode": "FIXED", "fixed_baseline": 100.0})
    fixed_scored = evaluate_composite_scorecard(
        df, fixed_spec, time_col="step_key", entity_col="entity_key", group_col="group_key"
    ).df
    assert float(fixed_scored["total_score"].max()) == 200.0  # type: ignore[arg-type]
    assert float(fixed_scored["total_score"].min()) == 0.0  # type: ignore[arg-type]
    _ = (saw_clipped_high, saw_clipped_low)


def test_discrete_regime_classification_and_boundary_margin() -> None:
    df = pl.DataFrame(
        {
            "step_key": ["s1", "s1", "s2", "s2", "s3", "s3", "s4", "s4"],
            "entity_key": ["u1", "u2"] * 4,
            "stress_index": [
                2.5,
                2.5,  # s1: HALT_STRESS (>= 2.0, scale=2.0) -> margin = -(2.5-2.0)/2.0 = -0.25
                2.0,
                2.0,  # s2: HALT_STRESS exact boundary -> margin = 0.0
                1.5,
                1.5,  # s3: CAUTION ([1.0, 2.0), allow=True, scale=1.0) -> margin = +0.5
                0.4,
                0.4,  # s4: NORMAL fallback (< 1.0, nearest rule CAUTION low=1.0, scale=1.0) -> +0.6
            ],
        }
    )

    spec = DiscreteRegimeSpec(
        agg_mode="MEAN",
        default_regime_code="NORMAL",
        default_label_zh="正常运行",
        default_label_en="Normal",
        default_allow_new_entries=True,
        rules=[
            RegimeRuleSpec(
                regime_code="HALT_STRESS",
                label_zh="高负荷熔断",
                label_en="High Stress Halt",
                allow_new_entries=False,
                source_col="stress_index",
                low=2.0,
                scale=2.0,
            ),
            RegimeRuleSpec(
                regime_code="CAUTION",
                label_zh="临界预警",
                label_en="Caution",
                allow_new_entries=True,
                source_col="stress_index",
                low=1.0,
                high=2.0,
                high_inclusive=False,
                scale=1.0,
            ),
        ],
    )

    res = classify_discrete_regimes(df, spec, time_col="step_key")
    rows = {r["step_key"]: r for r in res.step_df.to_dicts()}

    assert rows["s1"]["regime_code"] == "HALT_STRESS"
    assert rows["s1"]["allow_new_entries"] is False
    assert abs(float(rows["s1"]["boundary_margin"]) - (-0.25)) < 1e-9

    assert rows["s2"]["regime_code"] == "HALT_STRESS"
    assert abs(float(rows["s2"]["boundary_margin"]) - 0.0) < 1e-9

    assert rows["s3"]["regime_code"] == "CAUTION"
    assert rows["s3"]["allow_new_entries"] is True
    assert abs(float(rows["s3"]["boundary_margin"]) - 0.5) < 1e-9

    assert rows["s4"]["regime_code"] == "NORMAL"
    assert rows["s4"]["allow_new_entries"] is True
    assert abs(float(rows["s4"]["boundary_margin"]) - 0.6) < 1e-9
    assert res.latest_regime_code == "NORMAL"
    assert res.latest_boundary_margin is not None
    assert abs(res.latest_boundary_margin - 0.6) < 1e-9

    # Causal invariance: corrupting s4 to 999.0 must not alter s1..s3
    df_poisoned = df.with_columns(
        pl.when(pl.col("step_key") == "s4")
        .then(999.0)
        .otherwise(pl.col("stress_index"))
        .alias("stress_index")
    )
    res_poisoned = classify_discrete_regimes(df_poisoned, spec, time_col="step_key")
    rows_poisoned = {r["step_key"]: r for r in res_poisoned.step_df.to_dicts()}
    for k in ("s1", "s2", "s3"):
        assert rows_poisoned[k]["regime_code"] == rows[k]["regime_code"]
        assert rows_poisoned[k]["boundary_margin"] == rows[k]["boundary_margin"]


@pytest.mark.asyncio
async def test_embargo_ceiling_and_redteam_zero_future_leakage(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    # 1) Direct Pydantic validation rejects embargo_steps < horizon_steps and empty windows
    with pytest.raises(ValidationError, match="embargo_steps"):
        TemporalRankerTrainRequest(
            model_key="panel_ranker",
            source_table="panel_clean",
            time_col="step_key",
            entity_col="entity_key",
            feature_cols=["efficiency_ratio", "throughput_growth"],
            label_col="forward_gain",
            horizon_steps=20,
            embargo_steps=19,
            train_end_step="60",
            validation_windows=[("61", "100")],
        )

    with pytest.raises(ValidationError):
        TemporalRankerTrainRequest(
            model_key="panel_ranker",
            source_table="panel_clean",
            time_col="step_key",
            entity_col="entity_key",
            feature_cols=["efficiency_ratio"],
            label_col="forward_gain",
            horizon_steps=20,
            embargo_steps=20,
            train_end_step="60",
            validation_windows=[],
        )

    # 2) Seed clean panel (spike=0.0 at T+5=65) vs poisoned panel (spike=+100.0 at T+5=65)
    # Note: because forward_gain spans (t, t+20], steps 45..60 in panel_poisoned ALREADY
    # contain the +100.0 future spike in their raw forward_gain column!
    clean_df = _build_synthetic_panel_df(
        total_steps=105,
        entities_per_step=8,
        horizon_steps=20,
        future_spike_step=65,
        future_spike_value=0.0,
    )
    poisoned_df = _build_synthetic_panel_df(
        total_steps=105,
        entities_per_step=8,
        horizon_steps=20,
        future_spike_step=65,
        future_spike_value=100.0,
    )

    # Sanity check: un-purged tail rows at step T=60 differ massively in forward_gain!
    clean_s60 = clean_df.filter(pl.col("step_key") == 60)["forward_gain"].to_list()
    poison_s60 = poisoned_df.filter(pl.col("step_key") == 60)["forward_gain"].to_list()
    assert abs(float(poison_s60[0]) - float(clean_s60[0]) - 100.0) < 1e-6

    _seed_lake_table(tmp_path, "default", "panel_clean", clean_df)
    _seed_lake_table(tmp_path, "default", "panel_poisoned", poisoned_df)

    headers = {
        "X-AxPoint-Internal-Token": TEST_TOKEN,
        "X-AxPoint-Tenant": "default",
    }

    async with httpx.AsyncClient(
        transport=ASGITransport(app=app), base_url="http://sidecar.local"
    ) as client:
        # HTTP 400 when embargo_steps < horizon_steps
        bad_resp = await client.post(
            "/scoring/train",
            headers=headers,
            json={
                "tenant_id": "default",
                "model_key": "panel_ranker",
                "source_table": "panel_clean",
                "time_col": "step_key",
                "entity_col": "entity_key",
                "feature_cols": ["efficiency_ratio", "throughput_growth", "relative_cost_metric"],
                "label_col": "forward_gain",
                "horizon_steps": 20,
                "embargo_steps": 15,
                "train_end_step": "60",
                "validation_windows": [["61", "100"]],
                "deterministic_seed": 202605,
            },
        )
        assert bad_resp.status_code == 400
        assert bad_resp.json()["error_code"] == "INVALID_ARGUMENT"

        train_common = {
            "tenant_id": "default",
            "model_key": "panel_ranker",
            "time_col": "step_key",
            "entity_col": "entity_key",
            "group_col": "group_key",
            "feature_cols": ["efficiency_ratio", "throughput_growth", "relative_cost_metric"],
            "label_col": "forward_gain",
            "horizon_steps": 20,
            "embargo_steps": 20,
            "train_end_step": "60",
            "validation_windows": [["61", "100"]],
            "deterministic_seed": 202605,
        }

        resp_clean = await client.post(
            "/scoring/train",
            headers=headers,
            json={**train_common, "source_table": "panel_clean"},
        )
        assert resp_clean.status_code == 200, resp_clean.text
        body_clean = resp_clean.json()

        resp_poison = await client.post(
            "/scoring/train",
            headers=headers,
            json={**train_common, "source_table": "panel_poisoned"},
        )
        assert resp_poison.status_code == 200, resp_poison.text
        body_poison = resp_poison.json()

        # Exactly 20 steps (steps 41..60) * 8 entities = 160 rows physically purged!
        assert body_clean["embargo_dropped_rows"] == 160
        assert body_poison["embargo_dropped_rows"] == 160
        # Steps 0..40 (41 steps * 8 entities = 328 rows) retained!
        assert body_clean["purged_train_rows"] == 328
        assert body_poison["purged_train_rows"] == 328
        assert body_clean["artifact_relpath"] != body_poison["artifact_relpath"]

        # Model weights on disk must be 100% bit-exact identical!
        art_clean = (tmp_path / body_clean["artifact_relpath"]).read_text(encoding="utf-8")
        art_poison = (tmp_path / body_poison["artifact_relpath"]).read_text(encoding="utf-8")
        assert art_clean == art_poison

        # Evaluate both artifacts on their respective panels and assert step T=60 predictions
        # and SHAP attributions are 100% identical despite T+5 having +100.0 spike!
        eval_spec = {
            "time_col": "step_key",
            "entity_col": "entity_key",
            "group_col": "group_key",
            "feature_cols": ["efficiency_ratio", "throughput_growth", "relative_cost_metric"],
            "blend_weight": 0.4,
            "scorecard": {
                "baseline_mode": "CROSS_SECTION_MEDIAN",
                "fixed_baseline": 100.0,
                "min_score": 0.0,
                "max_score": 200.0,
                "groups": [
                    {
                        "group_key": "ops_left",
                        "title_zh": "效率指标",
                        "title_en": "Efficiency",
                        "items": [
                            {
                                "key": "eff_pos",
                                "label_zh": "效率正向",
                                "label_en": "Positive Efficiency",
                                "expr_kind": "RANGE",
                                "source_col": "efficiency_ratio",
                                "low": 0.0,
                                "points": 15.0,
                            }
                        ],
                    }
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
                        "label_zh": "高负荷暂停",
                        "label_en": "Stress Halt",
                        "allow_new_entries": False,
                        "source_col": "stress_index",
                        "low": 2.0,
                        "scale": 2.0,
                    }
                ],
            },
        }

        ev_clean = await client.post(
            "/scoring/evaluate",
            headers=headers,
            json={
                "tenant_id": "default",
                "model_key": "panel_ranker",
                "input_lake_table": "panel_clean",
                "output_lake_table": "scored_clean",
                "regime_output_lake_table": "regime_clean",
                "spec_json": eval_spec,
                "artifact_relpath": body_clean["artifact_relpath"],
            },
        )
        assert ev_clean.status_code == 200, ev_clean.text
        ev_clean_body = ev_clean.json()
        assert ev_clean_body["scored_rows"] == clean_df.height
        assert ev_clean_body["snapshot_id"] > 0
        assert len(ev_clean_body["schema"]) > 0
        assert len(ev_clean_body["regime_schema"]) > 0

        ev_poison = await client.post(
            "/scoring/evaluate",
            headers=headers,
            json={
                "tenant_id": "default",
                "model_key": "panel_ranker",
                "input_lake_table": "panel_poisoned",
                "output_lake_table": "scored_poisoned",
                "regime_output_lake_table": "regime_poisoned",
                "spec_json": eval_spec,
                "artifact_relpath": body_poison["artifact_relpath"],
            },
        )
        assert ev_poison.status_code == 200, ev_poison.text

        # Read back committed DuckLake tables and verify step T=60 invariance + SHAP additivity
        prev_clean = await client.post(
            "/lake/preview",
            headers=headers,
            json={"tenant_id": "default", "lake_table": "scored_clean", "limit": 1000},
        )
        prev_poison = await client.post(
            "/lake/preview",
            headers=headers,
            json={"tenant_id": "default", "lake_table": "scored_poisoned", "limit": 1000},
        )
        assert prev_clean.status_code == 200
        assert prev_poison.status_code == 200

        rows_c_t60 = sorted(
            [r for r in prev_clean.json()["rows"] if r["step_key"] == 60],
            key=lambda r: r["entity_key"],
        )
        rows_p_t60 = sorted(
            [r for r in prev_poison.json()["rows"] if r["step_key"] == 60],
            key=lambda r: r["entity_key"],
        )
        assert len(rows_c_t60) == 8
        assert len(rows_p_t60) == 8

        for rc, rp in zip(rows_c_t60, rows_p_t60, strict=True):
            assert rc["entity_key"] == rp["entity_key"]
            assert rc["ranker_pred"] == rp["ranker_pred"]
            assert rc["rank_score"] == rp["rank_score"]
            assert rc["total_score"] == rp["total_score"]
            assert rc["regime_code"] == rp["regime_code"]
            assert rc["boundary_margin"] == rp["boundary_margin"]
            assert rc["attribution_json"] == rp["attribution_json"]

            # Verify exact TreeSHAP additivity: sum(contributions) + shap_bias == ranker_pred
            attr = orjson.loads(rc["attribution_json"])
            shap_contribs = [float(f["contribution"]) for f in attr["shap_top_features"]]
            assert len(shap_contribs) == 3
            reconstructed = sum(shap_contribs) + float(attr["shap_bias"])
            assert abs(reconstructed - float(rc["ranker_pred"])) < 1e-9

        # Path traversal and tenant header mismatch guards
        trav_resp = await client.post(
            "/scoring/evaluate",
            headers=headers,
            json={
                "tenant_id": "default",
                "model_key": "panel_ranker",
                "input_lake_table": "panel_clean",
                "output_lake_table": "scored_trav",
                "spec_json": eval_spec,
                "artifact_relpath": "../../etc/passwd",
            },
        )
        assert trav_resp.status_code == 403

        mismatch_resp = await client.post(
            "/scoring/evaluate",
            headers={
                "X-AxPoint-Internal-Token": TEST_TOKEN,
                "X-AxPoint-Tenant": "other_tenant",
            },
            json={
                "tenant_id": "default",
                "model_key": "panel_ranker",
                "input_lake_table": "panel_clean",
                "output_lake_table": "scored_mismatch",
                "spec_json": eval_spec,
                "artifact_relpath": "",
            },
        )
        assert mismatch_resp.status_code == 403

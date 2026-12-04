from __future__ import annotations

import logging
import time
from datetime import date
from pathlib import Path
from typing import Any

import httpx
import numpy as np
import orjson
import polars as pl
import pyarrow as pa
import pytest
import respx
from httpx import ASGITransport

from main import app
from packs.cn_equity_research import (
    FEED_ARROW_SCHEMAS,
    FEED_EQUITY_DAILY_BARS,
    FEED_MARKET_REGIME_DAILY,
    FEED_NAMES,
    FEED_PIT_FINANCIALS,
    FEED_SECTOR_CATALOG,
    FEED_SECURITY_UNIVERSE,
    FEED_TRIPLE_BENCHMARKS_DAILY,
    PACK_ID,
    CnEquityResearchProvider,
    build_offline_seed_feeds,
)
from scoring import (
    CompositeScorecardSpec,
    DiscreteRegimeSpec,
    RegimeRuleSpec,
    RegimeThresholdCondition,
    RuleBucketSpec,
    ScorecardGroupSpec,
    TemporalRankerTrainRequest,
    classify_discrete_regimes,
    evaluate_composite_scorecard,
    train_purged_ranker,
)
from security import OutboundBlocked, SecretFilter

TEST_TOKEN = "step40-cn-equity-internal-token-0123456789abcdef"
PUBLIC_TEST_ORIGIN = "https://93.184.216.34"


@pytest.mark.asyncio
async def test_cn_equity_pack_blocked_when_disabled_or_mismatched(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """Without X-AxPoint-Enabled-Pack: cn_equity_research, all endpoints fail with 403."""
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    cfg = {
        "pack_id": PACK_ID,
        "provider_key": "default",
        "params": {"mode": "OFFLINE_SEED"},
    }
    base_headers = {
        "X-AxPoint-Internal-Token": TEST_TOKEN,
        "X-AxPoint-Tenant": "default",
    }

    endpoints_and_payloads: tuple[tuple[str, dict[str, Any]], ...] = (
        (
            "/connectors/test",
            {
                "connector_type": "EXTENSION_FEED",
                "config": cfg,
                "enabled_pack": PACK_ID,
            },
        ),
        (
            "/connectors/discover",
            {
                "connector_type": "EXTENSION_FEED",
                "config": cfg,
                "enabled_pack": PACK_ID,
            },
        ),
        (
            "/connectors/preview",
            {
                "connector_type": "EXTENSION_FEED",
                "config": cfg,
                "ref": {"name": FEED_SECTOR_CATALOG},
                "limit": 5,
                "enabled_pack": PACK_ID,
            },
        ),
        (
            "/connectors/sync",
            {
                "tenant_id": "default",
                "dataset_id": "ds_blocked",
                "batch_id": "b_blocked_01",
                "connector_type": "EXTENSION_FEED",
                "config": cfg,
                "source_ref": {"name": FEED_SECTOR_CATALOG},
                "sync_mode": "SNAPSHOT",
                "enabled_pack": PACK_ID,
                "lake_table": "blocked_sector_tbl",
            },
        ),
    )

    async with httpx.AsyncClient(
        transport=ASGITransport(app=app),
        base_url="http://sidecar.local",
    ) as client:
        for endpoint, payload in endpoints_and_payloads:
            resp = await client.post(endpoint, headers=base_headers, json=payload)
            assert resp.status_code == 403, f"{endpoint} expected 403, got {resp.status_code}"
            assert resp.json()["error_code"] == "PACK_DISABLED"

        mismatch_headers = {**base_headers, "X-AxPoint-Enabled-Pack": "other_pack"}
        for endpoint, payload in endpoints_and_payloads:
            clean_payload = {k: v for k, v in payload.items() if k != "enabled_pack"}
            resp = await client.post(endpoint, headers=mismatch_headers, json=clean_payload)
            assert resp.status_code == 403
            assert resp.json()["error_code"] == "PACK_DISABLED"


def test_offline_seed_speed_determinism_and_all_six_feed_invariants() -> None:
    """Cold vectorized seed runs in < 300ms and satisfies all 6 schema/domain invariants."""
    t0 = time.perf_counter()
    feeds_a = build_offline_seed_feeds(seed=202605, use_cache=False)
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    assert elapsed_ms < 300.0, f"expected < 300ms cold seed generation, took {elapsed_ms:.1f}ms"

    feeds_b = build_offline_seed_feeds(seed=202605, use_cache=False)
    feeds_other = build_offline_seed_feeds(seed=202699, use_cache=False)

    assert tuple(feeds_a.keys()) == FEED_NAMES
    for name in FEED_NAMES:
        assert feeds_a[name].schema == FEED_ARROW_SCHEMAS[name]
        assert feeds_a[name].equals(feeds_b[name]), f"{name} must be bit-reproducible"
    assert not feeds_a[FEED_EQUITY_DAILY_BARS].equals(feeds_other[FEED_EQUITY_DAILY_BARS])

    # 1) sector_catalog: 124 Shenwan L2 sectors, exact 21 core + 103 non-core, valid DAG edges
    sec_tbl = feeds_a[FEED_SECTOR_CATALOG]
    assert sec_tbl.num_rows == 124
    sec_codes = sec_tbl["sector_code"].to_pylist()
    assert sec_codes == [f"SW2_{i:03d}" for i in range(1, 125)]
    in_core_flags = sec_tbl["in_core_pool"].to_pylist()
    assert sum(1 for flag in in_core_flags if flag is True) == 21
    assert sum(1 for flag in in_core_flags if flag is False) == 103
    core_names = {
        name
        for name, flag in zip(sec_tbl["sector_name"].to_pylist(), in_core_flags, strict=True)
        if flag
    }
    for expected_core in (
        "半导体",
        "消费电子",
        "自动化设备",
        "电池",
        "光伏设备",
        "航空装备",
        "医疗器械",
    ):
        assert expected_core in core_names
    valid_code_set = set(sec_codes)
    for code, upstream in zip(
        sec_codes, sec_tbl["upstream_sector_code"].to_pylist(), strict=True
    ):
        assert upstream in valid_code_set
        assert upstream != code, f"self-loop forbidden on sector {code}"

    # 2) security_universe: 120 securities (84 core + 36 non-core) + ST / NEW_LISTING / LOCKUP
    uni_tbl = feeds_a[FEED_SECURITY_UNIVERSE]
    assert uni_tbl.num_rows == 120
    assert len(set(uni_tbl["symbol"].to_pylist())) == 120
    assert sum(1 for v in uni_tbl["in_core_pool"].to_pylist() if v) == 84
    assert sum(1 for v in uni_tbl["is_st"].to_pylist() if v) == 4
    assert sum(1 for d in uni_tbl["listed_days"].to_pylist() if d is not None and d < 60) == 4
    assert sum(1 for v in uni_tbl["has_lockup_or_reduction_alert"].to_pylist() if v) == 4
    assert sum(1 for v in uni_tbl["is_watched"].to_pylist() if v) == 12
    assert set(uni_tbl["risk_flags"].to_pylist()) == {
        "NONE",
        "ST",
        "LOCKUP_ALERT",
        "NEW_LISTING",
    }

    # 3) pit_financials: 720 rows, announce_date > report_period by 25..90d, 2 muted loss-makers
    pit_tbl = feeds_a[FEED_PIT_FINANCIALS]
    assert pit_tbl.num_rows == 720
    for rp_s, ann_s in zip(
        pit_tbl["report_period"].to_pylist(),
        pit_tbl["announce_date"].to_pylist(),
        strict=True,
    ):
        assert rp_s is not None and ann_s is not None
        assert ann_s > rp_s
        lag_days = (date.fromisoformat(ann_s) - date.fromisoformat(rp_s)).days
        assert 25 <= lag_days <= 90, f"unexpected disclosure lag {lag_days}d ({rp_s} -> {ann_s})"

    pe_vals = pit_tbl["pe_sector_pct"].to_pylist()
    muted_pe_symbols = {
        sym
        for sym, pe in zip(pit_tbl["symbol"].to_pylist(), pe_vals, strict=True)
        if pe is None or pe <= 0.0
    }
    assert len(muted_pe_symbols) == 2
    assert any(pe is None for pe in pe_vals)
    assert any(pe is not None and pe <= 0.0 for pe in pe_vals)
    for pe in pe_vals:
        if pe is not None and pe > 0.0:
            assert 0.04 <= pe <= 0.975

    # Verify CompositeScorecardSpec mutes null and <= 0 pe_sector_pct per d60_core.json
    pit_pl = pl.from_arrow(pit_tbl)
    assert isinstance(pit_pl, pl.DataFrame)
    sc_spec = CompositeScorecardSpec(
        baseline_mode="FIXED",
        fixed_baseline=100.0,
        min_score=0.0,
        max_score=200.0,
        groups=[
            ScorecardGroupSpec(
                group_key="fundamental_valuation",
                title_zh="基本面与估值",
                title_en="Fundamentals & Valuation",
                items=[
                    RuleBucketSpec(
                        key="roe_ttm",
                        label_zh="净资产收益率(TTM)",
                        label_en="ROE TTM",
                        expr_kind="RANGE",
                        source_col="roe_ttm",
                        low=0.12,
                        points=12.0,
                    ),
                    RuleBucketSpec(
                        key="pe_sector_pct",
                        label_zh="行业内估值分位",
                        label_en="Sector PE Percentile",
                        expr_kind="RANGE",
                        source_col="pe_sector_pct",
                        low=0.0001,
                        high=0.55,
                        points=8.0,
                        mute_when_null=True,
                        muted_when_expr="pe_sector_pct <= 0",
                    ),
                ],
            )
        ],
    )
    sc_res = evaluate_composite_scorecard(
        pit_pl,
        sc_spec,
        time_col="report_period",
        entity_col="symbol",
    )
    loss_rows = sc_res.df.filter(pl.col("symbol").is_in(list(muted_pe_symbols)))
    assert loss_rows.height == 12
    for b_json in loss_rows["attribution_json"].to_list():
        parsed_bd = orjson.loads(b_json)
        by_key = {it["key"]: it for it in parsed_bd["items"]}
        assert by_key["pe_sector_pct"]["status"] == "MUTED"
        assert by_key["pe_sector_pct"]["points"] == 0.0

    # 4) equity_daily_bars: 31,200 rows, sorted ascending, OHLC/RSI/vol_20d & Chinese breakouts
    bars_tbl = feeds_a[FEED_EQUITY_DAILY_BARS]
    assert bars_tbl.num_rows == 31_200
    bar_dates = bars_tbl["trade_date"].to_pylist()
    assert bar_dates == sorted(bar_dates)
    unique_dates = sorted(set(d for d in bar_dates if d is not None))
    assert len(unique_dates) == 260

    open_np = bars_tbl["open_price"].to_numpy(zero_copy_only=False)
    high_np = bars_tbl["high_price"].to_numpy(zero_copy_only=False)
    low_np = bars_tbl["low_price"].to_numpy(zero_copy_only=False)
    close_np = bars_tbl["close_price"].to_numpy(zero_copy_only=False)
    vol_np = bars_tbl["volume_lots"].to_numpy(zero_copy_only=False)
    rsi_np = bars_tbl["rsi_12"].to_numpy(zero_copy_only=False)
    vol20_np = bars_tbl["volatility_20d"].to_numpy(zero_copy_only=False)

    assert bool(np.all(open_np > 0.0))
    assert bool(np.all(close_np > 0.0))
    assert bool(np.all(low_np > 0.0))
    assert bool(np.all(low_np <= np.minimum(open_np, close_np)))
    assert bool(np.all(high_np >= np.maximum(open_np, close_np)))
    assert bool(np.all(vol_np >= 0.0))
    assert bool(np.all((rsi_np >= 0.0) & (rsi_np <= 100.0)))
    assert bool(np.all((vol20_np >= 0.010) & (vol20_np <= 0.055)))
    assert bool(np.any(vol20_np >= 0.038))
    assert bool(np.any(vol20_np < 0.030))

    bars_pl = pl.from_arrow(bars_tbl)
    assert isinstance(bars_pl, pl.DataFrame)
    latest_date = unique_dates[-1]
    latest_core_breakouts = bars_pl.filter(
        (pl.col("trade_date") == latest_date)
        & (pl.col("in_core_pool") == True)  # noqa: E712
        & pl.col("breakout_state").is_in(["首日突破", "连创新高", "回踩守稳"])
    )
    assert latest_core_breakouts.height >= 6
    assert set(latest_core_breakouts["breakout_state"].to_list()) == {
        "首日突破",
        "连创新高",
        "回踩守稳",
    }

    # 5) market_regime_daily: 260 rows matching exact d60_core.json 6-state classifier
    reg_tbl = feeds_a[FEED_MARKET_REGIME_DAILY]
    assert reg_tbl.num_rows == 260
    to_ma20_np = reg_tbl["turnover_vs_ma20"].to_numpy(zero_copy_only=False)
    assert bool(np.all((to_ma20_np >= 0.70) & (to_ma20_np <= 1.40)))
    reg_pl = pl.from_arrow(reg_tbl)
    assert isinstance(reg_pl, pl.DataFrame)
    regime_spec = DiscreteRegimeSpec(
        agg_mode="FIRST",
        default_regime_code="MILD_RECOVERY",
        default_label_zh="温和回暖",
        default_label_en="Mild Recovery",
        default_allow_new_entries=True,
        rules=[
            RegimeRuleSpec(
                regime_code="STRONG_SURGE",
                label_zh="放量偏强",
                allow_new_entries=True,
                conditions=[
                    RegimeThresholdCondition(source_col="ma20_above_ratio", low=0.62, scale=0.15),
                    RegimeThresholdCondition(source_col="turnover_vs_ma20", low=1.12, scale=0.25),
                    RegimeThresholdCondition(source_col="median_ret_20d", low=0.02, scale=0.05),
                ],
            ),
            RegimeRuleSpec(
                regime_code="SURGE_CAUTIOUS",
                label_zh="放量谨慎",
                allow_new_entries=True,
                conditions=[
                    RegimeThresholdCondition(source_col="turnover_vs_ma20", low=1.18, scale=0.25),
                    RegimeThresholdCondition(source_col="broken_limit_ratio", low=0.32, scale=0.15),
                ],
            ),
            RegimeRuleSpec(
                regime_code="NEUTRAL_STANDBY",
                label_zh="中性观望",
                allow_new_entries=False,
                conditions=[
                    RegimeThresholdCondition(source_col="ma20_above_ratio", high=0.36, scale=0.15),
                    RegimeThresholdCondition(source_col="median_ret_20d", high=-0.025, scale=0.05),
                    RegimeThresholdCondition(
                        source_col="margin_20d_roc_lag1", high=-0.01, scale=0.04
                    ),
                ],
            ),
            RegimeRuleSpec(
                regime_code="WEAK_HIGH_VOL",
                label_zh="弱势放量",
                allow_new_entries=True,
                conditions=[
                    RegimeThresholdCondition(source_col="ma20_above_ratio", high=0.42, scale=0.15),
                    RegimeThresholdCondition(source_col="turnover_vs_ma20", low=1.05, scale=0.25),
                ],
            ),
            RegimeRuleSpec(
                regime_code="WEAK_LOW_VOL",
                label_zh="弱势缩量",
                allow_new_entries=True,
                conditions=[
                    RegimeThresholdCondition(source_col="ma20_above_ratio", high=0.44, scale=0.15),
                    RegimeThresholdCondition(
                        source_col="turnover_vs_ma20",
                        high=0.92,
                        high_inclusive=False,
                        scale=0.20,
                    ),
                ],
            ),
        ],
    )
    reg_out = classify_discrete_regimes(reg_pl, regime_spec, time_col="trade_date")
    codes = reg_out.step_df["regime_code"].to_list()
    assert set(codes) == {
        "STRONG_SURGE",
        "MILD_RECOVERY",
        "SURGE_CAUTIOUS",
        "NEUTRAL_STANDBY",
        "WEAK_HIGH_VOL",
        "WEAK_LOW_VOL",
    }
    # Longest contiguous NEUTRAL_STANDBY window must be >= 15 steps, and latest step active
    max_neutral_streak = 0
    cur_streak = 0
    for code in codes:
        if code == "NEUTRAL_STANDBY":
            cur_streak += 1
            max_neutral_streak = max(max_neutral_streak, cur_streak)
        else:
            cur_streak = 0
    assert max_neutral_streak >= 15
    assert reg_out.latest_regime_code in {"STRONG_SURGE", "MILD_RECOVERY"}
    assert reg_out.step_df["allow_new_entries"].to_list()[-1] is True

    # 6) triple_benchmarks_daily: 780 rows, exact 3 benchmarks
    bm_tbl = feeds_a[FEED_TRIPLE_BENCHMARKS_DAILY]
    assert bm_tbl.num_rows == 780
    bm_pairs = set(
        zip(
            bm_tbl["bench_key"].to_pylist(),
            bm_tbl["bench_name"].to_pylist(),
            strict=True,
        )
    )
    assert bm_pairs == {
        ("CSI300_TR", "沪深300全收益指数"),
        ("CSI1000", "中证1000指数"),
        ("CORE21_EW", "21目标行业全成分等权指数"),
    }

    # Verify top-quality core-pool basket outperforms all 3 benchmarks across the 260-day window
    bm_pl = pl.from_arrow(bm_tbl)
    assert isinstance(bm_pl, pl.DataFrame)
    bm_cum_rets: dict[str, float] = {}
    for bk in ("CSI300_TR", "CSI1000", "CORE21_EW"):
        lvls = bm_pl.filter(pl.col("bench_key") == bk).sort("trade_date")["close_level"].to_list()
        bm_cum_rets[bk] = float(lvls[-1]) / float(lvls[0]) - 1.0

    first_date = unique_dates[0]
    uni_pl = pl.from_arrow(uni_tbl)
    assert isinstance(uni_pl, pl.DataFrame)
    top_core_syms = (
        pit_pl.filter(pl.col("report_period") == "2024-09-30")
        .join(uni_pl, on="symbol")
        .filter((pl.col("in_core_pool") == True) & (pl.col("risk_flags") == "NONE"))  # noqa: E712
        .sort("roe_ttm", descending=True)
        .head(12)["symbol"]
        .to_list()
    )
    p0 = bars_pl.filter(
        (pl.col("trade_date") == first_date) & pl.col("symbol").is_in(top_core_syms)
    ).sort("symbol")["close_price"]
    p1 = bars_pl.filter(
        (pl.col("trade_date") == latest_date) & pl.col("symbol").is_in(top_core_syms)
    ).sort("symbol")["close_price"]
    basket_cum_ret = float(((p1 / p0) - 1.0).mean())  # type: ignore[arg-type]
    for bk, bm_ret in bm_cum_rets.items():
        assert basket_cum_ret > bm_ret, (
            f"expected positive excess over {bk}: {basket_cum_ret:.4f} <= {bm_ret:.4f}"
        )


@pytest.mark.asyncio
async def test_cn_equity_pack_discover_preview_sync_incremental_and_ranker_ic(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """Verify discover, preview, full & incremental DuckLake sync, and positive RankIC."""
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    headers = {
        "X-AxPoint-Internal-Token": TEST_TOKEN,
        "X-AxPoint-Tenant": "default",
        "X-AxPoint-Enabled-Pack": PACK_ID,
    }
    default_cfg = {
        "pack_id": PACK_ID,
        "provider_key": "default",
        "params": {"mode": "OFFLINE_SEED", "seed": 202605},
    }

    expected_counts = {
        FEED_SECTOR_CATALOG: 124,
        FEED_SECURITY_UNIVERSE: 120,
        FEED_PIT_FINANCIALS: 720,
        FEED_EQUITY_DAILY_BARS: 31_200,
        FEED_MARKET_REGIME_DAILY: 260,
        FEED_TRIPLE_BENCHMARKS_DAILY: 780,
    }

    async with httpx.AsyncClient(
        transport=ASGITransport(app=app),
        base_url="http://sidecar.local",
    ) as client:
        t_resp = await client.post(
            "/connectors/test",
            headers=headers,
            json={"connector_type": "EXTENSION_FEED", "config": default_cfg},
        )
        assert t_resp.status_code == 200
        assert t_resp.json()["ok"] is True

        d_resp = await client.post(
            "/connectors/discover",
            headers=headers,
            json={"connector_type": "EXTENSION_FEED", "config": default_cfg},
        )
        assert d_resp.status_code == 200
        discovered = d_resp.json()
        assert [obj["ref"]["name"] for obj in discovered] == list(FEED_NAMES)

        # Preview via ref.name, ref.table, params.feed, and direct provider_key
        for ref_variant in (
            {"name": FEED_SECTOR_CATALOG},
            {"table": FEED_SECTOR_CATALOG},
            {"feed": FEED_SECTOR_CATALOG},
        ):
            p_resp = await client.post(
                "/connectors/preview",
                headers=headers,
                json={
                    "connector_type": "EXTENSION_FEED",
                    "config": default_cfg,
                    "ref": ref_variant,
                    "limit": 4,
                },
            )
            assert p_resp.status_code == 200
            assert len(p_resp.json()["rows"]) == 4

        direct_key_cfg = {
            "pack_id": PACK_ID,
            "provider_key": FEED_TRIPLE_BENCHMARKS_DAILY,
            "params": {"mode": "OFFLINE_SEED"},
        }
        p_direct = await client.post(
            "/connectors/preview",
            headers=headers,
            json={
                "connector_type": "EXTENSION_FEED",
                "config": direct_key_cfg,
                "ref": {},
                "limit": 6,
            },
        )
        assert p_direct.status_code == 200
        assert len(p_direct.json()["rows"]) == 6

        # Snapshot sync all 6 feeds into DuckLake
        for feed_name, exp_rows in expected_counts.items():
            s_resp = await client.post(
                "/connectors/sync",
                headers=headers,
                json={
                    "tenant_id": "default",
                    "dataset_id": f"ds_{feed_name}",
                    "batch_id": f"b_snap_{feed_name}",
                    "connector_type": "EXTENSION_FEED",
                    "config": default_cfg,
                    "source_ref": {"name": feed_name},
                    "sync_mode": "SNAPSHOT",
                    "lake_table": f"eq_{feed_name}",
                },
            )
            assert s_resp.status_code == 200, s_resp.text
            assert s_resp.json()["rows_written"] == exp_rows

        # Incremental cursor_from check (APPEND & UPSERT return newer trade_date rows)
        provider = CnEquityResearchProvider()
        all_dates = sorted(
            set(
                d
                for d in build_offline_seed_feeds(202605)[FEED_MARKET_REGIME_DAILY][
                    "trade_date"
                ].to_pylist()
                if d is not None
            )
        )
        cutoff_date = all_dates[-4]  # exactly 3 newer dates remain!
        latest_date = all_dates[-1]

        for inc_mode in ("APPEND", "UPSERT"):
            inc_batches = list(
                provider.fetch_batches(
                    {"name": FEED_EQUITY_DAILY_BARS},
                    inc_mode,
                    "trade_date",
                    cutoff_date,
                    {"mode": "OFFLINE_SEED", "seed": 202605},
                    {},
                )
            )
            inc_tbl = pa.Table.from_batches([b.batch for b in inc_batches if b.batch.num_rows > 0])
            assert inc_tbl.num_rows == 3 * 120
            returned_dates = set(inc_tbl["trade_date"].to_pylist())
            assert returned_dates == set(all_dates[-3:])
            assert all(d is not None and d > cutoff_date for d in returned_dates)
            assert inc_batches[-1].cursor_to == latest_date

        # Caught-up incremental call yields 0 new rows
        caught_up_batches = list(
            provider.fetch_batches(
                {"name": FEED_MARKET_REGIME_DAILY},
                "APPEND",
                "trade_date",
                latest_date,
                {"mode": "OFFLINE_SEED", "seed": 202605},
                {},
            )
        )
        assert sum(b.batch.num_rows for b in caught_up_batches) == 0
        assert caught_up_batches[-1].cursor_to == latest_date

    # Verify positive OOS RankIC via purged LightGBM ranker (60-step embargo) on synced bars
    train_res = train_purged_ranker(
        TemporalRankerTrainRequest(
            tenant_id="default",
            model_key="d60_core_test",
            source_table="eq_equity_daily_bars",
            time_col="trade_date",
            entity_col="symbol",
            group_col="sector_code",
            feature_cols=[
                "ma20_slope",
                "rsi_12",
                "cost_concentration",
                "large_order_net_ratio",
                "rel_sector_20d",
                "volatility_20d",
            ],
            label_col="fwd_excess_60d",
            train_end_step=all_dates[159],
            horizon_steps=60,
            embargo_steps=60,
            validation_windows=[(all_dates[165], all_dates[199])],
            deterministic_seed=202605,
        ),
        data_root=tmp_path,
    )
    assert train_res.embargo_dropped_rows == 60 * 120
    assert float(train_res.metrics_json["rank_ic_mean"]) > 0.15
    assert float(train_res.metrics_json["top_decile_spread"]) > 0.02


@respx.mock
def test_public_vs_token_channel_switching_secret_hygiene_and_ssrf_guard(
    caplog: pytest.LogCaptureFixture,
) -> None:
    """Verify public/token switching, fallback_offline, zero secret logging, and SSRF guard."""
    provider = CnEquityResearchProvider()
    public_base = f"{PUBLIC_TEST_ORIGIN}/public_mkt"
    token_base = f"{PUBLIC_TEST_ORIGIN}/token_pro"
    sensitive_tok = "tok_live_ultra_secret_value_99887766"

    # Attach SecretFilter and capture DEBUG logs to verify zero credential leakage
    sec_filter = SecretFilter()
    target_logger = logging.getLogger("packs.cn_equity_research.provider")
    target_logger.addFilter(sec_filter)
    caplog.set_level(logging.DEBUG)

    # 1) Public channel selected when no api_token is present
    pub_route = respx.get(f"{public_base}/{FEED_TRIPLE_BENCHMARKS_DAILY}").mock(
        return_value=httpx.Response(
            200,
            json={
                "rows": [
                    {
                        "trade_date": "2026-03-19",
                        "bench_key": "CSI300_TR",
                        "bench_name": "沪深300全收益指数",
                        "close_level": 4310.5,
                        "step_return": 0.0042,
                    },
                    {
                        "trade_date": "2026-03-20",
                        "bench_key": "CSI300_TR",
                        "bench_name": "沪深300全收益指数",
                        "close_level": 4355.8,
                        "step_return": 0.0105,
                    },
                ]
            },
        )
    )
    pub_tbl = provider.preview(
        {"name": FEED_TRIPLE_BENCHMARKS_DAILY},
        10,
        {"public_api_base_url": public_base, "token_api_base_url": token_base},
        {},
    )
    assert pub_route.call_count == 1
    assert pub_tbl.schema == FEED_ARROW_SCHEMAS[FEED_TRIPLE_BENCHMARKS_DAILY]
    assert pub_tbl.num_rows == 2

    # 2) Public channel fallback_offline=True gracefully degrades on upstream 503
    respx.get(f"{public_base}/{FEED_SECTOR_CATALOG}").mock(
        return_value=httpx.Response(503, text="service unavailable")
    )
    fb_tbl = provider.preview(
        {"name": FEED_SECTOR_CATALOG},
        5,
        {"public_api_base_url": public_base, "fallback_offline": True, "seed": 202605},
        {},
    )
    assert fb_tbl.num_rows == 5
    assert fb_tbl.schema == FEED_ARROW_SCHEMAS[FEED_SECTOR_CATALOG]

    # 3) Authenticated TOKEN channel automatically selected when api_token is supplied
    tok_route = respx.post(token_base).mock(
        return_value=httpx.Response(
            200,
            json={
                "code": 0,
                "data": {
                    "fields": [
                        "trade_date",
                        "bench_key",
                        "bench_name",
                        "close_level",
                        "step_return",
                    ],
                    "items": [
                        ["2026-03-18", "CORE21_EW", "21目标行业全成分等权指数", 1120.0, 0.003],
                        ["2026-03-20", "CORE21_EW", "21目标行业全成分等权指数", 1142.4, 0.020],
                    ],
                },
            },
        )
    )
    tok_batches = list(
        provider.fetch_batches(
            {"name": FEED_TRIPLE_BENCHMARKS_DAILY},
            "APPEND",
            "trade_date",
            "2026-03-18",
            {"public_api_base_url": public_base, "token_api_base_url": token_base},
            {"api_token": sensitive_tok},
        )
    )
    assert tok_route.call_count == 1
    sent_req = tok_route.calls[0].request
    assert sent_req.headers.get("authorization") == f"Bearer {sensitive_tok}"
    tok_tbl = pa.Table.from_batches([b.batch for b in tok_batches])
    assert tok_tbl.num_rows == 1
    assert tok_tbl["trade_date"].to_pylist() == ["2026-03-20"]
    assert tok_batches[-1].cursor_to == "2026-03-20"

    # Token rejection (401) must never leak raw token in exception message or logs
    respx.post(token_base).mock(return_value=httpx.Response(401, json={"msg": "invalid token"}))
    with pytest.raises(Exception) as auth_exc_info:
        provider.test_connection(
            {"token_api_base_url": token_base},
            {"api_token": sensitive_tok},
        )
    assert sensitive_tok not in str(auth_exc_info.value)
    for rec in caplog.records:
        sec_filter.filter(rec)
        assert sensitive_tok not in rec.getMessage()

    # 4) SSRF guard blocks loopback, localhost, RFC1918 private IPs, metadata IP, and evil redirects
    for forbidden_url in (
        "http://127.0.0.1:8888/api",
        "http://localhost:9000/api",
        "http://10.12.34.56/api",
        "http://192.168.1.10/api",
        "http://169.254.169.254/latest/meta-data/",
    ):
        with pytest.raises(OutboundBlocked):
            provider.preview(
                {"name": FEED_SECTOR_CATALOG},
                5,
                {
                    "public_api_base_url": forbidden_url,
                    "fallback_offline": True,  # SSRF block must NOT be swallowed by fallback!
                },
                {},
                allow_private_network=False,
            )
        with pytest.raises(OutboundBlocked):
            provider.discover(
                {"token_api_base_url": forbidden_url},
                {"api_token": sensitive_tok},
                allow_private_network=False,
            )

    # Evil redirect hop from public IP to loopback must also raise OutboundBlocked
    respx.get(f"{public_base}/{FEED_MARKET_REGIME_DAILY}").mock(
        return_value=httpx.Response(
            302,
            headers={"Location": "http://127.0.0.1:8001/internal"},
        )
    )
    with pytest.raises(OutboundBlocked):
        provider.preview(
            {"name": FEED_MARKET_REGIME_DAILY},
            5,
            {"public_api_base_url": public_base, "fallback_offline": True},
            {},
            allow_private_network=False,
        )

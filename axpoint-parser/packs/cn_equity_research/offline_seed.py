from __future__ import annotations

from dataclasses import dataclass
from datetime import date, timedelta
from functools import lru_cache
from typing import Final

import numpy as np
import pyarrow as pa
from numpy.lib.stride_tricks import sliding_window_view

from schemas import DataType, DiscoveredColumn, DiscoveredObject, SourceKind

PACK_ID: Final[str] = "cn_equity_research"
DEFAULT_OFFLINE_SEED: Final[int] = 202605

FEED_SECTOR_CATALOG: Final[str] = "sector_catalog"
FEED_SECURITY_UNIVERSE: Final[str] = "security_universe"
FEED_PIT_FINANCIALS: Final[str] = "pit_financials"
FEED_EQUITY_DAILY_BARS: Final[str] = "equity_daily_bars"
FEED_MARKET_REGIME_DAILY: Final[str] = "market_regime_daily"
FEED_TRIPLE_BENCHMARKS_DAILY: Final[str] = "triple_benchmarks_daily"

FEED_NAMES: Final[tuple[str, ...]] = (
    FEED_SECTOR_CATALOG,
    FEED_SECURITY_UNIVERSE,
    FEED_PIT_FINANCIALS,
    FEED_EQUITY_DAILY_BARS,
    FEED_MARKET_REGIME_DAILY,
    FEED_TRIPLE_BENCHMARKS_DAILY,
)

REPORT_PERIODS: Final[tuple[str, ...]] = (
    "2024-09-30",
    "2024-12-31",
    "2025-03-31",
    "2025-06-30",
    "2025-09-30",
    "2025-12-31",
)

BENCHMARKS: Final[tuple[tuple[str, str, float], ...]] = (
    ("CSI300_TR", "沪深300全收益指数", 4200.0),
    ("CSI1000", "中证1000指数", 5800.0),
    ("CORE21_EW", "21目标行业全成分等权指数", 1000.0),
)

# Exact 21 core-pool Shenwan Level-2 sectors (SW2_001 .. SW2_021)
_CORE_SECTORS: Final[tuple[tuple[str, str, str, str], ...]] = (
    ("SW2_001", "半导体", "硬科技与电子", "SW2_044"),
    ("SW2_002", "消费电子", "硬科技与电子", "SW2_001"),
    ("SW2_003", "光学光电子", "硬科技与电子", "SW2_004"),
    ("SW2_004", "元件", "硬科技与电子", "SW2_031"),
    ("SW2_005", "通信设备", "数字基础设施", "SW2_004"),
    ("SW2_006", "计算机设备", "数字基础设施", "SW2_001"),
    ("SW2_007", "软件开发", "数字基础设施", "SW2_006"),
    ("SW2_008", "IT服务", "数字基础设施", "SW2_007"),
    ("SW2_009", "自动化设备", "高端制造装备", "SW2_016"),
    ("SW2_010", "通用设备", "高端制造装备", "SW2_033"),
    ("SW2_011", "专用设备", "高端制造装备", "SW2_010"),
    ("SW2_012", "电网设备", "新能源与电力装备", "SW2_027"),
    ("SW2_013", "电池", "新能源与电力装备", "SW2_030"),
    ("SW2_014", "光伏设备", "新能源与电力装备", "SW2_035"),
    ("SW2_015", "风电设备", "新能源与电力装备", "SW2_037"),
    ("SW2_016", "电机", "高端制造装备", "SW2_029"),
    ("SW2_017", "军工电子", "国防与交运装备", "SW2_001"),
    ("SW2_018", "航空装备", "国防与交运装备", "SW2_017"),
    ("SW2_019", "航海装备", "国防与交运装备", "SW2_033"),
    ("SW2_020", "汽车零部件", "智能出行与医疗装备", "SW2_009"),
    ("SW2_021", "医疗器械", "智能出行与医疗装备", "SW2_003"),
)

# Exact 103 non-core Shenwan Level-2 sectors (SW2_022 .. SW2_124)
_NON_CORE_SECTOR_GROUPS: Final[tuple[tuple[str, str, tuple[str, ...]], ...]] = (
    (
        "上游资源与材料",
        "SW2_119",
        (
            "煤炭开采",
            "焦炭",
            "油气开采",
            "炼化及贸易",
            "油服工程",
            "工业金属",
            "贵金属",
            "小金属",
            "能源金属",
            "金属新材料",
            "普钢",
            "特钢",
            "冶钢原料",
            "非金属材料",
            "水泥",
            "玻璃玻纤",
        ),
    ),
    (
        "化工与轻工制造",
        "SW2_025",
        (
            "化学原料",
            "化学制品",
            "化学纤维",
            "塑料",
            "橡胶",
            "农化制品",
            "电子化学品",
            "装修建材",
            "造纸",
            "包装印刷",
            "家居用品",
            "文娱用品",
            "纺织制造",
            "服装家纺",
            "饰品",
        ),
    ),
    (
        "汽车与装备制造",
        "SW2_020",
        (
            "乘用车",
            "商用车",
            "摩托车及其他",
            "轨交设备",
            "工程机械",
            "航天装备",
            "地面兵装",
            "其他电子",
            "通信服务",
            "环保设备",
        ),
    ),
    (
        "食品饮料与农牧",
        "SW2_069",
        (
            "白酒",
            "非白酒",
            "饮料乳品",
            "休闲食品",
            "调味发酵品",
            "食品加工",
            "种植业",
            "渔业",
            "林业",
            "饲料",
            "农产品加工",
            "养殖业",
            "动物保健",
            "农业综合",
            "专业连锁",
        ),
    ),
    (
        "家电美护与商贸",
        "SW2_041",
        (
            "白色家电",
            "黑色家电",
            "小家电",
            "厨卫电器",
            "照明设备",
            "家电零部件",
            "化妆品",
            "个护用品",
            "医疗美容",
            "一般零售",
            "互联网电商",
            "贸易",
            "旅游及景区",
            "酒店餐饮",
            "教育",
            "专业服务",
        ),
    ),
    (
        "医药与传媒",
        "SW2_038",
        (
            "化学制药",
            "中药",
            "生物制品",
            "医药商业",
            "医疗服务",
            "游戏",
            "广告营销",
            "影视院线",
            "数字媒体",
            "出版",
            "电视广播",
        ),
    ),
    (
        "金融地产与基建公用",
        "SW2_022",
        (
            "国有大型银行",
            "股份制银行",
            "城商行",
            "农商行",
            "证券",
            "保险",
            "多元金融",
            "房地产开发",
            "房地产服务",
            "房屋建设",
            "基础建设",
            "专业工程",
            "装修装饰",
            "工程咨询服务",
            "电力",
            "燃气",
            "环境治理",
            "港口航运",
            "公路铁路",
            "航空物流",
        ),
    ),
)

_NAME_PREFIXES: Final[tuple[str, ...]] = (
    "华芯",
    "星航",
    "智控",
    "云帆",
    "瑞光",
    "瀚海",
    "凌霄",
    "泰岳",
    "昆仑",
    "天枢",
    "远航",
    "乾元",
    "长风",
    "晶源",
    "明阳",
    "正泰",
    "宏微",
    "天合",
    "启明星",
    "金辰",
    "锦浪",
    "华峰",
    "中创",
    "国盾",
)

_CORE_SUFFIXES: Final[tuple[str, ...]] = (
    "微电",
    "精密",
    "光电",
    "智造",
    "电气",
    "新能",
    "信息",
    "装备",
    "科技",
    "传感",
    "电控",
    "医疗",
)

_NON_CORE_SUFFIXES: Final[tuple[str, ...]] = (
    "新材",
    "股份",
    "实业",
    "发展",
    "能源",
    "药业",
    "控股",
    "国际",
    "集团",
)

_HOLIDAYS: Final[frozenset[date]] = frozenset(
    {
        # 2025 major market holidays
        date(2025, 1, 1),
        date(2025, 1, 28),
        date(2025, 1, 29),
        date(2025, 1, 30),
        date(2025, 1, 31),
        date(2025, 2, 3),
        date(2025, 2, 4),
        date(2025, 4, 4),
        date(2025, 5, 1),
        date(2025, 5, 2),
        date(2025, 5, 5),
        date(2025, 6, 2),
        date(2025, 10, 1),
        date(2025, 10, 2),
        date(2025, 10, 3),
        date(2025, 10, 6),
        date(2025, 10, 7),
        date(2025, 10, 8),
        # 2026 New Year & Spring Festival holidays
        date(2026, 1, 1),
        date(2026, 1, 2),
        date(2026, 2, 16),
        date(2026, 2, 17),
        date(2026, 2, 18),
        date(2026, 2, 19),
        date(2026, 2, 20),
        date(2026, 2, 23),
    }
)


@dataclass(frozen=True)
class FeedContractSpec:
    """Authoritative schema and discovery contract for a cn_equity_research logical feed."""

    feed_name: str
    display_name: str
    source_kind: SourceKind
    arrow_schema: pa.Schema
    primary_key: tuple[str, ...]
    suggested_cursor: str | None
    estimated_rows: int


def _arrow_type_to_datatype(arrow_type: pa.DataType) -> tuple[str, DataType]:
    if pa.types.is_boolean(arrow_type):
        return "bool", "BOOLEAN"
    if pa.types.is_integer(arrow_type):
        return "int64", "INT64"
    if pa.types.is_floating(arrow_type):
        return "float64", "FLOAT64"
    return "string", "STRING"


FEED_ARROW_SCHEMAS: Final[dict[str, pa.Schema]] = {
    FEED_SECTOR_CATALOG: pa.schema(
        [
            pa.field("sector_code", pa.string(), nullable=False),
            pa.field("sector_name", pa.string(), nullable=False),
            pa.field("macro_group", pa.string(), nullable=False),
            pa.field("in_core_pool", pa.bool_(), nullable=False),
            pa.field("upstream_sector_code", pa.string(), nullable=False),
            pa.field("ret_1d", pa.float64(), nullable=False),
            pa.field("ret_20d", pa.float64(), nullable=False),
            pa.field("ret_60d", pa.float64(), nullable=False),
            pa.field("large_order_net_yi", pa.float64(), nullable=False),
            pa.field("large_order_ratio", pa.float64(), nullable=False),
        ]
    ),
    FEED_SECURITY_UNIVERSE: pa.schema(
        [
            pa.field("symbol", pa.string(), nullable=False),
            pa.field("security_name", pa.string(), nullable=False),
            pa.field("sector_code", pa.string(), nullable=False),
            pa.field("sector_name", pa.string(), nullable=False),
            pa.field("in_core_pool", pa.bool_(), nullable=False),
            pa.field("listed_days", pa.int64(), nullable=False),
            pa.field("is_st", pa.bool_(), nullable=False),
            pa.field("has_lockup_or_reduction_alert", pa.bool_(), nullable=False),
            pa.field("risk_flags", pa.string(), nullable=False),
            pa.field("is_watched", pa.bool_(), nullable=False),
            pa.field("float_mkt_cap_yi", pa.float64(), nullable=False),
        ]
    ),
    FEED_PIT_FINANCIALS: pa.schema(
        [
            pa.field("symbol", pa.string(), nullable=False),
            pa.field("report_period", pa.string(), nullable=False),
            pa.field("announce_date", pa.string(), nullable=False),
            pa.field("roe_ttm", pa.float64(), nullable=False),
            pa.field("rev_yoy", pa.float64(), nullable=False),
            pa.field("profit_yoy", pa.float64(), nullable=False),
            pa.field("ocf_to_np", pa.float64(), nullable=False),
            pa.field("gross_margin_stability", pa.float64(), nullable=False),
            pa.field("pe_sector_pct", pa.float64(), nullable=True),
            pa.field("debt_to_asset", pa.float64(), nullable=False),
        ]
    ),
    FEED_EQUITY_DAILY_BARS: pa.schema(
        [
            pa.field("trade_date", pa.string(), nullable=False),
            pa.field("symbol", pa.string(), nullable=False),
            pa.field("sector_code", pa.string(), nullable=False),
            pa.field("in_core_pool", pa.bool_(), nullable=False),
            pa.field("open_price", pa.float64(), nullable=False),
            pa.field("high_price", pa.float64(), nullable=False),
            pa.field("low_price", pa.float64(), nullable=False),
            pa.field("close_price", pa.float64(), nullable=False),
            pa.field("volume_lots", pa.float64(), nullable=False),
            pa.field("turnover_rate", pa.float64(), nullable=False),
            pa.field("ma5", pa.float64(), nullable=False),
            pa.field("ma20", pa.float64(), nullable=False),
            pa.field("ma60", pa.float64(), nullable=False),
            pa.field("ma20_slope", pa.float64(), nullable=False),
            pa.field("rsi_12", pa.float64(), nullable=False),
            pa.field("pullback_vol_ratio_5d", pa.float64(), nullable=False),
            pa.field("volatility_20d", pa.float64(), nullable=False),
            pa.field("cost_concentration", pa.float64(), nullable=False),
            pa.field("large_order_net_ratio", pa.float64(), nullable=False),
            pa.field("rel_sector_20d", pa.float64(), nullable=False),
            pa.field("vol_ratio", pa.float64(), nullable=False),
            pa.field("high_20d_prev", pa.float64(), nullable=False),
            pa.field("breakout_state", pa.string(), nullable=False),
            pa.field("tradable", pa.bool_(), nullable=False),
            pa.field("fwd_excess_60d", pa.float64(), nullable=True),
        ]
    ),
    FEED_MARKET_REGIME_DAILY: pa.schema(
        [
            pa.field("trade_date", pa.string(), nullable=False),
            pa.field("index_close", pa.float64(), nullable=False),
            pa.field("turnover_vs_ma20", pa.float64(), nullable=False),
            pa.field("ma20_above_ratio", pa.float64(), nullable=False),
            pa.field("median_ret_5d", pa.float64(), nullable=False),
            pa.field("median_ret_20d", pa.float64(), nullable=False),
            pa.field("median_ret_60d", pa.float64(), nullable=False),
            pa.field("broken_limit_ratio", pa.float64(), nullable=False),
            pa.field("margin_20d_roc_lag1", pa.float64(), nullable=False),
            pa.field("limit_up_count", pa.int64(), nullable=False),
            pa.field("limit_down_count", pa.int64(), nullable=False),
            pa.field("broken_limit_count", pa.int64(), nullable=False),
        ]
    ),
    FEED_TRIPLE_BENCHMARKS_DAILY: pa.schema(
        [
            pa.field("trade_date", pa.string(), nullable=False),
            pa.field("bench_key", pa.string(), nullable=False),
            pa.field("bench_name", pa.string(), nullable=False),
            pa.field("close_level", pa.float64(), nullable=False),
            pa.field("step_return", pa.float64(), nullable=False),
        ]
    ),
}

FEED_SPECS: Final[dict[str, FeedContractSpec]] = {
    FEED_SECTOR_CATALOG: FeedContractSpec(
        feed_name=FEED_SECTOR_CATALOG,
        display_name="申万二级行业目录与资金流 (sector_catalog)",
        source_kind="API_RESOURCE",
        arrow_schema=FEED_ARROW_SCHEMAS[FEED_SECTOR_CATALOG],
        primary_key=("sector_code",),
        suggested_cursor=None,
        estimated_rows=124,
    ),
    FEED_SECURITY_UNIVERSE: FeedContractSpec(
        feed_name=FEED_SECURITY_UNIVERSE,
        display_name="证券标的池与风险标识 (security_universe)",
        source_kind="API_RESOURCE",
        arrow_schema=FEED_ARROW_SCHEMAS[FEED_SECURITY_UNIVERSE],
        primary_key=("symbol",),
        suggested_cursor=None,
        estimated_rows=120,
    ),
    FEED_PIT_FINANCIALS: FeedContractSpec(
        feed_name=FEED_PIT_FINANCIALS,
        display_name="季报实际披露日对齐财务表 (pit_financials)",
        source_kind="API_RESOURCE",
        arrow_schema=FEED_ARROW_SCHEMAS[FEED_PIT_FINANCIALS],
        primary_key=("symbol", "report_period"),
        suggested_cursor="announce_date",
        estimated_rows=720,
    ),
    FEED_EQUITY_DAILY_BARS: FeedContractSpec(
        feed_name=FEED_EQUITY_DAILY_BARS,
        display_name="证券日线与量价技术因子表 (equity_daily_bars)",
        source_kind="TIMESERIES",
        arrow_schema=FEED_ARROW_SCHEMAS[FEED_EQUITY_DAILY_BARS],
        primary_key=("trade_date", "symbol"),
        suggested_cursor="trade_date",
        estimated_rows=31200,
    ),
    FEED_MARKET_REGIME_DAILY: FeedContractSpec(
        feed_name=FEED_MARKET_REGIME_DAILY,
        display_name="市场全局阶段温度与两融日表 (market_regime_daily)",
        source_kind="TIMESERIES",
        arrow_schema=FEED_ARROW_SCHEMAS[FEED_MARKET_REGIME_DAILY],
        primary_key=("trade_date",),
        suggested_cursor="trade_date",
        estimated_rows=260,
    ),
    FEED_TRIPLE_BENCHMARKS_DAILY: FeedContractSpec(
        feed_name=FEED_TRIPLE_BENCHMARKS_DAILY,
        display_name="三重对照基准指数日线表 (triple_benchmarks_daily)",
        source_kind="TIMESERIES",
        arrow_schema=FEED_ARROW_SCHEMAS[FEED_TRIPLE_BENCHMARKS_DAILY],
        primary_key=("trade_date", "bench_key"),
        suggested_cursor="trade_date",
        estimated_rows=780,
    ),
}


def build_discovered_objects() -> list[DiscoveredObject]:
    """Build canonical DiscoveredObject descriptors for all 6 cn_equity_research feeds."""
    out: list[DiscoveredObject] = []
    for feed_name in FEED_NAMES:
        spec = FEED_SPECS[feed_name]
        cols: list[DiscoveredColumn] = []
        for field in spec.arrow_schema:
            native_t, data_t = _arrow_type_to_datatype(field.type)
            cols.append(
                DiscoveredColumn(
                    name=field.name,
                    native_type=native_t,
                    data_type=data_t,
                    nullable=field.nullable,
                )
            )
        out.append(
            DiscoveredObject(
                ref={
                    "provider_key": feed_name,
                    "feed": feed_name,
                    "name": feed_name,
                    "table": feed_name,
                },
                display_name=spec.display_name,
                source_kind=spec.source_kind,
                columns=cols,
                primary_key=list(spec.primary_key),
                suggested_cursor=spec.suggested_cursor,
                estimated_rows=spec.estimated_rows,
            )
        )
    return out


def _build_sector_definitions() -> list[tuple[str, str, str, bool, str]]:
    """Return all 124 Shenwan L2 sector tuples (code, name, macro_group, in_core, upstream)."""
    rows: list[tuple[str, str, str, bool, str]] = [
        (code, name, macro, True, upstream)
        for code, name, macro, upstream in _CORE_SECTORS
    ]
    idx = len(rows) + 1
    for macro, default_upstream, names in _NON_CORE_SECTOR_GROUPS:
        for pos, s_name in enumerate(names):
            code = f"SW2_{idx:03d}"
            # Connect upstream supply-chain edges without self-loops
            if code == default_upstream:
                upstream = "SW2_024"  # 油气开采 -> 电力/煤炭上游能源供给
            elif pos > 0 and (idx % 3 == 0):
                upstream = f"SW2_{idx - 1:03d}"
            else:
                upstream = default_upstream
            rows.append((code, s_name, macro, False, upstream))
            idx += 1
    assert len(rows) == 124
    return rows


def _generate_trading_calendar(n_days: int = 260, end_date: date = date(2026, 3, 20)) -> list[str]:
    """Generate `n_days` ascending weekday A-share trading dates ending at `end_date`."""
    collected: list[date] = []
    cur = end_date
    while len(collected) < n_days:
        if cur.weekday() < 5 and cur not in _HOLIDAYS:
            collected.append(cur)
        cur -= timedelta(days=1)
    collected.reverse()
    return [d.isoformat() for d in collected]


def _rolling_mean_2d(arr: np.ndarray, window: int) -> np.ndarray:
    """Vectorized axis-0 trailing moving average of shape (S, N) -> (S - window + 1, N)."""
    csum = np.cumsum(arr, axis=0, dtype=np.float64)
    out = csum[window - 1 :].copy()
    out[1:] -= csum[:-window]
    return out / float(window)


@dataclass(frozen=True)
class _MacroSpine:
    mkt_ret_all: np.ndarray
    index_close: np.ndarray
    turnover_vs_ma20: np.ndarray
    ma20_above_ratio: np.ndarray
    med_ret_5d: np.ndarray
    med_ret_20d: np.ndarray
    med_ret_60d: np.ndarray
    broken_limit_ratio: np.ndarray
    margin_roc_lag1: np.ndarray
    limit_up_cnt: np.ndarray
    limit_down_cnt: np.ndarray
    broken_limit_cnt: np.ndarray


def _build_macro_regime_spine(
    rng: np.random.Generator,
    total_steps: int,
    warmup_steps: int,
    n_obs: int,
) -> _MacroSpine:
    """Generate coherent step-level macro returns and 6-regime market breadth series."""
    mkt_ret = rng.normal(0.0005, 0.0055, size=total_steps)
    turnover_vs_ma20 = np.zeros(n_obs, dtype=np.float64)
    ma20_above_ratio = np.zeros(n_obs, dtype=np.float64)
    broken_limit_ratio = np.zeros(n_obs, dtype=np.float64)
    margin_roc_lag1 = np.zeros(n_obs, dtype=np.float64)
    limit_up = np.zeros(n_obs, dtype=np.int64)
    limit_down = np.zeros(n_obs, dtype=np.int64)
    broken_limit = np.zeros(n_obs, dtype=np.int64)

    # 8 macro windows across 260 trading dates covering all 6 discrete market states:
    # - turnover_vs_ma20 is centered around 1.0 (turnover / MA20 ratio in 0.76..1.34)
    # - Mid-history steps 110..134 (25 steps >= 15) hit NEUTRAL_STANDBY (中性观望, halt)
    # - Latest steps 232..259 hit constructive STRONG_SURGE (放量偏强, allow_new_entries=True)
    windows: tuple[tuple[int, int, float, float, float, float, float, int, int, int], ...] = (
        # (start, end_excl, daily_drift, to_ma20, ma20_ratio, broken_ratio, margin_roc, up, dn, brk)
        (0, 40, 0.0016, 1.03, 0.56, 0.16, 0.018, 56, 6, 11),  # 温和回暖 (MILD_RECOVERY)
        (40, 80, 0.0034, 1.25, 0.76, 0.12, 0.052, 96, 3, 13),  # 放量偏强 (STRONG_SURGE)
        (80, 110, 0.0002, 1.28, 0.53, 0.41, 0.024, 48, 19, 35),  # 放量谨慎 (SURGE_CAUTIOUS)
        (110, 135, -0.0028, 0.90, 0.27, 0.28, -0.032, 18, 34, 10),  # 中性观望 (NEUTRAL_STANDBY)
        (135, 165, -0.0014, 1.11, 0.395, 0.24, -0.018, 24, 28, 12),  # 弱势放量 (WEAK_HIGH_VOL)
        (165, 200, -0.0012, 0.82, 0.400, 0.22, -0.022, 19, 22, 8),  # 弱势缩量 (WEAK_LOW_VOL)
        (200, 232, 0.0018, 1.04, 0.57, 0.16, 0.020, 60, 5, 11),  # 温和回暖 (MILD_RECOVERY)
        (232, 260, 0.0029, 1.24, 0.74, 0.13, 0.038, 84, 4, 13),  # 放量偏强 (STRONG_SURGE)
    )

    for w_start, w_end, drift, to_v, ma_r, brk_r, m_roc, u_cnt, d_cnt, b_cnt in windows:
        span = w_end - w_start
        obs_slice = slice(warmup_steps + w_start, warmup_steps + w_end)
        mkt_ret[obs_slice] = drift + rng.normal(0.0, 0.0042, size=span)

        turnover_vs_ma20[w_start:w_end] = np.clip(
            to_v + rng.normal(0.0, 0.022, size=span), 0.76, 1.34
        )
        ma20_above_ratio[w_start:w_end] = np.clip(
            ma_r + rng.normal(0.0, 0.012, size=span), 0.08, 0.94
        )
        broken_limit_ratio[w_start:w_end] = np.clip(
            brk_r + rng.normal(0.0, 0.012, size=span), 0.04, 0.65
        )
        margin_roc_lag1[w_start:w_end] = m_roc + rng.normal(0.0, 0.004, size=span)
        limit_up[w_start:w_end] = np.maximum(
            1, u_cnt + rng.integers(-4, 5, size=span, dtype=np.int64)
        )
        limit_down[w_start:w_end] = np.maximum(
            0, d_cnt + rng.integers(-2, 3, size=span, dtype=np.int64)
        )
        broken_limit[w_start:w_end] = np.maximum(
            1, b_cnt + rng.integers(-2, 3, size=span, dtype=np.int64)
        )

    # Keep regime boundary bands crisp across NEUTRAL_STANDBY / WEAK_HIGH_VOL / WEAK_LOW_VOL
    ma20_above_ratio[110:135] = np.clip(ma20_above_ratio[110:135], 0.18, 0.33)
    turnover_vs_ma20[110:135] = np.clip(turnover_vs_ma20[110:135], 0.80, 1.02)
    margin_roc_lag1[110:135] = np.clip(margin_roc_lag1[110:135], -0.055, -0.018)

    ma20_above_ratio[135:165] = np.clip(ma20_above_ratio[135:165], 0.37, 0.415)
    turnover_vs_ma20[135:165] = np.clip(turnover_vs_ma20[135:165], 1.06, 1.16)

    ma20_above_ratio[165:200] = np.clip(ma20_above_ratio[165:200], 0.37, 0.43)
    turnover_vs_ma20[165:200] = np.clip(turnover_vs_ma20[165:200], 0.76, 0.89)

    ma20_above_ratio[232:260] = np.clip(ma20_above_ratio[232:260], 0.66, 0.84)
    turnover_vs_ma20[232:260] = np.clip(turnover_vs_ma20[232:260], 1.16, 1.32)

    mkt_ret[warmup_steps + n_obs :] = 0.0012 + rng.normal(
        0.0, 0.0045, size=total_steps - (warmup_steps + n_obs)
    )

    idx_levels_all = 3350.0 * np.cumprod(1.0 + mkt_ret)
    obs_idx = np.arange(warmup_steps, warmup_steps + n_obs)
    index_close = idx_levels_all[obs_idx]
    med_ret_5d = idx_levels_all[obs_idx] / idx_levels_all[obs_idx - 5] - 1.0
    med_ret_20d = idx_levels_all[obs_idx] / idx_levels_all[obs_idx - 20] - 1.0
    med_ret_60d = idx_levels_all[obs_idx] / idx_levels_all[obs_idx - 60] - 1.0

    # Anchor 20d median returns in STRONG_SURGE and NEUTRAL_STANDBY windows
    med_ret_20d[40:80] = np.maximum(med_ret_20d[40:80], 0.028)
    med_ret_20d[110:135] = np.minimum(med_ret_20d[110:135], -0.032)
    med_ret_20d[232:260] = np.maximum(med_ret_20d[232:260], 0.028)

    return _MacroSpine(
        mkt_ret_all=mkt_ret,
        index_close=index_close,
        turnover_vs_ma20=turnover_vs_ma20,
        ma20_above_ratio=ma20_above_ratio,
        med_ret_5d=med_ret_5d,
        med_ret_20d=med_ret_20d,
        med_ret_60d=med_ret_60d,
        broken_limit_ratio=broken_limit_ratio,
        margin_roc_lag1=margin_roc_lag1,
        limit_up_cnt=limit_up,
        limit_down_cnt=limit_down,
        broken_limit_cnt=broken_limit,
    )


@lru_cache(maxsize=8)
def _cached_seed_bundle(seed: int) -> dict[str, pa.Table]:
    return _generate_seed_bundle_uncached(seed)


def _generate_seed_bundle_uncached(seed: int) -> dict[str, pa.Table]:
    """Generate all 6 deterministic cn_equity_research Arrow tables via vectorized NumPy."""
    rng = np.random.default_rng(int(seed) & 0x7FFF_FFFF)

    sectors = _build_sector_definitions()
    n_sectors = len(sectors)  # 124
    n_symbols = 120
    n_obs = 260
    warmup = 65
    fwd_horizon = 60
    total_steps = warmup + n_obs + fwd_horizon  # 385

    trade_dates = _generate_trading_calendar(n_days=n_obs)

    # --- 1) Security Universe (120 symbols: 84 across 21 core sectors + 36 non-core) ---
    symbols: list[str] = []
    security_names: list[str] = []
    sec_sector_codes: list[str] = []
    sec_sector_names: list[str] = []
    sec_in_core: list[bool] = []
    sec_sector_idx = np.zeros(n_symbols, dtype=np.int64)

    for i in range(n_symbols):
        if i < 84:
            s_idx = i % 21
            board_mod = i % 3
            if board_mod == 0:
                sym = f"SH688{i + 1:03d}"
            elif board_mod == 1:
                sym = f"SZ300{i + 1:03d}"
            else:
                sym = f"SH601{i + 1:03d}"
            pfx = _NAME_PREFIXES[i % len(_NAME_PREFIXES)]
            sfx = _CORE_SUFFIXES[(i // len(_NAME_PREFIXES) + s_idx) % len(_CORE_SUFFIXES)]
            name = f"{pfx}{sfx}"
        else:
            s_idx = 21 + ((i - 84) % 36)
            sym = f"SH600{i + 101:03d}" if (i % 2 == 0) else f"SZ002{i + 1:03d}"
            pfx = _NAME_PREFIXES[(i * 5 + 3) % len(_NAME_PREFIXES)]
            sfx = _NON_CORE_SUFFIXES[(i - 84) % len(_NON_CORE_SUFFIXES)]
            name = f"{pfx}{sfx}"

        s_code, s_name, _macro, in_core, _up = sectors[s_idx]
        symbols.append(sym)
        security_names.append(name)
        sec_sector_codes.append(s_code)
        sec_sector_names.append(s_name)
        sec_in_core.append(in_core)
        sec_sector_idx[i] = s_idx

    # Ensure unique security names and assign exact edge-case risk flags:
    # - 4 ST securities: indices (80, 81, 116, 117)
    # - 4 NEW_LISTING (< 60 listed_days): indices (82, 83, 118, 119)
    # - 4 LOCKUP_ALERT: indices (78, 79, 114, 115)
    st_indices = {80, 81, 116, 117}
    new_listing_days = {82: 19, 83: 34, 118: 42, 119: 55}
    lockup_indices = {78, 79, 114, 115}
    st_names = {80: "ST恒泰", 81: "ST博源", 116: "ST长盛", 117: "ST康达"}

    seen_names: set[str] = set()
    for i in range(n_symbols):
        if i in st_names:
            security_names[i] = st_names[i]
        elif security_names[i] in seen_names:
            security_names[i] = f"{security_names[i]}{chr(65 + (i % 26))}"
        seen_names.add(security_names[i])

    listed_days_arr = rng.integers(240, 3200, size=n_symbols, dtype=np.int64)
    is_st_list: list[bool] = [False] * n_symbols
    lockup_list: list[bool] = [False] * n_symbols
    risk_flags_list: list[str] = ["NONE"] * n_symbols

    for idx_st in st_indices:
        is_st_list[idx_st] = True
        risk_flags_list[idx_st] = "ST"
    for idx_nl, nl_days in new_listing_days.items():
        listed_days_arr[idx_nl] = nl_days
        risk_flags_list[idx_nl] = "NEW_LISTING"
    for idx_lk in lockup_indices:
        lockup_list[idx_lk] = True
        risk_flags_list[idx_lk] = "LOCKUP_ALERT"

    # Exactly 12 watched securities (10 clean core-pool + 2 non-core)
    watched_indices = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 84, 85}
    is_watched_list = [i in watched_indices for i in range(n_symbols)]

    # Latent fundamental quality alpha_q: core leaders highest, risk-flagged lowest
    alpha_q = np.zeros(n_symbols, dtype=np.float64)
    for i in range(n_symbols):
        if i < 24:
            # Top tier core-pool candidates across diverse sectors
            alpha_q[i] = 0.85 + 0.55 * ((23 - i) / 23.0) + float(rng.normal(0.0, 0.08))
        elif i < 78:
            # Mid/lower core-pool distribution so top selection beats CORE21_EW
            alpha_q[i] = -0.55 + 1.15 * ((77 - i) / 54.0) + float(rng.normal(0.0, 0.12))
        elif i in st_indices:
            alpha_q[i] = -1.35 + float(rng.normal(0.0, 0.08))
        elif i in lockup_indices or i in new_listing_days:
            alpha_q[i] = -0.65 + float(rng.normal(0.0, 0.10))
        else:
            alpha_q[i] = -0.45 + 0.90 * ((113 - i) / 30.0) + float(rng.normal(0.0, 0.14))

    # Float market cap (亿元): quality growth concentrated in sweet-spot 90..420 亿
    float_mkt_cap = np.round(
        np.where(
            np.arange(n_symbols) < 84,
            np.clip(180.0 + 95.0 * alpha_q + rng.normal(0.0, 45.0, size=n_symbols), 38.0, 680.0),
            np.clip(260.0 + 140.0 * rng.lognormal(0.0, 0.45, size=n_symbols), 45.0, 1450.0),
        ),
        2,
    )

    security_universe_tbl = pa.Table.from_arrays(
        [
            pa.array(symbols, type=pa.string()),
            pa.array(security_names, type=pa.string()),
            pa.array(sec_sector_codes, type=pa.string()),
            pa.array(sec_sector_names, type=pa.string()),
            pa.array(sec_in_core, type=pa.bool_()),
            pa.array(listed_days_arr, type=pa.int64()),
            pa.array(is_st_list, type=pa.bool_()),
            pa.array(lockup_list, type=pa.bool_()),
            pa.array(risk_flags_list, type=pa.string()),
            pa.array(is_watched_list, type=pa.bool_()),
            pa.array(float_mkt_cap, type=pa.float64()),
        ],
        schema=FEED_ARROW_SCHEMAS[FEED_SECURITY_UNIVERSE],
    )

    # --- 2) Point-in-Time Quarterly Financials (120 symbols x 6 periods = 720 rows) ---
    # Loss-making entities with None pe_sector_pct (exercises MUTED scorecard items)
    loss_making_entities = {75, 80}
    # Non-overlapping disclosure lag ranges strictly in [25, 89] days after report_period
    lag_bounds_by_period: tuple[tuple[int, int], ...] = (
        (25, 31),  # 2024-09-30 -> 2024-10-25..2024-10-31 (disclosed before trade_dates[0]!)
        (50, 86),  # 2024-12-31 -> 2025-02-19..2025-03-27
        (25, 30),  # 2025-03-31 -> 2025-04-25..2025-04-30
        (32, 60),  # 2025-06-30 -> 2025-08-01..2025-08-29
        (25, 31),  # 2025-09-30 -> 2025-10-25..2025-10-31
        (52, 88),  # 2025-12-31 -> 2026-02-21..2026-03-29 (straddles latest trade_date!)
    )

    pit_sym: list[str] = []
    pit_period: list[str] = []
    pit_announce: list[str] = []
    pit_roe: list[float] = []
    pit_rev_yoy: list[float] = []
    pit_prof_yoy: list[float] = []
    pit_ocf_np: list[float] = []
    pit_gm_stab: list[float] = []
    pit_pe_pct: list[float | None] = []
    pit_debt: list[float] = []

    for i in range(n_symbols):
        q_i = float(alpha_q[i])
        is_loss = i in loss_making_entities
        for p_idx, rp_str in enumerate(REPORT_PERIODS):
            rp_date = date.fromisoformat(rp_str)
            low_lag, high_lag = lag_bounds_by_period[p_idx]
            lag_days = int(rng.integers(low_lag, high_lag + 1))
            ann_date = rp_date + timedelta(days=lag_days)

            q_drift = 0.01 * (p_idx - 2.5)
            if is_loss:
                roe_v = -0.09 + float(rng.normal(0.0, 0.015))
                rev_v = -0.14 + float(rng.normal(0.0, 0.03))
                prof_v = -0.48 + float(rng.normal(0.0, 0.06))
                ocf_v = 0.32 + float(rng.normal(0.0, 0.08))
                gm_v = 0.54 + float(rng.normal(0.0, 0.03))
                # Entity 75 -> None (null mute), Entity 80 -> -0.15 (<= 0 expr mute)
                pe_v: float | None = None if i == 75 else -0.15
                debt_v = 0.71 + float(rng.normal(0.0, 0.03))
            else:
                roe_v = float(
                    np.clip(0.11 + 0.095 * q_i + q_drift + rng.normal(0.0, 0.012), -0.06, 0.34)
                )
                rev_v = float(
                    np.clip(0.13 + 0.165 * q_i + q_drift + rng.normal(0.0, 0.025), -0.22, 0.62)
                )
                prof_v = float(
                    np.clip(0.15 + 0.240 * q_i + q_drift + rng.normal(0.0, 0.035), -0.40, 0.88)
                )
                ocf_v = float(np.clip(0.98 + 0.280 * q_i + rng.normal(0.0, 0.06), 0.35, 1.85))
                gm_v = float(np.clip(0.77 + 0.115 * q_i + rng.normal(0.0, 0.02), 0.48, 0.98))
                pe_v = round(
                    float(np.clip(0.50 - 0.21 * q_i + rng.normal(0.0, 0.065), 0.04, 0.975)),
                    4,
                )
                debt_v = float(np.clip(0.44 - 0.115 * q_i + rng.normal(0.0, 0.025), 0.12, 0.76))

            pit_sym.append(symbols[i])
            pit_period.append(rp_str)
            pit_announce.append(ann_date.isoformat())
            pit_roe.append(round(roe_v, 6))
            pit_rev_yoy.append(round(rev_v, 6))
            pit_prof_yoy.append(round(prof_v, 6))
            pit_ocf_np.append(round(ocf_v, 6))
            pit_gm_stab.append(round(gm_v, 6))
            pit_pe_pct.append(pe_v)
            pit_debt.append(round(debt_v, 6))

    pit_financials_tbl = pa.Table.from_arrays(
        [
            pa.array(pit_sym, type=pa.string()),
            pa.array(pit_period, type=pa.string()),
            pa.array(pit_announce, type=pa.string()),
            pa.array(pit_roe, type=pa.float64()),
            pa.array(pit_rev_yoy, type=pa.float64()),
            pa.array(pit_prof_yoy, type=pa.float64()),
            pa.array(pit_ocf_np, type=pa.float64()),
            pa.array(pit_gm_stab, type=pa.float64()),
            pa.array(pit_pe_pct, type=pa.float64()),
            pa.array(pit_debt, type=pa.float64()),
        ],
        schema=FEED_ARROW_SCHEMAS[FEED_PIT_FINANCIALS],
    )

    # --- 3) Macro Regime Spine & Market Regime Daily (260 rows) ---
    spine = _build_macro_regime_spine(rng, total_steps, warmup, n_obs)
    mkt_ret_all = spine.mkt_ret_all
    index_close = spine.index_close
    turnover_vs_ma20 = spine.turnover_vs_ma20
    ma20_above_ratio = spine.ma20_above_ratio
    med_ret_5d = spine.med_ret_5d
    med_ret_20d = spine.med_ret_20d
    med_ret_60d = spine.med_ret_60d
    broken_limit_ratio = spine.broken_limit_ratio
    margin_roc_lag1 = spine.margin_roc_lag1
    limit_up_cnt = spine.limit_up_cnt
    limit_down_cnt = spine.limit_down_cnt
    broken_limit_cnt = spine.broken_limit_cnt

    market_regime_tbl = pa.Table.from_arrays(
        [
            pa.array(trade_dates, type=pa.string()),
            pa.array(np.round(index_close, 4), type=pa.float64()),
            pa.array(np.round(turnover_vs_ma20, 6), type=pa.float64()),
            pa.array(np.round(ma20_above_ratio, 6), type=pa.float64()),
            pa.array(np.round(med_ret_5d, 6), type=pa.float64()),
            pa.array(np.round(med_ret_20d, 6), type=pa.float64()),
            pa.array(np.round(med_ret_60d, 6), type=pa.float64()),
            pa.array(np.round(broken_limit_ratio, 6), type=pa.float64()),
            pa.array(np.round(margin_roc_lag1, 6), type=pa.float64()),
            pa.array(limit_up_cnt, type=pa.int64()),
            pa.array(limit_down_cnt, type=pa.int64()),
            pa.array(broken_limit_cnt, type=pa.int64()),
        ],
        schema=FEED_ARROW_SCHEMAS[FEED_MARKET_REGIME_DAILY],
    )

    # --- 4) Vectorized Equity Daily Bars (385 internal steps -> 260 x 120 = 31,200 rows) ---
    sector_alpha = np.zeros(n_sectors, dtype=np.float64)
    sector_alpha[:21] = np.linspace(0.0005, 0.0001, 21)
    sector_alpha[21:] = rng.normal(-0.0001, 0.00025, size=n_sectors - 21)
    sector_daily_shocks = (
        rng.normal(0.0, 0.0065, size=(total_steps, n_sectors)) + sector_alpha[None, :]
    )

    # Causal technical signal at step s (smooth 10-step rolling state + persistent quality)
    raw_tech_innov = rng.normal(0.0, 0.85, size=(total_steps + 9, n_symbols))
    smooth_tech = _rolling_mean_2d(raw_tech_innov, 10) * 2.2  # shape (total_steps, n_symbols)
    tech_state = 0.55 * alpha_q[None, :] + smooth_tech

    # Causal return generation: ret_all[s + 1] depends strictly on state at <= s!
    ret_all = np.zeros((total_steps, n_symbols), dtype=np.float64)
    beta_vec = np.where(np.arange(n_symbols) < 84, 1.05, 0.92) + rng.normal(
        0.0, 0.08, size=n_symbols
    )
    idio_vol_vec = np.clip(0.024 - 0.008 * alpha_q, 0.012, 0.044)
    idio_noise = rng.normal(0.0, 1.0, size=(total_steps, n_symbols)) * idio_vol_vec[None, :]

    ret_all[0] = rng.normal(0.0005, 0.010, size=n_symbols)
    ret_all[1:] = (
        0.00145 * alpha_q[None, :]
        + 0.00165 * tech_state[:-1]
        + mkt_ret_all[1:, None] * beta_vec[None, :]
        + sector_daily_shocks[1:, sec_sector_idx] * 0.45
        + idio_noise[1:]
    )
    ret_all = np.clip(ret_all, -0.095, 0.095)

    # Shape final few observed steps for 8 core-pool breakout showcase stocks (indices 10..17)
    # so latest trade_date deterministically exhibits FIRST_BREAKOUT, NEW_HIGH, and PULLBACK_HOLD
    s_last = warmup + n_obs - 1
    first_brk_ids = [10, 11, 12]
    new_high_ids = [13, 14, 15]
    pullback_ids = [16, 17]

    # Mild consolidation then fresh breakout on s_last
    ret_all[s_last - 6 : s_last, first_brk_ids] = 0.0015
    ret_all[s_last, first_brk_ids] = 0.056

    # Two-day consecutive breakout into new highs on s_last - 1 and s_last
    ret_all[s_last - 7 : s_last - 1, new_high_ids] = 0.0020
    ret_all[s_last - 1, new_high_ids] = 0.048
    ret_all[s_last, new_high_ids] = 0.036

    # Breakout on s_last - 3 followed by gentle low-volume pullback holding well above MA20
    ret_all[s_last - 8 : s_last - 3, pullback_ids] = 0.0040
    ret_all[s_last - 3, pullback_ids] = 0.058
    ret_all[s_last - 2, pullback_ids] = -0.009
    ret_all[s_last - 1, pullback_ids] = -0.007
    ret_all[s_last, pullback_ids] = 0.004

    base_prices = rng.uniform(16.0, 92.0, size=n_symbols)
    close_all = base_prices[None, :] * np.cumprod(1.0 + ret_all, axis=0)

    prev_close_all = np.vstack([base_prices[None, :], close_all[:-1]])
    open_gap = np.clip(rng.normal(0.0, 0.0045, size=(total_steps, n_symbols)), -0.025, 0.025)
    open_all = np.round(np.maximum(0.50, prev_close_all * (1.0 + open_gap)), 4)
    close_all = np.round(close_all, 4)

    oc_max = np.maximum(open_all, close_all)
    oc_min = np.minimum(open_all, close_all)
    wick_up = np.abs(rng.normal(0.0065, 0.0045, size=(total_steps, n_symbols)))
    wick_dn = np.clip(
        np.abs(rng.normal(0.0065, 0.0045, size=(total_steps, n_symbols))),
        0.0,
        0.045,
    )
    # Keep prior 20d upper wicks tight on showcase stocks so close[s_last] clears high_20d_prev
    wick_up[s_last - 20 : s_last, first_brk_ids + new_high_ids] = 0.002
    wick_up[s_last - 20 : s_last - 2, pullback_ids] = 0.002

    high_all = np.maximum(oc_max, np.round(oc_max * (1.0 + wick_up), 4))
    low_all = np.minimum(oc_min, np.round(np.maximum(0.25, oc_min * (1.0 - wick_dn)), 4))

    # Volume & turnover across all 385 steps
    base_vol_lots = rng.uniform(45_000.0, 260_000.0, size=n_symbols)
    vol_mult = np.clip(
        1.0
        + 0.35 * (np.abs(ret_all) / 0.018 - 1.0)
        + 0.12 * np.tanh(tech_state)
        + rng.normal(0.0, 0.16, size=(total_steps, n_symbols)),
        0.32,
        3.60,
    )
    vol_all = base_vol_lots[None, :] * vol_mult
    # Boost breakout showcase volume ratios and dampen pullback volume
    vol_all[s_last, first_brk_ids] = base_vol_lots[first_brk_ids] * 1.95
    vol_all[s_last - 5 : s_last, first_brk_ids] = base_vol_lots[first_brk_ids] * 0.92
    vol_all[s_last, new_high_ids] = base_vol_lots[new_high_ids] * 1.75
    vol_all[s_last - 6 : s_last - 1, new_high_ids] = base_vol_lots[new_high_ids] * 0.95
    vol_all[s_last - 2 : s_last + 1, pullback_ids] = base_vol_lots[pullback_ids] * 0.68

    # Extract observed window [warmup : warmup + n_obs] (shape: (260, 120))
    obs_s = warmup
    obs_e = warmup + n_obs

    ma5_obs = _rolling_mean_2d(close_all[obs_s - 4 : obs_e], 5)
    ma20_full = _rolling_mean_2d(close_all[obs_s - 24 : obs_e], 20)  # length n_obs + 5
    ma20_obs = ma20_full[5:]
    ma20_slope_obs = ma20_obs / ma20_full[:-5] - 1.0
    ma60_obs = _rolling_mean_2d(close_all[obs_s - 59 : obs_e], 60)

    # Prior 20-day high strictly before step t: [t - 20 .. t - 1]
    high_prev_win = sliding_window_view(high_all[obs_s - 20 : obs_e], 20, axis=0)
    high_20d_prev_obs = high_prev_win[:-1].max(axis=-1)
    high_20d_prev_lag1 = sliding_window_view(high_all[obs_s - 21 : obs_e - 1], 20, axis=0)[
        :-1
    ].max(axis=-1)

    # RSI(12) strictly in [0, 100]
    price_diff = np.diff(close_all[obs_s - 13 : obs_e], axis=0)  # (n_obs + 12, 120)
    gains = np.maximum(price_diff, 0.0)
    losses = np.maximum(-price_diff, 0.0)
    avg_gain = _rolling_mean_2d(gains, 12)[1:]  # (n_obs, 120)
    avg_loss = _rolling_mean_2d(losses, 12)[1:]
    rs = avg_gain / np.maximum(avg_loss, 1e-9)
    rsi_12_obs = np.clip(100.0 - (100.0 / (1.0 + rs)), 2.0, 98.0)

    # 20d daily return volatility (0.010..0.055 scale matching d60_core >= 0.038 penalty band)
    ret_win_20 = sliding_window_view(ret_all[obs_s - 19 : obs_e], 20, axis=0)  # (n_obs, 120, 20)
    volatility_20d_obs = np.clip(ret_win_20.std(axis=-1), 0.010, 0.055)

    # Volume ratio (vol[t] / mean(vol[t-5..t-1])) and 5d pullback volume ratio
    vol_prev5 = _rolling_mean_2d(vol_all[obs_s - 5 : obs_e - 1], 5)
    vol_obs = vol_all[obs_s:obs_e]
    vol_ratio_obs = np.clip(vol_obs / np.maximum(vol_prev5, 1.0), 0.25, 4.50)

    vol_ma20_obs = _rolling_mean_2d(vol_all[obs_s - 19 : obs_e], 20)
    down_weight = np.where(ret_all[obs_s - 4 : obs_e] <= 0.0, 1.0, 0.65)
    weighted_vol5 = _rolling_mean_2d(vol_all[obs_s - 4 : obs_e] * down_weight, 5)
    pullback_vol_5d_obs = np.clip(weighted_vol5 / np.maximum(vol_ma20_obs, 1.0), 0.35, 1.85)

    turnover_obs = np.clip(
        0.026 * (vol_obs / base_vol_lots[None, :])
        + np.clip(0.012 * (turnover_vs_ma20[:, None] - 1.0), -0.008, 0.015),
        0.003,
        0.18,
    )
    cost_conc_obs = np.clip(
        0.74
        + 0.065 * alpha_q[None, :]
        + 0.045 * np.tanh(tech_state[obs_s:obs_e])
        + rng.normal(0.0, 0.025, size=(n_obs, n_symbols)),
        0.42,
        0.96,
    )
    large_order_net_obs = np.clip(
        0.055 * alpha_q[None, :]
        + 0.065 * np.tanh(tech_state[obs_s:obs_e])
        + rng.normal(0.0, 0.035, size=(n_obs, n_symbols)),
        -0.38,
        0.38,
    )

    # 20d return relative to sector peers (fallback to market 20d return for singleton sectors)
    close_obs = close_all[obs_s:obs_e]
    close_prev_obs = close_all[obs_s - 1 : obs_e - 1]
    stock_ret_20d = close_obs / close_all[obs_s - 20 : obs_e - 20] - 1.0
    stock_ret_60d = close_obs / close_all[obs_s - 60 : obs_e - 60] - 1.0

    sector_counts = np.bincount(sec_sector_idx, minlength=n_sectors).astype(np.float64)
    rel_sector_20d_obs = np.zeros((n_obs, n_symbols), dtype=np.float64)
    for t_i in range(n_obs):
        sec_sums = np.bincount(
            sec_sector_idx, weights=stock_ret_20d[t_i], minlength=n_sectors
        )
        sec_means = np.where(
            sector_counts > 0,
            sec_sums / np.maximum(sector_counts, 1.0),
            med_ret_20d[t_i],
        )
        rel_sector_20d_obs[t_i] = stock_ret_20d[t_i] - sec_means[sec_sector_idx]

    # Breakout state classification across (260, 120)
    broke_today = close_obs > high_20d_prev_obs
    broke_yesterday = close_prev_obs > high_20d_prev_lag1
    prev_high_24 = sliding_window_view(high_all[obs_s - 24 : obs_e], 20, axis=0)[:-1].max(axis=-1)
    broke_flag_24 = (close_all[obs_s - 4 : obs_e] > prev_high_24).astype(np.float64)
    recent_5d_broke = _rolling_mean_2d(broke_flag_24, 5) > 0.0

    first_brk_mask = broke_today & (~broke_yesterday) & (vol_ratio_obs >= 1.18)
    new_high_mask = broke_today & broke_yesterday
    pullback_hold_mask = (
        (~broke_today)
        & recent_5d_broke
        & (close_obs >= ma20_obs)
        & (close_obs >= 0.955 * high_20d_prev_obs)
        & (pullback_vol_5d_obs <= 0.92)
    )

    breakout_arr = np.full((n_obs, n_symbols), "NONE", dtype=object)
    breakout_arr[pullback_hold_mask] = "回踩守稳"
    breakout_arr[first_brk_mask] = "首日突破"
    breakout_arr[new_high_mask] = "连创新高"

    # Tradable mask (~98.8% True, historical halts, clean core tradable on latest step)
    tradable_obs = rng.random(size=(n_obs, n_symbols)) > 0.012
    tradable_obs[-1, :84] = True
    tradable_obs[-1, 116] = False  # realistic single ST halt on latest date

    # Causal 60-step forward excess return over equal-weight core21 benchmark
    core_daily_ret_all = ret_all[:, :84].mean(axis=1)
    core_levels_all = 1000.0 * np.cumprod(1.0 + core_daily_ret_all)
    fwd_core_60d = (
        core_levels_all[obs_s + fwd_horizon : obs_e + fwd_horizon]
        / core_levels_all[obs_s:obs_e]
        - 1.0
    )
    fwd_stock_60d = close_all[obs_s + fwd_horizon : obs_e + fwd_horizon] / close_obs - 1.0
    fwd_excess_60d_obs = fwd_stock_60d - fwd_core_60d[:, None]

    open_obs = open_all[obs_s:obs_e]
    high_obs = high_all[obs_s:obs_e]
    low_obs = low_all[obs_s:obs_e]

    # Repeat static axes in row-major (trade_date outer, symbol inner)
    date_col_flat = np.repeat(np.asarray(trade_dates, dtype=object), n_symbols)
    sym_col_flat = np.tile(np.asarray(symbols, dtype=object), n_obs)
    sec_col_flat = np.tile(np.asarray(sec_sector_codes, dtype=object), n_obs)
    core_col_flat = np.tile(np.asarray(sec_in_core, dtype=bool), n_obs)

    equity_daily_bars_tbl = pa.Table.from_arrays(
        [
            pa.array(date_col_flat, type=pa.string()),
            pa.array(sym_col_flat, type=pa.string()),
            pa.array(sec_col_flat, type=pa.string()),
            pa.array(core_col_flat, type=pa.bool_()),
            pa.array(np.round(open_obs, 4).ravel(), type=pa.float64()),
            pa.array(np.round(high_obs, 4).ravel(), type=pa.float64()),
            pa.array(np.round(low_obs, 4).ravel(), type=pa.float64()),
            pa.array(np.round(close_obs, 4).ravel(), type=pa.float64()),
            pa.array(np.round(vol_obs, 2).ravel(), type=pa.float64()),
            pa.array(np.round(turnover_obs, 6).ravel(), type=pa.float64()),
            pa.array(np.round(ma5_obs, 4).ravel(), type=pa.float64()),
            pa.array(np.round(ma20_obs, 4).ravel(), type=pa.float64()),
            pa.array(np.round(ma60_obs, 4).ravel(), type=pa.float64()),
            pa.array(np.round(ma20_slope_obs, 6).ravel(), type=pa.float64()),
            pa.array(np.round(rsi_12_obs, 4).ravel(), type=pa.float64()),
            pa.array(np.round(pullback_vol_5d_obs, 6).ravel(), type=pa.float64()),
            pa.array(np.round(volatility_20d_obs, 6).ravel(), type=pa.float64()),
            pa.array(np.round(cost_conc_obs, 6).ravel(), type=pa.float64()),
            pa.array(np.round(large_order_net_obs, 6).ravel(), type=pa.float64()),
            pa.array(np.round(rel_sector_20d_obs, 6).ravel(), type=pa.float64()),
            pa.array(np.round(vol_ratio_obs, 4).ravel(), type=pa.float64()),
            pa.array(np.round(high_20d_prev_obs, 4).ravel(), type=pa.float64()),
            pa.array(breakout_arr.ravel(), type=pa.string()),
            pa.array(tradable_obs.ravel(), type=pa.bool_()),
            pa.array(np.round(fwd_excess_60d_obs, 6).ravel(), type=pa.float64()),
        ],
        schema=FEED_ARROW_SCHEMAS[FEED_EQUITY_DAILY_BARS],
    )

    # Rounding open/high/low/close to 4 decimals preserves <= / >= monotonically.

    # --- 5) Sector Catalog (124 Shenwan L2 rows, consistent with latest day bar aggregates) ---
    sec_ret_1d = np.zeros(n_sectors, dtype=np.float64)
    sec_ret_20d = np.zeros(n_sectors, dtype=np.float64)
    sec_ret_60d = np.zeros(n_sectors, dtype=np.float64)
    sec_lo_ratio = np.zeros(n_sectors, dtype=np.float64)
    sec_lo_net_yi = np.zeros(n_sectors, dtype=np.float64)

    latest_ret_1d = close_obs[-1] / close_prev_obs[-1] - 1.0
    latest_ret_20d = stock_ret_20d[-1]
    latest_ret_60d = stock_ret_60d[-1]
    latest_lo_ratio = large_order_net_obs[-1]

    for s_i in range(n_sectors):
        members = np.where(sec_sector_idx == s_i)[0]
        if members.size > 0:
            sec_ret_1d[s_i] = float(latest_ret_1d[members].mean())
            sec_ret_20d[s_i] = float(latest_ret_20d[members].mean())
            sec_ret_60d[s_i] = float(latest_ret_60d[members].mean())
            sec_lo_ratio[s_i] = float(latest_lo_ratio[members].mean())
            sec_lo_net_yi[s_i] = float(sec_lo_ratio[s_i] * float_mkt_cap[members].sum() * 0.12)
        else:
            sec_ret_1d[s_i] = float(mkt_ret_all[s_last] + sector_daily_shocks[s_last, s_i] * 0.6)
            sec_ret_20d[s_i] = float(med_ret_20d[-1] + rng.normal(0.0, 0.028))
            sec_ret_60d[s_i] = float(med_ret_60d[-1] + rng.normal(0.0, 0.055))
            sec_lo_ratio[s_i] = float(np.clip(rng.normal(-0.005, 0.045), -0.18, 0.18))
            sec_lo_net_yi[s_i] = float(sec_lo_ratio[s_i] * rng.uniform(80.0, 260.0))

    sector_catalog_tbl = pa.Table.from_arrays(
        [
            pa.array([r[0] for r in sectors], type=pa.string()),
            pa.array([r[1] for r in sectors], type=pa.string()),
            pa.array([r[2] for r in sectors], type=pa.string()),
            pa.array([r[3] for r in sectors], type=pa.bool_()),
            pa.array([r[4] for r in sectors], type=pa.string()),
            pa.array(np.round(sec_ret_1d, 6), type=pa.float64()),
            pa.array(np.round(sec_ret_20d, 6), type=pa.float64()),
            pa.array(np.round(sec_ret_60d, 6), type=pa.float64()),
            pa.array(np.round(sec_lo_net_yi, 4), type=pa.float64()),
            pa.array(np.round(sec_lo_ratio, 6), type=pa.float64()),
        ],
        schema=FEED_ARROW_SCHEMAS[FEED_SECTOR_CATALOG],
    )

    # --- 6) Triple Benchmarks Daily (260 dates x 3 benchmarks = 780 rows) ---
    csi300_ret = np.clip(
        0.88 * mkt_ret_all[obs_s:obs_e] + 0.00012 + rng.normal(0.0, 0.0022, size=n_obs),
        -0.075,
        0.075,
    )
    csi1000_ret = np.clip(
        1.08 * mkt_ret_all[obs_s:obs_e] + rng.normal(0.0, 0.0035, size=n_obs),
        -0.085,
        0.085,
    )
    core21_ew_ret = (close_obs[:, :84] / close_prev_obs[:, :84] - 1.0).mean(axis=1)

    csi300_ret[0] = 0.0
    csi1000_ret[0] = 0.0
    core21_ew_ret[0] = 0.0

    bench_rets_map = {
        "CSI300_TR": csi300_ret,
        "CSI1000": csi1000_ret,
        "CORE21_EW": core21_ew_ret,
    }

    b_dates: list[str] = []
    b_keys: list[str] = []
    b_names: list[str] = []
    b_levels: list[float] = []
    b_step_rets: list[float] = []

    # Ordered ascending by (trade_date, bench_key order)
    computed_levels: dict[str, np.ndarray] = {}
    for b_key, _b_name, base_lvl in BENCHMARKS:
        r_vec = np.round(bench_rets_map[b_key], 6)
        bench_rets_map[b_key] = r_vec
        computed_levels[b_key] = np.round(base_lvl * np.cumprod(1.0 + r_vec), 4)

    for d_i, td in enumerate(trade_dates):
        for b_key, b_name, _base_lvl in BENCHMARKS:
            b_dates.append(td)
            b_keys.append(b_key)
            b_names.append(b_name)
            b_levels.append(float(computed_levels[b_key][d_i]))
            b_step_rets.append(float(bench_rets_map[b_key][d_i]))

    triple_benchmarks_tbl = pa.Table.from_arrays(
        [
            pa.array(b_dates, type=pa.string()),
            pa.array(b_keys, type=pa.string()),
            pa.array(b_names, type=pa.string()),
            pa.array(b_levels, type=pa.float64()),
            pa.array(b_step_rets, type=pa.float64()),
        ],
        schema=FEED_ARROW_SCHEMAS[FEED_TRIPLE_BENCHMARKS_DAILY],
    )

    return {
        FEED_SECTOR_CATALOG: sector_catalog_tbl,
        FEED_SECURITY_UNIVERSE: security_universe_tbl,
        FEED_PIT_FINANCIALS: pit_financials_tbl,
        FEED_EQUITY_DAILY_BARS: equity_daily_bars_tbl,
        FEED_MARKET_REGIME_DAILY: market_regime_tbl,
        FEED_TRIPLE_BENCHMARKS_DAILY: triple_benchmarks_tbl,
    }


def build_offline_seed_feeds(
    seed: int = DEFAULT_OFFLINE_SEED,
    *,
    use_cache: bool = True,
) -> dict[str, pa.Table]:
    """Return deterministic PyArrow tables for all 6 logical feeds of cn_equity_research."""
    norm_seed = int(seed)
    if use_cache:
        return dict(_cached_seed_bundle(norm_seed))
    return _generate_seed_bundle_uncached(norm_seed)


def get_offline_feed_table(
    feed_name: str,
    seed: int = DEFAULT_OFFLINE_SEED,
    *,
    use_cache: bool = True,
) -> pa.Table:
    """Return a single deterministic PyArrow feed table by name."""
    norm_seed = int(seed)
    bundle = (
        _cached_seed_bundle(norm_seed)
        if use_cache
        else _generate_seed_bundle_uncached(norm_seed)
    )
    return bundle[feed_name]


__all__ = [
    "BENCHMARKS",
    "DEFAULT_OFFLINE_SEED",
    "FEED_ARROW_SCHEMAS",
    "FEED_EQUITY_DAILY_BARS",
    "FEED_MARKET_REGIME_DAILY",
    "FEED_NAMES",
    "FEED_PIT_FINANCIALS",
    "FEED_SECTOR_CATALOG",
    "FEED_SECURITY_UNIVERSE",
    "FEED_SPECS",
    "FEED_TRIPLE_BENCHMARKS_DAILY",
    "FeedContractSpec",
    "PACK_ID",
    "REPORT_PERIODS",
    "build_discovered_objects",
    "build_offline_seed_feeds",
    "get_offline_feed_table",
]

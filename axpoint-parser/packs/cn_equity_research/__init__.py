from __future__ import annotations

from packs import register_pack_provider
from packs.cn_equity_research.offline_seed import (
    BENCHMARKS,
    DEFAULT_OFFLINE_SEED,
    FEED_ARROW_SCHEMAS,
    FEED_EQUITY_DAILY_BARS,
    FEED_MARKET_REGIME_DAILY,
    FEED_NAMES,
    FEED_PIT_FINANCIALS,
    FEED_SECTOR_CATALOG,
    FEED_SECURITY_UNIVERSE,
    FEED_SPECS,
    FEED_TRIPLE_BENCHMARKS_DAILY,
    PACK_ID,
    REPORT_PERIODS,
    build_discovered_objects,
    build_offline_seed_feeds,
    get_offline_feed_table,
)
from packs.cn_equity_research.provider import (
    DEFAULT_PUBLIC_API_BASE_URL,
    DEFAULT_TOKEN_API_BASE_URL,
    CnEquityResearchProvider,
    records_to_typed_feed_table,
)


def register_cn_equity_research_providers() -> None:
    """Register wildcard, default, and per-feed providers for `cn_equity_research`."""
    wildcard_provider = CnEquityResearchProvider()
    register_pack_provider(PACK_ID, "*", wildcard_provider)
    register_pack_provider(PACK_ID, "default", wildcard_provider)
    for feed_name in FEED_NAMES:
        register_pack_provider(
            PACK_ID,
            feed_name,
            CnEquityResearchProvider(default_feed=feed_name),
        )


register_cn_equity_research_providers()

__all__ = [
    "BENCHMARKS",
    "CnEquityResearchProvider",
    "DEFAULT_OFFLINE_SEED",
    "DEFAULT_PUBLIC_API_BASE_URL",
    "DEFAULT_TOKEN_API_BASE_URL",
    "FEED_ARROW_SCHEMAS",
    "FEED_EQUITY_DAILY_BARS",
    "FEED_MARKET_REGIME_DAILY",
    "FEED_NAMES",
    "FEED_PIT_FINANCIALS",
    "FEED_SECTOR_CATALOG",
    "FEED_SECURITY_UNIVERSE",
    "FEED_SPECS",
    "FEED_TRIPLE_BENCHMARKS_DAILY",
    "PACK_ID",
    "REPORT_PERIODS",
    "build_discovered_objects",
    "build_offline_seed_feeds",
    "get_offline_feed_table",
    "records_to_typed_feed_table",
    "register_cn_equity_research_providers",
]

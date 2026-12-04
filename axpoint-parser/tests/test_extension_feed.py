from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import Any

import httpx
import pyarrow as pa
import pytest
from httpx import ASGITransport

from connectors.base import ReadBatch, records_to_arrow_table
from main import app
from packs import register_pack_provider, unregister_pack_providers
from schemas import DiscoveredColumn, DiscoveredObject

TEST_TOKEN = "step37-ext-feed-internal-token-0123456789abcdef"


class _MockTelemetryPackProvider:
    """Domain-neutral in-memory test provider tracking invocation counts."""

    def __init__(self) -> None:
        self.calls: list[str] = []

    def test_connection(
        self,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        allow_private_network: bool = False,
    ) -> tuple[bool, str]:
        _ = (params, credentials, allow_private_network)
        self.calls.append("test_connection")
        return True, "mock telemetry pack ready"

    def discover(
        self,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        allow_private_network: bool = False,
    ) -> list[DiscoveredObject]:
        _ = (params, credentials, allow_private_network)
        self.calls.append("discover")
        return [
            DiscoveredObject(
                ref={"provider_key": "sensor_feed", "stream": "hourly"},
                display_name="Hourly Sensor Feed",
                source_kind="API_RESOURCE",
                columns=[
                    DiscoveredColumn(
                        name="step_key", native_type="string", data_type="STRING", nullable=False
                    ),
                    DiscoveredColumn(
                        name="unit_key", native_type="string", data_type="STRING", nullable=False
                    ),
                    DiscoveredColumn(
                        name="reading_val",
                        native_type="float64",
                        data_type="FLOAT64",
                        nullable=False,
                    ),
                ],
                primary_key=["step_key", "unit_key"],
                suggested_cursor="step_key",
                estimated_rows=3,
            )
        ]

    def preview(
        self,
        ref: dict[str, Any],
        limit: int,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        allow_private_network: bool = False,
    ) -> pa.Table:
        _ = (ref, params, credentials, allow_private_network)
        self.calls.append("preview")
        rows = [
            {"step_key": "2026-02-01", "unit_key": "node_01", "reading_val": 42.5},
            {"step_key": "2026-02-01", "unit_key": "node_02", "reading_val": 51.0},
            {"step_key": "2026-02-02", "unit_key": "node_01", "reading_val": 44.2},
        ][:limit]
        return records_to_arrow_table(rows)

    def fetch_batches(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        batch_rows: int = 50_000,
        allow_private_network: bool = False,
    ) -> Iterator[ReadBatch]:
        _ = (
            ref,
            mode,
            cursor_column,
            cursor_from,
            params,
            credentials,
            batch_rows,
            allow_private_network,
        )
        self.calls.append("fetch_batches")
        tbl = records_to_arrow_table(
            [
                {"step_key": "2026-02-01", "unit_key": "node_01", "reading_val": 42.5},
                {"step_key": "2026-02-01", "unit_key": "node_02", "reading_val": 51.0},
                {"step_key": "2026-02-02", "unit_key": "node_01", "reading_val": 44.2},
            ]
        )
        for rb in tbl.to_batches():
            yield ReadBatch(batch=rb, cursor_to="2026-02-02")


@pytest.mark.asyncio
async def test_extension_feed_blocks_disabled_or_mismatched_pack_before_provider(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    provider = _MockTelemetryPackProvider()
    register_pack_provider("mock_pack", "sensor_feed", provider)
    try:
        base_headers = {
            "X-AxPoint-Internal-Token": TEST_TOKEN,
            "X-AxPoint-Tenant": "default",
        }
        cfg = {
            "pack_id": "mock_pack",
            "provider_key": "sensor_feed",
            "params": {"region": "zone_a"},
        }

        async with httpx.AsyncClient(
            transport=ASGITransport(app=app), base_url="http://sidecar.local"
        ) as client:
            # 1) Missing X-AxPoint-Enabled-Pack header -> 403 PACK_DISABLED
            #    (even when JSON body tries to spoof enabled_pack!)
            for endpoint, payload in (
                (
                    "/connectors/test",
                    {
                        "connector_type": "EXTENSION_FEED",
                        "config": cfg,
                        "enabled_pack": "mock_pack",
                    },
                ),
                (
                    "/connectors/discover",
                    {
                        "connector_type": "EXTENSION_FEED",
                        "config": cfg,
                        "enabled_pack": "mock_pack",
                    },
                ),
                (
                    "/connectors/preview",
                    {
                        "connector_type": "EXTENSION_FEED",
                        "config": cfg,
                        "ref": {"stream": "hourly"},
                        "limit": 10,
                        "enabled_pack": "mock_pack",
                    },
                ),
                (
                    "/connectors/sync",
                    {
                        "tenant_id": "default",
                        "dataset_id": "ds_ext_blocked",
                        "batch_id": "b_01",
                        "connector_type": "EXTENSION_FEED",
                        "config": cfg,
                        "source_ref": {"stream": "hourly"},
                        "sync_mode": "SNAPSHOT",
                        "enabled_pack": "mock_pack",
                        "lake_table": "ext_blocked_tbl",
                    },
                ),
            ):
                resp = await client.post(endpoint, headers=base_headers, json=payload)
                assert resp.status_code == 403, f"{endpoint} expected 403, got {resp.status_code}"
                assert resp.json()["error_code"] == "PACK_DISABLED"

            # 2) Mismatched X-AxPoint-Enabled-Pack header -> 403 PACK_DISABLED
            mismatch_headers = {**base_headers, "X-AxPoint-Enabled-Pack": "other_pack"}
            for endpoint, payload in (
                (
                    "/connectors/test",
                    {"connector_type": "EXTENSION_FEED", "config": cfg},
                ),
                (
                    "/connectors/preview",
                    {
                        "connector_type": "EXTENSION_FEED",
                        "config": cfg,
                        "ref": {"stream": "hourly"},
                        "limit": 10,
                    },
                ),
                (
                    "/connectors/sync",
                    {
                        "tenant_id": "default",
                        "dataset_id": "ds_ext_mismatch",
                        "batch_id": "b_02",
                        "connector_type": "EXTENSION_FEED",
                        "config": cfg,
                        "source_ref": {"stream": "hourly"},
                        "sync_mode": "SNAPSHOT",
                        "lake_table": "ext_mismatch_tbl",
                    },
                ),
            ):
                resp = await client.post(endpoint, headers=mismatch_headers, json=payload)
                assert resp.status_code == 403, f"{endpoint} expected 403, got {resp.status_code}"
                assert resp.json()["error_code"] == "PACK_DISABLED"

            # Zero provider invocations occurred during any blocked request!
            assert provider.calls == []

            # 3) Verified matching X-AxPoint-Enabled-Pack: mock_pack succeeds cleanly!
            ok_headers = {**base_headers, "X-AxPoint-Enabled-Pack": "mock_pack"}

            t_resp = await client.post(
                "/connectors/test",
                headers=ok_headers,
                json={"connector_type": "EXTENSION_FEED", "config": cfg},
            )
            assert t_resp.status_code == 200
            assert t_resp.json()["ok"] is True

            d_resp = await client.post(
                "/connectors/discover",
                headers=ok_headers,
                json={"connector_type": "EXTENSION_FEED", "config": cfg},
            )
            assert d_resp.status_code == 200
            assert len(d_resp.json()) == 1

            p_resp = await client.post(
                "/connectors/preview",
                headers=ok_headers,
                json={
                    "connector_type": "EXTENSION_FEED",
                    "config": cfg,
                    "ref": {"stream": "hourly"},
                    "limit": 2,
                },
            )
            assert p_resp.status_code == 200
            assert len(p_resp.json()["rows"]) == 2

            s_resp = await client.post(
                "/connectors/sync",
                headers=ok_headers,
                json={
                    "tenant_id": "default",
                    "dataset_id": "ds_ext_ok",
                    "batch_id": "b_03",
                    "connector_type": "EXTENSION_FEED",
                    "config": cfg,
                    "source_ref": {"stream": "hourly"},
                    "sync_mode": "SNAPSHOT",
                    "lake_table": "ext_ok_tbl",
                },
            )
            assert s_resp.status_code == 200, s_resp.text
            assert s_resp.json()["rows_written"] == 3
            assert provider.calls == ["test_connection", "discover", "preview", "fetch_batches"]
    finally:
        unregister_pack_providers("mock_pack")

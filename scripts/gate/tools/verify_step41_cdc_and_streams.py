#!/usr/bin/env python3
"""Step 41 online Sidecar verification helper for wide-table decomposition and geo_line_merge."""

from __future__ import annotations

import argparse
import json
import os
import sys
import uuid
from typing import Any

import httpx


def _fail(assertion: str, detail: str) -> None:
    print(f"VERIFY step41 FAIL [{assertion}]: {detail}", file=sys.stderr)
    raise SystemExit(1)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Verify Step 41 wide-table decompose preview and trajectory LineString merge."
    )
    parser.add_argument("--core-url", default=os.getenv("CORE_BASE_URL", ""))
    parser.add_argument(
        "--parser-url",
        default=os.getenv("PARSER_BASE_URL", "http://127.0.0.1:8001"),
    )
    parser.add_argument("--token", default=os.getenv("AXPOINT_DEV_TOKEN", ""))
    parser.add_argument(
        "--internal-token",
        default=os.getenv("AXPOINT_INTERNAL_TOKEN", ""),
    )
    args = parser.parse_args()

    if not args.internal_token:
        _fail("config", "AXPOINT_INTERNAL_TOKEN is required")

    run_tag = uuid.uuid4().hex[:8]
    wide_tbl = f"s41_wide_{run_tag}"
    traj_tbl = f"s41_traj_{run_tag}"
    headers = {
        "X-AxPoint-Internal-Token": args.internal_token,
        "X-AxPoint-Tenant": "default",
    }

    wide_items: list[dict[str, Any]] = []
    for idx in range(60):
        cid = idx % 6
        wid = (idx * 7 + idx // 6) % 3
        sid = (idx * 3 + idx // 6) % 5
        wide_items.append(
            {
                "delivery_id": f"d-{idx}",
                "payload": [
                    {
                        "order_id": f"O-{idx:03d}",
                        "order_ts": f"2026-05-{(idx % 28) + 1:02d}T08:00:00Z",
                        "order_status": "PAID",
                        "order_channel": "DIRECT",
                        "order_amount": float(100 + idx),
                        "order_priority": "NORMAL",
                        "customer_id": f"C-{cid:02d}",
                        "customer_name": f"Cust-{cid:02d}",
                        "customer_tier": "A",
                        "customer_city": f"City-{cid}",
                        "customer_segment": "CORP",
                        "customer_grade": "AAA",
                        "warehouse_id": f"W-{wid:02d}",
                        "warehouse_name": f"Hub-{wid:02d}",
                        "warehouse_region": "EAST",
                        "warehouse_capacity": 5000 + wid * 1000,
                        "warehouse_manager": f"Mgr-{wid}",
                        "warehouse_type": "AMBIENT",
                        "supplier_id": f"S-{sid:02d}",
                        "supplier_name": f"Sup-{sid:02d}",
                        "supplier_country": "CN",
                        "supplier_rating": 4.8,
                        "supplier_lead_days": 5,
                        "supplier_tier": "T1",
                    }
                ],
            }
        )

    with httpx.Client(base_url=args.parser_url.rstrip("/"), timeout=60.0) as sidecar:
        try:
            s_resp = sidecar.post(
                "/connectors/sync",
                headers=headers,
                json={
                    "tenant_id": "default",
                    "dataset_id": wide_tbl,
                    "batch_id": f"b_{run_tag}",
                    "connector_type": "WEBHOOK",
                    "config": {"record_path": "$[*]"},
                    "source_ref": {"items": wide_items},
                    "sync_mode": "SNAPSHOT",
                    "lake_table": wide_tbl,
                },
            )
            if s_resp.status_code != 200:
                _fail("wide-table-decompose", f"seed failed: {s_resp.status_code} {s_resp.text}")

            d_resp = sidecar.post(
                "/lake/decompose_preview",
                headers=headers,
                json={
                    "tenant_id": "default",
                    "lake_table": wide_tbl,
                    "sample_rows": 1000,
                    "purity_threshold": 0.98,
                },
            )
            if d_resp.status_code != 200:
                _fail(
                    "wide-table-decompose",
                    f"decompose_preview failed: {d_resp.status_code} {d_resp.text}",
                )
            body = d_resp.json()
            names = {e["entity_name"] for e in body.get("suggested_entities", [])}
            if names != {"order", "customer", "warehouse", "supplier"}:
                _fail("wide-table-decompose", f"unexpected entities: {body}")

            g_resp = sidecar.post(
                "/connectors/sync",
                headers=headers,
                json={
                    "tenant_id": "default",
                    "dataset_id": traj_tbl,
                    "batch_id": f"bg_{run_tag}",
                    "connector_type": "WEBHOOK",
                    "config": {"record_path": "$[*]"},
                    "source_ref": {
                        "items": [
                            {
                                "delivery_id": "g1",
                                "payload": [
                                    {"vid": "V1", "ts": "2026-05-01T02:00:00Z", "lng": 106.6, "lat": 29.6},
                                    {"vid": "V1", "ts": "2026-05-01T01:00:00Z", "lng": 106.5, "lat": 29.5},
                                ],
                            }
                        ]
                    },
                    "sync_mode": "SNAPSHOT",
                    "geo_line_merge": {
                        "entity_key": "vid",
                        "ts_column": "ts",
                        "lng_column": "lng",
                        "lat_column": "lat",
                    },
                    "lake_table": traj_tbl,
                },
            )
            if g_resp.status_code != 200:
                _fail("geo-line-merge", f"traj sync failed: {g_resp.status_code} {g_resp.text}")

            p_resp = sidecar.post(
                "/lake/preview",
                headers=headers,
                json={"tenant_id": "default", "lake_table": traj_tbl, "limit": 10},
            )
            rows = p_resp.json().get("rows", [])
            if not rows or json.loads(rows[0]["geo_shape"])["type"] != "LineString":
                _fail("geo-line-merge", f"missing LineString geo_shape: {rows}")
        finally:
            for tbl in (wide_tbl, traj_tbl):
                sidecar.post(
                    "/lake/drop_table",
                    headers=headers,
                    json={"tenant_id": "default", "lake_table": tbl},
                )

    print("verify_step41_cdc_and_streams: ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

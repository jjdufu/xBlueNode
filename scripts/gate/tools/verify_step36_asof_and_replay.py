#!/usr/bin/env python3
"""Step 36 online verifier for ASOF JOIN anti-lookahead guard and score-model governance."""

from __future__ import annotations

import argparse
import json
import sys
import urllib.error
import urllib.request
import uuid
from typing import Any


def _http_json(
    method: str,
    url: str,
    token: str,
    payload: dict[str, Any] | None = None,
) -> tuple[int, dict[str, Any]]:
    body_bytes = json.dumps(payload).encode("utf-8") if payload is not None else None
    headers = {
        "Authorization": f"Bearer {token}",
        "Accept": "application/json",
    }
    if body_bytes is not None:
        headers["Content-Type"] = "application/json"

    req = urllib.request.Request(url, data=body_bytes, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=15) as resp:
            raw = resp.read().decode("utf-8")
            parsed: dict[str, Any] = json.loads(raw) if raw.strip() else {}
            return resp.status, parsed
    except urllib.error.HTTPError as exc:
        err_raw = exc.read().decode("utf-8", errors="replace")
        err_json: dict[str, Any] = json.loads(err_raw) if err_raw.strip() else {}
        return exc.code, err_json


def _assert(cond: bool, msg: str) -> None:
    if not cond:
        print(f"STEP36 VERIFY FAIL: {msg}", file=sys.stderr)
        raise SystemExit(1)


def verify_asof_sql_guard(core_url: str, token: str) -> None:
    valid_sql = """
    WITH obs_daily AS (
        SELECT 'E1' AS entity_key, 10 AS obs_ts
        UNION ALL SELECT 'E1', 20
        UNION ALL SELECT 'E1', 30
    ),
    reports_pit AS (
        SELECT 'E1' AS entity_key, 8 AS effective_ts, 12.5 AS factor_val
        UNION ALL SELECT 'E1', 18, 24.0
        UNION ALL SELECT 'E1', 45, 999.0
    )
    SELECT o.entity_key, o.obs_ts, r.effective_ts, r.factor_val,
           percent_rank() OVER (ORDER BY o.obs_ts) AS pr
    FROM obs_daily o
    ASOF JOIN reports_pit r
      ON o.entity_key = r.entity_key AND o.obs_ts >= r.effective_ts
    ORDER BY o.obs_ts ASC
    """
    code, body = _http_json("POST", f"{core_url}/api/analytics/sql/run", token, {"sql": valid_sql})
    _assert(code == 200, f"expected 200 for valid backward ASOF JOIN, got {code}: {body}")
    rows = body.get("rows", [])
    _assert(len(rows) == 3, f"expected 3 aligned ASOF rows, got {rows}")
    _assert(rows[0].get("factor_val") == 12.5, f"unexpected t=10 factor_val: {rows[0]}")
    _assert(rows[1].get("factor_val") == 24.0, f"unexpected t=20 factor_val: {rows[1]}")
    _assert(
        rows[2].get("factor_val") == 24.0,
        f"lookahead leak detected at t=30: {rows[2]}",
    )

    for op in ("<", "<="):
        bad_sql = f"""
        WITH obs_daily AS (SELECT 'E1' AS entity_key, 10 AS obs_ts),
             reports_pit AS (SELECT 'E1' AS entity_key, 20 AS effective_ts, 99.0 AS factor_val)
        SELECT o.entity_key, r.factor_val
        FROM obs_daily o
        ASOF JOIN reports_pit r
          ON o.entity_key = r.entity_key AND o.obs_ts {op} r.effective_ts
        """
        r_code, r_body = _http_json(
            "POST", f"{core_url}/api/analytics/sql/run", token, {"sql": bad_sql}
        )
        _assert(
            r_code == 400 and r_body.get("error_code") == "SQL_REJECTED",
            f"expected 400 SQL_REJECTED for future ASOF ({op}), got {r_code}: {r_body}",
        )


def verify_score_models_api(core_url: str, token: str) -> None:
    suffix = uuid.uuid4().hex[:8]
    model_key = f"step36_model_{suffix}"

    bad_code, bad_body = _http_json(
        "POST",
        f"{core_url}/api/analytics/score-models",
        token,
        {
            "model_key": model_key,
            "display_name": "Invalid Embargo",
            "horizon_steps": 12,
            "embargo_steps": 6,
            "spec_json": {"kind": "COMPOSITE"},
        },
    )
    _assert(
        bad_code == 400 and bad_body.get("error_code") == "INVALID_ARGUMENT",
        f"expected 400 INVALID_ARGUMENT for embargo < horizon, got {bad_code}: {bad_body}",
    )

    c1, v1 = _http_json(
        "POST",
        f"{core_url}/api/analytics/score-models",
        token,
        {
            "model_key": model_key,
            "display_name": "Candidate v1",
            "horizon_steps": 12,
            "embargo_steps": 15,
            "spec_json": {"version": 1},
        },
    )
    _assert(c1 == 201 and v1.get("maturity") == "PROPOSED", f"v1 register failed: {c1} {v1}")
    v1_id = str(v1["id"])

    p1_code, p1 = _http_json(
        "POST", f"{core_url}/api/analytics/score-models/{v1_id}/promote", token, {}
    )
    _assert(
        p1_code == 200 and p1.get("model", {}).get("maturity") == "CONFIRMED",
        f"v1 promote failed: {p1_code} {p1}",
    )

    c2, v2 = _http_json(
        "POST",
        f"{core_url}/api/analytics/score-models",
        token,
        {
            "model_key": model_key,
            "display_name": "Candidate v2",
            "horizon_steps": 12,
            "embargo_steps": 18,
            "spec_json": {"version": 2},
        },
    )
    _assert(c2 == 201 and v2.get("maturity") == "PROPOSED", f"v2 register failed: {c2} {v2}")
    v2_id = str(v2["id"])

    p2_code, p2 = _http_json(
        "POST", f"{core_url}/api/analytics/score-models/{v2_id}/promote", token, {}
    )
    _assert(
        p2_code == 200
        and p2.get("model", {}).get("maturity") == "CONFIRMED"
        and p2.get("demoted_model_id") == v1_id,
        f"v2 atomic promote/demote failed: {p2_code} {p2}",
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify Step 36 ASOF guard and score models API.")
    parser.add_argument("--core-url", required=True, help="Core server base URL")
    parser.add_argument("--token", required=True, help="Bearer token with DATA_READ + DATA_ADMIN")
    args = parser.parse_args()

    core_url = str(args.core_url).rstrip("/")
    token = str(args.token).strip()
    verify_asof_sql_guard(core_url, token)
    verify_score_models_api(core_url, token)
    print("ok  verify_step36_asof_and_replay")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

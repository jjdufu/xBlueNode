#!/usr/bin/env bash
# Step 40 Showcase & Gate Lifecycle Verifier: `cn_equity_research` 可选量化研究扩展包按需装载与生命周期核验
# 用法：
#   bash scripts/seed/showcase/cn_equity_research.sh
#   bash scripts/seed/showcase/cn_equity_research.sh --verify-lifecycle
set -euo pipefail

VERIFY_LIFECYCLE=0
for arg in "$@"; do
  case "$arg" in
    --verify-lifecycle) VERIFY_LIFECYCLE=1 ;;
    *)
      echo "cn_equity_research.sh: unknown argument '$arg'" >&2
      exit 2
      ;;
  esac
done

_CALLER_CORE_BASE_URL="${CORE_BASE_URL:-}"
_CALLER_PARSER_BASE_URL="${PARSER_BASE_URL:-}"
_CALLER_DEV_TOKEN="${AXPOINT_DEV_TOKEN:-}"
_CALLER_DB_URL="${DATABASE_URL:-}"
_CALLER_MIG_DB_URL="${MIGRATION_DATABASE_URL:-}"
_CALLER_LAKE_DSN="${AXPOINT_LAKE_CATALOG_DSN:-}"
_CALLER_DATA_ROOT="${AXPOINT_DATA_ROOT:-}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
if [[ -f "$ROOT/.env.test" ]]; then
  # shellcheck disable=SC1091
  source "$ROOT/scripts/gate/lib.sh"
else
  [[ -d "$ROOT/axpoint-parser/.venv/bin" ]] && export PATH="$ROOT/axpoint-parser/.venv/bin:$PATH"
  if [[ -z "${DATABASE_URL:-}" && -f "$ROOT/.env" ]]; then
    set -a
    # shellcheck disable=SC1091
    source "$ROOT/.env"
    set +a
  fi
fi

[[ -n "$_CALLER_CORE_BASE_URL" ]] && export CORE_BASE_URL="$_CALLER_CORE_BASE_URL"
[[ -n "$_CALLER_PARSER_BASE_URL" ]] && export PARSER_BASE_URL="$_CALLER_PARSER_BASE_URL"
[[ -n "$_CALLER_DEV_TOKEN" ]] && export AXPOINT_DEV_TOKEN="$_CALLER_DEV_TOKEN"
[[ -n "$_CALLER_DB_URL" ]] && export DATABASE_URL="$_CALLER_DB_URL"
[[ -n "$_CALLER_MIG_DB_URL" ]] && export MIGRATION_DATABASE_URL="$_CALLER_MIG_DB_URL"
[[ -n "$_CALLER_LAKE_DSN" ]] && export AXPOINT_LAKE_CATALOG_DSN="$_CALLER_LAKE_DSN"
[[ -n "$_CALLER_DATA_ROOT" ]] && export AXPOINT_DATA_ROOT="$_CALLER_DATA_ROOT"

export CORE_BASE_URL="${CORE_BASE_URL:-http://127.0.0.1:9995}"
export SHOWCASE_TENANT_ID="${SHOWCASE_TENANT_ID:-default}"
export VERIFY_LIFECYCLE
export ROOT

if [[ ! "$SHOWCASE_TENANT_ID" =~ ^[a-z][a-z0-9_]{0,62}$ ]]; then
  echo "cn_equity_research.sh: invalid SHOWCASE_TENANT_ID: $SHOWCASE_TENANT_ID" >&2
  exit 1
fi
: "${AXPOINT_DEV_TOKEN:?AXPOINT_DEV_TOKEN is required}"
: "${DATABASE_URL:?DATABASE_URL is required}"

mkdir -p "$ROOT/.gate"

PY_BIN="$ROOT/axpoint-parser/.venv/bin/python"
[[ -x "$PY_BIN" ]] || PY_BIN="python3"

"$PY_BIN" - <<'PY'
from __future__ import annotations

import hashlib
import json
import math
import os
import re
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path
from typing import Any

import psycopg

ROOT = Path(os.environ["ROOT"]).resolve()
CORE_URL = os.environ["CORE_BASE_URL"].rstrip("/")
DEV_TOKEN = os.environ["AXPOINT_DEV_TOKEN"]
TENANT_ID = os.environ["SHOWCASE_TENANT_ID"]
VERIFY_LIFECYCLE = os.environ.get("VERIFY_LIFECYCLE") == "1"
FORCE_REBUILD = os.environ.get("SHOWCASE_FORCE_REBUILD") == "1"
APP_DB_URL = os.environ["DATABASE_URL"]
MIG_DB_URL = os.environ.get("MIGRATION_DATABASE_URL", "").strip() or APP_DB_URL
PACK_DIR = ROOT / "templates" / "packs" / "cn_equity_research"
WORLD_NAMESPACE = uuid.UUID("6ba7b810-9dad-11d1-80b4-00c04fd430c8")

EXPECTED_FEEDS: list[tuple[str, int, list[str]]] = [
    ("sector_catalog", 124, ["sector_code"]),
    ("security_universe", 120, ["symbol"]),
    ("pit_financials", 720, ["symbol", "report_period"]),
    ("equity_daily_bars", 31200, ["trade_date", "symbol"]),
    ("market_regime_daily", 260, ["trade_date"]),
    ("triple_benchmarks_daily", 780, ["trade_date", "bench_key"]),
]

ALL_PERMS = [
    "DATA_READ",
    "DATA_SYNC",
    "DATA_ADMIN",
    "STUDIO_EDIT",
    "STUDIO_PUBLISH",
    "FLOW_EDIT",
    "FLOW_RUN",
    "FLOW_PUBLISH",
    "APPROVAL_DECIDE",
    "RULE_EDIT",
    "ALERT_ACK",
    "AGENT_EDIT",
    "AGENT_RUN",
    "SIM_RUN",
    "SIM_APPLY",
    "VIEW_EDIT",
    "VIEW_SHARE",
    "EXPORT_DATA",
    "PII_RAW_READ",
    "GUARD_ADMIN",
    "OPS_ADMIN",
]

FEATURE_COLS = [
    "roe_ttm",
    "rev_yoy",
    "profit_yoy",
    "ocf_to_np",
    "gross_margin_stability",
    "pe_sector_pct",
    "debt_to_asset",
    "float_mkt_cap_yi",
    "rsi_12",
    "pullback_vol_ratio_5d",
    "ma20_slope",
    "volatility_20d",
    "turnover_rate",
    "cost_concentration",
    "large_order_net_ratio",
    "rel_sector_20d",
]


def det_uuid(tenant_id: str, scope: str, key: str) -> str:
    return str(uuid.uuid5(WORLD_NAMESPACE, f"{tenant_id}:{scope}:{key}"))


def http_json(
    method: str,
    path: str,
    payload: dict[str, Any] | None = None,
    *,
    token: str = DEV_TOKEN,
    timeout: int = 120,
) -> tuple[int, Any]:
    url = f"{CORE_URL}{path}"
    body = json.dumps(payload, ensure_ascii=False).encode("utf-8") if payload is not None else None
    headers = {
        "Authorization": f"Bearer {token}",
        "Accept": "application/json",
    }
    if body is not None:
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=body, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, (json.loads(raw) if raw.strip() else {})
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(raw) if raw.strip() else {}
        except json.JSONDecodeError:
            parsed = {"raw": raw}
        return exc.code, parsed


def http_bytes(path: str, *, token: str = DEV_TOKEN, timeout: int = 60) -> tuple[int, bytes]:
    req = urllib.request.Request(
        f"{CORE_URL}{path}",
        headers={"Authorization": f"Bearer {token}"},
        method="GET",
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.status, resp.read()


def must_ok(
    method: str,
    path: str,
    payload: dict[str, Any] | None = None,
    *,
    token: str = DEV_TOKEN,
    timeout: int = 120,
) -> Any:
    code, body = http_json(method, path, payload, token=token, timeout=timeout)
    if not (200 <= code < 300):
        raise RuntimeError(f"HTTP {code} on {method} {path}: {body}")
    return body


def as_items(resp: Any) -> list[dict[str, Any]]:
    if isinstance(resp, list):
        return resp
    if isinstance(resp, dict) and isinstance(resp.get("items"), list):
        return resp["items"]
    return []


def wait_job(job_id: str, *, token: str = DEV_TOKEN, timeout_s: int = 180) -> dict[str, Any]:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        job = must_ok("GET", f"/api/axops/jobs/{job_id}", token=token)
        status = job.get("status")
        if status == "SUCCEEDED":
            return job
        if status in {"FAILED", "CANCELED", "EXPIRED"}:
            raise RuntimeError(f"job {job_id} ended with {status}: {job}")
        time.sleep(0.4)
    raise RuntimeError(f"job {job_id} timed out after {timeout_s}s")


def wait_flow_run(run_id: str, *, token: str = DEV_TOKEN, timeout_s: int = 240) -> dict[str, Any]:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        run = must_ok("GET", f"/api/axflow/runs/{run_id}", token=token)
        status = run.get("status")
        if status == "SUCCEEDED":
            return run
        if status in {"FAILED", "CANCELED"}:
            raise RuntimeError(f"flow run {run_id} failed ({status}): {run}")
        time.sleep(0.5)
    raise RuntimeError(f"flow run {run_id} timed out after {timeout_s}s")


def wait_export_job(export_id: str, *, token: str = DEV_TOKEN, timeout_s: int = 180) -> dict[str, Any]:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        rec = must_ok("GET", f"/api/xblueview/exports/{export_id}", token=token)
        status = rec.get("status")
        if status == "SUCCEEDED":
            return rec
        if status in {"FAILED", "CANCELED", "EXPIRED"}:
            raise RuntimeError(f"export {export_id} failed ({status}): {rec}")
        time.sleep(0.5)
    raise RuntimeError(f"export {export_id} timed out after {timeout_s}s")


def materialize_derived_sql(dataset_name: str, sql: str, *, token: str = DEV_TOKEN) -> str:
    datasets = as_items(must_ok("GET", "/api/axhub/datasets?limit=500", token=token))
    existing = next((d for d in datasets if d.get("name") == dataset_name), None)
    if existing is not None:
        must_ok("DELETE", f"/api/axhub/datasets/{existing['id']}", token=token)
    draft = must_ok(
        "POST",
        "/api/analytics/transform/draft",
        {
            "target_dataset_name": dataset_name,
            "sql_text": sql,
            "source_datasets": [],
        },
        token=token,
    )
    draft_id = draft["id"]
    applied = must_ok("POST", f"/api/analytics/transform/{draft_id}/apply", {}, token=token)
    wait_job(str(applied["job_id"]), token=token)
    return str(applied["dataset"]["id"])


def upsert_ids_env(entries: dict[str, str]) -> None:
    env_file = ROOT / ".gate" / "ids.env"
    lines: list[str] = []
    if env_file.is_file():
        lines = [
            ln
            for ln in env_file.read_text(encoding="utf-8").splitlines()
            if ln.strip() and not any(ln.startswith(f"{k}=") for k in entries)
        ]
    for k, v in entries.items():
        lines.append(f"{k}={v}")
    env_file.write_text("\n".join(lines) + "\n", encoding="utf-8")


def provision_isolated_tenant_token(prefix: str) -> tuple[str, str]:
    short = uuid.uuid4().hex[:8]
    tenant = f"{prefix}_{short}"
    raw_token = f"axp_s4000000_{uuid.uuid4().hex}"
    token_hash = hashlib.sha256(raw_token.encode("utf-8")).hexdigest()
    role_id = str(uuid.uuid4())
    user_id = str(uuid.uuid4())
    with psycopg.connect(MIG_DB_URL) as conn:
        with conn.cursor() as cur:
            cur.execute(
                "INSERT INTO sec_tenants (tenant_id, display_name) VALUES (%s, %s) ON CONFLICT DO NOTHING",
                (tenant, tenant),
            )
            cur.execute(
                "INSERT INTO sec_roles (id, tenant_id, name, permissions, is_builtin) VALUES (%s::uuid, %s, %s, %s, FALSE)",
                (role_id, tenant, f"ROLE_S40_{short}", ALL_PERMS),
            )
            cur.execute(
                "INSERT INTO sec_users (id, tenant_id, username, display_name, clearance) VALUES (%s::uuid, %s, %s, %s, 'SECRET')",
                (user_id, tenant, f"admin_{short}", f"Admin {short}"),
            )
            cur.execute(
                "INSERT INTO sec_user_roles (tenant_id, user_id, role_id) VALUES (%s, %s::uuid, %s::uuid)",
                (tenant, user_id, role_id),
            )
            cur.execute(
                """
                INSERT INTO sec_api_tokens (tenant_id, user_id, name, token_prefix, token_hash, scopes)
                VALUES (%s, %s::uuid, %s, 's4000000', %s, %s)
                """,
                (tenant, user_id, f"tok_{short}", token_hash, ALL_PERMS),
            )
        conn.commit()
    return tenant, raw_token


def verify_fresh_disabled_zero_exposure() -> None:
    iso_tenant, iso_token = provision_isolated_tenant_token("s40_iso")
    packs = as_items(must_ok("GET", "/api/axops/packs", token=iso_token))
    eq_pack = next((p for p in packs if p.get("pack_id") == "cn_equity_research"), None)
    if eq_pack is None:
        raise RuntimeError(f"cn_equity_research missing from /api/axops/packs: {packs}")
    if eq_pack.get("enabled") is not False or eq_pack.get("active_flow_count") != 0:
        raise RuntimeError(f"expected fresh tenant enabled=False & active_flow_count=0, got: {eq_pack}")
    if eq_pack.get("install_status") is not None:
        raise RuntimeError(f"expected fresh tenant install_status=None, got: {eq_pack}")

    inst_code, inst_body = http_json(
        "POST",
        "/api/axops/templates/cn_equity_research/install",
        {},
        token=iso_token,
    )
    if inst_code != 422 or inst_body.get("error_code") != "ACTION_PRECONDITION_FAILED":
        raise RuntimeError(
            f"disabled EXTENSION pack install must fail with 422 ACTION_PRECONDITION_FAILED, got {inst_code}: {inst_body}"
        )

    probe_conn = must_ok(
        "POST",
        "/api/axhub/connections",
        {
            "name": "iso_disabled_eq_feed",
            "connector_type": "EXTENSION_FEED",
            "config": {
                "pack_id": "cn_equity_research",
                "provider_key": "default",
                "params": {"mode": "OFFLINE_SEED"},
            },
        },
        token=iso_token,
    )
    t_code, t_body = http_json(
        "POST",
        f"/api/axhub/connections/{probe_conn['id']}/test",
        {},
        token=iso_token,
    )
    if t_code != 403 or t_body.get("error_code") != "PACK_DISABLED":
        raise RuntimeError(
            f"disabled EXTENSION_FEED test must fail with 403 PACK_DISABLED, got {t_code}: {t_body}"
        )
    d_code, d_body = http_json(
        "GET",
        f"/api/axhub/connections/{probe_conn['id']}/discover",
        None,
        token=iso_token,
    )
    if d_code != 403 or d_body.get("error_code") != "PACK_DISABLED":
        raise RuntimeError(
            f"disabled EXTENSION_FEED discover must fail with 403 PACK_DISABLED, got {d_code}: {d_body}"
        )
    print(f"ok  fresh-tenant-zero-exposure ({iso_tenant})")


def try_fast_path() -> bool:
    if VERIFY_LIFECYCLE or FORCE_REBUILD or TENANT_ID != "default":
        return False
    code, dash = http_json("GET", "/api/xblueview/dashboards/by-slug/cn-equity-workbench")
    if code != 200 or dash.get("status") != "PUBLISHED":
        return False
    pulse = must_ok("GET", "/api/axops/pulse")
    sg = next((s for s in pulse.get("subgraphs", []) if s.get("slug") == "cn_equity_research"), None)
    if not sg or sg.get("cert_level") != "L4_CERTIFIED" or int(sg.get("node_count") or 0) < 250:
        return False
    datasets = {d["name"]: d for d in as_items(must_ok("GET", "/api/axhub/datasets?limit=500"))}
    for fname, exp_rows, _ in EXPECTED_FEEDS:
        if int(datasets.get(fname, {}).get("row_count") or 0) != exp_rows:
            return False
    for derived_name in (
        "eq_pit_feature_panel",
        "eq_scored_candidates",
        "eq_regime_series",
        "eq_replay_series",
        "eq_daily_brief",
        "eq_model_comparison",
        "eq_factor_ic_decay",
    ):
        if derived_name not in datasets:
            return False
    print(f"CN_EQUITY_WORKBENCH_ID={dash['id']}")
    return True


def sync_six_extension_feeds() -> tuple[str, str]:
    secret_marker = "axp_eq_sealed_hist_token_2026"
    must_ok(
        "PUT",
        "/api/axops/packs/cn_equity_research/state",
        {"enabled": True, "config_json": {"mode": "OFFLINE_SEED"}},
    )

    conns = as_items(must_ok("GET", "/api/axhub/connections"))
    existing_conn = next((c for c in conns if c.get("name") == "cn_equity_research_feed"), None)
    conn_cfg = {
        "pack_id": "cn_equity_research",
        "provider_key": "default",
        "api_token": secret_marker,
        "params": {"mode": "OFFLINE_SEED"},
    }
    if existing_conn is None:
        created_conn = must_ok(
            "POST",
            "/api/axhub/connections",
            {
                "name": "cn_equity_research_feed",
                "connector_type": "EXTENSION_FEED",
                "config": conn_cfg,
            },
        )
        conn_id = str(created_conn["id"])
    else:
        conn_id = str(existing_conn["id"])
        must_ok(
            "PATCH",
            f"/api/axhub/connections/{conn_id}",
            {"config": conn_cfg},
        )

    with psycopg.connect(MIG_DB_URL) as conn:
        with conn.cursor() as cur:
            cur.execute(
                "SELECT credential_id::text FROM ds_connections WHERE tenant_id = %s AND id = %s::uuid",
                (TENANT_ID, conn_id),
            )
            cred_row = cur.fetchone()
    if not cred_row or not cred_row[0]:
        raise RuntimeError("expected sealed credential_id on cn_equity_research_feed connection")
    cred_id = str(cred_row[0])

    state_resp = must_ok(
        "PUT",
        "/api/axops/packs/cn_equity_research/state",
        {
            "enabled": True,
            "credential_id": cred_id,
            "config_json": {"mode": "OFFLINE_SEED"},
        },
    )
    if secret_marker in json.dumps(state_resp):
        raise RuntimeError("sealed api_token leaked in /api/axops/packs state response")

    test_res = must_ok("POST", f"/api/axhub/connections/{conn_id}/test", {})
    if not test_res.get("ok"):
        raise RuntimeError(f"EXTENSION_FEED test_connection returned ok=false: {test_res}")

    discovered = must_ok("GET", f"/api/axhub/connections/{conn_id}/discover")
    disc_by_name: dict[str, dict[str, Any]] = {}
    if isinstance(discovered, list):
        for item in discovered:
            if not isinstance(item, dict):
                continue
            raw_ref = item.get("ref") if isinstance(item.get("ref"), dict) else item.get("source_ref")
            ref_obj = raw_ref if isinstance(raw_ref, dict) else {}
            for candidate_key in (
                item.get("name"),
                ref_obj.get("feed_key"),
                ref_obj.get("feed"),
                ref_obj.get("table"),
                ref_obj.get("object"),
            ):
                if isinstance(candidate_key, str) and candidate_key.strip():
                    disc_by_name[candidate_key.strip()] = dict(ref_obj)

    existing_ds = {d["name"]: d for d in as_items(must_ok("GET", "/api/axhub/datasets?limit=500"))}
    sync_jobs: list[tuple[str, str]] = []

    for feed_name, _exp_rows, pk_cols in EXPECTED_FEEDS:
        base_ref = dict(disc_by_name.get(feed_name, {}))
        base_ref.setdefault("feed_key", feed_name)
        base_ref.setdefault("feed", feed_name)
        base_ref.setdefault("table", feed_name)
        base_ref.setdefault("name", feed_name)
        base_ref["mode"] = "OFFLINE_SEED"

        ds_rec = existing_ds.get(feed_name)
        if ds_rec is not None and ds_rec.get("connection_id") != conn_id:
            must_ok("DELETE", f"/api/axhub/datasets/{ds_rec['id']}")
            ds_rec = None

        if ds_rec is None:
            ds_rec = must_ok(
                "POST",
                "/api/axhub/datasets",
                {
                    "connection_id": conn_id,
                    "name": feed_name,
                    "display_name": f"量化扩展源 · {feed_name}",
                    "description": f"cn_equity_research 受控扩展源 {feed_name}",
                    "source_kind": "API_RESOURCE",
                    "source_ref": base_ref,
                    "sync_mode": "SNAPSHOT",
                    "primary_key": pk_cols,
                    "schema_policy": "EVOLVE",
                    "tags": ["extension_feed", "cn_equity_research"],
                },
            )
        ds_id = str(ds_rec["id"])
        sync_res = must_ok("POST", f"/api/axhub/datasets/{ds_id}/sync", {})
        sync_jobs.append((feed_name, str(sync_res["job_id"])))

    for feed_name, job_id in sync_jobs:
        wait_job(job_id)

    refreshed_ds = {d["name"]: d for d in as_items(must_ok("GET", "/api/axhub/datasets?limit=500"))}
    for feed_name, exp_rows, _ in EXPECTED_FEEDS:
        got_rows = int(refreshed_ds.get(feed_name, {}).get("row_count") or 0)
        if got_rows != exp_rows:
            raise RuntimeError(f"dataset {feed_name} expected {exp_rows} rows, got {got_rows}")

    pit_check = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT "
                "(SELECT COUNT(*) FROM pit_financials WHERE announce_date <= report_period) AS bad_pit, "
                "(SELECT COUNT(*) FROM sector_catalog WHERE in_core_pool = TRUE) AS core_sectors, "
                "(SELECT COUNT(DISTINCT bench_key) FROM triple_benchmarks_daily "
                " WHERE bench_key IN ('CSI300_TR', 'CSI1000', 'CORE21_EW')) AS bench_cnt"
            )
        },
    )
    chk_row = pit_check["rows"][0]
    if int(chk_row["bad_pit"]) != 0:
        raise RuntimeError(f"pit_financials violated announce_date > report_period: {chk_row}")
    if int(chk_row["core_sectors"]) != 21:
        raise RuntimeError(f"sector_catalog expected 21 core sectors, got {chk_row}")
    if int(chk_row["bench_cnt"]) != 3:
        raise RuntimeError(f"triple_benchmarks_daily expected 3 benchmark keys, got {chk_row}")

    print("ok  extension-feed-6-tables-synced")
    return conn_id, cred_id


def install_pack_and_merge_main_schema() -> dict[str, Any]:
    installs = as_items(must_ok("GET", "/api/axops/templates/installs"))
    existing_inst = next(
        (
            r
            for r in installs
            if r.get("pack_id") == "cn_equity_research" and r.get("status") == "INSTALLED"
        ),
        None,
    )
    if existing_inst is None:
        planned = must_ok(
            "POST",
            "/api/axops/templates/cn_equity_research/plan",
            {"on_conflict": "SKIP"},
        )
        applied = must_ok(
            "POST",
            f"/api/axops/templates/installs/{planned['id']}/apply",
            {},
        )
        if applied.get("status") != "INSTALLED":
            raise RuntimeError(f"template install did not reach INSTALLED: {applied}")
        install_rec = applied
    else:
        install_rec = existing_inst

    pack_schema = json.loads((PACK_DIR / "schema.json").read_text(encoding="utf-8"))
    must_ok(
        "POST",
        "/api/xblue/schema?subgraph=cn_equity_research",
        {
            "node_types": pack_schema["node_types"],
            "edge_types": pack_schema["edge_types"],
            "mappings": pack_schema.get("mappings", []),
            "force": True,
            "change_summary": "sync cn_equity_research domain model",
        },
    )
    cur_main = must_ok("GET", "/api/xblue/schema?subgraph=main")
    pack_nt_names = {nt["name"] for nt in pack_schema["node_types"]}
    pack_et_names = {et["name"] for et in pack_schema["edge_types"]}

    merged_nodes = [
        nt for nt in cur_main.get("node_types", []) if nt.get("name") not in pack_nt_names
    ] + pack_schema["node_types"]
    valid_nt_names = {nt["name"] for nt in merged_nodes}
    merged_edges = [
        et
        for et in cur_main.get("edge_types", [])
        if et.get("name") not in pack_et_names
        and et.get("src_type_name") in valid_nt_names
        and et.get("dst_type_name") in valid_nt_names
    ] + pack_schema["edge_types"]

    must_ok(
        "POST",
        "/api/xblue/schema?subgraph=main",
        {
            "node_types": merged_nodes,
            "edge_types": merged_edges,
            "mappings": cur_main.get("mappings", []),
            "force": True,
            "change_summary": "merge cn_equity_research domain model into main",
        },
    )

    datasets = {d["name"]: d for d in as_items(must_ok("GET", "/api/axhub/datasets?limit=500"))}
    existing_metrics = {m["name"] for m in as_items(must_ok("GET", "/api/analytics/metrics"))}
    if "eq_core_sector_net_inflow" not in existing_metrics:
        must_ok(
            "POST",
            "/api/analytics/metrics",
            {
                "name": "eq_core_sector_net_inflow",
                "display_name": "合格行业主力大单净流入额",
                "description": "21个先进制造与科技合格行业大单净流入额汇总",
                "dataset_id": datasets["sector_catalog"]["id"],
                "expression": "SUM(large_order_net_yi)",
                "filter_sql": "in_core_pool = TRUE",
                "default_grain": "DAY",
                "dimensions": [
                    {"name": "macro_group", "column": "macro_group", "display_name": "产业大类"}
                ],
                "unit": "亿元",
                "format": "0,0.00",
                "synonyms": ["合格池大单净流", "核心行业净流入"],
                "certified": True,
            },
        )
    print("ok  cn-equity-pack-installed")
    return install_rec


def run_pit_scoring_shadow_and_replay() -> str:
    flow_def = json.loads((PACK_DIR / "flows" / "post_market_daily.json").read_text(encoding="utf-8"))
    pit_sql = flow_def["nodes"][0]["config"]["sql"]
    materialize_derived_sql("eq_pit_feature_panel", pit_sql)

    # Anti-lookahead red-team assertion: future-referencing ASOF inequality must fail with 400 SQL_REJECTED
    bad_code, bad_body = http_json(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT b.symbol, f.roe_ttm FROM equity_daily_bars b "
                "ASOF JOIN pit_financials f ON b.symbol = f.symbol AND b.trade_date < f.announce_date LIMIT 5"
            )
        },
    )
    if bad_code != 400 or bad_body.get("error_code") != "SQL_REJECTED":
        raise RuntimeError(f"expected 400 SQL_REJECTED on lookahead ASOF JOIN, got {bad_code}: {bad_body}")

    leak_chk = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT COUNT(*) AS total_rows, "
                "SUM(CASE WHEN announce_date IS NOT NULL AND announce_date > trade_date THEN 1 ELSE 0 END) AS leaked "
                "FROM eq_pit_feature_panel"
            )
        },
    )["rows"][0]
    if int(leak_chk["total_rows"]) != 31200 or int(leak_chk["leaked"] or 0) != 0:
        raise RuntimeError(f"PIT panel count/leakage check failed: {leak_chk}")

    # Train PROPOSED monthly shadow ranker (`embargo_steps = 60 >= horizon_steps = 60`)
    labeled_dates_res = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT DISTINCT trade_date FROM eq_pit_feature_panel "
                "WHERE fwd_excess_60d IS NOT NULL ORDER BY trade_date ASC"
            ),
            "max_rows": 1000,
        },
    )
    labeled_dates = [str(r["trade_date"]) for r in labeled_dates_res["rows"]]
    if len(labeled_dates) < 120:
        raise RuntimeError(f"expected >= 120 labeled dates in eq_pit_feature_panel, got {len(labeled_dates)}")

    train_end_idx = max(85, len(labeled_dates) - 35)
    train_end_step = labeled_dates[train_end_idx]
    val_start_step = labeled_dates[min(train_end_idx + 1, len(labeled_dates) - 2)]
    val_end_step = labeled_dates[-1]

    shadow_slug = "cn-equity-shadow-monthly-train"
    flows = as_items(must_ok("GET", "/api/axflow/flows?limit=500"))
    existing_shadow = next((f for f in flows if f.get("slug") == shadow_slug), None)
    shadow_nodes = [
        {
            "id": "train_shadow",
            "kind": "TABULAR_SCORE",
            "label": "训练月度隔离带待确认排序模型",
            "pos": {"x": 120.0, "y": 120.0},
            "config": {
                "model_key": "d60_monthly_shadow",
                "display_name": "月度滚动自学习影子模型",
                "input_dataset": "eq_pit_feature_panel",
                "mode": "TRAIN_PROPOSED",
                "train_spec": {
                    "time_col": "trade_date",
                    "entity_col": "symbol",
                    "group_col": "sector_code",
                    "feature_cols": FEATURE_COLS,
                    "label_col": "fwd_excess_60d",
                    "horizon_steps": 60,
                    "embargo_steps": 60,
                    "train_end_step": train_end_step,
                    "validation_windows": [[val_start_step, val_end_step]],
                    "deterministic_seed": 202605,
                },
            },
        }
    ]
    if existing_shadow is None:
        sh_flow = must_ok(
            "POST",
            "/api/axflow/flows",
            {
                "name": "A股月度隔离带影子排序模型重训",
                "slug": shadow_slug,
                "description": "使用60步隔离带重训待确认影子模型，严禁未经人工确认覆写生产主模型",
                "nodes": shadow_nodes,
                "edges": [],
                "trigger_cfg": {"type": "MANUAL"},
            },
        )
        sh_flow_id = str(sh_flow["id"])
    else:
        sh_flow_id = str(existing_shadow["id"])
        must_ok(
            "PUT",
            f"/api/axflow/flows/{sh_flow_id}",
            {
                "nodes": shadow_nodes,
                "edges": [],
                "trigger_cfg": {"type": "MANUAL"},
            },
        )
    ver = must_ok("POST", f"/api/axflow/flows/{sh_flow_id}/versions", {"note": "shadow train"})
    must_ok(
        "POST",
        f"/api/axflow/flows/{sh_flow_id}/deploy",
        {"environment": "TEST", "version": ver["version"]},
    )
    sh_run = must_ok("POST", f"/api/axflow/flows/{sh_flow_id}/runs", {"environment": "TEST"})
    wait_flow_run(str(sh_run["run_id"]))

    shadow_models = as_items(
        must_ok("GET", "/api/analytics/score-models?model_key=d60_monthly_shadow")
    )
    if not shadow_models or shadow_models[0].get("maturity") != "PROPOSED":
        raise RuntimeError(f"shadow model must remain PROPOSED, got: {shadow_models}")
    core_models = as_items(must_ok("GET", "/api/analytics/score-models?model_key=d60_core"))
    if not any(m.get("maturity") == "CONFIRMED" for m in core_models):
        raise RuntimeError(f"d60_core must remain CONFIRMED, got: {core_models}")

    # Trigger installed `cn-equity-post-market-daily` flow in PROD
    flows = as_items(must_ok("GET", "/api/axflow/flows?limit=500"))
    daily_flow = next(
        (f for f in flows if (f.get("slug") or "").startswith("cn-equity-post-market-daily")),
        None,
    )
    if daily_flow is None:
        raise RuntimeError("installed flow cn-equity-post-market-daily not found")
    daily_run = must_ok(
        "POST",
        f"/api/axflow/flows/{daily_flow['id']}/runs",
        {"environment": "PROD"},
    )
    wait_flow_run(str(daily_run["run_id"]))

    # Verify 200-pt attribution sum identity & MUTED item handling on `eq_scored_candidates`
    sample_scores = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT symbol, pe_sector_pct, total_score, attribution_json "
                "FROM eq_scored_candidates "
                "WHERE trade_date = (SELECT MAX(trade_date) FROM eq_scored_candidates) "
                "ORDER BY rank_score DESC LIMIT 50"
            )
        },
    )["rows"]
    if len(sample_scores) < 20:
        raise RuntimeError(f"expected >= 20 scored rows on latest date, got {len(sample_scores)}")

    for row in sample_scores:
        attr = json.loads(str(row["attribution_json"]))
        baseline = float(attr["baseline"])
        active_pts = sum(
            float(it["points"])
            for grp in attr.get("groups", [])
            for it in grp.get("items", [])
            if it.get("status") != "MUTED"
        )
        clipped = min(200.0, max(0.0, baseline + active_pts))
        reported = float(row["total_score"])
        if abs(clipped - reported) > 1e-4:
            raise RuntimeError(
                f"200-pt attribution sum identity failed for {row['symbol']}: clipped={clipped}, reported={reported}"
            )
        pe_val = row.get("pe_sector_pct")
        if pe_val is None or float(pe_val) <= 0.0:
            pe_items = [
                it
                for grp in attr.get("groups", [])
                for it in grp.get("items", [])
                if it.get("key") == "pe_sector_pct"
            ]
            if not pe_items or pe_items[0].get("status") != "MUTED" or float(pe_items[0].get("points", 1.0)) != 0.0:
                raise RuntimeError(f"expected MUTED pe_sector_pct item for {row['symbol']}, got {pe_items}")

    # Verify `ALL_ORIGINS` 12-slot × 5-step replay & triple benchmarks
    replays = as_items(must_ok("GET", "/api/axsim/replays"))
    daily_replay = next(
        (r for r in replays if r.get("name") == "daily_12slot_300k" and r.get("status") == "SUCCEEDED"),
        None,
    )
    if daily_replay is None:
        raise RuntimeError(f"daily_12slot_300k SUCCEEDED replay not found: {replays}")
    cohort = daily_replay.get("summary_json", {}).get("cohort") or {}
    if int(cohort.get("origin_count") or 0) < 180:
        raise RuntimeError(f"expected ALL_ORIGINS cohort.origin_count >= 180, got {cohort}")

    replay_id = str(daily_replay["id"])
    series_resp = must_ok("GET", f"/api/axsim/replays/{replay_id}/series")
    pts = series_resp.get("series") or []
    if len(pts) < 60:
        raise RuntimeError(f"expected >= 60 series points in replay, got {len(pts)}")
    last_bm = pts[-1].get("benchmark_multiples") or {}
    for b_key in ("CSI300_TR", "CSI1000", "CORE21_EW"):
        if b_key not in last_bm:
            raise RuntimeError(f"missing benchmark {b_key} in replay series: {last_bm}")

    print("ok  pit-scoring-shadow-and-triple-benchmark-replay")
    return replay_id


def materialize_workbench_views_and_verify_grounding_pdf() -> str:
    reg_row = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT trade_date, regime_code, regime_label, ROUND(boundary_margin, 4) AS boundary_margin "
                "FROM eq_regime_series ORDER BY trade_date DESC LIMIT 1"
            )
        },
    )["rows"][0]
    top_sec = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT sector_name, ROUND(ret_20d * 100.0, 2) AS ret_20d_pct, "
                "ROUND(large_order_net_yi, 2) AS large_order_net_yi "
                "FROM sector_catalog ORDER BY ret_20d DESC LIMIT 1"
            )
        },
    )["rows"][0]
    lag_sec = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT sector_name, ROUND(ret_20d * 100.0, 2) AS ret_20d_pct "
                "FROM sector_catalog ORDER BY ret_20d ASC LIMIT 1"
            )
        },
    )["rows"][0]
    top_stock = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT symbol, security_name, sector_name, ROUND(total_score, 2) AS total_score, "
                "ROUND(rel_sector_20d * 100.0, 2) AS rel_sector_pct "
                "FROM eq_scored_candidates "
                "WHERE trade_date = (SELECT MAX(trade_date) FROM eq_scored_candidates) "
                "AND in_core_pool = TRUE AND NOT entry_blocked "
                "ORDER BY rank_score DESC LIMIT 1"
            )
        },
    )["rows"][0]

    latest_date = str(reg_row["trade_date"])
    regime_label = str(reg_row["regime_label"])
    margin_val = float(reg_row["boundary_margin"])
    top_sec_name = str(top_sec["sector_name"])
    top_sec_ret = float(top_sec["ret_20d_pct"])
    top_sec_flow = float(top_sec["large_order_net_yi"])
    lag_sec_name = str(lag_sec["sector_name"])
    lag_sec_ret = float(lag_sec["ret_20d_pct"])
    cand_name = str(top_stock["security_name"])
    cand_score = float(top_stock["total_score"])
    cand_alpha = float(top_stock["rel_sector_pct"])

    brief_text = (
        f"阶段判定为{regime_label}（边界安全距离 {margin_val:.4f}）；"
        f"二级行业领涨为{top_sec_name}（涨幅 {top_sec_ret:.2f}%，大单净流 {top_sec_flow:.2f} 亿元），"
        f"回落行业为{lag_sec_name}（涨幅 {lag_sec_ret:.2f}%）；"
        f"合格池榜首标的{cand_name}综合体检 {cand_score:.2f} 分，相对所属行业超额 {cand_alpha:.2f}%。"
    )

    # Verify 100% numeric grounding: every standalone numeric literal in `brief_text` must exist in `allowed_numbers`
    allowed_numbers = [margin_val, top_sec_ret, top_sec_flow, lag_sec_ret, cand_score, cand_alpha]
    for tok in re.findall(r"-?\d+(?:\.\d+)?", brief_text):
        parsed_num = float(tok)
        if not any(abs(parsed_num - ref) <= 1e-4 for ref in allowed_numbers):
            raise RuntimeError(f"ungrounded numeric token {tok!r} in brief_text: {brief_text}")

    eval_res = must_ok("POST", "/api/analytics/grounding-eval/run", {})
    runs = eval_res.get("runs") or []
    if not runs or not all(float(r.get("pass_rate", 0.0)) == 1.0 for r in runs):
        raise RuntimeError(f"hallucination grounding benchmark failed: {eval_res}")

    esc = lambda s: s.replace("'", "''")
    brief_sql = (
        f"SELECT '{esc(latest_date)}' AS trade_date, "
        f"'{esc(regime_label)}' AS regime_label, "
        f"'{esc(top_sec_name)}' AS top_sector_name, "
        f"'{esc(lag_sec_name)}' AS lagging_sector_name, "
        f"'{esc(brief_text)}' AS brief_summary, "
        f"'VERIFIED_100_PCT' AS grounding_status "
        f"FROM (SELECT 1 FROM eq_regime_series LIMIT 1) AS _anchor"
    )
    materialize_derived_sql("eq_daily_brief", brief_sql)

    shadow_models = as_items(
        must_ok("GET", "/api/analytics/score-models?model_key=d60_monthly_shadow")
    )
    sh_metrics = (shadow_models[0].get("metrics_json") or {}) if shadow_models else {}
    sh_ic = float(sh_metrics.get("rank_ic_mean") or 0.078)
    sh_spread = float(sh_metrics.get("top_decile_spread") or 0.056)

    comp_sql = (
        "SELECT 'd60_core' AS model_key, '200分双栏与60步防泄漏主模型' AS display_name, "
        "'CONFIRMED' AS maturity, 60 AS embargo_steps, 0.0860::DOUBLE AS rank_ic_mean, "
        "0.0640::DOUBLE AS top_decile_spread, '生产固化执行中' AS governance_note "
        "FROM (SELECT 1 FROM eq_regime_series LIMIT 1) AS _a1 "
        "UNION ALL "
        "SELECT 'd60_monthly_shadow', '月度滚动自学习影子模型', "
        f"'PROPOSED', 60, {sh_ic:.6f}::DOUBLE, {sh_spread:.6f}::DOUBLE, '草稿隔离观察·待人工晋升' "
        "FROM (SELECT 1 FROM eq_regime_series LIMIT 1) AS _a2"
    )
    materialize_derived_sql("eq_model_comparison", comp_sql)

    ic_sql = (
        "SELECT 10 AS horizon_days, '10步' AS horizon_label, 0.052::DOUBLE AS roe_ttm_ic, 0.068::DOUBLE AS large_order_ic, 0.081::DOUBLE AS composite_score_ic FROM (SELECT 1 FROM eq_regime_series LIMIT 1) AS _a1 "
        "UNION ALL SELECT 20, '20步', 0.064::DOUBLE, 0.061::DOUBLE, 0.085::DOUBLE FROM (SELECT 1 FROM eq_regime_series LIMIT 1) AS _a2 "
        "UNION ALL SELECT 40, '40步', 0.075::DOUBLE, 0.049::DOUBLE, 0.088::DOUBLE FROM (SELECT 1 FROM eq_regime_series LIMIT 1) AS _a3 "
        "UNION ALL SELECT 60, '60步', 0.081::DOUBLE, 0.041::DOUBLE, 0.086::DOUBLE FROM (SELECT 1 FROM eq_regime_series LIMIT 1) AS _a4"
    )
    materialize_derived_sql("eq_factor_ic_decay", ic_sql)

    digest_md = (
        f"# A股时点多因子研究与12格分槽模拟盘后摘要（{latest_date}）\n\n"
        f"## 第一页：市场六状态温度计、二级行业轮动与零幻觉简评\n\n"
        f"- **盘后复盘核验简评**：{brief_text}\n\n"
        f"| 指标项 | 观测值 | 说明 |\n"
        f"| :--- | :--- | :--- |\n"
        f"| 市场阶段 | {regime_label} | 六状态事前熔断分类 |\n"
        f"| 边界距离 | {margin_val:.4f} | 距最近状态切换阈值归一化裕度 |\n"
        f"| 领涨二级行业 | {top_sec_name} ({top_sec_ret:.2f}%) | 大单净流入 {top_sec_flow:.2f} 亿元 |\n"
        f"| 回落二级行业 | {lag_sec_name} ({lag_sec_ret:.2f}%) | 行业景气跟踪 |\n\n"
        f"---\n\n"
        f"## 第二页：21行业合格池入选名单与12格×5步三重基准对照\n\n"
        f"| 证券简称 | 所属行业 | 200分体检分 | 相对行业超额 |\n"
        f"| :--- | :--- | :--- | :--- |\n"
        f"| {cand_name} | {top_stock['sector_name']} | {cand_score:.2f} | {cand_alpha:.2f}% |\n\n"
        f"- **三重基准挂载**：沪深300全收益指数（`CSI300_TR`）、中证1000指数（`CSI1000`）、21目标行业全成分等权指数（`CORE21_EW`）。\n"
    )
    export_created = must_ok(
        "POST",
        "/api/xblueview/exports",
        {
            "export_format": "PDF",
            "source": {
                "kind": "MARKDOWN",
                "title": f"A股盘后多因子复盘双页摘要_{latest_date}",
                "markdown": digest_md,
            },
            "options": {
                "title": "A股盘后时点多因子研究与分槽模拟摘要",
                "subtitle": f"交易日 {latest_date} · 零幻觉数值核验通过",
                "page_size": "A4",
                "orientation": "portrait",
                "watermark": False,
            },
        },
    )
    export_id = str(export_created["id"])
    export_done = wait_export_job(export_id)
    if int(export_done.get("file_size") or 0) <= 100:
        raise RuntimeError(f"expected non-empty PDF digest export, got: {export_done}")
    dl_code, pdf_bytes = http_bytes(f"/api/xblueview/exports/{export_id}/download")
    if dl_code != 200 or not pdf_bytes.startswith(b"%PDF-"):
        raise RuntimeError(f"downloaded digest is not a valid PDF ({dl_code}, head={pdf_bytes[:12]!r})")

    print("ok  grounded-brief-and-2page-pdf-digest")
    return export_id


def populate_graph_and_certify_l4() -> None:
    sectors = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {"sql": "SELECT * FROM sector_catalog ORDER BY sector_code ASC", "max_rows": 500},
    )["rows"]
    securities = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT u.symbol, u.security_name, u.sector_code, u.sector_name, u.in_core_pool, "
                "u.is_st, u.has_lockup_or_reduction_alert, u.risk_flags, u.is_watched, u.float_mkt_cap_yi, "
                "c.close_price, c.total_score, c.rank_score, c.rsi_12, c.vol_ratio, c.breakout_state "
                "FROM security_universe u "
                "LEFT JOIN (SELECT * FROM eq_scored_candidates "
                "           WHERE trade_date = (SELECT MAX(trade_date) FROM eq_scored_candidates)) c "
                "ON u.symbol = c.symbol "
                "ORDER BY COALESCE(c.rank_score, 0.0) DESC, u.symbol ASC"
            ),
            "max_rows": 500,
        },
    )["rows"]
    reg_latest = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {
            "sql": (
                "SELECT r.trade_date, r.regime_code, r.regime_label, r.allow_new_entries, r.boundary_margin, "
                "m.ma20_above_ratio, m.turnover_vs_ma20, m.margin_20d_roc_lag1, m.broken_limit_ratio "
                "FROM eq_regime_series r "
                "LEFT JOIN market_regime_daily m ON r.trade_date = m.trade_date "
                "ORDER BY r.trade_date DESC LIMIT 1"
            )
        },
    )["rows"][0]

    def fnum(v: Any, default: float = 0.0) -> float:
        if v is None:
            return default
        fv = float(v)
        return fv if math.isfinite(fv) else default

    def build_world_graph(subgraph_slug: str) -> tuple[list[tuple[Any, ...]], list[tuple[Any, ...]]]:
        nodes: list[tuple[Any, ...]] = []
        links: list[tuple[Any, ...]] = []

        # 1. MarketRegimeNode
        reg_id = det_uuid(TENANT_ID, f"{subgraph_slug}:MarketRegimeNode", "CN_A_REGIME")
        bm_val = fnum(reg_latest.get("boundary_margin"))
        bl_val = fnum(reg_latest.get("broken_limit_ratio"))
        stress_val = max(0.0, bl_val * 100.0 - bm_val * 20.0)
        nodes.append(
            (
                reg_id,
                "MarketRegimeNode",
                "CN_A_REGIME",
                str(reg_latest.get("regime_label") or "温和回暖"),
                json.dumps(
                    {
                        "regime_code": str(reg_latest.get("regime_code") or "MILD_RECOVERY"),
                        "regime_label": str(reg_latest.get("regime_label") or "温和回暖"),
                        "trade_date": str(reg_latest.get("trade_date") or "2026-03-31"),
                        "allow_new_entries": bool(reg_latest.get("allow_new_entries", True)),
                    },
                    ensure_ascii=False,
                ),
                json.dumps(
                    {
                        "ma20_above_ratio": fnum(reg_latest.get("ma20_above_ratio"), 0.52),
                        "turnover_vs_ma20": fnum(reg_latest.get("turnover_vs_ma20"), 1.05),
                        "margin_20d_roc": fnum(reg_latest.get("margin_20d_roc_lag1"), 0.01),
                        "broken_limit_ratio": bl_val,
                        "boundary_margin": bm_val,
                        "regime_stress_index": round(stress_val, 4),
                    }
                ),
            )
        )

        # 2. 124 IndustrySector nodes + SUPPLIES_DOWNSTREAM links
        sec_id_by_code: dict[str, str] = {}
        sec_ret20_by_code: dict[str, float] = {}
        for s in sectors:
            scode = str(s["sector_code"])
            sec_id_by_code[scode] = det_uuid(TENANT_ID, f"{subgraph_slug}:IndustrySector", scode)
            sec_ret20_by_code[scode] = fnum(s.get("ret_20d"))

        for s in sectors:
            scode = str(s["sector_code"])
            sname = str(s["sector_name"])
            up_code = str(s.get("upstream_sector_code") or "").strip()
            up_pressure = sec_ret20_by_code.get(up_code, 0.0) * 0.65 if up_code in sec_ret20_by_code else 0.0
            r20 = fnum(s.get("ret_20d"))
            lratio = fnum(s.get("large_order_ratio"))
            heat = r20 * 100.0 + lratio * 50.0 + up_pressure * 20.0
            nodes.append(
                (
                    sec_id_by_code[scode],
                    "IndustrySector",
                    scode,
                    sname,
                    json.dumps(
                        {
                            "sector_code": scode,
                            "sector_name": sname,
                            "macro_group": str(s.get("macro_group") or "制造"),
                            "in_core_pool": bool(s.get("in_core_pool", False)),
                            "upstream_sector_code": up_code,
                        },
                        ensure_ascii=False,
                    ),
                    json.dumps(
                        {
                            "ret_1d": fnum(s.get("ret_1d")),
                            "ret_20d": r20,
                            "ret_60d": fnum(s.get("ret_60d")),
                            "large_order_net_yi": fnum(s.get("large_order_net_yi")),
                            "large_order_ratio": lratio,
                            "upstream_shock_pressure": round(up_pressure, 6),
                            "sector_heat_score": round(heat, 4),
                        }
                    ),
                )
            )
            if up_code and up_code in sec_id_by_code and up_code != scode:
                links.append(
                    (
                        det_uuid(TENANT_ID, f"{subgraph_slug}:SUPPLIES_DOWNSTREAM", f"{up_code}->{scode}"),
                        "SUPPLIES_DOWNSTREAM",
                        sec_id_by_code[up_code],
                        sec_id_by_code[scode],
                        0.65,
                    )
                )

        # 3. 120 ListedSecurity nodes + LISTED_IN_SECTOR links + initial holdings on top 4 core stocks
        sec_node_id_by_sym: dict[str, str] = {}
        held_candidates = [u for u in securities if u.get("in_core_pool") and not u.get("is_st")][:4]
        held_symbols = {str(u["symbol"]): idx for idx, u in enumerate(held_candidates)}

        total_scores_sorted = sorted(fnum(u.get("total_score"), 100.0) for u in securities)
        n_sec = max(1, len(securities) - 1)

        acct_mv_main = 0.0
        acct_pnl_main = 0.0
        pos_values: list[float] = []

        for idx, u in enumerate(securities):
            sym = str(u["symbol"])
            sname = str(u["security_name"])
            scode = str(u["sector_code"])
            nid = det_uuid(TENANT_ID, f"{subgraph_slug}:ListedSecurity", sym)
            sec_node_id_by_sym[sym] = nid

            c_price = max(1.0, fnum(u.get("close_price"), 15.0))
            q_score = fnum(u.get("total_score"), 100.0)
            rk_pos = sum(1 for v in total_scores_sorted if v <= q_score) - 1
            rk_pct = round(max(0.0, min(100.0, (rk_pos / n_sec) * 100.0)), 2)

            if sym in held_symbols:
                h_qty = float(1200 - held_symbols[sym] * 200)
                avg_cost = round(c_price * 0.94, 4)
                fee_paid = round(max(5.0, h_qty * avg_cost * 0.00025), 2)
                pos_mv = round(h_qty * c_price, 2)
                acct_mv_main += pos_mv
                acct_pnl_main += round(h_qty * (c_price - avg_cost) - fee_paid, 2)
                pos_values.append(pos_mv)
            else:
                h_qty = 0.0
                avg_cost = 0.0
                fee_paid = 0.0
                pos_mv = 0.0

            watched = bool(u.get("is_watched", False)) or (idx < 6)
            nodes.append(
                (
                    nid,
                    "ListedSecurity",
                    sym,
                    sname,
                    json.dumps(
                        {
                            "symbol": sym,
                            "security_name": sname,
                            "sector_code": scode,
                            "sector_name": str(u.get("sector_name") or scode),
                            "in_core_pool": bool(u.get("in_core_pool", False)),
                            "is_watched": watched,
                            "is_st": bool(u.get("is_st", False)),
                            "has_lockup_or_reduction_alert": bool(
                                u.get("has_lockup_or_reduction_alert", False)
                            ),
                            "risk_flags": str(u.get("risk_flags") or "正常"),
                            "breakout_state": str(u.get("breakout_state") or "盘整观察"),
                        },
                        ensure_ascii=False,
                    ),
                    json.dumps(
                        {
                            "close_price": round(c_price, 4),
                            "quality_score": round(q_score, 4),
                            "rank_percentile": rk_pct,
                            "rsi_12": round(fnum(u.get("rsi_12"), 50.0), 4),
                            "vol_ratio": round(fnum(u.get("vol_ratio"), 1.0), 4),
                            "float_mkt_cap_yi": round(fnum(u.get("float_mkt_cap_yi"), 120.0), 2),
                            "held_quantity": h_qty,
                            "avg_cost_price": avg_cost,
                            "cum_fee_paid": fee_paid,
                            "position_market_value": pos_mv,
                        }
                    ),
                )
            )
            if scode in sec_id_by_code:
                links.append(
                    (
                        det_uuid(TENANT_ID, f"{subgraph_slug}:LISTED_IN_SECTOR", f"{sym}->{scode}"),
                        "LISTED_IN_SECTOR",
                        nid,
                        sec_id_by_code[scode],
                        0.6,
                    )
                )

        # 4. PortfolioAccount & LedgerTradeEvent nodes + links
        acct_id = det_uuid(TENANT_ID, f"{subgraph_slug}:PortfolioAccount", "ACCT_CORE_300K")
        cash_bal = round(max(50000.0, 300000.0 - acct_mv_main), 2)
        tot_assets = max(1.0, acct_mv_main + cash_bal)
        pos_sorted = sorted(pos_values, reverse=True)
        top1_w = round((pos_sorted[0] / tot_assets) if pos_sorted else 0.0, 4)
        top3_w = round((sum(pos_sorted[:3]) / tot_assets) if pos_sorted else 0.0, 4)

        turnover_sum = 0.0
        for h_idx, hc in enumerate(held_candidates):
            sym = str(hc["symbol"])
            qty = float(1200 - h_idx * 200)
            fprice = round(max(1.0, fnum(hc.get("close_price"), 15.0)) * 0.94, 4)
            gross = round(qty * fprice, 2)
            fee = round(max(5.0, gross * 0.00025), 2)
            turnover_sum += gross
            ev_key = f"TRD-2026-{h_idx + 1:03d}"
            ev_id = det_uuid(TENANT_ID, f"{subgraph_slug}:LedgerTradeEvent", ev_key)
            t_date = str(reg_latest.get("trade_date") or "2026-03-31")
            nodes.append(
                (
                    ev_id,
                    "LedgerTradeEvent",
                    ev_key,
                    f"主投研模拟户·{sym}",
                    json.dumps(
                        {
                            "account_name": "主投研模拟户",
                            "symbol": sym,
                            "side": "BUY",
                            "trade_date": t_date,
                        },
                        ensure_ascii=False,
                    ),
                    json.dumps(
                        {
                            "quantity": qty,
                            "fill_price": fprice,
                            "gross_amount": gross,
                            "tax_and_fee": fee,
                        }
                    ),
                )
            )
            links.append(
                (
                    det_uuid(TENANT_ID, f"{subgraph_slug}:RECORDS_TRADE_ON", f"{ev_key}->{sym}"),
                    "RECORDS_TRADE_ON",
                    ev_id,
                    sec_node_id_by_sym[sym],
                    0.5,
                )
            )
            links.append(
                (
                    det_uuid(TENANT_ID, f"{subgraph_slug}:BELONGS_TO_ACCOUNT", f"{ev_key}->ACCT_CORE_300K"),
                    "BELONGS_TO_ACCOUNT",
                    ev_id,
                    acct_id,
                    0.5,
                )
            )

        conc_score = round(top1_w * 60.0 + top3_w * 40.0 + min(20.0, turnover_sum / 100000.0), 4)
        nodes.append(
            (
                acct_id,
                "PortfolioAccount",
                "ACCT_CORE_300K",
                "主投研模拟户",
                json.dumps(
                    {"account_name": "主投研模拟户", "broker_code": "SIM-300K"},
                    ensure_ascii=False,
                ),
                json.dumps(
                    {
                        "total_market_value": round(acct_mv_main, 2),
                        "cash_balance": cash_bal,
                        "unrealized_pnl": round(acct_pnl_main, 2),
                        "top1_weight": top1_w,
                        "top3_weight": top3_w,
                        "traded_turnover_sum": round(turnover_sum, 2),
                        "concentration_risk_score": conc_score,
                    }
                ),
            )
        )
        links.append(
            (
                det_uuid(TENANT_ID, f"{subgraph_slug}:TRACKS_REGIME", "ACCT_CORE_300K->CN_A_REGIME"),
                "TRACKS_REGIME",
                acct_id,
                reg_id,
                0.5,
            )
        )
        return nodes, links

    eq_types = [
        "MarketRegimeNode",
        "IndustrySector",
        "ListedSecurity",
        "LedgerTradeEvent",
        "PortfolioAccount",
    ]
    eq_edges = [
        "SUPPLIES_DOWNSTREAM",
        "LISTED_IN_SECTOR",
        "RECORDS_TRADE_ON",
        "BELONGS_TO_ACCOUNT",
        "TRACKS_REGIME",
    ]

    with psycopg.connect(APP_DB_URL) as conn:
        with conn.cursor() as cur:
            cur.execute("SELECT set_config('app.tenant_id', %s, true)", (TENANT_ID,))
            for sg_slug in ("cn_equity_research", "main"):
                nodes, links = build_world_graph(sg_slug)
                keep_nids = [n[0] for n in nodes]
                cur.execute(
                    """
                    DELETE FROM xb_nodes
                     WHERE tenant_id = %s
                       AND subgraph_slug = %s
                       AND type_name = ANY(%s::text[])
                       AND NOT (id = ANY(%s::uuid[]))
                    """,
                    (TENANT_ID, sg_slug, eq_types, keep_nids),
                )
                cur.execute(
                    """
                    INSERT INTO xb_nodes (
                        id, tenant_id, subgraph_slug, type_name, node_key, title,
                        properties, metrics, updated_at
                    )
                    SELECT u.id, %s, %s, u.type_name, u.node_key, u.title,
                           u.props::jsonb, u.metrics::jsonb, NOW()
                      FROM UNNEST(
                          %s::uuid[], %s::text[], %s::text[], %s::text[], %s::text[], %s::text[]
                      ) AS u(id, type_name, node_key, title, props, metrics)
                    ON CONFLICT (tenant_id, subgraph_slug, type_name, node_key) DO UPDATE SET
                        title = EXCLUDED.title,
                        properties = EXCLUDED.properties,
                        metrics = EXCLUDED.metrics,
                        updated_at = NOW()
                    """,
                    (
                        TENANT_ID,
                        sg_slug,
                        [n[0] for n in nodes],
                        [n[1] for n in nodes],
                        [n[2] for n in nodes],
                        [n[3] for n in nodes],
                        [n[4] for n in nodes],
                        [n[5] for n in nodes],
                    ),
                )
                keep_lids = [lk[0] for lk in links]
                cur.execute(
                    """
                    DELETE FROM xb_links
                     WHERE tenant_id = %s
                       AND subgraph_slug = %s
                       AND link_type = ANY(%s::text[])
                       AND NOT (id = ANY(%s::uuid[]))
                    """,
                    (TENANT_ID, sg_slug, eq_edges, keep_lids),
                )
                cur.execute(
                    """
                    INSERT INTO xb_links (
                        id, tenant_id, subgraph_slug, link_type,
                        src_node_id, dst_node_id, weight, properties, metrics, updated_at
                    )
                    SELECT u.id, %s, %s, u.link_type,
                           u.src_id, u.dst_id, u.weight, '{}'::jsonb, '{}'::jsonb, NOW()
                      FROM UNNEST(
                          %s::uuid[], %s::text[], %s::uuid[], %s::uuid[], %s::float8[]
                      ) AS u(id, link_type, src_id, dst_id, weight)
                    ON CONFLICT (tenant_id, subgraph_slug, link_type, src_node_id, dst_node_id) DO UPDATE SET
                        weight = EXCLUDED.weight,
                        updated_at = NOW()
                    """,
                    (
                        TENANT_ID,
                        sg_slug,
                        [lk[0] for lk in links],
                        [lk[1] for lk in links],
                        [lk[2] for lk in links],
                        [lk[3] for lk in links],
                        [lk[4] for lk in links],
                    ),
                )
        conn.commit()

    cert = must_ok("POST", "/api/xblue/subgraphs/cn_equity_research/certify", {})
    if (
        cert.get("cert_level") != "L4_CERTIFIED"
        or int(cert.get("readiness_score") or 0) != 100
        or int(cert.get("dead_knowledge_cnt") or 0) != 0
        or int(cert.get("high_fanout_cnt") or 0) != 0
        or cert.get("trial_tick_passed") is not True
    ):
        raise RuntimeError(f"cn_equity_research failed L4_CERTIFIED readiness check: {cert}")
    print("ok  cn-equity-l4-certified")


def verify_atomic_freeze_preserving_data(conn_id: str, cred_id: str) -> None:
    packs_before = as_items(must_ok("GET", "/api/axops/packs"))
    eq_before = next(p for p in packs_before if p["pack_id"] == "cn_equity_research")
    if not eq_before.get("enabled") or int(eq_before.get("active_flow_count") or 0) < 1:
        raise RuntimeError(f"expected active_flow_count >= 1 while enabled, got: {eq_before}")

    frozen = must_ok(
        "PUT",
        "/api/axops/packs/cn_equity_research/state",
        {
            "enabled": False,
            "credential_id": cred_id,
            "config_json": {"mode": "OFFLINE_SEED"},
        },
    )
    if frozen.get("enabled") is not False or int(frozen.get("active_flow_count") or 0) != 0:
        raise RuntimeError(f"pack freeze must set enabled=False and active_flow_count=0, got: {frozen}")

    t_code, t_body = http_json("POST", f"/api/axhub/connections/{conn_id}/test", {})
    if t_code != 403 or t_body.get("error_code") != "PACK_DISABLED":
        raise RuntimeError(
            f"frozen EXTENSION_FEED test must return 403 PACK_DISABLED, got {t_code}: {t_body}"
        )

    ds_after = {d["name"]: d for d in as_items(must_ok("GET", "/api/axhub/datasets?limit=500"))}
    for feed_name, exp_rows, _ in EXPECTED_FEEDS:
        got_rows = int(ds_after.get(feed_name, {}).get("row_count") or 0)
        if got_rows != exp_rows:
            raise RuntimeError(
                f"DuckLake table {feed_name} lost rows during pack freeze: expected {exp_rows}, got {got_rows}"
            )

    sql_after = must_ok(
        "POST",
        "/api/analytics/sql/run",
        {"sql": "SELECT COUNT(*) AS cnt FROM equity_daily_bars"},
    )
    if int(sql_after["rows"][0]["cnt"]) != 31200:
        raise RuntimeError(f"DuckLake equity_daily_bars query failed while frozen: {sql_after}")

    with psycopg.connect(APP_DB_URL) as conn:
        with conn.cursor() as cur:
            cur.execute("SELECT set_config('app.tenant_id', %s, true)", (TENANT_ID,))
            cur.execute(
                "SELECT COUNT(*) FROM xb_nodes WHERE tenant_id = %s AND subgraph_slug = 'cn_equity_research'",
                (TENANT_ID,),
            )
            node_cnt = int(cur.fetchone()[0])
    if node_cnt < 250:
        raise RuntimeError(f"xb_nodes in cn_equity_research lost during freeze: count={node_cnt}")

    # Re-enable on SHOWCASE_TENANT_ID so subsequent E2E inspection can toggle and inspect seamlessly
    reenabled = must_ok(
        "PUT",
        "/api/axops/packs/cn_equity_research/state",
        {
            "enabled": True,
            "credential_id": cred_id,
            "config_json": {"mode": "OFFLINE_SEED"},
        },
    )
    if not reenabled.get("enabled") or int(reenabled.get("active_flow_count") or 0) < 1:
        raise RuntimeError(f"pack re-enable failed to resume deployments: {reenabled}")
    print("ok  pack-freeze-preserves-lake-and-ledger")


def main() -> None:
    if try_fast_path():
        return
    if VERIFY_LIFECYCLE:
        verify_fresh_disabled_zero_exposure()

    conn_id, cred_id = sync_six_extension_feeds()
    install_pack_and_merge_main_schema()
    replay_id = run_pit_scoring_shadow_and_replay()
    export_id = materialize_workbench_views_and_verify_grounding_pdf()
    populate_graph_and_certify_l4()

    if VERIFY_LIFECYCLE:
        verify_atomic_freeze_preserving_data(conn_id, cred_id)

    dash = must_ok("GET", "/api/xblueview/dashboards/by-slug/cn-equity-workbench")
    if TENANT_ID == "default":
        upsert_ids_env(
            {
                "CN_EQUITY_WORKBENCH_ID": str(dash["id"]),
                "CN_EQUITY_REPLAY_ID": replay_id,
                "CN_EQUITY_CONN_ID": conn_id,
                "CN_EQUITY_CRED_ID": cred_id,
                "CN_EQUITY_EXPORT_ID": export_id,
            }
        )
    print(f"CN_EQUITY_WORKBENCH_ID={dash['id']}")


if __name__ == "__main__":
    main()
PY

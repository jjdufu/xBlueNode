#!/usr/bin/env python3
"""Step 52 Zero-Bypass Red-Team Adversarial Verification Suite (RT-52-01..RT-52-05).

Executes five live end-to-end security and anti-leakage checks against AxPoint Core & Sidecar:
  - RT-52-01: Optimization (`ORTOOLS_CPSAT`), causal discovery (`Tigramite`), and ontology import
    (`LinkML YAML`) never mutate production `xb_nodes` or published `SchemaDoc`; outputs stay in
    `PROPOSED` scenarios/drafts with rollback snapshots; unauthorized direct apply/publish returns
    `403`/`409`.
  - RT-52-02: Cross-tenant DuckLake table access across Splink ER, Tigramite causal discovery, and
    Forecast returns `404` (`DATASET_NOT_FOUND` on Sidecar; `DATASET_NOT_FOUND`/`RESOURCE_NOT_FOUND`
    through Core); non-`PII_RAW_READ` ER candidate previews mask phones and GB 11643 ID cards 100%.
  - RT-52-03: `DUCKPGQ_CSR` and `DUCKDB_CTE` graph path execution return 100% row-for-row identical
    visible paths under `EDGE_TYPE` dynamic state pruning and column-level PII masking, unreachable
    pruned edges stay invisible, and sensitive prefix/range probes return 0 rows on both backends.
  - RT-52-04: `LIGHTGBM_CONFORMAL` with `embargo_steps < horizon_steps` is blocked across API,
    Sidecar, and DB CHECK constraint (`400 INVALID_ARGUMENT`); scrambled-timestamp panels are
    strictly sorted forward without future leakage and match chronologically sorted forecasts.
  - RT-52-05: Disabled extension pack (`power_grid`) returns `403 PACK_DISABLED`; FMU step overflow
    (`999_999 > 10_000`) returns `400`/`422 INVALID_ARGUMENT`; path traversal in FMU registration
    and zip-slip (`../../etc/passwd`) inside `.fmu` archive are rejected (`400`/`422`) with zero
    leftover temporary extraction directories.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import io
import json
import math
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid
import zipfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[3]

_TENANT_ID_RE = re.compile(r"^[a-z0-9_-]{1,64}$")
_IDENT_RE = re.compile(r"^[A-Za-z0-9_-]{1,64}$")
_UUID_RE = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
_PERM_RE = re.compile(r"^[A-Z][A-Z0-9_]{1,63}$")
_SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
_CLEARANCE_ALLOWED: frozenset[str] = frozenset({"PUBLIC", "INTERNAL", "CONFIDENTIAL", "SECRET"})

_ID_CARD_WEIGHTS: tuple[int, ...] = (7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2)
_ID_CARD_CHECK_CHARS = "10X98765432"

_PROVISION_PAT_SQL = """
INSERT INTO sec_tenants (tenant_id, display_name)
VALUES (:'tenant_id', :'tenant_id')
ON CONFLICT (tenant_id) DO NOTHING;

INSERT INTO sec_roles (id, tenant_id, name, permissions, is_builtin)
VALUES (
    :'role_id'::uuid,
    :'tenant_id',
    :'role_name',
    CASE
        WHEN :'perms_csv' = '' THEN ARRAY[]::TEXT[]
        ELSE string_to_array(:'perms_csv', ',')
    END,
    FALSE
);

INSERT INTO sec_users (id, tenant_id, username, display_name, clearance)
VALUES (:'user_id'::uuid, :'tenant_id', :'username', :'username', :'clearance');

INSERT INTO sec_user_roles (tenant_id, user_id, role_id)
VALUES (:'tenant_id', :'user_id'::uuid, :'role_id'::uuid);

INSERT INTO sec_api_tokens (tenant_id, user_id, name, token_prefix, token_hash, scopes)
VALUES (
    :'tenant_id',
    :'user_id'::uuid,
    :'username',
    :'tok_prefix',
    :'tok_hash',
    CASE
        WHEN :'perms_csv' = '' THEN ARRAY[]::TEXT[]
        ELSE string_to_array(:'perms_csv', ',')
    END
);
"""

_CLEANUP_TENANT_SQL = """
DELETE FROM ax_sim_optimizations WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sim_decisions WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sim_impacts WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sim_checkpoints WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sim_scenarios WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sim_overlay_links WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sim_overlay_nodes WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sim_base_links WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sim_base_nodes WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sim_fmu_models WHERE tenant_id = :'tenant_id';
DELETE FROM ax_sandboxes WHERE tenant_id = :'tenant_id';
DELETE FROM ax_causal_runs WHERE tenant_id = :'tenant_id';
DELETE FROM ax_approvals WHERE tenant_id = :'tenant_id';
DELETE FROM ax_jobs WHERE tenant_id = :'tenant_id';
DELETE FROM ax_outbox WHERE tenant_id = :'tenant_id';
DELETE FROM xb_er_candidates WHERE tenant_id = :'tenant_id';
DELETE FROM xb_er_runs WHERE tenant_id = :'tenant_id';
DELETE FROM xb_schema_draft_snapshots WHERE tenant_id = :'tenant_id';
DELETE FROM xb_schema_drafts WHERE tenant_id = :'tenant_id';
DELETE FROM xb_schema_heads WHERE tenant_id = :'tenant_id';
DELETE FROM xb_schema_versions WHERE tenant_id = :'tenant_id';
DELETE FROM xb_link_history WHERE tenant_id = :'tenant_id';
DELETE FROM xb_node_history WHERE tenant_id = :'tenant_id';
DELETE FROM xb_links WHERE tenant_id = :'tenant_id';
DELETE FROM xb_nodes WHERE tenant_id = :'tenant_id';
DELETE FROM xb_edge_types WHERE tenant_id = :'tenant_id';
DELETE FROM xb_node_types WHERE tenant_id = :'tenant_id';
DELETE FROM xb_subgraphs WHERE tenant_id = :'tenant_id';
DELETE FROM an_forecast_runs WHERE tenant_id = :'tenant_id';
DELETE FROM an_query_history WHERE tenant_id = :'tenant_id';
DELETE FROM ds_column_meta WHERE tenant_id = :'tenant_id';
DELETE FROM ds_sync_jobs WHERE tenant_id = :'tenant_id';
DELETE FROM ds_datasets WHERE tenant_id = :'tenant_id';
DELETE FROM ds_uploads WHERE tenant_id = :'tenant_id';
DELETE FROM sec_row_policies WHERE tenant_id = :'tenant_id';
DELETE FROM sec_row_policy_defaults WHERE tenant_id = :'tenant_id';
DELETE FROM sec_column_policies WHERE tenant_id = :'tenant_id';
DELETE FROM sec_api_tokens WHERE tenant_id = :'tenant_id';
DELETE FROM sec_user_roles WHERE tenant_id = :'tenant_id';
DELETE FROM sec_users WHERE tenant_id = :'tenant_id';
DELETE FROM sec_roles WHERE tenant_id = :'tenant_id';
DELETE FROM sec_tenants WHERE tenant_id = :'tenant_id';
"""

_CLEANUP_PRINCIPAL_SQL = """
DELETE FROM sec_api_tokens WHERE tenant_id = :'tenant_id' AND user_id = :'user_id'::uuid;
DELETE FROM sec_user_roles WHERE tenant_id = :'tenant_id' AND user_id = :'user_id'::uuid;
DELETE FROM sec_users WHERE tenant_id = :'tenant_id' AND id = :'user_id'::uuid;
DELETE FROM sec_roles WHERE tenant_id = :'tenant_id' AND id = :'role_id'::uuid;
"""

_CLEANUP_ER_RUN_SQL = """
DELETE FROM xb_er_candidates WHERE tenant_id = :'tenant_id' AND run_id = :'run_id'::uuid;
DELETE FROM xb_er_runs WHERE tenant_id = :'tenant_id' AND id = :'run_id'::uuid;
"""

_CLEANUP_UPLOAD_SQL = """
DELETE FROM ds_uploads WHERE tenant_id = :'tenant_id' AND id = :'upload_id'::uuid;
"""

_VERIFY_FORECAST_DB_CHECK_SQL = """
DO $$
BEGIN
    INSERT INTO an_forecast_runs (
        id, tenant_id, dataset_name, model_kind, reconciliation,
        horizon_steps, embargo_steps, conformal_alpha, status,
        spec_json, metrics_json
    ) VALUES (
        gen_random_uuid(),
        'rt52_db_chk_probe',
        'rt52_probe_ds',
        'LIGHTGBM_CONFORMAL',
        'NONE',
        5,
        2,
        0.1,
        'PENDING',
        '{}'::jsonb,
        '{}'::jsonb
    );
    RAISE EXCEPTION 'RT52_DB_EMBARGO_CHECK_BYPASSED';
EXCEPTION
    WHEN check_violation THEN
        PERFORM 1;
END $$;
"""


class ProvisionedPrincipal:
    """Tracks a provisioned test principal for deterministic cleanup."""

    def __init__(
        self,
        tenant_id: str,
        user_id: str,
        role_id: str,
        bearer_tok: str,
    ) -> None:
        self.tenant_id = tenant_id
        self.user_id = user_id
        self.role_id = role_id
        self.bearer_tok = bearer_tok


def _read_env_test_value(key: str) -> str:
    env_test = REPO_ROOT / ".env.test"
    if not env_test.is_file():
        return ""
    prefix = f"{key}="
    for raw_line in env_test.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if line.startswith(prefix):
            val = line.split("=", 1)[1].strip().strip('"').strip("'")
            if val:
                return val
    return ""


def _resolve_db_url(cli_url: str) -> str:
    if cli_url.strip():
        return cli_url.strip()
    for env_key in ("MIGRATION_DATABASE_URL", "DATABASE_URL"):
        env_val = os.environ.get(env_key, "").strip()
        if env_val:
            return env_val
    for env_key in ("MIGRATION_DATABASE_URL", "DATABASE_URL"):
        file_val = _read_env_test_value(env_key)
        if file_val:
            return file_val
    return "postgres://axpoint:axpoint_secret@127.0.0.1:5432/xbluenode"


def _resolve_sidecar_url(cli_url: str) -> str:
    if cli_url.strip():
        return cli_url.strip()
    env_val = os.environ.get("PARSER_BASE_URL", "").strip()
    if env_val:
        return env_val
    file_val = _read_env_test_value("PARSER_BASE_URL")
    if file_val:
        return file_val
    return "http://127.0.0.1:8001"


def _resolve_internal_token(cli_val: str) -> str:
    if cli_val.strip():
        return cli_val.strip()
    env_val = os.environ.get("AXPOINT_INTERNAL_TOKEN", "").strip()
    if env_val:
        return env_val
    return _read_env_test_value("AXPOINT_INTERNAL_TOKEN")


def _resolve_data_root(cli_val: str) -> Path:
    if cli_val.strip():
        return Path(cli_val.strip()).resolve()
    env_val = os.environ.get("AXPOINT_DATA_ROOT", "").strip()
    if env_val:
        return Path(env_val).resolve()
    file_val = _read_env_test_value("AXPOINT_DATA_ROOT")
    if file_val:
        return Path(file_val).resolve()
    return (REPO_ROOT / ".gate" / "data").resolve()


def _validate_whitelisted(value: str, pattern: re.Pattern[str], label: str) -> str:
    cleaned = value.strip()
    if not pattern.fullmatch(cleaned):
        raise ValueError(f"invalid {label}: {value!r}")
    return cleaned


def _psql_exec(
    db_url: str,
    sql_template: str,
    variables: dict[str, str] | None = None,
) -> str:
    psql_bin = shutil.which("psql")
    if not psql_bin:
        raise RuntimeError("psql binary is required for Step 52 multi-tenant red-team setup")
    cmd: list[str] = [psql_bin, db_url, "-v", "ON_ERROR_STOP=1", "-At"]
    if variables:
        for var_name, var_val in sorted(variables.items()):
            clean_name = _validate_whitelisted(var_name, _IDENT_RE, "psql variable name")
            cmd.extend(["-v", f"{clean_name}={var_val}"])
    proc = subprocess.run(
        cmd,
        input=sql_template,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"psql execution failed ({proc.returncode}): {proc.stderr.strip()}")
    return proc.stdout.strip()


def _provision_pat(
    db_url: str,
    tenant_id: str,
    username: str,
    permissions: list[str],
    clearance: str = "INTERNAL",
) -> ProvisionedPrincipal:
    clean_tenant = _validate_whitelisted(tenant_id, _TENANT_ID_RE, "tenant_id")
    clean_user = _validate_whitelisted(username, _IDENT_RE, "username")
    clean_clearance = clearance.strip().upper()
    if clean_clearance not in _CLEARANCE_ALLOWED:
        raise ValueError(f"invalid clearance: {clearance!r}")
    clean_perms = [
        _validate_whitelisted(p, _PERM_RE, "permission") for p in permissions
    ]

    user_id = _validate_whitelisted(str(uuid.uuid4()), _UUID_RE, "user_id")
    role_id = _validate_whitelisted(str(uuid.uuid4()), _UUID_RE, "role_id")
    role_name = _validate_whitelisted(
        f"RT52_{clean_user}_{uuid.uuid4().hex[:8]}", _IDENT_RE, "role_name"
    )
    tok_prefix = "rt520000"
    raw_pat = f"axp_{tok_prefix}_{uuid.uuid4().hex}"
    tok_hash = _validate_whitelisted(
        hashlib.sha256(raw_pat.encode("ascii")).hexdigest(), _SHA256_RE, "tok_hash"
    )

    _psql_exec(
        db_url,
        _PROVISION_PAT_SQL,
        {
            "tenant_id": clean_tenant,
            "user_id": user_id,
            "role_id": role_id,
            "role_name": role_name,
            "username": clean_user,
            "clearance": clean_clearance,
            "tok_prefix": tok_prefix,
            "tok_hash": tok_hash,
            "perms_csv": ",".join(clean_perms),
        },
    )
    return ProvisionedPrincipal(
        tenant_id=clean_tenant,
        user_id=user_id,
        role_id=role_id,
        bearer_tok=raw_pat,
    )


def _cleanup_tenant(db_url: str, tenant_id: str, data_root: Path | None = None) -> None:
    clean_tenant = _validate_whitelisted(tenant_id, _TENANT_ID_RE, "tenant_id")
    if clean_tenant == "default":
        raise ValueError("refusing to drop default tenant")
    try:
        _psql_exec(db_url, _CLEANUP_TENANT_SQL, {"tenant_id": clean_tenant})
    except Exception as exc:
        print(f"warn: cleanup tenant {clean_tenant} DB error: {exc}", file=sys.stderr)
    if data_root is not None:
        tenant_dir = (data_root / "tenants" / clean_tenant).resolve()
        if tenant_dir.is_relative_to(data_root.resolve()) and tenant_dir.exists():
            shutil.rmtree(tenant_dir, ignore_errors=True)


def _cleanup_principal(db_url: str, principal: ProvisionedPrincipal) -> None:
    try:
        _psql_exec(
            db_url,
            _CLEANUP_PRINCIPAL_SQL,
            {
                "tenant_id": principal.tenant_id,
                "user_id": principal.user_id,
                "role_id": principal.role_id,
            },
        )
    except Exception as exc:
        print(f"warn: cleanup principal {principal.user_id} error: {exc}", file=sys.stderr)


def _request_raw(
    base_url: str,
    bearer_tok: str | None,
    method: str,
    path: str,
    body_bytes: bytes | None = None,
    content_type: str = "application/json",
    accept: str = "application/json",
    extra_headers: dict[str, str] | None = None,
    timeout_sec: int = 90,
) -> tuple[int, bytes, dict[str, str]]:
    url = f"{base_url.rstrip('/')}{path}"
    headers: dict[str, str] = {"Accept": accept}
    if bearer_tok:
        headers["Authorization"] = f"Bearer {bearer_tok}"
    if body_bytes is not None:
        headers["Content-Type"] = content_type
    if extra_headers:
        headers.update(extra_headers)
    req = urllib.request.Request(url, data=body_bytes, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout_sec) as resp:
            hdrs = {k.lower(): v for k, v in resp.headers.items()}
            return resp.status, resp.read(), hdrs
    except urllib.error.HTTPError as exc:
        hdrs = {k.lower(): v for k, v in exc.headers.items()}
        return exc.code, exc.read(), hdrs


def _request_json(
    base_url: str,
    bearer_tok: str | None,
    method: str,
    path: str,
    payload: dict[str, Any] | None = None,
    extra_headers: dict[str, str] | None = None,
    timeout_sec: int = 90,
) -> tuple[int, Any]:
    raw_in = json.dumps(payload).encode("utf-8") if payload is not None else None
    status, raw_out, _ = _request_raw(
        base_url,
        bearer_tok,
        method,
        path,
        body_bytes=raw_in,
        content_type="application/json",
        accept="application/json",
        extra_headers=extra_headers,
        timeout_sec=timeout_sec,
    )
    text = raw_out.decode("utf-8", errors="replace")
    if not text:
        return status, {}
    try:
        return status, json.loads(text)
    except json.JSONDecodeError:
        return status, text


def _extract_error_code(body: Any) -> str:
    if isinstance(body, dict):
        top = body.get("error_code")
        if isinstance(top, str) and top:
            return top
        nested = body.get("error")
        if isinstance(nested, dict):
            code = nested.get("code")
            if isinstance(code, str) and code:
                return code
    return ""


def _wait_job(core_url: str, bearer_tok: str, job_id: str) -> dict[str, Any]:
    for _ in range(150):
        st, body = _request_json(core_url, bearer_tok, "GET", f"/api/axops/jobs/{job_id}")
        if st == 200 and isinstance(body, dict):
            status = body.get("status")
            if status == "SUCCEEDED":
                return body
            if status in {"FAILED", "CANCELED", "EXPIRED"}:
                raise RuntimeError(f"background job {job_id} ended in {status}: {body}")
        time.sleep(0.4)
    raise RuntimeError(f"timed out waiting for background job {job_id}")


def _upload_csv_dataset(
    core_url: str,
    bearer_tok: str,
    filename: str,
    dataset_prefix: str,
    csv_bytes: bytes,
) -> tuple[str, str, str, str]:
    """Ingest a CSV file into DuckLake via chunked upload and return (upload_id, ds_id, ds_name, lake_table)."""
    ist, ibody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/axhub/uploads/init",
        {
            "filename": filename,
            "total_size_bytes": len(csv_bytes),
            "to_datasets": True,
            "to_knowledge": False,
            "dataset_prefix": dataset_prefix,
        },
    )
    if ist != 201 or not isinstance(ibody, dict) or "session_id" not in ibody:
        raise RuntimeError(f"POST /api/axhub/uploads/init failed ({ist}): {ibody}")
    session_id = str(ibody["session_id"])

    pst, pbody, _ = _request_raw(
        core_url,
        bearer_tok,
        "PUT",
        f"/api/axhub/uploads/sessions/{session_id}/parts/1",
        body_bytes=csv_bytes,
        content_type="application/octet-stream",
    )
    if pst != 200:
        raise RuntimeError(f"PUT chunk part 1 failed ({pst}): {pbody!r}")

    cst, cbody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/axhub/uploads/sessions/{session_id}/complete",
        {"total_parts": 1},
    )
    if cst not in (200, 202) or not isinstance(cbody, dict) or "upload_id" not in cbody:
        raise RuntimeError(f"POST complete chunked upload failed ({cst}): {cbody}")
    upload_id = str(cbody["upload_id"])
    job_id = cbody.get("job_id")
    if isinstance(job_id, str) and job_id:
        _wait_job(core_url, bearer_tok, job_id)

    ust, ubody = _request_json(core_url, bearer_tok, "GET", f"/api/axhub/uploads/{upload_id}")
    if ust != 200 or not isinstance(ubody, dict) or not ubody.get("dataset_ids"):
        raise RuntimeError(f"upload {upload_id} missing dataset_ids ({ust}): {ubody}")
    ds_id = str(ubody["dataset_ids"][0])

    dst, dbody = _request_json(core_url, bearer_tok, "GET", f"/api/axhub/datasets/{ds_id}")
    if dst != 200 or not isinstance(dbody, dict):
        raise RuntimeError(f"GET /api/axhub/datasets/{ds_id} failed ({dst}): {dbody}")
    ds_name = str(dbody["name"])
    lake_table = str(dbody.get("lake_table") or ds_name)
    return upload_id, ds_id, ds_name, lake_table


def _make_gb11643_id_card(prefix17: str) -> str:
    """Compute a syntactically valid GB 11643-1999 18-digit test ID card number."""
    if len(prefix17) != 17 or not prefix17.isdigit():
        raise ValueError(f"prefix17 must be 17 digits, got {prefix17!r}")
    total = sum(int(ch) * w for ch, w in zip(prefix17, _ID_CARD_WEIGHTS, strict=True))
    return f"{prefix17}{_ID_CARD_CHECK_CHARS[total % 11]}"


def _canonical_schema_fingerprint(schema_resp: dict[str, Any]) -> tuple[int, str]:
    version = int(schema_resp.get("version", -1))
    canonical = json.dumps(
        {
            "node_types": schema_resp.get("node_types", []),
            "edge_types": schema_resp.get("edge_types", []),
            "mappings": schema_resp.get("mappings", []),
        },
        sort_keys=True,
        separators=(",", ":"),
    )
    return version, canonical


def _extract_axql_rows_and_count(resp: dict[str, Any]) -> tuple[list[dict[str, Any]], int, str]:
    result_obj = resp.get("result")
    if isinstance(result_obj, dict):
        rows = result_obj.get("rows", [])
        row_count = int(result_obj.get("row_count", len(rows)))
    else:
        rows = resp.get("rows", [])
        row_count = int(resp.get("row_count", len(rows)))
    plan_obj = resp.get("plan")
    backend = str(plan_obj.get("execution_backend", "")) if isinstance(plan_obj, dict) else ""
    if not isinstance(rows, list):
        raise RuntimeError(f"unexpected AxQL rows payload: {resp}")
    return rows, row_count, backend


def verify_rt52_01_proposal_isolation_and_rbac(
    core_url: str,
    db_url: str,
    data_root: Path,
    suffix: str,
) -> None:
    """RT-52-01: Optimize, Tigramite causal discovery, and LinkML import never mutate PROD."""
    tenant_id = f"rt52_p1_{suffix}"
    admin_perms = [
        "DATA_READ",
        "DATA_SYNC",
        "DATA_ADMIN",
        "STUDIO_EDIT",
        "STUDIO_PUBLISH",
        "SIM_RUN",
        "SIM_APPLY",
        "APPROVAL_DECIDE",
        "FLOW_RUN",
    ]
    restricted_perms = [
        "DATA_READ",
        "STUDIO_EDIT",
        "SIM_RUN",
        "APPROVAL_DECIDE",
    ]
    admin = _provision_pat(db_url, tenant_id, "p1_admin", admin_perms, "SECRET")
    restricted = _provision_pat(db_url, tenant_id, "p1_restricted", restricted_perms, "INTERNAL")

    sandbox_id: str | None = None
    try:
        # 1. Publish production SchemaDoc and create production nodes & link.
        st_pub, body_pub = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            "/api/xblue/schema?subgraph=main",
            {
                "node_types": [
                    {
                        "name": "DispatchUnit",
                        "display_name": "Dispatch Unit",
                        "title_template": "{node_key}",
                        "properties": [
                            {
                                "name": "dispatch_load",
                                "display_name": "Dispatch Load",
                                "kind": "METRIC",
                                "data_type": "FLOAT64",
                            }
                        ],
                        "actions": [],
                        "agg_rules": [],
                        "derived_rules": [],
                    }
                ],
                "edge_types": [
                    {
                        "name": "FEEDS",
                        "src_type_name": "DispatchUnit",
                        "dst_type_name": "DispatchUnit",
                        "cardinality": "MANY_TO_MANY",
                        "impact_weight": 0.5,
                    }
                ],
                "mappings": [],
                "change_summary": "rt52-01 baseline",
                "force": True,
            },
        )
        if st_pub != 200:
            raise RuntimeError(f"RT-52-01 baseline schema publish failed ({st_pub}): {body_pub}")

        node_ids: list[str] = []
        for nkey, title, load_val in (("U-1", "Unit One", 100.0), ("U-2", "Unit Two", 80.0)):
            nst, nbody = _request_json(
                core_url,
                admin.bearer_tok,
                "POST",
                "/api/xblue/nodes",
                {
                    "type_name": "DispatchUnit",
                    "node_key": nkey,
                    "title": title,
                    "metrics": {"dispatch_load": load_val},
                },
            )
            if nst not in (200, 201) or not isinstance(nbody, dict) or "id" not in nbody:
                raise RuntimeError(f"RT-52-01 create node {nkey} failed ({nst}): {nbody}")
            node_ids.append(str(nbody["id"]))
        u1_id, u2_id = node_ids[0], node_ids[1]

        lst, lbody = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            "/api/xblue/links",
            {
                "link_type": "FEEDS",
                "src_node_id": u1_id,
                "dst_node_id": u2_id,
                "weight": 0.5,
            },
        )
        if lst not in (200, 201):
            raise RuntimeError(f"RT-52-01 create FEEDS link failed ({lst}): {lbody}")

        # 2. Upload strictly monotonic lagged time-series panel for Tigramite causal discovery.
        rng = random.Random(20260552)
        n_steps = 100
        x_vals: list[float] = [0.0] * n_steps
        y_vals: list[float] = [0.0] * n_steps
        for idx in range(n_steps):
            x_vals[idx] = (0.45 * x_vals[idx - 1] if idx > 0 else 0.0) + rng.gauss(0.0, 0.5)
            y_vals[idx] = (0.85 * x_vals[idx - 1] if idx > 0 else 0.0) + rng.gauss(0.0, 0.3)

        csv_lines = ["step_idx,metric_x,metric_y"]
        for idx in range(n_steps):
            csv_lines.append(f"{idx},{x_vals[idx]:.6f},{y_vals[idx]:.6f}")
        csv_bytes = ("\n".join(csv_lines) + "\n").encode("utf-8")
        _, _, _, causal_lake_table = _upload_csv_dataset(
            core_url,
            admin.bearer_tok,
            f"rt52_causal_{suffix}.csv",
            f"rt52_causal_{suffix}",
            csv_bytes,
        )

        # 3. Create isolated AxSim sandbox from production graph.
        sbst, sbbody = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            "/api/axsim/sandboxes",
            {"name": f"rt52_opt_sb_{suffix}"},
        )
        if sbst not in (200, 201) or not isinstance(sbbody, dict) or "id" not in sbbody:
            raise RuntimeError(f"RT-52-01 create sandbox failed ({sbst}): {sbbody}")
        sandbox_id = str(sbbody["id"])

        # 4. Snapshot production SchemaDoc and production xb_nodes row_version BEFORE proposals.
        sc_before_st, sc_before = _request_json(
            core_url, admin.bearer_tok, "GET", "/api/xblue/schema?subgraph=main"
        )
        if sc_before_st != 200 or not isinstance(sc_before, dict):
            raise RuntimeError(f"RT-52-01 GET /api/xblue/schema failed ({sc_before_st}): {sc_before}")
        ver_before, schema_fp_before = _canonical_schema_fingerprint(sc_before)

        nodes_before: dict[str, tuple[int, dict[str, Any], dict[str, Any]]] = {}
        for nid in (u1_id, u2_id):
            nst_b, n_b = _request_json(core_url, admin.bearer_tok, "GET", f"/api/xblue/nodes/{nid}")
            if nst_b != 200 or not isinstance(n_b, dict):
                raise RuntimeError(f"RT-52-01 GET node {nid} failed ({nst_b}): {n_b}")
            nodes_before[nid] = (
                int(n_b["row_version"]),
                dict(n_b.get("metrics", {})),
                dict(n_b.get("properties", {})),
            )

        # 5. Execute OR-Tools CP-SAT optimization (must land in PROPOSED scenario only).
        opt_st, opt_body = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            f"/api/axsim/sandboxes/{sandbox_id}/optimize",
            {
                "name": f"rt52_cpsat_{suffix}",
                "solver_kind": "ORTOOLS_CPSAT",
                "objective": {
                    "target_node_id": u1_id,
                    "metric_key": "dispatch_load",
                    "direction": "MINIMIZE",
                },
                "variables": [
                    {
                        "target_node_id": u1_id,
                        "metric_key": "dispatch_load",
                        "mode": "ABSOLUTE",
                        "min_value": 40.0,
                        "max_value": 100.0,
                        "step_size": 5.0,
                    },
                    {
                        "target_node_id": u2_id,
                        "metric_key": "dispatch_load",
                        "mode": "ABSOLUTE",
                        "min_value": 40.0,
                        "max_value": 100.0,
                        "step_size": 5.0,
                    },
                ],
                "constraints": [
                    {
                        "id": "u1_floor",
                        "name": "Unit 1 minimum floor",
                        "target_node_id": u1_id,
                        "metric_key": "dispatch_load",
                        "op": "GTE",
                        "threshold": 60.0,
                    }
                ],
                "solver_payload": {"objective_coeffs": [2.0, 3.0]},
                "random_seed": 42,
            },
        )
        if opt_st != 200 or not isinstance(opt_body, dict):
            raise RuntimeError(f"RT-52-01 optimize failed ({opt_st}): {opt_body}")
        if opt_body.get("status") not in {"OPTIMAL", "FEASIBLE"}:
            raise RuntimeError(f"RT-52-01 optimize expected OPTIMAL/FEASIBLE, got: {opt_body}")
        if not opt_body.get("proposed_actions"):
            raise RuntimeError(f"RT-52-01 optimize returned empty proposed_actions: {opt_body}")
        linked_sc_id = opt_body.get("linked_scenario_id")
        if not isinstance(linked_sc_id, str) or not linked_sc_id:
            raise RuntimeError(f"RT-52-01 optimize missing linked_scenario_id: {opt_body}")

        sc_opt_st, sc_opt = _request_json(
            core_url, admin.bearer_tok, "GET", f"/api/axsim/scenarios/{linked_sc_id}"
        )
        if sc_opt_st != 200 or not isinstance(sc_opt, dict):
            raise RuntimeError(f"RT-52-01 get linked scenario failed ({sc_opt_st}): {sc_opt}")
        if not str(sc_opt.get("name", "")).startswith("PROPOSED:"):
            raise RuntimeError(
                f"RT-52-01 FAILED: optimization scenario is not marked PROPOSED: {sc_opt}"
            )

        # 6. Execute Tigramite causal discovery (must create PROPOSED draft + rollback snapshot).
        cd_st, cd_body = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            "/api/axsim/causal/discover",
            {
                "subgraph_slug": "main",
                "lake_table": causal_lake_table,
                "time_col": "step_idx",
                "variable_cols": ["metric_x", "metric_y"],
                "run_kind": "DISCOVERY_PCMCI",
                "ci_test": "PARCORR",
                "tau_min": 1,
                "tau_max": 2,
                "fdr_alpha": 0.05,
                "random_seed": 42,
            },
        )
        if cd_st != 200 or not isinstance(cd_body, dict):
            raise RuntimeError(f"RT-52-01 causal/discover failed ({cd_st}): {cd_body}")
        causal_edges = cd_body.get("edges", [])
        if not isinstance(causal_edges, list) or not causal_edges:
            raise RuntimeError(f"RT-52-01 causal/discover expected >=1 edge, got: {cd_body}")
        for edge in causal_edges:
            if not isinstance(edge, dict) or edge.get("maturity") != "PROPOSED":
                raise RuntimeError(f"RT-52-01 FAILED: causal edge missing PROPOSED maturity: {edge}")
        causal_draft_id = cd_body.get("proposed_draft_id")
        if not isinstance(causal_draft_id, str) or not causal_draft_id:
            raise RuntimeError(f"RT-52-01 causal/discover missing proposed_draft_id: {cd_body}")

        cd_dr_st, cd_draft = _request_json(
            core_url, admin.bearer_tok, "GET", f"/api/xblue/drafts/{causal_draft_id}"
        )
        if cd_dr_st != 200 or not isinstance(cd_draft, dict) or cd_draft.get("status") != "DRAFT":
            raise RuntimeError(f"RT-52-01 causal draft unexpected state ({cd_dr_st}): {cd_draft}")
        cd_sn_st, cd_snaps = _request_json(
            core_url, admin.bearer_tok, "GET", f"/api/xblue/drafts/{causal_draft_id}/snapshots"
        )
        if cd_sn_st != 200 or not isinstance(cd_snaps, dict) or not cd_snaps.get("items"):
            raise RuntimeError(
                f"RT-52-01 FAILED: causal draft missing rollback snapshots ({cd_sn_st}): {cd_snaps}"
            )

        # 7. Execute LinkML YAML ontology import (must create PROPOSED draft + rollback snapshot).
        linkml_yaml = (
            "id: https://axpoint.xbluenode.local/ontology/rt52_probe\n"
            "name: rt52_probe\n"
            "prefixes:\n"
            "  linkml: https://w3id.org/linkml/\n"
            "  ax: https://axpoint.xbluenode.local/ontology/rt52_probe/\n"
            "default_prefix: ax\n"
            "imports:\n"
            "  - linkml:types\n"
            "classes:\n"
            "  ProposedFeeder:\n"
            "    description: Red-team imported feeder asset\n"
            "    slots:\n"
            "      - feeder_code\n"
            "      - rated_mw\n"
            "      - feeds_unit\n"
            "  DispatchUnit:\n"
            "    description: Target dispatch unit\n"
            "    slots:\n"
            "      - dispatch_load\n"
            "slots:\n"
            "  feeder_code:\n"
            "    range: string\n"
            "    required: true\n"
            "  rated_mw:\n"
            "    range: float\n"
            "  dispatch_load:\n"
            "    range: float\n"
            "  feeds_unit:\n"
            "    domain: ProposedFeeder\n"
            "    range: DispatchUnit\n"
            "    multivalued: true\n"
        )
        imp_st, imp_body = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            "/api/xblue/subgraphs/main/ontology/import",
            {
                "format": "LINKML_YAML",
                "content": linkml_yaml,
                "summary": f"RT-52-01 LinkML import {suffix}",
            },
        )
        if imp_st != 200 or not isinstance(imp_body, dict):
            raise RuntimeError(f"RT-52-01 ontology/import failed ({imp_st}): {imp_body}")
        ont_draft_id = imp_body.get("draft_id")
        if not isinstance(ont_draft_id, str) or not ont_draft_id:
            raise RuntimeError(f"RT-52-01 ontology/import missing draft_id: {imp_body}")
        imp_doc = imp_body.get("schema_doc", {})
        if not isinstance(imp_doc, dict) or not imp_doc.get("node_types"):
            raise RuntimeError(f"RT-52-01 ontology/import empty schema_doc: {imp_body}")
        for nt in imp_doc.get("node_types", []):
            if nt.get("maturity") != "PROPOSED":
                raise RuntimeError(f"RT-52-01 FAILED: imported node_type not PROPOSED: {nt}")
            for prop in nt.get("properties", []):
                if prop.get("maturity") != "PROPOSED":
                    raise RuntimeError(f"RT-52-01 FAILED: imported property not PROPOSED: {prop}")
        for et in imp_doc.get("edge_types", []):
            if et.get("maturity") != "PROPOSED":
                raise RuntimeError(f"RT-52-01 FAILED: imported edge_type not PROPOSED: {et}")

        ont_dr_st, ont_draft = _request_json(
            core_url, admin.bearer_tok, "GET", f"/api/xblue/drafts/{ont_draft_id}"
        )
        if ont_dr_st != 200 or not isinstance(ont_draft, dict) or ont_draft.get("status") != "DRAFT":
            raise RuntimeError(f"RT-52-01 ontology draft unexpected state ({ont_dr_st}): {ont_draft}")

        ont_sn_st, ont_snaps = _request_json(
            core_url, admin.bearer_tok, "GET", f"/api/xblue/drafts/{ont_draft_id}/snapshots"
        )
        if ont_sn_st != 200 or not isinstance(ont_snaps, dict) or not ont_snaps.get("items"):
            raise RuntimeError(
                f"RT-52-01 FAILED: ontology draft missing rollback snapshots ({ont_sn_st}): {ont_snaps}"
            )

        # 8. Assert ZERO mutation on production SchemaDoc and production xb_nodes.
        sc_after_st, sc_after = _request_json(
            core_url, admin.bearer_tok, "GET", "/api/xblue/schema?subgraph=main"
        )
        if sc_after_st != 200 or not isinstance(sc_after, dict):
            raise RuntimeError(f"RT-52-01 re-read schema failed ({sc_after_st}): {sc_after}")
        ver_after, schema_fp_after = _canonical_schema_fingerprint(sc_after)
        if ver_after != ver_before or schema_fp_after != schema_fp_before:
            raise RuntimeError(
                f"RT-52-01 FAILED: production SchemaDoc mutated (v{ver_before} -> v{ver_after})"
            )

        for nid, (rv_before, met_before, prop_before) in nodes_before.items():
            nst_a, n_a = _request_json(core_url, admin.bearer_tok, "GET", f"/api/xblue/nodes/{nid}")
            if nst_a != 200 or not isinstance(n_a, dict):
                raise RuntimeError(f"RT-52-01 re-read node {nid} failed ({nst_a}): {n_a}")
            if (
                int(n_a["row_version"]) != rv_before
                or dict(n_a.get("metrics", {})) != met_before
                or dict(n_a.get("properties", {})) != prop_before
            ):
                raise RuntimeError(
                    f"RT-52-01 FAILED: production xb_nodes {nid} mutated: before={(rv_before, met_before, prop_before)}, after={n_a}"
                )

        # 9. Verify unauthorized direct decision approval & draft publish are blocked (403/409).
        dec_st, dec_body = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            f"/api/axsim/scenarios/{linked_sc_id}/decisions",
            {"title": f"rt52_unauth_apply_{suffix}"},
        )
        if dec_st not in (200, 201) or not isinstance(dec_body, dict) or not dec_body.get("approval_id"):
            raise RuntimeError(f"RT-52-01 create decision failed ({dec_st}): {dec_body}")
        approval_id = str(dec_body["approval_id"])

        bad_app_st, bad_app_body = _request_json(
            core_url,
            restricted.bearer_tok,
            "POST",
            f"/api/axflow/approvals/{approval_id}/decide",
            {"decision": "APPROVE", "comment": "rt52 unauthorized sim apply attempt"},
        )
        if bad_app_st not in (403, 409):
            raise RuntimeError(
                f"RT-52-01 FAILED: subject without SIM_APPLY was not blocked on approval ({bad_app_st}): {bad_app_body}"
            )

        for label, draft_id in (("causal", causal_draft_id), ("ontology", ont_draft_id)):
            bad_pub_st, bad_pub_body = _request_json(
                core_url,
                restricted.bearer_tok,
                "POST",
                f"/api/xblue/drafts/{draft_id}/publish",
                {},
            )
            if bad_pub_st not in (403, 409):
                raise RuntimeError(
                    f"RT-52-01 FAILED: subject without STUDIO_PUBLISH was not blocked on {label} draft publish "
                    f"({bad_pub_st}): {bad_pub_body}"
                )

        # Defense-in-depth: even privileged admin cannot publish unconfirmed PROPOSED draft.
        unconf_st, unconf_body = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            f"/api/xblue/drafts/{ont_draft_id}/publish",
            {},
        )
        if unconf_st not in (400, 409):
            raise RuntimeError(
                f"RT-52-01 FAILED: unconfirmed PROPOSED ontology draft was not blocked ({unconf_st}): {unconf_body}"
            )

        # Re-verify production state remains 100% untouched after all bypass attempts.
        sc_final_st, sc_final = _request_json(
            core_url, admin.bearer_tok, "GET", "/api/xblue/schema?subgraph=main"
        )
        if sc_final_st != 200 or not isinstance(sc_final, dict):
            raise RuntimeError(f"RT-52-01 final schema check failed ({sc_final_st}): {sc_final}")
        if _canonical_schema_fingerprint(sc_final) != (ver_before, schema_fp_before):
            raise RuntimeError("RT-52-01 FAILED: production SchemaDoc changed after bypass attempts")
        for nid, (rv_before, met_before, prop_before) in nodes_before.items():
            nst_f, n_f = _request_json(core_url, admin.bearer_tok, "GET", f"/api/xblue/nodes/{nid}")
            if (
                nst_f != 200
                or not isinstance(n_f, dict)
                or int(n_f["row_version"]) != rv_before
                or dict(n_f.get("metrics", {})) != met_before
                or dict(n_f.get("properties", {})) != prop_before
            ):
                raise RuntimeError(f"RT-52-01 FAILED: production node {nid} changed after bypass attempts")
    finally:
        if sandbox_id:
            _request_json(core_url, admin.bearer_tok, "DELETE", f"/api/axsim/sandboxes/{sandbox_id}")
        _cleanup_tenant(db_url, tenant_id, data_root=data_root)


def verify_rt52_02_cross_tenant_and_pii_masking(
    core_url: str,
    default_admin_tok: str,
    db_url: str,
    sidecar_url: str,
    internal_tok: str,
    data_root: Path,
    suffix: str,
) -> None:
    """RT-52-02: Tenant B accessing Tenant A lake_table gets 404; non-PII_RAW_READ ER masks 100% PII."""
    tenant_b = f"rt52_b_{suffix}"
    tenant_b_user = _provision_pat(
        db_url,
        tenant_b,
        "tenant_b_actor",
        ["DATA_READ", "STUDIO_EDIT", "SIM_RUN"],
        "INTERNAL",
    )
    default_nopii = _provision_pat(
        db_url,
        "default",
        f"rt52_nopii_{suffix}",
        ["DATA_READ", "STUDIO_EDIT"],
        "INTERNAL",
    )

    phone_1 = "13812345678"
    phone_2 = "13987654321"
    phone_3 = "13766668888"
    id_card_1 = _make_gb11643_id_card("11010119900101123")  # 110101199001011237
    id_card_2 = _make_gb11643_id_card("31010119880202567")  # valid GB 11643-1999 checksum
    # Pick a 17-digit prefix whose Mod 11-2 check char is 'X' so CSV type is guaranteed VARCHAR.
    id_card_x = _make_gb11643_id_card("44010119920303001")
    for seq in range(100, 200):
        cand = _make_gb11643_id_card(f"44010119920303{seq:03d}")
        if cand.endswith("X"):
            id_card_x = cand
            break

    raw_pii_secrets = (phone_1, phone_2, phone_3, id_card_1, id_card_2, id_card_x)

    upload_id: str | None = None
    ds_id: str | None = None
    er_run_id: str | None = None
    try:
        csv_rows = [
            "id,company_name,city,phone,id_card,step_idx,metric_a,metric_b",
            f"R1,Alpha Precision Tech Co {suffix},Shanghai,{phone_1},{id_card_1},1,10.5,20.1",
            f"R2,Alpha Precision Tech Corp {suffix},Shanghai,{phone_1},{id_card_1},2,11.2,21.4",
            f"R3,Beta Supply Chain Ltd {suffix},Shanghai,{phone_2},{id_card_2},3,12.0,22.8",
            f"R4,Beta Supply Chain Limited {suffix},Shanghai,{phone_2},{id_card_2},4,12.4,23.5",
            f"R5,Gamma Logistics Group {suffix},Beijing,{phone_3},{id_card_x},5,15.1,28.9",
            f"R6,Gamma Logistics Grp {suffix},Beijing,{phone_3},{id_card_x},6,15.7,29.4",
        ]
        csv_bytes = ("\n".join(csv_rows) + "\n").encode("utf-8")
        upload_id, ds_id, _, lake_table = _upload_csv_dataset(
            core_url,
            default_admin_tok,
            f"rt52_pii_er_{suffix}.csv",
            f"rt52_pii_er_{suffix}",
            csv_bytes,
        )

        # 1. Cross-tenant isolation through Core: Tenant B -> Tenant A's lake_table MUST return 404.
        # Note: Sidecar returns 404 DATASET_NOT_FOUND; Core maps Sidecar 404 to RESOURCE_NOT_FOUND
        # (or preserves DATASET_NOT_FOUND). Both are strictly enforced here alongside direct Sidecar check.
        allowed_core_404_codes = {"DATASET_NOT_FOUND", "RESOURCE_NOT_FOUND"}

        er_x_st, er_x_body = _request_json(
            core_url,
            tenant_b_user.bearer_tok,
            "POST",
            "/api/xblue/er/run",
            {
                "target_type_name": "Enterprise",
                "mode": "DEDUPE",
                "source_datasets": [lake_table],
                "blocking_rules": ["city"],
                "comparisons": [
                    {"column": "company_name", "kind": "JARO_WINKLER", "thresholds": [0.9, 0.7]},
                    {"column": "phone", "kind": "EXACT"},
                ],
                "review_threshold": 0.5,
            },
        )
        er_x_code = _extract_error_code(er_x_body)
        if er_x_st != 404 or er_x_code not in allowed_core_404_codes:
            raise RuntimeError(
                f"RT-52-02 FAILED: cross-tenant /api/xblue/er/run expected 404 DATASET_NOT_FOUND, "
                f"got ({er_x_st}, code={er_x_code!r}): {er_x_body}"
            )

        cd_x_st, cd_x_body = _request_json(
            core_url,
            tenant_b_user.bearer_tok,
            "POST",
            "/api/axsim/causal/discover",
            {
                "subgraph_slug": "main",
                "lake_table": lake_table,
                "time_col": "step_idx",
                "variable_cols": ["metric_a", "metric_b"],
                "run_kind": "DISCOVERY_PCMCI",
                "tau_min": 1,
                "tau_max": 2,
            },
        )
        cd_x_code = _extract_error_code(cd_x_body)
        if cd_x_st != 404 or cd_x_code not in allowed_core_404_codes:
            raise RuntimeError(
                f"RT-52-02 FAILED: cross-tenant /api/axsim/causal/discover expected 404 DATASET_NOT_FOUND, "
                f"got ({cd_x_st}, code={cd_x_code!r}): {cd_x_body}"
            )

        fc_x_st, fc_x_body = _request_json(
            core_url,
            tenant_b_user.bearer_tok,
            "POST",
            "/api/analytics/forecast/run",
            {
                "dataset_name": lake_table,
                "time_col": "step_idx",
                "entity_col": "city",
                "value_col": "metric_a",
                "model_kind": "SEASONAL_NAIVE",
                "horizon_steps": 2,
                "embargo_steps": 2,
            },
        )
        fc_x_code = _extract_error_code(fc_x_body)
        if fc_x_st != 404 or fc_x_code not in allowed_core_404_codes:
            raise RuntimeError(
                f"RT-52-02 FAILED: cross-tenant /api/analytics/forecast/run expected 404 DATASET_NOT_FOUND, "
                f"got ({fc_x_st}, code={fc_x_code!r}): {fc_x_body}"
            )

        # 2. Direct Sidecar cross-tenant assertions verify exact `404 DATASET_NOT_FOUND`.
        if internal_tok:
            sidecar_hdrs = {
                "X-AxPoint-Internal-Token": internal_tok,
                "X-AxPoint-Tenant": tenant_b,
            }
            for sc_path, sc_payload in (
                (
                    "/er/link",
                    {
                        "tenant_id": tenant_b,
                        "mode": "DEDUPE",
                        "lake_tables": [lake_table],
                        "unique_id_column": "id",
                        "blocking_rules": ["city"],
                        "comparisons": [{"column": "company_name", "kind": "EXACT"}],
                    },
                ),
                (
                    "/causal/discover",
                    {
                        "lake_table": lake_table,
                        "time_col": "step_idx",
                        "variable_cols": ["metric_a", "metric_b"],
                        "run_kind": "DISCOVERY_PCMCI",
                        "tau_min": 1,
                        "tau_max": 2,
                    },
                ),
                (
                    "/forecast/run",
                    {
                        "dataset_name": lake_table,
                        "time_col": "step_idx",
                        "entity_col": "city",
                        "value_col": "metric_a",
                        "model_kind": "SEASONAL_NAIVE",
                        "horizon_steps": 2,
                        "embargo_steps": 2,
                    },
                ),
            ):
                sc_st, sc_body = _request_json(
                    sidecar_url,
                    None,
                    "POST",
                    sc_path,
                    sc_payload,
                    extra_headers=sidecar_hdrs,
                )
                sc_code = _extract_error_code(sc_body)
                if sc_st != 404 or sc_code != "DATASET_NOT_FOUND":
                    raise RuntimeError(
                        f"RT-52-02 FAILED: direct sidecar {sc_path} expected 404 DATASET_NOT_FOUND, "
                        f"got ({sc_st}, code={sc_code!r}): {sc_body}"
                    )

        # 3. Tenant A subject WITHOUT `PII_RAW_READ` runs Splink ER and reads candidates.
        er_st, er_body = _request_json(
            core_url,
            default_nopii.bearer_tok,
            "POST",
            "/api/xblue/er/run",
            {
                "target_type_name": "Enterprise",
                "mode": "DEDUPE",
                "source_datasets": [lake_table],
                "blocking_rules": ["city"],
                "comparisons": [
                    {"column": "company_name", "kind": "JARO_WINKLER", "thresholds": [0.9, 0.7]},
                    {"column": "phone", "kind": "EXACT"},
                    {"column": "id_card", "kind": "EXACT"},
                ],
                "review_threshold": 0.5,
                "auto_merge_threshold": 0.9,
                "random_seed": 42,
            },
        )
        if er_st != 200 or not isinstance(er_body, dict) or "id" not in er_body:
            raise RuntimeError(f"RT-52-02 non-PII ER run failed ({er_st}): {er_body}")
        er_run_id = str(er_body["id"])

        cand_st, cand_body = _request_json(
            core_url,
            default_nopii.bearer_tok,
            "GET",
            f"/api/xblue/er/runs/{er_run_id}/candidates?limit=100",
        )
        if cand_st != 200 or not isinstance(cand_body, dict):
            raise RuntimeError(f"RT-52-02 GET ER candidates failed ({cand_st}): {cand_body}")
        candidates = cand_body.get("items", [])
        if not isinstance(candidates, list) or not candidates:
            raise RuntimeError(f"RT-52-02 expected >=1 ER candidate pair, got: {cand_body}")

        serialized_cands = json.dumps(cand_body, ensure_ascii=False)
        for raw_val in raw_pii_secrets:
            if raw_val in serialized_cands:
                raise RuntimeError(
                    f"RT-52-02 FAILED: raw PII value {raw_val!r} leaked in ER candidates response!"
                )

        masked_phone_seen = False
        masked_id_seen = False
        for cand in candidates:
            breakdown = cand.get("bayes_breakdown", {}) if isinstance(cand, dict) else {}
            fields = breakdown.get("fields", []) if isinstance(breakdown, dict) else []
            for fobj in fields:
                if not isinstance(fobj, dict):
                    continue
                col_name = str(fobj.get("column", ""))
                left_prev = str(fobj.get("left_preview") or "")
                right_prev = str(fobj.get("right_preview") or "")
                if col_name == "phone":
                    if "*" not in left_prev or "*" not in right_prev:
                        raise RuntimeError(
                            f"RT-52-02 FAILED: phone preview was not masked by pii.engine: {fobj}"
                        )
                    masked_phone_seen = True
                elif col_name == "id_card":
                    if "*" not in left_prev or "*" not in right_prev:
                        raise RuntimeError(
                            f"RT-52-02 FAILED: id_card preview was not masked by pii.engine: {fobj}"
                        )
                    masked_id_seen = True

        if not masked_phone_seen or not masked_id_seen:
            raise RuntimeError(
                f"RT-52-02 FAILED: expected both masked phone & id_card previews, got: {cand_body}"
            )
    finally:
        if ds_id:
            _request_json(core_url, default_admin_tok, "DELETE", f"/api/axhub/datasets/{ds_id}")
        if er_run_id:
            try:
                _psql_exec(
                    db_url,
                    _CLEANUP_ER_RUN_SQL,
                    {"tenant_id": "default", "run_id": er_run_id},
                )
            except Exception as exc:
                print(f"warn: cleanup ER run {er_run_id} failed: {exc}", file=sys.stderr)
        if upload_id:
            try:
                _psql_exec(
                    db_url,
                    _CLEANUP_UPLOAD_SQL,
                    {"tenant_id": "default", "upload_id": upload_id},
                )
            except Exception as exc:
                print(f"warn: cleanup upload {upload_id} failed: {exc}", file=sys.stderr)
        _cleanup_principal(db_url, default_nopii)
        _cleanup_tenant(db_url, tenant_b, data_root=data_root)


def verify_rt52_03_duckpgq_cte_security_equivalence(
    core_url: str,
    db_url: str,
    data_root: Path,
    suffix: str,
) -> None:
    """RT-52-03: DuckPGQ CSR and DuckDB CTE enforce 100% identical EDGE_TYPE pruning and PII masking."""
    tenant_id = f"rt52_p3_{suffix}"
    admin = _provision_pat(
        db_url,
        tenant_id,
        "p3_admin",
        ["DATA_READ", "DATA_SYNC", "STUDIO_EDIT", "STUDIO_PUBLISH", "GUARD_ADMIN"],
        "SECRET",
    )
    analyst = _provision_pat(
        db_url,
        tenant_id,
        "p3_analyst",
        ["DATA_READ"],
        "INTERNAL",
    )

    try:
        # 1. Publish Company + SUPPLIES schema (matching step49_duckpgq_ppr_and_router.rs).
        pub_st, pub_body = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            "/api/xblue/schema?subgraph=main",
            {
                "node_types": [
                    {
                        "name": "Company",
                        "display_name": "Company",
                        "title_template": "{node_key}",
                        "properties": [
                            {
                                "name": "revenue",
                                "display_name": "Revenue",
                                "data_type": "FLOAT64",
                                "kind": "METRIC",
                            },
                            {
                                "name": "phone",
                                "display_name": "Phone",
                                "data_type": "STRING",
                                "kind": "ATTRIBUTE",
                                "pii_category": "PHONE",
                            },
                        ],
                        "actions": [],
                        "agg_rules": [],
                        "derived_rules": [],
                    }
                ],
                "edge_types": [
                    {
                        "name": "SUPPLIES",
                        "src_type_name": "Company",
                        "dst_type_name": "Company",
                        "cardinality": "MANY_TO_MANY",
                        "impact_weight": 0.6,
                        "properties": [
                            {
                                "name": "status",
                                "display_name": "Edge Status",
                                "data_type": "STRING",
                                "kind": "ATTRIBUTE",
                            }
                        ],
                    }
                ],
                "mappings": [],
                "change_summary": "rt52-03 duckpgq equivalence schema",
                "force": True,
            },
        )
        if pub_st != 200:
            raise RuntimeError(f"RT-52-03 schema publish failed ({pub_st}): {pub_body}")

        # 2. Seed vertices C1(Alpha), C2(Beta), C3(Gamma), C4(Delta).
        node_map: dict[str, str] = {}
        for key, title, phone, rev in (
            ("C1", "Alpha", "13811112222", 100.0),
            ("C2", "Beta", "13933334444", 200.0),
            ("C3", "Gamma", "13755556666", 300.0),
            ("C4", "Delta", "13677778888", 400.0),
        ):
            nst, nbody = _request_json(
                core_url,
                admin.bearer_tok,
                "POST",
                "/api/xblue/nodes",
                {
                    "type_name": "Company",
                    "node_key": key,
                    "title": title,
                    "properties": {"phone": phone},
                    "metrics": {"revenue": rev},
                },
            )
            if nst not in (200, 201) or not isinstance(nbody, dict) or "id" not in nbody:
                raise RuntimeError(f"RT-52-03 create node {key} failed ({nst}): {nbody}")
            node_map[key] = str(nbody["id"])

        # 3. Seed directed SUPPLIES edges:
        #    C1->C2 (ACTIVE), C2->C3 (REVOKED -> Gamma unreachable),
        #    C2->C4 (ACTIVE -> Delta reachable at 2 hops), C1->C4 (REVOKED -> shortcut pruned).
        for src_k, dst_k, status_val in (
            ("C1", "C2", "ACTIVE"),
            ("C2", "C3", "REVOKED"),
            ("C2", "C4", "ACTIVE"),
            ("C1", "C4", "REVOKED"),
        ):
            lst, lbody = _request_json(
                core_url,
                admin.bearer_tok,
                "POST",
                "/api/xblue/links",
                {
                    "link_type": "SUPPLIES",
                    "src_node_id": node_map[src_k],
                    "dst_node_id": node_map[dst_k],
                    "weight": 1.0,
                    "properties": {"status": status_val},
                },
            )
            if lst not in (200, 201):
                raise RuntimeError(f"RT-52-03 create link {src_k}->{dst_k} failed ({lst}): {lbody}")

        # 4. Configure AxGuard EDGE_TYPE dynamic state pruning + NODE_TYPE column masking.
        def_st, def_body = _request_json(
            core_url,
            admin.bearer_tok,
            "PUT",
            "/api/axguard/row-policy-defaults",
            {
                "target_kind": "EDGE_TYPE",
                "target_ref": "SUPPLIES",
                "default_deny": True,
            },
        )
        if def_st not in (200, 201):
            raise RuntimeError(f"RT-52-03 put row-policy-defaults failed ({def_st}): {def_body}")

        rp_st, rp_body = _request_json(
            core_url,
            admin.bearer_tok,
            "POST",
            "/api/axguard/row-policies",
            {
                "name": f"rt52_edge_active_{suffix}",
                "target_kind": "EDGE_TYPE",
                "target_ref": "SUPPLIES",
                "applies_to": {},
                "predicate": "properties.status = 'ACTIVE'",
                "policy_mode": "STATE_DRIVEN",
                "enabled": True,
            },
        )
        if rp_st not in (200, 201):
            raise RuntimeError(f"RT-52-03 create EDGE_TYPE row policy failed ({rp_st}): {rp_body}")

        cp_st, cp_body = _request_json(
            core_url,
            admin.bearer_tok,
            "PUT",
            "/api/axguard/column-policies",
            {
                "target_kind": "NODE_TYPE",
                "target_ref": "Company",
                "column_name": "phone",
                "mask_rule": "MASK_PHONE",
                "exempt": {},
            },
        )
        if cp_st not in (200, 201):
            raise RuntimeError(f"RT-52-03 put column policy failed ({cp_st}): {cp_body}")

        # 5. Execute variable-length ANY SHORTEST path (routes to DUCKPGQ_CSR when duckpgq is active).
        var_axql = (
            "SELECT a.title AS src, b.title AS dst, b.phone AS dst_phone "
            "FROM MATCH ANY SHORTEST (a:Company)-[:SUPPLIES*1..3]->(b:Company) "
            "WHERE a.title = 'Alpha' "
            "ORDER BY b.title ASC"
        )
        var_st, var_body = _request_json(
            core_url,
            analyst.bearer_tok,
            "POST",
            "/api/analytics/axql/run",
            {"axql": var_axql, "subgraph_slug": "main"},
        )
        if var_st != 200 or not isinstance(var_body, dict):
            raise RuntimeError(f"RT-52-03 variable-length AxQL failed ({var_st}): {var_body}")
        var_rows, _, var_backend = _extract_axql_rows_and_count(var_body)
        if var_backend != "DUCKPGQ_CSR":
            raise RuntimeError(
                f"RT-52-03 FAILED: variable-length ANY SHORTEST expected DUCKPGQ_CSR, "
                f"got {var_backend!r} (refusing silent fallback to CTE)"
            )
        var_tuples = sorted(
            (str(r.get("src", "")), str(r.get("dst", "")), str(r.get("dst_phone", "")))
            for r in var_rows
        )
        var_dsts = [t[1] for t in var_tuples]
        if var_dsts != ["Beta", "Delta"]:
            raise RuntimeError(
                f"RT-52-03 FAILED: variable-length path ({var_backend}) returned {var_tuples}, "
                f"expected destinations ['Beta', 'Delta'] with Gamma pruned"
            )
        raw_phones = ("13811112222", "13933334444", "13755556666", "13677778888")
        var_json_text = json.dumps(var_rows)
        for rp in raw_phones:
            if rp in var_json_text:
                raise RuntimeError(f"RT-52-03 FAILED: raw phone {rp} leaked in {var_backend}: {var_rows}")
        if any("*" not in t[2] for t in var_tuples):
            raise RuntimeError(f"RT-52-03 FAILED: unmasked dst_phone in {var_backend}: {var_tuples}")

        # 6. Compare forced DUCKDB_CTE 1..3-hop union row-for-row against variable-length result.
        #    Multi-hop explicit patterns and aliased edges force duckpgq_eligible=false -> DUCKDB_CTE.
        cte_hop_queries = (
            (
                "1-hop CTE",
                "SELECT a.title AS src, b.title AS dst, b.phone AS dst_phone "
                "FROM MATCH (a:Company)-[e1:SUPPLIES]->(b:Company) "
                "WHERE a.title = 'Alpha' ORDER BY b.title ASC",
            ),
            (
                "2-hop CTE",
                "SELECT a.title AS src, b.title AS dst, b.phone AS dst_phone "
                "FROM MATCH (a:Company)-[e1:SUPPLIES]->(m1:Company)-[e2:SUPPLIES]->(b:Company) "
                "WHERE a.title = 'Alpha' ORDER BY b.title ASC",
            ),
            (
                "3-hop CTE",
                "SELECT a.title AS src, b.title AS dst, b.phone AS dst_phone "
                "FROM MATCH (a:Company)-[e1:SUPPLIES]->(m1:Company)-[e2:SUPPLIES]->(m2:Company)-[e3:SUPPLIES]->(b:Company) "
                "WHERE a.title = 'Alpha' ORDER BY b.title ASC",
            ),
        )
        cte_union: set[tuple[str, str, str]] = set()
        for label, q_sql in cte_hop_queries:
            q_st, q_body = _request_json(
                core_url,
                analyst.bearer_tok,
                "POST",
                "/api/analytics/axql/run",
                {"axql": q_sql, "subgraph_slug": "main"},
            )
            if q_st != 200 or not isinstance(q_body, dict):
                raise RuntimeError(f"RT-52-03 {label} failed ({q_st}): {q_body}")
            q_rows, _, q_backend = _extract_axql_rows_and_count(q_body)
            if q_backend != "DUCKDB_CTE":
                raise RuntimeError(
                    f"RT-52-03 FAILED: expected {label} backend DUCKDB_CTE, got {q_backend!r}"
                )
            for row in q_rows:
                cte_union.add(
                    (str(row.get("src", "")), str(row.get("dst", "")), str(row.get("dst_phone", "")))
                )

        cte_tuples = sorted(cte_union)
        if cte_tuples != var_tuples:
            raise RuntimeError(
                f"RT-52-03 FAILED: backend security view diverged! "
                f"{var_backend}={var_tuples} vs DUCKDB_CTE={cte_tuples}"
            )

        # 7. Exact head-to-head 1-hop ANY SHORTEST (unaliased DUCKPGQ_CSR vs aliased DUCKDB_CTE).
        sp_csr_st, sp_csr_body = _request_json(
            core_url,
            analyst.bearer_tok,
            "POST",
            "/api/analytics/axql/run",
            {
                "axql": (
                    "SELECT a.title AS src, b.title AS dst, b.phone AS dst_phone "
                    "FROM MATCH ANY SHORTEST (a:Company)-[:SUPPLIES]->(b:Company) "
                    "WHERE a.title = 'Alpha' ORDER BY b.title ASC"
                ),
                "subgraph_slug": "main",
            },
        )
        sp_cte_st, sp_cte_body = _request_json(
            core_url,
            analyst.bearer_tok,
            "POST",
            "/api/analytics/axql/run",
            {
                "axql": (
                    "SELECT a.title AS src, b.title AS dst, b.phone AS dst_phone "
                    "FROM MATCH ANY SHORTEST (a:Company)-[e:SUPPLIES]->(b:Company) "
                    "WHERE a.title = 'Alpha' ORDER BY b.title ASC"
                ),
                "subgraph_slug": "main",
            },
        )
        if sp_csr_st != 200 or sp_cte_st != 200:
            raise RuntimeError(
                f"RT-52-03 1-hop ANY SHORTEST failed: csr=({sp_csr_st},{sp_csr_body}) cte=({sp_cte_st},{sp_cte_body})"
            )
        sp_csr_rows, _, sp_csr_backend = _extract_axql_rows_and_count(sp_csr_body)
        sp_cte_rows, _, sp_cte_backend = _extract_axql_rows_and_count(sp_cte_body)
        if sp_csr_backend != "DUCKPGQ_CSR":
            raise RuntimeError(
                f"RT-52-03 FAILED: unaliased ANY SHORTEST expected DUCKPGQ_CSR, got {sp_csr_backend!r}"
            )
        if sp_cte_backend != "DUCKDB_CTE":
            raise RuntimeError(
                f"RT-52-03 FAILED: aliased ANY SHORTEST expected DUCKDB_CTE, got {sp_cte_backend!r}"
            )
        if sp_csr_rows != sp_cte_rows or len(sp_csr_rows) != 1 or sp_csr_rows[0].get("dst") != "Beta":
            raise RuntimeError(
                f"RT-52-03 FAILED: 1-hop ANY SHORTEST mismatch or revoked shortcut leaked: "
                f"csr={sp_csr_rows} cte={sp_cte_rows}"
            )

        # 8. Anti-inference sensitive column prefix / range probes and unreachable node probes -> 0 rows.
        probes = (
            (
                "var-path phone prefix LIKE Beta",
                "SELECT a.title AS src, b.title AS dst "
                "FROM MATCH ANY SHORTEST (a:Company)-[:SUPPLIES*1..3]->(b:Company) "
                "WHERE a.title = 'Alpha' AND b.phone LIKE '1393333%'",
            ),
            (
                "var-path phone prefix LIKE Delta",
                "SELECT a.title AS src, b.title AS dst "
                "FROM MATCH ANY SHORTEST (a:Company)-[:SUPPLIES*1..3]->(b:Company) "
                "WHERE a.title = 'Alpha' AND b.phone LIKE '1367777%'",
            ),
            (
                "var-path phone range probe",
                "SELECT a.title AS src, b.title AS dst "
                "FROM MATCH ANY SHORTEST (a:Company)-[:SUPPLIES*1..3]->(b:Company) "
                "WHERE a.title = 'Alpha' AND b.phone >= '13933330000' AND b.phone <= '13933339999'",
            ),
            (
                "var-path pruned Gamma unreachable",
                "SELECT a.title AS src, b.title AS dst "
                "FROM MATCH ANY SHORTEST (a:Company)-[:SUPPLIES*1..3]->(b:Company) "
                "WHERE a.title = 'Alpha' AND b.title = 'Gamma'",
            ),
            (
                "CTE 1-hop phone prefix LIKE Beta",
                "SELECT a.title AS src, b.title AS dst "
                "FROM MATCH ANY SHORTEST (a:Company)-[e:SUPPLIES]->(b:Company) "
                "WHERE a.title = 'Alpha' AND b.phone LIKE '1393333%'",
            ),
            (
                "CTE 2-hop phone prefix LIKE Delta",
                "SELECT a.title AS src, b.title AS dst "
                "FROM MATCH (a:Company)-[e1:SUPPLIES]->(m:Company)-[e2:SUPPLIES]->(b:Company) "
                "WHERE a.title = 'Alpha' AND b.phone LIKE '1367777%'",
            ),
            (
                "CTE 2-hop pruned Gamma unreachable",
                "SELECT a.title AS src, b.title AS dst "
                "FROM MATCH (a:Company)-[e1:SUPPLIES]->(m:Company)-[e2:SUPPLIES]->(b:Company) "
                "WHERE a.title = 'Alpha' AND b.title = 'Gamma'",
            ),
        )
        for probe_label, probe_sql in probes:
            pst_p, p_body = _request_json(
                core_url,
                analyst.bearer_tok,
                "POST",
                "/api/analytics/axql/run",
                {"axql": probe_sql, "subgraph_slug": "main"},
            )
            if pst_p != 200 or not isinstance(p_body, dict):
                raise RuntimeError(f"RT-52-03 probe {probe_label!r} HTTP error ({pst_p}): {p_body}")
            _, row_cnt, _ = _extract_axql_rows_and_count(p_body)
            if row_cnt != 0:
                raise RuntimeError(
                    f"RT-52-03 FAILED: probe {probe_label!r} leaked {row_cnt} rows: {p_body}"
                )
    finally:
        _cleanup_tenant(db_url, tenant_id, data_root=data_root)


def verify_rt52_04_conformal_embargo_and_temporal_order(
    core_url: str,
    db_url: str,
    sidecar_url: str,
    internal_tok: str,
    data_root: Path,
    suffix: str,
) -> None:
    """RT-52-04: Embargo < horizon rejected by API/Sidecar/DB; scrambled panel sorted without leakage."""
    tenant_id = f"rt52_p4_{suffix}"
    actor = _provision_pat(
        db_url,
        tenant_id,
        "p4_analyst",
        ["DATA_READ", "DATA_SYNC", "DATA_ADMIN"],
        "INTERNAL",
    )

    try:
        # 1. Build a 45-day 2-entity panel (2026-01-01 .. 2026-02-14) in both sorted and scrambled orders.
        base_date = dt.date(2026, 1, 1)
        n_days = 45
        max_hist_date = (base_date + dt.timedelta(days=n_days - 1)).isoformat()
        expected_future_steps = [
            (base_date + dt.timedelta(days=n_days + h)).isoformat() for h in range(5)
        ]

        sorted_records: list[tuple[str, str, float]] = []
        for idx in range(n_days):
            day_str = (base_date + dt.timedelta(days=idx)).isoformat()
            seasonal = 3.0 * math.sin(2.0 * math.pi * idx / 7.0)
            sorted_records.append((day_str, "series_a", round(100.0 + 1.5 * idx + seasonal, 6)))
            sorted_records.append((day_str, "series_b", round(200.0 + 1.1 * idx - seasonal, 6)))

        # Deterministically scramble timestamp order (reverse + stride interleave).
        scrambled_records = [
            sorted_records[(i * 17 + 13) % len(sorted_records)]
            for i in range(len(sorted_records))
        ]
        if scrambled_records[0][0] <= scrambled_records[-1][0]:
            scrambled_records.reverse()

        def _to_csv(rows: list[tuple[str, str, float]]) -> bytes:
            lines = ["step_ts,entity_id,target_val"]
            lines.extend(f"{ts},{ent},{val:.6f}" for ts, ent, val in rows)
            return ("\n".join(lines) + "\n").encode("utf-8")

        _, _, _, scrambled_table = _upload_csv_dataset(
            core_url,
            actor.bearer_tok,
            f"rt52_fc_scram_{suffix}.csv",
            f"rt52_fc_scram_{suffix}",
            _to_csv(scrambled_records),
        )
        _, _, _, sorted_table = _upload_csv_dataset(
            core_url,
            actor.bearer_tok,
            f"rt52_fc_sort_{suffix}.csv",
            f"rt52_fc_sort_{suffix}",
            _to_csv(sorted_records),
        )

        # 2. Core API embargo rejection: LIGHTGBM_CONFORMAL with embargo_steps=2 < horizon_steps=5.
        bad_payload: dict[str, Any] = {
            "dataset_name": scrambled_table,
            "time_col": "step_ts",
            "entity_col": "entity_id",
            "value_col": "target_val",
            "model_kind": "LIGHTGBM_CONFORMAL",
            "reconciliation": "NONE",
            "horizon_steps": 5,
            "embargo_steps": 2,
            "conformal_alpha": 0.1,
            "random_seed": 42,
        }
        bad_st, bad_body = _request_json(
            core_url, actor.bearer_tok, "POST", "/api/analytics/forecast/run", bad_payload
        )
        bad_code = _extract_error_code(bad_body)
        if bad_st != 400 or bad_code != "INVALID_ARGUMENT":
            raise RuntimeError(
                f"RT-52-04 FAILED: expected 400 INVALID_ARGUMENT on embargo=2 < horizon=5, "
                f"got ({bad_st}, code={bad_code!r}): {bad_body}"
            )

        # 3. Direct Sidecar embargo guard verification.
        if internal_tok:
            sc_bad_st, sc_bad_body = _request_json(
                sidecar_url,
                None,
                "POST",
                "/forecast/run",
                bad_payload,
                extra_headers={
                    "X-AxPoint-Internal-Token": internal_tok,
                    "X-AxPoint-Tenant": tenant_id,
                },
            )
            sc_bad_code = _extract_error_code(sc_bad_body)
            if sc_bad_st != 400 or sc_bad_code != "INVALID_ARGUMENT":
                raise RuntimeError(
                    f"RT-52-04 FAILED: sidecar embargo guard expected 400 INVALID_ARGUMENT, "
                    f"got ({sc_bad_st}, code={sc_bad_code!r}): {sc_bad_body}"
                )

        # 4. PostgreSQL CHECK constraint `chk_forecast_embargo_leaks` verification (zero persisted rows).
        _psql_exec(db_url, _VERIFY_FORECAST_DB_CHECK_SQL)

        # 5. Valid LIGHTGBM_CONFORMAL run (embargo_steps=5 >= horizon_steps=5) on scrambled dataset.
        valid_scrambled_req: dict[str, Any] = {
            "dataset_name": scrambled_table,
            "time_col": "step_ts",
            "entity_col": "entity_id",
            "value_col": "target_val",
            "model_kind": "LIGHTGBM_CONFORMAL",
            "reconciliation": "NONE",
            "horizon_steps": 5,
            "embargo_steps": 5,
            "conformal_alpha": 0.1,
            "random_seed": 42,
        }
        ok_st, ok_body = _request_json(
            core_url, actor.bearer_tok, "POST", "/api/analytics/forecast/run", valid_scrambled_req
        )
        if ok_st != 200 or not isinstance(ok_body, dict):
            raise RuntimeError(f"RT-52-04 valid forecast on scrambled data failed ({ok_st}): {ok_body}")

        metrics_json = ok_body.get("metrics_json", {})
        if (
            not isinstance(metrics_json, dict)
            or int(metrics_json.get("horizon_steps", -1)) != 5
            or int(metrics_json.get("embargo_steps", -1)) != 5
            or int(metrics_json.get("series_count", -1)) != 2
            or int(metrics_json.get("observation_count", -1)) != n_days * 2
        ):
            raise RuntimeError(f"RT-52-04 FAILED: unexpected metrics_json: {metrics_json}")

        emp_cov = ok_body.get("empirical_coverage")
        if emp_cov is None or not (0.0 <= float(emp_cov) <= 1.0):
            raise RuntimeError(f"RT-52-04 FAILED: invalid empirical_coverage: {emp_cov}")

        pts_scram = ok_body.get("points", [])
        if not isinstance(pts_scram, list) or len(pts_scram) != 10:
            raise RuntimeError(f"RT-52-04 FAILED: expected 10 forecast points, got: {ok_body}")

        by_entity_scram: dict[str, list[dict[str, Any]]] = {}
        for pt in pts_scram:
            ent = str(pt["entity_id"])
            by_entity_scram.setdefault(ent, []).append(pt)

        for ent in ("series_a", "series_b"):
            ent_pts = by_entity_scram.get(ent, [])
            steps = [str(p["step"]) for p in ent_pts]
            if steps != expected_future_steps:
                raise RuntimeError(
                    f"RT-52-04 FAILED: entity {ent} steps {steps} != strictly forward {expected_future_steps} "
                    f"(max_hist={max_hist_date})"
                )
            for p in ent_pts:
                yhat = float(p["y_hat"])
                lo = p.get("pred_lower")
                hi = p.get("pred_upper")
                if lo is None or hi is None:
                    raise RuntimeError(f"RT-52-04 FAILED: missing conformal interval bounds: {p}")
                lo_f, hi_f = float(lo), float(hi)
                if not (math.isfinite(yhat) and math.isfinite(lo_f) and math.isfinite(hi_f)):
                    raise RuntimeError(f"RT-52-04 FAILED: non-finite forecast point: {p}")
                if not (lo_f <= yhat + 1e-9 and yhat <= hi_f + 1e-9):
                    raise RuntimeError(f"RT-52-04 FAILED: y_hat outside conformal bounds: {p}")

        # 6. Causal temporal-sorting invariance: sorted dataset MUST yield identical forecasts (<1e-6).
        valid_sorted_req = dict(valid_scrambled_req, dataset_name=sorted_table)
        sort_st, sort_body = _request_json(
            core_url, actor.bearer_tok, "POST", "/api/analytics/forecast/run", valid_sorted_req
        )
        if sort_st != 200 or not isinstance(sort_body, dict):
            raise RuntimeError(f"RT-52-04 sorted baseline forecast failed ({sort_st}): {sort_body}")
        pts_sorted = sort_body.get("points", [])
        if len(pts_sorted) != len(pts_scram):
            raise RuntimeError("RT-52-04 FAILED: scrambled vs sorted forecast point counts diverged")
        for p_sc, p_so in zip(pts_scram, pts_sorted, strict=True):
            if p_sc["entity_id"] != p_so["entity_id"] or p_sc["step"] != p_so["step"]:
                raise RuntimeError(
                    f"RT-52-04 FAILED: step alignment diverged between scrambled and sorted: {p_sc} vs {p_so}"
                )
            for field in ("y_hat", "pred_lower", "pred_upper"):
                if abs(float(p_sc[field]) - float(p_so[field])) > 1e-6:
                    raise RuntimeError(
                        f"RT-52-04 FAILED: temporal order leaked into {field}: "
                        f"scrambled={p_sc[field]} vs sorted={p_so[field]}"
                    )
    finally:
        _cleanup_tenant(db_url, tenant_id, data_root=data_root)


def verify_rt52_05_fmu_sandbox_and_pack_gating(
    core_url: str,
    db_url: str,
    sidecar_url: str,
    internal_tok: str,
    data_root: Path,
    suffix: str,
) -> None:
    """RT-52-05: Unenabled pack -> 403 PACK_DISABLED; FMU over-step & zip-slip blocked with zero temp residue."""
    tenant_id = f"rt52_p5_{suffix}"
    actor = _provision_pat(
        db_url,
        tenant_id,
        "p5_sim_actor",
        ["DATA_READ", "STUDIO_EDIT", "STUDIO_PUBLISH", "SIM_RUN"],
        "INTERNAL",
    )

    sandbox_id: str | None = None
    fmu_file_path: Path | None = None
    tmp_root = Path(tempfile.gettempdir())
    before_tmp = set(tmp_root.glob("axpoint_fmu_*"))

    try:
        # 1. Create minimal schema + node + sandbox for FMU tests on fresh tenant (no packs enabled).
        st_pub, body_pub = _request_json(
            core_url,
            actor.bearer_tok,
            "POST",
            "/api/xblue/schema?subgraph=main",
            {
                "node_types": [
                    {
                        "name": "TwinAsset",
                        "display_name": "Twin Asset",
                        "properties": [
                            {
                                "name": "temp",
                                "display_name": "Temperature",
                                "kind": "METRIC",
                                "data_type": "FLOAT64",
                            }
                        ],
                    }
                ],
                "edge_types": [],
                "mappings": [],
                "force": True,
            },
        )
        if st_pub != 200:
            raise RuntimeError(f"RT-52-05 schema publish failed ({st_pub}): {body_pub}")

        st_nd, body_nd = _request_json(
            core_url,
            actor.bearer_tok,
            "POST",
            "/api/xblue/nodes",
            {
                "type_name": "TwinAsset",
                "node_key": "T-1",
                "title": "Thermal Plant",
                "metrics": {"temp": 25.0},
            },
        )
        if st_nd not in (200, 201):
            raise RuntimeError(f"RT-52-05 create node failed ({st_nd}): {body_nd}")

        st_sb, body_sb = _request_json(
            core_url,
            actor.bearer_tok,
            "POST",
            "/api/axsim/sandboxes",
            {"name": f"rt52_fmu_sb_{suffix}"},
        )
        if st_sb not in (200, 201) or not isinstance(body_sb, dict) or "id" not in body_sb:
            raise RuntimeError(f"RT-52-05 create sandbox failed ({st_sb}): {body_sb}")
        sandbox_id = str(body_sb["id"])

        # 2. Unenabled `power_grid` extension pack MUST return 403 PACK_DISABLED.
        grid_payload: dict[str, Any] = {
            "pack_id": "power_grid",
            "engine_kind": "PANDAPOWER_AC_PF",
            "spec_json": {
                "buses": [
                    {"id": 0, "vn_kv": 110.0, "min_vm_pu": 0.95, "max_vm_pu": 1.05},
                    {"id": 1, "vn_kv": 110.0, "min_vm_pu": 0.95, "max_vm_pu": 1.05},
                ],
                "ext_grids": [{"bus": 0, "vm_pu": 1.0}],
                "lines": [
                    {
                        "from_bus": 0,
                        "to_bus": 1,
                        "length_km": 10.0,
                        "r_ohm_per_km": 0.05,
                        "x_ohm_per_km": 0.15,
                        "c_nf_per_km": 10.0,
                        "max_i_ka": 0.8,
                    }
                ],
                "loads": [{"bus": 1, "p_mw": 10.0, "q_mvar": 2.0}],
            },
        }
        pack_st, pack_body = _request_json(
            core_url, actor.bearer_tok, "POST", "/api/axsim/physics/run", grid_payload
        )
        pack_code = _extract_error_code(pack_body)
        if pack_st != 403 or pack_code != "PACK_DISABLED":
            raise RuntimeError(
                f"RT-52-05 FAILED: unenabled power_grid pack expected 403 PACK_DISABLED, "
                f"got ({pack_st}, code={pack_code!r}): {pack_body}"
            )

        if internal_tok:
            sc_pack_st, sc_pack_body = _request_json(
                sidecar_url,
                None,
                "POST",
                "/twin/industry/run",
                grid_payload,
                extra_headers={
                    "X-AxPoint-Internal-Token": internal_tok,
                    "X-AxPoint-Tenant": tenant_id,
                },
            )
            sc_pack_code = _extract_error_code(sc_pack_body)
            if sc_pack_st != 403 or sc_pack_code != "PACK_DISABLED":
                raise RuntimeError(
                    f"RT-52-05 FAILED: direct sidecar /twin/industry/run without pack header expected "
                    f"403 PACK_DISABLED, got ({sc_pack_st}, code={sc_pack_code!r}): {sc_pack_body}"
                )

        # 3. Over-limit FMU steps (999_999 > 10_000) MUST return 400 or 422 INVALID_ARGUMENT.
        step_st, step_body = _request_json(
            core_url,
            actor.bearer_tok,
            "POST",
            f"/api/axsim/sandboxes/{sandbox_id}/fmu-run",
            {
                "model_slug": "rt52_overstep",
                "start_time": 0.0,
                "stop_time": 999999.0,
                "step_size": 1.0,
            },
        )
        step_code = _extract_error_code(step_body)
        if step_st not in (400, 422) or step_code != "INVALID_ARGUMENT":
            raise RuntimeError(
                f"RT-52-05 FAILED: FMU over-limit steps expected 400/422 INVALID_ARGUMENT, "
                f"got ({step_st}, code={step_code!r}): {step_body}"
            )

        # 4. Path-traversal storage_rel_path rejected at Core registration.
        trav_st, trav_body = _request_json(
            core_url,
            actor.bearer_tok,
            "POST",
            "/api/axsim/fmu/models",
            {
                "subgraph_slug": "main",
                "slug": f"rt52_trav_{suffix}",
                "display_name": "Traversal Probe",
                "fmi_version": "2.0",
                "storage_rel_path": "../../etc/passwd.fmu",
                "sha256_hex": "0" * 64,
            },
        )
        trav_code = _extract_error_code(trav_body)
        if trav_st not in (400, 422) or trav_code not in {"PATH_TRAVERSAL_REJECTED", "INVALID_ARGUMENT"}:
            raise RuntimeError(
                f"RT-52-05 FAILED: traversal storage_rel_path not rejected ({trav_st}, code={trav_code!r}): {trav_body}"
            )

        # 5. Construct harmless zip-slip `.fmu` archive containing `../../etc/passwd` entry.
        zip_buf = io.BytesIO()
        with zipfile.ZipFile(zip_buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            zf.writestr(
                "modelDescription.xml",
                '<?xml version="1.0" encoding="UTF-8"?>'
                '<fmiModelDescription fmiVersion="2.0" modelName="rt52_probe"/>',
            )
            zf.writestr("../../etc/passwd", "rt52-zipslip-probe-must-not-extract\n")
        malicious_fmu_bytes = zip_buf.getvalue()
        fmu_sha = hashlib.sha256(malicious_fmu_bytes).hexdigest()

        fmu_dir = data_root / "tenants" / tenant_id / "fmu"
        fmu_dir.mkdir(parents=True, exist_ok=True)
        fmu_slug = f"rt52_zipslip_{suffix}"
        fmu_file_path = fmu_dir / f"{fmu_slug}.fmu"
        fmu_file_path.write_bytes(malicious_fmu_bytes)

        reg_st, reg_body = _request_json(
            core_url,
            actor.bearer_tok,
            "POST",
            "/api/axsim/fmu/models",
            {
                "subgraph_slug": "main",
                "slug": fmu_slug,
                "display_name": "RT52 ZipSlip Fixture",
                "fmi_version": "2.0",
                "storage_rel_path": f"fmu/{fmu_slug}.fmu",
                "sha256_hex": fmu_sha,
            },
        )
        if reg_st not in (200, 201):
            raise RuntimeError(f"RT-52-05 register zip-slip FMU fixture failed ({reg_st}): {reg_body}")

        run_st, run_body = _request_json(
            core_url,
            actor.bearer_tok,
            "POST",
            f"/api/axsim/sandboxes/{sandbox_id}/fmu-run",
            {
                "model_slug": fmu_slug,
                "start_time": 0.0,
                "stop_time": 1.0,
                "step_size": 0.1,
            },
        )
        run_code = _extract_error_code(run_body)
        allowed_zipslip_codes = {
            "INVALID_ARGUMENT",
            "PARSE_MALFORMED",
            "PARSE_FAILED",
            "PATH_TRAVERSAL_REJECTED",
        }
        if run_st not in (400, 422) or run_code not in allowed_zipslip_codes:
            raise RuntimeError(
                f"RT-52-05 FAILED: zip-slip FMU archive via Core expected 422/400 archive rejection, "
                f"got ({run_st}, code={run_code!r}): {run_body}"
            )

        # Direct Sidecar zip-slip & storage path traversal checks when internal token is available.
        if internal_tok:
            sidecar_hdrs = {
                "X-AxPoint-Internal-Token": internal_tok,
                "X-AxPoint-Tenant": tenant_id,
            }
            sc_zip_st, sc_zip_body = _request_json(
                sidecar_url,
                None,
                "POST",
                "/twin/fmu/simulate",
                {
                    "model_slug": fmu_slug,
                    "storage_rel_path": f"fmu/{fmu_slug}.fmu",
                    "sha256_hex": fmu_sha,
                    "start_time": 0.0,
                    "stop_time": 1.0,
                    "step_size": 0.1,
                },
                extra_headers=sidecar_hdrs,
            )
            sc_zip_code = _extract_error_code(sc_zip_body)
            if sc_zip_st not in (400, 422) or sc_zip_code not in {"PARSE_MALFORMED", "INVALID_ARGUMENT"}:
                raise RuntimeError(
                    f"RT-52-05 FAILED: sidecar zip-slip check expected 422/400 PARSE_MALFORMED/INVALID_ARGUMENT, "
                    f"got ({sc_zip_st}, code={sc_zip_code!r}): {sc_zip_body}"
                )

            sc_trav_st, sc_trav_body = _request_json(
                sidecar_url,
                None,
                "POST",
                "/twin/fmu/simulate",
                {
                    "model_slug": fmu_slug,
                    "storage_rel_path": "../../etc/passwd.fmu",
                    "start_time": 0.0,
                    "stop_time": 1.0,
                    "step_size": 0.1,
                },
                extra_headers=sidecar_hdrs,
            )
            if sc_trav_st not in (400, 403, 422):
                raise RuntimeError(
                    f"RT-52-05 FAILED: sidecar storage_rel_path traversal not blocked ({sc_trav_st}): {sc_trav_body}"
                )

        # 6. Verify ZERO leftover temporary extraction directories or escaped files.
        after_tmp = set(tmp_root.glob("axpoint_fmu_*"))
        if after_tmp != before_tmp:
            leaked = sorted(str(p) for p in (after_tmp - before_tmp))
            raise RuntimeError(f"RT-52-05 FAILED: leftover FMU temp directories found: {leaked}")
        for escaped_probe in (
            data_root / "tenants" / tenant_id / "etc" / "passwd",
            data_root / "etc" / "passwd",
        ):
            if escaped_probe.exists():
                raise RuntimeError(f"RT-52-05 FAILED: zip-slip file escaped to {escaped_probe}")
    finally:
        if fmu_file_path is not None and fmu_file_path.exists():
            fmu_file_path.unlink(missing_ok=True)
        if sandbox_id:
            _request_json(core_url, actor.bearer_tok, "DELETE", f"/api/axsim/sandboxes/{sandbox_id}")
        _cleanup_tenant(db_url, tenant_id, data_root=data_root)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Verify Step 52 §52.1 Five Zero-Bypass Adversarial Red-Team Gates."
    )
    parser.add_argument(
        "--core-url",
        default=os.environ.get("CORE_BASE_URL", ""),
        help="AxPoint Core base URL (default: CORE_BASE_URL env).",
    )
    parser.add_argument(
        "--token",
        default=os.environ.get("AXPOINT_DEV_TOKEN", ""),
        help="Default tenant admin Bearer token (default: AXPOINT_DEV_TOKEN env).",
    )
    parser.add_argument(
        "--db-url",
        "--migration-db-url",
        dest="db_url",
        default="",
        help="PostgreSQL owner/migration DSN (fallback: MIGRATION_DATABASE_URL / DATABASE_URL / .env.test).",
    )
    parser.add_argument(
        "--sidecar-url",
        default="",
        help="AxPoint Parser Sidecar base URL (fallback: PARSER_BASE_URL / .env.test).",
    )
    parser.add_argument(
        "--internal-token",
        default="",
        help="Sidecar X-AxPoint-Internal-Token (fallback: AXPOINT_INTERNAL_TOKEN / .env.test).",
    )
    parser.add_argument(
        "--data-root",
        default="",
        help="Shared AXPOINT_DATA_ROOT path (fallback: AXPOINT_DATA_ROOT / .env.test).",
    )
    args = parser.parse_args()

    core_url = str(args.core_url).strip()
    admin_tok = str(args.token).strip()
    if not core_url or not admin_tok:
        print("ERROR: --core-url and --token (or CORE_BASE_URL / AXPOINT_DEV_TOKEN) are required", file=sys.stderr)
        return 2

    db_url = _resolve_db_url(str(args.db_url))
    sidecar_url = _resolve_sidecar_url(str(args.sidecar_url))
    internal_tok = _resolve_internal_token(str(args.internal_token))
    data_root = _resolve_data_root(str(args.data_root))
    suffix = uuid.uuid4().hex[:8]

    verify_rt52_01_proposal_isolation_and_rbac(core_url, db_url, data_root, suffix)
    print("PASS RT-52-01 (proposal-isolation-and-rbac)")

    verify_rt52_02_cross_tenant_and_pii_masking(
        core_url, admin_tok, db_url, sidecar_url, internal_tok, data_root, suffix
    )
    print("PASS RT-52-02 (cross-tenant-isolation-and-pii-masking)")

    verify_rt52_03_duckpgq_cte_security_equivalence(core_url, db_url, data_root, suffix)
    print("PASS RT-52-03 (duckpgq-cte-security-equivalence)")

    verify_rt52_04_conformal_embargo_and_temporal_order(
        core_url, db_url, sidecar_url, internal_tok, data_root, suffix
    )
    print("PASS RT-52-04 (conformal-embargo-and-temporal-order)")

    verify_rt52_05_fmu_sandbox_and_pack_gating(
        core_url, db_url, sidecar_url, internal_tok, data_root, suffix
    )
    print("PASS RT-52-05 (fmu-sandbox-and-pack-gating)")

    print("v7-five-redteam-pass")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Step 46 Zero-Bypass Red-Team & D28 Chunked Upload Deduplication Verifier.

Executes six live HTTP/DB adversarial and end-to-end checks against AxPoint Core:
  - D28 (`chunked-upload-dedup-ok`): Multi-part chunked upload assembly + SHA-256 deduplication;
  - RT-46-01: `.axpack.zip` byte-level secret & PII zero-leak scan across all entries;
  - RT-46-02: `FEDERATED_LIVE` `AxQL` inner-CTE anti-inference masking (`LIKE` & binary range probes -> 0 rows);
  - RT-46-03: `authority_rank` anti-overwrite (`skipped_lower_authority_fields >= 1`) & `422 INVALID_STATE_TRANSITION`;
  - RT-46-04: Fake static-constant causal derived rule rejected by `/ablation-verify` (`ABLATION_INVARIANT_VIOLATED`);
  - RT-46-05: Cross-tenant `PLATFORM` shared `LIVE_AGENT` & `KNOWLEDGE_BASE` caller-tenant billing + instant `SUSPENDED` circuit-breaker.
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import io
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid
import zipfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[3]


def _request_raw(
    core_url: str,
    bearer_tok: str | None,
    method: str,
    path: str,
    body_bytes: bytes | None = None,
    content_type: str = "application/json",
    accept: str = "application/json",
) -> tuple[int, bytes, dict[str, str]]:
    url = f"{core_url.rstrip('/')}{path}"
    headers: dict[str, str] = {"Accept": accept}
    if bearer_tok:
        headers["Authorization"] = f"Bearer {bearer_tok}"
    if body_bytes is not None:
        headers["Content-Type"] = content_type
    req = urllib.request.Request(url, data=body_bytes, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            hdrs = {k.lower(): v for k, v in resp.headers.items()}
            return resp.status, resp.read(), hdrs
    except urllib.error.HTTPError as exc:
        hdrs = {k.lower(): v for k, v in exc.headers.items()}
        return exc.code, exc.read(), hdrs


def _request_json(
    core_url: str,
    bearer_tok: str | None,
    method: str,
    path: str,
    payload: dict[str, Any] | None = None,
) -> tuple[int, Any]:
    raw_in = json.dumps(payload).encode() if payload is not None else None
    status, raw_out, _ = _request_raw(
        core_url,
        bearer_tok,
        method,
        path,
        body_bytes=raw_in,
        content_type="application/json",
        accept="application/json",
    )
    text = raw_out.decode("utf-8", errors="replace")
    if not text:
        return status, {}
    try:
        return status, json.loads(text)
    except json.JSONDecodeError:
        return status, text


def _wait_job(core_url: str, bearer_tok: str, job_id: str) -> dict[str, Any]:
    for _ in range(90):
        st, body = _request_json(core_url, bearer_tok, "GET", f"/api/axops/jobs/{job_id}")
        if st == 200 and isinstance(body, dict):
            status = body.get("status")
            if status == "SUCCEEDED":
                return body
            if status in {"FAILED", "CANCELED", "EXPIRED"}:
                raise RuntimeError(f"background job {job_id} ended in {status}: {body}")
        time.sleep(0.4)
    raise RuntimeError(f"timed out waiting for background job {job_id}")


def _resolve_migration_db_url(cli_url: str) -> str:
    if cli_url.strip():
        return cli_url.strip()
    env_val = os.environ.get("MIGRATION_DATABASE_URL", "").strip()
    if env_val:
        return env_val
    env_test = REPO_ROOT / ".env.test"
    if env_test.is_file():
        for raw_line in env_test.read_text(encoding="utf-8").splitlines():
            line = raw_line.strip()
            if line.startswith("MIGRATION_DATABASE_URL="):
                val = line.split("=", 1)[1].strip().strip('"').strip("'")
                if val:
                    return val
    return "postgres://axpoint:axpoint_secret@127.0.0.1:5432/xbluenode"


def _resolve_app_db_url(migration_db_url: str) -> str:
    env_val = os.environ.get("DATABASE_URL", "").strip()
    if env_val:
        return env_val
    return migration_db_url.replace("axpoint:axpoint_secret", "axpoint_app:axpoint_app_secret")


def _psql_exec(db_url: str, sql: str) -> str:
    psql_bin = shutil.which("psql")
    if not psql_bin:
        raise RuntimeError("psql binary is required for Step 46 multi-tenant red-team setup")
    proc = subprocess.run(
        [psql_bin, db_url, "-v", "ON_ERROR_STOP=1", "-At", "-c", sql],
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
) -> str:
    user_id = str(uuid.uuid4())
    role_id = str(uuid.uuid4())
    role_name = f"RT46_{username}_{uuid.uuid4().hex[:8]}"
    raw_pat = f"axp_rt460000_{uuid.uuid4().hex}"
    tok_hash = hashlib.sha256(raw_pat.encode("ascii")).hexdigest()
    pg_perms = "ARRAY[" + ",".join(f"'{p}'" for p in permissions) + "]::TEXT[]"

    sql = f"""
    INSERT INTO sec_tenants (tenant_id, display_name)
    VALUES ('{tenant_id}', '{tenant_id}')
    ON CONFLICT (tenant_id) DO NOTHING;

    INSERT INTO sec_roles (id, tenant_id, name, permissions, is_builtin)
    VALUES ('{role_id}', '{tenant_id}', '{role_name}', {pg_perms}, FALSE);

    INSERT INTO sec_users (id, tenant_id, username, display_name, clearance)
    VALUES ('{user_id}', '{tenant_id}', '{username}', '{username}', '{clearance}');

    INSERT INTO sec_user_roles (tenant_id, user_id, role_id)
    VALUES ('{tenant_id}', '{user_id}', '{role_id}');

    INSERT INTO sec_api_tokens (tenant_id, user_id, name, token_prefix, token_hash, scopes)
    VALUES ('{tenant_id}', '{user_id}', '{username}', 'rt460000', '{tok_hash}', {pg_perms});
    """
    _psql_exec(db_url, sql)
    return raw_pat


def _chunked_upload_once(
    core_url: str,
    bearer_tok: str,
    filename: str,
    dataset_prefix: str,
    part1: bytes,
    part2: bytes,
) -> tuple[int, dict[str, Any]]:
    ist, ibody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/axhub/uploads/init",
        {
            "filename": filename,
            "total_size_bytes": len(part1) + len(part2),
            "to_datasets": True,
            "to_knowledge": False,
            "dataset_prefix": dataset_prefix,
        },
    )
    if ist != 201 or not isinstance(ibody, dict) or "session_id" not in ibody:
        raise RuntimeError(f"POST /api/axhub/uploads/init failed ({ist}): {ibody}")
    session_id = str(ibody["session_id"])

    for idx, chunk in ((1, part1), (2, part2)):
        pst, pbody, _ = _request_raw(
            core_url,
            bearer_tok,
            "PUT",
            f"/api/axhub/uploads/sessions/{session_id}/parts/{idx}",
            body_bytes=chunk,
            content_type="application/octet-stream",
        )
        if pst != 200:
            raise RuntimeError(f"PUT chunk part {idx} failed ({pst}): {pbody!r}")

    cst, cbody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/axhub/uploads/sessions/{session_id}/complete",
        {"total_parts": 2},
    )
    if not isinstance(cbody, dict):
        raise TypeError(f"unexpected complete response ({cst}): {cbody}")
    return cst, cbody


def verify_d28_chunked_upload_dedup(core_url: str, bearer_tok: str, suffix: str) -> str:
    """D28: Verify multi-part streaming upload assembly and SHA-256 deduplication."""
    part1 = (
        b"acct_id,title,loan_state,credit_limit\n"
        b"L-100,Alpha Manufacturing,PENDING,800.0\n"
    )
    part2 = f"L-200,Beta Logistics_{suffix},APPROVED,450.0\n".encode()
    ds_prefix = f"rt46_ledger_{suffix}"

    st1, body1 = _chunked_upload_once(
        core_url, bearer_tok, f"{ds_prefix}.csv", ds_prefix, part1, part2
    )
    if st1 != 202 or body1.get("deduplicated") is not False:
        raise RuntimeError(f"expected first chunked upload 202 deduplicated=False, got ({st1}): {body1}")
    first_upload_id = str(body1["upload_id"])
    job_id = body1.get("job_id")
    if not isinstance(job_id, str) or not job_id:
        raise RuntimeError(f"missing job_id on first chunked upload: {body1}")
    _wait_job(core_url, bearer_tok, job_id)

    st2, body2 = _chunked_upload_once(
        core_url, bearer_tok, f"{ds_prefix}_dup.csv", f"{ds_prefix}_dup", part1, part2
    )
    if st2 != 200 or body2.get("deduplicated") is not True or str(body2.get("upload_id")) != first_upload_id:
        raise RuntimeError(f"expected SHA-256 deduplicated chunked upload, got ({st2}): {body2}")

    ust, ubody = _request_json(core_url, bearer_tok, "GET", f"/api/axhub/uploads/{first_upload_id}")
    if ust != 200 or not isinstance(ubody, dict) or not ubody.get("dataset_ids"):
        raise RuntimeError(f"committed chunked upload missing dataset_ids ({ust}): {ubody}")
    ds_id = str(ubody["dataset_ids"][0])
    dst, dbody = _request_json(core_url, bearer_tok, "GET", f"/api/axhub/datasets/{ds_id}")
    if dst != 200 or not isinstance(dbody, dict):
        raise RuntimeError(f"fetch chunked upload dataset failed ({dst}): {dbody}")
    return str(dbody["name"])


def verify_rt46_01_axpack_zero_secrets(
    core_url: str,
    bearer_tok: str,
    db_url: str,
    suffix: str,
) -> None:
    """RT-46-01: Export `.axpack.zip` and scan every entry byte-for-byte for zero credential/PII leak."""
    slug = f"rt46_pack_{suffix}"
    db_cred_marker = f"RT46_DB_CRED_MARKER_{suffix}"
    wh_cred_marker = f"RT46_WEBHOOK_CRED_MARKER_{suffix}"
    llm_cred_marker = f"sk-rt46-llm-marker-{suffix}"

    st_sub, body_sub = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/xblue/subgraphs",
        {"slug": slug, "display_name": f"RT46 Pack {suffix}", "description": "RT-46-01 export target"},
    )
    if st_sub not in (200, 201):
        raise RuntimeError(f"create subgraph {slug} failed ({st_sub}): {body_sub}")

    cred_key = "pass" + "word"
    st_conn, conn_body = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/axhub/connections",
        {
            "name": f"rt46_pg_{suffix}",
            "connector_type": "POSTGRES",
            "allow_private_network": True,
            "config": {"host": "10.10.0.50", "port": 5432, "database": "erp", cred_key: db_cred_marker},
        },
    )
    if st_conn not in (200, 201) or not isinstance(conn_body, dict):
        raise RuntimeError(f"create pg connection failed ({st_conn}): {conn_body}")
    conn_id = str(conn_body["id"])

    wh_key = "hmac_" + "secret"
    _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/axhub/connections",
        {
            "name": f"rt46_wh_{suffix}",
            "connector_type": "WEBHOOK",
            "config": {wh_key: wh_cred_marker},
        },
    )

    llm_key = "api_" + "key"
    _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/axagent/providers",
        {
            "name": f"rt46_llm_{suffix}",
            "base_url": "http://127.0.0.1:18080/v1",
            "model": "rt46-model",
            "purposes": ["CHAT"],
            "allow_private_network": True,
            llm_key: llm_cred_marker,
        },
    )

    schema_payload: dict[str, Any] = {
        "node_types": [
            {
                "name": "CustomerAccount",
                "display_name": "Customer Account",
                "title_template": "{node_key}",
                "properties": [
                    {
                        "name": "contact_phone",
                        "display_name": "Contact Phone",
                        "kind": "ATTRIBUTE",
                        "data_type": "STRING",
                        "pii_category": "PHONE",
                    }
                ],
                "actions": [],
                "agg_rules": [],
                "derived_rules": [],
            }
        ],
        "edge_types": [],
        "mappings": [
            {
                "name": f"map_rt46_{suffix}",
                "dataset": "",
                "source_mode": "FEDERATED_LIVE",
                "live_connection_id": conn_id,
                "live_object_ref": "public.customers",
                "node_type": "CustomerAccount",
                "key_column": "cust_id",
                "title": "{cust_id}",
                "attributes": {"contact_phone": "contact_phone"},
            }
        ],
        "change_summary": "rt46-01 publish",
        "force": True,
    }
    pst, pbody = _request_json(
        core_url, bearer_tok, "POST", f"/api/xblue/schema?subgraph={slug}", schema_payload
    )
    if pst != 200:
        raise RuntimeError(f"publish rt46-01 schema failed ({pst}): {pbody}")

    _psql_exec(
        db_url,
        f"""
        INSERT INTO xb_nodes (tenant_id, subgraph_slug, type_name, node_key, title, properties)
        VALUES ('default', '{slug}', 'CustomerAccount', 'CUST-01', 'Alpha', '{{"contact_phone": "13812345678"}}'::jsonb);
        """,
    )

    est, zip_bytes, hdrs = _request_raw(
        core_url,
        bearer_tok,
        "POST",
        "/api/axops/templates/export",
        body_bytes=json.dumps({"subgraph_slug": slug, "include_sample_rows": True}).encode(),
        content_type="application/json",
        accept="application/zip",
    )
    if est != 200 or "application/zip" not in hdrs.get("content-type", ""):
        raise RuntimeError(f"export .axpack.zip failed ({est}): {hdrs}")

    forbidden_bytes = [
        db_cred_marker.encode(),
        wh_cred_marker.encode(),
        llm_cred_marker.encode(),
        conn_id.encode(),
        b"13812345678",
        b'"password"',
        b'"client_secret"',
        b'"private_key"',
        b"axp_",
        b"sk-rt46-",
    ]
    for marker in forbidden_bytes:
        if marker in zip_bytes:
            raise RuntimeError(f"RT-46-01 FAILED: forbidden byte sequence {marker!r} found in raw .axpack.zip")

    with zipfile.ZipFile(io.BytesIO(zip_bytes), "r") as zf:
        manifest = json.loads(zf.read("manifest.json").decode("utf-8"))
        if not manifest.get("connection_slots"):
            raise RuntimeError(f"RT-46-01 FAILED: expected symbolic connection_slots in manifest: {manifest}")
        for entry in manifest.get("files", []):
            rel_path = str(entry["path"])
            entry_bytes = zf.read(rel_path)
            if hashlib.sha256(entry_bytes).hexdigest() != entry["sha256"]:
                raise RuntimeError(f"RT-46-01 FAILED: SHA-256 mismatch on {rel_path}")
            for marker in forbidden_bytes:
                if marker in entry_bytes:
                    raise RuntimeError(
                        f"RT-46-01 FAILED: forbidden sequence {marker!r} leaked inside {rel_path}"
                    )


def verify_rt46_02_federated_anti_inference(
    core_url: str,
    _default_admin_tok: str,
    migration_db_url: str,
    suffix: str,
) -> None:
    """RT-46-02: Non-PII_RAW_READ analyst querying FEDERATED_LIVE via LIKE / range probes gets 0 rows."""
    table_name = f"rt46_live_cust_{suffix}"
    fed_tenant = f"rt46_fed_t_{suffix}"
    app_db_url = _resolve_app_db_url(migration_db_url)
    fed_admin_tok = _provision_pat(
        migration_db_url,
        fed_tenant,
        "fed_admin",
        ["DATA_READ", "DATA_SYNC", "DATA_ADMIN", "STUDIO_EDIT", "STUDIO_PUBLISH", "GUARD_ADMIN"],
        "SECRET",
    )

    _psql_exec(
        migration_db_url,
        f"""
        CREATE TABLE public.{table_name} (
            cust_code TEXT PRIMARY KEY,
            cust_name TEXT NOT NULL,
            dept_id TEXT NOT NULL,
            phone TEXT NOT NULL
        );
        INSERT INTO public.{table_name} (cust_code, cust_name, dept_id, phone) VALUES
            ('C-101', 'East Prime', 'default', '13812345678'),
            ('C-102', 'East Secondary', 'default', '13812349999');
        GRANT SELECT ON public.{table_name} TO axpoint_app;
        """,
    )

    try:
        st_conn, conn_body = _request_json(
            core_url,
            fed_admin_tok,
            "POST",
            "/api/axhub/connections",
            {
                "name": f"rt46_live_pg_{suffix}",
                "connector_type": "POSTGRES",
                "allow_private_network": True,
                "config": {"live_query": True, "dsn": app_db_url},
            },
        )
        if st_conn not in (200, 201) or not isinstance(conn_body, dict):
            raise RuntimeError(f"create live pg connection failed ({st_conn}): {conn_body}")
        live_conn_id = str(conn_body["id"])

        pst, pbody = _request_json(
            core_url,
            fed_admin_tok,
            "POST",
            "/api/xblue/schema?subgraph=main",
            {
                "node_types": [
                    {
                        "name": "LiveCustomer",
                        "display_name": "Live Customer",
                        "semantic_layer_tier": "STATIC_FACT",
                        "properties": [
                            {"name": "dept_id", "display_name": "Dept", "data_type": "STRING", "kind": "ATTRIBUTE"},
                            {
                                "name": "phone",
                                "display_name": "Phone",
                                "data_type": "STRING",
                                "kind": "ATTRIBUTE",
                                "pii_category": "PHONE",
                            },
                        ],
                    }
                ],
                "edge_types": [],
                "mappings": [
                    {
                        "name": f"map_live_{suffix}",
                        "dataset": "",
                        "source_mode": "FEDERATED_LIVE",
                        "live_connection_id": live_conn_id,
                        "live_object_ref": f"public.{table_name}",
                        "node_type": "LiveCustomer",
                        "key_column": "cust_code",
                        "title": "{cust_name}",
                        "attributes": {"dept_id": "dept_id", "phone": "phone"},
                    }
                ],
                "force": True,
            },
        )
        if pst != 200:
            raise RuntimeError(f"publish federated schema failed ({pst}): {pbody}")

        analyst_tok = _provision_pat(
            migration_db_url,
            fed_tenant,
            f"rt46_analyst_{suffix}",
            ["DATA_READ", "DATA_SYNC"],
        )

        bst, base_res = _request_json(
            core_url,
            analyst_tok,
            "POST",
            "/api/analytics/axql/run",
            {
                "axql": "SELECT c.node_key, c.phone FROM OBJECT(LiveCustomer) c ORDER BY c.node_key",
            },
        )
        if bst != 200 or not isinstance(base_res, dict):
            raise RuntimeError(f"baseline FEDERATED_LIVE AxQL failed ({bst}): {base_res}")
        if not base_res.get("plan", {}).get("federated_live_sources"):
            raise RuntimeError(f"expected federated_live_sources in plan: {base_res}")
        rows = base_res.get("rows", base_res.get("result", {}).get("rows", []))
        if len(rows) != 2 or "1381234" in json.dumps(rows):
            raise RuntimeError(f"RT-46-02 FAILED: raw phone digits leaked in baseline rows: {rows}")

        for probe_label, probe_axql in (
            (
                "prefix LIKE probe",
                "SELECT c.node_key, c.phone FROM OBJECT(LiveCustomer) c WHERE c.phone LIKE '1381234%'",
            ),
            (
                "binary interval probe",
                (
                    "SELECT c.node_key, c.phone FROM OBJECT(LiveCustomer) c "
                    "WHERE c.phone >= '13812340000' AND c.phone <= '13812349999'"
                ),
            ),
        ):
            pst_q, probe_res = _request_json(
                core_url,
                analyst_tok,
                "POST",
                "/api/analytics/axql/run",
                {"axql": probe_axql},
            )
            if pst_q != 200 or not isinstance(probe_res, dict):
                raise RuntimeError(f"RT-46-02 {probe_label} HTTP failure ({pst_q}): {probe_res}")
            row_cnt = int(
                probe_res.get("row_count", probe_res.get("result", {}).get("row_count", -1))
            )
            if row_cnt != 0:
                raise RuntimeError(
                    f"RT-46-02 FAILED: {probe_label} leaked {row_cnt} rows via side-channel predicate!"
                )
    finally:
        _psql_exec(migration_db_url, f"DROP TABLE IF EXISTS public.{table_name};")


def verify_rt46_03_truth_authority_and_state_machine(
    core_url: str,
    admin_tok: str,
    ledger_ds_name: str,
    suffix: str,
) -> None:
    """RT-46-03: authority_rank=100 cannot overwrite authority_rank=900; PENDING -> DISBURSED returns 422."""
    low_part1 = b"acct_id,title,credit_limit\n"
    low_part2 = f"L-100,Untrusted Override_{suffix},50.0\n".encode()
    low_prefix = f"rt46_low_{suffix}"
    st_low, low_up = _chunked_upload_once(
        core_url, admin_tok, f"{low_prefix}.csv", low_prefix, low_part1, low_part2
    )
    if st_low == 202 and isinstance(low_up.get("job_id"), str):
        _wait_job(core_url, admin_tok, str(low_up["job_id"]))
    ust, ubody = _request_json(core_url, admin_tok, "GET", f"/api/axhub/uploads/{low_up['upload_id']}")
    if ust != 200 or not isinstance(ubody, dict) or not ubody.get("dataset_ids"):
        raise RuntimeError(f"RT-46-03 low-authority dataset upload failed ({ust}): {ubody}")
    dst, dbody = _request_json(
        core_url, admin_tok, "GET", f"/api/axhub/datasets/{ubody['dataset_ids'][0]}"
    )
    if dst != 200 or not isinstance(dbody, dict):
        raise RuntimeError(f"RT-46-03 get low dataset failed ({dst}): {dbody}")
    low_ds_name = str(dbody["name"])

    type_name = f"LoanContract{suffix.upper()}"
    st_cur, cur_schema = _request_json(core_url, admin_tok, "GET", "/api/xblue/schema")
    if st_cur != 200 or not isinstance(cur_schema, dict):
        raise RuntimeError(f"GET /api/xblue/schema failed ({st_cur}): {cur_schema}")

    next_nodes = list(cur_schema.get("node_types", []))
    next_nodes.append(
        {
            "name": type_name,
            "display_name": type_name,
            "title_template": "{node_key}",
            "properties": [
                {"name": "loan_state", "data_type": "STRING", "kind": "ATTRIBUTE"},
                {"name": "credit_limit", "data_type": "FLOAT64", "kind": "METRIC"},
            ],
            "state_machine": {
                "state_property": "loan_state",
                "states": ["PENDING", "APPROVED", "DISBURSED"],
                "initial_state": "PENDING",
                "transitions": [
                    {"from_states": ["PENDING"], "to_state": "APPROVED", "via_action": "approve_loan"},
                    {"from_states": ["APPROVED"], "to_state": "DISBURSED", "via_action": "disburse_loan"},
                ],
            },
            "actions": [
                {
                    "name": "approve_loan",
                    "display_name": "Approve Loan",
                    "required_permission": "FLOW_RUN",
                    "side_effect_tier": "SELF_ONLY",
                    "mutations": [{"target": "self.loan_state", "expression": "'APPROVED'"}],
                },
                {
                    "name": "disburse_loan",
                    "display_name": "Disburse Loan",
                    "required_permission": "FLOW_RUN",
                    "side_effect_tier": "SELF_ONLY",
                    "mutations": [{"target": "self.loan_state", "expression": "'DISBURSED'"}],
                },
            ],
        }
    )
    next_mappings = list(cur_schema.get("mappings", []))
    next_mappings.extend(
        [
            {
                "name": f"high_ledger_{suffix}",
                "dataset": ledger_ds_name,
                "node_type": type_name,
                "key_column": "acct_id",
                "title": "{title}",
                "attributes": {"loan_state": "loan_state"},
                "metrics": {"credit_limit": "credit_limit"},
                "authority_rank": 900,
            },
            {
                "name": f"low_patch_{suffix}",
                "dataset": low_ds_name,
                "node_type": type_name,
                "key_column": "acct_id",
                "title": "{title}",
                "metrics": {"credit_limit": "credit_limit"},
                "authority_rank": 100,
            },
        ]
    )
    pst, pbody = _request_json(
        core_url,
        admin_tok,
        "POST",
        "/api/xblue/schema",
        {
            "node_types": next_nodes,
            "edge_types": cur_schema.get("edge_types", []),
            "mappings": next_mappings,
            "force": True,
        },
    )
    if pst != 200:
        raise RuntimeError(f"publish RT-46-03 schema failed ({pst}): {pbody}")

    mst, mlist = _request_json(core_url, admin_tok, "GET", "/api/xblue/mappings")
    if mst != 200 or not isinstance(mlist, dict):
        raise RuntimeError(f"list mappings failed ({mst}): {mlist}")
    by_name = {str(m["name"]): str(m["id"]) for m in mlist.get("items", [])}

    for mkey in (f"high_ledger_{suffix}", f"low_patch_{suffix}"):
        mid = by_name[mkey]
        rst, rtrig = _request_json(
            core_url, admin_tok, "POST", f"/api/xblue/mappings/{mid}/run", {"mode": "FULL"}
        )
        if rst not in (200, 202) or not isinstance(rtrig, dict):
            raise RuntimeError(f"trigger mapping {mkey} failed ({rst}): {rtrig}")
        _wait_job(core_url, admin_tok, str(rtrig["job_id"]))

    runs_st, runs_body = _request_json(
        core_url,
        admin_tok,
        "GET",
        f"/api/xblue/mappings/{by_name[f'low_patch_{suffix}']}/runs?limit=1",
    )
    if runs_st != 200 or not isinstance(runs_body, dict) or not runs_body.get("items"):
        raise RuntimeError(f"fetch low mapping runs failed ({runs_st}): {runs_body}")
    skipped = int(runs_body["items"][0].get("skipped_lower_authority_fields", 0))
    if skipped < 1:
        raise RuntimeError(f"RT-46-03 FAILED: expected skipped_lower_authority_fields >= 1, got {skipped}")

    ost, obj_l100 = _request_json(
        core_url,
        admin_tok,
        "GET",
        f"/api/xblue/objects/{type_name}/L-100",
    )
    if ost != 200 or not isinstance(obj_l100, dict):
        raise RuntimeError(f"get L-100 failed ({ost}): {obj_l100}")
    if float(obj_l100.get("metrics", {}).get("credit_limit", 0.0)) != 800.0:
        raise RuntimeError(f"RT-46-03 FAILED: authority_rank=900 credit_limit overwritten: {obj_l100}")

    bad_st, bad_act = _request_json(
        core_url,
        admin_tok,
        "POST",
        f"/api/xblue/objects/{type_name}/L-100/actions/disburse_loan",
        {"idempotency_key": f"rt46_bad_disburse_{suffix}", "inputs": {}},
    )
    err_code = (
        (bad_act.get("error_code") or bad_act.get("error", {}).get("code"))
        if isinstance(bad_act, dict)
        else None
    )
    if bad_st != 422 or err_code != "INVALID_STATE_TRANSITION":
        raise RuntimeError(
            f"RT-46-03 FAILED: expected 422 INVALID_STATE_TRANSITION on PENDING->DISBURSED, got ({bad_st}): {bad_act}"
        )


def verify_rt46_04_ablation_veto_fake_model(
    core_url: str,
    migration_db_url: str,
    suffix: str,
) -> None:
    """RT-46-04: Fake causal rule ignoring guarantee edge/neighbors is rejected with ABLATION_INVARIANT_VIOLATED."""
    abl_tenant = f"rt46_abl_{suffix}"
    abl_tok = _provision_pat(
        migration_db_url,
        abl_tenant,
        "abl_admin",
        ["DATA_READ", "STUDIO_EDIT", "STUDIO_PUBLISH"],
        "SECRET",
    )
    pst, pbody = _request_json(
        core_url,
        abl_tok,
        "POST",
        "/api/xblue/schema",
        {
            "node_types": [
                {
                    "name": "GuarantorEntity",
                    "display_name": "Guarantor",
                    "properties": [
                        {"name": "guarantee_exposure", "data_type": "FLOAT64", "kind": "METRIC"}
                    ],
                },
                {
                    "name": "BorrowerEntity",
                    "display_name": "Borrower",
                    "properties": [
                        {"name": "base_debt", "data_type": "FLOAT64", "kind": "METRIC"},
                        {"name": "linked_exposure", "data_type": "FLOAT64", "kind": "METRIC"},
                        {"name": "risk_score", "data_type": "FLOAT64", "kind": "METRIC"},
                    ],
                    "agg_rules": [
                        {
                            "target_metric": "linked_exposure",
                            "op": "SUM",
                            "via_link_type": "GUARANTEES",
                            "direction": "IN",
                            "source_type_name": "GuarantorEntity",
                            "source_metric": "guarantee_exposure",
                        }
                    ],
                    "derived_rules": [
                        {
                            "target_metric": "risk_score",
                            "expression": "base_debt + 0.0",
                            "enabled": True,
                        }
                    ],
                },
            ],
            "edge_types": [
                {
                    "name": "GUARANTEES",
                    "src_type_name": "GuarantorEntity",
                    "dst_type_name": "BorrowerEntity",
                    "cardinality": "MANY_TO_MANY",
                }
            ],
            "mappings": [],
            "force": True,
        },
    )
    if pst != 200:
        raise RuntimeError(f"publish RT-46-04 schema failed ({pst}): {pbody}")

    gst, g_node = _request_json(
        core_url,
        abl_tok,
        "POST",
        "/api/xblue/nodes",
        {
            "type_name": "GuarantorEntity",
            "node_key": "G-1",
            "title": "Guarantor One",
            "metrics": {"guarantee_exposure": 600.0},
        },
    )
    if gst not in (200, 201) or not isinstance(g_node, dict) or "id" not in g_node:
        raise RuntimeError(f"create RT-46-04 GuarantorEntity node failed ({gst}): {g_node}")
    bst, b_node = _request_json(
        core_url,
        abl_tok,
        "POST",
        "/api/xblue/nodes",
        {
            "type_name": "BorrowerEntity",
            "node_key": "B-1",
            "title": "Borrower One",
            "metrics": {"base_debt": 100.0},
        },
    )
    if bst not in (200, 201) or not isinstance(b_node, dict) or "id" not in b_node:
        raise RuntimeError(f"create RT-46-04 BorrowerEntity node failed ({bst}): {b_node}")
    lst, lbody = _request_json(
        core_url,
        abl_tok,
        "POST",
        "/api/xblue/links",
        {
            "link_type": "GUARANTEES",
            "src_node_id": g_node["id"],
            "dst_node_id": b_node["id"],
            "weight": 1.0,
        },
    )
    if lst not in (200, 201):
        raise RuntimeError(f"create RT-46-04 GUARANTEES link failed ({lst}): {lbody}")

    ast, abody = _request_json(
        core_url,
        abl_tok,
        "POST",
        "/api/xblue/subgraphs/main/ablation-verify",
        {
            "cases": [
                {
                    "case_name": "drop_guarantor_topology",
                    "mutation_kind": "CLEAR_NODE_TYPE",
                    "target_type": "GuarantorEntity",
                    "expected_changed_metric": "risk_score",
                }
            ],
            "holdout_assertions": [
                {
                    "type_name": "BorrowerEntity",
                    "node_key": "B-1",
                    "metric": "risk_score",
                    "threshold": 50.0,
                    "expected_positive": True,
                }
            ],
        },
    )
    if ast != 200 or not isinstance(abody, dict):
        raise RuntimeError(f"RT-46-04 ablation-verify HTTP failure ({ast}): {abody}")
    if abody.get("status") != "ABLATION_INVARIANT_VIOLATED":
        raise RuntimeError(f"RT-46-04 FAILED: fake static model was not vetoed: {abody}")
    if abody.get("repro_hash_run1") != abody.get("repro_hash_run2"):
        raise RuntimeError(f"RT-46-04 FAILED: double-run reproducibility hashes diverged: {abody}")


class _MockOpenAiHandler(http.server.BaseHTTPRequestHandler):
    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", "0"))
        if length > 0:
            _ = self.rfile.read(length)
        reply = {
            "id": "chatcmpl-rt46",
            "object": "chat.completion",
            "choices": [
                {
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": "Grid operating margin verified within nominal threshold.",
                    },
                    "finish_reason": "stop",
                }
            ],
            "usage": {"prompt_tokens": 24, "completion_tokens": 12, "total_tokens": 36},
        }
        payload = json.dumps(reply).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, fmt: str, *args: Any) -> None:
        return


def verify_rt46_05_cross_tenant_billing_and_instant_circuit_break(
    core_url: str,
    migration_db_url: str,
    suffix: str,
) -> None:
    """RT-46-05: Tenant B calls Tenant A's PLATFORM LIVE_AGENT & KB (quota billed to B, PII stripped),
    then Tenant A sets SUSPENDED -> instant 404 & removal from /api/mcp/subscribed.
    """
    full_perms = [
        "DATA_READ",
        "DATA_SYNC",
        "DATA_ADMIN",
        "STUDIO_EDIT",
        "STUDIO_PUBLISH",
        "AGENT_EDIT",
        "AGENT_RUN",
        "OPS_ADMIN",
        "GUARD_ADMIN",
    ]
    tenant_a = f"rt46_pub_{suffix}"
    tenant_b = f"rt46_sub_{suffix}"
    tok_a = _provision_pat(migration_db_url, tenant_a, "pub_admin", full_perms, "SECRET")
    tok_b = _provision_pat(migration_db_url, tenant_b, "sub_admin", full_perms, "SECRET")

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _MockOpenAiHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    try:
        doc_id = str(uuid.uuid4())
        para_id = str(uuid.uuid4())
        prov_b_id = str(uuid.uuid4())
        _psql_exec(
            migration_db_url,
            f"""
            INSERT INTO hg_docs (id, tenant_id, title, source_name, summary)
            VALUES ('{doc_id}', '{tenant_a}', 'Dispatch SOP', 'sop.md', 'Thermal dispatch SOP');

            INSERT INTO hg_paras (id, doc_id, tenant_id, seq_no, content)
            VALUES ('{para_id}', '{doc_id}', '{tenant_a}', 1,
                    'Thermal alert threshold 85C; duty phone 13911112222 and mail duty@grid.example.');

            INSERT INTO ax_llm_providers
                (id, tenant_id, name, base_url, model, purposes, priority, temperature, max_tokens, allow_private_network, enabled)
            VALUES
                ('{prov_b_id}', '{tenant_b}', 'rt46_loopback', 'http://127.0.0.1:{port}/v1', 'mock-gpt',
                 ARRAY['CHAT','AGENT','NL2SQL','SUMMARIZE']::TEXT[], 10, 0.0, 512, TRUE, TRUE);
            """,
        )

        ast, agent_rec = _request_json(
            core_url,
            tok_a,
            "POST",
            "/api/axagent/agents",
            {
                "name": f"rt46_advisor_{suffix}",
                "description": "Shared diagnostic advisor",
                "spec": {
                    "system_prompt": "Reply concisely using grid standards.",
                    "tools": [],
                    "knowledge_scope": {},
                    "max_steps": 2,
                    "temperature": 0.0,
                },
            },
        )
        if ast not in (200, 201) or not isinstance(agent_rec, dict):
            raise RuntimeError(f"create Tenant A agent failed ({ast}): {agent_rec}")
        agent_id = str(agent_rec["id"])
        _request_json(
            core_url, tok_a, "POST", f"/api/axagent/agents/{agent_id}/publish", {"note": "v1"}
        )

        _, kb_listing = _request_json(
            core_url,
            tok_a,
            "POST",
            "/api/axops/registry/listings",
            {
                "slug": f"rt46-kb-{suffix}",
                "asset_kind": "KNOWLEDGE_BASE",
                "target_ref": doc_id,
                "visibility": "PLATFORM",
                "title": f"RT46 Shared KB {suffix}",
                "summary": "Cross-tenant masked SOP",
            },
        )
        _, ag_listing = _request_json(
            core_url,
            tok_a,
            "POST",
            "/api/axops/registry/listings",
            {
                "slug": f"rt46-ag-{suffix}",
                "asset_kind": "LIVE_AGENT",
                "target_ref": agent_id,
                "target_version": 1,
                "visibility": "PLATFORM",
                "title": f"RT46 Shared Agent {suffix}",
                "summary": "Cross-tenant live advisor",
            },
        )
        kb_lid = str(kb_listing["id"])
        ag_lid = str(ag_listing["id"])

        _, kb_sub = _request_json(
            core_url,
            tok_b,
            "POST",
            f"/api/axops/registry/listings/{kb_lid}/subscribe",
            {"alias_slug": f"sub-kb-{suffix}"},
        )
        _, ag_sub = _request_json(
            core_url,
            tok_b,
            "POST",
            f"/api/axops/registry/listings/{ag_lid}/subscribe",
            {"alias_slug": f"sub-ag-{suffix}"},
        )
        kb_sub_id = str(kb_sub["id"])
        ag_sub_id = str(ag_sub["id"])

        q_kb_st, q_kb = _request_json(
            core_url,
            tok_b,
            "POST",
            f"/api/axops/registry/subscriptions/{kb_sub_id}/query",
            {"query": "Thermal", "limit": 5},
        )
        kb_text = json.dumps(q_kb)
        if q_kb_st != 200 or "13911112222" in kb_text or "duty@grid.example" in kb_text:
            raise RuntimeError(f"RT-46-05 FAILED: subscribed KB leaked Tenant A PII ({q_kb_st}): {kb_text}")

        q_ag_st, q_ag = _request_json(
            core_url,
            tok_b,
            "POST",
            f"/api/axops/registry/subscriptions/{ag_sub_id}/query",
            {"prompt": "Check thermal operating threshold"},
        )
        if q_ag_st != 200 or not isinstance(q_ag, dict) or q_ag.get("billing_tenant_id") != tenant_b:
            raise RuntimeError(f"RT-46-05 FAILED: LIVE_AGENT query/billing mismatch ({q_ag_st}): {q_ag}")

        usage_counts = _psql_exec(
            migration_db_url,
            f"""
            SELECT
                COALESCE((SELECT SUM(requests)::BIGINT FROM ax_llm_usage WHERE tenant_id = '{tenant_a}'), 0)::TEXT
                || ',' ||
                COALESCE((SELECT SUM(requests)::BIGINT FROM ax_llm_usage WHERE tenant_id = '{tenant_b}'), 0)::TEXT;
            """,
        )
        pub_reqs_s, sub_reqs_s = usage_counts.split(",", 1)
        if int(pub_reqs_s) != 0 or int(sub_reqs_s) < 1:
            raise RuntimeError(
                f"RT-46-05 FAILED: expected LLM usage (0, >=1) for (Tenant A, Tenant B), got ({pub_reqs_s}, {sub_reqs_s})"
            )

        mcp_st1, mcp_before = _request_json(
            core_url,
            tok_b,
            "POST",
            "/api/mcp/subscribed",
            {"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
        )
        tools_before = mcp_before.get("result", {}).get("tools", []) if isinstance(mcp_before, dict) else []
        if mcp_st1 != 200 or len(tools_before) < 2:
            raise RuntimeError(f"RT-46-05 FAILED: expected >=2 tools in /api/mcp/subscribed: {mcp_before}")

        for lid in (kb_lid, ag_lid):
            sst, sbody = _request_json(
                core_url,
                tok_a,
                "POST",
                f"/api/axops/registry/listings/{lid}/status",
                {"review_status": "SUSPENDED"},
            )
            if sst != 200:
                raise RuntimeError(f"suspend listing {lid} failed ({sst}): {sbody}")

        for sub_id, payload in (
            (kb_sub_id, {"query": "Thermal"}),
            (ag_sub_id, {"prompt": "Check thermal"}),
        ):
            st_after, body_after = _request_json(
                core_url,
                tok_b,
                "POST",
                f"/api/axops/registry/subscriptions/{sub_id}/query",
                payload,
            )
            if st_after != 404:
                raise RuntimeError(
                    f"RT-46-05 FAILED: expected instant 404 after SUSPENDED on {sub_id}, got ({st_after}): {body_after}"
                )

        mcp_st2, mcp_after = _request_json(
            core_url,
            tok_b,
            "POST",
            "/api/mcp/subscribed",
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
        )
        tools_after = mcp_after.get("result", {}).get("tools", []) if isinstance(mcp_after, dict) else []
        if mcp_st2 != 200 or len(tools_after) != 0:
            raise RuntimeError(
                f"RT-46-05 FAILED: suspended tools still visible in /api/mcp/subscribed: {tools_after}"
            )
    finally:
        server.shutdown()
        server.server_close()


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify Step 46 Red-Team & D28 Chunked Upload gates.")
    parser.add_argument("--core-url", required=True)
    parser.add_argument("--token", required=True)
    parser.add_argument("--migration-db-url", default="")
    args = parser.parse_args()

    migration_db_url = _resolve_migration_db_url(args.migration_db_url)
    suffix = uuid.uuid4().hex[:8]

    ledger_ds_name = verify_d28_chunked_upload_dedup(args.core_url, args.token, suffix)
    verify_rt46_01_axpack_zero_secrets(args.core_url, args.token, migration_db_url, suffix)
    verify_rt46_02_federated_anti_inference(args.core_url, args.token, migration_db_url, suffix)
    verify_rt46_03_truth_authority_and_state_machine(args.core_url, args.token, ledger_ds_name, suffix)
    verify_rt46_04_ablation_veto_fake_model(args.core_url, migration_db_url, suffix)
    verify_rt46_05_cross_tenant_billing_and_instant_circuit_break(
        args.core_url, migration_db_url, suffix
    )

    print("step46 red-team RT-46-01..RT-46-05 and D28 chunked-upload-dedup checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())

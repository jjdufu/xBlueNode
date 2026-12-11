#!/usr/bin/env python3
"""Step 43 live verification helper for StateMachineSpec guards, authority_rank
truth arbitration, ActionSpec.trigger_flow_slug sync compensation, bitemporal
as_of time-travel sandboxes, 3-stage partial merge, and ablation 4-grid verification.
"""
from __future__ import annotations

import argparse
import json
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from typing import Any


def _request(
    core_url: str,
    auth_bearer: str,
    method: str,
    path: str,
    payload: dict[str, Any] | None = None,
) -> tuple[int, Any]:
    url = f"{core_url.rstrip('/')}{path}"
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    headers = {
        "Authorization": f"Bearer {auth_bearer}",
        "Accept": "application/json",
    }
    if data is not None:
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, (json.loads(raw) if raw else {})
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8")
        parsed: Any = raw
        try:
            parsed = json.loads(raw) if raw else {}
        except json.JSONDecodeError:
            pass
        return exc.code, parsed


def _upload_csv_dataset(
    core_url: str,
    auth_bearer: str,
    dataset_name: str,
    csv_text: str,
) -> str:
    boundary = f"----AxPointStep43Gate{uuid.uuid4().hex}"
    parts: list[bytes] = [
        (
            f"--{boundary}\r\n"
            f'Content-Disposition: form-data; name="to_datasets"\r\n\r\ntrue\r\n'
            f"--{boundary}\r\n"
            f'Content-Disposition: form-data; name="to_knowledge"\r\n\r\nfalse\r\n'
            f"--{boundary}\r\n"
            f'Content-Disposition: form-data; name="dataset_prefix"\r\n\r\n'
            f"{dataset_name}\r\n"
        ).encode(),
        (
            f"--{boundary}\r\n"
            f'Content-Disposition: form-data; name="file"; filename="accounts.csv"\r\n'
            f"Content-Type: text/csv\r\n\r\n"
            f"{csv_text}\r\n"
        ).encode(),
        f"--{boundary}--\r\n".encode(),
    ]
    req = urllib.request.Request(
        f"{core_url.rstrip('/')}/api/axhub/uploads",
        data=b"".join(parts),
        headers={
            "Authorization": f"Bearer {auth_bearer}",
            "Accept": "application/json",
            "Content-Type": f"multipart/form-data; boundary={boundary}",
        },
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        uploaded = json.loads(resp.read().decode("utf-8"))
    upload_id = str(uploaded["upload_id"])
    job_id = uploaded.get("job_id")
    if job_id:
        for _ in range(60):
            st, jb = _request(core_url, auth_bearer, "GET", f"/api/axops/jobs/{job_id}")
            if st == 200 and jb.get("status") == "SUCCEEDED":
                break
            if st == 200 and jb.get("status") in {"FAILED", "CANCELED", "EXPIRED"}:
                raise RuntimeError(f"upload job failed: {jb}")
            time.sleep(0.5)
    ust, ubody = _request(core_url, auth_bearer, "GET", f"/api/axhub/uploads/{upload_id}")
    if ust != 200 or not ubody.get("dataset_ids"):
        raise RuntimeError(f"upload dataset missing ({ust}): {ubody}")
    ds_id = str(ubody["dataset_ids"][0])
    dst, dbody = _request(core_url, auth_bearer, "GET", f"/api/axhub/datasets/{ds_id}")
    if dst != 200:
        raise RuntimeError(f"get dataset failed ({dst}): {dbody}")
    return str(dbody["name"])


def _wait_mapping_run(core_url: str, auth_bearer: str, mapping_id: str) -> dict[str, Any]:
    trig_st, trig = _request(
        core_url,
        auth_bearer,
        "POST",
        f"/api/xblue/mappings/{mapping_id}/run",
        {"mode": "FULL"},
    )
    if trig_st not in (200, 202):
        raise RuntimeError(f"trigger mapping run failed ({trig_st}): {trig}")
    job_id = trig["job_id"]
    for _ in range(90):
        jst, jb = _request(core_url, auth_bearer, "GET", f"/api/axops/jobs/{job_id}")
        if jst == 200 and jb.get("status") == "SUCCEEDED":
            break
        if jst == 200 and jb.get("status") in {"FAILED", "CANCELED", "EXPIRED"}:
            raise RuntimeError(f"mapping job failed: {jb}")
        time.sleep(0.5)
    rst, rbody = _request(
        core_url, auth_bearer, "GET", f"/api/xblue/mappings/{mapping_id}/runs?limit=1"
    )
    if rst != 200 or not rbody.get("items"):
        raise RuntimeError(f"list mapping runs failed ({rst}): {rbody}")
    return dict(rbody["items"][0])


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify Step 43 runtime & ablation gates.")
    parser.add_argument("--core-url", required=True)
    parser.add_argument("--token", required=True)
    args = parser.parse_args()

    suffix = uuid.uuid4().hex[:8]
    type_name = f"Step43Acct{suffix.upper()}"
    flow_slug = f"step43-sync-{suffix}"

    erp_ds = _upload_csv_dataset(
        args.core_url,
        args.token,
        f"s43_erp_{suffix}",
        "acct_id,title,lifecycle_state,kyc_tier,credit_limit\n"
        "A-100,Alpha Corp,OPEN,AAA,500.0\n"
        "A-200,Beta Corp,APPROVED,AA,300.0\n",
    )
    crm_ds = _upload_csv_dataset(
        args.core_url,
        args.token,
        f"s43_crm_{suffix}",
        "acct_id,title,kyc_tier,credit_limit,crm_note\n"
        "A-100,Alpha CRM Override,CCC,50.0,vip_lead\n",
    )

    st_cur, cur_schema = _request(args.core_url, args.token, "GET", "/api/xblue/schema")
    if st_cur != 200:
        raise RuntimeError(f"GET /api/xblue/schema failed ({st_cur}): {cur_schema}")

    node_types = list(cur_schema.get("node_types", []))
    mappings = list(cur_schema.get("mappings", []))
    node_types.append(
        {
            "name": type_name,
            "display_name": type_name,
            "title_template": "{node_key}",
            "properties": [
                {"name": "lifecycle_state", "data_type": "STRING", "kind": "ATTRIBUTE"},
                {"name": "kyc_tier", "data_type": "STRING", "kind": "ATTRIBUTE"},
                {"name": "crm_note", "data_type": "STRING", "kind": "ATTRIBUTE"},
                {"name": "credit_limit", "data_type": "FLOAT64", "kind": "METRIC"},
                {"name": "exposure_score", "data_type": "FLOAT64", "kind": "METRIC"},
                {"name": "unused_bonus", "data_type": "FLOAT64", "kind": "METRIC"},
            ],
            "derived_rules": [
                {
                    "target_metric": "exposure_score",
                    "expression": "credit_limit * 0.5",
                    "enabled": True,
                },
                {
                    "target_metric": "unused_bonus",
                    "expression": "credit_limit * 0.1",
                    "enabled": True,
                },
            ],
            "state_machine": {
                "state_property": "lifecycle_state",
                "states": ["OPEN", "APPROVED", "FROZEN"],
                "initial_state": "OPEN",
                "sim_protected_states": ["FROZEN"],
                "transitions": [
                    {"from_states": ["OPEN"], "to_state": "APPROVED", "via_action": "approve"},
                    {"from_states": ["APPROVED"], "to_state": "FROZEN", "via_action": "freeze"},
                ],
            },
            "authoritative_mappings": {"kyc_tier": f"erp_map_{suffix}"},
            "actions": [
                {
                    "name": "approve",
                    "display_name": "Approve",
                    "required_permission": "FLOW_RUN",
                    "side_effect_tier": "EXTERNAL_EFFECT",
                    "trigger_flow_slug": flow_slug,
                    "mutations": [{"target": "self.lifecycle_state", "expression": "'APPROVED'"}],
                },
                {
                    "name": "freeze",
                    "display_name": "Freeze",
                    "required_permission": "FLOW_RUN",
                    "side_effect_tier": "SELF_ONLY",
                    "mutations": [{"target": "self.lifecycle_state", "expression": "'FROZEN'"}],
                },
            ],
        }
    )
    mappings.extend(
        [
            {
                "name": f"erp_map_{suffix}",
                "dataset": erp_ds,
                "node_type": type_name,
                "key_column": "acct_id",
                "title": "{title}",
                "attributes": {"lifecycle_state": "lifecycle_state", "kyc_tier": "kyc_tier"},
                "metrics": {"credit_limit": "credit_limit"},
                "authority_rank": 900,
            },
            {
                "name": f"crm_map_{suffix}",
                "dataset": crm_ds,
                "node_type": type_name,
                "key_column": "acct_id",
                "title": "{title}",
                "attributes": {"kyc_tier": "kyc_tier", "crm_note": "crm_note"},
                "metrics": {"credit_limit": "credit_limit"},
                "authority_rank": 150,
            },
        ]
    )

    schema_doc = {
        "node_types": node_types,
        "edge_types": cur_schema.get("edge_types", []),
        "mappings": mappings,
    }
    dst, draft = _request(
        args.core_url,
        args.token,
        "POST",
        "/api/xblue/drafts",
        {"title": f"step43_{suffix}", "schema_doc": schema_doc},
    )
    if dst not in (200, 201):
        raise RuntimeError(f"create draft failed ({dst}): {draft}")
    pst, pub = _request(
        args.core_url,
        args.token,
        "POST",
        f"/api/xblue/drafts/{draft['id']}/publish",
        {"change_summary": "step43 gate schema", "force": True},
    )
    if pst != 200:
        raise RuntimeError(f"publish draft failed ({pst}): {pub}")

    mst, mlist = _request(args.core_url, args.token, "GET", "/api/xblue/mappings")
    if mst != 200:
        raise RuntimeError(f"list mappings failed ({mst}): {mlist}")
    by_mname = {m["name"]: m["id"] for m in mlist.get("items", mlist if isinstance(mlist, list) else [])}

    _wait_mapping_run(args.core_url, args.token, by_mname[f"erp_map_{suffix}"])
    crm_run = _wait_mapping_run(args.core_url, args.token, by_mname[f"crm_map_{suffix}"])
    if int(crm_run.get("skipped_lower_authority_fields", 0)) < 2:
        raise RuntimeError(f"expected skipped_lower_authority_fields >= 2, got {crm_run}")

    ost, obj_a = _request(
        args.core_url, args.token, "GET", f"/api/xblue/objects/{type_name}/A-100"
    )
    if ost != 200:
        raise RuntimeError(f"get A-100 failed ({ost}): {obj_a}")
    if obj_a["metrics"].get("credit_limit") != 500.0 or obj_a["attributes"].get("kyc_tier") != "AAA":
        raise RuntimeError(f"authority_rank anti-overwrite violated: {obj_a}")

    time.sleep(0.05)
    t_before_approve = time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(time.time() + 0.001))
    # Capture exact server-side timestamp via current UTC
    from datetime import datetime, timezone

    t_before_approve = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    time.sleep(0.05)

    # 1. Illegal state transition OPEN -> FROZEN via freeze must fail 422 INVALID_STATE_TRANSITION
    bad_st, bad_body = _request(
        args.core_url,
        args.token,
        "POST",
        f"/api/xblue/objects/{type_name}/A-100/actions/freeze",
        {"idempotency_key": f"bad_freeze_{suffix}", "inputs": {}},
    )
    bad_code = bad_body.get("error_code") or bad_body.get("error", {}).get("code")
    if bad_st != 422 or bad_code != "INVALID_STATE_TRANSITION":
        raise RuntimeError(f"expected 422 INVALID_STATE_TRANSITION, got ({bad_st}): {bad_body}")

    # 2. Valid transition OPEN -> APPROVED triggers missing flow -> EXT_SYNC_FAILED -> deploy -> retry-sync -> SYNCED
    ok_st, ok_body = _request(
        args.core_url,
        args.token,
        "POST",
        f"/api/xblue/objects/{type_name}/A-100/actions/approve",
        {"idempotency_key": f"ok_approve_{suffix}", "inputs": {}},
    )
    if ok_st != 200:
        raise RuntimeError(f"approve action failed ({ok_st}): {ok_body}")
    action_log_id = int(ok_body["action_log_id"])

    ext_failed = False
    for _ in range(30):
        ast, alist = _request(args.core_url, args.token, "GET", "/api/axflow/actions?limit=20")
        if ast == 200:
            found = next((x for x in alist.get("items", []) if x["id"] == action_log_id), None)
            if found and found.get("sync_status") == "EXT_SYNC_FAILED":
                ext_failed = True
                break
        time.sleep(0.3)
    if not ext_failed:
        # Trigger sync processing directly if outbox poll hasn't ticked yet
        rst, rbody = _request(
            args.core_url, args.token, "POST", f"/api/axflow/actions/{action_log_id}/retry-sync"
        )
        if rst != 200 or rbody.get("sync_status") != "EXT_SYNC_FAILED":
            raise RuntimeError(f"expected EXT_SYNC_FAILED before deploy, got ({rst}): {rbody}")

    fst, flow_def = _request(
        args.core_url,
        args.token,
        "POST",
        "/api/axflow/flows",
        {
            "name": flow_slug,
            "slug": flow_slug,
            "nodes": [
                {
                    "id": "sync_agg",
                    "kind": "AGG_TRIGGER",
                    "label": "Sync Agg",
                    "config": {},
                }
            ],
            "edges": [],
        },
    )
    if fst not in (200, 201):
        raise RuntimeError(f"create sync flow failed ({fst}): {flow_def}")
    vst, ver = _request(
        args.core_url,
        args.token,
        "POST",
        f"/api/axflow/flows/{flow_def['id']}/versions",
        {"note": "v1"},
    )
    if vst not in (200, 201):
        raise RuntimeError(f"publish sync flow failed ({vst}): {ver}")
    dpst, dep = _request(
        args.core_url,
        args.token,
        "POST",
        f"/api/axflow/flows/{flow_def['id']}/deploy",
        {"environment": "PROD", "version": ver["version"]},
    )
    if dpst != 200:
        raise RuntimeError(f"deploy sync flow failed ({dpst}): {dep}")

    rst, retried = _request(
        args.core_url, args.token, "POST", f"/api/axflow/actions/{action_log_id}/retry-sync"
    )
    if rst != 200 or not retried.get("sync_flow_run_id"):
        raise RuntimeError(f"expected sync_flow_run_id after retry-sync, got ({rst}): {retried}")

    reached_synced = retried.get("sync_status") == "SYNCED"
    for _ in range(40):
        if reached_synced:
            break
        time.sleep(0.2)
        ast2, alist2 = _request(args.core_url, args.token, "GET", "/api/axflow/actions?limit=20")
        if ast2 == 200:
            found2 = next((x for x in alist2.get("items", []) if x["id"] == action_log_id), None)
            if found2 and found2.get("sync_status") == "SYNCED":
                reached_synced = True
                break
    if not reached_synced:
        raise RuntimeError(f"action_log {action_log_id} did not reach SYNCED after retry-sync")

    # 3. Bitemporal as_of query & sandbox clone
    q_ts = urllib.parse.quote(t_before_approve)
    hst, hist_objs = _request(
        args.core_url, args.token, "GET", f"/api/xblue/objects/{type_name}?as_of={q_ts}"
    )
    if hst != 200:
        raise RuntimeError(f"historical objects query failed ({hst}): {hist_objs}")
    hist_a100 = next((i for i in hist_objs.get("items", []) if i["node_key"] == "A-100"), None)
    if not hist_a100 or hist_a100["attributes"].get("lifecycle_state") != "OPEN":
        raise RuntimeError(f"expected historical A-100 state OPEN at {t_before_approve}, got {hist_a100}")

    sbst, sb_hist = _request(
        args.core_url,
        args.token,
        "POST",
        "/api/axsim/sandboxes",
        {"name": f"hist_sb_{suffix}", "scope": {"type_names": [type_name]}, "as_of": t_before_approve},
    )
    if sbst not in (200, 201) or not sb_hist.get("base_schema_hash"):
        raise RuntimeError(f"create historical sandbox failed ({sbst}): {sb_hist}")

    # 4. Freeze A-200, then verify 409 SEMANTIC_STATE_CONFLICT & Partial Merge of A-100
    frz_st, frz_body = _request(
        args.core_url,
        args.token,
        "POST",
        f"/api/xblue/objects/{type_name}/A-200/actions/freeze",
        {"idempotency_key": f"freeze_a200_{suffix}", "inputs": {}},
    )
    if frz_st != 200:
        raise RuntimeError(f"freeze A-200 failed ({frz_st}): {frz_body}")
    a200_id = str(frz_body["node"]["id"])
    a100_id = str(obj_a["id"])

    lsb_st, live_sb = _request(
        args.core_url,
        args.token,
        "POST",
        "/api/axsim/sandboxes",
        {"name": f"live_sb_{suffix}", "scope": {"type_names": [type_name]}},
    )
    if lsb_st not in (200, 201):
        raise RuntimeError(f"create live sandbox failed ({lsb_st}): {live_sb}")
    sc_st, sc = _request(
        args.core_url,
        args.token,
        "POST",
        f"/api/axsim/sandboxes/{live_sb['id']}/scenarios",
        {
            "name": "rebalance",
            "actions": [
                {"target_node_id": a100_id, "metric_key": "credit_limit", "mode": "ABSOLUTE", "value": 850.0},
                {"target_node_id": a200_id, "metric_key": "credit_limit", "mode": "ABSOLUTE", "value": 950.0},
            ],
        },
    )
    if sc_st not in (200, 201, 202):
        raise RuntimeError(f"create scenario failed ({sc_st}): {sc}")

    cf_st, cf_dec = _request(
        args.core_url,
        args.token,
        "POST",
        f"/api/axsim/scenarios/{sc['id']}/decisions",
        {"title": "full_merge_blocked"},
    )
    cf_code = cf_dec.get("error_code") or cf_dec.get("error", {}).get("code")
    if cf_st != 409 or cf_code != "SEMANTIC_STATE_CONFLICT":
        raise RuntimeError(f"expected 409 SEMANTIC_STATE_CONFLICT on FROZEN node, got ({cf_st}): {cf_dec}")

    pm_st, pm_dec = _request(
        args.core_url,
        args.token,
        "POST",
        f"/api/axsim/scenarios/{sc['id']}/decisions",
        {
            "title": "partial_merge_a100",
            "selected_node_ids": [a100_id],
            "selected_metrics": ["credit_limit"],
        },
    )
    if pm_st not in (200, 201) or len(pm_dec.get("changes", [])) != 1:
        raise RuntimeError(f"partial merge decision creation failed ({pm_st}): {pm_dec}")

    # 5. Ablation verify: 4-grid holdout + byte-identical double-run + ABLATION_INVARIANT_VIOLATED on dead rule
    ab_st, ab_violated = _request(
        args.core_url,
        args.token,
        "POST",
        "/api/xblue/subgraphs/main/ablation-verify",
        {
            "cases": [
                {
                    "case_name": "active_exposure_rule",
                    "mutation_kind": "DROP_RULE",
                    "target_type": type_name,
                    "target_member": "exposure_score",
                    "expected_changed_metric": "exposure_score",
                },
                {
                    "case_name": "unused_dead_rule",
                    "mutation_kind": "DROP_RULE",
                    "target_type": type_name,
                    "target_member": "unused_bonus",
                    "expected_changed_metric": "exposure_score",
                },
            ],
            "holdout_assertions": [
                {"type_name": type_name, "node_key": "A-100", "metric": "exposure_score", "threshold": 200.0, "expected_positive": True},
                {"type_name": type_name, "node_key": "A-200", "metric": "exposure_score", "threshold": 100.0, "expected_positive": False},
                {"type_name": type_name, "node_key": "A-200", "metric": "exposure_score", "threshold": 900.0, "expected_positive": True},
                {"type_name": type_name, "node_key": "MISSING", "metric": "exposure_score", "threshold": 100.0, "expected_positive": True},
            ],
        },
    )
    if ab_st != 200:
        raise RuntimeError(f"ablation-verify failed ({ab_st}): {ab_violated}")
    if ab_violated.get("status") != "ABLATION_INVARIANT_VIOLATED":
        raise RuntimeError(f"expected ABLATION_INVARIANT_VIOLATED, got {ab_violated}")
    if ab_violated.get("repro_hash_run1") != ab_violated.get("repro_hash_run2"):
        raise RuntimeError(f"repro hashes diverged: {ab_violated}")
    if (
        ab_violated.get("true_positives"),
        ab_violated.get("false_positives"),
        ab_violated.get("false_negatives"),
        ab_violated.get("abstentions"),
    ) != (1, 1, 1, 1):
        raise RuntimeError(f"expected 4-grid (1, 1, 1, 1), got {ab_violated}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())

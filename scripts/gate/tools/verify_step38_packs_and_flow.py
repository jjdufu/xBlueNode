#!/usr/bin/env python3
"""Step 38 live verification helper for AxOps extension pack governance,
AxFlow TABULAR_SCORE + PANEL_REPLAY operators, and AxSim panel replay routes.
"""

from __future__ import annotations

import argparse
import json
import sys
import time
import urllib.error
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


def _upload_csv_dataset(core_url: str, auth_bearer: str, dataset_name: str) -> str:
    boundary = f"----AxPointStep38Gate{uuid.uuid4().hex}"
    csv_text = (
        "step_key,entity_key,group_key,rank_score,entry_price,mark_price,regime_code,entry_blocked,exit_blocked\n"
        "2026-03-01,UNIT-01,NORTH,0.94,10.0,10.6,REGIME_STEADY,false,false\n"
        "2026-03-01,UNIT-02,SOUTH,0.83,20.0,20.4,REGIME_STEADY,false,false\n"
        "2026-03-02,UNIT-01,NORTH,0.96,10.6,11.5,REGIME_STEADY,false,false\n"
        "2026-03-02,UNIT-02,SOUTH,0.79,20.4,21.1,REGIME_STEADY,false,false\n"
    )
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
            f'Content-Disposition: form-data; name="file"; filename="panel.csv"\r\n'
            f"Content-Type: text/csv\r\n\r\n"
            f"{csv_text}\r\n"
        ).encode(),
        f"--{boundary}--\r\n".encode(),
    ]
    body = b"".join(parts)
    req = urllib.request.Request(
        f"{core_url.rstrip('/')}/api/axhub/uploads",
        data=body,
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
            j_status, j_body = _request(core_url, auth_bearer, "GET", f"/api/axops/jobs/{job_id}")
            if j_status == 200 and j_body.get("status") == "SUCCEEDED":
                break
            if j_status == 200 and j_body.get("status") in {"FAILED", "CANCELED", "EXPIRED"}:
                raise RuntimeError(f"upload job failed: {j_body}")
            time.sleep(0.5)
    u_status, u_body = _request(core_url, auth_bearer, "GET", f"/api/axhub/uploads/{upload_id}")
    if u_status != 200:
        raise RuntimeError(f"GET /api/axhub/uploads/{upload_id} failed ({u_status}): {u_body}")
    dataset_ids = u_body.get("dataset_ids") or []
    if not dataset_ids:
        raise RuntimeError(f"upload committed no dataset_ids: {u_body}")
    return str(dataset_ids[0])


def verify_operators_and_dag(core_url: str, auth_bearer: str) -> None:
    status, body = _request(core_url, auth_bearer, "GET", "/api/axflow/operators")
    if status != 200:
        raise RuntimeError(f"GET /api/axflow/operators failed ({status}): {body}")
    kinds = {item.get("kind") for item in body.get("items", [])}
    for required in ("TABULAR_SCORE", "PANEL_REPLAY"):
        if required not in kinds:
            raise RuntimeError(f"missing operator {required} in /api/axflow/operators: {kinds}")

    dag_payload = {
        "nodes": [
            {
                "id": "score_step",
                "kind": "TABULAR_SCORE",
                "label": "Score Panel",
                "pos": {"x": 100.0, "y": 120.0},
                "config": {
                    "model_key": "dispatch_ranker",
                    "input_dataset": "grid_panel_features",
                    "output_dataset": "grid_scored_units",
                },
            },
            {
                "id": "replay_step",
                "kind": "PANEL_REPLAY",
                "label": "Replay Slots",
                "pos": {"x": 360.0, "y": 120.0},
                "config": {
                    "replay_name": "Daily Slot Replay",
                    "spec": {
                        "panel_dataset": "grid_scored_units",
                        "slot_count": 4,
                        "rebalance_interval_steps": 1,
                    },
                },
            },
        ],
        "edges": [
            {
                "from": "score_step",
                "to": "replay_step",
                "when": "scored_rows > 0",
            }
        ],
        "trigger_cfg": {"type": "MANUAL"},
    }
    v_status, v_body = _request(core_url, auth_bearer, "POST", "/api/axflow/flows/validate", dag_payload)
    if v_status == 200 and not v_body.get("valid", False):
        raise RuntimeError(f"DAG validation rejected TABULAR_SCORE -> PANEL_REPLAY: {v_body}")


def verify_packs_endpoint(core_url: str, auth_bearer: str) -> None:
    status, body = _request(core_url, auth_bearer, "GET", "/api/axops/packs")
    if status != 200 or not isinstance(body.get("items"), list):
        raise RuntimeError(f"GET /api/axops/packs failed ({status}): {body}")

    nf_status, nf_body = _request(
        core_url,
        auth_bearer,
        "PUT",
        "/api/axops/packs/nonexistent_step38_pack/state",
        {"enabled": True},
    )
    if nf_status != 404:
        raise RuntimeError(f"expected 404 on unknown extension pack, got {nf_status}: {nf_body}")

    items: list[dict[str, Any]] = body["items"]
    for pack in items:
        if pack.get("updated_at") is None and pack.get("enabled") is not False:
            raise RuntimeError(f"unconfigured extension pack must default to enabled=False: {pack}")


def verify_replays_lifecycle(core_url: str, auth_bearer: str) -> None:
    short = uuid.uuid4().hex[:8]
    ds_name = f"step38_panel_{short}"
    ds_id = _upload_csv_dataset(core_url, auth_bearer, ds_name)
    try:
        status, ds_detail = _request(core_url, auth_bearer, "GET", f"/api/axhub/datasets/{ds_id}")
        if status != 200:
            raise RuntimeError(f"GET dataset failed ({status}): {ds_detail}")
        actual_name = str(ds_detail["name"])

        c_status, created = _request(
            core_url,
            auth_bearer,
            "POST",
            "/api/axsim/replays",
            {
                "name": f"Step38 Gate Replay {short}",
                "subgraph_slug": "main",
                "spec": {
                    "panel_dataset": actual_name,
                    "slot_count": 2,
                    "rebalance_interval_steps": 1,
                    "tenure_steps": 2,
                    "initial_budget": 10000.0,
                    "unit_quantum": 10.0,
                },
            },
        )
        if c_status != 201 or created.get("status") != "SUCCEEDED":
            raise RuntimeError(f"POST /api/axsim/replays failed ({c_status}): {created}")
        replay_id = str(created["id"])

        l_status, listed = _request(core_url, auth_bearer, "GET", "/api/axsim/replays")
        if l_status != 200 or not any(r.get("id") == replay_id for r in listed.get("items", [])):
            raise RuntimeError(f"created replay missing from list ({l_status}): {listed}")

        s_status, series = _request(core_url, auth_bearer, "GET", f"/api/axsim/replays/{replay_id}/series")
        if s_status != 200 or len(series.get("series", [])) < 2:
            raise RuntimeError(f"GET replay series failed ({s_status}): {series}")

        d_status, deleted = _request(core_url, auth_bearer, "DELETE", f"/api/axsim/replays/{replay_id}")
        if d_status != 200 or not deleted.get("deleted"):
            raise RuntimeError(f"DELETE replay failed ({d_status}): {deleted}")
    finally:
        _request(core_url, auth_bearer, "DELETE", f"/api/axhub/datasets/{ds_id}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify Step 38 packs, operators, and replays")
    parser.add_argument("--core-url", required=True)
    parser.add_argument("--token", dest="auth_bearer", required=True)
    args = parser.parse_args()

    verify_operators_and_dag(args.core_url, args.auth_bearer)
    verify_packs_endpoint(args.core_url, args.auth_bearer)
    verify_replays_lifecycle(args.core_url, args.auth_bearer)
    print("ok  verify_step38_packs_and_flow")
    return 0


if __name__ == "__main__":
    sys.exit(main())

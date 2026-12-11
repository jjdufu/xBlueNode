#!/usr/bin/env python3
"""Step 44 live gate verifier for .axpack.zip secret-stripped export/import,
Controlled Capability Registry & instant SUSPENDED circuit-breaking,
zero-dependency TypeScript/Python typed SDK compilation (tsc --strict & mypy --strict),
MCP OAuth 2.0 S256 PKCE token exchange, and xBlueView incremental Copilot snapshot rollback.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import io
import json
import py_compile
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.parse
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
    raw_in = json.dumps(payload).encode("utf-8") if payload is not None else None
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


def _setup_test_subgraph(core_url: str, bearer_tok: str, slug: str) -> None:
    st, body = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/xblue/subgraphs",
        {
            "slug": slug,
            "display_name": f"Step44 Gate {slug}",
            "description": "Step 44 automated gate subgraph",
        },
    )
    if st not in (200, 201):
        raise RuntimeError(f"POST /api/xblue/subgraphs failed ({st}): {body}")

    schema_payload: dict[str, Any] = {
        "node_types": [
            {
                "name": "TurbineUnit",
                "display_name": "Turbine Unit",
                "description": "Dispatchable wind turbine unit",
                "icon": "wind",
                "color": "#0284c7",
                "title_template": "{prop.dispatch_state}",
                "properties": [
                    {
                        "name": "dispatch_state",
                        "display_name": "Dispatch State",
                        "kind": "ATTRIBUTE",
                        "data_type": "STRING",
                        "required": True,
                        "pii_category": "NONE",
                        "allowed_values": ["STANDBY", "DISPATCHED"],
                    },
                    {
                        "name": "active_load_mw",
                        "display_name": "Active Load MW",
                        "kind": "METRIC",
                        "data_type": "FLOAT64",
                        "unit": "MW",
                        "required": False,
                        "pii_category": "NONE",
                    },
                ],
                "actions": [
                    {
                        "name": "dispatch_setpoint",
                        "display_name": "Dispatch Setpoint",
                        "description": "Adjust active MW dispatch target",
                        "parameters": [
                            {
                                "name": "target_mw",
                                "display_name": "Target MW",
                                "description": "Setpoint target in MW",
                                "data_type": "FLOAT64",
                                "required": True,
                            },
                            {
                                "name": "reason_note",
                                "display_name": "Reason Note",
                                "description": "Dispatch reason",
                                "data_type": "STRING",
                                "required": False,
                            },
                        ],
                        "mutations": [],
                        "require_approval": False,
                        "required_permission": "FLOW_RUN",
                    }
                ],
                "agg_rules": [],
                "derived_rules": [],
                "sync_to_knowledge": False,
                "pos_x": 120.0,
                "pos_y": 140.0,
            },
            {
                "name": "SubstationBay",
                "display_name": "Substation Bay",
                "description": "Regional grid substation bay",
                "icon": "zap",
                "color": "#0f766e",
                "title_template": "{node_key}",
                "properties": [],
                "actions": [],
                "agg_rules": [],
                "derived_rules": [],
                "sync_to_knowledge": False,
                "pos_x": 360.0,
                "pos_y": 140.0,
            },
        ],
        "edge_types": [
            {
                "name": "FEEDS_BAY",
                "src_type_name": "TurbineUnit",
                "dst_type_name": "SubstationBay",
                "properties": [],
            }
        ],
        "mappings": [],
        "change_summary": "step44 gate schema publish",
        "force": True,
    }
    pst, pbody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/xblue/schema?subgraph={slug}",
        schema_payload,
    )
    if pst != 200:
        raise RuntimeError(f"POST /api/xblue/schema?subgraph={slug} failed ({pst}): {pbody}")


def verify_axpack_export_and_import(core_url: str, bearer_tok: str, src_slug: str, suffix: str) -> None:
    payload = json.dumps(
        {"subgraph_slug": src_slug, "include_sample_rows": True}
    ).encode("utf-8")
    st, zip_bytes, hdrs = _request_raw(
        core_url,
        bearer_tok,
        "POST",
        "/api/axops/templates/export",
        body_bytes=payload,
        content_type="application/json",
        accept="application/zip",
    )
    if st != 200:
        raise RuntimeError(f"POST /api/axops/templates/export failed ({st}): {zip_bytes!r}")
    if "application/zip" not in hdrs.get("content-type", ""):
        raise RuntimeError(f"unexpected export content-type: {hdrs}")

    forbidden_markers = (b'"password"', b'"client_secret"', b'"private_key"', b"axp_", b"Bearer ")
    for marker in forbidden_markers:
        if marker in zip_bytes:
            raise RuntimeError(f"secret marker {marker!r} leaked inside .axpack.zip bytes")
    if re.search(rb"\bsk-[A-Za-z0-9_-]{12,}", zip_bytes):
        raise RuntimeError("OpenAI-style sk-... API key leaked inside .axpack.zip bytes")

    with zipfile.ZipFile(io.BytesIO(zip_bytes), "r") as zf:
        names = set(zf.namelist())
        if "manifest.json" not in names or "schema.json" not in names:
            raise RuntimeError(f".axpack.zip missing manifest.json or schema.json: {sorted(names)}")
        manifest = json.loads(zf.read("manifest.json").decode("utf-8"))
        for entry in manifest.get("files", []):
            rel_path = entry["path"]
            content = zf.read(rel_path)
            digest = hashlib.sha256(content).hexdigest()
            if digest != entry["sha256"] or len(content) != int(entry["bytes"]):
                raise RuntimeError(f"manifest checksum mismatch for {rel_path}")

    idx = zip_bytes.find(b"TurbineUnit")
    if idx < 0:
        raise RuntimeError("expected TurbineUnit inside .axpack.zip payload")
    tampered = bytearray(zip_bytes)
    tampered[idx] = ord("Z")
    tst, tbody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/axops/templates/import",
        {
            "archive_base64": base64.b64encode(bytes(tampered)).decode("ascii"),
            "target_subgraph_slug": f"s44_bad_{suffix}",
            "dry_run": True,
        },
    )
    if tst != 422:
        raise RuntimeError(f"expected 422 ARCHIVE_CHECKSUM_MISMATCH on tamper, got ({tst}): {tbody}")

    b64 = base64.b64encode(zip_bytes).decode("ascii")
    target_slug = f"s44_imp_{suffix}"
    dst, dbody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/axops/templates/import",
        {"archive_base64": b64, "target_subgraph_slug": target_slug, "dry_run": True},
    )
    if dst != 200 or not dbody.get("dry_run"):
        raise RuntimeError(f"dry_run pack import failed ({dst}): {dbody}")

    ist, ibody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/axops/templates/import",
        {"archive_base64": b64, "target_subgraph_slug": target_slug, "dry_run": False},
    )
    if ist not in (200, 201) or ibody.get("dry_run") is not False:
        raise RuntimeError(f"live pack import failed ({ist}): {ibody}")


def verify_registry_and_circuit_breaker(core_url: str, bearer_tok: str, suffix: str) -> None:
    slug = f"s44-kb-{suffix}"
    pst, listing = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/axops/registry/listings",
        {
            "slug": slug,
            "asset_kind": "KNOWLEDGE_BASE",
            "target_ref": "*",
            "visibility": "PLATFORM",
            "title": f"Step44 Shared KB {suffix}",
            "summary": "Controlled capability registry gate fixture",
        },
    )
    if pst not in (200, 201):
        raise RuntimeError(f"publish registry listing failed ({pst}): {listing}")
    listing_id = str(listing["id"])

    lst, lbody = _request_json(
        core_url, bearer_tok, "GET", "/api/axops/registry/listings?scope=PLATFORM"
    )
    if lst != 200 or not any(item.get("id") == listing_id for item in lbody.get("items", [])):
        raise RuntimeError(f"published listing missing from PLATFORM scope ({lst}): {lbody}")

    alias_slug = f"sub-kb-{suffix}"
    sst, sub = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/axops/registry/listings/{listing_id}/subscribe",
        {"alias_slug": alias_slug},
    )
    if sst not in (200, 201):
        raise RuntimeError(f"subscribe listing failed ({sst}): {sub}")
    sub_id = str(sub["id"])

    qst, qbody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/axops/registry/subscriptions/{sub_id}/query",
        {"query": "turbine", "limit": 3},
    )
    if qst != 200 or "hits" not in qbody:
        raise RuntimeError(f"subscribed KB query failed ({qst}): {qbody}")

    mst, mbody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/mcp/subscribed",
        {"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
    )
    tools_before = mbody.get("result", {}).get("tools", []) if isinstance(mbody, dict) else []
    if mst != 200 or not any(alias_slug.replace("-", "_") in t.get("name", "") for t in tools_before):
        raise RuntimeError(f"subscribed MCP tools/list missing {alias_slug} ({mst}): {mbody}")

    rst, rbody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/axops/registry/listings/{listing_id}/status",
        {"review_status": "SUSPENDED"},
    )
    if rst != 200 or rbody.get("review_status") != "SUSPENDED":
        raise RuntimeError(f"suspend listing failed ({rst}): {rbody}")

    q2_st, q2_body = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/axops/registry/subscriptions/{sub_id}/query",
        {"query": "turbine"},
    )
    if q2_st != 404:
        raise RuntimeError(f"expected 404 after SUSPENDED circuit-break, got ({q2_st}): {q2_body}")

    m2_st, m2_body = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/mcp/subscribed",
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
    )
    tools_after = m2_body.get("result", {}).get("tools", []) if isinstance(m2_body, dict) else []
    if m2_st != 200 or any(alias_slug.replace("-", "_") in t.get("name", "") for t in tools_after):
        raise RuntimeError(f"suspended tool still exposed in /api/mcp/subscribed: {m2_body}")


def _resolve_mypy_bin() -> str | None:
    venv_mypy = REPO_ROOT / "axpoint-parser" / ".venv" / "bin" / "mypy"
    if venv_mypy.is_file():
        return str(venv_mypy)
    return shutil.which("mypy")


def verify_typed_sdk_codegen(
    core_url: str,
    bearer_tok: str,
    subgraph_slug: str,
    tsc_bin_arg: str | None,
) -> None:
    ts_st, ts_body = _request_json(
        core_url,
        bearer_tok,
        "GET",
        f"/api/xblue/subgraphs/{subgraph_slug}/sdk/typescript",
    )
    if ts_st != 200 or "SubgraphClient" not in ts_body.get("code", ""):
        raise RuntimeError(f"TypeScript SDK fetch failed ({ts_st}): {ts_body}")

    py_st, py_body = _request_json(
        core_url,
        bearer_tok,
        "GET",
        f"/api/xblue/subgraphs/{subgraph_slug}/sdk/python",
    )
    if py_st != 200 or "SubgraphClient" not in py_body.get("code", ""):
        raise RuntimeError(f"Python SDK fetch failed ({py_st}): {py_body}")

    ts_code = str(ts_body["code"])
    py_code = str(py_body["code"])
    if ": any" in ts_code or "<any>" in ts_code or "as any" in ts_code:
        raise RuntimeError("TypeScript SDK contains forbidden `any` type")
    if not py_code.startswith("from __future__ import annotations") or ": Any" in py_code:
        raise RuntimeError("Python SDK violates strict annotation invariants")

    with tempfile.TemporaryDirectory(prefix="axpoint_step44_sdk_") as tmp:
        tmp_dir = Path(tmp)
        ts_file = tmp_dir / str(ts_body["filename"])
        py_file = tmp_dir / str(py_body["filename"])
        ts_file.write_text(ts_code, encoding="utf-8")
        py_file.write_text(py_code, encoding="utf-8")

        tsc_bin: str | None = None
        if tsc_bin_arg and Path(tsc_bin_arg).is_file():
            tsc_bin = tsc_bin_arg
        else:
            found_tsc = shutil.which("tsc")
            if found_tsc:
                tsc_bin = found_tsc
        if not tsc_bin:
            raise RuntimeError(f"tsc compiler not found (checked --tsc-bin={tsc_bin_arg!r} and PATH)")

        tsc_proc = subprocess.run(
            [
                tsc_bin,
                "--strict",
                "--noImplicitAny",
                "--exactOptionalPropertyTypes",
                "--target",
                "ES2022",
                "--lib",
                "ES2022,DOM",
                "--noEmit",
                str(ts_file),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if tsc_proc.returncode != 0:
            raise RuntimeError(
                f"tsc --strict failed ({tsc_proc.returncode}): {tsc_proc.stdout}\n{tsc_proc.stderr}"
            )

        py_compile.compile(str(py_file), doraise=True)
        mypy_bin = _resolve_mypy_bin()
        if not mypy_bin:
            raise RuntimeError("mypy binary not found in axpoint-parser/.venv/bin/mypy or PATH")
        mypy_proc = subprocess.run(
            [mypy_bin, "--strict", str(py_file)],
            capture_output=True,
            text=True,
            check=False,
        )
        if mypy_proc.returncode != 0:
            raise RuntimeError(
                f"mypy --strict failed ({mypy_proc.returncode}): {mypy_proc.stdout}\n{mypy_proc.stderr}"
            )


def _pkce_s256(verifier: str) -> str:
    digest = hashlib.sha256(verifier.encode("ascii")).digest()
    return base64.urlsafe_b64encode(digest).rstrip(b"=").decode("ascii")


def verify_mcp_oauth_pkce(core_url: str, bearer_tok: str) -> None:
    meta_st, meta_body = _request_json(
        core_url, None, "GET", "/.well-known/oauth-authorization-server"
    )
    if meta_st == 404:
        meta_st, meta_body = _request_json(
            core_url, None, "GET", "/api/.well-known/oauth-authorization-server"
        )
    if meta_st != 200 or meta_body.get("token_endpoint") != "/api/auth/mcp-oauth/token":
        raise RuntimeError(f"OAuth RFC 8414 metadata check failed ({meta_st}): {meta_body}")

    redirect_uri = "http://127.0.0.1:43999/oauth/callback"
    verifier_bad = "step44_gate_pkce_verifier_first_0123456789abcdef0123456789"
    ast1, abody1 = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/auth/mcp-oauth/authorize",
        {
            "client_id": "step44-mcp-desktop",
            "redirect_uri": redirect_uri,
            "code_challenge": _pkce_s256(verifier_bad),
            "code_challenge_method": "S256",
            "state": "gate-1",
        },
    )
    if ast1 != 200 or "code" not in abody1:
        raise RuntimeError(f"MCP OAuth authorize #1 failed ({ast1}): {abody1}")

    bad_st, bad_body = _request_json(
        core_url,
        None,
        "POST",
        "/api/auth/mcp-oauth/token",
        {
            "grant_type": "authorization_code",
            "code": abody1["code"],
            "redirect_uri": redirect_uri,
            "client_id": "step44-mcp-desktop",
            "code_verifier": "wrong_verifier_for_step44_gate_0123456789abcdef0123456789",
        },
    )
    if bad_st != 401:
        raise RuntimeError(f"expected 401 on wrong PKCE code_verifier, got ({bad_st}): {bad_body}")

    verifier_ok = "step44_gate_pkce_verifier_valid_0123456789abcdef0123456789"
    ast2, abody2 = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/auth/mcp-oauth/authorize",
        {
            "client_id": "step44-mcp-desktop",
            "redirect_uri": redirect_uri,
            "code_challenge": _pkce_s256(verifier_ok),
            "code_challenge_method": "S256",
        },
    )
    if ast2 != 200 or "code" not in abody2:
        raise RuntimeError(f"MCP OAuth authorize #2 failed ({ast2}): {abody2}")

    form_bytes = urllib.parse.urlencode(
        {
            "grant_type": "authorization_code",
            "code": str(abody2["code"]),
            "redirect_uri": redirect_uri,
            "client_id": "step44-mcp-desktop",
            "code_verifier": verifier_ok,
        }
    ).encode("utf-8")
    tok_st, tok_raw, _ = _request_raw(
        core_url,
        None,
        "POST",
        "/api/auth/mcp-oauth/token",
        body_bytes=form_bytes,
        content_type="application/x-www-form-urlencoded",
    )
    tok_json = json.loads(tok_raw.decode("utf-8")) if tok_raw else {}
    issued_pat = str(tok_json.get("access_token", ""))
    if tok_st != 200 or not issued_pat.startswith("axp_") or tok_json.get("scope") != "MCP_CALL":
        raise RuntimeError(f"MCP OAuth token exchange failed ({tok_st}): status_only")

    replay_st, _ = _request_json(
        core_url,
        None,
        "POST",
        "/api/auth/mcp-oauth/token",
        {
            "grant_type": "authorization_code",
            "code": abody2["code"],
            "redirect_uri": redirect_uri,
            "client_id": "step44-mcp-desktop",
            "code_verifier": verifier_ok,
        },
    )
    if replay_st != 401:
        raise RuntimeError(f"expected 401 on authorization_code replay, got {replay_st}")

    mcp_st, mcp_body = _request_json(
        core_url,
        issued_pat,
        "POST",
        "/api/mcp/subscribed",
        {"jsonrpc": "2.0", "id": 77, "method": "tools/list"},
    )
    if mcp_st != 200 or "result" not in mcp_body:
        raise RuntimeError(f"authenticated /api/mcp/subscribed call with OAuth PAT failed ({mcp_st})")


def verify_view_copilot_and_rollback(core_url: str, bearer_tok: str, suffix: str) -> None:
    dst, dash = _request_json(
        core_url,
        bearer_tok,
        "POST",
        "/api/xblueview/dashboards",
        {
            "name": f"Step44 Copilot {suffix}",
            "slug": f"s44-copilot-{suffix}",
            "description": "Step 44 incremental copilot & snapshot rollback check",
        },
    )
    if dst not in (200, 201):
        raise RuntimeError(f"create dashboard failed ({dst}): {dash}")
    dash_id = str(dash["id"])
    initial_widgets = len(dash.get("widgets", []))

    bad_st, bad_body = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/xblueview/dashboards/{dash_id}/copilot",
        {"prompt": "新增表格「非法写入」: DROP TABLE blue_nodes"},
    )
    if bad_st != 400:
        raise RuntimeError(f"expected 400 SQL_REJECTED on DROP TABLE prompt, got ({bad_st}): {bad_body}")

    cst, cbody = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/xblueview/dashboards/{dash_id}/copilot",
        {
            "prompt": (
                "新增柱状图「节点类型统计」: "
                "SELECT type_name, COUNT(*) AS cnt FROM ax.nodes GROUP BY type_name"
            )
        },
    )
    if cst != 200:
        raise RuntimeError(f"dashboard copilot patch failed ({cst}): {cbody}")
    snap_id = str(cbody["snapshot_id"])
    patched_widgets = len(cbody.get("widgets", []))
    if patched_widgets != initial_widgets + 1:
        raise RuntimeError(
            f"expected widget count {initial_widgets + 1} after ADD_WIDGET, got {patched_widgets}"
        )

    sst, sbody = _request_json(
        core_url,
        bearer_tok,
        "GET",
        f"/api/xblueview/dashboards/{dash_id}/snapshots",
    )
    if sst != 200 or not any(item.get("id") == snap_id for item in sbody.get("items", [])):
        raise RuntimeError(f"snapshot {snap_id} missing from GET /snapshots ({sst}): {sbody}")

    rst, restored = _request_json(
        core_url,
        bearer_tok,
        "POST",
        f"/api/xblueview/dashboards/{dash_id}/snapshots/{snap_id}/restore",
    )
    if rst != 200 or len(restored.get("widgets", [])) != initial_widgets:
        raise RuntimeError(f"snapshot restore did not revert widgets ({rst}): {restored}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify Step 44 app factory, registry, SDK, and MCP OAuth.")
    parser.add_argument("--core-url", required=True, help="Base URL of AxPoint Core (e.g. http://127.0.0.1:9995)")
    parser.add_argument("--token", required=True, help="Admin Bearer token")
    parser.add_argument("--tsc-bin", default="", help="Optional path to TypeScript tsc binary")
    args = parser.parse_args()

    suffix = uuid.uuid4().hex[:8]
    src_slug = f"s44_src_{suffix}"

    _setup_test_subgraph(args.core_url, args.token, src_slug)
    verify_axpack_export_and_import(args.core_url, args.token, src_slug, suffix)
    verify_registry_and_circuit_breaker(args.core_url, args.token, suffix)
    verify_typed_sdk_codegen(args.core_url, args.token, src_slug, args.tsc_bin or None)
    verify_mcp_oauth_pkce(args.core_url, args.token)
    verify_view_copilot_and_rollback(args.core_url, args.token, suffix)

    print("step44 live factory, registry, typed SDK, MCP OAuth PKCE, and View Copilot checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())

from __future__ import annotations

from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from main import app
from security import OutboundBlocked, check_outbound_url

TEST_TOKEN = "step01-security-token-0123456789abcdef"
FIXTURES_DIR = Path(__file__).resolve().parent / "fixtures"


@pytest.fixture()
def secured_client(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> TestClient:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    return TestClient(app)


def _auth_headers(**extra: str) -> dict[str, str]:
    return {"X-AxPoint-Internal-Token": TEST_TOKEN, **extra}


def test_zip_bomb_returns_413_archive_bomb(secured_client: TestClient) -> None:
    raw = (FIXTURES_DIR / "zip_bomb.xlsx").read_bytes()
    resp = secured_client.post(
        "/parse/unified",
        headers=_auth_headers(),
        files={"file": ("zip_bomb.xlsx", raw, "application/octet-stream")},
    )
    assert resp.status_code == 413
    body = resp.json()
    assert body["error_code"] == "ARCHIVE_BOMB"


@pytest.mark.parametrize("attack_name", ["xxe.xml", "billion_laughs.xml"])
def test_xml_entity_attacks_return_422(secured_client: TestClient, attack_name: str) -> None:
    raw = (FIXTURES_DIR / attack_name).read_bytes()
    resp = secured_client.post(
        "/parse/unified",
        headers=_auth_headers(),
        files={"file": (attack_name, raw, "application/xml")},
    )
    assert resp.status_code == 422
    assert resp.json()["error_code"] == "XML_UNSAFE"


def test_upload_exceeding_max_bytes_returns_413(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.setenv("AXPOINT_UPLOAD_MAX_BYTES", "512")
    client = TestClient(app)

    oversized = b"a,b\n" + (b"1,2\n" * 300)
    resp = client.post(
        "/parse/unified",
        headers=_auth_headers(),
        files={"file": ("big.csv", oversized, "text/csv")},
    )
    assert resp.status_code == 413
    assert resp.json()["error_code"] == "UPLOAD_TOO_LARGE"


@pytest.mark.parametrize("bad_tenant", ["../../etc", "../root", "BAD_UPPER", "a/b", "t..1"])
def test_path_traversal_tenant_header_returns_400(
    secured_client: TestClient, bad_tenant: str
) -> None:
    resp = secured_client.post(
        "/parse/unified",
        headers=_auth_headers(**{"X-AxPoint-Tenant": bad_tenant}),
        files={"file": ("ok.csv", b"a,b\n1,2\n", "text/csv")},
    )
    assert resp.status_code == 400
    assert resp.json()["error_code"] == "INVALID_ARGUMENT"


@pytest.mark.parametrize(
    "forbidden_url",
    [
        "http://127.0.0.1:8080/api",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.1/internal",
        "http://172.16.0.1/internal",
        "http://192.168.1.1/admin",
        "http://100.64.0.1/cgnat",
        "http://[::1]:8000/loopback",
        "http://[fe80::1]/link-local",
        "http://[fc00::1]/ula",
        "file:///etc/passwd",
    ],
)
def test_ssrf_blocks_private_and_metadata_urls(forbidden_url: str) -> None:
    with pytest.raises(OutboundBlocked):
        check_outbound_url(forbidden_url, allow_private_network=False)


def test_ssrf_still_blocks_cloud_metadata_when_private_allowed() -> None:
    with pytest.raises(OutboundBlocked):
        check_outbound_url("http://169.254.169.254/latest/meta-data/", allow_private_network=True)

    # Loopback and RFC1918 are permitted only when allow_private_network=True
    assert (
        check_outbound_url("http://127.0.0.1:5432/", allow_private_network=True)
        == "http://127.0.0.1:5432/"
    )
    assert (
        check_outbound_url("http://93.184.216.34/v1/items", allow_private_network=False)
        == "http://93.184.216.34/v1/items"
    )


def test_lake_and_sync_endpoints_reject_mismatched_tenant_header(
    secured_client: TestClient,
) -> None:
    hdrs = _auth_headers(**{"X-AxPoint-Tenant": "acme"})

    cases = [
        ("GET", "/lake/snapshots?lake_table=orders&tenant_id=victim", None),
        ("POST", "/lake/maintenance", {"tenant_id": "victim"}),
        ("POST", "/lake/drop_table", {"tenant_id": "victim", "lake_table": "orders"}),
        ("DELETE", "/lake/drop_table?lake_table=orders&tenant_id=victim", None),
        ("DELETE", "/lake/tables/orders?tenant_id=victim", None),
        ("POST", "/lake/preview", {"tenant_id": "victim", "lake_table": "orders", "limit": 5}),
        (
            "POST",
            "/lake/commit_staging",
            {"tenant_id": "victim", "parse_id": "p1", "items": []},
        ),
        (
            "POST",
            "/connectors/sync",
            {
                "tenant_id": "victim",
                "dataset_id": "d1",
                "batch_id": "b1",
                "connector_type": "FILE_UPLOAD",
                "config": {},
                "source_ref": {},
                "lake_table": "orders",
                "sync_mode": "SNAPSHOT",
            },
        ),
    ]
    for method, path, payload in cases:
        resp = secured_client.request(method, path, headers=hdrs, json=payload)
        assert resp.status_code == 403, f"{method} {path} returned {resp.status_code}: {resp.text}"
        assert resp.json()["error_code"] == "PERMISSION_DENIED"


@pytest.mark.asyncio
async def test_parse_route_runs_in_worker_thread_without_blocking_health(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    import asyncio
    import time

    import httpx
    from httpx import ASGITransport

    import main as main_mod

    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))

    def _slow_parse(*_args: object, **_kwargs: object) -> tuple[str, str, str]:
        time.sleep(0.25)
        return ("doc", "hello", "text")

    monkeypatch.setattr(main_mod, "parse_bytes_to_markdown", _slow_parse)

    transport = ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        t0 = time.perf_counter()
        parse_task = asyncio.create_task(
            client.post(
                "/parse",
                headers=_auth_headers(),
                files={"file": ("hello.txt", b"hello world", "text/plain")},
            )
        )
        await asyncio.sleep(0.03)
        health_t0 = time.perf_counter()
        health_resp = await client.get("/health")
        health_elapsed = time.perf_counter() - health_t0
        parse_resp = await parse_task
        total_elapsed = time.perf_counter() - t0

        assert health_resp.status_code == 200
        assert parse_resp.status_code == 200
        assert health_elapsed < 0.15, f"/health was blocked for {health_elapsed:.3f}s"
        assert total_elapsed >= 0.20

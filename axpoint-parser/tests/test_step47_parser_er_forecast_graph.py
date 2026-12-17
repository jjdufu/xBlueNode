from __future__ import annotations

import io
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

import httpx
import numpy as np
import polars as pl
import pypdf
import pytest
from httpx import ASGITransport
from sklearn.linear_model import Ridge  # type: ignore[import-untyped]

from lake.writer import _write_df_to_ducklake
from main import app
from parsers.engine import parse_unified
from scoring.conformal import calibrate_split_conformal, conformalize_point_forecasts
from security import SidecarError

TEST_TOKEN = "step47-internal-secret-token-0123456789abcdef"
FIXTURES_DIR = Path(__file__).resolve().parent / "fixtures"


def _seed_lake_table(
    tmp_path: Path,
    tenant_id: str,
    table_name: str,
    df: pl.DataFrame,
) -> None:
    _write_df_to_ducklake(
        tenant_id=tenant_id,
        dataset_id=table_name,
        batch_id=f"seed_{table_name}",
        lake_table=table_name,
        sync_mode="SNAPSHOT",
        primary_key=[],
        cursor_column=None,
        delete_column=None,
        schema_policy="EVOLVE",
        expected_schema=[],
        quality_rules=[],
        raw_df=df,
        rows_read=df.height,
        observed_cursor_to=None,
        stream_offsets={},
        data_root=tmp_path,
    )


def _auth_headers(tenant_id: str = "default", **extra: str) -> dict[str, str]:
    return {
        "X-AxPoint-Internal-Token": TEST_TOKEN,
        "X-AxPoint-Tenant": tenant_id,
        **extra,
    }


@pytest.mark.asyncio
async def test_pdf_pymupdf_routing_and_engine_guards(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))

    pdf_bytes = (FIXTURES_DIR / "annual_report.pdf").read_bytes()

    # AUTO routes native text PDF to pymupdf4llm and preserves structured page markers + tables
    res_auto = parse_unified(
        "annual_report.pdf",
        pdf_bytes,
        data_root=tmp_path,
        options={"parser_engine": "AUTO"},
    )
    assert res_auto.engine == "pymupdf4llm"
    assert "<!-- page:1 -->" in res_auto.markdown
    assert "第一章" in res_auto.markdown
    assert len(res_auto.tables) == 1
    assert res_auto.tables[0].row_count == 6
    assert res_auto.tables[0].origin.startswith("page=4;")

    # Explicit PYMUPDF via HTTP /parse/unified
    async with httpx.AsyncClient(
        transport=ASGITransport(app=app), base_url="http://sidecar.local"
    ) as client:
        resp = await client.post(
            "/parse/unified",
            headers=_auth_headers(),
            files={"file": ("annual_report.pdf", pdf_bytes, "application/pdf")},
            data={"parser_engine": "PYMUPDF"},
        )
        assert resp.status_code == 200, resp.text
        body = resp.json()
        assert body["engine"] == "pymupdf4llm"
        assert len(body["tables"]) == 1

        # Explicit DOCLING (not installed in lite tier) returns 501 ENGINE_NOT_INSTALLED
        resp_docling = await client.post(
            "/parse/unified",
            headers=_auth_headers(),
            files={"file": ("annual_report.pdf", pdf_bytes, "application/pdf")},
            data={"parser_engine": "DOCLING"},
        )
        assert resp_docling.status_code == 501
        assert resp_docling.json()["error_code"] == "ENGINE_NOT_INSTALLED"

        # Invalid parser_engine returns 400 INVALID_ARGUMENT
        resp_bad = await client.post(
            "/parse/unified",
            headers=_auth_headers(),
            files={"file": ("annual_report.pdf", pdf_bytes, "application/pdf")},
            data={"parser_engine": "UNKNOWN_ENGINE"},
        )
        assert resp_bad.status_code == 400
        assert resp_bad.json()["error_code"] == "INVALID_ARGUMENT"

    # Blank/scanned PDF with OCR disabled warns cleanly without crashing
    monkeypatch.setenv("AXPOINT_OCR_ENABLED", "false")
    buf = io.BytesIO()
    writer = pypdf.PdfWriter()
    writer.add_blank_page(width=300, height=400)
    writer.write(buf)
    res_blank = parse_unified(
        "blank_scan.pdf",
        buf.getvalue(),
        data_root=tmp_path,
        options={"parser_engine": "PYMUPDF"},
    )
    assert res_blank.engine == "pymupdf4llm"
    assert any(w.code == "OCR_LOW_CONFIDENCE" for w in res_blank.warnings)


@pytest.mark.asyncio
async def test_splink_duckdb_er_dedupe_link_pii_and_security(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    # Seed two tenant DuckLake tables for LINK mode and DEDUPE mode
    left_df = pl.DataFrame(
        {
            "id": ["L1", "L2", "L3", "L4"],
            "company_name": [
                "AxBlue Supply Chain Co",
                "Northwind Logistics Ltd",
                "Pacific Metals Corp",
                "Horizon Energy Group",
            ],
            "city": ["Shanghai", "Beijing", "Shenzhen", "Hangzhou"],
            "contact_email": [
                "alice@axblue.test",
                "bob@northwind.test",
                "carol@pacific.test",
                "dave@horizon.test",
            ],
            "annual_rev": [100.0, 250.0, 420.0, 800.0],
        }
    )
    right_df = pl.DataFrame(
        {
            "id": ["R1", "R2", "R3", "R4"],
            "company_name": [
                "AxBlue Supply Chain Corp",
                "Northwind Logistic Ltd",
                "Completely Different Co",
                "Horizon Energy Group",
            ],
            "city": ["Shanghai", "Beijing", "Chengdu", "Hangzhou"],
            "contact_email": [
                "alice@axblue.test",
                "bob@northwind.test",
                "zoe@other.test",
                "dave@horizon.test",
            ],
            "annual_rev": [100.5, 251.0, 999.0, 800.0],
        }
    )
    _seed_lake_table(tmp_path, "tenant_er", "er_left", left_df)
    _seed_lake_table(tmp_path, "tenant_er", "er_right", right_df)

    async with httpx.AsyncClient(
        transport=ASGITransport(app=app), base_url="http://sidecar.local"
    ) as client:
        # 1) LINK mode over DuckLake tables with JARO_WINKLER, EXACT, and NUMERIC_TOLERANCE
        resp_link = await client.post(
            "/er/link",
            headers=_auth_headers("tenant_er"),
            json={
                "tenant_id": "tenant_er",
                "mode": "LINK",
                "lake_tables": ["er_left", "er_right"],
                "unique_id_column": "id",
                "blocking_rules": ["city"],
                "comparisons": [
                    {"column": "company_name", "kind": "JARO_WINKLER", "thresholds": [0.92, 0.75]},
                    {"column": "city", "kind": "EXACT"},
                    {"column": "contact_email", "kind": "EXACT"},
                    {"column": "annual_rev", "kind": "NUMERIC_TOLERANCE", "thresholds": [2.0]},
                ],
                "match_threshold": 0.5,
                "auto_merge_threshold": 0.85,
                "random_seed": 42,
            },
        )
        assert resp_link.status_code == 200, resp_link.text
        body = resp_link.json()
        assert body["pairs_evaluated"] >= 3
        assert len(body["candidates"]) >= 3

        pairs = {(c["left_key"], c["right_key"]): c for c in body["candidates"]}
        assert ("L1", "R1") in pairs
        c1 = pairs[("L1", "R1")]
        assert 0.5 <= c1["match_probability"] <= 1.0
        assert c1["cluster_id"]
        fields = {f["column"]: f for f in c1["bayes_breakdown"]["fields"]}
        assert set(fields.keys()) == {"company_name", "city", "contact_email", "annual_rev"}
        assert fields["contact_email"]["bayes_factor"] > 1.0
        # Non-raw preview masks email via pii.engine!
        assert fields["contact_email"]["left_preview"] != "alice@axblue.test"
        assert "*" in fields["contact_email"]["left_preview"]

        # 2) DEDUPE mode with inline_records and LEVENSHTEIN
        resp_dedupe = await client.post(
            "/er/link",
            headers=_auth_headers("tenant_er"),
            json={
                "tenant_id": "tenant_er",
                "mode": "DEDUPE",
                "inline_records": [
                    {"id": "1", "name": "Shenzhen Tech Ltd", "city": "Shenzhen"},
                    {"id": "2", "name": "Shenzhen Tech Ltd.", "city": "Shenzhen"},
                    {"id": "3", "name": "Beijing Retail Co", "city": "Beijing"},
                ],
                "unique_id_column": "id",
                "blocking_rules": ["l.city = r.city"],
                "comparisons": [
                    {"column": "name", "kind": "LEVENSHTEIN", "thresholds": [1, 3]},
                    {"column": "city", "kind": "EXACT"},
                ],
                "match_threshold": 0.3,
                "random_seed": 42,
            },
        )
        assert resp_dedupe.status_code == 200, resp_dedupe.text
        dedupe_body = resp_dedupe.json()
        assert dedupe_body["pairs_evaluated"] >= 1
        assert len(dedupe_body["candidates"]) >= 1

        # 3) Security: SQL injection in blocking rule or lake_table -> 400 INVALID_ARGUMENT
        resp_sqli = await client.post(
            "/er/link",
            headers=_auth_headers("tenant_er"),
            json={
                "tenant_id": "tenant_er",
                "mode": "DEDUPE",
                "lake_tables": ["er_left; DROP TABLE users"],
                "comparisons": [{"column": "city", "kind": "EXACT"}],
            },
        )
        assert resp_sqli.status_code == 400

        resp_block_sqli = await client.post(
            "/er/link",
            headers=_auth_headers("tenant_er"),
            json={
                "tenant_id": "tenant_er",
                "mode": "DEDUPE",
                "lake_tables": ["er_left"],
                "blocking_rules": ["1=1 OR 'a'='a'"],
                "comparisons": [{"column": "city", "kind": "EXACT"}],
            },
        )
        assert resp_block_sqli.status_code == 400

        # 4) Security: tenant mismatch -> 403 PERMISSION_DENIED
        resp_mismatch = await client.post(
            "/er/link",
            headers=_auth_headers("other_tenant"),
            json={
                "tenant_id": "tenant_er",
                "mode": "DEDUPE",
                "lake_tables": ["er_left"],
                "comparisons": [{"column": "city", "kind": "EXACT"}],
            },
        )
        assert resp_mismatch.status_code == 403


@pytest.mark.asyncio
async def test_linkml_ontology_export_and_import_roundtrip(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)

    sample_schema: dict[str, Any] = {
        "node_types": [
            {
                "name": "Supplier",
                "display_name": "供应商",
                "description": "Core upstream supplier",
                "maturity": "CONFIRMED",
                "properties": [
                    {
                        "name": "supplier_code",
                        "display_name": "编码",
                        "data_type": "STRING",
                        "kind": "ATTRIBUTE",
                        "required": True,
                        "maturity": "CONFIRMED",
                    },
                    {
                        "name": "on_time_rate",
                        "display_name": "准时率",
                        "data_type": "FLOAT64",
                        "kind": "METRIC",
                        "unit": "%",
                        "required": False,
                        "maturity": "CONFIRMED",
                    },
                ],
            },
            {
                "name": "Factory",
                "display_name": "工厂",
                "description": "Manufacturing plant",
                "maturity": "CONFIRMED",
                "properties": [
                    {
                        "name": "plant_name",
                        "display_name": "名称",
                        "data_type": "STRING",
                        "kind": "ATTRIBUTE",
                        "required": True,
                        "maturity": "CONFIRMED",
                    }
                ],
            },
        ],
        "edge_types": [
            {
                "name": "SUPPLIES",
                "src_type_name": "Supplier",
                "dst_type_name": "Factory",
                "impact_weight": 0.85,
                "cardinality": "MANY_TO_MANY",
                "description": "Supplier delivers materials to Factory",
                "maturity": "CONFIRMED",
            }
        ],
        "mappings": [],
    }

    async with httpx.AsyncClient(
        transport=ASGITransport(app=app), base_url="http://sidecar.local"
    ) as client:
        for fmt in ("LINKML_YAML", "OWL_TURTLE", "JSON_SCHEMA", "SHACL"):
            exp_resp = await client.post(
                "/ontology/export",
                headers=_auth_headers(),
                json={"subgraph_slug": "supply_net", "format": fmt, "schema_doc": sample_schema},
            )
            assert exp_resp.status_code == 200, exp_resp.text
            exp_body = exp_resp.json()
            assert exp_body["format"] == fmt
            assert exp_body["class_count"] == 2
            assert exp_body["relation_count"] == 1
            assert len(exp_body["content"]) > 40

            imp_resp = await client.post(
                "/ontology/import",
                headers=_auth_headers(),
                json={
                    "subgraph_slug": "supply_net",
                    "format": fmt,
                    "content": exp_body["content"],
                },
            )
            assert imp_resp.status_code == 200, f"{fmt}: {imp_resp.text}"
            imp_body = imp_resp.json()
            assert imp_body["draft_id"] is None
            doc = imp_body["schema_doc"]

            node_names = {nt["name"]: nt for nt in doc["node_types"]}
            assert "Supplier" in node_names
            assert "Factory" in node_names
            # Every imported node, property, and edge MUST be PROPOSED maturity
            for nt in doc["node_types"]:
                assert nt["maturity"] == "PROPOSED"
                for prop in nt["properties"]:
                    assert prop["maturity"] == "PROPOSED"
            for et in doc["edge_types"]:
                assert et["maturity"] == "PROPOSED"

            sup_props = {p["name"]: p for p in node_names["Supplier"]["properties"]}
            assert "supplier_code" in sup_props
            assert "on_time_rate" in sup_props
            assert len(doc["edge_types"]) >= 1
            assert any(
                et["src_type_name"] == "Supplier" and et["dst_type_name"] == "Factory"
                for et in doc["edge_types"]
            )

        # Unmapped OWL construct triggers diagnostic warning
        owl_with_union = """
        @prefix owl: <http://www.w3.org/2002/07/owl#> .
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        @prefix ex: <https://example.org/> .
        ex:Asset a owl:Class ;
            owl:unionOf ( ex:Plant ex:Warehouse ) .
        ex:Plant a owl:Class .
        ex:Warehouse a owl:Class .
        """
        imp_warn = await client.post(
            "/ontology/import",
            headers=_auth_headers(),
            json={"subgraph_slug": "main", "format": "OWL_TURTLE", "content": owl_with_union},
        )
        assert imp_warn.status_code == 200
        assert any("unmapped_constructs" in w for w in imp_warn.json()["warnings"])


def test_mapie_conformal_calibration_and_embargo_guard() -> None:
    rng = np.random.default_rng(42)
    x = rng.normal(size=(120, 3))
    y = 2.5 * x[:, 0] - 1.2 * x[:, 1] + rng.normal(scale=0.35, size=120)

    est = Ridge(alpha=1.0).fit(x[:60], y[:60])

    # Embargo violation raises 400 INVALID_ARGUMENT
    with pytest.raises(SidecarError) as exc_info:
        calibrate_split_conformal(
            estimator=est,
            x_cal=x[60:90],
            y_cal=y[60:90],
            x_test=x[90:],
            y_test=y[90:],
            alpha=0.1,
            horizon_steps=5,
            embargo_steps=4,
            prefit=True,
        )
    assert exc_info.value.status_code == 400
    assert exc_info.value.error_code == "INVALID_ARGUMENT"

    res = calibrate_split_conformal(
        estimator=est,
        x_cal=x[60:90],
        y_cal=y[60:90],
        x_test=x[90:],
        y_test=y[90:],
        alpha=0.1,
        horizon_steps=5,
        embargo_steps=5,
        prefit=True,
    )
    assert res.y_pred.shape == (30,)
    assert np.all(res.pred_lower <= res.y_pred)
    assert np.all(res.pred_upper >= res.y_pred)
    assert res.empirical_coverage is not None
    assert res.empirical_coverage >= 0.70

    ts_res = conformalize_point_forecasts(
        y_cal_true=y[60:90],
        y_cal_pred=est.predict(x[60:90]),
        y_test_pred=est.predict(x[90:]),
        y_test_true=y[90:],
        alpha=0.1,
        horizon_steps=4,
        embargo_steps=4,
    )
    assert ts_res.empirical_coverage is not None
    assert ts_res.empirical_coverage >= 0.70


@pytest.mark.asyncio
async def test_statsforecast_lightgbm_conformal_and_mint_reconciliation(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    rng = np.random.default_rng(42)
    start_dt = datetime(2026, 1, 1, tzinfo=UTC)
    rows: list[dict[str, Any]] = []
    n_days = 36

    for i in range(n_days):
        ds = (start_dt + timedelta(days=i)).strftime("%Y-%m-%d")
        seasonal = 2.5 * np.sin(2.0 * np.pi * i / 7.0)
        y_a1 = 20.0 + 0.4 * i + seasonal + float(rng.normal(scale=0.35))
        y_a2 = 30.0 + 0.3 * i + seasonal + float(rng.normal(scale=0.35))
        y_b1 = 50.0 + 0.5 * i - seasonal + float(rng.normal(scale=0.35))
        rows.extend(
            [
                {"ds": ds, "node_id": "store_a1", "demand": y_a1},
                {"ds": ds, "node_id": "store_a2", "demand": y_a2},
                {"ds": ds, "node_id": "store_b1", "demand": y_b1},
            ]
        )

    _seed_lake_table(tmp_path, "default", "hier_demand", pl.DataFrame(rows))

    hierarchy_edges = [
        {"parent_id": "total", "child_id": "region_a"},
        {"parent_id": "total", "child_id": "region_b"},
        {"parent_id": "region_a", "child_id": "store_a1"},
        {"parent_id": "region_a", "child_id": "store_a2"},
        {"parent_id": "region_b", "child_id": "store_b1"},
    ]

    async with httpx.AsyncClient(
        transport=ASGITransport(app=app), base_url="http://sidecar.local"
    ) as client:
        # 1) Embargo violation with LIGHTGBM_CONFORMAL -> 400 INVALID_ARGUMENT
        bad_embargo = await client.post(
            "/forecast/run",
            headers=_auth_headers(),
            json={
                "dataset_name": "hier_demand",
                "time_col": "ds",
                "entity_col": "node_id",
                "value_col": "demand",
                "model_kind": "LIGHTGBM_CONFORMAL",
                "horizon_steps": 5,
                "embargo_steps": 3,
                "conformal_alpha": 0.1,
            },
        )
        assert bad_embargo.status_code == 400
        assert bad_embargo.json()["error_code"] == "INVALID_ARGUMENT"

        # 2) Embargo violation with conformal_alpha on AUTO_ETS -> 400 INVALID_ARGUMENT
        bad_ets_emb = await client.post(
            "/forecast/run",
            headers=_auth_headers(),
            json={
                "dataset_name": "hier_demand",
                "time_col": "ds",
                "entity_col": "node_id",
                "value_col": "demand",
                "model_kind": "AUTO_ETS",
                "horizon_steps": 5,
                "embargo_steps": 4,
                "conformal_alpha": 0.1,
            },
        )
        assert bad_ets_emb.status_code == 400

        # 3) StatsForecast AUTO_ETS + HierarchicalForecast MINT_SHRINK + conformal_alpha
        resp_mint = await client.post(
            "/forecast/run",
            headers=_auth_headers(),
            json={
                "dataset_name": "hier_demand",
                "time_col": "ds",
                "entity_col": "node_id",
                "value_col": "demand",
                "model_kind": "AUTO_ETS",
                "reconciliation": "MINT_SHRINK",
                "horizon_steps": 4,
                "embargo_steps": 4,
                "conformal_alpha": 0.1,
                "season_length": 7,
                "hierarchy_edges": hierarchy_edges,
                "output_dataset": "hier_demand_forecast",
                "random_seed": 42,
            },
        )
        assert resp_mint.status_code == 200, resp_mint.text
        mint_body = resp_mint.json()
        assert mint_body["max_reconciliation_error"] < 1e-6
        assert mint_body["empirical_coverage"] is not None
        assert mint_body["output_dataset"] == "hier_demand_forecast"
        # 6 nodes * 4 horizon steps = 24 forecast points
        assert len(mint_body["points"]) == 24

        # Verify exact hierarchical coherence at every step: sum(children) == parent
        by_step_entity = {(p["step"], p["entity_id"]): p for p in mint_body["points"]}
        steps = sorted({p["step"] for p in mint_body["points"]})
        for st in steps:
            reg_a = by_step_entity[(st, "region_a")]["y_hat"]
            reg_b = by_step_entity[(st, "region_b")]["y_hat"]
            tot = by_step_entity[(st, "total")]["y_hat"]
            a1 = by_step_entity[(st, "store_a1")]["y_hat"]
            a2 = by_step_entity[(st, "store_a2")]["y_hat"]
            b1 = by_step_entity[(st, "store_b1")]["y_hat"]
            assert abs(reg_a - (a1 + a2)) < 1e-5
            assert abs(reg_b - b1) < 1e-5
            assert abs(tot - (reg_a + reg_b)) < 1e-5
            for p in (tot, reg_a, reg_b, a1, a2, b1):
                assert np.isfinite(p)

        # 4) LIGHTGBM_CONFORMAL + BOTTOM_UP
        resp_lgb = await client.post(
            "/forecast/run",
            headers=_auth_headers(),
            json={
                "dataset_name": "hier_demand",
                "time_col": "ds",
                "entity_col": "node_id",
                "value_col": "demand",
                "model_kind": "LIGHTGBM_CONFORMAL",
                "reconciliation": "BOTTOM_UP",
                "horizon_steps": 3,
                "embargo_steps": 3,
                "conformal_alpha": 0.1,
                "hierarchy_edges": hierarchy_edges,
                "random_seed": 42,
            },
        )
        assert resp_lgb.status_code == 200, resp_lgb.text
        lgb_body = resp_lgb.json()
        assert lgb_body["max_reconciliation_error"] < 1e-6
        assert lgb_body["empirical_coverage"] is not None
        for pt in lgb_body["points"]:
            assert pt["pred_lower"] is not None and pt["pred_upper"] is not None
            assert pt["pred_lower"] <= pt["y_hat"] <= pt["pred_upper"]

        # 5) SQL injection guard on dataset_name
        resp_bad_ds = await client.post(
            "/forecast/run",
            headers=_auth_headers(),
            json={
                "dataset_name": "hier_demand; DROP TABLE x",
                "time_col": "ds",
                "entity_col": "node_id",
                "value_col": "demand",
                "horizon_steps": 2,
            },
        )
        assert resp_bad_ds.status_code == 400


@pytest.mark.asyncio
async def test_scientific_graph_service_algorithms_and_guards(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)

    nodes = ["A", "B", "C", "D", "E", "F"]
    base_edges = [
        {
            "src": "A",
            "dst": "B",
            "edge_type": "SUPPLY",
            "weight": 5.0,
            "event_ts": "2026-01-01T00:00:00Z",
            "hyperedge_id": "he1",
        },
        {
            "src": "B",
            "dst": "C",
            "edge_type": "SUPPLY",
            "weight": 5.0,
            "event_ts": "2026-01-02T00:00:00Z",
            "hyperedge_id": "he1",
        },
        {
            "src": "A",
            "dst": "C",
            "edge_type": "FINANCE",
            "weight": 4.0,
            "event_ts": "2026-01-03T00:00:00Z",
            "hyperedge_id": "he1",
        },
        {
            "src": "C",
            "dst": "D",
            "edge_type": "SUPPLY",
            "weight": 2.0,
            "event_ts": "2026-01-04T00:00:00Z",
            "hyperedge_id": "he2",
        },
        {
            "src": "D",
            "dst": "E",
            "edge_type": "SUPPLY",
            "weight": 6.0,
            "event_ts": "2026-01-05T00:00:00Z",
            "hyperedge_id": "he2",
        },
        {
            "src": "E",
            "dst": "F",
            "edge_type": "SUPPLY",
            "weight": 6.0,
            "event_ts": "2026-01-06T00:00:00Z",
            "hyperedge_id": "he3",
        },
        {
            "src": "D",
            "dst": "F",
            "edge_type": "FINANCE",
            "weight": 3.0,
            "event_ts": "2026-01-07T00:00:00Z",
            "hyperedge_id": "he3",
        },
    ]

    async with httpx.AsyncClient(
        transport=ASGITransport(app=app), base_url="http://sidecar.local"
    ) as client:
        # 1) LEIDEN_MULTIPLEX (igraph + leidenalg)
        r_leiden = await client.post(
            "/graph/science/run",
            headers=_auth_headers(),
            json={
                "tenant_id": "default",
                "algo": "LEIDEN_MULTIPLEX",
                "nodes": nodes,
                "edges": base_edges,
                "params": {"objective": "MODULARITY", "resolution": 1.0},
                "random_seed": 42,
            },
        )
        assert r_leiden.status_code == 200, r_leiden.text
        b_leiden = r_leiden.json()
        assert b_leiden["engine"] == "igraph+leidenalg"
        assert b_leiden["diagnostics_json"]["layer_count"] == 2
        assert len(b_leiden["scores"]) == len(nodes)
        assert all(s["community"] is not None for s in b_leiden["scores"])

        # 2) MAX_FLOW_MIN_CUT (igraph)
        r_flow = await client.post(
            "/graph/science/run",
            headers=_auth_headers(),
            json={
                "tenant_id": "default",
                "algo": "MAX_FLOW_MIN_CUT",
                "nodes": nodes,
                "edges": base_edges,
                "params": {"source": "A", "target": "F"},
            },
        )
        assert r_flow.status_code == 200, r_flow.text
        b_flow = r_flow.json()
        assert b_flow["engine"] == "igraph"
        # Bottleneck edge C -> D has capacity 2.0
        assert abs(b_flow["diagnostics_json"]["max_flow_value"] - 2.0) < 1e-6

        # 3) WEIGHTED_BETWEENNESS_APPROX (igraph)
        r_bw = await client.post(
            "/graph/science/run",
            headers=_auth_headers(),
            json={
                "tenant_id": "default",
                "algo": "WEIGHTED_BETWEENNESS_APPROX",
                "nodes": nodes,
                "edges": base_edges,
                "params": {"directed": True, "cutoff": 20.0},
            },
        )
        assert r_bw.status_code == 200, r_bw.text
        bw_map = {s["node_id"]: s["score"] for s in r_bw.json()["scores"]}
        # Bridge nodes C / D must have strictly higher betweenness than endpoints A / F
        assert bw_map["C"] > bw_map["A"]
        assert bw_map["D"] > bw_map["F"]

        # 4) TEMPORAL_MOTIF and TEMPORAL_PAGERANK (Raphtory)
        r_motif = await client.post(
            "/graph/science/run",
            headers=_auth_headers(),
            json={
                "tenant_id": "default",
                "algo": "TEMPORAL_MOTIF",
                "nodes": nodes,
                "edges": base_edges,
                "params": {"delta": 864000000},
            },
        )
        assert r_motif.status_code == 200, r_motif.text
        assert r_motif.json()["engine"] == "raphtory"
        assert r_motif.json()["diagnostics_json"]["total_motifs"] >= 1

        r_tpr = await client.post(
            "/graph/science/run",
            headers=_auth_headers(),
            json={
                "tenant_id": "default",
                "algo": "PAGERANK",
                "nodes": nodes,
                "edges": base_edges,
                "params": {
                    "mode": "TEMPORAL_PAGERANK",
                    "window": {
                        "start": "2026-01-01T00:00:00Z",
                        "end": "2026-01-05T00:00:00Z",
                    },
                    "rolling": 172800000,
                },
            },
        )
        assert r_tpr.status_code == 200, r_tpr.text
        assert r_tpr.json()["engine"] == "raphtory"
        assert len(r_tpr.json()["diagnostics_json"]["rolling_snapshots"]) >= 1

        # 5) HYPERGRAPH_CENTRALITY (HyperNetX)
        r_hnx = await client.post(
            "/graph/science/run",
            headers=_auth_headers(),
            json={
                "tenant_id": "default",
                "algo": "HYPERGRAPH_CENTRALITY",
                "nodes": nodes,
                "edges": base_edges,
                "params": {"s": 1, "centrality": "betweenness"},
            },
        )
        assert r_hnx.status_code == 200, r_hnx.text
        b_hnx = r_hnx.json()
        assert b_hnx["engine"] == "hypernetx"
        assert b_hnx["diagnostics_json"]["hyperedge_count"] == 3
        hnx_scores = {s["node_id"]: s["score"] for s in b_hnx["scores"]}
        # C & D bridge hyperedges he1-he2 and he2-he3
        assert hnx_scores["C"] > 0.0 or hnx_scores["D"] > 0.0

        # 6) NESTED_SBM -> deterministic 501 ENGINE_NOT_INSTALLED when graph-tool missing
        r_sbm = await client.post(
            "/graph/science/run",
            headers=_auth_headers(),
            json={
                "tenant_id": "default",
                "algo": "NESTED_SBM",
                "nodes": nodes,
                "edges": base_edges,
            },
        )
        assert r_sbm.status_code == 501
        assert r_sbm.json()["error_code"] == "ENGINE_NOT_INSTALLED"

        # 7) Security: missing token -> 401, tenant mismatch -> 403
        r_noauth = await client.post(
            "/graph/science/run",
            json={
                "tenant_id": "default",
                "algo": "LEIDEN_MULTIPLEX",
                "nodes": nodes,
                "edges": base_edges,
            },
        )
        assert r_noauth.status_code == 401

        r_mismatch = await client.post(
            "/graph/science/run",
            headers=_auth_headers("other_tenant"),
            json={
                "tenant_id": "default",
                "algo": "LEIDEN_MULTIPLEX",
                "nodes": nodes,
                "edges": base_edges,
            },
        )
        assert r_mismatch.status_code == 403

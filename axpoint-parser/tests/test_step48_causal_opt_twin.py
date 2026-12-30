from __future__ import annotations

import hashlib
import importlib.util
import math
import shutil
import subprocess
import tempfile
import zipfile
from pathlib import Path
from typing import Any

import httpx
import numpy as np
import polars as pl
import pytest
from httpx import ASGITransport

from lake.writer import _write_df_to_ducklake
from main import app

TEST_TOKEN = "step48-causal-opt-twin-internal-token-0123456789abcdef"


def _auth_headers(
    tenant_id: str = "acme_v7",
    extra: dict[str, str] | None = None,
) -> dict[str, str]:
    hdrs = {
        "X-AxPoint-Internal-Token": TEST_TOKEN,
        "X-AxPoint-Tenant": tenant_id,
    }
    if extra:
        hdrs.update(extra)
    return hdrs


def _seed_lake_panel(
    data_root: Path,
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
        data_root=data_root,
    )


def _build_lagged_causal_df(n_steps: int = 160, *, monotonic: bool = True) -> pl.DataFrame:
    rng = np.random.default_rng(20260548)
    x = np.zeros(n_steps, dtype=np.float64)
    y = np.zeros(n_steps, dtype=np.float64)
    z = np.zeros(n_steps, dtype=np.float64)
    for t in range(2, n_steps):
        x[t] = 0.45 * x[t - 1] + rng.normal(0.0, 0.5)
        y[t] = 0.80 * x[t - 2] + 0.25 * y[t - 1] + rng.normal(0.0, 0.35)
        z[t] = 0.70 * y[t - 1] + rng.normal(0.0, 0.35)
    steps = list(range(n_steps))
    if not monotonic and n_steps >= 10:
        steps[5] = steps[4]
    return pl.DataFrame(
        {
            "step_idx": steps,
            "metric_x": x.tolist(),
            "metric_y": y.tolist(),
            "metric_z": z.tolist(),
        }
    )


@pytest.mark.asyncio
async def test_tigramite_causal_discovery_and_validation(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    tenant_id = "tenant_causal"
    _seed_lake_panel(tmp_path, tenant_id, "lag_panel", _build_lagged_causal_df(160))
    _seed_lake_panel(tmp_path, tenant_id, "short_panel", _build_lagged_causal_df(15))
    _seed_lake_panel(
        tmp_path, tenant_id, "nonmono_panel", _build_lagged_causal_df(60, monotonic=False)
    )

    transport = ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        # 1. Valid PCMCI+ discovery recovers x(t-2)->y(t) and y(t-1)->z(t)
        resp = await client.post(
            "/causal/discover",
            headers=_auth_headers(tenant_id),
            json={
                "lake_table": "lag_panel",
                "time_col": "step_idx",
                "variable_cols": ["metric_x", "metric_y", "metric_z"],
                "run_kind": "DISCOVERY_PCMCI",
                "ci_test": "PARCORR",
                "tau_min": 1,
                "tau_max": 3,
                "fdr_alpha": 0.05,
                "random_seed": 42,
            },
        )
        assert resp.status_code == 200, resp.text
        body = resp.json()
        assert body["sample_count"] == 160
        edges = body["edges"]
        assert len(edges) >= 2
        assert all(e["maturity"] == "PROPOSED" for e in edges)
        assert all(e["p_value"] <= 0.05 for e in edges)
        edge_keys = {(e["src_metric"], e["dst_metric"], e["lag_steps"]) for e in edges}
        assert ("metric_x", "metric_y", 2) in edge_keys
        assert ("metric_y", "metric_z", 1) in edge_keys

        # 2. LPCMCI discovery also recovers lagged edges
        resp_lp = await client.post(
            "/causal/discover",
            headers=_auth_headers(tenant_id),
            json={
                "lake_table": "lag_panel",
                "time_col": "step_idx",
                "variable_cols": ["metric_x", "metric_y", "metric_z"],
                "run_kind": "DISCOVERY_LPCMCI",
                "ci_test": "PARCORR",
                "tau_min": 1,
                "tau_max": 3,
                "fdr_alpha": 0.05,
                "random_seed": 42,
            },
        )
        assert resp_lp.status_code == 200, resp_lp.text
        lp_keys = {
            (e["src_metric"], e["dst_metric"], e["lag_steps"])
            for e in resp_lp.json()["edges"]
        }
        assert ("metric_x", "metric_y", 2) in lp_keys

        # 3. Degenerate short panel (< max(30, 5*tau_max)) -> 400 INVALID_ARGUMENT
        resp_short = await client.post(
            "/causal/discover",
            headers=_auth_headers(tenant_id),
            json={
                "lake_table": "short_panel",
                "time_col": "step_idx",
                "variable_cols": ["metric_x", "metric_y"],
                "tau_min": 1,
                "tau_max": 4,
            },
        )
        assert resp_short.status_code == 400
        assert resp_short.json()["error_code"] == "INVALID_ARGUMENT"

        # 4. Non-monotonic steps -> 400 INVALID_ARGUMENT
        resp_nonmono = await client.post(
            "/causal/discover",
            headers=_auth_headers(tenant_id),
            json={
                "lake_table": "nonmono_panel",
                "time_col": "step_idx",
                "variable_cols": ["metric_x", "metric_y"],
                "tau_min": 1,
                "tau_max": 2,
            },
        )
        assert resp_nonmono.status_code == 400
        assert resp_nonmono.json()["error_code"] == "INVALID_ARGUMENT"

        # 5. Cross-tenant isolation -> 404 DATASET_NOT_FOUND
        resp_xtenant = await client.post(
            "/causal/discover",
            headers=_auth_headers("other_tenant"),
            json={
                "lake_table": "lag_panel",
                "time_col": "step_idx",
                "variable_cols": ["metric_x", "metric_y"],
                "tau_min": 1,
                "tau_max": 2,
            },
        )
        assert resp_xtenant.status_code == 404
        assert resp_xtenant.json()["error_code"] == "DATASET_NOT_FOUND"

        # 6. SQL injection attempt in variable_cols -> 400 INVALID_ARGUMENT
        resp_sqli = await client.post(
            "/causal/discover",
            headers=_auth_headers(tenant_id),
            json={
                "lake_table": "lag_panel",
                "time_col": "step_idx",
                "variable_cols": ["metric_x; DROP TABLE lag_panel", "metric_y"],
            },
        )
        assert resp_sqli.status_code == 400
        assert resp_sqli.json()["error_code"] == "INVALID_ARGUMENT"


@pytest.mark.asyncio
async def test_dowhy_gcm_rca_anomaly_and_distribution_shift(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    rng = np.random.default_rng(777)
    n_base = 120
    a = rng.normal(0.0, 0.5, size=n_base)
    d = rng.normal(0.0, 0.5, size=n_base)
    b = 1.5 * a + rng.normal(0.0, 0.2, size=n_base)
    c = 1.2 * b + 0.8 * d + rng.normal(0.0, 0.2, size=n_base)
    baseline_rows = [
        {"A": float(a[i]), "B": float(b[i]), "C": float(c[i]), "D": float(d[i])}
        for i in range(n_base)
    ]

    # Inject root cause at A (A shifts +6 -> B shifts +9 -> C shifts +10.8)
    anom_a = rng.normal(6.0, 0.1, size=6)
    anom_d = rng.normal(0.0, 0.1, size=6)
    anom_b = 1.5 * anom_a + rng.normal(0.0, 0.05, size=6)
    anom_c = 1.2 * anom_b + 0.8 * anom_d + rng.normal(0.0, 0.05, size=6)
    anomaly_rows = [
        {"A": float(anom_a[i]), "B": float(anom_b[i]), "C": float(anom_c[i]), "D": float(anom_d[i])}
        for i in range(6)
    ]

    # Inject distribution shift at D
    n_shift = 40
    sh_a = rng.normal(0.0, 0.5, size=n_shift)
    sh_d = rng.normal(5.0, 0.5, size=n_shift)
    sh_b = 1.5 * sh_a + rng.normal(0.0, 0.2, size=n_shift)
    sh_c = 1.2 * sh_b + 0.8 * sh_d + rng.normal(0.0, 0.2, size=n_shift)
    shift_rows = [
        {"A": float(sh_a[i]), "B": float(sh_b[i]), "C": float(sh_c[i]), "D": float(sh_d[i])}
        for i in range(n_shift)
    ]

    dag_edges = [
        {"src": "A", "dst": "B"},
        {"src": "B", "dst": "C"},
        {"src": "D", "dst": "C"},
    ]

    transport = ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        resp_anom = await client.post(
            "/causal/rca",
            headers=_auth_headers(),
            json={
                "run_kind": "RCA_ANOMALY",
                "dag_edges": dag_edges,
                "target_node": "C",
                "baseline_rows": baseline_rows,
                "anomaly_rows": anomaly_rows,
                "random_seed": 42,
            },
        )
        assert resp_anom.status_code == 200, resp_anom.text
        attrs = resp_anom.json()["attributions"]
        assert attrs[0]["node"] == "A"
        assert attrs[0]["ci_low"] is not None and attrs[0]["ci_high"] is not None
        assert math.isclose(sum(item["share"] for item in attrs), 1.0, abs_tol=1e-3)

        resp_shift = await client.post(
            "/causal/rca",
            headers=_auth_headers(),
            json={
                "run_kind": "RCA_DISTRIBUTION_SHIFT",
                "dag_edges": dag_edges,
                "target_node": "C",
                "baseline_rows": baseline_rows,
                "anomaly_rows": shift_rows,
                "random_seed": 42,
            },
        )
        assert resp_shift.status_code == 200, resp_shift.text
        shift_attrs = resp_shift.json()["attributions"]
        assert shift_attrs[0]["node"] == "D"
        assert math.isclose(sum(item["share"] for item in shift_attrs), 1.0, abs_tol=1e-3)

        # Cyclic DAG rejected
        resp_cycle = await client.post(
            "/causal/rca",
            headers=_auth_headers(),
            json={
                "run_kind": "RCA_ANOMALY",
                "dag_edges": [{"src": "A", "dst": "B"}, {"src": "B", "dst": "A"}],
                "target_node": "B",
                "baseline_rows": baseline_rows,
                "anomaly_rows": anomaly_rows,
            },
        )
        assert resp_cycle.status_code == 400


@pytest.mark.asyncio
async def test_pyagrum_influence_diagram_meu(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    diagram_spec = {
        "chance_nodes": [
            {
                "name": "weather",
                "states": ["sun", "rain"],
                "cpt": [0.7, 0.3],
            }
        ],
        "decision_nodes": [
            {
                "name": "umbrella",
                "states": ["take", "leave"],
                "parents": ["weather"],
            }
        ],
        "utility_nodes": [
            {
                "name": "util",
                "parents": ["weather", "umbrella"],
                "table": {
                    "entries": [
                        {"weather": "sun", "umbrella": "take", "value": 5.0},
                        {"weather": "sun", "umbrella": "leave", "value": 10.0},
                        {"weather": "rain", "umbrella": "take", "value": 4.0},
                        {"weather": "rain", "umbrella": "leave", "value": -10.0},
                    ]
                },
            }
        ],
    }

    transport = ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        # With perfect observation of weather, EU = 0.7*10 + 0.3*4 = 8.2
        resp = await client.post(
            "/causal/influence-diagram",
            headers=_auth_headers(),
            json={"diagram_spec": diagram_spec, "evidence": {}},
        )
        assert resp.status_code == 200, resp.text
        data = resp.json()
        assert math.isclose(data["max_expected_utility"], 8.2, rel_tol=1e-4)
        assert len(data["policies"]) == 1

        # With rain evidence -> must take umbrella (EU = 4.0)
        resp_rain = await client.post(
            "/causal/influence-diagram",
            headers=_auth_headers(),
            json={"diagram_spec": diagram_spec, "evidence": {"weather": "rain"}},
        )
        assert resp_rain.status_code == 200, resp_rain.text
        rain_data = resp_rain.json()
        assert math.isclose(rain_data["max_expected_utility"], 4.0, rel_tol=1e-4)
        assert rain_data["policies"][0]["recommended_state"] == "take"
        assert rain_data["policies"][0]["state_utilities"]["take"] == 4.0
        assert rain_data["policies"][0]["state_utilities"]["leave"] == -10.0


@pytest.mark.asyncio
async def test_optimize_solvers_all_kinds_and_infeasible(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    u1 = "11111111-1111-1111-1111-111111111111"
    u2 = "22222222-2222-2222-2222-222222222222"

    transport = ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        # 1. ORTOOLS_CPSAT feasible + binding
        resp_cp = await client.post(
            "/optimize/solve",
            headers=_auth_headers(),
            json={
                "name": "cpsat_schedule",
                "solver_kind": "ORTOOLS_CPSAT",
                "objective": {"metric_key": "dispatch", "direction": "MINIMIZE"},
                "variables": [
                    {
                        "target_node_id": u1,
                        "metric_key": "dispatch",
                        "mode": "ABSOLUTE",
                        "min_value": 0,
                        "max_value": 10,
                        "step_size": 1,
                    },
                    {
                        "target_node_id": u2,
                        "metric_key": "dispatch",
                        "mode": "ABSOLUTE",
                        "min_value": 0,
                        "max_value": 10,
                        "step_size": 1,
                    },
                ],
                "constraints": [
                    {
                        "id": "min_total",
                        "op": "GTE",
                        "threshold": 8,
                        "coefficients": [1.0, 1.0],
                    },
                    {
                        "id": "u1_cap",
                        "op": "LTE",
                        "threshold": 3,
                        "coefficients": [1.0, 0.0],
                    },
                ],
                "solver_payload": {"objective_coeffs": [2.0, 5.0]},
            },
        )
        assert resp_cp.status_code == 200, resp_cp.text
        cp_data = resp_cp.json()
        assert cp_data["status"] == "OPTIMAL"
        # x1=3, x2=5 -> 2*3 + 5*5 = 31
        assert math.isclose(cp_data["objective_value"], 31.0, abs_tol=1e-4)
        assert len(cp_data["proposed_actions"]) == 2
        assert "min_total" in cp_data["binding_constraints"]

        # 2. ORTOOLS_CPSAT INFEASIBLE -> never fabricates actions
        resp_cp_inf = await client.post(
            "/optimize/solve",
            headers=_auth_headers(),
            json={
                "name": "cpsat_infeasible",
                "solver_kind": "ORTOOLS_CPSAT",
                "objective": {"metric_key": "dispatch", "direction": "MINIMIZE"},
                "variables": [
                    {
                        "target_node_id": u1,
                        "metric_key": "dispatch",
                        "mode": "ABSOLUTE",
                        "min_value": 0,
                        "max_value": 10,
                    }
                ],
                "constraints": [
                    {"id": "c_min", "op": "GTE", "threshold": 8, "coefficients": [1.0]},
                    {"id": "c_max", "op": "LTE", "threshold": 3, "coefficients": [1.0]},
                ],
            },
        )
        assert resp_cp_inf.status_code == 200, resp_cp_inf.text
        cp_inf = resp_cp_inf.json()
        assert cp_inf["status"] == "INFEASIBLE"
        assert cp_inf["proposed_actions"] == []
        assert set(cp_inf["diagnostics_json"]["minimal_conflicting_constraints"]) == {
            "c_min",
            "c_max",
        }

        # 3. ORTOOLS_VRP feasible + capacity infeasible
        resp_vrp = await client.post(
            "/optimize/solve",
            headers=_auth_headers(),
            json={
                "name": "med_vrp",
                "solver_kind": "ORTOOLS_VRP",
                "objective": {"metric_key": "route_vehicle", "direction": "MINIMIZE"},
                "solver_payload": {
                    "distance_matrix": [
                        [0, 10, 15, 20],
                        [10, 0, 35, 25],
                        [15, 35, 0, 30],
                        [20, 25, 30, 0],
                    ],
                    "num_vehicles": 2,
                    "depot": 0,
                    "demands": [0, 3, 4, 3],
                    "vehicle_capacities": [6, 6],
                    "time_windows": [[0, 100], [5, 50], [10, 60], [15, 80]],
                    "node_ids": ["depot", u1, u2, "33333333-3333-3333-3333-333333333333"],
                },
            },
        )
        assert resp_vrp.status_code == 200, resp_vrp.text
        vrp_data = resp_vrp.json()
        assert vrp_data["status"] in {"OPTIMAL", "FEASIBLE"}
        assert len(vrp_data["proposed_actions"]) == 3
        assert len(vrp_data["diagnostics_json"]["routes"]) == 2

        resp_vrp_inf = await client.post(
            "/optimize/solve",
            headers=_auth_headers(),
            json={
                "name": "med_vrp_inf",
                "solver_kind": "ORTOOLS_VRP",
                "objective": {"metric_key": "route_vehicle", "direction": "MINIMIZE"},
                "solver_payload": {
                    "distance_matrix": [[0, 10], [10, 0]],
                    "num_vehicles": 1,
                    "depot": 0,
                    "demands": [0, 10],
                    "vehicle_capacities": [5],
                },
            },
        )
        assert resp_vrp_inf.status_code == 200
        assert resp_vrp_inf.json()["status"] == "INFEASIBLE"
        assert resp_vrp_inf.json()["proposed_actions"] == []

        # 4. HIGHS_MIP LP with shadow prices + infeasible conflict detection
        resp_highs = await client.post(
            "/optimize/solve",
            headers=_auth_headers(),
            json={
                "name": "highs_credit",
                "solver_kind": "HIGHS_MIP",
                "objective": {"metric_key": "credit_limit", "direction": "MAXIMIZE"},
                "variables": [
                    {
                        "target_node_id": u1,
                        "metric_key": "credit_limit",
                        "mode": "ABSOLUTE",
                        "min_value": 0.0,
                        "max_value": 100.0,
                    },
                    {
                        "target_node_id": u2,
                        "metric_key": "credit_limit",
                        "mode": "ABSOLUTE",
                        "min_value": 0.0,
                        "max_value": 100.0,
                    },
                ],
                "constraints": [
                    {
                        "id": "risk_budget",
                        "op": "LTE",
                        "threshold": 60.0,
                        "coefficients": [1.0, 2.0],
                    },
                    {
                        "id": "slack_cap",
                        "op": "LTE",
                        "threshold": 500.0,
                        "coefficients": [1.0, 1.0],
                    },
                ],
                "solver_payload": {"objective_coeffs": [3.0, 4.0]},
            },
        )
        assert resp_highs.status_code == 200, resp_highs.text
        h_data = resp_highs.json()
        assert h_data["status"] == "OPTIMAL"
        # x1=60, x2=0 -> obj = 180
        assert math.isclose(h_data["objective_value"], 180.0, abs_tol=1e-4)
        assert "risk_budget" in h_data["binding_constraints"]
        assert "risk_budget" in h_data["shadow_prices"]

        resp_highs_inf = await client.post(
            "/optimize/solve",
            headers=_auth_headers(),
            json={
                "name": "highs_inf",
                "solver_kind": "HIGHS_MIP",
                "objective": {"metric_key": "credit_limit", "direction": "MINIMIZE"},
                "variables": [
                    {
                        "target_node_id": u1,
                        "metric_key": "credit_limit",
                        "mode": "ABSOLUTE",
                        "min_value": 0.0,
                        "max_value": 10.0,
                    }
                ],
                "constraints": [
                    {"id": "c_low", "op": "GTE", "threshold": 7.0, "coefficients": [1.0]},
                    {"id": "c_high", "op": "LTE", "threshold": 2.0, "coefficients": [1.0]},
                    {"id": "c_ok", "op": "GTE", "threshold": 0.0, "coefficients": [1.0]},
                ],
            },
        )
        assert resp_highs_inf.status_code == 200
        hi_inf = resp_highs_inf.json()
        assert hi_inf["status"] == "INFEASIBLE"
        assert hi_inf["proposed_actions"] == []
        assert "c_low" in hi_inf["diagnostics_json"]["minimal_conflicting_constraints"]
        assert "c_high" in hi_inf["diagnostics_json"]["minimal_conflicting_constraints"]

        # 5. SCIP_MINLP (quadratic integer objective: min (x - 3)^2 = x^2 - 6x + 9)
        resp_scip = await client.post(
            "/optimize/solve",
            headers=_auth_headers(),
            json={
                "name": "scip_quad",
                "solver_kind": "SCIP_MINLP",
                "objective": {"metric_key": "batch_size", "direction": "MINIMIZE"},
                "variables": [
                    {
                        "target_node_id": u1,
                        "metric_key": "batch_size",
                        "mode": "ABSOLUTE",
                        "min_value": 0.0,
                        "max_value": 5.0,
                        "step_size": 1.0,
                    }
                ],
                "solver_payload": {
                    "objective_coeffs": [-6.0],
                    "objective_constant": 9.0,
                    "quadratic_terms": [{"i": 0, "j": 0, "coeff": 1.0}],
                },
            },
        )
        if importlib.util.find_spec("pyscipopt") is None:
            assert resp_scip.status_code == 501, resp_scip.text
            assert resp_scip.json()["error_code"] == "ENGINE_NOT_INSTALLED"
        else:
            assert resp_scip.status_code == 200, resp_scip.text
            scip_data = resp_scip.json()
            assert scip_data["status"] == "OPTIMAL"
            assert math.isclose(scip_data["proposed_actions"][0]["value"], 3.0, abs_tol=1e-4)

        # 6. CASADI_NMPC horizon control
        resp_nmpc = await client.post(
            "/optimize/solve",
            headers=_auth_headers(),
            json={
                "name": "casadi_mpc",
                "solver_kind": "CASADI_NMPC",
                "objective": {
                    "target_node_id": u1,
                    "metric_key": "valve_cmd",
                    "direction": "MINIMIZE",
                },
                "variables": [
                    {
                        "target_node_id": u1,
                        "metric_key": "valve_cmd",
                        "mode": "ABSOLUTE",
                        "min_value": -2.0,
                        "max_value": 2.0,
                    }
                ],
                "solver_payload": {
                    "horizon_steps": 6,
                    "initial_state": [5.0],
                    "target_state": [0.0],
                    "A": [[0.9]],
                    "B": [[1.0]],
                    "nonlinear_decay": 0.01,
                    "Q": 10.0,
                    "R": 0.1,
                    "control_min": -2.0,
                    "control_max": 2.0,
                },
            },
        )
        assert resp_nmpc.status_code == 200, resp_nmpc.text
        nmpc_data = resp_nmpc.json()
        assert nmpc_data["status"] == "OPTIMAL"
        assert len(nmpc_data["proposed_actions"]) == 6
        assert abs(nmpc_data["diagnostics_json"]["final_state"][0]) < 0.25
        assert len(nmpc_data["shadow_prices"]) == 6


def _build_real_fmi2_fmu(fmu_path: Path) -> bool:
    """Compile a minimal genuine FMI 2.0 Co-Simulation FMU with gcc if available."""
    if shutil.which("gcc") is None:
        return False
    import fmpy

    model_id = "firstorder"
    guid = "{12345678-1234-5678-1234-567812345678}"
    c_code = r"""
#include <stdlib.h>
#include <string.h>

typedef void* fmi2Component;
typedef int fmi2Status;
typedef double fmi2Real;
typedef unsigned int fmi2ValueReference;
typedef const char* fmi2String;

typedef struct {
    double k;
    double u;
    double x;
} ModelState;

const char* fmi2GetTypesPlatform(void) { return "default"; }
const char* fmi2GetVersion(void) { return "2.0"; }
fmi2Status fmi2SetDebugLogging(
    fmi2Component c, int l, size_t n, const fmi2String cat[]) { return 0; }

fmi2Component fmi2Instantiate(fmi2String instanceName, int fmuType, fmi2String fmuGUID,
    fmi2String fmuResourceLocation, const void* functions, int visible, int loggingOn) {
    ModelState* s = (ModelState*)calloc(1, sizeof(ModelState));
    s->k = 1.0;
    s->u = 0.0;
    s->x = 0.0;
    return (fmi2Component)s;
}
void fmi2FreeInstance(fmi2Component c) { free(c); }
fmi2Status fmi2SetupExperiment(
    fmi2Component c, int tolDef, double tol, double tStart, int stopDef, double tStop) {
    return 0;
}
fmi2Status fmi2EnterInitializationMode(fmi2Component c) { return 0; }
fmi2Status fmi2ExitInitializationMode(fmi2Component c) { return 0; }
fmi2Status fmi2Terminate(fmi2Component c) { return 0; }
fmi2Status fmi2Reset(fmi2Component c) {
    ModelState* s = (ModelState*)c;
    s->x = 0.0;
    return 0;
}
fmi2Status fmi2SetReal(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr, const fmi2Real value[]) {
    ModelState* s = (ModelState*)c;
    for (size_t i = 0; i < nvr; ++i) {
        if (vr[i] == 0) s->k = value[i];
        else if (vr[i] == 1) s->u = value[i];
        else if (vr[i] == 2) s->x = value[i];
    }
    return 0;
}
fmi2Status fmi2GetReal(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr, fmi2Real value[]) {
    ModelState* s = (ModelState*)c;
    for (size_t i = 0; i < nvr; ++i) {
        if (vr[i] == 0) value[i] = s->k;
        else if (vr[i] == 1) value[i] = s->u;
        else if (vr[i] == 2) value[i] = s->x;
        else value[i] = 0.0;
    }
    return 0;
}
fmi2Status fmi2GetInteger(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr, int value[]) { return 0; }
fmi2Status fmi2GetBoolean(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr, int value[]) { return 0; }
fmi2Status fmi2GetString(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr, fmi2String value[]) { return 0; }
fmi2Status fmi2SetInteger(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr, const int value[]) { return 0; }
fmi2Status fmi2SetBoolean(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr, const int value[]) { return 0; }
fmi2Status fmi2SetString(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr, const fmi2String value[]) {
    return 0;
}
fmi2Status fmi2GetFMUstate(fmi2Component c, void** s) { return 0; }
fmi2Status fmi2SetFMUstate(fmi2Component c, void* s) { return 0; }
fmi2Status fmi2FreeFMUstate(fmi2Component c, void** s) { return 0; }
fmi2Status fmi2SerializedFMUstateSize(fmi2Component c, void* s, size_t* sz) { return 0; }
fmi2Status fmi2SerializeFMUstate(fmi2Component c, void* s, char b[], size_t sz) { return 0; }
fmi2Status fmi2DeSerializeFMUstate(fmi2Component c, const char b[], size_t sz, void** s) {
    return 0;
}
fmi2Status fmi2GetDirectionalDerivative(
    fmi2Component c, const fmi2ValueReference v_ref[], size_t nv,
    const fmi2ValueReference z_ref[], size_t nz, const fmi2Real dv[], fmi2Real dz[]) {
    return 0;
}
fmi2Status fmi2SetRealInputDerivatives(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr,
    const int order[], const fmi2Real value[]) { return 0; }
fmi2Status fmi2GetRealOutputDerivatives(
    fmi2Component c, const fmi2ValueReference vr[], size_t nvr,
    const int order[], fmi2Real value[]) { return 0; }
fmi2Status fmi2CancelStep(fmi2Component c) { return 0; }
fmi2Status fmi2GetStatus(fmi2Component c, int s, int* value) { return 0; }
fmi2Status fmi2GetRealStatus(fmi2Component c, int s, double* value) { return 0; }
fmi2Status fmi2GetIntegerStatus(fmi2Component c, int s, int* value) { return 0; }
fmi2Status fmi2GetBooleanStatus(fmi2Component c, int s, int* value) { return 0; }
fmi2Status fmi2GetStringStatus(fmi2Component c, int s, fmi2String* value) { return 0; }
fmi2Status fmi2DoStep(fmi2Component c, double currentTime, double dt, int noSetFMUStatePrior) {
    ModelState* s = (ModelState*)c;
    int sub = 20;
    double h = dt / sub;
    for (int i = 0; i < sub; ++i) {
        s->x += h * (-s->k * s->x + s->u);
    }
    return 0;
}
"""
    xml = f"""<?xml version="1.0" encoding="UTF-8"?>
<fmiModelDescription
  fmiVersion="2.0"
  modelName="{model_id}"
  guid="{guid}"
  numberOfEventIndicators="0">
  <CoSimulation modelIdentifier="{model_id}" canHandleVariableCommunicationStepSize="true"/>
  <ModelVariables>
    <ScalarVariable name="k" valueReference="0" causality="parameter" variability="tunable">
      <Real start="1.0"/>
    </ScalarVariable>
    <ScalarVariable name="u" valueReference="1" causality="input" variability="continuous">
      <Real start="0.0"/>
    </ScalarVariable>
    <ScalarVariable
      name="y" valueReference="2" causality="output" variability="continuous" initial="exact">
      <Real start="0.0"/>
    </ScalarVariable>
  </ModelVariables>
  <ModelStructure>
    <Outputs>
      <Unknown index="3"/>
    </Outputs>
  </ModelStructure>
</fmiModelDescription>
"""
    with tempfile.TemporaryDirectory() as td:
        td_path = Path(td)
        c_file = td_path / f"{model_id}.c"
        so_file = td_path / f"{model_id}{fmpy.sharedLibraryExtension}"
        c_file.write_text(c_code, encoding="utf-8")
        subprocess.run(
            ["gcc", "-shared", "-fPIC", "-O2", str(c_file), "-o", str(so_file)],
            check=True,
        )
        fmu_path.parent.mkdir(parents=True, exist_ok=True)
        with zipfile.ZipFile(fmu_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("modelDescription.xml", xml)
            zf.write(
                so_file,
                arcname=f"binaries/{fmpy.platform}/{model_id}{fmpy.sharedLibraryExtension}",
            )
    return True


@pytest.mark.asyncio
async def test_fmu_sandbox_security_and_simulation(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    pytest.importorskip("fmpy", reason="optional full-tier engine 'fmpy' not installed")
    tenant_id = "tenant_fmu"
    fmu_dir = tmp_path / "tenants" / tenant_id / "fmu"
    fmu_file = fmu_dir / "firstorder.fmu"
    compiled = _build_real_fmi2_fmu(fmu_file)
    assert compiled, "gcc should be available to build FMI 2.0 test fixture"
    sha_hex = hashlib.sha256(fmu_file.read_bytes()).hexdigest()

    # Build malicious archives inside tenant dir to verify zip bomb & XXE defenses
    bomb_fmu = fmu_dir / "bomb.fmu"
    with zipfile.ZipFile(bomb_fmu, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("big.txt", b"A" * (5 * 1024 * 1024))

    xxe_fmu = fmu_dir / "xxe.fmu"
    with zipfile.ZipFile(xxe_fmu, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.writestr(
            "modelDescription.xml",
            '<?xml version="1.0"?><!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><fmiModelDescription/>',
        )

    transport = ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        # 1. Path traversal -> 403 PERMISSION_DENIED
        for bad_path in ("../../etc/passwd.fmu", "/etc/passwd.fmu", "tenants/other/fmu/a.fmu"):
            r_trav = await client.post(
                "/twin/fmu/simulate",
                headers=_auth_headers(tenant_id),
                json={
                    "model_slug": "firstorder",
                    "storage_rel_path": bad_path,
                    "start_time": 0.0,
                    "stop_time": 1.0,
                    "step_size": 0.1,
                },
            )
            assert r_trav.status_code == 403, (
                f"expected 403 for {bad_path}, got {r_trav.status_code}"
            )
            assert r_trav.json()["error_code"] == "PERMISSION_DENIED"

        # 2. Step limit > 10_000 -> 400 INVALID_ARGUMENT
        r_steps = await client.post(
            "/twin/fmu/simulate",
            headers=_auth_headers(tenant_id),
            json={
                "model_slug": "firstorder",
                "start_time": 0.0,
                "stop_time": 200.0,
                "step_size": 0.01,
            },
        )
        assert r_steps.status_code == 400
        assert r_steps.json()["error_code"] == "INVALID_ARGUMENT"

        # 3. SHA-256 mismatch -> 400 CHECKSUM_MISMATCH
        r_sha = await client.post(
            "/twin/fmu/simulate",
            headers=_auth_headers(tenant_id),
            json={
                "model_slug": "firstorder",
                "sha256_hex": "0" * 64,
                "start_time": 0.0,
                "stop_time": 1.0,
                "step_size": 0.1,
            },
        )
        assert r_sha.status_code == 400
        assert r_sha.json()["error_code"] == "CHECKSUM_MISMATCH"

        # 4. Zip bomb -> 413 ARCHIVE_BOMB
        r_bomb = await client.post(
            "/twin/fmu/simulate",
            headers=_auth_headers(tenant_id),
            json={
                "model_slug": "bomb",
                "start_time": 0.0,
                "stop_time": 1.0,
                "step_size": 0.1,
            },
        )
        assert r_bomb.status_code == 413
        assert r_bomb.json()["error_code"] == "ARCHIVE_BOMB"

        # 5. XXE in modelDescription.xml -> 422 XML_UNSAFE
        r_xxe = await client.post(
            "/twin/fmu/simulate",
            headers=_auth_headers(tenant_id),
            json={
                "model_slug": "xxe",
                "start_time": 0.0,
                "stop_time": 1.0,
                "step_size": 0.1,
            },
        )
        assert r_xxe.status_code == 422
        assert r_xxe.json()["error_code"] == "XML_UNSAFE"

        # 6. Genuine FMI 2.0 co-simulation and temp cleanup check
        before_tmp = set(Path(tempfile.gettempdir()).glob("axpoint_fmu_*"))
        r_sim = await client.post(
            "/twin/fmu/simulate",
            headers=_auth_headers(tenant_id),
            json={
                "model_slug": "firstorder",
                "storage_rel_path": f"tenants/{tenant_id}/fmu/firstorder.fmu",
                "sha256_hex": sha_hex,
                "start_time": 0.0,
                "stop_time": 1.0,
                "step_size": 0.1,
                "start_values": {"k": 1.0},
                "input_series": {"u": [1.0, 1.0]},
                "output_vars": ["y"],
            },
        )
        assert r_sim.status_code == 200, r_sim.text
        sim_body = r_sim.json()
        assert sim_body["fmi_version"] == "2.0"
        assert len(sim_body["timestamps"]) >= 10
        assert math.isclose(sim_body["outputs"]["y"][-1], 1.0 - math.exp(-1.0), abs_tol=0.02)
        after_tmp = set(Path(tempfile.gettempdir()).glob("axpoint_fmu_*"))
        assert after_tmp == before_tmp


@pytest.mark.asyncio
async def test_industry_physics_pack_gating_and_engines(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    grid_spec: dict[str, Any] = {
        "buses": [
            {"id": 0, "vn_kv": 110.0, "min_vm_pu": 0.95, "max_vm_pu": 1.05},
            {"id": 1, "vn_kv": 110.0, "min_vm_pu": 0.95, "max_vm_pu": 1.05},
            {"id": 2, "vn_kv": 110.0, "min_vm_pu": 0.95, "max_vm_pu": 1.05},
        ],
        "ext_grids": [
            {
                "bus": 0,
                "vm_pu": 1.0,
                "min_p_mw": 0.0,
                "max_p_mw": 200.0,
                "cost_per_mw": 50.0,
            }
        ],
        "lines": [
            {
                "from_bus": 0,
                "to_bus": 1,
                "length_km": 10.0,
                "r_ohm_per_km": 0.05,
                "x_ohm_per_km": 0.15,
                "c_nf_per_km": 10.0,
                "max_i_ka": 0.8,
            },
            {
                "from_bus": 1,
                "to_bus": 2,
                "length_km": 10.0,
                "r_ohm_per_km": 0.05,
                "x_ohm_per_km": 0.15,
                "c_nf_per_km": 10.0,
                "max_i_ka": 0.8,
            },
            {
                "from_bus": 0,
                "to_bus": 2,
                "length_km": 12.0,
                "r_ohm_per_km": 0.05,
                "x_ohm_per_km": 0.15,
                "c_nf_per_km": 10.0,
                "max_i_ka": 0.8,
            },
        ],
        "loads": [{"bus": 2, "p_mw": 30.0, "q_mvar": 5.0}],
        "gens": [
            {
                "bus": 1,
                "p_mw": 10.0,
                "vm_pu": 1.0,
                "min_p_mw": 0.0,
                "max_p_mw": 40.0,
                "cost_per_mw": 20.0,
            }
        ],
        "n_minus_1": True,
    }

    transport = ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        # 1. Missing headers -> 403 PACK_DISABLED
        r_nohdr = await client.post(
            "/twin/industry/run",
            headers=_auth_headers(),
            json={
                "pack_id": "power_grid",
                "engine_kind": "PANDAPOWER_AC_PF",
                "spec_json": grid_spec,
            },
        )
        assert r_nohdr.status_code == 403
        assert r_nohdr.json()["error_code"] == "PACK_DISABLED"

        # 2. Explicitly disabled X-AxPoint-Pack-Enabled: false -> 403 PACK_DISABLED
        r_false = await client.post(
            "/twin/industry/run",
            headers=_auth_headers(
                extra={
                    "X-AxPoint-Pack-Enabled": "false",
                    "X-AxPoint-Enabled-Pack": "power_grid",
                }
            ),
            json={
                "pack_id": "power_grid",
                "engine_kind": "PANDAPOWER_AC_PF",
                "spec_json": grid_spec,
            },
        )
        assert r_false.status_code == 403
        assert r_false.json()["error_code"] == "PACK_DISABLED"

        # 3. Mismatched pack -> 403 PACK_DISABLED
        r_mismatch = await client.post(
            "/twin/industry/run",
            headers=_auth_headers(
                extra={
                    "X-AxPoint-Pack-Enabled": "true",
                    "X-AxPoint-Enabled-Pack": "semi_supply",
                }
            ),
            json={
                "pack_id": "power_grid",
                "engine_kind": "PANDAPOWER_AC_PF",
                "spec_json": grid_spec,
            },
        )
        assert r_mismatch.status_code == 403
        assert r_mismatch.json()["error_code"] == "PACK_DISABLED"

        # 4. PANDAPOWER_AC_PF with N-1 contingency
        r_ac = await client.post(
            "/twin/industry/run",
            headers=_auth_headers(
                extra={
                    "X-AxPoint-Pack-Enabled": "true",
                    "X-AxPoint-Enabled-Pack": "power_grid",
                }
            ),
            json={
                "pack_id": "power_grid",
                "engine_kind": "PANDAPOWER_AC_PF",
                "spec_json": grid_spec,
            },
        )
        if importlib.util.find_spec("pandapower") is None:
            assert r_ac.status_code == 501, r_ac.text
            assert r_ac.json()["error_code"] == "ENGINE_NOT_INSTALLED"
        else:
            assert r_ac.status_code == 200, r_ac.text
            ac_res = r_ac.json()
            assert ac_res["converged"] is True
            assert len(ac_res["result_json"]["bus_vm_pu"]) == 3
            assert len(ac_res["result_json"]["n_minus_1_contingencies"]) == 3

        # 5. PANDAPOWER_DC_OPF dispatches cheaper gen at bus 1
        r_opf = await client.post(
            "/twin/industry/run",
            headers=_auth_headers(extra={"X-AxPoint-Enabled-Pack": "power_grid"}),
            json={
                "pack_id": "power_grid",
                "engine_kind": "PANDAPOWER_DC_OPF",
                "spec_json": grid_spec,
            },
        )
        if importlib.util.find_spec("pandapower") is None:
            assert r_opf.status_code == 501, r_opf.text
            assert r_opf.json()["error_code"] == "ENGINE_NOT_INSTALLED"
        else:
            assert r_opf.status_code == 200, r_opf.text
            opf_res = r_opf.json()
            assert opf_res["converged"] is True
            assert opf_res["result_json"]["gen_p_mw"][0] >= 29.0

        # 6. PYSD_ODE stock-flow integration
        r_sd = await client.post(
            "/twin/industry/run",
            headers=_auth_headers(
                extra={
                    "X-AxPoint-Pack-Enabled": "true",
                    "X-AxPoint-Enabled-Pack": "semi_supply",
                }
            ),
            json={
                "pack_id": "semi_supply",
                "engine_kind": "PYSD_ODE",
                "spec_json": {
                    "stocks": {
                        "Inventory": {"initial": 100.0, "inflow": "Production", "outflow": "Demand"}
                    },
                    "constants": {"Production": 10.0, "Demand": 12.0},
                    "initial_time": 0.0,
                    "final_time": 10.0,
                    "time_step": 1.0,
                },
            },
        )
        if importlib.util.find_spec("pysd") is None:
            assert r_sd.status_code == 501, r_sd.text
            assert r_sd.json()["error_code"] == "ENGINE_NOT_INSTALLED"
        else:
            assert r_sd.status_code == 200, r_sd.text
            sd_res = r_sd.json()
            assert sd_res["converged"] is True
            assert math.isclose(
                sd_res["result_json"]["final_values"]["Inventory"], 80.0, abs_tol=1e-4
            )

        # 7. SIMPY_DES discrete-event queue bottleneck detection
        r_des = await client.post(
            "/twin/industry/run",
            headers=_auth_headers(extra={"X-AxPoint-Pack-Enabled": "manufacturing"}),
            json={
                "pack_id": "manufacturing",
                "engine_kind": "SIMPY_DES",
                "random_seed": 42,
                "spec_json": {
                    "horizon_time": 300.0,
                    "interarrival_mean": 4.2,
                    "stations": [
                        {"name": "prep", "capacity": 2, "service_time_mean": 1.5},
                        {"name": "bottleneck_etch", "capacity": 1, "service_time_mean": 4.0},
                    ],
                },
            },
        )
        if importlib.util.find_spec("simpy") is None:
            assert r_des.status_code == 501, r_des.text
            assert r_des.json()["error_code"] == "ENGINE_NOT_INSTALLED"
        else:
            assert r_des.status_code == 200, r_des.text
            des_res = r_des.json()
            assert des_res["converged"] is True
            assert des_res["result_json"]["completed_jobs"] > 20
            assert des_res["result_json"]["bottleneck_station"] == "bottleneck_etch"


@pytest.mark.asyncio
async def test_industry_physics_vensim_mdl_and_pandapower_hardening(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from security import SidecarError
    from twin.industry_physics import _validate_generated_pysd_ast

    monkeypatch.setenv("AXPOINT_INTERNAL_TOKEN", TEST_TOKEN)
    monkeypatch.setenv("AXPOINT_DATA_ROOT", str(tmp_path))
    monkeypatch.delenv("AXPOINT_LAKE_CATALOG_DSN", raising=False)

    # 1. Generated PySD AST verifier rejects arbitrary imports, dunder escapes, Path I/O, NFKC
    for malicious_py in (
        "import os\nx = os.system('id')\n",
        "from pysd.py_backend.external import ExtData\n",
        "def f():\n    return ().__class__.__mro__\n",
        "from pathlib import Path\nx = Path('/etc/passwd').read_text()\n",
        "def f():\n    return eval('1+1')\n",
        "def f():\n    return \uff45\uff56\uff41\uff4c('1+1')\n",
    ):
        with pytest.raises(SidecarError) as exc_info:
            _validate_generated_pysd_ast(malicious_py)
        assert exc_info.value.status_code == 400

    valid_customer_mdl = """{UTF-8}
Inventory = INTEG ( Production - Demand, 100 )
~ Units
~ 客户原始 Vensim 模型 |

Production = SMOOTH( Target Production, 2 )
~ Units/Day
~ |

Target Production = IF THEN ELSE( Inventory < 80, 15, Base Target ) + STEP( 2, 5 )
~ Units/Day
~ |

Base Target = 10
~ Units/Day
~ |

Demand = MAX( 0, 12 * EXP( -0.01 * Time ) ) + ZIDZ( 1, 2 )
~ Units/Day
~ |

FINAL TIME = 10
~ Day
~ |

INITIAL TIME = 0
~ Day
~ |

SAVEPER = TIME STEP
~ Day
~ |

TIME STEP = 1
~ Day
~ |

\\\\---/// Sketch information - do not modify anything except names
V300  Do not put anything below this section - it will be ignored
"""

    xls_exfil_mdl = """{UTF-8}
Secret = GET XLS DATA('/etc/passwd', 'Sheet1', '1', 'A1')
~
~ |
FINAL TIME = 10
~
~ |
INITIAL TIME = 0
~
~ |
SAVEPER = TIME STEP
~
~ |
TIME STEP = 1
~
~ |
"""

    dos_mdl = """{UTF-8}
Inventory = INTEG ( 1, 0 )
~
~ |
FINAL TIME = 1000
~
~ |
INITIAL TIME = 0
~
~ |
SAVEPER = TIME STEP
~
~ |
TIME STEP = 0.001
~
~ |
"""

    transport = ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        sd_hdrs = _auth_headers(
            extra={"X-AxPoint-Pack-Enabled": "true", "X-AxPoint-Enabled-Pack": "semi_supply"}
        )
        # 2. Valid customer raw vensim_mdl executes safely with params override
        r_base = await client.post(
            "/twin/industry/run",
            headers=sd_hdrs,
            json={
                "pack_id": "semi_supply",
                "engine_kind": "PYSD_ODE",
                "spec_json": {"vensim_mdl": valid_customer_mdl},
            },
        )
        if importlib.util.find_spec("pysd") is None:
            assert r_base.status_code == 501, r_base.text
            assert r_base.json()["error_code"] == "ENGINE_NOT_INSTALLED"
        else:
            assert r_base.status_code == 200, r_base.text
            base_inv = r_base.json()["result_json"]["final_values"]["Inventory"]

            r_ok = await client.post(
                "/twin/industry/run",
                headers=sd_hdrs,
                json={
                    "pack_id": "semi_supply",
                    "engine_kind": "PYSD_ODE",
                    "spec_json": {"vensim_mdl": valid_customer_mdl, "params": {"Base Target": 14}},
                },
            )
            assert r_ok.status_code == 200, r_ok.text
            ok_body = r_ok.json()
            assert ok_body["converged"] is True
            assert ok_body["result_json"]["timestamps"][-1] == 10.0
            assert ok_body["result_json"]["final_values"]["Inventory"] > base_inv

            # 3. External file read via GET XLS DATA rejected before execution
            r_xls = await client.post(
                "/twin/industry/run",
                headers=sd_hdrs,
                json={
                    "pack_id": "semi_supply",
                    "engine_kind": "PYSD_ODE",
                    "spec_json": {"vensim_mdl": xls_exfil_mdl},
                },
            )
            assert r_xls.status_code == 400
            assert r_xls.json()["error_code"] == "INVALID_ARGUMENT"

            # 4. Raw vensim_mdl step-count DoS rejected
            r_dos = await client.post(
                "/twin/industry/run",
                headers=sd_hdrs,
                json={
                    "pack_id": "semi_supply",
                    "engine_kind": "PYSD_ODE",
                    "spec_json": {"vensim_mdl": dos_mdl},
                },
            )
            assert r_dos.status_code == 400
            assert r_dos.json()["error_code"] == "INVALID_ARGUMENT"

        # 5. pandapower preset allowlist rejects non-allowlisted symbols & accepts case4gs
        pg_hdrs = _auth_headers(
            extra={"X-AxPoint-Pack-Enabled": "true", "X-AxPoint-Enabled-Pack": "power_grid"}
        )
        has_pandapower = importlib.util.find_spec("pandapower") is not None
        for bad_preset in ("sorted_from_json", "__init__", "os"):
            r_bad_pp = await client.post(
                "/twin/industry/run",
                headers=pg_hdrs,
                json={
                    "pack_id": "power_grid",
                    "engine_kind": "PANDAPOWER_AC_PF",
                    "spec_json": {"preset": bad_preset},
                },
            )
            if has_pandapower:
                assert r_bad_pp.status_code == 400
                assert r_bad_pp.json()["error_code"] == "INVALID_ARGUMENT"
            else:
                assert r_bad_pp.status_code == 501, r_bad_pp.text
                assert r_bad_pp.json()["error_code"] == "ENGINE_NOT_INSTALLED"

        r_ok_pp = await client.post(
            "/twin/industry/run",
            headers=pg_hdrs,
            json={
                "pack_id": "power_grid",
                "engine_kind": "PANDAPOWER_AC_PF",
                "spec_json": {"preset": "case4gs"},
            },
        )
        if has_pandapower:
            assert r_ok_pp.status_code == 200, r_ok_pp.text
            assert r_ok_pp.json()["converged"] is True
        else:
            assert r_ok_pp.status_code == 501, r_ok_pp.text
            assert r_ok_pp.json()["error_code"] == "ENGINE_NOT_INSTALLED"

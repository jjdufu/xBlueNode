from __future__ import annotations

import time
from typing import Any

import casadi as ca
import numpy as np

from optimize._common import build_axsim_action, parse_constraints, resolve_objective_coeffs
from optimize.mip_solver import _diagnose_highs_conflicts
from schemas import OptimizeSolveRequest, OptimizeSolveResponse
from security import SidecarError


def _solve_trajectory_nmpc(req: OptimizeSolveRequest, t0: float) -> OptimizeSolveResponse:
    payload = req.solver_payload
    horizon = int(payload.get("horizon_steps", 10))
    if horizon < 1 or horizon > 200:
        raise SidecarError(400, "INVALID_ARGUMENT", "NMPC horizon_steps must be in [1, 200]")

    x0 = np.asarray(payload["initial_state"], dtype=float).reshape(-1)
    n_x = int(x0.size)
    x_ref = np.asarray(payload.get("target_state", np.zeros(n_x)), dtype=float).reshape(-1)
    if x_ref.size != n_x:
        raise SidecarError(400, "INVALID_ARGUMENT", "target_state dimension != initial_state")

    a_mat = np.asarray(payload.get("A", np.eye(n_x)), dtype=float)
    b_raw = payload.get("B")
    if b_raw is not None:
        b_mat = np.asarray(b_raw, dtype=float)
        if b_mat.ndim == 1:
            b_mat = b_mat.reshape(n_x, 1)
    else:
        b_mat = np.eye(n_x)
    n_u = int(b_mat.shape[1])

    q_weight = float(payload.get("Q", 10.0))
    r_weight = float(payload.get("R", 0.1))
    nl_decay = float(payload.get("nonlinear_decay", 0.0))

    u_min = float(
        payload.get(
            "control_min",
            min((v.min_value for v in req.variables), default=-10.0),
        )
    )
    u_max = float(
        payload.get(
            "control_max",
            max((v.max_value for v in req.variables), default=10.0),
        )
    )
    x_min = payload.get("state_min")
    x_max = payload.get("state_max")

    if u_min > u_max:
        raise SidecarError(400, "INVALID_ARGUMENT", "control_min > control_max")

    opti = ca.Opti()
    x_var = opti.variable(n_x, horizon + 1)
    u_var = opti.variable(n_u, horizon)

    opti.subject_to(x_var[:, 0] == x0)

    obj: Any = 0
    dyn_duals: list[tuple[str, Any]] = []
    for t in range(horizon):
        x_t = x_var[:, t]
        u_t = u_var[:, t]
        x_next = a_mat @ x_t + b_mat @ u_t
        if abs(nl_decay) > 1e-12:
            x_next = x_next - nl_decay * (x_t * x_t)
        c_dyn = x_var[:, t + 1] == x_next
        opti.subject_to(c_dyn)
        dyn_duals.append((f"dynamics_step_{t}", c_dyn))

        opti.subject_to(opti.bounded(u_min, u_t, u_max))
        if x_min is not None:
            opti.subject_to(x_var[:, t + 1] >= float(x_min))
        if x_max is not None:
            opti.subject_to(x_var[:, t + 1] <= float(x_max))

        dx = x_var[:, t + 1] - x_ref
        obj = obj + q_weight * ca.sumsqr(dx) + r_weight * ca.sumsqr(u_t)

    opti.minimize(obj)
    opti.solver(
        "ipopt",
        {
            "print_time": 0,
            "ipopt.print_level": 0,
            "ipopt.max_cpu_time": float(min(60, max(1, req.time_limit_sec))),
        },
    )

    try:
        sol = opti.solve()
    except RuntimeError as exc:
        duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
        conflicts = ["state_control_bounds_or_dynamics_conflict"]
        return OptimizeSolveResponse(
            status="INFEASIBLE",
            proposed_actions=[],
            binding_constraints=conflicts,
            diagnostics_json={
                "solver": "CASADI_NMPC",
                "minimal_conflicting_constraints": conflicts,
                "ipopt_error": str(exc),
            },
            duration_ms=duration_ms,
        )

    u_sol = np.asarray(sol.value(u_var), dtype=float).reshape(n_u, horizon)
    x_sol = np.asarray(sol.value(x_var), dtype=float).reshape(n_x, horizon + 1)
    obj_val = float(sol.value(obj))

    proposed: list[dict[str, Any]] = []
    if req.variables:
        for t in range(horizon):
            for u_i in range(n_u):
                var_template = req.variables[u_i % len(req.variables)]
                proposed.append(
                    {
                        "target_node_id": var_template.target_node_id,
                        "metric_key": var_template.metric_key,
                        "mode": var_template.mode,
                        "value": round(float(u_sol[u_i, t]), 6),
                        "at_step": t,
                        **(
                            {"delta_ratio": round(float(u_sol[u_i, t]), 6)}
                            if var_template.mode == "RATIO"
                            else {}
                        ),
                    }
                )
    else:
        target_node = req.objective.target_node_id or "00000000-0000-0000-0000-000000000000"
        for t in range(horizon):
            for u_i in range(n_u):
                proposed.append(
                    {
                        "target_node_id": target_node,
                        "metric_key": f"{req.objective.metric_key}_{u_i}"
                        if n_u > 1
                        else req.objective.metric_key,
                        "mode": "ABSOLUTE",
                        "value": round(float(u_sol[u_i, t]), 6),
                        "at_step": t,
                    }
                )

    binding: list[str] = []
    for t in range(horizon):
        if np.any(np.abs(u_sol[:, t] - u_min) <= 1e-4) or np.any(
            np.abs(u_sol[:, t] - u_max) <= 1e-4
        ):
            binding.append(f"control_bounds_step_{t}")

    shadow_prices: dict[str, float] = {}
    for cname, expr in dyn_duals:
        try:
            lam = np.asarray(sol.value(opti.dual(expr)), dtype=float).reshape(-1)
            shadow_prices[cname] = round(float(lam[0]), 6)
        except Exception:
            pass

    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return OptimizeSolveResponse(
        status="OPTIMAL",
        objective_value=round(obj_val, 6),
        optimality_gap=0.0,
        proposed_actions=proposed,
        binding_constraints=binding,
        shadow_prices=shadow_prices,
        diagnostics_json={
            "solver": "CASADI_NMPC",
            "horizon_steps": horizon,
            "final_state": [round(float(v), 6) for v in x_sol[:, -1]],
            "state_trajectory": [
                [round(float(v), 6) for v in x_sol[:, t]] for t in range(horizon + 1)
            ],
            "control_trajectory": [
                [round(float(v), 6) for v in u_sol[:, t]] for t in range(horizon)
            ],
        },
        duration_ms=duration_ms,
    )


def solve_casadi_nmpc(req: OptimizeSolveRequest) -> OptimizeSolveResponse:
    """Solve nonlinear MPC trajectory or general NLP using CasADi + IPOPT."""
    t0 = time.perf_counter()
    if "initial_state" in req.solver_payload:
        return _solve_trajectory_nmpc(req, t0)

    if not req.variables:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "CASADI_NMPC requires variables or solver_payload.initial_state",
        )

    for var in req.variables:
        if var.min_value > var.max_value:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"variable {var.target_node_id}:{var.metric_key} min_value > max_value",
            )

    obj_coeffs = resolve_objective_coeffs(req)
    constraints = parse_constraints(req)

    opti = ca.Opti()
    x_vars = [opti.variable() for _ in req.variables]
    for i, var in enumerate(req.variables):
        opti.subject_to(opti.bounded(float(var.min_value), x_vars[i], float(var.max_value)))
        mid = 0.5 * (float(var.min_value) + float(var.max_value))
        opti.set_initial(x_vars[i], mid)

    cons_refs: list[tuple[str, Any, float]] = []
    for con in constraints:
        expr = sum(float(c) * x_vars[i] for i, c in enumerate(con.coeffs) if abs(c) > 1e-12)
        if con.op == "GTE":
            c_ref = expr >= con.rhs
        elif con.op == "LTE":
            c_ref = expr <= con.rhs
        else:
            c_ref = expr == con.rhs
        opti.subject_to(c_ref)
        cons_refs.append((con.cid, c_ref, con.rhs))

    obj_expr: Any = float(req.solver_payload.get("objective_constant", 0.0))
    for i, c in enumerate(obj_coeffs):
        if abs(c) > 1e-12:
            obj_expr = obj_expr + float(c) * x_vars[i]

    quad_terms = req.solver_payload.get("quadratic_terms", [])
    if isinstance(quad_terms, list):
        for term in quad_terms:
            i = int(term["i"])
            j = int(term["j"])
            w = float(term["coeff"])
            obj_expr = obj_expr + w * x_vars[i] * x_vars[j]

    if req.objective.direction == "MAXIMIZE":
        opti.minimize(-obj_expr)
    else:
        opti.minimize(obj_expr)

    opti.solver(
        "ipopt",
        {
            "print_time": 0,
            "ipopt.print_level": 0,
            "ipopt.max_cpu_time": float(min(60, max(1, req.time_limit_sec))),
        },
    )

    try:
        sol = opti.solve()
    except RuntimeError as exc:
        duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
        conflicts = (
            _diagnose_highs_conflicts(req, constraints) if constraints else ["domain_infeasible"]
        )
        return OptimizeSolveResponse(
            status="INFEASIBLE",
            proposed_actions=[],
            binding_constraints=conflicts,
            diagnostics_json={
                "solver": "CASADI_NMPC",
                "minimal_conflicting_constraints": conflicts,
                "ipopt_error": str(exc),
            },
            duration_ms=duration_ms,
        )

    sol_vals = [float(sol.value(v)) for v in x_vars]
    proposed = [
        build_axsim_action(var, val) for var, val in zip(req.variables, sol_vals, strict=True)
    ]

    binding: list[str] = []
    shadow_prices: dict[str, float] = {}
    for con, (cid, c_ref, rhs) in zip(constraints, cons_refs, strict=True):
        lhs_val = sum(c * v for c, v in zip(con.coeffs, sol_vals, strict=True))
        if abs(lhs_val - rhs) <= 1e-4:
            binding.append(cid)
        try:
            shadow_prices[cid] = round(float(sol.value(opti.dual(c_ref))), 6)
        except Exception:
            pass

    obj_val = float(sol.value(obj_expr))
    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return OptimizeSolveResponse(
        status="OPTIMAL",
        objective_value=round(obj_val, 6),
        optimality_gap=0.0,
        proposed_actions=proposed,
        binding_constraints=binding,
        shadow_prices=shadow_prices,
        diagnostics_json={"solver": "CASADI_NMPC"},
        duration_ms=duration_ms,
    )

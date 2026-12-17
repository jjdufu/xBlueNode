from __future__ import annotations

import time
from typing import Any, Literal

import highspy

from optimize._common import (
    ParsedConstraint,
    build_axsim_action,
    parse_constraints,
    resolve_objective_coeffs,
)
from schemas import OptimizeSolveRequest, OptimizeSolveResponse, OptimizeStatusLiteral
from security import SidecarError


def _run_slack_pass(
    req: OptimizeSolveRequest,
    constraints: list[ParsedConstraint],
    hard_cids: set[str],
) -> tuple[bool, list[str]]:
    diag = highspy.Highs()  # type: ignore[no-untyped-call]
    diag.setOptionValue("output_flag", False)
    diag.setOptionValue("time_limit", 5.0)
    diag.setOptionValue("random_seed", int(req.random_seed))

    n_vars = len(req.variables)
    for var in req.variables:
        diag.addVar(float(var.min_value), float(var.max_value))

    slack_indices: list[tuple[str, int, int | None]] = []
    for con in constraints:
        row_idx = [i for i, c in enumerate(con.coeffs) if abs(c) > 1e-12]
        row_val = [float(con.coeffs[i]) for i in row_idx]
        if con.cid in hard_cids:
            if con.op == "GTE":
                diag.addRow(con.rhs, highspy.kHighsInf, len(row_idx), row_idx, row_val)
            elif con.op == "LTE":
                diag.addRow(-highspy.kHighsInf, con.rhs, len(row_idx), row_idx, row_val)
            else:
                diag.addRow(con.rhs, con.rhs, len(row_idx), row_idx, row_val)
            continue

        if con.op == "GTE":
            s_idx = diag.getNumCol()
            diag.addVar(0.0, highspy.kHighsInf)
            diag.changeColCost(s_idx, 1.0)
            row_idx.append(s_idx)
            row_val.append(1.0)
            diag.addRow(con.rhs, highspy.kHighsInf, len(row_idx), row_idx, row_val)
            slack_indices.append((con.cid, s_idx, None))
        elif con.op == "LTE":
            s_idx = diag.getNumCol()
            diag.addVar(0.0, highspy.kHighsInf)
            diag.changeColCost(s_idx, 1.0)
            row_idx.append(s_idx)
            row_val.append(-1.0)
            diag.addRow(-highspy.kHighsInf, con.rhs, len(row_idx), row_idx, row_val)
            slack_indices.append((con.cid, s_idx, None))
        else:
            s_pos = diag.getNumCol()
            diag.addVar(0.0, highspy.kHighsInf)
            diag.changeColCost(s_pos, 1.0)
            s_neg = diag.getNumCol()
            diag.addVar(0.0, highspy.kHighsInf)
            diag.changeColCost(s_neg, 1.0)
            row_idx.extend([s_pos, s_neg])
            row_val.extend([1.0, -1.0])
            diag.addRow(con.rhs, con.rhs, len(row_idx), row_idx, row_val)
            slack_indices.append((con.cid, s_pos, s_neg))

    for i in range(n_vars):
        diag.changeColCost(i, 0.0)

    diag.run()
    if diag.getModelStatus() != highspy.HighsModelStatus.kOptimal:
        return False, []
    sol = diag.getSolution()
    slacked: list[str] = []
    if len(sol.col_value) >= diag.getNumCol():
        for cid, s1, s2 in slack_indices:
            v1 = float(sol.col_value[s1])
            v2 = float(sol.col_value[s2]) if s2 is not None else 0.0
            if v1 > 1e-6 or v2 > 1e-6:
                slacked.append(cid)
    return True, slacked


def _diagnose_highs_conflicts(
    req: OptimizeSolveRequest,
    constraints: list[ParsedConstraint],
) -> list[str]:
    """Identify minimal conflicting constraints (IIS) via elastic slack relaxation."""
    if not constraints:
        return []

    ok, repair_set = _run_slack_pass(req, constraints, set())
    if not ok or not repair_set:
        return [c.cid for c in constraints]

    conflict_set: set[str] = set(repair_set)
    # Enforce repair_set as hard to reveal the opposing conflicting constraint(s)
    ok2, counter_set = _run_slack_pass(req, constraints, set(repair_set))
    if ok2 and counter_set:
        conflict_set.update(counter_set)

    return [c.cid for c in constraints if c.cid in conflict_set]


def solve_highs_mip(req: OptimizeSolveRequest) -> OptimizeSolveResponse:
    """Solve continuous LP / mixed-integer LP using HiGHS."""
    t0 = time.perf_counter()
    if not req.variables:
        raise SidecarError(400, "INVALID_ARGUMENT", "HIGHS_MIP requires at least 1 variable")

    for var in req.variables:
        if var.min_value > var.max_value:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"variable {var.target_node_id}:{var.metric_key} min_value > max_value",
            )

    obj_coeffs = resolve_objective_coeffs(req)
    constraints = parse_constraints(req)

    h = highspy.Highs()  # type: ignore[no-untyped-call]
    h.setOptionValue("output_flag", False)
    h.setOptionValue("time_limit", float(min(60, max(1, req.time_limit_sec))))
    h.setOptionValue("threads", int(min(4, max(1, req.num_workers))))
    h.setOptionValue("random_seed", int(req.random_seed))

    raw_int_vars = set(int(i) for i in req.solver_payload.get("integer_vars", []))
    is_mip = False

    for idx, var in enumerate(req.variables):
        h.addVar(float(var.min_value), float(var.max_value))
        h.changeColCost(idx, float(obj_coeffs[idx]))
        if (
            idx in raw_int_vars
            or bool(var.discrete_values)
            or (var.step_size is not None and abs(var.step_size - 1.0) < 1e-9)
        ):
            h.changeColIntegrality(idx, highspy.HighsVarType.kInteger)
            is_mip = True

    if req.objective.direction == "MAXIMIZE":
        h.changeObjectiveSense(highspy.ObjSense.kMaximize)
    else:
        h.changeObjectiveSense(highspy.ObjSense.kMinimize)

    obj_const = float(req.solver_payload.get("objective_constant", 0.0))
    if abs(obj_const) > 1e-12:
        h.changeObjectiveOffset(obj_const)

    row_meta: list[tuple[str, float, float]] = []
    for con in constraints:
        row_idx = [i for i, c in enumerate(con.coeffs) if abs(c) > 1e-12]
        row_val = [float(con.coeffs[i]) for i in row_idx]
        if con.soft:
            s_idx = h.getNumCol()
            h.addVar(0.0, highspy.kHighsInf)
            penalty = float(con.penalty_weight)
            h.changeColCost(
                s_idx, -penalty if req.objective.direction == "MAXIMIZE" else penalty
            )
            if con.op == "GTE":
                row_idx.append(s_idx)
                row_val.append(1.0)
                lb, ub = con.rhs, highspy.kHighsInf
            elif con.op == "LTE":
                row_idx.append(s_idx)
                row_val.append(-1.0)
                lb, ub = -highspy.kHighsInf, con.rhs
            else:
                s2_idx = h.getNumCol()
                h.addVar(0.0, highspy.kHighsInf)
                h.changeColCost(
                    s2_idx, -penalty if req.objective.direction == "MAXIMIZE" else penalty
                )
                row_idx.extend([s_idx, s2_idx])
                row_val.extend([1.0, -1.0])
                lb, ub = con.rhs, con.rhs
            h.addRow(lb, ub, len(row_idx), row_idx, row_val)
            row_meta.append((con.cid, lb, ub))
        else:
            if con.op == "GTE":
                lb, ub = con.rhs, highspy.kHighsInf
            elif con.op == "LTE":
                lb, ub = -highspy.kHighsInf, con.rhs
            else:
                lb, ub = con.rhs, con.rhs
            h.addRow(lb, ub, len(row_idx), row_idx, row_val)
            row_meta.append((con.cid, lb, ub))

    h.run()
    mstatus = h.getModelStatus()
    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))

    if mstatus == highspy.HighsModelStatus.kInfeasible:
        conflicts = _diagnose_highs_conflicts(req, constraints)
        return OptimizeSolveResponse(
            status="INFEASIBLE",
            proposed_actions=[],
            binding_constraints=conflicts,
            diagnostics_json={
                "solver": "HIGHS_MIP",
                "minimal_conflicting_constraints": conflicts,
                "model_status": str(mstatus),
            },
            duration_ms=duration_ms,
        )

    if mstatus == highspy.HighsModelStatus.kTimeLimit:
        return OptimizeSolveResponse(
            status="TIMEOUT",
            proposed_actions=[],
            diagnostics_json={"solver": "HIGHS_MIP", "model_status": str(mstatus)},
            duration_ms=duration_ms,
        )

    if mstatus != highspy.HighsModelStatus.kOptimal:
        return OptimizeSolveResponse(
            status="FAILED",
            proposed_actions=[],
            diagnostics_json={"solver": "HIGHS_MIP", "model_status": str(mstatus)},
            duration_ms=duration_ms,
        )

    sol = h.getSolution()
    info = h.getInfo()
    col_vals = [float(sol.col_value[i]) for i in range(len(req.variables))]
    proposed = [
        build_axsim_action(var, val) for var, val in zip(req.variables, col_vals, strict=True)
    ]

    binding: list[str] = []
    shadow_prices: dict[str, float] = {}
    row_vals = list(sol.row_value)
    row_duals = list(sol.row_dual) if (not is_mip and sol.dual_valid) else []

    for r_i, (cid, lb, ub) in enumerate(row_meta):
        rval = float(row_vals[r_i]) if r_i < len(row_vals) else 0.0
        if (lb > -1e30 and abs(rval - lb) <= 1e-6) or (ub < 1e30 and abs(rval - ub) <= 1e-6):
            binding.append(cid)
        if r_i < len(row_duals):
            shadow_prices[cid] = round(float(row_duals[r_i]), 6)

    obj_val = float(info.objective_function_value)
    gap = float(getattr(info, "mip_gap", 0.0)) if is_mip else 0.0

    return OptimizeSolveResponse(
        status="OPTIMAL",
        objective_value=round(obj_val, 6),
        optimality_gap=round(max(0.0, gap), 6),
        proposed_actions=proposed,
        binding_constraints=binding,
        shadow_prices=shadow_prices,
        diagnostics_json={
            "solver": "HIGHS_MIP",
            "is_mip": is_mip,
            "model_status": str(mstatus),
        },
        duration_ms=duration_ms,
    )


def solve_scip_minlp(req: OptimizeSolveRequest) -> OptimizeSolveResponse:
    """Solve mixed-integer nonlinear optimization using PySCIPOpt (full tier)."""
    t0 = time.perf_counter()
    try:
        import pyscipopt
    except ImportError as exc:
        raise SidecarError(
            501,
            "ENGINE_NOT_INSTALLED",
            "pyscipopt is not installed in this runtime tier",
        ) from exc

    if not req.variables:
        raise SidecarError(400, "INVALID_ARGUMENT", "SCIP_MINLP requires at least 1 variable")

    for var in req.variables:
        if var.min_value > var.max_value:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"variable {var.target_node_id}:{var.metric_key} min_value > max_value",
            )

    obj_coeffs = resolve_objective_coeffs(req)
    constraints = parse_constraints(req)

    model = pyscipopt.Model(req.name or "axpoint_minlp")
    model.hideOutput()
    model.setRealParam("limits/time", float(min(60, max(1, req.time_limit_sec))))
    model.setIntParam("parallel/maxnthreads", int(min(4, max(1, req.num_workers))))
    model.setIntParam("randomization/randomseedshift", int(req.random_seed))

    raw_int_vars = set(int(i) for i in req.solver_payload.get("integer_vars", []))
    scip_vars: list[Any] = []
    for idx, var in enumerate(req.variables):
        is_int = (
            idx in raw_int_vars
            or bool(var.discrete_values)
            or (var.step_size is not None and abs(var.step_size - 1.0) < 1e-9)
        )
        vtype = "INTEGER" if is_int else "CONTINUOUS"
        scip_vars.append(
            model.addVar(
                name=f"x_{idx}",
                vtype=vtype,
                lb=float(var.min_value),
                ub=float(var.max_value),
            )
        )

    for con in constraints:
        expr = sum(
            float(c) * scip_vars[i] for i, c in enumerate(con.coeffs) if abs(c) > 1e-12
        )
        if con.op == "GTE":
            model.addCons(expr >= con.rhs, name=con.cid)
        elif con.op == "LTE":
            model.addCons(expr <= con.rhs, name=con.cid)
        else:
            model.addCons(expr == con.rhs, name=con.cid)

    # Optional quadratic constraints: [{"coeffs": [[i, j, val], ...], "op": "LTE", "rhs": ...}]
    quad_cons = req.solver_payload.get("nonlinear_constraints", [])
    if isinstance(quad_cons, list):
        for q_idx, qc in enumerate(quad_cons):
            if not isinstance(qc, dict):
                continue
            q_terms = qc.get("quadratic_terms", [])
            q_expr: Any = 0.0
            for term in q_terms:
                i = int(term["i"])
                j = int(term["j"])
                w = float(term["coeff"])
                q_expr = q_expr + w * scip_vars[i] * scip_vars[j]
            for l_term in qc.get("linear_terms", []):
                i = int(l_term["i"])
                w = float(l_term["coeff"])
                q_expr = q_expr + w * scip_vars[i]
            q_rhs = float(qc.get("rhs", 0.0))
            q_op = str(qc.get("op", "LTE")).upper()
            q_name = str(qc.get("id", f"nl_cons_{q_idx}"))
            if q_op == "GTE":
                model.addCons(q_expr >= q_rhs, name=q_name)
            elif q_op == "EQ":
                model.addCons(q_expr == q_rhs, name=q_name)
            else:
                model.addCons(q_expr <= q_rhs, name=q_name)

    obj_expr: Any = float(req.solver_payload.get("objective_constant", 0.0))
    for i, c in enumerate(obj_coeffs):
        if abs(c) > 1e-12:
            obj_expr = obj_expr + float(c) * scip_vars[i]

    quad_obj = req.solver_payload.get("quadratic_terms", [])
    has_nonlinear_obj = isinstance(quad_obj, list) and len(quad_obj) > 0
    if has_nonlinear_obj:
        for term in quad_obj:
            i = int(term["i"])
            j = int(term["j"])
            w = float(term["coeff"])
            obj_expr = obj_expr + w * scip_vars[i] * scip_vars[j]

    sense: Literal["minimize", "maximize"] = (
        "maximize" if req.objective.direction == "MAXIMIZE" else "minimize"
    )
    if has_nonlinear_obj:
        epigraph = model.addVar(name="obj_epi", vtype="CONTINUOUS", lb=None, ub=None)
        if sense == "minimize":
            model.addCons(epigraph >= obj_expr, name="epigraph_obj")
        else:
            model.addCons(epigraph <= obj_expr, name="epigraph_obj")
        model.setObjective(epigraph, sense)
    else:
        model.setObjective(obj_expr, sense)

    model.optimize()
    scip_status = str(model.getStatus()).lower()
    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))

    if scip_status == "infeasible":
        conflicts = (
            _diagnose_highs_conflicts(req, constraints)
            if constraints
            else ["nonlinear_domain"]
        )
        return OptimizeSolveResponse(
            status="INFEASIBLE",
            proposed_actions=[],
            binding_constraints=conflicts,
            diagnostics_json={
                "solver": "SCIP_MINLP",
                "minimal_conflicting_constraints": conflicts,
                "scip_status": scip_status,
            },
            duration_ms=duration_ms,
        )

    if model.getNSols() == 0:
        mapped: OptimizeStatusLiteral = "TIMEOUT" if "timelimit" in scip_status else "FAILED"
        return OptimizeSolveResponse(
            status=mapped,
            proposed_actions=[],
            diagnostics_json={"solver": "SCIP_MINLP", "scip_status": scip_status},
            duration_ms=duration_ms,
        )

    sol_vals = [float(model.getVal(v)) for v in scip_vars]
    proposed = [
        build_axsim_action(var, val) for var, val in zip(req.variables, sol_vals, strict=True)
    ]

    binding: list[str] = []
    for con in constraints:
        lhs_val = sum(c * v for c, v in zip(con.coeffs, sol_vals, strict=True))
        if abs(lhs_val - con.rhs) <= 1e-4:
            binding.append(con.cid)

    return OptimizeSolveResponse(
        status="OPTIMAL" if scip_status == "optimal" else "FEASIBLE",
        objective_value=round(float(model.getObjVal()), 6),
        optimality_gap=round(float(model.getGap()), 6),
        proposed_actions=proposed,
        binding_constraints=binding,
        diagnostics_json={"solver": "SCIP_MINLP", "scip_status": scip_status},
        duration_ms=duration_ms,
    )

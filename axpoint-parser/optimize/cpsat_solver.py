from __future__ import annotations

import math
import time
from typing import Any

from ortools.constraint_solver import pywrapcp, routing_enums_pb2
from ortools.sat.python import cp_model

from optimize._common import (
    ParsedConstraint,
    build_axsim_action,
    parse_constraints,
    resolve_objective_coeffs,
)
from schemas import OptimizeSolveRequest, OptimizeSolveResponse, OptimizeStatusLiteral
from security import SidecarError


def _needs_scaling(
    req: OptimizeSolveRequest,
    obj_coeffs: list[float],
    constraints: list[ParsedConstraint],
) -> int:
    for var in req.variables:
        vals = [var.min_value, var.max_value, *var.discrete_values]
        if var.step_size is not None:
            vals.append(var.step_size)
        for v in vals:
            if abs(v - round(v)) > 1e-6:
                return 1000
    for c in obj_coeffs:
        if abs(c - round(c)) > 1e-6:
            return 1000
    for con in constraints:
        if abs(con.rhs - round(con.rhs)) > 1e-6:
            return 1000
        for c in con.coeffs:
            if abs(c - round(c)) > 1e-6:
                return 1000
    return 1


def solve_cpsat(req: OptimizeSolveRequest) -> OptimizeSolveResponse:
    """Solve discrete scheduling / switching optimization with OR-Tools CP-SAT."""
    t0 = time.perf_counter()
    if not req.variables:
        raise SidecarError(400, "INVALID_ARGUMENT", "ORTOOLS_CPSAT requires at least 1 variable")

    for var in req.variables:
        if var.min_value > var.max_value:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"variable {var.target_node_id}:{var.metric_key} min_value > max_value",
            )

    obj_coeffs = resolve_objective_coeffs(req)
    constraints = parse_constraints(req)
    scale = _needs_scaling(req, obj_coeffs, constraints)

    model = cp_model.CpModel()
    cp_vars: list[cp_model.IntVar] = []

    for idx, var in enumerate(req.variables):
        vname = f"x_{idx}"
        if var.discrete_values:
            scaled_vals = sorted({int(round(v * scale)) for v in var.discrete_values})
            cp_var = model.new_int_var_from_domain(
                cp_model.Domain.from_values(scaled_vals), vname
            )
        elif var.step_size is not None and var.step_size > 0.0:
            step = var.step_size
            count = int(math.floor((var.max_value - var.min_value) / step + 1e-9)) + 1
            if 1 <= count <= 10_000:
                grid_vals = sorted(
                    {int(round((var.min_value + k * step) * scale)) for k in range(count)}
                )
                cp_var = model.new_int_var_from_domain(
                    cp_model.Domain.from_values(grid_vals), vname
                )
            else:
                lb = int(math.ceil(var.min_value * scale - 1e-9))
                ub = int(math.floor(var.max_value * scale + 1e-9))
                cp_var = model.new_int_var(lb, ub, vname)
        else:
            lb = int(math.ceil(var.min_value * scale - 1e-9))
            ub = int(math.floor(var.max_value * scale + 1e-9))
            if lb > ub:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"integer domain for {var.target_node_id}:{var.metric_key} is empty",
                )
            cp_var = model.new_int_var(lb, ub, vname)
        cp_vars.append(cp_var)

    # Support optional integer/binary sum constraints in solver_payload (e.g. all_different)
    all_diff_groups = req.solver_payload.get("all_different", [])
    if isinstance(all_diff_groups, list):
        for grp in all_diff_groups:
            if isinstance(grp, list) and len(grp) >= 2:
                model.add_all_different(
                    [cp_vars[int(i)] for i in grp if 0 <= int(i) < len(cp_vars)]
                )

    assumption_to_cid: dict[int, str] = {}
    soft_penalties: list[Any] = []
    max_rhs_scale = scale * scale

    for con in constraints:
        terms = [
            int(round(c * scale)) * cp_vars[i]
            for i, c in enumerate(con.coeffs)
            if abs(c) > 1e-12
        ]
        lhs_expr: Any = sum(terms) if terms else 0
        rhs_int = int(round(con.rhs * max_rhs_scale))

        if con.soft:
            max_slack = max(1_000_000, abs(rhs_int) * 10 + 1000)
            slack = model.new_int_var(0, max_slack, f"slack_{con.cid}")
            if con.op == "GTE":
                model.add(lhs_expr + slack >= rhs_int)
            elif con.op == "LTE":
                model.add(lhs_expr - slack <= rhs_int)
            else:
                slack_neg = model.new_int_var(0, max_slack, f"slack_neg_{con.cid}")
                model.add(lhs_expr + slack - slack_neg == rhs_int)
                soft_penalties.append(int(round(con.penalty_weight)) * slack_neg)
            soft_penalties.append(int(round(con.penalty_weight)) * slack)
        else:
            lit = model.new_bool_var(f"assume_{con.cid}")
            if con.op == "GTE":
                model.add(lhs_expr >= rhs_int).only_enforce_if(lit)
            elif con.op == "LTE":
                model.add(lhs_expr <= rhs_int).only_enforce_if(lit)
            else:
                model.add(lhs_expr == rhs_int).only_enforce_if(lit)
            model.add_assumption(lit)
            assumption_to_cid[lit.index] = con.cid

    obj_terms = [
        int(round(c * scale)) * cp_vars[i]
        for i, c in enumerate(obj_coeffs)
        if abs(c) > 1e-12
    ]
    obj_expr: Any = sum(obj_terms) if obj_terms else 0
    if req.objective.direction == "MAXIMIZE":
        if soft_penalties:
            model.maximize(obj_expr - sum(soft_penalties))
        else:
            model.maximize(obj_expr)
    else:
        if soft_penalties:
            model.minimize(obj_expr + sum(soft_penalties))
        else:
            model.minimize(obj_expr)

    solver = cp_model.CpSolver()
    solver.parameters.max_time_in_seconds = float(min(60, max(1, req.time_limit_sec)))
    solver.parameters.num_search_workers = int(min(4, max(1, req.num_workers)))
    solver.parameters.random_seed = int(req.random_seed)

    status_code = solver.solve(model)
    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))

    if status_code == cp_model.INFEASIBLE:
        raw_conflicts = solver.sufficient_assumptions_for_infeasibility()
        conflict_ids = sorted(
            {
                assumption_to_cid[idx]
                for idx in raw_conflicts
                if idx in assumption_to_cid
            }
        )
        if not conflict_ids:
            conflict_ids = [c.cid for c in constraints if not c.soft]
        return OptimizeSolveResponse(
            status="INFEASIBLE",
            proposed_actions=[],
            binding_constraints=conflict_ids,
            diagnostics_json={
                "solver": "ORTOOLS_CPSAT",
                "minimal_conflicting_constraints": conflict_ids,
                "status_name": solver.status_name(status_code),
            },
            duration_ms=duration_ms,
        )

    if status_code not in {cp_model.OPTIMAL, cp_model.FEASIBLE}:
        mapped_status: OptimizeStatusLiteral = (
            "TIMEOUT" if status_code == cp_model.UNKNOWN else "FAILED"
        )
        return OptimizeSolveResponse(
            status=mapped_status,
            proposed_actions=[],
            diagnostics_json={
                "solver": "ORTOOLS_CPSAT",
                "status_name": solver.status_name(status_code),
            },
            duration_ms=duration_ms,
        )

    sol_vals = [float(solver.value(v)) / scale for v in cp_vars]
    proposed = [
        build_axsim_action(var, val) for var, val in zip(req.variables, sol_vals, strict=True)
    ]

    binding: list[str] = []
    for con in constraints:
        lhs_val = sum(c * v for c, v in zip(con.coeffs, sol_vals, strict=True))
        if abs(lhs_val - con.rhs) <= 1e-4:
            binding.append(con.cid)

    obj_const = float(req.solver_payload.get("objective_constant", 0.0))
    raw_obj_val = sum(c * v for c, v in zip(obj_coeffs, sol_vals, strict=True)) + obj_const
    best_bound = float(solver.best_objective_bound) / (scale * scale) + obj_const
    gap: float | None = None
    if status_code == cp_model.OPTIMAL:
        gap = 0.0
    elif abs(raw_obj_val) > 1e-9:
        gap = abs(raw_obj_val - best_bound) / abs(raw_obj_val)

    return OptimizeSolveResponse(
        status="OPTIMAL" if status_code == cp_model.OPTIMAL else "FEASIBLE",
        objective_value=round(raw_obj_val, 6),
        optimality_gap=round(gap, 6) if gap is not None else None,
        proposed_actions=proposed,
        binding_constraints=binding,
        diagnostics_json={
            "solver": "ORTOOLS_CPSAT",
            "status_name": solver.status_name(status_code),
            "num_branches": solver.num_branches,
            "wall_time": round(float(solver.wall_time), 6),
        },
        duration_ms=duration_ms,
    )


def solve_vrp(req: OptimizeSolveRequest) -> OptimizeSolveResponse:
    """Solve capacitated VRP with optional time windows using OR-Tools Routing."""
    t0 = time.perf_counter()
    payload = req.solver_payload
    dist_matrix = payload.get("distance_matrix") or payload.get("travel_time_matrix")
    if not isinstance(dist_matrix, list) or len(dist_matrix) < 2:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "ORTOOLS_VRP requires solver_payload.distance_matrix with >= 2 locations",
        )

    n_locs = len(dist_matrix)
    int_dist: list[list[int]] = []
    for row in dist_matrix:
        if not isinstance(row, list) or len(row) != n_locs:
            raise SidecarError(400, "INVALID_ARGUMENT", "distance_matrix must be square")
        int_dist.append([max(0, int(round(float(x)))) for x in row])

    num_vehicles = int(payload.get("num_vehicles", 1))
    depot = int(payload.get("depot", 0))
    if num_vehicles < 1 or num_vehicles > 100 or not (0 <= depot < n_locs):
        raise SidecarError(400, "INVALID_ARGUMENT", "invalid num_vehicles or depot index")

    demands_raw = payload.get("demands")
    caps_raw = payload.get("vehicle_capacities")
    tw_raw = payload.get("time_windows")
    service_raw = payload.get("service_times")

    # Pre-check obvious capacity infeasibility to surface clean conflict diagnosis
    conflicts: list[str] = []
    demands: list[int] = []
    caps: list[int] = []
    if demands_raw is not None and caps_raw is not None:
        if len(demands_raw) != n_locs:
            raise SidecarError(400, "INVALID_ARGUMENT", "demands length != distance_matrix size")
        if len(caps_raw) != num_vehicles:
            raise SidecarError(400, "INVALID_ARGUMENT", "vehicle_capacities length != num_vehicles")
        demands = [max(0, int(round(float(d)))) for d in demands_raw]
        caps = [max(0, int(round(float(c)))) for c in caps_raw]
        if sum(demands) > sum(caps):
            conflicts.append("total_demand_exceeds_fleet_capacity")
        max_cap = max(caps) if caps else 0
        for loc_i, dem in enumerate(demands):
            if dem > max_cap:
                conflicts.append(f"node_{loc_i}_demand_exceeds_max_vehicle_capacity")

    time_windows: list[tuple[int, int]] = []
    service_times = [0] * n_locs
    if service_raw is not None:
        if len(service_raw) != n_locs:
            raise SidecarError(400, "INVALID_ARGUMENT", "service_times length mismatch")
        service_times = [max(0, int(round(float(s)))) for s in service_raw]

    if tw_raw is not None:
        if len(tw_raw) != n_locs:
            raise SidecarError(400, "INVALID_ARGUMENT", "time_windows length mismatch")
        for loc_i, tw in enumerate(tw_raw):
            if not isinstance(tw, (list, tuple)) or len(tw) != 2:
                raise SidecarError(400, "INVALID_ARGUMENT", f"invalid time_window at {loc_i}")
            start_t = int(round(float(tw[0])))
            end_t = int(round(float(tw[1])))
            if start_t > end_t:
                conflicts.append(f"invalid_time_window_node_{loc_i}")
            elif int_dist[depot][loc_i] > end_t:
                conflicts.append(f"unreachable_time_window_node_{loc_i}")
            time_windows.append((start_t, end_t))

    if conflicts:
        duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
        return OptimizeSolveResponse(
            status="INFEASIBLE",
            proposed_actions=[],
            binding_constraints=conflicts,
            diagnostics_json={
                "solver": "ORTOOLS_VRP",
                "minimal_conflicting_constraints": conflicts,
            },
            duration_ms=duration_ms,
        )

    manager = pywrapcp.RoutingIndexManager(n_locs, num_vehicles, depot)
    routing = pywrapcp.RoutingModel(manager)

    def distance_callback(from_index: int, to_index: int) -> int:
        from_node = int(manager.IndexToNode(from_index))
        to_node = int(manager.IndexToNode(to_index))
        return int(int_dist[from_node][to_node])

    transit_cb_idx = routing.RegisterTransitCallback(distance_callback)
    routing.SetArcCostEvaluatorOfAllVehicles(transit_cb_idx)

    if demands and caps:
        def demand_callback(from_index: int) -> int:
            return int(demands[int(manager.IndexToNode(from_index))])

        demand_cb_idx = routing.RegisterUnaryTransitCallback(demand_callback)
        routing.AddDimensionWithVehicleCapacity(
            demand_cb_idx,
            0,
            caps,
            True,
            "Capacity",
        )

    if time_windows:
        def time_callback(from_index: int, to_index: int) -> int:
            from_node = int(manager.IndexToNode(from_index))
            to_node = int(manager.IndexToNode(to_index))
            return int(int_dist[from_node][to_node] + service_times[from_node])

        time_cb_idx = routing.RegisterTransitCallback(time_callback)
        horizon = max(end for _, end in time_windows) + sum(service_times) + 1
        routing.AddDimension(
            time_cb_idx,
            horizon,
            horizon,
            False,
            "Time",
        )
        time_dim = routing.GetDimensionOrDie("Time")
        for loc_i, (tw_start, tw_end) in enumerate(time_windows):
            if loc_i == depot:
                continue
            index = manager.NodeToIndex(loc_i)
            time_dim.CumulVar(index).SetRange(tw_start, tw_end)
        for v_id in range(num_vehicles):
            start_idx = routing.Start(v_id)
            time_dim.CumulVar(start_idx).SetRange(time_windows[depot][0], time_windows[depot][1])
            routing.AddVariableMinimizedByFinalizer(time_dim.CumulVar(routing.Start(v_id)))
            routing.AddVariableMinimizedByFinalizer(time_dim.CumulVar(routing.End(v_id)))

    search_params = pywrapcp.DefaultRoutingSearchParameters()
    search_params.first_solution_strategy = (
        routing_enums_pb2.FirstSolutionStrategy.PATH_CHEAPEST_ARC
    )
    search_params.local_search_metaheuristic = (
        routing_enums_pb2.LocalSearchMetaheuristic.GUIDED_LOCAL_SEARCH
    )
    search_params.time_limit.FromSeconds(int(min(60, max(1, req.time_limit_sec))))

    solution = routing.SolveWithParameters(search_params)
    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))

    if solution is None:
        infeasible_reasons = ["routing_capacity_or_time_window_conflict"]
        return OptimizeSolveResponse(
            status="INFEASIBLE",
            proposed_actions=[],
            binding_constraints=infeasible_reasons,
            diagnostics_json={
                "solver": "ORTOOLS_VRP",
                "minimal_conflicting_constraints": infeasible_reasons,
                "routing_status": routing.status(),
            },
            duration_ms=duration_ms,
        )

    routes: list[dict[str, Any]] = []
    node_ids_raw = payload.get("node_ids", [])
    total_distance = 0
    node_assigned_vehicle: dict[int, int] = {}
    node_visit_order: dict[int, int] = {}
    binding: list[str] = []

    for v_id in range(num_vehicles):
        index = routing.Start(v_id)
        stops: list[int] = []
        route_dist = 0
        route_load = 0
        step_order = 0
        while not routing.IsEnd(index):
            node = manager.IndexToNode(index)
            stops.append(node)
            if node != depot:
                node_assigned_vehicle[node] = v_id
                node_visit_order[node] = step_order
                step_order += 1
            if demands:
                route_load += demands[node]
            prev_idx = index
            index = solution.Value(routing.NextVar(index))
            route_dist += routing.GetArcCostForVehicle(prev_idx, index, v_id)
        stops.append(manager.IndexToNode(index))
        total_distance += route_dist
        if caps and route_load == caps[v_id]:
            binding.append(f"vehicle_{v_id}_capacity")
        routes.append(
            {
                "vehicle_id": v_id,
                "stops": stops,
                "distance": route_dist,
                "load": route_load,
            }
        )

    proposed: list[dict[str, Any]] = []
    if req.variables:
        for idx, var in enumerate(req.variables):
            loc_idx = idx + 1 if idx + 1 < n_locs else idx
            assigned_v = float(node_assigned_vehicle.get(loc_idx, 0))
            proposed.append(build_axsim_action(var, assigned_v))
    elif isinstance(node_ids_raw, list):
        for loc_idx, nid in enumerate(node_ids_raw):
            if loc_idx == depot:
                continue
            proposed.append(
                {
                    "target_node_id": str(nid),
                    "metric_key": req.objective.metric_key,
                    "mode": "ABSOLUTE",
                    "value": float(node_assigned_vehicle.get(loc_idx, 0)),
                    "at_step": int(node_visit_order.get(loc_idx, 0)),
                }
            )

    return OptimizeSolveResponse(
        status="OPTIMAL" if routing.status() == 1 else "FEASIBLE",
        objective_value=float(total_distance),
        optimality_gap=0.0 if routing.status() == 1 else None,
        proposed_actions=proposed,
        binding_constraints=binding,
        diagnostics_json={
            "solver": "ORTOOLS_VRP",
            "total_distance": total_distance,
            "routes": routes,
        },
        duration_ms=duration_ms,
    )

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from schemas import OptimizeSolveRequest, OptimizeVariableDomainModel
from security import SidecarError


@dataclass(slots=True)
class ParsedConstraint:
    cid: str
    op: str  # "GTE" | "LTE" | "EQ"
    rhs: float
    coeffs: list[float]
    baseline: float
    soft: bool
    penalty_weight: float


def build_axsim_action(var: OptimizeVariableDomainModel, value: float) -> dict[str, Any]:
    """Build an AxSimAction dict strictly conforming to Rust #[serde(deny_unknown_fields)]."""
    rounded = round(float(value), 6)
    action: dict[str, Any] = {
        "target_node_id": var.target_node_id,
        "metric_key": var.metric_key,
        "mode": var.mode,
        "value": rounded,
        "at_step": int(var.at_step),
    }
    if var.mode == "RATIO":
        action["delta_ratio"] = rounded
    return action


def normalize_op(raw_op: Any) -> str:
    s = str(raw_op or "GTE").strip().upper()
    if s in {"GTE", ">=", "GE", "GT", ">"}:
        return "GTE"
    if s in {"LTE", "<=", "LE", "LT", "<"}:
        return "LTE"
    if s in {"EQ", "==", "="}:
        return "EQ"
    raise SidecarError(400, "INVALID_ARGUMENT", f"unsupported constraint op: {raw_op!r}")


def _resolve_coeff_map(
    raw_coeffs: Any,
    variables: list[OptimizeVariableDomainModel],
    *,
    default_val: float,
) -> list[float]:
    n = len(variables)
    if isinstance(raw_coeffs, list):
        if len(raw_coeffs) != n:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"coefficients list length {len(raw_coeffs)} != variables length {n}",
            )
        return [float(x) for x in raw_coeffs]

    if isinstance(raw_coeffs, dict):
        out = [0.0] * n
        for idx, var in enumerate(variables):
            k_idx = str(idx)
            k_full = f"{var.target_node_id}:{var.metric_key}:{var.at_step}"
            k_pair = f"{var.target_node_id}:{var.metric_key}"
            if k_idx in raw_coeffs:
                out[idx] = float(raw_coeffs[k_idx])
            elif k_full in raw_coeffs:
                out[idx] = float(raw_coeffs[k_full])
            elif k_pair in raw_coeffs:
                out[idx] = float(raw_coeffs[k_pair])
            elif var.metric_key in raw_coeffs:
                out[idx] = float(raw_coeffs[var.metric_key])
            elif var.target_node_id in raw_coeffs:
                out[idx] = float(raw_coeffs[var.target_node_id])
        return out

    return [default_val] * n


def resolve_objective_coeffs(req: OptimizeSolveRequest) -> list[float]:
    """Extract linear objective coefficients aligned with req.variables."""
    raw = req.solver_payload.get("objective_coeffs")
    if raw is not None:
        return _resolve_coeff_map(raw, req.variables, default_val=1.0)

    obj_node = req.objective.target_node_id
    obj_metric = req.objective.metric_key
    coeffs: list[float] = []
    matched = False
    for var in req.variables:
        if obj_node is not None and var.target_node_id == obj_node and var.metric_key == obj_metric:
            coeffs.append(1.0)
            matched = True
        elif obj_node is None and var.metric_key == obj_metric:
            coeffs.append(1.0)
            matched = True
        else:
            coeffs.append(0.0)
    if not matched:
        return [1.0] * len(req.variables)
    return coeffs


def parse_constraints(req: OptimizeSolveRequest) -> list[ParsedConstraint]:
    """Compile SimGoalConstraint-style dicts into linear constraint definitions."""
    n = len(req.variables)
    payload_coeffs = req.solver_payload.get("constraint_coeffs", {})
    parsed: list[ParsedConstraint] = []

    for idx, raw_c in enumerate(req.constraints):
        cid = str(raw_c.get("id") or f"constraint_{idx}").strip()
        op = normalize_op(raw_c.get("op", "GTE"))
        if "threshold" not in raw_c:
            raise SidecarError(
                400, "INVALID_ARGUMENT", f"constraint {cid!r} is missing 'threshold'"
            )
        threshold = float(raw_c["threshold"])
        baseline = float(raw_c.get("baseline", 0.0))
        soft = bool(raw_c.get("soft", False))
        penalty_weight = float(raw_c.get("penalty_weight", 1000.0))

        raw_coeff = raw_c.get("coefficients")
        if raw_coeff is None and isinstance(payload_coeffs, dict) and cid in payload_coeffs:
            raw_coeff = payload_coeffs[cid]

        if raw_coeff is not None:
            coeffs = _resolve_coeff_map(raw_coeff, req.variables, default_val=0.0)
        elif isinstance(raw_c.get("terms"), list):
            coeffs = [0.0] * n
            for term in raw_c["terms"]:
                if not isinstance(term, dict):
                    continue
                if "var_index" in term:
                    v_i = int(term["var_index"])
                    if 0 <= v_i < n:
                        coeffs[v_i] += float(term.get("coeff", 1.0))
                else:
                    t_node = str(term.get("target_node_id", ""))
                    t_met = str(term.get("metric_key", ""))
                    c_val = float(term.get("coeff", 1.0))
                    for v_i, var in enumerate(req.variables):
                        if (not t_node or var.target_node_id == t_node) and (
                            not t_met or var.metric_key == t_met
                        ):
                            coeffs[v_i] += c_val
        else:
            c_node = raw_c.get("target_node_id")
            c_metric = raw_c.get("metric_key") or raw_c.get("metric")
            coeffs = [0.0] * n
            for v_i, var in enumerate(req.variables):
                node_ok = c_node is None or var.target_node_id == str(c_node)
                metric_ok = c_metric is None or var.metric_key == str(c_metric)
                if node_ok and metric_ok:
                    coeffs[v_i] = 1.0

        parsed.append(
            ParsedConstraint(
                cid=cid,
                op=op,
                rhs=threshold - baseline,
                coeffs=coeffs,
                baseline=baseline,
                soft=soft,
                penalty_weight=penalty_weight,
            )
        )
    return parsed

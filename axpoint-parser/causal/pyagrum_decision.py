from __future__ import annotations

import math
import time
from collections.abc import Mapping, Sequence
from typing import Any

import numpy as np
import pyagrum as gum

from schemas import (
    InfluenceDecisionPolicy,
    InfluenceDiagramRequest,
    InfluenceDiagramResponse,
)
from security import SidecarError, validate_tenant_id


def _as_str_list(raw: Any, *, field_name: str) -> list[str]:
    if not isinstance(raw, list) or not raw:
        raise SidecarError(400, "INVALID_ARGUMENT", f"{field_name} must be a non-empty list")
    out: list[str] = []
    for item in raw:
        s = str(item).strip()
        if not s:
            raise SidecarError(400, "INVALID_ARGUMENT", f"{field_name} contains empty state")
        out.append(s)
    return out


def _populate_potential(
    potential: Any,
    spec_data: Any,
    *,
    node_name: str,
    kind: str,
) -> None:
    if isinstance(spec_data, Sequence) and not isinstance(spec_data, (str, bytes)):
        flat = [float(x) for x in spec_data]
        expected = potential.domainSize()
        if len(flat) != expected:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"{kind} {node_name!r} table length {len(flat)} != expected {expected}",
            )
        potential.fillWith(flat)
        return

    if isinstance(spec_data, Mapping):
        if "values" in spec_data and isinstance(spec_data["values"], list):
            flat = [float(x) for x in spec_data["values"]]
            if len(flat) != potential.domainSize():
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"{kind} {node_name!r} values length mismatch",
                )
            potential.fillWith(flat)
            return

        if "entries" in spec_data and isinstance(spec_data["entries"], list):
            for entry in spec_data["entries"]:
                if not isinstance(entry, Mapping) or "value" not in entry:
                    raise SidecarError(
                        400,
                        "INVALID_ARGUMENT",
                        f"invalid entry in {kind} {node_name!r}",
                    )
                cond = {str(k): str(v) for k, v in entry.items() if k != "value"}
                potential[cond] = float(entry["value"])
            return

        # Support mapping like {"sun,take": 5.0} or nested dict
        for key, val in spec_data.items():
            if isinstance(val, (int, float)):
                potential[{node_name: str(key)}] = float(val)
            elif isinstance(val, list):
                parent_vars = [
                    v.name() for v in potential.variablesSequence() if v.name() != node_name
                ]
                if len(parent_vars) == 1:
                    potential[{parent_vars[0]: str(key)}] = [float(x) for x in val]
                else:
                    parts = [p.strip() for p in str(key).split(",")]
                    if len(parts) != len(parent_vars):
                        raise SidecarError(
                            400,
                            "INVALID_ARGUMENT",
                            f"parent key {key!r} does not match parents {parent_vars}",
                        )
                    cond = dict(zip(parent_vars, parts, strict=True))
                    potential[cond] = [float(x) for x in val]
            else:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"unsupported {kind} spec value for {node_name!r}: {val!r}",
                )
        return

    raise SidecarError(
        400,
        "INVALID_ARGUMENT",
        f"missing or invalid {kind} table for {node_name!r}",
    )


def run_influence_diagram(
    tenant_id: str, req: InfluenceDiagramRequest
) -> InfluenceDiagramResponse:
    """Build pyAgrum InfluenceDiagram and solve MEU via ShaferShenoyLIMIDInference."""
    t0 = time.perf_counter()
    validate_tenant_id(tenant_id)

    spec = req.diagram_spec
    if not isinstance(spec, Mapping):
        raise SidecarError(400, "INVALID_ARGUMENT", "diagram_spec must be a JSON object")

    chance_nodes = spec.get("chance_nodes", [])
    decision_nodes = spec.get("decision_nodes", [])
    utility_nodes = spec.get("utility_nodes", [])
    extra_arcs = spec.get("arcs", [])

    if not isinstance(decision_nodes, list) or not decision_nodes:
        raise SidecarError(
            400, "INVALID_ARGUMENT", "diagram_spec.decision_nodes must be non-empty"
        )
    if not isinstance(utility_nodes, list) or not utility_nodes:
        raise SidecarError(
            400, "INVALID_ARGUMENT", "diagram_spec.utility_nodes must be non-empty"
        )
    if not isinstance(chance_nodes, list):
        raise SidecarError(400, "INVALID_ARGUMENT", "diagram_spec.chance_nodes must be a list")

    diagram = gum.InfluenceDiagram()
    node_states: dict[str, list[str]] = {}
    decision_names: list[str] = []
    pending_arcs: list[tuple[str, str]] = []

    try:
        for cn in chance_nodes:
            if not isinstance(cn, Mapping) or not str(cn.get("name", "")).strip():
                raise SidecarError(400, "INVALID_ARGUMENT", "invalid chance_node entry")
            name = str(cn["name"]).strip()
            states = _as_str_list(cn.get("states"), field_name=f"chance_nodes[{name}].states")
            diagram.addChanceNode(gum.LabelizedVariable(name, name, states))
            node_states[name] = states
            for p in cn.get("parents", []) or []:
                pending_arcs.append((str(p).strip(), name))

        for dn in decision_nodes:
            if not isinstance(dn, Mapping) or not str(dn.get("name", "")).strip():
                raise SidecarError(400, "INVALID_ARGUMENT", "invalid decision_node entry")
            name = str(dn["name"]).strip()
            states = _as_str_list(dn.get("states"), field_name=f"decision_nodes[{name}].states")
            diagram.addDecisionNode(gum.LabelizedVariable(name, name, states))
            node_states[name] = states
            decision_names.append(name)
            for p in dn.get("parents", []) or []:
                pending_arcs.append((str(p).strip(), name))

        for un in utility_nodes:
            if not isinstance(un, Mapping) or not str(un.get("name", "")).strip():
                raise SidecarError(400, "INVALID_ARGUMENT", "invalid utility_node entry")
            name = str(un["name"]).strip()
            diagram.addUtilityNode(gum.LabelizedVariable(name, name, 1))
            for p in un.get("parents", []) or []:
                pending_arcs.append((str(p).strip(), name))

        if isinstance(extra_arcs, list):
            for arc in extra_arcs:
                if isinstance(arc, Sequence) and len(arc) == 2 and not isinstance(arc, str):
                    pending_arcs.append((str(arc[0]).strip(), str(arc[1]).strip()))
                elif isinstance(arc, Mapping) and "src" in arc and "dst" in arc:
                    pending_arcs.append((str(arc["src"]).strip(), str(arc["dst"]).strip()))
                else:
                    raise SidecarError(
                        400,
                        "INVALID_ARGUMENT",
                        f"invalid arc specification: {arc!r}",
                    )

        seen_arcs: set[tuple[str, str]] = set()
        for src, dst in pending_arcs:
            if (src, dst) in seen_arcs:
                continue
            seen_arcs.add((src, dst))
            diagram.addArc(src, dst)

        for cn in chance_nodes:
            name = str(cn["name"]).strip()
            _populate_potential(diagram.cpt(name), cn.get("cpt"), node_name=name, kind="cpt")

        for un in utility_nodes:
            name = str(un["name"]).strip()
            table_data = un.get("table") if "table" in un else un.get("utility")
            _populate_potential(
                diagram.utility(name), table_data, node_name=name, kind="utility"
            )

        ie = gum.ShaferShenoyLIMIDInference(diagram)
        if len(decision_names) > 1 and spec.get("no_forgetting", True):
            ie.addNoForgettingAssumption(decision_names)

        if req.evidence:
            cleaned_ev: dict[str, str] = {}
            for k, v in req.evidence.items():
                key = k.strip()
                val = v.strip()
                if key not in node_states or val not in node_states[key]:
                    raise SidecarError(
                        400,
                        "INVALID_ARGUMENT",
                        f"invalid evidence {key!r}={val!r}",
                    )
                cleaned_ev[key] = val
            ie.setEvidence(cleaned_ev)

        if not ie.isSolvable():
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                "influence diagram is not solvable under current decision ordering",
            )

        ie.makeInference()
        meu_dict = ie.MEU()
        meu = float(meu_dict["mean"])
        if not math.isfinite(meu):
            raise SidecarError(422, "INFERENCE_FAILED", "MEU inference produced non-finite value")

        policies: list[InfluenceDecisionPolicy] = []
        for d_name in decision_names:
            states = node_states[d_name]
            opt_arr = np.asarray(
                ie.optimalDecision(d_name).toarray(), dtype=np.float64
            ).reshape(-1)
            util_arr = np.asarray(
                ie.posteriorUtility(d_name).toarray(), dtype=np.float64
            ).reshape(-1)
            if opt_arr.size < len(states) or util_arr.size < len(states):
                raise SidecarError(
                    422,
                    "INFERENCE_FAILED",
                    f"unexpected decision array shape for {d_name!r}",
                )
            state_utils = {
                st: round(float(util_arr[idx]), 6) for idx, st in enumerate(states)
            }
            best_idx = int(np.argmax(opt_arr[: len(states)]))
            rec_state = states[best_idx]
            policies.append(
                InfluenceDecisionPolicy(
                    decision_node=d_name,
                    recommended_state=rec_state,
                    expected_utility=state_utils[rec_state],
                    state_utilities=state_utils,
                )
            )
    except SidecarError:
        raise
    except Exception as exc:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"invalid pyAgrum influence diagram specification: {exc}",
        ) from exc

    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return InfluenceDiagramResponse(
        max_expected_utility=round(meu, 6),
        policies=policies,
        duration_ms=duration_ms,
    )

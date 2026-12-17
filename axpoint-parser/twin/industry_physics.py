from __future__ import annotations

import ast
import math
import random
import re
import shutil
import tempfile
import time
import unicodedata
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from schemas import IndustryPhysicsRequest, IndustryPhysicsResponse
from security import SidecarError, validate_tenant_id

_SAFE_SD_IDENT_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_ ]{0,63}$")
_SAFE_SD_EXPR_RE = re.compile(r"^[A-Za-z0-9_+\-*/().\s,]+$")
_SD_WORD_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_FORBIDDEN_SD_WORDS: frozenset[str] = frozenset(
    {
        "import",
        "exec",
        "eval",
        "compile",
        "open",
        "system",
        "os",
        "sys",
        "subprocess",
        "builtins",
        "getattr",
        "setattr",
        "delattr",
        "globals",
        "locals",
        "breakpoint",
        "lambda",
    }
)
_MAX_VENSIM_MDL_BYTES = 262_144
_MAX_VENSIM_STEPS = 10_000

_ALLOWED_PANDAPOWER_PRESETS: frozenset[str] = frozenset(
    {
        "GBnetwork",
        "GBreducednetwork",
        "case118",
        "case11_iwamoto",
        "case1354pegase",
        "case14",
        "case145",
        "case1888rte",
        "case24_ieee_rts",
        "case2848rte",
        "case2869pegase",
        "case30",
        "case300",
        "case3120sp",
        "case33bw",
        "case39",
        "case4gs",
        "case5",
        "case57",
        "case6470rte",
        "case6495rte",
        "case6515rte",
        "case6ww",
        "case89pegase",
        "case9",
        "case9241pegase",
        "case_ieee30",
        "case_illinois200",
        "create_cigre_network_hv",
        "create_cigre_network_lv",
        "create_cigre_network_mv",
        "create_dickert_lv_network",
        "create_kerber_dorfnetz",
        "create_kerber_landnetz_freileitung_1",
        "create_kerber_landnetz_freileitung_2",
        "create_kerber_landnetz_kabel_1",
        "create_kerber_landnetz_kabel_2",
        "create_kerber_vorstadtnetz_kabel_1",
        "create_kerber_vorstadtnetz_kabel_2",
        "create_synthetic_voltage_control_lv_network",
        "example_multivoltage",
        "example_simple",
        "four_loads_with_branches_out",
        "iceland",
        "ieee_european_lv_asymmetric",
        "kb_extrem_dorfnetz",
        "kb_extrem_dorfnetz_trafo",
        "kb_extrem_landnetz_freileitung",
        "kb_extrem_landnetz_freileitung_trafo",
        "kb_extrem_landnetz_kabel",
        "kb_extrem_landnetz_kabel_trafo",
        "kb_extrem_vorstadtnetz_1",
        "kb_extrem_vorstadtnetz_2",
        "kb_extrem_vorstadtnetz_trafo_1",
        "kb_extrem_vorstadtnetz_trafo_2",
        "lv_schutterwald",
        "mv_oberrhein",
        "panda_four_load_branch",
        "simple_four_bus_system",
        "simple_mv_open_ring_net",
    }
)

_ALLOWED_VENSIM_AST_NAMES: frozenset[str] = frozenset(
    {
        "AllocateAvailableStructure",
        "AllocateByPriorityStructure",
        "ArithmeticStructure",
        "CallStructure",
        "DelayFixedStructure",
        "DelayNStructure",
        "DelayStructure",
        "ForecastStructure",
        "InitialStructure",
        "InlineLookupsStructure",
        "IntegStructure",
        "LogicStructure",
        "LookupsStructure",
        "ReferenceStructure",
        "SampleIfTrueStructure",
        "SmoothNStructure",
        "SmoothStructure",
        "SubscriptsReferenceStructure",
        "TrendStructure",
    }
)
_FORBIDDEN_VENSIM_CALL_PREFIXES: tuple[str, ...] = (
    "get_xls",
    "get_direct",
    "get_data",
    "tabbed_array",
    "external",
    "eval",
    "exec",
    "import",
    "open",
    "system",
    "__",
)

_ALLOWED_PYSD_IMPORTS: frozenset[str] = frozenset({"numpy", "xarray"})
_ALLOWED_PYSD_IMPORT_FROM: dict[str, frozenset[str] | None] = {
    "pathlib": frozenset({"Path"}),
    "pysd": frozenset({"Component"}),
    "pysd.py_backend.functions": None,
    "pysd.py_backend.statefuls": None,
    "pysd.py_backend.lookups": None,
    "pysd.py_backend.utils": None,
    "pysd.py_backend.allocation": None,
}
_FORBIDDEN_PY_NAMES: frozenset[str] = frozenset(
    {
        "eval",
        "exec",
        "compile",
        "open",
        "__import__",
        "getattr",
        "setattr",
        "delattr",
        "globals",
        "locals",
        "vars",
        "dir",
        "breakpoint",
        "input",
        "type",
        "object",
        "super",
        "memoryview",
        "bytearray",
        "__builtins__",
        "__loader__",
        "__spec__",
        "__package__",
        "os",
        "sys",
        "subprocess",
        "shutil",
        "importlib",
        "builtins",
        "ctypes",
        "socket",
        "http",
        "urllib",
    }
)
_FORBIDDEN_PY_ATTRS: frozenset[str] = frozenset(
    {
        "open",
        "read_text",
        "read_bytes",
        "write_text",
        "write_bytes",
        "unlink",
        "rmdir",
        "mkdir",
        "iterdir",
        "glob",
        "rglob",
        "resolve",
        "expanduser",
        "chmod",
        "symlink_to",
        "rename",
        "replace",
        "system",
        "popen",
        "eval",
        "exec",
        "compile",
        "load",
        "loads",
    }
)
_ALLOWED_PYSD_AST_NODE_TYPES: tuple[type[ast.AST], ...] = (
    ast.Module,
    ast.Expr,
    ast.Import,
    ast.ImportFrom,
    ast.alias,
    ast.Assign,
    ast.FunctionDef,
    ast.arguments,
    ast.arg,
    ast.Return,
    ast.For,
    ast.If,
    ast.IfExp,
    ast.Lambda,
    ast.Call,
    ast.keyword,
    ast.BinOp,
    ast.UnaryOp,
    ast.BoolOp,
    ast.Compare,
    ast.Subscript,
    ast.Slice,
    ast.Attribute,
    ast.Name,
    ast.Constant,
    ast.List,
    ast.Tuple,
    ast.Dict,
    ast.Set,
    ast.Load,
    ast.Store,
    ast.Add,
    ast.Sub,
    ast.Mult,
    ast.Div,
    ast.FloorDiv,
    ast.Mod,
    ast.Pow,
    ast.UAdd,
    ast.USub,
    ast.Not,
    ast.And,
    ast.Or,
    ast.Eq,
    ast.NotEq,
    ast.Lt,
    ast.LtE,
    ast.Gt,
    ast.GtE,
    ast.Is,
    ast.IsNot,
    ast.In,
    ast.NotIn,
)


def _build_pandapower_net(spec: Mapping[str, Any]) -> Any:
    try:
        import pandapower as pp
        import pandapower.networks as pn
    except ImportError as exc:
        raise SidecarError(
            501, "ENGINE_NOT_INSTALLED", "pandapower is not installed in this runtime tier"
        ) from exc

    preset = spec.get("preset")
    if isinstance(preset, str) and preset.strip():
        p_name = preset.strip()
        if p_name not in _ALLOWED_PANDAPOWER_PRESETS:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"pandapower preset is not in allowlist: {p_name!r}",
            )
        factory = getattr(pn, p_name, None)
        if not callable(factory):
            raise SidecarError(400, "INVALID_ARGUMENT", f"unknown pandapower preset: {p_name!r}")
        return factory()

    sn_mva = float(spec.get("sn_mva", 100.0))
    net = pp.create_empty_network(sn_mva=sn_mva)

    buses = spec.get("buses", [])
    if not isinstance(buses, list) or not buses:
        raise SidecarError(400, "INVALID_ARGUMENT", "spec_json.buses must be a non-empty list")

    bus_map: dict[int, int] = {}
    for idx, b in enumerate(buses):
        if not isinstance(b, Mapping):
            raise SidecarError(400, "INVALID_ARGUMENT", f"invalid bus entry at {idx}")
        ext_id = int(b.get("id", idx))
        created = int(
            pp.create_bus(
                net,
                vn_kv=float(b.get("vn_kv", 110.0)),
                name=str(b.get("name", f"bus_{ext_id}")),
                min_vm_pu=float(b.get("min_vm_pu", 0.95)),
                max_vm_pu=float(b.get("max_vm_pu", 1.05)),
            )
        )
        bus_map[ext_id] = created

    for eg in spec.get("ext_grids", []) or []:
        bus_idx = bus_map.get(int(eg["bus"]))
        if bus_idx is None:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"ext_grid references unknown bus {eg['bus']!r}",
            )
        kw: dict[str, Any] = {
            "bus": bus_idx,
            "vm_pu": float(eg.get("vm_pu", 1.0)),
            "va_degree": float(eg.get("va_degree", 0.0)),
        }
        if "min_p_mw" in eg:
            kw["min_p_mw"] = float(eg["min_p_mw"])
        if "max_p_mw" in eg:
            kw["max_p_mw"] = float(eg["max_p_mw"])
        if "min_q_mvar" in eg:
            kw["min_q_mvar"] = float(eg["min_q_mvar"])
        if "max_q_mvar" in eg:
            kw["max_q_mvar"] = float(eg["max_q_mvar"])
        eg_idx = pp.create_ext_grid(net, **kw)
        if "cost_per_mw" in eg:
            pp.create_poly_cost(net, eg_idx, "ext_grid", cp1_eur_per_mw=float(eg["cost_per_mw"]))

    for ln in spec.get("lines", []) or []:
        fb = bus_map.get(int(ln["from_bus"]))
        tb = bus_map.get(int(ln["to_bus"]))
        if fb is None or tb is None:
            raise SidecarError(400, "INVALID_ARGUMENT", "line references unknown bus")
        length_km = float(ln.get("length_km", 1.0))
        in_service = bool(ln.get("in_service", True))
        if "std_type" in ln and ln["std_type"]:
            pp.create_line(
                net,
                from_bus=fb,
                to_bus=tb,
                length_km=length_km,
                std_type=str(ln["std_type"]),
                in_service=in_service,
                name=str(ln.get("name", f"line_{fb}_{tb}")),
            )
        else:
            pp.create_line_from_parameters(
                net,
                from_bus=fb,
                to_bus=tb,
                length_km=length_km,
                r_ohm_per_km=float(ln.get("r_ohm_per_km", 0.1)),
                x_ohm_per_km=float(ln.get("x_ohm_per_km", 0.2)),
                c_nf_per_km=float(ln.get("c_nf_per_km", 10.0)),
                max_i_ka=float(ln.get("max_i_ka", 0.5)),
                in_service=in_service,
                name=str(ln.get("name", f"line_{fb}_{tb}")),
            )

    for ld in spec.get("loads", []) or []:
        b_idx = bus_map.get(int(ld["bus"]))
        if b_idx is None:
            raise SidecarError(400, "INVALID_ARGUMENT", "load references unknown bus")
        pp.create_load(
            net,
            bus=b_idx,
            p_mw=float(ld["p_mw"]),
            q_mvar=float(ld.get("q_mvar", 0.0)),
            controllable=bool(ld.get("controllable", False)),
        )

    for gen in spec.get("gens", []) or []:
        b_idx = bus_map.get(int(gen["bus"]))
        if b_idx is None:
            raise SidecarError(400, "INVALID_ARGUMENT", "gen references unknown bus")
        gkw: dict[str, Any] = {
            "bus": b_idx,
            "p_mw": float(gen["p_mw"]),
            "vm_pu": float(gen.get("vm_pu", 1.0)),
            "controllable": bool(gen.get("controllable", True)),
        }
        if "min_p_mw" in gen:
            gkw["min_p_mw"] = float(gen["min_p_mw"])
        if "max_p_mw" in gen:
            gkw["max_p_mw"] = float(gen["max_p_mw"])
        if "min_q_mvar" in gen:
            gkw["min_q_mvar"] = float(gen["min_q_mvar"])
        if "max_q_mvar" in gen:
            gkw["max_q_mvar"] = float(gen["max_q_mvar"])
        g_idx = pp.create_gen(net, **gkw)
        if "cost_per_mw" in gen:
            pp.create_poly_cost(net, g_idx, "gen", cp1_eur_per_mw=float(gen["cost_per_mw"]))

    return net


def _run_pandapower_ac_pf(req: IndustryPhysicsRequest, t0: float) -> IndustryPhysicsResponse:
    import pandapower as pp

    spec = req.spec_json
    net = _build_pandapower_net(spec)
    converged = True
    try:
        pp.runpp(net)
    except Exception:
        converged = False

    if not converged or not bool(getattr(net, "converged", False)):
        duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
        return IndustryPhysicsResponse(
            engine_kind=req.engine_kind,
            converged=False,
            result_json={"error": "AC power flow failed to converge"},
            duration_ms=duration_ms,
        )

    vm_list = [round(float(v), 6) for v in net.res_bus["vm_pu"].tolist()]
    va_list = [round(float(v), 6) for v in net.res_bus["va_degree"].tolist()]
    loading_list = (
        [round(float(v), 6) for v in net.res_line["loading_percent"].tolist()]
        if len(net.line) > 0
        else []
    )

    voltage_violations: list[dict[str, Any]] = []
    for idx, vm in enumerate(vm_list):
        vmin = float(net.bus.at[idx, "min_vm_pu"]) if "min_vm_pu" in net.bus.columns else 0.95
        vmax = float(net.bus.at[idx, "max_vm_pu"]) if "max_vm_pu" in net.bus.columns else 1.05
        if math.isnan(vmin):
            vmin = 0.95
        if math.isnan(vmax):
            vmax = 1.05
        if vm < vmin or vm > vmax:
            voltage_violations.append(
                {"bus_index": idx, "vm_pu": vm, "min_vm_pu": vmin, "max_vm_pu": vmax}
            )

    thermal_violations: list[dict[str, Any]] = [
        {"line_index": idx, "loading_percent": ld}
        for idx, ld in enumerate(loading_list)
        if ld > 100.0
    ]

    contingencies: list[dict[str, Any]] = []
    if bool(spec.get("n_minus_1", True)) and len(net.line) >= 2:
        for line_idx in list(net.line.index):
            if not bool(net.line.at[line_idx, "in_service"]):
                continue
            net.line.at[line_idx, "in_service"] = False
            c_ok = True
            try:
                pp.runpp(net)
                c_ok = bool(getattr(net, "converged", False))
            except Exception:
                c_ok = False
            if c_ok:
                c_max_load = (
                    max(float(x) for x in net.res_line["loading_percent"].tolist())
                    if len(net.res_line) > 0
                    else 0.0
                )
                c_v_min = min(float(x) for x in net.res_bus["vm_pu"].tolist())
                c_v_max = max(float(x) for x in net.res_bus["vm_pu"].tolist())
                contingencies.append(
                    {
                        "outage_line_index": int(line_idx),
                        "converged": True,
                        "max_line_loading_percent": round(c_max_load, 4),
                        "min_vm_pu": round(c_v_min, 6),
                        "max_vm_pu": round(c_v_max, 6),
                    }
                )
            else:
                contingencies.append(
                    {"outage_line_index": int(line_idx), "converged": False}
                )
            net.line.at[line_idx, "in_service"] = True

    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return IndustryPhysicsResponse(
        engine_kind=req.engine_kind,
        converged=True,
        result_json={
            "bus_vm_pu": vm_list,
            "bus_va_degree": va_list,
            "line_loading_percent": loading_list,
            "voltage_violations": voltage_violations,
            "thermal_violations": thermal_violations,
            "n_minus_1_contingencies": contingencies,
        },
        duration_ms=duration_ms,
    )


def _run_pandapower_dc_opf(req: IndustryPhysicsRequest, t0: float) -> IndustryPhysicsResponse:
    import pandapower as pp

    net = _build_pandapower_net(req.spec_json)
    if len(net.ext_grid) > 0:
        if "min_p_mw" not in net.ext_grid.columns:
            net.ext_grid["min_p_mw"] = -1000.0
        if "max_p_mw" not in net.ext_grid.columns:
            net.ext_grid["max_p_mw"] = 1000.0
    if len(net.gen) > 0:
        if "min_p_mw" not in net.gen.columns:
            net.gen["min_p_mw"] = 0.0
        if "max_p_mw" not in net.gen.columns:
            net.gen["max_p_mw"] = net.gen["p_mw"] * 2.0 + 10.0

    converged = True
    try:
        pp.rundcopp(net)
        converged = bool(getattr(net, "OPF_converged", True))
    except Exception as exc:
        duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
        return IndustryPhysicsResponse(
            engine_kind=req.engine_kind,
            converged=False,
            result_json={"error": f"DC OPF failed: {exc}"},
            duration_ms=duration_ms,
        )

    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return IndustryPhysicsResponse(
        engine_kind=req.engine_kind,
        converged=converged,
        result_json={
            "total_cost": round(float(getattr(net, "res_cost", 0.0)), 6),
            "gen_p_mw": (
                [round(float(v), 6) for v in net.res_gen["p_mw"].tolist()]
                if len(net.res_gen) > 0
                else []
            ),
            "ext_grid_p_mw": (
                [round(float(v), 6) for v in net.res_ext_grid["p_mw"].tolist()]
                if len(net.res_ext_grid) > 0
                else []
            ),
            "bus_va_degree": (
                [round(float(v), 6) for v in net.res_bus["va_degree"].tolist()]
                if len(net.res_bus) > 0
                else []
            ),
            "line_loading_percent": (
                [round(float(v), 6) for v in net.res_line["loading_percent"].tolist()]
                if len(net.res_line) > 0
                else []
            ),
        },
        duration_ms=duration_ms,
    )


def _validate_sd_expr(expr: str, *, label: str) -> str:
    cleaned = unicodedata.normalize("NFKC", expr).strip()
    if not cleaned or not _SAFE_SD_EXPR_RE.fullmatch(cleaned):
        raise SidecarError(400, "INVALID_ARGUMENT", f"unsafe expression in {label}: {expr!r}")
    if "__" in cleaned:
        raise SidecarError(400, "INVALID_ARGUMENT", f"forbidden dunder token in {label}")
    for word in _SD_WORD_RE.findall(cleaned):
        if word.lower() in _FORBIDDEN_SD_WORDS:
            raise SidecarError(400, "INVALID_ARGUMENT", f"forbidden token in {label}: {word!r}")
    return cleaned


def _build_vensim_mdl(spec: Mapping[str, Any]) -> str:
    if isinstance(spec.get("vensim_mdl"), str) and spec["vensim_mdl"].strip():
        raw_mdl = spec["vensim_mdl"]
        if "\x00" in raw_mdl:
            raise SidecarError(400, "INVALID_ARGUMENT", "NUL byte forbidden in vensim_mdl")
        if len(raw_mdl.encode("utf-8")) > _MAX_VENSIM_MDL_BYTES:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"vensim_mdl exceeds max size ({_MAX_VENSIM_MDL_BYTES} bytes)",
            )
        return str(raw_mdl)

    stocks = spec.get("stocks", {})
    flows = spec.get("flows", {})
    constants = spec.get("constants", {})
    if not isinstance(stocks, Mapping) or not stocks:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "PYSD_ODE requires spec_json.stocks or spec_json.vensim_mdl",
        )

    t_init = float(spec.get("initial_time", 0.0))
    t_final = float(spec.get("final_time", 10.0))
    dt = float(spec.get("time_step", 1.0))
    if t_final <= t_init or dt <= 0.0:
        raise SidecarError(400, "INVALID_ARGUMENT", "invalid PYSD_ODE time bounds")
    if math.ceil((t_final - t_init) / dt) > _MAX_VENSIM_STEPS:
        raise SidecarError(
            400, "INVALID_ARGUMENT", f"PYSD_ODE step count exceeds {_MAX_VENSIM_STEPS}"
        )

    lines = ["{UTF-8}"]
    for s_name, s_cfg in stocks.items():
        sname = str(s_name).strip()
        if not _SAFE_SD_IDENT_RE.fullmatch(sname):
            raise SidecarError(400, "INVALID_ARGUMENT", f"invalid stock name: {sname!r}")
        if not isinstance(s_cfg, Mapping):
            raise SidecarError(400, "INVALID_ARGUMENT", f"invalid stock spec for {sname!r}")
        init_val = float(s_cfg.get("initial", 0.0))
        if "rate" in s_cfg:
            rate_expr = _validate_sd_expr(str(s_cfg["rate"]), label=f"stocks[{sname}].rate")
        else:
            inflow = str(s_cfg.get("inflow", "0")).strip() or "0"
            outflow = str(s_cfg.get("outflow", "0")).strip() or "0"
            inflow_expr = _validate_sd_expr(inflow, label="inflow")
            outflow_expr = _validate_sd_expr(outflow, label="outflow")
            rate_expr = f"({inflow_expr}) - ({outflow_expr})"
        lines.extend([f"{sname} = INTEG ( {rate_expr}, {init_val})", "~", "~ |"])

    if isinstance(flows, Mapping):
        for f_name, f_expr in flows.items():
            fname = str(f_name).strip()
            if not _SAFE_SD_IDENT_RE.fullmatch(fname):
                raise SidecarError(400, "INVALID_ARGUMENT", f"invalid flow name: {fname!r}")
            expr = _validate_sd_expr(str(f_expr), label=f"flows[{fname}]")
            lines.extend([f"{fname} = {expr}", "~", "~ |"])

    if isinstance(constants, Mapping):
        for c_name, c_val in constants.items():
            cname = str(c_name).strip()
            if not _SAFE_SD_IDENT_RE.fullmatch(cname):
                raise SidecarError(400, "INVALID_ARGUMENT", f"invalid constant name: {cname!r}")
            lines.extend([f"{cname} = {float(c_val)}", "~", "~ |"])

    lines.extend(
        [
            f"FINAL TIME = {t_final}",
            "~ Time",
            "~ |",
            f"INITIAL TIME = {t_init}",
            "~ Time",
            "~ |",
            "SAVEPER = TIME STEP",
            "~ Time",
            "~ |",
            f"TIME STEP = {dt}",
            "~ Time",
            "~ |",
        ]
    )
    return "\n".join(lines) + "\n"


def _walk_vensim_ast_node(node: Any) -> None:
    """Recursively validate a PySD AbstractSyntax node before Python code generation."""
    if node is None or isinstance(node, (int, float, bool, str)):
        return
    if isinstance(node, (list, tuple)):
        for item in node:
            _walk_vensim_ast_node(item)
        return
    if isinstance(node, Mapping):
        for k, v in node.items():
            _walk_vensim_ast_node(k)
            _walk_vensim_ast_node(v)
        return

    cls_name = type(node).__name__
    mod_name = getattr(type(node), "__module__", "")
    if mod_name.startswith("numpy"):
        return
    if cls_name not in _ALLOWED_VENSIM_AST_NAMES:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"forbidden Vensim construct in vensim_mdl: {cls_name}",
        )

    if cls_name == "CallStructure":
        fn_ref = getattr(node, "function", None)
        fn_name = str(getattr(fn_ref, "reference", fn_ref or ""))
        norm_fn = unicodedata.normalize("NFKC", fn_name).strip().lower()
        if any(norm_fn.startswith(pfx) for pfx in _FORBIDDEN_VENSIM_CALL_PREFIXES):
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"forbidden Vensim function call in vensim_mdl: {fn_name!r}",
            )

    for attr_val in vars(node).values():
        _walk_vensim_ast_node(attr_val)


def _extract_numeric_control(el: Any) -> float | None:
    comps = getattr(el, "components", None) or []
    if len(comps) != 1:
        return None
    ast_val = getattr(comps[0], "ast", None)
    if isinstance(ast_val, (int, float)) and not isinstance(ast_val, bool):
        return float(ast_val)
    return None


def _validate_vensim_abstract_model(
    abs_model: Any,
    tmp_dir: Path,
) -> tuple[float | None, float | None, float | None]:
    """Validate parsed PySD AbstractModel for disallowed I/O, macros, and time-step bounds."""
    resolved_tmp = tmp_dir.resolve()
    t_init: float | None = None
    t_final: float | None = None
    dt: float | None = None

    sections = getattr(abs_model, "sections", None) or []
    if not sections:
        raise SidecarError(400, "INVALID_ARGUMENT", "vensim_mdl produced no valid model sections")

    for sec in sections:
        sec_type = str(getattr(sec, "type", "main")).strip().lower()
        if sec_type != "main":
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"unsupported Vensim section type in vensim_mdl: {sec_type!r}",
            )
        sec_path = getattr(sec, "path", None)
        if sec_path is not None:
            cand = Path(str(sec_path)).resolve()
            if not cand.is_relative_to(resolved_tmp):
                raise SidecarError(
                    403,
                    "PERMISSION_DENIED",
                    "vensim_mdl references external path outside sandbox",
                )
        for sub in getattr(sec, "subscripts", None) or []:
            sub_val = getattr(sub, "subscripts", None)
            if sub_val is not None:
                _walk_vensim_ast_node(sub_val)

        for el in getattr(sec, "elements", None) or []:
            el_name = unicodedata.normalize("NFKC", str(getattr(el, "name", ""))).strip()
            if "__" in el_name:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"forbidden identifier in vensim_mdl: {el_name!r}",
                )
            upper_name = el_name.upper()
            if upper_name == "INITIAL TIME":
                t_init = _extract_numeric_control(el)
            elif upper_name == "FINAL TIME":
                t_final = _extract_numeric_control(el)
            elif upper_name == "TIME STEP":
                dt = _extract_numeric_control(el)

            for comp in getattr(el, "components", None) or []:
                _walk_vensim_ast_node(getattr(comp, "ast", None))

    if t_init is not None and t_final is not None and dt is not None:
        if not (math.isfinite(t_init) and math.isfinite(t_final) and math.isfinite(dt)):
            raise SidecarError(400, "INVALID_ARGUMENT", "non-finite PYSD_ODE time bounds")
        if t_final <= t_init or dt <= 0.0:
            raise SidecarError(400, "INVALID_ARGUMENT", "invalid PYSD_ODE time bounds")
        if math.ceil((t_final - t_init) / dt) > _MAX_VENSIM_STEPS:
            raise SidecarError(
                400, "INVALID_ARGUMENT", f"PYSD_ODE step count exceeds {_MAX_VENSIM_STEPS}"
            )
    return t_init, t_final, dt


def _is_root_path_assign(stmt: ast.Assign) -> bool:
    """Match the exact PySD boilerplate `_root = Path(__file__).parent`."""
    if len(stmt.targets) != 1:
        return False
    tgt = stmt.targets[0]
    if not (isinstance(tgt, ast.Name) and tgt.id == "_root"):
        return False
    val = stmt.value
    return (
        isinstance(val, ast.Attribute)
        and val.attr == "parent"
        and isinstance(val.value, ast.Call)
        and isinstance(val.value.func, ast.Name)
        and val.value.func.id == "Path"
        and len(val.value.args) == 1
        and isinstance(val.value.args[0], ast.Name)
        and val.value.args[0].id == "__file__"
        and not val.value.keywords
    )


def _is_init_outer_refs_fn(fn: ast.FunctionDef) -> bool:
    """Match PySD's boilerplate `_init_outer_references(data)` function."""
    if fn.name != "_init_outer_references" or fn.decorator_list:
        return False
    if len(fn.body) != 1 or not isinstance(fn.body[0], ast.For):
        return False
    loop = fn.body[0]
    if not (
        isinstance(loop.target, ast.Name)
        and isinstance(loop.iter, ast.Name)
        and len(loop.body) == 1
        and isinstance(loop.body[0], ast.Assign)
        and not loop.orelse
    ):
        return False
    return True


def _validate_generated_pysd_ast(py_source: str) -> None:
    """Enforce a closed AST allowlist on PySD-generated Python before `pysd.load()`."""
    try:
        tree = ast.parse(py_source, filename="model.py")
    except SyntaxError as exc:
        raise SidecarError(
            400, "INVALID_ARGUMENT", f"generated PySD module has invalid syntax: {exc}"
        ) from exc

    allowed_file_name_ids: set[int] = set()
    allowed_for_node_ids: set[int] = set()

    for stmt in tree.body:
        if isinstance(stmt, ast.Expr):
            if not (isinstance(stmt.value, ast.Constant) and isinstance(stmt.value.value, str)):
                raise SidecarError(
                    400, "INVALID_ARGUMENT", "unexpected top-level expression in PySD module"
                )
            continue
        if isinstance(stmt, ast.Import):
            for alias in stmt.names:
                if alias.name not in _ALLOWED_PYSD_IMPORTS:
                    raise SidecarError(
                        400, "INVALID_ARGUMENT", f"forbidden import in PySD module: {alias.name!r}"
                    )
            continue
        if isinstance(stmt, ast.ImportFrom):
            mod = stmt.module or ""
            if stmt.level != 0 or mod not in _ALLOWED_PYSD_IMPORT_FROM:
                raise SidecarError(
                    400, "INVALID_ARGUMENT", f"forbidden import-from in PySD module: {mod!r}"
                )
            allowed_names = _ALLOWED_PYSD_IMPORT_FROM[mod]
            if allowed_names is not None:
                for alias in stmt.names:
                    if alias.name not in allowed_names:
                        raise SidecarError(
                            400,
                            "INVALID_ARGUMENT",
                            f"forbidden symbol {alias.name!r} from {mod!r}",
                        )
            continue
        if isinstance(stmt, ast.Assign):
            if _is_root_path_assign(stmt):
                val = stmt.value
                assert isinstance(val, ast.Attribute) and isinstance(val.value, ast.Call)
                allowed_file_name_ids.add(id(val.value.args[0]))
            continue
        if isinstance(stmt, ast.FunctionDef):
            if _is_init_outer_refs_fn(stmt):
                allowed_for_node_ids.add(id(stmt.body[0]))
            continue
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"forbidden top-level statement in PySD module: {type(stmt).__name__}",
        )

    for node in ast.walk(tree):
        if not isinstance(node, _ALLOWED_PYSD_AST_NODE_TYPES):
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"forbidden AST node in PySD module: {type(node).__name__}",
            )
        if isinstance(node, ast.For) and id(node) not in allowed_for_node_ids:
            raise SidecarError(400, "INVALID_ARGUMENT", "forbidden loop construct in PySD module")
        if isinstance(node, ast.Attribute):
            norm_attr = unicodedata.normalize("NFKC", node.attr)
            if norm_attr.startswith("_") or norm_attr in _FORBIDDEN_PY_ATTRS:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"forbidden attribute access in PySD module: {node.attr!r}",
                )
        elif isinstance(node, ast.Name):
            norm_id = unicodedata.normalize("NFKC", node.id)
            if norm_id == "__file__" and id(node) not in allowed_file_name_ids:
                raise SidecarError(400, "INVALID_ARGUMENT", "forbidden __file__ access in PySD")
            if norm_id in _FORBIDDEN_PY_NAMES:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"forbidden builtin/module reference in PySD module: {node.id!r}",
                )
        elif isinstance(node, ast.Call) and isinstance(node.func, ast.Name):
            if node.func.id == "Path":
                if not (
                    len(node.args) == 1
                    and isinstance(node.args[0], ast.Name)
                    and id(node.args[0]) in allowed_file_name_ids
                ):
                    raise SidecarError(
                        400, "INVALID_ARGUMENT", "forbidden Path() call in PySD module"
                    )


def _validate_pysd_params(
    raw_params: Any,
    t_init: float | None,
    t_final: float | None,
    dt: float | None,
) -> dict[str, float] | None:
    if raw_params is None:
        return None
    if not isinstance(raw_params, Mapping):
        raise SidecarError(400, "INVALID_ARGUMENT", "spec_json.params must be an object")
    clean: dict[str, float] = {}
    eff_init = t_init
    eff_final = t_final
    eff_dt = dt
    for k, v in raw_params.items():
        key = unicodedata.normalize("NFKC", str(k)).strip()
        if not key or "__" in key or len(key) > 128:
            raise SidecarError(400, "INVALID_ARGUMENT", f"invalid PYSD_ODE param name: {k!r}")
        if isinstance(v, bool) or not isinstance(v, (int, float)):
            raise SidecarError(
                400, "INVALID_ARGUMENT", f"PYSD_ODE param {key!r} must be a finite number"
            )
        fval = float(v)
        if not math.isfinite(fval):
            raise SidecarError(
                400, "INVALID_ARGUMENT", f"PYSD_ODE param {key!r} must be a finite number"
            )
        clean[key] = fval
        upper = key.upper().replace("_", " ")
        if upper == "INITIAL TIME":
            eff_init = fval
        elif upper == "FINAL TIME":
            eff_final = fval
        elif upper == "TIME STEP":
            eff_dt = fval
    if eff_init is not None and eff_final is not None and eff_dt is not None:
        if eff_final <= eff_init or eff_dt <= 0.0:
            raise SidecarError(400, "INVALID_ARGUMENT", "invalid PYSD_ODE param time bounds")
        if math.ceil((eff_final - eff_init) / eff_dt) > _MAX_VENSIM_STEPS:
            raise SidecarError(
                400, "INVALID_ARGUMENT", f"PYSD_ODE step count exceeds {_MAX_VENSIM_STEPS}"
            )
    return clean


def _run_pysd_ode(req: IndustryPhysicsRequest, t0: float) -> IndustryPhysicsResponse:
    try:
        import pysd
        from pysd.builders.python.python_model_builder import ModelBuilder
        from pysd.translators.vensim.vensim_file import VensimFile
    except ImportError as exc:
        raise SidecarError(
            501, "ENGINE_NOT_INSTALLED", "pysd is not installed in this runtime tier"
        ) from exc

    mdl_text = _build_vensim_mdl(req.spec_json)
    tmp_dir = Path(tempfile.mkdtemp(prefix="axpoint_pysd_"))
    try:
        mdl_path = tmp_dir / "model.mdl"
        mdl_path.write_text(mdl_text, encoding="utf-8")
        vf = VensimFile(str(mdl_path))
        vf.parse()
        abs_model = vf.get_abstract_model()
        t_init, t_final, dt = _validate_vensim_abstract_model(abs_model, tmp_dir)
        params = _validate_pysd_params(req.spec_json.get("params"), t_init, t_final, dt)
        py_model_file = Path(ModelBuilder(abs_model).build_model())
        _validate_generated_pysd_ast(py_model_file.read_text(encoding="utf-8"))
        model = pysd.load(str(py_model_file))
        df = model.run(params=params)
    except SidecarError:
        raise
    except Exception as exc:
        raise SidecarError(422, "SIMULATION_FAILED", f"PySD ODE simulation failed: {exc}") from exc
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)

    skip_cols = {"FINAL TIME", "INITIAL TIME", "SAVEPER", "TIME STEP"}
    timestamps = [round(float(t), 6) for t in df.index.tolist()]
    series: dict[str, list[float]] = {}
    final_values: dict[str, float] = {}
    for col in df.columns:
        col_str = str(col)
        if col_str in skip_cols:
            continue
        vals = [round(float(v), 6) for v in df[col].tolist()]
        series[col_str] = vals
        if vals:
            final_values[col_str] = vals[-1]

    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return IndustryPhysicsResponse(
        engine_kind=req.engine_kind,
        converged=True,
        result_json={
            "timestamps": timestamps,
            "series": series,
            "final_values": final_values,
        },
        duration_ms=duration_ms,
    )


def _run_simpy_des(req: IndustryPhysicsRequest, t0: float) -> IndustryPhysicsResponse:
    try:
        import simpy
    except ImportError as exc:
        raise SidecarError(
            501, "ENGINE_NOT_INSTALLED", "simpy is not installed in this runtime tier"
        ) from exc

    spec = req.spec_json
    horizon = float(spec.get("horizon_time", 480.0))
    if not math.isfinite(horizon) or horizon <= 0.0 or horizon > 100_000.0:
        raise SidecarError(400, "INVALID_ARGUMENT", "horizon_time must be in (0, 100000]")

    stations_raw = spec.get("stations")
    if not isinstance(stations_raw, list) or not stations_raw:
        num_servers = int(spec.get("num_servers", 1))
        svc_mean = float(spec.get("service_time_mean", 5.0))
        stations_raw = [
            {
                "name": "station_0",
                "capacity": num_servers,
                "service_time_mean": svc_mean,
            }
        ]

    stations: list[dict[str, Any]] = []
    for idx, st in enumerate(stations_raw):
        if not isinstance(st, Mapping):
            raise SidecarError(400, "INVALID_ARGUMENT", f"invalid station spec at {idx}")
        cap = int(st.get("capacity", 1))
        svc = float(st.get("service_time_mean", 1.0))
        if cap < 1 or svc <= 0.0:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                "station capacity >= 1 and service_time_mean > 0",
            )
        stations.append(
            {
                "name": str(st.get("name", f"station_{idx}")),
                "capacity": cap,
                "service_time_mean": svc,
            }
        )

    if "interarrival_mean" in spec:
        interarrival = float(spec["interarrival_mean"])
    elif "arrival_rate" in spec and float(spec["arrival_rate"]) > 0.0:
        interarrival = 1.0 / float(spec["arrival_rate"])
    else:
        interarrival = 4.0

    if interarrival <= 0.0:
        raise SidecarError(400, "INVALID_ARGUMENT", "interarrival_mean must be > 0")

    max_arrivals = min(50_000, max(1, int(spec.get("max_arrivals", 2000))))
    rng = random.Random(req.random_seed)
    env = simpy.Environment()

    resources = [simpy.Resource(env, capacity=st["capacity"]) for st in stations]
    wait_times: dict[str, list[float]] = {st["name"]: [] for st in stations}
    busy_time: dict[str, float] = {st["name"]: 0.0 for st in stations}
    cycle_times: list[float] = []
    completed_jobs = 0

    def job_process(arrival_t: float) -> Any:
        nonlocal completed_jobs
        for st, res in zip(stations, resources, strict=True):
            req_t = env.now
            with res.request() as token:
                yield token
                wait = float(env.now - req_t)
                wait_times[st["name"]].append(wait)
                svc_dur = rng.expovariate(1.0 / st["service_time_mean"])
                busy_time[st["name"]] += min(svc_dur, max(0.0, horizon - env.now))
                yield env.timeout(svc_dur)
        cycle_times.append(float(env.now - arrival_t))
        completed_jobs += 1

    def arrival_generator() -> Any:
        for _ in range(max_arrivals):
            ia = rng.expovariate(1.0 / interarrival)
            if env.now + ia > horizon:
                break
            yield env.timeout(ia)
            env.process(job_process(float(env.now)))

    env.process(arrival_generator())
    env.run(until=horizon)

    station_stats: list[dict[str, Any]] = []
    bottleneck_name = stations[0]["name"]
    max_avg_wait = -1.0
    for st in stations:
        name = st["name"]
        waits = wait_times[name]
        avg_w = (sum(waits) / len(waits)) if waits else 0.0
        max_w = max(waits) if waits else 0.0
        util = min(1.0, busy_time[name] / (horizon * st["capacity"]))
        if avg_w > max_avg_wait:
            max_avg_wait = avg_w
            bottleneck_name = name
        station_stats.append(
            {
                "name": name,
                "capacity": st["capacity"],
                "jobs_served": len(waits),
                "avg_wait_time": round(avg_w, 6),
                "max_wait_time": round(max_w, 6),
                "utilization": round(util, 6),
            }
        )

    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return IndustryPhysicsResponse(
        engine_kind=req.engine_kind,
        converged=True,
        result_json={
            "horizon_time": horizon,
            "completed_jobs": completed_jobs,
            "throughput_per_time_unit": round(completed_jobs / horizon, 6),
            "avg_cycle_time": round(
                (sum(cycle_times) / len(cycle_times)) if cycle_times else 0.0, 6
            ),
            "bottleneck_station": bottleneck_name,
            "stations": station_stats,
        },
        duration_ms=duration_ms,
    )


def run_industry_physics(
    tenant_id: str, req: IndustryPhysicsRequest
) -> IndustryPhysicsResponse:
    """Execute tenant-gated industry physics simulation (Pandapower, PySD, SimPy)."""
    t0 = time.perf_counter()
    validate_tenant_id(tenant_id)
    if req.engine_kind == "PANDAPOWER_AC_PF":
        return _run_pandapower_ac_pf(req, t0)
    if req.engine_kind == "PANDAPOWER_DC_OPF":
        return _run_pandapower_dc_opf(req, t0)
    if req.engine_kind == "PYSD_ODE":
        return _run_pysd_ode(req, t0)
    if req.engine_kind == "SIMPY_DES":
        return _run_simpy_des(req, t0)
    raise SidecarError(
        400,
        "INVALID_ARGUMENT",
        f"unsupported physics engine_kind: {req.engine_kind!r}",
    )

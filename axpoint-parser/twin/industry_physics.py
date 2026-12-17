from __future__ import annotations

import math
import random
import re
import shutil
import tempfile
import time
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from schemas import IndustryPhysicsRequest, IndustryPhysicsResponse
from security import SidecarError, validate_tenant_id

_SAFE_SD_IDENT_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_ ]{0,63}$")
_SAFE_SD_EXPR_RE = re.compile(r"^[A-Za-z0-9_+\-*/().\s,]+$")
_FORBIDDEN_SD_TOKENS = ("__", "import", "exec", "eval", "open", "system", "os.")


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
        if not hasattr(pn, p_name):
            raise SidecarError(400, "INVALID_ARGUMENT", f"unknown pandapower preset: {p_name!r}")
        return getattr(pn, p_name)()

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
    cleaned = expr.strip()
    lower = cleaned.lower()
    if not cleaned or not _SAFE_SD_EXPR_RE.fullmatch(cleaned):
        raise SidecarError(400, "INVALID_ARGUMENT", f"unsafe expression in {label}: {expr!r}")
    for tok in _FORBIDDEN_SD_TOKENS:
        if tok in lower:
            raise SidecarError(400, "INVALID_ARGUMENT", f"forbidden token in {label}: {tok!r}")
    return cleaned


def _build_vensim_mdl(spec: Mapping[str, Any]) -> str:
    if isinstance(spec.get("vensim_mdl"), str) and spec["vensim_mdl"].strip():
        raw_mdl = spec["vensim_mdl"]
        lower = raw_mdl.lower()
        for tok in _FORBIDDEN_SD_TOKENS:
            if tok in lower:
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"forbidden token in vensim_mdl: {tok!r}",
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
    if math.ceil((t_final - t_init) / dt) > 10_000:
        raise SidecarError(400, "INVALID_ARGUMENT", "PYSD_ODE step count exceeds 10000")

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


def _run_pysd_ode(req: IndustryPhysicsRequest, t0: float) -> IndustryPhysicsResponse:
    try:
        import pysd
    except ImportError as exc:
        raise SidecarError(
            501, "ENGINE_NOT_INSTALLED", "pysd is not installed in this runtime tier"
        ) from exc

    mdl_text = _build_vensim_mdl(req.spec_json)
    tmp_dir = Path(tempfile.mkdtemp(prefix="axpoint_pysd_"))
    try:
        mdl_path = tmp_dir / "model.mdl"
        mdl_path.write_text(mdl_text, encoding="utf-8")
        model = pysd.read_vensim(str(mdl_path))
        params = req.spec_json.get("params")
        df = model.run(params=dict(params) if isinstance(params, Mapping) else None)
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

from __future__ import annotations

import hashlib
import hmac
import math
import shutil
import tempfile
import time
import zipfile
from pathlib import Path
from typing import Any

import numpy as np

from schemas import FmiVersionLiteral, FmuSimulateRequest, FmuSimulateResponse
from security import (
    SidecarError,
    check_xml_safe,
    check_zip,
    resolve_path_under_root,
    safe_tenant_dir,
    validate_tenant_id,
)

MAX_FMU_STEPS = 10_000


def _resolve_fmu_path(tenant_id: str, req: FmuSimulateRequest) -> Path:
    valid_tenant = validate_tenant_id(tenant_id)
    tenant_root = safe_tenant_dir(valid_tenant, create=False)

    if req.storage_rel_path is not None and req.storage_rel_path.strip():
        raw_rel = req.storage_rel_path.strip()
        if "\x00" in raw_rel:
            raise SidecarError(400, "INVALID_ARGUMENT", "NUL byte in storage_rel_path")
        raw_path = Path(raw_rel)
        if raw_path.is_absolute() or raw_rel.startswith("tenants/"):
            candidate = resolve_path_under_root(raw_rel, required_prefix=tenant_root)
        else:
            candidate = resolve_path_under_root(
                tenant_root / raw_rel, required_prefix=tenant_root
            )
    else:
        slug = req.model_slug.strip()
        if not slug or ".." in slug or "/" in slug or "\\" in slug or "\x00" in slug:
            raise SidecarError(400, "INVALID_ARGUMENT", f"invalid model_slug: {req.model_slug!r}")
        filename = slug if slug.lower().endswith(".fmu") else f"{slug}.fmu"
        candidate = resolve_path_under_root(
            tenant_root / "fmu" / filename, required_prefix=tenant_root
        )

    if candidate.suffix.lower() != ".fmu":
        raise SidecarError(400, "INVALID_ARGUMENT", "target model file must have .fmu extension")
    if not candidate.is_file():
        raise SidecarError(404, "FILE_NOT_FOUND", f"FMU model not found: {candidate.name}")
    return candidate


def _build_input_array(
    req: FmuSimulateRequest, n_steps: int
) -> np.ndarray | None:
    if not req.input_series:
        return None
    var_names = sorted(req.input_series.keys())
    lengths = {len(req.input_series[k]) for k in var_names}
    if not lengths or 0 in lengths:
        raise SidecarError(400, "INVALID_ARGUMENT", "input_series vectors must be non-empty")
    n_pts = min(lengths)
    if n_pts == 1:
        t_grid = np.array([req.start_time], dtype=np.float64)
    else:
        t_grid = np.linspace(req.start_time, req.stop_time, n_pts, dtype=np.float64)
    _ = n_steps
    dtype_fields: list[tuple[str, Any]] = [("time", np.float64)] + [
        (name, np.float64) for name in var_names
    ]
    arr = np.zeros(n_pts, dtype=np.dtype(dtype_fields))
    arr["time"] = t_grid
    for name in var_names:
        arr[name] = np.asarray(req.input_series[name][:n_pts], dtype=np.float64)
    return arr


def run_fmu_simulate(tenant_id: str, req: FmuSimulateRequest) -> FmuSimulateResponse:
    """Validate, sandbox-extract, and co-simulate an FMI 2.0/3.0 .fmu archive via FMPy."""
    t0 = time.perf_counter()
    if not math.isfinite(req.start_time) or not math.isfinite(req.stop_time):
        raise SidecarError(400, "INVALID_ARGUMENT", "start_time and stop_time must be finite")
    if req.stop_time <= req.start_time:
        raise SidecarError(400, "INVALID_ARGUMENT", "stop_time must be > start_time")
    if not math.isfinite(req.step_size) or req.step_size <= 0.0:
        raise SidecarError(400, "INVALID_ARGUMENT", "step_size must be positive and finite")

    n_steps = int(math.ceil((req.stop_time - req.start_time) / req.step_size))
    if n_steps <= 0 or n_steps > MAX_FMU_STEPS:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"FMU simulation steps ({n_steps}) must be between 1 and {MAX_FMU_STEPS}",
        )

    fmu_path = _resolve_fmu_path(tenant_id, req)
    raw_bytes = fmu_path.read_bytes()

    if req.sha256_hex is not None and req.sha256_hex.strip():
        actual_sha = hashlib.sha256(raw_bytes).hexdigest().lower()
        expected_sha = req.sha256_hex.strip().lower()
        if not hmac.compare_digest(actual_sha, expected_sha):
            raise SidecarError(400, "CHECKSUM_MISMATCH", "FMU archive SHA-256 mismatch")

    check_zip(raw_bytes)
    with zipfile.ZipFile(fmu_path, "r") as zf:
        if "modelDescription.xml" not in zf.namelist():
            raise SidecarError(
                422, "PARSE_MALFORMED", "FMU archive is missing modelDescription.xml"
            )
        xml_bytes = zf.read("modelDescription.xml")
        check_xml_safe(xml_bytes)

    try:
        import fmpy
    except ImportError as exc:
        raise SidecarError(
            501, "ENGINE_NOT_INSTALLED", "fmpy is not installed in this runtime tier"
        ) from exc

    input_arr = _build_input_array(req, n_steps)
    tmp_dir = Path(tempfile.mkdtemp(prefix="axpoint_fmu_"))
    try:
        unzip_dir = tmp_dir / "unpacked"
        unzip_dir.mkdir(parents=True, exist_ok=True)
        fmpy.extract(str(fmu_path), unzipdir=str(unzip_dir))
        md = fmpy.read_model_description(str(unzip_dir))
        raw_ver = str(getattr(md, "fmiVersion", "2.0"))
        fmi_ver: FmiVersionLiteral = "3.0" if raw_ver.startswith("3") else "2.0"

        fmu_target = str(unzip_dir)
        sim_res = fmpy.simulate_fmu(
            fmu_target,
            model_description=md,
            start_time=float(req.start_time),
            stop_time=float(req.stop_time),
            step_size=float(req.step_size),
            output_interval=float(req.step_size),
            start_values=dict(req.start_values),
            input=input_arr,
            output=list(req.output_vars) if req.output_vars else None,
            fmi_type="CoSimulation",
        )
    except SidecarError:
        raise
    except Exception as exc:
        raise SidecarError(
            422,
            "SIMULATION_FAILED",
            f"FMPy co-simulation failed: {exc}",
        ) from exc
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)

    names = list(sim_res.dtype.names or ())
    timestamps = (
        [round(float(v), 9) for v in sim_res["time"]] if "time" in names else []
    )
    requested_vars = req.output_vars or [n for n in names if n != "time"]
    outputs: dict[str, list[float]] = {}
    for var_name in requested_vars:
        if var_name in names:
            outputs[var_name] = [round(float(v), 9) for v in sim_res[var_name]]

    duration_ms = max(0, int((time.perf_counter() - t0) * 1000))
    return FmuSimulateResponse(
        fmi_version=fmi_ver,
        timestamps=timestamps,
        outputs=outputs,
        duration_ms=duration_ms,
    )

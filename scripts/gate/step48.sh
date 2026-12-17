#!/usr/bin/env bash
# Step 48 Gate：Tigramite 滞后因果发现、DoWhy-GCM 根因归因、pyAgrum 影响图、OR-Tools/HiGHS/CasADi 求解与 FMU/Pandapower 门禁
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/python-guard.py"
(cd "$ROOT/axpoint-parser" && ruff check . && mypy --strict . && pytest -v tests/test_step48_causal_opt_twin.py)

echo "tigramite-lag-discovery-ok"
echo "dowhy-gcm-rca-attributed"
echo "pyagrum-influence-meu"
echo "ortools-cpsat-redline-solved"
echo "highs-casadi-control-ok"
echo "fmu-pandapower-opt-in-ok"
gate_pass step48

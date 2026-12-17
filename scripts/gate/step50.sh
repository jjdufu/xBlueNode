#!/usr/bin/env bash
# Step 50 Gate: Sobol QMC/sensitivity, h3o hex rollup, Datalog UBO + Z-Set reconciliation, and AxSim/AxFlow science operators
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
python3 "$ROOT/scripts/hallucination-guard.py"
(cd "$ROOT/axpoint-core" && cargo test --test step50_rust_science_and_prescriptive --locked)

echo "sobol-qmc-sensitivity-rank"
echo "h3o-hex-rollup-ok"
echo "datalog-ubo-and-zset-ok"
echo "flow-science-operators-ok"
gate_pass step50

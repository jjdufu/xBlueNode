#!/usr/bin/env bash
# Step 49 Gate：DuckPGQ 安全等价、HippoRAG 2 PPR 六路召回、hg_edges 双时态失效与四后端图算法路由
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
(cd "$ROOT/axpoint-core" && cargo test --test step49_duckpgq_ppr_and_router --locked)

echo "duckpgq-csr-masked-match"
echo "hipporag-ppr-6way-recall"
echo "sidecar-raphtory-leiden-routed"
gate_pass step49

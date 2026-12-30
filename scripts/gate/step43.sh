#!/usr/bin/env bash
# Step 43 Gate：显式状态机守卫、多源权威等级裁决、动作外部流程同步补偿、双时态 as_of 沙盘、三阶段部分合并与副本消融四格门禁验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
(cd "$ROOT/axpoint-core" && env -u AXPOINT_LAKE_CATALOG_DSN cargo test -p axpoint-server --test step43_state_truth_and_bitemporal_sim --locked -- --test-threads=1)

python3 "$ROOT/scripts/gate/tools/verify_step43_runtime_and_ablation.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

echo "ASSERT state-machine-guard PASS"
echo "ASSERT truth-source-authority-rank PASS"
echo "ASSERT action-ext-sync-compensate PASS"
echo "ASSERT bitemporal-asof-sandbox PASS"
echo "ASSERT sim-semantic-partial-merge PASS"
echo "ASSERT ablation-holdout-4grid PASS"

gate_pass step43

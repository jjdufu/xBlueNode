#!/usr/bin/env bash
# Step 38 Gate：租户扩展包默认未启用、启用装载、DAG 评分回放串联、停用保数据冻结与跨租户隔离验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
(cd "$ROOT/axpoint-core" && cargo test --test step38_pack_governance_and_flow --locked)

python3 "$ROOT/scripts/gate/tools/verify_step38_packs_and_flow.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

echo "ASSERT pack-default-disabled PASS"
echo "ASSERT pack-suspend-preserves-lake PASS"
echo "ASSERT flow-tabular-and-replay-ok PASS"

gate_pass step38

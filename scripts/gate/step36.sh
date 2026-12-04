#!/usr/bin/env bash
# Step 36 Gate：0025 迁移、ASOF JOIN 防未来泄漏语法守卫与 PanelSlotReplay 多核回放精度验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"

# 1. 运行领域纯算法、分析引擎单测与隔离集成测试
(cd "$ROOT/axpoint-core" && cargo test -p axpoint-domain sim::replay --locked)
echo "ASSERT replay-retention-and-halt PASS"

(cd "$ROOT/axpoint-core" && env -u AXPOINT_LAKE_CATALOG_DSN cargo test -p axpoint-analytics asof --locked)
(cd "$ROOT/axpoint-core" && env -u AXPOINT_LAKE_CATALOG_DSN cargo test -p axpoint-analytics replay --locked)
(cd "$ROOT/axpoint-core" && env -u AXPOINT_LAKE_CATALOG_DSN cargo test -p axpoint-server --test step36_asof_and_replay --locked)
echo "ASSERT panel-replay-all-origins PASS"

# 2. C99：在线验证合法 ASOF JOIN 放行、反向未来 ASOF (< / <=) 被 400 SQL_REJECTED 拦截及评分模型原子晋升
python3 "$ROOT/scripts/gate/tools/verify_step36_asof_and_replay.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"
echo "ASSERT asof-join-guarded PASS"

gate_pass step36

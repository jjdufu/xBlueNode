#!/usr/bin/env bash
# Step 51 Gate：Phase 7 六域科学工作台前端构建、web-guard 零告警与组件交互验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/web-guard.py"
(cd "$ROOT/xbluenode-web" && npm run build)
PW_PORT="${PLAYWRIGHT_PORT:-$(( 4188 + ${WT_SLOT:-0} * 100 ))}"
(cd "$ROOT/xbluenode-web" && AXPOINT_E2E_LIVE="${AXPOINT_E2E_LIVE:-1}" CORE_BASE_URL="$CORE_BASE_URL" AXPOINT_DEV_TOKEN="$AXPOINT_DEV_TOKEN" VITE_DEV_TOKEN="$AXPOINT_DEV_TOKEN" PLAYWRIGHT_PORT="$PW_PORT" npx playwright test e2e/step51-scientific-workbench.spec.ts)

echo "v7-workbench-six-panels-ok"
gate_pass step51

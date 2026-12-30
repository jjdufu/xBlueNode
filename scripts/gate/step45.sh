#!/usr/bin/env bash
# Step 45 Gate：Phase 6 七域工作台静态守卫、零告警生产构建与增量看板工作台 E2E 验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/web-guard.py"
(cd "$ROOT/xbluenode-web" && npm run build)
PW_PORT="${PLAYWRIGHT_PORT:-$(( 4185 + ${WT_SLOT:-0} * 100 ))}"
(cd "$ROOT/xbluenode-web" && PLAYWRIGHT_PORT="$PW_PORT" npx playwright test e2e/step45-v6-workbench.spec.ts)

echo "ASSERT view-copilot-incremental-patch PASS"
gate_pass step45

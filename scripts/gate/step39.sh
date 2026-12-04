#!/usr/bin/env bash
# Step 39 Gate：前端严格类型/文案守卫、区间与回撤双图表渲染、行内体检抽屉与沉浸多页签验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/web-guard.py"
(cd "$ROOT/xbluenode-web" && npm test -- --run && npm run build)
(cd "$ROOT/xbluenode-web" && PLAYWRIGHT_PORT="${PLAYWRIGHT_PORT:-4179}" npx playwright test e2e/step39-temporal-widgets.spec.ts)

gate_pass step39

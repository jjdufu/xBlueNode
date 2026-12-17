#!/usr/bin/env bash
# Step 52 Gate：Phase 7 全栈静态守卫、四大行业科学基准、五大对抗红队、全旅程 E2E 与 120 项追溯总验
set -euo pipefail
source "$(dirname "$0")/lib.sh"

if [[ -n "${NAMING_DENYLIST:-}" || -f "$ROOT/.env" ]]; then
  bash "$ROOT/scripts/naming-guard.sh"
fi
python3 "$ROOT/scripts/lint-guard.py"
python3 "$ROOT/scripts/web-guard.py"
python3 "$ROOT/scripts/python-guard.py"
python3 "$ROOT/scripts/hallucination-guard.py"
python3 "$ROOT/scripts/docs-and-plans-guard.py"
python3 "$ROOT/scripts/check_routes.py" \
  --routes "$ROOT/axpoint-core/crates/axpoint-server/src/routes" \
  --index "$ROOT/docs/standards/A4-API-CONTRACT-INDEX.md"
python3 "$ROOT/scripts/check_traceability.py" \
  "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md" \
  "$ROOT/scripts/gate"
bash "$ROOT/scripts/check-write-scope.sh" --self-test

python3 "$ROOT/scripts/gate/tools/verify_step52_benchmarks.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

python3 "$ROOT/scripts/gate/tools/verify_step52_redteam.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

PW_PORT="${PLAYWRIGHT_PORT:-$(( 4190 + ${WT_SLOT:-0} * 100 ))}"
(cd "$ROOT/xbluenode-web" && AXPOINT_E2E_LIVE=1 CORE_BASE_URL="$CORE_BASE_URL" AXPOINT_DEV_TOKEN="$AXPOINT_DEV_TOKEN" VITE_DEV_TOKEN="$AXPOINT_DEV_TOKEN" PLAYWRIGHT_PORT="$PW_PORT" npx playwright test e2e/v7-scientific-modeling-and-prescriptive.spec.ts)

C_CNT=$(grep -cE '^\| C[0-9]{2,3} ' "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md")
D_CNT=$(grep -cE '^\| D[0-9]{2} ' "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md")
[[ "$C_CNT" -eq 120 && "$D_CNT" -eq 28 ]] || _fail "traceability-120-ok" "expected 120 C-items and 28 D-items, got C=$C_CNT D=$D_CNT"

echo "v7-four-worlds-bench-pass"
echo "v7-five-redteam-pass"
echo "traceability-120-ok"
gate_pass step52

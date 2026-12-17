#!/usr/bin/env bash
# Step 46 Gate：Phase 6 全栈静态守卫、五项对抗红队、跨七域全旅程 E2E 与 112 项能力 + 28 类数据源总溯源验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

# 1. 全套 G1 静态守卫与路由契约校验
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
bash "$ROOT/scripts/check-write-scope.sh" --self-test

# 2. 五大对抗红队（RT-46-01～RT-46-05）与 D28 分片上传 SHA-256 去重验证
python3 "$ROOT/scripts/gate/tools/verify_step46_redteam.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN" \
  --migration-db-url "${MIGRATION_DATABASE_URL:-}"
echo "ASSERT chunked-upload-dedup-ok PASS"

# 3. Phase 6 跨七域全旅程 Playwright E2E（独立桩模式 + AXPOINT_E2E_LIVE=1 真实后端双轨全绿）
PW_PORT_STUB="${PLAYWRIGHT_PORT:-$(( 4186 + ${WT_SLOT:-0} * 100 ))}"
PW_PORT_LIVE="$(( PW_PORT_STUB + 1 ))"

(cd "$ROOT/xbluenode-web" && CI=1 AXPOINT_E2E_LIVE=0 PLAYWRIGHT_PORT="$PW_PORT_STUB" npx playwright test e2e/v6-federated-runtime-and-factory.spec.ts)
(cd "$ROOT/xbluenode-web" && AXPOINT_E2E_LIVE=1 CORE_BASE_URL="$CORE_BASE_URL" AXPOINT_DEV_TOKEN="$AXPOINT_DEV_TOKEN" VITE_DEV_TOKEN="$AXPOINT_DEV_TOKEN" PLAYWRIGHT_PORT="$PW_PORT_LIVE" npx playwright test e2e/v6-federated-runtime-and-factory.spec.ts)
echo "ASSERT v6-journey-pass PASS"

# 4. C112 & D28：核验 112 项能力与 28 类数据源完整溯源
C_CNT=$(grep -cE '^\| C[0-9]{2,3} ' "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md")
D_CNT=$(grep -cE '^\| D[0-9]{2} ' "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md")
[[ "$C_CNT" -ge 112 && "$D_CNT" -ge 28 ]] || _fail "traceability-112-ok" "expected >=112 C-items and >=28 D-items, got C=$C_CNT D=$D_CNT"
python3 "$ROOT/scripts/check_traceability.py" \
  "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md" \
  "$ROOT/scripts/gate"
echo "ASSERT traceability-112-ok PASS"

gate_pass step46

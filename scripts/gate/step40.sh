#!/usr/bin/env bash
# Step 40 Gate：默认静默零暴露、cn_equity_research 按需启用装载、L4 认证、三重基准回放、零幻觉简评与 104 项总溯源验收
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

# 2. Sidecar cn_equity_research 扩展数据提供器单测（双通道切换与确定性离线种子）
if [[ -f "$ROOT/axpoint-parser/tests/test_cn_equity_pack.py" ]]; then
  (cd "$ROOT/axpoint-parser" && env -u AXPOINT_LAKE_CATALOG_DSN pytest -q tests/test_cn_equity_pack.py)
fi

# 3. 验证全新隔离租户默认 enabled == false 且同步被 403 PACK_DISABLED 拦截；
#    切换 enabled = true 运行离线确定性种子装载、PIT ASOF JOIN、200 分归因恒等、
#    12 格 × 5 步三重基准回放、零幻觉简评与 2 页 PDF 摘要、子图 L4_CERTIFIED，
#    以及 enabled = false 停用冻结且 DuckLake 与台账行数 100% 保留
bash "$ROOT/scripts/seed/showcase/cn_equity_research.sh" --verify-lifecycle

PULSE_S40=$(api GET /api/axops/pulse)
expect_json "cn-equity-pulse-l4-certified" "$PULSE_S40" '
  ((.subgraphs | map(select(.slug == "cn_equity_research"))[0].cert_level) == "L4_CERTIFIED")
  and ((.subgraphs | map(select(.slug == "cn_equity_research"))[0].node_count) >= 250)
'

EQ_DASH=$(api GET /api/xblueview/dashboards/by-slug/cn-equity-workbench)
expect_json "cn-equity-workbench-6-tabs-published" "$EQ_DASH" '
  .status == "PUBLISHED"
  and ((.canvas.view_tabs | length) == 6)
  and ((.widgets | length) >= 20)
'

echo "ASSERT extension-feed-pit-sync-ok PASS"
echo "ASSERT equity-pack-opt-in-l4 PASS"
echo "ASSERT equity-triple-benchmark-and-grounded-brief PASS"

# 4. Playwright 端到端旅程验证（独立桩模式 + AXPOINT_E2E_LIVE=1 真实后端双轨全绿）
PW_PORT_STUB="${PLAYWRIGHT_PORT:-$(( 4180 + ${WT_SLOT:-0} * 100 ))}"
PW_PORT_LIVE="$(( PW_PORT_STUB + 1 ))"

(cd "$ROOT/xbluenode-web" && CI=1 AXPOINT_E2E_LIVE=0 PLAYWRIGHT_PORT="$PW_PORT_STUB" npx playwright test e2e/v5-temporal-and-packs.spec.ts)
(cd "$ROOT/xbluenode-web" && AXPOINT_E2E_LIVE=1 CORE_BASE_URL="$CORE_BASE_URL" AXPOINT_DEV_TOKEN="$AXPOINT_DEV_TOKEN" VITE_DEV_TOKEN="$AXPOINT_DEV_TOKEN" PLAYWRIGHT_PORT="$PW_PORT_LIVE" npx playwright test e2e/v5-temporal-and-packs.spec.ts)

# 5. C104 & D27：核验 104 项能力与 27 类数据源完整溯源
C_CNT=$(grep -cE '^\| C[0-9]{2,3} ' "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md")
D_CNT=$(grep -cE '^\| D[0-9]{2} ' "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md")
[[ "$C_CNT" -ge 104 && "$D_CNT" -ge 27 ]] || _fail "traceability-104-ok" "expected >=104 C-items and >=27 D-items, got C=$C_CNT D=$D_CNT"
python3 "$ROOT/scripts/check_traceability.py" \
  "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md" \
  "$ROOT/scripts/gate"
echo "ASSERT traceability-104-ok PASS"

gate_pass step40

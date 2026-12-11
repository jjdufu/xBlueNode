#!/usr/bin/env bash
# Step 44 Gate：.axpack.zip 零秘密打包回环、两级共享仓库与即时熔断、TS/Python SDK 严格类型校验与 MCP OAuth PKCE 验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
python3 "$ROOT/scripts/hallucination-guard.py"
(cd "$ROOT/axpoint-core" && env -u AXPOINT_LAKE_CATALOG_DSN cargo test -p axpoint-server --test step44_pack_registry_sdk_and_oauth --locked -- --test-threads=1)

python3 "$ROOT/scripts/gate/tools/verify_step44_factory_and_sdk.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN" \
  --tsc-bin "$ROOT/xbluenode-web/node_modules/.bin/tsc"

echo "ASSERT axpack-export-strips-secrets PASS"
echo "ASSERT registry-subscribe-and-revoke PASS"
echo "ASSERT typed-sdk-ts-py-compile PASS"
echo "ASSERT mcp-oauth-pkce-ok PASS"

gate_pass step44

#!/usr/bin/env bash
# Step 37 Gate：截面评分卡恒等核验、Embargo 零未来泄漏红队测试、PROPOSED 隔离与 EXTENSION_FEED 阻断验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/python-guard.py"
(cd "$ROOT/axpoint-parser" && ruff check . && mypy --strict . && env -u AXPOINT_LAKE_CATALOG_DSN pytest -v tests/test_scoring_embargo.py tests/test_extension_feed.py)

python3 "$ROOT/scripts/gate/tools/verify_step37_scoring_and_feed.py" \
  --core-url "$CORE_BASE_URL" \
  --parser-url "$PARSER_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

echo "ASSERT scorecard-breakdown-exact PASS"
echo "ASSERT embargo-zero-leakage PASS"
echo "ASSERT score-model-proposed-isolated PASS"
echo "ASSERT extension-feed-disabled-403 PASS"

gate_pass step37

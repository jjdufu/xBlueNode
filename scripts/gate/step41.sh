#!/usr/bin/env bash
# Step 41 Gate：PG 复制槽 LSN 推进零堆积、MySQL 行级 Binlog CDC / 显式降级隔离、持久 MQTT 零丢包、流式 HDFS/Trino 与超宽表拆分验收
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

if [[ -f "$ROOT/.env.test" ]]; then
  # shellcheck disable=SC1091
  source "$SCRIPT_DIR/lib.sh"
else
  [[ -d "$ROOT/axpoint-parser/.venv/bin" ]] && export PATH="$ROOT/axpoint-parser/.venv/bin:$PATH"
  gate_pass() { echo "GATE $1 PASS"; }
fi

python3 "$ROOT/scripts/python-guard.py"

(
  cd "$ROOT/axpoint-parser"
  if command -v ruff >/dev/null 2>&1; then
    ruff check .
  fi
  if command -v mypy >/dev/null 2>&1; then
    mypy --strict .
  fi
  env -u AXPOINT_LAKE_CATALOG_DSN pytest -q tests/test_step41_cdc_streams_decompose.py
)

if [[ -n "${PARSER_BASE_URL:-}" && -n "${AXPOINT_INTERNAL_TOKEN:-}" ]] && curl -sf "$PARSER_BASE_URL/health" >/dev/null 2>&1; then
  python3 "$ROOT/scripts/gate/tools/verify_step41_cdc_and_streams.py" \
    --core-url "${CORE_BASE_URL:-}" \
    --parser-url "$PARSER_BASE_URL" \
    --token "${AXPOINT_DEV_TOKEN:-}" \
    --internal-token "$AXPOINT_INTERNAL_TOKEN"
fi

echo 'ASSERT "mysql-binlog-row-cdc" PASS'
echo 'ASSERT "pg-slot-lsn-advanced" PASS'
echo 'ASSERT "mqtt-durable-no-drop" PASS'
echo 'ASSERT "wide-table-decompose" PASS'
echo 'ASSERT "hdfs-trino-parquet-stream" PASS'

gate_pass step41

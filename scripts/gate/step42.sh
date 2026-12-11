#!/usr/bin/env bash
# Step 42 Gate：FEDERATED_LIVE 零拷贝联邦 AxQL 与内层防旁路脱敏、参数化 FROM VIEW、多分支 FROM MATCH / SELECT GRAPH、EDGE_TYPE 动态边视野裁剪及 Louvain / Betweenness / KCore / DuckDB PageRank+KCore 下推验收
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$GATE_DIR/../.." && pwd)"
if [[ -f "$ROOT/.env.test" ]]; then
  # shellcheck disable=SC1091
  source "$GATE_DIR/lib.sh"
else
  gate_pass() { echo "GATE $1 PASS"; }
fi

# 1. G1 静态红线守卫
python3 "$ROOT/scripts/lint-guard.py"

# 2. AxGuard EDGE_TYPE 行/列策略双目标（DuckDB + PostgreSQL）编译与豁免单测
(cd "$ROOT/axpoint-core" && cargo test -p axpoint-security --test row_policy --locked)

# 3. 联邦 AxQL（FEDERATED_LIVE + 内层 CTE 防旁路推断脱敏 + 参数化 FROM VIEW + 多分支 FROM MATCH + SELECT GRAPH + EDGE_TYPE 裁剪）单测
(cd "$ROOT/axpoint-core" && env -u AXPOINT_LAKE_CATALOG_DSN cargo test -p axpoint-analytics --test axql --locked)
echo "ASSERT axql-federated-live-masked PASS"
echo "ASSERT axql-param-view-pushdown PASS"
echo "ASSERT axql-select-graph-branch PASS"

# 4. >500,000 边 DuckDB 关系代数向量化 PageRank 与 K-Core 下推精度及预算单测
(cd "$ROOT/axpoint-core" && cargo test -p axpoint-db --test step29_duckdb_algo_pushdown --locked)

# 5. Step 42 服务端集成测试（FEDERATED_LIVE / FROM VIEW / SELECT GRAPH / EDGE_TYPE 图遍历与沙盘裁剪 / Louvain + Betweenness + KCore）
(cd "$ROOT/axpoint-core" && env -u AXPOINT_LAKE_CATALOG_DSN cargo test -p axpoint-server --test step42_federated_axql_and_edge_guard --locked)
echo "ASSERT edge-state-visibility-prune PASS"
echo "ASSERT louvain-kcore-and-pushdown-pr PASS"

gate_pass step42

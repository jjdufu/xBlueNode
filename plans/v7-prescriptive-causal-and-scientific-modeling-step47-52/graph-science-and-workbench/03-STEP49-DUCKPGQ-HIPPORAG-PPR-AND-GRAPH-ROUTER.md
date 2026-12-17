# 03 · Step 49：`DuckPGQ` SQL/PGQ 加速、`HippoRAG 2` PPR 第 6 路召回、双时态知识边与四后端图路由

本步在 Rust 分析、检索引擎与图查询层落地四项确定性性能与精度跃升：
1. **`DuckPGQ` SQL/PGQ 扩展预装与 `AxQL` CSR 加速**：在镜像构建期预装 DuckDB 2.0 社区扩展 `duckpgq`，为 `AxQL` 变长路径与最短路查询启用内存压缩稀疏行（CSR）图匹配加速，并 100% 保持既有 `AxGuard` 行/边动态视野剪枝与防侧信道脱敏语义；
2. **`HippoRAG 2` 个性化 PageRank（PPR）第 6 路多跳召回与 `hg_edges` 双时态有效期**：在 `axpoint-domain::algo::ppr` 以纯 Safe Rust 实现确定性 PPR，升级 `AxQuery` 为六路融合召回，同时在文档抽取知识边引入事实失效窗口消解新旧文档冲突；
3. **对称防扇出聚合（Symmetric Aggregates）与多步 Logical Form 复合查询规划**：吸收 `Malloy` 多对多去重聚合编译技巧与确定性逻辑形式中间层，增强复杂跨表与多模态复合问数能力；
4. **四后端科学图算法统一路由**：将图计算引擎升级为 `PETGRAPH_MEMORY | DUCKDB_PUSHDOWN | DUCKPGQ_CSR | SIDECAR_SCIENCE` 四后端按规模与算法种类自动路由，在路由前统一执行权限校验与边级视野剪枝。

总览索引与工程约束见 [00-V7-MASTER-INDEX.md](../00-V7-MASTER-INDEX.md)、[IRON_RULES.md](../../../IRON_RULES.md)、[API_CONTRACT.md](../../../docs/API_CONTRACT.md) 与 [A1-CONVENTIONS-ENUMS-ROUTES.md](../../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md)。

---

## 49.0 目标、前置与契约

- **目标**：
  1. **DuckPGQ 预装与安全编译器（`axpoint-analytics`）**：
     - 在 Core 与 Sidecar 镜像构建阶段执行 `INSTALL duckpgq FROM community;`，运行期严禁联网下载扩展；在 `session.rs` 中仅对经过 `AxQL` 编译器标记的受控会话执行 `LOAD duckpgq; SET active_grammar_extensions = ['duckpgq'];`；
     - 在 `axql/match_plan.rs` 中，当 `MATCH` 含变长跳数（`[*1..k]`，`k >= 2`）或 `ANY SHORTEST` 路径语法且检测到 `duckpgq` 可用时，先将经过 `AxGuard` 行级过滤、边级 `STATE_DRIVEN` 剪枝与 `ax_mask_*` 内层脱敏的实体/边投影固化为会话级临时表，再构建 `CREATE TEMPORARY PROPERTY GRAPH` 并通过 `GRAPH_TABLE (...)` 执行 CSR 路径求解；
     - 若运行环境未预装 `duckpgq` 或触发不支持的语法边界，确定性回退至既有递归 CTE 编译路径并在 `AxqlCompilePlan.execution_backend` 显式回传 `DUCKPGQ_CSR` 或 `DUCKDB_CTE`。
  2. **纯 Rust `HippoRAG 2` PPR 召回与 `hg_edges` 双时态事实有效期**：
     - 在 `axpoint-domain/src/algo/ppr.rs` 实现纯 Safe Rust 幂迭代 Personalized PageRank（确定性节点序、支持阻尼系数 `alpha = 0.85`、残差收敛阈值 `1e-9` 与个性化重启权重向量 `seed_weights`）；
     - 升级 `AxQuery` 知识检索管线（`routes/documents.rs` + `axpoint-db`）：在 `EntityLink` 召回命中种子实体后，于租户局部 `hg_entities ↔ hg_paras` 诱导二部图上执行 PPR 扩散，按节点稳态访问概率排序取 Top-K 段落作为 **第 6 路召回（`PPR_MULTIHOP`）** 并入 RRF 与 `RERANK` 精排；
     - 改造知识抽取入库（`knowledge_sync.rs`）与检索查询：对同主体同关系类型的新版文档事实自动封口旧边 `valid_to = NOW()` 并写入 `invalidated_by`；问答默认仅召回 `valid_to IS NULL` 的有效事实，支持显式传 `as_of` 回溯历史知识。
  3. **对称防扇出聚合与 Logical Form 复合问数**：
     - 升级 `axpoint-analytics/src/axql/fanout_guard.rs`：面对多对多桥表关联导致的行重复膨胀，利用确定性行键 `SUM(DISTINCT ...)` 等价的哈希分组去重 CTE（Symmetric Aggregates）保证主对象度量加总零重复；
     - 升级 `axpoint-analytics/src/nl2sql/intent.rs`：引入受限 JSON Schema 定义的 `LogicalFormPlan`（`steps: [RETRIEVE_DOCS | GRAPH_TRAVERSE | METRIC_AGG | SIM_QUERY]`），在编译复杂复合问题时拆分为确定性有序工具链，禁止模型在步骤间心算汇总。
  4. **四后端科学图算法统一路由**：
     - 扩展 `GraphAlgoBackend` 为 `PETGRAPH_MEMORY | DUCKDB_PUSHDOWN | DUCKPGQ_CSR | SIDECAR_SCIENCE`；
     - 在 `axpoint-db/src/graph_query.rs` 与 `routes/analytics.rs` 实现统一路由表：
       - `DEGREE / PAGERANK / WCC / SCC / LPA / LOUVAIN / BETWEENNESS / KCORE`：小中图走 `PETGRAPH_MEMORY`，超 50 万边走 `DUCKDB_PUSHDOWN`；
       - 变长最短路 / 局部聚类系数：优先走 `DUCKPGQ_CSR`；
       - `LEIDEN_MULTIPLEX / TEMPORAL_MOTIF / MAX_FLOW_MIN_CUT / HYPERGRAPH_CENTRALITY / NESTED_SBM / WEIGHTED_BETWEENNESS_APPROX`：在 Core 完成租户 RLS 读取、边级动态视野剪枝与 PII 剥离后，仅将脱敏节点 ID、边权、边类型与时间戳流式发往 Sidecar `/graph/science/run`，结果持久化回 `xb_graph_algo_results`。
- **前置**：L28 先行契约 PR（含 `0031` 迁移）已合入。
- **覆盖能力项**：
  - `C117`：`step49` `"duckpgq-csr-masked-match"`、`"hipporag-ppr-6way-recall"`、`"sidecar-raphtory-leiden-routed"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-analytics-guard` | 新建 / 修改 | `axpoint-core/crates/axpoint-domain/src/algo/{mod.rs,ppr.rs}` | 纯 Safe Rust 确定性 Personalized PageRank 内核与单元测试 |
| `squad-analytics-guard` | 修改 | `axpoint-core/crates/axpoint-analytics/src/{session.rs,axql/match_plan.rs,axql/fanout_guard.rs,nl2sql/intent.rs}` | DuckPGQ 扩展安全加载与 CSR 编译下推、对称防扇出聚合、Logical Form 复合问数规划 |
| `squad-analytics-guard` | 修改 | `axpoint-core/crates/axpoint-db/src/{graph_query.rs,graph_algo_duckdb.rs,analytics_repo.rs}`、`axpoint-core/crates/axpoint-server/src/routes/{analytics.rs,documents.rs}`、`axpoint-core/crates/axpoint-server/tests/step49_duckpgq_ppr_and_router.rs` | 六路 PPR 召回与 `hg_edges` 有效期过滤、四后端图算法路由及集成测试 |
| `squad-qa` | 新建 | `scripts/gate/step49.sh` | 验证 DuckPGQ 与 CTE 安全结果等价、PPR 6 路多跳召回提升、双时态知识边失效与四后端路由 |

---

## 49.1 四后端图算法路由与安全不变量

```text
用户请求（携带 AuthPrincipal）
   │
   ▼
[Core 统一前置门禁]
   1. 租户 RLS 事务读取目标子图节点与关系（支持 as_of / window）
   2. 执行 AxGuard 节点级 + 边级 STATE_DRIVEN 动态视野剪枝（不可见边直接物理剔除）
   3. 仅提取纯拓扑元数据 (node_id, edge_type, weight, event_ts) — 零敏感属性出域
   │
   ├── 经典图算法 & |E| <= 500_000 ────────────► PETGRAPH_MEMORY
   ├── 经典图算法 & 500_000 < |E| <= 10_000_000 ► DUCKDB_PUSHDOWN
   ├── 变长路径 / 最短路 / 局部聚类 ───────────► DUCKPGQ_CSR（缺失自动回退 DUCKDB_CTE）
   └── 多层 Leiden / 时序 Motif / 最大流 / 超图 / Nested SBM ► SIDECAR_SCIENCE
```

---

## 49.2 可执行门禁（`scripts/gate/step49.sh`）

```bash
#!/usr/bin/env bash
# Step 49 Gate：DuckPGQ 安全等价、HippoRAG 2 PPR 六路召回、hg_edges 双时态失效与四后端图算法路由
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
(cd "$ROOT/axpoint-core" && cargo test --test step49_duckpgq_ppr_and_router --locked)

echo "duckpgq-csr-masked-match"
echo "hipporag-ppr-6way-recall"
echo "sidecar-raphtory-leiden-routed"
gate_pass step49
```

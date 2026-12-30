# 02 · Step 42：`AxQL` 零搬迁联邦直查、参数化视图表函数、边级动态视野与大图算法扩充

本步打通数据语义层与图运行层的无感融合，并补齐关系边级细粒度安全底座：
1. **`AxQL` 表图一体零搬迁查询（`FEDERATED_LIVE`）**：解除 `AxQL` 对 `live_*` 外部直连源的硬封锁，支持将外部只读数据库表直接绑定为业务对象或其动态侧面，与湖表及已物化节点在同句 `AxQL` 中联合查询，且在虚拟 CTE 内层完整执行 `AxGuard` 行级过滤与 `ax_mask_*` 列级防反推脱敏；
2. **`FROM VIEW(...)` 参数化业务视图当表查与 `SELECT GRAPH` 双模态输出**：支持把已认证 `SavedQuery` / `Data API` 作为带参表函数在 `AxQL` 中复用并自动下推外层过滤条件，支持逗号多分支图匹配与 `SELECT GRAPH` 直接输出拓扑点边结构；
3. **关系边级（`EDGE_TYPE`）状态驱动动态视野与大图算法扩充**：将 `AxGuard` 动态行视野与列脱敏扩充至关系边，并在图计算引擎新增 `LOUVAIN`、`BETWEENNESS_CENTRALITY`、`KCORE` 及千万边级 DuckDB `PAGERANK` 下推。

总览索引与工程约束见 [00-V6-MASTER-INDEX.md](../00-V6-MASTER-INDEX.md)、[IRON_RULES.md](../../../../IRON_RULES.md)、[API_CONTRACT.md](../../../../docs/API_CONTRACT.md) 与 [A1-CONVENTIONS-ENUMS-ROUTES.md](../../../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md)。

---

## 42.0 目标、前置与契约

- **目标**：
  1. 扩充 `LiveConnectionSpec` 在既有 PG/MySQL/SQLite Scanner 之上支持通过 Arrow IPC 流式桥接只读 `TRINO` / `CLICKHOUSE` 外部表采样视图（受并发信号量 `max_concurrent_live = 4` 与 `live_timeout_ms <= 15_000` 保护）。
  2. 升级 `axpoint-analytics::axql`：
     - 当目标类型关联 `source_mode == FEDERATED_LIVE` 映射时，校验调用主体具备 `Permission::DataLiveQuery`，将外部表编译为带内层 `* REPLACE (ax_mask_*(col) AS col)` 与行策略 `WHERE` 的受控 CTE，实现“外部历史台账不搬家 + 图内实时状态同句联查”；
     - 修复 `object_plan.rs` 中启用行列策略即放弃虚拟湖表映射的限制，在虚拟 DuckLake CTE 内层直接织入 `AxGuard` 行过滤与列掩码；
     - 支持 `FROM VIEW(<slug>, k1 = $p1, k2 = 'lit') [AS] <alias>` 参数化业务口径表函数（自动展开目标 `SavedQuery` / `Data API` SQL 模板并由 DuckDB 优化器将外层 `WHERE` 谓词下推入视图内部）；
     - 支持多分支非线性图模式 `FROM MATCH (a:TypeA)-[r1:REL1]->(b:TypeB), (a)-[r2:REL2]->(c:TypeC)` 及 `SELECT GRAPH FROM MATCH (...)`（响应同时携带 `graph: {nodes: GraphNodeDto[], links: GraphLinkDto[]}` 与结构化路径表）。
  3. 扩充 `axpoint-security`、`guard_repo.rs`、`graph_query.rs`、`sim_visibility.rs` 与 `axql` 支持 `PolicyTargetKind::EdgeType`：当关系边不满足当前主体静态属性或 `STATE_DRIVEN`（如 `metrics.flow_load > 0.9` 才向应急组开放）谓词时，在图遍历、`AxQL` `MATCH` 与 `AxSim` 克隆途中即时剪枝该边。
  4. 在 `axpoint-domain::algo` 实现纯 Rust 确定性 `Louvain`、`BetweennessCentrality`（Brandes 无权/有权最短路累积）与 `KCore`（线性桶剥离），并在 `graph_algo_duckdb.rs` 为 `(500_000, 10_000_000]` 边子图实现向量化阻尼 `PageRank` 与 `KCore` 迭代下推。
- **前置**：L25 先行契约 PR（含 `0028` 迁移）已合入。
- **覆盖能力项**：
  - `C106`：`step42` `"axql-federated-live-masked"`、`"axql-param-view-pushdown"`、`"axql-select-graph-branch"`
  - `C107`：`step42` `"edge-state-visibility-prune"`、`"louvain-kcore-and-pushdown-pr"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-analytics-guard` | 修改 / 新建 | `axpoint-core/crates/axpoint-analytics/src/axql/{mod.rs,parser.rs,match_syntax.rs,match_plan.rs,object_plan.rs,view_plan.rs}`、`axpoint-core/crates/axpoint-analytics/src/{session.rs,sql_guard.rs}` | 实现 `AxQL` 外部直连联邦 CTE + 内层行列脱敏织入、`FROM VIEW(...)` 参数化展开、多分支 `MATCH` 与 `SELECT GRAPH` 编译 |
| `squad-analytics-guard` | 修改 / 新建 | `axpoint-core/crates/axpoint-security/src/row_policy_state.rs`、`axpoint-core/crates/axpoint-db/src/{guard_repo.rs,graph_query.rs,sim_visibility.rs,analytics_repo.rs}`、`axpoint-core/crates/axpoint-server/src/routes/{analytics.rs,axguard.rs}` | 落地 `EDGE_TYPE` 动态视野编译、遍历期边剪枝、边列级脱敏豁免及 `AxQL` 视图上下文装配 |
| `squad-analytics-guard` | 修改 / 新建 | `axpoint-core/crates/axpoint-domain/src/algo/{mod.rs,louvain.rs,betweenness.rs,kcore.rs}`、`axpoint-core/crates/axpoint-db/src/graph_algo_duckdb.rs`、`axpoint-core/crates/axpoint-server/tests/step42_federated_axql_and_edge_guard.rs` | 实现 `Louvain`、`Betweenness`、`KCore` 与千万边 DuckDB `PageRank`/`KCore` 下推及红队单测 |
| `squad-qa` | 新建 | `scripts/gate/step42.sh` | 验证零搬迁联邦防反推脱敏、参数化视图下推、`SELECT GRAPH`、边级动态剪枝与大图算法精度 |

---

## 42.1 `AxQL` 2.0 扩展语法与安全编译契约

### 42.1.1 四类 `FROM` 源与 `SELECT GRAPH` 语法

```sql
-- 1. 表图一体零搬迁查询（主对象状态在图内，多年历史维修台账留在外部只读库 live_erp.public.maint_logs）
SELECT d.node_key, d.title, d.risk_score, d.last_maint_vendor, d.maint_cost_sum
FROM OBJECT(Equipment) AS d
WHERE d.status = 'PENDING_INSPECTION';

-- 2. 参数化认证业务视图当表查（外层 WHERE 谓词自动下推入视图 CTE）
SELECT v.device_key, v.due_date, v.owner_name
FROM VIEW(expiring_equipment, cutoff_date = $cutoff) AS v
WHERE v.dept_id = 'EAST_PLANT'
LIMIT 100;

-- 3. 多分支星型图匹配
SELECT c.title AS customer, o.node_key AS order_no, r.risk_level
FROM MATCH (c:Customer)-[:PLACED]->(o:SalesOrder), (c)-[:HAS_CREDIT]->(r:CreditProfile)
WHERE o.amount > 500000;

-- 4. 图拓扑结构直返（输出匹配诱导子图的去重 nodes 与 links）
SELECT GRAPH
FROM MATCH (s:Supplier)-[e:SUPPLIES]->(f:Factory)-[:PRODUCES]->(p:Product)
WHERE s.region = $region
LIMIT 200;
```

### 42.1.2 联邦安全与防侧信道脱敏硬约束
1. **权限双检**：只要 `AxQL` 解析计划触及任一 `source_mode == FEDERATED_LIVE` 映射侧面，强制校验 `AuthPrincipal` 同时具备 `DATA_READ` 与 `DATA_LIVE_QUERY`（缺失返回 `403 PERMISSION_DENIED`），且 `BUILDER` 令牌访问生产外部连接时强制限制 `max_rows <= 500`。
2. **内层掩码先生效**：无论底层源是 `DuckLake` 湖表还是 `live_*` 外部表，`object_plan.rs` 生成对象基础 CTE 时一律在最内层投影执行 `ax_mask_*` 替换并拼接编译后的行策略谓词，确保外层 `WHERE / HAVING / ORDER BY` 仅能接触脱敏后的值，彻底封堵二分试探反推原值。
3. **视图变更影响追踪**：`FROM VIEW(<slug>, ...)` 引用的 `an_saved_queries` 或 `an_data_apis` 被禁用或删除时，编译阶段返回 `400 AXQL_UNMAPPED_SYMBOL` 并指明失效视图标识。

---

## 42.2 关系边级（`EDGE_TYPE`）动态视野剪枝规则

1. 在 `sec_row_policies` 中，`target_kind = 'EDGE_TYPE'`、`target_ref = '<EdgeTypeSpec.name>'` 的策略支持：
   - `STATIC_ATTR`：基于边 `properties.*` 与访问主体 `principal.dept_id / roles / clearance` 过滤；
   - `STATE_DRIVEN`：基于边实时动态指标 `metrics.<name>`（如馈线负载率、资金划转异常分、通道拥堵延迟）与 `ttl_max_age_hours` 动态开闭可见性。
2. **全链路统一剪枝**：
   - `GET /api/xblue/links`、`GET /api/xblue/graph/{neighbors,path,subgraph}`、动态 `GraphQL` 关联字段、`AxQL` `FROM MATCH` 以及 `AxSim` 沙盘克隆（`sim_visibility.rs`）全部同源注入边级行过滤谓词——不可见关系边在遍历第一步直接剪除，绝不泄露连通路径存在性。

---

## 42.3 可执行门禁（`scripts/gate/step42.sh`）

```bash
#!/usr/bin/env bash
# Step 42 Gate：AxQL 零搬迁直查防反推脱敏、参数化视图下推、SELECT GRAPH、边级动态视野剪枝与大图算法验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
(cd "$ROOT/axpoint-core" && cargo test --test step42_federated_axql_and_edge_guard --locked)

python3 "$ROOT/scripts/gate/tools/verify_step42_federated_and_edge_guard.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

gate_pass step42
```

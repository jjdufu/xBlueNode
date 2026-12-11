# xBlueNode / AxPoint Phase 6 实施总蓝图：联邦直查、状态真相运行时与应用工厂生态（Step 41～46）

本文件是 `plans/v6-federated-runtime-and-app-factory-step41-46/` 的**唯一总入口**，承接已完成归档的五期基线与 `0026`～`0027` 基线增量（`v0.5.0+`）：
- **Phase 1**（[Step 00～14](../completed/v1-foundation-step00-14/00-MASTER-INDEX.md)，迁移 `0001`～`0014`，能力项 `C01`～`C59`）
- **Phase 2**（[Step 15～22](../completed/v2-ux-and-grounded-ai-step15-22/00-V2-MASTER-INDEX.md)，迁移 `0015`～`0019`，能力项 `C60`～`C75`）
- **Phase 3**（[Step 23～30](../completed/v3-craft-and-world-runtime-step23-30/00-V3-MASTER-INDEX.md)，迁移 `0020`～`0024`，能力项 `C76`～`C92`）
- **Phase 4**（[Step 31～35](../completed/v4-modeling-console-and-industry-worlds-step31-35/00-V4-MASTER-INDEX.md)，无新增迁移，能力项 `C93`～`C98`）
- **Phase 5**（[Step 36～40](../completed/v5-temporal-decision-and-extension-packs-step36-40/00-V5-MASTER-INDEX.md)，迁移 `0025`，能力项 `C99`～`C104`，数据源 `D27`）
- **基线增量**（迁移 `0026`～`0027`：`HDFS` / `TRINO` 连接器、分片流式上传、`Parquet` 直通、参考维表、原生参数化 `Data API` 与 `DERIVED_VIEW` 水位线增量物化）

本阶段严守三容器极简私有化部署形态（PostgreSQL 16 + Rust `axpoint-core` + Python `axpoint-parser` Sidecar）与 [A1](../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md) §1 锁定的 8 个核心 Rust Crate，聚焦两大正交工程目标：
1. **专项一：真流式 CDC、零搬迁表图一体 `AxQL`、关系边级动态视野与状态真相/双时态推演内核（`federated-and-runtime/`，Step 41～43）**；
2. **专项二：子图全要素应用工厂打包、跨租户受控共享仓库、强类型客户端代码生成与对话式增量看板闭环（`factory-and-ecosystem/`，Step 44～46）**。

常驻工程约束、三级门禁与多团队/多代理并发规约见：
- [IRON_RULES.md](../../IRON_RULES.md)
- [QUALITY_GATES_AND_VERIFICATION.md](../../docs/QUALITY_GATES_AND_VERIFICATION.md)
- [MULTI_AGENT_TEAM_WORKFLOW.md](../../docs/MULTI_AGENT_TEAM_WORKFLOW.md)
- [A1-CONVENTIONS-ENUMS-ROUTES.md](../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md)

---

## 1. Phase 6 核心演进目标

### 1.1 专项一：联邦直查、边级动态安全与状态真相/时态推演运行时（`federated-and-runtime/`，Step 41～43）

1. **真日志流 CDC、持久会话流引擎与超宽表自动拆分探查（Step 41）**：
   - 修复既有增量捕获与流消费工程缺口：在 `axpoint-parser/connectors/cdc_mysql.py` 落地基于 MySQL Row-Based Binlog 流协议（`COM_BINLOG_DUMP` + `TABLE_MAP_EVENT / WRITE_ROWS_V2 / UPDATE_ROWS_V2 / DELETE_ROWS_V2`）的真增量捕获，将无复制权限时的全表主键摘要比对显式隔离为 `SNAPSHOT_PK_DIFF` 降级模式；在 `cdc_pg.py` 改为 DuckLake 提交确认后推进逻辑复制槽位点（消除源库 WAL 堆积隐患）并上报槽延迟字节指标；
   - 将 `MqttConnector` 升级为带 `clean_session=False`（QoS 1）与本地环形缓冲的常驻持久订阅；为 `S3` / `HDFS` 提供免整文件落盘的分块流式读取，为 `REDIS` 提供分批游标流式转换；
   - 新增超宽表归一化拆分探查接口（`/lake/decompose_preview`）与入湖空间点序列自动轨迹合并选项（`geo_line_merge`）。
2. **`AxQL` 零搬迁外部直查、参数化视图表函数、关系边级动态视野与大图算法扩充（Step 42）**：
   - **表图一体零搬迁查询**：支持 `MappingSpec` 绑定只读外部直连源表（`source_mode = "FEDERATED_LIVE"`），在 `axpoint-analytics::axql` 中面向具备 `DATA_LIVE_QUERY` 权限的主体安全开放外部侧面与湖表/业务图的同句联查；将 `AxGuard` 行级过滤与 `ax_mask_*` 列级脱敏内联注入 `AxQL` 虚拟对象 CTE，使启用安全策略与 PII 掩码的对象无需回退至 PG 物化表即可执行免搬迁查询，并叠加连接级并发信号量与下推超时保护；
   - **参数化业务视图当表查与图/表双模态返回**：在 `AxQL` 扩充 `FROM VIEW(<slug>, param = val)`（引用已认证 `SavedQuery` 或 `Data API` 并利用 DuckDB CTE 将外层 `WHERE` 谓词下推至视图内部）、逗号多分支图匹配 `FROM MATCH (a)-[:R1]->(b), (a)-[:R2]->(c)` 及 `SELECT GRAPH FROM MATCH (...)`（单次返回 `{nodes, links, columns, rows}`）；
   - **关系边级（`EDGE_TYPE`）独立动态视野与脱敏**：扩充 `AxGuard` 行策略、列脱敏与跨部门授权目标类型覆盖 `EDGE_TYPE`（支持基于边实时指标与属性的状态驱动可见性剪枝及按角色动态豁免脱敏）；
   - **图算法矩阵扩充**：新增 `LOUVAIN`（模块度社区发现）、`BETWEENNESS_CENTRALITY`（Brandes 介数中心性）与 `KCORE`（核心度分层），并在 `graph_algo_duckdb.rs` 为 `(500_000, 10_000_000]` 边大图补齐向量化迭代 `PAGERANK` 与 `KCORE` 下推求解。
3. **显式对象状态机、属性级真相源裁决、外部同步补偿与双时态沙盘合并（Step 43）**：
   - **接通动作外部流程与一等失败补偿状态**：在 `action_exec.rs` 提交对象动作核心事务时原子写入 `OutboxTopic::ObjectActionTriggered`（携带 `trigger_flow_slug`、动作日志 ID 与参数快照），由 `FlowOutboxTriggerSubscriber` 自动拉起对应 `PROD` 流程；若下游外部 `HTTP_CALL` 失败，将 `ax_action_log.sync_status` 置为 `EXT_SYNC_FAILED`、外发 `action.sync_failed` 事件并开放 `/api/axflow/actions/{id}/retry-sync` 幂等补偿接口；
   - **显式状态机与多源属性权威裁决**：在 `NodeTypeSpec` 引入可选 `StateMachineSpec`（声明状态字段、初始态与合法 `(from_states, to_state, via_action)` 转移图，非法跃迁返回 `422 INVALID_STATE_TRANSITION`）；在 `PropertySpec` 与 `MappingSpec` 引入 `authority_rank` 权威优先级，改造 `mapping_exec.rs` 拒绝低优先级源覆写高权威源属性并记录字段级来源元数据 `__field_sources`；
   - **全局破坏性变更阻断与自动化副本消融门禁（Ablation Verify）**：在 `xBlueStudio` 提供跨 `SavedQuery / DataAPI / AxFlow / Dashboard / Agent` 的 Schema 变更下游影响扫描器；新增开发沙盒**副本消融测试与封存留出集四格打分器**（自动执行“删规则条件 / 断映射源 / 清对象类型”重跑比对差异表，输出 `报对 / 误报 / 漏报 / 弃权` 四格成绩与双跑逐字节复现哈希）；
   - **双时态 `as_of` 时间旅行沙盘、规则漂移告警与三阶段部分合并**：新增追加式节点/关系变更历史表 `xb_node_history` / `xb_link_history`，支撑按任意历史 `as_of` 时间戳查询对象状态或克隆 `AxSim` 沙盘；沙盘锁定克隆时刻 `base_schema_hash` 并在生产模型重发布后主动标示规则漂移；将 `SIM_APPLY` 升级为「技术差异 → 状态语义冲突拦截（防过期推演覆盖生产风控锁定态）→ 节点/指标级勾选式部分合并（Partial Merge）」。

### 1.2 专项二：应用工厂打包、受控共享仓库、强类型客户端与增量工作台（`factory-and-ecosystem/`，Step 44～46）

1. **子图全要素打包导出、受控共享能力仓库、强类型 SDK 生成与 MCP OAuth 2.0（Step 44）**：
   - **全要素一键打包与离线导入（`.axpack.zip`）**：提供 `POST /api/axops/templates/export` 与 `POST /api/axops/templates/import`，将指定子图的 `SchemaDoc`、映射规则、`SavedQuery / DataAPI`、`AxFlow`、`xBlueView` 驾驶舱、`AgentSpec`、黄金问答集及可选脱敏样本表一键打包为带 SHA-256 清单的归档包（**强制物理剥离一切 `ds_credentials` 密钥与连接串**），可在任意环境上传规划与安装；
   - **两级受控共享能力仓库（Capability Registry）**：支持将工作流应用包（供一键克隆演练）、已发布智能体（保持发布方实时数据，模型配额归调用方）与超图知识库（免向量复制只读订阅检索）发布至 `TENANT`（本租户内部）或 `PLATFORM`（跨租户登录主体，需管理员审核上架），支持即时下架熔断，并提供 `/api/mcp/subscribed` 聚合调用当前用户已订阅启用的工具集；
   - **零依赖强类型领域客户端生成（Typed Client SDK）**：基于子图已发布 `SchemaDoc` 与 `ActionSpec`，通过 `GET /api/xblue/subgraphs/{slug}/sdk/{typescript|python}` 确定性生成零第三方重依赖的强类型对象查询与动作调用客户端代码；
   - **MCP OAuth 2.0 PKCE、看板增量对话改稿与智能体防过期重读**：为 `/api/mcp` 补齐标准 OAuth 2.0 动态授权元数据与 PKCE 授权码换令牌流程（外部 AI 客户端浏览器确认即连，免手工复制长期密钥）；为 `xBlueView` 新增焦点感知增量改稿接口 `POST /api/xblueview/dashboards/{id}/copilot`（一句话增删改单个组件、自动过 `sql_guard` 并留存看板快照回退点）；在 `AxAgent` 扩充 `RERANK` 重排模型用途槽位，并在智能体执行写动作前强制重读校验目标对象 `row_version`。
2. **Phase 6 全工作台交互界面落地（Step 45）**：
   - 在 `xBlueStudio`、`AnalyticsStudio`、`AxGuard`、`AxSim`、`xBlueView`、`AxAgent` 与 `AxOps` 七大前端模块同步交付状态机与权威源编辑器、破坏性影响与消融体检抽屉、SDK 下载面板、参数化视图与 `SELECT GRAPH` 拓扑结果切换、边级视野配置、`as_of` 时间旅行与部分合并弹窗、看板增量对话侧栏以及应用打包导出/共享能力货架。
3. **Phase 6 全旅程端到端验收、对抗红队与 `v0.6.0` 总门禁归档（Step 46）**：
   - 落地 `xbluenode-web/e2e/v6-federated-runtime-and-factory.spec.ts` 与 `step41.sh`～`step46.sh`，将 [A7-REQUIREMENTS-TRACEABILITY.md](../../docs/standards/A7-REQUIREMENTS-TRACEABILITY.md) 扩充至 **`C01`～`C112`（112 项能力）与 `D01`～`D28`（28 类数据源）**，跑通 `all.sh` 全绿与 `.50` 实机浏览器巡检。

---

## 2. 步骤总表与文件索引（Step 41～46）

| Step | 名称 | 方案文件 | 迁移文件 | 涉及 Crate / 目录 | 前置 Step | 负责分队 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **41** | 真增量日志 CDC、持久会话流引擎与超宽表归一化拆分探查 | [01-STEP41](./federated-and-runtime/01-STEP41-TRUE-LOG-CDC-DURABLE-STREAMS-AND-WIDE-TABLE-DECOMPOSE.md) | `0028_federated_state_truth_and_bitemporal.sql` | `axpoint-parser`、`axpoint-domain` | 40 | `orchestrator` + `squad-data` + `squad-qa` |
| **42** | `AxQL` 零搬迁联邦直查、参数化视图表函数、边级动态视野与大图算法扩充 | [02-STEP42](./federated-and-runtime/02-STEP42-FEDERATED-AXQL-EDGE-VISIBILITY-AND-GRAPH-ALGOS.md) | 复用 `0028` | `axpoint-analytics`、`axpoint-security`、`axpoint-db`、`axpoint-server` | 41（契约） | `squad-analytics-guard` + `squad-qa` |
| **43** | 显式状态机、属性真相源裁决、动作同步补偿、消融门禁与双时态部分合并沙盘 | [03-STEP43](./federated-and-runtime/03-STEP43-STATE-MACHINE-TRUTH-ARBITRATION-AND-BITEMPORAL-SIM.md) | 复用 `0028` + `0029` | `axpoint-domain`、`axpoint-flow`、`axpoint-db`、`axpoint-server` | 41（契约） | `squad-domain-agent`（运行时组） + `squad-qa` |
| **44** | 子图全要素应用包导出、受控共享仓库、强类型 SDK 生成、看板增量助手与 MCP OAuth | [04-STEP44](./factory-and-ecosystem/04-STEP44-APP-PACK-EXPORT-CAPABILITY-REGISTRY-SDK-AND-MCP-OAUTH.md) | `0029_pack_registry_and_sync_compensation.sql` | `axpoint-llm`、`axpoint-agent`、`axpoint-db`、`axpoint-server` | 41（契约） | `squad-domain-agent`（生态组） + `squad-qa` |
| **45** | Phase 6 七域工作台交互升级与看板增量对话侧栏 | [05-STEP45](./factory-and-ecosystem/05-STEP45-V6-WORKBENCH-UX-AND-INCREMENTAL-VIEW-COPILOT.md) | 无 | `xbluenode-web` | 41（契约） | `squad-web` + `squad-qa` |
| **46** | Phase 6 全旅程 E2E、联邦/消融/订阅红队与 `v0.6.0` 总门禁验收 | [06-STEP46](./factory-and-ecosystem/06-STEP46-V6-E2E-ABLATION-REDTEAM-AND-ACCEPTANCE.md) | 无 | `scripts/gate/`、`xbluenode-web/e2e/`、`docs/standards/A7` | 41、42、43、44、45 | `squad-qa` + `orchestrator` |

---

## 3. 三层推进拓扑与四路 Worktree 并行排期（L25～L27）

```mermaid
flowchart TD
    BASE["基线 (v0.5.0 + 0026/0027 已提交)"] --> L25["L25 先行契约 PR (orchestrator)<br/>0028 & 0029 迁移 · 四端枚举与端口 · A1~A7 契约 · 前端 API 类型 · check-write-scope 扩充"]

    L25 --> WT1["WT_SLOT=1 · Step 41 (squad-data)<br/>MySQL Binlog & PG 推进式 CDC + 持久 MQTT/流式对象存储 + 超宽表拆分探查"]
    L25 --> WT2["WT_SLOT=2 · Step 42 (squad-analytics-guard)<br/>AxQL 零搬迁直查/FROM VIEW/SELECT GRAPH + EDGE_TYPE 动态视野 + Louvain/KCore/PageRank 下推"]
    L25 --> WT3["WT_SLOT=3 · Step 43 (squad-domain-agent 运行时组)<br/>trigger_flow_slug 补偿 + 状态机 & 真相源裁决 + 消融四格门禁 + 双时态 as_of 与部分合并沙盘"]
    L25 --> WT4["WT_SLOT=4 · Step 44 (squad-domain-agent 生态组)<br/>.axpack.zip 脱敏打包导入 + 两级共享仓库 + TS/Python SDK 生成 + 看板增量助手 + MCP OAuth"]

    WT1 --> L27A["L27a · Step 45 (squad-web)<br/>七域工作台组件装配 + 双语微文案 + 构建零告警"]
    WT2 --> L27A
    WT3 --> L27A
    WT4 --> L27A

    L27A --> L27B["L27b · Step 46 总装终验 (squad-qa + orchestrator)<br/>全旅程 E2E + 红队对抗 + step41~46 & all.sh 全绿 + .50 编译部署实机核验"]
```

按 [MULTI_AGENT_TEAM_WORKFLOW.md](../../docs/MULTI_AGENT_TEAM_WORKFLOW.md) 规范，**L26 四条并行轨道物理写入路径完全互不相交**：

| 阶段层 | 分支 / Worktree | 槽位与数据库 | 派发角色（`check-write-scope.sh`） | 独占写入边界（`ALLOWED_PATHS`） | 独立验收官 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **L25（先行契约 PR）** | `feat/contract-v6-federated-and-factory` | 主槽编译守卫 | `orchestrator` | `deploy/migrations/{0028,0029}_*.sql`、`docs/API_CONTRACT.md`、`docs/standards/{A1,A2,A4,A7}-*.md`、`axpoint-core/crates/axpoint-domain/src/**`、`axpoint-parser/schemas.py`、`xbluenode-web/src/lib/api/{enums,axhub,analytics,xblue,axguard,axsim,xblueview,axops,axagent}.ts`、`scripts/check-write-scope.sh` | 静态守卫与编译全绿 |
| **L26 并行轨 #1（Step 41）** | `wt-step41-true-cdc-streams`<br/>`feat/step41-true-cdc-and-streams` | `WT_SLOT=1`<br/>`xbluenode_wt1` (`:19995`) | `squad-data+squad-qa` | `axpoint-parser/{connectors/,lake/,parsers/,main.py,tests/}`、`scripts/gate/step41.sh` | `Step 41 Verifier & RedTeam Subagent` |
| **L26 并行轨 #2（Step 42）** | `wt-step42-federated-axql-edge`<br/>`feat/step42-federated-axql-and-edge-guard` | `WT_SLOT=2`<br/>`xbluenode_wt2` (`:29995`) | `squad-analytics-guard+squad-qa` | `axpoint-core/crates/{axpoint-analytics,axpoint-security}/src/`、`axpoint-core/crates/axpoint-domain/src/algo/`、`axpoint-core/crates/axpoint-db/src/{analytics_repo,guard_repo,graph_query,graph_algo_duckdb,sim_visibility}.rs`、`axpoint-core/crates/axpoint-server/src/routes/{analytics,axguard}.rs`、`axpoint-core/crates/axpoint-server/tests/step42_*.rs`、`scripts/gate/step42.sh` | `Step 42 Verifier & RedTeam Subagent` |
| **L26 并行轨 #3（Step 43）** | `wt-step43-state-truth-bitemporal`<br/>`feat/step43-state-truth-and-bitemporal-sim` | `WT_SLOT=3`<br/>`xbluenode_wt3` (`:39995`) | `squad-domain-agent+squad-qa` | `axpoint-core/crates/axpoint-flow/src/`、`axpoint-core/crates/axpoint-db/src/{action_exec,mapping_exec,studio_repo,sim_repo,flow_repo}.rs`、`axpoint-core/crates/axpoint-server/src/routes/{xblue,xblue_graphql,axsim,axflow}.rs`、`axpoint-core/crates/axpoint-server/tests/step43_*.rs`、`scripts/gate/step43.sh` | `Step 43 Verifier & RedTeam Subagent` |
| **L26 并行轨 #4（Step 44）** | `wt-step44-pack-registry-sdk`<br/>`feat/step44-pack-registry-sdk-and-oauth` | `WT_SLOT=4`<br/>`xbluenode_wt4` (`:49995`) | `squad-domain-agent+squad-qa` | `axpoint-core/crates/{axpoint-llm,axpoint-agent}/src/`、`axpoint-core/crates/axpoint-db/src/{ops_repo/,agent_repo/,view_repo.rs,tokens.rs}`、`axpoint-core/crates/axpoint-server/src/{ops/,view/,sidecar.rs,routes/axops.rs,routes/mcp.rs,routes/xblueview.rs,routes/axagent.rs}`、`axpoint-core/crates/axpoint-server/tests/step44_*.rs`、`scripts/gate/step44.sh` | `Step 44 Verifier & RedTeam Subagent` |
| **L27a（工作台前端）** | `wt-step45-v6-workbench`<br/>`feat/step45-v6-workbench-ui` | `WT_SLOT=1`<br/>`xbluenode_wt1` (`:19995`) | `squad-web+squad-qa` | `xbluenode-web/src/{i18n/,pages/,components/}`、`xbluenode-web/e2e/step45-*.spec.ts`、`scripts/gate/step45.sh` | `Step 45 Verifier Subagent` |
| **L27b（总装终验）** | `wt-step46-v6-acceptance`<br/>`feat/step46-v6-e2e-and-release` | 主门禁槽 `xbluenode` (`:9995`) | `squad-qa` + `orchestrator` | `xbluenode-web/e2e/v6-federated-runtime-and-factory.spec.ts`、`scripts/gate/{step46.sh,all.sh}`、`docs/standards/A7-REQUIREMENTS-TRACEABILITY.md` | `Step 46 RedTeam` + `.50` 实机浏览器巡检 |

> **写入锁精确预检**：L25 契约 PR 中，`orchestrator` 须同步更新 `scripts/check-write-scope.sh`，将测试文件白名单正则从 `step(2[5689]|3[1-9]|40)_[a-z0-9_]+\.rs` 扩充为 `step(2[5689]|3[1-9]|4[0-6])_[a-z0-9_]+\.rs`，并覆盖 `routes/data_api.rs`（归 `squad-analytics-guard`）与 `routes/axhub_uploads.rs`（归 `squad-analytics-guard`），确保 `bash scripts/check-write-scope.sh --self-test` 100% 通过。

---

## 4. 新增能力与数据源追踪映射（`C105`～`C112`、`D28`）

| 编号 | 所属域 | 能力 / 数据源项 | 负责 Step | 目标门禁断言（`stepNN.sh`） |
| :--- | :--- | :--- | :--- | :--- |
| `C105` | A 接入 | 真行级 Binlog / 推进式逻辑复制槽 CDC（零 WAL 泄漏）、持久会话 MQTT 流缓冲与超宽表自动拆分探查 | 41 | `step41` `"mysql-binlog-row-cdc"`、`"pg-slot-lsn-advanced"`、`"mqtt-durable-no-drop"`、`"wide-table-decompose"` |
| `C106` | D 智能 | `AxQL` 表图一体零搬迁外部直查（全量继承行列脱敏）、`FROM VIEW(...)` 参数化视图下推与 `SELECT GRAPH` 双模态输出 | 42 | `step42` `"axql-federated-live-masked"`、`"axql-param-view-pushdown"`、`"axql-select-graph-branch"` |
| `C107` | A / G | `AxGuard` 关系边级（`EDGE_TYPE`）状态驱动动态视野剪枝与脱敏，以及 `Louvain / K-Core / DuckDB PageRank` 大图算法 | 42 | `step42` `"edge-state-visibility-prune"`、`"louvain-kcore-and-pushdown-pr"` |
| `C108` | B / C | 显式对象状态机（`StateMachineSpec`）、多源属性级权威真相源裁决、`trigger_flow_slug` 联动与 `EXT_SYNC_FAILED` 外部补偿闭环 | 43 | `step43` `"state-machine-guard"`、`"truth-source-authority-rank"`、`"action-ext-sync-compensate"` |
| `C109` | B / E | 双时态 `as_of` 时间旅行查询与建沙盘、规则基线漂移告警、三阶段勾选式部分合并及自动化副本消融四格验证门禁 | 43 | `step43` `"bitemporal-asof-sandbox"`、`"sim-semantic-partial-merge"`、`"ablation-holdout-4grid"` |
| `C110` | C / G | 子图全要素一键脱敏打包导出/离线导入（`.axpack.zip`）、两级受控共享能力仓库（含零复制知识订阅与 `/api/mcp/subscribed`） | 44 | `step44` `"axpack-export-strips-secrets"`、`"registry-subscribe-and-revoke"` |
| `C111` | C / F | 零依赖 TypeScript/Python 强类型领域客户端生成、MCP OAuth 2.0 PKCE 免密接入、`xBlueView` 对话式增量改看板与 `RERANK` 重排路由 | 44 / 45 | `step44` `"typed-sdk-ts-py-compile"`、`"mcp-oauth-pkce-ok"`；`step45` `"view-copilot-incremental-patch"` |
| `C112` | 全栈 | Phase 6 七域工作台联调、跨租户与防幻觉对抗红队及 112 项能力 + 28 类数据源总门禁验收 | 45 / 46 | `step46` `"v6-journey-pass"`、`"traceability-112-ok"` |
| `D28` | 大数据湖仓 | 分布式文件系统与联邦查询引擎（`HDFS`、`TRINO`、`Parquet` 零重编码直通与大文件分片流式上传） | 41 / 46 | `step41` `"hdfs-trino-parquet-stream"`；`step46` `"chunked-upload-dedup-ok"` |

---

## 5. 标准 Subagent 强约束与红队审查清单

### 5.1 `Author Subagent` 强约束指令
1. **自主命名与平实建模术语铁律**：全仓源码、迁移、注释与文档 100% 遵守 `xBlueNode / AxPoint` 词表（`naming-guard.sh` 零告警）；前端界面严禁出现玄学术语，控件统一采用 2～4 汉字 / 1～2 英文词精炼动词或名词（`web-guard.py` 零告警）。
2. **全栈静态零豁免铁律**：Rust 零 `unsafe` / `#[allow]` / `unwrap` / `expect` / `as` / `[]` / `let _ =`；Python `mypy --strict` + `ruff` + 白名单参数化 SQL；TypeScript `strict: true` 零 `any` / 零原生 `<select>`。
3. **安全与反幻觉铁律**：所有新表末尾强制执行 `SELECT ax_enable_tenant_rls('<table>');`；零搬迁外部直查、应用包导出与共享仓库必须 100% 阻断明文密钥与越权 PII 出域；AI 增量改看板与消融评分严禁模型口算计分字段，所有写操作落入带快照回退点的草稿态。

### 5.2 `Verifier & RedTeam Subagent` 独立验收清单
1. **导出包零秘密泄漏红队**：对绑定了数据库密码、Webhook 密钥与模型 API Key 的生产子图执行 `.axpack.zip` 导出，解压逐字节扫描全部 JSON/Parquet 文件，断言秘密明文与密文字节出现次数为 `0`；
2. **联邦直查防侧信道反推红队**：无 `PII_RAW_READ` 主体通过 `AxQL` 查询 `FEDERATED_LIVE` 外部表并在 `WHERE` 子句构造敏感列前缀/区间试探，断言基表内层掩码先生效、无法反推原值；
3. **多源权威源防覆写与状态机越界红队**：以低优先级映射源重跑同步试图篡改高权威源字段，断言原值不变；跳过前置审批状态直接调用终态对象动作，断言返回 `422 INVALID_STATE_TRANSITION`；
4. **消融一票否决红队**：构造一条未引用图关系的伪派生指标，运行副本消融门禁删除对应关系边，断言门禁精准识别“删边后结果未变”并判为 `ABLATION_INVARIANT_VIOLATED` 不通过；
5. **`.50` 实机同步编译与浏览器核验**：将本地提交同步至 `.50` 节点完成编译替换、数据库迁移、`step41.sh`～`step46.sh` 与 `all.sh` 全绿，并通过 Chrome DevTools 核验全链路交互。

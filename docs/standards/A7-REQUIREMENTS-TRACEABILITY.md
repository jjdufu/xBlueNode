# A7 · 需求追踪矩阵

本附录把全部能力项（120 项，按 A 底座、B 设计、C 构建、D 智能、E 推演、F 可视、G 系统分组，能力范围参照对标产品官网公开的功能说明整理）与全部数据源类别（28 类）映射到负责的 Step、实现小节与可执行的验收用例。“验收”列中带引号的名称是该 Step 门禁脚本 `scripts/gate/stepNN.sh` 中的断言名；其余为测试文件或端到端用例。每一项都有唯一负责的 Step。

---

## 1. 能力项

### A 底座

| # | 能力 | Step | 实现 | 验收 |
| :--- | :--- | :--- | :--- | :--- |
| C01 | 业务对象一体管理（对象、关系、属性、指标统一模型） | 03 / 05 | [04](../../plans/completed/v1-foundation-step00-14/04-STEP03-AXGRAPH-STORAGE-AND-GRAPH-QUERY.md) §03.2、[06](../../plans/completed/v1-foundation-step00-14/06-STEP05-06-XBLUESTUDIO-MODELING-AND-ROLLUP.md) §05.2 | step03 “link-unique”；step05 “publish-1” |
| C02 | 对象上的计算规则与派生属性 | 06 | [06](../../plans/completed/v1-foundation-step00-14/06-STEP05-06-XBLUESTUDIO-MODELING-AND-ROLLUP.md) §06.1、§06.3 | step06 “derived”、“expr-chain-cmp” |
| C03 | 写入即自动汇总（增量、并发安全） | 06 | §06.3 | step06 “agg-reconcile”、“agg-incremental” |
| C04 | 时间窗口聚合、历史明细与当前值并存 | 03 | [04](../../plans/completed/v1-foundation-step00-14/04-STEP03-AXGRAPH-STORAGE-AND-GRAPH-QUERY.md) §03.3 | step03 “rollup-day”、“window-sliding”、“metrics-merge” |
| C05 | 数据保留策略 | 00 / 14 | [01](../../plans/completed/v1-foundation-step00-14/01-STEP00-FOUNDATION-AND-GUARD-SKELETON.md) §00.6.6、[12](../../plans/completed/v1-foundation-step00-14/12-STEP14-OPERATIONS-TEMPLATES-ACCEPTANCE.md) §14.4 | step14 “retention-jobs”、“audit-anchor” |
| C06 | 对象级向量相似检索 | 03 | §03.4 | step03 “node-search” |
| C07 | 混合检索知识库（向量 + 图谱 + 全文，多路召回） | 仓库已有 / 04 | `routes/documents.rs`、[05](../../plans/completed/v1-foundation-step00-14/05-STEP04-AXANALYTICS-OLAP-AND-NL2SQL.md) §04.8 | step00 冒烟；step04 “ask-data” |
| C08 | 关联查询与路径分析 | 03 | §03.6 | step03 “neighbors”、“path” |
| C09 | 图算法（社区、中心性） | 03 | §03.6 | step03 “pagerank” |
| C10 | 空间地理数据与地图态势 | 03 / 11 | §03.2（`geo_lng/geo_lat`）、[10](../../plans/completed/v1-foundation-step00-14/10-STEP11-12-XBLUEVIEW-TWIN-DASHBOARD-EXPORT.md) §11.4 | step03 “geo-bbox”；`e2e/xblueview.spec.ts` 地图组件渲染 |
| C11 | 行级与子图级可见范围 | 13 | [11](../../plans/completed/v1-foundation-step00-14/11-STEP13-AXGUARD-SECURITY-GOVERNANCE.md) §13.6 | step13 “row-policy”、“row-policy-filter” |
| C86 | 状态驱动动态行级视野（实时指标/属性阈值扩缩容与 TTL 退场）及 `AxSim` 沙盘同源继承 | 27 | [05-STEP27](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/05-STEP27-AXQL-ONTOLOGY-COMPILER-AND-DYNAMIC-VISIBILITY.md) §27.3 | step27 “state-visibility-escalate”、“sim-inherits-state-visibility” |
| C12 | 敏感信息脱敏后协作 | 13 | §13.7、§13.8 | step13 “mask-phone”、“east-no-reveal”、“pii-egress”；step04 “pii-mask” |
| C13 | 跨部门共享访问 | 13 | §13.9.1 | step13 “cedar-deny”、“grant-active” |
| C14 | 第三方库全量 + 增量同步（含 Schema 演进） | 02 | [03](../../plans/completed/v1-foundation-step00-14/03-STEP02-AXHUB-CONNECTORS-AND-SYNC.md) §02.4、§02.9 | step02 “orders-rows”、“single-flight”；`tests/test_connectors_sql.py` |
| C15 | 流式数据与消息队列接入 | 02 | §02.8 | `tests/test_streams.py`（去重与位点） |
| C89 | 常驻秒级微批流消费协程与可选日志级 `LOG_CDC` 物理硬删除同步 | 29 | [07-STEP29](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/07-STEP29-STREAM-WORKERS-LOG-CDC-AND-AUTONOMOUS-HARNESS.md) §29.2 | step29 “stream-daemon-subsecond”、“cdc-hard-delete-captured” |
| C90 | 超 50 万边大规模子图的 DuckDB 迭代关系代数下推求解 | 29 | [07-STEP29](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/07-STEP29-STREAM-WORKERS-LOG-CDC-AND-AUTONOMOUS-HARNESS.md) §29.3 | step29 “duckdb-graph-algo-pushdown” |
| C16 | 私有化部署、轻量起步、规模扩展 | 00 / 14 | §00.9、§14.2 | step14 “health-deep”；`all.sh` |
| C17 | 备份恢复 | 14 | §14.3 | `restore-drill.sh` 输出 `restore-drill: OK` |
| C96 | 集团授信与互保风控世界模型（1,200+ 节点、4,200+ 互保边、6 万行对公流水 VTable 透视、三道 PII 脱敏与逾期状态动态视野） | 33 | [03-STEP33](../../plans/completed/v4-modeling-console-and-industry-worlds-step31-35/industry-worlds/03-STEP33-POWER-GRID-AND-FIN-RISK-WORLDS.md) §33.2 | step33 “fin-risk-60k-lake-rows”、“fin-risk-pii-and-dynamic-rls” |
| C105 | 真行级 Binlog / 推进式逻辑复制槽 CDC（零 WAL 泄漏）、持久会话 MQTT 流缓冲与超宽表自动拆分探查 | 41 | [01-STEP41](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/federated-and-runtime/01-STEP41-TRUE-LOG-CDC-DURABLE-STREAMS-AND-WIDE-TABLE-DECOMPOSE.md) §41.1～§41.3 | step41 “mysql-binlog-row-cdc”、“pg-slot-lsn-advanced”、“mqtt-durable-no-drop”、“wide-table-decompose” |
| C107 | `AxGuard` 关系边级（`EDGE_TYPE`）状态驱动动态视野剪枝与脱敏，以及 `Louvain / K-Core / DuckDB PageRank` 大图算法 | 42 | [02-STEP42](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/federated-and-runtime/02-STEP42-FEDERATED-AXQL-EDGE-VISIBILITY-AND-GRAPH-ALGOS.md) §42.2～§42.3 | step42 “edge-state-visibility-prune”、“louvain-kcore-and-pushdown-pr” |
| C117 | `DuckPGQ` SQL/PGQ 变长路径加速、`HippoRAG 2` 纯 Rust PPR 第 6 路召回、`hg_edges` 双时态事实有效期、对称防扇出与四后端科学图算法路由 | 49 | [03-STEP49](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/graph-science-and-workbench/03-STEP49-DUCKPGQ-HIPPORAG-PPR-AND-GRAPH-ROUTER.md) §49.0～§49.1 | step49 “duckpgq-csr-masked-match”、“hipporag-ppr-6way-recall”、“sidecar-raphtory-leiden-routed” |

### B 设计

| # | 能力 | Step | 实现 | 验收 |
| :--- | :--- | :--- | :--- | :--- |
| C18 | 一张图设计对象、关系、属性 | 05 | §05.7 | `e2e/xbluestudio.spec.ts`；step05 “publish-1” |
| C19 | 草稿确认后发布 | 05 | §05.4 | step05 “publish-1”、“publish-2-conflict” |
| C20 | AI 从需求描述与数据生成模型草稿 | 05 | §05.5 | step05 “ai-draft”；`schema_draft_eval.rs` |
| C21 | 模型版本与变更影响分析 | 05 | §05.4 | step05 “diff”、“breaking” |
| C56 | 多子图部门独立建模与跨部门本体对齐融合 | 05 | §05.1、§05.4.3 | step05 “subgraph-publish”、“subgraph-isolated”、“subgraph-preview”、“subgraph-merge”、“subgraph-merged-main” |
| C68 | `xBlueStudio` 焦点感知常驻 AI 助手与草案快照一键回退 | 18 | [04-STEP18](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/04-STEP18-STUDIO-COPILOT-LINEAGE-AND-SPEC-DOC.md) §18.3 | step18 “copilot-readonly-diag”、“copilot-mutate-rollback” |
| C69 | 模型要素 `PROPOSED / CONFIRMED` 成熟度状态流与完备度通过项计数 | 18 | [04-STEP18](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/04-STEP18-STUDIO-COPILOT-LINEAGE-AND-SPEC-DOC.md) §18.2 | step18 “proposal-confirm-flow”、“pass-count-metrics” |
| C70 | 单节点左→右全链路数据血缘管道图与自动生成模型全景规格书 | 18 | [04-STEP18](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/04-STEP18-STUDIO-COPILOT-LINEAGE-AND-SPEC-DOC.md) §18.4 | step18 “node-lineage-graph”、“subgraph-spec-doc” |
| C84 | 孤立死指标（Dead Knowledge）静态闭包扫描与开发沙盒 `Trial Tick` L0–L4 运行时就绪认证 | 26 | [04-STEP26](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/04-STEP26-ACTION-CONTRACTS-EDGE-DYNAMICS-AND-L4-CERT.md) §26.4 | step26 “dead-knowledge-detected”、“trial-tick-certified” |
| C78 | `xBlueStudio` 正交避障多锚点连线、6 轴磁吸对齐线、业务域复合泳道与三层对象折叠及 50 步撤销 | 24 | [02-STEP24](../../plans/completed/v3-craft-and-world-runtime-step23-30/craft-ux/02-STEP24-ADVANCED-MODELING-FLOW-AND-CAUSAL-CANVASES.md) §24.1 | step24 “elk-orthogonal-no-overlap”、“compound-tier-fold”、“canvas-undo-redo” |
| C88 | 纯 Rust `geo` 多边形地理围栏（`GEO_WITHIN_POLYGON`）、球面缓冲距离与轨迹凸包算子 | 28 | [06-STEP28](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/06-STEP28-SIM-EVENT-QUEUE-DEADLINE-AND-RUST-GEOSHAPE.md) §28.3 | step28 “geo-polygon-within”、“geo-convex-hull” |
| C95 | 新型电力与配网调度世界模型（320+ 节点、多边形供电围栏、馈线边负载四路径传导、4 万+ 时序点与跳闸 `deadline_step` 沙盘） | 33 | [03-STEP33](../../plans/completed/v4-modeling-console-and-industry-worlds-step31-35/industry-worlds/03-STEP33-POWER-GRID-AND-FIN-RISK-WORLDS.md) §33.1 | step33 “power-grid-l4-certified”、“power-grid-feeder-deadline” |
| C97 | 半导体全球供应链（四域复合泳道 + 三层折叠 + 3 万行批次传感）与城市急诊床位调度（120 车辆轨迹凸包 + 急诊看板）双行业世界 | 34 | [04-STEP34](../../plans/completed/v4-modeling-console-and-industry-worlds-step31-35/industry-worlds/04-STEP34-SEMI-SUPPLY-AND-MED-DISPATCH-WORLDS.md) §34.1～§34.2 | step34 “semi-supply-l4-and-swimlanes”、“med-dispatch-convex-hull-and-l4” |
| C113 | 高保真双级 PDF 解析（`PyMuPDF4LLM / MinerU`）、基于 DuckDB 的 `Splink` 概率实体解析与 `LinkML` 标准模型双向互操作 | 47 / 50 | [01-STEP47](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/engines-and-solvers/01-STEP47-PARSER-SPLINK-ER-LINKML-AND-FORECAST.md) §47.0、[04-STEP50](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/graph-science-and-workbench/04-STEP50-RUST-QMC-H3-DATALOG-AND-PRESCRIPTIVE-CORE.md) §50.0 | step47 “pdf-pymupdf-structured”、“splink-duckdb-er-weights”、“linkml-roundtrip-ok” |

### C 构建

| # | 能力 | Step | 实现 | 验收 |
| :--- | :--- | :--- | :--- | :--- |
| C22 | 多源接入（关系库、时序、数仓、文件、接口、消息） | 01 / 02 | [02](../../plans/completed/v1-foundation-step00-14/02-STEP01-AXPARSER-FILE-PARSING.md)、[03](../../plans/completed/v1-foundation-step00-14/03-STEP02-AXHUB-CONNECTORS-AND-SYNC.md)、[A3](../../plans/completed/v1-foundation-step00-14/A3-CONNECTOR-SPEC-CARDS.md) | 第 2 节逐类验收 |
| C23 | 数据资产目录（字段注释全文检索、术语、血缘） | 02 | §02.9.5 | step02 “catalog” |
| C24 | AI 生成数据处理逻辑并试运行 | 04 | [05](../../plans/completed/v1-foundation-step00-14/05-STEP04-AXANALYTICS-OLAP-AND-NL2SQL.md) §04.7 | `tests/transform.rs`（草稿 → 预览 → 应用生成 `DERIVED_VIEW`） |
| C25 | 子图建模写入对象库（映射） | 06 | §06.2 | step06 “mapped-orders”、“mapped-links”、“incremental-mode” |
| C26 | 可视化规则与流程编排（DAG） | 07 | [07](../../plans/completed/v1-foundation-step00-14/07-STEP07-08-AXFLOW-ORCHESTRATION-RULES-ALERTS.md) §07.2～§07.4 | step07 “cycle”、“steps-all” |
| C27 | 条件满足自动动作（写入即判定） | 08 | §08.2～§08.3 | step08 “alert-open”、“flow-started” |
| C28 | 定时任务 | 02 / 07 | §02.9.6、§07.5 | `axpoint-flow/tests/triggers.rs`（Cron 下次触发时间与咨询锁单例） |
| C29 | 测试环境与正式环境分开发布 | 07 / 09 | §07.6、[08](../../plans/completed/v1-foundation-step00-14/08-STEP09-AXAGENT-PUBLISHING-MCP-AGENTS.md) §09.3 | step07 “test-dry-run”；step09 “prod-pinned” |
| C30 | 查询即应用（页面、接口、Skill、MCP 共用） | 09 | §09.3～§09.4 | step09 “pub-ok”、“openapi”、“mcp-call” |
| C31 | 交付过程可追溯 | 14 | [12](../../plans/completed/v1-foundation-step00-14/12-STEP14-OPERATIONS-TEMPLATES-ACCEPTANCE.md) §14.7 | step14 “work-item” |
| C32 | 接入主流大模型（多厂商、按任务路由、回退、计量） | 09 | §09.2 | `axpoint-llm/tests/router.rs`（回退与用量记录） |
| C33 | 外部 MCP 与插件工具接入 | 09 | §09.4 | `axpoint-agent/tests/mcp_client.rs`（同步外部工具清单并调用） |
| C57 | 业务对象自动生成领域 REST / 动态 GraphQL 接口与 MCP 暴露 | 05 / 09 | §05.6、[08](../../plans/completed/v1-foundation-step00-14/08-STEP09-AXAGENT-PUBLISHING-MCP-AGENTS.md) §09.3～§09.4 | step05 “domain-graphql”、“domain-objects”；step09 “published-object”、“mcp-tools” |
| C66 | `AxBuilder` 构建态 MCP 工具集（拉取/校验/推送模型、流程与看板草案并回传深链） | 17 | [03-STEP17](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/03-STEP17-AXBUILDER-MCP-AND-DEV-SUBGRAPH.md) §17.2～§17.3 | step17 “mcp-axbuilder-preflight”、“mcp-push-draft”、“mcp-deeplink” |
| C67 | 细粒度构建令牌预设与隔离开发子图试灌及一键清空 | 17 | [03-STEP17](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/03-STEP17-AXBUILDER-MCP-AND-DEV-SUBGRAPH.md) §17.2.2、§17.4 | step17 “builder-token-no-prod”、“dev-subgraph-reset” |
| C72 | `xBlueStudio` 一键双态应用包装（领域智能体 + 孪生驾驶舱） | 19 | [05-STEP19](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/05-STEP19-ONBOARDING-TEMPLATE-HUB-AND-APP-PACKAGING.md) §19.3 | step19 “studio-pack-agent”、“studio-pack-dashboard” |
| C82 | 一等公民 `ActionSpec` 动作契约（前置断言、派生锁、多对象 CAS 原子回写、动态 GraphQL `Mutation` 与 MCP 暴露） | 26 | [04-STEP26](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/04-STEP26-ACTION-CONTRACTS-EDGE-DYNAMICS-AND-L4-CERT.md) §26.2 | step26 “action-spec-precondition”、“graphql-action-mutation” |
| C83 | 关系边时序指标与 `V→V / V→E / E→V / E→E` 四路径动力学拓扑传播及三轨溯源 | 26 | [04-STEP26](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/04-STEP26-ACTION-CONTRACTS-EDGE-DYNAMICS-AND-L4-CERT.md) §26.3 | step26 “edge-metric-ingest”、“four-path-propagation” |
| C79 | `AxFlow` 边中点快捷插算子与 `@antv/g6` v5 嵌套折叠因果传导及全站血缘画布 | 24 | [02-STEP24](../../plans/completed/v3-craft-and-world-runtime-step23-30/craft-ux/02-STEP24-ADVANCED-MODELING-FLOW-AND-CAUSAL-CANVASES.md) §24.2～§24.3 | step24 “flow-edge-insert”、“g6-causal-combo-hull” |
| C91 | `AxBuilder` 22 工具工程集与黄金能力问答集（Competency QA）自治回归验收闭环 | 29 | [07-STEP29](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/07-STEP29-STREAM-WORKERS-LOG-CDC-AND-AUTONOMOUS-HARNESS.md) §29.4 | step29 “axbuilder-22-tools”、“competency-qa-harness” |
| C108 | 显式对象状态机（`StateMachineSpec`）、多源属性级权威真相源裁决、`trigger_flow_slug` 外部流程联动与 `EXT_SYNC_FAILED` 补偿闭环 | 43 | [03-STEP43](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/federated-and-runtime/03-STEP43-STATE-MACHINE-TRUTH-ARBITRATION-AND-BITEMPORAL-SIM.md) §43.1～§43.2 | step43 “state-machine-guard”、“truth-source-authority-rank”、“action-ext-sync-compensate” |
| C118 | 纯 Rust `openqmc-rs` Sobol QMC 与 Morris/Sobol 全局敏感性分析、`h3o` 六边形空间索引、Datalog 递归推理、Z-Set 增量聚合与 5 类 `AxFlow` 科学算子 | 50 | [04-STEP50](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/graph-science-and-workbench/04-STEP50-RUST-QMC-H3-DATALOG-AND-PRESCRIPTIVE-CORE.md) §50.0～§50.1 | step50 “sobol-qmc-sensitivity-rank”、“h3o-hex-rollup-ok”、“datalog-ubo-and-zset-ok”、“flow-science-operators-ok” |

### D 智能

| # | 能力 | Step | 实现 | 验收 |
| :--- | :--- | :--- | :--- | :--- |
| C34 | 智能问数（NL2SQL + 图表） | 04 | §04.6 | step04 “ask-data”；评测集 ≥ 85% |
| C35 | 多轮 AI 工作台（会话、记忆、挂载知识与数据） | 09 | §09.5 | `axpoint-agent/tests/runtime.rs`（会话续接）；`e2e/axagent.spec.ts` |
| C36 | 可配置智能体与嵌入链接 | 09 | §09.5、§09.7 | step09 “embed-ok”、“embed-revoked” |
| C37 | 多智能体协作 | 09 | §09.5 | step09 “multi-agent” |
| C38 | 知识库批量上传解析 | 01 / 02 | §01.2～§01.11、§02.6 | step02 “upload-commit”；step01 全部断言 |
| C60 | 云端与本地小模型 `json_schema` 受限解码及确定性零温采样 | 15 | [01-STEP15](../../plans/completed/v2-ux-and-grounded-ai-step15-22/grounded-ai/01-STEP15-CONSTRAINED-DECODING-AND-LLM-CAPS.md) §15.2～§15.3 | step15 “schema-guided-ok”、“temp-zero-enforced” |
| C62 | 本体与认证指标优先问数路由（零裸 SQL 确定性语义编译） | 16 | [02-STEP16](../../plans/completed/v2-ux-and-grounded-ai-step15-22/grounded-ai/02-STEP16-ONTOLOGY-GROUNDED-ASK-AND-CITATION-GUARD.md) §16.2 | step16 “ontology-metric-route”、“slot-compile-exact” |
| C63 | 多表问数本体外键路径守卫（拦截无映射依据的自由 `JOIN`） | 16 | [02-STEP16](../../plans/completed/v2-ux-and-grounded-ai-step15-22/grounded-ai/02-STEP16-ONTOLOGY-GROUNDED-ASK-AND-CITATION-GUARD.md) §16.3 | step16 “ungrounded-join-rejected”、“mapped-join-ok” |
| C85 | 免连接本体查询编译层 `AxQL`（跨三层侧面自动折叠、`SUM_BY_ENTITY` 防扇出膨胀与超图检索桥接） | 27 | [05-STEP27](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/05-STEP27-AXQL-ONTOLOGY-COMPILER-AND-DYNAMIC-VISIBILITY.md) §27.2 | step27 “axql-cross-tier-compile”、“sum-by-entity-exact” |
| C64 | 知识问答段落引用角标核验与零召回确定性拒答 | 16 | [02-STEP16](../../plans/completed/v2-ux-and-grounded-ai-step15-22/grounded-ai/02-STEP16-ONTOLOGY-GROUNDED-ASK-AND-CITATION-GUARD.md) §16.4 | step16 “phantom-citation-stripped”、“empty-recall-abstain” |
| C65 | 云/端双轨 50 例反幻觉对抗基准 100% 拦截 | 16 / 22 | [02-STEP16](../../plans/completed/v2-ux-and-grounded-ai-step15-22/grounded-ai/02-STEP16-ONTOLOGY-GROUNDED-ASK-AND-CITATION-GUARD.md) §16.5、[08-STEP22](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/08-STEP22-V2-E2E-BENCHMARKS-AND-ACCEPTANCE.md) §22.2 | step16 “hallucination-eval-100”；step22 “dual-track-cloud_flagship-100”、“dual-track-local_7b_qwen-100” |
| C74 | 会话级显式上下文锁定问数、五区语义驾驶舱预设与发布前全组件健康自检 | 20 | [06-STEP20](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/06-STEP20-SIM-PREFLIGHT-SCOPED-QUERY-AND-VIEW-ZONES.md) §20.2～§20.4 | step20 “scoped-ask-isolated”、“view-zone-preset”、“view-publish-preflight” |
| C75 | 企业 IM（飞书 / 钉钉 / 企业微信）零入站端口出站长连接双向智能体网关与提问人行级权限继承 | 21 | [07-STEP21](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/07-STEP21-IM-BIDIRECTIONAL-AGENT-CONNECTORS.md) §21.1～§21.4 | step21 “im-bind-token”、“im-rls-inherited”、“im-leader-failover” |
| C100 | 声明式横截面双栏规则评分卡、状态切换边界裕度分类器与强制 `Embargo` 隔离带防泄漏树排序引擎（`PROPOSED` 草稿隔离） | 37 | [02-STEP37](../../plans/completed/v5-temporal-decision-and-extension-packs-step36-40/core-primitives/02-STEP37-TABULAR-SCORING-AND-EMBARGO-RANKER.md) §37.1 | step37 “scorecard-breakdown-exact”、“embargo-zero-leakage”、“score-model-proposed-isolated” |
| C106 | `AxQL` 表图一体零搬迁外部直查（`FEDERATED_LIVE` 内层防旁路脱敏）、`FROM VIEW(...)` 参数化视图下推与 `SELECT GRAPH` 双模态输出 | 42 | [02-STEP42](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/federated-and-runtime/02-STEP42-FEDERATED-AXQL-EDGE-VISIBILITY-AND-GRAPH-ALGOS.md) §42.1 | step42 “axql-federated-live-masked”、“axql-param-view-pushdown”、“axql-select-graph-branch” |
| C114 | `MAPIE` 无分布共形预测区间与 `StatsForecast / HierarchicalForecast` MinT 层级一致性时序预测（严守防未来泄漏） | 47 / 50 | [01-STEP47](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/engines-and-solvers/01-STEP47-PARSER-SPLINK-ER-LINKML-AND-FORECAST.md) §47.0、[04-STEP50](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/graph-science-and-workbench/04-STEP50-RUST-QMC-H3-DATALOG-AND-PRESCRIPTIVE-CORE.md) §50.0 | step47 “mapie-conformal-coverage-ok”、“hierarchical-mint-coherent” |

### E 推演

| # | 能力 | Step | 实现 | 验收 |
| :--- | :--- | :--- | :--- | :--- |
| C39 | 按业务范围克隆隔离沙盘（写时复制） | 10 | [09](../../plans/completed/v1-foundation-step00-14/09-STEP10-AXSIM-SIMULATION-AND-DECISION.md) §10.2 | step10 “prod-untouched” |
| C40 | 施加行动观察层层传导 | 10 | §10.3～§10.4 | step10 “propagated”、“shorthand-equal”、“missing-metric”；`tests/sim.rs` |
| C41 | 多方案并排对比 | 10 | §10.7.2 | step10 “compare” |
| C42 | 检查点、过程回看、推演问数 | 10 | §10.5、§10.7.3 | step10 “checkpoints”；`sim_ask_eval` |
| C43 | AI 研判建议 | 10 | §10.7.2 | step10 “compare”（`briefing.recommended_scenario_id`） |
| C44 | 决策落到动作（审批后执行） | 10 | §10.8 | step10 “applied”、“audit-sim-apply”、“conflict” |
| C73 | 推演沙盘范围静态完整度预检（因果传导覆盖率、聚合闭合度与截断边诊断） | 20 | [06-STEP20](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/06-STEP20-SIM-PREFLIGHT-SCOPED-QUERY-AND-VIEW-ZONES.md) §20.1 | step20 “sim-preflight-warn”、“sim-preflight-closed” |
| C87 | `AxSim` 定时事件与条件触发事件队列及红线约束最晚干预步（`deadline_step`）反推 | 28 | [06-STEP28](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/06-STEP28-SIM-EVENT-QUEUE-DEADLINE-AND-RUST-GEOSHAPE.md) §28.2 | step28 “sim-scheduled-conditional-events”、“sim-deadline-step” |
| C99 | `AxAnalytics` 安全 `ASOF JOIN` 时点防泄漏关联守卫与 `AxSim` 受约束面板分槽全起跑日并行回放（`PANEL_REPLAY`） | 36 / 38 | [01-STEP36](../../plans/completed/v5-temporal-decision-and-extension-packs-step36-40/core-primitives/01-STEP36-PANEL-REPLAY-KERNEL-AND-ASOF-GUARD.md) §36.2～§36.3 | step36 “asof-join-guarded”、“panel-replay-all-origins”、“replay-retention-and-halt” |
| C109 | 双时态 `as_of` 时间旅行查询与建沙盘、规则基线漂移告警、三阶段勾选式部分合并及自动化副本消融四格验证门禁 | 43 | [03-STEP43](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/federated-and-runtime/03-STEP43-STATE-MACHINE-TRUTH-ARBITRATION-AND-BITEMPORAL-SIM.md) §43.3～§43.4 | step43 “bitemporal-asof-sandbox”、“sim-semantic-partial-merge”、“ablation-holdout-4grid” |
| C115 | `Tigramite`（`PCMCI+ / LPCMCI`）滞后时序因果发现、`DoWhy-GCM` 反事实异常根因归因与 `pyAgrum` 影响图序贯决策 | 48 / 50 | [02-STEP48](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/engines-and-solvers/02-STEP48-CAUSAL-DISCOVERY-OPTIMIZATION-AND-PHYSICS-TWIN.md) §48.0、[04-STEP50](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/graph-science-and-workbench/04-STEP50-RUST-QMC-H3-DATALOG-AND-PRESCRIPTIVE-CORE.md) §50.0 | step48 “tigramite-lag-discovery-ok”、“dowhy-gcm-rca-attributed”、“pyagrum-influence-meu” |
| C116 | `AxSim` 第三模态 `OPTIMIZE`（`OR-Tools / HiGHS / SCIP / CasADi` 逆向约束求解）与 `FMPy / Pandapower / PySD / SimPy` 物理协同仿真扩展算子 | 48 / 50 | [02-STEP48](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/engines-and-solvers/02-STEP48-CAUSAL-DISCOVERY-OPTIMIZATION-AND-PHYSICS-TWIN.md) §48.0、[04-STEP50](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/graph-science-and-workbench/04-STEP50-RUST-QMC-H3-DATALOG-AND-PRESCRIPTIVE-CORE.md) §50.0 | step48 “ortools-cpsat-redline-solved”、“highs-casadi-control-ok”、“fmu-pandapower-opt-in-ok” |

### F 可视

| # | 能力 | Step | 实现 | 验收 |
| :--- | :--- | :--- | :--- | :--- |
| C45 | 按业务对象的孪生视图 | 11 | [10](../../plans/completed/v1-foundation-step00-14/10-STEP11-12-XBLUEVIEW-TWIN-DASHBOARD-EXPORT.md) §11.3（`NodeDrawer`） | `e2e/xblueview.spec.ts` |
| C46 | 拖拽驾驶舱（指标、趋势、告警、图表、场景视图） | 11 | §11.2、§11.6 | step11 “kpi”；`e2e/xblueview.spec.ts` 8 个组件渲染 |
| C47 | 组件绑定查询，数据变化即时反映 | 11 | §11.5 | step11 “sse-invalidate”、“kpi-refreshed” |
| C48 | 运行页问数与下钻 | 11 | §11.3、§11.6 | step11 “drill”；`e2e/xblueview.spec.ts` 面包屑 |
| C49 | 一键发布独立页面与嵌入 | 12 | §12.5.2 | step12 “share-view-1”、“share-max-views”、“share-revoked” |
| C50 | 汇报与验收出品（Excel、Word、PPT、PDF 等） | 12 | §12.2～§12.4 | step12 六种格式 `verify_export.py`、“chart-png”、“audit-export” |
| C51 | 图可视化（筛选、属性、沿关系展开、检索） | 03 / 11 | §03.8、§11.6 | step03 “neighbors”；`graph-render-bench.mjs` |
| C58 | AI 一句话生成孪生看板与页面级动作回写闭环 | 11 | §11.2、§11.6 | step11 “ai-dashboard”、“widget-action-loop”、“widget-action-log” |
| C59 | 3D 空间数字孪生场景与实时指标驱动着色 | 11 | §11.1、§11.4 | step11 “scene-3d”；`e2e/xblueview.spec.ts` |
| C80 | 一等公民可视化制图工作台（`xv_charts`）与问数结果 1 步钉入驾驶舱 | 25 | [03-STEP25](../../plans/completed/v3-craft-and-world-runtime-step23-30/craft-ux/03-STEP25-CHART-STUDIO-VTABLE-PIVOT-AND-MAGNETIC-GRID.md) §25.2 | step25 “chart-asset-crud”、“pin-chart-to-dashboard” |
| C81 | `@visactor/react-vtable` 高性能多维透视表、KPI 火花线与驾驶舱可视轨道磁吸网格 | 25 | [03-STEP25](../../plans/completed/v3-craft-and-world-runtime-step23-30/craft-ux/03-STEP25-CHART-STUDIO-VTABLE-PIVOT-AND-MAGNETIC-GRID.md) §25.3～§25.4 | step25 “vtable-pivot-render”、“grid-float-tidy” |
| C94 | 全域运行态势脉冲接口（`/api/axops/pulse`）与真数据多行业矩阵总控看板 | 32 | [02-STEP32](../../plans/completed/v4-modeling-console-and-industry-worlds-step31-35/console-and-ia/02-STEP32-LIVE-OPERATIONAL-DASHBOARD-AND-PULSE-API.md) §32.1～§32.2 | step32 “pulse-rls-isolated”、“dashboard-live-pulse”、“dashboard-subgraph-matrix” |
| C102 | `xBlueView` 四值区间均线打点图（`RANGE_CANDLESTICK`）、多基准状态阴影水下回撤图（`TRAJECTORY_DRAWDOWN`）与多页签沉浸运行态 | 39 | [04-STEP39](../../plans/completed/v5-temporal-decision-and-extension-packs-step36-40/view-and-packs/04-STEP39-HIGH-DENSITY-TEMPORAL-WIDGETS-AND-ROW-INSPECTOR.md) §39.1～§39.2 | step39 “candlestick-and-drawdown-render”、“view-tabs-immersive-ok” |
| C103 | `TableWidget` 声明式行内展开归因体检抽屉（`row_inspector`：合成算式条 + 双栏正负贡献胶囊 + 关联实体时序子图 + 动作触发） | 39 | [04-STEP39](../../plans/completed/v5-temporal-decision-and-extension-packs-step36-40/view-and-packs/04-STEP39-HIGH-DENSITY-TEMPORAL-WIDGETS-AND-ROW-INSPECTOR.md) §39.1 | step39 “table-row-inspector-expand”、“inspector-action-loop” |
| C111 | 零依赖 TypeScript/Python 强类型领域客户端生成、MCP OAuth 2.0 PKCE 免密接入、`xBlueView` 对话式增量改看板与 `RERANK` 重排路由 | 44 / 45 | [04-STEP44](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/factory-and-ecosystem/04-STEP44-APP-PACK-EXPORT-CAPABILITY-REGISTRY-SDK-AND-MCP-OAUTH.md) §44.3～§44.4、[05-STEP45](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/factory-and-ecosystem/05-STEP45-V6-WORKBENCH-UX-AND-INCREMENTAL-VIEW-COPILOT.md) §45.5 | step44 “typed-sdk-ts-py-compile”、“mcp-oauth-pkce-ok”；step45 “view-copilot-incremental-patch” |
| C119 | Phase 7 六域科学工作台（逆向优化与龙卷风敏感性图、因果发现与反事实根因瀑布、Splink 对齐台、Raphtory 时间窗与 H3 热力图、共形区间折线） | 51 | [05-STEP51](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/graph-science-and-workbench/05-STEP51-V7-SCIENTIFIC-WORKBENCH-UX.md) §51.0 | step51 “v7-workbench-six-panels-ok” |

### G 系统

| # | 能力 | Step | 实现 | 验收 |
| :--- | :--- | :--- | :--- | :--- |
| C52 | 用户角色、访问令牌、操作日志 | 00 / 09 / 13 | §00.6.4、§09.8、§13.3～§13.4、§13.9.2 | step00 “stats-requires-token”；step13 “refresh-reuse”、“audit-chain” |
| C53 | 运营中心：实时监控与预警告警 | 08 / 14 | §08.3～§08.4、§14.4.3 | step08 “notified”、“auto-resolve”；step14 “health-deep” |
| C54 | 行业应用模板复用 | 14 | §14.5 | step14 “template-installed”、“template-dashboard”、“template-uninstalled” |
| C55 | 样例数据一键装载演示 | 14 | §14.6 | `POST /api/axops/demo/supply_chain/load` 后 `scripts/demo/supply_chain.md` 各步结果；`e2e/full-journey.spec.ts` |
| C61 | 系统级只读模型与用户个人默认模型分级覆盖 | 15 | [01-STEP15](../../plans/completed/v2-ux-and-grounded-ai-step15-22/grounded-ai/01-STEP15-CONSTRAINED-DECODING-AND-LLM-CAPS.md) §15.3.4、§15.4 | step15 “user-default-provider”、“system-provider-readonly” |
| C71 | 系统概览 5 步实时构建向导与免运维权限演练子图模板试用 | 19 | [05-STEP19](../../plans/completed/v2-ux-and-grounded-ai-step15-22/builder-and-ux/05-STEP19-ONBOARDING-TEMPLATE-HUB-AND-APP-PACKAGING.md) §19.1～§19.2 | step19 “onboarding-progress”、“trial-template-clone” |
| C76 | 8 域任务流导航收敛、历史路由无感兼容与全局 `⌘K` 命令直达 | 23 | [01-STEP23](../../plans/completed/v3-craft-and-world-runtime-step23-30/craft-ux/01-STEP23-IA-CONVERGENCE-I18N-PURITY-AND-RESIZABLE-SHELL.md) §23.1～§23.2 | step23 “ia-8-domains”、“legacy-route-redirect”、“cmdk-jump-ok” |
| C77 | 严格中英单语纯净度（零内部代号尾缀/零裸枚举）与可拖拽弹性分栏 | 23 | [01-STEP23](../../plans/completed/v3-craft-and-world-runtime-step23-30/craft-ux/01-STEP23-IA-CONVERGENCE-I18N-PURITY-AND-RESIZABLE-SHELL.md) §23.3～§23.4 | step23 “zh-zero-codename”、“i18n-guard-ok”、“resizable-pane-persist” |
| C92 | Phase 3 双轨全旅程端到端验收、画布/大图性能基准与 92 项能力溯源总门禁 | 30 | [08-STEP30](../../plans/completed/v3-craft-and-world-runtime-step23-30/world-runtime/08-STEP30-V3-E2E-CRAFT-BENCHMARKS-AND-ACCEPTANCE.md) §30.1～§30.2 | step30 “v3-journey-pass”、“traceability-92-ok” |
| C93 | 全站平实业务建模语言（界面零玄学术语）、建模工作室置前导航与单行系统设置入口 | 31 | [01-STEP31](../../plans/completed/v4-modeling-console-and-industry-worlds-step31-35/console-and-ia/01-STEP31-PLAIN-MODELING-TERMINOLOGY-AND-SHELL-REFORGE.md) §31.1～§31.3 | step31 “ui-zero-ontology-jargon”、“nav-modeling-promoted”、“settings-flat-entry” |
| C98 | 十万级多行业秒级向量化装载器（`< 8s`）、Phase 4 全旅程端到端验收与 98 项能力溯源总门禁 | 35 | [05-STEP35](../../plans/completed/v4-modeling-console-and-industry-worlds-step31-35/industry-worlds/05-STEP35-SHOWCASE-VECTOR-SEEDER-E2E-AND-ACCEPTANCE.md) §35.1～§35.2 | step35 “showcase-145k-seeded-fast”、“v4-journey-pass”、“traceability-98-ok” |
| C101 | `AxOps` 租户级扩展包运行时启停治理（默认未启用、停用保数据冻结、AES-GCM 凭证绑定与审计）及 `TABULAR_SCORE` / `PANEL_REPLAY` 编排算子 | 38 | [03-STEP38](../../plans/completed/v5-temporal-decision-and-extension-packs-step36-40/core-primitives/03-STEP38-PACK-RUNTIME-GOVERNANCE-AND-FLOW-OPS.md) §38.1～§38.2 | step38 “pack-default-disabled”、“pack-suspend-preserves-lake”、“flow-tabular-and-replay-ok” |
| C104 | 预置可选多因子研究与复盘扩展包（`cn_equity_research`：默认静默、按需装载达 `L4_CERTIFIED`、三重基准对照与零幻觉盘后简评）及 104 项能力总门禁 | 40 | [05-STEP40](../../plans/completed/v5-temporal-decision-and-extension-packs-step36-40/view-and-packs/05-STEP40-EQUITY-RESEARCH-PACK-AND-V5-ACCEPTANCE.md) §40.1～§40.2 | step40 “equity-pack-opt-in-l4”、“equity-triple-benchmark-and-grounded-brief”、“traceability-104-ok” |
| C110 | 子图全要素一键脱敏打包导出/离线导入（`.axpack.zip`）、两级受控共享能力仓库（含零复制知识订阅与 `/api/mcp/subscribed` 即时熔断） | 44 | [04-STEP44](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/factory-and-ecosystem/04-STEP44-APP-PACK-EXPORT-CAPABILITY-REGISTRY-SDK-AND-MCP-OAUTH.md) §44.1～§44.2 | step44 “axpack-export-strips-secrets”、“registry-subscribe-and-revoke” |
| C112 | Phase 6 七域工作台联调、跨租户与防幻觉对抗红队及 112 项能力 + 28 类数据源总门禁验收 | 45 / 46 | [05-STEP45](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/factory-and-ecosystem/05-STEP45-V6-WORKBENCH-UX-AND-INCREMENTAL-VIEW-COPILOT.md) §45.1～§45.6、[06-STEP46](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/factory-and-ecosystem/06-STEP46-V6-E2E-ABLATION-REDTEAM-AND-ACCEPTANCE.md) §46.1～§46.3 | step46 “v6-journey-pass”、“traceability-112-ok” |
| C120 | 四大行业世界科学基准实测、五大安全/防泄漏对抗红队、Phase 7 全旅程 E2E 与 120 项追溯总门禁 | 52 | [06-STEP52](../../plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/graph-science-and-workbench/06-STEP52-V7-BENCHMARKS-REDTEAM-AND-ACCEPTANCE.md) §52.0～§52.2 | step52 “v7-four-worlds-bench-pass”、“v7-five-redteam-pass”、“traceability-120-ok” |

---

## 2. 数据源类别

| # | 类别 | 覆盖格式 / 产品 | Step | 实现 | 验收 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| D01 | CSV / TSV | `.csv`、`.tsv`，UTF-8 / GB18030，坏行隔离 | 01 | [02](../../plans/completed/v1-foundation-step00-14/02-STEP01-AXPARSER-FILE-PARSING.md) §01.3 | step01 “csv-pii”、“staging-under-root”；`test_csv.py` |
| D02 | TXT | 纯文本、定宽、键值、分隔 | 01 | §01.4 | `test_text.py` |
| D03 | Excel | `.xlsx`、`.xlsm`、`.xls`、`.xlsb`、`.ods`；多表头、合并单元格、多区块、公式 | 01 | §01.5 | step01 “xlsx-blocks”、“xlsx-types”；`test_excel.py` |
| D04 | PPT | `.pptx`、`.ppt`；备注、表格、图表数据 | 01 | §01.6 | step01 “pptx-notes” |
| D05 | Word | `.docx`、`.doc`；标题层级、合并 / 嵌套表格 | 01 | §01.7 | step01 “docx-tables” |
| D06 | PDF | 文本页与表格页 | 01 | §01.8 | `test_pdf.py` |
| D07 | 图片 | `.png`、`.jpg`、`.tiff`（OCR） | 01 | §01.8 | `test_pdf.py` OCR 用例（full 镜像；lite 镜像断言 415） |
| D08 | JSON | `.json`、`.jsonl`；嵌套扁平化、子表拆分、Schema 漂移 | 01 | §01.9 | step01 “json-child” |
| D09 | XML | 命名空间、属性、记录识别；XXE 防护 | 01 | §01.10 | step01 “xml-records”、“xxe-blocked” |
| D10 | 日志 | nginx、log4j 多行、syslog、容器日志；持续采集（Vector / Fluent Bit） | 01 / 02 | §01.11、[03](../../plans/completed/v1-foundation-step00-14/03-STEP02-AXHUB-CONNECTORS-AND-SYNC.md) §02.7.4 | step01 “log-ts”；step02 “webhook-rows” |
| D11 | 对象存储 / SFTP | `S3`、`SFTP` | 02 | §02.6.2、[A3](../../plans/completed/v1-foundation-step00-14/A3-CONNECTOR-SPEC-CARDS.md) | §02.6.2 测试（minio 中 3 个文件合并为一个数据集，第 4 个文件 APPEND 只读入新行） |
| D12 | 通用关系库 | `POSTGRES`、`MYSQL`、`MSSQL`、`ORACLE`、`SQLITE` | 02 | §02.4 | step02 “conn-ok”、“orders-rows”；`test_connectors_sql.py` |
| D13 | 国产数据库 | `DAMENG`、`KINGBASE`、`OPENGAUSS`、`OCEANBASE`、`TIDB` | 02 | §02.4 | `test_connectors_sql.py -m heavy`；MySQL / PG 协议级用例 |
| D14 | 分析型库与数仓 | `CLICKHOUSE`、`DORIS`、`STARROCKS`、`HIVE` | 02 | §02.4 | `test_connectors_sql.py`（ClickHouse 常驻；其余 heavy） |
| D15 | MongoDB | `MONGODB` | 02 | §02.5 | `test_connectors_nosql.py` |
| D16 | Redis | `REDIS` | 02 | §02.5 | `test_connectors_nosql.py`（`HASH` 100 键 → 100 行） |
| D17 | Elasticsearch | `ELASTICSEARCH` | 02 | §02.5 | `test_connectors_nosql.py`（`nested` 拆子表） |
| D18 | 宽列库 | `CASSANDRA`、`HBASE` | 02 | §02.5 | `test_connectors_nosql.py -m heavy` |
| D19 | 图数据库 | `NEO4J` | 02 | §02.5 | `test_connectors_nosql.py -m heavy` |
| D20 | 时序库 | `INFLUXDB`、`TDENGINE`、`IOTDB` | 02 | §02.5 | `test_connectors_ts.py`（InfluxDB 增量常驻；其余 heavy） |
| D21 | Kafka | `KAFKA`（JSON / Avro / CSV / RAW） | 02 | §02.8 | `test_streams.py`（1 000 条、故障重跑去重） |
| D22 | MQTT | `MQTT` | 02 | §02.8 | `test_streams.py`（QoS 1 持久会话 50 条） |
| D23 | Pulsar | `PULSAR` | 02 | §02.8 | `test_streams.py::test_pulsar_ack` |
| D24 | REST API | `REST_API`（5 种分页、6 种认证、限速重试） | 02 | §02.7.1 | `test_connectors_api.py` |
| D25 | GraphQL | `GRAPHQL`（Relay 分页，拒绝变更操作） | 02 | §02.7.2 | `test_connectors_api.py` |
| D26 | Webhook 推送 | `WEBHOOK`（HMAC / Bearer、去重、防重放） | 02 | §02.7.3 | step02 “webhook-ok”、“webhook-bad”、“webhook-dup”、“webhook-rows” |
| D27 | 受控扩展包数据源 | `EXTENSION_FEED`（未启用租户物理阻断；支持公开免费行情季报源与加密令牌历史源无缝切换） | 37 / 40 | [02-STEP37](../../plans/completed/v5-temporal-decision-and-extension-packs-step36-40/core-primitives/02-STEP37-TABULAR-SCORING-AND-EMBARGO-RANKER.md) §37.2、[05-STEP40](../../plans/completed/v5-temporal-decision-and-extension-packs-step36-40/view-and-packs/05-STEP40-EQUITY-RESEARCH-PACK-AND-V5-ACCEPTANCE.md) §40.0 | step37 “extension-feed-disabled-403”；step40 “extension-feed-pit-sync-ok” |
| D28 | 大数据湖仓 | `HDFS`、`TRINO`、`Parquet` 零重编码直通与大文件分片流式上传 | 41 / 46 | [01-STEP41](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/federated-and-runtime/01-STEP41-TRUE-LOG-CDC-DURABLE-STREAMS-AND-WIDE-TABLE-DECOMPOSE.md) §41.2、[06-STEP46](../../plans/completed/v6-federated-runtime-and-app-factory-step41-46/factory-and-ecosystem/06-STEP46-V6-E2E-ABLATION-REDTEAM-AND-ACCEPTANCE.md) §46.3 | step41 “hdfs-trino-parquet-stream”；step46 “chunked-upload-dedup-ok” |

---

## 3. 检查方法

```bash
# 每个能力项与数据源类别都在本表出现且只出现一次
grep -cE '^\| C[0-9]{2,3} ' docs/standards/A7-REQUIREMENTS-TRACEABILITY.md   # 120
grep -cE '^\| D[0-9]{2} ' docs/standards/A7-REQUIREMENTS-TRACEABILITY.md     # 28

# 表中引用的门禁断言名都存在于对应门禁脚本（输出缺失项，期望为空）
python3 scripts/check_traceability.py docs/standards/A7-REQUIREMENTS-TRACEABILITY.md scripts/gate
```

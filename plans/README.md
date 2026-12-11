# xBlueNode / AxPoint 分阶段实施方案仓（`plans/`）

本目录集中存放平台各演进阶段的**分步工程实施方案（Step Blueprints）**，与 `docs/` 目录保持严格的动静分离：
- **`docs/`（常驻宪章与活态标准）**：存放任何阶段均须无条件遵守的门禁总则（[QUALITY_GATES_AND_VERIFICATION.md](../docs/QUALITY_GATES_AND_VERIFICATION.md)）、多团队/多分支/多子代理协同宪章（[MULTI_AGENT_TEAM_WORKFLOW.md](../docs/MULTI_AGENT_TEAM_WORKFLOW.md)）、全量接口契约（[API_CONTRACT.md](../docs/API_CONTRACT.md)）及跨阶段基准表（`docs/standards/A1～A7`）。
- **`plans/completed/`（已验收归档阶段）**：阶段内全部 Step 通过 `scripts/gate/all.sh` 与 GitHub CI 合入 `main` 后，整目录移入 `completed/` 只读封存，保留完整演进脉络。
- **`plans/<active-phase>/`（当前推进阶段）**：按依赖拓扑层（Layer）逐 Step 给出目标、前置依赖、契约清单、幂等迁移 DDL、Rust/Python/Web 代码契约与可执行验收门禁脚本。

---

## 阶段目录总览

| 阶段标识 | 状态 | 目录入口 | Step 范围 | 数据库迁移范围 | 核心交付能力 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Phase 1 (`v1`)** | 已完成归档 | [completed/v1-foundation-step00-14/00-MASTER-INDEX.md](./completed/v1-foundation-step00-14/00-MASTER-INDEX.md) | Step 00 ～ Step 14 | `0001` ～ `0014` | 全源双轨解析、DuckLake 数据湖、超图与时序节点底座、OLAP 与受控问数、多子图建模、DAG 编排与规则告警、发布/MCP/智能体、CoW 因果推演、3D 孪生驾驶舱、全格式出品、Cedar ABAC 安全治理、运维备份与行业模板 |
| **Phase 2 (`v2`)** | 已完成归档 | [completed/v2-ux-and-grounded-ai-step15-22/00-V2-MASTER-INDEX.md](./completed/v2-ux-and-grounded-ai-step15-22/00-V2-MASTER-INDEX.md) | Step 15 ～ Step 22 | `0015` ～ `0019` | **专项一（本体级无幻觉 AI）**：云端/本地小模型受限解码（`json_schema`）、本体优先问数编译、法定连接路径守卫、文档引用角标核验与零依据拒答、50 例对抗评测基准；<br>**专项二（构建协同与全链路易用性）**：`AxBuilder` 构建态 MCP 与开发子图闭环、`xBlueStudio` 焦点感知助手 + 单节点横向血缘画布 + 模型全景规格书、5 步引导式概览与演练子图模板试用、Studio 一键双态包装（AI + BI）、`AxSim` 克隆前范围预检、`AxQuery` 显式作用域选择、`xBlueView` 五区骨架与发布自检、`AxAgent` 企业 IM 长连接双向接入 |
| **Phase 3 (`v3`)** | 已完成归档 | [completed/v3-craft-and-world-runtime-step23-30/00-V3-MASTER-INDEX.md](./completed/v3-craft-and-world-runtime-step23-30/00-V3-MASTER-INDEX.md) | Step 23 ～ Step 30 | `0020` ～ `0024` | **专项一（产品级交互与高级画布/图表重塑）**：8 域任务流导航收敛 + 全局 `⌘K` 命令面板、严格中英单语纯净度（清零侧栏代号尾缀与裸枚举）、`react-resizable-panels` 弹性分栏、`@xyflow/react` + `elkjs` 正交避障多锚点与业务域/三层对象折叠画布、`@antv/g6` v5 因果传导与血缘画布、一等公民可视化制图工作台（`xv_charts`）、`@visactor/react-vtable` 多维透视表、驾驶舱可视轨道磁吸网格；<br>**专项二（可执行世界运行时）**：一等公民 `ActionSpec` 动作契约与动态 GraphQL `Mutation`、关系边四路径动力学传播、孤立死指标扫描与 L0–L4 `Trial Tick` 认证、`AxQL` 免连接跨层编译器与防扇出膨胀聚合、状态驱动动态行级视野、`AxSim` 2.0 事件队列与 Deadline 最晚干预步及纯 Rust `geo` 空间围栏、常驻微批流消费与可选日志 CDC、超 50 万边 DuckDB 图算法下推、`AxBuilder` 22 工具与黄金问答集自治验收闭环 |
| **Phase 4 (`v4`)** | 已完成归档 | [completed/v4-modeling-console-and-industry-worlds-step31-35/00-V4-MASTER-INDEX.md](./completed/v4-modeling-console-and-industry-worlds-step31-35/00-V4-MASTER-INDEX.md) | Step 31 ～ Step 35 | 无新增迁移 | **专项一（平实建模壳层与真数据总控看板）**：全站去玄学术语（统一平实工程建模词汇 + `web-guard.py` 拦截）、建模工作室置前 8 域导航重排、底栏单行 `系统设置` 收敛、全域态势聚合接口 `/api/axops/pulse` 与真数据 `Dashboard` 总控大盘；<br>**专项二（四大跨行业可执行世界与十万级向量化仿真数据）**：新型电力配网调度（`power_grid`，供电多边形围栏 + 馈线边负载传导 + 4.3 万时序点 + 跳闸 `deadline_step` 推演）、集团授信与互保风控（`fin_risk`，1,200+ 节点 + 4,200+ 互保边 + 6 万行对公流水 VTable 透视 + 三道 PII 脱敏 + 动态行级视野）、半导体全球多级供应链（`semi_supply`，四域复合泳道 + 三层折叠 + 3 万行批次传感）、城市急诊与医疗床位调度（`med_dispatch`，120 车辆空间凸包 + 1.8 万行分诊明细）及 `< 8s` 向量化秒级装载器 |
| **Phase 5 (`v5`)** | 已完成归档 | [completed/v5-temporal-decision-and-extension-packs-step36-40/00-V5-MASTER-INDEX.md](./completed/v5-temporal-decision-and-extension-packs-step36-40/00-V5-MASTER-INDEX.md) | Step 36 ～ Step 40 | `0025`（基线增量含 `0026` ～ `0027`） | **专项一（通用时序决策与面板回放水平内核）**：`AxAnalytics` 安全放行 `ASOF JOIN` 时点防泄漏连接、`AxSim` 第二模态 `PANEL_REPLAY` 受约束分槽策略全起跑日并行回放引擎、Sidecar 声明式截面评分卡与带 `Embargo` 隔离带的梯度提升树排序引擎（`TABULAR_SCORE` + `PROPOSED` 草稿隔离）、`AxOps` 租户级扩展包运行态管控与 `EXTENSION_FEED` 通用扩展源协议；<br>**专项二（高密度时序归因视图与可选量化研究扩展包）**：`xBlueView` 扩充 `RANGE_CANDLESTICK`（四值区间与均线锚点图）、`TRAJECTORY_DRAWDOWN`（多基准状态色带与水下回撤双窗图）、`TABLE.row_inspector` 行内展开归因体检抽屉及多页签沉浸态；交付预置但默认不启用、不自动加载的可选扩展包 `cn_equity_research`（124 申万二级行业拓扑、21 行业合格池、6 状态量价两融事前熔断、200 分双栏体检与右侧突破跟踪、`12格×5日` 滚动模拟与实盘台账、三重基准对照及 `19:30` 零幻觉简评与 PDF/IM 出品） |
| **Phase 6 (`v6`)** | 进行中 | [v6-federated-runtime-and-app-factory-step41-46/00-V6-MASTER-INDEX.md](./v6-federated-runtime-and-app-factory-step41-46/00-V6-MASTER-INDEX.md) | Step 41 ～ Step 46 | `0028` ～ `0029` | **专项一（联邦直查、边级动态安全与状态真相/双时态推演运行时）**：MySQL 行级 Binlog / PG 推进式复制槽真流式 CDC、持久会话 MQTT 与免落盘流式对象存储、超宽表自动拆分探查；`AxQL` 零搬迁外部直查（`FEDERATED_LIVE` 全量继承行列脱敏）、`FROM VIEW(...)` 参数化视图下推、`SELECT GRAPH` 双模态返回；`AxGuard` 关系边级（`EDGE_TYPE`）状态驱动动态视野与脱敏、`Louvain / 介数中心性 / K-Core` 与千万边 DuckDB 下推算法；显式对象状态机、多源属性权威真相源裁决、`trigger_flow_slug` 动作外部流程联动与 `EXT_SYNC_FAILED` 补偿、自动化副本消融四格门禁、双时态 `as_of` 时间旅行沙盘与三阶段部分合并；<br>**专项二（应用工厂打包、受控共享仓库、强类型 SDK 与增量工作台）**：子图全要素一键脱敏打包导出与离线导入（`.axpack.zip`）、`TENANT / PLATFORM` 两级受控共享能力仓库（含零复制知识库订阅、调用方配额共享智能体与 `/api/mcp/subscribed` 即时熔断）、零依赖 TypeScript/Python 强类型领域客户端 SDK 生成、MCP OAuth 2.0 PKCE 免密接入、`xBlueView` 对话式增量改看板与快照回退、`RERANK` 检索重排路由及七域工作台联调 |

---

## 方案编写与推进守则

1. **命名纯净度**：`plans/` 下所有文档受 `scripts/naming-guard.sh` 全量扫描保护，严禁出现任何外部竞品名称、相关公司名或外部产品缩写，统一使用 [A1-CONVENTIONS-ENUMS-ROUTES.md](../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md) 定义的自主命名体系。
2. **契约先行**：实施任意 Step 时，必须按 [MULTI_AGENT_TEAM_WORKFLOW.md](../docs/MULTI_AGENT_TEAM_WORKFLOW.md) §3 先由 `orchestrator` 提交契约 PR（同步将本阶段规划的迁移、枚举、路由与追踪项合并入 `docs/API_CONTRACT.md` 及 `docs/standards/A1～A7`），再由各领域分队在独立 `git worktree` 中并行编码。
3. **死链与规范校验**：每次新增或调整方案文件后，必须运行 `python3 scripts/docs-and-plans-guard.py` 校验相对链接完整性与文档规范。

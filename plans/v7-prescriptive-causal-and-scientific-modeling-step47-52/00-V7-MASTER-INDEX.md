# xBlueNode / AxPoint Phase 7 实施总蓝图：逆向决策优化、因果发现归因与科学图谱建模内核（Step 47～52）

本文件是 `plans/v7-prescriptive-causal-and-scientific-modeling-step47-52/` 的**唯一总入口**，承接已完成归档的六期基线（`v0.6.0`）：
- **Phase 1**（[Step 00～14](../completed/v1-foundation-step00-14/00-MASTER-INDEX.md)，迁移 `0001`～`0014`，能力项 `C01`～`C59`）
- **Phase 2**（[Step 15～22](../completed/v2-ux-and-grounded-ai-step15-22/00-V2-MASTER-INDEX.md)，迁移 `0015`～`0019`，能力项 `C60`～`C75`）
- **Phase 3**（[Step 23～30](../completed/v3-craft-and-world-runtime-step23-30/00-V3-MASTER-INDEX.md)，迁移 `0020`～`0024`，能力项 `C76`～`C92`）
- **Phase 4**（[Step 31～35](../completed/v4-modeling-console-and-industry-worlds-step31-35/00-V4-MASTER-INDEX.md)，无新增迁移，能力项 `C93`～`C98`）
- **Phase 5**（[Step 36～40](../completed/v5-temporal-decision-and-extension-packs-step36-40/00-V5-MASTER-INDEX.md)，迁移 `0025`，能力项 `C99`～`C104`，数据源 `D27`）
- **Phase 6**（[Step 41～46](../completed/v6-federated-runtime-and-app-factory-step41-46/00-V6-MASTER-INDEX.md)，迁移 `0028`～`0029`，能力项 `C105`～`C112`，数据源 `D28`）

本阶段严格维持**三容器极简私有化形态（PostgreSQL 16 + Rust `axpoint-core` + Python `axpoint-parser` Sidecar）**与 [A1](../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md) §1 锁定的 8 个核心 Rust Crate，依据 [A6-DEPENDENCY-BASELINE.md](../../docs/standards/A6-DEPENDENCY-BASELINE.md) 测试期无许可证约束策略，将成熟的开源科学计算、因果推理、运筹优化、时序图谱与高保真文档解析内核以**“Python Sidecar 独立子包（`lite` / `full` 分级）+ Rust 纯安全轻量算子 + DuckDB 2.0 预装扩展”**方式分层吸收，聚焦两大正交工程目标：
1. **专项一：高保真解析、概率实体对齐、因果发现归因、逆向优化与物理协同仿真引擎（`engines-and-solvers/`，Step 47～48）**；
2. **专项二：DuckPGQ/PPR 图检索引擎、Rust 科学计算内核、工作台装配与四大行业实测终验（`graph-science-and-workbench/`，Step 49～52）**。

常驻工程约束、三级门禁与多团队/多代理并发规约见：
- [IRON_RULES.md](../../IRON_RULES.md)
- [QUALITY_GATES_AND_VERIFICATION.md](../../docs/QUALITY_GATES_AND_VERIFICATION.md)
- [MULTI_AGENT_TEAM_WORKFLOW.md](../../docs/MULTI_AGENT_TEAM_WORKFLOW.md)
- [A1-CONVENTIONS-ENUMS-ROUTES.md](../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md)
- [A6-DEPENDENCY-BASELINE.md](../../docs/standards/A6-DEPENDENCY-BASELINE.md)

---

## 1. 架构收口原则与拒绝引入边界

1. **计算分层解耦**：重型数值优化、因果推断、统计学习、多物理场仿真与 C/C++ 高级图库全部收口于 `axpoint-parser` Sidecar 独立子包，通过内部令牌鉴权 + `DuckLake` Arrow 零拷贝数据流对接；`axpoint-core` 保持 100% 纯安全 Rust（`unsafe_code = "forbid"`、`clippy::pedantic = "deny"`），只合入零 `unsafe` 的确定性数学/空间/规则内核。
2. **两级镜像体积控制**：轻量纯 CPU 引擎（`pymupdf4llm`、`splink`、`linkml`、`mapie`、`statsforecast`、`hierarchicalforecast`、`tigramite`、`dowhy`、`pyagrum`、`ortools`、`highspy`、`casadi`、`python-igraph`、`leidenalg`、`raphtory`、`hypernetx`）进入 `lite` 镜像；重型 GPU/系统库或行业物理组件（`mineru`、`graph-tool`、`pyscipopt`、`fmpy`、`pandapower`、`pysd`、`simpy`）进入 `full` 镜像与可选扩展包，并在缺失可选包时返回确定性 `501 / 422 ENGINE_NOT_INSTALLED` 诊断。
3. **不合入破坏架构的外部平台**：不引入需要独立 JVM/ES/图库常驻进程或与现有 `xBlueView`、`AxHub`、`AxFlow` 正面重叠的外部平台；不引入停更或归档的嵌入式图数据库项目；所有外部算法产出（优化动作、因果边、实体对齐、预测区间、标准模型导入）一律经 `AxGuard` RLS/PII 治理并落入 `PROPOSED` 草稿态，严禁绕过人工确认或审批覆写 `PROD`。

---

## 2. Phase 7 核心演进目标

### 2.1 专项一：感知解析、因果发现、逆向求解与物理协同仿真引擎（`engines-and-solvers/`，Step 47～48）

1. **高保真文档解析、概率实体解析、标准本体互操作、共形层级预测与高级图服务（Step 47）**：
   - **`AxParser` 双引擎升级**：在 `axpoint-parser/parsers/pdf_parser.py` 接入 `PyMuPDF4LLM`（`lite` 镜像纯 CPU 毫秒级抽取原生数字 PDF）与 `MinerU`（`full` 镜像深度版面、跨页表、LaTeX 公式与扫描件解析），开放 `parser_engine ∈ {AUTO, PYMUPDF, MINERU, DOCLING}` 策略路由；
   - **概率实体解析（`Splink` + DuckDB 2.0）**：新建 `axpoint-parser/er/`，直接基于租户现有 DuckDB 2.0 引擎执行 Fellegi-Sunter 概率记录链接、无监督 EM 参数估计、Blocking 剪枝、词频加权（TF）与连通分量聚类，输出匹配概率与逐字段 Bayes 权重瀑布分解；
   - **标准模型双向互操作（`LinkML`）**：新建 `axpoint-parser/ontology/`，实现 `SchemaDoc ↔ LinkML YAML / OWL (Turtle) / SHACL / JSON Schema` 确定性双向转换；
   - **共形区间与层级一致预测（`MAPIE` + `Nixtla`）**：在 `axpoint-parser/scoring/conformal.py` 为既有 LightGBM 排序树包覆无分布共形预测区间（支持时间切分 + `embargo_steps >= horizon_steps`）；新建 `axpoint-parser/forecast/` 接入 `StatsForecast`（AutoARIMA / AutoETS / AutoTheta）与 `HierarchicalForecast`（MinT 层级一致性协调，保证子节点预测加总严格等于父节点）；
   - **Sidecar 高级图/时序图/超图计算服务**：新建 `axpoint-parser/graph_algo/`，统一封装 `python-igraph + leidenalg`（Multiplex 多层与 Temporal 时间片耦合 Leiden、最大流/最小割、加权截断介数）、`Raphtory`（窗口时间旅行 `at/window/rolling`、时序 Motif、时序 PageRank）、`HyperNetX`（高阶超图 s-中心性与 s-连通分量）及 `full` 镜像可选 `graph-tool`（Nested SBM 贝叶斯层次社区发现）。
2. **时序因果发现、反事实根因归因、全谱系逆向优化与多物理场协同仿真（Step 48）**：
   - **时序因果发现与反事实根因（`Tigramite` + `DoWhy-GCM` + `pyAgrum`）**：新建 `axpoint-parser/causal/`，以 `Tigramite`（`PCMCI+` / `LPCMCI` / `J-PCMCI+`）从 `DuckLake` / `xb_metric_series` 自动发现滞后因果边并 1:1 映射为 `PropagationRule { src_metric, dst_metric, coefficient, lag_steps }` 草案；以 `DoWhy-GCM` 复用 `xBlueStudio` 有向因果拓扑执行异常反事实根因定位（`attribute_anomalies`）与分布漂移归因；以 `pyAgrum` 提供贝叶斯网络与影响图（Influence Diagram / LIMID）最大期望效用序贯决策；
   - **全谱系逆向约束优化（`OR-Tools` + `HiGHS` + `SCIP` + `CasADi`）**：新建 `axpoint-parser/optimize/`，将 `AxSim` 目标函数、动作变量域与 `SimGoalConstraint` 红线约束编译为组合排程/路径（OR-Tools CP-SAT / Routing）、线性/混合整数（HiGHS）、混合整数非线性（PySCIPOpt / SCIP）或非线性模型预测控制（CasADi NMPC），确定性输出最优 `AxSimAction[]` 提案与约束松弛/影子价格诊断；
   - **多物理场协同仿真与行业深度算子（`FMPy` + `Pandapower` + `PySD` + `SimPy`）**：新建 `axpoint-parser/twin/`，基于 `FMPy` 实现标准 FMI 2.0/3.0 `.fmu` 协同仿真步进引擎，并在 Step 38 扩展包隔离护栏下为 `power_grid` 提供 `Pandapower` 真 AC/DC 潮流与 N-1 校验、为 `semi_supply / manufacturing` 提供 `PySD` 系统动力学 ODE 与 `SimPy` 离散事件排队算子。

### 2.2 专项二：DuckPGQ/PPR 加速、Rust 科学内核与六域工作台实测验收（`graph-science-and-workbench/`，Step 49～52）

1. **`DuckPGQ` SQL/PGQ 加速、`HippoRAG 2` PPR 召回与四后端图算法路由（Step 49）**：
   - 构建期预装 `duckpgq` 扩展（运行期 `SET active_grammar_extensions = ['duckpgq']`），在 `axpoint-analytics::axql` 中面向变长路径 `[*1..k]` 与最短路 `ANY SHORTEST` 自动下推至 `DuckPGQ` CSR 内存图（外层与内层全量继承 `AxGuard` 脱敏与边级动态视野剪枝，失败自动回退既有 CTE 编译器）；
   - 在 `axpoint-domain::algo::ppr` 实现纯 Safe Rust **Personalized PageRank（PPR）**，接入 `AxQuery` 作为第 6 路多跳超图召回；为 `hg_edges` 引入双时态事实有效期（`valid_from / valid_to / invalidated_by`），消解知识库新旧文档冲突；
   - 吸收 **Malloy** 对称防扇出聚合（Symmetric Aggregates）补强多对多桥表查询，吸收 **Logical Form** 思路在 `nl2sql` 支持“检索 → 图跳 → 聚合 → 推演”多步复合查询规划；
   - 升级图算法路由为四后端体系（`PETGRAPH_MEMORY | DUCKDB_PUSHDOWN | DUCKPGQ_CSR | SIDECAR_SCIENCE`），在路由前统一完成租户鉴权与边级状态视野剪枝。
2. **Rust 纯安全科学内核（Sobol QMC / 敏感性 / H3 / Datalog / Z-Set）与 Core 决策编排闭环（Step 50）**：
   - 在 `axpoint-domain::sim::uncertainty` 接入零依赖纯 Safe Rust **`openqmc-rs`**（Sobol 低差异准蒙特卡洛 QMC）并实现 **Morris 筛查 + Saltelli-Sobol 全局敏感性指数**，直接输出主导结果波动的 Top-K 敏感因果边；
   - 在 `axpoint-domain::geo_ops` 接入纯 Rust **`h3o`**，支持 H3 六边形空间索引、K-Ring 邻域与热力分桶聚合；
   - 在 `axpoint-domain::rules::datalog` 落地纯 Safe Rust 分层 Semi-Naive Datalog 固定点推理（可选对接 `nemo` 引擎），支撑递归股权穿透与环形担保闭环计算；在 `aggregate_exec.rs` 借鉴 **Z-Set 增量差量代数**优化 CDC 触发的 `FourPath` 聚合；
   - 在 `axpoint-server` 与 `axpoint-flow` 完整装配 `AxSim` 第三模态 `OPTIMIZE`、因果发现提案、反事实根因定位、Splink 对齐审核、LinkML 互操作、时序共形预测与 5 类持久化编排算子（`OPTIMIZE_SOLVE`、`CAUSAL_RCA`、`ENTITY_RESOLVE`、`FORECAST_SERIES`、`FMU_CO_SIM`）。
3. **Phase 7 六域科学建模与决策工作台 UI（Step 51）**：
   - 在 `xbluenode-web` 交付逆向优化目标/红线编辑器与 Sobol 敏感性龙卷风图、因果发现提案/反事实根因瀑布图/影响图效用树、Splink 实体对齐 Bayes 权重审核台与标准模型导入导出弹窗、Raphtory 时间窗滑块与 H3 空间热力图层、共形置信区间带折线图与高保真解析策略选择器。
4. **四大行业实测基准、五大红队对抗与 `v0.7.0` 总门禁终验（Step 52）**：
   - 基于已有 `power_grid`、`med_dispatch`、`fin_risk`、`cn_equity_research` 真实仿真数据集跑通全链路精度/提效实测，执行五大红队验证与全旅程 Playwright E2E，将 [A7-REQUIREMENTS-TRACEABILITY.md](../../docs/standards/A7-REQUIREMENTS-TRACEABILITY.md) 扩充至 **`C01`～`C120`（120 项能力）与 `D01`～`D28`（28 类数据源）**，跑通 `Step 00`～`52` 全绿。

---

## 3. 步骤总表与文件索引（Step 47～52）

| Step | 名称 | 方案文件 | 迁移文件 | 涉及 Crate / 目录 | 前置 Step | 负责分队 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **47** | 高保真 PDF 解析、Splink 概率实体解析、LinkML 互操作、共形层级预测与高级图服务 | [01-STEP47](./engines-and-solvers/01-STEP47-PARSER-SPLINK-ER-LINKML-AND-FORECAST.md) | `0030_prescriptive_causal_and_er.sql` | `axpoint-parser/{parsers/,er/,ontology/,scoring/,forecast/,graph_algo/}` | 46 | `orchestrator` + `squad-data`（感知与图谱组） + `squad-qa` |
| **48** | Tigramite/DoWhy/pyAgrum 因果引擎、OR-Tools/HiGHS/SCIP/CasADi 逆向优化与 FMU 物理孪生 | [02-STEP48](./engines-and-solvers/02-STEP48-CAUSAL-DISCOVERY-OPTIMIZATION-AND-PHYSICS-TWIN.md) | `0031_scientific_graph_forecast_and_twin.sql` | `axpoint-parser/{causal/,optimize/,twin/}` | 47（契约） | `squad-data`（因果与求解组） + `squad-qa` |
| **49** | `DuckPGQ` SQL/PGQ 加速、`HippoRAG 2` PPR 第 6 路召回、双时态知识边与四后端图路由 | [03-STEP49](./graph-science-and-workbench/03-STEP49-DUCKPGQ-HIPPORAG-PPR-AND-GRAPH-ROUTER.md) | 复用 `0031` | `axpoint-domain::algo`、`axpoint-analytics`、`axpoint-db`、`axpoint-server` | 47（契约） | `squad-analytics-guard` + `squad-qa` |
| **50** | 纯 Rust Sobol QMC/敏感性、`h3o` 空间索引、Datalog/Z-Set 增量与 `AxSim` 逆向优化/编排闭环 | [04-STEP50](./graph-science-and-workbench/04-STEP50-RUST-QMC-H3-DATALOG-AND-PRESCRIPTIVE-CORE.md) | 复用 `0030` + `0031` | `axpoint-domain`、`axpoint-flow`、`axpoint-db`、`axpoint-server` | 47（契约） | `squad-domain-agent` + `squad-qa` |
| **51** | Phase 7 六域科学建模与决策工作台前端装配 | [05-STEP51](./graph-science-and-workbench/05-STEP51-V7-SCIENTIFIC-WORKBENCH-UX.md) | 无 | `xbluenode-web` | 47（契约） | `squad-web` + `squad-qa` |
| **52** | 四大行业科学基准实测、五大红队对抗与 `v0.7.0` 总门禁验收 | [06-STEP52](./graph-science-and-workbench/06-STEP52-V7-BENCHMARKS-REDTEAM-AND-ACCEPTANCE.md) | 无 | `scripts/gate/`、`xbluenode-web/e2e/`、`docs/standards/A7` | 47、48、49、50、51 | `squad-qa` + `orchestrator` |

---

## 4. 三层推进拓扑与四路 Worktree 并行排期（L28～L30）

```mermaid
flowchart TD
    BASE["Phase 6 基线 (v0.6.0 / Step 00~46 全绿)"] --> L28["L28 先行契约 PR (orchestrator)<br/>0030 & 0031 迁移 · A6 依赖基线增量 · 四端枚举与端口 · Sidecar 子路由挂载 · 前端 API 类型 · check-write-scope"]

    L28 --> WT1["WT_SLOT=1 · Step 47 (squad-data 感知与图谱组)<br/>PyMuPDF4LLM/MinerU + Splink ER + LinkML + MAPIE/Nixtla + igraph/Raphtory/HyperNetX"]
    L28 --> WT2["WT_SLOT=2 · Step 48 (squad-data 因果与求解组)<br/>Tigramite/DoWhy-GCM/pyAgrum + OR-Tools/HiGHS/SCIP/CasADi + FMPy/Pandapower/PySD/SimPy"]
    L28 --> WT3["WT_SLOT=3 · Step 49 (squad-analytics-guard)<br/>DuckPGQ CSR 加速 + HippoRAG 2 PPR + hg_edges 双时态 + 对称防扇出 + 四后端图路由"]
    L28 --> WT4["WT_SLOT=4 · Step 50 (squad-domain-agent)<br/>openqmc-rs Sobol QMC/敏感性 + h3o + Datalog/Z-Set + AxSim OPTIMIZE & AxFlow 5 新算子"]

    WT1 --> L30A["L30a · Step 51 (squad-web)<br/>六域科学建模与决策工作台 UI + 平实双语微文案 + 构建零告警"]
    WT2 --> L30A
    WT3 --> L30A
    WT4 --> L30A

    L30A --> L30B["L30b · Step 52 总装终验 (squad-qa + orchestrator)<br/>四大行业实测 + 五大红队 + 全旅程 E2E + step47~52 & all.sh 全绿"]
```

按 [MULTI_AGENT_TEAM_WORKFLOW.md](../../docs/MULTI_AGENT_TEAM_WORKFLOW.md) 规范，L28 先行契约 PR 在 `axpoint-parser/main.py` 完成 7 个子路由（`er`、`ontology`、`forecast`、`graph_algo`、`causal`、`optimize`、`twin`）的模块注册后，**L29 四条并行轨道物理写入边界严格互不相交**：

| 阶段层 | 分支 / Worktree | 槽位与数据库 | 派发角色（`check-write-scope.sh`） | 独占写入边界（`ALLOWED_PATHS`） | 独立验收官 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **L28（先行契约 PR）** | `feat/contract-v7-scientific-modeling` | 主槽编译守卫 | `orchestrator` | `deploy/migrations/{0030,0031}_*.sql`、`docs/API_CONTRACT.md`、`docs/standards/{A1,A2,A4,A6,A7}-*.md`、`axpoint-core/Cargo.toml`、`axpoint-core/crates/axpoint-domain/src/{enums,ports,sim/mod,analytics,flow,geo_ops,graph,studio/doc}.rs`、`axpoint-parser/{pyproject.toml,schemas.py,main.py}`、`xbluenode-web/src/lib/api/*.ts`、`scripts/check-write-scope.sh` | 静态守卫与编译全绿 |
| **L29 并行轨 #1（Step 47）** | `wt-step47-parser-er-forecast`<br/>`feat/step47-parser-er-linkml-forecast` | `WT_SLOT=1`<br/>`xbluenode_wt1` (`:19995`) | `squad-data+squad-qa` | `axpoint-parser/{parsers/,er/,ontology/,scoring/conformal.py,forecast/,graph_algo/,tests/test_step47_*.py}`、`scripts/gate/step47.sh` | `Step 47 Verifier & RedTeam Subagent` |
| **L29 并行轨 #2（Step 48）** | `wt-step48-causal-opt-twin`<br/>`feat/step48-causal-optimize-twin` | `WT_SLOT=2`<br/>`xbluenode_wt2` (`:29995`) | `squad-data+squad-qa` | `axpoint-parser/{causal/,optimize/,twin/,packs/,tests/test_step48_*.py}`、`scripts/gate/step48.sh` | `Step 48 Verifier & RedTeam Subagent` |
| **L29 并行轨 #3（Step 49）** | `wt-step49-duckpgq-ppr-router`<br/>`feat/step49-duckpgq-ppr-graph-router` | `WT_SLOT=3`<br/>`xbluenode_wt3` (`:39995`) | `squad-analytics-guard+squad-qa` | `axpoint-core/crates/axpoint-domain/src/algo/`、`axpoint-core/crates/axpoint-analytics/src/`、`axpoint-core/crates/axpoint-db/src/{graph_query.rs,graph_algo_duckdb.rs,analytics_repo.rs}`、`axpoint-core/crates/axpoint-server/src/routes/{analytics.rs,documents.rs}`、`axpoint-core/crates/axpoint-server/tests/step49_*.rs`、`scripts/gate/step49.sh` | `Step 49 Verifier & RedTeam Subagent` |
| **L29 并行轨 #4（Step 50）** | `wt-step50-rust-science-core`<br/>`feat/step50-qmc-h3-datalog-prescriptive` | `WT_SLOT=4`<br/>`xbluenode_wt4` (`:49995`) | `squad-domain-agent+squad-qa` | `axpoint-core/crates/axpoint-domain/src/{sim/,geo_ops.rs,rules/,rollup/,studio/}`、`axpoint-core/crates/axpoint-flow/src/`、`axpoint-core/crates/axpoint-db/src/{sim_repo.rs,studio_repo.rs,entity_link.rs,aggregate_exec.rs,flow_repo.rs}`、`axpoint-core/crates/axpoint-server/src/{sidecar.rs,routes/{axsim,xblue,axflow}.rs}`、`axpoint-core/crates/axpoint-server/tests/step50_*.rs`、`scripts/gate/step50.sh` | `Step 50 Verifier & RedTeam Subagent` |
| **L30a（工作台前端）** | `wt-step51-v7-workbench`<br/>`feat/step51-v7-scientific-workbench-ui` | `WT_SLOT=1`<br/>`xbluenode_wt1` (`:19995`) | `squad-web+squad-qa` | `xbluenode-web/src/{i18n/,pages/,components/}`、`xbluenode-web/e2e/step51-*.spec.ts`、`scripts/gate/step51.sh` | `Step 51 Verifier Subagent` |
| **L30b（总装终验）** | `wt-step52-v7-acceptance`<br/>`feat/step52-v7-benchmarks-redteam` | 主门禁槽 `xbluenode` (`:9995`) | `squad-qa` + `orchestrator` | `xbluenode-web/e2e/v7-scientific-modeling-and-prescriptive.spec.ts`、`scripts/gate/{step52.sh,all.sh,tools/verify_step52_*.py}`、`docs/standards/A7-REQUIREMENTS-TRACEABILITY.md` | `Step 52 RedTeam` + 实机浏览器巡检 |

> **写入锁精确预检**：L28 契约 PR 中，`orchestrator` 须同步更新 `scripts/check-write-scope.sh`：将测试白名单正则从 `step(2[5689]|3[1-9]|4[0-6])` 扩充至 `step(2[5689]|3[1-9]|4[0-9]|5[0-2])`，并允许 `squad-domain-agent` 写入 `axpoint-core/crates/axpoint-domain/src/rules/`，确保 `bash scripts/check-write-scope.sh --self-test` 100% 通过。

---

## 5. `A6` 依赖基线计划增量（L28 契约 PR 合入）

| 栈 / 镜像层 | 拟新增依赖 | 许可 | 核心用途 |
| :--- | :--- | :--- | :--- |
| Rust (`axpoint-core`) | `openqmc-rs` | Apache-2.0 | 纯安全无依赖 Sobol 低差异 QMC 抽样 |
| Rust (`axpoint-core`) | `h3o` | BSD-3-Clause | 纯 Rust H3 六边形空间网格索引与 K-Ring 邻域 |
| Rust (`axpoint-core`, 可选特性) | `nemo`（评估编译开销，默认纯安全 Semi-Naive 回退） | Apache-2.0 / MIT | 内存分层 Datalog 递归规则推理 |
| DuckDB 2.0 扩展 | `duckpgq`（镜像构建期 `INSTALL duckpgq FROM community;`） | MIT | SQL/PGQ 内存 CSR 图匹配与最短路加速 |
| Python Sidecar (`lite`) | `pymupdf`、`pymupdf4llm` | AGPL-3.0 | 高速高保真数字 PDF Markdown/表格抽取 |
| Python Sidecar (`lite`) | `splink` | MIT | 基于 DuckDB 2.0 的 Fellegi-Sunter 概率实体解析 |
| Python Sidecar (`lite`) | `linkml`、`linkml-runtime` | Apache-2.0 | `SchemaDoc ↔ OWL/SHACL/YAML/JSON Schema` 双向转换 |
| Python Sidecar (`lite`) | `mapie`、`statsforecast`、`hierarchicalforecast` | BSD-3 / Apache-2.0 | 共形预测区间与多序列/MinT 层级一致性时序预测 |
| Python Sidecar (`lite`) | `tigramite`、`dowhy`、`pyagrum` | GPL-3 / MIT / LGPL-3 | 时序因果发现（PCMCI+/LPCMCI）、反事实根因与影响图 |
| Python Sidecar (`lite`) | `ortools`、`highspy`、`casadi` | Apache-2.0 / MIT / LGPL-3 | CP-SAT/VRP 组合优化、LP/MIP 与非线性 MPC 控制 |
| Python Sidecar (`lite`) | `igraph`、`leidenalg`、`raphtory`、`hypernetx` | GPL-2/3 / BSD-3 | 多层/时序 Leiden、最大流、时序图 Motif 与超图分析 |
| Python Sidecar (`full` / 扩展包) | `mineru`、`graph-tool`、`pyscipopt`、`fmpy`、`pandapower`、`pysd`、`simpy` | AGPL / LGPL / Apache-2 / BSD / MIT | 复杂中文/扫描件/公式 PDF、Nested SBM、MINLP、FMU 物理孪生、电力潮流、系统动力学 ODE、离散事件仿真 |

---

## 6. 新增能力追踪映射（`C113`～`C120`）

| 编号 | 所属域 | 能力项 | 负责 Step | 目标门禁断言（`stepNN.sh`） |
| :--- | :--- | :--- | :--- | :--- |
| `C113` | A / B | 高保真双级 PDF 解析（`PyMuPDF4LLM / MinerU`）、基于 DuckDB 的 `Splink` 概率实体解析与 `LinkML` 标准模型双向互操作 | 47 / 50 | `step47` `"pdf-pymupdf-structured"`、`"splink-duckdb-er-weights"`、`"linkml-roundtrip-ok"` |
| `C114` | D 智能 | `MAPIE` 无分布共形预测区间与 `StatsForecast / HierarchicalForecast` MinT 层级一致性时序预测（严守防未来泄漏） | 47 / 50 | `step47` `"mapie-conformal-coverage-ok"`、`"hierarchical-mint-coherent"` |
| `C115` | B / E | `Tigramite`（`PCMCI+ / LPCMCI`）滞后时序因果发现、`DoWhy-GCM` 反事实异常根因归因与 `pyAgrum` 影响图序贯决策 | 48 / 50 | `step48` `"tigramite-lag-discovery-ok"`、`"dowhy-gcm-rca-attributed"`、`"pyagrum-influence-meu"` |
| `C116` | E 推演 | `AxSim` 第三模态 `OPTIMIZE`（`OR-Tools / HiGHS / SCIP / CasADi` 逆向约束求解）与 `FMPy / Pandapower / PySD / SimPy` 物理协同仿真扩展算子 | 48 / 50 | `step48` `"ortools-cpsat-redline-solved"`、`"highs-casadi-control-ok"`、`"fmu-pandapower-opt-in-ok"` |
| `C117` | A / D | `DuckPGQ` SQL/PGQ 变长路径加速、`HippoRAG 2` 纯 Rust PPR 第 6 路召回、`hg_edges` 双时态事实有效期、对称防扇出与四后端科学图算法路由 | 49 | `step49` `"duckpgq-csr-masked-match"`、`"hipporag-ppr-6way-recall"`、`"sidecar-raphtory-leiden-routed"` |
| `C118` | B / C / E | 纯 Rust `openqmc-rs` Sobol QMC 与 Morris/Sobol 全局敏感性分析、`h3o` 六边形空间索引、Datalog 递归推理、Z-Set 增量聚合与 5 类 `AxFlow` 科学算子 | 50 | `step50` `"sobol-qmc-sensitivity-rank"`、`"h3o-hex-rollup-ok"`、`"datalog-ubo-and-zset-ok"`、`"flow-science-operators-ok"` |
| `C119` | F 可视 | Phase 7 六域科学工作台（逆向优化与龙卷风敏感性图、因果发现与反事实根因瀑布、Splink 对齐台、Raphtory 时间窗与 H3 热力图、共形区间折线） | 51 | `step51` `"v7-workbench-six-panels-ok"` |
| `C120` | 全栈 | 四大行业世界科学基准实测、五大安全/防泄漏对抗红队、Phase 7 全旅程 E2E 与 120 项追溯总门禁 | 52 | `step52` `"v7-four-worlds-bench-pass"`、`"v7-five-redteam-pass"`、`"traceability-120-ok"` |

---

## 7. 标准 Subagent 强约束与红队审查清单

### 7.1 `Author Subagent` 强约束指令
1. **自主命名与平实术语铁律**：全仓严格遵守 `xBlueNode / AxPoint` 词表（`naming-guard.sh` 零告警）；前端工作台严禁出现玄学或学术黑话，控件采用 2～4 汉字 / 1～2 英文词精炼动名词（`web-guard.py` 零告警）。
2. **全栈静态零豁免铁律**：Rust 零 `unsafe` / `#[allow]` / `unwrap` / `expect` / `as` / `[]` / `let _ =`；Python 全量 `from __future__ import annotations` + `mypy --strict` + `ruff` + 白名单参数化 SQL；TypeScript `strict: true` 零 `any` / 零原生 `<select>`。
3. **安全、草稿隔离与防泄漏铁律**：所有新增租户表末尾强制 `SELECT ax_enable_tenant_rls('<table>');`；Sidecar 全部科学算法接口强校验 `X-AxPoint-Internal-Token` 与 `X-AxPoint-Tenant`；优化动作、发现因果边、实体合并与 LinkML 导入一律落入 `PROPOSED` 草稿态；时序预测与共形校准强制校验 `embargo_steps >= horizon_steps`。

### 7.2 `Verifier & RedTeam Subagent` 独立验收清单
1. **草稿隔离与审批防绕过**：断言逆向优化输出、因果发现边与 LinkML 导入均不会直接写入 `PROD` 节点或已发布 `SchemaDoc`；
2. **Sidecar 跨租户与 PII 越权阻断**：构造跨租户 `lake_table` 访问及无 `PII_RAW_READ` 脱敏列送入 Splink / Tigramite / OR-Tools 请求，断言返回 `403/404` 或先脱敏后计算；
3. **DuckPGQ 与 CTE 安全结果等价性**：在同一含行/边级动态视野的子图上对比 `DuckPGQ` 路径与 CTE 回退路径，断言不可见节点/边 100% 剪枝一致；
4. **时序防未来泄漏与共形覆盖率**：构造 `embargo_steps < horizon_steps` 请求断言返回 `400 INVALID_ARGUMENT`，并在滚动留出集上核验共形区间实测覆盖率落于目标容差内；
5. **FMU 沙盒与扩展包静默门禁**：未启用租户请求 `Pandapower / FMU` 返回 `403 PACK_DISABLED`；畸形路径穿越与超限步长 FMU 立即拦截并释放临时沙盒。

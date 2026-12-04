# xBlueNode / AxPoint Phase 5 实施总蓝图：通用时序决策底座与受控扩展包体系（Step 36～40）

本文件是 `plans/v5-temporal-decision-and-extension-packs-step36-40/` 的**唯一总入口**，承接已完成归档的四期基线：
- **Phase 1**（[Step 00～14](../completed/v1-foundation-step00-14/00-MASTER-INDEX.md)，迁移 `0001`～`0014`，能力项 `C01`～`C59`）
- **Phase 2**（[Step 15～22](../completed/v2-ux-and-grounded-ai-step15-22/00-V2-MASTER-INDEX.md)，迁移 `0015`～`0019`，能力项 `C60`～`C75`）
- **Phase 3**（[Step 23～30](../completed/v3-craft-and-world-runtime-step23-30/00-V3-MASTER-INDEX.md)，迁移 `0020`～`0024`，能力项 `C76`～`C92`）
- **Phase 4**（[Step 31～35](../completed/v4-modeling-console-and-industry-worlds-step31-35/00-V4-MASTER-INDEX.md)，无新增迁移，能力项 `C93`～`C98`，基线版本 `v0.4.2`）

本阶段严格坚守**「平台底座 100% 领域无关（Domain-Neutral）、垂直行业能力封装为预置可选扩展包」**的设计原则，零扩充 Rust Crate（严守 [A1](../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md) §1 锁定的 8 个核心 Crate），聚焦两大正交工程目标：
1. **专项一：通用时序决策、截面评分与受约束面板回放水平底座（`core-primitives/`，Step 36～38）**；
2. **专项二：高密度区间/回撤/行内体检视图原语与受控多因子研究扩展包（`view-and-packs/`，Step 39～40）**。

常驻工程约束、三级门禁与多团队/多代理并发规约见：
- [IRON_RULES.md](../../IRON_RULES.md)
- [QUALITY_GATES_AND_VERIFICATION.md](../../docs/QUALITY_GATES_AND_VERIFICATION.md)
- [MULTI_AGENT_TEAM_WORKFLOW.md](../../docs/MULTI_AGENT_TEAM_WORKFLOW.md)
- [A1-CONVENTIONS-ENUMS-ROUTES.md](../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md)

---

## 1. Phase 5 架构设计原则与核心演进目标

### 1.1 核心架构红线（零行业特化污染）
1. **水平引擎零垂直术语**：`axpoint-domain`、`axpoint-analytics`、`axpoint-flow`、`axpoint-db`、`axpoint-server`、`axpoint-parser/scoring/` 与 `xbluenode-web` 通用组件中，严禁出现股票、涨跌停、申万行业、整手 100 股、印花税、K 线等单一行业特化概念，全部抽象为服务电力储能调度、集团授信评估、供应链滚动分单与金融量化研究的通用数学与运筹原语。
2. **双层正交开关与租户运行态隔离**：
   - **租户级运行时主控（`系统设置 → 运维 → 行业模板包`）**：依托强制开启 RLS 的 `ax_pack_states` 表，所有预置扩展包对任意租户默认状态均为 **`enabled = false`（未启用、不自动加载、不发起任何外部网络请求）**；租户管理员（`OPS_ADMIN`）可在界面一键切换 `启用 / 停用`（停用时原子冻结该包关联的定时部署与外部扩展源同步，完整保留已落湖历史数据与业务台账）、绑定经 `CredentialKeyring` AES-GCM 密封的可选凭证，并执行一键装载或无损卸载。
   - **进程级部署护栏（`AXPOINT_ALLOWED_PACKS`）**：默认值为 `*`（允许通过 `AxOps` 界面管控所有预置扩展包）；在纯内网或严苛政企交付环境中设为 `none`，即可在服务端进程级物理屏蔽所有联网扩展包。
3. **防未来函数与模型草稿物理隔离**：
   - SQL 语义守卫放行标准 `ASOF JOIN`（强制左表观测时刻 $\ge$ 右表披露/生效时刻）；
   - 时序树排序学习器（`TABULAR_SCORE`）在数据库 `CHECK` 约束与运行时双重强制 **`embargo_steps >= horizon_steps`**，物理截断未到期标签；滚动训练产出的新模型权重一律以 `PROPOSED` 草稿态落盘，仅可用于影子对照回放，严禁未经确认直接覆写 `CONFIRMED` 生产模型。

### 1.2 专项一：通用时序决策与受控扩展包内核（`core-primitives/`，Step 36～38）
1. **`AxSim` 双模态扩展（`PANEL_REPLAY`）与 `ASOF` 语法守卫（Step 36）**：
   - 保持既有 `SimGraph` 空间图拓扑传导内核不变，在 `axpoint-domain::sim::replay` 并列引入纯领域内存算法 **`PanelSlotReplay`**（参数化配置槽位数 $K$、轮换步长 $\Delta$、持有周期 $H$、离散最小分配粒度 `unit_quantum`、分组容量上限、双向闭锁布尔掩码、双向费率/最低固定损耗/冲击滑点、Top-K 免损耗原位续期、暂停新增的系统状态集合及短周期回补保护步数）；
   - 在 `axpoint-analytics` 基于 `DuckLake` Arrow 列式流与 `Rayon` 多核并行实现 `SINGLE_ORIGIN` 与 `ALL_ORIGINS`（遍历全历史合法起跑步，`< 150ms` 输出 `P10 / P50 / P90 / Mean` 净值、复合年化、最大回撤、未创新高步数、原位续期率及多基准超额曲线），并在 `sql_guard.rs` 安全放行 `ASOF JOIN` 与横截面分位窗口函数。
2. **截面规则评分卡、状态边界诊断与防泄漏树排序引擎（Step 37）**：
   - 在 `axpoint-parser/scoring/` 基于 `Polars` + `LightGBM` 构建三合一通用时序评分包：`scorecard.py`（动态横截面中位/固定基准 + 多栏正负分段规则，同步输出总分与逐项归因明细 JSON）、`regime.py`（多指标滚动标准化离散状态分类器，同步输出距最近状态切换阈值的归一化边界裕度 `boundary_margin`）、`ranker.py`（带 `embargo_steps` 隔离带与多窗口样本外核验的截面排序树，输出逐行特征贡献度）；
   - 在 `axpoint-parser/connectors/` 注册单一通用连接器 `EXTENSION_FEED`，仅当 Core 校验租户 `ax_pack_states.enabled == true` 并注入受信任头后方才放行执行对应扩展包的数据提供器。
3. **`AxOps` 扩展包运行态治理与 `AxFlow` 算子编排（Step 38）**：
   - 实现 `ax_pack_states` 仓储与 `/api/axops/packs`、`/api/axops/packs/{pack_id}/state` 接口（含 `PACK_STATE_CHANGE` 哈希审计与关联流程原子冻结/恢复）；
   - 扩充 `TemplateManifest` 支持声明式装载评分模型定义与回放预设；在 `axpoint-flow` 实现 `TABULAR_SCORE` 与 `PANEL_REPLAY` 持久化 DAG 算子，并开放 `/api/analytics/score-models` 列表与晋升接口。

### 1.3 专项二：高密度分析视图原语与多因子研究扩展包（`view-and-packs/`，Step 39～40）
1. **区间蜡烛图、状态回撤双窗图与表格行内体检抽屉（Step 39）**：
   - 在 `xBlueView` 扩充 `RANGE_CANDLESTICK`（开高低收/分位区间柱 + 多均线轨 + 离散事件标记 + 量能副图）与 `TRAJECTORY_DRAWDOWN`（多基准累计曲线 + 状态区间半透明底色带 + 同步缩放水下回撤图）；
   - 为 `TableWidget` 扩充声明式 `options.row_inspector`（行内展开「总分合成算式条 + 左右双栏正负归因胶囊与特征贡献条 + 关联实体时序打点子图 + 绑定的 `ActionSpec` 动作触发器」），支持 `CanvasConfig.view_tabs` 多页签沉浸运行态（`?immersive=1`），并在 `AxOps` 与 `AxSim` 补齐扩展包开关面板及面板回放工作台。
2. **预置可选扩展包 `cn_equity_research` 与 Phase 5 全栈总装验收（Step 40）**：
   - 交付预置在 `templates/packs/cn_equity_research/` 与 `axpoint-parser/packs/cn_equity_research/` 的完整多因子量化研究扩展包（默认不启用、不自动加载；内置免费公开源通道与加密令牌高精度历史通道，另附离线确定性向量化测试种子器供 CI 门禁零外网验证）；
   - 完整覆盖 124 申万二级行业业务图（达成 `L4_CERTIFIED`）、21 行业合格池、6 状态量价两融事前熔断、200 分制双栏评分卡 + 60 步隔离带排序树（含固化主模型与月度自学习 `PROPOSED` 对照模型）、近 20 日右侧放量突破观察、`12格×5日` 滚动模拟与实盘台账 `ActionSpec`、`沪深300全收益 / 中证1000 / 21行业等权` 三重基准对照、`19:30` 零幻觉简评及 2 页 PDF 摘要出品；
   - 将 [A7-REQUIREMENTS-TRACEABILITY.md](../../docs/standards/A7-REQUIREMENTS-TRACEABILITY.md) 扩充至 **`C01`～`C104`（104 项）与 `D01`～`D27`（27 类）**，跑通 `step36.sh`～`step40.sh` 与 `all.sh` 全绿验收。

---

## 2. 步骤总表与文件索引（Step 36～40）

| Step | 名称 | 方案文件 | 迁移文件 | 涉及 Crate / 目录 | 前置 Step | 负责分队 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **36** | `AxSim` 面板分槽策略回放内核（`PANEL_REPLAY`）与 `ASOF` 时点语法守卫 | [01-STEP36](./core-primitives/01-STEP36-PANEL-REPLAY-KERNEL-AND-ASOF-GUARD.md) | `0025_pack_states_replay_and_scoring.sql` | `axpoint-domain`、`axpoint-analytics`、`axpoint-db`、`axpoint-server` | 35 | `orchestrator` + `squad-analytics-guard` + `squad-domain-agent` + `squad-qa` |
| **37** | 截面评分卡、状态边界分类器、防泄漏树排序引擎与 `EXTENSION_FEED` 框架 | [02-STEP37](./core-primitives/02-STEP37-TABULAR-SCORING-AND-EMBARGO-RANKER.md) | 复用 `0025` | `axpoint-parser`、`axpoint-analytics`、`axpoint-db`、`axpoint-server` | 36（契约） | `squad-data` + `squad-analytics-guard` + `squad-qa` |
| **38** | `AxOps` 租户级扩展包运行时启停治理与 `AxFlow` 时序评分/回放算子 | [03-STEP38](./core-primitives/03-STEP38-PACK-RUNTIME-GOVERNANCE-AND-FLOW-OPS.md) | 复用 `0025` | `axpoint-flow`、`axpoint-db`、`axpoint-server` | 36（契约） | `squad-domain-agent` + `squad-qa` |
| **39** | `xBlueView` 区间蜡烛图、状态回撤图、行内归因体检抽屉与 `AxOps` 扩展包面板 | [04-STEP39](./view-and-packs/04-STEP39-HIGH-DENSITY-TEMPORAL-WIDGETS-AND-ROW-INSPECTOR.md) | 无 | `xbluenode-web` | 36（契约） | `squad-web` + `squad-qa` |
| **40** | 预置可选量化研究包（`cn_equity_research`）、全旅程 E2E 与 Phase 5 总验收 | [05-STEP40](./view-and-packs/05-STEP40-EQUITY-RESEARCH-PACK-AND-V5-ACCEPTANCE.md) | 无 | `templates/packs/cn_equity_research/`、`axpoint-parser/packs/`、`scripts/`、`xbluenode-web/e2e/` | 36、37、38、39 | `squad-data` + `squad-domain-agent` + `squad-qa` + `orchestrator` |

---

## 3. 三层推进拓扑与四路 Worktree Subagent 并行排期（L22～L24）

```mermaid
flowchart TD
    BASE["Phase 4 基线 (v0.4.2 / Step 00~35 全绿)"] --> L22["L22 先行契约与纯领域内核 PR (orchestrator)<br/>0025 迁移 · 四端枚举 · sim::replay 纯数学内核 · A1~A7 契约 · check-write-scope"]

    L22 --> WT1["WT_SLOT=1 · Step 36 实现 (squad-analytics-guard)<br/>sql_guard ASOF 放行 + DuckLake 面板流提取与 Rayon 全起跑日并行执行"]
    L22 --> WT2["WT_SLOT=2 · Step 37 实现 (squad-data)<br/>Sidecar scoring/ 评分与 Embargo 树排序 + EXTENSION_FEED 与行情提供器"]
    L22 --> WT3["WT_SLOT=3 · Step 38 实现 (squad-domain-agent)<br/>ax_pack_states 仓储与启停路由 + TABULAR_SCORE / PANEL_REPLAY 算子 + 模板扩展"]
    L22 --> WT4["WT_SLOT=4 · Step 39 实现 (squad-web)<br/>RANGE_CANDLESTICK · TRAJECTORY_DRAWDOWN · 行内体检抽屉 · 多页签沉浸态 · 扩展包面板"]

    WT1 --> L24["L24 · Step 40 总装终验 (squad-data+squad-domain-agent+squad-qa + orchestrator)<br/>cn_equity_research 预置包总装 + 默认静默/RLS/防泄漏红队 + step36~40 & all.sh 全绿"]
    WT2 --> L24
    WT3 --> L24
    WT4 --> L24
```

按 [MULTI_AGENT_TEAM_WORKFLOW.md](../../docs/MULTI_AGENT_TEAM_WORKFLOW.md) 规范，**L23 四条轨道物理写入集合互不相交**：

| 阶段层 | 分支 / Worktree | 槽位与数据库 | 派发角色（`check-write-scope.sh`） | 独占写入边界（`ALLOWED_PATHS`） | 独立验收官 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **L22（先行契约 PR）** | `feat/contract-v5-temporal-and-packs` | 主槽编译守卫 | `orchestrator` | `deploy/migrations/0025_*.sql`、`docs/API_CONTRACT.md`、`docs/standards/{A1,A2,A4,A7}-*.md`、`axpoint-core/crates/axpoint-domain/src/{enums.rs,analytics.rs,flow.rs,ops.rs,ports.rs,view.rs,sim/mod.rs,sim/replay.rs}`、`axpoint-parser/schemas.py`、`xbluenode-web/src/lib/api/enums.ts`、`scripts/check-write-scope.sh` | GitHub Actions 全绿 |
| **L23 并行轨 #1（Step 36）** | `wt-step36-asof-and-replay`<br/>`feat/step36-asof-and-panel-replay` | `WT_SLOT=1`<br/>`xbluenode_wt1` (`:19995`) | `squad-analytics-guard+squad-qa` | `axpoint-core/crates/axpoint-analytics/src/`、`axpoint-core/crates/axpoint-db/src/analytics_repo.rs`、`axpoint-core/crates/axpoint-server/src/routes/analytics.rs`、`axpoint-core/crates/axpoint-server/tests/step36_*.rs`、`scripts/gate/step36.sh` | `Step 36 Verifier & RedTeam Subagent` |
| **L23 并行轨 #2（Step 37）** | `wt-step37-sidecar-scoring`<br/>`feat/step37-tabular-scoring-and-feed` | `WT_SLOT=2`<br/>`xbluenode_wt2` (`:29995`) | `squad-data+squad-qa` | `axpoint-parser/{pyproject.toml,main.py,scoring/,connectors/,packs/,tests/}`、`scripts/gate/step37.sh` | `Step 37 Verifier & RedTeam Subagent` |
| **L23 并行轨 #3（Step 38）** | `wt-step38-packs-and-flow`<br/>`feat/step38-pack-governance-and-ops` | `WT_SLOT=3`<br/>`xbluenode_wt3` (`:39995`) | `squad-domain-agent+squad-qa` | `axpoint-core/crates/axpoint-flow/src/`、`axpoint-core/crates/axpoint-db/src/{sim_repo.rs,ops_repo/}`、`axpoint-core/crates/axpoint-server/src/{sidecar.rs,ops/,routes/axops.rs,routes/axsim.rs}`、`axpoint-core/crates/axpoint-server/tests/step38_*.rs`、`scripts/gate/step38.sh` | `Step 38 Verifier & RedTeam Subagent` |
| **L23 并行轨 #4（Step 39）** | `wt-step39-temporal-view-ui`<br/>`feat/step39-high-density-view-and-ops` | `WT_SLOT=4`<br/>`xbluenode_wt4` (`:49995`) | `squad-web+squad-qa` | `xbluenode-web/src/{i18n/,lib/api/axops.ts,lib/api/axsim.ts,lib/api/analytics.ts,lib/api/xblueview.ts,pages/XBlueViewPage.tsx,pages/AxSimPage.tsx,components/xblueview/,components/axops/,components/axsim/}`、`xbluenode-web/e2e/step39-*.spec.ts`、`scripts/gate/step39.sh` | `Step 39 Verifier & RedTeam Subagent` |
| **L24（总装终验）** | `wt-step40-equity-pack-e2e`<br/>`feat/step40-equity-pack-and-acceptance` | 主门禁槽 `xbluenode` (`:9995`) | `squad-data+squad-domain-agent+squad-qa` + `orchestrator` | `templates/packs/cn_equity_research/`、`scripts/seed/showcase/cn_equity_research.sh`、`xbluenode-web/e2e/v5-temporal-and-packs.spec.ts`、`scripts/gate/{step40.sh,all.sh}` | `Step 40 Verifier & RedTeam` + 实机浏览器验收 |

> **写入锁精确预检**：L22 契约 PR 中，`orchestrator` 须同步扩充 `scripts/check-write-scope.sh`：① 将 `step(2[5689]|3[1-5])_[a-z0-9_]+\.rs` 更新为 `step(2[5689]|3[1-9]|40)_[a-z0-9_]+\.rs`；② 将 `axpoint-core/crates/axpoint-server/src/sidecar.rs` 纳入 `squad-domain-agent` 允许列表（或在 L22 契约 PR 中完成 `SidecarPort` HTTP 适配骨架），确保 `bash scripts/check-write-scope.sh --self-test` 100% 通过。

---

## 4. 新增能力与数据源追踪映射（`C99`～`C104`、`D27`）

| 编号 | 所属域 | 能力 / 数据源项 | 负责 Step | 目标门禁断言（`stepNN.sh`） |
| :--- | :--- | :--- | :--- | :--- |
| `C99` | C / E | `AxAnalytics` 安全 `ASOF JOIN` 时点防泄漏关联守卫与 `AxSim` 受约束面板分槽全起跑日并行回放（`PANEL_REPLAY`） | 36 / 38 | `step36` `"asof-join-guarded"`、`"panel-replay-all-origins"`、`"replay-retention-and-halt"` |
| `C100` | C / D | 声明式横截面双栏规则评分卡、状态切换边界裕度分类器与强制 `Embargo` 隔离带防泄漏树排序引擎（`PROPOSED` 草稿隔离） | 37 | `step37` `"scorecard-breakdown-exact"`、`"embargo-zero-leakage"`、`"score-model-proposed-isolated"` |
| `C101` | B / G | `AxOps` 租户级扩展包运行时启停治理（默认未启用、停用保数据冻结、AES-GCM 凭证绑定与审计）及 `TABULAR_SCORE` / `PANEL_REPLAY` 编排算子 | 38 | `step38` `"pack-default-disabled"`、`"pack-suspend-preserves-lake"`、`"flow-tabular-and-replay-ok"` |
| `C102` | F 可视 | `xBlueView` 四值区间均线打点图（`RANGE_CANDLESTICK`）、多基准状态阴影水下回撤图（`TRAJECTORY_DRAWDOWN`）与多页签沉浸运行态 | 39 | `step39` `"candlestick-and-drawdown-render"`、`"view-tabs-immersive-ok"` |
| `C103` | F 可视 | `TableWidget` 声明式行内展开归因体检抽屉（`row_inspector`：合成算式条 + 双栏正负贡献胶囊 + 关联实体时序子图 + 动作触发） | 39 | `step39` `"table-row-inspector-expand"`、`"inspector-action-loop"` |
| `C104` | 全栈 | 预置可选多因子研究与复盘扩展包（`cn_equity_research`：默认静默、按需装载达 `L4_CERTIFIED`、三重基准对照与零幻觉盘后简评）及 104 项能力总门禁 | 40 | `step40` `"equity-pack-opt-in-l4"`、`"equity-triple-benchmark-and-grounded-brief"`、`"traceability-104-ok"` |
| `D27` | 扩展源 | 受控扩展包数据源 `EXTENSION_FEED`（未启用租户物理阻断；支持公开免费行情季报源与加密令牌历史源无缝切换） | 37 / 40 | `step37` `"extension-feed-disabled-403"`；`step40` `"extension-feed-pit-sync-ok"` |

---

## 5. 标准 Subagent 并行派发规程与红队审查清单

### 5.1 `Author Subagent` 强约束指令
1. **领域中立铁律**：在 `templates/packs/cn_equity_research/` 与 `axpoint-parser/packs/cn_equity_research/` 之外的**任何平台代码与测试**中，严禁出现股票、涨跌停、申万行业等垂直业务术语。
2. **命名与文案铁律**：100% 遵守平台自主命名词表（`naming-guard.sh` 零告警）；全部前端控件遵循 2～4 汉字 / 1～2 英文词精炼动词或名词规范（`web-guard.py` 零告警），严禁出现 `本体` 或 `Ontology`。
3. **跨栈零绕过铁律**：Rust 零 `unsafe` / `#[allow]` / `unwrap` / `expect` / `as` / `[]` / `let _ =`；Python `mypy --strict` + `ruff` + 白名单参数化 SQL；TypeScript `strict: true` 零 `any` / 零原生 `<select>`。

### 5.2 `Verifier & RedTeam Subagent` 独立验收清单
1. **默认零暴露红队测试**：在新租户未开启 `ax_pack_states.enabled` 时，验证不会触发任何外部采集、无法通过 `EXTENSION_FEED` 绕过拉数（返回 `403 PACK_DISABLED`），且工作台不出现未装载模板对象；
2. **时序防未来函数红队测试**：篡改测试面板未来 $t+1 \dots t+60$ 步收益与特征为极端异常值，重跑历史截面 $t_0$ 的 `ASOF` 查询、`TABULAR_SCORE` 推理与 `PANEL_REPLAY` 当期决策，断言 $t_0$ 输出比特级完全一致；
3. **跨租户 RLS 与凭证保密核验**：使用 `other` 租户令牌访问 `ax_pack_states`、`an_score_models`、`ax_sim_replays` 返回 `0` 行或 `404`，且接口响应绝不回显明文凭证；
4. **全量门禁回归**：依次执行 `step36.sh`～`step40.sh` 与 `all.sh`，确认 `Step 00～40` 全绿通过。

# 05 · Step 51：Phase 7 六域科学建模与决策工作台前端装配

本步将 Step 47～50 落地的逆向求解、因果发现与根因、概率实体对齐、标准模式互操作、时序图/H3 空间分析、共形层级预测与高保真文档解析装配至 `xbluenode-web` 六大业务工作域，严格遵守 React 19 + TypeScript `strict: true`、零 `any`、零原生 `<select>`（统一使用 `primitives.tsx`）、黑白灰 + 科技蓝 `#2563eb` 双主题、中英双语 `tx()` 及平实工程建模术语（`web-guard.py` 零告警，界面严禁出现玄学或晦涩学术黑话）。

总览索引与工程约束见 [00-V7-MASTER-INDEX.md](../00-V7-MASTER-INDEX.md)、[04-STEP50](./04-STEP50-RUST-QMC-H3-DATALOG-AND-PRESCRIPTIVE-CORE.md)、[IRON_RULES.md](../../../IRON_RULES.md) 与 [A1-CONVENTIONS-ENUMS-ROUTES.md](../../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md)。

---

## 51.0 目标、前置与契约

- **目标**：
  1. **`AxSim`（逆向方案求解与敏感性分析台）**：
     - 新增**自动寻优抽屉**（`OptimizeSolverDrawer.tsx`）：选择目标指标（最大化/最小化）、可调动作变量范围、绑定红线约束与求解策略（组合排程 / 路径调度 / 线性规划 / 非线性控制），展示求解状态、目标值、前向复核徽标与候选动作清单，支持一键转为推演方案并衔接既有三阶段部分合并；
     - 新增**敏感性龙卷风图面板**（`SensitivityTornadoPanel.tsx`）：基于 ECharts 水平双向条形图展示 Sobol 一阶/总敏感性排名 Top-10 因果边，以及 QMC 与传统抽样的 `P10 / P50 / P90` 收敛带对比；
     - 新增**物理仿真模型页签**（`FmuCoSimPanel.tsx`）：管理已上传 `.fmu` 模型输入输出映射，并支持在已启用的行业扩展包内一键运行电网潮流或离散排队对照。
  2. **`AxSim` & `AxFlow`（因果发现提案与根因定位抽屉）**：
     - 新增**时序关联发现弹窗**（`CausalDiscoveryModal.tsx`）：选择湖表指标与最大滞后步数，可视化候选滞后关系边（滞后步数、强度、显著性），支持勾选一键导入模型草稿；
     - 新增**异常根因瀑布抽屉**（`CausalRcaDrawer.tsx`）：在告警详情或沙盘中一键触发反事实根因定位，以正负贡献瀑布条展示各上游节点对异常的归因占比，并支持查看影响图期望效用推荐动作；
     - 在 `AxFlow` 节点配置侧栏注册 5 类新算子配置表单（`方案寻优`、`根因定位`、`实体对齐`、`时序预测`、`物理仿真`）。
  3. **`xBlueStudio`（概率实体对齐台与标准导入导出）**：
     - 新增**实体对齐审核抽屉**（`EntityResolutionDrawer.tsx`）：配置阻塞键与字段匹配规则运行 Splink 任务，按匹配概率降序展示候选对、逐字段匹配加减分条，支持单条或批量执行「合并 / 桥接 / 忽略」；
     - 新增**标准模式导入导出弹窗**（`StandardSchemaModal.tsx`）：支持导出 `YAML / OWL / SHACL / JSON Schema`，或上传标准文件生成带差异预览的 `PROPOSED` 草稿；
     - 新增**递归规则试算面板**（`RecursiveRulePanel.tsx`）：试跑 Datalog 递归穿透查询（如穿透持股与循环担保链路）并高亮命中节点。
  4. **`xBlueGraph` & `AnalyticsStudio`（时序图窗、科学图算法与 H3 热力图）**：
     - 在图算法面板扩充 `多层社区`、`时序模式`、`最大流瓶颈`、`超图中心性`、`层次分块` 与 `加权介数` 选项，并展示实际命中后端徽标（`内存 / 湖仓下推 / CSR / 科学计算`）；
     - 新增**时间窗滑块控件**（`TemporalWindowSlider.tsx`）：拖拽起止区间或滚动步长调用 Raphtory 视图实时刷新图谱与时序 Motif 计数；
     - 在 `MapLibre` 地图组件增加**六边形热力图层**开关（消费 `/api/xblue/geo/h3-rollup` `GeoJSON`）。
  5. **`AnalyticsStudio` & `xBlueView`（共形置信区间与层级预测视图）**：
     - 升级 `LineChartWidget` 支持渲染上下共形预测区间阴影带（`pred_lower / pred_upper`）及实测覆盖率徽标；
     - 新增**时序预测配置与层级钻取面板**（`ForecastPanel.tsx`）：支持选择预测模型、层级一致协调策略并展示父子节点加总严格对齐校验条。
  6. **`AxHub`（高保真文档解析策略选择）**：
     - 在知识库文档上传与解析配置增加解析模式下拉（`自动分流 / 高速文本 / 深度版面公式 / 标准解析`，使用 `primitives.tsx` 选择器），并在文档详情展示 `engine_used` 与公式/表格还原预览。
- **前置**：L28 契约 PR（含 `xbluenode-web/src/lib/api/*.ts` 类型定义）与 Step 47～50 后端就绪。
- **覆盖能力项**：
  - `C119`：`step51` `"v7-workbench-six-panels-ok"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-web` | 修改 / 新建 | `xbluenode-web/src/components/axsim/{OptimizeSolverDrawer.tsx,SensitivityTornadoPanel.tsx,CausalDiscoveryModal.tsx,CausalRcaDrawer.tsx,FmuCoSimPanel.tsx}`、`xbluenode-web/src/pages/AxSimPage.tsx` | 逆向优化、龙卷风敏感性、因果发现/根因与 FMU 仿真面板 |
| `squad-web` | 修改 / 新建 | `xbluenode-web/src/components/xbluestudio/{EntityResolutionDrawer.tsx,StandardSchemaModal.tsx,RecursiveRulePanel.tsx}`、`xbluenode-web/src/components/analytics/{TemporalWindowSlider.tsx,ForecastPanel.tsx}`、`xbluenode-web/src/components/xblueview/`、`xbluenode-web/src/components/axflow/`、`xbluenode-web/src/components/axhub/`、`xbluenode-web/src/i18n/` | 实体对齐审核、标准模式互操作、递归穿透、时间窗图谱、H3 热力、共形预测与解析策略 UI 及完整中英双语词条 |
| `squad-qa` | 新建 | `xbluenode-web/e2e/step51-scientific-workbench.spec.ts`、`scripts/gate/step51.sh` | 六域科学工作台交互装配 E2E 与静态守卫验收 |

---

## 51.1 可执行门禁（`scripts/gate/step51.sh`）

```bash
#!/usr/bin/env bash
# Step 51 Gate：Phase 7 六域科学工作台前端构建、web-guard 零告警与组件交互验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/web-guard.py"
(cd "$ROOT/xbluenode-web" && npm run build && npx playwright test e2e/step51-scientific-workbench.spec.ts)

echo "v7-workbench-six-panels-ok"
gate_pass step51
```

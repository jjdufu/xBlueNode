# 05 · Step 45：Phase 6 七域工作台交互升级与看板增量对话侧栏

本步将 Step 41～44 落地的后端内核能力以统一的高密度工业级交互体验装配至 `xbluenode-web` 七大工作台模块，严守 React 19 + TypeScript `strict: true`、零 `any`、`primitives.tsx` 统一原语（零原生 `<select>`）、中英双语 `tx()` 单语纯净度与平实工程建模术语（`web-guard.py` 零告警）。

总览索引与工程约束见 [00-V6-MASTER-INDEX.md](../00-V6-MASTER-INDEX.md)、[04-STEP44](./04-STEP44-APP-PACK-EXPORT-CAPABILITY-REGISTRY-SDK-AND-MCP-OAUTH.md)、[IRON_RULES.md](../../../../IRON_RULES.md) 与 [A1-CONVENTIONS-ENUMS-ROUTES.md](../../../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md)。

---

## 45.0 目标、前置与契约

- **目标**：
  1. **`xBlueStudio`（建模与验证升级）**：
     - 在对象类型检视器新增**状态机页签**（`StateMachineEditor.tsx`：配置状态属性、初始态、推演保护锁定态与动作转移表）及映射字段级**权威等级徽标**（`AuthorityRankBadge.tsx` + `FEDERATED_LIVE` 外部直查模式开关）；
     - 在顶栏发布工作流集成**影响检查抽屉**（`ImpactScanDrawer.tsx`：分级展示受影响的指标、保存查询、`Data API`、流程、看板与智能体）与**消融体检抽屉**（`AblationReportDrawer.tsx`：一键触发副本消融，可视化 `报对 / 误报 / 漏报 / 弃权` 四格矩阵与双跑一致性哈希）；
     - 新增**客户端 SDK 弹窗**（`SdkDownloadModal.tsx`：一键预览/下载当前子图的 TypeScript 与 Python 强类型客户端代码）；
     - 在数据入湖向导集成**宽表拆分预检面板**（`WideTableDecomposeModal.tsx`：展示主键、重复组子表与实体外键拆分方案）。
  2. **`AnalyticsStudio`（表图一体工作台升级）**：
     - 在 `AxQL` 查询台支持 `FROM VIEW(...)` 参数化视图快捷插入、`FEDERATED_LIVE` 外部直查状态提示徽标（`FederatedFacetBadge.tsx`），以及 `SELECT GRAPH` 结果集的**「表格 / 拓扑双视图」**无损切换（`AxqlGraphSurface.tsx`，复用 `@antv/g6` v5 渲染命中子图节点与多分支关系边）；
     - 在图算法面板补齐 `Louvain 社区`、`介数中心性` 与 `K-Core 核数` 算法选择及参数配置。
  3. **`AxGuard`（关系边级动态治理）**：
     - 在行级视野策略编辑器与列级脱敏策略编辑器扩充 `EDGE_TYPE`（关系类型）目标选择器，支持按边实时指标与属性配置状态驱动可见性条件与按角色动态豁免。
  4. **`AxSim`（时间旅行与勾选式部分合并）**：
     - 在新建沙盘弹窗增加**历史时点选择器**（`AsOfPicker.tsx`：支持精确按 `as_of` 时间戳还原历史图快照建沙盘）；
     - 在沙盘工作台顶部增加**模型基线漂移提示条**（`SchemaDriftBanner.tsx`：当 `schema_drifted === true` 时醒目提示生产模型已更新）；
     - 将场景采纳决策升级为**三阶段部分合并弹窗**（`PartialMergeModal.tsx`：展示技术基线差异、高亮拦截处于锁定态的语义冲突节点，并支持按节点与指标勾选部分写回）。
  5. **`xBlueView`（对话式增量改看板侧栏）**：
     - 在驾驶舱编辑态右侧新增可折叠**增量改稿侧栏**（`ViewCopilotDrawer.tsx`）：自动感知当前选中组件焦点，支持一句话增删改单个图表或重排布局、展示变更前后组件差异，并提供历史快照列表一键回退。
  6. **`AxAgent` & `AxFlow`（重排槽位、MCP OAuth 与动作同步重试）**：
     - 在模型路由偏好面板扩充 `RERANK`（检索重排）用途绑定槽位；在 MCP 接入弹窗展示 OAuth 2.0 PKCE 免密连接配置说明；
     - 在动作执行日志表高亮 `EXT_SYNC_FAILED` 状态并提供单行**「重试同步」**按钮（调用 `/api/axflow/actions/{id}/retry-sync`）。
  7. **`AxOps`（应用打包工厂与受控共享货架）**：
     - 新增**打包导出/离线导入弹窗**（`PackExportModal.tsx`：选择子图、脱敏样本开关、导出 `.axpack.zip` 或上传归档包完成连接槽位映射）；
     - 新增**共享能力仓库面板**（`CapabilityRegistryPanel.tsx`：分「本租户共享」与「跨租户精选」双栏浏览、发布、审核、一键克隆应用包或订阅共享智能体/知识库，支持发布方一键下架熔断）。
- **前置**：L25 契约 PR（含 `xbluenode-web/src/lib/api/*.ts` 类型契约）与 Step 41～44 后端分支就绪。
- **覆盖能力项**：
  - `C111`：`step45` `"view-copilot-incremental-patch"`
  - `C112`：`step45` 七域组件静态守卫与交互装配验证

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-web` | 修改 / 新建 | `xbluenode-web/src/pages/xblue/{StateMachineEditor,AuthorityRankBadge,ImpactScanDrawer,AblationReportDrawer,SdkDownloadModal}.tsx`、`xbluenode-web/src/pages/axhub/WideTableDecomposeModal.tsx` | 建模台状态机、权威等级、影响扫描、副本消融四格抽屉、强类型 SDK 下载与宽表拆分向导 |
| `squad-web` | 修改 / 新建 | `xbluenode-web/src/pages/analytics/{FederatedFacetBadge,AxqlGraphSurface}.tsx`、`xbluenode-web/src/pages/axguard/` | `AxQL` 外部直查徽标、`SELECT GRAPH` 拓扑/表格切换、新图算法选项与 `EDGE_TYPE` 行列策略编辑 |
| `squad-web` | 修改 / 新建 | `xbluenode-web/src/pages/axsim/{AsOfPicker,SchemaDriftBanner,PartialMergeModal}.tsx`、`xbluenode-web/src/pages/xblueview/ViewCopilotDrawer.tsx` | `as_of` 时间旅行建沙盘、模型漂移提示、勾选式部分合并与看板增量对话改稿侧栏 |
| `squad-web` | 修改 / 新建 | `xbluenode-web/src/pages/axops/{PackExportModal,CapabilityRegistryPanel}.tsx`、`xbluenode-web/src/pages/{axagent,axflow}/`、`xbluenode-web/src/i18n/` | `.axpack.zip` 打包导入向导、两级共享仓库货架、`RERANK` 路由绑定、外部同步重试与中英双语词条 |
| `squad-qa` | 新建 | `xbluenode-web/e2e/step45-v6-workbench.spec.ts`、`scripts/gate/step45.sh` | 七域新界面渲染、单语纯净度、零控制台报错与看板增量对话改稿回退 E2E 验证 |

---

## 45.1 交互与前端静态红线核查表

1. **原语统一**：所有下拉、抽屉、弹窗、徽标与分段切换器 100% 复用 `xbluenode-web/src/components/ui/primitives.tsx`，严禁手写原生 `<select>` 或裸浏览器 `window.prompt / alert`。
2. **微文案与术语纯净度**：按钮与页签标题控制在 2～4 个汉字 / 1～2 个英文词（如 `状态机`、`影响检查`、`消融体检`、`下载 SDK`、`部分合并`、`增量改稿`、`打包导出`、`共享货架`）；严禁在任何界面文案出现玄学术语或内部枚举代号（如 `FEDERATED_LIVE` 必须经 `tx()` 映射为 `外部直连 / Live Source`）。
3. **无幻觉草稿保护**：`ViewCopilotDrawer.tsx` 提交增量指令后仅更新看板草稿组件并在顶栏显示「回退上一版」快捷入口，绝不绕过人工预览直接发布。

---

## 45.2 可执行门禁（`scripts/gate/step45.sh`）

```bash
#!/usr/bin/env bash
# Step 45 Gate：Phase 6 七域工作台静态守卫、零告警生产构建与增量看板工作台 E2E 验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/web-guard.py"
(cd "$ROOT/xbluenode-web" && npm run build)
(cd "$ROOT/xbluenode-web" && npx playwright test e2e/step45-v6-workbench.spec.ts)

gate_pass step45
```

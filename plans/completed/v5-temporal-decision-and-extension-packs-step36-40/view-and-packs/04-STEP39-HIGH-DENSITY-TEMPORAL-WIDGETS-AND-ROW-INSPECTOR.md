# 04 · Step 39：`xBlueView` 区间蜡烛图、状态回撤图、行内归因体检抽屉与 `AxOps` 扩展包面板

本步在不增加任何行业专用页面的前提下，向 `xbluenode-web` 注入三项**跨行业通用的高密度时序与主从归因交互原语**，并补齐 `AxOps` 扩展包启停管理面板与 `AxSim` 面板回放工作台：
1. **`RANGE_CANDLESTICK`（四值区间与均线打点图）**：统一支撑设备传感包络、电网电压四分位带及金融开高低收蜡烛图，支持多周期均线叠加、历史信号散点锚定与底部量能柱联动缩放；
2. **`TRAJECTORY_DRAWDOWN`（多基准状态阴影与水下回撤双窗图）**：上窗绘制主序列与多条参考基准累计曲线，自动将暂停/预警状态区间渲染为半透明背景色带；下窗同步缩放展示水下回撤深度；
3. **`TableWidget` 声明式行内体检抽屉（`options.row_inspector`）与看板多页签沉浸运行态**：在任意数据表中点开行首箭头即可原地展开「基准合成公式条 + 左右双栏正负归因胶囊与特征贡献条 + 关联实体时序打点子图 + 快捷 `ActionSpec` 按钮」，配合 `?immersive=1` 呈现纯净多页签专业工作台。

总览索引与工程约束见 [00-V5-MASTER-INDEX.md](../00-V5-MASTER-INDEX.md)、[IRON_RULES.md](../../../../IRON_RULES.md) 与 [A1-CONVENTIONS-ENUMS-ROUTES.md](../../../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md)。

---

## 39.0 目标、前置与契约

- **目标**：
  1. 在 `EChartsWidget.tsx` 与 `WidgetRenderer.tsx` 实现 `RANGE_CANDLESTICK` 与 `TRAJECTORY_DRAWDOWN` 完整渲染逻辑（适配亮色/暗色双语义主题及服务端 PDF/PPT 图表快照导出）。
  2. 新建 `RowInspectorDrawer.tsx` 并集成至虚拟滚动 `TableWidget.tsx`，支持展开行动态高度补偿、异步拉取单实体历史序列与一键唤起 `ActionSpec` 执行弹窗。
  3. 扩充 `CanvasConfig.view_tabs`（支持同一工作台下按页签分组切换关联看板组件集）及 `?immersive=1` 顶栏快速页签导航。
  4. 在 `系统设置 → 运维 → 行业模板包` 集成 `ExtensionPacksPanel.tsx`（管理扩展包 `启用` / `停用`、加密凭证选择、`装载` 与 `卸载`），并在 `推演沙盘（/sim）` 增加 `面板回放` 子视图。
- **前置**：L22 先行契约 PR 已合入。
- **覆盖能力项**：
  - `C102`：`step39` `"candlestick-and-drawdown-render"`、`"view-tabs-immersive-ok"`
  - `C103`：`step39` `"table-row-inspector-expand"`、`"inspector-action-loop"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-web` | 修改 | `xbluenode-web/src/i18n/{enums.ts,index.ts}`、`src/lib/api/{axops.ts,axsim.ts,analytics.ts,xblueview.ts}` | 补齐新增枚举双语词条（零代号前缀、零玄学词）与 `zod` 强类型接口客户端 |
| `squad-web` | 修改 / 新建 | `xbluenode-web/src/components/xblueview/widgets/{EChartsWidget.tsx,WidgetRenderer.tsx,TableWidget.tsx,RowInspectorDrawer.tsx}`、`src/pages/XBlueViewPage.tsx` | 实现区间蜡烛图、状态回撤双窗图、表格行内归因体检抽屉与多页签沉浸顶栏 |
| `squad-web` | 新建 / 修改 | `xbluenode-web/src/components/axops/{ExtensionPacksPanel.tsx,TemplateGallery.tsx}`、`src/components/axsim/PanelReplayPanel.tsx`、`src/pages/AxSimPage.tsx` | 实现租户级扩展包运行时启停卡片区与面板分槽回放对比面板 |
| `squad-qa` | 新建 | `xbluenode-web/e2e/step39-temporal-widgets.spec.ts`、`scripts/gate/step39.sh` | 校验 `web-guard.py` 零告警、新组件 Canvas 渲染、行内体检抽屉展开与动作回写闭环 |

---

## 39.1 声明式行内体检抽屉契约（`TableWidget` `options.row_inspector`）

```typescript
export interface RowInspectorFactorGroupSchema {
  readonly group_key: string;
  readonly title_zh: string;
  readonly title_en: string;
}

export interface RowInspectorSeriesBinding {
  readonly sql_template: string;      // 参数化绑定 `:entity_key`，经后端受控参数查询执行
  readonly time_field: string;
  readonly open_field: string;
  readonly high_field: string;
  readonly low_field: string;
  readonly close_field: string;
  readonly volume_field?: string;
  readonly signal_flag_field?: string; // 为 true 的时间点在图上渲染入选锚点标记
}

export interface RowInspectorConfig {
  readonly entity_key_field: string;
  readonly total_score_field: string;
  readonly baseline_field: string;
  readonly breakdown_json_field: string; // 对应 Step 37 生成的双栏正负归因 JSON 列
  readonly risk_badges_field?: string;   // 风险与特征标签数组列
  readonly left_group: RowInspectorFactorGroupSchema;
  readonly right_group: RowInspectorFactorGroupSchema;
  readonly series_binding?: RowInspectorSeriesBinding;
  readonly quick_action?: {
    readonly node_type: string;
    readonly action_name: string;
    readonly button_zh: string;          // 2~4 汉字精炼动词，如 "记入台账"
    readonly button_en: string;          // 1~2 英文词，如 "Log Entry"
  };
}
```

### 交互与设计规范
1. **微文案与原生控件守卫**：所有下拉框一律使用 `src/components/ui/primitives.tsx` 中的 `<Select>`；所有按钮严格遵循 2～4 汉字 / 1～2 英文词规范（`启用`、`停用`、`装载`、`卸载`、`凭证`、`回放`、`晋升`、`记入台账`），无任何教学横幅。
2. **展开态视觉层级**：
   ```text
   ▾ 300750 | 示例实体 | 先进制造 | 159.0 | 中性 ...
   ┌──────────────────────────────────────────────────────────────────────────────────┐
   │ 综合评分 159.0 = 基准 100.0 + 左栏 +34.0 + 右栏 +25.0   [正常] [无重大风险事件] │
   ├────────────────────────────────────────┬─────────────────────────────────────────┤
   │ 左栏指标归因 (+34.0)                   │ 右栏指标归因 (+25.0)                    │
   │ • 净资产回报率        21.4%    [+12.0] │ • 短期强弱指标        38.2      [+10.0] │
   │ • 季度营收同比       +31.8%    [+10.0] │ • 前期回撤幅度        -2.4%     [ +8.0] │
   │ • 行业相对估值分位    28%      [ +8.0] │ • 大单净流入占比      +3.6%     [ +9.0] │
   │ • 资产负债稳健度      41.2%    [ +4.0] │ • 短期波动偏离度      偏高      [ -2.0] │
   ├────────────────────────────────────────┴─────────────────────────────────────────┤
   │ [内嵌 RANGE_CANDLESTICK 子图：近 120 步区间柱 + MA20/MA60 + ★ 历史入选锚点]     │
   │                                                                     [记入台账]   │
   └──────────────────────────────────────────────────────────────────────────────────┘
   ```

---

## 39.2 可执行门禁（`scripts/gate/step39.sh`）

```bash
#!/usr/bin/env bash
# Step 39 Gate：前端严格类型/文案守卫、区间与回撤双图表渲染、行内体检抽屉与沉浸多页签验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/web-guard.py"
(cd "$ROOT/xbluenode-web" && npm test && npm run build)
(cd "$ROOT/xbluenode-web" && npx playwright test e2e/step39-temporal-widgets.spec.ts)

gate_pass step39
```

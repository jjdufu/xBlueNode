# 05 · Step 40：预置可选量化研究包（`cn_equity_research`）、全旅程 E2E 与 Phase 5 总验收

本步完成 Phase 5 的总装收官：将完整的 A 股多因子研究、市场阶段事前熔断、右侧突破跟踪、错期分槽模拟与实盘台账体系封装为**纯配置与扩展脚本驱动的可选扩展包 `cn_equity_research`**（100% 驱动 Step 36～39 构建的水平通用原语，零核心特化破例），预置在仓库内但**默认对所有租户不启用、不加载**；并通过全链路红队与端到端回归测试完成 104 项平台能力总验收。

总览索引与工程约束见 [00-V5-MASTER-INDEX.md](../00-V5-MASTER-INDEX.md)、[IRON_RULES.md](../../../../IRON_RULES.md)、[QUALITY_GATES_AND_VERIFICATION.md](../../../../docs/QUALITY_GATES_AND_VERIFICATION.md) 与 [A7-REQUIREMENTS-TRACEABILITY.md](../../../../docs/standards/A7-REQUIREMENTS-TRACEABILITY.md)。

---

## 40.0 目标、前置与契约

- **目标**：
  1. 交付 Sidecar 扩展数据提供器 `axpoint-parser/packs/cn_equity_research/provider.py`（支持**零成本公开市场行情/季报披露日通道**与**加密 API 令牌高精度历史财务/大单流通道**自动切换，并内置确定性离线合成种子模式 `mode = "OFFLINE_SEED"` 供 CI 门禁零外网毫秒级验证）。
  2. 交付预置扩展模板包 `templates/packs/cn_equity_research/`（`pack_kind = "EXTENSION"`），完整包含 124 申万二级行业图谱、21 行业合格池、6 状态量价两融分类器、200 分制 8+8 双栏评分卡、60 步隔离带排序树（固化主模型与月度滚动 `PROPOSED` 影子模型）、近 20 日右侧放量突破观察、`12格×5日` 滚动模拟预设、实盘台账 `ActionSpec`、三重基准对照、交易日 `19:30` 自动复盘 DAG（含零幻觉简评核验、2 页 PDF 摘要与企业 IM 通知）及 6 页签沉浸式工作台。
  3. 跑通默认静默零暴露核验、`cn_equity_research` 子图 `L4_CERTIFIED` 认证、Playwright 全旅程验收与 `scripts/gate/all.sh`（`Step 00～40` 全绿）。
- **前置**：Step 36、Step 37、Step 38、Step 39 全部合入。
- **覆盖能力与数据源项**：
  - `C104`：`step40` `"equity-pack-opt-in-l4"`、`"equity-triple-benchmark-and-grounded-brief"`、`"traceability-104-ok"`
  - `D27`：`step40` `"extension-feed-pit-sync-ok"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-data` | 新建 | `axpoint-parser/packs/cn_equity_research/{__init__.py,provider.py,offline_seed.py}`、`axpoint-parser/tests/test_cn_equity_pack.py` | 实现双通道增量行情/季报时点/申万行业大单/两融/全收益基准同步器与确定性离线测试种子器 |
| `squad-domain-agent` | 新建 | `templates/packs/cn_equity_research/{README.md,manifest.json,schema.json,mappings.json,metrics.json,rules.json,competency.json,score_models/d60_core.json,replays/weekly_12slot.json,flows/post_market_daily.json,dashboards/workbench.json,agents/post_market_reviewer.json,export_templates/daily_digest_pdf.json}` | 预置完整量化研究扩展包全部声明式资产（含 SHA-256 校验清单） |
| `squad-qa` | 新建 / 修改 | `scripts/seed/showcase/cn_equity_research.sh`、`xbluenode-web/e2e/v5-temporal-and-packs.spec.ts`、`scripts/gate/{step40.sh,all.sh}` | 端到端验证默认未启用静默态、界面启用装载、`L4_CERTIFIED`、三重基准回放、行内 200 分体检与停用冻结 |
| `orchestrator` | 修改 | `docs/standards/A7-REQUIREMENTS-TRACEABILITY.md` | 核对并封板 `C01～C104` 与 `D01～D27` 全量溯源矩阵 |

---

## 40.1 `cn_equity_research` 扩展包核心模型与算法装配细则

### 40.1.1 业务图模型（`schema.json`，支撑 `L4_CERTIFIED` 与跨行业冲击传导）

| 对象类型 (`name`) | 中文名 | 业务域 | 语义分层 | 核心属性、时序指标与动作契约 |
| :--- | :--- | :--- | :--- | :--- |
| `MarketRegimeNode` | 市场全局状态 | `宏观温度域` | `CUBE_ROLLUP` | 属性：`regime_code`（`放量偏强` / `温和回暖` / `放量谨慎` / `弱势放量` / `弱势缩量` / `中性观望`）；指标：`ma20_above_ratio`、`turnover_vs_ma20`、`margin_20d_roc`、`broken_limit_ratio`、`boundary_margin` |
| `IndustrySector` | 二级行业板块 | `行业轮动域` | `STATIC_FACT` | 124 个二级行业节点（标注 `in_core_pool: bool` 锁定 21 个先进制造与硬科技行业）；指标：`ret_1d`、`ret_20d`、`ret_60d`、`large_order_net_yi`、`large_order_ratio`；边 `SUPPLIES_DOWNSTREAM` 支持用 `AxSim` 图传导推演上游原材料/政策冲击 |
| `ListedSecurity` | 证券标的 | `标的筛选域` | `STATIC_FACT` | 属性：`symbol`、`sector_code`、`is_watched`、`risk_flags`（ST/解禁/减持）；指标：`close_price`、`quality_score`、`rank_percentile`、`rsi_12`、`vol_ratio`、`breakout_state`；动作 `toggle_watchlist`（切换自选）、`record_ledger_fill`（录入实盘成交并自动核算税费与摊薄成本） |
| `LedgerTradeEvent` | 交易台账流水 | `持仓核算域` | `EVENT_DYNAMIC` | 属性：`account_name`、`side`（`BUY`/`SELL`）、`trade_date`；指标：`quantity`、`fill_price`、`gross_amount`、`tax_and_fee` |
| `PortfolioAccount` | 账户持仓汇总 | `持仓核算域` | `CUBE_ROLLUP` | 指标：`total_market_value`、`cash_balance`、`unrealized_pnl`、`top1_weight`、`top3_weight` |

### 40.1.2 核心量化流水线参数（100% 由通用算子执行）
1. **时点对齐与合格池过滤**：财务表强制以实际公告披露日 `ASOF JOIN` 日线表；剔除上市未满 60 个交易日、`ST/*ST` 及触发重大解禁减持预警标的，核心筛选限定于 21 个制造业与科技二级行业（单期每行业上限 1 只，12 格连续账本每行业上限 2 只）。
2. **6 状态阶段判定与事前熔断**：每交易日 `19:30` 基于当日指数、全市场成交额相对 20 日均额偏离率、站上 `MA20` 占比、5/20/60 日涨跌幅中位数、炸板率及 `T-1` 两融余额 20 日变化率判定状态；命中 `中性观望` 当晚暂停生成新候选名单，模拟账本仅结清到期槽位、不开新仓。
3. **200 分制双栏评分卡 + 60 步隔离带排序树 + 右侧突破双轨联动**：
   - **左栏（8 项基本面、估值与市值）**：净资产收益率、营收与净利增速、经营现金流质量、毛利率稳定性、行业内相对估值分位、资产负债稳健度、适配市值弹性带；
   - **右栏（8 项技术回撤、筹码与主力大单）**：`RSI(12)` 回调吸筹带（`30～55` 加分、`>70` 追高扣分）、近 1～5 日温和缩量回调、均线斜率、波动率收敛、换手适度性、成本集中度、大单及特大单净流入占比、相对所属行业强弱；
   - **突破观察副表**：从近 20 个交易日曾入选的非当日新入选标的中，筛选量比活跃且未过度透支的右侧启动标的，按 `首日突破 → 连创新高 → 回踩守稳` 展示最多 10 只。
4. **全起跑日 `12 格 × 5 步` 回放与三重基准剥离 Beta**：
   - 默认参数：`slot_count = 12`、`rebalance_interval_steps = 5`、`tenure_steps = 60`、`initial_budget = 300_000`、`unit_quantum = 100`、`group_capacity_limit = 2`、`retain_top_k = 12`、`min_backfill_remaining_steps = 10`；
   - 同屏挂载 **`沪深300全收益指数`、`中证1000指数`、`21目标行业全成分等权指数`** 三条基准曲线，客观剥离市值因子与行业 Beta。
5. **零幻觉盘后简评与双页 PDF 出品**：`post_market_daily.json` 调用受 `verify_or_fallback_summary` 保护的总结算子，逐数字核验行业领涨领跌与入选股相对所属行业表现差值，生成 Markdown 简评与 2 页盘后研究摘要 PDF，若租户已绑定飞书/钉钉/企微连接器则自动推送。

### 40.1.3 6 页签沉浸式工作台（`/view/cn-equity-workbench?immersive=1`）
通过 `CanvasConfig.view_tabs` 组织 6 个高频视图页签：
1. **`个股复盘`**：阶段温度概览卡 + 零幻觉盘后简评 + `突破观察`（含 `row_inspector`）+ `因子筛选`（含 `row_inspector` 展开 200 分双栏体检与打点 K 线）+ `自选跟踪`；
2. **`市场阶段`**：6 状态横幅与边界距离仪表 + 涨跌停/炸板分布条 + 124 二级行业涨跌与大单净流排行表；
3. **`持仓台账`**：分券商账户市值/盈亏/前三大集中度 KPI + 持仓风险扫描条 + 持仓明细（点击展开最新质量分体检）+ `录入成交` 动作表单；
4. **`历史回溯`**：30/60/90 步多周期统计、分市场阶段收益表、前向复核与留出检验卡、全起跑日 `12格×5日` 分位统计与三重基准对比；
5. **`策略模拟`**：`30万` 模拟账本实时槽位占用、到期原位续期率、固化主模型 vs `PROPOSED` 月度自学习影子账本同屏赛马及 `TRAJECTORY_DRAWDOWN` 双窗净值回撤图；
6. **`因子研究`**：全参评池多维检索透视、单因子 RankIC 衰减曲线与 21 行业滚动超额热力图。

---

## 40.2 可执行门禁（`scripts/gate/step40.sh`）

```bash
#!/usr/bin/env bash
# Step 40 Gate：默认静默零暴露、cn_equity_research 按需启用装载、L4 认证、三重基准回放、零幻觉简评与 104 项总溯源验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

bash "$ROOT/scripts/naming-guard.sh"
python3 "$ROOT/scripts/lint-guard.py"
python3 "$ROOT/scripts/web-guard.py"
python3 "$ROOT/scripts/python-guard.py"
python3 "$ROOT/scripts/hallucination-guard.py"
python3 "$ROOT/scripts/docs-and-plans-guard.py"
python3 "$ROOT/scripts/check_routes.py" \
  --routes "$ROOT/axpoint-core/crates/axpoint-server/src/routes" \
  --index "$ROOT/docs/standards/A4-API-CONTRACT-INDEX.md"
bash "$ROOT/scripts/check-write-scope.sh" --self-test

# 1. 验证全新隔离租户下 cn_equity_research 默认 enabled == false 且同步被 403 PACK_DISABLED 拦截
# 2. 切换 enabled = true，运行离线确定性种子装载，验证子图达成 L4_CERTIFIED
# 3. 触发 post_market_daily 流程，验证 200 分归因恒等、三重基准回放结果、简评 100% 通过数字接地核验
# 4. 切换 enabled = false，验证流程挂起但 DuckLake 行情与台账行数 100% 保留
bash "$ROOT/scripts/seed/showcase/cn_equity_research.sh" --verify-lifecycle

# 5. Playwright 端到端旅程验证
(cd "$ROOT/xbluenode-web" && npx playwright test e2e/v5-temporal-and-packs.spec.ts)

# 6. C104：核验 104 项能力与 27 类数据源完整溯源
C_CNT=$(grep -cE '^\| C[0-9]{2,3} ' "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md")
D_CNT=$(grep -cE '^\| D[0-9]{2} ' "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md")
[[ "$C_CNT" -eq 104 && "$D_CNT" -eq 27 ]] || fail "traceability-104-ok" "expected 104 C-items and 27 D-items, got C=$C_CNT D=$D_CNT"
python3 "$ROOT/scripts/check_traceability.py" \
  "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md" \
  "$ROOT/scripts/gate"

gate_pass step40
```

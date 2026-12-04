# A股时点多因子研究与错期分槽模拟（`cn_equity_research`）

`cn_equity_research` 是预置在仓库内的受控可选量化研究扩展包（`pack_kind = "EXTENSION"`），完整驱动时序面板对齐、离散状态边界判定、截面双栏评分卡、隔离带树排序与受约束分槽轨迹回放原语，覆盖 124 个二级行业上下游传导图谱、21 行业先进制造与科技合格池、200 分制双栏体检、`12 格 × 5 步` 错期模拟、三重基准对照及实盘台账闭环。

## 1. 默认静默与按需启用治理

- **未启用零暴露**：在租户显式调用 `PUT /api/axops/packs/cn_equity_research/state`（`{"enabled": true}`）前，扩展包默认处于停用状态（`enabled = false`），不自动装载任何样例静态表（`datasets: []`），不注册定时任务，不发起任何外部请求。
- **双重拦截红线**：未启用状态下尝试装载模板包返回 `422 ACTION_PRECONDITION_FAILED`；尝试测试或同步关联 `EXTENSION_FEED` 连接器返回 `403 PACK_DISABLED`。
- **停用保数据原子冻结**：当租户将扩展包切换回 `enabled = false` 时，系统在同一事务中挂起关联 `AxFlow` 生产与测试部署（`active_flow_count = 0`）并阻断外部同步，但完整保留已入湖历史行情、财务时点表、评分模型与台账图节点。

## 2. 双通道扩展源与确定性离线种子

通过通用连接器 `EXTENSION_FEED`（`pack_id = "cn_equity_research"`）按需同步 6 张核心湖表：

1. `sector_catalog`：124 个二级行业目录、21 个合格池标记、上下游传导编码及 1/20/60 日涨跌与大单净流。
2. `security_universe`：120 只代表性证券标的、上市交易天数、风险警示与解禁减持预警标签及流通市值。
3. `pit_financials`：严格记录报告期（`report_period`）与实际披露公告日（`announce_date > report_period`）的历史财务与行业内估值分位表。
4. `equity_daily_bars`：260 个交易日 × 120 只标的（31,200 行）日线四值、均线斜率、`RSI(12)`、5 日缩量回调比、筹码集中度、主力大单占比、近 20 日突破状态及 60 步前向超额标签。
5. `market_regime_daily`：260 个交易日全市场成交偏离率、站上 `MA20` 占比、多周期中位数涨幅、涨跌停/炸板分布及 `T-1` 两融余额 20 日变化率。
6. `triple_benchmarks_daily`：`CSI300_TR`（沪深300全收益指数）、`CSI1000`（中证1000指数）、`CORE21_EW`（21目标行业全成分等权指数）三条日度基准序列。

连接器支持零成本公开行情季报通道、绑定加密 API 凭证的高精度历史财务/大单流通道，以及供持续集成门禁零外网毫秒级验证的 `mode = "OFFLINE_SEED"` 离线确定性合成模式。

## 3. 核心算法与业务模型装配

- **时点防前视对齐（`ASOF JOIN`）**：`flows/post_market_daily.json` 强制按 `equity_daily_bars.trade_date >= pit_financials.announce_date` 执行时点左连接，杜绝财报重述或未披露期未来数据混入历史截面；同时剔除上市未满 60 日、风险警示及重大解禁减持标的。
- **6 状态市场温度与事前熔断**：`score_models/d60_core.json` 基于量价广度、炸板率与两融变化率判定 `放量偏强`、`温和回暖`、`放量谨慎`、`弱势放量`、`弱势缩量`、`中性观望` 六类离散状态并计算边界裕度 `boundary_margin`；命中 `中性观望`（`NEUTRAL_STANDBY`）时 `allow_new_entries = false`，模拟账本仅结清到期槽位、暂停新开仓。
- **200 分制 8+8 双栏评分卡与 60 步隔离带排序**：基准分 `100` 分，左栏 8 项基本面与估值（对非正估值分位启用 `muted_when_expr` 静默中性处理），右栏 8 项量价回撤、筹码与大单流，细项加总裁剪严格满足 `clip(100 + positive_delta - abs(negative_delta), 0, 200) = total_score`；树排序训练强制 `embargo_steps = 60 >= horizon_steps = 60`，月度滚动重训模型以 `PROPOSED` 草稿态注册，须人工比对晋升方可替换 `CONFIRMED` 主模型。
- **全起跑日 `12 格 × 5 步` 错期回放与三重基准**：`replays/weekly_12slot.json` 按 `300,000` 初始资金、`100` 股离散整手、同行业最多 `2` 格、前 `12` 名原位免摩擦续期、剩余不足 `10` 步跳过补仓规则执行全起跑日队列回放，同屏剥离大盘市值与行业 Beta。
- **业务图模型（`L4_CERTIFIED`）与实盘动作回写**：`schema.json` 定义 `MarketRegimeNode`、`IndustrySector`、`ListedSecurity`、`LedgerTradeEvent`、`PortfolioAccount` 五类已确认对象及上下游传导边，内置 `toggle_watchlist`（切换自选）与 `record_ledger_fill`（录入买卖成交并核算佣金、印花税与摊薄持仓成本）两个受控动作。
- **6 页签沉浸工作台与双页摘要出品**：`dashboards/workbench.json`（`/view/cn-equity-workbench?immersive=1`）提供 `个股复盘`、`市场阶段`、`持仓台账`、`历史回溯`、`策略模拟`、`因子研究` 六大页签，支持行内展开 200 分双栏体检抽屉、参数化 K 线子图与动作回写，并配套 `export_templates/daily_digest_pdf.json` 输出双页盘后研究摘要 PDF。

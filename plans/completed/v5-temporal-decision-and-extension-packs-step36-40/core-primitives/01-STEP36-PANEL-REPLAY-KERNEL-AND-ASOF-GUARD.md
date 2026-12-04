# 01 · Step 36：`AxSim` 面板分槽策略回放内核（`PANEL_REPLAY`）与 `ASOF` 时点语法守卫

本步完成 Phase 5 的先行契约奠基（`0025` 迁移与四端枚举对齐），并在不改动现有 `SimGraph` 空间图拓扑传导内核的前提下，补齐两项跨行业核心基础原语：
1. **`AxAnalytics` 安全 `ASOF JOIN` 时点关联守卫**：在 `DuckDbDialect` AST 校验器中放行向后时点连接（观测时刻 $\ge$ 生效/披露时刻）及横截面分位窗口函数，从语法根源消除低频事件对齐高频序列时的未来函数泄漏；
2. **`AxSim` 第二模态 `PANEL_REPLAY`（通用受约束面板分槽回放内核）**：面向任意长周期多实体时间序列面板，多核并行推演受槽位数、轮换步长、最小分配粒度、分组配额上限、双向闭锁掩码、摩擦损耗、系统暂停状态与原位免摩擦续期约束的资源分配轨迹。

总览索引与工程约束见 [00-V5-MASTER-INDEX.md](../00-V5-MASTER-INDEX.md)、[IRON_RULES.md](../../../../IRON_RULES.md)、[API_CONTRACT.md](../../../../docs/API_CONTRACT.md)、[A1-CONVENTIONS-ENUMS-ROUTES.md](../../../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md) 与 [A2-DATABASE-MIGRATIONS-INDEX.md](../../../../docs/standards/A2-DATABASE-MIGRATIONS-INDEX.md)。

---

## 36.0 目标、前置与契约

- **目标**：
  1. 合入幂等数据库迁移 `deploy/migrations/0025_pack_states_replay_and_scoring.sql`，创建 `ax_pack_states`、`an_score_models`、`ax_sim_replays` 三张带强制租户 RLS 的通用表，并完成四端公共枚举同步。
  2. 在 `axpoint-domain::sim::replay` 实现零外部依赖、遵守严苛 Clippy 红线（零 `unsafe`、零 `[]` 切片索引、零 `as` 转换）的确定性分槽状态机，支持单一起跑点（`SINGLE_ORIGIN`）与全历史起跑点队列统计（`ALL_ORIGINS`）。
  3. 在 `axpoint-analytics::sql_guard` 安全放行 `ASOF JOIN`（拦截未来方向不等式 `left.ts < right.ts`）与横截面统计窗口函数，并提供从租户 `DuckLake` 高效提取回放面板并经 `Rayon` 多核并行求解（1,500 起跑点 $\times$ 1,600 时间步 `< 150ms`）的服务实现。
- **前置**：Phase 4（`Step 35`）已归档合入 `main`。
- **覆盖能力项**：
  - `C99`：`step36` `"asof-join-guarded"`、`"panel-replay-all-origins"`、`"replay-retention-and-halt"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `orchestrator` | 新建 / 修改 | `deploy/migrations/0025_pack_states_replay_and_scoring.sql`、`docs/standards/{A1,A2,A4,A7}-*.md`、`docs/API_CONTRACT.md`、`scripts/check-write-scope.sh` | 落盘 `0025` 迁移、同步四端枚举与路由契约、扩充分队测试路径白名单 |
| `orchestrator` | 新建 / 修改 | `axpoint-core/crates/axpoint-domain/src/{enums.rs,analytics.rs,flow.rs,ops.rs,ports.rs,view.rs,sim/mod.rs,sim/replay.rs}`、`axpoint-parser/schemas.py`、`xbluenode-web/src/lib/api/enums.ts` | 定义 Phase 5 全部领域 DTO、端口 Trait 与纯内存 `sim::replay` 确定性回放内核及单测 |
| `squad-analytics-guard` | 修改 / 新建 | `axpoint-core/crates/axpoint-analytics/src/{lib.rs,sql_guard.rs,replay_exec.rs}`、`axpoint-core/crates/axpoint-server/tests/step36_asof_and_replay.rs` | 放行并守卫 `ASOF JOIN`，实现 `DuckLake` Arrow 面板流式提取与 `Rayon` 全起跑日并行回放执行器 |
| `squad-qa` | 新建 | `scripts/gate/step36.sh` | 验证 `ASOF` 正反向守卫、分槽粒度/闭锁顺延/原位续期/观望降仓数学精度及跨租户 RLS 隔离 |

---

## 36.1 数据库迁移 DDL（`0025_pack_states_replay_and_scoring.sql`）

```sql
-- 0025_pack_states_replay_and_scoring.sql：租户扩展包运行态、防泄漏评分模型注册表、面板分槽回放表与枚举扩展

-- 1. 扩充既有表的枚举 CHECK 约束（幂等重建）
ALTER TABLE ds_connections DROP CONSTRAINT IF EXISTS ds_connections_connector_type_check;
ALTER TABLE ds_connections ADD CONSTRAINT ds_connections_connector_type_check CHECK (
    connector_type IN (
        'FILE_UPLOAD','S3','SFTP',
        'POSTGRES','MYSQL','MSSQL','ORACLE','SQLITE','CLICKHOUSE',
        'DAMENG','KINGBASE','OPENGAUSS','OCEANBASE','TIDB','DORIS','STARROCKS','HIVE',
        'MONGODB','REDIS','ELASTICSEARCH','CASSANDRA','HBASE','NEO4J',
        'INFLUXDB','TDENGINE','IOTDB',
        'KAFKA','MQTT','PULSAR',
        'REST_API','GRAPHQL','WEBHOOK','EXTENSION_FEED'
    )
);

ALTER TABLE xv_widgets DROP CONSTRAINT IF EXISTS xv_widgets_widget_kind_check;
ALTER TABLE xv_widgets ADD CONSTRAINT xv_widgets_widget_kind_check CHECK (
    widget_kind IN (
        'KPI_CARD','TABLE','PIVOT_TABLE','LINE_CHART','BAR_CHART','PIE_CHART',
        'SCATTER','SANKEY','HEATMAP','GAUGE','RADAR','GRAPH_TOPOLOGY',
        'MAP','FLOOR_PLAN','SCENE_3D','ALERT_LIST','SIM_COMPARE',
        'ACTION_BUTTON','ACTION_FORM','MARKDOWN_NOTE',
        'RANGE_CANDLESTICK','TRAJECTORY_DRAWDOWN'
    )
);

ALTER TABLE xv_charts DROP CONSTRAINT IF EXISTS xv_charts_chart_kind_check;
ALTER TABLE xv_charts ADD CONSTRAINT xv_charts_chart_kind_check CHECK (
    chart_kind IN (
        'KPI_CARD','TABLE','PIVOT_TABLE','LINE_CHART','BAR_CHART','PIE_CHART',
        'SCATTER','SANKEY','HEATMAP','GAUGE','RADAR','GRAPH_TOPOLOGY',
        'MAP','RANGE_CANDLESTICK','TRAJECTORY_DRAWDOWN'
    )
);

ALTER TABLE sec_audit_logs DROP CONSTRAINT IF EXISTS sec_audit_logs_action_check;
ALTER TABLE sec_audit_logs ADD CONSTRAINT sec_audit_logs_action_check CHECK (
    action IN (
        'LOGIN','LOGOUT','TOKEN_ISSUE','TOKEN_REVOKE','QUERY_SQL','ASK_DATA','RAG_ASK',
        'DATA_SYNC','FILE_UPLOAD','SCHEMA_PUBLISH','FLOW_RUN','APPROVAL_DECIDE',
        'MCP_CALL','AGENT_CHAT','SIM_APPLY','EXPORT_FILE','SHARE_CREATE','SHARE_ACCESS',
        'POLICY_CHANGE','BACKUP_RUN','TEMPLATE_INSTALL','BUILDER_MCP_MUTATE',
        'TRIAL_TEMPLATE_CLONE','STUDIO_SNAPSHOT_RESTORE','IM_ACCOUNT_BIND',
        'CHART_PUBLISH','OBJECT_ACTION_INVOKE','TRIAL_TICK_CERTIFY','HARNESS_VERIFY_RUN',
        'PACK_STATE_CHANGE','SCORE_MODEL_PROMOTE','SIM_REPLAY_RUN'
    )
);

-- 2. 租户级扩展包运行时启停与加密凭证绑定表
CREATE TABLE IF NOT EXISTS ax_pack_states (
    tenant_id     TEXT NOT NULL REFERENCES sec_tenants(tenant_id) ON DELETE CASCADE,
    pack_id       TEXT NOT NULL CHECK (pack_id ~ '^[a-z][a-z0-9_]{1,62}$'),
    enabled       BOOLEAN NOT NULL DEFAULT FALSE,
    credential_id UUID REFERENCES ds_credentials(id) ON DELETE SET NULL,
    config_json   JSONB NOT NULL DEFAULT '{}'::jsonb,
    updated_by    UUID,
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, pack_id)
);

-- 3. 时序截面评分与防泄漏排序模型注册表
CREATE TABLE IF NOT EXISTS an_score_models (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id        TEXT NOT NULL,
    model_key        TEXT NOT NULL CHECK (model_key ~ '^[a-z][a-z0-9_]{1,62}$'),
    display_name     TEXT NOT NULL,
    maturity         TEXT NOT NULL DEFAULT 'PROPOSED'
                     CHECK (maturity IN ('PROPOSED', 'CONFIRMED')),
    horizon_steps    INT NOT NULL CHECK (horizon_steps >= 1),
    embargo_steps    INT NOT NULL CHECK (embargo_steps >= horizon_steps),
    spec_json        JSONB NOT NULL,
    metrics_json     JSONB NOT NULL DEFAULT '{}'::jsonb,
    artifact_relpath TEXT NOT NULL DEFAULT '',
    created_by       UUID,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    promoted_at      TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS idx_an_score_models_lookup
    ON an_score_models (tenant_id, model_key, created_at DESC);
CREATE UNIQUE INDEX IF NOT EXISTS uq_an_score_models_confirmed
    ON an_score_models (tenant_id, model_key) WHERE maturity = 'CONFIRMED';

-- 4. 面板分槽策略回放运行记录表
CREATE TABLE IF NOT EXISTS ax_sim_replays (
    id                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id         TEXT NOT NULL,
    subgraph_slug     TEXT NOT NULL DEFAULT 'main',
    name              TEXT NOT NULL,
    spec_json         JSONB NOT NULL,
    status            TEXT NOT NULL DEFAULT 'PENDING'
                      CHECK (status IN ('PENDING', 'RUNNING', 'SUCCEEDED', 'FAILED')),
    summary_json      JSONB NOT NULL DEFAULT '{}'::jsonb,
    series_lake_table TEXT NOT NULL DEFAULT '',
    error_message     TEXT,
    created_by        UUID,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at       TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS idx_ax_sim_replays_tenant
    ON ax_sim_replays (tenant_id, created_at DESC);

SELECT ax_enable_tenant_rls(t) FROM unnest(ARRAY[
    'ax_pack_states', 'an_score_models', 'ax_sim_replays'
]::regclass[]) AS t;
```

---

## 36.2 纯领域分槽回放内核（`axpoint-domain::sim::replay`）

### 36.2.1 核心状态机规则（100% 领域无关）
1. **分批渐进建槽（Staggered Ramp-Up）**：共设 `slot_count = K` 个独立编号槽位（`0..K`）。在起跑第 `0` 步决策后，于第 `1` 步进入时点仅激活第 `0` 号槽位（预算上限为当前可用池除以剩余未激活空槽数）；此后每满 `rebalance_interval_steps = Δ` 个有效时间步依次轮值下一个槽位编号 `(cycle_idx % K)`。
2. **满期轮值与原位免摩擦续期（In-Band Retention）**：当第 `s` 号槽位再次轮值时（恰好满 `K * Δ` 步持有期）：
   - 若前一时间步末处于活跃筛选状态（`!halt_regimes.contains(&regime_code)`），且当前所持实体仍位列当期候选榜前 `retain_top_k` 名，且所属 `group_key` 当前占用槽数未超 `group_capacity_limit`，则该槽位**原位续期**进入下一轮（`retained_count += 1`，不触发退出/进入摩擦费与冲击滑点）；
   - 否则标记该槽位待退出，于下一时间步进入价（扣除 `exit_fee_bps`、`slippage_bps` 与 `min_fixed_cost`）结算回流至预算池；若当日触发 `exit_blocked == true`，则顺延至首个 `exit_blocked == false` 的时间步结清。
3. **顺延补位与离散粒度约束**：槽位结清或首次激活后，按前一时间步候选列表 `rank_score` 降序依次扫描：自动跳过已在其他槽位持有、`group_key` 已达 `group_capacity_limit`、当步 `entry_blocked == true` 或可用单槽预算不足 `1 * unit_quantum`（含进入摩擦费）的候选实体，按 `floor(slot_budget / (effective_entry_price * unit_quantum)) * unit_quantum` 离散分配。
4. **系统观望熔断与空槽回补防抖**：若轮值步命中 `halt_regimes`，仅按规则结清到期槽位回流现金池，**暂停新增分配**；待后续恢复非暂停状态后的首个固定轮值步，除处理当期编号外，对历史空缺槽位一并补齐（但若某空缺槽位距离其自身下一次固定轮值不足 `min_backfill_remaining_steps` 步，则跳过本次短周期回补以防高频摩擦）。
5. **全起跑点遍历（`ALL_ORIGINS`）**：对面板时间轴上所有满足剩余长度 $\ge \text{tenure\_steps}$ 的时间步各自独立运行完整状态机，输出净值倍数均值、中位数、`P10`、`P90`、复合年化率、最大回撤中位数、90 分位最长未创新高步数、年化换手笔数与原位续期率。

### 36.2.2 `sql_guard.rs` `ASOF JOIN` 安全守卫规则
1. 当 `TableWithJoins` 中出现 `JoinOperator::AsOf { match_condition, constraint }` 时：
   - 校验左右两侧关系表均属于当前租户合法 `TenantCatalog`（且若启用了模型路径守卫，满足允许关联边）；
   - 校验 `match_condition` 必须为单调向后时点不等式（左表时间表达式 `>=` 或 `>` 右表披露/生效时间表达式），若写成 `left.ts < right.effective_ts` 或 `<=` 则立即拒绝并返回 `AppError::bad("SQL_REJECTED", "ASOF match_condition must not reference future right-hand timestamps")`；
   - 对结果列正常施加 `AxGuard` 行级过滤与列级 PII 动态掩码重写。

---

## 36.3 可执行门禁（`scripts/gate/step36.sh`）

```bash
#!/usr/bin/env bash
# Step 36 Gate：0025 迁移、ASOF JOIN 防未来泄漏语法守卫与 PanelSlotReplay 多核回放精度验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"

# 1. 运行领域纯算法与集成测试
(cd "$ROOT/axpoint-core" && cargo test -p axpoint-domain sim::replay --locked)
(cd "$ROOT/axpoint-core" && cargo test -p axpoint-analytics asof --locked)

# 2. C99-1：在线验证合法 ASOF JOIN 放行，反向未来 ASOF (<) 被 400 SQL_REJECTED 拦截
# （基于合成湖表 obs_daily 与 reports_pit 校验）
python3 "$ROOT/scripts/gate/tools/verify_step36_asof_and_replay.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

gate_pass step36
```

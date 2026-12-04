# 03 · Step 38：`AxOps` 租户级扩展包运行时启停治理与 `AxFlow` 时序评分/回放算子

本步打通水平内核的编排与运维治理闭环：
1. **`AxOps` 租户级扩展包生命周期管控（`ax_pack_states`）**：实现预置可选扩展包的「默认未启用 $\rightarrow$ 手动启用并装载 $\leftrightarrow$ 运行时停用冻结（保留历史数据） $\rightarrow$ 哈希比对无损卸载」全状态机，并与 `ds_credentials`（AES-GCM 密钥环密封）及不可篡改哈希审计链打通；
2. **`AxFlow` 新增通用编排算子 `TABULAR_SCORE` 与 `PANEL_REPLAY`**：使任何业务域均可在可视化 DAG 与定时调度（如每日盘后 `19:30` 触发）中串联「增量同步 $\rightarrow$ 时点特征打分 $\rightarrow$ 分槽模拟账本更新 $\rightarrow$ 零幻觉简评与多渠道出品」；
3. **`AxSim` 面板回放接口装配**：在 `/api/axsim/replays*` 暴露完整的面板回放增删查与时间序列读取能力。

总览索引与工程约束见 [00-V5-MASTER-INDEX.md](../00-V5-MASTER-INDEX.md)、[IRON_RULES.md](../../../../IRON_RULES.md)、[API_CONTRACT.md](../../../../docs/API_CONTRACT.md) 与 [A4-API-CONTRACT-INDEX.md](../../../../docs/standards/A4-API-CONTRACT-INDEX.md)。

---

## 38.0 目标、前置与契约

- **目标**：
  1. 实现 `OpsRepository` 对 `ax_pack_states` 的 RLS 隔离持久化，挂载 `GET /api/axops/packs` 与 `PUT /api/axops/packs/{pack_id}/state`（需 `OPS_ADMIN` 权限，结合进程级 `AXPOINT_ALLOWED_PACKS` 护栏校验）。
  2. 实现停用原子冻结机制：当租户将某扩展包切换为 `enabled = false` 时，在同一事务中停用该包安装清单（`ax_template_installs.object_map`）关联的所有 `ax_flow_deployments` 定时触发器，并立即阻断该包下的 `EXTENSION_FEED` 同步，**绝不删除任何已入湖 `DuckLake` 数据集、评分模型或业务节点**。
  3. 扩充 `TemplateManifest` 支持声明式注册初始评分模型配置与面板回放预设；在 `axpoint-flow` 注册 `TabularScoreOperator` 与 `PanelReplayOperator`；在 `/api/axsim/replays*` 落地面板回放 CRUD 路由。
- **前置**：L22 先行契约 PR 已合入。
- **覆盖能力项**：
  - `C101`：`step38` `"pack-default-disabled"`、`"pack-suspend-preserves-lake"`、`"flow-tabular-and-replay-ok"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-domain-agent` | 新建 / 修改 | `axpoint-core/crates/axpoint-db/src/ops_repo/{mod.rs,packs.rs}`、`axpoint-core/crates/axpoint-db/src/sim_repo.rs` | 实现 `ax_pack_states` 与 `ax_sim_replays` 的租户 RLS 事务仓储方法 |
| `squad-domain-agent` | 新建 / 修改 | `axpoint-core/crates/axpoint-server/src/ops/{mod.rs,packs.rs,templates.rs}`、`axpoint-core/crates/axpoint-server/src/routes/{axops.rs,axsim.rs}`、`axpoint-core/crates/axpoint-server/src/sidecar.rs` | 实现扩展包发现、进程护栏 `AXPOINT_ALLOWED_PACKS` 过滤、启停原子冻结/恢复、模板装载扩展及 `/api/axops/packs*`、`/api/axsim/replays*` 路由 |
| `squad-domain-agent` | 新建 / 修改 | `axpoint-core/crates/axpoint-flow/src/operators/{mod.rs,tabular_score.rs,panel_replay.rs}`、`axpoint-core/crates/axpoint-server/tests/step38_pack_governance_and_flow.rs` | 实现 `TABULAR_SCORE` 与 `PANEL_REPLAY` 编排算子，覆盖权限、跨租户隔离与冻结保留集成测试 |
| `squad-qa` | 新建 | `scripts/gate/step38.sh` | 端到端核验默认关闭、启用装载、DAG 串联执行、停用保数据冻结与审计链完整性 |

---

## 38.1 扩展包运行态治理契约（`/api/axops/packs`）

### 38.1.1 核心 DTO（`axpoint-domain/src/ops.rs`）

```rust
/// 模板包类型分级（标准静态包 vs 含外部动态扩展源的可选包）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TemplatePackKind {
    /// 纯本地静态样本与模型模板包（无需启用开关即可按需安装）。
    #[default]
    Standard,
    /// 携带外部动态数据源或常驻调度流水线的受控扩展包（默认 `enabled = false`）。
    Extension,
}

/// 单个受控扩展包在当前租户下的综合运行态势视图。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionPackSummary {
    pub pack_id: String,
    pub name: String,
    pub version: String,
    pub industry: String,
    pub description: String,
    /// 当前租户是否已启用该扩展包（默认 `false`）。
    pub enabled: bool,
    /// 当前租户下的模板安装状态（`None` 表示尚未装载资产）。
    pub install_status: Option<TemplateInstallStatus>,
    pub install_id: Option<Uuid>,
    /// 已绑定的可选加密凭证 ID（绝不返回明文密钥）。
    pub credential_id: Option<Uuid>,
    pub credential_name: Option<String>,
    pub config_json: serde_json::Value,
    pub active_flow_count: i64,
    pub primary_dashboard_slug: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// 更新租户级扩展包运行态请求体（`PUT /api/axops/packs/{pack_id}/state`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutExtensionPackStateRequest {
    pub enabled: bool,
    #[serde(default)]
    pub credential_id: Option<Uuid>,
    #[serde(default)]
    pub config_json: serde_json::Value,
}
```

### 38.1.2 进程护栏与租户状态协同规则
1. **进程级上限解析（`AXPOINT_ALLOWED_PACKS`）**：
   - 未设置、空值或 `*`：允许租户管理员在界面查看并管控全部 `pack_kind == EXTENSION` 的预置包（初始 `enabled` 仍全部为 `false`）；
   - `none`：物理隐藏全部 `EXTENSION` 包，任何对 `/api/axops/packs/{pack_id}/state` 或 `/api/axops/templates/{pack_id}/install` 的调用一律返回 `403 PACK_DISABLED`；
   - 逗号分隔白名单（如 `cn_equity_research,grid_spot_market`）：仅放行指定扩展包。
2. **安装前置守卫**：对 `pack_kind == EXTENSION` 的模板包调用 `plan` 或 `install` 前，强制校验当前租户 `ax_pack_states.enabled == true`，未启用时返回 `422 ACTION_PRECONDITION_FAILED`。
3. **停用无损冻结**：当 `PUT /api/axops/packs/{pack_id}/state` 传入 `enabled = false` 时：
   - 更新 `ax_pack_states.enabled = false`；
   - 根据 `ax_template_installs.object_map` 定位该包创建的全部 `AxFlow` 流程，将其 `PROD` / `TEST` 定时部署置为挂起态；
   - 写入 `AuditAction::PackStateChange` 不可篡改哈希审计记录；
   - 所有 `DuckLake` 表、`xb_nodes` 与台账记录 **100% 原样保留**。

---

## 38.2 `AxFlow` 新增算子契约

| 算子枚举 (`FlowOperator`) | 配置结构体 | 执行语义与输出上下文 |
| :--- | :--- | :--- |
| `TABULAR_SCORE` | `{ model_key, input_dataset, output_dataset, regime_output_dataset?, mode: "EVALUATE" \| "TRAIN_PROPOSED" }` | 调用 Sidecar `/scoring/evaluate` 或 `/scoring/train`；输出 `{ scored_rows, regime_code, boundary_margin, model_id, maturity }` 供下游条件分支或简评节点引用 |
| `PANEL_REPLAY` | `{ replay_name, subgraph_slug, spec: PanelReplaySpec, output_series_dataset }` | 调用 `AxAnalytics` 执行单点或全起跑日面板分槽回放，将轨迹明细写入 `DuckLake` 并将统计摘要写入 `ax_sim_replays`，输出 `{ replay_id, terminal_multiple, max_drawdown, retention_rate }` |

---

## 38.3 可执行门禁（`scripts/gate/step38.sh`）

```bash
#!/usr/bin/env bash
# Step 38 Gate：租户扩展包默认未启用、启用装载、DAG 评分回放串联、停用保数据冻结与跨租户隔离验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
(cd "$ROOT/axpoint-core" && cargo test --test step38_pack_governance_and_flow --locked)

python3 "$ROOT/scripts/gate/tools/verify_step38_packs_and_flow.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

gate_pass step38
```

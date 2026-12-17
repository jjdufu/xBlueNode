# 03 · Step 43：显式状态机、属性真相源裁决、动作同步补偿、消融门禁与双时态部分合并沙盘

本步对领域对象运行时内核与 `AxSim` 推演决策闭环进行生产级加固：
1. **接通 `ActionSpec.trigger_flow_slug` 与外部同步失败补偿状态机**：补齐对象动作触发外部 `AxFlow` 的事务发件箱链路，将外部系统写回失败显式建模为一等可补偿状态 `EXT_SYNC_FAILED`；
2. **显式状态机（`StateMachineSpec`）与多源属性级权威真相源裁决**：在模型层固化合法状态迁移图，并在多数据源映射合并时按属性权威等级裁决写入主权，告别静默后写覆盖；
3. **全局破坏性变更阻断与自动化副本消融四格门禁（`Ablation Verify`）**：修改模型前一键扫描全平台下游消费端影响面；在沙盒子图自动执行删条件/断数据源/清对象消融比对、封存留出集 `报对/误报/漏报/弃权` 四格打分与双跑逐字节一致性核验；
4. **双时态 `as_of` 时间旅行沙盘、规则基线指纹漂移告警与三阶段部分合并**：支持还原历史任意时刻图快照建沙盘，监测推演期间生产规则重发布漂移，并支持带状态语义冲突保护的勾选式部分合并（Partial Merge）。

总览索引与工程约束见 [00-V6-MASTER-INDEX.md](../00-V6-MASTER-INDEX.md)、[IRON_RULES.md](../../../../IRON_RULES.md)、[API_CONTRACT.md](../../../../docs/API_CONTRACT.md) 与 [A4-API-CONTRACT-INDEX.md](../../../../docs/standards/A4-API-CONTRACT-INDEX.md)。

---

## 43.0 目标、前置与契约

- **目标**：
  1. 在 `action_exec.rs` 提交非 `dry_run` 对象动作且 `action.trigger_flow_slug.is_some()` 时，在同一数据库事务写入 `OutboxTopic::ObjectActionTriggered { action_log_id, subgraph_slug, type_name, node_key, action_name, trigger_flow_slug, inputs }`，并将 `ax_action_log.sync_status` 置为 `PENDING_EXT_SYNC`；`FlowOutboxTriggerSubscriber` 认领后自动启动目标流程 `PROD` 部署，流程成功回写 `SYNCED`，流程失败回写 `EXT_SYNC_FAILED` 并记录失败步骤诊断；新增 `POST /api/axflow/actions/{id}/retry-sync`（`FLOW_RUN`）幂等重发外部同步。
  2. 在 `NodeTypeSpec` 新增可选 `state_machine: Option<StateMachineSpec>`（绑定 `state_property`、合法状态集 `states`、初始态 `initial_state` 与允许迁移边 `transitions: [{from_states, to_state, action_name}]`）；`action_exec.rs` 在乐观锁 CAS 后强制校验当前状态处于该动作声明的 `from_states` 且变更后目标值落于 `to_state`，违反时返回 `422 INVALID_STATE_TRANSITION`。
  3. 在 `PropertySpec` 新增可选 `authoritative_mapping_name: Option<String>`，结合 `MappingSpec.authority_rank`（`1..=1000`，数值越大权威度越高）改造 `mapping_exec.rs:merge_node_state`：若某属性已绑定具名权威映射或已有更高 `authority_rank` 来源写入（记录于 `xb_nodes.field_sources` JSONB：`{"credit_limit": {"mapping_id": "...", "rank": 900, "updated_at": "..."}}`），低优先级映射同步时自动跳过该字段并在 `MappingRunReport.skipped_lower_authority_fields` 计数，绝不静默覆盖。
  4. 新增 `POST /api/xblue/subgraphs/{slug}/impact-scan {draft_id?}`（`DATA_READ` → `SchemaImpactReport`），扫描拟删改的节点类型、关系类型、属性或指标在 `an_metrics`、`an_saved_queries`、`an_data_apis`、`ax_flows`、`ax_rules`、`xv_dashboards`、`xv_charts`、`ax_published_endpoints` 与 `ax_agents` 中的精确引用清单；若存在破坏性引用且未传 `acknowledge_breaking: true`，`POST /api/xblue/drafts/{id}/publish` 返回 `409 SCHEMA_BREAKING_CHANGE`（携带受影响资产列表）。
  5. 新增 `POST /api/xblue/subgraphs/{slug}/ablation-verify {draft_id?, cases: AblationCaseSpec[], holdout_assertions?: HoldoutAssertionSpec[]}`（`STUDIO_EDIT` → `AblationRunRecord`）：在隔离临时副本子图上自动执行双跑逐字节 SHA-256 复现核验、按差异表删减派生/聚合规则或清空指定类型后重跑（若期望变化的结论未变则一票否决 `ABLATION_INVARIANT_VIOLATED`），并对封存断言集统计 `true_positives / false_positives / false_negatives / abstentions` 四格成绩。
  6. 在 `mapping_exec.rs`、`nodes.rs`、`action_exec.rs` 与 `sim_repo.rs` 写入节点/关系变更时同步追加 `xb_node_history` / `xb_link_history` 时间区间记录（自动封口上一版本 `valid_to = NOW()`）；为 `GET /api/xblue/objects/{type_name}`、`GET /api/xblue/graph/subgraph` 与 `POST /api/axsim/sandboxes` 扩充可选 `as_of`（RFC 3339 时间戳）参数以精确还原历史时刻状态；沙盘创建时写入当前已发布 `SchemaDoc` 的 SHA-256 `base_schema_hash`，读取沙盘详情与运行场景时比对当前生产 `schema_hash` 并返回 `schema_drifted: bool`；扩充 `POST /api/axsim/scenarios/{id}/decisions` 支持 `selected_node_ids?: Uuid[]`、`selected_metrics?: String[]` 勾选式部分合并及基于 `StateMachineSpec.locked_states`（如 `FROZEN`）的语义冲突硬拦截（`409 SEMANTIC_STATE_CONFLICT`）。
- **前置**：L25 先行契约 PR（含 `0028` 与 `0029` 迁移）已合入。
- **覆盖能力项**：
  - `C108`：`step43` `"state-machine-guard"`、`"truth-source-authority-rank"`、`"action-ext-sync-compensate"`
  - `C109`：`step43` `"bitemporal-asof-sandbox"`、`"sim-semantic-partial-merge"`、`"ablation-holdout-4grid"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-domain-agent` | 修改 / 新建 | `axpoint-core/crates/axpoint-db/src/{action_exec.rs,mapping_exec.rs,studio_repo.rs,sim_repo.rs,flow_repo.rs}`、`axpoint-core/crates/axpoint-flow/src/triggers.rs` | 落地 `trigger_flow_slug` Outbox 联动与失败补偿、状态机跃迁守卫、属性权威源优先级合并、双时态历史落库、消融验证与沙盘部分合并 |
| `squad-domain-agent` | 修改 / 新建 | `axpoint-core/crates/axpoint-server/src/routes/{xblue.rs,xblue_graphql.rs,axsim.rs,axflow.rs}`、`axpoint-core/crates/axpoint-server/tests/step43_state_truth_and_bitemporal_sim.rs` | 暴露影响面扫描、消融门禁、外部同步补偿重试、`as_of` 时间旅行查询/建沙盘及三阶段语义合并接口与集成测试 |
| `squad-qa` | 新建 | `scripts/gate/step43.sh` | 验证状态机拦截、权威源防覆盖、外部同步失败补偿、历史 `as_of` 沙盘还原、部分合并与消融一票否决 |

---

## 43.1 核心领域契约（`StateMachineSpec`、真相源与三阶段合并）

```rust
/// 业务节点类型上的显式有限状态机契约（挂靠于 `NodeTypeSpec.state_machine`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateMachineSpec {
    /// 承载生命周期状态的 `STRING` 属性名（须存在于 `NodeTypeSpec.properties`）。
    pub state_property: String,
    /// 全量合法状态标识集合（非空）。
    pub states: Vec<String>,
    /// 新建节点缺省初始状态。
    pub initial_state: String,
    /// 禁止被推演沙盘自动合并覆写的高敏锁定状态集合（如 `["FROZEN", "LOCKED"]`）。
    #[serde(default)]
    pub sim_protected_states: Vec<String>,
    /// 合法状态迁移有向边定义。
    pub transitions: Vec<StateTransitionSpec>,
}

/// 单条受控状态迁移有向边。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateTransitionSpec {
    /// 允许发起迁移的源状态集合。
    pub from_states: Vec<String>,
    /// 动作执行后必须到达的目标状态。
    pub to_state: String,
    /// 绑定触发该迁移的 `ActionSpec.name`。
    pub via_action: String,
}
```

### 三阶段推演合并裁决顺序（`SIM_APPLY`）
1. **阶段一（技术基线差异）**：核验沙盘选定子集（`selected_node_ids` × `selected_metrics`，缺省为全量变更项）在生产表上的当前值相对沙盘 `base` 快照的漂移幅度是否超出 `tolerance_ratio`；
2. **阶段二（业务状态语义冲突）**：检查目标生产节点当前 `state_property` 是否处于 `StateMachineSpec.sim_protected_states`（例如推演期间生产风控规则刚将该主体置为 `FROZEN`），或沙盘 `base_schema_hash` 与当前生产已发布模型不一致且未显式确认 `allow_schema_drift: true`，命中时返回 `409 SEMANTIC_STATE_CONFLICT` 并列出逐节点冲突原因；
3. **阶段三（策略与审批裁决）**：经 `ax_approvals(SIM_APPLY)` 审批通过后，仅对勾选通过的子集执行原子写回、追加 `xb_node_history(SIM_APPLY)` 与 `sec_audit_logs(SIM_APPLY)`。

---

## 43.2 可执行门禁（`scripts/gate/step43.sh`）

```bash
#!/usr/bin/env bash
# Step 43 Gate：状态机跃迁守卫、多源权威等级裁决、Action 外部流程补偿、双时态 as_of 沙盘与副本消融四格门禁验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
(cd "$ROOT/axpoint-core" && cargo test --test step43_state_truth_and_bitemporal_sim --locked)

python3 "$ROOT/scripts/gate/tools/verify_step43_runtime_and_ablation.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

gate_pass step43
```

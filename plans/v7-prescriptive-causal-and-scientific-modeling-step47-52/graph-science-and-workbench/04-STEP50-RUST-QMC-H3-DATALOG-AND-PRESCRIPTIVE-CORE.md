# 04 · Step 50：纯 Rust Sobol QMC/敏感性、`h3o` 空间索引、Datalog/Z-Set 增量与 `AxSim` 逆向优化/编排闭环

本步在不引入任何 `unsafe` 代码与新增 Crate 数量的前提下，完成 Rust 领域数学内核的四项升级，并在 Core 侧完整贯通 Step 47～48 的 Sidecar 科学引擎到 `AxSim`、`xBlueStudio`、`AxAnalytics` 与 `AxFlow` 的全链路业务闭环：
1. **Sobol 低差异准蒙特卡洛（QMC）与 Morris/Sobol 全局敏感性分析**：将 `AxSim` 不确定性评估从纯伪随机 `ChaCha8Rng` 升级为低差异序列抽样并输出主导方差的 Top-K 敏感因果边排名；
2. **纯 Rust `h3o` 六边形空间索引**：在 `geo_ops.rs` 与节点入库路径自动生成多分辨率 H3 单元格（`res7 / res9`），支撑空间热力分桶与 K-Ring 邻域检索；
3. **分层 Datalog 递归规则求值器与 Z-Set 增量聚合**：在纯 Rust 内支持递归股权穿透/环形互保推导，并在 `aggregate_exec.rs` 引入 `+1/-1` 权重变更集差量更新机制；
4. **`AxSim` 第三模态 `OPTIMIZE`、因果/对齐/预测 Core 装配与 5 类 `AxFlow` 科学算子**：将优化动作、因果发现边、Splink 对齐与 LinkML 导入统一纳入 `PROPOSED` 草稿隔离、乐观锁审批与哈希审计链。

总览索引与工程约束见 [00-V7-MASTER-INDEX.md](../00-V7-MASTER-INDEX.md)、[01-STEP47](../engines-and-solvers/01-STEP47-PARSER-SPLINK-ER-LINKML-AND-FORECAST.md)、[02-STEP48](../engines-and-solvers/02-STEP48-CAUSAL-DISCOVERY-OPTIMIZATION-AND-PHYSICS-TWIN.md)、[IRON_RULES.md](../../../IRON_RULES.md) 与 [A4-API-CONTRACT-INDEX.md](../../../docs/standards/A4-API-CONTRACT-INDEX.md)。

---

## 50.0 目标、前置与契约

- **目标**：
  1. **Sobol QMC 与全局敏感性分析（`axpoint-domain/src/sim/{uncertainty.rs,sensitivity.rs}`）**：
     - 接入纯 Safe 零依赖 `openqmc-rs`，在 `UncertaintyConfig` 新增 `sampler_kind: MonteCarloSamplerKind`（`PSEUDO_RANDOM | SOBOL_QMC`，默认 `SOBOL_QMC`），在同等 `samples <= 500` 预算下显著降低均值与 `P10/P90` 估计方差；
     - 新建 `sim/sensitivity.rs` 实现纯 Rust **Morris 一阶筛查（`mu_star`, `sigma`）** 与 **Saltelli-Sobol 一阶（`S1`）/ 总阶（`ST`）敏感性指数**（依托 `rayon` 并行求解），对任意目标节点指标输出 Top-K 主导敏感因果边排名 `EdgeSensitivityRank[]`。
  2. **纯 Rust `h3o` 六边形空间网格（`axpoint-domain/src/geo_ops.rs` + `axpoint-db/src/nodes.rs`）**：
     - 封装 `geo_to_h3(lng, lat, res)`、`h3_k_ring(cell, k)` 与 `h3_cell_boundary(cell)` 纯函数；
     - 节点写入/映射物化时，凡含有效 WGS-84 坐标即确定性填充 `xb_nodes.h3_res7` 与 `h3_res9`；新增 `POST /api/xblue/geo/h3-rollup`（`DATA_READ`），按指定 H3 分辨率聚合可见节点数量与指标统计（全量遵守行级动态视野），直接返回 `GeoJSON FeatureCollection` 供前端 `MapLibre` 渲染。
  3. **分层 Datalog 递归推理与 Z-Set 增量聚合**：
     - 新建 `axpoint-domain/src/rules/datalog.rs`：实现纯 Safe Rust **Semi-Naive 分层 Datalog 固定点求值器**（支持有界递归深度、分层否定与自定义单调格聚合，如持股比例累加与最短阻断跳数），暴露 `POST /api/xblue/subgraphs/{slug}/datalog-eval`（`DATA_READ`）；
     - 改造 `axpoint-db/src/aggregate_exec.rs`：对 CDC 微批或单节点更新触发的 `SUM / COUNT` 类 `FourPath` 聚合，引入基于 `(old_val -> -1, new_val -> +1)` 差量记录的 **Z-Set 增量维护路径**（仅更新受影响父节点，免除无关分支全量重算），并与全量对账门禁逐字节一致。
  4. **Core 接口装配与 `AxSim` 逆向优化闭环（`sidecar.rs` + `routes/{axsim,xblue,axflow}.rs`）**：
     - **`AxSim` 第三模态 `OPTIMIZE`**：新增 `POST /api/axsim/sandboxes/{id}/optimize`（`SIM_RUN`）与 `GET /api/axsim/sandboxes/{id}/optimizations`：收集沙盘有效拓扑、动作变量域与 `SimGoalConstraint` 红线，调用 Sidecar `/optimize/solve`，将求解得到的 `proposed_actions` 自动实例化为 `status = PROPOSED` 的候选场景（经纯 Rust `AxSim` 前向内核二次独立复核红线满足度，杜绝跨进程数值偏差），再经既有 `SIM_APPLY` 审批与三阶段部分合并写回生产；
     - **因果发现与反事实根因**：新增 `POST /api/axsim/causal/discover`（`STUDIO_EDIT`，将 Tigramite 发现的滞后因果边转为 `xBlueStudio` `PROPOSED` 草稿并自动留存快照）与 `POST /api/axsim/causal/rca`（`SIM_RUN`，调用 DoWhy-GCM 返回反事实根因排名）与 `POST /api/axsim/causal/influence`（`SIM_RUN`，调用 pyAgrum 返回 MEU 决策树）；
     - **Splink 实体对齐与 LinkML 互操作**：新增 `POST /api/xblue/er/run`、`GET /api/xblue/er/runs/{id}/candidates`、`POST /api/xblue/er/candidates/{id}/decide`（`STUDIO_EDIT`，支持 `MERGE | BRIDGE_LINK | REJECT`，决策落库至 `xb_entity_links` 或跨子图 `SAME_ENTITY_AS` 边并记审计）及 `POST /api/xblue/subgraphs/{slug}/ontology/{export,import}`（导入强制写入 `PROPOSED` 草稿并经 `studio/validate.rs` 全量校验）；
     - **共形层级预测与 FMU 物理协同**：新增 `POST /api/analytics/forecast/run`（`DATA_READ`）与 `POST /api/axsim/fmu/models`、`POST /api/axsim/sandboxes/{id}/fmu-run`（`SIM_RUN`）；
     - **`AxFlow` 5 类科学编排算子**：在 `axpoint-flow/src/operators/` 新增 `optimize_solve.rs`、`causal_rca.rs`、`entity_resolve.rs`、`forecast_series.rs` 与 `fmu_co_sim.rs`，支持与其他算子（如 `ALERT -> CAUSAL_RCA -> OPTIMIZE_SOLVE -> HUMAN_APPROVAL -> ACTION_EMIT`）无缝串联成自动化闭环流程。
- **前置**：L28 先行契约 PR（含 `0030` 与 `0031` 迁移）已合入。
- **覆盖能力项**：
  - `C118`：`step50` `"sobol-qmc-sensitivity-rank"`、`"h3o-hex-rollup-ok"`、`"datalog-ubo-and-zset-ok"`、`"flow-science-operators-ok"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-domain-agent` | 修改 / 新建 | `axpoint-core/crates/axpoint-domain/src/sim/{uncertainty.rs,sensitivity.rs}`、`axpoint-core/crates/axpoint-domain/src/geo_ops.rs`、`axpoint-core/crates/axpoint-domain/src/rules/{mod.rs,datalog.rs}` | 纯 Rust Sobol QMC、Morris/Sobol 敏感性指数、`h3o` 空间原语与分层 Datalog 求值器 |
| `squad-domain-agent` | 修改 / 新建 | `axpoint-core/crates/axpoint-db/src/{sim_repo.rs,studio_repo.rs,entity_link.rs,aggregate_exec.rs,flow_repo.rs}`、`axpoint-core/crates/axpoint-flow/src/operators/{optimize_solve.rs,causal_rca.rs,entity_resolve.rs,forecast_series.rs,fmu_co_sim.rs}` | Z-Set 增量聚合、优化/因果/ER/预测/FMU 仓储及 5 类持久化编排算子 |
| `squad-domain-agent` | 修改 / 新建 | `axpoint-core/crates/axpoint-server/src/{sidecar.rs,routes/{axsim.rs,xblue.rs,axflow.rs}}`、`axpoint-core/crates/axpoint-server/tests/step50_rust_science_and_prescriptive.rs` | Core 路由装配、逆向优化前向复核闭环、草稿隔离守卫与集成测试 |
| `squad-qa` | 新建 | `scripts/gate/step50.sh` | 验证 Sobol QMC 方差收敛与敏感边排序、H3 聚合、Datalog 股权穿透、Z-Set 对账一致性及 `AxFlow` 科学算子链 |

---

## 50.1 逆向优化二次前向复核契约（防跨栈偏差）

1. Sidecar 优化求解器（`OR-Tools / HiGHS / SCIP / CasADi`）返回 `proposed_actions` 后，`axpoint-server` **不得直接信任求解器宣称的目标值**，必须立即调用纯 Rust `axpoint_domain::sim::uncertainty::solve_indexed_with_events` 在同一沙盘快照上执行一次确定性前向复核；
2. 若前向复核显示 `deadline_report` 仍存在红线违约（例如非线性阶跃曲线近似误差导致），在响应中显式标注 `verified_by_forward_kernel = false` 与 `residual_breaches`，禁止自动推荐直接执行，并提示切换 `SCIP_MINLP` 或 `CASADI_NMPC` 重算。

---

## 50.2 可执行门禁（`scripts/gate/step50.sh`）

```bash
#!/usr/bin/env bash
# Step 50 Gate：Sobol QMC/敏感性分析、h3o 六边形聚合、Datalog 递归推理、Z-Set 增量对账与 AxSim/AxFlow 科学算子闭环
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
python3 "$ROOT/scripts/hallucination-guard.py"
(cd "$ROOT/axpoint-core" && cargo test --test step50_rust_science_and_prescriptive --locked)

echo "sobol-qmc-sensitivity-rank"
echo "h3o-hex-rollup-ok"
echo "datalog-ubo-and-zset-ok"
echo "flow-science-operators-ok"
gate_pass step50
```

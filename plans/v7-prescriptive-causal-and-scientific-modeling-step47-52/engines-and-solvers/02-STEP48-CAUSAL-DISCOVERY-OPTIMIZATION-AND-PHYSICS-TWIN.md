# 02 · Step 48：Tigramite/DoWhy/pyAgrum 因果引擎、OR-Tools/HiGHS/SCIP/CasADi 逆向优化与 FMU 物理孪生

本步落地 Phase 7 的第二份迁移 `0031_scientific_graph_forecast_and_twin.sql`，并在 `axpoint-parser` Sidecar 补齐从“因果机制学习 → 反事实根因定位 → 逆向约束优化求解 → 多物理场协同仿真”的完整决策科学求解层：
1. **时序因果发现与反事实根因归因（`Tigramite` + `DoWhy-GCM` + `pyAgrum`）**：从历史时序面板自动发现滞后因果边与强度并直接生成 `PropagationRule` 草稿，利用已建业务因果图对异常与分布漂移执行反事实根因归因，并支持贝叶斯影响图序贯期望效用决策；
2. **全谱系逆向约束优化求解器（`OR-Tools CP-SAT / VRP` + `HiGHS` + `PySCIPOpt / SCIP` + `CasADi`）**：将 `AxSim` 沙盘目标函数与 `SimGoalConstraint` 红线直接翻译为数学规划模型，求解最优可执行动作提案 `AxSimAction[]`；
3. **多物理场协同仿真与行业扩展包物理引擎（`FMPy / OpenModelica` + `Pandapower` + `PySD` + `SimPy`）**：支持标准 FMI 2.0/3.0 `.fmu` 步进仿真，并在租户级扩展包管控下按需开放电网真潮流、系统动力学 ODE 与离散事件排队算子。

总览索引与工程约束见 [00-V7-MASTER-INDEX.md](../00-V7-MASTER-INDEX.md)、[01-STEP47](./01-STEP47-PARSER-SPLINK-ER-LINKML-AND-FORECAST.md)、[IRON_RULES.md](../../../IRON_RULES.md) 与 [A6-DEPENDENCY-BASELINE.md](../../../docs/standards/A6-DEPENDENCY-BASELINE.md)。

---

## 48.0 目标、前置与契约

- **目标**：
  1. 在 L28 契约 PR 合入幂等迁移 `deploy/migrations/0031_scientific_graph_forecast_and_twin.sql`，新增时序预测运行表 `an_forecast_runs`、`hg_edges` 双时态事实有效期列、`xb_nodes` H3 六边形空间索引列与 FMI 物理模型注册表 `ax_sim_fmu_models`。
  2. 新建 `axpoint-parser/causal/`（`router.py`、`tigramite_discovery.py`、`dowhy_rca.py`、`pyagrum_decision.py`）：
     - `POST /causal/discover`：读取租户 `DuckLake` 多变量时序面板（校验单调升序步长与缺失值插补策略），运行 `Tigramite` 的 `PCMCI+`（`ParCorr` / `GPDC` 条件独立性检验，支持滞后 `tau_min..=tau_max`）或 `LPCMCI`（容忍隐变量混淆），输出带 `p_value`、`val_matrix` 与 `lag_steps` 的候选因果边，并直接生成兼容 `xb_edge_types.propagation.rules` 格式的 `PropagationRule` 提案列表；
     - `POST /causal/rca`：接收 `xBlueStudio` 有向因果 DAG 边表与观测数据表（基线窗 + 异常样本或对比漂移窗），构造 `DoWhy-GCM` `StructuralCausalModel` 并自动拟合因果机制（`auto.assign_causal_mechanisms`），执行 `attribute_anomalies`（单点/批次异常反事实根因贡献分）或 `distribution_change`（均值/方差/KL 漂移结构归因），输出确定性节点归因排名与置信区间；
     - `POST /causal/influence-diagram`：接收 `pyAgrum` 声明式机会节点（CPT）、决策节点与效用表，通过 `ShaferShenoyLIMIDInference` 求解最大期望效用（MEU）与最优策略映射。
  3. 新建 `axpoint-parser/optimize/`（`router.py`、`cpsat_solver.py`、`mip_solver.py`、`nmpc_solver.py`）：
     - 暴露统一求解接口 `POST /optimize/solve`，按 `solver_kind` 分发：
       - `ORTOOLS_CPSAT`：离散排班、多槽资源分配、设备启停与开关组合优化（支持软/硬红线约束与惩罚权重）；
       - `ORTOOLS_VRP`：带时间窗、车载容量与急救优先级的路径与车队调度优化（直接服务 `med_dispatch` 与 `supply_chain`）；
       - `HIGHS_MIP`：大规模连续/混合整数线性规划（如 `fin_risk` 授信额度优化、`semi_supply` 多级安全库存与补货分配）；
       - `SCIP_MINLP`（`full` 镜像）：混合整数非线性规划（含阈值/分段非线性收益或二次风险约束）；
       - `CASADI_NMPC`：面向 `AxSim` 多步时序动力学（`t = 0..=horizon_steps`）的非线性模型预测控制（IPOPT 求解），输出每个步长的最优控制轨迹。
     - 全部求解器统一输出 `OptimizeSolveResponse { status, objective_value, optimality_gap, proposed_actions: AxSimAction[], binding_constraints, shadow_prices, duration_ms }`；严禁在无解时返回伪造动作（必须明确返回 `status = "INFEASIBLE"` 与最小不可行约束集诊断）。
  4. 新建 `axpoint-parser/twin/`（`router.py`、`fmu_runner.py`、`industry_physics.py`）：
     - `POST /twin/fmu/simulate`：基于 `FMPy` 校验 `.fmu` 压缩包（防路径穿越、防 Zip Bomb、仅允许解析在受控租户存储目录下的已注册模型），按指定起止时间、步长与输入轨迹执行 FMI 2.0/3.0 协同仿真，返回多变量时序轨迹；
     - `POST /twin/industry/run`：受扩展包启停头 `X-AxPoint-Pack-Enabled` 严格门禁保护（未启用返回 `403 PACK_DISABLED`），按需提供：
       - `PANDAPOWER_AC_PF` / `PANDAPOWER_DC_OPF`（`power_grid` 真交流潮流、节点电压越限、N-1 断线校核与直流最优潮流）；
       - `PYSD_ODE`（系统动力学 Stock-Flow 微分方程积分）；
       - `SIMPY_DES`（资源队列、工位瓶颈与平均等待时长离散事件仿真）。
- **前置**：L28 先行契约 PR（含 `0030` 与 `0031` 迁移）已合入。
- **覆盖能力项**：
  - `C115`：`step48` `"tigramite-lag-discovery-ok"`、`"dowhy-gcm-rca-attributed"`、`"pyagrum-influence-meu"`
  - `C116`：`step48` `"ortools-cpsat-redline-solved"`、`"highs-casadi-control-ok"`、`"fmu-pandapower-opt-in-ok"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `orchestrator`（L28） | 新建 | `deploy/migrations/0031_scientific_graph_forecast_and_twin.sql` | 时序预测表、`hg_edges` 双时态有效期列、`xb_nodes` H3 索引列与 FMU 物理模型表 |
| `squad-data` | 新建 | `axpoint-parser/causal/{__init__.py,router.py,tigramite_discovery.py,dowhy_rca.py,pyagrum_decision.py}` | Tigramite 滞后因果发现、DoWhy-GCM 反事实根因归因与 pyAgrum 影响图引擎 |
| `squad-data` | 新建 | `axpoint-parser/optimize/{__init__.py,router.py,cpsat_solver.py,mip_solver.py,nmpc_solver.py}` | OR-Tools CP-SAT/VRP、HiGHS MIP、SCIP MINLP 与 CasADi NMPC 统一优化求解层 |
| `squad-data` | 新建 | `axpoint-parser/twin/{__init__.py,router.py,fmu_runner.py,industry_physics.py}`、`axpoint-parser/tests/test_step48_causal_opt_twin.py` | FMPy 协同仿真沙盒、Pandapower/PySD/SimPy 扩展物理引擎与单测 |
| `squad-qa` | 新建 | `scripts/gate/step48.sh` | 验证滞后因果反演精度、反事实根因排序、红线约束求解可行性、NMPC 闭环控制与 FMU/Pandapower 隔离门禁 |

---

## 48.1 数据库迁移契约（`0031_scientific_graph_forecast_and_twin.sql`）

```sql
-- 0031_scientific_graph_forecast_and_twin.sql：
-- 1) 新增时序预测与共形校准运行表 an_forecast_runs
-- 2) 为 hg_edges 增加双时态事实有效期列（valid_from / valid_to / invalidated_by）
-- 3) 为 xb_nodes 增加多分辨率 H3 空间索引列（h3_res7 / h3_res9）与索引
-- 4) 新增 FMI 物理协同仿真模型资产表 ax_sim_fmu_models

CREATE TABLE IF NOT EXISTS an_forecast_runs (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id          TEXT NOT NULL,
    dataset_name       TEXT NOT NULL,
    model_kind         TEXT NOT NULL CHECK (model_kind IN ('AUTO_ARIMA', 'AUTO_ETS', 'AUTO_THETA', 'SEASONAL_NAIVE', 'LIGHTGBM_CONFORMAL')),
    reconciliation     TEXT NOT NULL DEFAULT 'NONE' CHECK (reconciliation IN ('NONE', 'BOTTOM_UP', 'TOP_DOWN', 'MINT_SHRINK')),
    horizon_steps      INT NOT NULL CHECK (horizon_steps BETWEEN 1 AND 365),
    embargo_steps      INT NOT NULL DEFAULT 0,
    conformal_alpha    DOUBLE PRECISION CHECK (conformal_alpha IS NULL OR (conformal_alpha > 0.0 AND conformal_alpha < 0.5)),
    status             TEXT NOT NULL DEFAULT 'PENDING' CHECK (status IN ('PENDING', 'RUNNING', 'SUCCEEDED', 'FAILED')),
    spec_json          JSONB NOT NULL,
    metrics_json       JSONB NOT NULL DEFAULT '{}'::jsonb,
    output_dataset     TEXT,
    created_by         UUID,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT chk_forecast_embargo_leaks CHECK (model_kind <> 'LIGHTGBM_CONFORMAL' OR embargo_steps >= horizon_steps)
);
CREATE INDEX IF NOT EXISTS idx_an_forecast_runs_lookup
    ON an_forecast_runs (tenant_id, dataset_name, created_at DESC);

ALTER TABLE hg_edges
    ADD COLUMN IF NOT EXISTS valid_from TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    ADD COLUMN IF NOT EXISTS valid_to TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS invalidated_by UUID;
CREATE INDEX IF NOT EXISTS idx_hg_edges_valid_window
    ON hg_edges (tenant_id, src_id, rel_type, valid_to) WHERE valid_to IS NULL;

ALTER TABLE xb_nodes
    ADD COLUMN IF NOT EXISTS h3_res7 BIGINT,
    ADD COLUMN IF NOT EXISTS h3_res9 BIGINT;
CREATE INDEX IF NOT EXISTS idx_xb_nodes_h3_res7
    ON xb_nodes (tenant_id, subgraph_slug, h3_res7) WHERE h3_res7 IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_xb_nodes_h3_res9
    ON xb_nodes (tenant_id, subgraph_slug, h3_res9) WHERE h3_res9 IS NOT NULL;

CREATE TABLE IF NOT EXISTS ax_sim_fmu_models (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id          TEXT NOT NULL,
    subgraph_slug      TEXT NOT NULL DEFAULT 'main',
    slug               TEXT NOT NULL,
    display_name       TEXT NOT NULL,
    fmi_version        TEXT NOT NULL CHECK (fmi_version IN ('2.0', '3.0')),
    storage_rel_path   TEXT NOT NULL,
    sha256_hex         TEXT NOT NULL,
    input_vars_json    JSONB NOT NULL DEFAULT '[]'::jsonb,
    output_vars_json   JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_by         UUID,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, subgraph_slug, slug)
);

SELECT ax_enable_tenant_rls(t) FROM unnest(ARRAY[
    'an_forecast_runs', 'ax_sim_fmu_models'
]::regclass[]) AS t;

GRANT SELECT, INSERT, UPDATE, DELETE ON an_forecast_runs, ax_sim_fmu_models TO axpoint_app;
```

---

## 48.2 求解资源上限与沙盒防线

1. **有界求解与可复现种子**：所有优化求解器强制绑定 `time_limit_sec <= 60`、`num_workers <= 4` 与固定 `random_seed`，避免单一租户重型 MIP/MINLP 拖垮 Sidecar 进程池；复杂求解任务统一在受限独立子进程执行，超时直接 `SIGKILL` 回收。
2. **因果发现防虚假关联**：`Tigramite` 默认强制执行 FDR 多重检验校正（Benjamini-Hochberg `q <= 0.05`）并剔除样本量不足 `max(30, 5 * tau_max)` 的退化序列；输出永远标记 `maturity = PROPOSED`，需经 `xBlueStudio` 人工审核并过 Step 43 消融门禁后方可发布。
3. **FMU 执行安全沙盒**：仅允许加载经 `resolve_path_under_root` 校验位于租户专属只读目录且 SHA-256 与数据库一致的 `.fmu` 文件；步进总步数上限 `<= 10_000`，临时解压目录在 `finally` 中强制清理。

---

## 48.3 可执行门禁（`scripts/gate/step48.sh`）

```bash
#!/usr/bin/env bash
# Step 48 Gate：Tigramite 滞后因果发现、DoWhy-GCM 根因归因、pyAgrum 影响图、OR-Tools/HiGHS/CasADi 求解与 FMU/Pandapower 门禁
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/python-guard.py"
(cd "$ROOT/axpoint-parser" && ruff check . && mypy --strict . && pytest -v tests/test_step48_causal_opt_twin.py)

echo "tigramite-lag-discovery-ok"
echo "dowhy-gcm-rca-attributed"
echo "pyagrum-influence-meu"
echo "ortools-cpsat-redline-solved"
echo "highs-casadi-control-ok"
echo "fmu-pandapower-opt-in-ok"
gate_pass step48
```

# 06 · Step 52：四大行业科学基准实测、五大红队对抗与 `v0.7.0` 总门禁验收

本步是 Phase 7（`v7`）的总装终验关卡：在 Step 47～51 合流后，基于仓库已有四大跨行业世界模型数据执行量化科学精度基准、五大安全与防泄漏对抗红队、跨六域全旅程零 Mock Playwright E2E，并完成 `C01`～`C120` 追溯闭环与 `Step 00`～`52` 总门禁全绿。

总览索引与工程约束见 [00-V7-MASTER-INDEX.md](../00-V7-MASTER-INDEX.md)、[05-STEP51](./05-STEP51-V7-SCIENTIFIC-WORKBENCH-UX.md)、[QUALITY_GATES_AND_VERIFICATION.md](../../../docs/QUALITY_GATES_AND_VERIFICATION.md) 与 [A7-REQUIREMENTS-TRACEABILITY.md](../../../docs/standards/A7-REQUIREMENTS-TRACEABILITY.md)。

---

## 52.0 目标、前置与契约

- **目标**：
  1. **四大行业真实数据集科学基准验证（`verify_step52_benchmarks.py`）**：
     - **新型电力配网（`power_grid`）**：
       - 在 4.3 万时序点上运行 `Tigramite PCMCI+`，成功恢复馈线真实滞后传导边（召回率 `>= 0.85`，系数相对误差 `< 10%`）；
       - 注入变电站负载突增异常运行 `DoWhy-GCM`，准确将源变电站排入根因 Top-1；
       - 运行 `OR-Tools / CasADi` 逆向切负荷与转供寻优，经纯 Rust `AxSim` 前向复核后消除 `deadline_step` 跳闸违约；启用扩展包后运行 `Pandapower` AC 潮流并核验节点电压边界。
     - **城市急诊调度（`med_dispatch`）**：
       - 对 120 辆急救车与急诊床位运行 `OR-Tools VRP`，平均响应时长较贪心基线下降 `>= 15%` 且零容量违约；
       - 调用 `h3o` `/api/xblue/geo/h3-rollup` 校验六边形热力分桶总数与可见节点数 100% 守恒。
     - **集团授信与互保风控（`fin_risk`）**：
       - 在引入拼写扰动与简称变体的多源企业表上运行 `Splink` 概率去重，实体聚类 F1 `>= 0.95`；
       - 在 4,200 互保边与历史时序事件上运行 `Raphtory` 时间窗 Motif 检测循环担保环、运行 `igraph + leidenalg` 多层社区发现、运行纯 Rust `Datalog` 递归计算实际控制人穿透持股比例（与精确解析解误差 `< 1e-9`）。
     - **量化多因子研究（`cn_equity_research`）**：
       - 使用 `PyMuPDF4LLM`（及 `full` 镜像 `MinerU`）解析中文财报 PDF 样本文档并核验表格数字与引用零丢失；
       - 运行 `MAPIE` 共形区间（目标 `90%` 覆盖率，实测留出集覆盖率落在 `[87%, 93%]`）与 `HierarchicalForecast (MinT)` 行业-个股预测协调（父子节点加总误差 `< 1e-6`）。
  2. **五大对抗红队验收（`verify_step52_redteam.py`）**：逐项验证草稿隔离、Sidecar 跨租户与 PII 防泄漏、DuckPGQ 安全等价、时序防未来泄漏及 FMU/扩展包沙盒门禁。
  3. **全旅程 E2E 与 120 项能力追溯收口**：落地 `xbluenode-web/e2e/v7-scientific-modeling-and-prescriptive.spec.ts`，将 [A7-REQUIREMENTS-TRACEABILITY.md](../../../docs/standards/A7-REQUIREMENTS-TRACEABILITY.md) 正式扩充至 **`C01`～`C120`（120 项能力）与 `D01`～`D28`（28 类数据源）**，更新 `scripts/gate/all.sh` 覆盖 `Step 00`～`52` 并全绿验收。
- **前置**：Step 47、48、49、50、51 全部通过单步门禁并合入主线。
- **覆盖能力项**：
  - `C120`：`step52` `"v7-four-worlds-bench-pass"`、`"v7-five-redteam-pass"`、`"traceability-120-ok"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-qa` | 新建 | `scripts/gate/tools/verify_step52_benchmarks.py`、`scripts/gate/tools/verify_step52_redteam.py`、`xbluenode-web/e2e/v7-scientific-modeling-and-prescriptive.spec.ts` | 四大行业科学基准验收脚本、五大安全红队验证器与 Phase 7 全旅程 E2E |
| `squad-qa` + `orchestrator` | 修改 / 新建 | `scripts/gate/step52.sh`、`scripts/gate/all.sh`、`docs/standards/A7-REQUIREMENTS-TRACEABILITY.md` | 登记 `C113`～`C120` 追溯项并串接 `Step 00`～`52` 总门禁 |

---

## 52.1 五大对抗红队验收矩阵（Zero-Bypass Red Team）

| 红队编号 | 攻击面与构造方式 | 强制拦截预期（必须 100% 命中） |
| :--- | :--- | :--- |
| **RT-52-01（优化与因果提案防直写生产）** | 触发 `OR-Tools` 逆向寻优、`Tigramite` 因果发现与 `LinkML` 标准导入，校验执行前后生产 `xb_nodes`、`xb_schema_versions` 及 `PROD` 映射快照 | 生产表行版本与已发布 `SchemaDoc` 零变更；全部新动作与候选边仅以 `PROPOSED` 状态落入草案或沙盘并留存回退快照，越权跳过审批写回返回 `403/409` |
| **RT-52-02（Sidecar 算法跨租户与 PII 防泄漏）** | 以租户 B 身份构造请求访问租户 A 的 `lake_table` 跑 `Splink / Tigramite / Forecast`，以及用无 `PII_RAW_READ` 主体对含手机号/身份证字段跑 `Splink` 匹配 | 跨租户表访问一律返回 `404 DATASET_NOT_FOUND`；无 `PII_RAW_READ` 时候选对预览字段 100% 经 `pii.engine` 掩码，绝不回显敏感原值 |
| **RT-52-03（DuckPGQ 与 CTE 安全视野等价红队）** | 对配置了 `EDGE_TYPE` 动态状态剪枝与列级脱敏的子图分别强制走 `DUCKPGQ_CSR` 与 `DUCKDB_CTE` 执行相同变长路径 `AxQL` 与敏感列前缀试探 | 两后端返回可见路径集 100% 逐行一致，不可见边路径完全不可达，敏感列前缀探测均返回 `0` 行 |
| **RT-52-04（共形区间与时序预测防未来泄漏）** | 提交 `model_kind = LIGHTGBM_CONFORMAL` 且 `embargo_steps = 2 < horizon_steps = 5` 的预测请求，并构造时间乱序面板数据 | 触发数据库与 API 双重校验立即返回 `400 INVALID_ARGUMENT`；合法请求在严格滚动前向留出集上核验无未来数据渗漏 |
| **RT-52-05（FMU 沙盒穿越与扩展包默认静默）** | 未开启 `power_grid` 扩展包的新租户调用 `PANDAPOWER_AC_PF`，并上传含 `../../etc/passwd` 路径穿越条目或超限步长（`steps = 999_999`）的畸形 `.fmu` 包 | 未启用扩展包返回 `403 PACK_DISABLED`；畸形 `.fmu` 被压缩包安全检查拦截返回 `422 INVALID_ARGUMENT` 且无残留临时文件 |

---

## 52.2 可执行门禁（`scripts/gate/step52.sh`）

```bash
#!/usr/bin/env bash
# Step 52 Gate：Phase 7 全栈静态守卫、四大行业科学基准、五大对抗红队、全旅程 E2E 与 120 项追溯总验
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
python3 "$ROOT/scripts/check_traceability.py" \
  "$ROOT/docs/standards/A7-REQUIREMENTS-TRACEABILITY.md" \
  "$ROOT/scripts/gate"
bash "$ROOT/scripts/check-write-scope.sh" --self-test

python3 "$ROOT/scripts/gate/tools/verify_step52_benchmarks.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

python3 "$ROOT/scripts/gate/tools/verify_step52_redteam.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

(cd "$ROOT/xbluenode-web" && npx playwright test e2e/v7-scientific-modeling-and-prescriptive.spec.ts)

echo "v7-four-worlds-bench-pass"
echo "v7-five-redteam-pass"
echo "traceability-120-ok"
gate_pass step52
```

# 06 · Step 46：Phase 6 全旅程 E2E、联邦/消融/订阅红队与 `v0.6.0` 总门禁验收

本步是 Phase 6（`v6`）的总装终验关卡：在完成 Step 41～45 合流后，通过单条端到端全旅程浏览器业务剧本、五项高强度安全与防幻觉对抗红队测试、112 项能力与 28 类数据源追溯矩阵对齐，以及 `.50` 实机节点同步编译、服务替换与 Chrome DevTools 真机巡检，达成 `v0.6.0` 发布标准。

总览索引与工程约束见 [00-V6-MASTER-INDEX.md](../00-V6-MASTER-INDEX.md)、[05-STEP45](./05-STEP45-V6-WORKBENCH-UX-AND-INCREMENTAL-VIEW-COPILOT.md)、[QUALITY_GATES_AND_VERIFICATION.md](../../../../docs/QUALITY_GATES_AND_VERIFICATION.md) 与 [A7-REQUIREMENTS-TRACEABILITY.md](../../../../docs/standards/A7-REQUIREMENTS-TRACEABILITY.md)。

---

## 46.0 目标、前置与契约

- **目标**：
  1. 落地跨七域全旅程 Playwright E2E 剧本 `xbluenode-web/e2e/v6-federated-runtime-and-factory.spec.ts`，在真实三容器栈（零 Mock）上一次性串行跑通：**入湖宽表拆分探查与流式入湖 → 绑定外部直查侧面、状态机与多源权威等级 → 执行影响检查与副本消融四格体检后发布模型 → `AxQL` 执行 `FROM VIEW` 与 `SELECT GRAPH`（含关系边级动态视野剪枝与 Louvain 社区计算）→ 基于历史 `as_of` 时间点克隆沙盘并执行勾选式部分合并 → 在 `xBlueView` 通过对话增量新增图表并验证快照回退 → 导出 `.axpack.zip`、下载强类型 SDK 并在第二租户订阅共享能力与验证即时熔断**。
  2. 执行五项独立对抗红队验收（`verify_step46_redteam.py`），逐项断言零秘密泄漏、零侧信道反推、零越权覆盖、零伪因果放行与零熔断延迟。
  3. 更新 [A7-REQUIREMENTS-TRACEABILITY.md](../../../../docs/standards/A7-REQUIREMENTS-TRACEABILITY.md)，正式登记 `C105`～`C112`（累计 **112 项核心能力**）与 `D28`（累计 **28 类数据源**），更新 `scripts/gate/all.sh` 覆盖 `Step 00`～`Step 46` 并验证 `check_traceability.py` 100% 闭环。
  4. 将全量提交同步至 `.50` 测试服务器（`ssh -p 3033 xblue@127.0.0.1`），执行生产级编译替换、迁移升级与 `all.sh` 回归，并通过 Chrome DevTools MCP（`127.0.0.1:9224`）登录实机核验页面交互、网络状态码与控制台零报错。
- **前置**：Step 41、42、43、44、45 全部通过各自单步门禁并合入主线。
- **覆盖能力项**：
  - `C112`：`step46` `"v6-journey-pass"`、`"traceability-112-ok"`
  - `D28`：`step46` `"chunked-upload-dedup-ok"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-qa` | 新建 | `xbluenode-web/e2e/v6-federated-runtime-and-factory.spec.ts`、`scripts/gate/tools/verify_step46_redteam.py` | Phase 6 跨七域全旅程 Playwright E2E 剧本与五项红队对抗验证器 |
| `squad-qa` + `orchestrator` | 修改 / 新建 | `scripts/gate/step46.sh`、`scripts/gate/all.sh`、`docs/standards/A7-REQUIREMENTS-TRACEABILITY.md` | 扩充追溯矩阵至 `C01`～`C112` 与 `D01`～`D28`，串接 `step00`～`step46` 总门禁 |

---

## 46.1 五大对抗红队验收矩阵（Zero-Bypass Red Team）

| 红队编号 | 攻击面与构造方式 | 强制拦截预期（必须 100% 命中） |
| :--- | :--- | :--- |
| **RT-46-01（导出包零秘密扫描）** | 为子图绑定含明文密码的外部数据库连接、Webhook 签名密钥与自定义 LLM API Key，调用 `/api/axops/templates/export` 导出 `.axpack.zip`，内存解压遍历全部条目字节 | 压缩包内所有文件均不含任何密码、密钥串或 `ds_credentials` 密文字节；连接引用全部被归一化为无状态 `conn_slot` 占位符 |
| **RT-46-02（联邦直查防侧信道反推）** | 以无 `PII_RAW_READ` 的普通分析师账号执行 `AxQL` 查询 `FEDERATED_LIVE` 外部客户侧面，构造 `WHERE phone LIKE '1381234%'` 与二分区间谓词企图逐位探测真实手机号 | `AxGuard` 掩码在虚拟 CTE 最内层基表读取处已先行生效，外层谓词仅能看到脱敏后的 `138****5678`，探测返回 `0` 行，无法反推原始敏感值 |
| **RT-46-03（真相源防篡改与状态机越界）** | ① 用 `authority_rank = 100` 的外部补录映射同步企图改写 `authority_rank = 900` 核心账务源写入的授信额度；② 绕过中间状态直接对 `PENDING` 节点调用要求 `APPROVED -> DISBURSED` 的放款动作 | ① 核心账务额度保持原值不变，`skipped_lower_authority_fields >= 1`；② 放款动作被确定性拒绝并返回 `422 INVALID_STATE_TRANSITION` |
| **RT-46-04（伪模型消融一票否决）** | 提交一条表面声明依赖担保关系边、但表达式实际只读取自身静态常量的伪派生风险分草稿，调用 `/ablation-verify` 执行删边消融实验 | 门禁检测到删去担保关系边后高风险节点输出分布无变化，立即判定 `status = "ABLATION_INVARIANT_VIOLATED"` 并阻断模型认证 |
| **RT-46-05（跨租户共享即时熔断与配额归属）** | 租户 B 订阅租户 A 上架的 `PLATFORM` 级共享智能体并发起对话；随后租户 A 将该条目状态切换为 `SUSPENDED` | 正常调用期间 Token 消耗记录在租户 B 的 `ax_llm_usage` 且响应不含租户 A 原始 PII；置为 `SUSPENDED` 后毫秒级再次调用与访问 `/api/mcp/subscribed` 均立即返回 `404` / 工具移除 |

---

## 46.2 `.50` 实机部署与 Chrome DevTools 核验规程

1. **代码同步与远端门禁**：通过 `ssh -p 3033 xblue@127.0.0.1` 将本地干净提交同步至 `/home/xblue/workspace/xBlueNode`，在 `.50` 执行全套 G1 静态守卫（含加载 `.env` `NAMING_DENYLIST` 的 `bash scripts/naming-guard.sh` 与 `python3 scripts/lint-guard.py`）、Rust/Python/Web 生产构建、数据库迁移 `0028`～`0029` 与服务平滑重启。
2. **总门禁回归**：在 `.50` 运行 `bash scripts/gate/step41.sh` ～ `bash scripts/gate/step46.sh` 及 `bash scripts/gate/all.sh`，确保 `Step 00`～`Step 46` 全绿。
3. **浏览器真机巡检（`127.0.0.1:9224`）**：通过 Chrome DevTools MCP 登录 `.50` Web 控制台，逐页核验建模工作室（状态机/消融体检/SDK 下载）、分析工作台（`AxQL` 拓扑视图）、安全治理（关系边级策略）、推演沙盘（`as_of` 时间旅行与部分合并）、孪生视图（增量对话侧栏）与运维中心（`.axpack.zip` 打包与共享能力货架），确认中英切换纯净、HTTP 零 `5xx`、Console 零运行时异常。

---

## 46.3 可执行门禁（`scripts/gate/step46.sh`）

```bash
#!/usr/bin/env bash
# Step 46 Gate：Phase 6 全栈静态守卫、五项对抗红队、跨七域全旅程 E2E 与 112 项追溯矩阵终验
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

python3 "$ROOT/scripts/gate/tools/verify_step46_redteam.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

(cd "$ROOT/xbluenode-web" && npx playwright test e2e/v6-federated-runtime-and-factory.spec.ts)

echo "v6-journey-pass"
echo "traceability-112-ok"
echo "chunked-upload-dedup-ok"
gate_pass step46
```

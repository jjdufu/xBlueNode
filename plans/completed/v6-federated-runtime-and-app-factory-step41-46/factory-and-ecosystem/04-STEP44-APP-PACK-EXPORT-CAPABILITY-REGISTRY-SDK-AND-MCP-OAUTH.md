# 04 · Step 44：子图全要素应用包导出、受控共享仓库、强类型 SDK 生成、看板增量助手与 MCP OAuth

本步打通从领域模型到生产业务应用分发与外部集成的应用工厂闭环：
1. **子图全要素脱敏打包与离线导入（`.axpack.zip`）**：将子图模型、映射、指标/保存查询/`Data API`、`AxFlow`、`xBlueView` 看板、`AxAgent`、黄金问答集与可选脱敏样本数据一键封装为带 SHA-256 校验清单的归档包，物理剥离全部凭证秘密；
2. **两级受控共享能力仓库（Capability Registry）**：支持在 `TENANT`（租户内）与 `PLATFORM`（跨租户审核上架）两级作用域发布与订阅应用包、实时共享智能体（调用方承担模型配额）与零复制只读超图知识库，并通过 `/api/mcp/subscribed` 聚合暴露当前主体已订阅工具且支持即时下架熔断；
3. **零依赖强类型领域客户端代码生成（Typed Client SDK）**：从已发布 `SchemaDoc` 与 `ActionSpec` 确定性生成零第三方运行时重依赖的 TypeScript 与 Python 客户端代码；
4. **MCP OAuth 2.0 PKCE、看板增量对话改稿与智能体防过期重读**：为 `/api/mcp` 补齐标准 OAuth 2.0 动态授权端点与 `S256` PKCE 流程；为 `xBlueView` 新增带快照回退点的单组件增量对话改稿接口；在 `AxAgent` 扩充 `RERANK` 重排模型用途槽位并强制执行写动作前 `row_version` 重读校验。

总览索引与工程约束见 [00-V6-MASTER-INDEX.md](../00-V6-MASTER-INDEX.md)、[IRON_RULES.md](../../../../IRON_RULES.md)、[API_CONTRACT.md](../../../../docs/API_CONTRACT.md) 与 [A4-API-CONTRACT-INDEX.md](../../../../docs/standards/A4-API-CONTRACT-INDEX.md)。

---

## 44.0 目标、前置与契约

- **目标**：
  1. 在 L25 先行契约 PR 落地迁移 `0029_pack_registry_and_sync_compensation.sql`，补齐动作外部同步状态列、事务外发表新主题、两级共享仓库与订阅表、看板增量快照表、MCP OAuth PKCE 授权码表、`RERANK` 模型用途约束与新增审计动作枚举。
  2. 新增 `POST /api/axops/templates/export {subgraph_slug, include_sample_rows?: bool, max_sample_rows?: u32}`（`OPS_ADMIN` → `application/zip`）：提取指定子图的 `SchemaDoc`、`MappingSpec[]`（将 `connection_id / live_connection_id` 替换为符号槽位 `conn_slot`，物理剥离 `ds_credentials` 一切字段）、关联 `MetricDef[] / SavedQuery[] / DataApi[] / AxFlow[] / Chart[] / Dashboard[] / AgentSpec[] / CompetencySuite[]` 及经 `AxGuard` 默认脱敏的可选 Parquet 样本表，生成含逐文件 SHA-256 的 `manifest.json` 并打包为 `<slug>-v<ver>.axpack.zip`；配套提供 `POST /api/axops/templates/import`（`OPS_ADMIN`，支持 `dry_run: true` 连接槽位绑定规划与一键安装）。
  3. 新增两级受控共享能力仓库接口组（`/api/axops/registry/*`）：
     - `APP_PACK`：订阅方一键克隆至独立演练或开发子图，数据与源租户完全隔离；
     - `LIVE_AGENT`：订阅方经平台代理调用发布方已锁定 `PROD` 智能体版本，发布方实时数据不出域、PII 默认掩码，大模型 Token 用量计入**调用方租户** `ax_llm_usage`；
     - `KNOWLEDGE_BASE`：通过受控 `SECURITY DEFINER` 检索引擎对已授权共享文档集执行向量+关键词混合召回与 `[文N]` 脱敏片段返回，免跨租户复制底层向量表；
     - 发布方或平台管理员将条目置为 `SUSPENDED / UNLISTED` 后，所有跨租户订阅调用与 `/api/mcp/subscribed` 聚合工具列表在单次请求内即时熔断失效。
  4. 新增 `GET /api/xblue/subgraphs/{slug}/sdk/{lang}`（`DATA_READ`，`lang ∈ {typescript, python}`）：基于目标子图最新已发布 `SchemaDoc`（节点属性、指标、关系边与 `ActionSpec` 入参/返回契约）确定性渲染单文件零外部重依赖客户端（TypeScript 基于原生 `fetch`，Python 基于标准库 `urllib.request` + `dataclasses` + `typing`），内建乐观锁 `expected_row_version` 与幂等键 `idempotency_key` 参数。
  5. 新增标准 MCP OAuth 2.0 PKCE 接入链路：`GET /.well-known/oauth-authorization-server`、`POST /api/auth/mcp-oauth/authorize`（已登录会话签发 10 分钟有效、`S256` 绑定的单次授权码）与 `POST /api/auth/mcp-oauth/token`（校验 `code_verifier` 后签发限定 `MCP_CALL` 作用域的 `axp_` 令牌）。
  6. 新增 `POST /api/xblueview/dashboards/{id}/copilot {prompt, focused_widget_id?}`（`VIEW_EDIT` → `ViewCopilotPatchResult`）：模型通过 JSON Schema 受限解码（`temperature = 0.0`）输出结构化增量补丁 `DashboardPatchOp`（`ADD_WIDGET | UPDATE_WIDGET | REMOVE_WIDGET | REFLOW_LAYOUT`）；写库前强制对涉及的 SQL 执行 `sql_guard` AST 校验与试跑，自动向 `xv_dashboard_snapshots` 保存变更前完整看板快照，并支持 `POST /api/xblueview/dashboards/{id}/snapshots/{snap_id}/restore` 一键回退。
  7. 扩充 `LlmPurpose::Rerank`（`RERANK`）：在 `AxAgent` 混合知识检索（`pgvector` + 全文检索 RRF 粗排 Top-24）后，若当前租户配置了启用状态的 `RERANK` 提供方，则调用标准 `/v1/rerank`（或受限排序 Schema）精排 Top-K 文档块；同时在 `axpoint-agent` 执行任何绑定 `OBJECT_ACTION` 的写工具前，强制实时重读目标节点当前 `row_version` 与 `StateMachineSpec` 当前状态，若与会话上下文快照不一致则中断写调用并返回冲突刷新提示。
- **前置**：L25 先行契约 PR 已合入。
- **覆盖能力项**：
  - `C110`：`step44` `"axpack-export-strips-secrets"`、`"registry-subscribe-and-revoke"`
  - `C111`：`step44` `"typed-sdk-ts-py-compile"`、`"mcp-oauth-pkce-ok"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `orchestrator`（L25） | 新建 | `deploy/migrations/0029_pack_registry_and_sync_compensation.sql` | 动作同步补偿列、外发表新主题、两级共享仓库与订阅表、看板快照表、MCP OAuth 授权码表与 `RERANK` 用途扩展 |
| `squad-domain-agent` | 修改 / 新建 | `axpoint-core/crates/axpoint-llm/src/router.rs`、`axpoint-core/crates/axpoint-agent/src/{rag.rs,runtime.rs}` | `RERANK` 精排路由与降级回退、写动作执行前目标节点 `row_version` 强制重读校验 |
| `squad-domain-agent` | 修改 / 新建 | `axpoint-core/crates/axpoint-db/src/{ops_repo/,agent_repo/,view_repo.rs,tokens.rs}` | `.axpack.zip` 资产抽取与导入事务、共享仓库 RLS 与跨租户受控读取、看板快照存取、PKCE 授权码核销 |
| `squad-domain-agent` | 修改 / 新建 | `axpoint-core/crates/axpoint-server/src/{ops/pack_archive.rs,ops/sdk_codegen.rs,view/copilot.rs,routes/axops.rs,routes/mcp.rs,routes/xblueview.rs,routes/axagent.rs}`、`axpoint-core/crates/axpoint-server/tests/step44_pack_registry_sdk_and_oauth.rs` | 归档脱敏打包器、TS/Python SDK 代码生成器、看板增量助手、`/api/mcp/subscribed`、MCP OAuth 2.0 PKCE 与集成测试 |
| `squad-qa` | 新建 | `scripts/gate/step44.sh` | 验证导出包零秘密字节、跨租户订阅与即时熔断、生成 SDK 静态类型编译通过、PKCE 换令牌及看板快照回退 |

---

## 44.1 数据库迁移（`deploy/migrations/0029_pack_registry_and_sync_compensation.sql`）

```sql
-- 0029_pack_registry_and_sync_compensation.sql：
-- 1) ax_action_log 外部流程同步补偿状态列与 ax_outbox 动作联动主题扩展（支撑 Step 43）
-- 2) 两级受控共享能力仓库（ax_shared_listings / ax_shared_subscriptions）
-- 3) xBlueView 看板增量编辑快照表（xv_dashboard_snapshots）
-- 4) MCP OAuth 2.0 PKCE 一次性授权码表（sec_mcp_oauth_codes）
-- 5) RERANK 模型用途扩展与新增安全审计动作约束

ALTER TABLE ax_action_log
    ADD COLUMN IF NOT EXISTS sync_status TEXT NOT NULL DEFAULT 'NOT_APPLICABLE'
        CHECK (sync_status IN ('NOT_APPLICABLE', 'PENDING_EXT_SYNC', 'SYNCED', 'EXT_SYNC_FAILED')),
    ADD COLUMN IF NOT EXISTS sync_flow_run_id UUID REFERENCES ax_flow_runs(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS sync_error TEXT;

CREATE INDEX IF NOT EXISTS idx_ax_action_log_sync_failed
    ON ax_action_log (tenant_id, created_at DESC)
    WHERE sync_status = 'EXT_SYNC_FAILED';

ALTER TABLE ax_outbox DROP CONSTRAINT IF EXISTS ax_outbox_topic_check;
ALTER TABLE ax_outbox ADD CONSTRAINT ax_outbox_topic_check CHECK (
    topic IN (
        'dataset.synced', 'node.metrics_changed', 'node.upserted', 'approval.decided',
        'sim.applied', 'alert.opened', 'alert.resolved', 'export.finished',
        'object.action_triggered', 'action.sync_failed'
    )
);

ALTER TABLE ax_llm_providers DROP CONSTRAINT IF EXISTS ax_llm_providers_purposes_check;
ALTER TABLE ax_llm_providers ADD CONSTRAINT ax_llm_providers_purposes_check CHECK (
    purposes <@ ARRAY['CHAT', 'EMBED', 'NL2SQL', 'EXTRACT', 'AGENT', 'SUMMARIZE', 'RERANK']::TEXT[]
);

ALTER TABLE ax_user_llm_preferences DROP CONSTRAINT IF EXISTS ax_user_llm_preferences_purpose_check;
ALTER TABLE ax_user_llm_preferences ADD CONSTRAINT ax_user_llm_preferences_purpose_check CHECK (
    purpose IN ('CHAT', 'EMBED', 'NL2SQL', 'EXTRACT', 'AGENT', 'SUMMARIZE', 'RERANK')
);

CREATE TABLE IF NOT EXISTS ax_shared_listings (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id       TEXT NOT NULL,
    slug            TEXT NOT NULL CHECK (slug ~ '^[a-z][a-z0-9_-]{2,62}$'),
    asset_kind      TEXT NOT NULL CHECK (asset_kind IN ('APP_PACK', 'LIVE_AGENT', 'KNOWLEDGE_BASE')),
    target_ref      TEXT NOT NULL,
    target_version  INT NOT NULL DEFAULT 1,
    visibility      TEXT NOT NULL DEFAULT 'TENANT' CHECK (visibility IN ('TENANT', 'PLATFORM')),
    review_status   TEXT NOT NULL DEFAULT 'APPROVED'
                    CHECK (review_status IN ('PENDING_REVIEW', 'APPROVED', 'SUSPENDED', 'UNLISTED')),
    title           TEXT NOT NULL,
    summary         TEXT NOT NULL DEFAULT '',
    manifest_json   JSONB NOT NULL DEFAULT '{}'::jsonb,
    bundle_relpath  TEXT,
    bundle_sha256   TEXT,
    published_by    UUID,
    reviewed_by     UUID,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, slug)
);
CREATE INDEX IF NOT EXISTS idx_ax_shared_listings_platform
    ON ax_shared_listings (visibility, review_status, updated_at DESC);

CREATE TABLE IF NOT EXISTS ax_shared_subscriptions (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id       TEXT NOT NULL,
    listing_id      UUID NOT NULL REFERENCES ax_shared_listings(id) ON DELETE CASCADE,
    enabled         BOOLEAN NOT NULL DEFAULT TRUE,
    alias_slug      TEXT NOT NULL CHECK (alias_slug ~ '^[a-z][a-z0-9_-]{2,62}$'),
    created_by      UUID,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, listing_id),
    UNIQUE (tenant_id, alias_slug)
);

-- 跨租户只读发现已审核上架的 PLATFORM 级共享条目（严格过滤未审核或已下架资产，绝不暴露凭证）
CREATE OR REPLACE FUNCTION ax_list_platform_registry()
RETURNS TABLE (
    id UUID, publisher_tenant_id TEXT, slug TEXT, asset_kind TEXT,
    target_version INT, title TEXT, summary TEXT, manifest_json JSONB, updated_at TIMESTAMPTZ
)
LANGUAGE sql SECURITY DEFINER SET search_path = public AS $$
    SELECT l.id, l.tenant_id, l.slug, l.asset_kind,
           l.target_version, l.title, l.summary, l.manifest_json, l.updated_at
      FROM ax_shared_listings l
     WHERE l.visibility = 'PLATFORM' AND l.review_status = 'APPROVED';
$$;

CREATE TABLE IF NOT EXISTS xv_dashboard_snapshots (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id       TEXT NOT NULL,
    dashboard_id    UUID NOT NULL REFERENCES xv_dashboards(id) ON DELETE CASCADE,
    reason          TEXT NOT NULL DEFAULT 'COPILOT_PATCH',
    snapshot_json   JSONB NOT NULL,
    created_by      UUID,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_xv_dashboard_snapshots_dash
    ON xv_dashboard_snapshots (tenant_id, dashboard_id, created_at DESC);

CREATE TABLE IF NOT EXISTS sec_mcp_oauth_codes (
    code_hash       TEXT PRIMARY KEY,
    tenant_id       TEXT NOT NULL,
    user_id         UUID NOT NULL REFERENCES sec_users(id) ON DELETE CASCADE,
    client_id       TEXT NOT NULL,
    redirect_uri    TEXT NOT NULL,
    code_challenge  TEXT NOT NULL,
    scopes          TEXT[] NOT NULL DEFAULT ARRAY['MCP_CALL']::TEXT[],
    expires_at      TIMESTAMPTZ NOT NULL,
    consumed_at     TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_sec_mcp_oauth_codes_exp
    ON sec_mcp_oauth_codes (expires_at) WHERE consumed_at IS NULL;

ALTER TABLE sec_audit_logs DROP CONSTRAINT IF EXISTS sec_audit_logs_action_check;
ALTER TABLE sec_audit_logs ADD CONSTRAINT sec_audit_logs_action_check CHECK (
    action IN (
        'LOGIN','LOGOUT','TOKEN_ISSUE','TOKEN_REVOKE','QUERY_SQL','ASK_DATA','RAG_ASK',
        'DATA_SYNC','FILE_UPLOAD','SCHEMA_PUBLISH','FLOW_RUN','APPROVAL_DECIDE',
        'MCP_CALL','AGENT_CHAT','SIM_APPLY','EXPORT_FILE','SHARE_CREATE','SHARE_ACCESS',
        'POLICY_CHANGE','BACKUP_RUN','TEMPLATE_INSTALL','BUILDER_MCP_MUTATE',
        'TRIAL_TEMPLATE_CLONE','STUDIO_SNAPSHOT_RESTORE','IM_ACCOUNT_BIND',
        'CHART_PUBLISH','OBJECT_ACTION_INVOKE','TRIAL_TICK_CERTIFY','HARNESS_VERIFY_RUN',
        'PACK_STATE_CHANGE','SCORE_MODEL_PROMOTE','SIM_REPLAY_RUN',
        'PACK_EXPORT','PACK_IMPORT','REGISTRY_PUBLISH','REGISTRY_SUBSCRIBE','REGISTRY_REVOKE',
        'VIEW_COPILOT_PATCH','MCP_OAUTH_GRANT','ACTION_SYNC_RETRY'
    )
);

SELECT ax_enable_tenant_rls(t) FROM unnest(ARRAY[
    'ax_shared_listings', 'ax_shared_subscriptions', 'xv_dashboard_snapshots', 'sec_mcp_oauth_codes'
]::regclass[]) AS t;

GRANT SELECT, INSERT, UPDATE, DELETE ON
    ax_shared_listings, ax_shared_subscriptions, xv_dashboard_snapshots, sec_mcp_oauth_codes
TO axpoint_app;
GRANT EXECUTE ON FUNCTION ax_list_platform_registry() TO axpoint_app;
```

---

## 44.2 `.axpack.zip` 脱敏归档格式与 SDK 代码生成规范

### 1. `.axpack.zip` 标准目录结构与零秘密铁律
- `manifest.json`：包含 `format_version: 1`、`subgraph_slug`、`schema_version`、`exported_at`、`connection_slots: [{slot_name, connector_type, required_tables}]`、`files: [{path, sha256, bytes}]`；
- `schema.json`、`mappings.json`、`analytics/{metrics,saved_queries,data_apis}.json`、`flows/*.json`、`views/{charts,dashboards}.json`、`agents/*.json`、`competency_suites.json`、`samples/*.parquet`（可选）；
- **物理零秘密扫描门禁**：打包器从不查询 `ds_credentials` 表，且在写出归档前对所有 JSON 键值执行秘密特征扫描（拒绝含 `password`、`secret`、`private_key`、`bearer `、`sk-`、`axp_` 的连接配置字面量），一旦命中立即中止导出并返回 `500 SECRET_LEAK_GUARD_TRIPPED`。

### 2. 强类型领域客户端 SDK 生成契约（`sdk_codegen.rs`）
- **TypeScript（`GET /api/xblue/subgraphs/{slug}/sdk/typescript`）**：生成严格类型接口（如 `export interface CreditCustomerNode`、`export interface FreezeCreditInput`）与 `createSubgraphClient({ baseUrl, token })` 工厂函数，零 `any`、零第三方 npm 依赖，直接通过 `tsc --strict --noEmit` 校验；
- **Python（`GET /api/xblue/subgraphs/{slug}/sdk/python`）**：生成 `from __future__ import annotations` + `@dataclass(frozen=True, slots=True)` 领域对象与 `SubgraphClient` 类，直接通过 `mypy --strict` 校验。

---

## 44.3 可执行门禁（`scripts/gate/step44.sh`）

```bash
#!/usr/bin/env bash
# Step 44 Gate：.axpack.zip 零秘密打包回环、两级共享仓库与即时熔断、TS/Python SDK 严格类型校验与 MCP OAuth PKCE 验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/lint-guard.py"
python3 "$ROOT/scripts/hallucination-guard.py"
(cd "$ROOT/axpoint-core" && cargo test --test step44_pack_registry_sdk_and_oauth --locked)

python3 "$ROOT/scripts/gate/tools/verify_step44_factory_and_sdk.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN" \
  --tsc-bin "$ROOT/xbluenode-web/node_modules/.bin/tsc"

gate_pass step44
```

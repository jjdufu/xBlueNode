-- 0029_pack_registry_and_sync_compensation.sql：
-- 1) ax_action_log 外部流程同步补偿状态列与 ax_outbox 动作联动主题扩展（支撑 Step 43）
-- 2) 两级受控共享能力仓库（ax_shared_listings / ax_shared_subscriptions）及跨租户受控 SECURITY DEFINER 函数
-- 3) xBlueView 看板增量编辑快照表（xv_dashboard_snapshots）
-- 4) MCP OAuth 2.0 PKCE 一次性授权码表（sec_mcp_oauth_codes）与核销函数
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
    target_ref TEXT, target_version INT, visibility TEXT, review_status TEXT,
    title TEXT, summary TEXT, manifest_json JSONB, bundle_sha256 TEXT, updated_at TIMESTAMPTZ
)
LANGUAGE sql SECURITY DEFINER SET search_path = public AS $$
    SELECT l.id, l.tenant_id, l.slug, l.asset_kind,
           l.target_ref, l.target_version, l.visibility, l.review_status,
           l.title, l.summary, l.manifest_json, l.bundle_sha256, l.updated_at
      FROM ax_shared_listings l
     WHERE l.visibility = 'PLATFORM' AND l.review_status = 'APPROVED'
     ORDER BY l.updated_at DESC;
$$;

-- 按调用方租户与条目 ID 实时校验共享条目可见性（下架/挂起毫秒级即时熔断）
CREATE OR REPLACE FUNCTION ax_get_accessible_shared_listing(p_listing_id UUID, p_caller_tenant TEXT)
RETURNS TABLE (
    id UUID, publisher_tenant_id TEXT, slug TEXT, asset_kind TEXT,
    target_ref TEXT, target_version INT, visibility TEXT, review_status TEXT,
    title TEXT, summary TEXT, manifest_json JSONB, bundle_relpath TEXT, bundle_sha256 TEXT, updated_at TIMESTAMPTZ
)
LANGUAGE sql SECURITY DEFINER SET search_path = public AS $$
    SELECT l.id, l.tenant_id, l.slug, l.asset_kind,
           l.target_ref, l.target_version, l.visibility, l.review_status,
           l.title, l.summary, l.manifest_json, l.bundle_relpath, l.bundle_sha256, l.updated_at
      FROM ax_shared_listings l
     WHERE l.id = p_listing_id
       AND (
           (l.tenant_id = p_caller_tenant AND l.review_status = 'APPROVED')
           OR (l.visibility = 'PLATFORM' AND l.review_status = 'APPROVED')
       );
$$;

-- 跨租户零复制知识库订阅检索（强制校验订阅有效与条目 APPROVED 状态，仅返回段落文本与文档标题）
CREATE OR REPLACE FUNCTION ax_search_subscribed_knowledge(
    p_listing_id UUID,
    p_caller_tenant TEXT,
    p_query TEXT,
    p_limit INT
)
RETURNS TABLE (
    para_id UUID,
    doc_id UUID,
    doc_title TEXT,
    seq_no INT,
    content TEXT,
    pii_spans JSONB
)
LANGUAGE sql SECURITY DEFINER SET search_path = public AS $$
    SELECT p.id, p.doc_id, d.title, p.seq_no, p.content, COALESCE(p.pii_spans, '[]'::jsonb)
      FROM ax_shared_subscriptions s
      JOIN ax_shared_listings l ON l.id = s.listing_id
      JOIN hg_docs d ON d.tenant_id = l.tenant_id
      JOIN hg_paras p ON p.doc_id = d.id AND p.tenant_id = l.tenant_id
     WHERE s.listing_id = p_listing_id
       AND s.tenant_id = p_caller_tenant
       AND s.enabled = TRUE
       AND l.asset_kind = 'KNOWLEDGE_BASE'
       AND l.review_status = 'APPROVED'
       AND (l.tenant_id = p_caller_tenant OR l.visibility = 'PLATFORM')
       AND (l.target_ref = '*' OR l.target_ref = '' OR d.title ILIKE '%' || l.target_ref || '%' OR d.id::text = l.target_ref)
       AND (p_query = '' OR p.content ILIKE '%' || p_query || '%' OR d.title ILIKE '%' || p_query || '%')
     ORDER BY d.created_at DESC, p.seq_no ASC
     LIMIT GREATEST(1, LEAST(COALESCE(p_limit, 8), 20));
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

-- 一次性原子核销 MCP OAuth 2.0 PKCE 授权码（未登录换令牌入口）
CREATE OR REPLACE FUNCTION ax_consume_mcp_oauth_code(p_code_hash TEXT)
RETURNS TABLE (
    tenant_id TEXT,
    user_id UUID,
    client_id TEXT,
    redirect_uri TEXT,
    code_challenge TEXT,
    scopes TEXT[]
)
LANGUAGE sql SECURITY DEFINER SET search_path = public AS $$
    UPDATE sec_mcp_oauth_codes c
       SET consumed_at = NOW()
     WHERE c.code_hash = p_code_hash
       AND c.consumed_at IS NULL
       AND c.expires_at > NOW()
    RETURNING c.tenant_id, c.user_id, c.client_id, c.redirect_uri, c.code_challenge, c.scopes;
$$;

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

REVOKE ALL ON FUNCTION ax_list_platform_registry() FROM PUBLIC;
REVOKE ALL ON FUNCTION ax_get_accessible_shared_listing(UUID, TEXT) FROM PUBLIC;
REVOKE ALL ON FUNCTION ax_search_subscribed_knowledge(UUID, TEXT, TEXT, INT) FROM PUBLIC;
REVOKE ALL ON FUNCTION ax_consume_mcp_oauth_code(TEXT) FROM PUBLIC;

GRANT EXECUTE ON FUNCTION ax_list_platform_registry() TO axpoint_app;
GRANT EXECUTE ON FUNCTION ax_get_accessible_shared_listing(UUID, TEXT) TO axpoint_app;
GRANT EXECUTE ON FUNCTION ax_search_subscribed_knowledge(UUID, TEXT, TEXT, INT) TO axpoint_app;
GRANT EXECUTE ON FUNCTION ax_consume_mcp_oauth_code(TEXT) TO axpoint_app;

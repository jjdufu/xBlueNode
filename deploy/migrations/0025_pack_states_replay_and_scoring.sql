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

ALTER TABLE xv_charts DROP CONSTRAINT IF EXISTS xv_charts_widget_kind_check;
ALTER TABLE xv_charts ADD CONSTRAINT xv_charts_widget_kind_check CHECK (
    widget_kind IN (
        'KPI_CARD','TABLE','PIVOT_TABLE','LINE_CHART','BAR_CHART','PIE_CHART',
        'SCATTER','SANKEY','HEATMAP','GAUGE','RADAR','GRAPH_TOPOLOGY',
        'MAP','FLOOR_PLAN','SCENE_3D','ALERT_LIST','SIM_COMPARE',
        'ACTION_BUTTON','ACTION_FORM','MARKDOWN_NOTE',
        'RANGE_CANDLESTICK','TRAJECTORY_DRAWDOWN'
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

-- 1.1 扩展流程部署挂起标记以支撑扩展包停用时单事务原子冻结定时/事件触发器（Step 38）
ALTER TABLE ax_flow_deployments
    ADD COLUMN IF NOT EXISTS suspended BOOLEAN NOT NULL DEFAULT FALSE;

CREATE OR REPLACE FUNCTION ax_scheduled_flows()
RETURNS TABLE (tenant_id TEXT, flow_id UUID, version INT, trigger_cfg JSONB, last_run_at TIMESTAMPTZ)
LANGUAGE sql SECURITY DEFINER SET search_path = public AS $$
    SELECT d.tenant_id, d.flow_id, d.version, v.trigger_cfg,
           (SELECT max(r.created_at) FROM ax_flow_runs r WHERE r.flow_id = d.flow_id AND r.trigger_source = 'CRON')
      FROM ax_flow_deployments d
      JOIN ax_flow_versions v ON v.flow_id = d.flow_id AND v.version = d.version
     WHERE d.environment = 'PROD' AND NOT d.suspended AND v.trigger_cfg->>'type' = 'CRON';
$$;

CREATE OR REPLACE FUNCTION ax_event_flows(p_topic TEXT)
RETURNS TABLE (tenant_id TEXT, flow_id UUID, version INT, trigger_cfg JSONB)
LANGUAGE sql SECURITY DEFINER SET search_path = public AS $$
    SELECT d.tenant_id, d.flow_id, d.version, v.trigger_cfg
      FROM ax_flow_deployments d
      JOIN ax_flow_versions v ON v.flow_id = d.flow_id AND v.version = d.version
     WHERE d.environment = 'PROD' AND NOT d.suspended
       AND v.trigger_cfg->>'type' = 'OUTBOX_EVENT' AND v.trigger_cfg->>'topic' = p_topic;
$$;

REVOKE ALL ON FUNCTION ax_scheduled_flows() FROM PUBLIC;
REVOKE ALL ON FUNCTION ax_event_flows(TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION ax_scheduled_flows() TO axpoint_app;
GRANT EXECUTE ON FUNCTION ax_event_flows(TEXT) TO axpoint_app;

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

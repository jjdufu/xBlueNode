-- 0030_prescriptive_causal_and_er.sql：
-- 1) 扩充 GraphAlgo 与 AuditAction 枚举约束（支撑 Phase 7 科学图谱、逆向优化、因果归因、实体解析与预测审计）
-- 2) 新增逆向优化任务与提案表 ax_sim_optimizations
-- 3) 新增因果发现与反事实根因运行表 ax_causal_runs
-- 4) 新增概率实体解析运行表 xb_er_runs 与候选实体对审核表 xb_er_candidates

ALTER TABLE xb_graph_algo_results DROP CONSTRAINT IF EXISTS xb_graph_algo_results_algo_check;
ALTER TABLE xb_graph_algo_results ADD CONSTRAINT xb_graph_algo_results_algo_check CHECK (
    algo IN (
        'DEGREE', 'PAGERANK', 'CONNECTED_COMPONENTS', 'STRONGLY_CONNECTED',
        'WEAKLY_CONNECTED', 'LABEL_PROPAGATION',
        'LOUVAIN', 'BETWEENNESS_CENTRALITY', 'KCORE',
        'LEIDEN_MULTIPLEX', 'TEMPORAL_MOTIF', 'MAX_FLOW_MIN_CUT',
        'HYPERGRAPH_CENTRALITY', 'NESTED_SBM', 'WEIGHTED_BETWEENNESS_APPROX'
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
        'PACK_STATE_CHANGE','SCORE_MODEL_PROMOTE','SIM_REPLAY_RUN',
        'PACK_EXPORT','PACK_IMPORT','REGISTRY_PUBLISH','REGISTRY_SUBSCRIBE','REGISTRY_REVOKE',
        'VIEW_COPILOT_PATCH','MCP_OAUTH_GRANT','ACTION_SYNC_RETRY',
        'SIM_OPTIMIZE_RUN','CAUSAL_RUN','ER_CANDIDATE_DECIDE','ONTOLOGY_IMPORT',
        'FORECAST_RUN','FMU_SIM_RUN'
    )
);

CREATE TABLE IF NOT EXISTS ax_sim_optimizations (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id          TEXT NOT NULL,
    sandbox_id         UUID NOT NULL REFERENCES ax_sandboxes(id) ON DELETE CASCADE,
    name               TEXT NOT NULL,
    solver_kind        TEXT NOT NULL CHECK (solver_kind IN ('ORTOOLS_CPSAT', 'ORTOOLS_VRP', 'HIGHS_MIP', 'SCIP_MINLP', 'CASADI_NMPC')),
    status             TEXT NOT NULL DEFAULT 'PENDING' CHECK (status IN ('PENDING', 'RUNNING', 'OPTIMAL', 'FEASIBLE', 'INFEASIBLE', 'TIMEOUT', 'FAILED')),
    spec_json          JSONB NOT NULL,
    proposed_actions   JSONB NOT NULL DEFAULT '[]'::jsonb,
    objective_value    DOUBLE PRECISION,
    optimality_gap     DOUBLE PRECISION,
    diagnostics_json   JSONB NOT NULL DEFAULT '{}'::jsonb,
    linked_scenario_id UUID REFERENCES ax_sim_scenarios(id) ON DELETE SET NULL,
    duration_ms        INT NOT NULL DEFAULT 0,
    created_by         UUID,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    completed_at       TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS idx_ax_sim_optimizations_sandbox
    ON ax_sim_optimizations (tenant_id, sandbox_id, created_at DESC);

CREATE TABLE IF NOT EXISTS ax_causal_runs (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id          TEXT NOT NULL,
    subgraph_slug      TEXT NOT NULL DEFAULT 'main',
    run_kind           TEXT NOT NULL CHECK (run_kind IN ('DISCOVERY_PCMCI', 'DISCOVERY_LPCMCI', 'RCA_ANOMALY', 'RCA_DISTRIBUTION_SHIFT', 'INFLUENCE_MEU')),
    status             TEXT NOT NULL DEFAULT 'PENDING' CHECK (status IN ('PENDING', 'RUNNING', 'SUCCEEDED', 'FAILED')),
    spec_json          JSONB NOT NULL,
    result_json        JSONB NOT NULL DEFAULT '{}'::jsonb,
    proposed_draft_id  UUID,
    duration_ms        INT NOT NULL DEFAULT 0,
    created_by         UUID,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_ax_causal_runs_lookup
    ON ax_causal_runs (tenant_id, subgraph_slug, created_at DESC);

CREATE TABLE IF NOT EXISTS xb_er_runs (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id          TEXT NOT NULL,
    subgraph_slug      TEXT NOT NULL DEFAULT 'main',
    mode               TEXT NOT NULL CHECK (mode IN ('DEDUPE', 'LINK')),
    status             TEXT NOT NULL DEFAULT 'PENDING' CHECK (status IN ('PENDING', 'RUNNING', 'SUCCEEDED', 'FAILED')),
    spec_json          JSONB NOT NULL,
    summary_json       JSONB NOT NULL DEFAULT '{}'::jsonb,
    candidate_count    INT NOT NULL DEFAULT 0,
    created_by         UUID,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_xb_er_runs_lookup
    ON xb_er_runs (tenant_id, subgraph_slug, created_at DESC);

CREATE TABLE IF NOT EXISTS xb_er_candidates (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id          TEXT NOT NULL,
    run_id             UUID NOT NULL REFERENCES xb_er_runs(id) ON DELETE CASCADE,
    left_source        TEXT NOT NULL,
    left_key           TEXT NOT NULL,
    right_source       TEXT NOT NULL,
    right_key          TEXT NOT NULL,
    match_probability  DOUBLE PRECISION NOT NULL CHECK (match_probability >= 0.0 AND match_probability <= 1.0),
    match_weight       DOUBLE PRECISION NOT NULL,
    cluster_id         TEXT NOT NULL,
    bayes_breakdown    JSONB NOT NULL DEFAULT '{}'::jsonb,
    decision           TEXT NOT NULL DEFAULT 'PENDING' CHECK (decision IN ('PENDING', 'MERGED', 'BRIDGED', 'REJECTED')),
    decided_by         UUID,
    decided_at         TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS idx_xb_er_candidates_run
    ON xb_er_candidates (tenant_id, run_id, match_probability DESC);

SELECT ax_enable_tenant_rls(t) FROM unnest(ARRAY[
    'ax_sim_optimizations', 'ax_causal_runs', 'xb_er_runs', 'xb_er_candidates'
]::regclass[]) AS t;

GRANT SELECT, INSERT, UPDATE, DELETE ON
    ax_sim_optimizations, ax_causal_runs, xb_er_runs, xb_er_candidates TO axpoint_app;

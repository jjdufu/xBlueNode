-- 0028_federated_state_truth_and_bitemporal.sql：
-- 1) 扩充 SyncMode（新增 SNAPSHOT_PK_DIFF）、PolicyTargetKind / GrantResourceKind（新增 EDGE_TYPE）、GraphAlgo（新增 LOUVAIN / BETWEENNESS_CENTRALITY / KCORE）
-- 2) xb_mappings 支持 FEDERATED_LIVE 外部映射模式与 authority_rank 数据源权威等级
-- 3) xb_nodes 增加 field_sources 属性级权威出处列；新增双时态变更历史表 xb_node_history / xb_link_history
-- 4) ax_sandboxes 增加 as_of_ts 与 base_schema_hash 基线规则指纹；xb_ablation_runs 记录消融与留出四格验证

ALTER TABLE ds_datasets DROP CONSTRAINT IF EXISTS ds_datasets_sync_mode_check;
ALTER TABLE ds_datasets ADD CONSTRAINT ds_datasets_sync_mode_check CHECK (
    sync_mode IN ('SNAPSHOT', 'APPEND', 'UPSERT', 'LOG_CDC', 'SNAPSHOT_PK_DIFF')
);

ALTER TABLE sec_row_policies DROP CONSTRAINT IF EXISTS sec_row_policies_target_kind_check;
ALTER TABLE sec_row_policies ADD CONSTRAINT sec_row_policies_target_kind_check CHECK (
    target_kind IN ('DATASET', 'NODE_TYPE', 'EDGE_TYPE')
);

ALTER TABLE sec_row_policy_defaults DROP CONSTRAINT IF EXISTS sec_row_policy_defaults_target_kind_check;
ALTER TABLE sec_row_policy_defaults ADD CONSTRAINT sec_row_policy_defaults_target_kind_check CHECK (
    target_kind IN ('DATASET', 'NODE_TYPE', 'EDGE_TYPE')
);

ALTER TABLE sec_column_policies DROP CONSTRAINT IF EXISTS sec_column_policies_target_kind_check;
ALTER TABLE sec_column_policies ADD CONSTRAINT sec_column_policies_target_kind_check CHECK (
    target_kind IN ('DATASET', 'NODE_TYPE', 'EDGE_TYPE')
);

ALTER TABLE sec_grants DROP CONSTRAINT IF EXISTS sec_grants_resource_kind_check;
ALTER TABLE sec_grants ADD CONSTRAINT sec_grants_resource_kind_check CHECK (
    resource_kind IN ('DATASET', 'NODE_TYPE', 'EDGE_TYPE', 'SUBGRAPH', 'DASHBOARD', 'AGENT')
);

ALTER TABLE xb_graph_algo_results DROP CONSTRAINT IF EXISTS xb_graph_algo_results_algo_check;
ALTER TABLE xb_graph_algo_results ADD CONSTRAINT xb_graph_algo_results_algo_check CHECK (
    algo IN (
        'DEGREE', 'PAGERANK', 'CONNECTED_COMPONENTS', 'STRONGLY_CONNECTED',
        'WEAKLY_CONNECTED', 'LABEL_PROPAGATION',
        'LOUVAIN', 'BETWEENNESS_CENTRALITY', 'KCORE'
    )
);

ALTER TABLE xb_node_types
    ADD COLUMN IF NOT EXISTS state_machine JSONB,
    ADD COLUMN IF NOT EXISTS authoritative_mappings JSONB NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE xb_mappings
    ALTER COLUMN dataset_id DROP NOT NULL,
    ADD COLUMN IF NOT EXISTS source_mode TEXT NOT NULL DEFAULT 'LAKE_DATASET'
        CHECK (source_mode IN ('LAKE_DATASET', 'FEDERATED_LIVE')),
    ADD COLUMN IF NOT EXISTS live_connection_id UUID REFERENCES ds_connections(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS live_object_ref TEXT,
    ADD COLUMN IF NOT EXISTS authority_rank INT NOT NULL DEFAULT 100 CHECK (authority_rank BETWEEN 1 AND 1000);

ALTER TABLE xb_mapping_runs
    ADD COLUMN IF NOT EXISTS skipped_lower_authority_fields BIGINT NOT NULL DEFAULT 0;

ALTER TABLE xb_nodes
    ADD COLUMN IF NOT EXISTS field_sources JSONB NOT NULL DEFAULT '{}'::jsonb;

CREATE TABLE IF NOT EXISTS xb_node_history (
    id            BIGSERIAL PRIMARY KEY,
    tenant_id     TEXT NOT NULL,
    subgraph_slug TEXT NOT NULL,
    node_id       UUID NOT NULL,
    type_name     TEXT NOT NULL,
    node_key      TEXT NOT NULL,
    row_version   BIGINT NOT NULL,
    op_kind       TEXT NOT NULL CHECK (op_kind IN ('UPSERT', 'ACTION', 'SIM_APPLY', 'DELETE')),
    title         TEXT NOT NULL,
    properties    JSONB NOT NULL DEFAULT '{}'::jsonb,
    metrics       JSONB NOT NULL DEFAULT '{}'::jsonb,
    field_sources JSONB NOT NULL DEFAULT '{}'::jsonb,
    valid_from    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    valid_to      TIMESTAMPTZ,
    actor_user_id UUID
);
CREATE INDEX IF NOT EXISTS idx_xb_node_history_asof
    ON xb_node_history (tenant_id, subgraph_slug, valid_from DESC);
CREATE INDEX IF NOT EXISTS idx_xb_node_history_node_asof
    ON xb_node_history (tenant_id, node_id, valid_from DESC);

CREATE TABLE IF NOT EXISTS xb_link_history (
    id            BIGSERIAL PRIMARY KEY,
    tenant_id     TEXT NOT NULL,
    subgraph_slug TEXT NOT NULL,
    link_id       UUID NOT NULL,
    link_type     TEXT NOT NULL,
    src_node_id   UUID NOT NULL,
    dst_node_id   UUID NOT NULL,
    row_version   BIGINT NOT NULL,
    op_kind       TEXT NOT NULL CHECK (op_kind IN ('UPSERT', 'ACTION', 'DELETE')),
    weight        DOUBLE PRECISION NOT NULL DEFAULT 1.0,
    properties    JSONB NOT NULL DEFAULT '{}'::jsonb,
    metrics       JSONB NOT NULL DEFAULT '{}'::jsonb,
    valid_from    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    valid_to      TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS idx_xb_link_history_asof
    ON xb_link_history (tenant_id, subgraph_slug, valid_from DESC);

ALTER TABLE ax_sandboxes
    ADD COLUMN IF NOT EXISTS as_of_ts TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS base_schema_version INT,
    ADD COLUMN IF NOT EXISTS base_schema_hash TEXT NOT NULL DEFAULT '';

CREATE TABLE IF NOT EXISTS xb_ablation_runs (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id        TEXT NOT NULL,
    subgraph_slug    TEXT NOT NULL,
    draft_id         UUID,
    status           TEXT NOT NULL CHECK (status IN ('PASS', 'ABLATION_INVARIANT_VIOLATED', 'REPRODUCIBILITY_FAILED', 'HOLDOUT_FAILED')),
    true_positives   INT NOT NULL DEFAULT 0,
    false_positives  INT NOT NULL DEFAULT 0,
    false_negatives  INT NOT NULL DEFAULT 0,
    abstentions      INT NOT NULL DEFAULT 0,
    repro_hash_run1  TEXT NOT NULL,
    repro_hash_run2  TEXT NOT NULL,
    diff_report_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_by       UUID,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_xb_ablation_runs_lookup
    ON xb_ablation_runs (tenant_id, subgraph_slug, created_at DESC);

SELECT ax_enable_tenant_rls(t) FROM unnest(ARRAY[
    'xb_node_history', 'xb_link_history', 'xb_ablation_runs'
]::regclass[]) AS t;

GRANT SELECT, INSERT, UPDATE, DELETE ON xb_node_history, xb_link_history, xb_ablation_runs TO axpoint_app;
GRANT USAGE, SELECT ON SEQUENCE xb_node_history_id_seq, xb_link_history_id_seq TO axpoint_app;

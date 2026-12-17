-- 0031_scientific_graph_forecast_and_twin.sql：
-- 1) 新增时序预测与共形校准运行表 an_forecast_runs（含防未来泄漏 embargo_steps >= horizon_steps 约束）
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

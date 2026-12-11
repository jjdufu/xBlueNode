-- 0027_data_apis_and_incremental_transforms.sql：
-- 1) 原生参数化 Data API 发布与调用计量表（an_data_apis / an_data_api_calls）
-- 2) DERIVED_VIEW 增量物化与水位线配置（an_transform_drafts 增量列）

CREATE TABLE IF NOT EXISTS an_data_apis (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id      TEXT NOT NULL,
    slug           TEXT NOT NULL CHECK (slug ~ '^[a-z][a-z0-9_-]{1,62}$'),
    name           TEXT NOT NULL,
    description    TEXT NOT NULL DEFAULT '',
    sql_template   TEXT NOT NULL,
    params_schema  JSONB NOT NULL DEFAULT '[]'::jsonb,
    rate_limit_rpm INT NOT NULL DEFAULT 120 CHECK (rate_limit_rpm BETWEEN 1 AND 60000),
    max_rows       INT NOT NULL DEFAULT 1000 CHECK (max_rows BETWEEN 1 AND 50000),
    enabled        BOOLEAN NOT NULL DEFAULT TRUE,
    call_count     BIGINT NOT NULL DEFAULT 0,
    last_called_at TIMESTAMPTZ,
    created_by     UUID,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, slug)
);

CREATE TABLE IF NOT EXISTS an_data_api_calls (
    id             BIGSERIAL PRIMARY KEY,
    tenant_id      TEXT NOT NULL,
    api_id         UUID NOT NULL REFERENCES an_data_apis(id) ON DELETE CASCADE,
    caller_user_id UUID,
    format         TEXT NOT NULL DEFAULT 'json' CHECK (format IN ('json', 'csv', 'geojson')),
    status_code    INT NOT NULL,
    row_count      INT NOT NULL DEFAULT 0,
    duration_ms    BIGINT NOT NULL DEFAULT 0,
    params_json    JSONB NOT NULL DEFAULT '{}'::jsonb,
    error_code     TEXT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_an_data_api_calls_api_time
    ON an_data_api_calls (tenant_id, api_id, created_at DESC);

ALTER TABLE an_transform_drafts
    ADD COLUMN IF NOT EXISTS sync_mode TEXT NOT NULL DEFAULT 'SNAPSHOT'
        CHECK (sync_mode IN ('SNAPSHOT', 'APPEND', 'UPSERT')),
    ADD COLUMN IF NOT EXISTS cursor_column TEXT,
    ADD COLUMN IF NOT EXISTS primary_key TEXT[] NOT NULL DEFAULT '{}',
    ADD COLUMN IF NOT EXISTS schedule_cron TEXT;

SELECT ax_enable_tenant_rls(t) FROM unnest(ARRAY[
    'an_data_apis', 'an_data_api_calls'
]::regclass[]) AS t;

GRANT SELECT, INSERT, UPDATE, DELETE ON an_data_apis, an_data_api_calls TO axpoint_app;
GRANT USAGE, SELECT ON SEQUENCE an_data_api_calls_id_seq TO axpoint_app;

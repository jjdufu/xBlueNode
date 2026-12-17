-- 0032_link_metric_series_tenant_ts_index.sql：
-- 1) 为 xb_link_metric_series 补建 (tenant_id, ts DESC) 索引，消除 ops_repo/pulse.rs 近 24 小时统计全表顺序扫描
-- 2) 清理与主键 (tenant_id, link_id, metric_key, ts) 前缀完全冗余的 idx_xb_link_metric_series_lookup

CREATE INDEX IF NOT EXISTS idx_xb_link_metric_series_tenant_ts
    ON xb_link_metric_series (tenant_id, ts DESC);

DROP INDEX IF EXISTS idx_xb_link_metric_series_lookup;

# 01 · Step 41：真增量日志 CDC、持久会话流引擎与超宽表归一化拆分探查

本步完成 Phase 6 的先行契约奠基（`0028` 与 `0029` 数据库迁移及四端枚举对齐），并在 `axpoint-parser` Sidecar 彻底消除数据接入层的四项生产级隐患：
1. **真行级数据库日志 CDC**：实现 MySQL Row-Based Binlog 流协议解析与 PostgreSQL 确认后推进逻辑复制槽机制（杜绝源库 WAL 无限堆积与 50 万行截断误删）；
2. **持久会话流与流式对象存储读取**：将 `MQTT` 升级为持久会话环形缓冲消费，将 `S3` / `HDFS` / `REDIS` 升级为低内存流式分块拉取；
3. **超宽表自动拆分探查与流式轨迹合并**：为百列级业务宽表提供确定性主题聚类拆分预览，并在同步入湖时支持按实体时间序自动聚合连续 `LineString` 轨迹几何。

总览索引与工程约束见 [00-V6-MASTER-INDEX.md](../00-V6-MASTER-INDEX.md)、[IRON_RULES.md](../../../../IRON_RULES.md)、[API_CONTRACT.md](../../../../docs/API_CONTRACT.md)、[A1-CONVENTIONS-ENUMS-ROUTES.md](../../../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md) 与 [A2-DATABASE-MIGRATIONS-INDEX.md](../../../../docs/standards/A2-DATABASE-MIGRATIONS-INDEX.md)。

---

## 41.0 目标、前置与契约

- **目标**：
  1. 由 `orchestrator` 合入幂等迁移 `deploy/migrations/0028_federated_state_truth_and_bitemporal.sql` 与 `deploy/migrations/0029_pack_registry_and_sync_compensation.sql`，完成 Phase 6 全部新增表与四端枚举对齐。
  2. 在 `axpoint-parser/connectors/cdc_mysql.py` 实现原生 MySQL Binlog Row Event（`TABLE_MAP_EVENT`、`WRITE_ROWS_EVENT_V2`、`UPDATE_ROWS_EVENT_V2`、`DELETE_ROWS_EVENT_V2`）增量流读取器；当账号无 `REPLICATION SLAVE / CLIENT` 权限时，明确要求用户显式选用 `SNAPSHOT_PK_DIFF`（禁止在 `LOG_CDC` 模式下静默退化为截断式全表哈希对比）。
  3. 在 `axpoint-parser/connectors/cdc_pg.py` 实现两阶段复制槽推进：拉取变更入 `DuckLake` 提交成功后，显式调用 `pg_replication_slot_advance`（或 `pg_logical_slot_get_changes`）推进槽位点，并在同步结果返回 `replication_lag_bytes`。
  4. 在 `axpoint-parser/connectors/streams.py` 为 `MQTT` 维护基于 `client_id = axpoint_<tenant>_<dataset>`、`clean_session = False`、`qos = 1` 的进程内常驻订阅连接池与有界磁盘溢写缓冲队列，确保微批拉取间隙零丢包；将 `S3` / `HDFS` 大文件读取改为分块流式 `PyArrow` Dataset 扫描，消除整文件落地临时目录峰值。
  5. 新增 Sidecar 内部接口 `POST /lake/decompose_preview`（及 Core 代理 `POST /api/axhub/datasets/{id}/decompose-preview`），对宽表执行基于列名前缀簇、非空共现率与候选函数依赖的确定性多主题拆分建议。
- **前置**：基线提交（含 `0026`～`0027`）已在本地就绪。
- **覆盖能力与数据源项**：
  - `C105`：`step41` `"mysql-binlog-row-cdc"`、`"pg-slot-lsn-advanced"`、`"mqtt-durable-no-drop"`、`"wide-table-decompose"`
  - `D28`：`step41` `"hdfs-trino-parquet-stream"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `orchestrator` | 新建 / 修改 | `deploy/migrations/0028_federated_state_truth_and_bitemporal.sql`、`deploy/migrations/0029_pack_registry_and_sync_compensation.sql`、`docs/standards/{A1,A2,A4,A7}-*.md`、`docs/API_CONTRACT.md`、`scripts/check-write-scope.sh` | 合入 Phase 6 迁移 DDL、四端枚举、API 契约与分队测试路径白名单 |
| `orchestrator` | 修改 | `axpoint-core/crates/axpoint-domain/src/**`、`axpoint-parser/schemas.py`、`xbluenode-web/src/lib/api/*.ts` | 定义 Phase 6 领域结构体、端口 Trait 与前后端强类型接口 |
| `squad-data` | 修改 / 新建 | `axpoint-parser/connectors/{cdc_mysql.py,cdc_pg.py,streams.py,object_store.py,hdfs.py,nosql.py}`、`axpoint-parser/lake/{writer.py,decompose.py}`、`axpoint-parser/main.py`、`axpoint-parser/tests/test_step41_cdc_and_decompose.py` | 实现真 Binlog/推进式 PG CDC、持久 MQTT 缓冲池、流式对象存储读取、轨迹合并与宽表拆分探查 |
| `squad-qa` | 新建 | `scripts/gate/step41.sh` | 验证 PG 复制槽位点推进零堆积、MySQL 行级硬删除捕获、MQTT 间隙不断流及宽表拆分确定性 |

---

## 41.1 数据库迁移契约（`0028` 核心模型、边级安全与双时态表）

```sql
-- 0028_federated_state_truth_and_bitemporal.sql：
-- 1) 扩充 SyncMode（新增 SNAPSHOT_PK_DIFF）、PolicyTargetKind / GrantResourceKind（新增 EDGE_TYPE）、GraphAlgo（新增 LOUVAIN / BETWEENNESS_CENTRALITY / KCORE）及 AuditAction
-- 2) xb_mappings 支持 FEDERATED_LIVE 外部映射模式与 authority_rank 数据源权威等级
-- 3) xb_nodes 增加 __field_sources 属性级权威出处列；新增双时态变更历史表 xb_node_history / xb_link_history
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

ALTER TABLE xb_mappings
    ADD COLUMN IF NOT EXISTS source_mode TEXT NOT NULL DEFAULT 'LAKE_DATASET'
        CHECK (source_mode IN ('LAKE_DATASET', 'FEDERATED_LIVE')),
    ADD COLUMN IF NOT EXISTS live_connection_id UUID REFERENCES ds_connections(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS live_object_ref TEXT,
    ADD COLUMN IF NOT EXISTS authority_rank INT NOT NULL DEFAULT 100 CHECK (authority_rank BETWEEN 1 AND 1000);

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
```

---

## 41.2 真日志 CDC 与超宽表拆分实现规约

1. **PostgreSQL 推进式逻辑复制槽（`cdc_pg.py`）**：
   - 同步阶段分为 `peek_batch(slot_name, upto_n_changes)` → `apply_to_ducklake(events)` → 仅当湖表事务原子提交成功后调用 `SELECT pg_replication_slot_advance(:slot, :confirmed_lsn)`；
   - 若源库未开启 `wal_level = 'logical'` 或指定复制槽不存在，`LOG_CDC` 直接返回 `422 CDC_SLOT_UNAVAILABLE`（附明确建槽指引），严禁静默回退全表扫描；用户若需无槽小表对比，须显式配置 `sync_mode = "SNAPSHOT_PK_DIFF"`（硬上限 `200,000` 行，超限报错阻断防误删）。
2. **MySQL Row-Based Binlog 流解析（`cdc_mysql.py`）**：
   - 使用纯 Python MySQL 复制包协议发送 `COM_BINLOG_DUMP`（指定上次持久化的 `(binlog_file, binlog_pos)` 或 GTID 集），流式读取 `ROTATE_EVENT`、`FORMAT_DESCRIPTION_EVENT`、`TABLE_MAP_EVENT` 与 `WRITE/UPDATE/DELETE_ROWS_EVENT_V2`，精确提取目标库表的主键增删改记录并在单次微批达到 `batch_rows` 或空闲超时（`500ms`）时安全落湖更新位点；
   - 校验 `binlog_format == 'ROW'` 且 `binlog_row_image == 'FULL'`，不满足时返回 `422 MYSQL_BINLOG_ROW_REQUIRED`。
3. **超宽表归一化拆分探查（`lake/decompose.py`）**：
   - 输入单张列数 $\ge 20$ 的湖表样本（最多采样 `20,000` 行），计算：① 命名空间前缀分组（如 `customer_*`、`order_*`、`warehouse_*`）；② 候选实体键的近似函数依赖度 $H(Y \mid X) \approx 0$（基数比与一对一映射纯度 $\ge 0.98$）；
   - 输出 `WideTableDecomposePlan { source_dataset, suggested_entities: [{entity_name, key_column, tier: "STATIC_FACT"|"EVENT_DYNAMIC", columns[]}], suggested_links: [{link_name, src_entity, dst_entity, fk_column}] }`，支持一键在 `AxAnalytics` 生成一组 `DERIVED_VIEW` 草案并联动 `xBlueStudio` 预填模型映射。

---

## 41.3 可执行门禁（`scripts/gate/step41.sh`）

```bash
#!/usr/bin/env bash
# Step 41 Gate：PG 复制槽 LSN 推进零堆积、MySQL 行级 CDC / 显式降级隔离、持久 MQTT 零丢包与超宽表拆分验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

(cd "$ROOT/axpoint-parser" && ruff check . && mypy --strict . && pytest -v tests/test_step41_cdc_and_decompose.py)

python3 "$ROOT/scripts/gate/tools/verify_step41_cdc_and_streams.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

gate_pass step41
```

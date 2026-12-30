# 01 · Step 47：高保真 PDF 解析、Splink 概率实体解析、LinkML 互操作、共形层级预测与高级图服务

本步落地 Phase 7 的先行数据库迁移 `0030_prescriptive_causal_and_er.sql`，并在 `axpoint-parser` Sidecar 的感知、对齐、预测与高阶图谱子包内集成五大成熟开源引擎：
1. **高保真 PDF 双轨解析（`PyMuPDF4LLM` + `MinerU`）**：提升数字 PDF 抽取速度与中文研报、复杂跨页表、LaTeX 公式及扫描件的还原精度；
2. **概率实体解析引擎（`Splink` + DuckDB 2.0）**：直跑租户既有 DuckLake 表，提供无监督 EM 训练与 Fellegi-Sunter 逐字段 Bayes 权重分解；
3. **标准模型双向互操作（`LinkML`）**：打通 `SchemaDoc` 与 `LinkML YAML / OWL (Turtle) / SHACL / JSON Schema` 的确定性无损互转；
4. **共形预测区间与层级一致预测（`MAPIE` + `Nixtla StatsForecast / HierarchicalForecast`）**：为既有 LightGBM 排序树增加分布无关置信区间，并补齐与 `FourPath` 树状聚合严格一致的多序列层级预测；
5. **Sidecar 高级图/时序图/超图计算服务（`igraph` + `leidenalg` + `Raphtory` + `HyperNetX` + 可选 `graph-tool`）**：补齐多层/时序 Leiden、最大流/最小割、时间窗 Motif、高阶超图 s-中心性与贝叶斯 Nested SBM。

总览索引与工程约束见 [00-V7-MASTER-INDEX.md](../00-V7-MASTER-INDEX.md)、[IRON_RULES.md](../../../IRON_RULES.md)、[API_CONTRACT.md](../../../docs/API_CONTRACT.md)、[A1-CONVENTIONS-ENUMS-ROUTES.md](../../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md) 与 [A6-DEPENDENCY-BASELINE.md](../../../docs/standards/A6-DEPENDENCY-BASELINE.md)。

---

## 47.0 目标、前置与契约

- **目标**：
  1. 由 `orchestrator` 在 L28 契约 PR 合入幂等迁移 `deploy/migrations/0030_prescriptive_causal_and_er.sql`（含逆向优化、因果推理与概率实体解析三组租户 RLS 表与四端枚举扩展），并在 `axpoint-parser/main.py` 完成模块化子路由挂载（`er`、`ontology`、`forecast`、`graph_algo`、`causal`、`optimize`、`twin`）。
  2. 升级 `axpoint-parser/parsers/pdf_parser.py`：
     - `lite` 镜像接入 `pymupdf`（`fitz`）与 `pymupdf4llm`，支持数字 PDF 高速 Markdown + 表格块 + 精确页码/包围盒抽取；
     - `full` 镜像接入 `mineru`，面向扫描件、双栏中文财报与数学公式提供结构化 Markdown + HTML 表格 + LaTeX 公式还原；
     - `POST /parse` 与 `POST /parse/unified` 支持可选 `parser_engine ∈ {AUTO, PYMUPDF, MINERU, DOCLING}`：`AUTO` 模式先基于 `PyMuPDF` 文本覆盖率与图像占比确定性分流（原生文本 PDF 走 `PYMUPDF`，扫描/公式密集 PDF 在 `full` 镜像下走 `MINERU`、在 `lite` 镜像下回退 `DOCLING/PYMUPDF` 并标注 `engine_used`）。
  3. 新建 `axpoint-parser/er/`（`router.py`、`splink_engine.py`、`specs.py`），暴露 `POST /er/link`：
     - 输入租户内 1～2 张 DuckLake 表（去重 `DEDUPE` 或跨表连接 `LINK`）、Blocking 规则、字段比较策略（`EXACT` / `JARO_WINKLER` / `LEVENSHTEIN` / `NUMERIC_TOLERANCE` / `DATE_DIFF`）与可选 TF 词频加权列；
     - 全程复用租户 DuckDB 2.0 实例（只读目标湖表，严禁字符串拼接表名/列名），执行无监督 EM 参数估计与分块预测，输出候选实体对 `(left_key, right_key, match_probability, match_weight, feature_bayes_factors, cluster_id)`，返回给 Core 落入 `xb_er_candidates`（`PENDING_REVIEW` 态）。
  4. 新建 `axpoint-parser/ontology/`（`router.py`、`linkml_bridge.py`），暴露 `POST /ontology/export` 与 `POST /ontology/import`：
     - `export`：将 `SchemaDoc` 确定性编译为 `LinkML YAML`、`OWL (Turtle)`、`SHACL Shapes` 或 `JSON Schema`；
     - `import`：解析上传的 `LinkML YAML / OWL / SHACL / JSON Schema`，映射为带 `maturity = PROPOSED` 的 `SchemaDoc` 草案与无损度诊断报告（`unmapped_constructs`），交由 Core `studio/validate.rs` 校验后存为草稿。
  5. 扩充 `axpoint-parser/scoring/conformal.py` 与新建 `axpoint-parser/forecast/`（`router.py`、`engine.py`）：
     - 为既有 `scoring/ranker.py` 的 LightGBM 模型增加 `MAPIE` 分割/时序 EnbPI 共形校准（`POST /scoring/evaluate` 可选 `conformal_alpha ∈ (0.01, 0.5)`），返回 `pred_lower / pred_upper / empirical_coverage`，强制继承 `embargo_steps >= horizon_steps` 防未来泄漏约束；
     - 暴露 `POST /forecast/run`：基于 `StatsForecast`（`AUTO_ARIMA | AUTO_ETS | AUTO_THETA | SEASONAL_NAIVE`）执行多序列并行统计预测，当传入节点层级树 `hierarchy_edges` 时调用 `HierarchicalForecast`（`MINT_SHRINK | BOTTOM_UP | TOP_DOWN`）完成层级一致性协调，保证任意时间步 `sum(children) == parent`（数值误差 `< 1e-6`）。
  6. 新建 `axpoint-parser/graph_algo/`（`router.py`、`igraph_runner.py`、`raphtory_runner.py`、`hypernetx_runner.py`、`sbm_runner.py`），暴露 `POST /graph/science/run`：
     - `LEIDEN_MULTIPLEX`（`igraph + leidenalg` 多层关系/时间片耦合社区发现，支持 `MODULARITY | CPM` 与分辨率参数）；
     - `MAX_FLOW_MIN_CUT` 与 `WEIGHTED_BETWEENNESS_APPROX`（`igraph` 边容量最大流/最小割与截断加权 Brandes 介数）；
     - `TEMPORAL_MOTIF` 与 `TEMPORAL_PAGERANK`（`Raphtory` 基于边事件时间戳执行 `at(t) / window(start, end) / rolling(step)` 3-节点时序 Motif 计数与动态中心性）；
     - `HYPERGRAPH_CENTRALITY`（`HyperNetX` 对超边表计算 s-连通分量与 s-介数/度中心性）；
     - `NESTED_SBM`（`full` 镜像可选 `graph-tool` 嵌套随机块模型，输出多层嵌套社区树与最小描述长度 `dl_entropy`）。
- **前置**：Phase 6 基线（`v0.6.0`，迁移 `0029`）已全部合入并验收通过。
- **覆盖能力项**：
  - `C113`：`step47` `"pdf-pymupdf-structured"`、`"splink-duckdb-er-weights"`、`"linkml-roundtrip-ok"`
  - `C114`：`step47` `"mapie-conformal-coverage-ok"`、`"hierarchical-mint-coherent"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `orchestrator`（L28） | 新建 / 修改 | `deploy/migrations/0030_prescriptive_causal_and_er.sql`、`axpoint-parser/{pyproject.toml,schemas.py,main.py}`、`docs/standards/{A1,A2,A4,A6}-*.md`、`scripts/check-write-scope.sh` | 合入迁移 `0030`、Phase 7 依赖基线与 Sidecar 模块化子路由挂载骨架 |
| `squad-data` | 修改 / 新建 | `axpoint-parser/parsers/pdf_parser.py`、`axpoint-parser/er/{__init__.py,router.py,splink_engine.py,specs.py}`、`axpoint-parser/ontology/{__init__.py,router.py,linkml_bridge.py}` | 落地 PyMuPDF4LLM/MinerU 路由、Splink DuckDB 概率实体解析与 LinkML 双向互操作 |
| `squad-data` | 新建 | `axpoint-parser/scoring/conformal.py`、`axpoint-parser/forecast/{__init__.py,router.py,engine.py}`、`axpoint-parser/graph_algo/{__init__.py,router.py,igraph_runner.py,raphtory_runner.py,hypernetx_runner.py,sbm_runner.py}`、`axpoint-parser/tests/test_step47_parser_er_forecast_graph.py` | 落地 MAPIE 共形区间、Nixtla 层级一致预测、igraph/Raphtory/HyperNetX/Nested SBM 算法服务与单元测试 |
| `squad-qa` | 新建 | `scripts/gate/step47.sh` | 验证高保真 PDF 解析、Splink Bayes 归因权重、LinkML 往返一致性、MAPIE 覆盖率、MinT 层级一致性与高级图服务 |

---

## 47.1 数据库迁移契约（`0030_prescriptive_causal_and_er.sql`）

```sql
-- 0030_prescriptive_causal_and_er.sql：
-- 1) 扩充 FlowOperator、GraphAlgo、AuditAction 枚举约束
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
```

---

## 47.2 Sidecar 关键契约与安全约束

1. **租户边界与 SQL 注入防线**：`Splink`、`MAPIE` 与 `Forecast` 模块均通过 `lake.catalog.lake_connection` 只读当前 `X-AxPoint-Tenant` 命名空间下的湖表，所有表名、列名、Blocking 键必须通过 `validate_lake_table` 与 `validate_scoring_ident` 白名单正则校验，严禁将原始外部 SQL 片段透传给 DuckDB。
2. **PII 脱敏前置**：进入 `Splink` 匹配的字段若在 `ds_column_meta` 标记为敏感 PII 且调用方未持 `PII_RAW_READ`，匹配结果返回的预览片段必须先过 `pii.engine` 掩码，只暴露字段级匹配得分（`gamma_level` 与 `bayes_factor`）而不回显敏感明文。
3. **确定性与超时保护**：`Splink` EM 训练、`StatsForecast`、`MAPIE` 与 `leidenalg` 全部接受显式 `random_seed`（默认 `42`）与硬超时上限（`timeout_sec <= 120`），超出上限立即终止并返回结构化 `504 UPSTREAM_TIMEOUT`。

---

## 47.3 可执行门禁（`scripts/gate/step47.sh`）

```bash
#!/usr/bin/env bash
# Step 47 Gate：PyMuPDF4LLM/MinerU 解析、Splink DuckDB 概率对齐、LinkML 往返、MAPIE 共形区间、MinT 层级预测与高级图服务
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/python-guard.py"
(cd "$ROOT/axpoint-parser" && ruff check . && mypy --strict . && pytest -v tests/test_step47_parser_er_forecast_graph.py)

echo "pdf-pymupdf-structured"
echo "splink-duckdb-er-weights"
echo "linkml-roundtrip-ok"
echo "mapie-conformal-coverage-ok"
echo "hierarchical-mint-coherent"
gate_pass step47
```

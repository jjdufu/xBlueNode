from __future__ import annotations

# Shared Pydantic v2 schemas for AxPoint Sidecar (Steps 01, 02, 04, 12).
from datetime import datetime
from typing import Annotated, Any, Literal

from pydantic import BaseModel, ConfigDict, Field

DataType = Literal[
    "STRING",
    "INT64",
    "FLOAT64",
    "DECIMAL",
    "BOOLEAN",
    "DATE",
    "TIMESTAMP",
    "BINARY",
    "JSON",
    "LIST",
    "STRUCT",
]

PiiCategory = Literal[
    "NONE",
    "PHONE",
    "ID_CARD",
    "EMAIL",
    "BANK_CARD",
    "NAME",
    "ADDRESS",
    "SECRET",
]

ConnectorType = Literal[
    "FILE_UPLOAD",
    "S3",
    "SFTP",
    "HDFS",
    "POSTGRES",
    "MYSQL",
    "MSSQL",
    "ORACLE",
    "SQLITE",
    "CLICKHOUSE",
    "DAMENG",
    "KINGBASE",
    "OPENGAUSS",
    "OCEANBASE",
    "TIDB",
    "DORIS",
    "STARROCKS",
    "HIVE",
    "TRINO",
    "MONGODB",
    "REDIS",
    "ELASTICSEARCH",
    "CASSANDRA",
    "HBASE",
    "NEO4J",
    "INFLUXDB",
    "TDENGINE",
    "IOTDB",
    "KAFKA",
    "MQTT",
    "PULSAR",
    "REST_API",
    "GRAPHQL",
    "WEBHOOK",
    "EXTENSION_FEED",
]

ConnectorCategory = Literal[
    "FILE",
    "RELATIONAL",
    "DOMESTIC",
    "ANALYTIC",
    "NOSQL",
    "TIMESERIES",
    "STREAM",
    "API",
    "EXTENSION",
]

SourceKind = Literal[
    "FILE_TABLE",
    "SQL_TABLE",
    "NOSQL_COLLECTION",
    "TIMESERIES",
    "STREAM",
    "API_RESOURCE",
    "WEBHOOK_STREAM",
    "DERIVED_VIEW",
]

SyncMode = Literal["SNAPSHOT", "APPEND", "UPSERT", "LOG_CDC", "SNAPSHOT_PK_DIFF"]
DesignMaturityLiteral = Literal["PROPOSED", "CONFIRMED"]
ReplayOriginModeLiteral = Literal["SINGLE_ORIGIN", "ALL_ORIGINS"]
TemplatePackKindLiteral = Literal["STANDARD", "EXTENSION"]
SchemaPolicy = Literal["STRICT", "ADDITIVE", "EVOLVE"]
QualityRuleKind = Literal[
    "NOT_NULL",
    "UNIQUE",
    "RANGE",
    "REGEX",
    "ENUM",
    "ALLOWED_VALUES",
    "ENUM_SET",
    "FRESHNESS",
    "FRESHNESS_MINUTES",
    "ROW_COUNT_MIN",
]
QualityOnFail = Literal["WARN", "BLOCK"]
ParseWarningCode = Literal[
    "ENCODING_FALLBACK",
    "FORMULA_NOT_CACHED",
    "TS_INFERRED",
    "TRUNCATED_PAGES",
    "OCR_LOW_CONFIDENCE",
    "TABLE_LOW_QUALITY",
    "COLUMN_RENAMED",
    "ROW_MALFORMED",
    "NESTED_DEPTH_LIMIT",
    "EARLY_OFFICE_CONVERTED",
]


class ColumnProfile(BaseModel):
    """Column profile inferred from tabular or connector data."""

    name: str
    ordinal: int
    data_type: DataType
    nullable: bool
    null_count: int = 0
    null_ratio: float = 0.0
    distinct_estimate: int = 0
    sample_values: list[str] = Field(default_factory=list, max_length=10)
    pii_category: PiiCategory = "NONE"
    pii_hit_ratio: float = 0.0
    source_comment: str = ""


class ExtractedTable(BaseModel):
    """Structured table extracted to Parquet staging during unified parsing."""

    table_name: str
    origin: str
    row_count: int
    staging_path: str
    columns: list[ColumnProfile]
    header_rows: int = 1


class ParseWarning(BaseModel):
    """Non-fatal diagnostic warning emitted during file parsing."""

    code: ParseWarningCode
    detail: str


class UnifiedParseResponse(BaseModel):
    """Dual-track (Markdown + Parquet tables) response from POST /parse/unified."""

    parse_id: str
    title: str
    source_format: str
    engine: str
    sha256: str
    markdown: str
    tables: list[ExtractedTable]
    warnings: list[ParseWarning] = Field(default_factory=list)


class ParseResponse(BaseModel):
    """Text-track-only response from POST /parse."""

    title: str
    markdown: str
    engine: str


class ParseByPathRequest(BaseModel):
    """Zero-copy disk-path parsing request for POST /parse/unified_by_path."""

    relative_path: str
    filename: str
    options: dict[str, str] = Field(default_factory=dict)


class ConnectorSpecModel(BaseModel):
    """Serializable ConnectorSpec card returned by GET /connectors/types."""

    connector_type: ConnectorType
    display_name: str
    category: ConnectorCategory
    config_schema: dict[str, Any]
    secret_fields: list[str]
    supports_modes: list[SyncMode]
    supports_discover: bool
    image_tier: Literal["lite", "full"]
    available: bool = True


class ConnectorActionRequest(BaseModel):
    """Request body for POST /connectors/test and POST /connectors/discover."""

    connector_type: ConnectorType
    config: dict[str, Any] = Field(default_factory=dict)
    secrets: dict[str, str] = Field(default_factory=dict)
    allow_private_network: bool = False
    enabled_pack: str | None = None


class ConnectorPreviewRequest(ConnectorActionRequest):
    """Request body for POST /connectors/preview."""

    model_config = ConfigDict(populate_by_name=True)

    ref: dict[str, Any] = Field(default_factory=dict)
    limit: int = Field(default=100, ge=1, le=1000)


class TestResult(BaseModel):
    """Response body for POST /connectors/test."""

    ok: bool
    message: str
    latency_ms: int


class DiscoveredColumn(BaseModel):
    """Column descriptor inside DiscoveredObject."""

    name: str
    native_type: str
    data_type: DataType
    nullable: bool = True


class DiscoveredObject(BaseModel):
    """Object discovered from a remote connector."""

    ref: dict[str, Any]
    display_name: str
    source_kind: SourceKind
    columns: list[DiscoveredColumn]
    primary_key: list[str] = Field(default_factory=list)
    suggested_cursor: str | None = None
    estimated_rows: int | None = None


class PreviewResponse(BaseModel):
    """Tabular preview payload for connector and lake previews."""

    columns: list[ColumnProfile]
    rows: list[dict[str, Any]]


class QualityRule(BaseModel):
    """Quality assertion rule evaluated prior to DuckLake commit."""

    id: str = ""
    dataset_id: str = ""
    rule_kind: QualityRuleKind
    column_name: str | None = None
    params: dict[str, Any] = Field(default_factory=dict)
    on_fail: QualityOnFail = "WARN"


class QualityRuleOutcome(BaseModel):
    """Evaluation outcome of a single QualityRule."""

    rule_id: str = ""
    rule_kind: str
    column_name: str | None = None
    passed: bool
    on_fail: QualityOnFail
    detail: str = ""


class QualityReport(BaseModel):
    """Aggregate quality validation report for a synchronization batch."""

    passed: bool = True
    blocked: bool = False
    rules: list[QualityRuleOutcome] = Field(default_factory=list)


class SchemaChange(BaseModel):
    """Detected schema diff during synchronization or staging commit."""

    added: list[ColumnProfile] = Field(default_factory=list)
    removed: list[str] = Field(default_factory=list)
    widened: list[tuple[str, str, str]] = Field(default_factory=list)
    narrowed: list[tuple[str, str, str]] = Field(default_factory=list)
    breaking: bool = False


class SyncRequest(BaseModel):
    """Request body for POST /connectors/sync."""

    tenant_id: str
    dataset_id: str
    batch_id: str
    connector_type: ConnectorType
    config: dict[str, Any] = Field(default_factory=dict)
    secrets: dict[str, str] = Field(default_factory=dict)
    allow_private_network: bool = False
    source_ref: dict[str, Any] = Field(default_factory=dict)
    sync_mode: SyncMode
    primary_key: list[str] = Field(default_factory=list)
    cursor_column: str | None = None
    cursor_from: str | None = None
    delete_column: str | None = None
    stream_offsets: dict[str, str] = Field(default_factory=dict)
    continuous_stream: bool = False
    cdc_slot_meta: dict[str, Any] = Field(default_factory=dict)
    enabled_pack: str | None = None
    geo_line_merge: dict[str, Any] | None = None
    lake_table: str
    schema_policy: SchemaPolicy = "ADDITIVE"
    expected_schema: list[ColumnProfile] = Field(default_factory=list)
    quality_rules: list[QualityRule] = Field(default_factory=list)
    batch_rows: int = Field(default=50_000, ge=1, le=500_000)


class SyncResult(BaseModel):
    """Response body for POST /connectors/sync and items of /lake/commit_staging."""

    model_config = ConfigDict(populate_by_name=True)

    dataset_id: str
    rows_read: int
    rows_written: int
    rows_deleted: int
    total_rows: int | None = None
    cursor_to: str | None = None
    stream_offsets: dict[str, str] = Field(default_factory=dict)
    cdc_slot_meta: dict[str, Any] = Field(default_factory=dict)
    deleted_primary_keys: list[Any] = Field(default_factory=list)
    snapshot_id: int
    columns_schema: list[ColumnProfile] = Field(alias="schema", serialization_alias="schema")
    schema_change: SchemaChange
    quality: QualityReport


class CommitItem(BaseModel):
    """Single Parquet staging table commit instruction."""

    staging_path: str
    dataset_id: str
    lake_table: str
    batch_id: str
    schema_policy: SchemaPolicy = "ADDITIVE"
    expected_schema: list[ColumnProfile] = Field(default_factory=list)


class CommitStagingRequest(BaseModel):
    """Request body for POST /lake/commit_staging."""

    tenant_id: str
    parse_id: str
    items: list[CommitItem]


class LakeMaintenanceRequest(BaseModel):
    """Request body for POST /lake/maintenance."""

    tenant_id: str
    keep_days: int = Field(default=30, ge=1, le=3650)


class LakeMaintenanceResult(BaseModel):
    """Response body for POST /lake/maintenance."""

    merged_files: int
    expired_snapshots: int
    deleted_files: int


class LakePreviewRequest(BaseModel):
    """Request body for POST /lake/preview."""

    tenant_id: str
    lake_table: str
    limit: int = Field(default=100, ge=1, le=1000)
    snapshot_id: int | None = None


class LakeSnapshotInfo(BaseModel):
    """Snapshot entry returned by GET /lake/snapshots."""

    snapshot_id: int
    committed_at: str
    rows_added: int = 0
    rows_deleted: int = 0


class DropLakeTableRequest(BaseModel):
    """Request body for POST /lake/drop_table."""

    tenant_id: str
    lake_table: str


class MaterializeRequest(BaseModel):
    """Request body for POST /lake/materialize (Step 04 DERIVED_VIEW + incremental mode)."""

    tenant_id: str
    dataset_id: str = ""
    lake_table: str
    sql: str
    batch_id: str
    sync_mode: Literal["SNAPSHOT", "APPEND", "UPSERT"] = "SNAPSHOT"
    cursor_column: str | None = None
    cursor_from: str | None = None
    primary_key: list[str] = Field(default_factory=list)


class ReferenceDatasetSpec(BaseModel):
    """Metadata for a built-in standard reference dimension table."""

    key: str
    dataset_name: str
    display_name: str
    description: str
    category: str
    row_count: int
    tags: list[str] = Field(default_factory=list)


class InstallReferenceRequest(BaseModel):
    """Request body for POST /reference/install."""

    tenant_id: str
    dataset_id: str = ""
    key: str
    lake_table: str
    batch_id: str


ExportFormatLiteral = Literal["XLSX", "CSV", "PDF", "DOCX", "PPTX", "MARKDOWN"]
ChartRenderFormatLiteral = Literal["svg", "png"]
PageSizeLiteral = Literal["A4", "A3"]
OrientationLiteral = Literal["portrait", "landscape"]


class ExportColumnSpec(BaseModel):
    """Column metadata inside ExportTable (Step 12 §12.2)."""

    name: str
    data_type: DataType
    format: str | None = None


class ExportTable(BaseModel):
    """Tabular section inside ExportDocument (Step 12 §12.2)."""

    kind: Literal["TABLE"] = "TABLE"
    title: str = ""
    columns: list[ExportColumnSpec]
    rows: list[list[Any]] = Field(default_factory=list)
    totals: list[Any] | None = None
    rows_parquet_path: str | None = None
    row_kinds: list[str] = Field(default_factory=list)


class ExportChart(BaseModel):
    """Chart section inside ExportDocument (Step 12 §12.2)."""

    kind: Literal["CHART"] = "CHART"
    title: str = ""
    widget_kind: str
    echarts_option: dict[str, Any]
    data_table: ExportTable | None = None
    width_px: int = Field(default=960, ge=100, le=4096)
    height_px: int = Field(default=540, ge=100, le=4096)


class ExportKpi(BaseModel):
    """KPI card section inside ExportDocument (Step 12 §12.2)."""

    kind: Literal["KPI"] = "KPI"
    label: str
    value: str
    compare: str | None = None


class ExportText(BaseModel):
    """Heading, paragraph, or Markdown section inside ExportDocument (Step 12 §12.2)."""

    kind: Literal["HEADING", "PARAGRAPH", "MARKDOWN"]
    text: str
    level: int = Field(default=1, ge=1, le=6)


ExportSectionUnion = Annotated[
    ExportTable | ExportChart | ExportKpi | ExportText,
    Field(discriminator="kind"),
]


class ExportDocument(BaseModel):
    """Unified multi-format export document model shared with Rust axpoint-domain::export."""

    title: str
    subtitle: str = ""
    generated_at: datetime
    generated_by: str
    timezone: str = "UTC"
    watermark: str | None = None
    sections: list[ExportSectionUnion] = Field(default_factory=list)
    template_path: str | None = None
    placeholders: dict[str, str] = Field(default_factory=dict)
    csv_bom: bool = False
    page_size: PageSizeLiteral = "A4"
    orientation: OrientationLiteral = "portrait"


class RenderChartRequest(BaseModel):
    """Request body for POST /render/chart (Step 12 §12.3)."""

    option: dict[str, Any]
    width: int = Field(default=960, ge=64, le=4096)
    height: int = Field(default=540, ge=64, le=4096)
    format: ChartRenderFormatLiteral = "png"
    theme: Literal["light", "dark"] | None = None


class SidecarExportRequest(BaseModel):
    """Request body for POST /export/{format} (Step 12 §12.4)."""

    tenant_id: str
    job_id: str
    document: ExportDocument


class SidecarExportResponse(BaseModel):
    """Response body for POST /export/{format} (Step 12 §12.4)."""

    file_path: str
    file_size: int
    sha256: str
    file_name: str


MaskRuleLiteral = Literal[
    "NONE",
    "MASK_PHONE",
    "MASK_ID_CARD",
    "MASK_EMAIL",
    "MASK_BANK_CARD",
    "MASK_NAME",
    "MASK_ADDRESS",
    "HMAC_HASH",
    "REDACT",
]


class PiiSpanModel(BaseModel):
    """Detected PII character span returned by POST /pii/analyze (Step 13 §13.8.1)."""

    category: PiiCategory
    start: int = Field(ge=0)
    end: int = Field(ge=0)
    score: float = Field(ge=0.0, le=1.0)


class PiiAnalyzeRequest(BaseModel):
    """Request body for POST /pii/analyze (Step 13 §13.8.1)."""

    texts: list[str]
    language: str = "zh"
    score_threshold: float = Field(default=0.6, ge=0.0, le=1.0)


class PiiAnalyzeResponse(BaseModel):
    """Response body for POST /pii/analyze (Step 13 §13.8.1)."""

    results: list[list[PiiSpanModel]]


class PiiAnonymizeRequest(BaseModel):
    """Request body for POST /pii/anonymize (Step 13 §13.8.1)."""

    texts: list[str]
    rules: dict[PiiCategory, MaskRuleLiteral] = Field(default_factory=dict)
    language: str = "zh"
    score_threshold: float = Field(default=0.6, ge=0.0, le=1.0)
    tenant_id: str = "default"


class PiiAnonymizeResponse(BaseModel):
    """Response body for POST /pii/anonymize (Step 13 §13.8.1)."""

    texts: list[str]


class DecomposeEntitySuggestion(BaseModel):
    """Suggested normalized entity table extracted from a wide lake table (Step 41 §41.2)."""

    entity_name: str
    key_column: str
    tier: Literal["STATIC_FACT", "EVENT_DYNAMIC"] = "STATIC_FACT"
    columns: list[str] = Field(default_factory=list)
    distinct_keys: int = 0
    functional_purity: float = Field(default=1.0, ge=0.0, le=1.0)
    derived_sql: str = ""


class DecomposeLinkSuggestion(BaseModel):
    """Suggested foreign-key relationship link between decomposed entities (Step 41 §41.2)."""

    link_name: str
    src_entity: str
    dst_entity: str
    src_key_column: str
    fk_column: str


class DecomposePreviewRequest(BaseModel):
    """Request body for POST /lake/decompose_preview (Step 41 §41.2)."""

    tenant_id: str
    lake_table: str
    sample_rows: int = Field(default=5_000, ge=10, le=20_000)
    purity_threshold: float = Field(default=0.98, ge=0.5, le=1.0)


class DecomposePreviewResponse(BaseModel):
    """Response body for POST /lake/decompose_preview (Step 41 §41.2)."""

    lake_table: str
    sampled_rows: int
    total_columns: int
    suggested_entities: list[DecomposeEntitySuggestion] = Field(default_factory=list)
    suggested_links: list[DecomposeLinkSuggestion] = Field(default_factory=list)


# ============================================================================
# Phase 7 (Step 47~52): Scientific Modeling, ER, Ontology, Forecast, Graph,
# Causal, Prescriptive Optimization, and Digital Twin Contracts
# ============================================================================

ParserEngineLiteral = Literal[
    "AUTO",
    "PYMUPDF",
    "MINERU",
    "DOCLING",
]

ErModeLiteral = Literal["DEDUPE", "LINK"]

ErComparisonKindLiteral = Literal[
    "EXACT",
    "JARO_WINKLER",
    "LEVENSHTEIN",
    "NUMERIC_TOLERANCE",
]

OntologyExportFormatLiteral = Literal[
    "LINKML_YAML",
    "OWL_TURTLE",
    "JSON_SCHEMA",
    "SHACL",
]

ForecastModelKindLiteral = Literal[
    "AUTO_ARIMA",
    "AUTO_ETS",
    "AUTO_THETA",
    "SEASONAL_NAIVE",
    "LIGHTGBM_CONFORMAL",
]

ForecastReconciliationLiteral = Literal[
    "NONE",
    "BOTTOM_UP",
    "TOP_DOWN",
    "MINT_SHRINK",
]

GraphAlgoLiteral = Literal[
    "DEGREE",
    "PAGERANK",
    "STRONGLY_CONNECTED",
    "WEAKLY_CONNECTED",
    "CONNECTED_COMPONENTS",
    "LABEL_PROPAGATION",
    "LOUVAIN",
    "BETWEENNESS_CENTRALITY",
    "KCORE",
    "LEIDEN_MULTIPLEX",
    "TEMPORAL_MOTIF",
    "MAX_FLOW_MIN_CUT",
    "HYPERGRAPH_CENTRALITY",
    "NESTED_SBM",
    "WEIGHTED_BETWEENNESS_APPROX",
]

OptimizeSolverKindLiteral = Literal[
    "ORTOOLS_CPSAT",
    "ORTOOLS_VRP",
    "HIGHS_MIP",
    "SCIP_MINLP",
    "CASADI_NMPC",
]

OptimizeDirectionLiteral = Literal["MINIMIZE", "MAXIMIZE"]

OptimizeStatusLiteral = Literal[
    "PENDING",
    "RUNNING",
    "OPTIMAL",
    "FEASIBLE",
    "INFEASIBLE",
    "TIMEOUT",
    "FAILED",
]

CausalRunKindLiteral = Literal[
    "DISCOVERY_PCMCI",
    "DISCOVERY_LPCMCI",
    "RCA_ANOMALY",
    "RCA_DISTRIBUTION_SHIFT",
    "INFLUENCE_MEU",
]

FmiVersionLiteral = Literal["2.0", "3.0"]

PhysicsEngineKindLiteral = Literal[
    "PANDAPOWER_AC_PF",
    "PANDAPOWER_DC_OPF",
    "PYSD_ODE",
    "SIMPY_DES",
]


class ErComparisonRuleModel(BaseModel):
    """Fellegi-Sunter comparison rule for POST /er/link (Step 47 §47.0)."""

    column: str
    kind: ErComparisonKindLiteral = "EXACT"
    thresholds: list[float] = Field(default_factory=list)


class SidecarErLinkRequest(BaseModel):
    """Request body for POST /er/link (Step 47 §47.0)."""

    tenant_id: str
    mode: ErModeLiteral = "DEDUPE"
    lake_tables: list[str] = Field(default_factory=list)
    inline_records: list[dict[str, Any]] = Field(default_factory=list)
    unique_id_column: str = "id"
    blocking_rules: list[str] = Field(default_factory=list)
    comparisons: list[ErComparisonRuleModel] = Field(default_factory=list)
    match_threshold: float = Field(default=0.65, ge=0.0, le=1.0)
    auto_merge_threshold: float = Field(default=0.95, ge=0.0, le=1.0)
    max_candidates: int = Field(default=5_000, ge=1, le=50_000)
    random_seed: int = 42


class SidecarErCandidate(BaseModel):
    """Single probabilistic ER candidate pair emitted by POST /er/link."""

    left_source: str
    left_key: str
    right_source: str
    right_key: str
    match_probability: float = Field(ge=0.0, le=1.0)
    match_weight: float
    cluster_id: str
    bayes_breakdown: dict[str, Any] = Field(default_factory=dict)


class SidecarErLinkResponse(BaseModel):
    """Response body for POST /er/link (Step 47 §47.0)."""

    pairs_evaluated: int = Field(ge=0)
    candidates: list[SidecarErCandidate] = Field(default_factory=list)
    model_params_json: dict[str, Any] = Field(default_factory=dict)
    duration_ms: int = Field(default=0, ge=0)


class OntologyExportRequest(BaseModel):
    """Request body for POST /ontology/export (Step 47 §47.0)."""

    subgraph_slug: str = "main"
    format: OntologyExportFormatLiteral = "LINKML_YAML"
    schema_doc: dict[str, Any] = Field(default_factory=dict)


class OntologyExportResponse(BaseModel):
    """Response body for POST /ontology/export (Step 47 §47.0)."""

    format: OntologyExportFormatLiteral
    content_type: str
    content: str
    class_count: int = Field(default=0, ge=0)
    relation_count: int = Field(default=0, ge=0)


class OntologyImportRequest(BaseModel):
    """Request body for POST /ontology/import (Step 47 §47.0)."""

    subgraph_slug: str = "main"
    format: OntologyExportFormatLiteral = "LINKML_YAML"
    content: str
    summary: str | None = None


class OntologyImportResponse(BaseModel):
    """Response body for POST /ontology/import (Step 47 §47.0)."""

    draft_id: str | None = None
    schema_doc: dict[str, Any] = Field(default_factory=dict)
    warnings: list[str] = Field(default_factory=list)


class ForecastHierarchyEdgeModel(BaseModel):
    """Parent-child hierarchy edge for reconciled forecasting (Step 47 §47.0)."""

    parent_id: str
    child_id: str


class ForecastRunRequest(BaseModel):
    """Request body for POST /forecast/run (Step 47 §47.0)."""

    dataset_name: str
    time_col: str
    entity_col: str
    value_col: str
    model_kind: ForecastModelKindLiteral = "AUTO_ETS"
    reconciliation: ForecastReconciliationLiteral = "NONE"
    horizon_steps: int = Field(ge=1, le=365)
    embargo_steps: int = Field(default=0, ge=0, le=365)
    conformal_alpha: float | None = Field(default=None, gt=0.0, lt=0.5)
    hierarchy_edges: list[ForecastHierarchyEdgeModel] = Field(default_factory=list)
    season_length: int | None = Field(default=None, ge=1, le=366)
    output_dataset: str | None = None
    random_seed: int = 42


class ForecastPointModel(BaseModel):
    """Single forecasted point with optional conformal bounds."""

    entity_id: str
    step: str
    y_hat: float
    pred_lower: float | None = None
    pred_upper: float | None = None


class ForecastRunResponse(BaseModel):
    """Response body for POST /forecast/run (Step 47 §47.0)."""

    run_id: str | None = None
    model_kind: ForecastModelKindLiteral
    reconciliation: ForecastReconciliationLiteral
    empirical_coverage: float | None = None
    max_reconciliation_error: float = 0.0
    points: list[ForecastPointModel] = Field(default_factory=list)
    metrics_json: dict[str, Any] = Field(default_factory=dict)
    output_dataset: str | None = None
    duration_ms: int = Field(default=0, ge=0)


class SidecarGraphEdgeInput(BaseModel):
    """Pure topology edge input for POST /graph/science/run (Step 47 §47.0)."""

    src: str
    dst: str
    edge_type: str
    weight: float = 1.0
    event_ts: datetime | None = None
    hyperedge_id: str | None = None


class SidecarGraphScienceRequest(BaseModel):
    """Request body for POST /graph/science/run (Step 47 §47.0)."""

    tenant_id: str
    algo: GraphAlgoLiteral
    nodes: list[str] = Field(default_factory=list)
    edges: list[SidecarGraphEdgeInput] = Field(default_factory=list)
    params: dict[str, Any] = Field(default_factory=dict)
    random_seed: int = 42
    timeout_sec: int = Field(default=60, ge=1, le=120)


class SidecarGraphNodeScore(BaseModel):
    """Per-node score/community output from POST /graph/science/run."""

    node_id: str
    score: float | None = None
    community: int | None = None
    hierarchy_path: list[int] = Field(default_factory=list)


class SidecarGraphScienceResponse(BaseModel):
    """Response body for POST /graph/science/run (Step 47 §47.0)."""

    algo: GraphAlgoLiteral
    engine: str
    node_count: int = Field(default=0, ge=0)
    edge_count: int = Field(default=0, ge=0)
    scores: list[SidecarGraphNodeScore] = Field(default_factory=list)
    diagnostics_json: dict[str, Any] = Field(default_factory=dict)
    duration_ms: int = Field(default=0, ge=0)


class CausalDiscoverRequest(BaseModel):
    """Request body for POST /causal/discover (Step 48 §48.0)."""

    subgraph_slug: str = "main"
    lake_table: str
    time_col: str
    variable_cols: list[str] = Field(min_length=2)
    run_kind: CausalRunKindLiteral = "DISCOVERY_PCMCI"
    ci_test: str = "PARCORR"
    tau_min: int = Field(default=1, ge=0, le=24)
    tau_max: int = Field(default=4, ge=1, le=24)
    fdr_alpha: float = Field(default=0.05, gt=0.0, lt=1.0)
    random_seed: int = 42


class CausalDiscoveredEdge(BaseModel):
    """Discovered lagged causal edge mapped to PROPOSED PropagationRule."""

    src_metric: str
    dst_metric: str
    lag_steps: int = Field(ge=0)
    coefficient: float
    p_value: float = Field(ge=0.0, le=1.0)
    maturity: Literal["PROPOSED"] = "PROPOSED"


class CausalDiscoverResponse(BaseModel):
    """Response body for POST /causal/discover (Step 48 §48.0)."""

    run_id: str | None = None
    proposed_draft_id: str | None = None
    sample_count: int = Field(default=0, ge=0)
    edges: list[CausalDiscoveredEdge] = Field(default_factory=list)
    duration_ms: int = Field(default=0, ge=0)


class CausalDagEdgeModel(BaseModel):
    """Directed edge in a causal DAG for DoWhy-GCM RCA (Step 48 §48.0)."""

    src: str
    dst: str


class CausalRcaRequest(BaseModel):
    """Request body for POST /causal/rca (Step 48 §48.0)."""

    subgraph_slug: str = "main"
    run_kind: CausalRunKindLiteral = "RCA_ANOMALY"
    dag_edges: list[CausalDagEdgeModel] = Field(default_factory=list)
    target_node: str
    baseline_rows: list[dict[str, float]] = Field(default_factory=list)
    anomaly_rows: list[dict[str, float]] = Field(default_factory=list)
    lake_table: str | None = None
    random_seed: int = 42


class CausalRcaNodeAttribution(BaseModel):
    """Upstream root-cause attribution score for a causal node."""

    node: str
    contribution: float
    ci_low: float | None = None
    ci_high: float | None = None
    share: float = Field(ge=0.0, le=1.0)


class CausalRcaResponse(BaseModel):
    """Response body for POST /causal/rca (Step 48 §48.0)."""

    run_id: str | None = None
    target_node: str
    attributions: list[CausalRcaNodeAttribution] = Field(default_factory=list)
    duration_ms: int = Field(default=0, ge=0)


class InfluenceDiagramRequest(BaseModel):
    """Request body for POST /causal/influence-diagram (Step 48 §48.0)."""

    subgraph_slug: str = "main"
    diagram_spec: dict[str, Any] = Field(default_factory=dict)
    evidence: dict[str, str] = Field(default_factory=dict)


class InfluenceDecisionPolicy(BaseModel):
    """Optimal MEU decision policy for a single decision node."""

    decision_node: str
    recommended_state: str
    expected_utility: float
    state_utilities: dict[str, float] = Field(default_factory=dict)


class InfluenceDiagramResponse(BaseModel):
    """Response body for POST /causal/influence-diagram (Step 48 §48.0)."""

    run_id: str | None = None
    max_expected_utility: float
    policies: list[InfluenceDecisionPolicy] = Field(default_factory=list)
    duration_ms: int = Field(default=0, ge=0)


class OptimizeObjectiveSpecModel(BaseModel):
    """Objective specification for POST /optimize/solve (Step 48 §48.0)."""

    target_node_id: str | None = None
    target_type_name: str | None = None
    metric_key: str
    direction: OptimizeDirectionLiteral = "MINIMIZE"


class OptimizeVariableDomainModel(BaseModel):
    """Tunable decision variable domain for POST /optimize/solve."""

    target_node_id: str
    metric_key: str
    mode: Literal["RATIO", "ADD", "ABSOLUTE"] = "RATIO"
    min_value: float
    max_value: float
    step_size: float | None = None
    discrete_values: list[float] = Field(default_factory=list)
    at_step: int = Field(default=0, ge=0)


class OptimizeSolveRequest(BaseModel):
    """Request body for POST /optimize/solve (Step 48 §48.0)."""

    name: str
    solver_kind: OptimizeSolverKindLiteral = "ORTOOLS_CPSAT"
    objective: OptimizeObjectiveSpecModel
    variables: list[OptimizeVariableDomainModel] = Field(default_factory=list)
    constraints: list[dict[str, Any]] = Field(default_factory=list)
    solver_payload: dict[str, Any] = Field(default_factory=dict)
    time_limit_sec: int = Field(default=30, ge=1, le=60)
    num_workers: int = Field(default=2, ge=1, le=4)
    random_seed: int = 42


class OptimizeSolveResponse(BaseModel):
    """Response body for POST /optimize/solve (Step 48 §48.0)."""

    optimization_id: str | None = None
    linked_scenario_id: str | None = None
    status: OptimizeStatusLiteral
    objective_value: float | None = None
    optimality_gap: float | None = None
    proposed_actions: list[dict[str, Any]] = Field(default_factory=list)
    binding_constraints: list[str] = Field(default_factory=list)
    shadow_prices: dict[str, float] = Field(default_factory=dict)
    verified_by_forward_kernel: bool = False
    residual_breaches: list[dict[str, Any]] = Field(default_factory=list)
    diagnostics_json: dict[str, Any] = Field(default_factory=dict)
    duration_ms: int = Field(default=0, ge=0)


class FmuSimulateRequest(BaseModel):
    """Request body for POST /twin/fmu/simulate (Step 48 §48.0)."""

    model_slug: str
    storage_rel_path: str | None = None
    sha256_hex: str | None = None
    start_time: float = 0.0
    stop_time: float
    step_size: float = Field(gt=0.0)
    start_values: dict[str, float] = Field(default_factory=dict)
    input_series: dict[str, list[float]] = Field(default_factory=dict)
    output_vars: list[str] = Field(default_factory=list)


class FmuSimulateResponse(BaseModel):
    """Response body for POST /twin/fmu/simulate (Step 48 §48.0)."""

    fmi_version: FmiVersionLiteral
    timestamps: list[float] = Field(default_factory=list)
    outputs: dict[str, list[float]] = Field(default_factory=dict)
    duration_ms: int = Field(default=0, ge=0)


class IndustryPhysicsRequest(BaseModel):
    """Request body for POST /twin/industry/run (Step 48 §48.0)."""

    pack_id: str
    engine_kind: PhysicsEngineKindLiteral
    spec_json: dict[str, Any] = Field(default_factory=dict)
    random_seed: int = 42


class IndustryPhysicsResponse(BaseModel):
    """Response body for POST /twin/industry/run (Step 48 §48.0)."""

    engine_kind: PhysicsEngineKindLiteral
    converged: bool
    result_json: dict[str, Any] = Field(default_factory=dict)
    duration_ms: int = Field(default=0, ge=0)

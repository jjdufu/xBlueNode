//! Canonical platform-wide enumerations defined in `docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md`.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::AppError;

macro_rules! define_str_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$vmeta:meta])*
                $variant:ident => $str_val:literal
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(
                $(#[$vmeta])*
                #[serde(rename = $str_val)]
                $variant,
            )+
        }

        impl $name {
            /// All variants of this enumeration in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// Returns the canonical wire and database string representation.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $str_val,)+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = AppError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($str_val => Ok(Self::$variant),)+
                    other => Err(AppError::bad(
                        "INVALID_ARGUMENT",
                        format!("unknown {} value: {other}", stringify!($name)),
                    )),
                }
            }
        }
    };
}

define_str_enum! {
    /// Logical column or property data type.
    pub enum DataType {
        /// UTF-8 text string.
        String => "STRING",
        /// 64-bit signed integer.
        Int64 => "INT64",
        /// IEEE-754 double precision float.
        Float64 => "FLOAT64",
        /// Exact fixed-point decimal.
        Decimal => "DECIMAL",
        /// Boolean flag.
        Boolean => "BOOLEAN",
        /// Calendar date without time.
        Date => "DATE",
        /// UTC timestamp with timezone.
        Timestamp => "TIMESTAMP",
        /// Raw byte sequence.
        Binary => "BINARY",
        /// Arbitrary JSON value.
        Json => "JSON",
        /// Homogeneous list/array value.
        List => "LIST",
        /// Structured record value.
        Struct => "STRUCT",
    }
}

define_str_enum! {
    /// Personally identifiable or sensitive information classification.
    pub enum PiiCategory {
        /// Not sensitive.
        None => "NONE",
        /// Mobile or landline phone number.
        Phone => "PHONE",
        /// National identity card number.
        IdCard => "ID_CARD",
        /// Electronic mail address.
        Email => "EMAIL",
        /// Bank or payment card number.
        BankCard => "BANK_CARD",
        /// Personal full name.
        Name => "NAME",
        /// Street or postal address.
        Address => "ADDRESS",
        /// Credential, key, or token secret.
        Secret => "SECRET",
    }
}

define_str_enum! {
    /// Dynamic masking rule applied across query, LLM prompt, and export boundaries.
    pub enum MaskRule {
        /// Return value unchanged.
        None => "NONE",
        /// Mask middle digits of a phone number.
        MaskPhone => "MASK_PHONE",
        /// Mask date/serial digits of an ID card.
        MaskIdCard => "MASK_ID_CARD",
        /// Mask local part of an email address.
        MaskEmail => "MASK_EMAIL",
        /// Mask all but trailing digits of a bank card.
        MaskBankCard => "MASK_BANK_CARD",
        /// Mask given name characters.
        MaskName => "MASK_NAME",
        /// Mask detailed street/building segments.
        MaskAddress => "MASK_ADDRESS",
        /// Deterministic tenant-keyed HMAC digest.
        HmacHash => "HMAC_HASH",
        /// Replace entire value with `[REDACTED]`.
        Redact => "REDACT",
    }
}

define_str_enum! {
    /// Supported `AxHub` data source connector types.
    pub enum ConnectorType {
        /// Direct file upload.
        FileUpload => "FILE_UPLOAD",
        /// S3-compatible object storage.
        S3 => "S3",
        /// SSH File Transfer Protocol server.
        Sftp => "SFTP",
        /// Apache Hadoop Distributed File System (`WebHDFS`).
        Hdfs => "HDFS",
        /// PostgreSQL database.
        Postgres => "POSTGRES",
        /// `MySQL` / `MariaDB` database.
        Mysql => "MYSQL",
        /// Microsoft SQL Server.
        Mssql => "MSSQL",
        /// Oracle Database.
        Oracle => "ORACLE",
        /// `SQLite` database file.
        Sqlite => "SQLITE",
        /// `ClickHouse` analytical database.
        Clickhouse => "CLICKHOUSE",
        /// Dameng (DM8) relational database.
        Dameng => "DAMENG",
        /// `KingbaseES` relational database.
        Kingbase => "KINGBASE",
        /// `openGauss` relational database.
        Opengauss => "OPENGAUSS",
        /// `OceanBase` distributed database.
        Oceanbase => "OCEANBASE",
        /// `TiDB` distributed SQL database.
        Tidb => "TIDB",
        /// Apache Doris analytical warehouse.
        Doris => "DORIS",
        /// `StarRocks` analytical warehouse.
        Starrocks => "STARROCKS",
        /// Apache Hive data warehouse.
        Hive => "HIVE",
        /// `Trino` / `Presto` distributed federated SQL query engine.
        Trino => "TRINO",
        /// `MongoDB` document store.
        Mongodb => "MONGODB",
        /// Redis key-value store.
        Redis => "REDIS",
        /// Elasticsearch search cluster.
        Elasticsearch => "ELASTICSEARCH",
        /// Apache Cassandra wide-column store.
        Cassandra => "CASSANDRA",
        /// Apache `HBase` wide-column store.
        Hbase => "HBASE",
        /// `Neo4j` property graph database.
        Neo4j => "NEO4J",
        /// `InfluxDB` time-series database.
        Influxdb => "INFLUXDB",
        /// `TDengine` time-series database.
        Tdengine => "TDENGINE",
        /// Apache `IoTDB` time-series database.
        Iotdb => "IOTDB",
        /// Apache Kafka / Redpanda stream.
        Kafka => "KAFKA",
        /// MQTT broker topic stream.
        Mqtt => "MQTT",
        /// Apache Pulsar topic stream.
        Pulsar => "PULSAR",
        /// REST HTTP API endpoint.
        RestApi => "REST_API",
        /// `GraphQL` HTTP endpoint.
        Graphql => "GRAPHQL",
        /// Inbound HTTP webhook receiver.
        Webhook => "WEBHOOK",
        /// Tenant-gated extension pack data feed (`02-STEP37` §37.2).
        ExtensionFeed => "EXTENSION_FEED",
    }
}

define_str_enum! {
    /// Dataset origin category in `AxHub`.
    pub enum SourceKind {
        /// Table extracted from an uploaded file.
        FileTable => "FILE_TABLE",
        /// Table or view from a relational database.
        SqlTable => "SQL_TABLE",
        /// Collection or key pattern from a `NoSQL` store.
        NosqlCollection => "NOSQL_COLLECTION",
        /// Measurement or super-table from a time-series store.
        Timeseries => "TIMESERIES",
        /// Message queue or event stream topic.
        Stream => "STREAM",
        /// Polled REST or `GraphQL` API resource.
        ApiResource => "API_RESOURCE",
        /// Inbound webhook event buffer.
        WebhookStream => "WEBHOOK_STREAM",
        /// Derived SQL transformation view.
        DerivedView => "DERIVED_VIEW",
    }
}

define_str_enum! {
    /// Lake ingestion synchronization semantics.
    pub enum SyncMode {
        /// Full table replacement snapshot.
        Snapshot => "SNAPSHOT",
        /// Append-only incremental ingestion.
        Append => "APPEND",
        /// Primary-key merge/upsert ingestion.
        Upsert => "UPSERT",
        /// Log-based change data capture (`pgoutput` / MySQL `ROW` binlog) capturing physical deletes (`07-STEP29` §29.1).
        LogCdc => "LOG_CDC",
        /// Explicit opt-in bounded primary-key snapshot diff (`<= 200,000` rows) when logical replication slots are unavailable (`01-STEP41` §41.2).
        SnapshotPkDiff => "SNAPSHOT_PK_DIFF",
    }
}

define_str_enum! {
    /// Data quality assertion rule kind.
    pub enum QualityRuleKind {
        /// Column must contain no null values.
        NotNull => "NOT_NULL",
        /// Column values must be unique.
        Unique => "UNIQUE",
        /// Numeric or temporal values must fall within `[min, max]`.
        Range => "RANGE",
        /// String values must match regular expression.
        Regex => "REGEX",
        /// Values must belong to an allowed set (`03-STEP02` canonical name).
        AllowedValues => "ALLOWED_VALUES",
        /// Values must belong to an allowed set (`A1` alias).
        EnumSet => "ENUM_SET",
        /// Latest timestamp must be within freshness threshold (`03-STEP02` canonical name).
        Freshness => "FRESHNESS",
        /// Latest timestamp must be within freshness threshold (`A1` alias).
        FreshnessMinutes => "FRESHNESS_MINUTES",
        /// Table must contain at least minimum rows.
        RowCountMin => "ROW_COUNT_MIN",
    }
}

define_str_enum! {
    /// Lifecycle status of background, sync, or export jobs.
    pub enum JobStatus {
        /// Queued and awaiting worker lease.
        Pending => "PENDING",
        /// Currently leased and executing.
        Running => "RUNNING",
        /// Finished successfully.
        Succeeded => "SUCCEEDED",
        /// Exhausted retries or encountered terminal failure.
        Failed => "FAILED",
        /// Explicitly canceled by an operator.
        Canceled => "CANCELED",
        /// Expired past deadline or retention window.
        Expired => "EXPIRED",
    }
}

define_str_enum! {
    /// Persistent `ax_jobs` task category.
    pub enum JobKind {
        /// Synchronize an `AxHub` dataset into `DuckLake`.
        SyncDataset => "SYNC_DATASET",
        /// Parse an uploaded file via `AxParser`.
        ParseFile => "PARSE_FILE",
        /// Execute a single `AxFlow` DAG operator step.
        FlowStep => "FLOW_STEP",
        /// Render and package a document export.
        Export => "EXPORT",
        /// Evaluate alerting rules.
        RuleEval => "RULE_EVAL",
        /// Compute time-series metric rollups.
        Rollup => "ROLLUP",
        /// Compact snapshots and clean orphan lake files.
        LakeMaintenance => "LAKE_MAINTENANCE",
        /// Enforce data retention cleanup policies.
        Retention => "RETENTION",
        /// Re-encrypt stored credentials under a rotated key.
        CredentialRotate => "CREDENTIAL_ROTATE",
        /// Execute platform backup workflow.
        Backup => "BACKUP",
        /// Generate vector embeddings for `BlueNode` records.
        EmbedNodes => "EMBED_NODES",
        /// Materialize `xBlueStudio` dataset-to-node mappings.
        MapMaterialize => "MAP_MATERIALIZE",
        /// Recompute dynamic graph rollup/derived metrics.
        GraphAggregate => "GRAPH_AGGREGATE",
        /// Synchronize hypergraph entities with business nodes.
        KnowledgeSync => "KNOWLEDGE_SYNC",
    }
}

define_str_enum! {
    /// Transactional `ax_outbox` event topic.
    pub enum OutboxTopic {
        /// Dataset synchronization completed.
        DatasetSynced => "dataset.synced",
        /// One or more business node metrics changed.
        NodeMetricsChanged => "node.metrics_changed",
        /// Business node created or updated.
        NodeUpserted => "node.upserted",
        /// Human approval step decided.
        ApprovalDecided => "approval.decided",
        /// Simulation decision applied to production.
        SimApplied => "sim.applied",
        /// Operational alert opened.
        AlertOpened => "alert.opened",
        /// Operational alert resolved.
        AlertResolved => "alert.resolved",
        /// Document export job finished.
        ExportFinished => "export.finished",
        /// Domain object `ActionSpec` committed with `trigger_flow_slug` (`03-STEP43` §43.0).
        ObjectActionTriggered => "object.action_triggered",
        /// Downstream external `AxFlow` sync failed after object action commit (`03-STEP43` §43.0).
        ActionSyncFailed => "action.sync_failed",
    }
}

define_str_enum! {
    /// Retention policy target table/artifact class.
    pub enum RetentionTarget {
        /// Raw `xb_metric_series` points.
        MetricSeries => "METRIC_SERIES",
        /// Minute-grain `xb_metric_rollups` rows.
        MetricRollupMinute => "METRIC_ROLLUP_MINUTE",
        /// Append-only `sec_audit_logs` records.
        Audit => "AUDIT",
        /// Generated export files on disk.
        ExportFile => "EXPORT_FILE",
        /// `AxFlow` step execution logs.
        FlowStepLog => "FLOW_STEP_LOG",
        /// Completed `ax_jobs` rows.
        Job => "JOB",
        /// Processed `ax_outbox` events.
        Outbox => "OUTBOX",
        /// Historical `DuckLake` snapshots.
        LakeSnapshot => "LAKE_SNAPSHOT",
        /// Inbound stream/webhook message buffers.
        Message => "MESSAGE",
        /// `AxAnalytics` SQL execution history.
        QueryHistory => "QUERY_HISTORY",
        /// `AxAgent` multi-turn conversations.
        Conversation => "CONVERSATION",
        /// Inbound enterprise IM event deduplication and expired bind challenges (`07-STEP21`).
        ImEventDedup => "IM_EVENT_DEDUP",
    }
}

define_str_enum! {
    /// Relationship cardinality constraint in `xBlueStudio`.
    pub enum Cardinality {
        /// 1:1 relationship.
        OneToOne => "ONE_TO_ONE",
        /// 1:N relationship.
        OneToMany => "ONE_TO_MANY",
        /// N:1 relationship.
        ManyToOne => "MANY_TO_ONE",
        /// N:M relationship.
        ManyToMany => "MANY_TO_MANY",
    }
}

define_str_enum! {
    /// Department subgraph alignment and merge strategy.
    pub enum SubgraphMergeStrategy {
        /// Reuse main-graph node type directly.
        ReuseMain => "REUSE_MAIN",
        /// Extend main-graph node type with subgraph properties.
        ExtendProps => "EXTEND_PROPS",
        /// Keep distinct types connected by a bridge relation.
        BridgeLink => "BRIDGE_LINK",
    }
}

define_str_enum! {
    /// Built-in `AxGraph` topology analysis algorithm.
    pub enum GraphAlgo {
        /// In/out/total degree centrality.
        Degree => "DEGREE",
        /// Damped `PageRank` centrality.
        Pagerank => "PAGERANK",
        /// Directed strongly connected components.
        StronglyConnected => "STRONGLY_CONNECTED",
        /// Undirected weakly connected components.
        WeaklyConnected => "WEAKLY_CONNECTED",
        /// Deterministic asynchronous label propagation communities.
        LabelPropagation => "LABEL_PROPAGATION",
        /// Connected components unified endpoint identifier.
        ConnectedComponents => "CONNECTED_COMPONENTS",
        /// Modularity-optimizing community detection (`02-STEP42` §42.0).
        Louvain => "LOUVAIN",
        /// Exact Brandes shortest-path betweenness centrality (`02-STEP42` §42.0).
        BetweennessCentrality => "BETWEENNESS_CENTRALITY",
        /// Iterative `k`-core decomposition degeneracy coreness (`02-STEP42` §42.0).
        Kcore => "KCORE",
        /// Multiplex or temporal-coupled Leiden community detection (`01-STEP47` §47.0).
        LeidenMultiplex => "LEIDEN_MULTIPLEX",
        /// Temporal 3-node motif counting over timestamped edge events (`01-STEP47` §47.0).
        TemporalMotif => "TEMPORAL_MOTIF",
        /// Maximum flow and minimum cut capacity bottleneck analysis (`01-STEP47` §47.0).
        MaxFlowMinCut => "MAX_FLOW_MIN_CUT",
        /// Higher-order hypergraph s-centrality and s-connected components (`01-STEP47` §47.0).
        HypergraphCentrality => "HYPERGRAPH_CENTRALITY",
        /// Bayesian nested stochastic block model hierarchical communities (`01-STEP47` §47.0).
        NestedSbm => "NESTED_SBM",
        /// Truncated weighted Brandes betweenness centrality approximation (`01-STEP47` §47.0).
        WeightedBetweennessApprox => "WEIGHTED_BETWEENNESS_APPROX",
    }
}

define_str_enum! {
    /// Aggregation function for rollups, pivots, and metrics.
    pub enum AggFn {
        /// Arithmetic sum.
        Sum => "SUM",
        /// Arithmetic mean.
        Avg => "AVG",
        /// Row or value count.
        Count => "COUNT",
        /// Approximate or exact distinct count.
        CountDistinct => "COUNT_DISTINCT",
        /// Minimum value.
        Min => "MIN",
        /// Maximum value.
        Max => "MAX",
        /// Exact median (50th percentile).
        Median => "MEDIAN",
        /// Latest value ordered by timestamp.
        Last => "LAST",
    }
}

define_str_enum! {
    /// Provenance tag on `xb_metric_series` points.
    pub enum MetricSourceTag {
        /// Written by dataset/connector synchronization.
        Sync => "SYNC",
        /// Computed by graph rollup aggregation.
        Aggregation => "AGGREGATION",
        /// Computed by derived formula evaluation.
        Derived => "DERIVED",
        /// Emitted by an `AxFlow` or `xBlueView` writeback action.
        Action => "ACTION",
        /// Entered manually via API or Studio.
        Manual => "MANUAL",
        /// Written by a graph algorithm execution.
        Algorithm => "ALGORITHM",
    }
}

define_str_enum! {
    /// Pre-aggregation time bucket granularity.
    pub enum RollupGrain {
        /// 1-minute bucket (UTC).
        Minute => "MINUTE",
        /// 1-hour bucket (UTC).
        Hour => "HOUR",
        /// 1-day bucket (tenant timezone).
        Day => "DAY",
        /// 1-month bucket (tenant timezone).
        Month => "MONTH",
    }
}

define_str_enum! {
    /// `AxFlow` DAG node operator type.
    pub enum FlowOperator {
        /// Trigger dataset synchronization or file parse.
        SourceIngest => "SOURCE_INGEST",
        /// Materialize a `DuckDB` SQL transformation.
        SqlTransform => "SQL_TRANSFORM",
        /// Extract structured fields/triples via LLM.
        LlmExtract => "LLM_EXTRACT",
        /// Materialize dataset rows into `BlueNode`s.
        XblueMap => "XBLUE_MAP",
        /// Trigger dynamic graph rollup recomputation.
        AggTrigger => "AGG_TRIGGER",
        /// Run an `AxSim` causal simulation scenario.
        CausalSim => "CAUSAL_SIM",
        /// Pause workflow for human approval decision.
        HumanApproval => "HUMAN_APPROVAL",
        /// Emit writeback action log and outbox event.
        ActionEmit => "ACTION_EMIT",
        /// Invoke external HTTP endpoint.
        HttpCall => "HTTP_CALL",
        /// Delegate subtask to an `AxAgent` instance.
        AgentTask => "AGENT_TASK",
        /// Cross-sectional scorecard, regime classification, or purged tabular ranker (`03-STEP38` §38.2).
        TabularScore => "TABULAR_SCORE",
        /// Constrained panel-slot trajectory replay (`03-STEP38` §38.2).
        PanelReplay => "PANEL_REPLAY",
        /// Prescriptive constrained optimization solver (`04-STEP50` §50.0).
        OptimizeSolve => "OPTIMIZE_SOLVE",
        /// Counterfactual causal root-cause attribution (`04-STEP50` §50.0).
        CausalRca => "CAUSAL_RCA",
        /// Probabilistic Fellegi-Sunter entity resolution (`04-STEP50` §50.0).
        EntityResolve => "ENTITY_RESOLVE",
        /// Multi-series statistical and hierarchical reconciled forecasting (`04-STEP50` §50.0).
        ForecastSeries => "FORECAST_SERIES",
        /// FMI 2.0/3.0 physical co-simulation step operator (`04-STEP50` §50.0).
        FmuCoSim => "FMU_CO_SIM",
    }
}

define_str_enum! {
    /// Execution trigger source for `AxFlow` pipelines.
    pub enum TriggerType {
        /// Triggered interactively by a user.
        Manual => "MANUAL",
        /// Triggered on a cron schedule.
        Cron => "CRON",
        /// Triggered by a matching `ax_outbox` event.
        OutboxEvent => "OUTBOX_EVENT",
        /// Triggered by an inbound flow webhook.
        Webhook => "WEBHOOK",
        /// Triggered via a published REST endpoint.
        Api => "API",
        /// Triggered via an MCP tool call.
        Mcp => "MCP",
        /// Triggered by an operational alert rule.
        Rule => "RULE",
        /// Triggered when applying an `AxSim` decision.
        SimApply => "SIM_APPLY",
    }
}

define_str_enum! {
    /// Lifecycle status of an `AxFlow` run.
    pub enum RunStatus {
        /// Run created and waiting to start.
        Pending => "PENDING",
        /// At least one step is executing or ready.
        Running => "RUNNING",
        /// Blocked on a `HUMAN_APPROVAL` gate.
        WaitingApproval => "WAITING_APPROVAL",
        /// All reachable terminal steps succeeded.
        Succeeded => "SUCCEEDED",
        /// Run terminated due to step failure.
        Failed => "FAILED",
        /// Canceled by user request.
        Canceled => "CANCELED",
    }
}

define_str_enum! {
    /// Lifecycle status of an individual `AxFlow` step.
    pub enum StepStatus {
        /// Waiting on upstream dependencies.
        Pending => "PENDING",
        /// Currently executing.
        Running => "RUNNING",
        /// Awaiting human approval decision.
        WaitingApproval => "WAITING_APPROVAL",
        /// Completed successfully.
        Succeeded => "SUCCEEDED",
        /// Failed after configured retries.
        Failed => "FAILED",
        /// Skipped due to branch condition or upstream failure.
        Skipped => "SKIPPED",
    }
}

define_str_enum! {
    /// Deployment and publishing stage environment.
    pub enum Environment {
        /// Mutable testing/staging environment.
        Test => "TEST",
        /// Version-pinned production environment.
        Prod => "PROD",
    }
}

define_str_enum! {
    /// Target resource kind exposed by `AxAgent` publishing.
    pub enum EndpointKind {
        /// Parameterized saved SQL query.
        SavedQuery => "SAVED_QUERY",
        /// Semantic layer metric definition.
        Metric => "METRIC",
        /// `AxFlow` pipeline.
        Flow => "FLOW",
        /// Configured `AxAgent` assistant.
        Agent => "AGENT",
        /// Published `xBlueStudio` domain object type.
        ObjectType => "OBJECT_TYPE",
    }
}

/// Alias for [`EndpointKind`] used by `xBlueStudio` domain packaging contracts (`05-STEP19` §19.3.1).
pub type PublishedKind = EndpointKind;

define_str_enum! {
    /// Operational rule and alert severity level.
    pub enum Severity {
        /// Informational notice.
        Info => "INFO",
        /// Warning requiring attention.
        Warn => "WARN",
        /// Critical incident requiring immediate action.
        Critical => "CRITICAL",
    }
}

define_str_enum! {
    /// Lifecycle state of an operational alert.
    pub enum AlertStatus {
        /// Newly triggered and unacknowledged.
        Open => "OPEN",
        /// Acknowledged by an operator.
        Ack => "ACK",
        /// Condition cleared or manually resolved.
        Resolved => "RESOLVED",
    }
}

define_str_enum! {
    /// Notification delivery channel kind.
    pub enum NotifyKind {
        /// Generic signed HTTP webhook.
        Webhook => "WEBHOOK",
        /// SMTP email delivery.
        Email => "EMAIL",
        /// Enterprise `WeChat` bot webhook.
        Wecom => "WECOM",
        /// `DingTalk` bot webhook.
        Dingtalk => "DINGTALK",
        /// Feishu / Lark bot webhook.
        Feishu => "FEISHU",
    }
}

define_str_enum! {
    /// Perturbation mode for an `AxSim` intervention.
    pub enum InterventionMode {
        /// Multiply baseline by `(1 + value)`.
        Ratio => "RATIO",
        /// Add `value` to baseline.
        Add => "ADD",
        /// Override metric directly to `value`.
        Absolute => "ABSOLUTE",
    }
}

define_str_enum! {
    /// Visual component type in `xBlueView` dashboards.
    pub enum WidgetKind {
        /// Single KPI value and trend card.
        KpiCard => "KPI_CARD",
        /// Paginated data table.
        Table => "TABLE",
        /// Cross-tabulated OLAP pivot table.
        PivotTable => "PIVOT_TABLE",
        /// Time-series or category line chart.
        LineChart => "LINE_CHART",
        /// Vertical or horizontal bar chart.
        BarChart => "BAR_CHART",
        /// Proportional pie/donut chart.
        PieChart => "PIE_CHART",
        /// Two-dimensional scatter plot.
        Scatter => "SCATTER",
        /// Flow Sankey diagram.
        Sankey => "SANKEY",
        /// Matrix heatmap.
        Heatmap => "HEATMAP",
        /// Radial gauge indicator.
        Gauge => "GAUGE",
        /// Multi-axis radar chart.
        Radar => "RADAR",
        /// Interactive node-link graph topology view.
        GraphTopology => "GRAPH_TOPOLOGY",
        /// Geographic vector/tile map.
        Map => "MAP",
        /// 2D facility floor plan with node placements.
        FloorPlan => "FLOOR_PLAN",
        /// 3D `glTF`/GLB digital twin scene.
        Scene3d => "SCENE_3D",
        /// Live operational alert feed.
        AlertList => "ALERT_LIST",
        /// Side-by-side `AxSim` scenario comparison view.
        SimCompare => "SIM_COMPARE",
        /// One-click writeback action button.
        ActionButton => "ACTION_BUTTON",
        /// Parameterized writeback form bound to an `AxFlow`.
        ActionForm => "ACTION_FORM",
        /// Rich Markdown narrative note (raw HTML disabled).
        MarkdownNote => "MARKDOWN_NOTE",
        /// Four-value range envelope, moving-average bands, event markers, and sub-pane volume (`04-STEP39` §39.0).
        RangeCandlestick => "RANGE_CANDLESTICK",
        /// Multi-benchmark cumulative trajectory with regime shading and synchronized underwater drawdown (`04-STEP39` §39.0).
        TrajectoryDrawdown => "TRAJECTORY_DRAWDOWN",
    }
}

define_str_enum! {
    /// Static visual asset category in `xBlueView`.
    pub enum AssetKind {
        /// Raster or SVG 2D floor plan image.
        FloorPlanImage => "FLOOR_PLAN_IMAGE",
        /// `GeoJSON` boundary collection.
        Geojson => "GEOJSON",
        /// Custom node marker icon.
        Icon => "ICON",
        /// Binary `glTF` 2.0 (`.glb`) 3D twin model.
        Model3d => "MODEL_3D",
    }
}

define_str_enum! {
    /// Document export file format in `xBlueView`.
    pub enum ExportFormat {
        /// Microsoft Excel `.xlsx` workbook.
        Xlsx => "XLSX",
        /// UTF-8 CSV file.
        Csv => "CSV",
        /// Typeset PDF document.
        Pdf => "PDF",
        /// Microsoft Word `.docx` report.
        Docx => "DOCX",
        /// Microsoft `PowerPoint` `.pptx` deck.
        Pptx => "PPTX",
        /// Plain Markdown document.
        Markdown => "MARKDOWN",
    }
}

define_str_enum! {
    /// Resource security classification and user clearance level.
    pub enum Sensitivity {
        /// Publicly accessible within tenant.
        Public => "PUBLIC",
        /// Internal operational data.
        Internal => "INTERNAL",
        /// Confidential business data.
        Confidential => "CONFIDENTIAL",
        /// Strictly restricted secret data.
        Secret => "SECRET",
    }
}

define_str_enum! {
    /// Fine-grained RBAC/ABAC permission token in `AxGuard`.
    pub enum Permission {
        /// Read datasets, graph nodes, queries, and dashboards.
        DataRead => "DATA_READ",
        /// Upload documents, write metrics, and trigger dataset syncs.
        DataSync => "DATA_SYNC",
        /// Manage connections, credentials, column metadata, and quality rules.
        DataAdmin => "DATA_ADMIN",
        /// Edit `xBlueStudio` drafts, nodes, links, mappings, and metrics.
        StudioEdit => "STUDIO_EDIT",
        /// Publish `xBlueStudio` schema versions and `AxAgent` endpoints.
        StudioPublish => "STUDIO_PUBLISH",
        /// Create and edit `AxFlow` DAG definitions.
        FlowEdit => "FLOW_EDIT",
        /// Trigger `AxFlow` runs, action writebacks, and work items.
        FlowRun => "FLOW_RUN",
        /// Publish `AxFlow` versions to production and create hooks.
        FlowPublish => "FLOW_PUBLISH",
        /// Approve or reject `HUMAN_APPROVAL` gates.
        ApprovalDecide => "APPROVAL_DECIDE",
        /// Manage alerting rules and notification channels.
        RuleEdit => "RULE_EDIT",
        /// Acknowledge, resolve, or silence operational alerts.
        AlertAck => "ALERT_ACK",
        /// Configure LLM providers, MCP clients, and `AxAgent` definitions.
        AgentEdit => "AGENT_EDIT",
        /// Converse with published `AxAgent` assistants.
        AgentRun => "AGENT_RUN",
        /// Create `AxSim` sandboxes and run simulations.
        SimRun => "SIM_RUN",
        /// Approve and apply `AxSim` decisions to production.
        SimApply => "SIM_APPLY",
        /// Create and edit `xBlueView` dashboards and saved queries.
        ViewEdit => "VIEW_EDIT",
        /// Create external share links and agent embeds.
        ViewShare => "VIEW_SHARE",
        /// Run and download `xBlueView` document exports.
        ExportData => "EXPORT_DATA",
        /// Reveal unmasked PII values with mandatory audit logging.
        PiiRawRead => "PII_RAW_READ",
        /// Manage users, roles, Cedar policies, grants, and audit verification.
        GuardAdmin => "GUARD_ADMIN",
        /// Manage backups, retention policies, templates, and deep health.
        OpsAdmin => "OPS_ADMIN",
    }
}

impl Permission {
    /// Returns the complete set of all platform permissions (used by `ADMIN` and dev token).
    #[must_use]
    pub fn all_set() -> BTreeSet<Self> {
        Self::ALL.iter().copied().collect()
    }
}

define_str_enum! {
    /// Built-in tenant role name seeded by `0002_platform_foundation.sql`.
    pub enum BuiltinRole {
        /// Tenant administrator with all permissions.
        Admin => "ADMIN",
        /// Data and modeling analyst.
        Analyst => "ANALYST",
        /// Operations and workflow executor.
        Operator => "OPERATOR",
        /// Read-only viewer.
        Viewer => "VIEWER",
    }
}

define_str_enum! {
    /// Security-relevant action recorded in `sec_audit_logs`.
    pub enum AuditAction {
        /// Interactive or OIDC login.
        Login => "LOGIN",
        /// Session logout.
        Logout => "LOGOUT",
        /// Access or personal API token issued.
        TokenIssue => "TOKEN_ISSUE",
        /// Session or API token revoked.
        TokenRevoke => "TOKEN_REVOKE",
        /// Controlled SQL or published data query executed.
        QuerySql => "QUERY_SQL",
        /// Natural-language-to-SQL question executed.
        AskData => "ASK_DATA",
        /// Hypergraph RAG question executed.
        RagAsk => "RAG_ASK",
        /// Dataset synchronization triggered.
        DataSync => "DATA_SYNC",
        /// File uploaded for ingestion.
        FileUpload => "FILE_UPLOAD",
        /// `xBlueStudio` schema published.
        SchemaPublish => "SCHEMA_PUBLISH",
        /// `AxFlow` pipeline executed.
        FlowRun => "FLOW_RUN",
        /// Human approval gate decided.
        ApprovalDecide => "APPROVAL_DECIDE",
        /// MCP server tool invoked.
        McpCall => "MCP_CALL",
        /// `AxAgent` conversation turn executed.
        AgentChat => "AGENT_CHAT",
        /// `AxSim` scenario decision applied.
        SimApply => "SIM_APPLY",
        /// Document exported.
        ExportFile => "EXPORT_FILE",
        /// External share link created.
        ShareCreate => "SHARE_CREATE",
        /// External share link accessed.
        ShareAccess => "SHARE_ACCESS",
        /// `AxGuard` security or masking policy changed.
        PolicyChange => "POLICY_CHANGE",
        /// Platform backup triggered.
        BackupRun => "BACKUP_RUN",
        /// Industry template pack installed.
        TemplateInstall => "TEMPLATE_INSTALL",
        /// `AxBuilder` build-plane MCP draft or sandbox mutation (`03-STEP17`).
        BuilderMcpMutate => "BUILDER_MCP_MUTATE",
        /// Isolated sandbox template clone (`03-STEP17` / `05-STEP19`).
        TrialTemplateClone => "TRIAL_TEMPLATE_CLONE",
        /// `xBlueStudio` draft snapshot restored (`04-STEP18`).
        StudioSnapshotRestore => "STUDIO_SNAPSHOT_RESTORE",
        /// External enterprise IM account bound to a platform user (`07-STEP21`).
        ImAccountBind => "IM_ACCOUNT_BIND",
        /// Reusable `xv_charts` visualization asset saved or pinned (`03-STEP25`).
        ChartPublish => "CHART_PUBLISH",
        /// First-class `ActionSpec` invoked on a published domain object (`04-STEP26`).
        ObjectActionInvoke => "OBJECT_ACTION_INVOKE",
        /// Dev sandbox subgraph `Trial Tick` runtime readiness certification (`04-STEP26`).
        TrialTickCertify => "TRIAL_TICK_CERTIFY",
        /// Competency question harness regression verification run (`07-STEP29`).
        HarnessVerifyRun => "HARNESS_VERIFY_RUN",
        /// Tenant extension pack enabled/disabled or credential state change (`03-STEP38` §38.1).
        PackStateChange => "PACK_STATE_CHANGE",
        /// Proposed tabular scoring model promoted to confirmed production (`02-STEP37` §37.1).
        ScoreModelPromote => "SCORE_MODEL_PROMOTE",
        /// Constrained panel-slot strategy replay executed (`01-STEP36` / `03-STEP38`).
        SimReplayRun => "SIM_REPLAY_RUN",
        /// Subgraph `.axpack.zip` secret-stripped archive exported (`04-STEP44` §44.1).
        PackExport => "PACK_EXPORT",
        /// Subgraph `.axpack.zip` archive imported (`04-STEP44` §44.1).
        PackImport => "PACK_IMPORT",
        /// Shared capability listing published or reviewed (`04-STEP44` §44.1).
        RegistryPublish => "REGISTRY_PUBLISH",
        /// Tenant subscribed to a shared capability listing (`04-STEP44` §44.1).
        RegistrySubscribe => "REGISTRY_SUBSCRIBE",
        /// Shared capability listing suspended, unlisted, or unsubscribed (`04-STEP44` §44.1).
        RegistryRevoke => "REGISTRY_REVOKE",
        /// Conversational incremental widget patch applied to an `xBlueView` dashboard (`04-STEP44` §44.1).
        ViewCopilotPatch => "VIEW_COPILOT_PATCH",
        /// Scoped `axp_` token granted via MCP OAuth 2.0 PKCE exchange (`04-STEP44` §44.1).
        McpOauthGrant => "MCP_OAUTH_GRANT",
        /// Failed external action synchronization compensated via retry (`03-STEP43` / `04-STEP44`).
        ActionSyncRetry => "ACTION_SYNC_RETRY",
        /// Prescriptive constrained optimization executed on an `AxSim` sandbox (`04-STEP50` §50.0).
        SimOptimizeRun => "SIM_OPTIMIZE_RUN",
        /// Temporal causal discovery, counterfactual RCA, or influence diagram executed (`04-STEP50` §50.0).
        CausalRun => "CAUSAL_RUN",
        /// Probabilistic entity resolution candidate merged, bridged, or rejected (`04-STEP50` §50.0).
        ErCandidateDecide => "ER_CANDIDATE_DECIDE",
        /// Standard `LinkML` / OWL / SHACL / JSON Schema imported as `PROPOSED` draft (`04-STEP50` §50.0).
        OntologyImport => "ONTOLOGY_IMPORT",
        /// Multi-series conformal or hierarchical forecast executed (`04-STEP50` §50.0).
        ForecastRun => "FORECAST_RUN",
        /// FMI co-simulation or gated industry physical simulation executed (`04-STEP50` §50.0).
        FmuSimRun => "FMU_SIM_RUN",
    }
}

define_str_enum! {
    /// Authentication credential category resolved into an `AuthPrincipal`.
    pub enum TokenKind {
        /// Short-lived `EdDSA` access JWT.
        Access => "ACCESS",
        /// Personal access token (`axp_...`).
        ApiToken => "API_TOKEN",
        /// Non-production static development token (`AXPOINT_DEV_TOKEN`).
        DevStatic => "DEV_STATIC",
        /// Scoped agent embed token (`axe_...`).
        Embed => "EMBED",
        /// Scoped dashboard share token (`axs_...`).
        Share => "SHARE",
    }
}

define_str_enum! {
    /// Workload purpose used by `LlmRouter` (`08-STEP09` §09.2).
    pub enum Purpose {
        /// General-purpose conversational chat.
        Chat => "CHAT",
        /// Dense vector embedding generation.
        Embed => "EMBED",
        /// Natural-language-to-SQL generation and repair.
        Nl2Sql => "NL2SQL",
        /// Entity-relation triple or structured field extraction.
        Extract => "EXTRACT",
        /// Tool-calling autonomous agent loop (`supports_tools = true`).
        Agent => "AGENT",
        /// Grounded synthesis and summarization.
        Summarize => "SUMMARIZE",
        /// Cross-encoder passage reranking after hybrid retrieval (`04-STEP44` §44.0).
        Rerank => "RERANK",
    }
}

define_str_enum! {
    /// Output payload shape declared by an `AxAgent` published endpoint (`08-STEP09` §09.1).
    pub enum OutputShape {
        /// Tabular `{columns, rows}` response.
        Rows => "ROWS",
        /// Domain object `{items, next_cursor}` response.
        Object => "OBJECT",
        /// Conversational text/answer response.
        Text => "TEXT",
        /// Asynchronous `AxFlow` `{run_id}` response.
        Run => "RUN",
    }
}

define_str_enum! {
    /// Originating channel of an `AxAgent` conversation (`08-STEP09` §09.1 & `07-STEP21` §21.1).
    pub enum ConversationChannel {
        /// Interactive multi-turn workbench UI.
        Workbench => "WORKBENCH",
        /// External unauthenticated `axe_...` embed widget.
        Embed => "EMBED",
        /// Published REST API or sub-agent invocation.
        Api => "API",
        /// `AxFlow` `AGENT_TASK` DAG operator.
        Flow => "FLOW",
        /// MCP tool invocation.
        Mcp => "MCP",
        /// Bidirectional outbound enterprise IM bot connector (`07-STEP21`).
        Im => "IM",
    }
}

define_str_enum! {
    /// Lifecycle status of an `AxAgent` conversation (`08-STEP09` §09.1).
    pub enum ConversationStatus {
        /// Active and ready for messages.
        Active => "ACTIVE",
        /// Paused on an `approval_required_tools` human gate.
        WaitingApproval => "WAITING_APPROVAL",
        /// Explicitly closed or archived.
        Closed => "CLOSED",
    }
}

define_str_enum! {
    /// Speaker role of a message in `ax_messages` (`08-STEP09` §09.1).
    pub enum MessageRole {
        /// End-user message.
        User => "USER",
        /// Model assistant message (may include `tool_calls`).
        Assistant => "ASSISTANT",
        /// Tool execution result linked via `tool_call_id`.
        Tool => "TOOL",
        /// System instruction or step-limit directive.
        System => "SYSTEM",
    }
}

define_str_enum! {
    /// Capability level for structured JSON output decoding on an [`crate::agent::LlmProviderRecord`] (`01-STEP15` §15.2.1).
    #[derive(Default)]
    pub enum StructuredOutputMode {
        /// Upstream endpoint does not accept `response_format`; prompt skeleton + post-parse validation only.
        #[default]
        None => "NONE",
        /// Upstream accepts `response_format: {"type": "json_object"}`.
        JsonObject => "JSON_OBJECT",
        /// Upstream accepts grammar-constrained `response_format: {"type": "json_schema", "json_schema": ...}`.
        JsonSchema => "JSON_SCHEMA",
    }
}

define_str_enum! {
    /// Security and capability profile on a personal access token (`sec_api_tokens.token_profile`, `03-STEP17` §17.2).
    #[derive(Default)]
    pub enum TokenProfile {
        /// Standard general-purpose personal access token.
        #[default]
        General => "GENERAL",
        /// Restricted build-plane token (`AxBuilder`): draft/sandbox mutations only, zero production promotion.
        Builder => "BUILDER",
    }
}

define_str_enum! {
    /// Execution and verification path taken to answer an `AxQuery` / `AxAnalytics` turn (`0016_grounded_ask_eval.sql`, `02-STEP16` §16.2.1).
    #[derive(Default)]
    pub enum GroundingMode {
        /// Compiled deterministically from `MetricDef` + structured `MetricQuery` / `MultiMetricQuery` slots (zero LLM SQL).
        SemanticMetric => "SEMANTIC_METRIC",
        /// Compiled deterministically from published `NodeTypeSpec` + `MappingSpec` slots (zero LLM SQL).
        DomainObject => "DOMAIN_OBJECT",
        /// Generated as SQL, validated by `sql_guard` + `OntologyJoinGraph` + `EXPLAIN`, and verified cell-by-cell.
        #[default]
        GuardedSql => "GUARDED_SQL",
        /// Synthesized from recalled hypergraph paragraphs with verified in-bounds `[文N]` citations.
        GroundedDoc => "GROUNDED_DOC",
        /// Deterministically refused due to zero recalled evidence or unresolvable ungrounded join.
        Abstained => "ABSTAINED",
        /// Model or slot router requested explicit user disambiguation before execution.
        Clarification => "CLARIFICATION",
    }
}

define_str_enum! {
    /// Design sign-off maturity state attached to `xBlueStudio` schema elements (`04-STEP18` §18.2.1).
    #[derive(Default)]
    pub enum DesignMaturity {
        /// Generated or patched by AI; requires explicit human review before version publication.
        Proposed => "PROPOSED",
        /// Human-authored or explicitly reviewed and accepted (default for backward compatibility).
        #[default]
        Confirmed => "CONFIRMED",
    }
}

define_str_enum! {
    /// Optional semantic role tier of a `NodeTypeSpec` within an enterprise domain graph (`04-STEP18` §18.2.1).
    #[derive(Default)]
    pub enum SemanticLayerTier {
        /// Master/reference entity changing slowly (e.g., `Supplier`, `Warehouse`, `Equipment`).
        #[default]
        StaticFact => "STATIC_FACT",
        /// Transactional or operational event entity (e.g., `PurchaseOrder`, `WorkTicket`).
        EventDynamic => "EVENT_DYNAMIC",
        /// Rollup hub or management summary node aggregating multi-hop metrics (e.g., `RegionCenter`).
        CubeRollup => "CUBE_ROLLUP",
    }
}

define_str_enum! {
    /// Action mode for `xBlueStudio` focus-aware AI Copilot (`04-STEP18` §18.3.1).
    #[derive(Default)]
    pub enum CopilotActionMode {
        /// Read-only inspection and recommendations; zero draft mutations or snapshots.
        #[default]
        DiagnoseOnly => "DIAGNOSE_ONLY",
        /// Records a pre-mutation snapshot and applies `PROPOSED` schema patches.
        PatchDraft => "PATCH_DRAFT",
    }
}

define_str_enum! {
    /// Enterprise IM platform supported by outbound bidirectional `AxAgent` connectors (`07-STEP21` §21.1).
    pub enum ImPlatform {
        /// Feishu / Lark outbound WebSocket bot.
        Feishu => "FEISHU",
        /// `DingTalk` outbound Stream bot.
        Dingtalk => "DINGTALK",
        /// Enterprise `WeChat` (`WeCom`) intelligent bot outbound WebSocket.
        Wecom => "WECOM",
    }
}

define_str_enum! {
    /// Identity resolution and authorization policy for an [`ImPlatform`] connector (`07-STEP21` §21.1 & §21.3).
    #[derive(Default)]
    pub enum ImIdentityPolicy {
        /// Requires every external IM user to complete a one-time challenge bind to a `sec_users` principal.
        #[default]
        RequireUserBind => "REQUIRE_USER_BIND",
        /// Uses a designated `delegated_user_id` strictly capped to `{DATA_READ, AGENT_RUN}` and `INTERNAL` clearance.
        CreatorDelegated => "CREATOR_DELEGATED",
    }
}

define_str_enum! {
    /// Runtime connection health status of an outbound IM connector (`07-STEP21` §21.1).
    #[derive(Default)]
    pub enum ImConnectorStatus {
        /// Disabled or awaiting leader lease acquisition.
        #[default]
        Disconnected => "DISCONNECTED",
        /// Exchanging ticket or establishing WebSocket/Stream handshake.
        Connecting => "CONNECTING",
        /// Active outbound WebSocket/Stream connected with valid lease.
        Connected => "CONNECTED",
        /// Experiencing transient reconnect backoff while holding lease.
        Degraded => "DEGRADED",
        /// Authentication, SSRF guard, or repeated dial failure.
        Error => "ERROR",
    }
}

define_str_enum! {
    /// Canvas layout preset mode on `xv_dashboards.canvas.zone_layout` (`06-STEP20` §20.3).
    #[derive(Default)]
    pub enum CockpitZoneLayout {
        /// Unconstrained grid canvas (default 24-column or custom geometry).
        #[default]
        FreeGrid => "FREE_GRID",
        /// Canonical 12-column five-zone operational twin cockpit.
        StandardFiveZone => "STANDARD_FIVE_ZONE",
    }
}

define_str_enum! {
    /// Semantic cockpit region identifier (`xv_widgets.options.semantic_zone`, `06-STEP20` §20.3).
    pub enum SemanticZoneKind {
        /// Global time window, subgraph, and dimension filter strip.
        Control => "CONTROL",
        /// Primary north-star KPI summary strip.
        Kpi => "KPI",
        /// Spatial or topological twin scene (`GRAPH_TOPOLOGY`, `SCENE_3D`, `MAP`, `FLOOR_PLAN`).
        Scene => "SCENE",
        /// Multi-dimensional trend and attribution charts.
        Insight => "INSIGHT",
        /// Active alerts, scenario comparison, and writeback action controls.
        Decision => "DECISION",
    }
}

define_str_enum! {
    /// Grid compaction strategy in `xv_dashboards.canvas.compact_mode` (`03-STEP25` §25.2.1).
    #[derive(Default)]
    pub enum GridCompactMode {
        /// Automatically compacts items upward when dragging or resizing.
        #[default]
        VerticalCompact => "VERTICAL_COMPACT",
        /// Preserves exact `(x, y)` coordinates without pushing unrelated below-items upward.
        FreeFloat => "FREE_FLOAT",
    }
}

define_str_enum! {
    /// Dual-mode canvas view perspective in `xBlueStudio` (`02-STEP24` §24.0).
    #[derive(Default)]
    pub enum StudioCanvasViewMode {
        /// Domain object, relationship, and action topology canvas.
        #[default]
        OntologyTopology => "ONTOLOGY_TOPOLOGY",
        /// Left-to-right dataset-to-mapping-to-object-to-rollup pipeline canvas.
        MappingPipeline => "MAPPING_PIPELINE",
    }
}

define_str_enum! {
    /// Explicit mutation blast-radius classification declared on an `ActionSpec` (`04-STEP26` §26.2.1).
    #[derive(Default)]
    pub enum ActionSideEffectTier {
        /// Modifies only properties or non-derived metrics on the target node instance itself.
        #[default]
        SelfOnly => "SELF_ONLY",
        /// Atomically mutates both the target node and explicitly traversed 1-hop neighbor nodes/edges.
        RelatedNodes => "RELATED_NODES",
        /// Emits an external HTTP webhook, notification, or `AxFlow` trigger via transactional Outbox.
        ExternalEffect => "EXTERNAL_EFFECT",
    }
}

define_str_enum! {
    /// Five-level runtime readiness certification tier in `xBlueStudio` (`04-STEP26` §26.4).
    #[derive(Default)]
    pub enum RuntimeCertLevel {
        /// Contains at least one `ERROR`-severity schema syntax, type, or cycle diagnostic.
        #[default]
        L0Invalid => "L0_INVALID",
        /// Valid syntax, but has unmapped node types or unconfirmed `PROPOSED` elements.
        L1Configured => "L1_CONFIGURED",
        /// Mappings, rules, and `ActionSpec` contracts are statically closed.
        L2Runnable => "L2_RUNNABLE",
        /// Passed an isolated dev-sandbox `Trial Tick` smoke materialization and propagation run.
        L3Verified => "L3_VERIFIED",
        /// `L3_VERIFIED` passed with zero undamped high-fanout edges, explicit side-effect tiers, and observable coverage.
        L4Certified => "L4_CERTIFIED",
    }
}

define_str_enum! {
    /// Topological metric propagation path classification across vertices and edges (`04-STEP26` §26.3).
    #[derive(Default)]
    pub enum PropagationPathKind {
        /// Vertex metric derived/aggregated into a vertex metric (`V->V`).
        #[default]
        VertexToVertex => "VERTEX_TO_VERTEX",
        /// Incident source/destination vertex states computing an edge metric (`V->E`).
        VertexToEdge => "VERTEX_TO_EDGE",
        /// Incident edge metrics aggregated onto a target vertex (`E->V`).
        EdgeToVertex => "EDGE_TO_VERTEX",
        /// Intra-edge derived formula or edge-to-edge cascade (`E->E`).
        EdgeToEdge => "EDGE_TO_EDGE",
    }
}

define_str_enum! {
    /// Evaluation mode of a row-level security policy in `sec_row_policies.policy_mode` (`05-STEP27` §27.1 & §27.3).
    #[derive(Default)]
    pub enum RowPolicyMode {
        /// Evaluates static columns or static node attributes only.
        #[default]
        StaticAttr => "STATIC_ATTR",
        /// Evaluates live node metrics (`metrics.*` / `node.metric.*`), properties, and optional TTL expiration.
        StateDriven => "STATE_DRIVEN",
    }
}

define_str_enum! {
    /// Event activation trigger category in `AxSim` stepped scenarios (`06-STEP28` §28.0 & §28.2).
    #[derive(Default)]
    pub enum SimEventTriggerKind {
        /// Activates deterministically at an exact simulation time step `t == at_step`.
        #[default]
        AtStep => "AT_STEP",
        /// Activates when a watched `(node_id, metric)` crosses `threshold` subject to cooldown and max-fire limits.
        MetricThreshold => "METRIC_THRESHOLD",
    }
}

define_str_enum! {
    /// Numeric threshold comparison operator for `AxSim` conditional triggers and goal redline constraints (`06-STEP28` §28.2).
    #[derive(Default)]
    pub enum SimThresholdOp {
        /// Strictly less than (`val < threshold`).
        #[default]
        Lt => "LT",
        /// Less than or equal to (`val <= threshold`).
        Lte => "LTE",
        /// Strictly greater than (`val > threshold`).
        Gt => "GT",
        /// Greater than or equal to (`val >= threshold`).
        Gte => "GTE",
    }
}

define_str_enum! {
    /// Spatial predicate operator for business node queries and `AxSim` goal scopes (`06-STEP28` §28.0 & §28.3).
    #[derive(Default)]
    pub enum GeoPredicateOp {
        /// Axis-aligned WGS-84 bounding box `[min_lng, min_lat, max_lng, max_lat]`.
        #[default]
        Bbox => "BBOX",
        /// Exact `GeoJSON` `Polygon` containment predicate (`GEO_WITHIN_POLYGON`).
        GeoWithinPolygon => "GEO_WITHIN_POLYGON",
        /// Spherical Haversine buffer distance predicate (`GEO_DWITHIN_METERS`).
        GeoDwithinMeters => "GEO_DWITHIN_METERS",
    }
}

define_str_enum! {
    /// Latest actionable intervention window classification for `SimGoalConstraint` diagnostics (`06-STEP28` §28.2.2).
    #[derive(Default)]
    pub enum DeadlineWindowStatus {
        /// Constraint remains satisfied across all `0..=horizon_steps`.
        #[default]
        Satisfied => "SATISFIED",
        /// Breach occurs at `breach_step` and `deadline_step >= 0` leaves an actionable window `[0, deadline_step]`.
        ActionableWindow => "ACTIONABLE_WINDOW",
        /// Breach occurs before upstream lag can arrive (`deadline_step < 0` or no controllable path).
        ImmediateBreachUnavoidableByLag => "IMMEDIATE_BREACH_UNAVOIDABLE_BY_LAG",
    }
}

define_str_enum! {
    /// Execution backend selected for `POST /api/xblue/graph/algorithms/{algo}` (`07-STEP29` §29.0 & §29.3).
    #[derive(Default)]
    pub enum GraphAlgoBackend {
        /// In-memory `petgraph` exact solver (`<= 500,000` edges).
        #[default]
        PetgraphMemory => "PETGRAPH_MEMORY",
        /// Bounded `DuckDB` vectorized relational-algebra iteration solver (`(500_000, 10_000_000]` edges).
        DuckdbPushdown => "DUCKDB_PUSHDOWN",
        /// `DuckPGQ` SQL/PGQ compressed sparse row (CSR) memory graph solver (`03-STEP49` §49.1).
        DuckpgqCsr => "DUCKPGQ_CSR",
        /// Python Sidecar scientific graph solver (`igraph`, `Raphtory`, `HyperNetX`, `graph-tool`; `03-STEP49` §49.1).
        SidecarScience => "SIDECAR_SCIENCE",
    }
}

define_str_enum! {
    /// Execution outcome status of a competency-question harness run (`xb_harness_runs.status`, `07-STEP29` §29.1).
    #[derive(Default)]
    pub enum HarnessRunStatus {
        /// Every competency question in the suite passed grounding and value assertions.
        #[default]
        Pass => "PASS",
        /// One or more competency questions failed with structured ontology/metric/data gap diagnostics.
        GapDetected => "GAP_DETECTED",
        /// Harness execution aborted due to an unexpected infrastructure error.
        Failed => "FAILED",
    }
}

define_str_enum! {
    /// Structured ontology/data gap category emitted by `axbuilder_verify_competency_suite` (`07-STEP29` §29.4).
    pub enum HarnessGapKind {
        /// Referenced certified metric or property does not exist in the subgraph schema/catalog.
        MissingMetric => "MISSING_METRIC",
        /// Query requires joining datasets/node types lacking a declared `MappingLinkSpec` / `EdgeTypeSpec`.
        UnmappedJoinEdge => "UNMAPPED_JOIN_EDGE",
        /// Dev sandbox subgraph or backing dataset has 0 materialized rows to answer the question.
        EmptyDevData => "EMPTY_DEV_DATA",
        /// Actual `GroundingMode` differed from `expected_grounding_mode` or unexpectedly abstained.
        GroundingMismatch => "GROUNDING_MISMATCH",
        /// Verified numeric answer deviated from `expected_number` beyond `tolerance`.
        ValueOutOfTolerance => "VALUE_OUT_OF_TOLERANCE",
        /// Underlying query or sandbox evaluation returned an error.
        ExecutionError => "EXECUTION_ERROR",
    }
}

define_str_enum! {
    /// Origin evaluation mode for constrained panel-slot replay (`01-STEP36` §36.0 & §36.2).
    #[derive(Default)]
    pub enum ReplayOriginMode {
        /// Evaluates a single starting step along the panel timeline.
        #[default]
        SingleOrigin => "SINGLE_ORIGIN",
        /// Sweeps all eligible historical starting steps in parallel to compute cohort percentiles.
        AllOrigins => "ALL_ORIGINS",
    }
}

define_str_enum! {
    /// Classification of a built-in template pack (`03-STEP38` §38.1.1).
    #[derive(Default)]
    pub enum TemplatePackKind {
        /// Purely local static sample & model template pack installable on demand.
        #[default]
        Standard => "STANDARD",
        /// Controlled optional extension pack with external feeds or scheduled flows (`enabled = false` by default).
        Extension => "EXTENSION",
    }
}

define_str_enum! {
    /// Data source binding mode on an `xBlueStudio` `MappingSpec` (`02-STEP42` §42.0).
    #[derive(Default)]
    pub enum MappingSourceMode {
        /// Materializes or queries a `DuckLake` dataset (`ds_datasets`).
        #[default]
        LakeDataset => "LAKE_DATASET",
        /// Zero-copy live federated query against an attached `ds_connections` table/view.
        FederatedLive => "FEDERATED_LIVE",
    }
}

define_str_enum! {
    /// External downstream flow synchronization status on `ax_action_log.sync_status` (`03-STEP43` §43.0).
    #[derive(Default)]
    pub enum ActionSyncStatus {
        /// Action has no bound `trigger_flow_slug` external synchronization.
        #[default]
        NotApplicable => "NOT_APPLICABLE",
        /// Outbox event emitted and awaiting `AxFlow` completion.
        PendingExtSync => "PENDING_EXT_SYNC",
        /// Downstream external synchronization `AxFlow` succeeded.
        Synced => "SYNCED",
        /// Downstream external synchronization `AxFlow` failed and awaits `/retry-sync` compensation.
        ExtSyncFailed => "EXT_SYNC_FAILED",
    }
}

define_str_enum! {
    /// Verification outcome of an isolated copy-on-write ablation and holdout run (`03-STEP43` §43.0).
    #[derive(Default)]
    pub enum AblationRunStatus {
        /// Double-run byte reproducibility, ablation invariants, and holdout assertions all passed.
        #[default]
        Pass => "PASS",
        /// Removing a declared rule/mapping/type failed to change expected target outputs.
        AblationInvariantViolated => "ABLATION_INVARIANT_VIOLATED",
        /// Two identical materialization & propagation runs produced divergent SHA-256 digests.
        ReproducibilityFailed => "REPRODUCIBILITY_FAILED",
        /// Holdout assertion precision/recall fell below required thresholds.
        HoldoutFailed => "HOLDOUT_FAILED",
    }
}

define_str_enum! {
    /// Asset category published into the two-tier Capability Registry (`04-STEP44` §44.1).
    #[derive(Default)]
    pub enum SharedAssetKind {
        /// Full-subgraph `.axpack.zip` template pack clonable into an isolated subgraph.
        #[default]
        AppPack => "APP_PACK",
        /// Live published `AxAgent` invoked against publisher data using caller LLM quota.
        LiveAgent => "LIVE_AGENT",
        /// Zero-copy read-only subscribed hypergraph document collection.
        KnowledgeBase => "KNOWLEDGE_BASE",
    }
}

define_str_enum! {
    /// Visibility tier of a Capability Registry listing (`04-STEP44` §44.1).
    #[derive(Default)]
    pub enum SharedVisibility {
        /// Visible only within the publishing tenant.
        #[default]
        Tenant => "TENANT",
        /// Visible across authenticated platform tenants once `review_status == APPROVED`.
        Platform => "PLATFORM",
    }
}

define_str_enum! {
    /// Governance lifecycle status of a Capability Registry listing (`04-STEP44` §44.1).
    #[derive(Default)]
    pub enum SharedReviewStatus {
        /// Awaiting platform administrator review before cross-tenant exposure.
        PendingReview => "PENDING_REVIEW",
        /// Approved and active for discovery and subscription.
        #[default]
        Approved => "APPROVED",
        /// Administratively suspended with immediate cross-tenant circuit-breaking.
        Suspended => "SUSPENDED",
        /// Unlisted by publisher with immediate cross-tenant circuit-breaking.
        Unlisted => "UNLISTED",
    }
}

define_str_enum! {
    /// Document parsing engine routing strategy for PDF and complex layouts (`01-STEP47` §47.0).
    #[derive(Default)]
    pub enum ParserEngine {
        /// Deterministically routes digital PDFs to `PYMUPDF` and scanned/formula PDFs to `MINERU` or `DOCLING`.
        #[default]
        Auto => "AUTO",
        /// Fast CPU extraction via `PyMuPDF4LLM`.
        Pymupdf => "PYMUPDF",
        /// Deep layout, cross-page table, and `LaTeX` formula extraction via `MinerU` (`full` image).
        Mineru => "MINERU",
        /// Fallback structured layout parser via `Docling` (`full` image).
        Docling => "DOCLING",
    }
}

define_str_enum! {
    /// Execution mode for probabilistic `Splink` entity resolution (`xb_er_runs.mode`, `01-STEP47` §47.1).
    #[derive(Default)]
    pub enum ErMode {
        /// Deduplicate records within a single `DuckLake` table.
        #[default]
        Dedupe => "DEDUPE",
        /// Link matching records across two `DuckLake` tables.
        Link => "LINK",
    }
}

define_str_enum! {
    /// Human review disposition on a probabilistic entity resolution candidate (`xb_er_candidates.decision`, `01-STEP47` §47.1).
    #[derive(Default)]
    pub enum ErDecision {
        /// Awaiting analyst review.
        #[default]
        Pending => "PENDING",
        /// Confirmed identical entities merged into canonical link records.
        Merged => "MERGED",
        /// Connected via a cross-subgraph `SAME_ENTITY_AS` bridge edge.
        Bridged => "BRIDGED",
        /// Confirmed non-match and suppressed from future auto-proposals.
        Rejected => "REJECTED",
    }
}

define_str_enum! {
    /// Standard schema interchange format supported by the `LinkML` bridge (`01-STEP47` §47.0).
    #[derive(Default)]
    pub enum OntologyExportFormat {
        /// Canonical `LinkML` YAML schema representation.
        #[default]
        LinkmlYaml => "LINKML_YAML",
        /// W3C OWL 2 ontology serialized as RDF Turtle.
        OwlTurtle => "OWL_TURTLE",
        /// W3C SHACL validation shapes graph.
        Shacl => "SHACL",
        /// JSON Schema Draft 2020-12 representation.
        JsonSchema => "JSON_SCHEMA",
    }
}

define_str_enum! {
    /// Time-series forecasting model family (`an_forecast_runs.model_kind`, `02-STEP48` §48.1).
    #[derive(Default)]
    pub enum ForecastModelKind {
        /// Automatic ARIMA selection via `StatsForecast`.
        AutoArima => "AUTO_ARIMA",
        /// Automatic exponential smoothing state-space model via `StatsForecast`.
        #[default]
        AutoEts => "AUTO_ETS",
        /// Automatic Theta forecasting via `StatsForecast`.
        AutoTheta => "AUTO_THETA",
        /// Seasonal naive benchmark baseline.
        SeasonalNaive => "SEASONAL_NAIVE",
        /// Purged `LightGBM` model wrapped with `MAPIE` distribution-free conformal intervals.
        LightgbmConformal => "LIGHTGBM_CONFORMAL",
    }
}

define_str_enum! {
    /// Hierarchical forecast reconciliation method (`an_forecast_runs.reconciliation`, `02-STEP48` §48.1).
    #[derive(Default)]
    pub enum ForecastReconciliation {
        /// Independent per-series forecasts without cross-level reconciliation.
        #[default]
        None => "NONE",
        /// Aggregate leaf forecasts upward to parent totals.
        BottomUp => "BOTTOM_UP",
        /// Disaggregate root forecasts downward using historical proportions.
        TopDown => "TOP_DOWN",
        /// Minimum-trace optimal reconciliation (`MinT-Shrink`) guaranteeing coherent tree sums.
        MintShrink => "MINT_SHRINK",
    }
}

define_str_enum! {
    /// Mathematical optimization solver backend (`ax_sim_optimizations.solver_kind`, `01-STEP47` §47.1).
    #[derive(Default)]
    pub enum OptimizeSolverKind {
        /// Google OR-Tools CP-SAT constraint programming solver.
        #[default]
        OrtoolsCpsat => "ORTOOLS_CPSAT",
        /// Google OR-Tools vehicle routing solver with capacities and time windows.
        OrtoolsVrp => "ORTOOLS_VRP",
        /// `HiGHS` linear and mixed-integer linear programming solver.
        HighsMip => "HIGHS_MIP",
        /// `SCIP` / `PySCIPOpt` mixed-integer nonlinear programming solver (`full` image).
        ScipMinlp => "SCIP_MINLP",
        /// `CasADi` + IPOPT nonlinear model predictive control solver.
        CasadiNmpc => "CASADI_NMPC",
    }
}

define_str_enum! {
    /// Lifecycle and solver termination status (`ax_sim_optimizations.status`, `01-STEP47` §47.1).
    #[derive(Default)]
    pub enum OptimizeStatus {
        /// Queued and awaiting execution.
        #[default]
        Pending => "PENDING",
        /// Currently solving.
        Running => "RUNNING",
        /// Proven global or MIP-gap optimal solution found.
        Optimal => "OPTIMAL",
        /// Feasible incumbent solution satisfying constraints found within time limit.
        Feasible => "FEASIBLE",
        /// Constraints are mutually inconsistent; no feasible action exists.
        Infeasible => "INFEASIBLE",
        /// Hard time budget reached without incumbent solution.
        Timeout => "TIMEOUT",
        /// Execution aborted due to validation or solver failure.
        Failed => "FAILED",
    }
}

define_str_enum! {
    /// Causal discovery, root-cause attribution, or decision diagram run kind (`ax_causal_runs.run_kind`, `01-STEP47` §47.1).
    #[derive(Default)]
    pub enum CausalRunKind {
        /// `Tigramite` PCMCI+ lagged causal discovery on multivariate time-series panels.
        #[default]
        DiscoveryPcmci => "DISCOVERY_PCMCI",
        /// `Tigramite` LPCMCI latent-confounder-tolerant lagged causal discovery.
        DiscoveryLpcmci => "DISCOVERY_LPCMCI",
        /// `DoWhy-GCM` counterfactual anomaly root-cause attribution.
        RcaAnomaly => "RCA_ANOMALY",
        /// `DoWhy-GCM` structural distribution-shift root-cause attribution.
        RcaDistributionShift => "RCA_DISTRIBUTION_SHIFT",
        /// `pyAgrum` Bayesian influence diagram maximum expected utility (MEU) sequential decision.
        InfluenceMeu => "INFLUENCE_MEU",
    }
}

define_str_enum! {
    /// Sampling strategy for `AxSim` Monte-Carlo uncertainty quantification (`04-STEP50` §50.0).
    #[derive(Default)]
    pub enum MonteCarloSamplerKind {
        /// Classic pseudo-random `ChaCha8Rng` Box-Muller sampling.
        PseudoRandom => "PSEUDO_RANDOM",
        /// Low-discrepancy Sobol quasi-Monte Carlo sampling via `openqmc-rs`.
        #[default]
        SobolQmc => "SOBOL_QMC",
    }
}

define_str_enum! {
    /// Tenant-gated industry physics simulation engine kind (`02-STEP48` §48.0).
    #[derive(Default)]
    pub enum PhysicsEngineKind {
        /// `Pandapower` AC power-flow and N-1 contingency verification (`power_grid` pack).
        #[default]
        PandapowerAcPf => "PANDAPOWER_AC_PF",
        /// `Pandapower` DC optimal power flow (`power_grid` pack).
        PandapowerDcOpf => "PANDAPOWER_DC_OPF",
        /// `PySD` system-dynamics stock-flow ODE integration (`semi_supply` / `manufacturing` packs).
        PysdOde => "PYSD_ODE",
        /// `SimPy` discrete-event resource queueing simulation (`semi_supply` / `manufacturing` packs).
        SimpyDes => "SIMPY_DES",
    }
}

define_str_enum! {
    /// Functional Mock-up Interface (FMI) specification version (`ax_sim_fmu_models.fmi_version`, `02-STEP48` §48.1).
    #[derive(Default)]
    pub enum FmiVersion {
        /// FMI 2.0 co-simulation / model exchange.
        #[default]
        V2_0 => "2.0",
        /// FMI 3.0 co-simulation / model exchange.
        V3_0 => "3.0",
    }
}

define_str_enum! {
    /// Execution backend selected by the `AxQL` graph path compiler (`03-STEP49` §49.0).
    #[derive(Default)]
    pub enum AxqlExecutionBackend {
        /// Standard `DuckDB` recursive CTE path compilation (always available fallback).
        #[default]
        DuckdbCte => "DUCKDB_CTE",
        /// `DuckPGQ` SQL/PGQ `GRAPH_TABLE` compressed sparse row (CSR) execution.
        DuckpgqCsr => "DUCKPGQ_CSR",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbox_topic_round_trips_dotted_wire_format() {
        for topic in OutboxTopic::ALL {
            let s = topic.as_str();
            assert!(s.contains('.'));
            assert_eq!(OutboxTopic::from_str(s).ok(), Some(*topic));
        }
    }

    #[test]
    fn permission_all_set_has_twenty_one_entries() {
        assert_eq!(Permission::all_set().len(), 21);
    }
}

import { z } from "zod";
import { requestBlob, requestJson } from "./client";
import type {
  AlertStatus,
  Cardinality,
  DeadlineWindowStatus,
  JobKind,
  JobStatus,
  RetentionTarget,
  RuntimeCertLevel,
  Severity,
  SharedAssetKind,
  SharedReviewStatus,
  SharedVisibility,
  SyncMode,
  TemplatePackKind,
} from "./enums";

export type WorkItemKind = "TASK" | "ISSUE" | "CHANGE";
export type WorkItemStatus = "OPEN" | "IN_PROGRESS" | "BLOCKED" | "DONE" | "CANCELED";
export type WorkItemPriority = "P0" | "P1" | "P2" | "P3";
export type WorkItemSourceKind =
  | "MANUAL"
  | "FLOW_ACTION"
  | "ALERT"
  | "SIM_DECISION"
  | "TEMPLATE";
export type WorkItemEventKind = "CREATED" | "STATUS" | "ASSIGN" | "COMMENT" | "LINK";

export type TemplateInstallStatus =
  | "PLANNED"
  | "INSTALLING"
  | "INSTALLED"
  | "FAILED"
  | "UNINSTALLED";
export type TemplateConflictStrategy = "SKIP" | "RENAME";

export type BackupKind = "FULL" | "DATABASE" | "LAKE";
export type BackupStatus = "PENDING" | "RUNNING" | "SUCCEEDED" | "FAILED" | "VERIFIED";
export type DemoScenario =
  | "supply_chain"
  | "manufacturing_equipment"
  | "retail_store";

export interface OpsJobRecord {
  id: string;
  kind: JobKind;
  status: JobStatus;
  attempt: number;
  max_attempts: number;
  next_run_at: string;
  last_error: string | null;
  result: Record<string, unknown> | null;
  created_at: string;
  updated_at: string;
}

export interface OpsJobListResponse {
  items: OpsJobRecord[];
  next_cursor?: string | null;
}

export interface DatabaseHealth {
  ok: boolean;
  latency_ms: number;
  replication_lag_s: number | null;
  error?: string;
}

export interface ParserHealth {
  ok: boolean;
  version: string;
  error?: string;
}

export interface LakeHealth {
  ok: boolean;
  snapshot_id: number;
  error?: string;
}

export interface LlmHealth {
  ok: boolean;
  provider: string;
  error?: string;
}

export interface EmbedHealth {
  ok: boolean;
  provider?: string;
  error?: string;
}

export interface DiskHealth {
  ok: boolean;
  data_root_free_bytes: number;
}

export interface JobsHealthStats {
  pending: number;
  running: number;
  failed_24h: number;
  oldest_pending_s: number;
}

export interface OutboxStats {
  lag_s: number;
  pending: number;
}

export interface MigrationsHealth {
  ok: boolean;
  current: number;
  pending: number;
}

export interface DeepHealthReport {
  database: DatabaseHealth;
  parser: ParserHealth;
  lake: LakeHealth;
  llm: LlmHealth;
  embed: EmbedHealth;
  disk: DiskHealth;
  jobs: JobsHealthStats;
  outbox: OutboxStats;
  migrations: MigrationsHealth;
  version: string;
}

export interface SystemInfoResponse {
  version: string;
  env: string;
  tenant_id: string;
  uptime_s: number;
  data_root: string;
  template_packs_count: number;
  demo_enabled?: boolean;
}

export interface RetentionPolicyRecord {
  target: RetentionTarget;
  keep_days: number;
}

export interface RetentionListResponse {
  items: RetentionPolicyRecord[];
}

export interface BackupRecord {
  id: string;
  backup_kind: BackupKind;
  status: BackupStatus;
  location: string;
  size_bytes: number | null;
  manifest: Record<string, unknown>;
  error_message: string | null;
  started_at: string;
  finished_at: string | null;
  verified_at: string | null;
}

export interface BackupListResponse {
  items: BackupRecord[];
  next_cursor?: string | null;
}

export interface TemplateDatasetEntry {
  key: string;
  name?: string;
  file: string;
  sync_mode: SyncMode;
  primary_key?: string[];
}

export interface TemplateContents {
  schema: string;
  datasets: TemplateDatasetEntry[];
  mappings?: string | null;
  metrics?: string | null;
  rules?: string | null;
  flows: string[];
  dashboards: string[];
  agents: string[];
  export_templates?: string[];
}

export interface TemplateManifest {
  id: string;
  name: string;
  version: string;
  industry: string;
  description: string;
  pack_kind?: TemplatePackKind;
  contents: TemplateContents;
  sha256: Record<string, string>;
}

export interface TemplatePackDetail extends TemplateManifest {
  readme: string;
}

export type OnboardingStepKey =
  | "DATA_INGEST"
  | "NODE_MODELING"
  | "MAPPING_AND_FLOW"
  | "SIM_VERIFICATION"
  | "COCKPIT_AND_AGENT";

export interface OnboardingStepItem {
  step_no: number;
  step_key: OnboardingStepKey;
  label_zh: string;
  label_en: string;
  completed: boolean;
  count_primary: number;
  count_secondary: number;
  metric_label: string;
  target_path: string;
}

export interface OnboardingStatusResponse {
  completed_steps: number;
  total_steps: number;
  progress_pct: number;
  recommended_next_step: OnboardingStepKey | null;
  has_trial_subgraph: boolean;
  steps: OnboardingStepItem[];
}

export interface TemplateNodeTypePreview {
  name: string;
  display_name: string;
  property_count: number;
  metric_count: number;
}

export interface TemplateEdgeTypePreview {
  name: string;
  src_type_name: string;
  dst_type_name: string;
  cardinality: Cardinality;
}

export interface TemplateTopologySummary {
  node_types: TemplateNodeTypePreview[];
  edge_types: TemplateEdgeTypePreview[];
  agg_rule_count: number;
  derived_rule_count: number;
}

export interface TemplateSampleMetricPreview {
  name: string;
  display_name: string;
  unit: string;
}

export interface TemplateDashboardPreviewItem {
  slug: string;
  name: string;
  widget_count: number;
}

export interface TemplateAgentPreviewItem {
  name: string;
  description: string;
  tool_count: number;
}

export interface TemplateSampleRowsPreview {
  dataset_name: string;
  headers: string[];
  rows: string[][];
  total_rows: number;
}

export interface TemplatePreviewResponse {
  manifest: TemplateManifest;
  readme_markdown: string;
  topology_summary: TemplateTopologySummary;
  sample_metrics: TemplateSampleMetricPreview[];
  dashboard_previews: TemplateDashboardPreviewItem[];
  sample_rows: TemplateSampleRowsPreview[];
  agents: TemplateAgentPreviewItem[];
}

export interface InstallTemplateRequest {
  dry_run?: boolean;
  on_conflict?: TemplateConflictStrategy;
}

export interface TemplatePlannedObject {
  category: string;
  key: string;
  source_name: string;
  target_name: string;
  conflict: boolean;
  action: string;
}

export interface TemplateInstallPlan {
  pack_id: string;
  pack_version: string;
  on_conflict: TemplateConflictStrategy;
  objects: TemplatePlannedObject[];
  conflicts: string[];
}

export interface TemplateCreatedObject {
  id: string;
  category: string;
  target_name: string;
  content_hash: string;
}

export interface TemplateInstallRecord {
  id: string;
  tenant_id: string;
  pack_id: string;
  pack_version: string;
  status: TemplateInstallStatus;
  plan: TemplateInstallPlan;
  object_map: Record<string, TemplateCreatedObject>;
  error_message: string | null;
  installed_by: string | null;
  created_at: string;
  finished_at: string | null;
}

export interface TemplateUninstallResponse {
  id: string;
  status: TemplateInstallStatus;
  deleted: string[];
  kept: string[];
}

export interface DemoLoadResponse {
  scenario: DemoScenario;
  install_id: string;
  flow_run_id: string | null;
  metric_points_written: number;
  sandbox_id: string | null;
  scenario_id: string | null;
  dashboard_slug: string;
}

export interface WorkItem {
  id: string;
  tenant_id: string;
  item_no: number;
  code: string;
  title: string;
  description: string;
  item_kind: WorkItemKind;
  status: WorkItemStatus;
  priority: WorkItemPriority;
  assignee: string | null;
  source_kind: WorkItemSourceKind;
  source_ref: string;
  node_ids: string[];
  due_at: string | null;
  created_by: string | null;
  created_at: string;
  updated_at: string;
  closed_at: string | null;
}

export interface WorkItemEvent {
  id: number;
  tenant_id: string;
  work_item_id: string;
  event_kind: WorkItemEventKind;
  detail: Record<string, unknown>;
  actor: string | null;
  created_at: string;
}

export interface WorkItemDetail extends WorkItem {
  events: WorkItemEvent[];
}

export interface WorkItemListResponse {
  items: WorkItem[];
  next_cursor?: string | null;
}

export interface CreateWorkItemPayload {
  title: string;
  description?: string;
  item_kind?: WorkItemKind;
  priority?: WorkItemPriority;
  assignee?: string | null;
  source_kind?: WorkItemSourceKind;
  source_ref?: string;
  node_ids?: string[];
  due_at?: string | null;
}

export interface PatchWorkItemPayload {
  title?: string;
  description?: string;
  item_kind?: WorkItemKind;
  status?: WorkItemStatus;
  priority?: WorkItemPriority;
  assignee?: string | null;
  clear_assignee?: boolean;
  node_ids?: string[];
  due_at?: string | null;
}

const RuntimeCertLevelSchema: z.ZodType<RuntimeCertLevel> = z.enum([
  "L0_INVALID",
  "L1_CONFIGURED",
  "L2_RUNNABLE",
  "L3_VERIFIED",
  "L4_CERTIFIED",
]);

const SeveritySchema: z.ZodType<Severity> = z.enum([
  "INFO",
  "WARN",
  "CRITICAL",
]);

const AlertStatusSchema: z.ZodType<AlertStatus> = z.enum([
  "OPEN",
  "ACK",
  "RESOLVED",
]);

const DeadlineWindowStatusSchema: z.ZodType<DeadlineWindowStatus> = z.enum([
  "SATISFIED",
  "ACTIONABLE_WINDOW",
  "IMMEDIATE_BREACH_UNAVOIDABLE_BY_LAG",
]);

export const PulseTotalsSchema = z.object({
  subgraph_count: z.number(),
  node_type_count: z.number(),
  node_count: z.number(),
  link_count: z.number(),
  dataset_count: z.number(),
  lake_total_rows: z.number(),
  metric_points_24h: z.number(),
  active_stream_count: z.number(),
  open_alert_count: z.number(),
  pending_approval_count: z.number(),
});

export type PulseTotals = z.infer<typeof PulseTotalsSchema>;

export const PulseHourlyBucketSchema = z.object({
  hour_utc: z.string(),
  metric_points: z.number(),
  synced_rows: z.number(),
});

export type PulseHourlyBucket = z.infer<typeof PulseHourlyBucketSchema>;

export const SubgraphPulseCardSchema = z.object({
  slug: z.string(),
  display_name: z.string(),
  description: z.string().nullable().optional().transform((v) => v ?? null),
  is_dev_sandbox: z.boolean(),
  schema_version: z.number(),
  node_type_count: z.number(),
  edge_type_count: z.number(),
  node_count: z.number(),
  link_count: z.number(),
  alert_count: z.number().optional().default(0),
  cert_level: RuntimeCertLevelSchema.nullable()
    .optional()
    .transform((v) => v ?? null),
  readiness_score: z.number().nullable().optional().transform((v) => v ?? null),
  business_domains: z.array(z.string()).optional().default([]),
  primary_dashboard_slug: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  latest_sandbox_id: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
});

export type SubgraphPulseCard = z.infer<typeof SubgraphPulseCardSchema>;

export const PulseAlertItemSchema = z.object({
  id: z.string(),
  severity: SeveritySchema,
  status: AlertStatusSchema,
  title: z.string(),
  node_id: z.string().nullable().optional().transform((v) => v ?? null),
  subgraph_slug: z.string().nullable().optional().transform((v) => v ?? null),
  last_value: z.number().nullable().optional().transform((v) => v ?? null),
  occurrences: z.number(),
  last_seen_at: z.string(),
});

export type PulseAlertItem = z.infer<typeof PulseAlertItemSchema>;

export const PulseApprovalItemSchema = z.object({
  id: z.string(),
  source_kind: z.string(),
  source_ref: z.string(),
  title: z.string(),
  run_id: z.string().nullable().optional().transform((v) => v ?? null),
  created_at: z.string(),
  expires_at: z.string().nullable().optional().transform((v) => v ?? null),
});

export type PulseApprovalItem = z.infer<typeof PulseApprovalItemSchema>;

export const PulseSimulationItemSchema = z.object({
  scenario_id: z.string(),
  sandbox_id: z.string(),
  sandbox_name: z.string(),
  subgraph_slug: z.string(),
  name: z.string(),
  status: z.string(),
  affected_count: z.number(),
  earliest_breach_step: z
    .number()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  earliest_deadline_step: z
    .number()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  deadline_status: DeadlineWindowStatusSchema.nullable()
    .optional()
    .transform((v) => v ?? null),
  created_at: z.string(),
});

export type PulseSimulationItem = z.infer<typeof PulseSimulationItemSchema>;

export const PlatformPulseResponseSchema = z.object({
  generated_at: z.string(),
  totals: PulseTotalsSchema,
  hourly_series: z.array(PulseHourlyBucketSchema),
  subgraphs: z.array(SubgraphPulseCardSchema),
  active_alerts: z.array(PulseAlertItemSchema),
  pending_approvals: z.array(PulseApprovalItemSchema),
  recent_simulations: z.array(PulseSimulationItemSchema),
});

export type PlatformPulseResponse = z.infer<typeof PlatformPulseResponseSchema>;

export const TemplateInstallStatusSchema: z.ZodType<TemplateInstallStatus> = z.enum([
  "PLANNED",
  "INSTALLING",
  "INSTALLED",
  "FAILED",
  "UNINSTALLED",
]);

export const ExtensionPackSummarySchema = z.object({
  pack_id: z.string(),
  name: z.string(),
  version: z.string(),
  industry: z.string(),
  description: z.string(),
  enabled: z.boolean(),
  install_status: TemplateInstallStatusSchema.nullable()
    .optional()
    .transform((v) => v ?? null),
  install_id: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  credential_id: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  credential_name: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  config_json: z
    .unknown()
    .optional()
    .transform((v) =>
      typeof v === "object" && v !== null && !Array.isArray(v)
        ? (v as Record<string, unknown>)
        : {}
    ),
  active_flow_count: z.number().optional().default(0),
  primary_dashboard_slug: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  updated_at: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
});

export type ExtensionPackSummary = z.infer<typeof ExtensionPackSummarySchema>;

export const ExtensionPackListResponseSchema = z.object({
  items: z.array(ExtensionPackSummarySchema),
  next_cursor: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
});

export type ExtensionPackListResponse = z.infer<
  typeof ExtensionPackListResponseSchema
>;

export interface PutExtensionPackStateRequest {
  enabled: boolean;
  credential_id?: string | null;
  config_json?: Record<string, unknown>;
}

export interface ShowcaseLoadResponse {
  loaded_subgraphs?: string[];
  node_count?: number;
  link_count?: number;
  dataset_count?: number;
  lake_total_rows?: number;
  metric_points_24h?: number;
  elapsed_ms?: number;
  [key: string]: unknown;
}

function buildQuery(params: Record<string, string | number | undefined | null>): string {
  const sp = new URLSearchParams();
  for (const [key, val] of Object.entries(params)) {
    if (val !== undefined && val !== null && val !== "") {
      sp.set(key, String(val));
    }
  }
  const qs = sp.toString();
  return qs ? `?${qs}` : "";
}

export const axopsApi = {
  listJobs(query?: {
    kind?: JobKind;
    status?: JobStatus;
    limit?: number;
    cursor?: string;
  }): Promise<OpsJobListResponse> {
    return requestJson<OpsJobListResponse>(
      `/api/axops/jobs${buildQuery(query ?? {})}`
    );
  },

  getJob(id: string): Promise<OpsJobRecord> {
    return requestJson<OpsJobRecord>(`/api/axops/jobs/${encodeURIComponent(id)}`);
  },

  retryJob(id: string): Promise<OpsJobRecord> {
    return requestJson<OpsJobRecord>(
      `/api/axops/jobs/${encodeURIComponent(id)}/retry`,
      { method: "POST", body: JSON.stringify({}) }
    );
  },

  cancelJob(id: string): Promise<OpsJobRecord> {
    return requestJson<OpsJobRecord>(
      `/api/axops/jobs/${encodeURIComponent(id)}/cancel`,
      { method: "POST", body: JSON.stringify({}) }
    );
  },

  triggerRollupNow(): Promise<{ job_id: string }> {
    return requestJson<{ job_id: string }>("/api/axops/jobs/rollup-now", {
      method: "POST",
      body: JSON.stringify({}),
    });
  },

  getDeepHealth(): Promise<DeepHealthReport> {
    return requestJson<DeepHealthReport>("/api/axops/health/deep");
  },

  getOutboxStats(): Promise<OutboxStats> {
    return requestJson<OutboxStats>("/api/axops/outbox/stats");
  },

  getSystemInfo(): Promise<SystemInfoResponse> {
    return requestJson<SystemInfoResponse>("/api/axops/system/info");
  },

  getOnboardingStatus(): Promise<OnboardingStatusResponse> {
    return requestJson<OnboardingStatusResponse>("/api/axops/onboarding-status");
  },

  async getPulse(): Promise<PlatformPulseResponse> {
    const raw = await requestJson<unknown>("/api/axops/pulse");
    return PlatformPulseResponseSchema.parse(raw);
  },

  loadShowcase(): Promise<ShowcaseLoadResponse> {
    return requestJson<ShowcaseLoadResponse>(
      "/api/axops/demo/showcase/load",
      {
        method: "POST",
        body: JSON.stringify({}),
      }
    );
  },

  listRetentionPolicies(): Promise<RetentionListResponse> {
    return requestJson<RetentionListResponse>("/api/axops/retention");
  },

  updateRetentionPolicy(
    target: RetentionTarget,
    keepDays: number
  ): Promise<RetentionPolicyRecord> {
    return requestJson<RetentionPolicyRecord>(
      `/api/axops/retention/${encodeURIComponent(target)}`,
      {
        method: "PUT",
        body: JSON.stringify({ keep_days: keepDays }),
      }
    );
  },

  runRetentionNow(): Promise<{ job_id: string }> {
    return requestJson<{ job_id: string }>("/api/axops/retention/run-now", {
      method: "POST",
      body: JSON.stringify({}),
    });
  },

  listBackups(query?: { limit?: number; cursor?: string }): Promise<BackupListResponse> {
    return requestJson<BackupListResponse>(
      `/api/axops/backups${buildQuery(query ?? {})}`
    );
  },

  createBackup(backupKind: BackupKind = "FULL"): Promise<BackupRecord> {
    return requestJson<BackupRecord>("/api/axops/backups", {
      method: "POST",
      body: JSON.stringify({ backup_kind: backupKind }),
    });
  },

  getBackup(id: string): Promise<BackupRecord> {
    return requestJson<BackupRecord>(
      `/api/axops/backups/${encodeURIComponent(id)}`
    );
  },

  listTemplates(): Promise<{ items: TemplateManifest[] }> {
    return requestJson<{ items: TemplateManifest[] }>("/api/axops/templates");
  },

  getTemplate(packId: string): Promise<TemplatePackDetail> {
    return requestJson<TemplatePackDetail>(
      `/api/axops/templates/${encodeURIComponent(packId)}`
    );
  },

  getTemplatePreview(packId: string): Promise<TemplatePreviewResponse> {
    return requestJson<TemplatePreviewResponse>(
      `/api/axops/templates/${encodeURIComponent(packId)}/preview`
    );
  },

  installTemplate(
    packId: string,
    body?: InstallTemplateRequest
  ): Promise<TemplateInstallRecord> {
    return requestJson<TemplateInstallRecord>(
      `/api/axops/templates/${encodeURIComponent(packId)}/install`,
      {
        method: "POST",
        body: JSON.stringify(body ?? {}),
      }
    );
  },

  planTemplateInstall(
    packId: string,
    onConflict: TemplateConflictStrategy = "RENAME"
  ): Promise<TemplateInstallRecord> {
    return requestJson<TemplateInstallRecord>(
      `/api/axops/templates/${encodeURIComponent(packId)}/plan`,
      {
        method: "POST",
        body: JSON.stringify({ on_conflict: onConflict }),
      }
    );
  },

  listTemplateInstalls(): Promise<{ items: TemplateInstallRecord[] }> {
    return requestJson<{ items: TemplateInstallRecord[] }>(
      "/api/axops/templates/installs"
    );
  },

  applyTemplateInstall(installId: string): Promise<TemplateInstallRecord> {
    return requestJson<TemplateInstallRecord>(
      `/api/axops/templates/installs/${encodeURIComponent(installId)}/apply`,
      { method: "POST", body: JSON.stringify({}) }
    );
  },

  uninstallTemplate(installId: string): Promise<TemplateUninstallResponse> {
    return requestJson<TemplateUninstallResponse>(
      `/api/axops/templates/installs/${encodeURIComponent(installId)}/uninstall`,
      { method: "POST", body: JSON.stringify({}) }
    );
  },

  loadDemoScenario(scenario: DemoScenario): Promise<DemoLoadResponse> {
    return requestJson<DemoLoadResponse>(
      `/api/axops/demo/${encodeURIComponent(scenario)}/load`,
      { method: "POST", body: JSON.stringify({}) }
    );
  },

  listWorkItems(query?: {
    status?: WorkItemStatus;
    priority?: WorkItemPriority;
    assignee?: string;
    source_kind?: WorkItemSourceKind;
    source_ref?: string;
    limit?: number;
    cursor?: string;
  }): Promise<WorkItemListResponse> {
    return requestJson<WorkItemListResponse>(
      `/api/axops/work-items${buildQuery(query ?? {})}`
    );
  },

  createWorkItem(payload: CreateWorkItemPayload): Promise<WorkItem> {
    return requestJson<WorkItem>("/api/axops/work-items", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  getWorkItem(id: string): Promise<WorkItemDetail> {
    return requestJson<WorkItemDetail>(
      `/api/axops/work-items/${encodeURIComponent(id)}`
    );
  },

  patchWorkItem(id: string, payload: PatchWorkItemPayload): Promise<WorkItem> {
    return requestJson<WorkItem>(
      `/api/axops/work-items/${encodeURIComponent(id)}`,
      {
        method: "PATCH",
        body: JSON.stringify(payload),
      }
    );
  },

  addWorkItemComment(id: string, comment: string): Promise<WorkItemEvent> {
    return requestJson<WorkItemEvent>(
      `/api/axops/work-items/${encodeURIComponent(id)}/comments`,
      {
        method: "POST",
        body: JSON.stringify({ comment }),
      }
    );
  },

  async listExtensionPacks(): Promise<ExtensionPackListResponse> {
    const raw = await requestJson<unknown>("/api/axops/packs");
    if (Array.isArray(raw)) {
      return {
        items: z.array(ExtensionPackSummarySchema).parse(raw),
        next_cursor: null,
      };
    }
    return ExtensionPackListResponseSchema.parse(raw);
  },

  async putExtensionPackState(
    packId: string,
    req: PutExtensionPackStateRequest
  ): Promise<ExtensionPackSummary> {
    const raw = await requestJson<unknown>(
      `/api/axops/packs/${encodeURIComponent(packId)}/state`,
      {
        method: "PUT",
        body: JSON.stringify({
          enabled: req.enabled,
          ...(req.credential_id !== undefined
            ? { credential_id: req.credential_id }
            : {}),
          config_json: req.config_json ?? {},
        }),
      }
    );
    return ExtensionPackSummarySchema.parse(raw);
  },
};

export function listExtensionPacks(): Promise<ExtensionPackListResponse> {
  return axopsApi.listExtensionPacks();
}

export function putExtensionPackState(
  packId: string,
  req: PutExtensionPackStateRequest
): Promise<ExtensionPackSummary> {
  return axopsApi.putExtensionPackState(packId, req);
}

export interface PackExportRequest {
  subgraph_slug: string;
  include_sample_rows?: boolean;
  max_sample_rows?: number;
}

export interface PackConnectionSlotSpec {
  slot_name: string;
  connector_type: string;
  required_tables: string[];
}

export interface PackArchiveManifest {
  format_version: number;
  subgraph_slug: string;
  schema_version: number;
  exported_at: string;
  connection_slots: PackConnectionSlotSpec[];
  files: { path: string; sha256: string; bytes: number }[];
}

export interface PackImportResponse {
  dry_run: boolean;
  target_subgraph_slug: string;
  manifest: PackArchiveManifest;
  node_types_count: number;
  edge_types_count: number;
  mappings_count: number;
  analytics_assets_count: number;
  flows_count: number;
  views_count: number;
  agents_count: number;
}

export interface SharedListingRecord {
  id: string;
  publisher_tenant_id: string;
  slug: string;
  asset_kind: SharedAssetKind;
  target_ref: string;
  target_version: number;
  visibility: SharedVisibility;
  review_status: SharedReviewStatus;
  title: string;
  summary: string;
  manifest_json: Record<string, unknown>;
  bundle_sha256?: string | null;
  updated_at: string;
}

export interface CreateSharedListingRequest {
  slug: string;
  asset_kind: SharedAssetKind;
  target_ref: string;
  visibility?: SharedVisibility;
  title: string;
  summary?: string;
}

export interface SharedSubscriptionRecord {
  id: string;
  tenant_id: string;
  listing_id: string;
  alias_slug: string;
  enabled: boolean;
  listing?: SharedListingRecord | null;
  created_at: string;
}

export function exportAppPackArchive(req: PackExportRequest): Promise<Blob> {
  return requestBlob("/api/axops/templates/export", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(req),
  });
}

export function importAppPackArchive(
  archiveBase64: string,
  targetSubgraphSlug: string,
  dryRun = false
): Promise<PackImportResponse> {
  return requestJson<PackImportResponse>("/api/axops/templates/import", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      archive_base64: archiveBase64,
      target_subgraph_slug: targetSubgraphSlug,
      dry_run: dryRun,
    }),
  });
}

export function listSharedRegistry(
  scope: "TENANT" | "PLATFORM" = "TENANT"
): Promise<{ items: SharedListingRecord[] }> {
  return requestJson<{ items: SharedListingRecord[] }>(
    `/api/axops/registry/listings?scope=${encodeURIComponent(scope)}`
  );
}

export function publishSharedListing(
  req: CreateSharedListingRequest
): Promise<SharedListingRecord> {
  return requestJson<SharedListingRecord>("/api/axops/registry/listings", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(req),
  });
}

export function updateSharedListingStatus(
  listingId: string,
  reviewStatus: SharedReviewStatus
): Promise<SharedListingRecord> {
  return requestJson<SharedListingRecord>(
    `/api/axops/registry/listings/${encodeURIComponent(listingId)}/status`,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ review_status: reviewStatus }),
    }
  );
}

export function listSharedSubscriptions(): Promise<{
  items: SharedSubscriptionRecord[];
}> {
  return requestJson<{ items: SharedSubscriptionRecord[] }>(
    "/api/axops/registry/subscriptions"
  );
}

export function subscribeSharedListing(
  listingId: string,
  payload?: { alias_slug?: string; clone_subgraph_slug?: string }
): Promise<SharedSubscriptionRecord> {
  return requestJson<SharedSubscriptionRecord>(
    `/api/axops/registry/listings/${encodeURIComponent(listingId)}/subscribe`,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload ?? {}),
    }
  );
}

export function unsubscribeSharedListing(
  subscriptionId: string
): Promise<{ deleted: boolean }> {
  return requestJson<{ deleted: boolean }>(
    `/api/axops/registry/subscriptions/${encodeURIComponent(subscriptionId)}`,
    { method: "DELETE" }
  );
}

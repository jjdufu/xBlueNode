import { z } from "zod";
import { requestJson } from "./client";
import type {
  CausalRunKind,
  DeadlineWindowStatus,
  FmiVersion,
  InterventionMode,
  MonteCarloSamplerKind,
  OptimizeSolverKind,
  OptimizeStatus,
  PhysicsEngineKind,
  ReplayOriginMode,
  SimEventTriggerKind,
  SimThresholdOp,
} from "./enums";
import type { GeoPoint, GeoShapeDto, SpatialFilterSpec } from "./xblue";

export type SandboxStatus = "CLONING" | "READY" | "ARCHIVED";
export type GraphDirection = "OUT" | "IN" | "BOTH";
export type SimMode = "STEADY" | "STEPPED" | "OPTIMIZE";
export type ScenarioStatus = "PENDING" | "RUNNING" | "SUCCEEDED" | "FAILED";
export type DecisionStatus =
  | "PENDING_APPROVAL"
  | "APPROVED"
  | "APPLIED"
  | "REJECTED"
  | "CONFLICT"
  | "FAILED";
export type SimAskIntent = "WHAT_IF" | "QUERY_RESULT";
export type ScopeReadinessGrade = "READY" | "DEGRADED" | "BLOCKED";

export interface SandboxScope {
  root_node_ids?: string[];
  depth?: number;
  direction?: GraphDirection;
  type_names?: string[];
  link_types?: string[];
  max_nodes?: number;
}

export interface ScopePreflightRequest {
  subgraph_slug?: string;
  scope: SandboxScope;
}

export interface TruncatedEdgeDiagnostic {
  link_type: string;
  in_scope_count: number;
  boundary_dropped_count: number;
  excluded_neighbor_type: string;
  has_causal_rule: boolean;
  has_agg_rule: boolean;
}

export interface ScopePreflightReport {
  readiness_grade: ScopeReadinessGrade;
  estimated_nodes: number;
  estimated_links: number;
  causal_edge_coverage_ratio: number;
  agg_rule_closure_ratio: number;
  isolated_node_ratio: number;
  missing_upstream_types: string[];
  truncated_edge_types: TruncatedEdgeDiagnostic[];
  reason_codes: string[];
}

export interface UncertaintyConfig {
  samples: number;
  coefficient_cv: number;
  seed: number;
  sampler_kind?: MonteCarloSamplerKind;
}

export interface SimParams {
  mode?: SimMode;
  damping?: number;
  tolerance?: number;
  max_iterations?: number;
  min_effect?: number;
  max_hops?: number | null;
  horizon_steps?: number;
  uncertainty?: UncertaintyConfig | null;
  checkpoint_every?: number;
}

export interface AxSimAction {
  target_node_id: string;
  metric_key: string;
  mode?: InterventionMode | null;
  value?: number | null;
  delta_ratio?: number | null;
  at_step?: number;
}

export interface SimWarning {
  node_id: string;
  code: string;
  message: string;
}

export interface StepSeriesPoint {
  step: number;
  value: number;
}

export interface ImpactRow {
  node_id: string;
  type_name: string;
  title: string;
  metric: string;
  before_val: number | null;
  after_val: number;
  delta: number | null;
  delta_ratio: number | null;
  p10?: number | null;
  p90?: number | null;
  hop_distance: number;
  top_path: string[];
  series?: StepSeriesPoint[];
}

export interface SimKpiRow {
  type_name: string;
  metric: string;
  before_sum: number;
  after_sum: number;
  delta: number;
  delta_ratio: number | null;
  affected_nodes: number;
}

export interface AxSimImpactRowCompat {
  node_id: string;
  type_name: string;
  title: string;
  metric_key: string;
  before_val: number;
  after_val: number;
  delta: number;
  delta_ratio?: number | null;
  hop_distance: number;
  top_path?: string[];
}

export interface SimEventSpec {
  id: string;
  name?: string;
  trigger_kind: SimEventTriggerKind;
  at_step?: number | null;
  watch_node_id?: string | null;
  watch_metric?: string | null;
  op?: SimThresholdOp | null;
  threshold?: number | null;
  cooldown_steps?: number;
  max_fires?: number;
  actions: AxSimAction[];
}

export interface FiredEventRecord {
  event_id: string;
  event_name?: string;
  trigger_kind: SimEventTriggerKind;
  step: number;
  trigger_value?: number | null;
  applied_actions: number;
}

export interface SimGoalConstraint {
  id: string;
  name?: string;
  target_node_id?: string | null;
  target_type_name?: string | null;
  metric_key: string;
  op?: SimThresholdOp;
  threshold: number;
  spatial_filter?: SpatialFilterSpec | null;
  controllable_node_ids?: string[];
}

export interface DeadlineDiagnostic {
  constraint_id: string;
  constraint_name?: string;
  breached: boolean;
  breach_node_id?: string | null;
  breach_step?: number | null;
  breach_value?: number | null;
  min_lag_steps?: number | null;
  deadline_step?: number | null;
  status: DeadlineWindowStatus;
  recommended_sources?: string[];
}

export interface DeadlineReport {
  all_satisfied: boolean;
  earliest_breach_step?: number | null;
  earliest_deadline_step?: number | null;
  status: DeadlineWindowStatus;
  items: DeadlineDiagnostic[];
}

export interface AxSimQuickResult {
  impacts: AxSimImpactRowCompat[];
  affected_count: number;
  kpis?: SimKpiRow[];
  warnings?: SimWarning[];
  converged?: boolean;
  fired_events?: FiredEventRecord[];
  deadline_report?: DeadlineReport | null;
}

export type AxSimImpactRow = AxSimImpactRowCompat;
export type AxSimResult = AxSimQuickResult;

export interface AxSandboxRecord {
  id: string;
  name: string;
  status?: SandboxStatus;
  scope?: SandboxScope;
  node_count: number;
  link_count: number;
  base_captured_at?: string | null;
  schema_version?: number | null;
  created_by?: string | null;
  actions?: AxSimAction[];
  sim_result: AxSimQuickResult | null;
  created_at: string;
  updated_at?: string;
  as_of_ts?: string | null;
  base_schema_hash?: string;
  schema_drifted?: boolean;
}

export interface CreateSandboxRequest {
  name: string;
  scope?: SandboxScope;
  as_of?: string | null;
}

export interface SandboxGraphNode {
  id: string;
  type_name: string;
  node_key: string;
  title: string;
  metrics: Record<string, number>;
  properties: Record<string, unknown>;
  geo?: GeoPoint | null;
  geo_shape?: GeoShapeDto | null;
  is_modified: boolean;
  is_new: boolean;
}

export interface SandboxGraphLink {
  id: string;
  link_type: string;
  src_node_id: string;
  dst_node_id: string;
  weight: number;
  is_modified: boolean;
  is_new: boolean;
}

export interface SandboxGraphResponse {
  sandbox_id: string;
  nodes: SandboxGraphNode[];
  links: SandboxGraphLink[];
  overlay_hash: string;
}

export interface PatchOverlayNodeRequest {
  title?: string;
  metrics?: Record<string, number>;
  properties?: Record<string, unknown>;
  geo?: GeoPoint | null;
  geo_shape?: GeoShapeDto | null;
}

export interface CreateOverlayNodeRequest {
  type_name: string;
  node_key: string;
  title: string;
  metrics?: Record<string, number>;
  properties?: Record<string, unknown>;
  geo?: GeoPoint | null;
  geo_shape?: GeoShapeDto | null;
}

export interface CreateOverlayLinkRequest {
  link_type: string;
  src_node_id: string;
  dst_node_id: string;
  weight?: number;
}

export interface PatchOverlayLinkRequest {
  link_type?: string;
  weight?: number;
}

export interface RefreshBaseResponse {
  sandbox: AxSandboxRecord;
  orphaned_node_ids: string[];
  orphaned_link_ids: string[];
}

export interface ScenarioSummary {
  affected_count: number;
  kpis: SimKpiRow[];
  top_impacts: ImpactRow[];
  warnings: SimWarning[];
  converged: boolean;
  reason?: string | null;
  iterations: number;
  fired_events?: FiredEventRecord[];
  deadline_report?: DeadlineReport | null;
}

export interface ScenarioRecord {
  id: string;
  sandbox_id: string;
  name: string;
  description: string;
  actions: AxSimAction[];
  scheduled_events?: SimEventSpec[];
  goal_constraints?: SimGoalConstraint[];
  params: SimParams;
  overlay_hash: string;
  is_stale: boolean;
  result: ScenarioSummary | null;
  fired_events?: FiredEventRecord[];
  deadline_report?: DeadlineReport | null;
  status: ScenarioStatus;
  error_message: string | null;
  created_by: string | null;
  created_at: string;
  finished_at: string | null;
}

export interface CreateScenarioRequest {
  name: string;
  description?: string;
  actions: AxSimAction[];
  scheduled_events?: SimEventSpec[];
  goal_constraints?: SimGoalConstraint[];
  params?: SimParams;
}

export interface ImpactsPage {
  items: ImpactRow[];
  next_cursor: string | null;
}

export interface Checkpoint {
  seq: number;
  label: string;
  changes: Record<string, Record<string, number>>;
}

export interface CheckpointsResponse {
  items: Checkpoint[];
}

export interface CompareScenarioColumn {
  id: string;
  name: string;
  status: ScenarioStatus;
  is_stale: boolean;
}

export interface CompareKpiCell {
  after_sum: number;
  delta: number;
  delta_ratio: number | null;
  affected_nodes: number;
}

export interface CompareKpiRow {
  type_name: string;
  metric: string;
  before_sum: number;
  values: Record<string, CompareKpiCell>;
}

export interface CompareNodeCell {
  after_val: number;
  delta_ratio: number | null;
  delta: number | null;
}

export interface CompareNodeRow {
  node_id: string;
  type_name: string;
  title: string;
  metric: string;
  before_val: number | null;
  values: Record<string, CompareNodeCell>;
  max_spread: number;
}

export interface CompareBriefing {
  summary: string;
  recommended_scenario_id: string | null;
  reasons: string[];
  risks: string[];
  error?: string | null;
}

export interface CompareScenariosResponse {
  sandbox_id: string;
  scenarios: CompareScenarioColumn[];
  kpis: CompareKpiRow[];
  nodes: CompareNodeRow[];
  briefing?: CompareBriefing | null;
}

export interface SimAskRequest {
  question: string;
  sandbox_id: string;
  scenario_id?: string | null;
}

export interface SimAskCandidate {
  node_id: string;
  type_name: string;
  node_key: string;
  title: string;
}

export interface SimAskResponse {
  intent: SimAskIntent;
  scenario_id?: string | null;
  answer: string;
  sql?: string | null;
  columns: Array<{ name: string; data_type: string }>;
  rows: Array<Record<string, unknown>>;
  need_clarification: boolean;
  candidates: SimAskCandidate[];
  impacts: ImpactRow[];
  kpis: SimKpiRow[];
}

export interface DecisionChangeInput {
  node_id: string;
  metric: string;
  target_value: number;
}

export interface DecisionChangeItem {
  node_id: string;
  metric: string;
  base_value: number | null;
  target_value: number;
}

export interface DecisionConflictItem {
  node_id: string;
  metric: string;
  base_value: number | null;
  current_value: number | null;
  target_value: number;
  drift_ratio: number;
  reason: string;
}

export interface CreateDecisionRequest {
  title: string;
  changes?: DecisionChangeInput[];
  tolerance_ratio?: number;
  trigger_flow_id?: string | null;
  selected_node_ids?: string[];
  selected_metrics?: string[];
  allow_schema_drift?: boolean;
}

export interface DecisionRecord {
  id: string;
  scenario_id: string;
  title: string;
  changes: DecisionChangeItem[];
  trigger_flow_id: string | null;
  status: DecisionStatus;
  approval_id: string | null;
  conflict_report: DecisionConflictItem[];
  tolerance_ratio: number;
  created_by: string | null;
  created_at: string;
  applied_at: string | null;
  applied_by: string | null;
}

export const ImpactRowSchema = z.object({
  node_id: z.string(),
  type_name: z.string(),
  title: z.string(),
  metric: z.string(),
  before_val: z.number().nullable(),
  after_val: z.number(),
  delta: z.number().nullable(),
  delta_ratio: z.number().nullable(),
  p10: z.number().nullable().optional(),
  p90: z.number().nullable().optional(),
  hop_distance: z.number(),
  top_path: z.array(z.string()).default([]),
  series: z
    .array(z.object({ step: z.number(), value: z.number() }))
    .optional(),
});

export const SandboxRecordSchema = z.object({
  id: z.string(),
  name: z.string(),
  status: z.enum(["CLONING", "READY", "ARCHIVED"]).optional(),
  node_count: z.number(),
  link_count: z.number(),
  base_captured_at: z.string().nullable().optional(),
  schema_version: z.number().nullable().optional(),
  created_by: z.string().nullable().optional(),
  sim_result: z.unknown().nullable(),
  created_at: z.string(),
  updated_at: z.string().optional(),
});

export const TruncatedEdgeDiagnosticSchema = z.object({
  link_type: z.string(),
  in_scope_count: z.number(),
  boundary_dropped_count: z.number(),
  excluded_neighbor_type: z.string(),
  has_causal_rule: z.boolean(),
  has_agg_rule: z.boolean(),
});

export const ScopePreflightReportSchema = z.object({
  readiness_grade: z.enum(["READY", "DEGRADED", "BLOCKED"]),
  estimated_nodes: z.number(),
  estimated_links: z.number(),
  causal_edge_coverage_ratio: z.number(),
  agg_rule_closure_ratio: z.number(),
  isolated_node_ratio: z.number(),
  missing_upstream_types: z.array(z.string()).default([]),
  truncated_edge_types: z.array(TruncatedEdgeDiagnosticSchema).default([]),
  reason_codes: z.array(z.string()).default([]),
});

export interface PanelColumnMapping {
  time_col?: string;
  entity_col?: string;
  group_col?: string | null;
  rank_score_col?: string;
  entry_price_col?: string;
  mark_price_col?: string;
  regime_col?: string | null;
  entry_blocked_col?: string | null;
  exit_blocked_col?: string | null;
}

export interface PanelReplaySpec {
  panel_dataset: string;
  benchmark_dataset?: string | null;
  benchmark_keys?: string[];
  columns?: PanelColumnMapping;
  origin_mode?: ReplayOriginMode;
  origin_step?: string | null;
  eval_window_steps?: number | null;
  slot_count?: number;
  rebalance_interval_steps?: number;
  tenure_steps?: number;
  initial_budget?: number;
  unit_quantum?: number;
  group_capacity_limit?: number;
  retain_top_k?: number;
  halt_regimes?: string[];
  min_backfill_remaining_steps?: number;
  entry_fee_bps?: number;
  exit_fee_bps?: number;
  slippage_bps?: number;
  min_fixed_cost?: number;
  steps_per_year?: number;
}

export interface CreateSimReplayRequest {
  name: string;
  subgraph_slug?: string;
  spec: PanelReplaySpec;
  output_series_dataset?: string | null;
}

export const ReplaySlotSnapshotSchema = z.object({
  slot_index: z.number(),
  entity_key: z.string(),
  group_key: z.string().optional().default(""),
  units: z.number(),
  cost_price: z.number(),
  mark_price: z.number(),
  held_steps: z.number(),
  retained_cycles: z.number().optional().default(0),
  pending_exit: z.boolean().optional().default(false),
});

export type ReplaySlotSnapshot = z.infer<typeof ReplaySlotSnapshotSchema>;

export const ReplayStepPointSchema = z.object({
  step_index: z.number(),
  step_key: z.string(),
  regime_code: z.string().optional().default(""),
  is_halted: z.boolean().optional().default(false),
  active_slots: z.number().optional().default(0),
  cash: z.number().optional().default(0),
  equity: z.number().optional().default(0),
  nav_multiple: z.number(),
  drawdown: z.number(),
  benchmark_multiples: z.record(z.string(), z.number()).optional().default({}),
  excess_multiples: z.record(z.string(), z.number()).optional().default({}),
});

export type ReplayStepPoint = z.infer<typeof ReplayStepPointSchema>;

export interface MultiOriginSummary {
  terminal_multiple: number | null;
  max_drawdown: number | null;
  median_multiple: number | null;
  p10_multiple: number | null;
  p90_multiple: number | null;
  positive_origin_ratio: number | null;
  origin_count: number | null;
  retention_rate: number | null;
}

export const SimReplayRecordSchema = z.object({
  id: z.string(),
  subgraph_slug: z.string().optional().default("main"),
  name: z.string(),
  spec: z
    .unknown()
    .transform((v) =>
      typeof v === "object" && v !== null && !Array.isArray(v)
        ? (v as PanelReplaySpec)
        : { panel_dataset: "" }
    ),
  status: z.enum(["PENDING", "RUNNING", "SUCCEEDED", "FAILED"]),
  summary_json: z
    .unknown()
    .optional()
    .transform((v) =>
      typeof v === "object" && v !== null && !Array.isArray(v)
        ? (v as Record<string, unknown>)
        : {}
    ),
  series_lake_table: z.string().optional().default(""),
  error_message: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  created_by: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  created_at: z.string(),
  finished_at: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
});

export type SimReplayRecord = z.infer<typeof SimReplayRecordSchema>;

export const SimReplayListResponseSchema = z.object({
  items: z.array(SimReplayRecordSchema),
  next_cursor: z
    .string()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
});

export type SimReplayListResponse = z.infer<typeof SimReplayListResponseSchema>;

export const SimReplaySeriesResponseSchema = z.object({
  replay_id: z.string(),
  series: z.array(ReplayStepPointSchema),
  final_slots: z.array(ReplaySlotSnapshotSchema).optional().default([]),
});

export type SimReplaySeriesResponse = z.infer<
  typeof SimReplaySeriesResponseSchema
>;

export const axsimApi = {
  listSandboxes: () => requestJson<AxSandboxRecord[]>("/api/axsim/sandboxes"),

  preflightSandbox: async (
    req: ScopePreflightRequest
  ): Promise<ScopePreflightReport> => {
    const raw = await requestJson<unknown>("/api/axsim/sandboxes/preflight", {
      method: "POST",
      body: JSON.stringify(req),
    });
    return ScopePreflightReportSchema.parse(raw);
  },

  createSandbox: (req: CreateSandboxRequest) =>
    requestJson<AxSandboxRecord>("/api/axsim/sandboxes", {
      method: "POST",
      body: JSON.stringify(req),
    }),

  getSandbox: (sandboxId: string) =>
    requestJson<AxSandboxRecord>(`/api/axsim/sandboxes/${sandboxId}`),

  deleteSandbox: (sandboxId: string) =>
    requestJson<{ deleted: boolean }>(`/api/axsim/sandboxes/${sandboxId}`, {
      method: "DELETE",
    }),

  getSandboxGraph: (sandboxId: string) =>
    requestJson<SandboxGraphResponse>(`/api/axsim/sandboxes/${sandboxId}/graph`),

  patchOverlayNode: (
    sandboxId: string,
    nodeId: string,
    req: PatchOverlayNodeRequest
  ) =>
    requestJson<SandboxGraphNode>(
      `/api/axsim/sandboxes/${sandboxId}/nodes/${nodeId}`,
      {
        method: "PATCH",
        body: JSON.stringify(req),
      }
    ),

  createOverlayNode: (sandboxId: string, req: CreateOverlayNodeRequest) =>
    requestJson<SandboxGraphNode>(`/api/axsim/sandboxes/${sandboxId}/nodes`, {
      method: "POST",
      body: JSON.stringify(req),
    }),

  deleteOverlayNode: (sandboxId: string, nodeId: string) =>
    requestJson<{ deleted: boolean }>(
      `/api/axsim/sandboxes/${sandboxId}/nodes/${nodeId}`,
      { method: "DELETE" }
    ),

  createOverlayLink: (sandboxId: string, req: CreateOverlayLinkRequest) =>
    requestJson<SandboxGraphLink>(`/api/axsim/sandboxes/${sandboxId}/links`, {
      method: "POST",
      body: JSON.stringify(req),
    }),

  patchOverlayLink: (
    sandboxId: string,
    linkId: string,
    req: PatchOverlayLinkRequest
  ) =>
    requestJson<SandboxGraphLink>(
      `/api/axsim/sandboxes/${sandboxId}/links/${linkId}`,
      {
        method: "PATCH",
        body: JSON.stringify(req),
      }
    ),

  deleteOverlayLink: (sandboxId: string, linkId: string) =>
    requestJson<{ deleted: boolean }>(
      `/api/axsim/sandboxes/${sandboxId}/links/${linkId}`,
      { method: "DELETE" }
    ),

  resetOverlay: (sandboxId: string) =>
    requestJson<{ reset: boolean }>(`/api/axsim/sandboxes/${sandboxId}/reset`, {
      method: "POST",
    }),

  refreshBase: (sandboxId: string) =>
    requestJson<RefreshBaseResponse>(
      `/api/axsim/sandboxes/${sandboxId}/refresh-base`,
      { method: "POST" }
    ),

  quickSimulate: (
    sandboxId: string,
    actions: AxSimAction[],
    params?: SimParams,
    extras?: {
      scheduled_events?: SimEventSpec[];
      goal_constraints?: SimGoalConstraint[];
    }
  ) =>
    requestJson<AxSimQuickResult>(
      `/api/axsim/sandboxes/${sandboxId}/simulate`,
      {
        method: "POST",
        body: JSON.stringify({
          actions,
          params,
          ...(extras?.scheduled_events
            ? { scheduled_events: extras.scheduled_events }
            : {}),
          ...(extras?.goal_constraints
            ? { goal_constraints: extras.goal_constraints }
            : {}),
        }),
      }
    ),

  listScenarios: (sandboxId: string) =>
    requestJson<ScenarioRecord[]>(
      `/api/axsim/sandboxes/${sandboxId}/scenarios`
    ),

  createScenario: (sandboxId: string, req: CreateScenarioRequest) =>
    requestJson<ScenarioRecord>(
      `/api/axsim/sandboxes/${sandboxId}/scenarios`,
      {
        method: "POST",
        body: JSON.stringify(req),
      }
    ),

  getScenario: (scenarioId: string) =>
    requestJson<ScenarioRecord>(`/api/axsim/scenarios/${scenarioId}`),

  rerunScenario: (scenarioId: string) =>
    requestJson<ScenarioRecord>(`/api/axsim/scenarios/${scenarioId}/rerun`, {
      method: "POST",
    }),

  deleteScenario: (scenarioId: string) =>
    requestJson<{ deleted: boolean }>(`/api/axsim/scenarios/${scenarioId}`, {
      method: "DELETE",
    }),

  listImpacts: (
    scenarioId: string,
    params?: {
      type_name?: string;
      metric?: string;
      limit?: number;
      cursor?: string;
    }
  ) => {
    const qs = new URLSearchParams();
    if (params?.type_name) qs.set("type_name", params.type_name);
    if (params?.metric) qs.set("metric", params.metric);
    if (params?.limit !== undefined) qs.set("limit", String(params.limit));
    if (params?.cursor) qs.set("cursor", params.cursor);
    const suffix = qs.toString() ? `?${qs.toString()}` : "";
    return requestJson<ImpactsPage>(
      `/api/axsim/scenarios/${scenarioId}/impacts${suffix}`
    );
  },

  listCheckpoints: (scenarioId: string) =>
    requestJson<CheckpointsResponse>(
      `/api/axsim/scenarios/${scenarioId}/checkpoints`
    ),

  compareScenarios: (params: {
    ids: string[];
    metrics?: string[];
    type_name?: string;
    briefing?: boolean;
  }) => {
    const qs = new URLSearchParams();
    qs.set("ids", params.ids.join(","));
    if (params.metrics && params.metrics.length > 0) {
      qs.set("metrics", params.metrics.join(","));
    }
    if (params.type_name) qs.set("type_name", params.type_name);
    if (params.briefing !== undefined) {
      qs.set("briefing", String(params.briefing));
    }
    return requestJson<CompareScenariosResponse>(
      `/api/axsim/scenarios/compare?${qs.toString()}`
    );
  },

  ask: (req: SimAskRequest) =>
    requestJson<SimAskResponse>("/api/axsim/ask", {
      method: "POST",
      body: JSON.stringify(req),
    }),

  createDecision: (scenarioId: string, req: CreateDecisionRequest) =>
    requestJson<DecisionRecord>(
      `/api/axsim/scenarios/${scenarioId}/decisions`,
      {
        method: "POST",
        body: JSON.stringify(req),
      }
    ),

  getDecision: (decisionId: string) =>
    requestJson<DecisionRecord>(`/api/axsim/decisions/${decisionId}`),

  rebaseDecision: (decisionId: string) =>
    requestJson<DecisionRecord>(`/api/axsim/decisions/${decisionId}/rebase`, {
      method: "POST",
    }),

  listPanelReplays: async (params?: {
    subgraph_slug?: string;
    limit?: number;
    cursor?: string;
  }): Promise<SimReplayListResponse> => {
    const qs = new URLSearchParams();
    if (params?.subgraph_slug) qs.set("subgraph_slug", params.subgraph_slug);
    if (params?.limit !== undefined) qs.set("limit", String(params.limit));
    if (params?.cursor) qs.set("cursor", params.cursor);
    const suffix = qs.toString() ? `?${qs.toString()}` : "";
    const raw = await requestJson<unknown>(`/api/axsim/replays${suffix}`);
    if (Array.isArray(raw)) {
      return {
        items: z.array(SimReplayRecordSchema).parse(raw),
        next_cursor: null,
      };
    }
    return SimReplayListResponseSchema.parse(raw);
  },

  createPanelReplay: async (
    req: CreateSimReplayRequest
  ): Promise<SimReplayRecord> => {
    const raw = await requestJson<unknown>("/api/axsim/replays", {
      method: "POST",
      body: JSON.stringify(req),
    });
    return SimReplayRecordSchema.parse(raw);
  },

  getPanelReplay: async (id: string): Promise<SimReplayRecord> => {
    const raw = await requestJson<unknown>(
      `/api/axsim/replays/${encodeURIComponent(id)}`
    );
    return SimReplayRecordSchema.parse(raw);
  },

  deletePanelReplay: (id: string) =>
    requestJson<{ deleted: boolean }>(
      `/api/axsim/replays/${encodeURIComponent(id)}`,
      { method: "DELETE" }
    ),

  getPanelReplaySeries: async (
    id: string
  ): Promise<SimReplaySeriesResponse> => {
    const raw = await requestJson<unknown>(
      `/api/axsim/replays/${encodeURIComponent(id)}/series`
    );
    return SimReplaySeriesResponseSchema.parse(raw);
  },

  optimizeSandbox: (sandboxId: string, req: OptimizeSolveRequest) =>
    requestJson<OptimizeSolveResponse>(
      `/api/axsim/sandboxes/${encodeURIComponent(sandboxId)}/optimize`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(req),
      }
    ),

  listOptimizations: (sandboxId: string, limit = 50) =>
    requestJson<{ items: SimOptimizationRecord[] }>(
      `/api/axsim/sandboxes/${encodeURIComponent(sandboxId)}/optimizations?limit=${encodeURIComponent(String(limit))}`
    ),

  runSensitivity: (sandboxId: string, req: SensitivityAnalysisRequest) =>
    requestJson<SensitivityAnalysisResponse>(
      `/api/axsim/sandboxes/${encodeURIComponent(sandboxId)}/sensitivity`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(req),
      }
    ),

  causalDiscover: (req: CausalDiscoverRequest) =>
    requestJson<CausalDiscoverResponse>("/api/axsim/causal/discover", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    }),

  causalRca: (req: CausalRcaRequest) =>
    requestJson<CausalRcaResponse>("/api/axsim/causal/rca", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    }),

  causalInfluence: (req: InfluenceDiagramRequest) =>
    requestJson<InfluenceDiagramResponse>("/api/axsim/causal/influence", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    }),

  listFmuModels: (subgraphSlug?: string) => {
    const qs =
      subgraphSlug && subgraphSlug.trim().length > 0
        ? `?subgraph=${encodeURIComponent(subgraphSlug.trim())}`
        : "";
    return requestJson<{ items: FmuModelRecord[] }>(
      `/api/axsim/fmu/models${qs}`
    );
  },

  registerFmuModel: (req: RegisterFmuModelRequest) =>
    requestJson<FmuModelRecord>("/api/axsim/fmu/models", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    }),

  runFmuSandbox: (
    sandboxId: string,
    req: FmuSimulateRequest,
    subgraphSlug?: string
  ) => {
    const qs =
      subgraphSlug && subgraphSlug.trim().length > 0
        ? `?subgraph=${encodeURIComponent(subgraphSlug.trim())}`
        : "";
    return requestJson<FmuSimulateResponse>(
      `/api/axsim/sandboxes/${encodeURIComponent(sandboxId)}/fmu-run${qs}`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(req),
      }
    );
  },

  runIndustryPhysics: (req: IndustryPhysicsRequest) =>
    requestJson<IndustryPhysicsResponse>("/api/axsim/physics/run", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    }),
};

export function listPanelReplays(params?: {
  subgraph_slug?: string;
  limit?: number;
  cursor?: string;
}): Promise<SimReplayListResponse> {
  return axsimApi.listPanelReplays(params);
}

export function createPanelReplay(
  req: CreateSimReplayRequest
): Promise<SimReplayRecord> {
  return axsimApi.createPanelReplay(req);
}

export function getPanelReplay(id: string): Promise<SimReplayRecord> {
  return axsimApi.getPanelReplay(id);
}

export function deletePanelReplay(id: string): Promise<{ deleted: boolean }> {
  return axsimApi.deletePanelReplay(id);
}

export function getPanelReplaySeries(
  id: string
): Promise<SimReplaySeriesResponse> {
  return axsimApi.getPanelReplaySeries(id);
}

// ============================================================================
// Phase 7 (Step 47~52): Prescriptive Optimization, Causal Inference, Sobol
// Sensitivity & FMI / Industry Physics Digital Twin Contracts
// ============================================================================

export type OptimizeDirection = "MINIMIZE" | "MAXIMIZE";

export interface EdgeSensitivityRank {
  edge_type: string;
  src_type: string;
  dst_type: string;
  sobol_s1: number;
  sobol_st: number;
}

export interface SensitivityAnalysisRequest {
  target_node_id: string;
  target_metric: string;
  actions?: AxSimAction[];
  params?: SimParams;
  top_k?: number;
}

export interface SensitivityAnalysisResponse {
  target_node_id: string;
  target_metric: string;
  sampler_kind: MonteCarloSamplerKind;
  mean_value: number;
  p10: number;
  p50: number;
  p90: number;
  rankings: EdgeSensitivityRank[];
}

export interface OptimizeVariableDomain {
  target_node_id: string;
  metric_key: string;
  mode?: InterventionMode;
  min_value: number;
  max_value: number;
  step_size?: number | null;
  discrete_values?: number[];
  at_step?: number;
}

export interface OptimizeObjectiveSpec {
  target_node_id?: string | null;
  target_type_name?: string | null;
  metric_key: string;
  direction?: OptimizeDirection;
}

export interface OptimizeSolveRequest {
  name: string;
  solver_kind?: OptimizeSolverKind;
  objective: OptimizeObjectiveSpec;
  variables?: OptimizeVariableDomain[];
  constraints?: SimGoalConstraint[];
  solver_payload?: Record<string, unknown>;
  time_limit_sec?: number;
  num_workers?: number;
  random_seed?: number;
}

export interface OptimizeSolveResponse {
  optimization_id?: string | null;
  linked_scenario_id?: string | null;
  status: OptimizeStatus;
  objective_value?: number | null;
  optimality_gap?: number | null;
  proposed_actions: AxSimAction[];
  binding_constraints: string[];
  shadow_prices: Record<string, number>;
  verified_by_forward_kernel: boolean;
  residual_breaches: DeadlineDiagnostic[];
  diagnostics_json: Record<string, unknown>;
  duration_ms: number;
}

export interface SimOptimizationRecord {
  id: string;
  sandbox_id: string;
  name: string;
  solver_kind: OptimizeSolverKind;
  status: OptimizeStatus;
  spec_json: Record<string, unknown>;
  proposed_actions: AxSimAction[];
  objective_value?: number | null;
  optimality_gap?: number | null;
  diagnostics_json: Record<string, unknown>;
  linked_scenario_id?: string | null;
  duration_ms: number;
  created_by?: string | null;
  created_at: string;
  completed_at?: string | null;
}

export interface CausalDiscoverRequest {
  subgraph_slug?: string;
  lake_table: string;
  time_col: string;
  variable_cols: string[];
  run_kind?: CausalRunKind;
  ci_test?: string;
  tau_min?: number;
  tau_max?: number;
  fdr_alpha?: number;
  random_seed?: number;
}

export interface CausalDiscoveredEdge {
  src_metric: string;
  dst_metric: string;
  lag_steps: number;
  coefficient: number;
  p_value: number;
  maturity: "PROPOSED";
}

export interface CausalDiscoverResponse {
  run_id?: string | null;
  proposed_draft_id?: string | null;
  sample_count: number;
  edges: CausalDiscoveredEdge[];
  duration_ms: number;
}

export interface CausalDagEdge {
  src: string;
  dst: string;
}

export interface CausalRcaRequest {
  subgraph_slug?: string;
  run_kind?: CausalRunKind;
  dag_edges: CausalDagEdge[];
  target_node: string;
  baseline_rows?: Array<Record<string, number>>;
  anomaly_rows?: Array<Record<string, number>>;
  lake_table?: string | null;
  random_seed?: number;
}

export interface CausalRcaNodeAttribution {
  node: string;
  contribution: number;
  ci_low?: number | null;
  ci_high?: number | null;
  share: number;
}

export interface CausalRcaResponse {
  run_id?: string | null;
  target_node: string;
  attributions: CausalRcaNodeAttribution[];
  duration_ms: number;
}

export interface InfluenceDiagramRequest {
  subgraph_slug?: string;
  diagram_spec: Record<string, unknown>;
  evidence?: Record<string, string>;
}

export interface InfluenceDecisionPolicy {
  decision_node: string;
  recommended_state: string;
  expected_utility: number;
  state_utilities: Record<string, number>;
}

export interface InfluenceDiagramResponse {
  run_id?: string | null;
  max_expected_utility: number;
  policies: InfluenceDecisionPolicy[];
  duration_ms: number;
}

export interface CausalRunRecord {
  id: string;
  subgraph_slug: string;
  run_kind: CausalRunKind;
  status: string;
  spec_json: Record<string, unknown>;
  result_json: Record<string, unknown>;
  proposed_draft_id?: string | null;
  duration_ms: number;
  created_by?: string | null;
  created_at: string;
}

export interface FmuModelRecord {
  id: string;
  subgraph_slug: string;
  slug: string;
  display_name: string;
  fmi_version: FmiVersion;
  storage_rel_path: string;
  sha256_hex: string;
  input_vars_json: unknown[];
  output_vars_json: unknown[];
  created_by?: string | null;
  created_at: string;
}

export interface RegisterFmuModelRequest {
  subgraph_slug?: string;
  slug: string;
  display_name: string;
  fmi_version?: FmiVersion;
  storage_rel_path: string;
  sha256_hex: string;
  input_vars_json?: unknown[];
  output_vars_json?: unknown[];
}

export interface FmuSimulateRequest {
  model_slug: string;
  start_time?: number;
  stop_time: number;
  step_size: number;
  start_values?: Record<string, number>;
  input_series?: Record<string, number[]>;
  output_vars?: string[];
}

export interface FmuSimulateResponse {
  fmi_version: FmiVersion;
  timestamps: number[];
  outputs: Record<string, number[]>;
  duration_ms: number;
}

export interface IndustryPhysicsRequest {
  pack_id: string;
  engine_kind: PhysicsEngineKind;
  spec_json: Record<string, unknown>;
  random_seed?: number;
}

export interface IndustryPhysicsResponse {
  engine_kind: PhysicsEngineKind;
  converged: boolean;
  result_json: Record<string, unknown>;
  duration_ms: number;
}

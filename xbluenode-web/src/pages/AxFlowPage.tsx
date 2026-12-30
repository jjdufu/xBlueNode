import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Navigate, useSearchParams } from "react-router";
import {
  Activity,
  ChevronDown,
  ChevronsRight,
  ChevronUp,
  GitBranch,
  Minimize2,
  Play,
  Plus,
  RefreshCw,
  Rocket,
  Save,
  Send,
  Settings2,
  Trash2,
  UserCheck,
  Webhook,
  X,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { MODULE_META } from "@/modules/meta";
import { usePrincipal } from "@/lib/permissions";
import { cn } from "@/lib/utils";
import {
  DEFAULT_RETRY_POLICY,
  DEFAULT_TRIGGER_CFG,
  FALLBACK_OPERATOR_SPECS,
  axflowApi,
  fetchMe,
  getAccessToken,
  requestJson,
  type ActionKind,
  type ActionLogRecord,
  type ActionLogStatus,
  type ActionSourceKind,
  type ApprovalDecision,
  type ApprovalRecord,
  type ApprovalStatus,
  type Environment,
  type FlowDeploymentRecord,
  type FlowEdgeDef,
  type FlowGraphDef,
  type FlowIssue,
  type FlowNodeDef,
  type FlowOperator,
  type FlowRecord,
  type FlowRunRecord,
  type FlowStepRecord,
  type FlowVersionRecord,
  type OperatorSpecDto,
  type StartFlowRunRequest,
  type TriggerCfg,
} from "@/lib/api";
import { ApprovalInbox } from "@/components/axflow/ApprovalInbox";
import { retryActionSync } from "@/lib/api/axflow";
import {
  FlowCanvas,
  type NodeStepRuntimeBadge,
} from "@/components/axflow/FlowCanvas";
import { spliceNodeIntoFlowEdge } from "@/components/axflow/edgeSplice";
import { useCanvasHistory } from "@/components/canvas/useCanvasHistory";
import { CanvasEdgeToggle } from "@/components/canvas/CanvasEdgeToggle";
import { NodeConfigForm } from "@/components/axflow/NodeConfigForm";
import {
  OperatorPalette,
  resolveOperatorTitle,
} from "@/components/axflow/OperatorPalette";
import {
  RunHistory,
  renderRunStatusBadge,
} from "@/components/axflow/RunHistory";
import { RunTimeline } from "@/components/axflow/RunTimeline";
import { TriggerEditor } from "@/components/axflow/TriggerEditor";
import { VersionDeployPanel } from "@/components/axflow/VersionDeployPanel";
import {
  AlertBanner,
  Badge,
  Button,
  Card,
  Drawer,
  IconButton,
  Input,
  Modal,
  PageHeader,
  Popover,
  Select,
  StatText,
  Tabs,
  Tooltip,
} from "@/components/ui/primitives";
import { ResizableWorkspace } from "@/components/ui/ResizableWorkspace";

type InspectorTab = "node" | "version";

function parseActionLogWithSync(raw: unknown): ActionLogRecord {
  const rec =
    typeof raw === "object" && raw !== null && !Array.isArray(raw)
      ? (raw as Record<string, unknown>)
      : {};
  const sourceKind: ActionSourceKind =
    rec.source_kind === "SIM_APPLY" ||
    rec.source_kind === "AGENT" ||
    rec.source_kind === "RULE" ||
    rec.source_kind === "VIEW"
      ? rec.source_kind
      : "FLOW";
  const actionKind: ActionKind =
    rec.action_kind === "WRITE_NODE_PROPERTY" ||
    rec.action_kind === "HTTP" ||
    rec.action_kind === "NOTIFY" ||
    rec.action_kind === "WORK_ITEM"
      ? rec.action_kind
      : "WRITE_NODE_METRIC";
  const status: ActionLogStatus =
    rec.status === "DRY_RUN"
      ? "DRY_RUN"
      : rec.status === "FAILED"
        ? "FAILED"
        : "DONE";
  const syncStatus: ActionLogRecord["sync_status"] =
    rec.sync_status === "NOT_APPLICABLE" ||
    rec.sync_status === "PENDING_EXT_SYNC" ||
    rec.sync_status === "SYNCED" ||
    rec.sync_status === "EXT_SYNC_FAILED"
      ? rec.sync_status
      : undefined;

  return {
    id: typeof rec.id === "number" ? rec.id : 0,
    run_id: typeof rec.run_id === "string" ? rec.run_id : null,
    node_id: typeof rec.node_id === "string" ? rec.node_id : null,
    source_kind: sourceKind,
    action_kind: actionKind,
    target: typeof rec.target === "string" ? rec.target : "",
    payload:
      typeof rec.payload === "object" &&
      rec.payload !== null &&
      !Array.isArray(rec.payload)
        ? (rec.payload as Record<string, unknown>)
        : {},
    status,
    idempotency_key:
      typeof rec.idempotency_key === "string" ? rec.idempotency_key : "",
    error_message:
      typeof rec.error_message === "string" ? rec.error_message : null,
    ...(syncStatus ? { sync_status: syncStatus } : {}),
    sync_flow_run_id:
      typeof rec.sync_flow_run_id === "string" ? rec.sync_flow_run_id : null,
    sync_error: typeof rec.sync_error === "string" ? rec.sync_error : null,
    created_at: typeof rec.created_at === "string" ? rec.created_at : "",
  };
}

async function fetchActionLogsPreservingSync(params?: {
  run_id?: string;
  limit?: number;
}): Promise<ActionLogRecord[]> {
  const sp = new URLSearchParams();
  if (params?.run_id) sp.set("run_id", params.run_id);
  if (params?.limit) sp.set("limit", String(params.limit));
  const qs = sp.toString();
  const raw = await requestJson<unknown>(
    `/api/axflow/actions${qs ? `?${qs}` : ""}`
  );
  if (Array.isArray(raw)) {
    return raw.map(parseActionLogWithSync);
  }
  if (
    typeof raw === "object" &&
    raw !== null &&
    "items" in raw &&
    Array.isArray((raw as { items: unknown }).items)
  ) {
    return (raw as { items: unknown[] }).items.map(parseActionLogWithSync);
  }
  return [];
}

function buildDefaultConfigFromSpec(
  spec: OperatorSpecDto
): Record<string, unknown> {
  const cfg: Record<string, unknown> = {};
  const props = spec.config_schema.properties ?? {};
  for (const [key, propSpec] of Object.entries(props)) {
    if (propSpec.default !== undefined) {
      cfg[key] = structuredClone(propSpec.default);
    }
  }
  return cfg;
}

function generateUniqueNodeId(
  kind: FlowOperator,
  existingNodes: readonly FlowNodeDef[]
): string {
  const existing = new Set(existingNodes.map((n) => n.id));
  const base = kind
    .toLowerCase()
    .replace(/[^a-z0-9_]/g, "_")
    .replace(/^[^a-z]+/, "n_")
    .slice(0, 24);
  let idx = 1;
  while (idx < 999) {
    const candidate = `${base}_${idx}`.slice(0, 32);
    if (!existing.has(candidate)) {
      return candidate;
    }
    idx += 1;
  }
  return `node_${Date.now() % 100000}`;
}

export function AxFlowPage() {
  const { isZh, tx, tEnum } = useI18n();
  const [searchParams] = useSearchParams();
  const tabParam = (searchParams.get("tab") ?? "").trim().toLowerCase();
  const isLegacyAlertsRedirect =
    tabParam === "alerts" || tabParam === "rules";
  const { me, can } = usePrincipal();
  const canEdit = can("FLOW_EDIT");
  const canRun = can("FLOW_RUN");

  const [operators, setOperators] = useState<OperatorSpecDto[]>([
    ...FALLBACK_OPERATOR_SPECS,
  ]);
  const [tenantId, setTenantId] = useState(me?.tenant_id || "default");
  const [flows, setFlows] = useState<FlowRecord[]>([]);
  const [selectedFlowId, setSelectedFlowId] = useState<string | null>(null);

  // Create flow modal state
  const [createOpen, setCreateOpen] = useState(false);
  const [newFlowName, setNewFlowName] = useState("");
  const [newFlowDesc, setNewFlowDesc] = useState("");
  const [newFlowSlug, setNewFlowSlug] = useState("");
  const [creating, setCreating] = useState(false);
  const [confirmDeleteFlow, setConfirmDeleteFlow] = useState(false);

  // Draft DAG editing state
  const [draftName, setDraftName] = useState("");
  const [draftDesc, setDraftDesc] = useState("");
  const [draftSlug, setDraftSlug] = useState<string | null>(null);
  const [draftNodes, setDraftNodes] = useState<FlowNodeDef[]>([]);
  const [draftEdges, setDraftEdges] = useState<FlowEdgeDef[]>([]);
  const [draftTrigger, setDraftTrigger] =
    useState<TriggerCfg>(DEFAULT_TRIGGER_CFG);
  const [draftIssues, setDraftIssues] = useState<FlowIssue[]>([]);
  const [isDirty, setIsDirty] = useState(false);

  const flowHistory = useCanvasHistory<FlowGraphDef>({
    currentDoc: { nodes: draftNodes, edges: draftEdges },
    enabled: !isLegacyAlertsRedirect && canEdit,
    limit: 50,
    onApplySnapshot: (snap) => {
      setDraftNodes(snap.nodes);
      setDraftEdges(snap.edges);
      setIsDirty(true);
    },
  });
  const resetFlowHistoryRef = useRef(flowHistory.resetHistory);
  resetFlowHistoryRef.current = flowHistory.resetHistory;
  const recordFlowHistoryRef = useRef(flowHistory.recordDoc);
  recordFlowHistoryRef.current = flowHistory.recordDoc;

  const commitGraphMutation = useCallback(
    (
      computeNext: (prev: FlowGraphDef) => FlowGraphDef,
      selectAfter?: { nodeId?: string | null; edgeIndex?: number | null }
    ) => {
      const next = computeNext({ nodes: draftNodes, edges: draftEdges });
      setDraftNodes(next.nodes);
      setDraftEdges(next.edges);
      recordFlowHistoryRef.current(next);
      if (selectAfter?.nodeId !== undefined) {
        setSelectedNodeId(selectAfter.nodeId);
      }
      if (selectAfter?.edgeIndex !== undefined) {
        setSelectedEdgeIndex(selectAfter.edgeIndex);
      }
      setIsDirty(true);
    },
    [draftEdges, draftNodes]
  );

  // Selection, Inspector & Trigger Popover state
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [selectedEdgeIndex, setSelectedEdgeIndex] = useState<number | null>(
    null
  );
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("node");
  const [triggerPopoverOpen, setTriggerPopoverOpen] = useState(false);

  // Versions & Deployments state
  const [versions, setVersions] = useState<FlowVersionRecord[]>([]);
  const [deployments, setDeployments] = useState<FlowDeploymentRecord[]>([]);
  const [saving, setSaving] = useState(false);
  const [validating, setValidating] = useState(false);
  const [publishing, setPublishing] = useState(false);
  const [deployingEnv, setDeployingEnv] = useState<Environment | null>(null);

  // Runs & Collapsible IDE Run Monitor state
  const [runEnvironment, setRunEnvironment] = useState<Environment>("TEST");
  const [startingRun, setStartingRun] = useState(false);
  const [runs, setRuns] = useState<FlowRunRecord[]>([]);
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [activeRunDetail, setActiveRunDetail] =
    useState<FlowRunRecord | null>(null);
  const [runSteps, setRunSteps] = useState<FlowStepRecord[]>([]);
  const [runActions, setRunActions] = useState<ActionLogRecord[]>([]);
  // Collapsed 34px IDE status bar by default; auto-expands on run trigger
  const [runDockCollapsed, setRunDockCollapsed] = useState<boolean>(true);
  const [paletteOpen, setPaletteOpen] = useState<boolean>(true);
  const [inspectorOpen, setInspectorOpen] = useState<boolean>(true);
  const [isCanvasFullscreen, setIsCanvasFullscreen] = useState<boolean>(false);
  const [fsInspectorCollapsed, setFsInspectorCollapsed] =
    useState<boolean>(false);

  useEffect(() => {
    if (!isCanvasFullscreen) return;
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") setIsCanvasFullscreen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isCanvasFullscreen]);

  // Global Approvals Drawer state
  const [approvalDrawerOpen, setApprovalDrawerOpen] = useState(
    () => tabParam === "approvals"
  );
  const [approvals, setApprovals] = useState<ApprovalRecord[]>([]);
  const [approvalStatusFilter, setApprovalStatusFilter] = useState<
    ApprovalStatus | "ALL"
  >("PENDING");
  const [approvalMineOnly, setApprovalMineOnly] = useState(true);
  const [decidingApprovalId, setDecidingApprovalId] = useState<string | null>(
    null
  );

  // Action Logs & External Sync Retry Drawer state
  const [actionLogsDrawerOpen, setActionLogsDrawerOpen] = useState(
    () => tabParam === "actions"
  );
  const [globalActionLogs, setGlobalActionLogs] = useState<ActionLogRecord[]>(
    []
  );
  const [retryingSyncId, setRetryingSyncId] = useState<number | null>(null);

  useEffect(() => {
    if (tabParam === "runs") {
      setRunDockCollapsed(false);
    } else if (tabParam === "approvals") {
      setApprovalDrawerOpen(true);
    }
  }, [tabParam]);

  // Feedback banners
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const hydrateDraftFromFlow = useCallback((flow: FlowRecord) => {
    setDraftName(flow.name);
    setDraftDesc(flow.description);
    setDraftSlug(flow.slug ?? null);
    setDraftNodes(flow.nodes);
    setDraftEdges(flow.edges);
    resetFlowHistoryRef.current({ nodes: flow.nodes, edges: flow.edges });
    setDraftTrigger(flow.trigger_cfg);
    setDraftIssues(flow.issues);
    setIsDirty(false);
    setConfirmDeleteFlow(false);
    setSelectedNodeId(flow.nodes[0]?.id ?? null);
    setSelectedEdgeIndex(null);
  }, []);

  const loadApprovals = useCallback(async () => {
    try {
      const res = await axflowApi.listApprovals({
        status:
          approvalStatusFilter === "ALL" ? undefined : approvalStatusFilter,
        mine: approvalMineOnly ? true : undefined,
      });
      setApprovals(res.items);
    } catch {
      // ignore offline
    }
  }, [approvalStatusFilter, approvalMineOnly]);

  const loadFlowVersionsAndRuns = useCallback(
    async (flowId: string, preferredRunId?: string | null) => {
      try {
        const [verRes, runsRes] = await Promise.all([
          axflowApi.listVersions(flowId),
          axflowApi.listRuns(flowId),
        ]);
        setVersions(verRes.items);
        setDeployments(verRes.deployments);
        setRuns(runsRes.items);

        const nextRunId =
          preferredRunId !== undefined
            ? preferredRunId
            : (runsRes.items[0]?.id ?? null);
        setSelectedRunId(nextRunId);
        if (!nextRunId) {
          setActiveRunDetail(null);
          setRunSteps([]);
          setRunActions([]);
        }
      } catch {
        setVersions([]);
        setDeployments([]);
        setRuns([]);
      }
    },
    []
  );

  const loadGlobalActionLogs = useCallback(async () => {
    try {
      const items = await fetchActionLogsPreservingSync({ limit: 50 });
      setGlobalActionLogs(items);
    } catch {
      // ignore offline
    }
  }, []);

  const refreshRunTelemetry = useCallback(
    async (runId: string, fallbackList?: FlowRunRecord[]) => {
      try {
        const [detail, stepsRes, actionItems] = await Promise.all([
          axflowApi.getRun(runId),
          axflowApi.listRunSteps(runId),
          fetchActionLogsPreservingSync({ run_id: runId }),
        ]);

        if (detail.id === runId) {
          setActiveRunDetail(detail);
          setRuns((prev) => {
            const exists = prev.some((r) => r.id === runId);
            if (!exists) return [detail, ...prev];
            return prev.map((r) => (r.id === runId ? detail : r));
          });
        } else if (fallbackList) {
          const matched = fallbackList.find((r) => r.id === runId) ?? null;
          if (matched) setActiveRunDetail(matched);
        }

        setRunSteps(stepsRes.items);
        setRunActions(actionItems);
        return detail;
      } catch {
        return null;
      }
    },
    []
  );

  // Initial bootstrap
  useEffect(() => {
    let cancelled = false;
    const bootstrap = async () => {
      try {
        const [ops, flowPage] = await Promise.all([
          axflowApi.listOperators().catch(() => [...FALLBACK_OPERATOR_SPECS]),
          axflowApi.listFlows(),
        ]);
        if (cancelled) return;
        setOperators(ops);
        setFlows(flowPage.items);

        const first = flowPage.items[0] ?? null;
        if (first) {
          setSelectedFlowId(first.id);
          hydrateDraftFromFlow(first);
        }
      } catch {
        // ignore offline
      }

      if (getAccessToken()) {
        try {
          const profile = await fetchMe();
          if (!cancelled && profile.tenant_id) {
            setTenantId(profile.tenant_id);
          }
        } catch {
          // ignore
        }
      }
    };

    void bootstrap();
    return () => {
      cancelled = true;
    };
  }, [hydrateDraftFromFlow]);

  // Reload versions & runs when selected flow changes
  useEffect(() => {
    if (!selectedFlowId) {
      setVersions([]);
      setDeployments([]);
      setRuns([]);
      setSelectedRunId(null);
      setActiveRunDetail(null);
      setRunSteps([]);
      setRunActions([]);
      return;
    }

    let cancelled = false;
    const syncSelectedFlow = async () => {
      try {
        const detail = await axflowApi.getFlow(selectedFlowId);
        if (!cancelled && detail.id === selectedFlowId) {
          setFlows((prev) =>
            prev.map((f) => (f.id === selectedFlowId ? detail : f))
          );
          hydrateDraftFromFlow(detail);
        }
      } catch {
        // keep list item state
      }
      if (!cancelled) {
        await loadFlowVersionsAndRuns(selectedFlowId);
      }
    };

    void syncSelectedFlow();
    return () => {
      cancelled = true;
    };
  }, [selectedFlowId, hydrateDraftFromFlow, loadFlowVersionsAndRuns]);

  useEffect(() => {
    void loadApprovals();
    void loadGlobalActionLogs();
  }, [loadApprovals, loadGlobalActionLogs]);

  useEffect(() => {
    if (!selectedRunId) {
      setActiveRunDetail(null);
      setRunSteps([]);
      setRunActions([]);
      return;
    }
    const listMatch = runs.find((r) => r.id === selectedRunId) ?? null;
    if (listMatch) {
      setActiveRunDetail(listMatch);
    }
    void refreshRunTelemetry(selectedRunId);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedRunId, refreshRunTelemetry]);

  const isRunActive =
    activeRunDetail !== null &&
    (activeRunDetail.status === "PENDING" ||
      activeRunDetail.status === "RUNNING" ||
      activeRunDetail.status === "WAITING_APPROVAL");

  useEffect(() => {
    if (!isRunActive || !selectedRunId) return;
    const timer = window.setInterval(() => {
      void refreshRunTelemetry(selectedRunId);
      void loadApprovals();
    }, 1500);
    return () => window.clearInterval(timer);
  }, [isRunActive, selectedRunId, refreshRunTelemetry, loadApprovals]);

  useEffect(() => {
    if (!triggerPopoverOpen) return;
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") setTriggerPopoverOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [triggerPopoverOpen]);

  const stepStatusByNodeId = useMemo(() => {
    const map: Record<string, NodeStepRuntimeBadge> = {};
    for (const st of runSteps) {
      const prev = map[st.node_id];
      if (!prev || st.attempt >= prev.attempt) {
        let durationMs: number | null = null;
        if (st.started_at && st.finished_at) {
          const diff =
            Date.parse(st.finished_at) - Date.parse(st.started_at);
          if (Number.isFinite(diff) && diff >= 0) {
            durationMs = Math.max(1, diff);
          }
        }
        let outputCount: number | null = null;
        if (st.output && typeof st.output === "object") {
          const outObj = st.output as Record<string, unknown>;
          for (const key of [
            "rows_written",
            "nodes_upserted",
            "row_count",
            "nodes_changed",
            "affected_count",
          ]) {
            if (typeof outObj[key] === "number") {
              outputCount = outObj[key];
              break;
            }
          }
        }
        map[st.node_id] = {
          status: st.status,
          attempt: st.attempt,
          durationMs,
          outputCount,
        };
      }
    }
    return map;
  }, [runSteps]);

  const selectedNode = useMemo(
    () => draftNodes.find((n) => n.id === selectedNodeId) ?? null,
    [draftNodes, selectedNodeId]
  );

  const selectedEdgeObj = useMemo(() => {
    if (selectedEdgeIndex === null) return null;
    const edge = draftEdges[selectedEdgeIndex];
    return edge ? { index: selectedEdgeIndex, edge } : null;
  }, [draftEdges, selectedEdgeIndex]);

  const testDeployment = useMemo(
    () => deployments.find((d) => d.environment === "TEST") ?? null,
    [deployments]
  );
  const prodDeployment = useMemo(
    () => deployments.find((d) => d.environment === "PROD") ?? null,
    [deployments]
  );

  const pendingApprovalsCount = useMemo(
    () => approvals.filter((a) => a.status === "PENDING").length,
    [approvals]
  );

  // Handlers: Flow CRUD
  const handleSelectFlowId = (nextId: string) => {
    if (nextId === selectedFlowId) return;
    setError(null);
    setNotice(null);
    setSelectedFlowId(nextId);
    const found = flows.find((f) => f.id === nextId);
    if (found) {
      hydrateDraftFromFlow(found);
    }
  };

  const handleCreateFlow = async () => {
    if (!canEdit) return;
    const trimmed = newFlowName.trim();
    if (!trimmed) return;
    setCreating(true);
    setError(null);
    setNotice(null);
    try {
      const starterNodes: FlowNodeDef[] = [
        {
          id: "ingest_source",
          kind: "SOURCE_INGEST",
          label: tx("数据源同步入湖", "Sync Source Dataset"),
          config: { dataset_id: "", wait: true, timeout_s: 300 },
          retry: { ...DEFAULT_RETRY_POLICY },
          timeout_s: 600,
          on_failure: "FAIL_RUN",
          join: "ALL_SUCCESS",
          pos: { x: 80, y: 144 },
        },
        {
          id: "transform_check",
          kind: "SQL_TRANSFORM",
          label: tx("SQL 变换与核验", "SQL Transform & Check"),
          config: { sql: "SELECT 1 AS n", max_rows: 100 },
          retry: { ...DEFAULT_RETRY_POLICY },
          timeout_s: 600,
          on_failure: "FAIL_RUN",
          join: "ALL_SUCCESS",
          pos: { x: 368, y: 144 },
        },
      ];
      const starterEdges: FlowEdgeDef[] = [
        { from: "ingest_source", to: "transform_check", when: null },
      ];

      const created = await axflowApi.createFlow({
        name: trimmed,
        description:
          newFlowDesc.trim() ||
          tx("有向无环图编排流水线", "Directed acyclic pipeline"),
        slug: newFlowSlug.trim() || undefined,
        nodes: starterNodes,
        edges: starterEdges,
        trigger_cfg: { ...DEFAULT_TRIGGER_CFG },
      });

      const refreshed = await axflowApi.listFlows();
      const list =
        refreshed.items.length > 0 ? refreshed.items : [created, ...flows];
      setFlows(list);
      const target = list.find((f) => f.id === created.id) ?? created;
      setSelectedFlowId(target.id);
      hydrateDraftFromFlow(target);
      setNewFlowName("");
      setNewFlowDesc("");
      setNewFlowSlug("");
      setCreateOpen(false);
      setNotice(
        tx(
          `已创建流水线草稿「${target.name}」`,
          `Created pipeline draft "${target.name}"`
        )
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setCreating(false);
    }
  };

  const handleDeleteCurrentFlow = async () => {
    if (!selectedFlowId || !canEdit) return;
    setError(null);
    setNotice(null);
    setConfirmDeleteFlow(false);
    try {
      await axflowApi.deleteFlow(selectedFlowId);
      const remaining = flows.filter((f) => f.id !== selectedFlowId);
      setFlows(remaining);
      const next = remaining[0] ?? null;
      setSelectedFlowId(next?.id ?? null);
      if (next) {
        hydrateDraftFromFlow(next);
      } else {
        setDraftNodes([]);
        setDraftEdges([]);
        setDraftName("");
        setDraftDesc("");
      }
      setNotice(tx("已删除流水线", "Pipeline deleted"));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  // Handlers: Canvas & Node Editing
  const buildNewOperatorNode = useCallback(
    (
      spec: OperatorSpecDto,
      existing: readonly FlowNodeDef[],
      explicitPos?: { x: number; y: number }
    ): FlowNodeDef => {
      const newId = generateUniqueNodeId(spec.kind, existing);
      const pos = explicitPos ?? {
        x: 80 + (existing.length % 4) * 272,
        y: 128 + Math.floor(existing.length / 4) * 160,
      };
      return {
        id: newId,
        kind: spec.kind,
        label: resolveOperatorTitle(spec, isZh),
        config: buildDefaultConfigFromSpec(spec),
        retry: { ...DEFAULT_RETRY_POLICY },
        timeout_s: 600,
        on_failure: "FAIL_RUN",
        join: "ALL_SUCCESS",
        pos,
      };
    },
    [isZh]
  );

  const addOperatorNode = useCallback(
    (spec: OperatorSpecDto, explicitPos?: { x: number; y: number }) => {
      if (!canEdit) return;
      const newNode = buildNewOperatorNode(spec, draftNodes, explicitPos);
      commitGraphMutation(
        (prev) => ({
          nodes: [...prev.nodes, newNode],
          edges: prev.edges,
        }),
        { nodeId: newNode.id, edgeIndex: null }
      );
      setTriggerPopoverOpen(false);
      setInspectorTab("node");
    },
    [buildNewOperatorNode, canEdit, commitGraphMutation, draftNodes]
  );

  const handleDropOperator = useCallback(
    (kind: FlowOperator, pos: { x: number; y: number }) => {
      const spec =
        operators.find((o) => o.kind === kind) ??
        FALLBACK_OPERATOR_SPECS.find((o) => o.kind === kind);
      if (spec) {
        addOperatorNode(spec, pos);
      }
    },
    [operators, addOperatorNode]
  );

  const handleSpliceOperatorOnEdge = useCallback(
    (
      edgeIndex: number,
      kind: FlowOperator,
      pos?: { x: number; y: number }
    ) => {
      if (!canEdit) return;
      const spec =
        operators.find((o) => o.kind === kind) ??
        FALLBACK_OPERATOR_SPECS.find((o) => o.kind === kind);
      if (!spec) return;
      const newNode = buildNewOperatorNode(spec, draftNodes, pos);
      commitGraphMutation(
        (prev) =>
          spliceNodeIntoFlowEdge(prev.nodes, prev.edges, edgeIndex, newNode),
        { nodeId: newNode.id, edgeIndex: null }
      );
      setTriggerPopoverOpen(false);
      setInspectorTab("node");
    },
    [buildNewOperatorNode, canEdit, commitGraphMutation, draftNodes, operators]
  );

  const handleCreateAndConnectOperator = useCallback(
    (
      fromNodeId: string,
      kind: FlowOperator,
      pos: { x: number; y: number }
    ) => {
      if (!canEdit) return;
      const spec =
        operators.find((o) => o.kind === kind) ??
        FALLBACK_OPERATOR_SPECS.find((o) => o.kind === kind);
      if (!spec) return;
      const newNode = buildNewOperatorNode(spec, draftNodes, pos);
      commitGraphMutation(
        (prev) => ({
          nodes: [...prev.nodes, newNode],
          edges: [
            ...prev.edges,
            { from: fromNodeId, to: newNode.id, when: null },
          ],
        }),
        { nodeId: newNode.id, edgeIndex: null }
      );
      setTriggerPopoverOpen(false);
      setInspectorTab("node");
    },
    [buildNewOperatorNode, canEdit, commitGraphMutation, draftNodes, operators]
  );

  const handleUpdateNodePos = useCallback(
    (nodeId: string, pos: { x: number; y: number }) => {
      commitGraphMutation((prev) => ({
        nodes: prev.nodes.map((n) => (n.id === nodeId ? { ...n, pos } : n)),
        edges: prev.edges,
      }));
    },
    [commitGraphMutation]
  );

  const handleApplyLayout = useCallback(
    (positions: Record<string, { x: number; y: number }>) => {
      commitGraphMutation((prev) => ({
        nodes: prev.nodes.map((n) =>
          positions[n.id] ? { ...n, pos: positions[n.id] } : n
        ),
        edges: prev.edges,
      }));
    },
    [commitGraphMutation]
  );

  const handleConnectNodes = useCallback(
    (from: string, to: string, when?: string | null) => {
      if (!from || !to || from === to) return;
      commitGraphMutation((prev) => {
        const exists = prev.edges.some(
          (e) => e.from === from && e.to === to
        );
        if (exists) return prev;
        return {
          nodes: prev.nodes,
          edges: [...prev.edges, { from, to, when: when ?? null }],
        };
      });
    },
    [commitGraphMutation]
  );

  const handleUpdateNode = useCallback(
    (updated: FlowNodeDef) => {
      commitGraphMutation((prev) => ({
        nodes: prev.nodes.map((n) => (n.id === updated.id ? updated : n)),
        edges: prev.edges,
      }));
    },
    [commitGraphMutation]
  );

  const handleDeleteNode = useCallback(
    (nodeId: string) => {
      commitGraphMutation(
        (prev) => ({
          nodes: prev.nodes.filter((n) => n.id !== nodeId),
          edges: prev.edges.filter(
            (e) => e.from !== nodeId && e.to !== nodeId
          ),
        }),
        { nodeId: null }
      );
    },
    [commitGraphMutation]
  );

  const handleUpdateEdge = useCallback(
    (edgeIndex: number, updated: FlowEdgeDef) => {
      commitGraphMutation((prev) => ({
        nodes: prev.nodes,
        edges: prev.edges.map((e, idx) => (idx === edgeIndex ? updated : e)),
      }));
    },
    [commitGraphMutation]
  );

  const handleDeleteEdge = useCallback(
    (edgeIndex: number) => {
      commitGraphMutation(
        (prev) => ({
          nodes: prev.nodes,
          edges: prev.edges.filter((_, idx) => idx !== edgeIndex),
        }),
        { edgeIndex: null }
      );
    },
    [commitGraphMutation]
  );

  // Handlers: Save / Validate / Publish / Deploy
  const handleSaveDraft = async (): Promise<boolean> => {
    if (!selectedFlowId || !canEdit) return false;
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      const updated = await axflowApi.updateFlow(selectedFlowId, {
        name: draftName,
        description: draftDesc,
        slug: draftSlug ?? "",
        nodes: draftNodes,
        edges: draftEdges,
        trigger_cfg: draftTrigger,
      });
      if (updated.id) {
        setFlows((prev) =>
          prev.map((f) => (f.id === selectedFlowId ? updated : f))
        );
        setDraftIssues(updated.issues);
      }
      setIsDirty(false);
      setNotice(tx("草稿已保存", "Draft saved"));
      return true;
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      return false;
    } finally {
      setSaving(false);
    }
  };

  const handleValidateDraft = async () => {
    if (!selectedFlowId) return;
    setValidating(true);
    setError(null);
    try {
      if (isDirty && canEdit) {
        const ok = await handleSaveDraft();
        if (!ok) return;
      }
      const res = await axflowApi.validateFlow(selectedFlowId);
      setDraftIssues(res.issues);
      setNotice(
        res.valid
          ? tx("静态校验通过", "Static validation passed")
          : tx(
              `静态校验发现 ${res.issues.length} 项问题`,
              `Validation found ${res.issues.length} issues`
            )
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setValidating(false);
    }
  };

  const handlePublishVersion = async (note: string) => {
    if (!selectedFlowId) return;
    setPublishing(true);
    setError(null);
    setNotice(null);
    try {
      if (isDirty && canEdit) {
        const saved = await handleSaveDraft();
        if (!saved) return;
      }
      const ver = await axflowApi.publishVersion(selectedFlowId, { note });
      await loadFlowVersionsAndRuns(selectedFlowId, selectedRunId);
      setNotice(
        tx(`已发布版本 v${ver.version}`, `Published version v${ver.version}`)
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setPublishing(false);
    }
  };

  const handleDeployVersion = async (
    environment: Environment,
    version: number
  ) => {
    if (!selectedFlowId) return;
    setDeployingEnv(environment);
    setError(null);
    setNotice(null);
    try {
      await axflowApi.deployFlow(selectedFlowId, { environment, version });
      const verRes = await axflowApi.listVersions(selectedFlowId);
      setVersions(verRes.items);
      setDeployments(verRes.deployments);
      setNotice(
        tx(
          `已将 v${version} 部署至 ${environment} 环境`,
          `Deployed v${version} to ${environment}`
        )
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeployingEnv(null);
    }
  };

  // Handlers: Runs & Approvals
  const handleStartRun = async (req?: StartFlowRunRequest) => {
    if (!selectedFlowId || !canRun) return;
    setStartingRun(true);
    setRunDockCollapsed(false);
    setError(null);
    setNotice(null);
    try {
      const effectiveReq: StartFlowRunRequest = {
        environment: req?.environment ?? runEnvironment,
        version: req?.version,
        payload: req?.payload ?? {},
        idempotency_key: req?.idempotency_key,
      };
      const started = await axflowApi.startRun(selectedFlowId, effectiveReq);
      const runsRes = await axflowApi.listRuns(selectedFlowId);
      setRuns(runsRes.items);

      const runId = started.run_id || runsRes.items[0]?.id || null;
      let detail: FlowRunRecord | null = null;
      if (runId) {
        setSelectedRunId(runId);
        detail = await refreshRunTelemetry(runId, runsRes.items);
      }
      await loadApprovals();
      if (
        detail?.status === "WAITING_APPROVAL" ||
        runsRes.items.find((r) => r.id === runId)?.status === "WAITING_APPROVAL"
      ) {
        setApprovalDrawerOpen(true);
      }
      setNotice(
        started.existing
          ? tx(
              `命中幂等键，复用运行 #${started.run_id.slice(0, 8)}`,
              `Reused idempotent run #${started.run_id.slice(0, 8)}`
            )
          : tx(
              `已启动 ${effectiveReq.environment} 运行 #${started.run_id.slice(0, 8)}`,
              `Started ${effectiveReq.environment} run #${started.run_id.slice(0, 8)}`
            )
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setStartingRun(false);
    }
  };

  const handleCancelRun = async (runId: string) => {
    if (!canRun) return;
    setError(null);
    try {
      const canceled = await axflowApi.cancelRun(runId);
      setActiveRunDetail(canceled);
      await refreshRunTelemetry(runId);
      if (selectedFlowId) {
        const runsRes = await axflowApi.listRuns(selectedFlowId);
        setRuns(runsRes.items);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRetryRun = async (runId: string) => {
    if (!canRun) return;
    setError(null);
    try {
      const retried = await axflowApi.retryRun(runId);
      setActiveRunDetail(retried);
      await refreshRunTelemetry(runId);
      if (selectedFlowId) {
        const runsRes = await axflowApi.listRuns(selectedFlowId);
        setRuns(runsRes.items);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDecideApproval = async (
    approvalId: string,
    decision: ApprovalDecision,
    comment: string
  ) => {
    setDecidingApprovalId(approvalId);
    setError(null);
    setNotice(null);
    try {
      await axflowApi.decideApproval(approvalId, { decision, comment });
      await loadApprovals();
      if (selectedRunId) {
        await refreshRunTelemetry(selectedRunId);
      }
      if (selectedFlowId) {
        const runsRes = await axflowApi.listRuns(selectedFlowId);
        setRuns(runsRes.items);
      }
      setNotice(
        decision === "APPROVE"
          ? tx("审批已通过，下游步骤继续推进", "Approval granted")
          : tx("已驳回该审批门禁", "Approval rejected")
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setDecidingApprovalId(null);
    }
  };

  const handleRetryActionSync = async (actionLogId: number) => {
    if (!canRun || retryingSyncId !== null) return;
    setRetryingSyncId(actionLogId);
    setError(null);
    setNotice(null);
    try {
      await retryActionSync(actionLogId);
      await loadGlobalActionLogs();
      if (selectedRunId) {
        await refreshRunTelemetry(selectedRunId);
      }
      setNotice(tx("已触发外部同步重试", "Triggered external sync retry"));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setRetryingSyncId(null);
    }
  };

  const failedSyncCount = useMemo(
    () =>
      globalActionLogs.filter((a) => a.sync_status === "EXT_SYNC_FAILED")
        .length,
    [globalActionLogs]
  );

  const flowCanvasSurface = (
    <FlowCanvas
      flowId={selectedFlowId ?? "draft"}
      nodes={draftNodes}
      edges={draftEdges}
      operators={operators}
      issues={draftIssues}
      stepStatusByNodeId={stepStatusByNodeId}
      selectedNodeId={selectedNodeId}
      selectedEdgeIndex={selectedEdgeIndex}
      canUndo={flowHistory.canUndo}
      canRedo={flowHistory.canRedo}
      onUndo={() => {
        flowHistory.undo();
      }}
      onRedo={() => {
        flowHistory.redo();
      }}
      onSelectNode={(id) => {
        setSelectedNodeId(id);
        if (id) {
          setTriggerPopoverOpen(false);
          setInspectorTab("node");
        }
      }}
      onSelectEdge={(idx) => {
        setSelectedEdgeIndex(idx);
        if (idx !== null) {
          setTriggerPopoverOpen(false);
          setInspectorTab("node");
        }
      }}
      onUpdateNodePos={handleUpdateNodePos}
      onApplyLayout={handleApplyLayout}
      onConnectNodes={handleConnectNodes}
      onUpdateEdge={handleUpdateEdge}
      onDeleteEdge={handleDeleteEdge}
      onDropOperator={handleDropOperator}
      onSpliceOperatorOnEdge={handleSpliceOperatorOnEdge}
      onCreateAndConnectOperator={handleCreateAndConnectOperator}
      isFullscreen={isCanvasFullscreen}
      onToggleFullscreen={() => setIsCanvasFullscreen((v) => !v)}
    />
  );

  const flowCanvasElement = (
    <div className="relative flex-1 min-w-0 min-h-0 flex h-full">
      {flowCanvasSurface}
      {!isCanvasFullscreen && (
        <>
          <CanvasEdgeToggle
            side="left"
            open={paletteOpen}
            topOffsetClass="top-14"
            collapsedLabel={tx("算子", "Ops")}
            label={
              paletteOpen
                ? tx("收起算子库", "Collapse operators")
                : tx("展开算子库", "Expand operators")
            }
            testId="axflow-palette-edge-toggle-btn"
            onToggle={() => setPaletteOpen((v) => !v)}
          />
          <CanvasEdgeToggle
            side="right"
            open={inspectorOpen}
            topOffsetClass="top-14"
            collapsedLabel={tx("配置", "Config")}
            label={
              inspectorOpen
                ? tx("收起节点配置", "Collapse config")
                : tx("展开节点配置", "Expand config")
            }
            testId="axflow-inspector-edge-toggle-btn"
            onToggle={() => setInspectorOpen((v) => !v)}
          />
        </>
      )}
    </div>
  );

  const flowInspectorInner = (
    <>
      <Tabs<InspectorTab>
        className="shrink-0"
        value={inspectorTab}
        onChange={(tab) => {
          setTriggerPopoverOpen(false);
          setInspectorTab(tab);
        }}
        items={[
          {
            key: "node",
            label: tx("节点配置", "Step Config"),
            icon: <Settings2 className="h-3.5 w-3.5" />,
            testId: "inspector-tab-node",
          },
          {
            key: "version",
            label: tx("版本部署", "Release"),
            icon: <Rocket className="h-3.5 w-3.5" />,
            testId: "inspector-tab-version",
          },
        ]}
      />

      <div className="flex-1 min-h-0 overflow-y-auto pr-0.5">
        {inspectorTab === "node" && (
          <NodeConfigForm
            node={selectedNode}
            allNodes={draftNodes}
            allEdges={draftEdges}
            operators={operators}
            selectedEdge={selectedEdgeObj}
            onChangeNode={handleUpdateNode}
            onDeleteNode={handleDeleteNode}
            onUpdateEdge={handleUpdateEdge}
            onDeleteEdge={handleDeleteEdge}
          />
        )}

        {inspectorTab === "version" && (
          <VersionDeployPanel
            isDirty={isDirty}
            validating={validating}
            publishing={publishing}
            deployingEnv={deployingEnv}
            issues={draftIssues}
            versions={versions}
            deployments={deployments}
            onValidateDraft={() => void handleValidateDraft()}
            onPublishVersion={handlePublishVersion}
            onDeployVersion={handleDeployVersion}
            onFocusNode={(nid) => {
              setSelectedEdgeIndex(null);
              setSelectedNodeId(nid);
              setInspectorTab("node");
            }}
          />
        )}
      </div>
    </>
  );

  if (isLegacyAlertsRedirect) {
    return (
      <Navigate
        to={tabParam === "rules" ? "/alerts?tab=rules" : "/alerts"}
        replace
      />
    );
  }

  return (
    <div
      className={cn(
        "flex flex-1 min-h-0 flex-col gap-2 overflow-hidden",
        isCanvasFullscreen && "fixed inset-0 z-40 bg-background p-2.5 gap-0"
      )}
    >
      {/* Unified Header — Single Source of Save & Run Actions + Global Approval Drawer Entry */}
      {!isCanvasFullscreen && (
        <PageHeader
        className="shrink-0 pb-2"
        title={tx(MODULE_META.axflow.label, MODULE_META.axflow.enLabel)}
        badges={
          <div className="flex items-center gap-2.5 pl-1">
            <StatText
              label={tx("流水线", "Flows")}
              value={flows.length}
            />
          </div>
        }
        actions={
          <>
                <Select
                  data-testid="axflow-flow-select"
                  value={selectedFlowId ?? ""}
                  onChange={(e) => handleSelectFlowId(e.target.value)}
                  disabled={flows.length === 0}
                  className="h-8 w-full sm:w-52 font-medium"
                >
                  {flows.length === 0 ? (
                    <option value="">{tx("暂无流水线", "No pipelines")}</option>
                  ) : (
                    flows.map((f) => (
                      <option key={f.id} value={f.id}>
                        {f.name}
                      </option>
                    ))
                  )}
                </Select>

                {testDeployment && (
                  <Badge variant="neutral" data-testid="axflow-badge-test">
                    TEST v{testDeployment.version}
                  </Badge>
                )}
                {prodDeployment && (
                  <Badge variant="xblue" data-testid="axflow-badge-prod">
                    PROD v{prodDeployment.version}
                  </Badge>
                )}

                <Button
                  type="button"
                  variant="outline"
                  data-testid="open-action-logs-drawer-btn"
                  onClick={() => {
                    setActionLogsDrawerOpen(true);
                    void loadGlobalActionLogs();
                  }}
                >
                  <Send className="h-3.5 w-3.5 text-xblue" />
                  <span>{tx("动作日志", "Action Logs")}</span>
                  {failedSyncCount > 0 && (
                    <Badge variant="danger" data-testid="action-sync-failed-count">
                      {failedSyncCount}
                    </Badge>
                  )}
                </Button>

                <Button
                  type="button"
                  variant="outline"
                  data-testid="open-approval-drawer-btn"
                  onClick={() => setApprovalDrawerOpen(true)}
                >
                  <UserCheck className="h-3.5 w-3.5 text-xblue" />
                  <span>{tx("审批待办", "Approvals")}</span>
                  {pendingApprovalsCount > 0 && (
                    <Badge variant="warning" data-testid="approval-inbox-count">
                      {pendingApprovalsCount}
                    </Badge>
                  )}
                </Button>

                {canEdit && (
                  <Button
                    type="button"
                    variant="outline"
                    data-testid="axflow-new-flow-toggle"
                    onClick={() => setCreateOpen(true)}
                  >
                    <Plus className="h-3.5 w-3.5" />
                    {tx("新建流水线", "New Flow")}
                  </Button>
                )}

                {selectedFlowId && (
                  <>
                    {canEdit && (
                      <Button
                        type="button"
                        variant="outline"
                        data-testid="header-save-flow-btn"
                        disabled={saving}
                        onClick={() => void handleSaveDraft()}
                      >
                        <Save className="h-3.5 w-3.5" />
                        {saving
                          ? tx("保存中…", "Saving…")
                          : tx("保存草稿", "Save Draft")}
                      </Button>
                    )}

                    {canRun && (
                      <div className="flex flex-wrap items-center gap-1 rounded-md border border-border bg-muted/25 p-0.5">
                        <Select
                          data-testid="axflow-run-env-select"
                          value={runEnvironment}
                          onChange={(e) =>
                            setRunEnvironment(e.target.value as Environment)
                          }
                          className="h-7 w-24 px-2 text-[11px] border-0 bg-transparent"
                        >
                          <option value="TEST">{tEnum("TEST")}</option>
                          <option value="PROD">{tEnum("PROD")}</option>
                        </Select>
                        <Button
                          type="button"
                          size="sm"
                          className="h-7 px-3"
                          data-testid="axflow-run-btn"
                          disabled={startingRun}
                          onClick={() => void handleStartRun()}
                        >
                          <Play className="h-3.5 w-3.5" />
                          {startingRun
                            ? tx("启动中…", "Starting…")
                            : tx("运行流水线", "Run Flow")}
                        </Button>
                      </div>
                    )}
                  </>
                )}
              </>
            }
          />
        )}
      {/* Compact Single-Row Flow Metadata + Trigger Popover Strip */}
      {!isCanvasFullscreen && selectedFlowId && (
        <div className="shrink-0 relative rounded-md border border-border bg-card px-3 py-1.5 flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="flex flex-wrap items-center gap-2 flex-1 min-w-0">
            <GitBranch className="h-3.5 w-3.5 text-xblue shrink-0" />
            <Input
              data-testid="flow-draft-name-input"
              value={draftName}
              disabled={!canEdit}
              onChange={(e) => {
                setDraftName(e.target.value);
                setIsDirty(true);
              }}
              className="h-7 w-full sm:w-48 text-xs font-semibold"
            />
            <Input
              data-testid="flow-draft-desc-input"
              value={draftDesc}
              disabled={!canEdit}
              onChange={(e) => {
                setDraftDesc(e.target.value);
                setIsDirty(true);
              }}
              placeholder={tx("流程说明", "Description")}
              className="h-7 flex-1 min-w-[140px] text-xs text-muted-foreground"
            />
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {isDirty && (
              <Badge variant="xblue">{tx("已修改", "Modified")}</Badge>
            )}

            {/* Trigger Configuration Popover (Unified Popover Primitive + Responsive Width) */}
            <Popover
              open={triggerPopoverOpen}
              onOpenChange={setTriggerPopoverOpen}
              align="right"
              contentClassName="w-[min(24rem,calc(100vw-2rem))] p-3.5 space-y-2.5"
              trigger={
                <Button
                  type="button"
                  variant={triggerPopoverOpen ? "primary" : "outline"}
                  size="sm"
                  data-testid="inspector-tab-trigger"
                  aria-expanded={triggerPopoverOpen}
                  onClick={() => setTriggerPopoverOpen((v) => !v)}
                >
                  <Webhook className="h-3.5 w-3.5" />
                  <span>
                    {tx("触发器:", "Trigger:")} {tEnum(draftTrigger.type)}
                  </span>
                </Button>
              }
            >
              <div className="flex items-center justify-between border-b border-border pb-2">
                <span className="font-semibold text-xs flex items-center gap-1.5">
                  <Webhook className="h-3.5 w-3.5 text-xblue" />
                  {tx("流水线触发设置", "Pipeline Trigger")}
                </span>
                <IconButton
                  size="xs"
                  onClick={() => setTriggerPopoverOpen(false)}
                  aria-label={tx("关闭触发器设置", "Close trigger settings")}
                >
                  <X className="h-3.5 w-3.5" />
                </IconButton>
              </div>
              <TriggerEditor
                flowId={selectedFlowId}
                slug={draftSlug}
                triggerCfg={draftTrigger}
                tenantId={tenantId}
                onChangeTrigger={(next) => {
                  setDraftTrigger(next);
                  setIsDirty(true);
                }}
                onChangeSlug={(nextSlug) => {
                  setDraftSlug(nextSlug);
                  setIsDirty(true);
                }}
              />
            </Popover>

            {canEdit &&
              (confirmDeleteFlow ? (
                <div className="flex items-center gap-1">
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    onClick={() => setConfirmDeleteFlow(false)}
                  >
                    {tx("取消", "Cancel")}
                  </Button>
                  <Button
                    type="button"
                    variant="danger"
                    size="sm"
                    data-testid="delete-flow-btn"
                    onClick={() => void handleDeleteCurrentFlow()}
                  >
                    {tx("删除", "Delete")}
                  </Button>
                </div>
              ) : (
                <span className="ml-1 pl-1.5 border-l border-border inline-flex">
                  <Tooltip content={tx("删除流水线", "Delete pipeline")} side="bottom">
                    <IconButton
                      size="sm"
                      className="text-muted-foreground hover:text-[var(--status-err-fg)] hover:bg-[var(--status-err-bg)]"
                      data-testid="delete-flow-btn"
                      aria-label={tx("删除流水线", "Delete pipeline")}
                      onClick={() => setConfirmDeleteFlow(true)}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </IconButton>
                  </Tooltip>
                </span>
              ))}
          </div>
        </div>
      )}

      {/* Error & Notice Alerts */}
      {error && (
        <AlertBanner
          variant="error"
          data-testid="axflow-error-banner"
          className="shrink-0"
          action={
            <button
              type="button"
              onClick={() => setError(null)}
              className="text-current opacity-80 hover:opacity-100 underline cursor-pointer"
            >
              {tx("关闭", "Close")}
            </button>
          }
        >
          <strong className="font-mono-tech">
            {tx("错误：", "Error: ")}
          </strong>
          {error}
        </AlertBanner>
      )}

      {notice && (
        <Card
          data-testid="axflow-notice-banner"
          className="shrink-0 px-3 py-1.5 border-xblue/30 bg-xblue-soft/60 text-xs text-foreground flex items-center justify-between"
        >
          <span>{notice}</span>
          <button
            type="button"
            onClick={() => setNotice(null)}
            className="text-muted-foreground hover:text-foreground cursor-pointer"
          >
            {tx("关闭", "Close")}
          </button>
        </Card>
      )}

      {/* Resizable 100vh 3-Column IDE Workbench OR Immersive Fullscreen Mode (Stable Single Tree to preserve viewport zoom) */}
      <div className="flex flex-1 min-h-0 overflow-hidden relative">
        <ResizableWorkspace
          storageKey="axpoint.layout.flow"
          panes={[
            ...(!isCanvasFullscreen && paletteOpen
              ? [
                  {
                    id: "palette",
                    defaultSize: 15,
                    defaultPx: 210,
                    minSize: 12,
                    minPx: 200,
                    maxSize: 28,
                    handleTestId: "resizable-handle-left",
                    className: "pr-1",
                    children: (
                      <OperatorPalette
                        operators={operators}
                        onAddOperator={(spec) => addOperatorNode(spec)}
                      />
                    ),
                  },
                ]
              : []),
            {
              id: "canvas",
              defaultSize: isCanvasFullscreen
                ? 100
                : 100 - (paletteOpen ? 15 : 0) - (inspectorOpen ? 21 : 0),
              minSize: 30,
              handleTestId: "resizable-handle-right",
              className: isCanvasFullscreen
                ? undefined
                : cn(
                    paletteOpen && inspectorOpen
                      ? "px-0.5"
                      : paletteOpen
                        ? "pl-1"
                        : inspectorOpen
                          ? "pr-1"
                          : undefined
                  ),
              children: flowCanvasElement,
            },
            ...(!isCanvasFullscreen && inspectorOpen
              ? [
                  {
                    id: "inspector",
                    defaultSize: 21,
                    defaultPx: 280,
                    minSize: 16,
                    minPx: 280,
                    maxSize: 42,
                    className: "pl-1",
                    children: (
                      <Card className="w-full h-full min-h-0 p-3 flex flex-col gap-2.5 overflow-hidden">
                        {flowInspectorInner}
                      </Card>
                    ),
                  },
                ]
              : []),
          ]}
        />
        {isCanvasFullscreen &&
          (fsInspectorCollapsed ? (
            <CanvasEdgeToggle
              side="right"
              open={false}
              topOffsetClass="top-14"
              collapsedLabel={tx("配置", "Config")}
              label={tx("展开节点配置", "Expand config")}
              testId="axflow-fs-inspector-expand-btn"
              onToggle={() => setFsInspectorCollapsed(false)}
              className="z-45"
            />
          ) : (
            <Card
              data-testid="axflow-fs-inspector-drawer"
              className="fixed right-4 top-14 bottom-4 z-45 w-[320px] max-w-[calc(100vw-2rem)] p-3 flex flex-col gap-2.5 overflow-hidden backdrop-blur-md bg-card/92 shadow-2xl rounded-xl border border-border"
            >
              <div
                role="button"
                tabIndex={0}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    setFsInspectorCollapsed(true);
                  }
                }}
                onClick={() => setFsInspectorCollapsed(true)}
                className="shrink-0 flex items-center justify-between gap-2 pb-1.5 border-b border-border cursor-pointer select-none hover:opacity-80 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-xblue/45 rounded"
              >
                <span className="inline-flex items-center gap-1.5 text-xs font-semibold">
                  <ChevronsRight className="h-3.5 w-3.5 text-muted-foreground" />
                  {tx("节点配置与发布", "Config & Release")}
                </span>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 px-2 text-[11px]"
                  onClick={(e) => {
                    e.stopPropagation();
                    setIsCanvasFullscreen(false);
                  }}
                >
                  <Minimize2 className="h-3 w-3" />
                  {tx("退出全屏", "Exit")}
                </Button>
              </div>
              {flowInspectorInner}
            </Card>
          ))}
      </div>

      {/* Persistent Sticky Bottom IDE Run Monitor (2 Wide Columns: RunHistory + RunTimeline) */}
      {!isCanvasFullscreen && (
        <Card className="shrink-0 overflow-hidden" data-testid="axflow-run-dock">
        <div
          data-testid="axflow-run-dock-header"
          role="button"
          tabIndex={0}
          aria-expanded={!runDockCollapsed}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              setRunDockCollapsed((v) => !v);
            }
          }}
          onClick={() => setRunDockCollapsed((v) => !v)}
          className="flex flex-wrap items-center justify-between gap-2 bg-muted/25 hover:bg-hover-bg transition-colors px-3 py-1 cursor-pointer select-none focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-xblue/45"
        >
          <div className="flex flex-wrap items-center gap-2 min-w-0 text-xs font-medium">
            <Activity className="h-3.5 w-3.5 text-xblue" />
            <span>{tx("运行监控与步骤时间线", "Run Monitor & Timeline")}</span>
            <span className="font-mono-tech text-[11px] text-muted-foreground tabular-nums">
              ({runs.length})
            </span>
            {activeRunDetail && (
              <span className="inline-flex items-center gap-1.5 pl-1">
                {renderRunStatusBadge(activeRunDetail.status)}
                <span className="font-mono-tech text-[11px] text-muted-foreground">
                  #{activeRunDetail.id.slice(0, 8)}
                </span>
              </span>
            )}
          </div>

          <span className="inline-flex items-center gap-1 h-6 px-2 text-[11px] font-medium text-muted-foreground">
            {runDockCollapsed ? (
              <>
                <ChevronUp className="h-3 w-3" />
                {tx("展开", "Expand")}
              </>
            ) : (
              <>
                <ChevronDown className="h-3 w-3" />
                {tx("收起", "Collapse")}
              </>
            )}
          </span>
        </div>

        {!runDockCollapsed && (
          <div className="border-t border-border p-2.5 h-auto max-h-80 xl:h-64 grid grid-cols-1 xl:grid-cols-12 gap-3 overflow-y-auto xl:overflow-hidden">
            <div className="xl:col-span-4 h-full min-h-0">
              <RunHistory
                runs={runs}
                selectedRunId={selectedRunId}
                onSelectRun={(id) => setSelectedRunId(id)}
                onCancelRun={handleCancelRun}
                onRetryRun={handleRetryRun}
                onRefresh={async () => {
                  if (selectedFlowId) {
                    const runsRes = await axflowApi.listRuns(selectedFlowId);
                    setRuns(runsRes.items);
                  }
                  if (selectedRunId) {
                    await refreshRunTelemetry(selectedRunId);
                  }
                }}
              />
            </div>

            <div className="xl:col-span-8 h-full min-h-0">
              <RunTimeline
                run={activeRunDetail}
                steps={runSteps}
                actions={runActions}
                nodes={draftNodes}
                polling={isRunActive}
                retryingSyncId={retryingSyncId}
                onRetryActionSync={
                  canRun ? (id) => void handleRetryActionSync(id) : undefined
                }
              />
            </div>
          </div>
        )}
        </Card>
      )}

      {/* Action Logs & External Sync Retry Drawer */}
      <Drawer
        open={actionLogsDrawerOpen}
        onClose={() => setActionLogsDrawerOpen(false)}
        widthClass="max-w-2xl"
        testId="axflow-action-logs-drawer"
        title={
          <>
            <Send className="h-4 w-4 text-xblue shrink-0" />
            <span>{tx("动作日志与外部同步", "Action Logs & Sync")}</span>
            <Badge variant={failedSyncCount > 0 ? "danger" : "neutral"}>
              {globalActionLogs.length}
            </Badge>
          </>
        }
      >
        <div className="space-y-3 text-xs">
          <div className="flex items-center justify-between">
            <span className="text-muted-foreground">
              {tx("记录全部动作写回与外部连接器同步状态", "Tracks local writebacks and external sync compensation")}
            </span>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => void loadGlobalActionLogs()}
            >
              <RefreshCw className="h-3.5 w-3.5" />
              {tx("刷新", "Refresh")}
            </Button>
          </div>

          <Card className="overflow-hidden">
            <div className="overflow-x-auto">
              <table className="w-full text-xs border-collapse" data-testid="axflow-action-logs-table">
                <thead>
                  <tr className="border-b border-border bg-muted/40 text-left text-muted-foreground">
                    <th className="px-3 py-2 font-medium">ID</th>
                    <th className="px-3 py-2 font-medium">{tx("动作", "Action")}</th>
                    <th className="px-3 py-2 font-medium">{tx("目标", "Target")}</th>
                    <th className="px-3 py-2 font-medium">{tx("同步状态", "Sync Status")}</th>
                    <th className="px-3 py-2 font-medium text-right">{tx("操作", "Actions")}</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border">
                  {globalActionLogs.length === 0 ? (
                    <tr>
                      <td colSpan={5} className="px-4 py-8 text-center text-muted-foreground">
                        {tx("暂无动作日志", "No action logs")}
                      </td>
                    </tr>
                  ) : (
                    globalActionLogs.map((log) => {
                      const isSyncFailed = log.sync_status === "EXT_SYNC_FAILED";
                      return (
                        <tr key={log.id} data-testid={`axflow-action-row-${log.id}`} className="hover:bg-hover-bg">
                          <td className="px-3 py-2 font-mono-tech tabular-nums">#{log.id}</td>
                          <td className="px-3 py-2">
                            <div className="flex flex-wrap items-center gap-1">
                              <Badge variant={log.status === "DONE" ? "success" : log.status === "FAILED" ? "danger" : "outline"}>
                                {tEnum(log.status)}
                              </Badge>
                              <span>{tEnum(log.action_kind)}</span>
                            </div>
                          </td>
                          <td className="px-3 py-2 font-mono-tech text-[11px] max-w-[180px] truncate" title={log.target}>
                            {log.target}
                          </td>
                          <td className="px-3 py-2">
                            <div className="space-y-0.5">
                              <Badge
                                variant={
                                  isSyncFailed
                                    ? "danger"
                                    : log.sync_status === "SYNCED"
                                      ? "success"
                                      : "outline"
                                }
                                data-testid={`action-sync-status-${log.id}`}
                              >
                                {tEnum(log.sync_status ?? "NOT_APPLICABLE")}
                              </Badge>
                              {log.sync_error && (
                                <div className="text-[10px] text-red-600 dark:text-red-400 truncate max-w-[180px]" title={log.sync_error}>
                                  {log.sync_error}
                                </div>
                              )}
                            </div>
                          </td>
                          <td className="px-3 py-2 text-right whitespace-nowrap">
                            {isSyncFailed && canRun && (
                              <Button
                                type="button"
                                variant="danger"
                                size="sm"
                                disabled={retryingSyncId === log.id}
                                onClick={() => void handleRetryActionSync(log.id)}
                                data-testid={`retry-action-sync-btn-${log.id}`}
                              >
                                <RefreshCw
                                  className={cn(
                                    "h-3 w-3",
                                    retryingSyncId === log.id && "animate-spin"
                                  )}
                                />
                                {tx("重试同步", "Retry")}
                              </Button>
                            )}
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          </Card>
        </div>
      </Drawer>

      {/* Global Pending Approvals Drawer */}
      <Drawer
        open={approvalDrawerOpen}
        onClose={() => setApprovalDrawerOpen(false)}
        widthClass="max-w-lg"
        title={
          <>
            <UserCheck className="h-4 w-4 text-xblue shrink-0" />
            <span>{tx("人工审批待办", "Approval Inbox")}</span>
            <Badge variant={pendingApprovalsCount > 0 ? "warning" : "neutral"}>
              {approvals.length}
            </Badge>
          </>
        }
      >
        <ApprovalInbox
          approvals={approvals}
          statusFilter={approvalStatusFilter}
          mineOnly={approvalMineOnly}
          decidingId={decidingApprovalId}
          onChangeStatusFilter={setApprovalStatusFilter}
          onChangeMineOnly={setApprovalMineOnly}
          onDecide={handleDecideApproval}
          onRefresh={loadApprovals}
        />
      </Drawer>

      {/* Create Pipeline Modal */}
      <Modal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        testId="axflow-create-card"
        maxWidthClass="max-w-md"
        title={tx("新建编排流水线", "New Pipeline")}
        footer={
          <>
            <Button
              type="button"
              variant="outline"
              onClick={() => setCreateOpen(false)}
            >
              {tx("取消", "Cancel")}
            </Button>
            <Button
              type="button"
              data-testid="confirm-create-flow-btn"
              disabled={!newFlowName.trim() || creating}
              onClick={() => void handleCreateFlow()}
            >
              <Plus className="h-3.5 w-3.5" />
              {creating ? tx("创建中…", "Creating…") : tx("创建", "Create")}
            </Button>
          </>
        }
      >
        <div className="space-y-2.5 text-xs">
          <div>
            <label className="block font-medium mb-1">
              {tx("流水线标识", "Pipeline Key")}
            </label>
            <Input
              data-testid="new-flow-name-input"
              placeholder="daily_supply_refresh"
              value={newFlowName}
              onChange={(e) => setNewFlowName(e.target.value)}
              className="h-8 text-xs font-mono-tech"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("业务说明", "Description")}
            </label>
            <Input
              data-testid="new-flow-desc-input"
              placeholder={tx("每日供应链补货巡检", "Daily supply inspection")}
              value={newFlowDesc}
              onChange={(e) => setNewFlowDesc(e.target.value)}
              className="h-8 text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("回调标识", "Webhook Slug")}
            </label>
            <Input
              data-testid="new-flow-slug-input"
              placeholder="daily-supply-hook"
              value={newFlowSlug}
              onChange={(e) => setNewFlowSlug(e.target.value)}
              className="h-8 text-xs font-mono-tech"
            />
          </div>
        </div>
      </Modal>
    </div>
  );
}

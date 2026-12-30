import { useCallback, useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Navigate, useSearchParams } from "react-router";
import { z } from "zod";
import {
  Blocks,
  Bot,
  Check,
  Copy,
  Cpu,
  Globe,
  KeyRound,
  LayoutGrid,
  MessageSquare,
  Plug,
  Radio,
  Trash2,
} from "lucide-react";
import { analyticsApi } from "@/lib/api/analytics";
import { fetchMe } from "@/lib/api/auth";
import type { Permission } from "@/lib/api/enums";
import { xblueApi } from "@/lib/api/xblue";
import {
  createApiToken,
  fetchLlmUsage,
  getUserLlmPreferences,
  listAgents,
  listApiTokens,
  listEndpoints,
  listLlmProviders,
  listMcpClients,
  revokeApiToken,
  type CreateApiTokenResponse,
  type TokenProfile,
} from "@/lib/api/axagent";
import { AgentEditor } from "@/components/axagent/AgentEditor";
import { AppCard } from "@/components/axagent/AppCard";
import { ChatWorkbench } from "@/components/axagent/ChatWorkbench";
import { EndpointList } from "@/components/axagent/EndpointList";
import { ImConnectorPanel } from "@/components/axagent/ImConnectorPanel";
import {
  BUILDER_FORBIDDEN_PROD_PERMISSIONS,
  McpBuilderConfigCard,
} from "@/components/axagent/McpBuilderConfigCard";
import { McpClientForm } from "@/components/axagent/McpClientForm";
import { ProviderTable } from "@/components/axagent/ProviderTable";
import { UserLlmPreferencesBar } from "@/components/axagent/UserLlmPreferencesBar";
import {
  AlertBanner,
  Badge,
  Button,
  Card,
  ConfirmDialog,
  Input,
  Modal,
  PageHeader,
  Select,
  StatusBadge,
  Tabs,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import { MODULE_META } from "@/modules/meta";
import { usePrincipal } from "@/lib/permissions";
import { cn, copyTextToClipboard } from "@/lib/utils";

type AxAgentTabKey =
  | "workbench"
  | "agents"
  | "apps"
  | "endpoints"
  | "providers"
  | "mcp"
  | "im";

const DEFAULT_PAT_SCOPES: readonly Permission[] = [
  "DATA_READ",
  "AGENT_RUN",
  "FLOW_RUN",
  "SIM_RUN",
];

const BUILDER_FORBIDDEN_SET: ReadonlySet<Permission> = new Set(
  BUILDER_FORBIDDEN_PROD_PERMISSIONS
);

export type AxAgentPageSection = "workspace" | "integrations" | "all";

const WORKSPACE_TABS: readonly AxAgentTabKey[] = [
  "workbench",
  "agents",
  "apps",
];
const INTEGRATIONS_TABS: readonly AxAgentTabKey[] = [
  "providers",
  "mcp",
  "endpoints",
  "im",
];

export function AxAgentPage({
  section = "all",
}: {
  readonly section?: AxAgentPageSection;
} = {}) {
  const queryClient = useQueryClient();
  const [searchParams, setSearchParams] = useSearchParams();
  const { tx, tEnum, fmtNum } = useI18n();
  const { canAny } = usePrincipal();
  const canManagePat = canAny(["AGENT_RUN", "AGENT_EDIT", "DATA_READ"]);

  const imBindParam = useMemo(() => {
    const raw = searchParams.get("im_bind")?.trim() ?? "";
    return raw.length > 0 ? raw : null;
  }, [searchParams]);

  const tabParam = useMemo(() => {
    const raw = searchParams.get("tab")?.trim() ?? "";
    const normalized = raw === "models" ? "providers" : raw;
    const valid: readonly AxAgentTabKey[] = [
      "workbench",
      "agents",
      "apps",
      "endpoints",
      "providers",
      "mcp",
      "im",
    ];
    return (valid as readonly string[]).includes(normalized)
      ? (normalized as AxAgentTabKey)
      : null;
  }, [searchParams]);

  const agentParam = useMemo(() => {
    const raw = searchParams.get("agent")?.trim() ?? "";
    return raw.length > 0 ? raw : null;
  }, [searchParams]);

  const defaultTabForSection: AxAgentTabKey =
    section === "integrations" ? "providers" : "workbench";

  const [activeTab, setActiveTab] = useState<AxAgentTabKey>(() => {
    if (imBindParam) return "im";
    if (tabParam) {
      if (section === "workspace" && !WORKSPACE_TABS.includes(tabParam)) {
        return "workbench";
      }
      if (section === "integrations" && !INTEGRATIONS_TABS.includes(tabParam)) {
        return "providers";
      }
      return tabParam;
    }
    return defaultTabForSection;
  });
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(
    () => agentParam
  );

  useEffect(() => {
    if (imBindParam) {
      setActiveTab("im");
      return;
    }
    if (!tabParam) {
      setActiveTab(defaultTabForSection);
      return;
    }
    if (section === "workspace" && WORKSPACE_TABS.includes(tabParam)) {
      setActiveTab(tabParam);
    } else if (
      section === "integrations" &&
      INTEGRATIONS_TABS.includes(tabParam)
    ) {
      setActiveTab(tabParam);
    } else if (section === "all") {
      setActiveTab(tabParam);
    }
  }, [defaultTabForSection, imBindParam, section, tabParam]);

  useEffect(() => {
    if (agentParam) {
      setSelectedAgentId(agentParam);
    }
  }, [agentParam]);

  const handleClearBindToken = useCallback(() => {
    setSearchParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        next.delete("im_bind");
        if (!next.has("tab")) {
          next.set("tab", "im");
        }
        return next;
      },
      { replace: true }
    );
  }, [setSearchParams]);

  // Active testing PAT stored only in memory (never written to localStorage)
  const [activePat, setActivePat] = useState<string | null>(null);
  const [patModalOpen, setPatModalOpen] = useState(false);
  const [patName, setPatName] = useState("");
  const [patDays, setPatDays] = useState("30");
  const [patProfile, setPatProfile] = useState<TokenProfile>("GENERAL");
  const [patWebBaseUrl, setPatWebBaseUrl] = useState(() =>
    typeof window !== "undefined"
      ? window.location.origin
      : "http://127.0.0.1:5173"
  );
  const [patScopes, setPatScopes] = useState<Permission[]>([
    "DATA_READ",
    "AGENT_RUN",
  ]);
  const [creatingPat, setCreatingPat] = useState(false);
  const [issuedPat, setIssuedPat] = useState<CreateApiTokenResponse | null>(
    null
  );
  const [copiedPat, setCopiedPat] = useState(false);
  const [patError, setPatError] = useState<string | null>(null);
  const [confirmRevokeId, setConfirmRevokeId] = useState<string | null>(null);
  const [revokingPat, setRevokingPat] = useState(false);

  // Date range for daily LLM usage table
  const [usageFrom, setUsageFrom] = useState("");
  const [usageTo, setUsageTo] = useState("");

  const meQuery = useQuery({
    queryKey: ["axagent", "me"],
    queryFn: async () => {
      try {
        return await fetchMe();
      } catch {
        return null;
      }
    },
  });

  const agentsQuery = useQuery({
    queryKey: ["axagent", "agents"],
    queryFn: () => listAgents(),
  });

  const endpointsQuery = useQuery({
    queryKey: ["axagent", "endpoints"],
    queryFn: () => listEndpoints(),
  });

  const appEndpointsQuery = useQuery({
    queryKey: ["axagent", "endpoints", "apps"],
    queryFn: () => listEndpoints({ show_as_app: true }),
    enabled: activeTab === "apps",
  });

  const providersQuery = useQuery({
    queryKey: ["axagent", "providers"],
    queryFn: async () => {
      try {
        return await listLlmProviders();
      } catch {
        return [];
      }
    },
  });

  const mcpClientsQuery = useQuery({
    queryKey: ["axagent", "mcp-clients"],
    queryFn: async () => {
      try {
        return await listMcpClients();
      } catch {
        return [];
      }
    },
  });

  const usageQuery = useQuery({
    queryKey: ["axagent", "usage", usageFrom, usageTo],
    queryFn: async () => {
      try {
        return await fetchLlmUsage({
          ...(usageFrom ? { from: usageFrom } : {}),
          ...(usageTo ? { to: usageTo } : {}),
        });
      } catch {
        return [];
      }
    },
    enabled: activeTab === "providers",
  });

  const llmPreferencesQuery = useQuery({
    queryKey: ["axagent", "llm-preferences"],
    queryFn: async () => {
      try {
        return await getUserLlmPreferences();
      } catch {
        return [];
      }
    },
    enabled: activeTab === "providers",
  });

  const patListQuery = useQuery({
    queryKey: ["axagent", "pat-list"],
    queryFn: () => listApiTokens(),
    enabled: patModalOpen,
  });

  const metricNamesQuery = useQuery({
    queryKey: ["axagent", "ref-metrics"],
    queryFn: async () => {
      try {
        const list = await analyticsApi.listMetrics();
        return Array.isArray(list) ? list.map((m) => m.name) : [];
      } catch {
        return [];
      }
    },
    enabled: activeTab === "endpoints",
  });

  const objectTypeNamesQuery = useQuery({
    queryKey: ["axagent", "ref-object-types"],
    queryFn: async () => {
      try {
        const schema = await xblueApi.getSchema();
        return Array.isArray(schema?.node_types)
          ? schema.node_types.map((nt) => nt.name)
          : [];
      } catch {
        return [];
      }
    },
    enabled: activeTab === "endpoints",
  });

  const agentLoadError =
    agentsQuery.error ??
    endpointsQuery.error ??
    appEndpointsQuery.error ??
    patListQuery.error;

  const agents = useMemo(() => agentsQuery.data ?? [], [agentsQuery.data]);
  const endpoints = useMemo(
    () => endpointsQuery.data ?? [],
    [endpointsQuery.data]
  );
  const appEndpoints = useMemo(() => {
    if (appEndpointsQuery.data) {
      return appEndpointsQuery.data;
    }
    return endpoints.filter((e) => e.show_as_app);
  }, [appEndpointsQuery.data, endpoints]);
  const providers = useMemo(
    () => providersQuery.data ?? [],
    [providersQuery.data]
  );
  const mcpClients = useMemo(
    () => mcpClientsQuery.data ?? [],
    [mcpClientsQuery.data]
  );

  const userPermissions = useMemo<Permission[]>(
    () => meQuery.data?.permissions ?? [...DEFAULT_PAT_SCOPES],
    [meQuery.data]
  );

  const prodEndpointsCount = useMemo(
    () => endpoints.filter((e) => e.environment === "PROD").length,
    [endpoints]
  );
  const queryAppsCount = useMemo(
    () => endpoints.filter((e) => e.show_as_app).length,
    [endpoints]
  );

  const refreshAll = useCallback(async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["axagent", "agents"] }),
      queryClient.invalidateQueries({ queryKey: ["axagent", "endpoints"] }),
      queryClient.invalidateQueries({ queryKey: ["axagent", "providers"] }),
      queryClient.invalidateQueries({ queryKey: ["axagent", "llm-preferences"] }),
      queryClient.invalidateQueries({ queryKey: ["axagent", "mcp-clients"] }),
      queryClient.invalidateQueries({ queryKey: ["axagent", "usage"] }),
      queryClient.invalidateQueries({ queryKey: ["axagent", "im-connectors"] }),
      queryClient.invalidateQueries({ queryKey: ["axagent", "im-bindings"] }),
    ]);
  }, [queryClient]);

  const handleChangePatProfile = (next: TokenProfile) => {
    setPatProfile(next);
    if (next === "BUILDER") {
      setPatScopes((prev) => {
        const filtered = prev.filter((p) => !BUILDER_FORBIDDEN_SET.has(p));
        if (filtered.length > 0) return filtered;
        return userPermissions.filter((p) => !BUILDER_FORBIDDEN_SET.has(p));
      });
    }
  };

  const togglePatScope = (perm: Permission) => {
    if (patProfile === "BUILDER" && BUILDER_FORBIDDEN_SET.has(perm)) {
      return;
    }
    setPatScopes((prev) =>
      prev.includes(perm) ? prev.filter((p) => p !== perm) : [...prev, perm]
    );
  };

  const handleIssuePat = async () => {
    if (!canManagePat) return;
    setPatError(null);
    const effectiveScopes =
      patProfile === "BUILDER"
        ? patScopes.filter((p) => !BUILDER_FORBIDDEN_SET.has(p))
        : patScopes;
    const trimmedWebUrl = patWebBaseUrl.trim();
    if (
      trimmedWebUrl.length > 0 &&
      (!(
        trimmedWebUrl.startsWith("http://") ||
        trimmedWebUrl.startsWith("https://")
      ) ||
        /\s/.test(trimmedWebUrl))
    ) {
      setPatError(tx("前端地址格式无效", "Invalid frontend URL"));
      return;
    }

    const patFormSchema = z.object({
      name: z
        .string()
        .trim()
        .min(1, tx("令牌名称不能为空", "Token name is required"))
        .max(64),
      scopes: z
        .array(z.string())
        .min(1, tx("至少勾选一项权限", "At least one scope is required")),
      expires_in_days: z.number().int().min(1).max(365),
    });

    const check = patFormSchema.safeParse({
      name: patName,
      scopes: effectiveScopes,
      expires_in_days: Number(patDays),
    });
    if (!check.success) {
      setPatError(
        check.error.issues[0]?.message ??
          tx("参数校验失败", "Invalid parameters")
      );
      return;
    }

    setCreatingPat(true);
    try {
      const created = await createApiToken({
        name: check.data.name,
        scopes: effectiveScopes,
        expires_in_days: check.data.expires_in_days,
        token_profile: patProfile,
        ...(trimmedWebUrl.length > 0
          ? { web_base_url: trimmedWebUrl.replace(/\/+$/, "") }
          : {}),
      });
      setIssuedPat(created);
      setActivePat(created.token);
      setPatName("");
      await queryClient.invalidateQueries({ queryKey: ["axagent", "pat-list"] });
    } catch (err) {
      setPatError(
        err instanceof Error
          ? err.message
          : tx("签发令牌失败", "Failed to issue token")
      );
    } finally {
      setCreatingPat(false);
    }
  };

  const handleRevokePat = async (id: string) => {
    if (!canManagePat) return;
    setRevokingPat(true);
    setPatError(null);
    try {
      await revokeApiToken(id);
      setConfirmRevokeId(null);
      if (issuedPat?.id === id) {
        setIssuedPat(null);
        setActivePat(null);
      }
      await queryClient.invalidateQueries({ queryKey: ["axagent", "pat-list"] });
    } catch (err) {
      setPatError(
        err instanceof Error
          ? err.message
          : tx("撤销令牌失败", "Failed to revoke token")
      );
    } finally {
      setRevokingPat(false);
    }
  };

  const handleCopyPat = async (token: string) => {
    if (await copyTextToClipboard(token)) {
      setCopiedPat(true);
      setTimeout(() => setCopiedPat(false), 1800);
    }
  };

  const allTabItems = useMemo(
    () => [
      {
        key: "workbench" as const,
        label: tx("工作台", "Workbench"),
        icon: <MessageSquare className="h-3.5 w-3.5" />,
        testId: "axagent-tab-workbench",
      },
      {
        key: "agents" as const,
        label: tx("智能体", "Agents"),
        icon: <Bot className="h-3.5 w-3.5" />,
        count: agents.length,
        testId: "axagent-tab-agents",
      },
      {
        key: "apps" as const,
        label: tx("应用", "Apps"),
        icon: <LayoutGrid className="h-3.5 w-3.5" />,
        count: queryAppsCount,
        testId: "axagent-tab-apps",
      },
      {
        key: "providers" as const,
        label: tx("模型", "Models"),
        icon: <Cpu className="h-3.5 w-3.5" />,
        count: providers.length,
        testId: "axagent-tab-providers",
      },
      {
        key: "mcp" as const,
        label: "MCP",
        icon: <Plug className="h-3.5 w-3.5" />,
        count: mcpClients.length,
        testId: "axagent-tab-mcp",
      },
      {
        key: "endpoints" as const,
        label: tx("发布", "Endpoints"),
        icon: <Globe className="h-3.5 w-3.5" />,
        count: endpoints.length,
        testId: "axagent-tab-endpoints",
      },
      {
        key: "im" as const,
        label: tx("IM 连接", "IM"),
        icon: <Radio className="h-3.5 w-3.5" />,
        testId: "axagent-tab-im",
      },
    ],
    [
      agents.length,
      endpoints.length,
      mcpClients.length,
      providers.length,
      queryAppsCount,
      tx,
    ]
  );

  const tabItems = useMemo(() => {
    if (section === "workspace") {
      return allTabItems.filter((it) => WORKSPACE_TABS.includes(it.key));
    }
    if (section === "integrations") {
      return allTabItems.filter((it) => INTEGRATIONS_TABS.includes(it.key));
    }
    return allTabItems;
  }, [allTabItems, section]);

  if (
    section === "workspace" &&
    (imBindParam || (tabParam && INTEGRATIONS_TABS.includes(tabParam)))
  ) {
    const qs = searchParams.toString();
    return (
      <Navigate to={qs ? `/integrations?${qs}` : "/integrations"} replace />
    );
  }
  if (
    section === "integrations" &&
    tabParam &&
    WORKSPACE_TABS.includes(tabParam)
  ) {
    const qs = searchParams.toString();
    return <Navigate to={qs ? `/agents?${qs}` : "/agents"} replace />;
  }

  const headerTitle =
    section === "integrations"
      ? tx("模型与接口", "Models & APIs")
      : section === "workspace"
        ? tx("智能体", "Agents")
        : tx(MODULE_META.axagent.label, MODULE_META.axagent.enLabel);

  return (
    <div className="space-y-5">
      <PageHeader
        title={
          <span className="inline-flex items-center gap-2">
            <Blocks className="h-4 w-4 text-xblue shrink-0" />
            {headerTitle}
          </span>
        }
        badges={
          section !== "workspace" ? (
            <Badge variant="xblue">
              {tx("生产端点", "Prod")} {fmtNum(prodEndpointsCount, 0)}
            </Badge>
          ) : undefined
        }
        actions={
          canManagePat ? (
            <Button
              type="button"
              variant="outline"
              data-testid="open-pat-modal-btn"
              onClick={() => setPatModalOpen(true)}
            >
              <KeyRound className="h-3.5 w-3.5 text-xblue" />
              {tx("访问令牌", "API Tokens")}
              {activePat ? (
                <span className="h-1.5 w-1.5 rounded-full bg-xblue" />
              ) : null}
            </Button>
          ) : undefined
        }
      />

      {/* Initial Load Failure Banner */}
      {agentLoadError && (
        <AlertBanner
          variant="error"
          data-testid="axagent-load-error-banner"
          action={
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => {
                void agentsQuery.refetch();
                void endpointsQuery.refetch();
                void appEndpointsQuery.refetch();
              }}
            >
              {tx("重试", "Retry")}
            </Button>
          }
        >
          {agentLoadError instanceof Error
            ? agentLoadError.message
            : tx("智能体数据加载失败", "Failed to load agents data")}
        </AlertBanner>
      )}

      {/* Tab Navigation Bar */}
      <Tabs
        items={tabItems}
        value={activeTab}
        onChange={(next) => {
          setActiveTab(next);
          const updated = new URLSearchParams(searchParams);
          if (next === defaultTabForSection) {
            updated.delete("tab");
          } else {
            updated.set("tab", next);
          }
          setSearchParams(updated, { replace: true });
        }}
      />

      {/* Tab Panels */}
      {activeTab === "workbench" ? (
        <ChatWorkbench
          agents={agents}
          selectedAgentId={selectedAgentId}
          onSelectAgentId={setSelectedAgentId}
        />
      ) : activeTab === "agents" ? (
        <AgentEditor
          agents={agents}
          providers={providers}
          endpoints={endpoints}
          mcpClients={mcpClients}
          userPermissions={userPermissions}
          selectedAgentId={selectedAgentId}
          onSelectAgentId={setSelectedAgentId}
          onRefresh={refreshAll}
        />
      ) : activeTab === "apps" ? (
        <div className="space-y-4">
          <div className="flex items-center justify-between">
            <h2 className="text-sm font-semibold">
              {tx("查询即应用", "Query-as-App Gallery")}
            </h2>
            {activePat ? (
              <Badge variant="xblue">
                {tx("已挂载测试令牌", "PAT Active")}
              </Badge>
            ) : null}
          </div>

          {appEndpoints.length === 0 ? (
            <Card className="p-10 text-center text-xs text-muted-foreground">
              {tx("暂无查询应用", "No query apps published")}
            </Card>
          ) : (
            <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-4">
              {appEndpoints.map((ep) => (
                <AppCard key={ep.id} endpoint={ep} activePat={activePat} />
              ))}
            </div>
          )}
        </div>
      ) : activeTab === "endpoints" ? (
        <EndpointList
          endpoints={endpoints}
          agents={agents}
          metricNames={metricNamesQuery.data ?? []}
          objectTypeNames={objectTypeNamesQuery.data ?? []}
          onRefresh={refreshAll}
        />
      ) : activeTab === "providers" ? (
        <div className="space-y-5">
          <UserLlmPreferencesBar
            providers={providers}
            preferences={llmPreferencesQuery.data ?? []}
            onRefresh={refreshAll}
          />
          <ProviderTable
            providers={providers}
            usage={usageQuery.data ?? []}
            usageFrom={usageFrom}
            usageTo={usageTo}
            onChangeUsageRange={(from, to) => {
              setUsageFrom(from);
              setUsageTo(to);
            }}
            onRefresh={refreshAll}
          />
        </div>
      ) : activeTab === "mcp" ? (
        <div className="space-y-6">
          <McpBuilderConfigCard
            canIssueToken={canManagePat}
            userPermissions={userPermissions}
            onTokenIssued={(created) => {
              setActivePat(created.token);
              void queryClient.invalidateQueries({
                queryKey: ["axagent", "pat-list"],
              });
            }}
          />
          <McpClientForm
            mcpClients={mcpClients}
            endpoints={endpoints}
            activePat={activePat}
            onRefresh={refreshAll}
          />
        </div>
      ) : (
        <ImConnectorPanel
          agents={agents}
          currentUserId={meQuery.data?.user_id ?? null}
          bindToken={imBindParam}
          onClearBindToken={handleClearBindToken}
        />
      )}

      {/* Personal Access Token (PAT) Management Modal */}
      <Modal
        open={patModalOpen}
        onClose={() => setPatModalOpen(false)}
        maxWidthClass="max-w-2xl"
        testId="pat-modal"
        closeTestId="close-pat-modal-btn"
        title={
          <>
            <KeyRound className="h-4 w-4 text-xblue shrink-0" />
            <span>{tx("个人访问令牌", "Personal Access Tokens")}</span>
          </>
        }
      >
        {patError ? (
          <div className="rounded-md border border-border bg-muted px-3 py-2 text-foreground">
            {patError}
          </div>
        ) : null}

        {/* Issue PAT Form */}
        <div className="rounded-md border border-border bg-muted/20 p-3.5 space-y-3">
          <div className="font-semibold text-foreground">
            {tx("签发访问令牌", "Issue Token")}
          </div>
          <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
            <div className="space-y-1">
              <label className="text-[11px] text-muted-foreground">
                {tx("令牌档位", "Profile")}
              </label>
              <Select
                data-testid="pat-profile-select"
                aria-label={tx("令牌档位", "Profile")}
                value={patProfile}
                onChange={(e) =>
                  handleChangePatProfile(
                    e.target.value === "BUILDER" ? "BUILDER" : "GENERAL"
                  )
                }
                className="w-full"
              >
                <option value="GENERAL">{tx("通用令牌", "General")}</option>
                <option value="BUILDER">{tx("构建令牌", "Builder")}</option>
              </Select>
            </div>
            <div className="space-y-1">
              <label className="text-[11px] text-muted-foreground">
                {tx("令牌名称", "Token Name")}
              </label>
              <Input
                data-testid="pat-name-input"
                value={patName}
                onChange={(e) => setPatName(e.target.value)}
                placeholder="ci_deploy_token"
                className="h-8 text-xs font-mono-tech"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11px] text-muted-foreground">
                {tx("有效天数", "Validity (days)")}
              </label>
              <Input
                type="number"
                min={1}
                max={365}
                value={patDays}
                onChange={(e) => setPatDays(e.target.value)}
                className="h-8 text-xs font-mono-tech"
              />
            </div>
          </div>

          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("前端地址", "Frontend URL")}
            </label>
            <Input
              data-testid="pat-web-url-input"
              aria-label={tx("前端地址", "Frontend URL")}
              value={patWebBaseUrl}
              onChange={(e) => setPatWebBaseUrl(e.target.value)}
              placeholder="http://127.0.0.1:5173"
              className="h-8 text-xs font-mono-tech"
            />
          </div>

          <div className="space-y-2">
            <div className="text-[11px] text-muted-foreground">
              {tx("权限范围", "Permission Scopes")}
            </div>
            {(
              [
                {
                  label: tx("只读权限", "Read Scopes"),
                  items: userPermissions.filter(
                    (p) => p.endsWith("_READ") || String(p) === "AUDIT_READ"
                  ),
                },
                {
                  label: tx("写入与执行权限", "Write & Execution Scopes"),
                  items: userPermissions.filter(
                    (p) => !(p.endsWith("_READ") || String(p) === "AUDIT_READ")
                  ),
                },
              ] as const
            )
              .filter((group) => group.items.length > 0)
              .map((group) => (
                <div key={group.label} className="space-y-1">
                  <div className="text-[10px] font-medium text-muted-foreground/80">
                    {group.label}
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {group.items.map((perm) => {
                      const forbiddenForBuilder =
                        patProfile === "BUILDER" &&
                        BUILDER_FORBIDDEN_SET.has(perm);
                      return (
                        <label
                          key={perm}
                          title={perm}
                          className={cn(
                            "inline-flex items-center gap-1.5 rounded border border-border bg-background px-2 py-1 text-[11px]",
                            forbiddenForBuilder
                              ? "opacity-45 cursor-not-allowed"
                              : "cursor-pointer"
                          )}
                        >
                          <input
                            type="checkbox"
                            data-testid={`pat-scope-checkbox-${perm}`}
                            disabled={forbiddenForBuilder}
                            checked={
                              !forbiddenForBuilder && patScopes.includes(perm)
                            }
                            onChange={() => togglePatScope(perm)}
                            className="accent-xblue"
                          />
                          <span>{tEnum(perm)}</span>
                        </label>
                      );
                    })}
                  </div>
                </div>
              ))}
          </div>

          <div className="flex justify-end">
            <Button
              type="button"
              data-testid="create-pat-btn"
              disabled={creatingPat}
              onClick={() => void handleIssuePat()}
            >
              {creatingPat
                ? tx("签发中…", "Issuing…")
                : tx("签发令牌", "Issue Token")}
            </Button>
          </div>
        </div>

        {/* One-time Plaintext PAT Reveal */}
        {issuedPat ? (
          <div
            data-testid="pat-issued-banner"
            className="rounded-md border border-xblue/40 bg-xblue-soft/40 p-3.5 space-y-2"
          >
            <div className="font-semibold text-foreground">
              {tx(
                "令牌已生成（仅本次显示明文）",
                "Token issued (plaintext shown once)"
              )}
            </div>
            <div className="flex items-center gap-2">
              <code
                data-testid="pat-plaintext-token"
                className="flex-1 rounded border border-border bg-background px-2.5 py-1.5 font-mono-tech text-[11px] break-all"
              >
                {issuedPat.token}
              </code>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => void handleCopyPat(issuedPat.token)}
              >
                {copiedPat ? (
                  <Check className="h-3.5 w-3.5 text-xblue" />
                ) : (
                  <Copy className="h-3.5 w-3.5" />
                )}
                {tx("复制", "Copy")}
              </Button>
            </div>
          </div>
        ) : null}

        {/* Existing PATs */}
        <div className="space-y-2">
          <div className="font-medium text-foreground">
            {tx("已签发令牌", "Issued Tokens")} (
            {(patListQuery.data ?? []).length})
          </div>
          {(patListQuery.data ?? []).length === 0 ? (
            <p className="text-muted-foreground py-3 text-center border border-dashed border-border rounded-md">
              {tx("暂无访问令牌", "No personal access tokens")}
            </p>
          ) : (
            <div className="space-y-2">
              {(patListQuery.data ?? []).map((tok) => {
                const revoked = Boolean(tok.revoked_at);
                const profileCode = tok.token_profile ?? "GENERAL";
                return (
                  <div
                    key={tok.id}
                    data-testid={`pat-row-${tok.id}`}
                    className="flex items-center justify-between gap-2 rounded-md border border-border bg-background px-3 py-2"
                  >
                    <div className="space-y-0.5 min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-semibold">{tok.name}</span>
                        <span className="font-mono-tech text-[11px] text-muted-foreground">
                          {tok.token_prefix}…
                        </span>
                        <Badge
                          variant={
                            profileCode === "BUILDER" ? "xblue" : "outline"
                          }
                          data-testid={`pat-profile-badge-${tok.id}`}
                        >
                          {tEnum(profileCode)}
                        </Badge>
                        <StatusBadge
                          status={revoked ? "REVOKED" : "ACTIVE"}
                        />
                      </div>
                      <div className="text-[11px] text-muted-foreground truncate">
                        {tok.scopes.length > 0
                          ? tok.scopes.map((s) => tEnum(s)).join(" · ")
                          : tx("继承全部权限", "All permissions")}
                      </div>
                    </div>
                    {!revoked ? (
                      <Button
                        type="button"
                        variant="danger"
                        size="sm"
                        data-testid={`revoke-pat-btn-${tok.id}`}
                        onClick={() => setConfirmRevokeId(tok.id)}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                        {tx("撤销", "Revoke")}
                      </Button>
                    ) : null}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </Modal>

      <ConfirmDialog
        open={Boolean(confirmRevokeId)}
        onClose={() => setConfirmRevokeId(null)}
        onConfirm={() =>
          confirmRevokeId ? void handleRevokePat(confirmRevokeId) : undefined
        }
        loading={revokingPat}
        title={tx("确认撤销访问令牌", "Confirm Token Revocation")}
        description={tx(
          "撤销后使用该令牌的外部脚本、MCP 客户端与 OpenAPI 调用将立即被拒绝。",
          "Revoking this token immediately invalidates external scripts, MCP clients, and OpenAPI callers."
        )}
        confirmLabel={tx("确认撤销", "Revoke")}
      />
    </div>
  );
}

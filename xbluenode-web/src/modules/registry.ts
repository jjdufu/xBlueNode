import { createElement, type ComponentType } from "react";
import {
  LayoutDashboard,
  Cable,
  BookOpen,
  BarChart3,
  Blocks,
  Network,
  Workflow,
  Bell,
  Bot,
  Cpu,
  GitBranch,
  Monitor,
  Settings,
  ShieldCheck,
  ScrollText,
  ServerCog,
} from "lucide-react";
import {
  MODULE_META,
  type NavGroupKey,
  type TabKey,
} from "@/modules/meta";
import { DashboardPage } from "@/pages/DashboardPage";
import { AxHubPage } from "@/pages/AxHubPage";
import { AnalyticsStudioPage } from "@/pages/AnalyticsStudioPage";
import { XBlueStudioPage } from "@/pages/XBlueStudioPage";
import { AxFlowPage } from "@/pages/AxFlowPage";
import { AxAlertsPage } from "@/pages/AxAlertsPage";
import { AxAgentPage } from "@/pages/AxAgentPage";
import { AgentEmbedPage } from "@/pages/AgentEmbedPage";
import { AxSimPage } from "@/pages/AxSimPage";
import { XBlueViewPage } from "@/pages/XBlueViewPage";
import { SharePage } from "@/pages/SharePage";
import { GovernancePage } from "@/pages/GovernancePage";
import { AxGuardPage } from "@/pages/AxGuardPage";
import { AxOpsPage } from "@/pages/AxOpsPage";
import { KnowledgePage } from "@/pages/KnowledgePage";
import { XBlueGraphPage } from "@/pages/XBlueGraphPage";

function AgentsWorkspaceRoute() {
  return createElement<{ section?: "workspace" | "integrations" | "all" }>(
    AxAgentPage,
    { section: "workspace" }
  );
}

function AgentIntegrationsRoute() {
  return createElement<{ section?: "workspace" | "integrations" | "all" }>(
    AxAgentPage,
    { section: "integrations" }
  );
}

function GuardUsersRoute() {
  return createElement<{ group?: "members" | "security" | "audit" }>(
    AxGuardPage,
    { group: "members" }
  );
}

function GuardSecurityRoute() {
  return createElement<{ group?: "members" | "security" | "audit" }>(
    AxGuardPage,
    { group: "security" }
  );
}

function GuardAuditRoute() {
  return createElement<{ group?: "members" | "security" | "audit" }>(
    AxGuardPage,
    { group: "audit" }
  );
}

export type { NavGroupKey, TabKey } from "@/modules/meta";
export { MODULE_META, NAV_GROUPS, useModuleTitle } from "@/modules/meta";

export interface LegacyRedirectSpec {
  readonly from: string;
  readonly toPathname: string;
  readonly defaultQuery: Readonly<Record<string, string>>;
}

/**
 * Legacy URL compatibility map preserving existing bookmarks, deep links, and gate URLs.
 */
export const LEGACY_ROUTE_REDIRECTS: readonly LegacyRedirectSpec[] = [
  { from: "/ingest", toPathname: "/knowledge", defaultQuery: {} },
  { from: "/query", toPathname: "/analytics", defaultQuery: { tab: "ask" } },
  { from: "/governance", toPathname: "/guard", defaultQuery: {} },
];

export interface ModuleRouteSpec {
  key: TabKey;
  path: string;
  subPaths?: string[];
  activeMatchPrefixes?: readonly string[];
  shortZh: string;
  shortEn: string;
  label: string;
  enLabel: string;
  group?: NavGroupKey;
  keywords?: readonly string[];
  icon: typeof LayoutDashboard;
  component: ComponentType;
  public?: boolean;
  sidebarHidden?: boolean;
  wideLayout?: boolean;
  fullBleed?: boolean;
  autoCollapseSidebar?: boolean;
  immersiveQueryParam?: string;
  requiredAnyPermissions?: readonly string[];
  shortcutKey?: string;
}

export const MODULE_REGISTRY: ModuleRouteSpec[] = [
  {
    ...MODULE_META.dashboard,
    path: "/",
    icon: LayoutDashboard,
    component: DashboardPage,
    wideLayout: true,
    shortcutKey: "G O",
  },
  {
    ...MODULE_META.axhub,
    path: "/hub",
    icon: Cable,
    component: AxHubPage,
    wideLayout: true,
    shortcutKey: "G D",
  },
  {
    ...MODULE_META.axingest,
    path: "/knowledge",
    icon: BookOpen,
    component: KnowledgePage,
    wideLayout: true,
    shortcutKey: "G K",
  },
  {
    ...MODULE_META.xbluestudio,
    path: "/studio",
    icon: Blocks,
    component: XBlueStudioPage,
    wideLayout: true,
    fullBleed: true,
    shortcutKey: "G S",
  },
  {
    ...MODULE_META.xbluegraph,
    path: "/graph",
    icon: Network,
    component: XBlueGraphPage,
    wideLayout: true,
    fullBleed: true,
    shortcutKey: "G G",
  },
  {
    ...MODULE_META.axanalytics,
    path: "/analytics",
    icon: BarChart3,
    component: AnalyticsStudioPage,
    wideLayout: true,
    fullBleed: true,
    shortcutKey: "G E",
  },
  {
    ...MODULE_META.axsim,
    path: "/sim",
    icon: GitBranch,
    component: AxSimPage,
    wideLayout: true,
    shortcutKey: "G M",
  },
  {
    ...MODULE_META.axflow,
    path: "/flow",
    icon: Workflow,
    component: AxFlowPage,
    wideLayout: true,
    fullBleed: true,
    autoCollapseSidebar: true,
    shortcutKey: "G F",
  },
  {
    ...MODULE_META.axalerts,
    path: "/alerts",
    icon: Bell,
    component: AxAlertsPage,
    wideLayout: true,
    shortcutKey: "G L",
  },
  {
    ...MODULE_META.xblueview,
    path: "/view",
    subPaths: ["/view/:slug"],
    icon: Monitor,
    component: XBlueViewPage,
    wideLayout: true,
    immersiveQueryParam: "screen",
    shortcutKey: "G V",
  },
  {
    ...MODULE_META.axagent,
    path: "/agents",
    icon: Bot,
    component: AgentsWorkspaceRoute,
    wideLayout: true,
    shortcutKey: "G A",
  },
  {
    ...MODULE_META.axagent,
    path: "/integrations",
    icon: Cpu,
    component: AgentIntegrationsRoute,
    wideLayout: true,
    shortcutKey: "G I",
  },
  {
    ...MODULE_META.governance,
    path: "/settings",
    icon: Settings,
    component: GovernancePage,
    sidebarHidden: true,
    wideLayout: true,
    requiredAnyPermissions: ["GUARD_ADMIN", "AUDIT_READ", "OPS_ADMIN"],
  },
  {
    ...MODULE_META.axguard,
    path: "/guard",
    icon: ShieldCheck,
    component: GuardUsersRoute,
    sidebarHidden: true,
    wideLayout: true,
    requiredAnyPermissions: ["GUARD_ADMIN", "DATA_READ"],
  },
  {
    ...MODULE_META.axguard,
    path: "/security",
    icon: ShieldCheck,
    component: GuardSecurityRoute,
    sidebarHidden: true,
    wideLayout: true,
    requiredAnyPermissions: ["GUARD_ADMIN", "DATA_READ"],
  },
  {
    ...MODULE_META.axguard,
    path: "/audit",
    icon: ScrollText,
    component: GuardAuditRoute,
    sidebarHidden: true,
    wideLayout: true,
    requiredAnyPermissions: ["GUARD_ADMIN", "AUDIT_READ"],
  },
  {
    ...MODULE_META.axops,
    path: "/ops",
    icon: ServerCog,
    component: AxOpsPage,
    sidebarHidden: true,
    wideLayout: true,
    requiredAnyPermissions: ["OPS_ADMIN", "FLOW_RUN"],
  },
  {
    ...MODULE_META.agent_embed,
    path: "/share/agent/:token",
    icon: Bot,
    component: AgentEmbedPage,
    public: true,
  },
  {
    ...MODULE_META.xblueview_share,
    path: "/share/:token",
    icon: Monitor,
    component: SharePage,
    public: true,
  },
];

export interface SidebarNavItemSpec {
  readonly key: string;
  readonly to: string;
  readonly testId: string;
  readonly zh: string;
  readonly en: string;
  readonly icon: typeof LayoutDashboard;
  readonly requiredAnyPermissions?: readonly string[];
  readonly isActive: (pathname: string, searchParams: URLSearchParams) => boolean;
}

export interface SidebarNavGroupSpec {
  readonly key: string;
  readonly zh: string;
  readonly en: string;
  readonly items: readonly SidebarNavItemSpec[];
}

/**
 * Grouped flat sidebar architecture (5 business domains, standalone routes, default expanded).
 */
export const SIDEBAR_NAV_GROUPS: readonly SidebarNavGroupSpec[] = [
  {
    key: "workspace",
    zh: "工作台",
    en: "Workspace",
    items: [
      {
        key: "dashboard",
        to: "/",
        testId: "sidebar-nav-dashboard",
        zh: "总控看板",
        en: "Dashboard",
        icon: LayoutDashboard,
        isActive: (pathname) => pathname === "/",
      },
    ],
  },
  {
    key: "data",
    zh: "数据底座",
    en: "Data Base",
    items: [
      {
        key: "axhub-ingest",
        to: "/hub",
        testId: "sidebar-nav-axhub",
        zh: "数据源接入",
        en: "Data Ingest",
        icon: Cable,
        isActive: (pathname) => pathname === "/hub",
      },
      {
        key: "axhub-knowledge",
        to: "/knowledge",
        testId: "sidebar-nav-axhub-knowledge",
        zh: "知识与目录",
        en: "Knowledge",
        icon: BookOpen,
        isActive: (pathname) =>
          pathname.startsWith("/knowledge") || pathname === "/ingest",
      },
    ],
  },
  {
    key: "modeling",
    zh: "建模分析",
    en: "Modeling & BI",
    items: [
      {
        key: "studio-model",
        to: "/studio",
        testId: "sidebar-nav-xbluestudio",
        zh: "模型设计",
        en: "Model Design",
        icon: Blocks,
        isActive: (pathname) => pathname === "/studio",
      },
      {
        key: "studio-explorer",
        to: "/graph",
        testId: "sidebar-nav-xbluegraph",
        zh: "图谱探索",
        en: "Graph Explorer",
        icon: Network,
        isActive: (pathname) => pathname.startsWith("/graph"),
      },
      {
        key: "analytics",
        to: "/analytics",
        testId: "sidebar-nav-axanalytics",
        zh: "查询制图",
        en: "Query & Charts",
        icon: BarChart3,
        isActive: (pathname) =>
          pathname.startsWith("/analytics") || pathname === "/query",
      },
      {
        key: "sim",
        to: "/sim",
        testId: "sidebar-nav-axsim",
        zh: "推演沙盘",
        en: "Simulation",
        icon: GitBranch,
        isActive: (pathname) => pathname.startsWith("/sim"),
      },
    ],
  },
  {
    key: "apps",
    zh: "智能应用",
    en: "Apps & AI",
    items: [
      {
        key: "view",
        to: "/view",
        testId: "sidebar-nav-xblueview",
        zh: "数字看板",
        en: "Cockpits",
        icon: Monitor,
        isActive: (pathname) => pathname.startsWith("/view"),
      },
      {
        key: "flow-workflows",
        to: "/flow",
        testId: "sidebar-nav-axflow",
        zh: "流程编排",
        en: "Workflows",
        icon: Workflow,
        isActive: (pathname) => pathname === "/flow",
      },
      {
        key: "flow-alerts",
        to: "/alerts",
        testId: "sidebar-nav-axalerts",
        zh: "告警中心",
        en: "Alerts",
        icon: Bell,
        isActive: (pathname) => pathname.startsWith("/alerts"),
      },
      {
        key: "agents-core",
        to: "/agents",
        testId: "sidebar-nav-axagent",
        zh: "智能体",
        en: "Agents",
        icon: Bot,
        isActive: (pathname) => pathname.startsWith("/agents"),
      },
      {
        key: "agents-models-apis",
        to: "/integrations",
        testId: "sidebar-nav-axagent-apis",
        zh: "模型与接口",
        en: "Models & APIs",
        icon: Cpu,
        isActive: (pathname) => pathname.startsWith("/integrations"),
      },
    ],
  },
  {
    key: "governance",
    zh: "系统治理",
    en: "Governance",
    items: [
      {
        key: "guard-access",
        to: "/guard",
        testId: "sidebar-nav-axguard",
        zh: "用户与权限",
        en: "Users & Access",
        icon: ShieldCheck,
        requiredAnyPermissions: ["GUARD_ADMIN", "DATA_READ"],
        isActive: (pathname) => pathname.startsWith("/guard"),
      },
      {
        key: "guard-security",
        to: "/security",
        testId: "sidebar-nav-security",
        zh: "安全脱敏",
        en: "Security",
        icon: Settings,
        requiredAnyPermissions: ["GUARD_ADMIN", "DATA_READ"],
        isActive: (pathname) => pathname.startsWith("/security"),
      },
      {
        key: "guard-audit",
        to: "/audit",
        testId: "sidebar-nav-axguard-audit",
        zh: "审计日志",
        en: "Audit Logs",
        icon: ScrollText,
        requiredAnyPermissions: ["GUARD_ADMIN", "AUDIT_READ"],
        isActive: (pathname) => pathname.startsWith("/audit"),
      },
      {
        key: "ops",
        to: "/ops",
        testId: "sidebar-nav-axops",
        zh: "运维监控",
        en: "Operations",
        icon: ServerCog,
        requiredAnyPermissions: ["OPS_ADMIN", "FLOW_RUN"],
        isActive: (pathname) => pathname.startsWith("/ops"),
      },
    ],
  },
];

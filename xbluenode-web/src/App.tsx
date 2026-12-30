import {
  type FormEvent,
  useEffect,
  useState,
  useSyncExternalStore,
} from "react";
import {
  ChevronDown,
  ChevronsLeft,
  ChevronsRight,
  KeyRound,
  Languages,
  LogOut,
  Menu,
  Moon,
  Search,
  ShieldOff,
  Sparkles,
  Sun,
} from "lucide-react";
import {
  createBrowserRouter,
  Navigate,
  NavLink,
  Outlet,
  RouterProvider,
  useLocation,
  useNavigate,
} from "react-router";
import {
  ApiError,
  changePassword,
  clearAccessToken,
  fetchMe,
  getAccessToken,
  getCachedMe,
  logout,
  logoutAll,
  refreshAccessToken,
  setUnauthorizedHandler,
  subscribeAuthChange,
} from "@/lib/api";
import { validateLocalPassword } from "@/components/axguard/logic";
import { CommandPalette } from "@/components/ui/CommandPalette";
import { FloatingAiCopilot } from "@/components/ui/FloatingAiCopilot";
import {
  AlertBanner,
  AutoThemeIcon,
  Button,
  Drawer,
  IconButton,
  Modal,
  PasswordInput,
  Popover,
  Tooltip,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import { toggleFloatingCopilot, useCopilotBridge } from "@/lib/copilotBridge";
import { useTheme } from "@/lib/theme";
import { cn } from "@/lib/utils";
import {
  LEGACY_ROUTE_REDIRECTS,
  MODULE_REGISTRY,
  SIDEBAR_NAV_GROUPS,
  type LegacyRedirectSpec,
  type ModuleRouteSpec,
  type SidebarNavItemSpec,
} from "@/modules/registry";
import { LoginPage } from "@/pages/LoginPage";

function HeaderAiCopilotButton({ tx }: { tx: (zh: string, en: string) => string }) {
  const bridge = useCopilotBridge();
  return (
    <Tooltip content={tx("AI 助手（全局上下文对话）", "AI Copilot (Context-aware)")} side="bottom">
      <IconButton
        active={bridge.open}
        data-testid="floating-ai-trigger"
        onClick={toggleFloatingCopilot}
        aria-label={tx("打开 AI 助手", "Open AI Copilot")}
        aria-expanded={bridge.open}
      >
        <Sparkles className="h-4 w-4 shrink-0" />
      </IconButton>
    </Tooltip>
  );
}

function matchesModulePath(spec: ModuleRouteSpec, pathname: string): boolean {
  if (spec.path === "/") {
    return pathname === "/";
  }
  if (pathname === spec.path || pathname.startsWith(`${spec.path}/`)) {
    return true;
  }
  if (spec.activeMatchPrefixes) {
    return spec.activeMatchPrefixes.some(
      (prefix) => pathname === prefix || pathname.startsWith(`${prefix}/`)
    );
  }
  return false;
}

function LegacyRouteRedirect({ spec }: { readonly spec: LegacyRedirectSpec }) {
  const location = useLocation();
  const merged = new URLSearchParams(location.search);
  for (const [k, v] of Object.entries(spec.defaultQuery)) {
    if (!merged.has(k)) {
      merged.set(k, v);
    }
  }
  const qs = merged.toString();
  const target = qs ? `${spec.toPathname}?${qs}` : spec.toPathname;
  return <Navigate to={target} replace />;
}

function ShellLayout() {
  const location = useLocation();
  const navigate = useNavigate();
  const { preference, toggleTheme } = useTheme();
  const { isZh, toggleLocale, tx, tEnum } = useI18n();

  const token = useSyncExternalStore(
    subscribeAuthChange,
    getAccessToken,
    () => null
  );
  const cachedMe = useSyncExternalStore(
    subscribeAuthChange,
    getCachedMe,
    () => null
  );

  const [bootRefreshDone, setBootRefreshDone] = useState(
    () => getAccessToken() !== null
  );
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() => {
    try {
      const saved = localStorage.getItem("axpoint.sidebar.collapsed");
      if (saved === "1") return true;
      if (saved === "0") return false;
    } catch {
      // ignore
    }
    return false;
  });
  const toggleSidebarCollapsed = () => {
    setSidebarCollapsed((prev) => {
      const next = !prev;
      try {
        localStorage.setItem("axpoint.sidebar.collapsed", next ? "1" : "0");
      } catch {
        // ignore
      }
      return next;
    });
  };

  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === "b") {
        ev.preventDefault();
        toggleSidebarCollapsed();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  useEffect(() => {
    let saved: string | null = null;
    try {
      saved = localStorage.getItem("axpoint.sidebar.collapsed");
    } catch {
      // ignore
    }
    if (saved === "1" || saved === "0") return;
    const matched = MODULE_REGISTRY.find((m) =>
      matchesModulePath(m, location.pathname)
    );
    const isNarrow =
      typeof window !== "undefined" && window.innerWidth < 1440;
    if (isNarrow && (matched?.autoCollapseSidebar || matched?.fullBleed)) {
      setSidebarCollapsed(true);
    }
  }, [location.pathname]);
  const [cmdkOpen, setCmdkOpen] = useState(false);
  const [accountMenuOpen, setAccountMenuOpen] = useState(false);
  const [mobileNavOpen, setMobileNavOpen] = useState(false);

  // Password change modal state
  const [pwdModalOpen, setPwdModalOpen] = useState(false);
  const [oldPassword, setOldPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [pwdSaving, setPwdSaving] = useState(false);
  const [pwdError, setPwdError] = useState<string | null>(null);

  useEffect(() => {
    if (token !== null) {
      setBootRefreshDone(true);
      if (!cachedMe) {
        void fetchMe().catch(() => null);
      }
      return;
    }
    if (bootRefreshDone) {
      return;
    }
    let cancelled = false;
    void refreshAccessToken()
      .then(async (refreshed) => {
        if (refreshed && !cancelled) {
          await fetchMe().catch(() => null);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setBootRefreshDone(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [token, bootRefreshDone, cachedMe]);

  useEffect(() => {
    setAccountMenuOpen(false);
    setMobileNavOpen(false);
  }, [location.pathname, location.search]);

  if (!token && !bootRefreshDone) {
    return (
      <div className="min-h-screen flex items-center justify-center bg-background text-muted-foreground text-[13px]">
        {tx("会话恢复中…", "Restoring session…")}
      </div>
    );
  }

  if (!token) {
    return <Navigate to="/login" replace />;
  }

  const permittedModules = MODULE_REGISTRY.filter((m) => {
    if (m.public) {
      return false;
    }
    if (
      m.requiredAnyPermissions &&
      cachedMe &&
      Array.isArray(cachedMe.permissions)
    ) {
      if (cachedMe.roles?.includes("ADMIN")) {
        return true;
      }
      const userPerms = cachedMe.permissions as readonly string[];
      return m.requiredAnyPermissions.some((req) => userPerms.includes(req));
    }
    return true;
  });

  const isSidebarItemPermitted = (
    required?: readonly string[]
  ): boolean => {
    if (!required) return true;
    if (cachedMe && Array.isArray(cachedMe.permissions)) {
      if (cachedMe.roles?.includes("ADMIN")) {
        return true;
      }
      const userPerms = cachedMe.permissions as readonly string[];
      return required.some((req) => userPerms.includes(req));
    }
    return true;
  };

  const visibleSidebarGroups = SIDEBAR_NAV_GROUPS.map((grp) => ({
    ...grp,
    items: grp.items.filter((it) =>
      isSidebarItemPermitted(it.requiredAnyPermissions)
    ),
  })).filter((grp) => grp.items.length > 0);

  const activeModule = permittedModules.find(
    (m) => !m.sidebarHidden && matchesModulePath(m, location.pathname)
  ) ?? permittedModules.find((m) => matchesModulePath(m, location.pathname));

  const searchParams = new URLSearchParams(location.search);
  const isImmersive = Boolean(
    activeModule?.immersiveQueryParam &&
      location.pathname !== activeModule.path &&
      searchParams.get(activeModule.immersiveQueryParam) === "1"
  );

  if (isImmersive) {
    return <Outlet />;
  }

  const handleLogout = async () => {
    setAccountMenuOpen(false);
    await logout();
    void navigate("/login", { replace: true });
  };

  const handleLogoutAll = async () => {
    setAccountMenuOpen(false);
    try {
      await logoutAll();
    } catch {
      clearAccessToken();
    }
    void navigate("/login", { replace: true });
  };

  const handlePasswordSubmit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (newPassword !== confirmPassword) {
      setPwdError(
        tx("两次输入的新口令不一致", "New passwords do not match")
      );
      return;
    }
    const issue = validateLocalPassword(newPassword, cachedMe?.username);
    if (issue) {
      setPwdError(issue);
      return;
    }
    setPwdSaving(true);
    setPwdError(null);
    try {
      await changePassword(oldPassword, newPassword);
      setPwdModalOpen(false);
      setOldPassword("");
      setNewPassword("");
      setConfirmPassword("");
      clearAccessToken();
      void navigate("/login", { replace: true });
    } catch (err) {
      setPwdError(
        err instanceof ApiError
          ? `[${err.errorCode}] ${err.message}`
          : String(err)
      );
    } finally {
      setPwdSaving(false);
    }
  };

  const primaryRole = cachedMe?.roles?.[0] ?? "";
  const isFullBleed = Boolean(activeModule?.fullBleed);
  const userInitial = (cachedMe?.username?.trim().charAt(0) || "A").toUpperCase();
  const themeTooltip =
    preference === "auto"
      ? tx("跟随系统", "Auto")
      : preference === "dark"
        ? tx("暗色", "Dark")
        : tx("亮色", "Light");

  const renderSidebarLink = (
    item: SidebarNavItemSpec,
    options?: { readonly collapsed?: boolean; readonly onNavigate?: () => void }
  ) => {
    const Icon = item.icon;
    const active = item.isActive(location.pathname, searchParams);
    const label = isZh ? item.zh : item.en;
    const isCollapsed = options?.collapsed ?? sidebarCollapsed;
    const linkEl = (
      <NavLink
        key={item.key}
        to={item.to}
        aria-label={label}
        data-testid={options?.onNavigate ? `mobile-${item.testId}` : item.testId}
        onClick={options?.onNavigate}
        className={cn(
          "group relative w-full flex items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-[13px] transition-all duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] cursor-pointer",
          isCollapsed && "justify-center px-0 py-1.5",
          active
            ? "bg-background text-xblue font-semibold shadow-[0_1px_2px_rgba(15,23,42,0.07),0_0_0_1px_var(--border-subtle)] dark:bg-card before:absolute before:left-1 before:top-2 before:bottom-2 before:w-[2.5px] before:rounded-full before:bg-primary"
            : "font-medium text-muted-foreground hover:text-foreground hover:bg-nav-hover-bg active:bg-active-bg active:scale-[0.98]"
        )}
      >
        <Icon
          className={cn(
            "h-4 w-4 shrink-0 transition-all duration-150",
            active
              ? "text-xblue"
              : "text-muted-foreground group-hover:text-xblue group-hover:scale-108"
          )}
        />
        {!isCollapsed && <span className="truncate">{label}</span>}
      </NavLink>
    );

    if (isCollapsed) {
      return (
        <Tooltip key={item.key} content={label} side="right" className="w-full">
          {linkEl}
        </Tooltip>
      );
    }
    return linkEl;
  };

  return (
    <div
      className={cn(
        "flex bg-app-frame text-foreground",
        isFullBleed ? "h-screen overflow-hidden" : "min-h-screen"
      )}
    >
      {/* Full-Height Ambient Sidebar (Desktop >=768px; <768px switches to Mobile Drawer) */}
      <aside
        data-testid="app-sidebar"
        className={cn(
          "hidden md:flex sticky top-0 h-screen bg-app-frame flex-col justify-between shrink-0 transition-all overflow-y-auto",
          sidebarCollapsed ? "w-15 px-2 py-2.5" : "w-52 px-2.5 py-2.5"
        )}
      >
        <div className="space-y-3">
          {/* Sidebar Brand & Minimal Collapse Toggle */}
          <div
            className={cn(
              "flex items-center select-none",
              sidebarCollapsed
                ? "flex-col gap-1.5 pt-0.5"
                : "h-9 justify-between pl-1.5 pr-0.5"
            )}
          >
            <div className="flex items-center gap-2 min-w-0">
              <span className="inline-flex h-7 w-7 items-center justify-center rounded-lg bg-primary text-primary-foreground text-xs font-bold tracking-tight shadow-2xs shrink-0">
                xB
              </span>
              {!sidebarCollapsed && (
                <span className="text-[15px] font-semibold tracking-tight text-foreground truncate">
                  xBlueNode
                </span>
              )}
            </div>

            <Tooltip
              content={
                sidebarCollapsed
                  ? tx("展开导航栏 (⌘B)", "Expand sidebar (⌘B)")
                  : tx("收起导航栏 (⌘B)", "Collapse sidebar (⌘B)")
              }
              side={sidebarCollapsed ? "right" : "bottom"}
            >
              <IconButton
                size="sm"
                data-testid="sidebar-collapse-btn"
                onClick={toggleSidebarCollapsed}
                className="text-muted-foreground/80 hover:text-foreground"
                aria-label={
                  sidebarCollapsed
                    ? tx("展开导航栏 (⌘B)", "Expand sidebar (⌘B)")
                    : tx("收起导航栏 (⌘B)", "Collapse sidebar (⌘B)")
                }
              >
                {sidebarCollapsed ? (
                  <ChevronsRight className="h-4 w-4" />
                ) : (
                  <ChevronsLeft className="h-4 w-4" />
                )}
              </IconButton>
            </Tooltip>
          </div>

          <nav
            data-testid="primary-domain-nav"
            className="space-y-0.5"
          >
            {visibleSidebarGroups.map((grp, grpIdx) => (
              <div
                key={grp.key}
                className={cn(grpIdx > 0 && (sidebarCollapsed ? "pt-2.5" : "pt-3"))}
              >
                {!sidebarCollapsed && (
                  <div className="px-2.5 pb-1 text-[11px] font-medium text-muted-foreground/85 tracking-wide select-none">
                    {isZh ? grp.zh : grp.en}
                  </div>
                )}
                <div className="space-y-0.5">
                  {grp.items.map((item) => renderSidebarLink(item))}
                </div>
              </div>
            ))}
          </nav>
        </div>

        <div className="mt-3 pt-2">
          {/* Subtle borderless version anchor at sidebar bottom */}
          <div
            className={cn(
              "text-[11px] text-muted-foreground/60 select-none",
              sidebarCollapsed
                ? "flex items-center justify-center font-mono-tech"
                : "px-2.5 flex items-center justify-between"
            )}
          >
            {sidebarCollapsed ? (
              <Tooltip content={`xBlueNode v${__APP_VERSION__}`} side="right">
                <span className="text-[10px] font-mono-tech tracking-tight">
                  v{__APP_VERSION__.split(".").slice(0, 2).join(".")}
                </span>
              </Tooltip>
            ) : (
              <>
                <span>xBlueNode</span>
                <span className="font-mono-tech">v{__APP_VERSION__}</span>
              </>
            )}
          </div>
        </div>
      </aside>

      {/* Mobile Navigation Drawer (<768px) */}
      <Drawer
        open={mobileNavOpen}
        onClose={() => setMobileNavOpen(false)}
        side="left"
        widthClass="max-w-[260px]"
        testId="mobile-nav-drawer"
        closeTestId="mobile-nav-close-btn"
        title={
          <div className="flex items-center gap-2">
            <span className="inline-flex h-6 w-6 items-center justify-center rounded-md bg-primary text-primary-foreground text-[11px] font-bold tracking-tight shrink-0">
              xB
            </span>
            <span className="text-sm font-semibold tracking-tight text-foreground">
              xBlueNode
            </span>
          </div>
        }
      >
        <nav
          data-testid="mobile-domain-nav"
          aria-label={tx("主导航", "Primary navigation")}
          className="space-y-3"
        >
          {visibleSidebarGroups.map((grp) => (
            <div key={grp.key} className="space-y-0.5">
              <div className="px-2.5 pb-1 text-[11px] font-medium text-muted-foreground/85 tracking-wide select-none">
                {isZh ? grp.zh : grp.en}
              </div>
              <div className="space-y-0.5">
                {grp.items.map((item) =>
                  renderSidebarLink(item, {
                    collapsed: false,
                    onNavigate: () => setMobileNavOpen(false),
                  })
                )}
              </div>
            </div>
          ))}
          <div className="pt-3 border-t border-border-subtle px-2.5 flex items-center justify-between text-[11px] text-muted-foreground/60 select-none">
            <span>xBlueNode</span>
            <span className="font-mono-tech">v{__APP_VERSION__}</span>
          </div>
        </nav>
      </Drawer>

      {/* Right-Hand Floating Rounded Inset Workspace Sheet */}
      <div
        className={cn(
          "flex-1 min-w-0 flex flex-col bg-background md:my-2 md:mr-2 md:rounded-xl md:shadow-[0_1px_3px_rgba(15,23,42,0.045),0_0_0_1px_var(--border)] dark:md:shadow-[0_0_0_1px_var(--border)]",
          isFullBleed
            ? "h-screen md:h-[calc(100vh-1rem)] overflow-hidden"
            : "min-h-screen md:min-h-[calc(100vh-1rem)]"
        )}
      >
        {/* Borderless Top Header: Centered Soft-Pill Search + Right Borderless Action Icons */}
        <header
          data-testid="app-top-header"
          className="sticky top-0 z-30 h-11 bg-background/92 backdrop-blur-md md:rounded-t-xl flex items-center justify-between gap-2 px-2.5 sm:px-3.5 md:px-5 shrink-0"
        >
          <span className="sr-only">xBlueNode</span>

          <IconButton
            data-testid="mobile-nav-trigger"
            onClick={() => setMobileNavOpen(true)}
            aria-label={tx("打开导航菜单", "Open navigation menu")}
            aria-expanded={mobileNavOpen}
            className="md:hidden shrink-0"
          >
            <Menu className="h-4 w-4 shrink-0" />
          </IconButton>

          <div className="hidden lg:block w-28 shrink-0" aria-hidden="true" />

          {/* Top-Center: Soft Sunken Command Palette Trigger */}
          <div className="flex-1 flex justify-center min-w-0">
            <button
              type="button"
              data-testid="global-cmdk-trigger"
              onClick={() => setCmdkOpen(true)}
              aria-label={tx("打开命令面板", "Open command palette")}
              className="inline-flex h-8 w-full max-w-md items-center justify-between gap-1.5 sm:gap-2 rounded-lg border border-border-subtle bg-control-bg px-2.5 sm:px-3 text-xs text-muted-foreground hover:text-foreground hover:bg-control-hover hover:border-border-hover active:scale-[0.99] transition-all duration-150 cursor-pointer min-w-0"
            >
              <span className="inline-flex items-center gap-2 min-w-0">
                <Search className="h-3.5 w-3.5 text-xblue shrink-0" />
                <span className="hidden sm:inline truncate">
                  {tx(
                    "搜索视图、模型、数据集、指标与看板…",
                    "Search views, models, datasets, metrics, cockpits…"
                  )}
                </span>
              </span>
              <kbd className="rounded bg-background/90 px-1.5 py-0.5 text-[10px] font-mono-tech text-muted-foreground shadow-2xs shrink-0">
                ⌘K
              </kbd>
            </button>
          </div>

          {/* Top-Right: Unified Borderless Toolbar (AI Copilot + Language + Auto-A Theme + User Menu) */}
          <div className="flex items-center gap-0.5 sm:gap-1 shrink-0">
            <HeaderAiCopilotButton tx={tx} />

            <Tooltip content={tx("English", "中文")} side="bottom">
              <IconButton
                data-testid="locale-toggle-btn"
                onClick={toggleLocale}
                aria-label={tx("语言", "Language")}
              >
                <Languages className="h-4 w-4 shrink-0" />
              </IconButton>
            </Tooltip>

            <Tooltip content={themeTooltip} side="bottom">
              <IconButton
                data-testid="theme-toggle-btn"
                onClick={toggleTheme}
                aria-label={themeTooltip}
              >
                {preference === "auto" ? (
                  <AutoThemeIcon className="h-4 w-4 shrink-0" />
                ) : preference === "dark" ? (
                  <Moon className="h-4 w-4 shrink-0" />
                ) : (
                  <Sun className="h-4 w-4 shrink-0" />
                )}
              </IconButton>
            </Tooltip>

            {/* Borderless User Menu Pill (100% unified hover physics with IconButtons) */}
            <Popover
              open={accountMenuOpen}
              onOpenChange={setAccountMenuOpen}
              align="right"
              contentClassName="w-56 py-1"
              trigger={
                <button
                  type="button"
                  data-testid="shell-user-menu-btn"
                  aria-expanded={accountMenuOpen}
                  aria-haspopup="menu"
                  onClick={() => setAccountMenuOpen((v) => !v)}
                  className={cn(
                    "inline-flex h-8 items-center gap-1.5 rounded-lg pl-1.5 pr-2 text-xs transition-all duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-xblue/45 ml-0.5 active:scale-[0.95]",
                    accountMenuOpen
                      ? "bg-xblue-soft text-xblue"
                      : "text-foreground/82 hover:bg-hover-bg hover:text-foreground active:bg-active-bg"
                  )}
                >
                  <span className="inline-flex h-6 w-6 items-center justify-center rounded-full bg-xblue-soft text-xblue text-[11px] font-semibold shrink-0">
                    {userInitial}
                  </span>
                  <span
                    data-testid="shell-user-badge"
                    className="hidden sm:inline font-medium max-w-[96px] truncate"
                  >
                    {cachedMe?.username ?? tx("账号", "Account")}
                  </span>
                  <ChevronDown
                    className={cn(
                      "h-3.5 w-3.5 text-muted-foreground transition-transform",
                      accountMenuOpen && "rotate-180 text-xblue"
                    )}
                  />
                </button>
              }
            >
              <div role="menu">
                {cachedMe && (
                  <div className="px-3 py-2 border-b border-border-subtle space-y-0.5">
                    <div className="text-xs font-semibold truncate">
                      {cachedMe.username}
                    </div>
                    <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                      <span>{cachedMe.dept_id}</span>
                      {primaryRole && (
                        <>
                          <span>·</span>
                          <span>{tEnum(primaryRole)}</span>
                        </>
                      )}
                    </div>
                  </div>
                )}

                <div className="p-1 space-y-0.5">
                  <button
                    type="button"
                    role="menuitem"
                    data-testid="shell-account-security-btn"
                    onClick={() => {
                      setAccountMenuOpen(false);
                      setPwdError(null);
                      setPwdModalOpen(true);
                    }}
                    className="w-full flex items-center gap-2 rounded-md px-2.5 py-1.5 text-xs text-foreground hover:bg-hover-bg transition-colors cursor-pointer"
                  >
                    <KeyRound className="h-3.5 w-3.5 text-xblue" />
                    <span>{tx("账号安全", "Account Security")}</span>
                  </button>
                </div>

                <div className="border-t border-border-subtle p-1">
                  <button
                    type="button"
                    role="menuitem"
                    data-testid="shell-logout-btn"
                    onClick={() => void handleLogout()}
                    className="w-full flex items-center gap-2 rounded-md px-2.5 py-1.5 text-xs text-red-600 dark:text-red-400 hover:bg-red-500/15 transition-colors cursor-pointer"
                  >
                    <LogOut className="h-3.5 w-3.5" />
                    <span>{tx("退出登录", "Sign out")}</span>
                  </button>
                </div>
              </div>
            </Popover>
          </div>
        </header>

        <main
          className={cn(
            "flex-1 min-w-0 w-full",
            isFullBleed
              ? "min-h-0 overflow-hidden flex flex-col px-3 pb-2.5 pt-1"
              : "max-w-[1920px] mx-auto px-4 pb-5 pt-2 md:px-6 md:pb-6 md:pt-2.5"
          )}
        >
          <Outlet />
        </main>
      </div>

      <CommandPalette open={cmdkOpen} onOpenChange={setCmdkOpen} />

      <FloatingAiCopilot isFullBleed={isFullBleed} />

      {/* Account Security Modal (Change Password + Sign Out All Devices) */}
      <Modal
        open={pwdModalOpen}
        onClose={() => setPwdModalOpen(false)}
        maxWidthClass="max-w-md"
        title={
          <>
            <KeyRound className="h-4 w-4 text-xblue shrink-0" />
            <span>{tx("账号安全", "Account Security")}</span>
          </>
        }
      >
        <div className="space-y-4">
          <form
            onSubmit={(e) => void handlePasswordSubmit(e)}
            className="space-y-3"
          >
            <div className="text-xs font-semibold text-foreground">
              {tx("修改登录口令", "Change Password")}
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">
                {tx("原口令", "Current password")} *
              </label>
              <PasswordInput
                required
                autoComplete="current-password"
                value={oldPassword}
                onChange={(e) => setOldPassword(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">
                {tx("新口令（至少 12 位）", "New password (min 12 chars)")} *
              </label>
              <PasswordInput
                required
                autoComplete="new-password"
                value={newPassword}
                onChange={(e) => setNewPassword(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">
                {tx("确认新口令", "Confirm new password")} *
              </label>
              <PasswordInput
                required
                autoComplete="new-password"
                value={confirmPassword}
                onChange={(e) => setConfirmPassword(e.target.value)}
              />
            </div>

            {pwdError && (
              <AlertBanner variant="error">{pwdError}</AlertBanner>
            )}

            <div className="flex justify-end gap-2 pt-1">
              <Button
                variant="outline"
                type="button"
                onClick={() => setPwdModalOpen(false)}
              >
                {tx("取消", "Cancel")}
              </Button>
              <Button
                type="submit"
                disabled={
                  pwdSaving || !oldPassword || !newPassword || !confirmPassword
                }
              >
                {pwdSaving
                  ? tx("保存中…", "Saving…")
                  : tx("保存新口令", "Save Password")}
              </Button>
            </div>
          </form>

          <div className="border-t border-border pt-3 space-y-2">
            <div className="flex items-center justify-between gap-2">
              <div className="space-y-0.5 min-w-0">
                <div className="text-xs font-semibold text-foreground flex items-center gap-1.5">
                  <ShieldOff className="h-3.5 w-3.5 text-red-600 dark:text-red-400 shrink-0" />
                  {tx("会话安全管理", "Session Security")}
                </div>
                <p className="text-[11px] text-muted-foreground">
                  {tx(
                    "立即吊销当前账号在所有浏览器与终端上的活跃登录会话。",
                    "Revoke all active login sessions across browsers and devices."
                  )}
                </p>
              </div>
              <Button
                type="button"
                variant="danger"
                size="sm"
                data-testid="shell-logout-all-btn"
                onClick={() => {
                  setPwdModalOpen(false);
                  void handleLogoutAll();
                }}
                className="shrink-0"
              >
                {tx("退出全部设备", "Sign Out All")}
              </Button>
            </div>
          </div>
        </div>
      </Modal>
    </div>
  );
}

const router = createBrowserRouter([
  {
    path: "/login",
    element: <LoginPage />,
  },
  ...MODULE_REGISTRY.filter((m) => m.public).flatMap((m) => {
    const PublicPageComponent = m.component;
    const allPaths = [m.path, ...(m.subPaths ?? [])];
    return allPaths.map((p) => ({
      path: p,
      element: <PublicPageComponent />,
    }));
  }),
  {
    element: <ShellLayout />,
    children: [
      ...LEGACY_ROUTE_REDIRECTS.map((spec) => ({
        path: spec.from,
        element: <LegacyRouteRedirect spec={spec} />,
      })),
      ...MODULE_REGISTRY.filter((m) => !m.public).flatMap((m) => {
        const PageComponent = m.component;
        const allPaths = [m.path, ...(m.subPaths ?? [])];
        return allPaths.map((p) => ({
          path: p,
          element: <PageComponent />,
        }));
      }),
      {
        path: "*",
        element: <Navigate to="/" replace />,
      },
    ],
  },
]);

export function App() {
  useEffect(() => {
    setUnauthorizedHandler(() => {
      void router.navigate("/login", { replace: true });
    });
    return () => {
      setUnauthorizedHandler(null);
    };
  }, []);

  return <RouterProvider router={router} />;
}

import {
  expect,
  type APIRequestContext,
  type Page,
  type Route,
  test,
} from "@playwright/test";

declare const process: {
  readonly env: Record<string, string | undefined>;
};

const MOCK_DASH_ID = "00000000-0000-0000-0000-000000004001";
const MOCK_INSTALL_ID = "00000000-0000-0000-0000-000000004002";
const MOCK_CRED_ID = "00000000-0000-0000-0000-000000004003";

const WIDGET_SR_REGIME_KPI = "00000000-0000-0000-0000-000000004011";
const WIDGET_SR_BRIEF = "00000000-0000-0000-0000-000000004012";
const WIDGET_SR_BREAKOUT = "00000000-0000-0000-0000-000000004013";
const WIDGET_SR_WATCHLIST = "00000000-0000-0000-0000-000000004014";
const WIDGET_SR_FACTOR = "00000000-0000-0000-0000-000000004015";
const WIDGET_MR_SECTOR = "00000000-0000-0000-0000-000000004021";
const WIDGET_PL_HOLDINGS = "00000000-0000-0000-0000-000000004031";
const WIDGET_HB_BENCH = "00000000-0000-0000-0000-000000004041";
const WIDGET_SS_TRAJ = "00000000-0000-0000-0000-000000004051";
const WIDGET_SS_SHADOW = "00000000-0000-0000-0000-000000004052";
const WIDGET_FR_IC = "00000000-0000-0000-0000-000000004061";

interface ExtensionPackWire {
  pack_id: string;
  name: string;
  version: string;
  industry: string;
  description: string;
  enabled: boolean;
  install_status: string | null;
  install_id: string | null;
  credential_id: string | null;
  credential_name: string | null;
  config_json: Record<string, unknown>;
  active_flow_count: number;
  primary_dashboard_slug: string | null;
  updated_at: string;
}

interface MockV5State {
  packEnabled: boolean;
  packInstalled: boolean;
  credentialId: string | null;
  watchedToggledCount: number;
  readonly sqlRunCalls: Array<Record<string, unknown>>;
  readonly actionCalls: Array<{
    url: string;
    body: Record<string, unknown>;
  }>;
  readonly packStateCalls: Array<Record<string, unknown>>;
}

const JARGON_DENY_PATTERNS: readonly RegExp[] = [/本体/, /\bontology\b/i];

async function collectVisibleJargonLeaks(page: Page): Promise<string[]> {
  const visibleText = await page.evaluate(() => document.body.innerText ?? "");
  const leaks: string[] = [];
  for (const pat of JARGON_DENY_PATTERNS) {
    const matched = visibleText.match(pat);
    if (matched) {
      leaks.push(matched[0]);
    }
  }
  return leaks;
}

function buildMockAttributionJson(): string {
  const leftItems = [
    {
      key: "roe_ttm",
      label_zh: "净资产收益率",
      label_en: "ROE TTM",
      group_key: "fundamental_valuation",
      status: "ACTIVE",
      raw_value: 0.214,
      points: 12,
    },
    {
      key: "rev_yoy",
      label_zh: "营业收入同比增速",
      label_en: "Revenue YoY",
      group_key: "fundamental_valuation",
      status: "ACTIVE",
      raw_value: 0.286,
      points: 8,
    },
    {
      key: "profit_yoy",
      label_zh: "归母净利同比增速",
      label_en: "Profit YoY",
      group_key: "fundamental_valuation",
      status: "ACTIVE",
      raw_value: 0.342,
      points: 10,
    },
    {
      key: "ocf_to_np",
      label_zh: "经营现金流净利比",
      label_en: "OCF to Net Profit",
      group_key: "fundamental_valuation",
      status: "ACTIVE",
      raw_value: 1.18,
      points: 8,
    },
    {
      key: "gross_margin_stability",
      label_zh: "毛利率稳定度",
      label_en: "Gross Margin Stability",
      group_key: "fundamental_valuation",
      status: "ACTIVE",
      raw_value: 0.89,
      points: 6,
    },
    {
      key: "pe_sector_pct",
      label_zh: "行业内估值分位",
      label_en: "Sector PE Percentile",
      group_key: "fundamental_valuation",
      status: "MUTED",
      raw_value: -6.2,
      points: 0,
    },
    {
      key: "debt_to_asset",
      label_zh: "资产负债稳健度",
      label_en: "Debt to Asset",
      group_key: "fundamental_valuation",
      status: "ACTIVE",
      raw_value: 0.36,
      points: 4,
    },
    {
      key: "float_mkt_cap_yi",
      label_zh: "流通市值弹性带",
      label_en: "Float Market Cap Band",
      group_key: "fundamental_valuation",
      status: "ACTIVE",
      raw_value: 168.5,
      points: 6,
    },
  ];

  const rightItems = [
    {
      key: "rsi_12",
      label_zh: "RSI12回调吸筹带",
      label_en: "RSI-12 Pullback Band",
      group_key: "technical_flow",
      status: "ACTIVE",
      raw_value: 44.8,
      points: 10,
    },
    {
      key: "pullback_vol_ratio_5d",
      label_zh: "近5日缩量回调比",
      label_en: "5D Pullback Volume Ratio",
      group_key: "technical_flow",
      status: "ACTIVE",
      raw_value: 0.74,
      points: 8,
    },
    {
      key: "ma20_slope",
      label_zh: "MA20中期均线斜率",
      label_en: "MA20 Slope",
      group_key: "technical_flow",
      status: "ACTIVE",
      raw_value: 0.019,
      points: 6,
    },
    {
      key: "volatility_20d",
      label_zh: "20日波动率收敛",
      label_en: "20D Volatility",
      group_key: "technical_flow",
      status: "ACTIVE",
      raw_value: 0.38,
      points: -4,
    },
    {
      key: "turnover_rate",
      label_zh: "日换手适度性",
      label_en: "Turnover Rate",
      group_key: "technical_flow",
      status: "ACTIVE",
      raw_value: 0.032,
      points: 5,
    },
    {
      key: "cost_concentration",
      label_zh: "筹码成本集中度",
      label_en: "Cost Concentration",
      group_key: "technical_flow",
      status: "ACTIVE",
      raw_value: 0.84,
      points: 6,
    },
    {
      key: "large_order_net_ratio",
      label_zh: "主力及特大单净流入比",
      label_en: "Large Order Net Inflow",
      group_key: "technical_flow",
      status: "ACTIVE",
      raw_value: 0.095,
      points: -6,
    },
    {
      key: "rel_sector_20d",
      label_zh: "20日相对行业超额",
      label_en: "20D Sector Relative Alpha",
      group_key: "technical_flow",
      status: "ACTIVE",
      raw_value: 0.064,
      points: 8,
    },
  ];

  const leftSub = leftItems.reduce((acc, it) => acc + it.points, 0);
  const rightSub = rightItems.reduce((acc, it) => acc + it.points, 0);
  const unclipped = 100 + leftSub + rightSub;
  const clipped = Math.min(200, Math.max(0, unclipped));

  return JSON.stringify({
    baseline: 100,
    unclipped_total: unclipped,
    total_score: clipped,
    groups: [
      {
        group_key: "fundamental_valuation",
        title_zh: "基本面与估值",
        title_en: "Fundamentals & Valuation",
        subtotal: leftSub,
        items: leftItems,
      },
      {
        group_key: "technical_flow",
        title_zh: "量价回撤与资金流",
        title_en: "Technicals & Order Flow",
        subtotal: rightSub,
        items: rightItems,
      },
    ],
    items: [...leftItems, ...rightItems],
    shap_top_features: [
      {
        feature: "roe_ttm",
        label_zh: "净资产收益率",
        label_en: "ROE TTM",
        contribution: 0.042,
      },
      {
        feature: "rsi_12",
        label_zh: "RSI12回调吸筹带",
        label_en: "RSI-12 Pullback Band",
        contribution: 0.031,
      },
    ],
  });
}

async function installV5Mocks(
  page: Page,
  state: MockV5State,
  leakedTenantUrls: string[],
  forbiddenCredentialUrls: string[]
): Promise<void> {
  await page.addInitScript(() => {
    sessionStorage.setItem("axpoint_pat_token", "axp_step40_e2e_token");
    localStorage.setItem("axpoint_locale", "zh-CN");
  });

  await page.route("**/favicon.ico", async (route: Route) => {
    await route.fulfill({ status: 204, body: "" });
  });

  const rowInspectorSpec = {
    enabled: true,
    entity_key_column: "symbol",
    title_column: "security_name",
    score_column: "total_score",
    attribution_column: "attribution_json",
    risk_badges_field: "risk_flags",
    left_group: {
      group_key: "fundamental_valuation",
      title_zh: "基本面与估值",
      title_en: "Fundamentals & Valuation",
    },
    right_group: {
      group_key: "technical_flow",
      title_zh: "量价回撤与资金流",
      title_en: "Technicals & Order Flow",
    },
    detail_series_sql:
      "SELECT trade_date AS step_key, open_price AS open, high_price AS high, low_price AS low, close_price AS close, volume_lots AS volume, (breakout_state IN ('首日突破', '连创新高')) AS signal_flag FROM equity_daily_bars WHERE symbol = :entity_key ORDER BY trade_date ASC",
    detail_series_widget_kind: "RANGE_CANDLESTICK",
    series_binding: {
      time_field: "step_key",
      open_field: "open",
      high_field: "high",
      low_field: "low",
      close_field: "close",
      volume_field: "volume",
      signal_flag_field: "signal_flag",
    },
    quick_actions: [
      {
        node_type: "ListedSecurity",
        action_name: "toggle_watchlist",
        label_zh: "切换自选",
        label_en: "Watchlist",
        subgraph_slug: "cn_equity_research",
        input_schema: {
          type: "object",
          properties: {
            note: {
              type: "string",
              title: "备注",
            },
          },
        },
      },
    ],
  };

  await page.route("**/api/**", async (route: Route) => {
    const req = route.request();
    const url = new URL(req.url());
    const { pathname } = url;

    if (url.searchParams.has("tenant_id")) {
      leakedTenantUrls.push(req.url());
    }
    if (
      pathname.startsWith("/api/axhub/credentials/") &&
      pathname !== "/api/axhub/credentials"
    ) {
      forbiddenCredentialUrls.push(req.url());
    }

    if (pathname === "/api/health") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          status: "ok",
          service: "axpoint-core",
          embedding_model: "bge-m3",
          embedding_dim: 1024,
        }),
      });
      return;
    }

    if (pathname === "/api/auth/refresh" && req.method() === "POST") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          access_token: "axp_step40_e2e_token",
          token_type: "Bearer",
          expires_in: 900,
        }),
      });
      return;
    }

    if (pathname === "/api/auth/me") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          user_id: "00000000-0000-0000-0000-000000000001",
          tenant_id: "default",
          username: "ops_admin",
          dept_id: "default",
          roles: ["ADMIN"],
          permissions: [
            "DATA_READ",
            "DATA_SYNC",
            "DATA_ADMIN",
            "STUDIO_EDIT",
            "STUDIO_PUBLISH",
            "FLOW_EDIT",
            "FLOW_RUN",
            "SIM_RUN",
            "SIM_APPLY",
            "VIEW_EDIT",
            "VIEW_SHARE",
            "EXPORT_DATA",
            "GUARD_ADMIN",
            "AUDIT_READ",
            "OPS_ADMIN",
          ],
          token_kind: "DEV_STATIC",
        }),
      });
      return;
    }

    if (pathname === "/api/axops/health/deep") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          database: { ok: true, latency_ms: 2, replication_lag_s: 0 },
          parser: { ok: true, version: "0.5.0" },
          lake: { ok: true, snapshot_id: 6 },
          llm: { ok: true, provider: "cassette" },
          embed: { ok: true },
          disk: { ok: true, data_root_free_bytes: 50_000_000_000 },
          jobs: { pending: 0, running: 0, failed_24h: 0, oldest_pending_s: 0 },
          outbox: { lag_s: 0, pending: 0 },
          migrations: { ok: true, current: 27, pending: 0 },
          version: "0.5.0",
        }),
      });
      return;
    }

    if (pathname === "/api/axops/outbox/stats") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ lag_s: 0, pending: 0 }),
      });
      return;
    }

    if (
      pathname === "/api/axguard/users" ||
      pathname === "/api/axguard/roles" ||
      pathname === "/api/axguard/departments" ||
      pathname === "/api/axguard/policies" ||
      pathname === "/api/axguard/row-policies" ||
      pathname === "/api/axguard/column-policies" ||
      pathname === "/api/axguard/grants" ||
      pathname === "/api/axagent/providers" ||
      pathname === "/api/axagent/llm-preferences"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify([]),
      });
      return;
    }

    if (pathname === "/api/axops/system/info") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          version: "0.5.0",
          env: "development",
          tenant_id: "default",
          uptime_s: 3600,
          data_root: "/var/lib/axpoint",
          template_packs_count: 8,
        }),
      });
      return;
    }

    if (pathname === "/api/axhub/credentials" && req.method() === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify([
          {
            id: MOCK_CRED_ID,
            name: "量化历史行情密封凭证槽",
          },
        ]),
      });
      return;
    }

    if (pathname === "/api/axops/templates" && req.method() === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: "fin_risk",
              name: "企业资金链路风险监测包",
              version: "1.0.0",
              industry: "金融风控",
              description: "标准内置行业风险监测模板包",
              pack_kind: "STANDARD",
              contents: {
                schema: "schema.json",
                datasets: [],
                flows: [],
                dashboards: ["dashboards/cockpit.json"],
                agents: [],
              },
              sha256: { "schema.json": "abc" },
            },
            {
              id: "cn_equity_research",
              name: "A股时点多因子研究与错期分槽模拟",
              version: "1.0.0",
              industry: "量化投研 / 权益多因子",
              description:
                "时点财务防前视对齐、六状态阶段熔断、200分双栏体检与12格三重基准回放可选扩展包",
              pack_kind: "EXTENSION",
              contents: {
                schema: "schema.json",
                datasets: [],
                flows: ["flows/post_market_daily.json"],
                dashboards: ["dashboards/workbench.json"],
                agents: ["agents/post_market_reviewer.json"],
              },
              sha256: { "schema.json": "def" },
            },
          ],
        }),
      });
      return;
    }

    if (pathname === "/api/axops/templates/installs" && req.method() === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: state.packInstalled
            ? [
                {
                  id: MOCK_INSTALL_ID,
                  pack_id: "cn_equity_research",
                  pack_version: "1.0.0",
                  status: "INSTALLED",
                  on_conflict: "RENAME",
                  object_map: { "dashboard:cn-equity-workbench": MOCK_DASH_ID },
                  created_at: "2026-03-20T08:00:00Z",
                  updated_at: "2026-03-20T08:00:00Z",
                },
              ]
            : [],
        }),
      });
      return;
    }

    if (pathname === "/api/axops/packs" && req.method() === "GET") {
      const packItem: ExtensionPackWire = {
        pack_id: "cn_equity_research",
        name: "A股时点多因子研究与错期分槽模拟",
        version: "1.0.0",
        industry: "量化投研 / 权益多因子",
        description:
          "时点财务防前视对齐、六状态阶段熔断、200分双栏体检与12格三重基准回放可选扩展包",
        enabled: state.packEnabled,
        install_status: state.packInstalled ? "INSTALLED" : null,
        install_id: state.packInstalled ? MOCK_INSTALL_ID : null,
        credential_id: state.credentialId,
        credential_name: state.credentialId ? "量化历史行情密封凭证槽" : null,
        config_json: { mode: "OFFLINE_SEED" },
        active_flow_count: state.packEnabled && state.packInstalled ? 1 : 0,
        primary_dashboard_slug: "cn-equity-workbench",
        updated_at: "2026-03-20T11:30:00Z",
      };
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [packItem],
          next_cursor: null,
        }),
      });
      return;
    }

    if (
      pathname === "/api/axops/packs/cn_equity_research/state" &&
      req.method() === "PUT"
    ) {
      const body = JSON.parse(req.postData() ?? "{}") as Record<
        string,
        unknown
      >;
      state.packStateCalls.push(body);
      state.packEnabled = Boolean(body.enabled);
      if (typeof body.credential_id === "string") {
        state.credentialId = body.credential_id;
      } else if (body.credential_id === null) {
        state.credentialId = null;
      }
      const updated: ExtensionPackWire = {
        pack_id: "cn_equity_research",
        name: "A股时点多因子研究与错期分槽模拟",
        version: "1.0.0",
        industry: "量化投研 / 权益多因子",
        description:
          "时点财务防前视对齐、六状态阶段熔断、200分双栏体检与12格三重基准回放可选扩展包",
        enabled: state.packEnabled,
        install_status: state.packInstalled ? "INSTALLED" : null,
        install_id: state.packInstalled ? MOCK_INSTALL_ID : null,
        credential_id: state.credentialId,
        credential_name: state.credentialId ? "量化历史行情密封凭证槽" : null,
        config_json: { mode: "OFFLINE_SEED" },
        active_flow_count: state.packEnabled && state.packInstalled ? 1 : 0,
        primary_dashboard_slug: "cn-equity-workbench",
        updated_at: "2026-03-20T11:35:00Z",
      };
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(updated),
      });
      return;
    }

    if (
      pathname === "/api/axops/templates/cn_equity_research/install" &&
      req.method() === "POST"
    ) {
      state.packInstalled = true;
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: MOCK_INSTALL_ID,
          pack_id: "cn_equity_research",
          pack_version: "1.0.0",
          status: "INSTALLED",
          on_conflict: "RENAME",
          object_map: { "dashboard:cn-equity-workbench": MOCK_DASH_ID },
        }),
      });
      return;
    }

    if (
      pathname.endsWith("/stream") &&
      pathname.startsWith("/api/xblueview/dashboards/")
    ) {
      await route.fulfill({
        status: 200,
        contentType: "text/event-stream",
        body: ": connected\n\n",
      });
      return;
    }

    if (
      pathname === "/api/xblueview/dashboards/by-slug/cn-equity-workbench" &&
      req.method() === "GET"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: MOCK_DASH_ID,
          tenant_id: "default",
          name: "A股时点多因子研究与错期分槽工作台",
          slug: "cn-equity-workbench",
          description:
            "涵盖个股复盘、六状态阶段温度、实盘台账、历史回溯、12格分槽模拟与因子衰减研究",
          filters: [],
          theme: "light",
          status: "PUBLISHED",
          version: 1,
          created_by: null,
          created_at: "2026-03-20T08:00:00Z",
          updated_at: "2026-03-20T08:00:00Z",
          canvas: {
            cols: 24,
            row_height: 30,
            screen_width: 1920,
            screen_height: 1080,
            zone_layout: "FREE_GRID",
            compact_mode: "VERTICAL_COMPACT",
            view_tabs: [
              {
                key: "stock_review",
                label_zh: "个股复盘",
                label_en: "Stock Review",
                widget_ids: [
                  "w_sr_regime_kpi",
                  "w_sr_brief_table",
                  "w_sr_breakout_table",
                  "w_sr_watchlist_table",
                  "w_sr_factor_table",
                ],
              },
              {
                key: "market_regime",
                label_zh: "市场阶段",
                label_en: "Market Regime",
                widget_ids: ["w_mr_sector_table"],
              },
              {
                key: "portfolio_ledger",
                label_zh: "持仓台账",
                label_en: "Portfolio Ledger",
                widget_ids: ["w_pl_holdings_table"],
              },
              {
                key: "historical_backtest",
                label_zh: "历史回溯",
                label_en: "Historical Backtest",
                widget_ids: ["w_hb_bench_compare_table"],
              },
              {
                key: "strategy_sim",
                label_zh: "策略模拟",
                label_en: "Strategy Simulation",
                widget_ids: ["w_ss_traj_chart", "w_ss_shadow_table"],
              },
              {
                key: "factor_research",
                label_zh: "因子研究",
                label_en: "Factor Research",
                widget_ids: ["w_fr_ic_chart"],
              },
            ],
          },
          widgets: [
            {
              id: WIDGET_SR_REGIME_KPI,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "KPI_CARD",
              title: "站上MA20占比",
              position: { x: 0, y: 0, w: 8, h: 4 },
              data_source: { kind: "SQL", sql: "SELECT 62.5 AS value" },
              encoding: { y: "value" },
              options: { widget_key: "w_sr_regime_kpi", unit: "%", decimals: 2 },
              drill: [],
              refresh_mode: "MANUAL",
              refresh_seconds: 60,
              deps: {
                dataset_ids: [],
                type_names: [],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_SR_BRIEF,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "TABLE",
              title: "盘后零幻觉核验简评",
              position: { x: 8, y: 0, w: 16, h: 4 },
              data_source: { kind: "SQL", sql: "SELECT * FROM eq_daily_brief" },
              encoding: {},
              options: { widget_key: "w_sr_brief_table" },
              drill: [],
              refresh_mode: "MANUAL",
              refresh_seconds: 60,
              deps: {
                dataset_ids: [],
                type_names: [],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_SR_BREAKOUT,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "TABLE",
              title: "突破观察",
              position: { x: 0, y: 4, w: 12, h: 6 },
              data_source: {
                kind: "SQL",
                sql: "SELECT * FROM eq_scored_candidates LIMIT 10",
              },
              encoding: {},
              options: {
                widget_key: "w_sr_breakout_table",
                row_inspector: rowInspectorSpec,
              },
              drill: [],
              refresh_mode: "MANUAL",
              refresh_seconds: 60,
              deps: {
                dataset_ids: [],
                type_names: [],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_SR_WATCHLIST,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "TABLE",
              title: "自选跟踪",
              position: { x: 12, y: 4, w: 12, h: 6 },
              data_source: { kind: "SQL", sql: "SELECT * FROM ax.nodes LIMIT 10" },
              encoding: {},
              options: { widget_key: "w_sr_watchlist_table" },
              drill: [],
              refresh_mode: "LIVE",
              refresh_seconds: 30,
              deps: {
                dataset_ids: [],
                type_names: ["ListedSecurity"],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_SR_FACTOR,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "TABLE",
              title: "因子筛选",
              position: { x: 0, y: 10, w: 24, h: 10 },
              data_source: {
                kind: "SQL",
                sql: "SELECT * FROM eq_scored_candidates LIMIT 25",
              },
              encoding: {},
              options: {
                widget_key: "w_sr_factor_table",
                row_inspector: rowInspectorSpec,
              },
              drill: [],
              refresh_mode: "MANUAL",
              refresh_seconds: 60,
              deps: {
                dataset_ids: [],
                type_names: [],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_MR_SECTOR,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "TABLE",
              title: "124申万二级行业涨跌与主力大单净流排行",
              position: { x: 0, y: 0, w: 24, h: 12 },
              data_source: { kind: "SQL", sql: "SELECT * FROM sector_catalog" },
              encoding: {},
              options: { widget_key: "w_mr_sector_table" },
              drill: [],
              refresh_mode: "MANUAL",
              refresh_seconds: 60,
              deps: {
                dataset_ids: [],
                type_names: [],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_PL_HOLDINGS,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "TABLE",
              title: "实盘持仓明细与动态质量体检",
              position: { x: 0, y: 0, w: 24, h: 12 },
              data_source: { kind: "SQL", sql: "SELECT * FROM ax.nodes" },
              encoding: {},
              options: { widget_key: "w_pl_holdings_table" },
              drill: [],
              refresh_mode: "LIVE",
              refresh_seconds: 30,
              deps: {
                dataset_ids: [],
                type_names: ["ListedSecurity"],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_HB_BENCH,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "TABLE",
              title: "多周期与三重基准对照表",
              position: { x: 0, y: 0, w: 24, h: 12 },
              data_source: {
                kind: "SQL",
                sql: "SELECT * FROM triple_benchmarks_daily",
              },
              encoding: {},
              options: { widget_key: "w_hb_bench_compare_table" },
              drill: [],
              refresh_mode: "MANUAL",
              refresh_seconds: 60,
              deps: {
                dataset_ids: [],
                type_names: [],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_SS_TRAJ,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "TRAJECTORY_DRAWDOWN",
              title: "12格×5步净值轨迹与水下回撤",
              position: { x: 0, y: 0, w: 15, h: 11 },
              data_source: {
                kind: "SQL",
                sql: "SELECT * FROM eq_replay_series ORDER BY step_index ASC",
              },
              encoding: {
                x: "step_key",
                y: ["nav_multiple"],
                benchmarks: ["csi300_tr", "csi1000", "core21_ew"],
                drawdown: "drawdown",
              },
              options: {
                widget_key: "w_ss_traj_chart",
                halt_field: "is_halted",
              },
              drill: [],
              refresh_mode: "MANUAL",
              refresh_seconds: 60,
              deps: {
                dataset_ids: [],
                type_names: [],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_SS_SHADOW,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "TABLE",
              title: "固化主模型与待确认影子模型赛马对照",
              position: { x: 15, y: 0, w: 9, h: 11 },
              data_source: {
                kind: "SQL",
                sql: "SELECT * FROM eq_model_comparison",
              },
              encoding: {},
              options: { widget_key: "w_ss_shadow_table" },
              drill: [],
              refresh_mode: "MANUAL",
              refresh_seconds: 60,
              deps: {
                dataset_ids: [],
                type_names: [],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
            {
              id: WIDGET_FR_IC,
              tenant_id: "default",
              dashboard_id: MOCK_DASH_ID,
              widget_kind: "LINE_CHART",
              title: "单因子RankIC衰减曲线",
              position: { x: 0, y: 0, w: 24, h: 10 },
              data_source: {
                kind: "SQL",
                sql: "SELECT * FROM eq_factor_ic_decay",
              },
              encoding: {
                x: "horizon_label",
                y: ["roe_ttm_ic", "large_order_ic", "composite_score_ic"],
              },
              options: { widget_key: "w_fr_ic_chart" },
              drill: [],
              refresh_mode: "MANUAL",
              refresh_seconds: 60,
              deps: {
                dataset_ids: [],
                type_names: [],
                metrics: [],
                alerts: false,
                scenario_ids: [],
              },
              created_at: "2026-03-20T08:00:00Z",
              updated_at: "2026-03-20T08:00:00Z",
            },
          ],
        }),
      });
      return;
    }

    if (
      pathname.startsWith("/api/xblueview/widgets/") &&
      pathname.endsWith("/data") &&
      req.method() === "POST"
    ) {
      const widgetId = pathname.split("/")[4] ?? "";
      const attrJson = buildMockAttributionJson();
      const fulfillWidgetData = async (
        columns: ReadonlyArray<{ name: string; data_type: string }>,
        rows: readonly (readonly unknown[])[]
      ): Promise<void> => {
        await route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            columns,
            rows,
            row_count: rows.length,
            truncated: false,
            generated_at: "2026-03-20T08:00:00Z",
            data_version: "v1",
            drill_level: 0,
          }),
        });
      };

      if (widgetId === WIDGET_SR_REGIME_KPI) {
        await fulfillWidgetData(
          [{ name: "value", data_type: "FLOAT64" }],
          [[62.5]]
        );
        return;
      }

      if (widgetId === WIDGET_SR_BRIEF) {
        await fulfillWidgetData(
          [
            { name: "trade_date", data_type: "STRING" },
            { name: "regime_label", data_type: "STRING" },
            { name: "grounded_status", data_type: "STRING" },
            { name: "brief_markdown", data_type: "STRING" },
          ],
          [
            [
              "2026-03-20",
              "温和回暖",
              "零幻觉核验通过",
              "2026-03-20盘后复盘：市场处于温和回暖阶段，半导体设备上涨3.42%，入选标的北方精机体检分187.00分。",
            ],
          ]
        );
        return;
      }

      if (widgetId === WIDGET_SR_BREAKOUT || widgetId === WIDGET_SR_FACTOR) {
        await fulfillWidgetData(
          [
            { name: "symbol", data_type: "STRING" },
            { name: "security_name", data_type: "STRING" },
            { name: "sector_name", data_type: "STRING" },
            { name: "close_price", data_type: "FLOAT64" },
            { name: "total_score", data_type: "FLOAT64" },
            { name: "rank_score", data_type: "FLOAT64" },
            { name: "rsi_12", data_type: "FLOAT64" },
            { name: "breakout_state", data_type: "STRING" },
            { name: "risk_flags", data_type: "STRING" },
            { name: "attribution_json", data_type: "STRING" },
          ],
          [
            [
              "688012.SH",
              "北方精机",
              "半导体设备",
              48.65,
              187.0,
              96.4,
              44.8,
              "首日突破",
              "正常",
              attrJson,
            ],
            [
              "300750.SZ",
              "华东储能",
              "电池制造",
              192.3,
              172.0,
              93.1,
              48.2,
              "回踩守稳",
              "正常",
              attrJson,
            ],
          ]
        );
        return;
      }

      if (widgetId === WIDGET_SR_WATCHLIST) {
        await fulfillWidgetData(
          [
            { name: "symbol", data_type: "STRING" },
            { name: "security_name", data_type: "STRING" },
            { name: "sector_name", data_type: "STRING" },
            { name: "quality_score", data_type: "FLOAT64" },
          ],
          [["688012.SH", "北方精机", "半导体设备", 187.0]]
        );
        return;
      }

      if (widgetId === WIDGET_SS_TRAJ) {
        await fulfillWidgetData(
          [
            { name: "step_key", data_type: "STRING" },
            { name: "nav_multiple", data_type: "FLOAT64" },
            { name: "csi300_tr", data_type: "FLOAT64" },
            { name: "csi1000", data_type: "FLOAT64" },
            { name: "core21_ew", data_type: "FLOAT64" },
            { name: "drawdown", data_type: "FLOAT64" },
            { name: "is_halted", data_type: "BOOLEAN" },
          ],
          [
            ["2026-01-05", 1.0, 1.0, 1.0, 1.0, 0.0, false],
            ["2026-01-20", 1.06, 1.02, 1.03, 1.04, 0.0, false],
            ["2026-02-05", 1.04, 1.0, 0.99, 1.01, -0.0189, true],
            ["2026-02-25", 1.15, 1.05, 1.06, 1.09, 0.0, false],
            ["2026-03-20", 1.24, 1.08, 1.09, 1.13, 0.0, false],
          ]
        );
        return;
      }

      if (widgetId === WIDGET_SS_SHADOW) {
        await fulfillWidgetData(
          [
            { name: "model_key", data_type: "STRING" },
            { name: "display_name", data_type: "STRING" },
            { name: "maturity", data_type: "STRING" },
            { name: "embargo_steps", data_type: "INT64" },
            { name: "rank_ic_mean", data_type: "FLOAT64" },
            { name: "governance_note", data_type: "STRING" },
          ],
          [
            [
              "d60_core",
              "200分双栏与60步防泄漏主模型",
              "CONFIRMED",
              60,
              0.086,
              "生产固化执行中",
            ],
            [
              "d60_monthly_shadow",
              "月度滚动自学习影子模型",
              "PROPOSED",
              60,
              0.079,
              "草稿隔离观察·待人工晋升",
            ],
          ]
        );
        return;
      }

      if (widgetId === WIDGET_FR_IC) {
        await fulfillWidgetData(
          [
            { name: "horizon_label", data_type: "STRING" },
            { name: "roe_ttm_ic", data_type: "FLOAT64" },
            { name: "large_order_ic", data_type: "FLOAT64" },
            { name: "composite_score_ic", data_type: "FLOAT64" },
          ],
          [
            ["10步", 0.052, 0.068, 0.081],
            ["20步", 0.064, 0.061, 0.085],
            ["40步", 0.075, 0.049, 0.088],
            ["60步", 0.081, 0.041, 0.086],
          ]
        );
        return;
      }

      await fulfillWidgetData(
        [
          { name: "item_key", data_type: "STRING" },
          { name: "title", data_type: "STRING" },
          { name: "metric_val", data_type: "FLOAT64" },
        ],
        [
          ["SW_SEMI_01", "半导体设备", 3.42],
          ["CSI300_TR", "沪深300全收益指数", 8.25],
        ]
      );
      return;
    }

    if (pathname === "/api/analytics/sql/run" && req.method() === "POST") {
      const body = JSON.parse(req.postData() ?? "{}") as Record<
        string,
        unknown
      >;
      state.sqlRunCalls.push(body);
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          columns: [
            { name: "step_key", data_type: "STRING" },
            { name: "open", data_type: "FLOAT64" },
            { name: "high", data_type: "FLOAT64" },
            { name: "low", data_type: "FLOAT64" },
            { name: "close", data_type: "FLOAT64" },
            { name: "volume", data_type: "FLOAT64" },
            { name: "signal_flag", data_type: "BOOLEAN" },
          ],
          rows: [
            {
              step_key: "2026-03-16",
              open: 44.2,
              high: 45.8,
              low: 43.9,
              close: 45.5,
              volume: 12800,
              signal_flag: false,
            },
            {
              step_key: "2026-03-17",
              open: 45.5,
              high: 46.9,
              low: 45.1,
              close: 46.6,
              volume: 15400,
              signal_flag: false,
            },
            {
              step_key: "2026-03-18",
              open: 46.6,
              high: 48.2,
              low: 46.2,
              close: 47.9,
              volume: 21600,
              signal_flag: true,
            },
            {
              step_key: "2026-03-19",
              open: 47.9,
              high: 48.5,
              low: 47.0,
              close: 47.6,
              volume: 13900,
              signal_flag: false,
            },
            {
              step_key: "2026-03-20",
              open: 47.6,
              high: 49.1,
              low: 47.4,
              close: 48.65,
              volume: 19200,
              signal_flag: true,
            },
          ],
          row_count: 5,
          truncated: false,
          sql: String(body.sql ?? ""),
          duration_ms: 6,
        }),
      });
      return;
    }

    if (
      pathname.startsWith("/api/xblue/objects/ListedSecurity/") &&
      pathname.endsWith("/actions/toggle_watchlist") &&
      req.method() === "POST"
    ) {
      const body = JSON.parse(req.postData() ?? "{}") as Record<
        string,
        unknown
      >;
      state.watchedToggledCount += 1;
      state.actionCalls.push({ url: req.url(), body });
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          status: "SUCCEEDED",
          mutated_nodes: 1,
        }),
      });
      return;
    }

    await route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items: [], next_cursor: null }),
    });
  });
}

async function resolveLiveSessionToken(
  request: APIRequestContext,
  coreBaseUrl: string
): Promise<string> {
  const envToken = (process.env.AXPOINT_DEV_TOKEN ?? "").trim();
  if (envToken.length > 0) {
    const meResp = await request.get(`${coreBaseUrl}/api/auth/me`, {
      headers: { Authorization: `Bearer ${envToken}` },
    });
    if (meResp.ok()) {
      return envToken;
    }
  }

  const candidates = [
    process.env.OPS_ADMIN_PASSWORD,
    "Axp#Ops_2026!99",
    "AxPointDemo#2026",
  ].filter((v): v is string => Boolean(v && v.trim()));

  for (const pw of candidates) {
    const resp = await request.post(`${coreBaseUrl}/api/auth/login`, {
      data: { tenant: "default", username: "ops_admin", password: pw },
    });
    if (resp.ok()) {
      const body = (await resp.json()) as { access_token: string };
      return body.access_token;
    }
  }

  throw new Error(
    "Unable to resolve live session token via AXPOINT_DEV_TOKEN or ops_admin login"
  );
}

test.describe("Step 40 Phase 5 cn_equity_research Optional Pack, 6-Tab Workbench & Freeze Governance Journey", () => {
  test("completes all 5 stages: opt-in enablement in Settings -> Ops -> Template Packs, 6-tab immersive workbench, 200-pt 8+8 row inspector + candlestick + watchlist action, triple-benchmark drawdown + PROPOSED shadow comparison, and freeze-preserving-data governance", async ({
    page,
  }) => {
    test.setTimeout(180_000);
    const isLive = process.env.AXPOINT_E2E_LIVE === "1";
    const coreBaseUrl = (
      process.env.CORE_BASE_URL ?? "http://127.0.0.1:9995"
    ).replace(/\/$/, "");

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    const leakedTenantUrls: string[] = [];
    const forbiddenCredentialUrls: string[] = [];

    page.on("console", (msg) => {
      if (msg.type() === "error") {
        consoleErrors.push(msg.text());
      }
    });
    page.on("pageerror", (err) => {
      pageErrors.push(err.message);
    });

    const mockState: MockV5State = {
      packEnabled: false,
      packInstalled: false,
      credentialId: MOCK_CRED_ID,
      watchedToggledCount: 0,
      sqlRunCalls: [],
      actionCalls: [],
      packStateCalls: [],
    };

    let liveToken = "";
    let liveSavedCredentialId: string | null = null;
    let liveSavedConfigJson: Record<string, unknown> = { mode: "OFFLINE_SEED" };

    if (!isLive) {
      await installV5Mocks(
        page,
        mockState,
        leakedTenantUrls,
        forbiddenCredentialUrls
      );
    } else {
      page.on("request", (req) => {
        if (req.url().includes("/api/")) {
          const parsed = new URL(req.url());
          if (parsed.searchParams.has("tenant_id")) {
            leakedTenantUrls.push(req.url());
          }
          if (
            parsed.pathname.startsWith("/api/axhub/credentials/") &&
            parsed.pathname !== "/api/axhub/credentials"
          ) {
            forbiddenCredentialUrls.push(req.url());
          }
        }
      });

      await page.route(
        "**/api/xblueview/dashboards/*/stream",
        async (route: Route) => {
          await route.fulfill({
            status: 200,
            headers: {
              "Content-Type": "text/event-stream",
              "Cache-Control": "no-cache",
            },
            body: ": keepalive\n\n",
          });
        }
      );

      if (coreBaseUrl !== "http://127.0.0.1:9995") {
        await page.route("**/api/**", async (route: Route) => {
          const reqUrl = new URL(route.request().url());
          if (reqUrl.pathname.endsWith("/stream")) {
            await route.fulfill({
              status: 200,
              headers: {
                "Content-Type": "text/event-stream",
                "Cache-Control": "no-cache",
              },
              body: ": keepalive\n\n",
            });
            return;
          }
          const targetUrl = `${coreBaseUrl}${reqUrl.pathname}${reqUrl.search}`;
          try {
            const upstream = await route.fetch({ url: targetUrl });
            await route.fulfill({ response: upstream });
          } catch {
            // Ignore in-flight requests aborted when test finishes tearing down
          }
        });
      }

      liveToken = await resolveLiveSessionToken(page.request, coreBaseUrl);
      await page.addInitScript(
        ({ tok }) => {
          sessionStorage.setItem("axpoint_pat_token", tok);
          sessionStorage.removeItem("axpoint_logged_out");
          localStorage.setItem("axpoint_locale", "zh-CN");
        },
        { tok: liveToken }
      );

      const packsResp = await page.request.get(`${coreBaseUrl}/api/axops/packs`, {
        headers: { Authorization: `Bearer ${liveToken}` },
      });
      expect(packsResp.ok(), await packsResp.text()).toBe(true);
      const packsBody = (await packsResp.json()) as {
        items?: ExtensionPackWire[];
      };
      const livePack = (packsBody.items ?? []).find(
        (p) => p.pack_id === "cn_equity_research"
      );
      expect(livePack).toBeDefined();
      liveSavedCredentialId = livePack?.credential_id ?? null;
      liveSavedConfigJson = livePack?.config_json ?? { mode: "OFFLINE_SEED" };

      if (livePack?.enabled) {
        const presetDisable = await page.request.put(
          `${coreBaseUrl}/api/axops/packs/cn_equity_research/state`,
          {
            headers: {
              Authorization: `Bearer ${liveToken}`,
              "Content-Type": "application/json",
            },
            data: {
              enabled: false,
              credential_id: liveSavedCredentialId,
              config_json: liveSavedConfigJson,
            },
          }
        );
        expect(presetDisable.ok(), await presetDisable.text()).toBe(true);
      }
    }

    await page.setViewportSize({ width: 1440, height: 900 });

    try {
      // =======================================================================
      // Stage 1: Settings -> Ops -> Template Packs -> Enable & Open Workbench
      // =======================================================================
      await page.goto("/settings");
      await expect(page.getByTestId("governance-page")).toBeVisible();
      expect(await collectVisibleJargonLeaks(page)).toEqual([]);

      await page.getByTestId("governance-tab-ops").click();
      await expect(page.getByTestId("axops-page")).toBeVisible();
      await page.getByTestId("axops-tab-templates").click();

      const packsPanel = page.getByTestId("extension-packs-panel");
      await expect(packsPanel).toBeVisible();
      await expect(
        page.getByTestId("extension-packs-default-notice")
      ).toContainText("默认停用");

      const eqCard = page.getByTestId("extension-pack-card-cn_equity_research");
      await expect(eqCard).toBeVisible();
      await expect(eqCard).toContainText("A股时点多因子研究与错期分槽模拟");
      await expect(
        page.getByTestId("extension-pack-status-cn_equity_research")
      ).toContainText("已停用");
      await expect(
        page.getByTestId("extension-pack-flows-cn_equity_research")
      ).toContainText("×0");

      await page.getByTestId("extension-pack-toggle-cn_equity_research").click();
      await expect(
        page.getByTestId("extension-pack-status-cn_equity_research")
      ).toContainText("已启用", { timeout: 15_000 });

      const installBtn = page.getByTestId(
        "extension-pack-install-cn_equity_research"
      );
      if ((await installBtn.count()) > 0) {
        await expect(installBtn).toBeEnabled();
        await installBtn.click();
      }

      const cockpitBtn = page.getByTestId(
        "extension-pack-cockpit-cn_equity_research"
      );
      await expect(cockpitBtn).toBeVisible({ timeout: 20_000 });
      await cockpitBtn.click();
      await expect(page).toHaveURL(/\/view\/cn-equity-workbench\?immersive=1/);

      // =======================================================================
      // Stage 2: 6-Tab Immersive Workbench Navigation & Zero Overflow
      // =======================================================================
      const workbench = page.getByTestId("xblueview-immersive-workbench");
      await expect(workbench).toBeVisible({ timeout: 20_000 });

      const topBarBox = await page.getByTestId("immersive-top-bar").boundingBox();
      expect(topBarBox?.height ?? 999).toBeLessThanOrEqual(44);

      const expectedTabs: ReadonlyArray<{ key: string; label: string }> = [
        { key: "stock_review", label: "个股复盘" },
        { key: "market_regime", label: "市场阶段" },
        { key: "portfolio_ledger", label: "持仓台账" },
        { key: "historical_backtest", label: "历史回溯" },
        { key: "strategy_sim", label: "策略模拟" },
        { key: "factor_research", label: "因子研究" },
      ];

      const tabsBar = page.getByTestId("view-tabs-bar");
      await expect(tabsBar).toBeVisible();
      for (const tabSpec of expectedTabs) {
        const tabBtn = page.getByTestId(`view-tab-${tabSpec.key}`);
        await expect(tabBtn).toBeVisible();
        await expect(tabBtn).toContainText(tabSpec.label);
      }

      for (const tabSpec of expectedTabs) {
        await page.getByTestId(`view-tab-${tabSpec.key}`).click();
        await expect(page).toHaveURL(new RegExp(`tab=${tabSpec.key}`));
        await expect(
          page.locator("[data-testid^='widget-frame-']").first()
        ).toBeVisible({ timeout: 20_000 });
        const noOverflow = await page.evaluate(
          () => document.documentElement.scrollWidth <= window.innerWidth
        );
        expect(noOverflow).toBe(true);
        expect(await collectVisibleJargonLeaks(page)).toEqual([]);
      }

      // =======================================================================
      // Stage 3: Stock Review -> Factor Table -> 200-pt 8+8 Row Inspector & Action
      // =======================================================================
      await page.getByTestId("view-tab-stock_review").click();
      const factorFrame = page
        .locator("[data-widget-kind='TABLE']")
        .filter({ has: page.locator("h4", { hasText: "因子筛选" }) })
        .first();
      await expect(factorFrame).toBeVisible({ timeout: 20_000 });

      const firstCandidateRow = factorFrame.getByTestId("table-row-0");
      await expect(firstCandidateRow).toBeVisible({ timeout: 20_000 });
      await firstCandidateRow.click();

      const drawer = page.getByTestId("row-inspector-drawer");
      await expect(drawer).toBeVisible();

      const formulaBar = page.getByTestId("inspector-formula-bar");
      await expect(formulaBar).toBeVisible();
      await expect(formulaBar).toContainText(/clip\(100\s*\+\s*[\d.]+\s*-\s*[\d.]+,\s*0,\s*200\)\s*=\s*[\d.]+/);
      await expect(page.getByTestId("inspector-identity-badge")).toContainText(
        "恒等核验"
      );

      await expect(
        page.getByTestId("inspector-attribution-columns")
      ).toBeVisible();
      const leftCol = page.getByTestId("inspector-column-left");
      const rightCol = page.getByTestId("inspector-column-right");
      await expect(leftCol).toContainText("基本面与估值");
      await expect(rightCol).toContainText("量价回撤与资金流");

      const leftItemCount = await leftCol
        .locator(
          "[data-testid^='inspector-active-item-'], [data-testid='inspector-muted-item']"
        )
        .count();
      const rightItemCount = await rightCol
        .locator(
          "[data-testid^='inspector-active-item-'], [data-testid='inspector-muted-item']"
        )
        .count();
      expect(leftItemCount).toBe(8);
      expect(rightItemCount).toBe(8);

      const subChartCanvas = page
        .getByTestId("inspector-subchart")
        .locator("canvas")
        .first();
      await expect(subChartCanvas).toBeVisible({ timeout: 20_000 });
      const subBox = await subChartCanvas.boundingBox();
      expect(subBox?.width ?? 0).toBeGreaterThan(100);
      expect(subBox?.height ?? 0).toBeGreaterThan(80);

      await expect(page.getByTestId("inspector-quick-actions")).toBeVisible();
      await page
        .getByTestId("inspector-quick-action-btn-toggle_watchlist")
        .click();
      await expect(page.getByTestId("inspector-action-modal")).toBeVisible();
      await page
        .getByTestId("inspector-action-input-note")
        .fill("盘后右侧突破重点跟踪");
      await page.getByTestId("inspector-action-submit-btn").click();
      await expect(page.getByTestId("inspector-action-modal")).toBeHidden({
        timeout: 15_000,
      });
      await expect(page.getByTestId("inspector-quick-actions")).toContainText(
        "已执行：切换自选"
      );

      await page.getByTestId("row-inspector-close-btn").click();
      await expect(drawer).toBeHidden();

      // =======================================================================
      // Stage 4: Strategy Sim -> TRAJECTORY_DRAWDOWN Canvas & PROPOSED Shadow Model
      // =======================================================================
      await page.getByTestId("view-tab-strategy_sim").click();
      const trajFrame = page
        .locator("[data-widget-kind='TRAJECTORY_DRAWDOWN']")
        .first();
      await expect(trajFrame).toBeVisible({ timeout: 20_000 });

      const trajCanvas = trajFrame.locator("canvas").first();
      await expect(trajCanvas).toBeVisible({ timeout: 20_000 });
      const trajBox = await trajCanvas.boundingBox();
      expect(trajBox?.width ?? 0).toBeGreaterThan(100);
      expect(trajBox?.height ?? 0).toBeGreaterThan(80);

      const shadowFrame = page
        .locator("[data-widget-kind='TABLE']")
        .filter({
          has: page.locator("h4", {
            hasText: "固化主模型与待确认影子模型赛马对照",
          }),
        })
        .first();
      await expect(shadowFrame).toBeVisible({ timeout: 20_000 });
      await expect(shadowFrame).toContainText("d60_core");
      await expect(shadowFrame).toContainText("d60_monthly_shadow");
      await expect(shadowFrame).toContainText("PROPOSED");

      // =======================================================================
      // Stage 5: Disable Pack -> Freeze Confirmation -> Historical Data Readable
      // =======================================================================
      await page.goto("/settings?section=ops&tab=templates");
      await expect(page.getByTestId("extension-packs-panel")).toBeVisible();
      await expect(
        page.getByTestId("extension-pack-status-cn_equity_research")
      ).toContainText("已启用");

      await page.getByTestId("extension-pack-toggle-cn_equity_research").click();
      const disableModal = page.getByTestId("extension-pack-disable-modal");
      await expect(disableModal).toBeVisible();
      await expect(disableModal).toContainText("完整保留");
      await page.getByTestId("confirm-disable-pack-btn").click();

      await expect(
        page.getByTestId("extension-pack-status-cn_equity_research")
      ).toContainText("已停用", { timeout: 15_000 });
      await expect(
        page.getByTestId("extension-pack-flows-cn_equity_research")
      ).toContainText("×0");

      await page.goto("/view/cn-equity-workbench?immersive=1");
      await expect(
        page.getByTestId("xblueview-immersive-workbench")
      ).toBeVisible({ timeout: 20_000 });
      const frozenFactorFrame = page
        .locator("[data-widget-kind='TABLE']")
        .filter({ has: page.locator("h4", { hasText: "因子筛选" }) })
        .first();
      await expect(frozenFactorFrame.getByTestId("table-row-0")).toBeVisible({
        timeout: 20_000,
      });

      if (!isLive) {
        expect(mockState.sqlRunCalls.length).toBeGreaterThanOrEqual(1);
        expect(String(mockState.sqlRunCalls[0]?.sql ?? "")).toContain(
          ":entity_key"
        );
        expect(mockState.actionCalls.length).toBe(1);
      }

      expect(leakedTenantUrls).toEqual([]);
      expect(forbiddenCredentialUrls).toEqual([]);
      expect(consoleErrors).toEqual([]);
      expect(pageErrors).toEqual([]);
    } finally {
      if (isLive && liveToken) {
        await page.request.put(
          `${coreBaseUrl}/api/axops/packs/cn_equity_research/state`,
          {
            headers: {
              Authorization: `Bearer ${liveToken}`,
              "Content-Type": "application/json",
            },
            data: {
              enabled: true,
              credential_id: liveSavedCredentialId,
              config_json: liveSavedConfigJson,
            },
          }
        );
      }
    }
  });
});

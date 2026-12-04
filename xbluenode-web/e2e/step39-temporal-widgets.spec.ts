import { expect, type Page, type Route, test } from "@playwright/test";
import { chooseSelectOption } from "./helpers";

const DASHBOARD_ID = "00000000-0000-0000-0000-000000003901";
const WIDGET_CANDLE_ID = "00000000-0000-0000-0000-000000003911";
const WIDGET_TRAJ_ID = "00000000-0000-0000-0000-000000003912";
const WIDGET_TABLE_ID = "00000000-0000-0000-0000-000000003913";
const REPLAY_ID = "00000000-0000-0000-0000-000000003921";

interface Step39MockTracker {
  readonly sqlRunCalls: Array<Record<string, unknown>>;
  readonly objectActionCalls: Array<{
    url: string;
    body: Record<string, unknown>;
  }>;
  readonly packStateCalls: Array<{
    packId: string;
    body: Record<string, unknown>;
  }>;
  readonly forbiddenCredentialsUrls: string[];
  packEnabled: boolean;
  packCredentialId: string | null;
}

async function installStep39Mocks(
  page: Page,
  consoleErrors: string[],
  pageErrors: string[]
): Promise<Step39MockTracker> {
  const tracker: Step39MockTracker = {
    sqlRunCalls: [],
    objectActionCalls: [],
    packStateCalls: [],
    forbiddenCredentialsUrls: [],
    packEnabled: false,
    packCredentialId: null,
  };

  page.on("console", (msg) => {
    if (msg.type() === "error") {
      consoleErrors.push(msg.text());
    }
  });
  page.on("pageerror", (err) => {
    pageErrors.push(err.message);
  });

  await page.addInitScript(() => {
    sessionStorage.setItem("axpoint_pat_token", "axp_step39_e2e_token");
    localStorage.setItem("axpoint_locale", "zh-CN");
  });

  await page.route("**/favicon.ico", async (route: Route) => {
    await route.fulfill({ status: 204, body: "" });
  });

  await page.route("**/api/**", async (route: Route) => {
    const req = route.request();
    const url = new URL(req.url());
    const { pathname } = url;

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
          access_token: "axp_step39_e2e_token",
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
          username: "admin",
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
            "OPS_ADMIN",
          ],
          token_kind: "DEV_STATIC",
        }),
      });
      return;
    }

    if (pathname.endsWith("/stream") && pathname.startsWith("/api/xblueview/dashboards/")) {
      await route.fulfill({
        status: 200,
        contentType: "text/event-stream",
        body: ": connected\n\n",
      });
      return;
    }

    if (
      pathname === "/api/xblueview/dashboards/by-slug/temporal-ops-workbench" &&
      req.method() === "GET"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: DASHBOARD_ID,
          tenant_id: "default",
          name: "多维时序运行工作台",
          slug: "temporal-ops-workbench",
          description: "高密度区间与轨迹归因看板",
          filters: [],
          theme: "light",
          status: "PUBLISHED",
          version: 2,
          created_by: null,
          created_at: "2026-03-10T08:00:00Z",
          updated_at: "2026-03-10T08:00:00Z",
          canvas: {
            cols: 24,
            row_height: 30,
            screen_width: 1920,
            screen_height: 1080,
            zone_layout: "FREE_GRID",
            compact_mode: "VERTICAL_COMPACT",
            view_tabs: [
              {
                key: "overview",
                label_zh: "全域总览",
                label_en: "Overview",
                widget_ids: [
                  WIDGET_CANDLE_ID,
                  WIDGET_TRAJ_ID,
                  WIDGET_TABLE_ID,
                ],
              },
              {
                key: "envelope",
                label_zh: "区间包络",
                label_en: "Envelope",
                widget_ids: [WIDGET_CANDLE_ID],
              },
              {
                key: "trajectory",
                label_zh: "轨迹回撤",
                label_en: "Trajectory",
                widget_ids: [WIDGET_TRAJ_ID],
              },
              {
                key: "attribution",
                label_zh: "评分体检",
                label_en: "Attribution",
                widget_ids: [WIDGET_TABLE_ID],
              },
              {
                key: "dispatch",
                label_zh: "协同台账",
                label_en: "Ledger",
                widget_ids: [WIDGET_TABLE_ID],
              },
            ],
          },
          widgets: [
            {
              id: WIDGET_CANDLE_ID,
              tenant_id: "default",
              dashboard_id: DASHBOARD_ID,
              widget_kind: "RANGE_CANDLESTICK",
              title: "传感四值包络",
              position: { x: 0, y: 0, w: 12, h: 9 },
              data_source: { kind: "SQL", sql: "SELECT * FROM unit_bars" },
              encoding: {
                x: "step_key",
                open: "open",
                high: "high",
                low: "low",
                close: "close",
                volume: "volume",
              },
              options: {
                ma_periods: [3, 5],
                signal_flag_field: "signal_flag",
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
              created_at: "2026-03-10T08:00:00Z",
              updated_at: "2026-03-10T08:00:00Z",
            },
            {
              id: WIDGET_TRAJ_ID,
              tenant_id: "default",
              dashboard_id: DASHBOARD_ID,
              widget_kind: "TRAJECTORY_DRAWDOWN",
              title: "累计轨迹与水下回撤",
              position: { x: 12, y: 0, w: 12, h: 9 },
              data_source: { kind: "SQL", sql: "SELECT * FROM replay_curve" },
              encoding: {
                x: "step_key",
                y: ["nav_multiple"],
                benchmarks: ["bench_1", "bench_2"],
                drawdown: "drawdown",
              },
              options: {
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
              created_at: "2026-03-10T08:00:00Z",
              updated_at: "2026-03-10T08:00:00Z",
            },
            {
              id: WIDGET_TABLE_ID,
              tenant_id: "default",
              dashboard_id: DASHBOARD_ID,
              widget_kind: "TABLE",
              title: "实体截面归因表",
              position: { x: 0, y: 9, w: 24, h: 8 },
              data_source: { kind: "SQL", sql: "SELECT * FROM unit_scores" },
              encoding: {},
              options: {
                row_inspector: {
                  enabled: true,
                  entity_key_column: "unit_code",
                  title_column: "unit_name",
                  score_column: "total_score",
                  attribution_column: "attribution_json",
                  detail_series_sql:
                    "SELECT step_key, open, high, low, close, volume, signal_flag FROM unit_bars WHERE unit_code = :entity_key",
                  detail_series_widget_kind: "RANGE_CANDLESTICK",
                  quick_actions: [
                    {
                      label_zh: "记入台账",
                      label_en: "Log Entry",
                      subgraph_slug: "grid_ops",
                      node_type: "DispatchUnit",
                      action_name: "log_ledger",
                    },
                  ],
                },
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
              created_at: "2026-03-10T08:00:00Z",
              updated_at: "2026-03-10T08:00:00Z",
            },
          ],
        }),
      });
      return;
    }

    if (
      pathname === `/api/xblueview/widgets/${WIDGET_CANDLE_ID}/data` &&
      req.method() === "POST"
    ) {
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
            ["2026-03-01", 100.2, 106.5, 99.1, 104.8, 1240, false],
            ["2026-03-02", 104.8, 105.6, 100.4, 101.2, 980, true],
            ["2026-03-03", 101.2, 109.4, 100.8, 108.6, 1520, false],
            ["2026-03-04", 108.6, 112.0, 107.2, 111.0, 1680, false],
            ["2026-03-05", 111.0, 113.5, 108.9, 109.7, 1190, false],
          ],
          row_count: 5,
          truncated: false,
          generated_at: "2026-03-10T08:00:00Z",
          data_version: "v1",
          drill_level: 0,
        }),
      });
      return;
    }

    if (
      pathname === `/api/xblueview/widgets/${WIDGET_TRAJ_ID}/data` &&
      req.method() === "POST"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          columns: [
            { name: "step_key", data_type: "STRING" },
            { name: "nav_multiple", data_type: "FLOAT64" },
            { name: "bench_1", data_type: "FLOAT64" },
            { name: "bench_2", data_type: "FLOAT64" },
            { name: "drawdown", data_type: "FLOAT64" },
            { name: "is_halted", data_type: "BOOLEAN" },
          ],
          rows: [
            ["2026-03-01", 1.0, 1.0, 1.0, 0.0, false],
            ["2026-03-02", 1.06, 1.02, 1.01, 0.0, false],
            ["2026-03-03", 1.01, 0.99, 0.98, -0.047, true],
            ["2026-03-04", 0.98, 0.97, 0.97, -0.075, true],
            ["2026-03-05", 1.11, 1.04, 1.02, 0.0, false],
          ],
          row_count: 5,
          truncated: false,
          generated_at: "2026-03-10T08:00:00Z",
          data_version: "v1",
          drill_level: 0,
        }),
      });
      return;
    }

    if (
      pathname === `/api/xblueview/widgets/${WIDGET_TABLE_ID}/data` &&
      req.method() === "POST"
    ) {
      const attrPayload = JSON.stringify({
        baseline: 100,
        min_score: 0,
        max_score: 200,
        total_score: 126,
        groups: [
          {
            group_key: "strengths",
            title_zh: "正向增益",
            title_en: "Strengths",
            items: [
              {
                key: "load_balance",
                label_zh: "负载均衡度",
                label_en: "Load Balance",
                raw_value: "94.2%",
                points: 22,
                status: "ACTIVE",
              },
              {
                key: "thermal_margin",
                label_zh: "温升裕度",
                label_en: "Thermal Margin",
                raw_value: "18.5C",
                points: 12,
                status: "ACTIVE",
              },
              {
                key: "muted_probe",
                label_zh: "离线探头",
                label_en: "Offline Probe",
                raw_value: null,
                points: 15,
                status: "MUTED",
              },
            ],
          },
          {
            group_key: "penalties",
            title_zh: "约束扣减",
            title_en: "Penalties",
            items: [
              {
                key: "harmonic_drift",
                label_zh: "谐波偏移",
                label_en: "Harmonic Drift",
                raw_value: "3.1%",
                points: -8,
                status: "ACTIVE",
              },
            ],
          },
        ],
        shap_top_features: [
          {
            feature: "f_load_ratio",
            label_zh: "负载率贡献",
            label_en: "Load Feature",
            contribution: 0.24,
          },
        ],
        risk_badges: ["无异常事件"],
      });

      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          columns: [
            { name: "unit_code", data_type: "STRING" },
            { name: "unit_name", data_type: "STRING" },
            { name: "total_score", data_type: "FLOAT64" },
            { name: "attribution_json", data_type: "STRING" },
          ],
          rows: [["UNIT-101", "城北变主单元", 126, attrPayload]],
          row_count: 1,
          truncated: false,
          generated_at: "2026-03-10T08:00:00Z",
          data_version: "v1",
          drill_level: 0,
        }),
      });
      return;
    }

    if (pathname === "/api/analytics/sql/run" && req.method() === "POST") {
      const body = JSON.parse(req.postData() ?? "{}") as Record<
        string,
        unknown
      >;
      tracker.sqlRunCalls.push(body);
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          columns: [
            {
              name: "step_key",
              data_type: "STRING",
              pii_category: "NONE",
              masked: false,
            },
            {
              name: "open",
              data_type: "FLOAT64",
              pii_category: "NONE",
              masked: false,
            },
            {
              name: "high",
              data_type: "FLOAT64",
              pii_category: "NONE",
              masked: false,
            },
            {
              name: "low",
              data_type: "FLOAT64",
              pii_category: "NONE",
              masked: false,
            },
            {
              name: "close",
              data_type: "FLOAT64",
              pii_category: "NONE",
              masked: false,
            },
            {
              name: "volume",
              data_type: "FLOAT64",
              pii_category: "NONE",
              masked: false,
            },
            {
              name: "signal_flag",
              data_type: "BOOLEAN",
              pii_category: "NONE",
              masked: false,
            },
          ],
          rows: [
            {
              step_key: "2026-03-01",
              open: 100.0,
              high: 105.0,
              low: 98.5,
              close: 104.2,
              volume: 820,
              signal_flag: false,
            },
            {
              step_key: "2026-03-02",
              open: 104.2,
              high: 108.0,
              low: 103.0,
              close: 107.4,
              volume: 940,
              signal_flag: true,
            },
            {
              step_key: "2026-03-03",
              open: 107.4,
              high: 109.2,
              low: 104.8,
              close: 106.1,
              volume: 760,
              signal_flag: false,
            },
          ],
          row_count: 3,
          truncated: false,
          sql: String(body.sql ?? ""),
          duration_ms: 8,
        }),
      });
      return;
    }

    if (
      pathname === "/api/xblue/objects/DispatchUnit/UNIT-101/actions/log_ledger" &&
      req.method() === "POST"
    ) {
      const body = JSON.parse(req.postData() ?? "{}") as Record<
        string,
        unknown
      >;
      tracker.objectActionCalls.push({ url: req.url(), body });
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

    if (pathname === "/api/axops/templates" && req.method() === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: "supply_chain",
              name: "多级仓储协同模板",
              version: "1.0.0",
              industry: "物流协同",
              description: "标准内置静态模板包",
              pack_kind: "STANDARD",
              contents: {
                schema: "schema.json",
                datasets: [],
                flows: ["flow.json"],
                dashboards: ["dash.json"],
                agents: [],
              },
              sha256: { "schema.json": "abc" },
            },
            {
              id: "grid_temporal_ext",
              name: "高频传感时序扩展包",
              version: "1.2.0",
              industry: "能源调度",
              description: "受控外部遥测流与截面评分扩展包",
              pack_kind: "EXTENSION",
              contents: {
                schema: "schema.json",
                datasets: [],
                flows: ["daily_eval.json"],
                dashboards: ["temporal-ops-workbench.json"],
                agents: [],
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
        body: JSON.stringify({ items: [] }),
      });
      return;
    }

    if (pathname === "/api/axops/packs" && req.method() === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              pack_id: "grid_temporal_ext",
              name: "高频传感时序扩展包",
              version: "1.2.0",
              industry: "能源调度",
              description: "受控外部遥测流与截面评分扩展包",
              enabled: tracker.packEnabled,
              install_status: null,
              install_id: null,
              credential_id: tracker.packCredentialId,
              credential_name: tracker.packCredentialId
                ? "遥测网关密钥槽"
                : null,
              config_json: {},
              active_flow_count: tracker.packEnabled ? 1 : 0,
              primary_dashboard_slug: "temporal-ops-workbench",
              updated_at: "2026-03-10T08:00:00Z",
            },
          ],
          next_cursor: null,
        }),
      });
      return;
    }

    if (
      pathname === "/api/axops/packs/grid_temporal_ext/state" &&
      req.method() === "PUT"
    ) {
      const body = JSON.parse(req.postData() ?? "{}") as Record<
        string,
        unknown
      >;
      tracker.packStateCalls.push({ packId: "grid_temporal_ext", body });
      tracker.packEnabled = Boolean(body.enabled);
      tracker.packCredentialId =
        typeof body.credential_id === "string" ? body.credential_id : null;
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          pack_id: "grid_temporal_ext",
          name: "高频传感时序扩展包",
          version: "1.2.0",
          industry: "能源调度",
          description: "受控外部遥测流与截面评分扩展包",
          enabled: tracker.packEnabled,
          install_status: null,
          install_id: null,
          credential_id: tracker.packCredentialId,
          credential_name: tracker.packCredentialId
            ? "遥测网关密钥槽"
            : null,
          config_json: {},
          active_flow_count: tracker.packEnabled ? 1 : 0,
          primary_dashboard_slug: "temporal-ops-workbench",
          updated_at: "2026-03-10T08:05:00Z",
        }),
      });
      return;
    }

    if (pathname === "/api/axhub/credentials") {
      tracker.forbiddenCredentialsUrls.push(req.url());
      await route.fulfill({
        status: 404,
        contentType: "application/json",
        body: JSON.stringify({
          error_code: "NOT_FOUND",
          message: "endpoint does not exist",
        }),
      });
      return;
    }

    if (pathname === "/api/axhub/connections" && req.method() === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: "00000000-0000-0000-0000-000000003990",
              name: "遥测网关密钥槽",
              connector_type: "EXTENSION_FEED",
              config: { pack_id: "grid_temporal_ext" },
              credential_id: "00000000-0000-0000-0000-000000003999",
              secret_fields_set: ["api_token"],
              allow_private_network: false,
              status: "READY",
              last_test_message: "ok",
              last_tested_at: "2026-03-10T08:00:00Z",
              created_by: null,
              created_at: "2026-03-10T08:00:00Z",
              updated_at: "2026-03-10T08:00:00Z",
            },
            {
              id: "00000000-0000-0000-0000-000000003991",
              name: "本地无密钥只读源",
              connector_type: "SQLITE",
              config: {},
              credential_id: null,
              secret_fields_set: [],
              allow_private_network: false,
              status: "READY",
              last_test_message: "ok",
              last_tested_at: "2026-03-10T08:00:00Z",
              created_by: null,
              created_at: "2026-03-10T08:00:00Z",
              updated_at: "2026-03-10T08:00:00Z",
            },
          ],
          next_cursor: null,
        }),
      });
      return;
    }

    if (
      pathname === "/api/axops/health/deep" ||
      pathname === "/api/axops/outbox/stats" ||
      pathname === "/api/axops/system/info"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(
          pathname.endsWith("/info")
            ? {
                version: "0.5.0",
                env: "test",
                tenant_id: "default",
                uptime_s: 120,
                data_root: "/tmp",
                template_packs_count: 2,
                demo_enabled: false,
              }
            : pathname.endsWith("/stats")
              ? { lag_s: 0, pending: 0 }
              : {
                  database: { ok: true, latency_ms: 1, replication_lag_s: null },
                  parser: { ok: true, version: "0.5.0" },
                  lake: { ok: true, snapshot_id: 1 },
                  llm: { ok: true, provider: "mock" },
                  embed: { ok: true, provider: "mock" },
                  disk: { ok: true, data_root_free_bytes: 10_000_000_000 },
                  jobs: {
                    pending: 0,
                    running: 0,
                    failed_24h: 0,
                    oldest_pending_s: 0,
                  },
                  outbox: { lag_s: 0, pending: 0 },
                  migrations: { ok: true, current: 22, pending: 0 },
                  version: "0.5.0",
                }
        ),
      });
      return;
    }

    if (pathname === "/api/axsim/sandboxes" && req.method() === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify([]),
      });
      return;
    }

    if (pathname === "/api/axsim/replays" && req.method() === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: REPLAY_ID,
              subgraph_slug: "main",
              name: "全起跑点容量分槽回放",
              spec: {
                panel_dataset: "scored_panel",
                origin_mode: "ALL_ORIGINS",
                slot_count: 12,
                rebalance_interval_steps: 5,
                tenure_steps: 60,
              },
              status: "SUCCEEDED",
              summary_json: {
                primary: {
                  terminal_multiple: 1.44,
                  max_drawdown: 0.072,
                  retention_rate: 0.35,
                },
                cohort: {
                  origin_count: 36,
                  terminal_multiple_mean: 1.39,
                  terminal_multiple_p10: 1.15,
                  terminal_multiple_p50: 1.38,
                  terminal_multiple_p90: 1.66,
                  max_drawdown_p50: 0.081,
                  positive_excess_win_rate: { bench_1: 0.78 },
                },
              },
              series_lake_table: "replay_series_01",
              error_message: null,
              created_by: null,
              created_at: "2026-03-10T08:00:00Z",
              finished_at: "2026-03-10T08:00:02Z",
            },
          ],
          next_cursor: null,
        }),
      });
      return;
    }

    if (
      pathname === `/api/axsim/replays/${REPLAY_ID}/series` &&
      req.method() === "GET"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          replay_id: REPLAY_ID,
          series: [
            {
              step_index: 0,
              step_key: "2026-03-01",
              regime_code: "NORMAL",
              is_halted: false,
              active_slots: 4,
              cash: 200000,
              equity: 300000,
              nav_multiple: 1.0,
              drawdown: 0.0,
              benchmark_multiples: { main_ref: 1.0 },
              excess_multiples: { main_ref: 0.0 },
            },
            {
              step_index: 1,
              step_key: "2026-03-02",
              regime_code: "HALT",
              is_halted: true,
              active_slots: 4,
              cash: 200000,
              equity: 294000,
              nav_multiple: 0.98,
              drawdown: -0.02,
              benchmark_multiples: { main_ref: 0.97 },
              excess_multiples: { main_ref: 0.01 },
            },
            {
              step_index: 2,
              step_key: "2026-03-03",
              regime_code: "NORMAL",
              is_halted: false,
              active_slots: 8,
              cash: 100000,
              equity: 336000,
              nav_multiple: 1.12,
              drawdown: 0.0,
              benchmark_multiples: { main_ref: 1.03 },
              excess_multiples: { main_ref: 0.09 },
            },
          ],
          final_slots: [],
        }),
      });
      return;
    }

    await route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items: [] }),
    });
  });

  return tracker;
}

test.describe("Step 39 High-Density Temporal Widgets, Row Inspector & Pack Governance", () => {
  test("1. RANGE_CANDLESTICK and TRAJECTORY_DRAWDOWN render non-zero canvases in light & dark themes + RowInspectorDrawer loop", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    const tracker = await installStep39Mocks(page, consoleErrors, pageErrors);

    await page.goto("/view/temporal-ops-workbench");

    const candleCanvas = page
      .getByTestId(`widget-chart-${WIDGET_CANDLE_ID}`)
      .locator("canvas")
      .first();
    const trajCanvas = page
      .getByTestId(`widget-chart-${WIDGET_TRAJ_ID}`)
      .locator("canvas")
      .first();

    await expect(candleCanvas).toBeVisible();
    await expect(trajCanvas).toBeVisible();

    const lightCandleBox = await candleCanvas.boundingBox();
    const lightTrajBox = await trajCanvas.boundingBox();
    expect(lightCandleBox?.width ?? 0).toBeGreaterThan(100);
    expect(lightCandleBox?.height ?? 0).toBeGreaterThan(80);
    expect(lightTrajBox?.width ?? 0).toBeGreaterThan(100);
    expect(lightTrajBox?.height ?? 0).toBeGreaterThan(80);

    // Switch to dark theme and verify both canvases stay alive with non-zero dimensions
    await page.evaluate(() => {
      document.documentElement.classList.add("dark");
      localStorage.setItem("axpoint_theme", "dark");
      window.dispatchEvent(new Event("storage"));
    });
    const darkCandleBox = await candleCanvas.boundingBox();
    const darkTrajBox = await trajCanvas.boundingBox();
    expect(darkCandleBox?.width ?? 0).toBeGreaterThan(100);
    expect(darkTrajBox?.width ?? 0).toBeGreaterThan(100);

    // Click table row to open RowInspectorDrawer
    await page
      .getByTestId(`widget-table-${WIDGET_TABLE_ID}`)
      .getByTestId("table-row-0")
      .click();

    const drawer = page.getByTestId("row-inspector-drawer");
    await expect(drawer).toBeVisible();

    // Formula identity bar
    const formulaBar = page.getByTestId("inspector-formula-bar");
    await expect(formulaBar).toContainText("clip(100 + 34 - 8, 0, 200) = 126");
    await expect(page.getByTestId("inspector-identity-badge")).toContainText(
      "恒等核验"
    );

    // Dual-column attribution + MUTED item pill
    await expect(page.getByTestId("inspector-attribution-columns")).toBeVisible();
    const mutedPill = page.getByTestId("inspector-muted-item");
    await expect(mutedPill).toBeVisible();
    await expect(mutedPill).toContainText("离线探头");
    await expect(mutedPill).toContainText("-");

    // Parameterized SQL sub-chart
    const subChartCanvas = page
      .getByTestId("inspector-subchart")
      .locator("canvas")
      .first();
    await expect(subChartCanvas).toBeVisible();
    const subBox = await subChartCanvas.boundingBox();
    expect(subBox?.width ?? 0).toBeGreaterThan(100);
    expect(subBox?.height ?? 0).toBeGreaterThan(80);
    expect(tracker.sqlRunCalls.length).toBeGreaterThanOrEqual(1);
    expect(tracker.sqlRunCalls[0]?.params).toEqual({ entity_key: "UNIT-101" });
    expect(String(tracker.sqlRunCalls[0]?.sql ?? "")).toContain(":entity_key");

    // Quick Action trigger -> parameter modal -> invoke object action
    await expect(page.getByTestId("inspector-quick-actions")).toBeVisible();
    await page.getByTestId("inspector-quick-action-btn-log_ledger").click();
    await expect(page.getByTestId("inspector-action-modal")).toBeVisible();
    await page.getByTestId("inspector-action-input-note").fill("巡检复核通过");
    await page.getByTestId("inspector-action-submit-btn").click();

    await expect(page.getByTestId("inspector-action-modal")).toBeHidden();
    expect(tracker.objectActionCalls.length).toBe(1);
    expect(tracker.objectActionCalls[0]?.url).toContain(
      "/api/xblue/objects/DispatchUnit/UNIT-101/actions/log_ledger?subgraph=grid_ops"
    );
    expect(tracker.objectActionCalls[0]?.body.inputs).toEqual({
      note: "巡检复核通过",
    });

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("2. ?immersive=1 workbench renders <=44px top bar, switches view_tabs cleanly, and avoids viewport overflow", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    await installStep39Mocks(page, consoleErrors, pageErrors);

    await page.setViewportSize({ width: 1366, height: 768 });
    await page.goto("/view/temporal-ops-workbench?immersive=1");

    const workbench = page.getByTestId("xblueview-immersive-workbench");
    await expect(workbench).toBeVisible();

    const topBar = page.getByTestId("immersive-top-bar");
    const topBarBox = await topBar.boundingBox();
    expect(topBarBox?.height ?? 999).toBeLessThanOrEqual(44);

    const tabsBar = page.getByTestId("view-tabs-bar");
    await expect(tabsBar).toBeVisible();
    await expect(page.getByTestId(`widget-chart-${WIDGET_CANDLE_ID}`)).toBeVisible();
    await expect(page.getByTestId(`widget-chart-${WIDGET_TRAJ_ID}`)).toBeVisible();

    // Switch to Trajectory tab
    await page.getByTestId("view-tab-trajectory").click();
    await expect(page).toHaveURL(/immersive=1/);
    await expect(page).toHaveURL(/tab=trajectory/);
    await expect(page.getByTestId(`widget-chart-${WIDGET_TRAJ_ID}`)).toBeVisible();
    await expect(page.getByTestId(`widget-chart-${WIDGET_CANDLE_ID}`)).toHaveCount(
      0
    );

    const noHorizontalOverflow = await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth
    );
    expect(noHorizontalOverflow).toBe(true);
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("3. ExtensionPacksPanel default disabled state, credential bind + enable, freeze-preserving-data disable, and AxSim PanelReplayPanel", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    const tracker = await installStep39Mocks(page, consoleErrors, pageErrors);

    await page.goto("/ops?tab=templates");

    const packsPanel = page.getByTestId("extension-packs-panel");
    await expect(packsPanel).toBeVisible();

    const packCard = page.getByTestId("extension-pack-card-grid_temporal_ext");
    await expect(packCard).toBeVisible();
    await expect(
      page.getByTestId("extension-pack-status-grid_temporal_ext")
    ).toContainText("已停用");
    await expect(
      page.getByTestId("extension-pack-install-grid_temporal_ext")
    ).toBeDisabled();

    // Select encrypted credential via CustomSelect and enable pack
    await chooseSelectOption(
      page,
      "extension-pack-credential-grid_temporal_ext",
      "00000000-0000-0000-0000-000000003999"
    );
    await page.getByTestId("extension-pack-toggle-grid_temporal_ext").click();

    await expect(
      page.getByTestId("extension-pack-status-grid_temporal_ext")
    ).toContainText("已启用");
    await expect(
      page.getByTestId("extension-pack-install-grid_temporal_ext")
    ).toBeEnabled();
    expect(tracker.packStateCalls[0]?.body).toMatchObject({
      enabled: true,
      credential_id: "00000000-0000-0000-0000-000000003999",
    });

    // Toggling disable opens freeze-preserving-data confirmation modal
    await page.getByTestId("extension-pack-toggle-grid_temporal_ext").click();
    const disableModal = page.getByTestId("extension-pack-disable-modal");
    await expect(disableModal).toBeVisible();
    await expect(disableModal).toContainText("完整保留");
    await page.getByTestId("confirm-disable-pack-btn").click();

    await expect(
      page.getByTestId("extension-pack-status-grid_temporal_ext")
    ).toContainText("已停用");
    expect(tracker.packStateCalls[1]?.body).toMatchObject({
      enabled: false,
      credential_id: "00000000-0000-0000-0000-000000003999",
    });

    // Verify AxSim Panel Replay View
    await page.goto("/sim?tab=replays");
    await expect(page.getByTestId("panel-replay-panel")).toBeVisible();
    await expect(page.getByTestId("replay-kpi-terminal")).toContainText("1.44");
    await expect(page.getByTestId("replay-kpi-origins")).toContainText("36");
    const replayCanvas = page
      .getByTestId("panel-replay-chart")
      .locator("canvas")
      .first();
    await expect(replayCanvas).toBeVisible();
    const replayBox = await replayCanvas.boundingBox();
    expect(replayBox?.width ?? 0).toBeGreaterThan(100);
    expect(replayBox?.height ?? 0).toBeGreaterThan(80);

    expect(tracker.forbiddenCredentialsUrls).toEqual([]);
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
});

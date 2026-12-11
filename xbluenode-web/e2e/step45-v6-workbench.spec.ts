import { expect, type Page, type Route, test } from "@playwright/test";
import { chooseSelectOption } from "./helpers";

const DASHBOARD_ID = "00000000-0000-0000-0000-000000004501";
const WIDGET_KPI_ID = "00000000-0000-0000-0000-000000004511";
const WIDGET_PATCHED_ID = "00000000-0000-0000-0000-000000004512";
const DATASET_WIDE_ID = "00000000-0000-0000-0000-000000004521";
const SANDBOX_DRIFT_ID = "00000000-0000-0000-0000-000000004531";
const SCENARIO_ID = "00000000-0000-0000-0000-000000004532";
const LISTING_ID = "00000000-0000-0000-0000-000000004541";
const SUBSCRIPTION_ID = "00000000-0000-0000-0000-000000004542";
const FLOW_ID = "00000000-0000-0000-0000-000000004551";

interface Step45MockTracker {
  readonly sandboxCreatePayloads: Array<Record<string, unknown>>;
  readonly decisionCreatePayloads: Array<Record<string, unknown>>;
  readonly copilotPayloads: Array<Record<string, unknown>>;
  readonly restoreCalls: string[];
  readonly packImportCalls: Array<Record<string, unknown>>;
  readonly retriedActionIds: number[];
  dashboardPatched: boolean;
  listingStatus: "APPROVED" | "SUSPENDED";
  subscribed: boolean;
  actionSyncStatus: "EXT_SYNC_FAILED" | "SYNCED";
}

function baseWidgetRecord() {
  return {
    id: WIDGET_KPI_ID,
    tenant_id: "default",
    dashboard_id: DASHBOARD_ID,
    widget_kind: "KPI_CARD",
    title: "订单履约达成率",
    position: { x: 0, y: 0, w: 8, h: 5 },
    data_source: { kind: "SQL", sql: "SELECT 98.6 AS fulfillment_rate" },
    encoding: { value_field: "fulfillment_rate" },
    options: { unit: "%" },
    drill: [],
    refresh_mode: "MANUAL",
    refresh_seconds: 60,
    deps: { datasets: [], metrics: [], node_types: [] },
    created_at: "2026-06-01T08:00:00Z",
    updated_at: "2026-06-01T08:00:00Z",
  };
}

function patchedWidgetRecord() {
  return {
    id: WIDGET_PATCHED_ID,
    tenant_id: "default",
    dashboard_id: DASHBOARD_ID,
    widget_kind: "LINE_CHART",
    title: "近七日履约趋势",
    position: { x: 8, y: 0, w: 12, h: 6 },
    data_source: {
      kind: "SQL",
      sql: "SELECT '06-01' AS dt, 98.6 AS fulfillment_rate",
    },
    encoding: { x: "dt", y: ["fulfillment_rate"] },
    options: {},
    drill: [],
    refresh_mode: "MANUAL",
    refresh_seconds: 60,
    deps: { datasets: [], metrics: [], node_types: [] },
    created_at: "2026-06-01T08:05:00Z",
    updated_at: "2026-06-01T08:05:00Z",
  };
}

async function assertNoBannedJargon(page: Page): Promise<void> {
  const bodyText = await page.locator("body").innerText();
  expect(bodyText).not.toContain("本体");
  expect(bodyText.toLowerCase()).not.toContain("ontology");
}

async function installStep45Mocks(
  page: Page,
  consoleErrors: string[],
  pageErrors: string[],
  locale: "zh-CN" | "en-US" = "zh-CN"
): Promise<Step45MockTracker> {
  const tracker: Step45MockTracker = {
    sandboxCreatePayloads: [],
    decisionCreatePayloads: [],
    copilotPayloads: [],
    restoreCalls: [],
    packImportCalls: [],
    retriedActionIds: [],
    dashboardPatched: false,
    listingStatus: "APPROVED",
    subscribed: false,
    actionSyncStatus: "EXT_SYNC_FAILED",
  };

  page.on("console", (msg) => {
    if (msg.type() === "error") {
      consoleErrors.push(msg.text());
    }
  });
  page.on("pageerror", (err) => {
    pageErrors.push(err.message);
  });

  await page.addInitScript((loc) => {
    sessionStorage.setItem("axpoint_pat_token", "axp_step45_e2e_token");
    localStorage.setItem("axpoint_locale", loc);
  }, locale);

  await page.route("**/favicon.ico", async (route: Route) => {
    await route.fulfill({ status: 204, body: "" });
  });

  await page.route("**/api/**", async (route: Route) => {
    const req = route.request();
    const method = req.method();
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

    if (pathname === "/api/auth/me") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          user_id: "00000000-0000-0000-0000-000000000001",
          tenant_id: "default",
          username: "admin",
          dept_id: "east",
          roles: ["ADMIN"],
          permissions: [
            "DATA_READ",
            "DATA_SYNC",
            "DATA_ADMIN",
            "STUDIO_EDIT",
            "STUDIO_PUBLISH",
            "FLOW_EDIT",
            "FLOW_RUN",
            "FLOW_PUBLISH",
            "APPROVAL_DECIDE",
            "RULE_EDIT",
            "ALERT_ACK",
            "AGENT_EDIT",
            "AGENT_RUN",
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

    // Studio & Subgraph Schema
    const schemaDoc = {
      node_types: [
        {
          id: "00000000-0000-0000-0000-000000004511",
          name: "Factory",
          display_name: "制造工厂",
          description: "核心制造产线节点",
          icon: "factory",
          color: "#2563eb",
          title_template: "{node_key}",
          properties: [
            {
              name: "name",
              display_name: "名称",
              description: "工厂名称",
              data_type: "STRING",
              kind: "ATTRIBUTE",
              required: true,
              pii_category: "NONE",
            },
            {
              name: "state",
              display_name: "运行状态",
              description: "产线状态",
              data_type: "STRING",
              kind: "ATTRIBUTE",
              required: true,
              pii_category: "NONE",
            },
            {
              name: "capacity",
              display_name: "产能",
              description: "日产能",
              unit: "件",
              data_type: "FLOAT64",
              kind: "METRIC",
              required: false,
              pii_category: "NONE",
            },
          ],
          agg_rules: [],
          derived_rules: [],
          sync_to_knowledge: false,
          pos_x: 100,
          pos_y: 120,
          actions: [
            {
              name: "freeze_factory",
              display_name: "冻结产线",
              side_effect_tier: "SELF_ONLY",
              parameters: [],
              mutations: [],
            },
          ],
          state_machine: {
            state_property: "state",
            states: ["ACTIVE", "FROZEN", "MAINTENANCE"],
            initial_state: "ACTIVE",
            sim_protected_states: ["FROZEN"],
            transitions: [
              {
                from_states: ["ACTIVE"],
                to_state: "FROZEN",
                via_action: "freeze_factory",
              },
            ],
          },
        },
        {
          id: "00000000-0000-0000-0000-000000004512",
          name: "Warehouse",
          display_name: "区域仓",
          description: "区域分拨仓",
          icon: "warehouse",
          color: "#09090b",
          title_template: "{node_key}",
          properties: [
            {
              name: "inventory",
              display_name: "库存",
              description: "在库箱数",
              unit: "箱",
              data_type: "FLOAT64",
              kind: "METRIC",
              required: false,
              pii_category: "NONE",
            },
          ],
          agg_rules: [],
          derived_rules: [],
          sync_to_knowledge: false,
          pos_x: 420,
          pos_y: 120,
        },
      ],
      edge_types: [
        {
          id: "00000000-0000-0000-0000-000000004513",
          name: "SUPPLIES",
          src_type_name: "Factory",
          dst_type_name: "Warehouse",
          impact_weight: 0.8,
          cardinality: "MANY_TO_MANY",
          description: "工厂向区域仓供货",
          properties: [
            {
              name: "flow_load",
              display_name: "干线负载",
              description: "实时负载比",
              data_type: "FLOAT64",
              kind: "METRIC",
              required: false,
              pii_category: "NONE",
            },
          ],
          propagation: {},
        },
      ],
      mappings: [
        {
          name: "factory_erp_map",
          dataset: "erp_orders_wide",
          node_type: "Factory",
          key_column: "order_id",
          title: "{order_id}",
          attributes: { state: "order_id" },
          metrics: {},
          geo: { lng_column: null, lat_column: null },
          links: [],
          on_source_delete: "KEEP",
          mode: "INCREMENTAL",
          source_mode: "LAKE_DATASET",
          authority_rank: 120,
        },
      ],
    };

    if (
      pathname === "/api/xblue/subgraphs" &&
      method === "GET"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify([
          {
            id: "00000000-0000-0000-0000-000000004500",
            slug: "main",
            display_name: "企业主图",
            is_dev_sandbox: false,
            published_version: 3,
          },
        ]),
      });
      return;
    }

    if (pathname === "/api/xblue/schema" && method === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          subgraph_slug: "main",
          version: 3,
          ...schemaDoc,
        }),
      });
      return;
    }

    if (pathname === "/api/xblue/schema/validate" && method === "POST") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ valid: true, issues: [] }),
      });
      return;
    }

    if (pathname === "/api/xblue/mappings" && method === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: "00000000-0000-0000-0000-000000004503",
              name: "factory_erp_map",
              subgraph_slug: "main",
              dataset_id: DATASET_WIDE_ID,
              source_mode: "LAKE_DATASET",
              authority_rank: 120,
              target_kind: "NODE",
              target_type: "Factory",
              spec: {
                key_column: "factory_code",
                title_column: "factory_name",
                properties: { state: "status" },
                metrics: { capacity: "daily_cap" },
              },
              enabled: true,
              created_at: "2026-06-01T08:00:00Z",
              updated_at: "2026-06-01T08:00:00Z",
            },
          ],
          next_cursor: null,
        }),
      });
      return;
    }

    if (pathname.endsWith("/impact-scan") && method === "POST") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          subgraph_slug: "main",
          has_breaking_impacts: true,
          removed_symbols: ["Factory.old_quota", "LEGACY_ROUTE"],
          impacted_assets: [
            {
              asset_kind: "SAVED_QUERY",
              asset_id: "sq-01",
              asset_name: "华东产能周报",
              broken_symbol: "Factory.old_quota",
              reason: "引用已删除指标",
            },
            {
              asset_kind: "DASHBOARD",
              asset_id: DASHBOARD_ID,
              asset_name: "供应链总控看板",
              broken_symbol: "LEGACY_ROUTE",
              reason: "引用已移除关系",
            },
          ],
        }),
      });
      return;
    }

    if (pathname.endsWith("/ablation-verify") && method === "POST") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: "00000000-0000-0000-0000-000000004509",
          subgraph_slug: "main",
          status: "PASS",
          true_positives: 18,
          false_positives: 1,
          false_negatives: 0,
          abstentions: 2,
          repro_hash_run1: "9f86d081884c7d659a2feaa0c55ad015",
          repro_hash_run2: "9f86d081884c7d659a2feaa0c55ad015",
          diff_report: [
            {
              case_name: "Factory.utilization",
              changed_nodes: 12,
              max_abs_diff: 0.42,
              invariant_satisfied: true,
            },
          ],
          created_at: "2026-06-01T08:00:00Z",
        }),
      });
      return;
    }

    if (pathname.includes("/sdk/typescript")) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          subgraph_slug: "main",
          language: "typescript",
          filename: "main_sdk.ts",
          code: "export interface FactoryObject {\n  readonly key: string;\n  readonly capacity: number;\n}\nexport class MainSubgraphClient {}\n",
        }),
      });
      return;
    }

    if (pathname.includes("/sdk/python")) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          subgraph_slug: "main",
          language: "python",
          filename: "main_sdk.py",
          code: "from dataclasses import dataclass\n\n@dataclass(frozen=True)\nclass FactoryObject:\n    key: str\n    capacity: float\n",
        }),
      });
      return;
    }

    // AxHub connections, datasets & wide-table decompose
    if (pathname === "/api/axhub/connections" && method === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: "00000000-0000-0000-0000-000000004520",
              name: "erp_pg_live",
              connector_type: "POSTGRES",
              config: { host: "10.0.0.12", database: "erp" },
              secret_fields_set: ["password"],
              allow_private_network: true,
              status: "OK",
              last_test_message: "ok",
              last_tested_at: "2026-06-01T08:00:00Z",
              created_by: null,
              created_at: "2026-06-01T08:00:00Z",
              updated_at: "2026-06-01T08:00:00Z",
            },
          ],
          next_cursor: null,
        }),
      });
      return;
    }

    if (pathname === "/api/axhub/datasets" && method === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: DATASET_WIDE_ID,
              connection_id: "00000000-0000-0000-0000-000000004520",
              name: "erp_orders_wide",
              display_name: "ERP 履约宽表",
              description: "订单与客户混合超宽表",
              source_kind: "SQL_TABLE",
              source_ref: { table: "orders_wide" },
              sync_mode: "UPSERT",
              primary_key: ["order_id"],
              cursor_column: null,
              cursor_value: null,
              delete_column: null,
              schema_policy: "EVOLVE",
              lake_schema: "main",
              lake_table: "lake_erp_orders_wide",
              schema_version: 1,
              row_count: 12800,
              last_snapshot_id: 1,
              last_synced_at: "2026-06-01T08:00:00Z",
              schedule_cron: null,
              tags: [],
              owner_user_id: null,
              status: "READY",
              schema_json: [
                { name: "order_id", data_type: "STRING", pii_category: "NONE" },
                {
                  name: "customer_phone",
                  data_type: "STRING",
                  pii_category: "PHONE",
                  pii_hit_ratio: 0.98,
                },
              ],
              created_at: "2026-06-01T08:00:00Z",
              updated_at: "2026-06-01T08:00:00Z",
            },
          ],
          next_cursor: null,
        }),
      });
      return;
    }

    if (
      pathname === `/api/axhub/datasets/${DATASET_WIDE_ID}/decompose-preview` &&
      method === "POST"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          lake_table: "lake_erp_orders_wide",
          sampled_rows: 2000,
          total_columns: 6,
          suggested_entities: [
            {
              entity_name: "Customer",
              tier: "STATIC_FACT",
              key_column: "customer_id",
              columns: ["customer_id", "customer_name", "region_code"],
              distinct_keys: 420,
              functional_purity: 0.994,
              derived_sql:
                "SELECT DISTINCT customer_id, customer_name, region_code FROM lake_erp_orders_wide",
            },
            {
              entity_name: "OrderEvent",
              tier: "EVENT_DYNAMIC",
              key_column: "order_id",
              columns: ["order_id", "customer_id", "amount", "created_at"],
              distinct_keys: 2000,
              functional_purity: 1.0,
              derived_sql:
                "SELECT order_id, customer_id, amount, created_at FROM lake_erp_orders_wide",
            },
          ],
          suggested_links: [
            {
              link_name: "PLACED_BY",
              src_entity: "OrderEvent",
              dst_entity: "Customer",
              src_key_column: "order_id",
              fk_column: "customer_id",
            },
          ],
        }),
      });
      return;
    }

    // Analytics AxQL & Graph Algos
    if (
      (pathname === "/api/analytics/axql/run" ||
        pathname === "/api/analytics/axql/compile") &&
      method === "POST"
    ) {
      const plan = {
        compiled_sql:
          "WITH __live_factory AS (SELECT * FROM fed_erp.factories) SELECT * FROM __live_factory",
        referenced_node_types: ["Factory", "Warehouse"],
        referenced_edge_types: ["SUPPLIES"],
        referenced_datasets: [],
        dedup_entities: [],
        knowledge_recall_nodes: 0,
        fanout_protected: true,
        federated_live_sources: ["erp_pg_live.public.factories"],
        referenced_views: ["regional_backlog_view"],
        returns_graph: true,
      };
      if (pathname.endsWith("/compile")) {
        await route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(plan),
        });
        return;
      }
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          plan,
          columns: [
            { name: "factory_key", data_type: "VARCHAR" },
            { name: "warehouse_key", data_type: "VARCHAR" },
          ],
          rows: [["F-101", "W-201"]],
          row_count: 1,
          elapsed_ms: 14,
          truncated: false,
          graph: {
            nodes: [
              {
                id: "n1",
                type_name: "Factory",
                node_key: "F-101",
                title: "苏州一厂",
                alias: "a",
              },
              {
                id: "n2",
                type_name: "Warehouse",
                node_key: "W-201",
                title: "昆山分拨仓",
                alias: "b",
              },
            ],
            links: [
              {
                source: "n1",
                target: "n2",
                link_type: "SUPPLIES",
              },
            ],
          },
        }),
      });
      return;
    }

    if (
      pathname === "/api/xblue/graph/subgraph" ||
      pathname === "/api/xblue/subgraph" ||
      pathname === "/api/xblue/nodes"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: "n1",
              type_name: "Factory",
              node_key: "F-101",
              title: "苏州一厂",
              properties: { state: "ACTIVE" },
              metrics: { capacity: 1200 },
            },
            {
              id: "n2",
              type_name: "Warehouse",
              node_key: "W-201",
              title: "昆山分拨仓",
              properties: {},
              metrics: { inventory: 860 },
            },
          ],
          nodes: [
            {
              id: "n1",
              type_name: "Factory",
              node_key: "F-101",
              title: "苏州一厂",
              properties: { state: "ACTIVE" },
              metrics: { capacity: 1200 },
            },
            {
              id: "n2",
              type_name: "Warehouse",
              node_key: "W-201",
              title: "昆山分拨仓",
              properties: {},
              metrics: { inventory: 860 },
            },
          ],
          links: [
            {
              id: "e1",
              link_type: "SUPPLIES",
              src_node_id: "n1",
              dst_node_id: "n2",
              weight: 1.0,
            },
          ],
          next_cursor: null,
        }),
      });
      return;
    }

    if (
      pathname.startsWith("/api/xblue/graph/algorithms/") &&
      method === "POST"
    ) {
      const algo = pathname.split("/").pop() ?? "KCORE";
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          algo,
          backend: "DUCKDB_PUSHDOWN",
          node_count: 2,
          edge_count: 1,
          duration_ms: 9,
          top: [
            { node_id: "n1", title: "苏州一厂", score: 2.0, community: null },
            { node_id: "n2", title: "昆山分拨仓", score: 2.0, community: null },
          ],
        }),
      });
      return;
    }

    // AxSim Time-Travel, Drift Banner & Partial Merge
    if (pathname === "/api/axsim/sandboxes" && method === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify([
          {
            id: SANDBOX_DRIFT_ID,
            name: "华东干线历史回溯沙盘",
            status: "READY",
            scope: { depth: 3, direction: "BOTH" },
            node_count: 2,
            link_count: 1,
            base_captured_at: "2026-06-01T06:00:00Z",
            as_of_ts: "2026-05-31T06:00:00Z",
            schema_version: 2,
            base_schema_hash: "deadbeefcafe4501",
            schema_drifted: true,
            sim_result: null,
            created_at: "2026-06-01T06:00:00Z",
          },
        ]),
      });
      return;
    }

    if (pathname === "/api/axsim/sandboxes/preflight" && method === "POST") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          readiness_grade: "READY",
          estimated_nodes: 2,
          estimated_links: 1,
          causal_edge_coverage_ratio: 1.0,
          agg_rule_closure_ratio: 1.0,
          isolated_node_ratio: 0.0,
          missing_upstream_types: [],
          truncated_edge_types: [],
          reason_codes: [],
        }),
      });
      return;
    }

    if (pathname === "/api/axsim/sandboxes" && method === "POST") {
      const body = JSON.parse(req.postData() ?? "{}") as Record<string, unknown>;
      tracker.sandboxCreatePayloads.push(body);
      await route.fulfill({
        status: 201,
        contentType: "application/json",
        body: JSON.stringify({
          id: "00000000-0000-0000-0000-000000004539",
          name: String(body.name ?? "时点沙盘"),
          status: "READY",
          scope: body.scope ?? {},
          node_count: 2,
          link_count: 1,
          as_of_ts: typeof body.as_of === "string" ? body.as_of : null,
          schema_version: 3,
          schema_drifted: false,
          sim_result: null,
          created_at: "2026-06-01T09:00:00Z",
        }),
      });
      return;
    }

    if (
      pathname === `/api/axsim/sandboxes/${SANDBOX_DRIFT_ID}/graph` ||
      pathname === "/api/axsim/sandboxes/00000000-0000-0000-0000-000000004539/graph"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          sandbox_id: SANDBOX_DRIFT_ID,
          overlay_hash: "ov-45",
          nodes: [
            {
              id: "n-f1",
              type_name: "Factory",
              node_key: "F-101",
              title: "苏州一厂",
              metrics: { capacity: 1200 },
              properties: { state: "ACTIVE" },
              is_modified: true,
              is_new: false,
            },
            {
              id: "n-w2",
              type_name: "Warehouse",
              node_key: "W-201",
              title: "冻结监管仓",
              metrics: { inventory: 500 },
              properties: { state: "FROZEN" },
              is_modified: true,
              is_new: false,
            },
          ],
          links: [],
        }),
      });
      return;
    }

    if (
      pathname === `/api/axsim/sandboxes/${SANDBOX_DRIFT_ID}/scenarios` &&
      method === "GET"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify([
          {
            id: SCENARIO_ID,
            sandbox_id: SANDBOX_DRIFT_ID,
            name: "产能调拨应急方案",
            description: "",
            actions: [
              {
                target_node_id: "n-f1",
                metric_key: "capacity",
                mode: "ABSOLUTE",
                value: 1500,
              },
              {
                target_node_id: "n-w2",
                metric_key: "inventory",
                mode: "ABSOLUTE",
                value: 620,
              },
            ],
            params: { mode: "STEADY" },
            overlay_hash: "ov-45",
            is_stale: false,
            status: "SUCCEEDED",
            error_message: null,
            created_by: null,
            created_at: "2026-06-01T08:10:00Z",
            finished_at: "2026-06-01T08:10:02Z",
            result: {
              affected_count: 2,
              kpis: [],
              top_impacts: [],
              warnings: [],
              converged: true,
              iterations: 3,
            },
          },
        ]),
      });
      return;
    }

    if (
      pathname === `/api/axsim/scenarios/${SCENARIO_ID}/decisions` &&
      method === "POST"
    ) {
      const body = JSON.parse(req.postData() ?? "{}") as Record<string, unknown>;
      tracker.decisionCreatePayloads.push(body);
      await route.fulfill({
        status: 201,
        contentType: "application/json",
        body: JSON.stringify({
          id: "00000000-0000-0000-0000-000000004538",
          scenario_id: SCENARIO_ID,
          title: String(body.title ?? "部分采纳提案"),
          changes: [
            {
              node_id: "n-f1",
              metric: "capacity",
              base_value: 1200,
              target_value: 1500,
            },
          ],
          trigger_flow_id: null,
          status: "PENDING_APPROVAL",
          approval_id: "00000000-0000-0000-0000-000000004599",
          conflict_report: [],
          tolerance_ratio: 0.05,
          created_by: "admin",
          created_at: "2026-06-01T09:05:00Z",
          applied_at: null,
          applied_by: null,
        }),
      });
      return;
    }

    // xBlueView Incremental Copilot & Snapshots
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
      pathname === "/api/xblueview/dashboards/by-slug/supply-cockpit-v6" &&
      method === "GET"
    ) {
      const widgets = tracker.dashboardPatched
        ? [baseWidgetRecord(), patchedWidgetRecord()]
        : [baseWidgetRecord()];
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: DASHBOARD_ID,
          tenant_id: "default",
          name: "供应链协同驾驶舱",
          slug: "supply-cockpit-v6",
          description: "支持对话式增量改稿与快照回退",
          filters: [],
          theme: "light",
          status: "DRAFT",
          version: 1,
          created_by: "admin",
          created_at: "2026-06-01T08:00:00Z",
          updated_at: "2026-06-01T08:00:00Z",
          canvas: {
            cols: 24,
            row_height: 30,
            screen_width: 1920,
            screen_height: 1080,
            zone_layout: "FREE_GRID",
            compact_mode: "VERTICAL_COMPACT",
          },
          widgets,
        }),
      });
      return;
    }

    if (
      pathname.startsWith("/api/xblueview/widgets/") &&
      pathname.endsWith("/data") &&
      method === "POST"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          columns: [
            { name: "dt", data_type: "VARCHAR" },
            { name: "fulfillment_rate", data_type: "DOUBLE" },
          ],
          rows: [["06-01", 98.6]],
          row_count: 1,
          truncated: false,
          generated_at: "2026-06-01T08:00:00Z",
          data_version: "v1",
          drill_level: 0,
        }),
      });
      return;
    }

    if (
      pathname === `/api/xblueview/dashboards/${DASHBOARD_ID}/copilot` &&
      method === "POST"
    ) {
      const body = JSON.parse(req.postData() ?? "{}") as Record<string, unknown>;
      tracker.copilotPayloads.push(body);
      tracker.dashboardPatched = true;
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          snapshot_id: "snap-0001-prepatch",
          summary: "已新增近七日履约趋势折线图并保持现有指标卡不变",
          applied_ops: [
            {
              op: "ADD_WIDGET",
              widget_id: WIDGET_PATCHED_ID,
              widget_kind: "LINE_CHART",
              title: "近七日履约趋势",
            },
          ],
          widgets: [baseWidgetRecord(), patchedWidgetRecord()],
        }),
      });
      return;
    }

    if (
      pathname === `/api/xblueview/dashboards/${DASHBOARD_ID}/snapshots` &&
      method === "GET"
    ) {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: tracker.dashboardPatched
            ? [
                {
                  id: "snap-0001-prepatch",
                  dashboard_id: DASHBOARD_ID,
                  reason: "增量改稿前自动备份",
                  snapshot_json: {},
                  created_by: "admin",
                  created_at: "2026-06-01T08:05:00Z",
                },
              ]
            : [],
        }),
      });
      return;
    }

    if (
      pathname ===
        `/api/xblueview/dashboards/${DASHBOARD_ID}/snapshots/snap-0001-prepatch/restore` &&
      method === "POST"
    ) {
      tracker.restoreCalls.push("snap-0001-prepatch");
      tracker.dashboardPatched = false;
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: DASHBOARD_ID,
          tenant_id: "default",
          name: "供应链协同驾驶舱",
          slug: "supply-cockpit-v6",
          description: "支持对话式增量改稿与快照回退",
          filters: [],
          theme: "light",
          status: "DRAFT",
          version: 1,
          created_by: "admin",
          created_at: "2026-06-01T08:00:00Z",
          updated_at: "2026-06-01T08:06:00Z",
          canvas: {
            cols: 24,
            row_height: 30,
            screen_width: 1920,
            screen_height: 1080,
            zone_layout: "FREE_GRID",
            compact_mode: "VERTICAL_COMPACT",
          },
        }),
      });
      return;
    }

    // AxOps Pack Export/Import & Capability Registry
    if (pathname === "/api/axops/templates/export" && method === "POST") {
      await route.fulfill({
        status: 200,
        contentType: "application/zip",
        body: "PK\x03\x04mock_axpack_archive_bytes",
      });
      return;
    }

    if (pathname === "/api/axops/templates/import" && method === "POST") {
      const body = JSON.parse(req.postData() ?? "{}") as Record<string, unknown>;
      tracker.packImportCalls.push(body);
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          dry_run: Boolean(body.dry_run),
          target_subgraph_slug: String(body.target_subgraph_slug ?? "supply_airgap"),
          manifest: {
            format_version: 1,
            subgraph_slug: "main",
            schema_version: 3,
            exported_at: "2026-06-01T08:00:00Z",
            connection_slots: [
              {
                slot_name: "erp_primary",
                connector_type: "POSTGRES",
                required_tables: ["orders"],
              },
            ],
            files: [],
          },
          node_types_count: 2,
          edge_types_count: 1,
          mappings_count: 1,
          analytics_assets_count: 3,
          flows_count: 1,
          views_count: 1,
          agents_count: 1,
        }),
      });
      return;
    }

    if (pathname === "/api/axops/registry/listings" && method === "GET") {
      const scope = url.searchParams.get("scope") ?? "TENANT";
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: LISTING_ID,
              publisher_tenant_id: "default",
              slug: scope === "PLATFORM" ? "cross-supply-agent" : "supply-pack",
              asset_kind: scope === "PLATFORM" ? "LIVE_AGENT" : "APP_PACK",
              target_ref: "main",
              target_version: 3,
              visibility: scope,
              review_status: tracker.listingStatus,
              title:
                scope === "PLATFORM"
                  ? "跨租户协同调度助手"
                  : "供应链断供演练包",
              summary: "零密钥脱敏全要素能力包",
              manifest_json: {},
              bundle_sha256: "e3b0c44298fc1c149afbf4c8996fb924",
              updated_at: "2026-06-01T08:00:00Z",
            },
          ],
        }),
      });
      return;
    }

    if (
      pathname === `/api/axops/registry/listings/${LISTING_ID}/status` &&
      method === "POST"
    ) {
      const body = JSON.parse(req.postData() ?? "{}") as {
        review_status?: "APPROVED" | "SUSPENDED";
      };
      tracker.listingStatus = body.review_status ?? "SUSPENDED";
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: LISTING_ID,
          publisher_tenant_id: "default",
          slug: "supply-pack",
          asset_kind: "APP_PACK",
          target_ref: "main",
          target_version: 3,
          visibility: "TENANT",
          review_status: tracker.listingStatus,
          title: "供应链断供演练包",
          summary: "零密钥脱敏全要素能力包",
          manifest_json: {},
          updated_at: "2026-06-01T08:10:00Z",
        }),
      });
      return;
    }

    if (
      pathname === `/api/axops/registry/listings/${LISTING_ID}/subscribe` &&
      method === "POST"
    ) {
      tracker.subscribed = true;
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: SUBSCRIPTION_ID,
          tenant_id: "default",
          listing_id: LISTING_ID,
          alias_slug: "supply-pack",
          enabled: true,
          created_at: "2026-06-01T08:10:00Z",
        }),
      });
      return;
    }

    if (pathname === "/api/axops/registry/subscriptions" && method === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: tracker.subscribed
            ? [
                {
                  id: SUBSCRIPTION_ID,
                  tenant_id: "default",
                  listing_id: LISTING_ID,
                  alias_slug: "supply-pack",
                  enabled: true,
                  created_at: "2026-06-01T08:10:00Z",
                },
              ]
            : [],
        }),
      });
      return;
    }

    // AxFlow Action Logs & External Sync Retry
    if (pathname === "/api/axflow/flows" && method === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: FLOW_ID,
              name: "erp_writeback_sync",
              description: "外部 ERP 补偿同步流程",
              status: "PUBLISHED",
              nodes: [],
              edges: [],
              trigger_cfg: { type: "OUTBOX_EVENT" },
              issues: [],
              created_at: "2026-06-01T08:00:00Z",
              updated_at: "2026-06-01T08:00:00Z",
            },
          ],
          next_cursor: null,
        }),
      });
      return;
    }

    if (pathname === "/api/axflow/actions" && method === "GET") {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          items: [
            {
              id: 501,
              run_id: null,
              node_id: null,
              source_kind: "VIEW",
              action_kind: "WRITE_NODE_PROPERTY",
              target: "Factory:F-101",
              payload: { state: "FROZEN" },
              status: "DONE",
              idempotency_key: "idem-501",
              error_message: null,
              sync_status: tracker.actionSyncStatus,
              sync_error:
                tracker.actionSyncStatus === "EXT_SYNC_FAILED"
                  ? "ERP gateway 503 timeout"
                  : null,
              created_at: "2026-06-01T08:15:00Z",
            },
          ],
          next_cursor: null,
        }),
      });
      return;
    }

    if (pathname === "/api/axflow/actions/501/retry-sync" && method === "POST") {
      tracker.retriedActionIds.push(501);
      tracker.actionSyncStatus = "SYNCED";
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          id: 501,
          run_id: null,
          node_id: null,
          source_kind: "VIEW",
          action_kind: "WRITE_NODE_PROPERTY",
          target: "Factory:F-101",
          payload: { state: "FROZEN" },
          status: "DONE",
          idempotency_key: "idem-501",
          error_message: null,
          sync_status: "SYNCED",
          sync_error: null,
          created_at: "2026-06-01T08:15:00Z",
        }),
      });
      return;
    }

    // Default empty JSON list fallback for auxiliary requests
    await route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items: [], deployments: [], next_cursor: null }),
    });
  });

  return tracker;
}

test.describe("Step 45 · Phase 6 Workbench UX & Incremental View Copilot", () => {
  test("1. xBlueStudio (StateMachine, Live Mapping + AuthorityRank, ImpactScan, Ablation 4-grid, Typed SDK) & AxHub WideTableDecompose", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    await installStep45Mocks(page, consoleErrors, pageErrors);

    await page.goto("/studio");
    await assertNoBannedJargon(page);

    // StateMachineEditor tab
    await page.getByTestId("inspector-tab-state").click();
    await expect(page.getByTestId("state-machine-editor")).toBeVisible();
    await expect(
      page.getByTestId("state-machine-transitions-table")
    ).toContainText("freeze_factory");

    // MappingEditor live source toggle & authority rank badge
    await page.getByTestId("inspector-tab-mappings").click();
    await expect(page.getByTestId("mapping-editor")).toBeVisible();
    await expect(page.getByTestId("authority-rank-badge")).toBeVisible();
    await page.getByTestId("mapping-source-mode-live").click();
    await expect(
      page.getByTestId("mapping-live-object-ref-input")
    ).toBeVisible();

    // ImpactScanDrawer
    await page.getByTestId("open-impact-scan-btn").click();
    await expect(page.getByTestId("impact-scan-drawer")).toBeVisible();
    await expect(page.getByTestId("impact-removed-symbols")).toContainText(
      "Factory.old_quota"
    );
    await expect(page.getByTestId("impact-assets-table")).toContainText(
      "华东产能周报"
    );
    await page.keyboard.press("Escape");

    // AblationReportDrawer 4-grid scorecard + dual-run repro hash
    await page.getByTestId("open-ablation-drawer-btn").click();
    await expect(page.getByTestId("ablation-report-drawer")).toBeVisible();
    await page.getByTestId("run-ablation-verify-btn").click();
    await expect(page.getByTestId("ablation-4grid-scorecard")).toBeVisible();
    await expect(page.getByTestId("ablation-cell-tp")).toContainText("18");
    await expect(page.getByTestId("ablation-cell-fp")).toContainText("1");
    await expect(page.getByTestId("ablation-cell-fn")).toContainText("0");
    await expect(page.getByTestId("ablation-cell-abstain")).toContainText("2");
    await expect(page.getByTestId("ablation-hash-run1")).toContainText(
      "9f86d081884c"
    );
    await expect(page.getByTestId("ablation-diff-table")).toContainText(
      "Factory.utilization"
    );
    await page.keyboard.press("Escape");

    // SdkDownloadModal (TypeScript & Python)
    await page.getByTestId("open-sdk-modal-btn").click();
    await expect(page.getByTestId("sdk-download-modal")).toBeVisible();
    await expect(page.getByTestId("sdk-code-preview")).toContainText(
      "export interface FactoryObject"
    );
    await page.getByTestId("sdk-lang-python").click();
    await expect(page.getByTestId("sdk-code-preview")).toContainText(
      "class FactoryObject"
    );
    await page.keyboard.press("Escape");

    // AxHub WideTableDecomposeModal
    await page.goto("/hub?tab=datasets");
    await page.getByTestId("decompose-dataset-btn-erp_orders_wide").click();
    await expect(page.getByTestId("wide-table-decompose-modal")).toBeVisible();
    await expect(page.getByTestId("decompose-entities-list")).toContainText(
      "Customer"
    );
    await expect(page.getByTestId("decompose-links-card")).toContainText(
      "PLACED_BY"
    );

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("2. AnalyticsStudio AxQL Federated/Topology Surface, Graph Algos (LOUVAIN/KCORE), and AxGuard EDGE_TYPE", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    await installStep45Mocks(page, consoleErrors, pageErrors);

    await page.goto("/analytics");
    await page.getByTestId("analytics-tab-axql").click();
    await expect(page.getByTestId("analytics-axql-workbench")).toBeVisible();
    await page.getByTestId("axql-snippet-graph-btn").click();
    await page.getByTestId("axql-run-btn").click();

    await expect(page.getByTestId("federated-facet-badges")).toBeVisible();
    await expect(page.getByTestId("axql-federated-live-badge")).toContainText(
      "erp_pg_live.public.factories"
    );
    await expect(page.getByTestId("axql-referenced-views-badge")).toContainText(
      "regional_backlog_view"
    );
    await expect(page.getByTestId("axql-graph-surface")).toBeVisible();
    await page.getByTestId("axql-graph-node-n1").click();
    await expect(page.getByTestId("axql-focused-node-badge")).toContainText(
      "Factory:F-101"
    );

    // XBlueGraph new GraphAlgo options
    await page.goto("/graph");
    await page.getByTestId("side-tab-algo").click();
    await expect(page.getByTestId("algo-panel")).toBeVisible();
    await chooseSelectOption(page, "algo-select", "LOUVAIN");
    await expect(page.getByTestId("algo-louvain-resolution")).toBeVisible();
    await chooseSelectOption(page, "algo-select", "KCORE");
    await expect(page.getByTestId("algo-kcore-min-k")).toBeVisible();
    await page.getByTestId("algo-run-btn").click();
    await expect(page.getByTestId("algo-results")).toContainText("苏州一厂");

    // AxGuard EDGE_TYPE in Row Policies, Column Masking & Grants
    await page.goto("/security?tab=row_policies");
    await chooseSelectOption(page, "row-target-kind-select", "EDGE_TYPE");
    await expect(page.getByTestId("row-policy-edge-hints")).toBeVisible();
    await page
      .getByTestId("edge-predicate-chip-edge.weight >= 1.0")
      .click();
    await expect(page.getByTestId("row-policy-predicate-input")).toHaveValue(
      /edge\.weight >= 1\.0/
    );

    await page.goto("/security?tab=column_policies");
    await chooseSelectOption(page, "col-target-kind-select", "EDGE_TYPE");
    await expect(
      page.getByTestId("axguard-column-policies-panel")
    ).toContainText("flow_load");

    await page.goto("/security?tab=grants");
    await page.getByTestId("open-create-grant-btn").click();
    await chooseSelectOption(page, "grant-resource-kind-select", "EDGE_TYPE");
    await expect(page.getByTestId("create-grant-modal")).toContainText(
      "edge.weight >= 1.0"
    );

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("3. AxSim (as_of, SchemaDriftBanner, PartialMergeModal) & xBlueView Incremental Copilot Patch + Snapshot Restore + EN Purity", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    const tracker = await installStep45Mocks(page, consoleErrors, pageErrors);

    // AxSim drift banner, as_of creation & partial merge
    await page.goto("/sim");
    await expect(page.getByTestId("schema-drift-banner")).toBeVisible();
    await expect(page.getByTestId("sandbox-as-of-badge")).toBeVisible();

    // Partial merge on drifted sandbox
    await page.getByTestId("axsim-tab-decisions").click();
    await page.getByTestId("open-partial-merge-btn").click();
    await expect(page.getByTestId("partial-merge-modal")).toBeVisible();
    await expect(
      page.getByTestId("partial-merge-node-row-n-w2")
    ).toContainText("FROZEN");
    await expect(
      page.getByTestId("partial-merge-drift-confirm-box")
    ).toBeVisible();
    await expect(page.getByTestId("submit-partial-merge-btn")).toBeDisabled();
    await page.getByTestId("partial-merge-allow-drift-switch").click();
    await page.getByTestId("submit-partial-merge-btn").click();

    expect(tracker.decisionCreatePayloads.length).toBe(1);
    expect(tracker.decisionCreatePayloads[0]).toMatchObject({
      selected_node_ids: ["n-f1"],
      allow_schema_drift: true,
    });

    // Create time-travel sandbox with as_of
    await page.getByTestId("open-sandbox-wizard-btn").click();
    await page.getByTestId("as-of-preset-24h").click();
    await page.getByTestId("wizard-sandbox-name").fill("昨日回溯沙盘");
    await page.getByTestId("wizard-create-submit").click();
    expect(tracker.sandboxCreatePayloads.length).toBe(1);
    expect(typeof tracker.sandboxCreatePayloads[0]?.as_of).toBe("string");

    // xBlueView Incremental Copilot patch & snapshot restore
    await page.goto("/view/supply-cockpit-v6");
    await assertNoBannedJargon(page);
    await expect(
      page.getByTestId(`widget-frame-${WIDGET_KPI_ID}`)
    ).toBeVisible();
    await expect(
      page.getByTestId(`widget-frame-${WIDGET_PATCHED_ID}`)
    ).toHaveCount(0);

    await page.getByTestId("toggle-edit-mode-btn").click();
    await page.getByTestId(`focus-copilot-widget-${WIDGET_KPI_ID}`).click();
    await expect(page.getByTestId("view-copilot-drawer")).toBeVisible();
    await expect(page.getByTestId("view-copilot-focused-badge")).toContainText(
      "订单履约达成率"
    );

    await page
      .getByTestId("view-copilot-prompt-input")
      .fill("在右侧新增近七日履约趋势折线图");
    await page.getByTestId("view-copilot-submit-btn").click();

    expect(tracker.copilotPayloads.length).toBe(1);
    expect(tracker.copilotPayloads[0]).toEqual({
      prompt: "在右侧新增近七日履约趋势折线图",
      focused_widget_id: WIDGET_KPI_ID,
    });

    await expect(page.getByTestId("view-copilot-patch-summary")).toContainText(
      "近七日履约趋势"
    );
    await expect(
      page.getByTestId(`widget-frame-${WIDGET_PATCHED_ID}`)
    ).toBeVisible();
    await expect(
      page.getByTestId("view-quick-restore-snapshot-btn")
    ).toBeVisible();

    // 1-click snapshot restore inside ViewCopilotDrawer
    await page
      .getByTestId("restore-dashboard-snapshot-snap-0001-prepatch")
      .click();
    expect(tracker.restoreCalls).toEqual(["snap-0001-prepatch"]);
    await expect(
      page.getByTestId("view-copilot-restore-notice")
    ).toBeVisible();
    await expect(
      page.getByTestId(`widget-frame-${WIDGET_PATCHED_ID}`)
    ).toHaveCount(0);
    await assertNoBannedJargon(page);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("5. English (en-US) locale purity across Phase 6 workbench controls with zero CJK or banned jargon leaks", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    await installStep45Mocks(page, consoleErrors, pageErrors, "en-US");

    await page.goto("/view/supply-cockpit-v6");
    await page.getByTestId("toggle-edit-mode-btn").click();
    await expect(page.getByTestId("open-view-copilot-btn")).toContainText(
      "AI Patch"
    );
    await page.getByTestId("open-view-copilot-btn").click();
    await expect(page.getByTestId("view-copilot-submit-btn")).toContainText(
      "Apply Patch"
    );
    const submitBtnText = await page
      .getByTestId("view-copilot-submit-btn")
      .innerText();
    expect(/[\u4e00-\u9fff]/.test(submitBtnText)).toBe(false);

    await page.goto("/studio");
    await expect(page.getByTestId("open-impact-scan-btn")).toContainText(
      "Impact"
    );
    await expect(page.getByTestId("open-ablation-drawer-btn")).toContainText(
      "Ablation"
    );
    const impactBtnText = await page
      .getByTestId("open-impact-scan-btn")
      .innerText();
    expect(/[\u4e00-\u9fff]/.test(impactBtnText)).toBe(false);
    await assertNoBannedJargon(page);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("4. AxOps (PackExportModal & CapabilityRegistryPanel), AxFlow EXT_SYNC_FAILED retry, and AxAgent RERANK + MCP OAuth PKCE", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    const tracker = await installStep45Mocks(page, consoleErrors, pageErrors);

    // AxOps Shared Capability Registry & App Pack Export/Import
    await page.goto("/ops?tab=registry");
    await expect(
      page.getByTestId("axops-capability-registry-panel")
    ).toBeVisible();
    await page.getByTestId("subscribe-listing-btn-supply-pack").click();
    await expect(
      page.getByTestId("subscription-chip-supply-pack")
    ).toBeVisible();

    await page.getByTestId("suspend-listing-btn-supply-pack").click();
    await expect(
      page.getByTestId("registry-status-badge-supply-pack")
    ).toContainText("已熔断下架");

    await page.getByTestId("registry-scope-tab-PLATFORM").click();
    await expect(
      page.getByTestId("registry-listing-card-cross-supply-agent")
    ).toBeVisible();

    await page.getByTestId("registry-open-pack-export-btn").click();
    await expect(page.getByTestId("pack-export-modal")).toBeVisible();
    await page.getByTestId("submit-pack-export-btn").click();
    await expect(page.getByTestId("pack-export-success-banner")).toBeVisible();

    await page.getByTestId("pack-modal-tab-import").click();
    await page
      .getByTestId("pack-import-base64-input")
      .fill("UEsDBBQAAAAIA==");
    await page
      .getByTestId("pack-import-target-slug-input")
      .fill("supply_airgap");
    await page.getByTestId("pack-import-dryrun-btn").click();
    await expect(page.getByTestId("pack-import-result-card")).toContainText(
      "erp_primary"
    );
    await page.getByTestId("pack-import-install-btn").click();
    expect(tracker.packImportCalls.length).toBe(2);
    expect(tracker.packImportCalls[0]?.dry_run).toBe(true);
    expect(tracker.packImportCalls[1]?.dry_run).toBe(false);
    await page.keyboard.press("Escape");

    // AxFlow action logs EXT_SYNC_FAILED -> Retry Sync
    await page.goto("/flow");
    await expect(page.getByTestId("action-sync-failed-count")).toContainText(
      "1"
    );
    await page.getByTestId("open-action-logs-drawer-btn").click();
    await expect(page.getByTestId("axflow-action-logs-drawer")).toBeVisible();
    await expect(page.getByTestId("action-sync-status-501")).toContainText(
      "外部同步失败"
    );
    await page.getByTestId("retry-action-sync-btn-501").click();
    expect(tracker.retriedActionIds).toEqual([501]);
    await expect(page.getByTestId("action-sync-status-501")).toContainText(
      "外部已同步"
    );

    // AxAgent RERANK purpose + MCP OAuth 2.0 PKCE endpoints
    await page.goto("/integrations?tab=providers");
    await page.getByTestId("new-provider-btn").click();
    const rerankCheckbox = page.getByTestId("provider-purpose-checkbox-RERANK");
    await expect(rerankCheckbox).toBeVisible();
    await rerankCheckbox.check();
    await expect(rerankCheckbox).toBeChecked();
    await page.keyboard.press("Escape");

    await page.goto("/integrations?tab=mcp");
    await expect(page.getByTestId("mcp-oauth-pkce-card")).toBeVisible();
    await expect(page.getByTestId("mcp-oauth-well-known-url")).toContainText(
      "/.well-known/oauth-authorization-server"
    );
    await expect(page.getByTestId("mcp-subscribed-endpoint-url")).toContainText(
      "/api/mcp/subscribed"
    );
    await assertNoBannedJargon(page);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
});

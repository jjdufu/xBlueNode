import { expect, type Page, type Route, test } from "@playwright/test";
import { chooseSelectOption } from "./helpers";

declare const process: {
  readonly env: Record<string, string | undefined>;
};

const STUB_DASH_ID = "00000000-0000-0000-0000-000000004601";
const STUB_KPI_WIDGET_ID = "00000000-0000-0000-0000-000000004611";
const STUB_PATCHED_WIDGET_ID = "00000000-0000-0000-0000-000000004612";
const STUB_WIDE_DS_ID = "00000000-0000-0000-0000-000000004621";
const STUB_SANDBOX_ID = "00000000-0000-0000-0000-000000004631";
const STUB_SCENARIO_ID = "00000000-0000-0000-0000-000000004632";
const STUB_LISTING_ID = "00000000-0000-0000-0000-000000004641";
const STUB_SUBSCRIPTION_ID = "00000000-0000-0000-0000-000000004642";
const STUB_SNAP_ID = "00000000-0000-0000-0000-000000004651";

interface V6StubState {
  dashboardPatched: boolean;
  listingStatus: "APPROVED" | "SUSPENDED";
  subscribed: boolean;
  sandboxCreatedAsOf: string | null;
  readonly decisionPayloads: Array<Record<string, unknown>>;
  readonly copilotPayloads: Array<Record<string, unknown>>;
  readonly restoredSnapshots: string[];
}

interface LiveSeedBundle {
  readonly wideDatasetName: string;
  readonly studioSlug: string;
  readonly dashboardSlug: string;
  readonly listingSlug: string;
  readonly viewApiSlug: string;
}

const JARGON_PATTERNS: readonly RegExp[] = [/本体/, /\bontology\b/i];

async function assertZeroJargonLeak(page: Page): Promise<void> {
  const visible = await page.evaluate(() => document.body.innerText ?? "");
  for (const pat of JARGON_PATTERNS) {
    expect(visible.match(pat)).toBeNull();
  }
}

function buildStubSchemaDoc() {
  return {
    node_types: [
      {
        id: "00000000-0000-0000-0000-000000004661",
        name: "V6Factory",
        display_name: "智能产线工厂",
        description: "Phase 6 全旅程验收产线节点",
        icon: "factory",
        color: "#2563eb",
        title_template: "{node_key}",
        properties: [
          {
            name: "state",
            display_name: "运行状态",
            description: "状态机字段",
            data_type: "STRING",
            kind: "ATTRIBUTE",
            required: true,
            pii_category: "NONE",
          },
          {
            name: "capacity",
            display_name: "额定产能",
            description: "日产能",
            unit: "件",
            data_type: "FLOAT64",
            kind: "METRIC",
            required: false,
            pii_category: "NONE",
          },
          {
            name: "utilization",
            display_name: "产能利用率",
            description: "派生利用率",
            data_type: "FLOAT64",
            kind: "METRIC",
            required: false,
            pii_category: "NONE",
          },
        ],
        agg_rules: [],
        derived_rules: [
          {
            target_metric: "utilization",
            expression: "capacity * 0.8",
            enabled: true,
          },
        ],
        sync_to_knowledge: false,
        pos_x: 120,
        pos_y: 140,
        actions: [
          {
            name: "freeze_v6_factory",
            display_name: "冻结产线",
            side_effect_tier: "SELF_ONLY",
            parameters: [],
            mutations: [
              { target: "self.state", expression: "'FROZEN'" },
            ],
          },
        ],
        state_machine: {
          state_property: "state",
          states: ["ACTIVE", "FROZEN"],
          initial_state: "ACTIVE",
          sim_protected_states: ["FROZEN"],
          transitions: [
            {
              from_states: ["ACTIVE"],
              to_state: "FROZEN",
              via_action: "freeze_v6_factory",
            },
          ],
        },
        authoritative_mappings: {},
      },
      {
        id: "00000000-0000-0000-0000-000000004662",
        name: "V6Warehouse",
        display_name: "区域履约仓",
        description: "Phase 6 全旅程验收仓库节点",
        icon: "warehouse",
        color: "#0f766e",
        title_template: "{node_key}",
        properties: [
          {
            name: "inventory",
            display_name: "在库库存",
            description: "实时库存量",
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
        pos_y: 140,
        actions: [],
      },
    ],
    edge_types: [
      {
        id: "00000000-0000-0000-0000-000000004663",
        name: "V6_SUPPLIES",
        src_type_name: "V6Factory",
        dst_type_name: "V6Warehouse",
        cardinality: "MANY_TO_MANY",
        properties: [
          {
            name: "flow_load",
            display_name: "干线负载",
            data_type: "FLOAT64",
            kind: "METRIC",
            pii_category: "NONE",
          },
        ],
      },
    ],
    mappings: [
      {
        name: "v6_factory_erp_map",
        dataset: "v6_wide_orders_stub",
        source_mode: "LAKE_DATASET",
        authority_rank: 900,
        node_type: "V6Factory",
        key_column: "factory_code",
        title: "{factory_code}",
        attributes: { state: "state" },
        metrics: { capacity: "capacity" },
        geo: { lng_column: null, lat_column: null },
        links: [],
        on_source_delete: "KEEP",
        mode: "INCREMENTAL",
      },
    ],
  };
}

async function installV6StubRoutes(page: Page): Promise<V6StubState> {
  const state: V6StubState = {
    dashboardPatched: false,
    listingStatus: "APPROVED",
    subscribed: false,
    sandboxCreatedAsOf: null,
    decisionPayloads: [],
    copilotPayloads: [],
    restoredSnapshots: [],
  };

  await page.addInitScript(() => {
    sessionStorage.setItem("axpoint_pat_token", "axp_v6_e2e_stub_token");
    localStorage.setItem("axpoint_locale", "zh-CN");
  });

  await page.route("**/favicon.ico", async (route: Route) => {
    await route.fulfill({ status: 204, body: "" });
  });

  const schemaDoc = buildStubSchemaDoc();
  const baseKpiWidget = {
    id: STUB_KPI_WIDGET_ID,
    tenant_id: "default",
    dashboard_id: STUB_DASH_ID,
    widget_kind: "KPI_CARD",
    title: "干线履约达成率",
    position: { x: 0, y: 0, w: 8, h: 5 },
    data_source: { kind: "SQL", sql: "SELECT 99.2 AS sla_rate" },
    encoding: { value_field: "sla_rate" },
    options: { unit: "%" },
    drill: [],
    refresh_mode: "MANUAL",
    refresh_seconds: 60,
    deps: { datasets: [], metrics: [], node_types: [] },
    created_at: "2026-06-01T08:00:00Z",
    updated_at: "2026-06-01T08:00:00Z",
  };
  const addedBarWidget = {
    id: STUB_PATCHED_WIDGET_ID,
    tenant_id: "default",
    dashboard_id: STUB_DASH_ID,
    widget_kind: "BAR_CHART",
    title: "节点类型统计",
    position: { x: 8, y: 0, w: 12, h: 6 },
    data_source: {
      kind: "SQL",
      sql: "SELECT type_name, COUNT(*) AS cnt FROM ax.nodes GROUP BY type_name",
    },
    encoding: { x: "type_name", y: ["cnt"] },
    options: {},
    drill: [],
    refresh_mode: "MANUAL",
    refresh_seconds: 60,
    deps: { datasets: [], metrics: [], node_types: [] },
    created_at: "2026-06-01T08:05:00Z",
    updated_at: "2026-06-01T08:05:00Z",
  };

  await page.route("**/api/**", async (route: Route) => {
    const req = route.request();
    const method = req.method();
    const url = new URL(req.url());
    const { pathname } = url;

    const jsonOk = async (body: unknown, status = 200) => {
      await route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      });
    };

    if (pathname === "/api/health") {
      await jsonOk({ status: "ok", service: "axpoint-core" });
      return;
    }
    if (pathname === "/api/auth/me") {
      await jsonOk({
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
      });
      return;
    }

    // AxHub datasets & WideTableDecompose
    if (pathname === "/api/axhub/datasets" && method === "GET") {
      await jsonOk({
        items: [
          {
            id: STUB_WIDE_DS_ID,
            tenant_id: "default",
            connection_id: null,
            name: "v6_wide_orders_stub",
            display_name: "订单履约超宽表",
            description: "含客户与仓库冗余字段的业务宽表",
            source_kind: "FILE_TABLE",
            source_ref: {},
            sync_mode: "SNAPSHOT",
            primary_key: ["order_id"],
            lake_table: "v6_wide_orders_stub",
            row_count: 3200,
            size_bytes: 163840,
            schema_version: 1,
            schema_policy: "EVOLVE",
            status: "READY",
            continuous_stream: false,
            tags: ["v6"],
            created_at: "2026-06-01T08:00:00Z",
            updated_at: "2026-06-01T08:00:00Z",
          },
        ],
        next_cursor: null,
      });
      return;
    }
    if (
      pathname === `/api/axhub/datasets/${STUB_WIDE_DS_ID}/decompose-preview` &&
      method === "POST"
    ) {
      await jsonOk({
        lake_table: "v6_wide_orders_stub",
        sampled_rows: 3200,
        total_columns: 6,
        suggested_entities: [
          {
            entity_name: "Customer",
            tier: "STATIC_FACT",
            key_column: "cust_id",
            columns: ["cust_id", "cust_name", "cust_tier"],
            distinct_keys: 420,
            functional_purity: 0.96,
            derived_sql:
              "SELECT DISTINCT cust_id, cust_name, cust_tier FROM v6_wide_orders_stub",
          },
          {
            entity_name: "OrderEvent",
            tier: "EVENT_DYNAMIC",
            key_column: "order_id",
            columns: ["order_id", "cust_id", "wh_city", "amount"],
            distinct_keys: 3200,
            functional_purity: 0.99,
            derived_sql:
              "SELECT order_id, cust_id, wh_city, amount FROM v6_wide_orders_stub",
          },
        ],
        suggested_links: [
          {
            link_name: "PLACED_BY",
            src_entity: "OrderEvent",
            dst_entity: "Customer",
            src_key_column: "order_id",
            fk_column: "cust_id",
          },
        ],
      });
      return;
    }

    // xBlueStudio endpoints
    if (pathname === "/api/xblue/subgraphs" && method === "GET") {
      await jsonOk([
        {
          id: "00000000-0000-0000-0000-000000004600",
          slug: "main",
          display_name: "主业务模型",
          is_dev_sandbox: false,
          published_version: 2,
        },
      ]);
      return;
    }
    if (pathname === "/api/xblue/schema" && method === "GET") {
      await jsonOk({ subgraph_slug: "main", version: 2, ...schemaDoc });
      return;
    }
    if (pathname === "/api/xblue/schema/validate" && method === "POST") {
      await jsonOk({ valid: true, pass_count: 14, issues: [] });
      return;
    }
    if (pathname === "/api/xblue/mappings" && method === "GET") {
      await jsonOk({
        items: [
          {
            id: "00000000-0000-0000-0000-000000004671",
            name: "v6_factory_erp_map",
            subgraph_slug: "main",
            dataset_id: STUB_WIDE_DS_ID,
            source_mode: "LAKE_DATASET",
            authority_rank: 900,
            target_kind: "NODE",
            target_type: "V6Factory",
            spec: {
              key_column: "factory_code",
              title_column: "factory_code",
              properties: { state: "state" },
              metrics: { capacity: "capacity" },
            },
            enabled: true,
            created_at: "2026-06-01T08:00:00Z",
            updated_at: "2026-06-01T08:00:00Z",
          },
        ],
        next_cursor: null,
      });
      return;
    }
    if (pathname.endsWith("/impact-scan") && method === "POST") {
      await jsonOk({
        subgraph_slug: "main",
        has_breaking_impacts: false,
        removed_symbols: [],
        impacted_assets: [],
      });
      return;
    }
    if (pathname.endsWith("/ablation-verify") && method === "POST") {
      await jsonOk({
        id: "00000000-0000-0000-0000-000000004672",
        subgraph_slug: "main",
        status: "PASS",
        true_positives: 6,
        false_positives: 0,
        false_negatives: 0,
        abstentions: 1,
        repro_hash_run1: "c3ab8ff13720e8ad9047dd39466b3c89",
        repro_hash_run2: "c3ab8ff13720e8ad9047dd39466b3c89",
        diff_report: [
          {
            case_name: "V6Factory.utilization",
            changed_nodes: 2,
            max_abs_diff: 400.0,
            invariant_satisfied: true,
          },
        ],
        created_at: "2026-06-01T08:00:00Z",
      });
      return;
    }
    if (pathname.includes("/sdk/")) {
      const isPy = pathname.endsWith("/python");
      await jsonOk({
        subgraph_slug: "main",
        language: isPy ? "python" : "typescript",
        filename: isPy ? "main_sdk.py" : "main_sdk.ts",
        code: isPy
          ? "from __future__ import annotations\n\nclass V6FactoryNode:\n    pass\n\nclass SubgraphClient:\n    pass\n"
          : "export interface V6FactoryNode {\n  readonly node_key: string;\n}\nexport class SubgraphClient {}\n",
      });
      return;
    }

    // Analytics AxQL & Graph Algos
    if (pathname === "/api/analytics/catalog" && method === "GET") {
      await jsonOk({ datasets: [], platform_views: [], live_connections: [] });
      return;
    }
    if (
      (pathname === "/api/analytics/axql/run" ||
        pathname === "/api/analytics/axql/compile") &&
      method === "POST"
    ) {
      const plan = {
        compiled_sql: "SELECT * FROM ax.nodes",
        referenced_node_types: ["V6Factory", "V6Warehouse"],
        referenced_edge_types: ["V6_SUPPLIES"],
        referenced_datasets: [],
        dedup_entities: [],
        knowledge_recall_nodes: 0,
        fanout_protected: false,
        federated_live_sources: [],
        referenced_views: ["v6_hub_view"],
        returns_graph: true,
      };
      if (pathname.endsWith("/compile")) {
        await jsonOk(plan);
        return;
      }
      await jsonOk({
        plan,
        columns: [
          { name: "f_key", data_type: "VARCHAR" },
          { name: "w_key", data_type: "VARCHAR" },
        ],
        rows: [["VF-1", "VW-1"]],
        row_count: 1,
        truncated: false,
        duration_ms: 9,
        elapsed_ms: 9,
        graph: {
          nodes: [
            {
              id: "n-vf1",
              type_name: "V6Factory",
              node_key: "VF-1",
              title: "苏州智造一厂",
              alias: "f",
            },
            {
              id: "n-vw1",
              type_name: "V6Warehouse",
              node_key: "VW-1",
              title: "昆山分拨仓",
              alias: "w",
            },
          ],
          links: [
            {
              source: "n-vf1",
              target: "n-vw1",
              link_type: "V6_SUPPLIES",
            },
          ],
        },
      });
      return;
    }
    if (
      pathname.startsWith("/api/xblue/graph/algorithms/") &&
      method === "POST"
    ) {
      const algo = pathname.split("/").pop() ?? "KCORE";
      await jsonOk({
        algo,
        backend: "DUCKDB_PUSHDOWN",
        node_count: 2,
        edge_count: 1,
        duration_ms: 5,
        top: [
          {
            node_id: "n-vf1",
            title: "苏州智造一厂",
            score: 1.0,
            community: 1,
          },
          {
            node_id: "n-vw1",
            title: "昆山分拨仓",
            score: 1.0,
            community: 1,
          },
        ],
      });
      return;
    }
    if (
      pathname === "/api/xblue/graph/subgraph" ||
      pathname === "/api/xblue/subgraph" ||
      pathname === "/api/xblue/nodes"
    ) {
      const stubNodes = [
        {
          id: "n-vf1",
          type_name: "V6Factory",
          node_key: "VF-1",
          title: "苏州智造一厂",
          properties: { state: "ACTIVE" },
          metrics: { capacity: 500 },
          updated_at: "2026-06-01T08:00:00Z",
        },
        {
          id: "n-vw1",
          type_name: "V6Warehouse",
          node_key: "VW-1",
          title: "昆山分拨仓",
          properties: {},
          metrics: { inventory: 300 },
          updated_at: "2026-06-01T08:00:00Z",
        },
      ];
      await jsonOk({
        items: stubNodes,
        nodes: stubNodes,
        links: [
          {
            id: "e-v6-1",
            link_type: "V6_SUPPLIES",
            src_node_id: "n-vf1",
            dst_node_id: "n-vw1",
            weight: 1.0,
          },
        ],
        next_cursor: null,
      });
      return;
    }

    // AxSim Sandboxes & Partial Merge
    if (pathname === "/api/axsim/sandboxes" && method === "GET") {
      await jsonOk([
        {
          id: STUB_SANDBOX_ID,
          name: "Phase6 双时态沙盘",
          status: "READY",
          scope: { depth: 3, direction: "BOTH" },
          node_count: 2,
          link_count: 1,
          base_captured_at: "2026-06-01T07:00:00Z",
          as_of_ts: state.sandboxCreatedAsOf ?? "2026-06-01T07:00:00Z",
          schema_version: 1,
          base_schema_hash: "1111aaaa",
          schema_drifted: true,
          sim_result: null,
          created_at: "2026-06-01T08:00:00Z",
        },
      ]);
      return;
    }
    if (pathname === "/api/axsim/sandboxes/preflight" && method === "POST") {
      await jsonOk({
        readiness_grade: "READY",
        estimated_nodes: 2,
        estimated_links: 1,
        causal_edge_coverage_ratio: 1.0,
        agg_rule_closure_ratio: 1.0,
        isolated_node_ratio: 0.0,
        missing_upstream_types: [],
        truncated_edge_types: [],
        reason_codes: [],
      });
      return;
    }
    if (pathname === "/api/axsim/sandboxes" && method === "POST") {
      const body = (req.postDataJSON() ?? {}) as Record<string, unknown>;
      state.sandboxCreatedAsOf =
        typeof body.as_of === "string" ? body.as_of : "2026-06-01T08:00:00Z";
      await jsonOk(
        {
          id: "00000000-0000-0000-0000-000000004638",
          name: String(body.name ?? "新沙盘"),
          status: "READY",
          scope: body.scope ?? {},
          node_count: 2,
          link_count: 1,
          as_of_ts: state.sandboxCreatedAsOf,
          schema_version: 2,
          schema_drifted: false,
          sim_result: null,
          created_at: "2026-06-01T08:10:00Z",
        },
        201
      );
      return;
    }
    if (
      pathname === `/api/axsim/sandboxes/${STUB_SANDBOX_ID}/graph` ||
      pathname === "/api/axsim/sandboxes/00000000-0000-0000-0000-000000004638/graph"
    ) {
      await jsonOk({
        sandbox_id: STUB_SANDBOX_ID,
        overlay_hash: "ov-1",
        nodes: [
          {
            id: "n-vf1",
            type_name: "V6Factory",
            node_key: "VF-1",
            title: "苏州智造一厂",
            properties: { state: "ACTIVE" },
            metrics: { capacity: 500 },
            is_modified: true,
            is_new: false,
          },
          {
            id: "n-vw1",
            type_name: "V6Warehouse",
            node_key: "VW-1",
            title: "昆山分拨仓",
            properties: { state: "FROZEN" },
            metrics: { inventory: 300 },
            is_modified: true,
            is_new: false,
          },
        ],
        links: [],
      });
      return;
    }
    if (
      pathname === `/api/axsim/sandboxes/${STUB_SANDBOX_ID}/scenarios` &&
      method === "GET"
    ) {
      await jsonOk([
        {
          id: STUB_SCENARIO_ID,
          sandbox_id: STUB_SANDBOX_ID,
          name: "产能扩充方案",
          description: "",
          actions: [
            {
              target_node_id: "n-vf1",
              metric_key: "capacity",
              mode: "ABSOLUTE",
              value: 650,
            },
            {
              target_node_id: "n-vw1",
              metric_key: "inventory",
              mode: "ABSOLUTE",
              value: 390,
            },
          ],
          params: { mode: "STEADY" },
          overlay_hash: "ov-1",
          is_stale: false,
          status: "SUCCEEDED",
          error_message: null,
          created_by: null,
          created_at: "2026-06-01T08:05:00Z",
          finished_at: "2026-06-01T08:05:02Z",
          result: {
            affected_count: 2,
            kpis: [],
            top_impacts: [],
            warnings: [],
            converged: true,
            iterations: 2,
          },
        },
      ]);
      return;
    }
    if (
      pathname === `/api/axsim/scenarios/${STUB_SCENARIO_ID}/decisions` &&
      method === "POST"
    ) {
      const body = (req.postDataJSON() ?? {}) as Record<string, unknown>;
      state.decisionPayloads.push(body);
      await jsonOk(
        {
          id: "00000000-0000-0000-0000-000000004639",
          scenario_id: STUB_SCENARIO_ID,
          title: String(body.title ?? "部分合并提案"),
          changes: [
            {
              node_id: "n-vf1",
              metric: "capacity",
              base_value: 500,
              target_value: 650,
            },
          ],
          trigger_flow_id: null,
          status: "PENDING_APPROVAL",
          approval_id: "00000000-0000-0000-0000-000000004699",
          conflict_report: [],
          tolerance_ratio: 0.05,
          created_by: "admin",
          created_at: "2026-06-01T08:12:00Z",
          applied_at: null,
          applied_by: null,
        },
        201
      );
      return;
    }

    // xBlueView Dashboard & Incremental Copilot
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
    const currentWidgets = () =>
      state.dashboardPatched ? [baseKpiWidget, addedBarWidget] : [baseKpiWidget];
    const dashDetail = () => ({
      id: STUB_DASH_ID,
      tenant_id: "default",
      name: "Phase6 履约总控看板",
      slug: "v6-cockpit-stub",
      description: "增量对话改稿与快照回退验证看板",
      filters: [],
      theme: "light",
      status: "DRAFT",
      version: 1,
      created_by: "admin",
      canvas: {
        cols: 24,
        row_height: 30,
        screen_width: 1920,
        screen_height: 1080,
        zone_layout: "FREE_GRID",
        compact_mode: "VERTICAL_COMPACT",
      },
      widgets: currentWidgets(),
      created_at: "2026-06-01T08:00:00Z",
      updated_at: "2026-06-01T08:05:00Z",
    });

    if (
      pathname === "/api/xblueview/dashboards/by-slug/v6-cockpit-stub" ||
      pathname === `/api/xblueview/dashboards/${STUB_DASH_ID}`
    ) {
      await jsonOk(dashDetail());
      return;
    }
    if (
      pathname.startsWith("/api/xblueview/widgets/") &&
      pathname.endsWith("/data") &&
      method === "POST"
    ) {
      await jsonOk({
        columns: [{ name: "sla_rate", data_type: "DOUBLE" }],
        rows: [[99.2]],
        row_count: 1,
        truncated: false,
        generated_at: "2026-06-01T08:05:00Z",
        data_version: "v1",
        drill_level: 0,
      });
      return;
    }
    if (
      pathname === `/api/xblueview/dashboards/${STUB_DASH_ID}/copilot` &&
      method === "POST"
    ) {
      const body = (req.postDataJSON() ?? {}) as Record<string, unknown>;
      state.copilotPayloads.push(body);
      state.dashboardPatched = true;
      await jsonOk({
        snapshot_id: STUB_SNAP_ID,
        applied_ops: [
          {
            op: "ADD_WIDGET",
            widget_id: STUB_PATCHED_WIDGET_ID,
            widget_kind: "BAR_CHART",
            title: "节点类型统计",
          },
        ],
        summary: "已增量添加「节点类型统计」柱状图并保存快照",
        widgets: currentWidgets(),
      });
      return;
    }
    if (
      pathname === `/api/xblueview/dashboards/${STUB_DASH_ID}/snapshots` &&
      method === "GET"
    ) {
      await jsonOk({
        items: state.dashboardPatched
          ? [
              {
                id: STUB_SNAP_ID,
                dashboard_id: STUB_DASH_ID,
                reason: "COPILOT_PRE_PATCH",
                snapshot_json: {},
                created_by: "admin",
                created_at: "2026-06-01T08:05:00Z",
              },
            ]
          : [],
      });
      return;
    }
    if (
      pathname ===
        `/api/xblueview/dashboards/${STUB_DASH_ID}/snapshots/${STUB_SNAP_ID}/restore` &&
      method === "POST"
    ) {
      state.restoredSnapshots.push(STUB_SNAP_ID);
      state.dashboardPatched = false;
      await jsonOk(dashDetail());
      return;
    }

    // AxOps Pack Export & Controlled Capability Registry
    if (pathname === "/api/axops/registry/listings" && method === "GET") {
      await jsonOk({
        items: [
          {
            id: STUB_LISTING_ID,
            publisher_tenant_id: "default",
            slug: "v6-pack-stub",
            asset_kind: "APP_PACK",
            target_ref: "main",
            target_version: 2,
            visibility: "TENANT",
            review_status: state.listingStatus,
            title: "Phase6 产线协同应用包",
            summary: "脱敏全要素打包与即时熔断验收资产",
            created_at: "2026-06-01T08:00:00Z",
            updated_at: "2026-06-01T08:00:00Z",
          },
        ],
        next_cursor: null,
      });
      return;
    }
    if (pathname === "/api/axops/registry/subscriptions" && method === "GET") {
      await jsonOk({
        items: state.subscribed
          ? [
              {
                id: STUB_SUBSCRIPTION_ID,
                subscriber_tenant_id: "default",
                listing_id: STUB_LISTING_ID,
                alias_slug: "v6-pack-stub",
                asset_kind: "APP_PACK",
                enabled: true,
                created_at: "2026-06-01T08:06:00Z",
              },
            ]
          : [],
        next_cursor: null,
      });
      return;
    }
    if (
      pathname === `/api/axops/registry/listings/${STUB_LISTING_ID}/subscribe` &&
      method === "POST"
    ) {
      state.subscribed = true;
      await jsonOk(
        {
          id: STUB_SUBSCRIPTION_ID,
          subscriber_tenant_id: "default",
          listing_id: STUB_LISTING_ID,
          alias_slug: "v6-pack-stub",
          asset_kind: "APP_PACK",
          enabled: true,
          created_at: "2026-06-01T08:06:00Z",
        },
        201
      );
      return;
    }
    if (
      pathname === `/api/axops/registry/listings/${STUB_LISTING_ID}/status` &&
      method === "POST"
    ) {
      state.listingStatus = "SUSPENDED";
      await jsonOk({
        id: STUB_LISTING_ID,
        slug: "v6-pack-stub",
        review_status: "SUSPENDED",
      });
      return;
    }
    if (pathname === "/api/axops/templates/export" && method === "POST") {
      await route.fulfill({
        status: 200,
        contentType: "application/zip",
        body: "PK\x03\x04",
      });
      return;
    }

    await jsonOk({ items: [], deployments: [], next_cursor: null });
  });

  return state;
}

async function seedLiveV6Fixtures(
  page: Page,
  coreBaseUrl: string,
  liveToken: string
): Promise<LiveSeedBundle> {
  const suffix = Math.random().toString(36).slice(2, 8);
  const authHeaders = {
    Authorization: `Bearer ${liveToken}`,
    "Content-Type": "application/json",
  };

  // 1. Upload 2-part wide CSV via chunked upload API
  const dsPrefix = `v6_wide_orders_${suffix}`;
  const part1 =
    "order_id,cust_id,cust_name,cust_tier,factory_code,state,capacity,amount\n" +
    "ORD-101,CUST-1,华东精密集团,VIP,VF-1,ACTIVE,500,12800\n" +
    "ORD-102,CUST-1,华东精密集团,VIP,VF-1,ACTIVE,500,16400\n";
  const part2 =
    "ORD-103,CUST-2,长三角机电,STD,VF-2,ACTIVE,420,9600\n" +
    "ORD-104,CUST-2,长三角机电,STD,VF-2,ACTIVE,420,11200\n";

  const initResp = await page.request.post(`${coreBaseUrl}/api/axhub/uploads/init`, {
    headers: authHeaders,
    data: {
      filename: `${dsPrefix}.csv`,
      total_size_bytes: part1.length + part2.length,
      to_datasets: true,
      to_knowledge: false,
      dataset_prefix: dsPrefix,
    },
  });
  expect(initResp.ok(), await initResp.text()).toBe(true);
  const initBody = (await initResp.json()) as { session_id: string };

  for (const [idx, bodyText] of [
    [1, part1],
    [2, part2],
  ] as const) {
    const pResp = await page.request.put(
      `${coreBaseUrl}/api/axhub/uploads/sessions/${initBody.session_id}/parts/${idx}`,
      {
        headers: {
          Authorization: `Bearer ${liveToken}`,
          "Content-Type": "application/octet-stream",
        },
        data: bodyText,
      }
    );
    expect(pResp.ok(), await pResp.text()).toBe(true);
  }

  const compResp = await page.request.post(
    `${coreBaseUrl}/api/axhub/uploads/sessions/${initBody.session_id}/complete`,
    {
      headers: authHeaders,
      data: { total_parts: 2 },
    }
  );
  expect(compResp.ok(), await compResp.text()).toBe(true);
  const compBody = (await compResp.json()) as {
    upload_id: string;
    job_id?: string | null;
  };

  if (compBody.job_id) {
    for (let i = 0; i < 60; i += 1) {
      const jobResp = await page.request.get(
        `${coreBaseUrl}/api/axops/jobs/${compBody.job_id}`,
        { headers: { Authorization: `Bearer ${liveToken}` } }
      );
      const jobJson = (await jobResp.json()) as { status?: string };
      if (jobJson.status === "SUCCEEDED") {
        break;
      }
      expect(["FAILED", "CANCELED", "EXPIRED"]).not.toContain(jobJson.status);
      await page.waitForTimeout(400);
    }
  }

  const upDetailResp = await page.request.get(
    `${coreBaseUrl}/api/axhub/uploads/${compBody.upload_id}`,
    { headers: { Authorization: `Bearer ${liveToken}` } }
  );
  expect(upDetailResp.ok()).toBe(true);
  const upDetail = (await upDetailResp.json()) as { dataset_ids: string[] };
  const dsResp = await page.request.get(
    `${coreBaseUrl}/api/axhub/datasets/${upDetail.dataset_ids[0]}`,
    { headers: { Authorization: `Bearer ${liveToken}` } }
  );
  expect(dsResp.ok()).toBe(true);
  const dsRecord = (await dsResp.json()) as { name: string };
  const wideDatasetName = dsRecord.name;

  // 2. Append V6Factory, V6Warehouse, V6_SUPPLIES into main schema non-destructively
  const curSchemaResp = await page.request.get(`${coreBaseUrl}/api/xblue/schema`, {
    headers: { Authorization: `Bearer ${liveToken}` },
  });
  expect(curSchemaResp.ok()).toBe(true);
  const curSchema = (await curSchemaResp.json()) as {
    node_types: Array<Record<string, unknown>>;
    edge_types: Array<Record<string, unknown>>;
    mappings: Array<Record<string, unknown>>;
  };

  const stubDoc = buildStubSchemaDoc();
  const nextNodeTypes = [
    ...stubDoc.node_types,
    ...curSchema.node_types.filter(
      (n) => n.name !== "V6Factory" && n.name !== "V6Warehouse"
    ),
  ];

  const nextEdgeTypes = [
    ...stubDoc.edge_types,
    ...curSchema.edge_types.filter((e) => e.name !== "V6_SUPPLIES"),
  ];

  const liveMapping = {
    name: `v6_factory_map_${suffix}`,
    dataset: wideDatasetName,
    source_mode: "LAKE_DATASET",
    authority_rank: 900,
    node_type: "V6Factory",
    key_column: "factory_code",
    title: "{factory_code}",
    attributes: { state: "state" },
    metrics: { capacity: "capacity" },
    geo: { lng_column: null, lat_column: null },
    links: [],
    on_source_delete: "KEEP",
    mode: "INCREMENTAL",
  };
  const nextMappings = [
    liveMapping,
    ...curSchema.mappings.filter(
      (m) => m.name !== `v6_factory_map_${suffix}` && m.node_type !== "V6Factory"
    ),
  ];

  const pubSchemaResp = await page.request.post(`${coreBaseUrl}/api/xblue/schema`, {
    headers: authHeaders,
    data: {
      node_types: nextNodeTypes,
      edge_types: nextEdgeTypes,
      mappings: nextMappings,
      change_summary: `v6 live e2e ${suffix}`,
      force: true,
    },
  });
  expect(pubSchemaResp.ok(), await pubSchemaResp.text()).toBe(true);

  // Also create a dedicated clean subgraph for Studio inspector deterministic node_types[0] === V6Factory
  const studioSlug = `v6_studio_${suffix}`;
  const sgCreateResp = await page.request.post(`${coreBaseUrl}/api/xblue/subgraphs`, {
    headers: authHeaders,
    data: {
      slug: studioSlug,
      display_name: `V6 Studio ${suffix}`,
      description: "Phase 6 clean studio verification subgraph",
    },
  });
  expect(sgCreateResp.ok(), await sgCreateResp.text()).toBe(true);

  const sgPubResp = await page.request.post(
    `${coreBaseUrl}/api/xblue/schema?subgraph=${studioSlug}`,
    {
      headers: authHeaders,
      data: {
        node_types: stubDoc.node_types,
        edge_types: stubDoc.edge_types,
        mappings: [liveMapping],
        change_summary: `v6 studio subgraph ${suffix}`,
        force: true,
      },
    }
  );
  expect(sgPubResp.ok(), await sgPubResp.text()).toBe(true);

  // Seed runtime nodes & link
  const vfResp = await page.request.post(`${coreBaseUrl}/api/xblue/nodes`, {
    headers: authHeaders,
    data: {
      type_name: "V6Factory",
      node_key: `VF-${suffix}`,
      title: "苏州智造一厂",
      properties: { state: "ACTIVE" },
      metrics: { capacity: 500, utilization: 400 },
    },
  });
  expect(vfResp.ok(), await vfResp.text()).toBe(true);
  const vfNode = (await vfResp.json()) as { id: string };

  const vwResp = await page.request.post(`${coreBaseUrl}/api/xblue/nodes`, {
    headers: authHeaders,
    data: {
      type_name: "V6Warehouse",
      node_key: `VW-${suffix}`,
      title: "昆山分拨仓",
      properties: {},
      metrics: { inventory: 300 },
    },
  });
  expect(vwResp.ok(), await vwResp.text()).toBe(true);
  const vwNode = (await vwResp.json()) as { id: string };

  const linkResp = await page.request.post(`${coreBaseUrl}/api/xblue/links`, {
    headers: authHeaders,
    data: {
      link_type: "V6_SUPPLIES",
      src_node_id: vfNode.id,
      dst_node_id: vwNode.id,
      weight: 1.0,
      metrics: { flow_load: 0.72 },
    },
  });
  expect(linkResp.ok(), await linkResp.text()).toBe(true);

  // 3. Create parameterized Data API for FROM VIEW(...)
  const viewApiSlug = `v6_hub_view_${suffix}`;
  const apiResp = await page.request.post(
    `${coreBaseUrl}/api/analytics/data-apis`,
    {
      headers: authHeaders,
      data: {
        slug: viewApiSlug,
        name: `V6 Hub View ${suffix}`,
        sql_template:
          "SELECT id, node_key, title FROM ax.nodes WHERE type_name = :target_type",
        params_schema: [{ name: "target_type", data_type: "STRING" }],
        enabled: true,
      },
    }
  );
  expect(apiResp.ok(), await apiResp.text()).toBe(true);

  // 4. Create xBlueView Dashboard with 1 baseline KPI widget
  const dashboardSlug = `v6-cockpit-${suffix}`;
  const dashResp = await page.request.post(
    `${coreBaseUrl}/api/xblueview/dashboards`,
    {
      headers: authHeaders,
      data: {
        name: `Phase6 履约总控看板 ${suffix}`,
        slug: dashboardSlug,
        description: "Phase 6 全旅程增量改稿验收看板",
      },
    }
  );
  expect(dashResp.ok(), await dashResp.text()).toBe(true);
  const dashBody = (await dashResp.json()) as { id: string };

  const wResp = await page.request.post(
    `${coreBaseUrl}/api/xblueview/dashboards/${dashBody.id}/widgets`,
    {
      headers: authHeaders,
      data: {
        widget_kind: "KPI_CARD",
        title: "干线履约达成率",
        position: { x: 0, y: 0, w: 8, h: 5 },
        data_source: { kind: "SQL", sql: "SELECT 99.2 AS sla_rate" },
        encoding: { value_field: "sla_rate" },
        options: { unit: "%" },
      },
    }
  );
  expect(wResp.ok(), await wResp.text()).toBe(true);

  // 5. Publish TENANT SharedListing in Controlled Capability Registry
  const listingSlug = `v6-pack-${suffix}`;
  const listResp = await page.request.post(
    `${coreBaseUrl}/api/axops/registry/listings`,
    {
      headers: authHeaders,
      data: {
        slug: listingSlug,
        asset_kind: "APP_PACK",
        target_ref: "main",
        visibility: "TENANT",
        title: `Phase6 产线协同应用包 ${suffix}`,
        summary: "脱敏全要素打包与即时熔断验收资产",
      },
    }
  );
  expect(listResp.ok(), await listResp.text()).toBe(true);

  return {
    wideDatasetName,
    studioSlug,
    dashboardSlug,
    listingSlug,
    viewApiSlug,
  };
}

test.describe("Step 46 · Phase 6 Federated Runtime & App Factory Full Journey", () => {
  test("7-domain Phase 6 journey: wide-table decompose -> state/authority/ablation/SDK -> AxQL graph & EDGE_TYPE -> as_of sandbox -> View Copilot patch/restore -> .axpack.zip & Registry circuit-break", async ({
    page,
  }) => {
    test.setTimeout(180_000);
    const isLive = process.env.AXPOINT_E2E_LIVE === "1";
    const coreBaseUrl = (
      process.env.CORE_BASE_URL ?? "http://127.0.0.1:9995"
    ).replace(/\/+$/, "");
    const liveToken = process.env.AXPOINT_DEV_TOKEN ?? "";

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (msg) => {
      if (msg.type() === "error") {
        consoleErrors.push(msg.text());
      }
    });
    page.on("pageerror", (err) => {
      pageErrors.push(err.message);
    });

    let stubState: V6StubState | null = null;
    let wideDatasetName = "v6_wide_orders_stub";
    let studioSlug = "main";
    let dashboardSlug = "v6-cockpit-stub";
    let listingSlug = "v6-pack-stub";

    if (isLive) {
      expect(liveToken.length).toBeGreaterThan(0);
      await page.addInitScript(
        ({ tok }) => {
          sessionStorage.setItem("axpoint_pat_token", tok);
          sessionStorage.removeItem("axpoint_logged_out");
          localStorage.setItem("axpoint_locale", "zh-CN");
        },
        { tok: liveToken }
      );
      const seeded = await seedLiveV6Fixtures(page, coreBaseUrl, liveToken);
      wideDatasetName = seeded.wideDatasetName;
      studioSlug = seeded.studioSlug;
      dashboardSlug = seeded.dashboardSlug;
      listingSlug = seeded.listingSlug;
    } else {
      stubState = await installV6StubRoutes(page);
    }

    await page.setViewportSize({ width: 1440, height: 900 });

    // =========================================================================
    // Stage 1: AxHub Wide-Table Decompose Exploration
    // =========================================================================
    await page.goto("/hub?tab=datasets");
    await assertZeroJargonLeak(page);
    const decomposeBtn = page.getByTestId(
      `decompose-dataset-btn-${wideDatasetName}`
    );
    await expect(decomposeBtn).toBeVisible({ timeout: 20_000 });
    await decomposeBtn.click();
    await expect(page.getByTestId("wide-table-decompose-modal")).toBeVisible();
    await expect(page.getByTestId("decompose-entities-list")).toBeVisible();
    await page.keyboard.press("Escape");

    // =========================================================================
    // Stage 2: xBlueStudio StateMachine, AuthorityRank, ImpactScan, Ablation & SDK
    // =========================================================================
    await page.goto(`/studio?subgraph=${studioSlug}`);
    await assertZeroJargonLeak(page);

    await page.getByTestId("inspector-tab-state").click();
    await expect(page.getByTestId("state-machine-editor")).toBeVisible({
      timeout: 20_000,
    });
    await expect(
      page.getByTestId("state-machine-transitions-table")
    ).toContainText("freeze_v6_factory");

    await page.getByTestId("inspector-tab-mappings").click();
    await expect(page.getByTestId("mapping-editor")).toBeVisible();
    await expect(page.getByTestId("authority-rank-badge").first()).toBeVisible();

    await page.getByTestId("open-impact-scan-btn").click();
    await expect(page.getByTestId("impact-scan-drawer")).toBeVisible();
    await page.keyboard.press("Escape");

    await page.getByTestId("open-ablation-drawer-btn").click();
    await expect(page.getByTestId("ablation-report-drawer")).toBeVisible();
    await page.getByTestId("run-ablation-verify-btn").click();
    await expect(page.getByTestId("ablation-4grid-scorecard")).toBeVisible({
      timeout: 20_000,
    });
    await expect(page.getByTestId("ablation-hash-run1")).toBeVisible();
    await page.keyboard.press("Escape");

    await page.getByTestId("open-sdk-modal-btn").click();
    await expect(page.getByTestId("sdk-download-modal")).toBeVisible();
    await expect(page.getByTestId("sdk-code-preview")).toContainText(
      "SubgraphClient",
      { timeout: 15_000 }
    );
    await page.getByTestId("sdk-lang-python").click();
    await expect(page.getByTestId("sdk-code-preview")).toContainText(
      "class SubgraphClient",
      { timeout: 15_000 }
    );
    await page.keyboard.press("Escape");

    // =========================================================================
    // Stage 3: AnalyticsStudio AxQL SELECT GRAPH + xBlueGraph KCORE + AxGuard EDGE_TYPE
    // =========================================================================
    await page.goto("/analytics");
    await page.getByTestId("analytics-tab-axql").click();
    await expect(page.getByTestId("analytics-axql-workbench")).toBeVisible();
    await page
      .getByTestId("axql-editor-textarea")
      .fill(
        "SELECT GRAPH FROM MATCH (f:V6Factory)-[e:V6_SUPPLIES]->(w:V6Warehouse) LIMIT 50"
      );
    await page.getByTestId("axql-run-btn").click();
    await expect(page.getByTestId("axql-graph-surface")).toBeVisible({
      timeout: 20_000,
    });
    await assertZeroJargonLeak(page);

    await page.goto("/graph");
    await page.getByTestId("side-tab-algo").click();
    await expect(page.getByTestId("algo-panel")).toBeVisible();
    await chooseSelectOption(page, "algo-select", "LOUVAIN");
    await expect(page.getByTestId("algo-louvain-resolution")).toBeVisible();
    await chooseSelectOption(page, "algo-select", "KCORE");
    await page.getByTestId("algo-run-btn").click();
    await expect(page.getByTestId("algo-results")).toBeVisible({
      timeout: 20_000,
    });

    await page.goto("/security?tab=row_policies");
    await chooseSelectOption(page, "row-target-kind-select", "EDGE_TYPE");
    await expect(page.getByTestId("row-policy-edge-hints")).toBeVisible();
    await assertZeroJargonLeak(page);

    // =========================================================================
    // Stage 4: AxSim Bitemporal as_of Sandbox Clone (& Partial Merge in Stub)
    // =========================================================================
    await page.goto("/sim");
    await assertZeroJargonLeak(page);

    if (!isLive && stubState) {
      await expect(page.getByTestId("schema-drift-banner")).toBeVisible();
      await page.getByTestId("axsim-tab-decisions").click();
      await page.getByTestId("open-partial-merge-btn").click();
      await expect(page.getByTestId("partial-merge-modal")).toBeVisible();
      await page.getByTestId("partial-merge-allow-drift-switch").click();
      await page.getByTestId("submit-partial-merge-btn").click();
      expect(stubState.decisionPayloads.length).toBe(1);
    }

    await page.getByTestId("open-sandbox-wizard-btn").click();
    if (!isLive) {
      await page.getByTestId("as-of-preset-24h").click();
    }
    await page.getByTestId("wizard-sandbox-name").fill("Phase6 时点回溯沙盘");
    await page.getByTestId("wizard-create-submit").click();

    // =========================================================================
    // Stage 5: xBlueView Incremental Copilot Patch & 1-Click Snapshot Restore
    // =========================================================================
    await page.goto(`/view/${dashboardSlug}`);
    await assertZeroJargonLeak(page);

    const widgetFrames = page.locator("[data-testid^='widget-frame-']");
    await expect(widgetFrames.first()).toBeVisible({ timeout: 20_000 });
    expect(await widgetFrames.count()).toBe(1);

    await page.getByTestId("toggle-edit-mode-btn").click();
    await page.getByTestId("open-view-copilot-btn").click();
    await expect(page.getByTestId("view-copilot-drawer")).toBeVisible();

    await page
      .getByTestId("view-copilot-prompt-input")
      .fill(
        "新增柱状图「节点类型统计」: SELECT type_name, COUNT(*) AS cnt FROM ax.nodes GROUP BY type_name"
      );
    await page.getByTestId("view-copilot-submit-btn").click();

    await expect(page.getByTestId("view-copilot-patch-summary")).toContainText(
      "节点类型统计",
      { timeout: 20_000 }
    );
    await expect(widgetFrames).toHaveCount(2, { timeout: 20_000 });

    const firstRestoreBtn = page
      .locator("[data-testid^='restore-dashboard-snapshot-']")
      .first();
    await expect(firstRestoreBtn).toBeVisible({ timeout: 15_000 });
    await firstRestoreBtn.click();
    await expect(page.getByTestId("view-copilot-restore-notice")).toBeVisible({
      timeout: 15_000,
    });
    await expect(widgetFrames).toHaveCount(1, { timeout: 15_000 });

    // =========================================================================
    // Stage 6: AxOps .axpack.zip Export, Registry Circuit-Break & MCP OAuth PKCE
    // =========================================================================
    await page.goto("/ops?tab=registry");
    await expect(
      page.getByTestId("axops-capability-registry-panel")
    ).toBeVisible({ timeout: 20_000 });

    const subBtn = page.getByTestId(`subscribe-listing-btn-${listingSlug}`);
    await expect(subBtn).toBeVisible({ timeout: 15_000 });
    await subBtn.click();
    await expect(
      page.getByTestId(`subscription-chip-${listingSlug}`)
    ).toBeVisible({ timeout: 15_000 });

    await page.getByTestId(`suspend-listing-btn-${listingSlug}`).click();
    await expect(
      page.getByTestId(`registry-status-badge-${listingSlug}`)
    ).toContainText("已熔断下架", { timeout: 15_000 });

    await page.getByTestId("registry-open-pack-export-btn").click();
    await expect(page.getByTestId("pack-export-modal")).toBeVisible();
    await page.getByTestId("submit-pack-export-btn").click();
    await expect(page.getByTestId("pack-export-success-banner")).toBeVisible({
      timeout: 20_000,
    });
    await page.keyboard.press("Escape");

    await page.goto("/integrations?tab=mcp");
    await expect(page.getByTestId("mcp-oauth-pkce-card")).toBeVisible({
      timeout: 15_000,
    });
    await expect(page.getByTestId("mcp-oauth-well-known-url")).toContainText(
      "/.well-known/oauth-authorization-server"
    );
    await expect(page.getByTestId("mcp-subscribed-endpoint-url")).toContainText(
      "/api/mcp/subscribed"
    );
    await assertZeroJargonLeak(page);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
});

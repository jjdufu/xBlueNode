import {
  expect,
  type APIRequestContext,
  type Page,
  type Response,
  test,
} from "@playwright/test";
import { chooseSelectOption } from "./helpers";

declare const process: {
  readonly env: Record<string, string | undefined>;
};

const CORE_BASE_URL = (
  process.env.CORE_BASE_URL ?? "http://127.0.0.1:9995"
).replace(/\/+$/, "");

const AUTH_TOKEN =
  process.env.AXPOINT_DEV_TOKEN?.trim() ||
  process.env.VITE_DEV_TOKEN?.trim() ||
  "dev-smoke-token-00000000000000000000";

const BANNED_JARGON_PATTERNS: readonly RegExp[] = [
  /本体/,
  /\bontology\b/i,
  /\b(AxHub|AxIngest|AxParser|AxGraph|AxAnalytics|AxQuery|xBlueStudio|xBlueGraph|AxFlow|AxAgent|AxBuilder|AxSim|xBlueView|AxGuard|AxOps|AxAlerts)\s*·/,
];

const SCIENCE_FLOW_OPERATORS = [
  "OPTIMIZE_SOLVE",
  "CAUSAL_RCA",
  "ENTITY_RESOLVE",
  "FORECAST_SERIES",
  "FMU_CO_SIM",
] as const;

const SCIENCE_GRAPH_ALGOS = [
  "LEIDEN_MULTIPLEX",
  "TEMPORAL_MOTIF",
  "MAX_FLOW_MIN_CUT",
  "HYPERGRAPH_CENTRALITY",
  "NESTED_SBM",
  "WEIGHTED_BETWEENNESS_APPROX",
] as const;

const PARSER_MODES = ["AUTO", "PYMUPDF", "MINERU", "DOCLING"] as const;

interface RuntimeHealthGuard {
  readonly pageErrors: string[];
  readonly serverErrors: string[];
  assertClean: () => void;
}

interface Step51FixtureBundle {
  readonly suffix: string;
  readonly sandboxId: string;
  readonly studioSubgraphSlug: string;
  readonly studioPrimaryType: string;
  readonly mainTempNodeType: string;
  readonly mainTempEdgeType: string;
}

interface SchemaDocumentPayload {
  node_types: Array<Record<string, unknown>>;
  edge_types: Array<Record<string, unknown>>;
  mappings: Array<Record<string, unknown>>;
}

function authJsonHeaders(): Record<string, string> {
  return {
    Authorization: `Bearer ${AUTH_TOKEN}`,
    "Content-Type": "application/json",
  };
}

function authReadHeaders(): Record<string, string> {
  return {
    Authorization: `Bearer ${AUTH_TOKEN}`,
  };
}

function attachRuntimeHealthGuard(page: Page): RuntimeHealthGuard {
  const pageErrors: string[] = [];
  const serverErrors: string[] = [];

  page.on("pageerror", (err: Error) => {
    pageErrors.push(err.message);
  });

  page.on("response", (resp: Response) => {
    if (resp.status() >= 500) {
      serverErrors.push(
        `${resp.request().method()} ${resp.url()} -> HTTP ${resp.status()}`
      );
    }
  });

  return {
    pageErrors,
    serverErrors,
    assertClean: () => {
      expect(
        pageErrors,
        `Unexpected uncaught page errors: ${pageErrors.join(" | ")}`
      ).toEqual([]);
      expect(
        serverErrors,
        `Unexpected 5xx responses: ${serverErrors.join(" | ")}`
      ).toEqual([]);
    },
  };
}

async function prepareLivePage(
  page: Page,
  locale: "zh-CN" | "en-US" = "zh-CN"
): Promise<RuntimeHealthGuard> {
  const guard = attachRuntimeHealthGuard(page);
  await page.addInitScript(
    ({ token, initLocale }) => {
      sessionStorage.setItem("axpoint_pat_token", token);
      sessionStorage.removeItem("axpoint_logged_out");
      if (!sessionStorage.getItem("__pw_locale_initialized")) {
        localStorage.setItem("axpoint_locale", initLocale);
        sessionStorage.setItem("__pw_locale_initialized", "1");
      }
    },
    { token: AUTH_TOKEN, initLocale: locale }
  );
  await page.setViewportSize({ width: 1440, height: 900 });
  return guard;
}

async function assertTerminologyAndSelectPurity(page: Page): Promise<void> {
  const visibleText = await page.evaluate(() => document.body.innerText ?? "");
  for (const pat of BANNED_JARGON_PATTERNS) {
    expect(
      visibleText.match(pat),
      `Banned terminology leaked matching ${pat.toString()}`
    ).toBeNull();
  }
  await expect(page.locator("select")).toHaveCount(0);
}

function extractItems(raw: unknown): Array<Record<string, unknown>> {
  if (Array.isArray(raw)) {
    return raw.filter(
      (x): x is Record<string, unknown> =>
        typeof x === "object" && x !== null && !Array.isArray(x)
    );
  }
  if (
    typeof raw === "object" &&
    raw !== null &&
    "items" in raw &&
    Array.isArray((raw as { items: unknown }).items)
  ) {
    return (raw as { items: unknown[] }).items.filter(
      (x): x is Record<string, unknown> =>
        typeof x === "object" && x !== null && !Array.isArray(x)
    );
  }
  return [];
}

async function seedStep51Fixtures(
  request: APIRequestContext
): Promise<Step51FixtureBundle> {
  const alnum = `${Date.now().toString(36).slice(-5)}${Math.random().toString(36).slice(2, 6)}`;
  const tagUpper = alnum.toUpperCase();
  const suffix = `s51_${alnum}`;
  const studioSubgraphSlug = `s51_studio_${alnum}`;
  const studioPrimaryType = `S51GridStation${tagUpper}`;
  const studioSecondaryType = `S51FeederBus${tagUpper}`;
  const studioEdgeType = `S51_FEEDS_${tagUpper}`;
  const mainTempNodeType = `S51GraphNode${tagUpper}`;
  const mainTempEdgeType = `S51_REL_${tagUpper}`;

  // 1. Create isolated AxSim sandbox + 3 overlay nodes & 2 directed links
  const sbResp = await request.post(`${CORE_BASE_URL}/api/axsim/sandboxes`, {
    headers: authJsonHeaders(),
    data: {
      name: `Step51 科学工作台验收沙盘 ${suffix}`,
      scope: {
        type_names: [`__s51_empty_${suffix}__`],
        max_nodes: 100,
      },
    },
  });
  expect(sbResp.ok(), await sbResp.text()).toBe(true);
  const sbBody = (await sbResp.json()) as { id: string };
  const sandboxId = sbBody.id;

  const nodeAResp = await request.post(
    `${CORE_BASE_URL}/api/axsim/sandboxes/${sandboxId}/nodes`,
    {
      headers: authJsonHeaders(),
      data: {
        type_name: "Step51EssUnit",
        node_key: `S51_ESS_A_${suffix}`,
        title: "储能站A",
        metrics: { supply_mw: 100 },
      },
    }
  );
  expect(nodeAResp.ok(), await nodeAResp.text()).toBe(true);
  const nodeA = (await nodeAResp.json()) as { id: string };

  const nodeBResp = await request.post(
    `${CORE_BASE_URL}/api/axsim/sandboxes/${sandboxId}/nodes`,
    {
      headers: authJsonHeaders(),
      data: {
        type_name: "Step51EssUnit",
        node_key: `S51_ESS_B_${suffix}`,
        title: "储能站B",
        metrics: { supply_mw: 100 },
      },
    }
  );
  expect(nodeBResp.ok(), await nodeBResp.text()).toBe(true);
  const nodeB = (await nodeBResp.json()) as { id: string };

  const busResp = await request.post(
    `${CORE_BASE_URL}/api/axsim/sandboxes/${sandboxId}/nodes`,
    {
      headers: authJsonHeaders(),
      data: {
        type_name: "Step51FeederBus",
        node_key: `S51_BUS_N1_${suffix}`,
        title: "重载馈线母线",
        metrics: { supply_mw: 75 },
      },
    }
  );
  expect(busResp.ok(), await busResp.text()).toBe(true);
  const busNode = (await busResp.json()) as { id: string };

  for (const srcId of [nodeA.id, nodeB.id]) {
    const linkResp = await request.post(
      `${CORE_BASE_URL}/api/axsim/sandboxes/${sandboxId}/links`,
      {
        headers: authJsonHeaders(),
        data: {
          link_type: "S51_SUPPLIES",
          src_node_id: srcId,
          dst_node_id: busNode.id,
          weight: 0.5,
        },
      }
    );
    expect(linkResp.ok(), await linkResp.text()).toBe(true);
  }

  // 2. Create clean Studio subgraph + publish minimal schema for LinkML export
  const sgResp = await request.post(`${CORE_BASE_URL}/api/xblue/subgraphs`, {
    headers: authJsonHeaders(),
    data: {
      slug: studioSubgraphSlug,
      display_name: `Step51 科学建模子图 ${suffix}`,
      description: "Step 51 零 Mock 验收临时子图",
    },
  });
  expect(sgResp.ok(), await sgResp.text()).toBe(true);

  const sgSchemaResp = await request.post(
    `${CORE_BASE_URL}/api/xblue/schema?subgraph=${encodeURIComponent(studioSubgraphSlug)}`,
    {
      headers: authJsonHeaders(),
      data: {
        node_types: [
          {
            name: studioPrimaryType,
            display_name: "调度储能站",
            description: "Step 51 标准导出测试对象类型",
            icon: "zap",
            color: "#2563eb",
            title_template: "{node_key}",
            properties: [
              {
                name: "rated_mw",
                display_name: "额定出力",
                kind: "METRIC",
                data_type: "FLOAT64",
                required: false,
                pii_category: "NONE",
              },
            ],
            agg_rules: [],
            derived_rules: [],
            actions: [],
          },
          {
            name: studioSecondaryType,
            display_name: "区域馈线母线",
            description: "Step 51 标准导出下游对象类型",
            icon: "network",
            color: "#0f766e",
            title_template: "{node_key}",
            properties: [
              {
                name: "load_mw",
                display_name: "实时负荷",
                kind: "METRIC",
                data_type: "FLOAT64",
                required: false,
                pii_category: "NONE",
              },
            ],
            agg_rules: [],
            derived_rules: [],
            actions: [],
          },
        ],
        edge_types: [
          {
            name: studioEdgeType,
            src_type_name: studioPrimaryType,
            dst_type_name: studioSecondaryType,
            cardinality: "MANY_TO_MANY",
            impact_weight: 0.6,
            properties: [],
          },
        ],
        mappings: [],
        change_summary: `step51 e2e schema ${suffix}`,
        force: true,
      },
    }
  );
  expect(sgSchemaResp.ok(), await sgSchemaResp.text()).toBe(true);

  // 3. Register temporary graph node/edge type on main and seed 4 timestamped nodes + cycle links
  const curSchemaResp = await request.get(
    `${CORE_BASE_URL}/api/xblue/schema?subgraph=main`,
    { headers: authReadHeaders() }
  );
  expect(curSchemaResp.ok(), await curSchemaResp.text()).toBe(true);
  const curSchema = (await curSchemaResp.json()) as SchemaDocumentPayload;

  const pubMainResp = await request.post(
    `${CORE_BASE_URL}/api/xblue/schema?subgraph=main`,
    {
      headers: authJsonHeaders(),
      data: {
        node_types: [
          ...curSchema.node_types.filter((nt) => nt.name !== mainTempNodeType),
          {
            name: mainTempNodeType,
            display_name: "Step51 科学图测试节点",
            title_template: "{node_key}",
            properties: [
              {
                name: "risk_score",
                display_name: "风险分值",
                kind: "METRIC",
                data_type: "FLOAT64",
                required: false,
                pii_category: "NONE",
              },
            ],
            agg_rules: [],
            derived_rules: [],
            actions: [],
          },
        ],
        edge_types: [
          ...curSchema.edge_types.filter((et) => et.name !== mainTempEdgeType),
          {
            name: mainTempEdgeType,
            src_type_name: mainTempNodeType,
            dst_type_name: mainTempNodeType,
            cardinality: "MANY_TO_MANY",
            impact_weight: 0.8,
            properties: [],
          },
        ],
        mappings: curSchema.mappings ?? [],
        change_summary: `step51 graph seed ${suffix}`,
        force: true,
      },
    }
  );
  expect(pubMainResp.ok(), await pubMainResp.text()).toBe(true);

  const baseMs = Date.now() - 2 * 86_400_000;
  const nodeKeys = [
    `G_A_${suffix}`,
    `G_B_${suffix}`,
    `G_C_${suffix}`,
    `G_D_${suffix}`,
  ];
  const bulkResp = await request.post(`${CORE_BASE_URL}/api/xblue/nodes/bulk`, {
    headers: authJsonHeaders(),
    data: {
      nodes: nodeKeys.map((key, idx) => ({
        type_name: mainTempNodeType,
        node_key: key,
        title: `图节点-${idx + 1}`,
        properties: { batch: suffix },
        metrics: { risk_score: 40 + idx * 12 },
      })),
      links: [
        {
          link_type: mainTempEdgeType,
          src: { type_name: mainTempNodeType, node_key: nodeKeys[0] },
          dst: { type_name: mainTempNodeType, node_key: nodeKeys[1] },
          weight: 0.9,
          valid_from: new Date(baseMs + 1 * 3_600_000).toISOString(),
        },
        {
          link_type: mainTempEdgeType,
          src: { type_name: mainTempNodeType, node_key: nodeKeys[1] },
          dst: { type_name: mainTempNodeType, node_key: nodeKeys[2] },
          weight: 0.9,
          valid_from: new Date(baseMs + 2 * 3_600_000).toISOString(),
        },
        {
          link_type: mainTempEdgeType,
          src: { type_name: mainTempNodeType, node_key: nodeKeys[2] },
          dst: { type_name: mainTempNodeType, node_key: nodeKeys[0] },
          weight: 0.9,
          valid_from: new Date(baseMs + 3 * 3_600_000).toISOString(),
        },
        {
          link_type: mainTempEdgeType,
          src: { type_name: mainTempNodeType, node_key: nodeKeys[2] },
          dst: { type_name: mainTempNodeType, node_key: nodeKeys[3] },
          weight: 0.7,
          valid_from: new Date(baseMs + 4 * 3_600_000).toISOString(),
        },
      ],
    },
  });
  expect(bulkResp.ok(), await bulkResp.text()).toBe(true);

  return {
    suffix,
    sandboxId,
    studioSubgraphSlug,
    studioPrimaryType,
    mainTempNodeType,
    mainTempEdgeType,
  };
}

async function cleanupStep51Fixtures(
  request: APIRequestContext,
  fixtures: Step51FixtureBundle | null
): Promise<void> {
  if (!fixtures) return;

  await request
    .delete(`${CORE_BASE_URL}/api/axsim/sandboxes/${fixtures.sandboxId}`, {
      headers: authReadHeaders(),
    })
    .catch(() => undefined);

  await request
    .delete(
      `${CORE_BASE_URL}/api/xblue/subgraphs/${encodeURIComponent(fixtures.studioSubgraphSlug)}`,
      { headers: authReadHeaders() }
    )
    .catch(() => undefined);

  // Delete temporary main nodes before stripping temporary main schema types
  const nodesResp = await request
    .get(
      `${CORE_BASE_URL}/api/xblue/nodes?subgraph=main&type_name=${encodeURIComponent(fixtures.mainTempNodeType)}&limit=500`,
      { headers: authReadHeaders() }
    )
    .catch(() => null);
  if (nodesResp && nodesResp.ok()) {
    const items = extractItems(await nodesResp.json().catch(() => []));
    for (const item of items) {
      const nid = item.id;
      if (typeof nid === "string" && nid.length > 0) {
        await request
          .delete(`${CORE_BASE_URL}/api/xblue/nodes/${encodeURIComponent(nid)}`, {
            headers: authReadHeaders(),
          })
          .catch(() => undefined);
      }
    }
  }

  const schemaResp = await request
    .get(`${CORE_BASE_URL}/api/xblue/schema?subgraph=main`, {
      headers: authReadHeaders(),
    })
    .catch(() => null);
  if (schemaResp && schemaResp.ok()) {
    const cur = (await schemaResp.json().catch(() => null)) as SchemaDocumentPayload | null;
    if (cur && Array.isArray(cur.node_types) && Array.isArray(cur.edge_types)) {
      const keptNodes = cur.node_types.filter(
        (nt) => nt.name !== fixtures.mainTempNodeType
      );
      const validNames = new Set(
        keptNodes.map((nt) => String(nt.name ?? ""))
      );
      const keptEdges = cur.edge_types.filter(
        (et) =>
          et.name !== fixtures.mainTempEdgeType &&
          validNames.has(String(et.src_type_name ?? "")) &&
          validNames.has(String(et.dst_type_name ?? ""))
      );
      await request
        .post(`${CORE_BASE_URL}/api/xblue/schema?subgraph=main`, {
          headers: authJsonHeaders(),
          data: {
            node_types: keptNodes,
            edge_types: keptEdges,
            mappings: cur.mappings ?? [],
            change_summary: `step51 e2e cleanup (${fixtures.suffix})`,
            force: true,
            cascade: true,
          },
        })
        .catch(() => undefined);
    }
  }
}

test.describe.serial("Step 51 · Scientific Workbench UX (Zero-Mock Live)", () => {
  let fixtures: Step51FixtureBundle | null = null;

  test.beforeAll(async ({ request }) => {
    fixtures = await seedStep51Fixtures(request);
  });

  test.afterAll(async ({ request }) => {
    await cleanupStep51Fixtures(request, fixtures);
    fixtures = null;
  });

  test("AxSim scientific drawers & tabs: Optimize, Sensitivity, Physics/FMU, Discovery & RCA/Influence", async ({
    page,
  }) => {
    test.setTimeout(90_000);
    expect(fixtures).not.toBeNull();
    const fx = fixtures!;
    const guard = await prepareLivePage(page, "zh-CN");

    await page.goto(`/sim?sandbox=${encodeURIComponent(fx.sandboxId)}`);
    await expect(page.getByTestId("axsim-workbench")).toBeVisible({
      timeout: 20_000,
    });
    await expect(page.getByTestId("sandbox-status-badge")).toBeVisible({
      timeout: 20_000,
    });

    // 1. Optimize Solver Drawer & solver strategy switching
    await page.getByTestId("axsim-open-optimize").click();
    await expect(page.getByTestId("axsim-optimize-drawer")).toBeVisible();
    await chooseSelectOption(page, "axsim-optimize-solver-select", "HIGHS_MIP");
    await expect(page.getByTestId("axsim-optimize-solver-select")).toHaveAttribute(
      "data-value",
      "HIGHS_MIP"
    );
    await chooseSelectOption(
      page,
      "axsim-optimize-solver-select",
      "ORTOOLS_CPSAT"
    );
    await expect(page.getByTestId("axsim-optimize-solver-select")).toHaveAttribute(
      "data-value",
      "ORTOOLS_CPSAT"
    );
    await page.getByTestId("axsim-optimize-close").click();
    await expect(page.getByTestId("axsim-optimize-drawer")).toBeHidden();

    // 2. Sensitivity Tornado Tab
    await page.getByTestId("axsim-tab-sensitivity").click();
    await expect(page.getByTestId("axsim-sensitivity-panel")).toBeVisible();
    await expect(page.getByTestId("axsim-sensitivity-qmc-bands")).toBeVisible();
    await expect(page.getByTestId("axsim-sensitivity-run")).toBeVisible();

    // 3. FMU & Industry Physics Tab
    await page.getByTestId("axsim-tab-fmu").click();
    await expect(page.getByTestId("axsim-fmu-panel")).toBeVisible();
    await expect(page.getByTestId("axsim-physics-engine-select")).toBeVisible();
    await expect(page.getByTestId("axsim-fmu-model-select")).toBeVisible();

    // 4. Causal Discovery Modal
    await page.getByTestId("axsim-open-discovery").click();
    await expect(page.getByTestId("axsim-causal-discovery-modal")).toBeVisible();
    await expect(page.getByTestId("axsim-causal-discovery-algo")).toBeVisible();
    await page.getByTestId("axsim-causal-discovery-close").click();
    await expect(page.getByTestId("axsim-causal-discovery-modal")).toBeHidden();

    // 5. Causal RCA Drawer & Influence Diagram Tab
    await page.getByTestId("axsim-open-rca").click();
    await expect(page.getByTestId("axsim-causal-rca-drawer")).toBeVisible();
    await expect(page.getByTestId("axsim-causal-rca-kind")).toBeVisible();
    await page.getByTestId("axsim-influence-tab").click();
    await expect(page.getByTestId("axsim-influence-spec-input")).toBeVisible();
    await expect(page.getByTestId("axsim-influence-run")).toBeVisible();
    await page.getByTestId("axsim-causal-rca-close").click();
    await expect(page.getByTestId("axsim-causal-rca-drawer")).toBeHidden();

    await assertTerminologyAndSelectPurity(page);
    guard.assertClean();
  });

  test("AxFlow 5 scientific operator cards & structured inspector forms", async ({
    page,
  }) => {
    test.setTimeout(90_000);
    const guard = await prepareLivePage(page, "zh-CN");

    await page.goto("/flow");
    const palette = page.getByTestId("axflow-operator-palette");
    await expect(palette).toBeVisible({ timeout: 20_000 });

    for (const kind of SCIENCE_FLOW_OPERATORS) {
      const card = page.getByTestId(`axflow-op-card-${kind}`);
      await card.scrollIntoViewIfNeeded();
      await expect(card).toBeVisible({ timeout: 10_000 });

      const addBtn = page.getByTestId(`palette-add-${kind}`);
      await addBtn.click();
      await expect(page.getByTestId(`axflow-science-config-${kind}`)).toBeVisible({
        timeout: 15_000,
      });
    }

    await assertTerminologyAndSelectPurity(page);
    guard.assertClean();
  });

  test("xBlueStudio ER drawer, live LinkML export & live Datalog recursive evaluation", async ({
    page,
  }) => {
    test.setTimeout(90_000);
    expect(fixtures).not.toBeNull();
    const fx = fixtures!;
    const guard = await prepareLivePage(page, "zh-CN");

    await page.goto(
      `/studio?subgraph=${encodeURIComponent(fx.studioSubgraphSlug)}`
    );
    await expect(page.getByTestId("studio-open-er")).toBeVisible({
      timeout: 20_000,
    });

    // 1. Probabilistic Entity Resolution Drawer
    await page.getByTestId("studio-open-er").click();
    await expect(page.getByTestId("studio-er-drawer")).toBeVisible();
    await expect(page.getByTestId("studio-er-target-type")).toBeVisible();
    await expect(page.getByTestId("studio-er-run")).toBeVisible();
    await page.getByTestId("studio-er-close-btn").click();
    await expect(page.getByTestId("studio-er-drawer")).toBeHidden();

    // 2. Standard Schema Interop Modal -> real LinkML YAML export
    await page.getByTestId("studio-open-standard-schema").click();
    await expect(
      page.getByTestId("studio-standard-schema-modal")
    ).toBeVisible();
    await page.getByTestId("studio-schema-export-btn").click();
    const exportOutput = page.getByTestId("studio-schema-export-output");
    await expect(exportOutput).toBeVisible({ timeout: 30_000 });
    await expect(exportOutput).toContainText("classes:");
    await expect(exportOutput).toContainText(fx.studioPrimaryType);
    await page.getByTestId("studio-standard-schema-close-btn").click();
    await expect(page.getByTestId("studio-standard-schema-modal")).toBeHidden();

    // 3. Recursive Rule Panel -> live pure-Rust Datalog fixed-point evaluation
    await page.getByTestId("studio-open-datalog").click();
    await expect(page.getByTestId("studio-recursive-rule-panel")).toBeVisible();
    await page.getByTestId("studio-datalog-run").click();
    const datalogResults = page.getByTestId("studio-datalog-results");
    await expect(datalogResults).toBeVisible({ timeout: 20_000 });
    await expect(page.getByTestId("studio-datalog-converged-badge")).toContainText(
      /已收敛|Converged/
    );
    await expect(datalogResults).toContainText("HoldCo_A");
    await expect(datalogResults).toContainText("Asset_D");
    await page.getByTestId("studio-datalog-close-btn").click();
    await expect(page.getByTestId("studio-recursive-rule-panel")).toBeHidden();

    await assertTerminologyAndSelectPurity(page);
    guard.assertClean();
  });

  test("xBlueGraph 6 scientific algorithms, Sidecar backend badge & TemporalWindowSlider", async ({
    page,
  }) => {
    test.setTimeout(90_000);
    const guard = await prepareLivePage(page, "zh-CN");

    await page.goto("/graph");
    await expect(page.getByTestId("temporal-window-slider")).toBeVisible({
      timeout: 20_000,
    });

    // Open algorithm side panel & assert all 6 scientific graph algorithms exist
    await page.getByTestId("side-tab-algo").click();
    await expect(page.getByTestId("algo-panel")).toBeVisible();

    await page.getByTestId("algo-select").click();
    const listbox = page.getByTestId("algo-select-listbox");
    await expect(listbox).toBeVisible();
    for (const algo of SCIENCE_GRAPH_ALGOS) {
      await expect(
        listbox.locator(`[data-option-value="${algo}"]`)
      ).toBeVisible();
    }

    // Run LEIDEN_MULTIPLEX and verify backend execution badge
    await listbox.locator('[data-option-value="LEIDEN_MULTIPLEX"]').click();
    await page.getByTestId("algo-run-btn").click();
    await expect(page.getByTestId("algo-results")).toBeVisible({
      timeout: 30_000,
    });
    await expect(page.getByTestId("graph-algo-backend-badge")).toContainText(
      /科学计算|Science Engine/
    );

    // Apply temporal window slider and verify motif summary renders
    await page.getByTestId("temporal-window-apply").click();
    await expect(page.getByTestId("temporal-motif-summary")).toContainText(
      /模式计数|Motifs/,
      { timeout: 30_000 }
    );

    await assertTerminologyAndSelectPurity(page);
    guard.assertClean();
  });

  test("AnalyticsStudio Forecast tab controls, anti-leakage embargo & reconciliation options", async ({
    page,
  }) => {
    test.setTimeout(60_000);
    const guard = await prepareLivePage(page, "zh-CN");

    await page.goto("/analytics");
    await page.getByTestId("analytics-tab-forecast").click();
    await expect(page.getByTestId("forecast-panel")).toBeVisible({
      timeout: 20_000,
    });

    await expect(page.getByTestId("forecast-dataset-select")).toBeVisible();
    await expect(page.getByTestId("forecast-model-select")).toBeVisible();
    await expect(
      page.getByTestId("forecast-reconciliation-select")
    ).toBeVisible();
    await expect(page.getByTestId("forecast-horizon-input")).toBeVisible();
    await expect(page.getByTestId("forecast-embargo-input")).toBeVisible();
    await expect(page.getByTestId("forecast-alpha-input")).toBeVisible();
    await expect(page.getByTestId("forecast-add-hierarchy-edge")).toBeVisible();

    await chooseSelectOption(
      page,
      "forecast-model-select",
      "LIGHTGBM_CONFORMAL"
    );
    await expect(page.getByTestId("forecast-model-select")).toHaveAttribute(
      "data-value",
      "LIGHTGBM_CONFORMAL"
    );

    await chooseSelectOption(
      page,
      "forecast-reconciliation-select",
      "MINT_SHRINK"
    );
    await expect(
      page.getByTestId("forecast-reconciliation-select")
    ).toHaveAttribute("data-value", "MINT_SHRINK");

    await page.getByTestId("forecast-horizon-input").fill("5");
    await page.getByTestId("forecast-embargo-input").fill("5");
    await expect(page.getByTestId("forecast-embargo-input")).toHaveValue("5");

    await assertTerminologyAndSelectPurity(page);
    guard.assertClean();
  });

  test("AxHub & Knowledge parser mode selector switches AUTO/PYMUPDF/MINERU/DOCLING with zero native <select>", async ({
    page,
  }) => {
    test.setTimeout(60_000);
    const guard = await prepareLivePage(page, "zh-CN");

    // 1. AxHub Uploads tab
    await page.goto("/hub?tab=uploads");
    await expect(page.getByTestId("axhub-parser-engine-select")).toBeVisible({
      timeout: 20_000,
    });
    for (const mode of PARSER_MODES) {
      await chooseSelectOption(page, "axhub-parser-engine-select", mode);
      await expect(
        page.getByTestId("axhub-parser-engine-select")
      ).toHaveAttribute("data-value", mode);
    }
    await assertTerminologyAndSelectPurity(page);

    // 2. Knowledge catalog parser bar
    await page.goto("/knowledge");
    await expect(
      page.getByTestId("knowledge-parser-engine-select")
    ).toBeVisible({ timeout: 20_000 });
    for (const mode of PARSER_MODES) {
      await chooseSelectOption(page, "knowledge-parser-engine-select", mode);
      await expect(
        page.getByTestId("knowledge-parser-engine-select")
      ).toHaveAttribute("data-value", mode);
    }
    await assertTerminologyAndSelectPurity(page);

    guard.assertClean();
  });

  test("Bilingual zh-CN <-> en-US switching & terminology purity across scientific workbenches", async ({
    page,
  }) => {
    test.setTimeout(90_000);
    expect(fixtures).not.toBeNull();
    const fx = fixtures!;
    const guard = await prepareLivePage(page, "zh-CN");

    const routesToCheck: ReadonlyArray<{
      readonly path: string;
      readonly readyTestId: string;
      readonly zhText: RegExp;
      readonly enText: RegExp;
    }> = [
      {
        path: `/sim?sandbox=${encodeURIComponent(fx.sandboxId)}`,
        readyTestId: "axsim-open-optimize",
        zhText: /自动寻优/,
        enText: /Optimize/,
      },
      {
        path: `/studio?subgraph=${encodeURIComponent(fx.studioSubgraphSlug)}`,
        readyTestId: "studio-open-standard-schema",
        zhText: /标准模式/,
        enText: /Standard Schema/,
      },
      {
        path: "/graph",
        readyTestId: "temporal-window-slider",
        zhText: /时间窗/,
        enText: /Time Window/,
      },
      {
        path: "/analytics?tab=forecast",
        readyTestId: "forecast-panel",
        zhText: /共形层级时序预测/,
        enText: /Conformal Hierarchical Forecast/,
      },
      {
        path: "/knowledge",
        readyTestId: "knowledge-parser-bar",
        zhText: /解析模式/,
        enText: /Parser Mode/,
      },
    ];

    // Check zh-CN purity first
    for (const route of routesToCheck) {
      await page.goto(route.path);
      const ready = page.getByTestId(route.readyTestId);
      await expect(ready).toBeVisible({ timeout: 20_000 });
      await expect(ready).toContainText(route.zhText);
      await assertTerminologyAndSelectPurity(page);
    }

    // Switch to en-US via real header toggle and re-verify
    await page.getByTestId("locale-toggle-btn").click();
    for (const route of routesToCheck) {
      await page.goto(route.path);
      const ready = page.getByTestId(route.readyTestId);
      await expect(ready).toBeVisible({ timeout: 20_000 });
      await expect(ready).toContainText(route.enText);
      await assertTerminologyAndSelectPurity(page);
    }

    // Restore zh-CN
    await page.getByTestId("locale-toggle-btn").click();
    await expect(page.getByTestId("knowledge-parser-bar")).toContainText(
      /解析模式/
    );

    guard.assertClean();
  });
});

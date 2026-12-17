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

interface NodeBufferLike extends Uint8Array {
  readonly byteLength: number;
}

declare const Buffer: {
  from(input: string, encoding?: string): NodeBufferLike;
  byteLength(input: string, encoding?: string): number;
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

interface RuntimeHealthGuard {
  readonly pageErrors: string[];
  readonly serverErrors: string[];
  assertClean: () => void;
}

interface SchemaDocumentPayload {
  node_types: Array<Record<string, unknown>>;
  edge_types: Array<Record<string, unknown>>;
  mappings: Array<Record<string, unknown>>;
}

interface V7JourneyFixtures {
  readonly suffix: string;
  readonly studioSubgraphSlug: string;
  readonly studioPrimaryType: string;
  readonly sandboxId: string;
  readonly essAKey: string;
  readonly essBKey: string;
  readonly feederBusId: string;
  readonly feederBusKey: string;
  readonly mainGeoNodeType: string;
  readonly mainGeoEdgeType: string;
  readonly forecastDatasetId: string;
  readonly forecastDatasetName: string;
  readonly mapDashboardId: string;
  readonly mapDashboardSlug: string;
  readonly mapWidgetId: string;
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

function buildMinimalValidPdfBytes(
  title: string,
  lines: readonly string[]
): NodeBufferLike {
  const escapePdf = (input: string): string =>
    input.replace(/\\/g, "\\\\").replace(/\(/g, "\\(").replace(/\)/g, "\\)");

  const ops: string[] = [
    "BT",
    "/F1 14 Tf",
    "72 740 Td",
    `(${escapePdf(title)}) Tj`,
    "/F1 11 Tf",
  ];
  for (const line of lines) {
    ops.push("0 -22 Td");
    ops.push(`(${escapePdf(line)}) Tj`);
  }
  ops.push("ET");
  const contentStream = `${ops.join("\n")}\n`;

  const objects: readonly string[] = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
    `<< /Length ${Buffer.byteLength(contentStream, "utf8")} >>\nstream\n${contentStream}endstream`,
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
  ];

  let out = "%PDF-1.4\n";
  const offsets: number[] = [0];
  for (let i = 0; i < objects.length; i += 1) {
    offsets.push(Buffer.byteLength(out, "utf8"));
    out += `${i + 1} 0 obj\n${objects[i]}\nendobj\n`;
  }
  const xrefOffset = Buffer.byteLength(out, "utf8");
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (let i = 1; i < offsets.length; i += 1) {
    out += `${String(offsets[i]).padStart(10, "0")} 00000 n \n`;
  }
  out += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xrefOffset}\n%%EOF\n`;
  return Buffer.from(out, "utf8");
}

function buildForecastPanelCsv(runSalt: string): string {
  const rows: string[] = ["ds,entity_id,y"];
  const startUtc = Date.UTC(2025, 0, 1);
  let hash = 0;
  for (let i = 0; i < runSalt.length; i += 1) {
    hash = (hash * 31 + runSalt.charCodeAt(i)) % 9973;
  }
  const saltOffset = ((hash % 899) + 100) * 0.0001;
  const entities: ReadonlyArray<{
    readonly id: string;
    readonly base: number;
    readonly slope: number;
    readonly phase: number;
  }> = [
    { id: "REGION_NORTH", base: 120, slope: 0.45, phase: 0.2 },
    { id: "REGION_SOUTH", base: 85, slope: 0.3, phase: 1.4 },
  ];

  for (const ent of entities) {
    for (let day = 0; day < 60; day += 1) {
      const dt = new Date(startUtc + day * 86_400_000);
      const ds = dt.toISOString().slice(0, 10);
      const seasonal = 6.5 * Math.sin((2 * Math.PI * day) / 7 + ent.phase);
      const harmonic = 2.0 * Math.cos((2 * Math.PI * day) / 14 + ent.phase);
      const deterministicRipple = ((day * 7 + Math.round(ent.base)) % 5) - 2;
      const val =
        ent.base +
        ent.slope * day +
        seasonal +
        harmonic +
        deterministicRipple * 0.6 +
        (day === 0 ? saltOffset : 0);
      rows.push(`${ds},${ent.id},${val.toFixed(4)}`);
    }
  }
  return `${rows.join("\n")}\n`;
}

function buildRcaSnapshots(
  srcAKey: string,
  srcBKey: string,
  targetKey: string
): {
  readonly baseline: Array<Record<string, number>>;
  readonly anomaly: Array<Record<string, number>>;
} {
  const baseline: Array<Record<string, number>> = [];
  for (let i = 0; i < 24; i += 1) {
    const a = 100 + Math.sin(i * 0.7) * 4.5 + ((i % 5) - 2) * 0.8;
    const b = 95 + Math.cos(i * 0.5) * 3.5 + ((i % 3) - 1) * 0.6;
    const bus = 0.62 * a + 0.38 * b + Math.sin(i * 1.1) * 0.4;
    baseline.push({
      [srcAKey]: Number(a.toFixed(3)),
      [srcBKey]: Number(b.toFixed(3)),
      [targetKey]: Number(bus.toFixed(3)),
    });
  }

  const anomaly: Array<Record<string, number>> = [];
  for (let i = 0; i < 4; i += 1) {
    const a = 158 + i * 2.5;
    const b = 96 + i * 0.3;
    const bus = 0.62 * a + 0.38 * b + 1.5;
    anomaly.push({
      [srcAKey]: Number(a.toFixed(3)),
      [srcBKey]: Number(b.toFixed(3)),
      [targetKey]: Number(bus.toFixed(3)),
    });
  }

  return { baseline, anomaly };
}

async function uploadCsvDatasetLive(
  request: APIRequestContext,
  dsPrefix: string,
  csvBody: string
): Promise<{ readonly datasetId: string; readonly datasetName: string }> {
  const csvBytes = Buffer.from(csvBody, "utf8");
  const initResp = await request.post(`${CORE_BASE_URL}/api/axhub/uploads/init`, {
    headers: authJsonHeaders(),
    data: {
      filename: `${dsPrefix}.csv`,
      total_size_bytes: csvBytes.byteLength,
      to_datasets: true,
      to_knowledge: false,
      dataset_prefix: dsPrefix,
    },
  });
  expect(initResp.ok(), await initResp.text()).toBe(true);
  const initBody = (await initResp.json()) as { session_id: string };

  const partResp = await request.put(
    `${CORE_BASE_URL}/api/axhub/uploads/sessions/${encodeURIComponent(initBody.session_id)}/parts/1`,
    {
      headers: {
        Authorization: `Bearer ${AUTH_TOKEN}`,
        "Content-Type": "application/octet-stream",
      },
      data: csvBytes,
    }
  );
  expect(partResp.ok(), await partResp.text()).toBe(true);

  const compResp = await request.post(
    `${CORE_BASE_URL}/api/axhub/uploads/sessions/${encodeURIComponent(initBody.session_id)}/complete`,
    {
      headers: authJsonHeaders(),
      data: { total_parts: 1 },
    }
  );
  expect(compResp.ok(), await compResp.text()).toBe(true);
  const compBody = (await compResp.json()) as {
    upload_id: string;
    job_id?: string | null;
  };

  if (compBody.job_id) {
    let finalStatus = "PENDING";
    for (let attempt = 0; attempt < 90; attempt += 1) {
      const jobResp = await request.get(
        `${CORE_BASE_URL}/api/axops/jobs/${encodeURIComponent(compBody.job_id)}`,
        { headers: authReadHeaders() }
      );
      if (jobResp.ok()) {
        const jobJson = (await jobResp.json()) as { status?: string };
        finalStatus = jobJson.status ?? finalStatus;
        if (finalStatus === "SUCCEEDED") {
          break;
        }
        expect(["FAILED", "CANCELED", "EXPIRED"]).not.toContain(finalStatus);
      }
      await new Promise((resolve) => setTimeout(resolve, 400));
    }
    expect(finalStatus).toBe("SUCCEEDED");
  }

  const uploadResp = await request.get(
    `${CORE_BASE_URL}/api/axhub/uploads/${encodeURIComponent(compBody.upload_id)}`,
    { headers: authReadHeaders() }
  );
  expect(uploadResp.ok(), await uploadResp.text()).toBe(true);
  const uploadDetail = (await uploadResp.json()) as { dataset_ids: string[] };
  expect(uploadDetail.dataset_ids.length).toBeGreaterThan(0);

  const datasetId = uploadDetail.dataset_ids[0]!;
  const dsResp = await request.get(
    `${CORE_BASE_URL}/api/axhub/datasets/${encodeURIComponent(datasetId)}`,
    { headers: authReadHeaders() }
  );
  expect(dsResp.ok(), await dsResp.text()).toBe(true);
  const dsRecord = (await dsResp.json()) as { name: string };
  return { datasetId, datasetName: dsRecord.name };
}

async function seedV7JourneyFixtures(
  request: APIRequestContext
): Promise<V7JourneyFixtures> {
  const alnum = `${Date.now().toString(36).slice(-5)}${Math.random().toString(36).slice(2, 6)}`;
  const tagUpper = alnum.toUpperCase();
  const suffix = `v7_${alnum}`;
  const studioSubgraphSlug = `v7_studio_${alnum}`;
  const studioPrimaryType = `V7PowerAsset${tagUpper}`;
  const studioSecondaryType = `V7FeederLine${tagUpper}`;
  const studioEdgeType = `V7_FEEDS_${tagUpper}`;
  const mainGeoNodeType = `V7GeoStation${tagUpper}`;
  const mainGeoEdgeType = `V7_GRID_LINK_${tagUpper}`;

  // 1. Studio subgraph + published schema (for LinkML export + Datalog + ER)
  const sgResp = await request.post(`${CORE_BASE_URL}/api/xblue/subgraphs`, {
    headers: authJsonHeaders(),
    data: {
      slug: studioSubgraphSlug,
      display_name: `V7 全链路科学建模子图 ${suffix}`,
      description: "Phase 7 零 Mock 闭环验收子图",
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
            display_name: "区域发电储能站",
            description: "Phase 7 LinkML 导出对象",
            icon: "zap",
            color: "#2563eb",
            title_template: "{node_key}",
            properties: [
              {
                name: "supply_mw",
                display_name: "出力兆瓦",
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
            display_name: "主干馈线",
            description: "Phase 7 下游受端母线",
            icon: "network",
            color: "#0f766e",
            title_template: "{node_key}",
            properties: [
              {
                name: "load_mw",
                display_name: "负载兆瓦",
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
            impact_weight: 0.5,
            properties: [],
          },
        ],
        mappings: [],
        change_summary: `v7 studio schema ${suffix}`,
        force: true,
      },
    }
  );
  expect(sgSchemaResp.ok(), await sgSchemaResp.text()).toBe(true);

  // 2. Main schema geo+temporal node/edge types + 6 geo-located nodes & 6 timestamped cycle links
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
          ...curSchema.node_types.filter((nt) => nt.name !== mainGeoNodeType),
          {
            name: mainGeoNodeType,
            display_name: "V7 空间调度站",
            title_template: "{node_key}",
            properties: [
              {
                name: "dispatch_load",
                display_name: "调度负荷",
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
          ...curSchema.edge_types.filter((et) => et.name !== mainGeoEdgeType),
          {
            name: mainGeoEdgeType,
            src_type_name: mainGeoNodeType,
            dst_type_name: mainGeoNodeType,
            cardinality: "MANY_TO_MANY",
            impact_weight: 0.85,
            properties: [],
          },
        ],
        mappings: curSchema.mappings ?? [],
        change_summary: `v7 geo graph seed ${suffix}`,
        force: true,
      },
    }
  );
  expect(pubMainResp.ok(), await pubMainResp.text()).toBe(true);

  const geoPoints: ReadonlyArray<{
    readonly key: string;
    readonly title: string;
    readonly lng: number;
    readonly lat: number;
    readonly load: number;
  }> = [
    { key: `SH_N1_${suffix}`, title: "上海浦东站1", lng: 121.522, lat: 31.236, load: 88 },
    { key: `SH_N2_${suffix}`, title: "上海浦东站2", lng: 121.535, lat: 31.224, load: 74 },
    { key: `SH_N3_${suffix}`, title: "上海徐汇站3", lng: 121.442, lat: 31.193, load: 91 },
    { key: `SH_N4_${suffix}`, title: "上海静安站4", lng: 121.454, lat: 31.228, load: 67 },
    { key: `SH_N5_${suffix}`, title: "上海杨浦站5", lng: 121.518, lat: 31.276, load: 82 },
    { key: `SH_N6_${suffix}`, title: "上海闵行站6", lng: 121.388, lat: 31.158, load: 79 },
  ];
  const baseMs = Date.now() - 2 * 86_400_000;
  const bulkResp = await request.post(`${CORE_BASE_URL}/api/xblue/nodes/bulk`, {
    headers: authJsonHeaders(),
    data: {
      nodes: geoPoints.map((pt) => ({
        type_name: mainGeoNodeType,
        node_key: pt.key,
        title: pt.title,
        properties: { region: "SH" },
        metrics: { dispatch_load: pt.load },
        geo: { lng: pt.lng, lat: pt.lat },
      })),
      links: [
        // Directed temporal triangle 1
        {
          link_type: mainGeoEdgeType,
          src: { type_name: mainGeoNodeType, node_key: geoPoints[0].key },
          dst: { type_name: mainGeoNodeType, node_key: geoPoints[1].key },
          weight: 0.9,
          valid_from: new Date(baseMs + 1 * 3_600_000).toISOString(),
        },
        {
          link_type: mainGeoEdgeType,
          src: { type_name: mainGeoNodeType, node_key: geoPoints[1].key },
          dst: { type_name: mainGeoNodeType, node_key: geoPoints[2].key },
          weight: 0.9,
          valid_from: new Date(baseMs + 2 * 3_600_000).toISOString(),
        },
        {
          link_type: mainGeoEdgeType,
          src: { type_name: mainGeoNodeType, node_key: geoPoints[2].key },
          dst: { type_name: mainGeoNodeType, node_key: geoPoints[0].key },
          weight: 0.9,
          valid_from: new Date(baseMs + 3 * 3_600_000).toISOString(),
        },
        // Directed temporal triangle 2 + cross-community bridge
        {
          link_type: mainGeoEdgeType,
          src: { type_name: mainGeoNodeType, node_key: geoPoints[3].key },
          dst: { type_name: mainGeoNodeType, node_key: geoPoints[4].key },
          weight: 0.9,
          valid_from: new Date(baseMs + 4 * 3_600_000).toISOString(),
        },
        {
          link_type: mainGeoEdgeType,
          src: { type_name: mainGeoNodeType, node_key: geoPoints[4].key },
          dst: { type_name: mainGeoNodeType, node_key: geoPoints[5].key },
          weight: 0.9,
          valid_from: new Date(baseMs + 5 * 3_600_000).toISOString(),
        },
        {
          link_type: mainGeoEdgeType,
          src: { type_name: mainGeoNodeType, node_key: geoPoints[5].key },
          dst: { type_name: mainGeoNodeType, node_key: geoPoints[3].key },
          weight: 0.9,
          valid_from: new Date(baseMs + 6 * 3_600_000).toISOString(),
        },
        {
          link_type: mainGeoEdgeType,
          src: { type_name: mainGeoNodeType, node_key: geoPoints[2].key },
          dst: { type_name: mainGeoNodeType, node_key: geoPoints[3].key },
          weight: 0.25,
          valid_from: new Date(baseMs + 7 * 3_600_000).toISOString(),
        },
      ],
    },
  });
  expect(bulkResp.ok(), await bulkResp.text()).toBe(true);

  // 3. AxSim isolated sandbox + 3 overlay nodes + 2 causal links + baseline scenario for Sobol sensitivity
  const sbResp = await request.post(`${CORE_BASE_URL}/api/axsim/sandboxes`, {
    headers: authJsonHeaders(),
    data: {
      name: `V7 全域科学推演沙盘 ${suffix}`,
      scope: {
        type_names: [`__v7_empty_${suffix}__`],
        max_nodes: 100,
      },
    },
  });
  expect(sbResp.ok(), await sbResp.text()).toBe(true);
  const sbBody = (await sbResp.json()) as { id: string };
  const sandboxId = sbBody.id;

  const essAKey = `ESS_A_${suffix}`;
  const essBKey = `ESS_B_${suffix}`;
  const feederBusKey = `FEEDER_BUS_${suffix}`;

  const essAResp = await request.post(
    `${CORE_BASE_URL}/api/axsim/sandboxes/${sandboxId}/nodes`,
    {
      headers: authJsonHeaders(),
      data: {
        type_name: "V7EssUnit",
        node_key: essAKey,
        title: "城北储能站A",
        metrics: { supply_mw: 100 },
      },
    }
  );
  expect(essAResp.ok(), await essAResp.text()).toBe(true);
  const essA = (await essAResp.json()) as { id: string };

  const essBResp = await request.post(
    `${CORE_BASE_URL}/api/axsim/sandboxes/${sandboxId}/nodes`,
    {
      headers: authJsonHeaders(),
      data: {
        type_name: "V7EssUnit",
        node_key: essBKey,
        title: "城东储能站B",
        metrics: { supply_mw: 100 },
      },
    }
  );
  expect(essBResp.ok(), await essBResp.text()).toBe(true);
  const essB = (await essBResp.json()) as { id: string };

  const busResp = await request.post(
    `${CORE_BASE_URL}/api/axsim/sandboxes/${sandboxId}/nodes`,
    {
      headers: authJsonHeaders(),
      data: {
        type_name: "V7FeederBus",
        node_key: feederBusKey,
        title: "城北重载馈线母线",
        metrics: { supply_mw: 70 },
      },
    }
  );
  expect(busResp.ok(), await busResp.text()).toBe(true);
  const busNode = (await busResp.json()) as { id: string };

  for (const srcId of [essA.id, essB.id]) {
    const linkResp = await request.post(
      `${CORE_BASE_URL}/api/axsim/sandboxes/${sandboxId}/links`,
      {
        headers: authJsonHeaders(),
        data: {
          link_type: "V7_GRID_SUPPLY",
          src_node_id: srcId,
          dst_node_id: busNode.id,
          weight: 0.5,
        },
      }
    );
    expect(linkResp.ok(), await linkResp.text()).toBe(true);
  }

  // Create baseline scenario with active interventions so Sobol sensitivity evaluates real causal propagation
  const scResp = await request.post(
    `${CORE_BASE_URL}/api/axsim/sandboxes/${sandboxId}/scenarios`,
    {
      headers: authJsonHeaders(),
      data: {
        name: `V7 基线扰动场景 ${suffix}`,
        description: "用于 Sobol 准蒙特卡洛全局敏感性对比",
        actions: [
          {
            target_node_id: essA.id,
            metric_key: "supply_mw",
            mode: "RATIO",
            value: 0.25,
          },
          {
            target_node_id: essB.id,
            metric_key: "supply_mw",
            mode: "RATIO",
            value: -0.15,
          },
        ],
        params: {
          mode: "STEADY",
        },
      },
    }
  );
  expect(scResp.ok(), await scResp.text()).toBe(true);

  // 4. Upload 60-day multi-entity CSV dataset for live LightGBM-Conformal + MinT forecast
  const { datasetId: forecastDatasetId, datasetName: forecastDatasetName } =
    await uploadCsvDatasetLive(
      request,
      `v7_fc_panel_${suffix}`,
      buildForecastPanelCsv(alnum)
    );

  // 5. Create temporary xBlueView Map Dashboard bound to our geo-located nodes for H3 rollup
  const mapDashboardSlug = `v7-geo-h3-${alnum}`;
  const dashResp = await request.post(
    `${CORE_BASE_URL}/api/xblueview/dashboards`,
    {
      headers: authJsonHeaders(),
      data: {
        name: `V7 空间热力验收看板 ${suffix}`,
        slug: mapDashboardSlug,
        description: "Phase 7 六边形空间热力汇总端到端验证看板",
      },
    }
  );
  expect(dashResp.ok(), await dashResp.text()).toBe(true);
  const dashBody = (await dashResp.json()) as { id: string };

  const widgetResp = await request.post(
    `${CORE_BASE_URL}/api/xblueview/dashboards/${encodeURIComponent(dashBody.id)}/widgets`,
    {
      headers: authJsonHeaders(),
      data: {
        widget_kind: "MAP",
        title: "上海区域调度热力图",
        position: { x: 0, y: 0, w: 12, h: 8 },
        data_source: {
          kind: "NODES_GEO",
          type_names: [mainGeoNodeType],
          color_metric: "dispatch_load",
        },
        encoding: {},
        options: {
          type_name: mainGeoNodeType,
          metric: "dispatch_load",
        },
      },
    }
  );
  expect(widgetResp.ok(), await widgetResp.text()).toBe(true);
  const widgetBody = (await widgetResp.json()) as { id: string };

  return {
    suffix,
    studioSubgraphSlug,
    studioPrimaryType,
    sandboxId,
    essAKey,
    essBKey,
    feederBusId: busNode.id,
    feederBusKey,
    mainGeoNodeType,
    mainGeoEdgeType,
    forecastDatasetId,
    forecastDatasetName,
    mapDashboardId: dashBody.id,
    mapDashboardSlug,
    mapWidgetId: widgetBody.id,
  };
}

async function cleanupV7JourneyFixtures(
  request: APIRequestContext,
  fixtures: V7JourneyFixtures | null
): Promise<void> {
  if (!fixtures) return;

  await request
    .delete(
      `${CORE_BASE_URL}/api/xblueview/dashboards/${encodeURIComponent(fixtures.mapDashboardId)}`,
      { headers: authReadHeaders() }
    )
    .catch(() => undefined);

  await request
    .delete(
      `${CORE_BASE_URL}/api/axsim/sandboxes/${encodeURIComponent(fixtures.sandboxId)}`,
      { headers: authReadHeaders() }
    )
    .catch(() => undefined);

  await request
    .delete(
      `${CORE_BASE_URL}/api/axhub/datasets/${encodeURIComponent(fixtures.forecastDatasetId)}`,
      { headers: authReadHeaders() }
    )
    .catch(() => undefined);

  await request
    .delete(
      `${CORE_BASE_URL}/api/xblue/subgraphs/${encodeURIComponent(fixtures.studioSubgraphSlug)}`,
      { headers: authReadHeaders() }
    )
    .catch(() => undefined);

  // Delete temporary main geo nodes before stripping schema types
  const nodesResp = await request
    .get(
      `${CORE_BASE_URL}/api/xblue/nodes?subgraph=main&type_name=${encodeURIComponent(fixtures.mainGeoNodeType)}&limit=500`,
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
        (nt) => nt.name !== fixtures.mainGeoNodeType
      );
      const validNames = new Set(
        keptNodes.map((nt) => String(nt.name ?? ""))
      );
      const keptEdges = cur.edge_types.filter(
        (et) =>
          et.name !== fixtures.mainGeoEdgeType &&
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
            change_summary: `v7 journey e2e cleanup (${fixtures.suffix})`,
            force: true,
            cascade: true,
          },
        })
        .catch(() => undefined);
    }
  }
}

test.describe.serial("Step 52 · Phase 7 Scientific Modeling & Prescriptive Closed-Loop Journey (Zero-Mock Live)", () => {
  let fixtures: V7JourneyFixtures | null = null;

  test.beforeAll(async ({ request }) => {
    test.setTimeout(120_000);
    fixtures = await seedV7JourneyFixtures(request);
  });

  test.afterAll(async ({ request }) => {
    await cleanupV7JourneyFixtures(request, fixtures);
    fixtures = null;
  });

  test("6-domain scientific closed loop: Studio (LinkML/Datalog/ER) -> AxSim (Sobol/CP-SAT/RCA/FMU) -> Graph (Leiden/Temporal) -> Forecast (LightGBM-Conformal/MinT) -> Map (H3) -> Parser (PyMuPDF)", async ({
    page,
  }) => {
    test.setTimeout(240_000);
    expect(fixtures).not.toBeNull();
    const fx = fixtures!;

    const guard = attachRuntimeHealthGuard(page);
    await page.addInitScript(
      ({ token }) => {
        sessionStorage.setItem("axpoint_pat_token", token);
        sessionStorage.removeItem("axpoint_logged_out");
        localStorage.setItem("axpoint_locale", "zh-CN");
      },
      { token: AUTH_TOKEN }
    );
    await page.setViewportSize({ width: 1440, height: 900 });

    // =========================================================================
    // Domain 1: xBlueStudio — LinkML Export + Rust Datalog Penetration + ER Drawer
    // =========================================================================
    await page.goto(
      `/studio?subgraph=${encodeURIComponent(fx.studioSubgraphSlug)}`
    );
    await expect(page.getByTestId("studio-open-standard-schema")).toBeVisible({
      timeout: 20_000,
    });

    await page.getByTestId("studio-open-standard-schema").click();
    await expect(
      page.getByTestId("studio-standard-schema-modal")
    ).toBeVisible();
    await page.getByTestId("studio-schema-export-btn").click();
    const linkmlOut = page.getByTestId("studio-schema-export-output");
    await expect(linkmlOut).toBeVisible({ timeout: 30_000 });
    await expect(linkmlOut).toContainText("classes:");
    await expect(linkmlOut).toContainText(fx.studioPrimaryType);
    await page.getByTestId("studio-standard-schema-close-btn").click();
    await expect(page.getByTestId("studio-standard-schema-modal")).toBeHidden();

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

    await page.getByTestId("studio-open-er").click();
    await expect(page.getByTestId("studio-er-drawer")).toBeVisible();
    await expect(page.getByTestId("studio-er-target-type")).toBeVisible();
    await expect(page.getByTestId("studio-er-mode-dedupe")).toBeVisible();
    await expect(page.getByTestId("studio-er-mode-link")).toBeVisible();
    await expect(page.getByTestId("studio-er-run")).toBeVisible();
    await page.getByTestId("studio-er-close-btn").click();
    await expect(page.getByTestId("studio-er-drawer")).toBeHidden();

    await assertTerminologyAndSelectPurity(page);

    // =========================================================================
    // Domain 2: AxSim — Sobol Sensitivity + CP-SAT Optimize + DoWhy RCA + FMU/Physics
    // =========================================================================
    await page.goto(`/sim?sandbox=${encodeURIComponent(fx.sandboxId)}`);
    await expect(page.getByTestId("axsim-workbench")).toBeVisible({
      timeout: 20_000,
    });
    await expect(page.getByTestId("sandbox-status-badge")).toBeVisible({
      timeout: 20_000,
    });

    // 2A. Sobol QMC vs Pseudo-Random Sensitivity Analysis
    await page.getByTestId("axsim-tab-sensitivity").click();
    await expect(page.getByTestId("axsim-sensitivity-panel")).toBeVisible();
    await chooseSelectOption(
      page,
      "axsim-sensitivity-node-select",
      fx.feederBusId
    );
    await page.getByTestId("axsim-sensitivity-metric-input").fill("supply_mw");
    await page.getByTestId("axsim-sensitivity-run").click();

    await expect(
      page.getByTestId("axsim-sensitivity-band-SOBOL_QMC")
    ).toBeVisible({ timeout: 45_000 });
    await expect(
      page.getByTestId("axsim-sensitivity-band-PSEUDO_RANDOM")
    ).toBeVisible({ timeout: 45_000 });
    await expect(page.getByTestId("axsim-sensitivity-qmc-bands")).toContainText(
      "P50"
    );
    await expect(
      page.getByTestId("axsim-sensitivity-tornado-chart")
    ).toBeVisible();

    // 2B. Prescriptive OR-Tools CP-SAT Optimization + Rust Forward-Kernel Verification
    await page.getByTestId("axsim-open-optimize").click();
    await expect(page.getByTestId("axsim-optimize-drawer")).toBeVisible();
    await chooseSelectOption(
      page,
      "axsim-optimize-solver-select",
      "ORTOOLS_CPSAT"
    );
    await chooseSelectOption(
      page,
      "axsim-optimize-objective-node",
      fx.feederBusId
    );
    await page
      .getByTestId("axsim-optimize-objective-metric")
      .fill("supply_mw");
    await page.getByTestId("axsim-optimize-run").click();

    await expect(page.getByTestId("axsim-optimize-result")).toBeVisible({
      timeout: 45_000,
    });
    await expect(page.getByTestId("axsim-optimize-status-badge")).toContainText(
      /最优|可行|Optimal|Feasible/
    );
    await expect(page.getByTestId("axsim-optimize-verify-badge")).toContainText(
      /前向复核通过|Forward Verified/
    );
    await expect(
      page.getByTestId("axsim-optimize-actions-table")
    ).toBeVisible();
    await page.getByTestId("axsim-optimize-close").click();
    await expect(page.getByTestId("axsim-optimize-drawer")).toBeHidden();

    // 2C. Counterfactual DoWhy-GCM RCA + Influence Diagram MEU
    await page.getByTestId("axsim-open-rca").click();
    const rcaDrawer = page.getByTestId("axsim-causal-rca-drawer");
    await expect(rcaDrawer).toBeVisible();
    const snapshots = buildRcaSnapshots(
      fx.essAKey,
      fx.essBKey,
      fx.feederBusKey
    );
    await page.getByTestId("axsim-causal-rca-target").fill(fx.feederBusKey);
    await page
      .getByTestId("axsim-causal-rca-baseline")
      .fill(JSON.stringify(snapshots.baseline));
    await page
      .getByTestId("axsim-causal-rca-anomaly")
      .fill(JSON.stringify(snapshots.anomaly));
    await page.getByTestId("axsim-causal-rca-run").click();

    await expect(
      rcaDrawer.getByTestId("axsim-causal-rca-waterfall").locator("canvas")
    ).toBeVisible({ timeout: 45_000 });
    await expect(rcaDrawer.locator("table tbody")).toContainText(fx.essAKey);

    await page.getByTestId("axsim-influence-tab").click();
    await page.getByTestId("axsim-influence-run").click();
    await expect(page.getByTestId("axsim-influence-result")).toBeVisible({
      timeout: 30_000,
    });
    await expect(page.getByTestId("axsim-influence-meu-value")).toBeVisible();
    await page.getByTestId("axsim-causal-rca-close").click();
    await expect(rcaDrawer).toBeHidden();

    // 2D. FMU & Industry Physics tab (allows expected 403 PACK_DISABLED or live physics output)
    await page.getByTestId("axsim-tab-fmu").click();
    await expect(page.getByTestId("axsim-fmu-panel")).toBeVisible();
    await page.getByTestId("axsim-physics-run").click();
    await expect(
      page
        .getByTestId("axsim-physics-pack-disabled")
        .or(page.getByTestId("axsim-physics-result"))
    ).toBeVisible({ timeout: 30_000 });

    await assertTerminologyAndSelectPurity(page);

    // =========================================================================
    // Domain 3: xBlueGraph — Leiden Multiplex (SIDECAR_SCIENCE) + TemporalWindowSlider
    // =========================================================================
    await page.goto("/graph");
    await expect(page.getByTestId("temporal-window-slider")).toBeVisible({
      timeout: 20_000,
    });

    await page.getByTestId("side-tab-algo").click();
    await expect(page.getByTestId("algo-panel")).toBeVisible();
    await chooseSelectOption(page, "algo-select", "LEIDEN_MULTIPLEX");
    await page.getByTestId("algo-run-btn").click();
    await expect(page.getByTestId("algo-results")).toBeVisible({
      timeout: 45_000,
    });
    await expect(page.getByTestId("graph-algo-backend-badge")).toContainText(
      /科学计算|Science Engine/
    );

    await page.getByTestId("temporal-window-apply").click();
    const motifSummary = page.getByTestId("temporal-motif-summary");
    await expect(motifSummary).toContainText(/模式计数|Motifs/, {
      timeout: 45_000,
    });
    await expect(motifSummary).toContainText(/科学计算|Science Engine/);

    await assertTerminologyAndSelectPurity(page);

    // =========================================================================
    // Domain 4: AnalyticsStudio — LightGBM Conformal + MinT Shrink Reconciliation
    // =========================================================================
    await page.goto("/analytics?tab=forecast");
    await expect(page.getByTestId("forecast-panel")).toBeVisible({
      timeout: 20_000,
    });

    await expect(
      page.locator('button[data-testid="forecast-dataset-select"]')
    ).toBeVisible({ timeout: 20_000 });
    await chooseSelectOption(
      page,
      "forecast-dataset-select",
      fx.forecastDatasetName
    );
    await chooseSelectOption(
      page,
      "forecast-model-select",
      "LIGHTGBM_CONFORMAL"
    );
    await chooseSelectOption(
      page,
      "forecast-reconciliation-select",
      "MINT_SHRINK"
    );
    await page.getByTestId("forecast-horizon-input").fill("5");
    await page.getByTestId("forecast-embargo-input").fill("5");

    // Add 2-tier hierarchy edges: TOTAL -> REGION_NORTH, TOTAL -> REGION_SOUTH
    await page.getByTestId("forecast-add-hierarchy-edge").click();
    await page.getByTestId("forecast-add-hierarchy-edge").click();
    const childInputs = page
      .getByTestId("forecast-panel")
      .locator('input[placeholder="REGION_EAST"]');
    await expect(childInputs).toHaveCount(2);
    await childInputs.nth(0).fill("REGION_NORTH");
    await childInputs.nth(1).fill("REGION_SOUTH");

    await page.getByTestId("forecast-run-btn").click();
    await expect(page.getByTestId("forecast-reconciliation-bar")).toBeVisible({
      timeout: 60_000,
    });
    await expect(
      page.getByTestId("forecast-reconciliation-status")
    ).toContainText(/通过|Pass/i);
    await expect(
      page.getByTestId("chart-conformal-coverage-badge")
    ).toBeVisible({ timeout: 20_000 });

    await assertTerminologyAndSelectPurity(page);

    // =========================================================================
    // Domain 5: xBlueView MapWidget — H3 Hexagonal Spatial Rollup Heatmap
    // =========================================================================
    await page.goto(`/view/${encodeURIComponent(fx.mapDashboardSlug)}`);
    await expect(
      page.getByTestId(`widget-map-${fx.mapWidgetId}`)
    ).toBeVisible({ timeout: 20_000 });

    const h3Toggle = page.getByTestId("map-h3-heatmap-toggle");
    await expect(h3Toggle).toBeVisible();
    await h3Toggle.click();

    const h3Summary = page.getByTestId("map-h3-summary");
    await expect(h3Summary).toBeVisible({ timeout: 20_000 });
    await expect(h3Summary).toContainText(/节点\s*[1-9]|Nodes\s*[1-9]/);
    await expect(h3Summary).toContainText(/分桶\s*[1-9]|Cells\s*[1-9]/);

    await chooseSelectOption(page, "map-h3-resolution-select", "6");
    await expect(h3Summary).toContainText("Res 6", { timeout: 20_000 });

    await assertTerminologyAndSelectPurity(page);

    // =========================================================================
    // Domain 6: AxHub & Knowledge — PYMUPDF High-Fidelity Parse Preview
    // =========================================================================
    const samplePdfBytes = buildMinimalValidPdfBytes(
      "AxPoint Phase 7 Scientific Report",
      [
        "Revenue 2025Q4: 1284.50M CNY (+18.6%)",
        "Grid Peak Load: 412.80 MW | Reserve Margin: 14.2%",
        "Conformal Coverage Target: 90.0% | Max Reconciliation Error < 1e-6",
      ]
    );

    await page.goto("/hub?tab=uploads");
    await expect(page.getByTestId("axhub-parser-engine-select")).toBeVisible({
      timeout: 20_000,
    });
    await chooseSelectOption(page, "axhub-parser-engine-select", "PYMUPDF");
    await page.getByTestId("upload-preview-file-input").setInputFiles({
      name: `v7-preview-${fx.suffix}.pdf`,
      mimeType: "application/pdf",
      buffer: samplePdfBytes,
    });
    await expect(page.getByTestId("upload-preview-result")).toBeVisible({
      timeout: 30_000,
    });
    await expect(page.getByTestId("axhub-parser-engine-badge")).toContainText(
      /高速文本|Fast Text|pymupdf/i
    );

    await page.goto("/knowledge");
    await expect(
      page.getByTestId("knowledge-parser-engine-select")
    ).toBeVisible({ timeout: 20_000 });
    await chooseSelectOption(page, "knowledge-parser-engine-select", "PYMUPDF");
    await page.getByTestId("knowledge-parser-file-input").setInputFiles({
      name: `v7-knowledge-${fx.suffix}.pdf`,
      mimeType: "application/pdf",
      buffer: samplePdfBytes,
    });
    await page.getByTestId("knowledge-parser-preview-btn").click();
    await expect(page.getByTestId("knowledge-markdown-preview")).toBeVisible({
      timeout: 30_000,
    });
    await expect(page.getByTestId("axhub-parser-engine-badge")).toContainText(
      /高速文本|Fast Text|pymupdf/i
    );

    await assertTerminologyAndSelectPurity(page);
    guard.assertClean();
  });
});

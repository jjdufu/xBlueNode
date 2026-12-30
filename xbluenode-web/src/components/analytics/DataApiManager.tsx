import { useCallback, useEffect, useState } from "react";
import {
  Check,
  Code2,
  Copy,
  Download,
  Globe,
  Play,
  Plus,
  RefreshCw,
  Trash2,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { copyTextToClipboard } from "@/lib/utils";
import {
  analyticsApi,
  type DataApiCallLog,
  type DataApiEndpoint,
  type DataApiInvokeJsonResponse,
  type QueryParamSpec,
} from "@/lib/api/analytics";
import type { DataType } from "@/lib/api/enums";
import { usePrincipal } from "@/lib/permissions";
import { ResultGrid } from "@/components/analytics/ResultGrid";
import {
  Badge,
  Button,
  Card,
  Input,
  Select,
  Textarea,
} from "@/components/ui/primitives";

export interface DataApiManagerProps {
  seedSql?: string | null;
  onClearSeedSql?: () => void;
}

interface EditableParam {
  name: string;
  data_type: DataType;
  defaultValue: string;
}

function parseParamValue(raw: string, dt: DataType): unknown {
  const trimmed = raw.trim();
  if (trimmed === "") return undefined;
  if (dt === "INT64") {
    const n = Number.parseInt(trimmed, 10);
    return Number.isNaN(n) ? trimmed : n;
  }
  if (dt === "FLOAT64" || dt === "DECIMAL") {
    const n = Number.parseFloat(trimmed);
    return Number.isNaN(n) ? trimmed : n;
  }
  if (dt === "BOOLEAN") {
    return trimmed.toLowerCase() === "true" || trimmed === "1";
  }
  return raw;
}

function detectPlaceholders(sql: string): string[] {
  const found = new Set<string>();
  const re = /(?<!:):([a-zA-Z_][a-zA-Z0-9_]*)/g;
  let m: RegExpExecArray | null = re.exec(sql);
  while (m !== null) {
    if (m[1]) found.add(m[1]);
    m = re.exec(sql);
  }
  return Array.from(found);
}

export function DataApiManager({ seedSql, onClearSeedSql }: DataApiManagerProps) {
  const { tx, fmtNum } = useI18n();
  const { canAny, me } = usePrincipal();
  const canManage = canAny(["DATA_SYNC", "DATA_ADMIN"]);
  const tenantId = me?.tenant_id ?? "default";

  const [apis, setApis] = useState<DataApiEndpoint[]>([]);
  const [loading, setLoading] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  // Create form state
  const [slug, setSlug] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [sqlTemplate, setSqlTemplate] = useState("");
  const [rateLimitRpm, setRateLimitRpm] = useState("120");
  const [maxRows, setMaxRows] = useState("1000");
  const [params, setParams] = useState<EditableParam[]>([]);
  const [submitting, setSubmitting] = useState(false);

  // Test console state
  const [testParams, setTestParams] = useState<Record<string, string>>({});
  const [testRunning, setTestRunning] = useState(false);
  const [testResult, setTestResult] = useState<DataApiInvokeJsonResponse | null>(null);
  const [testError, setTestError] = useState<string | null>(null);
  const [callLogs, setCallLogs] = useState<DataApiCallLog[]>([]);
  const [downloadingFmt, setDownloadingFmt] = useState<"csv" | "geojson" | null>(null);

  const loadApis = useCallback(async () => {
    setLoading(true);
    try {
      const list = await analyticsApi.listDataApis();
      const safe = Array.isArray(list) ? list : [];
      setApis(safe);
      setSelectedId((prev) => {
        if (prev && safe.some((item) => item.id === prev)) return prev;
        return safe[0]?.id ?? null;
      });
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadApis();
  }, [loadApis]);

  useEffect(() => {
    if (seedSql && seedSql.trim().length > 0) {
      setCreating(true);
      setSqlTemplate(seedSql.trim());
      const detected = detectPlaceholders(seedSql);
      setParams(
        detected.map((p) => ({
          name: p,
          data_type: "STRING",
          defaultValue: "",
        }))
      );
      onClearSeedSql?.();
    }
  }, [seedSql, onClearSeedSql]);

  const selectedApi = apis.find((a) => a.id === selectedId) ?? null;

  useEffect(() => {
    if (!selectedApi) {
      setTestParams({});
      setTestResult(null);
      setCallLogs([]);
      return;
    }
    const initVals: Record<string, string> = {};
    for (const p of selectedApi.params_schema) {
      initVals[p.name] =
        p.default !== undefined && p.default !== null ? String(p.default) : "";
    }
    setTestParams(initVals);
    setTestResult(null);
    setTestError(null);
    void analyticsApi
      .listDataApiCalls(selectedApi.id, 20)
      .then((logs) => setCallLogs(Array.isArray(logs) ? logs : []))
      .catch(() => setCallLogs([]));
  }, [selectedApi?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const handleSyncPlaceholders = () => {
    const names = detectPlaceholders(sqlTemplate);
    setParams((prev) => {
      const prevMap = new Map(prev.map((p) => [p.name, p]));
      return names.map(
        (n) => prevMap.get(n) ?? { name: n, data_type: "STRING", defaultValue: "" }
      );
    });
  };

  const handleCreateApi = async () => {
    if (!slug.trim() || !name.trim() || !sqlTemplate.trim()) return;
    setSubmitting(true);
    setErrorMsg(null);
    try {
      const schema: QueryParamSpec[] = params
        .filter((p) => p.name.trim().length > 0)
        .map((p) => {
          const parsedDef = parseParamValue(p.defaultValue, p.data_type);
          return {
            name: p.name.trim(),
            data_type: p.data_type,
            ...(parsedDef !== undefined ? { default: parsedDef } : {}),
          };
        });
      const created = await analyticsApi.createDataApi({
        slug: slug.trim(),
        name: name.trim(),
        description: description.trim(),
        sql_template: sqlTemplate.trim(),
        params_schema: schema,
        rate_limit_rpm: Number.parseInt(rateLimitRpm, 10) || 120,
        max_rows: Number.parseInt(maxRows, 10) || 1000,
        enabled: true,
      });
      setCreating(false);
      setSlug("");
      setName("");
      setDescription("");
      setSqlTemplate("");
      setParams([]);
      await loadApis();
      setSelectedId(created.id);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const handleToggleEnabled = async (api: DataApiEndpoint) => {
    try {
      await analyticsApi.updateDataApi(api.id, { enabled: !api.enabled });
      await loadApis();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteApi = async (api: DataApiEndpoint) => {
    try {
      await analyticsApi.deleteDataApi(api.id);
      await loadApis();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const buildBoundTestParams = (api: DataApiEndpoint): Record<string, unknown> => {
    const bound: Record<string, unknown> = {};
    for (const spec of api.params_schema) {
      const raw = testParams[spec.name] ?? "";
      const val = parseParamValue(raw, spec.data_type);
      if (val !== undefined) {
        bound[spec.name] = val;
      }
    }
    return bound;
  };

  const handleRunTest = async () => {
    if (!selectedApi) return;
    setTestRunning(true);
    setTestError(null);
    try {
      const res = await analyticsApi.testDataApiJson(
        selectedApi.id,
        buildBoundTestParams(selectedApi)
      );
      setTestResult(res);
      await loadApis();
      const logs = await analyticsApi.listDataApiCalls(selectedApi.id, 20);
      setCallLogs(Array.isArray(logs) ? logs : []);
    } catch (err) {
      setTestError(err instanceof Error ? err.message : String(err));
    } finally {
      setTestRunning(false);
    }
  };

  const handleDownloadExport = async (format: "csv" | "geojson") => {
    if (!selectedApi) return;
    setDownloadingFmt(format);
    setTestError(null);
    try {
      const blob = await analyticsApi.downloadDataApiExport(
        selectedApi.id,
        format,
        buildBoundTestParams(selectedApi)
      );
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `${selectedApi.slug}.${format}`;
      a.click();
      URL.revokeObjectURL(url);
      await loadApis();
    } catch (err) {
      setTestError(err instanceof Error ? err.message : String(err));
    } finally {
      setDownloadingFmt(null);
    }
  };

  const handleCopy = (key: string, text: string) => {
    void copyTextToClipboard(text);
    setCopiedKey(key);
    window.setTimeout(() => setCopiedKey(null), 1600);
  };

  const origin =
    typeof window !== "undefined" ? window.location.origin : "http://127.0.0.1:9995";

  return (
    <div className="space-y-3" data-testid="data-api-manager">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h2 className="text-sm font-semibold flex items-center gap-1.5">
            <Globe className="h-4 w-4 text-xblue" />
            {tx("数据 API 发布与交付中心（Data-as-a-Service）", "Data API Publishing")}
          </h2>
          <p className="text-[11px] text-muted-foreground">
            {tx(
              "将任意参数化 SQL 一键发布为带鉴权、限流、计量与 JSON / CSV / GeoJSON 多格式输出的标准 REST API。",
              "Publish parameterized SQL directly as authenticated, rate-limited REST APIs with JSON / CSV / GeoJSON output."
            )}
          </p>
        </div>
        <div className="flex items-center gap-2">
          <Button
            type="button"
            variant="ghost"
            onClick={() => void loadApis()}
            disabled={loading}
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
            {tx("刷新", "Refresh")}
          </Button>
          {canManage && (
            <Button
              type="button"
              variant="primary"
              onClick={() => setCreating((v) => !v)}
              data-testid="data-api-new-btn"
            >
              <Plus className="h-3.5 w-3.5" />
              {creating ? tx("取消新建", "Cancel") : tx("发布新 Data API", "New Data API")}
            </Button>
          )}
        </div>
      </div>

      {errorMsg && (
        <Card className="border-red-500/30 bg-red-500/5 p-3 text-xs text-red-600 dark:text-red-400">
          {errorMsg}
        </Card>
      )}

      {creating && (
        <Card className="p-4 space-y-3 border-xblue/40" data-testid="data-api-create-card">
          <div className="grid grid-cols-1 gap-3 md:grid-cols-12 text-xs">
            <div className="md:col-span-3 space-y-1">
              <label className="font-medium text-muted-foreground">
                {tx("接口标识 (slug)", "API Slug")}
              </label>
              <Input
                value={slug}
                onChange={(e) => setSlug(e.target.value)}
                placeholder="vehicle-risk-check"
                className="h-8 font-mono-tech text-xs"
              />
            </div>
            <div className="md:col-span-4 space-y-1">
              <label className="font-medium text-muted-foreground">
                {tx("接口名称", "Display Name")}
              </label>
              <Input
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={tx("单车风险核验接口", "Vehicle Risk Verification API")}
                className="h-8 text-xs"
              />
            </div>
            <div className="md:col-span-2 space-y-1">
              <label className="font-medium text-muted-foreground">RPM 限流</label>
              <Input
                value={rateLimitRpm}
                onChange={(e) => setRateLimitRpm(e.target.value)}
                className="h-8 font-mono-tech text-xs"
              />
            </div>
            <div className="md:col-span-3 space-y-1">
              <label className="font-medium text-muted-foreground">
                {tx("单次最大行数", "Max Rows")}
              </label>
              <Input
                value={maxRows}
                onChange={(e) => setMaxRows(e.target.value)}
                className="h-8 font-mono-tech text-xs"
              />
            </div>
          </div>

          <div className="space-y-1 text-xs">
            <label className="font-medium text-muted-foreground">
              {tx("业务说明", "Description")}
            </label>
            <Input
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder={tx(
                "输入车牌号返回风险评分、疑似屏蔽作弊信号、跨省轨迹摘要",
                "Input vehicle plate number to query risk score and telemetry summary"
              )}
              className="h-8 text-xs"
            />
          </div>

          <div className="space-y-1.5 text-xs">
            <div className="flex items-center justify-between">
              <label className="font-medium text-muted-foreground">
                {tx("参数化 SQL 模板（使用 :param 占位符）", "Parameterized SQL (:param)")}
              </label>
              <Button type="button" variant="ghost" onClick={handleSyncPlaceholders}>
                <Code2 className="h-3.5 w-3.5" />
                {tx("自动识别参数", "Detect Params")}
              </Button>
            </div>
            <Textarea
              rows={5}
              value={sqlTemplate}
              onChange={(e) => setSqlTemplate(e.target.value)}
              placeholder="SELECT * FROM cq_dws_vehicle_profile WHERE vno = :vno"
              className="font-mono-tech text-xs"
            />
          </div>

          {params.length > 0 && (
            <div className="space-y-1.5 text-xs">
              <div className="font-medium text-muted-foreground">
                {tx("入参定义（留空默认值表示必填）", "Parameters (blank default = required)")}
              </div>
              <div className="space-y-1.5">
                {params.map((p, idx) => (
                  <div key={p.name} className="grid grid-cols-12 gap-2 items-center">
                    <Input
                      value={p.name}
                      onChange={(e) =>
                        setParams((prev) =>
                          prev.map((item, i) =>
                            i === idx ? { ...item, name: e.target.value } : item
                          )
                        )
                      }
                      className="col-span-4 h-7 font-mono-tech text-xs"
                    />
                    <Select
                      value={p.data_type}
                      onChange={(e) =>
                        setParams((prev) =>
                          prev.map((item, i) =>
                            i === idx
                              ? { ...item, data_type: e.target.value as DataType }
                              : item
                          )
                        )
                      }
                      className="col-span-3 h-7 w-full text-xs"
                    >
                      <option value="STRING">STRING</option>
                      <option value="INT64">INT64</option>
                      <option value="FLOAT64">FLOAT64</option>
                      <option value="BOOLEAN">BOOLEAN</option>
                    </Select>
                    <Input
                      value={p.defaultValue}
                      onChange={(e) =>
                        setParams((prev) =>
                          prev.map((item, i) =>
                            i === idx ? { ...item, defaultValue: e.target.value } : item
                          )
                        )
                      }
                      placeholder={tx("默认值（空=必填）", "Default (empty=required)")}
                      className="col-span-5 h-7 font-mono-tech text-xs"
                    />
                  </div>
                ))}
              </div>
            </div>
          )}

          <div className="flex justify-end gap-2">
            <Button type="button" variant="ghost" onClick={() => setCreating(false)}>
              {tx("取消", "Cancel")}
            </Button>
            <Button
              type="button"
              variant="primary"
              disabled={submitting || !slug.trim() || !name.trim() || !sqlTemplate.trim()}
              onClick={() => void handleCreateApi()}
            >
              {submitting ? tx("校验并发布中…", "Publishing…") : tx("校验并发布上线", "Validate & Publish")}
            </Button>
          </div>
        </Card>
      )}

      <div className="grid grid-cols-1 gap-3 lg:grid-cols-12">
        {/* Left: API list */}
        <Card className="lg:col-span-4 p-3 space-y-2">
          <div className="text-xs font-semibold text-muted-foreground">
            {tx("已发布数据接口", "Published Data APIs")} ({apis.length})
          </div>
          {apis.length === 0 ? (
            <div className="rounded border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
              {tx(
                "暂无已发布 Data API，点击右上角「发布新 Data API」即可把任意 SQL 变成对外接口。",
                "No Data APIs published yet."
              )}
            </div>
          ) : (
            <div className="space-y-1.5">
              {apis.map((api) => {
                const active = api.id === selectedId;
                return (
                  <button
                    key={api.id}
                    type="button"
                    onClick={() => setSelectedId(api.id)}
                    className={`w-full rounded border p-2.5 text-left transition ${
                      active
                        ? "border-xblue bg-xblue-soft/60"
                        : "border-border bg-background hover:border-foreground/30"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold truncate">{api.name}</span>
                      <Badge variant={api.enabled ? "success" : "outline"}>
                        {api.enabled ? tx("已上线", "LIVE") : tx("已停用", "OFF")}
                      </Badge>
                    </div>
                    <div className="mt-1 font-mono-tech text-[11px] text-muted-foreground truncate">
                      /api/data-api/{tenantId}/{api.slug}
                    </div>
                    <div className="mt-1.5 flex items-center justify-between text-[11px] text-muted-foreground">
                      <span>
                        {tx("调用", "Calls")}: {fmtNum(api.call_count, 0)}
                      </span>
                      <span>
                        {api.params_schema.length} {tx("参数", "params")} · {api.rate_limit_rpm} RPM
                      </span>
                    </div>
                  </button>
                );
              })}
            </div>
          )}
        </Card>

        {/* Right: Inspector + live tester + export + call logs */}
        <div className="lg:col-span-8 space-y-3">
          {!selectedApi ? (
            <Card className="p-6 text-center text-xs text-muted-foreground">
              {tx("从左侧选择一个 Data API 查看文档、在线调试或导出 CSV / GeoJSON。", "Select a Data API to inspect and test.")}
            </Card>
          ) : (
            <>
              <Card className="p-4 space-y-3">
                <div className="flex items-start justify-between gap-3 border-b border-border pb-2.5">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="text-sm font-semibold">{selectedApi.name}</h3>
                      <Badge variant="outline" className="font-mono-tech">
                        {selectedApi.slug}
                      </Badge>
                    </div>
                    {selectedApi.description && (
                      <p className="mt-1 text-xs text-muted-foreground break-words">
                        {selectedApi.description}
                      </p>
                    )}
                  </div>
                  {canManage && (
                    <div className="flex items-center gap-1.5 shrink-0">
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => void handleToggleEnabled(selectedApi)}
                      >
                        {selectedApi.enabled ? tx("停用", "Disable") : tx("启用", "Enable")}
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        aria-label={tx("删除接口", "Delete API")}
                        onClick={() => void handleDeleteApi(selectedApi)}
                      >
                        <Trash2 className="h-3.5 w-3.5 text-red-500" />
                      </Button>
                    </div>
                  )}
                </div>

                {/* Endpoint URL & curl copy */}
                {(() => {
                  const endpointUrl = `${origin}/api/data-api/${tenantId}/${selectedApi.slug}`;
                  const openapiUrl = `${endpointUrl}/openapi`;
                  const sampleBody = JSON.stringify(buildBoundTestParams(selectedApi));
                  const curlCmd = `curl -s -X POST "${endpointUrl}" -H "X-API-Key: <YOUR_PAT>" -H "Content-Type: application/json" -d '${sampleBody}'`;
                  return (
                    <div className="space-y-2 text-xs">
                      <div className="flex flex-wrap items-center justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5 font-mono-tech text-[11px]">
                        <div className="flex items-center gap-2 min-w-0 flex-1">
                          <Badge variant="outline" className="shrink-0">GET / POST</Badge>
                          <span className="break-all text-foreground/90">{endpointUrl}</span>
                        </div>
                        <div className="flex items-center gap-1 shrink-0">
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            onClick={() => handleCopy("url", endpointUrl)}
                          >
                            {copiedKey === "url" ? (
                              <Check className="h-3 w-3 text-emerald-500" />
                            ) : (
                              <Copy className="h-3 w-3" />
                            )}
                            URL
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            onClick={() => handleCopy("curl", curlCmd)}
                          >
                            {copiedKey === "curl" ? (
                              <Check className="h-3 w-3 text-emerald-500" />
                            ) : (
                              <Copy className="h-3 w-3" />
                            )}
                            curl
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            onClick={() => handleCopy("openapi", openapiUrl)}
                          >
                            {copiedKey === "openapi" ? (
                              <Check className="h-3 w-3 text-emerald-500" />
                            ) : (
                              <Copy className="h-3 w-3" />
                            )}
                            OpenAPI
                          </Button>
                        </div>
                      </div>
                      <pre className="max-h-56 overflow-auto rounded bg-muted/40 p-2.5 font-mono-tech text-[11px] leading-relaxed text-muted-foreground whitespace-pre-wrap break-words">
                        {selectedApi.sql_template}
                      </pre>
                    </div>
                  );
                })()}

                {/* Interactive parameter runner + export */}
                <div className="space-y-2 pt-1">
                  <div className="text-xs font-medium text-muted-foreground">
                    {tx("在线参数调试与数据包下载", "Live Console & Export")}
                  </div>
                  {selectedApi.params_schema.length > 0 && (
                    <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
                      {selectedApi.params_schema.map((p) => (
                        <div key={p.name} className="space-y-0.5 text-xs">
                          <label className="font-mono-tech text-[11px] text-muted-foreground">
                            :{p.name}{" "}
                            <span className="opacity-70">
                              ({p.data_type}
                              {p.default === undefined ? ", *" : ""})
                            </span>
                          </label>
                          <Input
                            value={testParams[p.name] ?? ""}
                            onChange={(e) =>
                              setTestParams((prev) => ({
                                ...prev,
                                [p.name]: e.target.value,
                              }))
                            }
                            className="h-7 font-mono-tech text-xs"
                          />
                        </div>
                      ))}
                    </div>
                  )}

                  <div className="flex flex-wrap items-center gap-2 pt-1">
                    <Button
                      type="button"
                      variant="primary"
                      disabled={testRunning}
                      onClick={() => void handleRunTest()}
                      data-testid="data-api-run-btn"
                    >
                      <Play className="h-3.5 w-3.5" />
                      {testRunning ? tx("查询中…", "Running…") : tx("执行 JSON 查询", "Run JSON")}
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      disabled={downloadingFmt !== null}
                      onClick={() => void handleDownloadExport("csv")}
                    >
                      <Download className="h-3.5 w-3.5" />
                      {downloadingFmt === "csv" ? "CSV…" : tx("下载 CSV (Excel)", "Download CSV")}
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      disabled={downloadingFmt !== null}
                      onClick={() => void handleDownloadExport("geojson")}
                    >
                      <Download className="h-3.5 w-3.5" />
                      {downloadingFmt === "geojson"
                        ? "GeoJSON…"
                        : tx("下载 GeoJSON (GIS)", "Download GeoJSON")}
                    </Button>
                  </div>

                  {testError && (
                    <div className="rounded border border-red-500/30 bg-red-500/5 p-2 text-xs text-red-600 dark:text-red-400">
                      {testError}
                    </div>
                  )}
                </div>
              </Card>

              {testResult && (
                <Card className="p-3">
                  <ResultGrid
                    columns={testResult.columns}
                    rows={testResult.rows}
                    rowCount={testResult.row_count}
                    truncated={testResult.truncated}
                    durationMs={testResult.duration_ms}
                    sql={selectedApi.sql_template}
                  />
                </Card>
              )}

              {callLogs.length > 0 && (
                <Card className="p-3 space-y-2">
                  <div className="text-xs font-semibold text-muted-foreground">
                    {tx("最近调用计量日志", "Recent Metered Calls")} ({callLogs.length})
                  </div>
                  <div className="max-h-40 overflow-auto">
                    <table className="w-full table-fixed text-left text-[11px] font-mono-tech tabular-nums">
                      <thead className="border-b border-border text-muted-foreground">
                        <tr>
                          <th className="py-1.5 pr-3 w-24 whitespace-nowrap">Time</th>
                          <th className="py-1.5 pr-3 w-20 whitespace-nowrap">Format</th>
                          <th className="py-1.5 pr-3 w-14 whitespace-nowrap">HTTP</th>
                          <th className="py-1.5 pr-3 w-16 whitespace-nowrap">Rows</th>
                          <th className="py-1.5 pr-3 w-20 whitespace-nowrap">Latency</th>
                          <th className="py-1.5 whitespace-nowrap">Params</th>
                        </tr>
                      </thead>
                      <tbody>
                        {callLogs.map((log) => (
                          <tr key={log.id} className="border-b border-border/40">
                            <td className="py-1 pr-2 whitespace-nowrap">
                              {new Date(log.created_at).toLocaleTimeString()}
                            </td>
                            <td className="py-1 pr-2 uppercase">{log.format}</td>
                            <td className="py-1 pr-2">{log.status_code}</td>
                            <td className="py-1 pr-2">{log.row_count}</td>
                            <td className="py-1 pr-2">{log.duration_ms} ms</td>
                            <td className="py-1 truncate max-w-xs">
                              {JSON.stringify(log.params_json)}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </Card>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}

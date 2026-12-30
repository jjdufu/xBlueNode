import { useEffect, useState } from "react";
import {
  CheckCircle2,
  Download,
  FileArchive,
  Loader2,
  Upload,
} from "lucide-react";
import {
  exportAppPackArchive,
  importAppPackArchive,
  type PackImportResponse,
} from "@/lib/api/axops";
import { xblueApi, type SubgraphInfo } from "@/lib/api/xblue";
import {
  Badge,
  Button,
  Card,
  Input,
  Modal,
  NumberInput,
  SegmentedControl,
  Select,
  Switch,
  Textarea,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";

export type PackModalMode = "export" | "import";

export interface PackExportModalProps {
  readonly open: boolean;
  readonly initialMode?: PackModalMode;
  readonly onClose: () => void;
  readonly onImported?: (res: PackImportResponse) => void;
}

function arrayBufferToBase64(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf);
  const chunkSize = 0x8000;
  const chunks: string[] = [];
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, i + chunkSize);
    chunks.push(String.fromCharCode(...slice));
  }
  return btoa(chunks.join(""));
}

function triggerZipDownload(blob: Blob, filename: string): void {
  if (typeof document === "undefined") return;
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.rel = "noopener";
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function PackExportModal({
  open,
  initialMode = "export",
  onClose,
  onImported,
}: PackExportModalProps) {
  const { tx, fmtNum } = useI18n();

  const [mode, setMode] = useState<PackModalMode>(initialMode);
  const [subgraphs, setSubgraphs] = useState<SubgraphInfo[]>([]);

  // Export state
  const [subgraphSlug, setSubgraphSlug] = useState("main");
  const [includeSampleRows, setIncludeSampleRows] = useState(true);
  const [maxSampleRows, setMaxSampleRows] = useState<number>(200);
  const [exporting, setExporting] = useState(false);
  const [exportedBytes, setExportedBytes] = useState<number | null>(null);

  // Import state
  const [archiveBase64, setArchiveBase64] = useState("");
  const [selectedFileName, setSelectedFileName] = useState("");
  const [targetSubgraphSlug, setTargetSubgraphSlug] = useState("imported_pack");
  const [importingMode, setImportingMode] = useState<"dryrun" | "install" | null>(
    null
  );
  const [importResult, setImportResult] = useState<PackImportResponse | null>(
    null
  );

  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setMode(initialMode);
    setErrorMsg(null);
    setExportedBytes(null);
    setImportResult(null);
    let cancelled = false;
    void xblueApi
      .listSubgraphs()
      .then((list) => {
        if (!cancelled && Array.isArray(list)) {
          setSubgraphs(list);
        }
      })
      .catch(() => null);
    return () => {
      cancelled = true;
    };
  }, [initialMode, open]);

  const handleExport = async () => {
    const cleanSlug = subgraphSlug.trim();
    if (!cleanSlug || exporting) return;
    setExporting(true);
    setErrorMsg(null);
    setExportedBytes(null);
    try {
      const blob = await exportAppPackArchive({
        subgraph_slug: cleanSlug,
        include_sample_rows: includeSampleRows,
        max_sample_rows: maxSampleRows,
      });
      setExportedBytes(blob.size);
      triggerZipDownload(blob, `${cleanSlug}.axpack.zip`);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setExporting(false);
    }
  };

  const handleFileChange = async (file: File | null) => {
    if (!file) return;
    setErrorMsg(null);
    try {
      const buf = await file.arrayBuffer();
      setArchiveBase64(arrayBufferToBase64(buf));
      setSelectedFileName(file.name);
      const baseSlug = file.name
        .replace(/\.axpack\.zip$/i, "")
        .replace(/\.zip$/i, "")
        .toLowerCase()
        .replace(/[^a-z0-9_]/g, "_");
      if (baseSlug) {
        setTargetSubgraphSlug(baseSlug);
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleImport = async (dryRun: boolean) => {
    const cleanB64 = archiveBase64.trim();
    const cleanTarget = targetSubgraphSlug.trim();
    if (!cleanB64 || !cleanTarget || importingMode !== null) return;
    setImportingMode(dryRun ? "dryrun" : "install");
    setErrorMsg(null);
    try {
      const res = await importAppPackArchive(cleanB64, cleanTarget, dryRun);
      setImportResult(res);
      if (!dryRun) {
        onImported?.(res);
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setImportingMode(null);
    }
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      maxWidthClass="max-w-xl"
      testId="pack-export-modal"
      title={
        <>
          <FileArchive className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("应用包打包与离线导入", "App Pack Export & Import")}</span>
        </>
      }
      footer={
        <Button type="button" variant="outline" onClick={onClose}>
          {tx("关闭", "Close")}
        </Button>
      }
    >
      <div className="space-y-4 text-xs">
        <SegmentedControl<PackModalMode>
          value={mode}
          onChange={(next) => {
            setMode(next);
            setErrorMsg(null);
          }}
          items={[
            {
              key: "export",
              label: tx("打包导出", "Export Pack"),
              testId: "pack-modal-tab-export",
            },
            {
              key: "import",
              label: tx("离线导入", "Offline Import"),
              testId: "pack-modal-tab-import",
            },
          ]}
        />

        {errorMsg && (
          <div
            role="alert"
            className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-red-700 dark:text-red-300"
          >
            {errorMsg}
          </div>
        )}

        {mode === "export" ? (
          <div className="space-y-3" data-testid="pack-export-section">
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div className="space-y-1">
                <label className="text-muted-foreground">
                  {tx("选择业务子图", "Subgraph")}
                </label>
                <Select
                  value={subgraphSlug}
                  onChange={(e) => setSubgraphSlug(e.target.value)}
                  data-testid="pack-export-subgraph-select"
                  className="h-8 w-full text-xs"
                >
                  <option value="main">main</option>
                  {subgraphs
                    .filter((s) => s.slug !== "main")
                    .map((s) => (
                      <option key={s.id} value={s.slug}>
                        {s.slug} · {s.display_name}
                      </option>
                    ))}
                </Select>
              </div>

              <div className="space-y-1">
                <label className="text-muted-foreground">
                  {tx("子图标识", "Subgraph Slug")}
                </label>
                <Input
                  value={subgraphSlug}
                  onChange={(e) => setSubgraphSlug(e.target.value)}
                  data-testid="pack-export-subgraph-input"
                  className="h-8 text-xs font-mono-tech"
                />
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-border bg-muted/20 p-3">
              <div className="inline-flex items-center gap-2">
                <Switch
                  checked={includeSampleRows}
                  onCheckedChange={setIncludeSampleRows}
                  data-testid="pack-export-sample-switch"
                />
                <span>{tx("附带脱敏样本数据", "Include Sample Rows")}</span>
              </div>

              {includeSampleRows && (
                <div className="flex items-center gap-2">
                  <span className="text-muted-foreground">
                    {tx("样本上限", "Max Rows")}
                  </span>
                  <NumberInput
                    min={10}
                    max={5000}
                    step={50}
                    value={maxSampleRows}
                    onChange={(val) => {
                      if (Number.isFinite(val)) {
                        setMaxSampleRows(Math.max(10, Math.min(5000, val)));
                      }
                    }}
                    className="h-8 w-24 text-xs font-mono-tech"
                  />
                </div>
              )}
            </div>

            {exportedBytes !== null && (
              <div
                data-testid="pack-export-success-banner"
                className="flex items-center justify-between rounded-md border border-emerald-500/40 bg-emerald-500/10 px-3 py-2 text-emerald-700 dark:text-emerald-300"
              >
                <span className="inline-flex items-center gap-1.5 font-medium">
                  <CheckCircle2 className="h-3.5 w-3.5" />
                  {tx("已生成并下载离线应用包", "Exported .axpack.zip archive")}
                </span>
                <Badge variant="success" className="font-mono-tech">
                  {subgraphSlug}.axpack.zip · {fmtNum(exportedBytes, 0)} B
                </Badge>
              </div>
            )}

            <div className="flex justify-end">
              <Button
                type="button"
                disabled={exporting || !subgraphSlug.trim()}
                onClick={() => void handleExport()}
                data-testid="submit-pack-export-btn"
              >
                {exporting ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Download className="h-3.5 w-3.5" />
                )}
                {exporting
                  ? tx("打包中…", "Exporting…")
                  : tx("导出 .axpack.zip", "Download .axpack.zip")}
              </Button>
            </div>
          </div>
        ) : (
          <div className="space-y-3" data-testid="pack-import-section">
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div className="space-y-1">
                <label className="text-muted-foreground">
                  {tx("选择离线包文件", "Archive File (.axpack.zip)")}
                </label>
                <Input
                  type="file"
                  accept=".zip,.axpack.zip,application/zip"
                  onChange={(e) =>
                    void handleFileChange(e.target.files?.[0] ?? null)
                  }
                  data-testid="pack-import-file-input"
                  className="h-8 text-xs"
                />
                {selectedFileName && (
                  <div className="text-[11px] font-mono-tech text-muted-foreground">
                    {selectedFileName}
                  </div>
                )}
              </div>

              <div className="space-y-1">
                <label className="text-muted-foreground">
                  {tx("目标子图标识", "Target Subgraph Slug")} *
                </label>
                <Input
                  value={targetSubgraphSlug}
                  onChange={(e) => setTargetSubgraphSlug(e.target.value)}
                  placeholder="supply_airgap"
                  data-testid="pack-import-target-slug-input"
                  className="h-8 text-xs font-mono-tech"
                />
              </div>
            </div>

            <div className="space-y-1">
              <label className="text-muted-foreground">
                {tx("归档 Base64 载荷", "Archive Base64 Payload")}
              </label>
              <Textarea
                rows={3}
                value={archiveBase64}
                onChange={(e) => setArchiveBase64(e.target.value)}
                placeholder="UEsDBBQAAAAIA..."
                data-testid="pack-import-base64-input"
                className="font-mono-tech text-[11px]"
              />
            </div>

            <div className="flex flex-wrap justify-end gap-2">
              <Button
                type="button"
                variant="outline"
                disabled={
                  importingMode !== null ||
                  !archiveBase64.trim() ||
                  !targetSubgraphSlug.trim()
                }
                onClick={() => void handleImport(true)}
                data-testid="pack-import-dryrun-btn"
              >
                {importingMode === "dryrun" ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <FileArchive className="h-3.5 w-3.5 text-xblue" />
                )}
                {tx("干跑预检", "Dry Run")}
              </Button>
              <Button
                type="button"
                disabled={
                  importingMode !== null ||
                  !archiveBase64.trim() ||
                  !targetSubgraphSlug.trim()
                }
                onClick={() => void handleImport(false)}
                data-testid="pack-import-install-btn"
              >
                {importingMode === "install" ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Upload className="h-3.5 w-3.5" />
                )}
                {tx("正式导入", "Install Pack")}
              </Button>
            </div>

            {importResult && (
              <Card
                className="p-3 space-y-2 border-xblue/35 bg-xblue-soft/20"
                data-testid="pack-import-result-card"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="font-semibold text-xblue">
                    {importResult.dry_run
                      ? tx("预检清单通过", "Dry-Run Verified")
                      : tx("离线导入完成", "Pack Installed")}
                  </span>
                  <Badge variant={importResult.dry_run ? "outline" : "success"}>
                    {importResult.target_subgraph_slug} · v
                    {importResult.manifest?.schema_version ?? 1}
                  </Badge>
                </div>

                <div className="flex flex-wrap gap-1.5">
                  <Badge variant="outline">
                    {tx("节点类型", "Nodes")} ×{importResult.node_types_count}
                  </Badge>
                  <Badge variant="outline">
                    {tx("关系类型", "Edges")} ×{importResult.edge_types_count}
                  </Badge>
                  <Badge variant="outline">
                    {tx("映射", "Mappings")} ×{importResult.mappings_count}
                  </Badge>
                  <Badge variant="outline">
                    {tx("分析资产", "Analytics")} ×
                    {importResult.analytics_assets_count}
                  </Badge>
                  <Badge variant="outline">
                    {tx("流程", "Flows")} ×{importResult.flows_count}
                  </Badge>
                  <Badge variant="outline">
                    {tx("驾驶舱", "Views")} ×{importResult.views_count}
                  </Badge>
                  <Badge variant="outline">
                    {tx("智能体", "Agents")} ×{importResult.agents_count}
                  </Badge>
                </div>

                {(importResult.manifest?.connection_slots?.length ?? 0) > 0 && (
                  <div className="text-[11px] text-muted-foreground font-mono-tech">
                    {tx("连接槽位", "Connection Slots")}:{" "}
                    {importResult.manifest.connection_slots
                      .map((s) => `${s.slot_name}(${s.connector_type})`)
                      .join(", ")}
                  </div>
                )}
              </Card>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
}

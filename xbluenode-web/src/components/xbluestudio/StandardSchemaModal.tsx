import { useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  Copy,
  Download,
  FileCode2,
  FileUp,
  FolderInput,
  Upload,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { translateV7StudioGraphEnum } from "@/i18n/v7StudioGraph";
import type { OntologyExportFormat } from "@/lib/api/enums";
import {
  sanitizeSchemaDocForWire,
  xblueApi,
  type OntologyExportResponse,
  type OntologyImportResponse,
  type SchemaDoc,
} from "@/lib/api/xblue";
import { copyTextToClipboard } from "@/lib/utils";
import {
  Badge,
  Button,
  Card,
  Input,
  Modal,
  Select,
  Tabs,
  Textarea,
} from "@/components/ui/primitives";

export interface StandardSchemaModalProps {
  open: boolean;
  subgraphSlug: string;
  workingDoc: SchemaDoc;
  canEdit: boolean;
  onClose: () => void;
  onLoadDraft: (draftId: string) => Promise<void>;
}

type SchemaModalTab = "export" | "import";

const FORMAT_OPTIONS: readonly OntologyExportFormat[] = [
  "LINKML_YAML",
  "OWL_TURTLE",
  "SHACL",
  "JSON_SCHEMA",
];

const FORMAT_EXTENSIONS: Record<OntologyExportFormat, string> = {
  LINKML_YAML: "linkml.yaml",
  OWL_TURTLE: "schema.ttl",
  SHACL: "shapes.shacl.ttl",
  JSON_SCHEMA: "schema.json",
};

interface ExtractedSchemaNames {
  nodeNames: string[];
  edgeNames: string[];
}

function isRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val);
}

function extractNamesFromSchemaDoc(raw: unknown): ExtractedSchemaNames {
  if (!isRecord(raw)) {
    return { nodeNames: [], edgeNames: [] };
  }
  const nodeNames: string[] = [];
  const edgeNames: string[] = [];
  if (Array.isArray(raw.node_types)) {
    for (const item of raw.node_types) {
      if (isRecord(item) && typeof item.name === "string" && item.name.trim()) {
        nodeNames.push(item.name.trim());
      }
    }
  }
  if (Array.isArray(raw.edge_types)) {
    for (const item of raw.edge_types) {
      if (isRecord(item) && typeof item.name === "string" && item.name.trim()) {
        edgeNames.push(item.name.trim());
      }
    }
  }
  return { nodeNames, edgeNames };
}

export function StandardSchemaModal({
  open,
  subgraphSlug,
  workingDoc,
  canEdit,
  onClose,
  onLoadDraft,
}: StandardSchemaModalProps) {
  const { locale, tx, fmtNum } = useI18n();
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const [tab, setTab] = useState<SchemaModalTab>("export");
  const [exportFormat, setExportFormat] =
    useState<OntologyExportFormat>("LINKML_YAML");
  const [exporting, setExporting] = useState(false);
  const [exportRes, setExportRes] = useState<OntologyExportResponse | null>(
    null
  );
  const [copied, setCopied] = useState(false);

  const [importFormat, setImportFormat] =
    useState<OntologyExportFormat>("LINKML_YAML");
  const [importContent, setImportContent] = useState("");
  const [importSummary, setImportSummary] = useState("");
  const [importing, setImporting] = useState(false);
  const [loadingDraft, setLoadingDraft] = useState(false);
  const [importRes, setImportRes] = useState<OntologyImportResponse | null>(
    null
  );
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const handleExport = async () => {
    setExporting(true);
    setErrorMsg(null);
    try {
      const hasWorkingSchema =
        workingDoc.node_types.length > 0 || workingDoc.edge_types.length > 0;
      const res = await xblueApi.exportOntology(subgraphSlug, {
        format: exportFormat,
        ...(hasWorkingSchema
          ? { schema_doc: sanitizeSchemaDocForWire(workingDoc) }
          : {}),
      });
      setExportRes(res);
    } catch (err) {
      setErrorMsg(
        err instanceof Error ? err.message : tx("导出失败", "Export failed")
      );
    } finally {
      setExporting(false);
    }
  };

  const handleCopyExport = () => {
    if (!exportRes?.content) return;
    void copyTextToClipboard(exportRes.content).then((ok) => {
      if (!ok) return;
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  };

  const handleDownloadExport = () => {
    if (!exportRes?.content) return;
    const ext = FORMAT_EXTENSIONS[exportRes.format] ?? "txt";
    const filename = `${subgraphSlug}-${ext}`;
    const blob = new Blob([exportRes.content], {
      type: exportRes.content_type || "text/plain;charset=utf-8",
    });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = filename;
    document.body.appendChild(link);
    link.click();
    document.body.removeChild(link);
    URL.revokeObjectURL(url);
  };

  const handleFileChange = async (file: File) => {
    const lower = file.name.toLowerCase();
    if (lower.endsWith(".json")) {
      setImportFormat("JSON_SCHEMA");
    } else if (lower.includes("shacl")) {
      setImportFormat("SHACL");
    } else if (lower.endsWith(".ttl") || lower.endsWith(".owl")) {
      setImportFormat("OWL_TURTLE");
    } else if (lower.endsWith(".yaml") || lower.endsWith(".yml")) {
      setImportFormat("LINKML_YAML");
    }
    const text = await file.text();
    setImportContent(text);
    if (!importSummary.trim()) {
      setImportSummary(file.name);
    }
  };

  const handleImport = async () => {
    if (!canEdit || !importContent.trim()) return;
    setImporting(true);
    setErrorMsg(null);
    try {
      const res = await xblueApi.importOntology(subgraphSlug, {
        format: importFormat,
        content: importContent,
        summary: importSummary.trim() || null,
      });
      setImportRes(res);
    } catch (err) {
      setErrorMsg(
        err instanceof Error ? err.message : tx("导入失败", "Import failed")
      );
    } finally {
      setImporting(false);
    }
  };

  const handleLoadImportedDraft = async () => {
    if (!importRes?.draft_id || loadingDraft) return;
    setLoadingDraft(true);
    setErrorMsg(null);
    try {
      await onLoadDraft(importRes.draft_id);
      onClose();
    } catch (err) {
      setErrorMsg(
        err instanceof Error
          ? err.message
          : tx("载入草稿失败", "Failed to load draft")
      );
    } finally {
      setLoadingDraft(false);
    }
  };

  const importDiff = useMemo(() => {
    if (!importRes) return null;
    const extracted = extractNamesFromSchemaDoc(importRes.schema_doc);
    const existingNodes = new Set(workingDoc.node_types.map((n) => n.name));
    const existingEdges = new Set(workingDoc.edge_types.map((e) => e.name));

    const addedNodes = extracted.nodeNames.filter((n) => !existingNodes.has(n));
    const existingMatchedNodes = extracted.nodeNames.filter((n) =>
      existingNodes.has(n)
    );
    const addedEdges = extracted.edgeNames.filter((e) => !existingEdges.has(e));
    const existingMatchedEdges = extracted.edgeNames.filter((e) =>
      existingEdges.has(e)
    );

    return {
      totalNodes: extracted.nodeNames.length,
      totalEdges: extracted.edgeNames.length,
      addedNodes,
      existingMatchedNodes,
      addedEdges,
      existingMatchedEdges,
    };
  }, [importRes, workingDoc.edge_types, workingDoc.node_types]);

  return (
    <Modal
      open={open}
      onClose={onClose}
      maxWidthClass="max-w-3xl"
      testId="studio-standard-schema-modal"
      closeTestId="studio-standard-schema-close-btn"
      title={
        <div className="flex items-center gap-2">
          <FileCode2 className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("标准模式互操作", "Standard Schema Interop")}</span>
          <Badge variant="outline" className="font-mono-tech">
            {subgraphSlug}
          </Badge>
        </div>
      }
      footer={
        <Button type="button" variant="outline" onClick={onClose}>
          {tx("关闭", "Close")}
        </Button>
      }
    >
      <Tabs<SchemaModalTab>
        value={tab}
        onChange={(next) => {
          setTab(next);
          setErrorMsg(null);
        }}
        items={[
          {
            key: "export",
            label: tx("标准导出", "Export"),
            icon: <Download className="h-3.5 w-3.5" />,
            testId: "studio-schema-tab-export",
          },
          {
            key: "import",
            label: tx("标准导入", "Import"),
            icon: <Upload className="h-3.5 w-3.5" />,
            testId: "studio-schema-tab-import",
          },
        ]}
      />

      {errorMsg && (
        <div
          data-testid="studio-schema-error"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {tab === "export" ? (
        <div className="space-y-3">
          <div className="flex flex-wrap items-end gap-2">
            <div className="space-y-1 flex-1 min-w-[200px]">
              <label className="block text-muted-foreground font-medium">
                {tx("标准格式", "Standard Format")}
              </label>
              <Select
                value={exportFormat}
                onChange={(e) =>
                  setExportFormat(e.target.value as OntologyExportFormat)
                }
                className="w-full"
                data-testid="studio-schema-export-format"
              >
                {FORMAT_OPTIONS.map((fmt) => (
                  <option key={fmt} value={fmt}>
                    {translateV7StudioGraphEnum(fmt, locale)}
                  </option>
                ))}
              </Select>
            </div>
            <Button
              type="button"
              variant="primary"
              disabled={exporting}
              onClick={() => void handleExport()}
              data-testid="studio-schema-export-btn"
            >
              <Download className="h-3.5 w-3.5" />
              {exporting ? tx("导出中…", "Exporting…") : tx("生成导出", "Export")}
            </Button>
          </div>

          {exportRes && (
            <Card className="p-3 space-y-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-1.5">
                  <Badge variant="xblue">
                    {translateV7StudioGraphEnum(exportRes.format, locale)}
                  </Badge>
                  <Badge variant="neutral" className="font-mono-tech">
                    {tx("对象类", "Classes")} {fmtNum(exportRes.class_count, 0)}
                  </Badge>
                  <Badge variant="neutral" className="font-mono-tech">
                    {tx("关系", "Relations")}{" "}
                    {fmtNum(exportRes.relation_count, 0)}
                  </Badge>
                </div>
                <div className="flex items-center gap-1.5">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={handleCopyExport}
                  >
                    {copied ? (
                      <Check className="h-3.5 w-3.5 text-emerald-600" />
                    ) : (
                      <Copy className="h-3.5 w-3.5" />
                    )}
                    {copied ? tx("已复制", "Copied") : tx("复制", "Copy")}
                  </Button>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={handleDownloadExport}
                  >
                    <Download className="h-3.5 w-3.5" />
                    {tx("下载", "Download")}
                  </Button>
                </div>
              </div>
              <pre
                data-testid="studio-schema-export-output"
                className="max-h-72 overflow-auto rounded-md border border-border bg-muted/35 p-3 font-mono-tech text-[11px] leading-relaxed whitespace-pre"
              >
                {exportRes.content}
              </pre>
            </Card>
          )}
        </div>
      ) : (
        <div className="space-y-3">
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
            <div className="space-y-1">
              <label className="block text-muted-foreground font-medium">
                {tx("源格式", "Source Format")}
              </label>
              <Select
                value={importFormat}
                onChange={(e) =>
                  setImportFormat(e.target.value as OntologyExportFormat)
                }
                className="w-full"
                data-testid="studio-schema-import-format"
              >
                {FORMAT_OPTIONS.map((fmt) => (
                  <option key={fmt} value={fmt}>
                    {translateV7StudioGraphEnum(fmt, locale)}
                  </option>
                ))}
              </Select>
            </div>
            <div className="space-y-1">
              <label className="block text-muted-foreground font-medium">
                {tx("草稿说明", "Draft Summary")}
              </label>
              <Input
                value={importSummary}
                onChange={(e) => setImportSummary(e.target.value)}
                placeholder="supply-chain-v2.yaml"
              />
            </div>
          </div>

          <div className="space-y-1.5">
            <div className="flex items-center justify-between gap-2">
              <label className="text-muted-foreground font-medium">
                {tx("标准模式文本", "Standard Schema Content")}
              </label>
              <div>
                <input
                  ref={fileInputRef}
                  type="file"
                  accept=".yaml,.yml,.ttl,.owl,.json,.txt"
                  className="hidden"
                  onChange={(e) => {
                    const file = e.target.files?.[0];
                    if (file) {
                      void handleFileChange(file);
                      e.target.value = "";
                    }
                  }}
                />
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => fileInputRef.current?.click()}
                >
                  <FileUp className="h-3.5 w-3.5" />
                  {tx("上传文件", "Upload File")}
                </Button>
              </div>
            </div>
            <Textarea
              rows={8}
              value={importContent}
              onChange={(e) => setImportContent(e.target.value)}
              placeholder={"id: https://example.org/schema\nname: supply_chain\nclasses:\n  Supplier:\n    attributes:\n      name: { range: string }"}
              className="font-mono-tech text-[11px]"
              data-testid="studio-schema-import-textarea"
            />
          </div>

          <div className="flex justify-end">
            <Button
              type="button"
              variant="primary"
              disabled={!canEdit || importing || !importContent.trim()}
              onClick={() => void handleImport()}
              data-testid="studio-schema-import-btn"
            >
              <Upload className="h-3.5 w-3.5" />
              {importing ? tx("解析中…", "Importing…") : tx("导入草稿", "Import")}
            </Button>
          </div>

          {importRes && importDiff && (
            <Card
              className="p-3 space-y-2.5 border-xblue/35"
              data-testid="studio-schema-import-diff"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="font-semibold">
                    {tx("差异预览", "Diff Preview")}
                  </span>
                  <Badge variant="warning">
                    {translateV7StudioGraphEnum("PROPOSED", locale)}
                  </Badge>
                  {importRes.draft_id && (
                    <Badge
                      variant="xblue"
                      className="font-mono-tech"
                      data-testid="studio-schema-draft-id"
                    >
                      {importRes.draft_id.slice(0, 12)}
                    </Badge>
                  )}
                </div>
                {importRes.draft_id && (
                  <Button
                    type="button"
                    variant="primary"
                    size="sm"
                    disabled={loadingDraft}
                    onClick={() => void handleLoadImportedDraft()}
                    data-testid="studio-schema-load-draft-btn"
                  >
                    <FolderInput className="h-3.5 w-3.5" />
                    {loadingDraft
                      ? tx("载入中…", "Loading…")
                      : tx("载入草稿", "Load Draft")}
                  </Button>
                )}
              </div>

              <div className="grid grid-cols-2 gap-2">
                <div className="rounded-md border border-border bg-muted/20 p-2 space-y-1">
                  <div className="flex items-center justify-between">
                    <span className="text-muted-foreground">
                      {tx("节点类型", "Node Types")}
                    </span>
                    <span className="font-mono-tech font-semibold">
                      {importDiff.totalNodes} (+{importDiff.addedNodes.length})
                    </span>
                  </div>
                  <div className="flex flex-wrap gap-1">
                    {importDiff.addedNodes.map((name) => (
                      <Badge
                        key={`add-n-${name}`}
                        variant="success"
                        className="font-mono-tech"
                      >
                        +{name}
                      </Badge>
                    ))}
                    {importDiff.existingMatchedNodes.map((name) => (
                      <Badge
                        key={`upd-n-${name}`}
                        variant="outline"
                        className="font-mono-tech"
                      >
                        ~{name}
                      </Badge>
                    ))}
                  </div>
                </div>

                <div className="rounded-md border border-border bg-muted/20 p-2 space-y-1">
                  <div className="flex items-center justify-between">
                    <span className="text-muted-foreground">
                      {tx("关系类型", "Edge Types")}
                    </span>
                    <span className="font-mono-tech font-semibold">
                      {importDiff.totalEdges} (+{importDiff.addedEdges.length})
                    </span>
                  </div>
                  <div className="flex flex-wrap gap-1">
                    {importDiff.addedEdges.map((name) => (
                      <Badge
                        key={`add-e-${name}`}
                        variant="success"
                        className="font-mono-tech"
                      >
                        +{name}
                      </Badge>
                    ))}
                    {importDiff.existingMatchedEdges.map((name) => (
                      <Badge
                        key={`upd-e-${name}`}
                        variant="outline"
                        className="font-mono-tech"
                      >
                        ~{name}
                      </Badge>
                    ))}
                  </div>
                </div>
              </div>

              {importRes.warnings.length > 0 && (
                <div className="rounded-md border border-amber-500/40 bg-amber-500/10 p-2 space-y-1 text-amber-800 dark:text-amber-300">
                  <div className="flex items-center gap-1.5 font-medium">
                    <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                    <span>
                      {tx("导入告警", "Import Warnings")} (
                      {importRes.warnings.length})
                    </span>
                  </div>
                  <ul className="list-disc pl-4 space-y-0.5 text-[11px]">
                    {importRes.warnings.map((w, idx) => (
                      <li key={idx}>{w}</li>
                    ))}
                  </ul>
                </div>
              )}
            </Card>
          )}
        </div>
      )}
    </Modal>
  );
}

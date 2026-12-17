import { useEffect, useRef, useState } from "react";
import { useNavigate, useSearchParams } from "react-router";
import ReactMarkdown from "react-markdown";
import {
  BookOpen,
  CheckCircle2,
  Cpu,
  Eye,
  FileUp,
  Loader2,
  Search,
  Upload,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { translateV7StudioGraphEnum } from "@/i18n/v7StudioGraph";
import type { ParserEngine } from "@/lib/api/enums";
import {
  axhubApi,
  type UnifiedParsePreviewResponse,
} from "@/lib/api/axhub";
import { api, type IngestResponse } from "@/lib/api/rag";
import { usePrincipal } from "@/lib/permissions";
import {
  Badge,
  Button,
  Card,
  PageHeader,
  SegmentedControl,
  Select,
} from "@/components/ui/primitives";
import { CatalogSearch } from "@/components/axhub/CatalogSearch";
import { AxIngestPage } from "@/pages/AxIngestPage";

type KnowledgeTab = "knowledge" | "catalog";

const KNOWLEDGE_PARSER_ENGINES: readonly ParserEngine[] = [
  "AUTO",
  "PYMUPDF",
  "MINERU",
  "DOCLING",
];

function resolveKnowledgeTab(raw: string | null): KnowledgeTab {
  const val = (raw ?? "").trim().toLowerCase();
  if (val === "catalog") return "catalog";
  return "knowledge";
}

/**
 * Standalone page for Knowledge Documents & Data Asset Catalog (/knowledge).
 * Decoupled from AxHubPage data connections & lakehouse ingestion.
 */
export function KnowledgePage() {
  const { locale, tx, fmtNum } = useI18n();
  const { can } = usePrincipal();
  const canSync = can("DATA_SYNC");
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const tabParam = searchParams.get("tab");
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const [activeTab, setActiveTab] = useState<KnowledgeTab>(() =>
    resolveKnowledgeTab(tabParam)
  );
  const [parserEngine, setParserEngine] = useState<ParserEngine>("AUTO");
  const [selectedFile, setSelectedFile] = useState<File | null>(null);
  const [previewing, setPreviewing] = useState(false);
  const [uploading, setUploading] = useState(false);
  const [previewResult, setPreviewResult] =
    useState<UnifiedParsePreviewResponse | null>(null);
  const [ingestResult, setIngestResult] = useState<IngestResponse | null>(null);
  const [uploadError, setUploadError] = useState<string | null>(null);
  const [ingestRefreshKey, setIngestRefreshKey] = useState(0);
  const [showRawMarkdown, setShowRawMarkdown] = useState(false);

  useEffect(() => {
    setActiveTab(resolveKnowledgeTab(tabParam));
  }, [tabParam]);

  const handlePreviewDoc = async () => {
    if (!canSync || !selectedFile || previewing) return;
    setPreviewing(true);
    setUploadError(null);
    setIngestResult(null);
    try {
      const form = new FormData();
      form.append("file", selectedFile);
      form.append("to_knowledge", "true");
      form.append("to_datasets", "false");
      form.append("parser_engine", parserEngine);
      const res = await axhubApi.previewUpload(form);
      setPreviewResult(res);
    } catch (err) {
      setUploadError(
        err instanceof Error ? err.message : tx("解析预览失败", "Parse preview failed")
      );
    } finally {
      setPreviewing(false);
    }
  };

  const handleUploadKnowledgeDoc = async () => {
    if (!canSync || !selectedFile || uploading) return;
    setUploading(true);
    setUploadError(null);
    try {
      const res = await api.uploadDocument(selectedFile, parserEngine);
      setPreviewResult(null);
      setIngestResult(res);
      setSelectedFile(null);
      if (fileInputRef.current) {
        fileInputRef.current.value = "";
      }
      setIngestRefreshKey((k) => k + 1);
    } catch (err) {
      setUploadError(
        err instanceof Error ? err.message : tx("文档入库失败", "Upload failed")
      );
    } finally {
      setUploading(false);
    }
  };

  const handleChangeTab = (next: KnowledgeTab) => {
    setActiveTab(next);
    const updated = new URLSearchParams(searchParams);
    if (next === "knowledge") {
      updated.delete("tab");
    } else {
      updated.set("tab", next);
    }
    setSearchParams(updated, { replace: true });
  };

  return (
    <div className="space-y-3.5" data-testid="knowledge-catalog-page">
      <PageHeader
        title={tx("知识与目录", "Knowledge & Catalog")}
        actions={
          <SegmentedControl<KnowledgeTab>
            value={activeTab}
            onChange={handleChangeTab}
            items={[
              {
                key: "knowledge",
                label: tx("知识文档", "Knowledge Docs"),
                icon: <BookOpen className="h-3.5 w-3.5" />,
                testId: "axhub-nav-knowledge",
              },
              {
                key: "catalog",
                label: tx("资产目录", "Asset Catalog"),
                icon: <Search className="h-3.5 w-3.5" />,
                testId: "axhub-nav-catalog",
              },
            ]}
          />
        }
      />

      {activeTab === "knowledge" ? (
        <div className="space-y-3">
          <Card
            className="p-3 space-y-2.5 text-xs"
            data-testid="knowledge-parser-bar"
          >
            <div className="flex flex-wrap items-center justify-between gap-2.5">
              <div className="flex flex-wrap items-center gap-2">
                <span className="inline-flex items-center gap-1.5 font-semibold text-foreground">
                  <FileUp className="h-3.5 w-3.5 text-xblue" />
                  {tx("高保真文档解析入库", "High-Fidelity Document Upload")}
                </span>
                <div className="flex items-center gap-1.5">
                  <span className="text-muted-foreground">
                    {tx("解析模式", "Parser Mode")}
                  </span>
                  <Select
                    value={parserEngine}
                    disabled={!canSync}
                    onChange={(e) =>
                      setParserEngine(e.target.value as ParserEngine)
                    }
                    className="w-40"
                    aria-label={tx("解析模式", "Parser Mode")}
                    data-testid="knowledge-parser-engine-select"
                  >
                    {KNOWLEDGE_PARSER_ENGINES.map((engine) => (
                      <option key={engine} value={engine}>
                        {translateV7StudioGraphEnum(engine, locale)}
                      </option>
                    ))}
                  </Select>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-1.5">
                <input
                  ref={fileInputRef}
                  type="file"
                  accept=".pdf,.docx,.md,.txt,.png,.jpg,.jpeg,.html"
                  disabled={!canSync}
                  className="hidden"
                  onChange={(e) => {
                    const next = e.target.files?.[0] ?? null;
                    setSelectedFile(next);
                    setPreviewResult(null);
                    setUploadError(null);
                  }}
                  data-testid="knowledge-parser-file-input"
                />
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={!canSync}
                  onClick={() => fileInputRef.current?.click()}
                >
                  <FileUp className="h-3.5 w-3.5" />
                  {selectedFile
                    ? selectedFile.name
                    : tx("选择文档", "Choose File")}
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={!canSync || !selectedFile || previewing}
                  onClick={() => void handlePreviewDoc()}
                  data-testid="knowledge-parser-preview-btn"
                >
                  {previewing ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Eye className="h-3.5 w-3.5" />
                  )}
                  {previewing ? tx("解析中…", "Parsing…") : tx("解析预览", "Preview")}
                </Button>
                <Button
                  type="button"
                  variant="primary"
                  size="sm"
                  disabled={!canSync || !selectedFile || uploading}
                  onClick={() => void handleUploadKnowledgeDoc()}
                  data-testid="knowledge-parser-upload-btn"
                >
                  {uploading ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Upload className="h-3.5 w-3.5" />
                  )}
                  {uploading ? tx("入库中…", "Uploading…") : tx("上传入库", "Upload")}
                </Button>
              </div>
            </div>

            {uploadError && (
              <div className="rounded border border-red-500/35 bg-red-500/10 px-2.5 py-1.5 text-red-600 dark:text-red-400">
                {uploadError}
              </div>
            )}

            {ingestResult && (
              <div
                className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-emerald-500/35 bg-emerald-500/5 px-2.5 py-1.5"
                data-testid="knowledge-ingest-engine-summary"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <CheckCircle2 className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400 shrink-0" />
                  <span className="font-medium">{ingestResult.title}</span>
                  <Badge
                    variant="xblue"
                    className="gap-1 font-mono-tech"
                    data-testid="axhub-parser-engine-badge"
                  >
                    <Cpu className="h-3 w-3" />
                    {translateV7StudioGraphEnum(
                      ingestResult.engine_used || parserEngine,
                      locale
                    )}
                  </Badge>
                  <span className="font-mono-tech text-[11px] text-muted-foreground">
                    {tx("段落", "Paras")} {fmtNum(ingestResult.para_count, 0)} ·{" "}
                    {tx("实体", "Entities")}{" "}
                    {fmtNum(ingestResult.entity_count, 0)}
                  </span>
                </div>
                <button
                  type="button"
                  onClick={() => setIngestResult(null)}
                  className="text-[11px] text-muted-foreground hover:text-foreground cursor-pointer"
                >
                  {tx("关闭", "Dismiss")}
                </button>
              </div>
            )}

            {previewResult && (
              <div
                className="rounded-md border border-xblue/35 bg-xblue-soft/10 p-2.5 space-y-2"
                data-testid="knowledge-markdown-preview"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="font-semibold">
                      {tx("公式与表格还原预览", "Formula & Table Preview")}
                    </span>
                    <Badge
                      variant="xblue"
                      className="gap-1 font-mono-tech"
                      data-testid="axhub-parser-engine-badge"
                    >
                      <Cpu className="h-3 w-3" />
                      {translateV7StudioGraphEnum(
                        previewResult.engine || parserEngine,
                        locale
                      )}
                    </Badge>
                    <Badge variant="outline" className="font-mono-tech">
                      {fmtNum(previewResult.tables.length, 0)}{" "}
                      {tx("张表格", "Tables")}
                    </Badge>
                  </div>
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => setShowRawMarkdown((v) => !v)}
                      className="text-[11px] text-xblue hover:underline cursor-pointer"
                    >
                      {showRawMarkdown
                        ? tx("排版视图", "Rendered")
                        : tx("源码视图", "Markdown")}
                    </button>
                    <button
                      type="button"
                      onClick={() => setPreviewResult(null)}
                      className="text-[11px] text-muted-foreground hover:text-foreground cursor-pointer"
                    >
                      {tx("收起", "Close")}
                    </button>
                  </div>
                </div>
                {previewResult.markdown &&
                previewResult.markdown.trim().length > 0 ? (
                  showRawMarkdown ? (
                    <pre className="max-h-52 overflow-auto rounded border border-border bg-background p-2 font-mono-tech text-[11px] whitespace-pre-wrap">
                      {previewResult.markdown}
                    </pre>
                  ) : (
                    <div className="max-h-52 overflow-auto rounded border border-border bg-background p-2.5 prose prose-xs dark:prose-invert max-w-none text-xs leading-relaxed [&_table]:w-full [&_table]:border-collapse [&_th]:border [&_th]:border-border [&_th]:bg-muted/30 [&_th]:px-2 [&_th]:py-1 [&_td]:border [&_td]:border-border [&_td]:px-2 [&_td]:py-1">
                      <ReactMarkdown>{previewResult.markdown}</ReactMarkdown>
                    </div>
                  )
                ) : (
                  <div className="text-[11px] text-muted-foreground">
                    {tx("无正文 Markdown 内容", "No markdown body returned")}
                  </div>
                )}
              </div>
            )}
          </Card>

          <AxIngestPage key={ingestRefreshKey} embedded />
        </div>
      ) : (
        <CatalogSearch
          onSelectDataset={(datasetId) => {
            void navigate(`/hub?dataset=${encodeURIComponent(datasetId)}`);
          }}
        />
      )}
    </div>
  );
}

import { useEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import {
  Cpu,
  Database,
  Eye,
  FileText,
  FileUp,
  Loader2,
  RefreshCw,
  ShieldAlert,
  Upload,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { translateV7StudioGraphEnum } from "@/i18n/v7StudioGraph";
import type { ParserEngine } from "@/lib/api/enums";
import {
  axhubApi,
  type UnifiedParsePreviewResponse,
  type UploadRecord,
} from "@/lib/api/axhub";
import { usePrincipal } from "@/lib/permissions";
import {
  Badge,
  Button,
  Card,
  Input,
  Select,
  StatusBadge,
} from "@/components/ui/primitives";

export interface UploadDropzoneProps {
  onCommitted?: () => Promise<void>;
  onSelectDatasetId?: (datasetId: string) => void;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

const CHUNKED_UPLOAD_THRESHOLD_BYTES = 16 * 1024 * 1024;
const DEFAULT_UPLOAD_CHUNK_BYTES = 16 * 1024 * 1024;
const LARGE_PREVIEW_SLICE_BYTES = 2 * 1024 * 1024;

const PARSER_ENGINE_OPTIONS: readonly ParserEngine[] = [
  "AUTO",
  "PYMUPDF",
  "MINERU",
  "DOCLING",
];

function isStructuredTableFilename(name: string): boolean {
  const lower = name.toLowerCase();
  return [
    ".csv",
    ".tsv",
    ".json",
    ".jsonl",
    ".ndjson",
    ".parquet",
    ".pq",
  ].some((ext) => lower.endsWith(ext));
}

function isLineOrientedTextFilename(name: string): boolean {
  const lower = name.toLowerCase();
  return [".csv", ".tsv", ".json", ".jsonl", ".ndjson", ".log", ".txt"].some(
    (ext) => lower.endsWith(ext)
  );
}

interface UploadProgressState {
  filename: string;
  uploadedBytes: number;
  totalBytes: number;
  currentPart: number;
  totalParts: number;
  phase: "uploading" | "assembling";
}

export function UploadDropzone({
  onCommitted,
  onSelectDatasetId,
}: UploadDropzoneProps) {
  const { locale, tx, tEnum, fmtNum, fmtTime } = useI18n();
  const { can } = usePrincipal();
  const canSync = can("DATA_SYNC");

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const previewFileInputRef = useRef<HTMLInputElement | null>(null);
  const dragDepthRef = useRef(0);

  const [dragging, setDragging] = useState(false);
  const [toKnowledge, setToKnowledge] = useState(false);
  const [toDatasets, setToDatasets] = useState(true);
  const [datasetPrefix, setDatasetPrefix] = useState("");
  const [splitBy, setSplitBy] = useState("");
  const [parseNestedJson, setParseNestedJson] = useState(true);
  const [jsonExplode, setJsonExplode] = useState(true);
  const [ocrEnabled, setOcrEnabled] = useState(false);
  const [parserEngine, setParserEngine] = useState<ParserEngine>("AUTO");
  const [logFormat, setLogFormat] = useState("");
  const [customLogRegex, setCustomLogRegex] = useState("");

  const [uploads, setUploads] = useState<UploadRecord[]>([]);
  const [dedupFlags, setDedupFlags] = useState<Record<string, boolean>>({});
  const [engineByUploadId, setEngineByUploadId] = useState<
    Record<string, ParserEngine>
  >({});
  const [uploading, setUploading] = useState(false);
  const [uploadProgress, setUploadProgress] =
    useState<UploadProgressState | null>(null);
  const [previewing, setPreviewing] = useState(false);
  const [previewFile, setPreviewFile] = useState<File | null>(null);
  const [previewResult, setPreviewResult] =
    useState<UnifiedParsePreviewResponse | null>(null);
  const [previewMarkdownRaw, setPreviewMarkdownRaw] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const collectParseOptions = (): Record<string, string> => {
    const opts: Record<string, string> = {
      json_explode: jsonExplode ? "AUTO" : "NONE",
      ocr: ocrEnabled ? "FORCE" : "OFF",
      parse_nested_json: parseNestedJson ? "AUTO" : "OFF",
      parser_engine: parserEngine,
    };
    if (splitBy.trim()) {
      opts.split_by = splitBy.trim();
    }
    if (logFormat === "custom_regex") {
      if (customLogRegex.trim()) {
        opts.log_format = `regex:${customLogRegex.trim()}`;
      }
    } else if (logFormat) {
      opts.log_format = logFormat;
    }
    return opts;
  };

  const buildUploadForm = (file: File, effectiveToKnowledge?: boolean): FormData => {
    const form = new FormData();
    form.append("file", file);
    const useKnowledge =
      effectiveToKnowledge !== undefined ? effectiveToKnowledge : toKnowledge;
    form.append("to_knowledge", String(useKnowledge));
    form.append("to_datasets", String(toDatasets));
    if (datasetPrefix.trim()) {
      form.append("dataset_prefix", datasetPrefix.trim());
    }
    const opts = collectParseOptions();
    for (const [k, v] of Object.entries(opts)) {
      form.append(k, v);
    }
    return form;
  };

  const handlePreviewFile = async (file: File) => {
    if (!canSync) return;
    setPreviewing(true);
    setErrorMsg(null);
    setPreviewFile(file);
    try {
      let targetFile = file;
      if (
        file.size > LARGE_PREVIEW_SLICE_BYTES &&
        isLineOrientedTextFilename(file.name)
      ) {
        const headBuf = await file
          .slice(0, LARGE_PREVIEW_SLICE_BYTES)
          .arrayBuffer();
        const bytes = new Uint8Array(headBuf);
        let cut = bytes.length;
        for (let i = bytes.length - 1; i >= 0; i -= 1) {
          if (bytes[i] === 10) {
            cut = i;
            break;
          }
        }
        const safeSlice = cut > 0 ? bytes.subarray(0, cut) : bytes;
        targetFile = new File([safeSlice], file.name, { type: file.type });
      }
      const form = buildUploadForm(targetFile, false);
      const res = await axhubApi.previewUpload(form);
      setPreviewResult(res);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
      setPreviewResult(null);
    } finally {
      setPreviewing(false);
    }
  };

  const uploadSingleFileChunked = async (file: File) => {
    const useKnowledge =
      toKnowledge &&
      !(isStructuredTableFilename(file.name) && file.size >= 50 * 1024 * 1024);
    const init = await axhubApi.initChunkedUpload({
      filename: file.name,
      total_size_bytes: file.size,
      chunk_size_bytes: DEFAULT_UPLOAD_CHUNK_BYTES,
      to_knowledge: useKnowledge,
      to_datasets: toDatasets,
      dataset_prefix: datasetPrefix.trim() || undefined,
      options: collectParseOptions(),
    });
    const chunkSize = init.chunk_size_bytes || DEFAULT_UPLOAD_CHUNK_BYTES;
    const totalParts = Math.max(1, Math.ceil(file.size / chunkSize));
    let uploadedBytes = 0;

    try {
      for (let partNo = 1; partNo <= totalParts; partNo += 1) {
        const start = (partNo - 1) * chunkSize;
        const end = Math.min(file.size, start + chunkSize);
        const blob = file.slice(start, end);
        setUploadProgress({
          filename: file.name,
          uploadedBytes,
          totalBytes: file.size,
          currentPart: partNo,
          totalParts,
          phase: "uploading",
        });

        let lastErr: unknown = null;
        for (let attempt = 0; attempt < 3; attempt += 1) {
          try {
            await axhubApi.uploadChunkPart(init.session_id, partNo, blob);
            lastErr = null;
            break;
          } catch (err) {
            lastErr = err;
          }
        }
        if (lastErr) {
          throw lastErr;
        }
        uploadedBytes = end;
        setUploadProgress({
          filename: file.name,
          uploadedBytes,
          totalBytes: file.size,
          currentPart: partNo,
          totalParts,
          phase: partNo === totalParts ? "assembling" : "uploading",
        });
      }

      return await axhubApi.completeChunkedUpload(init.session_id, totalParts);
    } catch (err) {
      await axhubApi.abortChunkedUpload(init.session_id).catch(() => undefined);
      throw err;
    }
  };

  const handleFiles = async (fileList: FileList | File[]) => {
    if (!canSync) return;
    const files = Array.from(fileList);
    if (files.length === 0) return;

    setUploading(true);
    setUploadProgress(null);
    setErrorMsg(null);

    try {
      for (const file of files) {
        const enqueued =
          file.size > CHUNKED_UPLOAD_THRESHOLD_BYTES
            ? await uploadSingleFileChunked(file)
            : await axhubApi.uploadFile(
                buildUploadForm(
                  file,
                  toKnowledge || !isStructuredTableFilename(file.name)
                )
              );
        if (enqueued.deduplicated) {
          setDedupFlags((prev) => ({ ...prev, [enqueued.upload_id]: true }));
        }
        setEngineByUploadId((prev) => ({
          ...prev,
          [enqueued.upload_id]: parserEngine,
        }));

        const initialRecord = await axhubApi.getUpload(enqueued.upload_id);
        setUploads((prev) => {
          const filtered = prev.filter((item) => item.id !== initialRecord.id);
          return [initialRecord, ...filtered];
        });

        if (initialRecord.status === "COMMITTED" && onCommitted) {
          await onCommitted();
        }
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setUploading(false);
      setUploadProgress(null);
    }
  };

  const onCommittedRef = useRef(onCommitted);
  onCommittedRef.current = onCommitted;

  const activePollKey = uploads
    .filter((u) => u.status === "PENDING" || u.status === "PARSED")
    .map((u) => u.id)
    .sort()
    .join(",");

  useEffect(() => {
    if (!activePollKey) {
      return;
    }

    const activeIds = activePollKey.split(",");
    let cancelled = false;
    let consecutiveErrors = 0;
    const MAX_POLL_ERRORS = 5;

    const timer = window.setInterval(() => {
      void (async () => {
        let newlyCommitted = false;
        let lastErr: unknown = null;
        const updatedMap = new Map<string, UploadRecord>();

        for (const id of activeIds) {
          try {
            const latest = await axhubApi.getUpload(id);
            updatedMap.set(id, latest);
            if (latest.status === "COMMITTED") {
              newlyCommitted = true;
            }
          } catch (err) {
            lastErr = err;
          }
        }

        if (cancelled) return;

        if (updatedMap.size === 0) {
          consecutiveErrors += 1;
          if (consecutiveErrors >= MAX_POLL_ERRORS) {
            window.clearInterval(timer);
            setErrorMsg(
              lastErr instanceof Error
                ? lastErr.message
                : tx("上传状态轮询失败", "Upload status polling failed")
            );
          }
          return;
        }

        consecutiveErrors = 0;
        setUploads((prev) =>
          prev.map((item) => updatedMap.get(item.id) ?? item)
        );

        if (newlyCommitted && onCommittedRef.current) {
          await onCommittedRef.current();
        }
      })();
    }, 1200);

    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [activePollKey, tx]);

  const refreshSingle = async (id: string) => {
    try {
      const latest = await axhubApi.getUpload(id);
      setUploads((prev) =>
        prev.map((item) => (item.id === id ? latest : item))
      );
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const renderUploadStatus = (rec: UploadRecord) => {
    if (rec.status === "PARSED") {
      return (
        <Badge variant="xblue" className="gap-1">
          <Loader2 className="h-3 w-3 animate-spin" />
          {tx("已解析", "Parsed")}
        </Badge>
      );
    }
    return <StatusBadge status={rec.status} />;
  };

  return (
    <Card className="p-4 space-y-4" data-testid="upload-dropzone-panel">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-3">
        <h2 className="text-sm font-semibold">
          {tx("双轨文件解析入湖", "Dual-Track File Ingestion")}
        </h2>
        <Badge variant="outline">
          CSV · XLSX · DOCX · PDF · JSON · PARQUET · LOG
        </Badge>
      </div>

      {errorMsg && (
        <div
          className="rounded border border-red-500/30 bg-red-500/5 px-3 py-2 text-xs flex items-center justify-between"
          data-testid="upload-error-banner"
        >
          <span className="text-red-600 dark:text-red-400">{errorMsg}</span>
          <button
            type="button"
            className="text-muted-foreground hover:text-foreground cursor-pointer"
            onClick={() => setErrorMsg(null)}
          >
            {tx("关闭", "Dismiss")}
          </button>
        </div>
      )}

      {/* Upload Options */}
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-6 gap-3 text-xs items-start">
        <div className="space-y-1">
          <label className="text-muted-foreground block">
            {tx("解析模式", "Parser Mode")}
          </label>
          <Select
            value={parserEngine}
            disabled={!canSync}
            onChange={(e) => setParserEngine(e.target.value as ParserEngine)}
            className="w-full"
            aria-label={tx("解析模式", "Parser Mode")}
            data-testid="axhub-parser-engine-select"
          >
            {PARSER_ENGINE_OPTIONS.map((engine) => (
              <option key={engine} value={engine}>
                {translateV7StudioGraphEnum(engine, locale)}
              </option>
            ))}
          </Select>
        </div>

        <div className="space-y-1">
          <label className="text-muted-foreground block">
            {tx("数据集前缀", "Dataset Prefix")}
          </label>
          <Input
            value={datasetPrefix}
            disabled={!canSync}
            onChange={(e) => setDatasetPrefix(e.target.value)}
            placeholder="vr"
            data-testid="upload-prefix-input"
          />
        </div>

        <div className="space-y-1">
          <label className="text-muted-foreground block">
            {tx("异构分表字段", "Split-By Field")}
          </label>
          <Input
            value={splitBy}
            disabled={!canSync}
            onChange={(e) => setSplitBy(e.target.value)}
            placeholder="AUTO / api_code"
            data-testid="upload-split-by-input"
          />
        </div>

        <div className="space-y-1">
          <label className="text-muted-foreground block">
            {tx("日志格式", "Log Format")}
          </label>
          <Select
            value={logFormat}
            disabled={!canSync}
            onChange={(e) => setLogFormat(e.target.value)}
            className="w-full"
            data-testid="upload-log-format-select"
          >
            <option value="">{tx("自动识别", "Auto-detect")}</option>
            <option value="jsonl">JSON Lines / NDJSON</option>
            <option value="nginx_combined">Nginx Combined</option>
            <option value="log4j_default">Log4j</option>
            <option value="syslog_rfc3164">RFC 3164 Syslog</option>
            <option value="custom_regex">
              {tx("自定义命名正则", "Custom Named Regex")}
            </option>
          </Select>
          {logFormat === "custom_regex" && (
            <Input
              value={customLogRegex}
              disabled={!canSync}
              onChange={(e) => setCustomLogRegex(e.target.value)}
              placeholder="(?P<ts>\\S+) (?P<level>\\w+) (?P<msg>.*)"
              className="mt-1 font-mono-tech text-[11px]"
              data-testid="upload-custom-regex-input"
            />
          )}
        </div>

        <div className="space-y-1">
          <span className="text-muted-foreground block">
            {tx("入湖去向", "Destinations")}
          </span>
          <div className="flex flex-col justify-center gap-1.5 min-h-8">
            <label className="inline-flex items-center gap-2 cursor-pointer">
              <input
                type="checkbox"
                checked={toDatasets}
                disabled={!canSync}
                onChange={(e) => setToDatasets(e.target.checked)}
                data-testid="upload-to-datasets"
              />
              <span>{tx("写入结构化数据集", "Create Lake Datasets")}</span>
            </label>
            <label className="inline-flex items-center gap-2 cursor-pointer">
              <input
                type="checkbox"
                checked={toKnowledge}
                disabled={!canSync}
                onChange={(e) => setToKnowledge(e.target.checked)}
                data-testid="upload-to-knowledge"
              />
              <span>{tx("写入超图知识库", "Ingest Knowledge Graph")}</span>
            </label>
          </div>
        </div>

        <div className="space-y-1">
          <span className="text-muted-foreground block">
            {tx("解析选项", "Parser Options")}
          </span>
          <div className="flex flex-col justify-center gap-1.5 min-h-8">
            <label className="inline-flex items-center gap-2 cursor-pointer">
              <input
                type="checkbox"
                checked={parseNestedJson}
                disabled={!canSync}
                onChange={(e) => setParseNestedJson(e.target.checked)}
                data-testid="upload-parse-nested-json"
              />
              <span>
                {tx("展开字符串化 JSON", "Unpack Stringified JSON")}
              </span>
            </label>
            <label className="inline-flex items-center gap-2 cursor-pointer">
              <input
                type="checkbox"
                checked={jsonExplode}
                disabled={!canSync}
                onChange={(e) => setJsonExplode(e.target.checked)}
              />
              <span>{tx("嵌套数组拆分子表", "Explode Nested Arrays")}</span>
            </label>
            <label className="inline-flex items-center gap-2 cursor-pointer">
              <input
                type="checkbox"
                checked={ocrEnabled}
                disabled={!canSync}
                onChange={(e) => setOcrEnabled(e.target.checked)}
              />
              <span>{tx("启用光学字符识别", "Enable OCR")}</span>
            </label>
          </div>
        </div>
      </div>

      {/* Dry-Run Preview Action Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <span className="text-[11px] text-muted-foreground">
          {tx(
            "多接口混合 JSONL/LOG 日志可设置分表字段（如 api_code）或留空自动识别，建议先试解析预览拆表结构与敏感列。",
            "For heterogeneous API JSONL/LOG files, set a split field (e.g. api_code) or leave empty for auto-detection. Preview split schemas & PII before ingesting."
          )}
        </span>
        <div className="flex items-center gap-2">
          <input
            ref={previewFileInputRef}
            type="file"
            disabled={!canSync}
            className="hidden"
            onChange={(e) => {
              const f = e.target.files?.[0];
              if (f) {
                void handlePreviewFile(f);
                e.target.value = "";
              }
            }}
            data-testid="upload-preview-file-input"
          />
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={!canSync || previewing}
            onClick={() => previewFileInputRef.current?.click()}
            data-testid="upload-preview-btn"
          >
            {previewing ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Eye className="h-3.5 w-3.5" />
            )}
            {previewing
              ? tx("试解析中…", "Previewing…")
              : tx("试解析预览（不入湖）", "Dry-Run Parse Preview")}
          </Button>
          {previewFile && previewResult && (
            <Button
              type="button"
              variant="primary"
              size="sm"
              disabled={!canSync || uploading}
              onClick={() => void handleFiles([previewFile])}
              data-testid="upload-confirm-preview-btn"
            >
              <Upload className="h-3.5 w-3.5" />
              {tx("按当前配置正式入湖", "Ingest Previewed File")}
            </Button>
          )}
        </div>
      </div>

      {previewResult && (
        <div
          className="rounded-md border border-xblue/30 bg-xblue-soft/15 p-3 space-y-2.5 text-xs"
          data-testid="upload-preview-result"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-semibold text-foreground">
                {tx("试解析结果", "Parse Preview")}:{" "}
                {previewFile?.name ?? previewResult.title}
              </span>
              <Badge variant="xblue">
                {fmtNum(previewResult.tables.length, 0)}{" "}
                {tx("张数据表", "Tables")}
              </Badge>
              <Badge
                variant="outline"
                className="gap-1 font-mono-tech"
                data-testid="axhub-parser-engine-badge"
              >
                <Cpu className="h-3 w-3 text-xblue" />
                {translateV7StudioGraphEnum(
                  previewResult.engine || parserEngine,
                  locale
                )}
              </Badge>
              {previewFile && (
                <span className="font-mono-tech text-[11px] text-muted-foreground">
                  {formatBytes(previewFile.size)}
                </span>
              )}
            </div>
            <button
              type="button"
              className="text-[11px] text-muted-foreground hover:text-foreground cursor-pointer"
              onClick={() => {
                setPreviewResult(null);
                setPreviewFile(null);
              }}
            >
              {tx("收起预览", "Close Preview")}
            </button>
          </div>
          {previewResult.warnings.length > 0 && (
            <div className="text-[11px] text-amber-600 dark:text-amber-400 space-y-0.5">
              {previewResult.warnings.map((w, idx) => (
                <div key={idx}>
                  • [{w.code}] {w.detail}
                </div>
              ))}
            </div>
          )}
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-2 max-h-60 overflow-y-auto pr-1">
            {previewResult.tables.map((tbl) => {
              const piiCols = tbl.columns.filter(
                (c) => c.pii_category && c.pii_category !== "NONE"
              );
              const shortLabel = tbl.table_name.includes("__")
                ? tbl.table_name.split("__").slice(1).join("__")
                : tbl.table_name;
              return (
                <div
                  key={tbl.table_name}
                  className="rounded border border-border bg-background p-2 space-y-1"
                >
                  <div className="flex items-center justify-between gap-1">
                    <span
                      className="font-mono-tech font-medium truncate"
                      title={tbl.table_name}
                    >
                      {shortLabel}
                    </span>
                    <Badge variant="outline">
                      {fmtNum(tbl.row_count, 0)} {tx("行", "rows")}
                    </Badge>
                  </div>
                  <div className="text-[11px] text-muted-foreground">
                    {fmtNum(tbl.columns.length, 0)} {tx("列", "cols")}
                    {piiCols.length > 0 && (
                      <span className="ml-2 inline-flex items-center gap-0.5 text-amber-600 dark:text-amber-400">
                        <ShieldAlert className="h-3 w-3" />
                        {piiCols.length} {tx("敏感列", "PII")}
                      </span>
                    )}
                  </div>
                  <div className="flex flex-wrap gap-1 pt-0.5">
                    {tbl.columns.slice(0, 6).map((col) => (
                      <span
                        key={col.name}
                        className="rounded bg-muted px-1 py-0.5 font-mono-tech text-[10px]"
                      >
                        {col.name}:{col.data_type}
                      </span>
                    ))}
                    {tbl.columns.length > 6 && (
                      <span className="text-[10px] text-muted-foreground">
                        +{tbl.columns.length - 6}
                      </span>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
          {previewResult.markdown && previewResult.markdown.trim().length > 0 && (
            <div
              className="rounded-md border border-border bg-background p-2.5 space-y-1.5"
              data-testid="axhub-markdown-preview"
            >
              <div className="flex items-center justify-between gap-2 border-b border-border/70 pb-1.5">
                <span className="font-semibold text-[11px] text-foreground">
                  {tx("公式与表格还原预览", "Formula & Table Preview")}
                </span>
                <button
                  type="button"
                  onClick={() => setPreviewMarkdownRaw((v) => !v)}
                  className="text-[11px] text-xblue hover:underline cursor-pointer"
                >
                  {previewMarkdownRaw
                    ? tx("排版视图", "Rendered")
                    : tx("源码视图", "Markdown")}
                </button>
              </div>
              {previewMarkdownRaw ? (
                <pre className="max-h-52 overflow-auto font-mono-tech text-[11px] leading-relaxed whitespace-pre-wrap text-foreground/90">
                  {previewResult.markdown}
                </pre>
              ) : (
                <div className="max-h-52 overflow-auto prose prose-xs dark:prose-invert max-w-none text-xs leading-relaxed [&_table]:w-full [&_table]:border-collapse [&_th]:border [&_th]:border-border [&_th]:bg-muted/30 [&_th]:px-2 [&_th]:py-1 [&_td]:border [&_td]:border-border [&_td]:px-2 [&_td]:py-1">
                  <ReactMarkdown>{previewResult.markdown}</ReactMarkdown>
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* Dropzone */}
      <div
        onDragEnter={(e) => {
          e.preventDefault();
          if (!canSync) return;
          dragDepthRef.current += 1;
          setDragging(true);
        }}
        onDragOver={(e) => {
          e.preventDefault();
          if (!canSync) return;
          e.dataTransfer.dropEffect = "copy";
        }}
        onDragLeave={(e) => {
          e.preventDefault();
          dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
          if (
            dragDepthRef.current === 0 ||
            !e.currentTarget.contains(e.relatedTarget as Node | null)
          ) {
            dragDepthRef.current = 0;
            setDragging(false);
          }
        }}
        onDrop={(e) => {
          e.preventDefault();
          dragDepthRef.current = 0;
          setDragging(false);
          if (!canSync) return;
          if (e.dataTransfer.files.length > 0) {
            void handleFiles(e.dataTransfer.files);
          }
        }}
        onClick={() => {
          if (canSync) fileInputRef.current?.click();
        }}
        className={`rounded-md border-2 border-dashed p-8 text-center transition-colors ${
          !canSync
            ? "border-border bg-muted/20 opacity-60 cursor-not-allowed"
            : dragging
              ? "border-xblue bg-xblue-soft/30 cursor-copy"
              : "border-border hover:border-foreground/40 bg-muted/20 cursor-pointer"
        }`}
        data-testid="upload-dropzone"
      >
        <input
          ref={fileInputRef}
          type="file"
          multiple
          disabled={!canSync}
          className="hidden"
          onChange={(e) => {
            if (e.target.files) {
              void handleFiles(e.target.files);
              e.target.value = "";
            }
          }}
          data-testid="upload-file-input"
        />
        <FileUp className="h-6 w-6 mx-auto text-xblue mb-2" />
        <div className="text-xs font-medium">
          {uploading ? (
            tx("上传解析中…", "Uploading & parsing…")
          ) : (
            <>
              {tx("拖拽文件至此，或", "Drop files here, or ")}
              <span className="text-xblue underline underline-offset-2">
                {tx("浏览本地文件", "browse local files")}
              </span>
            </>
          )}
        </div>
        <div className="text-[11px] text-muted-foreground mt-1">
          {tx(
            "支持 10GB+ 超大 CSV/JSON/Parquet 自动分片流式上传 · SHA-256 自动去重",
            "Supports 10GB+ CSV/JSON/Parquet via automatic chunked streaming · SHA-256 dedup"
          )}
        </div>
        {uploadProgress && (
          <div
            className="mt-3 max-w-md mx-auto space-y-1 text-left"
            data-testid="upload-chunk-progress"
          >
            <div className="flex items-center justify-between text-[11px] font-mono-tech">
              <span className="truncate max-w-[60%]">
                {uploadProgress.filename}
              </span>
              <span>
                {uploadProgress.phase === "assembling"
                  ? tx("服务端合片校验中…", "Assembling on server…")
                  : `${Math.round(
                      (uploadProgress.uploadedBytes /
                        Math.max(1, uploadProgress.totalBytes)) *
                        100
                    )}% · ${formatBytes(uploadProgress.uploadedBytes)} / ${formatBytes(
                      uploadProgress.totalBytes
                    )} (${uploadProgress.currentPart}/${uploadProgress.totalParts})`}
              </span>
            </div>
            <div className="h-1.5 w-full rounded-full bg-muted overflow-hidden">
              <div
                className="h-full bg-xblue transition-all duration-150"
                style={{
                  width: `${Math.min(
                    100,
                    Math.round(
                      (uploadProgress.uploadedBytes /
                        Math.max(1, uploadProgress.totalBytes)) *
                        100
                    )
                  )}%`,
                }}
              />
            </div>
          </div>
        )}
      </div>

      {/* Upload Records */}
      {uploads.length === 0 ? (
        <div className="rounded-md border border-dashed border-border/80 py-6 text-center text-xs text-muted-foreground">
          {tx(
            "尚无本次会话文件入湖记录；上传后将在此展示解析表与文档关联状态",
            "No uploads in this session yet; parsed datasets and documents will appear here"
          )}
        </div>
      ) : (
        <div className="space-y-2" data-testid="upload-records-list">
          <div className="text-xs font-medium">
            {tx("入湖任务记录", "Upload Tasks")} ({fmtNum(uploads.length, 0)})
          </div>
          {uploads.map((rec) => (
            <div
              key={rec.id}
              className="rounded border border-border p-3 text-xs space-y-2 bg-background"
              data-testid={`upload-record-${rec.filename}`}
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-medium">{rec.filename}</span>
                  <span className="font-mono-tech text-muted-foreground">
                    {formatBytes(rec.size_bytes)} · {rec.sha256.slice(0, 10)}
                  </span>
                  {dedupFlags[rec.id] && (
                    <Badge variant="outline">
                      {tx("幂等复用", "Deduplicated")}
                    </Badge>
                  )}
                  {engineByUploadId[rec.id] && (
                    <Badge variant="neutral" className="font-mono-tech">
                      {translateV7StudioGraphEnum(
                        engineByUploadId[rec.id],
                        locale
                      )}
                    </Badge>
                  )}
                </div>

                <div className="flex items-center gap-2">
                  {renderUploadStatus(rec)}
                  {rec.error_code && (
                    <Badge variant="danger">{tEnum(rec.error_code)}</Badge>
                  )}
                  <span className="font-mono-tech text-[11px] text-muted-foreground">
                    {fmtTime(rec.created_at, true)}
                  </span>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    onClick={() => void refreshSingle(rec.id)}
                    aria-label={tx("刷新", "Refresh")}
                  >
                    <RefreshCw className="h-3 w-3" />
                  </Button>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-3 text-[11px] text-muted-foreground">
                <span className="inline-flex items-center gap-1">
                  <Database className="h-3 w-3 text-xblue" />
                  {tx("数据集", "Datasets")} ({fmtNum(rec.dataset_ids.length, 0)}
                  ):
                  {rec.dataset_ids.length === 0 ? (
                    <span>-</span>
                  ) : (
                    rec.dataset_ids.map((dsId) => (
                      <button
                        key={dsId}
                        type="button"
                        onClick={() => onSelectDatasetId?.(dsId)}
                        className="font-mono-tech text-xblue underline cursor-pointer ml-1"
                      >
                        {dsId.slice(0, 8)}
                      </button>
                    ))
                  )}
                </span>

                <span className="inline-flex items-center gap-1">
                  <FileText className="h-3 w-3 text-xblue" />
                  {tx("知识文档", "Document")}:{" "}
                  <span className="font-mono-tech text-foreground">
                    {rec.doc_id ? rec.doc_id.slice(0, 8) : "-"}
                  </span>
                </span>
              </div>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}

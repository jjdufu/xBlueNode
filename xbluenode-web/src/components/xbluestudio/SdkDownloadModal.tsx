import { useCallback, useEffect, useState } from "react";
import { Check, Code2, Copy, Download, RefreshCw } from "lucide-react";
import { useI18n } from "@/i18n";
import { xblueApi, type TypedSdkCodeResponse } from "@/lib/api/xblue";
import { copyTextToClipboard } from "@/lib/utils";
import {
  Badge,
  Button,
  Card,
  Modal,
  SegmentedControl,
} from "@/components/ui/primitives";

type SdkLanguage = "typescript" | "python";

export interface SdkDownloadModalProps {
  open: boolean;
  subgraphSlug: string;
  onClose: () => void;
}

export function SdkDownloadModal({
  open,
  subgraphSlug,
  onClose,
}: SdkDownloadModalProps) {
  const { tx } = useI18n();
  const [lang, setLang] = useState<SdkLanguage>("typescript");
  const [sdkResp, setSdkResp] = useState<TypedSdkCodeResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [copied, setCopied] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const loadSdk = useCallback(
    async (targetLang: SdkLanguage) => {
      setLoading(true);
      setErrorMsg(null);
      try {
        const res = await xblueApi.downloadTypedSdk(subgraphSlug, targetLang);
        setSdkResp(res);
      } catch (err) {
        setErrorMsg(
          err instanceof Error
            ? err.message
            : tx("生成客户端失败", "Failed to generate SDK")
        );
      } finally {
        setLoading(false);
      }
    },
    [subgraphSlug, tx]
  );

  useEffect(() => {
    if (!open) return;
    setCopied(false);
    void loadSdk(lang);
  }, [lang, loadSdk, open]);

  const handleCopy = async () => {
    if (!sdkResp?.code) return;
    if (await copyTextToClipboard(sdkResp.code)) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    }
  };

  const handleDownload = () => {
    if (!sdkResp?.code) return;
    const defaultName =
      lang === "typescript"
        ? `${subgraphSlug}-client.ts`
        : `${subgraphSlug}_client.py`;
    const filename = sdkResp.filename || defaultName;
    const mime =
      lang === "typescript"
        ? "text/typescript;charset=utf-8"
        : "text/x-python;charset=utf-8";
    const blob = new Blob([sdkResp.code], { type: mime });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = filename;
    document.body.appendChild(anchor);
    anchor.click();
    document.body.removeChild(anchor);
    URL.revokeObjectURL(url);
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      maxWidthClass="max-w-3xl"
      testId="sdk-download-modal"
      closeTestId="close-sdk-modal-btn"
      title={
        <div className="flex items-center gap-2">
          <Code2 className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("强类型客户端 SDK", "Typed Client SDK")}</span>
          <Badge variant="outline" className="font-mono-tech">
            {subgraphSlug}
          </Badge>
          {sdkResp?.filename && (
            <Badge
              variant="xblue"
              data-testid="sdk-filename-badge"
              className="font-mono-tech"
            >
              {sdkResp.filename}
            </Badge>
          )}
        </div>
      }
      footer={
        <>
          <Button
            type="button"
            variant="outline"
            data-testid="sdk-copy-btn"
            disabled={!sdkResp?.code}
            onClick={() => void handleCopy()}
          >
            {copied ? (
              <Check className="h-3.5 w-3.5 text-emerald-600" />
            ) : (
              <Copy className="h-3.5 w-3.5" />
            )}
            {copied ? tx("已复制", "Copied") : tx("复制代码", "Copy")}
          </Button>
          <Button
            type="button"
            data-testid="sdk-download-btn"
            disabled={!sdkResp?.code}
            onClick={handleDownload}
          >
            <Download className="h-3.5 w-3.5" />
            {tx("下载文件", "Download")}
          </Button>
        </>
      }
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <SegmentedControl<SdkLanguage>
          value={lang}
          onChange={setLang}
          items={[
            {
              key: "typescript",
              label: "TypeScript",
              testId: "sdk-lang-typescript",
            },
            {
              key: "python",
              label: "Python",
              testId: "sdk-lang-python",
            },
          ]}
        />

        <Button
          type="button"
          variant="ghost"
          size="sm"
          disabled={loading}
          onClick={() => void loadSdk(lang)}
          data-testid="sdk-refresh-btn"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
          {tx("刷新", "Refresh")}
        </Button>
      </div>

      {errorMsg && (
        <div
          data-testid="sdk-error-banner"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {loading && !sdkResp ? (
        <Card className="p-10 text-center text-xs text-muted-foreground">
          {tx("编译客户端契约中…", "Generating typed SDK…")}
        </Card>
      ) : (
        <div className="rounded-md border border-border bg-muted/35 overflow-hidden">
          <pre
            data-testid="sdk-code-preview"
            className="max-h-[420px] overflow-auto p-3.5 font-mono-tech text-[11px] leading-relaxed text-foreground"
          >
            {sdkResp?.code ?? ""}
          </pre>
        </div>
      )}
    </Modal>
  );
}

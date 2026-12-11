import { useCallback, useEffect, useState } from "react";
import { useNavigate } from "react-router";
import {
  ArrowRight,
  Check,
  Copy,
  GitFork,
  Link2,
  RefreshCw,
  Wand2,
} from "lucide-react";
import { useI18n } from "@/i18n";
import {
  axhubApi,
  type Dataset,
  type DecomposePreviewResponse,
} from "@/lib/api/axhub";
import { copyTextToClipboard } from "@/lib/utils";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Modal,
  NumberInput,
} from "@/components/ui/primitives";

export interface WideTableDecomposeModalProps {
  open: boolean;
  dataset: Dataset | null;
  onClose: () => void;
}

export function WideTableDecomposeModal({
  open,
  dataset,
  onClose,
}: WideTableDecomposeModalProps) {
  const { tx, tEnum, fmtNum } = useI18n();
  const navigate = useNavigate();

  const [sampleRows, setSampleRows] = useState(500);
  const [purityPct, setPurityPct] = useState(92);
  const [preview, setPreview] = useState<DecomposePreviewResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [copiedEntity, setCopiedEntity] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const runDecompose = useCallback(async () => {
    if (!dataset) return;
    setLoading(true);
    setErrorMsg(null);
    try {
      const res = await axhubApi.decomposeDatasetPreview(dataset.id, {
        sample_rows: sampleRows,
        purity_threshold: Math.min(1, Math.max(0.5, purityPct / 100)),
      });
      setPreview(res);
    } catch (err) {
      setErrorMsg(
        err instanceof Error
          ? err.message
          : tx("宽表拆分预检失败", "Decompose preview failed")
      );
    } finally {
      setLoading(false);
    }
  }, [dataset, purityPct, sampleRows, tx]);

  useEffect(() => {
    if (!open || !dataset) return;
    setCopiedEntity(null);
    void runDecompose();
  }, [dataset, open, runDecompose]);

  const handleCopySql = async (entityName: string, sql: string) => {
    if (await copyTextToClipboard(sql)) {
      setCopiedEntity(entityName);
      window.setTimeout(() => {
        setCopiedEntity((prev) => (prev === entityName ? null : prev));
      }, 1600);
    }
  };

  const handleJumpTransform = (sql: string) => {
    if (!dataset) return;
    void copyTextToClipboard(sql);
    onClose();
    navigate(
      `/analytics?tab=transform&dataset=${encodeURIComponent(dataset.id)}`
    );
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      maxWidthClass="max-w-3xl"
      testId="wide-table-decompose-modal"
      closeTestId="close-decompose-modal-btn"
      title={
        <div className="flex items-center gap-2">
          <GitFork className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("宽表规范化拆分", "Wide-Table Decompose")}</span>
          {dataset && (
            <Badge variant="outline" className="font-mono-tech">
              {dataset.name}
            </Badge>
          )}
        </div>
      }
      footer={
        <Button type="button" onClick={onClose}>
          {tx("关闭", "Close")}
        </Button>
      }
    >
      <div className="flex flex-wrap items-end justify-between gap-3 rounded-md border border-border bg-muted/25 p-3">
        <div className="flex flex-wrap items-center gap-3">
          <div className="w-36 space-y-1">
            <label className="block text-[11px] text-muted-foreground">
              {tx("采样行数", "Sample Rows")}
            </label>
            <NumberInput
              min={50}
              max={10000}
              step={100}
              value={sampleRows}
              onChange={setSampleRows}
              data-testid="decompose-sample-rows-input"
            />
          </div>
          <div className="w-36 space-y-1">
            <label className="block text-[11px] text-muted-foreground">
              {tx("函数纯度 (%)", "Purity (%)")}
            </label>
            <NumberInput
              min={50}
              max={100}
              step={1}
              value={purityPct}
              onChange={setPurityPct}
              data-testid="decompose-purity-input"
            />
          </div>
          {preview && (
            <div className="flex items-center gap-1.5 pt-4">
              <Badge variant="neutral" className="font-mono-tech">
                {tx(
                  `${fmtNum(preview.sampled_rows, 0)} 行 · ${preview.total_columns} 列`,
                  `${fmtNum(preview.sampled_rows, 0)} rows · ${preview.total_columns} cols`
                )}
              </Badge>
            </div>
          )}
        </div>

        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={loading}
          onClick={() => void runDecompose()}
          data-testid="decompose-rerun-btn"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
          {loading ? tx("分析中…", "Analyzing…") : tx("重新分析", "Analyze")}
        </Button>
      </div>

      {errorMsg && (
        <div
          data-testid="decompose-error-banner"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {loading && !preview ? (
        <Card className="p-8 text-center text-xs text-muted-foreground">
          {tx("探测函数依赖与主外键纯度中…", "Profiling functional dependencies…")}
        </Card>
      ) : preview ? (
        <div className="space-y-4">
          <div className="space-y-2.5" data-testid="decompose-entities-list">
            <div className="font-semibold">
              {tx("建议拆分实体", "Suggested Entities")} (
              {preview.suggested_entities.length})
            </div>
            {preview.suggested_entities.length === 0 ? (
              <EmptyState
                title={tx("当前宽表无需拆分", "No normalized entities detected")}
                className="py-6"
              />
            ) : (
              preview.suggested_entities.map((ent) => (
                <Card
                  key={ent.entity_name}
                  data-testid={`decompose-entity-${ent.entity_name}`}
                  className="p-3 space-y-2"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-mono-tech font-semibold text-sm">
                        {ent.entity_name}
                      </span>
                      <Badge
                        variant={
                          ent.tier === "STATIC_FACT" ? "xblue" : "outline"
                        }
                      >
                        {tEnum(ent.tier)}
                      </Badge>
                      <Badge variant="neutral" className="font-mono-tech">
                        PK: {ent.key_column}
                      </Badge>
                      <Badge variant="success" className="font-mono-tech">
                        {tx("纯度", "Purity")}{" "}
                        {(ent.functional_purity * 100).toFixed(1)}%
                      </Badge>
                      <span className="text-[11px] font-mono-tech text-muted-foreground">
                        {tx("基数", "Distinct")} {fmtNum(ent.distinct_keys, 0)}
                      </span>
                    </div>

                    <div className="flex items-center gap-1.5">
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        data-testid={`decompose-copy-sql-${ent.entity_name}`}
                        onClick={() =>
                          void handleCopySql(ent.entity_name, ent.derived_sql)
                        }
                      >
                        {copiedEntity === ent.entity_name ? (
                          <Check className="h-3 w-3 text-emerald-600" />
                        ) : (
                          <Copy className="h-3 w-3" />
                        )}
                        {copiedEntity === ent.entity_name
                          ? tx("已复制", "Copied")
                          : tx("复制 SQL", "Copy SQL")}
                      </Button>
                      <Button
                        type="button"
                        size="sm"
                        data-testid={`decompose-jump-sql-${ent.entity_name}`}
                        onClick={() => handleJumpTransform(ent.derived_sql)}
                      >
                        <Wand2 className="h-3 w-3" />
                        {tx("派生建模", "Transform")}
                      </Button>
                    </div>
                  </div>

                  <div className="flex flex-wrap gap-1">
                    {ent.columns.map((col) => (
                      <span
                        key={col}
                        className="rounded border border-border bg-muted/40 px-1.5 py-0.5 font-mono-tech text-[10px]"
                      >
                        {col}
                      </span>
                    ))}
                  </div>

                  <pre className="rounded border border-border bg-muted/30 p-2 font-mono-tech text-[11px] overflow-x-auto">
                    {ent.derived_sql}
                  </pre>
                </Card>
              ))
            )}
          </div>

          {preview.suggested_links.length > 0 && (
            <Card className="p-3 space-y-2" data-testid="decompose-links-card">
              <div className="flex items-center gap-1.5 font-semibold">
                <Link2 className="h-3.5 w-3.5 text-xblue" />
                <span>
                  {tx("外键关联关系", "Foreign-Key Links")} (
                  {preview.suggested_links.length})
                </span>
              </div>
              <div className="space-y-1.5">
                {preview.suggested_links.map((lk, idx) => (
                  <div
                    key={`${lk.link_name}-${idx}`}
                    data-testid={`decompose-link-row-${idx}`}
                    className="flex flex-wrap items-center justify-between gap-2 rounded border border-border bg-muted/15 px-2.5 py-1.5 font-mono-tech text-[11px]"
                  >
                    <div className="flex items-center gap-1.5">
                      <Badge variant="xblue">{lk.link_name}</Badge>
                      <span>{lk.src_entity}</span>
                      <ArrowRight className="h-3 w-3 text-muted-foreground" />
                      <span>{lk.dst_entity}</span>
                    </div>
                    <span className="text-muted-foreground">
                      {lk.fk_column} → {lk.src_key_column}
                    </span>
                  </div>
                ))}
              </div>
            </Card>
          )}
        </div>
      ) : null}
    </Modal>
  );
}

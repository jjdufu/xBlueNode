import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Ban,
  CheckCircle2,
  Download,
  Globe,
  Link2,
  Plus,
  RefreshCw,
  Share2,
  Unlink,
  Upload,
} from "lucide-react";
import {
  listSharedRegistry,
  listSharedSubscriptions,
  publishSharedListing,
  subscribeSharedListing,
  unsubscribeSharedListing,
  updateSharedListingStatus,
  type SharedListingRecord,
  type SharedSubscriptionRecord,
} from "@/lib/api/axops";
import type { SharedAssetKind, SharedVisibility } from "@/lib/api/enums";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  Modal,
  Select,
  Tabs,
  Textarea,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import { usePrincipal } from "@/lib/permissions";
import { PackExportModal, type PackModalMode } from "./PackExportModal";

export interface CapabilityRegistryPanelProps {
  readonly canManageOps: boolean;
}

const ASSET_KINDS: readonly SharedAssetKind[] = [
  "APP_PACK",
  "LIVE_AGENT",
  "KNOWLEDGE_BASE",
];

const VISIBILITY_SCOPES: readonly SharedVisibility[] = ["TENANT", "PLATFORM"];

export function CapabilityRegistryPanel({
  canManageOps,
}: CapabilityRegistryPanelProps) {
  const { tx, tEnum, fmtTime } = useI18n();
  const { can } = usePrincipal();
  const canWrite = canManageOps && can("OPS_ADMIN");

  const [scope, setScope] = useState<SharedVisibility>("TENANT");
  const [listings, setListings] = useState<SharedListingRecord[]>([]);
  const [subscriptions, setSubscriptions] = useState<
    SharedSubscriptionRecord[]
  >([]);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [noticeMsg, setNoticeMsg] = useState<string | null>(null);

  // Publish modal state
  const [publishOpen, setPublishOpen] = useState(false);
  const [pubSlug, setPubSlug] = useState("");
  const [pubTitle, setPubTitle] = useState("");
  const [pubKind, setPubKind] = useState<SharedAssetKind>("APP_PACK");
  const [pubTargetRef, setPubTargetRef] = useState("main");
  const [pubVisibility, setPubVisibility] =
    useState<SharedVisibility>("TENANT");
  const [pubSummary, setPubSummary] = useState("");
  const [publishing, setPublishing] = useState(false);

  // Pack Export / Import modal state
  const [packModalOpen, setPackModalOpen] = useState(false);
  const [packModalMode, setPackModalMode] = useState<PackModalMode>("export");

  const loadRegistry = useCallback(async () => {
    setLoading(true);
    setErrorMsg(null);
    try {
      const [regRes, subRes] = await Promise.all([
        listSharedRegistry(scope),
        listSharedSubscriptions().catch(() => ({
          items: [] as SharedSubscriptionRecord[],
        })),
      ]);
      setListings(Array.isArray(regRes?.items) ? regRes.items : []);
      setSubscriptions(Array.isArray(subRes?.items) ? subRes.items : []);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [scope]);

  useEffect(() => {
    void loadRegistry();
  }, [loadRegistry]);

  const subscriptionByListingId = useMemo(() => {
    const map = new Map<string, SharedSubscriptionRecord>();
    for (const sub of subscriptions) {
      map.set(sub.listing_id, sub);
    }
    return map;
  }, [subscriptions]);

  const handlePublish = async () => {
    if (!pubSlug.trim() || !pubTitle.trim() || !pubTargetRef.trim()) return;
    setPublishing(true);
    setErrorMsg(null);
    try {
      const created = await publishSharedListing({
        slug: pubSlug.trim(),
        asset_kind: pubKind,
        target_ref: pubTargetRef.trim(),
        visibility: pubVisibility,
        title: pubTitle.trim(),
        summary: pubSummary.trim(),
      });
      setPublishOpen(false);
      setPubSlug("");
      setPubTitle("");
      setPubSummary("");
      setNoticeMsg(
        tx(`已上架共享能力 ${created.title}`, `Published ${created.title}`)
      );
      if (pubVisibility !== scope) {
        setScope(pubVisibility);
      } else {
        await loadRegistry();
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setPublishing(false);
    }
  };

  const handleStatusToggle = async (
    item: SharedListingRecord,
    nextStatus: "SUSPENDED" | "APPROVED"
  ) => {
    setBusyId(item.id);
    setErrorMsg(null);
    try {
      await updateSharedListingStatus(item.id, nextStatus);
      setNoticeMsg(
        nextStatus === "SUSPENDED"
          ? tx(`已下架熔断 ${item.title}`, `Suspended ${item.title}`)
          : tx(`已恢复上架 ${item.title}`, `Approved ${item.title}`)
      );
      await loadRegistry();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const handleSubscribe = async (item: SharedListingRecord) => {
    setBusyId(item.id);
    setErrorMsg(null);
    try {
      await subscribeSharedListing(item.id, { alias_slug: item.slug });
      setNoticeMsg(
        tx(`已订阅能力 ${item.title}`, `Subscribed to ${item.title}`)
      );
      await loadRegistry();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const handleUnsubscribe = async (sub: SharedSubscriptionRecord) => {
    setBusyId(sub.id);
    setErrorMsg(null);
    try {
      await unsubscribeSharedListing(sub.id);
      setNoticeMsg(
        tx(`已取消订阅 ${sub.alias_slug}`, `Unsubscribed ${sub.alias_slug}`)
      );
      await loadRegistry();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div className="space-y-4" data-testid="axops-capability-registry-panel">
      {errorMsg && (
        <div
          role="alert"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3.5 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {noticeMsg && (
        <div
          data-testid="axops-registry-notice"
          className="rounded-md border border-xblue/35 bg-xblue-soft px-3.5 py-2 text-xs text-xblue"
        >
          {noticeMsg}
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-3">
        <Tabs<SharedVisibility>
          value={scope}
          onChange={setScope}
          items={[
            {
              key: "TENANT",
              label: tx("本租户共享", "Tenant Shared"),
              icon: <Share2 className="h-3.5 w-3.5" />,
              testId: "registry-scope-tab-TENANT",
            },
            {
              key: "PLATFORM",
              label: tx("跨租户共享", "Cross-Tenant"),
              icon: <Globe className="h-3.5 w-3.5" />,
              testId: "registry-scope-tab-PLATFORM",
            },
          ]}
        />

        <div className="flex flex-wrap items-center gap-2">
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => void loadRegistry()}
            disabled={loading}
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
            />
            {tx("刷新", "Refresh")}
          </Button>
          {canWrite && (
            <>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => {
                  setPackModalMode("export");
                  setPackModalOpen(true);
                }}
                data-testid="registry-open-pack-export-btn"
              >
                <Download className="h-3.5 w-3.5 text-xblue" />
                {tx("打包导出", "Export Pack")}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => {
                  setPackModalMode("import");
                  setPackModalOpen(true);
                }}
                data-testid="registry-open-pack-import-btn"
              >
                <Upload className="h-3.5 w-3.5 text-xblue" />
                {tx("离线导入", "Offline Import")}
              </Button>
              <Button
                type="button"
                size="sm"
                onClick={() => {
                  setPubVisibility(scope);
                  setPublishOpen(true);
                }}
                data-testid="open-publish-listing-btn"
              >
                <Plus className="h-3.5 w-3.5" />
                {tx("发布能力", "Publish")}
              </Button>
            </>
          )}
        </div>
      </div>

      {listings.length === 0 ? (
        <Card className="p-8">
          <EmptyState
            title={tx("当前分区暂无共享能力", "No shared capabilities in this scope")}
          />
        </Card>
      ) : (
        <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3">
          {listings.map((item) => {
            const sub = subscriptionByListingId.get(item.id);
            const isSuspended = item.review_status === "SUSPENDED";
            const isApproved = item.review_status === "APPROVED";
            return (
              <Card
                key={item.id}
                data-testid={`registry-listing-card-${item.slug}`}
                className="p-4 flex flex-col justify-between gap-3 text-xs"
              >
                <div className="space-y-2">
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <h3 className="text-sm font-semibold truncate">
                        {item.title}
                      </h3>
                      <div className="font-mono-tech text-[11px] text-muted-foreground truncate">
                        {item.slug} · v{item.target_version}
                      </div>
                    </div>
                    <Badge
                      variant={
                        isSuspended
                          ? "danger"
                          : isApproved
                            ? "success"
                            : "warning"
                      }
                      data-testid={`registry-status-badge-${item.slug}`}
                    >
                      {tEnum(item.review_status)}
                    </Badge>
                  </div>

                  <p className="text-muted-foreground leading-relaxed line-clamp-2">
                    {item.summary || item.target_ref}
                  </p>

                  <div className="flex flex-wrap items-center gap-1.5">
                    <Badge variant="xblue">{tEnum(item.asset_kind)}</Badge>
                    <Badge variant="outline">{tEnum(item.visibility)}</Badge>
                    <Badge variant="neutral" className="font-mono-tech">
                      {item.target_ref}
                    </Badge>
                  </div>
                </div>

                <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border pt-2.5">
                  <span className="font-mono-tech text-[10px] text-muted-foreground">
                    {fmtTime(item.updated_at)}
                  </span>

                  <div className="flex flex-wrap items-center gap-1.5">
                    {sub ? (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled={busyId !== null}
                        onClick={() => void handleUnsubscribe(sub)}
                        data-testid={`unsubscribe-listing-btn-${item.slug}`}
                      >
                        <Unlink className="h-3 w-3" />
                        {tx("取消订阅", "Unsubscribe")}
                      </Button>
                    ) : (
                      <Button
                        type="button"
                        variant="primary"
                        size="sm"
                        disabled={busyId !== null || isSuspended}
                        onClick={() => void handleSubscribe(item)}
                        data-testid={`subscribe-listing-btn-${item.slug}`}
                      >
                        <Link2 className="h-3 w-3" />
                        {tx("订阅挂载", "Subscribe")}
                      </Button>
                    )}

                    {canWrite &&
                      (isSuspended ? (
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          disabled={busyId !== null}
                          onClick={() =>
                            void handleStatusToggle(item, "APPROVED")
                          }
                          data-testid={`approve-listing-btn-${item.slug}`}
                        >
                          <CheckCircle2 className="h-3 w-3 text-emerald-600" />
                          {tx("恢复上架", "Approve")}
                        </Button>
                      ) : (
                        <Button
                          type="button"
                          variant="danger"
                          size="sm"
                          disabled={busyId !== null}
                          onClick={() =>
                            void handleStatusToggle(item, "SUSPENDED")
                          }
                          data-testid={`suspend-listing-btn-${item.slug}`}
                        >
                          <Ban className="h-3 w-3" />
                          {tx("下架熔断", "Suspend")}
                        </Button>
                      ))}
                  </div>
                </div>
              </Card>
            );
          })}
        </div>
      )}

      {/* Active Subscriptions Strip */}
      {subscriptions.length > 0 && (
        <Card
          className="p-3.5 space-y-2 text-xs"
          data-testid="registry-subscriptions-list"
        >
          <div className="font-semibold">
            {tx("当前已订阅挂载能力", "Active Subscriptions")} (
            {subscriptions.length})
          </div>
          <div className="flex flex-wrap gap-2">
            {subscriptions.map((sub) => (
              <div
                key={sub.id}
                data-testid={`subscription-chip-${sub.alias_slug}`}
                className="inline-flex items-center gap-2 rounded-md border border-border bg-muted/25 px-2.5 py-1"
              >
                <span className="font-mono-tech font-medium">
                  {sub.alias_slug}
                </span>
                <Badge variant={sub.enabled ? "success" : "outline"}>
                  {sub.enabled ? tx("已挂载", "Mounted") : tx("停用", "Off")}
                </Badge>
              </div>
            ))}
          </div>
        </Card>
      )}

      {/* Publish Listing Modal */}
      <Modal
        open={publishOpen}
        onClose={() => setPublishOpen(false)}
        maxWidthClass="max-w-lg"
        testId="publish-listing-modal"
        title={tx("发布共享能力", "Publish Shared Capability")}
        footer={
          <>
            <Button
              type="button"
              variant="outline"
              onClick={() => setPublishOpen(false)}
            >
              {tx("取消", "Cancel")}
            </Button>
            <Button
              type="button"
              disabled={
                publishing ||
                !pubSlug.trim() ||
                !pubTitle.trim() ||
                !pubTargetRef.trim()
              }
              onClick={() => void handlePublish()}
              data-testid="submit-publish-listing-btn"
            >
              {publishing
                ? tx("发布中…", "Publishing…")
                : tx("确认发布", "Publish")}
            </Button>
          </>
        }
      >
        <div className="space-y-3 text-xs">
          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1">
              <label className="text-muted-foreground">
                {tx("能力名称", "Title")} *
              </label>
              <Input
                value={pubTitle}
                onChange={(e) => setPubTitle(e.target.value)}
                placeholder={tx("供应链断供协同包", "Supply Disruption Pack")}
                data-testid="publish-listing-title-input"
                className="h-8 text-xs"
              />
            </div>
            <div className="space-y-1">
              <label className="text-muted-foreground">
                {tx("唯一标识", "Slug")} *
              </label>
              <Input
                value={pubSlug}
                onChange={(e) => setPubSlug(e.target.value)}
                placeholder="supply-disruption-pack"
                data-testid="publish-listing-slug-input"
                className="h-8 text-xs font-mono-tech"
              />
            </div>
          </div>

          <div className="grid grid-cols-3 gap-3">
            <div className="space-y-1">
              <label className="text-muted-foreground">
                {tx("能力类型", "Asset Kind")}
              </label>
              <Select
                value={pubKind}
                onChange={(e) => setPubKind(e.target.value as SharedAssetKind)}
                data-testid="publish-listing-kind-select"
                className="h-8 w-full text-xs"
              >
                {ASSET_KINDS.map((k) => (
                  <option key={k} value={k}>
                    {tEnum(k)}
                  </option>
                ))}
              </Select>
            </div>
            <div className="space-y-1">
              <label className="text-muted-foreground">
                {tx("共享范围", "Visibility")}
              </label>
              <Select
                value={pubVisibility}
                onChange={(e) =>
                  setPubVisibility(e.target.value as SharedVisibility)
                }
                data-testid="publish-listing-visibility-select"
                className="h-8 w-full text-xs"
              >
                {VISIBILITY_SCOPES.map((v) => (
                  <option key={v} value={v}>
                    {tEnum(v)}
                  </option>
                ))}
              </Select>
            </div>
            <div className="space-y-1">
              <label className="text-muted-foreground">
                {tx("源对象标识", "Target Ref")} *
              </label>
              <Input
                value={pubTargetRef}
                onChange={(e) => setPubTargetRef(e.target.value)}
                placeholder="main"
                data-testid="publish-listing-target-input"
                className="h-8 text-xs font-mono-tech"
              />
            </div>
          </div>

          <div className="space-y-1">
            <label className="text-muted-foreground">
              {tx("能力摘要", "Summary")}
            </label>
            <Textarea
              rows={2}
              value={pubSummary}
              onChange={(e) => setPubSummary(e.target.value)}
              data-testid="publish-listing-summary-input"
              className="text-xs"
            />
          </div>
        </div>
      </Modal>

      <PackExportModal
        open={packModalOpen}
        initialMode={packModalMode}
        onClose={() => setPackModalOpen(false)}
      />
    </div>
  );
}

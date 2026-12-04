import { useCallback, useEffect, useState } from "react";
import { useNavigate } from "react-router";
import {
  AlertTriangle,
  ExternalLink,
  KeyRound,
  Layers,
  Power,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { axhubApi, type CredentialSummary } from "@/lib/api/axhub";
import {
  axopsApi,
  type ExtensionPackSummary,
} from "@/lib/api/axops";
import { usePrincipal } from "@/lib/permissions";
import {
  Badge,
  Button,
  Card,
  Modal,
  Select,
  StatusBadge,
} from "@/components/ui/primitives";

export interface ExtensionPacksPanelProps {
  canManageOps: boolean;
  refreshSignal?: number;
  onPacksLoaded?: (packIds: string[]) => void;
  onAfterMutate?: () => void;
}

export function ExtensionPacksPanel({
  canManageOps,
  refreshSignal = 0,
  onPacksLoaded,
  onAfterMutate,
}: ExtensionPacksPanelProps) {
  const navigate = useNavigate();
  const { tx, fmtNum } = useI18n();
  const { can } = usePrincipal();
  const canWrite = canManageOps && can("OPS_ADMIN");

  const [packs, setPacks] = useState<ExtensionPackSummary[]>([]);
  const [credentials, setCredentials] = useState<CredentialSummary[]>([]);
  const [loading, setLoading] = useState(false);
  const [busyPackId, setBusyPackId] = useState<string | null>(null);
  const [draftCredByPack, setDraftCredByPack] = useState<
    Record<string, string>
  >({});
  const [pendingDisablePack, setPendingDisablePack] =
    useState<ExtensionPackSummary | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [noticeMsg, setNoticeMsg] = useState<string | null>(null);

  const loadPacksAndCredentials = useCallback(async () => {
    setLoading(true);
    setErrorMsg(null);
    try {
      const [packRes, credRes] = await Promise.all([
        axopsApi
          .listExtensionPacks()
          .catch(() => ({ items: [] as ExtensionPackSummary[], next_cursor: null })),
        axhubApi.listCredentials().catch(() => [] as CredentialSummary[]),
      ]);
      const items = Array.isArray(packRes?.items) ? packRes.items : [];
      setPacks(items);
      setCredentials(Array.isArray(credRes) ? credRes : []);
      onPacksLoaded?.(items.map((p) => p.pack_id));
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [onPacksLoaded]);

  useEffect(() => {
    void loadPacksAndCredentials();
  }, [loadPacksAndCredentials, refreshSignal]);

  const resolveSelectedCredId = (pack: ExtensionPackSummary): string => {
    if (pack.pack_id in draftCredByPack) {
      return draftCredByPack[pack.pack_id] ?? "";
    }
    return pack.credential_id ?? "";
  };

  const handleCredentialChange = async (
    pack: ExtensionPackSummary,
    nextCredId: string
  ) => {
    setDraftCredByPack((prev) => ({
      ...prev,
      [pack.pack_id]: nextCredId,
    }));
    if (!pack.enabled || !canWrite) {
      return;
    }
    setBusyPackId(pack.pack_id);
    setErrorMsg(null);
    try {
      const updated = await axopsApi.putExtensionPackState(pack.pack_id, {
        enabled: true,
        credential_id: nextCredId ? nextCredId : null,
        config_json: pack.config_json,
      });
      setPacks((prev) =>
        prev.map((item) => (item.pack_id === updated.pack_id ? updated : item))
      );
      setNoticeMsg(tx("已更新凭证绑定", "Credential updated"));
      onAfterMutate?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyPackId(null);
    }
  };

  const handleEnablePack = async (pack: ExtensionPackSummary) => {
    if (!canWrite) return;
    setBusyPackId(pack.pack_id);
    setErrorMsg(null);
    setNoticeMsg(null);
    try {
      const selectedCred = resolveSelectedCredId(pack);
      const updated = await axopsApi.putExtensionPackState(pack.pack_id, {
        enabled: true,
        credential_id: selectedCred ? selectedCred : null,
        config_json: pack.config_json,
      });
      setPacks((prev) =>
        prev.map((item) => (item.pack_id === updated.pack_id ? updated : item))
      );
      setNoticeMsg(
        tx(`已启用扩展包：${updated.name}`, `Enabled pack: ${updated.name}`)
      );
      onAfterMutate?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyPackId(null);
    }
  };

  const handleConfirmDisablePack = async () => {
    if (!pendingDisablePack || !canWrite) return;
    const target = pendingDisablePack;
    setBusyPackId(target.pack_id);
    setErrorMsg(null);
    setNoticeMsg(null);
    try {
      const selectedCred = resolveSelectedCredId(target);
      const updated = await axopsApi.putExtensionPackState(target.pack_id, {
        enabled: false,
        credential_id: selectedCred ? selectedCred : null,
        config_json: target.config_json,
      });
      setPacks((prev) =>
        prev.map((item) => (item.pack_id === updated.pack_id ? updated : item))
      );
      setPendingDisablePack(null);
      setNoticeMsg(
        tx(
          `已停用冻结：${updated.name}（历史数据保留）`,
          `Suspended: ${updated.name} (data preserved)`
        )
      );
      onAfterMutate?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyPackId(null);
    }
  };

  const handleInstallPack = async (pack: ExtensionPackSummary) => {
    if (!canWrite || !pack.enabled) return;
    setBusyPackId(pack.pack_id);
    setErrorMsg(null);
    setNoticeMsg(null);
    try {
      const rec = await axopsApi.installTemplate(pack.pack_id, {
        on_conflict: "RENAME",
      });
      if (rec.status === "PLANNED") {
        await axopsApi.applyTemplateInstall(rec.id);
      }
      await loadPacksAndCredentials();
      setNoticeMsg(
        tx(`已装载扩展包：${pack.name}`, `Installed pack: ${pack.name}`)
      );
      onAfterMutate?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyPackId(null);
    }
  };

  const handleUninstallPack = async (pack: ExtensionPackSummary) => {
    if (!canWrite || !pack.install_id) return;
    setBusyPackId(pack.pack_id);
    setErrorMsg(null);
    setNoticeMsg(null);
    try {
      await axopsApi.uninstallTemplate(pack.install_id);
      await loadPacksAndCredentials();
      setNoticeMsg(
        tx(`已卸载扩展包：${pack.name}`, `Uninstalled pack: ${pack.name}`)
      );
      onAfterMutate?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyPackId(null);
    }
  };

  return (
    <div className="space-y-3" data-testid="extension-packs-panel">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2 text-sm font-semibold">
          <ShieldCheck className="h-4 w-4 text-xblue" />
          <span>{tx("受控扩展包", "Extension Packs")}</span>
          <Badge variant="outline">{fmtNum(packs.length, 0)}</Badge>
          <span
            data-testid="extension-packs-default-notice"
            className="text-xs font-normal text-muted-foreground"
          >
            {tx(
              "默认停用 · 未启用零外部连接",
              "Disabled by default · Zero external requests until enabled"
            )}
          </span>
        </div>
      </div>

      {errorMsg && (
        <div
          role="alert"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {noticeMsg && (
        <div
          data-testid="extension-packs-notice"
          className="rounded-md border border-xblue/35 bg-xblue-soft px-3 py-2 text-xs text-xblue"
        >
          {noticeMsg}
        </div>
      )}

      {packs.length === 0 ? (
        <Card className="p-5 text-center text-xs text-muted-foreground">
          {loading
            ? tx("加载中…", "Loading…")
            : tx("当前环境无受控扩展包", "No extension packs available")}
        </Card>
      ) : (
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
          {packs.map((pack) => {
            const selectedCred = resolveSelectedCredId(pack);
            const isBusy = busyPackId === pack.pack_id;
            const isInstalled = pack.install_status === "INSTALLED";
            const credList = [...credentials];
            if (
              pack.credential_id &&
              !credList.some((c) => c.id === pack.credential_id)
            ) {
              credList.unshift({
                id: pack.credential_id,
                name: pack.credential_name ?? pack.credential_id,
              });
            }

            return (
              <Card
                key={pack.pack_id}
                data-testid={`extension-pack-card-${pack.pack_id}`}
                className="p-4 flex flex-col justify-between gap-3"
              >
                <div className="space-y-2">
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <h3 className="text-sm font-semibold truncate">
                        {pack.name}
                      </h3>
                      <div className="font-mono-tech text-[11px] text-muted-foreground">
                        {pack.pack_id} · v{pack.version}
                      </div>
                    </div>
                    <Badge variant="xblue">{pack.industry}</Badge>
                  </div>

                  <p className="text-xs text-muted-foreground leading-relaxed">
                    {pack.description}
                  </p>

                  <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                    <StatusBadge
                      status={pack.enabled ? "ENABLED" : "DISABLED"}
                      data-testid={`extension-pack-status-${pack.pack_id}`}
                    />
                    {pack.install_status ? (
                      <StatusBadge
                        status={pack.install_status}
                        data-testid={`extension-pack-install-status-${pack.pack_id}`}
                      />
                    ) : (
                      <Badge
                        variant="outline"
                        data-testid={`extension-pack-install-status-${pack.pack_id}`}
                      >
                        {tx("未装载", "Not Installed")}
                      </Badge>
                    )}
                    <Badge
                      variant="outline"
                      data-testid={`extension-pack-flows-${pack.pack_id}`}
                    >
                      {tx("活跃流程", "Active Flows")} ×
                      {fmtNum(pack.active_flow_count, 0)}
                    </Badge>
                  </div>
                </div>

                <div className="space-y-2.5 pt-2.5 border-t border-border">
                  <div className="flex items-center gap-2">
                    <span className="inline-flex items-center gap-1 text-[11px] text-muted-foreground shrink-0">
                      <KeyRound className="h-3 w-3" />
                      {tx("凭证", "Credential")}
                    </span>
                    <Select
                      data-testid={`extension-pack-credential-${pack.pack_id}`}
                      aria-label={tx("加密凭证", "Encrypted Credential")}
                      value={selectedCred}
                      disabled={!canWrite || isBusy}
                      onChange={(e) =>
                        void handleCredentialChange(pack, e.target.value)
                      }
                      className="h-7 flex-1 text-[11px]"
                    >
                      <option value="">{tx("未绑定", "Unbound")}</option>
                      {credList.map((cred) => (
                        <option key={cred.id} value={cred.id}>
                          {cred.name}
                        </option>
                      ))}
                    </Select>
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-1.5">
                    <div className="flex flex-wrap items-center gap-1.5">
                      {canWrite && (
                        <Button
                          type="button"
                          variant={pack.enabled ? "outline" : "primary"}
                          size="sm"
                          data-testid={`extension-pack-toggle-${pack.pack_id}`}
                          disabled={isBusy}
                          onClick={() => {
                            if (pack.enabled) {
                              setPendingDisablePack(pack);
                            } else {
                              void handleEnablePack(pack);
                            }
                          }}
                        >
                          <Power className="h-3.5 w-3.5" />
                          {pack.enabled
                            ? tx("停用", "Disable")
                            : tx("启用", "Enable")}
                        </Button>
                      )}

                      {canWrite &&
                        (isInstalled && pack.install_id ? (
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            data-testid={`extension-pack-uninstall-${pack.pack_id}`}
                            disabled={isBusy}
                            onClick={() => void handleUninstallPack(pack)}
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                            {tx("卸载", "Uninstall")}
                          </Button>
                        ) : (
                          <span
                            title={
                              !pack.enabled
                                ? tx("需先启用扩展包", "Enable pack first")
                                : undefined
                            }
                          >
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              data-testid={`extension-pack-install-${pack.pack_id}`}
                              disabled={!pack.enabled || isBusy}
                              onClick={() => void handleInstallPack(pack)}
                            >
                              <Layers className="h-3.5 w-3.5" />
                              {tx("装载", "Install")}
                            </Button>
                          </span>
                        ))}
                    </div>

                    {isInstalled && pack.primary_dashboard_slug && (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        data-testid={`extension-pack-cockpit-${pack.pack_id}`}
                        onClick={() =>
                          void navigate(
                            `/view/${encodeURIComponent(pack.primary_dashboard_slug!)}?immersive=1`
                          )
                        }
                      >
                        <ExternalLink className="h-3.5 w-3.5 text-xblue" />
                        {tx("工作台", "Workbench")}
                      </Button>
                    )}
                  </div>
                </div>
              </Card>
            );
          })}
        </div>
      )}

      <Modal
        open={Boolean(pendingDisablePack)}
        onClose={() => setPendingDisablePack(null)}
        testId="extension-pack-disable-modal"
        maxWidthClass="max-w-md"
        title={
          <>
            <AlertTriangle className="h-4 w-4 text-amber-500 shrink-0" />
            <span>{tx("停用扩展包", "Disable Pack")}</span>
          </>
        }
        footer={
          <>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={busyPackId !== null}
              onClick={() => setPendingDisablePack(null)}
            >
              {tx("取消", "Cancel")}
            </Button>
            <Button
              type="button"
              variant="primary"
              size="sm"
              data-testid="confirm-disable-pack-btn"
              disabled={busyPackId !== null}
              onClick={() => void handleConfirmDisablePack()}
            >
              {tx("停用", "Disable")}
            </Button>
          </>
        }
      >
        <p className="text-muted-foreground leading-relaxed text-xs">
          {tx(
            "停用后将挂起关联定时流程并阻断外部数据同步；已入湖历史数据、评分模型与台账节点完整保留。",
            "Disabling suspends scheduled flows and blocks external feeds while preserving all lake datasets, models, and graph nodes."
          )}
        </p>
      </Modal>
    </div>
  );
}

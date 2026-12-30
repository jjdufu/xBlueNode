import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Navigate, useSearchParams } from "react-router";
import { Cable, Database, FileUp } from "lucide-react";
import { useI18n } from "@/i18n";
import { MODULE_META } from "@/modules/meta";
import {
  axhubApi,
  type Connection,
  type ConnectorSpec,
  type Dataset,
  type ReferenceDatasetItem,
} from "@/lib/api/axhub";
import type { SourceKind } from "@/lib/api/enums";
import {
  AlertBanner,
  Badge,
  Button,
  Card,
  PageHeader,
  SegmentedControl,
} from "@/components/ui/primitives";
import { ConnectionForm } from "@/components/axhub/ConnectionForm";
import {
  type DatasetDetailTab,
  DatasetTable,
} from "@/components/axhub/DatasetTable";
import { LineageGraph } from "@/components/axhub/LineageGraph";
import { SyncHistory } from "@/components/axhub/SyncHistory";
import { UploadDropzone } from "@/components/axhub/UploadDropzone";

type HubWorkspaceView = "workspace" | "uploads";

function resolveHubViewFromTab(rawTab: string | null): HubWorkspaceView {
  const normalized = (rawTab ?? "").trim().toLowerCase();
  if (normalized === "uploads" || normalized === "files") {
    return "uploads";
  }
  return "workspace";
}

export function AxHubPage() {
  const { tx } = useI18n();
  const [searchParams, setSearchParams] = useSearchParams();
  const tabParam = searchParams.get("tab");
  const datasetParam = searchParams.get("dataset");
  const wantsCreateConnector =
    (tabParam ?? "").trim().toLowerCase() === "connectors" ||
    searchParams.get("action") === "create";

  const [activeView, setActiveView] = useState<HubWorkspaceView>(() =>
    resolveHubViewFromTab(tabParam)
  );
  const [connectorSpecs, setConnectorSpecs] = useState<ConnectorSpec[]>([]);
  const [connections, setConnections] = useState<Connection[]>([]);
  const [datasets, setDatasets] = useState<Dataset[]>([]);
  const [referenceItems, setReferenceItems] = useState<ReferenceDatasetItem[]>([]);
  const [installingRefKey, setInstallingRefKey] = useState<string | null>(null);
  const [selectedDatasetId, setSelectedDatasetId] = useState<string | null>(
    null
  );
  const [detailDrawerOpen, setDetailDrawerOpen] = useState(false);
  const [detailTab, setDetailTab] = useState<DatasetDetailTab>("preview");
  const [datasetFilters, setDatasetFilters] = useState<{
    q?: string;
    tag?: string;
    source_kind?: SourceKind;
  }>({});
  const [connsError, setConnsError] = useState<string | null>(null);
  const [datasetsError, setDatasetsError] = useState<string | null>(null);
  const loadError = connsError ?? datasetsError;
  const datasetFiltersRef = useRef(datasetFilters);
  datasetFiltersRef.current = datasetFilters;
  const connsReqIdRef = useRef(0);
  const datasetsReqIdRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    setActiveView(resolveHubViewFromTab(tabParam));
  }, [tabParam]);

  const handleChangeView = (next: HubWorkspaceView) => {
    setActiveView(next);
    const updated = new URLSearchParams(searchParams);
    if (next === "workspace") {
      updated.delete("tab");
    } else {
      updated.set("tab", next);
    }
    setSearchParams(updated, { replace: true });
  };

  const loadConnectionsAndSpecs = useCallback(async () => {
    const reqId = ++connsReqIdRef.current;
    const [specsRes, connsRes, refsRes] = await Promise.allSettled([
      axhubApi.listConnectorTypes(),
      axhubApi.listConnections(),
      axhubApi.listReferenceDatasets(),
    ]);
    if (!mountedRef.current || reqId !== connsReqIdRef.current) return;

    if (specsRes.status === "fulfilled") {
      setConnectorSpecs(Array.isArray(specsRes.value) ? specsRes.value : []);
    }
    if (connsRes.status === "fulfilled") {
      setConnections(
        Array.isArray(connsRes.value?.items) ? connsRes.value.items : []
      );
    }
    if (refsRes.status === "fulfilled") {
      setReferenceItems(Array.isArray(refsRes.value) ? refsRes.value : []);
    }

    const firstRejected = [specsRes, connsRes, refsRes].find(
      (r): r is PromiseRejectedResult => r.status === "rejected"
    );
    if (firstRejected) {
      setConnsError(
        firstRejected.reason instanceof Error
          ? firstRejected.reason.message
          : String(firstRejected.reason)
      );
    } else {
      setConnsError(null);
    }
  }, []);

  const loadDatasets = useCallback(
    async (filters = datasetFiltersRef.current) => {
      const reqId = ++datasetsReqIdRef.current;
      setDatasetsError(null);
      try {
        const dsRes = await axhubApi.listDatasets({
          ...filters,
          limit: 100,
        });
        if (!mountedRef.current || reqId !== datasetsReqIdRef.current) return;
        const items = Array.isArray(dsRes?.items) ? dsRes.items : [];
        setDatasets(items);
        setSelectedDatasetId((prev) => {
          if (prev && items.some((item) => item.id === prev)) {
            return prev;
          }
          return null;
        });
      } catch (err) {
        if (!mountedRef.current || reqId !== datasetsReqIdRef.current) return;
        setDatasets([]);
        setDatasetsError(
          err instanceof Error
            ? err.message
            : tx("加载数据集失败", "Failed to load datasets")
        );
      }
    },
    [tx]
  );

  const handleInstallReference = async (key: string) => {
    setInstallingRefKey(key);
    setDatasetsError(null);
    try {
      await axhubApi.installReferenceDataset(key);
      await Promise.all([loadDatasets(), loadConnectionsAndSpecs()]);
    } catch (err) {
      setDatasetsError(
        err instanceof Error
          ? err.message
          : tx("安装示例数据集失败", "Failed to install reference dataset")
      );
    } finally {
      setInstallingRefKey(null);
    }
  };

  useEffect(() => {
    void loadConnectionsAndSpecs();
  }, [loadConnectionsAndSpecs]);

  useEffect(() => {
    void loadDatasets(datasetFilters);
  }, [datasetFilters, loadDatasets]);

  useEffect(() => {
    if (!datasetParam || datasets.length === 0) return;
    const found = datasets.find(
      (item) => item.id === datasetParam || item.name === datasetParam
    );
    if (found) {
      setSelectedDatasetId(found.id);
      setDetailTab("preview");
      setDetailDrawerOpen(true);
    }
  }, [datasetParam, datasets]);

  const connectionNamesMap = useMemo(() => {
    const map: Record<string, string> = {};
    for (const c of connections) {
      map[c.id] = c.name;
    }
    return map;
  }, [connections]);

  const handleFilterChange = async (nextFilters: {
    q?: string;
    tag?: string;
    source_kind?: SourceKind;
  }) => {
    setDatasetFilters(nextFilters);
  };

  const handleOpenDatasetDetail = (
    datasetId: string,
    tab: DatasetDetailTab = "preview"
  ) => {
    setSelectedDatasetId(datasetId);
    setDetailTab(tab);
    setDetailDrawerOpen(true);
  };

  const handleJumpToDataset = (datasetId: string) => {
    handleChangeView("workspace");
    handleOpenDatasetDetail(datasetId, "preview");
  };

  const normalizedTab = (tabParam ?? "").trim().toLowerCase();
  if (
    normalizedTab === "knowledge" ||
    normalizedTab === "docs" ||
    normalizedTab === "ingest"
  ) {
    return <Navigate to="/knowledge" replace />;
  }
  if (normalizedTab === "catalog") {
    return <Navigate to="/knowledge?tab=catalog" replace />;
  }

  return (
    <div className="space-y-3.5" data-testid="axhub-page">
      <PageHeader
        title={tx(MODULE_META.axhub.label, MODULE_META.axhub.enLabel)}
        actions={
          <SegmentedControl<HubWorkspaceView>
            value={activeView}
            onChange={handleChangeView}
            items={[
              {
                key: "workspace",
                label: tx("连接与数据集", "Datasets"),
                icon: <Cable className="h-3.5 w-3.5" />,
                testId: "axhub-nav-workspace",
              },
              {
                key: "uploads",
                label: tx("文件入湖", "File Upload"),
                icon: <FileUp className="h-3.5 w-3.5" />,
                testId: "axhub-nav-uploads",
              },
            ]}
          />
        }
      />

      {loadError && (
        <AlertBanner
          variant="error"
          data-testid="axhub-load-error-banner"
          action={
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => {
                void loadConnectionsAndSpecs();
                void loadDatasets();
              }}
            >
              {tx("重试", "Retry")}
            </Button>
          }
        >
          {loadError}
        </AlertBanner>
      )}

      {activeView === "workspace" && (
        <div className="space-y-3.5">
          <ConnectionForm
            connections={connections}
            connectorSpecs={connectorSpecs}
            autoOpenCreate={wantsCreateConnector}
            onChanged={loadConnectionsAndSpecs}
            onDatasetCreated={() => loadDatasets()}
          />

          {referenceItems.length > 0 && (
            <Card className="p-3 space-y-2" data-testid="reference-datasets-bar">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-1.5 text-xs font-semibold">
                  <Database className="h-3.5 w-3.5 text-xblue" />
                  {tx("内置公共标准维表（一键入湖）", "Built-in Standard Reference Dimensions")}
                </div>
                <span className="text-[11px] text-muted-foreground">
                  {tx("支持 SQL / 增量建模 / Data API 直接 JOIN", "Ready for SQL, Transforms & Data API joins")}
                </span>
              </div>
              <div className="grid grid-cols-1 gap-2 md:grid-cols-2">
                {referenceItems.map((ref) => (
                  <div
                    key={ref.key}
                    className="flex items-center justify-between gap-2 rounded border border-border/70 bg-background/60 px-3 py-2 text-xs"
                  >
                    <div className="min-w-0">
                      <div className="flex items-center gap-1.5">
                        <span className="font-medium truncate">{ref.display_name}</span>
                        <Badge variant={ref.installed ? "success" : "outline"}>
                          {ref.installed ? tx("已入湖", "Installed") : `${ref.row_count} rows`}
                        </Badge>
                      </div>
                      <div className="font-mono-tech text-[11px] text-muted-foreground truncate">
                        {ref.dataset_name}
                      </div>
                    </div>
                    <Button
                      type="button"
                      variant={ref.installed ? "ghost" : "primary"}
                      disabled={installingRefKey !== null}
                      onClick={() => void handleInstallReference(ref.key)}
                    >
                      {installingRefKey === ref.key
                        ? tx("入湖中…", "Installing…")
                        : ref.installed
                          ? tx("刷新", "Refresh")
                          : tx("一键安装", "Install")}
                    </Button>
                  </div>
                ))}
              </div>
            </Card>
          )}

          <DatasetTable
            datasets={datasets}
            selectedDatasetId={selectedDatasetId}
            detailOpen={detailDrawerOpen}
            activeDetailTab={detailTab}
            onSelectDataset={(id) => handleOpenDatasetDetail(id, detailTab)}
            onCloseDetail={() => setDetailDrawerOpen(false)}
            onChangeDetailTab={(tab) => setDetailTab(tab)}
            onFilterChange={handleFilterChange}
            onRefreshDatasets={() => loadDatasets()}
            renderHistorySlot={(ds) => (
              <SyncHistory
                dataset={ds}
                onDatasetUpdated={() => loadDatasets()}
              />
            )}
            renderLineageSlot={(ds) => (
              <LineageGraph
                dataset={ds}
                connectionNames={connectionNamesMap}
              />
            )}
          />
        </div>
      )}

      {activeView === "uploads" && (
        <UploadDropzone
          onCommitted={() => loadDatasets()}
          onSelectDatasetId={(dsId) => handleJumpToDataset(dsId)}
        />
      )}
    </div>
  );
}

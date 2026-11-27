import { useEffect, useState } from "react";
import { useNavigate, useSearchParams } from "react-router";
import { BookOpen, Search } from "lucide-react";
import { useI18n } from "@/i18n";
import { PageHeader, SegmentedControl } from "@/components/ui/primitives";
import { CatalogSearch } from "@/components/axhub/CatalogSearch";
import { AxIngestPage } from "@/pages/AxIngestPage";

type KnowledgeTab = "knowledge" | "catalog";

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
  const { tx } = useI18n();
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const tabParam = searchParams.get("tab");

  const [activeTab, setActiveTab] = useState<KnowledgeTab>(() =>
    resolveKnowledgeTab(tabParam)
  );

  useEffect(() => {
    setActiveTab(resolveKnowledgeTab(tabParam));
  }, [tabParam]);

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
        <AxIngestPage embedded />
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

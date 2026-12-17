import { useMemo, useState } from "react";
import {
  CheckCircle2,
  GitBranch,
  Highlighter,
  Play,
  Plus,
  Trash2,
  XCircle,
} from "lucide-react";
import { useI18n } from "@/i18n";
import {
  xblueApi,
  type DatalogAtom,
  type DatalogEvalRequest,
  type DatalogEvalResponse,
  type DatalogRuleSpec,
  type NodeTypeSpec,
} from "@/lib/api/xblue";
import {
  ActionChip,
  Badge,
  Button,
  Card,
  Drawer,
  EmptyState,
  Input,
  NumberInput,
  Textarea,
} from "@/components/ui/primitives";

export interface RecursiveRulePanelProps {
  open: boolean;
  subgraphSlug: string;
  nodeTypes?: readonly NodeTypeSpec[];
  onHighlightNodes?: (nodeIdentifiers: string[]) => void;
  onClose: () => void;
}

interface RulePreset {
  key: string;
  zh: string;
  en: string;
  queryPredicate: string;
  rules: DatalogRuleSpec[];
  baseFacts: Record<string, string[][]>;
}

const RULE_PRESETS: readonly RulePreset[] = [
  {
    key: "ultimate_owner",
    zh: "穿透持股",
    en: "Ultimate Owner",
    queryPredicate: "ultimate_owner",
    rules: [
      {
        name: "direct_holding",
        head: { predicate: "ultimate_owner", terms: ["?X", "?Y"] },
        body: [{ predicate: "holds", terms: ["?X", "?Y"] }],
      },
      {
        name: "transitive_holding",
        head: { predicate: "ultimate_owner", terms: ["?X", "?Z"] },
        body: [
          { predicate: "holds", terms: ["?X", "?Y"] },
          { predicate: "ultimate_owner", terms: ["?Y", "?Z"] },
        ],
      },
    ],
    baseFacts: {
      holds: [
        ["HoldCo_A", "Sub_B"],
        ["Sub_B", "OpCo_C"],
        ["OpCo_C", "Asset_D"],
      ],
    },
  },
  {
    key: "guarantee_cycle",
    zh: "循环担保",
    en: "Guarantee Cycle",
    queryPredicate: "guarantee_cycle",
    rules: [
      {
        name: "guarantee_base",
        head: { predicate: "guarantee_reach", terms: ["?X", "?Y"] },
        body: [{ predicate: "guarantees", terms: ["?X", "?Y"] }],
      },
      {
        name: "guarantee_step",
        head: { predicate: "guarantee_reach", terms: ["?X", "?Z"] },
        body: [
          { predicate: "guarantees", terms: ["?X", "?Y"] },
          { predicate: "guarantee_reach", terms: ["?Y", "?Z"] },
        ],
      },
      {
        name: "guarantee_loop",
        head: { predicate: "guarantee_cycle", terms: ["?X"] },
        body: [{ predicate: "guarantee_reach", terms: ["?X", "?X"] }],
      },
    ],
    baseFacts: {
      guarantees: [
        ["Corp_A", "Corp_B"],
        ["Corp_B", "Corp_C"],
        ["Corp_C", "Corp_A"],
      ],
    },
  },
  {
    key: "risk_exposed",
    zh: "风险传导",
    en: "Risk Cascade",
    queryPredicate: "risk_exposed",
    rules: [
      {
        name: "supply_base",
        head: { predicate: "dep_chain", terms: ["?X", "?Y"] },
        body: [{ predicate: "supplies", terms: ["?X", "?Y"] }],
      },
      {
        name: "supply_step",
        head: { predicate: "dep_chain", terms: ["?X", "?Z"] },
        body: [
          { predicate: "supplies", terms: ["?X", "?Y"] },
          { predicate: "dep_chain", terms: ["?Y", "?Z"] },
        ],
      },
      {
        name: "exposed_target",
        head: { predicate: "risk_exposed", terms: ["?Y"] },
        body: [
          { predicate: "disrupted", terms: ["?X"] },
          { predicate: "dep_chain", terms: ["?X", "?Y"] },
          { predicate: "buffered", terms: ["?Y"], negated: true },
        ],
      },
    ],
    baseFacts: {
      supplies: [
        ["Supplier_1", "Factory_2"],
        ["Factory_2", "Warehouse_3"],
      ],
      disrupted: [["Supplier_1"]],
      buffered: [["Warehouse_9"]],
    },
  },
];

function isRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val);
}

function formatAtom(atom: DatalogAtom): string {
  const prefix = atom.negated ? "!" : "";
  return `${prefix}${atom.predicate}(${atom.terms.join(", ")})`;
}

function parseAtomText(raw: string): DatalogAtom | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const negated = trimmed.startsWith("!") || trimmed.startsWith("not ");
  const clean = trimmed.replace(/^(!|not\s+)/i, "").trim();
  const match = /^([a-zA-Z_][a-zA-Z0-9_]*)\s*\(([^)]*)\)$/.exec(clean);
  if (!match) return null;
  const predicate = match[1];
  const terms = match[2]
    .split(",")
    .map((t) => t.trim())
    .filter((t) => t.length > 0);
  if (!predicate || terms.length === 0) return null;
  return negated ? { predicate, terms, negated: true } : { predicate, terms };
}

function parseBaseFactsJson(
  rawText: string
): { ok: true; value: Record<string, string[][]> } | { ok: false; error: string } {
  const trimmed = rawText.trim();
  if (!trimmed) {
    return { ok: true, value: {} };
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err.message : "Invalid JSON",
    };
  }
  if (!isRecord(parsed)) {
    return { ok: false, error: "Expected JSON object of predicate -> tuples" };
  }
  const out: Record<string, string[][]> = {};
  for (const [pred, tuplesRaw] of Object.entries(parsed)) {
    if (!Array.isArray(tuplesRaw)) {
      return { ok: false, error: `Predicate "${pred}" must map to an array` };
    }
    const tuples: string[][] = [];
    for (const tuple of tuplesRaw) {
      if (!Array.isArray(tuple)) {
        return {
          ok: false,
          error: `Each fact in "${pred}" must be a string tuple array`,
        };
      }
      tuples.push(tuple.map((cell) => String(cell)));
    }
    out[pred] = tuples;
  }
  return { ok: true, value: out };
}

interface EditableRuleRow {
  id: string;
  name: string;
  headText: string;
  bodyText: string;
}

function rulesToRows(rules: readonly DatalogRuleSpec[]): EditableRuleRow[] {
  return rules.map((r, idx) => ({
    id: `rule-${idx}-${r.name}`,
    name: r.name,
    headText: formatAtom(r.head),
    bodyText: r.body.map(formatAtom).join("; "),
  }));
}

export function RecursiveRulePanel({
  open,
  subgraphSlug,
  onHighlightNodes,
  onClose,
}: RecursiveRulePanelProps) {
  const { tx, fmtNum } = useI18n();
  const initialPreset = RULE_PRESETS[0]!;

  const [activePresetKey, setActivePresetKey] = useState<string>(
    initialPreset.key
  );
  const [ruleRows, setRuleRows] = useState<EditableRuleRow[]>(() =>
    rulesToRows(initialPreset.rules)
  );
  const [queryPredicate, setQueryPredicate] = useState<string>(
    initialPreset.queryPredicate
  );
  const [maxIterations, setMaxIterations] = useState<number>(64);
  const [baseFactsText, setBaseFactsText] = useState<string>(() =>
    JSON.stringify(initialPreset.baseFacts, null, 2)
  );

  const [running, setRunning] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [result, setResult] = useState<DatalogEvalResponse | null>(null);

  const applyPreset = (preset: RulePreset) => {
    setActivePresetKey(preset.key);
    setRuleRows(rulesToRows(preset.rules));
    setQueryPredicate(preset.queryPredicate);
    setBaseFactsText(JSON.stringify(preset.baseFacts, null, 2));
    setErrorMsg(null);
  };

  const handleAddRule = () => {
    setRuleRows((prev) => [
      ...prev,
      {
        id: `rule-${Date.now()}-${prev.length}`,
        name: `rule_${prev.length + 1}`,
        headText: "derived(?X, ?Y)",
        bodyText: "edge(?T, ?X, ?Y, ?W)",
      },
    ]);
  };

  const flattenedFacts = useMemo(() => {
    if (!result) return [];
    const rows: Array<{ predicate: string; tuple: string[] }> = [];
    for (const [predicate, tuples] of Object.entries(result.derived_facts)) {
      if (!Array.isArray(tuples)) continue;
      for (const tuple of tuples) {
        if (Array.isArray(tuple)) {
          rows.push({ predicate, tuple: tuple.map((v) => String(v)) });
        }
      }
    }
    return rows;
  }, [result]);

  const hitIdentifiers = useMemo(() => {
    const ids = new Set<string>();
    for (const row of flattenedFacts) {
      for (const cell of row.tuple) {
        const trimmed = cell.trim();
        if (trimmed) ids.add(trimmed);
      }
    }
    return Array.from(ids);
  }, [flattenedFacts]);

  const handleRun = async () => {
    setErrorMsg(null);
    const compiledRules: DatalogRuleSpec[] = [];
    for (let i = 0; i < ruleRows.length; i += 1) {
      const row = ruleRows[i]!;
      const head = parseAtomText(row.headText);
      if (!head) {
        setErrorMsg(
          tx(
            `规则 #${i + 1} 头部语法无效：${row.headText}`,
            `Invalid head atom in rule #${i + 1}: ${row.headText}`
          )
        );
        return;
      }
      const bodyParts = row.bodyText
        .split(";")
        .map((s) => s.trim())
        .filter((s) => s.length > 0);
      const bodyAtoms: DatalogAtom[] = [];
      for (const part of bodyParts) {
        const parsedAtom = parseAtomText(part);
        if (!parsedAtom) {
          setErrorMsg(
            tx(
              `规则 #${i + 1} 条件语法无效：${part}`,
              `Invalid body atom in rule #${i + 1}: ${part}`
            )
          );
          return;
        }
        bodyAtoms.push(parsedAtom);
      }
      if (bodyAtoms.length === 0) {
        setErrorMsg(
          tx(
            `规则 #${i + 1} 至少需要一个条件原子`,
            `Rule #${i + 1} requires at least one body atom`
          )
        );
        return;
      }
      compiledRules.push({
        name: row.name.trim() || `rule_${i + 1}`,
        head,
        body: bodyAtoms,
      });
    }

    const factsRes = parseBaseFactsJson(baseFactsText);
    if (!factsRes.ok) {
      setErrorMsg(
        tx(`补充事实格式错误：${factsRes.error}`, `Base facts error: ${factsRes.error}`)
      );
      return;
    }

    const req: DatalogEvalRequest = {
      subgraph_slug: subgraphSlug,
      rules: compiledRules,
      base_facts: factsRes.value,
      query_predicate: queryPredicate.trim() || null,
      max_iterations: maxIterations,
    };

    setRunning(true);
    try {
      const resp = await xblueApi.evalDatalog(subgraphSlug, req);
      setResult(resp);
      const derivedIds = new Set<string>();
      for (const tuples of Object.values(resp.derived_facts ?? {})) {
        if (!Array.isArray(tuples)) continue;
        for (const tuple of tuples) {
          if (!Array.isArray(tuple)) continue;
          for (const cell of tuple) {
            const cleaned = String(cell).trim();
            if (cleaned) derivedIds.add(cleaned);
          }
        }
      }
      if (derivedIds.size > 0) {
        onHighlightNodes?.(Array.from(derivedIds));
      }
    } catch (err) {
      setErrorMsg(
        err instanceof Error
          ? err.message
          : tx("递归试算失败", "Rule evaluation failed")
      );
    } finally {
      setRunning(false);
    }
  };

  return (
    <Drawer
      open={open}
      onClose={onClose}
      widthClass="max-w-2xl"
      testId="studio-recursive-rule-panel"
      closeTestId="studio-datalog-close-btn"
      title={
        <div className="flex items-center gap-2">
          <GitBranch className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("递归规则试算", "Recursive Rules")}</span>
          <Badge variant="outline" className="font-mono-tech">
            {subgraphSlug}
          </Badge>
        </div>
      }
      footer={
        <>
          <Button type="button" variant="outline" onClick={onClose}>
            {tx("关闭", "Close")}
          </Button>
          <Button
            type="button"
            variant="primary"
            disabled={running || ruleRows.length === 0}
            onClick={() => void handleRun()}
            data-testid="studio-datalog-run"
          >
            <Play className="h-3.5 w-3.5" />
            {running ? tx("试算中…", "Evaluating…") : tx("运行试算", "Evaluate")}
          </Button>
        </>
      }
    >
      {/* Presets */}
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="text-muted-foreground mr-1">
          {tx("内置预设", "Presets")}:
        </span>
        {RULE_PRESETS.map((preset) => (
          <ActionChip
            key={preset.key}
            active={activePresetKey === preset.key}
            onClick={() => applyPreset(preset)}
            data-testid={`studio-datalog-preset-${preset.key}`}
          >
            {tx(preset.zh, preset.en)}
          </ActionChip>
        ))}
      </div>

      {errorMsg && (
        <div
          data-testid="studio-datalog-error"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {/* Rules Editor */}
      <Card className="p-3 space-y-2.5">
        <div className="flex items-center justify-between gap-2">
          <span className="font-semibold">
            {tx("递归推导规则", "Derivation Rules")} ({ruleRows.length})
          </span>
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={handleAddRule}
          >
            <Plus className="h-3.5 w-3.5" />
            {tx("新增规则", "Add Rule")}
          </Button>
        </div>

        <div className="space-y-2">
          {ruleRows.map((row) => (
            <div
              key={row.id}
              className="rounded-md border border-border bg-muted/20 p-2 space-y-1.5"
            >
              <div className="flex items-center gap-1.5">
                <Input
                  value={row.name}
                  onChange={(e) =>
                    setRuleRows((prev) =>
                      prev.map((item) =>
                        item.id === row.id
                          ? { ...item, name: e.target.value }
                          : item
                      )
                    )
                  }
                  placeholder="rule_name"
                  className="h-7 w-40 font-mono-tech text-[11px]"
                />
                <Input
                  value={row.headText}
                  onChange={(e) =>
                    setRuleRows((prev) =>
                      prev.map((item) =>
                        item.id === row.id
                          ? { ...item, headText: e.target.value }
                          : item
                      )
                    )
                  }
                  placeholder="ultimate_owner(?X, ?Z)"
                  className="h-7 flex-1 font-mono-tech text-[11px]"
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  disabled={ruleRows.length <= 1}
                  onClick={() =>
                    setRuleRows((prev) =>
                      prev.filter((item) => item.id !== row.id)
                    )
                  }
                  aria-label={tx("删除规则", "Delete rule")}
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </Button>
              </div>
              <div className="flex items-center gap-1.5">
                <span className="font-mono-tech text-[11px] text-muted-foreground shrink-0">
                  :-
                </span>
                <Input
                  value={row.bodyText}
                  onChange={(e) =>
                    setRuleRows((prev) =>
                      prev.map((item) =>
                        item.id === row.id
                          ? { ...item, bodyText: e.target.value }
                          : item
                      )
                    )
                  }
                  placeholder="holds(?X, ?Y); ultimate_owner(?Y, ?Z)"
                  className="h-7 flex-1 font-mono-tech text-[11px]"
                />
              </div>
            </div>
          ))}
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 pt-1">
          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("查询目标谓词", "Query Predicate")}
            </label>
            <Input
              value={queryPredicate}
              onChange={(e) => setQueryPredicate(e.target.value)}
              placeholder="ultimate_owner"
              className="font-mono-tech"
            />
          </div>
          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("最大迭代轮次", "Max Iterations")}
            </label>
            <NumberInput
              value={maxIterations}
              onChange={setMaxIterations}
              min={1}
              max={512}
              step={8}
              aria-label={tx("最大迭代轮次", "Max Iterations")}
            />
          </div>
        </div>

        <div className="space-y-1">
          <label className="block text-muted-foreground font-medium">
            {tx("补充基础事实 (JSON)", "Supplemental Facts (JSON)")}
          </label>
          <Textarea
            rows={5}
            value={baseFactsText}
            onChange={(e) => setBaseFactsText(e.target.value)}
            placeholder='{"holds": [["A", "B"], ["B", "C"]]}'
            className="font-mono-tech text-[11px]"
          />
        </div>
      </Card>

      {/* Evaluation Results */}
      <Card className="p-3 space-y-2.5" data-testid="studio-datalog-results">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="font-semibold">
              {tx("推导事实明细", "Derived Facts")}
            </span>
            {result && (
              <>
                <Badge variant="outline" className="font-mono-tech">
                  {tx("分层数", "Strata")} {fmtNum(result.strata_count, 0)}
                </Badge>
                <Badge variant="outline" className="font-mono-tech">
                  {tx("迭代", "Iterations")} {fmtNum(result.iterations, 0)}
                </Badge>
                <Badge
                  variant={result.converged ? "success" : "warning"}
                  className="gap-1"
                  data-testid="studio-datalog-converged-badge"
                >
                  {result.converged ? (
                    <CheckCircle2 className="h-3 w-3" />
                  ) : (
                    <XCircle className="h-3 w-3" />
                  )}
                  {result.converged
                    ? tx("已收敛", "Converged")
                    : tx("未收敛", "Unconverged")}
                </Badge>
              </>
            )}
          </div>

          {hitIdentifiers.length > 0 && onHighlightNodes && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => onHighlightNodes(hitIdentifiers)}
              data-testid="studio-datalog-highlight-btn"
            >
              <Highlighter className="h-3.5 w-3.5 text-xblue" />
              {tx("高亮画布", "Highlight")} ({hitIdentifiers.length})
            </Button>
          )}
        </div>

        {!result ? (
          <EmptyState
            title={tx("运行递归试算查看推导结果", "Evaluate rules to view derived facts")}
            className="py-6"
          />
        ) : flattenedFacts.length === 0 ? (
          <EmptyState
            title={tx("无命中推导事实", "No derived facts matched")}
            className="py-6"
          />
        ) : (
          <div className="max-h-64 overflow-auto rounded-md border border-border">
            <table className="w-full text-xs border-collapse">
              <thead>
                <tr className="border-b border-border bg-muted/30 text-left text-muted-foreground">
                  <th className="px-2.5 py-1.5 font-medium">
                    {tx("谓词", "Predicate")}
                  </th>
                  <th className="px-2.5 py-1.5 font-medium">
                    {tx("推导元组", "Derived Tuple")}
                  </th>
                </tr>
              </thead>
              <tbody className="divide-y divide-border">
                {flattenedFacts.map((item, idx) => (
                  <tr
                    key={`${item.predicate}-${item.tuple.join("|")}-${idx}`}
                    onClick={() => onHighlightNodes?.(item.tuple)}
                    className="hover:bg-hover-bg cursor-pointer"
                  >
                    <td className="px-2.5 py-1.5 font-mono-tech text-xblue whitespace-nowrap">
                      {item.predicate}
                    </td>
                    <td className="px-2.5 py-1.5 font-mono-tech">
                      ({item.tuple.join(", ")})
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
    </Drawer>
  );
}

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import * as echarts from "echarts";
import {
  AlertTriangle,
  Cpu,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Trash2,
  Zap,
} from "lucide-react";
import {
  axsimApi,
  type FmuModelRecord,
  type FmuSimulateResponse,
  type IndustryPhysicsResponse,
} from "@/lib/api/axsim";
import { ApiError } from "@/lib/api/client";
import type { FmiVersion, PhysicsEngineKind } from "@/lib/api/enums";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  NumberInput,
  Select,
  Textarea,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import { getChartPalette, getChartSurfaceTokens } from "@/lib/chartTheme";
import {
  PHYSICS_ENGINE_KINDS,
  V7_SIM_FLOW_LABELS,
  pickV7Label,
  translateV7SimFlowEnum,
} from "@/i18n/v7SimFlow";
import { usePrincipal } from "@/lib/permissions";
import { useTheme } from "@/lib/theme";

export interface FmuCoSimPanelProps {
  readonly sandboxId: string;
  readonly subgraphSlug?: string;
}

interface StartValueRow {
  readonly id: string;
  name: string;
  value: number;
}

const DEFAULT_PHYSICS_PACKS: Readonly<Record<PhysicsEngineKind, string>> = {
  PANDAPOWER_AC_PF: "power_grid",
  PANDAPOWER_DC_OPF: "power_grid",
  SIMPY_DES: "manufacturing",
  PYSD_ODE: "semi_supply",
};

const DEFAULT_PHYSICS_SPECS: Readonly<
  Record<PhysicsEngineKind, Record<string, unknown>>
> = {
  PANDAPOWER_AC_PF: {
    buses: [
      { id: 0, vn_kv: 110.0, min_vm_pu: 0.95, max_vm_pu: 1.05 },
      { id: 1, vn_kv: 110.0, min_vm_pu: 0.95, max_vm_pu: 1.05 },
      { id: 2, vn_kv: 110.0, min_vm_pu: 0.95, max_vm_pu: 1.05 },
    ],
    ext_grids: [
      { bus: 0, vm_pu: 1.0, min_p_mw: 0.0, max_p_mw: 200.0, cost_per_mw: 50.0 },
    ],
    lines: [
      {
        from_bus: 0,
        to_bus: 1,
        length_km: 10.0,
        r_ohm_per_km: 0.05,
        x_ohm_per_km: 0.15,
        c_nf_per_km: 10.0,
        max_i_ka: 0.8,
      },
      {
        from_bus: 1,
        to_bus: 2,
        length_km: 10.0,
        r_ohm_per_km: 0.05,
        x_ohm_per_km: 0.15,
        c_nf_per_km: 10.0,
        max_i_ka: 0.8,
      },
      {
        from_bus: 0,
        to_bus: 2,
        length_km: 12.0,
        r_ohm_per_km: 0.05,
        x_ohm_per_km: 0.15,
        c_nf_per_km: 10.0,
        max_i_ka: 0.8,
      },
    ],
    loads: [{ bus: 2, p_mw: 30.0, q_mvar: 5.0 }],
    gens: [
      {
        bus: 1,
        p_mw: 10.0,
        vm_pu: 1.0,
        min_p_mw: 0.0,
        max_p_mw: 40.0,
        cost_per_mw: 20.0,
      },
    ],
    n_minus_1: true,
  },
  PANDAPOWER_DC_OPF: {
    buses: [
      { id: 0, vn_kv: 110.0, min_vm_pu: 0.95, max_vm_pu: 1.05 },
      { id: 1, vn_kv: 110.0, min_vm_pu: 0.95, max_vm_pu: 1.05 },
      { id: 2, vn_kv: 110.0, min_vm_pu: 0.95, max_vm_pu: 1.05 },
    ],
    ext_grids: [
      { bus: 0, vm_pu: 1.0, min_p_mw: 0.0, max_p_mw: 200.0, cost_per_mw: 50.0 },
    ],
    lines: [
      {
        from_bus: 0,
        to_bus: 1,
        length_km: 10.0,
        r_ohm_per_km: 0.05,
        x_ohm_per_km: 0.15,
        c_nf_per_km: 10.0,
        max_i_ka: 0.8,
      },
      {
        from_bus: 1,
        to_bus: 2,
        length_km: 10.0,
        r_ohm_per_km: 0.05,
        x_ohm_per_km: 0.15,
        c_nf_per_km: 10.0,
        max_i_ka: 0.8,
      },
    ],
    loads: [{ bus: 2, p_mw: 30.0, q_mvar: 5.0 }],
    gens: [
      {
        bus: 1,
        p_mw: 10.0,
        vm_pu: 1.0,
        min_p_mw: 0.0,
        max_p_mw: 40.0,
        cost_per_mw: 20.0,
      },
    ],
  },
  SIMPY_DES: {
    horizon_time: 300.0,
    interarrival_mean: 4.2,
    stations: [
      { name: "prep", capacity: 2, service_time_mean: 1.5 },
      { name: "bottleneck_etch", capacity: 1, service_time_mean: 4.0 },
    ],
  },
  PYSD_ODE: {
    stocks: {
      Inventory: { initial: 100.0, inflow: "Production", outflow: "Demand" },
    },
    constants: { Production: 10.0, Demand: 12.0 },
    initial_time: 0.0,
    final_time: 10.0,
    time_step: 1.0,
  },
};

function extractVarNames(raw: unknown[]): string[] {
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item === "string" && item.trim()) {
      out.push(item.trim());
    } else if (typeof item === "object" && item !== null) {
      const name = (item as { name?: unknown }).name;
      if (typeof name === "string" && name.trim()) {
        out.push(name.trim());
      }
    }
  }
  return out;
}

function isPackDisabledError(err: unknown): boolean {
  if (err instanceof ApiError) {
    if (err.errorCode.toUpperCase() === "PACK_DISABLED") return true;
    if (err.status === 403 && err.message.toUpperCase().includes("PACK")) {
      return true;
    }
  }
  if (err instanceof Error) {
    return err.message.toUpperCase().includes("PACK_DISABLED");
  }
  return false;
}

export function FmuCoSimPanel({
  sandboxId,
  subgraphSlug = "main",
}: FmuCoSimPanelProps) {
  const { isZh, tx, locale, fmtNum } = useI18n();
  const { isDark } = useTheme();
  const { can } = usePrincipal();
  const canSimRun = can("SIM_RUN");

  // FMU Model registry & co-sim state
  const [models, setModels] = useState<FmuModelRecord[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [selectedSlug, setSelectedSlug] = useState("");
  const [registerOpen, setRegisterOpen] = useState(false);
  const [regSlug, setRegSlug] = useState("");
  const [regName, setRegName] = useState("");
  const [regVersion, setRegVersion] = useState<FmiVersion>("2.0");
  const [regPath, setRegPath] = useState("");
  const [regSha, setRegSha] = useState("");
  const [regInputs, setRegInputs] = useState("u_in");
  const [regOutputs, setRegOutputs] = useState("y_out");
  const [registering, setRegistering] = useState(false);

  const [startTime, setStartTime] = useState<number>(0);
  const [stopTime, setStopTime] = useState<number>(10);
  const [stepSize, setStepSize] = useState<number>(0.5);
  const [startValues, setStartValues] = useState<StartValueRow[]>([]);
  const [outputVarsText, setOutputVarsText] = useState("");
  const [fmuRunning, setFmuRunning] = useState(false);
  const [fmuError, setFmuError] = useState<string | null>(null);
  const [fmuResult, setFmuResult] = useState<FmuSimulateResponse | null>(null);

  // Industry Physics state
  const [engineKind, setEngineKind] =
    useState<PhysicsEngineKind>("PANDAPOWER_AC_PF");
  const [packId, setPackId] = useState<string>(
    DEFAULT_PHYSICS_PACKS.PANDAPOWER_AC_PF
  );
  const [physicsSeed, setPhysicsSeed] = useState<number>(42);
  const [physicsSpecJson, setPhysicsSpecJson] = useState<string>(() =>
    JSON.stringify(DEFAULT_PHYSICS_SPECS.PANDAPOWER_AC_PF, null, 2)
  );
  const [physicsRunning, setPhysicsRunning] = useState(false);
  const [packDisabled, setPackDisabled] = useState(false);
  const [physicsError, setPhysicsError] = useState<string | null>(null);
  const [physicsResult, setPhysicsResult] =
    useState<IndustryPhysicsResponse | null>(null);

  const chartRef = useRef<HTMLDivElement | null>(null);
  const chartInstanceRef = useRef<echarts.ECharts | null>(null);

  const loadModels = useCallback(async () => {
    setModelsLoading(true);
    try {
      const res = await axsimApi.listFmuModels(subgraphSlug);
      const list = Array.isArray(res?.items) ? res.items : [];
      setModels(list);
      setSelectedSlug((prev) => {
        if (prev && list.some((m) => m.slug === prev)) return prev;
        return list[0]?.slug ?? "";
      });
    } catch {
      // Allow offline state
    } finally {
      setModelsLoading(false);
    }
  }, [subgraphSlug]);

  useEffect(() => {
    void loadModels();
  }, [loadModels]);

  const activeModel = useMemo(
    () => models.find((m) => m.slug === selectedSlug) ?? null,
    [models, selectedSlug]
  );

  useEffect(() => {
    if (!activeModel) return;
    const outs = extractVarNames(activeModel.output_vars_json ?? []);
    if (outs.length > 0) {
      setOutputVarsText(outs.join(", "));
    }
    const ins = extractVarNames(activeModel.input_vars_json ?? []);
    if (ins.length > 0) {
      setStartValues(
        ins.slice(0, 6).map((name, idx) => ({
          id: `sv-${idx}-${name}`,
          name,
          value: 0,
        }))
      );
    }
  }, [activeModel]);

  const handleRegisterModel = async () => {
    if (!canSimRun) return;
    if (!regSlug.trim() || !regName.trim() || !regPath.trim() || !regSha.trim()) {
      setFmuError(
        tx(
          "请填写模型标识、名称、相对路径与摘要",
          "Slug, display name, relative path, and SHA-256 are required"
        )
      );
      return;
    }
    setRegistering(true);
    setFmuError(null);
    try {
      const saved = await axsimApi.registerFmuModel({
        subgraph_slug: subgraphSlug,
        slug: regSlug.trim(),
        display_name: regName.trim(),
        fmi_version: regVersion,
        storage_rel_path: regPath.trim(),
        sha256_hex: regSha.trim(),
        input_vars_json: regInputs
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
        output_vars_json: regOutputs
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
      });
      setRegisterOpen(false);
      setRegSlug("");
      setRegName("");
      setRegPath("");
      setRegSha("");
      await loadModels();
      setSelectedSlug(saved.slug);
    } catch (err) {
      setFmuError(err instanceof Error ? err.message : String(err));
    } finally {
      setRegistering(false);
    }
  };

  const handleRunFmu = async () => {
    if (!canSimRun || !sandboxId || !selectedSlug.trim()) {
      setFmuError(tx("请先选择物理仿真模型", "Select an FMU model first"));
      return;
    }
    if (stepSize <= 0 || stopTime <= startTime) {
      setFmuError(
        tx(
          "结束时间须大于起始时间且步长大于 0",
          "Stop time must exceed start time and step size must be > 0"
        )
      );
      return;
    }
    const startMap: Record<string, number> = {};
    for (const row of startValues) {
      if (row.name.trim()) {
        startMap[row.name.trim()] = row.value;
      }
    }
    const outVars = outputVarsText
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);

    setFmuRunning(true);
    setFmuError(null);
    try {
      const resp = await axsimApi.runFmuSandbox(
        sandboxId,
        {
          model_slug: selectedSlug.trim(),
          start_time: startTime,
          stop_time: stopTime,
          step_size: stepSize,
          ...(Object.keys(startMap).length > 0
            ? { start_values: startMap }
            : {}),
          ...(outVars.length > 0 ? { output_vars: outVars } : {}),
        },
        subgraphSlug
      );
      setFmuResult(resp);
    } catch (err) {
      setFmuError(err instanceof Error ? err.message : String(err));
    } finally {
      setFmuRunning(false);
    }
  };

  const handleEngineChange = (next: PhysicsEngineKind) => {
    setEngineKind(next);
    setPackId(DEFAULT_PHYSICS_PACKS[next]);
    setPhysicsSpecJson(JSON.stringify(DEFAULT_PHYSICS_SPECS[next], null, 2));
    setPackDisabled(false);
    setPhysicsError(null);
  };

  const handleRunPhysics = async () => {
    if (!canSimRun) return;
    let parsedSpec: Record<string, unknown>;
    try {
      const raw: unknown = JSON.parse(physicsSpecJson);
      if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
        setPhysicsError(
          tx("物理仿真配置须为 JSON 对象", "Physics spec must be a JSON object")
        );
        return;
      }
      parsedSpec = raw as Record<string, unknown>;
    } catch (err) {
      setPhysicsError(
        err instanceof Error
          ? err.message
          : tx("配置 JSON 语法错误", "Invalid spec JSON")
      );
      return;
    }

    setPhysicsRunning(true);
    setPackDisabled(false);
    setPhysicsError(null);
    try {
      const resp = await axsimApi.runIndustryPhysics({
        pack_id: packId.trim(),
        engine_kind: engineKind,
        spec_json: parsedSpec,
        random_seed: Math.max(0, Math.trunc(physicsSeed)),
      });
      setPhysicsResult(resp);
    } catch (err) {
      if (isPackDisabledError(err)) {
        setPackDisabled(true);
      } else {
        setPhysicsError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      setPhysicsRunning(false);
    }
  };

  const outputSeriesNames = useMemo(
    () => Object.keys(fmuResult?.outputs ?? {}),
    [fmuResult]
  );

  // ECharts trajectory chart with safe unmount dispose
  useEffect(() => {
    if (!fmuResult || outputSeriesNames.length === 0) return;
    const el = chartRef.current;
    if (!el) return;
    const chart = echarts.init(el, undefined, {
      width: el.clientWidth > 0 ? el.clientWidth : 480,
      height: el.clientHeight > 0 ? el.clientHeight : 260,
    });
    chartInstanceRef.current = chart;

    const ro = new ResizeObserver(() => {
      if (!chart.isDisposed() && el.clientWidth > 0 && el.clientHeight > 0) {
        chart.resize({ width: el.clientWidth, height: el.clientHeight });
      }
    });
    ro.observe(el);

    return () => {
      ro.disconnect();
      chartInstanceRef.current = null;
      try {
        if (!chart.isDisposed()) {
          chart.dispose();
        }
      } catch {
        // Ignore zero-size canvas dispose error
      }
    };
  }, [fmuResult, outputSeriesNames.length]);

  useEffect(() => {
    const chart = chartInstanceRef.current;
    if (!chart || chart.isDisposed() || !fmuResult || outputSeriesNames.length === 0) {
      return;
    }
    const surface = getChartSurfaceTokens(isDark);
    const palette = getChartPalette(isDark);
    const fgColor = surface.text;
    const mutedColor = surface.subtext;
    const gridBorder = surface.axisLine;
    const splitBorder = surface.splitLine;
    const cardBg = surface.tooltipBg;
    const tooltipBorder = surface.tooltipBorder;

    const xLabels = (fmuResult.timestamps ?? []).map((t) =>
      Number.isFinite(t) ? t.toFixed(2) : String(t)
    );

    const series: echarts.SeriesOption[] = outputSeriesNames.map(
      (varName, idx) => ({
        name: varName,
        type: "line",
        smooth: false,
        showSymbol: xLabels.length <= 40,
        symbolSize: 4,
        data: fmuResult.outputs[varName] ?? [],
        lineStyle: {
          color: palette[idx % palette.length],
          width: 2,
        },
        itemStyle: {
          color: palette[idx % palette.length],
        },
      })
    );

    chart.setOption(
      {
        animation: false,
        legend: {
          top: 2,
          right: 10,
          textStyle: { color: mutedColor, fontSize: 11 },
        },
        grid: { top: 32, right: 20, bottom: 28, left: 50 },
        tooltip: {
          trigger: "axis",
          backgroundColor: cardBg,
          borderColor: tooltipBorder,
          textStyle: { color: fgColor, fontSize: 11 },
        },
        xAxis: {
          type: "category",
          data: xLabels,
          axisLine: { lineStyle: { color: gridBorder } },
          axisLabel: { color: mutedColor, fontSize: 10 },
        },
        yAxis: {
          type: "value",
          splitLine: { lineStyle: { color: splitBorder, type: "dashed" } },
          axisLabel: { color: mutedColor, fontSize: 10 },
        },
        series,
      },
      true
    );
    chart.resize();
  }, [fmuResult, isDark, outputSeriesNames]);

  const physicsHighlights = useMemo(() => {
    const res = physicsResult?.result_json;
    if (!res || typeof res !== "object") return [];
    const pairs: Array<{ label: string; value: string }> = [];
    if (Array.isArray(res.bus_vm_pu)) {
      const nums = res.bus_vm_pu.filter((v): v is number => typeof v === "number");
      if (nums.length > 0) {
        pairs.push({
          label: tx("母线电压区间 (pu)", "Bus Voltage (pu)"),
          value: `${Math.min(...nums).toFixed(3)} ~ ${Math.max(...nums).toFixed(3)}`,
        });
      }
    }
    if (Array.isArray(res.n_minus_1_contingencies)) {
      pairs.push({
        label: tx("N-1 校验场景", "N-1 Scenarios"),
        value: String(res.n_minus_1_contingencies.length),
      });
    }
    if (typeof res.completed_jobs === "number") {
      pairs.push({
        label: tx("完工任务数", "Completed Jobs"),
        value: fmtNum(res.completed_jobs, 0),
      });
    }
    if (typeof res.bottleneck_station === "string") {
      pairs.push({
        label: tx("瓶颈工位", "Bottleneck Station"),
        value: res.bottleneck_station,
      });
    }
    if (res.final_values && typeof res.final_values === "object") {
      for (const [k, v] of Object.entries(
        res.final_values as Record<string, unknown>
      ).slice(0, 4)) {
        if (typeof v === "number") {
          pairs.push({ label: k, value: fmtNum(v, 3) });
        }
      }
    }
    return pairs;
  }, [fmtNum, physicsResult, tx]);

  return (
    <div className="space-y-4" data-testid="axsim-fmu-panel">
      {/* Upper Section: FMU Model Registry & Co-Simulation */}
      <Card className="p-4 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle pb-2.5">
          <div className="flex items-center gap-2 text-sm font-semibold">
            <Cpu className="h-4 w-4 text-xblue" />
            <span>{tx("FMI 物理协同仿真", "FMI Co-Simulation")}</span>
            <Badge variant="outline">
              {tx(`${models.length} 模型`, `${models.length} models`)}
            </Badge>
          </div>
          <div className="flex items-center gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => void loadModels()}
              disabled={modelsLoading}
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${modelsLoading ? "animate-spin" : ""}`}
              />
              {tx("刷新", "Refresh")}
            </Button>
            {canSimRun && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => setRegisterOpen((v) => !v)}
                data-testid="axsim-fmu-register-toggle"
              >
                <Plus className="h-3.5 w-3.5" />
                {tx("注册模型", "Register FMU")}
              </Button>
            )}
            <Button
              type="button"
              size="sm"
              disabled={!canSimRun || fmuRunning || !selectedSlug || !sandboxId}
              onClick={() => void handleRunFmu()}
              data-testid="axsim-fmu-run"
            >
              <Play className="h-3.5 w-3.5" />
              {fmuRunning ? tx("仿真中…", "Running…") : tx("运行仿真", "Run FMU")}
            </Button>
          </div>
        </div>

        {fmuError && (
          <div className="rounded-md border border-[var(--status-err-border)] bg-[var(--status-err-bg)] px-3 py-2 text-xs text-[var(--status-err-fg)]">
            {fmuError}
          </div>
        )}

        {/* Register FMU Model Form */}
        {registerOpen && (
          <div
            className="rounded-lg border border-xblue/35 bg-muted/20 p-3 space-y-2.5 text-xs"
            data-testid="axsim-fmu-register-form"
          >
            <div className="font-semibold">
              {tx("注册受控 .fmu 模型资产", "Register Controlled .fmu Asset")}
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  {tx("模型标识", "Model Slug")}
                </label>
                <Input
                  value={regSlug}
                  onChange={(e) => setRegSlug(e.target.value)}
                  placeholder="thermal-plant-v1"
                  className="font-mono-tech"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  {tx("显示名称", "Display Name")}
                </label>
                <Input
                  value={regName}
                  onChange={(e) => setRegName(e.target.value)}
                  placeholder={tx("热工回路模型", "Thermal Loop Model")}
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  {tx("FMI 版本", "FMI Version")}
                </label>
                <Select
                  value={regVersion}
                  onChange={(e) => setRegVersion(e.target.value as FmiVersion)}
                  className="w-full"
                >
                  <option value="2.0">{translateV7SimFlowEnum("2.0", locale)}</option>
                  <option value="3.0">{translateV7SimFlowEnum("3.0", locale)}</option>
                </Select>
              </div>
              <div className="sm:col-span-2 space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  {tx("受控存储相对路径", "Storage Relative Path")}
                </label>
                <Input
                  value={regPath}
                  onChange={(e) => setRegPath(e.target.value)}
                  placeholder="fmu/thermal_plant.fmu"
                  className="font-mono-tech"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  SHA-256
                </label>
                <Input
                  value={regSha}
                  onChange={(e) => setRegSha(e.target.value)}
                  placeholder="64-hex digest"
                  className="font-mono-tech"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  {tx("输入变量 (逗号分隔)", "Input Vars (CSV)")}
                </label>
                <Input
                  value={regInputs}
                  onChange={(e) => setRegInputs(e.target.value)}
                  placeholder="u_in, setpoint"
                  className="font-mono-tech"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  {tx("输出变量 (逗号分隔)", "Output Vars (CSV)")}
                </label>
                <Input
                  value={regOutputs}
                  onChange={(e) => setRegOutputs(e.target.value)}
                  placeholder="y_out, temp"
                  className="font-mono-tech"
                />
              </div>
              <div className="flex items-end justify-end gap-2">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => setRegisterOpen(false)}
                >
                  {tx("取消", "Cancel")}
                </Button>
                <Button
                  type="button"
                  size="sm"
                  disabled={registering}
                  onClick={() => void handleRegisterModel()}
                  data-testid="axsim-fmu-register-submit"
                >
                  {registering ? tx("提交中…", "Saving…") : tx("保存注册", "Save")}
                </Button>
              </div>
            </div>
          </div>
        )}

        {/* Co-Sim Run Parameters */}
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-3 text-xs items-end">
          <div className="lg:col-span-2 space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("物理模型资产", "FMU Asset")}
            </label>
            <Select
              value={selectedSlug}
              onChange={(e) => setSelectedSlug(e.target.value)}
              className="w-full"
              data-testid="axsim-fmu-model-select"
            >
              {models.length === 0 && (
                <option value="">{tx("暂无已注册模型", "No FMU models")}</option>
              )}
              {models.map((m) => (
                <option key={m.id} value={m.slug}>
                  {m.display_name} ({m.slug} · FMI {m.fmi_version})
                </option>
              ))}
            </Select>
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("起始时间", "Start Time")}
            </label>
            <NumberInput value={startTime} step={0.5} onChange={setStartTime} />
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("结束时间", "Stop Time")}
            </label>
            <NumberInput value={stopTime} step={1} onChange={setStopTime} />
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("仿真步长", "Step Size")}
            </label>
            <NumberInput
              value={stepSize}
              min={0.001}
              step={0.1}
              onChange={setStepSize}
            />
          </div>
        </div>

        {/* Input / Output Variable Mappings */}
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3 text-xs">
          <div className="rounded-md border border-border-subtle bg-muted/15 p-3 space-y-2">
            <div className="flex items-center justify-between">
              <span className="font-medium">
                {tx("输入初值映射", "Input Start Values")}
              </span>
              <button
                type="button"
                onClick={() =>
                  setStartValues((prev) => [
                    ...prev,
                    { id: `sv-${Date.now()}`, name: "", value: 0 },
                  ])
                }
                className="inline-flex items-center gap-1 text-[11px] text-xblue hover:underline cursor-pointer"
              >
                <Plus className="h-3 w-3" />
                {tx("新增映射", "Add")}
              </button>
            </div>
            {startValues.length === 0 ? (
              <div className="text-[11px] text-muted-foreground">
                {tx("使用模型默认初值", "Using model default start values")}
              </div>
            ) : (
              <div className="space-y-1.5">
                {startValues.map((row) => (
                  <div key={row.id} className="flex items-center gap-2">
                    <Input
                      value={row.name}
                      onChange={(e) =>
                        setStartValues((prev) =>
                          prev.map((item) =>
                            item.id === row.id
                              ? { ...item, name: e.target.value }
                              : item
                          )
                        )
                      }
                      placeholder="u_in"
                      className="h-7 font-mono-tech"
                    />
                    <NumberInput
                      value={row.value}
                      step={0.5}
                      onChange={(num) =>
                        setStartValues((prev) =>
                          prev.map((item) =>
                            item.id === row.id ? { ...item, value: num } : item
                          )
                        )
                      }
                      className="w-28"
                    />
                    <button
                      type="button"
                      onClick={() =>
                        setStartValues((prev) =>
                          prev.filter((item) => item.id !== row.id)
                        )
                      }
                      className="text-muted-foreground hover:text-red-500 cursor-pointer"
                      aria-label={tx("移除输入映射", "Remove input mapping")}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>

          <div className="rounded-md border border-border-subtle bg-muted/15 p-3 space-y-2">
            <label className="font-medium block">
              {tx("输出观测变量 (逗号分隔)", "Output Variables (CSV)")}
            </label>
            <Input
              value={outputVarsText}
              onChange={(e) => setOutputVarsText(e.target.value)}
              placeholder="y_out, temperature"
              className="font-mono-tech"
              data-testid="axsim-fmu-output-vars"
            />
            {activeModel && (
              <div className="flex flex-wrap items-center gap-1.5 text-[10px] text-muted-foreground font-mono-tech">
                <span>FMI {activeModel.fmi_version}</span>
                <span>·</span>
                <span>sha256: {activeModel.sha256_hex.slice(0, 12)}…</span>
              </div>
            )}
          </div>
        </div>

        {/* Trajectory Chart */}
        {fmuResult && outputSeriesNames.length > 0 ? (
          <div className="space-y-2 pt-1">
            <div className="flex items-center justify-between text-xs">
              <div className="flex items-center gap-2 font-medium">
                <span>{tx("输出轨迹曲线", "Output Trajectories")}</span>
                <Badge variant="xblue">FMI {fmuResult.fmi_version}</Badge>
                <Badge variant="outline">
                  {tx(
                    `${fmuResult.timestamps.length} 步`,
                    `${fmuResult.timestamps.length} steps`
                  )}
                </Badge>
              </div>
              <span className="font-mono-tech text-[11px] text-muted-foreground">
                {fmtNum(fmuResult.duration_ms, 0)} ms
              </span>
            </div>
            <div
              ref={chartRef}
              data-testid="axsim-fmu-trajectory-chart"
              className="w-full h-[260px]"
            />
          </div>
        ) : (
          <div data-testid="axsim-fmu-trajectory-chart">
            <EmptyState
              title={tx(
                "选择已注册物理模型后运行协同仿真",
                "Select a registered FMU model and run co-simulation"
              )}
            />
          </div>
        )}
      </Card>

      {/* Lower Section: Industry Physics Benchmark / Comparison */}
      <Card className="p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle pb-2.5">
          <div className="flex items-center gap-2 text-sm font-semibold">
            <Zap className="h-4 w-4 text-xblue" />
            <span>{tx("行业物理仿真对照", "Industry Physics Simulation")}</span>
          </div>
          <Button
            type="button"
            size="sm"
            disabled={!canSimRun || physicsRunning}
            onClick={() => void handleRunPhysics()}
            data-testid="axsim-physics-run"
          >
            <Play className="h-3.5 w-3.5" />
            {physicsRunning
              ? tx("求解中…", "Running…")
              : tx("运行对照", "Run Physics")}
          </Button>
        </div>

        {packDisabled && (
          <div
            data-testid="axsim-physics-pack-disabled"
            className="flex items-start gap-2 rounded-md border border-[var(--status-warn-border)] bg-[var(--status-warn-bg)] px-3 py-2.5 text-xs text-[var(--status-warn-fg)]"
          >
            <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
            <div className="space-y-0.5">
              <div className="font-semibold">
                {translateV7SimFlowEnum("PACK_DISABLED", locale)} ({packId})
              </div>
              <div>{pickV7Label(V7_SIM_FLOW_LABELS.packDisabledHint, isZh)}</div>
            </div>
          </div>
        )}

        {physicsError && (
          <div className="rounded-md border border-[var(--status-err-border)] bg-[var(--status-err-bg)] px-3 py-2 text-xs text-[var(--status-err-fg)]">
            {physicsError}
          </div>
        )}

        <div className="grid grid-cols-1 sm:grid-cols-3 gap-3 text-xs">
          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("物理引擎", "Physics Engine")}
            </label>
            <Select
              value={engineKind}
              onChange={(e) =>
                handleEngineChange(e.target.value as PhysicsEngineKind)
              }
              className="w-full"
              data-testid="axsim-physics-engine-select"
            >
              {PHYSICS_ENGINE_KINDS.map((kind) => (
                <option key={kind} value={kind}>
                  {translateV7SimFlowEnum(kind, locale)}
                </option>
              ))}
            </Select>
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("行业扩展包", "Extension Pack")}
            </label>
            <Input
              value={packId}
              onChange={(e) => {
                setPackId(e.target.value);
                setPackDisabled(false);
              }}
              placeholder="power_grid"
              className="font-mono-tech"
              data-testid="axsim-physics-pack-input"
            />
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("随机种子", "Seed")}
            </label>
            <NumberInput
              value={physicsSeed}
              min={0}
              step={1}
              onChange={(n) => setPhysicsSeed(Math.trunc(n))}
            />
          </div>
        </div>

        <div className="space-y-1">
          <div className="flex items-center justify-between text-xs">
            <label className="text-[11px] text-muted-foreground">
              {tx("求解配置 (JSON)", "Simulation Spec (JSON)")}
            </label>
            <button
              type="button"
              onClick={() =>
                setPhysicsSpecJson(
                  JSON.stringify(DEFAULT_PHYSICS_SPECS[engineKind], null, 2)
                )
              }
              className="inline-flex items-center gap-1 text-[11px] text-xblue hover:underline cursor-pointer"
            >
              <RotateCcw className="h-3 w-3" />
              {tx("重置模板", "Reset Spec")}
            </button>
          </div>
          <Textarea
            rows={6}
            value={physicsSpecJson}
            onChange={(e) => setPhysicsSpecJson(e.target.value)}
            className="font-mono-tech text-[11px]"
            data-testid="axsim-physics-spec-input"
          />
        </div>

        {physicsResult && (
          <div
            className="rounded-lg border border-border-subtle bg-muted/20 p-3 space-y-2.5 text-xs"
            data-testid="axsim-physics-result"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Badge variant={physicsResult.converged ? "success" : "warning"}>
                  {physicsResult.converged
                    ? tx("已收敛", "Converged")
                    : tx("未收敛", "Unconverged")}
                </Badge>
                <Badge variant="xblue">
                  {translateV7SimFlowEnum(physicsResult.engine_kind, locale)}
                </Badge>
              </div>
              <span className="font-mono-tech text-[11px] text-muted-foreground">
                {fmtNum(physicsResult.duration_ms, 0)} ms
              </span>
            </div>

            {physicsHighlights.length > 0 && (
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                {physicsHighlights.map((h) => (
                  <div
                    key={h.label}
                    className="rounded-md border border-border-subtle bg-card px-2.5 py-2"
                  >
                    <div className="text-[10px] text-muted-foreground truncate">
                      {h.label}
                    </div>
                    <div className="font-mono-tech text-xs font-semibold mt-0.5 truncate">
                      {h.value}
                    </div>
                  </div>
                ))}
              </div>
            )}

            <pre className="max-h-44 overflow-auto rounded-md border border-border-subtle bg-card p-2.5 font-mono-tech text-[11px]">
              {JSON.stringify(physicsResult.result_json, null, 2)}
            </pre>
          </div>
        )}
      </Card>
    </div>
  );
}

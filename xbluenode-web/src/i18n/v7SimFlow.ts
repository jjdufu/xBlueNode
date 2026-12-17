import { ENUM_LABELS, type BilingualLabel } from "./enums";
import type { Locale } from "./index";
import type {
  CausalRunKind,
  FlowOperator,
  ForecastModelKind,
  ForecastReconciliation,
  MonteCarloSamplerKind,
  OptimizeSolverKind,
  PhysicsEngineKind,
} from "@/lib/api/enums";
import type { OptimizeDirection } from "@/lib/api/axsim";

export const V7_SIM_FLOW_ENUM_LABELS: Readonly<Record<string, BilingualLabel>> =
  {
    // Prescriptive Optimization Solvers
    ORTOOLS_CPSAT: { zh: "组合排程", en: "CP-SAT Scheduling" },
    ORTOOLS_VRP: { zh: "路径调度", en: "Vehicle Routing" },
    HIGHS_MIP: { zh: "线性规划", en: "Linear / MIP" },
    SCIP_MINLP: { zh: "混合整数非线性", en: "MINLP Solver" },
    CASADI_NMPC: { zh: "非线性控制", en: "Nonlinear MPC" },

    // Optimization Status & Direction
    OPTIMAL: { zh: "全局最优", en: "Optimal" },
    FEASIBLE: { zh: "可行解", en: "Feasible" },
    INFEASIBLE: { zh: "无可行解", en: "Infeasible" },
    TIMEOUT: { zh: "求解超时", en: "Timeout" },
    PENDING: { zh: "待求解", en: "Pending" },
    RUNNING: { zh: "求解中", en: "Running" },
    FAILED: { zh: "求解失败", en: "Failed" },
    MINIMIZE: { zh: "最小化", en: "Minimize" },
    MAXIMIZE: { zh: "最大化", en: "Maximize" },

    // Causal Discovery, RCA & Influence Diagram
    DISCOVERY_PCMCI: { zh: "时序因果发现", en: "PCMCI Discovery" },
    DISCOVERY_LPCMCI: { zh: "含隐变量发现", en: "LPCMCI Discovery" },
    RCA_ANOMALY: { zh: "单点异常归因", en: "Anomaly RCA" },
    RCA_DISTRIBUTION_SHIFT: { zh: "分布漂移归因", en: "Shift RCA" },
    INFLUENCE_MEU: { zh: "影响图决策", en: "Influence MEU" },

    // Monte Carlo Samplers
    SOBOL_QMC: { zh: "准蒙特卡洛", en: "Sobol QMC" },
    PSEUDO_RANDOM: { zh: "伪随机抽样", en: "Pseudo-Random" },

    // Industry Physics Engines & FMI Versions
    PANDAPOWER_AC_PF: { zh: "电网潮流", en: "AC Power Flow" },
    PANDAPOWER_DC_OPF: { zh: "直流最优潮流", en: "DC Optimal Flow" },
    PYSD_ODE: { zh: "系统动力学", en: "System Dynamics" },
    SIMPY_DES: { zh: "离散排队", en: "Discrete Queue" },
    "2.0": { zh: "FMI 2.0", en: "FMI 2.0" },
    "3.0": { zh: "FMI 3.0", en: "FMI 3.0" },

    // Flow Science Operators
    OPTIMIZE_SOLVE: { zh: "方案寻优", en: "Optimize" },
    CAUSAL_RCA: { zh: "根因定位", en: "Root Cause" },
    ENTITY_RESOLVE: { zh: "实体对齐", en: "Entity Match" },
    FORECAST_SERIES: { zh: "时序预测", en: "Forecast" },
    FMU_CO_SIM: { zh: "物理仿真", en: "Co-Simulation" },

    // Entity Resolution & Forecast Operator Enums
    DEDUPE: { zh: "单表去重", en: "Deduplicate" },
    LINK: { zh: "跨表链接", en: "Cross-Table Link" },
    AUTO_ARIMA: { zh: "自动自回归", en: "Auto ARIMA" },
    AUTO_ETS: { zh: "指数平滑", en: "Auto ETS" },
    AUTO_THETA: { zh: "Theta 趋势", en: "Auto Theta" },
    SEASONAL_NAIVE: { zh: "季节基准", en: "Seasonal Naive" },
    LIGHTGBM_CONFORMAL: { zh: "梯度提升共形", en: "LightGBM Conformal" },
    NONE: { zh: "不协调", en: "None" },
    BOTTOM_UP: { zh: "自底向上", en: "Bottom-Up" },
    TOP_DOWN: { zh: "自顶向下", en: "Top-Down" },
    MINT_SHRINK: { zh: "最小迹协调", en: "MinT Shrink" },

    // Governance & Maturity
    PACK_DISABLED: { zh: "扩展包未启用", en: "Pack Disabled" },
    PROPOSED: { zh: "待确认", en: "Proposed" },
    CONFIRMED: { zh: "已确认", en: "Confirmed" },
  };

export function pickV7Label(label: BilingualLabel, isZh: boolean): string {
  return isZh ? label.zh : label.en;
}

export function translateV7SimFlowEnum(
  code: string | null | undefined,
  locale: Locale
): string {
  if (!code) return "-";
  const upper = code.toUpperCase();
  const direct =
    V7_SIM_FLOW_ENUM_LABELS[code] ??
    V7_SIM_FLOW_ENUM_LABELS[upper] ??
    ENUM_LABELS[code] ??
    ENUM_LABELS[upper];
  if (direct) {
    return locale === "zh-CN" ? direct.zh : direct.en;
  }
  return code;
}

export const OPTIMIZE_SOLVER_KINDS: readonly OptimizeSolverKind[] = [
  "ORTOOLS_CPSAT",
  "ORTOOLS_VRP",
  "HIGHS_MIP",
  "SCIP_MINLP",
  "CASADI_NMPC",
];

export const OPTIMIZE_DIRECTIONS: readonly OptimizeDirection[] = [
  "MINIMIZE",
  "MAXIMIZE",
];

export const CAUSAL_DISCOVERY_KINDS: readonly Extract<
  CausalRunKind,
  "DISCOVERY_PCMCI" | "DISCOVERY_LPCMCI"
>[] = ["DISCOVERY_PCMCI", "DISCOVERY_LPCMCI"];

export const CAUSAL_RCA_KINDS: readonly Extract<
  CausalRunKind,
  "RCA_ANOMALY" | "RCA_DISTRIBUTION_SHIFT"
>[] = ["RCA_ANOMALY", "RCA_DISTRIBUTION_SHIFT"];

export const MONTE_CARLO_SAMPLER_KINDS: readonly MonteCarloSamplerKind[] = [
  "SOBOL_QMC",
  "PSEUDO_RANDOM",
];

export const PHYSICS_ENGINE_KINDS: readonly PhysicsEngineKind[] = [
  "PANDAPOWER_AC_PF",
  "PANDAPOWER_DC_OPF",
  "SIMPY_DES",
  "PYSD_ODE",
];

export const FORECAST_MODEL_KINDS: readonly ForecastModelKind[] = [
  "AUTO_ETS",
  "AUTO_ARIMA",
  "AUTO_THETA",
  "SEASONAL_NAIVE",
  "LIGHTGBM_CONFORMAL",
];

export const FORECAST_RECONCILIATIONS: readonly ForecastReconciliation[] = [
  "NONE",
  "BOTTOM_UP",
  "TOP_DOWN",
  "MINT_SHRINK",
];

export type ScienceFlowOperator = Extract<
  FlowOperator,
  | "OPTIMIZE_SOLVE"
  | "CAUSAL_RCA"
  | "ENTITY_RESOLVE"
  | "FORECAST_SERIES"
  | "FMU_CO_SIM"
>;

export const SCIENCE_FLOW_OPERATORS: readonly ScienceFlowOperator[] = [
  "OPTIMIZE_SOLVE",
  "CAUSAL_RCA",
  "ENTITY_RESOLVE",
  "FORECAST_SERIES",
  "FMU_CO_SIM",
];

export const V7_SIM_FLOW_LABELS = {
  optimizeTitle: { zh: "自动寻优", en: "Optimize" },
  discoveryTitle: { zh: "因果发现", en: "Discovery" },
  rcaTitle: { zh: "根因归因", en: "Root Cause" },
  influenceTitle: { zh: "影响决策", en: "Influence" },
  sensitivityTab: { zh: "敏感性", en: "Sensitivity" },
  fmuTab: { zh: "物理仿真", en: "Physics" },
  saveToScenario: { zh: "转存方案", en: "Save Scenario" },
  partialMerge: { zh: "部分合并", en: "Partial Merge" },
  forwardVerified: { zh: "前向复核通过", en: "Forward Verified" },
  forwardUnverified: { zh: "复核存在违约", en: "Verification Breached" },
  packDisabledHint: {
    zh: "所选行业扩展包尚未启用，请在扩展包治理开启后重试。",
    en: "Selected industry extension pack is disabled. Enable it in Pack Governance first.",
  },
} as const satisfies Record<string, BilingualLabel>;

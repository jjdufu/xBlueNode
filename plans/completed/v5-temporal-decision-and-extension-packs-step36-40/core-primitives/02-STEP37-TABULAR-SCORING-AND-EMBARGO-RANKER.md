# 02 · Step 37：截面评分卡、状态边界分类器、防泄漏树排序引擎与 `EXTENSION_FEED` 框架

本步在 `axpoint-parser`（Python 3.11 Sidecar）与 `axpoint-analytics` 之间构建**领域无关的时序特征打分、系统状态识别、防泄漏机器学习排序及受控扩展源底座**：
1. **声明式双栏/多栏合成评分卡（`scorecard.py`）**：用向量化 `Polars` 表达式计算「横截面动态基准 + 多组正负加减分细项」，一次扫描同时输出标量总分与前端行内抽屉可直接消费的结构化归因 JSON；
2. **带边界裕度诊断的多状态分类器（`regime.py`）**：基于多周期滚动指标判定离散系统状态码，并输出 `boundary_margin`（距最近状态切换边界的归一化距离），消除临界状态跳变黑盒；
3. **强制 `Embargo` 隔离带的截面排序树（`ranker.py`）**：基于 `LightGBM` 训练跨期超额排序模型，物理阻断未结算标签泄漏，输出逐行特征贡献度（SHAP），并强制新模型落入 `PROPOSED` 草稿态；
4. **单一通用扩展源框架（`EXTENSION_FEED`）**：不为具体外部网站增设专用枚举，统一由 `ExtensionFeedConnector` 在校验 Core 下发的租户启用签名头后动态调用对应扩展包的数据提供器。

总览索引与工程约束见 [00-V5-MASTER-INDEX.md](../00-V5-MASTER-INDEX.md)、[IRON_RULES.md](../../../../IRON_RULES.md) 与 [A1-CONVENTIONS-ENUMS-ROUTES.md](../../../../docs/standards/A1-CONVENTIONS-ENUMS-ROUTES.md)。

---

## 37.0 目标、前置与契约

- **目标**：
  1. 在 `axpoint-parser` 新增 `scoring/` 包（`specs.py`、`scorecard.py`、`regime.py`、`ranker.py`），通过 `mypy --strict`、`ruff` 与 `python-guard.py` 静态检查。
  2. 实现内部 Sidecar 接口 `POST /scoring/evaluate`（规则评分卡 + 状态分类 + 已确认模型推理写湖）与 `POST /scoring/train`（带多时间窗口样本外核验的防泄漏树训练，产出模型文件与评估指标，注册为 `PROPOSED`）。
  3. 实现 `connectors/extension_feed.py`，当请求未携带合法 `X-AxPoint-Enabled-Pack` 头或对应包未启用时，立即返回 `HTTP 403`（`error_code = "PACK_DISABLED"`）。
- **前置**：L22 先行契约 PR 已合入（`0025` 迁移与 `an_score_models`、`ConnectorType::ExtensionFeed` 已就绪）。
- **覆盖能力项**：
  - `C100`：`step37` `"scorecard-breakdown-exact"`、`"embargo-zero-leakage"`、`"score-model-proposed-isolated"`
  - `D27`：`step37` `"extension-feed-disabled-403"`

### 文件变更清单

| 负责角色 | 动作 | 路径 | 内容 |
| :--- | :--- | :--- | :--- |
| `squad-data` | 修改 / 新建 | `axpoint-parser/pyproject.toml`、`axpoint-parser/main.py`、`axpoint-parser/scoring/{__init__.py,specs.py,scorecard.py,regime.py,ranker.py}` | 引入 `lightgbm` 依赖，实现向量化规则评分卡、状态边界分类器与带 `Embargo` 隔离带的排序树引擎 |
| `squad-data` | 新建 / 修改 | `axpoint-parser/connectors/{extension_feed.py,registry.py}`、`axpoint-parser/packs/__init__.py`、`axpoint-parser/tests/{test_scoring_embargo.py,test_extension_feed.py}` | 注册 `EXTENSION_FEED` 连接器，实现扩展包提供器发现与未启用拦截单测 |
| `squad-analytics-guard` | 修改 / 新建 | `axpoint-core/crates/axpoint-db/src/analytics_repo.rs`、`axpoint-core/crates/axpoint-server/src/routes/analytics.rs` | 实现 `an_score_models` 增删查与 `POST /api/analytics/score-models/{id}/promote`（`PROPOSED -> CONFIRMED` 原子切换与审计） |
| `squad-qa` | 新建 | `scripts/gate/step37.sh` | 执行未来极值污染零泄漏红队断言、评分细项加总恒等断言、`PROPOSED` 隔离断言与 `EXTENSION_FEED` 阻断断言 |

---

## 37.1 声明式评分卡与防泄漏树排序契约（`axpoint-parser/scoring/specs.py`）

```python
from __future__ import annotations

from typing import Literal
from pydantic import BaseModel, Field, model_validator


class RuleBucketSpec(BaseModel):
    """Single monotonic or range-gated scoring rule item within a scorecard column."""

    key: str = Field(pattern=r"^[a-z][a-z0-9_]{1,47}$")
    label_zh: str
    label_en: str
    expr_kind: Literal["RANGE", "PERCENTILE_BAND", "BOOLEAN_FLAG"]
    source_col: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    low: float | None = None
    high: float | None = None
    points: float
    mute_when_null: bool = True


class ScorecardGroupSpec(BaseModel):
    """Named factor column (e.g. left fundamental column vs right technical/flow column)."""

    group_key: str = Field(pattern=r"^[a-z][a-z0-9_]{1,31}$")
    title_zh: str
    title_en: str
    max_items: int = Field(default=8, ge=1, le=16)
    items: list[RuleBucketSpec]


class CompositeScorecardSpec(BaseModel):
    """Interpretable bounded composite scorecard specification."""

    baseline_mode: Literal["CROSS_SECTION_MEDIAN", "FIXED"] = "CROSS_SECTION_MEDIAN"
    fixed_baseline: float = 100.0
    min_score: float = 0.0
    max_score: float = 200.0
    groups: list[ScorecardGroupSpec]


class TemporalRankerTrainRequest(BaseModel):
    """Purged walk-forward tabular ranking model training contract."""

    model_key: str = Field(pattern=r"^[a-z][a-z0-9_]{1,62}$")
    source_table: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    time_col: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    entity_col: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    group_col: str | None = Field(default=None, pattern=r"^[a-z][a-z0-9_]{0,62}$")
    feature_cols: list[str]
    label_col: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    horizon_steps: int = Field(ge=1, le=250)
    embargo_steps: int = Field(ge=1, le=250)
    train_end_step: str
    validation_windows: list[tuple[str, str]]
    deterministic_seed: int = 202605

    @model_validator(mode="after")
    def _enforce_embargo_ceiling(self) -> TemporalRankerTrainRequest:
        if self.embargo_steps < self.horizon_steps:
            raise ValueError("embargo_steps must be >= horizon_steps to prevent label leakage")
        return self
```

### 核心不变量与防泄漏保证
1. **分项求和恒等式**：每一栏 `items` 实际生效得分之和严格等于栏头小计，`clip(baseline + sum(groups), min_score, max_score)` 严格等于展示总分；缺失值或被标记为不计分的项输出 `{"status": "MUTED", "points": 0.0}`，前端渲染置灰 `-` 标识。
2. **物理截断隔离带（Purged Embargo）**：训练切片选定 `time_col <= train_cutoff` 时，`ranker.py` 自动从训练集中剔除距离验证集起点不足 `embargo_steps` 个时间步的所有尾部样本（因为这些样本的 `horizon_steps` 远期标签横跨进了验证区间），确保零未来信息渗透。
3. **多窗口样本外门禁与草稿隔离**：训练请求必须同时传入至少 1 个独立样本外验证时间窗口 `validation_windows`；模型序列化后固定写入 `an_score_models` 的 `PROPOSED` 状态，唯有显式调用 `POST /api/analytics/score-models/{id}/promote`（校验 `DATA_ADMIN` 权限并记录 `SCORE_MODEL_PROMOTE` 审计）才会原子替换原 `CONFIRMED` 主模型。

---

## 37.2 受控扩展源连接器（`EXTENSION_FEED`）

1. **零特化协议**：`EXTENSION_FEED` 的连接配置仅包含通用字段 `{"pack_id": "<slug>", "provider_key": "<feed>", "params": {...}}`。
2. **双重门禁校验**：
   - Rust Core 在转发 `/connectors/test`、`/connectors/preview` 或 `/lake/sync` 至 Sidecar 前，先在租户事务内查询 `ax_pack_states`：若该租户未开启对应 `pack_id`（或进程环境变量 `AXPOINT_ALLOWED_PACKS` 不允许该包），Core 直接拒绝并返回 `403 PACK_DISABLED`；
   - Sidecar `ExtensionFeedConnector` 二次核验受内部令牌保护的请求头 `X-AxPoint-Enabled-Pack` 与配置中的 `pack_id` 完全一致，防止任何跨包越权调用。

---

## 37.3 可执行门禁（`scripts/gate/step37.sh`）

```bash
#!/usr/bin/env bash
# Step 37 Gate：截面评分卡恒等核验、Embargo 零未来泄漏红队测试、PROPOSED 隔离与 EXTENSION_FEED 阻断验收
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/python-guard.py"
(cd "$ROOT/axpoint-parser" && ruff check . && mypy --strict . && pytest -v tests/test_scoring_embargo.py tests/test_extension_feed.py)

python3 "$ROOT/scripts/gate/tools/verify_step37_scoring_and_feed.py" \
  --core-url "$CORE_BASE_URL" \
  --token "$AXPOINT_DEV_TOKEN"

gate_pass step37
```

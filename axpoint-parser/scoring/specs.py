from __future__ import annotations

import re
from typing import Any, Literal

from pydantic import BaseModel, ConfigDict, Field, field_validator, model_validator

from schemas import ColumnProfile
from security import SidecarError

SCORING_IDENT_RE = re.compile(r"^[a-z][a-z0-9_]{0,62}$")
MODEL_KEY_RE = re.compile(r"^[a-z][a-z0-9_]{1,62}$")
REGIME_CODE_RE = re.compile(r"^[A-Za-z][A-Za-z0-9_]{0,31}$")


def validate_scoring_ident(ident: str, *, field_name: str = "identifier") -> str:
    """Strictly validate a DuckLake/Polars identifier against ^[a-z][a-z0-9_]{0,62}$."""
    cleaned = ident.strip()
    if not SCORING_IDENT_RE.fullmatch(cleaned):
        raise SidecarError(
            status_code=400,
            error_code="INVALID_ARGUMENT",
            message=f"invalid {field_name}: {ident!r}",
        )
    return cleaned


class RuleBucketSpec(BaseModel):
    """Single monotonic or range-gated scoring rule item within a scorecard column."""

    key: str = Field(pattern=r"^[a-z][a-z0-9_]{1,47}$")
    label_zh: str
    label_en: str
    expr_kind: Literal["RANGE", "PERCENTILE_BAND", "BOOLEAN_FLAG"]
    source_col: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    low: float | None = None
    high: float | None = None
    high_inclusive: bool = True
    points: float
    mute_when_null: bool = True
    muted_when_expr: str | None = None

    @model_validator(mode="after")
    def _validate_bounds(self) -> RuleBucketSpec:
        if self.low is not None and self.high is not None and self.low > self.high:
            raise ValueError(f"rule {self.key!r}: low ({self.low}) must be <= high ({self.high})")
        return self


class ScorecardGroupSpec(BaseModel):
    """Named factor column within a multi-column composite scorecard."""

    group_key: str = Field(pattern=r"^[a-z][a-z0-9_]{1,31}$")
    title_zh: str
    title_en: str
    max_items: int = Field(default=8, ge=1, le=16)
    items: list[RuleBucketSpec]

    @model_validator(mode="after")
    def _validate_group_items(self) -> ScorecardGroupSpec:
        if len(self.items) > self.max_items:
            raise ValueError(
                f"group {self.group_key!r} has {len(self.items)} items, "
                f"exceeding max_items={self.max_items}"
            )
        seen: set[str] = set()
        for item in self.items:
            if item.key in seen:
                raise ValueError(
                    f"duplicate rule item key {item.key!r} in group {self.group_key!r}"
                )
            seen.add(item.key)
        return self


class CompositeScorecardSpec(BaseModel):
    """Interpretable bounded composite scorecard specification."""

    baseline_mode: Literal["CROSS_SECTION_MEDIAN", "FIXED"] = "CROSS_SECTION_MEDIAN"
    fixed_baseline: float = 100.0
    baseline_col: str | None = Field(default=None, pattern=r"^[a-z][a-z0-9_]{0,62}$")
    min_score: float = 0.0
    max_score: float = 200.0
    groups: list[ScorecardGroupSpec]

    @field_validator("baseline_col", mode="before")
    @classmethod
    def _empty_baseline_col_to_none(cls, val: Any) -> Any:
        if isinstance(val, str) and not val.strip():
            return None
        return val

    @model_validator(mode="after")
    def _validate_score_range(self) -> CompositeScorecardSpec:
        if self.min_score >= self.max_score:
            raise ValueError("min_score must be strictly less than max_score")
        seen_groups: set[str] = set()
        for grp in self.groups:
            if grp.group_key in seen_groups:
                raise ValueError(f"duplicate group_key {grp.group_key!r} in scorecard")
            seen_groups.add(grp.group_key)
        return self


class RegimeThresholdCondition(BaseModel):
    """Single indicator threshold check within a discrete regime rule."""

    source_col: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    low: float | None = None
    high: float | None = None
    high_inclusive: bool = True
    scale: float | None = Field(default=None, gt=0.0)

    @model_validator(mode="after")
    def _validate_condition(self) -> RegimeThresholdCondition:
        if self.low is None and self.high is None:
            raise ValueError(f"regime condition on {self.source_col!r} requires low or high")
        if self.low is not None and self.high is not None and self.low > self.high:
            raise ValueError(
                f"regime condition on {self.source_col!r}: low ({self.low}) > high ({self.high})"
            )
        return self


class RegimeRuleSpec(BaseModel):
    """Priority-ordered discrete system regime classification rule."""

    regime_code: str = Field(pattern=r"^[A-Za-z][A-Za-z0-9_]{0,31}$")
    label_zh: str
    label_en: str = ""
    allow_new_entries: bool = True
    source_col: str | None = Field(default=None, pattern=r"^[a-z][a-z0-9_]{0,62}$")
    low: float | None = None
    high: float | None = None
    high_inclusive: bool = True
    scale: float | None = Field(default=None, gt=0.0)
    conditions: list[RegimeThresholdCondition] = Field(default_factory=list)

    def resolved_conditions(self) -> list[RegimeThresholdCondition]:
        """Return explicit conditions combined with top-level single-column shorthand."""
        out = list(self.conditions)
        if self.source_col is not None and (self.low is not None or self.high is not None):
            out.insert(
                0,
                RegimeThresholdCondition(
                    source_col=self.source_col,
                    low=self.low,
                    high=self.high,
                    high_inclusive=self.high_inclusive,
                    scale=self.scale,
                ),
            )
        return out

    @model_validator(mode="after")
    def _ensure_has_conditions(self) -> RegimeRuleSpec:
        if not self.resolved_conditions():
            raise ValueError(
                f"regime rule {self.regime_code!r} must define source_col+bounds or conditions"
            )
        return self


class DiscreteRegimeSpec(BaseModel):
    """Step-level multi-indicator discrete state classifier with boundary margin diagnostics."""

    agg_mode: Literal["MEAN", "MEDIAN", "FIRST"] = "MEAN"
    default_regime_code: str = Field(default="NORMAL", pattern=r"^[A-Za-z][A-Za-z0-9_]{0,31}$")
    default_label_zh: str = "正常"
    default_label_en: str = "Normal"
    default_allow_new_entries: bool = True
    rules: list[RegimeRuleSpec] = Field(default_factory=list)


class RankerInferenceSpec(BaseModel):
    """Inference and score-blending configuration for serialized tree ranker weights."""

    feature_cols: list[str] = Field(default_factory=list)
    blend_weight: float = Field(default=0.35, ge=0.0, le=1.0)
    blend_mode: Literal["CROSS_SECTION_PERCENTILE", "RAW"] = "CROSS_SECTION_PERCENTILE"
    shap_top_k: int = Field(default=16, ge=1, le=64)

    @field_validator("feature_cols")
    @classmethod
    def _validate_features(cls, cols: list[str]) -> list[str]:
        seen: set[str] = set()
        out: list[str] = []
        for col in cols:
            cleaned = col.strip()
            if not SCORING_IDENT_RE.fullmatch(cleaned):
                raise ValueError(f"invalid feature column identifier: {col!r}")
            if cleaned in seen:
                raise ValueError(f"duplicate feature column identifier: {cleaned!r}")
            seen.add(cleaned)
            out.append(cleaned)
        return out


class TabularModelFullSpec(BaseModel):
    """Unified declarative model specification combining scorecard, regime, and ranker."""

    time_col: str = Field(default="step_key", pattern=r"^[a-z][a-z0-9_]{0,62}$")
    entity_col: str = Field(default="entity_key", pattern=r"^[a-z][a-z0-9_]{0,62}$")
    group_col: str | None = Field(default=None, pattern=r"^[a-z][a-z0-9_]{0,62}$")
    feature_cols: list[str] = Field(default_factory=list)
    blend_weight: float = Field(default=0.35, ge=0.0, le=1.0)
    scorecard: CompositeScorecardSpec | None = None
    regime: DiscreteRegimeSpec | None = None
    ranker: RankerInferenceSpec | None = None

    @model_validator(mode="before")
    @classmethod
    def _coerce_bare_scorecard(cls, data: Any) -> Any:
        if isinstance(data, dict) and "groups" in data and "scorecard" not in data:
            scorecard_keys = {
                "baseline_mode",
                "fixed_baseline",
                "baseline_col",
                "min_score",
                "max_score",
                "groups",
            }
            sc_payload = {k: data[k] for k in scorecard_keys if k in data}
            outer = {k: v for k, v in data.items() if k not in scorecard_keys}
            outer["scorecard"] = sc_payload
            return outer
        return data

    @field_validator("group_col", mode="before")
    @classmethod
    def _empty_group_col_to_none(cls, val: Any) -> Any:
        if isinstance(val, str) and not val.strip():
            return None
        return val

    @field_validator("feature_cols")
    @classmethod
    def _validate_top_features(cls, cols: list[str]) -> list[str]:
        seen: set[str] = set()
        out: list[str] = []
        for col in cols:
            cleaned = col.strip()
            if not SCORING_IDENT_RE.fullmatch(cleaned):
                raise ValueError(f"invalid feature column identifier: {col!r}")
            if cleaned in seen:
                raise ValueError(f"duplicate feature column identifier: {cleaned!r}")
            seen.add(cleaned)
            out.append(cleaned)
        return out

    def effective_ranker_spec(self) -> RankerInferenceSpec:
        """Resolve effective RankerInferenceSpec merging top-level convenience fields."""
        if self.ranker is not None:
            if not self.ranker.feature_cols and self.feature_cols:
                return self.ranker.model_copy(update={"feature_cols": list(self.feature_cols)})
            return self.ranker
        return RankerInferenceSpec(
            feature_cols=list(self.feature_cols),
            blend_weight=self.blend_weight,
        )


class TemporalRankerTrainRequest(BaseModel):
    """Purged walk-forward tabular ranking model training contract (02-STEP37 §37.1)."""

    tenant_id: str = "default"
    model_key: str = Field(pattern=r"^[a-z][a-z0-9_]{1,62}$")
    source_table: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    time_col: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    entity_col: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    group_col: str | None = Field(default=None, pattern=r"^[a-z][a-z0-9_]{0,62}$")
    feature_cols: list[str] = Field(min_length=1)
    label_col: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    horizon_steps: int = Field(ge=1, le=250)
    embargo_steps: int = Field(ge=1, le=250)
    train_end_step: str = Field(min_length=1)
    validation_windows: list[tuple[str, str]] = Field(min_length=1)
    deterministic_seed: int = 202605

    @field_validator("group_col", mode="before")
    @classmethod
    def _empty_group_to_none(cls, val: Any) -> Any:
        if isinstance(val, str) and not val.strip():
            return None
        return val

    @field_validator("feature_cols")
    @classmethod
    def _validate_feature_idents(cls, cols: list[str]) -> list[str]:
        seen: set[str] = set()
        out: list[str] = []
        for col in cols:
            cleaned = col.strip()
            if not SCORING_IDENT_RE.fullmatch(cleaned):
                raise ValueError(f"invalid feature column identifier: {col!r}")
            if cleaned in seen:
                raise ValueError(f"duplicate feature column identifier: {cleaned!r}")
            seen.add(cleaned)
            out.append(cleaned)
        return out

    @model_validator(mode="after")
    def _enforce_embargo_ceiling(self) -> TemporalRankerTrainRequest:
        if self.embargo_steps < self.horizon_steps:
            raise ValueError("embargo_steps must be >= horizon_steps to prevent label leakage")
        if not self.train_end_step.strip():
            raise ValueError("train_end_step must not be empty")
        for idx, (w_start, w_end) in enumerate(self.validation_windows):
            if not w_start.strip() or not w_end.strip():
                raise ValueError(f"validation_windows[{idx}] bounds must not be empty")
        return self


class SidecarScoreTrainRequest(TemporalRankerTrainRequest):
    """Wire request body for POST /scoring/train matching axpoint-domain::analytics."""

    tenant_id: str


class SidecarScoreTrainResponse(BaseModel):
    """Wire response body from POST /scoring/train matching axpoint-domain::analytics."""

    artifact_relpath: str
    purged_train_rows: int
    embargo_dropped_rows: int
    metrics_json: dict[str, Any]


class SidecarScoreEvaluateRequest(BaseModel):
    """Wire request body for POST /scoring/evaluate matching axpoint-domain::analytics."""

    tenant_id: str
    model_key: str = Field(pattern=r"^[a-z][a-z0-9_]{1,62}$")
    input_lake_table: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    output_lake_table: str = Field(pattern=r"^[a-z][a-z0-9_]{0,62}$")
    regime_output_lake_table: str | None = Field(default=None, pattern=r"^[a-z][a-z0-9_]{0,62}$")
    spec_json: dict[str, Any]
    artifact_relpath: str = ""
    conformal_alpha: float | None = Field(default=None, gt=0.0, lt=0.5)

    @field_validator("regime_output_lake_table", mode="before")
    @classmethod
    def _empty_regime_tbl_to_none(cls, val: Any) -> Any:
        if isinstance(val, str) and not val.strip():
            return None
        return val


class SidecarScoreEvaluateResponse(BaseModel):
    """Wire response body from POST /scoring/evaluate matching axpoint-domain::analytics."""

    model_config = ConfigDict(populate_by_name=True)

    scored_rows: int
    regime_code: str | None = None
    boundary_margin: float | None = None
    snapshot_id: int = 0
    columns_schema: list[ColumnProfile] = Field(
        default_factory=list,
        alias="schema",
        serialization_alias="schema",
    )
    regime_schema: list[ColumnProfile] = Field(default_factory=list)
    empirical_coverage: float | None = None

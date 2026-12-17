from __future__ import annotations

import re
from dataclasses import dataclass

from schemas import ErComparisonRuleModel, SidecarErLinkRequest
from scoring.specs import validate_scoring_ident
from security import SidecarError, validate_lake_table, validate_tenant_id

MAX_ER_TIMEOUT_SEC = 120
_EQ_CLAUSE_RE = re.compile(
    r"^\s*(?:l\.)?([a-z][a-z0-9_]{0,62})\s*=\s*(?:r\.)?([a-z][a-z0-9_]{0,62})\s*$"
)


@dataclass(frozen=True)
class ValidatedErSpec:
    """Validated and SQL-injection-safe probabilistic ER execution plan."""

    tenant_id: str
    mode: str
    lake_tables: tuple[str, ...]
    unique_id_column: str
    blocking_columns: tuple[tuple[str, ...], ...]
    comparisons: tuple[ErComparisonRuleModel, ...]
    match_threshold: float
    auto_merge_threshold: float
    max_candidates: int
    random_seed: int
    timeout_sec: int


def parse_safe_blocking_rule(rule: str) -> tuple[str, ...]:
    """Parse a blocking rule into validated column names without allowing raw SQL injection.

    Accepted forms:
    - `"city"` or `"city, postal_code"`
    - `"l.city = r.city"` or `"l.city = r.city AND l.zip = r.zip"`
    """
    raw = rule.strip()
    if not raw:
        raise SidecarError(400, "INVALID_ARGUMENT", "blocking rule must not be empty")

    # Reject any semicolon, quotes, comments, or SQL keywords outside AND
    if any(tok in raw for tok in (";", "--", "/*", "*/", "'", '"', "(", ")")):
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"unsafe characters in blocking rule: {rule!r}",
        )

    if "=" in raw:
        clauses = re.split(r"\s+AND\s+", raw, flags=re.IGNORECASE)
        cols: list[str] = []
        for clause in clauses:
            m = _EQ_CLAUSE_RE.fullmatch(clause)
            if not m or m.group(1) != m.group(2):
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"invalid blocking equality clause {clause!r}; expected l.<col> = r.<col>",
                )
            cols.append(validate_scoring_ident(m.group(1), field_name="blocking_col"))
        return tuple(dict.fromkeys(cols))

    parts = [p.strip() for p in raw.split(",") if p.strip()]
    if not parts:
        raise SidecarError(400, "INVALID_ARGUMENT", f"invalid blocking rule: {rule!r}")
    cols = [validate_scoring_ident(p, field_name="blocking_col") for p in parts]
    return tuple(dict.fromkeys(cols))


def validate_er_request(
    req: SidecarErLinkRequest,
    *,
    timeout_sec: int = 60,
) -> ValidatedErSpec:
    """Validate all identifiers, mode constraints, and timeout bounds for POST /er/link."""
    tenant_id = validate_tenant_id(req.tenant_id)
    if timeout_sec < 1 or timeout_sec > MAX_ER_TIMEOUT_SEC:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"timeout_sec must be between 1 and {MAX_ER_TIMEOUT_SEC}",
        )

    unique_id_col = validate_scoring_ident(req.unique_id_column, field_name="unique_id_column")
    valid_tables = tuple(validate_lake_table(t) for t in req.lake_tables)

    if not valid_tables and not req.inline_records:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "either lake_tables or inline_records must be non-empty",
        )

    if req.mode == "LINK":
        if valid_tables and len(valid_tables) != 2:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                "LINK mode with lake_tables requires exactly 2 tables",
            )
    else:
        if valid_tables and len(valid_tables) != 1:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                "DEDUPE mode with lake_tables requires exactly 1 table",
            )

    if not req.comparisons:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "at least one comparison rule is required",
        )

    validated_comparisons: list[ErComparisonRuleModel] = []
    seen_cols: set[str] = set()
    for comp in req.comparisons:
        col = validate_scoring_ident(comp.column, field_name="comparison.column")
        if col == unique_id_col:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"comparison column {col!r} cannot match unique_id_column",
            )
        if col in seen_cols:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"duplicate comparison column {col!r}",
            )
        seen_cols.add(col)
        validated_comparisons.append(
            ErComparisonRuleModel(
                column=col,
                kind=comp.kind,
                thresholds=list(comp.thresholds),
            )
        )

    blocking_cols: list[tuple[str, ...]] = [
        parse_safe_blocking_rule(rule) for rule in req.blocking_rules
    ]
    if not blocking_cols:
        # Default safe blocking on the first comparison column
        blocking_cols = [(validated_comparisons[0].column,)]

    return ValidatedErSpec(
        tenant_id=tenant_id,
        mode=req.mode,
        lake_tables=valid_tables,
        unique_id_column=unique_id_col,
        blocking_columns=tuple(blocking_cols),
        comparisons=tuple(validated_comparisons),
        match_threshold=float(req.match_threshold),
        auto_merge_threshold=float(req.auto_merge_threshold),
        max_candidates=int(req.max_candidates),
        random_seed=int(req.random_seed),
        timeout_sec=int(timeout_sec),
    )

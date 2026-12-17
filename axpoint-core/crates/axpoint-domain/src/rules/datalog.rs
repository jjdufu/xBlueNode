//! Pure Safe Rust Semi-Naive stratified Datalog fixpoint evaluator with bounded recursion depth,
//! stratified negation, and monotone lattice aggregation (equity UBO penetration & shortest
//! blocking hop distances) (`04-STEP50` §50.0).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::AppError;
use crate::studio::{DatalogAtom, DatalogEvalRequest, DatalogEvalResponse, DatalogRuleSpec};

const MAX_DATALOG_ITERATIONS: u32 = 512;
const UBO_CONVERGENCE_EPS: f64 = 1e-9;

/// Direct equity shareholding edge `(owner -> subsidiary, ratio ∈ [0.0, 1.0])` for [`evaluate_equity_ubo`].
#[derive(Debug, Clone, PartialEq)]
pub struct EquityEdge {
    /// Upstream investor / parent entity identifier.
    pub owner: String,
    /// Downstream subsidiary / target entity identifier.
    pub target: String,
    /// Direct ownership fraction in `[0.0, 1.0]`.
    pub ratio: f64,
}

/// Effective (direct + indirect) ultimate beneficial ownership (UBO) stake computed by [`evaluate_equity_ubo`].
#[derive(Debug, Clone, PartialEq)]
pub struct EquityUboStake {
    /// Ultimate or intermediate owner identifier.
    pub owner: String,
    /// Target subsidiary identifier.
    pub target: String,
    /// Effective penetrated ownership fraction (`Σ_paths Π ratios`).
    pub effective_ratio: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LatticeAggKind {
    None,
    MinLastTerm,
    MaxLastTerm,
}

#[derive(Debug, Clone)]
enum TermKind {
    Var(String),
    Const(String),
}

#[derive(Debug, Clone)]
struct CompiledAtom {
    predicate: String,
    terms: Vec<TermKind>,
    negated: bool,
}

#[derive(Debug, Clone)]
struct CompiledRule {
    head: CompiledAtom,
    pos_body: Vec<CompiledAtom>,
    neg_body: Vec<CompiledAtom>,
    agg_kind: LatticeAggKind,
}

/// Evaluates a stratified Datalog program to its least fixpoint using Semi-Naive evaluation (`04-STEP50` §50.0).
///
/// Supports:
/// - Positive multi-way joins and recursive rules up to `req.max_iterations` (`1..=512`);
/// - Stratified negation (`not p(...)`) across topologically ordered strata;
/// - Built-in comparison/arithmetic body atoms (`EQ`, `NEQ`, `LT`, `LTE`, `GT`, `GTE`, `ADD`, `MUL`);
/// - Monotone lattice aggregation heads prefixed with `AGG_MIN:` or `AGG_MAX:` (reducing over the
///   last numeric term grouped by all preceding terms).
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`INVALID_ARGUMENT` or `LIMIT_OUT_OF_RANGE`) if rules are empty,
/// exceed iteration bounds, violate range-restriction safety, have inconsistent predicate arities,
/// or contain an unstratifiable negative recursion cycle.
pub fn evaluate_datalog(req: &DatalogEvalRequest) -> Result<DatalogEvalResponse, AppError> {
    if req.max_iterations == 0 || req.max_iterations > MAX_DATALOG_ITERATIONS {
        return Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            format!("max_iterations must be in 1..={MAX_DATALOG_ITERATIONS}"),
        ));
    }
    if req.rules.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "datalog rules cannot be empty",
        ));
    }

    let mut arities: HashMap<String, usize> = HashMap::new();
    for (pred, tuples) in &req.base_facts {
        let p = pred.trim();
        if p.is_empty() {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "base_facts predicate name cannot be empty",
            ));
        }
        for tup in tuples {
            if let Some(&prev) = arities.get(p) {
                if prev != tup.len() {
                    return Err(AppError::bad(
                        "INVALID_ARGUMENT",
                        format!("inconsistent arity for base predicate '{p}'"),
                    ));
                }
            } else {
                arities.insert(String::from(p), tup.len());
            }
        }
    }

    let mut compiled_rules = Vec::with_capacity(req.rules.len());
    for rule in &req.rules {
        let compiled = compile_and_validate_rule(rule, &mut arities)?;
        compiled_rules.push(compiled);
    }

    let (strata, strata_count) = stratify_rules(&compiled_rules)?;

    let mut all_facts = seed_base_facts(&req.base_facts);
    let idb_predicates: BTreeSet<String> = compiled_rules
        .iter()
        .map(|r| r.head.predicate.clone())
        .collect();

    let mut total_iterations = 0_u32;
    let mut converged = true;

    for stratum_rules in &strata {
        if stratum_rules.is_empty() {
            continue;
        }
        let stratum_ok = evaluate_stratum(
            stratum_rules,
            req.max_iterations,
            &mut total_iterations,
            &mut all_facts,
        );
        if !stratum_ok {
            converged = false;
            break;
        }
    }

    let derived_facts =
        collect_query_facts(&idb_predicates, req.query_predicate.as_deref(), &all_facts);

    Ok(DatalogEvalResponse {
        derived_facts,
        strata_count,
        iterations: total_iterations,
        converged,
    })
}

type FactTable = BTreeMap<String, BTreeSet<Vec<String>>>;

fn seed_base_facts(base_facts: &BTreeMap<String, Vec<Vec<String>>>) -> FactTable {
    let mut all_facts: FactTable = BTreeMap::new();
    for (pred, tuples) in base_facts {
        let p = pred.trim().to_owned();
        let entry = all_facts.entry(p).or_default();
        for t in tuples {
            entry.insert(t.clone());
        }
    }
    all_facts
}

fn evaluate_stratum(
    stratum_rules: &[&CompiledRule],
    max_iterations: u32,
    total_iterations: &mut u32,
    all_facts: &mut FactTable,
) -> bool {
    let stratum_preds: BTreeSet<String> = stratum_rules
        .iter()
        .map(|r| r.head.predicate.clone())
        .collect();
    let mut delta_facts: FactTable = BTreeMap::new();
    let mut first_round = true;

    loop {
        if *total_iterations >= max_iterations {
            return false;
        }
        *total_iterations = total_iterations.saturating_add(1);

        let mut next_delta: FactTable = BTreeMap::new();
        for rule in stratum_rules {
            let produced = if first_round {
                eval_rule_against(all_facts, None, rule)
            } else {
                let mut combined = BTreeSet::new();
                let mut has_stratum_body = false;
                for (pos_idx, atom) in rule.pos_body.iter().enumerate() {
                    if stratum_preds.contains(&atom.predicate) {
                        has_stratum_body = true;
                        if delta_facts
                            .get(&atom.predicate)
                            .is_some_and(|s| !s.is_empty())
                        {
                            let batch =
                                eval_rule_against(all_facts, Some((pos_idx, &delta_facts)), rule);
                            combined.extend(batch);
                        }
                    }
                }
                if has_stratum_body {
                    combined
                } else {
                    BTreeSet::new()
                }
            };

            if !produced.is_empty() {
                apply_rule_productions(
                    &rule.head.predicate,
                    rule.agg_kind,
                    produced,
                    all_facts,
                    &mut next_delta,
                );
            }
        }

        first_round = false;
        if next_delta.values().all(BTreeSet::is_empty) {
            return true;
        }
        delta_facts = next_delta;
    }
}

fn collect_query_facts(
    idb_predicates: &BTreeSet<String>,
    query_predicate: Option<&str>,
    all_facts: &FactTable,
) -> BTreeMap<String, Vec<Vec<String>>> {
    let mut derived_facts: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
    let filter_pred = query_predicate.map(str::trim).filter(|s| !s.is_empty());

    for pred in idb_predicates {
        if let Some(target) = filter_pred
            && pred != target
        {
            continue;
        }
        let rows: Vec<Vec<String>> = all_facts
            .get(pred)
            .map_or_default(|set| set.iter().cloned().collect());
        derived_facts.insert(pred.clone(), rows);
    }

    if let Some(target) = filter_pred
        && !derived_facts.contains_key(target)
        && let Some(base_set) = all_facts.get(target)
    {
        derived_facts.insert(String::from(target), base_set.iter().cloned().collect());
    }
    derived_facts
}

/// Computes transitive equity UBO penetration ratios across DAGs and cyclic cross-shareholding
/// structures using bounded Semi-Naive fixed-point iteration (`04-STEP50` §50.0).
///
/// For any directed equity edge `owner -> target` with ratio `r ∈ [0, 1]`, iteratively accumulates
/// path weights `Σ_{l = 1..=max_depth} W^l`, converging monotonically on DAGs and within
/// `UBO_CONVERGENCE_EPS` on damped cross-shareholding cycles.
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`INVALID_ARGUMENT`) if any edge ratio is non-finite or outside `[0.0, 1.0]`,
/// or if `max_depth == 0` or `> 64`.
pub fn evaluate_equity_ubo(
    edges: &[EquityEdge],
    max_depth: u32,
) -> Result<Vec<EquityUboStake>, AppError> {
    if max_depth == 0 || max_depth > 64 {
        return Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            "max_depth must be in 1..=64",
        ));
    }
    let mut direct: BTreeMap<String, Vec<(String, f64)>> = BTreeMap::new();
    for edge in edges {
        let owner = edge.owner.trim();
        let target = edge.target.trim();
        if owner.is_empty() || target.is_empty() {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "equity edge owner and target cannot be empty",
            ));
        }
        if !edge.ratio.is_finite() || !(0.0..=1.0).contains(&edge.ratio) {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!("equity ratio must be in [0.0, 1.0], got {}", edge.ratio),
            ));
        }
        if edge.ratio > 0.0 {
            direct
                .entry(String::from(owner))
                .or_default()
                .push((String::from(target), edge.ratio));
        }
    }

    let mut total: BTreeMap<(String, String), f64> = BTreeMap::new();
    let mut frontier: BTreeMap<(String, String), f64> = BTreeMap::new();
    for (owner, targets) in &direct {
        for (target, ratio) in targets {
            let key = (owner.clone(), target.clone());
            *total.entry(key.clone()).or_insert(0.0) += *ratio;
            *frontier.entry(key).or_insert(0.0) += *ratio;
        }
    }

    for _depth in 1..max_depth {
        let mut next_frontier: BTreeMap<(String, String), f64> = BTreeMap::new();
        let mut max_delta = 0.0_f64;

        for ((owner, mid), w) in &frontier {
            if let Some(out_edges) = direct.get(mid) {
                for (target, r) in out_edges {
                    if owner == target {
                        continue;
                    }
                    let contrib = *w * *r;
                    if contrib > UBO_CONVERGENCE_EPS * 0.01 {
                        let key = (owner.clone(), target.clone());
                        *next_frontier.entry(key).or_insert(0.0) += contrib;
                    }
                }
            }
        }

        if next_frontier.is_empty() {
            break;
        }

        for (key, contrib) in &next_frontier {
            let slot = total.entry(key.clone()).or_insert(0.0);
            let updated = (*slot + *contrib).min(1.0);
            let actual_delta = (updated - *slot).abs();
            max_delta = max_delta.max(actual_delta);
            *slot = updated;
        }

        frontier = next_frontier;
        if max_delta < UBO_CONVERGENCE_EPS {
            break;
        }
    }

    let mut out: Vec<EquityUboStake> = total
        .into_iter()
        .map(|((owner, target), effective_ratio)| EquityUboStake {
            owner,
            target,
            effective_ratio,
        })
        .collect();
    out.sort_by(|a, b| {
        b.effective_ratio
            .total_cmp(&a.effective_ratio)
            .then_with(|| a.owner.cmp(&b.owner))
            .then_with(|| a.target.cmp(&b.target))
    });
    Ok(out)
}

/// Evaluates shortest unblocked hop distances from `sources` over directed `edges` avoiding
/// `blocked` nodes using stratified Semi-Naive Datalog with `MIN` lattice aggregation (`04-STEP50` §50.0).
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`LIMIT_OUT_OF_RANGE`) if `max_hops == 0` or `> 64`.
pub fn evaluate_shortest_blocking_hops(
    edges: &[(String, String)],
    blocked: &[String],
    sources: &[String],
    max_hops: u32,
) -> Result<BTreeMap<String, u32>, AppError> {
    if max_hops == 0 || max_hops > 64 {
        return Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            "max_hops must be in 1..=64",
        ));
    }

    let mut base_facts: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
    base_facts.insert(
        String::from("EDGE"),
        edges
            .iter()
            .map(|(s, d)| vec![s.clone(), d.clone()])
            .collect(),
    );
    base_facts.insert(
        String::from("BLOCKED"),
        blocked.iter().map(|n| vec![n.clone()]).collect(),
    );
    base_facts.insert(
        String::from("SOURCE"),
        sources.iter().map(|n| vec![n.clone()]).collect(),
    );

    let rules = vec![
        DatalogRuleSpec {
            name: String::from("init_source"),
            head: DatalogAtom {
                predicate: String::from("AGG_MIN:HOP"),
                terms: vec![String::from("?x"), String::from("0")],
                negated: false,
            },
            body: vec![
                DatalogAtom {
                    predicate: String::from("SOURCE"),
                    terms: vec![String::from("?x")],
                    negated: false,
                },
                DatalogAtom {
                    predicate: String::from("BLOCKED"),
                    terms: vec![String::from("?x")],
                    negated: true,
                },
            ],
        },
        DatalogRuleSpec {
            name: String::from("step_edge"),
            head: DatalogAtom {
                predicate: String::from("AGG_MIN:HOP"),
                terms: vec![String::from("?y"), String::from("?next")],
                negated: false,
            },
            body: vec![
                DatalogAtom {
                    predicate: String::from("AGG_MIN:HOP"),
                    terms: vec![String::from("?x"), String::from("?d")],
                    negated: false,
                },
                DatalogAtom {
                    predicate: String::from("EDGE"),
                    terms: vec![String::from("?x"), String::from("?y")],
                    negated: false,
                },
                DatalogAtom {
                    predicate: String::from("BLOCKED"),
                    terms: vec![String::from("?y")],
                    negated: true,
                },
                DatalogAtom {
                    predicate: String::from("ADD"),
                    terms: vec![String::from("?d"), String::from("1"), String::from("?next")],
                    negated: false,
                },
                DatalogAtom {
                    predicate: String::from("LTE"),
                    terms: vec![String::from("?next"), max_hops.to_string()],
                    negated: false,
                },
            ],
        },
    ];

    let resp = evaluate_datalog(&DatalogEvalRequest {
        subgraph_slug: String::from("main"),
        rules,
        base_facts,
        query_predicate: Some(String::from("AGG_MIN:HOP")),
        max_iterations: max_hops.saturating_add(2),
    })?;

    let mut out = BTreeMap::new();
    if let Some(rows) = resp.derived_facts.get("AGG_MIN:HOP") {
        for tup in rows {
            if let (Some(node), Some(hop_str)) = (tup.first(), tup.get(1))
                && let Ok(hop_val) = hop_str.parse::<u32>()
            {
                let entry = out.entry(node.clone()).or_insert(hop_val);
                *entry = (*entry).min(hop_val);
            }
        }
    }
    Ok(out)
}

fn compile_and_validate_rule(
    rule: &DatalogRuleSpec,
    arities: &mut HashMap<String, usize>,
) -> Result<CompiledRule, AppError> {
    if rule.head.negated {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("rule '{}' head atom cannot be negated", rule.name),
        ));
    }
    if rule.body.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("rule '{}' must have at least one body atom", rule.name),
        ));
    }

    let head = compile_atom(&rule.head, arities, true)?;
    let mut pos_body = Vec::new();
    let mut neg_body = Vec::new();
    let mut pos_vars: HashSet<String> = HashSet::new();

    for atom in &rule.body {
        let compiled = compile_atom(atom, arities, false)?;
        if compiled.negated {
            neg_body.push(compiled);
        } else {
            for t in &compiled.terms {
                if let TermKind::Var(v) = t {
                    pos_vars.insert(v.clone());
                }
            }
            pos_body.push(compiled);
        }
    }

    if pos_body.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!(
                "rule '{}' must contain at least one positive body atom",
                rule.name
            ),
        ));
    }

    for t in &head.terms {
        if let TermKind::Var(v) = t
            && !pos_vars.contains(v)
        {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!(
                    "rule '{}' head variable '{v}' is unbound in positive body",
                    rule.name
                ),
            ));
        }
    }

    for neg in &neg_body {
        for t in &neg.terms {
            if let TermKind::Var(v) = t
                && !pos_vars.contains(v)
            {
                return Err(AppError::bad(
                    "INVALID_ARGUMENT",
                    format!(
                        "rule '{}' negated variable '{v}' must appear in a positive body atom",
                        rule.name
                    ),
                ));
            }
        }
    }

    let agg_kind = if head.predicate.starts_with("AGG_MIN:") && head.terms.len() >= 2 {
        LatticeAggKind::MinLastTerm
    } else if head.predicate.starts_with("AGG_MAX:") && head.terms.len() >= 2 {
        LatticeAggKind::MaxLastTerm
    } else {
        LatticeAggKind::None
    };

    Ok(CompiledRule {
        head,
        pos_body,
        neg_body,
        agg_kind,
    })
}

fn compile_atom(
    atom: &DatalogAtom,
    arities: &mut HashMap<String, usize>,
    is_head: bool,
) -> Result<CompiledAtom, AppError> {
    let pred = atom.predicate.trim();
    if pred.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "datalog atom predicate cannot be empty",
        ));
    }
    if atom.terms.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("predicate '{pred}' must have at least 1 term"),
        ));
    }

    let is_builtin = is_builtin_predicate(pred);
    if is_head && is_builtin {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("built-in predicate '{pred}' cannot appear in rule head"),
        ));
    }
    if is_builtin {
        let expected = if matches!(pred, "ADD" | "MUL") { 3 } else { 2 };
        if atom.terms.len() != expected {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!("built-in '{pred}' requires {expected} terms"),
            ));
        }
    } else if let Some(&prev) = arities.get(pred) {
        if prev != atom.terms.len() {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!(
                    "predicate '{pred}' expected arity {prev}, got {}",
                    atom.terms.len()
                ),
            ));
        }
    } else {
        arities.insert(String::from(pred), atom.terms.len());
    }

    let terms = atom.terms.iter().map(|t| parse_term(t)).collect();
    Ok(CompiledAtom {
        predicate: String::from(pred),
        terms,
        negated: atom.negated,
    })
}

fn parse_term(raw: &str) -> TermKind {
    let trimmed = raw.trim();
    if trimmed.starts_with('?') && trimmed.len() > 1 {
        return TermKind::Var(String::from(trimmed));
    }
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return TermKind::Const(String::from(&trimmed[1..trimmed.len().saturating_sub(1)]));
    }
    TermKind::Const(String::from(trimmed))
}

fn is_builtin_predicate(pred: &str) -> bool {
    matches!(
        pred,
        "EQ" | "NEQ" | "LT" | "LTE" | "GT" | "GTE" | "ADD" | "MUL"
    )
}

fn stratify_rules(rules: &[CompiledRule]) -> Result<(Vec<Vec<&CompiledRule>>, usize), AppError> {
    let mut preds: BTreeSet<String> = BTreeSet::new();
    for r in rules {
        preds.insert(r.head.predicate.clone());
        for a in &r.pos_body {
            if !is_builtin_predicate(&a.predicate) {
                preds.insert(a.predicate.clone());
            }
        }
        for a in &r.neg_body {
            preds.insert(a.predicate.clone());
        }
    }

    let mut strata_map: HashMap<String, usize> = preds.iter().map(|p| (p.clone(), 0)).collect();
    let max_stratum = preds.len();

    for _ in 0..=max_stratum {
        let mut changed = false;
        for r in rules {
            let cur_h = strata_map.get(&r.head.predicate).copied().unwrap_or(0);
            let mut next_h = cur_h;
            for a in &r.pos_body {
                if is_builtin_predicate(&a.predicate) {
                    continue;
                }
                let sb = strata_map.get(&a.predicate).copied().unwrap_or(0);
                next_h = next_h.max(sb);
            }
            for a in &r.neg_body {
                let sb = strata_map.get(&a.predicate).copied().unwrap_or(0);
                next_h = next_h.max(sb.saturating_add(1));
            }
            if next_h > max_stratum {
                return Err(AppError::bad(
                    "INVALID_ARGUMENT",
                    "unstratifiable negative recursion cycle in Datalog rules",
                ));
            }
            if next_h > cur_h {
                strata_map.insert(r.head.predicate.clone(), next_h);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let max_used = strata_map.values().copied().max().unwrap_or(0);
    let strata_count = max_used.saturating_add(1);
    let mut grouped: Vec<Vec<&CompiledRule>> = vec![Vec::new(); strata_count];
    for r in rules {
        let s = strata_map.get(&r.head.predicate).copied().unwrap_or(0);
        if let Some(bucket) = grouped.get_mut(s) {
            bucket.push(r);
        }
    }

    let non_empty_count = grouped.iter().filter(|g| !g.is_empty()).count().max(1);
    Ok((grouped, non_empty_count))
}

fn eval_rule_against(
    all_facts: &FactTable,
    delta_choice: Option<(usize, &FactTable)>,
    rule: &CompiledRule,
) -> BTreeSet<Vec<String>> {
    let mut bindings: Vec<HashMap<String, String>> = vec![HashMap::new()];
    let mut deferred_builtins: Vec<&CompiledAtom> = Vec::new();

    for (idx, atom) in rule.pos_body.iter().enumerate() {
        if is_builtin_predicate(&atom.predicate) {
            deferred_builtins.push(atom);
            continue;
        }
        let source_map = match delta_choice {
            Some((delta_idx, delta_map)) if idx == delta_idx => delta_map,
            _ => all_facts,
        };
        let Some(tuples) = source_map.get(&atom.predicate) else {
            return BTreeSet::new();
        };
        if tuples.is_empty() {
            return BTreeSet::new();
        }

        let mut next_bindings = Vec::new();
        for env in &bindings {
            for tup in tuples {
                if let Some(extended) = unify_atom(atom, tup, env) {
                    next_bindings.push(extended);
                }
            }
        }
        if next_bindings.is_empty() {
            return BTreeSet::new();
        }
        bindings = next_bindings;
    }

    for b_atom in deferred_builtins {
        let mut next_bindings = Vec::new();
        for env in &bindings {
            if let Some(extended) = eval_builtin_atom(b_atom, env) {
                next_bindings.push(extended);
            }
        }
        if next_bindings.is_empty() {
            return BTreeSet::new();
        }
        bindings = next_bindings;
    }

    let mut out = BTreeSet::new();
    for env in bindings {
        let negated_blocked = rule.neg_body.iter().any(|neg| {
            let Some(tup) = materialize_atom(neg, &env) else {
                return false;
            };
            all_facts
                .get(&neg.predicate)
                .is_some_and(|set| set.contains(&tup))
        });
        if negated_blocked {
            continue;
        }
        if let Some(head_tup) = materialize_atom(&rule.head, &env) {
            out.insert(head_tup);
        }
    }
    out
}

fn unify_atom(
    atom: &CompiledAtom,
    tuple: &[String],
    env: &HashMap<String, String>,
) -> Option<HashMap<String, String>> {
    if atom.terms.len() != tuple.len() {
        return None;
    }
    let mut next = env.clone();
    for (term, val) in atom.terms.iter().zip(tuple.iter()) {
        match term {
            TermKind::Const(c) => {
                if c != val {
                    return None;
                }
            }
            TermKind::Var(v) => match next.get(v) {
                Some(bound) if bound != val => return None,
                Some(_) => {}
                None => {
                    next.insert(v.clone(), val.clone());
                }
            },
        }
    }
    Some(next)
}

fn materialize_atom(atom: &CompiledAtom, env: &HashMap<String, String>) -> Option<Vec<String>> {
    let mut tup = Vec::with_capacity(atom.terms.len());
    for term in &atom.terms {
        match term {
            TermKind::Const(c) => tup.push(c.clone()),
            TermKind::Var(v) => tup.push(env.get(v)?.clone()),
        }
    }
    Some(tup)
}

fn eval_builtin_atom(
    atom: &CompiledAtom,
    env: &HashMap<String, String>,
) -> Option<HashMap<String, String>> {
    let resolve = |t: &TermKind| -> Option<String> {
        match t {
            TermKind::Const(c) => Some(c.clone()),
            TermKind::Var(v) => env.get(v).cloned(),
        }
    };
    let t0 = atom.terms.first()?;
    let t1 = atom.terms.get(1)?;

    match atom.predicate.as_str() {
        "ADD" | "MUL" => {
            let t2 = atom.terms.get(2)?;
            let a = resolve(t0)?.parse::<f64>().ok()?;
            let b = resolve(t1)?.parse::<f64>().ok()?;
            let res = if atom.predicate == "ADD" {
                a + b
            } else {
                a * b
            };
            if !res.is_finite() {
                return None;
            }
            let res_str = format_num_compact(res);
            let mut next = env.clone();
            match t2 {
                TermKind::Const(c) => {
                    let c_num = c.parse::<f64>().ok()?;
                    if (c_num - res).abs() <= 1e-9 {
                        Some(next)
                    } else {
                        None
                    }
                }
                TermKind::Var(v) => {
                    if let Some(existing) = next.get(v) {
                        let ex_num = existing.parse::<f64>().ok()?;
                        if (ex_num - res).abs() <= 1e-9 {
                            Some(next)
                        } else {
                            None
                        }
                    } else {
                        next.insert(v.clone(), res_str);
                        Some(next)
                    }
                }
            }
        }
        op => {
            let va = resolve(t0)?;
            let vb = resolve(t1)?;
            let ok = match (va.parse::<f64>(), vb.parse::<f64>()) {
                (Ok(na), Ok(nb)) => match op {
                    "EQ" => (na - nb).abs() <= 1e-9,
                    "NEQ" => (na - nb).abs() > 1e-9,
                    "LT" => na < nb,
                    "LTE" => na <= nb,
                    "GT" => na > nb,
                    "GTE" => na >= nb,
                    _ => false,
                },
                _ => match op {
                    "EQ" => va == vb,
                    "NEQ" => va != vb,
                    "LT" => va < vb,
                    "LTE" => va <= vb,
                    "GT" => va > vb,
                    "GTE" => va >= vb,
                    _ => false,
                },
            };
            ok.then(|| env.clone())
        }
    }
}

fn format_num_compact(val: f64) -> String {
    if (val - val.round()).abs() <= 1e-9 {
        let rounded = val.round();
        if rounded >= 0.0 && rounded <= f64::from(u32::MAX) {
            return format!("{rounded:.0}");
        }
    }
    format!("{val}")
}

fn apply_rule_productions(
    pred: &str,
    agg_kind: LatticeAggKind,
    produced: BTreeSet<Vec<String>>,
    all_facts: &mut BTreeMap<String, BTreeSet<Vec<String>>>,
    next_delta: &mut BTreeMap<String, BTreeSet<Vec<String>>>,
) {
    let all_set = all_facts.entry(String::from(pred)).or_default();
    let delta_set = next_delta.entry(String::from(pred)).or_default();

    if agg_kind == LatticeAggKind::None {
        for tup in produced {
            if all_set.insert(tup.clone()) {
                delta_set.insert(tup);
            }
        }
        return;
    }

    let mut best_by_key: BTreeMap<Vec<String>, (f64, Vec<String>)> = BTreeMap::new();
    for existing in all_set.iter() {
        if let Some((key, val)) = split_lattice_key_val(existing) {
            best_by_key.insert(key, (val, existing.clone()));
        }
    }

    for tup in produced {
        let Some((key, new_val)) = split_lattice_key_val(&tup) else {
            if all_set.insert(tup.clone()) {
                delta_set.insert(tup);
            }
            continue;
        };
        match best_by_key.get(&key).cloned() {
            None => {
                best_by_key.insert(key, (new_val, tup.clone()));
                all_set.insert(tup.clone());
                delta_set.insert(tup);
            }
            Some((old_val, old_tup)) => {
                let better = match agg_kind {
                    LatticeAggKind::MinLastTerm => new_val < old_val - 1e-12,
                    LatticeAggKind::MaxLastTerm => new_val > old_val + 1e-12,
                    LatticeAggKind::None => false,
                };
                if better {
                    all_set.remove(&old_tup);
                    all_set.insert(tup.clone());
                    delta_set.insert(tup.clone());
                    best_by_key.insert(key, (new_val, tup));
                }
            }
        }
    }
}

fn split_lattice_key_val(tup: &[String]) -> Option<(Vec<String>, f64)> {
    let (last, prefix) = tup.split_last()?;
    let val = last.parse::<f64>().ok().filter(|v| v.is_finite())?;
    Some((prefix.to_vec(), val))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datalog_stratified_negation_and_recursion_converges() -> Result<(), AppError> {
        let mut base_facts = BTreeMap::new();
        base_facts.insert(
            String::from("EDGE"),
            vec![
                vec![String::from("A"), String::from("B")],
                vec![String::from("B"), String::from("C")],
                vec![String::from("C"), String::from("A")],
            ],
        );
        base_facts.insert(String::from("SHIELDED"), vec![vec![String::from("C")]]);

        let rules = vec![
            DatalogRuleSpec {
                name: String::from("base_reach"),
                head: DatalogAtom {
                    predicate: String::from("REACH"),
                    terms: vec![String::from("?x"), String::from("?y")],
                    negated: false,
                },
                body: vec![DatalogAtom {
                    predicate: String::from("EDGE"),
                    terms: vec![String::from("?x"), String::from("?y")],
                    negated: false,
                }],
            },
            DatalogRuleSpec {
                name: String::from("trans_reach"),
                head: DatalogAtom {
                    predicate: String::from("REACH"),
                    terms: vec![String::from("?x"), String::from("?z")],
                    negated: false,
                },
                body: vec![
                    DatalogAtom {
                        predicate: String::from("EDGE"),
                        terms: vec![String::from("?x"), String::from("?y")],
                        negated: false,
                    },
                    DatalogAtom {
                        predicate: String::from("REACH"),
                        terms: vec![String::from("?y"), String::from("?z")],
                        negated: false,
                    },
                ],
            },
            DatalogRuleSpec {
                name: String::from("exposed_target"),
                head: DatalogAtom {
                    predicate: String::from("EXPOSED"),
                    terms: vec![String::from("?x"), String::from("?y")],
                    negated: false,
                },
                body: vec![
                    DatalogAtom {
                        predicate: String::from("REACH"),
                        terms: vec![String::from("?x"), String::from("?y")],
                        negated: false,
                    },
                    DatalogAtom {
                        predicate: String::from("SHIELDED"),
                        terms: vec![String::from("?y")],
                        negated: true,
                    },
                ],
            },
        ];

        let resp = evaluate_datalog(&DatalogEvalRequest {
            subgraph_slug: String::from("main"),
            rules,
            base_facts,
            query_predicate: None,
            max_iterations: 64,
        })?;
        assert!(resp.converged);
        assert_eq!(resp.strata_count, 2);
        let exposed = resp
            .derived_facts
            .get("EXPOSED")
            .ok_or(AppError::Config(String::from("missing EXPOSED")))?;
        assert!(
            !exposed
                .iter()
                .any(|t| t.get(1).map(String::as_str) == Some("C"))
        );
        assert!(
            exposed
                .iter()
                .any(|t| t == &vec![String::from("A"), String::from("B")])
        );
        Ok(())
    }

    #[test]
    fn datalog_rejects_unstratifiable_negative_cycle() {
        let rules = vec![
            DatalogRuleSpec {
                name: String::from("p_not_q"),
                head: DatalogAtom {
                    predicate: String::from("P"),
                    terms: vec![String::from("?x")],
                    negated: false,
                },
                body: vec![
                    DatalogAtom {
                        predicate: String::from("DOM"),
                        terms: vec![String::from("?x")],
                        negated: false,
                    },
                    DatalogAtom {
                        predicate: String::from("Q"),
                        terms: vec![String::from("?x")],
                        negated: true,
                    },
                ],
            },
            DatalogRuleSpec {
                name: String::from("q_not_p"),
                head: DatalogAtom {
                    predicate: String::from("Q"),
                    terms: vec![String::from("?x")],
                    negated: false,
                },
                body: vec![
                    DatalogAtom {
                        predicate: String::from("DOM"),
                        terms: vec![String::from("?x")],
                        negated: false,
                    },
                    DatalogAtom {
                        predicate: String::from("P"),
                        terms: vec![String::from("?x")],
                        negated: true,
                    },
                ],
            },
        ];

        let err = evaluate_datalog(&DatalogEvalRequest {
            subgraph_slug: String::from("main"),
            rules,
            base_facts: BTreeMap::new(),
            query_predicate: None,
            max_iterations: 32,
        });
        assert!(err.is_err());
    }

    #[test]
    fn equity_ubo_handles_multi_path_and_cycles() -> Result<(), AppError> {
        let edges = vec![
            EquityEdge {
                owner: String::from("HoldCo"),
                target: String::from("MidA"),
                ratio: 0.6,
            },
            EquityEdge {
                owner: String::from("HoldCo"),
                target: String::from("MidB"),
                ratio: 0.4,
            },
            EquityEdge {
                owner: String::from("MidA"),
                target: String::from("OpCo"),
                ratio: 0.5,
            },
            EquityEdge {
                owner: String::from("MidB"),
                target: String::from("OpCo"),
                ratio: 0.25,
            },
            // Cross-shareholding cycle MidA <-> MidB (damped 0.1 * 0.1)
            EquityEdge {
                owner: String::from("MidA"),
                target: String::from("MidB"),
                ratio: 0.1,
            },
            EquityEdge {
                owner: String::from("MidB"),
                target: String::from("MidA"),
                ratio: 0.1,
            },
        ];
        let stakes = evaluate_equity_ubo(&edges, 16)?;
        let holdco_opco = stakes
            .iter()
            .find(|s| s.owner == "HoldCo" && s.target == "OpCo")
            .ok_or(AppError::Config(String::from("missing HoldCo->OpCo")))?;
        // Direct-ish: 0.6*0.5 + 0.4*0.25 = 0.40, plus damped cycle contributions > 0.40
        assert!(holdco_opco.effective_ratio > 0.40);
        assert!(holdco_opco.effective_ratio < 0.45);
        Ok(())
    }

    #[test]
    fn shortest_blocking_hops_skips_blocked_nodes() -> Result<(), AppError> {
        let edges = vec![
            (String::from("S"), String::from("A")),
            (String::from("A"), String::from("T")),
            (String::from("S"), String::from("B")),
            (String::from("B"), String::from("C")),
            (String::from("C"), String::from("T")),
        ];
        let hops =
            evaluate_shortest_blocking_hops(&edges, &[String::from("A")], &[String::from("S")], 8)?;
        assert_eq!(hops.get("S"), Some(&0));
        assert_eq!(hops.get("A"), None);
        assert_eq!(hops.get("T"), Some(&3));
        Ok(())
    }
}

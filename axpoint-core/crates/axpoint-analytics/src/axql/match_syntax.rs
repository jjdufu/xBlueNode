//! `FROM MATCH`, `SUM_BY_ENTITY` / `AVG_BY_ENTITY`, and `MATCH_KNOWLEDGE` token scanners
//! for `AxQL` surface syntax (`05-STEP27` §27.2).

use axpoint_domain::AppError;
use axpoint_domain::studio::LinkDirection;

use crate::axql::parser::{
    DEFAULT_MATCH_KNOWLEDGE_TOP_K, DesugarState, FN_MATCH_KNOWLEDGE, KnowledgeCallSpec,
    KnowledgeQueryArg, MAX_MATCH_KNOWLEDGE_TOP_K, MAX_MATCH_VAR_HOPS, MatchHopPat, MatchNodePat,
    MatchPathSpec, bad_axql, desugar_axql_tokens, extract_balanced_parens, is_ident_continue,
    is_ident_start, is_valid_ident, skip_ws,
};

pub(crate) fn parse_match_chain(
    chars: &[char],
    start: usize,
) -> Result<(MatchPathSpec, usize), AppError> {
    let mut vertex_slots: Vec<(String, Option<String>)> = Vec::new();
    let mut hops = Vec::new();
    let mut hop_endpoints = Vec::new();
    let mut cursor = start;

    loop {
        let (first_alias, first_type_opt, after_first) = parse_match_vertex_ref(chars, cursor)?;
        let mut prev_v_idx =
            register_or_merge_vertex(&mut vertex_slots, first_alias, first_type_opt)?;
        cursor = after_first;
        let mut branch_hops = 0_usize;

        loop {
            let ws_cursor = skip_ws(chars, cursor);
            let Some(&ch) = chars.get(ws_cursor) else {
                cursor = ws_cursor;
                break;
            };
            if ch == '-' || ch == '<' {
                let (hop, after_hop) = parse_match_hop(chars, ws_cursor)?;
                let v_pos = skip_ws(chars, after_hop);
                let (next_alias, next_type_opt, after_node) = parse_match_vertex_ref(chars, v_pos)?;
                let next_v_idx =
                    register_or_merge_vertex(&mut vertex_slots, next_alias, next_type_opt)?;
                hops.push(hop);
                hop_endpoints.push((prev_v_idx, next_v_idx));
                prev_v_idx = next_v_idx;
                branch_hops = branch_hops.saturating_add(1);
                cursor = after_node;
            } else {
                break;
            }
        }

        if branch_hops == 0 {
            return Err(bad_axql(
                "JOIN_PATH_UNGROUNDED",
                "FROM MATCH requires at least one relationship hop '-[:EDGE]->' in every branch",
            ));
        }

        let ws_after_branch = skip_ws(chars, cursor);
        if chars.get(ws_after_branch) == Some(&',') {
            let next_branch_pos = skip_ws(chars, ws_after_branch.saturating_add(1));
            if chars.get(next_branch_pos) != Some(&'(') {
                return Err(bad_axql(
                    "JOIN_PATH_UNGROUNDED",
                    "comma cross-joins are forbidden in AxQL; multi-branch FROM MATCH patterns must start with '(alias[:Type])'",
                ));
            }
            cursor = next_branch_pos;
            continue;
        }
        break;
    }

    let mut nodes = Vec::with_capacity(vertex_slots.len());
    for (alias, type_opt) in vertex_slots {
        let Some(type_name) = type_opt else {
            return Err(bad_axql(
                "AXQL_UNMAPPED_SYMBOL",
                format!("MATCH vertex '({alias})' must declare '(alias:NodeType)'"),
            ));
        };
        nodes.push(MatchNodePat { alias, type_name });
    }

    ensure_match_pattern_connected(nodes.len(), &hop_endpoints)?;

    Ok((
        MatchPathSpec {
            nodes,
            hops,
            hop_endpoints,
            shortest_path: false,
        },
        cursor,
    ))
}

fn register_or_merge_vertex(
    slots: &mut Vec<(String, Option<String>)>,
    alias: String,
    type_opt: Option<String>,
) -> Result<usize, AppError> {
    if let Some((idx, (_, existing_type))) = slots
        .iter_mut()
        .enumerate()
        .find(|(_, (a, _))| a.eq_ignore_ascii_case(&alias))
    {
        if let Some(incoming_t) = type_opt {
            if let Some(prev_t) = existing_type.as_ref() {
                if !prev_t.eq_ignore_ascii_case(&incoming_t) {
                    return Err(bad_axql(
                        "AXQL_UNMAPPED_SYMBOL",
                        format!(
                            "conflicting node types '{prev_t}' vs '{incoming_t}' for MATCH alias '{alias}'"
                        ),
                    ));
                }
            } else {
                *existing_type = Some(incoming_t);
            }
        }
        return Ok(idx);
    }
    let idx = slots.len();
    slots.push((alias, type_opt));
    Ok(idx)
}

fn ensure_match_pattern_connected(
    vertex_count: usize,
    hop_endpoints: &[(usize, usize)],
) -> Result<(), AppError> {
    if vertex_count <= 1 {
        return Ok(());
    }
    let mut parent: Vec<usize> = (0..vertex_count).collect();
    for &(u, v) in hop_endpoints {
        let ru = uf_find(&mut parent, u);
        let rv = uf_find(&mut parent, v);
        if ru != rv {
            let (lo, hi) = if ru < rv { (ru, rv) } else { (rv, ru) };
            if let Some(slot) = parent.get_mut(hi) {
                *slot = lo;
            }
        }
    }
    let root0 = uf_find(&mut parent, 0);
    for idx in 1..vertex_count {
        if uf_find(&mut parent, idx) != root0 {
            return Err(bad_axql(
                "JOIN_PATH_UNGROUNDED",
                "disconnected comma pattern in FROM MATCH is forbidden; connect branches via a shared vertex alias",
            ));
        }
    }
    Ok(())
}

fn uf_find(parent: &mut [usize], mut x: usize) -> usize {
    while let Some(&p) = parent.get(x) {
        if p == x {
            break;
        }
        if let Some(&gp) = parent.get(p)
            && let Some(slot) = parent.get_mut(x)
        {
            *slot = gp;
        }
        x = p;
    }
    x
}

fn parse_match_vertex_ref(
    chars: &[char],
    start: usize,
) -> Result<(String, Option<String>, usize), AppError> {
    if chars.get(start) != Some(&'(') {
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            "expected '(' starting MATCH vertex pattern",
        ));
    }
    let (inside, after_paren) = extract_balanced_parens(chars, start)?;
    if let Some((raw_alias, raw_type)) = inside.split_once(':') {
        let alias = raw_alias.trim();
        let type_name = raw_type.trim();
        if !is_valid_ident(alias) || !is_valid_ident(type_name) {
            return Err(bad_axql(
                "AXQL_UNMAPPED_SYMBOL",
                format!("invalid MATCH vertex pattern '({inside})'"),
            ));
        }
        return Ok((
            String::from(alias),
            Some(String::from(type_name)),
            after_paren,
        ));
    }
    let bare_alias = inside.trim();
    if !is_valid_ident(bare_alias) {
        return Err(bad_axql(
            "AXQL_UNMAPPED_SYMBOL",
            format!("invalid MATCH vertex alias '({inside})'"),
        ));
    }
    Ok((String::from(bare_alias), None, after_paren))
}

fn parse_match_hop(chars: &[char], start: usize) -> Result<(MatchHopPat, usize), AppError> {
    let (is_left_arrow, bracket_pos) = if chars.get(start) == Some(&'<') {
        if chars.get(start.saturating_add(1)) != Some(&'-') {
            return Err(bad_axql("JOIN_PATH_UNGROUNDED", "expected '<-[' in MATCH"));
        }
        (true, skip_ws(chars, start.saturating_add(2)))
    } else {
        (false, skip_ws(chars, start.saturating_add(1)))
    };

    if chars.get(bracket_pos) != Some(&'[') {
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            "MATCH hop must specify an explicit edge pattern '[:EDGE_TYPE]'",
        ));
    }
    let mut i = bracket_pos.saturating_add(1);
    let mut inside = String::new();
    let mut closed = false;
    while let Some(&c) = chars.get(i) {
        i = i.saturating_add(1);
        if c == ']' {
            closed = true;
            break;
        }
        inside.push(c);
    }
    if !closed {
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            "unclosed '[' in MATCH hop",
        ));
    }

    let tail_pos = skip_ws(chars, i);
    let (direction, after_tail) = if is_left_arrow {
        if chars.get(tail_pos) != Some(&'-') {
            return Err(bad_axql("JOIN_PATH_UNGROUNDED", "expected '<-[...]-'"));
        }
        (LinkDirection::In, tail_pos.saturating_add(1))
    } else {
        if chars.get(tail_pos) != Some(&'-') || chars.get(tail_pos.saturating_add(1)) != Some(&'>')
        {
            return Err(bad_axql(
                "JOIN_PATH_UNGROUNDED",
                "directed MATCH hop must end with '->' or use '<-[:EDGE]-'",
            ));
        }
        (LinkDirection::Out, tail_pos.saturating_add(2))
    };

    let (edge_alias, edge_type, min_hops, max_hops) = parse_match_hop_spec(inside.trim())?;

    Ok((
        MatchHopPat {
            edge_alias,
            edge_type,
            direction,
            min_hops,
            max_hops,
        },
        after_tail,
    ))
}

fn parse_match_hop_spec(
    inside: &str,
) -> Result<(Option<String>, Option<String>, u32, u32), AppError> {
    let (body_part, min_hops, max_hops) = if let Some(star_pos) = inside.find('*') {
        let lhs = inside.get(..star_pos).unwrap_or("").trim();
        let rhs = inside
            .get(star_pos.saturating_add(1)..)
            .unwrap_or("")
            .trim();
        let (min_h, max_h) = parse_hop_quantifier(rhs)?;
        (lhs, min_h, max_h)
    } else {
        (inside, 1, 1)
    };

    if body_part.is_empty() {
        if min_hops == 1 && max_hops == 1 {
            return Err(bad_axql(
                "JOIN_PATH_UNGROUNDED",
                "MATCH hop must declare an ontology edge type '[:EDGE]' or variable quantifier '[*1..k]'",
            ));
        }
        return Ok((None, None, min_hops, max_hops));
    }

    let Some((raw_edge_alias, raw_edge_type)) = body_part.split_once(':') else {
        if min_hops != 1 || max_hops != 1 {
            let alias = body_part.trim();
            if is_valid_ident(alias) {
                return Ok((Some(String::from(alias)), None, min_hops, max_hops));
            }
        }
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            format!("MATCH edge '[{inside}]' must declare an ontology edge type '[:EDGE]'"),
        ));
    };

    let clean_alias = raw_edge_alias.trim();
    let edge_alias = if clean_alias.is_empty() {
        None
    } else if is_valid_ident(clean_alias) {
        Some(String::from(clean_alias))
    } else {
        return Err(bad_axql("SQL_REJECTED", "invalid edge alias in MATCH"));
    };
    let edge_type = raw_edge_type.trim();
    if !is_valid_ident(edge_type) {
        return Err(bad_axql(
            "JOIN_PATH_UNGROUNDED",
            format!("invalid ontology edge type '{edge_type}'"),
        ));
    }

    Ok((
        edge_alias,
        Some(String::from(edge_type)),
        min_hops,
        max_hops,
    ))
}

fn parse_hop_quantifier(raw: &str) -> Result<(u32, u32), AppError> {
    if raw.is_empty() {
        return Ok((1, 6));
    }
    if let Some((min_s, max_s)) = raw.split_once("..") {
        let min_h: u32 = if min_s.trim().is_empty() {
            1
        } else {
            min_s.trim().parse().map_err(|_| {
                bad_axql("SQL_REJECTED", format!("invalid min hop count in '*{raw}'"))
            })?
        };
        let max_h: u32 = if max_s.trim().is_empty() {
            MAX_MATCH_VAR_HOPS
        } else {
            max_s.trim().parse().map_err(|_| {
                bad_axql("SQL_REJECTED", format!("invalid max hop count in '*{raw}'"))
            })?
        };
        if min_h == 0 || min_h > max_h || max_h > MAX_MATCH_VAR_HOPS {
            return Err(bad_axql(
                "LIMIT_OUT_OF_RANGE",
                format!(
                    "variable-length MATCH hop range '*{raw}' must satisfy 1 <= min <= max <= {MAX_MATCH_VAR_HOPS}"
                ),
            ));
        }
        return Ok((min_h, max_h));
    }

    let exact: u32 = raw
        .parse()
        .map_err(|_| bad_axql("SQL_REJECTED", format!("invalid hop quantifier '*{raw}'")))?;
    if exact == 0 || exact > MAX_MATCH_VAR_HOPS {
        return Err(bad_axql(
            "LIMIT_OUT_OF_RANGE",
            format!("MATCH hop quantifier '*{raw}' must be in 1..={MAX_MATCH_VAR_HOPS}"),
        ));
    }
    Ok((exact, exact))
}

pub(crate) fn desugar_by_entity_fn(
    chars: &[char],
    after_fn: usize,
    sentinel_fn: &str,
    out: &mut String,
) -> Result<usize, AppError> {
    let open_pos = skip_ws(chars, after_fn);
    if chars.get(open_pos) != Some(&'(') {
        return Err(bad_axql(
            "SQL_REJECTED",
            "expected '(' after *_BY_ENTITY operator",
        ));
    }
    let (raw_body, after_paren) = extract_balanced_parens(chars, open_pos)?;
    let (expr_part, alias_part) = split_top_level_by_keyword(&raw_body)?;
    let inner_desugared = desugar_inner_dollar_params(expr_part.trim())?;
    let clean_alias = alias_part.trim();
    if !is_valid_ident(clean_alias) {
        return Err(bad_axql(
            "AXQL_UNMAPPED_SYMBOL",
            format!("invalid entity alias '{clean_alias}' in BY clause"),
        ));
    }
    out.push_str(sentinel_fn);
    out.push('(');
    out.push_str(&inner_desugared);
    out.push_str(", '");
    out.push_str(clean_alias);
    out.push_str("')");
    Ok(after_paren)
}

fn split_top_level_by_keyword(body: &str) -> Result<(&str, &str), AppError> {
    let chars: Vec<(usize, char)> = body.char_indices().collect();
    let mut depth = 0_usize;
    let mut i = 0_usize;
    let mut last_by_split: Option<(usize, usize)> = None;

    while let Some(&(byte_pos, ch)) = chars.get(i) {
        if ch == '\'' || ch == '"' {
            let quote = ch;
            i = i.saturating_add(1);
            while let Some(&(_, c)) = chars.get(i) {
                i = i.saturating_add(1);
                if c == quote {
                    if chars.get(i).map(|p| p.1) == Some(quote) {
                        i = i.saturating_add(1);
                    } else {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '(' {
            depth = depth.saturating_add(1);
        } else if ch == ')' {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && is_ident_start(ch) {
            let prev_ok = i == 0
                || chars
                    .get(i.saturating_sub(1))
                    .is_some_and(|p| p.1.is_whitespace() || p.1 == ')');
            let mut j = i;
            let mut w = String::new();
            while let Some(&(_, c)) = chars.get(j) {
                if is_ident_continue(c) {
                    w.push(c);
                    j = j.saturating_add(1);
                } else {
                    break;
                }
            }
            let next_ok = chars.get(j).is_some_and(|p| p.1.is_whitespace());
            if prev_ok && next_ok && w.eq_ignore_ascii_case("BY") {
                let end_byte = chars.get(j).map_or(body.len(), |p| p.0);
                last_by_split = Some((byte_pos, end_byte));
            }
            i = j;
            continue;
        }
        i = i.saturating_add(1);
    }

    let Some((by_start, by_end)) = last_by_split else {
        return Err(bad_axql(
            "SQL_REJECTED",
            "SUM_BY_ENTITY / AVG_BY_ENTITY requires '<expr> BY <entity_alias>'",
        ));
    };
    let lhs = body.get(..by_start).unwrap_or("").trim();
    let rhs = body.get(by_end..).unwrap_or("").trim();
    if lhs.is_empty() || rhs.is_empty() {
        return Err(bad_axql(
            "SQL_REJECTED",
            "SUM_BY_ENTITY / AVG_BY_ENTITY missing expression or entity alias",
        ));
    }
    Ok((lhs, rhs))
}

fn desugar_inner_dollar_params(expr_src: &str) -> Result<String, AppError> {
    let mut dummy = DesugarState {
        source: None,
        knowledge_calls: Vec::new(),
        returns_graph: false,
    };
    desugar_axql_tokens(expr_src, &mut dummy)
}

pub(crate) fn desugar_match_knowledge(
    chars: &[char],
    after_fn: usize,
    state: &mut DesugarState,
    out: &mut String,
) -> Result<usize, AppError> {
    let open_pos = skip_ws(chars, after_fn);
    if chars.get(open_pos) != Some(&'(') {
        return Err(bad_axql(
            "SQL_REJECTED",
            "expected '(' after MATCH_KNOWLEDGE",
        ));
    }
    let (raw_args, after_paren) = extract_balanced_parens(chars, open_pos)?;
    let parts = split_comma_args(&raw_args);
    if parts.is_empty() || parts.len() > 3 {
        return Err(bad_axql(
            "SQL_REJECTED",
            "MATCH_KNOWLEDGE expects ([alias,] $question [, top_k = N])",
        ));
    }

    let mut target_alias: Option<String> = None;
    let mut query_arg: Option<KnowledgeQueryArg> = None;
    let mut top_k = DEFAULT_MATCH_KNOWLEDGE_TOP_K;

    for (idx, part) in parts.iter().enumerate() {
        let p = part.trim();
        if let Some((k, v)) = p.split_once('=') {
            if !k.trim().eq_ignore_ascii_case("top_k") {
                return Err(bad_axql(
                    "SQL_REJECTED",
                    format!("unknown MATCH_KNOWLEDGE option '{}'", k.trim()),
                ));
            }
            let parsed_k: usize = v.trim().parse().map_err(|_| {
                bad_axql(
                    "SQL_REJECTED",
                    "MATCH_KNOWLEDGE top_k must be a positive integer",
                )
            })?;
            if parsed_k == 0 || parsed_k > MAX_MATCH_KNOWLEDGE_TOP_K {
                return Err(bad_axql(
                    "LIMIT_OUT_OF_RANGE",
                    format!("MATCH_KNOWLEDGE top_k must be in 1..={MAX_MATCH_KNOWLEDGE_TOP_K}"),
                ));
            }
            top_k = parsed_k;
        } else if idx == 0 && parts.len() >= 2 && is_valid_ident(p) {
            target_alias = Some(String::from(p));
        } else if query_arg.is_none() {
            query_arg = Some(parse_knowledge_query_arg(p)?);
        } else {
            return Err(bad_axql(
                "SQL_REJECTED",
                "unexpected positional argument in MATCH_KNOWLEDGE",
            ));
        }
    }

    let Some(q_arg) = query_arg else {
        return Err(bad_axql(
            "SQL_REJECTED",
            "MATCH_KNOWLEDGE requires a $param or string literal question",
        ));
    };
    let call_id = state.knowledge_calls.len();
    state.knowledge_calls.push(KnowledgeCallSpec {
        call_id,
        target_alias,
        query_arg: q_arg,
        top_k,
    });
    out.push_str(FN_MATCH_KNOWLEDGE);
    out.push('(');
    out.push_str(&call_id.to_string());
    out.push(')');
    Ok(after_paren)
}

pub(crate) fn split_comma_args(raw: &str) -> Vec<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut i = 0_usize;
    while let Some(&c) = chars.get(i) {
        if c == '\'' || c == '"' {
            let quote = c;
            cur.push(c);
            i = i.saturating_add(1);
            while let Some(&qc) = chars.get(i) {
                cur.push(qc);
                i = i.saturating_add(1);
                if qc == quote {
                    if chars.get(i) == Some(&quote) {
                        cur.push(quote);
                        i = i.saturating_add(1);
                    } else {
                        break;
                    }
                }
            }
            continue;
        }
        if c == ',' {
            parts.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(c);
        }
        i = i.saturating_add(1);
    }
    if !cur.trim().is_empty() {
        parts.push(cur.trim().to_owned());
    }
    parts
}

fn parse_knowledge_query_arg(raw: &str) -> Result<KnowledgeQueryArg, AppError> {
    if let Some(p) = raw.strip_prefix('$').or_else(|| raw.strip_prefix(':')) {
        if !is_valid_ident(p) {
            return Err(bad_axql(
                "SQL_REJECTED",
                format!("invalid MATCH_KNOWLEDGE parameter '{raw}'"),
            ));
        }
        return Ok(KnowledgeQueryArg::Param(String::from(p)));
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        let inner = raw
            .get(1..raw.len().saturating_sub(1))
            .unwrap_or("")
            .replace("''", "'");
        return Ok(KnowledgeQueryArg::Literal(inner));
    }
    Err(bad_axql(
        "SQL_REJECTED",
        "MATCH_KNOWLEDGE question argument must be a $param/:param or single-quoted string",
    ))
}

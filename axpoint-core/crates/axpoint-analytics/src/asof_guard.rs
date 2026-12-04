//! Anti-lookahead AST guard and `DuckDB` syntax bridge for `ASOF JOIN` (`01-STEP36` §36.2.2).
//!
//! `sqlparser` represents `ASOF` joins via `JoinOperator::AsOf { match_condition, constraint }`
//! using `MATCH_CONDITION (<expr>)`, whereas `DuckDB` executes `ASOF [LEFT] JOIN <rel> ON <expr>`.
//! This module normalizes `DuckDB` `ASOF` syntax into `JoinOperator::AsOf` prior to AST validation,
//! enforces backward-only temporal alignment (`left_ts >= right_ts` or `left_ts > right_ts`), and
//! lowers validated queries back into native `DuckDB` `ASOF` syntax.

use std::collections::BTreeSet;

use axpoint_domain::AppError;
use sqlparser::ast::{
    BinaryOperator, Expr, JoinConstraint, JoinOperator, ObjectNamePart, Select, Statement,
    TableFactor, TableWithJoins,
};
use sqlparser::dialect::DuckDbDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Location, Token, TokenWithSpan, Tokenizer};

const ASOF_FUTURE_ERR_MSG: &str =
    "ASOF match_condition must not reference future right-hand timestamps";

/// Join cardinality flavor preserved across `sqlparser` `ASOF` normalization and lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AsOfJoinFlavor {
    /// `ASOF [INNER] JOIN` (drops unmatched left rows).
    Inner,
    /// `ASOF LEFT [OUTER] JOIN` (retains unmatched left rows with `NULL` right columns).
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JoinSide {
    Left,
    Right,
}

#[derive(Debug, Clone)]
struct SpanReplacement {
    start: usize,
    end: usize,
    replacement: String,
}

struct LineByteMap {
    lines: Vec<Vec<usize>>,
    total_len: usize,
}

impl LineByteMap {
    fn new(sql: &str) -> Self {
        let mut lines: Vec<Vec<usize>> = vec![vec![0]];
        for (byte_idx, ch) in sql.char_indices() {
            let next_byte = byte_idx.saturating_add(ch.len_utf8());
            if ch == '\n' {
                lines.push(vec![next_byte]);
            } else if let Some(cur_line) = lines.last_mut() {
                cur_line.push(next_byte);
            }
        }
        Self {
            lines,
            total_len: sql.len(),
        }
    }

    fn byte_offset(&self, loc: Location) -> Option<usize> {
        if loc.line == 0 || loc.column == 0 {
            return None;
        }
        let line_idx = usize::try_from(loc.line).ok()?.checked_sub(1)?;
        let col_idx = usize::try_from(loc.column).ok()?.checked_sub(1)?;
        let line_offsets = self.lines.get(line_idx)?;
        line_offsets
            .get(col_idx)
            .copied()
            .or_else(|| (col_idx == line_offsets.len()).then_some(self.total_len))
    }

    fn token_span_bytes(&self, tok: &TokenWithSpan) -> Option<(usize, usize)> {
        let start = self.byte_offset(tok.span.start)?;
        let end = self.byte_offset(tok.span.end)?;
        (start <= end && end <= self.total_len).then_some((start, end))
    }
}

pub(crate) fn asof_lookahead_rejected() -> AppError {
    AppError::bad("SQL_REJECTED", ASOF_FUTURE_ERR_MSG)
}

fn contains_ascii_word_ci(sql: &str, needle_lower: &str) -> bool {
    let hay = sql.as_bytes();
    let pat = needle_lower.as_bytes();
    if pat.is_empty() || hay.len() < pat.len() {
        return false;
    }
    for (idx, win) in hay.windows(pat.len()).enumerate() {
        if !win.eq_ignore_ascii_case(pat) {
            continue;
        }
        let prev_ident = idx
            .checked_sub(1)
            .and_then(|p| hay.get(p))
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
        let next_ident = hay
            .get(idx.saturating_add(pat.len()))
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
        if !prev_ident && !next_ident {
            return true;
        }
    }
    false
}

fn collect_non_ws_tokens(sql: &str) -> Option<(Vec<TokenWithSpan>, LineByteMap)> {
    let raw_tokens = Tokenizer::new(&DuckDbDialect {}, sql)
        .tokenize_with_location()
        .ok()?;
    let filtered: Vec<TokenWithSpan> = raw_tokens
        .into_iter()
        .filter(|t| !matches!(t.token, Token::Whitespace(_) | Token::EOF))
        .collect();
    Some((filtered, LineByteMap::new(sql)))
}

fn is_unquoted_word_ci(tok: &TokenWithSpan, expected: &str) -> bool {
    match &tok.token {
        Token::Word(w) => w.quote_style.is_none() && w.value.eq_ignore_ascii_case(expected),
        _ => false,
    }
}

fn is_clause_or_join_boundary(tok: &TokenWithSpan) -> bool {
    match &tok.token {
        Token::Comma | Token::SemiColon => true,
        Token::Word(w) if w.quote_style.is_none() => matches!(
            w.value.to_ascii_uppercase().as_str(),
            "JOIN"
                | "INNER"
                | "LEFT"
                | "RIGHT"
                | "FULL"
                | "CROSS"
                | "NATURAL"
                | "ASOF"
                | "SEMI"
                | "ANTI"
                | "STRAIGHT_JOIN"
                | "GLOBAL"
                | "WHERE"
                | "GROUP"
                | "HAVING"
                | "WINDOW"
                | "QUALIFY"
                | "ORDER"
                | "LIMIT"
                | "OFFSET"
                | "FETCH"
                | "UNION"
                | "EXCEPT"
                | "INTERSECT"
                | "SETTINGS"
                | "FORMAT"
                | "FOR"
        ),
        _ => false,
    }
}

fn parse_asof_header(
    tokens: &[TokenWithSpan],
    asof_idx: usize,
) -> Result<Option<(AsOfJoinFlavor, usize)>, AppError> {
    let Some(t1) = tokens.get(asof_idx.saturating_add(1)) else {
        return Ok(None);
    };
    if is_unquoted_word_ci(t1, "JOIN") {
        return Ok(Some((AsOfJoinFlavor::Inner, asof_idx.saturating_add(1))));
    }
    if is_unquoted_word_ci(t1, "INNER")
        && tokens
            .get(asof_idx.saturating_add(2))
            .is_some_and(|t2| is_unquoted_word_ci(t2, "JOIN"))
    {
        return Ok(Some((AsOfJoinFlavor::Inner, asof_idx.saturating_add(2))));
    }
    if is_unquoted_word_ci(t1, "LEFT") {
        if tokens
            .get(asof_idx.saturating_add(2))
            .is_some_and(|t2| is_unquoted_word_ci(t2, "JOIN"))
        {
            return Ok(Some((AsOfJoinFlavor::Left, asof_idx.saturating_add(2))));
        }
        if tokens
            .get(asof_idx.saturating_add(2))
            .is_some_and(|t2| is_unquoted_word_ci(t2, "OUTER"))
            && tokens
                .get(asof_idx.saturating_add(3))
                .is_some_and(|t3| is_unquoted_word_ci(t3, "JOIN"))
        {
            return Ok(Some((AsOfJoinFlavor::Left, asof_idx.saturating_add(3))));
        }
    }
    if is_unquoted_word_ci(t1, "RIGHT") || is_unquoted_word_ci(t1, "FULL") {
        return Err(asof_lookahead_rejected());
    }
    Ok(None)
}

fn split_top_level_and(expr: &Expr, out: &mut Vec<Expr>) {
    match expr {
        Expr::Nested(inner) => split_top_level_and(inner, out),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            split_top_level_and(left, out);
            split_top_level_and(right, out);
        }
        other => out.push(other.clone()),
    }
}

fn is_equality_expr(expr: &Expr) -> bool {
    let mut cur = expr;
    while let Expr::Nested(inner) = cur {
        cur = inner;
    }
    matches!(
        cur,
        Expr::BinaryOp {
            op: BinaryOperator::Eq,
            ..
        } | Expr::IsNotDistinctFrom(_, _)
    )
}

fn rewrite_duckdb_on_to_match_condition(on_raw: &str) -> Result<String, AppError> {
    let probe_sql = format!("SELECT {on_raw}");
    let mut stmts = Parser::parse_sql(&DuckDbDialect {}, &probe_sql)
        .map_err(|err| AppError::bad("SQL_REJECTED", format!("ASOF ON parse error: {err}")))?;
    let Some(Statement::Query(q)) = stmts.pop() else {
        return Err(asof_lookahead_rejected());
    };
    let sqlparser::ast::SetExpr::Select(mut sel) = *q.body else {
        return Err(asof_lookahead_rejected());
    };
    let Some(sqlparser::ast::SelectItem::UnnamedExpr(parsed_on)) = sel.projection.pop() else {
        return Err(asof_lookahead_rejected());
    };

    let mut conjuncts = Vec::new();
    split_top_level_and(&parsed_on, &mut conjuncts);

    let mut eq_parts = Vec::new();
    let mut ineq_parts = Vec::new();
    for conj in conjuncts {
        if is_equality_expr(&conj) {
            eq_parts.push(conj.to_string());
        } else {
            ineq_parts.push(conj.to_string());
        }
    }

    if ineq_parts.is_empty() {
        return Ok(format!("MATCH_CONDITION ({parsed_on})"));
    }
    let mc_sql = ineq_parts.join(" AND ");
    if eq_parts.is_empty() {
        Ok(format!("MATCH_CONDITION ({mc_sql})"))
    } else {
        Ok(format!(
            "MATCH_CONDITION ({mc_sql}) ON {}",
            eq_parts.join(" AND ")
        ))
    }
}

fn apply_span_replacements(sql: &str, mut edits: Vec<SpanReplacement>) -> Result<String, AppError> {
    if edits.is_empty() {
        return Ok(String::from(sql));
    }
    edits.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));
    let mut out = String::with_capacity(sql.len().saturating_add(64));
    let mut cursor = 0_usize;
    for edit in edits {
        if edit.start < cursor || edit.end < edit.start || edit.end > sql.len() {
            return Err(AppError::bad(
                "SQL_REJECTED",
                "overlapping ASOF rewrite spans",
            ));
        }
        let prefix = sql
            .get(cursor..edit.start)
            .ok_or_else(|| AppError::bad("SQL_REJECTED", "invalid UTF-8 boundary in ASOF SQL"))?;
        out.push_str(prefix);
        out.push_str(&edit.replacement);
        cursor = edit.end;
    }
    let tail = sql
        .get(cursor..)
        .ok_or_else(|| AppError::bad("SQL_REJECTED", "invalid UTF-8 tail in ASOF SQL"))?;
    out.push_str(tail);
    Ok(out)
}

/// Normalizes `DuckDB` `ASOF [LEFT] JOIN <rel> ON <expr>` clauses into `sqlparser`
/// `ASOF JOIN <rel> MATCH_CONDITION (<expr>) [ON <eq_expr>]` syntax.
pub(crate) fn normalize_asof_sql_for_parser(
    sql: &str,
) -> Result<(String, Vec<AsOfJoinFlavor>), AppError> {
    if !contains_ascii_word_ci(sql, "asof") {
        return Ok((String::from(sql), Vec::new()));
    }
    let Some((tokens, line_map)) = collect_non_ws_tokens(sql) else {
        return Ok((String::from(sql), Vec::new()));
    };

    let mut edits = Vec::new();
    let mut flavors = Vec::new();
    for (idx, tok) in tokens.iter().enumerate() {
        if !is_unquoted_word_ci(tok, "ASOF") {
            continue;
        }
        let Some((flavor, join_kw_idx)) = parse_asof_header(&tokens, idx)? else {
            continue;
        };
        let (Some((asof_start, _)), Some((_, join_end))) = (
            line_map.token_span_bytes(tok),
            tokens
                .get(join_kw_idx)
                .and_then(|jt| line_map.token_span_bytes(jt)),
        ) else {
            continue;
        };

        let Some((constraint_idx, constraint_tok)) =
            find_asof_constraint_token(&tokens, join_kw_idx.saturating_add(1))
        else {
            continue;
        };

        flavors.push(flavor);
        if join_kw_idx > idx.saturating_add(1) {
            edits.push(SpanReplacement {
                start: asof_start,
                end: join_end,
                replacement: String::from("ASOF JOIN"),
            });
        }

        if is_unquoted_word_ci(constraint_tok, "MATCH_CONDITION") {
            continue;
        }
        if is_unquoted_word_ci(constraint_tok, "ON") {
            let expr_first_idx = constraint_idx.saturating_add(1);
            let expr_last_idx = find_on_expr_last_token(&tokens, expr_first_idx)?;
            let (Some((on_start, _)), Some((expr_start, _)), Some((_, expr_end))) = (
                line_map.token_span_bytes(constraint_tok),
                tokens
                    .get(expr_first_idx)
                    .and_then(|t| line_map.token_span_bytes(t)),
                tokens
                    .get(expr_last_idx)
                    .and_then(|t| line_map.token_span_bytes(t)),
            ) else {
                return Err(asof_lookahead_rejected());
            };
            let on_raw = sql
                .get(expr_start..expr_end)
                .ok_or_else(asof_lookahead_rejected)?;
            let mc_clause = rewrite_duckdb_on_to_match_condition(on_raw)?;
            edits.push(SpanReplacement {
                start: on_start,
                end: expr_end,
                replacement: mc_clause,
            });
        }
    }

    let normalized = apply_span_replacements(sql, edits)?;
    Ok((normalized, flavors))
}

fn find_asof_constraint_token(
    tokens: &[TokenWithSpan],
    start_idx: usize,
) -> Option<(usize, &TokenWithSpan)> {
    let mut depth = 0_usize;
    let mut cursor = start_idx;
    while let Some(tok) = tokens.get(cursor) {
        match &tok.token {
            Token::LParen => depth = depth.saturating_add(1),
            Token::RParen => {
                if depth == 0 {
                    return None;
                }
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 => {
                if is_unquoted_word_ci(tok, "MATCH_CONDITION")
                    || is_unquoted_word_ci(tok, "ON")
                    || is_unquoted_word_ci(tok, "USING")
                {
                    return Some((cursor, tok));
                }
                if is_clause_or_join_boundary(tok) {
                    return None;
                }
            }
            _ => {}
        }
        cursor = cursor.saturating_add(1);
    }
    None
}

fn find_on_expr_last_token(tokens: &[TokenWithSpan], expr_start: usize) -> Result<usize, AppError> {
    if tokens.get(expr_start).is_none() {
        return Err(asof_lookahead_rejected());
    }
    let mut depth = 0_usize;
    let mut last_idx = expr_start;
    let mut cursor = expr_start;
    while let Some(tok) = tokens.get(cursor) {
        match &tok.token {
            Token::LParen => depth = depth.saturating_add(1),
            Token::RParen => {
                if depth == 0 {
                    break;
                }
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 && is_clause_or_join_boundary(tok) => {
                break;
            }
            _ => {}
        }
        last_idx = cursor;
        cursor = cursor.saturating_add(1);
    }
    if depth != 0 {
        return Err(AppError::bad(
            "SQL_REJECTED",
            "unclosed parenthesis in ASOF ON expression",
        ));
    }
    Ok(last_idx)
}

/// Lowers `sqlparser`'s `ASOF JOIN <rel> MATCH_CONDITION (<mc>) [ON <eq>]` output back into
/// executable `DuckDB` `ASOF [LEFT] JOIN <rel> ON ...` syntax.
pub(crate) fn lower_asof_sql_for_duckdb(
    sql: &str,
    flavors: &[AsOfJoinFlavor],
) -> Result<String, AppError> {
    if !contains_ascii_word_ci(sql, "match_condition") {
        return Ok(String::from(sql));
    }
    let Some((tokens, line_map)) = collect_non_ws_tokens(sql) else {
        return Err(AppError::bad(
            "SQL_REJECTED",
            "failed to tokenize rewritten ASOF SQL",
        ));
    };

    let mut edits = Vec::new();
    let mut asof_ord = 0_usize;
    for (idx, tok) in tokens.iter().enumerate() {
        if !is_unquoted_word_ci(tok, "ASOF") {
            continue;
        }
        let Some((_, join_kw_idx)) = parse_asof_header(&tokens, idx)? else {
            continue;
        };
        let flavor = flavors
            .get(asof_ord)
            .copied()
            .unwrap_or(AsOfJoinFlavor::Inner);
        asof_ord = asof_ord.saturating_add(1);

        if flavor == AsOfJoinFlavor::Left
            && let (Some((asof_start, _)), Some((_, join_end))) = (
                line_map.token_span_bytes(tok),
                tokens
                    .get(join_kw_idx)
                    .and_then(|jt| line_map.token_span_bytes(jt)),
            )
        {
            edits.push(SpanReplacement {
                start: asof_start,
                end: join_end,
                replacement: String::from("ASOF LEFT JOIN"),
            });
        }

        let Some((mc_idx, mc_tok)) =
            find_asof_constraint_token(&tokens, join_kw_idx.saturating_add(1))
        else {
            continue;
        };
        if !is_unquoted_word_ci(mc_tok, "MATCH_CONDITION") {
            continue;
        }
        edits.push(build_mc_lowering_edit(&tokens, &line_map, sql, mc_idx)?);
    }

    apply_span_replacements(sql, edits)
}

fn build_mc_lowering_edit(
    tokens: &[TokenWithSpan],
    line_map: &LineByteMap,
    sql: &str,
    mc_idx: usize,
) -> Result<SpanReplacement, AppError> {
    let lparen_idx = mc_idx.saturating_add(1);
    let Some(lparen_tok) = tokens.get(lparen_idx) else {
        return Err(asof_lookahead_rejected());
    };
    if lparen_tok.token != Token::LParen {
        return Err(asof_lookahead_rejected());
    }
    let mut depth = 1_usize;
    let mut rparen_idx = None;
    let mut cursor = lparen_idx.saturating_add(1);
    while let Some(tok) = tokens.get(cursor) {
        match &tok.token {
            Token::LParen => depth = depth.saturating_add(1),
            Token::RParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    rparen_idx = Some(cursor);
                    break;
                }
            }
            _ => {}
        }
        cursor = cursor.saturating_add(1);
    }
    let rp_idx = rparen_idx.ok_or_else(asof_lookahead_rejected)?;
    let (Some((mc_start, _)), Some((_, lp_end)), Some((rp_start, rp_end))) = (
        tokens
            .get(mc_idx)
            .and_then(|t| line_map.token_span_bytes(t)),
        line_map.token_span_bytes(lparen_tok),
        tokens
            .get(rp_idx)
            .and_then(|t| line_map.token_span_bytes(t)),
    ) else {
        return Err(asof_lookahead_rejected());
    };
    let mc_inner = sql
        .get(lp_end..rp_start)
        .ok_or_else(asof_lookahead_rejected)?
        .trim();

    let after_mc_idx = rp_idx.saturating_add(1);
    if let Some(next_tok) = tokens.get(after_mc_idx) {
        if is_unquoted_word_ci(next_tok, "ON") {
            let on_first = after_mc_idx.saturating_add(1);
            let on_last = find_on_expr_last_token(tokens, on_first)?;
            let (Some((on_expr_start, _)), Some((_, on_expr_end))) = (
                tokens
                    .get(on_first)
                    .and_then(|t| line_map.token_span_bytes(t)),
                tokens
                    .get(on_last)
                    .and_then(|t| line_map.token_span_bytes(t)),
            ) else {
                return Err(asof_lookahead_rejected());
            };
            let on_inner = sql
                .get(on_expr_start..on_expr_end)
                .ok_or_else(asof_lookahead_rejected)?
                .trim();
            return Ok(SpanReplacement {
                start: mc_start,
                end: on_expr_end,
                replacement: format!("ON ({on_inner}) AND ({mc_inner})"),
            });
        }
        if is_unquoted_word_ci(next_tok, "USING") {
            return Err(AppError::bad(
                "SQL_REJECTED",
                "ASOF JOIN USING clause is unsupported; use explicit qualified ON equality",
            ));
        }
    }

    Ok(SpanReplacement {
        start: mc_start,
        end: rp_end,
        replacement: format!("ON ({mc_inner})"),
    })
}

/// Validates every `JoinOperator::AsOf` inside `select.from` against future lookahead.
pub(crate) fn validate_select_asof_joins(select: &Select) -> Result<(), AppError> {
    for twj in &select.from {
        validate_twj_asof_joins(twj)?;
    }
    Ok(())
}

fn validate_twj_asof_joins(twj: &TableWithJoins) -> Result<(), AppError> {
    if let TableFactor::NestedJoin {
        table_with_joins, ..
    } = &twj.relation
    {
        validate_twj_asof_joins(table_with_joins)?;
    }
    let mut left_aliases = BTreeSet::new();
    collect_table_factor_aliases(&twj.relation, &mut left_aliases);

    for join in &twj.joins {
        if let TableFactor::NestedJoin {
            table_with_joins, ..
        } = &join.relation
        {
            validate_twj_asof_joins(table_with_joins)?;
        }
        let mut right_aliases = BTreeSet::new();
        collect_table_factor_aliases(&join.relation, &mut right_aliases);

        if let JoinOperator::AsOf {
            match_condition,
            constraint,
        } = &join.join_operator
        {
            validate_single_asof_join(match_condition, constraint, &left_aliases, &right_aliases)?;
        }
        left_aliases.extend(right_aliases);
    }
    Ok(())
}

fn collect_table_factor_aliases(tf: &TableFactor, out: &mut BTreeSet<String>) {
    match tf {
        TableFactor::Table { name, alias, .. } => {
            if let Some(a) = alias {
                let lower = a.name.value.trim().to_ascii_lowercase();
                if !lower.is_empty() {
                    out.insert(lower);
                }
            } else if let Some(ident) = name.0.last().and_then(ObjectNamePart::as_ident) {
                let lower = ident.value.trim().to_ascii_lowercase();
                if !lower.is_empty() {
                    out.insert(lower);
                }
            }
        }
        TableFactor::Derived { alias: Some(a), .. }
        | TableFactor::TableFunction { alias: Some(a), .. }
        | TableFactor::Function { alias: Some(a), .. }
        | TableFactor::UNNEST { alias: Some(a), .. } => {
            let lower = a.name.value.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                out.insert(lower);
            }
        }
        TableFactor::NestedJoin {
            table_with_joins,
            alias,
        } => {
            if let Some(a) = alias {
                let lower = a.name.value.trim().to_ascii_lowercase();
                if !lower.is_empty() {
                    out.insert(lower);
                }
            } else {
                collect_table_factor_aliases(&table_with_joins.relation, out);
                for j in &table_with_joins.joins {
                    collect_table_factor_aliases(&j.relation, out);
                }
            }
        }
        _ => {}
    }
}

fn extract_pure_qualified_col(expr: &Expr) -> Result<(String, String), AppError> {
    let mut cur = expr;
    loop {
        match cur {
            Expr::Nested(inner) | Expr::Cast { expr: inner, .. } => {
                cur = inner;
            }
            Expr::CompoundIdentifier(parts) => {
                let [tbl_ident, col_ident] = parts.as_slice() else {
                    return Err(asof_lookahead_rejected());
                };
                let tbl = tbl_ident.value.trim().to_ascii_lowercase();
                let col = col_ident.value.trim().to_ascii_lowercase();
                if tbl.is_empty() || col.is_empty() {
                    return Err(asof_lookahead_rejected());
                }
                return Ok((tbl, col));
            }
            _ => return Err(asof_lookahead_rejected()),
        }
    }
}

fn classify_alias_side(
    qual: &str,
    left_aliases: &BTreeSet<String>,
    right_aliases: &BTreeSet<String>,
) -> Result<JoinSide, AppError> {
    let in_left = left_aliases.contains(qual);
    let in_right = right_aliases.contains(qual);
    match (in_left, in_right) {
        (true, false) => Ok(JoinSide::Left),
        (false, true) => Ok(JoinSide::Right),
        _ => Err(asof_lookahead_rejected()),
    }
}

fn validate_single_asof_join(
    match_condition: &Expr,
    constraint: &JoinConstraint,
    left_aliases: &BTreeSet<String>,
    right_aliases: &BTreeSet<String>,
) -> Result<(), AppError> {
    if left_aliases.is_empty()
        || right_aliases.is_empty()
        || !left_aliases.is_disjoint(right_aliases)
    {
        return Err(asof_lookahead_rejected());
    }

    let mut cur = match_condition;
    while let Expr::Nested(inner) = cur {
        cur = inner;
    }
    let Expr::BinaryOp { left, op, right } = cur else {
        return Err(asof_lookahead_rejected());
    };

    let (lhs_qual, _) = extract_pure_qualified_col(left)?;
    let (rhs_qual, _) = extract_pure_qualified_col(right)?;
    let lhs_side = classify_alias_side(&lhs_qual, left_aliases, right_aliases)?;
    let rhs_side = classify_alias_side(&rhs_qual, left_aliases, right_aliases)?;

    let valid_direction = match (lhs_side, rhs_side) {
        (JoinSide::Left, JoinSide::Right) => {
            matches!(op, BinaryOperator::GtEq | BinaryOperator::Gt)
        }
        (JoinSide::Right, JoinSide::Left) => {
            matches!(op, BinaryOperator::LtEq | BinaryOperator::Lt)
        }
        (JoinSide::Left, JoinSide::Left) | (JoinSide::Right, JoinSide::Right) => false,
    };
    if !valid_direction {
        return Err(asof_lookahead_rejected());
    }

    match constraint {
        JoinConstraint::None => Ok(()),
        JoinConstraint::On(on_expr) => {
            let mut conjuncts = Vec::new();
            split_top_level_and(on_expr, &mut conjuncts);
            if conjuncts.is_empty() {
                return Err(asof_lookahead_rejected());
            }
            for conj in &conjuncts {
                validate_asof_on_equality(conj, left_aliases, right_aliases)?;
            }
            Ok(())
        }
        JoinConstraint::Using(_) | JoinConstraint::UsingAlias(_, _) | JoinConstraint::Natural => {
            Err(asof_lookahead_rejected())
        }
    }
}

fn validate_asof_on_equality(
    expr: &Expr,
    left_aliases: &BTreeSet<String>,
    right_aliases: &BTreeSet<String>,
) -> Result<(), AppError> {
    let mut cur = expr;
    while let Expr::Nested(inner) = cur {
        cur = inner;
    }
    let (lhs, rhs) = match cur {
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        }
        | Expr::IsNotDistinctFrom(left, right) => (left.as_ref(), right.as_ref()),
        _ => return Err(asof_lookahead_rejected()),
    };
    let (lq, _) = extract_pure_qualified_col(lhs)?;
    let (rq, _) = extract_pure_qualified_col(rhs)?;
    let ls = classify_alias_side(&lq, left_aliases, right_aliases)?;
    let rs = classify_alias_side(&rq, left_aliases, right_aliases)?;
    if ls == rs {
        return Err(asof_lookahead_rejected());
    }
    Ok(())
}

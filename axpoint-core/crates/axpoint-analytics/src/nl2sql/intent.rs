//! Rule-first + LLM-fallback intent classifier for NL2SQL and `AxQuery` (`05-STEP04` §04.6.2, §04.8).

use std::collections::BTreeSet;

use axpoint_domain::AppError;
use axpoint_domain::analytics::{AskIntent, LogicalFormPlan, LogicalFormStep, LogicalFormStepKind};
use axpoint_domain::enums::Purpose;
use axpoint_domain::json_schema::JsonSchemaSpec;
use axpoint_domain::ports::AiPort;
use serde::Deserialize;
use serde_json::json;

const NUMERIC_KEYWORDS: &[&str] = &[
    "多少",
    "总和",
    "合计",
    "总金额",
    "总额",
    "总数",
    "数量",
    "几笔",
    "几个",
    "几条",
    "平均",
    "均值",
    "均价",
    "最大",
    "最高",
    "最小",
    "最低",
    "排名",
    "排行",
    "前十",
    "前五",
    "前三",
    "top",
    "同比",
    "环比",
    "占比",
    "比例",
    "趋势",
    "分布",
    "统计",
    "汇总",
    "明细",
    "count",
    "sum",
    "avg",
    "min",
    "max",
    "median",
];

const DOC_KEYWORDS: &[&str] = &[
    "为什么",
    "依据",
    "制度",
    "规定",
    "文档",
    "原文",
    "条款",
    "规范",
    "政策",
    "办法",
    "手册",
    "说明文档",
];

const CHITCHAT_PHRASES: &[&str] = &[
    "你好",
    "您好",
    "早上好",
    "下午好",
    "晚上好",
    "你是谁",
    "谢谢",
    "再见",
    "讲个笑话",
    "今天天气",
    "hello",
    "hi",
];

const FOLLOWUP_PREFIXES: &[&str] = &[
    "那",
    "如果只看",
    "只看",
    "改成",
    "换成",
    "再按",
    "按",
    "其中",
    "排除",
    "去掉",
];

/// System prompt used when rule-based intent classification is inconclusive (`§04.6.2`).
pub const INTENT_SYSTEM_PROMPT: &str = "你是意图分类器。判断用户问题属于 DATA（结构化数据统计查询）、DOC（制度/文档知识检索）、HYBRID（同时需要数据统计与制度原因解释）还是 CHITCHAT（日常寒暄闲聊）。只输出一个 JSON 对象：{\"intent\": \"DATA|DOC|HYBRID|CHITCHAT\", \"confidence\": 0.0}";

#[derive(Debug, Deserialize)]
struct LlmIntentPayload {
    intent: AskIntent,
    #[serde(default)]
    confidence: f64,
}

/// Applies deterministic lexical rules from `05-STEP04` §04.6.2.
///
/// Returns `Some(intent)` when rules conclusively determine the intent, or `None` when LLM
/// fallback classification is required.
#[must_use]
pub fn classify_intent_by_rules(
    question: &str,
    has_schema_hit: bool,
    has_prior_data_turn: bool,
) -> Option<AskIntent> {
    let trimmed = question.trim();
    if trimmed.is_empty() {
        return Some(AskIntent::Chitchat);
    }

    let lower = trimmed.to_ascii_lowercase();
    let has_numeric = has_numeric_signal(&lower);
    let has_doc = DOC_KEYWORDS.iter().any(|kw| lower.contains(kw));

    if has_numeric && has_schema_hit && has_doc {
        return Some(AskIntent::Hybrid);
    }
    if has_numeric && has_schema_hit {
        return Some(AskIntent::Data);
    }
    if has_doc && !has_numeric {
        return Some(AskIntent::Doc);
    }
    if has_doc && has_numeric {
        return Some(AskIntent::Hybrid);
    }

    if !has_schema_hit && !has_numeric && !has_doc && is_pure_chitchat(&lower) {
        return Some(AskIntent::Chitchat);
    }

    if has_prior_data_turn
        && !has_doc
        && (has_schema_hit || FOLLOWUP_PREFIXES.iter().any(|p| trimmed.starts_with(p)))
    {
        return Some(AskIntent::Data);
    }

    None
}

/// Routes `question` to an [`AskIntent`] using deterministic rules first and `AiPort::chat` fallback
/// (`confidence < 0.6` defaults to [`AskIntent::Hybrid`], per `05-STEP04` §04.6.2).
///
/// # Errors
/// Propagates [`AppError`] only if unexpected fatal errors occur; upstream LLM classification
/// errors degrade safely to `DATA` (if `has_schema_hit`) or `HYBRID`.
pub async fn route_intent<A: AiPort>(
    ai: &A,
    question: &str,
    has_schema_hit: bool,
    has_prior_data_turn: bool,
) -> Result<AskIntent, AppError> {
    if let Some(rule_intent) =
        classify_intent_by_rules(question, has_schema_hit, has_prior_data_turn)
    {
        return Ok(rule_intent);
    }

    match ai.chat(INTENT_SYSTEM_PROMPT, question.trim()).await {
        Ok(raw) => {
            if let Some(parsed) = parse_intent_json(&raw) {
                if parsed.intent == AskIntent::Chitchat {
                    return Ok(AskIntent::Chitchat);
                }
                if parsed.confidence < 0.6 {
                    return Ok(AskIntent::Hybrid);
                }
                return Ok(parsed.intent);
            }
            Ok(if has_schema_hit {
                AskIntent::Data
            } else {
                AskIntent::Hybrid
            })
        }
        Err(_) => Ok(if has_schema_hit {
            AskIntent::Data
        } else {
            AskIntent::Hybrid
        }),
    }
}

fn has_numeric_signal(lower_q: &str) -> bool {
    if NUMERIC_KEYWORDS.iter().any(|kw| lower_q.contains(kw)) {
        return true;
    }
    if let Some(pos) = lower_q.find('按')
        && let Some(tail) = lower_q.get(pos..)
        && (tail.contains("统计")
            || tail.contains("分组")
            || tail.contains("汇总")
            || tail.contains("看"))
    {
        return true;
    }
    false
}

fn is_pure_chitchat(lower_q: &str) -> bool {
    let cleaned = lower_q.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '!' | '！' | '?' | '？' | '。' | ',' | '，' | '~')
    });
    CHITCHAT_PHRASES.contains(&cleaned)
}

fn parse_intent_json(raw: &str) -> Option<LlmIntentPayload> {
    let trimmed = raw.trim();
    let json_slice = extract_json_object(trimmed).unwrap_or(trimmed);
    serde_json::from_str::<LlmIntentPayload>(json_slice).ok()
}

pub(crate) fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end < start {
        return None;
    }
    raw.get(start..=end)
}

const LOGICAL_FORM_SYSTEM_PROMPT: &str = "你是确定性查询规划器。将复杂自然语言问题编译为有序步骤列表 `steps`，每步 `kind` 只能取 `RETRIEVE_DOCS`、`GRAPH_TRAVERSE`、`METRIC_AGG`、`SIM_QUERY` 之一，禁止 LLM 心算中间结果。只输出严格符合 JSON Schema 的 JSON 对象。";

const GRAPH_KEYWORDS: &[&str] = &[
    "路径",
    "最短",
    "几跳",
    "上游",
    "下游",
    "供应链",
    "关联",
    "关系图",
    "图谱",
    "传导",
    "reachable",
    "shortest",
    "traverse",
    "hop",
];

const SIM_KEYWORDS: &[&str] = &[
    "仿真",
    "模拟",
    "推演",
    "沙盘",
    "what-if",
    "what if",
    "假设",
    "场景",
    "scenario",
    "simulate",
    "simulation",
];

/// Maximum number of deterministic steps allowed in a [`LogicalFormPlan`].
pub const MAX_LOGICAL_FORM_STEPS: usize = 12;

/// Returns the strict Draft 2020-12 [`JsonSchemaSpec`] constraining [`LogicalFormPlan`] output
/// so compound questions decompose into deterministic ordered tool steps without mental arithmetic.
#[must_use]
pub fn logical_form_plan_json_schema() -> JsonSchemaSpec {
    JsonSchemaSpec::new_strict(
        "logical_form_plan",
        "Deterministic multi-step logical form tool execution plan",
        json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_LOGICAL_FORM_STEPS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "step_id": { "type": "string", "minLength": 1 },
                            "kind": {
                                "type": "string",
                                "enum": ["RETRIEVE_DOCS", "GRAPH_TRAVERSE", "METRIC_AGG", "SIM_QUERY"]
                            },
                            "args": {
                                "type": "object",
                                "properties": {
                                    "query": { "type": "string" },
                                    "hop_limit": { "type": "integer" },
                                    "metric": { "type": "string" },
                                    "scenario": { "type": "string" }
                                }
                            }
                        }
                    }
                },
                "synthesis_template": { "type": ["string", "null"] }
            }
        }),
    )
}

/// Deterministically compiles `question` into an ordered [`LogicalFormPlan`] without invoking
/// an LLM, chaining `RETRIEVE_DOCS` -> `GRAPH_TRAVERSE` -> `METRIC_AGG` -> `SIM_QUERY` as signals appear.
#[must_use]
pub fn compile_logical_form_plan_by_rules(question: &str, has_schema_hit: bool) -> LogicalFormPlan {
    let trimmed = question.trim();
    let lower = trimmed.to_ascii_lowercase();
    let want_doc = DOC_KEYWORDS.iter().any(|kw| lower.contains(kw));
    let want_graph = GRAPH_KEYWORDS.iter().any(|kw| lower.contains(kw));
    let want_sim = SIM_KEYWORDS.iter().any(|kw| lower.contains(kw));
    let want_metric =
        has_numeric_signal(&lower) || (has_schema_hit && !want_doc && !want_graph && !want_sim);

    let mut steps = Vec::new();
    let mut seq: usize = 0;

    if want_doc {
        seq = seq.saturating_add(1);
        steps.push(LogicalFormStep {
            step_id: format!("step_{seq}"),
            kind: LogicalFormStepKind::RetrieveDocs,
            args: json!({ "query": trimmed }),
        });
    }
    if want_graph {
        seq = seq.saturating_add(1);
        steps.push(LogicalFormStep {
            step_id: format!("step_{seq}"),
            kind: LogicalFormStepKind::GraphTraverse,
            args: json!({ "query": trimmed, "hop_limit": 3 }),
        });
    }
    if want_metric || (has_schema_hit && (want_graph || want_sim || want_doc)) {
        seq = seq.saturating_add(1);
        steps.push(LogicalFormStep {
            step_id: format!("step_{seq}"),
            kind: LogicalFormStepKind::MetricAgg,
            args: json!({ "query": trimmed }),
        });
    }
    if want_sim {
        seq = seq.saturating_add(1);
        steps.push(LogicalFormStep {
            step_id: format!("step_{seq}"),
            kind: LogicalFormStepKind::SimQuery,
            args: json!({ "scenario": trimmed }),
        });
    }
    if steps.is_empty() {
        let fallback_kind = if has_schema_hit {
            LogicalFormStepKind::MetricAgg
        } else {
            LogicalFormStepKind::RetrieveDocs
        };
        steps.push(LogicalFormStep {
            step_id: String::from("step_1"),
            kind: fallback_kind,
            args: json!({ "query": trimmed }),
        });
    }

    let synthesis_template = (steps.len() > 1).then(|| {
        let refs: Vec<String> = steps
            .iter()
            .map(|s| format!("{{{{{}}}}}", s.step_id))
            .collect();
        format!(
            "Combine grounded outputs from {} without unverified arithmetic.",
            refs.join(", ")
        )
    });

    LogicalFormPlan {
        steps,
        synthesis_template,
    }
}

/// Validates structural invariants of a [`LogicalFormPlan`].
///
/// # Errors
/// Returns `AppError::BadRequest("SQL_REJECTED")` if `steps` is empty, exceeds
/// [`MAX_LOGICAL_FORM_STEPS`], contains duplicate/empty `step_id`, or has non-object `args`.
pub fn validate_logical_form_plan(plan: &LogicalFormPlan) -> Result<(), AppError> {
    if plan.steps.is_empty() || plan.steps.len() > MAX_LOGICAL_FORM_STEPS {
        return Err(AppError::bad(
            "SQL_REJECTED",
            format!(
                "LogicalFormPlan must contain 1..={MAX_LOGICAL_FORM_STEPS} steps, got {}",
                plan.steps.len()
            ),
        ));
    }
    let mut seen_ids = BTreeSet::new();
    for step in &plan.steps {
        let sid = step.step_id.trim();
        if sid.is_empty() || !seen_ids.insert(sid.to_string()) {
            return Err(AppError::bad(
                "SQL_REJECTED",
                format!(
                    "duplicate or empty step_id '{}' in LogicalFormPlan",
                    step.step_id
                ),
            ));
        }
        if !step.args.is_object() {
            return Err(AppError::bad(
                "SQL_REJECTED",
                format!("step '{}' args must be a JSON object", step.step_id),
            ));
        }
    }
    Ok(())
}

/// Plans a compound query into a validated [`LogicalFormPlan`], using structured LLM schema
/// generation when multiple intents are not already cleanly captured, with deterministic rule fallback.
///
/// # Errors
/// Returns [`AppError`] only if internal validation fails unexpectedly.
pub async fn plan_logical_form<A: AiPort>(
    ai: &A,
    question: &str,
    has_schema_hit: bool,
) -> Result<LogicalFormPlan, AppError> {
    let trimmed = question.trim();
    if trimmed.is_empty() {
        return Ok(compile_logical_form_plan_by_rules("", has_schema_hit));
    }
    let schema = logical_form_plan_json_schema();
    if let Ok(val) = ai
        .chat_structured(
            Purpose::Nl2Sql,
            LOGICAL_FORM_SYSTEM_PROMPT,
            trimmed,
            &schema,
        )
        .await
        && let Ok(plan) = serde_json::from_value::<LogicalFormPlan>(val)
        && validate_logical_form_plan(&plan).is_ok()
    {
        return Ok(plan);
    }
    let fallback = compile_logical_form_plan_by_rules(trimmed, has_schema_hit);
    validate_logical_form_plan(&fallback)?;
    Ok(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compound_question_compiles_ordered_logical_form_steps() -> Result<(), AppError> {
        let plan = compile_logical_form_plan_by_rules(
            "依据风控规定，沿供应链上游路径统计近30天总金额并仿真断供推演",
            true,
        );
        validate_logical_form_plan(&plan)?;
        let kinds: Vec<LogicalFormStepKind> = plan.steps.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![
                LogicalFormStepKind::RetrieveDocs,
                LogicalFormStepKind::GraphTraverse,
                LogicalFormStepKind::MetricAgg,
                LogicalFormStepKind::SimQuery,
            ]
        );
        assert!(plan.synthesis_template.is_some());
        Ok(())
    }

    #[test]
    fn logical_form_schema_is_strict_and_validates() {
        let schema = logical_form_plan_json_schema();
        assert_eq!(schema.name, "logical_form_plan");
        assert_eq!(
            schema.schema.get("additionalProperties"),
            Some(&json!(false))
        );
    }
}

//! Zero-dependency deterministic TypeScript and Python typed domain client `SDK` code generator
//! (`GET /api/xblue/subgraphs/{slug}/sdk/{lang}`, `04-STEP44` §44.0, §44.2).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use axpoint_domain::AppError;
use axpoint_domain::enums::DataType;
use axpoint_domain::studio::{
    ActionParamSpec, ActionSpec, NodeTypeSpec, PropertyKind, PropertySpec, SchemaDoc,
};
use serde::{Deserialize, Serialize};

/// Supported target languages for typed subgraph `SDK` generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TypedSdkLanguage {
    /// Strict TypeScript client (`tsc --strict --noEmit`, native `fetch`, zero `any`).
    Typescript,
    /// Strict Python 3.11+ client (`mypy --strict`, stdlib `dataclasses` + `urllib.request`).
    Python,
}

impl TypedSdkLanguage {
    /// Parses `"typescript"` or `"python"` (case-insensitive).
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] (`"INVALID_ARGUMENT"`) for unsupported language names.
    pub fn parse_lang(raw: &str) -> Result<Self, AppError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "typescript" | "ts" => Ok(Self::Typescript),
            "python" | "py" => Ok(Self::Python),
            other => Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!("unsupported SDK language '{other}': expected 'typescript' or 'python'"),
            )),
        }
    }

    /// Canonical wire string (`"typescript"` or `"python"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Typescript => "typescript",
            Self::Python => "python",
        }
    }
}

/// Response payload returned by `GET /api/xblue/subgraphs/{slug}/sdk/{lang}` (`04-STEP44` §44.0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedSdkCodeResponse {
    /// Source subgraph slug.
    pub subgraph_slug: String,
    /// Target language (`"typescript"` or `"python"`).
    pub language: String,
    /// Suggested single-file SDK filename.
    pub filename: String,
    /// Generated zero-dependency source code.
    pub code: String,
}

/// Deterministically renders a single-file TypeScript or Python domain client `SDK` from `doc`.
#[must_use]
pub fn generate_typed_sdk(
    subgraph_slug: &str,
    doc: &SchemaDoc,
    lang: TypedSdkLanguage,
) -> TypedSdkCodeResponse {
    let clean_file_stem = sanitize_snake_ident(subgraph_slug);
    let mut sorted_nodes = doc.node_types.clone();
    sorted_nodes.sort_by(|a, b| a.name.cmp(&b.name));

    let mut sorted_edges = doc.edge_types.clone();
    sorted_edges.sort_by(|a, b| a.name.cmp(&b.name));

    match lang {
        TypedSdkLanguage::Typescript => TypedSdkCodeResponse {
            subgraph_slug: String::from(subgraph_slug),
            language: String::from("typescript"),
            filename: format!("{clean_file_stem}_sdk.ts"),
            code: render_typescript_sdk(subgraph_slug, &sorted_nodes, &sorted_edges),
        },
        TypedSdkLanguage::Python => TypedSdkCodeResponse {
            subgraph_slug: String::from(subgraph_slug),
            language: String::from("python"),
            filename: format!("{clean_file_stem}_sdk.py"),
            code: render_python_sdk(subgraph_slug, &sorted_nodes, &sorted_edges),
        },
    }
}

fn to_pascal_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut upper_next = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if upper_next {
                out.push(ch.to_ascii_uppercase());
                upper_next = false;
            } else {
                out.push(ch);
            }
        } else {
            upper_next = true;
        }
    }
    if out.is_empty() {
        String::from("DomainObject")
    } else if out.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        format!("T{out}")
    } else {
        out
    }
}

fn to_snake_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().saturating_add(4));
    let mut prev_lower_or_digit = false;
    for ch in raw.chars() {
        if ch.is_ascii_uppercase() {
            if prev_lower_or_digit && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = false;
        } else if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            prev_lower_or_digit = true;
        } else {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
            prev_lower_or_digit = false;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        String::from("item")
    } else {
        String::from(trimmed)
    }
}

fn sanitize_snake_ident(raw: &str) -> String {
    let base = to_snake_case(raw);
    let safe = if base.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        format!("f_{base}")
    } else {
        base
    };
    if is_python_keyword(&safe) {
        format!("{safe}_field")
    } else {
        safe
    }
}

fn is_python_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "False"
            | "None"
            | "True"
            | "and"
            | "as"
            | "assert"
            | "async"
            | "await"
            | "break"
            | "class"
            | "continue"
            | "def"
            | "del"
            | "elif"
            | "else"
            | "except"
            | "finally"
            | "for"
            | "from"
            | "global"
            | "if"
            | "import"
            | "in"
            | "is"
            | "lambda"
            | "nonlocal"
            | "not"
            | "or"
            | "pass"
            | "raise"
            | "return"
            | "try"
            | "while"
            | "with"
            | "yield"
            | "match"
            | "case"
            | "type"
    )
}

fn collect_all_metric_names(nt: &NodeTypeSpec) -> Vec<String> {
    let mut set = BTreeSet::new();
    for p in &nt.properties {
        if p.kind == PropertyKind::Metric {
            set.insert(p.name.clone());
        }
    }
    for r in &nt.agg_rules {
        if !r.target_metric.is_empty() {
            set.insert(r.target_metric.clone());
        }
    }
    for r in &nt.derived_rules {
        if !r.target_metric.is_empty() {
            set.insert(r.target_metric.clone());
        }
    }
    set.into_iter().collect()
}

// ============================================================================
// TypeScript Generator
// ============================================================================

fn ts_type_for_data_type(dt: DataType, allowed_values: Option<&[String]>) -> String {
    if dt == DataType::String
        && let Some(vals) = allowed_values
        && !vals.is_empty()
    {
        let literals: Vec<String> = vals
            .iter()
            .map(|v| serde_json::to_string(v).unwrap_or_else(|_| String::from("\"\"")))
            .collect();
        return literals.join(" | ");
    }
    match dt {
        DataType::String | DataType::Date | DataType::Timestamp | DataType::Binary => {
            String::from("string")
        }
        DataType::Int64 | DataType::Float64 | DataType::Decimal => String::from("number"),
        DataType::Boolean => String::from("boolean"),
        DataType::List => String::from("readonly unknown[]"),
        DataType::Json | DataType::Struct => String::from("Record<string, unknown>"),
    }
}

fn ts_prop_key(raw: &str) -> String {
    let valid_ident = !raw.is_empty()
        && raw
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if valid_ident {
        String::from(raw)
    } else {
        serde_json::to_string(raw).unwrap_or_else(|_| String::from("\"field\""))
    }
}

fn render_typescript_sdk(
    subgraph_slug: &str,
    nodes: &[NodeTypeSpec],
    edges: &[axpoint_domain::studio::EdgeTypeSpec],
) -> String {
    let mut out = String::with_capacity(4096);
    let slug_lit =
        serde_json::to_string(subgraph_slug).unwrap_or_else(|_| String::from("\"main\""));

    let _w = writeln!(
        out,
        "// Auto-generated zero-dependency xBlueNode Typed Subgraph SDK for {slug_lit}.\n\
         export interface SubgraphClientOptions {{\n  \
           readonly baseUrl: string;\n  \
           readonly token: string;\n  \
           readonly subgraphSlug?: string;\n\
         }}\n\n\
         export interface ListNodesQuery {{\n  \
           readonly q?: string;\n  \
           readonly limit?: number;\n  \
           readonly cursor?: string;\n\
         }}\n\n\
         export interface InvokeActionOptions {{\n  \
           readonly expectedRowVersion?: number;\n  \
           readonly idempotencyKey?: string;\n  \
           readonly dryRun?: boolean;\n\
         }}\n\n\
         export interface PaginatedNodes<T> {{\n  \
           readonly items: readonly T[];\n  \
           readonly next_cursor?: string | null;\n\
         }}\n\n\
         export interface ActionInvokeResult<TNode = Record<string, unknown>> {{\n  \
           readonly status: string;\n  \
           readonly node?: TNode | null;\n  \
           readonly mutated_nodes: number;\n  \
           readonly mutated_links: number;\n  \
           readonly recomputed_metrics: number;\n  \
           readonly action_log_id?: number | null;\n  \
           readonly approval_id?: string | null;\n  \
           readonly idempotency_replay: boolean;\n\
         }}\n"
    );

    if edges.is_empty() {
        let _w = writeln!(out, "export type SubgraphEdgeTypeName = never;\n");
    } else {
        let edge_union: Vec<String> = edges
            .iter()
            .map(|e| serde_json::to_string(&e.name).unwrap_or_else(|_| String::from("\"EDGE\"")))
            .collect();
        let _w = writeln!(
            out,
            "export type SubgraphEdgeTypeName = {};\n",
            edge_union.join(" | ")
        );
    }

    let mut action_name_counts: BTreeMap<String, usize> = BTreeMap::new();
    for nt in nodes {
        for act in &nt.actions {
            let pas = to_pascal_case(&act.name);
            let cnt = action_name_counts.get(&pas).copied().unwrap_or(0);
            action_name_counts.insert(pas, cnt.saturating_add(1));
        }
    }

    for nt in nodes {
        render_ts_node_interfaces(&mut out, nt, &action_name_counts);
    }

    render_ts_client_class(&mut out, &slug_lit, nodes);
    out
}

fn render_ts_node_interfaces(
    out: &mut String,
    nt: &NodeTypeSpec,
    action_name_counts: &BTreeMap<String, usize>,
) {
    let pascal = to_pascal_case(&nt.name);
    let type_lit = serde_json::to_string(&nt.name).unwrap_or_else(|_| String::from("\"Node\""));

    let _w = writeln!(out, "export interface {pascal}Properties {{");
    let attrs: Vec<&PropertySpec> = nt
        .properties
        .iter()
        .filter(|p| p.kind == PropertyKind::Attribute)
        .collect();
    if attrs.is_empty() {
        let _w = writeln!(out, "  readonly [key: string]: unknown;");
    } else {
        for prop in attrs {
            let key = ts_prop_key(&prop.name);
            let opt = if prop.required { "" } else { "?" };
            let ty = ts_type_for_data_type(prop.data_type, prop.allowed_values.as_deref());
            let _w = writeln!(out, "  readonly {key}{opt}: {ty};");
        }
    }
    let _w = writeln!(out, "}}\n");

    let _w = writeln!(out, "export interface {pascal}Metrics {{");
    let metrics = collect_all_metric_names(nt);
    if metrics.is_empty() {
        let _w = writeln!(out, "  readonly [metric: string]: number | undefined;");
    } else {
        for m in metrics {
            let key = ts_prop_key(&m);
            let _w = writeln!(out, "  readonly {key}?: number;");
        }
    }
    let _w = writeln!(out, "}}\n");

    let _w = writeln!(
        out,
        "export interface {pascal}Node {{\n  \
           readonly id: string;\n  \
           readonly type_name: {type_lit};\n  \
           readonly node_key: string;\n  \
           readonly title: string;\n  \
           readonly row_version: number;\n  \
           readonly properties: {pascal}Properties;\n  \
           readonly metrics: {pascal}Metrics;\n\
         }}\n"
    );

    let mut sorted_actions = nt.actions.clone();
    sorted_actions.sort_by(|a, b| a.name.cmp(&b.name));
    for act in &sorted_actions {
        let act_pascal = to_pascal_case(&act.name);
        let input_name = format!("{pascal}{act_pascal}Input");
        let _w = writeln!(out, "export interface {input_name} {{");
        for param in &act.parameters {
            let key = ts_prop_key(&param.name);
            let opt = if param.required { "" } else { "?" };
            let ty = ts_type_for_data_type(param.data_type, None);
            let _w = writeln!(out, "  readonly {key}{opt}: {ty};");
        }
        let _w = writeln!(out, "}}\n");
        if action_name_counts.get(&act_pascal).copied() == Some(1)
            && input_name != format!("{act_pascal}Input")
        {
            let _w = writeln!(out, "export type {act_pascal}Input = {input_name};\n");
        }
    }
}

fn render_ts_client_class(out: &mut String, slug_lit: &str, nodes: &[NodeTypeSpec]) {
    let _w = writeln!(
        out,
        "export class SubgraphClient {{\n  \
           private readonly baseUrl: string;\n  \
           private readonly token: string;\n  \
           private readonly subgraphSlug: string;\n\n  \
           constructor(options: SubgraphClientOptions) {{\n    \
             this.baseUrl = options.baseUrl.replace(/\\/+$/, \"\");\n    \
             this.token = options.token;\n    \
             this.subgraphSlug = options.subgraphSlug ?? {slug_lit};\n  \
           }}\n\n  \
           private async requestJson<T>(method: string, path: string, body?: unknown): Promise<T> {{\n    \
             const headers: Record<string, string> = {{\n      \
               Authorization: `Bearer ${{this.token}}`,\n      \
               Accept: \"application/json\",\n    \
             }};\n    \
             const init: RequestInit = {{ method, headers }};\n    \
             if (body !== undefined) {{\n      \
               headers[\"Content-Type\"] = \"application/json\";\n      \
               init.body = JSON.stringify(body);\n    \
             }}\n    \
             const resp = await fetch(`${{this.baseUrl}}${{path}}`, init);\n    \
             if (!resp.ok) {{\n      \
               const errText = await resp.text();\n      \
               throw new Error(`HTTP ${{resp.status}}: ${{errText}}`);\n    \
             }}\n    \
             return (await resp.json()) as T;\n  \
           }}\n\n  \
           protected buildListQuery(typeName: string, query?: ListNodesQuery): string {{\n    \
             const params = new URLSearchParams();\n    \
             params.set(\"subgraph\", this.subgraphSlug);\n    \
             params.set(\"type_name\", typeName);\n    \
             if (query?.q !== undefined) params.set(\"q\", query.q);\n    \
             if (query?.limit !== undefined) params.set(\"limit\", String(query.limit));\n    \
             if (query?.cursor !== undefined) params.set(\"cursor\", query.cursor);\n    \
             return `?${{params.toString()}}`;\n  \
           }}\n\n  \
           protected buildActionPayload(input: unknown, opts?: InvokeActionOptions): Record<string, unknown> {{\n    \
             const idem = opts?.idempotencyKey ?? `sdk-${{Date.now()}}-${{Math.random().toString(36).slice(2, 10)}}`;\n    \
             const payload: Record<string, unknown> = {{\n      \
               inputs: input,\n      \
               idempotency_key: idem,\n      \
               dry_run: opts?.dryRun ?? false,\n    \
             }};\n    \
             if (opts?.expectedRowVersion !== undefined) {{\n      \
               payload[\"expected_version\"] = opts.expectedRowVersion;\n    \
             }}\n    \
             return payload;\n  \
           }}"
    );

    for nt in nodes {
        render_ts_client_node_methods(out, nt);
    }

    let _w = writeln!(
        out,
        "}}\n\n\
         export function createSubgraphClient(options: SubgraphClientOptions): SubgraphClient {{\n  \
           return new SubgraphClient(options);\n\
         }}"
    );
}

fn render_ts_client_node_methods(out: &mut String, nt: &NodeTypeSpec) {
    let pascal = to_pascal_case(&nt.name);
    let type_lit = serde_json::to_string(&nt.name).unwrap_or_else(|_| String::from("\"Node\""));
    let _w = writeln!(
        out,
        "\n  async list{pascal}(query?: ListNodesQuery): Promise<PaginatedNodes<{pascal}Node>> {{\n    \
           return this.requestJson<PaginatedNodes<{pascal}Node>>(\n      \
             \"GET\",\n      \
             `/api/xblue/nodes${{this.buildListQuery({type_lit}, query)}}`\n    \
           );\n  \
         }}\n\n  \
         async get{pascal}(nodeId: string): Promise<{pascal}Node> {{\n    \
           return this.requestJson<{pascal}Node>(\n      \
             \"GET\",\n      \
             `/api/xblue/nodes/${{encodeURIComponent(nodeId)}}`\n    \
           );\n  \
         }}"
    );

    let mut sorted_actions = nt.actions.clone();
    sorted_actions.sort_by(|a, b| a.name.cmp(&b.name));
    for act in &sorted_actions {
        let act_pascal = to_pascal_case(&act.name);
        let act_lit = serde_json::to_string(&act.name).unwrap_or_else(|_| String::from("\"act\""));
        let _w = writeln!(
            out,
            "\n  async invoke{pascal}{act_pascal}(\n    \
               nodeKey: string,\n    \
               input: {pascal}{act_pascal}Input,\n    \
               opts?: InvokeActionOptions\n  \
             ): Promise<ActionInvokeResult<{pascal}Node>> {{\n    \
               const sub = encodeURIComponent(this.subgraphSlug);\n    \
               const key = encodeURIComponent(nodeKey);\n    \
               const act = encodeURIComponent({act_lit});\n    \
               const ty = encodeURIComponent({type_lit});\n    \
               return this.requestJson<ActionInvokeResult<{pascal}Node>>(\n      \
                 \"POST\",\n      \
                 `/api/xblue/objects/${{ty}}/${{key}}/actions/${{act}}?subgraph=${{sub}}`,\n      \
                 this.buildActionPayload(input, opts)\n    \
               );\n  \
             }}"
        );
    }
}

// ============================================================================
// Python Generator
// ============================================================================

fn py_type_for_data_type(dt: DataType) -> &'static str {
    match dt {
        DataType::String | DataType::Date | DataType::Timestamp | DataType::Binary => "str",
        DataType::Int64 => "int",
        DataType::Float64 | DataType::Decimal => "float",
        DataType::Boolean => "bool",
        DataType::List => "list[object]",
        DataType::Json | DataType::Struct => "dict[str, object]",
    }
}

fn py_extract_expr(dt: DataType, dict_var: &str, key_lit: &str, required: bool) -> String {
    match (dt, required) {
        (DataType::String | DataType::Date | DataType::Timestamp | DataType::Binary, true) => {
            format!("_req_str({dict_var}, {key_lit})")
        }
        (DataType::String | DataType::Date | DataType::Timestamp | DataType::Binary, false) => {
            format!("_opt_str({dict_var}, {key_lit})")
        }
        (DataType::Int64, true) => format!("_req_int({dict_var}, {key_lit})"),
        (DataType::Int64, false) => format!("_opt_int({dict_var}, {key_lit})"),
        (DataType::Float64 | DataType::Decimal, true) => {
            format!("_req_float({dict_var}, {key_lit})")
        }
        (DataType::Float64 | DataType::Decimal, false) => {
            format!("_opt_float({dict_var}, {key_lit})")
        }
        (DataType::Boolean, true) => format!("_req_bool({dict_var}, {key_lit})"),
        (DataType::Boolean, false) => format!("_opt_bool({dict_var}, {key_lit})"),
        (DataType::List, true) => format!("_req_list({dict_var}, {key_lit})"),
        (DataType::List, false) => format!("_opt_list({dict_var}, {key_lit})"),
        (DataType::Json | DataType::Struct, true) => format!("_req_dict({dict_var}, {key_lit})"),
        (DataType::Json | DataType::Struct, false) => format!("_opt_dict({dict_var}, {key_lit})"),
    }
}

fn render_python_sdk(
    subgraph_slug: &str,
    nodes: &[NodeTypeSpec],
    edges: &[axpoint_domain::studio::EdgeTypeSpec],
) -> String {
    let mut out = String::with_capacity(6144);
    let slug_lit =
        serde_json::to_string(subgraph_slug).unwrap_or_else(|_| String::from("\"main\""));

    let _w = writeln!(
        out,
        "from __future__ import annotations\n\n\
         import json\n\
         import urllib.parse\n\
         import urllib.request\n\
         import uuid\n\
         from collections.abc import Mapping\n\
         from dataclasses import dataclass\n\n\
         SUBGRAPH_SLUG: str = {slug_lit}\n"
    );

    let edge_lits: Vec<String> = edges
        .iter()
        .map(|e| serde_json::to_string(&e.name).unwrap_or_else(|_| String::from("\"\"")))
        .collect();
    let _w = writeln!(
        out,
        "EDGE_TYPES: tuple[str, ...] = ({}{})\n",
        edge_lits.join(", "),
        if edge_lits.len() == 1 { "," } else { "" }
    );

    append_python_coercion_helpers(&mut out);

    for nt in nodes {
        render_python_node_dataclasses(&mut out, nt);
    }

    render_python_client_class(&mut out, &slug_lit, nodes);
    out
}

fn append_python_coercion_helpers(out: &mut String) {
    out.push_str(
        "def _as_mapping(val: object) -> Mapping[str, object]:\n\
         \x20   if isinstance(val, Mapping):\n\
         \x20       return {str(k): v for k, v in val.items()}\n\
         \x20   return {}\n\n\
         def _opt_str(d: Mapping[str, object], k: str) -> str | None:\n\
         \x20   v = d.get(k)\n\
         \x20   return v if isinstance(v, str) else None\n\n\
         def _req_str(d: Mapping[str, object], k: str) -> str:\n\
         \x20   v = _opt_str(d, k)\n\
         \x20   return v if v is not None else \"\"\n\n\
         def _opt_int(d: Mapping[str, object], k: str) -> int | None:\n\
         \x20   v = d.get(k)\n\
         \x20   if isinstance(v, bool):\n\
         \x20       return None\n\
         \x20   return v if isinstance(v, int) else None\n\n\
         def _req_int(d: Mapping[str, object], k: str) -> int:\n\
         \x20   v = _opt_int(d, k)\n\
         \x20   return v if v is not None else 0\n\n\
         def _opt_float(d: Mapping[str, object], k: str) -> float | None:\n\
         \x20   v = d.get(k)\n\
         \x20   if isinstance(v, bool):\n\
         \x20       return None\n\
         \x20   if isinstance(v, (int, float)):\n\
         \x20       return float(v)\n\
         \x20   return None\n\n\
         def _req_float(d: Mapping[str, object], k: str) -> float:\n\
         \x20   v = _opt_float(d, k)\n\
         \x20   return v if v is not None else 0.0\n\n\
         def _opt_bool(d: Mapping[str, object], k: str) -> bool | None:\n\
         \x20   v = d.get(k)\n\
         \x20   return v if isinstance(v, bool) else None\n\n\
         def _req_bool(d: Mapping[str, object], k: str) -> bool:\n\
         \x20   v = _opt_bool(d, k)\n\
         \x20   return v if v is not None else False\n\n\
         def _opt_list(d: Mapping[str, object], k: str) -> list[object] | None:\n\
         \x20   v = d.get(k)\n\
         \x20   return list(v) if isinstance(v, list) else None\n\n\
         def _req_list(d: Mapping[str, object], k: str) -> list[object]:\n\
         \x20   v = _opt_list(d, k)\n\
         \x20   return v if v is not None else []\n\n\
         def _opt_dict(d: Mapping[str, object], k: str) -> dict[str, object] | None:\n\
         \x20   v = d.get(k)\n\
         \x20   return {str(ik): iv for ik, iv in v.items()} if isinstance(v, Mapping) else None\n\n\
         def _req_dict(d: Mapping[str, object], k: str) -> dict[str, object]:\n\
         \x20   v = _opt_dict(d, k)\n\
         \x20   return v if v is not None else {}\n\n\
         @dataclass(frozen=True, slots=True)\n\
         class ActionInvokeResult:\n\
         \x20   status: str\n\
         \x20   mutated_nodes: int\n\
         \x20   mutated_links: int\n\
         \x20   recomputed_metrics: int\n\
         \x20   idempotency_replay: bool\n\
         \x20   action_log_id: int | None = None\n\
         \x20   approval_id: str | None = None\n\
         \x20   node: dict[str, object] | None = None\n\n\
         \x20   @classmethod\n\
         \x20   def from_dict(cls, data: Mapping[str, object]) -> ActionInvokeResult:\n\
         \x20       return cls(\n\
         \x20           status=_req_str(data, \"status\"),\n\
         \x20           mutated_nodes=_req_int(data, \"mutated_nodes\"),\n\
         \x20           mutated_links=_req_int(data, \"mutated_links\"),\n\
         \x20           recomputed_metrics=_req_int(data, \"recomputed_metrics\"),\n\
         \x20           idempotency_replay=_req_bool(data, \"idempotency_replay\"),\n\
         \x20           action_log_id=_opt_int(data, \"action_log_id\"),\n\
         \x20           approval_id=_opt_str(data, \"approval_id\"),\n\
         \x20           node=_opt_dict(data, \"node\"),\n\
         \x20       )\n\n",
    );
}

fn render_python_node_dataclasses(out: &mut String, nt: &NodeTypeSpec) {
    let pascal = to_pascal_case(&nt.name);
    let mut attrs: Vec<&PropertySpec> = nt
        .properties
        .iter()
        .filter(|p| p.kind == PropertyKind::Attribute)
        .collect();
    // Required fields must precede optional fields with `= None` defaults in Python `@dataclass`.
    attrs.sort_by(|a, b| {
        b.required
            .cmp(&a.required)
            .then_with(|| a.name.cmp(&b.name))
    });

    let _w = writeln!(
        out,
        "@dataclass(frozen=True, slots=True)\nclass {pascal}Properties:"
    );
    if attrs.is_empty() {
        let _w = writeln!(
            out,
            "    extra: Mapping[str, object]\n\n    \
             @classmethod\n    \
             def from_dict(cls, data: Mapping[str, object]) -> {pascal}Properties:\n        \
               return cls(extra=dict(data))\n"
        );
    } else {
        for prop in &attrs {
            let ident = sanitize_snake_ident(&prop.name);
            let base_ty = py_type_for_data_type(prop.data_type);
            if prop.required {
                let _w = writeln!(out, "    {ident}: {base_ty}");
            } else {
                let _w = writeln!(out, "    {ident}: {base_ty} | None = None");
            }
        }
        let _w = writeln!(
            out,
            "\n    @classmethod\n    \
             def from_dict(cls, data: Mapping[str, object]) -> {pascal}Properties:\n        \
               return cls("
        );
        for prop in &attrs {
            let ident = sanitize_snake_ident(&prop.name);
            let key_lit =
                serde_json::to_string(&prop.name).unwrap_or_else(|_| String::from("\"\""));
            let expr = py_extract_expr(prop.data_type, "data", &key_lit, prop.required);
            let _w = writeln!(out, "            {ident}={expr},");
        }
        let _w = writeln!(out, "        )\n");
    }

    let metrics = collect_all_metric_names(nt);
    render_python_metrics_dataclass(out, &pascal, &metrics);

    let _w = writeln!(
        out,
        "@dataclass(frozen=True, slots=True)\n\
         class {pascal}Node:\n    \
           id: str\n    \
           type_name: str\n    \
           node_key: str\n    \
           title: str\n    \
           row_version: int\n    \
           properties: {pascal}Properties\n    \
           metrics: {pascal}Metrics\n\n    \
           @classmethod\n    \
           def from_dict(cls, data: Mapping[str, object]) -> {pascal}Node:\n        \
             return cls(\n            \
               id=_req_str(data, \"id\"),\n            \
               type_name=_req_str(data, \"type_name\"),\n            \
               node_key=_req_str(data, \"node_key\"),\n            \
               title=_req_str(data, \"title\"),\n            \
               row_version=_req_int(data, \"row_version\"),\n            \
               properties={pascal}Properties.from_dict(_as_mapping(data.get(\"properties\"))),\n            \
               metrics={pascal}Metrics.from_dict(_as_mapping(data.get(\"metrics\"))),\n        \
             )\n"
    );

    let mut sorted_actions = nt.actions.clone();
    sorted_actions.sort_by(|a, b| a.name.cmp(&b.name));
    for act in &sorted_actions {
        render_python_action_input(out, &pascal, act);
    }
}

fn render_python_metrics_dataclass(out: &mut String, pascal: &str, metrics: &[String]) {
    let _w = writeln!(
        out,
        "@dataclass(frozen=True, slots=True)\nclass {pascal}Metrics:"
    );
    if metrics.is_empty() {
        let _w = writeln!(
            out,
            "    values: Mapping[str, float]\n\n    \
             @classmethod\n    \
             def from_dict(cls, data: Mapping[str, object]) -> {pascal}Metrics:\n        \
               parsed: dict[str, float] = {{}}\n        \
               for k, v in data.items():\n            \
                 if not isinstance(v, bool) and isinstance(v, (int, float)):\n                \
                   parsed[k] = float(v)\n        \
               return cls(values=parsed)\n"
        );
    } else {
        for m in metrics {
            let ident = sanitize_snake_ident(m);
            let _w = writeln!(out, "    {ident}: float | None = None");
        }
        let _w = writeln!(
            out,
            "\n    @classmethod\n    \
             def from_dict(cls, data: Mapping[str, object]) -> {pascal}Metrics:\n        \
               return cls("
        );
        for m in metrics {
            let ident = sanitize_snake_ident(m);
            let key_lit = serde_json::to_string(m).unwrap_or_else(|_| String::from("\"\""));
            let _w = writeln!(out, "            {ident}=_opt_float(data, {key_lit}),");
        }
        let _w = writeln!(out, "        )\n");
    }
}

fn render_python_action_input(out: &mut String, node_pascal: &str, act: &ActionSpec) {
    let act_pascal = to_pascal_case(&act.name);
    let mut params: Vec<&ActionParamSpec> = act.parameters.iter().collect();
    params.sort_by(|a, b| {
        b.required
            .cmp(&a.required)
            .then_with(|| a.name.cmp(&b.name))
    });

    let _w = writeln!(
        out,
        "@dataclass(frozen=True, slots=True)\nclass {node_pascal}{act_pascal}Input:"
    );
    if params.is_empty() {
        let _w = writeln!(
            out,
            "    def to_dict(self) -> dict[str, object]:\n        return {{}}\n"
        );
        return;
    }
    for p in &params {
        let ident = sanitize_snake_ident(&p.name);
        let ty = py_type_for_data_type(p.data_type);
        if p.required {
            let _w = writeln!(out, "    {ident}: {ty}");
        } else {
            let _w = writeln!(out, "    {ident}: {ty} | None = None");
        }
    }
    let _w = writeln!(out, "\n    def to_dict(self) -> dict[str, object]:");
    let _w = writeln!(out, "        payload: dict[str, object] = {{}}");
    for p in &params {
        let ident = sanitize_snake_ident(&p.name);
        let key_lit = serde_json::to_string(&p.name).unwrap_or_else(|_| String::from("\"\""));
        if p.required {
            let _w = writeln!(out, "        payload[{key_lit}] = self.{ident}");
        } else {
            let _w = writeln!(
                out,
                "        if self.{ident} is not None:\n            payload[{key_lit}] = self.{ident}"
            );
        }
    }
    let _w = writeln!(out, "        return payload\n");
}

fn render_python_client_class(out: &mut String, slug_lit: &str, nodes: &[NodeTypeSpec]) {
    let _w = writeln!(
        out,
        "class SubgraphClient:\n    \
           def __init__(self, base_url: str, token: str, subgraph_slug: str = {slug_lit}) -> None:\n        \
             self._base_url = base_url.rstrip(\"/\")\n        \
             self._token = token\n        \
             self._subgraph_slug = subgraph_slug\n\n    \
           def _request_json(\n        \
             self,\n        \
             method: str,\n        \
             path: str,\n        \
             payload: Mapping[str, object] | None = None,\n    \
           ) -> Mapping[str, object]:\n        \
             headers: dict[str, str] = {{\n            \
               \"Authorization\": f\"Bearer {{self._token}}\",\n            \
               \"Accept\": \"application/json\",\n        \
             }}\n        \
             raw_body: bytes | None = None\n        \
             if payload is not None:\n            \
               headers[\"Content-Type\"] = \"application/json\"\n            \
               raw_body = json.dumps(dict(payload)).encode(\"utf-8\")\n        \
             req = urllib.request.Request(\n            \
               f\"{{self._base_url}}{{path}}\", data=raw_body, headers=headers, method=method\n        \
             )\n        \
             with urllib.request.urlopen(req, timeout=30) as resp:\n            \
               decoded: object = json.loads(resp.read().decode(\"utf-8\"))\n        \
             return _as_mapping(decoded)"
    );

    for nt in nodes {
        render_python_client_node_methods(out, nt);
    }
}

fn render_python_client_node_methods(out: &mut String, nt: &NodeTypeSpec) {
    let pascal = to_pascal_case(&nt.name);
    let snake = to_snake_case(&nt.name);
    let type_lit = serde_json::to_string(&nt.name).unwrap_or_else(|_| String::from("\"Node\""));
    let _w = writeln!(
        out,
        "\n    def list_{snake}(\n        \
           self,\n        \
           *,\n        \
           q: str | None = None,\n        \
           limit: int = 50,\n        \
           cursor: str | None = None,\n    \
         ) -> list[{pascal}Node]:\n        \
           query: dict[str, str] = {{\n            \
             \"subgraph\": self._subgraph_slug,\n            \
             \"type_name\": {type_lit},\n            \
             \"limit\": str(limit),\n        \
           }}\n        \
           if q is not None:\n            \
             query[\"q\"] = q\n        \
           if cursor is not None:\n            \
             query[\"cursor\"] = cursor\n        \
           qs = urllib.parse.urlencode(query)\n        \
           body = self._request_json(\"GET\", f\"/api/xblue/nodes?{{qs}}\")\n        \
           items = body.get(\"items\")\n        \
           if not isinstance(items, list):\n            \
             return []\n        \
           return [{pascal}Node.from_dict(_as_mapping(item)) for item in items]\n\n    \
         def get_{snake}(self, node_id: str) -> {pascal}Node:\n        \
           esc = urllib.parse.quote(node_id, safe=\"\")\n        \
           body = self._request_json(\"GET\", f\"/api/xblue/nodes/{{esc}}\")\n        \
           return {pascal}Node.from_dict(body)"
    );

    let mut sorted_actions = nt.actions.clone();
    sorted_actions.sort_by(|a, b| a.name.cmp(&b.name));
    for act in &sorted_actions {
        let act_pascal = to_pascal_case(&act.name);
        let act_snake = to_snake_case(&act.name);
        let act_lit = serde_json::to_string(&act.name).unwrap_or_else(|_| String::from("\"act\""));
        let _w = writeln!(
            out,
            "\n    def invoke_{snake}_{act_snake}(\n        \
               self,\n        \
               node_key: str,\n        \
               payload: {pascal}{act_pascal}Input,\n        \
               *,\n        \
               expected_row_version: int | None = None,\n        \
               idempotency_key: str | None = None,\n        \
               dry_run: bool = False,\n    \
             ) -> ActionInvokeResult:\n        \
               idem = idempotency_key if idempotency_key is not None else f\"sdk-{{uuid.uuid4().hex}}\"\n        \
               req_body: dict[str, object] = {{\n            \
                 \"inputs\": payload.to_dict(),\n            \
                 \"idempotency_key\": idem,\n            \
                 \"dry_run\": dry_run,\n        \
               }}\n        \
               if expected_row_version is not None:\n            \
                 req_body[\"expected_version\"] = expected_row_version\n        \
               ty = urllib.parse.quote({type_lit}, safe=\"\")\n        \
               nk = urllib.parse.quote(node_key, safe=\"\")\n        \
               ac = urllib.parse.quote({act_lit}, safe=\"\")\n        \
               sub = urllib.parse.quote(self._subgraph_slug, safe=\"\")\n        \
               resp = self._request_json(\n            \
                 \"POST\",\n            \
                 f\"/api/xblue/objects/{{ty}}/{{nk}}/actions/{{ac}}?subgraph={{sub}}\",\n            \
                 req_body,\n        \
               )\n        \
               return ActionInvokeResult.from_dict(resp)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_zero_any_typescript_and_strict_python_sdk() {
        let mut nt = NodeTypeSpec {
            name: String::from("CreditCustomer"),
            display_name: String::from("授信客户"),
            properties: vec![
                PropertySpec {
                    name: String::from("risk_tier"),
                    data_type: DataType::String,
                    kind: PropertyKind::Attribute,
                    required: true,
                    allowed_values: Some(vec![String::from("LOW"), String::from("HIGH")]),
                    ..PropertySpec::default()
                },
                PropertySpec {
                    name: String::from("exposure"),
                    data_type: DataType::Float64,
                    kind: PropertyKind::Metric,
                    required: false,
                    ..PropertySpec::default()
                },
            ],
            ..NodeTypeSpec::default()
        };
        nt.actions.push(ActionSpec {
            name: String::from("freeze_credit"),
            parameters: vec![ActionParamSpec {
                name: String::from("reason"),
                data_type: DataType::String,
                required: true,
                ..ActionParamSpec::default()
            }],
            ..ActionSpec::default()
        });
        let doc = SchemaDoc {
            node_types: vec![nt],
            edge_types: Vec::new(),
            mappings: Vec::new(),
        };

        let ts = generate_typed_sdk("fin_risk", &doc, TypedSdkLanguage::Typescript);
        assert_eq!(ts.filename, "fin_risk_sdk.ts");
        assert!(ts.code.contains("export interface CreditCustomerNode"));
        assert!(ts.code.contains("invokeCreditCustomerFreezeCredit"));
        assert!(!ts.code.contains(": any"));
        assert!(!ts.code.contains("<any>"));

        let py = generate_typed_sdk("fin_risk", &doc, TypedSdkLanguage::Python);
        assert_eq!(py.filename, "fin_risk_sdk.py");
        assert!(py.code.starts_with("from __future__ import annotations"));
        assert!(py.code.contains("@dataclass(frozen=True, slots=True)"));
        assert!(py.code.contains("class CreditCustomerNode:"));
        assert!(
            py.code
                .contains("def invoke_credit_customer_freeze_credit(")
        );
    }
}

//! Hybrid retrieval `RERANK` passage refinement and pre-write `row_version` / `StateMachineSpec`
//! freshness verification for `AxAgent` (`04-STEP44` §44.0).

use std::collections::HashMap;

use axpoint_domain::enums::MessageRole;
use axpoint_domain::graph::NodeListQuery;
use axpoint_domain::ports::{GraphQueryPort, GraphStorePort, StudioRepository};
use axpoint_domain::topology::BlueNode;
use axpoint_domain::{AppError, FusedHit};
use axpoint_llm::LlmRouter;
use uuid::Uuid;

use crate::MessageRecord;

/// Default candidate pool size passed from hybrid `RRF` retrieval into `Purpose::Rerank` (`Top-24`).
pub const DEFAULT_RERANK_CANDIDATE_POOL: usize = 24;

/// Snapshot of a business node's `row_version` and lifecycle state observed earlier in an agent session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeFreshnessSnapshot {
    /// Observed `xb_nodes.id`, if present in tool output.
    pub node_id: Option<Uuid>,
    /// Observed `xb_nodes.type_name`.
    pub type_name: String,
    /// Observed `xb_nodes.node_key`.
    pub node_key: String,
    /// Observed `xb_nodes.row_version`.
    pub row_version: i64,
    /// Observed string properties snapshot (used to compare `StateMachineSpec.state_property`).
    pub string_props: HashMap<String, String>,
}

/// Reranks hybrid `RRF` [`FusedHit`] candidates via [`LlmRouter::rerank_passages`] (`Purpose::Rerank`)
/// when the tenant has an active `RERANK` provider, gracefully preserving `RRF` order otherwise.
pub async fn rerank_fused_hits(
    router: &LlmRouter,
    tenant_id: &str,
    caller_user_id: Option<Uuid>,
    query: &str,
    mut hits: Vec<FusedHit>,
    top_k: usize,
) -> Vec<FusedHit> {
    if hits.is_empty() || top_k == 0 {
        hits.truncate(top_k);
        return hits;
    }
    let pool_len = hits.len().min(DEFAULT_RERANK_CANDIDATE_POOL.max(top_k));
    hits.truncate(pool_len);
    let passages: Vec<String> = hits
        .iter()
        .map(|h| format!("{}\n{}", h.doc_title, h.content))
        .collect();

    let reranked_opt = match router
        .rerank_passages(tenant_id, caller_user_id, query, &passages, top_k)
        .await
    {
        Ok(res) => res,
        Err(err) => {
            tracing::warn!(tenant_id, error = %err, "rerank_fused_hits lookup failed; keeping RRF order");
            None
        }
    };

    let Some(scores) = reranked_opt else {
        hits.truncate(top_k);
        return hits;
    };
    if scores.is_empty() {
        hits.truncate(top_k);
        return hits;
    }

    let mut ordered = Vec::with_capacity(top_k.min(hits.len()));
    let mut picked_indices = Vec::with_capacity(scores.len());
    for item in scores {
        if let Some(hit) = hits.get(item.index).cloned() {
            let mut enriched = hit;
            enriched
                .traces
                .push(format!("rerank:{:.4}", item.relevance_score));
            ordered.push(enriched);
            picked_indices.push(item.index);
            if ordered.len() >= top_k {
                break;
            }
        }
    }
    if ordered.len() < top_k {
        for (idx, hit) in hits.into_iter().enumerate() {
            if !picked_indices.contains(&idx) {
                ordered.push(hit);
                if ordered.len() >= top_k {
                    break;
                }
            }
        }
    }
    ordered
}

/// Scans persisted [`MessageRecord`] tool outputs in a conversation to extract the most recent
/// `(type_name, node_key) -> NodeFreshnessSnapshot` observed by the agent prior to a write call.
#[must_use]
pub fn extract_node_snapshots_from_messages(
    messages: &[MessageRecord],
) -> HashMap<(String, String), NodeFreshnessSnapshot> {
    let mut map = HashMap::new();
    for msg in messages {
        if msg.role != MessageRole::Tool {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&msg.content) else {
            continue;
        };
        collect_snapshots_from_json(&val, &mut map);
    }
    map
}

fn collect_snapshots_from_json(
    val: &serde_json::Value,
    out: &mut HashMap<(String, String), NodeFreshnessSnapshot>,
) {
    match val {
        serde_json::Value::Object(obj) => {
            if let Some(snap) = try_decode_node_snapshot(obj) {
                out.insert((snap.type_name.clone(), snap.node_key.clone()), snap);
            }
            for key in ["node", "items", "nodes", "hits"] {
                if let Some(child) = obj.get(key) {
                    collect_snapshots_from_json(child, out);
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_snapshots_from_json(item, out);
            }
        }
        _ => {}
    }
}

fn try_decode_node_snapshot(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> Option<NodeFreshnessSnapshot> {
    let type_name = obj
        .get("type_name")
        .and_then(serde_json::Value::as_str)?
        .trim();
    let node_key = obj
        .get("node_key")
        .and_then(serde_json::Value::as_str)?
        .trim();
    let row_version = obj.get("row_version").and_then(serde_json::Value::as_i64)?;
    if type_name.is_empty() || node_key.is_empty() {
        return None;
    }
    let node_id = obj
        .get("id")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let mut string_props = HashMap::new();
    if let Some(props) = obj.get("properties").and_then(serde_json::Value::as_object) {
        for (k, v) in props {
            if let Some(s) = v.as_str() {
                string_props.insert(k.clone(), String::from(s));
            }
        }
    }
    Some(NodeFreshnessSnapshot {
        node_id,
        type_name: String::from(type_name),
        node_key: String::from(node_key),
        row_version,
        string_props,
    })
}

/// Parameters for [`verify_pre_write_node_freshness`].
pub struct PreWriteCheckInput<'a> {
    /// Tenant identifier.
    pub tenant_id: &'a str,
    /// Optional target node UUID (`write_node_metric` by `node_id`).
    pub node_id: Option<Uuid>,
    /// Optional target `(type_name, node_key)`.
    pub type_and_key: Option<(&'a str, &'a str)>,
    /// Optional `ActionSpec.name` when executing an `OBJECT_ACTION`.
    pub action_name: Option<&'a str>,
    /// Optional explicit `expected_version` / `row_version` supplied by caller or tool arguments.
    pub explicit_expected_version: Option<i64>,
    /// Session-cached snapshots extracted from prior tool messages in the conversation.
    pub session_snapshots: Option<&'a HashMap<(String, String), NodeFreshnessSnapshot>>,
}

/// Re-reads the target `BlueNode` and published `StateMachineSpec` immediately before executing
/// a mutating tool or `OBJECT_ACTION`, aborting stale writes when `row_version` or lifecycle state
/// diverged from the caller/session snapshot (`04-STEP44` §44.0).
///
/// Returns the live [`BlueNode`] on success so callers can pin `expected_version = Some(node.row_version)`.
///
/// # Errors
/// - [`AppError::NotFound`] (`"NOT_FOUND"`) if the target node does not exist;
/// - [`AppError::Conflict`] (`"VERSION_CONFLICT"` or `"STATE_CONFLICT"`) if `row_version` or
///   `StateMachineSpec` state changed since the session snapshot or violates transition guards.
pub async fn verify_pre_write_node_freshness<S>(
    store: &S,
    input: PreWriteCheckInput<'_>,
) -> Result<Option<BlueNode>, AppError>
where
    S: GraphStorePort + GraphQueryPort + StudioRepository + ?Sized,
{
    let live_opt =
        load_live_target_node(store, input.tenant_id, input.node_id, input.type_and_key).await?;
    let Some(live_node) = live_opt else {
        if input.action_name.is_some() || input.explicit_expected_version.is_some() {
            return Err(AppError::NotFound("NOT_FOUND"));
        }
        return Ok(None);
    };

    let cached_snap = input.session_snapshots.and_then(|snaps| {
        snaps
            .get(&(live_node.type_name.clone(), live_node.node_key.clone()))
            .or_else(|| snaps.values().find(|s| s.node_id == Some(live_node.id)))
    });

    let expected_ver = input
        .explicit_expected_version
        .or_else(|| cached_snap.map(|s| s.row_version));
    if let Some(exp) = expected_ver
        && live_node.row_version != exp
    {
        return Err(AppError::Conflict("VERSION_CONFLICT"));
    }

    verify_state_machine_freshness(
        store,
        input.tenant_id,
        &live_node,
        input.action_name,
        cached_snap,
    )
    .await?;

    Ok(Some(live_node))
}

async fn load_live_target_node<S>(
    store: &S,
    tenant_id: &str,
    node_id: Option<Uuid>,
    type_and_key: Option<(&str, &str)>,
) -> Result<Option<BlueNode>, AppError>
where
    S: GraphStorePort + GraphQueryPort + ?Sized,
{
    if let Some(nid) = node_id {
        return store.get_node(tenant_id, nid).await;
    }
    let Some((tname, nkey)) = type_and_key else {
        return Ok(None);
    };
    let page = store
        .list_nodes(
            tenant_id,
            NodeListQuery {
                type_name: Some(String::from(tname)),
                q: Some(String::from(nkey)),
                limit: Some(50),
                ..NodeListQuery::default()
            },
        )
        .await?;
    Ok(page.items.into_iter().find(|n| n.node_key == nkey))
}

async fn verify_state_machine_freshness<S>(
    store: &S,
    tenant_id: &str,
    live_node: &BlueNode,
    action_name: Option<&str>,
    cached_snap: Option<&NodeFreshnessSnapshot>,
) -> Result<(), AppError>
where
    S: StudioRepository + ?Sized,
{
    let Ok(published) = store.get_published_schema(tenant_id, "main").await else {
        return Ok(());
    };
    let Some(nt) = published
        .doc
        .node_types
        .iter()
        .find(|n| n.name == live_node.type_name)
    else {
        return Ok(());
    };
    let Some(ref sm) = nt.state_machine else {
        return Ok(());
    };

    let live_state = live_node
        .properties
        .get(&sm.state_property)
        .and_then(serde_json::Value::as_str)
        .unwrap_or(sm.initial_state.as_str());

    if let Some(snap) = cached_snap
        && let Some(cached_state) = snap.string_props.get(&sm.state_property)
        && cached_state != live_state
    {
        return Err(AppError::Conflict("STATE_CONFLICT"));
    }

    if let Some(act) = action_name {
        let matching: Vec<_> = sm
            .transitions
            .iter()
            .filter(|t| t.via_action == act)
            .collect();
        if !matching.is_empty()
            && !matching
                .iter()
                .any(|t| t.from_states.iter().any(|s| s == live_state))
        {
            return Err(AppError::Conflict("INVALID_STATE_TRANSITION"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axpoint_domain::RecallChannel;

    #[test]
    fn extracts_latest_node_snapshots_from_tool_messages() {
        let nid = Uuid::new_v4();
        let msg = MessageRecord {
            id: 1,
            tenant_id: String::from("t1"),
            conversation_id: Uuid::new_v4(),
            role: MessageRole::Tool,
            content: serde_json::json!({
                "id": nid,
                "type_name": "CreditAccount",
                "node_key": "ACC-01",
                "row_version": 3,
                "properties": { "status": "ACTIVE" }
            })
            .to_string(),
            tool_calls: None,
            tool_call_id: Some(String::from("tc_1")),
            agent_name: None,
            provider_id: None,
            prompt_tokens: None,
            completion_tokens: None,
            latency_ms: None,
            created_at: chrono::Utc::now(),
        };
        let snaps = extract_node_snapshots_from_messages(&[msg]);
        let found = snaps.get(&(String::from("CreditAccount"), String::from("ACC-01")));
        assert!(found.is_some());
        if let Some(s) = found {
            assert_eq!(s.row_version, 3);
            assert_eq!(
                s.string_props.get("status").map(String::as_str),
                Some("ACTIVE")
            );
        }
    }

    #[tokio::test]
    async fn rerank_fused_hits_preserves_rrf_when_unconfigured() {
        let router = LlmRouter::new(axpoint_llm::LlmConfig {
            api_base: String::from("http://127.0.0.1:9"),
            api_key: String::new(),
            model: String::from("none"),
        })
        .with_cassette(None);

        let hits = vec![
            FusedHit {
                para_id: Uuid::new_v4(),
                doc_id: Uuid::new_v4(),
                doc_title: String::from("Doc A"),
                content: String::from("first passage"),
                rrf_score: 0.9,
                channels: vec![RecallChannel::Bm25],
                traces: Vec::new(),
            },
            FusedHit {
                para_id: Uuid::new_v4(),
                doc_id: Uuid::new_v4(),
                doc_title: String::from("Doc B"),
                content: String::from("second passage"),
                rrf_score: 0.7,
                channels: vec![RecallChannel::Vector],
                traces: Vec::new(),
            },
        ];
        let out = rerank_fused_hits(&router, "t1", None, "second", hits, 2).await;
        assert_eq!(out.len(), 2);
        assert_eq!(out.first().map(|h| h.doc_title.as_str()), Some("Doc A"));
    }
}

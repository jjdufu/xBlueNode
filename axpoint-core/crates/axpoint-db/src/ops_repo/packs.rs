//! Tenant-scoped extension pack runtime state (`ax_pack_states`) persistence and atomic
//! scheduled/event trigger freeze/resume (`03-STEP38` §38.1).

use std::collections::BTreeSet;

use axpoint_domain::AppError;
use axpoint_domain::ops::{PackStateRecord, PutExtensionPackStateRequest};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::PgStore;
use crate::tenant::begin_tenant_tx;

const SKIPPED_HASH_SENTINEL: &str = "SKIPPED_EXISTING";

fn is_valid_pack_id(pack_id: &str) -> bool {
    let bytes = pack_id.as_bytes();
    if bytes.len() < 2 || bytes.len() > 63 {
        return false;
    }
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    first.is_ascii_lowercase()
        && rest
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

fn decode_pack_state_row(row: &sqlx::postgres::PgRow) -> PackStateRecord {
    PackStateRecord {
        pack_id: row.get("pack_id"),
        enabled: row.get("enabled"),
        credential_id: row.get("credential_id"),
        config_json: row.get("config_json"),
        updated_by: row.get("updated_by"),
        updated_at: row.get("updated_at"),
    }
}

fn normalize_config_json(raw: &serde_json::Value) -> Result<serde_json::Value, AppError> {
    match raw {
        serde_json::Value::Null => Ok(serde_json::Value::Object(serde_json::Map::new())),
        serde_json::Value::Object(map) => Ok(serde_json::Value::Object(map.clone())),
        _ => Err(AppError::bad(
            "INVALID_ARGUMENT",
            "config_json must be a JSON object",
        )),
    }
}

fn parse_uuid_from_entry(val: &serde_json::Value) -> Option<Uuid> {
    if let Some(s) = val.as_str() {
        return Uuid::parse_str(s.trim()).ok();
    }
    if let Some(obj) = val.as_object() {
        if obj.get("content_hash").and_then(serde_json::Value::as_str)
            == Some(SKIPPED_HASH_SENTINEL)
        {
            return None;
        }
        return obj
            .get("id")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
    }
    None
}

fn collect_flow_ids_from_object_map(object_map: &serde_json::Value, out: &mut BTreeSet<Uuid>) {
    let Some(map) = object_map.as_object() else {
        return;
    };
    for (key, entry) in map {
        let is_flow_entry = key.starts_with("flow:")
            || entry
                .get("category")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|cat| cat == "flow");
        if is_flow_entry && let Some(fid) = parse_uuid_from_entry(entry) {
            out.insert(fid);
        }
    }
    if let Some(flows_val) = map.get("flows") {
        match flows_val {
            serde_json::Value::Array(items) => {
                for item in items {
                    if let Some(fid) = parse_uuid_from_entry(item) {
                        out.insert(fid);
                    }
                }
            }
            serde_json::Value::Object(nested) => {
                for item in nested.values() {
                    if let Some(fid) = parse_uuid_from_entry(item) {
                        out.insert(fid);
                    }
                }
            }
            _ => {}
        }
    }
}

async fn load_pack_installed_flow_ids_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: &str,
    pack_id: &str,
) -> Result<Vec<Uuid>, AppError> {
    let rows = sqlx::query(
        "SELECT object_map
           FROM ax_template_installs
          WHERE tenant_id = $1
            AND pack_id = $2
            AND status IN ('INSTALLED', 'INSTALLING')",
    )
    .bind(tenant_id)
    .bind(pack_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| {
        AppError::Database(format!(
            "query pack ax_template_installs.object_map failed: {err}"
        ))
    })?;

    let mut ids = BTreeSet::new();
    for row in &rows {
        let map_val: serde_json::Value = row.get("object_map");
        collect_flow_ids_from_object_map(&map_val, &mut ids);
    }
    Ok(ids.into_iter().collect())
}

pub(super) async fn get_pack_state_impl(
    store: &PgStore,
    tenant_id: &str,
    pack_id: &str,
) -> Result<Option<PackStateRecord>, AppError> {
    let trimmed = pack_id.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;
    let maybe_row = sqlx::query(
        "SELECT pack_id, enabled, credential_id, config_json, updated_by, updated_at
           FROM ax_pack_states
          WHERE tenant_id = $1 AND pack_id = $2",
    )
    .bind(tenant_id)
    .bind(trimmed)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|err| AppError::Database(format!("get ax_pack_states failed: {err}")))?;

    tx.commit()
        .await
        .map_err(|err| AppError::Database(format!("commit get_pack_state tx failed: {err}")))?;

    Ok(maybe_row.as_ref().map(decode_pack_state_row))
}

pub(super) async fn list_pack_states_impl(
    store: &PgStore,
    tenant_id: &str,
) -> Result<Vec<PackStateRecord>, AppError> {
    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;
    let rows = sqlx::query(
        "SELECT pack_id, enabled, credential_id, config_json, updated_by, updated_at
           FROM ax_pack_states
          WHERE tenant_id = $1
          ORDER BY pack_id ASC",
    )
    .bind(tenant_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|err| AppError::Database(format!("list ax_pack_states failed: {err}")))?;

    tx.commit()
        .await
        .map_err(|err| AppError::Database(format!("commit list_pack_states tx failed: {err}")))?;

    Ok(rows.iter().map(decode_pack_state_row).collect())
}

pub(super) async fn upsert_pack_state_and_freeze_impl(
    store: &PgStore,
    tenant_id: &str,
    pack_id: &str,
    actor: Option<Uuid>,
    req: &PutExtensionPackStateRequest,
) -> Result<(PackStateRecord, i64), AppError> {
    let clean_pack = pack_id.trim();
    if !is_valid_pack_id(clean_pack) {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("pack_id '{clean_pack}' must match ^[a-z][a-z0-9_]{{1,62}}$"),
        ));
    }
    let config_json = normalize_config_json(&req.config_json)?;

    let mut tx = begin_tenant_tx(store.pool(), tenant_id).await?;

    if let Some(cred_id) = req.credential_id {
        let cred_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM ds_credentials WHERE tenant_id = $1 AND id = $2)",
        )
        .bind(tenant_id)
        .bind(cred_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("check ds_credentials exists failed: {err}")))?;
        if !cred_exists {
            return Err(AppError::NotFound("CREDENTIAL_NOT_FOUND"));
        }
    }

    let state_row = sqlx::query(
        "INSERT INTO ax_pack_states (
             tenant_id, pack_id, enabled, credential_id, config_json, updated_by, updated_at
         )
         VALUES ($1, $2, $3, $4, $5, $6, NOW())
         ON CONFLICT (tenant_id, pack_id) DO UPDATE SET
             enabled = EXCLUDED.enabled,
             credential_id = EXCLUDED.credential_id,
             config_json = EXCLUDED.config_json,
             updated_by = EXCLUDED.updated_by,
             updated_at = NOW()
         RETURNING pack_id, enabled, credential_id, config_json, updated_by, updated_at",
    )
    .bind(tenant_id)
    .bind(clean_pack)
    .bind(req.enabled)
    .bind(req.credential_id)
    .bind(&config_json)
    .bind(actor)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| AppError::Database(format!("upsert ax_pack_states failed: {err}")))?;

    let flow_ids = load_pack_installed_flow_ids_tx(&mut tx, tenant_id, clean_pack).await?;
    let affected_deployments = if flow_ids.is_empty() {
        0_i64
    } else {
        let dep_res = sqlx::query(
            "UPDATE ax_flow_deployments
                SET suspended = $3
              WHERE tenant_id = $1
                AND flow_id = ANY($2)",
        )
        .bind(tenant_id)
        .bind(&flow_ids)
        .bind(!req.enabled)
        .execute(&mut *tx)
        .await
        .map_err(|err| {
            AppError::Database(format!("sync ax_flow_deployments.suspended failed: {err}"))
        })?;

        sqlx::query(
            "UPDATE ax_flow_hooks
                SET enabled = $3
              WHERE tenant_id = $1
                AND flow_id = ANY($2)",
        )
        .bind(tenant_id)
        .bind(&flow_ids)
        .bind(req.enabled)
        .execute(&mut *tx)
        .await
        .map_err(|err| AppError::Database(format!("sync ax_flow_hooks.enabled failed: {err}")))?;

        i64::try_from(dep_res.rows_affected()).unwrap_or(i64::MAX)
    };

    tx.commit().await.map_err(|err| {
        AppError::Database(format!("commit upsert_pack_state_and_freeze tx: {err}"))
    })?;

    Ok((decode_pack_state_row(&state_row), affected_deployments))
}

#[cfg(test)]
mod pack_unit_tests {
    use super::*;

    #[test]
    fn extract_flow_ids_reads_category_and_flows_array_while_skipping_reused() {
        let f1 = Uuid::from_u128(101);
        let f2 = Uuid::from_u128(102);
        let f_skipped = Uuid::from_u128(103);
        let raw = serde_json::json!({
            "flow:daily_sync": {
                "id": f1.to_string(),
                "category": "flow",
                "target_name": "daily-sync",
                "content_hash": "abc"
            },
            "flow:reused": {
                "id": f_skipped.to_string(),
                "category": "flow",
                "target_name": "reused",
                "content_hash": SKIPPED_HASH_SENTINEL
            },
            "flows": [f2.to_string()]
        });
        let mut out = BTreeSet::new();
        collect_flow_ids_from_object_map(&raw, &mut out);
        assert!(out.contains(&f1));
        assert!(out.contains(&f2));
        assert!(!out.contains(&f_skipped));
    }
}

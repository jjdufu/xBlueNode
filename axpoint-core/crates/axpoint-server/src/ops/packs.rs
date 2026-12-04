//! Tenant-scoped `AxOps` extension pack discovery, `AXPOINT_ALLOWED_PACKS` guardrail filtering,
//! runtime state toggling, credential hint resolution, and audit emission (`03-STEP38` §38.1).

use std::collections::BTreeMap;
use std::path::Path;

use axpoint_domain::AppError;
use axpoint_domain::axhub::PaginatedList;
use axpoint_domain::enums::{AuditAction, Environment, TemplatePackKind};
use axpoint_domain::ops::{
    ExtensionPackSummary, PackStateRecord, PutExtensionPackStateRequest, TemplateInstallRecord,
    TemplateInstallStatus, TemplateManifest, is_pack_allowed_by_env,
};
use axpoint_domain::platform::AuditRecord;
use axpoint_domain::ports::{ConnectionRepository, FlowRepository, OpsRepository};
use axpoint_security::AuthPrincipal;
use chrono::Utc;
use uuid::Uuid;

use super::OpsServices;
use super::templates::{
    SKIPPED_HASH_SENTINEL, list_templates_in_dir, read_manifest, read_pack_json, resolve_pack_dir,
    resolve_templates_dir,
};

/// Audit metadata passed to [`OpsServices::put_extension_pack_state`].
#[derive(Debug, Clone, Copy)]
pub struct PackStateAuditContext<'a> {
    /// Originating client IP address.
    pub client_ip: &'a str,
    /// Active `W3C` trace identifier.
    pub trace_id: &'a str,
}

fn current_allowed_packs_env() -> Option<String> {
    std::env::var("AXPOINT_ALLOWED_PACKS").ok()
}

fn select_pack_install<'a>(
    installs: &'a [TemplateInstallRecord],
    pack_id: &str,
) -> Option<&'a TemplateInstallRecord> {
    installs
        .iter()
        .find(|r| {
            r.pack_id == pack_id
                && matches!(
                    r.status,
                    TemplateInstallStatus::Installed | TemplateInstallStatus::Installing
                )
        })
        .or_else(|| installs.iter().find(|r| r.pack_id == pack_id))
}

fn extract_installed_flow_ids(install: Option<&TemplateInstallRecord>) -> Vec<Uuid> {
    let Some(rec) = install else {
        return Vec::new();
    };
    if !matches!(
        rec.status,
        TemplateInstallStatus::Installed | TemplateInstallStatus::Installing
    ) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (key, obj) in &rec.object_map {
        if (key.starts_with("flow:") || obj.category == "flow")
            && obj.content_hash != SKIPPED_HASH_SENTINEL
            && let Ok(fid) = Uuid::parse_str(obj.id.trim())
            && !out.contains(&fid)
        {
            out.push(fid);
        }
    }
    out
}

fn resolve_primary_dashboard_slug(
    pack_dir: &Path,
    manifest: &TemplateManifest,
    install: Option<&TemplateInstallRecord>,
) -> Option<String> {
    if let Some(rec) = install
        && rec.status == TemplateInstallStatus::Installed
    {
        for (key, obj) in &rec.object_map {
            if (key.starts_with("dashboard:") || obj.category == "dashboard")
                && !obj.target_name.trim().is_empty()
            {
                return Some(obj.target_name.clone());
            }
        }
    }
    let first_rel = manifest.contents.dashboards.first()?;
    let val = read_pack_json(pack_dir, first_rel).ok()?;
    val.get("slug")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

impl<S, P> OpsServices<S, P>
where
    S: OpsRepository + ConnectionRepository + FlowRepository + Sync,
{
    /// Lists all process-allowed `EXTENSION` packs enriched with tenant runtime state (`GET /api/axops/packs`).
    ///
    /// # Errors
    /// Returns [`AppError`] if reading template manifests on disk or querying tenant repositories fails.
    pub async fn list_extension_packs(
        &self,
        tenant_id: &str,
    ) -> Result<PaginatedList<ExtensionPackSummary>, AppError> {
        let Some(catalog_dir) = resolve_templates_dir() else {
            return Ok(PaginatedList {
                items: Vec::new(),
                next_cursor: None,
            });
        };
        let allowed_env = current_allowed_packs_env();
        let manifests: Vec<TemplateManifest> = list_templates_in_dir(&catalog_dir)?
            .into_iter()
            .filter(|m| {
                m.pack_kind == TemplatePackKind::Extension
                    && is_pack_allowed_by_env(&m.id, allowed_env.as_deref())
            })
            .collect();

        if manifests.is_empty() {
            return Ok(PaginatedList {
                items: Vec::new(),
                next_cursor: None,
            });
        }

        let states: BTreeMap<String, PackStateRecord> = self
            .store
            .list_pack_states(tenant_id)
            .await?
            .into_iter()
            .map(|s| (s.pack_id.clone(), s))
            .collect();
        let installs = self.store.list_template_installs(tenant_id).await?;
        let conn_names = self.load_credential_name_map(tenant_id).await?;

        let mut items = Vec::with_capacity(manifests.len());
        for manifest in manifests {
            let pack_dir = catalog_dir.join(&manifest.id);
            let state = states.get(&manifest.id);
            let summary = self
                .build_pack_summary(
                    tenant_id,
                    &pack_dir,
                    manifest,
                    state,
                    &installs,
                    &conn_names,
                )
                .await?;
            items.push(summary);
        }

        Ok(PaginatedList {
            items,
            next_cursor: None,
        })
    }

    /// Updates a tenant's runtime state for `pack_id`, atomically freezes/resumes pack flow deployments,
    /// and records `AuditAction::PackStateChange` (`PUT /api/axops/packs/{pack_id}/state`).
    ///
    /// # Errors
    /// Returns `404 TEMPLATE_NOT_FOUND` if `pack_id` is absent or not `EXTENSION`, `403 PACK_DISABLED`
    /// when blocked by `AXPOINT_ALLOWED_PACKS`, or `404 CREDENTIAL_NOT_FOUND` for unknown `credential_id`.
    pub async fn put_extension_pack_state(
        &self,
        principal: &AuthPrincipal,
        ctx: PackStateAuditContext<'_>,
        pack_id: &str,
        req: PutExtensionPackStateRequest,
    ) -> Result<ExtensionPackSummary, AppError> {
        let catalog_dir =
            resolve_templates_dir().ok_or(AppError::NotFound("TEMPLATE_NOT_FOUND"))?;
        let pack_dir = resolve_pack_dir(&catalog_dir, pack_id)?;
        let manifest = read_manifest(&pack_dir)?;
        if manifest.pack_kind != TemplatePackKind::Extension {
            return Err(AppError::NotFound("TEMPLATE_NOT_FOUND"));
        }
        let allowed_env = current_allowed_packs_env();
        if !is_pack_allowed_by_env(&manifest.id, allowed_env.as_deref()) {
            return Err(AppError::Forbidden("PACK_DISABLED"));
        }

        let tenant_id = principal.tenant_id.as_str();
        let actor = (!principal.user_id.is_nil()).then_some(principal.user_id);
        let (saved_state, affected_deployments) = self
            .store
            .upsert_pack_state_and_freeze(tenant_id, &manifest.id, actor, &req)
            .await?;

        self.emit_pack_state_audit(principal, ctx, &saved_state, affected_deployments)
            .await;

        let installs = self.store.list_template_installs(tenant_id).await?;
        let conn_names = self.load_credential_name_map(tenant_id).await?;
        self.build_pack_summary(
            tenant_id,
            &pack_dir,
            manifest,
            Some(&saved_state),
            &installs,
            &conn_names,
        )
        .await
    }

    async fn load_credential_name_map(
        &self,
        tenant_id: &str,
    ) -> Result<BTreeMap<Uuid, String>, AppError> {
        let conns = self.store.list_connections(tenant_id).await?;
        let mut map = BTreeMap::new();
        for (conn, cred_opt) in conns {
            if let Some(cred) = cred_opt {
                map.entry(cred.id).or_insert(conn.name);
            }
        }
        Ok(map)
    }

    async fn resolve_credential_hint(
        &self,
        tenant_id: &str,
        credential_id: Option<Uuid>,
        conn_names: &BTreeMap<Uuid, String>,
    ) -> Result<Option<String>, AppError> {
        let Some(cid) = credential_id else {
            return Ok(None);
        };
        if let Some(name) = conn_names.get(&cid) {
            return Ok(Some(name.clone()));
        }
        if let Some(cred) = self.store.get_credential(tenant_id, cid).await? {
            let short_id: String = cred.id.simple().to_string().chars().take(8).collect();
            return Ok(Some(format!("cred-{short_id}")));
        }
        Ok(None)
    }

    async fn count_active_pack_flows(
        &self,
        tenant_id: &str,
        flow_ids: &[Uuid],
    ) -> Result<i64, AppError> {
        let mut active = 0_i64;
        for &flow_id in flow_ids {
            let prod_dep = self
                .store
                .get_flow_deployment(tenant_id, flow_id, Environment::Prod)
                .await?;
            let is_active = if let Some(dep) = prod_dep {
                !dep.suspended
            } else {
                self.store
                    .get_flow_deployment(tenant_id, flow_id, Environment::Test)
                    .await?
                    .is_some_and(|dep| !dep.suspended)
            };
            if is_active {
                active = active.saturating_add(1);
            }
        }
        Ok(active)
    }

    async fn build_pack_summary(
        &self,
        tenant_id: &str,
        pack_dir: &Path,
        manifest: TemplateManifest,
        state: Option<&PackStateRecord>,
        installs: &[TemplateInstallRecord],
        conn_names: &BTreeMap<Uuid, String>,
    ) -> Result<ExtensionPackSummary, AppError> {
        let latest_install = select_pack_install(installs, &manifest.id);
        let flow_ids = extract_installed_flow_ids(latest_install);
        let active_flow_count = self.count_active_pack_flows(tenant_id, &flow_ids).await?;
        let credential_id = state.and_then(|s| s.credential_id);
        let credential_name = self
            .resolve_credential_hint(tenant_id, credential_id, conn_names)
            .await?;
        let primary_dashboard_slug =
            resolve_primary_dashboard_slug(pack_dir, &manifest, latest_install);

        Ok(ExtensionPackSummary {
            pack_id: manifest.id,
            name: manifest.name,
            version: manifest.version,
            industry: manifest.industry,
            description: manifest.description,
            enabled: state.is_some_and(|s| s.enabled),
            install_status: latest_install.map(|r| r.status),
            install_id: latest_install.map(|r| r.id),
            credential_id,
            credential_name,
            config_json: state.map_or_else(
                || serde_json::Value::Object(serde_json::Map::new()),
                |s| s.config_json.clone(),
            ),
            active_flow_count,
            primary_dashboard_slug,
            updated_at: state.map(|s| s.updated_at),
        })
    }

    async fn emit_pack_state_audit(
        &self,
        principal: &AuthPrincipal,
        ctx: PackStateAuditContext<'_>,
        state: &PackStateRecord,
        affected_deployments: i64,
    ) {
        let actor_id = (!principal.user_id.is_nil()).then_some(principal.user_id);
        self.audit.record(AuditRecord {
            tenant_id: principal.tenant_id.clone(),
            user_id: actor_id,
            username: principal.username.clone(),
            action: AuditAction::PackStateChange,
            resource_ref: format!("axops:pack:{}", state.pack_id),
            status_code: 200,
            client_ip: String::from(ctx.client_ip),
            trace_id: String::from(ctx.trace_id),
            detail_json: serde_json::json!({
                "pack_id": state.pack_id,
                "enabled": state.enabled,
                "credential_id": state.credential_id,
                "affected_deployments": affected_deployments,
            }),
            created_at: Utc::now(),
        });
        if let Err(err) = self.audit.flush().await {
            tracing::warn!(pack_id = %state.pack_id, error = %err, "pack state audit flush failed");
        }
    }
}

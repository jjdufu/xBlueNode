//! Two-tier Capability Registry (`ax_shared_listings`, `ax_shared_subscriptions`)
//! persistence and `SECURITY DEFINER` cross-tenant discovery/circuit-breaker queries (`04-STEP44` §44.1).

use axpoint_domain::AppError;
use axpoint_domain::enums::{SharedAssetKind, SharedReviewStatus, SharedVisibility};
use axpoint_domain::guard::PiiSpan;
use axpoint_domain::ops::{SharedListingRecord, SharedSubscriptionRecord};
use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use super::is_sqlstate;
use crate::PgStore;
use crate::tenant::begin_tenant_tx;

/// Input parameters for creating or updating an `ax_shared_listings` row.
#[derive(Debug, Clone)]
pub struct NewSharedListingInput {
    /// Pre-generated listing UUID (used to name `<id>.axpack.zip` on disk for `APP_PACK`).
    pub id: Uuid,
    /// Listing slug (`^[a-z][a-z0-9_-]{2,62}$`).
    pub slug: String,
    /// Shared asset kind (`APP_PACK`, `LIVE_AGENT`, `KNOWLEDGE_BASE`).
    pub asset_kind: SharedAssetKind,
    /// Source asset reference (`subgraph_slug`, `agent_id`, or document scope).
    pub target_ref: String,
    /// Pinned version integer.
    pub target_version: i32,
    /// Visibility tier (`TENANT` or `PLATFORM`).
    pub visibility: SharedVisibility,
    /// Initial governance status (`APPROVED` by default).
    pub review_status: SharedReviewStatus,
    /// Display title.
    pub title: String,
    /// Summary description.
    pub summary: String,
    /// Secret-free public manifest metadata JSON.
    pub manifest_json: serde_json::Value,
    /// Optional relative bundle path under `AXPOINT_DATA_ROOT`.
    pub bundle_relpath: Option<String>,
    /// Optional lowercase hex SHA-256 of the stored `.axpack.zip`.
    pub bundle_sha256: Option<String>,
}

/// Accessible shared listing paired with its optional internal `bundle_relpath`.
#[derive(Debug, Clone)]
pub struct AccessibleSharedListing {
    /// Public listing record.
    pub listing: SharedListingRecord,
    /// Relative `.axpack.zip` path under `AXPOINT_DATA_ROOT`, when `asset_kind == APP_PACK`.
    pub bundle_relpath: Option<String>,
}

/// Raw paragraph hit returned by `ax_search_subscribed_knowledge`.
#[derive(Debug, Clone)]
pub struct RawSubscribedKnowledgeRow {
    /// Paragraph UUID.
    pub para_id: Uuid,
    /// Document UUID.
    pub doc_id: Uuid,
    /// Document title.
    pub doc_title: String,
    /// Paragraph sequence number.
    pub seq_no: i32,
    /// Raw paragraph content prior to caller PII masking.
    pub content: String,
    /// Persisted `hg_paras.pii_spans` metadata.
    pub pii_spans: Vec<PiiSpan>,
}

/// Validates a registry listing or subscription `slug` against `^[a-z][a-z0-9_-]{2,62}$`.
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`"INVALID_ARGUMENT"`) if `raw` does not match the constraint.
pub fn validate_registry_slug(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let Some(&first) = bytes.first() else {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "registry slug cannot be empty",
        ));
    };
    if !(3..=63).contains(&bytes.len())
        || !first.is_ascii_lowercase()
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("invalid registry slug '{trimmed}': expected ^[a-z][a-z0-9_-]{{2,62}}$"),
        ));
    }
    Ok(String::from(trimmed))
}

fn decode_listing_row(
    row: &sqlx::postgres::PgRow,
    tenant_col: &str,
) -> Result<SharedListingRecord, AppError> {
    let id: Uuid = row
        .try_get("id")
        .map_err(|e| AppError::Database(format!("decode shared_listing.id: {e}")))?;
    let publisher_tenant_id: String = row
        .try_get(tenant_col)
        .map_err(|e| AppError::Database(format!("decode shared_listing.{tenant_col}: {e}")))?;
    let slug: String = row
        .try_get("slug")
        .map_err(|e| AppError::Database(format!("decode shared_listing.slug: {e}")))?;
    let raw_kind: String = row
        .try_get("asset_kind")
        .map_err(|e| AppError::Database(format!("decode shared_listing.asset_kind: {e}")))?;
    let asset_kind: SharedAssetKind = raw_kind.parse()?;
    let target_ref: String = row
        .try_get("target_ref")
        .map_err(|e| AppError::Database(format!("decode shared_listing.target_ref: {e}")))?;
    let target_version: i32 = row
        .try_get("target_version")
        .map_err(|e| AppError::Database(format!("decode shared_listing.target_version: {e}")))?;
    let raw_vis: String = row
        .try_get("visibility")
        .map_err(|e| AppError::Database(format!("decode shared_listing.visibility: {e}")))?;
    let visibility: SharedVisibility = raw_vis.parse()?;
    let raw_status: String = row
        .try_get("review_status")
        .map_err(|e| AppError::Database(format!("decode shared_listing.review_status: {e}")))?;
    let review_status: SharedReviewStatus = raw_status.parse()?;
    let title: String = row
        .try_get("title")
        .map_err(|e| AppError::Database(format!("decode shared_listing.title: {e}")))?;
    let summary: String = row
        .try_get("summary")
        .map_err(|e| AppError::Database(format!("decode shared_listing.summary: {e}")))?;
    let manifest_json: serde_json::Value = row
        .try_get("manifest_json")
        .map_err(|e| AppError::Database(format!("decode shared_listing.manifest_json: {e}")))?;
    let bundle_sha256: Option<String> = row
        .try_get("bundle_sha256")
        .map_err(|e| AppError::Database(format!("decode shared_listing.bundle_sha256: {e}")))?;
    let updated_at: DateTime<Utc> = row
        .try_get("updated_at")
        .map_err(|e| AppError::Database(format!("decode shared_listing.updated_at: {e}")))?;

    Ok(SharedListingRecord {
        id,
        publisher_tenant_id,
        slug,
        asset_kind,
        target_ref,
        target_version,
        visibility,
        review_status,
        title,
        summary,
        manifest_json,
        bundle_sha256,
        updated_at,
    })
}

impl PgStore {
    /// Lists shared capability listings for either `TENANT` (tenant-local RLS view) or `PLATFORM`
    /// (`ax_list_platform_registry()` approved cross-tenant catalog).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if querying PostgreSQL fails.
    pub async fn list_shared_listings(
        &self,
        tenant_id: &str,
        scope: SharedVisibility,
    ) -> Result<Vec<SharedListingRecord>, AppError> {
        if scope == SharedVisibility::Platform {
            let rows = sqlx::query(
                "SELECT id, publisher_tenant_id, slug, asset_kind, target_ref, target_version,
                        visibility, review_status, title, summary, manifest_json, bundle_sha256, updated_at
                   FROM ax_list_platform_registry()",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(|e| AppError::Database(format!("ax_list_platform_registry failed: {e}")))?;

            let mut out = Vec::with_capacity(rows.len());
            for row in &rows {
                out.push(decode_listing_row(row, "publisher_tenant_id")?);
            }
            return Ok(out);
        }

        let mut tx = begin_tenant_tx(&self.pool, tenant_id).await?;
        let rows = sqlx::query(
            "SELECT id, tenant_id, slug, asset_kind, target_ref, target_version,
                    visibility, review_status, title, summary, manifest_json, bundle_sha256, updated_at
               FROM ax_shared_listings
              WHERE tenant_id = $1
              ORDER BY updated_at DESC",
        )
        .bind(tenant_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| AppError::Database(format!("list ax_shared_listings failed: {e}")))?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(decode_listing_row(row, "tenant_id")?);
        }
        tx.commit()
            .await
            .map_err(|e| AppError::Database(format!("commit list_shared_listings tx: {e}")))?;
        Ok(out)
    }

    /// Inserts a new [`SharedListingRecord`] in `ax_shared_listings` under `tenant_id`.
    ///
    /// # Errors
    /// Returns [`AppError::BadRequest`] on invalid slug/title, [`AppError::Conflict`] on duplicate slug,
    /// or [`AppError::Database`] on storage failure.
    pub async fn create_shared_listing(
        &self,
        tenant_id: &str,
        actor: Option<Uuid>,
        input: NewSharedListingInput,
    ) -> Result<SharedListingRecord, AppError> {
        let slug = validate_registry_slug(&input.slug)?;
        let title = input.title.trim();
        if title.is_empty() {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                "listing title cannot be empty",
            ));
        }

        let mut tx = begin_tenant_tx(&self.pool, tenant_id).await?;
        let row = sqlx::query(
            "INSERT INTO ax_shared_listings (
                id, tenant_id, slug, asset_kind, target_ref, target_version,
                visibility, review_status, title, summary, manifest_json,
                bundle_relpath, bundle_sha256, published_by
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
             RETURNING id, tenant_id, slug, asset_kind, target_ref, target_version,
                       visibility, review_status, title, summary, manifest_json, bundle_sha256, updated_at",
        )
        .bind(input.id)
        .bind(tenant_id)
        .bind(&slug)
        .bind(input.asset_kind.as_str())
        .bind(input.target_ref.trim())
        .bind(input.target_version)
        .bind(input.visibility.as_str())
        .bind(input.review_status.as_str())
        .bind(title)
        .bind(input.summary.trim())
        .bind(&input.manifest_json)
        .bind(&input.bundle_relpath)
        .bind(&input.bundle_sha256)
        .bind(actor)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            if is_sqlstate(&e, "23505") {
                AppError::Conflict("LISTING_ALREADY_EXISTS")
            } else {
                AppError::Database(format!("insert ax_shared_listings failed: {e}"))
            }
        })?;

        let record = decode_listing_row(&row, "tenant_id")?;
        tx.commit()
            .await
            .map_err(|e| AppError::Database(format!("commit create_shared_listing tx: {e}")))?;
        Ok(record)
    }

    /// Updates `review_status` (`APPROVED`, `SUSPENDED`, `UNLISTED`, `PENDING_REVIEW`) on a listing
    /// owned by `tenant_id`, triggering immediate cross-tenant circuit-breaking on suspension/unlisting.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if updating `ax_shared_listings` fails.
    pub async fn update_shared_listing_status(
        &self,
        tenant_id: &str,
        listing_id: Uuid,
        actor: Option<Uuid>,
        status: SharedReviewStatus,
    ) -> Result<Option<SharedListingRecord>, AppError> {
        let mut tx = begin_tenant_tx(&self.pool, tenant_id).await?;
        let row_opt = sqlx::query(
            "UPDATE ax_shared_listings
                SET review_status = $3,
                    reviewed_by = COALESCE($4, reviewed_by),
                    updated_at = NOW()
              WHERE tenant_id = $1 AND id = $2
             RETURNING id, tenant_id, slug, asset_kind, target_ref, target_version,
                       visibility, review_status, title, summary, manifest_json, bundle_sha256, updated_at",
        )
        .bind(tenant_id)
        .bind(listing_id)
        .bind(status.as_str())
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| AppError::Database(format!("update ax_shared_listings status failed: {e}")))?;

        let decoded = match row_opt {
            Some(ref r) => Some(decode_listing_row(r, "tenant_id")?),
            None => None,
        };
        tx.commit().await.map_err(|e| {
            AppError::Database(format!("commit update_shared_listing_status tx: {e}"))
        })?;
        Ok(decoded)
    }

    /// Resolves a shared listing accessible to `caller_tenant` via `ax_get_accessible_shared_listing`.
    ///
    /// Returns `Ok(None)` immediately whenever `review_status != 'APPROVED'`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if calling `ax_get_accessible_shared_listing` fails.
    pub async fn get_accessible_shared_listing(
        &self,
        caller_tenant: &str,
        listing_id: Uuid,
    ) -> Result<Option<AccessibleSharedListing>, AppError> {
        let row_opt = sqlx::query(
            "SELECT id, publisher_tenant_id, slug, asset_kind, target_ref, target_version,
                    visibility, review_status, title, summary, manifest_json,
                    bundle_relpath, bundle_sha256, updated_at
               FROM ax_get_accessible_shared_listing($1, $2)",
        )
        .bind(listing_id)
        .bind(caller_tenant)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| AppError::Database(format!("ax_get_accessible_shared_listing failed: {e}")))?;

        let Some(row) = row_opt else {
            return Ok(None);
        };
        let bundle_relpath: Option<String> = row
            .try_get("bundle_relpath")
            .map_err(|e| AppError::Database(format!("decode bundle_relpath: {e}")))?;
        let listing = decode_listing_row(&row, "publisher_tenant_id")?;
        Ok(Some(AccessibleSharedListing {
            listing,
            bundle_relpath,
        }))
    }

    /// Subscribes `caller_tenant` to an accessible `APPROVED` listing (`ax_shared_subscriptions`).
    ///
    /// # Errors
    /// Returns [`AppError::NotFound`] if the listing is not accessible/approved, [`AppError::BadRequest`]
    /// on invalid `alias_slug`, [`AppError::Conflict`] on `alias_slug` collision, or [`AppError::Database`].
    pub async fn subscribe_shared_listing(
        &self,
        caller_tenant: &str,
        actor: Option<Uuid>,
        listing_id: Uuid,
        explicit_alias: Option<&str>,
    ) -> Result<(SharedSubscriptionRecord, AccessibleSharedListing), AppError> {
        let accessible = self
            .get_accessible_shared_listing(caller_tenant, listing_id)
            .await?
            .ok_or(AppError::NotFound("LISTING_NOT_FOUND"))?;

        let alias_slug = match explicit_alias.map(str::trim).filter(|s| !s.is_empty()) {
            Some(custom) => validate_registry_slug(custom)?,
            None => validate_registry_slug(&accessible.listing.slug)?,
        };

        let mut tx = begin_tenant_tx(&self.pool, caller_tenant).await?;
        let row = sqlx::query(
            "INSERT INTO ax_shared_subscriptions (tenant_id, listing_id, enabled, alias_slug, created_by)
             VALUES ($1, $2, TRUE, $3, $4)
             ON CONFLICT (tenant_id, listing_id) DO UPDATE
                SET enabled = TRUE,
                    alias_slug = EXCLUDED.alias_slug
             RETURNING id, tenant_id, listing_id, alias_slug, enabled, created_at",
        )
        .bind(caller_tenant)
        .bind(listing_id)
        .bind(&alias_slug)
        .bind(actor)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            if is_sqlstate(&e, "23505") {
                AppError::Conflict("SUBSCRIPTION_ALIAS_CONFLICT")
            } else {
                AppError::Database(format!("upsert ax_shared_subscriptions failed: {e}"))
            }
        })?;

        let sub = SharedSubscriptionRecord {
            id: row.get("id"),
            tenant_id: row.get("tenant_id"),
            listing_id: row.get("listing_id"),
            alias_slug: row.get("alias_slug"),
            enabled: row.get("enabled"),
            listing: Some(accessible.listing.clone()),
            created_at: row.get("created_at"),
        };
        tx.commit()
            .await
            .map_err(|e| AppError::Database(format!("commit subscribe_shared_listing tx: {e}")))?;
        Ok((sub, accessible))
    }

    /// Lists all `ax_shared_subscriptions` in `caller_tenant`, hydrating each subscription live via
    /// `ax_get_accessible_shared_listing` so suspended/unlisted items immediately expose `listing: None`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] on PostgreSQL query failure.
    pub async fn list_shared_subscriptions(
        &self,
        caller_tenant: &str,
    ) -> Result<Vec<SharedSubscriptionRecord>, AppError> {
        let mut tx = begin_tenant_tx(&self.pool, caller_tenant).await?;
        let rows = sqlx::query(
            "SELECT id, tenant_id, listing_id, alias_slug, enabled, created_at
               FROM ax_shared_subscriptions
              WHERE tenant_id = $1
              ORDER BY created_at DESC",
        )
        .bind(caller_tenant)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| AppError::Database(format!("list ax_shared_subscriptions failed: {e}")))?;
        tx.commit()
            .await
            .map_err(|e| AppError::Database(format!("commit list_shared_subscriptions tx: {e}")))?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let listing_id: Uuid = row.get("listing_id");
            let hydrated = self
                .get_accessible_shared_listing(caller_tenant, listing_id)
                .await?
                .map(|acc| acc.listing);
            out.push(SharedSubscriptionRecord {
                id: row.get("id"),
                tenant_id: row.get("tenant_id"),
                listing_id,
                alias_slug: row.get("alias_slug"),
                enabled: row.get("enabled"),
                listing: hydrated,
                created_at: row.get("created_at"),
            });
        }
        Ok(out)
    }

    /// Fetches a single subscription owned by `caller_tenant`, hydrating `listing` via
    /// `ax_get_accessible_shared_listing`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] on PostgreSQL query failure.
    pub async fn get_shared_subscription(
        &self,
        caller_tenant: &str,
        subscription_id: Uuid,
    ) -> Result<Option<SharedSubscriptionRecord>, AppError> {
        let mut tx = begin_tenant_tx(&self.pool, caller_tenant).await?;
        let row_opt = sqlx::query(
            "SELECT id, tenant_id, listing_id, alias_slug, enabled, created_at
               FROM ax_shared_subscriptions
              WHERE tenant_id = $1 AND id = $2",
        )
        .bind(caller_tenant)
        .bind(subscription_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| AppError::Database(format!("get ax_shared_subscriptions failed: {e}")))?;
        tx.commit()
            .await
            .map_err(|e| AppError::Database(format!("commit get_shared_subscription tx: {e}")))?;

        let Some(row) = row_opt else {
            return Ok(None);
        };
        let listing_id: Uuid = row.get("listing_id");
        let hydrated = self
            .get_accessible_shared_listing(caller_tenant, listing_id)
            .await?
            .map(|acc| acc.listing);
        Ok(Some(SharedSubscriptionRecord {
            id: row.get("id"),
            tenant_id: row.get("tenant_id"),
            listing_id,
            alias_slug: row.get("alias_slug"),
            enabled: row.get("enabled"),
            listing: hydrated,
            created_at: row.get("created_at"),
        }))
    }

    /// Deletes a subscription owned by `caller_tenant`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] on PostgreSQL query failure.
    pub async fn delete_shared_subscription(
        &self,
        caller_tenant: &str,
        subscription_id: Uuid,
    ) -> Result<bool, AppError> {
        let mut tx = begin_tenant_tx(&self.pool, caller_tenant).await?;
        let res =
            sqlx::query("DELETE FROM ax_shared_subscriptions WHERE tenant_id = $1 AND id = $2")
                .bind(caller_tenant)
                .bind(subscription_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    AppError::Database(format!("delete ax_shared_subscriptions failed: {e}"))
                })?;
        tx.commit().await.map_err(|e| {
            AppError::Database(format!("commit delete_shared_subscription tx: {e}"))
        })?;
        Ok(res.rows_affected() > 0)
    }

    /// Executes cross-tenant zero-copy subscribed knowledge search via `ax_search_subscribed_knowledge`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if calling `ax_search_subscribed_knowledge` fails.
    pub async fn search_subscribed_knowledge_raw(
        &self,
        caller_tenant: &str,
        listing_id: Uuid,
        query: &str,
        limit: i32,
    ) -> Result<Vec<RawSubscribedKnowledgeRow>, AppError> {
        let rows = sqlx::query(
            "SELECT para_id, doc_id, doc_title, seq_no, content, pii_spans
               FROM ax_search_subscribed_knowledge($1, $2, $3, $4)",
        )
        .bind(listing_id)
        .bind(caller_tenant)
        .bind(query)
        .bind(limit.clamp(1, 20))
        .fetch_all(&self.pool)
        .await
        .map_err(|e| AppError::Database(format!("ax_search_subscribed_knowledge failed: {e}")))?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let spans_val: serde_json::Value = row.get("pii_spans");
            let pii_spans: Vec<PiiSpan> = serde_json::from_value(spans_val).unwrap_or_default();
            out.push(RawSubscribedKnowledgeRow {
                para_id: row.get("para_id"),
                doc_id: row.get("doc_id"),
                doc_title: row.get("doc_title"),
                seq_no: row.get("seq_no"),
                content: row.get("content"),
                pii_spans,
            });
        }
        Ok(out)
    }
}

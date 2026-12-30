//! Background worker handlers and periodic schedulers for `AxHub` (Step 02), `AxGraph` (Step 03), and `xBlueStudio` (Step 06).

pub(crate) mod aggregate_worker;
pub(crate) mod embed_worker;
pub(crate) mod knowledge_worker;
pub(crate) mod mapping_worker;
pub(crate) mod partition_worker;
pub(crate) mod rollup_worker;
pub(crate) mod scheduler;
pub(crate) mod sync_worker;

pub(crate) use aggregate_worker::GraphAggregateHandler;
pub(crate) use embed_worker::EmbedNodesHandler;
pub(crate) use knowledge_worker::KnowledgeSyncHandler;
pub(crate) use mapping_worker::MapMaterializeHandler;
pub(crate) use partition_worker::run_partition_worker;
pub(crate) use rollup_worker::{RollupJobHandler, run_rollup_scheduler};
pub(crate) use scheduler::{run_continuous_stream_coordinator, run_cron_scheduler};
pub(crate) use sync_worker::{
    CredentialRotateHandler, LakeMaintenanceHandler, ParseFileHandler, SyncDatasetHandler,
};

use axpoint_domain::AppError;
use sqlx::Row as _;

#[derive(Debug, Clone)]
enum AdvisoryLockKey {
    Int(i64),
    Hashed(String),
}

/// RAII guard for a session-level PostgreSQL advisory lock (`pg_try_advisory_lock`).
///
/// Only an explicit [`AdvisoryLockGuard::unlock`] that succeeds returns the underlying
/// `PoolConnection<Postgres>` back to `PgPool`; any `?` early return, unlock SQL error, or
/// `Drop` (including Tokio task cancellation) calls `drop(conn.detach())` so a locked session
/// is never leaked back into the connection pool.
pub(crate) struct AdvisoryLockGuard {
    conn: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
    key: AdvisoryLockKey,
}

impl AdvisoryLockGuard {
    /// Attempts to acquire `pg_try_advisory_lock($1)` on a dedicated pool connection.
    pub(crate) async fn try_acquire_int(
        pool: &sqlx::PgPool,
        key: i64,
    ) -> Result<Option<Self>, AppError> {
        let mut conn = pool.acquire().await.map_err(|err| {
            AppError::Database(format!("acquire advisory lock conn failed: {err}"))
        })?;
        let locked: bool = sqlx::query("SELECT pg_try_advisory_lock($1)")
            .bind(key)
            .fetch_one(&mut *conn)
            .await
            .map_err(|err| AppError::Database(format!("pg_try_advisory_lock failed: {err}")))?
            .get(0);
        if !locked {
            return Ok(None);
        }
        Ok(Some(Self {
            conn: Some(conn),
            key: AdvisoryLockKey::Int(key),
        }))
    }

    /// Attempts to acquire `pg_try_advisory_lock(hashtext($1))` on a dedicated pool connection.
    pub(crate) async fn try_acquire_hashed(
        pool: &sqlx::PgPool,
        key: &str,
    ) -> Result<Option<Self>, AppError> {
        let mut conn = pool.acquire().await.map_err(|err| {
            AppError::Database(format!("acquire advisory lock conn failed: {err}"))
        })?;
        let row = sqlx::query("SELECT pg_try_advisory_lock(hashtext($1)) AS locked")
            .bind(key)
            .fetch_one(&mut *conn)
            .await
            .map_err(|err| AppError::Database(format!("pg_try_advisory_lock failed: {err}")))?;
        let locked: bool = row.get("locked");
        if !locked {
            return Ok(None);
        }
        Ok(Some(Self {
            conn: Some(conn),
            key: AdvisoryLockKey::Hashed(String::from(key)),
        }))
    }

    /// Explicitly unlocks the PostgreSQL advisory lock, returning the connection to `PgPool`
    /// only when `pg_advisory_unlock` succeeds.
    pub(crate) async fn unlock(mut self) -> Result<(), AppError> {
        let Some(mut conn) = self.conn.take() else {
            return Ok(());
        };
        let res = match &self.key {
            AdvisoryLockKey::Int(key) => {
                sqlx::query("SELECT pg_advisory_unlock($1)")
                    .bind(key)
                    .execute(&mut *conn)
                    .await
            }
            AdvisoryLockKey::Hashed(key) => {
                sqlx::query("SELECT pg_advisory_unlock(hashtext($1))")
                    .bind(key)
                    .execute(&mut *conn)
                    .await
            }
        };
        if let Err(err) = res {
            drop(conn.detach());
            tracing::warn!(key = ?self.key, error = %err, "pg_advisory_unlock failed; detached connection");
            return Err(AppError::Database(format!(
                "pg_advisory_unlock failed: {err}"
            )));
        }
        Ok(())
    }
}

impl Drop for AdvisoryLockGuard {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            drop(conn.detach());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AdvisoryLockGuard, AdvisoryLockKey};

    #[tokio::test]
    async fn advisory_lock_guard_unlock_without_conn_is_noop() {
        let guard = AdvisoryLockGuard {
            conn: None,
            key: AdvisoryLockKey::Int(42),
        };
        assert!(guard.unlock().await.is_ok());
    }
}

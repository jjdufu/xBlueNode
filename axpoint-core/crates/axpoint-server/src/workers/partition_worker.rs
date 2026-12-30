//! Daily advisory-locked `xb_metric_series` partition maintenance worker (Step 03 §03.3.1).

use std::time::Duration;

use axpoint_db::PgStore;
use axpoint_domain::AppError;
use tokio::time::MissedTickBehavior;

const PARTITION_MAINTENANCE_INTERVAL: Duration = Duration::from_hours(24);

/// Advisory lock key for monthly metric partition lifecycle (`"AXGR_PRT"`).
const PARTITION_ADVISORY_LOCK_KEY: i64 = 0x4158_4752_5f50_5254;

/// Ensures future monthly partitions (`+3` months) and drops expired partitions once per day.
pub(crate) async fn run_partition_worker(
    store: PgStore,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(PARTITION_MAINTENANCE_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

    while !*shutdown_rx.borrow_and_update() {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = shutdown_rx.changed() => break,
        }
        if let Err(err) = try_maintain_partitions(&store).await {
            tracing::warn!(error = %err, "metric partition maintenance tick failed");
        }
    }
}

async fn try_maintain_partitions(store: &PgStore) -> Result<(), AppError> {
    let Some(lock_guard) = crate::workers::AdvisoryLockGuard::try_acquire_int(
        store.pool(),
        PARTITION_ADVISORY_LOCK_KEY,
    )
    .await?
    else {
        return Ok(());
    };

    let ensure_res = store.ensure_metric_partitions(24, 3).await;
    let drop_res = store.drop_expired_metric_partitions().await;

    if let Err(err) = lock_guard.unlock().await {
        tracing::warn!(error = %err, "partition worker pg_advisory_unlock failed");
    }

    ensure_res?;
    drop_res?;
    Ok(())
}

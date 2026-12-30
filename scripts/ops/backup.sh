#!/usr/bin/env bash
# 用法：backup.sh [FULL|DATABASE|LAKE] [EXISTING_BACKUP_ID]；需要 MIGRATION_DATABASE_URL、AXPOINT_DATA_ROOT、AXPOINT_BACKUP_DIR
set -euo pipefail
: "${MIGRATION_DATABASE_URL:?MIGRATION_DATABASE_URL is required}"
: "${AXPOINT_DATA_ROOT:?AXPOINT_DATA_ROOT is required}"
: "${AXPOINT_BACKUP_DIR:?AXPOINT_BACKUP_DIR is required}"

KIND=${1:-FULL}
EXISTING_ID=${2:-}
case "$KIND" in
  FULL|DATABASE|LAKE) ;;
  *) echo "backup: unsupported kind '$KIND' (expected FULL|DATABASE|LAKE)" >&2; exit 2 ;;
esac

TS=$(date -u +%Y%m%dT%H%M%SZ)
mkdir -p "$AXPOINT_BACKUP_DIR/snapshots"
BACKUP_ROOT="$(cd "$AXPOINT_BACKUP_DIR" && pwd -P)"
SNAPSHOTS_DIR="$BACKUP_ROOT/snapshots"
DEST="$SNAPSHOTS_DIR/$TS"
mkdir -p "$DEST/files/lake" "$DEST/files/assets"

ID="$EXISTING_ID"
mark_failed() {
  if [[ -n "${ID:-}" ]]; then
    psql "$MIGRATION_DATABASE_URL" -v ON_ERROR_STOP=1 -v id="$ID" <<'SQL' >/dev/null 2>&1 || true
UPDATE ax_backups
   SET status = 'FAILED',
       finished_at = now(),
       error_message = 'see logs'
 WHERE id = :'id';
SQL
  fi
}
trap mark_failed ERR

if [[ -n "$EXISTING_ID" ]]; then
  psql "$MIGRATION_DATABASE_URL" -v ON_ERROR_STOP=1 -Atq -v id="$ID" -v dest="$DEST" <<'SQL' >/dev/null
UPDATE ax_backups
   SET status = 'RUNNING',
       location = :'dest',
       started_at = now()
 WHERE id = :'id';
SQL
else
  ID=$(psql "$MIGRATION_DATABASE_URL" -v ON_ERROR_STOP=1 -Atq -v kind="$KIND" -v dest="$DEST" <<'SQL'
INSERT INTO ax_backups (backup_kind, status, location)
VALUES (:'kind', 'RUNNING', :'dest')
RETURNING id;
SQL
)
fi

if [[ "$KIND" != "LAKE" ]]; then
  PG_SERVER_MAJOR=$(psql "$MIGRATION_DATABASE_URL" -v ON_ERROR_STOP=1 -Atqc "SELECT current_setting('server_version_num')::int / 10000")
  PG_DUMP_MAJOR=0
  if command -v pg_dump >/dev/null 2>&1; then
    PG_DUMP_MAJOR=$(pg_dump --version | sed -E 's/^[^0-9]*([0-9]+).*/\1/')
  fi
  if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1 && { [[ "$PG_DUMP_MAJOR" -gt "$PG_SERVER_MAJOR" || "$PG_DUMP_MAJOR" -eq 0 ]] || docker ps --format '{{.Names}}' | grep -qx 'xbluenode-postgres-1'; }; then
    docker run --rm --network host -u "$(id -u):$(id -g)" -e HOME=/tmp -v "$DEST:/backup" \
      pgvector/pgvector:pg16 \
      pg_dump "$MIGRATION_DATABASE_URL" --format=directory --jobs=4 --file=/backup/db
  else
    pg_dump "$MIGRATION_DATABASE_URL" --format=directory --jobs=4 --file="$DEST/db"
  fi
fi

if [[ "$KIND" != "DATABASE" ]]; then
  # 湖目录在数据库中（lake_catalog 模式），数据文件只追加：复制目录与数据文件即可得到一致快照
  LINK_ARGS=()
  if [[ -d "$BACKUP_ROOT/latest/files/lake" ]]; then
    LATEST_LAKE="$(cd "$BACKUP_ROOT/latest/files/lake" && pwd -P)"
    LINK_ARGS=(--link-dest="$LATEST_LAKE")
  fi
  if [[ -d "$AXPOINT_DATA_ROOT/lake" ]]; then
    rsync -a "${LINK_ARGS[@]:+${LINK_ARGS[@]}}" "$AXPOINT_DATA_ROOT/lake/" "$DEST/files/lake/"
  fi
  if [[ -d "$AXPOINT_DATA_ROOT/assets" ]]; then
    rsync -a "$AXPOINT_DATA_ROOT/assets/" "$DEST/files/assets/"
  fi
fi

(cd "$DEST" && find . -type f ! -name 'MANIFEST.sha256' -print0 | sort -z | xargs -0 -r sha256sum > MANIFEST.sha256)
MIG=$(psql "$MIGRATION_DATABASE_URL" -v ON_ERROR_STOP=1 -Atqc "SELECT COALESCE(max(version), 0) FROM _sqlx_migrations")
SIZE=$(find "$DEST" -type f -exec ls -ln {} + | awk '{sum += $5} END {printf "%.0f\n", sum + 0}')
FILES=$(wc -l < "$DEST/MANIFEST.sha256" | awk '{print $1}')

psql "$MIGRATION_DATABASE_URL" -v ON_ERROR_STOP=1 -Atq -v id="$ID" -v size="$SIZE" -v mig="$MIG" -v files="$FILES" <<'SQL' >/dev/null
UPDATE ax_backups
   SET status = 'SUCCEEDED',
       finished_at = now(),
       size_bytes = :'size'::bigint,
       manifest = jsonb_build_object('migration', :'mig'::bigint, 'files', :'files'::bigint)
 WHERE id = :'id';
SQL
trap - ERR

ln -sfn "$DEST" "$BACKUP_ROOT/latest"
find "$SNAPSHOTS_DIR" -maxdepth 1 -mindepth 1 -type d -mtime +"${AXPOINT_BACKUP_KEEP_DAYS:-14}" -exec rm -rf {} +
echo "backup: $DEST"

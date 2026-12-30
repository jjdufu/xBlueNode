#!/usr/bin/env bash
# 用法：start-services.sh [--restart core|parser]；后台启动 Sidecar 与 Core，真实进程 PID 写入 .gate/pids/
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"

RESTART_TARGET=""
if [[ "${1:-}" == "--restart" ]]; then
  if [[ $# -ne 2 ]]; then
    echo "usage: $0 [--restart core|parser]" >&2
    exit 2
  fi
  case "$2" in
    core|parser) RESTART_TARGET="$2" ;;
    *)
      echo "usage: $0 [--restart core|parser]" >&2
      exit 2
      ;;
  esac
elif [[ $# -ne 0 ]]; then
  echo "usage: $0 [--restart core|parser]" >&2
  exit 2
fi

set -a
# shellcheck disable=SC1091
source "$ROOT/.env.test"
set +a
export PATH="$ROOT/axpoint-parser/.venv/bin:$PATH"
mkdir -p "$ROOT/.gate/pids" "$ROOT/.gate/logs"

start_parser() {
  local parser_port="${PARSER_BASE_URL##*:}"
  parser_port="${parser_port%%/*}"
  [[ -z "$parser_port" ]] && parser_port=8001
  (
    cd "$ROOT/axpoint-parser"
    nohup uvicorn main:app --host 127.0.0.1 --port "$parser_port" > "$ROOT/.gate/logs/parser.log" 2>&1 &
    echo $! > "$ROOT/.gate/pids/parser"
  )
}

start_core() {
  local target_dir="${CARGO_TARGET_DIR:-$ROOT/axpoint-core/target}"
  (
    cd "$ROOT/axpoint-core"
    cargo build -q -p axpoint-server
    nohup "$target_dir/debug/axpoint-server" > "$ROOT/.gate/logs/core.log" 2>&1 &
    echo $! > "$ROOT/.gate/pids/core"
  )
}

stop() {
  local pid_file="$ROOT/.gate/pids/$1"
  if [[ -f "$pid_file" ]]; then
    local pid
    pid="$(cat "$pid_file" 2>/dev/null || true)"
    if [[ "$pid" =~ ^[0-9]+$ ]] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      local waited=0
      while kill -0 "$pid" 2>/dev/null; do
        if (( waited >= 50 )); then
          kill -9 "$pid" 2>/dev/null || true
          local kill_wait=0
          while kill -0 "$pid" 2>/dev/null && (( kill_wait < 20 )); do
            sleep 0.1
            kill_wait=$((kill_wait + 1))
          done
          break
        fi
        sleep 0.1
        waited=$((waited + 1))
      done
    fi
    rm -f "$pid_file"
  fi
}

wait_http() {
  for _ in $(seq 1 180); do
    curl -sf "$1" >/dev/null && return 0
    sleep 1
  done
  echo "timeout: $1" >&2
  exit 1
}

if [[ -n "$RESTART_TARGET" ]]; then
  stop "$RESTART_TARGET"
  "start_$RESTART_TARGET"
else
  stop parser
  stop core
  (cd "$ROOT/xbluenode-web" && VITE_DEV_TOKEN="$AXPOINT_DEV_TOKEN" npm run build >/dev/null)
  start_parser
  start_core
fi

wait_http "$PARSER_BASE_URL/health"
wait_http "$CORE_BASE_URL/api/health"
echo "services: OK"

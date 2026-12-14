#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
compose_file="$root/deploy/compose.yaml"
env_file="$root/.aos/infra.env"
project="aos-infra"
nats_port="${AOS_INFRA_NATS_PORT:-54222}"
pg_port="${AOS_INFRA_PG_PORT:-55442}"
export AOS_INFRA_NATS_PORT="$nats_port" AOS_INFRA_PG_PORT="$pg_port"

compose() {
  if docker compose version >/dev/null 2>&1; then
    docker compose -p "$project" -f "$compose_file" "$@"
  elif podman compose version >/dev/null 2>&1; then
    podman compose -p "$project" -f "$compose_file" "$@"
  else
    echo "neither docker compose nor podman compose is available" >&2
    return 1
  fi
}

engine() {
  if docker compose version >/dev/null 2>&1; then
    echo docker
  else
    echo podman
  fi
}

health() {
  "$(engine)" inspect --format '{{if .State.Health}}{{.State.Health.Status}}{{else}}{{.State.Status}}{{end}}' "$1" 2>/dev/null || echo missing
}

load_env() {
  if [ ! -f "$env_file" ]; then
    echo "no $env_file: run scripts/infra.sh up first" >&2
    return 1
  fi
  set -a
  . "$env_file"
  set +a
}

cmd_up() {
  mkdir -p "$root/.aos"
  if [ -z "${AOS_PG_PASSWORD:-}" ] && [ -f "$env_file" ]; then
    AOS_PG_PASSWORD="$(sed -n 's/^AOS_TEST_PG_URL=postgres:\/\/aos:\([^@]*\)@.*/\1/p' "$env_file")"
  fi
  if [ -z "${AOS_PG_PASSWORD:-}" ]; then
    AOS_PG_PASSWORD="$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  fi
  export AOS_PG_PASSWORD
  compose up -d
  local tries=0
  until [ "$(health aos-infra-nats)" = healthy ] && [ "$(health aos-infra-pg)" = healthy ]; do
    tries=$((tries + 1))
    if [ "$tries" -gt 90 ]; then
      echo "infra did not become healthy" >&2
      compose ps >&2 || true
      return 1
    fi
    sleep 2
  done
  umask 077
  cat >"$env_file" <<ENV
AOS_TEST_NATS_URL=nats://127.0.0.1:${nats_port}
AOS_TEST_PG_URL=postgres://aos:${AOS_PG_PASSWORD}@127.0.0.1:${pg_port}/aos
ENV
  chmod 600 "$env_file"
  echo "infra is up; urls in $env_file"
}

cmd_down() {
  AOS_PG_PASSWORD="${AOS_PG_PASSWORD:-unused}" compose down -v
  rm -f "$env_file"
  echo "infra is down"
}

cmd_status() {
  echo "aos-infra-nats: $(health aos-infra-nats)"
  echo "aos-infra-pg: $(health aos-infra-pg)"
}

cmd_urls() {
  load_env
  sed 's#\(postgres://[^:]*:\)[^@]*@#\1***@#' "$env_file"
}

cmd_test() {
  load_env
  cd "$root"
  export CARGO_BUILD_JOBS=2
  local failed=0
  local name
  for name in "aos-bus" "aos-store" "aos-kernel"; do
    local args
    case "$name" in
      aos-bus) args=(-p aos-bus --features nats) ;;
      aos-store) args=(-p aos-store) ;;
      aos-kernel) args=(-p aos-kernel --test distributed) ;;
    esac
    if cargo test "${args[@]}"; then
      echo "PASS $name"
    else
      echo "FAIL $name"
      failed=1
    fi
  done
  if [ "$failed" -eq 0 ]; then
    echo "infra tests: all passed"
  else
    echo "infra tests: failures"
  fi
  return "$failed"
}

case "${1:-}" in
  up) cmd_up ;;
  down) cmd_down ;;
  status) cmd_status ;;
  test) cmd_test ;;
  urls) cmd_urls ;;
  *)
    echo "usage: scripts/infra.sh up|down|status|test|urls" >&2
    exit 2
    ;;
esac

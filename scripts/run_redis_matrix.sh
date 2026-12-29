#!/usr/bin/env bash
# Run the real Redis/Valkey integration suites against a Redis 7 and a Valkey 8
# server started with Docker, producing a matrix of results.
#
# Suites (all gated on RUSTPBX_TEST_REDIS_URL, all ignored by default):
#   call::runtime::redis_session_registry::tests::real_redis_lua_scripts_roundtrip
#   call::runtime::dialog_snapshot::tests::real_redis_dialog_snapshot_store_lifecycle
#   proxy::locator_redis::tests::*
#   proxy::trunk_lease::tests::real_redis_trunk_lease_lifecycle
#
# Usage:
#   scripts/run_redis_matrix.sh
#   REDIS_IMAGE=docker.1ms.run/library/redis:7-alpine \
#   VALKEY_IMAGE=docker.1ms.run/valkey/valkey:8-alpine \
#     scripts/run_redis_matrix.sh
#
# The script starts two throwaway containers (rustpbx-redis7-test on 16379,
# rustpbx-valkey8-test on 16380), runs every suite on both, prints versions and
# pass/fail counts, and always removes the containers on exit.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

REDIS_IMAGE="${REDIS_IMAGE:-redis:7-alpine}"
VALKEY_IMAGE="${VALKEY_IMAGE:-valkey/valkey:8-alpine}"
REDIS_PORT="${REDIS_PORT:-16379}"
VALKEY_PORT="${VALKEY_PORT:-16380}"
REDIS_NAME="rustpbx-redis7-test"
VALKEY_NAME="rustpbx-valkey8-test"

cleanup() {
  docker rm -f "$REDIS_NAME" "$VALKEY_NAME" >/dev/null 2>&1 || true
}
trap cleanup EXIT

wait_ready() {
  local name="$1" cli="$2" port="$3"
  for _ in $(seq 1 30); do
    if docker exec "$name" "$cli" -p 6379 ping 2>/dev/null | grep -q PONG; then
      return 0
    fi
    sleep 1
  done
  echo "ERROR: $name did not become ready on port $port" >&2
  return 1
}

run_suites() {
  local label="$1" url="$2"
  local failures=0
  echo "=== $label ($url) ==="

  echo "--- session registry Lua scripts ---"
  if RUSTPBX_TEST_REDIS_URL="$url" cargo test --offline --lib \
    call::runtime::redis_session_registry::tests::real_redis_lua_scripts_roundtrip \
    -- --ignored --exact --nocapture; then :; else failures=$((failures + 1)); fi

  echo "--- dialog snapshot store ---"
  if RUSTPBX_TEST_REDIS_URL="$url" cargo test --offline --lib \
    call::runtime::dialog_snapshot::tests::real_redis_dialog_snapshot_store_lifecycle \
    -- --ignored --exact --test-threads=1 --nocapture; then :; else failures=$((failures + 1)); fi

  echo "--- locator ---"
  if RUSTPBX_TEST_REDIS_URL="$url" cargo test --offline --lib \
    proxy::locator_redis::tests:: \
    -- --ignored --test-threads=1 --nocapture; then :; else failures=$((failures + 1)); fi

  echo "--- trunk lease ---"
  if RUSTPBX_TEST_REDIS_URL="$url" cargo test --offline --lib \
    proxy::trunk_lease::tests::real_redis_trunk_lease_lifecycle \
    -- --ignored --exact --test-threads=1 --nocapture; then :; else failures=$((failures + 1)); fi

  echo "=== $label: $failures failing suite(s) ==="
  return "$failures"
}

cleanup
docker run -d --name "$REDIS_NAME" -p "${REDIS_PORT}:6379" "$REDIS_IMAGE" >/dev/null
docker run -d --name "$VALKEY_NAME" -p "${VALKEY_PORT}:6379" "$VALKEY_IMAGE" >/dev/null

wait_ready "$REDIS_NAME" redis-cli "$REDIS_PORT"
wait_ready "$VALKEY_NAME" valkey-cli "$VALKEY_PORT"

echo "Redis image: $REDIS_IMAGE"
docker exec "$REDIS_NAME" redis-server --version
echo "Valkey image: $VALKEY_IMAGE"
docker exec "$VALKEY_NAME" valkey-server --version

failed=0
run_suites "Redis 7" "redis://127.0.0.1:${REDIS_PORT}/0" || failed=$((failed + $?))
run_suites "Valkey 8" "redis://127.0.0.1:${VALKEY_PORT}/0" || failed=$((failed + $?))

if [ "$failed" -ne 0 ]; then
  echo "FAILED: $failed suite run(s) failed" >&2
  exit 1
fi
echo "OK: all Redis/Valkey integration suites passed on both servers"

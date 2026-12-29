#!/usr/bin/env bash
# Run every PostgreSQL-gated integration test against a throwaway
# postgres:17-alpine container.
#
# Suites:
#   root lib (RUSTPBX_POSTGRES_TEST_URL / RUSTPBX_TEST_POSTGRES_URL -> rustpbx_it)
#     src/api/mod.rs                     postgres_control_plane_admin_api_roundtrip
#     src/callrecord/tests.rs            (3 tests)
#     src/console/handlers/metrics.rs    voicemail metrics postgres
#     src/proxy/tests/user_db_test.rs    test_db_backend_lookups_postgres
#     src/report/domain_report.rs        test_voicemail_report_postgres
#   crates/rustpbx-tenant                postgres_schema_and_token_roundtrip
#   crates/rustpbx-models                postgres_timestamp_columns_become_timestamptz
#   crates/rustpbx-campaign              postgres_migrations_auth_and_campaign_flow
#   root lib proxy_stream_forwards_from_owning_peer (db must match /rustpbx_registrytest_*)
#
# Usage:
#   scripts/run_postgres_integration.sh
#   POSTGRES_IMAGE=docker.1ms.run/library/postgres:17-alpine \
#   POSTGRES_PORT=15432 scripts/run_postgres_integration.sh
#
# The script starts rustpbx-pg-test (POSTGRES_PASSWORD=rustpbx, port 15432),
# creates the disposable databases, runs each suite, prints its result, and
# always removes the container on exit.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

POSTGRES_IMAGE="${POSTGRES_IMAGE:-postgres:17-alpine}"
POSTGRES_PORT="${POSTGRES_PORT:-15432}"
POSTGRES_NAME="rustpbx-pg-test"
PG_USER="postgres"
PG_PASS="rustpbx"
BASE_URL="postgres://${PG_USER}:${PG_PASS}@127.0.0.1:${POSTGRES_PORT}"

cleanup() {
  docker rm -f "$POSTGRES_NAME" >/dev/null 2>&1 || true
}
trap cleanup EXIT

cleanup
docker run -d --name "$POSTGRES_NAME" \
  -e "POSTGRES_PASSWORD=${PG_PASS}" \
  -e "POSTGRES_DB=rustpbx_test" \
  -p "${POSTGRES_PORT}:5432" \
  "$POSTGRES_IMAGE" >/dev/null

for _ in $(seq 1 60); do
  if docker exec "$POSTGRES_NAME" pg_isready -U "$PG_USER" >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
docker exec "$POSTGRES_NAME" pg_isready -U "$PG_USER" >/dev/null

for db in rustpbx_it rustpbx_it_campaign rustpbx_registrytest_pg; do
  docker exec "$POSTGRES_NAME" createdb -U "$PG_USER" "$db"
done

echo "PostgreSQL image: $POSTGRES_IMAGE"
docker exec "$POSTGRES_NAME" psql -U "$PG_USER" -tAc 'select version()'

failed=0
run_step() {
  local label="$1"; shift
  echo "--- $label ---"
  if "$@"; then
    echo "PASS: $label"
  else
    echo "FAIL: $label" >&2
    failed=$((failed + 1))
  fi
}

run_step "root lib postgres tests" env \
  RUSTPBX_POSTGRES_TEST_URL="${BASE_URL}/rustpbx_it" \
  RUSTPBX_TEST_POSTGRES_URL="${BASE_URL}/rustpbx_it" \
  cargo test --offline --lib -- postgres --ignored --test-threads=1

run_step "rustpbx-tenant postgres roundtrip" env \
  RUSTPBX_TEST_POSTGRES_URL="${BASE_URL}/rustpbx_it" \
  cargo test --offline -p rustpbx-tenant -- postgres --ignored

run_step "rustpbx-models fix_timestamptz_columns" env \
  RUSTPBX_POSTGRES_TEST_URL="${BASE_URL}/rustpbx_it" \
  cargo test --offline -p rustpbx-models --test fix_timestamptz_columns -- --ignored

run_step "rustpbx-campaign postgres tenant security" env \
  RUSTPBX_TEST_POSTGRES_URL="${BASE_URL}/rustpbx_it_campaign" \
  cargo test --offline -p rustpbx-campaign --test tenant_security -- postgres --ignored

run_step "cluster forward owning peer (postgres backend)" env \
  RUSTPBX_TEST_POSTGRES_URL="${BASE_URL}/rustpbx_registrytest_pg" \
  cargo test --offline --lib \
  proxy::cluster_forward::tests::proxy_stream_forwards_from_owning_peer \
  -- --exact --nocapture

if [ "$failed" -ne 0 ]; then
  echo "FAILED: $failed PostgreSQL step(s) failed" >&2
  exit 1
fi
echo "OK: all PostgreSQL integration suites passed"

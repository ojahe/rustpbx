#!/usr/bin/env bash
# Run the real Vault dev-server secret resolution integration test.
#
# Starts a throwaway `vault server -dev` container (rustpbx-vault-dev on port
# 18200), seeds KV v2 at `secret/rustpbx` through `docker exec vault kv put`,
# then runs the ignored test that exercises `resolve_secret` /
# `resolve_config_secrets` against the real Vault HTTP API:
#
#   config::secrets::tests::real_vault_dev_resolves_secret_through_config
#
# Usage:
#   scripts/run_vault_dev_integration.sh
#   VAULT_IMAGE=docker.1ms.run/hashicorp/vault:1.18 \
#   VAULT_PORT=18200 scripts/run_vault_dev_integration.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VAULT_IMAGE="${VAULT_IMAGE:-hashicorp/vault:1.18}"
VAULT_PORT="${VAULT_PORT:-18200}"
VAULT_NAME="rustpbx-vault-dev"
VAULT_TOKEN_VALUE="${VAULT_DEV_ROOT_TOKEN:-root}"
TRUNK_PASSWORD="rustpbx-vault-trunk-pw"
SESSION_SECRET="rustpbx-vault-session-secret-0123456789abcdef"

cleanup() {
  docker rm -f "$VAULT_NAME" >/dev/null 2>&1 || true
}
trap cleanup EXIT

cleanup
docker run -d --name "$VAULT_NAME" \
  -e "VAULT_DEV_ROOT_TOKEN_ID=${VAULT_TOKEN_VALUE}" \
  -p "${VAULT_PORT}:8200" \
  "$VAULT_IMAGE" \
  vault server -dev -dev-root-token-id="$VAULT_TOKEN_VALUE" -dev-listen-address=0.0.0.0:8200 >/dev/null

for _ in $(seq 1 40); do
  if docker exec -e VAULT_ADDR=http://127.0.0.1:8200 -e "VAULT_TOKEN=${VAULT_TOKEN_VALUE}" \
      "$VAULT_NAME" vault status >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
docker exec -e VAULT_ADDR=http://127.0.0.1:8200 -e "VAULT_TOKEN=${VAULT_TOKEN_VALUE}" \
  "$VAULT_NAME" vault status >/dev/null

echo "Vault image: $VAULT_IMAGE"
docker exec "$VAULT_NAME" vault version

docker exec -e VAULT_ADDR=http://127.0.0.1:8200 -e "VAULT_TOKEN=${VAULT_TOKEN_VALUE}" \
  "$VAULT_NAME" vault kv put secret/rustpbx \
  "trunk_password=${TRUNK_PASSWORD}" \
  "session_secret=${SESSION_SECRET}" >/dev/null
echo "Seeded KV v2 secret/rustpbx (trunk_password, session_secret)"

VAULT_ADDR="http://127.0.0.1:${VAULT_PORT}" \
VAULT_TOKEN="${VAULT_TOKEN_VALUE}" \
  cargo test --offline --lib \
  config::secrets::tests::real_vault_dev_resolves_secret_through_config \
  -- --ignored --exact --nocapture

echo "OK: real Vault dev secret resolution test passed"

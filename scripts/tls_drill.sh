#!/usr/bin/env bash
# TLS / HTTPS / WSS / SIP-over-TLS acceptance drill (self-signed CA + real handshakes).
# Usage: scripts/tls_drill.sh --bin-dir <dir with Linux rustpbx + assets> [--report <path>]
# Runs on the host with Python 3 + Docker CLI + openssl.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "$SCRIPT_DIR/tls_drill.py" "$@"

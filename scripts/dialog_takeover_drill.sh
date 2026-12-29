#!/usr/bin/env bash
# Two-node real SIP dialog takeover drill (failover Stage B/C).
# Usage: scripts/dialog_takeover_drill.sh [--bin <rustpbx>] [--mode kill|term] \
#          [--db postgres://...] [--workdir <dir>]
# Run inside the Linux/Docker test image (endpoints bind 127.0.0.2 / 127.0.0.3).
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "$SCRIPT_DIR/dialog_takeover_drill.py" "$@"

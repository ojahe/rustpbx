#!/usr/bin/env bash
# Bounded SIPp soak gate (real calls over time + RSS/FD/health sampling).
# Usage: scripts/soak_sipp.sh --bin <rustpbx> [--duration-secs 900] [--report <path>]
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "$SCRIPT_DIR/soak_sipp.py" "$@"

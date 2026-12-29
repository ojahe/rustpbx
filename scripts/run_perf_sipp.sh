#!/usr/bin/env bash
# Capture SIPp RFC 7501/7502 call samples (3 rounds by default) and evaluate
# them against regression/scripts/perf_baseline.json.
# Usage: scripts/run_perf_sipp.sh [--bin <rustpbx>] [--sipp <sipp>] \
#          [--rounds 3] [--total 100] [--cps 50] [--baseline <json>]
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "$SCRIPT_DIR/run_perf_sipp.py" "$@"

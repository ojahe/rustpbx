#!/usr/bin/env bash
# Run the SIPp interop matrix (stable cases for rustpbx-testkit).
# Usage: scripts/run_interop_matrix.sh [--bin <rustpbx>] [--sipp <sipp>] \
#          [--testkit <rustpbx-testkit>] [--manifest <path>] [--workdir <dir>]
# Native SIPp is required; on machines without SIPp run this inside the Docker
# test image used by scripts/cluster_multinode_smoke.sh.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "$SCRIPT_DIR/run_interop_matrix.py" "$@"

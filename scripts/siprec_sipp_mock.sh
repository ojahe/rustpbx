#!/usr/bin/env bash
# siprec_sipp_mock.sh — SIPREC SIPp UAS mock check (guide item 10 / G-14).
#
# Starts a SIPp UAS pretending to be a Session Recording Server (accepts the
# RFC 7866 multipart INVITE, answers 200 OK + SDP, receives ACK and BYE) and
# runs the ignored `siprec_session_against_external_sipp_uas` test against it,
# then verifies the captured SIPp message trace for multipart/metadata.
#
# Usage:
#   scripts/siprec_sipp_mock.sh [--sipp-mode auto|native|docker]
#                               [--sipp-image <image>] [--srs-addr host:port]
#
# Env: SIPP_BIN, SIPP_IMAGE, SIPP_MODE, CARGO.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PY="${PYTHON:-}"
if [ -z "$PY" ]; then
  for candidate in python3 python; do
    if command -v "$candidate" >/dev/null 2>&1 \
      && "$candidate" -c 'import sys; sys.exit(0 if sys.version_info[0] == 3 else 1)' >/dev/null 2>&1; then
      PY="$candidate"
      break
    fi
  done
fi
if [ -z "$PY" ]; then
  echo "python3/python not found; set PYTHON=/path/to/python" >&2
  exit 1
fi

exec "$PY" "$ROOT/scripts/siprec_sipp_mock.py" "$@"

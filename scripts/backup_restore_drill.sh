#!/usr/bin/env bash
# PostgreSQL backup / restore drill (pg_dump -Fc -> drop -> pg_restore -> cold boot).
# Usage: scripts/backup_restore_drill.sh --bin-dir <dir with Linux rustpbx> [--report <path>]
# Runs on the host with Python 3 + Docker CLI; starts throwaway PG and rustpbx containers.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "$SCRIPT_DIR/backup_restore_drill.py" "$@"

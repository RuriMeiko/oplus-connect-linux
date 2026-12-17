#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export OPLUS_APP_ROOT="${OPLUS_APP_ROOT:-$HOME/.local/share/oplus-connect}"
export OPLUS_EXEC="${OPLUS_EXEC:-$HOME/.local/bin/oplus-connect}"
if [[ -x "$ROOT/target/release/oplus-connect-ui" ]]; then
  exec "$ROOT/target/release/oplus-connect-ui" "$@"
fi
exec "$ROOT/target/debug/oplus-connect-ui" "$@"

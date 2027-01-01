#!/usr/bin/env bash
# Standalone CLI candidates. Runtime URLs are always derived from the location
# of the authenticated manifest. Never sign a prebuilt binary from the environment.
set -euo pipefail
if [[ "${ACCORDCODE_SKIP_CARGO:-}" == 1 || -n "${ACCORDCODE_RELEASE_BINARY:-}" ]]; then
    echo "Production candidates require a frozen build from committed source." >&2
    exit 2
fi
exec python3 -IB "$(dirname -- "$0")/release.py" build --standalone "${1:-dist}"

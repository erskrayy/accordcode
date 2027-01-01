#!/usr/bin/env bash
# No network, tag changes, signing or publishing.
set -euo pipefail
exec python3 -I -B "$(dirname -- "$0")/release.py" build "${1:-dist}"

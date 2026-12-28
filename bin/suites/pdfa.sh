#!/bin/bash
# bin/suites/pdfa.sh [args]   compare our PDF/A verdicts with veraPDF's, rule by rule; see bin/suites/pdfa.py.
set -euo pipefail
cd "$(dirname "$0")/../.."
exec pdm run python bin/suites/pdfa.py "$@"

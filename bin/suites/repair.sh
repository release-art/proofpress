#!/bin/bash
# bin/suites/repair.sh [args]   repair real PDFs and have veraPDF judge every result; see bin/suites/repair.py.
set -euo pipefail
cd "$(dirname "$0")/../.."
exec pdm run python bin/suites/repair.py "$@"

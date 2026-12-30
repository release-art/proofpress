#!/bin/bash
# bin/suites/inks.sh [args]   compare the ink plates of PDFs before and after repair --pdfx x4; see bin/suites/inks.py.
set -euo pipefail
cd "$(dirname "$0")/../.."
exec pdm run python bin/suites/inks.py "$@"

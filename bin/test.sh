#!/bin/bash
# bin/test.sh   rebuild the Rust core, then run pytest: the tests load the built extension, not rust/.
set -euo pipefail
pdm install --frozen-lockfile
pdm run pytest

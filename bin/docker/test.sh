#!/bin/bash
# bin/docker/test.sh [pytest args]   run the whole suite inside the full image, with its Ghostscript and a real veraPDF.
set -euo pipefail
cd "$(dirname "$0")/../.."
eval "$(bin/docker/version.sh)" # PKG_VERSION
source bin/docker/cache.sh
docker buildx build --target test --load ${CACHE[@]+"${CACHE[@]}"} --build-arg VERSION="$PKG_VERSION" -t releaseart/test:local .
# The fixture rebuilds need no tools and run in CI's test job; in the image they only add time.
current=tests/test_proof_pdf/test_fixtures_current.py
docker run --rm releaseart/test:local "${@:--q}" -p no:cacheprovider \
    --deselect "$current::test_committed_pdfs_match_a_rebuild" --deselect "$current::test_committed_pdfa_files_match_a_rebuild"

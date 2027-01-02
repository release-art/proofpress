# Docker images

| Image | What is in it |
|---|---|
| `releaseart/lualatex` | TeX Live 2025 with LuaLaTeX, on Debian. No Java or Python |
| `releaseart/lualatex-python` | That, Python and Ghostscript: everything `proof-pdf` needs but itself. A `FROM` base |
| `releaseart/full` | That and `proof-pdf`, which is the entrypoint |

```zsh
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD":/work releaseart/full verify job/ --trim-mm 105x148
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD":/work releaseart/lualatex lualatex -interaction=nonstopmode book.tex
```

TeX Live has the `collection-latex`, `luatex`, `latexrecommended` and `fontsrecommended` sets and a few common packages. Add your own in a
derived image with `tlmgr install`.

All three are for `linux/amd64` and `linux/arm64`.

| Tag | What it is |
|---|---|
| `latest` | The most recent build: the weekly one of `main` (Mondays, which also picks up base-image updates) or a release, whichever is newer |
| `1.2.3` | That release |
| `tl2025` | The most recent build with that year's TeX Live |

Each image has its commit in `PROOF_PDF_REVISION` and in the OCI `revision` label. In `full`, `proof-pdf --version` prints it too.

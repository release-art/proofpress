# Configuration and printer profiles

A job's numbers come from its printer's spec. Keep them in a file committed with the job instead of repeating options in CI.

```toml
# proof-pdf.toml
schema = 1

[verify]
trim-mm = "105x148"
bleed-mm = 3
min-text-pt = 6
min-stroke-pt = 0.25
safe-mm = 3
output-condition = "FOGRA51"
allow-spot = ["Dieline"]
proof-profile = "profiles/PSOcoated_v3.icc"     # relative to this file

[verify.exempt]
"manual.pdf" = "internal documentation, never printed"

[profiles.deluxe.verify]                         # chosen with --profile deluxe; overrides [verify]
bleed-mm = 5
```

- **Each table is a command**, and each key one of its options, with dashes or underscores. `repair` and `dieline` read no config file.
- **The command line wins** over the file, and the file over the built-in defaults.
- **Unknown tables and keys are errors**, so a typo cannot silently switch a check off.
- **A profile adds to the `[verify]` above it.** It can also build on another profile, with `extends = "NAME"`.

## Which file is read

| | |
|---|---|
| By default | The nearest `proof-pdf.toml`, or `[tool.proof-pdf]` in `pyproject.toml`, from the working directory up |
| `--config FILE` or `PROOF_PDF_CONFIG` | That file |
| `--profile NAME` or `PROOF_PDF_PROFILE` | That profile in it |
| `--no-config` | None |

`proof-pdf verify --show-profile` prints the settings that result, and exits.

## Ready-made profiles

[`self-publishing.toml`](self-publishing.toml) has settings for IngramSpark and Amazon KDP: what to `verify`, and the `repair` command
that gets a file there.

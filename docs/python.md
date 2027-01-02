# Python library

`pip install proof-pdf` gives the library along with the command. The public modules are those at the top level of `proof_pdf`;
`proof_pdf._internal` may change at any time.

## Verify

```python
import asyncio
import pathlib

from proof_pdf import core, models


async def main() -> None:
    profile = models.Profile(pdfa=True, geometry=models.PageGeometry(trim_w_mm=105, trim_h_mm=148, bleed_mm=3))
    report = await core.verify_file(pathlib.Path("card.pdf"), profile)
    print(report.ok)
    for finding in report.findings:
        print(finding)


asyncio.run(main())
```

- `core.verify_file(path, profile)` returns a `FileReport` with its `Finding`s.
- `core.verify_files(paths, profile, jobs=4)` returns a report for each path, in order.
- `models.Profile` has a field for every setting of `verify`.

Ghostscript runs as a subprocess and the checks in worker threads, so nothing blocks the event loop.

## Use a job's config file

`proof_pdf.load_profile(path=None, *, profile=None)` finds and reads the [config file](configuration.md) as the command does, so the
command and your code share one definition. It returns a `LoadedConfig` with the `Profile`, the `exclude` globs, the `exempt` map, `jobs`,
`timeout` and the tool names. Pass those to `core.expand_targets` and `core.verify_files`.

- A file the command would reject raises `proof_pdf.ConfigError`.
- `core.missing_tools(profile)` names the tools the profile needs that are not on `PATH`, so you can fail early with one message.

## Everything else

| Call | What it does |
|---|---|
| `inventory.inspect_pdf(path)` | What [`inspect`](inspect.md) reports, as dataclasses |
| `extract.extract_pdf(path, out_dir)` | Writes the assets as [`extract`](extract.md) does, and returns what it found |
| `crop.crop_page(path, page, box, out)` | Cuts a rectangle out of a page, as [`crop`](extract.md#crop) does |

`repair` and `dieline` are commands only.

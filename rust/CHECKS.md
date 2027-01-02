# Checks

Generated from `rust/checks.toml` by `rust/build.rs`; `cargo test` fails while this copy is stale (refresh it with `bin/rust/check.sh --fix`).

## How many there are

| Level | Implemented | Not yet | Not checkable (skip) |
|---|---|---|---|
| PDF/X-4 | 146 | 0 | 5 |
| PDF/X-4p | 156 | 0 | 5 |
| PDF/X-5g | 160 | 0 | 25 |
| PDF/X-5pg | 170 | 0 | 25 |
| PDF/X-5n | 160 | 0 | 24 |
| PDF/X-1a:2001 | 82 | 0 | 3 |
| PDF/X-3:2002 | 84 | 0 | 3 |
| PDF/X-1a:2003 | 92 | 0 | 3 |
| PDF/X-3:2003 | 93 | 0 | 3 |
| Print checks | 55 | 0 | 4 |

## Print checks

| Id | What it checks | Severity |
|---|---|---|
| `tac` | Peak total ink stays under the limit (by Ghostscript) | error |
| `overprint` | Overprint is used on purpose | warning |
| `white-overprint` | White is never set to overprint | error |
| `colour-space` | Colour spaces suit the job's colour mode | error |
| `rgb-only` | An RGB job paints only RGB | error |
| `gray-only` | A gray job paints only gray | error |
| `k-only-text` | Text is 100% black only | error |
| `rich-black` | Small text is not in rich black | warning |
| `spot-ink` | Spot inks are on the allowed list | error |
| `spot-definition` | A spot ink has one definition | error |
| `icc-profile` | Embedded ICC profiles are sound and suit the job | error |
| `blend-space` | Transparency declares its blend space | error |
| `image-dpi` | Images meet the resolution floor | error |
| `image-dpi-max` | Images do not exceed the resolution ceiling | warning |
| `image-stretch` | Images are not stretched unevenly | warning |
| `text-size` | Text meets the size floor | error |
| `hairline` | Strokes meet the width floor | error |
| `contrast` | Text contrasts with its background | error |
| `safe-area` | Text stays inside the safe area | error |
| `missing-glyph` | Text shows no missing glyphs | error |
| `font-embedded` | Fonts are embedded | error |
| `font-type3` | Type 3 fonts are reported | warning |
| `geometry` | Pages are the expected trim size | error |
| `bleed` | Pages carry the expected bleed | error |
| `centring` | The trim is centred in the bleed | error |
| `artwork-bleed` | Artwork reaches into the bleed | error |
| `outside-bleed` | Nothing is painted beyond the bleed | error |
| `outside-media` | Nothing is painted wholly off the page | warning |
| `xobject-missing` | Painted XObjects exist | error |
| `bleedbox` | Pages with a trim have a BleedBox (not checked: Replaced by the x4.boxes rows (a BleedBox inside the MediaBox) and the geometry checks' bleed) | error |
| `boxes` | Each page has a MediaBox (not checked: Replaced by page.media-box and the x4.boxes rows) | error |
| `page-size` | Pages share one size | error |
| `page-count` | The page count fits the rule | error |
| `page-rotate` | Pages are not rotated | warning |
| `output-condition` | The output intent names the expected condition | error |
| `pdfa` | PDF/A: no rule of the flavour fails, as veraPDF judges it | error |
| `structure` | The file can be read (not checked: Not a check: whether the file could be read is the report's own structure and verdict) | error |
| `internal` | The engine itself failed on this file (not checked: Raised when a check panics, which is always a bug in proof-pdf: no file is meant to trigger it, so it has no fixtures; unit tests cover it) | error |
| `file.header` | The file starts with a %PDF- header in its first 1024 bytes | error |
| `file.header-offset` | The header is at the very start of the file | warning |
| `file.startxref` | The file ends with startxref and the offset of its cross-reference | error |
| `file.xref` | Every cross-reference section can be read | error |
| `file.trailer` | The trailer names the document catalog | error |
| `file.encrypted` | The file is not encrypted | error |
| `file.eof` | The file ends with %%EOF and nothing after it | warning |
| `file.limit` | The file stays within proof-pdf's safety limits | error |
| `syntax.hex-digits` | Hex strings have an even number of digits | warning |
| `syntax.octal-escape` | Octal escapes in strings stay within one byte | warning |
| `syntax.name-escape` | Escapes in names are two hex digits, never 00 | error |
| `syntax.duplicate-key` | No dictionary gives a key twice | warning |
| `stream.eol` | Stream data is followed by an end of line before endstream | warning |
| `stream.filter` | Every stream names filters ISO 32000 defines | error |
| `content.damaged` | Every content stream can be read to its end | error |
| `content.limit` | Every content stream stays within proof-pdf's safety limits | error |
| `content.operator` | Undefined operators appear only inside BX and EX | error |
| `content.compatibility` | BX and EX pair up | error |
| `page.media-box` | Every page has a MediaBox, its own or inherited | error |
| `object.damaged` | Every object reachable from the trailer can be read | error |
| `object.dangling-reference` | References point at objects that exist | warning |

## Every check, with its clauses

| Id | Title | Clauses | Severity | Applies | Status |
|---|---|---|---|---|---|
| `x4.pdf-reference.conforms` | Valid PDF as the PDF 1.6 Reference defines it | iso-15930-7:6.1.1, iso-15930-7:B, iso-15930-1:A, iso-15930-1:6.2, iso-15930-3:A, iso-15930-3:6.1, iso-15930-4:A, iso-15930-4:6.1, iso-15930-6:A, iso-15930-6:6.1 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.pre-separated.absent` | Pages are not pre-separated plates | iso-15930-7:6.1.2, iso-15930-1:6.2, iso-15930-3:6.1, iso-15930-4:6.1, iso-15930-6:6.1 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.complete.resources-inside` | Every resource a print element needs is in the file | iso-15930-7:6.3, iso-15930-1:6.2, iso-15930-3:6.1, iso-15930-4:6.1, iso-15930-6:6.1 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.complete.single-condition` | All print data is prepared for one printing condition | iso-15930-7:6.3, iso-15930-7:6.4.1, iso-15930-1:6.2, iso-15930-1:6.3.1, iso-15930-3:6.1, iso-15930-3:6.2.1, iso-15930-4:6.1, iso-15930-4:6.2.1, iso-15930-6:6.1, iso-15930-6:6.2.1 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | skip: Intent, not a property of the file: the colour rows are its checkable part |
| `x4.output-intent.channels` | The printing condition has 1, 3 or 4 channels | iso-15930-7:6.4.1, iso-15930-3:6.2.1, iso-15930-6:6.2.1 | error | x4, x4p, x5g, x5pg, x3-2002, x3-2003 | implemented |
| `x4.output-intent.present` | A GTS_PDFX output intent exists | iso-15930-7:6.4.2.1, iso-15930-1:6.3.2, iso-15930-3:6.2.2, iso-15930-4:6.2.2, iso-15930-6:6.2.2 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.output-intent.unique` | Only one output intent is GTS_PDFX | iso-15930-7:6.4.2.1, iso-15930-1:6.3.2, iso-15930-3:6.2.2, iso-15930-4:6.2.2, iso-15930-6:6.2.2 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.output-intent.identifier-present` | The PDF/X intent names its condition identifier | iso-15930-7:6.4.2.1, iso-15930-1:6.3.2, iso-15930-3:6.2.2, iso-15930-4:6.2.2, iso-15930-6:6.2.2 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.output-intent.identifier-text-string` | The condition identifier is a text string | iso-15930-7:6.4.2.1, iso-15930-4:6.2.2, iso-15930-6:6.2.2 | error | x4, x4p, x5g, x5pg, x5n, x1a-2003, x3-2003 | implemented |
| `x4.output-intent.identifier-registered` | The condition identifier names a registered condition | iso-15930-7:6.4.2.1 | warning | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.output-intent.registry-name-color-org` | An ICC-registered condition gives the ICC registry | iso-15930-7:6.4.2.1, iso-15930-4:6.2.2 | error | x4, x4p, x5g, x5pg, x5n, x1a-2003 | implemented |
| `x4.output-intent.identifier-in-registry` | The identifier exists in the named registry | iso-15930-7:6.4.2.1, iso-15930-4:6.2.2, iso-15930-6:6.2.2 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2003, x3-2003 | implemented |
| `x4.output-intent.registry-name-url` | A non-ICC registry name is a URL | iso-15930-7:6.4.2.1, iso-15930-1:6.3.2, iso-15930-3:6.2.2, iso-15930-4:6.2.2, iso-15930-6:6.2.2 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.output-intent.dest-profile-present` | The PDF/X intent embeds its profile | iso-15930-7:6.4.2.1 | error | x4, x5g | implemented |
| `x4.output-intent.no-dest-profile-ref` | The PDF/X intent has no external profile reference | iso-15930-7:6.4.2.1 | error | x4, x5g | implemented |
| `x4.output-intent.profile-class-prtr` | The intent profile is an output-device profile | iso-15930-7:6.4.2.1, iso-15930-3:6.2.2, iso-15930-4:6.2.2, iso-15930-6:6.2.2 | error | x4, x4p, x5g, x5pg, x5n, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.output-intent.profile-version` | The intent profile is ICC version 2 or 4 | iso-15930-7:6.4.2.1 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.output-intent.output-condition` | The PDF/X intent describes its condition for people | iso-15930-7:6.4.2.1, iso-15930-4:6.2.2, iso-15930-6:6.2.2 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2003, x3-2003 | implemented |
| `x4.colour.device-space-matches-intent` | Device colour matches the output intent's family | iso-15930-7:6.4.3.2, iso-15930-7:6.4.2.3, iso-15930-3:6.2, iso-15930-6:6.2 | error | x4, x4p, x5g, x5pg, x3-2002, x3-2003 | implemented |
| `x4.icc.profile-version` | ICCBased profiles are ICC version 2 or 4 | iso-15930-7:6.4.3.3 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.icc.overprint-mode-zero` | Overprinted four-channel ICC colour uses overprint mode 0 | iso-15930-7:6.4.3.3 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.icc.cmyk-not-intent-profile` | Four-channel ICC colour does not reuse the intent profile | iso-15930-7:6.4.3.3 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.spot.colorants-entry` | Every DeviceN spot has a Colorants entry | iso-15930-7:6.4.3.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.spot.consistent-definition` | A spot name has one definition throughout | iso-15930-7:6.4.3.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.spot.colorants-match-devicen` | Colorants entries agree with their DeviceN space | iso-15930-7:6.4.3.4 | warning | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.spot.confusing-names` | Spot names do not imitate process or RGB inks | iso-15930-7:6.4.3.4 | warning | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.spot.process-colorspace` | A DeviceN process space matches the output intent | iso-15930-7:6.4.3.4 | error | x4, x4p, x5g, x5pg | implemented |
| `x4.spot.no-dotgain` | NChannel mixing hints carry no dot gain | iso-15930-7:6.4.3.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.spot.printing-order-consistent` | Printing orders agree across the file | iso-15930-7:6.4.3.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.spot.solidities-consistent` | Each ink has one solidity across the file | iso-15930-7:6.4.3.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.spot.mixing-hints-informed` | Mixing hints omit default values | iso-15930-7:6.4.3.4 | warning | x4, x4p, x5g, x5pg, x5n | skip: Whether a value was chosen with care cannot be read from the file |
| `x4.spot.alternate-space-restricted` | Spot alternate spaces follow the colour rules | iso-15930-7:6.4.3.4, iso-15930-3:6.2.7, iso-15930-6:6.2.7 | error | x4, x4p, x5g, x5pg, x3-2002, x3-2003 | implemented |
| `x4.font.embedded` | Fonts used for text are embedded | iso-15930-7:6.5.1, iso-15930-7:6.24, iso-15930-1:6.4, iso-15930-3:6.3, iso-15930-4:6.3, iso-15930-6:6.3 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.font.glyphs-present` | Embedded fonts have every glyph they show | iso-15930-7:6.5.1, iso-15930-1:6.4, iso-15930-3:6.3, iso-15930-4:6.3, iso-15930-6:6.3 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.font.no-notdef` | Text never shows the .notdef glyph | iso-15930-7:6.5.2 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.font.widths-consistent` | Declared widths match the font program | iso-15930-7:6.5.3 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.font.truetype-nonsymbolic-encoding` | Non-symbolic TrueType uses MacRoman or WinAnsi | iso-15930-7:6.5.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.font.truetype-nonsymbolic-no-differences` | Non-symbolic TrueType has no Differences | iso-15930-7:6.5.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.font.truetype-symbolic-no-encoding` | Symbolic TrueType has no Encoding | iso-15930-7:6.5.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.font.truetype-symbolic-one-cmap` | Symbolic TrueType has exactly one cmap subtable | iso-15930-7:6.5.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.names.utf8` | Font and separation names are UTF-8 | iso-15930-7:6.6 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.names.hex-escaped` | Bytes outside printable ASCII in those names are escaped | iso-15930-7:6.6 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.names.other-recommended` | Other names are UTF-8 and escaped too | iso-15930-7:6.6 | warning | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xobject.no-opi` | XObjects carry no OPI | iso-15930-7:6.7, iso-15930-1:6.5, iso-15930-3:6.15, iso-15930-4:6.4, iso-15930-6:6.4 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.xobject.no-ref` | Form XObjects are not reference XObjects | iso-15930-7:6.7, iso-15930-4:6.4, iso-15930-6:6.4 | error | x4, x4p, x5n, x1a-2003, x3-2003 | implemented |
| `x4.filespec.embedded` | File specifications embed their file | iso-15930-7:6.7 | error | x4, x4p, x5n | implemented |
| `x4.stream.no-external-f` | No stream points at external data | iso-15930-7:6.7, iso-15930-1:6.2, iso-15930-3:6.15, iso-15930-4:6.4, iso-15930-6:6.4 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.filter.no-lzw` | LZW compression is not used | iso-15930-7:6.8, iso-15930-3:6.4, iso-15930-4:6.5, iso-15930-6:6.5 | error | x4, x4p, x5g, x5pg, x5n, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.filter.no-crypt` | The Crypt filter is not used | iso-15930-7:6.8 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.filter.standard-only` | Only standard filters are used | iso-15930-7:6.8 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.image.dct-valid` | JPEG data is valid | iso-15930-7:6.8 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.image.jpx-valid` | JPEG 2000 data is valid | iso-15930-7:6.8, iso-15930-7:6.27 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.image.jbig2-valid` | JBIG2 data is valid | iso-15930-7:6.8 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.trapped.present` | XMP states whether the file is trapped | iso-15930-7:6.9 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.trapped.true-or-false` | The trapped state is True or False | iso-15930-7:6.9 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.trapped.trapnet-implies-true` | TrapNet annotations need the trapped state True | iso-15930-7:6.9 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.trapped.truthful` | The trapped state is true of the whole file | iso-15930-7:6.9 | error | x4, x4p, x5g, x5pg, x5n | skip: Whether a file is really trapped cannot be read from it |
| `x4.trapnet.font-fauxing-empty` | TrapNet font fauxing is absent or empty | iso-15930-7:6.9, iso-15930-1:6.9, iso-15930-3:6.5, iso-15930-4:6.6, iso-15930-6:6.6 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.trapnet.pcm-matches-intent` | TrapNet process colour model matches the intent | iso-15930-7:6.9, iso-15930-3:6.5, iso-15930-6:6.6 | error | x4, x4p, x5g, x5pg, x3-2002, x3-2003 | implemented |
| `x4.xmp.present` | The catalog has document metadata | iso-15930-7:6.10.1 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.conforms` | Document metadata is valid XMP | iso-15930-7:6.10.1 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.namespace-prefixes` | XMP uses the required prefixes for its namespaces | iso-15930-7:6.10.1, iso-15930-7:6.11 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.unfiltered` | Metadata streams are not filtered | iso-15930-7:6.10.1 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.info.xmp-analogue-present` | Info entries with an XMP equivalent are in XMP | iso-15930-7:6.10.2 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.info.xmp-analogue-equal` | Info entries equal their XMP equivalents | iso-15930-7:6.10.2 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.info.unlisted-not-in-predefined-schema` | Other Info entries stay out of predefined schemas | iso-15930-7:6.10.2 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.info.pdfx-version-pdfdoc` | Info GTS_PDFXVersion is PDFDocEncoded | iso-15930-7:6.10.2 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.info.author-single-creator` | With Info Author, dc:creator has one item | iso-15930-7:6.10.2 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.no-bytes-encoding-attrs` | XMP packet headers have no bytes or encoding attribute | iso-15930-7:6.10.3 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.document-id` | XMP has a document ID | iso-15930-7:6.10.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.version-id` | XMP has a version ID | iso-15930-7:6.10.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.rendition-class` | XMP has a rendition class | iso-15930-7:6.10.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.document-id-uuid` | The document ID is a UUID URI | iso-15930-7:6.10.4 | warning | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.create-date` | XMP has a creation date | iso-15930-7:6.10.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.modify-date` | XMP has a modification date | iso-15930-7:6.10.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.metadata-date` | XMP has a metadata date | iso-15930-7:6.10.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.title` | XMP has a title | iso-15930-7:6.10.4 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.xmp.agent-names` | XMP names the creator tool and producer | iso-15930-7:6.10.4 | warning | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.trailer.id` | The trailer has a file ID | iso-15930-7:6.10.4, iso-15930-1:6.13, iso-15930-3:6.6, iso-15930-4:6.7, iso-15930-6:6.7 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.xmp.well-formed` | Every XMP packet is well-formed RDF/XML | iso-15930-7:6.10.6 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.identity.version-present` | XMP declares the PDF/X version | iso-15930-7:6.11, iso-15930-7:A.3 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.identity.version-value` | The PDF/X version value is exact | iso-15930-7:6.11, iso-15930-7:A.3 | error | x4, x4p | implemented |
| `x4.identity.pdfxid-only-version` | The pdfxid namespace holds only the version | iso-15930-7:6.11 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.identity.no-info-conformance` | Info has no GTS_PDFXConformance | iso-15930-7:6.11 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.boxes.trim-or-art` | Each page has a TrimBox or an ArtBox | iso-15930-7:6.12, iso-15930-1:6.14, iso-15930-3:6.7, iso-15930-4:6.8, iso-15930-6:6.8 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.boxes.not-both` | No page has both TrimBox and ArtBox | iso-15930-7:6.12, iso-15930-1:6.14, iso-15930-3:6.7, iso-15930-4:6.8, iso-15930-6:6.8 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.boxes.within-bleed` | The trim or art box lies within the BleedBox | iso-15930-7:6.12, iso-15930-1:6.14, iso-15930-3:6.7, iso-15930-4:6.8, iso-15930-6:6.8 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.boxes.within-crop` | Page boxes lie within the CropBox | iso-15930-7:6.12, iso-15930-4:6.8, iso-15930-6:6.8 | error | x4, x4p, x5g, x5pg, x5n, x1a-2003, x3-2003 | implemented |
| `x4.boxes.within-media` | Page boxes lie within the MediaBox | iso-15930-7:6.12, iso-15930-4:6.8, iso-15930-6:6.8 | error | x4, x4p, x5g, x5pg, x5n, x1a-2003, x3-2003 | implemented |
| `x4.boxes.prefer-trim` | TrimBox is used rather than ArtBox | iso-15930-7:6.12, iso-15930-1:6.14, iso-15930-3:6.7, iso-15930-4:6.8, iso-15930-6:6.8 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.extgstate.no-tr` | Graphics states have no transfer function | iso-15930-7:6.13, iso-15930-1:6.15, iso-15930-3:6.8, iso-15930-4:6.9, iso-15930-6:6.9 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.extgstate.no-htp` | Graphics states have no halftone phase | iso-15930-7:6.13, iso-15930-1:6.15, iso-15930-3:6.8, iso-15930-4:6.9, iso-15930-6:6.9 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.extgstate.tr2-default` | TR2, if present, is Default | iso-15930-7:6.13 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.halftone.transfer-function` | Halftones carry transfer functions only where required | iso-15930-7:6.13, iso-15930-1:6.15, iso-15930-3:6.8, iso-15930-4:6.9, iso-15930-6:6.9 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.halftone.type-1-or-5` | Halftones are type 1 or 5 | iso-15930-7:6.13, iso-15930-1:6.15, iso-15930-3:6.8, iso-15930-4:6.9, iso-15930-6:6.9 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.halftone.no-name` | Halftones have no name | iso-15930-7:6.13, iso-15930-1:6.15, iso-15930-3:6.8, iso-15930-4:6.9, iso-15930-6:6.9 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.xobject.no-postscript` | No PostScript XObjects | iso-15930-7:6.14, iso-15930-1:6.16, iso-15930-3:6.9, iso-15930-4:6.10, iso-15930-6:6.10 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.xobject.no-subtype2-ps` | No form XObject is PostScript underneath | iso-15930-7:6.14, iso-15930-4:6.10, iso-15930-6:6.10 | error | x4, x4p, x5g, x5pg, x5n, x1a-2003, x3-2003 | implemented |
| `x4.encrypt.absent` | The file is not encrypted | iso-15930-7:6.15, iso-15930-1:6.17, iso-15930-3:6.10, iso-15930-4:6.11, iso-15930-6:6.11 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.perms.ur-only` | Permissions hold only usage rights | iso-15930-7:6.15 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.image.no-default-for-printing` | No image alternate is the default for printing | iso-15930-7:6.16, iso-15930-1:6.18, iso-15930-3:6.11, iso-15930-4:6.12, iso-15930-6:6.12 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.image.alternates-same-content` | Image alternates show the same picture | iso-15930-7:6.16, iso-15930-1:6.18, iso-15930-3:6.11, iso-15930-4:6.12, iso-15930-6:6.12 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | skip: Whether two images show the same area of one master image, at another resolution or in another colour space, needs a similarity judgement, not a reading of the file |
| `x4.annot.outside-bleed` | Annotations lie outside the bleed | iso-15930-7:6.17, iso-15930-4:6.13, iso-15930-6:6.13 | error | x4, x4p, x5g, x5pg, x5n, x1a-2003, x3-2003 | implemented |
| `x4.annot.printermark-outside-trim` | Printer's marks lie outside the trim | iso-15930-7:6.17, iso-15930-4:6.13, iso-15930-6:6.13 | error | x4, x4p, x5g, x5pg, x5n, x1a-2003, x3-2003 | implemented |
| `x4.actions.absent` | The file has no actions | iso-15930-7:6.18, iso-15930-7:6.2, iso-15930-1:6.20, iso-15930-3:6.13, iso-15930-4:6.14, iso-15930-6:6.14 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.javascript.absent` | The file has no JavaScript | iso-15930-7:6.18, iso-15930-7:6.2, iso-15930-1:6.20, iso-15930-3:6.13, iso-15930-4:6.14, iso-15930-6:6.14 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.content.known-operators` | Content uses only PDF 1.6 operators | iso-15930-7:6.19, iso-15930-7:B, iso-15930-1:A, iso-15930-1:6.21, iso-15930-3:A, iso-15930-3:6.14, iso-15930-4:A, iso-15930-4:6.15, iso-15930-6:A, iso-15930-6:6.15 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.content.no-bx-ex` | Content avoids BX and EX | iso-15930-7:6.19, iso-15930-1:6.21, iso-15930-3:6.14, iso-15930-4:6.15, iso-15930-6:6.15 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x4.transparency.group-cs-restricted` | Transparency group colour spaces follow the colour rules | iso-15930-7:6.20 | error | x4, x4p, x5g, x5pg | implemented |
| `x4.transparency.blend-modes` | Blend modes are standard | iso-15930-7:6.20 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.viewer-prefs.areas` | Viewer areas and clips are MediaBox or BleedBox | iso-15930-7:6.21 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.names.no-alternate-presentations` | No alternate presentations | iso-15930-7:6.22 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.page.no-pres-steps` | No page has presentation steps | iso-15930-7:6.22 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.intent.known-values` | Rendering intents are standard | iso-15930-7:6.23, iso-15930-7:6.13 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.oc.config-name-present` | Optional-content configurations are named | iso-15930-7:6.24 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.oc.config-name-unique` | Optional-content configuration names are unique | iso-15930-7:6.24 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.oc.order-complete` | An Order lists every optional-content group, or none | iso-15930-7:6.24 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.oc.no-as` | Optional-content configurations have no AS | iso-15930-7:6.24 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.limits.lexical` | Numbers, strings and names stay within PDF 1.6 limits | iso-15930-7:6.25 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.limits.objects` | The indirect-object count stays within PDF 1.6 limits | iso-15930-7:6.25 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.limits.graphics` | Graphics-state nesting, DeviceN and CIDs stay within limits | iso-15930-7:6.25 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.acroform.no-xfa` | Forms have no XFA | iso-15930-7:6.26 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.jpx.baseline` | JPEG 2000 uses the JPX format, baseline features only | iso-15930-7:6.27 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.jpx.channels` | JPEG 2000 has 1, 3 or 4 channels | iso-15930-7:6.27 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.jpx.one-colour-space` | JPEG 2000 declares at most one colour space | iso-15930-7:6.27 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.jpx.no-ciejab` | JPEG 2000 does not use CIEJab | iso-15930-7:6.27 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.jpx.cmyk-as-device` | Profile-less CMYK JPEG 2000 is judged as DeviceCMYK | iso-15930-7:6.27 | error | x4, x4p, x5g, x5pg | implemented |
| `x4.jpx.bit-depth` | JPEG 2000 bit depth is 1, 8 or 16 | iso-15930-7:6.27 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4.jpx.uniform-depth` | JPEG 2000 channels share one bit depth | iso-15930-7:6.27 | error | x4, x4p, x5g, x5pg, x5n | implemented |
| `x4p.output-intent.dest-profile-ref` | The PDF/X intent references its external profile | iso-15930-7:A.2 | error | x4p, x5pg, x5n | implemented |
| `x4p.output-intent.no-dest-profile` | The PDF/X intent embeds no profile | iso-15930-7:A.2 | error | x4p, x5pg, x5n | implemented |
| `x4p.ref.profile-name` | The profile reference names the profile | iso-15930-7:A.2 | error | x4p, x5pg, x5n | implemented |
| `x4p.ref.urls` | The profile reference lists URL file specifications | iso-15930-7:A.2 | error | x4p, x5pg, x5n | implemented |
| `x4p.ref.urls-no-ef-platform` | Those URLs embed nothing and name no platform paths | iso-15930-7:A.2 | error | x4p, x5pg | implemented |
| `x4p.ref.checksum` | The profile reference has a 16-byte checksum | iso-15930-7:A.2 | error | x4p, x5pg, x5n | implemented |
| `x4p.ref.profile-cs` | The profile reference states GRAY, RGB or CMYK | iso-15930-7:A.2 | error | x4p, x5pg | implemented |
| `x4p.ref.icc-version` | The profile reference states the ICC version | iso-15930-7:A.2 | error | x4p, x5pg, x5n | implemented |
| `x4p.ref.no-colorant-table` | The profile reference has no colorant table | iso-15930-7:A.2 | error | x4p, x5pg | implemented |
| `x4p.fileset.checksum-matches` | The external profile matches the checksum | iso-15930-7:A.1, iso-15930-7:A.2 | error | x4p, x5pg, x5n | implemented |
| `x4p.fileset.fields-match` | The external profile matches the reference's fields | iso-15930-7:A.2 | error | x4p, x5pg, x5n | implemented |
| `x4p.fileset.profile-valid` | The external profile meets the output-intent rules | iso-15930-7:A.1 | error | x4p, x5pg | implemented |
| `x5.identification-value` | XMP declares an X-5 level | iso-15930-8:6.2 | error | x5g, x5n, x5pg | implemented |
| `x5.self-contained-is-x4` | A self-contained file claims X-4, not X-5 | iso-15930-8:5 | error | x5g, x5pg | skip: At X-5g it is the same test as x5.g-ref-present, a warning (X5-Q1); at X-5pg the external profile means the file is never self-contained |
| `x5.g-ref-present` | At least one reference XObject exists | iso-15930-8:8.2 | warning | x5g, x5pg | implemented |
| `x5.g-proxy-is-form` | External content is placed through a form proxy | iso-15930-8:8.2 | warning | x5g, x5pg | implemented |
| `x5.g-ref-id-required` | Every reference has a file ID | iso-15930-8:8.2 | error | x5g, x5pg | implemented |
| `x5.g-ref-filespec-external` | A reference's file may be outside the file | iso-15930-8:8.2, iso-15930-7:6.7 | error | x5g, x5pg | implemented |
| `x5.g-proxy-metadata` | A proxy form has metadata | iso-15930-8:8.3 | error | x5g, x5pg | implemented |
| `x5.g-proxy-rendition-of` | A proxy's XMP says which document it renders | iso-15930-8:8.3 | error | x5g, x5pg | implemented |
| `x5.g-target-conformance-level` | Targets are at an allowed PDF/X level | iso-15930-8:8.2 | error | x5g, x5pg | implemented |
| `x5.g-target-conforms` | Targets conform to the level they claim | iso-15930-8:8.2 | error | x5g, x5pg | implemented |
| `x5.g-no-circular-refs` | References never lead back to a visited file | iso-15930-8:8.2 | error | x5g, x5pg | implemented |
| `x5.g-target-xmp-ids` | Targets carry XMP document, version and rendition IDs | iso-15930-8:8.3 | error | x5g, x5pg | implemented |
| `x5.g-document-id-uuid` | A target's document ID is a UUID URI | iso-15930-8:8.3 | warning | x5g, x5pg | implemented |
| `x5.g-target-identity` | Reference IDs match their target | iso-15930-8:8.4 | error | x5g, x5pg | implemented |
| `x5.g-target-version-policy` | A target of another version is accepted only by choice | iso-15930-8:8.4 | error | x5g, x5pg | implemented |
| `x5.g-target-page-exists` | A reference's page exists in its target | iso-15930-8:8.2, iso-32000-1:8.10.4 | error | x5g, x5pg | implemented |
| `x5.g-same-printing-condition` | Container and targets share a printing condition | iso-15930-8:8.5 | error | x5g, x5pg | implemented |
| `x5.g-target-no-ocg` | Targets have no optional content | iso-15930-8:8.7 | error | x5g, x5pg | implemented |
| `x5.g-proxy-bbox-target-page` | A proxy's BBox is in the target page's space | iso-15930-8:8.5 | error | x5g, x5pg | skip: 8.5 says how a reader places the target page in a proxy's BBox; any BBox can be read so, so the file holds nothing to check |
| `x5.n-profile-iso15076` | The n-colorant profile is ICC version 4 | iso-15930-8:7.1 | error | x5n | implemented |
| `x5.n-trapnet-pcm` | TrapNet process colour model is DeviceN | iso-15930-8:7.1 | error | x5n | implemented |
| `x5.n-trapnet-separations` | TrapNet lists every output-intent colorant | iso-15930-8:7.1 | error | x5n | implemented |
| `x5.n-urls-ef-allowed` | A profile URL may embed the profile | iso-15930-8:7.2 | error | x5n | implemented |
| `x5.n-profilecs-xclr` | The profile colour space is an n-colour signature | iso-15930-8:7.2 | error | x5n | implemented |
| `x5.n-3clr-4clr-not-rgb-cmyk` | Three or four colorants do not stand for RGB or CMYK | iso-15930-8:7.2 | warning | x5n | implemented |
| `x5.n-subtractive` | The printing condition is subtractive | iso-15930-8:7.2 | error | x5n | skip: Whether a printing condition is subtractive is not recorded in an ICC profile or the file |
| `x5.n-colorant-table-present` | The profile reference has a colorant table | iso-15930-8:7.2 | error | x5n | implemented |
| `x5.n-colorant-table-count` | The colorant table matches the channel count | iso-15930-8:7.2 | warning | x5n | implemented |
| `x5.n-colorant-table-matches-profile` | The colorant table matches the profile | iso-15930-8:7.2 | error | x5n | implemented |
| `x5.n-devicegray-needs-black` | DeviceGray needs a Black colorant | iso-15930-8:7.3 | error | x5n | implemented |
| `x5.n-devicecmyk-needs-cmyk` | DeviceCMYK needs all four process colorants | iso-15930-8:7.3 | error | x5n | implemented |
| `x5.n-no-devicergb` | DeviceRGB is not used | iso-15930-8:7.3 | error | x5n | implemented |
| `x5.n-devicen-subtype` | DeviceN attributes are not NChannel | iso-15930-8:7.3 | error | x5n | implemented |
| `x5.n-devicen-no-process` | DeviceN attributes have no Process | iso-15930-8:7.3 | error | x5n | implemented |
| `x5.n-transparency-group-cs` | Pages with transparency declare a group colour space | iso-15930-8:7.3 | error | x5n | implemented |
| `x5.reader.writer-level` | A writer produces at least one X-5 level | iso-15930-8:5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.reader-levels` | A reader handles its levels plus X-4 and X-4p | iso-15930-8:5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.documentation` | Products name the levels they support | iso-15930-8:5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.parse-all` | Readers parse all PDF and may ignore print flags | iso-15930-8:5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.file-set-rendering` | File sets render as the PDF Reference says | iso-15930-8:5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.old-features` | Features from before PDF 1.6 may be ignored | iso-15930-8:5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.cmm-capabilities` | Colour management needed for n-colour conditions | iso-15930-8:7.2 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.colorant-names` | Spot names matching the colorant table are those colorants | iso-15930-8:7.3 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.device-mapping` | Device gray and CMYK map onto the named colorants | iso-15930-8:7.3 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.cycle-detection` | Readers detect circular references | iso-15930-8:8.2 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.finding-targets` | How a reader finds targets is open | iso-15930-8:8.4 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.matching-workflow` | Readers treat an ID match as exact or another version | iso-15930-8:8.4 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.use-target-data` | Rendering uses all target data | iso-15930-8:8.5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.target-fonts` | Each file's text uses that file's fonts | iso-15930-8:8.5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.cross-file-blending` | Overprint and transparency across files look like one file | iso-15930-8:8.5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.target-placement` | Target pages are placed by their rotated MediaBox | iso-15930-8:8.5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.profile-conversion` | Assembly converts between differing profiles | iso-15930-8:8.5 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `x5.reader.trapped-scope` | pdf:Trapped says nothing about targets | iso-15930-8:8.6 | error | x5g, x5pg, x5n | skip: A rule on readers, writers or workflows, not a property of a file (ISO 15930-8, register §4) |
| `tac` | Peak total ink stays under the limit |  | error | print | implemented (Ghostscript) |
| `overprint` | Overprint is used on purpose |  | warning | print | implemented |
| `white-overprint` | White is never set to overprint |  | error | print | implemented |
| `colour-space` | Colour spaces suit the job's colour mode |  | error | print | implemented |
| `rgb-only` | An RGB job paints only RGB |  | error | print | implemented |
| `gray-only` | A gray job paints only gray |  | error | print | implemented |
| `k-only-text` | Text is 100% black only |  | error | print | implemented |
| `rich-black` | Small text is not in rich black |  | warning | print | implemented |
| `spot-ink` | Spot inks are on the allowed list |  | error | print | implemented |
| `spot-definition` | A spot ink has one definition |  | error | print | implemented |
| `icc-profile` | Embedded ICC profiles are sound and suit the job |  | error | print | implemented |
| `blend-space` | Transparency declares its blend space |  | error | print | implemented |
| `image-dpi` | Images meet the resolution floor |  | error | print | implemented |
| `image-dpi-max` | Images do not exceed the resolution ceiling |  | warning | print | implemented |
| `image-stretch` | Images are not stretched unevenly |  | warning | print | implemented |
| `text-size` | Text meets the size floor |  | error | print | implemented |
| `hairline` | Strokes meet the width floor |  | error | print | implemented |
| `contrast` | Text contrasts with its background |  | error | print | implemented |
| `safe-area` | Text stays inside the safe area |  | error | print | implemented |
| `missing-glyph` | Text shows no missing glyphs |  | error | print | implemented |
| `font-embedded` | Fonts are embedded |  | error | print | implemented |
| `font-type3` | Type 3 fonts are reported |  | warning | print | implemented |
| `geometry` | Pages are the expected trim size |  | error | print | implemented |
| `bleed` | Pages carry the expected bleed |  | error | print | implemented |
| `centring` | The trim is centred in the bleed |  | error | print | implemented |
| `artwork-bleed` | Artwork reaches into the bleed |  | error | print | implemented |
| `outside-bleed` | Nothing is painted beyond the bleed |  | error | print | implemented |
| `outside-media` | Nothing is painted wholly off the page |  | warning | print | implemented |
| `xobject-missing` | Painted XObjects exist |  | error | print | implemented |
| `bleedbox` | Pages with a trim have a BleedBox |  | error | print | skip: Replaced by the x4.boxes rows (a BleedBox inside the MediaBox) and the geometry checks' bleed |
| `boxes` | Each page has a MediaBox |  | error | print | skip: Replaced by page.media-box and the x4.boxes rows |
| `page-size` | Pages share one size |  | error | print | implemented |
| `page-count` | The page count fits the rule |  | error | print | implemented |
| `page-rotate` | Pages are not rotated |  | warning | print | implemented |
| `output-condition` | The output intent names the expected condition |  | error | print | implemented |
| `pdfa` | PDF/A: no rule of the flavour fails, as veraPDF judges it |  | error | print | implemented |
| `structure` | The file can be read |  | error | print | skip: Not a check: whether the file could be read is the report's own structure and verdict |
| `internal` | The engine itself failed on this file |  | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | skip: Raised when a check panics, which is always a bug in proof-pdf: no file is meant to trigger it, so it has no fixtures; unit tests cover it |
| `file.header` | The file starts with a %PDF- header in its first 1024 bytes | iso-32000-2:7.5.2 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `file.header-offset` | The header is at the very start of the file | iso-32000-2:7.5.2 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `file.startxref` | The file ends with startxref and the offset of its cross-reference | iso-32000-2:7.5.5 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `file.xref` | Every cross-reference section can be read | iso-32000-2:7.5.4, iso-32000-2:7.5.8 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `file.trailer` | The trailer names the document catalog | iso-32000-2:7.5.5 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `file.encrypted` | The file is not encrypted | iso-32000-2:7.6 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `file.eof` | The file ends with %%EOF and nothing after it | iso-32000-2:7.5.5 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `file.limit` | The file stays within proof-pdf's safety limits |  | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `syntax.hex-digits` | Hex strings have an even number of digits | iso-32000-2:7.3.4.3 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `syntax.octal-escape` | Octal escapes in strings stay within one byte | iso-32000-2:7.3.4.2 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `syntax.name-escape` | Escapes in names are two hex digits, never 00 | iso-32000-2:7.3.5 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `syntax.duplicate-key` | No dictionary gives a key twice | iso-32000-2:7.3.7 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `stream.eol` | Stream data is followed by an end of line before endstream | iso-32000-2:7.3.8.1 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `stream.filter` | Every stream names filters ISO 32000 defines | iso-32000-2:7.4.1 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `content.damaged` | Every content stream can be read to its end | iso-32000-2:7.8.2, iso-32000-2:8.9.7 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `content.limit` | Every content stream stays within proof-pdf's safety limits |  | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `content.operator` | Undefined operators appear only inside BX and EX | iso-32000-2:7.8.2 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `content.compatibility` | BX and EX pair up | iso-32000-2:7.8.2 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `page.media-box` | Every page has a MediaBox, its own or inherited | iso-32000-2:7.7.3.3 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `object.damaged` | Every object reachable from the trailer can be read | iso-32000-2:7.3, iso-32000-2:7.3.8.1, iso-32000-2:7.3.10, iso-32000-2:7.5.7 | error | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `object.dangling-reference` | References point at objects that exist | iso-32000-2:7.3.10 | warning | x4, x4p, x5g, x5pg, x5n, x1a-2001, x3-2002, x1a-2003, x3-2003, print | implemented |
| `x13.structure.xref-table` | Cross-reference tables only: no cross-reference or object streams | iso-15930-1:6.2, iso-15930-3:6.1, iso-15930-4:6.1, iso-15930-6:6.1 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.output-intent.icc-name-needs-registry` | An ICC registry identifier comes with the ICC RegistryName | iso-15930-1:6.3.2, iso-15930-3:6.2.2 | error | x1a-2001, x3-2002 | implemented |
| `x13.output-intent.dest-profile-by-registry` | A condition the ICC registry does not name embeds its output profile | iso-15930-4:6.2.2, iso-15930-6:6.2.2 | error | x1a-2003, x3-2003 | implemented |
| `x13.output-intent.dest-profile-by-icc-name` | An identifier that is not an ICC registry name comes with an output profile | iso-15930-1:6.3.2, iso-15930-3:6.2.2 | error | x1a-2001, x3-2002 | implemented |
| `x3.output-intent.dest-profile-for-colour` | Colour outside the condition's process model comes with an output profile | iso-15930-3:6.2.2, iso-15930-6:6.2.2 | error | x3-2002, x3-2003 | implemented |
| `x1a.output-intent.profile-atob1` | The output profile has a colorimetric device-to-PCS table | iso-15930-1:6.3.2 | error | x1a-2001 | implemented |
| `x1a.output-intent.cmyk` | The printing condition is CMYK | iso-15930-1:6.3.1, iso-15930-1:6.3.3, iso-15930-1:6.9, iso-15930-4:6.2.1, iso-15930-4:6.2.3 | error | x1a-2001, x1a-2003 | implemented |
| `x1a.output-intent.output-condition-unregistered` | A condition outside the ICC registry is described for people | iso-15930-1:6.3.2 | warning | x1a-2001 | implemented |
| `x3.output-intent.info` | The PDF/X intent carries a description in /Info | iso-15930-3:6.2.2 | warning | x3-2002 | implemented |
| `x13.output-intent.profile-version` | The output profile is ICC version 2 | iso-15930-1:2, iso-15930-1:6.3.2, iso-15930-3:2, iso-15930-3:6.2.2, iso-15930-4:2, iso-15930-4:6.2.2, iso-15930-6:2, iso-15930-6:6.2.2 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x3.icc.profile-version` | ICCBased profiles are ICC version 2 | iso-15930-3:2, iso-15930-3:6.2.1, iso-15930-6:2, iso-15930-6:6.2.1 | error | x3-2002, x3-2003 | implemented |
| `x1a.colour.print-spaces` | Print elements use only CMYK, gray and separation colour | iso-15930-1:6.3.1, iso-15930-1:6.3.4, iso-15930-4:6.2.1, iso-15930-4:6.2.4 | error | x1a-2001, x1a-2003 | implemented |
| `x1a.colour.no-default-space` | No page holds a default colour space that remaps nothing | iso-15930-1:6.3.1, iso-15930-4:6.2.1 | warning | x1a-2001, x1a-2003 | implemented |
| `x1a.spot.alternate-cmyk-or-gray` | Spot colour alternates are DeviceCMYK or DeviceGray | iso-15930-1:6.3.3, iso-15930-4:6.2.3 | error | x1a-2001, x1a-2003 | implemented |
| `x13.font.embedding-permitted` | Embedded fonts permit embedding | iso-15930-1:6.4, iso-15930-3:6.3, iso-15930-4:6.3, iso-15930-6:6.3 | warning | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.filespec.absent` | No file specifications | iso-15930-3:6.15, iso-15930-4:6.4, iso-15930-6:6.4 | error | x3-2002, x1a-2003, x3-2003 | implemented |
| `x1a.filespec.embedded-file` | No embedded files | iso-15930-1:6.2, iso-15930-1:6.5 | warning | x1a-2001 | implemented |
| `x1a.filter.listed-2001` | Only the filters PDF/X-1a:2001 lists, each on the kind of data it allows | iso-15930-1:6.8 | error | x1a-2001 | implemented |
| `x13.filter.no-jbig2` | JBIG2 compression is not used | iso-15930-3:6.4, iso-15930-4:6.5, iso-15930-6:6.5 | error | x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.filter.listed` | Only filters the level's PDF Reference defines | iso-15930-3:6.4, iso-15930-4:6.5, iso-15930-6:6.5 | error | x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.image.bit-depth` | Image samples have 1, 2, 4 or 8 bits | iso-15930-1:6.2, iso-15930-3:6.1, iso-15930-4:6.1, iso-15930-6:6.1 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.oc.hides-print` | Optional content cannot hide print content | iso-15930-1:5, iso-15930-1:6.2, iso-15930-3:5, iso-15930-3:6.1, iso-15930-4:5, iso-15930-4:6.1, iso-15930-6:5, iso-15930-6:6.1 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.oc.present` | Optional content is present, always on | iso-15930-1:5, iso-15930-1:6.2, iso-15930-3:5, iso-15930-3:6.1, iso-15930-4:5, iso-15930-4:6.1, iso-15930-6:5, iso-15930-6:6.1 | warning | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.trapped.present` | Info has /Trapped | iso-15930-1:6.9, iso-15930-3:6.5, iso-15930-4:6.6, iso-15930-6:6.6 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.trapped.true-or-false` | Info /Trapped is True or False | iso-15930-1:6.9, iso-15930-3:6.5, iso-15930-4:6.6, iso-15930-6:6.6 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.trapped.trapnet-implies-true` | A TrapNet annotation needs Info /Trapped True | iso-15930-1:6.9, iso-15930-3:6.5, iso-15930-4:6.6, iso-15930-6:6.6 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x1a.trapnet.pcm-cmyk` | TrapNet /PCM is DeviceCMYK | iso-15930-1:6.9, iso-15930-4:6.6 | error | x1a-2001, x1a-2003 | implemented |
| `x13.identity.version-present` | Info has a /GTS_PDFXVersion string | iso-15930-1:6.13, iso-15930-3:6.6, iso-15930-4:6.7, iso-15930-6:6.7 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.identity.version-value` | Info /GTS_PDFXVersion names the level | iso-15930-1:6.13, iso-15930-3:6.6, iso-15930-4:6.7, iso-15930-6:6.7 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x1a.identity.conformance` | Info /GTS_PDFXConformance names PDF/X-1a:2001 | iso-15930-1:6.13, iso-15930-1:A | error | x1a-2001 | implemented |
| `x13.info.creation-date` | Info /CreationDate is a non-empty date | iso-15930-1:6.13, iso-15930-3:6.6, iso-15930-4:6.7, iso-15930-6:6.7 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.info.mod-date` | Info /ModDate is a non-empty date | iso-15930-1:6.13, iso-15930-3:6.6, iso-15930-4:6.7, iso-15930-6:6.7 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.info.title` | Info /Title is not empty | iso-15930-1:6.13, iso-15930-3:6.6, iso-15930-4:6.7, iso-15930-6:6.7 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.info.agent-names` | Info names its creator and producer | iso-15930-1:6.13, iso-15930-3:6.6, iso-15930-4:6.7, iso-15930-6:6.7 | warning | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.xmp.mod-date-agrees` | XMP's modification date agrees with Info /ModDate | iso-15930-4:6.7, iso-15930-6:6.7 | warning | x1a-2003, x3-2003 | implemented |
| `x13.boxes.trim-within-crop` | TrimBox or ArtBox lies inside the CropBox | iso-15930-1:6.14, iso-15930-3:6.7 | error | x1a-2001, x3-2002 | implemented |
| `x13.extgstate.no-tr2` | No ExtGState has /TR2 | iso-15930-1:6.15, iso-15930-3:6.8, iso-15930-4:6.9, iso-15930-6:6.9 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.annot.outside-bleed-trapnet-only` | Every annotation but TrapNet lies outside the bleed | iso-15930-1:6.19, iso-15930-3:6.12 | error | x1a-2001, x3-2002 | implemented |
| `x13.transparency.smask` | No soft masks | iso-15930-1:5, iso-15930-1:6.2, iso-15930-3:5, iso-15930-3:6.1, iso-15930-3:D.2, iso-15930-4:6.16, iso-15930-6:6.16 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.transparency.extgstate-values` | ExtGState blend mode and opacity are opaque values | iso-15930-1:5, iso-15930-1:6.2, iso-15930-3:5, iso-15930-3:6.1, iso-15930-3:D.2, iso-15930-4:6.16, iso-15930-6:6.16 | error | x1a-2001, x3-2002, x1a-2003, x3-2003 | implemented |
| `x13.transparency.no-group` | No form XObject is a transparency group | iso-15930-4:6.16, iso-15930-6:6.16 | error | x1a-2003, x3-2003 | implemented |
| `x13.viewer-prefs.areas` | Viewer-preference areas are MediaBox or BleedBox when a page has a BleedBox | iso-15930-4:6.17, iso-15930-6:6.17 | error | x1a-2003, x3-2003 | implemented |
| `x3.output-intent.registry-name-color-org-2003` | An ICC-registered condition names the ICC registry, with or without the final slash | iso-15930-6:6.2.2 | error | x3-2003 | implemented |

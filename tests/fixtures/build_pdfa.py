"""Build the PDFs the PDF/A tests run against, deterministically: tests/fixtures/pdfa/NAME.pdf.

    pdm run python tests/fixtures/build_pdfa.py            # rewrite tests/fixtures/pdfa/*.pdf
    bin/suites/pdfa.sh --record                            # then ask veraPDF which rules each one fails

Each file is one page with a few related things wrong, written out by hand, since most of what PDF/A asks of a file's
bytes is what a PDF library would put right. ``expected.json`` holds the rules veraPDF fails each file for, at every
flavour; the Rust tests hold ours to it, and the test image holds it to the veraPDF it carries.
"""

import pathlib
import random
import sys
import zlib
from collections.abc import Mapping

OUT = pathlib.Path(__file__).parent / "pdfa"

RDF = (
    '<?xpacket begin="\ufeff" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta xmlns:x="adobe:ns:meta/">'
    '<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">{}</rdf:RDF></x:xmpmeta><?xpacket end="w"?>'
)
PDFAID = (
    '<rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/">'
    "<pdfaid:part>2</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance></rdf:Description>"
)
ID = "/ID [<00112233445566778899AABBCCDDEEFF> <00112233445566778899AABBCCDDEEFF>]"


def stream(data: bytes | str, entries: str = "", *, length: int | None = None) -> bytes:
    data = data.encode("latin-1") if isinstance(data, str) else data
    size = len(data) if length is None else length
    return f"<< {entries} /Length {size} >>\nstream\n".encode("latin-1") + data + b"\nendstream"


def lzw(data: bytes, *more: int) -> bytes:
    """Up to 250 bytes in LZW, each as a 9-bit code between a clear code and `more` codes and the end of the data."""
    codes = "".join(f"{code:09b}" for code in [256, *data, *more, 257])
    return int(codes.ljust(-(-len(codes) // 8) * 8, "0"), 2).to_bytes(-(-len(codes) // 8))


def pdf(
    objects: Mapping[int, bytes | str],
    *,
    head: bytes = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n",
    trailer: str = ID,
    tail: str = "%%EOF\n",
    eol: str = "\r\n",
) -> bytes:
    """The file of `objects`, 1 being the catalog, with a classic cross-reference table."""
    out = bytearray(head)
    junk = head.index(b"%PDF")
    offsets = {}
    for num, body in sorted(objects.items()):
        offsets[num] = len(out) - junk
        out += f"{num} 0 obj\n".encode() + (body.encode("latin-1") if isinstance(body, str) else body) + b"\nendobj\n"
    size, start = max(objects) + 1, len(out) - junk
    rows = [f"{offsets[n]:010} 00000 n" if n in offsets else "0000000000 65535 f" for n in range(size)]
    out += ("xref\n" + f"0 {size}\n" + "".join(row + eol for row in rows)).encode()
    out += f"trailer\n<< /Size {size} /Root 1 0 R {trailer} >>\nstartxref\n{start}\n{tail}".encode("latin-1")
    return bytes(out)


def page(
    content: bytes | str = "",
    resources: str = "",
    more: Mapping[int, bytes | str] | None = None,
    *,
    catalog: str = "",
    entries: str = "",
    xmp: str = PDFAID,
) -> dict[int, bytes | str]:
    """The objects of a one-page file: 1 catalog, 2 page tree, 3 page, 4 contents, 5 metadata, and `more` from 6."""
    return {
        1: f"<< /Type /Catalog /Pages 2 0 R /Metadata 5 0 R {catalog} >>",
        2: "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        3: f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << {resources} >> {entries} >>",
        4: stream(content),
        5: stream(RDF.format(xmp).encode(), "/Type /Metadata /Subtype /XML"),
        **(more or {}),
    }


def icc(space: str, kind: str = "mntr", version: tuple[int, int] = (2, 0x40)) -> bytes:
    """The header of an ICC profile, which is all that is looked at, and an empty tag table."""
    head = (132).to_bytes(4) + b"none" + bytes([*version, 0, 0]) + f"{kind}{space:4}".encode() + b"XYZ " + bytes(12)
    return head + b"acsp" + bytes(128 - len(head) - 4 + 4)


def profile(space: str, components: int, **kind) -> bytes:
    return stream(icc(space, **kind), f"/N {components}")


def intent(profile: int, more: str = "", subtype: str = "GTS_PDFA1") -> str:
    return f"<< /Type /OutputIntent /S /{subtype} /OutputConditionIdentifier (x) /DestOutputProfile {profile} 0 R {more} >>"


def function(inputs: int, outputs: int, kind: str = "2") -> str:
    """A tint transform to `outputs` components."""
    if inputs == 1 and kind == "2":
        return f"<< /FunctionType 2 /Domain [0 1] /N 1 /C0 [{'0 ' * outputs}] /C1 [{'1 ' * outputs}] >>"
    raise ValueError(kind)


def calculator(inputs: int, code: str, outputs: int) -> bytes:
    return stream(code, f"/FunctionType 4 /Domain [{'0 1 ' * inputs}] /Range [{'0 1 ' * outputs}]")


def _files() -> dict[str, bytes]:
    """Bytes, objects and cross-references."""
    out = {
        "good": pdf(page()),
        "header": pdf(page(), head=b"junk\n%PDF-1.9\n%abcd\n", tail="%%EOF\nmore after the end\n"),
        "header-short": pdf(page(), head=b"%PDF-1.4\n% \n", tail="%%EOF"),
        "header-2.0": pdf(page(), head=b"%PDF-2.0\n%\xe2\xe3\xcf\xd3\n", tail="%%EOF\r\n"),
        "no-id": pdf(page(), trailer=""),
        "empty-id": pdf(page(), trailer="/ID [<> <>]"),
        "xref-eol": pdf(page(), eol=" \n"),
    }
    # Two sections, the first of a linearised file, with IDs that differ.
    first = pdf({**page(), 6: "<< /Linearized 1 /L 0 /H [0 0] /O 3 /E 0 /N 1 /T 0 >>"})
    prev = first.rindex(b"xref\n", 0, first.rindex(b"startxref"))
    other = ID.replace("0011", "FFFF")
    out["updated"] = first + (
        f"xref\n0 0\ntrailer\n<< /Size 7 /Root 1 0 R {other} /Prev {prev} >>\nstartxref\n{len(first)}\n%%EOF\n".encode()
    )
    # The same objects, listed by a cross-reference stream and partly kept in an object stream.
    objects = page()
    held = {n: objects.pop(n) for n in (2, 3)}
    listing, bodies = "", ""
    for num, body in held.items():
        listing += f"{num} {len(bodies)} "
        bodies += str(body) + " "
    objects[6] = stream(listing + bodies, f"/Type /ObjStm /N 2 /First {len(listing)}")
    data = pdf(objects)
    data = data[: data.rindex(b"xref\n", 0, data.rindex(b"startxref"))]
    rows = {0: (0, 0, 0), 2: (2, 6, 0), 3: (2, 6, 1), 7: (1, len(data), 0)}
    rows |= {n: (1, data.index(f"\n{n} 0 obj".encode()) + 1, 0) for n in objects}
    table = b"".join(bytes([kind]) + at.to_bytes(4) + bytes([index]) for _, (kind, at, index) in sorted(rows.items()))
    out["xref-stream"] = (
        data
        + b"7 0 obj\n"
        + stream(table, f"/Type /XRef /Size 8 /W [1 4 1] /Root 1 0 R {ID}")
        + f"\nendobj\nstartxref\n{len(data)}\n%%EOF\n".encode()
    )
    # What each kind of object may hold.
    out["objects"] = pdf(
        page(
            catalog="/A [6 0 R 7 0 R 8 0 R]",
            more={
                6: "[<ABC> <4G> <4g41> 2147483648 -2147483649 99999999999999999999 40000.5 -40000.0 0.00000001 "
                f"4{'0' * 40}.0 null true (a\\)b) <</K/#C3#28>> /{'n' * 128} /a#20b]",
                7: f"[({'s' * 32768}) ({'s' * 65536}) [{'0 ' * 8192}]]",
                8: "<< " + " ".join(f"/K{n} 0" for n in range(4096)) + " >>",
            },
        )
    )
    spaced = pdf(
        page("0 g", more={6: "7", 7: "<< /A 1 >>", 8: "[1]", 9: "null"}, catalog="/A [6 0 R 7 0 R 8 0 R 9 0 R]")
    )
    out["object-spacing"] = spaced
    for name, old, new in (
        ("header", b"6 0 obj\n7\n", b"6 0 obj 7\n"),
        ("endobj", b"/A 1 >>\nendobj\n", b"/A 1 >> endobj\n"),
        ("generation", b"8 0 obj\n", b"8  0 obj"),
        ("null", b"null\nendobj\n9", b"null\nendobj 9"),
    ):
        out[f"object-spacing-{name}"] = spaced.replace(old, new) if old in spaced else spaced
    # Streams: keywords, lengths and the keys that point outside the file.
    data = pdf(
        page(
            catalog="/A [6 0 R 7 0 R 8 0 R 9 0 R 10 0 R]",
            more={
                6: stream("abc", "/F (other) /FFilter /FlateDecode /FDecodeParms << >>"),
                7: stream("abc", length=2),
                8: stream("abc", length=900),
                9: stream("abcXX", length=5),
                10: stream(""),
            },
        )
    )
    out["streams"] = data.replace(b"abcXX\nendstream", b"abcXXendstream ").replace(
        b"/Length 2 >>\nstream\n", b"/Length 2 >>\nstream "
    )
    out["filters"] = pdf(
        page(
            "BI /W 1 /H 1 /BPC 8 /CS /G /F [/LZW /AHx] ID x EI q Q BI /W 1 /H 1 /IM true /F /Foo ID x EI q Q "
            "BI /W 1 /H 1 /IM true /Filter /ASCIIHexDecode ID 00> EI",
            catalog="/A [6 0 R 7 0 R 8 0 R 9 0 R]",
            more={
                6: stream("\x80\x0b`P", "/Filter /LZWDecode"),
                7: stream("00>", "/Filter [/ASCIIHexDecode /Crypt] /DecodeParms [null << /Name /Identity >>]"),
                8: stream("x", "/Filter [/Crypt /JBIG2Decode] /DecodeParms [<< /Name /StdCF >>]"),
                9: stream("x", "/Filter /Nonsense"),
            },
        )
    )
    return out


def _catalog() -> dict[str, bytes]:
    """The catalog, the page dictionary, layers and output intents."""
    layers = (
        "/OCProperties << /OCGs [7 0 R 8 0 R 9 0 R] /D << /Order [7 0 R [8 0 R]] /AS [<< /Event /View >>] >> "
        "/Configs [<< /Name (a) /Order [7 0 R 8 0 R 9 0 R] >> << /Name (a) >> << /Name () >>] >>"
    )
    groups = {n: f"<< /Type /OCG /Name ({name}) >>" for n, name in ((7, "one"), (8, "two"), (9, "three"))}
    two = {6: profile("RGB", 3), 7: profile("CMYK", 4)}
    out = {
        "catalog": pdf(
            page(
                catalog="/Requirements [<< /S /EnableJavaScripts >>] /NeedsRendering true /Version /1.7 /Lang (en_GB) "
                "/AA << /WC << /S /Named /N /NextPage >> >> /Names << /AlternatePresentations << >> >> "
                "/Perms << /DocMDP << >> /Foo << >> >> /MarkInfo << /Marked false >>",
                entries="/PresSteps << /Type /NavNode >> /AA << /O << /S /Named /N /Foo >> >>",
            )
        ),
        "catalog-2.0": pdf(page(catalog="/Version /2.0 /Perms << /UR3 << >> >> /Lang () /MarkInfo << /Marked true >>")),
        "no-metadata": pdf({**page(), 1: "<< /Type /Catalog /Pages 2 0 R >>"}),
        "metadata-filter": pdf(
            {
                **page(),
                5: stream(
                    zlib.compress(RDF.format(PDFAID).encode()), "/Type /Metadata /Subtype /XML /Filter /FlateDecode"
                ),
            }
        ),
        "metadata-filters": pdf(
            {
                **page(entries="/Metadata 5 0 R"),
                5: stream(
                    RDF.format(PDFAID).encode().hex() + ">", "/Type /Metadata /Subtype /XML /Filter [/ASCIIHexDecode]"
                ),
            }
        ),
        "layers": pdf(page(catalog=layers, more=groups)),
        "layers-good": pdf(
            page(catalog="/OCProperties << /OCGs [7 0 R] /D << /Name (d) /Order [7 0 R] >> >>", more={7: groups[7]})
        ),
        "info": pdf(page(more={6: "<< /ModDate (D:20250101000000Z) >>"}), trailer=ID + " /Info 6 0 R"),
        "info-kept": pdf(
            page(catalog="/PieceInfo << /X << >> >>", more={6: "<< /ModDate (D:20250101000000Z) >>"}),
            trailer=ID + " /Info 6 0 R",
        ),
        "intents-two": pdf(
            page("1 0 0 rg 0 0 9 9 re f", catalog=f"/OutputIntents [{intent(6)} {intent(7)}]", more=two)
        ),
        "intents-ref": pdf(
            page(catalog=f"/OutputIntents [{intent(6, '/DestOutputProfileRef << >>', 'GTS_PDFX')}]", more=two)
        ),
        "intents-bad": pdf(
            page(
                catalog=f"/OutputIntents [{intent(6)}]",
                more={6: profile("Lab", 3, kind="scnr", version=(5, 0x90))},
            )
        ),
        "intents-v4": pdf(
            page(catalog=f"/OutputIntents [{intent(6)}]", more={6: profile("GRAY", 1, kind="prtr", version=(4, 0x40))})
        ),
        "intents-short": pdf(page(catalog=f"/OutputIntents [{intent(6)} 5]", more={6: stream("abc", "/N 3")})),
        "intents-page": pdf(
            page("0 0 1 rg 0 0 9 9 re f 0 1 1 0 k 0 0 9 9 re f", entries=f"/OutputIntents [{intent(7)}]", more=two)
        ),
    }
    return out


DEVICES = "1 0 0 rg 0 1 0 RG 0 0 9 9 re B 0 1 0 0 k 1 0 0 0 K 0 0 9 9 re B* 0.5 g 0.2 G 0 0 9 9 re b"


def _colour() -> dict[str, bytes]:
    """Colour spaces, by operators, images, shadings and patterns."""
    rgb, cmyk, grey = profile("RGB", 3), profile("CMYK", 4), profile("GRAY", 1)
    intents = {
        "none": {},
        "rgb": {"catalog": f"/OutputIntents [{intent(6)}]", "more": {6: rgb}},
        "cmyk": {"catalog": f"/OutputIntents [{intent(6)}]", "more": {6: cmyk}},
        "gray": {"catalog": f"/OutputIntents [{intent(6)}]", "more": {6: grey}},
    }
    out = {f"device-{name}": pdf(page(DEVICES, **parts)) for name, parts in intents.items()}
    defaults = (
        "/ColorSpace << /DefaultRGB [/ICCBased 6 0 R] /DefaultCMYK [/ICCBased 7 0 R] /DefaultGray [/ICCBased 8 0 R] >>"
    )
    profiles = {6: rgb, 7: cmyk, 8: grey}
    out["device-defaults"] = pdf(page(DEVICES, defaults, profiles))
    # Each space set by name, used to fill, stroke, shade and paint an image.
    spaces = {
        "Lab": "[/Lab << /WhitePoint [1 1 1] >>]",
        "CalGray": "[/CalGray << /WhitePoint [1 1 1] >>]",
        "CalRGB": "[/CalRGB << /WhitePoint [1 1 1] >>]",
        "Icc": "[/ICCBased 6 0 R]",
        "Bad": "[/ICCBased 9 0 R]",
        "Mixed": "[/ICCBased 10 0 R]",
        "Idx": "[/Indexed /DeviceRGB 1 <000000FFFFFF>]",
        "Idx2": "[/Indexed [/Separation /Two /DeviceCMYK 11 0 R] 1 <00FF>]",
        "Sep": "[/Separation /Spot /DeviceCMYK 11 0 R]",
        "Sep2": "[/Separation /Spot /DeviceRGB 12 0 R]",
        "Sep3": "[/Separation /Spot /DeviceCMYK 13 0 R]",
        "All": "[/Separation /All /DeviceCMYK 11 0 R]",
        "None": "[/Separation /None /DeviceCMYK 11 0 R]",
        "DevN": "[/DeviceN [/A /B] /DeviceCMYK 14 0 R]",
        "DevN2": "[/DeviceN [/A /B /None] /DeviceCMYK 15 0 R << /Colorants << /A [/Separation /A /DeviceCMYK 11 0 R] >> >>]",
        "DevN3": "[/DeviceN [/A /Cyan] /DeviceCMYK 14 0 R << /Subtype /NChannel /Process << /ColorSpace /DeviceCMYK "
        "/Components [/Cyan /Magenta /Yellow /Black] >> /Colorants << /A [/Separation /A /DeviceCMYK 11 0 R] >> >>]",
        "Many": f"[/DeviceN [{' '.join(f'/C{n}' for n in range(33))}] /DeviceCMYK 16 0 R]",
        "Nine": f"[/DeviceN [{' '.join(f'/C{n}' for n in range(9))}] /DeviceCMYK 17 0 R]",
        "Pat": "/Pattern",
        "PatRGB": "[/Pattern /DeviceRGB]",
        "Short": "[/DeviceN]",
        "Odd": "[/Nonsense 1]",
        "Ref": "18 0 R",
        "Alone": "[/DeviceGray]",
    }
    more: dict[int, bytes | str] = {
        6: rgb,
        9: profile("CMYK", 3, kind="link"),
        10: stream(icc("RGB"), "/N 4 /Alternate /DeviceCMYK"),
        11: function(1, 4),
        12: function(1, 3),
        13: "<< /FunctionType 2 /Domain [0 1] /N 1 /C0 [0 0 0 0] /C1 [0 0 0 1] >>",
        14: calculator(2, "{ 0 0 }", 4),
        15: calculator(3, "{ pop 0 0 }", 4),
        16: calculator(33, "{ " + "pop " * 29 + "}", 4),
        17: calculator(9, "{ pop pop pop pop pop }", 4),
        18: "/DeviceCMYK",
    }
    named = "/ColorSpace << " + " ".join(f"/{name} {value}" for name, value in spaces.items()) + " >>"
    used = " ".join(f"/{name} cs /{name} CS 0 0 9 9 re B" for name in spaces)
    out["spaces"] = pdf(page(used, named, more))
    out["spaces-unused"] = pdf(page("0 0 9 9 re n", named, more))
    # A CMYK profile painted with overprint, and the same profile as the output intent's.
    state = "/ExtGState << /On << /Type /ExtGState /OP true /op true /OPM 1 >> /Off << /op false >> /Half << /OP true /OPM 1 >> >>"
    for name, content in (
        ("fill", "/On gs /C cs 0 0 0 1 sc 0 0 9 9 re f"),
        ("stroke", "/Half gs /C CS 0 0 0 1 SC 0 0 9 9 re S"),
        ("off", "/On gs /Off gs /C cs 0 0 0 1 scn 0 0 9 9 re f"),
        ("both", "q /On gs /C cs /C CS 0 0 9 9 re B Q 0 0 9 9 re f"),
    ):
        out[f"overprint-{name}"] = pdf(
            page(
                content,
                f"/ColorSpace << /C [/ICCBased 6 0 R] >> {state}",
                {6: cmyk},
                catalog=f"/OutputIntents [{intent(6)}]",
            )
        )
    shade = "/ShadingType 2 /Coords [0 0 1 1] /Function 11 0 R"
    out["patterns"] = pdf(
        page(
            "/Pattern cs /T scn 0 0 9 9 re f /Pattern CS /S SCN 0 0 9 9 re S /U cs 1 0 0 /V scn 0 0 9 9 re f "
            "/D sh /E sh /F sh /Missing sh /Pattern cs /Missing scn 0 0 9 9 re f",
            "/Pattern << /T 6 0 R /S 7 0 R /V 8 0 R >> /ColorSpace << /U [/Pattern /DeviceRGB] >> "
            f"/Shading << /D << /ColorSpace /DeviceCMYK {shade} >> /E << /ColorSpace [/Indexed /DeviceRGB 1 <000000FFFFFF>] {shade} >> "
            "/F << /ShadingType 1 /ColorSpace /DeviceRGB /Function [12 0 R 13 0 R 14 0 R] >> >>",
            {
                6: stream(
                    "1 0 0 rg 0 0 1 1 re f 29 0 0 k BadOp",
                    "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Resources << >>",
                ),
                7: f"<< /PatternType 2 /Shading << /ColorSpace /DeviceGray {shade} >> /ExtGState << /TR /Identity /CA 0.5 >> >>",
                8: stream(
                    "0 0 1 1 re f",
                    "/Type /Pattern /PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Resources << >>",
                ),
                11: "<< /FunctionType 3 /Domain [0 1] /Functions [12 0 R 13 0 R] /Bounds [0.5] /Encode [0 1 0 1] >>",
                12: function(1, 1),
                13: stream("\x00\xff", "/FunctionType 0 /Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 8"),
                14: calculator(1, "{ dup 0.5 gt { pop 1 } { pop 0 foo } ifelse }", 1),
            },
        )
    )
    return out


def _graphics() -> dict[str, bytes]:
    """Content streams, graphics states, images, forms and transparency."""
    out = {
        "operators": pdf(
            page(
                "q " * 30 + "Q " * 30 + "BX foo EX bar /Perceptual ri /Odd ri 2 w [1] 0 d 0 0 m 1 1 l h W n "
                "/Tag /Props DP /Tag << /MCID 0 >> BDC EMC (a) baz 99999999999 w /" + "n" * 130 + " gs"
            )
        ),
        "inherited": pdf(
            {
                **page("/F gs /X Do /G gs /C cs /M Do"),
                2: "<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /ExtGState << /F << >> >> /XObject << /X 6 0 R >> >> >>",
                3: "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents [4 0 R 4 0 R] >>",
                6: stream("/F gs /X Do 0 g", "/Type /XObject /Subtype /Form /BBox [0 0 9 9]"),
            }
        ),
        "boxes": pdf(page(entries="/CropBox [0 0 2 2] /TrimBox [0 0 15000 9] /BleedBox [0 0 9] /ArtBox [0 0 1 1 1]")),
        "names": pdf(
            page("/H#C3#23 cs 1 0 0 rg 9 9 9 9 re f", "/ColorSpace << /H#C3#23 [/CalRGB << /WhitePoint [1 1 1] >>] >>")
        ),
        "bad-content": pdf(page("0 0 m (never closed")),
    }
    halftone = "/HT << /Type /Halftone"
    states = {
        "TR": "/TR /Identity",
        "TR2": "/TR2 /Default",
        "TR3": "/TR2 /Identity",
        "HTO": "/HTP [0 0] /HTO [0 0]",
        "H1": f"{halftone} /HalftoneType 1 /HalftoneName (x) /TransferFunction /Identity >>",
        "H5": f"{halftone} /HalftoneType 5 /Default << /HalftoneType 1 >> /Cyan << /HalftoneType 1 /TransferFunction /Identity >> "
        "/Spot << /HalftoneType 1 >> /Green << /HalftoneType 6 /TransferFunction /Identity >> >>",
        "H6": f"{halftone} /HalftoneType 6 >>",
        "HS": "/HT 6 0 R",
        "HD": "/HT /Default",
        "RI": "/RI /Odd",
        "BM": "/BM /Multiply",
        "BA": "/BM [/Odd /Multiply]",
        "BC": "/BM /Compatible",
        "BO": "/BM /Odd",
        "SM": "/SMask << /S /Luminosity /G 7 0 R >>",
        "SN": "/SMask /None",
        "CA": "/CA 0.5",
        "ca": "/ca 0.5",
        "One": "/ca 1.0 /CA 1",
        "Font": "/Font [8 0 R 12]",
    }
    group = "/Group << /S /Transparency /CS /DeviceRGB >>"
    form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << >>"
    more: dict[int, bytes | str] = {
        6: stream("\x00", "/Type /Halftone /HalftoneType 6 /Width 1 /Height 1"),
        7: stream("1 0 0 rg 0 0 9 9 re f", f"{form} {group}"),
        8: "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    }
    listed = (
        "/ExtGState << " + " ".join(f"/{name} << /Type /ExtGState {value} >>" for name, value in states.items()) + " >>"
    )
    out["states"] = pdf(page(" ".join(f"/{name} gs" for name in states), listed, more))
    for name in ("BM", "SM", "CA", "ca", "BA"):
        painted = page(f"/{name} gs 0 0 9 9 re f", listed, more)
        out[f"transparent-{name.lower()}{'-stroke' if name == 'CA' else ''}"] = pdf(painted)
        out[f"transparent-{name.lower()}{'-stroke' if name == 'CA' else ''}-group"] = pdf(
            {**painted, 3: str(painted[3]).replace("/Contents", f"{group} /Contents")}
        )
    image = "/Type /XObject /Subtype /Image /Width 1 /Height 1"
    images = {
        "Plain": f"{image} /BitsPerComponent 8 /ColorSpace /DeviceGray /Interpolate true /Intent /Odd",
        "Alt": f"{image} /BitsPerComponent 3 /ColorSpace /DeviceRGB /Alternates [] /OPI << >>",
        "Deep": f"{image} /BitsPerComponent 16 /ColorSpace /DeviceCMYK",
        "Mask": f"{image} /ImageMask true /BitsPerComponent 8",
        "Mask1": f"{image} /ImageMask true",
        "Masked": f"{image} /BitsPerComponent 8 /ColorSpace /DeviceGray /Mask 21 0 R",
        "Soft": f"{image} /BitsPerComponent 8 /ColorSpace /DeviceGray /SMask 20 0 R",
        "Keyed": f"{image} /BitsPerComponent 8 /ColorSpace /DeviceGray /Mask [0 0]",
        "Group": f"{form} {group}",
        "Knock": f"{form} /Group << /S /Transparency >>",
        "Post": "/Type /XObject /Subtype /PS",
        "FormPS": f"{form} /Subtype2 /PS",
        "FormOPI": f"{form} /OPI << >> /PS 6 0 R /Ref << >>",
        "Odd": "/Type /XObject /Subtype /Odd",
        "Deeper": f"{form.replace('<< >>', '<< /XObject << /Soft 26 0 R /Deeper 34 0 R >> >>')}",
    }
    bodies = {20 + n: stream("\x00" * 8, entries) for n, entries in enumerate(images.values())}
    bodies[34] = stream("/Soft Do /Deeper Do", images["Deeper"])
    numbered = "/XObject << " + " ".join(f"/{name} {20 + n} 0 R" for n, name in enumerate(images)) + " >>"
    out["xobjects"] = pdf(page(" ".join(f"/{name} Do" for name in images), numbered, {6: more[6], **bodies}))
    for name in ("Soft", "Group", "Knock", "Deeper"):
        out[f"transparent-{name.lower()}"] = pdf(page(f"/{name} Do", numbered, {6: more[6], **bodies}))
    out["inline-images"] = pdf(
        page(
            "BI /W 1 /H 1 /BPC 8 /CS /RGB /I true ID abc EI q Q BI /W 1 /H 1 /BPC 8 /CS /Named /Intent /Odd ID a EI q Q "
            "BI /Width 1 /Height 1 /IM true /L 7 ID a EI q EI q Q BI /W 1 /H 1 /BPC 8 /CS [/I /RGB 1 <000000FFFFFF>] ID a EI",
            "/ColorSpace << /Named /DeviceCMYK >>",
        )
    )
    return out


def box(kind: bytes, content: bytes) -> bytes:
    return (8 + len(content)).to_bytes(4) + kind + content


def jp2(depth: int, components: int, *colours: bytes, bpcc: bool = False) -> bytes:
    """JPEG 2000 data as far as its headers go."""
    head = box(b"ihdr", (1).to_bytes(4) + (1).to_bytes(4) + components.to_bytes(2) + bytes([depth, 7, 0, 0]))
    head += box(b"bpcc", bytes([7] * components)) if bpcc else b""
    head += b"".join(box(b"colr", colour) for colour in colours)
    return (
        box(b"jP  ", b"\r\n\x87\n") + box(b"ftyp", b"jp2 \0\0\0\0jp2 ") + box(b"jp2h", head) + box(b"jp2c", b"\xff\x4f")
    )


def _jpx() -> dict[str, bytes]:
    enumerated = {
        name: bytes([1, 0, 0]) + n.to_bytes(4) for name, n in (("srgb", 16), ("grey", 17), ("cmyk", 12), ("ciecam", 19))
    }
    files = {
        "rgb": jp2(7, 3, enumerated["srgb"]),
        "grey": jp2(7, 1, enumerated["grey"]),
        "cmyk": jp2(7, 4, enumerated["cmyk"]),
        "icc": jp2(7, 3, bytes([2, 0, 0]) + icc("RGB")),
        "lab": jp2(7, 3, bytes([1, 0, 0]) + (14).to_bytes(4)),
        "icc-odd": jp2(7, 2, bytes([2, 0, 0]) + icc("2CLR")),
        "icc-grey": jp2(7, 1, bytes([2, 0, 0]) + icc("GRAY")),
        "icc-cmyk": jp2(7, 4, bytes([2, 0, 0]) + icc("CMYK")),
        "icc-unknown": jp2(7, 3, bytes([2, 0, 0]) + icc("XYZ")),
        "unknown": jp2(7, 3, bytes([1, 0, 0]) + (99).to_bytes(4)),
        "two": jp2(7, 2, enumerated["srgb"], enumerated["ciecam"]),
        "best": jp2(7, 3, bytes([1, 0, 1]) + (16).to_bytes(4), bytes([4, 0, 0]) + b"xxxx"),
        "vendor": jp2(7, 3, bytes([4, 0, 0]) + b"xxxx"),
        "ciecam": jp2(38, 3, enumerated["ciecam"], bpcc=True),
        "none": jp2(7, 3),
        "short": jp2(7, 3, bytes([1, 0])),
        "icc-short": jp2(7, 3, bytes([2, 0, 0]) + b"short"),
        "icc-clr1": jp2(7, 3, bytes([2, 0, 0]) + icc("1CLR")),
        "icc-odd-name": jp2(7, 3, bytes([2, 0, 0]) + icc("Odd!")),
        "extra": jp2(7, 3, enumerated["srgb"]).replace(b"jp2h", b"skip", 1)
        + box(b"jp2h", box(b"res ", b"") + box(b"colr", enumerated["grey"])),
        "junk": b"not JPEG 2000",
    }
    image = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /Filter /JPXDecode"
    coded = image.replace("/JPXDecode", "[/ASCIIHexDecode /JPXDecode] /ColorSpace /DeviceRGB")
    behind = {6: stream(files["rgb"].hex() + ">", coded)}
    out = {"jpx-behind-hex": pdf(page("/A Do", "/XObject << /A 6 0 R >>", behind))}
    for name, data in files.items():
        out[f"jpx-{name}"] = pdf(
            page(
                "/A Do /B Do",
                "/XObject << /A 6 0 R /B 7 0 R >>",
                {6: stream(data, image), 7: stream(data, f"{image} /ColorSpace /DeviceRGB /SMaskInData 1")},
            )
        )
    return out


def _more_files() -> dict[str, bytes]:
    """File specifications, text strings and a linearised file."""
    spec = "/Type /Filespec /EF << /F 7 0 R >>"
    out = {
        "file-specifications": pdf(
            page(
                catalog="/Names << /EmbeddedFiles << /Kids [6 0 R 11 0 R 5] >> >> /AF [10 0 R 8 0 R]",
                more={
                    6: "<< /Names [(a) 8 0 R (b) << /F (b) >> (c) 5 (d) 9 0 R] >>",
                    11: "<< /Kids [] >>",
                    7: stream("not a PDF", "/Type /EmbeddedFile /Subtype /text#2Fplain"),
                    8: f"<< {spec} /F (a) /UF (a) /Desc (d) /AFRelationship /Data >>",
                    9: f"<< {spec} /F (d) >>",
                    10: f"<< {spec} /F /name /UF (x) /AFRelationship /Unspecified >>",
                },
            )
        ),
        "requirement": pdf(page(catalog="/Requirements << /S /EnableJavaScripts >>")),
        "requirement-odd": pdf(page(catalog="/Requirements [<< >> 5]")),
        "text-strings": pdf(
            page(
                "/Span << /ActualText <FEFFE000> >> BDC EMC",
                catalog="/Lang (en_GB) /OCProperties << /OCGs [7 0 R 8 0 R 9 0 R 10 0 R] /D << /Name <FEFF00E900> /Order [[7 0 R]] >> "
                "/Configs [<< /Name <EFBBBFC3A9> /Order 5 >> << /Name <E9> /Order [7 0 R 8 0 R 9 0 R 10 0 R] >> << /Name /x >>] >>",
                more={
                    7: "<< /Type /OCG /Name <FEFF00E9> >>",
                    8: "<< /Type /OCG /Name <EFBBBFC3A9> >>",
                    9: "<< /Type /OCG /Name <018F7F> >>",
                    10: "<< /Type /OCG >>",
                },
            )
        ),
        "decode-parameters": pdf(
            page(
                catalog="/A [6 0 R 8 0 R 9 0 R]",
                more={
                    6: stream("x", "/Filter [/Crypt /Crypt] /DecodeParms [7 0 R << /Name /StdCF >>]"),
                    7: "<< /Name /StdCF >>",
                    8: stream("x", "/Filter /Crypt /FFilter [/A /B]"),
                    9: stream("x", "/Filter 5 /FFilter 5"),
                },
            )
        ),
    }
    # A linearised file: the first section is the newest, and the length it states is the file's own.
    # In the last, the other section has no ID, and an object that is listed at the start of the file.
    for name, other in (("same", ID), ("different", ID.replace("0011", "FFFF")), ("bare", ""), ("hole", ID)):
        head = "<< /Linearized 1 /L LLLLLL /H [0 0] /O 3 /E 0 /N 1 /T 0 >>"
        objects = page()
        body = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
        at = {6: len(body)}
        body += f"6 0 obj\n{head}\nendobj\n".encode()
        start = len(body)
        body += b"xref\n6 1\n" + f"{at[6]:010} 00000 n\r\n".encode()
        body += f"trailer\n<< /Size 7 /Root 1 0 R {other} /Prev PPPPPP >>\nstartxref\n0\n%%EOF\n".encode()
        for num, value in objects.items():
            at[num] = len(body)
            body += f"{num} 0 obj\n".encode() + (value.encode() if isinstance(value, str) else value) + b"\nendobj\n"
        previous = len(body)
        body += b"xref\n0 6\n0000000000 65535 f\r\n"
        body += b"".join(f"{at[num]:010} 00000 n\r\n".encode() for num in range(1, 6))
        if name == "hole":
            body += b"7 1\n0000000000 00000 n\r\n"
        body += f"trailer\n<< /Size 8 {'' if name == 'hole' else ID} >>\nstartxref\n{start}\n%%EOF\n".encode()
        text = bytes(body).replace(b"PPPPPP", f"{previous:06}".encode())
        out[f"linearised-{name}"] = text.replace(b"LLLLLL", f"{len(text):06}".encode())
    return out


def _more_colour() -> dict[str, bytes]:
    """What stands behind other spaces: defaults, blending spaces, and tints that must agree."""
    rgb, cmyk, grey = profile("RGB", 3), profile("CMYK", 4), profile("GRAY", 1)
    out = {}
    defaults = {
        "odd": "/DefaultRGB [/CalRGB << /WhitePoint [1 1 1] >>] /DefaultCMYK [/DeviceN [/A /B /C /D] /DeviceCMYK 9 0 R] /DefaultGray /DeviceGray",
        "unreadable": "/DefaultRGB [/ICCBased 5 0 R] /DefaultCMYK 5 /DefaultGray [/Separation /X /DeviceGray 10 0 R] /A 5 /C /DefaultGray",
        "cal": "/A /CalRGB /B [/CalCMYK 5] /C [5] /D [] /DefaultGray [/CalGray << /WhitePoint [1 1 1] >>]",
    }
    more = {6: rgb, 7: cmyk, 8: grey, 9: calculator(4, "{ }", 4), 10: function(1, 1)}
    for name, value in defaults.items():
        used = f"{DEVICES} /A cs /B CS /C cs /D cs 0 0 9 9 re B"
        out[f"defaults-{name}"] = pdf(page(used, f"/ColorSpace << {value} >>", more))
    # Transparency groups by the blending space they name, holding device colours and CMYK profiles.
    for name, space in {
        "rgb": "/DeviceRGB",
        "cmyk": "/DeviceCMYK",
        "gray": "/DeviceGray",
        "icc": "[/ICCBased 7 0 R]",
        "icc-rgb": "[/ICCBased 6 0 R]",
        "icc-gray": "[/ICCBased 8 0 R]",
        "calrgb": "[/CalRGB << /WhitePoint [1 1 1] >>]",
        "calgray": "[/CalGray << /WhitePoint [1 1 1] >>]",
        "lab": "[/Lab << /WhitePoint [1 1 1] >>]",
        "separation": "[/Separation /X /DeviceGray 10 0 R]",
        "devicen": "[/DeviceN [/X /Y] /DeviceCMYK 11 0 R]",
        "indexed": "[/Indexed /DeviceGray 0 <00>]",
    }.items():
        group = f"/Group << /S /Transparency /CS {space} >>"
        form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << /ColorSpace << /C [/ICCBased 7 0 R] >> /XObject << /Y 13 0 R >> >>"
        content = f"{DEVICES} /C cs /C CS 0 0 9 9 re B"
        inner = {**more, 11: calculator(2, "{ 0 0 }", 4), 12: stream(f"{content} /Y Do", f"{form} {group}")}
        inner[13] = stream(content, f"{form} /Group << /S /Transparency /CS /DeviceRGB /I true >>")
        resources = "/ColorSpace << /C [/ICCBased 7 0 R] >> /XObject << /X 12 0 R >>"
        out[f"group-{name}"] = pdf(page(f"/X Do {content}", resources, inner, entries=group))
    # Separations of one name whose alternates or tints are the same, or not, in ways that take looking at.
    pairs = {
        "names": ("/DeviceCMYK 11 0 R", "/DeviceCMYK 12 0 R"),
        "arrays": ("[/ICCBased 7 0 R] 13 0 R", "[/ICCBased 14 0 R] 13 0 R"),
        "same-stream": ("[/ICCBased 7 0 R] 13 0 R", "[/ICCBased 7 0 R] 15 0 R"),
        "lab": ("[/Lab << /WhitePoint [1 1 1] >>] 16 0 R", "[/Lab << /WhitePoint [1 1 0.9] >>] 16 0 R"),
        "indexed": ("[/Indexed /DeviceGray 0 (a)] 10 0 R", "[/Indexed /DeviceGray 0 (b)] 10 0 R"),
        "types": ("/DeviceGray 10 0 R", "[/CalGray << /WhitePoint [1 1 1] >>] 10 0 R"),
        "missing": ("/DeviceGray", "/DeviceGray 10 0 R"),
        "stitched": ("/DeviceGray 17 0 R", "/DeviceGray 18 0 R"),
        "stream-and-not": ("/DeviceGray 10 0 R", "/DeviceGray 19 0 R"),
        "keys": (
            "/DeviceGray << /FunctionType 2 /N 1 /Domain [0 1] >>",
            "/DeviceGray << /FunctionType 2 /N 1 /Domain [0 1] /C0 [0] >>",
        ),
        "scalars": (
            "/DeviceGray << /FunctionType 2 /N 1.0 /X true >>",
            "/DeviceGray << /FunctionType 2 /N 1 /X false >>",
        ),
    }
    more = {
        **more,
        11: function(1, 4),
        12: function(1, 4).replace("/N 1", "/N 1.0"),
        13: calculator(1, "{ 0 0 0 }", 4),
        14: cmyk,
        15: calculator(1, "{ 0 0 1 }", 4),
        16: function(1, 3),
        17: "<< /FunctionType 3 /Domain [0 1] /Functions [10 0 R 10 0 R] /Bounds [0.5] /Encode [0 1 0 1] >>",
        18: "<< /FunctionType 3 /Domain [0 1] /Functions [10 0 R 12 0 R] /Bounds [0.5] /Encode [0 1 0 1] >>",
        19: stream("{ }", "/FunctionType 2 /Domain [0 1] /N 1 /C0 [0] /C1 [1]"),
    }
    for name, (one, two) in pairs.items():
        resources = f"/ColorSpace << /A [/Separation /Spot {one}] /B [/Separation /Spot {two}] >>"
        out[f"tints-{name}"] = pdf(page("/A cs 0 0 9 9 re f /B cs 0 0 9 9 re f", resources, more))
    for name, space in {
        "separation": "[/Separation /X /Nonsense 10 0 R]",
        "indexed": "[/Indexed /Nonsense 0 <00>]",
        "devicen": "[/DeviceN [/X /Y] [] 20 0 R]",
    }.items():
        resources = f"/ColorSpace << /A {space} >>"
        out[f"unreadable-{name}"] = pdf(
            page("/A cs 0 0 9 9 re f", resources, {**more, 20: calculator(2, "{ pop }", 1)})
        )
    return out


def _more_graphics() -> dict[str, bytes]:
    """Type 3 glyphs, image variants and shapes that content streams can take."""
    glyph = "/Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /FirstChar 97 /LastChar 99 /Widths [1 1 1]"
    encoding = "/Encoding << /Type /Encoding /Differences [97 /one /two /three] >>"
    more: dict[int, bytes | str] = {
        6: f"<< {glyph} {encoding} /CharProcs << /one 7 0 R /two 8 0 R /three 9 0 R >> /Resources << /ExtGState << /H 10 0 R >> >> >>",
        7: stream("1 0 0 0 1 1 d1 0 0 1 1 re f"),
        8: stream("1 0 d0 1 0 0 rg 0 0 1 1 re f"),
        9: stream("1 0 d0 /H gs 0 0 1 1 re f /M gs", "/Resources << /ExtGState << /H 10 0 R >> >>"),
        10: "<< /Type /ExtGState /ca 0.5 >>",
        11: f"<< {glyph} {encoding} >>",
        12: f"<< {glyph} {encoding} /CharProcs << /one 7 0 R /two 8 0 R /three 9 0 R /four << >> >> >>",
    }
    fonts = "/Font << /T 6 0 R /U 11 0 R /V 12 0 R >> /ExtGState << /M << /ca 1 >> >>"
    out = {
        f"type3-{name}": pdf(page(content, fonts, more))
        for name, content in {
            "plain": "BT /T 9 Tf (a) Tj ET",
            "coloured": "BT /T 9 Tf 0 g [(b) 5 (a)] TJ ET",
            "transparent": "BT /T 9 Tf (c) ' ET",
            "invisible": 'BT /T 9 Tf 3 Tr (abc) Tj 9 Tr (a) Tj 1 1 (b) " ET',
            "bare": "BT /U 9 Tf (a) Tj /V 9 Tf (abc) Tj /W 9 Tf (a) Tj ET",
        }.items()
    }
    image = "/Type /XObject /Subtype /Image /Width 1 /Height 1"
    images = {
        "Alternates": f"{image} /BitsPerComponent 8 /ColorSpace [/DeviceGray] /Alternates [<< /Image 40 0 R >>]",
        "Matte": f"{image} /BitsPerComponent 8 /ColorSpace /Named /SMask 41 0 R",
        "Bare": f"{image} /BitsPerComponent 8",
        "Local": f"{image} /BitsPerComponent 8 /ColorSpace [/ICCBased 42 0 R]",
    }
    bodies: dict[int, bytes | str] = {20 + n: stream("\x00" * 8, entries) for n, entries in enumerate(images.values())}
    bodies |= {
        40: stream("\x00\x00\x00", f"{image} /BitsPerComponent 8 /ColorSpace /DeviceRGB /Interpolate true"),
        41: stream("\x00", f"{image} /BitsPerComponent 8 /ColorSpace /DeviceGray /Matte [0]"),
        42: profile("GRAY", 1),
    }
    numbered = "/XObject << " + " ".join(f"/{name} {20 + n} 0 R" for n, name in enumerate(images)) + " >>"
    out["images"] = pdf(
        page(
            " ".join(f"/{name} Do" for name in images),
            f"{numbered} /ColorSpace << /Named [/DeviceN [/X] /DeviceGray 43 0 R] >>",
            {**bodies, 43: function(1, 1)},
        )
    )
    out["inline-spaces"] = pdf(
        page(
            "BI /W 1 /H 1 /BPC 8 /CS /CMYK ID abcd EI q Q BI /W 1 /H 1 /BPC 8 /CS [/Indexed /CMYK 0 <00000000>] ID a EI q Q "
            "BI /W 1 /H 1 /BPC 8 /CS /Missing ID a EI q Q BI /W 1 /H 1 /BPC 8 ID a EI q Q BI /W 1 /H 1 /BPC 8 /CS 5 /F [/AHx] /DP [null] ID 00> EI "
            "q Q BI /W 1 /H 1 /BPC 8 /CS /G /Intent /Perceptual ID aEI b EI Q",
        )
    )
    transfer = function(1, 1)
    out["transfer-functions"] = pdf(
        page(
            "/A gs /B gs /C gs /D gs",
            f"/ExtGState << /A << /TR 7 0 R >> /B << /TR2 [{transfer} {transfer} 7 0 R /Identity] >> /C << /BG 7 0 R /UCR2 /Default >> "
            f"/D << /HT << /HalftoneType 5 /HalftoneName /x /Default << /HalftoneType 1 /TransferFunction 7 0 R >> /Black << /HalftoneType 1 /TransferFunction {transfer} >> >> >> >>",
            {7: calculator(1, "{ }", 1)},
        )
    )
    form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9]"
    tiling = "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1"
    out["nested-resources"] = pdf(
        page(
            "/A Do /B Do /Pattern cs /P scn 0 0 9 9 re f /Q scn 0 0 9 9 re f /R SCN S 0 0 9 9 re S",
            "/XObject << /A 6 0 R /B 7 0 R >> /Pattern << /P 8 0 R /Q 9 0 R >> /ExtGState << /G << /BM /Screen >> >> /Properties << /MC << /Metadata 5 0 R >> >>",
            {
                6: stream("/G gs /X Do /MC gs /OC /MC BDC EMC", f"{form}"),
                7: stream("/G gs /P gs", f"{form} /Resources << /XObject << /X 6 0 R >> >> /Group << /S /Other >>"),
                8: stream("/G gs 0 0 1 1 re f", f"{tiling}"),
                9: stream("/G gs 0 0 1 1 re f", f"{tiling} /Resources << /ExtGState << /G << /ca 0.5 >> >> >>"),
            },
        )
    )
    return out


def _corners() -> dict[str, bytes]:
    """Values of the wrong type, entries that are missing, and spaces and patterns in unusual places."""
    rgb, cmyk, grey = profile("RGB", 3), profile("CMYK", 4), profile("GRAY", 1)
    more: dict[int, bytes | str] = {6: rgb, 7: cmyk, 8: grey, 9: calculator(4, "{ }", 4), 10: function(1, 1)}
    out = {
        "tail-none": pdf(page(), tail=""),
        "tail-byte": pdf(page(), tail="%%EOF\n" + "x" * 200),
        "tail-cr": pdf(page(), tail="%%EOF\r"),
        "id-odd": pdf(page(), trailer="/ID 5"),
        "id-mixed": pdf(page(), trailer="/ID [5 <00>]"),
        "xref-cr": pdf(page()).replace(b"xref\n0 6\n", b"xref\r0 6\n"),
        "tiny-real": pdf(page(catalog=f"/X [0.{'0' * 38}1 -0.{'0' * 38}1 0.{'0' * 36}2]")),
        # Bytes after the end of LZW data: a line end, and enough to be read as more of it.
        "lzw": pdf(page() | {4: stream(lzw(b"0 g 0 0 9 9 re f ") + b"\r\n", "/Filter /LZWDecode")}),
        "lzw-more": pdf(page() | {4: stream(lzw(b"0 g 0 0 9 9 re f ") + b"some more", "/Filter /LZWDecode")}),
        "lzw-past": pdf(page() | {4: stream(lzw(b"0 g 0 0 9 9 re f foo ") + b"\xff\xff", "/Filter /LZWDecode")}),
        "lzw-past-more": pdf(page() | {4: stream(lzw(b"0 g 0 0 9 9 re f foo ") + b"\xff" * 9, "/Filter /LZWDecode")}),
        "lzw-broken": pdf(page() | {4: stream(lzw(b"0 g 0 0 9 9 re f foo ", 500, 65), "/Filter /LZWDecode")}),
        "lzw-beyond": pdf(page() | {4: stream(lzw(b"0 g 0 0 9 9 re f foo ", 500), "/Filter /LZWDecode")}),
        # Empty streams whose only end of line is the one after `stream`.
        "empty-stream": pdf(page() | {4: b"<< /Length 0 >>\nstream\nendstream"}),
        "empty-stream-cr": pdf(page() | {4: b"<< /Length 0 >>\nstream\rendstream"}),
        "empty-stream-crlf": pdf(page() | {4: b"<< /Length 0 >>\nstream\r\nendstream"}),
        "halftone-shared": pdf(
            page(
                "/G gs",
                "/ExtGState << /G << /HT << /HalftoneType 5 /Default 6 0 R /Red 6 0 R /Green 7 0 R /Blue 8 0 R /Cyan 6 0 R "
                "/Magenta 7 0 R /Yellow 8 0 R /Spot 9 0 R /Black 9 0 R >> >> >>",
                {
                    6: "<< /HalftoneType 1 >>",
                    7: "<< /HalftoneType 1 >>",
                    8: "<< /HalftoneType 1 /TransferFunction /Identity >>",
                    9: "<< /HalftoneType 1 /TransferFunction /Identity >>",
                },
            )
        ),
        "xref-space": pdf(page()).replace(b"xref\n0 6\n", b"xref \n0 6\n"),
        "xref-crlf": pdf(page()).replace(b"xref\n0 6\n", b"xref\r\n0 6\n"),
        "lang-properties": pdf(page("/P << /Lang (en) >> BDC EMC /P << /Lang (en_GB) >> DP")),
        "wrong-types": pdf(
            page(
                "/X 5 BDC EMC BDC EMC /X /Gone BDC EMC /T BMC EMC",
                catalog="/MarkInfo << /Marked 5 >> /Lang 5 /StructTreeRoot 5 /Requirements 5 /NeedsRendering 5",
                entries="/Group << /S /Transparency >>",
            )
        ),
        "structure-root": pdf(page(catalog="/StructTreeRoot << /Type /StructTreeRoot >>")),
        "intents-gone": pdf(
            page(
                catalog=f"/OutputIntents [<< /Type /OutputIntent /S /GTS_PDFA1 >> {intent(6)} {intent(6)}]",
                more={6: rgb},
            )
        ),
        "decode-parameters-shared": pdf(
            page(
                catalog="/A [6 0 R 7 0 R 8 0 R]",
                more={
                    6: stream("x", "/Filter [/Crypt /Crypt] /DecodeParms 9 0 R"),
                    7: stream("x", "/Filter [/Crypt /Crypt] /DecodeParms 10 0 R"),
                    8: stream("x", "/Filter /ASCIIHexDecode /DecodeParms << /X 1 >>"),
                    9: "[<< /Name /StdCF >>]",
                    10: "<< /Name /StdCF >>",
                },
            )
        ),
    }
    for name, signature in {"clr": "5CLR", "clr1": "1CLR", "odd": "Odd!", "luv": "Luv"}.items():
        out[f"intents-{name}"] = pdf(page(catalog=f"/OutputIntents [{intent(6)}]", more={6: profile(signature, 5)}))
    for name, mode in {"one": "[/Normal]", "two": "[/Normal /Normal]", "odd": "5"}.items():
        states = f"/ExtGState << /B << /Type /ExtGState /BM {mode} >> >>"
        out[f"blend-{name}"] = pdf(page("/B gs 0 0 9 9 re f", states))
    # Groups inside groups: which blending space counts for the CMYK profile painted inside.
    group = "/Group << /S /Transparency /I true {} >>"
    form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << /ColorSpace << /C [/ICCBased 7 0 R] >> >>"
    calgray = "[/CalGray << /WhitePoint [1 1 1] >>]"
    for name, (outer, inner) in {
        "gray-calgray": (calgray, "/DeviceGray"),
        "gray-icc": ("[/ICCBased 8 0 R]", "/DeviceGray"),
        "gray-rgb": ("/DeviceRGB", "/DeviceGray"),
        "cmyk-icc": ("[/ICCBased 7 0 R]", "/DeviceCMYK"),
        "icc-rgb": ("/DeviceRGB", "[/ICCBased 7 0 R]"),
        "icc-bare": ("[/ICCBased << >>]", "[/ICCBased 5]"),
        "none": ("/DeviceCMYK", ""),
        "nonsense": ("/Nonsense", "/Nonsense"),
    }.items():
        inside = f"{form} {group.format('/CS ' + inner if inner else '')}"
        out[f"inside-{name}"] = pdf(
            page(
                "/X Do",
                "/XObject << /X 11 0 R >>",
                {**more, 11: stream("/C cs 0 0 0 1 scn 0 0 9 9 re f /DeviceCMYK cs 0 0 9 9 re f", inside)},
                entries=group.format(f"/CS {outer}"),
            )
        )
    tile = (
        "/Type /Pattern /PatternType 1 /PaintType {} /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>"
    )
    patterns = {**more, 11: stream("1 0 0 rg 0 0 9 9 re f", tile.format(1))}
    patterns[13] = "[/ICCBased 7 0 R]"
    patterns[12] = stream("BI /W 1 /H 1 /BPC 8 /CS /G ID a EI 0 0 9 9 re B", tile.format(2))
    for name, space in {
        "indexed": "[/Indexed 11 0 R 0 <00>]",
        "type": "<< /PatternType 3 >>",
        "null": "[/Pattern null]",
        "gone": "[/Pattern 99 0 R]",
        "type-real": "<< /PatternType 1.5 >>",
        "number": "[5 6]",
        "short": "[/Separation /X]",
        "string": "[/Separation (x) /DeviceGray 10 0 R]",
        "indirect": "13 0 R",
    }.items():
        out[f"space-{name}"] = pdf(page("/A cs 0 0 9 9 re f", f"/ColorSpace << /A {space} >>", patterns))
    under = "/ColorSpace << /P [/Pattern /DeviceRGB] >> /Pattern << /T 12 0 R /S << /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /Nonsense >> >> /O << /PatternType 3 >> >>"
    out["pattern-under"] = pdf(page("/P CS 1 0 0 /T SCN 0 0 9 9 re S /P cs /S scn 0 0 9 9 re f", under, patterns))
    out["pattern-odd"] = pdf(page("/P cs /O scn 0 0 9 9 re f", under, patterns))
    for name, (one, two) in {
        "nulls": ("/X [null] /Y 99 0 R", "/X [null] /Y 99 0 R"),
        "null-and-not": ("/X [null 1]", "/X [1 null]"),
        "gone-and-not": ("/Y 99 0 R", "/Y 1"),
    }.items():
        tint = "/DeviceGray << /FunctionType 2 /N 1 {} >>"
        spaces = f"/A [/Separation /Spot {tint.format(one)}] /B [/Separation /Spot {tint.format(two)}]"
        out[f"tints-{name}"] = pdf(page("/A cs 0 0 9 9 re f /B cs 0 0 9 9 re f", f"/ColorSpace << {spaces} >>"))
    # A form that takes what it does not have from the page, and images in the ways left.
    image = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8"
    borrowed = "/C cs 0 0 9 9 re f BI /W 1 /H 1 /BPC 8 /CS [/Indexed /G 0 <00>] ID a EI q Q BI /W 1 /H 1 /BPC 8 /CS /I ID a EI q Q BI /W 1 /H 1 /CS /RGB /X <4> ID abc EI "
    out["borrowed-space"] = pdf(
        page(
            "/X Do /N Do /I Do /G Do",
            "/ColorSpace << /C [/ICCBased 7 0 R] >> /XObject << /X 11 0 R /N 12 0 R /I 13 0 R >>",
            {
                **more,
                11: stream(borrowed, "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << /DefaultRGB 5 >>"),
                12: stream("", "/Type /XObject"),
                13: stream(zlib.compress(b"a"), f"{image} /ColorSpace /DeviceGray /Filter [/FlateDecode]"),
            },
        )
    )
    out["inline-default"] = pdf(
        page(
            "BI /W 1 /H 1 /BPC 8 /CS /RGB ID abc EI ",
            "/ColorSpace << /DefaultRGB [/CalRGB << /WhitePoint [1 1 1] >>] >>",
        )
    )
    # Contents no well-behaved writer makes: what is painted before and after says how much of each is read.
    for name, odd in {
        "digits": "1 0 0 rg12 w",
        "comment": "0 g%c\n",
        "reference": "[5 0 R] 0 d",
        "array": "[foo] 0 d",
        "entry": "/P << /A foo >> BDC EMC",
        "entry-gone": "/P << /A >> BDC EMC",
        "closing": "0 g f) >>",
        "bracket": "] ",
        "inline": "BI /W 1 /H foo /BPC 8 /CS /G ID a EI",
        "inline-id": "BI /W 1 /H 1 /BPC 8 /CS /G >> ID a EI",
        "operands": "99999999999 1 w 99999999999 h [99999999999] rg 99999999999 [1] 0 d /P 99999999999 0 Tf (a) 1 Tj 1 J",
        "operands-counted": '[99999999999] 0 d BT 99999999999 0 (a) " ET',
    }.items():
        out[f"odd-{name}"] = pdf(page(f"1 0 0 rg 0 0 9 9 re f {odd} 0 1 0 0 k 0 0 9 9 re f"))
    # Filters that do nothing, or that nobody knows, around the contents and the metadata.
    painted = b"1 0 0 rg 0 0 9 9 re f foo".hex() + ">"
    for name, filters in {
        "identity": "[/Crypt /ASCIIHexDecode] /DecodeParms [<< /Name /Identity >> null]",
        "identity-last": "[/ASCIIHexDecode /Crypt]",
        "encrypted": "[/ASCIIHexDecode /Crypt] /DecodeParms [null << /Name /StdCF >>]",
        "unknown": "[/ASCIIHexDecode /Foo]",
        "unknown-first": "[/Foo /ASCIIHexDecode]",
        "unknown-identity": "[/ASCIIHexDecode /Foo /Crypt]",
        "unpaired": "[/ASCIIHexDecode /Crypt] /DecodeParms << >>",
        "short": "/AHx",
    }.items():
        packet = RDF.format(PDFAID).encode().hex() + ">"
        both = {
            4: stream(painted, f"/Filter {filters}"),
            5: stream(packet, f"/Type /Metadata /Subtype /XML /Filter {filters}"),
        }
        out[f"filters-{name}"] = pdf(page() | both)
    return out


def _interactive() -> dict[str, bytes]:
    """Annotations, forms, signatures, actions, outlines, structure and files in the file."""
    out = {}
    drawn = {7: stream("0 0 9 9 re f", "/Type /XObject /Subtype /Form /BBox [0 0 9 9]")}
    seen = "/Type /Annot /Rect [0 0 9 9] /F 28"
    text = f"{seen} /Subtype /Text"
    button = f"{seen} /Subtype /Widget /FT /Btn"
    for name, entries in {
        "good": f"{text} /AP << /N 7 0 R >>",
        "movie": f"{seen} /Subtype /Movie /AP << /N 7 0 R >>",
        "no-flags": "/Type /Annot /Rect [0 0 9 9] /Subtype /Text /AP << /N 7 0 R >>",
        "hidden": "/Type /Annot /Rect [0 0 9 9] /F 2 /Subtype /Text /AP << /N 7 0 R >>",
        "popup": "/Type /Annot /Rect [0 0 9 9] /Subtype /Popup",
        "link": f"{seen} /Subtype /Link /A << /S /URI /URI (x) >>",
        "bare": text,
        "bare-empty": "/Type /Annot /Rect [5 5 5 5] /F 28 /Subtype /Text",
        "states": f"{text} /AP << /N 7 0 R /D 7 0 R /R << /On 7 0 R >> >>",
        "button": f"{button} /AP << /N << /On 7 0 R /Off 7 0 R >> >>",
        "button-one": f"{button} /AP << /N 7 0 R >>",
        "button-none": f"{button} /AP << /N << >> >>",
        "states-of-text": f"{text} /AP << /N << /On 7 0 R >> >>",
        "action": f"{seen} /Subtype /Widget /FT /Tx /AP << /N 7 0 R >> /A << /S /GoTo >>",
        "actions": f"{seen} /Subtype /Widget /FT /Tx /AP << /N 7 0 R >> /AA << /E << /S /JavaScript >> >>",
        "field-bare": f"{seen} /Subtype /Widget /FT /Tx",
        "opacity": f"{text} /AP << /N 7 0 R >> /CA .5 /C [1 0 0] /IC [1 0 0]",
        "blended": f"{text} /AP << /N 7 0 R >> /BM /Multiply",
        "unblended": f"{text} /AP << /N 7 0 R >> /BM /Normal",
    }.items():
        out[f"annot-{name}"] = pdf(page(entries="/Annots [6 0 R]", more={6: f"<< {entries} >>", **drawn}))
    for name, space in {
        "name": "/DeviceRGB",
        "one": "[/DeviceCMYK]",
        "page": "/Mine",
        "array": "[/Indexed /DeviceCMYK 0 <00000000>]",
        "number": "5",
        "none": "null",
    }.items():
        more = {
            6: f"<< {seen} /Subtype /3D /AP << /N 7 0 R >> /3DD << /Type /3DRef /3DD 8 0 R >> >>",
            8: stream("x", f"/Type /3D /Subtype /PRC /ColorSpace {space}"),
        }
        mine = "/ColorSpace << /Mine [/Indexed /DeviceRGB 0 <000000>] >>"
        out[f"annot-3d-{name}"] = pdf(page("", mine, more | drawn, entries="/Annots [6 0 R]"))
    # What an appearance paints counts for the page: colours, transparency and names it takes from the page.
    for name, (content, entries) in {
        "colour": ("1 0 0 rg 0 0 9 9 re f", ""),
        "group": ("", "/Group << /S /Transparency >>"),
        "name": ("/G gs 0 0 9 9 re f", ""),
        "own": ("/G gs 0 0 9 9 re f", "/Resources << /ExtGState << /G << /CA .5 /ca .5 >> >> >>"),
        "nothing": ("/None gs foo", ""),
    }.items():
        form = stream(content, f"/Type /XObject /Subtype /Form /BBox [0 0 9 9] {entries}")
        annotation = f"<< {text} /AP << /N 7 0 R >> >>"
        states = "/ExtGState << /G << /ca .5 >> >>"
        out[f"appearance-{name}"] = pdf(page("", states, {6: annotation, 7: form}, entries="/Annots [6 0 R]"))
    for name, entries in {
        "good": "/Fields [<< /FT /Tx /T (a) /Kids [<< /T (b) >>] >>] /NeedAppearances false",
        "appearances": "/Fields [] /NeedAppearances true",
        "xfa": "/Fields [] /XFA (x)",
        "actions": "/Fields [<< /FT /Tx /T (a) /Kids [<< /T (b) /AA << /K << /S /JavaScript >> >> >>] >>]",
        "signature": "/Fields [<< /FT /Sig /T (a) /V << /Type /Sig /Contents <3000> /ByteRange [0 1 2 3] >> >>]",
        "unsigned": "/Fields [<< /FT /Sig /T (a) >>]",
        "digest": "/Fields [<< /FT /Sig /T (a) /V << /Contents <30> /ByteRange [0 1 2 3] /Reference "
        "[<< /TransformMethod /DocMDP /DigestMethod /MD5 >>] >> >>]",
    }.items():
        out[f"form-{name}"] = pdf(page(catalog=f"/AcroForm << {entries} >> /Perms << /DocMDP << >> >>"))
    for name, entries in {
        "launch": "<< /S /Launch >>",
        "named": "<< /S /Named /N /NextPage >>",
        "named-other": "<< /S /Named /N /Print >>",
        "next": "<< /S /GoTo /Next [<< /S /URI /Next << /S /Hide >> >>] >>",
        "loop": "6 0 R",
        "3d": "<< /S /GoTo3DView >>",
        "none": "<< >>",
    }.items():
        out[f"action-{name}"] = pdf(page(catalog=f"/OpenAction {entries}", more={6: "<< /S /GoTo /Next 6 0 R >>"}))
    out["action-page"] = pdf(page(entries="/AA << /O << /S /Launch >> >>"))
    out["action-catalog"] = pdf(page(catalog="/AA << /WC << /S /Launch >> >>"))
    outlines = {
        6: "<< /First 7 0 R /Last 8 0 R >>",
        7: "<< /Title (\\376\\377\\340\\001) /Next 8 0 R /A << /S /Launch >> >>",
        8: "<< /Title (a) /Prev 7 0 R /First 7 0 R >>",
    }
    out["outlines"] = pdf(page(catalog="/Outlines 6 0 R", more=outlines))
    roles = "/RoleMap << /Own /P /Loop /Loop2 /Loop2 /Loop /P /Span /Lost /Nowhere /H /Nowhere /Bad#ff /P >>"
    for name, (root, kid) in {
        "good": (roles, "/S /Own"),
        "none": (roles, "/S /None"),
        "lost": (roles, "/S /Lost"),
        "loop": (roles, "/S /Loop"),
        "remapped": (roles, "/S /H"),
        "bad-name": ("", "/S /P#ff"),
        "language": ("", "/S /P /Lang (en-GB) /ActualText (\\376\\377\\340\\001) /K << /S /P /Lang (e_) >>"),
        "empty-language": ("", "/S /P /Lang ()"),
        "types": ("", "/S /THead /K [<< /S /Annot >> << /S /Sect /Type /MCR >> 5]"),
    }.items():
        tree = {6: f"<< /Type /StructTreeRoot {root} /K 7 0 R >>", 7: f"<< /P 6 0 R {kid} >>"}
        catalog = "/StructTreeRoot 6 0 R /MarkInfo << /Marked true >>"
        out[f"structure-{name}"] = pdf(page(catalog=catalog, more=tree))
    # An annotation and a field in the language of their structure element.
    parents = {
        6: f"<< {text} /AP << /N 7 0 R >> /StructParent 0 >>",
        8: "<< /ParentTree << /Kids [<< /Limits [0 1] /Nums [0 9 0 R 1 9 0 R] >>] >> /K 9 0 R >>",
        9: "<< /S /Annot /Lang (e_) >>",
    }
    catalog = "/StructTreeRoot 8 0 R /AcroForm << /Fields [<< /FT /Tx /T (a) /StructParent 1 >>] >>"
    out["structure-parents"] = pdf(page(catalog=catalog, entries="/Annots [6 0 R]", more={**drawn, **parents}))
    # Files in the file: a PDF/A-2b one, one that claims it and is not, and one that is no PDF.
    names = "/Names << /EmbeddedFiles << /Names [(a) 6 0 R] >> >>"
    broken = page()
    broken[4] = stream("foo")
    for name, (data, more) in {
        "valid": (out["annot-good"], "/AFRelationship /Data"),
        "invalid": (pdf(broken), "/AFRelationship /Data"),
        "other": (b"text", ""),
        "untyped": (b"text", "/AFRelationship /Data"),
        "nested": (b"", ""),
    }.items():
        if name == "nested":
            data = out["embedded-valid"]
        files = {
            6: f"<< /Type /Filespec /F (a.pdf) /UF (a.pdf) {more} /EF << /F 7 0 R /UF 7 0 R >> >>",
            7: stream(data, "/Type /EmbeddedFile" + ("" if name == "untyped" else " /Subtype /application#2Fpdf")),
        }
        out[f"embedded-{name}"] = pdf(page(catalog=f"{names} /AF [6 0 R]", more=files))
    files = {
        6: "<< /Type /Filespec /F (a) /UF (a) /AFRelationship /Data /EF << /F 7 0 R >> >>",
        7: stream(out["embedded-valid"], "/Type /EmbeddedFile /Subtype /application#2Fpdf"),
    }
    listed = page("/AF /P BDC EMC", "/Properties << /P [6 0 R] >>", files, catalog=names)
    out["embedded-marked"] = pdf(listed)
    return out


SCHEMA = """<rdf:Description rdf:about="" xmlns:pdfaExtension="http://www.aiim.org/pdfa/ns/extension/"
 xmlns:pdfaSchema="http://www.aiim.org/pdfa/ns/schema#" xmlns:pdfaProperty="http://www.aiim.org/pdfa/ns/property#"
 xmlns:pdfaType="http://www.aiim.org/pdfa/ns/type#" xmlns:pdfaField="http://www.aiim.org/pdfa/ns/field#"
 xmlns:s="http://www.aiim.org/pdfa/ns/schema#" xmlns:p="http://www.aiim.org/pdfa/ns/property#"
 xmlns:t="http://www.aiim.org/pdfa/ns/type#" xmlns:f="http://www.aiim.org/pdfa/ns/field#"
 xmlns:e="http://www.aiim.org/pdfa/ns/extension/" xmlns:my="http://example.com/my/" xmlns:of="http://example.com/of/">
<pdfaExtension:schemas><rdf:Bag><rdf:li rdf:parseType="Resource">
<pdfaSchema:schema>Mine</pdfaSchema:schema>
<pdfaSchema:namespaceURI>http://example.com/my/</pdfaSchema:namespaceURI>
<pdfaSchema:prefix>my</pdfaSchema:prefix>
<pdfaSchema:property><rdf:Seq><rdf:li rdf:parseType="Resource">
<pdfaProperty:name>foo</pdfaProperty:name>
<pdfaProperty:valueType>Thing</pdfaProperty:valueType>
<pdfaProperty:category>external</pdfaProperty:category>
<pdfaProperty:description>A thing</pdfaProperty:description>
</rdf:li></rdf:Seq></pdfaSchema:property>
<pdfaSchema:valueType><rdf:Seq><rdf:li rdf:parseType="Resource">
<pdfaType:type>Thing</pdfaType:type>
<pdfaType:namespaceURI>http://example.com/of/</pdfaType:namespaceURI>
<pdfaType:prefix>of</pdfaType:prefix>
<pdfaType:description>A type</pdfaType:description>
<pdfaType:field><rdf:Seq><rdf:li rdf:parseType="Resource">
<pdfaField:name>part</pdfaField:name>
<pdfaField:valueType>Integer</pdfaField:valueType>
<pdfaField:description>A part</pdfaField:description>
</rdf:li></rdf:Seq></pdfaType:field>
</rdf:li></rdf:Seq></pdfaSchema:valueType>
</rdf:li></rdf:Bag></pdfaExtension:schemas>
<my:foo rdf:parseType="Resource"><of:part>1</of:part></my:foo></rdf:Description>"""


def _metadata() -> dict[str, bytes]:
    """XMP packets and the document information."""
    out = {}

    def add(name: str, xmp: str, *changes: tuple[str, str]) -> None:
        for old, new in changes:
            assert old in xmp, old
            xmp = xmp.replace(old, new)
        out[f"xmp-{name}"] = pdf(page(xmp=xmp))

    for name, changes in {
        "other-namespace": [("ns/id/", "ns/other/")],
        "part-5": [("part>2", "part>5")],
        "conformance": [(">B<", ">X<")],
        "no-conformance": [("<pdfaid:conformance>B</pdfaid:conformance>", "")],
        "part-4": [("part>2", "part>4"), (">B<", ">F<")],
        "part-1": [("part>2", "part>1")],
        "part-3": [("part>2", "part>3"), (">B<", ">U<")],
        "part-a": [(">B<", ">A<")],
        "revision": [("</pdfaid:part>", "</pdfaid:part><pdfaid:rev>2020</pdfaid:rev>"), ("part>2", "part>4")],
        "bad-revision": [("</pdfaid:part>", "</pdfaid:part><pdfaid:rev>20</pdfaid:rev>"), ("part>2", "part>4")],
        "prefix": [
            ("pdfaid:", "id:"),
            ("xmlns:pdfaid", "xmlns:id"),
            ("</id:part>", "</id:part><id:amd>1</id:amd><id:corr>1</id:corr><id:rev>2020</id:rev>"),
        ],
    }.items():
        add(f"id-{name}", PDFAID, *changes)
    for name, packet in {
        "bytes": RDF.replace('id="W5', 'bytes="99" id="W5'),
        "encoding": RDF.replace('id="W5', 'encoding="UTF-8" id="W5'),
        "no-rdf": "<x:xmpmeta xmlns:x='adobe:ns:meta/'/>{}",
        "not-xml": "<{}",
        "bare": RDF.partition("?>")[2].rpartition("<?")[0],
    }.items():
        data = packet.replace("{}", PDFAID)
        out[f"packet-{name}"] = pdf(page() | {5: stream(data.encode(), "/Type /Metadata /Subtype /XML")})
    data = RDF.format(PDFAID).encode("utf-16-be")
    out["packet-utf-16"] = pdf(page() | {5: stream(data, "/Type /Metadata /Subtype /XML")})
    about = '<rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" '
    about += (
        'xmlns:pdf="http://ns.adobe.com/pdf/1.3/" xmlns:none="http://example.com/none/">{}</rdf:Description>' + PDFAID
    )
    title = "<dc:title><rdf:Alt><rdf:li xml:lang='x-default'>T</rdf:li></rdf:Alt></dc:title>"
    for name, properties in {
        "good": f"{title}<xmp:CreateDate>2020-01-02T03:04:05Z</xmp:CreateDate><pdf:Producer>P</pdf:Producer>",
        "unknown": "<none:foo>x</none:foo><xmp:Foo>x</xmp:Foo>",
        "types": "<dc:title>T</dc:title><xmp:CreateDate>now</xmp:CreateDate><dc:creator><rdf:Bag/></dc:creator>",
    }.items():
        add(f"properties-{name}", about.format(properties))
    schema = SCHEMA + PDFAID
    add("schema-good", schema)
    for prefix, short, names in [
        ("pdfaExtension", "e", ["schemas"]),
        ("pdfaSchema", "s", ["schema", "namespaceURI", "prefix", "property", "valueType"]),
        ("pdfaProperty", "p", ["name", "valueType", "category", "description"]),
        ("pdfaType", "t", ["type", "namespaceURI", "prefix", "description", "field"]),
        ("pdfaField", "f", ["name", "valueType", "description"]),
    ]:
        # Each under another prefix, all of one kind to a file.
        changes = [(f"{prefix}:{name}>", f"{short}:{name}>") for name in names]
        add(f"schema-prefixes-{prefix[4:].lower()}", schema, *changes)
        for name in names:
            add(
                f"schema-no-{prefix[4:].lower()}-{name.lower()}",
                schema,
                (f"<{prefix}:{name}>", f"<{prefix}:{name}><!--"),
                (f"</{prefix}:{name}>", f"--></{prefix}:{name}>"),
            )
    add("schema-extra", schema, ("<pdfaSchema:prefix>", "<pdfaSchema:more>x</pdfaSchema:more><pdfaSchema:prefix>"))
    add("schema-category", schema, ("external", "secret"))
    add("schema-type", schema, ("valueType>Thing", "valueType>Other"), ("valueType>Integer", "valueType>Other"))
    add("schema-value", schema, ("of:part>1<", "of:part>x<"))
    # The document information against the packet.
    both = (
        f"{title}<dc:creator><rdf:Seq><rdf:li>A</rdf:li></rdf:Seq></dc:creator>"
        "<dc:description><rdf:Alt><rdf:li xml:lang='x-default'>S</rdf:li></rdf:Alt></dc:description>"
        "<pdf:Keywords>K</pdf:Keywords><xmp:CreatorTool>C</xmp:CreatorTool><pdf:Producer>P</pdf:Producer>"
        "<xmp:CreateDate>2020-01-02T03:04:05Z</xmp:CreateDate><xmp:ModifyDate>2020-01-02T03:04:05Z</xmp:ModifyDate>"
    )
    info = "/Title (T) /Author (A) /Subject (S) /Keywords (K) /Creator (C) /Producer (P) "
    info += "/CreationDate (D:20200102030405Z) /ModDate (D:20200102030405+00'00')"
    other = "/Title (x) /Author (x) /Subject (x) /Keywords (x) /Creator (x) /Producer (x) /CreationDate (x) /ModDate (D:2021)"
    for name, (entries, more) in {
        "same": (info, both),
        "different": (other, both),
        "alone": (info, ""),
        "changed": ("/ModDate (D:20200102)", ""),
        "authors": (
            "/Author (A, B)",
            "<dc:creator><rdf:Seq><rdf:li>A</rdf:li><rdf:li>B</rdf:li></rdf:Seq></dc:creator>",
        ),
    }.items():
        objects = page(xmp=about.format(more), more={6: f"<< {entries} >>"})
        out[f"info-{name}"] = pdf(objects, trailer=f"{ID} /Info 6 0 R")
    out["info-pieces"] = pdf(page(more={6: f"<< {info} >>"}, catalog="/PieceInfo << >>"), trailer=f"{ID} /Info 6 0 R")
    return out


PROGRAMS = {file.name: file.read_bytes() for file in sorted((OUT.parent / "fonts").glob("proof*"))}


def _shown(text: str, font: dict[int, bytes | str], **more) -> bytes:
    """A page that shows `text` in `font`, whose objects start with 6."""
    return pdf(page(f"BT /F 1 Tf {text} ET", "/Font << /F 6 0 R >>", font, **more))


def _font(kind: str, entries: str, descriptor: str, data: bytes, key: str = "FontFile2", of: str = "") -> dict:
    """A font, its descriptor and its program, as objects 6 to 8."""
    return {
        6: f"<< /Type /Font /BaseFont /ABCDEF+Proof /FontDescriptor 7 0 R /Subtype /{kind} {entries} >>",
        7: f"<< /Type /FontDescriptor /FontName /Proof /{key} 8 0 R {descriptor} >>",
        8: stream(data, of),
    }


def _composite(
    encoding: str, own: str, descriptor: str = "", system: str = "(Identity) /Supplement 0", kind: str = "CIDFontType2"
) -> dict:
    """A Type 0 font as object 6, and its descendant as object 9."""
    own = f"/CIDSystemInfo << /Registry (Adobe) /Ordering {system} >> /DW 600 {own}"
    font = _font(kind, own, descriptor, PROGRAMS["proof.ttf"])
    base = "/Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Proof /DescendantFonts [9 0 R]"
    return font | {9: font[6], 6: f"<< {base} /Encoding {encoding} >>"}


def _cmap(lists: str, entries: str = "", codes: str = "<0000> <FFFF>") -> bytes:
    text = f"begincmap /WMode 0 def 1 begincodespacerange {codes} endcodespacerange {lists} endcmap"
    return stream(text, entries)


def _simple_fonts() -> dict[str, bytes]:
    """Simple fonts, their programs and the glyphs shown."""
    out = {}
    wide = "/FirstChar 65 /LastChar 66 /Widths [600 600]"
    ab = "/FirstChar 65 /LastChar 66 /Widths [600 700]"
    win = f"{wide} /Encoding /WinAnsiEncoding"
    for name, (shown, entries, descriptor, file) in {
        "good": ("(AB) Tj", win, "/Flags 32", "proof.ttf"),
        "widths": ("(AB) Tj", f"{ab} /Encoding /WinAnsiEncoding", "/Flags 32", "proof.ttf"),
        "no-widths": ("(A) Tj", "/Encoding /WinAnsiEncoding", "/Flags 32", "proof.ttf"),
        "missing": ("<80> Tj", win, "/Flags 32", "proof.ttf"),
        "missing-invisible": ("3 Tr <80> Tj", win, "/Flags 32", "proof.ttf"),
        "notdef": ("<00> Tj", win, "/Flags 32 /MissingWidth 600", "proof.ttf"),
        "symbolic": ("(A) Tj", wide, "/Flags 4", "proof-symbol.ttf"),
        "symbolic-encoding": ("(A) Tj", win, "/Flags 4", "proof-symbol.ttf"),
        "symbolic-cmaps": ("(A) Tj", wide, "/Flags 4", "proof.ttf"),
        "mac": ("(A) Tj", f"{wide} /Encoding /MacRomanEncoding", "/Flags 32", "proof-mac.ttf"),
        "no-encoding": ("(A) Tj", wide, "/Flags 32", "proof.ttf"),
        "symbol-as-text": ("(A) Tj", win, "/Flags 32", "proof-symbol.ttf"),
        "differences": (
            "(A) Tj",
            f"{wide} /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /madeup] >>",
            "/Flags 32",
            "proof.ttf",
        ),
        "damaged": ("(A) Tj", win, "/Flags 32", None),
    }.items():
        data = PROGRAMS[file] if file else b"junk"
        out[f"font-truetype-{name}"] = _shown(shown, _font("TrueType", entries, descriptor, data))
    # A font used first out of sight, and then seen: its program is opened for both.
    out["font-truetype-modes"] = _shown(
        "3 Tr (A) Tj 0 Tr (AB) Tj", _font("TrueType", win, "/Flags 32", PROGRAMS["proof.ttf"])
    )
    # A letter that is not ASCII in the name of a font, in UTF-8: one text is shown in, and one it is not.
    plain = _font("TrueType", win, "/Flags 32", PROGRAMS["proof.ttf"])
    accented = plain[6].replace("+Proof", "+Pr#C3#BCfung")
    out["font-name-letters"] = _shown("(A) Tj", plain | {6: accented})
    out["font-name-letters-unused"] = pdf(
        page("BT /F 1 Tf (A) Tj ET", "/Font << /F 6 0 R /G 9 0 R >>", plain | {9: accented})
    )
    t1 = PROGRAMS["proof.t1"]
    for name, (shown, entries, descriptor) in {
        "good": ("(AB) Tj", ab, "/Flags 32 /CharSet (/A/B)"),
        "charset": ("(AB) Tj", ab, "/Flags 32 /CharSet (/A)"),
        "no-charset": ("(AB) Tj", ab, "/Flags 32"),
        "madeup": ("(A) Tj", f"{ab} /Encoding << /Differences [65 /madeup] >>", "/Flags 32"),
    }.items():
        out[f"font-type1-{name}"] = _shown(shown, _font("Type1", entries, descriptor, t1, "FontFile"))
    for name, (file, kind) in {
        "cff": ("proof.cff", "/Subtype /Type1C"),
        "otf": ("proof-cff.otf", "/Subtype /OpenType"),
        "cff-unnamed": ("proof.cff", "/Subtype /Foo"),
    }.items():
        out[f"font-type1-{name}"] = _shown(
            "(AB) Tj", _font("Type1", ab, "/Flags 32", PROGRAMS[file], "FontFile3", kind)
        )
    for name, entries in {
        "standard": "/Type /Font /Subtype /Type1 /BaseFont /Helvetica",
        "bare": "/Type /Font /Subtype /Type1 /BaseFont /Mine",
        "nameless": "/Subtype /TrueType",
        "no-descendant": "/Type /Font /Subtype /Type0 /BaseFont /Mine /Encoding /Identity-H",
        "unknown": "/Type /Font /Subtype /Foo /BaseFont /Mine",
    }.items():
        out[f"font-{name}"] = _shown("(A) Tj", {6: f"<< {entries} >>"})
    simple = _font("TrueType", win, "/Flags 32", PROGRAMS["proof.ttf"])
    # A form with a font of its own and one of its page's.
    own = {9 + n: body for n, body in enumerate(simple.values())}
    own[9] = own[9].replace("7 0 R", "10 0 R")
    own[10] = own[10].replace("8 0 R", "11 0 R")
    form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << /Font << /G 9 0 R >> >>"
    out["font-form"] = pdf(
        page(
            "/X Do BT /F 1 Tf (A) Tj ET",
            "/Font << /F 6 0 R >> /XObject << /X 12 0 R >>",
            simple | own | {12: stream("BT /F 1 Tf (AB) Tj /G 1 Tf (A) Tj /F 1 Tf (B) Tj ET", form)},
        )
    )
    return out


def _encipher(data: bytes, key: int, lead: bytes = bytes(4)) -> bytes:
    """`data` as a Type 1 program enciphers it, behind bytes that count for nothing."""
    out = bytearray()
    for byte in lead + data:
        out.append(byte ^ key >> 8)
        key = (out[-1] + key) * 52845 + 22719 & 0xFFFF
    return bytes(out)


def _type1(glyphs: dict[str, bytes], before: bytes = b"", count: int | None = None) -> bytes:
    """A Type 1 program with these glyphs' programs, `before` standing in front of them in its private part."""
    private = (
        b"dup /Private 8 dict dup begin " + before + f" /CharStrings {count or len(glyphs)} dict dup begin\n".encode()
    )
    for name, data in glyphs.items():
        private += f"/{name} {len(data)} RD ".encode() + data + b" ND\n"
    private += b"end end readonly put mark currentfile closefile "
    head = "/FontMatrix [0.001 0 0 0.001 0 0] readonly def /Encoding StandardEncoding def /FontName /Proof def"
    return f"%!PS-AdobeFont-1.0: Proof\n{head} currentfile eexec\n".encode() + _encipher(private, 55665)


def _odd_programs() -> dict[str, bytes]:
    """Font programs in which veraPDF reads something else than what they say, and page content likewise."""
    out = {}
    drawn = bytes([139, 248, 236, 13, 14])  # `0 600 hsbw endchar`
    calls = bytes([139, 10, 139, 248, 236, 13, 14])  # `0 callsubr` first
    subroutine = _encipher(b"\x0b", 4330)
    # One that begins with what looks like white space, of which its key makes a different first byte.
    blank = next(data for n in range(256) if (data := _encipher(b"\x0b" * 9, 4330, bytes([n, 0, 0, 0])))[0] == 32)
    glyph = _encipher(drawn, 4330)

    def subroutines(data: bytes, end: str = "NP") -> bytes:
        return f"/Subrs 1 array\ndup 0 {len(data)} RD ".encode() + data + f"{end}\n".encode()

    for name, program in {
        "good": _type1({".notdef": glyph, "A": glyph}),
        "subroutine": _type1({"A": _encipher(calls, 4330)}, subroutines(subroutine)),
        "blank": _type1({"A": glyph}, subroutines(blank)),
        "blank-bar": _type1({"A": glyph}, subroutines(blank, "|")),
        "plain": _type1({"A": drawn}, b"/lenIV -1 def"),
        "short": _type1({"A": _encipher(drawn, 4330, b"\0")}, b"/lenIV 1 def"),
        "count": _type1({"A": glyph}, count=2),
        "widthless": _type1({"A": _encipher(b"\x0e", 4330)}),
        "wide": _type1({"A": _encipher(bytes([139, 255, 0, 0, 2, 88, 13, 14]), 4330)}),
        "divided": _type1({"A": _encipher(bytes([139, 255, 0, 0, 4, 176, 141, 12, 12, 13, 14]), 4330)}),
    }.items():
        entries = "/FirstChar 65 /LastChar 65 /Widths [600]"
        out[f"type1-{name}"] = _shown("(A) Tj", _font("Type1", entries, "/Flags 32", program, "FontFile"))
    # A real number without digits in the DICT of a CFF program.
    cff = PROGRAMS["proof.cff"]
    empty = bytes([139, 139 + len(cff), 18])  # no bytes at the end of the program: its private DICT
    ab = "/FirstChar 65 /LastChar 66 /Widths [600 700]"
    for name, real in {"good": b"\x1e\x1f", "empty": b"\x1e\xff"}.items():
        own = real + b"\x07"
        program = cff.replace(empty, bytes([139 + len(own)]) + empty[1:]) + own
        out[f"cff-real-{name}"] = _shown(
            "(AB) Tj", _font("Type1", ab, "/Flags 32", program, "FontFile3", "/Subtype /Type1C")
        )
    procedure = {7: "<< /a 8 0 R >>"}
    three = "/Type /Font /Subtype /Type3 /FontBBox [0 0 9 9] /FontMatrix [1 0 0 1 0 0] /CharProcs 7 0 R"
    three = f"<< {three} /Encoding << /Differences [65 /a] >> /FirstChar 65 /LastChar 65 /Widths [600] >>"
    for name, text in {"good": "600 0 0 0 9 9 d1", "infinite": "600 0 inf inf -inf -inf d1"}.items():
        out[f"type3-width-{name}"] = _shown("(A) Tj", procedure | {6: three, 8: stream(f"{text} f")})
    # Flate data that is damaged: what is read in the step that meets the damage is lost, unless it is the first.
    noise = random.Random(1)
    filler = "".join(f"% {noise.random()}\n" for _ in range(400))
    for name, (before, after) in {"first": (500, 500), "kept": (1000, 2500), "lost": (3000, 500)}.items():
        text = f"0 g {filler[:before]}\n1 0 0 rg 0 0 9 9 re f\n{filler[:after]}\n".encode()
        packed = zlib.compress(text)
        out[f"flate-sum-{name}"] = pdf(page() | {4: stream(packed[:-1] + b"\0", "/Filter /FlateDecode")})
        packer = zlib.compressobj()
        packed = packer.compress(text) + packer.flush(zlib.Z_SYNC_FLUSH) + b"\x07"
        out[f"flate-block-{name}"] = pdf(page() | {4: stream(packed, "/Filter /FlateDecode")})
        out[f"flate-cut-{name}"] = pdf(page() | {4: stream(packed[:-1], "/Filter /FlateDecode")})
    sides = "/Type /Page /Parent 2 0 R /MediaBox [6 0 R 6 0 R 7 0 R 7 0 R] /Contents 4 0 R /Resources <<  >> "
    box = page() | {3: f"<< {sides} >>", 6: "0", 7: "9"}
    out["box-references"] = pdf(box)
    return out


def _composite_fonts() -> dict[str, bytes]:
    """Type 0 fonts, their descendants and `CMap`s."""
    out = {}
    same = "/CIDToGIDMap /Identity"
    one = "1 begincidchar <0001> 1 endcidchar"
    named = "/Type /CMap /CMapName /Own /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >>"
    for name, (shown, font) in {
        "good": ("<0001> Tj", _composite("/Identity-H", same)),
        "missing": ("<0060> Tj", _composite("/Identity-H", same)),
        "no-map": ("<0001> Tj", _composite("/Identity-H", "")),
        "map": ("<0001> Tj", _composite("/Identity-H", "/CIDToGIDMap 10 0 R") | {10: stream(b"\0\0\0\x02")}),
        "cidset": ("<0001> Tj", _composite("/Identity-H", same, "/CIDSet 10 0 R") | {10: stream(b"\xff" * 12)}),
        "cidset-long": ("<0001> Tj", _composite("/Identity-H", same, "/CIDSet 10 0 R") | {10: stream(b"\xff" * 13)}),
        "cidset-empty": ("<0001> Tj", _composite("/Identity-H", same, "/CIDSet 10 0 R") | {10: stream(b"\0")}),
        "cmap": ("<0001> Tj", _composite("10 0 R", same) | {10: _cmap(one, named)}),
        "cmap-mode": ("<0001> Tj", _composite("10 0 R", same) | {10: _cmap(one, f"{named} /WMode 1")}),
        "cmap-large": (
            "<0001> Tj",
            _composite("10 0 R", same) | {10: _cmap("2 begincidchar <0001> 1 <0002> 65536 endcidchar", named)},
        ),
        "cmap-uses": (
            "<0001> Tj",
            _composite("10 0 R", same)
            | {10: _cmap("", f"{named} /UseCMap 11 0 R"), 11: _cmap(one, "/CMapName /Other")},
        ),
        "japanese": ("<0001> Tj", _composite("/90ms-RKSJ-H", same, system="(Japan1) /Supplement 2")),
        "korean": ("<0001> Tj", _composite("/90ms-RKSJ-H", same, system="(Korea1) /Supplement 2")),
        "odd": ("<0001> Tj", _composite("/Identity-H", same, kind="Foo")),
        "made-up": ("<0001> Tj", _composite("/Made-Up", same)),
    }.items():
        out[f"font-composite-{name}"] = _shown(shown, font)
    # What a CMap has from the one it builds on: no ranges through `usecmap`, all through `/UseCMap`. A stray delimiter after a name makes one
    # unreadable; in a string it is text.
    single, ranged = "1 beginbfchar <0001> <0041> endbfchar", "1 beginbfrange <0001> <0002> <0041> endbfrange"
    font = _composite("/Identity-H /ToUnicode 10 0 R", same)
    for name, (code, more) in {
        "stray-name": ("0001", {10: _cmap(f"/UC> def {single}")}),
        "stray-string": ("0001", {10: _cmap(f"/UC (UC>) def {single}")}),
        "used-single": ("0060", {10: _cmap("/Adobe-Korea1-UCS2 usecmap")}),
        "used-range": ("0001", {10: _cmap("/Adobe-Korea1-UCS2 usecmap")}),
        "base-single": ("0001", {10: _cmap("", "/UseCMap 11 0 R"), 11: _cmap(single)}),
        "base-range": ("0001", {10: _cmap("", "/UseCMap 11 0 R"), 11: _cmap(ranged)}),
    }.items():
        out[f"font-composite-text-{name}"] = _shown(f"<{code}> Tj", font | more)
    return out


def _glyph_text() -> dict[str, bytes]:
    """What text glyphs stand for."""
    out = {}
    t1 = PROGRAMS["proof.t1"]
    ab = "/FirstChar 65 /LastChar 66 /Widths [600 700]"
    # The text a glyph has, and a private one that marked content or a structure element explains.
    mapped = _font("Type1", f"{ab} /ToUnicode 9 0 R", "/Flags 32", t1, "FontFile")
    maps = {
        name: _cmap(f"1 beginbfchar <41> <{to}> endbfchar", codes="<00> <FF>")
        for name, to in {"text": "0041", "zero": "0000", "mark": "FEFF", "private": "E000"}.items()
    }
    for name, codes in maps.items():
        out[f"font-unicode-{name}"] = _shown("(A) Tj", mapped | {9: codes})
    out["font-unicode-explained"] = _shown("/Span << /ActualText (A) >> BDC (A) Tj EMC", mapped | {9: maps["private"]})
    tree = {
        9: maps["private"],
        10: "<< /Type /StructTreeRoot /ParentTree << /Nums [7 [null 11 0 R]] >> /K 11 0 R >>",
        11: "<< /Type /StructElem /S /Span /P 10 0 R /ActualText (A) >>",
    }
    catalog = "/StructTreeRoot 10 0 R /MarkInfo << /Marked true >>"
    for name, number in {"element": 1, "no-element": 5}.items():
        shown = f"/Span << /MCID {number} >> BDC (A) Tj EMC"
        out[f"font-unicode-{name}"] = _shown(shown, mapped | tree, catalog=catalog, entries="/StructParents 7")
    return out


def _renamed_spaces() -> dict[str, bytes]:
    """Resources that give the name of a device space to another one."""
    out = {}
    renamed = "/ColorSpace << /DeviceRGB [/CalGray << /WhitePoint [1 1 1] >>] >>"
    form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9]"
    paint = "1 0 0 rg 0 0 9 9 re f"
    out["renamed-page"] = pdf(page(paint, renamed))
    inherited = page(paint)
    inherited[2] = f"<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << {renamed} >> >>"
    inherited[3] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Contents 4 0 R >>"
    out["renamed-inherited"] = pdf(inherited)
    # A device space comes from nobody's resources, whatever name leads to it.
    inherited = page("0 g 0 0 9 9 re f /D cs 0 0 9 9 re f")
    inherited[2] = "<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /ColorSpace << /D /DeviceRGB >> >> >>"
    inherited[3] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Contents 4 0 R >>"
    out["device-inherited"] = pdf(inherited)
    # An inline image's colour space that cannot be read is DeviceGray: a base may not be abbreviated.
    out["inline-base"] = pdf(page("BI /W 1 /H 1 /BPC 8 /CS [/I /RGB 1 <000000FFFFFF>] ID a EI"))
    for name, own in {"none": "", "empty": "/Resources << >>", "own": f"/Resources << {renamed} >>"}.items():
        more = {6: stream(paint, f"{form} {own}")}
        out[f"renamed-form-{name}"] = pdf(page("/X Do", f"{renamed} /XObject << /X 6 0 R >>", more))
    return out


def render() -> dict[str, bytes]:
    return {
        **_files(),
        **_more_files(),
        **_catalog(),
        **_colour(),
        **_more_colour(),
        **_graphics(),
        **_more_graphics(),
        **_jpx(),
        **_corners(),
        **_interactive(),
        **_metadata(),
        **_renamed_spaces(),
        **_odd_programs(),
        **_simple_fonts(),
        **_composite_fonts(),
        **_glyph_text(),
    }


def main() -> int:
    files = render()
    OUT.mkdir(exist_ok=True)
    for old in OUT.glob("*.pdf"):
        old.unlink()
    for name, data in files.items():
        (OUT / f"{name}.pdf").write_bytes(data)
    return 0


if __name__ == "__main__":
    sys.exit(main())

//! The metadata packets: the catalog's, which says the file is PDF/A, and any other.

use std::collections::BTreeSet;

use super::Print;
use super::draft::{Draft, Spot, name, reference};
use crate::common::{date, text, xmp};
use crate::document::{Dict, Form, Object, Value};
use crate::findings::Level;
use crate::pdfa::Flavour;
use crate::pdfa::cos::Cos;
use crate::pdfa::xmp::rewrite::{PDFX, Pdfx, Rewritten, rewrite};
use crate::pdfa::xmp::{DC, PDF, XMP};

const CLAUSE: &str = "6.6";

pub(crate) fn mend(draft: &mut Draft, flavour: Flavour, print: Option<&Print>) {
    let catalog = draft.catalog();
    let doc = &draft.doc;
    let info = Cos::entry(doc, doc.trailer(), "Info").filter(Cos::is_dict);
    let main = draft.get(&catalog, b"Metadata").filter(|m| draft.is_stream(m));
    let typed = main.as_ref().is_some_and(|m| is_metadata(draft, m));
    let stream = main.as_ref().and_then(|m| cos(draft, m.num));
    let is_lost = main.is_none() && draft.dict(&catalog).is_some_and(|d| d.get(b"Metadata").is_some());
    let pdfx = print.map(|print| Pdfx {
        level: print.level,
        title: print
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("Untitled"),
        trapped: info
            .as_ref()
            .and_then(|i| i.get("Trapped"))
            .and_then(|t| t.name().or(t.text()))
            .and_then(|t| match t.as_str() {
                "True" => Some(true),
                "False" => Some(false),
                _ => None,
            }),
    });
    let rewritten = rewrite(doc, flavour, stream, true, info.as_ref(), pdfx.as_ref());
    let packet = match rewritten {
        Some(Rewritten { packet, changes }) => {
            for what in changes {
                draft.note(CLAUSE, what);
            }
            packet
        }
        // The packet is sound, but the stream does not say what it is.
        None if !typed => {
            draft.note(CLAUSE, "the metadata stream says that it is one");
            main.as_ref().and_then(|m| draft.doc.stream_data(m.num))
        }
        None => None,
    };
    if is_lost {
        draft.note(CLAUSE, "metadata that cannot be read as XMP is replaced");
    }
    if let Some(packet) = packet {
        let num = add(draft, &packet);
        draft.set(&catalog, b"Metadata", reference(num));
    }

    match print.map(|print| print.level) {
        None => {}
        Some(Level::X4) => one_information(draft, &catalog),
        Some(level) => information(draft, &catalog, level),
    }

    let mut others: BTreeSet<(u32, Spot)> = BTreeSet::new();
    for holder in draft.dicts() {
        if holder != catalog
            && let Some(stream) = draft
                .get(&holder, b"Metadata")
                .filter(|m| is_metadata(draft, m) || (print.is_some() && draft.is_stream(m)))
        {
            others.insert((stream.num, holder));
        }
    }
    let seen: BTreeSet<u32> = others.iter().map(|(num, _)| *num).collect();
    for (num, holder) in others {
        let packet = match rewrite(&draft.doc, flavour, cos(draft, num), false, None, None) {
            Some(Rewritten { packet, .. }) => packet,
            // PDF/X reads it more strictly, and it has to be readable without reading PDF.
            None if print.is_some() => {
                let own = draft.data(num, false).filter(|own| xmp::parse(own).is_ok());
                if own.is_some() && !draft.has(&Spot::object(num), b"Filter") {
                    continue;
                }
                own
            }
            None => continue,
        };
        if let Some(packet) = packet {
            draft.note(
                CLAUSE,
                "the metadata of a part of the file is written anew, without what PDF/A forbids",
            );
            let new = add(draft, &packet);
            draft.set(&holder, b"Metadata", reference(new));
        } else {
            draft.note(
                CLAUSE,
                "the metadata of a part of the file, which holds nothing PDF/A allows, is removed",
            );
            draft.remove(&holder, b"Metadata");
        }
    }
    if print.is_some() {
        // Programs keep data of their own under keys of their own, some of it marked as what it is not.
        for stream in draft.dicts() {
            let is_other = |data: Vec<u8>| xmp::parse(&data).is_err();
            let is_new = !seen.contains(&stream.num) && is_metadata(draft, &stream);
            if is_new && draft.data(stream.num, false).is_some_and(is_other) {
                draft.remove(&stream, b"Type");
                draft.remove(&stream, b"Subtype");
                draft.note("X-4 6.10.6", "a stream that is not XMP no longer says that it is");
            }
        }
    }
}

/// Take out of the document information what the catalog's metadata now says: the two have to agree, and PDF/X-4 is
/// known by the metadata alone.
fn one_information(draft: &mut Draft, catalog: &Spot) {
    const SAID: [&[u8]; 11] = [
        b"Title",
        b"Author",
        b"Subject",
        b"Keywords",
        b"Creator",
        b"Producer",
        b"CreationDate",
        b"ModDate",
        b"Trapped",
        b"GTS_PDFXVersion",
        b"GTS_PDFXConformance",
    ];
    let Some(info) = draft
        .doc
        .trailer()
        .get(b"Info")
        .and_then(Object::reference)
        .map(Spot::object)
    else {
        return;
    };
    let packet = draft
        .get(catalog, b"Metadata")
        .and_then(|m| draft.doc.stream_data(m.num));
    let properties = packet
        .and_then(|p| xmp::parse(&p).ok())
        .map_or_default(|p| p.properties);
    // Entries of a kind of its own have a namespace of theirs, and may be in both.
    let said = |key: &[u8]| properties.iter().any(|p| p.name.as_bytes() == key && p.ns != PDFX);
    let mut taken = false;
    for key in draft.keys(&info) {
        taken |= (SAID.contains(&key.as_slice()) || said(&key)) && draft.remove(&info, &key);
    }
    if taken {
        draft.note(
            "X-4 6.10.2",
            "what the document information says is in the metadata packet alone",
        );
    }
}

/// Write in the document information what PDF/X-1a and PDF/X-3 have there, as the catalog's metadata says it.
fn information(draft: &mut Draft, catalog: &Spot, level: Level) {
    let packet = draft
        .get(catalog, b"Metadata")
        .and_then(|m| draft.doc.stream_data(m.num));
    let packet = packet.and_then(|p| xmp::parse(&p).ok());
    let said = |ns, key| {
        packet
            .as_ref()
            .and_then(|own| own.get(ns, key))
            .and_then(|own| own.text())
    };
    let date = |key| said(XMP, key).and_then(date::parse_xmp).map(|date| date.pdf());
    let string = |text: &str| Value::String(text::encode(text), Form::Literal);
    let trapped: &[u8] = if said(PDF, "Trapped") == Some("True") {
        b"True"
    } else {
        b"False"
    };
    let version = if level == Level::X1a2001 {
        "PDF/X-1:2001"
    } else {
        "PDF/X-3:2002"
    };
    let mut entries = vec![
        (b"Trapped".as_slice(), name(trapped)),
        (b"GTS_PDFXVersion", string(version)),
    ];
    if level == Level::X1a2001 {
        entries.push((b"GTS_PDFXConformance", string("PDF/X-1a:2001")));
    }
    for (key, value) in [
        (b"Title".as_slice(), said(DC, "title").map(str::to_owned)),
        (b"Creator", said(XMP, "CreatorTool").map(str::to_owned)),
        (b"Producer", said(PDF, "Producer").map(str::to_owned)),
        (b"CreationDate", date("CreateDate")),
        (b"ModDate", date("ModifyDate")),
    ] {
        entries.extend(value.map(|value| (key, string(&value))));
    }
    let there = draft
        .doc
        .trailer()
        .get(b"Info")
        .and_then(Object::reference)
        .map(Spot::object);
    let info = there.filter(|info| draft.dict(info).is_some()).unwrap_or_else(|| {
        let num = draft.add(Value::Dict(Dict::default()));
        draft.doc.set_info(num);
        Spot::object(num)
    });
    draft.remove(&info, b"GTS_PDFXConformance");
    for (key, value) in entries {
        draft.set(&info, key, value);
    }
    draft.note(
        "X-4 6.10.2",
        "the document information says what this level of PDF/X has there",
    );
}

fn cos(draft: &Draft, num: u32) -> Option<Cos<'_>> {
    draft.doc.object(num).map(|object| Cos {
        doc: &draft.doc,
        num: Some(num),
        object,
    })
}

fn is_metadata(draft: &Draft, stream: &Spot) -> bool {
    let named = |key: &[u8], value: &[u8]| draft.name(stream, key) == Some(value);
    draft.is_stream(stream) && named(b"Type", b"Metadata") && named(b"Subtype", b"XML")
}

/// Add a metadata stream; its text stays readable, for tools that look for it without reading PDF.
fn add(draft: &mut Draft, packet: &[u8]) -> u32 {
    let keys = [(b"Type".as_slice(), name(b"Metadata")), (b"Subtype", name(b"XML"))];
    let num = draft.add_stream(keys.into(), &[]);
    let _ = draft.remove(&Spot::object(num), b"Filter");
    draft.doc.set_data(num, packet.to_vec());
    num
}

#[cfg(test)]
mod tests {
    use crate::document::Document;
    use crate::pipeline::Limits;
    use crate::repair::testing::{Made, file, made, made_with, print, stream};

    const NAMES: &str = "xmlns:dc='http://purl.org/dc/elements/1.1/' xmlns:pdf='http://ns.adobe.com/pdf/1.3/' \
        xmlns:xmp='http://ns.adobe.com/xap/1.0/' xmlns:mm='http://ns.adobe.com/xap/1.0/mm/' \
        xmlns:rights='http://ns.adobe.com/xap/1.0/rights/' xmlns:my='http://my/' xmlns:x='http://my/too' \
        xmlns:ref='http://ns.adobe.com/xap/1.0/sType/ResourceRef#' xmlns:pdfaid='http://www.aiim.org/pdfa/ns/id/'";

    fn packet(body: &str) -> Vec<u8> {
        let rdf = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
        let body = format!("<rdf:Description rdf:about='' {NAMES}>{body}</rdf:Description>");
        let body = format!("<?xpacket begin='' id=''?><rdf:RDF xmlns:rdf='{rdf}'>{body}</rdf:RDF><?xpacket end='w'?>");
        stream("/Type /Metadata /Subtype /XML", body.as_bytes())
    }

    /// A file with this in its metadata.
    fn with(body: &str) -> Made {
        made(&file("/Metadata 4 0 R", "", &[&packet(body)]))
    }

    /// The same for print.
    fn printed(body: &str) -> Made {
        made_with(&file("/Metadata 4 0 R", "", &[&packet(body)]), &print())
    }

    #[test]
    fn for_print_the_metadata_says_what_pdfx_asks_for() {
        let bare = printed("");
        bare.did(&[
            "6.6 xmp:CreateDate, xmp:ModifyDate, xmpMM:DocumentID, xmpMM:VersionID, xmpMM:RenditionClass, which PDF/X asks for, are added",
            "6.6 the document has no title and is called \"Job\"",
            "6.6 the file does not say that it is trapped, so it says that it is not",
            "6.6 the file is labelled PDF/X-4",
        ])
        .has(&["<pdf:Trapped>False<", "<pdfxid:GTS_PDFXVersion>PDF/X-4<", "<xmpMM:DocumentID>uuid:"]);
        let title = list("Alt", &["<!-- -->Mine"]).replace("<rdf:li>", "<rdf:li xml:lang='x-default'>");
        let full = printed(&format!(
            "<dc:title>{title}</dc:title><pdf:Trapped>True</pdf:Trapped><mm:DocumentID>uuid:1</mm:DocumentID>\
             <mm:VersionID>7</mm:VersionID><mm:RenditionClass>default</mm:RenditionClass>\
             <xmp:CreateDate>2020-01-02T03:04:05Z</xmp:CreateDate><xmp:ModifyDate>2020-13-02</xmp:ModifyDate>\
             <old:GTS_PDFXVersion xmlns:old='http://ns.adobe.com/pdfx/1.3/'>PDF/X-1a:2003</old:GTS_PDFXVersion>"
        ));
        full.has(&[
            "<pdf:Trapped>True<",
            ">Mine<",
            "<xmpMM:DocumentID>uuid:1<",
            "<xmpMM:VersionID>7<",
            "<xmp:CreateDate>2020-01-02T03:04:05Z<",
        ])
        .lacks(&["2020-13-02", "PDF/X-1a", "is called"]);
        printed("<pdf:Trapped>False</pdf:Trapped>").lacks(&["does not say that it is trapped"]);
        // A file that has no name to call it by.
        let mut options = print();
        options.print.as_mut().unwrap().title = Some("  ".to_owned());
        made_with(&file("", "", &[]), &options).did(&["is called \"Untitled\""]);
    }

    #[test]
    fn for_print_the_document_information_says_nothing_twice() {
        let with = |info: &str| {
            let all: [(u32, &[u8]); 4] = [
                (1, b"<< /Type /Catalog /Pages 2 0 R >>"),
                (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
                (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] >>"),
                (4, info.as_bytes()),
            ];
            made_with(
                &crate::document::test_pdf::classic(&all, "<< /Size SIZE /Root 1 0 R /Info 4 0 R >>"),
                &print(),
            )
        };
        with("<< /Title (Mine) /Trapped /True /GTS_PDFXVersion (PDF/X-1:2001) /Own (kept) >>")
            .did(&["X-4 6.10.2 what the document information says is in the metadata packet alone x1"])
            .has(&["<pdf:Trapped>True<", ">Mine<", "/Own "])
            .lacks(&["/Title", "/GTS_PDFXVersion"]);
        with("<< /Trapped (False) >>").has(&["<pdf:Trapped>False<"]);
        with("<< /Title (\\001 ) >>").did(&["is called \"Job\""]);
        let own = with("<< /Trapped /Unknown /Own (kept) >>");
        own.did(&["the file does not say that it is trapped"]);
        let none = with("<< /Own (kept) >>");
        assert!(!none.changes.contains("6.10.2"), "{}", none.changes);
    }

    /// The metadata of parts is read without reading PDF, so nothing encodes it.
    #[test]
    fn for_print_the_metadata_of_a_part_is_plain() {
        let sound = String::from_utf8(packet("<xmp:Label>L</xmp:Label>")).unwrap();
        let body = sound.split_once("stream\n").unwrap().1.trim_end_matches("\nendstream");
        let packed = stream(
            "/Type /Metadata /Subtype /XML /Filter /FlateDecode",
            &miniz_oxide::deflate::compress_to_vec_zlib(body.as_bytes(), 6),
        );
        let part = |metadata: &[u8]| made_with(&file("", "/Metadata 4 0 R", &[metadata]), &print());
        part(&packed)
            .did(&["6.6 the metadata of a part of the file is written anew"])
            .has(&["<xmp:Label>L<"]);
        let plain = part(sound.as_bytes());
        assert!(!plain.changes.contains("of a part of the file"), "{}", plain.changes);
        part(&stream("", b"no XMP"))
            .did(&["the metadata of a part of the file, which holds nothing PDF/A allows, is removed"]);
        let private = stream("/Type /Metadata /Subtype /XML", b"<Setup/>");
        made_with(&file("", "/Setup 4 0 R", &[&private]), &print())
            .did(&["X-4 6.10.6 a stream that is not XMP no longer says that it is x1"])
            .has(&["<Setup/>"]);
    }

    fn list(kind: &str, items: &[&str]) -> String {
        let items = items.iter().map(|item| format!("<rdf:li>{item}</rdf:li>"));
        format!("<rdf:{kind}>{}</rdf:{kind}>", items.collect::<String>())
    }

    #[test]
    fn what_a_property_says_is_kept_in_the_form_its_schema_gives_it() {
        let creators = list("Bag", &["One", "Two"]);
        let texts = list("Seq", &["a", "b"]);
        let made = with(&format!(
            "<dc:title>T &amp; &lt;t&gt; &quot;&#13;</dc:title><dc:creator>{creators}</dc:creator><dc:subject>word</dc:subject>\
             <dc:date></dc:date><dc:description>{texts}</dc:description><pdf:Keywords>{texts}</pdf:Keywords>\
             <xmp:CreateDate>D:20200102030405+01'30'</xmp:CreateDate><xmp:ModifyDate>2020-01-02T03:04:05-01:00</xmp:ModifyDate>\
             <xmp:MetadataDate>D:20200102030405Z</xmp:MetadataDate><rights:Marked>yes</rights:Marked>"
        ));
        made.did(&["dc:title is written as the lang alt its schema makes it"])
            .has(&[
                "<rdf:li xml:lang=\"x-default\">T &amp; &lt;t&gt; &quot;&#xD;</rdf:li>",
                "<dc:creator><rdf:Seq><rdf:li>One</rdf:li>",
                "<dc:subject><rdf:Bag><rdf:li>word</rdf:li></rdf:Bag>",
                "<dc:date><rdf:Seq></rdf:Seq></dc:date>",
                "<dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">a</rdf:li></rdf:Alt>",
                "<pdf:Keywords>a, b</pdf:Keywords>",
                "<xmp:CreateDate>2020-01-02T03:04:05+01:30</xmp:CreateDate>",
                "<xmp:MetadataDate>2020-01-02T03:04:05Z</xmp:MetadataDate>",
                "<xmpRights:Marked>True</xmpRights:Marked>",
            ]);
        with("<rights:Marked>0</rights:Marked><xmp:CreateDate>D:20200102030405-08'00'</xmp:CreateDate>")
            .has(&[">False</", "2020-01-02T03:04:05-08:00"]);
        with("<xmp:CreateDate>D:2020</xmp:CreateDate>").has(&["2020-01-01T00:00:00<"]);
    }

    #[test]
    fn what_says_nothing_that_fits_is_left_out() {
        let struct_ = "<rdf:Description><ref:instanceID>i</ref:instanceID><my:a>b</my:a></rdf:Description>";
        let only = "<rdf:Description><my:a>b</my:a></rdf:Description>";
        with(&format!(
            "<mm:DerivedFrom>{struct_}</mm:DerivedFrom><mm:RenditionOf>{only}</mm:RenditionOf><mm:ManagedFrom>x</mm:ManagedFrom>\
             <dc:title>{only}</dc:title><pdf:Keywords>{only}</pdf:Keywords><xmp:CreateDate>soon</xmp:CreateDate>\
             <rights:Marked>maybe</rights:Marked><dc:date>{}</dc:date><dc:description>{}</dc:description>",
            list("Seq", &["never"]),
            list("Bag", &[only])
        ))
        .has(&["instanceID>i</ref:instanceID></xmpMM:DerivedFrom>"])
        .did(&[
            "xmpMM:RenditionOf is left out",
            "xmpMM:ManagedFrom is left out",
            "dc:title is left out: it is no lang alt",
            "pdf:Keywords is left out",
            "xmp:CreateDate is left out: it is no date",
            "xmpRights:Marked is left out",
            "dc:date is left out",
            "dc:description is left out",
        ]);
    }

    #[test]
    fn a_property_no_schema_has_is_declared() {
        let alt = "<rdf:Alt><rdf:li xml:lang='x-default'>a</rdf:li></rdf:Alt>";
        with(&format!(
            "<my:text>t</my:text><my:bag>{}</my:bag><my:seq>{}</my:seq><my:lang>{alt}</my:lang><x:alt>{}</x:alt>\
             <my:deep><rdf:Description><my:a>b</my:a></rdf:Description></my:deep>",
            list("Bag", &["a"]),
            list("Seq", &["a"]),
            list("Alt", &["a"])
        ))
        .did(&[
            "my:text, which no schema defines, is declared in an extension schema",
            "my:deep is left out: no schema defines it, and it is no plain value",
        ])
        .has(&[
            ">Text</pdfaProperty:valueType>",
            ">bag Text<",
            ">seq Text<",
            ">Lang Alt<",
            ">alt Text<",
            // `x` stands for the packet's own.
            "xmlns:ns1=\"http://my/too\"",
        ]);
        // Without a prefix.
        let plain = "<bare xmlns='http://bare/'>a\tb</bare>";
        with(plain)
            .did(&["bare, which no schema"])
            .has(&["<ns:bare>a\tb</ns:bare>"]);
    }

    #[test]
    fn the_information_dictionary_is_taken_over() {
        let given = |info: &str, body: &str| {
            let made = file("/Metadata 4 0 R", "", &[&packet(body), info.as_bytes()]);
            let made = String::from_utf8(made)
                .unwrap()
                .replace("/Root 1 0 R", "/Root 1 0 R /Info 5 0 R");
            self::made(made.as_bytes())
        };
        given(
            "<< /Title (One\\001\\000) /Author () /Subject 5 /Creator (Tool) /ModDate (never) >>",
            "<xmp:CreatorTool>Own</xmp:CreatorTool>",
        )
        .has(&[">One </rdf:li>", "<xmp:CreatorTool>Own</"])
        .did(&["dc:title is taken over from the document information"])
        .lacks(&["dc:creator", "xmp:ModifyDate"]);
    }

    #[test]
    fn a_label_is_replaced_and_a_sound_one_stays() {
        let label = |part: u8, level: &str| {
            format!("<pdfaid:part>{part}</pdfaid:part><pdfaid:conformance>{level}</pdfaid:conformance>")
        };
        with(&label(1, "A")).did(&["the file is labelled PDF/A-2b and no longer PDF/A-1a"]);
        let broken = with(&format!("{}<dc:title>T</dc:title>", label(2, "B")));
        assert!(!broken.changes.contains("labelled"), "{}", broken.changes);
        // A sound packet stays, in a file with something else to mend.
        let sound = with("<dc:title>T</dc:title>").file;
        let sound = Document::open(&sound, &Limits::default()).unwrap();
        let mut data = sound.objects().filter_map(|(num, ..)| sound.stream_data(num));
        let sound = data.find(|data| data.starts_with(b"<?xpacket")).unwrap();
        let sound = stream("/Type /Metadata /Subtype /XML", &sound);
        let kept = made(&file("/Metadata 4 0 R /AA << >>", "", &[&sound]));
        assert!(!kept.changes.contains("6.6"), "{}", kept.changes);
        // Attributes of its header that PDF/A forbids.
        let bytes = String::from_utf8(sound).unwrap().replacen("?>", " bytes=\"9\"?>", 1);
        let bytes = bytes[bytes.find("<?").unwrap()..].trim_end_matches("\nendstream");
        let bytes = stream("/Type /Metadata /Subtype /XML", bytes.as_bytes());
        made(&file("/Metadata 4 0 R", "", &[&bytes])).did(&["6.6 the metadata packet is written anew, in UTF-8 x1"]);
        // Only the stream is wrong, or the packet's encoding.
        let packet = String::from_utf8(packet(&label(2, "B"))).unwrap();
        made(&file(
            "/Metadata 4 0 R",
            "",
            &[packet.replace("/Subtype /XML", "").as_bytes()],
        ))
        .did(&["the metadata stream says that it is one"]);
        made(&file(
            "/Metadata 4 0 R",
            "",
            &[&stream("/Type /Metadata /Subtype /XML", b"none")],
        ))
        .did(&["metadata that cannot be read as XMP is replaced"]);
    }

    /// A schema of the file's own says what its properties are, but not one that breaks the rules for them.
    #[test]
    fn a_schema_without_properties_gets_them() {
        let schema = "<rdf:Description><pdfaSchema:schema>a</pdfaSchema:schema><pdfaSchema:namespaceURI>http://my/</pdfaSchema:namespaceURI>\
                      <pdfaSchema:prefix>my</pdfaSchema:prefix></rdf:Description>";
        with(&format!(
            "<pdfaExtension:schemas xmlns:pdfaExtension='http://www.aiim.org/pdfa/ns/extension/' \
             xmlns:pdfaSchema='http://www.aiim.org/pdfa/ns/schema#'>{}</pdfaExtension:schemas><my:a>text</my:a>",
            list("Bag", &[schema])
        ))
        .did(&["my:a, which no schema defines, is declared in an extension schema"])
        .has(&["<pdfaProperty:name>a<"]);
    }

    #[test]
    fn a_schema_of_the_files_own_counts() {
        let own = |of: &str| {
            let (of, types) = of.split_once('|').unwrap_or((of, ""));
            let value = if types.is_empty() {
                "text"
            } else {
                "<rdf:Description xmlns:two='http://two/'><two:a>x</two:a><two:b>y</two:b></rdf:Description>"
            };
            let property = format!(
                "<rdf:Description><pdfaProperty:name>a</pdfaProperty:name><pdfaProperty:valueType>{of}</pdfaProperty:valueType><pdfaProperty:category>external</pdfaProperty:category>\
                 <pdfaProperty:description>d</pdfaProperty:description></rdf:Description>"
            );
            let schema = format!(
                "<rdf:Description><pdfaSchema:schema>a</pdfaSchema:schema><pdfaSchema:namespaceURI>http://my/</pdfaSchema:namespaceURI><pdfaSchema:prefix>my</pdfaSchema:prefix>\
                 <pdfaSchema:property>{}</pdfaSchema:property>{types}</rdf:Description>",
                list("Seq", &[&property])
            );
            with(&format!(
                "<pdfaExtension:schemas xmlns:pdfaExtension='http://www.aiim.org/pdfa/ns/extension/' xmlns:pdfaSchema='http://www.aiim.org/pdfa/ns/schema#' \
                 xmlns:pdfaProperty='http://www.aiim.org/pdfa/ns/property#' xmlns:pdfaType='http://www.aiim.org/pdfa/ns/type#' \
                 xmlns:pdfaField='http://www.aiim.org/pdfa/ns/field#'>{}</pdfaExtension:schemas><my:a>{value}</my:a><my:b>other</my:b>",
                list("Bag", &[&schema])
            ))
        };
        own("alt Text")
            .did(&[
                "my:a is written as the alt Text its schema makes it",
                "my:b, which no schema defines",
            ])
            .has(&["<my:a><rdf:Alt><rdf:li>text</rdf:li></rdf:Alt></my:a>"]);
        // A type of its own, one of whose fields is none of its type.
        let field = |name: &str, of: &str| {
            format!(
                "<rdf:Description><pdfaField:name>{name}</pdfaField:name><pdfaField:valueType>{of}</pdfaField:valueType>\
                 <pdfaField:description>d</pdfaField:description></rdf:Description>"
            )
        };
        let mine = format!(
            "<rdf:Description><pdfaType:type>Mine</pdfaType:type><pdfaType:namespaceURI>http://two/</pdfaType:namespaceURI>\
             <pdfaType:prefix>two</pdfaType:prefix><pdfaType:description>d</pdfaType:description><pdfaType:field>{}</pdfaType:field>\
             </rdf:Description>",
            list("Seq", &[&field("a", "Text"), &field("b", "Integer")])
        );
        let mine = format!(
            "Mine|<pdfaSchema:valueType>{}</pdfaSchema:valueType>",
            list("Seq", &[&mine])
        );
        own(&mine).did(&["my:a is written as the Mine"]);
        own("Integer").did(&["my:a is left out: it is no Integer"]);
        own("Unknown").did(&["extension schemas that break PDF/A's rules for them are left out"]);
    }

    /// The metadata of a page: written anew, removed when nothing of it is left, or as it was.
    #[test]
    fn the_metadata_of_parts_is_mended_too() {
        let page = |body: &str| made(&file("", "/Metadata 4 0 R", &[&packet(body)]));
        page("<dc:title>T</dc:title>")
            .did(&["the metadata of a part of the file is written anew"])
            .has(&[">T</rdf:li>"]);
        page("<xmp:CreateDate>soon</xmp:CreateDate>").did(&["which holds nothing PDF/A allows, is removed"]);
        assert!(
            !page("<pdf:Keywords>k</pdf:Keywords>")
                .changes
                .contains("a part of the file")
        );
    }
}

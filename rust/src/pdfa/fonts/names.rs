//! Glyph names: PDF's base encodings, and what a name stands for in Unicode, Mac OS Roman and a `post` table.

use std::collections::HashMap;
use std::sync::LazyLock;

use read_fonts::ps::agl;
use read_fonts::tables::post::DEFAULT_GLYPH_NAMES;

use crate::common::encoding::Base;

/// `MacExpertEncoding` from code 32 (ISO 32000-1, Annex D.4); `-` is a code without a glyph.
// `Base::MacExpert` is CFF's Expert Encoding, which is another one.
const MAC_EXPERT: &str = "\
    space exclamsmall Hungarumlautsmall centoldstyle dollaroldstyle dollarsuperior ampersandsmall Acutesmall \
    parenleftsuperior parenrightsuperior twodotenleader onedotenleader comma hyphen period fraction zerooldstyle \
    oneoldstyle twooldstyle threeoldstyle fouroldstyle fiveoldstyle sixoldstyle sevenoldstyle eightoldstyle \
    nineoldstyle colon semicolon - threequartersemdash - questionsmall - - - - Ethsmall - - onequarter onehalf \
    threequarters oneeighth threeeighths fiveeighths seveneighths onethird twothirds - - - - - - ff fi fl ffi ffl \
    parenleftinferior - parenrightinferior Circumflexsmall hypheninferior Gravesmall Asmall Bsmall Csmall Dsmall \
    Esmall Fsmall Gsmall Hsmall Ismall Jsmall Ksmall Lsmall Msmall Nsmall Osmall Psmall Qsmall Rsmall Ssmall \
    Tsmall Usmall Vsmall Wsmall Xsmall Ysmall Zsmall colonmonetary onefitted rupiah Tildesmall - - asuperior \
    centsuperior - - - - Aacutesmall Agravesmall Acircumflexsmall Adieresissmall Atildesmall Aringsmall \
    Ccedillasmall Eacutesmall Egravesmall Ecircumflexsmall Edieresissmall Iacutesmall Igravesmall Icircumflexsmall \
    Idieresissmall Ntildesmall Oacutesmall Ogravesmall Ocircumflexsmall Odieresissmall Otildesmall Uacutesmall \
    Ugravesmall Ucircumflexsmall Udieresissmall - eightsuperior fourinferior threeinferior sixinferior \
    eightinferior seveninferior Scaronsmall - centinferior twoinferior - Dieresissmall - Caronsmall osuperior \
    fiveinferior - commainferior periodinferior Yacutesmall - dollarinferior - - Thornsmall - nineinferior \
    zeroinferior Zcaronsmall AEsmall Oslashsmall questiondownsmall oneinferior Lslashsmall - - - - - - \
    Cedillasmall - - - - - OEsmall figuredash hyphensuperior - - - - exclamdownsmall - Ydieresissmall - \
    onesuperior twosuperior threesuperior foursuperior fivesuperior sixsuperior sevensuperior ninesuperior \
    zerosuperior - esuperior rsuperior tsuperior - - isuperior ssuperior dsuperior - - - - - lsuperior Ogoneksmall \
    Brevesmall Macronsmall bsuperior nsuperior msuperior commasuperior periodsuperior Dotaccentsmall Ringsmall";

/// The name `base` gives `code`; `.notdef` when it gives none.
pub(crate) fn base_name(base: Base, code: u8) -> String {
    let name = match base {
        Base::MacExpert => {
            let place = code.checked_sub(32);
            let name = place.and_then(|p| MAC_EXPERT.split_ascii_whitespace().nth(p.into()));
            name.filter(|n| *n != "-").map(str::to_owned)
        }
        // `Base` makes these from characters, and the names of two are not the ones the fonts have.
        _ => base.name(code).map(|name| match name.as_str() {
            "ilde" => "tilde".to_owned(),
            "middot" => "periodcentered".to_owned(),
            _ => name,
        }),
    };
    name.unwrap_or_else(|| ".notdef".to_owned())
}

/// The text the Adobe Glyph List gives `name`: only the names it lists, not the ones made by its rules.
pub(crate) fn unicode(name: &str) -> Option<String> {
    let hex = |digits: &str| digits.len() >= 4 && digits.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'));
    let made = name.strip_prefix("uni").is_some_and(hex) || name.strip_prefix('u').is_some_and(hex);
    if name == ".notdef" {
        // veraPDF's list has it.
        return Some("\0".to_owned());
    }
    if made || is_dingbat(name) || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some(agl::name_to_chars(name).collect()).filter(|text: &String| !text.is_empty())
}

/// Whether it is a name of the `ZapfDingbats` font: `a1` to `a206`, some left out.
pub(crate) fn is_dingbat(name: &str) -> bool {
    let number = name
        .strip_prefix('a')
        .filter(|n| !n.starts_with(['0', '+']))
        .and_then(|n| n.parse().ok());
    number.is_some_and(|n: u32| matches!(n, 1..=79 | 81..=112 | 117..=206))
}

/// The Mac OS Roman code of a glyph name.
pub(crate) fn mac_code(name: &str) -> Option<u8> {
    // Making a base encoding's names is slow, and a font asks for many codes.
    static ROMAN: LazyLock<HashMap<String, u8>> = LazyLock::new(|| {
        let names = (32..=255).rev().map(|code| (base_name(Base::MacRoman, code), code));
        names.filter(|(name, _)| name != ".notdef").collect()
    });
    // What Mac OS Roman has and `MacRomanEncoding` has not.
    let more = [
        ("notequal", 173),
        ("infinity", 176),
        ("lessequal", 178),
        ("greaterequal", 179),
        ("partialdiff", 182),
        ("summation", 183),
        ("product", 184),
        ("pi", 185),
        ("integral", 186),
        ("Omega", 189),
        ("radical", 195),
        ("approxequal", 197),
        ("Delta", 198),
        ("lozenge", 215),
        ("apple", 240),
    ];
    let found = more.into_iter().find(|(n, _)| *n == name).map(|(_, code)| code);
    found.or_else(|| ROMAN.get(name).copied())
}

/// The name at `index` of the Macintosh glyph order, as veraPDF has it: some differ from Apple's, `fi` for `fl` among
/// them.
pub(crate) fn mac_order(index: usize) -> Option<&'static str> {
    Some(match index {
        0 => "notdef",
        2 => "CR",
        151 => "mu1",
        159 => "Ohm",
        168 => "increment",
        172 => "nbspace",
        193 => "fi",
        210 => "applelogo",
        218 => "overscore",
        250 => "Idot",
        257 => "dmacron",
        _ => DEFAULT_GLYPH_NAMES.get(index)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_of_base_encodings() {
        for (base, code, name) in [
            (Base::WinAnsi, 65, "A"),
            (Base::WinAnsi, 152, "tilde"),
            (Base::MacRoman, 225, "periodcentered"),
            (Base::MacExpert, 32, "space"),
            (Base::MacExpert, 34, "Hungarumlautsmall"),
            (Base::MacExpert, 60, ".notdef"),
            (Base::MacExpert, 251, "Ringsmall"),
            (Base::MacExpert, 252, ".notdef"),
            (Base::MacExpert, 31, ".notdef"),
            (Base::Standard, 0, ".notdef"),
        ] {
            assert_eq!(base_name(base, code), name, "{code}");
        }
    }

    #[test]
    fn the_text_of_glyph_names() {
        for (name, text) in [
            ("A", Some("A")),
            ("fi", Some("\u{FB01}")),
            (".notdef", Some("\0")),
            ("uni0041", None),
            ("u0041", None),
            ("union", Some("\u{222A}")),
            ("universal", Some("\u{2200}")),
            ("a12", None),
            ("A.alt", None),
            ("madeup", None),
        ] {
            assert_eq!(unicode(name).as_deref(), text, "{name}");
        }
        assert!(is_dingbat("a206") && !is_dingbat("a80") && !is_dingbat("a01") && !is_dingbat("b1"));
    }

    #[test]
    fn mac_codes_and_the_mac_order() {
        let codes = ["A", "Delta", "madeup", ".notdef"].map(mac_code);
        assert_eq!(codes, [Some(65), Some(198), None, None]);
        for (index, name) in [
            (0, Some("notdef")),
            (2, Some("CR")),
            (36, Some("A")),
            (151, Some("mu1")),
            (159, Some("Ohm")),
            (168, Some("increment")),
            (172, Some("nbspace")),
            (193, Some("fi")),
            (210, Some("applelogo")),
            (218, Some("overscore")),
            (250, Some("Idot")),
            (257, Some("dmacron")),
            (258, None),
        ] {
            assert_eq!(mac_order(index), name, "{index}");
        }
    }
}

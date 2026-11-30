//! Contents read as veraPDF reads them, for the PDF/A rules: a stray delimiter is an operator nobody knows, digits end
//! an operator, a stray `]` ends the content, and damage inside an array, a dictionary or an inline image leaves the
//! content with nothing at all. The checks of what is printed use [`super::read`], which guesses nothing.

use super::{OPERATORS, spelled_out};
use crate::document::{Dict, Object, Value};
use crate::syntax::{self, Mode, Parser, Read};

/// What a content holds, in order.
pub(crate) enum Loose {
    /// An operator, known or not, and the operands before it.
    Op(Vec<u8>, Vec<Object>),
    /// An inline image's dictionary, with the abbreviated keys spelled out.
    Image(Dict),
}

/// Read `streams`, the decoded data of one content in order, with arrays and dictionaries nested up to `nesting` deep.
pub(crate) fn read_loosely(streams: &[&[u8]], nesting: usize) -> Vec<Loose> {
    let data = streams.join(&b'\r');
    let mut reader = Reader {
        data: &data,
        at: 0,
        nesting,
        given: 0,
    };
    let mut items = Vec::new();
    let mut operands = Vec::new();
    loop {
        match reader.step() {
            Step::Value(value) => operands.push(value),
            Step::Op(b"BI") => {
                let Some(dict) = reader.image() else {
                    return Vec::new();
                };
                operands.clear();
                items.push(Loose::Image(dict));
            }
            Step::Op(word) => {
                if word == b"ID" {
                    reader.skip_data();
                }
                items.push(Loose::Op(word.to_vec(), std::mem::take(&mut operands)));
            }
            Step::End => return items,
            Step::Damage => return Vec::new(),
        }
    }
}

/// What comes next in a content.
enum Step<'a> {
    Value(Object),
    Op(&'a [u8]),
    End,
    Damage,
}

#[derive(Clone, Copy)]
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    nesting: usize,
    /// The length the last inline image states, or 0.
    given: usize,
}

impl<'a> Reader<'a> {
    fn step(&mut self) -> Step<'a> {
        self.at = syntax::skip(self.data, self.at);
        let rest = self.data.get(self.at..).unwrap_or_default();
        let until = |end: Option<usize>| end.and_then(|end| rest.get(..end)).unwrap_or(rest);
        let word = match rest {
            [] | [b']', ..] => return Step::End,
            [b'[', ..] | [b'<', b'<', ..] => return self.value().map_or(Step::Damage, Step::Value),
            // Only a string that is never closed cannot be read, and it is the last thing there is.
            [b'(' | b'<' | b'/' | b'0'..=b'9' | b'+' | b'-' | b'.', ..] => {
                return self.value().map_or(Step::End, Step::Value);
            }
            [b'I', b'D', ..] => b"ID",
            [b'I', ..] => return Step::Damage,
            [b'n' | b't' | b'f' | b'B', ..] => {
                let word = until(rest.iter().position(|b| !syntax::is_regular(*b)));
                if matches!(word, b"null" | b"true" | b"false") {
                    return self.value().map_or(Step::End, Step::Value);
                }
                word
            }
            _ => {
                // `d0` and `d1` are the operators a digit is part of.
                let mut last = 0;
                until(rest.iter().position(|&b| {
                    let digit = b.is_ascii_digit() && !(last == b'd' && matches!(b, b'0' | b'1'));
                    last = b;
                    digit || syntax::is_white(b) || matches!(b, b'[' | b']' | b'<' | b'(' | b'/')
                }))
            }
        };
        self.at += word.len();
        Step::Op(word)
    }

    fn value(&mut self) -> Option<Object> {
        let mut parser = Parser::new(self.data, self.at, Mode::Content, self.nesting).lenient(true);
        let read = syntax::read(&mut parser, &mut Vec::new());
        self.at = parser.position();
        match read {
            Ok(Read::Value(value)) => Some(value),
            _ => None,
        }
    }

    /// An inline image from after its `BI`: its dictionary, with its data and `EI` passed over.
    fn image(&mut self) -> Option<Dict> {
        let mut dict = Dict::default();
        loop {
            match self.step() {
                Step::Value(Object {
                    value: Value::Name(key),
                    ..
                }) => match self.step() {
                    Step::Value(value) => dict.push(spelled_out(&key).to_vec(), value),
                    Step::Op(_) => {}
                    Step::End | Step::Damage => return None,
                },
                Step::Op(b"ID") => break,
                _ => return None,
            }
        }
        let given = dict.get(b"Length").and_then(Object::integer);
        self.given = given.and_then(|l| usize::try_from(l).ok()).unwrap_or(0);
        self.skip_data();
        Some(dict)
    }

    /// Pass over an inline image's data, from after `ID`: up to an `EI` with white space after it that an unknown
    /// operator does not follow, and not before as many bytes as the image states, `EI` included.
    fn skip_data(&mut self) {
        let start = self.at + usize::from(self.data.get(self.at).is_some_and(|b| syntax::is_white(*b)));
        let data = self.data.get(start..).unwrap_or_default();
        let mut ends = data
            .windows(3)
            .enumerate()
            .filter(|(_, w)| w.starts_with(b"EI") && w.last().is_some_and(|b| syntax::is_white(*b)))
            .map(|(at, _)| start + at + 2)
            .filter(|end| end - start >= self.given);
        let end = ends.find(|end| match (Self { at: *end, ..*self }).step() {
            Step::Op(word) => OPERATORS.contains(&word),
            Step::Damage => false,
            Step::Value(_) | Step::End => true,
        });
        self.at = end.unwrap_or(self.data.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is read, a word each: an operator with how many operands it has, or an image with how many entries.
    fn read(data: &str) -> String {
        let items = read_loosely(&[data.as_bytes()], 8);
        let shown = items.iter().map(|item| match item {
            Loose::Op(name, operands) => format!("{}/{}", String::from_utf8_lossy(name), operands.len()),
            Loose::Image(dict) => format!("image/{}", dict.entries().len()),
        });
        shown.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn stray_delimiters_and_digits_make_operators_of_their_own() {
        for (data, found) in [
            ("1 0 0 rg12 w", "rg/3 w/1"),
            ("0 g%c\n w", "g%c/1 w/0"),
            ("f%c\n w", "f/0 w/0"),
            ("12abc", "abc/1"),
            (") >> }a w", ")/0 >>/0 }a/0 w/0"),
            ("f) n(a)Tj", "f/0 )/0 n/0 Tj/1"),
            ("1 0 d0 d1x d01 w", "d0/2 d1x/0 d0/0 w/1"),
            ("true false null w true1", "w/3 true1/0"),
            ("5 0 R [5 0 R] 0 d", "R/2 d/2"),
            ("/P <</A foo /B 5 0 R>> BDC", "BDC/2"),
            ("1 w ] 2 w", "w/1"),
            ("1 w (never", "w/1"),
            ("1 w <41", "w/1"),
            ("w", "w/0"),
            ("", ""),
        ] {
            assert_eq!(read(data), found, "{data}");
        }
        let split = read_loosely(&[b"1 0 0 r", b"g"], 8);
        assert_eq!(split.len(), 2, "a token does not go on in the next stream");
    }

    #[test]
    fn damage_inside_a_value_leaves_nothing() {
        for data in [
            "[foo] 0 d",
            "[1 > 2] 0 d",
            "[1",
            "<< /A >> BDC",
            "<< 5 /A >> BDC",
            "[[[[[[[[[]]]]]]]]] 0 d",
            "Ix",
        ] {
            assert_eq!(read(&format!("1 w {data}")), "", "{data}");
        }
    }

    #[test]
    fn an_inline_image_ends_at_a_likely_ei() {
        for (data, found) in [
            ("BI /F /Nope ID ab EI Q", "image/1 Q/0"),
            ("BI ID a EI x EI 5 w", "image/0 w/1"),
            ("BI ID a EI Ix EI ) EI", "image/0"),
            ("BI ID a EI (b) Tj EI ", "image/0 Tj/1 EI/0"),
            ("BI /L 9 ID a EI bcd EI Q", "image/1 Q/0"),
            ("BI ID a EI", "image/0"),
            ("BI ID a", "image/0"),
            ("BI /H foo /W 1 ID a EI Q", "image/1 Q/0"),
            ("BI 5 ID a EI", ""),
            ("BI /W", ""),
            ("BI /W [foo] ID a EI", ""),
            ("BI /W 1 Q", ""),
            ("ID a EI Q", "ID/0 Q/0"),
        ] {
            assert_eq!(read(data), found, "{data}");
        }
    }
}

//! The JavaScript subset the veraPDF profiles write their tests in, with JavaScript's loose equality and coercions.

use regex::Regex;

/// A value a property or an expression has.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Val {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    List(Vec<String>),
}

impl From<bool> for Val {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

impl From<f64> for Val {
    fn from(n: f64) -> Self {
        Self::Num(n)
    }
}

impl From<i64> for Val {
    #[expect(clippy::cast_precision_loss, reason = "JavaScript numbers are doubles")]
    fn from(n: i64) -> Self {
        Self::Num(n as f64)
    }
}

impl From<usize> for Val {
    #[expect(clippy::cast_precision_loss, reason = "JavaScript numbers are doubles")]
    fn from(n: usize) -> Self {
        Self::Num(n as f64)
    }
}

impl From<&str> for Val {
    fn from(s: &str) -> Self {
        Self::Str(s.to_owned())
    }
}

impl From<String> for Val {
    fn from(s: String) -> Self {
        Self::Str(s)
    }
}

impl<T: Into<Val>> From<Option<T>> for Val {
    fn from(o: Option<T>) -> Self {
        o.map_or(Self::Null, Into::into)
    }
}

impl Val {
    pub(crate) fn truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Num(n) => *n != 0.0 && !n.is_nan(),
            Self::Str(s) => !s.is_empty(),
            Self::List(_) => true,
        }
    }

    fn number(&self) -> f64 {
        match self {
            Self::Null => 0.0,
            Self::Bool(b) => f64::from(u8::from(*b)),
            Self::Num(n) => *n,
            Self::Str(s) if s.trim().is_empty() => 0.0,
            Self::Str(s) => s.trim().parse().unwrap_or(f64::NAN),
            Self::List(_) => f64::NAN,
        }
    }

    /// `==`.
    #[expect(clippy::float_cmp, reason = "JavaScript compares numbers exactly")]
    pub(crate) fn equals(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, _) | (_, Self::Null) => self == other,
            (Self::Str(a), Self::Str(b)) => a == b,
            _ => self.number() == other.number(),
        }
    }

    /// The value as an error message shows it: nothing and `null` are quoted, so they are not read as words.
    pub(crate) fn shown(&self) -> String {
        match self {
            Self::Null => "null".to_owned(),
            Self::Bool(b) => b.to_string(),
            Self::Num(n) => n.to_string(),
            Self::Str(s) if s.is_empty() || s == "null" => format!("\"{s}\""),
            Self::Str(s) => s.clone(),
            Self::List(items) => items.join(","),
        }
    }

    fn length(&self) -> Self {
        match self {
            Self::Str(s) => s.encode_utf16().count().into(),
            Self::List(items) => items.len().into(),
            _ => Self::Null,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    Or,
    And,
    BitAnd,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Sub,
    Add,
    Rem,
}

/// The binary operators, longest spelling first where one starts another, with their JavaScript precedence.
const OPS: [(&str, Op, u8); 12] = [
    ("||", Op::Or, 1),
    ("&&", Op::And, 2),
    ("&", Op::BitAnd, 3),
    ("==", Op::Eq, 4),
    ("!=", Op::Ne, 4),
    ("<=", Op::Le, 5),
    (">=", Op::Ge, 5),
    ("<", Op::Lt, 5),
    (">", Op::Gt, 5),
    ("-", Op::Sub, 6),
    ("+", Op::Add, 6),
    ("%", Op::Rem, 7),
];

/// A parsed test.
#[derive(Debug)]
pub(crate) enum Expr {
    Lit(Val),
    Name(String),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Abs(Box<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
    Choice(Box<Expr>, Box<Expr>, Box<Expr>),
    Length(Box<Expr>),
    /// `/re/.test(x)`
    Test(Regex, Box<Expr>),
    /// `x.search(/re/)`
    Search(Box<Expr>, Regex),
    /// `x.indexOf(y)`
    IndexOf(Box<Expr>, Box<Expr>),
    /// `x.split('c')`
    Split(Box<Expr>, String),
    /// `x.filter(name => test)`
    Filter(Box<Expr>, String, Box<Expr>),
}

/// What a name stands for: a property or a variable; `None` when the model does not have it.
pub(crate) type Names<'a> = dyn Fn(&str) -> Option<Val> + 'a;

impl Expr {
    /// Parse `text`, or `None` when it uses something this subset does not have.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut reader = Reader { rest: text };
        let expr = reader.choice()?;
        reader.rest.trim().is_empty().then_some(expr)
    }

    /// The value, or the first name it needed that `names` does not know.
    pub(crate) fn eval(&self, names: &Names<'_>) -> Result<Val, String> {
        Ok(match self {
            Self::Lit(v) => v.clone(),
            Self::Name(n) => names(n).ok_or_else(|| n.clone())?,
            Self::Not(e) => (!e.eval(names)?.truthy()).into(),
            Self::Neg(e) => (-e.eval(names)?.number()).into(),
            Self::Abs(e) => e.eval(names)?.number().abs().into(),
            Self::Binary(op, a, b) => binary(*op, a, b, names)?,
            Self::Choice(test, yes, no) => if test.eval(names)?.truthy() { yes } else { no }.eval(names)?,
            Self::Length(e) => e.eval(names)?.length(),
            Self::Test(re, e) => re.is_match(&e.eval(names)?.shown_plain()).into(),
            Self::Search(e, re) => position(re.find(&e.eval(names)?.shown_plain()).map(|m| m.start())),
            Self::IndexOf(e, what) => {
                let (text, what) = (e.eval(names)?.shown_plain(), what.eval(names)?.shown_plain());
                position(text.find(&what))
            }
            Self::Split(e, by) => Val::List(
                e.eval(names)?
                    .shown_plain()
                    .split(by.as_str())
                    .map(str::to_owned)
                    .collect(),
            ),
            Self::Filter(e, name, test) => {
                let mut kept = Vec::new();
                if let Val::List(items) = e.eval(names)? {
                    for item in items {
                        let here = |n: &str| {
                            if n == name {
                                Some(Val::Str(item.clone()))
                            } else {
                                names(n)
                            }
                        };
                        if test.eval(&here)?.truthy() {
                            kept.push(item);
                        }
                    }
                }
                Val::List(kept)
            }
        })
    }
}

impl Val {
    /// The value as JavaScript turns it into a string.
    fn shown_plain(&self) -> String {
        match self {
            Self::Str(s) => s.clone(),
            other => other.shown(),
        }
    }
}

/// An index as `search` and `indexOf` give it: -1 for none. The profiles only compare it with 0 and -1, so a byte
/// offset serves.
fn position(at: Option<usize>) -> Val {
    at.map_or(Val::Num(-1.0), Val::from)
}

fn binary(op: Op, a: &Expr, b: &Expr, names: &Names<'_>) -> Result<Val, String> {
    let left = a.eval(names)?;
    match op {
        Op::Or if left.truthy() => return Ok(left),
        Op::And if !left.truthy() => return Ok(left),
        _ => {}
    }
    let right = b.eval(names)?;
    let (x, y) = (left.number(), right.number());
    // Both strings would compare as text; no profile orders strings.
    Ok(match op {
        Op::Or | Op::And => right,
        Op::Eq => left.equals(&right).into(),
        Op::Ne => (!left.equals(&right)).into(),
        Op::Lt => (x < y).into(),
        Op::Le => (x <= y).into(),
        Op::Gt => (x > y).into(),
        Op::Ge => (x >= y).into(),
        Op::Sub => (x - y).into(),
        // No profile adds strings.
        Op::Add => (x + y).into(),
        Op::Rem => (x % y).into(),
        #[expect(clippy::cast_possible_truncation, reason = "JavaScript's & works on 32-bit integers")]
        Op::BitAnd => f64::from((x as i64 as i32) & (y as i64 as i32)).into(),
    })
}

struct Reader<'a> {
    rest: &'a str,
}

impl Reader<'_> {
    fn take(&mut self, token: &str) -> bool {
        self.rest = self.rest.trim_start();
        let found = self.rest.strip_prefix(token);
        self.rest = found.unwrap_or(self.rest);
        found.is_some()
    }

    fn need(&mut self, token: &str) -> Option<()> {
        self.take(token).then_some(())
    }

    fn choice(&mut self) -> Option<Expr> {
        let test = self.operators(0)?;
        if !self.take("?") {
            return Some(test);
        }
        let yes = self.choice()?;
        self.need(":")?;
        Some(Expr::Choice(Box::new(test), Box::new(yes), Box::new(self.choice()?)))
    }

    /// Operators binding tighter than `above`, all left-associative.
    fn operators(&mut self, above: u8) -> Option<Expr> {
        let mut left = self.unary()?;
        loop {
            self.rest = self.rest.trim_start();
            let next = OPS.iter().find(|(text, _, _)| self.rest.starts_with(text));
            let Some((text, op, level)) = next.filter(|(_, _, level)| *level > above) else {
                return Some(left);
            };
            self.take(text);
            left = Expr::Binary(*op, Box::new(left), Box::new(self.operators(*level)?));
        }
    }

    fn unary(&mut self) -> Option<Expr> {
        if self.take("!") {
            return Some(Expr::Not(Box::new(self.unary()?)));
        }
        if self.take("-") {
            return Some(Expr::Neg(Box::new(self.unary()?)));
        }
        let mut value = self.primary()?;
        while self.take(".") {
            value = self.member(value)?;
        }
        Some(value)
    }

    fn member(&mut self, of: Expr) -> Option<Expr> {
        let of = Box::new(of);
        let name = self.word();
        if name == "length" {
            if self.take("(") {
                self.need(")")?;
            }
            return Some(Expr::Length(of));
        }
        self.need("(")?;
        let made = match name.as_str() {
            "search" => Expr::Search(of, self.regex()?),
            "indexOf" => Expr::IndexOf(of, Box::new(self.choice()?)),
            "split" => Expr::Split(of, self.text()?),
            "filter" => {
                self.rest = self.rest.trim_start();
                let name = self.word();
                self.need("=>")?;
                Expr::Filter(of, name, Box::new(self.choice()?))
            }
            _ => return None,
        };
        self.need(")")?;
        Some(made)
    }

    fn primary(&mut self) -> Option<Expr> {
        if self.take("(") {
            let inner = self.choice()?;
            self.need(")")?;
            return Some(inner);
        }
        if self.take("Math.abs(") {
            let inner = self.choice()?;
            self.need(")")?;
            return Some(Expr::Abs(Box::new(inner)));
        }
        match self.rest.chars().next()? {
            '\'' | '"' => Some(Expr::Lit(self.text()?.into())),
            '/' => {
                let re = self.regex()?;
                self.need(".test(")?;
                let of = self.choice()?;
                self.need(")")?;
                Some(Expr::Test(re, Box::new(of)))
            }
            '0'..='9' => self.number(),
            _ => Some(match self.word().as_str() {
                "" => return None,
                "true" => Expr::Lit(true.into()),
                "false" => Expr::Lit(false.into()),
                "null" => Expr::Lit(Val::Null),
                name => Expr::Name(name.to_owned()),
            }),
        }
    }

    fn word(&mut self) -> String {
        let end = self.rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        let (word, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        self.rest = rest;
        word.to_owned()
    }

    fn number(&mut self) -> Option<Expr> {
        let mut last = ' ';
        let end = self.rest.find(|c: char| {
            let exponent = last == 'e' && (c == '+' || c == '-');
            last = c;
            !(c.is_ascii_digit() || c == '.' || c == 'e' || exponent)
        });
        let (number, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        self.rest = rest;
        number.parse::<f64>().ok().map(|n| Expr::Lit(n.into()))
    }

    /// A quoted string, with the `\uXXXX` escapes the profiles use.
    fn text(&mut self) -> Option<String> {
        self.rest = self.rest.trim_start();
        let (raw, rest) = match self.rest.strip_prefix('"') {
            Some(body) => body.split_once('"')?,
            None => self.rest.strip_prefix('\'')?.split_once('\'')?,
        };
        self.rest = rest;
        let mut parts = raw.split("\\u");
        let mut out = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            let (code, rest) = part.split_at_checked(4)?;
            out.push(char::from_u32(u32::from_str_radix(code, 16).ok()?)?);
            out.push_str(rest);
        }
        Some(out)
    }

    fn regex(&mut self) -> Option<Regex> {
        self.rest = self.rest.trim_start();
        let body = self.rest.strip_prefix('/')?;
        let mut escaped = false;
        let (pattern, rest) = body.split_once(|c| {
            let end = c == '/' && !escaped;
            escaped = c == '\\' && !escaped;
            end
        })?;
        self.rest = rest;
        // JavaScript's \d and \w are ASCII. An escaped / is a plain one, and a lone - at the edge of a class is literal in both.
        Regex::new(
            &pattern
                .replace("\\d", "[0-9]")
                .replace("\\w", "0-9A-Za-z_")
                .replace("\\/", "/"),
        )
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(text: &str) -> Result<Val, String> {
        Expr::parse(text).unwrap().eval(&|name| match name {
            "none" => Some(Val::Null),
            "yes" => Some(true.into()),
            "two" => Some(2.0.into()),
            "word" => Some("Größe 12".into()),
            "empty" => Some("".into()),
            _ => None,
        })
    }

    #[test]
    fn expressions_mean_what_they_mean_in_javascript() {
        for (text, shown) in [
            ("none || word", "Größe 12"),
            ("none && word", "null"),
            ("two && 'x'", "x"),
            ("empty", "\"\""),
            ("'null'", "\"null\""),
            ("!none", "true"),
            ("!two", "false"),
            ("!empty", "true"),
            ("!''.split(',')", "false"),
            ("none == null", "true"),
            ("none == false", "false"),
            ("yes == 1", "true"),
            ("'2' == two", "true"),
            ("'x' == two", "false"),
            ("empty == 0", "true"),
            ("word != 'x'", "true"),
            ("none < 1", "true"),
            ("two <= 2 && two >= 2", "true"),
            ("two > 2", "false"),
            ("7 & 2", "2"),
            ("7 - 2 - 1", "4"),
            ("7 - 2 + 1", "6"),
            ("7 % 4", "3"),
            ("-two", "-2"),
            ("Math.abs(two - 1.2e1)", "10"),
            ("two == 2 ? 'a' : 'b'", "a"),
            ("none ? 'a' : 'b'", "b"),
            ("word.length()", "8"),
            ("word.length == 8", "true"),
            ("two.length", "null"),
            ("'a,b,a'.split(',')", "a,b,a"),
            ("'a,b,a'.split(',').length", "3"),
            ("'a,b,a'.split(',') == 1", "false"),
            ("'a,b,a'.split(',').filter(p => p != 'b' && yes)", "a,a"),
            ("two.filter(p => p)", ""),
            (r"/^[\w-]+\/\d$/.test('a-b/1')", "true"),
            (r"/2/.test(two)", "true"),
            (r"word.search(/\d/)", "8"),
            ("word.search(/x/)", "-1"),
            ("word.indexOf('12')", "8"),
            (r#""\u0041b""#, "Ab"),
        ] {
            assert_eq!(eval(text).unwrap().shown(), shown, "{text}");
        }
    }

    #[test]
    fn a_name_the_model_does_not_have_is_named() {
        for text in [
            "gone",
            "!gone",
            "-gone",
            "Math.abs(gone)",
            "gone || yes",
            "yes && gone",
            "gone ? 1 : 2",
            "yes ? gone : 2",
            "gone.length",
            "/a/.test(gone)",
            "gone.search(/a/)",
            "gone.indexOf('a')",
            "word.indexOf(gone)",
            "gone.split('a')",
            "gone.filter(p => p)",
            "word.split(' ').filter(p => gone)",
        ] {
            assert_eq!(eval(text), Err("gone".to_owned()), "{text}");
        }
        assert_eq!(
            eval("yes || gone"),
            Ok(true.into()),
            "what is not needed is not asked for"
        );
    }

    #[test]
    fn what_the_subset_does_not_have_is_refused() {
        for text in [
            "",
            "a b",
            "(a",
            "(",
            "!",
            "-",
            "a ==",
            "a ? b",
            "a ?",
            "a ? b :",
            "a.length(",
            "a.trim",
            "a.trim()",
            "a.search('x')",
            "a.search(/x/",
            "a.search(/x",
            "a.search(/(/)",
            "a.indexOf()",
            "a.split(x)",
            "a.filter(p)",
            "a.filter(p => )",
            "Math.abs()",
            "Math.abs(a",
            "'a",
            "\"a",
            "'\\u00'",
            "'\\uzzzz'",
            "'\\ud800'",
            "/a/.exec(b)",
            "/a/.test()",
            "/a/.test(b",
            "1.2.3",
            "/a",
        ] {
            assert!(Expr::parse(text).is_none(), "{text}");
        }
    }
}

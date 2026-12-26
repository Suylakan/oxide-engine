//! ECMAScript tokenizer. The parser drives it one token at a time, because
//! whether `/` starts a regular expression depends on the grammar position.

use std::rc::Rc;

use super::value::Key;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Eof,
    /// Identifier or keyword. `escaped` identifiers never act as keywords.
    Ident(Key),
    Private(Key),
    Num(f64),
    BigInt(Rc<str>),
    /// String contents as UTF-16, so lone surrogates survive.
    Str(Rc<[u16]>),
    /// One template chunk: cooked text (`None` when it has an invalid escape), raw text, is-last.
    Template(Option<Rc<[u16]>>, Rc<[u16]>, bool),
    Regex(Rc<str>, Rc<str>),
    /// Operator or punctuation, as its packed ASCII bytes (see `p`).
    P(u32),
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub start: usize,
    pub end: usize,
    /// A line terminator precedes the token (drives semicolon insertion).
    pub nl: bool,
    pub escaped: bool,
}

#[derive(Debug, Clone)]
pub struct SyntaxError {
    pub msg: String,
    pub pos: usize,
}

type Res<T> = Result<T, SyntaxError>;

pub struct Lexer<'a> {
    pub src: &'a str,
    b: &'a [u8],
    pub pos: usize,
}

/// Packs an operator of up to four characters into an integer.
#[inline(always)]
pub const fn p(s: &str) -> u32 {
    let b = s.as_bytes();
    let (mut v, mut i) = (0, 0);
    while i < b.len() {
        v = v << 8 | b[i] as u32;
        i += 1;
    }
    v
}

/// Length of the longest operator at the start of `b` (0 if none).
fn punct_len(b: [u8; 4]) -> usize {
    let [a, x, y, z] = b;
    match a {
        b'{' | b'}' | b'(' | b')' | b'[' | b']' | b';' | b',' | b'~' | b':' | b'@' => 1,
        b'.' => if x == b'.' && y == b'.' { 3 } else { 1 },
        b'?' => match (x, y) {
            (b'?', b'=') => 3,
            (b'?', _) => 2,
            // `a?.5:b` is a conditional, not optional chaining.
            (b'.', y) if !y.is_ascii_digit() => 2,
            _ => 1,
        },
        b'=' | b'!' => if x == b'=' { if y == b'=' { 3 } else { 2 } } else if a == b'=' && x == b'>' { 2 } else { 1 },
        b'+' | b'-' => if x == a || x == b'=' { 2 } else { 1 },
        b'/' | b'%' | b'^' => if x == b'=' { 2 } else { 1 },
        b'*' | b'&' | b'|' | b'<' => if x == a { if y == b'=' { 3 } else { 2 } } else if x == b'=' { 2 } else { 1 },
        b'>' => match (x, y, z) {
            (b'>', b'>', b'=') => 4,
            (b'>', b'>' | b'=', _) => 3,
            (b'>' | b'=', _, _) => 2,
            _ => 1,
        },
        _ => 0,
    }
}

pub fn is_id_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '$' || c == '_' || (!c.is_ascii() && (c.is_alphabetic() || matches!(c, '\u{2118}' | '\u{212e}' | '\u{309b}' | '\u{309c}')))
}
pub fn is_id_part(c: char) -> bool {
    is_id_start(c) || c.is_ascii_digit() || (!c.is_ascii() && (c.is_alphanumeric() || matches!(c, '\u{b7}' | '\u{387}' | '\u{1369}'..='\u{1371}' | '\u{19da}' | '\u{200c}' | '\u{200d}' | '\u{300}'..='\u{36f}')))
}
fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn push_char(out: &mut Vec<u16>, c: char) {
    out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
}

/// Code points above the BMP become a surrogate pair; lone surrogates pass through.
fn push_code(out: &mut Vec<u16>, c: u32) {
    if c >= 0x10000 {
        out.push(0xd800 + ((c - 0x10000) >> 10) as u16);
        out.push(0xdc00 + ((c - 0x10000) & 0x3ff) as u16);
    } else {
        out.push(c as u16);
    }
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        let mut l = Lexer { src, b: src.as_bytes(), pos: 0 };
        if src.starts_with("#!") {
            l.skip_line();
        }
        l
    }

    fn err<T>(&self, msg: &str) -> Res<T> {
        Err(SyntaxError { msg: msg.into(), pos: self.pos })
    }
    fn at(&self, o: usize) -> u8 {
        self.b.get(self.pos + o).copied().unwrap_or(0)
    }
    fn ch(&self) -> Option<char> {
        if let Some(&c) = self.b.get(self.pos).filter(|c| c.is_ascii()) {
            return Some(c as char);
        }
        self.src[self.pos..].chars().next()
    }
    fn skip_line(&mut self) {
        while let Some(c) = self.ch() {
            if is_line_end(c) {
                break;
            }
            self.pos += c.len_utf8();
        }
    }

    /// Skips whitespace and comments; true when a line terminator was crossed.
    fn skip_space(&mut self) -> Res<bool> {
        let mut nl = false;
        while let Some(c) = self.ch() {
            match c {
                '/' if self.at(1) == b'/' => self.skip_line(),
                '/' if self.at(1) == b'*' => {
                    let Some(e) = self.src[self.pos + 2..].find("*/") else { return self.err("Unterminated comment") };
                    let body = &self.src[self.pos + 2..self.pos + 2 + e];
                    nl |= body.contains(is_line_end);
                    self.pos += e + 4;
                }
                '<' if self.src[self.pos..].starts_with("<!--") => self.skip_line(),
                '-' if (nl || self.pos == 0) && self.src[self.pos..].starts_with("-->") => self.skip_line(),
                c if is_line_end(c) => {
                    nl = true;
                    self.pos += c.len_utf8();
                }
                c if c.is_whitespace() || c == '\u{feff}' => self.pos += c.len_utf8(),
                _ => break,
            }
        }
        Ok(nl)
    }

    /// Reads the next token. `regex` tells whether `/` may start a regular expression here.
    pub fn next(&mut self, regex: bool) -> Res<Token> {
        let nl = self.skip_space()?;
        let start = self.pos;
        let mut escaped = false;
        let tok = match self.ch() {
            None => Tok::Eof,
            Some(c) if is_id_start(c) || c == '\\' => {
                let (s, e) = self.ident()?;
                escaped = e;
                Tok::Ident(s)
            }
            Some('#') => {
                self.pos += 1;
                Tok::Private(self.ident()?.0)
            }
            Some(c) if c.is_ascii_digit() || (c == '.' && self.at(1).is_ascii_digit()) => self.number()?,
            Some(q @ ('"' | '\'')) => self.string(q)?,
            Some('`') => {
                self.pos += 1;
                self.template()?
            }
            Some('/') if regex => self.regex()?,
            Some(_) => {
                let n = punct_len([self.at(0), self.at(1), self.at(2), self.at(3)]);
                if n == 0 {
                    return self.err("Invalid or unexpected token");
                }
                let v = p(&self.src[self.pos..self.pos + n]);
                self.pos += n;
                Tok::P(v)
            }
        };
        Ok(Token { tok, start, end: self.pos, nl, escaped })
    }

    fn ident(&mut self) -> Res<(Key, bool)> {
        let st = self.pos;
        while let Some(c) = self.ch().filter(|c| is_id_part(*c)) {
            self.pos += c.len_utf8();
        }
        if self.at(0) != b'\\' {
            if st == self.pos {
                return self.err("Invalid or unexpected token");
            }
            return Ok((Key::ident(&self.src[st..self.pos]), false));
        }
        let mut s = self.src[st..self.pos].to_string();
        while let Some(c) = self.ch() {
            let c = if c == '\\' {
                self.pos += 1;
                if self.at(0) != b'u' {
                    return self.err("Invalid Unicode escape sequence");
                }
                self.pos += 1;
                match self.unicode_escape().and_then(char::from_u32) {
                    Some(c) if is_id_part(c) => c,
                    _ => return self.err("Invalid Unicode escape sequence"),
                }
            } else if is_id_part(c) {
                self.pos += c.len_utf8();
                c
            } else {
                break;
            };
            s.push(c);
        }
        Ok((Key::ident(&s), true))
    }

    /// `XXXX` or `{X...}` after `\u`.
    fn unicode_escape(&mut self) -> Option<u32> {
        if self.at(0) == b'{' {
            let e = self.src[self.pos..].find('}')?;
            let v = u32::from_str_radix(&self.src[self.pos + 1..self.pos + e], 16).ok().filter(|v| *v <= 0x10ffff)?;
            self.pos += e + 1;
            return Some(v);
        }
        self.hex(4)
    }
    fn hex(&mut self, n: usize) -> Option<u32> {
        let s = self.src.get(self.pos..self.pos + n)?;
        if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.pos += n;
        u32::from_str_radix(s, 16).ok()
    }

    fn digits(&mut self, radix: u32) -> String {
        let mut s = String::new();
        while (self.at(0) as char).is_digit(radix) || (self.at(0) == b'_' && !s.is_empty()) {
            if self.at(0) != b'_' {
                s.push(self.at(0) as char);
            }
            self.pos += 1;
        }
        s
    }

    fn number(&mut self) -> Res<Tok> {
        let radix = match (self.at(0), self.at(1) | 0x20) {
            (b'0', b'x') => 16,
            (b'0', b'o') => 8,
            (b'0', b'b') => 2,
            _ => 10,
        };
        let tok = if radix != 10 {
            self.pos += 2;
            let s = self.digits(radix);
            if s.is_empty() {
                return self.err("Invalid or unexpected token");
            }
            if self.at(0) == b'n' {
                self.pos += 1;
                let p = match radix {
                    16 => "0x",
                    8 => "0o",
                    _ => "0b",
                };
                Tok::BigInt(format!("{p}{s}").into())
            } else {
                Tok::Num(s.chars().fold(0.0, |a, c| a * radix as f64 + c.to_digit(radix).unwrap() as f64))
            }
        } else {
            let mut s = self.digits(10);
            let legacy = s.len() > 1 && s.starts_with('0') && s.bytes().all(|b| b < b'8');
            if self.at(0) == b'n' {
                self.pos += 1;
                Tok::BigInt(s.into())
            } else if legacy {
                Tok::Num(s.bytes().fold(0.0, |a, b| a * 8.0 + (b - b'0') as f64))
            } else {
                if self.at(0) == b'.' {
                    self.pos += 1;
                    s.push('.');
                    s.push_str(&self.digits(10));
                }
                if self.at(0) | 0x20 == b'e' {
                    let sign = matches!(self.at(1), b'+' | b'-') as usize;
                    if !self.at(1 + sign).is_ascii_digit() {
                        return self.err("Invalid or unexpected token");
                    }
                    s.push_str(&self.src[self.pos..self.pos + 1 + sign]);
                    self.pos += 1 + sign;
                    s.push_str(&self.digits(10));
                }
                Tok::Num(s.parse().unwrap_or(f64::NAN))
            }
        };
        if self.ch().is_some_and(is_id_part) {
            return self.err("Identifier directly after number");
        }
        Ok(tok)
    }

    /// Escape sequence after the backslash. `Ok(false)` marks an invalid one.
    fn escape(&mut self, out: &mut Vec<u16>, template: bool) -> bool {
        let Some(c) = self.ch() else { return false };
        self.pos += c.len_utf8();
        match c {
            'n' => out.push(10),
            't' => out.push(9),
            'r' => out.push(13),
            'b' => out.push(8),
            'f' => out.push(12),
            'v' => out.push(11),
            '\r' => {
                if self.at(0) == b'\n' {
                    self.pos += 1;
                }
            }
            c if is_line_end(c) => {}
            'x' => match self.hex(2) {
                Some(v) => out.push(v as u16),
                None => return false,
            },
            'u' => match self.unicode_escape() {
                Some(v) => push_code(out, v),
                None => return false,
            },
            '0'..='7' => {
                if template {
                    if c != '0' || self.at(0).is_ascii_digit() {
                        return false;
                    }
                    out.push(0);
                    return true;
                }
                let mut v = c as u32 - 48;
                for _ in 0..2 {
                    let d = self.at(0);
                    if !(b'0'..=b'7').contains(&d) || v * 8 + (d - b'0') as u32 > 255 {
                        break;
                    }
                    v = v * 8 + (d - b'0') as u32;
                    self.pos += 1;
                }
                out.push(v as u16);
            }
            '8' | '9' if template => return false,
            c => push_char(out, c),
        }
        true
    }

    fn string(&mut self, q: char) -> Res<Tok> {
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            match self.ch() {
                Some(c) if c == q => {
                    self.pos += 1;
                    return Ok(Tok::Str(out.into()));
                }
                Some('\\') => {
                    self.pos += 1;
                    if !self.escape(&mut out, false) {
                        return self.err("Invalid escape sequence");
                    }
                }
                None | Some('\n' | '\r') => return self.err("Invalid or unexpected token"),
                Some(c) => {
                    self.pos += c.len_utf8();
                    push_char(&mut out, c);
                }
            }
        }
    }

    /// Reads a template chunk; called after "`" or the `}` closing a substitution.
    pub fn template(&mut self) -> Res<Tok> {
        let (mut cooked, mut raw, mut valid) = (Vec::new(), Vec::new(), true);
        loop {
            let Some(c) = self.ch() else { return self.err("Unterminated template literal") };
            let last = c == '`';
            if last || (c == '$' && self.at(1) == b'{') {
                self.pos += if last { 1 } else { 2 };
                return Ok(Tok::Template(valid.then(|| cooked.into()), raw.into(), last));
            }
            self.pos += c.len_utf8();
            match c {
                '\\' => {
                    let st = self.pos;
                    valid &= self.escape(&mut cooked, true);
                    raw.push(b'\\' as u16);
                    raw.extend(self.src[st..self.pos].replace("\r\n", "\n").replace('\r', "\n").encode_utf16());
                }
                '\r' => {
                    // Line endings are normalized to LF in both forms.
                    if self.at(0) == b'\n' {
                        self.pos += 1;
                    }
                    cooked.push(10);
                    raw.push(10);
                }
                c => {
                    push_char(&mut cooked, c);
                    push_char(&mut raw, c);
                }
            }
        }
    }

    fn regex(&mut self) -> Res<Tok> {
        self.pos += 1;
        let st = self.pos;
        let mut class = false;
        loop {
            match self.ch() {
                Some('/') if !class => break,
                Some('[') => class = true,
                Some(']') => class = false,
                Some('\\') => self.pos += 1,
                _ => {}
            }
            match self.ch() {
                Some(c) if !is_line_end(c) => self.pos += c.len_utf8(),
                _ => return self.err("Invalid regular expression: missing /"),
            }
        }
        let body = &self.src[st..self.pos];
        self.pos += 1;
        let f = self.pos;
        while let Some(c) = self.ch().filter(|c| is_id_part(*c)) {
            self.pos += c.len_utf8();
        }
        Ok(Tok::Regex(body.into(), self.src[f..self.pos].into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(src: &str) -> Vec<Tok> {
        let mut l = Lexer::new(src);
        let mut out = Vec::new();
        loop {
            // Good enough for tests: a regex may follow anything but an operand.
            let re = !matches!(out.last(), Some(Tok::Ident(_) | Tok::Num(_)));
            match l.next(re).unwrap().tok {
                Tok::Eof => return out,
                t => out.push(t),
            }
        }
    }
    fn s(t: &str) -> Rc<[u16]> {
        t.encode_utf16().collect::<Vec<_>>().into()
    }

    #[test]
    fn numbers() {
        let n = |v| Tok::Num(v);
        assert_eq!(all("0x1F 0b101 0o17 017 1_000.5e-1 .5 5."), [n(31.0), n(5.0), n(15.0), n(15.0), n(100.05), n(0.5), n(5.0)]);
        assert_eq!(all("12n"), [Tok::BigInt("12".into())]);
        assert!(Lexer::new("3px").next(true).is_err());
    }

    #[test]
    fn strings_and_templates() {
        assert_eq!(all(r"'a\x41\u{1F600}\
b\101'"), [Tok::Str(s("aA😀bA"))]);
        assert_eq!(all(r"'\ud800'"), [Tok::Str(vec![0xd800].into())]);
        let mut l = Lexer::new(r"`a\n${x}\u`");
        assert_eq!(l.next(true).unwrap().tok, Tok::Template(Some(s("a\n")), s(r"a\n"), false));
        assert_eq!(l.next(true).unwrap().tok, Tok::Ident(Key::new("x")));
        assert_eq!(l.next(true).unwrap().tok, Tok::P(p("}")));
        assert_eq!(l.template().unwrap(), Tok::Template(None, s(r"\u"), true));
    }

    #[test]
    fn regex_division_and_punctuation() {
        assert_eq!(all(r"a / b / /[/\]]\//gi"), [Tok::Ident(Key::new("a")), Tok::P(p("/")), Tok::Ident(Key::new("b")), Tok::P(p("/")), Tok::Regex(r"[/\]]\/".into(), "gi".into())]);
        assert_eq!(all("a?.5:b?.c"), [Tok::Ident(Key::new("a")), Tok::P(p("?")), Tok::Num(0.5), Tok::P(p(":")), Tok::Ident(Key::new("b")), Tok::P(p("?.")), Tok::Ident(Key::new("c"))]);
        assert_eq!(all("x>>>=1"), [Tok::Ident(Key::new("x")), Tok::P(p(">>>=")), Tok::Num(1.0)]);
    }

    #[test]
    fn comments_and_newlines() {
        let mut l = Lexer::new("a /* x\n */ b // c\n c \\u0061b");
        assert!(!l.next(true).unwrap().nl);
        assert!(l.next(true).unwrap().nl);
        assert!(l.next(true).unwrap().nl);
        let t = l.next(true).unwrap();
        assert_eq!((t.tok, t.escaped), (Tok::Ident(Key::new("ab")), true));
    }
}

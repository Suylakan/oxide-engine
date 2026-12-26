//! Regular expressions: pattern parser, compiler and a backtracking matcher
//! with an explicit stack.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::value::{JsStr, View};

pub struct RegExp {
    pub source: JsStr,
    pub flags: String,
    pub prog: Rc<Prog>,
}

pub struct Prog {
    ops: Vec<I>,
    classes: Vec<Class>,
    pub ncaps: usize,
    nregs: usize,
    pub names: Vec<(String, usize)>,
    icase: bool,
    multiline: bool,
    unicode: bool,
    /// ASCII characters a match can start with; `None` when it can be empty.
    first: Option<[bool; 129]>,
}

#[derive(Debug, Clone, Copy)]
enum I {
    Char(u32),
    /// Any character; the flag includes line terminators.
    Any(bool),
    Class(u32),
    /// Tries the first target, then the second.
    Split(u32, u32),
    Jmp(u32),
    Save(u32),
    ClearCaps(u32, u32),
    Bol,
    Eol,
    Word(bool),
    BackRef(u32),
    /// Switches the matching direction.
    Dir(bool),
    /// ahead?, negated?, continuation
    Look(bool, u32),
    LookEnd,
    SetReg(u32, u32),
    MarkPos(u32),
    /// Fails when no progress was made since `MarkPos`.
    Progress(u32),
    /// counter, min, max, body start; falls through when finished.
    Loop(u32, u32, u32, u32, bool),
    /// Single-character loop: min, max, greedy. The matcher is the next instruction.
    Repeat(u32, u32, bool),
    Match,
}

#[derive(Debug, Clone)]
enum Node {
    Empty,
    Char(u32),
    Any,
    Class(Class),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Group(Box<Node>, usize),
    Repeat { node: Box<Node>, min: u32, max: u32, greedy: bool, caps: (usize, usize) },
    Bol,
    Eol,
    Word(bool),
    BackRef(usize),
    NamedRef(String),
    Look { node: Box<Node>, ahead: bool, neg: bool },
}

#[derive(Debug, Clone, Default)]
struct Class {
    neg: bool,
    items: Vec<Item>,
    /// `&&` and `--` operands.
    and: Vec<(bool, Class)>,
    ascii: u128,
}
#[derive(Debug, Clone)]
enum Item {
    Range(u32, u32),
    Digit(bool),
    Word(bool),
    Space(bool),
    Prop(Prop, bool),
    Nested(Class),
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum Prop {
    Any,
    Ascii,
    Ranges(&'static [(u32, u32)]),
}

fn is_word(c: u32) -> bool {
    c < 128 && ((c as u8).is_ascii_alphanumeric() || c == b'_' as u32)
}
fn is_newline(c: u32) -> bool {
    matches!(c, 10 | 13 | 0x2028 | 0x2029)
}
fn ch(c: u32) -> char {
    char::from_u32(c).unwrap_or('\0')
}
fn fold(c: u32) -> u32 {
    if c < 128 {
        return (c as u8).to_ascii_uppercase() as u32;
    }
    let Some(x) = char::from_u32(c) else { return c };
    let mut u = x.to_uppercase();
    match (u.next(), u.next()) {
        (Some(y), None) if y as u32 >= 128 => y as u32,
        _ => c,
    }
}
/// Code points with a property, from a table generated out of the Unicode character database:
/// name and short name (prefixed with g, b or s for category, binary property and script),
/// then its ranges and its script extension ranges as variable-length deltas.
fn property(name: &str, ext: bool) -> Option<Vec<(u32, u32)>> {
    static TABLE: &[u8] = include_bytes!("unicode.bin");
    fn int(p: &mut usize) -> usize {
        let (mut v, mut s) = (0, 0);
        loop {
            let b = TABLE[*p] as usize;
            *p += 1;
            v |= (b & 127) << s;
            s += 7;
            if b < 128 {
                return v;
            }
        }
    }
    let mut p = 0;
    while p < TABLE.len() {
        let mut hit = false;
        for _ in 0..2 {
            let n = int(&mut p);
            hit |= &TABLE[p..p + n] == name.as_bytes();
            p += n;
        }
        let mut out = vec![];
        for part in 0..2 {
            let end = int(&mut p) + p;
            let mut at = 0;
            while hit && p < end && (part == 0 || ext) {
                let a = at + int(&mut p);
                at = a + int(&mut p);
                out.push((a as u32, at as u32));
            }
            p = end;
        }
        if hit {
            return Some(out);
        }
    }
    None
}

impl Prop {
    fn has(self, c: u32) -> bool {
        match self {
            Prop::Any => true,
            Prop::Ascii => c < 128,
            Prop::Ranges(r) => {
                let i = r.partition_point(|r| r.1 < c);
                i < r.len() && r[i].0 <= c
            }
        }
    }
    fn parse(s: &str) -> Option<Prop> {
        // Decoded tables live as long as the program; there are few of them.
        thread_local!(static SEEN: std::cell::RefCell<Vec<(String, &'static [(u32, u32)])>> = const { std::cell::RefCell::new(vec![]) });
        match s {
            "Any" => return Some(Prop::Any),
            "ASCII" => return Some(Prop::Ascii),
            _ => {}
        }
        if let Some(r) = SEEN.with(|c| c.borrow().iter().find(|x| x.0 == s).map(|x| x.1)) {
            return Some(Prop::Ranges(r));
        }
        let mut r = match s.split_once('=') {
            Some(("Script" | "sc", v)) => property(&format!("s{v}"), false)?,
            Some(("Script_Extensions" | "scx", v)) => property(&format!("s{v}"), true)?,
            Some(("General_Category" | "gc", v)) => category(v)?,
            Some(_) => return None,
            None => match s {
                // Sequences are not matched as such; their base characters are.
                "RGI_Emoji" | "Basic_Emoji" => property("bEmoji", false)?,
                _ => category(s).or_else(|| property(&format!("b{s}"), false))?,
            },
        };
        r.sort_unstable();
        let r: &'static [(u32, u32)] = Box::leak(r.into_boxed_slice());
        SEEN.with(|c| c.borrow_mut().push((s.into(), r)));
        Some(Prop::Ranges(r))
    }
}

/// A general category or a group of them.
fn category(v: &str) -> Option<Vec<(u32, u32)>> {
    let group: &[&str] = match v {
        "L" | "Letter" => &["Lu", "Ll", "Lt", "Lm", "Lo"],
        "LC" | "Cased_Letter" => &["Lu", "Ll", "Lt"],
        "M" | "Mark" | "Combining_Mark" => &["Mn", "Mc", "Me"],
        "N" | "Number" => &["Nd", "Nl", "No"],
        "P" | "Punctuation" | "punct" => &["Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po"],
        "S" | "Symbol" => &["Sm", "Sc", "Sk", "So"],
        "Z" | "Separator" => &["Zs", "Zl", "Zp"],
        "C" | "Other" => &["Cc", "Cf", "Cs", "Co", "Cn"],
        "digit" => &["Nd"],
        "cntrl" => &["Cc"],
        _ => &[v],
    };
    group.iter().map(|g| property(&format!("g{g}"), false)).collect::<Option<Vec<_>>>().map(|v| v.concat())
}

impl Class {
    fn raw(&self, c: u32) -> bool {
        self.items.iter().any(|i| match i {
            Item::Range(a, b) => (*a..=*b).contains(&c),
            Item::Digit(y) => (48..58).contains(&c) == *y,
            Item::Word(y) => is_word(c) == *y,
            Item::Space(y) => (c < 0x10000 && super::num::is_space(c as u16)) == *y,
            Item::Prop(p, y) => p.has(c) == *y,
            Item::Nested(n) => n.raw(c) != n.neg,
        }) && self.and.iter().all(|(keep, k)| (k.raw(c) != k.neg) == *keep)
    }
    fn test(&self, c: u32, icase: bool) -> bool {
        let hit = self.raw(c)
            || (icase && {
                let x = ch(c);
                let one = |mut i: Box<dyn Iterator<Item = char>>| i.next().map(|y| y as u32).filter(|_| i.next().is_none());
                [one(Box::new(x.to_lowercase())), one(Box::new(x.to_uppercase()))].into_iter().flatten().any(|y| y != c && (y < 128) == (c < 128) && self.raw(y))
            });
        hit != self.neg
    }
    fn finish(mut self, icase: bool) -> Class {
        self.ascii = (0..128).filter(|c| self.test(*c, icase)).fold(0, |m, c| m | 1 << c);
        self
    }
}

// ───────────────────────── parser ─────────────────────────

struct P {
    s: Vec<u32>,
    i: usize,
    ncaps: usize,
    names: Vec<(String, usize)>,
    unicode: bool,
    sets: bool,
    has_names: bool,
}
type Res<T> = Result<T, String>;
const INF: u32 = u32::MAX;

impl P {
    fn peek(&self) -> Option<u32> {
        self.s.get(self.i).copied()
    }
    fn is(&self, c: char) -> bool {
        self.peek() == Some(c as u32)
    }
    fn eat(&mut self, c: char) -> bool {
        let y = self.is(c);
        self.i += y as usize;
        y
    }
    fn eat_str(&mut self, t: &str) -> bool {
        let y = t.chars().enumerate().all(|(k, c)| self.s.get(self.i + k) == Some(&(c as u32)));
        if y {
            self.i += t.len();
        }
        y
    }

    fn alt(&mut self) -> Res<Node> {
        self.room()?;
        let mut v = vec![self.seq()?];
        while self.eat('|') {
            v.push(self.seq()?);
        }
        Ok(if v.len() == 1 { v.pop().unwrap() } else { Node::Alt(v) })
    }
    fn seq(&mut self) -> Res<Node> {
        let mut v = vec![];
        while let Some(c) = self.peek() {
            if c == '|' as u32 || c == ')' as u32 {
                break;
            }
            let caps = self.ncaps;
            let n = self.atom()?;
            v.push(self.quantifier(n, caps)?);
        }
        Ok(if v.len() == 1 { v.pop().unwrap() } else if v.is_empty() { Node::Empty } else { Node::Seq(v) })
    }
    fn number(&mut self) -> Option<u32> {
        let st = self.i;
        let mut n = 0u32;
        while let Some(d) = self.peek().and_then(|c| ch(c).to_digit(10)) {
            n = n.saturating_mul(10).saturating_add(d);
            self.i += 1;
        }
        (self.i > st).then_some(n)
    }
    fn quantifier(&mut self, n: Node, caps: usize) -> Res<Node> {
        let st = self.i;
        let (min, max) = match self.peek().map(ch) {
            Some('*') => (0, INF),
            Some('+') => (1, INF),
            Some('?') => (0, 1),
            Some('{') => {
                self.i += 1;
                let r = (|| {
                    let a = self.number()?;
                    let b = if self.eat(',') { self.number().unwrap_or(INF) } else { a };
                    self.eat('}').then_some((a, b))
                })();
                match r {
                    Some(r) => {
                        self.i -= 1;
                        r
                    }
                    None if self.unicode => return Err("Incomplete quantifier".into()),
                    None => {
                        // A literal brace, read as the next atom.
                        self.i = st;
                        return Ok(n);
                    }
                }
            }
            _ => return Ok(n),
        };
        self.i += 1;
        if min > max {
            return Err("numbers out of order in {} quantifier".into());
        }
        if matches!(n, Node::Bol | Node::Eol | Node::Word(_)) || matches!(n, Node::Look { ahead: false, .. }) {
            return Err("Nothing to repeat".into());
        }
        let greedy = !self.eat('?');
        Ok(Node::Repeat { node: Box::new(n), min, max, greedy, caps: (caps, self.ncaps) })
    }
    fn group_name(&mut self) -> Res<String> {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            self.i += 1;
            if c == '>' as u32 {
                return Ok(s);
            }
            s.push(ch(c));
        }
        Err("Invalid capture group name".into())
    }
    fn atom(&mut self) -> Res<Node> {
        let c = self.peek().unwrap();
        self.i += 1;
        Ok(match ch(c) {
            '^' => Node::Bol,
            '$' => Node::Eol,
            '.' => Node::Any,
            '[' => Node::Class(self.class()?),
            '(' => {
                let look = [("?=", true, false), ("?!", true, true), ("?<=", false, false), ("?<!", false, true)].into_iter().find(|l| self.eat_str(l.0));
                let n = if let Some((_, ahead, neg)) = look {
                    Node::Look { node: Box::new(self.alt()?), ahead, neg }
                } else if self.eat_str("?:") {
                    self.alt()?
                } else {
                    self.ncaps += 1;
                    let i = self.ncaps;
                    if self.eat_str("?<") {
                        let n = self.group_name()?;
                        self.names.push((n, i));
                    } else if self.is('?') {
                        return Err("Invalid group".into());
                    }
                    Node::Group(Box::new(self.alt()?), i)
                };
                if !self.eat(')') {
                    return Err("Unterminated group".into());
                }
                n
            }
            '*' | '+' | '?' => return Err("Nothing to repeat".into()),
            ']' | '}' | '{' if self.unicode => return Err("Lone quantifier brackets".into()),
            '\\' => return self.escape(),
            _ => Node::Char(c),
        })
    }
    fn hex(&mut self, n: usize) -> Option<u32> {
        let v = self.s.get(self.i..self.i + n)?.iter().try_fold(0, |a, c| ch(*c).to_digit(16).map(|d| a * 16 + d))?;
        self.i += n;
        Some(v)
    }
    fn escape(&mut self) -> Res<Node> {
        let Some(c) = self.peek() else { return Err("\\ at end of pattern".into()) };
        match ch(c) {
            'b' => {
                self.i += 1;
                return Ok(Node::Word(true));
            }
            'B' => {
                self.i += 1;
                return Ok(Node::Word(false));
            }
            '1'..='9' => {
                let st = self.i;
                let n = self.number().unwrap() as usize;
                let total = self.s.iter().enumerate().filter(|(i, c)| **c == '(' as u32 && self.s.get(i + 1) != Some(&('?' as u32))).count() + if self.has_names { 99 } else { 0 };
                if n <= total || self.unicode {
                    return Ok(Node::BackRef(n));
                }
                self.i = st;
            }
            'k' if self.has_names || self.unicode => {
                self.i += 1;
                if !self.eat('<') {
                    return Err("Invalid named reference".into());
                }
                return Ok(Node::NamedRef(self.group_name()?));
            }
            _ => {}
        }
        Ok(match self.class_escape()? {
            Item::Range(a, _) => Node::Char(a),
            i => Node::Class(Class { items: vec![i], ..Default::default() }),
        })
    }
    /// Escapes valid both inside and outside of classes, after the backslash.
    fn class_escape(&mut self) -> Res<Item> {
        let c = self.peek().ok_or("\\ at end of pattern")?;
        self.i += 1;
        let one = |c: u32| Ok(Item::Range(c, c));
        match ch(c) {
            'd' => Ok(Item::Digit(true)),
            'D' => Ok(Item::Digit(false)),
            'w' => Ok(Item::Word(true)),
            'W' => Ok(Item::Word(false)),
            's' => Ok(Item::Space(true)),
            'S' => Ok(Item::Space(false)),
            'n' => one(10),
            't' => one(9),
            'r' => one(13),
            'f' => one(12),
            'v' => one(11),
            'c' => match self.peek().map(ch) {
                Some(l) if l.is_ascii_alphabetic() => {
                    self.i += 1;
                    one(l as u32 % 32)
                }
                _ => {
                    self.i -= 1;
                    one('\\' as u32)
                }
            },
            '0'..='7' if !self.unicode || c == '0' as u32 => {
                let mut v = c - 48;
                while let Some(d) = self.peek().and_then(|c| ch(c).to_digit(8)).filter(|d| v * 8 + d < 256 && !self.unicode) {
                    v = v * 8 + d;
                    self.i += 1;
                }
                one(v)
            }
            'x' => match self.hex(2) {
                Some(v) => one(v),
                None => one(c),
            },
            'u' => {
                if self.unicode && self.eat('{') {
                    let mut v = 0u32;
                    while let Some(d) = self.peek().and_then(|c| ch(c).to_digit(16)) {
                        v = v.saturating_mul(16).saturating_add(d);
                        self.i += 1;
                    }
                    if !self.eat('}') || v > 0x10ffff {
                        return Err("Invalid Unicode escape".into());
                    }
                    return one(v);
                }
                let Some(v) = self.hex(4) else { return if self.unicode { Err("Invalid Unicode escape".into()) } else { one(c) } };
                if self.unicode && (0xd800..0xdc00).contains(&v) {
                    let st = self.i;
                    if self.eat_str("\\u") {
                        if let Some(l) = self.hex(4).filter(|l| (0xdc00..0xe000).contains(l)) {
                            return one(0x10000 + ((v - 0xd800) << 10) + (l - 0xdc00));
                        }
                    }
                    self.i = st;
                }
                one(v)
            }
            'p' | 'P' if self.unicode => {
                if !self.eat('{') {
                    return Err("Invalid property name".into());
                }
                let mut s = String::new();
                while let Some(x) = self.peek().filter(|x| *x != '}' as u32) {
                    s.push(ch(x));
                    self.i += 1;
                }
                self.i += 1;
                Prop::parse(&s).map(|p| Item::Prop(p, c == 'p' as u32)).ok_or_else(|| "Invalid property name".into())
            }
            _ => one(c),
        }
    }
    fn room(&self) -> Res<()> {
        if crate::limits::deep() { Err("Too many groups inside each other".into()) } else { Ok(()) }
    }
    fn class(&mut self) -> Res<Class> {
        self.room()?;
        let mut k = Class { neg: self.eat('^'), ..Default::default() };
        loop {
            let Some(c) = self.peek() else { return Err("Unterminated character class".into()) };
            if self.eat(']') {
                return Ok(k);
            }
            if self.sets {
                if self.eat('[') {
                    let n = self.class()?;
                    k.items.push(Item::Nested(n));
                    continue;
                }
                let (and, sub) = (self.eat_str("&&"), self.eat_str("--"));
                if and || sub {
                    let n = if self.eat('[') {
                        self.class()?
                    } else {
                        let i = self.class_atom()?;
                        Class { items: vec![i], ..Default::default() }
                    };
                    k.and.push((and, n));
                    continue;
                }
            }
            let _ = c;
            let a = self.class_atom()?;
            if self.is('-') && self.s.get(self.i + 1).is_some_and(|c| *c != ']' as u32 && !(self.sets && *c == '-' as u32)) {
                let st = self.i;
                self.i += 1;
                let b = self.class_atom()?;
                if let (Item::Range(x, _), Item::Range(y, _)) = (&a, &b) {
                    if x > y {
                        return Err("Range out of order in character class".into());
                    }
                    k.items.push(Item::Range(*x, *y));
                    continue;
                }
                self.i = st + 1;
                k.items.push(Item::Range(45, 45));
            }
            k.items.push(a);
        }
    }
    fn class_atom(&mut self) -> Res<Item> {
        let c = self.peek().ok_or("Unterminated character class")?;
        self.i += 1;
        if c != '\\' as u32 {
            return Ok(Item::Range(c, c));
        }
        if self.eat('b') {
            return Ok(Item::Range(8, 8));
        }
        self.class_escape()
    }
}

// ───────────────────────── compiler ─────────────────────────

impl Prog {
    fn emit(&mut self, i: I) -> usize {
        self.ops.push(i);
        self.ops.len() - 1
    }
    fn here(&self) -> u32 {
        self.ops.len() as u32
    }
    fn reg(&mut self) -> u32 {
        self.nregs += 1;
        self.nregs as u32 - 1
    }
    fn node(&mut self, n: &Node, back: bool, dotall: bool) -> Res<()> {
        match n {
            Node::Empty => {}
            Node::Char(c) => {
                let c = if self.icase { fold(*c) } else { *c };
                self.emit(I::Char(c));
            }
            Node::Any => {
                self.emit(I::Any(dotall));
            }
            Node::Class(c) => {
                self.classes.push(c.clone().finish(self.icase));
                self.emit(I::Class(self.classes.len() as u32 - 1));
            }
            Node::Seq(v) => {
                if back {
                    v.iter().rev().try_for_each(|n| self.node(n, back, dotall))?;
                } else {
                    v.iter().try_for_each(|n| self.node(n, back, dotall))?;
                }
            }
            Node::Alt(v) => {
                let mut ends = vec![];
                for (i, n) in v.iter().enumerate() {
                    if i + 1 == v.len() {
                        self.node(n, back, dotall)?;
                        break;
                    }
                    let s = self.emit(I::Split(0, 0));
                    self.node(n, back, dotall)?;
                    ends.push(self.emit(I::Jmp(0)));
                    self.ops[s] = I::Split(s as u32 + 1, self.here());
                }
                for e in ends {
                    self.ops[e] = I::Jmp(self.here());
                }
            }
            Node::Group(n, i) => {
                self.emit(I::Save(*i as u32 * 2 + back as u32));
                self.node(n, back, dotall)?;
                self.emit(I::Save(*i as u32 * 2 + !back as u32));
            }
            Node::Bol => {
                self.emit(I::Bol);
            }
            Node::Eol => {
                self.emit(I::Eol);
            }
            Node::Word(y) => {
                self.emit(I::Word(*y));
            }
            Node::BackRef(i) => {
                if *i >= self.ncaps {
                    return Err("Invalid escape".into());
                }
                self.emit(I::BackRef(*i as u32));
            }
            Node::NamedRef(s) => {
                let i = self.names.iter().find(|n| n.0 == *s).ok_or("Invalid named capture referenced")?.1;
                self.emit(I::BackRef(i as u32));
            }
            Node::Look { node, ahead, neg } => {
                let l = self.emit(I::Look(*neg, 0));
                self.emit(I::Dir(!ahead));
                self.node(node, !ahead, dotall)?;
                self.emit(I::LookEnd);
                self.ops[l] = I::Look(*neg, self.here());
            }
            Node::Repeat { node, min, max, greedy, caps } => {
                if *max == 0 {
                    return Ok(());
                }
                if matches!(**node, Node::Char(_) | Node::Any | Node::Class(_)) {
                    self.emit(I::Repeat(*min, *max, *greedy));
                    return self.node(node, back, dotall);
                }
                let clear = |s: &mut Prog| {
                    if caps.1 > caps.0 {
                        s.emit(I::ClearCaps(caps.0 as u32 + 1, caps.1 as u32));
                    }
                };
                let empty = nullable(node);
                if (*min, *max) == (0, 1) {
                    let s = self.emit(I::Split(0, 0));
                    let m = empty.then(|| self.reg());
                    m.map(|r| self.emit(I::MarkPos(r)));
                    self.node(node, back, dotall)?;
                    m.map(|r| self.emit(I::Progress(r)));
                    self.ops[s] = split(*greedy, s as u32 + 1, self.here());
                } else if *min <= 1 && *max == INF {
                    // x* is a loop with the test on top; x+ runs once first.
                    if *min == 1 {
                        clear(self);
                        self.node(node, back, dotall)?;
                    }
                    let s = self.emit(I::Split(0, 0));
                    let m = empty.then(|| self.reg());
                    m.map(|r| self.emit(I::MarkPos(r)));
                    clear(self);
                    self.node(node, back, dotall)?;
                    m.map(|r| self.emit(I::Progress(r)));
                    self.emit(I::Jmp(s as u32));
                    self.ops[s] = split(*greedy, s as u32 + 1, self.here());
                } else {
                    let c = self.reg();
                    self.emit(I::SetReg(c, 0));
                    let j = self.emit(I::Jmp(0));
                    let body = self.here();
                    let m = (empty && *min == 0).then(|| self.reg());
                    m.map(|r| self.emit(I::MarkPos(r)));
                    clear(self);
                    self.node(node, back, dotall)?;
                    m.map(|r| self.emit(I::Progress(r)));
                    self.ops[j] = I::Jmp(self.here());
                    self.emit(I::Loop(c, *min, *max, body, *greedy));
                }
            }
        }
        Ok(())
    }
}
fn split(greedy: bool, a: u32, b: u32) -> I {
    if greedy { I::Split(a, b) } else { I::Split(b, a) }
}
fn nullable(n: &Node) -> bool {
    match n {
        Node::Char(_) | Node::Any | Node::Class(_) => false,
        Node::Seq(v) => v.iter().all(nullable),
        Node::Alt(v) => v.iter().any(nullable),
        Node::Group(n, _) => nullable(n),
        Node::Repeat { node, min, .. } => *min == 0 || nullable(node),
        _ => true,
    }
}
/// Adds the characters `n` can start with; true when it may match without consuming.
fn first(n: &Node, icase: bool, set: &mut [bool; 129]) -> bool {
    match n {
        Node::Char(c) => {
            if *c >= 128 || icase {
                set[128] = true;
            }
            if *c < 128 {
                set[*c as usize] = true;
                if icase {
                    set[(*c as u8).to_ascii_lowercase() as usize] = true;
                    set[(*c as u8).to_ascii_uppercase() as usize] = true;
                }
            } else if icase {
                set.fill(true);
            }
            false
        }
        Node::Any => {
            set.fill(true);
            false
        }
        Node::Class(c) => {
            let c = c.clone().finish(icase);
            (0..128).filter(|i| c.ascii >> i & 1 != 0).for_each(|i| set[i] = true);
            set[128] = true;
            false
        }
        Node::Seq(v) => v.iter().all(|n| first(n, icase, set)),
        Node::Alt(v) => v.iter().fold(false, |a, n| first(n, icase, set) | a),
        Node::Group(n, _) => first(n, icase, set),
        Node::Repeat { node, min, .. } => first(node, icase, set) | (*min == 0),
        Node::BackRef(_) | Node::NamedRef(_) => {
            set.fill(true);
            true
        }
        _ => true,
    }
}

thread_local!(static CACHE: RefCell<HashMap<(JsStr, String), Rc<Prog>>> = RefCell::new(HashMap::new()));
/// Empties the cache, whose strings know the numbers of property names.
pub fn forget() {
    CACHE.with(|c| c.borrow_mut().clear());
}

pub fn compile(source: &JsStr, flags: &str) -> Res<Rc<Prog>> {
    let key = (source.clone(), flags.to_string());
    if let Some(p) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Ok(p);
    }
    let has = |c| flags.contains(c);
    if flags.chars().any(|c| !"dgimsuvy".contains(c)) || flags.chars().enumerate().any(|(i, c)| flags[..i].contains(c)) {
        return Err(format!("Invalid flags supplied to RegExp constructor '{flags}'"));
    }
    if source.len() > 1 << 24 {
        return Err("Regular expression too large".into());
    }
    let unicode = has('u') || has('v');
    let u = source.units();
    let s: Vec<u32> = if unicode { char::decode_utf16(u.iter().copied()).map(|r| r.map_or_else(|e| e.unpaired_surrogate() as u32, |c| c as u32)).collect() } else { u.iter().map(|c| *c as u32).collect() };
    let text = source.to_string();
    let mut p = P { s, i: 0, ncaps: 0, names: vec![], unicode, sets: has('v'), has_names: text.contains("(?<") && text.replace("(?<=", "").replace("(?<!", "").contains("(?<") };
    let wrap = |e: String| format!("Invalid regular expression: /{text}/: {e}");
    let n = p.alt().map_err(wrap)?;
    if p.i < p.s.len() {
        return Err(wrap("Unmatched ')'".into()));
    }
    let mut g = Prog { ops: vec![], classes: vec![], ncaps: p.ncaps + 1, nregs: 0, names: p.names, icase: has('i'), multiline: has('m'), unicode, first: None };
    g.emit(I::Save(0));
    g.node(&n, false, has('s')).map_err(wrap)?;
    g.emit(I::Save(1));
    g.emit(I::Match);
    let mut set = [false; 129];
    if !first(&n, g.icase, &mut set) && !set.iter().all(|b| *b) {
        g.first = Some(set);
    }
    let g = Rc::new(g);
    CACHE.with(|c| c.borrow_mut().insert(key, g.clone()));
    Ok(g)
}

// ───────────────────────── matcher ─────────────────────────

const NONE: u32 = u32::MAX;
enum Bt {
    /// Resume at (pc, position, direction).
    State(u32, u32, bool),
    /// Single-character loop that can give back or take one more.
    Fewer(u32, u32, u32, bool),
    More(u32, u32, u32, u32, bool),
    Cap(u32, u32),
    Reg(u32, u32),
    /// Barrier of a lookaround.
    Look,
}

trait Input: Copy {
    fn len(&self) -> usize;
    fn at(&self, i: usize) -> u32;
}
impl Input for &[u8] {
    fn len(&self) -> usize {
        (**self).len()
    }
    #[inline(always)]
    fn at(&self, i: usize) -> u32 {
        self[i] as u32
    }
}
impl Input for &[u16] {
    fn len(&self) -> usize {
        (**self).len()
    }
    #[inline(always)]
    fn at(&self, i: usize) -> u32 {
        self[i] as u32
    }
}

pub type Caps = Vec<Option<(usize, usize)>>;

struct M<'a, S> {
    p: &'a Prog,
    s: S,
    caps: Vec<u32>,
    regs: Vec<u32>,
    bt: Vec<Bt>,
    steps: u64,
}
impl<S: Input> M<'_, S> {
    /// Reads the character next to `pos` in the current direction.
    #[inline(always)]
    fn read(&self, pos: usize, back: bool) -> Option<(u32, usize)> {
        if back {
            if pos == 0 {
                return None;
            }
            let c = self.s.at(pos - 1);
            if self.p.unicode && (0xdc00..0xe000).contains(&c) && pos > 1 {
                let h = self.s.at(pos - 2);
                if (0xd800..0xdc00).contains(&h) {
                    return Some((0x10000 + ((h - 0xd800) << 10) + (c - 0xdc00), pos - 2));
                }
            }
            return Some((c, pos - 1));
        }
        if pos >= self.s.len() {
            return None;
        }
        let c = self.s.at(pos);
        if self.p.unicode && (0xd800..0xdc00).contains(&c) && pos + 1 < self.s.len() {
            let l = self.s.at(pos + 1);
            if (0xdc00..0xe000).contains(&l) {
                return Some((0x10000 + ((c - 0xd800) << 10) + (l - 0xdc00), pos + 2));
            }
        }
        Some((c, pos + 1))
    }
    #[inline(always)]
    fn one(&self, i: I, pos: usize, back: bool) -> Option<usize> {
        let (c, next) = self.read(pos, back)?;
        let ok = match i {
            I::Char(x) => c == x || (self.p.icase && fold(c) == x),
            I::Any(nl) => nl || !is_newline(c),
            I::Class(k) => {
                let k = &self.p.classes[k as usize];
                if c < 128 { k.ascii >> c & 1 != 0 } else { k.test(c, self.p.icase) }
            }
            _ => unreachable!(),
        };
        ok.then_some(next)
    }
    fn word_at(&self, pos: usize) -> bool {
        let w = |i: usize| i < self.s.len() && is_word(self.s.at(i));
        (pos > 0 && w(pos - 1)) != w(pos)
    }
    fn save(&mut self, i: u32, v: u32) {
        let old = std::mem::replace(&mut self.caps[i as usize], v);
        self.bt.push(Bt::Cap(i, old));
    }
    fn set_reg(&mut self, i: u32, v: u32) {
        let old = std::mem::replace(&mut self.regs[i as usize], v);
        self.bt.push(Bt::Reg(i, old));
    }

    /// Runs from `pc`; true on Match (or LookEnd at the outermost level of this call).
    fn run(&mut self, mut pc: usize, mut pos: usize, mut back: bool) -> bool {
        let floor = self.bt.len();
        if crate::limits::deep() {
            return false;
        }
        loop {
            self.steps += 1;
            let i = self.p.ops[pc];
            pc += 1;
            let ok = match i {
                I::Char(_) | I::Any(_) | I::Class(_) => match self.one(i, pos, back) {
                    Some(n) => {
                        pos = n;
                        true
                    }
                    None => false,
                },
                I::Split(a, b) => {
                    self.bt.push(Bt::State(b, pos as u32, back));
                    pc = a as usize;
                    true
                }
                I::Jmp(t) => {
                    pc = t as usize;
                    true
                }
                I::Save(i) => {
                    self.save(i, pos as u32);
                    true
                }
                I::ClearCaps(a, b) => {
                    for i in a * 2..b * 2 + 2 {
                        if self.caps[i as usize] != NONE {
                            self.save(i, NONE);
                        }
                    }
                    true
                }
                I::Bol => pos == 0 || (self.p.multiline && is_newline(self.s.at(pos - 1))),
                I::Eol => pos == self.s.len() || (self.p.multiline && is_newline(self.s.at(pos))),
                I::Word(y) => self.word_at(pos) == y,
                I::BackRef(i) => {
                    let (a, b) = (self.caps[i as usize * 2], self.caps[i as usize * 2 + 1]);
                    if a == NONE || b == NONE {
                        true
                    } else {
                        let (a, n) = (a as usize, (b - a) as usize);
                        let start = if back { pos.checked_sub(n) } else { (pos + n <= self.s.len()).then_some(pos) };
                        match start {
                            Some(st) if (0..n).all(|k| {
                                let (x, y) = (self.s.at(a + k), self.s.at(st + k));
                                x == y || (self.p.icase && fold(x) == fold(y))
                            }) =>
                            {
                                pos = if back { st } else { st + n };
                                true
                            }
                            _ => false,
                        }
                    }
                }
                I::Dir(b) => {
                    back = b;
                    true
                }
                I::Look(neg, next) => {
                    let mark = self.bt.len();
                    self.bt.push(Bt::Look);
                    let hit = self.run(pc, pos, back);
                    if hit && !neg {
                        // Keep captures undoable but drop alternatives inside.
                        let mut k = mark;
                        for j in mark..self.bt.len() {
                            if matches!(self.bt[j], Bt::Cap(..) | Bt::Reg(..)) {
                                self.bt.swap(k, j);
                                k += 1;
                            }
                        }
                        self.bt.truncate(k);
                    } else {
                        self.undo(mark);
                    }
                    pc = next as usize;
                    hit != neg
                }
                I::LookEnd | I::Match => return true,
                I::SetReg(r, v) => {
                    self.set_reg(r, v);
                    true
                }
                I::MarkPos(r) => {
                    self.set_reg(r, pos as u32);
                    true
                }
                I::Progress(r) => self.regs[r as usize] != pos as u32,
                I::Loop(r, min, max, body, greedy) => {
                    let n = self.regs[r as usize];
                    if n < min {
                        self.set_reg(r, n + 1);
                        pc = body as usize;
                    } else if n < max {
                        if greedy {
                            self.bt.push(Bt::State(pc as u32, pos as u32, back));
                            self.set_reg(r, n + 1);
                            pc = body as usize;
                        } else {
                            // Resume into the loop body, counting it there.
                            self.bt.push(Bt::More(pc as u32 - 1, pos as u32, 0, 0, back));
                        }
                    }
                    true
                }
                I::Repeat(min, max, greedy) => {
                    let one = self.p.ops[pc];
                    pc += 1;
                    let st = pos;
                    let mut n = 0;
                    let want = if greedy { max } else { min };
                    let mut low = pos;
                    while n < want {
                        match self.one(one, pos, back) {
                            Some(p) => pos = p,
                            None => break,
                        }
                        n += 1;
                        if n == min {
                            low = pos;
                        }
                    }
                    let _ = st;
                    self.steps += n as u64 / 8;
                    if n < min {
                        false
                    } else {
                        if greedy && pos != low {
                            self.bt.push(Bt::Fewer(pc as u32, low as u32, pos as u32, back));
                        } else if !greedy && n < max {
                            self.bt.push(Bt::More(pc as u32, pos as u32, n, max, back));
                        }
                        true
                    }
                }
            };
            if ok {
                continue;
            }
            if self.steps > 40_000_000 {
                self.undo(floor);
                return false;
            }
            // Backtrack.
            loop {
                if self.bt.len() <= floor {
                    return false;
                }
                match self.bt.pop().unwrap() {
                    Bt::State(p, at, b) => {
                        (pc, pos, back) = (p as usize, at as usize, b);
                        break;
                    }
                    Bt::Fewer(p, low, at, b) => {
                        // Give back one character: step against the direction.
                        let (_, prev) = self.read(at as usize, !b).unwrap();
                        if prev != low as usize {
                            self.bt.push(Bt::Fewer(p, low, prev as u32, b));
                        }
                        (pc, pos, back) = (p as usize, prev, b);
                        break;
                    }
                    Bt::More(p, at, _, 0, b) => {
                        // Lazy counted loop: take one more round.
                        let I::Loop(r, _, _, body, _) = self.p.ops[p as usize] else { unreachable!() };
                        let n = self.regs[r as usize];
                        self.set_reg(r, n + 1);
                        (pc, pos, back) = (body as usize, at as usize, b);
                        break;
                    }
                    Bt::More(p, at, n, max, b) => {
                        if let Some(next) = self.one(self.p.ops[p as usize - 1], at as usize, b) {
                            if n + 1 < max {
                                self.bt.push(Bt::More(p, next as u32, n + 1, max, b));
                            }
                            (pc, pos, back) = (p as usize, next, b);
                            break;
                        }
                    }
                    Bt::Cap(i, v) => self.caps[i as usize] = v,
                    Bt::Reg(i, v) => self.regs[i as usize] = v,
                    Bt::Look => {}
                }
            }
        }
    }
    fn undo(&mut self, to: usize) {
        while self.bt.len() > to {
            match self.bt.pop().unwrap() {
                Bt::Cap(i, v) => self.caps[i as usize] = v,
                Bt::Reg(i, v) => self.regs[i as usize] = v,
                _ => {}
            }
        }
    }
    fn search(&mut self, from: usize, sticky: bool) -> Option<Caps> {
        let mut at = from;
        while at <= self.s.len() {
            if let (Some(f), false) = (&self.p.first, sticky) {
                while at < self.s.len() && !f[self.s.at(at).min(128) as usize] {
                    at += 1;
                }
                if at == self.s.len() {
                    return None;
                }
            }
            self.caps.fill(NONE);
            self.bt.clear();
            if self.run(0, at, false) {
                return Some(self.caps.chunks(2).map(|c| (c[0] != NONE && c[1] != NONE).then(|| (c[0] as usize, c[1] as usize))).collect());
            }
            if sticky || self.steps > 40_000_000 {
                return None;
            }
            at += 1;
        }
        None
    }
}

impl Prog {
    /// First match at or after `from`; `sticky` allows only `from` itself.
    pub fn exec(&self, s: &JsStr, from: usize, sticky: bool) -> Option<Caps> {
        let (caps, regs) = (vec![NONE; self.ncaps * 2], vec![0; self.nregs]);
        match s.view() {
            View::A(b) => M { p: self, s: b, caps, regs, bt: vec![], steps: 0 }.search(from, sticky),
            View::W(w) => M { p: self, s: w, caps, regs, bt: vec![], steps: 0 }.search(from, sticky),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(p: &str, f: &str, s: &str) -> Option<Vec<Option<String>>> {
        let s = JsStr::new(s);
        let c = compile(&JsStr::new(p), f).unwrap().exec(&s, 0, false)?;
        Some(c.into_iter().map(|c| c.map(|(a, b)| s.slice(a, b).to_string())).collect())
    }
    fn t(p: &str, f: &str, s: &str, want: &[&str]) {
        let got: Vec<String> = m(p, f, s).unwrap_or_default().into_iter().map(|c| c.unwrap_or("-".into())).collect();
        assert_eq!(got, want, "/{p}/{f} on {s:?}");
    }
    #[test]
    fn matching() {
        t("a(b|c)*d", "", "xabcbd", &["abcbd", "b"]);
        t("(a*)*b", "", "aaab", &["aaab", "aaa"]);
        t("(?:a|ab)(?:c|bcd)(d*)", "", "abcd", &["abcd", "-"].map(|x| if x == "-" { "" } else { x }));
        t("(z)((a+)?(b+)?(c))*", "", "zaacbbbcac", &["zaacbbbcac", "z", "ac", "a", "-", "c"]);
        t("a{2,3}?b", "", "aaab", &["aaab"]);
        t("(ab){2,}?c", "", "abababc", &["abababc", "ab"]);
        t("^\\s*(\\w+)\\s*=\\s*(.*?)\\s*$", "m", "x\n  key = some value  \ny", &["  key = some value  ", "key", "some value"]);
        t("(?<=\\$)\\d+(?!\\.)", "", "a1 $42", &["42"]);
        t("(?<!a)b", "", "abcb", &["b"]);
        t("(?<=([ab]+)([bc]+))$", "", "abc", &["", "a", "bc"]);
        t("(?<y>\\d{4})-\\k<y>", "", "2024-2024", &["2024-2024", "2024"]);
        t("(?=(a+))a*b\\1", "", "baaabac", &["aba", "a"]);
        t("[^\\]\\d-]+", "", "1-]ab", &["ab"]);
        t("\\bİ|ß", "i", "ß", &["ß"]);
        t("HeLLo", "i", "say hello", &["hello"]);
        t("^.$", "u", "😀", &["😀"]);
        t("\\p{Lu}\\p{L}+", "u", "xx Ünal", &["Ünal"]);
        t("[\\p{L}--[a-z]]+", "v", "abÇÖ", &["ÇÖ"]);
        t("\\u{1F600}", "u", "a😀", &["😀"]);
        t("a{,2}", "", "a{,2}", &["a{,2}"]);
        assert!(m("^.$", "", "😀").is_none());
        assert!(m("(a+)+$", "", &("a".repeat(25) + "b")).is_none());
        assert!(m("(?!)", "", "abc").is_none());
        t(".*x", "", &("a".repeat(100_000) + "x"), &["a".repeat(100_000).as_str(), "x"].concat().as_str().split('\0').collect::<Vec<_>>());
    }
    #[test]
    fn errors() {
        for p in ["(", "*a", "[b-a]", "a**", ")", "(?<n>a)\\k<m>"] {
            assert!(compile(&JsStr::new(p), "").is_err(), "{p}");
        }
        assert!(compile(&JsStr::new("a"), "gg").is_err());
    }
}

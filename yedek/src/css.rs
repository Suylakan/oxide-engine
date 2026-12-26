#[derive(Debug, Clone)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PseudoElement {
    None,
    Before,
    After,
}

/// Complex selector: chain of compound selectors separated by combinators (descendant or child).
#[derive(Debug, Clone)]
pub struct Selector {
    pub parts: Vec<(Combinator, CompoundSelector)>,
    pub pseudo: PseudoElement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    None,
    Descendant,
    Child,
    AdjacentSibling,
    GeneralSibling,
}

#[derive(Debug, Clone)]
pub enum PseudoClass {
    FirstChild,
    LastChild,
    NthChild(i32, i32), // an + b
    Empty,
    Not(Box<CompoundSelector>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals,
    Prefix,
    Suffix,
    Contains,
}

#[derive(Debug, Clone)]
pub struct AttrSelector {
    pub name: String,
    pub op: AttrOp,
    pub value: String,
}

#[derive(Debug, Clone, Default)]
pub struct CompoundSelector {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSelector>,
    pub pseudos: Vec<PseudoClass>,
    pub is_root: bool,
    pub universal: bool,
}

#[derive(Debug, Clone)]
pub struct Declaration {
    pub name: String,
    pub value: String,
    pub important: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Specificity(pub u32, pub u32, pub u32);

impl Selector {
    pub fn specificity(&self) -> Specificity {
        let (mut a, mut b, mut c) = (0u32, 0u32, 0u32);
        for (_, part) in &self.parts {
            if part.id.is_some() {
                a += 1;
            }
            b += part.classes.len() as u32
                + part.attrs.len() as u32
                + part.pseudos.len() as u32
                + u32::from(part.is_root);
            if part.tag.is_some() {
                c += 1;
            }
        }
        Specificity(a, b, c)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    pub const BLACK: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };
    pub const WHITE: Color = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

pub fn parse_stylesheet(input: &str) -> Stylesheet {
    parse_stylesheet_for_width(input, 1280.0)
}

pub fn parse_stylesheet_for_width(input: &str, viewport_w: f32) -> Stylesheet {
    let cleaned = strip_comments(input);
    let mut parser = CssParser {
        input: cleaned.as_bytes(),
        pos: 0,
        viewport_w,
    };
    Stylesheet {
        rules: parser.parse_rules(),
    }
}

pub fn parse_inline_declarations(input: &str) -> Vec<Declaration> {
    let cleaned = strip_comments(input);
    let mut parser = CssParser {
        input: cleaned.as_bytes(),
        pos: 0,
        viewport_w: 1280.0,
    };
    parser.parse_declarations()
}

fn strip_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

struct CssParser<'a> {
    input: &'a [u8],
    pos: usize,
    viewport_w: f32,
}

impl<'a> CssParser<'a> {
    fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_rules(&mut self) -> Vec<Rule> {
        let mut rules = Vec::new();
        loop {
            self.skip_ws();
            if self.eof() {
                break;
            }
            if self.peek() == Some(b'@') {
                self.skip_at_rule(&mut rules);
                continue;
            }
            if let Some(rule) = self.parse_rule() {
                rules.push(rule);
            } else {
                self.pos += 1;
            }
        }
        rules
    }

    fn skip_at_rule(&mut self, rules: &mut Vec<Rule>) {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b';' {
                self.pos += 1;
                return;
            }
            if b == b'{' {
                let header =
                    String::from_utf8_lossy(&self.input[start..self.pos]).to_ascii_lowercase();
                self.pos += 1; // '{'
                let parse_inner = at_rule_matches_desktop(&header, self.viewport_w);
                if parse_inner {
                    loop {
                        self.skip_ws();
                        if self.eof() || self.peek() == Some(b'}') {
                            if self.peek() == Some(b'}') {
                                self.pos += 1;
                            }
                            return;
                        }
                        if self.peek() == Some(b'@') {
                            self.skip_at_rule(rules);
                            continue;
                        }
                        if let Some(r) = self.parse_rule() {
                            rules.push(r);
                        } else {
                            self.pos += 1;
                        }
                    }
                } else {
                    self.skip_balanced_braces();
                    return;
                }
            }
            self.pos += 1;
        }
    }

    fn skip_balanced_braces(&mut self) {
        let mut depth = 1usize;
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    fn parse_rule(&mut self) -> Option<Rule> {
        let sel_start = self.pos;
        while let Some(b) = self.peek() {
            if b == b'{' || b == b'}' {
                break;
            }
            self.pos += 1;
        }
        if self.peek() != Some(b'{') {
            return None;
        }
        let sel_raw = String::from_utf8_lossy(&self.input[sel_start..self.pos]);
        self.pos += 1; // '{'
        let decl_start = self.pos;
        let mut depth = 1usize;
        while let Some(b) = self.peek() {
            if b == b'{' {
                depth += 1;
            } else if b == b'}' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            self.pos += 1;
        }
        let decl_raw = &self.input[decl_start..self.pos];
        if self.peek() == Some(b'}') {
            self.pos += 1;
        }

        let selectors = parse_selector_list(&sel_raw);
        let mut decl_parser = CssParser {
            input: decl_raw,
            pos: 0,
            viewport_w: self.viewport_w,
        };
        let declarations = decl_parser.parse_declarations();
        if selectors.is_empty() || declarations.is_empty() {
            return None;
        }
        Some(Rule {
            selectors,
            declarations,
        })
    }

    fn parse_declarations(&mut self) -> Vec<Declaration> {
        let mut out = Vec::new();
        loop {
            self.skip_ws();
            if self.eof() {
                break;
            }
            let name_start = self.pos;
            while let Some(b) = self.peek() {
                if b == b':' || b == b';' || b == b'}' {
                    break;
                }
                self.pos += 1;
            }
            if self.peek() != Some(b':') {
                if self.peek() == Some(b';') {
                    self.pos += 1;
                } else {
                    break;
                }
                continue;
            }
            let name = String::from_utf8_lossy(&self.input[name_start..self.pos])
                .trim()
                .to_ascii_lowercase();
            self.pos += 1; // ':'

            let val_start = self.pos;
            let mut paren = 0usize;
            while let Some(b) = self.peek() {
                match b {
                    b'(' => paren += 1,
                    b')' => paren = paren.saturating_sub(1),
                    b';' if paren == 0 => break,
                    b'}' if paren == 0 => break,
                    _ => {}
                }
                self.pos += 1;
            }
            let raw_val = String::from_utf8_lossy(&self.input[val_start..self.pos])
                .trim()
                .to_string();
            if self.peek() == Some(b';') {
                self.pos += 1;
            }

            if name.is_empty() || raw_val.is_empty() {
                continue;
            }

            let (value, important) = if let Some(stripped) = raw_val
                .strip_suffix("!important")
                .or_else(|| raw_val.strip_suffix("!IMPORTANT"))
            {
                (stripped.trim().to_string(), true)
            } else {
                (raw_val, false)
            };

            out.push(Declaration {
                name,
                value,
                important,
            });
        }
        out
    }
}

fn parse_selector_list(raw: &str) -> Vec<Selector> {
    raw.split(',')
        .filter_map(|s| parse_complex_selector(s.trim()))
        .collect()
}

fn parse_complex_selector(raw: &str) -> Option<Selector> {
    if raw.is_empty() {
        return None;
    }
    // Skip interactive pseudo-classes so hover/focus styles don't apply statically
    if raw.contains(":hover") || raw.contains(":focus") || raw.contains(":active") {
        return None;
    }

    let (clean_raw, pseudo) = if let Some(s) = raw
        .strip_suffix("::before")
        .or_else(|| raw.strip_suffix(":before"))
    {
        (s.trim(), PseudoElement::Before)
    } else if let Some(s) = raw
        .strip_suffix("::after")
        .or_else(|| raw.strip_suffix(":after"))
    {
        (s.trim(), PseudoElement::After)
    } else if raw.contains("::before")
        || raw.contains("::after")
        || raw.contains(":before")
        || raw.contains(":after")
    {
        return None;
    } else {
        (raw, PseudoElement::None)
    };

    let mut parts = Vec::new();
    let mut combinator = Combinator::None;
    let normalized = normalize_combinators(clean_raw);

    for token in normalized.split_whitespace() {
        if token == ">" {
            combinator = Combinator::Child;
            continue;
        }
        if token == "+" {
            combinator = Combinator::AdjacentSibling;
            continue;
        }
        if token == "~" {
            combinator = Combinator::GeneralSibling;
            continue;
        }
        if let Some(compound) = parse_compound_selector(token) {
            parts.push((combinator, compound));
            combinator = Combinator::Descendant;
        } else {
            return None;
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(Selector { parts, pseudo })
    }
}

fn normalize_combinators(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    let mut paren = 0usize;
    let mut bracket = 0usize;
    for ch in raw.chars() {
        match ch {
            '(' => {
                paren += 1;
                out.push(ch);
            }
            ')' => {
                paren = paren.saturating_sub(1);
                out.push(ch);
            }
            '[' => {
                bracket += 1;
                out.push(ch);
            }
            ']' => {
                bracket = bracket.saturating_sub(1);
                out.push(ch);
            }
            '>' | '+' | '~' if paren == 0 && bracket == 0 => {
                out.push(' ');
                out.push(ch);
                out.push(' ');
            }
            _ => out.push(ch),
        }
    }
    out
}

fn parse_compound_selector(token: &str) -> Option<CompoundSelector> {
    let mut sel = CompoundSelector::default();
    let mut rest = token;

    // Handle `:root` pseudo-class (matches `<html>` where modern sites declare CSS variables!)
    if rest == ":root" {
        sel.is_root = true;
        return Some(sel);
    }
    if let Some(stripped) = rest.strip_suffix(":root") {
        sel.is_root = true;
        rest = stripped;
    }

    // Extract attribute selectors `[name]`, `[name="val"]`, `[name^="val"]`, `[name$="val"]`, `[name*="val"]`
    let mut base = String::new();
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != b']' {
                i += 1;
            }
            let attr_raw = rest[start..i].trim();
            if i < bytes.len() && bytes[i] == b']' {
                i += 1;
            }
            if let Some(attr_sel) = parse_attr_selector(attr_raw) {
                sel.attrs.push(attr_sel);
            }
        } else if bytes[i] == b':' {
            i += 1;
            let p_start = i;
            let mut paren = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'(' => paren += 1,
                    b')' => {
                        paren = paren.saturating_sub(1);
                        if paren == 0 {
                            i += 1;
                            break;
                        }
                    }
                    b':' | b'[' if paren == 0 => break,
                    _ => {}
                }
                i += 1;
            }
            let p_raw = rest[p_start..i].trim();
            if let Some(pc) = parse_pseudo_class(p_raw) {
                sel.pseudos.push(pc);
            }
        } else {
            base.push(bytes[i] as char);
            i += 1;
        }
    }

    let bbytes = base.as_bytes();
    let mut j = 0;
    while j < bbytes.len() {
        match bbytes[j] {
            b'*' => {
                sel.universal = true;
                j += 1;
            }
            b'#' => {
                j += 1;
                let start = j;
                while j < bbytes.len() && bbytes[j] != b'.' && bbytes[j] != b'#' {
                    j += 1;
                }
                if j > start {
                    sel.id = Some(base[start..j].to_string());
                }
            }
            b'.' => {
                j += 1;
                let start = j;
                while j < bbytes.len() && bbytes[j] != b'.' && bbytes[j] != b'#' {
                    j += 1;
                }
                if j > start {
                    sel.classes.push(base[start..j].to_string());
                }
            }
            _ => {
                let start = j;
                while j < bbytes.len() && bbytes[j] != b'.' && bbytes[j] != b'#' {
                    j += 1;
                }
                if j > start {
                    sel.tag = Some(base[start..j].to_ascii_lowercase());
                }
            }
        }
    }

    if sel.tag.is_some()
        || sel.id.is_some()
        || !sel.classes.is_empty()
        || !sel.attrs.is_empty()
        || !sel.pseudos.is_empty()
        || sel.is_root
        || sel.universal
    {
        Some(sel)
    } else {
        None
    }
}

fn parse_pseudo_class(raw: &str) -> Option<PseudoClass> {
    let lower = raw.to_ascii_lowercase();
    if lower == "first-child" {
        return Some(PseudoClass::FirstChild);
    }
    if lower == "last-child" {
        return Some(PseudoClass::LastChild);
    }
    if lower == "empty" {
        return Some(PseudoClass::Empty);
    }
    if let Some(inner) = lower
        .strip_prefix("nth-child(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let t = inner.trim();
        if t == "odd" {
            return Some(PseudoClass::NthChild(2, 1));
        }
        if t == "even" {
            return Some(PseudoClass::NthChild(2, 0));
        }
        if let Ok(b) = t.parse::<i32>() {
            return Some(PseudoClass::NthChild(0, b));
        }
        if let Some((a_s, b_s)) = t.split_once('n') {
            let a = match a_s.trim() {
                "" | "+" => 1,
                "-" => -1,
                other => other.parse::<i32>().ok()?,
            };
            let b_clean: String = b_s.chars().filter(|c| !c.is_whitespace()).collect();
            let b = if b_clean.is_empty() {
                0
            } else {
                b_clean.parse::<i32>().ok()?
            };
            return Some(PseudoClass::NthChild(a, b));
        }
    }
    if let Some(inner) = raw
        .strip_prefix("not(")
        .or_else(|| raw.strip_prefix("NOT("))
        .and_then(|s| s.strip_suffix(')'))
    {
        if let Some(sub) = parse_compound_selector(inner.trim()) {
            return Some(PseudoClass::Not(Box::new(sub)));
        }
    }
    None
}

fn parse_attr_selector(raw: &str) -> Option<AttrSelector> {
    if raw.is_empty() {
        return None;
    }
    for (sym, op) in [
        ("^=", AttrOp::Prefix),
        ("$=", AttrOp::Suffix),
        ("*=", AttrOp::Contains),
        ("=", AttrOp::Equals),
    ] {
        if let Some((k, v)) = raw.split_once(sym) {
            let name = k.trim().to_ascii_lowercase();
            let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
            if !name.is_empty() {
                return Some(AttrSelector { name, op, value: val });
            }
        }
    }
    Some(AttrSelector {
        name: raw.trim().to_ascii_lowercase(),
        op: AttrOp::Exists,
        value: String::new(),
    })
}

pub fn parse_color(raw: &str) -> Option<Color> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(Color::rgb(r, g, b))
            }
            4 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
                Some(Color::rgba(r, g, b, a))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Color::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Color::rgba(r, g, b, a))
            }
            _ => None,
        };
    }

    if let Some(inner) = s
        .strip_prefix("rgba(")
        .or_else(|| s.strip_prefix("rgb("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let normalized = inner.replace('/', ",").replace(',', " ");
        let parts: Vec<&str> = normalized.split_whitespace().collect();
        if parts.len() >= 3 {
            let r = parts[0].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
            let g = parts[1].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
            let b = parts[2].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
            let a = if parts.len() >= 4 {
                let raw_a = parts[3];
                if let Some(pct) = raw_a.strip_suffix('%') {
                    (pct.parse::<f32>().ok()?.clamp(0.0, 100.0) * 2.55) as u8
                } else {
                    (raw_a.parse::<f32>().ok()?.clamp(0.0, 1.0) * 255.0) as u8
                }
            } else {
                255
            };
            return Some(Color::rgba(r, g, b, a));
        }
    }

    if let Some(inner) = s
        .strip_prefix("hsla(")
        .or_else(|| s.strip_prefix("hsl("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let normalized = inner.replace('/', ",").replace(',', " ");
        let parts: Vec<&str> = normalized.split_whitespace().collect();
        if parts.len() >= 3 {
            let h = parts[0].trim_end_matches("deg").parse::<f32>().ok()? % 360.0;
            let h = if h < 0.0 { h + 360.0 } else { h };
            let sat = parts[1].trim_end_matches('%').parse::<f32>().ok()?.clamp(0.0, 100.0) / 100.0;
            let lum = parts[2].trim_end_matches('%').parse::<f32>().ok()?.clamp(0.0, 100.0) / 100.0;
            let a = if parts.len() >= 4 {
                (parts[3].trim_end_matches('%').parse::<f32>().ok()?.clamp(0.0, 1.0) * 255.0) as u8
            } else {
                255
            };
            let (r, g, b) = hsl_to_rgb(h, sat, lum);
            return Some(Color::rgba(r, g, b, a));
        }
    }

    let named = match s.as_str() {
        "transparent" => Color::TRANSPARENT,
        "black" => Color::BLACK,
        "white" => Color::WHITE,
        "red" => Color::rgb(220, 38, 38),
        "green" => Color::rgb(22, 163, 74),
        "blue" => Color::rgb(37, 99, 235),
        "yellow" => Color::rgb(234, 179, 8),
        "orange" => Color::rgb(249, 115, 22),
        "purple" => Color::rgb(147, 51, 234),
        "pink" => Color::rgb(236, 72, 153),
        "cyan" | "aqua" => Color::rgb(6, 182, 212),
        "gray" | "grey" => Color::rgb(128, 128, 128),
        "lightgray" | "lightgrey" => Color::rgb(211, 211, 211),
        "darkgray" | "darkgrey" => Color::rgb(100, 100, 100),
        "silver" => Color::rgb(192, 192, 192),
        "navy" => Color::rgb(0, 0, 128),
        "teal" => Color::rgb(0, 128, 128),
        "maroon" => Color::rgb(128, 0, 0),
        "olive" => Color::rgb(128, 128, 0),
        "crimson" => Color::rgb(220, 20, 60),
        "gold" => Color::rgb(255, 215, 0),
        "indigo" => Color::rgb(75, 0, 130),
        "coral" => Color::rgb(255, 127, 80),
        "tomato" => Color::rgb(255, 99, 71),
        "steelblue" => Color::rgb(70, 130, 180),
        "whitesmoke" => Color::rgb(245, 245, 245),
        "inherit" => return None,
        _ => return None,
    };
    Some(named)
}

pub fn parse_length(raw: &str, base_font_px: f32) -> Option<f32> {
    let s = raw.trim().to_ascii_lowercase();
    if s == "0" {
        return Some(0.0);
    }
    if let Some(v) = s.strip_suffix("px") {
        return v.trim().parse::<f32>().ok();
    }
    if let Some(v) = s.strip_suffix("rem") {
        return v.trim().parse::<f32>().ok().map(|n| n * 16.0);
    }
    if let Some(v) = s.strip_suffix("em") {
        return v.trim().parse::<f32>().ok().map(|n| n * base_font_px);
    }
    if let Some(v) = s.strip_suffix("pt") {
        return v.trim().parse::<f32>().ok().map(|n| n * 1.333);
    }
    if let Some(v) = s.strip_suffix("vw") {
        return v.trim().parse::<f32>().ok().map(|n| n * 12.8);
    }
    if let Some(v) = s.strip_suffix("vh") {
        return v.trim().parse::<f32>().ok().map(|n| n * 8.0);
    }
    None
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c * 0.5;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

fn extract_px_after(haystack: &str, needle: &str) -> Option<f32> {
    let idx = haystack.find(needle)?;
    let rest = haystack[idx + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':').unwrap_or(rest).trim_start();
    let num_str: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let val = num_str.parse::<f32>().ok()?;
    let unit = rest[num_str.len()..].trim_start();
    if unit.starts_with("em") || unit.starts_with("rem") {
        Some(val * 16.0)
    } else {
        Some(val)
    }
}

fn at_rule_matches_desktop(header: &str, viewport_w: f32) -> bool {
    if header.starts_with("@supports") || header.starts_with("@layer") {
        return !header.contains("not (");
    }
    if !(header.starts_with("@media") || header.starts_with("@container")) {
        return false;
    }
    if header.contains("print") {
        return false;
    }
    if header.contains("prefers-color-scheme")
        && header.contains("light")
        && !header.contains("dark")
    {
        return false;
    }
    if let Some(min_w) = extract_px_after(header, "min-width") {
        if viewport_w < min_w {
            return false;
        }
    }
    if let Some(max_w) = extract_px_after(header, "max-width") {
        if viewport_w > max_w {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_css_rules_and_colors() {
        let sheet = parse_stylesheet(
            "/* hi */ div > p.lead { color: #f97316; margin: 12px 16px; } #hero { background: rgba(10, 20, 30, 0.5); }",
        );
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(parse_color("#f97316"), Some(Color::rgb(249, 115, 22)));
        assert_eq!(
            parse_color("rgba(10, 20, 30, 0.5)"),
            Some(Color::rgba(10, 20, 30, 127))
        );
        assert_eq!(
            parse_color("rgb(10 20 30 / 50%)"),
            Some(Color::rgba(10, 20, 30, 127))
        );
        assert_eq!(parse_color("hsl(0, 100%, 50%)"), Some(Color::rgb(255, 0, 0)));

        let modern = parse_stylesheet(
            r#":root { --accent: #f97316; } input[type="search"] { width: 50vw; } [hidden] { display: none; } h1 + p:nth-child(2n+1):not([hidden]) { color: red; }"#,
        );
        assert_eq!(modern.rules.len(), 4);
        assert!(modern.rules[0].selectors[0].parts[0].1.is_root);
        assert_eq!(modern.rules[1].selectors[0].parts[0].1.attrs.len(), 1);
        assert_eq!(modern.rules[3].selectors[0].parts[1].0, Combinator::AdjacentSibling);
        assert_eq!(modern.rules[3].selectors[0].parts[1].1.pseudos.len(), 2);

        // @container, @media numeric bounds, and @layer
        let responsive = parse_stylesheet(
            r#"
            @container (min-width: 890px) { .grid { grid-template-columns: repeat(3, 1fr); } }
            @container (min-width: 1752px) { .grid { grid-template-columns: repeat(4, 1fr); } }
            @media (min-width: 792px) and (max-width: 1311px) { .side { width: 72px; } }
            @layer base { body { margin: 0; } }
            "#,
        );
        assert_eq!(responsive.rules.len(), 3);
    }
}

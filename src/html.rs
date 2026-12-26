//! Fault-tolerant HTML tokenizer + tree builder writing straight into the DOM arena.

use crate::dom::{DOCUMENT, Dom, NodeId, NodeKind};

pub const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
const RAW_TAGS: &[&str] = &["script", "style", "noscript", "iframe", "noembed", "noframes", "xmp"];
const RCDATA_TAGS: &[&str] = &["title", "textarea"];
const HEAD_TAGS: &[&str] =
    &["meta", "link", "title", "style", "script", "base", "noscript", "template"];
/// Closing/opening these never crosses the listed scope boundaries.
const SCOPE: &[&str] = &["html", "table", "td", "th", "caption", "button", "template", "object", "marquee"];

/// Parses a document. `declared`: templates may become shadow trees.
pub fn parse_document(input: &str, declared: bool) -> Dom {
    let input = &*one_break(input);
    let mut dom = Dom::new();
    let html = dom.create_element("html");
    let head = dom.create_element("head");
    let body = dom.create_element("body");
    dom.append(html, head);
    dom.append(html, body);
    let doctype = dom.alloc(NodeKind::Doctype);
    let kind = document_type(input);
    if kind.is_some() {
        dom.append(DOCUMENT, doctype);
    }
    dom.quirks = kind.as_deref().is_none_or(old_type);
    dom.loose_lines = dom.quirks || kind.is_some_and(|k| transitional(&k));
    dom.append(DOCUMENT, html);
    let mut p = Parser {
        dom: &mut dom,
        s: input,
        b: input.as_bytes(),
        pos: 0,
        stack: vec![html, head],
        doc: Some((html, head, body)),
        in_body: false,
        declared,
    };
    p.run();
    dom
}

/// Every kind of line break becomes the same one.
fn one_break(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains('\r') { s.replace("\r\n", "\n").replace('\r', "\n").into() } else { s.into() }
}
/// What a document says about its type, in small letters, without `<!doctype` and `>`.
fn document_type(input: &str) -> Option<String> {
    let mut s = input.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    // Only comments may stand before it.
    while s.starts_with("<!--") || s.starts_with("<?") {
        let end = if s.starts_with("<?") { ">" } else { "-->" };
        s = s[s.find(end)? + end.len()..].trim_start();
    }
    let rest = s.get(..9).filter(|d| d.eq_ignore_ascii_case("<!doctype")).map(|_| &s[9..])?;
    Some(rest[..rest.find('>').unwrap_or(rest.len())].trim().to_ascii_lowercase())
}
/// Whether this is a type for the time of the change to the standards.
fn transitional(kind: &str) -> bool {
    kind.strip_prefix("html").is_some_and(|r| r.trim_start().starts_with("public")) && ["xhtml 1.0", "html 4.01"].iter().any(|v| [" transitional//", " frameset//"].iter().any(|t| kind.contains(&format!("-//w3c//dtd {v}{t}"))))
}
/// Whether pages of this type were written for browsers from before the standards.
fn old_type(kind: &str) -> bool {
    let Some(rest) = kind.strip_prefix("html") else { return true };
    let mut ids = rest.split(['"', '\'']).skip(1).step_by(2);
    if !rest.trim_start().starts_with("public") {
        return false;
    }
    let (public, system) = (ids.next().unwrap_or(""), ids.next());
    let Some((owner, dtd)) = public.trim_start_matches("-//").split_once("//dtd ") else { return public == "html" };
    match owner {
        "w3c" if dtd.starts_with("html 4.01 transitional//") || dtd.starts_with("html 4.01 frameset//") => system.is_none(),
        "w3c" => ["html 4.0 transitional//", "html 4.0 frameset//", "html 3", "html experimental", "w3 html"].iter().any(|d| dtd.starts_with(d)),
        _ => ["ietf", "microsoft", "netscape", "w3o", "webtechs", "sun microsystems", "softquad", "sq", "spyglass", "metrius", "advasoft", "as", "o'reilly", "silmaril"].iter().any(|o| owner == *o || o.len() > 2 && owner.starts_with(o)),
    }
}

pub fn parse_html(input: &str) -> Dom {
    parse_document(input, true)
}

/// Parses markup in the context of an element (`innerHTML`, `insertAdjacentHTML`).
pub fn parse_fragment(dom: &mut Dom, context: &str, input: &str, declared: bool) -> Vec<NodeId> {
    let input = &*one_break(input);
    if RAW_TAGS.contains(&context) || RCDATA_TAGS.contains(&context) {
        let text = if RAW_TAGS.contains(&context) { input.to_string() } else { decode_entities(input) };
        return if text.is_empty() { vec![] } else { vec![dom.create_text(&text)] };
    }
    let svg = context == "svg";
    let root = dom.create_element_ns(if context.is_empty() { "div" } else { context }, svg);
    if context == "select" {
        // The real list decides which of the new options are chosen. One for many never does by itself.
        dom.set_attr(root, "multiple", "");
    }
    let root = dom.el(root).unwrap().content.unwrap_or(root);
    let mut p = Parser {
        dom,
        s: input,
        b: input.as_bytes(),
        pos: 0,
        stack: vec![root],
        doc: None,
        in_body: true,
        declared,
    };
    p.run();
    dom.detach_children(root)
}

struct Parser<'a> {
    dom: &'a mut Dom,
    s: &'a str,
    b: &'a [u8],
    pos: usize,
    stack: Vec<NodeId>,
    doc: Option<(NodeId, NodeId, NodeId)>,
    in_body: bool,
    declared: bool,
}

impl Parser<'_> {
    fn run(&mut self) {
        let mut steps = 0u32;
        while self.pos < self.b.len() {
            steps = steps.wrapping_add(1);
            if steps & 0xfff == 0 && crate::limits::full() {
                break;
            }
            if self.b[self.pos] != b'<' {
                let end = self.find_byte(b'<', self.pos);
                self.text(self.pos, end);
                self.pos = end;
                continue;
            }
            match self.b.get(self.pos + 1).copied() {
                Some(b'!') => {
                    if self.s[self.pos..].starts_with("<!--") {
                        let start = self.pos + 4;
                        let rest = &self.s[start..];
                        let (len, skip) = if rest.starts_with('>') {
                            (0, 1)
                        } else {
                            rest.find("-->").map(|i| (i, 3)).unwrap_or((rest.len(), 0))
                        };
                        let c = rest[..len].to_string();
                        let id = self.dom.alloc(NodeKind::Comment(c));
                        let cur = self.cur();
                        self.push_child(cur, id);
                        self.pos = start + len + skip;
                    } else if self.s[self.pos..].starts_with("<![CDATA[") {
                        let start = self.pos + 9;
                        let end = self.s[start..].find("]]>").map(|i| start + i).unwrap_or(self.b.len());
                        let t = self.s[start..end].to_string();
                        self.insert_text(&t);
                        self.pos = (end + 3).min(self.b.len());
                    } else if self.b[self.pos + 2..].get(..7).is_some_and(|b| b.eq_ignore_ascii_case(b"doctype")) {
                        self.pos = self.find_byte(b'>', self.pos) + 1;
                    } else {
                        self.odd_comment(self.pos + 2);
                    }
                }
                Some(b'?') => self.odd_comment(self.pos + 1),
                Some(b'/') if self.b.get(self.pos + 2).is_some_and(|c| !c.is_ascii_alphabetic()) => match self.b[self.pos + 2] {
                    b'>' => self.pos += 3,
                    _ => self.odd_comment(self.pos + 2),
                },
                Some(b'/') => {
                    self.pos += 2;
                    let name = self.tag_name().to_string();
                    self.pos = (self.find_byte(b'>', self.pos) + 1).min(self.b.len());
                    if !name.is_empty() {
                        self.end_tag(&name.to_ascii_lowercase());
                    }
                }
                Some(c) if c.is_ascii_alphabetic() => {
                    self.pos += 1;
                    self.start_tag();
                }
                _ => {
                    self.insert_text("<");
                    self.pos += 1;
                }
            }
        }
    }

    /// Markup that is no tag, such as `<?name>`, is kept as a comment up to the next `>`.
    fn odd_comment(&mut self, start: usize) {
        let end = self.find_byte(b'>', start);
        let id = self.dom.alloc(NodeKind::Comment(self.s[start..end].to_string()));
        let cur = self.cur();
        self.push_child(cur, id);
        self.pos = (end + 1).min(self.b.len());
    }

    fn find_byte(&self, c: u8, from: usize) -> usize {
        self.b[from..].iter().position(|&x| x == c).map(|i| from + i).unwrap_or(self.b.len())
    }
    /// Where new nodes go. Below a certain depth they are put next to each other.
    fn cur(&self) -> NodeId {
        self.stack[self.stack.len().min(crate::limits::OPEN) - 1]
    }
    fn cur_tag(&self) -> &str {
        self.dom.tag(*self.stack.last().unwrap())
    }
    /// The open elements that a tag looks through, the innermost first. More than these
    /// are only open in documents made to waste time.
    fn within(&self, from: usize) -> std::iter::Rev<std::ops::Range<usize>> {
        (from.max(self.stack.len().saturating_sub(crate::limits::OPEN * 2))..self.stack.len()).rev()
    }
    /// Appends without going through `detach` (the node is always fresh here).
    fn push_child(&mut self, parent: NodeId, child: NodeId) {
        let parent = self.dom.el(parent).and_then(|e| e.content).unwrap_or(parent);
        self.dom.nodes[parent as usize].children.push(child);
        self.dom.nodes[child as usize].parent = Some(parent);
        self.dom.options_added(parent, child);
    }

    fn enter_body(&mut self) {
        if let Some((html, _, body)) = self.doc {
            if !self.in_body {
                self.in_body = true;
                self.stack = vec![html, body];
            }
        }
    }

    fn text(&mut self, start: usize, end: usize) {
        let raw = &self.s[start..end];
        if !self.in_body && raw.trim().is_empty() {
            return;
        }
        let t = decode_entities(raw);
        self.insert_text(&t);
    }

    fn insert_text(&mut self, t: &str) {
        if !self.in_body && !(self.stack.len() > 2) {
            self.enter_body();
        }
        let cur = self.cur();
        // Whitespace between table rows/cells is dropped, as the spec's table modes do.
        if t.trim().is_empty() && matches!(self.cur_tag(), "table" | "tbody" | "thead" | "tfoot" | "tr" | "colgroup" | "select") {
            return;
        }
        let target = self.dom.el(cur).and_then(|e| e.content).unwrap_or(cur);
        if let Some(&last) = self.dom.children(target).last() {
            if let NodeKind::Text(prev) = &mut self.dom.nodes[last as usize].kind {
                prev.push_str(t);
                return;
            }
        }
        let id = self.dom.create_text(t);
        self.push_child(cur, id);
    }

    fn tag_name(&mut self) -> &str {
        let st = self.pos;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c.is_ascii_whitespace() || c == b'>' || c == b'/' {
                break;
            }
            self.pos += 1;
        }
        &self.s[st..self.pos]
    }

    fn skip_ws(&mut self) {
        while self.pos < self.b.len() && self.b[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    /// Returns (attributes, self_closing).
    fn attributes(&mut self, keep_case: bool) -> (Vec<(String, String)>, bool) {
        let mut out: Vec<(String, String)> = Vec::new();
        loop {
            self.skip_ws();
            let Some(&c) = self.b.get(self.pos) else { return (out, false) };
            if c == b'>' {
                self.pos += 1;
                return (out, false);
            }
            if c == b'/' {
                self.pos += 1;
                if self.b.get(self.pos) == Some(&b'>') {
                    self.pos += 1;
                    return (out, true);
                }
                continue;
            }
            let st = self.pos;
            self.pos += 1;
            while self.pos < self.b.len() {
                let c = self.b[self.pos];
                if c.is_ascii_whitespace() || matches!(c, b'=' | b'>' | b'/') {
                    break;
                }
                self.pos += 1;
            }
            let name = &self.s[st..self.pos];
            let name = if keep_case { name.to_string() } else { name.to_ascii_lowercase() };
            self.skip_ws();
            let mut value = String::new();
            if self.b.get(self.pos) == Some(&b'=') {
                self.pos += 1;
                self.skip_ws();
                match self.b.get(self.pos) {
                    Some(&q @ (b'"' | b'\'')) => {
                        let st = self.pos + 1;
                        let end = self.find_byte(q, st);
                        value = decode_entities(&self.s[st..end]);
                        self.pos = (end + 1).min(self.b.len());
                    }
                    Some(_) => {
                        let st = self.pos;
                        while self.pos < self.b.len() && !self.b[self.pos].is_ascii_whitespace() && self.b[self.pos] != b'>' {
                            self.pos += 1;
                        }
                        value = decode_entities(&self.s[st..self.pos]);
                    }
                    None => {}
                }
            }
            if !out.iter().any(|(k, _)| *k == name) {
                out.push((name, value));
            }
        }
    }

    fn start_tag(&mut self) {
        let in_svg = self.dom.el(self.cur()).is_some_and(|e| e.svg && e.tag != "foreignObject");
        let raw_name = self.tag_name().to_string();
        let mut tag = if in_svg { raw_name } else { raw_name.to_ascii_lowercase() };
        let svg = in_svg || tag == "svg" || tag == "math";
        let (attrs, self_closing) = self.attributes(svg);

        if let Some((html, head, body)) = self.doc {
            match tag.as_str() {
                "html" | "body" => {
                    let target = if tag == "html" { html } else { body };
                    for (k, v) in attrs {
                        if self.dom.attr(target, &k).is_none() {
                            self.dom.set_attr(target, &k, &v);
                        }
                    }
                    if tag == "body" {
                        self.enter_body();
                    }
                    return;
                }
                "head" => {
                    for (k, v) in attrs {
                        self.dom.set_attr(head, &k, &v);
                    }
                    return;
                }
                _ => {}
            }
            if !self.in_body && self.stack.len() <= 2 && !HEAD_TAGS.contains(&tag.as_str()) {
                self.enter_body();
            }
        }
        if tag == "image" && !svg {
            tag = "img".into();
        }
        if !svg {
            self.implied_end_tags(&tag);
        }

        if self.declared && tag == "template" && !svg && self.shadow_tree(&attrs) {
            return;
        }
        let id = self.dom.create_element_ns(&tag, svg);
        {
            let e = self.dom.el_mut(id).unwrap();
            if let Some((_, c)) = attrs.iter().find(|(k, _)| k == "class") {
                e.classes = c.split_ascii_whitespace().map(str::to_string).collect();
            }
            e.attrs = attrs;
        }
        let cur = self.cur();
        self.push_child(cur, id);

        if (svg && self_closing) || (!svg && VOID_TAGS.contains(&tag.as_str())) {
            return;
        }
        // Authors begin such text on a line of its own.
        if !svg && matches!(tag.as_str(), "pre" | "textarea" | "listing") && self.b.get(self.pos) == Some(&b'\n') {
            self.pos += 1;
        }
        if !svg && (RAW_TAGS.contains(&tag.as_str()) || RCDATA_TAGS.contains(&tag.as_str())) {
            let st = self.pos;
            let end = self.find_close(&tag, st);
            let raw = &self.s[st..end];
            if !raw.is_empty() {
                let t = if RCDATA_TAGS.contains(&tag.as_str()) { decode_entities(raw) } else { raw.to_string() };
                let tn = self.dom.create_text(&t);
                self.push_child(id, tn);
            }
            self.pos = (self.find_byte(b'>', end.min(self.b.len())) + 1).min(self.b.len());
            return;
        }
        self.stack.push(id);
    }

    /// `<template shadowrootmode>`: what follows goes to a shadow tree of the element around.
    fn shadow_tree(&mut self, attrs: &[(String, String)]) -> bool {
        let get = |k: &str| attrs.iter().find(|a| a.0 == k).map(|a| a.1.to_ascii_lowercase());
        let mode = match get("shadowrootmode").as_deref() {
            Some("open") => 1,
            Some("closed") => 2,
            _ => return false,
        };
        let host = self.cur();
        let inside = self.doc.is_none() && self.stack.len() == 1;
        if inside || self.stack.len() >= crate::limits::OPEN || self.dom.el(host).is_none_or(|e| e.svg || e.shadow.is_some() || !Dom::hosts(&e.tag)) {
            return false;
        }
        let root = self.dom.attach_shadow(host);
        self.dom.el_mut(host).unwrap().declared = mode | if get("shadowrootdelegatesfocus").is_some() { 4 } else { 0 };
        // Stands for the tree while the parser is in it, and is not part of the document.
        let t = self.dom.create_element("template");
        self.dom.el_mut(t).unwrap().content = Some(root);
        self.stack.push(t);
        true
    }

    fn find_close(&self, tag: &str, from: usize) -> usize {
        let t = tag.as_bytes();
        let mut i = from;
        while i + 2 + t.len() <= self.b.len() {
            if self.b[i] == b'<'
                && self.b[i + 1] == b'/'
                && self.b[i + 2..i + 2 + t.len()].eq_ignore_ascii_case(t)
                && self.b.get(i + 2 + t.len()).is_none_or(|c| c.is_ascii_whitespace() || matches!(c, b'>' | b'/'))
            {
                return i;
            }
            i += 1;
        }
        self.b.len()
    }

    /// Pops up to and including the nearest `tags` element unless a boundary intervenes.
    fn close_in_scope(&mut self, tags: &[&str], bounds: &[&str]) -> bool {
        for i in self.within(1) {
            let t = self.dom.tag(self.stack[i]);
            if tags.contains(&t) {
                self.stack.truncate(i);
                return true;
            }
            if bounds.contains(&t) {
                return false;
            }
        }
        false
    }

    fn implied_end_tags(&mut self, tag: &str) {
        match tag {
            "li" => {
                self.close_in_scope(&["li"], &["ul", "ol", "menu", "table", "td", "th", "button", "template", "div", "section"]);
            }
            "dt" | "dd" => {
                self.close_in_scope(&["dt", "dd"], &["dl", "table", "td", "th", "button", "template"]);
            }
            "option" | "optgroup" => {
                self.leave(&["option"]);
                if tag == "optgroup" {
                    self.leave(&["optgroup"]);
                }
            }
            "tr" => {
                self.close_in_scope(&["tr"], &["table", "template"]);
                if self.cur_tag() == "table" {
                    self.open_implied("tbody");
                }
            }
            "td" | "th" => {
                self.close_in_scope(&["td", "th"], &["tr", "table", "template"]);
                if self.cur_tag() == "table" {
                    self.open_implied("tbody");
                }
                if matches!(self.cur_tag(), "tbody" | "thead" | "tfoot") {
                    self.open_implied("tr");
                }
            }
            "tbody" | "thead" | "tfoot" | "caption" | "colgroup" => {
                self.close_in_scope(&["tbody", "thead", "tfoot", "colgroup", "caption"], &["table", "template"]);
            }
            "a" | "nobr" => {
                self.close_in_scope(&[tag], SCOPE);
            }
            "button" => {
                self.close_in_scope(&["button"], &["html", "table", "template"]);
            }
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog"
            | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "form"
            | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hgroup" | "hr" | "main"
            | "menu" | "nav" | "ol" | "p" | "pre" | "section" | "summary" | "table" | "ul" => {
                self.close_in_scope(&["p"], SCOPE);
                if tag.len() == 2 && tag.as_bytes()[1].is_ascii_digit() {
                    self.leave(&["h1", "h2", "h3", "h4", "h5", "h6"]);
                }
            }
            _ => {}
        }
    }
    /// Closes the current element if it is one of `tags`; never the root.
    fn leave(&mut self, tags: &[&str]) {
        if self.stack.len() > 1 && tags.contains(&self.cur_tag()) {
            self.stack.pop();
        }
    }

    fn open_implied(&mut self, tag: &str) {
        let id = self.dom.create_element(tag);
        let cur = self.cur();
        self.push_child(cur, id);
        self.stack.push(id);
    }

    fn end_tag(&mut self, tag: &str) {
        match tag {
            "head" => {
                if self.doc.is_some() && !self.in_body {
                    self.stack.truncate(2);
                }
                return;
            }
            "html" | "body" => return,
            "br" => {
                self.enter_body();
                let id = self.dom.create_element("br");
                let cur = self.cur();
                self.push_child(cur, id);
                return;
            }
            _ => {}
        }
        let bounds: &[&str] = match tag {
            "table" | "template" | "tr" | "td" | "th" | "tbody" | "thead" | "tfoot" => &["template"],
            _ => &["table", "td", "th", "template"],
        };
        let floor = if self.doc.is_some() { 2 } else { 1 };
        for i in self.within(floor) {
            let t = self.dom.tag(self.stack[i]);
            if t.eq_ignore_ascii_case(tag) {
                self.stack.truncate(i);
                return;
            }
            if bounds.contains(&t) {
                return;
            }
        }
        if tag == "p" {
            let id = self.dom.create_element("p");
            let cur = self.cur();
            self.push_child(cur, id);
        }
    }
}

pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match decode_one(rest) {
            Some((t, len)) => {
                out.push_str(&t);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_one(s: &str) -> Option<(String, usize)> {
    let b = s.as_bytes();
    if b.get(1) == Some(&b'#') {
        let hex = matches!(b.get(2), Some(b'x' | b'X'));
        let st = if hex { 3 } else { 2 };
        let mut e = st;
        while e < b.len() && if hex { b[e].is_ascii_hexdigit() } else { b[e].is_ascii_digit() } {
            e += 1;
        }
        let code = u32::from_str_radix(&s[st..e], if hex { 16 } else { 10 }).ok()?;
        const W1252: [u32; 32] = [
            0x20AC, 0x81, 0x201A, 0x192, 0x201E, 0x2026, 0x2020, 0x2021, 0x2C6, 0x2030, 0x160, 0x2039, 0x152, 0x8D,
            0x17D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x2DC, 0x2122, 0x161, 0x203A,
            0x153, 0x9D, 0x17E, 0x178,
        ];
        let code = if (0x80..0xA0).contains(&code) { W1252[(code - 0x80) as usize] } else { code };
        let ch = char::from_u32(code).filter(|&c| c != '\0').unwrap_or('\u{fffd}');
        return Some((ch.to_string(), e + usize::from(b.get(e) == Some(&b';'))));
    }
    let mut e = 1;
    while e < b.len() && b[e].is_ascii_alphanumeric() {
        e += 1;
    }
    let name = &s[1..e];
    if b.get(e) == Some(&b';') {
        if let Some(c) = named(name) {
            return Some((c.to_string(), e + 1));
        }
    }
    // Legacy entities are valid without a semicolon.
    for n in ["nbsp", "copy", "quot", "amp", "reg", "lt", "gt"] {
        if name == n {
            return Some((named(n)?.to_string(), e));
        }
    }
    None
}

fn named(n: &str) -> Option<&'static str> {
    const T: &[(&str, &str)] = &[
        ("amp", "&"), ("AMP", "&"), ("lt", "<"), ("LT", "<"), ("gt", ">"), ("GT", ">"), ("quot", "\""), ("apos", "'"),
        ("nbsp", "\u{a0}"), ("iexcl", "¡"), ("cent", "¢"), ("pound", "£"), ("curren", "¤"), ("yen", "¥"),
        ("brvbar", "¦"), ("sect", "§"), ("uml", "¨"), ("copy", "©"), ("ordf", "ª"), ("laquo", "«"), ("not", "¬"),
        ("shy", "\u{ad}"), ("reg", "®"), ("macr", "¯"), ("deg", "°"), ("plusmn", "±"), ("sup2", "²"), ("sup3", "³"),
        ("acute", "´"), ("micro", "µ"), ("para", "¶"), ("middot", "·"), ("cedil", "¸"), ("sup1", "¹"), ("ordm", "º"),
        ("raquo", "»"), ("frac14", "¼"), ("frac12", "½"), ("frac34", "¾"), ("iquest", "¿"), ("Agrave", "À"),
        ("Aacute", "Á"), ("Acirc", "Â"), ("Atilde", "Ã"), ("Auml", "Ä"), ("Aring", "Å"), ("AElig", "Æ"),
        ("Ccedil", "Ç"), ("Egrave", "È"), ("Eacute", "É"), ("Ecirc", "Ê"), ("Euml", "Ë"), ("Igrave", "Ì"),
        ("Iacute", "Í"), ("Icirc", "Î"), ("Iuml", "Ï"), ("Ntilde", "Ñ"), ("Ograve", "Ò"), ("Oacute", "Ó"),
        ("Ocirc", "Ô"), ("Otilde", "Õ"), ("Ouml", "Ö"), ("times", "×"), ("Oslash", "Ø"), ("Ugrave", "Ù"),
        ("Uacute", "Ú"), ("Ucirc", "Û"), ("Uuml", "Ü"), ("Yacute", "Ý"), ("szlig", "ß"), ("agrave", "à"),
        ("aacute", "á"), ("acirc", "â"), ("atilde", "ã"), ("auml", "ä"), ("aring", "å"), ("aelig", "æ"),
        ("ccedil", "ç"), ("egrave", "è"), ("eacute", "é"), ("ecirc", "ê"), ("euml", "ë"), ("igrave", "ì"),
        ("iacute", "í"), ("icirc", "î"), ("iuml", "ï"), ("ntilde", "ñ"), ("ograve", "ò"), ("oacute", "ó"),
        ("ocirc", "ô"), ("otilde", "õ"), ("ouml", "ö"), ("divide", "÷"), ("oslash", "ø"), ("ugrave", "ù"),
        ("uacute", "ú"), ("ucirc", "û"), ("uuml", "ü"), ("yacute", "ý"), ("yuml", "ÿ"), ("OElig", "Œ"),
        ("oelig", "œ"), ("Scaron", "Š"), ("scaron", "š"), ("Scedil", "Ş"), ("scedil", "ş"), ("Gbreve", "Ğ"),
        ("gbreve", "ğ"), ("Idot", "İ"), ("inodot", "ı"), ("imath", "ı"), ("ensp", "\u{2002}"), ("emsp", "\u{2003}"),
        ("thinsp", "\u{2009}"), ("zwnj", "\u{200c}"), ("zwj", "\u{200d}"), ("lrm", "\u{200e}"), ("rlm", "\u{200f}"),
        ("ndash", "–"), ("mdash", "—"), ("lsquo", "‘"), ("rsquo", "’"), ("sbquo", "‚"), ("ldquo", "“"),
        ("rdquo", "”"), ("bdquo", "„"), ("dagger", "†"), ("Dagger", "‡"), ("bull", "•"), ("hellip", "…"),
        ("permil", "‰"), ("prime", "′"), ("Prime", "″"), ("lsaquo", "‹"), ("rsaquo", "›"), ("euro", "€"),
        ("trade", "™"), ("larr", "←"), ("uarr", "↑"), ("rarr", "→"), ("darr", "↓"), ("harr", "↔"), ("rArr", "⇒"),
        ("lArr", "⇐"), ("hArr", "⇔"), ("forall", "∀"), ("part", "∂"), ("exist", "∃"), ("empty", "∅"), ("nabla", "∇"),
        ("isin", "∈"), ("prod", "∏"), ("sum", "∑"), ("minus", "−"), ("lowast", "∗"), ("radic", "√"),
        ("infin", "∞"), ("cap", "∩"), ("cup", "∪"), ("int", "∫"), ("asymp", "≈"), ("ne", "≠"), ("equiv", "≡"),
        ("le", "≤"), ("ge", "≥"), ("sub", "⊂"), ("sup", "⊃"), ("sdot", "⋅"), ("Alpha", "Α"), ("Beta", "Β"),
        ("Gamma", "Γ"), ("Delta", "Δ"), ("Omega", "Ω"), ("Sigma", "Σ"), ("Pi", "Π"), ("alpha", "α"), ("beta", "β"),
        ("gamma", "γ"), ("delta", "δ"), ("epsilon", "ε"), ("theta", "θ"), ("lambda", "λ"), ("mu", "μ"), ("pi", "π"),
        ("sigma", "σ"), ("tau", "τ"), ("phi", "φ"), ("omega", "ω"), ("loz", "◊"), ("spades", "♠"), ("clubs", "♣"),
        ("hearts", "♥"), ("diams", "♦"), ("check", "✓"), ("star", "☆"), ("starf", "★"), ("times", "×"),
        ("lbrace", "{"), ("rbrace", "}"), ("lbrack", "["), ("rbrack", "]"), ("lpar", "("), ("rpar", ")"),
        ("colon", ":"), ("comma", ","), ("period", "."), ("sol", "/"), ("num", "#"), ("excl", "!"), ("quest", "?"),
        ("equals", "="), ("plus", "+"), ("percnt", "%"), ("dollar", "$"), ("commat", "@"), ("lowbar", "_"),
        ("vert", "|"), ("hyphen", "‐"), ("NewLine", "\n"), ("Tab", "\t"), ("zwsp", "\u{200b}"),
    ];
    T.iter().find(|(k, _)| *k == n).map(|(_, v)| *v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_from_before_the_standards() {
        let quirks = |s: &str| parse_html(s).quirks;
        for s in ["", "<html><p>x", "x<!doctype html>", "<!DOCTYPE>", "<!doctype foo>", "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01 Transitional//EN\">", "<!doctype html public '-//W3C//DTD HTML 3.2 Final//EN'>", "<!DOCTYPE HTML PUBLIC \"-//IETF//DTD HTML//EN\">"] {
            assert!(quirks(s), "{s}");
        }
        for s in ["<!DOCTYPE html>", "\u{feff}\n<!-- a > b --> <!doctype HTML ><p>", "<?xml version='1.0'?><!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"x.dtd\">", "<!DOCTYPE html SYSTEM 'about:legacy-compat'>", "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01 Transitional//EN\" \"http://www.w3.org/TR/html4/loose.dtd\">", "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\">", "<!doctype html"] {
            assert!(!quirks(s), "{s}");
        }
    }

    #[test]
    fn builds_document_with_implied_tags_and_entities() {
        let d = parse_html(
            "<!doctype html><title>Oxide &amp; Rust</title><p>Hello<br>World<p class='lead x'>Second &mdash; par\
             <ul><li>a<li>b</ul><table><tr><td>1<td>2</table>",
        );
        assert_eq!(d.title().as_deref(), Some("Oxide & Rust"));
        let body = d.find_tag(DOCUMENT, "body").unwrap();
        let tags: Vec<&str> = d.children(body).iter().map(|&c| d.tag(c)).collect();
        assert_eq!(tags, ["p", "p", "ul", "table"]);
        let ul = d.children(body)[2];
        assert_eq!(d.children(ul).len(), 2);
        assert!(d.find_tag(DOCUMENT, "tbody").is_some());
        assert_eq!(d.descendants(body).iter().filter(|&&n| d.tag(n) == "td").count(), 2);
        assert!(d.text_content(body).contains("Second — par"));
    }

    #[test]
    fn fragment_and_serialization_round_trip() {
        let mut d = Dom::new();
        let k = parse_fragment(&mut d, "div", "<b title=\"a&quot;b\">x&lt;y</b><img src=q><template><i>t</i></template>", false);
        assert_eq!(k.len(), 3);
        assert_eq!(d.outer_html(k[0]), "<b title=\"a&quot;b\">x&lt;y</b>");
        assert_eq!(d.outer_html(k[2]), "<template><i>t</i></template>");
    }
}

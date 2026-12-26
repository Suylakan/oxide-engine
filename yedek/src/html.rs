use std::collections::HashMap;

use crate::dom::{Node, NodeKind};

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

const RAW_TEXT_TAGS: &[&str] = &["script", "style", "title", "textarea"];

/// Fault-tolerant HTML parser built from scratch.
pub fn parse_html(input: &str) -> Node {
    let mut parser = HtmlParser {
        input: input.as_bytes(),
        pos: 0,
    };
    let children = parser.parse_nodes(&[]);
    Node::document(children)
}

struct HtmlParser<'a> {
    input: &'a [u8],
    pos: usize,
}

impl<'a> HtmlParser<'a> {
    fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn starts_with(&self, s: &str) -> bool {
        self.input[self.pos..].starts_with(s.as_bytes())
    }

    fn starts_with_ignore_ascii_case(&self, s: &str) -> bool {
        let bytes = s.as_bytes();
        if self.pos + bytes.len() > self.input.len() {
            return false;
        }
        self.input[self.pos..self.pos + bytes.len()].eq_ignore_ascii_case(bytes)
    }

    fn consume_whitespace(&mut self) {
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_nodes(&mut self, open_stack: &[String]) -> Vec<Node> {
        let mut nodes = Vec::new();
        while !self.eof() {
            if self.starts_with("</") {
                let save = self.pos;
                self.pos += 2;
                let close_tag = self.parse_tag_name();
                self.skip_until_gt();
                if open_stack.iter().any(|t| t == &close_tag) {
                    // Rewind so the matching ancestor closes itself
                    self.pos = save;
                    break;
                }
                // Stray closing tag: ignore
                continue;
            }

            if self.starts_with("<!--") {
                self.skip_comment();
                continue;
            }

            if self.starts_with("<!") || self.starts_with("<?") {
                self.skip_until_gt();
                continue;
            }

            if self.peek() == Some(b'<') {
                // Check for implicit close (e.g., <p> inside <p>, <li> inside <li>)
                let save = self.pos;
                self.pos += 1;
                if self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
                    let next_tag = self.parse_tag_name();
                    self.pos = save;
                    if let Some(parent) = open_stack.last() {
                        if should_implicitly_close(parent, &next_tag) {
                            break;
                        }
                    }
                    if let Some(el) = self.parse_element(open_stack) {
                        nodes.push(el);
                    }
                } else {
                    // Stray '<' in text
                    self.pos = save + 1;
                    push_text(&mut nodes, "<".to_string());
                }
            } else {
                let text = self.parse_text();
                if !text.is_empty() {
                    push_text(&mut nodes, decode_entities(&text));
                }
            }
        }
        nodes
    }

    fn parse_element(&mut self, open_stack: &[String]) -> Option<Node> {
        self.pos += 1; // '<'
        let tag = self.parse_tag_name();
        if tag.is_empty() {
            return None;
        }
        let attrs = self.parse_attributes();
        let mut self_closing = false;
        if self.starts_with("/>") {
            self_closing = true;
            self.pos += 2;
        } else if self.peek() == Some(b'>') {
            self.pos += 1;
        }

        if self_closing || VOID_TAGS.contains(&tag.as_str()) {
            return Some(Node::element(tag, attrs, Vec::new()));
        }

        if RAW_TEXT_TAGS.contains(&tag.as_str()) {
            let raw = self.parse_raw_text(&tag);
            let children = if raw.is_empty() {
                Vec::new()
            } else {
                let content = if tag == "title" || tag == "textarea" {
                    decode_entities(&raw)
                } else {
                    raw
                };
                vec![Node::text(content)]
            };
            return Some(Node::element(tag, attrs, children));
        }

        let mut next_stack = open_stack.to_vec();
        next_stack.push(tag.clone());
        let children = self.parse_nodes(&next_stack);

        // Consume matching closing tag if present
        if self.starts_with("</") {
            let save = self.pos;
            self.pos += 2;
            let close_tag = self.parse_tag_name();
            if close_tag == tag {
                self.skip_until_gt();
            } else {
                self.pos = save;
            }
        }

        Some(Node::element(tag, attrs, children))
    }

    fn parse_raw_text(&mut self, tag: &str) -> String {
        let start = self.pos;
        let close_marker = format!("</{tag}");
        while !self.eof() {
            if self.starts_with_ignore_ascii_case(&close_marker) {
                let after = self.pos + close_marker.len();
                if self
                    .input
                    .get(after)
                    .is_none_or(|b| *b == b'>' || b.is_ascii_whitespace())
                {
                    let raw = String::from_utf8_lossy(&self.input[start..self.pos]).into_owned();
                    self.pos = after;
                    self.skip_until_gt();
                    return raw;
                }
            }
            self.pos += 1;
        }
        String::from_utf8_lossy(&self.input[start..self.pos]).into_owned()
    }

    fn parse_tag_name(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b':' {
                self.pos += 1;
            } else {
                break;
            }
        }
        String::from_utf8_lossy(&self.input[start..self.pos]).to_ascii_lowercase()
    }

    fn parse_attributes(&mut self) -> HashMap<String, String> {
        let mut attrs = HashMap::new();
        loop {
            self.consume_whitespace();
            if self.eof() || self.peek() == Some(b'>') || self.starts_with("/>") {
                break;
            }
            let name = self.parse_attr_name();
            if name.is_empty() {
                self.pos += 1;
                continue;
            }
            self.consume_whitespace();
            let value = if self.peek() == Some(b'=') {
                self.pos += 1;
                self.consume_whitespace();
                decode_entities(&self.parse_attr_value())
            } else {
                String::new()
            };
            attrs.insert(name, value);
        }
        attrs
    }

    fn parse_attr_name(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if !b.is_ascii_whitespace() && b != b'=' && b != b'>' && b != b'/' {
                self.pos += 1;
            } else {
                break;
            }
        }
        String::from_utf8_lossy(&self.input[start..self.pos]).to_ascii_lowercase()
    }

    fn parse_attr_value(&mut self) -> String {
        match self.peek() {
            Some(q @ (b'"' | b'\'')) => {
                self.pos += 1;
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if b == q {
                        let s = String::from_utf8_lossy(&self.input[start..self.pos]).into_owned();
                        self.pos += 1;
                        return s;
                    }
                    self.pos += 1;
                }
                String::from_utf8_lossy(&self.input[start..self.pos]).into_owned()
            }
            _ => {
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if !b.is_ascii_whitespace() && b != b'>' {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                String::from_utf8_lossy(&self.input[start..self.pos]).into_owned()
            }
        }
    }

    fn parse_text(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b'<' {
                break;
            }
            self.pos += 1;
        }
        String::from_utf8_lossy(&self.input[start..self.pos]).into_owned()
    }

    fn skip_comment(&mut self) {
        self.pos += 4; // "<!--"
        while !self.eof() {
            if self.starts_with("-->") {
                self.pos += 3;
                return;
            }
            self.pos += 1;
        }
    }

    fn skip_until_gt(&mut self) {
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'>' {
                return;
            }
        }
    }
}

fn push_text(nodes: &mut Vec<Node>, text: String) {
    if let Some(last) = nodes.last_mut() {
        if let NodeKind::Text(existing) = &mut last.kind {
            existing.push_str(&text);
            return;
        }
    }
    nodes.push(Node::text(text));
}

fn should_implicitly_close(parent: &str, next_tag: &str) -> bool {
    match parent {
        "p" => matches!(
            next_tag,
            "p" | "div"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "ul"
                | "ol"
                | "pre"
                | "blockquote"
                | "hr"
                | "table"
                | "section"
                | "article"
                | "header"
                | "footer"
                | "nav"
                | "main"
        ),
        "li" => next_tag == "li",
        "dt" | "dd" => matches!(next_tag, "dt" | "dd"),
        "tr" => next_tag == "tr",
        "td" | "th" => matches!(next_tag, "td" | "th" | "tr"),
        "option" => next_tag == "option",
        _ => false,
    }
}

pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi) = bytes[i + 1..].iter().position(|&b| b == b';') {
                if semi <= 12 {
                    let entity = &s[i + 1..i + 1 + semi];
                    if let Some(decoded) = decode_single_entity(entity) {
                        out.push_str(&decoded);
                        i += semi + 2;
                        continue;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_single_entity(entity: &str) -> Option<String> {
    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    if let Some(dec) = entity.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    let s = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "bull" => "•",
        "middot" => "·",
        "laquo" => "«",
        "raquo" => "»",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "larr" => "←",
        "rarr" => "→",
        _ => return None,
    };
    Some(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_html_with_entities_and_void_tags() {
        let doc = parse_html(
            r#"<!doctype html>
            <html><head><title>Oxide &amp; Rust</title></head>
            <body>
              <!-- comment -->
              <p>Hello<br>World
              <p class="lead">Second &mdash; paragraph</p>
              <img src="logo.png" alt="Logo">
            </body></html>"#,
        );
        assert_eq!(doc.find_title().as_deref(), Some("Oxide & Rust"));
        assert!(doc.text_content().contains("Second — paragraph"));
    }
}

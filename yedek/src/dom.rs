use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_NODE_UID: AtomicU64 = AtomicU64::new(1);

fn next_uid() -> u64 {
    NEXT_NODE_UID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone)]
pub struct Node {
    pub uid: u64,
    pub kind: NodeKind,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone)]
pub enum NodeKind {
    Document,
    Element(ElementData),
    Text(String),
}

#[derive(Debug, Clone)]
pub struct ElementData {
    pub tag: String,
    pub attrs: HashMap<String, String>,
}

impl Node {
    pub fn document(children: Vec<Node>) -> Self {
        Self {
            uid: next_uid(),
            kind: NodeKind::Document,
            children,
        }
    }

    pub fn element(tag: String, attrs: HashMap<String, String>, children: Vec<Node>) -> Self {
        Self {
            uid: next_uid(),
            kind: NodeKind::Element(ElementData { tag, attrs }),
            children,
        }
    }

    pub fn text(data: String) -> Self {
        Self {
            uid: next_uid(),
            kind: NodeKind::Text(data),
            children: Vec::new(),
        }
    }

    pub fn as_element(&self) -> Option<&ElementData> {
        match &self.kind {
            NodeKind::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn as_element_mut(&mut self) -> Option<&mut ElementData> {
        match &mut self.kind {
            NodeKind::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn text_content(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        match &self.kind {
            NodeKind::Text(t) => out.push_str(t),
            _ => {
                for c in &self.children {
                    c.collect_text(out);
                }
            }
        }
    }

    pub fn find_by_uid(&self, uid: u64) -> Option<&Node> {
        if self.uid == uid {
            return Some(self);
        }
        for c in &self.children {
            if let Some(found) = c.find_by_uid(uid) {
                return Some(found);
            }
        }
        None
    }

    pub fn find_by_uid_mut(&mut self, uid: u64) -> Option<&mut Node> {
        if self.uid == uid {
            return Some(self);
        }
        for c in &mut self.children {
            if let Some(found) = c.find_by_uid_mut(uid) {
                return Some(found);
            }
        }
        None
    }

    pub fn find_by_id(&self, id: &str) -> Option<u64> {
        if let Some(el) = self.as_element() {
            if el.id() == Some(id) {
                return Some(self.uid);
            }
        }
        for c in &self.children {
            if let Some(uid) = c.find_by_id(id) {
                return Some(uid);
            }
        }
        None
    }

    pub fn find_by_tag(&self, tag: &str) -> Option<u64> {
        if let Some(el) = self.as_element() {
            if el.tag.eq_ignore_ascii_case(tag) {
                return Some(self.uid);
            }
        }
        for c in &self.children {
            if let Some(uid) = c.find_by_tag(tag) {
                return Some(uid);
            }
        }
        None
    }

    pub fn query_selector(&self, sel: &str) -> Option<u64> {
        self.query_selector_all(sel).into_iter().next()
    }

    pub fn query_selector_all(&self, sel: &str) -> Vec<u64> {
        let mut out = Vec::new();
        self.collect_matching_selector(sel.trim(), &mut out);
        out
    }

    fn collect_matching_selector(&self, sel: &str, out: &mut Vec<u64>) {
        if let Some(el) = self.as_element() {
            let matched = if let Some(id) = sel.strip_prefix('#') {
                el.id() == Some(id)
            } else if let Some(cls) = sel.strip_prefix('.') {
                el.classes().iter().any(|c| *c == cls)
            } else if let Some((tag, cls)) = sel.split_once('.') {
                el.tag.eq_ignore_ascii_case(tag) && el.classes().iter().any(|c| *c == cls)
            } else {
                el.tag.eq_ignore_ascii_case(sel)
            };
            if matched {
                out.push(self.uid);
            }
        }
        for c in &self.children {
            c.collect_matching_selector(sel, out);
        }
    }

    pub fn remove_by_uid(&mut self, target_uid: u64) -> bool {
        if let Some(pos) = self.children.iter().position(|c| c.uid == target_uid) {
            self.children.remove(pos);
            return true;
        }
        for c in &mut self.children {
            if c.remove_by_uid(target_uid) {
                return true;
            }
        }
        false
    }

    pub fn find_parent_uid(&self, target_uid: u64) -> Option<u64> {
        for c in &self.children {
            if c.uid == target_uid {
                return Some(self.uid);
            }
            if let Some(p) = c.find_parent_uid(target_uid) {
                return Some(p);
            }
        }
        None
    }

    pub fn find_next_sibling_uid(&self, target_uid: u64) -> Option<u64> {
        for (i, c) in self.children.iter().enumerate() {
            if c.uid == target_uid {
                return self.children.get(i + 1).map(|n| n.uid);
            }
            if let Some(s) = c.find_next_sibling_uid(target_uid) {
                return Some(s);
            }
        }
        None
    }

    pub fn clone_deep(&self) -> Node {
        Node {
            uid: next_uid(),
            kind: self.kind.clone(),
            children: self.children.iter().map(|c| c.clone_deep()).collect(),
        }
    }

    pub fn inner_html(&self) -> String {
        let mut out = String::new();
        for c in &self.children {
            c.serialize_html(&mut out);
        }
        out
    }

    fn serialize_html(&self, out: &mut String) {
        match &self.kind {
            NodeKind::Document => {
                for c in &self.children {
                    c.serialize_html(out);
                }
            }
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Element(el) => {
                out.push('<');
                out.push_str(&el.tag);
                for (k, v) in &el.attrs {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    out.push_str(v);
                    out.push('"');
                }
                out.push('>');
                for c in &self.children {
                    c.serialize_html(out);
                }
                out.push_str("</");
                out.push_str(&el.tag);
                out.push('>');
            }
        }
    }

    pub fn collect_inline_scripts(&self, out: &mut Vec<String>) {
        if let Some(el) = self.as_element() {
            if el.tag == "script" && el.attr("src").is_none() {
                let is_js = match el.attr("type").map(|t| t.trim().to_ascii_lowercase()) {
                    None => true,
                    Some(t) if t.is_empty() => true,
                    Some(t) => matches!(
                        t.as_str(),
                        "text/javascript"
                            | "application/javascript"
                            | "text/ecmascript"
                            | "application/ecmascript"
                            | "module"
                    ),
                };
                if is_js {
                    let code = self.text_content();
                    if !code.trim().is_empty() {
                        out.push(code);
                    }
                }
                return;
            }
        }
        for c in &self.children {
            c.collect_inline_scripts(out);
        }
    }

    pub fn collect_script_srcs(&self, out: &mut Vec<String>) {
        if let Some(el) = self.as_element() {
            if el.tag == "script" {
                if let Some(src) = el.attr("src") {
                    let s = src.trim();
                    if !s.is_empty() {
                        out.push(s.to_string());
                    }
                }
                return;
            }
        }
        for c in &self.children {
            c.collect_script_srcs(out);
        }
    }

    pub fn collect_script_onloads(&self, out: &mut Vec<(String, String)>) {
        if let Some(el) = self.as_element() {
            if el.tag == "script" {
                if let (Some(src), Some(onload)) = (el.attr("src"), el.attr("onload")) {
                    let s = src.trim();
                    let ol = onload.trim();
                    if !s.is_empty() && !ol.is_empty() {
                        out.push((s.to_string(), ol.to_string()));
                    }
                }
                return;
            }
        }
        for c in &self.children {
            c.collect_script_onloads(out);
        }
    }

    pub fn find_title(&self) -> Option<String> {
        if let Some(el) = self.as_element() {
            if el.tag == "title" {
                let t = self.text_content().trim().to_string();
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
        for c in &self.children {
            if let Some(t) = c.find_title() {
                return Some(t);
            }
        }
        None
    }

    pub fn collect_inline_styles(&self, out: &mut Vec<String>) {
        if let Some(el) = self.as_element() {
            if el.tag == "style" {
                out.push(self.text_content());
                return;
            }
        }
        for c in &self.children {
            c.collect_inline_styles(out);
        }
    }

    pub fn collect_stylesheet_links(&self, out: &mut Vec<String>) {
        if let Some(el) = self.as_element() {
            if el.tag == "link" {
                let is_css = el
                    .attrs
                    .get("rel")
                    .map(|r| r.to_ascii_lowercase().contains("stylesheet"))
                    .unwrap_or(false);
                if is_css {
                    if let Some(href) = el.attrs.get("href") {
                        if !href.trim().is_empty() {
                            out.push(href.trim().to_string());
                        }
                    }
                }
            }
        }
        for c in &self.children {
            c.collect_stylesheet_links(out);
        }
    }

    pub fn collect_image_urls(&self, out: &mut Vec<String>) {
        if let Some(el) = self.as_element() {
            if el.tag == "img" {
                if let Some(src) = el.attrs.get("src") {
                    let trimmed = src.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with("data:") {
                        out.push(trimmed.to_string());
                    }
                }
            }
        }
        for c in &self.children {
            c.collect_image_urls(out);
        }
    }
}

impl ElementData {
    pub fn id(&self) -> Option<&str> {
        self.attrs.get("id").map(|s| s.as_str())
    }

    pub fn classes(&self) -> Vec<&str> {
        self.attrs
            .get("class")
            .map(|c| c.split_whitespace().collect())
            .unwrap_or_default()
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(|s| s.as_str())
    }

    /// Sets or updates a single CSS property inside the element's inline `style` attribute.
    pub fn set_inline_style(&mut self, css_prop: &str, value: &str) {
        let existing = self.attrs.get("style").cloned().unwrap_or_default();
        let mut pairs: Vec<(String, String)> = existing
            .split(';')
            .filter_map(|part| {
                let (k, v) = part.split_once(':')?;
                let k = k.trim().to_ascii_lowercase();
                let v = v.trim().to_string();
                if k.is_empty() { None } else { Some((k, v)) }
            })
            .collect();

        let target = css_prop.to_ascii_lowercase();
        if let Some(entry) = pairs.iter_mut().find(|(k, _)| *k == target) {
            entry.1 = value.to_string();
        } else {
            pairs.push((target, value.to_string()));
        }

        let rebuilt = pairs
            .into_iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("; ");
        self.attrs.insert("style".to_string(), rebuilt);
    }

    pub fn add_class(&mut self, cls: &str) {
        let mut list: Vec<String> = self
            .classes()
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        if !list.iter().any(|c| c == cls) {
            list.push(cls.to_string());
            self.attrs.insert("class".to_string(), list.join(" "));
        }
    }

    pub fn remove_class(&mut self, cls: &str) {
        let list: Vec<String> = self
            .classes()
            .into_iter()
            .filter(|c| *c != cls)
            .map(|s| s.to_string())
            .collect();
        self.attrs.insert("class".to_string(), list.join(" "));
    }

    pub fn toggle_class(&mut self, cls: &str) -> bool {
        if self.classes().iter().any(|c| *c == cls) {
            self.remove_class(cls);
            false
        } else {
            self.add_class(cls);
            true
        }
    }
}

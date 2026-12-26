//! Arena-based DOM. Every node is addressed by a stable `NodeId`, so tree
//! navigation (parent / sibling / wrapper lookup) is O(1) instead of a full scan.

pub type NodeId = u32;
pub const DOCUMENT: NodeId = 0;

#[derive(Debug, Clone)]
pub struct Node {
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: NodeKind,
    /// See [`mark`].
    pub marks: std::cell::Cell<u8>,
}

#[derive(Debug, Clone)]
pub enum NodeKind {
    Document,
    Fragment,
    /// Shadow root; holds the host element.
    Shadow(NodeId),
    Doctype,
    Element(Box<Element>),
    Text(String),
    Comment(String),
}

#[derive(Debug, Clone, Default)]
pub struct Element {
    pub tag: String,
    pub svg: bool,
    pub attrs: Vec<(String, String)>,
    pub classes: Vec<String>,
    pub shadow: Option<NodeId>,
    /// Its shadow tree comes from markup: 1 open, 2 closed, and 4 when it passes focus on.
    pub declared: u8,
    /// `<template>` contents fragment.
    pub content: Option<NodeId>,
    /// Live value / checkedness of form controls (overrides the attribute).
    pub value: Option<String>,
    pub checked: Option<bool>,
    pub script_started: bool,
    /// Upgraded custom element.
    pub defined: bool,
    pub scroll_top: f32,
    pub scroll_left: f32,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    pub fn attr_ci(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn id(&self) -> Option<&str> {
        self.attr("id")
    }
    pub fn has_class(&self, c: &str) -> bool {
        self.classes.iter().any(|x| x == c)
    }
}

#[derive(Debug, Clone)]
pub struct Dom {
    pub nodes: Vec<Node>,
    /// Whether the document has no document type, or one from before the standards.
    pub quirks: bool,
    /// Whether lines are only as high as what stands in them: in old documents, and in those that say
    /// they are between the old and the standards.
    pub loose_lines: bool,
    /// Whether any element ever got a shadow tree.
    pub shadows: bool,
    /// Bumped by every mutation; layout and style caches compare against it.
    /// (Changes in detached trees only bump `edits`.)
    pub version: u64,
    pub edits: u64,
    /// Element that `:scope` refers to during a query.
    pub scope: Option<NodeId>,
    pub focused: Option<NodeId>,
    pub hovered: Option<NodeId>,
    /// Open popovers and modal dialogs (`true`), bottom first; they paint above everything else.
    pub top: Vec<(NodeId, bool)>,
    /// Elements that fill the screen, the visible one last. All but the root are on the top layer as well.
    pub full: Vec<NodeId>,
    /// Template contents and the template each belongs to: trees where custom elements stay inert.
    contents: std::collections::HashMap<NodeId, NodeId>,
    /// The option that each select list without `multiple` shows; `None` when a script chose
    /// nothing. A list that is missing here shows its first enabled option, if it is a menu.
    chosen: std::collections::HashMap<NodeId, Option<NodeId>>,
    pub log: Log,
}

/// Changes since styles were last computed.
#[derive(Debug, Clone, Default)]
pub struct Log {
    /// Element, attribute (empty for states such as `:checked`), and the
    /// class names or ids that came or went.
    pub attrs: Vec<(NodeId, String, Vec<String>)>,
    /// Nodes whose child list or text changed.
    pub children: Vec<NodeId>,
    /// Nodes taken out of their parent.
    pub removed: Vec<NodeId>,
    /// Shadow trees with other style sheets than before.
    pub trees: Vec<NodeId>,
}

/// What an element's style depended on when it was last matched.
pub mod mark {
    /// Its siblings.
    pub const SIBLINGS: u8 = 1;
    pub const EMPTY: u8 = 2;
    pub const HAS: u8 = 4;
    /// Hover or focus.
    pub const STATE: u8 = 8;
}

impl Default for Dom {
    fn default() -> Self {
        Self::new()
    }
}

impl Dom {
    pub fn new() -> Self {
        Dom {
            quirks: false, loose_lines: false,
            nodes: vec![Node { parent: None, children: Vec::new(), kind: NodeKind::Document, marks: Default::default() }],
            version: 1,
            edits: 1,
            scope: None,
            focused: None,
            hovered: None,
            top: vec![],
            full: vec![],
            shadows: false,
            contents: Default::default(),
            chosen: Default::default(),
            log: Log::default(),
        }
    }

    pub fn alloc(&mut self, kind: NodeKind) -> NodeId {
        self.nodes.push(Node { parent: None, children: Vec::new(), kind, marks: Default::default() });
        (self.nodes.len() - 1) as NodeId
    }

    /// Records a change of `id`'s child list or text.
    fn touch(&mut self, id: NodeId) {
        self.edits += 1;
        if self.is_connected(id) {
            self.version += 1;
            if self.log.children.last() != Some(&id) {
                self.log.children.push(id);
            }
        }
    }
    fn touch_attr(&mut self, id: NodeId, name: &str, names: Vec<String>) {
        self.edits += 1;
        if self.is_connected(id) {
            self.version += 1;
            self.log.attrs.push((id, name.to_string(), names));
        }
    }
    /// Records a change that selectors can see but that is not an attribute.
    pub fn state_changed(&mut self, id: NodeId) {
        self.touch_attr(id, "", vec![]);
    }
    pub fn mark(&self, id: NodeId, m: u8) {
        let c = &self.nodes[id as usize].marks;
        c.set(c.get() | m);
    }
    pub fn marked(&self, id: NodeId, m: u8) -> bool {
        self.nodes[id as usize].marks.get() & m != 0
    }
    /// Restyles the elements around `n` whose style looked at hover or focus.
    fn chain_changed(&mut self, n: Option<NodeId>) {
        let mut c = n;
        while let Some(x) = c {
            if self.marked(x, mark::STATE) {
                self.state_changed(x);
            }
            c = self.parent_or_host(x);
        }
    }
    /// Puts an element on the top layer or takes it off.
    pub fn set_top(&mut self, id: NodeId, modal: Option<bool>) {
        self.top.retain(|t| t.0 != id);
        self.top.extend(modal.map(|m| (id, m)));
        self.state_changed(id);
    }
    pub fn set_full(&mut self, id: NodeId, on: bool) {
        self.full.retain(|f| *f != id);
        self.full.extend(on.then_some(id));
        if self.tag(id) == "html" && self.parent(id) == Some(DOCUMENT) { self.state_changed(id) } else { self.set_top(id, on.then_some(false)) }
    }
    pub fn on_top(&self, id: NodeId) -> Option<bool> {
        self.top.iter().find(|t| t.0 == id).map(|t| t.1)
    }
    /// The modal dialog that blocks the rest of the page.
    pub fn modal(&self) -> Option<NodeId> {
        self.top.iter().rev().find(|t| t.1).map(|t| t.0)
    }
    /// Cannot be clicked or focused: below a modal dialog or marked `inert`.
    pub fn blocked(&self, id: NodeId) -> bool {
        let from = self.top.iter().rposition(|t| t.1);
        let mut free = from.is_none();
        let mut n = Some(id);
        while let Some(x) = n {
            free |= from.is_some_and(|i| self.top[i..].iter().any(|t| t.0 == x));
            if self.attr(x, "inert").is_some() && !(free && from.is_some()) {
                return true;
            }
            n = self.parent_or_host(x);
        }
        !free
    }
    pub fn set_hovered(&mut self, n: Option<NodeId>) {
        if self.hovered != n {
            self.chain_changed(self.hovered);
            self.hovered = n;
            self.chain_changed(n);
        }
    }
    pub fn set_focused(&mut self, n: Option<NodeId>) {
        if self.focused != n {
            self.version += 1;
            self.chain_changed(self.focused);
            self.focused = n;
            self.chain_changed(n);
        }
    }

    pub fn create_element(&mut self, tag: &str) -> NodeId {
        self.create_element_ns(tag, false)
    }

    pub fn create_element_ns(&mut self, tag: &str, svg: bool) -> NodeId {
        let id = self.alloc(NodeKind::Element(Box::new(Element {
            tag: tag.to_string(),
            svg,
            ..Default::default()
        })));
        if tag == "template" {
            let f = self.alloc(NodeKind::Fragment);
            self.el_mut(id).unwrap().content = Some(f);
            self.contents.insert(f, id);
        }
        id
    }

    pub fn create_text(&mut self, t: &str) -> NodeId {
        self.alloc(NodeKind::Text(t.to_string()))
    }

    #[inline]
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }
    #[inline]
    pub fn el(&self, id: NodeId) -> Option<&Element> {
        match &self.nodes[id as usize].kind {
            NodeKind::Element(e) => Some(e),
            _ => None,
        }
    }
    #[inline]
    pub fn el_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        match &mut self.nodes[id as usize].kind {
            NodeKind::Element(e) => Some(e),
            _ => None,
        }
    }
    pub fn tag(&self, id: NodeId) -> &str {
        self.el(id).map(|e| e.tag.as_str()).unwrap_or("")
    }
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id as usize].parent
    }
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.nodes[id as usize].children
    }
    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.el(id).and_then(|e| e.attr(name))
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let Some(e) = self.el_mut(id) else { return };
        let mut names = vec![];
        if name == "class" {
            let old = std::mem::replace(&mut e.classes, value.split_ascii_whitespace().map(str::to_string).collect());
            names.extend(e.classes.iter().filter(|c| !old.contains(c)).cloned());
            names.extend(old.into_iter().filter(|c| !e.classes.contains(c)));
        } else if name == "id" {
            names.extend(e.id().map(str::to_string));
            names.push(value.to_string());
        }
        if let Some(a) = e.attrs.iter_mut().find(|(k, _)| k == name) {
            if a.1 == value {
                return;
            }
            a.1 = value.to_string();
        } else {
            let choice = matches!(name, "selected" | "multiple");
            let was = if choice && self.tag(id) == "select" { self.selected_option(id) } else { None };
            self.el_mut(id).unwrap().attrs.push((name.to_string(), value.to_string()));
            if choice {
                self.choice_attr(id, name, true, was);
            }
        }
        self.touch_attr(id, name, names);
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        let choice = matches!(name, "selected" | "multiple") && self.attr(id, name).is_some();
        let was = if choice && self.tag(id) == "select" { self.selected_option(id) } else { None };
        let Some(e) = self.el_mut(id) else { return };
        let n = e.attrs.len();
        let names = match name {
            "class" => std::mem::take(&mut e.classes),
            "id" => e.id().map(str::to_string).into_iter().collect(),
            _ => vec![],
        };
        e.attrs.retain(|(k, _)| k != name);
        if e.attrs.len() != n {
            if choice {
                self.choice_attr(id, name, false, was);
            }
            self.touch_attr(id, name, names);
        }
    }

    pub fn index_in_parent(&self, id: NodeId) -> Option<usize> {
        let p = self.parent(id)?;
        self.children(p).iter().position(|&c| c == id)
    }

    pub fn detach(&mut self, id: NodeId) {
        if let Some(p) = self.parent(id) {
            if self.hovered.is_some_and(|h| self.contains(id, h)) {
                self.set_hovered(Some(p));
            }
            if self.focused.is_some_and(|f| self.contains(id, f)) {
                self.set_focused(None);
            }
            for t in std::mem::take(&mut self.top) {
                if self.contains(id, t.0) { self.state_changed(t.0) } else { self.top.push(t) }
            }
            for f in std::mem::take(&mut self.full) {
                if !self.contains(id, f) {
                    self.full.push(f);
                }
            }
            let kids = &mut self.nodes[p as usize].children;
            if kids.last() == Some(&id) {
                kids.pop();
            } else if let Some(i) = kids.iter().position(|&c| c == id) {
                kids.remove(i);
            }
            self.nodes[id as usize].parent = None;
            self.log.removed.push(id);
            self.touch(p);
            self.options_removed(p, &[id]);
        }
    }

    /// Detaches all children at once, however many there are.
    pub fn detach_children(&mut self, parent: NodeId) -> Vec<NodeId> {
        let kids = self.children(parent).to_vec();
        if kids.is_empty() {
            return kids;
        }
        let inside = |d: &Dom, n: NodeId| n != parent && d.contains(parent, n);
        if self.hovered.is_some_and(|h| inside(self, h)) {
            self.set_hovered(Some(parent));
        }
        if self.focused.is_some_and(|f| inside(self, f)) {
            self.set_focused(None);
        }
        for t in std::mem::take(&mut self.top) {
            if inside(self, t.0) { self.state_changed(t.0) } else { self.top.push(t) }
        }
        for f in std::mem::take(&mut self.full) {
            if !inside(self, f) {
                self.full.push(f);
            }
        }
        self.nodes[parent as usize].children = vec![];
        for &k in &kids {
            self.nodes[k as usize].parent = None;
        }
        self.log.removed.extend(&kids);
        self.touch(parent);
        self.options_removed(parent, &kids);
        kids
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        self.detach(child);
        self.nodes[parent as usize].children.push(child);
        self.nodes[child as usize].parent = Some(parent);
        self.touch(parent);
        self.options_added(parent, child);
    }

    /// Inserts `child` before `before` (or appends when `None`).
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) {
        if before == Some(child) {
            return;
        }
        self.detach(child);
        let pos = before
            .and_then(|b| self.children(parent).iter().position(|&c| c == b))
            .unwrap_or(self.children(parent).len());
        self.nodes[parent as usize].children.insert(pos, child);
        self.nodes[child as usize].parent = Some(parent);
        self.touch(parent);
        self.options_added(parent, child);
    }

    /// Replaces the data of a text or comment node.
    pub fn set_data(&mut self, id: NodeId, data: String) {
        if let NodeKind::Text(t) | NodeKind::Comment(t) = &mut self.nodes[id as usize].kind {
            if *t != data {
                *t = data;
                self.touch(id);
            }
        }
    }

    /// Whether an element of this name can have a shadow tree.
    pub fn hosts(tag: &str) -> bool {
        tag.contains('-') || matches!(tag, "article" | "aside" | "blockquote" | "body" | "div" | "footer" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "main" | "nav" | "p" | "section" | "span")
    }

    pub fn attach_shadow(&mut self, host: NodeId) -> NodeId {
        self.shadows = true;
        let s = self.alloc(NodeKind::Shadow(host));
        if let Some(e) = self.el_mut(host) {
            e.shadow = Some(s);
        }
        self.touch(host);
        s
    }

    /// Whether a node belongs to a template or to a document other than the page.
    pub fn inert(&self, id: NodeId) -> bool {
        let r = self.root_of(id);
        self.contents.contains_key(&r) || r != DOCUMENT && matches!(self.node(r).kind, NodeKind::Document)
    }

    /// Moves a separately parsed document into this arena; returns its document node.
    pub fn import(&mut self, other: Dom) -> NodeId {
        let off = self.nodes.len() as NodeId;
        self.contents.extend(other.contents.iter().map(|(c, t)| (c + off, t + off)));
        self.chosen.extend(other.chosen.iter().map(|(s, o)| (s + off, o.map(|o| o + off))));
        for mut n in other.nodes {
            n.parent = n.parent.map(|p| p + off);
            n.children.iter_mut().for_each(|c| *c += off);
            match &mut n.kind {
                NodeKind::Shadow(h) => *h += off,
                NodeKind::Element(e) => {
                    e.shadow = e.shadow.map(|s| s + off);
                    e.content = e.content.map(|s| s + off);
                    e.script_started = true;
                }
                _ => {}
            }
            self.nodes.push(n);
        }
        self.edits += 1;
        off
    }

    /// Light-tree slot a node is rendered in, if its parent hosts a shadow tree.
    /// The slots of a shadow tree with the nodes that they show.
    pub fn slots(&self, host: NodeId) -> Vec<(NodeId, Vec<NodeId>)> {
        let Some(sh) = self.el(host).and_then(|e| e.shadow) else { return vec![] };
        let slots = self.descendants(sh).into_iter().filter(|&n| self.tag(n) == "slot");
        slots.map(|n| (n, self.assigned_nodes(n))).collect()
    }

    /// The slot that shows a child of a shadow host.
    pub fn slot_of(&self, id: NodeId) -> Option<NodeId> {
        let sh = self.el(self.parent(id)?)?.shadow?;
        let name = match &self.node(id).kind {
            NodeKind::Element(e) => e.attr("slot").unwrap_or(""),
            NodeKind::Text(_) => "",
            _ => return None,
        };
        self.descendants(sh).into_iter().find(|&s| self.el(s).is_some_and(|e| e.tag == "slot" && e.attr("name").unwrap_or("") == name))
    }

    /// The parent in the tree that is shown: children of a host hang below their slot.
    /// `None` for the document and for nodes without a slot.
    pub fn flat_parent(&self, id: NodeId) -> Option<NodeId> {
        let p = self.parent(id)?;
        match &self.node(p).kind {
            NodeKind::Shadow(host) => Some(*host),
            NodeKind::Element(e) if e.shadow.is_some() => self.slot_of(id),
            _ => Some(p),
        }
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        let p = self.parent(id)?;
        let i = self.index_in_parent(id)?;
        self.children(p).get(i + 1).copied()
    }
    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        let p = self.parent(id)?;
        let i = self.index_in_parent(id)?;
        if i == 0 { None } else { Some(self.children(p)[i - 1]) }
    }

    /// Parent element, crossing shadow boundaries to the host.
    pub fn parent_or_host(&self, id: NodeId) -> Option<NodeId> {
        match self.node(id).kind {
            NodeKind::Shadow(host) => Some(host),
            _ => self.parent(id),
        }
    }

    pub fn contains(&self, ancestor: NodeId, mut id: NodeId) -> bool {
        loop {
            if id == ancestor {
                return true;
            }
            match self.parent(id) {
                Some(p) => id = p,
                None => return false,
            }
        }
    }

    /// Whether the value of a field is checked at all.
    pub fn validates(&self, id: NodeId) -> bool {
        let kind = self.attr(id, "type").unwrap_or("").to_ascii_lowercase();
        let free = match self.tag(id) {
            "input" => matches!(kind.as_str(), "hidden" | "button" | "reset") || self.attr(id, "readonly").is_some(),
            "textarea" => self.attr(id, "readonly").is_some(),
            "button" => matches!(kind.as_str(), "button" | "reset"),
            "select" => false,
            _ => true,
        };
        let mut up = self.parent(id);
        while let Some(p) = up.filter(|&p| self.tag(p) != "datalist") {
            up = self.parent(p);
        }
        !free && up.is_none() && !self.disabled(id)
    }

    /// The same looking out of shadow trees and templates into what they belong to.
    pub fn holds(&self, ancestor: NodeId, mut id: NodeId) -> bool {
        while id != ancestor {
            match self.parent_or_host(id).or_else(|| self.contents.get(&id).copied()) {
                Some(p) => id = p,
                None => return false,
            }
        }
        true
    }

    pub fn is_connected(&self, mut id: NodeId) -> bool {
        loop {
            if id == DOCUMENT {
                return true;
            }
            match self.parent_or_host(id) {
                Some(p) => id = p,
                None => return false,
            }
        }
    }

    /// Root of the tree containing `id` (document, shadow root, fragment, or a detached node).
    pub fn root_of(&self, mut id: NodeId) -> NodeId {
        while let Some(p) = self.parent(id) {
            id = p;
        }
        id
    }

    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }
    fn collect_text(&self, id: NodeId, out: &mut String) {
        let mut todo = vec![id];
        while let Some(n) = todo.pop() {
            match &self.node(n).kind {
                NodeKind::Text(t) => out.push_str(t),
                NodeKind::Comment(_) => {}
                _ => todo.extend(self.children(n).iter().rev()),
            }
        }
    }

    /// Pre-order walk of descendants (excluding `root`).
    pub fn descendants(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = self.children(root).iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.children(n).iter().rev());
        }
        out
    }

    pub fn find_tag(&self, root: NodeId, tag: &str) -> Option<NodeId> {
        let mut stack: Vec<NodeId> = self.children(root).iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            if self.el(n).is_some_and(|e| e.tag == tag) {
                return Some(n);
            }
            stack.extend(self.children(n).iter().rev());
        }
        None
    }

    pub fn find_id(&self, root: NodeId, id: &str) -> Option<NodeId> {
        let mut stack: Vec<NodeId> = self.children(root).iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            if self.el(n).is_some_and(|e| e.id() == Some(id)) {
                return Some(n);
            }
            stack.extend(self.children(n).iter().rev());
        }
        None
    }

    pub fn title(&self) -> Option<String> {
        let head = self.find_tag(DOCUMENT, "head").unwrap_or(DOCUMENT);
        let t = self.find_tag(head, "title")?;
        let s = self.text_content(t).split_whitespace().collect::<Vec<_>>().join(" ");
        if s.is_empty() { None } else { Some(s) }
    }

    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let mut first = None;
        let mut selects = vec![];
        // What to copy, the copy it belongs to, and whether as the contents of a template.
        let mut todo: Vec<(NodeId, Option<(NodeId, bool)>)> = vec![(id, None)];
        while let Some((id, to)) = todo.pop() {
            let mut kind = self.node(id).kind.clone();
            let mut content = None;
            if let NodeKind::Element(e) = &mut kind {
                e.shadow = None;
                e.declared = 0;
                e.defined = false;
                content = e.content.take();
                if e.tag == "option" {
                    e.checked = None;
                } else if e.tag == "select" {
                    selects.push(self.nodes.len() as NodeId);
                }
            }
            if let NodeKind::Shadow(_) = kind {
                kind = NodeKind::Fragment;
            }
            let new = self.alloc(kind);
            match to {
                None => first = Some(new),
                Some((t, true)) => {
                    self.el_mut(t).unwrap().content = Some(new);
                    self.contents.insert(new, t);
                }
                Some((p, false)) => {
                    self.nodes[p as usize].children.push(new);
                    self.nodes[new as usize].parent = Some(p);
                }
            }
            if deep {
                todo.extend(self.children(id).iter().rev().map(|c| (*c, Some((new, false)))));
            }
            todo.extend(content.map(|c| (c, Some((new, true)))));
        }
        selects.into_iter().for_each(|s| self.reset_select(s));
        first.unwrap()
    }

    pub fn inner_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        let id = self.el(id).and_then(|e| e.content).unwrap_or(id);
        for &c in self.children(id) {
            self.serialize(c, &mut out);
        }
        out
    }
    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize(id, &mut out);
        out
    }

    fn serialize(&self, id: NodeId, out: &mut String) {
        // Nodes to write, or only their end tags.
        let mut todo = vec![(id, false)];
        while let Some((id, end)) = todo.pop() {
            if end {
                out.push_str("</");
                out.push_str(self.tag(id));
                out.push('>');
                continue;
            }
            self.serialize_one(id, out, &mut todo);
        }
    }
    fn serialize_one(&self, id: NodeId, out: &mut String, todo: &mut Vec<(NodeId, bool)>) {
        match &self.node(id).kind {
            NodeKind::Document | NodeKind::Fragment | NodeKind::Shadow(_) => todo.extend(self.children(id).iter().rev().map(|c| (*c, false))),
            NodeKind::Doctype => out.push_str("<!DOCTYPE html>"),
            NodeKind::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
            NodeKind::Text(t) => {
                let raw = self.parent(id).is_some_and(|p| {
                    matches!(self.tag(p), "script" | "style" | "noscript" | "iframe" | "xmp")
                });
                if raw {
                    out.push_str(t);
                } else {
                    for ch in t.chars() {
                        match ch {
                            '&' => out.push_str("&amp;"),
                            '<' => out.push_str("&lt;"),
                            '>' => out.push_str("&gt;"),
                            '\u{a0}' => out.push_str("&nbsp;"),
                            c => out.push(c),
                        }
                    }
                }
            }
            NodeKind::Element(e) => {
                out.push('<');
                out.push_str(&e.tag);
                for (k, v) in &e.attrs {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    out.push_str(&v.replace('&', "&amp;").replace('"', "&quot;"));
                    out.push('"');
                }
                out.push('>');
                if crate::html::VOID_TAGS.contains(&e.tag.as_str()) {
                    return;
                }
                let src = e.content.unwrap_or(id);
                todo.push((id, true));
                todo.extend(self.children(src).iter().rev().map(|c| (*c, false)));
            }
        }
    }

    /// Children in the flattened (composed) tree used for rendering: shadow roots
    /// replace light children, and `<slot>` elements pull in assigned nodes.
    pub fn flat_children(&self, id: NodeId) -> Vec<NodeId> {
        if let Some(e) = self.el(id) {
            if let Some(s) = e.shadow {
                return self.children(s).to_vec();
            }
            if e.tag == "slot" {
                let a = self.assigned_nodes(id);
                if !a.is_empty() {
                    return a;
                }
            }
        }
        self.children(id).to_vec()
    }

    pub fn assigned_nodes(&self, slot: NodeId) -> Vec<NodeId> {
        let root = self.root_of(slot);
        let NodeKind::Shadow(host) = self.node(root).kind else { return Vec::new() };
        let name = self.attr(slot, "name").unwrap_or("");
        let taken = self.descendants(root).into_iter().take_while(|&s| s != slot).any(|s| self.el(s).is_some_and(|e| e.tag == "slot" && e.attr("name").unwrap_or("") == name));
        if taken {
            return Vec::new();
        }
        self.children(host)
            .iter()
            .copied()
            .filter(|&c| match &self.node(c).kind {
                NodeKind::Element(e) => e.attr("slot").unwrap_or("") == name,
                NodeKind::Text(_) => name.is_empty(),
                _ => false,
            })
            .collect()
    }

    /// Current value of a form control.
    pub fn value_of(&self, id: NodeId) -> String {
        let Some(e) = self.el(id) else { return String::new() };
        if let Some(v) = &e.value {
            return v.clone();
        }
        match e.tag.as_str() {
            "textarea" => self.text_content(id),
            "select" => self.selected_option(id).map(|o| self.option_value(o)).unwrap_or_default(),
            "option" => self.option_value(id),
            "input" => match e.attr("value") {
                Some(v) => v.to_string(),
                None if matches!(e.attr("type"), Some("checkbox" | "radio")) => "on".into(),
                None => String::new(),
            },
            _ => e.attr("value").unwrap_or("").to_string(),
        }
    }
    pub fn option_value(&self, id: NodeId) -> String {
        match self.attr(id, "value") {
            Some(v) => v.to_string(),
            None => self.text_content(id).split_whitespace().collect::<Vec<_>>().join(" "),
        }
    }
    pub fn options(&self, select: NodeId) -> Vec<NodeId> {
        self.children(select).iter().flat_map(|&c| self.options_in(c)).collect()
    }
    /// The options at or below `n`. Those inside of other options and lists do not count.
    fn options_in(&self, n: NodeId) -> Vec<NodeId> {
        let (mut todo, mut out) = (vec![n], vec![]);
        while let Some(n) = todo.pop() {
            match self.tag(n) {
                "option" => out.push(n),
                "select" => {}
                _ => todo.extend(self.children(n).iter().rev()),
            }
        }
        out
    }
    /// The chosen option, or the first of them in a list that allows several.
    pub fn selected_option(&self, select: NodeId) -> Option<NodeId> {
        if self.attr(select, "multiple").is_some() {
            return self.options(select).into_iter().find(|&o| self.picked(o));
        }
        match self.chosen.get(&select) {
            Some(None) => None,
            Some(&Some(o)) if self.contains(select, o) => Some(o),
            _ => self.fallback(select),
        }
    }
    pub fn is_selected(&self, option: NodeId) -> bool {
        match self.single(option) {
            Some(s) => self.selected_option(s) == Some(option),
            None => self.picked(option),
        }
    }
    /// The state of an option by itself. The list decides, unless it allows several.
    fn picked(&self, option: NodeId) -> bool {
        self.el(option).is_some_and(|e| e.checked.unwrap_or_else(|| e.attr("selected").is_some()))
    }
    /// The list that `n` is in or is, if it allows only one choice.
    fn single(&self, n: NodeId) -> Option<NodeId> {
        let mut cur = n;
        loop {
            match self.tag(cur) {
                "select" => return Some(cur).filter(|&s| self.attr(s, "multiple").is_none()),
                "option" if cur != n => return None,
                _ => cur = self.parent(cur)?,
            }
        }
    }
    /// What a list shows without a choice: something, if it has room for a single option.
    fn fallback(&self, select: NodeId) -> Option<NodeId> {
        if self.is_list_box(select) {
            return None;
        }
        let mut todo = vec![self.children(select).iter()];
        while let Some(level) = todo.last_mut() {
            match level.next() {
                None => drop(todo.pop()),
                Some(&n) if self.tag(n) == "option" => {
                    if !self.option_off(n) {
                        return Some(n);
                    }
                }
                Some(&n) if self.tag(n) == "select" => {}
                Some(&n) => todo.push(self.children(n).iter()),
            }
        }
        None
    }
    /// Whether a select shows several options at once.
    pub fn is_list_box(&self, select: NodeId) -> bool {
        self.attr(select, "multiple").is_some() || self.attr(select, "size").and_then(|s| s.trim().parse::<u32>().ok()).is_some_and(|n| n > 1)
    }

    /// Changes what a list with one choice shows.
    fn pick(&mut self, select: NodeId, option: Option<NodeId>) {
        let old = self.selected_option(select);
        self.chosen.insert(select, option);
        if old == option {
            return;
        }
        if let Some(o) = old {
            if self.picked(o) {
                self.el_mut(o).unwrap().checked = Some(false);
            }
            self.state_changed(o);
        }
        option.into_iter().for_each(|o| self.state_changed(o));
    }
    /// The chosen option is gone or was given up.
    fn choose_again(&mut self, select: NodeId) {
        self.chosen.remove(&select);
        if let Some(o) = self.fallback(select) {
            self.chosen.insert(select, Some(o));
            self.state_changed(o);
        }
    }
    /// Chooses one option or, with `None`, nothing.
    pub fn select_option(&mut self, select: NodeId, option: Option<NodeId>) {
        if self.attr(select, "multiple").is_none() {
            self.pick(select, option);
            if let Some(e) = option.and_then(|o| self.el_mut(o)) {
                e.checked = Some(true);
            }
            return;
        }
        for o in self.options(select) {
            self.set_picked(o, Some(o) == option);
        }
    }
    fn set_picked(&mut self, option: NodeId, on: bool) {
        if self.picked(option) != on {
            self.state_changed(option);
        }
        if let Some(e) = self.el_mut(option) {
            e.checked = Some(on);
        }
    }
    /// `option.selected = on`
    pub fn set_selected(&mut self, option: NodeId, on: bool) {
        match self.single(option) {
            Some(s) if on => self.select_option(s, Some(option)),
            Some(s) => {
                let was = self.selected_option(s) == Some(option);
                self.set_picked(option, false);
                if was {
                    self.state_changed(option);
                    self.choose_again(s);
                }
            }
            None => self.set_picked(option, on),
        }
    }
    /// Back to what the markup says.
    pub fn reset_select(&mut self, select: NodeId) {
        let all = self.options(select);
        for &o in &all {
            if self.el_mut(o).unwrap().checked.take().is_some() {
                self.state_changed(o);
            }
        }
        if self.attr(select, "multiple").is_none() {
            let to = all.into_iter().rev().find(|&o| self.picked(o)).or_else(|| self.fallback(select));
            if let Some(old) = self.chosen.remove(&select).flatten() {
                self.state_changed(old);
            }
            if let Some(o) = to {
                self.chosen.insert(select, Some(o));
                self.state_changed(o);
            }
        }
    }
    /// The attributes that decide about choices came or went. `was` is the choice before.
    fn choice_attr(&mut self, n: NodeId, name: &str, added: bool, was: Option<NodeId>) {
        match (self.tag(n), name) {
            // What the user or a script chose counts more than the markup.
            ("option", "selected") if self.el(n).unwrap().checked.is_none() => match self.single(n) {
                Some(s) if added => self.pick(s, Some(n)),
                Some(s) if self.selected_option(s) == Some(n) => self.choose_again(s),
                _ => {}
            },
            ("select", "multiple") => {
                for o in self.options(n) {
                    if self.picked(o) != (Some(o) == was) {
                        self.set_picked(o, Some(o) == was);
                    }
                }
                self.chosen.remove(&n);
                match was {
                    Some(o) if !added => drop(self.chosen.insert(n, Some(o))),
                    None if !added => self.choose_again(n),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub fn options_added(&mut self, parent: NodeId, child: NodeId) {
        let Some(s) = self.single(parent) else { return };
        let new = self.options_in(child);
        if new.is_empty() {
            return;
        }
        if let Some(&o) = new.iter().rev().find(|&&o| self.picked(o)) {
            // The last one that wants to be chosen is.
            self.pick(s, Some(o));
            new.into_iter().filter(|&x| x != o && self.picked(x)).collect::<Vec<_>>().into_iter().for_each(|x| self.set_picked(x, false));
        } else if !self.is_list_box(s) {
            match self.chosen.get(&s) {
                Some(Some(_)) => {}
                Some(None) => self.choose_again(s),
                // Without a look at the rest, or long lists of disabled options would take long.
                None if new.iter().any(|&o| !self.option_off(o)) => self.choose_again(s),
                None => {}
            }
        }
    }
    fn options_removed(&mut self, parent: NodeId, gone: &[NodeId]) {
        let Some(s) = self.single(parent) else { return };
        match self.chosen.get(&s).copied() {
            Some(Some(o)) if !self.contains(s, o) => {
                // It keeps its state: put back, it is chosen again.
                if !self.picked(o) {
                    self.el_mut(o).unwrap().checked = Some(true);
                }
                self.choose_again(s);
            }
            Some(None) if !self.is_list_box(s) && gone.iter().any(|&k| !self.options_in(k).is_empty()) => self.choose_again(s),
            _ => {}
        }
    }
    fn option_off(&self, option: NodeId) -> bool {
        let off = |n: NodeId| self.attr(n, "disabled").is_some();
        off(option) || self.closest(option, |e| e.tag == "optgroup" || e.tag == "select").is_some_and(|g| self.tag(g) == "optgroup" && off(g))
    }
    /// Whether something of a form is switched off, by itself or by what it is in.
    pub fn disabled(&self, id: NodeId) -> bool {
        let Some(e) = self.el(id).filter(|e| matches!(e.tag.as_str(), "input" | "button" | "select" | "textarea" | "option" | "optgroup" | "fieldset")) else { return false };
        if e.attr("disabled").is_some() || matches!(e.tag.as_str(), "option" | "optgroup") {
            return e.tag == "option" && self.option_off(id) || e.attr("disabled").is_some();
        }
        let mut from = id;
        while let Some(p) = self.parent(from) {
            if self.tag(p) == "fieldset" && self.attr(p, "disabled").is_some() && self.children(p).iter().find(|&&c| self.tag(c) == "legend") != Some(&from) {
                return true;
            }
            from = p;
        }
        false
    }
    /// The options that the user can choose.
    pub fn enabled_options(&self, select: NodeId) -> Vec<NodeId> {
        self.options(select).into_iter().filter(|&o| !self.option_off(o)).collect()
    }
    pub fn is_checked(&self, id: NodeId) -> bool {
        self.el(id).is_some_and(|e| e.checked.unwrap_or_else(|| e.attr("checked").is_some()))
    }

    /// Nearest inclusive ancestor (through shadow hosts) satisfying `f`.
    pub fn closest(&self, id: NodeId, f: impl Fn(&Element) -> bool) -> Option<NodeId> {
        let mut cur = Some(id);
        while let Some(n) = cur {
            if self.el(n).is_some_and(&f) {
                return Some(n);
            }
            cur = self.parent_or_host(n);
        }
        None
    }

    pub fn is_text_input(&self, id: NodeId) -> bool {
        self.el(id).is_some_and(|e| {
            e.tag == "textarea"
                || (e.tag == "input"
                    && !matches!(
                        e.attr("type").unwrap_or("text").to_ascii_lowercase().as_str(),
                        "checkbox" | "radio" | "submit" | "button" | "reset" | "hidden" | "image" | "file" | "range" | "color"
                    ))
        })
    }
}

impl Dom {
    /// Text shown for an `<option>` (label attribute or collapsed text).
    pub fn option_value_text(&self, id: NodeId) -> String {
        match self.attr(id, "label") {
            Some(v) if !v.is_empty() => v.to_string(),
            _ => self.text_content(id).split_whitespace().collect::<Vec<_>>().join(" "),
        }
    }
}

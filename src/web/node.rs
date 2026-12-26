//! DOM natives: wrappers, tree mutation, attributes, queries, collections, geometry.

use super::*;
use crate::css::parse_selector_list;
use crate::dom::Dom;
use crate::layout::{LBox, Rect};
use crate::style::{Display, Overflow, Position, Style};

type N = Option<NodeId>;

pub fn node_of(v: &Value) -> N {
    match v.obj()?.host() {
        Some(Host { class: NODE, id }) => Some(id),
        _ => None,
    }
}
pub fn this(vm: &mut Vm, t: &Value) -> R<NodeId> {
    node_of(t).ok_or_else(|| vm.type_error("Illegal invocation"))
}
/// Node argument `i`.
pub fn node_arg(vm: &mut Vm, a: &[Value], i: usize) -> R<NodeId> {
    a.get(i).and_then(node_of).ok_or_else(|| vm.type_error(format!("parameter {} is not of type 'Node'.", i + 1)))
}
pub fn str_arg(vm: &mut Vm, a: &[Value], i: usize) -> R<String> {
    vm.to_string(&arg(a, i))
}

/// The script object of a node; always the same one.
pub fn wrap(vm: &mut Vm, n: NodeId) -> Value {
    let w = web(vm);
    if let Some(Some(o)) = w.wrappers.get(n as usize) {
        return (*o).into();
    }
    let p = w.protos.as_ref().expect("prototypes are registered first");
    let proto = match &w.doc.dom.node(n).kind {
        NodeKind::Element(e) if e.svg => *p.svg_tags.get(&e.tag).unwrap_or(&p.named["svg"]),
        NodeKind::Element(e) => match p.tags.get(&e.tag) {
            Some(o) => *o,
            None if e.tag.contains('-') => p.named["custom"],
            None => p.named["unknown"],
        },
        NodeKind::Document => p.named["document"],
        NodeKind::Fragment => p.named["fragment"],
        NodeKind::Shadow(_) => p.named["shadow"],
        NodeKind::Doctype => p.named["doctype"],
        NodeKind::Text(_) => p.named["text"],
        NodeKind::Comment(_) => p.named["comment"],
    };
    let o = vm.heap.alloc(Some(proto), Kind::Host(Host { class: NODE, id: n }));
    if w.wrappers.len() <= n as usize {
        w.wrappers.resize(w.doc.dom.nodes.len().max(n as usize + 1), None);
    }
    w.wrappers[n as usize] = Some(o);
    o.into()
}
pub fn wrap_opt(vm: &mut Vm, n: N) -> Value {
    n.map_or(Value::Null, |n| wrap(vm, n))
}

/// Per-node companion object (style, dataset, …), created once.
fn extra(vm: &mut Vm, class: u16, id: u32, proto: &str) -> Value {
    let (w, h) = (web(vm), Host { class, id });
    if let Some(o) = w.extras.get(&h) {
        return (*o).into();
    }
    let p = w.protos.as_ref().unwrap().named[proto];
    let o = vm.heap.alloc(Some(p), Kind::Host(h));
    w.extras.insert(h, o);
    o.into()
}

fn list(vm: &mut Vm, key: (NodeId, String), l: List) -> Value {
    let w = web(vm);
    let id = *w.list_ids.entry(key).or_insert_with(|| {
        w.lists.push((l, 0, vec![]));
        w.lists.len() as u32 - 1
    });
    let (class, proto) = match w.lists[id as usize].0 {
        List::Tokens(..) => (TOKENS, "DOMTokenList"),
        List::Child(_) => (LIST, "NodeList"),
        _ => (LIST, "HTMLCollection"),
    };
    extra(vm, class, id, proto)
}
pub fn detached_style(vm: &mut Vm, text: String) -> Value {
    let w = web(vm);
    w.lists.push((List::Decls(text), 0, vec![]));
    extra(vm, DECLS, w.lists.len() as u32 - 1, "CSSStyleDeclaration")
}

/// Current members of a live collection.
fn members(w: &mut Web, id: u32) -> &[NodeId] {
    let (l, seen, cache) = &mut w.lists[id as usize];
    let dom = &w.doc.dom;
    if let List::Child(n) = l {
        return dom.children(*n);
    }
    if *seen != dom.edits {
        *seen = dom.edits;
        *cache = match l {
            List::Kids(n) => dom.children(*n).iter().copied().filter(|&c| dom.el(c).is_some()).collect(),
            List::Tag(n, t) => dom.descendants(*n).into_iter().filter(|&c| dom.el(c).is_some_and(|e| t == "*" || e.tag == *t || e.svg && e.tag.eq_ignore_ascii_case(t))).collect(),
            List::Class(n, cs) => dom.descendants(*n).into_iter().filter(|&c| dom.el(c).is_some_and(|e| !cs.is_empty() && cs.iter().all(|c| e.has_class(c)))).collect(),
            _ => vec![],
        };
    }
    cache
}

/// Static `NodeList`.
pub fn node_list(vm: &mut Vm, v: Vec<Value>) -> Value {
    let p = web(vm).protos.as_ref().unwrap().named["NodeList"];
    let o = vm.heap.alloc(Some(p), Kind::Ordinary);
    let props = &mut o.m().props;
    props.set(Key::length, Prop::data(v.len().into(), 0));
    for (i, x) in v.into_iter().enumerate() {
        props.set(Key::index(i as u32), Prop::data(x, WEC));
    }
    o.into()
}
fn wrap_all(vm: &mut Vm, v: &[NodeId]) -> Vec<Value> {
    v.iter().map(|&n| wrap(vm, n)).collect()
}

/// Pre-order walk including shadow trees.
pub fn deep(dom: &Dom, root: NodeId) -> Vec<NodeId> {
    let (mut out, mut stack) = (vec![], vec![root]);
    while let Some(n) = stack.pop() {
        out.push(n);
        stack.extend(dom.children(n).iter().rev());
        stack.extend(dom.el(n).and_then(|e| e.shadow));
    }
    out
}

// ───────────────────────── exotic properties ─────────────────────────

fn kebab(k: &str) -> String {
    let mut s = String::new();
    for c in k.chars() {
        if c.is_ascii_uppercase() {
            s.push('-');
        }
        s.push(c.to_ascii_lowercase());
    }
    s
}

pub fn get_hook(vm: &mut Vm, _: Obj, h: Host, k: Key) -> R<Option<Value>> {
    if h.class == NODE {
        // Controls are properties of their form.
        let w = web(vm);
        if w.doc.dom.tag(h.id) == "form" && !k.is_symbol() {
            let name = k.to_js().to_string();
            let c = w.doc.form_controls(h.id).into_iter().find(|&c| w.doc.dom.attr(c, "name") == Some(&name) || w.doc.dom.attr(c, "id") == Some(&name));
            return Ok(c.map(|c| wrap(vm, c)));
        }
        return Ok(None);
    }
    if k.is_symbol() {
        return Ok(None);
    }
    let w = web(vm);
    match h.class {
        LIST => {
            let m = members(w, h.id);
            if k == Key::length {
                return Ok(Some(m.len().into()));
            }
            if let Some(i) = k.as_index() {
                let n = m.get(i as usize).copied();
                return Ok(n.map(|n| wrap(vm, n)));
            }
            if matches!(w.lists[h.id as usize].0, List::Child(_)) || matches!(k, Key::constructor) {
                return Ok(None);
            }
            let name = k.to_js().to_string();
            if matches!(name.as_str(), "item" | "namedItem" | "forEach" | "then" | "toJSON" | "toString" | "valueOf") {
                return Ok(None);
            }
            let m = members(w, h.id).to_vec();
            let hit = m.into_iter().find(|&n| w.doc.dom.attr(n, "id") == Some(&name) || w.doc.dom.attr(n, "name") == Some(&name));
            Ok(hit.map(|n| wrap(vm, n)))
        }
        TOKENS => Ok(k.as_index().and_then(|i| tokens(w, h.id).get(i as usize).map(|s| Value::str(s)))),
        DATASET => Ok(w.doc.dom.attr(h.id, &format!("data-{}", kebab(&k.to_js().to_string()))).map(Value::str)),
        c if c == STYLE || c == DECLS || c % 100 == COMPUTED => style::get(vm, h, k),
        STORAGE => Ok(sys::storage_get(vm, h.id, &k.to_js().to_string()).map(Value::from)),
        _ => Ok(None),
    }
}

/// Elements with an id are reachable as globals.
pub fn missing_hook(vm: &mut Vm, k: Key) -> Option<Value> {
    if k.is_symbol() {
        return None;
    }
    let n = web(vm).doc.dom.find_id(DOCUMENT, &k.to_js().to_string())?;
    Some(wrap(vm, n))
}

pub fn set_hook(vm: &mut Vm, _: Obj, h: Host, k: Key, v: &Value) -> R<bool> {
    if h.class == NODE || k.is_symbol() {
        return Ok(false);
    }
    match h.class {
        DATASET => {
            let (n, s) = (format!("data-{}", kebab(&k.to_js().to_string())), vm.to_string(v)?);
            set_attr(vm, h.id, &n, &s);
            Ok(true)
        }
        STYLE | DECLS => style::set(vm, h, k, v),
        STORAGE => {
            let s = vm.to_string(v)?;
            sys::storage_set(vm, h.id, &k.to_js().to_string(), Some(s))?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub fn delete_hook(vm: &mut Vm, _: Obj, h: Host, k: Key) -> R<bool> {
    match h.class {
        DATASET => {
            remove_attr(vm, h.id, &format!("data-{}", kebab(&k.to_js().to_string())));
            Ok(true)
        }
        STORAGE => {
            sys::storage_set(vm, h.id, &k.to_js().to_string(), None)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub fn keys_hook(vm: &mut Vm, _: Obj, h: Host) -> Vec<Key> {
    let w = web(vm);
    match h.class {
        LIST => (0..members(w, h.id).len() as u32).map(Key::index).collect(),
        TOKENS => (0..tokens(w, h.id).len() as u32).map(Key::index).collect(),
        DATASET => {
            let Some(e) = w.doc.dom.el(h.id) else { return vec![] };
            e.attrs
                .iter()
                .filter_map(|(k, _)| {
                    let mut up = false;
                    let s: String = k.strip_prefix("data-")?.chars().filter_map(|c| if c == '-' { up = true; None } else if std::mem::take(&mut up) { Some(c.to_ascii_uppercase()) } else { Some(c) }).collect();
                    Some(Key::new(&s))
                })
                .collect()
        }
        STYLE | DECLS => (0..style::items(w, h).len() as u32).map(Key::index).collect(),
        STORAGE => sys::storage_keys(vm, h.id).iter().map(|k| Key::new(k)).collect(),
        _ => vec![],
    }
}

fn tokens(w: &Web, id: u32) -> Vec<String> {
    let List::Tokens(n, a) = &w.lists[id as usize].0 else { return vec![] };
    let mut out: Vec<String> = vec![];
    for t in w.doc.dom.attr(*n, a).unwrap_or("").split_ascii_whitespace() {
        if !out.iter().any(|o| o == t) {
            out.push(t.into());
        }
    }
    out
}

// ───────────────────────── mutation ─────────────────────────

fn record(vm: &mut Vm, ty: &str, n: NodeId, name: Option<&str>, old: Option<&str>, added: &[NodeId], removed: &[NodeId], prev: N, next: N) {
    let w = web(vm);
    if !w.observing {
        return;
    }
    let f = w.cb.record.clone();
    let s = |s: Option<&str>| s.map_or(Value::Null, Value::str);
    let (t, a, r, p, x) = (wrap(vm, n), wrap_all(vm, added), wrap_all(vm, removed), wrap_opt(vm, prev), wrap_opt(vm, next));
    let (a, r) = (vm.array(a), vm.array(r));
    if let Err(e) = vm.call(&f, &U, &[ty.into(), t, s(name), s(old), a, r, p, x]) {
        report(vm, e);
    }
}

/// Notes a change that may alter what slots show: under `parent`, or of `moved` nodes in it.
fn slots_touched(vm: &mut Vm, parent: NodeId, moved: &[NodeId]) {
    let w = web(vm);
    let d = &w.doc.dom;
    if !d.shadows {
        return;
    }
    let of_host = Some(parent).filter(|&p| d.el(p).is_some_and(|e| e.shadow.is_some()));
    let in_tree = match d.node(d.root_of(parent)).kind {
        NodeKind::Shadow(h) => {
            let slots: Vec<NodeId> = moved.iter().flat_map(|&n| deep(d, n)).filter(|&n| d.tag(n) == "slot").collect();
            slots.iter().filter(|&&s| d.parent(s).is_none() || !d.contains(parent, s)).for_each(|s| drop(w.slots.remove(s)));
            Some(h).filter(|_| !slots.is_empty())
        }
        _ => None,
    };
    let idle = w.slot_hosts.is_empty();
    for h in of_host.into_iter().chain(in_tree) {
        if !w.slot_hosts.contains(&h) {
            w.slot_hosts.push(h);
        }
    }
    if idle && !w.slot_hosts.is_empty() {
        let f = w.cb.slots.clone();
        if let Err(e) = vm.call(&f, &U, &[]) {
            report(vm, e);
        }
    }
}
/// The slots that show other nodes than the last time.
fn changed_slots(w: &mut Web) -> Vec<NodeId> {
    let mut out = vec![];
    for h in std::mem::take(&mut w.slot_hosts) {
        for (slot, now) in w.doc.dom.slots(h) {
            if w.slots.get(&slot).map_or(&[][..], |v| v) != now {
                w.slots.insert(slot, now);
                out.push(slot);
            }
        }
    }
    out
}

/// Custom elements in a subtree. `live`: only those that already have a script object.
fn custom_in(w: &Web, root: NodeId, live: bool) -> Vec<NodeId> {
    if w.customs.is_empty() {
        return vec![];
    }
    let is = |n: NodeId| w.doc.dom.el(n).is_some_and(|e| if live { e.defined } else { e.tag.contains('-') && w.customs.contains(&e.tag) || e.attr("is").is_some() });
    deep(&w.doc.dom, root).into_iter().filter(|&n| is(n)).collect()
}
/// `how`: whether they were connected, or null to only upgrade them.
fn react(vm: &mut Vm, els: Vec<NodeId>, how: impl Into<Value>) {
    if els.is_empty() {
        return;
    }
    let f = web(vm).cb.connect.clone();
    let l = wrap_all(vm, &els);
    let l = vm.array(l);
    if let Err(e) = vm.call(&f, &U, &[l, how.into()]) {
        report(vm, e);
    }
}

/// Runs insertion steps for nodes that were just put into the tree.
fn inserted(vm: &mut Vm, nodes: &[NodeId]) {
    let w = web(vm);
    let Some(&first) = nodes.first() else { return };
    if !w.doc.dom.is_connected(first) {
        return;
    }
    let mut scripts = vec![];
    for &n in nodes {
        for s in deep(&w.doc.dom, n) {
            if w.doc.dom.el(s).is_some_and(|e| e.tag == "script" && !e.script_started) {
                scripts.push(s);
            }
        }
    }
    for &n in nodes {
        let c = custom_in(w, n, false);
        react(vm, c, true);
    }
    for s in scripts {
        if w.doc.dom.is_connected(s) {
            prepare_script(vm, s, false);
        }
    }
}

/// `<style>` text changed: rules set through CSSOM no longer apply.
fn text_changed(w: &mut Web, parent: NodeId) {
    if !w.doc.extra_css.is_empty() {
        w.doc.extra_css.remove(&parent);
    }
}

pub fn remove(vm: &mut Vm, n: NodeId) {
    let w = web(vm);
    let Some(p) = w.doc.dom.parent(n) else { return };
    let (prev, next) = if w.observing { (w.doc.dom.prev_sibling(n), w.doc.dom.next_sibling(n)) } else { (None, None) };
    let connected = w.doc.dom.is_connected(n);
    if connected && w.doc.dom.focused.is_some_and(|f| w.doc.dom.holds(n, f)) {
        w.doc.dom.set_focused(None);
    }
    w.doc.dom.detach(n);
    text_changed(w, p);
    slots_touched(vm, p, &[n]);
    record(vm, "childList", p, None, None, &[], &[n], prev, next);
    if connected {
        let c = custom_in(w, n, true);
        react(vm, c, false);
    }
}

/// Whether a node may stand in another one at all.
fn fits(vm: &mut Vm, parent: NodeId, child: NodeId) -> R<()> {
    let w = web(vm);
    if !matches!(w.doc.dom.node(parent).kind, NodeKind::Element(_) | NodeKind::Document | NodeKind::Fragment | NodeKind::Shadow(_)) || w.doc.dom.holds(child, parent) || matches!(w.doc.dom.node(child).kind, NodeKind::Document) {
        return Err(dom_error(vm, "HierarchyRequestError", "The new child element contains the parent."));
    }
    Ok(())
}

pub fn insert(vm: &mut Vm, parent: NodeId, child: NodeId, before: N) -> R<()> {
    fits(vm, parent, child)?;
    let w = web(vm);
    if before.is_some_and(|b| w.doc.dom.parent(b) != Some(parent)) {
        return Err(dom_error(vm, "NotFoundError", "The node before which the new node is to be inserted is not a child of this node."));
    }
    let before = if before == Some(child) { w.doc.dom.next_sibling(child) } else { before };
    let nodes = if matches!(w.doc.dom.node(child).kind, NodeKind::Fragment) {
        w.doc.dom.detach_children(child)
    } else if matches!(w.doc.dom.node(child).kind, NodeKind::Shadow(_)) {
        // The root of a shadow tree stays with its host and gives its contents away.
        let all = w.doc.dom.children(child).to_vec();
        all.iter().for_each(|&n| remove(vm, n));
        all
    } else {
        remove(vm, child);
        vec![child]
    };
    if nodes.is_empty() {
        return Ok(());
    }
    let prev = if !w.observing { None } else { before.map_or_else(|| w.doc.dom.children(parent).last().copied(), |b| w.doc.dom.prev_sibling(b)) };
    for &n in &nodes {
        match before {
            Some(_) => w.doc.dom.insert_before(parent, n, before),
            None => w.doc.dom.append(parent, n),
        }
    }
    text_changed(w, parent);
    slots_touched(vm, parent, &nodes);
    record(vm, "childList", parent, None, None, &nodes, &[], prev, before);
    if w.doc.dom.tag(parent) == "script" {
        // Text added to an empty connected script starts it.
        inserted(vm, &[parent]);
    }
    inserted(vm, &nodes);
    Ok(())
}

/// Replaces all children.
fn replace_all(vm: &mut Vm, parent: NodeId, new: Vec<NodeId>) {
    let w = web(vm);
    let old = w.doc.dom.children(parent).to_vec();
    let connected = w.doc.dom.is_connected(parent);
    let gone: Vec<NodeId> = if connected { old.iter().flat_map(|&n| custom_in(w, n, true)).collect() } else { vec![] };
    if w.doc.dom.focused.is_some_and(|f| f != parent && old.iter().any(|&c| w.doc.dom.holds(c, f))) {
        w.doc.dom.set_focused(None);
    }
    w.doc.dom.detach_children(parent);
    for &n in &new {
        w.doc.dom.append(parent, n);
    }
    text_changed(w, parent);
    if !old.is_empty() || !new.is_empty() {
        slots_touched(vm, parent, &old);
        slots_touched(vm, parent, &new);
        record(vm, "childList", parent, None, None, &new, &old, None, None);
    }
    react(vm, gone, false);
    if w.doc.dom.tag(parent) == "script" {
        inserted(vm, &[parent]);
    }
    inserted(vm, &new);
}

/// Parses markup for insertion under `ctx`; its scripts never run. `declared`: templates
/// may become shadow trees.
pub fn parse(vm: &mut Vm, ctx: NodeId, html: &str, declared: bool) -> Vec<NodeId> {
    let d = &mut web(vm).doc.dom;
    let tag = match &d.node(ctx).kind {
        NodeKind::Element(e) if e.svg && e.tag != "foreignObject" => "svg".into(),
        NodeKind::Element(e) => e.tag.clone(),
        _ => String::new(),
    };
    let v = crate::html::parse_fragment(d, &tag, html, declared);
    for &n in &v {
        for s in deep(d, n) {
            if let Some(e) = d.el_mut(s).filter(|e| e.tag == "script") {
                e.script_started = true;
            }
        }
    }
    v
}
/// `<template>` markup goes to its content fragment.
fn html_target(dom: &Dom, n: NodeId) -> NodeId {
    dom.el(n).and_then(|e| e.content).unwrap_or(n)
}

pub fn set_attr(vm: &mut Vm, n: NodeId, name: &str, value: &str) {
    let w = web(vm);
    let Some(e) = w.doc.dom.el(n) else { return };
    let track = w.observing || e.defined;
    let old = if track { e.attr(name).map(str::to_string) } else { None };
    let defined = e.defined;
    w.doc.dom.set_attr(n, name, value);
    if track {
        record(vm, "attributes", n, Some(name), old.as_deref(), &[], &[], None, None);
        if defined {
            attribute_reaction(vm, n, name, old.as_deref(), Some(value));
        }
    }
    attribute_effect(vm, n, name);
}
pub fn remove_attr(vm: &mut Vm, n: NodeId, name: &str) {
    let w = web(vm);
    let Some(e) = w.doc.dom.el(n) else { return };
    let Some(old) = e.attr(name).map(str::to_string) else { return };
    let defined = e.defined;
    w.doc.dom.remove_attr(n, name);
    record(vm, "attributes", n, Some(name), Some(&old), &[], &[], None, None);
    if defined {
        attribute_reaction(vm, n, name, Some(&old), None);
    }
    slot_effect(vm, n, name);
}
/// `setAttribute` with what the script passed.
fn put_attr(vm: &mut Vm, n: NodeId, a: &[Value]) -> R {
    let k = attr_name(vm, n, a)?;
    if k.is_empty() || k.contains([' ', '\t', '\n', '>', '/', '=', '\0']) {
        return Err(dom_error(vm, "InvalidCharacterError", &format!("'{k}' is not a valid attribute name.")));
    }
    let v = str_arg(vm, a, 1)?;
    set_attr(vm, n, &k, &v);
    Ok(U)
}
fn attribute_reaction(vm: &mut Vm, n: NodeId, name: &str, old: Option<&str>, new: Option<&str>) {
    let f = web(vm).cb.attribute.clone();
    let s = |s: Option<&str>| s.map_or(Value::Null, Value::str);
    let el = wrap(vm, n);
    if let Err(e) = vm.call(&f, &U, &[el, name.into(), s(old), s(new)]) {
        report(vm, e);
    }
}
fn slot_effect(vm: &mut Vm, n: NodeId, name: &str) {
    if let ("slot" | "name", Some(p)) = (name, web(vm).doc.dom.parent(n)) {
        slots_touched(vm, p, &[n]);
    }
}
fn attribute_effect(vm: &mut Vm, n: NodeId, name: &str) {
    slot_effect(vm, n, name);
    let w = web(vm);
    if name == "href" {
        text_changed(w, n);
    }
    let e = w.doc.dom.el(n).unwrap();
    if !matches!(name, "src" | "srcset") || e.svg {
        return;
    }
    if e.tag == "script" && !e.script_started && w.doc.dom.is_connected(n) {
        prepare_script(vm, n, false);
    } else if e.tag == "img" {
        load_image(vm, n);
    }
}

/// Starts loading an `<img>`; its `load`/`error` event follows as a task.
pub fn load_image(vm: &mut Vm, n: NodeId) {
    let w = web(vm);
    let Some(src) = crate::page::image_src(&w.doc.dom, n, w.doc.viewport.0) else { return };
    match w.doc.image_state(&src) {
        Some(s) => {
            let el = wrap(vm, n);
            let f = vm.native_with(0, vec![el, s.is_some().into()], |vm, _, _| {
                let (el, ok) = (vm.data_of(0), vm.data_of(1).truthy());
                fire(vm, el, if ok { "load" } else { "error" }, "Event", &[]);
                Ok(U)
            });
            w.tasks.push_back(f);
        }
        None => {
            w.image_waits.insert(n);
            w.doc.request_image(&src);
        }
    }
}

// ───────────────────────── queries ─────────────────────────

fn selectors(vm: &mut Vm, s: &str) -> R<Rc<Vec<Selector>>> {
    let w = web(vm);
    if let Some(v) = w.selectors.get(s) {
        return Ok(v.clone());
    }
    let v = parse_selector_list(s, None);
    if v.is_empty() || v.len() != crate::css::split_top(s, b',').len() {
        return Err(dom_error(vm, "SyntaxError", &format!("'{s}' is not a valid selector.")));
    }
    if w.selectors.len() > 4000 {
        w.selectors.clear();
    }
    let v = Rc::new(v);
    w.selectors.insert(s.into(), v.clone());
    Ok(v)
}
fn query(vm: &mut Vm, t: &Value, a: &[Value], first: bool) -> R<Vec<NodeId>> {
    let (n, s) = (this(vm, t)?, str_arg(vm, a, 0)?);
    let sel = selectors(vm, &s)?;
    let d = &mut web(vm).doc.dom;
    d.scope = Some(n);
    let v = crate::style::query_all(d, n, &sel, first);
    d.scope = None;
    Ok(v)
}

// ───────────────────────── geometry ─────────────────────────

/// Border box in viewport coordinates.
pub fn rect(w: &mut Web, n: NodeId) -> Option<Rect> {
    let g = w.doc.geometry();
    let g = g.get(&n)?;
    let (sx, sy) = if g.fixed { (0.0, 0.0) } else { w.doc.scroll };
    Some(Rect { x: g.rect.x - sx, y: g.rect.y - sy, ..g.rect })
}
/// Scrolls to an element, for scripts and the keyboard.
pub fn reveal(w: &mut Web, n: NodeId, down: Show, side: Show) {
    let l = w.doc.reveal(n, down, side);
    revealed(w, l);
}
pub fn reveal_focus(w: &mut Web, n: NodeId) {
    let l = w.doc.reveal_focus(n);
    revealed(w, l);
}
fn revealed(w: &mut Web, l: Vec<NodeId>) {
    w.scrolled.extend(l);
    w.repaint = true;
    w.frame_wanted = true;
}
fn is_page(w: &Web, n: NodeId) -> bool {
    w.doc.dom.tag(n) == "html" && w.doc.dom.parent(n) == Some(DOCUMENT)
}
/// Padding box size and content extent; zero for inline boxes.
fn metrics(w: &mut Web, n: NodeId) -> [f32; 6] {
    if is_page(w, n) {
        let t = w.doc.update_layout();
        let (vw, vh) = w.doc.viewport;
        return [vw, vh, t.width.max(vw), t.height.max(vh), 0.0, 0.0];
    }
    let Some(b) = w.doc.find_box(n).filter(|b| b.kind != crate::layout::Kind::Inline) else { return [0.0; 6] };
    let s = &b.style;
    let (l, t) = (s.border(3), s.border(0));
    let (cw, ch) = (b.w - l - s.border(1), b.h - t - s.border(2));
    let (w, h) = if s.scroller() {
        (if b.ext.0 > b.w { b.ext.0 - s.border(1) } else { 0.0 }, if b.ext.1 > b.h { b.ext.1 - s.border(2) } else { 0.0 })
    } else {
        // Contents may also end in the border.
        b.reach()
    };
    [cw, ch, cw.max(w - l), ch.max(h - t), l, t]
}

/// Intersection of the clips applied between `n` and `root`, in viewport coordinates.
pub fn clip_rect(w: &mut Web, n: NodeId, root: N) -> Option<[f32; 4]> {
    let g = w.doc.geometry();
    let mut c: Option<[f32; 4]> = None;
    let mut held = g.get(&n)?.lbox.style.position;
    let mut p = w.doc.dom.flat_parent(n);
    while let Some(x) = p {
        if Some(x) == root {
            break;
        }
        p = w.doc.dom.flat_parent(x);
        let Some(b) = g.get(&x) else { continue };
        // What lies between a box and the one it hangs in does not clip it.
        if held == Position::Fixed && !b.lbox.style.moved() || held == Position::Absolute && !b.lbox.style.abs_container() {
            continue;
        }
        held = b.lbox.style.position;
        let cut = b.lbox.style.cuts();
        if cut.0 || cut.1 {
            let (sx, sy) = if b.fixed { (0.0, 0.0) } else { w.doc.scroll };
            let mut r = [b.rect.x - sx, b.rect.y - sy, b.rect.x + b.rect.width - sx, b.rect.y + b.rect.height - sy];
            if !cut.0 {
                (r[0], r[2]) = (f32::MIN, f32::MAX);
            }
            if !cut.1 {
                (r[1], r[3]) = (f32::MIN, f32::MAX);
            }
            c = Some(c.map_or(r, |c| [c[0].max(r[0]), c[1].max(r[1]), c[2].min(r[2]), c[3].min(r[3])]));
        }
    }
    c
}

pub fn offset_parent(w: &mut Web, n: NodeId) -> N {
    let g = w.doc.geometry();
    if g.get(&n)?.lbox.style.position == Position::Fixed || w.doc.dom.tag(n) == "body" {
        return None;
    }
    let mut p = w.doc.dom.parent_or_host(n);
    while let Some(x) = p {
        let t = w.doc.dom.tag(x);
        if t == "body" || w.doc.styles.get(x).is_some_and(|s| s.position != Position::Static || s.moved()) || matches!(t, "td" | "th" | "table") {
            return Some(x);
        }
        p = w.doc.dom.parent_or_host(x);
    }
    None
}

fn offset(vm: &mut Vm, t: &Value, y: bool) -> R {
    let n = this(vm, t)?;
    let w = web(vm);
    let geo = w.doc.geometry();
    let Some(r) = geo.get(&n).map(|g| g.flat) else { return Ok(0usize.into()) };
    let o = offset_parent(w, n).filter(|&p| w.doc.dom.tag(p) != "body").and_then(|p| geo.get(&p)).map_or((0.0, 0.0), |g| {
        let s = &g.lbox.style;
        (g.flat.x + s.border(3), g.flat.y + s.border(0))
    });
    Ok(Value::Num((if y { r.y - o.1 } else { r.x - o.0 }).round() as f64))
}

fn scroll_get(vm: &mut Vm, t: &Value, y: bool) -> R {
    let n = this(vm, t)?;
    let w = web(vm);
    let v = if is_page(w, n) { w.doc.scroll } else { w.doc.dom.el(n).map_or((0.0, 0.0), |e| (e.scroll_left, e.scroll_top)) };
    Ok(Value::Num(if y { v.1 } else { v.0 } as f64))
}
fn scroll_set(vm: &mut Vm, t: &Value, a: &[Value], y: bool) -> R {
    let (n, v) = (this(vm, t)?, vm.to_number(&arg(a, 0))? as f32);
    let v = if v.is_finite() { v } else { 0.0 };
    let w = web(vm);
    w.repaint = true;
    w.frame_wanted = true;
    if is_page(w, n) {
        *(if y { &mut w.doc.scroll.1 } else { &mut w.doc.scroll.0 }) = v;
        w.doc.clamp_scroll();
        return Ok(U);
    }
    let m = metrics(w, n);
    let can = |s: &Style| s.scroller() && if y { s.overflow_y } else { s.overflow_x } != Overflow::Clip;
    let max = if w.doc.find_box(n).is_none_or(|b| !can(&b.style)) { 0.0 } else if y { m[3] - m[1] } else { m[2] - m[0] };
    let Some(e) = w.doc.dom.el_mut(n) else { return Ok(U) };
    let at = if y { &mut e.scroll_top } else { &mut e.scroll_left };
    let v = v.clamp(0.0, max.max(0.0));
    if *at != v {
        *at = v;
        w.doc.scroll_version += 1;
        w.scrolled.push(n);
    }
    Ok(U)
}

pub fn inner_text(w: &mut Web, n: NodeId) -> String {
    w.doc.update_styles();
    if w.doc.styles.get(n).is_none_or(|s| s.display == Display::None) {
        return w.doc.dom.text_content(n);
    }
    fn go(w: &Web, n: NodeId, pre: bool, out: &mut String) {
        match &w.doc.dom.node(n).kind {
            NodeKind::Text(t) if pre => out.push_str(t),
            NodeKind::Text(t) => {
                for c in t.chars() {
                    if c.is_ascii_whitespace() {
                        if !out.is_empty() && !out.ends_with([' ', '\n']) {
                            out.push(' ');
                        }
                    } else {
                        out.push(c);
                    }
                }
            }
            NodeKind::Element(e) => {
                let Some(s) = w.doc.styles.get(n) else { return };
                if s.display == Display::None {
                    return;
                }
                if e.tag == "br" {
                    out.push('\n');
                    return;
                }
                let block = !s.display.inline_level() && !matches!(s.display, Display::Contents | Display::Cell);
                let edge = |out: &mut String| {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                };
                if block {
                    edge(out);
                }
                for c in w.doc.dom.flat_children(n) {
                    go(w, c, s.white_space.keeps_newlines(), out);
                }
                if block {
                    edge(out);
                } else if s.display == Display::Cell {
                    out.push('\t');
                }
            }
            _ => {}
        }
    }
    let mut out = String::new();
    let pre = w.doc.styles.get(n).is_some_and(|s| s.white_space.keeps_newlines());
    for c in w.doc.dom.flat_children(n) {
        go(w, c, pre, &mut out);
    }
    out.trim_matches(['\n', ' ', '\t']).to_string()
}

fn data(w: &Web, n: NodeId) -> Option<&str> {
    match &w.doc.dom.node(n).kind {
        NodeKind::Text(t) | NodeKind::Comment(t) => Some(t),
        _ => None,
    }
}
fn set_data(vm: &mut Vm, n: NodeId, s: String) {
    let w = web(vm);
    let old = if w.observing { data(w, n).map(str::to_string) } else { None };
    w.doc.dom.set_data(n, s);
    if let Some(p) = w.doc.dom.parent(n) {
        text_changed(w, p);
    }
    record(vm, "characterData", n, None, old.as_deref(), &[], &[], None, None);
}

fn position(dom: &Dom, a: NodeId, b: NodeId) -> u32 {
    if a == b {
        return 0;
    }
    let up = |mut n: NodeId| {
        let mut v = vec![n];
        while let Some(p) = dom.parent(n) {
            v.push(p);
            n = p;
        }
        v.reverse();
        v
    };
    let (x, y) = (up(a), up(b));
    if x[0] != y[0] {
        return 1 | 32 | if a < b { 4 } else { 2 };
    }
    let i = x.iter().zip(&y).take_while(|(p, q)| p == q).count();
    if i == x.len() {
        return 16 | 4;
    }
    if i == y.len() {
        return 8 | 2;
    }
    if dom.index_in_parent(x[i]) < dom.index_in_parent(y[i]) { 4 } else { 2 }
}

// ───────────────────────── installation ─────────────────────────

/// Prototype members written as `name: native`.
macro_rules! get {
    ($vm:ident, $o:ident, $($name:literal: $f:expr),* $(,)?) => { $($vm.accessor($o, Key::new($name), Some($f), None, C);)* };
}
macro_rules! prop {
    ($vm:ident, $o:ident, $name:literal, $g:expr, $s:expr) => {
        $vm.accessor($o, Key::new($name), Some($g), Some($s), C)
    };
}
macro_rules! def {
    ($vm:ident, $o:ident, $($name:literal $len:literal: $f:expr),* $(,)?) => { $($vm.def($o, $name, $len, $f);)* };
}
pub(super) use {def, get};

fn str_or_null(s: Option<&str>) -> Value {
    s.map_or(Value::Null, Value::str)
}
fn element_at(dom: &Dom, mut it: impl Iterator<Item = NodeId>) -> N {
    it.find(|&n| dom.el(n).is_some())
}
/// Attribute name as given, lowercased for HTML elements.
fn attr_name(vm: &mut Vm, n: NodeId, a: &[Value]) -> R<String> {
    let mut s = str_arg(vm, a, 0)?;
    if web(vm).doc.dom.el(n).is_some_and(|e| !e.svg) {
        s.make_ascii_lowercase();
    }
    Ok(s)
}

pub fn install(vm: &mut Vm, sys: Obj) {
    let group = |vm: &mut Vm, n: &str| {
        let o = vm.object();
        sys.m().props.set(Key::new(n), Prop::data(o.into(), WEC));
        o
    };

    let o = group(vm, "Node");
    get! { vm, o,
        "nodeType": |vm, t, _| { let n = this(vm, t)?; Ok(Value::Num(match web(vm).doc.dom.node(n).kind { NodeKind::Element(_) => 1, NodeKind::Text(_) => 3, NodeKind::Comment(_) => 8, NodeKind::Document => 9, NodeKind::Doctype => 10, _ => 11 } as f64)) },
        "nodeName": |vm, t, _| { let n = this(vm, t)?; Ok(match &web(vm).doc.dom.node(n).kind { NodeKind::Element(e) => tag_name(e), NodeKind::Text(_) => "#text".into(), NodeKind::Comment(_) => "#comment".into(), NodeKind::Document => "#document".into(), NodeKind::Doctype => "html".into(), _ => "#document-fragment".into() }) },
        "parentNode": |vm, t, _| { let n = this(vm, t)?; let p = web(vm).doc.dom.parent(n); Ok(wrap_opt(vm, p)) },
        "parentElement": |vm, t, _| { let n = this(vm, t)?; let d = &web(vm).doc.dom; let p = d.parent(n).filter(|&p| d.el(p).is_some()); Ok(wrap_opt(vm, p)) },
        "childNodes": |vm, t, _| { let n = this(vm, t)?; Ok(list(vm, (n, "".into()), List::Child(n))) },
        "firstChild": |vm, t, _| { let n = this(vm, t)?; let c = web(vm).doc.dom.children(n).first().copied(); Ok(wrap_opt(vm, c)) },
        "lastChild": |vm, t, _| { let n = this(vm, t)?; let c = web(vm).doc.dom.children(n).last().copied(); Ok(wrap_opt(vm, c)) },
        "nextSibling": |vm, t, _| { let n = this(vm, t)?; let c = web(vm).doc.dom.next_sibling(n); Ok(wrap_opt(vm, c)) },
        "previousSibling": |vm, t, _| { let n = this(vm, t)?; let c = web(vm).doc.dom.prev_sibling(n); Ok(wrap_opt(vm, c)) },
        "ownerDocument": |vm, t, _| { let n = this(vm, t)?; let d = &web(vm).doc.dom; if matches!(d.node(n).kind, NodeKind::Document) { return Ok(Value::Null) } let r = d.root_of(n); let r = if matches!(d.node(r).kind, NodeKind::Document) { r } else { DOCUMENT }; Ok(wrap(vm, r)) },
        "isConnected": |vm, t, _| { let n = this(vm, t)?; Ok(web(vm).doc.dom.is_connected(n).into()) },
    }
    prop!(vm, o, "nodeValue", |vm, t, _| { let n = this(vm, t)?; Ok(str_or_null(data(web(vm), n))) }, |vm, t, a| {
        let n = this(vm, t)?;
        let s = if arg(a, 0).is_nullish() { String::new() } else { str_arg(vm, a, 0)? };
        if data(web(vm), n).is_some() {
            set_data(vm, n, s);
        }
        Ok(U)
    });
    prop!(vm, o, "textContent", |vm, t, _| {
        let n = this(vm, t)?;
        let w = web(vm);
        Ok(match (&w.doc.dom.node(n).kind, data(w, n)) {
            (NodeKind::Document | NodeKind::Doctype, _) => Value::Null,
            (_, Some(d)) => d.into(),
            _ => w.doc.dom.text_content(n).into(),
        })
    }, |vm, t, a| {
        let n = this(vm, t)?;
        let s = if arg(a, 0).is_nullish() { String::new() } else { str_arg(vm, a, 0)? };
        let w = web(vm);
        if data(w, n).is_some() {
            set_data(vm, n, s);
        } else if !matches!(w.doc.dom.node(n).kind, NodeKind::Document | NodeKind::Doctype) {
            let v = if s.is_empty() { vec![] } else { vec![w.doc.dom.create_text(&s)] };
            replace_all(vm, n, v);
        }
        Ok(U)
    });
    def! { vm, o,
        "appendChild" 1: |vm, t, a| { let (n, c) = (this(vm, t)?, node_arg(vm, a, 0)?); insert(vm, n, c, None)?; Ok(arg(a, 0)) },
        "insertBefore" 2: |vm, t, a| { let (n, c) = (this(vm, t)?, node_arg(vm, a, 0)?); let b = if arg(a, 1).is_nullish() { None } else { Some(node_arg(vm, a, 1)?) }; insert(vm, n, c, b)?; Ok(arg(a, 0)) },
        "removeChild" 1: |vm, t, a| {
            let (n, c) = (this(vm, t)?, node_arg(vm, a, 0)?);
            if web(vm).doc.dom.parent(c) != Some(n) {
                return Err(dom_error(vm, "NotFoundError", "The node to be removed is not a child of this node."));
            }
            remove(vm, c);
            Ok(arg(a, 0))
        },
        "replaceChild" 2: |vm, t, a| {
            let (n, new, old) = (this(vm, t)?, node_arg(vm, a, 0)?, node_arg(vm, a, 1)?);
            if web(vm).doc.dom.parent(old) != Some(n) {
                return Err(dom_error(vm, "NotFoundError", "The node to be replaced is not a child of this node."));
            }
            if new != old {
                insert(vm, n, new, Some(old))?;
                if web(vm).doc.dom.parent(old) == Some(n) {
                    remove(vm, old);
                }
            }
            Ok(arg(a, 1))
        },
        "cloneNode" 0: |vm, t, a| {
            let n = this(vm, t)?;
            let w = web(vm);
            if matches!(w.doc.dom.node(n).kind, NodeKind::Shadow(_)) {
                return Err(dom_error(vm, "NotSupportedError", "ShadowRoot nodes are not clonable."));
            }
            let c = w.doc.dom.clone_node(n, arg(a, 0).truthy());
            if !w.customs.is_empty() && !w.doc.dom.inert(n) {
                let v = custom_in(w, c, false);
                react(vm, v, Value::Null);
            }
            Ok(wrap(vm, c))
        },
        "contains" 1: |vm, t, a| { let n = this(vm, t)?; Ok(node_of(&arg(a, 0)).is_some_and(|c| web(vm).doc.dom.contains(n, c)).into()) },
        "hasChildNodes" 0: |vm, t, _| { let n = this(vm, t)?; Ok((!web(vm).doc.dom.children(n).is_empty()).into()) },
        "compareDocumentPosition" 1: |vm, t, a| { let (n, b) = (this(vm, t)?, node_arg(vm, a, 0)?); Ok(Value::Num(position(&web(vm).doc.dom, n, b) as f64)) },
        "normalize" 0: |vm, t, _| {
            let n = this(vm, t)?;
            let w = web(vm);
            for p in std::iter::once(n).chain(w.doc.dom.descendants(n)) {
                let mut last: N = None;
                for c in w.doc.dom.children(p).to_vec() {
                    let NodeKind::Text(s) = &w.doc.dom.node(c).kind else { last = None; continue };
                    let s = s.clone();
                    match last {
                        _ if s.is_empty() => remove(vm, c),
                        Some(l) => {
                            let t = data(w, l).unwrap_or("").to_string() + &s;
                            set_data(vm, l, t);
                            remove(vm, c);
                        }
                        None => last = Some(c),
                    }
                }
            }
            Ok(U)
        },
    }

    let o = group(vm, "CharacterData");
    prop!(vm, o, "data", |vm, t, _| { let n = this(vm, t)?; Ok(data(web(vm), n).unwrap_or("").into()) }, |vm, t, a| {
        let n = this(vm, t)?;
        let s = if matches!(arg(a, 0), Value::Null) { String::new() } else { str_arg(vm, a, 0)? };
        set_data(vm, n, s);
        Ok(U)
    });
    get! { vm, o, "length": |vm, t, _| { let n = this(vm, t)?; Ok(data(web(vm), n).unwrap_or("").encode_utf16().count().into()) } }
    siblings(vm, o);

    let o = group(vm, "ParentNode");
    get! { vm, o,
        "children": |vm, t, _| { let n = this(vm, t)?; Ok(list(vm, (n, "*".into()), List::Kids(n))) },
        "firstElementChild": |vm, t, _| { let n = this(vm, t)?; let d = &web(vm).doc.dom; let c = element_at(d, d.children(n).iter().copied()); Ok(wrap_opt(vm, c)) },
        "lastElementChild": |vm, t, _| { let n = this(vm, t)?; let d = &web(vm).doc.dom; let c = element_at(d, d.children(n).iter().rev().copied()); Ok(wrap_opt(vm, c)) },
        "childElementCount": |vm, t, _| { let n = this(vm, t)?; let d = &web(vm).doc.dom; Ok(d.children(n).iter().filter(|&&c| d.el(c).is_some()).count().into()) },
    }
    def! { vm, o,
        "querySelector" 1: |vm, t, a| { let v = query(vm, t, a, true)?; Ok(wrap_opt(vm, v.first().copied())) },
        "querySelectorAll" 1: |vm, t, a| { let v = query(vm, t, a, false)?; let v = wrap_all(vm, &v); Ok(node_list(vm, v)) },
    }

    let o = group(vm, "Document");
    finders(vm, o);
    def! { vm, o,
        "createTextNode" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; let n = web(vm).doc.dom.create_text(&s); Ok(wrap(vm, n)) },
        "createComment" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; let n = web(vm).doc.dom.alloc(NodeKind::Comment(s)); Ok(wrap(vm, n)) },
        "createCDATASection" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; let n = web(vm).doc.dom.create_text(&s); Ok(wrap(vm, n)) },
        "createProcessingInstruction" 2: |vm, _, a| { let s = str_arg(vm, a, 1)?; let n = web(vm).doc.dom.alloc(NodeKind::Comment(s)); Ok(wrap(vm, n)) },
        "createDocumentFragment" 0: |vm, _, _| { let n = web(vm).doc.dom.alloc(NodeKind::Fragment); Ok(wrap(vm, n)) },
    }

    let o = group(vm, "Element");
    finders(vm, o);
    siblings(vm, o);
    get! { vm, o,
        "tagName": |vm, t, _| { let n = this(vm, t)?; Ok(web(vm).doc.dom.el(n).map_or(U, tag_name)) },
        "localName": |vm, t, _| { let n = this(vm, t)?; Ok(web(vm).doc.dom.tag(n).into()) },
        "namespaceURI": |vm, t, _| { let n = this(vm, t)?; Ok(if web(vm).doc.dom.el(n).is_some_and(|e| e.svg) { "http://www.w3.org/2000/svg" } else { "http://www.w3.org/1999/xhtml" }.into()) },
        "scrollWidth": |vm, t, _| { let n = this(vm, t)?; Ok(Value::Num(metrics(web(vm), n)[2].round() as f64)) },
        "scrollHeight": |vm, t, _| { let n = this(vm, t)?; Ok(Value::Num(metrics(web(vm), n)[3].round() as f64)) },
        "clientWidth": |vm, t, _| { let n = this(vm, t)?; Ok(Value::Num(metrics(web(vm), n)[0].round() as f64)) },
        "clientHeight": |vm, t, _| { let n = this(vm, t)?; Ok(Value::Num(metrics(web(vm), n)[1].round() as f64)) },
        "clientLeft": |vm, t, _| { let n = this(vm, t)?; Ok(Value::Num(metrics(web(vm), n)[4].round() as f64)) },
        "clientTop": |vm, t, _| { let n = this(vm, t)?; Ok(Value::Num(metrics(web(vm), n)[5].round() as f64)) },
    }
    prop!(vm, o, "scrollTop", |vm, t, _| scroll_get(vm, t, true), |vm, t, a| scroll_set(vm, t, a, true));
    prop!(vm, o, "scrollLeft", |vm, t, _| scroll_get(vm, t, false), |vm, t, a| scroll_set(vm, t, a, false));
    prop!(vm, o, "classList", |vm, t, _| { let n = this(vm, t)?; Ok(token_list(vm, n, "class")) }, |vm, t, a| { let (n, s) = (this(vm, t)?, str_arg(vm, a, 0)?); set_attr(vm, n, "class", &s); Ok(U) });
    prop!(vm, o, "innerHTML", |vm, t, _| { let n = this(vm, t)?; Ok(web(vm).doc.dom.inner_html(n).into()) }, |vm, t, a| { let n = this(vm, t)?; set_inner_html(vm, n, &arg(a, 0), false) });
    prop!(vm, o, "outerHTML", |vm, t, _| { let n = this(vm, t)?; Ok(web(vm).doc.dom.outer_html(n).into()) }, |vm, t, a| {
        let (n, s) = (this(vm, t)?, str_arg(vm, a, 0)?);
        let Some(p) = web(vm).doc.dom.parent(n) else { return Ok(U) };
        for c in parse(vm, p, &s, false) {
            insert(vm, p, c, Some(n))?;
        }
        remove(vm, n);
        Ok(U)
    });
    def! { vm, o,
        "getAttribute" 1: |vm, t, a| { let n = this(vm, t)?; let k = attr_name(vm, n, a)?; Ok(str_or_null(web(vm).doc.dom.attr(n, &k))) },
        "setAttribute" 2: |vm, t, a| { let n = this(vm, t)?; put_attr(vm, n, a) },
        "hasAttribute" 1: |vm, t, a| { let n = this(vm, t)?; let k = attr_name(vm, n, a)?; Ok(web(vm).doc.dom.attr(n, &k).is_some().into()) },
        "removeAttribute" 1: |vm, t, a| { let n = this(vm, t)?; let k = attr_name(vm, n, a)?; remove_attr(vm, n, &k); Ok(U) },
        "getAttributeNames" 0: |vm, t, _| { let n = this(vm, t)?; let v = web(vm).doc.dom.el(n).map(|e| e.attrs.iter().map(|a| Value::str(&a.0)).collect()).unwrap_or_default(); Ok(vm.array(v)) },
        "matches" 1: matches,
        "webkitMatchesSelector" 1: matches,
        "closest" 1: |vm, t, a| {
            let (n, s) = (this(vm, t)?, str_arg(vm, a, 0)?);
            let sel = selectors(vm, &s)?;
            let d = &mut web(vm).doc.dom;
            d.scope = Some(n);
            let mut cur = Some(n);
            while let Some(x) = cur {
                if d.el(x).is_some() && crate::style::matches_any(d, &sel, x) {
                    break;
                }
                cur = d.parent(x);
            }
            d.scope = None;
            Ok(wrap_opt(vm, cur))
        },
        "insertAdjacentHTML" 2: |vm, t, a| {
            let (n, pos, s) = (this(vm, t)?, str_arg(vm, a, 0)?.to_ascii_lowercase(), str_arg(vm, a, 1)?);
            let d = &web(vm).doc.dom;
            let (p, b) = match pos.as_str() {
                "beforebegin" => (d.parent(n), Some(n)),
                "afterend" => (d.parent(n), d.next_sibling(n)),
                "afterbegin" => (Some(n), d.children(n).first().copied()),
                "beforeend" => (Some(n), None),
                _ => return Err(dom_error(vm, "SyntaxError", &format!("The value provided ('{pos}') is not one of 'beforebegin', 'afterbegin', 'beforeend', or 'afterend'."))),
            };
            let Some(p) = p else { return Err(dom_error(vm, "NoModificationAllowedError", "The element has no parent.")) };
            let p = html_target(&web(vm).doc.dom, p);
            for c in parse(vm, p, &s, false) {
                insert(vm, p, c, b)?;
            }
            Ok(U)
        },
    }

    let o = group(vm, "HTMLElement");
    prop!(vm, o, "style", |vm, t, _| { let n = this(vm, t)?; Ok(style_of(vm, n)) }, |vm, t, a| { let (n, s) = (this(vm, t)?, str_arg(vm, a, 0)?); set_attr(vm, n, "style", &s); Ok(U) });
    get! { vm, o,
        "dataset": |vm, t, _| { let n = this(vm, t)?; Ok(extra(vm, DATASET, n, "DOMStringMap")) },
        "offsetWidth": |vm, t, _| { let n = this(vm, t)?; let g = web(vm).doc.geometry(); Ok(Value::Num(g.get(&n).map_or(0.0, |g| g.flat.width.round() as f64))) },
        "offsetHeight": |vm, t, _| { let n = this(vm, t)?; let g = web(vm).doc.geometry(); Ok(Value::Num(g.get(&n).map_or(0.0, |g| g.flat.height.round() as f64))) },
        "offsetTop": |vm, t, _| offset(vm, t, true),
        "offsetLeft": |vm, t, _| offset(vm, t, false),
    }

    let o = group(vm, "TokenList");
    get! { vm, o, "length": |vm, t, _| { let v = token_this(vm, t)?.2; Ok(v.len().into()) } }
    prop!(vm, o, "value", |vm, t, _| { let (n, k, _) = token_this(vm, t)?; Ok(web(vm).doc.dom.attr(n, &k).unwrap_or("").into()) }, |vm, t, a| { let (n, k, _) = token_this(vm, t)?; let s = str_arg(vm, a, 0)?; set_attr(vm, n, &k, &s); Ok(U) });
    def! { vm, o,
        "toString" 0: |vm, t, _| { let (n, k, _) = token_this(vm, t)?; Ok(web(vm).doc.dom.attr(n, &k).unwrap_or("").into()) },
        "item" 1: |vm, t, a| { let v = token_this(vm, t)?.2; let i = vm.to_int(&arg(a, 0))?; Ok(str_or_null(v.get(i as usize).map(|s| s.as_str()))) },
        "contains" 1: |vm, t, a| {
            let (n, k, _) = token_ref(vm, t)?;
            let s = str_arg(vm, a, 0)?;
            let d = &web(vm).doc.dom;
            Ok(if k == "class" { d.el(n).is_some_and(|e| e.has_class(&s)) } else { d.attr(n, &k).unwrap_or("").split_ascii_whitespace().any(|x| x == s) }.into())
        },
        "add" 0: |vm, t, a| token_edit(vm, t, a, |v, s| if !v.contains(s) { v.push(s.clone()) }),
        "remove" 0: |vm, t, a| token_edit(vm, t, a, |v, s| v.retain(|x| x != s)),
        "toggle" 1: |vm, t, a| {
            let has = { let v = token_this(vm, t)?.2; let s = str_arg(vm, a, 0)?; v.contains(&s) };
            let want = if arg(a, 1).is_undef() { !has } else { arg(a, 1).truthy() };
            if want != has {
                token_edit(vm, t, &a[..1], if want { |v, s| v.push(s.clone()) } else { |v, s| v.retain(|x| x != s) })?;
            }
            Ok(want.into())
        },
        "replace" 2: |vm, t, a| {
            let (n, k, mut v) = token_this(vm, t)?;
            let (x, y) = (str_arg(vm, a, 0)?, str_arg(vm, a, 1)?);
            let Some(i) = v.iter().position(|s| *s == x) else { return Ok(false.into()) };
            if v.contains(&y) { v.remove(i); } else { v[i] = y; }
            set_attr(vm, n, &k, &v.join(" "));
            Ok(true.into())
        },
    }

    // Unbound helpers for `web.js`.
    fn el(a: &[Value]) -> NodeId {
        node_of(&arg(a, 0)).unwrap_or(DOCUMENT)
    }
    def! { vm, sys,
        "isNode" 1: |_, _, a| Ok(node_of(&arg(a, 0)).is_some().into()),
        "isElement" 1: |vm, _, a| Ok(node_of(&arg(a, 0)).is_some_and(|n| web(vm).doc.dom.el(n).is_some()).into()),
        "isShadow" 1: |vm, _, a| Ok(node_of(&arg(a, 0)).is_some_and(|n| matches!(web(vm).doc.dom.node(n).kind, NodeKind::Shadow(_))).into()),
        "isHTML" 1: |vm, _, a| Ok(web(vm).doc.dom.el(el(a)).is_some_and(|e| !e.svg).into()),
        "parent" 1: |vm, _, a| { let p = node_of(&arg(a, 0)).and_then(|n| web(vm).doc.dom.parent(n)); Ok(wrap_opt(vm, p)) },
        "root" 1: |vm, _, a| { let r = web(vm).doc.dom.root_of(el(a)); Ok(wrap(vm, r)) },
        "host" 1: |vm, _, a| { let NodeKind::Shadow(h) = web(vm).doc.dom.node(el(a)).kind else { return Ok(Value::Null) }; Ok(wrap(vm, h)) },
        "shadow" 1: |vm, _, a| { let s = web(vm).doc.dom.el(el(a)).and_then(|e| e.shadow); Ok(wrap_opt(vm, s)) },
        "slotOf" 1: |vm, _, a| { let s = node_of(&arg(a, 0)).and_then(|n| web(vm).doc.dom.slot_of(n)); Ok(wrap_opt(vm, s)) },
        "changedSlots" 0: |vm, _, _| { let v = changed_slots(web(vm)); let v = wrap_all(vm, &v); Ok(vm.array(v)) },
        "assigned" 1: |vm, _, a| { let v = web(vm).doc.dom.assigned_nodes(el(a)); let v = wrap_all(vm, &v); Ok(vm.array(v)) },
        "declared" 1: |vm, _, a| Ok(Value::Num(web(vm).doc.dom.el(el(a)).map_or(0, |e| e.declared) as f64)),
        "attachShadow" 2: |vm, _, a| {
            let n = el(a);
            let Some(e) = web(vm).doc.dom.el(n) else { return Err(vm.type_error("not an element")) };
            // The first call takes over a tree from markup, emptied.
            if let (Some(s), true) = (e.shadow, e.declared & 3 == 1 + arg(a, 1).truthy() as u8) {
                let w = web(vm);
                w.doc.dom.el_mut(n).unwrap().declared = 0;
                w.doc.dom.detach_children(s);
                return Ok(wrap(vm, s));
            }
            if !Dom::hosts(&e.tag) || e.shadow.is_some() {
                return Err(dom_error(vm, "NotSupportedError", "This element does not support attachShadow, or already hosts a shadow tree."));
            }
            let s = web(vm).doc.dom.attach_shadow(n);
            Ok(wrap(vm, s))
        },
        "attr" 2: |vm, _, a| { let k = str_arg(vm, a, 1)?; Ok(str_or_null(web(vm).doc.dom.attr(el(a), &k))) },
        // Pages replace the methods of elements; our own classes must not run into that.
        "setAttr" 3: |vm, _, a| put_attr(vm, el(a), &a[1.min(a.len())..]),
        "removeAttr" 2: |vm, _, a| { let k = attr_name(vm, el(a), &a[1.min(a.len())..])?; remove_attr(vm, el(a), &k); Ok(U) },
        "disabled" 1: |vm, _, a| Ok(web(vm).doc.dom.disabled(el(a)).into()),
        "fits" 2: |vm, _, a| { fits(vm, el(a), node_of(&arg(a, 1)).unwrap_or(DOCUMENT))?; Ok(U) },
        "validates" 1: |vm, _, a| Ok(web(vm).doc.dom.validates(el(a)).into()),
        "hasAttr" 2: |vm, _, a| { let k = str_arg(vm, a, 1)?; Ok(web(vm).doc.dom.attr(el(a), &k).is_some().into()) },
        "tokens" 2: |vm, _, a| { let k = str_arg(vm, a, 1)?; Ok(token_list(vm, el(a), &k)) },
        "style" 1: |vm, _, a| Ok(style_of(vm, el(a))),
        "dataset" 1: |vm, _, a| Ok(extra(vm, DATASET, el(a), "DOMStringMap")),
        "content" 1: |vm, _, a| { let c = web(vm).doc.dom.el(el(a)).and_then(|e| e.content); Ok(wrap_opt(vm, c)) },
        "byId" 2: |vm, _, a| { let k = str_arg(vm, a, 1)?; let n = if k.is_empty() { None } else { web(vm).doc.dom.find_id(el(a), &k) }; Ok(wrap_opt(vm, n)) },
        "innerHTML" 1: |vm, _, a| Ok(web(vm).doc.dom.inner_html(el(a)).into()),
        "setInnerHTML" 3: |vm, _, a| set_inner_html(vm, el(a), &arg(a, 1), arg(a, 2).truthy()),
        "innerText" 1: |vm, _, a| Ok(inner_text(web(vm), el(a)).into()),
        "createElement" 2: |vm, _, a| { let t = str_arg(vm, a, 0)?; let n = web(vm).doc.dom.create_element_ns(&t, arg(a, 1).truthy()); Ok(wrap(vm, n)) },
        "isDefined" 1: |vm, _, a| Ok(web(vm).doc.dom.el(el(a)).is_some_and(|e| e.defined).into()),
        "setDefined" 1: |vm, _, a| {
            let d = &mut web(vm).doc.dom;
            if let Some(e) = d.el_mut(el(a)) {
                e.defined = true;
            }
            d.state_changed(el(a));
            Ok(U)
        },
        "defined" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; web(vm).customs.insert(s); Ok(U) },
        "upgrade" 1: |vm, _, a| { let v = custom_in(web(vm), el(a), false); react(vm, v, Value::Null); Ok(U) },
        "findCustom" 2: |vm, _, a| {
            let (r, k) = (el(a), str_arg(vm, a, 1)?);
            let d = &web(vm).doc.dom;
            let v: Vec<NodeId> = deep(d, r).into_iter().filter(|&n| d.el(n).is_some_and(|e| !e.defined && (e.tag == k || e.attr("is").is_some()))).collect();
            let v = wrap_all(vm, &v);
            Ok(vm.array(v))
        },
        "nodeList" 1: |vm, _, a| { let v = vm.list_of(&arg(a, 0))?; Ok(node_list(vm, v)) },
        "docElement" 1: |vm, _, a| { let d = &web(vm).doc.dom; let c = element_at(d, d.children(el(a)).iter().copied()); Ok(wrap_opt(vm, c)) },
        "parseDocument" 2: |vm, _, a| { let s = str_arg(vm, a, 0)?; let n = web(vm).doc.dom.import(crate::html::parse_document(&s, arg(a, 1).truthy())); Ok(wrap(vm, n)) },
        "rect" 1: |vm, _, a| {
            let w = web(vm);
            let mut r = rect(w, el(a));
            if let (Some(r), Some(g)) = (&mut r, w.doc.geometry().get(&el(a))) {
                // Pieces without a width or height do not count beside others.
                let mut full = g.pieces.iter().filter(|p| p.width > 0.0 && p.height > 0.0);
                if let (true, Some(first)) = (g.pieces.len() > 1, full.next()) {
                    let all = full.fold(*first, |a, b| crate::page::union(a, *b));
                    *r = Rect { x: all.x + r.x - g.rect.x, y: all.y + r.y - g.rect.y, ..all };
                }
            }
            let (q, on) = (r.unwrap_or_default(), r.is_some());
            let v = [q.x, q.y, q.width, q.height].iter().map(|v| Value::Num(*v as f64)).chain([Value::Num(on as u8 as f64)]).collect();
            Ok(vm.array(v))
        },
        "rects" 1: |vm, _, a| {
            let w = web(vm);
            let g = w.doc.geometry();
            let Some(g) = g.get(&el(a)) else { return Ok(vm.array(Vec::new())) };
            let (sx, sy) = if g.fixed { (0.0, 0.0) } else { w.doc.scroll };
            let all = if g.pieces.is_empty() { std::slice::from_ref(&g.rect) } else { &g.pieces[..] };
            let v = all.iter().flat_map(|r| [r.x - sx, r.y - sy, r.width, r.height]).map(|v| Value::Num(v as f64)).collect();
            Ok(vm.array(v))
        },
        "textRects" 3: |vm, _, a| {
            let [from, to] = [1, 2].map(|i| if let Value::Num(v) = arg(a, i) { v.max(0.0) as usize } else { 0 });
            let all = web(vm).doc.text_rects(el(a), from, to.max(from));
            let v = all.iter().flat_map(|r| [r.x, r.y, r.width, r.height]).map(|v| Value::Num(v as f64)).collect();
            Ok(vm.array(v))
        },
        "contentBox" 1: |vm, _, a| {
            let n = el(a);
            let b: Option<Rc<LBox>> = web(vm).doc.find_box(n);
            let v = b.map_or([0.0; 6], |b| {
                let s = &b.style;
                let p = |i: usize| s.padding[i].or0(b.w);
                [p(3), p(0), (b.w - p(1) - p(3) - s.border(1) - s.border(3)).max(0.0), (b.h - p(0) - p(2) - s.border(0) - s.border(2)).max(0.0), b.w, b.h]
            });
            let v = v.iter().map(|v| Value::Num(*v as f64)).collect();
            Ok(vm.array(v))
        },
        "clipRect" 2: |vm, _, a| {
            let c = clip_rect(web(vm), el(a), node_of(&arg(a, 1)));
            let Some(c) = c else { return Ok(Value::Null) };
            let v = c.iter().map(|v| Value::Num(*v as f64)).collect();
            Ok(vm.array(v))
        },
        "offsetParent" 1: |vm, _, a| { let n = el(a); let p = offset_parent(web(vm), n); Ok(wrap_opt(vm, p)) },
        "scrollIntoView" 3: |vm, _, a| {
            let (n, down, side) = (el(a), str_arg(vm, a, 1)?, str_arg(vm, a, 2)?);
            reveal(web(vm), n, Show::of(&down), Show::of(&side));
            Ok(U)
        },
        "elementFromPoint" 2: |vm, _, a| {
            let (x, y) = (vm.to_number(&arg(a, 0))? as f32, vm.to_number(&arg(a, 1))? as f32);
            let w = web(vm);
            let mut n = w.doc.hit(x, y);
            while let Some(m) = n {
                match w.doc.dom.node(w.doc.dom.root_of(m)).kind {
                    NodeKind::Shadow(h) => n = Some(h),
                    _ => break,
                }
            }
            Ok(wrap_opt(vm, n))
        },
    }
}

fn tag_name(e: &crate::dom::Element) -> Value {
    if e.svg { e.tag.as_str().into() } else { e.tag.to_ascii_uppercase().into() }
}
fn style_of(vm: &mut Vm, n: NodeId) -> Value {
    extra(vm, STYLE, n, "CSSStyleDeclaration")
}
pub fn computed_of(vm: &mut Vm, n: NodeId, pseudo: &str) -> Value {
    let side = if pseudo.ends_with("before") { 1 } else if pseudo.ends_with("after") { 2 } else { 0 };
    extra(vm, COMPUTED + side * 100, n, "CSSStyleDeclaration")
}
fn set_inner_html(vm: &mut Vm, n: NodeId, v: &Value, declared: bool) -> R {
    let s = if matches!(v, Value::Null) { String::new() } else { vm.to_string(v)? };
    let kids = parse(vm, n, &s, declared);
    let n = html_target(&web(vm).doc.dom, n);
    replace_all(vm, n, kids);
    Ok(U)
}
fn matches(vm: &mut Vm, t: &Value, a: &[Value]) -> R {
    let (n, s) = (this(vm, t)?, str_arg(vm, a, 0)?);
    let sel = selectors(vm, &s)?;
    let d = &mut web(vm).doc.dom;
    d.scope = Some(n);
    let r = crate::style::matches_any(d, &sel, n);
    d.scope = None;
    Ok(r.into())
}

fn token_list(vm: &mut Vm, n: NodeId, attr: &str) -> Value {
    list(vm, (n, format!(" {attr}")), List::Tokens(n, attr.into()))
}
fn token_ref(vm: &mut Vm, t: &Value) -> R<(NodeId, String, u32)> {
    if let Some(Host { class: TOKENS, id }) = t.obj().and_then(|o| o.host()) {
        if let List::Tokens(n, a) = &web(vm).lists[id as usize].0 {
            return Ok((*n, a.clone(), id));
        }
    }
    Err(vm.type_error("Illegal invocation"))
}
fn token_this(vm: &mut Vm, t: &Value) -> R<(NodeId, String, Vec<String>)> {
    let (n, a, id) = token_ref(vm, t)?;
    Ok((n, a, tokens(web(vm), id)))
}
fn token_edit(vm: &mut Vm, t: &Value, a: &[Value], f: fn(&mut Vec<String>, &String)) -> R {
    let (n, k, mut v) = token_this(vm, t)?;
    let old = v.clone();
    for x in a {
        let s = vm.to_string(x)?;
        if s.is_empty() {
            return Err(dom_error(vm, "SyntaxError", "The token provided must not be empty."));
        }
        if s.contains([' ', '\t', '\n']) {
            return Err(dom_error(vm, "InvalidCharacterError", &format!("The token provided ('{s}') contains HTML space characters, which are not valid in tokens.")));
        }
        f(&mut v, &s);
    }
    if v != old {
        set_attr(vm, n, &k, &v.join(" "));
    }
    Ok(U)
}

fn siblings(vm: &mut Vm, o: Obj) {
    get! { vm, o,
        "nextElementSibling": |vm, t, _| { let n = this(vm, t)?; let d = &web(vm).doc.dom; let c = d.parent(n).and_then(|p| { let i = d.index_in_parent(n)?; element_at(d, d.children(p)[i + 1..].iter().copied()) }); Ok(wrap_opt(vm, c)) },
        "previousElementSibling": |vm, t, _| { let n = this(vm, t)?; let d = &web(vm).doc.dom; let c = d.parent(n).and_then(|p| { let i = d.index_in_parent(n)?; element_at(d, d.children(p)[..i].iter().rev().copied()) }); Ok(wrap_opt(vm, c)) },
    }
}
fn finders(vm: &mut Vm, o: Obj) {
    def! { vm, o,
        "getElementsByTagName" 1: |vm, t, a| { let (n, s) = (this(vm, t)?, str_arg(vm, a, 0)?.to_ascii_lowercase()); Ok(list(vm, (n, format!("<{s}")), List::Tag(n, s))) },
        "getElementsByTagNameNS" 2: |vm, t, a| { let (n, s) = (this(vm, t)?, str_arg(vm, a, 1)?); Ok(list(vm, (n, format!("<{s}")), List::Tag(n, s))) },
        "getElementsByClassName" 1: |vm, t, a| { let (n, s) = (this(vm, t)?, str_arg(vm, a, 0)?); let v = s.split_ascii_whitespace().map(str::to_string).collect(); Ok(list(vm, (n, format!(".{s}")), List::Class(n, v))) },
    }
}

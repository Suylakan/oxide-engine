//! `CSSStyleDeclaration`: inline styles and computed values.

use super::node::{def, get as getters, node_of, str_arg};
use super::*;
use crate::css::{P, split_top, split_ws};
use crate::style::*;

/// Property, value, important.
pub type Item = (String, String, bool);

/// Properties scripts can see although nothing is painted differently for them.
const MORE: &str = " transition transition-property transition-duration transition-timing-function transition-delay animation-duration animation-delay animation-timing-function animation-iteration-count animation-direction animation-play-state will-change user-select -webkit-user-select -moz-user-select -ms-user-select touch-action filter -webkit-filter backdrop-filter -webkit-backdrop-filter mix-blend-mode isolation perspective perspective-origin backface-visibility transform-style resize scroll-behavior scroll-snap-type scroll-snap-align overscroll-behavior overscroll-behavior-x overscroll-behavior-y scrollbar-width scrollbar-gutter contain contain-intrinsic-size container-type container-name container outline-width outline-style outline-color outline-offset text-decoration-color text-decoration-style text-decoration-thickness text-shadow text-rendering text-underline-offset text-size-adjust -webkit-text-size-adjust font-variant font-feature-settings font-variation-settings font-stretch font-kerning font-display word-spacing hyphens tab-size quotes counter-increment list-style-image list-style-position caret-color accent-color color-scheme background-attachment background-origin background-blend-mode border-image border-image-source border-image-slice object-position writing-mode unicode-bidi zoom fill-opacity fill-rule stroke-opacity stroke-dasharray stroke-dashoffset stroke-linecap stroke-linejoin stop-color stop-opacity clip-rule vector-effect paint-order image-rendering mask-size mask-position mask-repeat -webkit-mask-size -webkit-mask-position -webkit-mask-repeat mask-composite -webkit-tap-highlight-color -webkit-font-smoothing -webkit-overflow-scrolling -webkit-box-orient -webkit-text-fill-color -webkit-text-stroke shape-outside inset-block-start inset-inline-start d r cx cy x y rx ry offset-path view-transition-name ";

fn known(name: &str) -> bool {
    P::from_name(name).is_some() || !name.is_empty() && !name.contains(' ') && MORE.contains(&format!(" {name} "))
}

/// CSS name of an IDL attribute, if it is a property we know.
fn css_name(w: &mut Web, k: Key) -> Option<Rc<str>> {
    if let Some(n) = w.css_names.get(&k) {
        return n.clone();
    }
    let s = k.to_js().to_string();
    let mut n = String::new();
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            n.push('-');
        }
        n.push(c.to_ascii_lowercase());
    }
    if n == "css-float" {
        n = "float".into();
    } else if ["webkit-", "moz-", "ms-"].iter().any(|p| n.starts_with(p)) {
        n.insert(0, '-');
    }
    let r = known(&n).then(|| Rc::from(n));
    w.css_names.insert(k, r.clone());
    r
}

pub fn parse(text: &str) -> Vec<Item> {
    let mut out: Vec<Item> = vec![];
    for d in split_top(text, b';') {
        let Some((k, v)) = d.split_once(':') else { continue };
        let k = k.trim();
        let k = if k.starts_with("--") { k.to_string() } else { k.to_ascii_lowercase() };
        put(&mut out, &k, v);
    }
    out
}
fn put(out: &mut Vec<Item>, k: &str, v: &str) {
    let v = v.trim();
    let (v, imp) = match v.rfind('!') {
        Some(i) if v[i + 1..].trim().eq_ignore_ascii_case("important") => (v[..i].trim(), true),
        _ => (v, false),
    };
    if k.is_empty() || v.is_empty() || !valid(k, v) {
        return;
    }
    out.retain(|i| i.0 != k);
    out.push((k.into(), v.into(), imp));
}
/// Rejects values the property can never take, so that writes of `5` or `NaNpx` are ignored.
fn valid(k: &str, v: &str) -> bool {
    match P::from_name(k) {
        _ if k.starts_with("--") => true,
        Some(p) => accepts(p, crate::css::old_break(k, v)),
        None => !v.contains("NaN") && !v.contains("undefined"),
    }
}
fn serialize(items: &[Item]) -> String {
    items.iter().map(|(k, v, i)| format!("{k}: {v}{};", if *i { " !important" } else { "" })).collect::<Vec<_>>().join(" ")
}

/// Rule styles share the map with elements, above every node id in use.
fn slot(h: Host) -> NodeId {
    if h.class == STYLE { h.id } else { u32::MAX - h.id }
}
pub fn items(w: &mut Web, h: Host) -> &[Item] {
    let text = match h.class {
        STYLE => w.doc.dom.attr(h.id, "style").unwrap_or(""),
        DECLS => match &w.lists[h.id as usize].0 {
            List::Decls(s) => s,
            _ => "",
        },
        _ => return &[],
    };
    let e = w.decls.entry(slot(h)).or_default();
    if e.0 != text {
        *e = (text.to_string(), parse(text));
    }
    &e.1
}
/// Names of the properties computed styles list: all but the shorthands.
fn longhands() -> &'static [&'static str] {
    static L: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
        let short = |n: &str| {
            let sides = matches!(n.strip_prefix("border-"), Some("top" | "right" | "bottom" | "left" | "inline" | "block" | "width" | "style" | "color" | "radius"));
            sides || n.ends_with("-inline") || n.ends_with("-block") || " background background-position font text-decoration list-style margin padding scroll-margin scroll-padding border outline inset flex flex-flow gap overflow grid grid-area grid-row grid-column grid-template place-content place-items place-self columns column-rule animation transition mask all ".contains(&format!(" {n} "))
        };
        let mut v: Vec<_> = P::NAMES.iter().copied().filter(|n| !short(n)).collect();
        v.sort_unstable();
        v
    });
    &L
}
/// Name of the property at `i`, in the order scripts see them.
fn nth(w: &mut Web, h: Host, i: usize) -> Option<Value> {
    if h.class % 100 == COMPUTED { longhands().get(i).map(|n| Value::str(n)) } else { items(w, h).get(i).map(|i| Value::str(&i.0)) }
}
fn store(vm: &mut Vm, h: Host, v: Vec<Item>) {
    let s = serialize(&v);
    // Reading simple values gives the same again, so they need not be checked twice.
    if v.iter().all(|i| P::from_name(&i.0).is_some() && !i.1.contains([';', '"', '\'', '\\', '{', '}', '*', '!'])) {
        web(vm).decls.insert(slot(h), (s.clone(), v));
    }
    if h.class == STYLE {
        node::set_attr(vm, h.id, "style", &s);
    } else if let List::Decls(t) = &mut web(vm).lists[h.id as usize].0 {
        *t = s;
    }
}

/// Specified value; box longhands fall back to their shorthand.
fn specified(w: &mut Web, h: Host, name: &str) -> String {
    let l = items(w, h);
    if let Some(i) = l.iter().find(|i| i.0 == name) {
        return i.1.clone();
    }
    for (i, side) in ["-top", "-right", "-bottom", "-left"].iter().enumerate() {
        let Some(base) = name.strip_suffix(side) else { continue };
        if matches!(base, "margin" | "padding" | "scroll-margin" | "scroll-padding") {
            if let Some(v) = l.iter().find(|x| x.0 == base) {
                let p = split_ws(&v.1);
                return p.get(i).or(if i == 3 { p.get(1) } else { None }).or(p.get(if i >= 2 { i - 2 } else { 0 })).or(p.first()).map(|s| s.to_string()).unwrap_or_default();
            }
        }
    }
    if matches!(name, "overflow-x" | "overflow-y") {
        return l.iter().find(|i| i.0 == "overflow").map(|i| i.1.clone()).unwrap_or_default();
    }
    if name == "background-color" {
        return l.iter().find(|i| i.0 == "background" && crate::css::parse_color(&i.1).is_some()).map(|i| i.1.clone()).unwrap_or_default();
    }
    String::new()
}

pub fn get(vm: &mut Vm, h: Host, k: Key) -> R<Option<Value>> {
    let w = web(vm);
    if let Some(i) = k.as_index() {
        return Ok(nth(w, h, i as usize));
    }
    let Some(n) = css_name(w, k) else { return Ok(None) };
    Ok(Some(if h.class % 100 == COMPUTED { computed(w, h, &n) } else { specified(w, h, &n) }.into()))
}

pub fn set(vm: &mut Vm, h: Host, k: Key, v: &Value) -> R<bool> {
    let Some(n) = css_name(web(vm), k) else { return Ok(false) };
    let s = if matches!(v, Value::Null) { String::new() } else { vm.to_string(v)? };
    write(vm, h, &n, &s, false);
    Ok(true)
}

fn write(vm: &mut Vm, h: Host, name: &str, v: &str, important: bool) {
    let mut l = items(web(vm), h).to_vec();
    let old = l.clone();
    if v.trim().is_empty() {
        l.retain(|i| i.0 != name && !(i.0.starts_with(name) && i.0[name.len()..].starts_with('-') && matches!(name, "margin" | "padding" | "scroll-margin" | "scroll-padding" | "border" | "background" | "overflow")));
    } else if !important && v.contains('!') {
        return;
    } else if let Some(i) = l.iter_mut().find(|i| i.0 == name) {
        if valid(name, v.trim()) {
            (i.1, i.2) = (v.trim().into(), important);
        }
    } else {
        put(&mut l, name, v);
        if let Some(i) = l.last_mut().filter(|i| i.0 == name) {
            i.2 = important;
        }
    }
    if l != old {
        store(vm, h, l);
    }
}

fn this(vm: &mut Vm, t: &Value) -> R<Host> {
    match t.obj().and_then(|o| o.host()) {
        Some(h) if h.class == STYLE || h.class == DECLS || h.class % 100 == COMPUTED => Ok(h),
        _ => Err(vm.type_error("Illegal invocation")),
    }
}

pub fn install(vm: &mut Vm, sys: Obj) {
    let o = vm.object();
    sys.m().props.set(Key::new("StyleDeclaration"), Prop::data(o.into(), WEC));
    getters! { vm, o,
        "length": |vm, t, _| { let h = this(vm, t)?; Ok(if h.class % 100 == COMPUTED { longhands().len() } else { items(web(vm), h).len() }.into()) },
        "parentRule": |_, _, _| Ok(Value::Null),
    }
    vm.accessor(
        o,
        Key::new("cssText"),
        Some(|vm, t, _| { let h = this(vm, t)?; Ok(serialize(items(web(vm), h)).into()) }),
        Some(|vm, t, a| { let (h, s) = (this(vm, t)?, str_arg(vm, a, 0)?); let v = parse(&s); store(vm, h, v); Ok(U) }),
        C,
    );
    fn name(vm: &mut Vm, a: &[Value]) -> R<String> {
        let s = str_arg(vm, a, 0)?;
        Ok(if s.starts_with("--") { s } else { s.to_ascii_lowercase() })
    }
    def! { vm, o,
        "getPropertyValue" 1: |vm, t, a| { let (h, n) = (this(vm, t)?, name(vm, a)?); let w = web(vm); Ok(if h.class % 100 == COMPUTED { computed(w, h, &n) } else { specified(w, h, &n) }.into()) },
        "getPropertyPriority" 1: |vm, t, a| { let (h, n) = (this(vm, t)?, name(vm, a)?); Ok(if items(web(vm), h).iter().any(|i| i.0 == n && i.2) { "important" } else { "" }.into()) },
        "setProperty" 2: |vm, t, a| {
            let (h, n) = (this(vm, t)?, name(vm, a)?);
            if h.class % 100 == COMPUTED {
                return Err(dom_error(vm, "NoModificationAllowedError", "These styles are computed, and the property is therefore read-only."));
            }
            if !n.starts_with("--") && !known(&n) {
                return Ok(U);
            }
            let v = if matches!(arg(a, 1), Value::Null) { String::new() } else { str_arg(vm, a, 1)? };
            let imp = arg(a, 2).truthy();
            write(vm, h, &n, &v, imp);
            Ok(U)
        },
        "removeProperty" 1: |vm, t, a| { let (h, n) = (this(vm, t)?, name(vm, a)?); let old = specified(web(vm), h, &n); write(vm, h, &n, "", false); Ok(old.into()) },
        "item" 1: |vm, t, a| { let h = this(vm, t)?; let i = vm.to_int(&arg(a, 0))?; Ok(nth(web(vm), h, i as usize).unwrap_or("".into())) },
    }
    def! { vm, sys,
        "computed" 2: |vm, _, a| { let p = str_arg(vm, a, 1)?; let n = node_of(&arg(a, 0)).unwrap_or(DOCUMENT); Ok(node::computed_of(vm, n, &p)) },
        "detachedStyle" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; Ok(node::detached_style(vm, s)) },
        "cssSupports" 1: |vm, _, a| {
            let s = str_arg(vm, a, 0)?;
            let inner = s.trim().trim_start_matches('(').trim_end_matches(')');
            let own = crate::limits::flat(&s, 9) && inner.split_once(':').is_some_and(|(k, v)| known(&k.trim().to_ascii_lowercase()) && !v.trim().is_empty() && valid(&k.trim().to_ascii_lowercase(), v.trim()));
            Ok((crate::css::supports(&s) || own && !s.contains(" and ") && !s.contains(" or ") && !s.trim_start().starts_with("not")).into())
        },
        "color" 1: |vm, _, a| {
            let s = str_arg(vm, a, 0)?;
            Ok(crate::css::parse_color(&s).map_or(Value::Null, |c| if c.a == 255 { format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b) } else { c.css() }.into()))
        },
        "matchMedia" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; let d = &web(vm).doc; Ok(crate::css::media_matches(&s, &crate::css::MediaEnv { print: d.printing, ..d.media_env() }).into()) },
        "splitRules" 1: |vm, _, a| { let s = str_arg(vm, a, 0)?; let v = split_rules(&s).into_iter().map(Value::from).collect(); Ok(vm.array(v)) },
        "sheetSource" 1: |vm, _, a| {
            let w = web(vm);
            let n = node_of(&arg(a, 0)).unwrap_or(DOCUMENT);
            Ok(match w.doc.extra_css.get(&n) { Some(s) => s.as_str().into(), None if w.doc.dom.tag(n) == "style" => w.doc.dom.text_content(n).into(), None => w.doc.link_text(n).map_or(Value::Null, Value::from) })
        },
        "sheetReady" 1: |vm, _, a| { let w = web(vm); let n = node_of(&arg(a, 0)).unwrap_or(DOCUMENT); Ok(w.doc.dom.attr(n, "href").is_some_and(|h| w.doc.css_ready(h)).into()) },
        "setSheet" 2: |vm, _, a| {
            let s = if matches!(arg(a, 1), Value::Null) { None } else { Some(str_arg(vm, a, 1)?) };
            let w = web(vm);
            if let Some(n) = node_of(&arg(a, 0)) {
                match s {
                    Some(s) => drop(w.doc.extra_css.insert(n, s)),
                    None => drop(w.doc.extra_css.remove(&n)),
                }
                w.doc.dom.version += 1;
            }
            Ok(U)
        },
        "register" 3: |vm, _, a| {
            let (n, i) = (str_arg(vm, a, 0)?, if matches!(arg(a, 2), Value::Undefined) { None } else { Some(str_arg(vm, a, 2)?.into()) });
            let d = &mut web(vm).doc;
            let mut s = d.registered.as_deref().cloned().unwrap_or_default();
            let fresh = !s.props.iter().any(|p| *p.0 == *n);
            if fresh {
                s.props.push((n.as_str().into(), arg(a, 1).truthy(), i));
                d.registered = Some(std::sync::Arc::new(s));
                d.dom.version += 1;
            }
            Ok(fresh.into())
        },
        "adopt" 2: |vm, _, a| {
            let root = node_of(&arg(a, 0)).unwrap_or(DOCUMENT);
            let mut v = vec![];
            for t in vm.list_of(&arg(a, 1))? {
                v.push(vm.to_string(&t)?);
            }
            let w = web(vm);
            if w.sheets.len() > 500 {
                w.sheets.clear();
            }
            let mut list = vec![];
            for t in v.into_iter().filter(|t| !t.trim().is_empty()) {
                let s = w.sheets.entry(t).or_insert_with_key(|t| std::sync::Arc::new(crate::css::parse_stylesheet(t))).clone();
                list.push(s);
            }
            w.doc.adopted.insert(root, list);
            w.doc.dom.version += 1;
            Ok(U)
        },
    }
}

/// Splits a style sheet into the text of its top-level rules.
fn split_rules(css: &str) -> Vec<String> {
    let b = css.as_bytes();
    let (mut out, mut cur, mut depth, mut i) = (vec![], String::new(), 0i32, 0);
    let mut start = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                cur.push_str(&css[start..i]);
                i = css[i + 2..].find("*/").map_or(b.len(), |e| i + e + 4);
                start = i;
                continue;
            }
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' => depth += 1,
            b'}' | b';' => {
                if b[i] == b'}' {
                    depth -= 1;
                }
                if depth <= 0 {
                    cur.push_str(&css[start..=i]);
                    out.push(std::mem::take(&mut cur).trim().to_string());
                    start = i + 1;
                    depth = 0;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out.retain(|r| r.len() > 1);
    out
}

// ───────────────────────── computed values ─────────────────────────

fn px(v: f32) -> String {
    let v = (v * 10000.0).round() / 10000.0;
    format!("{}px", if v == 0.0 { 0.0 } else { v })
}
fn len(l: &Len) -> String {
    match l {
        Len::Auto => "auto".into(),
        Len::Px(v) => px(*v),
        Len::Pct(p) => format!("{p}%"),
        Len::Calc(_) => px(l.or0(0.0)),
        Len::MinContent => "min-content".into(),
        Len::MaxContent => "max-content".into(),
        Len::FitContent => "fit-content".into(),
    }
}
fn gap(l: &Len) -> String {
    if l.is_auto() { "normal".into() } else { len(l) }
}
fn align(a: Align) -> &'static str {
    match a {
        Align::Auto => "auto",
        Align::Normal => "normal",
        Align::Stretch => "stretch",
        Align::Start => "flex-start",
        Align::Center => "center",
        Align::End => "flex-end",
        Align::Baseline => "baseline",
        Align::Between => "space-between",
        Align::Around => "space-around",
        Align::Evenly => "space-evenly",
    }
}
fn side_index(name: &str) -> Option<usize> {
    ["-top", "-right", "-bottom", "-left"].iter().position(|s| name.contains(s))
}

fn computed(w: &mut Web, h: Host, name: &str) -> String {
    let n = h.id;
    if w.doc.dom.el(n).is_none() || !w.doc.dom.is_connected(n) {
        return String::new();
    }
    let set = w.doc.style_set();
    let styles = w.doc.styles.clone();
    let s = match h.class / 100 {
        1 => styles.before.get(&n).cloned(),
        2 => styles.after.get(&n).cloned(),
        _ => Some(style_on_demand(&w.doc.dom, &set, &styles, n)),
    };
    let Some(s) = s else { return if name == "content" { "none".into() } else { String::new() } };
    if name.starts_with("--") {
        return s.vars.get(name).map(|v| v.trim().to_string()).unwrap_or_default();
    }
    let used = |w: &mut Web| if s.display == Display::None || h.class >= 100 { None } else { w.doc.find_box(n).filter(|b| b.kind != crate::layout::Kind::Inline) };
    let four = |f: &dyn Fn(usize) -> String| {
        let v = [f(0), f(1), f(2), f(3)];
        if v[0] == v[1] && v[1] == v[2] && v[2] == v[3] { v[0].clone() } else if v[0] == v[2] && v[1] == v[3] { format!("{} {}", v[0], v[1]) } else { v.join(" ") }
    };
    let line_style = |b: BorderStyle| match b {
        BorderStyle::None => "none",
        BorderStyle::Solid => "solid",
        BorderStyle::Dashed => "dashed",
        BorderStyle::Dotted => "dotted",
        BorderStyle::Double => "double",
    };
    let bstyle = |i: usize| line_style(s.border_style[i]);
    let bcolor = |i: usize| s.border_color[i].unwrap_or(s.color).css();
    let flow = |o: Overflow| match o {
        Overflow::Visible => "visible",
        Overflow::Hidden => "hidden",
        Overflow::Scroll => "scroll",
        Overflow::Auto => "auto",
        Overflow::Clip => "clip",
    };
    let line = |l: &GridLine| match l {
        GridLine::Auto => "auto".into(),
        GridLine::Line(i) => i.to_string(),
        GridLine::Span(n) => format!("span {n}"),
        GridLine::Named(n) => n.clone(),
    };
    match name {
        "display" => s.display.css().into(),
        "position" => ["static", "relative", "absolute", "fixed", "sticky"][s.position as usize].into(),
        "float" => ["none", "left", "right", "none"][s.float as usize].into(),
        "clear" => ["none", "left", "right", "both"][s.clear as usize].into(),
        "width" | "height" | "inline-size" | "block-size" => {
            let wide = matches!(name, "width" | "inline-size");
            match used(w) {
                Some(b) => {
                    let (a, z) = if wide { (3, 1) } else { (0, 2) };
                    let frame = if s.border_box { 0.0 } else { s.border(a) + s.border(z) + s.padding[a].or0(b.w) + s.padding[z].or0(b.w) };
                    px((if wide { b.w } else { b.h }) - frame)
                }
                None => len(if wide { &s.width } else { &s.height }),
            }
        }
        "min-width" | "min-height" => match if name == "min-width" { &s.min_width } else { &s.min_height } {
            Len::Auto => "auto".into(),
            l => len(l),
        },
        "max-width" | "max-height" => match if name == "max-width" { &s.max_width } else { &s.max_height } {
            Len::Auto => "none".into(),
            l => len(l),
        },
        "top" | "right" | "bottom" | "left" => len(&s.inset[match name { "top" => 0, "right" => 1, "bottom" => 2, _ => 3 }]),
        "margin" | "padding" => {
            let v = if name == "margin" { &s.margin } else { &s.padding };
            four(&|i| len(&v[i]))
        }
        _ if (name.starts_with("margin-") || name.starts_with("padding-")) && side_index(name).is_some() => {
            let v = &(if name.starts_with('m') { &s.margin } else { &s.padding })[side_index(name).unwrap()];
            match v {
                Len::Px(_) => len(v),
                _ => {
                    let base = w.doc.dom.parent_or_host(n).and_then(|p| w.doc.find_box(p)).map_or(0.0, |b| b.w);
                    px(v.or0(base))
                }
            }
        }
        "scroll-margin" => four(&|i| px(s.scroll_margin[i])),
        "scroll-padding" => four(&|i| len(&s.scroll_padding[i])),
        _ if name.starts_with("scroll-margin-") && side_index(name).is_some() => px(s.scroll_margin[side_index(name).unwrap()]),
        _ if name.starts_with("scroll-padding-") && side_index(name).is_some() => len(&s.scroll_padding[side_index(name).unwrap()]),
        "border-radius" => four(&|i| len(&s.radius[i])),
        "border-top-left-radius" => len(&s.radius[0]),
        "border-top-right-radius" => len(&s.radius[1]),
        "border-bottom-right-radius" => len(&s.radius[2]),
        "border-bottom-left-radius" => len(&s.radius[3]),
        "border-collapse" => if s.border_collapse { "collapse" } else { "separate" }.into(),
        "border-spacing" => format!("{} {}", px(s.border_spacing.0), px(s.border_spacing.1)),
        "border-width" => four(&|i| px(s.border(i))),
        "border-style" => four(&|i| bstyle(i).into()),
        "border-color" => four(&bcolor),
        _ if name.starts_with("border") => {
            let i = side_index(name).unwrap_or(0);
            if name.ends_with("-width") {
                px(s.border(i))
            } else if name.ends_with("-style") {
                bstyle(i).into()
            } else if name.ends_with("-color") {
                bcolor(i)
            } else {
                format!("{} {} {}", px(s.border(i)), bstyle(i), bcolor(i))
            }
        }
        "color" => s.color.css(),
        "background-color" => s.background.css(),
        "background-image" | "mask-image" | "-webkit-mask-image" => {
            let v: Vec<String> = if name.starts_with('b') { &s.bg_layers } else { &s.mask }.iter().map(|l| match &l.image { _ if l.is_blank() => "none".into(), BgImage::Url(u) => format!("url(\"{}\")", w.doc.resolve(u)), BgImage::Gradient(_) => "linear-gradient()".into() }).collect();
            if v.is_empty() { "none".into() } else { v.join(", ") }
        }
        "font-size" => px(s.font.size),
        "font-weight" => s.font.weight.to_string(),
        "font-stretch" | "font-width" => format!("{}%", crate::fonts::axes(s.font.axes).width),
        "font-variation-settings" => {
            let v: Vec<String> = crate::fonts::axes(s.font.axes).set.iter().map(|(t, v)| format!("\"{}\" {}", String::from_utf8_lossy(t), v)).collect();
            if v.is_empty() { "normal".into() } else { v.join(", ") }
        }
        "font-style" => if s.font.italic { "italic" } else { "normal" }.into(),
        "font-family" => crate::fonts::family_name(s.font.family).into(),
        "font" => format!("{}{} {} {}", if s.font.italic { "italic " } else { "" }, s.font.weight, px(s.font.size), crate::fonts::family_name(s.font.family)),
        "line-height" => match s.line_height {
            LineHeight::Normal => "normal".into(),
            LineHeight::Num(n) => px(n * s.font.size),
            LineHeight::Px(v) => px(v),
        },
        "letter-spacing" => if s.letter_spacing == 0.0 { "normal".into() } else { px(s.letter_spacing) },
        "text-align" => ["start", "left", "center", "right", "justify", "-webkit-center", "-webkit-left", "-webkit-right", "end"][s.text_align as usize].into(),
        "text-transform" => ["none", "uppercase", "lowercase", "capitalize"][s.text_transform as usize].into(),
        "text-indent" => len(&s.text_indent),
        "text-overflow" => if s.ellipsis { "ellipsis" } else { "clip" }.into(),
        "text-decoration-line" | "text-decoration" => {
            let v: Vec<&str> = [(1, "underline"), (4, "overline"), (2, "line-through")].iter().filter(|d| s.deco & d.0 != 0).map(|d| d.1).collect();
            if v.is_empty() { "none".into() } else { v.join(" ") }
        }
        "white-space" => ["normal", "nowrap", "pre", "pre-wrap", "pre-line"][s.white_space as usize].into(),
        "word-break" => if s.break_all { "break-all" } else if s.keep_all { "keep-all" } else { "normal" }.into(),
        "overflow-wrap" => if s.break_word { "break-word" } else { "normal" }.into(),
        "visibility" => if s.visible { "visible" } else { "hidden" }.into(),
        "opacity" => s.opacity.to_string(),
        "overflow" => if s.overflow_x == s.overflow_y { flow(s.overflow_x).into() } else { format!("{} {}", flow(s.overflow_x), flow(s.overflow_y)) },
        "overflow-x" => flow(s.overflow_x).into(),
        "overflow-y" => flow(s.overflow_y).into(),
        "z-index" => s.z_index.map_or("auto".into(), |z| z.to_string()),
        "box-sizing" => if s.border_box { "border-box" } else { "content-box" }.into(),
        "cursor" => ["auto", "pointer", "text", "default", "not-allowed", "move", "grab"][s.cursor as usize].into(),
        "print-color-adjust" | "-webkit-print-color-adjust" => if s.exact { "exact" } else { "economy" }.into(),
        "color-scheme" => s.scheme.as_deref().unwrap_or("normal").into(),
        "pointer-events" => if s.pointer_events { "auto" } else { "none" }.into(),
        "vertical-align" => match &s.vertical_align {
            VAlign::Baseline => "baseline".into(),
            VAlign::Sub => "sub".into(),
            VAlign::Super => "super".into(),
            VAlign::Top => "top".into(),
            VAlign::Middle => "middle".into(),
            VAlign::Bottom => "bottom".into(),
            VAlign::TextTop => "text-top".into(),
            VAlign::TextBottom => "text-bottom".into(),
            VAlign::Len(l) => len(l),
        },
        "transform" => {
            if s.transform.is_empty() {
                return "none".into();
            }
            let (bw, bh) = used(w).map_or((0.0, 0.0), |b| (b.w, b.h));
            // The matrix is reported without the origin's translation.
            let t = crate::paint::transform_matrix(&Style { transform_origin: (Len::ZERO, Len::ZERO), place: vec![], ..(*s).clone() }, bw, bh);
            format!("matrix({}, {}, {}, {}, {}, {})", t.sx, t.ky, t.kx, t.sy, t.tx, t.ty)
        }
        "translate" | "rotate" | "scale" => match s.place.iter().find(|o| P::from_name(name) == Some(spot(o))) {
            Some(TfOp::Translate(x, y)) if *y == Len::ZERO => len(x),
            Some(TfOp::Translate(x, y)) => format!("{} {}", len(x), len(y)),
            Some(TfOp::Rotate(a)) => format!("{a}deg"),
            Some(TfOp::Scale(x, y)) if x == y => x.to_string(),
            Some(TfOp::Scale(x, y)) => format!("{x} {y}"),
            _ => "none".into(),
        },
        "flex-grow" => s.flex_grow.to_string(),
        "flex-shrink" => s.flex_shrink.to_string(),
        "flex-basis" => s.flex_basis.as_ref().map_or("auto".into(), len),
        "flex-direction" => match (s.flex_column, s.flex_reverse) {
            (false, false) => "row",
            (false, true) => "row-reverse",
            (true, false) => "column",
            (true, true) => "column-reverse",
        }
        .into(),
        "flex-wrap" => ["nowrap", "wrap", "wrap-reverse"][s.flex_wrap as usize].into(),
        "order" => s.order.to_string(),
        "justify-content" => align(s.justify_content).into(),
        "align-items" => align(s.align_items).into(),
        "align-self" => align(s.align_self).into(),
        "align-content" => align(s.align_content).into(),
        "justify-items" => align(s.justify_items).into(),
        "justify-self" => align(s.justify_self).into(),
        "row-gap" => gap(&s.row_gap),
        "column-gap" => gap(&s.col_gap),
        "gap" => if s.row_gap == s.col_gap { gap(&s.row_gap) } else { format!("{} {}", gap(&s.row_gap), gap(&s.col_gap)) },
        "grid-template-columns" | "grid-template-rows" => {
            let t = if name.ends_with("columns") { &s.grid_cols } else { &s.grid_rows };
            let one = |t: &TrackSize| match t { TrackSize::Len(l) => len(l), TrackSize::Fr(f) => format!("{f}fr"), TrackSize::Fit(l) => format!("fit-content({})", len(l)) };
            if t.tracks.is_empty() { "none".into() } else { t.tracks.iter().map(|t| if t.min == t.max { one(&t.max) } else { format!("minmax({}, {})", one(&t.min), one(&t.max)) }).collect::<Vec<_>>().join(" ") }
        }
        "grid-column-start" => line(&s.grid_col.0),
        "grid-column-end" => line(&s.grid_col.1),
        "grid-row-start" => line(&s.grid_row.0),
        "grid-row-end" => line(&s.grid_row.1),
        "object-fit" => ["fill", "contain", "cover", "none", "scale-down"][s.object_fit as usize].into(),
        "aspect-ratio" => s.aspect.map_or("auto".into(), |a| format!("{a} / 1")),
        "list-style-position" => if s.list_inside { "inside" } else { "outside" }.into(),
        "list-style-type" => ["none", "disc", "circle", "square", "decimal", "lower-alpha", "upper-alpha", "lower-roman", "upper-roman", "disclosure-closed", "disclosure-open"][s.list_type as usize].into(),
        "content" => match &s.content {
            Some(c) if h.class >= 100 => format!("\"{c}\""),
            _ if h.class >= 100 => "none".into(),
            _ => "normal".into(),
        },
        "box-shadow" => if s.shadows.is_empty() { "none".into() } else { s.shadows.iter().map(|x| format!("{} {} {} {} {}", x.color.unwrap_or(s.color).css(), px(x.x), px(x.y), px(x.blur), px(x.spread))).collect::<Vec<_>>().join(", ") },
        "-webkit-line-clamp" => s.line_clamp.map_or("none".into(), |n| n.to_string()),
        "direction" => "ltr".into(),
        "writing-mode" => "horizontal-tb".into(),
        n if n.starts_with("transition-") || n.starts_with("animation-") => s.motion.clone().unwrap_or_default().css(n).unwrap_or_default(),
        "filter" | "-webkit-filter" => crate::filter::css(&s.filter),
        "backdrop-filter" | "-webkit-backdrop-filter" => crate::filter::css(&s.backdrop),
        "mix-blend-mode" => crate::style::BLENDS.iter().find(|b| b.1 == s.blend).map_or("normal", |b| b.0).into(),
        "scrollbar-width" => if s.bar { "auto" } else { "none" }.into(),
        "isolation" => if s.isolate & 1 != 0 { "isolate" } else { "auto" }.into(),
        "inset" => four(&|i| len(&s.inset[i])),
        "flex" => format!("{} {} {}", s.flex_grow, s.flex_shrink, s.flex_basis.as_ref().map_or("auto".into(), len)),
        "transform-origin" => {
            let (bw, bh) = used(w).map_or((0.0, 0.0), |b| (b.w, b.h));
            format!("{} {}", px(s.transform_origin.0.or0(bw)), px(s.transform_origin.1.or0(bh)))
        }
        "outline" => s.outline.map_or("rgb(0, 0, 0) none 0px".into(), |(w, c)| format!("{} solid {}", c.css(), px(w))),
        "outline-color" => s.outline.map_or(s.color, |o| o.1).css(),
        "fill" | "stroke" => {
            use crate::style::SvgPaint as Sp;
            match if name == "fill" { &s.fill } else { &s.stroke } {
                None if name == "fill" => "rgb(0, 0, 0)".into(),
                Some(Sp::Color(c)) => c.css(),
                Some(Sp::Current) => s.color.css(),
                Some(Sp::Url(u)) => format!("url(\"#{u}\")"),
                _ => "none".into(),
            }
        }
        "stroke-width" => px(s.stroke_width.unwrap_or(1.0)),
        "stroke-dashoffset" => px(s.stroke_dashoffset.unwrap_or(0.0)),
        "fill-opacity" | "stroke-opacity" | "fill-rule" | "clip-rule" | "stroke-linecap" | "stroke-linejoin" | "stroke-miterlimit" | "stroke-dasharray" | "text-anchor" => s.svg.clone().unwrap_or_default().css(name),
        "scroll-behavior" | "touch-action" | "will-change" | "user-select" => {
            let v = specified(w, Host { class: STYLE, id: n }, name);
            if v.is_empty() { "auto".into() } else { v }
        }
        "perspective" | "clip-path" | "contain" | "text-shadow" => "none".into(),
        "outline-width" => px(s.outline.map_or(0.0, |o| o.0)),
        "outline-style" => if s.outline.is_some() { "solid" } else { "none" }.into(),
        "zoom" => "1".into(),
        "outline-offset" => "0px".into(),
        "column-count" => s.columns.map_or("auto".into(), |c| c.to_string()),
        "column-width" => s.col_width.map_or("auto".into(), px),
        "column-fill" => if s.col_fill { "auto" } else { "balance" }.into(),
        "column-span" => if s.col_span { "all" } else { "none" }.into(),
        "column-rule-width" => px(if s.col_rule.1 == BorderStyle::None { 0.0 } else { s.col_rule.0 }),
        "column-rule-style" => line_style(s.col_rule.1).into(),
        "column-rule-color" => s.col_rule.2.unwrap_or(s.color).css(),
        "break-before" => s.breaks[0].css().into(),
        "break-after" => s.breaks[1].css().into(),
        "break-inside" => s.breaks[2].css().into(),
        "orphans" => s.orphans.to_string(),
        "widows" => s.widows.to_string(),
        // Unmodelled properties report what the element itself specifies.
        _ => specified(w, Host { class: STYLE, id: n }, name),
    }
}

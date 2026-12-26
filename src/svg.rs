//! Vector renderer for inline `<svg>` subtrees and standalone `.svg` images.

use std::rc::Rc;
use std::sync::Arc;

use tiny_skia::{
    Color as SkColor, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, MaskType, Paint, Path, PathBuilder, Pixmap,
    PixmapMut, PixmapPaint, Point, RadialGradient, Rect as SkRect, Shader, SpreadMode, Stroke, StrokeDash, Transform,
};

use crate::css::{Color, MediaEnv, P, parse_color, parse_stylesheet};
use crate::dom::{DOCUMENT, Dom, Element, NodeId, NodeKind};
use crate::fonts::FontSet;
use crate::style::{Display, FontSpec, Style, StyleSet, Styles, SvgPaint, compute_styles, parse_svg_paint};

/// Decodes a standalone SVG document. Returns (natural width, height, raster).
pub fn rasterize_document(src: &str, scale: f32) -> Option<(f32, f32, Pixmap)> {
    let start = src.find("<svg")?;
    let dom = crate::html::parse_html(&src[start..]);
    let root = dom.find_tag(DOCUMENT, "svg")?;
    let e = dom.el(root)?;
    let vb = view_box(&dom, root);
    let num = |n: &str| e.attr_ci(n).filter(|v| !v.ends_with('%')).and_then(leading_num);
    let (w, h) = match (num("width"), num("height"), vb) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(v)) => (w, w * v[3] / v[2]),
        (None, Some(h), Some(v)) => (h * v[2] / v[3], h),
        (_, _, Some(v)) => (v[2], v[3]),
        _ => (300.0, 150.0),
    };
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let k = scale.max(48.0 / w.max(h)).min(2048.0 / w.max(h));
    let mut css = String::new();
    for n in dom.descendants(root) {
        if dom.tag(n) == "style" {
            css.push_str(&dom.text_content(n));
        }
    }
    let env = MediaEnv { width: w, height: h, scale, dark: false, quirks: false, print: false };
    let set = StyleSet::new(&[(DOCUMENT, Arc::new(parse_stylesheet(&css)), String::new())], env);
    let styles = compute_styles(&dom, &set);
    let mut pm = Pixmap::new((w * k).ceil().max(1.0) as u32, (h * k).ceil().max(1.0) as u32)?;
    thread_local! {
        /// Pictures of their own see the installed fonts only.
        static FONTS: FontSet = FontSet::load_system();
    }
    FONTS.with(|f| render(pm.as_mut(), &dom, &styles, root, Transform::from_scale(k, k), w, h, f));
    Some((w, h, pm))
}

fn leading_num(s: &str) -> Option<f32> {
    let s = s.trim();
    let e = s.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))).unwrap_or(s.len());
    s[..e].parse().ok()
}

fn view_box(dom: &Dom, n: NodeId) -> Option<[f32; 4]> {
    let v = numbers(dom.el(n)?.attr_ci("viewBox")?);
    (v.len() == 4 && v[2] > 0.0 && v[3] > 0.0).then(|| [v[0], v[1], v[2], v[3]])
}

fn view_transform(dom: &Dom, n: NodeId, w: f32, h: f32) -> Transform {
    let Some(v) = view_box(dom, n) else { return Transform::identity() };
    let par = dom.el(n).and_then(|e| e.attr_ci("preserveAspectRatio")).unwrap_or("");
    let (sx, sy) = (w / v[2], h / v[3]);
    if par.starts_with("none") {
        return Transform::from_translate(-v[0], -v[1]).post_scale(sx, sy);
    }
    let s = if par.contains("slice") { sx.max(sy) } else { sx.min(sy) };
    let ax = if par.contains("xMin") { 0.0 } else if par.contains("xMax") { 1.0 } else { 0.5 };
    let ay = if par.contains("YMin") { 0.0 } else if par.contains("YMax") { 1.0 } else { 0.5 };
    Transform::from_translate(-v[0], -v[1]).post_scale(s, s).post_translate((w - v[2] * s) * ax, (h - v[3] * s) * ay)
}

/// Inherited properties only pictures use, and a few of gradients that nothing below them sees.
#[derive(Debug, Clone, PartialEq)]
pub struct More {
    fill_opacity: f32,
    stroke_opacity: f32,
    fill_rule: FillRule,
    clip_rule: FillRule,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dash: Vec<f32>,
    /// Part of its width a text moves to the left.
    anchor: f32,
    /// Part of the font size a text moves down.
    baseline: f32,
    stop: SvgPaint,
    stop_opacity: f32,
    /// Transforms relate to the shape and not to the picture.
    own_box: bool,
    /// Lines are as wide on the screen as they say.
    fixed: bool,
}

impl Default for More {
    fn default() -> Self {
        More {
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            fill_rule: FillRule::Winding,
            clip_rule: FillRule::Winding,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 4.0,
            dash: vec![],
            anchor: 0.0,
            baseline: 0.0,
            stop: SvgPaint::Color(Color::BLACK),
            stop_opacity: 1.0,
            own_box: false,
            fixed: false,
        }
    }
}

impl More {
    pub fn css(&self, name: &str) -> String {
        let rule = |r: FillRule| if r == FillRule::EvenOdd { "evenodd" } else { "nonzero" }.to_string();
        match name {
            "fill-opacity" => self.fill_opacity.to_string(),
            "stroke-opacity" => self.stroke_opacity.to_string(),
            "fill-rule" => rule(self.fill_rule),
            "clip-rule" => rule(self.clip_rule),
            "stroke-linecap" => ["butt", "round", "square"][self.cap as usize].into(),
            "stroke-linejoin" => match self.join { LineJoin::Round => "round", LineJoin::Bevel => "bevel", _ => "miter" }.into(),
            "stroke-miterlimit" => self.miter.to_string(),
            "stroke-dasharray" => if self.dash.is_empty() { "none".into() } else { self.dash.iter().map(|v| format!("{v}px")).collect::<Vec<_>>().join(", ") },
            _ => ["start", "middle", "end"][(self.anchor * 2.0) as usize].into(),
        }
    }

    pub fn set(&mut self, p: P, v: &str) -> Option<()> {
        let v = v.trim();
        let part = || crate::style::calc_number(v).map(|x| x.clamp(0.0, 1.0));
        let one_of = |l: &[&str]| l.contains(&v).then_some(());
        let rule = || match v { "evenodd" => Some(FillRule::EvenOdd), "nonzero" => Some(FillRule::Winding), _ => None };
        match p {
            P::FillOpacity => self.fill_opacity = part()?,
            P::StrokeOpacity => self.stroke_opacity = part()?,
            P::FillRule => self.fill_rule = rule()?,
            P::ClipRule => self.clip_rule = rule()?,
            P::StrokeLinecap => self.cap = match v { "round" => LineCap::Round, "square" => LineCap::Square, "butt" => LineCap::Butt, _ => return None },
            P::StrokeLinejoin => self.join = match v { "round" => LineJoin::Round, "bevel" => LineJoin::Bevel, "miter" | "miter-clip" | "arcs" => LineJoin::Miter, _ => return None },
            P::StrokeMiterlimit => self.miter = leading_num(v)?,
            P::StrokeDasharray => {
                let list = v.replace("px", " ");
                if v != "none" && list.split([',', ' ', '\t', '\n', '\r']).any(|t| !t.is_empty() && crate::style::calc_number(t).is_none_or(|n| n < 0.0)) {
                    return None;
                }
                self.dash = numbers(&list);
                if self.dash.len() % 2 == 1 {
                    self.dash.extend_from_within(..);
                }
            }
            P::TextAnchor => self.anchor = match v { "middle" => 0.5, "end" => 1.0, "start" => 0.0, _ => return None },
            P::DominantBaseline => {
                self.baseline = match v {
                    "central" => 0.35,
                    "middle" => 0.26,
                    "hanging" | "text-before-edge" | "text-top" | "before-edge" => 0.8,
                    "text-after-edge" | "ideographic" | "after-edge" => -0.2,
                    "auto" | "alphabetic" | "baseline" | "mathematical" | "use-script" | "no-change" | "reset-size" | "text-bottom" | "bottom" | "top" | "center" => 0.0,
                    _ => return None,
                }
            }
            P::StopColor => self.stop = parse_svg_paint(v)?,
            P::StopOpacity => self.stop_opacity = part()?,
            P::VectorEffect => {
                one_of(&["none", "non-scaling-stroke", "non-scaling-size", "non-rotation", "fixed-position"])?;
                self.fixed = v == "non-scaling-stroke";
            }
            P::TransformBox => {
                one_of(&["content-box", "border-box", "fill-box", "stroke-box", "view-box"])?;
                self.own_box = v == "fill-box";
            }
            _ => {}
        }
        Some(())
    }
}

/// Renders the `<svg>` element `root` into a `w`×`h` box placed by `t`.
#[allow(clippy::too_many_arguments)]
pub fn render(pm: PixmapMut, dom: &Dom, styles: &Styles, root: NodeId, t: Transform, w: f32, h: f32, fonts: &FontSet) {
    let mut r = Renderer { pm, dom, styles, fonts, depth: 0, left: 500_000, pictures: 1_000_000_000, measured: Default::default(), px: (t.sx * t.sy).abs().sqrt() };
    let t = t.pre_concat(view_transform(dom, root, w, h));
    let view = view_box(dom, root).map_or((w, h), |v| (v[2], v[3]));
    let st = styles.get(root);
    let font = st.map_or(Style::initial().font, |s| s.font);
    let base = Ctx { t, view, opacity: 1.0, fill: None, stroke: None, color: None, more: st.and_then(|s| s.svg.clone()).unwrap_or_default(), font, clip: false };
    r.children(root, &base);
}

#[derive(Clone)]
struct Ctx {
    t: Transform,
    /// Size percentages relate to.
    view: (f32, f32),
    opacity: f32,
    /// Overrides inherited through `<use>`.
    fill: Option<SvgPaint>,
    stroke: Option<SvgPaint>,
    color: Option<Color>,
    more: Rc<More>,
    font: FontSpec,
    /// Only the shapes matter, for `<clipPath>`.
    clip: bool,
}

struct Renderer<'a> {
    pm: PixmapMut<'a>,
    dom: &'a Dom,
    styles: &'a Styles,
    fonts: &'a FontSet,
    /// How many `<use>` elements and separately drawn groups are around.
    depth: u32,
    /// Elements that may still be drawn: references to references multiply. Other work counts
    /// as so many elements.
    left: u32,
    /// Pixels that further pictures of groups may have.
    pictures: u32,
    /// Elements that `bounds` looked at, which count like drawn ones.
    measured: std::cell::Cell<u32>,
    /// Device pixels per CSS pixel.
    px: f32,
}

/// Value of a presentation attribute that may also stand in the `style` attribute.
fn prop<'e>(e: &'e Element, k: &str) -> Option<&'e str> {
    let own = e.attr("style").and_then(|s| s.split(';').find_map(|d| d.split_once(':').filter(|(a, _)| a.trim() == k).map(|(_, v)| v.trim())));
    own.or_else(|| e.attr(k))
}

/// A length in user units; `of` is what percentages relate to.
fn length(v: &str, of: f32, em: f32) -> Option<f32> {
    let n = leading_num(v)?;
    let v = v.trim();
    Some(if v.ends_with('%') {
        n * of / 100.0
    } else if v.ends_with("rem") {
        n * 16.0
    } else if v.ends_with("em") {
        n * em
    } else if v.ends_with("pt") {
        n * 4.0 / 3.0
    } else {
        n
    })
}

const UNSTYLED: &[(&str, P)] = &[
    ("fill-opacity", P::FillOpacity),
    ("stroke-opacity", P::StrokeOpacity),
    ("fill-rule", P::FillRule),
    ("clip-rule", P::ClipRule),
    ("stroke-linecap", P::StrokeLinecap),
    ("stroke-linejoin", P::StrokeLinejoin),
    ("stroke-miterlimit", P::StrokeMiterlimit),
    ("stroke-dasharray", P::StrokeDasharray),
    ("text-anchor", P::TextAnchor),
    ("dominant-baseline", P::DominantBaseline),
    ("stop-color", P::StopColor),
    ("stop-opacity", P::StopOpacity),
    ("vector-effect", P::VectorEffect),
];

impl<'a> Renderer<'a> {
    fn children(&mut self, n: NodeId, c: &Ctx) {
        for &k in self.dom.children(n) {
            self.node(k, c);
        }
    }

    /// Properties of an element: its own ones, or for those without a style what the attributes say.
    fn more(&self, n: NodeId, c: &Ctx) -> Rc<More> {
        match self.styles.get(n) {
            Some(s) if c.fill.is_none() => s.svg.clone().unwrap_or_default(),
            _ => {
                let mut m = c.more.clone();
                let Some(e) = self.dom.el(n) else { return m };
                for (k, p) in UNSTYLED {
                    if let Some(v) = prop(e, k) {
                        Rc::make_mut(&mut m).set(*p, v);
                    }
                }
                m
            }
        }
    }

    /// Draws with `f` on an empty picture, unless there were too many of them already.
    fn aside(&mut self, w: u32, h: u32, f: impl FnOnce(&mut Renderer)) -> Option<Pixmap> {
        self.pictures = self.pictures.checked_sub(w.checked_mul(h)?)?;
        let mut pm = Pixmap::new(w, h)?;
        let mut r = Renderer { pm: pm.as_mut(), dom: self.dom, styles: self.styles, fonts: self.fonts, depth: self.depth + 1, left: self.left, pictures: self.pictures, measured: Default::default(), px: self.px };
        f(&mut r);
        (self.left, self.pictures) = (r.left, r.pictures);
        Some(pm)
    }
    /// The part of the picture that a `<clipPath>` can show, as x, y, width and height: all of
    /// it unless the path is made of plain shapes.
    fn shown(&self, clip: NodeId, c: &Ctx) -> Option<(i32, i32, u32, u32)> {
        let (w, h) = (self.pm.width(), self.pm.height());
        let plain = |&k: &NodeId| {
            let shape = matches!(self.dom.tag(k), "path" | "rect" | "circle" | "ellipse" | "polygon" | "polyline" | "line");
            self.dom.el(k).is_none() || shape && !self.styles.get(k).is_some_and(|s| s.moved())
        };
        if !self.dom.children(clip).iter().all(plain) {
            return Some((0, 0, w, h));
        }
        let b = self.bounds_within(clip, c)?.transform(c.t)?;
        // One more for smoothing.
        let (x0, y0) = ((b.left().floor() - 1.0).max(0.0), (b.top().floor() - 1.0).max(0.0));
        let (x1, y1) = ((b.right().ceil() + 1.0).min(w as f32), (b.bottom().ceil() + 1.0).min(h as f32));
        (x1 > x0 && y1 > y0).then(|| (x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32))
    }

    /// Element a `url(#id)` points to.
    fn target(&self, v: Option<&str>, tag: &str) -> Option<NodeId> {
        let v = v?.trim().strip_prefix("url(")?.trim_end_matches(')').trim_matches(['"', '\'', ' ']);
        self.dom.find_id(DOCUMENT, v.rsplit('#').next()?).filter(|n| self.dom.tag(*n).eq_ignore_ascii_case(tag))
    }

    /// Font of an element inside of `c`.
    fn font(&self, n: NodeId, e: &Element, c: &Ctx) -> FontSpec {
        let mut font = c.font;
        match self.styles.get(n) {
            Some(s) if c.fill.is_none() => font = s.font,
            _ => {
                if let Some(v) = prop(e, "font-size").and_then(|v| length(v, font.size, font.size)) {
                    font.size = v;
                }
                if let Some(v) = prop(e, "font-family") {
                    font.family = crate::fonts::family_id(v);
                }
                if let Some(v) = prop(e, "font-weight") {
                    font.weight = match v { "bold" => 700, "normal" => 400, v => v.parse().unwrap_or(font.weight) };
                }
            }
        }
        font
    }

    fn node(&mut self, n: NodeId, c: &Ctx) {
        let dom = self.dom;
        let Some(e) = dom.el(n) else { return };
        let st = self.styles.get(n).cloned();
        if st.as_ref().is_some_and(|s| s.display == Display::None || !s.visible) || self.depth > 24 || self.left == 0 || crate::limits::deep() {
            return;
        }
        self.left = self.left.saturating_sub(1 + self.measured.take());
        let mut c = c.clone();
        c.more = self.more(n, &c);
        c.font = self.font(n, e, &c);
        if let Some(t) = e.attr("transform").and_then(parse_transform) {
            c.t = c.t.pre_concat(t);
        }
        if let Some(s) = st.as_ref().filter(|s| s.moved()) {
            let r = if c.more.own_box { self.bounds(n, &c) } else { SkRect::from_xywh(0.0, 0.0, c.view.0, c.view.1) };
            if let Some(r) = r {
                let m = crate::paint::transform_matrix(s, r.width(), r.height());
                c.t = c.t.pre_translate(r.x(), r.y()).pre_concat(m).pre_translate(-r.x(), -r.y());
            }
        }
        // Nodes outside the styled tree (in a hidden picture) read attributes directly.
        if st.is_none() || c.fill.is_some() {
            let up = dom.parent(n).and_then(|p| self.styles.get(p));
            let own = |attr: &str, get: fn(&Style) -> &Option<SvgPaint>| {
                let set = st.as_ref().filter(|s| up.is_some_and(|u| get(u) != get(s))).and_then(|s| get(s).clone());
                set.or_else(|| prop(e, attr).and_then(parse_svg_paint))
            };
            c.fill = own("fill", |s| &s.fill).or(c.fill);
            c.stroke = own("stroke", |s| &s.stroke).or(c.stroke);
        }
        if let Some(v) = prop(e, "color").and_then(parse_color).filter(|_| c.color.is_some()) {
            c.color = Some(v);
        }
        let opacity = match &st {
            Some(s) => s.opacity,
            None => prop(e, "opacity").and_then(leading_num).unwrap_or(1.0),
        };
        if c.opacity * opacity <= 0.002 {
            return;
        }
        let (mask, clip) = (self.target(prop(e, "mask"), "mask"), self.target(prop(e, "clip-path"), "clipPath"));
        let group = matches!(e.tag.as_str(), "g" | "svg" | "use" | "a") && dom.children(n).len() != 1;
        if mask.is_none() && clip.is_none() && (opacity > 0.998 || !group) {
            c.opacity *= opacity;
            let refers = e.tag == "use";
            self.depth += refers as u32;
            self.draw(n, e, st.as_deref(), c);
            self.depth -= refers as u32;
            return;
        }
        // Groups that are translucent, masked or cut are drawn on their own first.
        let mut shapes = vec![];
        let mut area = (0, 0, self.pm.width(), self.pm.height());
        for (m, luma) in mask.map(|m| (m, true)).into_iter().chain(clip.map(|m| (m, false))) {
            let me = dom.el(m).unwrap();
            let mut k = Ctx { opacity: 1.0, fill: None, stroke: None, color: None, clip: !luma || c.clip, ..c.clone() };
            if let Some(t) = me.attr("transform").and_then(parse_transform) {
                k.t = k.t.pre_concat(t);
            }
            if me.attr_ci(if luma { "maskContentUnits" } else { "clipPathUnits" }) == Some("objectBoundingBox") {
                let Some(b) = self.bounds(n, &c) else { return };
                k.t = k.t.pre_translate(b.x(), b.y()).pre_scale(b.width(), b.height());
                k.view = (1.0, 1.0);
            }
            if self.styles.get(m).is_none() {
                k.fill = Some(SvgPaint::Color(Color::BLACK));
            }
            if !luma {
                let Some(a) = self.shown(m, &k) else { return };
                area = a;
            }
            let kind = if luma && prop(me, "mask-type") != Some("alpha") { MaskType::Luminance } else { MaskType::Alpha };
            shapes.push((m, k, kind));
        }
        let (x, y, w, h) = area;
        let here = |c: Ctx| Ctx { t: c.t.post_translate(-x as f32, -y as f32), ..c };
        let inner = here(Ctx { opacity: 1.0, ..c.clone() });
        let Some(mut pic) = self.aside(w, h, |r| r.draw(n, e, st.as_deref(), inner)) else {
            // Better without its effects than not at all.
            c.opacity *= opacity;
            self.depth += 1;
            self.draw(n, e, st.as_deref(), c);
            self.depth -= 1;
            return;
        };
        for (m, k, kind) in shapes {
            let k = here(k);
            if let Some(shape) = self.aside(w, h, |r| r.children(m, &k)) {
                pic.apply_mask(&Mask::from_pixmap(shape.as_ref(), kind));
            }
        }
        let paint = PixmapPaint { opacity: c.opacity * opacity, ..Default::default() };
        self.pm.draw_pixmap(x, y, pic.as_ref(), &paint, Transform::identity(), None);
    }

    fn draw(&mut self, n: NodeId, e: &Element, st: Option<&Style>, mut c: Ctx) {
        let dom = self.dom;
        let em = c.font.size;
        let (vw, vh) = c.view;
        match e.tag.as_str() {
            "g" | "a" | "switch" => self.children(n, &c),
            "svg" => {
                let get = |a: &str, of: f32| e.attr(a).and_then(|v| length(v, of, em));
                let (w, h) = (get("width", vw).unwrap_or(vw).max(1.0), get("height", vh).unwrap_or(vh).max(1.0));
                c.t = c.t.pre_translate(get("x", vw).unwrap_or(0.0), get("y", vh).unwrap_or(0.0)).pre_concat(view_transform(dom, n, w, h));
                c.view = view_box(dom, n).map_or((w, h), |v| (v[2], v[3]));
                self.children(n, &c);
            }
            "use" => {
                let get = |a: &str, of: f32| e.attr(a).and_then(|v| length(v, of, em));
                let href = e.attr("href").or(e.attr("xlink:href")).unwrap_or("");
                let Some(target) = href.strip_prefix('#').and_then(|i| dom.find_id(DOCUMENT, i)) else { return };
                c.t = c.t.pre_translate(get("x", vw).unwrap_or(0.0), get("y", vh).unwrap_or(0.0));
                if let Some(s) = st {
                    c.fill = c.fill.or(s.fill.clone());
                    c.stroke = c.stroke.or(s.stroke.clone());
                    c.color = c.color.or(Some(s.color));
                }
                c.fill = c.fill.or(Some(SvgPaint::Color(Color::BLACK)));
                if matches!(dom.tag(target), "symbol" | "svg") {
                    let v = view_box(dom, target);
                    let (w, h) = (get("width", vw).unwrap_or(vw), get("height", vh).unwrap_or(vh));
                    c.t = c.t.pre_concat(view_transform(dom, target, w, h));
                    c.view = v.map_or((w, h), |v| (v[2], v[3]));
                    c.more = self.more(target, &c);
                    if let Some(f) = dom.attr(target, "fill").and_then(parse_svg_paint) {
                        c.fill = Some(f);
                    }
                    if let Some(f) = dom.attr(target, "stroke").and_then(parse_svg_paint) {
                        c.stroke = Some(f);
                    }
                    self.children(target, &c);
                } else {
                    self.node(target, &c);
                }
            }
            "text" => self.text(n, &c),
            _ => {
                if let Some(p) = self.outline(e, &c) {
                    self.shape(n, &p, &c);
                }
            }
        }
    }

    /// Path of a basic shape.
    fn outline(&self, e: &Element, c: &Ctx) -> Option<Path> {
        let (vw, vh) = c.view;
        let get = |a: &str, of: f32| e.attr(a).and_then(|v| length(v, of, c.font.size));
        let (x, y) = (|a: &str| get(a, vw).unwrap_or(0.0), |a: &str| get(a, vh).unwrap_or(0.0));
        match e.tag.as_str() {
            "path" => parse_path(e.attr("d")?),
            "rect" => {
                let (w, h) = (x("width"), y("height"));
                let (rx, ry) = (get("rx", vw), get("ry", vh));
                let r = rx.or(ry).unwrap_or(0.0).min(w / 2.0).min(ry.or(rx).unwrap_or(0.0).min(h / 2.0));
                if r > 0.0 { crate::paint::round_rect_path(x("x"), y("y"), w, h, [r; 4]) } else { SkRect::from_xywh(x("x"), y("y"), w, h).filter(|r| r.width() > 0.0 && r.height() > 0.0).map(PathBuilder::from_rect) }
            }
            "circle" | "ellipse" => {
                let r = get("r", ((vw * vw + vh * vh) / 2.0).sqrt()).unwrap_or(0.0);
                let (rx, ry) = if e.tag == "circle" { (r, r) } else { (x("rx"), y("ry")) };
                PathBuilder::from_oval(SkRect::from_xywh(x("cx") - rx, y("cy") - ry, rx * 2.0, ry * 2.0)?)
            }
            "line" => {
                let mut pb = PathBuilder::new();
                pb.move_to(x("x1"), y("y1"));
                pb.line_to(x("x2"), y("y2"));
                pb.finish()
            }
            "polygon" | "polyline" => {
                let mut pb = PathBuilder::new();
                for (i, p) in numbers(e.attr("points")?).chunks_exact(2).enumerate() {
                    if i == 0 { pb.move_to(p[0], p[1]) } else { pb.line_to(p[0], p[1]) }
                }
                if e.tag == "polygon" {
                    pb.close();
                }
                pb.finish()
            }
            _ => None,
        }
    }

    /// Box around an element in its own coordinates.
    fn bounds(&self, n: NodeId, c: &Ctx) -> Option<SkRect> {
        let e = self.dom.el(n).filter(|_| !crate::limits::deep())?;
        self.measured.set(self.measured.get().saturating_add(1));
        let c = &Ctx { font: self.font(n, e, c), ..c.clone() };
        if e.tag == "text" {
            let mut all: Option<SkRect> = None;
            self.runs(n, c).iter().filter_map(|r| r.1.compute_tight_bounds()).for_each(|b| all = Some(all.map_or(b, |a| around(a, b))));
            return all;
        }
        if let Some(p) = self.outline(e, c) {
            return p.compute_tight_bounds();
        }
        self.bounds_within(n, c)
    }
    fn bounds_within(&self, n: NodeId, c: &Ctx) -> Option<SkRect> {
        let mut all: Option<SkRect> = None;
        for &k in self.dom.children(n) {
            let t = self.dom.attr(k, "transform").and_then(parse_transform);
            let b = self.bounds(k, c).and_then(|b| t.map_or(Some(b), |t| b.transform(t)));
            all = match (all, b) {
                (Some(a), Some(b)) => Some(around(a, b)),
                (a, b) => a.or(b),
            };
        }
        all
    }

    fn text(&mut self, n: NodeId, c: &Ctx) {
        for (k, p, c) in self.runs(n, c) {
            self.shape(k, &p, &c);
        }
    }

    /// Outlines of the pieces of a `<text>` with the elements they belong to.
    fn runs(&self, n: NodeId, c: &Ctx) -> Vec<(NodeId, Path, Ctx)> {
        let mut t = Typing { at: (0.0, 0.0), start: 0, from: 0.0, space: true, runs: vec![] };
        self.typed(n, c, &mut t);
        t.anchor();
        let det = (c.t.sx * c.t.sy - c.t.kx * c.t.ky).abs().sqrt().max(0.01);
        let mut out = vec![];
        for r in t.runs {
            let mut pb = PathBuilder::new();
            for (ch, x, y) in r.glyphs {
                self.fonts.outline(&r.c.font, ch, x, y, det, &mut pb);
            }
            if let Some(p) = pb.finish() {
                out.push((r.n, p, r.c));
            }
        }
        out
    }

    fn typed(&self, n: NodeId, c: &Ctx, t: &mut Typing) {
        let Some(e) = self.dom.el(n).filter(|_| !crate::limits::deep()) else { return };
        let em = c.font.size;
        let list = |a: &str, of: f32| -> Vec<f32> { e.attr(a).map(|v| v.split([' ', ',', '\n']).filter_map(|v| length(v, of, em)).collect()).unwrap_or_default() };
        let (xs, ys) = (list("x", c.view.0), list("y", c.view.1));
        if !xs.is_empty() || !ys.is_empty() {
            t.anchor();
            t.at = (xs.first().copied().unwrap_or(t.at.0), ys.first().copied().unwrap_or(t.at.1));
            t.from = t.at.0;
            t.space = true;
        }
        t.at.0 += list("dx", c.view.0).first().unwrap_or(&0.0);
        t.at.1 += list("dy", c.view.1).first().unwrap_or(&0.0);
        let face = self.fonts.face(&c.font);
        let spacing = self.styles.get(n).map_or(0.0, |s| s.letter_spacing);
        let mut count = 0;
        for &k in self.dom.children(n) {
            if let NodeKind::Text(s) = &self.dom.nodes[k as usize].kind {
                let mut glyphs = vec![];
                for ch in s.chars() {
                    let ch = if ch.is_whitespace() { ' ' } else { ch };
                    if ch == ' ' && t.space {
                        continue;
                    }
                    t.space = ch == ' ';
                    if count > 0 && count < xs.len() {
                        t.at.0 = xs[count];
                    }
                    count += 1;
                    glyphs.push((ch, t.at.0, t.at.1 + c.more.baseline * em));
                    t.at.0 += self.fonts.advance(&c.font, &face, ch) + spacing;
                }
                t.runs.push(Run { n, c: c.clone(), glyphs, end: t.at.0 });
            } else if matches!(self.dom.tag(k), "tspan" | "a" | "textPath") {
                let mut k_ctx = c.clone();
                k_ctx.more = self.more(k, c);
                match self.styles.get(k) {
                    Some(s) if s.display == Display::None => continue,
                    Some(s) if c.fill.is_none() => k_ctx.font = s.font,
                    _ => {
                        let e = self.dom.el(k).unwrap();
                        k_ctx.font.size = prop(e, "font-size").and_then(|v| length(v, em, em)).unwrap_or(em);
                        k_ctx.fill = prop(e, "fill").and_then(parse_svg_paint).or(k_ctx.fill);
                    }
                }
                self.typed(k, &k_ctx, t);
            }
        }
    }

    fn shape(&mut self, n: NodeId, p: &Path, c: &Ctx) {
        let m = c.more.clone();
        if c.clip {
            let paint = Paint { anti_alias: true, ..Default::default() };
            self.pm.fill_path(p, &paint, m.clip_rule, c.t, None);
            return;
        }
        let st = self.styles.get(n);
        let color = c.color.or(st.map(|s| s.color)).unwrap_or(Color::BLACK);
        let pick = |over: &Option<SvgPaint>, own: Option<SvgPaint>, d: SvgPaint| over.clone().or(own).unwrap_or(d);
        let fill = pick(&c.fill, st.and_then(|s| s.fill.clone()), SvgPaint::Color(Color::BLACK));
        // Set together with the fill inside of `<use>`.
        let own = if c.fill.is_some() { None } else { st.and_then(|s| s.stroke.clone()) };
        let stroke = pick(&c.stroke, own, SvgPaint::None);
        if let Some(sh) = self.paint(&fill, color, c.opacity * m.fill_opacity, p, c) {
            let paint = Paint { shader: sh, anti_alias: true, ..Default::default() };
            self.pm.fill_path(p, &paint, m.fill_rule, c.t, None);
        }
        if let Some(sh) = self.paint(&stroke, color, c.opacity * m.stroke_opacity, p, c) {
            let get = |k: &str| {
                let mut cur = Some(n);
                while let Some(x) = cur {
                    if let Some(v) = self.dom.el(x).and_then(|e| prop(e, k)).and_then(leading_num) {
                        return Some(v);
                    }
                    cur = self.dom.parent(x);
                }
                None
            };
            let width = st.and_then(|s| s.stroke_width).or_else(|| get("stroke-width")).unwrap_or(1.0);
            if width <= 0.0 {
                return;
            }
            let shift = st.and_then(|s| s.stroke_dashoffset).or_else(|| get("stroke-dashoffset")).unwrap_or(0.0);
            let dash = if m.dash.is_empty() { None } else { StrokeDash::new(m.dash.clone(), shift) };
            let sk = Stroke { width, miter_limit: m.miter, line_cap: m.cap, line_join: m.join, dash };
            let paint = Paint { shader: sh, anti_alias: true, ..Default::default() };
            if let Some(p) = m.fixed.then(|| p.clone().transform(c.t)).flatten() {
                let k = self.px;
                let dash = sk.dash.and_then(|_| StrokeDash::new(m.dash.iter().map(|v| v * k).collect(), shift * k));
                self.pm.stroke_path(&p, &paint, &Stroke { width: width * k, dash, ..sk }, Transform::identity(), None);
            } else {
                self.pm.stroke_path(p, &paint, &sk, c.t, None);
            }
        }
    }

    fn paint(&self, p: &SvgPaint, cur: Color, o: f32, path: &Path, c: &Ctx) -> Option<Shader<'static>> {
        let solid = |c: Color| {
            let c = c.fade(o);
            (c.a > 0).then(|| Shader::SolidColor(SkColor::from_rgba8(c.r, c.g, c.b, c.a)))
        };
        match p {
            SvgPaint::None => None,
            SvgPaint::Current => solid(cur),
            SvgPaint::Color(c) => solid(*c),
            SvgPaint::Url(id) => self.gradient(id, o, path, c),
        }
    }

    fn gradient(&self, id: &str, o: f32, path: &Path, c: &Ctx) -> Option<Shader<'static>> {
        let dom = self.dom;
        // Attributes and stops may live on the gradients it refers to.
        let mut chain = vec![dom.find_id(DOCUMENT, id.rsplit('#').next()?)?];
        while chain.len() < 5 {
            let last = *chain.last().unwrap();
            let Some(h) = dom.attr(last, "href").or(dom.attr(last, "xlink:href")) else { break };
            let Some(n) = dom.find_id(DOCUMENT, h.trim_start_matches('#')) else { break };
            chain.push(n);
        }
        let attr = |k: &str| chain.iter().find_map(|n| dom.el(*n)?.attr_ci(k));
        let src = *chain.iter().find(|n| dom.children(**n).iter().any(|c| dom.tag(*c) == "stop"))?;
        let mut stops: Vec<GradientStop> = Vec::new();
        for &k in dom.children(src) {
            let Some(s) = dom.el(k).filter(|s| s.tag == "stop") else { continue };
            let m = self.more(k, &Ctx { more: Default::default(), ..c.clone() });
            let col = match &m.stop {
                SvgPaint::Color(c) => *c,
                SvgPaint::Current => self.styles.get(k).map(|s| s.color).or(c.color).unwrap_or(Color::BLACK),
                _ => Color::BLACK.fade(0.0),
            };
            let col = col.fade(m.stop_opacity * o);
            let off = s.attr("offset").and_then(|v| length(v, 1.0, 1.0)).unwrap_or(0.0).clamp(0.0, 1.0);
            stops.push(GradientStop::new(off, SkColor::from_rgba8(col.r, col.g, col.b, col.a)));
        }
        let user = attr("gradientUnits") == Some("userSpaceOnUse");
        let of = if user { c.view } else { (1.0, 1.0) };
        let val = |k: &str, of: f32, d: f32| attr(k).and_then(|v| length(v, of, c.font.size)).unwrap_or(d * of);
        let mut t = Transform::identity();
        if !user {
            let b = path.bounds();
            t = Transform::from_scale(b.width().max(1e-3), b.height().max(1e-3)).post_translate(b.x(), b.y());
        }
        if let Some(g) = attr("gradientTransform").and_then(parse_transform) {
            t = t.pre_concat(g);
        }
        let spread = match attr("spreadMethod") {
            Some("reflect") => SpreadMode::Reflect,
            Some("repeat") => SpreadMode::Repeat,
            _ => SpreadMode::Pad,
        };
        if dom.tag(chain[0]).eq_ignore_ascii_case("radialGradient") {
            let (cx, cy, r) = (val("cx", of.0, 0.5), val("cy", of.1, 0.5), val("r", ((of.0 * of.0 + of.1 * of.1) / 2.0).sqrt(), 0.5));
            let (fx, fy) = (attr("fx").and_then(|v| length(v, of.0, 1.0)).unwrap_or(cx), attr("fy").and_then(|v| length(v, of.1, 1.0)).unwrap_or(cy));
            RadialGradient::new(Point::from_xy(fx, fy), Point::from_xy(cx, cy), r.max(1e-4), stops, spread, t)
        } else {
            LinearGradient::new(Point::from_xy(val("x1", of.0, 0.0), val("y1", of.1, 0.0)), Point::from_xy(val("x2", of.0, 1.0), val("y2", of.1, 0.0)), stops, spread, t)
        }
    }
}

/// Smallest box with both in it.
fn around(a: SkRect, b: SkRect) -> SkRect {
    SkRect::from_ltrb(a.left().min(b.left()), a.top().min(b.top()), a.right().max(b.right()), a.bottom().max(b.bottom())).unwrap_or(a)
}

struct Run {
    n: NodeId,
    c: Ctx,
    glyphs: Vec<(char, f32, f32)>,
    end: f32,
}

/// Progress through a `<text>`.
struct Typing {
    at: (f32, f32),
    /// First run and position of the piece that is anchored together.
    start: usize,
    from: f32,
    /// The last character was a space.
    space: bool,
    runs: Vec<Run>,
}

impl Typing {
    /// Moves the current piece to where its anchor wants it.
    fn anchor(&mut self) {
        let part = self.runs.get(self.start).map_or(0.0, |r| r.c.more.anchor);
        let end = self.runs[self.start..].last().map_or(self.from, |r| r.end);
        let by = (end - self.from) * part;
        self.runs[self.start..].iter_mut().flat_map(|r| &mut r.glyphs).for_each(|g| g.1 -= by);
        self.start = self.runs.len();
        self.from = self.at.0;
    }
}

/// Numbers in the compact notation of paths.
fn numbers(s: &str) -> Vec<f32> {
    let (b, mut i, mut out) = (s.as_bytes(), 0, vec![]);
    while let Some(v) = num(b, &mut i) {
        out.push(v);
    }
    out
}

fn parse_transform(s: &str) -> Option<Transform> {
    let mut t = Transform::identity();
    let mut rest = s;
    while let Some(i) = rest.find('(') {
        let name = rest[..i].trim_matches([' ', ',', '\n', '\t']);
        let end = rest.find(')')?;
        let v = numbers(rest.get(i + 1..end)?);
        let g = |k: usize, d: f32| v.get(k).copied().unwrap_or(d);
        let m = match name {
            "translate" => Transform::from_translate(g(0, 0.0), g(1, 0.0)),
            "scale" => Transform::from_scale(g(0, 1.0), g(1, g(0, 1.0))),
            "rotate" => Transform::from_rotate_at(g(0, 0.0), g(1, 0.0), g(2, 0.0)),
            "skewX" => Transform::from_skew(g(0, 0.0).to_radians().tan(), 0.0),
            "skewY" => Transform::from_skew(0.0, g(0, 0.0).to_radians().tan()),
            "matrix" if v.len() == 6 => Transform::from_row(v[0], v[1], v[2], v[3], v[4], v[5]),
            _ => Transform::identity(),
        };
        t = t.pre_concat(m);
        rest = &rest[end + 1..];
    }
    Some(t)
}

fn num(b: &[u8], i: &mut usize) -> Option<f32> {
    while *i < b.len() && (b[*i].is_ascii_whitespace() || b[*i] == b',') {
        *i += 1;
    }
    let st = *i;
    if *i < b.len() && matches!(b[*i], b'+' | b'-') {
        *i += 1;
    }
    let mut dot = false;
    while *i < b.len() {
        match b[*i] {
            b'0'..=b'9' => *i += 1,
            b'.' if !dot => {
                dot = true;
                *i += 1;
            }
            b'e' | b'E' if *i > st => {
                *i += 1;
                if *i < b.len() && matches!(b[*i], b'+' | b'-') {
                    *i += 1;
                }
                dot = true;
            }
            _ => break,
        }
    }
    std::str::from_utf8(&b[st..*i]).ok()?.parse().ok()
}

/// Full SVG path grammar, including smooth curves and elliptical arcs.
pub fn parse_path(d: &str) -> Option<Path> {
    let b = d.as_bytes();
    let mut i = 0;
    let mut pb = PathBuilder::new();
    let (mut x, mut y, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let mut prev = b' ';
    let mut cmd = b' ';
    let mut open = false;

    fn flag(b: &[u8], i: &mut usize) -> Option<bool> {
        while *i < b.len() && (b[*i].is_ascii_whitespace() || b[*i] == b',') {
            *i += 1;
        }
        let v = *b.get(*i)?;
        *i += 1;
        Some(v == b'1')
    }

    loop {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b',') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        if b[i].is_ascii_alphabetic() {
            cmd = b[i];
            i += 1;
        } else if matches!(cmd, b'Z' | b'z' | b' ') {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        let up = cmd.to_ascii_uppercase();
        if up != b'M' && up != b'Z' && !open {
            pb.move_to(x, y);
            open = true;
        }
        macro_rules! n {
            () => {
                match num(b, &mut i) {
                    Some(v) => v,
                    None => break,
                }
            };
        }
        match up {
            b'M' => {
                x = n!() + ox;
                y = n!() + oy;
                pb.move_to(x, y);
                (sx, sy) = (x, y);
                open = true;
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                x = n!() + ox;
                y = n!() + oy;
                pb.line_to(x, y);
            }
            b'H' => {
                x = n!() + ox;
                pb.line_to(x, y);
            }
            b'V' => {
                y = n!() + oy;
                pb.line_to(x, y);
            }
            b'C' | b'S' => {
                let (x1, y1) = if up == b'C' {
                    (n!() + ox, n!() + oy)
                } else if matches!(prev, b'C' | b'S') {
                    (2.0 * x - cx, 2.0 * y - cy)
                } else {
                    (x, y)
                };
                let (x2, y2) = (n!() + ox, n!() + oy);
                let (ex, ey) = (n!() + ox, n!() + oy);
                pb.cubic_to(x1, y1, x2, y2, ex, ey);
                (cx, cy, x, y) = (x2, y2, ex, ey);
            }
            b'Q' | b'T' => {
                let (x1, y1) = if up == b'Q' {
                    (n!() + ox, n!() + oy)
                } else if matches!(prev, b'Q' | b'T') {
                    (2.0 * x - cx, 2.0 * y - cy)
                } else {
                    (x, y)
                };
                let (ex, ey) = (n!() + ox, n!() + oy);
                pb.quad_to(x1, y1, ex, ey);
                (cx, cy, x, y) = (x1, y1, ex, ey);
            }
            b'A' => {
                let (rx, ry, rot) = (n!(), n!(), n!());
                let (Some(large), Some(sweep)) = (flag(b, &mut i), flag(b, &mut i)) else { break };
                let (ex, ey) = (n!() + ox, n!() + oy);
                arc(&mut pb, x, y, rx, ry, rot, large, sweep, ex, ey);
                (x, y) = (ex, ey);
            }
            b'Z' => {
                pb.close();
                (x, y) = (sx, sy);
                open = false;
            }
            _ => break,
        }
        prev = up;
    }
    pb.finish()
}

#[allow(clippy::too_many_arguments)]
fn arc(pb: &mut PathBuilder, x0: f32, y0: f32, rx: f32, ry: f32, rot: f32, large: bool, sweep: bool, x1: f32, y1: f32) {
    let (mut rx, mut ry) = (rx.abs() as f64, ry.abs() as f64);
    if rx < 1e-6 || ry < 1e-6 || (x0 == x1 && y0 == y1) {
        pb.line_to(x1, y1);
        return;
    }
    let (x0, y0, x1, y1) = (x0 as f64, y0 as f64, x1 as f64, y1 as f64);
    let (s, c) = (rot as f64).to_radians().sin_cos();
    let (dx, dy) = ((x0 - x1) / 2.0, (y0 - y1) / 2.0);
    let (px, py) = (c * dx + s * dy, -s * dx + c * dy);
    let l = (px / rx).powi(2) + (py / ry).powi(2);
    if l > 1.0 {
        rx *= l.sqrt();
        ry *= l.sqrt();
    }
    let num = (rx * ry).powi(2) - (rx * py).powi(2) - (ry * px).powi(2);
    let den = (rx * py).powi(2) + (ry * px).powi(2);
    let k = (num / den).max(0.0).sqrt() * if large == sweep { -1.0 } else { 1.0 };
    let (cxp, cyp) = (k * rx * py / ry, -k * ry * px / rx);
    let (cx, cy) = (c * cxp - s * cyp + (x0 + x1) / 2.0, s * cxp + c * cyp + (y0 + y1) / 2.0);
    let t0 = ((py - cyp) / ry).atan2((px - cxp) / rx);
    let t1 = ((-py - cyp) / ry).atan2((-px - cxp) / rx);
    let mut d = t1 - t0;
    use std::f64::consts::PI;
    if sweep && d < 0.0 {
        d += 2.0 * PI;
    } else if !sweep && d > 0.0 {
        d -= 2.0 * PI;
    }
    let n = (d.abs() / (PI / 2.0)).ceil().max(1.0) as usize;
    let st = d / n as f64;
    let a = 4.0 / 3.0 * (st / 4.0).tan();
    let pt = |t: f64| (cx + rx * t.cos() * c - ry * t.sin() * s, cy + rx * t.cos() * s + ry * t.sin() * c);
    let dv = |t: f64| (-rx * t.sin() * c - ry * t.cos() * s, -rx * t.sin() * s + ry * t.cos() * c);
    for i in 0..n {
        let (a0, a1) = (t0 + st * i as f64, t0 + st * (i + 1) as f64);
        let (p0, p1, d0, d1) = (pt(a0), pt(a1), dv(a0), dv(a1));
        pb.cubic_to(
            (p0.0 + a * d0.0) as f32,
            (p0.1 + a * d0.1) as f32,
            (p1.0 - a * d1.0) as f32,
            (p1.1 - a * d1.1) as f32,
            p1.0 as f32,
            p1.1 as f32,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_with_arcs_and_compact_numbers() {
        let p = parse_path("M10 10a5 5 0 1010 0 5 5 0 00-10 0zm.5-.5l1e1.5h-3V4S1 2 3 4t1 1").unwrap();
        let b = p.bounds();
        assert!(b.left() <= 10.0 && b.bottom() > 14.5, "{b:?}");
    }

    #[test]
    fn masks_clips_text_and_nested_styles() {
        let at = |body: &str, x: u32, y: u32| {
            let (_, _, pm) = rasterize_document(&format!("<svg viewBox='0 0 100 100'>{body}</svg>"), 1.0).unwrap();
            let p = pm.pixel(x, y).unwrap().demultiply();
            (p.red(), p.green(), p.blue(), p.alpha())
        };
        let full = "<rect width='100%' height='100%' fill='#f00'";
        let red = (255, 0, 0, 255);
        let cut = format!("<defs><clipPath id='c'><circle cx='50%' cy='50' r='20'/></clipPath></defs>{full} clip-path='url(#c)'/>");
        assert_eq!((at(&cut, 50, 50), at(&cut, 10, 50).3), (red, 0));
        let hole = format!("<mask id='m'>{full} style='fill:#fff'/><rect x='40' y='40' width='20' height='20' fill='#000'/></mask>{full} mask='url(#m)'/>");
        assert_eq!((at(&hole, 50, 50).3, at(&hole, 10, 50)), (0, red));
        let word = |more: &str| format!("<text x='50%' y='50' font-size='40' fill='#f00' dominant-baseline='central' {more}>\n  <tspan>HHH</tspan>\n</text>");
        // A stem of the last letter, only there when the text starts in the middle.
        assert!((85..99).any(|x| at(&word(""), x, 45).3 > 200) && !(95..99).any(|x| at(&word("text-anchor='middle'"), x, 45).3 > 200));
        assert!((8..40).any(|x| at(&word("text-anchor='middle'"), x, 45).3 > 200) && !(0..48).any(|x| at(&word(""), x, 45).3 > 0));
        let sheet = "<style>.r{fill:#f00;transform:translate(50px,0)}</style><symbol id='s' viewBox='0 0 10 10'><path class='r' d='M0 0h10v10H0z'/></symbol><g fill='#00f'><use href='#s' width='50' height='50'/></g>";
        assert_eq!((at(sheet, 75, 25).3, at("<g opacity='.5'><rect width='60' height='9' fill='#f00'/><rect width='60' height='9' fill='#f00'/></g>", 5, 5).3), (0, 128));
        let lit = "<linearGradient id='a'><stop stop-color='#f00'/><stop offset='1' style='stop-color:#f00'/></linearGradient><linearGradient id='b' href='#a' x1='0' x2='0' y2='1'/><path fill='url(#b)' d='M0 0H50V50z'/>";
        assert_eq!(at(lit, 40, 20), red);
    }

    #[test]
    fn groups_are_cut_and_never_get_lost() {
        let red = Some((255, 0, 0));
        let at = |svg: &str, x: u32, y: u32| {
            let (_, _, pm) = rasterize_document(&format!("<svg xmlns='http://www.w3.org/2000/svg' width='400' height='200'>{svg}</svg>"), 1.0).unwrap();
            pm.pixel(x, y).filter(|p| p.alpha() > 200).map(|p| (p.red(), p.green(), p.blue()))
        };
        // The shapes of a clip path have fonts and transforms of their own.
        let em = "<clipPath id='k'><rect style='font-size:30px' transform='translate(10)' width='8em' height='2em'/></clipPath><rect font-size='10' width='400' height='200' fill='red' clip-path='url(#k)'/>";
        assert_eq!([at(em, 5, 5), at(em, 240, 55), at(em, 255, 55), at(em, 240, 65)], [None, red, None, None]);
        let inner = "<clipPath id='a'><path d='M100 50h100v100h-100z'/></clipPath><clipPath id='b'><rect width='.5' height='1'/></clipPath><g clip-path='url(#a)'><g clip-path='url(#a)' opacity='.99'><rect width='400' height='200' fill='red'/><rect width='1' height='1'/></g></g>";
        assert_eq!([at(inner, 150, 100), at(inner, 95, 100), at(inner, 150, 155)].map(|p| p.is_some()), [true, false, false]);
        // More of them than there is time for: what follows is drawn all the same.
        let many = format!("{}<rect x='390' width='10' height='10' fill='red'/>", "<g opacity='.5'><path d='M0 0h9v9z'/><path d='M0 0h9v9z'/></g>".repeat(300));
        let mut dom = crate::html::parse_html(&format!("<svg width='400' height='200'>{many}</svg>"));
        let root = dom.find_tag(DOCUMENT, "svg").unwrap();
        dom.set_attr(root, "viewBox", "0 0 400 200");
        let mut pm = Pixmap::new(400, 200).unwrap();
        let (styles, fonts) = (Styles::default(), FontSet::load_system());
        let base = Ctx { t: Transform::identity(), view: (400.0, 200.0), opacity: 1.0, fill: None, stroke: None, color: None, more: Default::default(), font: Style::initial().font, clip: false };
        let mut r = Renderer { pm: pm.as_mut(), dom: &dom, styles: &styles, fonts: &fonts, depth: 0, left: 5000, pictures: 80_000 * 10, measured: Default::default(), px: 1.0 };
        r.children(root, &base);
        assert!(r.pictures == 0 && pm.pixel(395, 5).unwrap().red() == 255);
        // Measuring counts as work.
        let far = format!("<svg><clipPath id='c'>{}</clipPath>{}</svg>", "<path d='M5000 0h5v5z'/>".repeat(100), "<rect width='5' height='5' clip-path='url(#c)'/>".repeat(100));
        let dom = crate::html::parse_html(&far);
        let mut r = Renderer { pm: pm.as_mut(), dom: &dom, styles: &styles, fonts: &fonts, depth: 0, left: 5000, pictures: 80_000 * 10, measured: Default::default(), px: 1.0 };
        r.children(dom.find_tag(DOCUMENT, "svg").unwrap(), &base);
        assert_eq!(r.left, 0);
    }

    #[test]
    fn standalone_document_rasterizes() {
        let (w, h, pm) = rasterize_document("<?xml version='1.0'?><svg viewBox='0 0 20 10'><style>.a{fill:#f00}</style><rect class='a' width='20' height='10'/></svg>", 1.0).unwrap();
        assert_eq!((w, h), (20.0, 10.0));
        let px = pm.pixel(pm.width() / 2, pm.height() / 2).unwrap();
        assert_eq!((px.red(), px.green(), px.alpha()), (255, 0, 255));
    }
}

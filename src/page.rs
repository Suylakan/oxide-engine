//! A loaded document: DOM, style sheets, images, layout and default actions.
//! Network results arrive through a channel and are applied by `pump`.

pub mod print;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;

use crate::css::{MediaEnv, Stylesheet, media_matches, parse_stylesheet, split_top};
use crate::dom::{DOCUMENT, Dom, NodeId, NodeKind};
use crate::css::FontRule;
use crate::fonts::FontSet;
use crate::html::parse_html;
use crate::limits::Parcel;
use crate::layout::{Kind, LBox, LayoutTree, Rect, build_layout};
use crate::motion::Motions;
use crate::net::{self, Request, Response, resolve_url};
use crate::socket::Live;
use crate::paint::{Hold, Img, ScaleCache, View, hit_test, paint_page, pixmap_from_rgba};
use tiny_skia::Transform;

use crate::style::{Display, Len, Overflow, Position, StyleSet, Styles, compute_styles, parse_len, restyle};

pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub enum Msg {
    Font { url: String, font: Option<Arc<crate::ttf::Font>> },
    Css { url: String, sheet: Option<Arc<Stylesheet>> },
    /// A `<link rel=preload>` is in the cache now, or cannot be had.
    Ahead { node: NodeId, ok: bool },
    /// `moved`: the server passed the request on to another origin.
    Img { url: String, img: Option<Arc<Img>>, moved: bool },
    /// Completed script or `fetch`/XHR request.
    Net { id: u32, resp: Response },
    /// News from a socket or an event stream.
    Live { id: u32, ev: Live },
}
impl Msg {
    /// Bytes that come with it, as far as they matter.
    fn weight(&self) -> usize {
        match self {
            Msg::Font { font, .. } => font.as_ref().map_or(0, |f| f.size()),
            Msg::Img { img, .. } => img.as_ref().and_then(|i| i.pixels.as_ref()).map_or(0, |p| p.data().len()),
            Msg::Net { resp, .. } => resp.body.capacity(),
            Msg::Live { ev, .. } => ev.weight(),
            Msg::Css { .. } | Msg::Ahead { .. } => 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Nav {
    pub req: Request,
    pub new_tab: bool,
    /// The new tab stays in the background.
    pub behind: bool,
    pub replace: bool,
    /// Name of the frame it is meant for.
    pub target: Option<String>,
}

enum ImgState {
    Loading,
    Failed,
    Ready(Arc<Img>),
}

struct InlineSheet {
    text: String,
    sheet: Arc<Stylesheet>,
}

pub struct Geo {
    /// Border box in document coordinates (scroll offsets of containers applied).
    pub rect: Rect,
    pub fixed: bool,
    /// Where the box was laid out, without transforms and scrolling.
    pub flat: Rect,
    /// First layout box of the element.
    pub lbox: Rc<LBox>,
    /// Each piece on its own, if lines or columns cut the box.
    pub pieces: Vec<Rect>,
}

/// The boxes of a layout, for one position of everything that scrolls.
struct Boxes {
    tree: Rc<LayoutTree>,
    version: u64,
    scroll: (f32, f32),
    /// What sticks to the window, to be placed again when that scrolls.
    sticky: Vec<Place>,
    all: Rc<HashMap<NodeId, Geo>>,
}
/// Where the contents of the box `b` are.
#[derive(Clone)]
struct Place {
    b: Rc<LBox>,
    /// The child this is about.
    i: usize,
    at: (f32, f32),
    flat: (f32, f32),
    hold: Hold,
    /// Turns the coordinates of `at` into those of the document.
    m: Transform,
    fixed: bool,
}

/// What a rectangle takes up once `m` is applied.
pub fn mapped(m: &Transform, r: Rect) -> Rect {
    if m.is_translate() || m.is_identity() {
        return Rect { x: r.x + m.tx, y: r.y + m.ty, ..r };
    }
    let (w, h) = (r.width, r.height);
    let mut p = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)].map(|p| tiny_skia::Point::from_xy(r.x + p.0, r.y + p.1));
    m.map_points(&mut p);
    let end = |f: fn(&tiny_skia::Point) -> f32| p.iter().map(f).fold((f32::MAX, f32::MIN), |a, v| (a.0.min(v), a.1.max(v)));
    let ((x0, x1), (y0, y1)) = (end(|p| p.x), end(|p| p.y));
    Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }
}

// Fragmented inlines report their union.
pub fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect { x, y, width: (a.x + a.width).max(b.x + b.width) - x, height: (a.y + a.height).max(b.y + b.height) - y }
}
/// The child of `p`. What sticks to the window is noted in `sticky`, but nothing inside of that.
fn place_child(dom: &Dom, p: &Place, mut sticky: Option<&mut Vec<Place>>, out: &mut HashMap<NodeId, Geo>) {
    let c = &p.b.children[p.i];
    if c.b.style.position == Position::Sticky && p.hold.page {
        if let Some(v) = sticky.take() {
            v.push(p.clone());
        }
    }
    let at = p.hold.stuck(&p.b, p.at, c);
    let mut q = Place { b: c.b.clone(), i: 0, at, flat: (p.flat.0 + c.x, p.flat.1 + c.y), ..*p };
    // Others are only fixed to something that is transformed.
    if c.b.style.position == Position::Fixed && p.b.node.is_none() {
        (q.fixed, q.hold) = (true, q.hold.fixed());
    }
    place_box(dom, q, sticky, out);
}
/// The box of `p` and everything in it.
fn place_box(dom: &Dom, mut p: Place, mut sticky: Option<&mut Vec<Place>>, out: &mut HashMap<NodeId, Geo>) {
    let (b, (x, y), flat, m) = (p.b.clone(), p.at, p.flat, &mut p.m);
    p.hold = p.hold.inside(&b, x, y);
    if let Some(n) = b.node {
        if b.style.moved() && b.kind != Kind::Inline {
            *m = m.pre_translate(x, y).pre_concat(crate::paint::transform_matrix(&b.style, b.w, b.h)).pre_translate(-x, -y);
        }
        let r = mapped(m, Rect { x, y, width: b.w, height: b.h });
        let at = Rect { x: flat.0, y: flat.1, width: b.w, height: b.h };
        out.entry(n)
            .and_modify(|g| {
                if g.pieces.is_empty() {
                    g.pieces.push(g.rect);
                }
                g.pieces.push(r);
                (g.rect, g.flat) = (union(g.rect, r), union(g.flat, at));
            })
            .or_insert(Geo { rect: r, fixed: p.fixed, flat: at, lbox: b.clone(), pieces: Vec::new() });
        if b.style.scroller() {
            if let Some(e) = dom.el(n) {
                p.at.0 -= e.scroll_left;
                p.at.1 -= e.scroll_top;
            }
        }
    }
    for i in 0..b.children.len() {
        p.i = i;
        place_child(dom, &p, sticky.as_deref_mut(), out);
    }
}

pub struct Doc {
    pub url: String,
    pub base: String,
    pub dom: Dom,
    pub fonts: Rc<FontSet>,
    pub viewport: (f32, f32),
    pub scale: f32,
    pub scroll: (f32, f32),
    pub started: Instant,
    pub motion: Motions,
    pub nav: Option<Nav>,
    /// Links to files that were followed.
    pub saves: Vec<Request>,
    /// Caret and other end of the selection (chars) in the focused field.
    pub caret: usize,
    pub anchor: usize,
    /// Both of the fields that do not have the focus, as they were left: anchor and caret.
    pub carets: HashMap<NodeId, (usize, usize)>,
    pub text: crate::text::TextState,
    pub canvases: HashMap<NodeId, Pixmap>,
    /// The select whose options the window shows; only it takes a choice from there.
    pub listed: Option<NodeId>,
    pub adopted: HashMap<NodeId, Vec<Arc<Stylesheet>>>,
    /// Custom properties registered by scripts.
    pub registered: Option<Arc<Stylesheet>>,
    /// Text of `<style>` elements whose rules were changed through CSSOM.
    pub extra_css: HashMap<NodeId, String>,
    /// Images that finished loading since the last drain: (url, success).
    pub loaded_images: Vec<(String, bool)>,
    /// `<link>` elements that finished loading since the last drain.
    pub loaded_links: Vec<(NodeId, bool)>,
    /// What each `<link>` loads, and those whose style sheet is not there yet.
    links: HashMap<NodeId, String>,
    link_waits: Vec<(NodeId, String)>,
    css_failed: HashSet<String>,
    /// Font files that finished loading since the last drain.
    pub loaded_fonts: usize,
    /// Fonts added by scripts.
    pub extra_fonts: Vec<FontRule>,
    pub net_done: Vec<(u32, Response)>,
    pub live_done: Vec<(u32, Live)>,
    /// What connections and workers have sent and nobody has looked at, and what its workers have to do.
    mail: Arc<crate::limits::Transit>,
    pub posts: Arc<crate::limits::Transit>,
    pub styles: Rc<Styles>,
    pub tree: Option<Rc<LayoutTree>>,
    pub style_ms: f32,
    pub layout_ms: f32,
    set: Option<Rc<StyleSet>>,
    css: HashMap<String, Option<Arc<Stylesheet>>>,
    css_pending: usize,
    inline_css: HashMap<NodeId, InlineSheet>,
    sheet_key: Vec<(NodeId, usize, String)>,
    /// The sheets that `set` was made of.
    sheets: Vec<(NodeId, Arc<Stylesheet>, String)>,
    /// Scripts are told that this is for paper.
    pub printing: bool,
    images: RefCell<HashMap<String, ImgState>>,
    /// Pixels of all of them.
    kept: Arc<AtomicUsize>,
    moved: HashSet<String>,
    wanted: RefCell<Vec<String>>,
    resolved: RefCell<HashMap<String, String>>,
    cache: RefCell<ScaleCache>,
    geo: RefCell<Option<Boxes>>,
    styled: Option<(u64, (f32, f32))>,
    layout_dirty: bool,
    /// Styles changed since the layout, and those it was made with.
    restyled: bool,
    laid: Option<Rc<Styles>>,
    laid_top: Vec<(NodeId, bool)>,
    /// Bumped when an element's scroll offset changes.
    pub scroll_version: u64,
    tx: Sender<Parcel<Msg>>,
    rx: Receiver<Parcel<Msg>>,
    wake: Wake,
    /// What `<meta name=color-scheme>` says, as a style sheet.
    scheme: Option<(String, Arc<Stylesheet>)>,
    /// Shows through where nothing is painted, as documents in frames do.
    pub clear: bool,
    /// Name of its own for a document that is kept apart from its origin.
    pub sealed: Option<String>,
    /// Shown in a frame by another site.
    pub guest: bool,
    in_flight: usize,
}

/// Effective image URL of `<img>`/`<input type=image>`, honoring `srcset`, `sizes` and `<picture>`.
pub fn image_src(dom: &Dom, n: NodeId, vw: f32) -> Option<String> {
    let e = dom.el(n)?;
    let env = MediaEnv { width: vw, height: 800.0, scale: 1.0, dark: crate::theme::dark(), quirks: false, print: false };
    let pick = |set: &str, sizes: Option<&str>| -> Option<String> {
        let mut want = vw;
        if let Some(sz) = sizes {
            for part in split_top(sz, b',') {
                let p = part.trim();
                let cut = p.rfind(')').map(|i| if p.ends_with(')') { None } else { Some(i + 1) }).unwrap_or(None);
                let (cond, len) = match cut {
                    Some(i) => (&p[..i], p[i..].trim()),
                    None => ("", p),
                };
                if cond.is_empty() || media_matches(cond, &env) {
                    let c = crate::css::LenCtx { font: 16.0, root_font: 16.0, vw, vh: 800.0 };
                    if let Some(l) = parse_len(len, &c) {
                        want = l.or0(vw);
                    }
                    break;
                }
            }
        }
        let mut best: Option<(f32, &str)> = None;
        let mut rest = set.trim();
        while !rest.is_empty() {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let (mut u, mut r) = rest.split_at(end);
            let mut desc = "";
            if let Some(x) = u.strip_suffix(',') {
                u = x;
            } else {
                let i = r.find(',').unwrap_or(r.len());
                desc = r[..i].trim();
                r = r.get(i + 1..).unwrap_or("");
            }
            rest = r.trim_start();
            let d = match desc.as_bytes().last() {
                Some(b'w') => crate::css::num(&desc[..desc.len() - 1]).unwrap_or(0.0) / want.max(1.0),
                Some(b'x') => crate::css::num(&desc[..desc.len() - 1]).unwrap_or(1.0),
                _ => 1.0,
            };
            // Smallest candidate that is at least 1x, otherwise the densest.
            let better = match best {
                None => true,
                Some((b, _)) => if b >= 0.99 { d >= 0.99 && d < b } else { d > b },
            };
            if better && !u.is_empty() {
                best = Some((d, u));
            }
        }
        best.map(|b| b.1.to_string())
    };
    if let Some(p) = dom.parent(n).filter(|&p| dom.tag(p) == "picture") {
        for &c in dom.children(p) {
            let Some(s) = dom.el(c).filter(|s| s.tag == "source") else { continue };
            let ty = s.attr("type").unwrap_or("");
            if ty.contains("avif") || ty.contains("jxl") || !media_matches(s.attr("media").unwrap_or(""), &env) {
                continue;
            }
            if let Some(u) = s.attr("srcset").and_then(|v| pick(v, s.attr("sizes"))) {
                return Some(u);
            }
        }
    }
    e.attr("srcset").filter(|s| !s.trim().is_empty()).and_then(|s| pick(s, e.attr("sizes"))).or_else(|| e.attr("src").map(|s| s.trim().to_string())).filter(|s| !s.is_empty())
}

/// Pixels of pictures larger than this are not decoded.
const LARGEST: usize = 125_000_000;

/// Holds back threads while others decode pictures that are together as large as allowed.
struct Decoding(usize);
impl Decoding {
    fn gate() -> &'static (Mutex<usize>, Condvar) {
        static BUSY: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
        &BUSY
    }
    fn start(pixels: usize) -> Decoding {
        let (m, cv) = Self::gate();
        let mut n = m.lock().unwrap();
        while *n > 0 && *n + pixels > LARGEST {
            n = cv.wait(n).unwrap();
        }
        *n += pixels;
        Decoding(pixels)
    }
}
impl Drop for Decoding {
    fn drop(&mut self) {
        let (m, cv) = Self::gate();
        *m.lock().unwrap() -= self.0;
        cv.notify_all();
    }
}

/// Decodes a raster file. The size is known before any pixel is, so that a small file cannot
/// ask for all the memory there is.
fn decode_raster(b: &[u8]) -> Option<(u32, u32, Vec<u8>, Decoding)> {
    let open = || image::ImageReader::new(std::io::Cursor::new(b)).with_guessed_format().ok();
    let (w, h) = open()?.into_dimensions().ok()?;
    let pixels = w as usize * h as usize;
    if pixels == 0 || pixels > LARGEST || pixels > LARGEST / 8 && !crate::limits::available(pixels * 12) {
        return None;
    }
    let turn = Decoding::start(pixels);
    let mut r = open()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(LARGEST as u64 * 8 + (64 << 20));
    r.limits(limits);
    let i = r.decode().ok()?.into_rgba8();
    Some((i.width(), i.height(), i.into_raw(), turn))
}

/// `kept`: pixels of the pictures the page has already; the more, the smaller further ones get.
pub fn decode_image(b: &[u8], mime: &str, kept: &AtomicUsize) -> Option<Img> {
    let head = String::from_utf8_lossy(&b[..b.len().min(600)]);
    if mime.contains("svg") || head.contains("<svg") {
        let src = String::from_utf8_lossy(b).into_owned();
        let (w, h, _) = crate::svg::rasterize_document(&src, 0.05)?;
        return Some(Img { w, h, pixels: None, svg: Some(src) });
    }
    let (mut w, mut h, rgba, _turn) = if b.starts_with(&[0, 0, 1, 0]) { decode_icon(b)? } else { decode_raster(b)? };
    let (nw, nh) = (w as f32, h as f32);
    let mut pm = pixmap_from_rgba(w, h, rgba)?;
    // Keep memory bounded for very large photos, and for very many: at 4 bytes a pixel,
    // `share` is a quarter of what the tab may use.
    let (share, n) = (crate::limits::memory() as usize / 16, kept.load(Ordering::Relaxed));
    let most = match n {
        _ if n < share / 2 => 4_000_000,
        _ if n < share => 1_000_000,
        _ if n < share * 2 => 250_000,
        _ => 40_000,
    };
    while w * h > most {
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
        pm = crate::paint::resample(&pm, w, h)?;
    }
    kept.fetch_add((w * h) as usize, Ordering::Relaxed);
    Some(Img { w: nw, h: nh, pixels: Some(pm), svg: None })
}

/// Windows icons: picks the picture closest to what a tab shows and returns size and RGBA.
fn decode_icon(b: &[u8]) -> Option<(u32, u32, Vec<u8>, Decoding)> {
    let u16 = |i: usize| b.get(i..i + 2).map(|v| u16::from_le_bytes([v[0], v[1]]) as usize);
    let u32 = |i: usize| Some(u16(i)? | u16(i + 2)? << 16);
    let side = |i: usize| b.get(i).map_or(0, |v| if *v == 0 { 256 } else { *v as i32 });
    let best = (0..u16(4)?).map(|i| 6 + i * 16).max_by_key(|&e| (-(side(e) - 32).abs(), u16(e + 6)))?;
    let at = u32(best + 12)?;
    let d = b.get(at..)?;
    if d.starts_with(b"\x89PNG") {
        return decode_raster(d);
    }
    // A bitmap without its file header; the height covers colors and mask.
    let (w, h, bits) = (u32(at + 4)?, u32(at + 8)? / 2, u16(at + 14)?);
    if w == 0 || h == 0 || w > 1024 || h > 1024 || !matches!(bits, 1 | 4 | 8 | 24 | 32) {
        return None;
    }
    let palette = at + u32(at)?;
    let colors = if bits > 8 { 0 } else { u32(at + 32).filter(|n| *n > 0).unwrap_or(1 << bits).min(256) };
    let pixels = palette + colors * 4;
    let stride = |bits: usize| (w * bits).div_ceil(32) * 4;
    let mask = pixels + stride(bits) * h;
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let (row, m) = (pixels + (h - 1 - y) * stride(bits), mask + (h - 1 - y) * stride(1));
        for x in 0..w {
            let c = match bits {
                32 => row + x * 4,
                24 => row + x * 3,
                _ => palette + ((*b.get(row + x * bits / 8)? as usize >> (8 - bits - x * bits % 8)) & ((1 << bits) - 1)) * 4,
            };
            let hidden = b.get(m + x / 8).is_some_and(|v| v >> (7 - x % 8) & 1 == 1);
            let p = b.get(c..c + 3)?;
            out[(y * w + x) * 4..][..4].copy_from_slice(&[p[2], p[1], p[0], if bits == 32 { *b.get(c + 3)? } else if hidden { 0 } else { 255 }]);
        }
    }
    // Old 32-bit icons leave the alpha channel empty and use the mask.
    if bits == 32 && out.chunks_exact(4).all(|p| p[3] == 0) {
        for (i, p) in out.chunks_exact_mut(4).enumerate() {
            let (x, y) = (i % w, h - 1 - i / w);
            p[3] = if b.get(mask + y * stride(1) + x / 8).is_some_and(|v| v >> (7 - x % 8) & 1 == 1) { 0 } else { 255 };
        }
    }
    Some((w as u32, h as u32, out, Decoding(0)))
}

/// Makes `url(...)` references in a style sheet absolute.
fn rebase_css(text: &str, base: &str) -> String {
    let mut out = String::with_capacity(text.len() + 256);
    let mut rest = text;
    while let Some(i) = rest.find("url(") {
        out.push_str(&rest[..i + 4]);
        rest = &rest[i + 4..];
        // A quoted address may contain brackets; a data URL may contain `url(` again.
        let gap = rest.len() - rest.trim_start().len();
        let quote = rest[gap..].chars().next().filter(|c| matches!(c, '"' | '\''));
        let start = gap + quote.is_some() as usize;
        let b = rest.as_bytes();
        let mut end = start;
        while end < b.len() && b[end] != quote.map_or(b')', |q| q as u8) && !(quote.is_some() && b[end] == b'\n') {
            end += 1 + (b[end] == b'\\') as usize;
        }
        let after = if quote.is_some() && b.get(end) != Some(&b'\n') { end + 1 } else { end };
        if after > b.len() || !rest.is_char_boundary(end) || !rest.is_char_boundary(after) {
            break;
        }
        let raw = rest[start..end].trim();
        if raw.is_empty() || raw.starts_with("data:") || raw.starts_with('#') || raw.contains("var(") {
            out.push_str(&rest[..after]);
        } else {
            out.push('"');
            out.push_str(&resolve_url(base, &raw.replace('\\', "")).replace('"', "%22"));
            out.push('"');
        }
        rest = &rest[after..];
    }
    out.push_str(rest);
    out
}

/// Fetches a sheet and everything it imports, flattened in cascade order.
fn load_sheet(url: &str, depth: u32, from: &Option<String>) -> Option<Stylesheet> {
    let r = net::fetch_cached(url, "text/css,*/*;q=0.1", from.clone());
    if !r.ok() || r.header("content-type").is_some_and(|c| c.contains("text/html")) {
        return None;
    }
    let sheet = parse_stylesheet(&rebase_css(&r.text(), &r.url));
    Some(with_imports(sheet, &r.url, depth, from))
}

fn with_imports(mut sheet: Stylesheet, base: &str, depth: u32, from: &Option<String>) -> Stylesheet {
    if sheet.imports.is_empty() || depth > 4 {
        return sheet;
    }
    let mut rules = Vec::new();
    for i in std::mem::take(&mut sheet.imports) {
        // "url media"
        let (u, media) = i.split_once(' ').unwrap_or((&i, ""));
        let u = resolve_url(base, u);
        if net::is_local(&u) && !net::is_local(base) {
            continue;
        }
        if let Some(mut s) = load_sheet(&u, depth + 1, from) {
            if !media.trim().is_empty() {
                let m: Arc<str> = media.trim().into();
                s.rules.iter_mut().for_each(|r| r.media.push(m.clone()));
            }
            rules.extend(s.rules);
            sheet.keyframes.extend(s.keyframes);
            sheet.fonts.extend(s.fonts);
            sheet.props.extend(s.props);
        }
    }
    rules.append(&mut sheet.rules);
    sheet.rules = rules;
    sheet
}

/// Where something should be once it is scrolled to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Show {
    Start,
    Center,
    End,
    Nearest,
    /// For what gets the focus: as near as possible when a part is seen, else to the middle.
    /// With a size that is enough of a part to leave it.
    Focus(f32),
}
impl Show {
    pub fn of(s: &str) -> Show {
        match s {
            "center" => Show::Center,
            "end" => Show::End,
            "nearest" => Show::Nearest,
            _ => Show::Start,
        }
    }
    /// How far to scroll for `[at, at + h)` in a port of height `port`.
    fn way(self, at: f32, h: f32, port: f32) -> f32 {
        match self {
            Show::Start => at,
            Show::End => at + h - port,
            Show::Center => at + h / 2.0 - port / 2.0,
            // Already in view, or filling it.
            Show::Nearest if (at >= 0.0) == (at + h <= port) => 0.0,
            Show::Nearest if (at >= 0.0) == (h < port) => at + h - port,
            Show::Nearest => at,
            Show::Focus(enough) => {
                let seen = (at + h).min(port) - at.max(0.0);
                match () {
                    _ if seen >= h - 0.01 || seen >= enough => 0.0,
                    _ if seen > 0.0 => Show::Nearest.way(at, h, port),
                    _ => Show::Center.way(at, h, port),
                }
            }
        }
    }
}

impl Doc {
    pub fn new(url: &str, html: &str, viewport: (f32, f32), scale: f32, wake: Wake) -> Doc {
        let mut dom = parse_html(html);
        if url == "about:srcdoc" {
            // These never follow the rules for old pages.
            dom.quirks = false;
            dom.loose_lines = false;
        }
        let base = dom.find_tag(DOCUMENT, "base").and_then(|b| dom.attr(b, "href")).map(|h| resolve_url(url, h)).unwrap_or_else(|| url.to_string());
        let (tx, rx) = channel();
        let mut d = Doc {
            url: url.into(),
            base,
            dom,
            // Fonts of the page end with it.
            fonts: Rc::new(FontSet::load_system()),
            viewport,
            scale,
            scroll: (0.0, 0.0),
            started: Instant::now(),
            motion: Motions::default(),
            nav: None,
            saves: vec![],
            caret: 0,
            anchor: 0,
            carets: HashMap::new(),
            text: Default::default(),
            canvases: HashMap::new(),
            listed: None,
            adopted: HashMap::new(),
            registered: None,
            extra_css: HashMap::new(),
            loaded_images: Vec::new(),
            loaded_links: vec![],
            links: HashMap::new(),
            link_waits: vec![],
            css_failed: HashSet::new(),
            loaded_fonts: 0,
            extra_fonts: Vec::new(),
            net_done: Vec::new(),
            live_done: Vec::new(),
            mail: Default::default(),
            posts: Default::default(),
            styles: Rc::new(Styles { map: vec![], before: HashMap::new(), after: HashMap::new(), placeholder: HashMap::new(), backdrop: HashMap::new(), root_font: 16.0, has: HashMap::new() }),
            tree: None,
            style_ms: 0.0,
            layout_ms: 0.0,
            set: None,
            css: HashMap::new(),
            css_pending: 0,
            inline_css: HashMap::new(),
            sheet_key: Vec::new(),
            sheets: vec![],
            printing: false,
            images: RefCell::default(),
            kept: Arc::default(),
            moved: HashSet::new(),
            wanted: RefCell::default(),
            resolved: RefCell::default(),
            cache: RefCell::default(),
            geo: RefCell::default(),
            styled: None,
            layout_dirty: true,
            restyled: false,
            laid: None,
            laid_top: Vec::new(),
            scroll_version: 0,
            tx,
            rx,
            wake,
            scheme: None,
            clear: false,
            sealed: None,
            guest: false,
            in_flight: 0,
        };
        d.sync_sheets();
        d
    }

    pub fn title(&self) -> String {
        self.dom.title().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| self.url.split("://").nth(1).unwrap_or(&self.url).split('/').next().unwrap_or("Oxide").to_string())
    }

    pub fn waker(&self) -> Wake {
        self.wake.clone()
    }
    pub fn origin(&self) -> String {
        if self.sealed.is_some() { "null".into() } else { net::origin_of(&self.url) }
    }
    pub fn resolve(&self, u: &str) -> String {
        resolve_url(&self.base, u)
    }

    /// Local files are only reachable from local documents.
    pub fn may_load(&self, url: &str) -> bool {
        !net::is_local(url) || net::is_local(&self.url)
    }
    /// Whether script may change the address to `url` without loading it.
    pub fn may_rename(&self, url: &str) -> bool {
        let (Ok(a), Ok(b)) = (url::Url::parse(&self.url), url::Url::parse(url)) else { return false };
        // Addresses are shown, copied and saved.
        if url.len() > crate::limits::ADDRESS {
            return false;
        }
        let site = |u: &url::Url| (u.scheme().to_string(), u.username().to_string(), u.password().map(str::to_string), u.host_str().map(str::to_string), u.port());
        site(&a) == site(&b)
            && match a.scheme() {
                "http" | "https" => true,
                "file" => a.path() == b.path(),
                _ => (a.path(), a.query()) == (b.path(), b.query()),
            }
    }
    /// Whether the pixels of an image belong to another origin.
    pub fn foreign(&self, url: &str) -> bool {
        let own = self.origin();
        !url.starts_with("data:") && (own == "null" && !url.starts_with("blob:") || net::origin_of(url) != own || self.moved.contains(url))
    }
    /// The page as the cause of a request; the browser's own pages act for the user.
    pub fn initiator(&self) -> Option<String> {
        (!net::is_local(&self.url)).then(|| self.origin())
    }

    /// Runs `f` on a network thread; `fail` is what the page hears if that goes wrong.
    fn send(&mut self, fail: Msg, f: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        self.in_flight += 1;
        let job = move || {
            let m = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fail);
            let n = m.weight();
            let _ = tx.send(Parcel::new(m, n, None));
            wake();
        };
        net::as_guest(self.guest, || net::spawn(job));
    }

    pub fn start_request(&mut self, id: u32, req: Request, cached: bool) {
        let size = req.body.as_ref().map_or(0, Vec::capacity);
        let (fail, req) = (net::failed(&req.url), Parcel::new(req, size, None));
        self.send(Msg::Net { id, resp: fail }, move || {
            let req = req.open();
            let accept = req.headers.iter().find(|h| h.0.eq_ignore_ascii_case("accept")).map(|h| h.1.clone()).unwrap_or("*/*".into());
            let resp = if cached { net::fetch_cached(&req.url, &accept, req.from.clone()) } else { net::fetch(&req) };
            Msg::Net { id, resp }
        });
    }

    /// Applies finished network work; true when anything visible may have changed.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        let mut live = 0;
        while let Ok(m) = self.rx.try_recv() {
            let n = m.weight();
            let m = m.open();
            if let Msg::Live { id, ev } = m {
                live += n;
                self.live_done.push((id, ev));
                if live > crate::limits::memory() as usize / 16 {
                    // Those first; more may arrive as fast as it is taken.
                    (self.wake)();
                    break;
                }
                continue;
            }
            self.in_flight -= 1;
            changed = true;
            match m {
                Msg::Css { url, sheet } => {
                    self.css_pending -= 1;
                    if sheet.is_none() {
                        self.css_failed.insert(url.clone());
                    }
                    self.css.insert(url, Some(sheet.unwrap_or_default()));
                    self.set = None;
                    self.settle_links();
                }
                Msg::Ahead { node, ok } => self.loaded_links.push((node, ok)),
                Msg::Img { url, img, moved } => {
                    if moved {
                        self.moved.insert(url.clone());
                    }
                    self.loaded_images.push((url.clone(), img.is_some()));
                    self.images.borrow_mut().insert(url, img.map(ImgState::Ready).unwrap_or(ImgState::Failed));
                    self.layout_dirty = true;
                }
                Msg::Font { url, font } => {
                    self.fonts.loaded(&url, font);
                    self.loaded_fonts += 1;
                    self.layout_dirty = true;
                }
                Msg::Net { id, resp } => {
                    self.net_done.push((id, resp));
                }
                Msg::Live { .. } => {}
            }
        }
        changed
    }

    pub fn idle(&self) -> bool {
        self.in_flight == 0
    }
    pub fn in_flight(&self) -> usize {
        self.in_flight
    }
    /// Runs `f` on a network thread; the response arrives in `net_done`.
    pub fn start_job(&mut self, id: u32, f: impl FnOnce() -> Response + Send + 'static) {
        self.send(Msg::Net { id, resp: net::failed("") }, move || Msg::Net { id, resp: f() });
    }
    /// Where connection `id` reports to; its news arrive in `live_done`.
    pub fn live(&self, id: u32) -> impl Fn(Live) + Send + 'static {
        let (tx, wake, mail) = (self.tx.clone(), self.wake.clone(), Arc::downgrade(&self.mail));
        move |ev| {
            // Whoever sends more than the page can take has to wait, unless it is gone.
            let n = ev.weight();
            while let Some(m) = mail.upgrade() {
                if m.room(n) {
                    let _ = tx.send(Parcel::new(Msg::Live { id, ev }, n, Some(m)));
                    return wake();
                }
                drop(m);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
    pub fn css_ready(&self, href: &str) -> bool {
        matches!(self.css.get(&self.resolve(href)), Some(Some(_)))
    }
    /// Text of a linked style sheet, if scripts of this page may read it.
    pub fn link_text(&self, n: NodeId) -> Option<String> {
        let e = self.dom.el(n)?;
        let r = net::cached(&self.resolve(e.attr("href")?))?;
        let own = self.origin();
        let shared = || e.attr("crossorigin").is_some() && r.header("access-control-allow-origin").is_some_and(|o| o == "*" || o == own);
        (own != "null" && net::origin_of(&r.url) == own || shared()).then(|| rebase_css(&r.text(), &r.url))
    }
    pub fn media_env(&self) -> MediaEnv {
        MediaEnv { width: self.viewport.0, height: self.viewport.1, scale: self.scale, dark: crate::theme::dark(), quirks: self.dom.quirks, print: false }
    }

    /// Whether render-blocking style sheets are still loading.
    pub fn css_blocked(&self) -> bool {
        self.css_limit().is_some()
    }
    /// Until when to wait for style sheets that are still loading.
    pub fn css_limit(&self) -> Option<Instant> {
        let t = self.started + Duration::from_secs(5);
        (self.css_pending > 0 && Instant::now() < t).then_some(t)
    }

    /// Finds the `<link>` elements whose style sheet has arrived.
    fn settle_links(&mut self) {
        let (css, failed, done) = (&self.css, &self.css_failed, &mut self.loaded_links);
        self.link_waits.retain(|(n, url)| {
            let there = matches!(css.get(url), Some(Some(_)));
            if there {
                done.push((*n, !failed.contains(url)));
            }
            !there
        });
    }

    /// Collects the active style sheets in document order.
    fn sync_sheets(&mut self) {
        let mut key: Vec<(NodeId, usize, String)> = Vec::new();
        let mut list: Vec<(NodeId, Arc<Stylesheet>, String)> = Vec::new();
        let mut fetches = Vec::new();
        let mut ahead = Vec::new();
        let seen = std::mem::take(&mut self.links);
        let mut roots = vec![DOCUMENT];
        let mut scheme = None;
        while let Some(root) = roots.pop() {
            for n in self.dom.descendants(root) {
                let NodeKind::Element(e) = &self.dom.node(n).kind else { continue };
                if let Some(s) = e.shadow {
                    roots.push(s);
                }
                let media = || e.attr("media").unwrap_or("").to_string();
                if e.tag == "meta" && scheme.is_none() && e.attr("name").is_some_and(|n| n.eq_ignore_ascii_case("color-scheme")) {
                    scheme = e.attr("content").map(str::to_string);
                }
                if e.tag == "style" && !e.svg || e.tag == "link" && self.extra_css.contains_key(&n) && e.attr("disabled").is_none() {
                    let mut text = self.dom.text_content(n);
                    if let Some(k) = seen.get(&n) {
                        self.links.insert(n, k.clone());
                    }
                    if let Some(x) = self.extra_css.get(&n) {
                        text.clone_from(x);
                    }
                    if self.inline_css.get(&n).is_none_or(|s| s.text != text) {
                        let sheet = parse_stylesheet(&rebase_css(&text, &self.base));
                        for i in &sheet.imports {
                            let (u, m) = i.split_once(' ').unwrap_or((i, ""));
                            fetches.push((resolve_url(&self.base, u), n, m.to_string()));
                        }
                        self.inline_css.insert(n, InlineSheet { text, sheet: Arc::new(sheet) });
                    }
                    let s = self.inline_css[&n].sheet.clone();
                    for i in &s.imports {
                        let (u, m) = i.split_once(' ').unwrap_or((i, ""));
                        if let Some(Some(im)) = self.css.get(&resolve_url(&self.base, u)) {
                            key.push((root, Arc::as_ptr(im) as usize, m.into()));
                            list.push((root, im.clone(), m.into()));
                        }
                    }
                    key.push((root, Arc::as_ptr(&s) as usize, media()));
                    list.push((root, s, media()));
                } else if e.tag == "link" && e.attr("disabled").is_none() {
                    let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
                    let is = |k: &str| rel.split_ascii_whitespace().any(|r| r == k);
                    let sheet = is("stylesheet");
                    // Resources the page announces are fetched into the cache.
                    let accept = match e.attr("as").unwrap_or("").to_ascii_lowercase().as_str() {
                        _ if sheet => "",
                        "" | "script" if is("modulepreload") => "*/*",
                        _ if !is("preload") => continue,
                        "style" => "text/css,*/*;q=0.1",
                        "script" => "*/*",
                        "font" => "font/woff2,font/woff,*/*;q=0.5",
                        "image" => "image/webp,image/png,image/svg+xml,image/*;q=0.8,*/*;q=0.5",
                        _ => continue,
                    };
                    let Some(h) = e.attr("href").filter(|h| !h.trim().is_empty()) else { continue };
                    if is("alternate") || !sheet && !media_matches(&media(), &self.media_env()) {
                        continue;
                    }
                    let url = resolve_url(&self.base, h);
                    let key_now = format!("{sheet}{url}");
                    let new = seen.get(&n) != Some(&key_now);
                    self.links.insert(n, key_now);
                    if !sheet {
                        if new {
                            ahead.push((n, url, accept));
                        }
                        continue;
                    }
                    if new {
                        if self.may_load(&url) { self.link_waits.push((n, url.clone())) } else { self.loaded_links.push((n, false)) }
                    }
                    match self.css.get(&url) {
                        Some(Some(s)) => {
                            key.push((root, Arc::as_ptr(s) as usize, media()));
                            list.push((root, s.clone(), media()));
                        }
                        Some(None) => {}
                        None => fetches.push((url, n, media())),
                    }
                }
            }
            for s in self.adopted.get(&root).into_iter().flatten() {
                key.push((root, Arc::as_ptr(s) as usize, String::new()));
                list.push((root, s.clone(), String::new()));
            }
        }
        // The page says it in the markup, and every rule of its own counts more than that.
        if let Some(c) = scheme.filter(|c| c.len() < 200 && !c.contains(['{', '}', ';', '\\', '/'])) {
            if self.scheme.as_ref().is_none_or(|s| s.0 != c) {
                self.scheme = Some((c.clone(), Arc::new(parse_stylesheet(&format!("@layer{{:where(html){{color-scheme:{c}}}}}")))));
            }
            let s = self.scheme.as_ref().unwrap().1.clone();
            key.insert(0, (DOCUMENT, Arc::as_ptr(&s) as usize, String::new()));
            list.insert(0, (DOCUMENT, s, String::new()));
        }
        if let Some(s) = &self.registered {
            key.push((DOCUMENT, Arc::as_ptr(s) as usize, String::new()));
            list.push((DOCUMENT, s.clone(), String::new()));
        }
        for (node, url, accept) in ahead {
            if !self.may_load(&url) || !url.starts_with("http") {
                self.loaded_links.push((node, self.may_load(&url)));
                continue;
            }
            let from = self.initiator();
            self.send(Msg::Ahead { node, ok: false }, move || Msg::Ahead { node, ok: net::fetch_cached(&url, accept, from).ok() });
        }
        for (url, _, _) in fetches {
            if self.css.contains_key(&url) || !self.may_load(&url) {
                continue;
            }
            self.css.insert(url.clone(), None);
            self.css_pending += 1;
            let from = self.initiator();
            self.send(Msg::Css { url: url.clone(), sheet: None }, move || {
                let sheet = load_sheet(&url, 0, &from).map(Arc::new);
                Msg::Css { url, sheet }
            });
        }
        self.settle_links();
        if !self.loaded_links.is_empty() {
            (self.wake)();
        }
        if self.set.is_none() || key != self.sheet_key {
            self.sheet_key = key;
            let env = self.media_env();
            let set = StyleSet::after(self.set.as_deref(), &list, env);
            // New rules inside shadow trees leave the rest of the page alone.
            match self.set.as_ref().and_then(|old| set.changed_trees(old)) {
                Some(trees) if self.styled.is_some() => self.dom.log.trees.extend(trees),
                _ => self.styled = None,
            }
            self.set = Some(Rc::new(set));
            self.sheets.clone_from(&list);
            self.sync_fonts(list.iter().filter(|l| media_matches(&l.2, &env)).flat_map(|l| l.1.fonts.iter().cloned()).collect());
        }
    }

    fn sync_fonts(&mut self, mut rules: Vec<FontRule>) {
        rules.extend(self.extra_fonts.iter().cloned());
        self.layout_dirty |= self.fonts.set_rules(rules);
    }

    /// Adds a font from a script.
    pub fn add_font(&mut self, f: FontRule) {
        let mut rules: Vec<FontRule> = self.fonts.list().into_iter().map(|f| f.0).collect();
        rules.truncate(rules.len() - self.extra_fonts.len().min(rules.len()));
        self.extra_fonts.push(f);
        self.sync_fonts(rules);
    }

    /// Fetches the font files that text needs.
    pub fn load_fonts(&mut self) {
        for url in self.fonts.take_wanted() {
            if !self.may_load(&url) {
                self.fonts.loaded(&url, None);
                continue;
            }
            let from = self.initiator();
            self.send(Msg::Font { url: url.clone(), font: None }, move || {
                let r = if url.starts_with("data:") { net::fetch(&Request::get(&url, "")) } else { net::fetch_cached(&url, "font/woff2,font/woff,*/*;q=0.5", from) };
                let font = if r.ok() { crate::webfont::unpack(r.body.to_vec()).and_then(crate::ttf::Font::open).map(Arc::new) } else { None };
                if font.is_none() && std::env::var_os("OXIDE_FONTS").is_some() {
                    eprintln!("font {url}: status {} length {}", r.status, r.body.len());
                }
                Msg::Font { url, font }
            });
        }
    }

    pub fn set_viewport(&mut self, w: f32, h: f32, scale: f32) {
        if self.viewport != (w, h) || self.scale != scale {
            self.viewport = (w, h);
            self.scale = scale;
            self.set = None;
            self.layout_dirty = true;
        }
    }

    /// What media queries say changed without the size.
    pub fn look(&mut self) {
        self.set = None;
        self.layout_dirty = true;
    }

    pub fn style_set(&mut self) -> Rc<StyleSet> {
        self.update_styles();
        self.set.clone().unwrap()
    }

    pub fn update_styles(&mut self) {
        let k = (self.dom.version, self.viewport);
        if self.styled == Some(k) && self.set.is_some() {
            return;
        }
        crate::limits::check_memory();
        let t = Instant::now();
        self.sync_sheets();
        crate::spent(3, t);
        let t = Instant::now();
        let log = std::mem::take(&mut self.dom.log);
        // The old styles are only worth keeping when the boxes may stay as they are.
        self.layout_dirty |= self.styled.is_none_or(|s| s.1 != self.viewport) || self.reshapes(&log);
        if self.layout_dirty {
            self.laid = None;
        }
        let set = self.set.as_ref().unwrap();
        let old = self.motion.lift(Rc::make_mut(&mut self.styles));
        // A new sheet or window size clears `styled`.
        let partly = self.styled.is_some_and(|s| s.1 == self.viewport) && restyle(&self.dom, set, Rc::make_mut(&mut self.styles), &log);
        if !partly {
            self.styles = Rc::new(compute_styles(&self.dom, set));
            self.layout_dirty = true;
        }
        #[cfg(debug_assertions)]
        self.check_styles(&log);
        self.motion.restyled(&self.dom, self.set.as_ref().unwrap(), old, Rc::make_mut(&mut self.styles), self.styled.is_none());
        self.styled = Some(k);
        self.restyled = true;
        self.style_ms = t.elapsed().as_secs_f32() * 1000.0;
        crate::spent(1, t);
    }

    /// Whether layout depends on some of these changes by more than their styles.
    fn reshapes(&self, log: &crate::dom::Log) -> bool {
        let plain = |(n, name, _): &(NodeId, String, Vec<String>)| match name.as_str() {
            "class" | "style" | "id" | "title" | "role" | "tabindex" | "href" => true,
            "" => !matches!(self.dom.tag(*n), "input" | "textarea" | "select" | "option" | "details" | "progress" | "meter" | "img"),
            s => s.starts_with("aria-") || s.starts_with("data-"),
        };
        !log.children.is_empty() || !log.removed.is_empty() || !log.attrs.iter().all(plain)
    }

    /// Moves animations on. True when something visible changed.
    pub fn animate(&mut self) -> bool {
        self.update_styles();
        let set = self.set.clone().unwrap();
        let moved = self.motion.step(&self.dom, &set, Rc::make_mut(&mut self.styles));
        if moved.is_empty() {
            return false;
        }
        self.restyled = true;
        // What scrolled out of sight need not be drawn for this.
        let (Some(tree), (vw, vh), (sx, sy)) = (self.tree.clone(), self.viewport, self.scroll) else { return true };
        let boxes = self.boxes_of(tree);
        moved.iter().any(|n| {
            let mut n = Some(*n);
            while let Some(x) = n {
                if let Some(g) = boxes.get(&x) {
                    let (x, y) = if g.fixed { (g.rect.x, g.rect.y) } else { (g.rect.x - sx, g.rect.y - sy) };
                    let m = 200.0;
                    return x < vw + m && y < vh + m && x + g.rect.width > -m && y + g.rect.height > -m;
                }
                n = self.dom.parent_or_host(x);
            }
            false
        })
    }

    /// Runs `f` with what the animation engine works on.
    pub fn with_motion<R>(&mut self, f: impl FnOnce(&mut Motions, &Dom, &StyleSet, &mut Styles) -> R) -> R {
        self.update_styles();
        let set = self.set.clone().unwrap();
        self.restyled = true;
        f(&mut self.motion, &self.dom, &set, Rc::make_mut(&mut self.styles))
    }

    /// Compares the updated layout with a new one.
    #[cfg(debug_assertions)]
    fn check_layout(&self) {
        if std::env::var_os("OXIDE_CHECK").is_none() {
            return;
        }
        let size = |u: &str| self.image(u).map(|i| (i.w, i.h));
        let full = build_layout(&self.dom, &self.styles, self.viewport.0, self.viewport.1, &self.fonts, &size);
        if let Some(d) = crate::layout::compare(&self.tree.as_ref().unwrap().root, &full.root, "") {
            panic!("stale layout {d}");
        }
    }

    /// Compares the updated styles with computing everything again.
    #[cfg(debug_assertions)]
    fn check_styles(&self, log: &crate::dom::Log) {
        if std::env::var_os("OXIDE_CHECK").is_none() {
            return;
        }
        let full = compute_styles(&self.dom, self.set.as_ref().unwrap());
        for n in 0..self.dom.nodes.len() as NodeId {
            let (a, b) = (self.styles.get(n), full.get(n));
            let same = |p: fn(&Styles) -> &std::collections::HashMap<NodeId, Rc<crate::style::Style>>| p(&self.styles).get(&n) == p(&full).get(&n);
            if a != b || !same(|s| &s.before) || !same(|s| &s.after) || !same(|s| &s.placeholder) {
                let path: Vec<String> = std::iter::successors(Some(n), |x| self.dom.parent_or_host(*x)).map(|x| format!("{}#{x}", self.dom.tag(x))).collect();
                let all = |s: &Styles| [s.get(n), s.before.get(&n), s.after.get(&n), s.placeholder.get(&n)].map(|s| s.map(|s| crate::style::Style { vars: Default::default(), ..(**s).clone() }));
                let (mut x, mut y) = (format!("{:?}", all(&self.styles)), format!("{:?}", all(&full)));
                if x == y {
                    // Only custom properties differ.
                    if let Some(i) = x.find("NaN") {
                        panic!("not a number in the style of {}: {}", path.join(" < "), String::from_utf8_lossy(&x.as_bytes()[i.saturating_sub(120)..(i + 40).min(x.len())]));
                    }
                    let of = |s: &Styles| [s.get(n), s.before.get(&n), s.after.get(&n), s.placeholder.get(&n)].map(|s| s.map_or(Vec::new(), |s| s.vars.chain()));
                    let (a, b) = (of(&self.styles), of(&full));
                    let other = |a: &[Vec<Vec<String>>; 4], b: &[Vec<Vec<String>>; 4]| format!("{:?}", a.iter().zip(b).map(|(a, b)| a.iter().enumerate().map(|(i, t)| (t.len(), t.iter().filter(|x| b.get(i).is_none_or(|b| !b.contains(x))).take(5).collect::<Vec<_>>())).collect::<Vec<_>>()).collect::<Vec<_>>());
                    (x, y) = (other(&a, &b), other(&b, &a));
                }
                let at = x.bytes().zip(y.bytes()).take_while(|(a, b)| a == b).count().saturating_sub(90);
                let part = |s: &str| String::from_utf8_lossy(&s.as_bytes()[at.min(s.len())..(at + 500).min(s.len())]).into_owned();
                panic!("stale style of {}: {log:?}\nhas    {}\nshould {}", path.join(" < "), part(&x), part(&y));
            }
        }
    }

    /// Brings styles and layout up to date.
    pub fn update_layout(&mut self) -> Rc<LayoutTree> {
        self.update_styles();
        if self.restyled && !self.layout_dirty {
            let t = Instant::now();
            let new = match (&self.laid, &self.tree) {
                (Some(laid), Some(tree)) if self.laid_top == self.dom.top => crate::layout::repaint(&self.dom, laid, &self.styles, tree),
                _ => None,
            };
            self.layout_dirty = new.is_none();
            if new.is_some() {
                self.tree = new;
                self.laid = Some(self.styles.clone());
                self.restyled = false;
                crate::spent(2, t);
                #[cfg(debug_assertions)]
                self.check_layout();
            }
        }
        if self.layout_dirty || self.tree.is_none() {
            let t = Instant::now();
            let size = |u: &str| self.image(u).map(|i| (i.w, i.h));
            let tree = build_layout(&self.dom, &self.styles, self.viewport.0, self.viewport.1, &self.fonts, &size);
            self.tree = Some(Rc::new(tree));
            self.layout_dirty = false;
            self.restyled = false;
            self.laid = Some(self.styles.clone());
            self.laid_top.clone_from(&self.dom.top);
            self.layout_ms = t.elapsed().as_secs_f32() * 1000.0;
            crate::spent(2, t);
            self.load_wanted();
            self.load_fonts();
        }
        self.tree.clone().unwrap()
    }

    pub fn dirty(&self) -> bool {
        self.layout_dirty || self.restyled || self.styled != Some((self.dom.version, self.viewport)) || self.set.is_none()
    }

    /// Looks up an image by raw URL and queues it for loading when unknown.
    fn image(&self, raw: &str) -> Option<Arc<Img>> {
        if raw.is_empty() {
            return None;
        }
        let url = match self.resolved.borrow().get(raw) {
            Some(u) => u.clone(),
            None if raw.starts_with("data:") => raw.to_string(),
            None => resolve_url(&self.base, raw),
        };
        if !raw.starts_with("data:") && !self.resolved.borrow().contains_key(raw) {
            self.resolved.borrow_mut().insert(raw.into(), url.clone());
        }
        match self.images.borrow().get(&url) {
            Some(ImgState::Ready(i)) => Some(i.clone()),
            Some(_) => None,
            None => {
                self.wanted.borrow_mut().push(url);
                None
            }
        }
    }

    pub fn image_state(&self, raw: &str) -> Option<Option<(f32, f32)>> {
        let url = if raw.starts_with("data:") { raw.to_string() } else { self.resolve(raw) };
        match self.images.borrow().get(&url) {
            Some(ImgState::Ready(i)) => Some(Some((i.w, i.h))),
            Some(ImgState::Failed) => Some(None),
            _ => None,
        }
    }

    pub fn image_pixels(&self, raw: &str) -> Option<Arc<Img>> {
        self.image(raw)
    }

    pub fn request_image(&mut self, raw: &str) {
        let _ = self.image(raw);
        self.load_wanted();
    }

    fn load_wanted(&mut self) {
        let mut seen = HashSet::new();
        let v: Vec<String> = self.wanted.borrow_mut().drain(..).filter(|u| seen.insert(u.clone())).collect();
        for url in v {
            if self.images.borrow().contains_key(&url) || !self.may_load(&url) {
                continue;
            }
            self.images.borrow_mut().insert(url.clone(), ImgState::Loading);
            let from = self.initiator();
            let kept = self.kept.clone();
            self.send(Msg::Img { url: url.clone(), img: None, moved: false }, move || {
                let r = if url.starts_with("data:") { net::fetch(&Request::get(&url, "")) } else { net::fetch_cached(&url, "image/webp,image/png,image/svg+xml,image/*;q=0.8,*/*;q=0.5", from) };
                let img = if r.error.is_none() { decode_image(&r.body, r.header("content-type").unwrap_or(""), &kept).map(Arc::new) } else { None };
                let moved = net::origin_of(&r.url) != net::origin_of(&url);
                Msg::Img { url, img, moved }
            });
        }
    }

    fn with_view<R>(&mut self, caret: Option<usize>, f: impl FnOnce(&View) -> R) -> R {
        let tree = self.update_layout();
        let styles = self.styles.clone();
        let images = |u: &str| self.image(u);
        let v = View { dom: &self.dom, styles: &styles, tree: &tree, fonts: &self.fonts, images: &images, cache: &self.cache, canvases: &self.canvases, caret, field: (self.anchor, self.caret), scroll: self.scroll, viewport: self.viewport, clear: self.clear, locked: self.locked().1 };
        f(&v)
    }

    pub fn clamp_scroll(&mut self) {
        let t = self.update_layout();
        self.scroll.0 = self.scroll.0.clamp(0.0, (t.width - self.viewport.0).max(0.0));
        self.scroll.1 = self.scroll.1.clamp(0.0, (t.height - self.viewport.1).max(0.0));
    }

    pub fn paint(&mut self, pm: &mut Pixmap, dx: f32, dy: f32, caret_on: bool) {
        self.clamp_scroll();
        let caret = (caret_on && self.dom.focused.is_some()).then_some(self.caret);
        let s = self.scale;
        self.with_view(caret, |v| paint_page(pm, v, s, dx, dy));
        self.paint_marks(pm, dx, dy);
        // Background images are discovered while painting.
        self.load_wanted();
    }

    pub fn hit(&mut self, x: f32, y: f32) -> Option<NodeId> {
        self.with_view(None, |v| hit_test(v, x, y))
    }

    /// Border boxes of all laid-out elements.
    pub fn geometry(&mut self) -> Rc<HashMap<NodeId, Geo>> {
        let tree = self.update_layout();
        self.boxes_of(tree)
    }

    fn boxes_of(&self, tree: Rc<LayoutTree>) -> Rc<HashMap<NodeId, Geo>> {
        if let Some(b) = self.geo.borrow_mut().as_mut().filter(|b| Rc::ptr_eq(&b.tree, &tree) && b.version == self.scroll_version) {
            if b.sticky.is_empty() || b.scroll == self.scroll {
                return b.all.clone();
            }
            if let Some(all) = Rc::get_mut(&mut b.all) {
                fn clear(b: &LBox, all: &mut HashMap<NodeId, Geo>) {
                    b.node.map(|n| all.remove(&n));
                    b.children.iter().for_each(|c| clear(&c.b, all));
                }
                b.sticky.iter().for_each(|p| clear(&p.b.children[p.i].b, all));
                for p in &mut b.sticky {
                    p.hold = p.hold.at(self.scroll.0, self.scroll.1);
                    place_child(&self.dom, p, None, all);
                }
                b.scroll = self.scroll;
                #[cfg(debug_assertions)]
                if std::env::var_os("OXIDE_CHECK").is_some() {
                    let (all, tree) = (b.all.clone(), b.tree.clone());
                    let full = self.locate(tree).all;
                    let same = |a: &Geo, b: &Geo| a.rect == b.rect && a.flat == b.flat && a.fixed == b.fixed && a.pieces == b.pieces && Rc::ptr_eq(&a.lbox, &b.lbox);
                    let wrong = all.iter().find(|(n, g)| !full.get(n).is_some_and(|f| same(g, f))).map(|(n, g)| (self.dom.tag(*n), g.rect, &g.pieces, full.get(n).map(|f| (f.rect, &f.pieces))));
                    assert!(all.len() == full.len() && wrong.is_none(), "stale places after scrolling to {:?}: {wrong:?}", self.scroll);
                }
                return b.all.clone();
            }
        }
        let new = self.locate(tree);
        let all = new.all.clone();
        *self.geo.borrow_mut() = Some(new);
        all
    }

    fn locate(&self, tree: Rc<LayoutTree>) -> Boxes {
        let (mut all, mut sticky) = (HashMap::new(), vec![]);
        let hold = Hold::new(self.scroll.0, self.scroll.1, self.viewport.0, self.viewport.1);
        place_box(&self.dom, Place { b: tree.root.clone(), i: 0, at: (0.0, 0.0), flat: (0.0, 0.0), hold, m: Transform::identity(), fixed: false }, Some(&mut sticky), &mut all);
        Boxes { tree, version: self.scroll_version, scroll: self.scroll, sticky, all: Rc::new(all) }
    }

    /// Layout box of an element, for scroll and client metrics.
    pub fn find_box(&mut self, n: NodeId) -> Option<Rc<LBox>> {
        self.geometry().get(&n).map(|g| g.lbox.clone())
    }

    /// Scrolls the innermost scrollable ancestor under the pointer, else the page.
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> Option<NodeId> {
        let g = self.geometry();
        let hit = self.hit(x, y);
        let around = hit.map_or(vec![], |n| self.holders(&g, n));
        for n in hit.into_iter().chain(around) {
            if g.get(&n).is_some_and(|g| g.lbox.style.scroller()) && self.scroll_by_hand(n, dx, dy) {
                return Some(n);
            }
        }
        self.push(dx, dy);
        None
    }
    /// Scrolls a box as the user may: what is only hidden is for scripts to scroll.
    pub fn scroll_by_hand(&mut self, n: NodeId, dx: f32, dy: f32) -> bool {
        let Some(b) = self.find_box(n) else { return false };
        let by = |o: Overflow, d: f32| if matches!(o, Overflow::Auto | Overflow::Scroll) { d } else { 0.0 };
        self.scroll_box(n, by(b.style.overflow_x, dx), by(b.style.overflow_y, dy))
    }

    /// Scrolls the contents of a box as far as they go. False when they do not move.
    fn scroll_box(&mut self, n: NodeId, dx: f32, dy: f32) -> bool {
        let Some(b) = self.find_box(n) else { return false };
        let can = |o: Overflow| !matches!(o, Overflow::Visible | Overflow::Clip);
        let max = (if can(b.style.overflow_x) { b.ext.0 - b.w } else { 0.0 }, if can(b.style.overflow_y) { b.ext.1 - b.h } else { 0.0 });
        let Some(e) = self.dom.el_mut(n) else { return false };
        let new = (if dx == 0.0 { e.scroll_left } else { (e.scroll_left + dx).clamp(0.0, max.0.max(0.0)) }, if dy == 0.0 { e.scroll_top } else { (e.scroll_top + dy).clamp(0.0, max.1.max(0.0)) });
        let moved = new != (e.scroll_left, e.scroll_top);
        (e.scroll_left, e.scroll_top) = new;
        self.scroll_version += moved as u64;
        moved
    }

    /// The elements whose boxes hold that of `n`, from the inside out. Those between a box and
    /// the one it hangs in are left out.
    pub fn holders(&self, g: &HashMap<NodeId, Geo>, n: NodeId) -> Vec<NodeId> {
        let (mut held, mut out) = (g.get(&n).map_or(Position::Static, |g| g.lbox.style.position), vec![]);
        for x in std::iter::successors(self.dom.flat_parent(n), |x| self.dom.flat_parent(*x)) {
            let Some(b) = g.get(&x) else { continue };
            let s = &b.lbox.style;
            if held == Position::Fixed && !s.moved() || held == Position::Absolute && !s.abs_container() {
                continue;
            }
            held = s.position;
            out.push(x);
        }
        out
    }

    /// Scrolls everything around `n` until it is where it should be. Returns the boxes that moved.
    pub fn reveal(&mut self, n: NodeId, down: Show, side: Show) -> Vec<NodeId> {
        self.reveal_part(n, None, down, side)
    }
    /// The same for a part of the box of `n`.
    fn reveal_part(&mut self, n: NodeId, part: Option<Rect>, down: Show, side: Show) -> Vec<NodeId> {
        let mut moved = vec![];
        let g = self.geometry();
        let Some((mut margin, fixed)) = g.get(&n).map(|g| (g.lbox.style.scroll_margin, g.fixed)) else { return moved };
        if part.is_some() {
            margin = [0.0; 4];
        }
        let of = |r: Rect| part.map_or(r, |p| Rect { x: r.x + p.x, y: r.y + p.y, ..p });
        // Ports are the top and left corner and the size.
        let way = |r: &Rect, port: (f32, f32, f32, f32), room: &[Len; 4]| {
            let p: [f32; 4] = std::array::from_fn(|i| room[i].or0(if i % 2 == 0 { port.3 } else { port.2 }));
            (
                side.way(r.x - margin[3] - port.0 - p[3], r.width + margin[1] + margin[3], port.2 - p[1] - p[3]),
                down.way(r.y - margin[0] - port.1 - p[0], r.height + margin[0] + margin[2], port.3 - p[0] - p[2]),
            )
        };
        for x in self.holders(&g, n) {
            let g = self.geometry();
            let (Some(r), Some(q)) = (g.get(&n), g.get(&x).filter(|q| q.lbox.style.scroller())) else { continue };
            let (b, s) = (&q.lbox, &q.lbox.style);
            let (l, t) = (s.border(3), s.border(0));
            let (dx, dy) = way(&of(r.rect), (q.rect.x + l, q.rect.y + t, b.w - l - s.border(1), b.h - t - s.border(2)), &s.scroll_padding);
            if self.scroll_box(x, dx, dy) {
                moved.push(x);
            }
        }
        if let Some(r) = self.geometry().get(&n).map(|g| of(g.rect)).filter(|_| !fixed) {
            let room = self.dom.find_tag(DOCUMENT, "html").and_then(|n| self.styles.get(n)).map(|s| s.scroll_padding.clone());
            let (dx, dy) = way(&r, (self.scroll.0, self.scroll.1, self.viewport.0, self.viewport.1), &room.unwrap_or([Len::Auto, Len::Auto, Len::Auto, Len::Auto]));
            self.scroll.0 += dx;
            self.scroll.1 += dy;
            self.clamp_scroll();
        }
        moved
    }

    /// Scrolls the document for the user, as far as the page lets them.
    pub fn push(&mut self, dx: f32, dy: f32) {
        let lock = self.locked();
        self.scroll.0 += if lock.0 { 0.0 } else { dx };
        self.scroll.1 += if lock.1 { 0.0 } else { dy };
        self.clamp_scroll();
    }

    /// Whether `overflow: hidden` of the root (or the body in its place) holds the document.
    pub fn locked(&self) -> (bool, bool) {
        use Overflow::{Clip, Hidden, Visible};
        if self.dom.full.last().is_some_and(|&n| self.dom.tag(n) != "html") {
            return (true, true);
        }
        let of = |t: &str| self.dom.find_tag(DOCUMENT, t).and_then(|n| self.styles.get(n)).map_or((Visible, Visible), |s| (s.overflow_x, s.overflow_y));
        let mut o = of("html");
        if o == (Visible, Visible) {
            o = of("body");
        }
        (matches!(o.0, Hidden | Clip), matches!(o.1, Hidden | Clip))
    }

    pub fn scroll_to_fragment(&mut self, url: &str) -> bool {
        let Some((_, f)) = url.split_once('#') else { return false };
        let id = String::from_utf8_lossy(&net::percent_decode(f)).into_owned();
        let n = self.dom.find_id(DOCUMENT, &id).or_else(|| self.dom.descendants(DOCUMENT).into_iter().find(|&n| self.dom.tag(n) == "a" && self.dom.attr(n, "name") == Some(&id)));
        match n {
            Some(n) => {
                let _ = self.reveal(n, Show::Start, Show::Nearest);
                true
            }
            None if id.is_empty() || id.eq_ignore_ascii_case("top") => {
                self.scroll = (0.0, 0.0);
                true
            }
            None => false,
        }
    }

    // ───────────────────────── forms & default actions ─────────────────────────

    pub fn link_at(&self, n: NodeId) -> Option<(NodeId, String)> {
        let a = self.dom.closest(n, |e| matches!(e.tag.as_str(), "a" | "area") && e.attr("href").is_some())?;
        Some((a, self.resolve(self.dom.attr(a, "href")?)))
    }

    pub fn form_of(&self, n: NodeId) -> Option<NodeId> {
        match self.dom.attr(n, "form") {
            Some(id) => self.dom.find_id(DOCUMENT, id),
            None => self.dom.closest(n, |e| e.tag == "form"),
        }
    }

    pub fn form_controls(&self, form: NodeId) -> Vec<NodeId> {
        self.dom.descendants(self.dom.root_of(form)).into_iter().filter(|&n| matches!(self.dom.tag(n), "input" | "select" | "textarea" | "button") && self.form_of(n) == Some(form)).collect()
    }

    /// Successful controls of a form, in tree order.
    pub fn form_data(&self, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for n in self.form_controls(form) {
            let e = self.dom.el(n).unwrap();
            let Some(name) = e.attr("name").filter(|s| !s.is_empty()) else { continue };
            if self.dom.disabled(n) {
                continue;
            }
            let ty = e.attr("type").unwrap_or("").to_ascii_lowercase();
            let v = match (e.tag.as_str(), ty.as_str()) {
                ("input", "checkbox" | "radio") => {
                    if !self.dom.is_checked(n) {
                        continue;
                    }
                    e.attr("value").unwrap_or("on").to_string()
                }
                ("input", "submit" | "image" | "button" | "reset") | ("button", _) => {
                    if submitter != Some(n) {
                        continue;
                    }
                    e.attr("value").unwrap_or("").to_string()
                }
                ("input", "file") => continue,
                ("select", _) => {
                    let on = self.dom.enabled_options(n).into_iter().filter(|&o| self.dom.is_selected(o));
                    out.extend(on.map(|o| (name.to_string(), self.dom.option_value(o))));
                    continue;
                }
                _ => self.dom.value_of(n),
            };
            out.push((name.to_string(), v));
        }
        out
    }

    /// Gives all fields of a form the values of the markup.
    pub fn reset(&mut self, form: NodeId) {
        for c in self.form_controls(form) {
            if self.dom.tag(c) == "select" {
                self.dom.reset_select(c);
                continue;
            }
            let e = self.dom.el_mut(c).unwrap();
            (e.value, e.checked) = (None, None);
            self.dom.state_changed(c);
        }
    }

    pub fn submit(&mut self, form: NodeId, submitter: Option<NodeId>) {
        let data = self.form_data(form, submitter);
        let over = |a: &str, b: &str| submitter.and_then(|s| self.dom.attr(s, a)).or(self.dom.attr(form, b)).map(str::to_string);
        let action = over("formaction", "action").filter(|a| !a.trim().is_empty()).map(|a| self.resolve(&a)).unwrap_or_else(|| self.url.clone());
        let post = over("formmethod", "method").is_some_and(|m| m.eq_ignore_ascii_case("post"));
        let enc = net::form_encode(&data);
        let mut req = Request::get(&action, "text/html,application/xhtml+xml,*/*;q=0.8");
        if post {
            req.method = "POST".into();
            req.headers.push(("Content-Type".into(), "application/x-www-form-urlencoded".into()));
            if let Ok(u) = url::Url::parse(&self.url) {
                req.headers.push(("Origin".into(), u.origin().ascii_serialization()));
            }
            req.body = Some(enc.into_bytes());
        } else {
            let b = action.split(['?', '#']).next().unwrap_or("");
            req.url = format!("{b}?{enc}");
        }
        let target = over("formtarget", "target");
        self.nav = Some(Nav { req, new_tab: target.as_ref().is_some_and(|t| t.eq_ignore_ascii_case("_blank")), target, ..Default::default() });
    }

    pub fn navigate(&mut self, url: &str, new_tab: bool) {
        let u = url.trim();
        if u.starts_with("javascript:") || u.starts_with("mailto:") || u.starts_with("tel:") {
            return;
        }
        let strip = |u: &str| u.split('#').next().unwrap_or("").to_string();
        if !new_tab && u.contains('#') && strip(u) == strip(&self.url) {
            self.scroll_to_fragment(u);
            self.url = u.to_string();
            return;
        }
        self.nav = Some(Nav { req: Request::get(u, "text/html,application/xhtml+xml,*/*;q=0.8"), new_tab, ..Default::default() });
    }

    pub fn focus(&mut self, n: Option<NodeId>) {
        if self.dom.focused == n {
            return;
        }
        if let Some(o) = self.focused_field() {
            self.carets.insert(o, (self.anchor, self.caret));
        }
        self.dom.set_focused(n);
        if let Some(n) = n {
            (self.anchor, self.caret) = self.carets.get(&n).copied().unwrap_or((0, 0));
            self.text.sel = None;
        }
    }

    /// Whether an element is of a kind that can have the focus.
    pub fn can_focus(&self, n: NodeId) -> bool {
        let Some(e) = self.dom.el(n) else { return false };
        let number = |v: &str| v.trim_ascii_start().trim_start_matches(['+', '-']).starts_with(|c: char| c.is_ascii_digit());
        let kind = match e.tag.as_str() {
            "input" => !e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
            "textarea" | "select" | "button" => true,
            "a" | "area" => e.attr("href").is_some() || e.svg && e.attr("xlink:href").is_some(),
            "summary" => self.dom.parent(n).is_some_and(|p| self.dom.tag(p) == "details" && self.dom.children(p).iter().find(|&&c| self.dom.tag(c) == "summary") == Some(&n)),
            _ => false,
        };
        kind || e.attr("tabindex").is_some_and(number) || self.editable(n)
    }
    /// Whether an element says that its contents can be edited.
    fn editable(&self, n: NodeId) -> bool {
        self.dom.el(n).is_some_and(|e| !e.svg && e.attr("contenteditable").is_some_and(|v| ["", "true", "plaintext-only"].iter().any(|k| v.eq_ignore_ascii_case(k))))
    }
    /// The same, and it is there to be seen and used. Styles have to be up to date.
    pub fn takes_focus(&self, n: NodeId) -> bool {
        let shown = |s: &Rc<crate::style::Style>| s.visible && s.display != Display::Contents;
        self.can_focus(n)
            && !self.dom.disabled(n)
            && !self.dom.blocked(n)
            && self.dom.is_connected(n)
            // The areas of a map have no boxes.
            && (self.dom.tag(n) == "area" || self.styles.get(n).is_some_and(shown) && std::iter::successors(Some(n), |&x| self.dom.flat_parent(x)).all(|x| self.dom.el(x).is_none() || self.styles.get(x).is_some_and(|s| s.display != Display::None)))
    }
    /// Element that takes focus when `n` is clicked.
    pub fn focusable(&mut self, n: NodeId) -> Option<NodeId> {
        self.update_styles();
        std::iter::successors(Some(n), |&x| self.dom.parent_or_host(x)).find(|&x| self.takes_focus(x))
    }
    /// Where the caret is in the box of a text area, or of something else that can be edited in several lines.
    fn caret_place(&mut self, n: NodeId) -> Option<Rect> {
        if self.dom.tag(n) == "textarea" {
            self.reveal_caret();
            let (b, ..) = self.field_box(n)?;
            let (x, y) = crate::text::caret_xy(&self.fonts, &b, &self.dom.value_of(n), self.caret);
            let [up, down, _] = self.fonts.face(&b.style.font).metrics(b.style.font.size);
            return Some(Rect { x, y: y - up - self.dom.el(n)?.scroll_top, width: 1.0, height: up + down });
        }
        if !self.editable(n) || self.dom.tag(n) == "input" {
            return None;
        }
        let (b, x, y) = self.field_box(n)?;
        let texts: Vec<NodeId> = self.dom.descendants(n).into_iter().filter(|&t| matches!(self.dom.node(t).kind, NodeKind::Text(_))).collect();
        if let Some(r) = texts.into_iter().find_map(|t| self.text_rects(t, 0, 0).pop()) {
            return Some(Rect { x: r.x - x, y: r.y - y, ..r });
        }
        let s = &b.style;
        let line = s.line_px().unwrap_or_else(|| self.fonts.face(&s.font).line(s.font.size));
        Some(Rect { x: s.border(3) + s.padding[3].or0(b.w), y: s.border(0) + s.padding[0].or0(b.w), width: 1.0, height: line })
    }
    /// Brings what has just got the focus into view: the caret where long texts are written, else the element.
    pub fn reveal_focus(&mut self, n: NodeId) -> Vec<NodeId> {
        let caret = self.caret_place(n);
        self.reveal_part(n, caret, Show::Focus(f32::MAX), Show::Focus(32.0))
    }

    /// Default action of a click. Returns a control whose `input`/`change` events should fire.
    pub fn activate(&mut self, n: NodeId, new_tab: bool) -> Option<NodeId> {
        let hit = self.dom.closest(n, |e| matches!(e.tag.as_str(), "a" | "area" | "button" | "input" | "label" | "summary" | "select" | "textarea"))?;
        let e = self.dom.el(hit).unwrap();
        let ty = e.attr("type").unwrap_or("").to_ascii_lowercase();
        if self.dom.disabled(hit) {
            return None;
        }
        match (e.tag.as_str(), ty.as_str()) {
            ("a" | "area", _) => {
                let (a, u) = self.link_at(hit)?;
                // Files of other sites are only saved if those want it, so such a link is an ordinary one.
                let file = ["http:", "https:", "blob:", "file:"].iter().any(|s| u.starts_with(s)) && net::origin_of(&u) == self.origin() && self.may_load(&u);
                let save = self.dom.attr(a, "download").filter(|_| file || u.starts_with("data:")).map(str::to_string);
                if save.is_some() {
                    // One click may be about several files, but not about any number.
                    if self.saves.len() < 50 {
                        let mut req = Request { save, from: self.initiator(), ..Request::get(&u, "*/*") };
                        req.headers.push(("Referer".into(), crate::web::referrer_for(&self.url, &u)));
                        self.saves.push(req);
                    }
                    return None;
                }
                let blank = self.dom.attr(a, "target") == Some("_blank");
                let target = self.dom.attr(a, "target").map(str::to_string);
                self.navigate(&u, new_tab || blank);
                if let Some(n) = &mut self.nav {
                    n.target = target;
                }
            }
            ("input", "checkbox") => {
                let v = !self.dom.is_checked(hit);
                self.dom.el_mut(hit).unwrap().checked = Some(v);
                self.dom.state_changed(hit);
                return Some(hit);
            }
            ("input", "radio") => {
                self.set_checked(hit, true);
                return Some(hit);
            }
            ("input", "submit" | "image") | ("button", "" | "submit") => {
                if let Some(f) = self.form_of(hit) {
                    self.submit(f, Some(hit));
                }
            }
            ("input", "reset") | ("button", "reset") => {
                let f = self.form_of(hit)?;
                self.reset(f);
            }
            ("label", _) => {
                let t = match e.attr("for") {
                    Some(id) => self.dom.find_id(DOCUMENT, id),
                    None => self.dom.descendants(hit).into_iter().find(|&c| matches!(self.dom.tag(c), "input" | "select" | "textarea" | "button")),
                }?;
                if t != n && !self.dom.contains(t, n) {
                    if self.dom.is_text_input(t) {
                        self.focus(Some(t));
                    } else {
                        return self.activate(t, false);
                    }
                }
            }
            ("summary", _) => {
                let d = self.dom.parent(hit).filter(|&p| self.dom.tag(p) == "details")?;
                if self.dom.attr(d, "open").is_some() {
                    self.dom.remove_attr(d, "open");
                } else {
                    self.dom.set_attr(d, "open", "");
                }
            }
            _ => {}
        }
        None
    }

    /// Sets checkedness; checking a radio button clears the rest of its group.
    pub fn set_checked(&mut self, n: NodeId, v: bool) {
        let radio = |d: &Dom, o: NodeId| d.tag(o) == "input" && d.attr(o, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio"));
        if v && radio(&self.dom, n) {
            let (name, form) = (self.dom.attr(n, "name").unwrap_or("").to_string(), self.form_of(n));
            for o in self.dom.descendants(self.dom.root_of(n)) {
                if !name.is_empty() && radio(&self.dom, o) && self.dom.attr(o, "name") == Some(&name) && self.form_of(o) == form {
                    self.dom.el_mut(o).unwrap().checked = Some(false);
                    self.dom.state_changed(o);
                }
            }
        }
        if let Some(e) = self.dom.el_mut(n) {
            e.checked = Some(v);
            self.dom.state_changed(n);
        }
    }

    pub fn set_value(&mut self, n: NodeId, v: String) {
        if let Some(e) = self.dom.el_mut(n).filter(|e| e.value.as_ref() != Some(&v)) {
            e.value = Some(v);
            self.dom.state_changed(n);
        }
    }

    /// Edits the focused text field. Returns true when its value changed.
    pub fn edit(&mut self, insert: &str, back: usize, forward: usize) -> bool {
        let Some(n) = self.dom.focused.filter(|&n| self.dom.is_text_input(n)) else { return false };
        let mut v: Vec<char> = self.dom.value_of(n).chars().collect();
        let (c, o) = (self.caret.min(v.len()), self.anchor.min(v.len()));
        // A selection is replaced as a whole.
        let (a, b) = if c != o { (c.min(o), c.max(o)) } else { (c.saturating_sub(back), (c + forward).min(v.len())) };
        if a == b && insert.is_empty() {
            return false;
        }
        let max = self.dom.attr(n, "maxlength").and_then(|m| m.parse::<usize>().ok()).unwrap_or(usize::MAX);
        let ins: Vec<char> = insert.chars().take(max.saturating_sub(v.len() - (b - a))).collect();
        self.move_caret(a + ins.len(), false);
        v.splice(a..b, ins);
        self.set_value(n, v.into_iter().collect());
        true
    }

    pub fn meta_refresh(&self) -> Option<(u32, String)> {
        for n in self.dom.descendants(DOCUMENT) {
            let Some(e) = self.dom.el(n).filter(|e| e.tag == "meta") else { continue };
            if !e.attr("http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("refresh")) {
                continue;
            }
            // Refreshes meant for script-less browsers live in <noscript>.
            let c = e.attr("content")?.trim_start();
            let (t, u) = c.split_once([';', ',']).unwrap_or((c, ""));
            // Whole seconds; without a number it is no refresh at all.
            let t = match t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len()) {
                0 if t.starts_with('.') => 0,
                0 => continue,
                n => t[..n].parse().unwrap_or(u32::MAX),
            };
            let i = u.to_ascii_lowercase().find("url=")?;
            return Some((t, self.resolve(u[i + 4..].trim().trim_matches(['"', '\'']))));
        }
        None
    }

    pub fn box_count(&mut self) -> (usize, usize) {
        fn go(b: &LBox) -> (usize, usize) {
            b.children.iter().map(|c| go(&c.b)).fold((1, b.texts.len()), |a, c| (a.0 + c.0, a.1 + c.1))
        }
        go(&self.update_layout().root)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn addresses_in_css() {
        let f = |s: &str| super::rebase_css(s, "http://a.b/c/d.css");
        assert_eq!(f("a{b:url(x.png)}c{d:url( '../y (1).png' )}"), "a{b:url(\"http://a.b/c/x.png\")}c{d:url(\"http://a.b/y%20(1).png\" )}");
        let same = "a{b:url(\"data:image/svg+xml,<a b='url(%23c)'/>\")}e{f:url(#g)}k{l:url(";
        assert_eq!(f(same), same);
    }

    use super::*;

    /// A 2×2 icon file with the given depth, palette and picture data.
    fn icon(bits: u8, data: &[u8]) -> Vec<u8> {
        let mut b = vec![0, 0, 1, 0, 1, 0, 2, 2, 0, 0, 1, 0, bits, 0];
        b.extend((40 + data.len() as u32).to_le_bytes());
        b.extend(22u32.to_le_bytes());
        for v in [40u32, 2, 4, 1 | (bits as u32) << 16, 0, 0, 0, 0, 0, 0] {
            b.extend(v.to_le_bytes());
        }
        b.extend(data);
        b
    }

    #[test]
    fn sizes_of_pictures() {
        let png = |w: u32, h: u32, claim: Option<u32>| {
            let mut b = std::io::Cursor::new(vec![]);
            image::RgbaImage::from_pixel(w, h, image::Rgba([200, 100, 50, 128])).write_to(&mut b, image::ImageFormat::Png).unwrap();
            let mut b = b.into_inner();
            if let Some(n) = claim {
                b[16..20].copy_from_slice(&n.to_be_bytes());
                b[20..24].copy_from_slice(&n.to_be_bytes());
                let crc = !b[12..29].iter().fold(!0u32, |c, v| (0..8).fold(c ^ *v as u32, |c, _| if c & 1 == 1 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 }));
                b[29..33].copy_from_slice(&crc.to_be_bytes());
            }
            b
        };
        let kept = AtomicUsize::new(0);
        let size = |b: &[u8]| decode_image(b, "image/png", &kept).map(|i| (i.w, i.h, i.pixels.as_ref().map_or((0, 0), |p| (p.width(), p.height()))));
        let one = decode_image(&png(3, 2, None), "", &kept).unwrap();
        let p = one.pixels.as_ref().unwrap().pixel(1, 1).unwrap();
        assert_eq!((one.w, one.h, p.red(), p.green(), p.blue(), p.alpha()), (3.0, 2.0, 100, 50, 25, 128));
        // A few bytes that claim to be a huge picture.
        assert_eq!((size(&png(1, 1, Some(60_000))), size(&png(1, 1, Some(9_000)))), (None, None));
        // Large pictures are kept smaller, more so when there are many.
        assert_eq!(size(&png(2400, 2000, None)), Some((2400.0, 2000.0, (1200, 1000))));
        assert_eq!(kept.load(Ordering::Relaxed), 1_200_006);
        kept.store(crate::limits::memory() as usize / 16, Ordering::Relaxed);
        assert_eq!(size(&png(1200, 1000, None)), Some((1200.0, 1000.0, (300, 250))));
        assert_eq!(*Decoding::gate().0.lock().unwrap(), 0);
    }

    #[test]
    fn windows_icons() {
        // Rows are stored bottom up; two colors, red hidden by the mask at the top left.
        let one = icon(1, &[0, 0, 255, 0, 255, 0, 0, 0, 0x40, 0, 0, 0, 0x80, 0, 0, 0, 0, 0, 0, 0, 0x40, 0, 0, 0]);
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        let (w, h, pixels, _) = decode_icon(&one).unwrap();
        assert_eq!((w, h, pixels), (2, 2, [blue, [255, 0, 0, 0], red, blue].concat()));
        // 32 bits without alpha: the mask decides.
        let full = icon(32, &[[1, 2, 3, 0].repeat(4), vec![0; 4], vec![0x80, 0, 0, 0]].concat());
        assert_eq!(decode_icon(&full).unwrap().2, [vec![3, 2, 1, 0], [3, 2, 1, 255].repeat(3)].concat());
        assert!(decode_icon(&one[..50]).is_none());
    }
}

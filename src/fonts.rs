//! System fonts and those of a page: CSS family lookup, lazily loaded faces, fallback
//! by script, cached advances and glyph rasters.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex};

use crate::css::FontRule;
use crate::style::FontSpec;
use crate::ttf::{Font, ICONS};

const DIR: &str = "C:\\Windows\\Fonts\\";
/// name, regular, bold, italic, bold-italic
const FAMILIES: &[(&str, [&str; 4])] = &[
    ("times new roman", ["times.ttf", "timesbd.ttf", "timesi.ttf", "timesbi.ttf"]),
    ("arial", ["arial.ttf", "arialbd.ttf", "ariali.ttf", "arialbi.ttf"]),
    ("consolas", ["consola.ttf", "consolab.ttf", "consolai.ttf", "consolaz.ttf"]),
    ("segoe ui", ["segoeui.ttf", "segoeuib.ttf", "segoeuii.ttf", "segoeuiz.ttf"]),
    ("georgia", ["georgia.ttf", "georgiab.ttf", "georgiai.ttf", "georgiaz.ttf"]),
    ("verdana", ["verdana.ttf", "verdanab.ttf", "verdanai.ttf", "verdanaz.ttf"]),
    ("tahoma", ["tahoma.ttf", "tahomabd.ttf", "tahoma.ttf", "tahomabd.ttf"]),
    ("trebuchet ms", ["trebuc.ttf", "trebucbd.ttf", "trebucit.ttf", "trebucbi.ttf"]),
    ("courier new", ["cour.ttf", "courbd.ttf", "couri.ttf", "courbi.ttf"]),
    ("calibri", ["calibri.ttf", "calibrib.ttf", "calibrii.ttf", "calibriz.ttf"]),
    ("cambria", ["cambria.ttc", "cambriab.ttf", "cambriai.ttf", "cambriaz.ttf"]),
    ("candara", ["candara.ttf", "candarab.ttf", "candarai.ttf", "candaraz.ttf"]),
    ("impact", ["impact.ttf", "impact.ttf", "impact.ttf", "impact.ttf"]),
    ("comic sans ms", ["comic.ttf", "comicbd.ttf", "comici.ttf", "comicz.ttf"]),
    ("lucida console", ["lucon.ttf", "lucon.ttf", "lucon.ttf", "lucon.ttf"]),
    ("segoe ui semibold", ["seguisb.ttf", "segoeuib.ttf", "seguisbi.ttf", "segoeuiz.ttf"]),
    ("segoe ui light", ["segoeuil.ttf", "segoeuib.ttf", "seguili.ttf", "segoeuiz.ttf"]),
    // Script fallbacks, addressed by index below.
    ("#symbol", ["seguisym.ttf"; 4]),
    ("#emoji", ["seguiemj.ttf"; 4]),
    ("#cjk", ["msyh.ttc"; 4]),
    ("#kana", ["YuGothM.ttc"; 4]),
    ("#hangul", ["malgun.ttf"; 4]),
    ("#indic", ["Nirmala.ttc"; 4]),
    ("#thai", ["LeelawUI.ttf"; 4]),
];
pub const SERIF: u8 = 0;
pub const SANS: u8 = 1;
pub const MONO: u8 = 2;
pub const UI: u8 = 3;
const SYMBOL: u8 = 17;
const EMOJI: u8 = 18;

/// Identifiers from here on are lists that name families only a page may have.
const LISTS: u16 = 64;
struct List {
    css: String,
    names: Vec<String>,
    /// The installed family that ends the list.
    base: u8,
}
thread_local!(static FAMILY_LISTS: RefCell<(HashMap<String, u16>, Vec<Rc<List>>)> = Default::default());

fn list(id: u16) -> Option<Rc<List>> {
    FAMILY_LISTS.with(|l| l.borrow().1.get(id.checked_sub(LISTS)? as usize).cloned())
}

/// Resolves a CSS `font-family` list.
pub fn family_id(css: &str) -> u16 {
    if let Some(id) = FAMILY_LISTS.with(|l| l.borrow().0.get(css).copied()) {
        return id;
    }
    let mut names = vec![];
    let mut base = SERIF;
    for f in css.split(',') {
        let f = crate::css::family_name(f);
        match system_family(&f) {
            Some(id) => {
                base = id;
                break;
            }
            None => names.push(f),
        }
    }
    FAMILY_LISTS.with(|l| {
        let (ids, lists) = &mut *l.borrow_mut();
        let id = if names.is_empty() || lists.len() > 60_000 {
            base as u16
        } else {
            lists.push(Rc::new(List { css: css.trim().into(), names, base }));
            LISTS + lists.len() as u16 - 1
        };
        ids.insert(css.into(), id);
        id
    })
}

/// An installed family by its name in lower case.
fn system_family(f: &str) -> Option<u8> {
    Some(match f {
        "serif" | "ui-serif" | "times" => SERIF,
        "sans-serif" | "helvetica" | "ui-rounded" => SANS,
        "monospace" | "ui-monospace" => MONO,
        "courier" => 8,
        "system-ui" | "ui-sans-serif" | "segoe ui variable" | "segoe ui variable text" => UI,
        "cambria math" => 10,
        _ => FAMILIES[..SYMBOL as usize].iter().position(|(n, _)| *n == f)? as u8,
    })
}

pub struct Face {
    font: Font,
    /// Per-em ascent / descent (positive) / line gap.
    pub ascent: f32,
    pub descent: f32,
    pub gap: f32,
    /// NaN where the font has no glyph.
    ascii: [f32; 128],
    /// Belongs to the page rather than the system.
    web: bool,
}

impl Face {
    /// Ascent, descent and line gap of text of this size, in whole pixels as in other browsers.
    pub fn metrics(&self, size: f32) -> [f32; 3] {
        [self.ascent, self.descent, self.gap].map(|v| (v * size).round())
    }
    /// How wide a character is on average, for the size of fields.
    pub fn average(&self, size: f32) -> f32 {
        let x = Some(self.ascii[b'x' as usize]).filter(|v| *v > 0.0).unwrap_or(0.5) * size;
        x.max(x.round())
    }
    /// Width of a text field for so many characters: their average width, and room for the widest one.
    pub fn field(&self, size: f32, chars: f32) -> f32 {
        let average = self.average(size);
        (average * chars + ((self.font.widest / self.font.upem * size).round() - average).max(0.0)).ceil()
    }
    /// How high a line of this text is by itself.
    pub fn line(&self, size: f32) -> f32 {
        self.metrics(size).iter().sum()
    }
}

pub type Spec = FontSpec;

#[derive(Clone)]
pub struct Glyph {
    /// Bitmap offset from the pen (baseline) position.
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub h: usize,
    /// Coverage, or premultiplied RGBA for `color` glyphs.
    pub bitmap: Rc<[u8]>,
    pub color: bool,
}

/// What a page asks of a variable font apart from weight and slant.
#[derive(Clone, PartialEq)]
pub struct Axes {
    /// Percent of the normal width.
    pub width: f32,
    pub set: Vec<([u8; 4], f32)>,
}
static AXES: Mutex<Vec<Axes>> = Mutex::new(Vec::new());

pub fn axes(id: u16) -> Axes {
    AXES.lock().unwrap().get((id as usize).wrapping_sub(1)).cloned().unwrap_or(Axes { width: 100.0, set: vec![] })
}
/// The number of the settings `id` after a change; 0 stands for the usual ones.
pub fn with_axes(id: u16, change: impl Fn(&mut Axes)) -> u16 {
    let mut a = axes(id);
    change(&mut a);
    if a.width == 100.0 && a.set.is_empty() {
        return 0;
    }
    let mut all = AXES.lock().unwrap();
    if let Some(i) = all.iter().position(|x| *x == a) {
        return i as u16 + 1;
    }
    // Animated settings would never end.
    if all.len() >= 4000 {
        return 0;
    }
    all.push(a);
    all.len() as u16
}

/// Installed: family and style. Of a page: file number from `WEB` on, weight and drawing
/// flags, settings.
pub type FaceId = (u16, u16, u16);
const WEB: u16 = 256;
const BOLD: u16 = 0x4000;
const SLANT: u16 = 0x8000;

/// Family, weight, slant and settings.
type Wish = (u16, u16, bool, u16);

/// A font file of the page.
enum File {
    Wanted,
    Loading,
    Ready(Arc<Font>),
    Failed,
}

/// How far a `@font-face` rule got.
#[derive(Clone, Copy, PartialEq)]
pub enum Status {
    Unloaded,
    Loading,
    Loaded,
    Error,
}

pub struct FontSet {
    faces: RefCell<HashMap<FaceId, Option<Arc<Face>>>>,
    glyphs: RefCell<HashMap<(FaceId, u32, u16, u8), Glyph>>,
    boost: std::cell::OnceCell<[u8; 256]>,
    rules: RefCell<Vec<FontRule>>,
    files: RefCell<Vec<(String, File)>>,
    /// Rules of the page that apply to a specification, best first.
    matched: RefCell<HashMap<(u16, u16, bool), Rc<[usize]>>>,
    /// Faces chosen for characters.
    picked: RefCell<HashMap<(Wish, char), (FaceId, Arc<Face>)>>,
    primary: RefCell<HashMap<Wish, (FaceId, Arc<Face>)>>,
    /// Set when some file has to be fetched.
    wanted: Cell<bool>,
}

fn load(file: &str) -> Option<Face> {
    Some(face_of(Font::open(std::fs::read(format!("{DIR}{file}")).ok()?)?, false))
}

fn face_of(font: Font, web: bool) -> Face {
    let (ascent, descent, gap) = font.line;
    let mut ascii = [0.0; 128];
    for (i, a) in ascii.iter_mut().enumerate().skip(32) {
        let g = font.glyph(i as u8 as char);
        *a = if web && g == 0 { f32::NAN } else { font.advance(g) };
    }
    let k = font.upem;
    Face { font, ascent: ascent / k, descent: descent / k, gap: gap / k, ascii, web }
}

/// Characters shown in color without a variation selector.
fn emoji(c: u32) -> bool {
    matches!(c, 0x1f000..=0x1faff | 0x231a | 0x231b | 0x23e9..=0x23ec | 0x23f0 | 0x23f3 | 0x25fd | 0x25fe | 0x2614 | 0x2615 | 0x2648..=0x2653 | 0x267f | 0x2693 | 0x26a1 | 0x26aa | 0x26ab | 0x26bd | 0x26be
        | 0x26c4 | 0x26c5 | 0x26ce | 0x26d4 | 0x26ea | 0x26f2 | 0x26f3 | 0x26f5 | 0x26fa | 0x26fd | 0x2705 | 0x270a | 0x270b | 0x2728 | 0x274c | 0x274e | 0x2753..=0x2755 | 0x2757 | 0x2764
        | 0x2795..=0x2797 | 0x27b0 | 0x27bf | 0x2b1b | 0x2b1c | 0x2b50 | 0x2b55)
}

impl FontSet {
    pub fn load_system() -> Self {
        Self {
            faces: Default::default(),
            glyphs: Default::default(),
            boost: Default::default(),
            rules: Default::default(),
            files: Default::default(),
            matched: Default::default(),
            picked: Default::default(),
            primary: Default::default(),
            wanted: Default::default(),
        }
    }

    fn face_by_id(&self, id: FaceId) -> Option<Arc<Face>> {
        if let Some(f) = self.faces.borrow().get(&id) {
            return f.clone();
        }
        let f = if id.0 >= WEB {
            match self.files.borrow().get((id.0 - WEB) as usize) {
                Some((_, File::Ready(f))) => {
                    let a = axes(id.2);
                    let mut f = f.instance((id.1 & 0x3fff) as f32, id.1 & SLANT != 0, a.width, &a.set);
                    (f.bold, f.slant) = (id.1 & BOLD != 0, id.1 & SLANT != 0);
                    Some(Arc::new(face_of(f, true)))
                }
                _ => return None,
            }
        } else {
            // Parsed faces are large and shared by all tabs.
            static FACES: LazyLock<Mutex<HashMap<FaceId, Option<Arc<Face>>>>> = LazyLock::new(Default::default);
            FACES.lock().unwrap().entry(id).or_insert_with(|| load(FAMILIES[id.0 as usize].1[id.1 as usize]).map(Arc::new)).clone()
        };
        self.faces.borrow_mut().insert(id, f.clone());
        f
    }

    // ── fonts of the page ──

    /// Installs the page's `@font-face` rules; true when they changed.
    pub fn set_rules(&self, rules: Vec<FontRule>) -> bool {
        if *self.rules.borrow() == rules {
            return false;
        }
        *self.rules.borrow_mut() = rules;
        self.forget();
        true
    }
    fn forget(&self) {
        self.matched.borrow_mut().clear();
        self.picked.borrow_mut().clear();
        self.primary.borrow_mut().clear();
    }

    /// Addresses of files that text asked for since the last call.
    pub fn take_wanted(&self) -> Vec<String> {
        if !self.wanted.take() {
            return vec![];
        }
        let mut files = self.files.borrow_mut();
        files.iter_mut().filter(|f| matches!(f.1, File::Wanted)).map(|f| { f.1 = File::Loading; f.0.clone() }).collect()
    }

    pub fn loaded(&self, url: &str, font: Option<Arc<Font>>) {
        if let Some(f) = self.files.borrow_mut().iter_mut().find(|f| f.0 == url) {
            f.1 = font.map_or(File::Failed, File::Ready);
        }
        self.forget();
    }

    pub fn busy(&self) -> bool {
        self.files.borrow().iter().any(|f| matches!(f.1, File::Wanted | File::Loading))
    }

    /// The rules with how far each is.
    pub fn list(&self) -> Vec<(FontRule, Status)> {
        let files = self.files.borrow();
        let of = |r: &FontRule| {
            for s in &r.src {
                match files.iter().find(|f| f.0 == *s) {
                    _ if s.starts_with("local:") => if system_family(&s[6..]).is_some() { return Status::Loaded },
                    None => return Status::Unloaded,
                    Some((_, File::Failed)) => {}
                    Some((_, File::Ready(_))) => return Status::Loaded,
                    Some(_) => return Status::Loading,
                }
            }
            Status::Error
        };
        self.rules.borrow().iter().map(|r| (r.clone(), of(r))).collect()
    }

    /// Asks for the files needed to show `text`; returns the rules involved.
    pub fn request(&self, s: &FontSpec, text: &str) -> Vec<usize> {
        let rules = self.rules.borrow();
        let v: Vec<usize> = self.matching(s).iter().copied().filter(|r| text.chars().any(|c| covers(&rules[*r], c))).collect();
        for r in &v {
            self.web_face(&rules[*r], s);
        }
        v
    }

    /// Rules for the families of a list in order, each family's best style and weight only.
    fn matching(&self, s: &FontSpec) -> Rc<[usize]> {
        let key = (s.family, s.weight, s.italic);
        if let Some(m) = self.matched.borrow().get(&key) {
            return m.clone();
        }
        let rules = self.rules.borrow();
        let mut v = vec![];
        for n in list(s.family).iter().flat_map(|l| &l.names) {
            // Lower is better: style first, then the distance in the preferred direction.
            let rank = |r: &FontRule| {
                let (w, (lo, hi)) = (s.weight as i32, (r.weight.0 as i32, r.weight.1 as i32));
                let d = match w {
                    _ if w >= lo && w <= hi => 0,
                    400..=500 if lo > w && lo <= 500 => lo - w,
                    ..=500 if hi < w => 1000 + w - hi,
                    ..=500 => 2000 + lo - w,
                    _ if lo > w => 1000 + lo - w,
                    _ => 2000 + w - hi,
                };
                d + if r.italic != s.italic { 10_000 } else { 0 }
            };
            let own = || rules.iter().enumerate().filter(|r| r.1.family == *n);
            if let Some(best) = own().map(|r| rank(r.1)).min() {
                v.extend(own().filter(|r| rank(r.1) == best).map(|r| r.0).rev());
            }
        }
        let v: Rc<[usize]> = v.into();
        self.matched.borrow_mut().insert(key, v.clone());
        v
    }

    /// The face of a rule when its file is there; asks for the file otherwise.
    fn web_face(&self, r: &FontRule, s: &FontSpec) -> Option<FaceId> {
        for src in &r.src {
            if let Some(n) = src.strip_prefix("local:") {
                match system_family(n) {
                    Some(f) => return Some((f as u16, Self::style_of(s), 0)),
                    None => continue,
                }
            }
            let mut files = self.files.borrow_mut();
            let i = files.iter().position(|f| f.0 == *src).unwrap_or_else(|| {
                files.push((src.clone(), File::Wanted));
                self.wanted.set(true);
                files.len() - 1
            });
            match &files[i].1 {
                File::Ready(f) => {
                    let w = s.weight.clamp(r.weight.0.max(1), r.weight.1.max(1));
                    let bold = s.weight >= 600 && w < 600;
                    let w = if f.varies() { w } else { 0 };
                    let axes = if f.flexible() || f.varies() { s.axes } else { 0 };
                    return Some((WEB + i as u16, w | if bold { BOLD } else { 0 } | if s.italic && !r.italic { SLANT } else { 0 }, axes));
                }
                File::Failed => {}
                _ => return None,
            }
        }
        None
    }

    fn style_of(s: &FontSpec) -> u16 {
        u16::from(s.weight >= 600) + 2 * u16::from(s.italic)
    }

    fn id_for(s: &FontSpec) -> FaceId {
        (list(s.family).map_or(s.family, |l| l.base as u16), Self::style_of(s), 0)
    }

    fn system(&self, s: &FontSpec) -> (FaceId, Arc<Face>) {
        let id = Self::id_for(s);
        [id, (SANS as u16, 0, 0), (UI as u16, 0, 0)].into_iter().find_map(|i| Some((i, self.face_by_id(i)?))).expect("no usable system font in C:\\Windows\\Fonts")
    }

    /// The face that sets the line height: the first available one with a space.
    fn main_face(&self, s: &FontSpec) -> (FaceId, Arc<Face>) {
        if s.family < LISTS {
            return self.system(s);
        }
        let key = (s.family, s.weight, s.italic, s.axes);
        if let Some(f) = self.primary.borrow().get(&key) {
            return f.clone();
        }
        let rules = self.rules.borrow();
        let web = self.matching(s).iter().filter(|r| covers(&rules[**r], ' ')).find_map(|r| {
            let id = self.web_face(&rules[*r], s)?;
            Some((id, self.face_by_id(id)?))
        });
        let f = web.unwrap_or_else(|| self.system(s));
        self.primary.borrow_mut().insert(key, f.clone());
        f
    }

    pub fn face(&self, s: &FontSpec) -> Arc<Face> {
        self.main_face(s).1
    }

    /// Text with the words of icon fonts replaced by their pictures.
    pub fn spell(&self, s: &FontSpec, text: &str) -> Option<String> {
        if s.family < LISTS {
            return None;
        }
        self.face(s).font.spell(text)
    }

    /// Picks the face that has a glyph for `ch`.
    fn pick(&self, s: &FontSpec, ch: char) -> (FaceId, Arc<Face>) {
        if s.family < LISTS {
            return self.pick_system(s, ch);
        }
        let key = ((s.family, s.weight, s.italic, s.axes), ch);
        if let Some(f) = self.picked.borrow().get(&key) {
            return f.clone();
        }
        let rules = self.rules.borrow();
        let web = self.matching(s).iter().filter(|r| covers(&rules[**r], ch)).find_map(|r| {
            let id = self.web_face(&rules[*r], s)?;
            self.face_by_id(id).filter(|f| f.font.glyph(ch) != 0).map(|f| (id, f))
        });
        let f = web.unwrap_or_else(|| self.pick_system(s, ch));
        self.picked.borrow_mut().insert(key, f.clone());
        f
    }

    /// Picks an installed face, falling back by script.
    fn pick_system(&self, s: &FontSpec, ch: char) -> (FaceId, Arc<Face>) {
        let (id, base) = self.system(s);
        let c = ch as u32;
        if ch.is_ascii() || !emoji(c) && base.font.glyph(ch) != 0 {
            return (id, base);
        }
        let order: &[u8] = match c {
            0x1100..=0x11ff | 0xac00..=0xd7af | 0x3130..=0x318f => &[21],
            0x3040..=0x30ff => &[20, 19],
            0x2e80..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef | 0x20000..=0x3ffff => &[19, 20],
            0x0900..=0x0dff => &[22],
            0x0e00..=0x0eff => &[23],
            // Private characters mean something only in the font they were made for.
            0xe000..=0xf8ff | 0xf0000.. => &[],
            _ if emoji(c) => &[18, 17],
            _ => &[UI, SANS, 17, 18],
        };
        for &f in order {
            let fid = (f as u16, if f < SYMBOL { id.1 } else { 0 }, 0);
            if let Some(face) = self.face_by_id(fid) {
                if face.font.glyph(ch) != 0 {
                    return (fid, face);
                }
            }
        }
        (id, base)
    }

    /// The face that draws a character.
    pub fn which(&self, s: &FontSpec, ch: char) -> FaceId {
        self.pick(s, ch).0
    }

    pub fn advance(&self, s: &FontSpec, face: &Face, ch: char) -> f32 {
        if (ch as u32) < 128 && (face.web || s.family < LISTS) {
            let a = face.ascii[ch as usize];
            if !a.is_nan() {
                return a * s.size;
            }
        }
        if is_zero_width(ch) {
            return 0.0;
        }
        let (_, f) = self.pick(s, ch);
        f.font.advance(f.font.glyph(ch)) * s.size
    }

    pub fn measure(&self, text: &str, s: &FontSpec, spacing: f32) -> f32 {
        let face = self.face(s);
        text.chars().map(|c| self.advance(s, &face, c) + spacing).sum()
    }

    /// Adds the outline of a character to a path; `fine` tells how much larger it will be drawn.
    pub fn outline(&self, s: &FontSpec, ch: char, x: f32, y: f32, fine: f32, pb: &mut tiny_skia::PathBuilder) {
        if is_zero_width(ch) || ch.is_whitespace() {
            return;
        }
        let (_, face) = self.pick(s, ch);
        let mut at = None;
        for (a, b) in face.font.lines(face.font.glyph(ch), s.size * fine) {
            if at != Some(a) {
                if at.is_some() {
                    pb.close();
                }
                pb.move_to(x + a.0 / fine, y + a.1 / fine);
            }
            pb.line_to(x + b.0 / fine, y + b.1 / fine);
            at = Some(b);
        }
        if at.is_some() {
            pb.close();
        }
    }

    /// Coverage bitmap at a device pixel size, shifted right by `sub`/3 of a pixel.
    pub fn glyph(&self, s: &FontSpec, ch: char, sub: u8) -> Option<Glyph> {
        if is_zero_width(ch) {
            return None;
        }
        let (id, face) = self.pick(s, ch);
        let q = (s.size * 4.0).round().clamp(4.0, 4000.0) as u16;
        let key = (id, ch as u32, q, sub);
        if let Some(g) = self.glyphs.borrow().get(&key) {
            return Some(g.clone());
        }
        let (font, px, shift) = (&face.font, q as f32 / 4.0, sub as f32 / 3.0);
        let gid = font.glyph(ch);
        let layers = if id.0 == EMOJI as u16 { font.layers(gid) } else { vec![] };
        let g = if layers.is_empty() {
            let r = font.raster(gid, px, shift);
            // Slight contrast boost: unhinted greyscale text otherwise looks thin.
            let boost = self.boost.get_or_init(|| std::array::from_fn(|i| ((i as f32 / 255.0).powf(0.8) * 255.0 + 0.5) as u8));
            Glyph { x: r.x, y: r.y, w: r.w, h: r.h, bitmap: r.cover.iter().map(|c| boost[*c as usize]).collect(), color: false }
        } else {
            let parts: Vec<_> = layers.iter().map(|(g, c)| (font.raster(*g, px, shift), c.unwrap_or([0, 0, 0, 255]))).filter(|p| p.0.w > 0).collect();
            let (x, y) = (parts.iter().map(|p| p.0.x).min().unwrap_or(0), parts.iter().map(|p| p.0.y).min().unwrap_or(0));
            let w = parts.iter().map(|p| (p.0.x - x) as usize + p.0.w).max().unwrap_or(0);
            let h = parts.iter().map(|p| (p.0.y - y) as usize + p.0.h).max().unwrap_or(0);
            let mut out = vec![0u8; w * h * 4];
            for (r, c) in &parts {
                for (i, v) in r.cover.iter().enumerate().filter(|v| *v.1 > 0) {
                    let at = ((i / r.w + (r.y - y) as usize) * w + i % r.w + (r.x - x) as usize) * 4;
                    let a = *v as u32 * c[3] as u32 / 255;
                    for (k, o) in out[at..at + 4].iter_mut().enumerate() {
                        let s = if k == 3 { 255 } else { c[k] as u32 };
                        *o = (s * a / 255 + *o as u32 * (255 - a) / 255).min(255) as u8;
                    }
                }
            }
            Glyph { x, y, w, h, bitmap: Rc::from(out), color: true }
        };
        let mut c = self.glyphs.borrow_mut();
        if c.len() > 6000 {
            c.clear();
        }
        c.insert(key, g.clone());
        Some(g)
    }

    /// Helper for browser chrome text.
    pub fn measure_text(&self, text: &str, size: f32, bold: bool, mono: bool) -> f32 {
        self.measure(text, &ui_spec(size, bold, mono), 0.0)
    }
    /// Position of every character in a line, and its end.
    pub fn offsets(&self, text: &[char], size: f32, bold: bool, mono: bool) -> Vec<f32> {
        let s = ui_spec(size, bold, mono);
        let (face, mut x) = (self.face(&s), 0.0);
        let mut v = Vec::with_capacity(text.len() + 1);
        v.push(0.0);
        v.extend(text.iter().map(|c| {
            x += self.advance(&s, &face, *c);
            x
        }));
        v
    }
    /// The part of `text` that fits into `max` with an ellipsis after it, or `None` when all of
    /// it fits. Never looks further than that: pages may give endless names.
    pub fn cut(&self, text: &str, size: f32, bold: bool, mono: bool, max: f32) -> Option<usize> {
        let s = ui_spec(size, bold, mono);
        let (face, mut x, mut keep) = (self.face(&s), 0.0, 0);
        for (i, c) in text.char_indices() {
            x += self.advance(&s, &face, c);
            if x > max {
                return Some(keep);
            }
            if x + size * 0.8 <= max {
                keep = i + c.len_utf8();
            }
        }
        None
    }
}

pub fn ui_spec(size: f32, bold: bool, mono: bool) -> FontSpec {
    FontSpec { family: if mono { MONO } else { UI } as u16, size, weight: if bold { 700 } else { 400 }, italic: false, axes: 0 }
}

pub fn is_zero_width(c: char) -> bool {
    matches!(c as u32, 0xad | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x2064 | 0xfe00..=0xfe0f | 0xfeff | 0x1f3fb..=0x1f3ff | 0..=0x1f)
}

fn covers(r: &FontRule, c: char) -> bool {
    let c = c as u32;
    r.ranges.is_empty() || c >= ICONS || r.ranges.iter().any(|x| c >= x.0 && c <= x.1)
}

/// CSS name of a resolved family.
pub fn family_name(id: u16) -> String {
    if let Some(l) = list(id) {
        return l.css.clone();
    }
    let n = FAMILIES[id as usize].0;
    if n.contains(' ') { format!("\"{n}\"") } else { n.into() }
}

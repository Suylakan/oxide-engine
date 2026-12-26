//! Printing: the document once more with the rules for paper, cut into sheets.
//! Nothing of what the screen shows changes.

use std::path::PathBuf;

use super::*;
use crate::css::{Color, LenCtx, PageRule};
use crate::layout::{layout_for_paper, paginate};
use crate::limits::SHEETS;
use crate::fonts::ui_spec;
use crate::js::date;
use crate::paint::{Clip, draw_text_in, paint_part, write_page};
use crate::pdf::Pdf;
use crate::style::Style;
use crate::win::Printer;

/// A sheet of paper and the room at its edges (top, right, bottom, left), in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    pub w: f32,
    pub h: f32,
    pub margin: [f32; 4],
}

/// Where the sheets go.
pub enum Output {
    Printer(Printer),
    Pdf(PathBuf),
}

/// Makes the picture of a frame, for its node, its size and the dots of a CSS pixel.
pub type Frames<'a> = &'a mut dyn FnMut(NodeId, (f32, f32), f32) -> Option<Pixmap>;

/// A document on paper.
pub struct Sheets {
    pub paper: Paper,
    pub count: usize,
    /// How much of the document fits on a sheet, and how large it is there.
    pub area: (f32, f32),
    pub zoom: f32,
    styles: Styles,
    tree: LayoutTree,
    cache: RefCell<ScaleCache>,
    /// Date, title and address for the edges of the sheets.
    pub notes: Option<[String; 3]>,
}

const MM: f32 = 96.0 / 25.4;
/// How far a page that is too wide may be made smaller.
const SHRINK: f32 = 1.5;
/// Dots per inch for printers; more only costs time.
const DOTS: f32 = 300.0;
/// Size of the text at the edges of a sheet.
const SMALL: f32 = 10.5;

fn too_long() -> String {
    format!("belge {SHEETS} sayfadan uzun")
}
fn sheet_size(name: &str) -> Option<(f32, f32)> {
    let (w, h) = match name {
        "a5" => (148.0, 210.0),
        "a4" => (210.0, 297.0),
        "a3" => (297.0, 420.0),
        "b5" => (176.0, 250.0),
        "b4" => (250.0, 353.0),
        "jis-b5" => (182.0, 257.0),
        "jis-b4" => (257.0, 364.0),
        "letter" => (215.9, 279.4),
        "legal" => (215.9, 355.6),
        "ledger" => (279.4, 431.8),
        _ => return None,
    };
    Some((w * MM, h * MM))
}

impl Paper {
    pub fn new(w: f32, h: f32) -> Paper {
        Paper { w, h, margin: [10.0 * MM; 4] }
    }
    pub fn a4() -> Paper {
        Paper::new(210.0 * MM, 297.0 * MM)
    }
    fn len(v: &str, of: f32) -> Option<f32> {
        let c = LenCtx { font: 16.0, root_font: 16.0, vw: of, vh: of };
        parse_len(v, &c)?.resolve(of).filter(|v| v.is_finite())
    }
    fn size(&mut self, v: &str) -> Option<()> {
        let words: Vec<&str> = v.split_whitespace().collect();
        let turn = words.iter().find(|w| matches!(**w, "portrait" | "landscape"));
        let rest: Vec<&str> = words.iter().filter(|w| !matches!(**w, "portrait" | "landscape")).copied().collect();
        let (mut w, mut h) = match rest[..] {
            [] if turn.is_some() => (self.w, self.h),
            [n] if sheet_size(n).is_some() => sheet_size(n)?,
            [a] if turn.is_none() => (Self::len(a, 0.0)?, Self::len(a, 0.0)?),
            [a, b] if turn.is_none() => (Self::len(a, 0.0)?, Self::len(b, 0.0)?),
            _ => return None,
        };
        if turn.is_some_and(|t| (*t == "landscape") != (w > h)) {
            (w, h) = (h, w);
        }
        (w > 10.0 && h > 10.0 && w < 20_000.0 && h < 20_000.0).then(|| (self.w, self.h) = (w, h))
    }
    /// The paper that the page asks for instead of this one.
    fn ruled(mut self, rules: &[&PageRule]) -> Paper {
        let decls: Vec<&(String, String)> = rules.iter().flat_map(|r| &r.decls).collect();
        decls.iter().filter(|d| d.0 == "size").for_each(|d| _ = self.size(&d.1));
        for (k, v) in decls {
            let of = |i: usize| if i % 2 == 0 { self.h } else { self.w };
            let side = ["margin-top", "margin-right", "margin-bottom", "margin-left"].iter().position(|n| n == k);
            if let Some(i) = side {
                self.margin[i] = Self::len(v, of(i)).unwrap_or(self.margin[i]);
            } else if k == "margin" {
                let l: Vec<&str> = v.split_whitespace().collect();
                let pick = |i: usize| l.get(i).or(if i == 3 { l.get(1) } else { l.get(i % 2) }).or(l.first()).and_then(|v| Self::len(v, of(i)));
                if let [Some(a), Some(b), Some(c), Some(d)] = [0, 1, 2, 3].map(pick) {
                    self.margin = [a, b, c, d];
                }
            }
        }
        if self.margin[1] + self.margin[3] > self.w - 10.0 || self.margin[0] + self.margin[2] > self.h - 10.0 {
            self.margin = [0.0; 4];
        }
        self
    }
}

/// Text that would be too light on white paper becomes darker.
fn ink(c: Color) -> Color {
    let far = |v: u8| (255 - v as i32) * (255 - v as i32);
    if far(c.r) + far(c.g) + far(c.b) > 65025 {
        return c;
    }
    if (c.r, c.g, c.b) == (255, 255, 255) {
        return Color { r: 0xab, g: 0xab, b: 0xab, ..c };
    }
    let v = c.r.max(c.g).max(c.b) as f32 / 255.0;
    let k = ((v - 0.33) / v).max(0.0);
    let f = |x: u8| (x as f32 * k).round() as u8;
    Color { r: f(c.r), g: f(c.g), b: f(c.b), ..c }
}

/// Styles as they are on paper. Without `colors` most grounds are left out to save ink.
fn on_paper(styles: &mut Styles, colors: bool) {
    // The old ones are kept so that no address comes twice.
    let mut known: HashMap<*const Style, (Rc<Style>, Rc<Style>)> = HashMap::new();
    let mut change = |r: &mut Rc<Style>| {
        let e = known.entry(Rc::as_ptr(r)).or_insert_with(|| {
            let mut s = (**r).clone();
            if s.position == Position::Sticky {
                (s.position, s.inset) = (Position::Relative, [const { Len::Auto }; 4]);
            }
            if !colors && !s.exact && !s.bg_clip_text {
                if s.background.a > 0 || s.bg_layers.iter().any(|l| !l.is_blank()) {
                    s.background = Color::WHITE;
                }
                s.bg_layers.clear();
                s.color = ink(s.color);
            }
            (r.clone(), if s == **r { r.clone() } else { Rc::new(s) })
        });
        *r = e.1.clone();
    };
    styles.map.iter_mut().flatten().for_each(&mut change);
    styles.before.values_mut().chain(styles.after.values_mut()).for_each(&mut change);
}

impl Doc {
    /// The paper this document wants, if that of the printer is `base`.
    pub fn paper(&mut self, base: Paper) -> Paper {
        self.update_styles();
        let env = MediaEnv { width: base.w, height: base.h, dark: false, print: true, ..self.media_env() };
        let all = self.sheets.iter().filter(|s| s.0 == DOCUMENT && media_matches(&s.2, &env));
        let rules: Vec<&PageRule> = all.flat_map(|s| &s.1.pages).filter(|r| r.media.iter().all(|m| media_matches(m, &env))).collect();
        base.ruled(&rules)
    }

    /// Lays the document out for paper.
    pub fn on_paper(&mut self, base: Paper, colors: bool) -> Sheets {
        let paper = self.paper(base);
        let mut p = self.lay_out(paper, colors, SHRINK);
        (p.tree, p.count) = paginate(&p.tree, p.area.1);
        p.count = p.count.min(SHEETS + 1);
        p
    }
    /// The document as a single piece. `shrink`: how far it may be made smaller to fit.
    fn lay_out(&mut self, paper: Paper, colors: bool, shrink: f32) -> Sheets {
        self.update_styles();
        let (w, h) = (paper.w - paper.margin[1] - paper.margin[3], paper.h - paper.margin[0] - paper.margin[2]);
        let env = MediaEnv { width: w, height: h, scale: 1.0, dark: false, print: true, ..self.media_env() };
        let mut styles = compute_styles(&self.dom, &StyleSet::new(&self.sheets, env));
        self.motion.onto(&mut styles);
        on_paper(&mut styles, colors);
        // Pictures that only paper needs, such as those below the end of the screen.
        for s in styles.map.iter().flatten().chain(styles.before.values()).chain(styles.after.values()) {
            for l in &s.bg_layers {
                if let crate::style::BgImage::Url(u) = &l.image {
                    self.image(u);
                }
            }
        }
        let start = Instant::now();
        let lay = |doc: &mut Doc, k: f32| loop {
            let size = |u: &str| doc.image(u).map(|i| (i.w, i.h));
            let tree = layout_for_paper(&doc.dom, &styles, w * k, h * k, &doc.fonts, &size);
            doc.load_wanted();
            doc.load_fonts();
            let waits = |doc: &Doc| doc.images.borrow().values().any(|i| matches!(i, ImgState::Loading));
            if !waits(doc) || start.elapsed() > Duration::from_secs(10) {
                break tree;
            }
            while waits(doc) && start.elapsed() < Duration::from_secs(10) {
                doc.pump();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let mut tree = lay(self, 1.0);
        // What is too wide becomes smaller, within limits.
        let k = (tree.width / w).clamp(1.0, shrink);
        if k > 1.002 {
            tree = lay(self, k);
        }
        Sheets { paper, count: 1, area: (w * k, h * k), zoom: 1.0 / k, styles, tree, cache: Default::default(), notes: None }
    }

    /// What a frame of this size shows on paper.
    pub fn in_frame(&mut self, (w, h): (f32, f32), s: f32, colors: bool, frames: Frames) -> Option<Pixmap> {
        let (pw, ph) = ((w * s).round() as u32, (h * s).round() as u32);
        if pw == 0 || ph == 0 || pw as u64 * ph as u64 > 1 << 24 {
            return None;
        }
        let p = self.lay_out(Paper { w, h, margin: [0.0; 4] }, colors, 1.0);
        let mut pm = Pixmap::new(pw, ph)?;
        let old = self.set_frames(&p, s, frames);
        let at = ((p.tree.width - w).max(0.0).min(self.scroll.0), (p.tree.height - h).max(0.0).min(self.scroll.1));
        self.sheet_view(&p, at, true, |v| paint_part(&mut pm, v, s, 0.0, 0.0, Clip { x0: 0.0, y0: 0.0, x1: w, y1: h }));
        self.put_back(old);
        Some(pm)
    }
    /// Frames as they are on paper take the place of those on the screen. Returns these.
    fn set_frames(&mut self, p: &Sheets, s: f32, frames: Frames) -> HashMap<NodeId, Option<Pixmap>> {
        let mut old = HashMap::new();
        let mut todo = vec![&p.tree.root];
        while let Some(b) = todo.pop() {
            todo.extend(b.children.iter().map(|c| &c.b));
            let Some(n) = b.node.filter(|n| matches!(b.kind, Kind::Video) && !old.contains_key(n) && self.dom.tag(*n) != "video") else { continue };
            let e: [f32; 4] = std::array::from_fn(|i| b.style.border(i) + b.style.padding[i].or0(b.w).max(0.0));
            let new = frames(n, (b.w - e[1] - e[3], b.h - e[0] - e[2]), s);
            old.insert(n, self.canvases.remove(&n));
            self.canvases.extend(new.map(|pm| (n, pm)));
        }
        old
    }
    fn put_back(&mut self, old: HashMap<NodeId, Option<Pixmap>>) {
        for (n, pm) in old {
            self.canvases.remove(&n);
            self.canvases.extend(pm.map(|pm| (n, pm)));
        }
    }

    /// What a sheet shows, or a frame that is scrolled to `at`.
    fn sheet_view<R>(&self, p: &Sheets, at: (f32, f32), clear: bool, f: impl FnOnce(&View) -> R) -> R {
        let images = |u: &str| self.image(u);
        f(&View { dom: &self.dom, styles: &p.styles, tree: &p.tree, fonts: &self.fonts, images: &images, cache: &p.cache, canvases: &self.canvases, caret: None, field: (0, 0), scroll: at, viewport: p.area, clear, locked: true })
    }

    /// What stands at the edges of sheet `i`, and where its baseline begins.
    fn notes(&self, p: &Sheets, i: usize) -> Vec<(String, f32, f32)> {
        let Some([date, title, url]) = &p.notes else { return vec![] };
        let ([above, _, below, left], w) = (p.paper.margin, p.paper.w);
        let x = left.clamp(24.0, 48.0);
        let wide = |t: &str| self.fonts.measure_text(t, SMALL, false, false);
        let fit = |t: &str, room: f32| match self.fonts.cut(t, SMALL, false, false, room) {
            Some(n) => format!("{}…", &t[..n]),
            None => t.to_string(),
        };
        let mut out = vec![];
        if above >= 24.0 {
            let (y, title) = (above * 0.5 + 4.0, fit(title, w - 2.0 * (x + wide(date) + 16.0)));
            out.push((date.clone(), x, y));
            let at = (w - wide(&title)) * 0.5;
            out.push((title, at, y));
        }
        if below >= 24.0 {
            let (y, n) = (p.paper.h - below * 0.5 + 4.0, format!("{}/{}", i + 1, p.count));
            let end = w - x - wide(&n);
            out.push((fit(url, end - x - 16.0), x, y));
            out.push((n, end, y));
        }
        out
    }

    /// Rows of sheet `i` from `top` on, with `s` dots for a CSS pixel of the paper.
    pub fn strip(&self, p: &Sheets, i: usize, s: f32, top: u32, rows: u32) -> Option<Pixmap> {
        let mut pm = Pixmap::new((p.paper.w * s).round() as u32, rows)?;
        pm.fill(tiny_skia::Color::WHITE);
        let (k, dx, dy) = (s * p.zoom, p.paper.margin[3] * s, p.paper.margin[0] * s - top as f32);
        let part = Clip { x0: 0.0, y0: (-dy / k).max(0.0), x1: p.area.0, y1: ((rows as f32 - dy) / k).min(p.area.1) };
        if part.y1 > part.y0 {
            self.sheet_view(p, (0.0, i as f32 * p.area.1), false, |v| paint_part(&mut pm, v, k, dx, dy, part));
        }
        for (t, x, y) in self.notes(p, i) {
            let (z, all) = (SMALL * s, (0.0, 0.0, pm.width() as f32, rows as f32));
            draw_text_in(&mut pm, &self.fonts, &t, x * s, y * s - top as f32 - z * 0.85, z, false, false, Color::BLACK, all);
        }
        Some(pm)
    }

    /// All sheets as a PDF file.
    pub fn pdf(&self, p: &Sheets, title: &str) -> Vec<u8> {
        let mut pdf = Box::new(Pdf::new());
        let s = DOTS / 96.0;
        let link = |to: &str| Some(self.resolve(to)).filter(|u| ["http:", "https:", "mailto:"].iter().any(|k| u.starts_with(k)));
        for i in 0..p.count {
            pdf.begin(p.paper.w * s, p.paper.h * s);
            pdf = self.sheet_view(p, (0.0, i as f32 * p.area.1), false, |v| write_page(pdf, v, s * p.zoom, p.paper.margin[3] * s, p.paper.margin[0] * s, &link));
            for (t, x, y) in self.notes(p, i) {
                let (w, h) = pdf.size();
                pdf.text(&self.fonts, &ui_spec(SMALL * s, false, false), &t, x * s, y * s, 0.0, [0, 0, w as i32 + 1, h as i32 + 1], Color::BLACK);
            }
            pdf.end(DOTS);
        }
        pdf.finish(title)
    }

    /// Prints the document. Returns how many sheets it took. `notes`: with title, address,
    /// date and numbers at the edges.
    pub fn print(&mut self, out: Output, colors: bool, notes: bool, frames: Frames) -> Result<usize, String> {
        let title = self.title();
        let notes = notes.then(|| {
            let t = date::now();
            let f = date::fields(t + date::offset(t));
            [format!("{:02}.{:02}.{} {:02}:{:02}", f.d, f.mo + 1, f.y, f.h, f.mi), title.split_whitespace().collect::<Vec<_>>().join(" "), self.url.clone()]
        });
        match out {
            Output::Printer(p) => {
                let (w, h) = p.size;
                let sheets = Sheets { notes, ..self.on_paper(Paper::new(w, h), colors) };
                // Another size than that of the paper in the printer is made to fit.
                let fit = (w / sheets.paper.w).min(h / sheets.paper.h).min(1.0);
                let fit = if fit > 0.99 { 1.0 } else { fit };
                let s = DOTS.min(p.dots.0).min(p.dots.1) / 96.0 * fit;
                let left = ((w - sheets.paper.w * fit) / 2.0, (h - sheets.paper.h * fit) / 2.0);
                let rows = (sheets.paper.h * s).round() as u32;
                let last = p.range.1.min(sheets.count);
                let pages: Vec<usize> = (p.range.0.max(1)..=last).collect();
                if pages.is_empty() {
                    return Err("Seçilen sayfalar yok.".into());
                }
                if last > SHEETS {
                    return Err(too_long());
                }
                let job = p.start(&title)?;
                let old = self.set_frames(&sheets, s * sheets.zoom, frames);
                let done = (0..p.copies).flat_map(|_| &pages).try_for_each(|&n| {
                    job.page(|put| {
                        for top in (0..rows).step_by(512) {
                            let Some(pm) = self.strip(&sheets, n - 1, s, top, 512.min(rows - top)) else { break };
                            put((left.0, left.1 + top as f32 / s * fit), fit / s, &pm);
                        }
                    })
                });
                self.put_back(old);
                done?;
                job.end()?;
                Ok(pages.len())
            }
            Output::Pdf(path) => {
                let sheets = Sheets { notes, ..self.on_paper(Paper::a4(), colors) };
                if sheets.count > SHEETS {
                    return Err(too_long());
                }
                let old = self.set_frames(&sheets, DOTS / 96.0 * sheets.zoom, frames);
                let d = self.pdf(&sheets, &title);
                self.put_back(old);
                std::fs::write(&path, d).map_err(|e| e.to_string())?;
                Ok(sheets.count)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::LBox;

    fn doc(body: &str) -> Doc {
        let text = format!("<!DOCTYPE html><style>@page{{size:A4;margin:10mm}}body{{font:16px/20px Arial;margin:0}}h2{{margin:20px 0;font-size:20px;line-height:24px}}</style>{body}");
        let mut d = Doc::new("http://a.test/", &text, (1240.0, 820.0), 1.0, std::sync::Arc::new(|| {}));
        d.sync_sheets();
        d
    }
    /// The texts of each sheet from top to bottom, with where the first one stands.
    fn sheets(body: &str) -> Vec<(i32, Vec<String>)> {
        fn walk(b: &LBox, x: f32, y: f32, out: &mut Vec<(f32, f32, String)>) {
            out.extend(b.texts.iter().map(|t| (y + t.y, x + t.x, t.text.trim().to_string())));
            b.children.iter().for_each(|c| walk(&c.b, x + c.x, y + c.y, out));
        }
        let p = doc(body).on_paper(Paper::a4(), false);
        let mut all = vec![];
        walk(&p.tree.root, 0.0, 0.0, &mut all);
        all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let on = |i: usize| all.iter().filter(move |t| (t.0 / p.area.1) as usize == i);
        (0..p.count).map(|i| (on(i).next().map_or(-1, |t| ((t.0 - i as f32 * p.area.1) * p.zoom + p.paper.margin[0]).round() as i32), on(i).map(|t| t.2.clone()).collect())).collect()
    }
    fn lines(name: &str, n: usize) -> String {
        (0..n).map(|i| format!("{name}{i}")).collect::<Vec<_>>().join("<br>")
    }
    /// How many texts there are on each sheet, and the first and the last of them.
    fn short(body: &str) -> Vec<(usize, String, String)> {
        sheets(body).into_iter().map(|(_, l)| (l.len(), l[0].clone(), l[l.len() - 1].clone())).collect()
    }
    fn is(got: &[(usize, String, String)], want: &[(usize, &str, &str)]) {
        assert_eq!(got.iter().map(|g| (g.0, &g.1[..], &g.2[..])).collect::<Vec<_>>(), want);
    }

    // What is expected here is what Edge does with the same pages.
    #[test]
    fn sheets_end_where_they_should() {
        let p = sheets(&format!("<div>{}</div><h2 style='break-before:page'>H</h2><p>after</p><div style='break-inside:avoid;height:700px;border:1px solid'>box1</div><div style='break-inside:avoid;height:700px;border:1px solid'>box2</div>", lines("l", 120)));
        assert_eq!(p.iter().map(|p| (p.1.len(), &p.1[0][..], p.0)).collect::<Vec<_>>(), [(52, "l0", 53), (52, "l52", 53), (16, "l104", 53), (3, "H", 77), (1, "box2", 54)]);
        // Two lines stay together at both ends of a sheet, and a title with what follows it.
        is(&short("<div style='height:940px'>a</div><p>p0<br>p1<br>p2</p><p>r0<br>r1<br>r2<br>r3<br>r4</p><div style='height:850px'>b</div><h2 style='break-after:avoid'>T</h2><p>t0<br>t1<br>t2<br>t3</p>"), &[(4, "a", "p2"), (6, "r0", "b"), (5, "T", "t3")]);
        // Both columns of a flex box go on with the next sheet.
        let p = sheets(&format!("<div style='display:flex'><div style='flex:2'>{}</div><div style='flex:1;font-size:13px;line-height:17px'>{}</div></div><p>end</p>", lines("m", 80), lines("s", 100)));
        let of = |i: usize, c: char| p[i].1.iter().filter(|t| t.starts_with(c)).count();
        assert_eq!((p.len(), of(0, 'm'), of(0, 's'), of(1, 'm'), of(1, 's'), of(1, 'e')), (2, 52, 61, 28, 39, 1));
    }

    #[test]
    fn a_page_without_an_end_is_refused() {
        let to = std::env::temp_dir().join(format!("oxide-endless-{}.pdf", std::process::id()));
        let r = doc("<div style='height:1e9px'>a</div>").print(Output::Pdf(to.clone()), false, true, &mut |_, _, _| None);
        assert!(r.unwrap_err().contains("5000") && !to.exists());
    }

    #[test]
    fn tables_repeat_their_head_and_foot() {
        let rows: String = (0..60).map(|i| format!("<tr><td>r{i}<br>x{i}</td><td>b{i}</td></tr>")).collect();
        let p = sheets(&format!("<table border=1><thead><tr><th>Head</th><th>B</th></tr></thead><tfoot><tr><td>Foot</td></tr></tfoot><tbody>{rows}</table>"));
        let firsts: Vec<_> = p.iter().map(|p| (p.0, &p.1[0][..], &p.1[2][..], &p.1[p.1.len() - 1][..])).collect();
        assert_eq!(firsts, [(58, "Head", "r0", "Foot"), (55, "Head", "r21", "Foot"), (55, "Head", "r42", "Foot")]);
    }

    #[test]
    fn pages_choose_paper_and_what_is_on_it() {
        let text = format!("<style>@page{{size:A5 landscape;margin:2cm}}@media print{{.n{{display:none}}}}@media screen{{.s{{display:none}}}}</style><p class=n>no</p><p class=s>yes</p><div>{}</div>", lines("l", 40));
        is(&short(&text), &[(18, "yes", "l16"), (20, "l17", "l36"), (3, "l37", "l39")]);
        // What is too wide gets smaller; what stands fast is on every sheet.
        assert_eq!(short(&format!("<div style='width:1500px'>{}</div>", lines("l", 60))).len(), 1);
        let mut d = doc(&format!("<div style='position:fixed;bottom:0'>fix</div><div>{}</div>", lines("l", 60)));
        let p = d.on_paper(Paper::a4(), false);
        let inked = |i: usize, top: u32| d.strip(&p, i, 1.0, top, 20).unwrap().pixels().iter().any(|p| p.red() < 128);
        assert_eq!((p.count, inked(0, 1064), inked(1, 1064), inked(1, 900)), (2, true, true, false));
        // Nothing of this is seen on the screen.
        let mut d = doc(&text);
        d.update_styles();
        d.update_layout();
        let before = d.tree.as_ref().map(|t| (Rc::as_ptr(t), t.height));
        d.on_paper(Paper::a4(), false);
        assert!(before.is_some() && d.tree.as_ref().map(|t| (Rc::as_ptr(t), t.height)) == before);
    }

    #[test]
    fn rules_for_paper() {
        let of = |css: &str| {
            let p = doc(&format!("<style>{css}</style>")).paper(Paper::a4());
            [p.w, p.h, p.margin[0], p.margin[1], p.margin[2], p.margin[3]].map(|v| (v / MM * 10.0).round() / 10.0)
        };
        assert_eq!(of(""), [210.0, 297.0, 10.0, 10.0, 10.0, 10.0]);
        assert_eq!(of("@page{size:letter}"), [215.9, 279.4, 10.0, 10.0, 10.0, 10.0]);
        assert_eq!(of("@page{size:landscape;margin:0 1cm 2cm}"), [297.0, 210.0, 0.0, 10.0, 20.0, 10.0]);
        assert_eq!(of("@page{size:100mm 50mm;margin-left:10%}"), [100.0, 50.0, 10.0, 10.0, 10.0, 10.0]);
        assert_eq!(of("@page{size:10cm}"), [100.0, 100.0, 10.0, 10.0, 10.0, 10.0]);
        // Neither nonsense nor rules for something else change it.
        assert_eq!(of("@page{size:big;margin:x}@page{size:-3cm 5cm}@media screen{@page{size:A3}}@page :first{size:A5}"), [210.0, 297.0, 10.0, 10.0, 10.0, 10.0]);
        assert_eq!(of("@media print{@page{size:A3}}"), [297.0, 420.0, 10.0, 10.0, 10.0, 10.0]);
    }

    #[test]
    fn ink_is_saved() {
        let color = |css: &str, colors: bool| {
            let mut d = doc(&format!("<style>div{{{css}}}</style><div>x</div>"));
            let p = d.on_paper(Paper::a4(), colors);
            let n = (0..d.dom.nodes.len()).find(|&n| d.dom.tag(n as NodeId) == "div").unwrap();
            let s = p.styles.map[n].clone().unwrap();
            let v = |c: Color| (c.r, c.g, c.b, c.a);
            (v(s.background), v(s.color))
        };
        assert_eq!(color("background:navy;color:white", false), ((255, 255, 255, 255), (0xab, 0xab, 0xab, 255)));
        assert_eq!(color("background:navy;color:white", true), ((0, 0, 128, 255), (255, 255, 255, 255)));
        assert_eq!(color("background:navy;color:white;print-color-adjust:exact", false), ((0, 0, 128, 255), (255, 255, 255, 255)));
        assert_eq!(color("color:#222", false), ((0, 0, 0, 0), (0x22, 0x22, 0x22, 255)));
    }

    #[test]
    fn a_file_with_text_links_and_pictures() {
        let mut d = doc("<p>Şu <a href='/yol?(1)'>bağ</a> <a href='javascript:x()'>y</a> <a href='#a'>z</a></p><div style='width:50px;height:20px;background:linear-gradient(red,blue)'></div>");
        let p = d.on_paper(Paper::a4(), true);
        let b = d.pdf(&p, "Başlık (1)");
        let s = String::from_utf8_lossy(&b);
        assert!(s.contains("/URI(http://a.test/yol?%281%29)") && s.matches("/Annot/").count() == 2 && !s.contains("javascript"), "{s}");
        assert!(s.contains("/Title<FEFF00420061015F006C0131006B0020002800310029>"), "{s}");
        // Every object is where the table at the end says.
        let at: usize = s.rsplit("startxref\n").next().unwrap().lines().next().unwrap().parse().unwrap();
        let table = String::from_utf8_lossy(&b[at..]).into_owned();
        let rows: Vec<&str> = table.lines().skip(3).take_while(|l| l.ends_with("n ")).collect();
        assert!(rows.len() > 8);
        for (i, l) in rows.iter().enumerate() {
            let o: usize = l[..10].parse().unwrap();
            assert!(b[o..].starts_with(format!("{} 0 obj", i + 1).as_bytes()), "{i}");
        }
    }

    #[test]
    fn edges_say_what_the_sheet_is() {
        let of = |css: &str, url: &str| {
            let mut d = doc(&format!("<style>{css}</style><p style='height:1500px'>x</p>"));
            let mut p = d.on_paper(Paper::a4(), false);
            p.notes = Some(["1.2.2026".into(), "Başlık".into(), url.into()]);
            d.notes(&p, 1)
        };
        let n = of("", "http://a.test/");
        assert_eq!(n.iter().map(|n| &n.0[..]).collect::<Vec<_>>(), ["1.2.2026", "Başlık", "http://a.test/", "2/2"]);
        let (w, h) = (Paper::a4().w, Paper::a4().h);
        assert!(n[0].1 < 40.0 && (n[1].1 - w / 2.0).abs() < 30.0 && n[3].1 > w - 70.0 && n[1].2 < 30.0 && n[2].2 > h - 30.0 && n[2].2 < h);
        // A long address leaves the number its room, and without an edge there is nothing.
        let n = of("@page{margin-top:0}", &format!("http://a.test/{}", "x".repeat(5000)));
        assert!(n.len() == 2 && n[0].0.ends_with('…') && n[0].0.len() < 200 && n[1].0 == "2/2");
        assert!(of("@page{margin:0}", "u").is_empty());
    }

    /// Through the way of Windows, into a file: `OXIDE_PRINT=name of a printer;file`. Careful:
    /// Windows may make the printer that was used last the usual one of the user.
    #[test]
    #[ignore]
    fn printer() {
        let v = std::env::var("OXIDE_PRINT").unwrap();
        let (name, file) = v.split_once(';').unwrap();
        let p = Printer::named(name, std::path::Path::new(file)).expect("the printer");
        let n = doc(&format!("<h2>Başlık</h2><div style='border:3px solid red'>{}</div>", lines("satır ", 60))).print(Output::Printer(p), false, true, &mut |_, _, _| None);
        assert_eq!(n, Ok(2));
    }
}

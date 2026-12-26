//! Saves a page as it looks now: as one file that holds everything, or with a folder beside
//! it. Scripts stay behind, because what they made is saved already.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::dom::{DOCUMENT, NodeId, NodeKind};
use crate::net::{self, Request, resolve_url};
use crate::page::Doc;

/// Name and pattern for the dialog, in the order that `Cmd::Keep` counts them.
pub const KINDS: &[(&str, &str)] = &[("Web sayfası, tek dosya (*.html)", "*.html"), ("Web sayfası, tamamı ve klasörü (*.html)", "*.html"), ("Yalnız sunucudan gelen HTML (*.html)", "*.html"), ("PDF belgesi (*.pdf)", "*.pdf")];
/// Which of them is printed instead.
pub const PDF: usize = 3;
/// More than this is left out of a saved page.
const FILES: usize = 1000;
const BYTES: usize = 200 << 20;

/// A page on its way to the disk. What has to be fetched for it is only named.
#[derive(Default)]
pub struct Draft {
    parts: Vec<Part>,
    from: Option<String>,
    /// Whether the page itself is a file of this computer, and whether it belongs to another site than the tab.
    local: bool,
    guest: bool,
}
enum Part {
    Text(String),
    /// The value of an attribute that names a picture.
    Picture(String),
    /// A style sheet by its address, with `media`.
    Sheet(String, String),
    /// The text of rules with the address they are relative to, and whether it stands in an attribute.
    Css(String, String, bool),
    /// The document of a frame, as an attribute.
    Frame(Box<Draft>),
}

fn attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('\u{a0}', "&nbsp;")
}
fn text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\u{a0}', "&nbsp;")
}

/// Writes down the document. `kids` are the documents of its frames, `adopted` the text of
/// the style sheets that scripts gave to a tree.
pub fn draft(d: &Doc, mut kids: HashMap<NodeId, Draft>, adopted: &dyn Fn(NodeId) -> Vec<String>) -> Draft {
    let mut o = Draft { parts: vec![], from: d.initiator(), local: net::is_local(&d.url), guest: d.guest };
    let dom = &d.dom;
    if !dom.quirks {
        o.add(if dom.loose_lines { "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd\">\n" } else { "<!DOCTYPE html>\n" });
    }
    enum Do {
        Node(NodeId),
        End(NodeId),
        /// The sheets of a tree and the end of its template.
        Sheets(NodeId, &'static str),
    }
    let mut todo = vec![Do::Node(DOCUMENT)];
    while let Some(x) = todo.pop() {
        let n = match x {
            Do::Node(n) => n,
            Do::End(n) => {
                o.add(&format!("</{}>", dom.tag(n)));
                continue;
            }
            Do::Sheets(root, end) => {
                for s in adopted(root) {
                    o.style(s, &d.base, "");
                }
                o.add(end);
                continue;
            }
        };
        let e = match &dom.node(n).kind {
            NodeKind::Document | NodeKind::Fragment | NodeKind::Shadow(_) => {
                todo.extend(dom.children(n).iter().rev().map(|&c| Do::Node(c)));
                continue;
            }
            NodeKind::Doctype | NodeKind::Comment(_) => continue,
            NodeKind::Text(t) => {
                // What script wrote there may hold the end of its element, which no parser would read back.
                let raw = dom.parent(n).is_some_and(|p| matches!(dom.tag(p), "xmp" | "plaintext" | "noembed")) && !t.contains("</");
                o.add(&if raw { t.clone() } else { text(t) });
                continue;
            }
            NodeKind::Element(e) => e,
        };
        let is = |k: &str| e.attr("rel").is_some_and(|r| r.split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case(k)));
        let equiv = e.attr("http-equiv").unwrap_or("").to_ascii_lowercase();
        match e.tag.as_str() {
            "script" | "base" | "noscript" => continue,
            "meta" if e.attr("charset").is_some() || matches!(equiv.as_str(), "content-type" | "refresh" | "content-security-policy") => continue,
            "source" if dom.parent(n).is_some_and(|p| dom.tag(p) == "picture") => continue,
            "link" if is("stylesheet") && !is("alternate") => {
                let media = e.attr("media").unwrap_or("").to_string();
                if e.attr("disabled").is_none() {
                    match (d.extra_css.get(&n), e.attr("href")) {
                        (Some(s), _) => o.style(s.clone(), &d.base, &media),
                        (_, Some(h)) => o.parts.push(Part::Sheet(d.resolve(h), media)),
                        _ => {}
                    }
                }
                continue;
            }
            "link" if ["preload", "modulepreload", "prefetch", "prerender", "preconnect", "dns-prefetch", "manifest", "stylesheet"].iter().any(|k| is(k)) => continue,
            "style" if !e.svg => {
                o.style(d.extra_css.get(&n).cloned().unwrap_or_else(|| dom.text_content(n)), &d.base, e.attr("media").unwrap_or(""));
                continue;
            }
            _ => {}
        }
        let frame = matches!(e.tag.as_str(), "iframe" | "frame");
        let picture = e.tag == "img" && !e.svg;
        o.add(&format!("<{}", e.tag));
        for (k, v) in &e.attrs {
            let name = k.to_ascii_lowercase();
            let link = matches!(name.as_str(), "href" | "xlink:href" | "src" | "action" | "formaction" | "data" | "cite" | "poster" | "background" | "longdesc");
            let script = link && d.resolve(v).starts_with("javascript:");
            if name.starts_with("on") || script || matches!(name.as_str(), "integrity" | "crossorigin" | "nonce" | "ping" | "srcset" | "loading" | "srcdoc" | "shadowrootmode") || picture && matches!(name.as_str(), "src" | "sizes") || frame && name == "src" {
                continue;
            }
            if name == "style" {
                o.add(" style=\"");
                o.parts.push(Part::Css(v.clone(), d.base.clone(), true));
                o.add("\"");
            } else if link {
                let shown = match name.as_str() {
                    "poster" | "background" => true,
                    "src" => e.tag == "input",
                    "href" | "xlink:href" => e.tag == "link" && (is("icon") || is("apple-touch-icon")) || e.svg && matches!(e.tag.as_str(), "image" | "feImage"),
                    _ => false,
                };
                let to = d.resolve(v);
                // Places on this page stay places on this page.
                let here = to.split_once('#').filter(|(u, _)| *u == d.url.split('#').next().unwrap_or("")).map(|(_, f)| format!("#{f}"));
                o.add(&format!(" {k}=\""));
                match here {
                    _ if shown => o.parts.push(Part::Picture(to)),
                    Some(h) => o.add(&attr(&h)),
                    None => o.add(&attr(&to)),
                }
                o.add("\"");
            } else {
                o.add(&format!(" {k}=\"{}\"", attr(v)));
            }
        }
        if picture && let Some(u) = crate::page::image_src(dom, n, d.viewport.0) {
            o.add(" src=\"");
            o.parts.push(Part::Picture(d.resolve(&u)));
            o.add("\"");
        }
        if frame {
            match (kids.remove(&n), e.attr("srcdoc"), e.attr("src")) {
                (Some(k), ..) => o.parts.push(Part::Frame(Box::new(k))),
                // Nothing took out its scripts.
                (_, Some(s), _) => o.add(&format!(" sandbox=\"\" srcdoc=\"{}\"", attr(s))),
                (_, _, Some(u)) => o.add(&format!(" src=\"{}\"", attr(&d.resolve(u)))),
                _ => {}
            }
        }
        o.add(">");
        if crate::html::VOID_TAGS.contains(&e.tag.as_str()) {
            continue;
        }
        todo.push(Do::End(n));
        if frame {
            continue;
        }
        let kids = dom.children(e.content.unwrap_or(n));
        if e.tag == "head" {
            o.add("<meta charset=\"utf-8\">");
            todo.push(Do::Sheets(DOCUMENT, ""));
        }
        // The parser drops the first line break in these.
        if matches!(e.tag.as_str(), "pre" | "textarea" | "listing") && kids.first().is_some_and(|&c| matches!(&dom.node(c).kind, NodeKind::Text(t) if t.starts_with('\n'))) {
            o.add("\n");
        }
        todo.extend(kids.iter().rev().map(|&c| Do::Node(c)));
        if let Some(s) = e.shadow {
            o.add(if e.declared & 2 != 0 { "<template shadowrootmode=\"closed\">" } else { "<template shadowrootmode=\"open\">" });
            todo.push(Do::Sheets(s, "</template>"));
            todo.push(Do::Node(s));
        }
    }
    o
}
impl Draft {
    fn add(&mut self, s: &str) {
        match self.parts.last_mut() {
            Some(Part::Text(t)) => t.push_str(s),
            _ => self.parts.push(Part::Text(s.into())),
        }
    }
    fn style(&mut self, css: String, base: &str, media: &str) {
        self.add(&if media.is_empty() { "<style>".into() } else { format!("<style media=\"{}\">", attr(media)) });
        self.parts.push(Part::Css(css, base.into(), false));
        self.add("</style>");
    }
}

/// Gives every address in a style sheet to `f`, together with whether it is one of `@import`.
fn addresses(css: &str, f: &mut dyn FnMut(&str, bool) -> String) -> String {
    let (b, mut out, mut from, mut i, mut import) = (css.as_bytes(), String::with_capacity(css.len()), 0, 0, false);
    let word = |i: usize, w: &str| b.get(i..i + w.len()).is_some_and(|s| s.eq_ignore_ascii_case(w.as_bytes()));
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => i = css[i + 2..].find("*/").map_or(b.len(), |e| i + e + 4),
            b'@' => {
                import = word(i, "@import");
                i += 1;
            }
            b';' | b'{' | b'}' => {
                import = false;
                i += 1;
            }
            c @ (b'"' | b'\'' | b'u' | b'U') => {
                let url = matches!(c, b'u' | b'U') && word(i, "url(") && !(i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'-'));
                if !url && !matches!(c, b'"' | b'\'') {
                    i += 1;
                    continue;
                }
                let start = i;
                let mut k = if url { i + 4 } else { i };
                while url && b.get(k).is_some_and(u8::is_ascii_whitespace) {
                    k += 1;
                }
                let quote = b.get(k).copied().filter(|q| matches!(q, b'"' | b'\''));
                k += quote.is_some() as usize;
                let first = k;
                while k < b.len() && b[k] != quote.unwrap_or(b')') {
                    k += 1 + (b[k] == b'\\') as usize;
                }
                let last = k.min(b.len());
                i = last;
                if quote.is_some() {
                    i += 1;
                }
                if url {
                    while b.get(i).is_some_and(|c| *c != b')') {
                        i += 1;
                    }
                    i += 1;
                }
                i = i.min(b.len());
                if !(url || import) || !css.is_char_boundary(last) || !css.is_char_boundary(i) {
                    while !css.is_char_boundary(i) {
                        i += 1;
                    }
                    continue;
                }
                let u = css[first..last].trim().replace('\\', "");
                if u.is_empty() || u.starts_with('#') || u.contains("var(") || u.starts_with("data:") {
                    continue;
                }
                out.push_str(&css[from..start]);
                out.push_str(&format!("url(\"{}\")", f(&u, import).replace(['"', '\\', '\n'], "")));
                from = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&css[from..]);
    out
}

/// Fetches what the drafts name, and writes it.
struct Saver {
    /// The folder for the parts; without one they go into the page itself.
    folder: Option<PathBuf>,
    /// What became of an address: a file name or a `data:` address.
    done: HashMap<String, Option<String>>,
    used: HashSet<String>,
    bytes: usize,
    missing: usize,
}
impl Saver {
    /// Adds a part and returns how the ones beside it name it.
    fn put(&mut self, name: &str, kind: &str, body: Vec<u8>) -> Option<String> {
        self.bytes += body.len();
        let Some(dir) = &self.folder else { return Some(format!("data:{};base64,{}", kind.replace(['"', '\\', ' '], ""), net::encode_base64(&body))) };
        // Only types that Windows shows and does not run.
        let ext = match kind.split(';').next().unwrap_or("") {
            "text/css" => "css",
            "text/html" => "html",
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/avif" => "avif",
            "image/svg+xml" => "svg",
            "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
            k if k.contains("woff2") => "woff2",
            k if k.contains("woff") => "woff",
            k if k.contains("opentype") || k.contains("otf") => "otf",
            k if k.contains("truetype") || k.contains("ttf") || k.contains("sfnt") => "ttf",
            _ => name.rsplit_once('.').map(|p| p.1).filter(|e| ["css", "png", "jpg", "jpeg", "gif", "webp", "avif", "svg", "ico", "bmp", "woff", "woff2", "ttf", "otf"].contains(e)).unwrap_or("bin"),
        };
        let stem: String = name.rsplit_once('.').map_or(name, |p| p.0).chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(60).collect();
        let stem = if stem.is_empty() { "dosya".into() } else { stem };
        let free = (0..).map(|i| if i == 0 { format!("{stem}.{ext}") } else { format!("{stem}-{i}.{ext}") }).find(|n| !self.used.contains(&n.to_ascii_lowercase()))?;
        self.used.insert(free.to_ascii_lowercase());
        std::fs::write(dir.join(&free), body).ok()?;
        Some(free)
    }

    /// Gets something and says how to name it. Without it its address on the web stays.
    fn part(&mut self, url: &str, d: &Draft, sheet: bool, depth: u32) -> String {
        if let Some(r) = self.done.get(url) {
            return r.clone().unwrap_or_else(|| url.into());
        }
        // Whoever is still being fetched is his own part.
        self.done.insert(url.into(), None);
        let allowed = d.local || !net::is_local(url);
        if self.done.len() > FILES || self.bytes > BYTES || depth > 5 || !allowed || !["http", "file:", "data:", "blob:"].iter().any(|p| url.starts_with(p)) {
            self.missing += 1;
            return url.into();
        }
        let accept = if sheet { "text/css,*/*;q=0.1" } else { "image/webp,image/png,image/svg+xml,image/*;q=0.8,*/*;q=0.5" };
        let r = net::as_guest(d.guest, || net::fetch_cached(url, accept, d.from.clone()));
        if !r.ok() {
            self.missing += 1;
            return url.into();
        }
        let kind = r.header("content-type").unwrap_or("").to_ascii_lowercase();
        let name = net::file_name(&r, "");
        let made = if sheet {
            let css = self.css(&r.text(), &r.url, d, depth + 1);
            self.put(&name, "text/css;charset=utf-8", (if self.folder.is_some() { "@charset \"utf-8\";\n" } else { "" }.to_string() + &css).into_bytes())
        } else {
            self.put(&name, if kind.is_empty() { "application/octet-stream" } else { &kind }, r.body)
        };
        self.done.insert(url.into(), made.clone());
        made.unwrap_or_else(|| url.into())
    }
    fn css(&mut self, css: &str, base: &str, d: &Draft, depth: u32) -> String {
        addresses(css, &mut |u, import| self.part(&resolve_url(base, u), d, import, depth))
    }

    /// The markup of a document. `prefix` leads from it to the parts.
    fn html(&mut self, d: &Draft, prefix: &str, depth: u32) -> String {
        let mut o = String::new();
        let whole = |u: String| if u.contains(':') { u } else { format!("{prefix}{u}") };
        for p in &d.parts {
            match p {
                Part::Text(t) => o += t,
                Part::Picture(u) => o += &attr(&whole(self.part(u, d, false, depth))),
                Part::Css(css, base, inside) => {
                    let css = addresses(css, &mut |u, import| whole(self.part(&resolve_url(base, u), d, import, depth + 1)));
                    o += &if *inside { attr(&css) } else { closed(&css) };
                }
                Part::Sheet(u, media) => {
                    let u = self.part(u, d, true, depth);
                    let media = if media.is_empty() { String::new() } else { format!(" media=\"{}\"", attr(media)) };
                    o += &match u.strip_prefix("data:text/css;charset=utf-8;base64,").and_then(|b| net::decode_base64(b.as_bytes())) {
                        Some(css) => format!("<style{media}>{}</style>", closed(&String::from_utf8_lossy(&css))),
                        None => format!("<link rel=\"stylesheet\"{media} href=\"{}\">", attr(&whole(u))),
                    };
                }
                Part::Frame(k) => {
                    let inner = self.html(k, "", depth + 1);
                    if self.folder.is_none() {
                        o += &format!(" srcdoc=\"{}\"", attr(&inner));
                    } else if let Some(f) = self.put("cerceve.html", "text/html", inner.into_bytes()) {
                        o += &format!(" src=\"{}\"", attr(&whole(f)));
                    }
                }
            }
        }
        o
    }
}
/// Rules cannot end their element early.
fn closed(css: &str) -> String {
    css.replace("</", "<\\/")
}

/// Writes a page to `path`. Returns how many of its parts could not be saved.
pub fn write(d: &Draft, path: &Path, with_folder: bool) -> std::io::Result<usize> {
    let name = format!("{}_dosyalar", path.file_stem().unwrap_or_default().to_string_lossy());
    let folder = with_folder.then(|| path.with_file_name(&name));
    if let Some(f) = &folder {
        std::fs::create_dir_all(f)?;
    }
    let mut s = Saver { folder, done: HashMap::new(), used: HashSet::new(), bytes: 0, missing: 0 };
    let prefix: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>().replace('+', "%20") + "/";
    let html = s.html(d, &prefix, 0);
    if let Some(f) = s.folder.filter(|_| s.used.is_empty()) {
        let _ = std::fs::remove_dir(f);
    }
    put_file(path, html.as_bytes())?;
    Ok(s.missing)
}
/// Writes what the server sent, without a change.
pub fn write_source(url: &str, path: &Path) -> std::io::Result<usize> {
    let r = net::load_document(&Request { top: true, save: Some(String::new()), ..Request::get(url, "text/html,application/xhtml+xml,*/*;q=0.8") });
    if let Some(e) = r.error {
        return Err(std::io::Error::other(e));
    }
    let body = match &r.rest {
        Some(b) => net::read_body(b.open().ok_or(std::io::ErrorKind::UnexpectedEof)?)?,
        None => r.body,
    };
    put_file(path, &body)?;
    Ok(0)
}
/// Tells Windows as well that it comes from the internet.
fn put_file(path: &Path, body: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, body)?;
    let mut mark = path.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_in_style_sheets_are_found() {
        let see = |s: &str| addresses(s, &mut |u, i| format!("<{u}{}>", if i { "!" } else { "" }));
        for (s, want) in [
            ("a{background:url(x.png)}", "a{background:url(\"<x.png>\")}"),
            ("a{b:url( \"x (1).png\" ) no-repeat, URL('y')}", "a{b:url(\"<x (1).png>\") no-repeat, url(\"<y>\")}"),
            ("@import 'a.css' screen;@import url(b.css);a::before{content:'c.css'}", "@import url(\"<a.css!>\") screen;@import url(\"<b.css!>\");a::before{content:'c.css'}"),
            ("/* url(x) */a{b:url(#f) url(data:image/png,x) url() curl(x)}", "/* url(x) */a{b:url(#f) url(data:image/png,x) url() curl(x)}"),
            ("a{b:'ü url(x)' url(ü.png)}", "a{b:'ü url(x)' url(\"<ü.png>\")}"),
        ] {
            assert_eq!(see(s), want);
        }
        for s in ["url(", "url(\"", "url(\"ü", "'", "a{b:url(ü", "/*", "@import \"\\", "url(\\ü"] {
            see(s);
        }
    }
}

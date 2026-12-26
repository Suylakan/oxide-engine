use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use url::Url;

use crate::dom::Node;
use crate::html::parse_html;
use crate::layout::DecodedImage;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) OxideEngine/0.2 (Pure Rust)";

/// In-memory per-host HTTP Cookie Jar (stores Set-Cookie & sends Cookie headers).
static COOKIE_JAR: OnceLock<Mutex<HashMap<String, HashMap<String, String>>>> = OnceLock::new();
/// Bounded in-memory resource caches for instant repeat loads.
static CSS_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
static JS_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
static IMG_CACHE: OnceLock<Mutex<HashMap<String, DecodedImage>>> = OnceLock::new();

fn css_cache() -> &'static Mutex<HashMap<String, String>> {
    CSS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn js_cache() -> &'static Mutex<HashMap<String, String>> {
    JS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn img_cache() -> &'static Mutex<HashMap<String, DecodedImage>> {
    IMG_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn jar() -> &'static Mutex<HashMap<String, HashMap<String, String>>> {
    COOKIE_JAR.get_or_init(|| Mutex::new(HashMap::new()))
}

fn host_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default()
}

pub fn cookie_header_for(url: &str) -> Option<String> {
    let host = host_of(url);
    if host.is_empty() {
        return None;
    }
    let guard = jar().lock().ok()?;
    let mut pairs = Vec::new();
    for (domain, cookies) in guard.iter() {
        if host == *domain || host.ends_with(&format!(".{domain}")) {
            for (k, v) in cookies {
                pairs.push(format!("{k}={v}"));
            }
        }
    }
    if pairs.is_empty() {
        None
    } else {
        Some(pairs.join("; "))
    }
}

pub fn store_set_cookies(url: &str, headers: &ureq::http::HeaderMap) {
    let host = host_of(url);
    if host.is_empty() {
        return;
    }
    let Ok(mut guard) = jar().lock() else {
        return;
    };
    let entry = guard.entry(host).or_default();
    for val in headers.get_all("set-cookie") {
        if let Ok(s) = val.to_str() {
            if let Some(first_pair) = s.split(';').next() {
                if let Some((k, v)) = first_pair.split_once('=') {
                    let k = k.trim();
                    let v = v.trim();
                    if !k.is_empty() {
                        entry.insert(k.to_string(), v.to_string());
                    }
                }
            }
        }
    }
}

pub struct LoadedPage {
    pub final_url: String,
    pub title: String,
    pub dom: Node,
    pub stylesheets: Vec<String>,
    pub css_links: Vec<String>,
    pub img_srcs: Vec<String>,
    pub script_srcs: Vec<String>,
    pub images: HashMap<String, DecodedImage>,
    pub load_ms: u128,
}

pub struct Subresources {
    pub stylesheets: Vec<String>,
    pub images: HashMap<String, DecodedImage>,
    pub scripts: Vec<(String, String)>,
}

fn make_agent(timeout_secs: u64) -> ureq::Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .build()
        .new_agent()
}

pub fn fetch_text(base_url: &str, raw_url: &str) -> Result<(u16, String), String> {
    let url = resolve_url(base_url, raw_url);
    let agent = make_agent(10);
    let mut req = agent.get(&url);
    if let Some(cookie) = cookie_header_for(&url) {
        req = req.header("Cookie", &cookie);
    }
    match req.call() {
        Ok(mut resp) => {
            store_set_cookies(&url, resp.headers());
            let status = resp.status().as_u16();
            let text = resp
                .body_mut()
                .with_config()
                .limit(2 * 1024 * 1024)
                .read_to_string()
                .map_err(|e| e.to_string())?;
            Ok((status, text))
        }
        Err(e) => Err(e.to_string()),
    }
}

pub fn normalize_input(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return "oxide://home".to_string();
    }
    if t.starts_with("oxide://")
        || t.starts_with("http://")
        || t.starts_with("https://")
        || t.starts_with("file://")
    {
        return t.to_string();
    }
    if t.starts_with("localhost") || t.starts_with("127.0.0.1") {
        return format!("http://{t}");
    }
    if !t.contains(' ') && t.contains('.') {
        return format!("https://{t}");
    }
    format!(
        "https://lite.duckduckgo.com/lite/?q={}",
        percent_encode(t)
    )
}

pub fn resolve_url(base: &str, href: &str) -> String {
    let h = href.trim();
    if h.starts_with("oxide://") || h.starts_with("http://") || h.starts_with("https://") {
        return h.to_string();
    }
    if let Ok(base_url) = Url::parse(base) {
        if let Ok(joined) = base_url.join(h) {
            return joined.to_string();
        }
    }
    h.to_string()
}

pub fn form_encode(fields: &[(String, String)]) -> String {
    fields
        .iter()
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn submit_form(
    base_url: &str,
    action: &str,
    method: &str,
    fields: &[(String, String)],
) -> LoadedPage {
    let target = if action.trim().is_empty() {
        base_url.to_string()
    } else {
        resolve_url(base_url, action)
    };
    let encoded = form_encode(fields);

    if method.eq_ignore_ascii_case("post") {
        let start = std::time::Instant::now();
        let agent = make_agent(12);
        let html = match agent
            .post(&target)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(encoded.as_bytes())
        {
            Ok(mut resp) => resp
                .body_mut()
                .read_to_string()
                .unwrap_or_else(|e| error_html(&target, &e.to_string())),
            Err(e) => error_html(&target, &e.to_string()),
        };
        return build_loaded_page(target, html, start);
    }

    let full_url = if encoded.is_empty() {
        target
    } else if target.contains('?') {
        format!("{target}&{encoded}")
    } else {
        format!("{target}?{encoded}")
    };
    fetch_page(&full_url)
}

/// Fetches and parses the main HTML document quickly (subresources load asynchronously).
pub fn fetch_page(raw_url: &str) -> LoadedPage {
    let start = std::time::Instant::now();
    let url = normalize_input(raw_url);

    let mut current_url = url;
    for _ in 0..4 {
        let (fetched_url, html) = if current_url == "oxide://home" {
            (current_url.clone(), HOME_PAGE_HTML.to_string())
        } else if current_url == "oxide://about" {
            (current_url.clone(), ABOUT_PAGE_HTML.to_string())
        } else if current_url == "oxide://js-demo" {
            (current_url.clone(), JS_DEMO_HTML.to_string())
        } else if let Some(path) = current_url.strip_prefix("file:///") {
            let decoded = path.replace("%20", " ");
            match std::fs::read_to_string(&decoded) {
                Ok(body) => (current_url.clone(), body),
                Err(e) => (current_url.clone(), error_html(&current_url, &e.to_string())),
            }
        } else {
            let agent = make_agent(12);
            let mut req = agent.get(&current_url);
            if let Some(cookie) = cookie_header_for(&current_url) {
                req = req.header("Cookie", &cookie);
            }
            match req.call() {
                Ok(mut resp) => {
                    store_set_cookies(&current_url, resp.headers());
                    let text = resp
                        .body_mut()
                        .read_to_string()
                        .unwrap_or_else(|e| error_html(&current_url, &e.to_string()));
                    (current_url.clone(), text)
                }
                Err(e) => (current_url.clone(), error_html(&current_url, &e.to_string())),
            }
        };

        let page = build_loaded_page(fetched_url, html, start);
        if let Some(refresh_target) = find_meta_refresh(&page.dom) {
            let next = resolve_url(&page.final_url, &refresh_target);
            if next != current_url && !next.is_empty() {
                current_url = next;
                continue;
            }
        }
        return page;
    }

    build_loaded_page(
        current_url.clone(),
        error_html(&current_url, "Çok fazla yönlendirme (meta refresh)"),
        start,
    )
}

fn find_meta_refresh(node: &Node) -> Option<String> {
    if let Some(el) = node.as_element() {
        if el.tag == "meta" {
            let is_refresh = el
                .attr("http-equiv")
                .is_some_and(|v| v.eq_ignore_ascii_case("refresh"));
            if is_refresh {
                if let Some(content) = el.attr("content") {
                    let lower = content.to_ascii_lowercase();
                    if let Some(idx) = lower.find("url=") {
                        let raw = content[idx + 4..].trim().trim_matches('"').trim_matches('\'');
                        if !raw.is_empty() {
                            return Some(raw.to_string());
                        }
                    }
                }
            }
        }
    }
    for c in &node.children {
        if let Some(u) = find_meta_refresh(c) {
            return Some(u);
        }
    }
    None
}

fn build_loaded_page(final_url: String, html: String, start: std::time::Instant) -> LoadedPage {
    let dom = parse_html(&html);
    let title = dom.find_title().unwrap_or_else(|| {
        final_url
            .split("://")
            .nth(1)
            .unwrap_or(&final_url)
            .split('/')
            .next()
            .unwrap_or("Oxide")
            .to_string()
    });

    let mut stylesheets = Vec::new();
    dom.collect_inline_styles(&mut stylesheets);

    let mut css_links = Vec::new();
    let mut img_srcs = Vec::new();
    let mut script_srcs = Vec::new();
    let mut images = HashMap::new();
    decode_inline_data_images(&dom, &mut images);
    if final_url.starts_with("http://") || final_url.starts_with("https://") {
        dom.collect_stylesheet_links(&mut css_links);
        dom.collect_image_urls(&mut img_srcs);
        dom.collect_script_srcs(&mut script_srcs);
    }

    LoadedPage {
        final_url,
        title,
        dom,
        stylesheets,
        css_links,
        img_srcs,
        script_srcs,
        images,
        load_ms: start.elapsed().as_millis(),
    }
}

fn decode_inline_data_images(node: &Node, out: &mut HashMap<String, DecodedImage>) {
    if let Some(el) = node.as_element() {
        if el.tag == "img" {
            if let Some(src) = el.attr("src") {
                let s = src.trim();
                if s.starts_with("data:image/") && !out.contains_key(s) {
                    if let Some((_, b64)) = s.split_once(";base64,") {
                        let bytes = decode_base64_bytes(b64);
                        if let Some(img) = decode_image_bytes(&bytes) {
                            out.insert(s.to_string(), img);
                        }
                    }
                }
            }
        }
    }
    for c in &node.children {
        decode_inline_data_images(c, out);
    }
}

fn decode_image_bytes(bytes: &[u8]) -> Option<DecodedImage> {
    let dyn_img = image::load_from_memory(bytes).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut premul = Vec::with_capacity((w * h * 4) as usize);
    for px in rgba.pixels() {
        let a = px[3] as u16;
        premul.push(((px[0] as u16 * a) / 255) as u8);
        premul.push(((px[1] as u16 * a) / 255) as u8);
        premul.push(((px[2] as u16 * a) / 255) as u8);
        premul.push(px[3]);
    }
    Some(DecodedImage {
        width: w,
        height: h,
        rgba_premul: premul,
    })
}

fn decode_base64_bytes(input: &str) -> Vec<u8> {
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let v0 = val(chunk[0]).unwrap_or(0);
        let v1 = val(chunk[1]).unwrap_or(0);
        let v2 = if chunk.len() > 2 && chunk[2] != b'=' { val(chunk[2]).unwrap_or(0) } else { 0 };
        let v3 = if chunk.len() > 3 && chunk[3] != b'=' { val(chunk[3]).unwrap_or(0) } else { 0 };
        let triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((triple >> 16) & 0xFF) as u8);
        if chunk.len() > 2 && chunk[2] != b'=' {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if chunk.len() > 3 && chunk[3] != b'=' {
            out.push((triple & 0xFF) as u8);
        }
    }
    out
}

/// Loads external stylesheets, images, and external `<script src>` files concurrently in parallel threads.
pub fn fetch_subresources(
    final_url: &str,
    css_links: Vec<String>,
    img_srcs: Vec<String>,
    script_srcs: Vec<String>,
) -> Subresources {
    let css_urls: Vec<String> = css_links
        .into_iter()
        .take(32)
        .map(|h| resolve_url(final_url, &h))
        .collect();

    let mut unique_imgs: Vec<(String, String)> = Vec::new();
    for src in img_srcs.into_iter().take(64) {
        if !unique_imgs.iter().any(|(s, _)| s == &src) {
            let full = resolve_url(final_url, &src);
            unique_imgs.push((src, full));
        }
    }

    let script_urls: Vec<(String, String)> = script_srcs
        .into_iter()
        .take(20)
        .map(|s| {
            let full = resolve_url(final_url, &s);
            (s, full)
        })
        .collect();

    let stylesheets = Mutex::new(Vec::<(usize, String)>::new());
    let images = Mutex::new(HashMap::<String, DecodedImage>::new());
    let scripts = Mutex::new(Vec::<(usize, String, String)>::new());

    std::thread::scope(|scope| {
        // Fetch CSS stylesheets in parallel (with in-memory cache)
        for (idx, full) in css_urls.iter().enumerate() {
            let stylesheets_ref = &stylesheets;
            scope.spawn(move || {
                if let Ok(c) = css_cache().lock() {
                    if let Some(hit) = c.get(full) {
                        if let Ok(mut guard) = stylesheets_ref.lock() {
                            guard.push((idx, hit.clone()));
                        }
                        return;
                    }
                }
                let agent = make_agent(6);
                let mut req = agent.get(full);
                if let Some(c) = cookie_header_for(full) {
                    req = req.header("Cookie", &c);
                }
                if let Ok(mut resp) = req.call() {
                    if let Ok(css_text) = resp
                        .body_mut()
                        .with_config()
                        .limit(2 * 1024 * 1024)
                        .read_to_string()
                    {
                        if let Ok(mut c) = css_cache().lock() {
                            if c.len() > 64 {
                                c.clear();
                            }
                            c.insert(full.clone(), css_text.clone());
                        }
                        if let Ok(mut guard) = stylesheets_ref.lock() {
                            guard.push((idx, css_text));
                        }
                    }
                }
            });
        }

        // Fetch images in parallel (chunked across up to 8 worker threads, with cache)
        let img_chunks = (unique_imgs.len().div_ceil(8)).max(1);
        for chunk in unique_imgs.chunks(img_chunks) {
            let images_ref = &images;
            scope.spawn(move || {
                let agent = make_agent(6);
                for (orig_src, full) in chunk {
                    if let Ok(c) = img_cache().lock() {
                        if let Some(hit) = c.get(full) {
                            if let Ok(mut guard) = images_ref.lock() {
                                guard.insert(orig_src.clone(), hit.clone());
                            }
                            continue;
                        }
                    }
                    if let Ok(mut resp) = agent.get(full).call() {
                        if let Ok(bytes) = resp
                            .body_mut()
                            .with_config()
                            .limit(4 * 1024 * 1024)
                            .read_to_vec()
                        {
                            if let Some(decoded) = decode_image_bytes(&bytes) {
                                if let Ok(mut c) = img_cache().lock() {
                                    if c.len() > 128 {
                                        c.clear();
                                    }
                                    c.insert(full.clone(), decoded.clone());
                                }
                                if let Ok(mut guard) = images_ref.lock() {
                                    guard.insert(orig_src.clone(), decoded);
                                }
                            }
                        }
                    }
                }
            });
        }

        // Fetch external scripts in parallel (preserving document order by idx, with cache)
        for (idx, (raw_src, full)) in script_urls.iter().enumerate() {
            let scripts_ref = &scripts;
            scope.spawn(move || {
                if let Ok(c) = js_cache().lock() {
                    if let Some(hit) = c.get(full) {
                        if let Ok(mut guard) = scripts_ref.lock() {
                            guard.push((idx, raw_src.clone(), hit.clone()));
                        }
                        return;
                    }
                }
                let agent = make_agent(8);
                let mut req = agent.get(full);
                if let Some(c) = cookie_header_for(full) {
                    req = req.header("Cookie", &c);
                }
                if let Ok(mut resp) = req.call() {
                    if let Ok(code) = resp
                        .body_mut()
                        .with_config()
                        .limit(6 * 1024 * 1024)
                        .read_to_string()
                    {
                        if !code.trim().is_empty() {
                            if let Ok(mut c) = js_cache().lock() {
                                if c.len() > 64 {
                                    c.clear();
                                }
                                c.insert(full.clone(), code.clone());
                            }
                            if let Ok(mut guard) = scripts_ref.lock() {
                                guard.push((idx, raw_src.clone(), code));
                            }
                        }
                    }
                }
            });
        }
    });

    let mut css_ordered = stylesheets.into_inner().unwrap_or_default();
    css_ordered.sort_by_key(|(idx, _)| *idx);
    let mut js_ordered = scripts.into_inner().unwrap_or_default();
    js_ordered.sort_by_key(|(idx, _, _)| *idx);

    Subresources {
        stylesheets: css_ordered.into_iter().map(|(_, s)| s).collect(),
        images: images.into_inner().unwrap_or_default(),
        scripts: js_ordered
            .into_iter()
            .map(|(_, raw, code)| (raw, code))
            .collect(),
    }
}

/// Fetches additional `<img>` resources discovered after JavaScript mutates the DOM.
pub fn fetch_images_only(
    final_url: &str,
    img_srcs: Vec<String>,
) -> HashMap<String, DecodedImage> {
    if img_srcs.is_empty() {
        return HashMap::new();
    }
    fetch_subresources(final_url, Vec::new(), img_srcs, Vec::new()).images
}

fn error_html(url: &str, err: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html>
<head><title>Sayfa Yüklenemedi</title>
<style>
  body {{ background-color: #14161c; color: #e6e8ee; margin: 0; padding: 48px 24px; }}
  .box {{ max-width: 640px; margin: 0 auto; background-color: #1c1f28; border: 1px solid #323746; border-radius: 12px; padding: 28px; }}
  h1 {{ color: #f97316; font-size: 26px; margin: 0 0 12px 0; }}
  .url {{ color: #9399a8; font-size: 13px; margin-bottom: 16px; }}
  .err {{ background-color: #12141a; color: #fca5a5; padding: 12px; border-radius: 8px; font-family: monospace; font-size: 13px; }}
  a {{ color: #fb923c; }}
</style>
</head>
<body>
  <div class="box">
    <h1>Sayfa Yüklenemedi</h1>
    <p class="url">{url}</p>
    <p class="err">{err}</p>
    <p style="margin-top: 18px;"><a href="oxide://home">← Oxide Ana Sayfaya Dön</a></p>
  </div>
</body>
</html>"#
    )
}

const HOME_PAGE_HTML: &str = r#"<!DOCTYPE html>
<html lang="tr">
<head>
<title>Oxide Engine — Ana Sayfa</title>
<style>
  body { background-color: #14161c; color: #e6e8ee; margin: 0; padding: 36px 24px; }
  .wrap { max-width: 820px; margin: 0 auto; }
  .hero { background-color: #1b1f29; border: 1px solid #2d3342; border-radius: 14px; padding: 28px 32px; margin-bottom: 22px; }
  .brand { font-size: 38px; font-weight: bold; color: #f97316; margin: 0 0 6px 0; }
  .sub { color: #9ca3af; font-size: 15px; margin: 0 0 16px 0; }
  .badge-row { display: flex; gap: 10px; margin-top: 12px; }
  .badge { background-color: #252b38; border: 1px solid #3a4254; border-radius: 8px; padding: 8px 12px; color: #e5e7eb; font-size: 13px; }
  .section-title { font-size: 18px; font-weight: bold; color: #f3f4f6; margin: 20px 0 10px 0; }
  .cards { display: flex; gap: 12px; margin-bottom: 14px; }
  .card { background-color: #1c202a; border: 1px solid #2e3444; border-radius: 10px; padding: 14px 16px; }
  .card a { color: #fb923c; font-weight: bold; font-size: 15px; text-decoration: none; }
  .card p { color: #9ca3af; font-size: 13px; margin: 6px 0 0 0; }
  .note { background-color: #181c24; border-left: 4px solid #f97316; padding: 12px 16px; color: #cbd5e1; font-size: 14px; margin-top: 18px; }
</style>
</head>
<body>
  <div class="wrap">
    <div class="hero">
      <div class="brand">Oxide Engine</div>
      <p class="sub">%100 sıfırdan saf Rust ile yazılmış tarayıcı motoru — Chromium yok, WebView2 yok, Servo yok.</p>
      <form action="https://lite.duckduckgo.com/lite/" method="get" style="display: flex; gap: 10px; margin: 16px 0 12px 0;">
        <input type="text" name="q" placeholder="Web'de ara (DuckDuckGo Lite)..." style="width: 540px; background-color: #14161c; color: #e6e8ee; border: 1px solid #3a4254; border-radius: 8px; font-size: 15px;" />
        <button type="submit" style="background-color: #f97316; color: #ffffff; border: 0; border-radius: 8px; font-size: 14px; width: 100px;">Ara</button>
      </form>
      <div class="badge-row">
        <div class="badge">Kendi HTML5 Parser</div>
        <div class="badge">Kendi CSS Kaskad</div>
        <div class="badge">Kendi OxideJS Motoru</div>
        <div class="badge">tiny-skia + fontdue</div>
      </div>
    </div>

    <div class="section-title">Hemen Test Et (Gerçek Siteler)</div>
    <div class="cards">
      <div class="card">
        <a href="https://example.com">example.com</a>
        <p>Klasik HTML + CSS test sayfası</p>
      </div>
      <div class="card">
        <a href="https://info.cern.ch">info.cern.ch</a>
        <p>Dünyanın ilk web sitesi (CERN)</p>
      </div>
      <div class="card">
        <a href="https://lite.duckduckgo.com/lite/">DuckDuckGo Lite</a>
        <p>Hafif web arama motoru</p>
      </div>
    </div>
    <div class="cards">
      <div class="card">
        <a href="https://news.ycombinator.com">Hacker News</a>
        <p>Teknoloji gündemi ve tartışmalar</p>
      </div>
      <div class="card">
        <a href="https://tr.wikipedia.org/wiki/Rust_(programlama_dili)">Wikipedia (Rust)</a>
        <p>Türkçe karakter &amp; uzun makale testi</p>
      </div>
      <div class="card">
        <a href="oxide://js-demo">oxide://js-demo (Canlı JS!)</a>
        <p>Sıfırdan yazdığımız OxideJS + canlı DOM testi</p>
      </div>
    </div>

    <div class="note">
      <strong>İpucu:</strong> Adres çubuğuna herhangi bir URL veya arama kelimesi yazıp <strong>Enter</strong>'a basabilirsin.
      <strong>Ctrl+T</strong> yeni sekme, <strong>Ctrl+W</strong> sekmeyi kapat, <strong>Ctrl+L</strong> adres çubuğu,
      <strong>Alt+Sol/Sağ</strong> geri/ileri, fare tekerleği ile kaydırma.
    </div>
  </div>
</body>
</html>"#;

const ABOUT_PAGE_HTML: &str = r#"<!DOCTYPE html>
<html lang="tr">
<head>
<title>Oxide Engine — Hakkında</title>
<style>
  body { background-color: #14161c; color: #e6e8ee; margin: 0; padding: 36px 24px; }
  .wrap { max-width: 760px; margin: 0 auto; background-color: #1b1f29; border: 1px solid #2d3342; border-radius: 14px; padding: 28px 32px; }
  h1 { color: #f97316; margin: 0 0 10px 0; }
  h2 { color: #f3f4f6; font-size: 18px; margin: 20px 0 8px 0; }
  p, li { color: #cbd5e1; font-size: 14px; }
  a { color: #fb923c; }
</style>
</head>
<body>
  <div class="wrap">
    <h1>Oxide Engine v0.1</h1>
    <p>Bu sayfa bile doğrudan bizim yazdığımız HTML ayrıştırıcı, CSS kaskad motoru, yerleşim motoru ve 2D çizici tarafından ekrana çiziliyor.</p>
    <h2>Mimari Katmanlar</h2>
    <ul>
      <li><strong>net.rs:</strong> HTTP/HTTPS istemcisi (native Windows TLS), aşamalı CSS ve görsel yükleme</li>
      <li><strong>html.rs &amp; dom.rs:</strong> Hata toleranslı HTML ayrıştırıcı ve DOM ağacı</li>
      <li><strong>css.rs &amp; style.rs:</strong> Seçici eşleme, özgüllük, kaskad ve miras</li>
      <li><strong>layout.rs:</strong> Box Model, metin sarma, Flexbox, etkileşimli formlar ve link hit-testing</li>
      <li><strong>paint.rs:</strong> HiDPI tiny-skia + fontdue piksel çizicisi</li>
    </ul>
    <p style="margin-top: 18px;"><a href="oxide://home">← Ana Sayfaya Dön</a></p>
  </div>
</body>
</html>"#;

const JS_DEMO_HTML: &str = r##"<!DOCTYPE html>
<html lang="tr">
<head>
<title>OxideJS — Canlı JavaScript + DOM Testi</title>
<style>
  body { background-color: #14161c; color: #e6e8ee; margin: 0; padding: 36px 24px; }
  .wrap { max-width: 760px; margin: 0 auto; background-color: #1b1f29; border: 1px solid #2d3342; border-radius: 14px; padding: 28px 32px; }
  h1 { color: #f97316; margin: 0 0 8px 0; }
  .sub { color: #9ca3af; font-size: 14px; margin-bottom: 20px; }
  .panel { background-color: #14161c; border: 1px solid #2e3444; border-radius: 10px; padding: 18px; margin-bottom: 16px; }
  .big { font-size: 28px; font-weight: bold; color: #38bdf8; margin: 6px 0 14px 0; }
  .warn { background-color: #7f1d1d; color: #fecaca; padding: 12px; border-radius: 8px; margin-bottom: 16px; }
  .ok { background-color: #14532d; color: #bbf7d0; padding: 10px 14px; border-radius: 8px; margin-bottom: 16px; font-size: 14px; }
  a { color: #fb923c; }
</style>
</head>
<body>
  <div class="wrap">
    <h1>OxideJS Canlı DOM Demo</h1>
    <p class="sub">Bu sayfadaki tüm etkileşimler %100 sıfırdan yazdığımız kendi JavaScript motorumuz (OxideJS) tarafından çalıştırılıyor.</p>

    <div id="no-js" class="warn">JavaScript çalışmadı!</div>
    <div id="js-status" class="ok">Başlatılıyor...</div>

    <div class="panel">
      <div id="counter" class="big">Sayaç: 0</div>
      <button type="button" id="btn-inc" style="background-color: #f97316; color: #ffffff; border: 0; width: 120px;">+1 Artır</button>
      <button type="button" id="btn-dec" style="background-color: #334155; color: #ffffff; border: 0; width: 120px;">-1 Azalt</button>
      <button type="button" id="btn-reset" style="background-color: #475569; color: #ffffff; border: 0; width: 110px;">Sıfırla</button>
    </div>

    <div class="panel">
      <div style="font-weight: bold; margin-bottom: 10px;">Dinamik DOM Öğesi Ekleme (createElement + appendChild)</div>
      <button type="button" id="btn-add" style="background-color: #22c55e; color: #ffffff; border: 0; width: 170px;">+ Yeni Öğe Ekle</button>
      <ul id="items"></ul>
    </div>

    <p><a href="oxide://home">← Ana Sayfaya Dön</a> &nbsp;·&nbsp; <a href="oxide://about">oxide://about</a></p>
  </div>

  <script>
    // 1. Hide fallback warning on load (just like real websites!)
    let warn = document.getElementById("no-js");
    warn.style.display = "none";
    document.getElementById("js-status").textContent = "✓ OxideJS aktif — DOM canlı olarak güncellendi! (F12 ile Konsolu aç)";
    console.log("OxideJS başlatıldı:", Date.now());

    // 2. Interactive counter persisted in localStorage!
    let saved = localStorage.getItem("demo_count");
    let count = saved ? parseInt(saved) : 0;
    if (isNaN(count)) { count = 0; }
    let counterEl = document.getElementById("counter");
    function updateCounter() {
      counterEl.textContent = "Sayaç: " + count;
      localStorage.setItem("demo_count", String(count));
      if (count > 0) {
        counterEl.style.color = "#22c55e";
      } else if (count < 0) {
        counterEl.style.color = "#f87171";
      } else {
        counterEl.style.color = "#38bdf8";
      }
    }
    updateCounter();

    // 3. setTimeout async timer test
    setTimeout(() => {
      console.log("setTimeout(800ms) tetiklendi!");
      document.getElementById("js-status").textContent = "✓ OxideJS + localStorage + setTimeout aktif! (F12 ile Konsolu aç)";
    }, 800);

    document.getElementById("btn-inc").addEventListener("click", () => {
      count++;
      updateCounter();
    });
    document.getElementById("btn-dec").addEventListener("click", () => {
      count--;
      updateCounter();
    });
    document.getElementById("btn-reset").addEventListener("click", () => {
      count = 0;
      updateCounter();
    });

    // 3. Dynamic createElement + appendChild
    let itemNum = 0;
    document.getElementById("btn-add").addEventListener("click", () => {
      itemNum++;
      let li = document.createElement("li");
      li.textContent = "OxideJS tarafından oluşturulan öğe #" + itemNum;
      document.getElementById("items").appendChild(li);
    });
  </script>
</body>
</html>"##;

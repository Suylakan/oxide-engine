//! `view-source:`: the text of a page as the server sent it, with colours and line numbers.

use crate::net::{self, Request, Response, escape_html};

pub const SCHEME: &str = "view-source:";
/// Longer texts are cut off, and from the second size on they have no colours.
const MOST: usize = 8 << 20;
const COLORS: usize = 2 << 20;
/// Pieces with a colour; each becomes an element. What comes after them stays black.
const MARKS: usize = 100_000;

/// The address of the source of a page. None for pages that have none.
pub fn address(url: &str) -> Option<String> {
    ["http://", "https://", "file://", "data:"].iter().any(|p| url.starts_with(p)).then(|| format!("{SCHEME}{url}"))
}

/// Gets what `inner` names and shows its text.
pub fn load(req: &Request, inner: &str) -> Response {
    let bad = |text: &str| net::notice(&req.url, "Kaynak gösterilemiyor", text);
    if address(inner).is_none() {
        return bad("Bu adresin kaynağı yok.");
    }
    // As if it was to be saved: the answer comes as it is.
    let r = net::load_document(&Request { url: inner.into(), save: Some(String::new()), ..req.clone() });
    if let Some(e) = &r.error {
        return bad(e);
    }
    if r.notice {
        return Response { url: req.url.clone(), ..r };
    }
    let kind = r.header("content-type").unwrap_or("text/html").to_ascii_lowercase();
    let is_text = kind.starts_with("text/") || ["html", "xml", "json", "javascript", "ecmascript"].iter().any(|k| kind.contains(k));
    if !is_text {
        return bad("Bu adresteki şey metin değil.");
    }
    let mut r = Response { body: r.rest.as_ref().and_then(|b| net::read_body(b.open()?).ok()).unwrap_or_else(|| r.body.clone()), rest: None, ..r };
    let mut text = r.text();
    let cut = text.len() > MOST;
    if cut {
        text.truncate((0..=MOST).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0));
    }
    let marks = if text.len() > COLORS || !(kind.contains("html") || kind.contains("xml")) { vec![(text.len(), "", None)] } else { colors(&text) };
    let url = format!("{SCHEME}{}", r.url);
    r.body = show(&url, &r.url, &text, &marks, cut).into_bytes();
    r.headers = vec![("content-type".into(), "text/html; charset=utf-8".into())];
    (r.url, r.status) = (url, 200);
    r
}

/// Where a piece ends, its class, and the address it names.
type Mark = (usize, &'static str, Option<(usize, usize)>);

/// Cuts HTML into pieces the way a tokenizer does.
fn colors(s: &str) -> Vec<Mark> {
    let b = s.as_bytes();
    let mut v: Vec<Mark> = vec![];
    let mut i = 0;
    let find = |from: usize, what: &str| s[from..].find(what).map_or(s.len(), |k| from + k);
    while i < b.len() {
        if v.len() > MARKS {
            v.push((s.len(), "", None));
            break;
        }
        if b[i] != b'<' {
            i = find(i, "<");
            v.push((i, "", None));
            continue;
        }
        let next = b.get(i + 1).copied().unwrap_or(b' ');
        if s[i..].starts_with("<!--") {
            i = (find(i + 4, "-->") + 3).min(s.len());
            v.push((i, "c", None));
            continue;
        }
        if next == b'!' || next == b'?' {
            i = (find(i, ">") + 1).min(s.len());
            v.push((i, "d", None));
            continue;
        }
        let start = i + 1 + (next == b'/') as usize;
        if !b.get(start).is_some_and(u8::is_ascii_alphabetic) {
            i += 1;
            v.push((i, "", None));
            continue;
        }
        let end = |mut k: usize, stop: &[u8]| {
            while k < b.len() && !stop.contains(&b[k]) && !b[k].is_ascii_whitespace() {
                k += 1;
            }
            k
        };
        i = end(start, b"/>");
        let name = s[start..i].to_ascii_lowercase();
        v.push((i, "t", None));
        // Attributes up to the end of the tag.
        while i < b.len() && b[i] != b'>' {
            if b[i].is_ascii_whitespace() || b[i] == b'/' || b[i] == b'=' {
                i += 1;
                continue;
            }
            v.push((i, "", None));
            let from = i;
            i = end(i, b"=/>").max(i + 1);
            while !s.is_char_boundary(i) {
                i += 1;
            }
            let attr = s[from..i].to_ascii_lowercase();
            v.push((i, "a", None));
            let mut k = i;
            while b.get(k).is_some_and(u8::is_ascii_whitespace) {
                k += 1;
            }
            if b.get(k) != Some(&b'=') {
                continue;
            }
            k += 1;
            while b.get(k).is_some_and(u8::is_ascii_whitespace) {
                k += 1;
            }
            v.push((k, "", None));
            let (from, to) = match b.get(k) {
                Some(&q @ (b'"' | b'\'')) => {
                    let to = find(k + 1, if q == b'"' { "\"" } else { "'" });
                    i = (to + 1).min(s.len());
                    (k + 1, to)
                }
                _ => {
                    i = end(k, b">");
                    (k, i)
                }
            };
            let link = matches!(attr.as_str(), "href" | "src" | "action" | "data" | "poster" | "xlink:href") && to > from;
            if link {
                v.push((from, "v", None));
                v.push((to, "v", Some((from, to))));
            }
            v.push((i, "v", None));
        }
        i = (i + 1).min(s.len());
        v.push((i, "t", None));
        // What stands in these is not markup.
        if next != b'/' && matches!(name.as_str(), "script" | "style" | "textarea" | "title") {
            let low = s[i..].as_bytes();
            let close = format!("</{name}");
            let n = low.windows(close.len()).position(|w| w.eq_ignore_ascii_case(close.as_bytes())).unwrap_or(low.len());
            i += n;
            v.push((i, "s", None));
        }
    }
    v
}

fn show(url: &str, base: &str, text: &str, marks: &[Mark], cut: bool) -> String {
    let mut o = String::with_capacity(text.len() * 2 + 2000);
    o += &format!("<!DOCTYPE html>\n<html lang=\"tr\"><head><meta charset=\"utf-8\"><title>{}</title><style>{}{STYLE}</style></head><body>", escape_html(url), crate::theme::PAGE_COLORS);
    if cut {
        o += "<p>Metin çok uzun: yalnız başı gösteriliyor.</p>";
    }
    let mut line = 1;
    let open = |o: &mut String, n: usize| *o += &format!("<div><i data-n=\"{n}\"></i>");
    open(&mut o, line);
    let mut from = 0;
    for &(to, class, link) in marks {
        if to <= from {
            continue;
        }
        let target = link.map(|(a, b)| net::resolve_url(base, &unescape(&text[a..b]))).filter(|u| u.starts_with("http://") || u.starts_with("https://"));
        for (i, l) in text[from..to].split('\n').enumerate() {
            if i > 0 {
                line += 1;
                o += "\n</div>";
                open(&mut o, line);
            }
            let l = l.strip_suffix('\r').unwrap_or(l);
            if l.is_empty() {
                continue;
            }
            match (&target, class) {
                (Some(u), _) => o += &format!("<a href=\"{}\">{}</a>", escape_html(u), escape_html(l)),
                (_, "") => o += &escape_html(l),
                _ => o += &format!("<b class={class}>{}</b>", escape_html(l)),
            }
        }
        from = to;
    }
    o + "\n</div></body></html>"
}
/// The few names that stand in addresses.
fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

const STYLE: &str = r#"
:root { --t: #7a1fa2; --a: #995000; --v: #1a4fc4; --c: #2e7d32; --s: #5b6472; }
@media (prefers-color-scheme: dark) { :root { --t: #d6a3f5; --a: #f0b26b; --v: #8ab4f8; --c: #81c995; --s: #b9c0cc; } }
body { margin: 0; background: var(--bg); color: var(--text); font: 13px/1.45 Consolas, monospace; }
p { margin: 0; padding: 8px 16px; background: var(--card); color: var(--bad); font-family: "Segoe UI", sans-serif; }
div { white-space: pre-wrap; overflow-wrap: anywhere; padding-left: 64px; position: relative; }
i { position: absolute; left: 0; width: 48px; text-align: right; color: var(--soft); font-style: normal; }
i::before { content: attr(data-n); }
b { font-weight: normal; }
.t { color: var(--t); } .a { color: var(--a); } .v, a { color: var(--v); } .c { color: var(--c); } .d { color: var(--soft); } .s { color: var(--s); }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_cut_into_pieces() {
        let see = |s: &str| {
            let mut from = 0;
            let v: Vec<String> = colors(s)
                .into_iter()
                .filter_map(|(to, c, l)| {
                    let t = (to > from).then(|| format!("{c}{}:{}", if l.is_some() { "*" } else { "" }, &s[from..to]));
                    from = from.max(to);
                    t
                })
                .collect();
            assert_eq!(from, s.len(), "{s}");
            v.join("|")
        };
        assert_eq!(see("<!DOCTYPE html><p class=x>a < b</p>"), "d:<!DOCTYPE html>|t:<p|: |a:class|:=|v:x|t:>|:a |:<|: b|t:</p|t:>");
        assert_eq!(see("<a href=\"/ü?a&amp;b\" hidden>x"), "t:<a|: |a:href|:=|v:\"|v*:/ü?a&amp;b|v:\"|: |a:hidden|t:>|:x");
        assert_eq!(see("<script>if (a<b) '</p>'</script><!-- <b> -->"), "t:<script|t:>|s:if (a<b) '</p>'|t:</script|t:>|c:<!-- <b> -->");
        // Very much of it is not coloured to its end.
        let long = "<b>x".repeat(MARKS);
        let v = colors(&long);
        assert!(v.len() < MARKS + 10 && v.last().unwrap().0 == long.len());
        // Whatever breaks off in the middle.
        for s in ["<", "</", "<a", "<a ", "<a b", "<a b=", "<a b='", "<a b='ü", "<a ü=ü", "<!--", "<!", "<title>x", "a<a/=b=c>", "<a =\u{1F600}>"] {
            see(s);
        }
    }

    #[test]
    fn sources_are_only_text() {
        let get = |u: &str| net::load_document(&Request::get(&net::normalize_input(u), "*/*"));
        let r = get("view-source:data:text/html,<img src=x onerror=alert(1)>%0A<a href='https://a.test/?a%26amp;b'>x</a><a href='javascript:1'>y</a>");
        assert!(r.ok() && r.url.starts_with("view-source:data:"));
        let t = r.text();
        assert!(!t.contains("<img") && t.contains("<b class=t>&lt;img</b>") && t.contains("data-n=\"2\"") && !t.contains("data-n=\"3\""), "{t}");
        assert!(t.contains("href=\"https://a.test/?a&amp;b\"") && !t.contains("href=\"javascript"));
        // Text that is not markup, and what is not text.
        assert!(get("view-source:data:text/plain,<b>").text().contains("&lt;b&gt;"));
        assert!(get("view-source:data:image/png,x").notice && get("view-source:about:blank").url == "about:blank");
        assert_eq!(net::normalize_input(" View-Source:example.com/a "), "view-source:https://example.com/a");
        assert_eq!(net::normalize_input("view-source:view-source:oxide://settings"), "oxide://settings");
        assert!(net::is_local("view-source:https://a.test/") && address("oxide://settings").is_none());
    }
}

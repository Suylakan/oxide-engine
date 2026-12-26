//! `oxide://settings`: what the user can choose, and deleting what the browser remembers.
//! Every change carries a key that only this page knows, so that an address alone, from a
//! page, another program or a note of somebody, changes nothing.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use crate::net::{self, escape_html};
use crate::{downloads, profile, theme};

/// Counts changes, so that the windows notice them.
static CHANGES: AtomicU64 = AtomicU64::new(1);
/// What was just done, for the next look at the page.
static NOTE: Mutex<String> = Mutex::new(String::new());

/// How often the history was cleared. The windows forget their closed tabs then.
pub static FORGOTTEN: AtomicU64 = AtomicU64::new(0);

pub fn changes() -> u64 {
    CHANGES.load(Relaxed)
}
pub fn key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| {
        let mut b = [0u8; 16];
        crate::web::sys::random(&mut b);
        b.iter().map(|b| format!("{b:02x}")).collect()
    })
}

/// The address of the page that a new window starts with.
pub fn start_page() -> String {
    let own = profile::setting("start-own").filter(|_| profile::setting("start").as_deref() == Some("own"));
    own.map_or("oxide://home".into(), |a| net::normalize_input(&a))
}
/// Whether the tabs of the last time come back by themselves.
pub fn restores() -> bool {
    profile::setting("start").as_deref() == Some("last")
}
pub fn asks_where() -> bool {
    profile::setting("ask").as_deref() == Some("1")
}

/// Does what a form of the page asks for. None: done, and the page is to be shown anew.
pub fn answer(fields: &[(String, String)]) -> Option<String> {
    let field = |k: &str| fields.iter().find(|f| f.0 == k).map(|f| f.1.trim());
    let set = |k: &str, v: &str| profile::set(k, v);
    if field("key") != Some(key()) {
        return Some(page(None));
    }
    let bad = |part: &'static str, text: &str, value: &str| Some(page(Some((part, text, value))));
    match field("part")? {
        "start" => {
            let (how, own) = (field("start")?, field("own").unwrap_or(""));
            if how == "own" && (own.is_empty() || net::is_local(own)) {
                return bad("start", "Buraya bir web adresi yazmalısın.", own);
            }
            set("start", how);
            if how == "own" {
                set("start-own", own);
            }
        }
        "look" => {
            set("theme", field("theme")?);
            theme::choose();
        }
        "search" => {
            let (id, own) = (field("search")?, field("own").unwrap_or(""));
            if id == "own" && !net::is_template(own) {
                return bad("search", "Bu adres kullanılamaz: http:// ya da https:// ile başlamalı ve aranan sözcüklerin yerinde %s bulunmalı.", own);
            }
            set("search", id);
            if id == "own" {
                set("search-own", own);
            }
        }
        "files" => {
            let mut dir = field("folder").unwrap_or("").to_string();
            if field("pick").is_some() {
                // This runs on a thread of the network, so nothing else waits for the dialog.
                dir = crate::win::pick_folder(crate::win::owner(), "İndirilenler nereye kaydedilsin?")?.to_string_lossy().into_owned();
            }
            let path = std::path::Path::new(&dir);
            if !dir.is_empty() && !(path.is_absolute() && path.is_dir()) {
                return bad("files", "Böyle bir klasör yok.", &dir);
            }
            // The usual folder is not written down, so that it may move with the user.
            set("downloads", if downloads::usual_folder().is_some_and(|u| u == path) { "" } else { &dir });
            set("ask", if field("ask").is_some() { "1" } else { "" });
        }
        "print" => {
            set("print-grounds", if field("grounds").is_some() { "1" } else { "" });
            set("print-notes", if field("notes").is_some() { "" } else { "0" });
        }
        "privacy" => set("cookies", if field("guests").is_some() { "own" } else { "" }),
        "clear" => {
            let since = field("since").and_then(|h| h.parse::<u64>().ok()).map_or(0, |h| profile::now().saturating_sub(h.saturating_mul(3600)));
            let mut done = vec![];
            for (k, name) in [("history", "geçmiş"), ("sites", "çerezler ve site verileri"), ("cache", "önbellek"), ("downloads", "indirme listesi")] {
                if field(k).is_none() {
                    continue;
                }
                done.push(name);
                match k {
                    "history" => {
                        profile::clear_history(since);
                        FORGOTTEN.fetch_add(1, Relaxed);
                    }
                    "sites" => {
                        net::forget_cookies(None, since);
                        crate::web::sys::forget_storage(None, since);
                    }
                    "cache" => net::forget_cache(),
                    _ => downloads::clear(since, net::context().private),
                }
            }
            *NOTE.lock().unwrap() = if done.is_empty() { "Silinecek bir şey seçilmedi.".into() } else { format!("Silindi: {}.", done.join(", ")) };
        }
        _ => {}
    }
    CHANGES.fetch_add(1, Relaxed);
    None
}

/// `bad`: the part whose value cannot be used, what to say about it, and the value.
fn page(bad: Option<(&str, &str, &str)>) -> String {
    let get = |k: &str| profile::setting(k).unwrap_or_default();
    let on = |b: bool| if b { " checked" } else { "" };
    let wrong = |part: &str| bad.filter(|b| b.0 == part);
    let row = |name: &str, id: &str, now: &str, text: &str, more: &str| format!("<label><input type=radio name={name} value={id}{}><b>{text}</b>{more}</label>", on(id == now));
    let small = |t: &str| format!("<small>{t}</small>");
    // Whoever writes something there wants it to count.
    let field = |name: &str, value: &str, hint: &str| format!("<input type=text onfocus=\"const r = this.parentNode.querySelector('input[type=radio]'); if (r) r.checked = true\" name={name} value=\"{}\" placeholder=\"{hint}\" aria-label=\"{hint}\">", escape_html(value));
    let section = |part: &str, title: &str, text: &str, rows: String, button: &str| {
        let note = wrong(part).map_or(String::new(), |b| format!("<p class=bad>{}</p>", escape_html(b.1)));
        format!("<form method=post action=\"oxide://settings\" id={part}><input type=hidden name=key value={}><input type=hidden name=part value={part}><h2>{title}</h2><p>{text}</p>{rows}{note}<button>{button}</button></form>", key())
    };
    let pick = |k: &str, all: &[&'static str]| {
        let now = get(k);
        all.iter().find(|a| **a == now).copied().unwrap_or(all[0])
    };

    let now = if wrong("start").is_some() { "own" } else { pick("start", &["home", "last", "own"]) };
    let own = field("own", wrong("start").map_or(&get("start-own"), |b| b.2), "https://ornek.com");
    let start = row("start", "home", now, "Ana sayfa", "") + &row("start", "last", now, "Kaldığım yer", &small("son açık sekmeler geri gelir")) + &row("start", "own", now, "Şu adres", &own);

    let now = pick("theme", &["system", "light", "dark"]);
    let look = row("theme", "system", now, "Windows gibi", &small(if crate::win::dark() { "şimdi koyu" } else { "şimdi açık" })) + &row("theme", "light", now, "Açık", "") + &row("theme", "dark", now, "Koyu", "");

    let now = if wrong("search").is_some() { "own".to_string() } else { get("search") };
    let now = if now == "own" || net::ENGINES.iter().any(|e| e.0 == now) { &now } else { net::ENGINES[0].0 };
    let engines: String = net::ENGINES.iter().map(|(id, name, a)| row("search", id, now, name, &small(&net::host_of(a).unwrap_or_default()))).collect();
    let own = field("own", wrong("search").map_or(&get("search-own"), |b| b.2), "https://ornek.com/ara?q=%s");
    let search = engines + &row("search", "own", now, "Kendi adresim", &own);

    let usual = downloads::usual_folder().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = Some(get("downloads")).filter(|d| !d.is_empty()).unwrap_or(usual);
    let files = format!("<label><b>Klasör</b>{}<button name=pick value=1 class=plain>Seç…</button></label>", field("folder", wrong("files").map_or(&dir, |b| b.2), "Klasör"))
        + &format!("<label><input type=checkbox name=ask value=1{}><b>Her dosyada nereye kaydedileceğini sor</b></label>", on(asks_where()));

    let print = format!("<label><input type=checkbox name=notes value=1{}><b>Kenarlara başlık, adres, tarih ve sayfa numarası yaz</b></label>", on(get("print-notes") != "0"))
        + &format!("<label><input type=checkbox name=grounds value=1{}><b>Arka planları da yazdır</b>{}</label>", on(get("print-grounds") == "1"), small("daha çok mürekkep harcar"));

    let privacy = format!("<label><input type=checkbox name=guests value=1{}><b>Üçüncü taraf çerezlerini engelle</b>{}</label>", on(net::blocks_guests()), small("bir sayfaya gömülü başka siteler seni tanıyamaz; bazı sitelerde oturum açma bozulabilir"));

    let clear: String = [("history", "Geçmiş"), ("sites", "Çerezler ve site verileri"), ("cache", "Önbellek"), ("downloads", "İndirme listesi")].iter().map(|(k, t)| format!("<label><input type=checkbox name={k} value=1><b>{t}</b>{}</label>", small(match *k {
        "sites" => "sitelerdeki oturumların kapanır",
        "cache" => "her zaman tümü silinir",
        "downloads" => "dosyalar yerinde kalır",
        _ => "",
    }))).collect();
    let clear = clear + "<label><b>Zaman aralığı</b><select name=since><option value=1>Son bir saat<option value=24>Son 24 saat<option value=168>Son 7 gün<option value=720>Son 30 gün<option value=all selected>Tüm zamanlar</select></label>";

    let note = std::mem::take(&mut *NOTE.lock().unwrap());
    let note = if note.is_empty() { note } else { format!("<p class=note role=status>{}</p>", escape_html(&note)) };
    let all = [
        section("start", "Başlangıç", "Tarayıcı açılınca ne gelsin?", start, "Kaydet"),
        section("look", "Görünüm", "Pencerenin renkleri. Koyu görünümü olan siteler de buna uyar.", look, "Kaydet"),
        section("search", "Arama motoru", "Adres çubuğu, ana sayfa ve sağ tıkla arama bunu kullanır.", search, "Kaydet"),
        section("files", "İndirilenler", "İndirdiğin dosyalar buraya kaydedilir.", files, "Kaydet"),
        section("print", "Yazdırma", "Yazıcı ve PDF dosyaları için.", print, "Kaydet"),
        section("privacy", "Gizlilik", "", privacy, "Kaydet"),
        section("clear", "Verileri temizle", "Seçtiklerin bu bilgisayardan silinir. Bu geri alınamaz.", clear, "Seçilenleri sil"),
    ];
    format!("<!DOCTYPE html>\n<html lang=\"tr\"><head><title>Ayarlar</title><style>{}{STYLE}</style></head><body><h1>Ayarlar</h1>{note}{}</body></html>", theme::PAGE_COLORS, all.concat())
}

const STYLE: &str = r#"
body { font-family: "Segoe UI", sans-serif; background: var(--bg); color: var(--text); margin: 0 auto; max-width: 720px; padding: 36px 24px; }
h1 { color: var(--accent); font-size: 28px; margin: 0 0 18px; }
form { background: var(--card); border: 1px solid var(--line); border-radius: 14px; padding: 22px 26px; margin-bottom: 18px; }
h2 { font-size: 18px; margin: 0 0 4px; }
p { color: var(--soft); font-size: 14px; margin: 0 0 14px; }
.bad { color: var(--bad); margin: 10px 0 0; }
.note { background: var(--card); border: 1px solid var(--accent); border-radius: 10px; color: var(--text); padding: 12px 18px; margin-bottom: 18px; }
label { display: flex; align-items: center; gap: 10px; padding: 10px 4px; border-top: 1px solid var(--line); font-size: 15px; }
label b { font-weight: 600; flex: none; }
small { color: var(--soft); font-size: 13px; }
input[type=text], select { background: var(--field); color: var(--text); border: 1px solid var(--line); border-radius: 8px; padding: 8px 12px; font-size: 14px; }
input[type=text] { flex: 1; min-width: 0; }
button { background: var(--accent); color: #fff; border: 0; border-radius: 8px; font-size: 14px; padding: 9px 22px; margin-top: 16px; cursor: pointer; }
.plain { background: var(--row); color: var(--text); margin: 0; padding: 8px 14px; }
"#;

/// Settings hold for all tests at once, so those that change them or depend on them take turns.
#[cfg(test)]
pub fn only_me() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(q: &str) -> net::Response {
        net::load_document(&net::Request { body: Some(q.as_bytes().to_vec()), ..net::Request::get("oxide://settings", "*/*") })
    }

    #[test]
    fn only_the_page_itself_changes_settings() {
        let _one = only_me();
        let k = key();
        // An address is not enough, whoever wrote it.
        for u in ["oxide://settings?part=files&folder=C%3A%5C&ask=1", "oxide://settings?key=0&part=files&ask=1"] {
            assert!(net::load_document(&net::Request::get(u, "*/*")).ok() && !asks_where(), "{u}");
        }
        assert!(send(&format!("key={k}&part=files&folder=&ask=1")).url == "oxide://settings#files" && asks_where());
        assert!(send(&format!("key={k}&part=files&folder=Z%3A%5Cyok&ask=1")).text().contains("Böyle bir klasör yok"));
        assert!(send(&format!("key={k}&part=files&folder=")).ok() && !asks_where());
        // The start page has to be one of the web.
        for own in ["", "file:///C:/", "oxide://settings"] {
            assert!(send(&format!("key={k}&part=start&start=own&own={}", net::percent_encode(own))).text().contains("web adresi yazmalısın"));
        }
        assert_eq!(start_page(), "oxide://home");
        send(&format!("key={k}&part=start&start=own&own=ornek.com%2Fa"));
        assert_eq!((start_page().as_str(), restores()), ("https://ornek.com/a", false));
        send(&format!("key={k}&part=start&start=last"));
        assert_eq!((start_page().as_str(), restores()), ("oxide://home", true));
        send(&format!("key={k}&part=start&start=home"));
    }
}

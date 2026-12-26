//! Tests of the window as a whole: tabs, sessions, private windows, downloads, the address bar.

use std::io::{Read, Write};
use std::sync::atomic::AtomicUsize;

use super::panel::Panel;
use super::session::Saved;
use super::tests::{Driver, page, site};
use super::*;
use crate::downloads::{self, State};
use crate::settings::only_me;

const NONE: Mods = (false, false, false);
const BOTH: Mods = (true, true, false);

fn saved(url: &str, title: &str) -> Saved {
    Saved { urls: vec![url.into()], at: 0, title: title.into(), pinned: false, zoom: 100 }
}
fn titles(a: &App) -> String {
    a.tabs.iter().map(|t| if t.pinned { t.title.to_uppercase() } else { t.title.clone() }).collect::<Vec<_>>().join(" ")
}
/// A window with sleeping tabs of these names.
fn window(names: &str) -> Driver {
    let mut d = Driver::new("about:blank");
    let tabs: Vec<Saved> = names.split(' ').map(|n| saved(&page(&format!("<title>{n}</title>")), n)).collect();
    d.app.tabs.clear();
    d.app.begin(Opening { tabs: (tabs, 0), ..Default::default() });
    d
}
fn center(r: Rect) -> (f32, f32) {
    (r.x + r.width * 0.5, r.y + r.height * 0.5)
}
fn html(s: &str) -> (String, String) {
    ("200 OK\r\nContent-Type: text/html; charset=utf-8".into(), format!("<!DOCTYPE html><style>body{{margin:0}}</style>{s}"))
}
/// Chooses an entry of the open menu by the beginning of its name.
fn choose(d: &mut Driver, name: &str) {
    let m = d.app.menu.as_ref().expect("menu");
    let i = m.items.iter().position(|i| i.0.starts_with(name)).unwrap_or_else(|| panic!("no {name}"));
    let (x, y) = (m.area.x + 20.0, m.area.y + 4.0 + ROW_H * (i as f32 + 0.5));
    d.click(x, y, 0);
}

#[test]
fn restored_tabs_load_when_they_are_looked_at() {
    let hits = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    let own = site("127.0.0.1", move |path, _| {
        // The icon is asked for whenever there is time.
        seen.fetch_add(!path.contains("favicon") as usize, Relaxed);
        html(&format!("<title>{path}</title>"))
    });
    let mut d = Driver::new("about:blank");
    d.app.tabs.clear();
    let tabs = vec![Saved { urls: vec![format!("{own}/1"), format!("{own}/2"), format!("{own}/3")], at: 1, title: "iki".into(), pinned: true, zoom: 150 }, saved(&format!("{own}/a"), "a")];
    d.app.begin(Opening { tabs: (tabs, 1), ..Default::default() });
    assert_eq!(titles(&d.app), "IKI a");
    d.until("the one in front", |a| a.tabs[a.active].frame.is_some() && !a.tabs[a.active].loading);
    let n = hits.load(Relaxed);
    d.run(Duration::from_millis(200));
    assert_eq!((hits.load(Relaxed), d.app.tabs.iter().filter(|t| t.asleep).count()), (n, 1), "only one loads");
    // The other one comes with its history and its size.
    let i = d.app.tabs.iter().position(|t| t.asleep).unwrap();
    assert!(d.app.tabs[i].back && d.app.tabs[i].forward);
    d.app.activate(i);
    d.until("page", |a| a.tabs[a.active].title.starts_with('/') && !a.tabs[a.active].loading && a.tabs[a.active].frame.is_some());
    assert!((d.tab().zoom - 1.5).abs() < 0.01 && d.tab().back && d.tab().forward);
    let first = d.tab().title.clone();
    d.press("ArrowLeft", (false, false, true));
    d.until("history", |a| a.tabs[a.active].title != first && !a.tabs[a.active].loading);
    assert_eq!((d.tab().url.clone(), d.tab().back), (format!("{own}/1"), false));
    assert_eq!(d.app.group().0.iter().map(|t| t.urls.len()).collect::<Vec<_>>(), [3, 1]);
}

#[test]
fn tabs_of_a_crash_are_offered() {
    let offer = vec![(vec![saved(&page("<title>bir</title>"), "bir"), saved(&page("<title>iki</title>"), "iki")], 1), (vec![saved("https://c.test/", "c")], 0)];
    let open = |yes: bool| {
        let mut d = Driver::new("about:blank");
        d.app.tabs.clear();
        d.app.begin(Opening { urls: vec![HOME.into()], offer: offer.clone(), ..Default::default() });
        d.ready();
        let height = d.app.page_area().height;
        d.app.draw();
        let (x, y) = center(d.app.offer_buttons()[!yes as usize]);
        d.click(x, y, 0);
        assert!(d.app.offer.is_empty() && d.app.page_area().height > height);
        d
    };
    let mut d = open(true);
    // The start page made room, and the second window is asked for.
    assert_eq!((titles(&d.app).as_str(), d.app.active), ("bir iki", 1));
    assert!(matches!(&d.app.requests[..], [Window::New(o)] if o.tabs == offer[1]));
    d.title("iki");
    assert!(d.app.tabs[0].asleep);
    let d = open(false);
    assert_eq!((d.app.tabs.len(), d.app.requests.len()), (1, 0));
}

#[test]
fn tabs_are_moved_pinned_and_closed() {
    let mut d = window("a b c d e");
    assert_eq!(titles(&d.app), "a b c d e");
    let drag = |d: &mut Driver, from: usize, by: f32| {
        let (x, y) = center(d.app.tab_rect(from));
        d.at(x, y);
        d.app.mouse_button(0, true, NONE);
        d.at(x + by * 0.5, y);
        d.at(x + by, y + 30.0);
        d.app.draw();
        d.app.mouse_button(0, false, NONE);
    };
    let step = d.app.strip().2;
    drag(&mut d, 1, step * 2.0);
    assert_eq!((titles(&d.app).as_str(), d.app.active), ("a c d b e", 3));
    drag(&mut d, 3, -9999.0);
    assert_eq!((titles(&d.app).as_str(), d.app.active), ("b a c d e", 0));
    // A shaking hand moves nothing.
    drag(&mut d, 2, 3.0);
    assert_eq!((titles(&d.app).as_str(), d.app.active), ("b a c d e", 2));
    // A tab in the background is pinned from its menu.
    let menu = |d: &mut Driver, i: usize, name: &str| {
        let (x, y) = center(d.app.tab_rect(i));
        d.click(x, y, 2);
        choose(d, name);
    };
    menu(&mut d, 4, "Sabitle");
    menu(&mut d, 4, "Sabitle");
    assert_eq!((titles(&d.app).as_str(), d.app.active), ("E D b a c", 4));
    // Pinned ones stay among themselves, and have no button to close them.
    drag(&mut d, 0, 9999.0);
    assert_eq!((titles(&d.app).as_str(), d.app.active), ("D E b a c", 1));
    drag(&mut d, 4, -9999.0);
    assert_eq!((titles(&d.app).as_str(), d.app.active), ("D E c b a", 2));
    let r = d.app.tab_rect(0);
    d.click(r.x + r.width - 6.0, r.y + 14.0, 0);
    assert_eq!((d.app.tabs.len(), d.app.active), (5, 0));
    menu(&mut d, 2, "Sağdaki");
    assert_eq!(titles(&d.app), "D E c");
    d.press("T", BOTH);
    d.press("T", BOTH);
    assert_eq!(titles(&d.app), "D E c b a");
    menu(&mut d, 3, "Diğer");
    assert_eq!((titles(&d.app).as_str(), d.app.active), ("D E b", 2));
    menu(&mut d, 0, "Sabitlemeyi");
    assert_eq!(titles(&d.app), "E d b");
    let (x, y) = center(d.app.tab_rect(1));
    d.click(x, y, 1);
    assert_eq!(titles(&d.app), "E b");
    menu(&mut d, 1, "Sekmeyi çoğalt");
    assert_eq!((titles(&d.app).as_str(), d.app.active), ("E b b", 2));
}

#[test]
fn many_tabs_stay_usable() {
    let mut d = window(&(0..40).map(|i| format!("t{i}")).collect::<Vec<_>>().join(" "));
    d.app.draw();
    let (a, b, step) = d.app.strip();
    assert!(step >= TAB_W.0 && d.app.overflow() > 0.0 && b < d.app.window_buttons()[0].x && d.app.add_button().x + 28.0 <= d.app.window_buttons()[0].x);
    // Whichever comes to the front is seen as a whole.
    for i in [39, 0, 20] {
        d.app.activate(i);
        let r = d.app.tab_rect(i);
        assert!(r.x >= a - 0.1 && r.x + r.width <= b + 0.1, "{i}: {r:?}");
        let (x, y) = center(r);
        assert_eq!(d.app.tab_at(x, y), Some(i));
    }
    d.at(300.0, 10.0);
    d.app.wheel(0.0, 1e6, NONE);
    let [left, right] = d.app.tab_arrows();
    assert!(left.is_some() && right.is_none());
    d.app.wheel(0.0, -1e6, NONE);
    let [left, right] = d.app.tab_arrows();
    assert!(left.is_none() && d.app.scrolled == 0.0);
    // Among so many only the one in front can be closed with its button, so nobody hits it by chance.
    let (n, r) = (d.app.tabs.len(), d.app.tab_close(2));
    d.click(r.x + 9.0, r.y + 9.0, 0);
    assert_eq!((d.app.tabs.len(), d.app.active), (n, 2));
    // The right button leaves one menu for the next.
    for i in [3, 1] {
        let (x, y) = center(d.app.tab_rect(i));
        d.click(x, y, 2);
        assert!(d.app.menu.as_ref().is_some_and(|m| m.area.x == x), "{i}");
    }
    d.press("Escape", NONE);
    let (x, y) = center(right.unwrap());
    d.click(x, y, 0);
    assert!(d.app.scrolled > step && d.app.active == 2);
    // Closing many leaves no gap at the end.
    d.app.scroll_tabs(1e6);
    while d.app.tabs.len() > 4 {
        d.app.close(d.app.tabs.len() - 1);
    }
    assert!(d.app.overflow() == 0.0 && d.app.tab_rect(0).x == a);
}

#[test]
fn private_windows_keep_to_themselves() {
    let own = site("127.0.0.3", |path, head| match path {
        "/set" => html("<script>document.cookie = 'kim=ben; max-age=999'; localStorage.not = 'gizli'; document.title = 'yazdı'</script>"),
        _ => html(&format!("<title>{}</title><script>document.title += '|' + (localStorage.not || 'yok')</script>", head.lines().find_map(|l| l.strip_prefix("Cookie: ").or(l.strip_prefix("cookie: "))).unwrap_or("yok"))),
    });
    let see = |private: bool| {
        let mut d = Driver::with(&format!("{own}/get"), private);
        d.until("answer", |a| a.tabs[0].title.contains('|'));
        d
    };
    let mut first = Driver::with(&format!("{own}/set"), true);
    first.title("yazdı");
    // Private windows share what they know, and the others hear nothing of it.
    let second = see(true);
    assert_eq!(second.tab().title, "kim=ben|gizli");
    assert_eq!(see(false).tab().title, "yok|yok");
    assert!(profile::suggest("127.0.0.3", 50).iter().all(|s| s.1 != format!("{own}/set")));
    assert!(!crate::web::sys::export_storage().contains("gizli"));
    first.app.keep_tabs();
    assert!(first.app.unsaved.is_none());
    // They look different, whatever the theme is.
    assert!(theme::of_window(true).bar != theme::of_window(false).bar);
    first.app.draw();
    assert!(first.app.window_title().contains("gizli"));
    // With the last one everything is gone.
    let mut second = second;
    first.app.shut().wait();
    second.app.shut().wait();
    if PRIVATE.load(Relaxed) == 0 {
        // An answer that comes too late leaves its cookie to nobody.
        crate::net::enter(crate::net::Context { private: true, guest: false });
        crate::net::store_cookie(&own, "kim=gec; max-age=999", false, crate::net::Reach::Own);
        crate::net::enter(Default::default());
        assert_eq!(see(true).tab().title, "yok|yok");
    }
}

/// Sends a file in pieces, as long as `more` says how much.
fn slow_file(more: impl Fn(usize) -> Option<(usize, Duration)> + Send + 'static, head: &'static str) -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let own = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let (mut s, mut b) = (s.unwrap(), [0; 4096]);
            let _ = s.read(&mut b);
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nConnection: close\r\n{head}\r\n").as_bytes());
            let block = vec![b'x'; 1 << 20];
            let mut i = 0;
            while let Some((n, wait)) = more(i) {
                std::thread::sleep(wait);
                if s.write_all(&block[..n]).is_err() {
                    break;
                }
                i += 1;
            }
        }
    });
    own
}
fn item(d: &Driver, name: &str) -> Option<downloads::Item> {
    downloads::list(d.app.private).into_iter().find(|i| i.name.starts_with(name))
}

#[test]
fn large_files_go_to_the_disk() {
    let _one = only_me();
    // More than a page may have.
    let own = slow_file(|i| (i < 60).then_some((1 << 20, Duration::ZERO)), "Content-Length: 62914560\r\nContent-Disposition: attachment; filename=buyuk-dosya.bin\r\n");
    let mut d = Driver::new("about:blank");
    d.ready();
    d.app.go(&own);
    d.until("file", |a| a.tabs[0].status.as_ref().is_some_and(|s| s.starts_with("İndirildi")));
    let i = item(&d, "buyuk-dosya").unwrap();
    assert_eq!((i.state, std::fs::metadata(&i.path).unwrap().len(), d.tab().url.as_str()), (State::Done, 60 << 20, "about:blank"));
    std::fs::remove_file(&i.path).unwrap();
}

#[test]
fn downloads_are_seen_and_stopped() {
    let _one = only_me();
    let own = slow_file(|i| (i < 5000).then_some((1000, Duration::from_millis(if i == 0 { 0 } else { 20 }))), "Content-Length: 5000000\r\nContent-Disposition: attachment; filename=yavas.exe\r\n");
    let mut d = Driver::new("about:blank");
    d.ready();
    // No button without a reason.
    let wide = d.app.address_rect().width;
    d.app.go(&own);
    let end = Instant::now() + Duration::from_secs(30);
    while !item(&d, "yavas").is_some_and(|i| i.state == State::Running && i.got > 0) && Instant::now() < end {
        d.run(Duration::from_millis(30));
        d.app.event(0, Event::Files);
    }
    d.app.event(0, Event::Files);
    assert!(d.app.files_button().is_some() && d.app.address_rect().width < wide);
    assert!(d.app.files.flatten().is_some_and(|p| p > 0.0 && p < 0.9));
    // The page goes on, and the panel lists the file with a button to give it up.
    d.press("j", CTRL);
    d.app.draw();
    let i = item(&d, "yavas").unwrap();
    // Whoever closes the browser now is asked.
    assert!(!d.app.hold(0, Window::Close));
    assert!(d.app.hold(1, Window::Quit) && d.app.ask.as_ref().unwrap().0.message.contains("1 indirme"));
    d.app.draw();
    d.press("Escape", NONE);
    assert!(d.app.ask.is_none() && !d.app.requests.contains(&Window::Quit));
    d.app.hold(1, Window::Quit);
    d.press("Enter", NONE);
    assert!(d.app.requests.contains(&Window::Quit) && !d.app.hold(1, Window::Quit));
    let r = d.app.panel_rect().unwrap();
    let n = downloads::list(false).iter().position(|x| x.id == i.id).unwrap();
    if n == 0 {
        // Its button is the rightmost one of the first row.
        d.click(r.x + r.width - 24.0, r.y + 48.0 + 42.0, 0);
    } else {
        downloads::stop(i.id);
    }
    let end = Instant::now() + Duration::from_secs(30);
    while (downloads::find(i.id).unwrap().state == State::Running || i.path.exists()) && Instant::now() < end {
        d.run(Duration::from_millis(20));
    }
    assert_eq!(downloads::find(i.id).unwrap().state, State::Stopped);
    assert!(!i.path.exists());
    downloads::forget(i.id);
    d.press("Escape", NONE);
    assert!(d.app.panel.is_none());
}

#[test]
fn links_can_ask_for_a_file() {
    let _one = only_me();
    let theirs = site("127.0.0.2", |_, _| html("<title>onlarin</title>"));
    let own = site("127.0.0.1", move |path, _| match path {
        "/veri" => ("200 OK\r\nContent-Type: text/plain".into(), "icerik".into()),
        _ => html(&format!(
            "<title>sayfa</title><style>a{{position:absolute;left:0;width:200px;height:30px;background:#eee}}</style>
            <a style='top:0' href=/veri download='rapor adi.txt'>a</a><a style='top:40px' href='data:text/plain,merhaba' download=veri.txt>b</a>
            <a style='top:80px' id=c download='kucuk.txt'>c</a><a style='top:120px' href='{theirs}/x' download=onlar.txt>d</a>
            <script>c.href = URL.createObjectURL(new Blob(['blob icerik']))</script>"
        )),
    });
    let mut d = Driver::new(&own);
    d.ready();
    for (y, name, text) in [(10.0, "rapor adi", "icerik"), (50.0, "veri", "merhaba"), (90.0, "kucuk", "blob icerik")] {
        d.page(20.0, y);
        d.until(name, |a| a.tabs[0].status.as_ref().is_some_and(|s| s.starts_with("İndirildi") && s.contains(name)));
        let i = item(&d, name).unwrap();
        assert_eq!(std::fs::read_to_string(&i.path).unwrap(), text);
        std::fs::remove_file(&i.path).unwrap();
        assert_eq!(d.tab().title, "sayfa");
    }
    // Several files of one click, none of which the script keeps, and a page that comes with them.
    d.eval("(() => { onclick = e => { onclick = null; e.preventDefault(); for (const t of ['bir', 'iki']) { const l = document.createElement('a'); l.download = 'demet-' + t + '.txt'; l.href = URL.createObjectURL(new Blob([t])); l.click(); URL.revokeObjectURL(l.href); } location.href = '/sonra' } })()");
    d.page(300.0, 300.0);
    for name in ["demet-bir", "demet-iki"] {
        d.until(name, |_| downloads::list(false).iter().any(|i| i.name.starts_with(name) && i.state == State::Done));
        let i = item(&d, name).unwrap();
        assert_eq!(std::fs::read_to_string(&i.path).unwrap(), name[6..]);
        std::fs::remove_file(&i.path).unwrap();
    }
    d.until("the page behind it", |a| a.tabs[0].url.ends_with("/sonra") && !a.tabs[0].loading);
    d.ready();
    // What belongs to another site is opened, whatever the link says.
    d.page(20.0, 130.0);
    d.title("onlarin");
}

#[test]
fn tabs_of_links() {
    let _one = only_me();
    let own = site("127.0.0.1", move |path, _| match path {
        "/dosya" => ("200 OK\r\nContent-Type: application/zip\r\nContent-Disposition: attachment; filename=sekme.zip".into(), "PK".into()),
        "/yok" => ("404 Not Found\r\nContent-Type: application/zip".into(), "yok".into()),
        "/bos" => ("204 No Content".into(), String::new()),
        "/" => html(&format!("<title>ana</title><style>a{{position:absolute;left:0;width:200px;height:30px;background:#eee}}</style>{}", ["dosya", "bos", "yok", "bir", "iki"].iter().enumerate().map(|(i, n)| format!("<a style='top:{}px' href=/{n} target=_blank>{n}</a>", i * 40)).collect::<String>())),
        p => html(&format!("<title>{p}</title>")),
    });
    let mut d = Driver::new(&own);
    d.ready();
    d.app.open("about:blank#son", true);
    d.app.activate(0);
    // A tab in which a file or nothing at all comes goes away again.
    for (y, said) in [(10.0, "İndiril"), (50.0, ""), (90.0, "404")] {
        d.app.tabs[0].status = None;
        d.page(20.0, y);
        d.until("tab", |a| a.tabs.len() == 3);
        assert_eq!(d.app.active, 1);
        d.until("its end", |a| a.tabs.len() == 2);
        assert_eq!((d.app.active, d.tab().title.as_str()), (0, "ana"));
        assert!(d.tab().status.as_deref().unwrap_or("").contains(said), "{:?}", d.tab().status);
    }
    d.until("file", |_| downloads::list(false).iter().any(|i| i.name.starts_with("sekme") && i.state == State::Done));
    std::fs::remove_file(item(&d, "sekme").unwrap().path).unwrap();
    // With control they stay behind, one after the other; otherwise the new one is in front.
    for y in [130.0, 170.0] {
        d.at(20.0, y + TAB_BAR_H + TOOLBAR_H);
        d.app.mouse_button(0, true, CTRL);
        d.app.mouse_button(0, false, CTRL);
        let n = d.app.tabs.len();
        d.until("tab", |a| a.tabs.len() == n + 1 && a.tabs.iter().all(|t| !t.loading));
        assert_eq!(d.app.active, 0);
    }
    d.page(20.0, 130.0);
    d.until("tab", |a| a.active == 1 && a.tabs.iter().all(|t| !t.loading));
    assert_eq!(titles(&d.app), "ana /bir /bir /iki about:blank#son");
    // Closing goes on to the next one from the same page, and then back to that.
    for want in ["/bir", "/iki", "ana"] {
        d.press("w", CTRL);
        assert_eq!(d.tab().title, want);
    }
    assert_eq!(d.app.tabs.len(), 2);
}

#[test]
fn what_is_written_down_of_a_tab() {
    let _one = only_me();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let own = site("127.0.0.1", |_, _| html("<title>adi</title>"));
    let mut d = Driver::new("about:blank");
    d.ready();
    // Without a page there is no title yet, and once there is one it is written.
    d.app.open(&format!("http://{}/", l.local_addr().unwrap()), true);
    assert_eq!((d.app.group().0[1].title.as_str(), d.tab().title.as_str()), ("", LOADING));
    d.app.keep_tabs();
    d.app.go(&own);
    d.title("adi");
    d.until("noted", |a| a.unsaved.is_some() && !a.tabs[1].loading);
    d.app.keep_tabs();
    d.press("+", CTRL);
    assert!(d.app.unsaved.is_some() && d.app.group().0[1].zoom > 100);
    // Who clears the history does not want to find closed tabs again.
    d.press("w", CTRL);
    assert_eq!(d.app.closed.len(), 1);
    let _ = crate::net::load_document(&crate::net::Request { body: Some(format!("key={}&part=clear&history=1&since=0", crate::settings::key()).into_bytes()), ..crate::net::Request::get("oxide://settings", "*/*") });
    d.app.look();
    assert!(d.app.closed.is_empty());
}

#[test]
fn a_tab_that_is_stopped_says_so() {
    // It takes the request and says nothing.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let own = format!("http://{}/", l.local_addr().unwrap());
    let mut d = Driver::new("about:blank");
    d.ready();
    d.app.open(&own, true);
    d.run(Duration::from_millis(200));
    d.press("Escape", NONE);
    d.until("notice", |a| a.tabs[1].own && !a.tabs[1].loading);
    assert_eq!(d.tab().url, own);
}

#[test]
fn the_user_is_asked_where_files_go() {
    let _one = only_me();
    let own = site("127.0.0.1", |path, _| match path {
        "/" => html("<title>sayfa</title><a href=/a.pdf style='position:absolute;left:0;top:0;width:200px;height:40px;background:red'>a</a>"),
        _ => ("200 OK\r\nContent-Type: application/pdf".into(), "%PDF".into()),
    });
    let mut d = Driver::new(&own);
    d.ready();
    let place = |d: &mut Driver| {
        d.until("question", |a| a.requests.iter().any(|r| matches!(r, Window::Place(..))));
        let Some(Window::Place(id, name)) = d.app.requests.pop() else { panic!() };
        assert!(name.starts_with("a") && name.ends_with(".pdf"), "{name}");
        id
    };
    // "Save as" asks in any case, and a no leaves no trace.
    d.click(20.0, 20.0 + TAB_BAR_H + TOOLBAR_H, 2);
    d.until("menu", |a| a.menu.is_some());
    choose(&mut d, "Bağlantıyı farklı");
    let id = place(&mut d);
    downloads::place(id, None);
    assert!(downloads::find(id).is_none());
    profile::set("ask", "1");
    d.page(20.0, 20.0);
    let id = place(&mut d);
    profile::set("ask", "");
    let to = std::env::temp_dir().join(format!("oxide-soru-{}.pdf", std::process::id()));
    downloads::place(id, Some(to.clone()));
    d.until("file", |a| a.tabs[0].status.as_ref().is_some_and(|s| s.starts_with("İndirildi")));
    assert_eq!(std::fs::read(&to).unwrap(), b"%PDF");
    std::fs::remove_file(to).unwrap();
}

#[test]
fn other_sites_can_be_kept_from_cookies() {
    let _one = only_me();
    let theirs = site("127.0.0.5", |_, head| html(&format!("<script>document.cookie = 'iz=1; max-age=999'; localStorage.iz = 1; parent.postMessage([document.cookie, localStorage.iz, {:?}].join(), '*')</script>", head.to_lowercase().contains("cookie:"))));
    let own = site("127.0.0.6", move |path, _| html(&format!("<title>bekle</title><script>addEventListener('message', e => document.title = e.data)</script><iframe src='{theirs}/{path}'></iframe><script>document.cookie = 'ben=1'</script>")));
    let see = |blocked: bool, path: &str| {
        profile::set("cookies", if blocked { "own" } else { "" });
        let mut d = Driver::new(&format!("{own}/{path}"));
        d.until("frame", |a| a.tabs[0].title != "bekle" && a.tabs[0].title.contains(','));
        let (t, own) = (d.tab().title.clone(), d.eval("document.cookie"));
        profile::set("cookies", "");
        assert_eq!(own, "\"ben=1\"", "the site itself keeps its own");
        t
    };
    // Storage works, but only as long as the page is there, and nothing is sent.
    assert_eq!(see(true, "a"), ",1,false");
    assert_eq!(see(true, "b"), ",1,false");
    assert!(see(false, "c").contains("iz=1"));
}

#[test]
fn themes_reach_pages() {
    let _one = only_me();
    let mut d = Driver::new(&page("<style>:root{color-scheme:light dark}p{color:red}@media (prefers-color-scheme:dark){p{color:lime}}</style><p>x</p><script>const m = matchMedia('(prefers-color-scheme: dark)'), seen = []; m.onchange = e => { seen.push(e.matches); document.title = seen.join() }; const now = () => getComputedStyle(document.querySelector('p')).color + getComputedStyle(document.body).color + m.matches</script>"));
    d.ready();
    assert_eq!(d.eval("now()"), "\"rgb(255, 0, 0)rgb(0, 0, 0)false\"");
    let corner = |d: &mut Driver| {
        d.app.draw();
        d.app.canvas.as_ref().unwrap().pixel(900, 500).unwrap().red()
    };
    d.run(Duration::from_millis(100));
    assert_eq!(corner(&mut d), 255);
    profile::set("theme", "dark");
    assert!(theme::choose());
    d.app.look();
    d.title("true");
    assert_eq!(d.eval("now()"), "\"rgb(0, 255, 0)rgb(255, 255, 255)true\"");
    d.run(Duration::from_millis(200));
    let dark = corner(&mut d);
    profile::set("theme", "light");
    theme::choose();
    d.app.look();
    d.title("true,false");
    assert_eq!(dark, 18);
}

#[test]
fn the_site_is_explained_and_forgotten() {
    let own = site("127.0.0.4", |_, _| html("<title>site</title><script>document.cookie = 'panel=1; max-age=99'; localStorage.x = 'abc'</script>"));
    let mut d = Driver::new(&own);
    d.title("site");
    d.ready();
    assert_eq!(d.app.trust(d.tab()), Trust::Open);
    let (x, y) = center(d.app.site_button());
    d.click(x, y, 0);
    d.app.draw();
    let Some(Panel::Site(s)) = &d.app.panel else { panic!("no panel") };
    assert!(s.host == "127.0.0.4" && s.cookies.iter().any(|c| c.0 == "panel") && s.stored > 0);
    let r = d.app.panel_rect().unwrap();
    d.click(r.x + 60.0, r.y + r.height - 30.0, 0);
    assert_eq!(d.eval("document.cookie.includes('panel') + ',' + localStorage.x"), "\"false,undefined\"");
    d.app.draw();
    // The button closes it as well, and other pages have nothing to delete.
    d.click(x, y, 0);
    assert!(d.app.panel.is_none());
    for (u, t) in [("oxide://settings", Trust::Own), ("about:blank", Trust::Own), (&page("x"), Trust::Page), ("http://127.0.0.1:1/", Trust::Failed)] {
        d.app.go(u);
        d.until(u, |a| !a.tabs[0].loading && a.trust(&a.tabs[0]) == t);
        d.click(x, y, 0);
        let Some(Panel::Site(s)) = &d.app.panel else { panic!("no panel") };
        assert!(s.host.is_empty() == (t != Trust::Failed), "{u}");
        d.click(x, y, 0);
    }
}

#[test]
fn typing_an_address_can_be_taken_back() {
    let mut d = Driver::new("about:blank");
    d.ready();
    d.press("l", CTRL);
    let text = |d: &Driver| d.app.address.get();
    d.write("ornek adres");
    d.press("Backspace", CTRL);
    assert_eq!(text(&d), "ornek ");
    let mut seen = vec![];
    for _ in 0..4 {
        d.press("z", CTRL);
        seen.push(text(&d));
    }
    assert_eq!(seen, ["ornek adres", "ornek", "about:blank", "about:blank"]);
    d.press("Z", BOTH);
    d.press("y", CTRL);
    assert_eq!(text(&d), "ornek adres");
    d.write("!");
    d.press("y", CTRL);
    assert_eq!(text(&d), "ornek adres!", "nothing to do again after typing");
    // Two clicks mark the word under them.
    d.press("a", CTRL);
    d.write("a.test/yol");
    let (r, at) = (d.app.address_text(), d.app.fonts.offsets(&d.app.address.text, 13.0, false, false));
    let x = r.x + (at[8] + at[9]) * 0.5;
    d.click(x, r.y + 15.0, 0);
    d.click(x, r.y + 15.0, 0);
    d.write("x");
    assert_eq!(text(&d), "a.test/x");
}

#[test]
fn the_console_filters_and_scrolls() {
    let mut d = Driver::new(&page("<script>for (let i = 0; i < 60; i++) console.log('satır ' + i); console.error('bozuk', 7); console.warn('dikkat'); console.warn('dikkat')</script>"));
    d.ready();
    d.press("F12", NONE);
    d.app.draw();
    let r = d.app.console_rect();
    d.at(200.0, r.y + 100.0);
    d.app.wheel(0.0, -100.0, NONE);
    assert_eq!(d.app.console_up, 3);
    // New lines do not carry away what is being read.
    d.app.send(Cmd::Eval("console.log('bir'); 2".into()));
    d.until("result", |a| a.tabs[0].console.last().is_some_and(|l| l.0 == "result"));
    assert_eq!(d.app.console_up, 5);
    d.app.wheel(0.0, 1e4, NONE);
    let error = d.app.console_kinds()[1];
    d.click(error.x + 5.0, error.y + 5.0, 0);
    d.app.draw();
    d.click(100.0, r.y + 32.0 + 9.0, 2);
    choose(&mut d, "İletiyi kopyala");
    assert!(super::COPIED.lock().unwrap().contains(&"bozuk 7".to_string()));
    let all = d.app.console_kinds()[0];
    d.click(all.x + 5.0, all.y + 5.0, 0);
    let f = d.app.console_filter();
    d.click(f.x + 5.0, f.y + 5.0, 0);
    d.write("SATIR 5");
    d.app.draw();
    d.press("Escape", NONE);
    assert!(d.app.focus == Focus::Filter && d.app.filter.text.is_empty());
    d.press("Enter", NONE);
    d.write("console.clear()");
    d.press("Enter", NONE);
    assert!(d.tab().console.is_empty());
    d.eval("console.log(1); console.clear()");
    assert_eq!(d.tab().console[0].0, "note");
}

#[test]
fn pages_are_saved_with_their_parts() {
    const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='7' height='5'><rect width='7' height='5' fill='red'/></svg>";
    let own = site("127.0.0.1", |path, _| match path {
        "/a/stil.css" => ("200 OK\r\nContent-Type: text/css".into(), "@import 'ek.css'; #p { background: url(../b/resim.svg?1) } ".into()),
        "/a/ek.css" => ("200 OK\r\nContent-Type: text/css".into(), "#p { color: rgb(1, 2, 3) }".into()),
        "/b/resim.svg?1" | "/b/buyuk.svg" => ("200 OK\r\nContent-Type: image/svg+xml".into(), SVG.into()),
        "/cerceve" => html("<title>f</title><p id=q>ic &amp; metin</p>"),
        "/sayfa" => html("<title>Bir / iki</title><link rel=stylesheet href=/a/stil.css><link rel=stylesheet href=/yok.css media=print>\
            <p id=p onclick='yanlis()' style='border-image: url(\"/b/buyuk.svg\")'>eski</p><img id=i srcset='/b/buyuk.svg 1x'><a id=l href='/x?a=1&amp;b=2'>l</a><a id=h href='#p'>h</a>\
            <iframe src=/cerceve></iframe><div id=s></div><pre id=k>\n\nk</pre><input id=v type=password><xmp id=x></xmp><a href='java&#10;script:yanlis()'>j</a>\
            <script>p.textContent = 'yeni <b>'; x.textContent = '</xmp><scr' + 'ipt>document.title = 1</scr' + 'ipt>'; s.attachShadow({mode:'open'}).innerHTML = '<style>i{color:rgb(4,5,6)}</style><i>golge</i>'; v.value = 'gizli-parola'; \
            const c = new CSSStyleSheet; c.replaceSync('#h{color:rgb(7,8,9)}'); document.adoptedStyleSheets = [c]</script>"),
        _ => ("404 Not Found".into(), String::new()),
    });
    let mut d = Driver::new(&format!("{own}/sayfa"));
    d.ready();
    d.press("s", CTRL);
    d.until("name", |a| !a.requests.is_empty());
    let id = d.tab().id;
    assert!(matches!(&d.app.requests[..], [Window::Keep(t, name)] if *t == id && name == "Bir - iki.html"), "{:?}", d.app.requests);
    let dir = std::env::temp_dir().join(format!("oxide-kayit ü-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let keep = |d: &mut Driver, name: &str, how: usize| {
        let path = dir.join(name);
        d.app.event(id, Event::Keep(path.clone(), how));
        d.until("saved", |a| a.tabs[0].status.as_ref().is_some_and(|s| s.contains(name)));
        path
    };
    let one = keep(&mut d, "tek.html", 0);
    // The sheet for printing is missing on the server.
    assert!(d.tab().status.as_ref().unwrap().contains("1 parçası"));
    let all = keep(&mut d, "tamam 1.html", 1);
    let mut names: Vec<String> = std::fs::read_dir(dir.join("tamam 1_dosyalar")).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names.join(" "), "buyuk.svg cerceve.html ek.css resim.svg stil.css");
    let raw = keep(&mut d, "ham.html", 2);
    assert!(std::fs::read_to_string(raw).unwrap().contains("onclick='yanlis()'"));
    for p in [&one, &all] {
        let text = std::fs::read_to_string(p).unwrap();
        assert!(!text.contains("<script") && !text.contains("yanlis") && !text.contains("gizli-parola"), "{text}");
        let mut d = Driver::new(url::Url::from_file_path(p).unwrap().as_str());
        d.ready();
        d.until("title", |a| a.tabs[0].title == "Bir / iki");
        assert_eq!(d.eval("const g = (e, p) => getComputedStyle(e)[p]; [p.textContent, g(p, 'color'), g(p, 'backgroundImage').length > 10, i.naturalWidth, l.href.replace(/^.*(?=.x)/, ''), h.getAttribute('href'), s.shadowRoot.querySelector('i').textContent, g(s.shadowRoot.querySelector('i'), 'color'), g(h, 'color'), k.textContent.length, document.compatMode].join('|')"), "\"yeni <b>|rgb(1, 2, 3)|true|7|/x?a=1&b=2|#p|golge|rgb(4, 5, 6)|rgb(7, 8, 9)|2|CSS1Compat\"");
        assert!(text.contains(&format!("{own}/x?a=1&amp;b=2")));
    }
    assert!(std::fs::read_to_string(&one).unwrap().contains("ic &amp;amp; metin") && !dir.join("tek_dosyalar").exists());
    std::fs::remove_dir_all(&dir).unwrap();
    // Pictures are saved as files, and what belongs to the browser is not saved at all.
    d.app.go(&format!("{own}/b/buyuk.svg"));
    d.until("picture", |a| a.tabs[0].url.ends_with("svg") && !a.tabs[0].loading);
    d.app.requests.clear();
    d.press("s", CTRL);
    d.until("file", |a| !a.requests.is_empty());
    let Some(Window::Place(n, name)) = d.app.requests.pop() else { panic!() };
    assert_eq!(name, "buyuk.svg");
    downloads::place(n, None);
    d.app.go("oxide://settings");
    d.title("Ayarlar");
    d.press("s", CTRL);
    d.until("refusal", |a| a.tabs[0].status.as_ref().is_some_and(|s| s.contains("kaydedilemez")));
}

#[test]
fn the_source_opens_beside_its_page() {
    let own = site("127.0.0.1", |_, _| html("<title>kaynak</title><p>a</p><script>location.href = 'view-source:' + location.href</script>"));
    let mut d = Driver::new(&own);
    d.title("kaynak");
    // A page cannot do that by itself.
    d.until("refusal", |a| a.tabs[0].console.iter().any(|c| c.1.contains("engellendi")));
    d.ready();
    d.app.open("about:blank", false);
    d.press("u", CTRL);
    assert_eq!(d.app.active, 1);
    d.until("source", |a| a.tabs[1].url.starts_with("view-source:http://127.0.0.1") && !a.tabs[1].loading && a.tabs[1].frame.is_some());
    assert_eq!(d.eval("document.querySelectorAll('div').length + document.body.textContent.includes('<p>a</p>') + document.scripts.length"), "\"1true0\"".replace("\"1true0\"", "2").as_str());
    assert!(!profile::suggest("view-source", 5).iter().any(|s| s.1.starts_with("view-source")));
    // What has no source says so.
    d.press("u", CTRL);
    assert!(d.app.note.is_some() && d.app.tabs.len() == 3);
}

/// The window takes the size it was asked to take.
fn follow_size(d: &mut Driver, on: bool) {
    let i = d.app.requests.iter().rposition(|r| *r == Window::Fullscreen(on)).expect("the window is asked");
    d.app.requests.truncate(i);
    if on { d.app.resize(1200, 800, 1.0) } else { d.app.resize(1000, 700, 1.0) }
}

#[test]
fn pages_fill_the_screen_until_the_user_ends_it() {
    let mut d = Driver::new(&page(
        "<style>.x{transform:rotate(4deg);max-width:50px;margin:9px}</style><div style='height:2000px'><div id=a class=x style='position:absolute;top:0;left:0;width:60px;height:60px'><b id=b>b</b></div></div>
        <script>let log = []; const put = s => { log.push(s); document.title = log.join(); };
        const name = e => e ? e.id || e.nodeName : e;
        addEventListener('fullscreenchange', e => put('c:' + name(e.target) + ':' + name(document.fullscreenElement) + ':' + innerWidth + 'x' + innerHeight));
        addEventListener('fullscreenerror', e => put('e:' + name(e.target)));
        addEventListener('keydown', e => put('k:' + e.key));
        const go = e => e.requestFullscreen().then(() => put('ok'), x => put('no:' + x.name));
        a.onclick = () => go(a);</script>",
    ));
    d.ready();
    // Nothing happens without the user.
    d.eval("go(a), 0");
    d.title("no:TypeError,e:a");
    assert!(d.app.requests.is_empty());
    d.eval("log = [], 0");
    d.page(20.0, 20.0);
    d.until("the wish", |a| a.fullscreen);
    assert_eq!(d.eval("name(document.fullscreenElement)"), "null");
    follow_size(&mut d, true);
    d.title("ok,c:a:a:1200x800");
    assert_eq!(d.eval("const r = a.getBoundingClientRect(); [r.x, r.y, r.width, r.height, a.matches(':fullscreen'), document.fullscreen, getComputedStyle(a).transform] + ''"), "\"0,0,1200,800,true,true,none\"");
    // The page cannot be scrolled below it.
    d.until("the picture", |a| a.scrollbar().is_none());
    // The user is told whose page it is, for a while.
    d.app.draw();
    assert!(d.app.stage_due().is_some());
    // An element inside of it goes on top, and leaves again on its own.
    d.eval("log = [], 0");
    d.app.key(Key { down: true, key: "x".into(), code: String::new(), text: "x".into(), repeat: false, mods: Mods::default() });
    d.eval("go(b), 0");
    d.title("k:x,ok,c:b:b:1200x800");
    d.eval("log = [], document.exitFullscreen().then(() => put('out')), 0");
    d.title("out,c:b:a:1200x800");
    assert!(d.app.fullscreen && d.app.requests.is_empty());
    // Escape is for the browser, whatever the page would do with it.
    d.eval("log = [], addEventListener('keydown', e => e.preventDefault(), true), 0");
    d.press("Escape", Mods::default());
    assert!(!d.app.fullscreen);
    follow_size(&mut d, false);
    d.until("the end", |a| a.tabs[0].title.starts_with("c:a:null:1000x"));
    assert_eq!(d.eval("[log.length, document.fullscreenElement, a.matches(':fullscreen'), a.getBoundingClientRect().width < 60]"), "[1, null, false, true]");
}

#[test]
fn full_screen_ends_with_what_filled_it() {
    let mut d = Driver::new(&page(
        "<div id=a style='width:300px;height:300px'>a</div><script>a.onclick = () => a.requestFullscreen(); document.onfullscreenchange = e => document.title = e.target.nodeName + (document.fullscreenElement != null)</script>",
    ));
    d.ready();
    let enter = |d: &mut Driver| {
        d.page(20.0, 20.0);
        d.until("the wish", |a| a.fullscreen);
        follow_size(d, true);
        d.title("DIVtrue");
    };
    enter(&mut d);
    d.eval("document.exitFullscreen(), 0");
    d.until("back", |a| !a.fullscreen);
    follow_size(&mut d, false);
    d.title("DIVfalse");
    enter(&mut d);
    d.press("F11", Mods::default());
    follow_size(&mut d, false);
    d.title("DIVfalse");
    // Who had the window over the whole screen before keeps it.
    d.press("F11", Mods::default());
    assert_eq!(d.app.requests.pop(), Some(Window::Fullscreen(true)));
    d.app.resize(1200, 800, 1.0);
    d.click(20.0, 20.0, 0);
    d.title("DIVtrue");
    d.press("Escape", Mods::default());
    d.title("DIVfalse");
    assert!(d.app.fullscreen && d.app.requests.is_empty());
    d.press("F11", Mods::default());
    follow_size(&mut d, false);
    // Whoever wants to type an address wants to see it.
    enter(&mut d);
    d.press("l", CTRL);
    follow_size(&mut d, false);
    d.title("DIVfalse");
    assert!(d.app.focus == Focus::Address && !d.app.fullscreen);
    // Another tab, a dialog and another page end it.
    enter(&mut d);
    d.app.open(&page("b"), true);
    follow_size(&mut d, false);
    d.press("w", CTRL);
    d.title("DIVfalse");
    enter(&mut d);
    d.app.send(Cmd::Eval("alert(1)".into()));
    d.until("the dialog", |a| a.tabs[0].dialog.is_some());
    follow_size(&mut d, false);
    d.press("Enter", Mods::default());
    d.title("DIVfalse");
    enter(&mut d);
    d.eval("window.k = a; k.remove(), 0");
    d.until("back", |a| !a.fullscreen);
    follow_size(&mut d, false);
    d.title("#documentfalse");
    d.eval("document.body.append(k), 0");
    enter(&mut d);
    d.eval("location.href = 'data:text/html,<title>new</title>', 0");
    d.title("new");
    d.until("back", |a| !a.fullscreen);
}

#[test]
fn frames_fill_the_screen_if_they_may() {
    let inner = "<body style='margin:0;height:900px'><p id=p style='margin:0;height:80px'>p</p><script>const put = s => parent.postMessage(s, '*'); document.onfullscreenerror = () => put('error'); document.onfullscreenchange = () => put([(document.fullscreenElement || {}).id, innerWidth, document.fullscreenEnabled].join(' ')); p.onclick = () => p.requestFullscreen().catch(() => 0); onload = () => put('there');</script>";
    let frame = |allow: &str, y: i32| format!("<iframe {allow} style='position:absolute;left:0;top:{y}px;width:300px;height:100px;border:5px solid' srcdoc=\"{inner}\"></iframe>");
    let mut d = Driver::new(&page(&format!(
        "{}{}<script>const log = []; onmessage = e => {{ log.push(e.data); document.title = log.join(); }}; document.onfullscreenchange = e => {{ log.push(e.target.nodeName + (document.fullscreenElement === e.target)); document.title = log.join(); }}</script>",
        frame("allowfullscreen", 0),
        frame("sandbox='allow-scripts'", 200)
    )));
    d.title("there,there");
    d.eval("log.length = 0");
    d.page(20.0, 220.0);
    d.title("error");
    d.eval("log.length = 0");
    d.page(20.0, 20.0);
    d.until("the wish", |a| a.fullscreen);
    follow_size(&mut d, true);
    d.title("IFRAMEtrue,p 1200 true");
    d.eval("log.length = 0");
    d.press("Escape", Mods::default());
    follow_size(&mut d, false);
    d.until("the end", |a| a.tabs[0].title == "IFRAMEfalse, 300 true");
}

#[test]
fn pages_are_printed_when_the_user_or_a_script_wants_it() {
    let _one = only_me();
    let text = "<style>@page{size:A4 landscape}@media print{b{display:none}}</style><b>x</b>bir<p style='break-before:page'>iki</p>\
        <script>let l=[];onbeforeprint=()=>{l.push('b',matchMedia('print').matches)};onafterprint=()=>{l.push('a',matchMedia('print').matches);document.title=l.join(' ')};\
        const q=matchMedia('print');q.onchange=e=>l.push(e.matches);print();l.push('late')</script>";
    let mut d = Driver::new(&page(text));
    let wants = |a: &App| a.requests.iter().position(|r| matches!(r, Window::Print(..)));
    // What a script asks for while the page is loading happens afterwards.
    d.until("printer", |a| wants(a).is_some());
    let answer = |d: &mut Driver| {
        let i = wants(&d.app).unwrap();
        let Window::Print(id, side) = d.app.requests.remove(i) else { unreachable!() };
        // The page wants its paper on its side.
        assert_eq!(side, Some(true));
        d.app.event(id, Event::Printer(None));
    };
    assert_eq!(d.tab().title, "t");
    answer(&mut d);
    d.title("late b false true false a false");
    // Without the user a page may do this once.
    d.eval("l=[];print();document.title='second '+l.length");
    d.title("second 0");
    assert!(wants(&d.app).is_none());
    d.press("p", CTRL);
    d.until("printer", |a| wants(a).is_some());
    answer(&mut d);
    d.title("b false true false a false");
    // Loading itself again gives a page no second chance, and neither do its frames.
    d.app.go(&page("<iframe srcdoc='<script>print()</script>'></iframe><iframe srcdoc='<script>print()</script>'></iframe><script>print();onload=()=>setTimeout(()=>location.reload(),200)</script>"));
    d.until("printer", |a| wants(a).is_some());
    let i = wants(&d.app).unwrap();
    d.app.requests.remove(i);
    d.app.event(d.tab().id, Event::Printer(None));
    d.run(Duration::from_millis(1500));
    assert_eq!((wants(&d.app), d.tab().title.as_str()), (None, "t"));
    d.app.go(&page(text));
    d.until("printer", |a| wants(a).is_some());
    answer(&mut d);
    d.title("late b false true false a false");
    d.eval("document.title = 'b false true false a false'");
    // As a file it needs no printer.
    d.press("P", BOTH);
    d.until("name", |a| a.requests.iter().any(|r| matches!(r, Window::Keep(..))));
    let Some(Window::Keep(id, name)) = d.app.requests.pop() else { unreachable!() };
    assert_eq!(name, "b false true false a false.pdf");
    let path = std::env::temp_dir().join(format!("oxide-print-{}.pdf", std::process::id()));
    assert_eq!(id, d.tab().id);
    d.app.send(Cmd::Keep(path.clone(), crate::save::PDF));
    d.until("file", |a| a.tabs[a.active].status.as_ref().is_some_and(|s| s.starts_with("2 sayfa kaydedildi")));
    let b = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let s = String::from_utf8_lossy(&b);
    assert!(s.starts_with("%PDF-1.") && s.contains("/Count 2") && s.contains("/MediaBox[0 0 841.89 595.28]"), "{}", &s[..s.len().min(2000)]);
}

#[test]
fn a_long_list_of_files_is_seen_whole() {
    let _one = only_me();
    let mut d = Driver::with("about:blank", true);
    d.ready();
    let old: Vec<u64> = downloads::list(true).iter().map(|i| i.id).collect();
    // What breaks off leaves an entry and no file.
    crate::net::enter(crate::net::Context { private: true, guest: false });
    let ids: Vec<u64> = (0..12).map(|i| downloads::begin(&format!("uzun{i}.bin"), "https://a.test/x", crate::net::Rest::new(std::io::empty(), Some(9)), false, |_| {})).collect();
    crate::net::enter(Default::default());
    let end = Instant::now() + Duration::from_secs(30);
    while ids.iter().any(|&i| downloads::find(i).is_some_and(|i| !matches!(i.state, State::Failed(_)))) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    d.press("j", CTRL);
    d.app.draw();
    let r = d.app.panel_rect().unwrap();
    d.at(r.x + 30.0, r.y + 100.0);
    for _ in 0..30 {
        d.app.wheel(0.0, 120.0, NONE);
    }
    let Some(Panel::Files(first)) = d.app.panel else { panic!() };
    assert!(first > 0);
    // Fewer files than were scrolled away.
    for &i in &ids[2..] {
        downloads::forget(i);
    }
    d.app.event(0, Event::Files);
    d.app.draw();
    let r = d.app.panel_rect().unwrap();
    // The cross of the first row still belongs to the newest file.
    d.click(r.x + r.width - 24.0, r.y + 48.0 + 42.0, 0);
    assert!(downloads::find(ids[1]).is_none() && downloads::find(ids[0]).is_some());
    downloads::forget(ids[0]);
    assert!(downloads::list(true).iter().all(|i| old.contains(&i.id)));
}

#[test]
fn what_is_open_survives_what_happens_to_its_tab() {
    let _one = only_me();
    let mut d = window("a b c d");
    d.app.activate(0);
    d.until("a", |a| a.tabs[0].frame.is_some());
    // A tab goes while its menu is open; the menu must not mean another one.
    let (x, y) = center(d.app.tab_rect(1));
    d.click(x, y, 2);
    assert!(d.app.menu.is_some());
    let id = d.app.tabs[1].id;
    d.app.close(1);
    d.app.draw();
    if d.app.menu.is_some() {
        choose(&mut d, "Kapat");
    }
    assert!(!d.app.tabs.iter().any(|t| t.id == id));
    assert!(titles(&d.app).ends_with(" c d"), "{}", titles(&d.app));
    d.press("Escape", NONE);
    // A tab goes while it is dragged, and the button comes up somewhere else.
    let n = d.app.tabs.len();
    let (x, y) = center(d.app.tab_rect(1));
    d.at(x, y);
    d.app.mouse_button(0, true, NONE);
    d.at(x + 90.0, y);
    d.app.close(1);
    d.at(x - 200.0, y);
    d.app.draw();
    d.app.mouse_button(0, false, NONE);
    assert!(d.app.tabs.len() == n - 1 && d.app.active < n - 1);
    // Tiny windows, and all bars at once.
    for (w, h, s) in [(1, 1, 1.0), (60, 40, 1.0), (300, 200, 3.0), (3000, 90, 1.0), (1000, 700, 1.0)] {
        d.app.resize(w, h, s);
        for k in ["f", "j", "l"] {
            d.press(k, CTRL);
            d.app.draw();
            d.app.wheel(0.0, 120.0, NONE);
        }
        d.press("F12", NONE);
        d.app.draw();
        d.press("F12", NONE);
        d.press("Escape", NONE);
        d.press("Escape", NONE);
    }
    // The last tab goes with a question open.
    while d.app.tabs.len() > 1 {
        d.app.close(0);
    }
    d.until("page", |a| !a.tabs[0].loading);
    d.app.send(Cmd::Eval("alert(1)".into()));
    d.until("the dialog", |a| a.tabs[0].dialog.is_some());
    d.press("w", CTRL);
    d.app.draw();
}

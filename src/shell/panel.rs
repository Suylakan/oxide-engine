//! What opens below the toolbar: the list of downloads and what there is to know about a site.

use super::*;
use crate::downloads::{self, State};
use crate::net;

const WIDTH: f32 = 420.0;
const HEAD: f32 = 40.0;
const FILE_H: f32 = 62.0;

pub enum Panel {
    /// How many files are scrolled away.
    Files(usize),
    Site(Box<Site>),
}
/// What the panel about a site shows, as it was when it was opened.
pub struct Site {
    url: String,
    pub(super) host: String,
    title: String,
    text: String,
    pub(super) cookies: Vec<(String, String)>,
    pub(super) stored: usize,
    /// Everything was just deleted.
    done: bool,
}

/// What can be done with a file in the list.
#[derive(Clone, Copy, PartialEq)]
enum Do {
    Stop,
    Again,
    Show,
    Open,
    Forget,
}

/// Files that Windows runs, or that change something when they are opened. They are only shown
/// in their folder, so that nobody starts one by accident.
fn runs(name: &str) -> bool {
    let ext = name.rsplit_once('.').map_or(String::new(), |p| p.1.to_ascii_lowercase());
    ext.is_empty() || "ade adp app appinstaller application appref-ms appx appxbundle bas bat chm cmd com cpl crt diagcab dll exe gadget hlp hta img inf ins iso isp jar jnlp js jse iqy job library-ms lnk mde msc msh msi msix msixbundle msp mst msu ocx oqy pif ps1 ps1xml psc1 psd1 psm1 py pyw pyz pyzw rdp reg rqy scf scr sct search-ms searchconnector-ms settingcontent-ms slk sys theme themepack udl url vb vbe vbs vhd vhdx vxd wasm website ws wsb wsc wsf wsh xbap xll xlam xlsb xlsm docm dotm ppam pptm xltm".split(' ').any(|e| e == ext)
}

fn time(s: f32) -> String {
    match s as u64 {
        s if s < 60 => format!("{} sn", s.max(1)),
        s if s < 3600 => format!("{} dk", s.div_ceil(60)),
        s => format!("{} sa {} dk", s / 3600, s % 3600 / 60),
    }
}
/// The second line of a file in the list.
fn state(i: &downloads::Item) -> String {
    use downloads::bytes;
    match &i.state {
        State::Asking => "Nereye kaydedileceği soruluyor…".into(),
        State::Running => {
            let mut s = i.size.map_or(bytes(i.got), |n| format!("{} / {}", bytes(i.got), bytes(n)));
            if i.speed > 0.0 {
                s += &format!(" • {}/s", bytes(i.speed as u64));
                if let Some(n) = i.size {
                    s += &format!(" • {} kaldı", time(n.saturating_sub(i.got) as f32 / i.speed));
                }
            }
            s
        }
        State::Done => bytes(i.got),
        State::Failed(e) => format!("İndirilemedi: {e}"),
        State::Stopped => "İptal edildi".into(),
    }
}

impl App {
    pub(super) fn toggle_files(&mut self) {
        self.panel = if matches!(self.panel, Some(Panel::Files(_))) { None } else { Some(Panel::Files(0)) };
        self.redraw = true;
    }
    pub(super) fn toggle_site(&mut self) {
        self.panel = match (&self.panel, self.tabs.get(self.active)) {
            (Some(Panel::Site(_)), _) | (_, None) => None,
            (_, Some(t)) => Some(Panel::Site(Box::new(self.site_info(t)))),
        };
        self.redraw = true;
    }
    /// Runs `f` with the cookies and the storage of this window.
    fn inside<R>(&self, f: impl FnOnce() -> R) -> R {
        let was = net::context();
        net::enter(net::Context { private: self.private, guest: false });
        let r = f();
        net::enter(was);
        r
    }
    fn site_info(&self, t: &Tab) -> Site {
        let host = if t.url.starts_with("http") { net::host_of(&t.url).unwrap_or_default() } else { String::new() };
        let (title, text) = match self.trust(t) {
            Trust::Own => ("Oxide'nin kendi sayfası", "Bu sayfa tarayıcının içinden geliyor."),
            Trust::Disk => ("Bilgisayarındaki bir dosya", "Bu sayfa internetten gelmiyor."),
            Trust::Secure => ("Bağlantı şifreli", "Bu siteye gönderdiklerini yolda kimse okuyamaz."),
            Trust::Open => ("Bağlantı şifreli değil", "Bu siteye yazdıklarını yoldaki başkaları okuyabilir. Parola ve kart bilgisi girme."),
            Trust::Failed => ("Sayfa açılamadı", "Siteye güvenli biçimde ulaşılamadı."),
            Trust::Page => ("Bir sayfanın ürettiği belge", "Bu belgenin bir sitesi yok."),
        };
        let (cookies, stored) = if host.is_empty() { (vec![], 0) } else { self.inside(|| (net::cookies_of(&t.url), crate::web::sys::storage_of(&t.url))) };
        Site { url: t.url.clone(), host, title: title.into(), text: text.into(), cookies, stored, done: false }
    }
    fn forget_site(&mut self) {
        let Some(Panel::Site(s)) = &mut self.panel else { return };
        let url = s.url.clone();
        (s.cookies, s.stored, s.done) = (vec![], 0, true);
        self.inside(|| {
            net::forget_cookies(Some(&url), 0);
            crate::web::sys::forget_storage(Some(&url), 0);
        });
        self.redraw = true;
    }

    pub(super) fn panel_rect(&self) -> Option<Rect> {
        let (w, h) = self.dims();
        let (y, room) = (TAB_BAR_H + TOOLBAR_H + 4.0, h - TAB_BAR_H - TOOLBAR_H - STATUS_H - 12.0);
        let width = WIDTH.min(w - 16.0);
        Some(match self.panel.as_ref()? {
            Panel::Files(_) => {
                let n = downloads::list(self.private).len().max(1);
                Rect { x: w - width - 8.0, y, width, height: (HEAD + 8.0 + n as f32 * FILE_H).min(room) }
            }
            Panel::Site(s) => {
                let names = s.cookies.len().min(5) as f32 * 20.0;
                Rect { x: self.address_rect().x.min(w - width - 8.0), y, width, height: if s.host.is_empty() { 96.0 } else if s.done || s.cookies.is_empty() && s.stored == 0 { 148.0 } else { 196.0 + names } }
            }
        })
    }
    /// How many files the panel has room for.
    fn files_shown(&self, r: Rect) -> usize {
        ((r.height - HEAD - 8.0) / FILE_H).floor().max(1.0) as usize
    }
    /// The files that are seen. The list may have become shorter since it was scrolled.
    fn files_seen(&self, r: Rect, first: usize) -> Vec<downloads::Item> {
        let (list, n) = (downloads::list(self.private), self.files_shown(r));
        let first = first.min(list.len().saturating_sub(n));
        list.into_iter().skip(first).take(n).collect()
    }
    fn file_buttons(row: Rect, i: &downloads::Item) -> Vec<(Rect, Do, &'static str)> {
        let v: &[(Do, &'static str)] = match i.state {
            State::Asking => &[],
            State::Running => &[(Do::Stop, "İptal")],
            State::Done => &[(Do::Forget, ""), (Do::Show, "Klasörde göster")],
            _ if i.url.starts_with("http") => &[(Do::Forget, ""), (Do::Again, "Yeniden dene")],
            _ => &[(Do::Forget, "")],
        };
        let mut x = row.x + row.width - 8.0;
        let place = |(d, t): &(Do, &'static str)| {
            let w = if t.is_empty() { 24.0 } else { t.chars().count() as f32 * 6.6 + 18.0 };
            x -= w + 4.0;
            (Rect { x, y: row.y + 30.0, width: w, height: 24.0 }, *d, *t)
        };
        v.iter().map(place).collect()
    }
    fn forget_button(r: Rect) -> Rect {
        Rect { x: r.x + 16.0, y: r.y + r.height - 44.0, width: 230.0, height: 30.0 }
    }

    /// Returns whether the click was meant for the panel.
    pub(super) fn click_panel(&mut self, button: i32) -> bool {
        let ((x, y), Some(r)) = (self.mouse, self.panel_rect()) else { return false };
        if !r.contains(x, y) {
            return false;
        }
        if button != 0 {
            return true;
        }
        match self.panel {
            Some(Panel::Site(ref s)) if !s.host.is_empty() && !s.done && Self::forget_button(r).contains(x, y) => self.forget_site(),
            Some(Panel::Files(first)) => {
                let head = self.files_head(r);
                if head[0].contains(x, y) {
                    if let Some(d) = downloads::folder() {
                        self.requests.push(Window::Launch(d));
                    }
                } else if head[1].contains(x, y) {
                    downloads::clear(0, self.private);
                }
                let i = ((y - r.y - HEAD) / FILE_H).floor();
                let Some(f) = (i >= 0.0).then(|| self.files_seen(r, first).into_iter().nth(i as usize)).flatten() else { return true };
                let row = Rect { x: r.x, y: r.y + HEAD + i * FILE_H, width: r.width, height: FILE_H };
                let hit = Self::file_buttons(row, &f).into_iter().find(|b| b.0.contains(x, y)).map(|b| b.1);
                let hit = hit.or((f.state == State::Done && y < row.y + 30.0).then_some(Do::Open));
                if matches!(hit, Some(Do::Show | Do::Open)) && !f.path.exists() {
                    self.note = Some(format!("{} artık yerinde değil.", f.name));
                    return true;
                }
                match hit {
                    Some(Do::Stop) => downloads::stop(f.id),
                    Some(Do::Again) => downloads::again(f.id),
                    Some(Do::Forget) => downloads::forget(f.id),
                    Some(Do::Show) => self.requests.push(Window::Reveal(f.path)),
                    Some(Do::Open) => self.requests.push(if runs(&f.name) { Window::Reveal(f.path) } else { Window::Launch(f.path) }),
                    None => {}
                }
            }
            _ => {}
        }
        true
    }
    pub(super) fn wheel_panel(&mut self, dy: f32) -> bool {
        let Some(r) = self.panel_rect().filter(|r| r.contains(self.mouse.0, self.mouse.1)) else { return false };
        let last = downloads::list(self.private).len().saturating_sub(self.files_shown(r));
        if let Some(Panel::Files(first)) = &mut self.panel {
            *first = if dy > 0.0 { (*first + 1).min(last) } else { (*first).min(last).saturating_sub(1) };
            self.redraw = true;
        }
        true
    }

    /// Opening the folder and clearing the list.
    fn files_head(&self, r: Rect) -> [Rect; 2] {
        [204.0, 100.0].map(|d| Rect { x: r.x + r.width - d, y: r.y + 8.0, width: if d > 200.0 { 98.0 } else { 90.0 }, height: 26.0 })
    }
    pub(super) fn draw_panel(&self, ui: &mut Ui) {
        let (Some(p), Some(r), th) = (&self.panel, self.panel_rect(), ui.th) else { return };
        ui.round(r, 10.0, th.panel);
        ui.outline(r, 10.0, th.edge);
        let inner = |y: f32, h: f32| Rect { x: r.x + 16.0, y: r.y + y, width: r.width - 32.0, height: h };
        match p {
            Panel::Files(first) => {
                ui.label(inner(0.0, HEAD), "İndirilenler", 14.0, true, false, th.text);
                let [open, clear] = self.files_head(r);
                ui.button(open, "Klasörü aç", false, self.hot(open));
                ui.button(clear, "Temizle", false, self.hot(clear));
                let list = self.files_seen(r, *first);
                if list.is_empty() {
                    ui.label(inner(HEAD, FILE_H), "Henüz bir şey indirmedin.", 13.0, false, false, th.muted);
                }
                for (n, i) in list.iter().enumerate() {
                    let row = Rect { x: r.x, y: r.y + HEAD + n as f32 * FILE_H, width: r.width, height: FILE_H };
                    ui.rect(Rect { height: 1.0, ..row }, th.edge);
                    let name = Rect { x: row.x + 16.0, y: row.y + 6.0, width: row.width - 32.0, height: 22.0 };
                    let link = i.state == State::Done && self.hot(name);
                    ui.label(name, &i.name, 13.0, true, false, if link { th.accent } else { th.text });
                    let buttons = Self::file_buttons(row, i);
                    let end = buttons.last().map_or(row.x + row.width - 12.0, |b| b.0.x) - 8.0;
                    let bad = matches!(i.state, State::Failed(_));
                    ui.label(Rect { x: row.x + 16.0, y: row.y + 32.0, width: end - row.x - 16.0, height: 20.0 }, &state(i), 11.5, false, false, if bad { th.error } else { th.muted });
                    for (b, d, t) in buttons {
                        if d == Do::Forget {
                            if self.hot(b) {
                                ui.round(b, 6.0, th.hover);
                            }
                            ui.icon(b, cross, th.muted);
                        } else {
                            ui.button(b, t, false, self.hot(b));
                        }
                    }
                    if i.state == State::Running {
                        let bar = Rect { x: row.x + 16.0, y: row.y + 27.0, width: row.width - 32.0, height: 3.0 };
                        ui.round(bar, 1.5, th.edge);
                        let part = i.part().unwrap_or(0.0);
                        ui.round(Rect { width: (bar.width * part).max(3.0), ..bar }, 1.5, th.accent);
                    }
                }
            }
            Panel::Site(s) => {
                let head = if s.host.is_empty() { &s.title } else { &s.host };
                ui.label(inner(10.0, 26.0), head, 15.0, true, false, th.text);
                let mut y = 38.0;
                if !s.host.is_empty() {
                    let bad = s.title.contains("değil") || s.title.contains("açılamadı");
                    ui.label(inner(y, 22.0), &s.title, 13.0, true, false, if bad { th.error } else { th.accent });
                    y += 24.0;
                }
                y += ui.paragraph(inner(y, 0.0), &s.text, 12.5, 2, th.muted) + 8.0;
                if s.host.is_empty() {
                    return;
                }
                ui.rect(Rect { x: r.x + 16.0, y: r.y + y, width: r.width - 32.0, height: 1.0 }, th.edge);
                y += 6.0;
                let what = match (s.done, s.cookies.len(), s.stored) {
                    (true, ..) => "Silindi. Sayfa yenilenince site seni tanımaz.".into(),
                    (_, 0, 0) => "Bu site burada bir şey saklamıyor.".into(),
                    (_, n, 0) => format!("{n} çerez"),
                    (_, n, b) => format!("{n} çerez • {} site verisi", downloads::bytes(b as u64)),
                };
                ui.label(inner(y, 24.0), &what, 13.0, false, false, th.text);
                y += 24.0;
                for (i, (name, host)) in s.cookies.iter().take(5).enumerate() {
                    let t = if i == 4 && s.cookies.len() > 5 { format!("… ve {} çerez daha", s.cookies.len() - 4) } else { format!("{name}  ({host})") };
                    ui.label(inner(y, 20.0), &t, 12.0, false, true, th.muted);
                    y += 20.0;
                }
                let b = Self::forget_button(r);
                if !s.done && (!s.cookies.is_empty() || s.stored > 0) {
                    ui.button(b, "Çerezleri ve verileri sil", false, self.hot(b));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_not_started_by_a_click() {
        for (n, r) in [("a.EXE", true), ("a.pdf", false), ("a.pdf.scr", true), ("a", true), ("a.docm", true), ("a.docx", false), ("a.tar.gz", false)] {
            assert_eq!(runs(n), r, "{n}");
        }
        assert_eq!([0.2, 59.0, 61.0, 7300.0].map(time), ["1 sn", "59 sn", "2 dk", "2 sa 1 dk"]);
    }
}

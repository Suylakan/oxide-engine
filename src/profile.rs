//! What the browser remembers between runs: visited pages, bookmarks, cookies and
//! site storage. Cookies and storage are encrypted for the Windows user account.
//! Only one copy of the browser uses the profile; others hand their addresses to it.

use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HISTORY: &str = "history.tsv";
const MARKS: &str = "bookmarks.tsv";
const SITES: &str = "sites.bin";
const SETTINGS: &str = "settings.tsv";
const SESSION: &str = "session.tsv";
const DOWNLOADS: &str = "downloads.tsv";

struct Profile {
    dir: Option<PathBuf>,
    /// (seconds since the epoch, URL, title), oldest first.
    history: Vec<(u64, String, String)>,
    bookmarks: Vec<(String, String)>,
    /// What the user chose; what is not here is as it comes.
    settings: Vec<(String, String)>,
    /// The tabs of every window, by its number.
    windows: Vec<(u64, String)>,
    /// Tabs that a crash left behind, until the user says whether they are wanted.
    offered: String,
    /// Tabs of the last time, and whether the browser was closed then.
    last: (String, bool),
    /// Whether history, bookmarks, settings, tabs and downloads changed since they were written.
    dirty: [bool; 5],
    /// Files that hold something we could not read. They are left alone.
    foreign: Vec<&'static str>,
    /// What the user should know about the files.
    news: Vec<String>,
}
impl Profile {
    const fn new() -> Profile {
        Profile { dir: None, history: vec![], bookmarks: vec![], settings: vec![], windows: vec![], offered: String::new(), last: (String::new(), true), dirty: [false; 5], foreign: vec![], news: vec![] }
    }
}
static PROFILE: Mutex<Profile> = Mutex::new(Profile::new());
/// Wakes the thread that saves.
static WAKE: Condvar = Condvar::new();
/// Held while files are written; the profile itself stays usable meanwhile.
static WRITING: Mutex<()> = Mutex::new(());
/// Counts changes to cookies and storage.
pub static CHANGES: AtomicU64 = AtomicU64::new(0);
/// Whether this copy is closing; held while notes of others are read.
static LEFT: Mutex<bool> = Mutex::new(false);
/// Tells other copies the same.
const CLOSING: &str = "closing";
const KEEP: usize = 5000;

fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
fn write(p: &Path, data: &[u8]) -> bool {
    // Neither a crash nor a power failure may cost the old file, so the new one has to be on
    // the disk before it takes its place.
    let tmp = p.with_extension("tmp");
    let put = || {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        // Other programs may hold the old file for a moment.
        let end = Instant::now() + Duration::from_millis(1500);
        loop {
            match std::fs::rename(&tmp, p) {
                Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
                r => return r,
            }
        }
    };
    let ok = put().is_ok();
    if !ok {
        let _ = std::fs::remove_file(&tmp);
    }
    ok
}

/// A saved file; empty if there is none. Other programs may hold it for a moment.
fn read(p: &Path) -> std::io::Result<Vec<u8>> {
    let end = Instant::now() + Duration::from_millis(1500);
    loop {
        match std::fs::read(p) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(100)),
            r => return r,
        }
    }
}
impl Profile {
    /// Puts a file aside that cannot be used, or gives up writing it: it may be fine later.
    fn put_aside(&mut self, dir: &Path, name: &'static str) {
        let stem = name.split('.').next().unwrap();
        let free = (1..1000).map(|i| if i == 1 { format!("{stem}.bad") } else { format!("{stem}-{i}.bad") }).find(|n| !dir.join(n).exists());
        self.news.push(match free.filter(|n| std::fs::rename(dir.join(name), dir.join(n)).is_ok()) {
            Some(n) => format!("{name} okunamadı; {n} adıyla saklandı ve yenisi başlatıldı."),
            None => {
                self.foreign.push(name);
                format!("{name} okunamadı; olduğu gibi bırakıldı, bu oturumdaki değişiklikler ona yazılmayacak.")
            }
        });
    }
    /// Reads the files of `dir`; the second part is what sites stored.
    fn load(dir: &Path) -> (Profile, String) {
        let mut p = Profile { dir: Some(dir.into()), ..Profile::new() };
        let mut text = |name| match read(&dir.join(name)) {
            // A damaged byte costs a letter, not the file.
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(_) => {
                p.put_aside(dir, name);
                String::new()
            }
        };
        let (saved, marks, settings) = (text(HISTORY), text(MARKS), text(SETTINGS));
        let (tabs, downloads) = (text(SESSION), text(DOWNLOADS));
        // The first line says whether the browser was closed or just ended.
        p.last = tabs.split_once('\n').map_or((String::new(), true), |(state, tabs)| (tabs.to_string(), state == CLOSED));
        crate::downloads::import(&downloads);
        let history = saved.lines().filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            Some((p.next()?.parse().ok()?, p.next()?.to_string(), p.next()?.to_string()))
        });
        p.history = history.collect();
        p.history.drain(..p.history.len().saturating_sub(KEEP));
        let pairs = |s: &str| s.lines().filter_map(|l| l.split_once('\t').map(|(a, b)| (a.to_string(), b.to_string()))).collect();
        (p.bookmarks, p.settings) = (pairs(&marks), pairs(&settings));
        let sites = match read(&dir.join(SITES)) {
            Ok(b) if b.is_empty() => Some(String::new()),
            Ok(b) => crypt(&b, false).and_then(|b| String::from_utf8(b).ok()),
            Err(_) => None,
        };
        if sites.is_none() {
            p.put_aside(dir, SITES);
        }
        (p, sites.unwrap_or_default())
    }
}

/// Keeps other copies of the browser out of the folder for as long as it is open. The system
/// closes it when the program ends, however that happens.
fn lock(dir: &Path) -> Option<Option<File>> {
    let mut o = File::options();
    o.write(true).create(true).truncate(false);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 0);
    match o.open(dir.join("lock")) {
        Ok(f) => Some(Some(f)),
        // 32: another program has it open. Anything else is no sign of another copy.
        Err(e) if e.raw_os_error() == Some(32) => None,
        Err(_) => Some(None),
    }
}

#[derive(Debug, PartialEq)]
enum Turn {
    /// The profile is ours.
    Mine,
    /// The copy that runs already took the addresses.
    Handed,
    /// Another copy holds the profile and does not answer.
    Taken,
}
/// Takes the profile in `dir`, or passes `open` to the copy of the browser that has it.
fn enter(dir: &Path, open: &[String], held: &mut Option<File>, patience: Duration) -> Turn {
    let note = dir.join(format!("open-{}.txt", std::process::id()));
    let mut end = Instant::now() + patience;
    let (mut asked, mut turns) = (false, 0);
    let mut closing = false;
    loop {
        if let Some(f) = lock(dir) {
            *held = f;
            let _ = std::fs::remove_file(dir.join(CLOSING));
            if asked {
                let _ = std::fs::remove_file(&note);
            }
            return Turn::Mine;
        }
        if !asked {
            if !write(&note, open.join("\n").as_bytes()) {
                return Turn::Taken;
            }
            asked = true;
        }
        if turns % 10 == 0 {
            signal(dir, true);
        }
        turns += 1;
        // One that is closing reads no more notes, but it may have a lot to save.
        if !closing && dir.join(CLOSING).exists() {
            (closing, end) = (true, end + Duration::from_secs(20));
        }
        // The other copy removes the note when it has read it.
        if !note.exists() {
            return Turn::Handed;
        }
        if Instant::now() > end {
            return if std::fs::remove_file(&note).is_ok() { Turn::Taken } else { Turn::Handed };
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
/// Addresses that other copies left in `dir`. Every note is read once.
fn notes(dir: &Path) -> Vec<String> {
    let mut v = vec![];
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if name.starts_with("open-") && name.ends_with(".txt") {
            let s = std::fs::read_to_string(f.path()).unwrap_or_default();
            if std::fs::remove_file(f.path()).is_ok() {
                v.extend(s.lines().filter(|l| !l.is_empty()).map(str::to_string));
            }
        }
    }
    v
}
/// Tells the copy that owns `dir` about a new note, or waits for that.
#[cfg(windows)]
fn signal(dir: &Path, send: bool) {
    type Handle = *mut std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateEventW(security: Handle, manual: i32, set: i32, name: *const u16) -> Handle;
        fn SetEvent(h: Handle) -> i32;
        fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
        fn CloseHandle(h: Handle) -> i32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(process: u32) -> i32;
    }
    let mut id = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(dir, &mut id);
    let name: Vec<u16> = format!("Local\\Oxide-{:x}\0", std::hash::Hasher::finish(&id)).encode_utf16().collect();
    // SAFETY: the name ends in zero and outlives the call; the handle is used only if it is valid.
    unsafe {
        let h = CreateEventW(std::ptr::null_mut(), 0, 0, name.as_ptr());
        if h.is_null() {
            return std::thread::sleep(Duration::from_secs(1));
        }
        if send {
            // The user started this copy, so the other one may come to the front in its place.
            AllowSetForegroundWindow(u32::MAX);
            SetEvent(h);
        } else {
            // The signal may come from someone who cannot reach us, so look now and then.
            WaitForSingleObject(h, 1500);
        }
        CloseHandle(h);
    }
}
#[cfg(not(windows))]
fn signal(_: &Path, send: bool) {
    if !send {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Reads the saved profile and keeps it up to date from then on. Without this call (headless
/// runs and tests) everything stays in memory. False: the browser runs already and opens the
/// addresses itself.
pub fn init(open: &[String]) -> bool {
    static HELD: Mutex<Option<File>> = Mutex::new(None);
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Oxide")) else { return true };
    if std::fs::create_dir_all(&dir).is_err() {
        return true;
    }
    match enter(&dir, open, &mut HELD.lock().unwrap(), Duration::from_secs(4)) {
        Turn::Mine => {}
        Turn::Handed => return false,
        Turn::Taken => {
            PROFILE.lock().unwrap().news.push("Oxide zaten açık ama yanıt vermiyor. Bu pencerede yapılanlar kaydedilmeyecek.".into());
            return true;
        }
    }
    let (p, sites) = Profile::load(&dir);
    let (cookies, storage) = sites.split_once('\u{1c}').unwrap_or((&sites, ""));
    crate::net::import_cookies(cookies);
    crate::web::sys::import_storage(storage);
    *PROFILE.lock().unwrap() = p;
    std::thread::spawn(|| {
        let (mut saved, mut last) = (CHANGES.load(Ordering::Relaxed), Instant::now());
        let mut ok = true;
        loop {
            if !ok {
                std::thread::sleep(Duration::from_secs(2));
            }
            let g = PROFILE.lock().unwrap();
            if g.dirty == [false; 5] {
                drop(WAKE.wait_timeout(g, Duration::from_secs(10)));
            } else {
                drop(g);
            }
            ok = save_lists(RUNNING);
            let n = CHANGES.load(Ordering::Relaxed);
            if n != saved && last.elapsed() > Duration::from_secs(9) {
                last = Instant::now();
                if save_sites() {
                    saved = n;
                }
            }
        }
    });
    true
}
/// Calls `f` with the addresses of every further copy that is started.
pub fn listen(f: impl Fn(Vec<String>) + Send + 'static) {
    let Some(dir) = PROFILE.lock().unwrap().dir.clone() else { return };
    std::thread::spawn(move || {
        loop {
            let left = LEFT.lock().unwrap();
            if *left {
                return;
            }
            let v = notes(&dir);
            if !v.is_empty() {
                f(v);
            }
            drop(left);
            signal(&dir, false);
        }
    });
}
/// Called when the browser starts to close: copies started from now on wait for its end.
pub fn leave() {
    *LEFT.lock().unwrap() = true;
    let dir = PROFILE.lock().unwrap().dir.clone();
    if let Some(d) = dir {
        let _ = File::create(d.join(CLOSING));
    }
}
/// What happened to the files, for the user.
pub fn news() -> Option<String> {
    let v = std::mem::take(&mut PROFILE.lock().unwrap().news);
    (!v.is_empty()).then(|| v.join(" "))
}

/// Where `name` may be written.
fn place(name: &'static str) -> Option<PathBuf> {
    let p = PROFILE.lock().unwrap();
    p.dir.as_ref().filter(|_| !p.foreign.contains(&name)).map(|d| d.join(name))
}
/// The first line of the saved tabs.
const CLOSED: &str = "closed";
const RUNNING: &str = "running";

/// The tabs of the last time, and whether the browser was closed in order then.
pub fn last_session() -> (String, bool) {
    let mut p = PROFILE.lock().unwrap();
    let last = std::mem::replace(&mut p.last, (String::new(), true));
    if !last.1 {
        // Another crash before the user answers must not cost them.
        p.offered.clone_from(&last.0);
    }
    last
}
/// The user took or refused the tabs that a crash left behind.
pub fn answered() {
    let mut p = PROFILE.lock().unwrap();
    p.offered.clear();
    changed(&mut p, 3);
}
/// Keeps the tabs of a window; none if it was closed while others stay.
pub fn keep_tabs(window: u64, tabs: Option<String>) {
    let mut p = PROFILE.lock().unwrap();
    if p.windows.iter().find(|w| w.0 == window).map(|w| &w.1) == tabs.as_ref() {
        return;
    }
    p.windows.retain(|w| w.0 != window);
    p.windows.extend(tabs.map(|t| (window, t)));
    changed(&mut p, 3);
}
pub fn downloads_changed() {
    changed(&mut PROFILE.lock().unwrap(), 4);
}

fn save_sites() -> bool {
    let _turn = WRITING.lock().unwrap();
    let Some(to) = place(SITES) else { return true };
    let s = format!("{}\u{1c}{}", crate::net::export_cookies(), crate::web::sys::export_storage());
    crypt(s.as_bytes(), true).is_some_and(|b| write(&to, &b))
}
/// Writes history, bookmarks and settings if they changed. What fails is tried again the next time.
fn save_lists(state: &str) -> bool {
    let _turn = WRITING.lock().unwrap();
    let mut p = PROFILE.lock().unwrap();
    let dirty = std::mem::take(&mut p.dirty);
    let history: String = if dirty[0] { p.history.iter().map(|(t, u, n)| format!("{t}\t{u}\t{n}\n")).collect() } else { String::new() };
    let marks: String = if dirty[1] { p.bookmarks.iter().map(|(u, t)| format!("{u}\t{t}\n")).collect() } else { String::new() };
    let settings: String = if dirty[2] { p.settings.iter().map(|(k, v)| format!("{k}\t{v}\n")).collect() } else { String::new() };
    let tabs = if dirty[3] { std::iter::once(state).chain([p.offered.trim_end()].into_iter().filter(|o| !o.is_empty() && state == RUNNING)).chain(p.windows.iter().map(|w| w.1.trim_end())).map(|t| format!("{t}\n")).collect() } else { String::new() };
    drop(p);
    let downloads = if dirty[4] { crate::downloads::export() } else { String::new() };
    let mut ok = true;
    for (i, name, s) in [(0, HISTORY, history), (1, MARKS, marks), (2, SETTINGS, settings), (3, SESSION, tabs), (4, DOWNLOADS, downloads)] {
        if dirty[i] && place(name).is_some_and(|to| !write(&to, s.as_bytes())) {
            PROFILE.lock().unwrap().dirty[i] = true;
            ok = false;
        }
    }
    ok
}
fn changed(p: &mut Profile, list: usize) {
    p.dirty[list] = true;
    WAKE.notify_one();
}
/// Writes everything before the browser closes.
pub fn save() {
    save_sites();
    changed(&mut PROFILE.lock().unwrap(), 3);
    save_lists(CLOSED);
}

/// Encrypts or decrypts with the key Windows keeps for the user.
fn crypt(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    #[repr(C)]
    struct Blob {
        len: u32,
        data: *mut u8,
    }
    type Null = *mut std::ffi::c_void;
    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(i: *const Blob, name: *const u16, entropy: *const Blob, r: Null, prompt: Null, flags: u32, o: *mut Blob) -> i32;
        fn CryptUnprotectData(i: *const Blob, name: Null, entropy: *const Blob, r: Null, prompt: Null, flags: u32, o: *mut Blob) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(p: Null) -> Null;
    }
    let i = Blob { len: data.len() as u32, data: data.as_ptr() as *mut u8 };
    let mut o = Blob { len: 0, data: std::ptr::null_mut() };
    let nul = std::ptr::null_mut;
    // SAFETY: the input outlives the call, which only reads it; the output is a block of
    // `len` bytes that is copied and then released as documented. Flag 1 forbids UI.
    unsafe {
        let ok = if protect { CryptProtectData(&i, std::ptr::null(), std::ptr::null(), nul(), nul(), 1, &mut o) } else { CryptUnprotectData(&i, nul(), std::ptr::null(), nul(), nul(), 1, &mut o) };
        if ok == 0 || o.data.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(o.data, o.len as usize).to_vec();
        LocalFree(o.data as Null);
        Some(v)
    }
}

pub fn visit(url: &str, title: &str) {
    if !url.starts_with("http") || url.len() > 4000 || crate::net::context().private {
        return;
    }
    let mut p = PROFILE.lock().unwrap();
    if p.history.last().is_some_and(|h| h.1 == url) {
        return;
    }
    p.history.push((now(), clean(url), clean(&short(title))));
    if p.history.len() > KEEP + 500 {
        p.history.drain(..500);
    }
    changed(&mut p, 0);
}

/// Titles are as long as pages like; nobody reads this much.
fn short(title: &str) -> String {
    title.chars().take(300).collect()
}

/// What the user chose for `key`, if anything.
pub fn setting(key: &str) -> Option<String> {
    PROFILE.lock().unwrap().settings.iter().find(|s| s.0 == key).map(|s| s.1.clone())
}
pub fn set(key: &str, value: &str) {
    let mut p = PROFILE.lock().unwrap();
    p.settings.retain(|s| s.0 != key);
    p.settings.push((key.into(), clean(value)));
    changed(&mut p, 2);
}

pub fn bookmarked(url: &str) -> bool {
    PROFILE.lock().unwrap().bookmarks.iter().any(|b| b.0 == url)
}
pub fn toggle_bookmark(url: &str, title: &str) {
    let mut p = PROFILE.lock().unwrap();
    match p.bookmarks.iter().position(|b| b.0 == url) {
        Some(i) => drop(p.bookmarks.remove(i)),
        None => p.bookmarks.push((clean(url), clean(&short(title)))),
    }
    changed(&mut p, 1);
}

/// Bookmarks and visited pages matching what is typed: (title, URL). Those that are visited
/// often and lately come first, above all if their address begins with the text.
pub fn suggest(text: &str, max: usize) -> Vec<(String, String)> {
    let q = text.trim().to_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return vec![];
    }
    let (p, t) = (PROFILE.lock().unwrap(), now());
    // The score of an address and its last title, bookmarks first.
    let mut all: HashMap<&str, (f32, &str)> = HashMap::new();
    for (u, title) in &p.bookmarks {
        all.insert(u, (120.0, title));
    }
    for (when, u, title) in &p.history {
        let worth = match t.saturating_sub(*when) / 86400 {
            0..4 => 100.0,
            4..14 => 70.0,
            14..31 => 50.0,
            31..90 => 30.0,
            _ => 10.0,
        };
        let e = all.entry(u).or_insert((0.0, title));
        e.0 += worth;
        if !title.trim().is_empty() {
            e.1 = title;
        }
    }
    let fits = |(u, (score, title)): (&'_ str, (f32, &'_ str))| {
        let (u, title) = (u.to_string(), title.to_string());
        let (low, name) = (u.to_lowercase(), title.to_lowercase());
        let bare = low.split_once("://").map_or(low.as_str(), |x| x.1);
        let bare = bare.strip_prefix("www.").unwrap_or(bare);
        if !words.iter().all(|w| low.contains(w) || name.contains(w)) {
            return None;
        }
        // The beginning of a host counts most, then that of a word in the title.
        let near = if bare.starts_with(&q) || low.starts_with(&q) { 8.0 } else if name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(words[0])) { 2.0 } else { 1.0 };
        // The front page of a site is wanted more often than one of its pages.
        let front = if bare.find('/').is_none_or(|i| i + 1 == bare.len()) { 1.5 } else { 1.0 };
        Some((score * near * front, title, u))
    };
    let mut found: Vec<_> = all.into_iter().filter_map(fits).collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.2.len().cmp(&b.2.len())).then_with(|| a.2.cmp(&b.2)));
    found.into_iter().take(max).map(|f| (f.1, f.2)).collect()
}

/// Forgets what was visited since a moment.
pub fn clear_history(since: u64) {
    let mut p = PROFILE.lock().unwrap();
    p.history.retain(|h| h.0 < since);
    // Copies of files that could not be read are history as well.
    for f in p.dir.iter().flat_map(std::fs::read_dir).flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if name.starts_with("history") && name.ends_with(".bad") {
            let _ = std::fs::remove_file(f.path());
        }
    }
    changed(&mut p, 0);
}

/// `oxide://history` and `oxide://bookmarks`.
pub fn page(kind: &str) -> String {
    let escape = crate::net::escape_html;
    let p = PROFILE.lock().unwrap();
    let link = |t: &str, u: &str, when: &str| format!("<li><span>{when}</span><a href=\"{}\">{}</a><small>{}</small></li>", escape(u), escape(if t.trim().is_empty() { u } else { t }), escape(u));
    let (title, extra, items): (_, _, Vec<String>) = if kind == "bookmarks" {
        ("Yer İmleri", String::new(), p.bookmarks.iter().map(|(u, t)| link(t, u, "★")).collect())
    } else {
        let t = now();
        let ago = |s: u64| match t.saturating_sub(s) {
            d if d < 3600 => format!("{} dk", d / 60),
            d if d < 86400 => format!("{} sa", d / 3600),
            d => format!("{} gün", d / 86400),
        };
        ("Geçmiş", "<a class=clear href=\"oxide://settings#clear\">Geçmişi temizle</a>".into(), p.history.iter().rev().take(500).map(|(s, u, n)| link(n, u, &ago(*s))).collect())
    };
    let list = if items.is_empty() { "<p>Henüz kayıt yok.</p>".into() } else { format!("<ul>{}</ul>", items.concat()) };
    format!(
        r#"<!DOCTYPE html><html lang="tr"><meta charset="utf-8"><title>{title}</title><style>{}
body{{font-family:"Segoe UI",sans-serif;background:var(--bg);color:var(--text);margin:0;padding:32px 24px}}
.wrap{{max-width:860px;margin:0 auto}} h1{{color:var(--accent);font-size:28px;margin:0 0 16px}}
header{{display:flex;justify-content:space-between;align-items:baseline}} ul{{list-style:none;margin:0;padding:0}}
li{{display:flex;gap:14px;align-items:baseline;padding:9px 12px;border-bottom:1px solid var(--line);font-size:14px}} li:hover{{background:var(--card)}}
li span{{color:var(--soft);width:52px;flex:none;text-align:right}} a{{color:var(--link);text-decoration:none}} li a{{white-space:nowrap;overflow:hidden;text-overflow:ellipsis;flex:0 1 auto;max-width:60%}}
small{{color:var(--soft);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;flex:1}} .clear{{font-size:13px}}
</style><div class="wrap"><header><h1>{title}</h1>{extra}</header>{list}</div></html>"#,
        crate::theme::PAGE_COLORS
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oxide-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn unreadable_files_are_kept() {
        let d = folder("profile");
        let sites = crypt("c\u{1c}s".as_bytes(), true).unwrap();
        let fill = || {
            std::fs::write(d.join(HISTORY), b"7\thttps://a.test/\tA\n8\thttps://b.test/\tB\xff\n").unwrap();
            std::fs::write(d.join(MARKS), "https://a.test/\tA\n").unwrap();
            std::fs::write(d.join(SITES), &sites).unwrap();
        };
        let (p, s) = Profile::load(&d);
        assert_eq!((p.history.len(), p.bookmarks.len(), s.as_str(), p.news.len()), (0, 0, "", 0));
        fill();
        let (p, s) = Profile::load(&d);
        assert_eq!((p.history.len(), p.bookmarks.len(), s.as_str(), p.news.len()), (2, 1, "c\u{1c}s", 0));
        assert_eq!((p.history[1].0, p.history[1].2.as_str()), (8, "B\u{fffd}"));
        // Damaged files are put aside, each under a name of its own.
        for n in ["sites.bad", "sites-2.bad"] {
            std::fs::write(d.join(SITES), b"damaged").unwrap();
            let (p, s) = Profile::load(&d);
            assert_eq!((s.as_str(), p.news.len(), p.foreign.len()), ("", 1, 0));
            assert!(std::fs::read(d.join(n)).unwrap() == b"damaged" && !d.join(SITES).exists());
        }
        // A file that another program holds is waited for, and never written if that lasts.
        fill();
        let hold = |n: &str| {
            let mut o = File::options();
            std::os::windows::fs::OpenOptionsExt::share_mode(o.read(true), 0);
            o.open(d.join(n)).unwrap()
        };
        let (f, d2) = (hold(HISTORY), d.clone());
        let t = std::thread::spawn(move || Profile::load(&d2).0);
        std::thread::sleep(Duration::from_millis(300));
        drop(f);
        assert_eq!(t.join().unwrap().history.len(), 2);
        let f = hold(MARKS);
        let (p, _) = Profile::load(&d);
        assert_eq!((p.foreign.as_slice(), p.history.len()), (&[MARKS][..], 2));
        drop(f);
        assert_eq!(std::fs::read(d.join(MARKS)).unwrap(), b"https://a.test/\tA\n");
        assert!(write(&d.join(MARKS), b"x") && std::fs::read(d.join(MARKS)).unwrap() == b"x" && !d.join("bookmarks.tmp").exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_second_copy_hands_over() {
        let d = folder("copies");
        let short = Duration::from_millis(300);
        let (mut one, mut two) = (None, None);
        assert_eq!(enter(&d, &[], &mut one, short), Turn::Mine);
        // The first copy hangs, answers, and ends.
        assert_eq!(enter(&d, &["https://a.test/".into()], &mut two, short), Turn::Taken);
        assert!(notes(&d).is_empty() && two.is_none());
        let d2 = d.clone();
        let t = std::thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                let v = notes(&d2);
                if !v.is_empty() || Instant::now() > end {
                    return v;
                }
                signal(&d2, false);
            }
        });
        assert_eq!(enter(&d, &["https://a.test/ç".into(), "oxide://home".into()], &mut two, Duration::from_secs(10)), Turn::Handed);
        assert_eq!(t.join().unwrap(), ["https://a.test/ç", "oxide://home"]);
        let t = std::thread::spawn(move || {
            std::thread::sleep(short);
            drop(one);
        });
        assert_eq!(enter(&d, &["https://a.test/".into()], &mut two, Duration::from_secs(10)), Turn::Mine);
        t.join().unwrap();
        assert!(notes(&d).is_empty() && two.is_some());
        // One that takes long to close is waited for.
        std::fs::write(d.join(CLOSING), "").unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(short * 3);
            drop(two);
        });
        let mut three = None;
        assert_eq!(enter(&d, &["https://a.test/".into()], &mut three, short), Turn::Mine);
        t.join().unwrap();
        assert!(three.is_some() && !d.join(CLOSING).exists());
        // A file that another program holds for a moment is written all the same.
        #[cfg(windows)]
        {
            let f = d.join("x.tsv");
            assert!(write(&f, b"1"));
            let held = std::os::windows::fs::OpenOptionsExt::share_mode(File::options().read(true), 1).open(&f).unwrap();
            let t = std::thread::spawn(move || {
                std::thread::sleep(short);
                drop(held);
            });
            assert!(write(&f, b"2"));
            t.join().unwrap();
            assert_eq!(read(&f).unwrap(), b"2");
        }
        drop(three);
        std::fs::remove_dir_all(d).unwrap();
    }
}

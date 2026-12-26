//! Files on their way to the disk. They are written while they arrive, under a name of
//! their own next to the place they are for, and get their name when they are complete.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::net::{self, Rest};

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    /// The user is choosing a place.
    Asking,
    Running,
    Done,
    /// Did not work, and why.
    Failed(String),
    /// Given up by the user.
    Stopped,
}
#[derive(Clone)]
pub struct Item {
    pub id: u64,
    pub name: String,
    pub url: String,
    /// Where it is or will be; empty as long as nobody knows.
    pub path: PathBuf,
    pub size: Option<u64>,
    pub got: u64,
    pub state: State,
    /// Bytes in a second.
    pub speed: f32,
    /// Seconds since 1970 when it began.
    pub when: u64,
    pub private: bool,
    stop: Arc<AtomicBool>,
}
impl Item {
    /// How much is there, from 0 to 1.
    pub fn part(&self) -> Option<f32> {
        self.size.filter(|s| *s > 0).map(|s| (self.got as f64 / s as f64).min(1.0) as f32)
    }
}

type Tell = Box<dyn Fn(Result<PathBuf, String>) + Send>;
/// What waits for a place: the bytes and who wants to know how it ends.
type Waiting = (u64, Rest, Tell);

/// Newest last.
static LIST: Mutex<Vec<Item>> = Mutex::new(vec![]);
static WAITING: Mutex<Vec<Waiting>> = Mutex::new(vec![]);
/// The files that have a thread, also those that the user gave up and whose server is silent:
/// number, whether it is private, and place.
static WRITERS: Mutex<Vec<(u64, bool, PathBuf)>> = Mutex::new(vec![]);
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Called when something in the list changed.
static LISTENER: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);
const KEEP: usize = 100;
/// What the name of a file that is not complete ends with.
const PART: &str = ".indiriliyor";

pub fn listen(f: impl Fn() + Send + 'static) {
    *LISTENER.lock().unwrap() = Some(Box::new(f));
}
fn changed(save: bool) {
    if save {
        crate::profile::downloads_changed();
    }
    if let Some(f) = &*LISTENER.lock().unwrap() {
        f();
    }
}
fn update(id: u64, f: impl FnOnce(&mut Item)) {
    if let Some(i) = LIST.lock().unwrap().iter_mut().find(|i| i.id == id) {
        f(i);
    }
}
pub fn find(id: u64) -> Option<Item> {
    LIST.lock().unwrap().iter().find(|i| i.id == id).cloned()
}
/// Newest first. Private windows and the others do not see each other's.
pub fn list(private: bool) -> Vec<Item> {
    LIST.lock().unwrap().iter().rev().filter(|i| i.private == private).cloned().collect()
}
/// How many are running, in private windows, the others, or both.
pub fn running(private: Option<bool>) -> usize {
    LIST.lock().unwrap().iter().filter(|i| i.state == State::Running && private.is_none_or(|p| p == i.private)).count()
}

/// Where files go: the folder that the user chose, if it is there.
pub fn folder() -> Option<PathBuf> {
    let own = crate::profile::setting("downloads").map(PathBuf::from).filter(|d| d.is_absolute() && d.is_dir());
    own.or_else(usual_folder).filter(|d| d.is_dir())
}
#[cfg(not(test))]
pub fn usual_folder() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|d| PathBuf::from(d).join("Downloads"))
}
/// Tests keep out of the user's folder.
#[cfg(test)]
pub fn usual_folder() -> Option<PathBuf> {
    let d = std::env::temp_dir().join("oxide-test-downloads");
    std::fs::create_dir_all(&d).ok().map(|_| d)
}

/// Takes a file. With `ask` it waits until `place` is called; otherwise it is written to the
/// folder at once. `tell` hears how it ends.
pub fn begin(name: &str, url: &str, rest: Rest, ask: bool, tell: impl Fn(Result<PathBuf, String>) + Send + 'static) -> u64 {
    let id = NEXT.fetch_add(1, Relaxed);
    let when = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // Data in an address may be as large as the file, and what answered a form cannot be asked for again.
    let url = if url.len() > 2000 || rest.sent { String::new() } else { url.to_string() };
    let item = Item { id, name: name.into(), url, path: PathBuf::new(), size: rest.size, got: 0, state: State::Asking, speed: 0.0, when, private: net::context().private, stop: Default::default() };
    let mut l = LIST.lock().unwrap();
    l.push(item);
    if l.len() > KEEP {
        if let Some(i) = l.iter().position(|i| !matches!(i.state, State::Running | State::Asking)) {
            l.remove(i);
        }
    }
    drop(l);
    WAITING.lock().unwrap().push((id, rest, Box::new(tell)));
    if ask {
        changed(false);
    } else {
        start(id, None);
    }
    id
}
/// The answer of the user to where the file should go. Without a place it is given up.
pub fn place(id: u64, to: Option<PathBuf>) {
    match to {
        Some(p) => start(id, Some(p)),
        None => {
            WAITING.lock().unwrap().retain(|w| w.0 != id);
            LIST.lock().unwrap().retain(|i| i.id != id);
            changed(false);
        }
    }
}
/// Gives up a file that is on its way.
pub fn stop(id: u64) {
    update(id, |i| {
        i.stop.store(true, Relaxed);
        if i.state == State::Running {
            i.state = State::Stopped;
        }
    });
    changed(true);
}
/// Takes one that is over out of the list. The file stays.
pub fn forget(id: u64) {
    LIST.lock().unwrap().retain(|i| i.id != id || i.state == State::Running);
    changed(true);
}
/// Forgets what is over and began after `since`.
pub fn clear(since: u64, private: bool) {
    LIST.lock().unwrap().retain(|i| matches!(i.state, State::Running | State::Asking) || i.private != private || i.when < since);
    changed(true);
}
/// Asks the server again for a file that did not arrive.
pub fn again(id: u64) {
    let Some(i) = find(id).filter(|i| matches!(i.state, State::Failed(_) | State::Stopped) && i.url.starts_with("http")) else { return };
    let who = net::Context { private: i.private, guest: false };
    let new = Item { state: State::Running, size: None, got: 0, speed: 0.0, stop: Default::default(), ..i };
    update(id, |i| *i = new.clone());
    work(new, move |i| {
        net::enter(who);
        let mut req = net::Request::get(&i.url, "*/*");
        (req.top, req.save) = (true, Some(i.name.clone()));
        let r = net::load_document(&req);
        let Some(rest) = r.rest else {
            return Err(if r.status >= 400 { format!("sunucu {} yanıtını verdi", r.status) } else { "sunucuya ulaşılamadı".into() });
        };
        if i.stop.load(Relaxed) {
            return Err(String::new());
        }
        i.size = rest.size;
        update(i.id, |x| x.size = rest.size);
        write(i, &rest, None)
    }, |_| {});
}
/// Ends everything, for a browser that is closing. Waits a little until the halves are gone.
pub fn stop_all(private: Option<bool>) {
    let of = |p: bool| private.is_none_or(|x| x == p);
    let items: Vec<Item> = LIST.lock().unwrap().iter().filter(|i| of(i.private)).cloned().collect();
    for i in &items {
        if i.state == State::Asking { place(i.id, None) } else { stop(i.id) }
    }
    let left = || WRITERS.lock().unwrap().iter().filter(|w| of(w.1)).map(|w| w.2.clone()).collect::<Vec<_>>();
    let end = Instant::now() + Duration::from_millis(800);
    while Instant::now() < end && !left().is_empty() {
        std::thread::sleep(Duration::from_millis(10));
    }
    // These threads still wait for their servers.
    left().iter().for_each(|p| sweep(p));
}
/// Removes what is there of a file that never became complete.
fn sweep(path: &Path) {
    if path.is_absolute() {
        let _ = std::fs::remove_file(beside(path));
        if std::fs::metadata(path).is_ok_and(|m| m.len() == 0) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn start(id: u64, to: Option<PathBuf>) {
    let waiting = {
        let mut w = WAITING.lock().unwrap();
        w.iter().position(|w| w.0 == id).map(|i| w.remove(i))
    };
    let (Some((_, rest, tell)), Some(item)) = (waiting, find(id)) else { return };
    update(id, |i| i.state = State::Running);
    work(item, move |i| write(i, &rest, to), tell);
}
/// Gives a file a thread of its own: slow servers must not hold up what pages load.
fn work(mut item: Item, f: impl FnOnce(&mut Item) -> Result<PathBuf, String> + Send + 'static, tell: impl Fn(Result<PathBuf, String>) + Send + 'static) {
    let id = item.id;
    WRITERS.lock().unwrap().push((id, item.private, PathBuf::new()));
    changed(false);
    std::thread::spawn(move || {
        let r = f(&mut item);
        let stopped = item.stop.load(Relaxed);
        update(id, |i| {
            i.state = match &r {
                Ok(_) => State::Done,
                Err(_) if stopped => State::Stopped,
                Err(e) => State::Failed(e.clone()),
            };
            if let Ok(p) = &r {
                i.path.clone_from(p);
                i.size = Some(i.got);
            }
        });
        WRITERS.lock().unwrap().retain(|w| w.0 != id);
        changed(true);
        tell(r);
    });
}

fn write(item: &Item, rest: &Rest, to: Option<PathBuf>) -> Result<PathBuf, String> {
    let mut from = rest.open().ok_or("yanıt artık yok")?;
    let text = |e: std::io::Error| e.to_string();
    // The user agreed to replace what he chose; otherwise an empty file keeps the name free.
    let (path, held) = match to {
        Some(p) => (p, false),
        None => (reserve(&item.name).map_err(text)?, true),
    };
    let part = beside(&path);
    update(item.id, |i| {
        i.path.clone_from(&path);
        i.name = path.file_name().map_or(i.name.clone(), |n| n.to_string_lossy().into_owned());
    });
    if let Some(w) = WRITERS.lock().unwrap().iter_mut().find(|w| w.0 == item.id) {
        w.2.clone_from(&path);
    }
    // The next start throws the half away if this one ends suddenly.
    changed(true);
    let r = fill(item, &mut *from, &part).and_then(|_| {
        // Tells Windows where the file comes from, so that it warns before running it.
        let mut mark = part.clone().into_os_string();
        mark.push(":Zone.Identifier");
        let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
        finish(&part, &path).map_err(text)
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
        if held {
            let _ = std::fs::remove_file(&path);
        }
    }
    r.map(|_| path)
}
fn beside(p: &Path) -> PathBuf {
    let mut n = p.as_os_str().to_owned();
    n.push(PART);
    n.into()
}
/// Virus scanners look at a new file first, which may take a moment.
fn finish(part: &Path, path: &Path) -> std::io::Result<()> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::rename(part, path) {
            Err(e) if Instant::now() > end => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
            ok => return ok,
        }
    }
}
fn fill(item: &Item, from: &mut dyn Read, part: &Path) -> Result<(), String> {
    let mut f = std::fs::File::create(part).map_err(|e| e.to_string())?;
    let (mut buf, mut got) = (vec![0u8; 128 << 10], 0u64);
    let (mut told, mut before) = (Instant::now(), 0);
    loop {
        let n = match from.read(&mut buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            r => r.map_err(|e| format!("bağlantı koptu: {e}"))?,
        };
        if item.stop.load(Relaxed) {
            return Err("iptal edildi".into());
        }
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        got += n as u64;
        let t = told.elapsed();
        if t > Duration::from_millis(200) {
            let now = (got - before) as f32 / t.as_secs_f32();
            (told, before) = (Instant::now(), got);
            update(item.id, |i| {
                i.got = got;
                i.speed = if i.speed == 0.0 { now } else { i.speed * 0.8 + now * 0.2 };
            });
            changed(false);
        }
    }
    update(item.id, |i| i.got = got);
    if item.size.is_some_and(|s| got < s) {
        return Err("bağlantı dosya bitmeden kapandı".into());
    }
    Ok(())
}
/// Makes an empty file in the folder, under a name that is not taken yet.
fn reserve(name: &str) -> std::io::Result<PathBuf> {
    let dir = folder().ok_or_else(|| std::io::Error::other("İndirilenler klasörü yok"))?;
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for i in 0..1000 {
        let p = dir.join(if i == 0 { format!("{stem}{ext}") } else { format!("{stem} ({i}){ext}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("uygun dosya adı bulunamadı"))
}

/// The list for the profile: when, state, size, address and place.
pub fn export() -> String {
    let busy: Vec<u64> = WRITERS.lock().unwrap().iter().map(|w| w.0).collect();
    let line = |i: &Item| {
        let (state, why) = match &i.state {
            State::Stopped if busy.contains(&i.id) => ("running", ""),
            State::Done => ("done", ""),
            State::Failed(e) => ("failed", e.as_str()),
            State::Stopped => ("stopped", ""),
            State::Running => ("running", ""),
            State::Asking => return None,
        };
        let clean = |s: &str| s.replace(char::is_control, " ");
        Some(format!("{}\t{state}\t{}\t{}\t{}\t{}\t{}\n", i.when, i.got, clean(&i.name), clean(&i.url), clean(&i.path.to_string_lossy()), clean(why)))
    };
    LIST.lock().unwrap().iter().filter(|i| !i.private).filter_map(line).collect()
}
pub fn import(s: &str) {
    let read = |l: &str| {
        let [when, state, got, name, url, path, why] = l.split('\t').collect::<Vec<_>>().try_into().ok()?;
        let running = state == "running" && Path::new(path).is_absolute();
        let state = match state {
            "done" => State::Done,
            "failed" => State::Failed(why.into()),
            _ => State::Stopped,
        };
        // The browser ended in the middle of it.
        if running {
            sweep(Path::new(path));
        }
        let got = got.parse().ok()?;
        Some(Item { id: NEXT.fetch_add(1, Relaxed), name: name.into(), url: url.into(), path: path.into(), size: Some(got), got, state, speed: 0.0, when: when.parse().ok()?, private: false, stop: Default::default() })
    };
    let mut l = LIST.lock().unwrap();
    let old: Vec<Item> = s.lines().filter_map(read).collect();
    l.splice(..0, old.into_iter().rev().take(KEEP).rev());
}

/// `12,3 MB`.
pub fn bytes(n: u64) -> String {
    let (mut v, mut unit) = (n as f64, "bayt");
    for u in ["KB", "MB", "GB", "TB"] {
        if v < 1000.0 {
            break;
        }
        (v, unit) = (v / 1024.0, u);
    }
    if unit == "bayt" || v >= 100.0 { format!("{v:.0} {unit}") } else { format!("{v:.1} {unit}").replace('.', ",") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// Gives `n` bytes and then what `end` says.
    struct Slow(usize, Option<std::io::ErrorKind>, Duration);
    impl Read for Slow {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(self.2);
            let n = b.len().min(self.0).min(1000);
            b[..n].fill(b'x');
            self.0 -= n;
            if n == 0 { self.1.map_or(Ok(0), |e| Err(e.into())) } else { Ok(n) }
        }
    }
    fn run(name: &str, rest: Rest) -> (u64, std::sync::mpsc::Receiver<Result<PathBuf, String>>) {
        let (tx, rx) = channel();
        (begin(name, "https://a.test/x", rest, false, move |r| drop(tx.send(r))), rx)
    }
    fn wait(rx: &std::sync::mpsc::Receiver<Result<PathBuf, String>>) -> Result<PathBuf, String> {
        rx.recv_timeout(Duration::from_secs(30)).unwrap()
    }

    #[test]
    fn files_are_written_while_they_arrive() {
        let none = Duration::ZERO;
        let (id, rx) = run("tam.bin", Rest::new(Slow(5000, None, none), Some(5000)));
        let p = wait(&rx).unwrap();
        assert_eq!((std::fs::read(&p).unwrap().len(), find(id).unwrap().state), (5000, State::Done));
        assert!(std::fs::read_to_string(format!("{}:Zone.Identifier", p.display())).unwrap().contains("ZoneId=3"));
        // The next one of that name gets another one.
        let (_, rx) = run("tam.bin", Rest::new(Slow(10, None, none), None));
        let q = wait(&rx).unwrap();
        assert!(q != p && q.to_string_lossy().contains("tam ("), "{q:?}");
        // What breaks off leaves nothing behind, neither the half nor the empty file.
        for (rest, why) in [(Rest::new(Slow(5000, None, none), Some(6000)), "bitmeden"), (Rest::new(Slow(5000, Some(std::io::ErrorKind::ConnectionReset), none), None), "koptu")] {
            let (id, rx) = run("yarim.bin", rest);
            assert!(wait(&rx).unwrap_err().contains(why));
            let i = find(id).unwrap();
            assert!(matches!(i.state, State::Failed(_)) && !i.path.exists() && !beside(&i.path).exists());
        }
        // The user gives one up in the middle, and it is seen while it grows.
        let (id, rx) = run("dur.bin", Rest::new(Slow(usize::MAX, None, Duration::from_millis(1)), Some(1 << 40)));
        let end = Instant::now() + Duration::from_secs(30);
        while find(id).unwrap().got == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        let i = find(id).unwrap();
        assert!(i.got > 0 && i.part().unwrap() < 0.1 && beside(&i.path).exists() && running(None) > 0 && running(Some(true)) == 0);
        stop(id);
        assert!(wait(&rx).is_err() && find(id).unwrap().state == State::Stopped && !i.path.exists() && !beside(&i.path).exists());
        for p in [p, q] {
            std::fs::remove_file(p).unwrap();
        }
    }

    #[test]
    fn a_silent_server_holds_nobody_up() {
        struct Silent(bool);
        impl Read for Silent {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                if !std::mem::replace(&mut self.0, true) {
                    b[0] = b'x';
                    return Ok(1);
                }
                std::thread::sleep(Duration::from_secs(3));
                Err(std::io::ErrorKind::TimedOut.into())
            }
        }
        let (id, rx) = run("sessiz.bin", Rest::new(Silent(false), Some(10)));
        let end = Instant::now() + Duration::from_secs(20);
        while !find(id).is_some_and(|i| beside(&i.path).exists() && !i.path.as_os_str().is_empty()) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        // The profile knows the place while it is on its way, also when it was just given up.
        let line = |s: &str| export().lines().any(|l| l.contains("\tsessiz") && l.contains(s));
        assert!(line("\trunning\t"), "{}", export());
        stop(id);
        assert_eq!(find(id).unwrap().state, State::Stopped);
        assert!(line("\trunning\t") && rx.try_recv().is_err());
        let i = find(id).unwrap();
        assert!(wait(&rx).is_err() && !i.path.exists() && !beside(&i.path).exists());
        assert!(line("\tstopped\t"));
        // Only what a plain request brought can be asked for again.
        let mut answer = Rest::new(Slow(10, None, Duration::ZERO), None);
        answer.sent = true;
        let (sent, rx) = run("form.bin", answer);
        std::fs::remove_file(wait(&rx).unwrap()).unwrap();
        assert_eq!(find(sent).unwrap().url, "");
        [id, sent].into_iter().for_each(forget);
    }

    #[test]
    fn the_user_may_choose_the_place() {
        let (tx, rx) = channel();
        let dir = std::env::temp_dir().join(format!("oxide-place-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let to = dir.join("seçilen.txt");
        std::fs::write(&to, "eski").unwrap();
        let of = |s: &'static str| Rest::new(s.as_bytes(), Some(4));
        let t = tx.clone();
        let id = begin("a.txt", "https://a.test/", of("yeni"), true, move |r| drop(t.send(r)));
        assert_eq!(find(id).unwrap().state, State::Asking);
        place(id, Some(to.clone()));
        assert_eq!(rx.recv_timeout(Duration::from_secs(30)).unwrap().unwrap(), to);
        assert_eq!(std::fs::read(&to).unwrap(), b"yeni");
        let id = begin("b.txt", "https://a.test/", of("yeni"), true, move |r| drop(tx.send(r)));
        place(id, None);
        assert!(find(id).is_none() && rx.recv_timeout(Duration::from_millis(100)).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lists_are_kept() {
        import("7\tdone\t2048\ta.zip\thttps://liste.test/a.zip\tC:\\x\\a.zip\t\n8\tfailed\t1\tb.zip\thttps://liste.test/b.zip\t\tbağlantı koptu\nbozuk\n");
        let l: Vec<Item> = list(false).into_iter().filter(|i| i.url.contains("liste.test")).collect();
        assert_eq!((l.len(), l[0].name.as_str(), &l[0].state, l[1].got), (2, "b.zip", &State::Failed("bağlantı koptu".into()), 2048));
        assert!(export().contains("7\tdone\t2048\ta.zip\thttps://liste.test/a.zip\tC:\\x\\a.zip\t\n"));
        l.iter().for_each(|i| forget(i.id));
        assert!(!export().contains("liste.test"));
        // Halves of a run that ended suddenly are thrown away, whole files are not.
        let dir = usual_folder().unwrap();
        for (name, text) in [("kopuk.bin", ""), ("kopuk.bin.indiriliyor", "abc"), ("dolu.bin", "x")] {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let line = |n: &str| format!("9\trunning\t3\t{n}\thttps://liste.test/{n}\t{}\t\n", dir.join(n).display());
        import(&(line("kopuk.bin") + &line("dolu.bin")));
        assert_eq!(["kopuk.bin", "kopuk.bin.indiriliyor", "dolu.bin"].map(|n| dir.join(n).exists()), [false, false, true]);
        std::fs::remove_file(dir.join("dolu.bin")).unwrap();
        list(false).into_iter().filter(|i| i.url.contains("liste.test")).for_each(|i| forget(i.id));
        assert_eq!([0, 999, 1536, 5 << 20, 300 << 20].map(bytes), ["0 bayt", "999 bayt", "1,5 KB", "5,0 MB", "300 MB"]);
    }
}

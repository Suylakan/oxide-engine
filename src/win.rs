//! What only Windows can do for the window of the browser: its dialogs for files and folders,
//! showing a file in the Explorer, and whether the user likes it dark.

use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

pub type Null = *mut std::ffi::c_void;

/// Text for the functions of Windows, with the zero at its end.
pub fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn path_of(b: &[u16]) -> PathBuf {
    std::ffi::OsString::from_wide(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]).into()
}

/// The window that dialogs belong to: the one the user looked at last.
static OWNER: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
pub fn owner() -> isize {
    OWNER.load(std::sync::atomic::Ordering::Relaxed)
}
pub fn set_owner(w: isize) {
    OWNER.store(w, std::sync::atomic::Ordering::Relaxed);
}

/// Whether apps are dark on this computer.
pub fn dark() -> bool {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(key: isize, sub: *const u16, name: *const u16, flags: u32, ty: *mut u32, data: *mut u32, len: *mut u32) -> i32;
    }
    let (sub, name) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), wide("AppsUseLightTheme"));
    let (mut v, mut len) = (1u32, 4u32);
    // SAFETY: both names end in zero, and the value has room for the four bytes of a number,
    // which is the only type that flag 0x10 lets through. -2147483647 is the key of the user.
    let ok = unsafe { RegGetValueW(i32::MIN as isize + 1, sub.as_ptr(), name.as_ptr(), 0x10, std::ptr::null_mut(), &mut v, &mut len) == 0 };
    ok && v == 0
}

/// Shows a file in its folder.
pub fn show(p: &Path) {
    use std::os::windows::process::CommandExt;
    // The Explorer reads its arguments in a way of its own.
    let mut what = std::ffi::OsString::from("/select,\"");
    what.push(p);
    what.push("\"");
    let _ = std::process::Command::new("explorer.exe").raw_arg(what).spawn();
}
/// Opens a file or a folder with the program that Windows has for it. Files from the web carry
/// a mark, so Windows asks before it runs a program.
pub fn open(p: &Path) {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(w: Null, verb: *const u16, file: *const u16, args: *const u16, dir: *const u16, show: i32) -> isize;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn OleInitialize(p: Null) -> i32;
        fn OleUninitialize();
    }
    let (verb, file) = (wide("open"), wide(p));
    // SAFETY: the texts end in zero and outlive the call. Some programs are started through COM,
    // which this thread begins and ends for itself.
    unsafe {
        let ole = OleInitialize(std::ptr::null_mut()) >= 0;
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1);
        if ole {
            OleUninitialize();
        }
    }
}

#[repr(C)]
struct SaveDialog {
    size: u32,
    owner: isize,
    instance: Null,
    filter: *const u16,
    custom: *mut u16,
    max_custom: u32,
    /// The chosen filter, from 1.
    at: u32,
    file: *mut u16,
    max_file: u32,
    title_of: *mut u16,
    max_title: u32,
    dir: *const u16,
    title: *const u16,
    flags: u32,
    offsets: [u16; 2],
    ext: *const u16,
    data: isize,
    hook: Null,
    template: *const u16,
    reserved: Null,
    zero: u32,
    more: u32,
}
/// Asks where to save. `kinds`: names of file types and their endings, such as `*.html`.
/// Returns the file and the chosen type. Blocks, so it needs a thread of its own.
pub fn save_as(owner: isize, name: &str, dir: Option<&Path>, kinds: &[(&str, &str)]) -> Option<(PathBuf, usize)> {
    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetSaveFileNameW(d: *mut SaveDialog) -> i32;
    }
    let mut file = vec![0u16; 4096];
    let start: Vec<u16> = name.encode_utf16().take(1000).collect();
    file[..start.len()].copy_from_slice(&start);
    let filter: Vec<u16> = kinds.iter().flat_map(|k| [wide(k.0), wide(k.1)].concat()).chain([0]).collect();
    let dir = dir.map(wide);
    let at = kinds.iter().position(|k| name.ends_with(&k.1[1..])).unwrap_or(0);
    // Added to names without an ending.
    let ext = kinds.get(at).and_then(|k| k.1.strip_prefix("*.")).filter(|e| *e != "*").map(wide);
    let or_null = |v: &Option<Vec<u16>>| v.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    let null = std::ptr::null_mut;
    let mut d = SaveDialog {
        size: size_of::<SaveDialog>() as u32,
        owner,
        instance: null(),
        filter: filter.as_ptr(),
        custom: std::ptr::null_mut(),
        max_custom: 0,
        at: at as u32 + 1,
        file: file.as_mut_ptr(),
        max_file: file.len() as u32,
        title_of: std::ptr::null_mut(),
        max_title: 0,
        dir: or_null(&dir),
        title: std::ptr::null(),
        // Asks before it replaces a file, and leaves the folder of the program alone.
        flags: 0x2 | 0x4 | 0x8 | 0x800 | 0x80000,
        offsets: [0; 2],
        ext: or_null(&ext),
        data: 0,
        hook: null(),
        template: std::ptr::null(),
        reserved: null(),
        zero: 0,
        more: 0,
    };
    // SAFETY: the structure is laid out as documented, and everything it points to lives on
    // until the dialog is closed.
    (unsafe { GetSaveFileNameW(&mut d) } != 0).then(|| (path_of(&file), (d.at as usize).saturating_sub(1)))
}

/// Asks for a folder. Blocks, so it needs a thread of its own.
pub fn pick_folder(owner: isize, title: &str) -> Option<PathBuf> {
    #[repr(C)]
    struct Browse {
        owner: isize,
        root: Null,
        name: *mut u16,
        title: *const u16,
        flags: u32,
        callback: Null,
        data: isize,
        image: i32,
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHBrowseForFolderW(b: *mut Browse) -> Null;
        fn SHGetPathFromIDListW(id: Null, path: *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn OleInitialize(p: Null) -> i32;
        fn OleUninitialize();
        fn CoTaskMemFree(p: Null);
    }
    let (title, mut name, mut path) = (wide(title), [0u16; 260], [0u16; 260]);
    let null = std::ptr::null_mut;
    // Only folders of the disk, in the dialog that can also make new ones.
    let mut b = Browse { owner, root: null(), name: name.as_mut_ptr(), title: title.as_ptr(), flags: 0x1 | 0x40, callback: null(), data: 0, image: 0 };
    // SAFETY: both buffers have the 260 characters that the functions ask for; the list that
    // comes back is released once.
    unsafe {
        let ole = OleInitialize(null()) >= 0;
        let id = SHBrowseForFolderW(&mut b);
        let ok = !id.is_null() && SHGetPathFromIDListW(id, path.as_mut_ptr()) != 0;
        CoTaskMemFree(id);
        if ole {
            OleUninitialize();
        }
        ok.then(|| path_of(&path))
    }
}

// ───────────────────────── printers ─────────────────────────

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetDeviceCaps(dc: isize, what: i32) -> i32;
    fn DeleteDC(dc: isize) -> i32;
    fn StartDocW(dc: isize, d: *const DocInfo) -> i32;
    fn StartPage(dc: isize) -> i32;
    fn EndPage(dc: isize) -> i32;
    fn EndDoc(dc: isize) -> i32;
    fn AbortDoc(dc: isize) -> i32;
    fn SetStretchBltMode(dc: isize, mode: i32) -> i32;
    fn StretchDIBits(dc: isize, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const u8, info: *const DibInfo, colors: u32, op: u32) -> i32;
}
#[repr(C)]
struct DocInfo {
    size: i32,
    name: *const u16,
    file: *const u16,
    kind: *const u16,
    flags: u32,
}
#[repr(C)]
struct DibInfo {
    size: u32,
    w: i32,
    h: i32,
    planes: u16,
    bits: u16,
    compression: u32,
    image: u32,
    per_meter: [i32; 2],
    colors: [u32; 2],
}

/// A printer that the user chose, and what of it. Belongs to whoever holds it, in any thread.
pub struct Printer {
    dc: isize,
    /// Size of the paper in CSS pixels, dots per inch.
    pub size: (f32, f32),
    pub dots: (f32, f32),
    /// Where the part of the paper begins that can be printed on, in dots.
    edge: (i32, i32),
    /// The first and last page.
    pub range: (usize, usize),
    pub copies: u32,
    /// Prints to this file instead.
    file: Option<Vec<u16>>,
}
impl Drop for Printer {
    fn drop(&mut self) {
        // SAFETY: nobody else has the handle.
        unsafe { DeleteDC(self.dc) };
    }
}

/// Pages on their way to the printer. Dropped before its end, nothing is printed.
pub struct Job<'a>(&'a Printer, bool);

impl Printer {
    fn new(dc: isize, range: (usize, usize), copies: u32) -> Printer {
        // SAFETY: only asks about the printer.
        let [w, h, x, y, dx, dy] = [110, 111, 112, 113, 88, 90].map(|i| unsafe { GetDeviceCaps(dc, i) }.max(0));
        let (dx, dy) = (dx.max(50) as f32, dy.max(50) as f32);
        Printer { dc, size: (w.max(50) as f32 / dx * 96.0, h.max(50) as f32 / dy * 96.0), dots: (dx, dy), edge: (x, y), range, copies, file: None }
    }
    /// A printer by its name, writing to a file.
    #[cfg(test)]
    pub fn named(name: &str, file: &Path) -> Option<Printer> {
        #[link(name = "gdi32")]
        unsafe extern "system" {
            fn CreateDCW(driver: *const u16, device: *const u16, port: *const u16, mode: Null) -> isize;
        }
        let name = wide(name);
        // SAFETY: both names end in zero.
        let dc = unsafe { CreateDCW(wide("WINSPOOL").as_ptr(), name.as_ptr(), std::ptr::null(), std::ptr::null_mut()) };
        (dc != 0).then(|| {
            let mut p = Printer::new(dc, (1, usize::MAX), 1);
            p.file = Some(wide(file));
            p
        })
    }

    pub fn start(&self, title: &str) -> Result<Job<'_>, String> {
        let name: String = title.chars().filter(|c| !c.is_control()).take(60).collect();
        let name = wide(if name.trim().is_empty() { "Oxide" } else { name.trim() });
        let file = self.file.as_ref().map_or(std::ptr::null(), |f| f.as_ptr());
        let d = DocInfo { size: size_of::<DocInfo>() as i32, name: name.as_ptr(), file, kind: std::ptr::null(), flags: 0 };
        // SAFETY: the texts end in zero and outlive the call.
        if unsafe { StartDocW(self.dc, &d) } <= 0 { Err("Yazıcı işi başlatılamadı.".into()) } else { Ok(Job(self, false)) }
    }
}
impl Job<'_> {
    /// One sheet. `f` gets a function that puts a picture at a place in CSS pixels, with the
    /// size of its dots.
    pub fn page(&self, f: impl FnOnce(&dyn Fn((f32, f32), f32, &tiny_skia::Pixmap))) -> Result<(), String> {
        let p = self.0;
        let gone = || Err("Yazıcı yanıt vermedi.".to_string());
        // SAFETY: a job was started for this printer.
        if unsafe { StartPage(p.dc) } <= 0 {
            return gone();
        }
        f(&|at, dot, pm| {
            let x = |v: f32| (v * p.dots.0 / 96.0).round() as i32 - p.edge.0;
            let y = |v: f32| (v * p.dots.1 / 96.0).round() as i32 - p.edge.1;
            let (w, h) = (pm.width() as i32, pm.height() as i32);
            let (x0, y0, x1, y1) = (x(at.0), y(at.1), x(at.0 + w as f32 * dot), y(at.1 + h as f32 * dot));
            let info = DibInfo { size: 40, w, h: -h, planes: 1, bits: 32, compression: 0, image: 0, per_meter: [0; 2], colors: [0; 2] };
            let bits: Vec<u8> = pm.data().chunks_exact(4).flat_map(|c| [c[2], c[1], c[0], 0]).collect();
            // SAFETY: the picture has as many bytes as `info` says: four for each dot.
            unsafe {
                SetStretchBltMode(p.dc, 4);
                StretchDIBits(p.dc, x0, y0, x1 - x0, y1 - y0, 0, 0, w, h, bits.as_ptr(), &info, 0, 0x00cc_0020);
            }
        });
        // SAFETY: as above.
        if unsafe { EndPage(p.dc) } <= 0 { gone() } else { Ok(()) }
    }
    pub fn end(mut self) -> Result<(), String> {
        self.1 = true;
        // SAFETY: as above.
        if unsafe { EndDoc(self.0.dc) } <= 0 { Err("Yazıcı işi bitirilemedi.".into()) } else { Ok(()) }
    }
}
impl Drop for Job<'_> {
    fn drop(&mut self) {
        if !self.1 {
            // SAFETY: as above.
            unsafe { AbortDoc(self.0.dc) };
        }
    }
}

/// Lets the user choose a printer, its paper and the pages. Blocks, so it needs a thread of its own.
pub fn ask_printer(owner: isize, landscape: Option<bool>) -> Option<Printer> {
    #[repr(C)]
    struct PrintDialog {
        size: u32,
        owner: isize,
        mode: Null,
        names: Null,
        dc: isize,
        flags: u32,
        from: u16,
        to: u16,
        min: u16,
        max: u16,
        copies: u16,
        instance: Null,
        data: isize,
        hooks: [Null; 2],
        templates: [Null; 4],
    }
    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn PrintDlgW(d: *mut PrintDialog) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(h: Null) -> *mut u8;
        fn GlobalUnlock(h: Null) -> i32;
        fn GlobalFree(h: Null) -> Null;
    }
    const RETURN_DC: u32 = 0x100;
    const DEFAULT: u32 = 0x400;
    const PAGES: u32 = 0x2;
    const NO_SELECTION: u32 = 0x4;
    const DRIVER_COPIES: u32 = 0x40000;
    const NO_FILE: u32 = 0x100000;
    let null = std::ptr::null_mut::<std::ffi::c_void>;
    let mut d = PrintDialog { size: size_of::<PrintDialog>() as u32, owner, mode: null(), names: null(), dc: 0, flags: DEFAULT, from: 1, to: 1, min: 1, max: 9999, copies: 1, instance: null(), data: 0, hooks: [null(); 2], templates: [null(); 4] };
    // SAFETY: the structure is laid out as documented. In the settings of the printer the known
    // fields are named at byte 72, and the direction of the paper stands at 76. Both blocks of
    // memory are released once, after the last use.
    unsafe {
        if landscape.is_some() && PrintDlgW(&mut d) != 0 && !d.mode.is_null() {
            let m = GlobalLock(d.mode);
            if !m.is_null() {
                let fields = m.add(72) as *mut u32;
                *fields |= 1;
                *(m.add(76) as *mut i16) = if landscape == Some(true) { 2 } else { 1 };
                GlobalUnlock(d.mode);
            }
        }
        d.flags = RETURN_DC | NO_SELECTION | DRIVER_COPIES | NO_FILE;
        let ok = PrintDlgW(&mut d) != 0 && d.dc != 0;
        for h in [d.mode, d.names] {
            if !h.is_null() {
                GlobalFree(h);
            }
        }
        let range = if d.flags & PAGES != 0 { (d.from as usize, d.to as usize) } else { (1, usize::MAX) };
        ok.then(|| Printer::new(d.dc, range, d.copies.clamp(1, 999) as u32))
    }
}

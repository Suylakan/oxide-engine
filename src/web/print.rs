//! `print()`: script waits while the user chooses a printer, as in other browsers.

use tiny_skia::Pixmap;

use super::embed::Kid;
use super::*;
use crate::page::print::{Output, Paper};
use crate::win::Printer;

/// Lets the user choose a printer; the page says if its paper lies on its side.
pub type Ask = Rc<dyn Fn(Option<bool>) -> Option<Printer>>;

#[derive(Default)]
pub struct Printing {
    pub ask: Option<Ask>,
    /// The next call of the native may print.
    allowed: bool,
    /// Script asked before everything was loaded.
    late: bool,
    /// The one time that a document may ask by itself.
    asked: bool,
    /// Where to, if the user said so already.
    to: Option<Output>,
    /// How many sheets it took, or what went wrong.
    done: Option<Result<usize, String>>,
}

impl Web {
    /// Whether a script may print now. Asked for too early, it happens after `load`.
    pub(super) fn may_print(&mut self) -> bool {
        let first = self.print.ask.is_some() && !self.print.asked && !self.print.allowed && !self.doc.printing;
        if self.ready < 2 {
            self.print.late |= first;
            return false;
        }
        if !first && (self.doc.printing || self.print.ask.is_none() || !self.pointer.active()) {
            return false;
        }
        (self.print.asked, self.print.allowed, self.pointer.gesture) = (true, true, None);
        true
    }
    /// What script asked for while the page was still loading.
    pub(super) fn late_print(&mut self) -> bool {
        std::mem::take(&mut self.print.late) && self.may_print()
    }
    pub(super) fn print_now(&mut self) {
        if !std::mem::take(&mut self.print.allowed) {
            return;
        }
        let out = self.print.to.take().or_else(|| {
            let (a4, wants) = (Paper::a4(), self.doc.paper(Paper::a4()));
            let side = ((wants.w, wants.h) != (a4.w, a4.h)).then_some(wants.w > wants.h);
            self.print.ask.clone()?(side).map(Output::Printer)
        });
        let set = |k: &str| crate::profile::setting(k).unwrap_or_default();
        self.print.done = out.map(|o| self.print_to(o, set("print-grounds") == "1", set("print-notes") != "0"));
    }
    /// Prints the document with those in its frames. `colors`: also what is behind the text.
    pub fn print_to(&mut self, out: Output, colors: bool, notes: bool) -> Result<usize, String> {
        let kids = &mut self.kids;
        self.doc.print(out, colors, notes, &mut |n, size, s| on_paper(kids, n, size, s, colors))
    }
}
fn on_paper(kids: &mut [Kid], n: NodeId, size: (f32, f32), s: f32, colors: bool) -> Option<Pixmap> {
    let w = &mut kids.iter_mut().find(|k| k.node == n)?.page.as_mut()?.web;
    let kids = &mut w.kids;
    w.doc.in_frame(size, s, colors, &mut |n, size, s| on_paper(kids, n, size, s, colors))
}

impl Page {
    /// Prints the page, as the user wants. Without a target it is asked for.
    pub fn print(&mut self, to: Option<Output>) {
        (self.web.print.allowed, self.web.print.to) = (true, to);
        let f = self.web.cb.print.clone();
        task(&mut self.vm, &f, &[]);
        (self.web.print.allowed, self.web.print.to) = (false, None);
    }
    /// What came of the last printing, also of a frame.
    pub fn take_printed(&mut self) -> Option<Result<usize, String>> {
        self.web.kids.iter_mut().find_map(|k| k.page.as_mut()?.take_printed()).or_else(|| self.web.print.done.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_printed_with_rules_for_paper() {
        let html = "<!DOCTYPE html><style>@page{size:A4;margin:10mm}body{margin:0}iframe{border:0;display:block}</style><iframe srcdoc='<style>body{margin:0}@media print{div{height:20px;background:lime;print-color-adjust:exact}}</style><div></div>' width=100 height=50></iframe>";
        let r = net::Response { url: "http://a.test/".into(), status: 200, body: html.into(), headers: vec![("content-type".into(), "text/html".into())], ..Default::default() };
        let mut p = Page::new(&r, (400.0, 300.0), 1.0, std::sync::Arc::new(|| {}), String::new(), 0);
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end && p.web.doc.canvases.is_empty() {
            p.tick(Duration::from_millis(20));
            p.doc().update_layout();
        }
        let look = |p: &Page| p.web.doc.canvases.values().map(|c| (c.width(), c.height(), c.pixels()[0].green())).collect::<Vec<_>>();
        assert_eq!(look(&p), [(100, 50, 0)]);
        let f = std::env::temp_dir().join(format!("oxide-frames-{}.pdf", std::process::id()));
        assert_eq!(p.web.print_to(Output::Pdf(f.clone()), false, false), Ok(1));
        let b = std::fs::read(&f).unwrap();
        let _ = std::fs::remove_file(&f);
        assert!(String::from_utf8_lossy(&b).contains("/Subtype/Image/Width 313/Height 156"), "{}", String::from_utf8_lossy(&b));
        // The screen keeps its own picture, on which nothing is green.
        assert_eq!(look(&p), [(100, 50, 0)]);
        let (n, w) = (p.web.kids[0].node, &mut p.web);
        let pm = on_paper(&mut w.kids, n, (100.0, 50.0), 2.0, false).unwrap();
        let dot = |y: u32| { let c = pm.pixel(5, y).unwrap(); (c.red(), c.green(), c.alpha()) };
        assert_eq!((pm.width(), dot(39), dot(41).2), (200, (0, 255, 255), 0));
    }
}

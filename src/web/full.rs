//! Elements that fill the screen. The page asks the window, which may refuse and may end it at
//! any time; script hears of both in `web.js`.

use super::*;

/// What the document and the window know of each other.
#[derive(Default)]
pub struct Full {
    /// What the window is still to be asked for.
    want: Option<bool>,
    /// The frame whose document asked.
    frame: Option<NodeId>,
    on: bool,
}

impl Web {
    /// Whether an element of this document may fill the screen at all.
    pub(super) fn may_fill(&self) -> bool {
        !self.embedded() || self.place.full
    }
    /// Asks the window for the whole screen. Says why not if that is not allowed.
    pub(super) fn ask_full(&mut self, n: NodeId) -> Option<&'static str> {
        let d = &self.doc.dom;
        if !d.is_connected(n) || d.tag(n) == "dialog" || d.on_top(n).is_some() && !d.full.contains(&n) {
            return Some("The element cannot be shown in full screen");
        }
        if !self.may_fill() {
            return Some("Disallowed by permissions policy");
        }
        if !self.pointer.active() {
            return Some("API can only be initiated by a user gesture.");
        }
        self.pointer.gesture = None;
        self.full.want = Some(true);
        None
    }
    pub(super) fn give_back(&mut self) {
        self.full.want = Some(false);
    }
    /// Passes on what the document in the frame `n` wants.
    pub(super) fn kid_wants(&mut self, n: NodeId, kid: &mut Web) {
        let Some(on) = kid.full.want.take() else { return };
        if on {
            // One action of the user is good for one of these, in whatever document.
            self.pointer.gesture = None;
        }
        (self.full.want, self.full.frame) = (Some(on), on.then_some(n));
    }
    /// Gives the screen back when what filled it is gone.
    pub(super) fn watch_full(&mut self) {
        if self.full.on && self.doc.dom.full.is_empty() {
            (self.full.on, self.full.want) = (false, Some(false));
        }
    }
}

impl Page {
    /// Whether the page wants the whole screen (`true`) or gives it back.
    pub fn take_full(&mut self) -> Option<bool> {
        self.web.full.want.take()
    }

    /// The window fills the screen now, or no longer does so.
    pub fn set_full(&mut self, on: bool) {
        let frame = self.web.full.frame.take().filter(|&n| on && self.web.doc.dom.is_connected(n));
        let v = [on.into(), node::wrap_opt(&mut self.vm, frame)];
        let f = self.web.cb.full.clone();
        task(&mut self.vm, &f, &v);
        self.web.full.on = !self.web.doc.dom.full.is_empty();
        self.web.repaint = true;
        for i in 0..self.web.kids.len() {
            // The document inside has the new size before it hears of it.
            let w = &mut *self.web;
            if !on || Some(w.kids[i].node) == frame {
                w.kids[i].place(&mut w.doc);
                if let Some(p) = &mut w.kids[i].page {
                    p.set_full(on);
                }
            }
        }
    }
}

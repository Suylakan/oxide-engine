//! The console below the page: what was written, a filter for it, and a line for scripts.

use super::*;

/// How much of the console is kept: lines, and bytes in all.
const LINES: usize = 1000;
const BYTES: usize = 1 << 20;
const ROW: f32 = 18.0;
/// One message takes no more rows than this.
const LONGEST: usize = 300;

/// Kind, text, and how often it came one after the other.
pub(super) type Entry = (String, String, u32);

#[derive(Default)]
pub(super) struct Log {
    list: Vec<Entry>,
    bytes: usize,
}
impl std::ops::Deref for Log {
    type Target = Vec<Entry>;
    fn deref(&self) -> &Vec<Entry> {
        &self.list
    }
}
impl Log {
    pub fn add(&mut self, kind: String, text: String) {
        if kind == "clear" {
            self.clear();
            return self.add("note".into(), "Konsol temizlendi".into());
        }
        if let Some(l) = self.list.last_mut().filter(|l| l.0 == kind && l.1 == text && !matches!(kind.as_str(), "input" | "result")) {
            l.2 = l.2.saturating_add(1);
            return;
        }
        self.bytes += text.len();
        self.list.push((kind, text, 1));
        // Several at once, so that not every line moves all others.
        if self.list.len() > LINES + LINES / 4 || self.bytes > BYTES {
            let (mut n, mut left) = (self.list.len().saturating_sub(LINES), self.bytes);
            left -= self.list[..n].iter().map(|l| l.1.len()).sum::<usize>();
            while left > BYTES / 4 * 3 && n + 1 < self.list.len() {
                left -= self.list[n].1.len();
                n += 1;
            }
            self.list.drain(..n);
            self.bytes = left;
        }
    }
    pub fn clear(&mut self) {
        (self.list, self.bytes) = (vec![], 0);
    }
    fn count(&self, s: Show) -> usize {
        self.list.iter().filter(|l| s.has(l)).map(|l| l.2 as usize).sum()
    }
}

/// Which messages are shown.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) enum Show {
    #[default]
    All,
    Errors,
    Warnings,
}
impl Show {
    fn has(self, l: &Entry) -> bool {
        match self {
            Show::All => true,
            Show::Errors => l.0 == "error",
            Show::Warnings => l.0 == "warn",
        }
    }
}

impl App {
    pub(super) fn console_rect(&self) -> Rect {
        let (w, h) = self.dims();
        Rect { x: 0.0, y: h - STATUS_H - CONSOLE_H, width: w, height: CONSOLE_H }
    }
    fn console_area(&self) -> Rect {
        let r = self.console_rect();
        Rect { x: 12.0, y: r.y + 32.0, width: r.width - 24.0, height: r.height - 66.0 }
    }
    /// All, errors, warnings.
    pub(super) fn console_kinds(&self) -> [Rect; 3] {
        let y = self.console_rect().y + 4.0;
        [(78.0, 62.0), (144.0, 84.0), (232.0, 90.0)].map(|(x, width)| Rect { x, y, width, height: 20.0 })
    }
    pub(super) fn console_filter(&self) -> Rect {
        let r = self.console_rect();
        // Small windows have no room for it.
        let width = Some(r.width - 334.0 - 104.0).filter(|w| *w >= 40.0).map_or(0.0, |w| w.min(320.0));
        Rect { x: 334.0, y: r.y + 4.0, width, height: 20.0 }
    }
    /// Empties it, and closes it.
    pub(super) fn console_buttons(&self) -> [Rect; 2] {
        let r = self.console_rect();
        [(96.0, 60.0), (32.0, 26.0)].map(|(x, width)| Rect { x: r.width - x, y: r.y + 3.0, width, height: 22.0 })
    }

    /// The rows above the end, from the last one on: message, text, and whether it is the first of its message.
    fn console_rows(&self, max: usize) -> Vec<(usize, String, bool)> {
        let Some(t) = self.tabs.get(self.active) else { return vec![] };
        let (want, width) = (self.filter.get().to_lowercase(), self.console_area().width - 14.0);
        let mut rows = vec![];
        for (n, l) in t.console.iter().enumerate().rev().filter(|(_, l)| self.show.has(l)) {
            if rows.len() >= max {
                break;
            }
            if !want.is_empty() && !l.1.to_lowercase().contains(&want) {
                continue;
            }
            let mut own = vec![];
            for mut s in l.1.lines() {
                while let Some(i) = self.fonts.cut(s, 12.0, false, true, width).filter(|_| own.len() < LONGEST) {
                    // At least one character, or a narrow window would never come to an end.
                    let i = if i == 0 { s.chars().next().map_or(1, char::len_utf8) } else { i };
                    own.push(s[..i].to_string());
                    s = &s[i..];
                }
                own.push(s.to_string());
                if own.len() >= LONGEST {
                    own.push("…".into());
                    break;
                }
            }
            if own.is_empty() {
                own.push(String::new());
            }
            let first = own.len() - 1;
            rows.extend(own.into_iter().rev().enumerate().map(|(i, s)| (n, s, i == first)));
        }
        rows
    }
    fn console_room(&self) -> usize {
        (self.console_area().height / ROW) as usize
    }
    /// The message under the pointer.
    fn console_under(&self) -> Option<usize> {
        let (r, n) = (self.console_area(), self.console_room());
        let rows = self.console_rows(self.console_up + n);
        let shown = rows.len().saturating_sub(self.console_up).min(n);
        let i = ((self.mouse.1 - r.y) / ROW).floor();
        (i >= 0.0 && (i as usize) < shown).then(|| rows[self.console_up + shown - 1 - i as usize].0)
    }

    /// Adds what a page or the browser says to the console of a tab.
    pub(super) fn say(&mut self, i: usize, list: Vec<(String, String)>) {
        let front = i == self.active && self.console_open;
        // Whoever reads further up stays there.
        let up = (front && self.console_up > 0).then(|| self.console_rows(usize::MAX).len());
        for (kind, text) in list {
            self.tabs[i].console.add(kind, text);
        }
        if let Some(n) = up {
            let now = self.console_rows(usize::MAX).len();
            self.console_up = (self.console_up + now.saturating_sub(n)).min(now.saturating_sub(self.console_room()));
        }
        self.redraw |= front;
    }
    pub(super) fn clear_console(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.console.clear();
        }
        (self.console_up, self.redraw) = (0, true);
    }
    pub(super) fn toggle_console(&mut self) {
        self.console_open = !self.console_open;
        self.focus = if self.console_open { Focus::Console } else { Focus::Page };
        self.console_up = 0;
        self.send_view();
        self.redraw = true;
    }

    pub(super) fn click_console(&mut self, button: i32) {
        let (x, y) = self.mouse;
        self.focus = Focus::Console;
        if button == 2 && self.console_area().contains(x, y) {
            let log = &self.tabs[self.active].console;
            let mut v = vec![];
            if let Some(n) = self.console_under() {
                v.push(("İletiyi kopyala".to_string(), Act::Copy(log[n].1.clone())));
            }
            if !log.is_empty() {
                v.push(("Tümünü kopyala".into(), Act::Copy(log.iter().map(|l| l.1.as_str()).collect::<Vec<_>>().join("\n"))));
                v.push(("Konsolu temizle".into(), Act::ClearConsole));
            }
            return self.popup(x, y, 180.0, v, None);
        }
        if button != 0 {
            return;
        }
        let [clear, close] = self.console_buttons();
        if close.contains(x, y) {
            self.toggle_console();
        } else if clear.contains(x, y) {
            self.clear_console();
        } else if self.console_filter().contains(x, y) {
            self.focus = Focus::Filter;
            self.filter.all();
        } else if let Some(i) = self.console_kinds().iter().position(|r| r.contains(x, y)) {
            self.show = [Show::All, Show::Errors, Show::Warnings][i];
            self.console_up = 0;
        }
    }
    pub(super) fn wheel_console(&mut self, dy: f32) -> bool {
        if !self.console_open || self.fullscreen || !self.console_rect().contains(self.mouse.0, self.mouse.1) {
            return false;
        }
        let (n, step) = (self.console_room(), 3);
        self.console_up = if dy > 0.0 { self.console_up.saturating_sub(step) } else { (self.console_up + step).min(self.console_rows(self.console_up + step + n).len().saturating_sub(n)) };
        self.redraw = true;
        true
    }

    pub(super) fn console_key(&mut self, k: &Key) {
        if self.focus == Focus::Filter {
            match k.key.as_str() {
                "Escape" if self.filter.text.is_empty() => self.focus = Focus::Console,
                "Escape" => self.filter.set(""),
                "Enter" => self.focus = Focus::Console,
                _ => drop(self.filter.key(k)),
            }
            self.console_up = 0;
            return;
        }
        match k.key.as_str() {
            "Escape" => self.focus = Focus::Page,
            "Enter" => {
                let s = self.console.get();
                self.console.set("");
                self.console_up = 0;
                if s.trim().is_empty() {
                    return;
                }
                if self.commands.last() != Some(&s) {
                    self.commands.push(s.clone());
                    let n = self.commands.len().saturating_sub(200);
                    self.commands.drain(..n);
                }
                self.command_at = self.commands.len();
                if matches!(s.trim().trim_end_matches(';'), "clear()" | "console.clear()") {
                    return self.clear_console();
                }
                self.say(self.active, vec![("input".into(), s.clone())]);
                self.send(Cmd::Eval(s));
            }
            "ArrowUp" | "ArrowDown" => {
                let n = self.commands.len();
                self.command_at = if k.key == "ArrowUp" { self.command_at.saturating_sub(1) } else { (self.command_at + 1).min(n) };
                let s = self.commands.get(self.command_at).cloned().unwrap_or_default();
                self.console.set(&s);
            }
            "PageUp" | "PageDown" => {
                let n = self.console_room();
                self.console_up = if k.key == "PageUp" { (self.console_up + n).min(self.console_rows(self.console_up + 2 * n).len().saturating_sub(n)) } else { self.console_up.saturating_sub(n) };
            }
            _ => drop(self.console.key(k)),
        }
    }

    pub(super) fn draw_console(&self, ui: &mut Ui) {
        let th = ui.th;
        let r = self.console_rect();
        let Some(t) = self.tabs.get(self.active) else { return };
        ui.rect(r, th.console);
        let head = Rect { height: 28.0, ..r };
        ui.rect(head, th.tool);
        ui.rect(Rect { height: 2.0, ..r }, th.accent);
        ui.label(Rect { x: 12.0, width: 60.0, ..head }, "Konsol", 12.0, true, false, th.accent);
        for (b, (s, name)) in self.console_kinds().into_iter().zip([(Show::All, "Tümü"), (Show::Errors, "Hata"), (Show::Warnings, "Uyarı")]) {
            if self.show == s || self.hot(b) {
                ui.round(b, 10.0, if self.show == s { th.mark(60) } else { th.hover });
            }
            let n = t.console.count(s);
            let c = match s {
                Show::Errors if n > 0 => th.error,
                Show::Warnings if n > 0 => th.warn,
                _ => th.text,
            };
            ui.label(Rect { x: b.x + 10.0, width: b.width - 12.0, ..b }, &if n > 9999 { format!("{name} 9999+") } else { format!("{name} {n}") }, 11.5, false, false, c);
        }
        let (f, on) = (self.console_filter(), self.focus == Focus::Filter);
        if f.width > 0.0 {
            ui.round(f, 6.0, th.field);
            ui.outline(f, 6.0, if on { th.accent } else { th.edge });
            ui.line(Rect { x: f.x + 8.0, width: f.width - 16.0, ..f }, &self.filter, 11.5, false, on, "Süz");
        }
        let [clear, close] = self.console_buttons();
        for b in [clear, close] {
            if self.hot(b) {
                ui.round(b, 6.0, th.hover);
            }
        }
        ui.label(Rect { x: clear.x + 8.0, width: clear.width - 8.0, ..clear }, "Temizle", 11.5, false, false, th.text);
        ui.icon(close, cross, th.muted);

        let (area, room) = (self.console_area(), self.console_room());
        let rows = self.console_rows(self.console_up + room);
        let shown: Vec<_> = rows.iter().skip(self.console_up).take(room).collect();
        for (i, (n, text, first)) in shown.iter().rev().enumerate() {
            let (kind, _, times) = &t.console[*n];
            let (col, mark) = match kind.as_str() {
                "error" => (th.error, ""),
                "warn" => (th.warn, ""),
                "input" => (th.muted, "›"),
                "result" => (th.info, "‹"),
                "note" => (th.faint, ""),
                _ => (th.text, ""),
            };
            let row = Rect { y: area.y + i as f32 * ROW, height: ROW, ..area };
            if *first {
                ui.label(row, mark, 12.0, false, true, col);
            }
            let mut place = Rect { x: row.x + 14.0, width: row.width - 14.0, ..row };
            if *first && *times > 1 {
                let s = if *times > 999 { "999+".to_string() } else { times.to_string() };
                let w = self.fonts.measure_text(&s, 11.0, true, false) + 12.0;
                ui.round(Rect { x: place.x, y: row.y + 2.0, width: w, height: 14.0 }, 7.0, th.mark(80));
                ui.label(Rect { x: place.x + 6.0, width: w, ..row }, &s, 11.0, true, false, th.text);
                place = Rect { x: place.x + w + 6.0, width: place.width - w - 6.0, ..place };
            }
            ui.label(place, text, 12.0, false, true, col);
        }
        if self.console_up > 0 {
            ui.rect(Rect { x: 0.0, y: area.y + room as f32 * ROW, width: r.width, height: 1.0 }, th.accent);
        }
        let input = Rect { y: r.y + r.height - 30.0, height: 30.0, ..r };
        let on = self.focus == Focus::Console;
        ui.rect(input, th.field);
        ui.rect(Rect { height: 1.0, ..input }, if on { th.accent } else { th.edge });
        ui.label(Rect { x: 10.0, width: 14.0, ..input }, ">", 13.0, true, true, th.accent);
        ui.line(Rect { x: 26.0, width: r.width - 40.0, ..input }, &self.console, 12.5, true, on, "JavaScript yazıp Enter'a bas");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_does_not_grow_without_end() {
        let mut l = Log::default();
        for i in 0..5000 {
            l.add("log".into(), i.to_string());
        }
        assert!(l.len() >= LINES && l.len() <= LINES + LINES / 4 && l.last().unwrap().1 == "4999");
        for i in 0..2000 {
            l.add("error".into(), format!("{i}{}", "x".repeat(9000)));
        }
        assert!(l.bytes <= BYTES && l.bytes == l.iter().map(|l| l.1.len()).sum::<usize>() && l.len() > 50, "{} {}", l.bytes, l.len());
        // The same again only counts, but every command and its result stand there.
        let n = l.len();
        for k in ["warn", "warn", "warn", "input", "input", "result", "result"] {
            l.add(k.into(), "a".into());
        }
        assert_eq!((l.len() - n, l[n].2, l.count(Show::Warnings)), (5, 3, 3));
        l.add("clear".into(), String::new());
        assert_eq!((l.len(), l.bytes), (1, l[0].1.len()));
    }
}

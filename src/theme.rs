//! Light or dark: the colours of the window, and what pages are told about them.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::css::Color;

const fn rgb(v: u32) -> Color {
    Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub struct Theme {
    pub accent: Color,
    /// Behind the tabs and the status line; behind the toolbar and the tab in front.
    pub bar: Color,
    pub tool: Color,
    /// The other tabs, and the one under the pointer.
    pub tab: Color,
    pub hot: Color,
    pub edge: Color,
    pub text: Color,
    pub muted: Color,
    /// Hints in empty fields and buttons that do nothing now.
    pub faint: Color,
    /// Laid over what is under the pointer.
    pub hover: Color,
    pub field: Color,
    /// Menus, dialogs and lists on top of the page.
    pub panel: Color,
    pub console: Color,
    pub error: Color,
    pub warn: Color,
    pub info: Color,
    /// Where a page has not drawn anything yet.
    pub blank: Color,
}

impl Theme {
    /// The accent, partly transparent: 255 is opaque.
    pub fn mark(&self, a: u8) -> Color {
        Color { a, ..self.accent }
    }
}

const ACCENT: Color = rgb(0xf97316);

const DARK: Theme = Theme {
    accent: ACCENT,
    bar: rgb(0x181a1f),
    tool: rgb(0x23262e),
    tab: rgb(0x1f2229),
    hot: rgb(0x2a2e38),
    edge: rgb(0x323744),
    text: rgb(0xebeef5),
    muted: rgb(0x9ca3af),
    faint: rgb(0x6b7280),
    hover: Color::rgba(255, 255, 255, 26),
    field: rgb(0x14161a),
    panel: rgb(0x1e2129),
    console: rgb(0x111319),
    error: rgb(0xf87171),
    warn: rgb(0xfacc15),
    info: rgb(0x38bdf8),
    blank: rgb(0x14161c),
};
const LIGHT: Theme = Theme {
    accent: rgb(0xea580c),
    bar: rgb(0xdfe3ea),
    tool: rgb(0xf7f8fa),
    tab: rgb(0xd3d8e1),
    hot: rgb(0xe9ecf1),
    edge: rgb(0xc3c9d4),
    text: rgb(0x1b1f27),
    muted: rgb(0x5b6472),
    faint: rgb(0x8b93a1),
    hover: Color::rgba(0, 0, 0, 20),
    field: rgb(0xffffff),
    panel: rgb(0xffffff),
    console: rgb(0xfbfcfd),
    error: rgb(0xc62828),
    warn: rgb(0x946200),
    info: rgb(0x0369a1),
    blank: rgb(0xffffff),
};
/// Private windows look the same in either case, and like no other window.
const PRIVATE: Theme = Theme {
    accent: rgb(0xc084fc),
    bar: rgb(0x1f1433),
    tool: rgb(0x2e1f4a),
    tab: rgb(0x271a40),
    hot: rgb(0x3a285c),
    edge: rgb(0x4b3872),
    text: rgb(0xf3edfc),
    muted: rgb(0xb8a8d6),
    faint: rgb(0x8776a8),
    hover: Color::rgba(255, 255, 255, 28),
    field: rgb(0x190f2a),
    panel: rgb(0x281b42),
    console: rgb(0x150d24),
    error: rgb(0xfb8a8a),
    warn: rgb(0xfacc15),
    info: rgb(0x7dd3fc),
    blank: rgb(0x190f2a),
};

/// Light until someone chooses, so that runs without a window always look the same.
static IS_DARK: AtomicBool = AtomicBool::new(false);

/// What pages are told by `prefers-color-scheme`.
pub fn dark() -> bool {
    IS_DARK.load(Relaxed)
}
pub fn of_window(private: bool) -> &'static Theme {
    if private { &PRIVATE } else if dark() { &DARK } else { &LIGHT }
}
/// Applies the setting, which may leave it to Windows. True when something else holds now.
pub fn choose() -> bool {
    let now = match crate::profile::setting("theme").as_deref() {
        Some("light") => false,
        Some("dark") => true,
        _ => crate::win::dark(),
    };
    IS_DARK.swap(now, Relaxed) != now
}

/// Colours of the browser's own pages, as custom properties for their style sheets.
pub const PAGE_COLORS: &str = ":root{color-scheme:light dark;--bg:#f3f4f7;--card:#fff;--line:#d5d9e2;--field:#fff;--text:#1b1f27;--soft:#5b6472;--link:#c2410c;--accent:#ea580c;--bad:#b91c1c;--row:#eceef3}\
@media (prefers-color-scheme:dark){:root{--bg:#14161c;--card:#1b1f29;--line:#2d3342;--field:#14161c;--text:#e6e8ee;--soft:#9ca3af;--link:#fb923c;--accent:#f97316;--bad:#fca5a5;--row:#222735}}";

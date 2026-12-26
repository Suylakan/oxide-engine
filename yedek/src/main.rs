#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod css;
mod dom;
mod fonts;
mod html;
mod js;
mod layout;
mod net;
mod paint;
mod style;

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::rc::Rc;

use softbuffer::{Context, Surface};
use tiny_skia::Pixmap;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

use css::Color;
use fonts::FontSet;
use js::JsEngine;
use layout::{ControlKind, DecodedImage, LayoutTree, Rect, build_layout};
use net::{
    LoadedPage, Subresources, fetch_images_only, fetch_page, fetch_subresources,
    normalize_input, resolve_url, submit_form,
};
use paint::{
    blit_to_softbuffer, draw_icon_back, draw_icon_close, draw_icon_forward, draw_icon_home,
    draw_icon_maximize, draw_icon_minimize, draw_icon_plus, draw_icon_reload, draw_text, fill_rect,
    fill_rounded_rect, paint_layout, stroke_rounded_rect,
};
use style::{build_style_tree, build_style_tree_for_width};

const TAB_BAR_H: f32 = 38.0;
const TOOLBAR_H: f32 = 44.0;
const CHROME_H: f32 = TAB_BAR_H + TOOLBAR_H;
const STATUS_H: f32 = 24.0;
const CONSOLE_H: f32 = 190.0;

enum AppEvent {
    PageLoaded {
        tab_id: u64,
        page: LoadedPage,
    },
    ResourcesLoaded {
        tab_id: u64,
        url: String,
        resources: Subresources,
    },
    DynamicImagesLoaded {
        tab_id: u64,
        url: String,
        images: HashMap<String, DecodedImage>,
    },
}

struct Tab {
    id: u64,
    title: String,
    url: String,
    history: Vec<String>,
    history_idx: usize,
    loading: bool,
    scroll_y: f32,
    page: Option<LoadedPage>,
    js: Option<JsEngine>,
    layout: Option<LayoutTree>,
    layout_width: f32,
    input_values: HashMap<usize, String>,
    focused_control: Option<usize>,
}

impl Tab {
    fn new(id: u64, url: String) -> Self {
        Self {
            id,
            title: "Yükleniyor...".to_string(),
            url: url.clone(),
            history: vec![url],
            history_idx: 0,
            loading: true,
            scroll_y: 0.0,
            page: None,
            js: None,
            layout: None,
            layout_width: 0.0,
            input_values: HashMap::new(),
            focused_control: None,
        }
    }

    fn ensure_layout(&mut self, viewport_w_logical: f32, fonts: &FontSet) {
        if self.layout.is_some() && (self.layout_width - viewport_w_logical).abs() < 1.0 {
            return;
        }
        if let Some(page) = &self.page {
            let styled = build_style_tree_for_width(&page.dom, &page.stylesheets, viewport_w_logical);
            self.layout = Some(build_layout(&styled, viewport_w_logical, fonts, &page.images));
            self.layout_width = viewport_w_logical;
        }
    }

    fn content_height(&self) -> f32 {
        self.layout.as_ref().map(|t| t.content_height()).unwrap_or(0.0)
    }
}

struct App {
    proxy: EventLoopProxy<AppEvent>,
    fonts: FontSet,
    window: Option<Rc<Window>>,
    surface: Option<Surface<Rc<Window>, Rc<Window>>>,
    pixmap: Option<Pixmap>,
    tabs: Vec<Tab>,
    active_idx: usize,
    next_tab_id: u64,
    address_text: String,
    address_focused: bool,
    address_selected_all: bool,
    /// Mouse position in logical CSS pixels.
    mouse_x: f32,
    mouse_y: f32,
    hovered_link: Option<String>,
    hovered_input: bool,
    modifiers: ModifiersState,
    console_open: bool,
    console_input: String,
    console_focused: bool,
}

impl App {
    fn new(proxy: EventLoopProxy<AppEvent>) -> Self {
        Self {
            proxy,
            fonts: FontSet::load_system(),
            window: None,
            surface: None,
            pixmap: None,
            tabs: Vec::new(),
            active_idx: 0,
            next_tab_id: 1,
            address_text: "oxide://home".to_string(),
            address_focused: false,
            address_selected_all: false,
            mouse_x: 0.0,
            mouse_y: 0.0,
            hovered_link: None,
            hovered_input: false,
            modifiers: ModifiersState::empty(),
            console_open: false,
            console_input: String::new(),
            console_focused: false,
        }
    }

    fn console_height(&self) -> f32 {
        if self.console_open { CONSOLE_H } else { 0.0 }
    }

    fn scale(&self) -> f32 {
        self.window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0)
            .max(1.0)
    }

    fn physical_dims(&self) -> (u32, u32) {
        self.window
            .as_ref()
            .map(|w| {
                let s = w.inner_size();
                (s.width, s.height)
            })
            .unwrap_or((1240, 820))
    }

    fn logical_dims(&self) -> (f32, f32) {
        let (pw, ph) = self.physical_dims();
        let s = self.scale();
        ((pw.max(1)) as f32 / s, (ph.max(1)) as f32 / s)
    }

    fn open_tab(&mut self, raw_url: &str, activate: bool) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let url = normalize_input(raw_url);
        let tab = Tab::new(id, url.clone());
        self.tabs.push(tab);
        if activate {
            self.active_idx = self.tabs.len() - 1;
            self.address_text = url.clone();
            self.address_focused = false;
        }
        self.spawn_load(id, url);
    }

    fn navigate_active(&mut self, raw_url: &str, push_history: bool) {
        let url = normalize_input(raw_url);
        let Some(tab) = self.tabs.get_mut(self.active_idx) else {
            return;
        };
        if push_history {
            tab.history.truncate(tab.history_idx + 1);
            if tab.history.last().map(|s| s.as_str()) != Some(url.as_str()) {
                tab.history.push(url.clone());
                tab.history_idx = tab.history.len() - 1;
            }
        }
        tab.url = url.clone();
        tab.title = "Yükleniyor...".to_string();
        tab.loading = true;
        tab.scroll_y = 0.0;
        tab.focused_control = None;
        tab.input_values.clear();
        let tab_id = tab.id;
        self.address_text = url.clone();
        self.address_focused = false;
        self.spawn_load(tab_id, url);
    }

    fn submit_active_form(&mut self, form_id: Option<usize>, submit_pair: Option<(String, String)>) {
        let Some(tab) = self.tabs.get_mut(self.active_idx) else {
            return;
        };
        let Some(tree) = &tab.layout else {
            return;
        };
        let (action, method) = form_id
            .and_then(|fid| tree.forms.iter().find(|f| f.id == fid))
            .map(|f| (f.action.clone(), f.method.clone()))
            .unwrap_or_else(|| (String::new(), "get".to_string()));

        let mut fields: Vec<(String, String)> = Vec::new();
        for ctrl in &tree.controls {
            if ctrl.form_id != form_id {
                continue;
            }
            match &ctrl.kind {
                ControlKind::TextInput {
                    name,
                    default_value,
                    ..
                } => {
                    let val = tab
                        .input_values
                        .get(&ctrl.id)
                        .cloned()
                        .unwrap_or_else(|| default_value.clone());
                    fields.push((name.clone(), val));
                }
                ControlKind::HiddenInput { name, value } => {
                    fields.push((name.clone(), value.clone()));
                }
                ControlKind::SubmitButton { .. } => {}
            }
        }
        if let Some((k, v)) = submit_pair {
            if !k.is_empty() {
                fields.push((k, v));
            }
        }

        let base_url = tab.url.clone();
        let tab_id = tab.id;
        tab.title = "Yükleniyor...".to_string();
        tab.loading = true;
        tab.scroll_y = 0.0;
        tab.focused_control = None;
        tab.input_values.clear();

        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let page = submit_form(&base_url, &action, &method, &fields);
            let _ = proxy.send_event(AppEvent::PageLoaded { tab_id, page });
        });
        self.request_redraw();
    }

    fn go_back(&mut self) {
        let target = if let Some(tab) = self.tabs.get_mut(self.active_idx) {
            if tab.history_idx > 0 {
                tab.history_idx -= 1;
                Some(tab.history[tab.history_idx].clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(url) = target {
            self.navigate_active(&url, false);
        }
    }

    fn go_forward(&mut self) {
        let target = if let Some(tab) = self.tabs.get_mut(self.active_idx) {
            if tab.history_idx + 1 < tab.history.len() {
                tab.history_idx += 1;
                Some(tab.history[tab.history_idx].clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(url) = target {
            self.navigate_active(&url, false);
        }
    }

    fn reload_active(&mut self) {
        if let Some(tab) = self.tabs.get(self.active_idx) {
            let url = tab.url.clone();
            self.navigate_active(&url, false);
        }
    }

    fn close_tab(&mut self, idx: usize, event_loop: &ActiveEventLoop) {
        if idx >= self.tabs.len() {
            return;
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            event_loop.exit();
            return;
        }
        if self.active_idx >= self.tabs.len() {
            self.active_idx = self.tabs.len() - 1;
        }
        if let Some(tab) = self.tabs.get(self.active_idx) {
            self.address_text = tab.url.clone();
        }
        self.request_redraw();
    }

    fn spawn_load(&self, tab_id: u64, url: String) {
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let page = fetch_page(&url);
            let _ = proxy.send_event(AppEvent::PageLoaded { tab_id, page });
        });
    }

    fn request_redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn tab_rects(&self, win_w: f32) -> (Vec<(Rect, Rect)>, Rect, Rect, Rect, Rect) {
        let btn_w = 44.0;
        let close_win = Rect {
            x: win_w - btn_w,
            y: 0.0,
            width: btn_w,
            height: TAB_BAR_H,
        };
        let max_win = Rect {
            x: win_w - btn_w * 2.0,
            y: 0.0,
            width: btn_w,
            height: TAB_BAR_H,
        };
        let min_win = Rect {
            x: win_w - btn_w * 3.0,
            y: 0.0,
            width: btn_w,
            height: TAB_BAR_H,
        };

        let strip_max_x = min_win.x - 44.0;
        let count = self.tabs.len().max(1) as f32;
        let tab_w = ((strip_max_x - 12.0) / count).clamp(96.0, 215.0);

        let mut rects = Vec::with_capacity(self.tabs.len());
        let mut x = 8.0;
        for _ in 0..self.tabs.len() {
            let r = Rect {
                x,
                y: 5.0,
                width: tab_w - 4.0,
                height: TAB_BAR_H - 5.0,
            };
            let close_r = Rect {
                x: r.x + r.width - 24.0,
                y: r.y + 7.0,
                width: 18.0,
                height: 18.0,
            };
            rects.push((r, close_r));
            x += tab_w;
        }
        let add_btn = Rect {
            x: x + 2.0,
            y: 7.0,
            width: 28.0,
            height: 26.0,
        };
        (rects, add_btn, min_win, max_win, close_win)
    }

    fn toolbar_rects(&self, win_w: f32) -> (Rect, Rect, Rect, Rect, Rect, Rect) {
        let y = TAB_BAR_H + 7.0;
        let h = 30.0;
        let back = Rect { x: 10.0, y, width: 32.0, height: h };
        let fwd = Rect { x: 44.0, y, width: 32.0, height: h };
        let reload = Rect { x: 78.0, y, width: 32.0, height: h };
        let home = Rect { x: 112.0, y, width: 32.0, height: h };
        let console_btn = Rect {
            x: (win_w - 44.0).max(200.0),
            y,
            width: 34.0,
            height: h,
        };
        let addr = Rect {
            x: 152.0,
            y,
            width: (console_btn.x - 160.0).max(80.0),
            height: h,
        };
        (back, fwd, reload, home, addr, console_btn)
    }

    fn update_hover(&mut self) {
        let (win_w, win_h) = self.logical_dims();
        let vp_h = (win_h - CHROME_H - STATUS_H - self.console_height()).max(1.0);
        let mut link = None;
        let mut over_input = false;
        let mut over_button = false;

        if self.mouse_y >= CHROME_H && self.mouse_y < CHROME_H + vp_h {
            if let Some(tab) = self.tabs.get(self.active_idx) {
                let doc_y = self.mouse_y - CHROME_H + tab.scroll_y;
                if let Some(tree) = &tab.layout {
                    if let Some(ctrl) = tree.hit_test_control(self.mouse_x, doc_y) {
                        match ctrl.kind {
                            ControlKind::TextInput { .. } => over_input = true,
                            ControlKind::SubmitButton { .. } => over_button = true,
                            ControlKind::HiddenInput { .. } => {}
                        }
                    } else if let Some(href) = tree.hit_test_link(self.mouse_x, doc_y) {
                        link = Some(resolve_url(&tab.url, href));
                    } else if let (Some(js), Some(page)) = (&tab.js, &tab.page) {
                        let chain = tree.hit_test_node_chain(self.mouse_x, doc_y);
                        if chain.iter().any(|&uid| js.has_click_listener(uid, &page.dom)) {
                            over_button = true;
                        }
                    }
                }
            }
        }

        if link != self.hovered_link || over_input != self.hovered_input {
            self.hovered_link = link;
            self.hovered_input = over_input;
            self.request_redraw();
        }
        if let Some(win) = &self.window {
            let (_, _, _, _, addr, _) = self.toolbar_rects(win_w);
            let icon = if self.hovered_link.is_some() || over_button {
                CursorIcon::Pointer
            } else if over_input || addr.contains(self.mouse_x, self.mouse_y) {
                CursorIcon::Text
            } else {
                CursorIcon::Default
            };
            win.set_cursor(icon);
        }
    }

    fn handle_click(&mut self, button: MouseButton, event_loop: &ActiveEventLoop) {
        let (win_w, win_h) = self.logical_dims();
        let mx = self.mouse_x;
        let my = self.mouse_y;

        if my < TAB_BAR_H {
            self.address_focused = false;
            if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                tab.focused_control = None;
            }
            let (tabs_r, add_btn, min_win, max_win, close_win) = self.tab_rects(win_w);
            if button == MouseButton::Left {
                if close_win.contains(mx, my) {
                    event_loop.exit();
                    return;
                }
                if max_win.contains(mx, my) {
                    if let Some(win) = &self.window {
                        win.set_maximized(!win.is_maximized());
                    }
                    return;
                }
                if min_win.contains(mx, my) {
                    if let Some(win) = &self.window {
                        win.set_minimized(true);
                    }
                    return;
                }
                if add_btn.contains(mx, my) {
                    self.open_tab("oxide://home", true);
                    self.request_redraw();
                    return;
                }
            }

            for (i, (tab_r, close_r)) in tabs_r.iter().enumerate() {
                if button == MouseButton::Left && close_r.contains(mx, my) {
                    self.close_tab(i, event_loop);
                    return;
                }
                if tab_r.contains(mx, my) {
                    if button == MouseButton::Middle {
                        self.close_tab(i, event_loop);
                        return;
                    }
                    if button == MouseButton::Left {
                        self.active_idx = i;
                        if let Some(t) = self.tabs.get(i) {
                            self.address_text = t.url.clone();
                        }
                        self.request_redraw();
                        return;
                    }
                }
            }

            if button == MouseButton::Left {
                if let Some(win) = &self.window {
                    let _ = win.drag_window();
                }
            }
            return;
        }

        if my < CHROME_H {
            self.console_focused = false;
            if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                tab.focused_control = None;
            }
            let (back, fwd, reload, home, addr, console_btn) = self.toolbar_rects(win_w);
            if button == MouseButton::Left {
                if back.contains(mx, my) {
                    self.address_focused = false;
                    self.go_back();
                } else if fwd.contains(mx, my) {
                    self.address_focused = false;
                    self.go_forward();
                } else if reload.contains(mx, my) {
                    self.address_focused = false;
                    self.reload_active();
                } else if home.contains(mx, my) {
                    self.address_focused = false;
                    self.navigate_active("oxide://home", true);
                } else if console_btn.contains(mx, my) {
                    self.address_focused = false;
                    self.console_open = !self.console_open;
                    self.console_focused = self.console_open;
                } else if addr.contains(mx, my) {
                    self.address_focused = true;
                    self.address_selected_all = true;
                } else {
                    self.address_focused = false;
                }
                self.request_redraw();
            }
            return;
        }

        // DevTools Console click
        let console_h = self.console_height();
        let console_top = win_h - STATUS_H - console_h;
        if self.console_open && my >= console_top && my < win_h - STATUS_H {
            self.address_focused = false;
            if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                tab.focused_control = None;
            }
            let close_c = Rect {
                x: win_w - 30.0,
                y: console_top + 4.0,
                width: 24.0,
                height: 22.0,
            };
            let clear_c = Rect {
                x: win_w - 94.0,
                y: console_top + 4.0,
                width: 58.0,
                height: 22.0,
            };
            if button == MouseButton::Left && close_c.contains(mx, my) {
                self.console_open = false;
                self.console_focused = false;
            } else if button == MouseButton::Left && clear_c.contains(mx, my) {
                if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                    if let Some(js) = &mut tab.js {
                        js.console_logs.clear();
                    }
                }
            } else if button == MouseButton::Left {
                self.console_focused = true;
            }
            self.request_redraw();
            return;
        }

        // Page content click
        self.address_focused = false;
        self.console_focused = false;
        let vp_h = (win_h - CHROME_H - STATUS_H - console_h).max(1.0);
        if my < CHROME_H + vp_h {
            // Check interactive form controls & JS click listeners first
            let mut submit_action: Option<(Option<usize>, Option<(String, String)>)> = None;
            if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                let doc_y = my - CHROME_H + tab.scroll_y;
                if let Some(tree) = &tab.layout {
                    if let Some(ctrl) = tree.hit_test_control(mx, doc_y).cloned() {
                        match ctrl.kind {
                            ControlKind::TextInput { default_value, .. } => {
                                tab.input_values.entry(ctrl.id).or_insert(default_value);
                                tab.focused_control = Some(ctrl.id);
                                self.request_redraw();
                                return;
                            }
                            ControlKind::SubmitButton {
                                name,
                                value,
                                is_submit,
                                ..
                            } => {
                                tab.focused_control = None;
                                // Dispatch JS click listener on button first
                                let mut js_handled = false;
                                if let (Some(js), Some(page)) = (&mut tab.js, &mut tab.page) {
                                    if js.has_click_listener(ctrl.node_uid, &page.dom) {
                                        js_handled = true;
                                        if js.dispatch_click(ctrl.node_uid, &mut page.dom) {
                                            tab.layout = None;
                                        }
                                    }
                                }
                                if js_handled || !is_submit {
                                    self.request_redraw();
                                    return;
                                }
                                submit_action = Some((ctrl.form_id, Some((name, value))));
                            }
                            ControlKind::HiddenInput { .. } => {}
                        }
                    } else {
                        tab.focused_control = None;
                        // Dispatch JS click event bubbling up the hit node chain
                        let chain = tree.hit_test_node_chain(mx, doc_y);
                        if let (Some(js), Some(page)) = (&mut tab.js, &mut tab.page) {
                            let mut any_dirty = false;
                            for uid in chain {
                                if js.has_click_listener(uid, &page.dom) {
                                    if js.dispatch_click(uid, &mut page.dom) {
                                        any_dirty = true;
                                    }
                                }
                            }
                            if any_dirty {
                                tab.layout = None;
                                self.request_redraw();
                                return;
                            }
                        }
                    }
                }
            }
            if let Some((fid, pair)) = submit_action {
                self.submit_active_form(fid, pair);
                return;
            }

            // Otherwise check links
            if let Some(href) = self.hovered_link.clone() {
                if button == MouseButton::Middle || self.modifiers.control_key() {
                    self.open_tab(&href, true);
                } else if button == MouseButton::Left {
                    self.navigate_active(&href, true);
                }
            }
        }
        self.request_redraw();
    }

    fn render(&mut self) {
        if let Some(win) = &self.window {
            if win.is_minimized() == Some(true) {
                return;
            }
        }
        let (pw, ph) = self.physical_dims();
        if pw == 0 || ph == 0 {
            return;
        }
        let s = self.scale();
        let win_w = pw as f32 / s;
        let win_h = ph as f32 / s;

        let needs_alloc = self
            .pixmap
            .as_ref()
            .is_none_or(|p| p.width() != pw || p.height() != ph);
        if needs_alloc {
            self.pixmap = Pixmap::new(pw, ph);
        }

        let console_h = self.console_height();
        let vp_h = (win_h - CHROME_H - STATUS_H - console_h).max(1.0);

        if let Some(tab) = self.tabs.get_mut(self.active_idx) {
            tab.ensure_layout(win_w, &self.fonts);
            let max_scroll = (tab.content_height() - vp_h).max(0.0);
            tab.scroll_y = tab.scroll_y.clamp(0.0, max_scroll);
        }

        let (tabs_r, add_btn, min_win, max_win, close_win) = self.tab_rects(win_w);
        let (back, fwd, reload, home, addr, console_btn) = self.toolbar_rects(win_w);

        let Some(pixmap) = self.pixmap.as_mut() else {
            return;
        };

        // 1. Paint active page content
        if let Some(tab) = self.tabs.get(self.active_idx) {
            if let (Some(tree), Some(page)) = (&tab.layout, &tab.page) {
                let empty_canvases = HashMap::new();
                let canvases = tab
                    .js
                    .as_ref()
                    .map(|j| &j.canvases)
                    .unwrap_or(&empty_canvases);
                paint_layout(
                    pixmap,
                    tree,
                    &self.fonts,
                    &page.images,
                    canvases,
                    &tab.input_values,
                    tab.focused_control,
                    CHROME_H,
                    vp_h,
                    tab.scroll_y,
                    s,
                );
                // Overlay scrollbar only when scrollable
                let content_h = tree.content_height();
                if content_h > vp_h {
                    let track_w = 10.0 * s;
                    let track_x = pw as f32 - track_w;
                    fill_rect(
                        pixmap,
                        track_x,
                        CHROME_H * s,
                        track_w,
                        vp_h * s,
                        Color::rgba(20, 22, 28, 100),
                    );
                    let thumb_h = ((vp_h / content_h) * vp_h).clamp(28.0, vp_h);
                    let ratio = tab.scroll_y / (content_h - vp_h).max(1.0);
                    let thumb_y = CHROME_H + ratio * (vp_h - thumb_h);
                    fill_rounded_rect(
                        pixmap,
                        track_x + 2.0 * s,
                        thumb_y * s,
                        6.0 * s,
                        thumb_h * s,
                        3.0 * s,
                        Color::rgba(148, 163, 184, 180),
                    );
                }
            } else {
                fill_rect(
                    pixmap,
                    0.0,
                    CHROME_H * s,
                    pw as f32,
                    vp_h * s,
                    Color::rgb(20, 22, 28),
                );
                draw_text(
                    pixmap,
                    &self.fonts,
                    "Yükleniyor...",
                    36.0 * s,
                    (CHROME_H + 32.0) * s,
                    16.0 * s,
                    false,
                    false,
                    Color::rgb(156, 163, 175),
                    (CHROME_H * s) as i32,
                    ((CHROME_H + vp_h) * s) as i32,
                    pw as i32,
                );
            }
        }

        // 2. Paint Frameless Tab Bar
        let tab_h_px = TAB_BAR_H * s;
        let chrome_h_px = CHROME_H * s;
        fill_rect(pixmap, 0.0, 0.0, pw as f32, tab_h_px, Color::rgb(24, 26, 31));

        for (i, (tab_r, close_r)) in tabs_r.iter().enumerate() {
            let active = i == self.active_idx;
            let bg = if active {
                Color::rgb(35, 38, 46)
            } else if tab_r.contains(self.mouse_x, self.mouse_y) {
                Color::rgb(42, 46, 56)
            } else {
                Color::rgb(31, 34, 41)
            };
            fill_rounded_rect(
                pixmap,
                tab_r.x * s,
                tab_r.y * s,
                tab_r.width * s,
                (tab_r.height + 5.0) * s,
                7.0 * s,
                bg,
            );
            if active {
                fill_rect(
                    pixmap,
                    (tab_r.x + 8.0) * s,
                    tab_r.y * s,
                    (tab_r.width - 16.0) * s,
                    (2.0 * s).max(2.0),
                    Color::rgb(249, 115, 22),
                );
            }
            let title = self.tabs.get(i).map(|t| t.title.as_str()).unwrap_or("Sekme");
            draw_text(
                pixmap,
                &self.fonts,
                title,
                (tab_r.x + 10.0) * s,
                (tab_r.y + 9.0) * s,
                12.5 * s,
                active,
                false,
                if active {
                    Color::rgb(235, 238, 245)
                } else {
                    Color::rgb(156, 163, 175)
                },
                0,
                tab_h_px as i32,
                ((close_r.x - 4.0) * s) as i32,
            );
            if close_r.contains(self.mouse_x, self.mouse_y) {
                fill_rounded_rect(
                    pixmap,
                    close_r.x * s,
                    close_r.y * s,
                    close_r.width * s,
                    close_r.height * s,
                    9.0 * s,
                    Color::rgba(255, 255, 255, 35),
                );
            }
            draw_icon_close(
                pixmap,
                (close_r.x + close_r.width * 0.5) * s,
                (close_r.y + close_r.height * 0.5) * s,
                3.6,
                s,
                Color::rgb(185, 192, 204),
            );
        }

        // '+' new tab button
        if add_btn.contains(self.mouse_x, self.mouse_y) {
            fill_rounded_rect(
                pixmap,
                add_btn.x * s,
                add_btn.y * s,
                add_btn.width * s,
                add_btn.height * s,
                6.0 * s,
                Color::rgb(42, 46, 56),
            );
        }
        draw_icon_plus(
            pixmap,
            (add_btn.x + add_btn.width * 0.5) * s,
            (add_btn.y + add_btn.height * 0.5) * s,
            s,
            Color::rgb(205, 212, 224),
        );

        // Window controls (Min / Max / Close) with crisp vector icons
        let icon_col = Color::rgb(230, 232, 238);
        if min_win.contains(self.mouse_x, self.mouse_y) {
            fill_rect(pixmap, min_win.x * s, 0.0, min_win.width * s, tab_h_px, Color::rgb(48, 52, 64));
        }
        draw_icon_minimize(
            pixmap,
            (min_win.x + min_win.width * 0.5) * s,
            (min_win.height * 0.5) * s,
            s,
            icon_col,
        );

        if max_win.contains(self.mouse_x, self.mouse_y) {
            fill_rect(pixmap, max_win.x * s, 0.0, max_win.width * s, tab_h_px, Color::rgb(48, 52, 64));
        }
        draw_icon_maximize(
            pixmap,
            (max_win.x + max_win.width * 0.5) * s,
            (max_win.height * 0.5) * s,
            s,
            icon_col,
        );

        if close_win.contains(self.mouse_x, self.mouse_y) {
            fill_rect(pixmap, close_win.x * s, 0.0, close_win.width * s, tab_h_px, Color::rgb(220, 38, 38));
        }
        draw_icon_close(
            pixmap,
            (close_win.x + close_win.width * 0.5) * s,
            (close_win.height * 0.5) * s,
            4.5,
            s,
            icon_col,
        );

        // 3. Paint Navigation Toolbar
        fill_rect(pixmap, 0.0, tab_h_px, pw as f32, TOOLBAR_H * s, Color::rgb(35, 38, 46));
        fill_rect(
            pixmap,
            0.0,
            chrome_h_px - s.max(1.0),
            pw as f32,
            s.max(1.0),
            Color::rgb(50, 55, 68),
        );

        for (idx, r) in [back, fwd, reload, home].iter().enumerate() {
            if r.contains(self.mouse_x, self.mouse_y) {
                fill_rounded_rect(
                    pixmap,
                    r.x * s,
                    r.y * s,
                    r.width * s,
                    r.height * s,
                    6.0 * s,
                    Color::rgba(255, 255, 255, 26),
                );
            }
            let cx = (r.x + r.width * 0.5) * s;
            let cy = (r.y + r.height * 0.5) * s;
            match idx {
                0 => draw_icon_back(pixmap, cx, cy, s, icon_col),
                1 => draw_icon_forward(pixmap, cx, cy, s, icon_col),
                2 => draw_icon_reload(pixmap, cx, cy, s, icon_col),
                _ => draw_icon_home(pixmap, cx, cy, s, icon_col),
            }
        }

        // Address bar
        fill_rounded_rect(
            pixmap,
            addr.x * s,
            addr.y * s,
            addr.width * s,
            addr.height * s,
            15.0 * s,
            Color::rgb(20, 22, 26),
        );
        stroke_rounded_rect(
            pixmap,
            addr.x * s,
            addr.y * s,
            addr.width * s,
            addr.height * s,
            15.0 * s,
            1.3 * s,
            if self.address_focused {
                Color::rgb(249, 115, 22)
            } else {
                Color::rgb(52, 57, 70)
            },
        );
        let addr_font = 13.0 * s;
        if self.address_focused && self.address_selected_all && !self.address_text.is_empty() {
            let tw = self
                .fonts
                .measure_text(&self.address_text, addr_font, false, false)
                .min((addr.width - 28.0) * s);
            fill_rect(
                pixmap,
                (addr.x + 12.0) * s,
                (addr.y + 6.0) * s,
                tw,
                18.0 * s,
                Color::rgba(249, 115, 22, 90),
            );
        }
        draw_text(
            pixmap,
            &self.fonts,
            &self.address_text,
            (addr.x + 13.0) * s,
            (addr.y + 7.5) * s,
            addr_font,
            false,
            false,
            Color::rgb(235, 238, 245),
            tab_h_px as i32,
            chrome_h_px as i32,
            ((addr.x + addr.width - 10.0) * s) as i32,
        );
        if self.address_focused && !self.address_selected_all {
            let caret_x = (addr.x + 13.0) * s
                + self
                    .fonts
                    .measure_text(&self.address_text, addr_font, false, false);
            if caret_x < (addr.x + addr.width - 8.0) * s {
                fill_rect(
                    pixmap,
                    caret_x,
                    (addr.y + 7.0) * s,
                    1.6 * s,
                    16.0 * s,
                    Color::rgb(249, 115, 22),
                );
            }
        }

        // DevTools Console toggle button `>_`
        let cbtn_bg = if self.console_open {
            Color::rgba(249, 115, 22, 55)
        } else if console_btn.contains(self.mouse_x, self.mouse_y) {
            Color::rgba(255, 255, 255, 26)
        } else {
            Color::TRANSPARENT
        };
        if cbtn_bg.a > 0 {
            fill_rounded_rect(
                pixmap,
                console_btn.x * s,
                console_btn.y * s,
                console_btn.width * s,
                console_btn.height * s,
                6.0 * s,
                cbtn_bg,
            );
        }
        draw_text(
            pixmap,
            &self.fonts,
            ">_",
            (console_btn.x + 8.0) * s,
            (console_btn.y + 7.0) * s,
            13.0 * s,
            true,
            true,
            if self.console_open {
                Color::rgb(249, 115, 22)
            } else {
                icon_col
            },
            tab_h_px as i32,
            chrome_h_px as i32,
            pw as i32,
        );

        // 3.5 Paint F12 OxideJS DevTools Console drawer
        if self.console_open {
            let cy = (win_h - STATUS_H - console_h) * s;
            let ch = console_h * s;
            let header_h = 28.0 * s;
            let repl_h = 30.0 * s;

            fill_rect(pixmap, 0.0, cy, pw as f32, ch, Color::rgb(17, 19, 25));
            fill_rect(pixmap, 0.0, cy, pw as f32, (2.0 * s).max(2.0), Color::rgb(249, 115, 22));
            fill_rect(pixmap, 0.0, cy + (2.0 * s).max(2.0), pw as f32, header_h, Color::rgb(26, 29, 38));

            let log_count = self
                .tabs
                .get(self.active_idx)
                .and_then(|t| t.js.as_ref())
                .map(|j| j.console_logs.len())
                .unwrap_or(0);
            draw_text(
                pixmap,
                &self.fonts,
                &format!("OxideJS Konsol (F12) — {log_count} kayıt"),
                12.0 * s,
                cy + 8.0 * s,
                12.0 * s,
                true,
                false,
                Color::rgb(249, 115, 22),
                cy as i32,
                (cy + header_h + 4.0 * s) as i32,
                pw as i32,
            );
            draw_text(
                pixmap,
                &self.fonts,
                "Temizle",
                (win_w - 88.0) * s,
                cy + 8.0 * s,
                11.5 * s,
                false,
                false,
                Color::rgb(180, 186, 198),
                cy as i32,
                (cy + header_h + 4.0 * s) as i32,
                pw as i32,
            );
            draw_icon_close(
                pixmap,
                (win_w - 18.0) * s,
                cy + 15.0 * s,
                4.0,
                s,
                Color::rgb(200, 206, 218),
            );

            // Console log lines
            let logs_top = cy + header_h + 6.0 * s;
            let logs_bottom = cy + ch - repl_h - 4.0 * s;
            if let Some(logs) = self
                .tabs
                .get(self.active_idx)
                .and_then(|t| t.js.as_ref())
                .map(|j| &j.console_logs)
            {
                let line_h = 18.0 * s;
                let max_lines = ((logs_bottom - logs_top) / line_h).floor().max(1.0) as usize;
                let start_idx = logs.len().saturating_sub(max_lines);
                for (i, line) in logs[start_idx..].iter().enumerate() {
                    let ly = logs_top + i as f32 * line_h;
                    let col = if line.starts_with("[JS Error]") || line.starts_with("[error]") {
                        Color::rgb(248, 113, 113)
                    } else if line.starts_with("> ") {
                        Color::rgb(148, 163, 184)
                    } else if line.starts_with("← ") {
                        Color::rgb(56, 189, 248)
                    } else {
                        Color::rgb(226, 232, 240)
                    };
                    draw_text(
                        pixmap,
                        &self.fonts,
                        line,
                        12.0 * s,
                        ly,
                        12.0 * s,
                        false,
                        true,
                        col,
                        logs_top as i32,
                        logs_bottom as i32,
                        (pw as f32 - 12.0 * s) as i32,
                    );
                }
            }

            // Interactive JS REPL input bar
            let repl_y = cy + ch - repl_h;
            fill_rect(pixmap, 0.0, repl_y, pw as f32, repl_h, Color::rgb(22, 25, 32));
            fill_rect(
                pixmap,
                0.0,
                repl_y,
                pw as f32,
                s.max(1.0),
                if self.console_focused {
                    Color::rgb(249, 115, 22)
                } else {
                    Color::rgb(46, 51, 64)
                },
            );
            draw_text(
                pixmap,
                &self.fonts,
                ">",
                10.0 * s,
                repl_y + 7.0 * s,
                13.0 * s,
                true,
                true,
                Color::rgb(249, 115, 22),
                repl_y as i32,
                (repl_y + repl_h) as i32,
                pw as i32,
            );
            let repl_display = if self.console_input.is_empty() && !self.console_focused {
                "JavaScript yaz ve Enter'a bas (ör. document.body.style.backgroundColor = '#0f172a')..."
            } else {
                self.console_input.as_str()
            };
            let repl_col = if self.console_input.is_empty() && !self.console_focused {
                Color::rgb(107, 114, 128)
            } else {
                Color::rgb(241, 245, 249)
            };
            draw_text(
                pixmap,
                &self.fonts,
                repl_display,
                26.0 * s,
                repl_y + 7.5 * s,
                12.5 * s,
                false,
                true,
                repl_col,
                repl_y as i32,
                (repl_y + repl_h) as i32,
                (pw as f32 - 12.0 * s) as i32,
            );
            if self.console_focused {
                let cx = 26.0 * s
                    + self
                        .fonts
                        .measure_text(&self.console_input, 12.5 * s, false, true);
                fill_rect(
                    pixmap,
                    cx,
                    repl_y + 6.0 * s,
                    1.6 * s,
                    17.0 * s,
                    Color::rgb(249, 115, 22),
                );
            }
        }

        // 4. Paint Status Bar
        let status_y_px = (win_h - STATUS_H) * s;
        fill_rect(pixmap, 0.0, status_y_px, pw as f32, STATUS_H * s, Color::rgb(24, 26, 31));
        fill_rect(pixmap, 0.0, status_y_px, pw as f32, s.max(1.0), Color::rgb(46, 50, 62));

        let status_left = if let Some(link) = &self.hovered_link {
            link.clone()
        } else if let Some(tab) = self.tabs.get(self.active_idx) {
            if tab.loading {
                format!("Yükleniyor: {}", tab.url)
            } else if let Some(p) = &tab.page {
                format!("Hazır ({} ms) • {}", p.load_ms, tab.url)
            } else {
                tab.url.clone()
            }
        } else {
            String::new()
        };
        draw_text(
            pixmap,
            &self.fonts,
            &status_left,
            10.0 * s,
            status_y_px + 5.0 * s,
            11.5 * s,
            false,
            false,
            Color::rgb(156, 163, 175),
            status_y_px as i32,
            ph as i32,
            ((win_w - 190.0) * s) as i32,
        );
        draw_text(
            pixmap,
            &self.fonts,
            "Oxide Engine • Pure Rust",
            (win_w - 175.0) * s,
            status_y_px + 5.0 * s,
            11.5 * s,
            true,
            false,
            Color::rgb(249, 115, 22),
            status_y_px as i32,
            ph as i32,
            pw as i32,
        );

        // 5. Blit to softbuffer
        if let Some(surface) = self.surface.as_mut() {
            if let (Some(nw), Some(nh)) = (NonZeroU32::new(pw), NonZeroU32::new(ph)) {
                let _ = surface.resize(nw, nh);
                if let Ok(mut buffer) = surface.buffer_mut() {
                    blit_to_softbuffer(pixmap, &mut buffer);
                    let _ = buffer.present();
                }
            }
        }
    }
}

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Oxide Engine")
            .with_decorations(false)
            .with_inner_size(LogicalSize::new(1240.0, 820.0));
        let window = Rc::new(event_loop.create_window(attrs).expect("create window"));
        let context = Context::new(window.clone()).expect("softbuffer context");
        let surface = Surface::new(&context, window.clone()).expect("softbuffer surface");

        self.window = Some(window);
        self.surface = Some(surface);

        let initial_url = std::env::args()
            .skip(1)
            .find(|a| !a.starts_with('-'))
            .unwrap_or_else(|| "oxide://home".to_string());
        self.open_tab(&initial_url, true);
        self.request_redraw();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let mut any_dirty = false;
        let mut next_deadline = None;
        for tab in &mut self.tabs {
            if let (Some(js), Some(page)) = (&mut tab.js, &mut tab.page) {
                if js.tick_timers(&mut page.dom) {
                    tab.layout = None;
                    any_dirty = true;
                }
                if let Some(d) = js.next_timer_deadline() {
                    next_deadline = Some(match next_deadline {
                        Some(cur) => std::cmp::min(cur, d),
                        None => d,
                    });
                }
            }
        }
        if any_dirty {
            self.request_redraw();
        }
        if let Some(deadline) = next_deadline {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::PageLoaded { tab_id, mut page } => {
                let final_url = page.final_url.clone();
                let css_links = page.css_links.clone();
                let img_srcs = page.img_srcs.clone();
                let script_srcs = page.script_srcs.clone();

                // Execute inline <script> blocks using our own OxideJS engine!
                let mut js = JsEngine::new(&final_url);
                let mut scripts = Vec::new();
                page.dom.collect_inline_scripts(&mut scripts);
                for code in scripts {
                    js.eval_script(&code, &mut page.dom);
                }
                if script_srcs.is_empty() {
                    js.dispatch_dom_content_loaded(&mut page.dom);
                }

                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.title = page.title.clone();
                    tab.url = page.final_url.clone();
                    tab.loading = false;
                    tab.page = Some(page);
                    tab.js = Some(js);
                    tab.layout = None;
                }
                if let Some(active) = self.tabs.get(self.active_idx) {
                    if active.id == tab_id && !self.address_focused {
                        self.address_text = active.url.clone();
                    }
                }
                self.request_redraw();

                // Kick off non-blocking external CSS + image + <script src> fetch
                if !css_links.is_empty() || !img_srcs.is_empty() || !script_srcs.is_empty() {
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        let resources =
                            fetch_subresources(&final_url, css_links, img_srcs, script_srcs);
                        let _ = proxy.send_event(AppEvent::ResourcesLoaded {
                            tab_id,
                            url: final_url,
                            resources,
                        });
                    });
                }
            }
            AppEvent::ResourcesLoaded {
                tab_id,
                url,
                resources,
            } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if tab.url == url {
                        if let Some(page) = &mut tab.page {
                            page.stylesheets.extend(resources.stylesheets);
                            page.images.extend(resources.images);
                            if let Some(js) = &mut tab.js {
                                let mut onloads = Vec::new();
                                page.dom.collect_script_onloads(&mut onloads);
                                for (raw_src, code) in resources.scripts {
                                    js.eval_script(&code, &mut page.dom);
                                    for (s, ol) in &onloads {
                                        if s == &raw_src {
                                            js.eval_script(ol, &mut page.dom);
                                        }
                                    }
                                }
                                js.dispatch_dom_content_loaded(&mut page.dom);
                                // Pick up any <style> or <img> dynamically inserted by JS
                                let mut dyn_styles = Vec::new();
                                page.dom.collect_inline_styles(&mut dyn_styles);
                                for css in dyn_styles {
                                    if !page.stylesheets.contains(&css) {
                                        page.stylesheets.push(css);
                                    }
                                }
                                let mut all_imgs = Vec::new();
                                page.dom.collect_image_urls(&mut all_imgs);
                                let missing_imgs: Vec<String> = all_imgs
                                    .into_iter()
                                    .filter(|s| !page.images.contains_key(s) && !s.starts_with("data:"))
                                    .take(32)
                                    .collect();
                                if !missing_imgs.is_empty()
                                    && (url.starts_with("http://") || url.starts_with("https://"))
                                {
                                    let proxy = self.proxy.clone();
                                    let fetch_url = url.clone();
                                    std::thread::spawn(move || {
                                        let imgs = fetch_images_only(&fetch_url, missing_imgs);
                                        if !imgs.is_empty() {
                                            let _ = proxy.send_event(AppEvent::DynamicImagesLoaded {
                                                tab_id,
                                                url: fetch_url,
                                                images: imgs,
                                            });
                                        }
                                    });
                                }
                            }
                            tab.layout = None;
                        }
                        self.request_redraw();
                    }
                }
            }
            AppEvent::DynamicImagesLoaded {
                tab_id,
                url,
                images,
            } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if tab.url == url {
                        if let Some(page) = &mut tab.page {
                            page.images.extend(images);
                            tab.layout = None;
                        }
                        self.request_redraw();
                    }
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.request_redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let s = self.scale();
                self.mouse_x = position.x as f32 / s;
                self.mouse_y = position.y as f32 / s;
                self.update_hover();
                if self.mouse_y < CHROME_H {
                    self.request_redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => {
                self.handle_click(button, event_loop);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let s = self.scale();
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y * 48.0,
                    MouseScrollDelta::PixelDelta(p) => -(p.y as f32) / s,
                };
                if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                    tab.scroll_y = (tab.scroll_y + dy).max(0.0);
                }
                self.update_hover();
                self.request_redraw();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                let ctrl = self.modifiers.control_key();
                let alt = self.modifiers.alt_key();

                // Global shortcuts
                if ctrl {
                    if let Key::Character(ref ch) = event.logical_key {
                        match ch.to_ascii_lowercase().as_str() {
                            "t" => {
                                self.open_tab("oxide://home", true);
                                self.address_focused = true;
                                self.address_selected_all = true;
                                self.request_redraw();
                                return;
                            }
                            "w" => {
                                self.close_tab(self.active_idx, event_loop);
                                return;
                            }
                            "l" => {
                                self.address_focused = true;
                                self.address_selected_all = true;
                                if let Some(t) = self.tabs.get_mut(self.active_idx) {
                                    t.focused_control = None;
                                }
                                self.request_redraw();
                                return;
                            }
                            "r" => {
                                self.reload_active();
                                self.request_redraw();
                                return;
                            }
                            "a" if self.address_focused => {
                                self.address_selected_all = true;
                                self.request_redraw();
                                return;
                            }
                            "c" if self.address_focused => {
                                if let Ok(mut cb) = arboard::Clipboard::new() {
                                    let _ = cb.set_text(self.address_text.clone());
                                }
                                return;
                            }
                            "v" => {
                                if let Ok(mut cb) = arboard::Clipboard::new() {
                                    if let Ok(clip) = cb.get_text() {
                                        let pasted = clip.trim();
                                        if self.address_focused {
                                            if self.address_selected_all {
                                                self.address_text.clear();
                                                self.address_selected_all = false;
                                            }
                                            self.address_text.push_str(pasted);
                                            self.request_redraw();
                                            return;
                                        }
                                        if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                                            if let Some(cid) = tab.focused_control {
                                                tab.input_values
                                                    .entry(cid)
                                                    .or_default()
                                                    .push_str(pasted);
                                                self.request_redraw();
                                                return;
                                            }
                                        }
                                    }
                                }
                            }
                            "i" if self.modifiers.shift_key() => {
                                self.console_open = !self.console_open;
                                self.request_redraw();
                                return;
                            }
                            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
                                if let Ok(n) = ch.parse::<usize>() {
                                    let idx = if n == 9 {
                                        self.tabs.len().saturating_sub(1)
                                    } else {
                                        (n - 1).min(self.tabs.len().saturating_sub(1))
                                    };
                                    if idx != self.active_idx {
                                        self.active_idx = idx;
                                        if let Some(t) = self.tabs.get(self.active_idx) {
                                            self.address_text = t.url.clone();
                                        }
                                        self.request_redraw();
                                    }
                                }
                                return;
                            }
                            _ => {}
                        }
                    }
                    if matches!(event.logical_key, Key::Named(NamedKey::Tab)) && self.tabs.len() > 1
                    {
                        self.active_idx = (self.active_idx + 1) % self.tabs.len();
                        if let Some(t) = self.tabs.get(self.active_idx) {
                            self.address_text = t.url.clone();
                        }
                        self.request_redraw();
                        return;
                    }
                }

                if alt {
                    if matches!(event.logical_key, Key::Named(NamedKey::ArrowLeft)) {
                        self.go_back();
                        self.request_redraw();
                        return;
                    }
                    if matches!(event.logical_key, Key::Named(NamedKey::ArrowRight)) {
                        self.go_forward();
                        self.request_redraw();
                        return;
                    }
                }

                if matches!(event.logical_key, Key::Named(NamedKey::F5)) {
                    self.reload_active();
                    self.request_redraw();
                    return;
                }

                if matches!(event.logical_key, Key::Named(NamedKey::F12)) {
                    self.console_open = !self.console_open;
                    self.console_focused = self.console_open;
                    if self.console_open {
                        self.address_focused = false;
                    }
                    self.request_redraw();
                    return;
                }

                // DevTools Console JS REPL typing
                if self.console_open && self.console_focused {
                    match &event.logical_key {
                        Key::Named(NamedKey::Enter) => {
                            let code = self.console_input.trim().to_string();
                            self.console_input.clear();
                            if !code.is_empty() {
                                if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                                    if let (Some(js), Some(page)) = (&mut tab.js, &mut tab.page) {
                                        js.console_logs.push(format!("> {code}"));
                                        js.dom_dirty = false;
                                        let res = js.eval_script(&code, &mut page.dom);
                                        js.console_logs
                                            .push(format!("← {}", res.to_js_string()));
                                        if js.dom_dirty {
                                            tab.layout = None;
                                        }
                                    }
                                }
                            }
                        }
                        Key::Named(NamedKey::Escape) => {
                            self.console_focused = false;
                        }
                        Key::Named(NamedKey::Backspace) => {
                            self.console_input.pop();
                        }
                        _ => {
                            if let Some(txt) = &event.text {
                                let clean: String =
                                    txt.chars().filter(|c| !c.is_control()).collect();
                                self.console_input.push_str(&clean);
                            }
                        }
                    }
                    self.request_redraw();
                    return;
                }

                // Address bar input
                if self.address_focused {
                    match &event.logical_key {
                        Key::Named(NamedKey::Enter) => {
                            let target = self.address_text.clone();
                            self.navigate_active(&target, true);
                        }
                        Key::Named(NamedKey::Escape) => {
                            self.address_focused = false;
                            if let Some(t) = self.tabs.get(self.active_idx) {
                                self.address_text = t.url.clone();
                            }
                        }
                        Key::Named(NamedKey::Backspace) => {
                            if self.address_selected_all {
                                self.address_text.clear();
                                self.address_selected_all = false;
                            } else {
                                self.address_text.pop();
                            }
                        }
                        _ => {
                            if let Some(txt) = &event.text {
                                let clean: String =
                                    txt.chars().filter(|c| !c.is_control()).collect();
                                if !clean.is_empty() {
                                    if self.address_selected_all {
                                        self.address_text.clear();
                                        self.address_selected_all = false;
                                    }
                                    self.address_text.push_str(&clean);
                                }
                            }
                        }
                    }
                    self.request_redraw();
                    return;
                }

                // Focused HTML <input> / <textarea> typing & Enter to submit form
                let mut submit_form_id: Option<Option<usize>> = None;
                let mut handled_form_key = false;
                if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                    if let Some(cid) = tab.focused_control {
                        handled_form_key = true;
                        match &event.logical_key {
                            Key::Named(NamedKey::Enter) => {
                                let fid = tab
                                    .layout
                                    .as_ref()
                                    .and_then(|t| t.controls.iter().find(|c| c.id == cid))
                                    .and_then(|c| c.form_id);
                                submit_form_id = Some(fid);
                            }
                            Key::Named(NamedKey::Escape) => {
                                tab.focused_control = None;
                            }
                            Key::Named(NamedKey::Backspace) => {
                                let mut new_val = None;
                                if let Some(val) = tab.input_values.get_mut(&cid) {
                                    val.pop();
                                    new_val = Some(val.clone());
                                }
                                if let Some(v) = new_val {
                                    let node_uid = tab
                                        .layout
                                        .as_ref()
                                        .and_then(|t| t.controls.iter().find(|c| c.id == cid))
                                        .map(|c| c.node_uid);
                                    if let (Some(uid), Some(js), Some(page)) =
                                        (node_uid, &mut tab.js, &mut tab.page)
                                    {
                                        if js.dispatch_input(uid, &v, &mut page.dom) {
                                            tab.layout = None;
                                        }
                                    }
                                }
                            }
                            _ => {
                                if let Some(txt) = &event.text {
                                    let clean: String =
                                        txt.chars().filter(|c| !c.is_control()).collect();
                                    if !clean.is_empty() {
                                        let entry = tab.input_values.entry(cid).or_default();
                                        entry.push_str(&clean);
                                        let new_val = entry.clone();
                                        let node_uid = tab
                                            .layout
                                            .as_ref()
                                            .and_then(|t| t.controls.iter().find(|c| c.id == cid))
                                            .map(|c| c.node_uid);
                                        if let (Some(uid), Some(js), Some(page)) =
                                            (node_uid, &mut tab.js, &mut tab.page)
                                        {
                                            if js.dispatch_input(uid, &new_val, &mut page.dom) {
                                                tab.layout = None;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(fid) = submit_form_id {
                    self.submit_active_form(fid, None);
                    return;
                }
                if handled_form_key {
                    self.request_redraw();
                    return;
                }

                // Page scrolling keys
                let scroll_delta = match event.logical_key {
                    Key::Named(NamedKey::ArrowDown) => 50.0,
                    Key::Named(NamedKey::ArrowUp) => -50.0,
                    Key::Named(NamedKey::PageDown) | Key::Named(NamedKey::Space) => 420.0,
                    Key::Named(NamedKey::PageUp) => -420.0,
                    Key::Named(NamedKey::Home) => -1_000_000.0,
                    Key::Named(NamedKey::End) => 1_000_000.0,
                    _ => 0.0,
                };
                if scroll_delta != 0.0 {
                    if let Some(tab) = self.tabs.get_mut(self.active_idx) {
                        tab.scroll_y = (tab.scroll_y + scroll_delta).max(0.0);
                    }
                    self.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.render(),
            _ => {}
        }
    }
}

fn run_diag(url: &str, out_path: Option<&str>) {
    use std::fmt::Write as _;
    let mut report = String::new();
    let mut page = fetch_page(url);
    let _ = writeln!(report, "URL: {} ({} ms)", page.final_url, page.load_ms);
    let _ = writeln!(report, "Title: {}", page.title);
    let _ = writeln!(
        report,
        "Inline CSS: {}, External CSS: {}, Images: {}, Scripts: {}",
        page.stylesheets.len(),
        page.css_links.len(),
        page.img_srcs.len(),
        page.script_srcs.len()
    );
    let t_sub = std::time::Instant::now();
    let sub = fetch_subresources(
        &page.final_url,
        page.css_links.clone(),
        page.img_srcs.clone(),
        page.script_srcs.clone(),
    );
    let _ = writeln!(
        report,
        "Loaded subresources in {} ms -> CSS: {}, Decoded Images: {}, External JS: {}",
        t_sub.elapsed().as_millis(),
        sub.stylesheets.len(),
        sub.images.len(),
        sub.scripts.len()
    );
    page.stylesheets.extend(sub.stylesheets);
    page.images.extend(sub.images);

    let t_js = std::time::Instant::now();
    let mut js = JsEngine::new(&page.final_url);
    let mut inline_scripts = Vec::new();
    page.dom.collect_inline_scripts(&mut inline_scripts);
    let _ = writeln!(report, "Inline JS scripts: {}", inline_scripts.len());
    for (i, code) in inline_scripts.iter().enumerate() {
        let stmts = js::parser::parse_script(code);
        if code.len() > 2000 {
            let _ = writeln!(
                report,
                "  inline[{i}]: {} bytes -> {} stmts",
                code.len(),
                stmts.len()
            );
        }
        js.eval_script(code, &mut page.dom);
    }
    for (i, u) in page.script_srcs.iter().enumerate() {
        let _ = writeln!(report, "  script_src[{i}]: {u}");
    }
    let mut script_onloads = Vec::new();
    page.dom.collect_script_onloads(&mut script_onloads);
    let _ = writeln!(report, "Script onload attrs: {}", script_onloads.len());
    for (i, (raw_src, code)) in sub.scripts.iter().enumerate() {
        let (stmts, skips) = js::parser::parse_script_with_diag(code);
        let before_logs = js.console_logs.len();
        js.eval_script(code, &mut page.dom);
        for (s, ol) in &script_onloads {
            if s == raw_src {
                js.eval_script(ol, &mut page.dom);
            }
        }
        let new_logs = js.console_logs.len() - before_logs;
        let _ = writeln!(
            report,
            "  ext[{i}]: {} bytes -> {} stmts (skips: {}, steps: {}, logs: +{})",
            code.len(),
            stmts.len(),
            skips.len(),
            js.last_steps(),
            new_logs
        );
    }
    js.dispatch_dom_content_loaded(&mut page.dom);
    let fired = js.flush_timers_for_diag(&mut page.dom, 1500);
    let _ = writeln!(report, "Timers fired (<=1500ms): {fired} | JS State: {}", js.diag_summary());
    let _ = writeln!(
        report,
        "JS finished in {} ms | Console entries: {}",
        t_js.elapsed().as_millis(),
        js.console_logs.len()
    );
    for line in js.console_logs.iter().take(20) {
        let _ = writeln!(report, "  {line}");
    }

    let fonts = FontSet::load_system();
    let styled = build_style_tree(&page.dom, &page.stylesheets);
    let tree = build_layout(&styled, 1280.0, &fonts, &page.images);
    fn count_boxes(b: &layout::LayoutBox) -> (usize, usize) {
        let mut boxes = 1;
        let mut runs = b.text_runs.len();
        for c in &b.children {
            let (cb, cr) = count_boxes(c);
            boxes += cb;
            runs += cr;
        }
        (boxes, runs)
    }
    let (boxes, runs) = count_boxes(&tree.root);
    let _ = writeln!(
        report,
        "Layout -> boxes: {}, text_runs: {}, controls: {}, content_height: {:.1}px",
        boxes,
        runs,
        tree.controls.len(),
        tree.content_height()
    );
    if let Some(p) = out_path {
        let _ = std::fs::write(p, &report);
    } else {
        print!("{report}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--diag" {
        run_diag(&args[2], args.get(3).map(|s| s.as_str()));
        return;
    }
    let event_loop = EventLoop::<AppEvent>::with_user_event()
        .build()
        .expect("event loop");
    let proxy = event_loop.create_proxy();
    let mut app = App::new(proxy);
    let _ = event_loop.run_app(&mut app);
}

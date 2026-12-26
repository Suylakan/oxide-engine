use std::collections::HashMap;

use crate::css::{Color, parse_color};
use crate::dom::{Node, NodeKind};
use crate::fonts::FontSet;
use crate::style::{
    AlignItems, BoxShadow, ComputedStyle, Display, EdgeSizes, FlexDirection, GridTrack,
    JustifyContent, Overflow, Position, StyledNode, TextAlign, TextTransform,
};

#[derive(Debug, Clone)]
pub enum SvgShape {
    Path {
        d: String,
        fill: Option<Color>,
        stroke: Option<Color>,
        stroke_width: f32,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rx: f32,
        fill: Option<Color>,
        stroke: Option<Color>,
        stroke_width: f32,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        fill: Option<Color>,
        stroke: Option<Color>,
        stroke_width: f32,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke: Option<Color>,
        stroke_width: f32,
    },
    Polygon {
        points: Vec<(f32, f32)>,
        closed: bool,
        fill: Option<Color>,
        stroke: Option<Color>,
        stroke_width: f32,
    },
}

#[derive(Debug, Clone)]
pub struct SvgScene {
    pub vb_x: f32,
    pub vb_y: f32,
    pub vb_w: f32,
    pub vb_h: f32,
    pub shapes: Vec<SvgShape>,
}

#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// Premultiplied RGBA8 pixels ready for tiny-skia.
    pub rgba_premul: Vec<u8>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.width && py >= self.y && py <= self.y + self.height
    }
}

#[derive(Debug, Clone)]
pub struct FormInfo {
    pub id: usize,
    pub action: String,
    pub method: String,
}

#[derive(Debug, Clone)]
pub enum ControlKind {
    TextInput {
        name: String,
        default_value: String,
        placeholder: String,
        is_password: bool,
    },
    SubmitButton {
        name: String,
        value: String,
        label: String,
        is_submit: bool,
    },
    HiddenInput {
        name: String,
        value: String,
    },
}

#[derive(Debug, Clone)]
pub struct FormControl {
    pub id: usize,
    pub node_uid: u64,
    pub form_id: Option<usize>,
    pub rect: Rect,
    pub kind: ControlKind,
    pub background: Color,
    pub color: Color,
    pub border_color: Color,
    pub border_radius: f32,
    pub font_size: f32,
}

#[derive(Debug, Clone)]
pub struct TextRun {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub font_size: f32,
    pub bold: bool,
    pub monospace: bool,
    pub underline: bool,
    pub color: Color,
    pub background: Color,
    pub link_href: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LayoutBox {
    pub node_uid: u64,
    pub tag: Option<String>,
    pub rect: Rect,
    pub background: Color,
    pub background_gradient: Option<(Color, Color)>,
    pub background_image_url: Option<String>,
    pub box_shadow: Option<BoxShadow>,
    pub opacity: f32,
    pub visibility_hidden: bool,
    pub border_width: EdgeSizes,
    pub border_color: Color,
    pub border_radius: f32,
    pub link_href: Option<String>,
    pub is_fixed: bool,
    pub clip_overflow: bool,
    pub z_index: i32,
    pub text_runs: Vec<TextRun>,
    pub image_src: Option<String>,
    pub svg: Option<SvgScene>,
    pub children: Vec<LayoutBox>,
}

#[derive(Debug, Clone)]
pub struct LayoutTree {
    pub root: LayoutBox,
    pub forms: Vec<FormInfo>,
    pub controls: Vec<FormControl>,
}

impl LayoutTree {
    pub fn hit_test_control(&self, x: f32, y: f32) -> Option<&FormControl> {
        self.controls.iter().rev().find(|c| {
            !matches!(c.kind, ControlKind::HiddenInput { .. }) && c.rect.contains(x, y)
        })
    }

    pub fn hit_test_link(&self, x: f32, y: f32) -> Option<&str> {
        self.root.hit_test_link(x, y)
    }

    pub fn hit_test_node_chain(&self, x: f32, y: f32) -> Vec<u64> {
        let mut chain = Vec::new();
        self.root.collect_hit_uids(x, y, &mut chain);
        chain.reverse(); // deepest first (bubbling order)
        chain
    }

    pub fn content_height(&self) -> f32 {
        fn max_bottom(b: &LayoutBox) -> f32 {
            let mut m = if b.is_fixed {
                0.0
            } else {
                b.rect.y + b.rect.height
            };
            for c in &b.children {
                m = m.max(max_bottom(c));
            }
            m
        }
        self.root.rect.height.max(max_bottom(&self.root))
    }
}

impl LayoutBox {
    fn collect_hit_uids(&self, x: f32, y: f32, out: &mut Vec<u64>) {
        if self.rect.contains(x, y) && self.node_uid != 0 {
            out.push(self.node_uid);
        }
        for child in &self.children {
            child.collect_hit_uids(x, y, out);
        }
    }

    pub fn hit_test_link(&self, x: f32, y: f32) -> Option<&str> {
        for child in self.children.iter().rev() {
            if let Some(href) = child.hit_test_link(x, y) {
                return Some(href);
            }
        }
        for run in &self.text_runs {
            if let Some(href) = &run.link_href {
                let r = Rect {
                    x: run.x,
                    y: run.y,
                    width: run.width,
                    height: run.height,
                };
                if r.contains(x, y) {
                    return Some(href.as_str());
                }
            }
        }
        if let Some(href) = &self.link_href {
            if self.rect.contains(x, y) {
                return Some(href.as_str());
            }
        }
        None
    }
}

struct LayoutCtx<'a> {
    fonts: &'a FontSet,
    images: &'a HashMap<String, DecodedImage>,
    forms: Vec<FormInfo>,
    controls: Vec<FormControl>,
    current_form: Option<usize>,
}

pub fn build_layout(
    styled: &StyledNode<'_>,
    viewport_width: f32,
    fonts: &FontSet,
    images: &HashMap<String, DecodedImage>,
) -> LayoutTree {
    let mut ctx = LayoutCtx {
        fonts,
        images,
        forms: Vec::new(),
        controls: Vec::new(),
        current_form: None,
    };
    let mut root = layout_block(styled, 0.0, 0.0, viewport_width, &mut ctx, false);
    root.rect.width = viewport_width;
    LayoutTree {
        root,
        forms: ctx.forms,
        controls: ctx.controls,
    }
}

fn layout_block(
    styled: &StyledNode<'_>,
    parent_x: f32,
    parent_y: f32,
    containing_width: f32,
    ctx: &mut LayoutCtx<'_>,
    is_list_item: bool,
) -> LayoutBox {
    let s = &styled.style;
    let margin = s.margin;
    let pad = s.padding;
    let border = s.border_width;
    let tag = styled.node.as_element().map(|e| e.tag.clone());

    // Enter <form> context if this node is a <form>
    let prev_form = ctx.current_form;
    if let Some(el) = styled.node.as_element() {
        if el.tag == "form" {
            let form_id = ctx.forms.len();
            ctx.forms.push(FormInfo {
                id: form_id,
                action: el.attr("action").unwrap_or("").to_string(),
                method: el
                    .attr("method")
                    .unwrap_or("get")
                    .to_ascii_lowercase(),
            });
            ctx.current_form = Some(form_id);
        }
    }

    let horiz_extras = pad.left + pad.right + border.left + border.right;
    let avail = (containing_width - margin.left - margin.right).max(0.0);

    let mut box_width = if let Some(w) = s.width {
        let total_w = if s.box_sizing_border_box { w } else { w + horiz_extras };
        total_w.min(avail.max(total_w))
    } else if let Some(pct) = s.width_percent {
        (avail * (pct / 100.0) + s.width_calc_px).max(0.0)
    } else {
        avail
    };

    if let Some(minw) = s.min_width {
        let target = if s.box_sizing_border_box { minw } else { minw + horiz_extras };
        box_width = box_width.max(target);
    }
    if let Some(mw) = s.max_width {
        let target = if s.box_sizing_border_box { mw } else { mw + horiz_extras };
        box_width = box_width.min(target);
    } else if let Some(mwp) = s.max_width_percent {
        box_width = box_width.min(avail * (mwp / 100.0));
    }
    box_width = box_width.max(0.0);

    let mut x = if s.margin_left_auto && s.margin_right_auto && box_width < containing_width {
        parent_x + (containing_width - box_width) * 0.5
    } else if s.margin_left_auto && box_width < containing_width {
        parent_x + (containing_width - box_width - margin.right).max(0.0)
    } else {
        parent_x + margin.left
    };

    let mut y = parent_y + margin.top;
    match s.position {
        Position::Relative => {
            if let Some(l) = s.left {
                x += l;
            } else if let Some(r) = s.right {
                x -= r;
            }
            if let Some(t) = s.top {
                y += t;
            } else if let Some(b) = s.bottom {
                y -= b;
            }
        }
        Position::Absolute => {
            if let Some(l) = s.left {
                x = parent_x + l;
            } else if let Some(r) = s.right {
                x = parent_x + (containing_width - box_width - r).max(0.0);
            }
            if let Some(t) = s.top {
                y = parent_y + t;
            }
        }
        Position::Fixed => {
            if let Some(l) = s.left {
                x = l;
            } else if let Some(r) = s.right {
                x = (containing_width - box_width - r).max(0.0);
            }
            y = s.top.unwrap_or(0.0);
        }
        Position::Static => {}
    }
    x += s.translate_x;
    y += s.translate_y;
    let content_x = x + border.left + pad.left;
    let content_y = y + border.top + pad.top;
    let content_width = (box_width - horiz_extras).max(1.0);

    // Handle <input>, <button>, <textarea> directly as interactive FormControls
    if let Some(el) = styled.node.as_element() {
        if el.tag == "input" || el.tag == "button" || el.tag == "textarea" {
            let input_type = el
                .attr("type")
                .unwrap_or(if el.tag == "button" { "submit" } else { "text" })
                .to_ascii_lowercase();

            if input_type == "hidden" {
                let id = ctx.controls.len();
                ctx.controls.push(FormControl {
                    id,
                    node_uid: styled.node.uid,
                    form_id: ctx.current_form,
                    rect: Rect::default(),
                    kind: ControlKind::HiddenInput {
                        name: el.attr("name").unwrap_or("").to_string(),
                        value: el.attr("value").unwrap_or("").to_string(),
                    },
                    background: Color::TRANSPARENT,
                    color: s.color,
                    border_color: Color::TRANSPARENT,
                    border_radius: 0.0,
                    font_size: s.font_size,
                });
                ctx.current_form = prev_form;
                return empty_box(styled.node.uid, tag, x, y);
            }

            let is_button_ctrl = el.tag == "button" || input_type == "submit" || input_type == "button";
            let submits_form = (el.tag == "button" && input_type != "button") || input_type == "submit";
            let id = ctx.controls.len();
            let (ctrl_w, ctrl_h, kind) = if is_button_ctrl {
                let label = if el.tag == "button" {
                    let t = styled.node.text_content().trim().to_string();
                    if t.is_empty() { "Gönder".to_string() } else { t }
                } else {
                    el.attr("value").unwrap_or("Gönder").to_string()
                };
                let text_w = ctx.fonts.measure_text(&label, s.font_size, true, false);
                let w = s.width.unwrap_or((text_w + 28.0).max(76.0)).min(avail);
                let h = s.height.unwrap_or((s.font_size * 1.5 + 14.0).max(34.0));
                (
                    w,
                    h,
                    ControlKind::SubmitButton {
                        name: el.attr("name").unwrap_or("").to_string(),
                        value: el.attr("value").unwrap_or("").to_string(),
                        label,
                        is_submit: submits_form,
                    },
                )
            } else {
                let default_w = if el.tag == "textarea" {
                    avail.min(480.0)
                } else {
                    avail.min(340.0)
                };
                let w = s.width.unwrap_or(default_w).min(avail);
                let h = s.height.unwrap_or(if el.tag == "textarea" {
                    88.0
                } else {
                    (s.font_size * 1.5 + 14.0).max(34.0)
                });
                (
                    w,
                    h,
                    ControlKind::TextInput {
                        name: el.attr("name").unwrap_or("q").to_string(),
                        default_value: el.attr("value").unwrap_or("").to_string(),
                        placeholder: el.attr("placeholder").unwrap_or("").to_string(),
                        is_password: input_type == "password",
                    },
                )
            };

            let rect = Rect {
                x,
                y,
                width: ctrl_w,
                height: ctrl_h,
            };
            ctx.controls.push(FormControl {
                id,
                node_uid: styled.node.uid,
                form_id: ctx.current_form,
                rect,
                kind,
                background: if s.background.a > 0 {
                    s.background
                } else if is_button_ctrl {
                    Color::rgb(249, 115, 22)
                } else {
                    Color::rgb(255, 255, 255)
                },
                color: if is_button_ctrl && s.background.a == 0 {
                    Color::WHITE
                } else {
                    s.color
                },
                border_color: if s.border_color.a > 0 {
                    s.border_color
                } else {
                    Color::rgb(148, 163, 184)
                },
                border_radius: s.border_radius.max(6.0),
                font_size: s.font_size,
            });
            ctx.current_form = prev_form;
            return LayoutBox {
                node_uid: styled.node.uid,
                tag,
                rect,
                background: Color::TRANSPARENT,
                background_gradient: None,
                background_image_url: None,
                box_shadow: None,
                opacity: s.opacity,
                visibility_hidden: s.visibility_hidden,
                border_width: EdgeSizes::default(),
                border_color: Color::TRANSPARENT,
                border_radius: 0.0,
                link_href: None,
                is_fixed: s.position == Position::Fixed,
                clip_overflow: false,
                z_index: s.z_index,
                text_runs: Vec::new(),
                image_src: None,
                svg: None,
                children: Vec::new(),
            };
        }

        // Handle <select> as a compact button-like box showing the selected option
        if el.tag == "select" {
            let mut label = String::new();
            for c in &styled.node.children {
                if let Some(opt) = c.as_element() {
                    if opt.tag == "option" {
                        let txt = c.text_content().trim().to_string();
                        if label.is_empty() || opt.attr("selected").is_some() {
                            label = txt;
                        }
                    }
                }
            }
            if label.is_empty() {
                label = "Seç".to_string();
            }
            let display_label = format!("{label} ▾");
            let tw = ctx.fonts.measure_text(&display_label, s.font_size, false, false);
            let w = s.width.unwrap_or((tw + 24.0).max(96.0)).min(avail);
            let h = s.height.unwrap_or((s.font_size * 1.5 + 12.0).max(32.0));
            let rect = Rect {
                x,
                y,
                width: w,
                height: h,
            };
            let run = TextRun {
                text: display_label,
                x: x + 10.0,
                y: y + (h - s.font_size * 1.2) * 0.5,
                width: tw,
                height: s.font_size * 1.2,
                font_size: s.font_size,
                bold: false,
                monospace: false,
                underline: false,
                color: s.color,
                background: Color::TRANSPARENT,
                link_href: None,
            };
            ctx.current_form = prev_form;
            return LayoutBox {
                node_uid: styled.node.uid,
                tag,
                rect,
                background: if s.background.a > 0 { s.background } else { Color::rgb(35, 38, 46) },
                background_gradient: None,
                background_image_url: None,
                box_shadow: None,
                opacity: s.opacity,
                visibility_hidden: s.visibility_hidden,
                border_width: EdgeSizes { top: 1.0, right: 1.0, bottom: 1.0, left: 1.0 },
                border_color: if s.border_color.a > 0 { s.border_color } else { Color::rgb(75, 85, 99) },
                border_radius: s.border_radius.max(6.0),
                link_href: None,
                is_fixed: s.position == Position::Fixed,
                clip_overflow: true,
                z_index: s.z_index,
                text_runs: vec![run],
                image_src: None,
                svg: None,
                children: Vec::new(),
            };
        }

        if el.tag == "img" {
            let src = el.attr("src").map(|v| v.trim().to_string());
            let (nat_w, nat_h) = src
                .as_deref()
                .and_then(|u| ctx.images.get(u))
                .map(|img| (img.width as f32, img.height as f32))
                .unwrap_or((120.0, 48.0));

            let attr_w = el.attr("width").and_then(|v| v.trim_end_matches("px").parse::<f32>().ok());
            let attr_h = el.attr("height").and_then(|v| v.trim_end_matches("px").parse::<f32>().ok());
            let mut img_w = s.width.or(attr_w).unwrap_or(nat_w);
            let mut img_h = s.height.or(attr_h).unwrap_or(nat_h);
            if img_w > content_width && img_w > 0.0 {
                let scale = content_width / img_w;
                img_w = content_width;
                img_h *= scale;
            }
            ctx.current_form = prev_form;
            return LayoutBox {
                node_uid: styled.node.uid,
                tag,
                rect: Rect {
                    x,
                    y,
                    width: img_w + horiz_extras,
                    height: img_h + border.top + border.bottom + pad.top + pad.bottom,
                },
                background: s.background,
                background_gradient: s.background_gradient,
                background_image_url: s.background_image_url.clone(),
                box_shadow: s.box_shadow,
                opacity: s.opacity,
                visibility_hidden: s.visibility_hidden,
                border_width: border,
                border_color: s.border_color,
                border_radius: s.border_radius,
                link_href: styled.link_href.clone(),
                is_fixed: s.position == Position::Fixed,
                clip_overflow: false,
                z_index: s.z_index,
                text_runs: Vec::new(),
                image_src: src,
                svg: None,
                children: Vec::new(),
            };
        }

        // Inline <svg> vector scene
        if el.tag == "svg" {
            let scene = extract_svg_scene(styled.node, s.color);
            let attr_w = el.attr("width").and_then(|v| v.trim_end_matches("px").parse::<f32>().ok());
            let attr_h = el.attr("height").and_then(|v| v.trim_end_matches("px").parse::<f32>().ok());
            let svg_w = s.width.or(attr_w).unwrap_or(scene.vb_w.min(64.0)).min(avail);
            let svg_h = s.height.or(attr_h).unwrap_or(scene.vb_h.min(64.0));
            ctx.current_form = prev_form;
            return LayoutBox {
                node_uid: styled.node.uid,
                tag,
                rect: Rect {
                    x,
                    y,
                    width: svg_w + horiz_extras,
                    height: svg_h + border.top + border.bottom + pad.top + pad.bottom,
                },
                background: s.background,
                background_gradient: s.background_gradient,
                background_image_url: s.background_image_url.clone(),
                box_shadow: s.box_shadow,
                opacity: s.opacity,
                visibility_hidden: s.visibility_hidden,
                border_width: border,
                border_color: s.border_color,
                border_radius: s.border_radius,
                link_href: styled.link_href.clone(),
                is_fixed: s.position == Position::Fixed,
                clip_overflow: true,
                z_index: s.z_index,
                text_runs: Vec::new(),
                image_src: None,
                svg: Some(scene),
                children: Vec::new(),
            };
        }

        // <video> and <canvas> media boxes
        if el.tag == "video" || el.tag == "canvas" {
            let attr_w = el.attr("width").and_then(|v| v.trim_end_matches("px").parse::<f32>().ok());
            let attr_h = el.attr("height").and_then(|v| v.trim_end_matches("px").parse::<f32>().ok());
            let def_w = if el.tag == "video" { avail.min(640.0) } else { avail.min(300.0) };
            let def_h = if el.tag == "video" { (def_w * 9.0 / 16.0).max(180.0) } else { 150.0 };
            let mw = s.width.or(attr_w).unwrap_or(def_w).min(avail);
            let mh = s.height.or(attr_h).unwrap_or(def_h);
            ctx.current_form = prev_form;
            return LayoutBox {
                node_uid: styled.node.uid,
                tag,
                rect: Rect {
                    x,
                    y,
                    width: mw + horiz_extras,
                    height: mh + border.top + border.bottom + pad.top + pad.bottom,
                },
                background: if s.background.a > 0 { s.background } else { Color::rgb(15, 17, 23) },
                background_gradient: s.background_gradient,
                background_image_url: s.background_image_url.clone(),
                box_shadow: s.box_shadow,
                opacity: s.opacity,
                visibility_hidden: s.visibility_hidden,
                border_width: border,
                border_color: s.border_color,
                border_radius: s.border_radius.max(if el.tag == "video" { 8.0 } else { 0.0 }),
                link_href: styled.link_href.clone(),
                is_fixed: s.position == Position::Fixed,
                clip_overflow: true,
                z_index: s.z_index,
                text_runs: Vec::new(),
                image_src: None,
                svg: None,
                children: Vec::new(),
            };
        }
    }

    let mut children_boxes = Vec::new();
    let mut text_runs = Vec::new();
    let mut cursor_y = content_y;

    if is_list_item {
        text_runs.push(TextRun {
            text: "•".to_string(),
            x: content_x - 14.0,
            y: content_y,
            width: 10.0,
            height: s.font_size * s.line_height,
            font_size: s.font_size,
            bold: true,
            monospace: false,
            underline: false,
            color: s.color,
            background: Color::TRANSPARENT,
            link_href: None,
        });
    }

    if s.display == Display::Grid {
        let visible_children: Vec<&StyledNode<'_>> = styled
            .children
            .iter()
            .filter(|c| c.style.display != Display::None && !is_empty_whitespace(c))
            .collect();
        let tracks = if s.grid_columns.is_empty() {
            vec![GridTrack::Fr(1.0)]
        } else {
            s.grid_columns.clone()
        };
        let cols = tracks.len().max(1);
        let col_widths = resolve_grid_widths(&tracks, content_width, s.gap);

        let mut row_y = content_y;
        let mut idx = 0usize;
        while idx < visible_children.len() {
            let mut col_x = content_x;
            let mut row_h = 0.0f32;
            for col in 0..cols {
                if idx >= visible_children.len() {
                    break;
                }
                let child = visible_children[idx];
                idx += 1;
                let cw = col_widths[col];
                let child_box = layout_block(child, col_x, row_y, cw, ctx, false);
                let used_h = child_box.rect.height + child.style.margin.top + child.style.margin.bottom;
                row_h = row_h.max(used_h);
                col_x += cw + s.gap;
                children_boxes.push(child_box);
            }
            row_y += row_h + s.gap;
        }
        cursor_y = if visible_children.is_empty() {
            content_y
        } else {
            (row_y - s.gap).max(content_y)
        };
    } else if s.display == Display::Flex && s.flex_direction == FlexDirection::Column {
        let visible_children: Vec<&StyledNode<'_>> = styled
            .children
            .iter()
            .filter(|c| c.style.display != Display::None && !is_empty_whitespace(c))
            .collect();
        let mut fy = content_y;
        let n = visible_children.len();
        for (idx, child) in visible_children.into_iter().enumerate() {
            let mut child_box = layout_block(child, content_x, fy, content_width, ctx, false);
            let extra_x = (content_width - child_box.rect.width).max(0.0);
            let dx = match s.align_items {
                AlignItems::Center => extra_x * 0.5,
                AlignItems::FlexEnd => extra_x,
                _ => 0.0,
            };
            if dx > 0.0 {
                shift_box(&mut child_box, dx, 0.0);
            }
            fy += child_box.rect.height + child.style.margin.top + child.style.margin.bottom;
            if idx + 1 < n {
                fy += s.gap;
            }
            children_boxes.push(child_box);
        }
        cursor_y = fy;
    } else if s.display == Display::Flex && s.flex_direction == FlexDirection::Row {
        let visible_children: Vec<&StyledNode<'_>> = styled
            .children
            .iter()
            .filter(|c| c.style.display != Display::None && !is_empty_whitespace(c))
            .collect();
        let is_table_row = tag.as_deref() == Some("tr");
        let col_widths = if is_table_row && !visible_children.is_empty() {
            compute_table_row_widths(&visible_children, content_width, s.gap, ctx.fonts)
        } else {
            let total_gap = s.gap * (visible_children.len().saturating_sub(1) as f32);
            let total_grow: f32 = visible_children.iter().map(|c| c.style.flex_grow).sum();
            let mut fixed_sum = 0.0f32;
            let mut auto_count = 0usize;
            for child in &visible_children {
                if let Some(w) = child.style.width {
                    fixed_sum += if child.style.box_sizing_border_box {
                        w
                    } else {
                        w + child.style.padding.left
                            + child.style.padding.right
                            + child.style.border_width.left
                            + child.style.border_width.right
                    };
                } else if let Some(pct) = child.style.width_percent {
                    fixed_sum += (content_width * (pct / 100.0) + child.style.width_calc_px).max(20.0);
                } else if child.style.flex_grow == 0.0 {
                    auto_count += 1;
                }
            }
            let rem = (content_width - total_gap - fixed_sum).max(0.0);
            let default_item_w = if total_grow > 0.0 {
                20.0
            } else {
                (rem / auto_count.max(1) as f32).max(20.0)
            };
            visible_children
                .iter()
                .map(|child| {
                    if let Some(w) = child.style.width {
                        if child.style.box_sizing_border_box {
                            w
                        } else {
                            w + child.style.padding.left
                                + child.style.padding.right
                                + child.style.border_width.left
                                + child.style.border_width.right
                        }
                    } else if let Some(pct) = child.style.width_percent {
                        (content_width * (pct / 100.0) + child.style.width_calc_px).max(20.0)
                    } else if child.style.flex_grow > 0.0 && total_grow > 0.0 {
                        (rem * (child.style.flex_grow / total_grow)).max(20.0)
                    } else {
                        default_item_w
                    }
                })
                .collect()
        };

        // Support multi-line flex-wrap + justify-content + align-items
        let mut rows: Vec<(Vec<LayoutBox>, f32, f32)> = Vec::new();
        let mut row_items: Vec<LayoutBox> = Vec::new();
        let mut fx = content_x;
        let mut row_y = content_y;
        let mut row_h = 0.0f32;

        for (child, child_w) in visible_children.into_iter().zip(col_widths.into_iter()) {
            let est_w = child_w + child.style.margin.left + child.style.margin.right;
            if s.flex_wrap
                && !row_items.is_empty()
                && fx + est_w > content_x + content_width + 0.5
            {
                let used_w = (fx - content_x - s.gap).max(0.0);
                rows.push((std::mem::take(&mut row_items), used_w, row_h));
                row_y += row_h + s.gap;
                fx = content_x;
                row_h = 0.0;
            }
            let child_box = layout_block(child, fx, row_y, child_w, ctx, false);
            let used_w = child_box.rect.width + child.style.margin.left + child.style.margin.right;
            let used_h = child_box.rect.height + child.style.margin.top + child.style.margin.bottom;
            fx += used_w + s.gap;
            row_h = row_h.max(used_h);
            row_items.push(child_box);
        }
        if !row_items.is_empty() {
            let used_w = (fx - content_x - s.gap).max(0.0);
            rows.push((row_items, used_w, row_h));
        }

        let mut total_bottom = content_y;
        for (mut items, used_w, rh) in rows {
            let free_x = (content_width - used_w).max(0.0);
            let count = items.len();
            let (start_dx, extra_gap) = match s.justify_content {
                JustifyContent::Center => (free_x * 0.5, 0.0),
                JustifyContent::FlexEnd => (free_x, 0.0),
                JustifyContent::SpaceBetween if count > 1 => (0.0, free_x / (count - 1) as f32),
                JustifyContent::SpaceAround if count > 0 => {
                    let step = free_x / count as f32;
                    (step * 0.5, step)
                }
                _ => (0.0, 0.0),
            };
            for (i, b) in items.iter_mut().enumerate() {
                let dx = start_dx + extra_gap * i as f32;
                let dy = match s.align_items {
                    AlignItems::Center => ((rh - b.rect.height) * 0.5).max(0.0),
                    AlignItems::FlexEnd => (rh - b.rect.height).max(0.0),
                    _ => 0.0,
                };
                if dx != 0.0 || dy != 0.0 {
                    shift_box(b, dx, dy);
                }
                total_bottom = total_bottom.max(b.rect.y + b.rect.height);
            }
            children_boxes.extend(items);
        }
        cursor_y = total_bottom;
    } else {
        let mut inline_buf: Vec<InlineFragment> = Vec::new();
        if let Some(ref before) = s.before_content {
            inline_buf.push(InlineFragment {
                text: before.clone(),
                style: s.clone(),
                link_href: styled.link_href.clone(),
                hard_break: false,
                preserve_ws: false,
            });
        }
        let is_pre = styled.node.as_element().is_some_and(|e| e.tag == "pre");
        let mut inline_box_x = content_x;
        let mut inline_box_row_h = 0.0f32;

        for child in &styled.children {
            if child.style.display == Display::None {
                continue;
            }
            if is_inline_control(child) {
                if !inline_buf.is_empty() {
                    let h = flush_inline_runs(
                        &inline_buf,
                        content_x,
                        cursor_y,
                        content_width,
                        s.text_align,
                        s.white_space_nowrap,
                        s.text_overflow_ellipsis,
                        ctx.fonts,
                        &mut text_runs,
                    );
                    cursor_y += h;
                    inline_buf.clear();
                    inline_box_x = content_x;
                    inline_box_row_h = 0.0;
                }
                let rem_w = (content_x + content_width - inline_box_x).max(60.0);
                let prev_ctrls = ctx.controls.len();
                let mut child_box = layout_block(child, inline_box_x, cursor_y, rem_w, ctx, false);
                if inline_box_x > content_x && inline_box_x + child_box.rect.width > content_x + content_width {
                    // Wrap to next row (truncate first attempt's control so no duplicate)
                    ctx.controls.truncate(prev_ctrls);
                    cursor_y += inline_box_row_h + 6.0;
                    inline_box_x = content_x;
                    inline_box_row_h = 0.0;
                    child_box = layout_block(child, inline_box_x, cursor_y, content_width, ctx, false);
                }
                let used_w = child_box.rect.width + child.style.margin.left + child.style.margin.right;
                let used_h = child_box.rect.height + child.style.margin.top + child.style.margin.bottom;
                if used_w > 0.0 {
                    let sep = if child.style.display == Display::InlineBlock { 0.0 } else { 8.0 };
                    inline_box_x += used_w + sep;
                    inline_box_row_h = inline_box_row_h.max(used_h);
                }
                children_boxes.push(child_box);
            } else if is_block_level(child) {
                if inline_box_row_h > 0.0 {
                    cursor_y += inline_box_row_h + 6.0;
                    inline_box_x = content_x;
                    inline_box_row_h = 0.0;
                }
                if !inline_buf.is_empty() {
                    let h = flush_inline_runs(
                        &inline_buf,
                        content_x,
                        cursor_y,
                        content_width,
                        s.text_align,
                        s.white_space_nowrap,
                        s.text_overflow_ellipsis,
                        ctx.fonts,
                        &mut text_runs,
                    );
                    cursor_y += h;
                    inline_buf.clear();
                }
                let child_is_li = child.node.as_element().is_some_and(|e| e.tag == "li");
                let out_of_flow = matches!(child.style.position, Position::Absolute | Position::Fixed);
                let child_box = layout_block(child, content_x, cursor_y, content_width, ctx, child_is_li);
                if !out_of_flow {
                    let bottom = child_box.rect.y + child_box.rect.height + child.style.margin.bottom;
                    cursor_y = bottom.max(cursor_y);
                }
                children_boxes.push(child_box);
            } else {
                if inline_box_row_h > 0.0 {
                    cursor_y += inline_box_row_h + 6.0;
                    inline_box_x = content_x;
                    inline_box_row_h = 0.0;
                }
                collect_inline_fragments(child, &mut inline_buf, is_pre);
            }
        }

        if let Some(ref after) = s.after_content {
            inline_buf.push(InlineFragment {
                text: after.clone(),
                style: s.clone(),
                link_href: styled.link_href.clone(),
                hard_break: false,
                preserve_ws: false,
            });
        }
        if inline_box_row_h > 0.0 {
            cursor_y += inline_box_row_h + 4.0;
        }
        if !inline_buf.is_empty() {
            let h = flush_inline_runs(
                &inline_buf,
                content_x,
                cursor_y,
                content_width,
                s.text_align,
                s.white_space_nowrap,
                s.text_overflow_ellipsis,
                ctx.fonts,
                &mut text_runs,
            );
            cursor_y += h;
        }
    }

    ctx.current_form = prev_form;

    let mut content_height = (cursor_y - content_y).max(0.0);
    if let Some(h) = s.height {
        content_height = if s.box_sizing_border_box {
            (h - border.top - border.bottom - pad.top - pad.bottom).max(0.0)
        } else {
            h
        };
    } else if let Some(ar) = s.aspect_ratio {
        if ar > 0.0 && content_width > 0.0 {
            content_height = content_height.max(content_width / ar);
        }
    }
    if let Some(mh) = s.min_height {
        content_height = content_height.max(mh);
    }
    if let Some(mxh) = s.max_height {
        content_height = content_height.min(mxh);
    }

    let total_height = content_height + border.top + border.bottom + pad.top + pad.bottom;

    children_boxes.sort_by_key(|c| c.z_index);

    LayoutBox {
        node_uid: styled.node.uid,
        tag,
        rect: Rect {
            x,
            y,
            width: box_width,
            height: total_height,
        },
        background: s.background,
        background_gradient: s.background_gradient,
        background_image_url: s.background_image_url.clone(),
        box_shadow: s.box_shadow,
        opacity: s.opacity,
        visibility_hidden: s.visibility_hidden,
        border_width: border,
        border_color: s.border_color,
        border_radius: s.border_radius,
        link_href: styled.link_href.clone(),
        is_fixed: s.position == Position::Fixed,
        clip_overflow: s.overflow == Overflow::Hidden,
        z_index: s.z_index,
        text_runs,
        image_src: None,
        svg: None,
        children: children_boxes,
    }
}

fn compute_table_row_widths(
    cells: &[&StyledNode<'_>],
    content_width: f32,
    gap: f32,
    fonts: &FontSet,
) -> Vec<f32> {
    let total_gap = gap * (cells.len().saturating_sub(1) as f32);
    let avail = (content_width - total_gap).max(40.0);

    // Measure intrinsic width of each cell so narrow cells ("1.", "", icons) shrink-to-fit!
    let mut intrinsic: Vec<f32> = Vec::with_capacity(cells.len());
    for cell in cells {
        let extras = cell.style.padding.left
            + cell.style.padding.right
            + cell.style.border_width.left
            + cell.style.border_width.right;
        if let Some(w) = cell.style.width {
            intrinsic.push(w + extras);
        } else {
            let txt = cell.node.text_content();
            let trimmed = txt.trim();
            let has_controls = cell_has_form_control(cell.node);
            if has_controls {
                intrinsic.push(0.0);
            } else if trimmed.is_empty() && cell.children.is_empty() {
                intrinsic.push(24.0 + extras);
            } else if trimmed.len() <= 12 {
                let tw = fonts.measure_text(trimmed, cell.style.font_size, cell.style.bold, false);
                intrinsic.push((tw + extras + 12.0).max(28.0));
            } else {
                // Wide content cell -> mark as flexible (0.0 sentinel)
                intrinsic.push(0.0);
            }
        }
    }

    let fixed_sum: f32 = intrinsic.iter().copied().sum();
    let flex_count = intrinsic.iter().filter(|&&w| w == 0.0).count();

    if flex_count > 0 && fixed_sum < avail * 0.75 {
        let flex_w = ((avail - fixed_sum) / flex_count as f32).max(60.0);
        intrinsic
            .into_iter()
            .map(|w| if w == 0.0 { flex_w } else { w })
            .collect()
    } else if fixed_sum > 0.0 && flex_count == 0 {
        if fixed_sum <= avail {
            intrinsic
        } else {
            let scale = avail / fixed_sum;
            intrinsic.into_iter().map(|w| (w * scale).max(24.0)).collect()
        }
    } else {
        let eq = (avail / cells.len().max(1) as f32).max(30.0);
        vec![eq; cells.len()]
    }
}

fn cell_has_form_control(node: &crate::dom::Node) -> bool {
    if let Some(el) = node.as_element() {
        if matches!(el.tag.as_str(), "input" | "button" | "select" | "textarea" | "form") {
            return true;
        }
    }
    node.children.iter().any(cell_has_form_control)
}

fn is_inline_control(node: &StyledNode<'_>) -> bool {
    node.style.display == Display::InlineBlock
        || node
            .node
            .as_element()
            .is_some_and(|e| matches!(e.tag.as_str(), "input" | "button" | "textarea" | "select"))
}

fn resolve_grid_widths(tracks: &[GridTrack], content_width: f32, gap: f32) -> Vec<f32> {
    if let [GridTrack::AutoFill(min_w)] = tracks {
        let cols = (((content_width + gap) / (min_w + gap)).floor() as usize).clamp(1, 12);
        let total_gap = gap * (cols.saturating_sub(1) as f32);
        let w = ((content_width - total_gap) / cols as f32).max(20.0);
        return vec![w; cols];
    }
    let total_gap = gap * (tracks.len().saturating_sub(1) as f32);
    let avail = (content_width - total_gap).max(20.0);
    let mut fixed_sum = 0.0f32;
    let mut fr_sum = 0.0f32;
    for t in tracks {
        match *t {
            GridTrack::Px(px) => fixed_sum += px,
            GridTrack::Fr(fr) => fr_sum += fr,
            GridTrack::AutoFill(_) => fr_sum += 1.0,
        }
    }
    let rem = (avail - fixed_sum).max(0.0);
    tracks
        .iter()
        .map(|t| match *t {
            GridTrack::Px(px) => px,
            GridTrack::Fr(fr) => {
                if fr_sum > 0.0 {
                    (rem * (fr / fr_sum)).max(20.0)
                } else {
                    20.0
                }
            }
            GridTrack::AutoFill(_) => {
                if fr_sum > 0.0 {
                    (rem * (1.0 / fr_sum)).max(20.0)
                } else {
                    20.0
                }
            }
        })
        .collect()
}

fn empty_box(node_uid: u64, tag: Option<String>, x: f32, y: f32) -> LayoutBox {
    LayoutBox {
        node_uid,
        tag,
        rect: Rect {
            x,
            y,
            width: 0.0,
            height: 0.0,
        },
        background: Color::TRANSPARENT,
        background_gradient: None,
        background_image_url: None,
        box_shadow: None,
        opacity: 1.0,
        visibility_hidden: false,
        border_width: EdgeSizes::default(),
        border_color: Color::TRANSPARENT,
        border_radius: 0.0,
        link_href: None,
        is_fixed: false,
        clip_overflow: false,
        z_index: 0,
        text_runs: Vec::new(),
        image_src: None,
        svg: None,
        children: Vec::new(),
    }
}

fn shift_box(b: &mut LayoutBox, dx: f32, dy: f32) {
    b.rect.x += dx;
    b.rect.y += dy;
    for r in &mut b.text_runs {
        r.x += dx;
        r.y += dy;
    }
    for c in &mut b.children {
        shift_box(c, dx, dy);
    }
}

fn extract_svg_scene(node: &Node, current_color: Color) -> SvgScene {
    let mut vb_x = 0.0f32;
    let mut vb_y = 0.0f32;
    let mut vb_w = 24.0f32;
    let mut vb_h = 24.0f32;
    if let Some(el) = node.as_element() {
        if let Some(vb) = el.attr("viewbox") {
            let nums: Vec<f32> = vb
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter_map(|s| s.parse::<f32>().ok())
                .collect();
            if nums.len() >= 4 {
                vb_x = nums[0];
                vb_y = nums[1];
                vb_w = nums[2].max(1.0);
                vb_h = nums[3].max(1.0);
            }
        } else {
            if let Some(w) = el.attr("width").and_then(|v| v.trim_end_matches("px").parse::<f32>().ok()) {
                vb_w = w.max(1.0);
            }
            if let Some(h) = el.attr("height").and_then(|v| v.trim_end_matches("px").parse::<f32>().ok()) {
                vb_h = h.max(1.0);
            }
        }
    }
    let mut shapes = Vec::new();
    collect_svg_shapes(node, current_color, &mut shapes);
    SvgScene {
        vb_x,
        vb_y,
        vb_w,
        vb_h,
        shapes,
    }
}

fn parse_svg_paint(attr: Option<&str>, current_color: Color, default_fill: bool) -> Option<Color> {
    match attr.map(|s| s.trim()) {
        Some("none") | Some("transparent") => None,
        Some("currentColor") | Some("currentcolor") => Some(current_color),
        Some(val) => parse_color(val).or(if default_fill { Some(current_color) } else { None }),
        None => {
            if default_fill {
                Some(current_color)
            } else {
                None
            }
        }
    }
}

fn collect_svg_shapes(node: &Node, current_color: Color, out: &mut Vec<SvgShape>) {
    if let Some(el) = node.as_element() {
        let sw = el
            .attr("stroke-width")
            .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
            .unwrap_or(1.5);
        match el.tag.as_str() {
            "path" => {
                if let Some(d) = el.attr("d") {
                    out.push(SvgShape::Path {
                        d: d.to_string(),
                        fill: parse_svg_paint(el.attr("fill"), current_color, true),
                        stroke: parse_svg_paint(el.attr("stroke"), current_color, false),
                        stroke_width: sw,
                    });
                }
            }
            "rect" => {
                let x = el.attr("x").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let y = el.attr("y").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let w = el.attr("width").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let h = el.attr("height").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let rx = el.attr("rx").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                out.push(SvgShape::Rect {
                    x,
                    y,
                    w,
                    h,
                    rx,
                    fill: parse_svg_paint(el.attr("fill"), current_color, true),
                    stroke: parse_svg_paint(el.attr("stroke"), current_color, false),
                    stroke_width: sw,
                });
            }
            "circle" => {
                let cx = el.attr("cx").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let cy = el.attr("cy").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let r = el.attr("r").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                out.push(SvgShape::Circle {
                    cx,
                    cy,
                    r,
                    fill: parse_svg_paint(el.attr("fill"), current_color, true),
                    stroke: parse_svg_paint(el.attr("stroke"), current_color, false),
                    stroke_width: sw,
                });
            }
            "line" => {
                let x1 = el.attr("x1").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let y1 = el.attr("y1").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let x2 = el.attr("x2").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let y2 = el.attr("y2").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                out.push(SvgShape::Line {
                    x1,
                    y1,
                    x2,
                    y2,
                    stroke: parse_svg_paint(el.attr("stroke"), current_color, true),
                    stroke_width: sw,
                });
            }
            "polygon" | "polyline" => {
                if let Some(pts_raw) = el.attr("points") {
                    let nums: Vec<f32> = pts_raw
                        .split(|c: char| c.is_ascii_whitespace() || c == ',')
                        .filter_map(|s| s.parse::<f32>().ok())
                        .collect();
                    let points: Vec<(f32, f32)> =
                        nums.chunks_exact(2).map(|c| (c[0], c[1])).collect();
                    if !points.is_empty() {
                        out.push(SvgShape::Polygon {
                            points,
                            closed: el.tag == "polygon",
                            fill: parse_svg_paint(
                                el.attr("fill"),
                                current_color,
                                el.tag == "polygon",
                            ),
                            stroke: parse_svg_paint(el.attr("stroke"), current_color, false),
                            stroke_width: sw,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    for c in &node.children {
        collect_svg_shapes(c, current_color, out);
    }
}

fn is_block_level(node: &StyledNode<'_>) -> bool {
    if matches!(node.node.kind, NodeKind::Text(_)) {
        return false;
    }
    if node
        .node
        .as_element()
        .is_some_and(|e| matches!(e.tag.as_str(), "img" | "svg" | "video" | "canvas" | "input" | "button" | "textarea"))
    {
        return true;
    }
    matches!(node.style.display, Display::Block | Display::Flex | Display::Grid)
}

fn is_empty_whitespace(node: &StyledNode<'_>) -> bool {
    matches!(&node.node.kind, NodeKind::Text(t) if t.trim().is_empty())
}

#[derive(Clone)]
struct InlineFragment {
    text: String,
    style: ComputedStyle,
    link_href: Option<String>,
    hard_break: bool,
    preserve_ws: bool,
}

fn collect_inline_fragments(node: &StyledNode<'_>, out: &mut Vec<InlineFragment>, preserve_ws: bool) {
    if node.style.display == Display::None {
        return;
    }
    match &node.node.kind {
        NodeKind::Text(raw) => {
            if preserve_ws {
                for (i, line) in raw.split('\n').enumerate() {
                    if i > 0 {
                        out.push(InlineFragment {
                            text: String::new(),
                            style: node.style.clone(),
                            link_href: node.link_href.clone(),
                            hard_break: true,
                            preserve_ws: true,
                        });
                    }
                    if !line.is_empty() {
                        out.push(InlineFragment {
                            text: line.to_string(),
                            style: node.style.clone(),
                            link_href: node.link_href.clone(),
                            hard_break: false,
                            preserve_ws: true,
                        });
                    }
                }
            } else {
                let collapsed = apply_text_transform(&collapse_whitespace(raw), node.style.text_transform);
                if !collapsed.is_empty() {
                    out.push(InlineFragment {
                        text: collapsed,
                        style: node.style.clone(),
                        link_href: node.link_href.clone(),
                        hard_break: false,
                        preserve_ws: false,
                    });
                }
            }
        }
        NodeKind::Element(el) if el.tag == "br" => {
            out.push(InlineFragment {
                text: String::new(),
                style: node.style.clone(),
                link_href: node.link_href.clone(),
                hard_break: true,
                preserve_ws: false,
            });
        }
        _ => {
            let pre = preserve_ws || node.node.as_element().is_some_and(|e| e.tag == "pre");
            for c in &node.children {
                collect_inline_fragments(c, out, pre);
            }
        }
    }
}

fn apply_text_transform(s: &str, tf: TextTransform) -> String {
    match tf {
        TextTransform::None => s.to_string(),
        TextTransform::Uppercase => s.to_uppercase(),
        TextTransform::Lowercase => s.to_lowercase(),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(s.len());
            let mut cap_next = true;
            for ch in s.chars() {
                if ch.is_whitespace() {
                    cap_next = true;
                    out.push(ch);
                } else if cap_next {
                    for uc in ch.to_uppercase() {
                        out.push(uc);
                    }
                    cap_next = false;
                } else {
                    out.push(ch);
                }
            }
            out
        }
    }
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn flush_inline_runs(
    fragments: &[InlineFragment],
    start_x: f32,
    start_y: f32,
    max_width: f32,
    align: TextAlign,
    nowrap: bool,
    ellipsis: bool,
    fonts: &FontSet,
    out_runs: &mut Vec<TextRun>,
) -> f32 {
    let mut lines: Vec<(Vec<TextRun>, f32, f32)> = Vec::new();
    let mut cur_runs: Vec<TextRun> = Vec::new();
    let mut cur_x = 0.0f32;
    let mut cur_h = 0.0f32;

    for frag in fragments {
        let line_h = frag.style.font_size * frag.style.line_height;
        if frag.hard_break {
            lines.push((std::mem::take(&mut cur_runs), cur_x, cur_h.max(line_h)));
            cur_x = 0.0;
            cur_h = 0.0;
            continue;
        }

        if frag.preserve_ws {
            let w = fonts.measure_text(
                &frag.text,
                frag.style.font_size,
                frag.style.bold,
                frag.style.monospace,
            );
            cur_runs.push(TextRun {
                text: frag.text.clone(),
                x: cur_x,
                y: 0.0,
                width: w,
                height: line_h,
                font_size: frag.style.font_size,
                bold: frag.style.bold,
                monospace: frag.style.monospace,
                underline: frag.style.underline,
                color: frag.style.color,
                background: frag.style.background,
                link_href: frag.link_href.clone(),
            });
            cur_x += w;
            cur_h = cur_h.max(line_h);
            continue;
        }

        let words = split_keeping_spaces(&frag.text);
        for word in words {
            if cur_x == 0.0 && word.trim().is_empty() {
                continue;
            }
            let w = fonts.measure_text(
                word,
                frag.style.font_size,
                frag.style.bold,
                frag.style.monospace,
            );
            if !nowrap && cur_x > 0.0 && cur_x + w > max_width {
                lines.push((std::mem::take(&mut cur_runs), cur_x, cur_h.max(line_h)));
                cur_x = 0.0;
                cur_h = 0.0;
                if word.trim().is_empty() {
                    continue;
                }
            } else if nowrap && ellipsis && cur_x + w > max_width {
                let ell_w = fonts.measure_text("…", frag.style.font_size, frag.style.bold, frag.style.monospace);
                if cur_x + ell_w <= max_width {
                    cur_runs.push(TextRun {
                        text: "…".to_string(),
                        x: cur_x,
                        y: 0.0,
                        width: ell_w,
                        height: line_h,
                        font_size: frag.style.font_size,
                        bold: frag.style.bold,
                        monospace: frag.style.monospace,
                        underline: frag.style.underline,
                        color: frag.style.color,
                        background: frag.style.background,
                        link_href: frag.link_href.clone(),
                    });
                    cur_x += ell_w;
                    cur_h = cur_h.max(line_h);
                }
                break;
            }
            cur_runs.push(TextRun {
                text: word.to_string(),
                x: cur_x,
                y: 0.0,
                width: w,
                height: line_h,
                font_size: frag.style.font_size,
                bold: frag.style.bold,
                monospace: frag.style.monospace,
                underline: frag.style.underline,
                color: frag.style.color,
                background: frag.style.background,
                link_href: frag.link_href.clone(),
            });
            cur_x += w;
            cur_h = cur_h.max(line_h);
        }
    }

    if !cur_runs.is_empty() {
        lines.push((cur_runs, cur_x, cur_h));
    }

    let mut y = start_y;
    for (mut runs, line_w, line_h) in lines {
        let x_offset = match align {
            TextAlign::Center => ((max_width - line_w) * 0.5).max(0.0),
            TextAlign::Right => (max_width - line_w).max(0.0),
            TextAlign::Left => 0.0,
        };
        for r in &mut runs {
            r.x += start_x + x_offset;
            r.y = y;
        }
        out_runs.extend(runs);
        y += line_h;
    }

    y - start_y
}

fn split_keeping_spaces(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_space = false;
    for (i, ch) in s.char_indices() {
        let is_sp = ch == ' ';
        if i > start && is_sp != in_space {
            parts.push(&s[start..i]);
            start = i;
        }
        in_space = is_sp;
    }
    if start < s.len() {
        parts.push(&s[start..]);
    }
    parts
}

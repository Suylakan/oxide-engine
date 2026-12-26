use std::collections::HashMap;

use tiny_skia::{
    Color as SkColor, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint,
    PathBuilder, Pixmap, PixmapPaint, Point, Rect as SkRect, SpreadMode, Stroke, Transform,
};

use crate::css::Color;
use crate::fonts::FontSet;
use crate::js::vm::CanvasState;
use crate::layout::{
    ControlKind, DecodedImage, FormControl, LayoutBox, LayoutTree, SvgScene, SvgShape, TextRun,
};

pub fn fill_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    if color.a == 0 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(rect) = SkRect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(SkColor::from_rgba8(color.r, color.g, color.b, color.a));
    paint.anti_alias = false;
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

pub fn fill_rounded_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Color,
) {
    if color.a == 0 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    if r < 0.5 {
        fill_rect(pixmap, x, y, w, h, color);
        return;
    }
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(SkColor::from_rgba8(color.r, color.g, color.b, color.a));
    paint.anti_alias = true;
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

pub fn stroke_rounded_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    stroke_w: f32,
    color: Color,
) {
    if color.a == 0 || w <= 0.0 || h <= 0.0 || stroke_w <= 0.0 {
        return;
    }
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(SkColor::from_rgba8(color.r, color.g, color.b, color.a));
    paint.anti_alias = true;
    let stroke = Stroke {
        width: stroke_w,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let k = 0.5522848 * r;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn stroke_icon_path(pixmap: &mut Pixmap, path: &tiny_skia::Path, width: f32, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(SkColor::from_rgba8(color.r, color.g, color.b, color.a));
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

/// Crisp vector toolbar & window control icons (no missing Unicode glyphs!).
pub fn draw_icon_back(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 5.5 * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx + r, cy);
    pb.line_to(cx - r, cy);
    pb.move_to(cx - 0.5 * s, cy - r * 0.85);
    pb.line_to(cx - r, cy);
    pb.line_to(cx - 0.5 * s, cy + r * 0.85);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.7 * s, color);
    }
}

pub fn draw_icon_forward(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 5.5 * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy);
    pb.line_to(cx + r, cy);
    pb.move_to(cx + 0.5 * s, cy - r * 0.85);
    pb.line_to(cx + r, cy);
    pb.line_to(cx + 0.5 * s, cy + r * 0.85);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.7 * s, color);
    }
}

pub fn draw_icon_reload(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 5.4 * s;
    let mut pb = PathBuilder::new();
    // 280-degree arc approximated cleanly with 16 segments
    let steps = 16;
    let start_a: f32 = -0.35;
    let end_a: f32 = 4.65;
    for i in 0..=steps {
        let a = start_a + (end_a - start_a) * (i as f32 / steps as f32);
        let px = cx + r * a.cos();
        let py = cy + r * a.sin();
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    // Arrowhead near top-right
    let ax = cx + r * start_a.cos();
    let ay = cy + r * start_a.sin();
    pb.move_to(ax - 3.6 * s, ay - 0.8 * s);
    pb.line_to(ax, ay);
    pb.line_to(ax + 0.6 * s, ay - 3.6 * s);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.65 * s, color);
    }
}

pub fn draw_icon_home(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let mut pb = PathBuilder::new();
    // Roof
    pb.move_to(cx - 6.2 * s, cy - 0.2 * s);
    pb.line_to(cx, cy - 5.8 * s);
    pb.line_to(cx + 6.2 * s, cy - 0.2 * s);
    // Walls & floor
    pb.move_to(cx - 4.4 * s, cy - 1.5 * s);
    pb.line_to(cx - 4.4 * s, cy + 5.2 * s);
    pb.line_to(cx + 4.4 * s, cy + 5.2 * s);
    pb.line_to(cx + 4.4 * s, cy - 1.5 * s);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.6 * s, color);
    }
}

pub fn draw_icon_plus(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 4.8 * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy);
    pb.line_to(cx + r, cy);
    pb.move_to(cx, cy - r);
    pb.line_to(cx, cy + r);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.6 * s, color);
    }
}

pub fn draw_icon_close(pixmap: &mut Pixmap, cx: f32, cy: f32, r_logical: f32, s: f32, color: Color) {
    let r = r_logical * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy - r);
    pb.line_to(cx + r, cy + r);
    pb.move_to(cx + r, cy - r);
    pb.line_to(cx - r, cy + r);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.5 * s, color);
    }
}

pub fn draw_icon_minimize(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 5.0 * s;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy + 0.5 * s);
    pb.line_to(cx + r, cy + 0.5 * s);
    if let Some(p) = pb.finish() {
        stroke_icon_path(pixmap, &p, 1.5 * s, color);
    }
}

pub fn draw_icon_maximize(pixmap: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let r = 4.5 * s;
    stroke_rounded_rect(pixmap, cx - r, cy - r, r * 2.0, r * 2.0, 1.0 * s, 1.4 * s, color);
}

pub fn draw_text(
    pixmap: &mut Pixmap,
    fonts: &FontSet,
    text: &str,
    x: f32,
    y: f32,
    size: f32,
    bold: bool,
    mono: bool,
    color: Color,
    clip_y_min: i32,
    clip_y_max: i32,
    clip_x_max: i32,
) {
    if color.a == 0 || text.is_empty() {
        return;
    }
    let baseline = y + size * 0.85;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();

    let mut pen_x = x;
    for ch in text.chars() {
        let cached = fonts.rasterize_cached(ch, size, bold, mono);
        let metrics = cached.metrics;
        let bitmap = &cached.bitmap;
        let gx = (pen_x + metrics.xmin as f32).round() as i32;
        let gy = (baseline - metrics.height as f32 - metrics.ymin as f32).round() as i32;

        if gx < clip_x_max && gx + metrics.width as i32 > 0 {
            for row in 0..metrics.height {
                let py = gy + row as i32;
                if py < clip_y_min || py >= clip_y_max || py < 0 || py >= ph {
                    continue;
                }
                for col in 0..metrics.width {
                    let px = gx + col as i32;
                    if px < 0 || px >= pw || px >= clip_x_max {
                        continue;
                    }
                    let cov = bitmap[row * metrics.width + col];
                    if cov == 0 {
                        continue;
                    }
                    let alpha = (cov as u32 * color.a as u32) / 255;
                    if alpha == 0 {
                        continue;
                    }
                    let idx = ((py * pw + px) * 4) as usize;
                    let inv = 255 - alpha;
                    let sr = (color.r as u32 * alpha) / 255;
                    let sg = (color.g as u32 * alpha) / 255;
                    let sb = (color.b as u32 * alpha) / 255;
                    data[idx] = (sr + (data[idx] as u32 * inv) / 255).min(255) as u8;
                    data[idx + 1] = (sg + (data[idx + 1] as u32 * inv) / 255).min(255) as u8;
                    data[idx + 2] = (sb + (data[idx + 2] as u32 * inv) / 255).min(255) as u8;
                    data[idx + 3] = (alpha + (data[idx + 3] as u32 * inv) / 255).min(255) as u8;
                }
            }
        }
        pen_x += metrics.advance_width;
        if pen_x > clip_x_max as f32 {
            break;
        }
    }
}

pub fn paint_layout(
    pixmap: &mut Pixmap,
    tree: &LayoutTree,
    fonts: &FontSet,
    images: &HashMap<String, DecodedImage>,
    canvases: &HashMap<u64, CanvasState>,
    input_values: &HashMap<usize, String>,
    focused_control: Option<usize>,
    viewport_y_logical: f32,
    viewport_h_logical: f32,
    scroll_y_logical: f32,
    scale: f32,
) {
    let vp_y_px = viewport_y_logical * scale;
    let vp_h_px = viewport_h_logical * scale;
    let clip_top = vp_y_px.round() as i32;
    let clip_bottom = (vp_y_px + vp_h_px).round() as i32;
    let clip_right = pixmap.width() as i32;

    // CSS canvas background propagation: prefer <body> background, then <html>, else white
    let page_bg = find_page_background(&tree.root).unwrap_or(Color::WHITE);
    fill_rect(
        pixmap,
        0.0,
        vp_y_px,
        pixmap.width() as f32,
        vp_h_px,
        page_bg,
    );

    let y_offset_logical = viewport_y_logical - scroll_y_logical;
    paint_box(
        pixmap,
        &tree.root,
        fonts,
        images,
        canvases,
        viewport_y_logical,
        y_offset_logical,
        scale,
        clip_top,
        clip_bottom,
        clip_right,
    );

    // Paint interactive form controls on top of their boxes
    for ctrl in &tree.controls {
        paint_form_control(
            pixmap,
            ctrl,
            fonts,
            input_values,
            focused_control == Some(ctrl.id),
            y_offset_logical,
            scale,
            clip_top,
            clip_bottom,
            clip_right,
        );
    }
}

fn find_page_background(root: &LayoutBox) -> Option<Color> {
    if let Some(body_bg) = find_tag_background(root, "body") {
        return Some(body_bg);
    }
    if let Some(html_bg) = find_tag_background(root, "html") {
        return Some(html_bg);
    }
    if root.background.a > 0 {
        return Some(root.background);
    }
    None
}

fn find_tag_background(b: &LayoutBox, target: &str) -> Option<Color> {
    if b.tag.as_deref() == Some(target) && b.background.a > 0 {
        return Some(b.background);
    }
    for c in &b.children {
        if let Some(col) = find_tag_background(c, target) {
            return Some(col);
        }
    }
    None
}

fn paint_box(
    pixmap: &mut Pixmap,
    b: &LayoutBox,
    fonts: &FontSet,
    images: &HashMap<String, DecodedImage>,
    canvases: &HashMap<u64, CanvasState>,
    viewport_y_logical: f32,
    y_offset_logical: f32,
    scale: f32,
    clip_top: i32,
    clip_bottom: i32,
    clip_right: i32,
) {
    let eff_y_offset = if b.is_fixed {
        viewport_y_logical
    } else {
        y_offset_logical
    };
    let x = b.rect.x * scale;
    let y = (b.rect.y + eff_y_offset) * scale;
    let w = b.rect.width * scale;
    let h = b.rect.height * scale;
    let bottom = y + h;

    let child_clip_top = if b.clip_overflow {
        clip_top.max(y.round() as i32)
    } else {
        clip_top
    };
    let child_clip_bottom = if b.clip_overflow {
        clip_bottom.min(bottom.round() as i32)
    } else {
        clip_bottom
    };
    let child_clip_right = if b.clip_overflow {
        clip_right.min((x + w).round() as i32)
    } else {
        clip_right
    };

    if b.children.is_empty() && (bottom < clip_top as f32 || y > clip_bottom as f32) {
        return;
    }

    let apply_opacity = |c: Color| -> Color {
        if b.opacity >= 0.999 {
            c
        } else {
            Color::rgba(c.r, c.g, c.b, (c.a as f32 * b.opacity).round() as u8)
        }
    };

    if !b.visibility_hidden && b.opacity > 0.001 {
        if let Some(sh) = b.box_shadow {
            if bottom >= clip_top as f32 && y <= clip_bottom as f32 {
                let sx = x + sh.offset_x * scale;
                let sy = y + sh.offset_y * scale;
                let rad = (b.border_radius + sh.blur * 0.35) * scale;
                let col = apply_opacity(sh.color);
                fill_rounded_rect(pixmap, sx, sy, w, h, rad, col);
            }
        }

        if let Some((c0, c1)) = b.background_gradient {
            if bottom >= clip_top as f32 && y <= clip_bottom as f32 && w > 0.5 && h > 0.5 {
                let g0 = apply_opacity(c0);
                let g1 = apply_opacity(c1);
                if let Some(shader) = LinearGradient::new(
                    Point::from_xy(x, y),
                    Point::from_xy(x, y + h),
                    vec![
                        GradientStop::new(0.0, SkColor::from_rgba8(g0.r, g0.g, g0.b, g0.a)),
                        GradientStop::new(1.0, SkColor::from_rgba8(g1.r, g1.g, g1.b, g1.a)),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ) {
                    let mut paint = Paint {
                        shader,
                        anti_alias: true,
                        ..Default::default()
                    };
                    let rad = b.border_radius * scale;
                    if rad > 0.5 && y >= clip_top as f32 && bottom <= clip_bottom as f32 {
                        if let Some(path) = rounded_rect_path(x, y, w, h, rad.min(w * 0.5).min(h * 0.5)) {
                            pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
                        }
                    } else if let Some(r) = SkRect::from_xywh(
                        x,
                        y.max(clip_top as f32),
                        w,
                        (bottom.min(clip_bottom as f32) - y.max(clip_top as f32)).max(0.0),
                    ) {
                        paint.anti_alias = false;
                        pixmap.fill_rect(r, &paint, Transform::identity(), None);
                    }
                }
            }
        } else if b.background.a > 0 && bottom >= clip_top as f32 && y <= clip_bottom as f32 {
            let bg = apply_opacity(b.background);
            let clamped_y = y.max(clip_top as f32);
            let clamped_b = bottom.min(clip_bottom as f32);
            let rad = b.border_radius * scale;
            if rad > 0.5 && y >= clip_top as f32 && bottom <= clip_bottom as f32 {
                fill_rounded_rect(pixmap, x, y, w, h, rad, bg);
            } else {
                fill_rect(pixmap, x, clamped_y, w, clamped_b - clamped_y, bg);
            }
        }

        if b.border_color.a > 0 && bottom >= clip_top as f32 && y <= clip_bottom as f32 {
            let bc = apply_opacity(b.border_color);
            let bw = b.border_width;
            if bw.top > 0.0 && bw.top == bw.right && bw.top == bw.bottom && bw.top == bw.left {
                if y >= clip_top as f32 && bottom <= clip_bottom as f32 {
                    let sw = bw.top * scale;
                    stroke_rounded_rect(
                        pixmap,
                        x + sw * 0.5,
                        y + sw * 0.5,
                        (w - sw).max(0.0),
                        (h - sw).max(0.0),
                        b.border_radius * scale,
                        sw,
                        bc,
                    );
                }
            } else {
                if bw.top > 0.0 && y >= clip_top as f32 && y <= clip_bottom as f32 {
                    fill_rect(pixmap, x, y, w, bw.top * scale, bc);
                }
                if bw.right > 0.0 {
                    let cy = y.max(clip_top as f32);
                    let cb = bottom.min(clip_bottom as f32);
                    let rw = bw.right * scale;
                    fill_rect(pixmap, x + w - rw, cy, rw, (cb - cy).max(0.0), bc);
                }
                if bw.left > 0.0 {
                    let cy = y.max(clip_top as f32);
                    let cb = bottom.min(clip_bottom as f32);
                    fill_rect(pixmap, x, cy, bw.left * scale, (cb - cy).max(0.0), bc);
                }
                if bw.bottom > 0.0 && bottom >= clip_top as f32 && bottom <= clip_bottom as f32 {
                    let bh = bw.bottom * scale;
                    fill_rect(pixmap, x, bottom - bh, w, bh, bc);
                }
            }
        }

        if let Some(bg_url) = &b.background_image_url {
            if bottom >= clip_top as f32 && y <= clip_bottom as f32 {
                if let Some(img) = images.get(bg_url) {
                    if let Some(img_pm) =
                        tiny_skia::PixmapRef::from_bytes(&img.rgba_premul, img.width, img.height)
                    {
                        let sx = w / img.width.max(1) as f32;
                        let sy = h / img.height.max(1) as f32;
                        let transform = Transform::from_scale(sx, sy).post_translate(x, y);
                        pixmap.draw_pixmap(0, 0, img_pm, &PixmapPaint::default(), transform, None);
                    }
                }
            }
        }

        if let Some(src) = &b.image_src {
            if bottom >= clip_top as f32 && y <= clip_bottom as f32 {
                if let Some(img) = images.get(src) {
                    if let Some(img_pm) =
                        tiny_skia::PixmapRef::from_bytes(&img.rgba_premul, img.width, img.height)
                    {
                        let sx = w / img.width.max(1) as f32;
                        let sy = h / img.height.max(1) as f32;
                        let transform = Transform::from_scale(sx, sy).post_translate(x, y);
                        pixmap.draw_pixmap(0, 0, img_pm, &PixmapPaint::default(), transform, None);
                    }
                } else {
                    let cy = y.max(clip_top as f32);
                    let cb = bottom.min(clip_bottom as f32);
                    fill_rect(pixmap, x, cy, w, (cb - cy).max(0.0), Color::rgb(229, 231, 235));
                }
            }
        }

        if let Some(scene) = &b.svg {
            if bottom >= clip_top as f32 && y <= clip_bottom as f32 && w > 0.5 && h > 0.5 {
                paint_svg_scene(pixmap, scene, x, y, w, h, b.opacity);
            }
        }

        if b.tag.as_deref() == Some("canvas")
            && bottom >= clip_top as f32
            && y <= clip_bottom as f32
            && w > 0.5
            && h > 0.5
        {
            if let Some(cs) = canvases.get(&b.node_uid) {
                let sx = w / cs.pixmap.width().max(1) as f32;
                let sy = h / cs.pixmap.height().max(1) as f32;
                let transform = Transform::from_scale(sx, sy).post_translate(x, y);
                pixmap.draw_pixmap(
                    0,
                    0,
                    cs.pixmap.as_ref(),
                    &PixmapPaint::default(),
                    transform,
                    None,
                );
            }
        }

        if b.tag.as_deref() == Some("video")
            && bottom >= clip_top as f32
            && y <= clip_bottom as f32
            && w > 40.0
            && h > 40.0
        {
            // Draw crisp centered play button icon on <video> container
            let cx = x + w * 0.5;
            let cy = y + h * 0.5;
            let r = (w.min(h) * 0.14).clamp(14.0 * scale, 34.0 * scale);
            fill_rounded_rect(
                pixmap,
                cx - r,
                cy - r,
                r * 2.0,
                r * 2.0,
                r,
                Color::rgba(249, 115, 22, 220),
            );
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.3, cy - r * 0.45);
            pb.line_to(cx + r * 0.5, cy);
            pb.line_to(cx - r * 0.3, cy + r * 0.45);
            pb.close();
            if let Some(p) = pb.finish() {
                let mut paint = Paint::default();
                paint.set_color(SkColor::WHITE);
                paint.anti_alias = true;
                pixmap.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }

        for run in &b.text_runs {
            paint_text_run(
                pixmap,
                run,
                fonts,
                eff_y_offset,
                scale,
                child_clip_top,
                child_clip_bottom,
                child_clip_right,
            );
        }
    }

    for child in &b.children {
        paint_box(
            pixmap,
            child,
            fonts,
            images,
            canvases,
            viewport_y_logical,
            eff_y_offset,
            scale,
            child_clip_top,
            child_clip_bottom,
            child_clip_right,
        );
    }
}

fn paint_form_control(
    pixmap: &mut Pixmap,
    ctrl: &FormControl,
    fonts: &FontSet,
    input_values: &HashMap<usize, String>,
    focused: bool,
    y_offset_logical: f32,
    scale: f32,
    clip_top: i32,
    clip_bottom: i32,
    clip_right: i32,
) {
    if matches!(ctrl.kind, ControlKind::HiddenInput { .. }) {
        return;
    }
    let x = ctrl.rect.x * scale;
    let y = (ctrl.rect.y + y_offset_logical) * scale;
    let w = ctrl.rect.width * scale;
    let h = ctrl.rect.height * scale;
    if y + h < clip_top as f32 || y > clip_bottom as f32 {
        return;
    }
    let rad = ctrl.border_radius * scale;
    fill_rounded_rect(pixmap, x, y, w, h, rad, ctrl.background);
    let border_col = if focused {
        Color::rgb(249, 115, 22)
    } else {
        ctrl.border_color
    };
    stroke_rounded_rect(
        pixmap,
        x + 0.5 * scale,
        y + 0.5 * scale,
        (w - scale).max(0.0),
        (h - scale).max(0.0),
        rad,
        if focused { 1.8 * scale } else { 1.0 * scale },
        border_col,
    );

    let font_px = ctrl.font_size * scale;
    let text_y = y + (h - font_px * 1.15) * 0.5;

    match &ctrl.kind {
        ControlKind::TextInput {
            default_value,
            placeholder,
            is_password,
            ..
        } => {
            let val = input_values
                .get(&ctrl.id)
                .map(|s| s.as_str())
                .unwrap_or(default_value.as_str());
            let (display, color) = if val.is_empty() {
                (placeholder.clone(), Color::rgb(148, 163, 184))
            } else if *is_password {
                ("•".repeat(val.chars().count()), ctrl.color)
            } else {
                (val.to_string(), ctrl.color)
            };
            let pad_x = 10.0 * scale;
            draw_text(
                pixmap,
                fonts,
                &display,
                x + pad_x,
                text_y,
                font_px,
                false,
                false,
                color,
                clip_top.max(y as i32),
                clip_bottom.min((y + h) as i32),
                clip_right.min((x + w - pad_x) as i32),
            );
            if focused {
                let measured = if val.is_empty() {
                    0.0
                } else {
                    fonts.measure_text(&display, font_px, false, false)
                };
                let caret_x = x + pad_x + measured;
                if caret_x < x + w - 6.0 * scale {
                    fill_rect(
                        pixmap,
                        caret_x,
                        y + 6.0 * scale,
                        1.6 * scale,
                        (h - 12.0 * scale).max(4.0),
                        Color::rgb(249, 115, 22),
                    );
                }
            }
        }
        ControlKind::SubmitButton { label, .. } => {
            let tw = fonts.measure_text(label, font_px, true, false);
            let tx = x + ((w - tw) * 0.5).max(4.0 * scale);
            draw_text(
                pixmap,
                fonts,
                label,
                tx,
                text_y,
                font_px,
                true,
                false,
                ctrl.color,
                clip_top.max(y as i32),
                clip_bottom.min((y + h) as i32),
                clip_right.min((x + w - 4.0 * scale) as i32),
            );
        }
        ControlKind::HiddenInput { .. } => {}
    }
}

fn paint_text_run(
    pixmap: &mut Pixmap,
    run: &TextRun,
    fonts: &FontSet,
    y_offset_logical: f32,
    scale: f32,
    clip_top: i32,
    clip_bottom: i32,
    clip_right: i32,
) {
    let x = run.x * scale;
    let y = (run.y + y_offset_logical) * scale;
    let w = run.width * scale;
    let h = run.height * scale;
    if y + h < clip_top as f32 || y > clip_bottom as f32 {
        return;
    }
    if run.background.a > 0 {
        let cy = y.max(clip_top as f32);
        let cb = (y + h).min(clip_bottom as f32);
        fill_rect(pixmap, x, cy, w, (cb - cy).max(0.0), run.background);
    }
    let font_px = run.font_size * scale;
    draw_text(
        pixmap,
        fonts,
        &run.text,
        x,
        y,
        font_px,
        run.bold,
        run.monospace,
        run.color,
        clip_top,
        clip_bottom,
        clip_right,
    );
    if run.underline {
        let uy = y + font_px * 0.98;
        if uy >= clip_top as f32 && uy <= clip_bottom as f32 {
            fill_rect(pixmap, x, uy, w, (1.0 * scale).max(1.0), run.color);
        }
    }
}

fn paint_svg_scene(
    pixmap: &mut Pixmap,
    scene: &SvgScene,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    opacity: f32,
) {
    let sx = w / scene.vb_w.max(1.0);
    let sy = h / scene.vb_h.max(1.0);
    let transform = Transform::from_translate(-scene.vb_x, -scene.vb_y)
        .post_scale(sx, sy)
        .post_translate(x, y);

    let scale_alpha = |c: Color| -> SkColor {
        let a = (c.a as f32 * opacity).round().clamp(0.0, 255.0) as u8;
        SkColor::from_rgba8(c.r, c.g, c.b, a)
    };

    for shape in &scene.shapes {
        let (path_opt, fill, stroke, sw) = match shape {
            SvgShape::Path {
                d,
                fill,
                stroke,
                stroke_width,
            } => (parse_svg_path_d(d), *fill, *stroke, *stroke_width),
            SvgShape::Rect {
                x: rx0,
                y: ry0,
                w: rw,
                h: rh,
                rx,
                fill,
                stroke,
                stroke_width,
            } => {
                let p = if *rx > 0.1 {
                    rounded_rect_path(*rx0, *ry0, *rw, *rh, *rx)
                } else {
                    SkRect::from_xywh(*rx0, *ry0, *rw, *rh).map(PathBuilder::from_rect)
                };
                (p, *fill, *stroke, *stroke_width)
            }
            SvgShape::Circle {
                cx,
                cy,
                r,
                fill,
                stroke,
                stroke_width,
            } => (PathBuilder::from_circle(*cx, *cy, *r), *fill, *stroke, *stroke_width),
            SvgShape::Line {
                x1,
                y1,
                x2,
                y2,
                stroke,
                stroke_width,
            } => {
                let mut pb = PathBuilder::new();
                pb.move_to(*x1, *y1);
                pb.line_to(*x2, *y2);
                (pb.finish(), None, *stroke, *stroke_width)
            }
            SvgShape::Polygon {
                points,
                closed,
                fill,
                stroke,
                stroke_width,
            } => {
                let mut pb = PathBuilder::new();
                for (i, &(px, py)) in points.iter().enumerate() {
                    if i == 0 {
                        pb.move_to(px, py);
                    } else {
                        pb.line_to(px, py);
                    }
                }
                if *closed {
                    pb.close();
                }
                (pb.finish(), *fill, *stroke, *stroke_width)
            }
        };

        let Some(path) = path_opt else {
            continue;
        };
        if let Some(fc) = fill {
            let mut paint = Paint::default();
            paint.set_color(scale_alpha(fc));
            paint.anti_alias = true;
            pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
        }
        if let Some(sc) = stroke {
            let mut paint = Paint::default();
            paint.set_color(scale_alpha(sc));
            paint.anti_alias = true;
            let st = Stroke {
                width: sw.max(0.5),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            pixmap.stroke_path(&path, &paint, &st, transform, None);
        }
    }
}

/// Pure-Rust SVG `d="..."` path parser supporting M/m, L/l, H/h, V/v, C/c, Q/q, Z/z.
fn parse_svg_path_d(d: &str) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let bytes = d.as_bytes();
    let mut i = 0;
    let mut cx = 0.0f32;
    let mut cy = 0.0f32;
    let mut sx = 0.0f32;
    let mut sy = 0.0f32;
    let mut cmd = b' ';

    let skip_sep = |pos: &mut usize| {
        while *pos < bytes.len()
            && (bytes[*pos].is_ascii_whitespace() || bytes[*pos] == b',')
        {
            *pos += 1;
        }
    };

    let read_num = |pos: &mut usize| -> Option<f32> {
        skip_sep(pos);
        if *pos >= bytes.len() {
            return None;
        }
        let start = *pos;
        if matches!(bytes[*pos], b'+' | b'-') {
            *pos += 1;
        }
        let mut seen_dot = false;
        while *pos < bytes.len() {
            let b = bytes[*pos];
            if b.is_ascii_digit() {
                *pos += 1;
            } else if b == b'.' && !seen_dot {
                seen_dot = true;
                *pos += 1;
            } else {
                break;
            }
        }
        if *pos == start {
            return None;
        }
        d[start..*pos].parse::<f32>().ok()
    };

    while i < bytes.len() {
        skip_sep(&mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_alphabetic() {
            cmd = bytes[i];
            i += 1;
        }
        match cmd {
            b'M' | b'm' => {
                let (Some(x), Some(y)) = (read_num(&mut i), read_num(&mut i)) else {
                    break;
                };
                if cmd == b'm' {
                    cx += x;
                    cy += y;
                    cmd = b'l';
                } else {
                    cx = x;
                    cy = y;
                    cmd = b'L';
                }
                sx = cx;
                sy = cy;
                pb.move_to(cx, cy);
            }
            b'L' | b'l' => {
                let (Some(x), Some(y)) = (read_num(&mut i), read_num(&mut i)) else {
                    break;
                };
                if cmd == b'l' {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                pb.line_to(cx, cy);
            }
            b'H' | b'h' => {
                let Some(x) = read_num(&mut i) else { break };
                cx = if cmd == b'h' { cx + x } else { x };
                pb.line_to(cx, cy);
            }
            b'V' | b'v' => {
                let Some(y) = read_num(&mut i) else { break };
                cy = if cmd == b'v' { cy + y } else { y };
                pb.line_to(cx, cy);
            }
            b'C' | b'c' => {
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                ) else {
                    break;
                };
                if cmd == b'c' {
                    pb.cubic_to(cx + x1, cy + y1, cx + x2, cy + y2, cx + x, cy + y);
                    cx += x;
                    cy += y;
                } else {
                    pb.cubic_to(x1, y1, x2, y2, x, y);
                    cx = x;
                    cy = y;
                }
            }
            b'Q' | b'q' => {
                let (Some(x1), Some(y1), Some(x), Some(y)) = (
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                ) else {
                    break;
                };
                if cmd == b'q' {
                    pb.quad_to(cx + x1, cy + y1, cx + x, cy + y);
                    cx += x;
                    cy += y;
                } else {
                    pb.quad_to(x1, y1, x, y);
                    cx = x;
                    cy = y;
                }
            }
            b'Z' | b'z' => {
                pb.close();
                cx = sx;
                cy = sy;
                cmd = b' ';
            }
            _ => {
                i += 1;
            }
        }
    }
    pb.finish()
}

pub fn blit_to_softbuffer(pixmap: &Pixmap, dst: &mut [u32]) {
    let src = pixmap.data();
    for (i, out) in dst.iter_mut().enumerate() {
        let idx = i * 4;
        if idx + 2 < src.len() {
            let r = src[idx] as u32;
            let g = src[idx + 1] as u32;
            let b = src[idx + 2] as u32;
            *out = (r << 16) | (g << 8) | b;
        }
    }
}

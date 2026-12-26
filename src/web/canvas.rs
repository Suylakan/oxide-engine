//! Canvas 2D natives, drawn with the same rasterizer as the page.

use super::node::{def, node_of, str_arg};
use super::*;
use crate::css::{Color, LenCtx, parse_color, split_ws};

use crate::style::{FontSpec, Len, parse_len};
use tiny_skia::*;

fn canvas(w: &mut Web, n: NodeId) -> Option<&mut Pixmap> {
    // Frames keep their pixels in the same place; those are not for scripts.
    if w.doc.dom.tag(n) != "canvas" {
        return None;
    }
    let size = |k: &str, d: u32| w.doc.dom.attr(n, k).and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(d).min(8192);
    let (cw, ch) = (size("width", 300), size("height", 150));
    if !w.doc.canvases.get(&n).is_some_and(|p| p.width() == cw && p.height() == ch) {
        w.doc.canvases.insert(n, Pixmap::new(cw, ch)?);
        w.soils.remove(&n);
    }
    w.repaint = true;
    w.doc.canvases.get_mut(&n)
}
fn el(a: &[Value]) -> NodeId {
    node_of(&arg(a, 0)).unwrap_or(DOCUMENT)
}
fn floats(vm: &mut Vm, v: &Value) -> R<Vec<f32>> {
    if v.is_nullish() {
        return Ok(vec![]);
    }
    vm.list_of(v)?.iter().map(|x| vm.to_number(x).map(|n| n as f32)).collect()
}
fn matrix(m: &[f32]) -> Transform {
    if m.len() == 6 { Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5]) } else { Transform::identity() }
}

/// Paths arrive as flat lists: an opcode followed by its coordinates.
fn build(p: &[f32]) -> Option<Path> {
    let mut b = PathBuilder::new();
    let mut i = 0;
    while i < p.len() {
        let n = [2, 2, 4, 6, 0][(p[i] as usize).min(4)];
        let a = p.get(i + 1..i + 1 + n)?;
        if a.iter().all(|v| v.is_finite()) {
            match p[i] as u32 {
                0 => b.move_to(a[0], a[1]),
                1 => b.line_to(a[0], a[1]),
                2 => b.quad_to(a[0], a[1], a[2], a[3]),
                3 => b.cubic_to(a[0], a[1], a[2], a[3], a[4], a[5]),
                _ => b.close(),
            }
        }
        i += n + 1;
    }
    b.finish()
}

fn blend(op: &str) -> BlendMode {
    match op {
        "source-in" => BlendMode::SourceIn,
        "source-out" => BlendMode::SourceOut,
        "source-atop" => BlendMode::SourceAtop,
        "destination-over" => BlendMode::DestinationOver,
        "destination-in" => BlendMode::DestinationIn,
        "destination-out" => BlendMode::DestinationOut,
        "destination-atop" => BlendMode::DestinationAtop,
        "lighter" => BlendMode::Plus,
        "copy" => BlendMode::Source,
        "xor" => BlendMode::Xor,
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "overlay" => BlendMode::Overlay,
        "darken" => BlendMode::Darken,
        "lighten" => BlendMode::Lighten,
        "color-dodge" => BlendMode::ColorDodge,
        "color-burn" => BlendMode::ColorBurn,
        "hard-light" => BlendMode::HardLight,
        "soft-light" => BlendMode::SoftLight,
        "difference" => BlendMode::Difference,
        "exclusion" => BlendMode::Exclusion,
        _ => BlendMode::SourceOver,
    }
}
fn skia(c: Color, alpha: f32) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(c.r, c.g, c.b, (c.a as f32 * alpha.clamp(0.0, 1.0)).round() as u8)
}

/// Colour string or gradient record.
fn shader(vm: &mut Vm, v: &Value, alpha: f32) -> R<Option<Shader<'static>>> {
    let Some(o) = v.obj() else {
        let s = vm.to_string(v)?;
        return Ok(parse_color(&s).map(|c| Shader::SolidColor(skia(c, alpha))));
    };
    let kind = vm.get_s(o, "kind")?;
    let c = vm.get_s(o, "v")?;
    let (c, mut stops) = (floats(vm, &c)?, vec![]);
    let l = vm.get_s(o, "stops")?;
    if l.is_undef() {
        return Ok(None);
    }
    for s in vm.list_of(&l)? {
        let p = vm.list_of(&s)?;
        let (at, col) = (vm.to_number(&arg(&p, 0))? as f32, str_arg(vm, &p, 1)?);
        stops.push(GradientStop::new(at.clamp(0.0, 1.0), skia(parse_color(&col).unwrap_or(Color::rgb(0, 0, 0)), alpha)));
    }
    let pt = |x: f32, y: f32| Point::from_xy(x, y);
    Ok(if kind.truthy() {
        if c.len() < 6 { None } else { RadialGradient::new(pt(c[0], c[1]), pt(c[3], c[4]), c[5].max(0.001), stops, SpreadMode::Pad, Transform::identity()) }
    } else if c.len() < 4 {
        None
    } else {
        LinearGradient::new(pt(c[0], c[1]), pt(c[2], c[3]), stops, SpreadMode::Pad, Transform::identity())
    })
}

fn clip_mask(vm: &mut Vm, v: &Value, w: u32, h: u32) -> R<Option<Mask>> {
    if v.is_nullish() {
        return Ok(None);
    }
    let mut mask: Option<Mask> = None;
    for c in vm.list_of(v)? {
        let c = vm.list_of(&c)?;
        let (p, m) = (floats(vm, &arg(&c, 0))?, floats(vm, &arg(&c, 1))?);
        let rule = if arg(&c, 2).truthy() { FillRule::EvenOdd } else { FillRule::Winding };
        let path = build(&p);
        match (&mut mask, path) {
            (Some(k), Some(p)) => k.intersect_path(&p, rule, true, matrix(&m)),
            (None, Some(p)) => {
                let mut k = match Mask::new(w, h) { Some(k) => k, None => return Ok(None) };
                k.fill_path(&p, rule, true, matrix(&m));
                mask = Some(k);
            }
            // An empty clip hides everything.
            (_, None) => return Ok(Mask::new(w, h)),
        }
    }
    Ok(mask)
}

pub fn font(vm: &Vm, s: &str) -> FontSpec {
    let mut f = FontSpec { family: crate::fonts::SANS as u16, size: 10.0, weight: 400, italic: false, axes: 0 };
    let c = LenCtx { font: 16.0, root_font: 16.0, vw: web(vm).doc.viewport.0, vh: web(vm).doc.viewport.1 };
    let t = split_ws(s);
    for (i, p) in t.iter().enumerate() {
        match *p {
            "bold" | "bolder" => f.weight = 700,
            "italic" | "oblique" => f.italic = true,
            _ => {
                if let Ok(n) = p.parse::<u16>() {
                    f.weight = n;
                } else if let Some(Len::Px(v)) = parse_len(p.split('/').next().unwrap_or(""), &c) {
                    f.size = v;
                    f.family = crate::fonts::family_id(&t[i + 1..].join(" "));
                    break;
                }
            }
        }
    }
    f
}

/// Pixels of an image source: another canvas or a decoded `<img>`.
fn source(w: &mut Web, n: NodeId) -> Option<Pixmap> {
    if w.doc.dom.tag(n) == "canvas" {
        return canvas(w, n).cloned();
    }
    let src = crate::page::image_src(&w.doc.dom, n, w.doc.viewport.0)?;
    let img = w.doc.image_pixels(&src)?;
    match &img.svg {
        Some(s) => crate::svg::rasterize_document(s, 1.0).map(|r| r.2),
        None => img.pixels.clone(),
    }
}

/// Remembers on canvas `n` whose picture `src` is.
fn soil(w: &mut Web, n: NodeId, src: NodeId) {
    let add = if w.doc.dom.tag(src) == "canvas" {
        w.soils.get(&src).cloned().unwrap_or_default()
    } else {
        let u = crate::page::image_src(&w.doc.dom, src, w.doc.viewport.0).map(|u| w.doc.resolve(&u));
        u.filter(|u| w.doc.foreign(u)).map(|u| (u, w.doc.dom.attr(src, "crossorigin").map(str::to_ascii_lowercase))).into_iter().collect()
    };
    for (u, k) in add {
        let own = w.soils.entry(n).or_default();
        match own.iter_mut().find(|x| x.0 == u) {
            Some(x) if k.is_none() => x.1 = None,
            Some(_) => {}
            None => own.push((u, k)),
        }
    }
}
/// Scripts may read a canvas when the servers of all foreign pictures on it agree.
fn readable(vm: &mut Vm, n: NodeId) -> R<()> {
    for (u, k) in web(vm).soils.get(&n).cloned().unwrap_or_default() {
        let ok = k.is_some_and(|k| {
            let w = web(vm);
            let with = k == "use-credentials";
            let origin = w.doc.origin();
            *w.agreed.entry((u.clone(), with)).or_insert_with(|| {
                let p = net::Policy { origin, mode: "cors".into(), credentials: if with { "include" } else { "same-origin" }.into() };
                net::fetch_for_script(Request::get(&u, "image/*,*/*;q=0.8"), &p).1 != "error"
            })
        });
        if !ok {
            return Err(dom_error(vm, "SecurityError", "The canvas has been tainted by cross-origin data."));
        }
    }
    Ok(())
}

pub fn install(vm: &mut Vm, sys: Obj) {
    def! { vm, sys,
        "canvasReset" 1: |vm, _, a| { let w = web(vm); w.doc.canvases.remove(&el(a)); w.soils.remove(&el(a)); w.doc.dom.version += 1; Ok(U) },
        "canvasPath" 17: |vm, _, a| {
            let n = el(a);
            let (p, m) = (floats(vm, &arg(a, 2))?, floats(vm, &arg(a, 3))?);
            let alpha = vm.to_number(&arg(a, 5))? as f32;
            let Some(sh) = shader(vm, &arg(a, 4), alpha)? else { return Ok(U) };
            let op = str_arg(vm, a, 6)?;
            let Some((cw, ch)) = canvas(web(vm), n).map(|p| (p.width(), p.height())) else { return Ok(U) };
            let mask = clip_mask(vm, &arg(a, 14), cw, ch)?;
            let Some(path) = build(&p) else { return Ok(U) };
            let paint = Paint { shader: sh, blend_mode: blend(&op), anti_alias: true, ..Default::default() };
            let t = matrix(&m);
            if arg(a, 1).truthy() {
                let dash = floats(vm, &arg(a, 12))?;
                let off = vm.to_number(&arg(a, 13))? as f32;
                let (cap, join) = (str_arg(vm, a, 9)?, str_arg(vm, a, 10)?);
                let stroke = Stroke {
                    width: vm.to_number(&arg(a, 8))? as f32,
                    miter_limit: vm.to_number(&arg(a, 11))? as f32,
                    line_cap: match cap.as_str() { "round" => LineCap::Round, "square" => LineCap::Square, _ => LineCap::Butt },
                    line_join: match join.as_str() { "round" => LineJoin::Round, "bevel" => LineJoin::Bevel, _ => LineJoin::Miter },
                    dash: if dash.is_empty() { None } else { let d = if dash.len() % 2 == 1 { [dash.clone(), dash].concat() } else { dash }; StrokeDash::new(d, off) },
                };
                canvas(web(vm), n).unwrap().stroke_path(&path, &paint, &stroke, t, mask.as_ref());
            } else {
                let rule = if arg(a, 7).truthy() { FillRule::EvenOdd } else { FillRule::Winding };
                canvas(web(vm), n).unwrap().fill_path(&path, &paint, rule, t, mask.as_ref());
            }
            Ok(U)
        },
        "canvasText" 11: |vm, _, a| {
            let (n, text) = (el(a), str_arg(vm, a, 1)?);
            let (x, y) = (vm.to_number(&arg(a, 2))? as f32, vm.to_number(&arg(a, 3))? as f32);
            let (fs, al, bl) = (str_arg(vm, a, 4)?, str_arg(vm, a, 5)?, str_arg(vm, a, 6)?);
            let m = matrix(&floats(vm, &arg(a, 7))?);
            let col = str_arg(vm, a, 8)?;
            let alpha = vm.to_number(&arg(a, 9))? as f32;
            let mut f = font(vm, &fs);
            let w = web(vm);
            let fonts = w.doc.fonts.clone();
            let width = fonts.measure(&text, &f, 0.0);
            let face = fonts.face(&f);
            let x = x - match al.as_str() { "center" => width / 2.0, "right" | "end" => width, _ => 0.0 };
            let y = y + match bl.as_str() {
                "top" | "hanging" => face.ascent * f.size,
                "middle" => (face.ascent - face.descent) / 2.0 * f.size,
                "bottom" | "ideographic" => -face.descent * f.size,
                _ => 0.0,
            };
            // Glyphs are rasterized upright at the matrix's scale.
            let k = (m.sx * m.sx + m.ky * m.ky).sqrt();
            let mut p = Point::from_xy(x, y);
            m.map_point(&mut p);
            let scaled = FontSpec { size: f.size * k, ..f };
            f = scaled;
            let c = parse_color(&col).unwrap_or(Color::rgb(0, 0, 0)).fade(alpha);
            if let Some(pm) = canvas(w, n) {
                let (mut px, ww, hh) = (p.x, pm.width() as i32, pm.height() as i32);
                for ch in text.chars() {
                    if let Some(g) = fonts.glyph(&f, ch, ((px - px.floor()) * 3.0) as u8) {
                        let (gx, gy) = (px.floor() as i32 + g.x, p.y.round() as i32 + g.y);
                        let data = pm.pixels_mut();
                        for r in 0..g.h as i32 {
                            for q in 0..g.w as i32 {
                                let (dx, dy) = (gx + q, gy + r);
                                let cov = g.bitmap[(r as usize) * g.w + q as usize] as u32 * c.a as u32 / 255;
                                if cov == 0 || dx < 0 || dy < 0 || dx >= ww || dy >= hh {
                                    continue;
                                }
                                let d = &mut data[(dy * ww + dx) as usize];
                                let mix = |s: u8, d: u8| ((s as u32 * cov + d as u32 * (255 - cov) + 127) / 255) as u8;
                                let al = mix(255, d.alpha());
                                *d = PremultipliedColorU8::from_rgba(mix(c.r, d.red()).min(al), mix(c.g, d.green()).min(al), mix(c.b, d.blue()).min(al), al).unwrap();
                            }
                        }
                    }
                    px += fonts.advance(&f, &face, ch);
                }
            }
            Ok(U)
        },
        "measureText" 2: |vm, _, a| {
            let (t, s) = (str_arg(vm, a, 0)?, str_arg(vm, a, 1)?);
            let f = font(vm, &s);
            let fonts = web(vm).doc.fonts.clone();
            let face = fonts.face(&f);
            let v = [fonts.measure(&t, &f, 0.0), face.ascent * f.size, face.descent * f.size].map(|v| Value::Num(v as f64)).to_vec();
            Ok(vm.array(v))
        },
        "canvasImage" 14: |vm, _, a| {
            let (n, src) = (el(a), node_of(&arg(a, 1)));
            let mut r = [0f32; 8];
            for (i, v) in r.iter_mut().enumerate() {
                *v = vm.to_number(&arg(a, i + 2))? as f32;
            }
            let (m, alpha, op) = (floats(vm, &arg(a, 10))?, vm.to_number(&arg(a, 11))? as f32, str_arg(vm, a, 12)?);
            let [sx, sy, sw, sh, dx, dy, dw, dh] = r;
            if let Some(s) = src.filter(|_| canvas(web(vm), n).is_some()) {
                soil(web(vm), n, s);
            }
            let Some(img) = src.and_then(|s| source(web(vm), s)) else { return Ok(U) };
            let Some((cw, ch)) = canvas(web(vm), n).map(|p| (p.width(), p.height())) else { return Ok(U) };
            let mask = clip_mask(vm, &arg(a, 13), cw, ch)?;
            let Some(rect) = Rect::from_xywh(dx.min(dx + dw), dy.min(dy + dh), dw.abs(), dh.abs()) else { return Ok(U) };
            if sw == 0.0 || sh == 0.0 {
                return Ok(U);
            }
            // The source keeps its own scale; `sx`/`sw` are in its natural pixels.
            let t = Transform::from_row(dw / sw, 0.0, 0.0, dh / sh, dx - sx * dw / sw, dy - sy * dh / sh);
            let paint = Paint { shader: Pattern::new(img.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, alpha, t), blend_mode: blend(&op), anti_alias: true, ..Default::default() };
            canvas(web(vm), n).unwrap().fill_rect(rect, &paint, matrix(&m), mask.as_ref());
            Ok(U)
        },
        "canvasRead" 5: |vm, _, a| {
            let n = el(a);
            let mut r = [0i32; 4];
            for (i, v) in r.iter_mut().enumerate() {
                *v = vm.to_int32(&arg(a, i + 1))?;
            }
            let [x, y, w, h] = r;
            if w <= 0 || h <= 0 || w as i64 * h as i64 > 1 << 28 {
                return Err(dom_error(vm, "IndexSizeError", "The source width or height is invalid."));
            }
            readable(vm, n)?;
            vm.reserve(w as usize * h as usize * 4)?;
            let mut out = vec![0u8; (w * h * 4) as usize];
            if let Some(p) = canvas(web(vm), n) {
                for r in 0..h {
                    for c in 0..w {
                        if let (Ok(px), Ok(py)) = (u32::try_from(x.wrapping_add(c)), u32::try_from(y.wrapping_add(r))) {
                            if let Some(v) = p.pixel(px, py) {
                                let v = v.demultiply();
                                out[((r * w + c) * 4) as usize..][..4].copy_from_slice(&[v.red(), v.green(), v.blue(), v.alpha()]);
                            }
                        }
                    }
                }
            }
            Ok(vm.typed(TA::U8C, out))
        },
        "canvasWrite" 6: |vm, _, a| {
            let n = el(a);
            let d = vm.bytes_of(&arg(a, 1)).unwrap_or_default();
            let mut r = [0i32; 4];
            for (i, v) in r.iter_mut().enumerate() {
                *v = vm.to_int32(&arg(a, i + 2))?;
            }
            let [w, h, x, y] = r;
            if let Some(p) = canvas(web(vm), n) {
                let (cw, ch) = (p.width() as i32, p.height() as i32);
                let px = p.pixels_mut();
                for r in 0..h {
                    for c in 0..w {
                        let (dx, dy) = (x + c, y + r);
                        if dx >= 0 && dy >= 0 && dx < cw && dy < ch {
                            if let Some(s) = d.get(((r * w + c) * 4) as usize..).and_then(|s| s.get(..4)) {
                                px[(dy * cw + dx) as usize] = ColorU8::from_rgba(s[0], s[1], s[2], s[3]).premultiply();
                            }
                        }
                    }
                }
            }
            Ok(U)
        },
        "canvasURL" 1: |vm, _, a| { readable(vm, el(a))?; Ok(canvas(web(vm), el(a)).and_then(|p| p.encode_png().ok()).map_or("data:,".to_string(), |b| format!("data:image/png;base64,{}", net::encode_base64(&b))).into()) },
        "pathFrom" 1: |vm, _, a| {
            let s = str_arg(vm, a, 0)?;
            let mut v: Vec<f32> = vec![];
            if let Some(p) = crate::svg::parse_path(&s) {
                for s in p.segments() {
                    match s {
                        PathSegment::MoveTo(p) => v.extend([0.0, p.x, p.y]),
                        PathSegment::LineTo(p) => v.extend([1.0, p.x, p.y]),
                        PathSegment::QuadTo(a, p) => v.extend([2.0, a.x, a.y, p.x, p.y]),
                        PathSegment::CubicTo(a, b, p) => v.extend([3.0, a.x, a.y, b.x, b.y, p.x, p.y]),
                        PathSegment::Close => v.push(4.0),
                    }
                }
            }
            let v = v.into_iter().map(|v| Value::Num(v as f64)).collect();
            Ok(vm.array(v))
        },
    }
}

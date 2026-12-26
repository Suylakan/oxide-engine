//! Filter functions of `filter` and `backdrop-filter`, on premultiplied pixels.

use tiny_skia::Pixmap;

use crate::css::{Color, LenCtx};
use crate::style::{Shadow, parse_shadows};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tone {
    Brightness,
    Contrast,
    Saturate,
    Opacity,
    Grayscale,
    Sepia,
    Invert,
    /// In degrees.
    Hue,
}

const TONES: [(&str, Tone); 8] = [
    ("brightness", Tone::Brightness),
    ("contrast", Tone::Contrast),
    ("saturate", Tone::Saturate),
    ("opacity", Tone::Opacity),
    ("grayscale", Tone::Grayscale),
    ("sepia", Tone::Sepia),
    ("invert", Tone::Invert),
    ("hue-rotate", Tone::Hue),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Blur(f32),
    Shadow(Shadow),
    Tone(Tone, f32),
}

/// Reads a list of filter functions; what refers to an SVG filter is left out.
pub fn parse(v: &str, c: &LenCtx) -> Option<Vec<Op>> {
    let mut out = vec![];
    if v == "none" {
        return Some(out);
    }
    for f in crate::style::words(v) {
        let (name, arg) = f.strip_suffix(')')?.split_once('(')?;
        let arg = arg.trim();
        let name = name.to_ascii_lowercase();
        out.push(match name.as_str() {
            "blur" => Op::Blur(if arg.is_empty() { 0.0 } else { crate::style::amount(arg, c)?.resolve(0.0)? }),
            "drop-shadow" => Op::Shadow(*parse_shadows(arg, c)?.first()?),
            "url" => continue,
            _ => {
                let tone = TONES.iter().find(|t| t.0 == name)?.1;
                let x = match arg {
                    "" => if tone == Tone::Hue { 0.0 } else { 1.0 },
                    _ if tone == Tone::Hue => crate::style::turn(arg, c)?,
                    _ => crate::style::number(arg, c).filter(|x| *x >= 0.0 || arg.contains('('))?,
                };
                Op::Tone(tone, match tone {
                    Tone::Hue => x,
                    Tone::Brightness | Tone::Contrast | Tone::Saturate => x.max(0.0),
                    _ => x.clamp(0.0, 1.0),
                })
            }
        });
    }
    Some(out)
}

pub fn css(ops: &[Op]) -> String {
    if ops.is_empty() {
        return "none".into();
    }
    let one = |o: &Op| match o {
        Op::Blur(r) => format!("blur({r}px)"),
        Op::Shadow(s) => format!("drop-shadow({} {}px {}px {}px)", s.color.unwrap_or(Color::BLACK).css(), s.x, s.y, s.blur),
        Op::Tone(t, x) => format!("{}({x}{})", TONES.iter().find(|n| n.1 == *t).unwrap().0, if *t == Tone::Hue { "deg" } else { "" }),
    };
    ops.iter().map(one).collect::<Vec<_>>().join(" ")
}

impl Op {
    /// The function that does nothing.
    pub fn neutral(&self) -> Op {
        match self {
            Op::Blur(_) => Op::Blur(0.0),
            Op::Shadow(_) => Op::Shadow(Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, color: Some(Color::TRANSPARENT), inset: false }),
            Op::Tone(t, _) => Op::Tone(*t, if matches!(t, Tone::Brightness | Tone::Contrast | Tone::Saturate | Tone::Opacity) { 1.0 } else { 0.0 }),
        }
    }
}

/// How far a filter carries colour, in CSS pixels.
pub fn reach(ops: &[Op]) -> f32 {
    ops.iter().map(|o| match o {
        Op::Blur(r) => r * 3.0,
        Op::Shadow(s) => s.blur * 1.5 + s.x.abs().max(s.y.abs()),
        _ => 0.0,
    }).sum()
}

pub fn apply(pm: &mut Pixmap, ops: &[Op], scale: f32, current: Color) {
    let mut k = 0;
    while k < ops.len() {
        match &ops[k] {
            Op::Blur(r) => blur(pm, r * scale),
            Op::Shadow(s) => shadow(pm, s, scale, current),
            Op::Tone(..) => {
                // Neighbouring colour changes are done in one go.
                let n = ops[k..].iter().take_while(|o| matches!(o, Op::Tone(..))).count();
                tones(pm, &ops[k..k + n]);
                k += n - 1;
            }
        }
        k += 1;
    }
}

fn shadow(pm: &mut Pixmap, s: &Shadow, scale: f32, current: Color) {
    let c = s.color.unwrap_or(current);
    let mut below = pm.clone();
    let part = |v: u8, a: u32| (v as u32 * c.a as u32 * a / (255 * 255)) as u8;
    for p in below.data_mut().chunks_exact_mut(4).filter(|p| p[3] > 0) {
        let a = p[3] as u32;
        p.copy_from_slice(&[part(c.r, a), part(c.g, a), part(c.b, a), part(255, a)]);
    }
    blur(&mut below, s.blur * 0.5 * scale);
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let (dx, dy) = ((s.x * scale).round() as i32, (s.y * scale).round() as i32);
    let from = below.data();
    for (i, p) in pm.data_mut().chunks_exact_mut(4).enumerate().filter(|p| p.1[3] < 255) {
        let (x, y) = (i as i32 % w - dx, i as i32 / w - dy);
        if x < 0 || y < 0 || x >= w || y >= h {
            continue;
        }
        let at = (y * w + x) as usize * 4;
        let rest = 255 - p[3] as u32;
        p.iter_mut().zip(&from[at..at + 4]).for_each(|(p, b)| *p = (*p as u32 + (*b as u32 * rest + 127) / 255).min(255) as u8);
    }
}

/// Row-major colour matrix with offsets in the last column, on straight colours from 0 to 1.
type Matrix = [[f32; 4]; 3];

fn tones(pm: &mut Pixmap, ops: &[Op]) {
    let mut m: Matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
    let mut alpha = 1.0;
    let mut steps: Vec<Matrix> = vec![];
    for o in ops {
        let Op::Tone(t, x) = o else { continue };
        let x = *x;
        let even = |d: f32, o: f32| [[d, 0.0, 0.0, o], [0.0, d, 0.0, o], [0.0, 0.0, d, o]];
        // Moves every channel towards its luminance.
        let grey = |s: f32| {
            let (r, g, b) = (0.2126 * (1.0 - s), 0.7152 * (1.0 - s), 0.0722 * (1.0 - s));
            [[r + s, g, b, 0.0], [r, g + s, b, 0.0], [r, g, b + s, 0.0]]
        };
        let n = match t {
            Tone::Brightness => even(x, 0.0),
            Tone::Contrast => even(x, 0.5 - 0.5 * x),
            Tone::Invert => even(1.0 - 2.0 * x, x),
            Tone::Saturate => grey(x),
            Tone::Grayscale => grey(1.0 - x),
            Tone::Sepia => {
                let y = 1.0 - x;
                [
                    [0.393 + 0.607 * y, 0.769 - 0.769 * y, 0.189 - 0.189 * y, 0.0],
                    [0.349 - 0.349 * y, 0.686 + 0.314 * y, 0.168 - 0.168 * y, 0.0],
                    [0.272 - 0.272 * y, 0.534 - 0.534 * y, 0.131 + 0.869 * y, 0.0],
                ]
            }
            Tone::Hue => {
                let (s, c) = x.to_radians().sin_cos();
                [
                    [0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928, 0.0],
                    [0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283, 0.0],
                    [0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072, 0.0],
                ]
            }
            Tone::Opacity => {
                alpha *= x;
                continue;
            }
        };
        // Results are cut to the valid range between functions, so only some can be joined.
        if matches!(t, Tone::Brightness | Tone::Contrast | Tone::Saturate | Tone::Hue) {
            steps.push(mul(&n, &m));
            m = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
        } else {
            m = mul(&n, &m);
        }
    }
    steps.push(m);
    let mut last = ([0u8; 4], [0u8; 4]);
    for p in pm.data_mut().chunks_exact_mut(4).filter(|p| p[3] > 0) {
        // Large even areas are the rule.
        if p != last.0 {
            last.0.copy_from_slice(p);
            let a = p[3] as f32;
            let mut c = [p[0] as f32 / a, p[1] as f32 / a, p[2] as f32 / a];
            for m in &steps {
                c = std::array::from_fn(|i| (m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2] + m[i][3]).clamp(0.0, 1.0));
            }
            let a = a * alpha;
            let q = |v: f32| (v * a + 0.5) as u8;
            last.1 = [q(c[0]), q(c[1]), q(c[2]), q(1.0)];
        }
        p.copy_from_slice(&last.1);
    }
}

fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j] + if j == 3 { a[i][3] } else { 0.0 }))
}

/// Gaussian blur, near enough: three passes of a box each way.
pub fn blur(pm: &mut Pixmap, sigma: f32) {
    if sigma < 0.3 {
        return;
    }
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    // Wide blurs leave no detail, so they are done on a smaller picture.
    let k = ((sigma / 4.0) as usize).clamp(1, 32);
    if k == 1 {
        let mut v: Vec<[u16; 4]> = pm.data().chunks_exact(4).map(|p| std::array::from_fn(|i| (p[i] as u16) << 7)).collect();
        gauss(&mut v, w, h, sigma);
        pm.data_mut().chunks_exact_mut(4).zip(v).for_each(|(p, v)| (0..4).for_each(|i| p[i] = ((v[i] + 64) >> 7) as u8));
        return;
    }
    let (sw, sh) = (w.div_ceil(k) + 1, h.div_ceil(k) + 1);
    let mut sum = vec![[0u32; 4]; sw * sh];
    for (y, row) in pm.data().chunks_exact(w * 4).enumerate() {
        for (x, p) in row.chunks_exact(4).enumerate() {
            let s = &mut sum[y / k * sw + x / k];
            (0..4).for_each(|i| s[i] += p[i] as u32);
        }
    }
    let n = (k * k) as u32;
    let mut v: Vec<[u16; 4]> = sum.iter().map(|s| std::array::from_fn(|i| (s[i] * 128 / n) as u16)).collect();
    gauss(&mut v, sw, sh, sigma / k as f32);
    // Back to size, between the middles of the cells.
    let place = |i: usize, n: usize| {
        let f = ((i as f32 + 0.5) / k as f32 - 0.5).max(0.0);
        let a = (f as usize).min(n - 1);
        (a, (a + 1).min(n - 1), ((f - a as f32) * 256.0) as u32)
    };
    let cols: Vec<_> = (0..w).map(|x| place(x, sw)).collect();
    let mut line = vec![[0u32; 4]; sw];
    for (y, row) in pm.data_mut().chunks_exact_mut(w * 4).enumerate() {
        let (a, b, t) = place(y, sh);
        for (x, l) in line.iter_mut().enumerate() {
            let (p, q) = (v[a * sw + x], v[b * sw + x]);
            *l = std::array::from_fn(|i| (p[i] as u32 * (256 - t) + q[i] as u32 * t) >> 8);
        }
        for (p, (a, b, t)) in row.chunks_exact_mut(4).zip(&cols) {
            let (l, r) = (line[*a], line[*b]);
            (0..4).for_each(|i| p[i] = (((l[i] * (256 - t) + r[i] * t) >> 8) + 64 >> 7).min(255) as u8);
        }
    }
}

fn gauss(v: &mut Vec<[u16; 4]>, w: usize, h: usize, sigma: f32) {
    // Widths of three boxes with the same spread together.
    let ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let low = (ideal as usize).saturating_sub(1) / 2;
    let wl = (2 * low + 1) as f32;
    let small = ((12.0 * sigma * sigma - 3.0 * wl * wl - 12.0 * wl - 9.0) / (-4.0 * wl - 4.0)).round();
    let mut other = vec![[0u16; 4]; v.len()];
    for i in 0..3 {
        let r = if (i as f32) < small { low } else { low + 1 };
        if r == 0 {
            continue;
        }
        let n = (2 * r + 1) as u32;
        // Across.
        for (from, to) in v.chunks_exact(w).zip(other.chunks_exact_mut(w)) {
            let mut sum = [0u32; 4];
            from[..r.min(w)].iter().for_each(|p| (0..4).for_each(|i| sum[i] += p[i] as u32));
            for x in 0..w {
                if x + r < w {
                    (0..4).for_each(|i| sum[i] += from[x + r][i] as u32);
                }
                to[x] = std::array::from_fn(|i| (sum[i] / n) as u16);
                if x >= r {
                    (0..4).for_each(|i| sum[i] -= from[x - r][i] as u32);
                }
            }
        }
        // Down, a row at a time.
        let mut sums = vec![[0u32; 4]; w];
        let row = |y: usize| y * w..y * w + w;
        for y in 0..r.min(h) {
            sums.iter_mut().zip(&other[row(y)]).for_each(|(s, p)| (0..4).for_each(|i| s[i] += p[i] as u32));
        }
        for y in 0..h {
            if y + r < h {
                sums.iter_mut().zip(&other[row(y + r)]).for_each(|(s, p)| (0..4).for_each(|i| s[i] += p[i] as u32));
            }
            v[row(y)].iter_mut().zip(&sums).for_each(|(p, s)| *p = std::array::from_fn(|i| (s[i] / n) as u16));
            if y >= r {
                sums.iter_mut().zip(&other[row(y - r)]).for_each(|(s, p)| (0..4).for_each(|i| s[i] -= p[i] as u32));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LenCtx {
        LenCtx { font: 16.0, root_font: 16.0, vw: 800.0, vh: 600.0 }
    }

    #[test]
    fn tones_follow_the_standard() {
        let on = |f: &str, c: [u8; 4]| {
            let mut pm = Pixmap::new(1, 1).unwrap();
            pm.data_mut().copy_from_slice(&c);
            apply(&mut pm, &parse(f, &ctx()).unwrap(), 1.0, Color::BLACK);
            <[u8; 4]>::try_from(pm.data()).unwrap()
        };
        assert_eq!(on("brightness(0) invert(1)", [20, 90, 200, 255]), [255; 4]);
        assert_eq!(on("invert(100%)", [255, 0, 51, 255]), [0, 255, 204, 255]);
        assert_eq!(on("grayscale(1)", [255, 0, 0, 255]), [54, 54, 54, 255]);
        assert_eq!(on("opacity(.5)", [200, 100, 0, 255]), [100, 50, 0, 128]);
        assert_eq!(on("brightness(4) brightness(.5)", [100, 0, 0, 255]), [128, 0, 0, 255]);
        assert_eq!(on("hue-rotate(360deg)", [10, 100, 200, 255]), [10, 100, 200, 255]);
        assert_eq!(on("contrast(0)", [10, 100, 200, 128])[3], 128);
        assert!(parse("blur(4px) nonsense(2)", &ctx()).is_none());
        assert_eq!(css(&parse("blur(4px) hue-rotate(.5turn) drop-shadow(1px 2px 3px #fff)", &ctx()).unwrap()), "blur(4px) hue-rotate(180deg) drop-shadow(rgb(255, 255, 255) 1px 2px 3px)");
    }

    #[test]
    fn blur_keeps_the_sum_and_spreads_like_a_bell() {
        for sigma in [1.0f32, 3.0, 9.0, 20.0] {
            let mut pm = Pixmap::new(201, 201).unwrap();
            for y in 80..121 {
                for x in 80..121 {
                    pm.data_mut()[(y * 201 + x) * 4 + 3] = 255;
                }
            }
            blur(&mut pm, sigma);
            let a = |x: usize, y: usize| pm.data()[(y * 201 + x) * 4 + 3] as f64;
            let sum: f64 = (0..201 * 201).map(|i| a(i % 201, i / 201)).sum();
            assert!((sum / (41.0 * 41.0 * 255.0) - 1.0).abs() < 0.03, "{sigma}: {sum}");
            // On the edge of a wide shape half is left, times what the other axis keeps.
            let keep = |half: f64| { let z = half / sigma as f64; (0..400).map(|i| { let t = -z + 2.0 * z * (i as f64 + 0.5) / 400.0; (-t * t / 2.0).exp() * 2.0 * z / 400.0 }).sum::<f64>() / (2.0 * std::f64::consts::PI).sqrt() };
            assert!((a(100, 100) / 255.0 - keep(20.5).powi(2)).abs() < 0.03, "{sigma}: {} {}", a(100, 100) / 255.0, keep(20.5).powi(2));
        }
    }
}

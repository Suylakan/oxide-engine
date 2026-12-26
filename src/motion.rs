//! CSS transitions and animations, and the engine behind `Element.animate()`.
//! Computed styles stay untouched; what is shown in between is laid over them
//! after every restyle and on every frame.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::Instant;

use crate::filter::Op;
use crate::css::{Color, Decl, LenCtx, P, num, split_top};
use crate::dom::{Dom, NodeId};
use crate::style::{words, Calc, Display, Len, LineHeight, Shadow, Style, StyleSet, Styles, SvgPaint, TfOp, keyframe_style};

// ───────────────────────── timing functions ─────────────────────────

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Ease {
    #[default]
    Linear,
    Bezier([f32; 4]),
    /// Steps, whether it jumps at the start and at the end.
    Steps(u32, bool, bool),
    Points(Vec<(f32, f32)>),
}
const EASE: Ease = Ease::Bezier([0.25, 0.1, 0.25, 1.0]);

impl Ease {
    pub fn parse(s: &str) -> Option<Ease> {
        let args = |s: &str| s.split_once('(').map(|x| x.1.trim_end_matches(')').to_string());
        Some(match s {
            "linear" => Ease::Linear,
            "ease" => EASE,
            "ease-in" => Ease::Bezier([0.42, 0.0, 1.0, 1.0]),
            "ease-out" => Ease::Bezier([0.0, 0.0, 0.58, 1.0]),
            "ease-in-out" => Ease::Bezier([0.42, 0.0, 0.58, 1.0]),
            "step-start" => Ease::Steps(1, true, false),
            "step-end" => Ease::Steps(1, false, true),
            _ if s.starts_with("cubic-bezier(") => {
                let v: Vec<f32> = args(s)?.split(',').map(|x| num(x.trim())).collect::<Option<_>>()?;
                let v: [f32; 4] = v.try_into().ok()?;
                (0.0..=1.0).contains(&v[0]).then_some(())?;
                (0.0..=1.0).contains(&v[2]).then_some(Ease::Bezier(v))?
            }
            _ if s.starts_with("steps(") => {
                let a = args(s)?;
                let (n, at) = a.split_once(',').unwrap_or((&a, "end"));
                let (start, end) = match at.trim() {
                    "start" | "jump-start" => (true, false),
                    "end" | "jump-end" => (false, true),
                    "jump-both" => (true, true),
                    "jump-none" => (false, false),
                    _ => return None,
                };
                Ease::Steps(n.trim().parse().ok().filter(|n| *n > 0)?, start, end)
            }
            _ if s.starts_with("linear(") => {
                // Output values with optional positions; missing ones are spread evenly.
                let mut v: Vec<(Option<f32>, f32)> = vec![];
                for p in args(s)?.split(',') {
                    let (mut y, mut at) = (None, vec![]);
                    for t in p.split_whitespace() {
                        match t.strip_suffix('%') {
                            Some(x) => at.push(num(x)? / 100.0),
                            None => y = Some(num(t)?),
                        }
                    }
                    let y = y?;
                    if at.is_empty() {
                        v.push((None, y));
                    }
                    v.extend(at.into_iter().map(|a| (Some(a), y)));
                }
                let n = v.len();
                (n >= 2).then_some(())?;
                v[0].0.get_or_insert(0.0);
                v[n - 1].0.get_or_insert(1.0);
                let mut i = 0;
                while i + 1 < n {
                    let j = (i + 1..n).find(|&j| v[j].0.is_some())?;
                    let (a, b) = (v[i].0?, v[j].0?.max(v[i].0?));
                    v[j].0 = Some(b);
                    for k in i + 1..j {
                        v[k].0 = Some(a + (b - a) * (k - i) as f32 / (j - i) as f32);
                    }
                    i = j;
                }
                Ease::Points(v.into_iter().map(|p| (p.0.unwrap(), p.1)).collect())
            }
            _ => return None,
        })
    }

    pub fn at(&self, t: f32) -> f32 {
        match self {
            Ease::Linear => t,
            Ease::Bezier([x1, y1, x2, y2]) => {
                if t <= 0.0 || t >= 1.0 {
                    return t.clamp(0.0, 1.0);
                }
                let f = |a: f32, b: f32, s: f32| 3.0 * a * s * (1.0 - s) * (1.0 - s) + 3.0 * b * s * s * (1.0 - s) + s * s * s;
                let (mut lo, mut hi) = (0.0, 1.0);
                for _ in 0..18 {
                    let m = (lo + hi) / 2.0;
                    if f(*x1, *x2, m) < t { lo = m } else { hi = m }
                }
                f(*y1, *y2, (lo + hi) / 2.0)
            }
            Ease::Steps(n, start, end) => {
                let jumps = *n as f32 - 1.0 + *start as u8 as f32 + *end as u8 as f32;
                let s = (t * *n as f32).floor().min(if t >= 1.0 { *n as f32 } else { *n as f32 - 1.0 }) + *start as u8 as f32;
                (s / jumps.max(1.0)).clamp(0.0, 1.0)
            }
            Ease::Points(v) => {
                let i = v.iter().rposition(|p| p.0 <= t).unwrap_or(0).min(v.len() - 2);
                let (a, b) = (v[i], v[i + 1]);
                if b.0 <= a.0 { b.1 } else { a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0) }
            }
        }
    }

    pub fn css(&self) -> String {
        match self {
            Ease::Linear => "linear".into(),
            e if *e == EASE => "ease".into(),
            Ease::Bezier(b) => format!("cubic-bezier({}, {}, {}, {})", b[0], b[1], b[2], b[3]),
            Ease::Steps(n, s, e) => match (s, e) {
                (true, true) => format!("steps({n}, jump-both)"),
                (true, false) => format!("steps({n}, start)"),
                (false, true) => format!("steps({n})"),
                _ => format!("steps({n}, jump-none)"),
            },
            Ease::Points(v) => format!("linear({})", v.iter().map(|p| format!("{} {}%", p.1, p.0 * 100.0)).collect::<Vec<_>>().join(", ")),
        }
    }
}

// ───────────────────────── declared values ─────────────────────────

pub const FORWARDS: u8 = 1;
pub const BACKWARDS: u8 = 2;

/// The `transition-*` and `animation-*` properties; shorter lists repeat.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Motion {
    pub props: Vec<Rc<str>>,
    /// Milliseconds.
    pub durs: Vec<f32>,
    pub delays: Vec<f32>,
    pub eases: Vec<Ease>,
    pub names: Vec<Rc<str>>,
    pub a_durs: Vec<f32>,
    pub a_delays: Vec<f32>,
    pub a_eases: Vec<Ease>,
    pub iters: Vec<f32>,
    /// 0 normal, 1 reverse, 2 alternate, 3 alternate-reverse
    pub dirs: Vec<u8>,
    pub fills: Vec<u8>,
    pub paused: Vec<bool>,
}

fn nth<T: Clone>(v: &[T], i: usize, d: T) -> T {
    if v.is_empty() { d } else { v[i % v.len()].clone() }
}

fn time(s: &str) -> Option<f32> {
    let (n, k) = match s.strip_suffix("ms") {
        Some(n) => (n, 1.0),
        None => (s.strip_suffix('s')?, 1000.0),
    };
    num(n).map(|v| v * k)
}
pub fn direction(s: &str) -> Option<u8> {
    ["normal", "reverse", "alternate", "alternate-reverse"].iter().position(|d| *d == s).map(|i| i as u8)
}
pub fn fill(s: &str) -> Option<u8> {
    ["none", "forwards", "backwards", "both"].iter().position(|d| *d == s).map(|i| i as u8)
}
fn iterations(s: &str) -> Option<f32> {
    if s == "infinite" { Some(f32::INFINITY) } else { num(s).filter(|v| *v >= 0.0) }
}

impl Motion {
    pub fn set(&mut self, prop: P, v: &str) -> Option<()> {
        fn list<T>(v: &str, f: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
            split_top(v, b',').into_iter().map(|x| f(x.trim())).collect()
        }
        // `calc(…)` times appear as sums and products of plain numbers.
        let ms = |s: &str| time(s).or_else(|| if s.contains('(') { calc_time(s) } else { None });
        let long = |s: &str| ms(s).filter(|t| *t >= 0.0);
        let name = |s: &str| (s.starts_with(['"', '\'']) || crate::style::is_name(s)).then(|| Rc::from(s.trim_matches(['"', '\''])));
        match prop {
            P::TransitionProperty => self.props = list(v, |s| Some(s.to_ascii_lowercase().as_str().into()))?,
            P::TransitionDuration => self.durs = list(v, long)?,
            P::TransitionDelay => self.delays = list(v, ms)?,
            P::TransitionTimingFunction => self.eases = list(v, Ease::parse)?,
            P::AnimationName => self.names = list(v, name)?,
            P::AnimationDuration => self.a_durs = list(v, |s| if s == "auto" { Some(0.0) } else { long(s) })?,
            P::AnimationDelay => self.a_delays = list(v, ms)?,
            P::AnimationTimingFunction => self.a_eases = list(v, Ease::parse)?,
            P::AnimationIterationCount => self.iters = list(v, iterations)?,
            P::AnimationDirection => self.dirs = list(v, direction)?,
            P::AnimationFillMode => self.fills = list(v, fill)?,
            P::AnimationPlayState => self.paused = list(v, |s| matches!(s, "paused" | "running").then_some(s == "paused"))?,
            P::Transition => {
                let mut m = Motion::default();
                for l in split_top(v, b',') {
                    let (mut p, mut t, mut e) = (Rc::from("all"), vec![], EASE);
                    let mut named = false;
                    for w in words(l) {
                        if let Some(x) = ms(w) {
                            t.push(x);
                        } else if let Some(x) = Ease::parse(w) {
                            e = x;
                        } else if w != "normal" && w != "allow-discrete" {
                            if named || w.contains('(') || w.starts_with(|c: char| c.is_ascii_digit()) {
                                return None;
                            }
                            named = true;
                            p = w.to_ascii_lowercase().as_str().into();
                        }
                    }
                    if t.len() > 2 || l.is_empty() || t.first().is_some_and(|t| *t < 0.0) {
                        return None;
                    }
                    m.props.push(p);
                    m.durs.push(t.first().copied().unwrap_or(0.0));
                    m.delays.push(t.get(1).copied().unwrap_or(0.0));
                    m.eases.push(e);
                }
                (self.props, self.durs, self.delays, self.eases) = (m.props, m.durs, m.delays, m.eases);
            }
            P::Animation => {
                let mut m = Motion::default();
                for l in split_top(v, b',') {
                    let (mut n, mut t, mut e, mut it, mut d, mut f, mut ps, mut none) = (None, vec![], None, None, None, None, None, 0);
                    for word in words(l) {
                        let w = &*word.to_ascii_lowercase();
                        if let Some(x) = ms(w) {
                            t.push(x);
                        } else if let Some(x) = Ease::parse(w).filter(|_| e.is_none()) {
                            e = Some(x);
                        } else if let Some(x) = iterations(w).filter(|_| it.is_none()) {
                            it = Some(x);
                        } else if let Some(x) = direction(w).filter(|_| d.is_none()) {
                            d = Some(x);
                        } else if let Some(x) = fill(w).filter(|_| f.is_none() && w != "none") {
                            f = Some(x);
                        } else if w == "none" {
                            // Either the way it fills or that there is no animation.
                            none += 1;
                        } else if matches!(w, "running" | "paused") && ps.is_none() {
                            ps = Some(w == "paused");
                        } else {
                            if n.is_some() {
                                return None;
                            }
                            n = Some(name(word)?);
                        }
                    }
                    if t.len() > 2 || l.is_empty() || t.first().is_some_and(|t| *t < 0.0) || none > n.is_none() as i32 + f.is_none() as i32 {
                        return None;
                    }
                    m.names.push(n.unwrap_or_else(|| "none".into()));
                    m.a_durs.push(t.first().copied().unwrap_or(0.0));
                    m.a_delays.push(t.get(1).copied().unwrap_or(0.0));
                    m.a_eases.push(e.unwrap_or(EASE));
                    m.iters.push(it.unwrap_or(1.0));
                    m.dirs.push(d.unwrap_or(0));
                    m.fills.push(f.unwrap_or(0));
                    m.paused.push(ps.unwrap_or(false));
                }
                *self = Motion { props: std::mem::take(&mut self.props), durs: std::mem::take(&mut self.durs), delays: std::mem::take(&mut self.delays), eases: std::mem::take(&mut self.eases), ..m };
            }
            _ => return None,
        }
        Some(())
    }

    /// Position in `transition-property` that names the part.
    fn covers(&self, part: usize) -> Option<usize> {
        let hit = |p: &str| p == "all" || P::from_name(p).is_some_and(|p| parts_of(p).contains(&(part as u8)));
        if self.props.is_empty() { Some(0) } else { self.props.iter().rposition(|p| hit(p)) }
    }

    /// Delay, duration and easing for a part, when it takes any time.
    fn transition(&self, part: usize) -> Option<(f32, f32, Ease)> {
        if self.durs.is_empty() {
            return None;
        }
        let i = self.covers(part)?;
        let (dur, delay) = (nth(&self.durs, i, 0.0).max(0.0), nth(&self.delays, i, 0.0));
        (dur + delay > 0.0).then(|| (delay, dur, nth(&self.eases, i, EASE)))
    }

    fn timing(&self, i: usize) -> Timing {
        Timing {
            delay: nth(&self.a_delays, i, 0.0),
            dur: nth(&self.a_durs, i, 0.0).max(0.0),
            iter: nth(&self.iters, i, 1.0),
            dir: nth(&self.dirs, i, 0),
            fill: nth(&self.fills, i, 0),
            ease: Ease::Linear,
            frame_ease: nth(&self.a_eases, i, EASE),
        }
    }

    /// Value of a longhand for `getComputedStyle`.
    pub fn css(&self, name: &str) -> Option<String> {
        fn join<T>(v: &[T], d: &str, f: impl Fn(&T) -> String) -> String {
            if v.is_empty() { d.into() } else { v.iter().map(f).collect::<Vec<_>>().join(", ") }
        }
        let secs = |v: &f32| format!("{}s", v / 1000.0);
        Some(match name {
            "transition-property" => join(&self.props, "all", |s| s.to_string()),
            "transition-duration" => join(&self.durs, "0s", secs),
            "transition-delay" => join(&self.delays, "0s", secs),
            "transition-timing-function" => join(&self.eases, "ease", Ease::css),
            "animation-name" => join(&self.names, "none", |s| s.to_string()),
            "animation-duration" => join(&self.a_durs, "0s", secs),
            "animation-delay" => join(&self.a_delays, "0s", secs),
            "animation-timing-function" => join(&self.a_eases, "ease", Ease::css),
            "animation-iteration-count" => join(&self.iters, "1", |v| if v.is_infinite() { "infinite".into() } else { v.to_string() }),
            "animation-direction" => join(&self.dirs, "normal", |v| ["normal", "reverse", "alternate", "alternate-reverse"][*v as usize].into()),
            "animation-fill-mode" => join(&self.fills, "none", |v| ["none", "forwards", "backwards", "both"][*v as usize].into()),
            "animation-play-state" => join(&self.paused, "running", |v| if *v { "paused" } else { "running" }.into()),
            _ => return None,
        })
    }
}

fn calc_time(s: &str) -> Option<f32> {
    // Times become pixels for the length calculator: 1ms is 1px.
    let mut out = String::new();
    for t in s.split_inclusive([' ', '(', ')', ',', '*', '/']) {
        let end = t.len() - t.chars().next_back().filter(|c| " (),*/".contains(*c)).map_or(0, char::len_utf8);
        match time(&t[..end]) {
            Some(v) => out += &format!("{v}px{}", &t[end..]),
            None => out += t,
        }
    }
    let c = LenCtx { font: 16.0, root_font: 16.0, vw: 0.0, vh: 0.0 };
    crate::style::parse_len(&out, &c)?.resolve(0.0)
}

// ───────────────────────── interpolation ─────────────────────────

trait Lerp: Sized {
    /// `None` when there is nothing between the two values.
    fn lerp(&self, o: &Self, t: f32) -> Option<Self>;
}
impl Lerp for f32 {
    fn lerp(&self, o: &f32, t: f32) -> Option<f32> {
        Some(self + (o - self) * t)
    }
}
impl Lerp for Len {
    fn lerp(&self, o: &Len, t: f32) -> Option<Len> {
        if self == o {
            return Some(self.clone());
        }
        let calc = |l: &Len| match l {
            Len::Px(v) => Some(Calc::Px(*v)),
            Len::Pct(v) => Some(Calc::Pct(*v)),
            Len::Calc(c) => Some((**c).clone()),
            _ => None,
        };
        Some(match (self, o) {
            (Len::Px(a), Len::Px(b)) => Len::Px(a + (b - a) * t),
            (Len::Pct(a), Len::Pct(b)) => Len::Pct(a + (b - a) * t),
            (a, b) => Len::Calc(Rc::new(Calc::Add(Box::new(Calc::Mul(Box::new(calc(a)?), 1.0 - t)), Box::new(Calc::Mul(Box::new(calc(b)?), t))))),
        })
    }
}
impl Lerp for Color {
    fn lerp(&self, o: &Color, t: f32) -> Option<Color> {
        let (a, b) = (self.a as f32 * (1.0 - t), o.a as f32 * t);
        let sum = a + b;
        let c = |x: u8, y: u8| if sum <= 0.0 { 0 } else { ((x as f32 * a + y as f32 * b) / sum + 0.5).clamp(0.0, 255.0) as u8 };
        Some(Color::rgba(c(self.r, o.r), c(self.g, o.g), c(self.b, o.b), (sum + 0.5).clamp(0.0, 255.0) as u8))
    }
}
impl<T: Lerp + PartialEq + Clone> Lerp for Option<T> {
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (Some(a), Some(b)) => a.lerp(b, t).map(Some),
            (None, None) => Some(None),
            _ => None,
        }
    }
}
impl<T: Lerp> Lerp for (T, T) {
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        Some((self.0.lerp(&o.0, t)?, self.1.lerp(&o.1, t)?))
    }
}
/// `visibility`: visible for as long as either end is.
impl Lerp for bool {
    fn lerp(&self, o: &bool, t: f32) -> Option<bool> {
        Some(if t <= 0.0 { *self } else if t >= 1.0 { *o } else { *self || *o })
    }
}
impl Lerp for i32 {
    fn lerp(&self, o: &i32, t: f32) -> Option<i32> {
        Some((*self as f32 + (*o as f32 - *self as f32) * t).round() as i32)
    }
}
impl Lerp for LineHeight {
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (LineHeight::Px(a), LineHeight::Px(b)) => Some(LineHeight::Px(a.lerp(b, t)?)),
            (LineHeight::Num(a), LineHeight::Num(b)) => Some(LineHeight::Num(a.lerp(b, t)?)),
            _ => (self == o).then(|| self.clone()),
        }
    }
}
impl Lerp for SvgPaint {
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        match (self, o) {
            (SvgPaint::Color(a), SvgPaint::Color(b)) => Some(SvgPaint::Color(a.lerp(b, t)?)),
            _ => (self == o).then(|| self.clone()),
        }
    }
}
impl Lerp for Vec<Shadow> {
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        let empty = |s: &Shadow| Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, color: Some(Color::TRANSPARENT), inset: s.inset };
        (0..self.len().max(o.len()))
            .map(|i| {
                let a = self.get(i).copied().unwrap_or_else(|| empty(&o[i]));
                let b = o.get(i).copied().unwrap_or_else(|| empty(&a));
                let color = if a.color == b.color { a.color } else { Some(a.color.unwrap_or(Color::BLACK).lerp(&b.color.unwrap_or(Color::BLACK), t)?) };
                (a.inset == b.inset).then_some(Shadow { x: a.x.lerp(&b.x, t)?, y: a.y.lerp(&b.y, t)?, blur: a.blur.lerp(&b.blur, t)?.max(0.0), spread: a.spread.lerp(&b.spread, t)?, color, inset: a.inset })
            })
            .collect()
    }
}
impl Lerp for Vec<Op> {
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        (0..self.len().max(o.len()))
            .map(|i| {
                let (a, b) = (self.get(i).copied(), o.get(i).copied());
                Some(match (a.unwrap_or_else(|| o[i].neutral()), b.unwrap_or_else(|| self[i].neutral())) {
                    (Op::Blur(a), Op::Blur(b)) => Op::Blur(a.lerp(&b, t)?.max(0.0)),
                    (Op::Shadow(a), Op::Shadow(b)) => Op::Shadow(vec![a].lerp(&vec![b], t)?[0]),
                    (Op::Tone(k, a), Op::Tone(l, b)) if k == l => Op::Tone(k, a.lerp(&b, t)?),
                    _ => return None,
                })
            })
            .collect()
    }
}
impl Lerp for Vec<TfOp> {
    fn lerp(&self, o: &Self, t: f32) -> Option<Self> {
        let none = |x: &TfOp| match x {
            TfOp::Translate(..) => TfOp::Translate(Len::ZERO, Len::ZERO),
            TfOp::Scale(..) => TfOp::Scale(1.0, 1.0),
            TfOp::Rotate(_) => TfOp::Rotate(0.0),
            TfOp::Skew(..) => TfOp::Skew(0.0, 0.0),
            TfOp::Matrix(_) => TfOp::Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        };
        let one = |a: &TfOp, b: &TfOp| {
            Some(match (a, b) {
                (TfOp::Translate(a, b), TfOp::Translate(c, d)) => TfOp::Translate(a.lerp(c, t)?, b.lerp(d, t)?),
                (TfOp::Scale(a, b), TfOp::Scale(c, d)) => TfOp::Scale(a.lerp(c, t)?, b.lerp(d, t)?),
                (TfOp::Rotate(a), TfOp::Rotate(b)) => TfOp::Rotate(a.lerp(b, t)?),
                (TfOp::Skew(a, b), TfOp::Skew(c, d)) => TfOp::Skew(a.lerp(c, t)?, b.lerp(d, t)?),
                (TfOp::Matrix(a), TfOp::Matrix(b)) => TfOp::Matrix(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)),
                _ => return None,
            })
        };
        let pairs: Option<Vec<TfOp>> = (0..self.len().max(o.len()))
            .map(|i| match (self.get(i), o.get(i)) {
                (Some(a), Some(b)) => one(a, b),
                (Some(a), None) => one(a, &none(a)),
                (None, Some(b)) => one(&none(b), b),
                _ => None,
            })
            .collect();
        // Lists that do not match go through their matrices (percentages count as nothing).
        pairs.or_else(|| Some(vec![TfOp::Matrix({
            let (a, b) = (matrix(self), matrix(o));
            std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
        })]))
    }
}
fn matrix(ops: &[TfOp]) -> [f32; 6] {
    ops.iter().fold([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], |m, op| {
        let k = match op {
            TfOp::Translate(x, y) => [1.0, 0.0, 0.0, 1.0, x.or0(0.0), y.or0(0.0)],
            TfOp::Scale(x, y) => [*x, 0.0, 0.0, *y, 0.0, 0.0],
            TfOp::Rotate(a) => { let (s, c) = a.to_radians().sin_cos(); [c, s, -s, c, 0.0, 0.0] }
            TfOp::Skew(x, y) => [1.0, y.to_radians().tan(), x.to_radians().tan(), 1.0, 0.0, 0.0],
            TfOp::Matrix(k) => *k,
        };
        [m[0] * k[0] + m[2] * k[1], m[1] * k[0] + m[3] * k[1], m[0] * k[2] + m[2] * k[3], m[1] * k[2] + m[3] * k[3], m[0] * k[4] + m[2] * k[5] + m[4], m[1] * k[4] + m[3] * k[5] + m[5]]
    })
}

/// A longhand that can move.
struct Part {
    name: &'static str,
    /// Shorthands that set it.
    of: &'static str,
    same: fn(&Style, &Style) -> bool,
    /// Writes the value between two styles; false when there is none.
    mix: fn(&mut Style, &Style, &Style, f32) -> bool,
    /// Copies the value.
    copy: fn(&mut Style, &Style),
}
macro_rules! parts {
    ($($name:literal $of:literal [$($f:tt)+])*) => {
        vec![$(Part {
            name: $name,
            of: $of,
            same: |a, b| a.$($f)+ == b.$($f)+,
            mix: |s, a, b, t| match a.$($f)+.lerp(&b.$($f)+, t) { Some(v) => { s.$($f)+ = v; true } None => false },
            copy: |s, a| s.$($f)+ = a.$($f)+.clone(),
        }),*]
    };
}
/// An unset border color follows the text color.
fn border<const I: usize>(name: &'static str, of: &'static str) -> Part {
    let c = |s: &Style| s.border_color[I].unwrap_or(s.color);
    let _ = c;
    Part {
        name,
        of,
        same: |a, b| a.border_color[I].unwrap_or(a.color) == b.border_color[I].unwrap_or(b.color),
        mix: |s, a, b, t| {
            s.border_color[I] = a.border_color[I].unwrap_or(a.color).lerp(&b.border_color[I].unwrap_or(b.color), t);
            true
        },
        copy: |s, a| s.border_color[I] = a.border_color[I],
    }
}

static PARTS: LazyLock<Vec<Part>> = LazyLock::new(|| {
    let mut v = parts! {
        "opacity" "" [opacity]
        "transform" "" [transform] "translate" "scale rotate" [place] "filter" "" [filter] "backdrop-filter" "" [backdrop]
        "transform-origin" "" [transform_origin]
        "color" "" [color]
        "background-color" "background" [background]
        "width" "" [width] "height" "" [height]
        "min-width" "" [min_width] "min-height" "" [min_height]
        "max-width" "" [max_width] "max-height" "" [max_height]
        "margin-top" "margin margin-block" [margin[0]] "margin-right" "margin margin-inline" [margin[1]]
        "margin-bottom" "margin margin-block" [margin[2]] "margin-left" "margin margin-inline" [margin[3]]
        "padding-top" "padding padding-block" [padding[0]] "padding-right" "padding padding-inline" [padding[1]]
        "padding-bottom" "padding padding-block" [padding[2]] "padding-left" "padding padding-inline" [padding[3]]
        "top" "inset inset-block" [inset[0]] "right" "inset inset-inline" [inset[1]]
        "bottom" "inset inset-block" [inset[2]] "left" "inset inset-inline" [inset[3]]
        "border-top-width" "border border-top border-block border-width" [border_width[0]]
        "border-right-width" "border border-right border-inline border-width" [border_width[1]]
        "border-bottom-width" "border border-bottom border-block border-width" [border_width[2]]
        "border-left-width" "border border-left border-inline border-width" [border_width[3]]
        "border-top-left-radius" "border-radius" [radius[0]] "border-top-right-radius" "border-radius" [radius[1]]
        "border-bottom-right-radius" "border-radius" [radius[2]] "border-bottom-left-radius" "border-radius" [radius[3]]
        "box-shadow" "" [shadows]
        "visibility" "" [visible]
        "font-size" "font" [font.size] "line-height" "font" [line_height] "letter-spacing" "" [letter_spacing]
        "flex-grow" "flex" [flex_grow] "flex-shrink" "flex" [flex_shrink] "flex-basis" "flex" [flex_basis]
        "row-gap" "gap" [row_gap] "column-gap" "gap" [col_gap]
        "fill" "" [fill] "stroke" "" [stroke] "stroke-width" "" [stroke_width] "stroke-dashoffset" "" [stroke_dashoffset]
        "text-indent" "" [text_indent] "z-index" "" [z_index]
    };
    v.push(border::<0>("border-top-color", "border border-top border-block border-color"));
    v.push(border::<1>("border-right-color", "border border-right border-inline border-color"));
    v.push(border::<2>("border-bottom-color", "border border-bottom border-block border-color"));
    v.push(border::<3>("border-left-color", "border border-left border-inline border-color"));
    v.push(Part {
        name: "background-position",
        of: "background background-position-x background-position-y",
        same: |a, b| a.bg_layers.iter().map(|l| &l.pos).eq(b.bg_layers.iter().map(|l| &l.pos)),
        mix: |s, a, b, t| {
            if a.bg_layers.len() != b.bg_layers.len() {
                return false;
            }
            let v: Option<Vec<_>> = a.bg_layers.iter().zip(&b.bg_layers).map(|(x, y)| x.pos.lerp(&y.pos, t)).collect();
            let Some(v) = v else { return false };
            for (l, p) in s.bg_layers.iter_mut().zip(v) {
                l.pos = p;
            }
            true
        },
        copy: |s, a| s.bg_layers.iter_mut().zip(&a.bg_layers).for_each(|(l, m)| l.pos = m.pos.clone()),
    });
    v
});

fn parts_of(p: P) -> &'static [u8] {
    static MAP: LazyLock<HashMap<P, Vec<u8>>> = LazyLock::new(|| {
        let mut m: HashMap<P, Vec<u8>> = HashMap::new();
        for (i, p) in PARTS.iter().enumerate() {
            for n in p.of.split_whitespace().chain([p.name]) {
                m.entry(P::from_name(n).unwrap_or_else(|| panic!("property {n}"))).or_default().push(i as u8);
            }
        }
        m
    });
    MAP.get(&p).map_or(&[], |v| v)
}

// ───────────────────────── running animations ─────────────────────────

/// An element (0) or its `::before` (1) or `::after` (2).
pub type Target = (NodeId, u8);

#[derive(Debug, Clone, PartialEq)]
pub struct Timing {
    pub delay: f32,
    pub dur: f32,
    pub iter: f32,
    pub dir: u8,
    pub fill: u8,
    /// Over a whole iteration, and between two keyframes.
    pub ease: Ease,
    pub frame_ease: Ease,
}

pub type Frames = Vec<(f32, Vec<Decl>)>;

struct Frame {
    /// 0–1
    at: f32,
    ease: Option<Ease>,
    parts: Vec<u8>,
    style: Style,
}

enum What {
    Transition { part: usize, from: Rc<Style>, to: Rc<Style> },
    /// Position in `animation-name` and the name.
    Named(usize, Rc<str>),
    Script,
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Phase {
    New,
    Before,
    Active,
    After,
}

struct Run {
    id: u32,
    target: Target,
    what: What,
    timing: Timing,
    /// Timeline time at which the delay begins.
    start: f64,
    /// Local time at which it stands still.
    held: Option<f64>,
    phase: Phase,
    round: f32,
    source: Rc<Frames>,
    frames: Vec<Frame>,
    /// Style the frames were computed over.
    over: Option<Rc<Style>>,
}

impl Run {
    fn local(&self, now: f64) -> f64 {
        self.held.unwrap_or(now - self.start)
    }
    /// Phase, iteration and position in it.
    fn progress(&self, now: f64) -> (Phase, f32, f32) {
        let (t, x) = (&self.timing, (self.local(now) - self.timing.delay as f64) as f32);
        let total = if t.dur == 0.0 || t.iter == 0.0 { 0.0 } else { t.dur * t.iter };
        let (phase, turns) = if x < 0.0 {
            (Phase::Before, 0.0)
        } else if x < total {
            (Phase::Active, x / t.dur)
        } else {
            (Phase::After, if t.iter.is_finite() { t.iter } else { 1.0 })
        };
        let mut round = turns.floor();
        let mut p = turns - round;
        if phase == Phase::After && p == 0.0 && turns > 0.0 {
            (round, p) = (round - 1.0, 1.0);
        }
        let back = match t.dir {
            0 => false,
            1 => true,
            2 => round % 2.0 == 1.0,
            _ => round % 2.0 == 0.0,
        };
        (phase, round, if back { 1.0 - p } else { p })
    }
    fn shows(&self, phase: Phase) -> bool {
        match phase {
            Phase::Active => true,
            Phase::Before | Phase::New => self.timing.fill & BACKWARDS != 0,
            Phase::After => self.timing.fill & FORWARDS != 0,
        }
    }

    fn write(&self, out: &mut Style, base: &Style, now: f64) -> bool {
        let (phase, _, p) = self.progress(now);
        if !self.shows(phase) {
            return false;
        }
        let p = self.timing.ease.at(p);
        if let What::Transition { part, from, to } = &self.what {
            return (PARTS[*part].mix)(out, from, to, p);
        }
        let mut seen = 0u64;
        for i in self.frames.iter().flat_map(|f| f.parts.iter().copied()) {
            if seen & 1 << i != 0 {
                continue;
            }
            seen |= 1 << i;
            let has = |f: &&Frame| f.parts.contains(&i);
            // Missing first and last keyframes are the element's own style.
            let a = self.frames.iter().filter(has).rfind(|f| f.at <= p).or_else(|| self.frames.iter().filter(has).find(|f| p < 0.0 && f.at == 0.0));
            let b = self.frames.iter().filter(has).find(|f| f.at > p);
            let part = &PARTS[i as usize];
            let (x, y) = (a.map_or(base, |f| &f.style), b.map_or(base, |f| &f.style));
            let (s, e) = (a.map_or(0.0, |f| f.at), b.map_or(1.0, |f| f.at));
            if b.is_none() && s >= 1.0 {
                (part.copy)(out, x);
                continue;
            }
            let t = if e > s { (p - s) / (e - s) } else { 0.0 };
            let t = a.and_then(|f| f.ease.as_ref()).unwrap_or(&self.timing.frame_ease).at(t);
            if !(part.mix)(out, x, y, t) {
                (part.copy)(out, if t < 0.5 { x } else { y });
            }
        }
        seen != 0
    }
}

pub struct Event {
    pub target: Target,
    pub id: u32,
    pub kind: &'static str,
    pub name: Rc<str>,
    /// Seconds.
    pub elapsed: f32,
}

pub struct Motions {
    runs: Vec<Run>,
    clock: Instant,
    now: f64,
    /// Computed styles of the elements shown with another one.
    base: HashMap<Target, Rc<Style>>,
    pub events: Vec<Event>,
    next: u32,
}

/// Styles before a restyle.
pub struct Old {
    styles: Styles,
    shown: HashMap<Target, Rc<Style>>,
}

fn at(s: &Styles, t: Target) -> Option<&Rc<Style>> {
    match t.1 {
        0 => s.get(t.0),
        1 => s.before.get(&t.0),
        _ => s.after.get(&t.0),
    }
}
fn put(s: &mut Styles, t: Target, v: Rc<Style>) {
    match t.1 {
        0 => s.map[t.0 as usize] = Some(v),
        1 => drop(s.before.insert(t.0, v)),
        _ => drop(s.after.insert(t.0, v)),
    }
}

impl Default for Motions {
    fn default() -> Self {
        Motions { runs: vec![], clock: Instant::now(), now: 0.0, base: HashMap::new(), events: vec![], next: 1 }
    }
}

impl Motions {
    /// Whether anything still moves or waits to.
    pub fn busy(&self) -> bool {
        self.runs.iter().any(|r| r.held.is_none() && r.phase != Phase::After) || !self.events.is_empty()
    }

    fn sync(&mut self) {
        if !self.busy() {
            self.now = self.clock.elapsed().as_secs_f64() * 1000.0;
        }
    }

    /// Puts the computed styles back so that they can be brought up to date.
    pub fn lift(&mut self, styles: &mut Styles) -> Old {
        let mut shown = HashMap::new();
        for (t, b) in self.base.drain() {
            if let Some(s) = at(styles, t).cloned() {
                shown.insert(t, s);
                put(styles, t, b);
            }
        }
        Old { styles: Styles { map: styles.map.clone(), before: styles.before.clone(), after: styles.after.clone(), ..Default::default() }, shown }
    }

    /// Starts and ends animations after a restyle. `quiet` suppresses transitions.
    pub fn restyled(&mut self, dom: &Dom, set: &StyleSet, old: Old, styles: &mut Styles, quiet: bool) {
        self.sync();
        let gone: Vec<usize> = (0..self.runs.len()).filter(|&i| at(styles, self.runs[i].target).is_none_or(|s| s.display == Display::None)).collect();
        gone.into_iter().rev().for_each(|i| self.cancel(i));
        let mut look = |t: Target, new: &Rc<Style>| {
            let o = at(&old.styles, t);
            if o.is_some_and(|o| Rc::ptr_eq(o, new)) || new.motion.is_none() && o.is_none_or(|o| o.motion.is_none()) {
                return;
            }
            if let (Some(o), false) = (o.filter(|o| o.display != Display::None && new.display != Display::None), quiet) {
                self.transitions(t, o, old.shown.get(&t).unwrap_or(o), new);
            }
            self.named(t, set, new);
        };
        for (i, s) in styles.map.iter().enumerate() {
            if let Some(s) = s {
                look((i as NodeId, 0), s);
            }
        }
        styles.before.iter().for_each(|(n, s)| look((*n, 1), s));
        styles.after.iter().for_each(|(n, s)| look((*n, 2), s));
        self.show(dom, set, styles);
    }

    fn transitions(&mut self, t: Target, old: &Rc<Style>, shown: &Rc<Style>, new: &Rc<Style>) {
        for (i, part) in PARTS.iter().enumerate() {
            let run = self.runs.iter().position(|r| r.target == t && matches!(r.what, What::Transition { part, .. } if part == i));
            if run.is_none() && (part.same)(old, new) {
                continue;
            }
            let goal = run.and_then(|r| if let What::Transition { from, to, .. } = &self.runs[r].what { Some((from.clone(), to.clone())) } else { None });
            if goal.as_ref().is_some_and(|g| (part.same)(&g.1, new)) {
                if new.motion.as_ref().is_none_or(|m| m.covers(i).is_none()) {
                    self.cancel(run.unwrap());
                }
                continue;
            }
            // Turning around takes as long as the way already gone.
            let back = goal.is_some_and(|g| (part.same)(&g.0, new));
            let gone = run.filter(|_| back).map_or(1.0, |r| self.runs[r].progress(self.now).2);
            if let Some(r) = run {
                self.cancel(r);
            }
            let Some((delay, dur, ease)) = new.motion.as_ref().and_then(|m| m.transition(i)) else { continue };
            if (part.same)(shown, new) || !(part.mix)(&mut (**new).clone(), shown, new, 0.5) {
                continue;
            }
            let timing = Timing { delay, dur: dur * gone, iter: 1.0, dir: 0, fill: BACKWARDS, ease, frame_ease: Ease::Linear };
            let id = self.add(t, What::Transition { part: i, from: shown.clone(), to: new.clone() }, timing, Rc::default());
            self.events.push(Event { target: t, id, kind: "transitionrun", name: part.name.into(), elapsed: 0.0 });
        }
    }

    /// Matches the running animations of an element with its `animation-name`.
    fn named(&mut self, t: Target, set: &StyleSet, new: &Style) {
        let m = new.motion.as_ref().filter(|_| new.display != Display::None);
        let want: Vec<(usize, Rc<str>)> = m.map_or(vec![], |m| m.names.iter().cloned().enumerate().filter(|(_, n)| &**n != "none").collect());
        let kept = |r: &Run| if let What::Named(i, n) = &r.what { want.iter().any(|w| w.0 == *i && w.1 == *n) } else { true };
        let gone: Vec<usize> = (0..self.runs.len()).filter(|&i| self.runs[i].target == t && !kept(&self.runs[i])).collect();
        gone.into_iter().rev().for_each(|i| self.cancel(i));
        for (i, n) in want {
            let (timing, paused) = (m.unwrap().timing(i), nth(&m.unwrap().paused, i, false));
            let now = self.now;
            if let Some(r) = self.runs.iter_mut().find(|r| r.target == t && matches!(&r.what, What::Named(j, _) if *j == i)) {
                r.timing = timing;
                if paused != r.held.is_some() {
                    let l = r.local(now);
                    (r.start, r.held) = (now - l, paused.then_some(l));
                }
            } else if let Some(f) = set.keyframes(&n) {
                let f = Rc::new(f.iter().map(|(a, d)| (a / 100.0, d.clone())).collect());
                self.add(t, What::Named(i, n), timing, f);
                if paused {
                    self.runs.last_mut().unwrap().held = Some(0.0);
                }
            }
        }
    }

    fn add(&mut self, target: Target, what: What, timing: Timing, source: Rc<Frames>) -> u32 {
        self.sync();
        self.next += 1;
        self.runs.push(Run { id: self.next, target, what, timing, start: self.now, held: None, phase: Phase::New, round: 0.0, source, frames: vec![], over: None });
        self.next
    }

    fn cancel(&mut self, i: usize) {
        let r = self.runs.remove(i);
        let (kind, name): (_, Rc<str>) = match &r.what {
            _ if r.phase == Phase::After => return,
            What::Transition { part, .. } => ("transitioncancel", PARTS[*part].name.into()),
            What::Named(_, n) => ("animationcancel", n.clone()),
            What::Script => ("", "".into()),
        };
        let elapsed = (r.local(self.now) as f32 - r.timing.delay).max(0.0) / 1000.0;
        self.events.push(Event { target: r.target, id: r.id, kind, name, elapsed });
    }

    /// Lays the current values over the computed styles.
    fn show(&mut self, dom: &Dom, set: &StyleSet, styles: &mut Styles) {
        let mut order: Vec<usize> = (0..self.runs.len()).collect();
        order.sort_by_key(|&i| (self.runs[i].target, match self.runs[i].what { What::Transition { .. } => (0, 0), What::Named(n, _) => (1, n), What::Script => (2, 0) }));
        let mut k = 0;
        while k < order.len() {
            let t = self.runs[order[k]].target;
            let Some(base) = at(styles, t).cloned() else {
                k += 1;
                continue;
            };
            let mut out: Option<Style> = None;
            while k < order.len() && self.runs[order[k]].target == t {
                let r = &mut self.runs[order[k]];
                k += 1;
                if !matches!(r.what, What::Transition { .. }) && r.over.as_ref().is_none_or(|o| !Rc::ptr_eq(o, &base)) {
                    let parent = if t.1 == 0 { dom.flat_parent(t.0).and_then(|p| styles.get(p)).cloned() } else { styles.get(t.0).cloned() };
                    let parent = parent.unwrap_or_else(|| base.clone());
                    r.frames = r.source.iter().map(|(at, d)| {
                        let mut parts: Vec<u8> = d.iter().flat_map(|d| parts_of(d.prop).iter().copied()).collect();
                        parts.sort_unstable();
                        parts.dedup();
                        let ease = d.iter().rev().find(|d| d.prop == P::AnimationTimingFunction).and_then(|d| Ease::parse(&d.value));
                        Frame { at: *at, ease, parts, style: keyframe_style(&base, &parent, d, set, styles.root_font) }
                    }).collect();
                    r.over = Some(base.clone());
                }
                let mut s = out.take().unwrap_or_else(|| (*base).clone());
                r.write(&mut s, &base, self.now);
                out = Some(s);
            }
            if let Some(s) = out.filter(|s| *s != *base) {
                self.base.insert(t, base);
                put(styles, t, Rc::new(s));
            }
        }
    }

    /// Lays the values of now over other styles of the same document, such as those for paper.
    pub fn onto(&self, styles: &mut Styles) {
        let mut runs: Vec<&Run> = self.runs.iter().collect();
        runs.sort_by_key(|r| (r.target, match r.what { What::Transition { .. } => (0, 0), What::Named(n, _) => (1, n), What::Script => (2, 0) }));
        for r in runs {
            let Some(base) = at(styles, r.target).cloned() else { continue };
            if matches!(&r.what, What::Named(i, n) if base.motion.as_ref().is_none_or(|m| m.names.get(*i) != Some(n))) {
                continue;
            }
            let mut s = (*base).clone();
            if r.write(&mut s, &base, self.now) {
                put(styles, r.target, Rc::new(s));
            }
        }
    }

    /// Moves to the current time. Tells which elements changed.
    pub fn step(&mut self, dom: &Dom, set: &StyleSet, styles: &mut Styles) -> Vec<NodeId> {
        self.now = self.clock.elapsed().as_secs_f64() * 1000.0;
        let mut moved = vec![];
        let mut over = vec![];
        for (i, r) in self.runs.iter_mut().enumerate() {
            let (phase, round, _) = r.progress(self.now);
            if r.held.is_none() && (phase == Phase::Active || phase != r.phase) {
                moved.push(r.target.0);
            }
            let names: [&'static str; 3] = match &r.what {
                What::Transition { .. } => ["transitionstart", "", "transitionend"],
                What::Named(..) => ["animationstart", "animationiteration", "animationend"],
                What::Script => ["", "", ""],
            };
            let name = match &r.what {
                What::Transition { part, .. } => PARTS[*part].name.into(),
                What::Named(_, n) => n.clone(),
                What::Script => Rc::from(""),
            };
            let mut say = |kind, elapsed: f32| self.events.push(Event { target: r.target, id: r.id, kind, name: name.clone(), elapsed: elapsed / 1000.0 });
            // An animation that had ended and was set back begins again.
            let begins = r.phase < Phase::Active && phase >= Phase::Active || r.phase == Phase::After && phase == Phase::Active;
            if begins {
                if !names[0].is_empty() {
                    say(names[0], 0.0);
                }
            } else if phase == Phase::Active && round > r.round && !names[1].is_empty() {
                say(names[1], round * r.timing.dur);
            }
            if phase == Phase::After && r.phase != Phase::After {
                say(if names[2].is_empty() { "finish" } else { names[2] }, r.timing.dur * r.timing.iter.min(1e9));
                if matches!(r.what, What::Transition { .. }) {
                    over.push(i);
                }
            }
            (r.phase, r.round) = (phase, round);
        }
        over.into_iter().rev().for_each(|i| drop(self.runs.remove(i)));
        if !moved.is_empty() {
            self.refresh(dom, set, styles);
        }
        moved
    }

    fn refresh(&mut self, dom: &Dom, set: &StyleSet, styles: &mut Styles) {
        for (t, b) in std::mem::take(&mut self.base) {
            if at(styles, t).is_some() {
                put(styles, t, b);
            }
        }
        self.show(dom, set, styles);
    }

    // ── scripts ──

    pub fn animate(&mut self, dom: &Dom, set: &StyleSet, styles: &mut Styles, target: Target, frames: Frames, timing: Timing) -> u32 {
        let id = self.add(target, What::Script, timing, Rc::new(frames));
        self.refresh(dom, set, styles);
        id
    }

    /// Animations of an element: id, kind and name.
    pub fn list(&self, wanted: impl Fn(NodeId) -> bool) -> Vec<(u32, &'static str, Rc<str>, NodeId)> {
        let live = self.runs.iter().filter(|r| wanted(r.target.0) && (r.phase != Phase::After || r.timing.fill & FORWARDS != 0));
        live.map(|r| match &r.what {
            What::Transition { part, .. } => (r.id, "CSSTransition", PARTS[*part].name.into(), r.target.0),
            What::Named(_, n) => (r.id, "CSSAnimation", n.clone(), r.target.0),
            What::Script => (r.id, "Animation", "".into(), r.target.0),
        }).collect()
    }

    /// Local time and whether it runs (0), is held (1) or is over (2).
    pub fn state(&self, id: u32) -> Option<(f64, u8)> {
        let r = self.runs.iter().find(|r| r.id == id)?;
        let end = (r.timing.delay + r.timing.dur * r.timing.iter) as f64;
        Some((r.local(self.now).min(end.max(0.0)), if r.held.is_some() { 1 } else if r.phase == Phase::After { 2 } else { 0 }))
    }

    pub fn control(&mut self, dom: &Dom, set: &StyleSet, styles: &mut Styles, id: u32, op: &str, v: f64) {
        self.sync();
        let Some(i) = self.runs.iter().position(|r| r.id == id) else { return };
        let now = self.now;
        let r = &mut self.runs[i];
        let end = (r.timing.delay + r.timing.dur * r.timing.iter) as f64;
        match op {
            "cancel" => {
                self.runs.remove(i);
            }
            "pause" => r.held = Some(r.local(now)),
            "play" => {
                let l = r.local(now);
                // Playing again after the end starts over.
                let again = l >= end;
                (r.start, r.held) = (now - if again { 0.0 } else { l }, None);
                if again {
                    r.phase = Phase::New;
                }
            }
            "seek" => match &mut r.held {
                Some(h) => *h = v,
                None => r.start = now - v,
            },
            "finish" => (r.start, r.held) = (now - end, None),
            _ => {}
        }
        // Set back from its end, it goes on.
        if let Some(r) = self.runs.iter_mut().find(|r| r.id == id && r.phase == Phase::After) {
            if r.progress(now).0 != Phase::After {
                r.phase = Phase::New;
            }
        }
        self.refresh(dom, set, styles);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing() {
        let at = |s: &str, t: f32| (Ease::parse(s).unwrap().at(t) * 1000.0).round();
        assert_eq!([at("ease", 0.5), at("ease-in-out", 0.5), at("linear", 0.25)], [802.0, 500.0, 250.0]);
        assert_eq!([at("steps(4)", 0.49), at("steps(4, start)", 0.49), at("steps(2, jump-none)", 0.6), at("steps(4)", 1.0)], [250.0, 500.0, 1000.0, 1000.0]);
        assert_eq!([at("linear(0, 0.5 20%, 1)", 0.1), at("linear(0, 0.5 20%, 1)", 0.6)], [250.0, 750.0]);
        assert!(Ease::parse("cubic-bezier(2,0,0,1)").is_none() && Ease::parse("fade").is_none());
    }

    #[test]
    fn shorthands() {
        let mut m = Motion::default();
        m.set(P::Transition, "opacity .3s ease-in 50ms, transform calc(2 * 100ms)").unwrap();
        assert_eq!((m.durs.clone(), m.delays.clone()), (vec![300.0, 200.0], vec![50.0, 0.0]));
        m.set(P::Animation, "2s linear infinite alternate spin, .5s both cubic-bezier(.1,.2,.3,1) in").unwrap();
        assert_eq!((m.css("animation-name").unwrap(), m.css("animation-iteration-count").unwrap(), m.fills.clone(), m.dirs.clone()), ("spin, in".into(), "infinite, 1".into(), vec![0, 3], vec![2, 0]));
        assert_eq!(m.css("transition-duration").unwrap(), "0.3s, 0.2s");
    }

    #[test]
    fn values_in_between() {
        assert_eq!(Len::Px(10.0).lerp(&Len::Pct(50.0), 0.5).unwrap().resolve(100.0), Some(30.0));
        assert!(Len::Auto.lerp(&Len::Px(5.0), 0.5).is_none());
        // Fading from transparent keeps the hue.
        assert_eq!(Color::TRANSPARENT.lerp(&Color::rgb(200, 0, 0), 0.5), Some(Color::rgba(200, 0, 0, 128)));
        let (a, b) = (vec![], vec![TfOp::Translate(Len::Px(10.0), Len::ZERO), TfOp::Scale(2.0, 2.0)]);
        assert_eq!(a.lerp(&b, 0.5), Some(vec![TfOp::Translate(Len::Px(5.0), Len::ZERO), TfOp::Scale(1.5, 1.5)]));
    }
}

//! Computed styles: selector matching with a bucketed rule index, cascade,
//! inheritance, custom properties and value parsing.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use crate::css::{
    num, within,
    AttrOp, Color, Comb, Compound, Decl, LenCtx, MediaEnv, P, PseudoEl, Selector, Simple, Stylesheet, angle,
    media_matches, parse_color, parse_declarations, parse_stylesheet, parse_url, split_top, split_ws, unquote,
};
use crate::dom::{DOCUMENT, Dom, NodeId, NodeKind, mark};
use crate::motion::Motion;
use crate::fonts;

const UA_CSS: &str = r#"
head,title,meta,link,style,script,noscript,template,base,param,source,track,area,datalist,noembed,noframes,rp,[hidden]{display:none}
input[type=hidden i]{display:none!important}
html,body,div,section,article,main,header,footer,nav,aside,figure,figcaption,form,fieldset,details,summary,dl,dt,dd,address,dialog,center,h1,h2,h3,h4,h5,h6,hgroup,p,ul,ol,menu,dir,pre,blockquote,hr,legend,search,optgroup,option,xmp,listing,frameset,frame{display:block}
body{margin:8px}
h1{font-size:2em;margin:.67em 0;font-weight:bold}
h2{font-size:1.5em;margin:.83em 0;font-weight:bold}
h3{font-size:1.17em;margin:1em 0;font-weight:bold}
h4{margin:1.33em 0;font-weight:bold}
h5{font-size:.83em;margin:1.67em 0;font-weight:bold}
h6{font-size:.67em;margin:2.33em 0;font-weight:bold}
p,dl{margin:1em 0}
ul,ol,menu,dir{margin:1em 0;padding-left:40px;list-style-type:disc}
ol{list-style-type:decimal}
ul ul,ol ul{list-style-type:circle}
ul ul ul,ol ul ul,ul ol ul,ol ol ul{list-style-type:square}
ul ul,ul ol,ol ul,ol ol{margin-top:0;margin-bottom:0}
li{display:list-item}
dd{margin-left:40px}
blockquote,figure{margin:1em 40px}
pre,listing,xmp{white-space:pre;margin:1em 0}
g,path,rect,circle,ellipse,line,polygon,polyline,text,use{transform-origin:0 0}
pre,code,kbd,samp,tt,xmp,listing{font-family:monospace}
hr{overflow:hidden;border:1px inset #808080;margin:.5em auto;color:gray;height:0;box-sizing:content-box}
center{text-align:-webkit-center}
b,strong{font-weight:bolder}
i,em,cite,var,dfn,address{font-style:italic}
small{font-size:smaller}
big{font-size:larger}
sub{vertical-align:sub;font-size:smaller}
sup{vertical-align:super;font-size:smaller}
u,ins{text-decoration:underline}
s,strike,del{text-decoration:line-through}
mark{background-color:yellow;color:black}
nobr{white-space:nowrap}
nobr wbr{white-space:normal}
abbr[title]{text-decoration:underline}
a:any-link{color:linktext;text-decoration:underline;cursor:pointer}
table{display:table;border-spacing:2px;border-collapse:separate;box-sizing:border-box;text-indent:0}
@media (-oxide-quirks){table{line-height:normal;font-size:medium;font-weight:normal;font-style:normal;white-space:normal;text-align:start}}
caption{display:table-caption;text-align:-webkit-center}
colgroup{display:table-column-group}
col{display:table-column}
tr{display:table-row;vertical-align:inherit}
thead{display:table-header-group;vertical-align:middle}
tbody{display:table-row-group;vertical-align:middle}
tfoot{display:table-footer-group;vertical-align:middle}
td,th{display:table-cell;padding:1px;vertical-align:inherit}
th{font-weight:bold;text-align:-internal-center}
img,video,canvas,iframe,object,embed,audio{display:inline-block}
svg{display:inline-block;overflow:hidden}
audio:not([controls]){display:none}
fieldset{margin:0 2px;padding:.35em .75em .625em;border:2px groove light-dark(#c0c0c0,#6b6b6b);min-width:min-content}
legend{padding:0 2px}
input,textarea,select,button{margin:0;font-family:Arial;font-size:13.3333px;font-weight:400;font-style:normal;line-height:normal;letter-spacing:normal;text-transform:none;text-indent:0;text-align:start;color:fieldtext;white-space:normal}
input,textarea,select,button,meter,progress{display:inline-block;appearance:auto}
input,textarea{background-color:field;border:2px inset light-dark(#767676,#858585);padding:1px 2px;cursor:text}
textarea{font-family:monospace;padding:2px;border-width:1px;white-space:pre-wrap;overflow-wrap:break-word;overflow:auto}
input[type=checkbox i],input[type=radio i]{margin:3px 3px 3px 4px;padding:0;border:0;background-color:transparent;box-sizing:border-box;cursor:default}
input[type=radio i]{margin:3px 3px 0 5px}
input[type=range i]{margin:2px;padding:0;border:0;background:transparent}
input[type=image i]{padding:0;border:0;background:transparent;cursor:pointer}
input[type=color i]{box-sizing:border-box;width:50px;height:27px;border-width:1px}
button,input[type=submit i],input[type=button i],input[type=reset i]{background-color:buttonface;border:2px outset buttonborder;border-radius:3px;padding:1px 6px;text-align:center;box-sizing:border-box;cursor:default;color:buttontext;white-space:nowrap}
button{white-space:normal}
select{background-color:field;border:1px solid light-dark(#767676,#858585);padding:0;box-sizing:border-box;white-space:pre;cursor:default}
select option,select optgroup{display:none}
progress,meter{width:10em;height:1em;background:light-dark(#e6e6e6,#3b3b3b);vertical-align:-0.2em}
meter{width:5em}
input:disabled,button:disabled,select:disabled,textarea:disabled{color:light-dark(#808080,#aaa)}
dialog{display:block;position:absolute;left:0;right:0;width:fit-content;height:fit-content;margin:auto;border:solid;padding:1em;background:canvas;color:canvastext}
dialog:modal{position:fixed;top:0;bottom:0;max-width:calc(100% - 6px - 2em);max-height:calc(100% - 6px - 2em);overflow:auto}
[popover]{position:fixed;inset:0;width:fit-content;height:fit-content;margin:auto;border:solid;padding:.25em;overflow:auto;background:canvas;color:canvastext}
dialog:not([open]),details:not([open])>:not(summary),[popover]:not(:popover-open):not(dialog[open]){display:none}
::backdrop{display:block;position:fixed;inset:0;pointer-events:none}
dialog::backdrop{background:rgba(0,0,0,.1)}
:fullscreen:not(:root){position:fixed!important;inset:0!important;margin:0!important;box-sizing:border-box!important;min-width:0!important;max-width:none!important;min-height:0!important;max-height:none!important;width:100%!important;height:100%!important;transform:none!important;object-fit:contain}
iframe:fullscreen{border:none!important;padding:0!important}
:fullscreen::backdrop{background:#000}
summary{display:list-item;list-style:inside disclosure-closed;cursor:pointer}
details[open]>summary{list-style-type:disclosure-open}
slot{display:contents}
ruby{display:inline}rt{font-size:50%}
iframe{border:2px inset}
marquee{display:inline-block}
"#;

// ───────────────────────────── value types ─────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum Len {
    Auto,
    Px(f32),
    Pct(f32),
    Calc(Rc<Calc>),
    MinContent,
    MaxContent,
    FitContent,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Calc {
    Num(f32),
    Px(f32),
    Pct(f32),
    Add(Box<Calc>, Box<Calc>),
    Mul(Box<Calc>, f32),
    Min(Vec<Calc>),
    Max(Vec<Calc>),
}

impl Calc {
    fn eval(&self, base: f32) -> f32 {
        match self {
            Calc::Num(v) | Calc::Px(v) => *v,
            Calc::Pct(p) => base * p / 100.0,
            Calc::Add(a, b) => a.eval(base) + b.eval(base),
            Calc::Mul(a, k) => a.eval(base) * k,
            Calc::Min(v) => v.iter().map(|c| c.eval(base)).fold(f32::INFINITY, f32::min),
            Calc::Max(v) => v.iter().map(|c| c.eval(base)).fold(f32::NEG_INFINITY, f32::max),
        }
    }
    fn has_pct(&self) -> bool {
        match self {
            Calc::Pct(_) => true,
            Calc::Add(a, b) => a.has_pct() || b.has_pct(),
            Calc::Mul(a, _) => a.has_pct(),
            Calc::Min(v) | Calc::Max(v) => v.iter().any(Calc::has_pct),
            _ => false,
        }
    }
    fn is_num(&self) -> bool {
        match self {
            Calc::Num(_) => true,
            Calc::Add(a, _) => a.is_num(),
            Calc::Mul(a, _) => a.is_num(),
            Calc::Min(v) | Calc::Max(v) => v.iter().all(Calc::is_num),
            _ => false,
        }
    }
}

impl Len {
    pub const ZERO: Len = Len::Px(0.0);
    /// Resolves against a definite basis; keywords yield `None`.
    pub fn resolve(&self, base: f32) -> Option<f32> {
        match self {
            Len::Px(v) => Some(*v),
            Len::Pct(p) => Some(base * p / 100.0),
            Len::Calc(c) => Some(within(c.eval(base))),
            _ => None,
        }
    }
    /// Percentages against an indefinite basis yield `None`.
    pub fn resolve_opt(&self, base: Option<f32>) -> Option<f32> {
        match (self, base) {
            (Len::Px(v), _) => Some(*v),
            (Len::Pct(_) | Len::Calc(_), Some(b)) => self.resolve(b),
            _ => None,
        }
    }
    pub fn or0(&self, base: f32) -> f32 {
        self.resolve(base).unwrap_or(0.0)
    }
    pub fn is_auto(&self) -> bool {
        matches!(self, Len::Auto)
    }
    pub fn is_pct(&self) -> bool {
        matches!(self, Len::Pct(_) | Len::Calc(_))
    }
}

/// Splits a value into its parts, which need no space after a bracket or string: `url(a)no-repeat`.
pub fn words(v: &str) -> Vec<&str> {
    let list = split_ws(v);
    if !v.contains([')', ']', '"', '\'', '#']) {
        return list;
    }
    let mut out = Vec::with_capacity(list.len());
    for t in list {
        let b = t.as_bytes();
        let (mut depth, mut from, mut i) = (0, 0, 0);
        while i < b.len() {
            let starts = depth == 0 && i > from;
            let mut ends = false;
            match b[i] {
                b'\\' => i += 1,
                q @ (b'"' | b'\'') => {
                    if starts {
                        out.push(&t[from..i]);
                        from = i;
                    }
                    i += 1;
                    while i < b.len() && b[i] != q {
                        i += if b[i] == b'\\' { 2 } else { 1 };
                    }
                    ends = depth == 0;
                }
                b'#' if starts => {
                    out.push(&t[from..i]);
                    from = i;
                }
                b'[' if starts => {
                    out.push(&t[from..i]);
                    from = i;
                    depth += 1;
                }
                b'(' | b'[' => depth += 1,
                b')' | b']' => {
                    depth -= 1;
                    ends = depth == 0;
                }
                _ => {}
            }
            i += 1;
            if ends && i < b.len() {
                out.push(&t[from..i]);
                from = i;
            }
        }
        out.push(&t[from..]);
    }
    out
}

/// Value of a calculation with nothing but numbers.
pub fn calc_number(v: &str) -> Option<f32> {
    number(v, &LenCtx { font: 16.0, root_font: 16.0, vw: 0.0, vh: 0.0 })
}

/// Value of a calculation with percentages.
pub fn calc_percent(v: &str) -> Option<f32> {
    parse_len(v, &LenCtx { font: 16.0, root_font: 16.0, vw: 0.0, vh: 0.0 }).filter(Len::is_pct)?.resolve(100.0)
}

pub fn parse_len(s: &str, c: &LenCtx) -> Option<Len> {
    let s = s.trim();
    match s {
        "0" => return Some(Len::ZERO),
        "auto" | "none" | "normal" => return Some(Len::Auto),
        "min-content" | "-webkit-min-content" => return Some(Len::MinContent),
        "max-content" | "-webkit-max-content" => return Some(Len::MaxContent),
        "fit-content" | "-webkit-fit-content" => return Some(Len::FitContent),
        "-webkit-fill-available" | "stretch" => return Some(Len::Pct(100.0)),
        _ => {}
    }
    if s.contains('(') {
        let v = parse_calc(s, c)?;
        if v.is_num() && v.eval(0.0) != 0.0 {
            return None;
        }
        return Some(if v.has_pct() { Len::Calc(Rc::new(v)) } else { Len::Px(within(v.eval(0.0))) });
    }
    match parse_dim(s, c)? {
        Calc::Px(v) => Some(Len::Px(v)),
        Calc::Pct(v) => Some(Len::Pct(v)),
        Calc::Num(0.0) => Some(Len::ZERO),
        _ => None,
    }
}

fn parse_dim(s: &str, c: &LenCtx) -> Option<Calc> {
    let b = s.as_bytes();
    let mut e = 0;
    while e < b.len() {
        let ch = b[e];
        let exp = matches!(ch, b'e' | b'E') && b.get(e + 1).is_some_and(|x| x.is_ascii_digit() || (*x == b'-' && b.get(e + 2).is_some_and(u8::is_ascii_digit)));
        if ch.is_ascii_digit() || ch == b'.' || ((ch == b'-' || ch == b'+') && (e == 0 || matches!(b[e - 1], b'e' | b'E'))) || exp {
            e += 1;
        } else {
            break;
        }
    }
    let n = num(s.get(..e)?)?;
    let unit = s[e..].to_ascii_lowercase();
    let px = match unit.as_str() {
        "" => return Some(Calc::Num(n)),
        "%" => return Some(Calc::Pct(n)),
        "px" => n,
        "em" => n * c.font,
        "rem" => n * c.root_font,
        "vw" | "svw" | "dvw" | "lvw" | "vi" | "svi" | "dvi" | "lvi" | "cqw" | "cqi" => n * c.vw / 100.0,
        "vh" | "svh" | "dvh" | "lvh" | "vb" | "svb" | "dvb" | "lvb" | "cqh" | "cqb" => n * c.vh / 100.0,
        "vmin" | "svmin" | "dvmin" | "lvmin" | "cqmin" => n * c.vw.min(c.vh) / 100.0,
        "vmax" | "svmax" | "dvmax" | "lvmax" | "cqmax" => n * c.vw.max(c.vh) / 100.0,
        "ch" | "ex" => n * c.font * 0.5,
        "cap" => n * c.font * 0.7,
        "ic" => n * c.font,
        "lh" | "rlh" => n * c.font * 1.2,
        "pt" => n * 4.0 / 3.0,
        "pc" => n * 16.0,
        "in" => n * 96.0,
        "cm" => n * 96.0 / 2.54,
        "mm" => n * 96.0 / 25.4,
        "q" => n * 96.0 / 101.6,
        "deg" => return Some(Calc::Num(n)),
        "rad" => return Some(Calc::Num(n.to_degrees())),
        "turn" => return Some(Calc::Num(n * 360.0)),
        _ => return None,
    };
    Some(Calc::Px(px))
}

fn parse_calc(s: &str, c: &LenCtx) -> Option<Calc> {
    let toks = calc_tokens(s);
    if toks.len() > 5000 {
        return None;
    }
    let mut i = 0;
    let v = calc_sum(&toks, &mut i, c)?;
    if i == toks.len() { Some(v) } else { None }
}

fn calc_tokens(s: &str) -> Vec<String> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            c if c.is_ascii_whitespace() => i += 1,
            c @ (b'(' | b')' | b',' | b'*' | b'/') => {
                out.push((c as char).to_string());
                i += 1;
            }
            c @ (b'+' | b'-')
                if b.get(i + 1).is_some_and(|x| x.is_ascii_whitespace() || *x == b'(')
                    && out.last().is_some_and(|t| !matches!(t.as_str(), "(" | "," | "*" | "/" | "+" | "-")) =>
            {
                out.push((c as char).to_string());
                i += 1;
            }
            _ => {
                let st = i;
                i += 1;
                while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'(' | b')' | b',' | b'*' | b'/') {
                    if b[i] == b'+' && !matches!(b[i - 1], b'e') {
                        break;
                    }
                    i += 1;
                }
                out.push(String::from_utf8_lossy(&b[st..i]).to_ascii_lowercase());
            }
        }
    }
    out
}

fn calc_sum(t: &[String], i: &mut usize, c: &LenCtx) -> Option<Calc> {
    let mut a = calc_prod(t, i, c)?;
    while let Some(op) = t.get(*i).filter(|x| *x == "+" || *x == "-") {
        *i += 1;
        let b = calc_prod(t, i, c)?;
        // Lengths and plain numbers do not mix.
        (a.is_num() == b.is_num()).then_some(())?;
        a = Calc::Add(Box::new(a), Box::new(if op == "-" { Calc::Mul(Box::new(b), -1.0) } else { b }));
    }
    Some(a)
}

fn calc_prod(t: &[String], i: &mut usize, c: &LenCtx) -> Option<Calc> {
    let mut a = calc_atom(t, i, c)?;
    while let Some(op) = t.get(*i).filter(|x| *x == "*" || *x == "/") {
        *i += 1;
        let b = calc_atom(t, i, c)?;
        a = if op == "/" {
            let d = b.eval(0.0);
            Calc::Mul(Box::new(a), if d == 0.0 { 1e9f32.copysign(d) } else { 1.0 / d })
        } else if b.is_num() {
            Calc::Mul(Box::new(a), b.eval(0.0))
        } else {
            Calc::Mul(Box::new(b), a.eval(0.0))
        };
    }
    Some(a)
}

/// Whether an argument is an angle: those are numbers of degrees here, and what has no unit are radians.
fn angles(t: &[String]) -> bool {
    let mut i = 0;
    while i < t.len() {
        let x = t[i].as_str();
        i += 1;
        match x {
            "asin" | "acos" | "atan" | "atan2" => return true,
            // Their results have no unit, whatever is in them.
            "sin" | "cos" | "tan" | "sign" | "sqrt" | "exp" | "pow" | "log" => {
                let mut open = 0;
                while let Some(y) = t.get(i) {
                    open += (y == "(") as i32 - (y == ")") as i32;
                    i += 1;
                    if open <= 0 {
                        break;
                    }
                }
            }
            _ if x.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '+')) && ["deg", "rad", "turn"].iter().any(|u| x.ends_with(u)) => return true,
            _ => {}
        }
    }
    false
}

fn calc_atom(t: &[String], i: &mut usize, c: &LenCtx) -> Option<Calc> {
    if crate::limits::deep() {
        return None;
    }
    let tok = t.get(*i)?;
    *i += 1;
    if tok == "(" {
        let v = calc_sum(t, i, c)?;
        (t.get(*i)? == ")").then_some(())?;
        *i += 1;
        return Some(v);
    }
    if tok == "-" {
        return Some(Calc::Mul(Box::new(calc_atom(t, i, c)?), -1.0));
    }
    if t.get(*i).is_some_and(|x| x == "(") {
        *i += 1;
        let from = *i;
        let mut args = Vec::new();
        let mut more = t.get(*i)? != ")";
        while more {
            match t[*i].as_str() {
                "none" => {
                    *i += 1;
                    args.push(Calc::Px(f32::INFINITY));
                }
                // Rounding strategy keywords of round() are ignored.
                "nearest" | "up" | "down" | "to-zero" if tok == "round" => *i += 1,
                _ => args.push(calc_sum(t, i, c)?),
            }
            more = match t.get(*i)?.as_str() {
                "," => {
                    *i += 1;
                    t.get(*i)?;
                    true
                }
                ")" => false,
                _ => return None,
            };
        }
        let degrees = angles(&t[from..*i]);
        *i += 1;
        let val = |k: usize| args.get(k).map(|a| a.eval(0.0));
        let one = |f: fn(f32) -> f32| Some(Calc::Num(f(val(0).filter(|_| args.len() == 1 && args[0].is_num())?)));
        let angle = |f: fn(f32) -> f32| Some(Calc::Num(f(val(0).filter(|_| args.len() == 1 && args[0].is_num()).map(|a| if degrees { a.to_radians() } else { a })?)));
        let like = |v: f32| Some(if args[0].is_num() { Calc::Num(v) } else { Calc::Px(v) });
        return match tok.as_str() {
            "calc" | "-webkit-calc" | "-moz-calc" if args.len() == 1 => args.into_iter().next(),
            "min" | "max" if args.is_empty() || args.iter().any(|a| a.is_num() != args[0].is_num()) => None,
            "min" => Some(Calc::Min(args)),
            "max" => Some(Calc::Max(args)),
            "sin" => angle(f32::sin),
            "cos" => angle(f32::cos),
            "tan" => angle(f32::tan),
            "asin" => one(|x| x.asin().to_degrees()),
            "acos" => one(|x| x.acos().to_degrees()),
            "atan" => one(|x| x.atan().to_degrees()),
            "atan2" if args.len() == 2 => Some(Calc::Num(val(0)?.atan2(val(1)?).to_degrees())),
            "sqrt" => one(f32::sqrt),
            "exp" => one(f32::exp),
            "pow" if args.len() == 2 => Some(Calc::Num(val(0)?.powf(val(1)?))),
            "log" if args.len() == 2 => Some(Calc::Num(val(0)?.log(val(1)?))),
            "log" => one(f32::ln),
            "hypot" if !args.is_empty() => like(args.iter().map(|a| a.eval(0.0).powi(2)).sum::<f32>().sqrt()),
            "sign" if args.len() == 1 => val(0).map(|v| Calc::Num(if v == 0.0 { 0.0 } else { v.signum() })),
            "clamp" if args.len() == 3 => {
                let mut it = args.into_iter();
                let (lo, v, hi) = (it.next()?, it.next()?, it.next()?);
                Some(Calc::Max(vec![lo, Calc::Min(vec![v, hi])]))
            }
            "abs" if args.len() == 1 => Some(Calc::Max(vec![args[0].clone(), Calc::Mul(Box::new(args[0].clone()), -1.0)])),
            "round" | "mod" | "rem" if args.len() == 2 => {
                let (a, b) = (args[0].eval(0.0), args[1].eval(0.0));
                let v = if b == 0.0 { a } else if tok == "round" { (a / b).round() * b } else { a % b };
                Some(if args[0].is_num() { Calc::Num(v) } else { Calc::Px(v) })
            }
            _ => None,
        };
    }
    match tok.as_str() {
        "infinity" => Some(Calc::Num(1e9)),
        "-infinity" => Some(Calc::Num(-1e9)),
        "pi" => Some(Calc::Num(std::f32::consts::PI)),
        _ => parse_dim(tok, c),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    None,
    Contents,
    Block,
    ListItem,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    Table,
    InlineTable,
    RowGroup,
    HeaderGroup,
    FooterGroup,
    Row,
    Cell,
    Caption,
    Column,
    FlowRoot,
}
impl Display {
    /// A row of a table or a group of them.
    pub fn rows(self) -> bool {
        matches!(self, Display::Row | Display::RowGroup | Display::HeaderGroup | Display::FooterGroup)
    }
    pub fn inline_level(self) -> bool {
        matches!(self, Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable)
    }
    pub fn blockify(self) -> Self {
        match self {
            Display::Inline | Display::InlineBlock => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            Display::InlineTable => Display::Table,
            Display::Cell | Display::Row | Display::RowGroup | Display::HeaderGroup | Display::FooterGroup | Display::Caption => Display::Block,
            d => d,
        }
    }
    pub fn css(self) -> &'static str {
        match self {
            Display::None => "none",
            Display::Contents => "contents",
            Display::Block => "block",
            Display::ListItem => "list-item",
            Display::Inline => "inline",
            Display::InlineBlock => "inline-block",
            Display::Flex => "flex",
            Display::InlineFlex => "inline-flex",
            Display::Grid => "grid",
            Display::InlineGrid => "inline-grid",
            Display::Table => "table",
            Display::InlineTable => "inline-table",
            Display::RowGroup => "table-row-group",
            Display::HeaderGroup => "table-header-group",
            Display::FooterGroup => "table-footer-group",
            Display::Row => "table-row",
            Display::Cell => "table-cell",
            Display::Caption => "table-caption",
            Display::Column => "table-column",
            Display::FlowRoot => "flow-root",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    None,
    Left,
    Right,
    Both,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Hidden,
    Scroll,
    Auto,
    /// Cuts the contents off, but nothing can scroll them.
    Clip,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Start,
    Left,
    Center,
    Right,
    Justify,
    /// `-webkit-center` and its like also move block children.
    BlockCenter,
    BlockLeft,
    BlockRight,
    End,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Nowrap,
    Pre,
    PreWrap,
    PreLine,
}
impl WhiteSpace {
    pub fn wraps(self) -> bool {
        !matches!(self, WhiteSpace::Nowrap | WhiteSpace::Pre)
    }
    pub fn collapses(self) -> bool {
        matches!(self, WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine)
    }
    pub fn keeps_newlines(self) -> bool {
        matches!(self, WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::PreLine)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Upper,
    Lower,
    Capitalize,
}
#[derive(Debug, Clone, PartialEq)]
pub enum VAlign {
    Baseline,
    Sub,
    Super,
    Top,
    Middle,
    Bottom,
    TextTop,
    TextBottom,
    Len(Len),
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    Normal,
    Num(f32),
    Px(f32),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Auto,
    Normal,
    Stretch,
    Start,
    Center,
    End,
    Baseline,
    Between,
    Around,
    Evenly,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexWrap {
    No,
    Wrap,
    Reverse,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectFit {
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TrackSize {
    Len(Len),
    Fr(f32),
    /// `fit-content(limit)`
    Fit(Len),
}
impl TrackSize {
    /// The size in pixels, if it has one that depends on nothing.
    pub fn px(&self) -> Option<f32> {
        if let TrackSize::Len(Len::Px(p)) = self { Some(*p) } else { None }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub min: TrackSize,
    pub max: TrackSize,
}
impl Track {
    /// The factor of a flexible track.
    pub fn fr(&self) -> Option<f32> {
        if let TrackSize::Fr(f) = self.max { Some(f) } else { None }
    }
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Template {
    pub tracks: Vec<Track>,
    /// (index in `tracks` where the auto repeat is spliced, repeated tracks, auto-fit)
    pub auto_repeat: Option<(usize, Vec<Track>, bool)>,
    /// Named lines: (line index, name)
    pub names: Vec<(usize, String)>,
}
#[derive(Debug, Clone, PartialEq)]
pub enum GridLine {
    Auto,
    Line(i32),
    Span(usize),
    Named(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum BgImage {
    Url(Rc<str>),
    Gradient(Rc<Gradient>),
}
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub shape: GradShape,
    pub stops: Vec<(Color, Option<Len>)>,
    pub center: (Len, Len),
    pub repeat: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub enum GradShape {
    /// The CSS angle in degrees.
    Linear(f32),
    /// Towards a corner.
    Corner(f32, f32),
    /// Starting angle in degrees.
    Conic(f32),
    Radial { circle: bool, size: GradSize },
}
#[derive(Debug, Clone, PartialEq)]
pub enum GradSize {
    /// Reaches the side or corner that is farthest or closest.
    To { corner: bool, far: bool },
    Len(Len, Len),
}
#[derive(Debug, Clone, PartialEq)]
pub enum BgSize {
    Auto,
    Cover,
    Contain,
    Len(Len, Len),
}
#[derive(Debug, Clone, PartialEq)]
pub struct BgLayer {
    pub image: BgImage,
    pub pos: (Len, Len),
    pub size: BgSize,
    pub repeat: (bool, bool),
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Option<Color>,
    pub inset: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub enum TfOp {
    Translate(Len, Len),
    Scale(f32, f32),
    Rotate(f32),
    Skew(f32, f32),
    Matrix([f32; 6]),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontSpec {
    pub family: u16,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    /// Number of the settings for a variable font, see `fonts::axes`.
    pub axes: u16,
}

/// Custom properties: what an element sets itself, on top of what it inherits.
#[derive(Debug, Clone, Default)]
pub struct Vars {
    /// `None` marks properties that were taken away.
    own: HashMap<Arc<str>, Option<Arc<str>>>,
    /// Those that are not passed on. Nothing else is in such a table.
    local: HashMap<Arc<str>, Arc<str>>,
    up: Option<Rc<Vars>>,
    depth: u32,
}

impl Vars {
    pub fn get(&self, name: &str) -> Option<&Arc<str>> {
        if let Some(x) = self.local.get(name) {
            return Some(x);
        }
        let mut v = self;
        loop {
            match (v.own.get(name), &v.up) {
                (Some(x), _) => return x.as_ref(),
                (None, Some(u)) => v = u,
                (None, None) => return None,
            }
        }
    }
    /// The tables one after the other, for messages.
    #[cfg(debug_assertions)]
    pub fn chain(&self) -> Vec<Vec<String>> {
        std::iter::successors(Some(self), |v| v.up.as_deref()).map(|v| v.own.iter().map(|x| format!("{x:?}")).chain(v.local.iter().map(|x| format!("local {x:?}"))).collect()).collect()
    }
    /// What the children of an element with these get.
    fn handed_down(self: &Rc<Vars>) -> Rc<Vars> {
        match &self.up {
            Some(u) if !self.local.is_empty() => u.clone(),
            _ => self.clone(),
        }
    }
    fn finish(mut self) -> Rc<Vars> {
        let local = std::mem::take(&mut self.local);
        let base = match self.up.take_if(|_| self.own.is_empty()) {
            Some(u) => u,
            None => Rc::new(self),
        };
        if local.is_empty() { base } else { Rc::new(Vars { local, depth: base.depth + 1, up: Some(base), ..Default::default() }) }
    }
    fn over(up: &Rc<Vars>) -> Vars {
        if up.depth < 12 {
            return Vars { up: Some(up.clone()), depth: up.depth + 1, ..Default::default() };
        }
        // Long chains become one table.
        let mut own = HashMap::new();
        let mut v = Some(up);
        while let Some(x) = v {
            for (k, val) in &x.own {
                own.entry(k.clone()).or_insert_with(|| val.clone());
            }
            v = x.up.as_ref();
        }
        own.retain(|_, v| v.is_some());
        Vars { own, ..Default::default() }
    }
}
impl PartialEq for Vars {
    fn eq(&self, o: &Vars) -> bool {
        let same = match (&self.up, &o.up) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        };
        same && self.own == o.own && self.local == o.local
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    // Inherited
    pub color: Color,
    pub font: FontSpec,
    /// The word that the size of the font comes from, as its place in `SIZES`.
    pub size_word: Option<u8>,
    /// Whether an absolute length went into the size of the font.
    pub size_fixed: bool,
    /// Whether the font is `monospace` and nothing else, which is smaller than others.
    pub mono: bool,
    pub line_height: LineHeight,
    pub letter_spacing: f32,
    pub text_align: TextAlign,
    pub text_indent: Len,
    pub text_transform: TextTransform,
    /// The language has a dotted and a dotless i, which are different letters.
    pub two_i: bool,
    pub white_space: WhiteSpace,
    pub break_all: bool,
    /// `word-break: keep-all`
    pub keep_all: bool,
    pub break_word: bool,
    pub visible: bool,
    pub list_type: ListType,
    /// The mark of a list item is a part of its text.
    pub list_inside: bool,
    pub cursor: Cursor,
    pub pointer_events: bool,
    /// `color-scheme` as it is written, and whether that makes the element a dark one.
    pub scheme: Option<Arc<str>>,
    /// `print-color-adjust`: keeps its colours on paper.
    pub exact: bool,
    pub dark: bool,
    pub border_collapse: bool,
    pub border_spacing: (f32, f32),
    pub fill: Option<SvgPaint>,
    pub stroke: Option<SvgPaint>,
    pub stroke_width: Option<f32>,
    pub stroke_dashoffset: Option<f32>,
    pub svg: Option<Rc<crate::svg::More>>,
    pub vars: Rc<Vars>,
    /// Decoration lines (bit 1 underline, 2 line-through, 4 overline) propagated to inline content.
    pub deco: u8,
    pub deco_color: Option<Color>,
    /// Number of styles this one inherits from in turn.
    pub depth: u16,
    // Non-inherited
    pub display: Display,
    /// Display before blockification (needed for static position of abspos boxes).
    pub orig_inline: bool,
    /// What `float` said, also where it has no effect.
    pub floats: bool,
    pub position: Position,
    pub float: Side,
    pub clear: Side,
    pub background: Color,
    pub bg_layers: Vec<BgLayer>,
    pub bg_clip_text: bool,
    pub margin: [Len; 4],
    pub padding: [Len; 4],
    pub border_width: [f32; 4],
    pub border_style: [BorderStyle; 4],
    pub border_color: [Option<Color>; 4],
    pub radius: [Len; 4],
    pub outline: Option<(f32, Color)>,
    pub border_box: bool,
    pub shadows: Vec<Shadow>,
    pub width: Len,
    pub height: Len,
    pub min_width: Len,
    pub min_height: Len,
    pub max_width: Len,
    pub max_height: Len,
    pub aspect: Option<f32>,
    pub object_fit: ObjectFit,
    pub inset: [Len; 4],
    pub scroll_margin: [f32; 4],
    pub scroll_padding: [Len; 4],
    pub z_index: Option<i32>,
    /// Bits for `isolation`, `will-change`, filters and the like, which make a stacking context.
    pub isolate: u8,
    /// Shows its scrollbar.
    pub bar: bool,
    pub filter: Vec<crate::filter::Op>,
    pub backdrop: Vec<crate::filter::Op>,
    pub blend: tiny_skia::BlendMode,
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub opacity: f32,
    pub clipped_out: bool,
    pub transform: Vec<TfOp>,
    /// `translate`, `rotate` and `scale`, in this order.
    pub place: Vec<TfOp>,
    pub transform_origin: (Len, Len),
    pub vertical_align: VAlign,
    pub ellipsis: bool,
    pub line_clamp: Option<usize>,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Option<Len>,
    pub flex_column: bool,
    pub flex_reverse: bool,
    pub flex_wrap: FlexWrap,
    pub order: i32,
    pub justify_content: Align,
    pub align_items: Align,
    pub align_self: Align,
    pub align_content: Align,
    pub justify_items: Align,
    pub justify_self: Align,
    /// `Auto` stands for `normal`.
    pub row_gap: Len,
    pub col_gap: Len,
    pub grid_cols: Rc<Template>,
    pub grid_rows: Rc<Template>,
    pub grid_areas: Rc<Vec<Vec<String>>>,
    pub auto_rows: Rc<Vec<Track>>,
    pub auto_cols: Rc<Vec<Track>>,
    pub auto_flow_col: bool,
    pub auto_flow_dense: bool,
    pub grid_col: (GridLine, GridLine),
    pub grid_row: (GridLine, GridLine),
    pub content: Option<String>,
    pub table_fixed: bool,
    pub mask: Vec<BgLayer>,
    /// Transitions and animations, when any are declared.
    pub motion: Option<Rc<Motion>>,
    pub columns: Option<usize>,
    pub col_width: Option<f32>,
    /// Width, style and colour of the line between two columns.
    pub col_rule: (f32, BorderStyle, Option<Color>),
    /// Fills one column after the other instead of making them equally high.
    pub col_fill: bool,
    pub col_span: bool,
    /// Whether a column may or must end before, after and inside of the box.
    pub breaks: [Break; 3],
    /// How many lines of a text at least stay together at the end and at the start of a column.
    pub orphans: u8,
    pub widows: u8,
    pub appearance_none: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Break {
    Auto,
    Avoid,
    AvoidColumn,
    Column,
    /// Only matters for pages.
    Page,
    AvoidPage,
}
impl Break {
    pub fn css(self) -> &'static str {
        match self {
            Break::Auto => "auto",
            Break::Avoid => "avoid",
            Break::AvoidColumn => "avoid-column",
            Break::Column => "column",
            Break::Page => "page",
            Break::AvoidPage => "avoid-page",
        }
    }
    pub fn avoid(self) -> bool {
        matches!(self, Break::Avoid | Break::AvoidColumn)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListType {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    Closed,
    Open,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    Auto,
    Pointer,
    Text,
    Default,
    NotAllowed,
    Move,
    Grab,
}
#[derive(Debug, Clone, PartialEq)]
pub enum SvgPaint {
    None,
    Current,
    Color(Color),
    Url(Rc<str>),
}

pub const BLENDS: [(&str, tiny_skia::BlendMode); 17] = {
    use tiny_skia::BlendMode::*;
    [
        ("normal", SourceOver),
        ("multiply", Multiply),
        ("screen", Screen),
        ("overlay", Overlay),
        ("darken", Darken),
        ("lighten", Lighten),
        ("color-dodge", ColorDodge),
        ("color-burn", ColorBurn),
        ("hard-light", HardLight),
        ("soft-light", SoftLight),
        ("difference", Difference),
        ("exclusion", Exclusion),
        ("hue", Hue),
        ("saturation", Saturation),
        ("color", Color),
        ("luminosity", Luminosity),
        ("plus-lighter", Plus),
    ]
};

pub fn parse_shadows(v: &str, c: &LenCtx) -> Option<Vec<Shadow>> {
    let mut out = vec![];
    if v == "none" {
        return Some(out);
    }
    for l in split_top(v, b',') {
        let (mut n, mut col, mut inset) = (Vec::new(), None, false);
        for t in words(l) {
            if t == "inset" && !inset {
                inset = true;
            } else if let Some(Len::Px(x)) = plain_len(t, c) {
                n.push(x);
            } else if col.replace(color_or_current(t)?).is_some() {
                return None;
            }
        }
        let blur = *n.get(2).unwrap_or(&0.0);
        ((2..=4).contains(&n.len()) && blur >= 0.0).then_some(())?;
        out.push(Shadow { x: n[0], y: n[1], blur, spread: *n.get(3).unwrap_or(&0.0), color: col.flatten(), inset });
    }
    Some(out)
}

pub fn parse_svg_paint(s: &str) -> Option<SvgPaint> {
    let s = s.trim();
    match s {
        "none" | "transparent" => Some(SvgPaint::None),
        "currentColor" | "currentcolor" | "context-fill" => Some(SvgPaint::Current),
        _ if s.starts_with("url(") => {
            parse_url(s).map(|u| SvgPaint::Url(u.trim_start_matches('#').into()))
        }
        _ => parse_color(s).map(SvgPaint::Color),
    }
}

impl Style {
    pub fn initial() -> Style {
        thread_local! {
            static T: Rc<Template> = Rc::new(Template::default());
            static A: Rc<Vec<Vec<String>>> = Rc::new(vec![]);
            static R: Rc<Vec<Track>> = Rc::new(vec![]);
            static V: Rc<Vars> = Rc::default();
        }
        let z = || [Len::ZERO, Len::ZERO, Len::ZERO, Len::ZERO];
        Style {
            color: Color::BLACK,
            font: FontSpec { family: fonts::SERIF as u16, size: 16.0, weight: 400, italic: false, axes: 0 },
            size_word: Some(3),
            size_fixed: false,
            mono: false,
            line_height: LineHeight::Normal,
            letter_spacing: 0.0,
            text_align: TextAlign::Start,
            text_indent: Len::ZERO,
            text_transform: TextTransform::None,
            two_i: false,
            white_space: WhiteSpace::Normal,
            break_all: false,
            keep_all: false,
            break_word: false,
            visible: true,
            list_type: ListType::Disc,
            list_inside: false,
            cursor: Cursor::Auto,
            pointer_events: true,
            scheme: None,
            exact: false,
            dark: false,
            border_collapse: false,
            border_spacing: (0.0, 0.0),
            fill: None,
            stroke: None,
            stroke_width: None,
            stroke_dashoffset: None,
            svg: None,
            vars: V.with(Rc::clone),
            deco: 0,
            deco_color: None,
            depth: 0,
            display: Display::Inline,
            orig_inline: true,
            floats: false,
            position: Position::Static,
            float: Side::None,
            clear: Side::None,
            background: Color::TRANSPARENT,
            bg_layers: Vec::new(),
            bg_clip_text: false,
            margin: z(),
            padding: z(),
            border_width: [3.0; 4],
            border_style: [BorderStyle::None; 4],
            border_color: [None; 4],
            radius: z(),
            outline: None,
            border_box: false,
            shadows: Vec::new(),
            width: Len::Auto,
            height: Len::Auto,
            min_width: Len::Auto,
            min_height: Len::Auto,
            max_width: Len::Auto,
            max_height: Len::Auto,
            aspect: None,
            object_fit: ObjectFit::Fill,
            inset: [Len::Auto, Len::Auto, Len::Auto, Len::Auto],
            scroll_margin: [0.0; 4],
            scroll_padding: [Len::Auto, Len::Auto, Len::Auto, Len::Auto],
            z_index: None,
            isolate: 0,
            bar: true,
            filter: vec![],
            backdrop: vec![],
            blend: tiny_skia::BlendMode::SourceOver,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            opacity: 1.0,
            clipped_out: false,
            transform: Vec::new(),
            place: Vec::new(),
            transform_origin: (Len::Pct(50.0), Len::Pct(50.0)),
            vertical_align: VAlign::Baseline,
            ellipsis: false,
            line_clamp: None,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: None,
            flex_column: false,
            flex_reverse: false,
            flex_wrap: FlexWrap::No,
            order: 0,
            justify_content: Align::Normal,
            align_items: Align::Normal,
            align_self: Align::Auto,
            align_content: Align::Normal,
            justify_items: Align::Normal,
            justify_self: Align::Auto,
            row_gap: Len::Auto,
            col_gap: Len::Auto,
            grid_cols: T.with(Rc::clone),
            grid_rows: T.with(Rc::clone),
            grid_areas: A.with(Rc::clone),
            auto_rows: R.with(Rc::clone),
            auto_cols: R.with(Rc::clone),
            auto_flow_col: false,
            auto_flow_dense: false,
            grid_col: (GridLine::Auto, GridLine::Auto),
            grid_row: (GridLine::Auto, GridLine::Auto),
            content: None,
            table_fixed: false,
            mask: vec![],
            motion: None,
            columns: None,
            col_width: None,
            col_rule: (3.0, BorderStyle::None, None),
            col_fill: false,
            col_span: false,
            breaks: [Break::Auto; 3],
            orphans: 2,
            widows: 2,
            appearance_none: true,
        }
    }

    /// Fits the size of the font to its family: `monospace` has smaller sizes, unless the page
    /// gave a length. `undo` takes that back.
    fn fit_size(&mut self, p: &Style, undo: bool) {
        if let Some(w) = self.size_word {
            let (_, most, mono) = SIZES[w as usize];
            self.font.size = if self.mono { mono } else { most };
        } else if !self.size_fixed && self.mono != p.mono {
            self.font.size *= if self.mono != undo { 13.0 / 16.0 } else { 16.0 / 13.0 };
        }
    }
    pub fn inherit(p: &Style) -> Style {
        Style {
            color: p.color,
            font: p.font,
            size_word: p.size_word,
            size_fixed: p.size_fixed,
            mono: p.mono,
            line_height: p.line_height,
            letter_spacing: p.letter_spacing,
            text_align: p.text_align,
            text_indent: p.text_indent.clone(),
            text_transform: p.text_transform,
            two_i: p.two_i,
            white_space: p.white_space,
            break_all: p.break_all,
            keep_all: p.keep_all,
            break_word: p.break_word,
            visible: p.visible,
            list_type: p.list_type,
            list_inside: p.list_inside,
            cursor: p.cursor,
            pointer_events: p.pointer_events,
            scheme: p.scheme.clone(),
            exact: p.exact,
            dark: p.dark,
            border_collapse: p.border_collapse,
            border_spacing: p.border_spacing,
            orphans: p.orphans,
            widows: p.widows,
            fill: p.fill.clone(),
            stroke: p.stroke.clone(),
            stroke_width: p.stroke_width,
            stroke_dashoffset: p.stroke_dashoffset,
            svg: p.svg.clone(),
            vars: p.vars.handed_down(),
            deco: p.deco,
            deco_color: p.deco_color,
            depth: p.depth.saturating_add(1),
            ..Style::initial()
        }
    }

    pub fn line_px(&self) -> Option<f32> {
        match self.line_height {
            LineHeight::Normal => None,
            LineHeight::Num(n) => Some(n * self.font.size),
            LineHeight::Px(v) => Some(v),
        }
    }
    pub fn border(&self, i: usize) -> f32 {
        if self.border_style[i] == BorderStyle::None { 0.0 } else { self.border_width[i] }
    }
    /// Margin, border and padding of a side, where shares of a width do not count.
    pub fn edge(&self, i: usize) -> f32 {
        self.margin[i].or0(0.0) + self.border(i) + self.padding[i].or0(0.0)
    }
    pub fn positioned(&self) -> bool {
        self.position != Position::Static
    }
    pub fn out_of_flow(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }
    /// Establishes the containing block for absolutely positioned descendants.
    pub fn abs_container(&self) -> bool {
        self.positioned() || self.moved()
    }
    pub fn moved(&self) -> bool {
        !self.transform.is_empty() || !self.place.is_empty()
    }
    /// Whether a picture decides which parts show.
    pub fn masked(&self) -> bool {
        self.mask.iter().any(|l| !matches!(&l.image, BgImage::Url(u) if u.is_empty() || u.starts_with('#')))
    }
    /// Whether contents that stick out are cut off, by axis.
    pub fn cuts(&self) -> (bool, bool) {
        let on = !self.display.rows();
        (on && self.overflow_x != Overflow::Visible, on && self.overflow_y != Overflow::Visible)
    }
    pub fn clips(&self) -> bool {
        let c = self.cuts();
        c.0 || c.1
    }
    /// Whether the box is one that can be scrolled, if only by script.
    pub fn scroller(&self) -> bool {
        let of = |o: Overflow| !matches!(o, Overflow::Visible | Overflow::Clip);
        (of(self.overflow_x) || of(self.overflow_y)) && !self.display.rows()
    }
}

// ───────────────────────────── rule index ─────────────────────────────

struct Entry {
    sheet: u32,
    rule: u32,
    sel: u32,
    spec: u32,
    layer: u32,
    order: u32,
    anc: [u16; 3],
}

/// Rules by what their subject must have.
#[derive(Default)]
struct Buckets {
    ids: HashMap<String, Vec<u32>>,
    classes: HashMap<String, Vec<u32>>,
    tags: HashMap<String, Vec<u32>>,
    attrs: HashMap<String, Vec<u32>>,
    any: Vec<u32>,
}
#[derive(Default)]
struct Index {
    sheets: Vec<Arc<Stylesheet>>,
    entries: Vec<Entry>,
    rules: Buckets,
    /// Rules for pseudo-elements.
    pseudo: Buckets,
    host: Vec<u32>,
    slotted: Vec<u32>,
    hover: bool,
}

/// All style sheets of a page, bucketed per tree scope (document or shadow root).
pub struct StyleSet {
    sheets: Vec<Arc<Stylesheet>>,
    scopes: HashMap<NodeId, Rc<Index>>,
    pub env: MediaEnv,
    pub has_hover: bool,
    names: Rc<Names>,
    /// The sheets that `names` covers.
    noted: Rc<HashMap<usize, std::sync::Weak<Stylesheet>>>,
    /// Registered custom properties: whether they are inherited, and their initial values.
    props: HashMap<Arc<str>, (bool, Option<Arc<str>>)>,
    vars: Rc<Vars>,
}

/// What the selectors of all sheets look at.
#[derive(Default, Clone)]
struct Names {
    /// Names in compounds that decide about other elements: `.class`, `#id`, `[attribute`.
    left: HashSet<String>,
    /// Names inside `:has()`.
    in_has: HashSet<String>,
    has_has: bool,
    /// Compounds with `:has()` that decide about other elements.
    has_left: Vec<Compound>,
    /// Lists of nested rules that were looked at, and as what.
    seen: HashSet<(usize, bool)>,
}

/// Notes which names in `sel` other elements' styles depend on.
fn features(sel: &Selector, inner: bool, set: &mut Names) {
    for (i, (c, _)) in sel.parts.iter().enumerate() {
        let left = inner || i > 0 || sel.slotted.is_some();
        if left && c.iter().any(Simple::has_inside) {
            set.has_left.push(c.clone());
        }
        for s in c {
            let name = match s {
                Simple::Class(n) => format!(".{n}"),
                Simple::Id(n) => format!("#{n}"),
                Simple::Attr { name, .. } => format!("[{name}"),
                Simple::Parent(p) => {
                    if set.seen.insert((Arc::as_ptr(&p.list) as usize, left)) {
                        p.list.iter().for_each(|s| features(s, left, set));
                    }
                    continue;
                }
                Simple::Not(v) | Simple::Is(v) | Simple::Host(Some(v)) => {
                    v.iter().for_each(|s| features(s, left || matches!(sel.parts[0].0.first(), Some(Simple::Host(_))), set));
                    continue;
                }
                Simple::Has(v) => {
                    set.has_has = true;
                    let saved = std::mem::take(&mut set.left);
                    v.iter().for_each(|(_, s)| features(s, true, set));
                    let names = std::mem::replace(&mut set.left, saved);
                    set.in_has.extend(names);
                    continue;
                }
                _ => continue,
            };
            if left {
                set.left.insert(name);
            }
        }
    }
}
fn hash16(kind: u8, s: &str) -> u16 {
    let mut h: u32 = 0x811c_9dc5 ^ kind as u32;
    for b in s.bytes() {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    ((h ^ (h >> 13)) & 0xfff) as u16 | 0x1000
}

fn ua_sheet() -> Arc<Stylesheet> {
    thread_local!(static UA: Arc<Stylesheet> = Arc::new(parse_stylesheet(UA_CSS)));
    UA.with(Arc::clone)
}

enum Bucket<'a> {
    Id(&'a str),
    Class(&'a str),
    Tag(&'a str),
    Attr(&'a str),
    Host,
    Any,
}

fn bucket(c: &Compound) -> Bucket<'_> {
    let mut best = Bucket::Any;
    for s in c {
        match s {
            Simple::Id(i) => return Bucket::Id(i),
            Simple::Host(_) => return Bucket::Host,
            Simple::Class(k) => best = Bucket::Class(k),
            Simple::Tag(t) if !matches!(best, Bucket::Class(_)) => best = Bucket::Tag(t),
            Simple::Attr { name, .. } if matches!(best, Bucket::Any) => best = Bucket::Attr(name),
            Simple::Is(v) if v.len() == 1 && matches!(best, Bucket::Any) => best = bucket(&v[0].parts[0].0),
            Simple::Parent(p) if p.list.len() == 1 && matches!(best, Bucket::Any) => best = bucket(&p.list[0].parts[0].0),
            _ => {}
        }
    }
    best
}

impl StyleSet {
    /// `sheets`: (scope root, sheet, media attribute).
    pub fn new(sheets: &[(NodeId, Arc<Stylesheet>, String)], env: MediaEnv) -> StyleSet {
        Self::after(None, sheets, env)
    }

    /// Like `new`, but takes over what `old` already knows about the same sheets.
    pub fn after(old: Option<&StyleSet>, sheets: &[(NodeId, Arc<Stylesheet>, String)], env: MediaEnv) -> StyleSet {
        let mut set = StyleSet { sheets: vec![ua_sheet()], scopes: HashMap::new(), env, has_hover: false, names: Default::default(), noted: Default::default(), props: HashMap::new(), vars: Rc::default() };
        let mut media_cache: HashMap<Arc<str>, bool> = HashMap::new();
        let mut lists: HashMap<NodeId, Vec<Arc<Stylesheet>>> = HashMap::from([(DOCUMENT, vec![ua_sheet()])]);
        for (scope, sheet, media) in sheets {
            if !media_matches(media, &env) {
                continue;
            }
            set.sheets.push(sheet.clone());
            set.props.extend(sheet.props.iter().map(|p| (p.0.clone(), (p.1, p.2.clone()))));
            lists.entry(*scope).or_default().push(sheet.clone());
        }
        let first = set.props.iter().filter_map(|(k, p)| Some((k.clone(), Some(p.1.clone()?)))).collect();
        set.vars = Rc::new(Vars { own: first, ..Default::default() });
        // Many shadow trees have the same sheets; they share an index.
        let id = |l: &[Arc<Stylesheet>]| l.iter().map(|s| Arc::as_ptr(s) as usize).collect::<Vec<_>>();
        let mut known: HashMap<Vec<usize>, Rc<Index>> = HashMap::new();
        if let Some(o) = old {
            if o.env == env {
                known.extend(o.scopes.values().map(|x| (id(&x.sheets), x.clone())));
            }
            // Names of sheets that are gone do no harm.
            (set.names, set.noted) = (o.names.clone(), o.noted.clone());
        }
        for (scope, list) in lists {
            let index = known.entry(id(&list)).or_insert_with(|| Rc::new(Index::new(list, scope == DOCUMENT, &env, &mut media_cache)));
            set.has_hover |= index.hover;
            set.scopes.insert(scope, index.clone());
        }
        let new: Vec<_> = set.sheets.iter().filter(|s| !set.noted.contains_key(&(Arc::as_ptr(s) as usize))).cloned().collect();
        if !new.is_empty() {
            let (names, noted) = (Rc::make_mut(&mut set.names), Rc::make_mut(&mut set.noted));
            let had = names.has_left.len();
            for s in new {
                if noted.insert(Arc::as_ptr(&s) as usize, Arc::downgrade(&s)).is_none() {
                    names.seen.clear();
                    s.rules.iter().flat_map(|r| &r.selectors).for_each(|s| features(s, false, names));
                }
            }
            if names.has_left.len() > had {
                let mut seen = HashSet::new();
                names.has_left.retain(|c| seen.insert(format!("{c:?}")));
            }
        }
        set
    }

    /// Shadow trees whose rules differ from those in `old`; `None` when the document is affected.
    pub fn changed_trees(&self, old: &StyleSet) -> Option<Vec<NodeId>> {
        let same = |n: &NodeId| match (self.scopes.get(n), old.scopes.get(n)) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        if self.env != old.env || self.props != old.props || self.names.has_left.len() != old.names.has_left.len() || !same(&DOCUMENT) {
            return None;
        }
        Some(self.scopes.keys().chain(old.scopes.keys()).filter(|n| !same(n)).copied().collect())
    }

    pub fn keyframes(&self, name: &str) -> Option<&Vec<(f32, Vec<Decl>)>> {
        self.sheets.iter().rev().find_map(|s| s.keyframes.get(name))
    }
}

impl Index {
    /// `ua`: whether the first sheet is the browser's own.
    fn new(sheets: Vec<Arc<Stylesheet>>, ua: bool, env: &MediaEnv, media_cache: &mut HashMap<Arc<str>, bool>) -> Index {
        let mut index = Index::default();
        let (mut order, mut layers) = (0, HashMap::new());
        for (i, s) in sheets.iter().enumerate() {
            index.add(i, s, (i > 0 || !ua) as u32, &mut order, env, media_cache, &mut layers);
        }
        index.sheets = sheets;
        index
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, si: usize, sheet: &Stylesheet, origin: u32, order: &mut u32, env: &MediaEnv, media_cache: &mut HashMap<Arc<str>, bool>, layers: &mut HashMap<Arc<str>, u32>) {
        let idx = self;
        for (ri, rule) in sheet.rules.iter().enumerate() {
            let layer = match &rule.layer {
                Some(l) => {
                    let n = layers.len() as u32 + 1;
                    *layers.entry(l.clone()).or_insert(n)
                }
                None => 0x00ff_ffff,
            } | (origin << 24);
            if !rule.media.iter().all(|m| *media_cache.entry(m.clone()).or_insert_with(|| media_matches(m, env))) {
                continue;
            }
            for (k, sel) in rule.selectors.iter().enumerate() {
                *order += 1;
                let mut anc = [0u16; 3];
                let mut n = 0;
                let mut via = sel.parts[0].1;
                for (c, next) in &sel.parts[1..] {
                    if matches!(via, Comb::Descendant | Comb::Child) {
                        for s in c {
                            let h = match s {
                                Simple::Id(i) => hash16(1, i),
                                Simple::Class(c) => hash16(2, c),
                                _ => continue,
                            };
                            if n < 3 {
                                anc[n] = h;
                                n += 1;
                            }
                        }
                    }
                    via = *next;
                }
                let ei = idx.entries.len() as u32;
                idx.entries.push(Entry { sheet: si as u32, rule: ri as u32, sel: k as u32, spec: sel.spec, layer, order: *order, anc });
                if sel.slotted.is_some() {
                    idx.slotted.push(ei);
                    continue;
                }
                let b = if sel.pseudo.is_some() { &mut idx.pseudo } else { &mut idx.rules };
                match bucket(&sel.parts[0].0) {
                    Bucket::Id(s) => b.ids.entry(s.to_string()).or_default().push(ei),
                    Bucket::Class(s) => b.classes.entry(s.to_string()).or_default().push(ei),
                    Bucket::Tag(s) => b.tags.entry(s.to_ascii_lowercase()).or_default().push(ei),
                    Bucket::Attr(s) => b.attrs.entry(s.to_string()).or_default().push(ei),
                    Bucket::Host => idx.host.push(ei),
                    Bucket::Any => b.any.push(ei),
                }
                if sel.parts.iter().any(|(c, _)| c.iter().any(|s| matches!(s, Simple::Hover))) {
                    idx.hover = true;
                }
            }
        }
    }
}

// ───────────────────────────── selector matching ─────────────────────────────

/// Parent element for matching; the flag marks a shadow host reached from inside its tree.
fn match_parent(dom: &Dom, id: NodeId) -> Option<(NodeId, bool)> {
    let p = dom.parent(id)?;
    match dom.node(p).kind {
        NodeKind::Shadow(h) => Some((h, true)),
        NodeKind::Element(_) => Some((p, false)),
        _ => None,
    }
}

pub fn matches(dom: &Dom, sel: &Selector, id: NodeId) -> bool {
    match_part(dom, sel, 0, id, false, None)
}

pub fn matches_any(dom: &Dom, sels: &[Selector], id: NodeId) -> bool {
    sels.iter().any(|s| s.pseudo.is_none() && matches(dom, s, id))
}

/// What a selector inside of `:has()` starts from: how its first compound hangs on which element.
type Lead = Option<(Comb, NodeId)>;

fn match_part(dom: &Dom, sel: &Selector, i: usize, id: NodeId, host: bool, lead: Lead) -> bool {
    if crate::limits::deep() {
        return false;
    }
    let (comp, comb) = &sel.parts[i];
    if host && !comp.iter().any(|s| matches!(s, Simple::Host(_))) {
        return false;
    }
    if !match_compound(dom, comp, id) {
        return false;
    }
    if i + 1 == sel.parts.len() {
        return match lead {
            None | Some((Comb::Descendant, _)) => true,
            // Only such elements are tried.
            Some(_) if i == 0 => true,
            Some((Comb::Child, a)) => dom.parent(id) == Some(a),
            Some((Comb::Next, a)) => prev_el(dom, id) == Some(a),
            Some((Comb::Later, a)) => id != a && dom.parent(a).is_some_and(|p| dom.parent(id) == Some(p) && dom.children(p).iter().find(|&&c| c == a || c == id) == Some(&a)),
        };
    }
    // What is around the element of `:has()` does not count.
    let outside = |p: NodeId| match lead {
        None => false,
        Some((Comb::Descendant | Comb::Child, a)) => p == a,
        Some((_, a)) => dom.parent(a) == Some(p),
    };
    match comb {
        Comb::Child => !host && match_parent(dom, id).is_some_and(|(p, h)| !outside(p) && match_part(dom, sel, i + 1, p, h, lead)),
        Comb::Descendant => {
            if host {
                return false;
            }
            let mut cur = match_parent(dom, id);
            while let Some((p, h)) = cur.filter(|c| !outside(c.0)) {
                if match_part(dom, sel, i + 1, p, h, lead) {
                    return true;
                }
                if h {
                    return false;
                }
                cur = match_parent(dom, p);
            }
            false
        }
        Comb::Next => {
            dom.mark(id, mark::SIBLINGS);
            prev_el(dom, id).is_some_and(|p| match_part(dom, sel, i + 1, p, false, lead))
        }
        Comb::Later => {
            dom.mark(id, mark::SIBLINGS);
            let Some(p) = dom.parent(id) else { return false };
            for &c in dom.children(p) {
                if c == id {
                    break;
                }
                if dom.el(c).is_some() && match_part(dom, sel, i + 1, c, false, lead) {
                    return true;
                }
            }
            false
        }
    }
}

fn prev_el(dom: &Dom, id: NodeId) -> Option<NodeId> {
    let p = dom.parent(id)?;
    let mut last = None;
    for &c in dom.children(p) {
        if c == id {
            return last;
        }
        if dom.el(c).is_some() {
            last = Some(c);
        }
    }
    None
}

fn match_compound(dom: &Dom, c: &Compound, id: NodeId) -> bool {
    c.iter().all(|s| match_simple(dom, s, id))
}

fn match_simple(dom: &Dom, s: &Simple, id: NodeId) -> bool {
    let Some(e) = dom.el(id) else { return false };
    match s {
        Simple::Empty => dom.mark(id, mark::EMPTY),
        Simple::OnlyChild(_) | Simple::Nth(..) => dom.mark(id, mark::SIBLINGS),
        Simple::Has(_) => dom.mark(id, mark::HAS),
        Simple::Hover | Simple::Focus | Simple::FocusWithin => dom.mark(id, mark::STATE),
        _ => {}
    }
    match s {
        Simple::Any | Simple::Always => true,
        Simple::Never => false,
        Simple::Scope => dom.scope.map_or(e.tag == "html", |s| s == id),
        Simple::Defined => e.defined || e.svg || !e.tag.contains('-'),
        Simple::Tag(t) => e.tag.eq_ignore_ascii_case(t),
        Simple::Id(i) => e.id() == Some(i),
        Simple::Class(c) => e.has_class(c),
        Simple::Attr { name, op, val, ci } => {
            let Some(a) = (if e.svg { e.attr_ci(name) } else { e.attr(name) }) else { return false };
            if *op == AttrOp::Exists {
                return true;
            }
            let (la, lv);
            let (a, v) = if *ci {
                la = a.to_ascii_lowercase();
                lv = val.to_ascii_lowercase();
                (la.as_str(), lv.as_str())
            } else {
                (a, val.as_str())
            };
            match op {
                AttrOp::Eq => a == v,
                AttrOp::Word => a.split_ascii_whitespace().any(|w| w == v),
                AttrOp::Dash => a == v || a.strip_prefix(v).is_some_and(|r| r.starts_with('-')),
                AttrOp::Prefix => !v.is_empty() && a.starts_with(v),
                AttrOp::Suffix => !v.is_empty() && a.ends_with(v),
                AttrOp::Contains => !v.is_empty() && a.contains(v),
                AttrOp::Exists => true,
            }
        }
        Simple::Root => e.tag == "html" && dom.parent(id) == Some(DOCUMENT),
        Simple::Empty => dom.children(id).iter().all(|&c| matches!(&dom.node(c).kind, NodeKind::Comment(_)) || matches!(&dom.node(c).kind, NodeKind::Text(t) if t.is_empty())),
        Simple::OnlyChild(of_type) => nth_index(dom, id, false, *of_type) == 1 && nth_index(dom, id, true, *of_type) == 1,
        Simple::Nth(a, b, last, of_type) => {
            let n = nth_index(dom, id, *last, *of_type);
            if *a == 0 {
                n == *b
            } else {
                (n - b) % a == 0 && (n - b) / a >= 0
            }
        }
        Simple::Not(v) => !v.iter().any(|s| matches(dom, s, id)),
        Simple::Is(v) => v.iter().any(|s| matches(dom, s, id)),
        Simple::Parent(p) => p.list.iter().any(|s| matches(dom, s, id)),
        Simple::Has(v) => v.iter().any(|(comb, s)| {
            let is = |c: NodeId| dom.el(c).is_some() && match_part(dom, s, 0, c, false, Some((*comb, id)));
            let holds = |n: NodeId| dom.descendants(n).into_iter().any(is);
            let links = &s.parts[..s.parts.len() - 1];
            let (deep, wide) = (links.iter().any(|p| matches!(p.1, Comb::Descendant | Comb::Child)), links.iter().any(|p| matches!(p.1, Comb::Next | Comb::Later)));
            match comb {
                Comb::Child if !deep => dom.children(id).iter().any(|&c| is(c)),
                Comb::Child | Comb::Descendant => holds(id),
                Comb::Next | Comb::Later => {
                    let Some(p) = dom.parent(id) else { return false };
                    let after = dom.children(p).iter().copied().skip_while(|&c| c != id).skip(1).filter(|&c| dom.el(c).is_some());
                    let n = if *comb == Comb::Next && !wide { 1 } else { usize::MAX };
                    after.take(n).any(|c| is(c) || deep && holds(c))
                }
            }
        }),
        Simple::Hover => dom.hovered.is_some_and(|h| inclusive_ancestor(dom, id, h)),
        Simple::Focus => dom.focused == Some(id),
        Simple::FocusWithin => dom.focused.is_some_and(|h| inclusive_ancestor(dom, id, h)),
        Simple::Checked => match e.tag.as_str() {
            "input" => dom.is_checked(id),
            "option" => dom.is_selected(id),
            _ => false,
        },
        Simple::Disabled => dom.disabled(id),
        Simple::Enabled => matches!(e.tag.as_str(), "input" | "button" | "select" | "textarea" | "option" | "optgroup" | "fieldset") && !dom.disabled(id),
        Simple::Link => e.tag == "a" && e.attr("href").is_some(),
        Simple::Top(modal) => dom.on_top(id) == Some(*modal) && !dom.full.contains(&id),
        Simple::Full => dom.full.contains(&id),
        Simple::Open => e.attr("open").is_some() && matches!(e.tag.as_str(), "dialog" | "details"),
        Simple::PlaceholderShown => dom.is_text_input(id) && e.attr("placeholder").is_some() && dom.value_of(id).is_empty(),
        Simple::Host(list) => e.shadow.is_some() && list.as_ref().is_none_or(|l| l.iter().any(|s| matches(dom, s, id))),
    }
}

fn inclusive_ancestor(dom: &Dom, anc: NodeId, mut id: NodeId) -> bool {
    loop {
        if id == anc {
            return true;
        }
        match dom.parent_or_host(id) {
            Some(p) => id = p,
            None => return false,
        }
    }
}

fn nth_index(dom: &Dom, id: NodeId, last: bool, of_type: bool) -> i32 {
    let Some(p) = dom.parent(id) else { return 1 };
    let tag = dom.tag(id);
    let mut n = 0;
    let count = |c: NodeId, n: &mut i32| {
        if dom.el(c).is_some_and(|e| !of_type || e.tag == tag) {
            *n += 1;
        }
        c == id
    };
    if last {
        for &c in dom.children(p).iter().rev() {
            if count(c, &mut n) {
                break;
            }
        }
    } else {
        for &c in dom.children(p) {
            if count(c, &mut n) {
                break;
            }
        }
    }
    n
}

/// `querySelectorAll` over the descendants of `root`.
pub fn query_all(dom: &Dom, root: NodeId, sels: &[Selector], first_only: bool) -> Vec<NodeId> {
    let mut out = Vec::new();
    if let [s] = sels {
        if let ([(c, _)], true) = (s.parts.as_slice(), first_only) {
            if let [Simple::Id(i)] = c.as_slice() {
                return dom.find_id(root, i).into_iter().collect();
            }
        }
    }
    let mut stack: Vec<NodeId> = dom.children(root).iter().rev().copied().collect();
    while let Some(n) = stack.pop() {
        if dom.el(n).is_some() {
            if matches_any(dom, sels, n) {
                out.push(n);
                if first_only {
                    return out;
                }
            }
            stack.extend(dom.children(n).iter().rev());
        }
    }
    out
}

// ───────────────────────────── cascade ─────────────────────────────

#[derive(Default, Clone)]
pub struct Styles {
    pub map: Vec<Option<Rc<Style>>>,
    pub before: HashMap<NodeId, Rc<Style>>,
    pub after: HashMap<NodeId, Rc<Style>>,
    pub placeholder: HashMap<NodeId, Rc<Style>>,
    pub backdrop: HashMap<NodeId, Rc<Style>>,
    pub root_font: f32,
    /// Hash of the outcomes of the `:has()` conditions other elements depend on, per element.
    pub has: HashMap<NodeId, u64>,
}

impl Styles {
    /// Whether the document as a whole is a dark one.
    pub fn dark(&self, dom: &Dom) -> bool {
        dom.find_tag(DOCUMENT, "html").and_then(|n| self.get(n)).is_some_and(|s| s.dark)
    }
    pub fn get(&self, id: NodeId) -> Option<&Rc<Style>> {
        self.map.get(id as usize)?.as_ref()
    }
    /// Drops the styles of a subtree that is no longer rendered.
    fn forget(&mut self, dom: &Dom, id: NodeId) {
        let mut todo = vec![id];
        while let Some(id) = todo.pop() {
            let Some(m) = self.map.get_mut(id as usize) else { continue };
            *m = None;
            for m in [&mut self.before, &mut self.after, &mut self.placeholder, &mut self.backdrop] {
                m.remove(&id);
            }
            self.has.remove(&id);
            let shown = dom.flat_children(id);
            // What the tree does not show any more may have been there before the changes.
            if dom.tag(id) == "slot" && shown.first() != dom.children(id).first() {
                todo.extend(dom.children(id));
            } else if dom.el(id).is_some_and(|e| e.shadow.is_some()) {
                todo.extend(dom.children(id).iter().filter(|&&c| dom.slot_of(c).is_none()));
            }
            todo.extend(shown);
        }
    }
}

struct Cascade<'a> {
    dom: &'a Dom,
    set: &'a StyleSet,
    out: Styles,
    filter: Vec<u16>,
    share: HashMap<u64, Rc<Style>>,
    /// Replaced styles, kept so that addresses in `share` keys stay unique.
    old: Vec<Rc<Style>>,
    /// Elements whose whole subtree was brought up to date.
    done: HashSet<NodeId>,
}

pub fn compute_styles(dom: &Dom, set: &StyleSet) -> Styles {
    let mut c = Cascade {
        dom,
        set,
        out: Styles { map: vec![None; dom.nodes.len()], root_font: 16.0, ..Default::default() },
        filter: vec![0; 0x2000],
        share: HashMap::new(),
        old: vec![],
        done: HashSet::new(),
    };
    let root = Rc::new(Style { display: Display::Block, vars: set.vars.clone(), ..Style::initial() });
    c.out.map[DOCUMENT as usize] = Some(root.clone());
    for &n in dom.children(DOCUMENT) {
        c.walk(n, &root);
    }
    c.out
}

/// Attributes that selectors or the UA sheet see under another name, or that affect descendants.
fn wide_attr(n: &str) -> bool {
    matches!(
        n,
        "" | "checked" | "disabled" | "type" | "href" | "value" | "placeholder" | "open" | "selected" | "readonly" | "required" | "multiple" | "width" | "height" | "border" | "cellpadding"
            | "cellspacing" | "align" | "valign" | "bgcolor" | "color" | "size" | "face" | "dir" | "lang" | "xml:lang" | "rules" | "frame" | "nowrap" | "start" | "reversed" | "part" | "exportparts" | "contenteditable"
    )
}

/// Brings `out` up to date with the logged changes only.
/// Returns false when everything has to be computed again.
pub fn restyle(dom: &Dom, set: &StyleSet, out: &mut Styles, log: &crate::dom::Log) -> bool {
    if log.children.contains(&DOCUMENT) || log.children.len() + log.attrs.len() > 4000 {
        return false;
    }
    out.map.resize(dom.nodes.len(), None);
    for &n in &log.removed {
        out.forget(dom, n);
    }
    // Elements to look at again, and whether all their descendants need it too.
    let mut dirty: HashMap<NodeId, bool> = HashMap::new();
    let mut has: Vec<NodeId> = vec![];
    let add = |d: &mut HashMap<NodeId, bool>, n: NodeId, deep: bool| *d.entry(n).or_default() |= deep;
    // Later siblings whose rules ask for earlier ones.
    let after = |d: &mut HashMap<NodeId, bool>, n: NodeId| {
        let all = dom.parent(n).map_or(&[][..], |p| dom.children(p));
        all.iter().skip_while(|c| **c != n).skip(1).filter(|c| dom.marked(**c, mark::SIBLINGS)).for_each(|&c| add(d, c, true));
    };
    for (n, name, names) in &log.attrs {
        let n = *n;
        let listed = |set: &HashSet<String>| {
            let sign = if name == "class" { "." } else { "#" };
            wide_attr(name) || set.contains(&format!("[{name}")) || names.iter().any(|c| set.contains(&format!("{sign}{c}")))
        };
        let Some(e) = dom.el(n) else { continue };
        if e.tag == "html" {
            return false;
        }
        let deep = listed(&set.names.left);
        add(&mut dirty, n, deep);
        if deep {
            after(&mut dirty, n);
        }
        if name == "slot" {
            // Without a slot the element has no style at all.
            out.forget(dom, n);
            dom.parent(n).into_iter().for_each(|p| add(&mut dirty, p, true));
        }
        if name == "name" && e.tag == "slot" {
            if let NodeKind::Shadow(host) = dom.node(dom.root_of(n)).kind {
                dom.children(host).iter().for_each(|&c| out.forget(dom, c));
                add(&mut dirty, host, true);
            }
        }
        if set.names.has_has && listed(&set.names.in_has) {
            has.push(n);
        }
    }
    for &tree in &log.trees {
        if let NodeKind::Shadow(host) = dom.node(tree).kind {
            add(&mut dirty, host, true);
        }
    }
    let mut lists = log.children.clone();
    lists.sort_unstable();
    lists.dedup();
    for p in lists {
        let hosts = dom.el(p).is_some_and(|e| e.shadow.is_some());
        // What is switched off in a `fieldset` depends on which title is its first one.
        let titled = dom.tag(p) == "fieldset" && dom.attr(p, "disabled").is_some();
        if dom.marked(p, mark::EMPTY) || hosts || titled {
            add(&mut dirty, p, true);
        }
        if hosts {
            // A new shadow tree hides the children that have no slot in it.
            dom.children(p).iter().filter(|&&c| dom.slot_of(c).is_none()).for_each(|&c| out.forget(dom, c));
        }
        if let NodeKind::Shadow(host) = dom.node(dom.root_of(p)).kind {
            // The change may have moved the host's children to other slots.
            if !dom.children(host).is_empty() {
                dom.children(host).iter().for_each(|&c| out.forget(dom, c));
                add(&mut dirty, host, true);
            }
        }
        if let (NodeKind::Text(_), Some(q)) = (&dom.node(p).kind, dom.parent(p)) {
            if dom.marked(q, mark::EMPTY) {
                add(&mut dirty, q, true);
            }
            continue;
        }
        for &c in dom.children(p) {
            if dom.el(c).is_some() && (out.get(c).is_none() || dom.marked(c, mark::SIBLINGS)) {
                add(&mut dirty, c, true);
            }
        }
        if set.names.has_has {
            has.push(dom.children(p).last().copied().unwrap_or(p));
        }
    }
    // `:has()` looks down and to later siblings, so changes travel up and back.
    let mut seen = HashSet::new();
    for n in has {
        let mut cur = Some(n);
        while let Some(n) = cur.filter(|n| seen.insert(*n)) {
            let p = dom.parent(n);
            let before = p.map_or(&[][..], |p| dom.children(p)).iter().take_while(|c| **c != n);
            for &x in before.chain([&n]) {
                if dom.marked(x, mark::HAS) {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    set.names.has_left.iter().for_each(|c| match_compound(dom, c, x).hash(&mut h));
                    let same = out.has.insert(x, h.finish()) == Some(h.finish());
                    let deep = !same && !set.names.has_left.is_empty();
                    add(&mut dirty, x, deep);
                    if deep {
                        after(&mut dirty, x);
                    }
                }
            }
            cur = dom.parent_or_host(n);
        }
    }
    // Outer elements first: walking them may already cover inner ones.
    let mut todo: Vec<(usize, NodeId, bool)> = dirty.into_iter().map(|(n, deep)| (std::iter::successors(Some(n), |x| dom.flat_parent(*x)).count(), n, deep)).collect();
    todo.sort_unstable();
    let mut c = Cascade { dom, set, out: std::mem::take(out), filter: vec![0; 0x2000], share: HashMap::new(), old: vec![], done: HashSet::new() };
    for (_, n, deep) in todo {
        if c.done.contains(&n) {
            continue;
        }
        let parent = dom.flat_parent(n);
        if parent.is_some_and(|p| dom.tag(p) == "slot" && dom.parent(n) == Some(p) && !dom.assigned_nodes(p).is_empty()) {
            // Something else stands in the slot.
            c.out.forget(dom, n);
            continue;
        }
        let Some(st) = parent.and_then(|p| c.out.get(p).cloned()).filter(|s| s.display != Display::None) else { continue };
        let mut hs = vec![];
        let mut up = parent;
        while let Some(a) = up {
            c.hashes(a, &mut hs);
            up = dom.flat_parent(a);
        }
        hs.iter().for_each(|h| c.filter[*h as usize] += 1);
        c.update(n, &st, deep);
        hs.iter().for_each(|h| c.filter[*h as usize] -= 1);
    }
    *out = c.out;
    // Every `rem` depends on the root's font.
    dom.children(DOCUMENT).iter().all(|&n| dom.tag(n) != "html" || out.get(n).is_none_or(|s| s.font.size == out.root_font))
}

/// Style of a node that was skipped by the tree walk (inside `display:none` or detached).
pub fn style_on_demand(dom: &Dom, set: &StyleSet, styles: &Styles, id: NodeId) -> Rc<Style> {
    // From the closest ancestor with a style down to the node.
    let mut chain = vec![];
    let mut at = Some(id);
    let mut st = loop {
        let Some(n) = at else { break Rc::new(Style { vars: set.vars.clone(), ..Style::initial() }) };
        if let Some(s) = styles.get(n) {
            break s.clone();
        }
        chain.push(n);
        at = dom.flat_parent(n).or_else(|| dom.parent_or_host(n));
    };
    let mut c = Cascade {
        dom,
        set,
        out: Styles { map: Vec::new(), root_font: styles.root_font, ..Default::default() },
        filter: vec![1; 0x2000],
        share: HashMap::new(),
        old: vec![],
        done: HashSet::new(),
    };
    for n in chain.into_iter().rev().filter(|n| dom.el(*n).is_some()) {
        st = c.element(n, &st);
        c.share.clear();
    }
    st
}

/// Origin and tree, layer; specificity; order of appearance; declarations.
type Match<'a> = (u32, u32, u32, &'a Arc<Vec<Decl>>);
type Matched<'a> = Vec<Match<'a>>;

/// Among the rules of a page, those of outer trees win: the tree of the element, then the ones
/// that show it in a slot, then its own shadow tree.
const TREE_OWN: u32 = 100 << 24;
const TREE_HOST: u32 = 1 << 24;

impl<'a> Cascade<'a> {
    fn walk(&mut self, id: NodeId, parent: &Rc<Style>) {
        let dom = self.dom;
        let Some(e) = dom.el(id) else { return };
        let st = self.element(id, parent);
        self.out.map[id as usize] = Some(st.clone());
        if e.tag == "html" {
            self.out.root_font = st.font.size;
        }
        if st.display == Display::None {
            return;
        }
        let mut hs: Vec<u16> = e.classes.iter().map(|c| hash16(2, c)).collect();
        hs.extend(e.id().map(|i| hash16(1, i)));
        for h in &hs {
            self.filter[*h as usize] += 1;
        }
        for c in dom.flat_children(id) {
            self.walk(c, &st);
        }
        for h in &hs {
            self.filter[*h as usize] -= 1;
        }
    }

    fn hashes(&self, id: NodeId, out: &mut Vec<u16>) {
        if let Some(e) = self.dom.el(id) {
            out.extend(e.classes.iter().map(|c| hash16(2, c)));
            out.extend(e.id().map(|i| hash16(1, i)));
        }
    }

    /// Restyles an element. Descendants follow when they may match other rules
    /// (`deep`) or when what they inherit has changed.
    fn update(&mut self, id: NodeId, parent: &Rc<Style>, deep: bool) {
        let dom = self.dom;
        if dom.el(id).is_none() {
            return;
        }
        let old = self.out.map[id as usize].take();
        for m in [&mut self.out.before, &mut self.out.after, &mut self.out.placeholder, &mut self.out.backdrop] {
            m.remove(&id);
        }
        let mut st = self.element(id, parent);
        if let Some(o) = &old {
            if **o == *st {
                st = o.clone();
                if !deep {
                    self.out.map[id as usize] = old;
                    return;
                }
            }
        }
        self.out.map[id as usize] = Some(st.clone());
        if deep {
            self.done.insert(id);
        }
        let shown = old.as_ref().is_some_and(|o| o.display != Display::None);
        self.old.extend(old);
        if st.display == Display::None {
            if shown {
                for c in dom.flat_children(id) {
                    self.out.forget(dom, c);
                }
            }
            return;
        }
        let mut hs = vec![];
        self.hashes(id, &mut hs);
        hs.iter().for_each(|h| self.filter[*h as usize] += 1);
        let kids = dom.flat_children(id);
        if deep && dom.tag(id) == "slot" && kids.first() != dom.children(id).first() {
            // Something else took the place of what stands in the slot itself.
            dom.children(id).iter().for_each(|&c| self.out.forget(dom, c));
        }
        for c in kids {
            self.update(c, &st, deep);
        }
        hs.iter().for_each(|h| self.filter[*h as usize] -= 1);
    }

    fn collect(&self, id: NodeId, pseudo: Option<PseudoEl>, out: &mut Matched<'a>) {
        let dom = self.dom;
        let e = dom.el(id).unwrap();
        let root = dom.root_of(id);
        let scope = if matches!(dom.node(root).kind, NodeKind::Shadow(_)) { root } else { DOCUMENT };
        if scope != DOCUMENT {
            // The UA sheet lives in the document index but applies everywhere.
            self.collect_from(DOCUMENT, id, e, pseudo, out, true);
        }
        let start = out.len();
        self.collect_from(scope, id, e, pseudo, out, false);
        out[start..].iter_mut().filter(|m| m.0 >> 24 != 0).for_each(|m| m.0 += TREE_OWN);
        if let Some(sh) = e.shadow {
            if let Some(ix) = self.set.scopes.get(&sh) {
                let start = out.len();
                for &i in &ix.host {
                    self.test(ix, i, id, pseudo, out, false);
                }
                out[start..].iter_mut().for_each(|m| m.0 += TREE_HOST);
            }
        }
        // The trees whose slots show the element, from the outside in.
        let (mut cur, mut tree) = (id, TREE_OWN);
        while let Some(sh) = dom.parent(cur).and_then(|p| dom.el(p)).and_then(|e| e.shadow) {
            let Some(slot) = dom.slot_of(cur) else { break };
            tree = (tree - (1 << 24)).max(TREE_HOST + (1 << 24));
            if let Some(ix) = self.set.scopes.get(&sh) {
                for &i in &ix.slotted {
                    let en = &ix.entries[i as usize];
                    let rule = &ix.sheets[en.sheet as usize].rules[en.rule as usize];
                    let sel = &rule.selectors[en.sel as usize];
                    let of = sel.pseudo.filter(|p| *p != PseudoEl::Slotted);
                    if of == pseudo && sel.slotted.as_ref().is_some_and(|c| match_compound(dom, c, id)) && matches(dom, sel, slot) {
                        out.push((en.layer + tree, en.spec, en.order, &rule.decls));
                    }
                }
            }
            cur = slot;
        }
    }

    fn collect_from(&self, scope: NodeId, id: NodeId, e: &crate::dom::Element, pseudo: Option<PseudoEl>, out: &mut Matched<'a>, ua_only: bool) {
        let Some(ix) = self.set.scopes.get(&scope) else { return };
        let b = if pseudo.is_some() { &ix.pseudo } else { &ix.rules };
        let mut all = |v: Option<&Vec<u32>>| v.into_iter().flatten().for_each(|&i| self.test(ix, i, id, pseudo, out, ua_only));
        all(e.id().and_then(|i| b.ids.get(i)));
        e.classes.iter().for_each(|c| all(b.classes.get(c)));
        all(if e.svg { b.tags.get(&e.tag.to_ascii_lowercase()) } else { b.tags.get(&e.tag) });
        if !b.attrs.is_empty() {
            e.attrs.iter().for_each(|a| all(b.attrs.get(&a.0)));
        }
        all(Some(&b.any));
    }

    #[inline]
    fn test(&self, ix: &'a Index, i: u32, id: NodeId, pseudo: Option<PseudoEl>, out: &mut Matched<'a>, ua_only: bool) {
        let en = &ix.entries[i as usize];
        if ua_only && en.layer >> 24 != 0 {
            return;
        }
        if en.anc.iter().any(|&h| h != 0 && self.filter[h as usize] == 0) {
            return;
        }
        let rule = &ix.sheets[en.sheet as usize].rules[en.rule as usize];
        let sel = &rule.selectors[en.sel as usize];
        if sel.pseudo == pseudo && matches(self.dom, sel, id) {
            out.push((en.layer, en.spec, en.order, &rule.decls));
        }
    }

    fn element(&mut self, id: NodeId, parent: &Rc<Style>) -> Rc<Style> {
        let e = self.dom.el(id).unwrap();
        let mut m: Matched = Vec::with_capacity(16);
        self.collect(id, None, &mut m);
        m.sort_by_key(|x| (x.0, x.1, x.2));
        let hints = presentational_hints(self.dom, id);
        let inline = e.attr("style").map(parse_declarations).unwrap_or_default();

        let two_i = e.attr("lang").or(e.attr("xml:lang")).map_or(parent.two_i, |l| matches!(l.split('-').next().unwrap_or("").trim().to_ascii_lowercase().as_str(), "tr" | "az"));

        // Style sharing: identical rule lists under the same parent produce identical styles.
        let key = if inline.is_empty() {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (Rc::as_ptr(parent) as usize).hash(&mut h);
            (e.svg, two_i).hash(&mut h);
            for x in &m {
                (Arc::as_ptr(x.3) as usize).hash(&mut h);
            }
            for d in &hints {
                (d.prop, &d.value).hash(&mut h);
            }
            (e.tag == "html").hash(&mut h);
            Some(h.finish())
        } else {
            None
        };
        let shared = key.and_then(|k| self.share.get(&k).cloned());
        let st = match shared {
            Some(s) => s,
            None => {
                let mut s = self.cascade(&m, &hints, &inline, parent, e.tag == "html");
                fixup(&mut s, parent, e.tag == "html");
                s.two_i = two_i;
                if e.tag == "table" && matches!(s.text_align, TextAlign::BlockCenter | TextAlign::BlockLeft | TextAlign::BlockRight) {
                    // Those moved the table, not its text.
                    s.text_align = TextAlign::Start;
                }
                let field = matches!(e.tag.as_str(), "input" | "textarea" | "select" | "button" | "meter" | "progress");
                if field && !s.appearance_none && s.display == Display::Inline {
                    s.display = Display::InlineBlock;
                }
                if e.tag == "textarea" {
                    // Can always be scrolled.
                    for o in [&mut s.overflow_x, &mut s.overflow_y] {
                        if *o == Overflow::Visible {
                            *o = Overflow::Auto;
                        }
                    }
                }
                let tick = e.tag == "input" && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio"));
                if tick && !s.appearance_none {
                    // The box itself takes all the room; padding and borders are for those the page draws.
                    s.padding = [Len::ZERO, Len::ZERO, Len::ZERO, Len::ZERO];
                    (s.border_width, s.border_style) = ([0.0; 4], [BorderStyle::None; 4]);
                }
                let s = Rc::new(s);
                if let Some(k) = key {
                    self.share.insert(k, s.clone());
                }
                s
            }
        };
        if st.display != Display::None {
            for p in [PseudoEl::Before, PseudoEl::After, PseudoEl::Placeholder, PseudoEl::Backdrop] {
                if p == PseudoEl::Backdrop && self.dom.on_top(id).is_none() {
                    continue;
                }
                if p == PseudoEl::Placeholder && !matches!(e.tag.as_str(), "input" | "textarea") {
                    continue;
                }
                let mut m: Matched = Vec::new();
                self.collect(id, Some(p), &mut m);
                if m.is_empty() {
                    continue;
                }
                m.sort_by_key(|x| (x.0, x.1, x.2));
                let mut s = self.cascade(&m, &[], &[], &st, false);
                fixup(&mut s, &st, false);
                if matches!(p, PseudoEl::Placeholder | PseudoEl::Backdrop) {
                    if p == PseudoEl::Placeholder { &mut self.out.placeholder } else { &mut self.out.backdrop }.insert(id, Rc::new(s));
                    continue;
                }
                if let Some(c) = &mut s.content {
                    if c.contains('\u{1}') {
                        *c = expand_attr(c, e);
                    }
                    let s = Rc::new(s);
                    if p == PseudoEl::Before { &mut self.out.before } else { &mut self.out.after }.insert(id, s);
                }
            }
        }
        st
    }

    fn ctx(&self, font: f32) -> LenCtx {
        LenCtx { font, root_font: self.out.root_font, vw: self.set.env.width, vh: self.set.env.height }
    }

    fn cascade(&self, m: &[Match], hints: &[Decl], inline: &[Decl], parent: &Rc<Style>, is_root: bool) -> Style {
        let mut s = Style::inherit(parent);
        let ua_end = m.iter().position(|x| x.0 >> 24 != 0).unwrap_or(m.len());
        let ua = m[..ua_end].iter().flat_map(|x| x.3.iter());
        let own = ua.clone();
        let au = m[ua_end..].iter().flat_map(|x| x.3.iter());
        let mut list: Vec<&Decl> = ua.chain(hints).chain(au).chain(inline).collect();
        if list.iter().any(|d| d.important) {
            list.retain(|d| !d.important);
            // Among important ones, inner trees and earlier layers win, and the browser's own over all.
            let rank = |k: u32| if k >> 24 == 0 { u32::MAX } else { !k };
            let of_rules = m.iter().flat_map(|x| x.3.iter().map(move |d| (rank(x.0), d)));
            let of_style = inline.iter().map(|d| (!(TREE_OWN + (1 << 24)), d));
            let mut last: Vec<(u32, &Decl)> = of_rules.chain(of_style).filter(|x| x.1.important).collect();
            last.sort_by_key(|x| x.0);
            list.extend(last.into_iter().map(|x| x.1));
        }
        // 1. Custom properties
        if list.iter().any(|d| d.prop == P::Custom) {
            let mut vars = Vars::over(&s.vars);
            for d in &list {
                if let Some(n) = &d.name {
                    let known = self.set.props.get(n);
                    let inherits = known.is_none_or(|p| p.0);
                    let val = match &*d.value {
                        "initial" if inherits => {
                            vars.own.insert(n.clone(), known.and_then(|p| p.1.clone()));
                            continue;
                        }
                        "inherit" if !inherits => parent.vars.get(n).cloned(),
                        "initial" | "inherit" | "unset" | "revert" | "revert-layer" => None,
                        _ => Some(d.value.clone()),
                    };
                    match val {
                        Some(v) if inherits => drop(vars.own.insert(n.clone(), Some(v))),
                        Some(v) => drop(vars.local.insert(n.clone(), v)),
                        None if inherits => drop(vars.own.remove(n)),
                        None => drop(vars.local.remove(n)),
                    }
                }
            }
            // Resolve references eagerly so descendants inherit computed values.
            let open = vars.own.iter().filter_map(|(k, v)| v.as_ref().filter(|v| v.contains("var(")).map(|v| (k, v)));
            let found: Vec<_> = open.map(|(k, v)| (k.clone(), subst(v, &vars).map(Arc::from))).collect();
            let open = vars.local.iter().filter(|(_, v)| v.contains("var("));
            let local: Vec<_> = open.map(|(k, v)| (k.clone(), subst(v, &vars))).collect();
            vars.own.extend(found);
            for (k, v) in local {
                match v {
                    Some(v) => drop(vars.local.insert(k, v.into())),
                    None => drop(vars.local.remove(&k)),
                }
            }
            s.vars = vars.finish();
        }
        // Of several values for the same property only the last one needs to be read.
        let mut seen = [0u64; 8];
        let mut rest = Vec::with_capacity(list.len());
        for d in list.into_iter().rev().filter(|d| d.prop != P::Custom && !d.known.wrong()) {
            let (word, bit) = (d.prop as usize / 64, 1 << (d.prop as usize % 64));
            if seen[word] & bit != 0 && d.prop.alone() {
                continue;
            }
            if d.has_var || d.known.right() {
                seen[word] |= bit;
            }
            rest.push(d);
        }
        rest.reverse();
        let list = rest;
        // System colours and `light-dark()` need to know whether the element is dark.
        for d in list.iter().filter(|d| d.prop == P::ColorScheme) {
            apply(&mut s, d, parent, &self.ctx(parent.font.size));
        }
        s.dark = s.scheme.as_ref().is_some_and(|w| {
            let has = |k: &str| w.split(' ').any(|t| t == k);
            has("dark") && (self.set.env.dark || !has("light"))
        });
        let was = crate::css::set_dark(s.dark);
        if is_root && s.dark {
            s.color = crate::css::canvas(true).1;
        }
        // 2. Font size and colour first (`em` and `currentcolor` depend on them), then everything else.
        let mut c = self.ctx(parent.font.size);
        // What the browser's own rules make of it alone is what `revert` goes back to.
        let back = |d: &Decl, s: &Style| match &*d.value {
            v if d.has_var => v.contains("revert") && subst(v, &s.vars).is_some_and(|v| reverts(&v)),
            v => reverts(v),
        };
        let mut plain = list.iter().any(|d| back(d, &s)).then(|| self.cascade(&m[..ua_end], &[], &[], parent, is_root));
        if let Some(u) = &mut plain {
            u.fit_size(parent, true);
        }
        for d in &list {
            if matches!(d.prop, P::Font | P::FontSize | P::FontFamily | P::Color | P::All) {
                match &plain {
                    Some(u) if back(d, &s) => copy_prop(&mut s, u, d.prop),
                    _ => apply(&mut s, d, parent, &c),
                }
            }
        }
        s.fit_size(parent, false);
        if is_root {
            c.root_font = s.font.size;
        }
        c.font = s.font.size;
        if let Some(u) = &mut plain {
            // The same with the size and colour that the element has in the end.
            (u.font.size, u.size_word, u.size_fixed, u.color) = (s.font.size, s.size_word, s.size_fixed, s.color);
            own.filter(|d| !matches!(d.prop, P::Color | P::FontSize | P::Font | P::All | P::Custom)).for_each(|d| apply(u, d, parent, &c));
        }
        for d in &list {
            if !matches!(d.prop, P::Color | P::FontSize) {
                if matches!(d.prop, P::Font | P::All) || plain.is_some() && back(d, &s) {
                    let kept = (s.font.size, s.size_word, s.size_fixed, s.color);
                    match &plain {
                        Some(u) if back(d, &s) => copy_prop(&mut s, u, d.prop),
                        _ => apply(&mut s, d, parent, &LenCtx { font: parent.font.size, ..c }),
                    }
                    (s.font.size, s.size_word, s.size_fixed, s.color) = kept;
                } else {
                    apply(&mut s, d, parent, &c);
                }
            }
        }
        crate::css::set_dark(was);
        s
    }
}

/// The words of `color-scheme`, with `only` at the end. None inside for `normal`.
fn color_scheme(v: &str) -> Option<Option<Arc<str>>> {
    let mut l: Vec<String> = v.split_ascii_whitespace().map(|w| if ["light", "dark", "only", "normal"].iter().any(|k| w.eq_ignore_ascii_case(k)) { w.to_ascii_lowercase() } else { w.into() }).collect();
    if l == ["normal"] {
        return Some(None);
    }
    let only = l.first().is_some_and(|w| w == "only") || l.last().is_some_and(|w| w == "only");
    if only {
        let i = l.iter().position(|w| w == "only")?;
        l.remove(i);
    }
    let ident = |w: &String| !w.starts_with(|c: char| c.is_ascii_digit()) && w.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_');
    if l.is_empty() || !l.iter().all(|w| ident(w) && !WIDE.contains(&w.as_str()) && !matches!(w.as_str(), "normal" | "only" | "default")) {
        return None;
    }
    Some(Some((l.join(" ") + if only { " only" } else { "" }).into()))
}

/// `base` with the declarations of a keyframe.
pub fn keyframe_style(base: &Style, parent: &Style, decls: &[Decl], set: &StyleSet, root_font: f32) -> Style {
    let mut s = base.clone();
    let c = LenCtx { font: base.font.size, root_font, vw: set.env.width, vh: set.env.height };
    let was = crate::css::set_dark(base.dark);
    decls.iter().for_each(|d| apply(&mut s, d, parent, &c));
    crate::css::set_dark(was);
    s
}

fn fixup(s: &mut Style, parent: &Style, is_root: bool) {
    // Layout and painting call themselves once per level.
    if s.depth > crate::limits::TREE {
        s.display = Display::None;
    }
    s.orig_inline = s.display.inline_level();
    s.floats = s.float != Side::None;
    if s.position == Position::Absolute || s.position == Position::Fixed {
        s.float = Side::None;
    }
    let parent_blockifies = matches!(parent.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid);
    if s.out_of_flow() || s.float != Side::None || is_root || parent_blockifies {
        s.display = s.display.blockify();
    }
    if parent_blockifies {
        s.float = Side::None;
    }
    // `visible` computes to `auto` when the other axis can be scrolled.
    if s.overflow_y == Overflow::Visible && !matches!(s.overflow_x, Overflow::Visible | Overflow::Clip) {
        s.overflow_y = Overflow::Auto;
    } else if s.overflow_x == Overflow::Visible && !matches!(s.overflow_y, Overflow::Visible | Overflow::Clip) {
        s.overflow_x = Overflow::Auto;
    }
    for i in 0..4 {
        if s.border_style[i] == BorderStyle::None {
            s.border_width[i] = 0.0;
        }
    }
}

fn expand_attr(c: &str, e: &crate::dom::Element) -> String {
    let mut out = String::new();
    for (i, part) in c.split('\u{1}').enumerate() {
        if i % 2 == 0 {
            out.push_str(part);
        } else {
            out.push_str(e.attr(part).unwrap_or(""));
        }
    }
    out
}

fn presentational_hints(dom: &Dom, id: NodeId) -> Vec<Decl> {
    let e = dom.el(id).unwrap();
    let mut out = Vec::new();
    // Cells also get some from their table.
    if e.attrs.is_empty() && !matches!(e.tag.as_str(), "td" | "th") {
        return out;
    }
    let mut add = |n: &str, v: &str| out.extend(crate::css::make_decl(n, v));
    let dim = |v: &str| -> Option<String> {
        let v = v.trim();
        if let Some(p) = v.strip_suffix('%') {
            return num(p).map(|p| format!("{p}%"));
        }
        let e = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
        num(&v[..e]).map(|p| format!("{p}px"))
    };
    if e.svg {
        for (k, v) in &e.attrs {
            match k.as_str() {
                "fill" | "stroke" | "stroke-width" | "opacity" | "display" | "visibility" | "color" | "font-family" | "font-weight" | "font-style" | "letter-spacing" | "fill-opacity" | "stroke-opacity" | "fill-rule" | "clip-rule"
                | "stroke-linecap" | "stroke-linejoin" | "stroke-miterlimit" | "stroke-dasharray" | "stroke-dashoffset" | "text-anchor" | "dominant-baseline" | "stop-color" | "stop-opacity" | "vector-effect" => add(k, v),
                "font-size" => add(k, &if num(v.trim()).is_some() { format!("{}px", v.trim()) } else { v.to_string() }),
                "width" | "height" if e.tag == "svg" => {
                    if num(v.trim()).is_some() {
                        add(k, &format!("{}px", v.trim()));
                    } else {
                        add(k, v);
                    }
                }
                _ => {}
            }
        }
        return out;
    }
    let t = e.tag.as_str();
    let tableish = matches!(t, "table" | "td" | "th" | "tr" | "tbody" | "thead" | "tfoot" | "col");
    for (k, v) in &e.attrs {
        match k.as_str() {
            "width" | "height" if tableish || matches!(t, "img" | "video" | "canvas" | "iframe" | "embed" | "object" | "hr") || t == "input" && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")) => {
                if t != "canvas" {
                    if let Some(d) = dim(v) {
                        if d != "0px" || !tableish {
                            add(k, &d);
                        }
                    }
                }
            }
            "bgcolor" if tableish || t == "body" => {
                if parse_color(v).is_some() {
                    add("background-color", v);
                } else {
                    add("background-color", &format!("#{}", v.trim_start_matches('#')));
                }
            }
            "background" if tableish || t == "body" => add("background-image", &format!("url({v})")),
            "text" if t == "body" => add("color", v),
            "color" if t == "font" => add("color", v),
            "face" if t == "font" => add("font-family", v),
            "size" if t == "font" => {
                let n = v.trim();
                let k = if let Some(r) = n.strip_prefix('+') { 3 + r.parse::<i32>().unwrap_or(0) } else if n.starts_with('-') { 3 + n.parse::<i32>().unwrap_or(0) } else { n.parse().unwrap_or(3) };
                add("font-size", SIZES[k.clamp(1, 7) as usize].0);
            }
            "align" => match (t, v.to_ascii_lowercase().as_str()) {
                ("img" | "table" | "iframe", a @ ("left" | "right")) => add("float", a),
                ("table", "center") => add("margin-inline", "auto"),
                ("table", _) => {}
                ("img", a) => add("vertical-align", if a == "center" { "middle" } else { a }),
                ("hr", "left") => add("margin-inline", "0 auto"),
                ("hr", "right") => add("margin-inline", "auto 0"),
                ("hr" | "caption", _) => {}
                ("div" | "p" | "td" | "th" | "tr" | "tbody" | "thead" | "tfoot", a @ ("left" | "center" | "right" | "middle")) => add("text-align", &format!("-webkit-{}", a.replace("middle", "center"))),
                ("legend", a @ ("left" | "center" | "right")) => {
                    add("text-align", a);
                    add("justify-self", a);
                }
                (_, "middle") => add("text-align", "center"),
                (_, a) => add("text-align", a),
            },
            "valign" => add("vertical-align", v),
            "nowrap" => add("white-space", "nowrap"),
            "border" if matches!(t, "table" | "img") => {
                if let Some(d) = dim(if v.is_empty() { "1" } else { v }) {
                    add("border", &format!("{d} solid #808080"));
                }
            }
            "cellspacing" if t == "table" => {
                if let Some(d) = dim(v) {
                    add("border-spacing", &d);
                }
            }
            "hspace" if t == "img" => {
                if let Some(d) = dim(v) {
                    add("margin-inline", &d);
                }
            }
            "vspace" if t == "img" => {
                if let Some(d) = dim(v) {
                    add("margin-block", &d);
                }
            }
            "type" if t == "ol" => add("list-style-type", match v.as_str() {
                "a" => "lower-alpha",
                "A" => "upper-alpha",
                "i" => "lower-roman",
                "I" => "upper-roman",
                _ => "decimal",
            }),
            _ => {}
        }
    }
    if matches!(t, "td" | "th") {
        let table = dom.closest(id, |e| e.tag == "table");
        if let Some(te) = table.and_then(|t| dom.el(t)) {
            if let Some(d) = te.attr("cellpadding").and_then(dim) {
                add("padding", &d);
            }
            if te.attr("border").is_some_and(|b| b != "0") {
                add("border", "1px solid #808080");
            }
        }
    }
    out
}

/// The property an individual transformation comes from.
pub fn spot(o: &TfOp) -> P {
    match o {
        TfOp::Translate(..) => P::Translate,
        TfOp::Rotate(_) => P::Rotate,
        _ => P::Scale,
    }
}

impl Style {
    /// Adds an individual transformation; they apply in a fixed order.
    fn set_place(&mut self, op: Option<TfOp>) {
        let rank = |o: &TfOp| [P::Translate, P::Rotate, P::Scale].iter().position(|p| *p == spot(o));
        self.place.extend(op);
        self.place.sort_by_key(rank);
    }
}

/// Substitutes `var()`; `None` when a reference is invalid at computed-value time.
fn subst(raw: &str, vars: &Vars) -> Option<String> {
    // Variables made of variables multiply, so both the steps and the result have a limit.
    subst_in(raw, vars, 0, &mut 20_000)
}
fn subst_in(mut raw: &str, vars: &Vars, depth: u8, left: &mut u32) -> Option<String> {
    if depth > 16 {
        return None;
    }
    // What is put in never grows together with its neighbours.
    fn gap(a: &str, b: &str) -> &'static str {
        let word = |c: char| c.is_alphanumeric() || "-_%.\"'".contains(c);
        let (a, b) = (a.chars().next_back(), b.chars().next());
        if a.is_some_and(|c| word(c) || c == ')') && b.is_some_and(|c| word(c) || c == '#' || c == '+') { " " } else { "" }
    }
    let mut out = String::new();
    // Whether the end of `out` borders on something put in.
    let mut seam = false;
    loop {
        let (i, l) = match (raw.find("var("), raw.find("env(")) {
            (Some(a), Some(b)) => (a.min(b), a < b),
            (Some(a), None) => (a, true),
            (None, Some(b)) => (b, false),
            _ => {
                if seam {
                    out += gap(&out, raw);
                }
                return Some(out + raw);
            }
        };
        *left = left.checked_sub(1)?;
        let head = &raw[..i];
        if !head.is_empty() {
            if seam {
                out += gap(&out, head);
            }
            out += head;
            seam = true;
        }
        let rest = &raw[i + 4..];
        let mut depth_p = 1;
        let mut end = rest.len();
        for (k, c) in rest.bytes().enumerate() {
            match c {
                b'(' => depth_p += 1,
                b')' => {
                    depth_p -= 1;
                    if depth_p == 0 {
                        end = k;
                        break;
                    }
                }
                _ => {}
            }
        }
        let inner = &rest[..end];
        let (name, fb) = match inner.split_once(',') {
            Some((n, f)) => (n.trim(), Some(f.trim())),
            None => (inner.trim(), None),
        };
        let val = match vars.get(name).filter(|_| l) {
            Some(v) => subst_in(v, vars, depth + 1, left).or_else(|| fb.and_then(|f| subst_in(f, vars, depth + 1, left))),
            None => match fb {
                Some(f) => subst_in(f, vars, depth + 1, left),
                None if !l => Some("0px".into()),
                None => None,
            },
        }?;
        if !val.is_empty() {
            if seam {
                out += gap(&out, &val);
            }
            out += &val;
            seam = true;
        } else if !head.is_empty() {
            seam = false;
        }
        if out.len() > 1 << 20 {
            return None;
        }
        raw = rest.get(end + 1..).unwrap_or("");
    }
}

// ───────────────────────────── declaration application ─────────────────────────────

fn apply(s: &mut Style, d: &Decl, p: &Style, c: &LenCtx) {
    let owned;
    let v: &str = if d.has_var {
        match subst(&d.value, &s.vars) {
            Some(x) if !x.trim().is_empty() && crate::limits::flat(&x, crate::limits::BRACKETS) => {
                owned = x;
                owned.trim()
            }
            _ => "unset",
        }
    } else {
        &d.value
    };
    let kw = v.trim();
    match WIDE.iter().position(|w| kw.eq_ignore_ascii_case(w)) {
        Some(0) => copy_prop(s, p, d.prop),
        Some(1) => {
            copy_prop(s, &Style::initial(), d.prop);
            if s.dark && matches!(d.prop, P::Color | P::All) {
                s.color = crate::css::canvas(true).1;
            }
        }
        Some(_) => copy_prop(s, &Style::inherit(p), d.prop),
        // Only with its variables a value can turn out wrong here and still count, as `unset`.
        None if d.has_var => {
            if set_prop(s, d.prop, kw, p, c).is_none() {
                copy_prop(s, &Style::inherit(p), d.prop);
            }
            return;
        }
        None if d.known.wrong() => return,
        None => {
            let ok = set_prop(s, d.prop, kw, p, c).is_some();
            return d.known.set(ok);
        }
    }
    if !d.has_var {
        d.known.set(true);
    }
}

/// Values that every property takes.
const WIDE: [&str; 5] = ["inherit", "initial", "unset", "revert", "revert-layer"];
/// Whether a value asks for that of the browser's own style sheet. Layers are not gone through one by one.
fn reverts(v: &str) -> bool {
    WIDE[3..].iter().any(|w| v.trim().eq_ignore_ascii_case(w))
}

fn copy_prop(s: &mut Style, src: &Style, prop: P) {
    macro_rules! cp { ($($f:ident),*) => {{ $(s.$f = src.$f.clone();)* }}; }
    macro_rules! ends { ($f:ident, $a:expr) => {{ s.$f[$a] = src.$f[$a].clone(); s.$f[$a ^ 2] = src.$f[$a ^ 2].clone(); }}; }
    // Properties of single layers go back to their first value; they are never inherited by themselves.
    macro_rules! layers { ($($to:tt)*) => { s.bg_layers.iter_mut().for_each(|l| l$($to)* = BgLayer::blank()$($to)*) }; }
    match prop {
        P::Display => cp!(display),
        P::Position => cp!(position),
        P::Float => cp!(float),
        P::Clear => cp!(clear),
        P::Color => cp!(color),
        P::Background => cp!(background, bg_layers, bg_clip_text),
        P::BackgroundColor => cp!(background),
        P::BackgroundImage => cp!(bg_layers),
        P::BackgroundPosition => layers!(.pos),
        P::BackgroundPositionX => layers!(.pos.0),
        P::BackgroundPositionY => layers!(.pos.1),
        P::BackgroundSize => layers!(.size),
        P::BackgroundRepeat => layers!(.repeat),
        P::BackgroundClip => cp!(bg_clip_text),
        P::Font => cp!(font, size_word, size_fixed, mono, line_height),
        P::FontSize => {
            s.font.size = src.font.size;
            cp!(size_word, size_fixed);
        }
        P::FontWeight => s.font.weight = src.font.weight,
        P::FontStyle => s.font.italic = src.font.italic,
        P::FontFamily => {
            s.font.family = src.font.family;
            cp!(mono);
        }
        P::FontStretch | P::FontVariationSettings => s.font.axes = src.font.axes,
        P::Mask | P::MaskImage | P::MaskSize | P::MaskPosition | P::MaskRepeat => cp!(mask),
        P::LineHeight => cp!(line_height),
        P::LetterSpacing => cp!(letter_spacing),
        P::TextAlign => cp!(text_align),
        P::TextDecoration => cp!(deco, deco_color),
        P::TextTransform => cp!(text_transform),
        P::WhiteSpace => cp!(white_space),
        P::ListStyle => cp!(list_type, list_inside),
        P::ListStyleType => cp!(list_type),
        P::ListStylePosition => cp!(list_inside),
        P::Margin => cp!(margin),
        P::Padding => cp!(padding),
        P::MarginTop | P::MarginRight | P::MarginBottom | P::MarginLeft => s.margin[side(prop)] = src.margin[side(prop)].clone(),
        P::PaddingTop | P::PaddingRight | P::PaddingBottom | P::PaddingLeft => s.padding[side(prop)] = src.padding[side(prop)].clone(),
        P::MarginInline => ends!(margin, 1),
        P::MarginBlock => ends!(margin, 0),
        P::ScrollMargin => cp!(scroll_margin),
        P::ScrollPadding => cp!(scroll_padding),
        P::ScrollMarginTop | P::ScrollMarginRight | P::ScrollMarginBottom | P::ScrollMarginLeft => s.scroll_margin[side(prop)] = src.scroll_margin[side(prop)],
        P::ScrollPaddingTop | P::ScrollPaddingRight | P::ScrollPaddingBottom | P::ScrollPaddingLeft => s.scroll_padding[side(prop)] = src.scroll_padding[side(prop)].clone(),
        P::ScrollMarginInline => ends!(scroll_margin, 1),
        P::ScrollMarginBlock => ends!(scroll_margin, 0),
        P::ScrollPaddingInline => ends!(scroll_padding, 1),
        P::ScrollPaddingBlock => ends!(scroll_padding, 0),
        P::PaddingInline => ends!(padding, 1),
        P::PaddingBlock => ends!(padding, 0),
        P::InsetInline => ends!(inset, 1),
        P::InsetBlock => ends!(inset, 0),
        P::BorderInline | P::BorderBlock => {
            let a = (prop == P::BorderInline) as usize;
            ends!(border_width, a);
            ends!(border_style, a);
            ends!(border_color, a);
        }
        P::BorderTopWidth | P::BorderRightWidth | P::BorderBottomWidth | P::BorderLeftWidth => s.border_width[side(prop)] = src.border_width[side(prop)],
        P::BorderTopStyle | P::BorderRightStyle | P::BorderBottomStyle | P::BorderLeftStyle => s.border_style[side(prop)] = src.border_style[side(prop)],
        P::BorderTopLeftRadius => s.radius[0] = src.radius[0].clone(),
        P::BorderTopRightRadius => s.radius[1] = src.radius[1].clone(),
        P::BorderBottomRightRadius => s.radius[2] = src.radius[2].clone(),
        P::BorderBottomLeftRadius => s.radius[3] = src.radius[3].clone(),
        P::BorderCollapse => cp!(border_collapse),
        P::BorderSpacing => cp!(border_spacing),
        P::Outline => cp!(outline),
        P::TextIndent => cp!(text_indent),
        P::TextOverflow => cp!(ellipsis),
        P::TextWrap => cp!(white_space),
        P::WordBreak => cp!(break_all, keep_all),
        P::OverflowWrap => cp!(break_word),
        P::AspectRatio => cp!(aspect),
        P::ObjectFit => cp!(object_fit),
        P::Clip | P::ClipPath | P::ContentVisibility => cp!(clipped_out),
        P::TransformOrigin => cp!(transform_origin),
        P::Border => cp!(border_width, border_style, border_color),
        P::BorderColor => cp!(border_color),
        P::BorderStyle => cp!(border_style),
        P::BorderWidth => cp!(border_width),
        P::BorderTopColor | P::BorderRightColor | P::BorderBottomColor | P::BorderLeftColor => s.border_color[side(prop)] = src.border_color[side(prop)],
        P::BorderTop | P::BorderRight | P::BorderBottom | P::BorderLeft => {
            let i = side(prop);
            s.border_width[i] = src.border_width[i];
            s.border_style[i] = src.border_style[i];
            s.border_color[i] = src.border_color[i];
        }
        P::BorderRadius => cp!(radius),
        P::BoxSizing => cp!(border_box),
        P::BoxShadow => cp!(shadows),
        P::Width => cp!(width),
        P::Height => cp!(height),
        P::MinWidth => cp!(min_width),
        P::MinHeight => cp!(min_height),
        P::MaxWidth => cp!(max_width),
        P::MaxHeight => cp!(max_height),
        P::Top | P::Right | P::Bottom | P::Left => s.inset[side(prop)] = src.inset[side(prop)].clone(),
        P::Inset => cp!(inset),
        P::ZIndex => cp!(z_index),
        P::Isolation | P::WillChange | P::Filter | P::BackdropFilter | P::MixBlendMode | P::Perspective => {
            let bit = 1 << (prop as u16 - P::Isolation as u16);
            s.isolate = s.isolate & !bit | src.isolate & bit;
            match prop {
                P::Filter => cp!(filter),
                P::BackdropFilter => cp!(backdrop),
                P::MixBlendMode => cp!(blend),
                _ => {}
            }
        }
        P::Overflow => cp!(overflow_x, overflow_y),
        P::OverflowX => cp!(overflow_x),
        P::ScrollbarWidth => cp!(bar),
        P::OverflowY => cp!(overflow_y),
        P::Opacity => cp!(opacity),
        P::Transition | P::TransitionProperty | P::TransitionDuration | P::TransitionDelay | P::TransitionTimingFunction | P::Animation | P::AnimationName | P::AnimationDuration
        | P::AnimationDelay | P::AnimationTimingFunction | P::AnimationIterationCount | P::AnimationDirection | P::AnimationFillMode | P::AnimationPlayState => {
            let from = src.motion.clone().unwrap_or_default();
            let m = Rc::make_mut(s.motion.get_or_insert_default());
            match prop {
                P::Transition => (m.props, m.durs, m.delays, m.eases) = (from.props.clone(), from.durs.clone(), from.delays.clone(), from.eases.clone()),
                P::TransitionProperty => m.props = from.props.clone(),
                P::TransitionDuration => m.durs = from.durs.clone(),
                P::TransitionDelay => m.delays = from.delays.clone(),
                P::TransitionTimingFunction => m.eases = from.eases.clone(),
                P::AnimationName => m.names = from.names.clone(),
                P::AnimationDuration => m.a_durs = from.a_durs.clone(),
                P::AnimationDelay => m.a_delays = from.a_delays.clone(),
                P::AnimationTimingFunction => m.a_eases = from.a_eases.clone(),
                P::AnimationIterationCount => m.iters = from.iters.clone(),
                P::AnimationDirection => m.dirs = from.dirs.clone(),
                P::AnimationFillMode => m.fills = from.fills.clone(),
                P::AnimationPlayState => m.paused = from.paused.clone(),
                _ => *m = Motion { props: std::mem::take(&mut m.props), durs: std::mem::take(&mut m.durs), delays: std::mem::take(&mut m.delays), eases: std::mem::take(&mut m.eases), ..(*from).clone() },
            }
        }
        P::Visibility => cp!(visible),
        P::Transform => cp!(transform),
        P::Translate | P::Rotate | P::Scale => {
            s.place.retain(|o| spot(o) != prop);
            s.set_place(src.place.iter().find(|o| spot(o) == prop).cloned());
        }
        P::VerticalAlign => cp!(vertical_align),
        P::Cursor => cp!(cursor),
        P::PointerEvents => cp!(pointer_events),
        P::ColorScheme => cp!(scheme),
        P::PrintColorAdjust => cp!(exact),
        P::Fill => cp!(fill),
        P::Stroke => cp!(stroke),
        P::StrokeWidth => cp!(stroke_width),
        P::StrokeDashoffset => cp!(stroke_dashoffset),
        P::FillOpacity | P::StrokeOpacity | P::FillRule | P::ClipRule | P::StrokeLinecap | P::StrokeLinejoin | P::StrokeMiterlimit | P::StrokeDasharray | P::TextAnchor | P::DominantBaseline | P::StopColor | P::StopOpacity | P::TransformBox | P::VectorEffect => cp!(svg),
        P::Flex => cp!(flex_grow, flex_shrink, flex_basis),
        P::FlexGrow => cp!(flex_grow),
        P::FlexShrink => cp!(flex_shrink),
        P::FlexBasis => cp!(flex_basis),
        P::FlexDirection => cp!(flex_column, flex_reverse),
        P::FlexWrap => cp!(flex_wrap),
        P::FlexFlow => cp!(flex_column, flex_reverse, flex_wrap),
        P::Order => cp!(order),
        P::Content => cp!(content),
        P::AlignItems => cp!(align_items),
        P::AlignSelf => cp!(align_self),
        P::AlignContent => cp!(align_content),
        P::JustifyContent => cp!(justify_content),
        P::JustifyItems => cp!(justify_items),
        P::JustifySelf => cp!(justify_self),
        P::PlaceItems => cp!(align_items, justify_items),
        P::PlaceContent => cp!(align_content, justify_content),
        P::PlaceSelf => cp!(align_self, justify_self),
        P::Gap => cp!(row_gap, col_gap),
        P::RowGap => cp!(row_gap),
        P::ColumnGap => cp!(col_gap),
        P::GridTemplateColumns => cp!(grid_cols),
        P::GridTemplateRows => cp!(grid_rows),
        P::GridTemplateAreas => cp!(grid_areas),
        P::GridTemplate => cp!(grid_cols, grid_rows, grid_areas),
        P::Grid => cp!(grid_cols, grid_rows, grid_areas, auto_rows, auto_cols, auto_flow_col, auto_flow_dense),
        P::GridAutoRows => cp!(auto_rows),
        P::GridAutoColumns => cp!(auto_cols),
        P::GridAutoFlow => cp!(auto_flow_col, auto_flow_dense),
        P::GridColumn => cp!(grid_col),
        P::GridRow => cp!(grid_row),
        P::GridArea => cp!(grid_row, grid_col),
        P::GridColumnStart => s.grid_col.0 = src.grid_col.0.clone(),
        P::GridColumnEnd => s.grid_col.1 = src.grid_col.1.clone(),
        P::GridRowStart => s.grid_row.0 = src.grid_row.0.clone(),
        P::GridRowEnd => s.grid_row.1 = src.grid_row.1.clone(),
        P::LineClamp => cp!(line_clamp),
        P::TableLayout => cp!(table_fixed),
        P::Columns => cp!(columns, col_width),
        P::ColumnCount => cp!(columns),
        P::ColumnWidth => cp!(col_width),
        P::ColumnFill => cp!(col_fill),
        P::ColumnSpan => cp!(col_span),
        P::ColumnRule => cp!(col_rule),
        P::ColumnRuleWidth => s.col_rule.0 = src.col_rule.0,
        P::ColumnRuleStyle => s.col_rule.1 = src.col_rule.1,
        P::ColumnRuleColor => s.col_rule.2 = src.col_rule.2,
        P::BreakBefore => s.breaks[0] = src.breaks[0],
        P::BreakAfter => s.breaks[1] = src.breaks[1],
        P::BreakInside => s.breaks[2] = src.breaks[2],
        P::Orphans => cp!(orphans),
        P::Widows => cp!(widows),
        P::Appearance => cp!(appearance_none),
        P::All => {
            *s = Style { vars: s.vars.clone(), depth: s.depth, two_i: s.two_i, ..src.clone() };
        }
        P::Custom | P::CounterReset | P::Direction => {}
    }
}

fn four<T: Clone>(v: Vec<T>) -> Option<[T; 4]> {
    let g = |i: usize| v[i].clone();
    Some(match v.len() {
        1 => [g(0), g(0), g(0), g(0)],
        2 => [g(0), g(1), g(0), g(1)],
        3 => [g(0), g(1), g(2), g(1)],
        4 => [g(0), g(1), g(2), g(3)],
        _ => return None,
    })
}

fn color_or_current(v: &str) -> Option<Option<Color>> {
    if v.eq_ignore_ascii_case("currentcolor") { Some(None) } else { parse_color(v).map(Some) }
}

fn border_width(v: &str, c: &LenCtx) -> Option<f32> {
    match v {
        "thin" => Some(1.0),
        "medium" => Some(3.0),
        "thick" => Some(5.0),
        _ => match amount(v, c)? {
            Len::Px(x) => Some(if x > 0.0 && x < 1.0 { 1.0 } else { x }),
            _ => None,
        },
    }
}

fn border_style(v: &str) -> Option<BorderStyle> {
    Some(match v {
        "none" | "hidden" => BorderStyle::None,
        "solid" | "inset" | "outset" | "groove" | "ridge" => BorderStyle::Solid,
        "dashed" => BorderStyle::Dashed,
        "dotted" => BorderStyle::Dotted,
        "double" => BorderStyle::Double,
        _ => return None,
    })
}

/// Width, style and colour of a border or an outline, in any order.
fn parse_line(v: &str, c: &LenCtx) -> Option<(f32, BorderStyle, Option<Color>)> {
    let (mut w, mut st, mut col) = (None, None, None);
    for t in words(v) {
        let twice = if let Some(x) = border_style(t) {
            st.replace(x).is_some()
        } else if let Some(x) = border_width(t, c) {
            w.replace(x).is_some()
        } else {
            col.replace(color_or_current(t)?).is_some()
        };
        (!twice).then_some(())?;
    }
    (!v.trim().is_empty()).then_some((w.unwrap_or(3.0), st.unwrap_or(BorderStyle::None), col.flatten()))
}

fn parse_align(v: &str, prop: P) -> Option<Align> {
    let v = v.strip_prefix("safe ").or_else(|| v.strip_prefix("unsafe ")).unwrap_or(v);
    // Not every word is one of every property.
    let (content, own, across) = (matches!(prop, P::AlignContent | P::JustifyContent), matches!(prop, P::AlignSelf | P::JustifySelf), matches!(prop, P::JustifyContent | P::JustifyItems | P::JustifySelf));
    let fits = match v {
        "auto" => own,
        "left" | "right" => across,
        "self-start" | "self-end" | "anchor-center" => !content,
        "baseline" | "first baseline" | "last baseline" => prop != P::JustifyContent,
        "legacy" | "legacy center" => prop == P::JustifyItems,
        _ => content || !v.starts_with("space-"),
    };
    fits.then_some(())?;
    Some(match v {
        "auto" => Align::Auto,
        "normal" | "legacy" => Align::Normal,
        "stretch" => Align::Stretch,
        "flex-start" | "start" | "left" | "self-start" => Align::Start,
        "center" | "anchor-center" | "legacy center" => Align::Center,
        "flex-end" | "end" | "right" | "self-end" => Align::End,
        "baseline" | "first baseline" | "last baseline" => Align::Baseline,
        "space-between" => Align::Between,
        "space-around" => Align::Around,
        "space-evenly" => Align::Evenly,
        _ => return None,
    })
}

/// Words for the size of a font, with what they mean for most fonts and for `monospace`.
const SIZES: [(&str, f32, f32); 8] = [("xx-small", 9.0, 9.0), ("x-small", 10.0, 10.0), ("small", 13.0, 12.0), ("medium", 16.0, 13.0), ("large", 18.0, 16.0), ("x-large", 24.0, 20.0), ("xx-large", 32.0, 26.0), ("xxx-large", 48.0, 39.0)];

/// The size, the word it comes from, and whether an absolute length went into it.
fn font_size(v: &str, p: &Style, c: &LenCtx) -> Option<(f32, Option<u8>, bool)> {
    if let Some(i) = SIZES.iter().position(|s| s.0 == v) {
        return Some((SIZES[i].1, Some(i as u8), false));
    }
    Some(match v {
        "smaller" => (p.font.size / 1.2, None, p.size_fixed),
        "larger" => (p.font.size * 1.2, None, p.size_fixed),
        _ => {
            let own = v.contains('(') || !["%", "em", "ex", "ch", "lh", "cap", "ic"].iter().any(|u| v.strip_suffix(u).is_some_and(|n| num(n).is_some()));
            (amount(v, c)?.resolve(p.font.size)?.max(0.0), None, own || p.size_fixed)
        }
    })
}
/// Whether a list of families is `monospace` alone.
fn is_mono(v: &str) -> bool {
    v.trim().eq_ignore_ascii_case("monospace")
}

fn font_weight(v: &str, p: &Style) -> Option<u16> {
    Some(match v {
        "normal" => 400,
        "bold" => 700,
        "bolder" => if p.font.weight < 400 { 400 } else if p.font.weight < 600 { 700 } else { 900 },
        "lighter" => if p.font.weight < 600 { 100 } else { 400 },
        _ => if v.contains('(') { calc_number(v).map(|w| w.clamp(1.0, 1000.0)) } else { num(v).filter(|w| (1.0..=1000.0).contains(w)) }? as u16,
    })
}

fn line_height(v: &str, c: &LenCtx) -> Option<LineHeight> {
    if v == "normal" {
        return Some(LineHeight::Normal);
    }
    if let Some(n) = num(v) {
        return Some(LineHeight::Num(n)).filter(|_| n >= 0.0);
    }
    if v.contains('(') {
        if let Some(n) = number(v, c) {
            return Some(LineHeight::Num(n.max(0.0)));
        }
    }
    Some(LineHeight::Px(amount(v, c)?.resolve(c.font)?))
}

/// Whether `v` is a value of the property, so that a declaration counts at all.
pub fn accepts(prop: P, v: &str) -> bool {
    let v = v.trim();
    if v.contains("var(") || v.contains("env(") || WIDE.iter().any(|w| v.eq_ignore_ascii_case(w)) {
        return true;
    }
    let c = LenCtx { font: 16.0, root_font: 16.0, vw: 1000.0, vh: 1000.0 };
    thread_local! {
        /// The second one only takes the values, of whatever kind they are.
        static TRY: RefCell<(Style, Style)> = RefCell::new((Style::initial(), Style::initial()));
    }
    crate::limits::flat(v, crate::limits::BRACKETS)
        && TRY.with(|t| {
            let (from, to) = &mut *t.borrow_mut();
            set_prop(to, prop, v, from, &c).is_some()
        })
}

/// Sets a property, or returns `None` and leaves the style as it was.
fn set_prop(s: &mut Style, prop: P, v: &str, p: &Style, c: &LenCtx) -> Option<()> {
    let known = known_current(v, if prop == P::Color { p.color } else { s.color });
    let v = known.as_deref().unwrap_or(v);
    try_set(s, prop, v, p, c).or_else(|| try_set(s, prop, &plain(v)?, p, c))
}

/// Where the string or the address in `url(…)` that begins at `i` ends.
fn literal(b: &[u8], i: usize) -> Option<usize> {
    let (mut j, end) = match b[i] {
        q @ (b'"' | b'\'') => (i + 1, q),
        b'u' | b'U' if b.get(i..i + 4).is_some_and(|w| w.eq_ignore_ascii_case(b"url(")) && !b[..i].last().is_some_and(|p| p.is_ascii_alphanumeric() || matches!(p, b'-' | b'_')) => (i + 4, b')'),
        _ => return None,
    };
    while j < b.len() && b[j] != end {
        // A string inside of the brackets.
        if end == b')' && matches!(b[j], b'"' | b'\'') {
            j = literal(b, j)?;
            continue;
        }
        j += if b[j] == b'\\' { 2 } else { 1 };
    }
    Some((j + 1).min(b.len()))
}

/// `v` as it is usually written: keywords in small letters and single spaces between words.
fn plain(v: &str) -> Option<String> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'[' {
            // Names of grid lines.
            let e = v[i..].find(']').map_or(b.len(), |e| i + e + 1);
            out.extend(&b[i..e]);
            i = e;
        } else if let Some(e) = literal(b, i) {
            // The name of the function, too.
            let from = if b[i] == b'"' || b[i] == b'\'' { i } else { i + 4 };
            out.extend(b[i..from].iter().map(u8::to_ascii_lowercase));
            out.extend(&b[from..e]);
            i = e;
        } else if b[i] == b'\\' {
            out.extend(&b[i..(i + 2).min(b.len())]);
            i += 2;
        } else if b[i].is_ascii_whitespace() {
            while b.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            if i < b.len() && !matches!(b[i], b')' | b',') && !matches!(out.last(), None | Some(b'(' | b',')) {
                out.push(b' ');
            }
        } else {
            out.push(b[i].to_ascii_lowercase());
            i += 1;
        }
    }
    String::from_utf8(out).ok().filter(|o| o != v)
}

/// `v` with the colour itself for every `currentcolor` inside of functions.
fn known_current(v: &str, now: Color) -> Option<String> {
    const WORD: &str = "currentcolor";
    let b = v.as_bytes();
    let (mut depth, mut from, mut i) = (0, 0, 0);
    let mut out = String::new();
    while i < b.len() {
        if let Some(e) = literal(b, i) {
            i = e;
            continue;
        }
        match b[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'c' | b'C' if depth > 0 && b.get(i..i + WORD.len()).is_some_and(|w| w.eq_ignore_ascii_case(WORD.as_bytes())) => {
                out += &v[from..i];
                out += &format!("#{:02x}{:02x}{:02x}{:02x}", now.r, now.g, now.b, now.a);
                i += WORD.len();
                from = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    (from > 0).then(|| out + &v[from..])
}

/// A length or percentage, but no keyword.
fn plain_len(v: &str, c: &LenCtx) -> Option<Len> {
    parse_len(v, c).filter(|l| matches!(l, Len::Px(_) | Len::Pct(_) | Len::Calc(_)))
}

/// Without negative ones: a calculation stops at zero, a written number is an error.
fn nonneg(v: &str, l: Len) -> Option<Len> {
    match l {
        Len::Px(x) | Len::Pct(x) if x < 0.0 => v.contains('(').then_some(Len::ZERO),
        l => Some(l),
    }
}

pub fn amount(v: &str, c: &LenCtx) -> Option<Len> {
    nonneg(v, plain_len(v, c)?)
}

fn auto_len(v: &str, c: &LenCtx) -> Option<Len> {
    if v == "auto" { Some(Len::Auto) } else { plain_len(v, c) }
}

/// A number, also as a percentage or calculation.
pub fn number(v: &str, c: &LenCtx) -> Option<f32> {
    let v = v.trim();
    if v.contains('(') {
        return parse_calc(v, c).filter(Calc::is_num).map(|x| within(x.eval(0.0)));
    }
    match v.strip_suffix('%') {
        Some(p) => num(p).map(|p| p / 100.0),
        None => num(v),
    }
}

/// An angle in degrees.
pub fn turn(v: &str, c: &LenCtx) -> Option<f32> {
    if v.contains('(') {
        return number(v, c);
    }
    angle(v).filter(|a| *a == 0.0 || v.ends_with(|c: char| c.is_ascii_alphabetic()))
}

/// A name chosen by the author.
pub fn is_name(t: &str) -> bool {
    let t = t.strip_prefix('-').unwrap_or(t);
    let mut escaped = false;
    t.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '\\' | '-') || !c.is_ascii())
        && t.chars().all(|c| {
            let after = escaped;
            escaped = c == '\\' && !after;
            after || c.is_alphanumeric() || matches!(c, '_' | '-' | '\\') || !c.is_ascii()
        })
}

/// A length of SVG, which needs no unit.
fn svg_len(v: &str, c: &LenCtx) -> Option<f32> {
    num(v).or_else(|| parse_len(v, c)?.resolve(0.0)).or_else(|| if v.contains('(') { number(v, c) } else { None })
}

/// One or two values, for the start and the end.
fn pair<T: Clone>(v: Option<Vec<T>>) -> Option<(T, T)> {
    let v = v?;
    (v.len() < 3).then_some(())?;
    Some((v.first()?.clone(), v.last()?.clone()))
}

fn try_set(s: &mut Style, prop: P, v: &str, p: &Style, c: &LenCtx) -> Option<()> {
    let all = |f: fn(&str, &LenCtx) -> Option<Len>| -> Option<Vec<Len>> { words(v).into_iter().map(|t| f(t, c)).collect() };
    let one_of = |l: &[&str]| l.contains(&v).then_some(());
    // Room around what is scrolled to. Percentages only count inside of a box.
    let flat = |l: &Len| if let Len::Px(v) = l { Some(*v) } else { None };
    let room: fn(&str, &LenCtx) -> Option<Len> = |v, c| if v == "auto" { Some(Len::Auto) } else { amount(v, c) };
    // Sizes of boxes. `none` is for the largest ones only and `auto` for the others.
    let size = |unset: &str| match v {
        "auto" | "none" | "normal" => (v == unset).then_some(Len::Auto),
        _ => nonneg(v, parse_len(v, c)?),
    };
    let ov = |v: &str| {
        Some(match v {
            "visible" => Overflow::Visible,
            "hidden" => Overflow::Hidden,
            "clip" => Overflow::Clip,
            "scroll" => Overflow::Scroll,
            "auto" | "overlay" => Overflow::Auto,
            _ => return None,
        })
    };
    match prop {
        P::Display => {
            s.display = match v {
                "none" => Display::None,
                "contents" => Display::Contents,
                "block" | "-webkit-box" | "block flow" | "flow" => Display::Block,
                "list-item" => Display::ListItem,
                "inline" | "inline flow" | "ruby" | "ruby-text" => Display::Inline,
                "inline-block" | "-webkit-inline-box" | "inline flow-root" => Display::InlineBlock,
                "flex" | "-webkit-flex" | "block flex" => Display::Flex,
                "inline-flex" | "-webkit-inline-flex" | "inline flex" => Display::InlineFlex,
                "grid" | "block grid" => Display::Grid,
                "inline-grid" | "inline grid" => Display::InlineGrid,
                "table" | "block table" => Display::Table,
                "inline-table" | "inline table" => Display::InlineTable,
                "table-row-group" => Display::RowGroup,
                "table-header-group" => Display::HeaderGroup,
                "table-footer-group" => Display::FooterGroup,
                "table-row" => Display::Row,
                "table-cell" => Display::Cell,
                "table-caption" => Display::Caption,
                "table-column" | "table-column-group" => Display::Column,
                "flow-root" | "block flow-root" => Display::FlowRoot,
                _ => return None,
            }
        }
        P::Position => {
            s.position = match v {
                "static" => Position::Static,
                "relative" => Position::Relative,
                "absolute" => Position::Absolute,
                "fixed" => Position::Fixed,
                "sticky" | "-webkit-sticky" => Position::Sticky,
                _ => return None,
            }
        }
        P::Float => {
            s.float = match v {
                "left" | "inline-start" => Side::Left,
                "right" | "inline-end" => Side::Right,
                "none" => Side::None,
                _ => return None,
            }
        }
        P::Clear => {
            s.clear = match v {
                "left" | "inline-start" => Side::Left,
                "right" | "inline-end" => Side::Right,
                "both" => Side::Both,
                "none" => Side::None,
                _ => return None,
            }
        }
        P::Color => s.color = color_or_current(v)?.unwrap_or(p.color),
        P::Background => {
            // Most often it is only a colour.
            if let Some(col) = (!v.contains([' ', ',', '('])).then(|| color_or_current(v)).flatten() {
                (s.background, s.bg_clip_text) = (col.unwrap_or(s.color), false);
                s.bg_layers.clear();
                return Some(());
            }
            let mut layers = vec![];
            let (mut color, mut text) = (Color::TRANSPARENT, false);
            let parts = split_top(v, b',');
            for (i, l) in parts.iter().enumerate() {
                let (layer, col, t) = bg_shorthand(l, c, s.color)?;
                if let Some(col) = col {
                    // Only the last layer has a colour.
                    (i + 1 == parts.len()).then_some(())?;
                    color = col;
                }
                text |= t;
                layers.push(layer);
            }
            if layers.len() == 1 && layers[0] == BgLayer::blank() {
                layers.clear();
            }
            (s.background, s.bg_layers, s.bg_clip_text) = (color, layers, text);
        }
        P::BackgroundColor => s.background = color_or_current(v)?.unwrap_or(s.color),
        P::BackgroundImage => {
            let one = |l: &str| if l == "none" { Some(BgLayer::blank().image) } else { parse_image(l, c, s.color) };
            let images: Vec<BgImage> = split_top(v, b',').into_iter().map(one).collect::<Option<_>>()?;
            // What the other properties said about the layers stays, and repeats itself.
            let old = std::mem::take(&mut s.bg_layers);
            if old.is_empty() && v == "none" {
                return Some(());
            }
            s.bg_layers = images.into_iter().enumerate().map(|(i, image)| BgLayer { image, ..old.get(i % old.len().max(1)).cloned().unwrap_or_else(BgLayer::blank) }).collect();
        }
        P::BackgroundPosition => per_layer(s, v, |v| parse_position(v, c), |l, p| l.pos = p.clone())?,
        P::BackgroundPositionX => per_layer(s, v, |v| parse_axis(v, c, ["left", "right"]), |l, p| l.pos.0 = p.clone())?,
        P::BackgroundPositionY => per_layer(s, v, |v| parse_axis(v, c, ["top", "bottom"]), |l, p| l.pos.1 = p.clone())?,
        P::BackgroundSize => per_layer(s, v, |v| parse_bg_size(v, c), |l, z| l.size = z.clone())?,
        P::BackgroundRepeat => per_layer(s, v, parse_repeat, |l, r| l.repeat = *r)?,
        P::BackgroundClip => {
            let l = split_top(v, b',');
            l.iter().all(|b| is_area(b)).then_some(())?;
            s.bg_clip_text = l.iter().all(|b| *b == "text");
        }
        P::Font => {
            if matches!(v, "caption" | "menu" | "icon" | "status-bar" | "small-caption" | "message-box") {
                s.font = FontSpec { family: fonts::family_id("Segoe UI"), size: 12.0, weight: 400, italic: false, axes: 0 };
                (s.size_word, s.size_fixed, s.mono, s.line_height) = (None, true, false, LineHeight::Normal);
                return Some(());
            }
            // Everything after the size is the list of families.
            let toks = words(v);
            let mut f = FontSpec { family: s.font.family, size: 0.0, weight: 400, italic: false, axes: 0 };
            let mut lh = LineHeight::Normal;
            for (i, t) in toks.iter().enumerate() {
                let (sz, l) = split_top(t, b'/').split_first().map(|(a, b)| (*a, b.first().copied()))?;
                if matches!(*t, "italic" | "oblique") {
                    f.italic = true;
                } else if matches!(*t, "normal" | "small-caps") || f.italic && t.ends_with("deg") {
                } else if let Some(w) = font_weight(t, p) {
                    f.weight = w;
                } else if let Some(w) = font_width(t) {
                    f.axes = fonts::with_axes(0, |a| a.width = w);
                } else {
                    let (size, word, fixed) = font_size(sz, p, c)?;
                    f.size = size;
                    let mut rest = toks[i + 1..].join(" ");
                    let lc = LenCtx { font: f.size, ..*c };
                    if let Some(l) = l.filter(|l| !l.is_empty()) {
                        lh = line_height(l, &lc)?;
                    } else if let Some(r) = rest.strip_prefix('/').map(|r| r.trim_start().to_string()).or((l == Some("")).then(|| rest.clone())) {
                        let (a, b) = r.split_once(' ')?;
                        lh = line_height(a, &lc)?;
                        rest = b.to_string();
                    }
                    is_families(&rest).then_some(())?;
                    f.family = fonts::family_id(&rest);
                    (s.font, s.line_height) = (f, lh);
                    (s.size_word, s.size_fixed, s.mono) = (word, fixed, is_mono(&rest));
                    return Some(());
                }
            }
            return None;
        }
        P::FontSize => (s.font.size, s.size_word, s.size_fixed) = font_size(v, p, c)?,
        P::FontWeight => s.font.weight = font_weight(v, p)?,
        P::FontStyle => {
            let t = words(v);
            s.font.italic = match (*t.first()?, t.get(1)) {
                ("normal", None) => false,
                ("italic", None) | ("oblique", None) => true,
                ("oblique", Some(a)) if t.len() == 2 => turn(a, c)? != 0.0,
                _ => return None,
            }
        }
        P::FontFamily => {
            is_families(v).then_some(())?;
            s.font.family = fonts::family_id(v);
            s.mono = is_mono(v);
        }
        P::FontStretch => {
            let width = match font_width(v) {
                Some(w) => w,
                None if v.contains('(') => share(v, c)?.max(0.0) * 100.0,
                None => num(v.strip_suffix('%')?.trim()).filter(|w| *w >= 0.0)?,
            };
            s.font.axes = fonts::with_axes(s.font.axes, |a| a.width = width);
        }
        P::FontVariationSettings => {
            let one = |t: &str| -> Option<([u8; 4], f32)> {
                let l = words(t);
                Some((unquote(l.first()?)?.as_bytes().try_into().ok()?, l.get(1)?.parse().ok()?))
            };
            let set = if v == "normal" { vec![] } else { split_top(v, b',').into_iter().map(one).collect::<Option<Vec<_>>>()? };
            s.font.axes = fonts::with_axes(s.font.axes, |a| a.set = set.clone());
        }
        P::LineHeight => s.line_height = line_height(v, c)?,
        P::LetterSpacing => s.letter_spacing = if v == "normal" { 0.0 } else { plain_len(v, c)?.resolve(c.font)? },
        P::TextAlign => {
            s.text_align = match v {
                "left" => TextAlign::Left,
                "right" => TextAlign::Right,
                "end" => TextAlign::End,
                "center" => TextAlign::Center,
                "-webkit-left" => TextAlign::BlockLeft,
                "-webkit-right" => TextAlign::BlockRight,
                "-webkit-center" => TextAlign::BlockCenter,
                "-internal-center" => if p.text_align == TextAlign::Start { TextAlign::Center } else { p.text_align },
                "match-parent" | "-webkit-match-parent" => p.text_align,
                "justify" => TextAlign::Justify,
                "start" => TextAlign::Start,
                _ => return None,
            }
        }
        P::TextDecoration => {
            let (mut d, mut col, mut style, mut thick) = (0, None, 0, 0);
            for t in words(v) {
                match t {
                    "underline" => d |= 1,
                    "line-through" => d |= 2,
                    "overline" => d |= 4,
                    "none" | "blink" | "spelling-error" | "grammar-error" => {}
                    "solid" | "double" | "dotted" | "dashed" | "wavy" => style += 1,
                    "auto" | "from-font" => thick += 1,
                    _ => match color_or_current(t) {
                        Some(x) if col.is_none() => col = Some(x),
                        Some(_) => return None,
                        None => {
                            plain_len(t, c)?;
                            thick += 1;
                        }
                    },
                }
            }
            (style < 2 && thick < 2).then_some(())?;
            s.deco = d;
            if let Some(x) = col {
                s.deco_color = x;
            }
        }
        P::TextTransform => {
            let mut to = TextTransform::None;
            for t in words(v) {
                match t {
                    "uppercase" => to = TextTransform::Upper,
                    "lowercase" => to = TextTransform::Lower,
                    "capitalize" => to = TextTransform::Capitalize,
                    "none" | "full-width" | "full-size-kana" | "math-auto" => {}
                    _ => return None,
                }
            }
            s.text_transform = to;
        }
        P::TextIndent => {
            let l: Vec<&str> = words(v).into_iter().filter(|t| !matches!(*t, "hanging" | "each-line")).collect();
            (l.len() == 1).then_some(())?;
            s.text_indent = plain_len(l[0], c)?;
        }
        P::TextOverflow => {
            let t = words(v);
            (t.len() < 3 && t.iter().all(|t| matches!(*t, "clip" | "ellipsis") || unquote(t).is_some())).then_some(())?;
            s.ellipsis = t.contains(&"ellipsis");
        }
        P::WhiteSpace => {
            s.white_space = match v {
                "normal" | "collapse" | "wrap" => WhiteSpace::Normal,
                "nowrap" | "collapse nowrap" => WhiteSpace::Nowrap,
                "pre" | "preserve nowrap" => WhiteSpace::Pre,
                "pre-wrap" | "break-spaces" | "preserve" => WhiteSpace::PreWrap,
                "pre-line" | "preserve-breaks" => WhiteSpace::PreLine,
                _ => return None,
            }
        }
        P::TextWrap => match v {
            "nowrap" => s.white_space = WhiteSpace::Nowrap,
            "wrap" | "balance" | "pretty" | "stable" | "auto" => {
                if s.white_space == WhiteSpace::Nowrap {
                    s.white_space = WhiteSpace::Normal;
                }
            }
            _ => return None,
        },
        P::WordBreak => {
            one_of(&["normal", "break-all", "keep-all", "break-word", "auto-phrase", "manual"])?;
            s.break_all = v == "break-all";
            s.keep_all = v == "keep-all";
            if v == "break-word" {
                s.break_word = true;
            }
        }
        P::OverflowWrap => {
            one_of(&["normal", "break-word", "anywhere"])?;
            s.break_word = v != "normal";
        }
        P::VerticalAlign => {
            s.vertical_align = match v {
                "baseline" => VAlign::Baseline,
                "sub" => VAlign::Sub,
                "super" => VAlign::Super,
                "top" => VAlign::Top,
                "middle" | "-webkit-baseline-middle" => VAlign::Middle,
                "bottom" => VAlign::Bottom,
                "text-top" => VAlign::TextTop,
                "text-bottom" => VAlign::TextBottom,
                _ => VAlign::Len(plain_len(v, c)?),
            }
        }
        P::ListStyleType => s.list_type = list_type(v)?,
        P::ListStylePosition => {
            s.list_inside = match v {
                "inside" => true,
                "outside" => false,
                _ => return None,
            }
        }
        P::ListStyle => {
            let (mut kind, mut none, mut place, mut image, mut inside) = (None, 0, 0, 0, false);
            for t in words(v) {
                if t == "none" {
                    none += 1;
                } else if matches!(t, "inside" | "outside") {
                    place += 1;
                    inside = t == "inside";
                } else if parse_image(t, c, s.color).is_some() {
                    image += 1;
                } else if kind.replace(list_type(t)?).is_some() {
                    return None;
                }
            }
            (place < 2 && image < 2 && none + image + kind.is_some() as i32 <= 2).then_some(())?;
            s.list_inside = inside;
            s.list_type = kind.unwrap_or(if none > 0 { ListType::None } else { ListType::Disc });
        }
        P::Margin => s.margin = four(all(auto_len)?)?,
        P::MarginTop => s.margin[0] = auto_len(v, c)?,
        P::MarginRight => s.margin[1] = auto_len(v, c)?,
        P::MarginBottom => s.margin[2] = auto_len(v, c)?,
        P::MarginLeft => s.margin[3] = auto_len(v, c)?,
        P::MarginInline => (s.margin[3], s.margin[1]) = pair(all(auto_len))?,
        P::MarginBlock => (s.margin[0], s.margin[2]) = pair(all(auto_len))?,
        P::Padding => s.padding = four(all(amount)?)?,
        P::PaddingTop => s.padding[0] = amount(v, c)?,
        P::PaddingRight => s.padding[1] = amount(v, c)?,
        P::PaddingBottom => s.padding[2] = amount(v, c)?,
        P::PaddingLeft => s.padding[3] = amount(v, c)?,
        P::ScrollMargin => s.scroll_margin = four(all(plain_len)?.iter().map(flat).collect::<Option<_>>()?)?,
        P::ScrollMarginTop | P::ScrollMarginRight | P::ScrollMarginBottom | P::ScrollMarginLeft => s.scroll_margin[side(prop)] = flat(&plain_len(v, c)?)?,
        P::ScrollMarginInline => (s.scroll_margin[3], s.scroll_margin[1]) = pair(all(plain_len).and_then(|l| l.iter().map(flat).collect()))?,
        P::ScrollMarginBlock => (s.scroll_margin[0], s.scroll_margin[2]) = pair(all(plain_len).and_then(|l| l.iter().map(flat).collect()))?,
        P::ScrollPadding => s.scroll_padding = four(all(room)?)?,
        P::ScrollPaddingTop | P::ScrollPaddingRight | P::ScrollPaddingBottom | P::ScrollPaddingLeft => s.scroll_padding[side(prop)] = room(v, c)?,
        P::ScrollPaddingInline => (s.scroll_padding[3], s.scroll_padding[1]) = pair(all(room))?,
        P::ScrollPaddingBlock => (s.scroll_padding[0], s.scroll_padding[2]) = pair(all(room))?,
        P::PaddingInline => (s.padding[3], s.padding[1]) = pair(all(amount))?,
        P::PaddingBlock => (s.padding[0], s.padding[2]) = pair(all(amount))?,
        P::Border | P::BorderTop | P::BorderRight | P::BorderBottom | P::BorderLeft | P::BorderInline | P::BorderBlock => {
            let (w, st, col) = parse_line(v, c)?;
            for i in 0..4 {
                let own = match prop {
                    P::Border => true,
                    P::BorderInline => i % 2 == 1,
                    P::BorderBlock => i % 2 == 0,
                    _ => side(prop) == i,
                };
                if own {
                    (s.border_width[i], s.border_style[i], s.border_color[i]) = (w, st, col);
                }
            }
        }
        P::BorderWidth => s.border_width = four(words(v).into_iter().map(|t| border_width(t, c)).collect::<Option<_>>()?)?,
        P::BorderTopWidth | P::BorderRightWidth | P::BorderBottomWidth | P::BorderLeftWidth => s.border_width[side(prop)] = border_width(v, c)?,
        P::BorderStyle => s.border_style = four(words(v).into_iter().map(border_style).collect::<Option<_>>()?)?,
        P::BorderTopStyle | P::BorderRightStyle | P::BorderBottomStyle | P::BorderLeftStyle => s.border_style[side(prop)] = border_style(v)?,
        P::BorderColor => s.border_color = four(words(v).into_iter().map(color_or_current).collect::<Option<_>>()?)?,
        P::BorderTopColor | P::BorderRightColor | P::BorderBottomColor | P::BorderLeftColor => s.border_color[side(prop)] = color_or_current(v)?,
        P::BorderRadius => {
            let radii = |v: &str| four(words(v).into_iter().map(|t| amount(t, c)).collect::<Option<_>>()?);
            let l = split_top(v, b'/').into_iter().map(radii).collect::<Option<Vec<_>>>()?;
            (l.len() < 3).then_some(())?;
            s.radius = l[0].clone();
        }
        P::BorderTopLeftRadius | P::BorderTopRightRadius | P::BorderBottomRightRadius | P::BorderBottomLeftRadius => {
            let i = [P::BorderTopLeftRadius, P::BorderTopRightRadius, P::BorderBottomRightRadius, P::BorderBottomLeftRadius].iter().position(|x| *x == prop)?;
            s.radius[i] = pair(all(amount))?.0;
        }
        P::BorderCollapse => {
            one_of(&["collapse", "separate"])?;
            s.border_collapse = v == "collapse";
        }
        P::BorderSpacing => {
            let (a, b) = pair(all(amount))?;
            s.border_spacing = (a.resolve(0.0)?, b.resolve(0.0)?);
        }
        P::Outline => {
            // `auto` is the ring of the browser, which has a width of its own.
            let ring = words(v).contains(&"auto");
            let plain;
            let v = if ring { plain = words(v).into_iter().map(|t| if t == "auto" { "solid" } else { t }).collect::<Vec<_>>().join(" "); &plain } else { v };
            let (w, st, col) = parse_line(v, c)?;
            s.outline = if st == BorderStyle::None || w == 0.0 { None } else { Some((if ring { w.min(2.0) } else { w }, col.unwrap_or(s.color))) };
        }
        P::BoxSizing => {
            one_of(&["border-box", "content-box"])?;
            s.border_box = v == "border-box";
        }
        P::BoxShadow => s.shadows = parse_shadows(v, c)?,
        P::Width => s.width = size("auto")?,
        P::Height => s.height = size("auto")?,
        P::MinWidth => s.min_width = size("auto")?,
        P::MinHeight => s.min_height = size("auto")?,
        P::MaxWidth => s.max_width = size("none")?,
        P::MaxHeight => s.max_height = size("none")?,
        P::AspectRatio => {
            let ratio = words(v).into_iter().filter(|t| *t != "auto").collect::<Vec<_>>().join(" ");
            s.aspect = match ratio.as_str() {
                "" => None,
                t => {
                    let (a, b) = match split_top(t, b'/')[..] { [a] => (a, "1"), [a, b] => (a, b), _ => return None };
                    let (a, b) = (number(a, c)?, number(b, c)?);
                    (a >= 0.0 && b >= 0.0).then_some(())?;
                    Some(a / b).filter(|r| r.is_finite() && *r > 0.0)
                }
            }
        }
        P::ObjectFit => {
            s.object_fit = match v {
                "fill" => ObjectFit::Fill,
                "contain" => ObjectFit::Contain,
                "cover" => ObjectFit::Cover,
                "none" => ObjectFit::None,
                "scale-down" => ObjectFit::ScaleDown,
                _ => return None,
            }
        }
        P::Inset => s.inset = four(all(auto_len)?)?,
        P::InsetInline => (s.inset[3], s.inset[1]) = pair(all(auto_len))?,
        P::InsetBlock => (s.inset[0], s.inset[2]) = pair(all(auto_len))?,
        P::Top => s.inset[0] = auto_len(v, c)?,
        P::Right => s.inset[1] = auto_len(v, c)?,
        P::Bottom => s.inset[2] = auto_len(v, c)?,
        P::Left => s.inset[3] = auto_len(v, c)?,
        P::Isolation | P::WillChange | P::Filter | P::BackdropFilter | P::MixBlendMode | P::Perspective => {
            let bit = 1 << (prop as u16 - P::Isolation as u16);
            let on = match prop {
                P::Filter => {
                    s.filter = crate::filter::parse(v, c)?;
                    !s.filter.is_empty()
                }
                P::BackdropFilter => {
                    s.backdrop = crate::filter::parse(v, c)?;
                    !s.backdrop.is_empty()
                }
                P::MixBlendMode => {
                    s.blend = BLENDS.iter().find(|b| b.0 == v)?.1;
                    v != "normal"
                }
                P::WillChange => {
                    let l = split_top(v, b',');
                    l.iter().all(|w| is_name(w)).then_some(())?;
                    l.iter().any(|w| matches!(*w, "transform" | "opacity" | "filter" | "backdrop-filter" | "z-index" | "position" | "perspective" | "isolation"))
                }
                P::Perspective => {
                    if v != "none" {
                        amount(v, c)?;
                    }
                    v != "none"
                }
                _ => {
                    one_of(&["auto", "isolate"])?;
                    v == "isolate"
                }
            };
            s.isolate = if on { s.isolate | bit } else { s.isolate & !bit };
        }
        P::ZIndex => s.z_index = if v == "auto" { None } else { Some(integer(v, c)?) },
        P::Overflow => {
            let l: Vec<Overflow> = words(v).into_iter().map(ov).collect::<Option<_>>()?;
            (s.overflow_x, s.overflow_y) = pair(Some(l))?;
        }
        P::OverflowX => s.overflow_x = ov(v)?,
        P::ScrollbarWidth => {
            one_of(&["auto", "thin", "none"])?;
            s.bar = v != "none";
        }
        P::OverflowY => s.overflow_y = ov(v)?,
        P::Opacity => s.opacity = number(v, c).or_else(|| share(v, c))?.clamp(0.0, 1.0),
        P::Visibility => {
            one_of(&["visible", "hidden", "collapse"])?;
            s.visible = v == "visible";
        }
        P::Clip => {
            let n: String = v.chars().filter(|c| !c.is_whitespace()).collect();
            (n == "auto" || n.starts_with("rect(") && n.ends_with(')')).then_some(())?;
            s.clipped_out = matches!(n.as_str(), "rect(0,0,0,0)" | "rect(0000)" | "rect(1px,1px,1px,1px)" | "rect(0px,0px,0px,0px)" | "rect(1px1px1px1px)");
        }
        P::ClipPath => {
            let shape = |t: &str| t.split_once('(').is_some_and(|(n, r)| r.ends_with(')') && matches!(n, "url" | "inset" | "circle" | "ellipse" | "polygon" | "path" | "rect" | "xywh" | "shape"));
            words(v).iter().all(|t| shape(t) || is_area(t) || matches!(*t, "none" | "margin-box" | "fill-box" | "stroke-box" | "view-box")).then_some(())?;
            s.clipped_out = matches!(v, "inset(50%)" | "inset(100%)" | "circle(0)" | "circle(0px)");
        }
        P::ContentVisibility => {
            one_of(&["visible", "auto", "hidden"])?;
            if v == "hidden" {
                s.clipped_out = true;
            }
        }
        P::Transform => s.transform = parse_transform(v, c)?,
        P::Translate => {
            let l = if v == "none" { vec![] } else { all(plain_len)? };
            (l.len() < 4).then_some(())?;
            s.place.retain(|o| spot(o) != prop);
            s.set_place(l.first().map(|x| TfOp::Translate(x.clone(), l.get(1).cloned().unwrap_or(Len::ZERO))));
        }
        P::Scale => {
            let n: Vec<f32> = if v == "none" { vec![] } else { words(v).into_iter().map(|t| number(t, c)).collect::<Option<_>>()? };
            (n.len() < 4).then_some(())?;
            s.place.retain(|o| spot(o) != prop);
            s.set_place(n.first().map(|x| TfOp::Scale(*x, *n.get(1).unwrap_or(x))));
        }
        P::Rotate => {
            let t = words(v);
            let numbers = t.iter().filter(|t| number(t, c).is_some()).count();
            let a = match t.iter().find_map(|x| turn(x, c).filter(|_| t.len() == 1 || number(x, c).is_none())) {
                _ if v == "none" => None,
                // Turns around other axes than the one towards the viewer are not shown.
                Some(a) => match t.iter().position(|t| matches!(*t, "x" | "y" | "z")) {
                    Some(i) => (t.len() == 2).then_some(Some(if t[i] == "z" { a } else { 0.0 }))?,
                    None if t.len() == 1 => Some(a),
                    None => (numbers == 3 && t.len() == 4).then_some(Some(if t[..2] == ["0", "0"] { a } else { 0.0 }))?,
                },
                None => return None,
            };
            s.place.retain(|o| spot(o) != prop);
            s.set_place(a.map(TfOp::Rotate));
        }
        P::TransformOrigin => {
            let t = words(v);
            (t.len() < 4 && t.get(2).is_none_or(|z| plain_len(z, c).is_some())).then_some(())?;
            s.transform_origin = parse_position(&t[..t.len().min(2)].join(" "), c)?;
        }
        P::Flex => {
            let (g, sh, b) = match v {
                "none" => (0.0, 0.0, Some(Len::Auto)),
                "auto" => (1.0, 1.0, Some(Len::Auto)),
                _ => {
                    let (mut nums, mut basis) = (Vec::new(), None);
                    for t in words(v) {
                        match number(t, c).filter(|_| nums.len() < 2 && !t.ends_with('%')) {
                            Some(n) => nums.push(n),
                            None if basis.is_none() => basis = Some(flex_basis(t, c)?),
                            None => return None,
                        }
                    }
                    nums.iter().all(|n| *n >= 0.0).then_some(())?;
                    (*nums.first().unwrap_or(&1.0), *nums.get(1).unwrap_or(&1.0), basis.or(Some(Len::Pct(0.0))))
                }
            };
            (s.flex_grow, s.flex_shrink, s.flex_basis) = (g, sh, b);
        }
        P::FlexGrow => s.flex_grow = at_least(v, number(v, c).filter(|_| !v.ends_with('%'))?, 0.0)?,
        P::FlexShrink => s.flex_shrink = at_least(v, number(v, c).filter(|_| !v.ends_with('%'))?, 0.0)?,
        P::FlexBasis => s.flex_basis = Some(flex_basis(v, c)?),
        P::FlexDirection | P::FlexWrap | P::FlexFlow => {
            let (mut way, mut wrap) = (None, None);
            for t in words(v) {
                let before = match t {
                    "row" => way.replace((false, false)).is_some(),
                    "row-reverse" => way.replace((false, true)).is_some(),
                    "column" => way.replace((true, false)).is_some(),
                    "column-reverse" => way.replace((true, true)).is_some(),
                    "nowrap" => wrap.replace(FlexWrap::No).is_some(),
                    "wrap" => wrap.replace(FlexWrap::Wrap).is_some(),
                    "wrap-reverse" => wrap.replace(FlexWrap::Reverse).is_some(),
                    _ => true,
                };
                (!before).then_some(())?;
            }
            match prop {
                P::FlexDirection => (s.flex_column, s.flex_reverse) = way.filter(|_| wrap.is_none())?,
                P::FlexWrap => s.flex_wrap = wrap.filter(|_| way.is_none())?,
                _ => ((s.flex_column, s.flex_reverse), s.flex_wrap) = (way.unwrap_or((false, false)), wrap.unwrap_or(FlexWrap::No)),
            }
        }
        P::Order => s.order = integer(v, c)?,
        P::JustifyContent => s.justify_content = parse_align(v, prop)?,
        P::AlignItems => s.align_items = parse_align(v, prop)?,
        P::AlignSelf => s.align_self = parse_align(v, prop)?,
        P::AlignContent => s.align_content = parse_align(v, prop)?,
        P::JustifyItems => s.justify_items = parse_align(v, prop)?,
        P::JustifySelf => s.justify_self = parse_align(v, prop)?,
        P::PlaceItems | P::PlaceContent | P::PlaceSelf => {
            let (mut l, mut word) = (vec![], String::new());
            for t in words(v) {
                word += t;
                if matches!(t, "safe" | "unsafe" | "first" | "last") {
                    word.push(' ');
                } else {
                    l.push(std::mem::take(&mut word));
                }
            }
            let (across, along) = match prop {
                P::PlaceItems => (P::AlignItems, P::JustifyItems),
                P::PlaceContent => (P::AlignContent, P::JustifyContent),
                _ => (P::AlignSelf, P::JustifySelf),
            };
            (word.is_empty() && l.len() < 3).then_some(())?;
            let a = parse_align(l.first()?, across)?;
            // A baseline alone is the start in the other direction.
            let b = match l.get(1) {
                Some(b) => parse_align(b, along)?,
                None => parse_align(&l[0], along).unwrap_or(Align::Start),
            };
            match prop {
                P::PlaceItems => (s.align_items, s.justify_items) = (a, b),
                P::PlaceContent => (s.align_content, s.justify_content) = (a, b),
                _ => (s.align_self, s.justify_self) = (a, b),
            }
        }
        P::Gap => (s.row_gap, s.col_gap) = pair(all(gap_len))?,
        P::RowGap => s.row_gap = gap_len(v, c)?,
        P::ColumnGap => s.col_gap = gap_len(v, c)?,
        P::GridTemplateColumns => s.grid_cols = Rc::new(parse_template(v, c)?),
        P::GridTemplateRows => s.grid_rows = Rc::new(parse_template(v, c)?),
        P::GridTemplateAreas => s.grid_areas = Rc::new(if v == "none" { vec![] } else { parse_areas(&words(v))? }),
        P::GridTemplate | P::Grid => {
            let parts = split_top(v, b'/');
            (parts.len() == 2 && words(v).iter().filter(|t| **t == "auto-flow").count() < 2 || parts.len() == 1 && (v == "none" || v.contains(['"', '\'']))).then_some(())?;
            let (mut rows, mut cols, mut areas) = (Template::default(), Template::default(), vec![]);
            let (mut auto_rows, mut auto_cols, mut flow, mut dense) = (vec![], vec![], false, false);
            // `auto-flow` stands where the tracks are that come by themselves.
            let mut own = |t: &str| -> Option<Option<Vec<Track>>> {
                let l = words(t);
                if !l.contains(&"auto-flow") || prop != P::Grid {
                    return Some(None);
                }
                dense = l.contains(&"dense");
                l.into_iter().filter(|t| !matches!(*t, "auto-flow" | "dense")).map(|t| parse_track(t, c)).collect::<Option<Vec<_>>>().map(Some)
            };
            if parts[0].contains(['"', '\'']) {
                let mut names = vec![];
                let mut after = false;
                for t in words(parts[0]) {
                    if t.starts_with(['"', '\'']) {
                        names.push(t);
                        rows.tracks.push(auto_track());
                        after = true;
                    } else if t.starts_with('[') {
                        add_names(t, &mut rows)?;
                    } else {
                        after.then_some(())?;
                        *rows.tracks.last_mut()? = parse_track(t, c)?;
                        after = false;
                    }
                }
                areas = parse_areas(&names)?;
            } else if let Some(l) = own(parts[0])? {
                auto_rows = l;
            } else {
                rows = parse_template(parts[0], c)?;
            }
            if let Some(t) = parts.get(1) {
                match own(t)? {
                    Some(l) => (auto_cols, flow) = (l, true),
                    None => cols = parse_template(t, c)?,
                }
            }
            (s.grid_rows, s.grid_cols, s.grid_areas) = (Rc::new(rows), Rc::new(cols), Rc::new(areas));
            if prop == P::Grid {
                (s.auto_rows, s.auto_cols, s.auto_flow_col, s.auto_flow_dense) = (Rc::new(auto_rows), Rc::new(auto_cols), flow, dense);
            }
        }
        P::GridAutoRows => s.auto_rows = Rc::new(words(v).into_iter().map(|t| parse_track(t, c)).collect::<Option<_>>()?),
        P::GridAutoColumns => s.auto_cols = Rc::new(words(v).into_iter().map(|t| parse_track(t, c)).collect::<Option<_>>()?),
        P::GridAutoFlow => {
            let t = words(v);
            (t.len() < 3 && t.iter().all(|t| matches!(*t, "row" | "column" | "dense"))).then_some(())?;
            (s.auto_flow_col, s.auto_flow_dense) = (t.contains(&"column"), t.contains(&"dense"));
        }
        P::GridColumn => s.grid_col = grid_lines(v)?,
        P::GridRow => s.grid_row = grid_lines(v)?,
        P::GridColumnStart => s.grid_col.0 = grid_line(v)?,
        P::GridColumnEnd => s.grid_col.1 = grid_line(v)?,
        P::GridRowStart => s.grid_row.0 = grid_line(v)?,
        P::GridRowEnd => s.grid_row.1 = grid_line(v)?,
        P::GridArea => {
            let l: Vec<GridLine> = split_top(v, b'/').into_iter().map(grid_line).collect::<Option<_>>()?;
            (l.len() < 5).then_some(())?;
            let dflt = |l: &GridLine| if let GridLine::Named(_) = l { l.clone() } else { GridLine::Auto };
            let a = l[0].clone();
            let b = l.get(1).cloned().unwrap_or_else(|| dflt(&a));
            let e = l.get(2).cloned().unwrap_or_else(|| dflt(&a));
            let f = l.get(3).cloned().unwrap_or_else(|| dflt(&b));
            s.grid_row = (a, e);
            s.grid_col = (b, f);
        }
        P::Content => {
            if matches!(v, "none" | "normal") {
                s.content = None;
                return Some(());
            }
            let (mut out, mut picture) = (String::new(), None);
            for t in words(split_top(v, b'/').first()?) {
                let name = t.split('(').next().unwrap_or("");
                if t.starts_with(['"', '\'']) {
                    (t.len() > 1 && t.ends_with(&t[..1])).then_some(())?;
                    out.push_str(&unquote(t)?);
                } else if let Some(a) = t.strip_prefix("attr(") {
                    let n = a.trim_end_matches(')').split(',').next()?.trim();
                    out.push('\u{1}');
                    out.push_str(n);
                    out.push('\u{1}');
                } else if t == "open-quote" {
                    out.push('“');
                } else if t == "close-quote" {
                    out.push('”');
                } else if let Some(u) = parse_url(t) {
                    picture = Some(u);
                } else {
                    // Counters are not shown.
                    (matches!(t, "no-open-quote" | "no-close-quote") || matches!(name, "counter" | "counters" | "url") || parse_image(t, c, s.color).is_some()).then_some(())?;
                }
            }
            if let Some(u) = picture {
                s.bg_layers = vec![BgLayer { image: BgImage::Url(u.as_str().into()), pos: (Len::ZERO, Len::ZERO), size: BgSize::Contain, repeat: (false, false) }];
            }
            s.content = Some(out);
        }
        P::LineClamp => s.line_clamp = if v == "none" { None } else { Some(count(v, c)? as _) },
        P::PointerEvents => {
            one_of(&["auto", "none", "all", "visible", "visiblepainted", "visiblefill", "visiblestroke", "visiblePainted", "visibleFill", "visibleStroke", "painted", "fill", "stroke", "bounding-box"])?;
            s.pointer_events = v != "none";
        }
        P::ColorScheme => s.scheme = color_scheme(v)?,
        P::PrintColorAdjust => {
            one_of(&["economy", "exact"])?;
            s.exact = v == "exact";
        }
        P::Cursor => {
            let l = split_top(v, b',');
            let (last, pictures) = l.split_last()?;
            pictures.iter().all(|t| t.starts_with("url(") || t.contains("image-set(")).then_some(())?;
            s.cursor = match last.strip_prefix("-webkit-").filter(|t| matches!(*t, "grab" | "grabbing" | "zoom-in" | "zoom-out")).unwrap_or(last) {
                "pointer" => Cursor::Pointer,
                "text" | "vertical-text" => Cursor::Text,
                "default" => Cursor::Default,
                "not-allowed" | "no-drop" => Cursor::NotAllowed,
                "move" | "all-scroll" => Cursor::Move,
                "grab" | "grabbing" => Cursor::Grab,
                "auto" | "none" | "context-menu" | "help" | "progress" | "wait" | "cell" | "crosshair" | "alias" | "copy" | "zoom-in" | "zoom-out" | "col-resize" | "row-resize" => Cursor::Auto,
                t => {
                    let way = t.strip_suffix("-resize")?;
                    matches!(way, "e" | "n" | "ne" | "nw" | "s" | "se" | "sw" | "w" | "ew" | "ns" | "nesw" | "nwse").then_some(Cursor::Auto)?
                }
            }
        }
        P::TableLayout => {
            one_of(&["auto", "fixed"])?;
            s.table_fixed = v == "fixed";
        }
        P::Fill => s.fill = Some(parse_svg_paint(v)?),
        P::Stroke => s.stroke = Some(parse_svg_paint(v)?),
        P::StrokeDashoffset => s.stroke_dashoffset = Some(svg_len(v, c)?),
        P::FillOpacity | P::StrokeOpacity | P::FillRule | P::ClipRule | P::StrokeLinecap | P::StrokeLinejoin | P::StrokeMiterlimit | P::StrokeDasharray | P::TextAnchor | P::DominantBaseline | P::StopColor | P::StopOpacity | P::TransformBox | P::VectorEffect => {
            let mut m = s.svg.as_deref().cloned().unwrap_or_default();
            m.set(prop, v)?;
            s.svg = Some(Rc::new(m));
        }
        P::StrokeWidth => s.stroke_width = Some(svg_len(v, c).filter(|w| *w >= 0.0)?),
        P::Mask | P::MaskImage | P::MaskSize | P::MaskPosition | P::MaskRepeat => {
            // The same layers as a background has.
            let own = (s.background, s.bg_clip_text);
            std::mem::swap(&mut s.bg_layers, &mut s.mask);
            let plain;
            let (prop, v) = match prop {
                P::Mask => {
                    let word = |t: &&str| !matches!(*t, "alpha" | "luminance" | "match-source" | "add" | "subtract" | "intersect" | "exclude" | "no-clip" | "fill-box" | "stroke-box" | "view-box");
                    plain = split_top(v, b',').into_iter().map(|l| words(l).into_iter().filter(word).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join(", ");
                    (P::Background, plain.as_str())
                }
                P::MaskImage => (P::BackgroundImage, v),
                P::MaskSize => (P::BackgroundSize, v),
                P::MaskPosition => (P::BackgroundPosition, v),
                _ => (P::BackgroundRepeat, v),
            };
            let r = try_set(s, prop, v, p, c);
            std::mem::swap(&mut s.bg_layers, &mut s.mask);
            (s.background, s.bg_clip_text) = own;
            r?;
        }
        P::Transition | P::TransitionProperty | P::TransitionDuration | P::TransitionDelay | P::TransitionTimingFunction | P::Animation | P::AnimationName | P::AnimationDuration
        | P::AnimationDelay | P::AnimationTimingFunction | P::AnimationIterationCount | P::AnimationDirection | P::AnimationFillMode | P::AnimationPlayState => {
            if s.motion.is_some() {
                Rc::make_mut(s.motion.as_mut()?).set(prop, v)?;
            } else if !matches!(v, "none" | "all 0s") {
                let mut m = Motion::default();
                m.set(prop, v)?;
                s.motion = Some(Rc::new(m));
            }
        }
        P::ColumnFill => {
            one_of(&["auto", "balance", "balance-all"])?;
            s.col_fill = v == "auto";
        }
        P::ColumnSpan => {
            one_of(&["none", "all"])?;
            s.col_span = v == "all";
        }
        P::ColumnRule => s.col_rule = parse_line(v, c)?,
        P::ColumnRuleWidth => s.col_rule.0 = border_width(v, c)?,
        P::ColumnRuleStyle => s.col_rule.1 = border_style(v)?,
        P::ColumnRuleColor => s.col_rule.2 = color_or_current(v)?,
        P::BreakBefore | P::BreakAfter | P::BreakInside => {
            let inside = prop == P::BreakInside;
            s.breaks[if inside { 2 } else { (prop == P::BreakAfter) as usize }] = match v {
                "auto" => Break::Auto,
                "avoid" => Break::Avoid,
                "avoid-column" => Break::AvoidColumn,
                "avoid-page" => Break::AvoidPage,
                "column" if !inside => Break::Column,
                "page" | "left" | "right" | "recto" | "verso" if !inside => Break::Page,
                _ => return None,
            };
        }
        P::Orphans => s.orphans = count(v, c)?.min(255) as u8,
        P::Widows => s.widows = count(v, c)?.min(255) as u8,
        P::ColumnCount => s.columns = if v == "auto" { None } else { Some(count(v, c)? as _) },
        P::ColumnWidth => s.col_width = if v == "auto" { None } else { Some(amount(v, c)?.resolve_opt(None)?) },
        P::Columns => {
            let (mut n, mut w, mut unset) = (None, None, 0);
            for t in words(v) {
                if t == "auto" {
                    unset += 1;
                } else if let Some(x) = count(t, c).filter(|_| n.is_none()) {
                    n = Some(x as usize);
                } else if w.replace(amount(t, c)?.resolve_opt(None)?).is_some() {
                    return None;
                }
            }
            (unset + n.is_some() as i32 + w.is_some() as i32 <= 2).then_some(())?;
            (s.columns, s.col_width) = (n, w);
        }
        P::Appearance => {
            one_of(&[
                "none", "auto", "base-select", "button", "checkbox", "radio", "listbox", "menulist", "menulist-button", "meter", "progress-bar", "push-button", "searchfield", "slider-horizontal", "square-button", "textarea", "textfield",
                "searchfield-cancel-button", "media-slider", "slider-vertical",
            ])?;
            s.appearance_none = v == "none";
        }
        P::Direction => one_of(&["ltr", "rtl"])?,
        P::All => return None,
        P::Custom | P::CounterReset => {}
    }
    Some(())
}

fn side(p: P) -> usize {
    match p {
        P::ScrollMarginTop | P::ScrollPaddingTop | P::MarginTop | P::PaddingTop | P::BorderTop | P::BorderTopWidth | P::BorderTopColor | P::BorderTopStyle | P::Top => 0,
        P::ScrollMarginRight | P::ScrollPaddingRight | P::MarginRight | P::PaddingRight | P::BorderRight | P::BorderRightWidth | P::BorderRightColor | P::BorderRightStyle | P::Right => 1,
        P::ScrollMarginBottom | P::ScrollPaddingBottom | P::MarginBottom | P::PaddingBottom | P::BorderBottom | P::BorderBottomWidth | P::BorderBottomColor | P::BorderBottomStyle | P::Bottom => 2,
        _ => 3,
    }
}

/// A number that must not be less than `min`. Calculated ones become `min`: whether a value is
/// right cannot depend on the size of a font.
fn at_least<T: PartialOrd>(v: &str, n: T, min: T) -> Option<T> {
    if n >= min { Some(n) } else { v.contains('(').then_some(min) }
}
/// How many there are of something, at least one.
fn count(v: &str, c: &LenCtx) -> Option<i32> {
    at_least(v, integer(v, c)?, 1)
}
/// A calculation with percentages only, as a fraction.
fn share(v: &str, c: &LenCtx) -> Option<f32> {
    fn pure(c: &Calc) -> bool {
        match c {
            Calc::Pct(_) => true,
            Calc::Add(a, b) => pure(a) && pure(b),
            Calc::Mul(a, _) => pure(a),
            Calc::Min(v) | Calc::Max(v) => v.iter().all(pure),
            _ => false,
        }
    }
    v.contains('(').then(|| parse_calc(v, c))?.filter(pure).map(|x| within(x.eval(1.0)))
}

fn integer(v: &str, c: &LenCtx) -> Option<i32> {
    let whole = v.strip_prefix(['+', '-']).unwrap_or(v);
    if !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) {
        return v.parse::<f64>().ok().map(|n| n as i32);
    }
    v.contains('(').then(|| number(v, c)).flatten().map(|n| n.round() as i32)
}

/// Gaps: `normal` depends on the kind of box and is `Auto` here.
fn gap_len(v: &str, c: &LenCtx) -> Option<Len> {
    if v == "normal" { Some(Len::Auto) } else { amount(v, c) }
}

fn flex_basis(v: &str, c: &LenCtx) -> Option<Len> {
    match v {
        "content" => Some(Len::MaxContent),
        "none" | "normal" => None,
        _ => nonneg(v, parse_len(v, c)?),
    }
}

fn font_width(v: &str) -> Option<f32> {
    Some(match v {
        "normal" => 100.0,
        "ultra-condensed" => 50.0,
        "extra-condensed" => 62.5,
        "condensed" => 75.0,
        "semi-condensed" => 87.5,
        "semi-expanded" => 112.5,
        "expanded" => 125.0,
        "extra-expanded" => 150.0,
        "ultra-expanded" => 200.0,
        _ => return None,
    })
}

/// A list of font names: strings, or words without quotes.
fn is_families(v: &str) -> bool {
    split_top(v, b',').into_iter().all(|f| if f.starts_with(['"', '\'']) { words(f).len() == 1 } else { !f.is_empty() && words(f).into_iter().all(is_name) })
}

fn list_type(v: &str) -> Option<ListType> {
    Some(match v {
        "none" => ListType::None,
        "disc" => ListType::Disc,
        "circle" => ListType::Circle,
        "square" => ListType::Square,
        "decimal" | "decimal-leading-zero" => ListType::Decimal,
        "lower-alpha" | "lower-latin" => ListType::LowerAlpha,
        "upper-alpha" | "upper-latin" => ListType::UpperAlpha,
        "lower-roman" => ListType::LowerRoman,
        "upper-roman" => ListType::UpperRoman,
        "disclosure-closed" => ListType::Closed,
        "disclosure-open" => ListType::Open,
        // Strings and symbols of the author, which are not shown.
        _ if v.starts_with(['"', '\'']) || v.starts_with("symbols(") => ListType::None,
        // Counting that is not known here counts in numbers.
        _ => is_name(v).then_some(ListType::Decimal)?,
    })
}

fn is_area(v: &str) -> bool {
    matches!(v, "border-box" | "padding-box" | "content-box" | "text" | "border-area")
}

// ───────────────────────────── backgrounds ─────────────────────────────

impl BgLayer {
    /// A layer without a picture. It keeps what is known about one that may still come.
    pub fn blank() -> BgLayer {
        BgLayer { image: BgImage::Url("".into()), pos: (Len::Pct(0.0), Len::Pct(0.0)), size: BgSize::Auto, repeat: (true, true) }
    }
    pub fn is_blank(&self) -> bool {
        matches!(&self.image, BgImage::Url(u) if u.is_empty())
    }
}

fn per_layer<T>(s: &mut Style, v: &str, parse: impl Fn(&str) -> Option<T>, set: impl Fn(&mut BgLayer, &T)) -> Option<()> {
    let vals: Vec<T> = split_top(v, b',').into_iter().map(parse).collect::<Option<_>>()?;
    // These properties may come before the pictures they are for.
    if s.bg_layers.iter().all(BgLayer::is_blank) {
        let had = s.bg_layers.len();
        for i in had..vals.len() {
            s.bg_layers.push(if had == 0 { BgLayer::blank() } else { s.bg_layers[i % had].clone() });
        }
    }
    for (i, l) in s.bg_layers.iter_mut().enumerate() {
        set(l, &vals[i % vals.len()]);
    }
    Some(())
}

fn pos_kw(t: &str, c: &LenCtx) -> Option<Len> {
    Some(match t {
        "left" | "top" => Len::Pct(0.0),
        "center" => Len::Pct(50.0),
        "right" | "bottom" => Len::Pct(100.0),
        _ => plain_len(t, c)?,
    })
}

/// The place at a distance from a side.
fn from_side(side: &str, l: Len) -> Option<Len> {
    if !matches!(side, "right" | "bottom") {
        return Some(l);
    }
    let back = match l {
        Len::Px(x) => Calc::Px(-x),
        Len::Pct(p) => return Some(Len::Pct(100.0 - p)),
        Len::Calc(k) => Calc::Mul(Box::new((*k).clone()), -1.0),
        _ => return None,
    };
    Some(Len::Calc(Rc::new(Calc::Add(Box::new(Calc::Pct(100.0)), Box::new(back)))))
}

/// Position along one axis with the sides `ends`.
fn parse_axis(v: &str, c: &LenCtx, ends: [&str; 2]) -> Option<Len> {
    match words(v)[..] {
        [t] if ends.contains(&t) || !matches!(t, "left" | "right" | "top" | "bottom") => pos_kw(t, c),
        [k, l] if ends.contains(&k) => from_side(k, plain_len(l, c)?),
        _ => None,
    }
}

fn parse_position(v: &str, c: &LenCtx) -> Option<(Len, Len)> {
    let across = |t: &str| matches!(t, "left" | "right");
    let down = |t: &str| matches!(t, "top" | "bottom");
    let t = words(v);
    match t[..] {
        [a] => {
            let l = pos_kw(a, c)?;
            Some(if down(a) { (Len::Pct(50.0), l) } else { (l, Len::Pct(50.0)) })
        }
        [a, b] => {
            let word = |t: &str| across(t) || down(t) || t == "center";
            let turned = down(a) || across(b);
            if turned && (!word(a) || !word(b) || across(a) || down(b)) {
                return None;
            }
            let (x, y) = (pos_kw(a, c)?, pos_kw(b, c)?);
            Some(if turned { (y, x) } else { (x, y) })
        }
        [_, _, _] | [_, _, _, _] => {
            // Sides with distances: `right 10px top`.
            let (mut x, mut y, mut middle, mut i) = (None, None, 0, 0);
            while i < t.len() {
                let k = t[i];
                i += 1;
                if k == "center" {
                    middle += 1;
                    continue;
                }
                let mut at = pos_kw(k, c).filter(|_| across(k) || down(k))?;
                if let Some(l) = t.get(i).and_then(|l| plain_len(l, c)) {
                    at = from_side(k, l)?;
                    i += 1;
                }
                if if across(k) { &mut x } else { &mut y }.replace(at).is_some() {
                    return None;
                }
            }
            (x.is_some() as i32 + y.is_some() as i32 + middle == 2).then_some(())?;
            Some((x.unwrap_or(Len::Pct(50.0)), y.unwrap_or(Len::Pct(50.0))))
        }
        _ => None,
    }
}

fn parse_bg_size(v: &str, c: &LenCtx) -> Option<BgSize> {
    let one = |t: &str| if t == "auto" { Some(Len::Auto) } else { amount(t, c) };
    Some(match (v, &words(v)[..]) {
        ("cover", _) => BgSize::Cover,
        ("contain", _) => BgSize::Contain,
        (_, ["auto"] | ["auto", "auto"]) => BgSize::Auto,
        (_, [a]) => BgSize::Len(one(a)?, Len::Auto),
        (_, [a, b]) => BgSize::Len(one(a)?, one(b)?),
        _ => return None,
    })
}

fn parse_repeat(v: &str) -> Option<(bool, bool)> {
    let one = |t: &str| match t {
        "repeat" | "round" | "space" => Some(true),
        "no-repeat" => Some(false),
        _ => None,
    };
    match words(v)[..] {
        ["repeat-x"] => Some((true, false)),
        ["repeat-y"] => Some((false, true)),
        [a] => one(a).map(|a| (a, a)),
        [a, b] => Some((one(a)?, one(b)?)),
        _ => None,
    }
}

/// One layer of `background` with its colour and whether it is cut to the text.
fn bg_shorthand(v: &str, c: &LenCtx, cur: Color) -> Option<(BgLayer, Option<Color>, bool)> {
    let mut l = BgLayer::blank();
    let (mut color, mut text, mut images, mut boxes, mut scrolls) = (None, false, 0, 0, 0);
    let (mut pos, mut size, mut repeat) = (vec![], vec![], vec![]);
    let parts = split_top(v, b'/');
    for (i, part) in parts.iter().enumerate() {
        // The size follows the slash at once.
        let mut sizes = i == 1;
        for t in words(part) {
            sizes &= size.len() < 2 && parse_bg_size(t, c).is_some();
            if sizes {
                size.push(t);
            } else if t == "none" {
                images += 1;
            } else if let Some(image) = parse_image(t, c, cur) {
                l.image = image;
                images += 1;
            } else if matches!(t, "scroll" | "fixed" | "local") {
                scrolls += 1;
            } else if is_area(t) {
                boxes += 1;
                text |= t == "text";
            } else if matches!(t, "repeat-x" | "repeat-y") || parse_repeat(t).is_some() {
                repeat.push(t);
            } else if i == 0 && pos_kw(t, c).is_some() {
                pos.push(t);
            } else if color.replace(color_or_current(t)?.unwrap_or(cur)).is_some() {
                return None;
            }
        }
    }
    let slash = parts.len() == 1 || parts.len() == 2 && !pos.is_empty() && !size.is_empty();
    (slash && !v.trim().is_empty() && images < 2 && boxes < 3 && scrolls < 2).then_some(())?;
    if !pos.is_empty() {
        l.pos = parse_position(&pos.join(" "), c)?;
    }
    if !size.is_empty() {
        l.size = parse_bg_size(&size.join(" "), c)?;
    }
    if !repeat.is_empty() {
        l.repeat = parse_repeat(&repeat.join(" "))?;
    }
    Some((l, color, text))
}

fn parse_image(v: &str, c: &LenCtx, cur: Color) -> Option<BgImage> {
    if v.starts_with("url(") {
        // One address and nothing else.
        (v.ends_with(')') && literal(v.as_bytes(), 0) == Some(v.len())).then_some(())?;
        return Some(BgImage::Url(parse_url(v).unwrap_or_default().as_str().into()));
    }
    if v.starts_with("image-set(") || v.starts_with("-webkit-image-set(") {
        return parse_url(v).or_else(|| unquote(words(&v[v.find('(')? + 1..]).first()?)).map(|u| BgImage::Url(u.as_str().into()));
    }
    // Known, but not shown.
    if ["cross-fade(", "-webkit-cross-fade(", "element(", "paint("].iter().any(|f| v.starts_with(f)) && v.ends_with(')') {
        return Some(BgImage::Url("".into()));
    }
    let i = v.find("gradient(")?;
    let kind = v[..i].to_ascii_lowercase();
    // The old form, which older pages still name first or alone.
    let old = kind.starts_with("-webkit-");
    let kind = kind.trim_start_matches("-webkit-");
    let repeat = kind.starts_with("repeating-");
    let shape = match kind.trim_start_matches("repeating-") {
        "linear-" => GradShape::Linear(180.0),
        "radial-" => GradShape::Radial { circle: false, size: GradSize::To { corner: true, far: true } },
        "conic-" if !old => GradShape::Conic(0.0),
        _ => return None,
    };
    let conic = matches!(shape, GradShape::Conic(_));
    let inner = v[i + 9..].strip_suffix(')')?;
    let mut parts = split_top(inner, b',');
    let mut g = Gradient { shape, stops: vec![], center: (Len::Pct(50.0), Len::Pct(50.0)), repeat };
    let color = |x: &str| if x.eq_ignore_ascii_case("currentcolor") { Some(cur) } else { parse_color(x) };
    // The colour space to mix in comes last in the first part.
    let first = parts.first()?.trim();
    let first = first.strip_prefix("in ").map_or(first, |_| "").split(" in ").next()?;
    if !words(first).iter().any(|x| color(x).is_some()) {
        parts.remove(0);
        let (head, at) = match first.strip_prefix("at ") {
            Some(a) => ("", Some(a)),
            None => first.split_once(" at ").map_or((first, None), |(a, b)| (a.trim(), Some(b))),
        };
        if let Some(a) = at {
            g.center = parse_position(a, c)?;
        }
        match &mut g.shape {
            GradShape::Conic(from) => {
                if !head.is_empty() {
                    *from = turn(head.strip_prefix("from ")?.trim(), c)?;
                }
            }
            GradShape::Radial { circle, size } => {
                let mut l = vec![];
                for t in words(head) {
                    match t {
                        "circle" => *circle = true,
                        "ellipse" => *circle = false,
                        "closest-side" => *size = GradSize::To { corner: false, far: false },
                        "farthest-side" => *size = GradSize::To { corner: false, far: true },
                        "closest-corner" => *size = GradSize::To { corner: true, far: false },
                        "farthest-corner" => {}
                        _ if old => {}
                        _ => l.push(amount(t, c)?),
                    }
                }
                if let Some(a) = l.first() {
                    *circle = l.len() == 1;
                    *size = GradSize::Len(a.clone(), l.get(1).unwrap_or(a).clone());
                }
            }
            shape => {
                (at.is_none()).then_some(())?;
                let words = head.strip_prefix("to ").or(old.then_some(head)).map(split_ws).filter(|w| w.iter().all(|t| matches!(*t, "left" | "right" | "top" | "bottom")));
                if let Some(dir) = words.filter(|w| matches!(w.len(), 1 | 2)) {
                    let has = |a: &str, b: &str| dir.contains(&b) as i32 as f32 - dir.contains(&a) as i32 as f32;
                    let (mut x, mut y) = (has("left", "right"), has("top", "bottom"));
                    if !head.starts_with("to ") {
                        // Said where the line begins.
                        (x, y) = (-x, -y);
                    }
                    *shape = if x != 0.0 && y != 0.0 { GradShape::Corner(x, y) } else { GradShape::Linear(x.atan2(-y).to_degrees()) };
                } else if !head.is_empty() {
                    let a = turn(head, c)?;
                    *shape = GradShape::Linear(if old { 90.0 - a } else { a });
                }
            }
        }
    }
    for p in parts {
        let place = |x: &str| if conic { turn(x, c).filter(|_| !x.ends_with('%') && x != "0").map(|a| Len::Pct(a / 3.6)).or_else(|| plain_len(x, c)) } else { plain_len(x, c) };
        let (mut col, mut ls) = (None, vec![]);
        for t in words(p) {
            if let Some(x) = place(t) {
                ls.push(x);
            } else if let Some(x) = color(t) {
                col.replace(x).is_none().then_some(())?;
            } else if !old {
                return None;
            }
        }
        // A place alone says where the middle between two colours is, which is not shown.
        let Some(col) = col else {
            (old || ls.len() == 1).then_some(())?;
            continue;
        };
        if ls.is_empty() {
            g.stops.push((col, None));
        }
        for l in ls {
            g.stops.push((col, Some(l)));
        }
    }
    if g.stops.is_empty() {
        return None;
    }
    if g.stops.len() == 1 {
        g.stops.push(g.stops[0].clone());
    }
    Some(BgImage::Gradient(Rc::new(g)))
}

fn parse_transform(v: &str, c: &LenCtx) -> Option<Vec<TfOp>> {
    let mut out = Vec::new();
    if v == "none" {
        return Some(out);
    }
    let mut rest = v.trim();
    while !rest.is_empty() {
        let i = rest.find('(')?;
        let name = rest[..i].trim().to_ascii_lowercase();
        let mut depth = 0;
        let end = rest[i..].char_indices().find_map(|(k, ch)| {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(i + k)
        })?;
        let a = split_top(&rest[i + 1..end], b',');
        let num = |k: usize| number(a.get(k)?, c);
        let len = |k: usize| plain_len(a.get(k)?, c);
        let deg = |k: usize| turn(a.get(k)?, c);
        // The second value of some may be left out, but not be wrong.
        let second = a.len() > 1;
        let count = match name.as_str() {
            "translate" | "scale" | "skew" => 1..=2,
            "translate3d" | "scale3d" => 3..=3,
            "rotate3d" => 4..=4,
            "matrix" => 6..=6,
            "matrix3d" => 16..=16,
            _ => 1..=1,
        };
        count.contains(&a.len()).then_some(())?;
        out.push(match name.as_str() {
            "translate" => TfOp::Translate(len(0)?, if second { len(1)? } else { Len::ZERO }),
            "translate3d" => {
                len(2)?;
                TfOp::Translate(len(0)?, len(1)?)
            }
            "translatex" => TfOp::Translate(len(0)?, Len::ZERO),
            "translatey" => TfOp::Translate(Len::ZERO, len(0)?),
            "scale" => TfOp::Scale(num(0)?, if second { num(1)? } else { num(0)? }),
            "scale3d" => {
                num(2)?;
                TfOp::Scale(num(0)?, num(1)?)
            }
            "scalex" => TfOp::Scale(num(0)?, 1.0),
            "scaley" => TfOp::Scale(1.0, num(0)?),
            "rotate" | "rotatez" => TfOp::Rotate(deg(0)?),
            "skew" => TfOp::Skew(deg(0)?, if second { deg(1)? } else { 0.0 }),
            "skewx" => TfOp::Skew(deg(0)?, 0.0),
            "skewy" => TfOp::Skew(0.0, deg(0)?),
            "matrix" => TfOp::Matrix([num(0)?, num(1)?, num(2)?, num(3)?, num(4)?, num(5)?]),
            "matrix3d" => {
                num(15)?;
                TfOp::Matrix([num(0)?, num(1)?, num(4)?, num(5)?, num(12)?, num(13)?])
            }
            "rotate3d" => {
                let (x, y, z, by) = (num(0)?, num(1)?, num(2)?, deg(3)?);
                TfOp::Rotate(if x == 0.0 && y == 0.0 { by * z.signum() } else { 0.0 })
            }
            // Depth is not shown.
            "translatez" => TfOp::Translate(len(0).map(|_| Len::ZERO)?, Len::ZERO),
            "scalez" => TfOp::Scale(num(0).map(|_| 1.0)?, 1.0),
            "rotatex" | "rotatey" => TfOp::Rotate(deg(0).map(|_| 0.0)?),
            "perspective" => {
                (a[0] == "none" || len(0).is_some()).then_some(())?;
                TfOp::Rotate(0.0)
            }
            _ => return None,
        });
        rest = rest[end + 1..].trim_start();
    }
    (!out.is_empty()).then_some(out)
}

// ───────────────────────────── grid values ─────────────────────────────

fn auto_track() -> Track {
    Track { min: TrackSize::Len(Len::Auto), max: TrackSize::Len(Len::Auto) }
}

fn track_size(t: &str, c: &LenCtx) -> Option<TrackSize> {
    if let Some(f) = t.strip_suffix("fr") {
        return num(f.trim()).filter(|f| *f >= 0.0).map(TrackSize::Fr);
    }
    if matches!(t, "none" | "normal") {
        return None;
    }
    nonneg(t, parse_len(t, c)?).map(TrackSize::Len)
}

fn parse_track(t: &str, c: &LenCtx) -> Option<Track> {
    if let Some(i) = t.strip_prefix("minmax(").and_then(|x| x.strip_suffix(')')) {
        let [a, b] = split_top(i, b',')[..] else { return None };
        return Some(Track { min: track_size(a, c).filter(|t| !matches!(t, TrackSize::Fr(_)))?, max: track_size(b, c)? });
    }
    if let Some(i) = t.strip_prefix("fit-content(").and_then(|x| x.strip_suffix(')')) {
        return Some(Track { min: TrackSize::Len(Len::Auto), max: TrackSize::Fit(amount(i, c)?) });
    }
    let s = track_size(t, c)?;
    Some(match s {
        TrackSize::Fr(_) => Track { min: TrackSize::Len(Len::Auto), max: s },
        _ => Track { min: s.clone(), max: s },
    })
}

fn parse_template(v: &str, c: &LenCtx) -> Option<Template> {
    let mut t = Template::default();
    if v != "none" {
        (!v.trim().is_empty()).then_some(())?;
        template_items(v, c, &mut t)?;
    }
    Some(t)
}

/// `[a b]`: names of the line before the next track.
fn add_names(tok: &str, t: &mut Template) -> Option<()> {
    for name in tok.strip_prefix('[')?.strip_suffix(']')?.split_whitespace() {
        is_name(name).then_some(())?;
        t.names.push((t.tracks.len(), name.to_string()));
    }
    Some(())
}

fn template_items(v: &str, c: &LenCtx, t: &mut Template) -> Option<()> {
    for tok in words(v) {
        // Repetitions inside each other multiply.
        if t.tracks.len() + t.names.len() > 10_000 || crate::limits::deep() {
            return Some(());
        }
        if tok.starts_with('[') {
            add_names(tok, t)?;
        } else if let Some(r) = tok.strip_prefix("repeat(").and_then(|x| x.strip_suffix(')')) {
            let (n, body) = r.split_once(',')?;
            // At least one track, and not again in itself.
            (!body.contains("repeat(") && words(body).iter().any(|b| !b.starts_with('['))).then_some(())?;
            match n.trim() {
                k @ ("auto-fill" | "auto-fit") => {
                    let mut sub = Template::default();
                    template_items(body, c, &mut sub)?;
                    (!sub.tracks.is_empty() && t.auto_repeat.is_none()).then_some(())?;
                    t.auto_repeat = Some((t.tracks.len(), sub.tracks, k == "auto-fit"));
                }
                n => {
                    for _ in 0..count(n, c)?.min(500) {
                        template_items(body, c, t)?;
                    }
                }
            }
        } else {
            t.tracks.push(parse_track(tok, c)?);
        }
    }
    Some(())
}

/// Rows of names, all with the same number of columns.
fn parse_areas(v: &[&str]) -> Option<Vec<Vec<String>>> {
    let row = |r: &&str| Some(unquote(r)?.split_whitespace().map(str::to_string).collect::<Vec<_>>());
    let rows: Vec<Vec<String>> = v.iter().map(row).collect::<Option<_>>()?;
    let n = rows.first()?.len();
    (n > 0 && rows.iter().all(|r| r.len() == n)).then_some(())?;
    // Every name covers one rectangle.
    let mut seen: HashMap<&str, [usize; 5]> = HashMap::new();
    for (y, r) in rows.iter().enumerate() {
        for (x, name) in r.iter().enumerate().filter(|c| !c.1.starts_with('.')) {
            let b = seen.entry(name).or_insert([x, x, y, y, 0]);
            *b = [b[0].min(x), b[1].max(x), b[2], y, b[4] + 1];
        }
    }
    seen.values().all(|b| (b[1] - b[0] + 1) * (b[3] - b[2] + 1) == b[4]).then_some(())?;
    Some(rows)
}

fn grid_line(v: &str) -> Option<GridLine> {
    let (mut span, mut num, mut name) = (false, None, None);
    for t in words(v) {
        if t == "span" && !span {
            span = true;
        } else if let (Ok(n), true) = (t.parse::<i32>(), num.is_none()) {
            num = Some(n);
        } else if is_name(t) && name.replace(t).is_none() {
        } else {
            return None;
        }
    }
    Some(match (span, num, name) {
        (false, None, Some("auto")) => GridLine::Auto,
        (true, None, None) | (false, None, None) | (_, _, Some("auto")) | (_, Some(0), _) => return None,
        (true, n, _) => GridLine::Span(n.unwrap_or(1).try_into().ok()?),
        (false, Some(n), _) => GridLine::Line(n),
        (false, None, Some(n)) => GridLine::Named(n.to_string()),
    })
}

fn grid_lines(v: &str) -> Option<(GridLine, GridLine)> {
    let l: Vec<GridLine> = split_top(v, b'/').into_iter().map(grid_line).collect::<Option<_>>()?;
    (l.len() < 3).then_some(())?;
    let a = l[0].clone();
    let b = l.get(1).cloned().unwrap_or(if let GridLine::Named(_) = a { a.clone() } else { GridLine::Auto });
    Some((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::parse_html;

    fn styles(html: &str, css: &str) -> (Dom, Styles) {
        let dom = parse_html(html);
        let env = MediaEnv { width: 1000.0, height: 800.0, scale: 1.0, dark: false, quirks: false, print: false };
        let set = StyleSet::new(&[(DOCUMENT, Arc::new(parse_stylesheet(css)), String::new())], env);
        let st = compute_styles(&dom, &set);
        (dom, st)
    }

    #[test]
    fn wrong_values_change_nothing() {
        // Property, a good value, and wrong ones after which it still counts.
        let cases: &[(&str, &str, &[&str])] = &[
            ("background", "url(a.png) 1px 2px / cover no-repeat red", &["olmaz(1)", "red blue", "1px 2px 3px 4px 5px", "url(a) url(b)", "red, url(a)", "linear-gradient(kötü)", "none none", "/ cover", "url(a), ", "blue foo", "no-repeat no-repeat no-repeat"]),
            ("background-image", "linear-gradient(to left, red, blue)", &["foo", "red", "linear-gradient(red, foo)", "linear-gradient(to middle, red, blue)", "linear-gradient(45, red, blue)", "-moz-linear-gradient(red, blue)", "url(a), foo"]),
            ("background-position", "right 3px bottom 4px", &["1px foo", "left left", "top 1px", "1px left", "left 1px 2px", "red"]),
            ("background-size", "cover", &["-1px", "cover cover", "1px 2px 3px", "big"]),
            ("background-repeat", "no-repeat", &["repeat-z", "repeat-x repeat-y", "repeat repeat repeat"]),
            ("background-clip", "text", &["foo", "red"]),
            ("border", "2px solid red", &["3px yamuk green", "1px 2px solid", "solid solid", "-1px solid red", "1px solid rgb(1)", "red blue"]),
            ("border-left", "2px dotted blue", &["foo", "2px dotted blue green"]),
            ("border-width", "1px 2px", &["1px foo", "-1px", "1px 1px 1px 1px 1px"]),
            ("border-radius", "3px", &["-3px", "3px / foo", "auto", "1px / 2px / 3px"]),
            ("border-collapse", "collapse", &["foo"]),
            ("outline", "2px solid blue", &["2px foo", "3px 4px solid"]),
            ("box-shadow", "0 0 5px red", &["foo", "1px", "0 0 -5px red", "0 0 5px red blue", "0 0 5px foo", "none, 0 0 1px red"]),
            ("box-sizing", "border-box", &["padding-box"]),
            ("color", "red", &["foo", "rgb(1, 2)", "rgb(1 2 3 4 5)", "#12", "url(a)"]),
            ("column-rule", "2px solid red", &["foo", "2px 3px", "solid solid"]),
            ("break-before", "column", &["foo", "always", "1"]),
            ("break-inside", "avoid", &["column", "none"]),
            ("print-color-adjust", "exact", &["none", "exact economy", "1"]),
            ("orphans", "3", &["0", "-1", "1.5", "a"]),
            ("columns", "3 100px", &["foo", "2 3", "-1", "auto auto auto"]),
            ("cursor", "pointer", &["hand", "url(a)", "pointer, text"]),
            ("display", "flex", &["-ms-flexbox", "flexx"]),
            ("flex", "2 3 4px", &["bozuk", "1 2 3 4", "-1", "1 1 1px 1px", "1 foo"]),
            ("flex-flow", "column wrap", &["row foo", "row column", "row 1px"]),
            ("flex-direction", "column", &["wrap", "row row"]),
            ("font", "italic 700 20px/2 Georgia", &["bozuk", "20px", "foo 20px Georgia", "20px/x Georgia", "bold Georgia", "-1px Georgia"]),
            ("font-family", "Georgia", &["1a", "Arial,", "\"a\" b"]),
            ("font-size", "20px", &["-1px", "auto", "20"]),
            ("font-style", "italic", &["slanted", "italic 3deg"]),
            ("font-weight", "700", &["0", "1200", "fat"]),
            ("gap", "4px", &["-1px", "auto", "1px 2px 3px"]),
            ("grid-template-columns", "1fr 2fr", &["1fr foo", "repeat(0, 1fr)", "minmax(1fr, 2px)", "[a 1fr", "subgrid", "-1px", "repeat(2, repeat(2, 1fr))", "repeat(2, )", "repeat(2, [a])"]),
            ("grid-template-areas", "'a b' 'c d'", &["'a b' 'c'", "a b", "''", "'a b' 'b a'", "'a b a'"]),
            ("grid-area", "a / 2 / span 3 / 4", &["0", "1 / 2 / 3 / 4 / 5", "span", "span -1", "1 2"]),
            ("grid", "auto-flow dense 10px / 1fr", &["1fr", "auto-flow / auto-flow 1fr", "1px / foo"]),
            ("height", "5px", &["none", "-5px", "5", "5px 5px", "5q5"]),
            ("inset", "1px auto", &["none", "1px foo"]),
            ("justify-content", "center", &["middle", "auto", "baseline", "self-start"]),
            ("align-items", "center", &["auto", "left", "space-between", "legacy"]),
            ("place-items", "center end", &["left", "auto", "center foo", "start start start", "safe"]),
            ("letter-spacing", "2px", &["auto", "2"]),
            ("line-height", "2", &["-1", "auto"]),
            ("list-style", "square inside", &["1px", "square circle", "inside outside"]),
            ("margin", "1px 2px", &["1px foo", "none", "3"]),
            ("max-width", "9px", &["auto", "-9px"]),
            ("object-fit", "cover", &["crop"]),
            ("opacity", "0.5", &["half", "0.5px"]),
            ("order", "2", &["1.5", "first"]),
            ("overflow", "hidden scroll", &["hidden foo", "auto auto auto"]),
            ("padding", "3px", &["auto", "-3px", "3px foo"]),
            ("pointer-events", "none", &["no"]),
            ("color-scheme", "light dark", &["only", "normal dark", "only normal", "light, dark", "1", "light only dark"]),
            ("text-align", "center", &["middle"]),
            ("text-decoration", "underline red", &["foo", "underline red blue", "underline solid wavy"]),
            ("text-overflow", "ellipsis", &["dots"]),
            ("text-transform", "uppercase", &["foo", "uppercase foo"]),
            ("transform", "translate(1px, 2px) rotate(3deg)", &["foo", "rotate(3)", "translate(1px, foo)", "translate(1px) foo", "matrix(1, 2)", "scale()", "rotate(1deg, 2deg)", "scale(1, 2, 3)", "translate(1px, 2px, 3px)"]),
            ("transform-origin", "1px 2px", &["foo", "top 1px", "1px 2px foo"]),
            ("transition", "color 2s", &["1s 2s 3s", "color width 1s", "foo(1) 1s", "color -1s"]),
            ("animation", "spin 2s", &["spin roll 2s", "1s 2s 3s spin", "spin none none 1s", "-1s spin"]),
            ("filter", "blur(2px)", &["blur(-1px)", "brightness(-1)", "hue-rotate(90)", "foo(1)"]),
            ("animation-name", "a", &["a b", "1a"]),
            ("transition-duration", "2s", &["-1s", "2"]),
            ("vertical-align", "middle", &["center", "auto"]),
            ("visibility", "hidden", &["foo"]),
            ("white-space", "pre", &["foo"]),
            ("width", "calc(5px + 1px)", &["foo", "calc(5px + )", "calc(1px * 1px", "sin(1px)", "10 px", "calc(1px 2px)", "calc(1px, 2px)", "calc(1px + 2)", "min(1px, 2)", "min()", "abs()", "-moz-available", "calc((1px)"]),
            ("z-index", "3", &["1.5", "top", "3px"]),
            ("stroke-linecap", "round", &["flat"]),
            ("fill-rule", "evenodd", &["even"]),
            ("mask", "url(a.png) center / contain no-repeat", &["foo", "url(a) url(b)"]),
        ];
        let style = |css: String| styles("<span id=a>x</span>", &format!("span{{border-style:dashed}} #a{{{css}}}")).1;
        let id = |s: &Styles| s.map.iter().flatten().last().unwrap().clone();
        let mut wrong = vec![];
        for (p, good, bad) in cases {
            let prop = P::from_name(p).unwrap();
            let want = id(&style(format!("{p}:{good}")));
            if !accepts(prop, good) || want == id(&style(String::new())) {
                wrong.push(format!("{p}: {good} does nothing"));
            }
            wrong.extend(bad.iter().filter(|b| accepts(prop, b)).map(|b| format!("{p}: {b} is taken")));
            wrong.extend(bad.iter().filter(|b| id(&style(format!("{p}:{good};{p}:{b}"))) != want).map(|b| format!("{p}: {b} changes something")));
        }
        assert_eq!(wrong, [""; 0]);
    }

    #[test]
    fn values_that_are_right() {
        let good = "background:url(a.png)no-repeat; background:0; background:0 0; background:none; background:transparent; background:url() center/50% auto fixed padding-box; background:right 10px top 20% #fff; background:RED;
            background:#fff url(\"data:image/svg+xml,<svg xmlns='a'/>\") no-repeat right .75rem center/16px 12px; background:-webkit-linear-gradient(top, red 0%, blue 100%); background:url(a),url(b) 0 0/cover,red;
            background:linear-gradient(135deg,rgba(0,0,0,.1) 25%,transparent 25%,transparent 50%) 0 0/20px 20px; background-image:none,url(a); background-image:conic-gradient(from 90deg at 50% 50%,red 25%,30%,blue 0 90deg);
            background-image:radial-gradient(circle at 100%,red,blue 50%); background-image:radial-gradient(closest-side,red,blue); background-image:radial-gradient(1px 2px at 1px 1px,red 1px,transparent 0); background-image:linear-gradient(to right in oklab,red,blue);
            background-image:linear-gradient(.25turn,red,blue); background-image:linear-gradient(calc(45deg + 45deg),red,blue 10px calc(50% - 1px)); background-position:right -5px center; background-position:50%; background-position-x:right 3px;
            background-size:auto 100%; background-size:calc(100% - 1px),cover; background-repeat:space round; background-clip:padding-box,border-box; -webkit-background-clip:text; border:0; border:none; border:solid; border:1PX Solid Red;
            border:1px solid rgba(0,0,0,.1); border:thin currentColor dashed; border:solid 1px color-mix(in srgb,currentcolor 10%,transparent); border-width:thin medium; border-color:red transparent; border-radius:50%/10px 20px; border-spacing:1px 2px;
            border-top:rgb(from red r g b / 50%) 1px solid; outline:0; outline:auto; outline:5px auto -webkit-focus-ring-color; outline:none; box-shadow:none; box-shadow:inset 0 0 0 1px #000,0 1px 2px 0 rgb(0 0 0/5%); box-shadow:rgba(0,0,0,.2)0 1px 2px;
            color:hsl(calc(100 + 20) 50% 50%); color:oklch(from red l c h); color:rgb(0 0 0 / calc(1 / 2)); color:hwb(20deg 10% 10%); color:AccentColor; color:color(display-p3 1 0 0); columns:auto; columns:2 auto; columns:200px; column-count:auto;
            cursor:url(a.cur) 2 2,url(b),auto; cursor:-webkit-grab; cursor:col-resize; display:BLOCK; display:-webkit-box; flex:1; flex:1 1 0; flex:0 0 calc(50% - 1px); flex:0 auto; flex:1 0 0%; flex:none; flex:content; flex-flow:wrap; flex-basis:auto;
            font:0/0 a; font:inherit; font:12px/1.5 \"A b\",sans-serif; font:italic small-caps bold condensed 16px/2 cursive; font:16px / 2 Arial; font:menu; font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Open Sans; font-size:larger; font-size:max(1em,2px);
            font-style:oblique 10deg; font-weight:bolder; gap:normal; gap:1px 2%; grid-template-columns:repeat(auto-fill,minmax(min(100%,200px),1fr)); grid-template-columns:[a]1fr[b c]auto; grid-template-columns:repeat(2,[x] 1fr) fit-content(20%); grid-template-columns:none;
            grid-template:'a a' 10px 'b c' auto / 1fr 2fr; grid-template:1fr/2fr; grid:auto-flow/1fr 1fr; grid:none; grid-area:1/2/3/4; grid-column:1/-1; grid-column:span 2; grid-column:span 2/foo; grid-row:foo 2; grid-auto-flow:row dense; grid-auto-rows:minmax(10px,auto);
            grid-template-areas:none; height:100dvh; height:auto; height:-webkit-fill-available; height:calc(1px - 5px); width:min(1px,2%); width:fit-content; width:clamp(1rem,2vw,3rem); min-width:auto; max-width:none; margin:0 auto; margin:-1px; margin-inline:auto;
            inset:0; top:calc(100% + 1px); justify-content:safe center; justify-items:legacy; place-items:center; place-content:first baseline center; letter-spacing:-.02em; line-height:normal; line-height:1.5; line-height:calc(1 + .5);
            list-style:none; list-style:none inside; list-style:url(a) disc; list-style-type:lower-greek; list-style-type:'- '; object-fit:fill; opacity:50%; opacity:calc(1 - .2); order:-1; overflow:clip; overflow:auto hidden; padding:0 calc(1px*2); perspective:100px;
            pointer-events:visiblePainted; scale:1 2; rotate:z 10deg; rotate:0 0 1 10deg; rotate:x 3turn; translate:1px 2px; text-align:-webkit-center; text-decoration:underline dotted 1px; text-decoration:none; text-decoration:underline from-font currentcolor;
            text-indent:-9999px; text-overflow:clip; text-transform:none; text-wrap:balance; transform:none; transform:translate3d(0,0,0) scale(calc(1 + .5)); transform:rotateX(45deg)translateZ(0); transform:perspective(1px) scaleZ(2); transform:TranslateX(-50%); transform-origin:top left;
            transform-origin:50% 100% 0; transform-origin:center top; transition:none; transition:all .3s; transition:opacity .3s cubic-bezier(.4,0,.2,1)0s,transform 1s; transition:color 1s allow-discrete; animation:none; animation:a 1s infinite alternate both paused; animation:1s linear b;
            vertical-align:-.125em; visibility:collapse; white-space:break-spaces; will-change:transform,opacity; word-break:keep-all; z-index:auto; z-index:-1; z-index:calc(1 + 2); aspect-ratio:16/9; aspect-ratio:auto 1/1; aspect-ratio:auto; clip:rect(0 0 0 0); clip:auto;
            clip-path:polygon(0 0,1px 1px); clip-path:none; content:''; content:'('attr(href)')'; content:counter(a)'. '; content:url(a); content:'a'/'b'; -webkit-line-clamp:3; appearance:none; -webkit-appearance:button; filter:blur(1px)saturate(2); filter:none; mask:none;
            background:#FFF url(Bg.gif) Repeat-X Top Left; background:URL( a.png )NO-REPEAT; font:Bold 12PX/1.5 \"Courier New\", Monospace; font-family:Font Awesome\\ 5 Free,Source Sans\\ 3; font:900 40px/1 Font Awesome\\ 5 Free; font-weight:calc(300 + 100);
            animation:1s ease 0s infinite normal none running foo; animation:foo 1s none; animation:none 1s none; border:1px solid#ccc; box-shadow:0 1px 2px#000; background:blue -webkit-cross-fade(url(a), url(b), 50%);
            background-image:linear-gradient(to\n right , red , blue); background-image:radial-gradient(circle\nat top,red,blue); background-image:linear-gradient(color-mix( in srgb, red, blue), blue); background-image:conic-gradient(from\n0deg,red,blue);
            transform:translate(calc(cos(60deg) * 10px), calc(sin(.5) * 1px)); transform:rotate(atan2(1, 1)); width:hypot(3px, 4px); width:calc(sqrt(4) * 1px); width:max(1px, abs(-2px)); width:10ic; width:round(up, 5px, 2px); opacity:calc(sign(-2) + pow(2, .5));
            align-items:last baseline; align-items:self-end; justify-content:left; justify-items:legacy center; justify-self:right; align-self:auto; place-content:baseline; place-items:center legacy; place-self:auto stretch;
            grid-template-areas:'a a .' 'a a b' '. .. b'; filter:hue-rotate(0) brightness(calc(1 + 1)) hue-rotate(calc(10deg * 2)); stroke-width:calc(1 * 2); stroke-dashoffset:-3; column-count:calc(1 + 1); height:50svmin;
            mask:url(a) center/contain no-repeat; mask-image:linear-gradient(#000,transparent); fill:none; fill:url(#a); stroke-dasharray:4px,2; stroke-dasharray:none; stroke-width:2px; text-anchor:middle; contain:none; font-variation-settings:'wght' 300; font-stretch:75%";
        let taken = |d: &&str| d.split_once(':').is_some_and(|(p, v)| P::from_name(p).is_none_or(|p| accepts(p, v)));
        assert_eq!(split_top(good, b';').into_iter().filter(|d| !taken(d)).collect::<Vec<_>>(), [""; 0]);
        assert_eq!(words("a url(b c)d 'e f'g[h i]1fr[j] \"k\\\"l\"m(n(o)p)q"), ["a", "url(b c)", "d", "'e f'", "g", "[h i]", "1fr", "[j]", "\"k\\\"l\"", "m(n(o)p)", "q"]);
    }

    #[test]
    fn values_and_what_they_mean() {
        let (_, s) = styles(
            "<div><p id=a>x</p><input id=b type=checkbox><input id=c type=radio><input id=d type=checkbox></div>",
            "div{color:rgb(10,20,30);order:3} #a{background:no-repeat center/cover;background-image:url(x);color:red;color:currentcolor;border:1px solid rgb(from currentcolor r g b / 50%);order:inherit;flex-grow:4;flex-grow:initial;padding:calc(1px - 5px);
             width:9px;width:var(--none);height:9px;height:var(--none,4px);line-height:3;font:0/0 a} input{padding:9px;border:3px solid red} #d{appearance:none}",
        );
        let v: Vec<_> = s.map.iter().flatten().cloned().collect();
        let [a, b, c, d] = &v[v.len() - 4..] else { panic!() };
        assert_eq!((a.bg_layers.len(), &a.bg_layers[0].size, a.bg_layers[0].repeat, a.bg_layers[0].is_blank()), (1, &BgSize::Cover, (false, false), false));
        assert_eq!((a.color, a.border_color[0], a.order, a.flex_grow), (Color::rgb(10, 20, 30), Some(Color::rgba(10, 20, 30, 128)), 3, 0.0));
        assert_eq!((&a.padding[0], &a.width, &a.height, a.font.size), (&Len::ZERO, &Len::Auto, &Len::Px(4.0), 0.0));
        assert_eq!([b, c, d].map(|s| (s.padding[0].clone(), s.border(0))), [(Len::ZERO, 0.0), (Len::ZERO, 0.0), (Len::Px(9.0), 3.0)]);
        // Capitals stay in addresses and strings, and pictures have a colour of their own.
        let (_, s) = styles("<p id=a>x</p>", "p{color:red;background:URL( Bg.gif ) RED;-webkit-mask-image:url(\"data:a,currentColor\")}");
        let a = s.map.iter().flatten().last().unwrap().clone();
        assert_eq!((&a.bg_layers[0].image, a.background, &a.mask[0].image), (&BgImage::Url("Bg.gif".into()), Color::rgb(255, 0, 0), &BgImage::Url("data:a,currentColor".into())));
        let c = LenCtx { font: 10.0, root_font: 10.0, vw: 0.0, vh: 0.0 };
        for (v, px) in [("calc(cos(60deg) * 10px)", 5.0), ("calc(tan(45deg) * 3px)", 3.0), ("calc(sin(0) * 3px)", 0.0), ("hypot(3px, 4px)", 5.0), ("calc(sign(-3px) * 2px)", -2.0), ("calc(pow(2, 3) * 1px)", 8.0), ("abs(-2px)", 2.0), ("calc(1px / 0)", 1e9), ("calc(0px / 0)", 0.0)] {
            assert!((parse_len(v, &c).unwrap().resolve(0.0).unwrap() - px).abs() < 0.001, "{v}");
        }
        assert_eq!([number("atan2(1, 1)", &c), number("calc(asin(1) / 2)", &c)], [Some(45.0); 2]);
        assert_eq!(["Font Awesome\\ 5 Free", "Font  Awesome 5\\20 Free", "'Font Awesome 5 Free'"].map(crate::css::family_name), ["font awesome 5 free"; 3]);
        let near = |a: &str, b: &str| {
            let (x, y) = (parse_color(a).unwrap(), parse_color(b).unwrap());
            let far = [x.r.abs_diff(y.r), x.g.abs_diff(y.g), x.b.abs_diff(y.b), x.a.abs_diff(y.a)].into_iter().max();
            assert!(far <= Some(2), "{a} is {x:?}, {b} is {y:?}");
        };
        for f in ["rgb(from #c84 r g b)", "hsl(from #c84 h s l)", "hwb(from #c84 h w b)", "lab(from #c84 l a b)", "lch(from #c84 l c h)", "oklab(from #c84 l a b)", "oklch(from #c84 l c h)", "color(from #c84 srgb r g b)"] {
            near(f, "#c84");
        }
        near("rgb(from #11223380 b g r)", "#33221180");
        near("rgb(from #112233 r calc(g * 2) 0 / calc(alpha / 2))", "#11440080");
        near("hsl(calc(60 * 2) 100% 50%)", "#0f0");
        near("color-mix(in srgb, red calc(25% * 2), blue)", "#800080");
    }

    #[test]
    fn cascade_vars_and_units() {
        let (d, s) = styles(
            "<div id=a class='x y'><p id=b style='width: calc(var(--w) * 2)'>t</p></div>",
            ":root{--w:10px;--c:var(--d);--d:red} .x.y{color:var(--c)} #a{color:blue!important;font-size:20px}
             p{margin:1em;padding:min(50%, 30px) clamp(1px, 2em, 25px);height:calc(100% - (2 * 5px));color:inherit}
             @layer base { p { color: lime } }",
        );
        let a = s.get(d.find_id(0, "a").unwrap()).unwrap();
        assert_eq!(a.color, Color::rgb(0, 0, 255));
        let b = s.get(d.find_id(0, "b").unwrap()).unwrap();
        assert_eq!(b.width, Len::Px(20.0));
        assert_eq!(b.margin[0], Len::Px(20.0));
        assert_eq!(b.padding[0].resolve(40.0), Some(20.0));
        assert_eq!(b.padding[1], Len::Px(25.0));
        assert_eq!(b.height.resolve(100.0), Some(90.0));
        assert_eq!(b.color, a.color);
    }

    #[test]
    fn complex_selectors() {
        let (d, s) = styles(
            "<ul><li class=a>1<li id=t>2<li>3<li>4</ul><div><span></span><b id=h></b></div>",
            "li:nth-child(2n+1){opacity:.5} li:is(.a,#z) ~ li:not(:last-child){order:3} div:has(> span) b{order:7}
             ul > li + li{z-index:2} li::before{content:'\\2192 ' attr(id)}",
        );
        let t = d.find_id(0, "t").unwrap();
        let st = s.get(t).unwrap();
        assert_eq!((st.opacity, st.order, st.z_index), (1.0, 3, Some(2)));
        assert_eq!(s.get(d.find_id(0, "h").unwrap()).unwrap().order, 7);
        assert_eq!(s.before[&t].content.as_deref(), Some("→t"));
        assert!(!query_all(&d, 0, &crate::css::parse_selector_list("ul li.a, b", None), false).is_empty());
    }

    #[test]
    fn grid_and_gradient_values() {
        let (d, s) = styles(
            "<div id=g></div>",
            "#g{display:grid;grid-template-columns:[full] 100px repeat(2, minmax(0, 1fr)) auto;grid-template-areas:'a b' 'c d';
              background:linear-gradient(to right, red 10%, #00f) no-repeat, url(x.png) center/cover white;inset:0 auto auto 5px}",
        );
        let g = s.get(d.find_id(0, "g").unwrap()).unwrap();
        assert_eq!(g.grid_cols.tracks.len(), 4);
        assert_eq!(g.grid_areas[1][0], "c");
        assert_eq!(g.bg_layers.len(), 2);
        assert_eq!(g.bg_layers[1].size, BgSize::Cover);
        assert_eq!(g.background, Color::WHITE);
        assert_eq!(g.inset[3], Len::Px(5.0));
    }

    /// Random changes must leave the same styles as computing everything again.
    #[test]
    fn a_rewritten_sheet_leaves_nothing_behind() {
        let env = MediaEnv { width: 800.0, height: 600.0, scale: 1.0, dark: false, quirks: false, print: false };
        let css = ".a{&:has(.b){.c{color:red}& > .d{color:blue}}}.e:has(.f) &{top:1px}";
        let sheet = || [(DOCUMENT, Arc::new(parse_stylesheet(css)), String::new())];
        let mut set = StyleSet::new(&sheet(), env);
        let n = set.names.has_left.len();
        for _ in 0..5 {
            set = StyleSet::after(Some(&set), &sheet(), env);
        }
        assert!(n > 1);
        assert_eq!(set.names.has_left.len(), n);
    }

    #[test]
    fn restyling_equals_full_computation() {
        let css = ".a{color:red}.b .c{color:blue}.a>.b{font-size:2em}.c+.d{margin:1px}.a~.b .d{padding:2px}#x .a{width:3px}#y{display:none}
            [k] .b{height:4px}[k='1']{height:5px}.d:first-child{top:1px}.c:last-child .a{left:1px}:nth-child(2n+1).b{right:1px}.a:empty{bottom:1px}
            .b:has(.c){opacity:.5}.c:has(> .d) .a{opacity:.7}.d:has(+ .a){z-index:3}.a:not(.b .c){z-index:4}.b:not(:has(.a)) + .c{z-index:5}
            .a::before{content:'x'}.b.c{display:flex}.d{display:inherit;--v:1}.a.d{--v:2}.c{width:calc(var(--v)*1px)}:is(.a,.d) .c{color:green}
            @property --w{syntax:'*';inherits:false;initial-value:2}.a{--w:3}.b .c{--w:inherit}.d{text-indent:calc(var(--w)*1px)}
            .c:hover .a{color:pink}.b:focus-within{color:gray}.d:only-child{height:9px}[style] .d{height:8px}";
        let set = StyleSet::new(&[(DOCUMENT, Arc::new(parse_stylesheet(css)), String::new())], MediaEnv { width: 800.0, height: 600.0, scale: 1.0, dark: false, quirks: false, print: false });
        let mut seed = 7u32;
        let mut rnd = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % n
        };
        let mut dom = parse_html("<html><head></head><body></body></html>");
        let body = dom.find_tag(DOCUMENT, "body").unwrap();
        let mut all = vec![body];
        for _ in 0..60 {
            let n = if rnd(4) == 0 { dom.create_text("t") } else { dom.create_element("div") };
            all.push(n);
        }
        let mut st = compute_styles(&dom, &set);
        dom.log = Default::default();
        let mut partly = 0;
        for step in 0..6000 {
            for _ in 0..1 + rnd(3) {
                let n = all[1 + rnd(all.len() - 1)];
                let p = all[rnd(all.len())];
                let classes = |r: &mut dyn FnMut(usize) -> usize| ["a", "b", "c", "d"].into_iter().filter(|_| r(3) == 0).collect::<Vec<_>>().join(" ");
                match rnd(12) {
                    0..4 if dom.el(p).is_some() && !dom.contains(n, p) => {
                        let kids = dom.children(p).to_vec();
                        let at = kids.get(rnd(kids.len() + 1)).copied().filter(|&k| k != n);
                        dom.insert_before(p, n, at);
                    }
                    4 => dom.detach(n),
                    5..8 => dom.set_attr(n, "class", &classes(&mut rnd)),
                    8 => dom.set_attr(n, "id", ["x", "y", "z"][rnd(3)]),
                    9 => dom.set_attr(n, "k", ["1", "2"][rnd(2)]),
                    10 => if rnd(2) == 0 { dom.set_attr(n, "style", ["color:red", "margin:0", "display:none"][rnd(3)]) } else { dom.remove_attr(n, ["style", "id", "k", "class"][rnd(4)]) },
                    _ => if rnd(2) == 0 { dom.set_hovered(Some(n).filter(|&n| dom.is_connected(n))) } else { dom.set_focused(Some(n).filter(|&n| dom.is_connected(n))) },
                }
            }
            let log = std::mem::take(&mut dom.log);
            let full = compute_styles(&dom, &set);
            if restyle(&dom, &set, &mut st, &log) { partly += 1 } else { st = compute_styles(&dom, &set) }
            for n in 0..dom.nodes.len() as NodeId {
                if st.get(n) != full.get(n) {
                    let f = |s: &Styles| s.get(n).map(|s| format!("{s:#?}")).unwrap_or_default();
                    let (a, b) = (f(&st), f(&full));
                    a.lines().zip(b.lines()).filter(|(a, b)| a != b).for_each(|(a, b)| eprintln!("got {a} want {b}"));
                    let path: Vec<String> = std::iter::successors(Some(n), |x| dom.parent(*x)).map(|x| format!("{x}.{}{:?}", dom.attr(x, "class").unwrap_or(""), dom.children(x))).collect();
                    eprintln!("{}", path.join(" < "));
                }
                assert!(st.get(n) == full.get(n) && st.before.get(&n) == full.before.get(&n), "step {step}, node {n}: {log:?}\n{}", dom.inner_html(DOCUMENT));
            }
        }
        assert!(partly > 5000);
    }
}

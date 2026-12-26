use std::collections::HashMap;

use crate::css::{
    AttrOp, Color, Combinator, CompoundSelector, Declaration, PseudoClass, PseudoElement, Selector,
    Specificity, Stylesheet, parse_color, parse_inline_declarations, parse_length,
    parse_stylesheet_for_width,
};
use crate::dom::{ElementData, Node, NodeKind};

pub const USER_AGENT_CSS: &str = r#"
html, body { display: block; margin: 0; padding: 0; color: #1f2937; font-size: 16px; line-height: 1.5; }
body { margin: 16px; }
head, title, meta, link, style, script, noscript, template, [hidden] { display: none !important; }
svg, canvas, video, iframe { display: inline-block; }
div, section, article, main, header, footer, nav, aside, figure, figcaption, form, fieldset, details, summary, dl, dt, dd, address, dialog { display: block; }
center { display: block; text-align: center; }
table, tbody, thead, tfoot, caption { display: block; }
h1 { display: block; font-size: 32px; font-weight: bold; margin: 18px 0 12px 0; line-height: 1.25; }
h2 { display: block; font-size: 24px; font-weight: bold; margin: 16px 0 10px 0; line-height: 1.3; }
h3 { display: block; font-size: 19px; font-weight: bold; margin: 14px 0 8px 0; line-height: 1.35; }
h4 { display: block; font-size: 16px; font-weight: bold; margin: 12px 0 6px 0; }
p { display: block; margin: 0 0 12px 0; }
a { display: inline; color: #2563eb; text-decoration: underline; }
strong, b { display: inline; font-weight: bold; }
em, i { display: inline; font-style: italic; }
code, pre, kbd { font-family: monospace; }
code { display: inline; background-color: #f3f4f6; padding: 1px 4px; border-radius: 4px; font-size: 14px; }
pre { display: block; background-color: #111827; color: #e5e7eb; padding: 12px 14px; margin: 10px 0; border-radius: 6px; font-size: 13px; }
blockquote { display: block; margin: 12px 0; padding: 8px 16px; border-left: 4px solid #d1d5db; color: #4b5563; }
ul, ol { display: block; margin: 8px 0 12px 0; padding-left: 26px; }
li { display: block; margin: 4px 0; }
hr { display: block; height: 1px; background-color: #e5e7eb; margin: 16px 0; }
table { display: block; margin: 10px 0; }
tr { display: flex; }
td, th { display: block; padding: 4px 8px; }
th { font-weight: bold; }
button, input, select { display: inline-block; padding: 6px 12px; border: 1px solid #d1d5db; border-radius: 6px; background-color: #f9fafb; font-size: 14px; }
img { display: inline-block; }
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    InlineBlock,
    Flex,
    Grid,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridTrack {
    Fr(f32),
    Px(f32),
    AutoFill(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustifyContent {
    FlexStart,
    Center,
    FlexEnd,
    SpaceBetween,
    SpaceAround,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignItems {
    Stretch,
    FlexStart,
    Center,
    FlexEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

#[derive(Debug, Clone, Copy)]
pub struct BoxShadow {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
    pub color: Color,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct EdgeSizes {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

#[derive(Debug, Clone)]
pub struct ComputedStyle {
    pub display: Display,
    pub color: Color,
    pub background: Color,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub monospace: bool,
    pub underline: bool,
    pub text_align: TextAlign,
    pub line_height: f32,
    pub margin: EdgeSizes,
    pub margin_left_auto: bool,
    pub margin_right_auto: bool,
    pub padding: EdgeSizes,
    pub border_width: EdgeSizes,
    pub border_color: Color,
    pub border_radius: f32,
    pub width: Option<f32>,
    pub width_percent: Option<f32>,
    pub width_calc_px: f32,
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub height: Option<f32>,
    pub min_height: Option<f32>,
    pub max_height: Option<f32>,
    pub box_sizing_border_box: bool,
    pub opacity: f32,
    pub visibility_hidden: bool,
    pub text_transform: TextTransform,
    pub white_space_nowrap: bool,
    pub text_overflow_ellipsis: bool,
    pub translate_x: f32,
    pub translate_y: f32,
    pub before_content: Option<String>,
    pub after_content: Option<String>,
    pub flex_direction: FlexDirection,
    pub flex_wrap: bool,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub flex_grow: f32,
    pub gap: f32,
    pub background_gradient: Option<(Color, Color)>,
    pub background_image_url: Option<String>,
    pub box_shadow: Option<BoxShadow>,
    pub position: Position,
    pub top: Option<f32>,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub left: Option<f32>,
    pub z_index: i32,
    pub overflow: Overflow,
    pub grid_columns: Vec<GridTrack>,
    pub aspect_ratio: Option<f32>,
    pub max_width_percent: Option<f32>,
    /// Inherited CSS custom properties (`--foo: bar`).
    pub custom_props: HashMap<String, String>,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            display: Display::Inline,
            color: Color::rgb(31, 41, 55),
            background: Color::TRANSPARENT,
            font_size: 16.0,
            bold: false,
            italic: false,
            monospace: false,
            underline: false,
            text_align: TextAlign::Left,
            line_height: 1.5,
            margin: EdgeSizes::default(),
            margin_left_auto: false,
            margin_right_auto: false,
            padding: EdgeSizes::default(),
            border_width: EdgeSizes::default(),
            border_color: Color::TRANSPARENT,
            border_radius: 0.0,
            width: None,
            width_percent: None,
            width_calc_px: 0.0,
            min_width: None,
            max_width: None,
            height: None,
            min_height: None,
            max_height: None,
            box_sizing_border_box: false,
            opacity: 1.0,
            visibility_hidden: false,
            text_transform: TextTransform::None,
            white_space_nowrap: false,
            text_overflow_ellipsis: false,
            translate_x: 0.0,
            translate_y: 0.0,
            before_content: None,
            after_content: None,
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            flex_grow: 0.0,
            gap: 0.0,
            background_gradient: None,
            background_image_url: None,
            box_shadow: None,
            position: Position::Static,
            top: None,
            right: None,
            bottom: None,
            left: None,
            z_index: 0,
            overflow: Overflow::Visible,
            grid_columns: Vec::new(),
            aspect_ratio: None,
            max_width_percent: None,
            custom_props: HashMap::new(),
        }
    }
}

impl ComputedStyle {
    fn inherit_from(parent: &ComputedStyle) -> Self {
        Self {
            color: parent.color,
            font_size: parent.font_size,
            bold: parent.bold,
            italic: parent.italic,
            monospace: parent.monospace,
            underline: parent.underline,
            text_align: parent.text_align,
            line_height: parent.line_height,
            text_transform: parent.text_transform,
            visibility_hidden: parent.visibility_hidden,
            custom_props: parent.custom_props.clone(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
pub struct StyledNode<'a> {
    pub node: &'a Node,
    pub style: ComputedStyle,
    pub children: Vec<StyledNode<'a>>,
    pub link_href: Option<String>,
}

pub fn build_style_tree<'a>(root: &'a Node, author_css: &[String]) -> StyledNode<'a> {
    build_style_tree_for_width(root, author_css, 1280.0)
}

pub fn build_style_tree_for_width<'a>(
    root: &'a Node,
    author_css: &[String],
    viewport_w: f32,
) -> StyledNode<'a> {
    let ua_sheet = parse_stylesheet_for_width(USER_AGENT_CSS, viewport_w);
    let mut sheets = vec![ua_sheet];
    for css in author_css {
        sheets.push(parse_stylesheet_for_width(css, viewport_w));
    }

    let default_root = ComputedStyle {
        display: Display::Block,
        ..ComputedStyle::default()
    };
    let mut ancestors = Vec::new();
    style_node(root, &sheets, &default_root, None, &mut ancestors, 0, 1, &[])
}

fn style_node<'a>(
    node: &'a Node,
    sheets: &[Stylesheet],
    parent_style: &ComputedStyle,
    inherited_link: Option<String>,
    ancestors: &mut Vec<&'a ElementData>,
    el_idx: usize,
    el_total: usize,
    prev_siblings: &[&'a ElementData],
) -> StyledNode<'a> {
    match &node.kind {
        NodeKind::Document => {
            let elem_count = node.children.iter().filter(|c| c.as_element().is_some()).count().max(1);
            let mut prev: Vec<&'a ElementData> = Vec::new();
            let mut children = Vec::with_capacity(node.children.len());
            let mut idx = 0usize;
            for c in &node.children {
                let s = style_node(c, sheets, parent_style, None, ancestors, idx, elem_count, &prev);
                if let Some(el) = c.as_element() {
                    prev.push(el);
                    idx += 1;
                }
                children.push(s);
            }
            StyledNode {
                node,
                style: parent_style.clone(),
                children,
                link_href: None,
            }
        }
        NodeKind::Text(_) => StyledNode {
            node,
            style: ComputedStyle::inherit_from(parent_style),
            children: Vec::new(),
            link_href: inherited_link,
        },
        NodeKind::Element(el) => {
            let mut style = ComputedStyle::inherit_from(parent_style);
            let mut matched: Vec<(bool, usize, Specificity, usize, &Declaration)> = Vec::new();
            let mut order = 0usize;
            let is_empty = node.children.is_empty();

            for (sheet_idx, sheet) in sheets.iter().enumerate() {
                for rule in &sheet.rules {
                    for sel in &rule.selectors {
                        if matches_selector(sel, el, ancestors, el_idx, el_total, is_empty, prev_siblings) {
                            match sel.pseudo {
                                PseudoElement::None => {
                                    let spec = sel.specificity();
                                    for decl in &rule.declarations {
                                        order += 1;
                                        matched.push((decl.important, sheet_idx, spec, order, decl));
                                    }
                                }
                                PseudoElement::Before => {
                                    for decl in &rule.declarations {
                                        if decl.name == "content" {
                                            if let Some(txt) = parse_css_content(&decl.value) {
                                                style.before_content = Some(txt);
                                            }
                                        }
                                    }
                                }
                                PseudoElement::After => {
                                    for decl in &rule.declarations {
                                        if decl.name == "content" {
                                            if let Some(txt) = parse_css_content(&decl.value) {
                                                style.after_content = Some(txt);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            matched.sort_by_key(|(imp, sheet_idx, spec, ord, _)| (*imp, *sheet_idx, *spec, *ord));
            // Pass 1: apply custom properties (`--*`) so `var()` can resolve them on the same element
            for (_, _, _, _, decl) in &matched {
                if decl.name.starts_with("--") {
                    style
                        .custom_props
                        .insert(decl.name.clone(), decl.value.trim().to_string());
                }
            }
            let inline_decls = el
                .attr("style")
                .map(parse_inline_declarations)
                .unwrap_or_default();
            for decl in &inline_decls {
                if decl.name.starts_with("--") {
                    style
                        .custom_props
                        .insert(decl.name.clone(), decl.value.trim().to_string());
                }
            }
            // Pass 2: apply regular declarations with `var()` substitution
            for (_, _, _, _, decl) in matched {
                if !decl.name.starts_with("--") {
                    apply_declaration(&mut style, decl, parent_style.font_size);
                }
            }
            for decl in &inline_decls {
                if !decl.name.starts_with("--") {
                    apply_declaration(&mut style, decl, parent_style.font_size);
                }
            }

            let link_href = if el.tag == "a" {
                el.attr("href").map(|s| s.to_string()).or(inherited_link)
            } else {
                inherited_link
            };

            let mut children = Vec::new();
            if style.display != Display::None {
                ancestors.push(el);
                let elem_count = node.children.iter().filter(|c| c.as_element().is_some()).count().max(1);
                let mut prev: Vec<&'a ElementData> = Vec::new();
                let mut idx = 0usize;
                for c in &node.children {
                    children.push(style_node(
                        c,
                        sheets,
                        &style,
                        link_href.clone(),
                        ancestors,
                        idx,
                        elem_count,
                        &prev,
                    ));
                    if let Some(cel) = c.as_element() {
                        prev.push(cel);
                        idx += 1;
                    }
                }
                ancestors.pop();
            }

            StyledNode {
                node,
                style,
                children,
                link_href,
            }
        }
    }
}

fn matches_selector(
    sel: &Selector,
    el: &ElementData,
    ancestors: &[&ElementData],
    el_idx: usize,
    el_total: usize,
    is_empty: bool,
    prev_siblings: &[&ElementData],
) -> bool {
    if sel.parts.is_empty() {
        return false;
    }
    let last_idx = sel.parts.len() - 1;
    if !matches_compound(&sel.parts[last_idx].1, el, el_idx, el_total, is_empty) {
        return false;
    }
    match_chain(&sel.parts[..=last_idx], last_idx, ancestors, prev_siblings)
}

fn match_chain(
    parts: &[(Combinator, CompoundSelector)],
    part_idx: usize,
    ancestors: &[&ElementData],
    prev_siblings: &[&ElementData],
) -> bool {
    if part_idx == 0 {
        return true;
    }
    let combinator = parts[part_idx].0;
    let prev = &parts[part_idx - 1].1;
    match combinator {
        Combinator::Child => {
            if let Some(&parent) = ancestors.last() {
                matches_compound(prev, parent, 0, 1, false)
                    && match_chain(parts, part_idx - 1, &ancestors[..ancestors.len() - 1], &[])
            } else {
                false
            }
        }
        Combinator::Descendant => {
            for i in (0..ancestors.len()).rev() {
                if matches_compound(prev, ancestors[i], 0, 1, false)
                    && match_chain(parts, part_idx - 1, &ancestors[..i], &[])
                {
                    return true;
                }
            }
            false
        }
        Combinator::AdjacentSibling => {
            if let Some(&sib) = prev_siblings.last() {
                matches_compound(prev, sib, prev_siblings.len().saturating_sub(1), prev_siblings.len() + 1, false)
                    && match_chain(
                        parts,
                        part_idx - 1,
                        ancestors,
                        &prev_siblings[..prev_siblings.len() - 1],
                    )
            } else {
                false
            }
        }
        Combinator::GeneralSibling => {
            for i in (0..prev_siblings.len()).rev() {
                if matches_compound(prev, prev_siblings[i], i, prev_siblings.len() + 1, false)
                    && match_chain(parts, part_idx - 1, ancestors, &prev_siblings[..i])
                {
                    return true;
                }
            }
            false
        }
        Combinator::None => true,
    }
}

fn matches_compound(
    sel: &CompoundSelector,
    el: &ElementData,
    el_idx: usize,
    el_total: usize,
    is_empty: bool,
) -> bool {
    if sel.is_root && el.tag != "html" {
        return false;
    }
    if let Some(tag) = &sel.tag {
        if el.tag != *tag {
            return false;
        }
    }
    if let Some(id) = &sel.id {
        if el.id() != Some(id.as_str()) {
            return false;
        }
    }
    if !sel.classes.is_empty() {
        let el_classes = el.classes();
        for cls in &sel.classes {
            if !el_classes.iter().any(|c| *c == cls.as_str()) {
                return false;
            }
        }
    }
    for attr in &sel.attrs {
        let Some(actual) = el.attr(&attr.name) else {
            return false;
        };
        let ok = match attr.op {
            AttrOp::Exists => true,
            AttrOp::Equals => actual == attr.value,
            AttrOp::Prefix => actual.starts_with(&attr.value),
            AttrOp::Suffix => actual.ends_with(&attr.value),
            AttrOp::Contains => actual.contains(&attr.value),
        };
        if !ok {
            return false;
        }
    }
    for pc in &sel.pseudos {
        let ok = match pc {
            PseudoClass::FirstChild => el_idx == 0,
            PseudoClass::LastChild => el_idx + 1 >= el_total,
            PseudoClass::Empty => is_empty,
            PseudoClass::NthChild(a, b) => {
                let pos = (el_idx + 1) as i32;
                if *a == 0 {
                    pos == *b
                } else {
                    let diff = pos - *b;
                    diff % *a == 0 && (diff / *a) >= 0
                }
            }
            PseudoClass::Not(sub) => !matches_compound(sub, el, el_idx, el_total, is_empty),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn resolve_css_vars(raw: &str, props: &HashMap<String, String>, depth: u8) -> String {
    if depth > 6 || !raw.contains("var(") {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(idx) = rest.find("var(") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 4..];
        // Find matching ')'
        let mut paren = 1usize;
        let mut end = after.len();
        for (i, ch) in after.char_indices() {
            match ch {
                '(' => paren += 1,
                ')' => {
                    paren -= 1;
                    if paren == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let inner = &after[..end];
        let (var_name, fallback) = match inner.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inner.trim(), None),
        };
        if let Some(val) = props.get(var_name) {
            out.push_str(&resolve_css_vars(val, props, depth + 1));
        } else if let Some(fb) = fallback {
            out.push_str(&resolve_css_vars(fb, props, depth + 1));
        }
        rest = if end < after.len() {
            &after[end + 1..]
        } else {
            ""
        };
    }
    out.push_str(rest);
    out
}

/// Evaluates linear CSS `calc(...)` expressions into `(percent, px)` — supports
/// `+`, `-`, `*`, `/`, parentheses, `%`, `px`/`em`/`rem`/`vw`/`vh`, and plain numbers
/// (e.g. `calc(100% / 4 - 16px)`, `calc((100% - 48px) / 3)`).
fn eval_calc_expr(expr: &str, base_font_px: f32) -> Option<(f32, f32)> {
    let mut s = expr.trim();
    while s.starts_with('(') && s.ends_with(')') {
        let mut depth = 0i32;
        let mut wraps = true;
        for (i, ch) in s.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i + 1 < s.len() {
                        wraps = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps {
            s = s[1..s.len() - 1].trim();
        } else {
            break;
        }
    }
    // Split on top-level '+' or '-' (rightmost for left-associativity)
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut add_split: Option<(usize, u8)> = None;
    let mut mul_split: Option<(usize, u8)> = None;
    for i in 0..bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'+' | b'-' if depth == 0 && i > 0 => {
                // Require whitespace around + / - (CSS calc spec) so negative numbers aren't split
                if bytes[i - 1].is_ascii_whitespace()
                    && i + 1 < bytes.len()
                    && bytes[i + 1].is_ascii_whitespace()
                {
                    add_split = Some((i, bytes[i]));
                }
            }
            b'*' | b'/' if depth == 0 && i > 0 => {
                mul_split = Some((i, bytes[i]));
            }
            _ => {}
        }
    }
    if let Some((idx, op)) = add_split {
        let (lp, lx) = eval_calc_expr(&s[..idx], base_font_px)?;
        let (rp, rx) = eval_calc_expr(&s[idx + 1..], base_font_px)?;
        return Some(if op == b'+' {
            (lp + rp, lx + rx)
        } else {
            (lp - rp, lx - rx)
        });
    }
    if let Some((idx, op)) = mul_split {
        let (lp, lx) = eval_calc_expr(&s[..idx], base_font_px)?;
        let (rp, rx) = eval_calc_expr(&s[idx + 1..], base_font_px)?;
        return if op == b'*' {
            if rp == 0.0 {
                Some((lp * rx, lx * rx))
            } else if lp == 0.0 {
                Some((rp * lx, rx * lx))
            } else {
                None
            }
        } else if rp == 0.0 && rx.abs() > 1e-6 {
            Some((lp / rx, lx / rx))
        } else {
            None
        };
    }
    if let Some(pct) = s.strip_suffix('%') {
        if let Ok(p) = pct.trim().parse::<f32>() {
            return Some((p, 0.0));
        }
    }
    if let Some(px) = parse_length(s, base_font_px) {
        return Some((0.0, px));
    }
    if let Ok(n) = s.parse::<f32>() {
        return Some((0.0, n));
    }
    None
}

fn parse_percent_or_calc(raw: &str, base_font_px: f32) -> Option<(f32, f32)> {
    let s = raw.trim();
    if let Some(pct) = s.strip_suffix('%') {
        if let Ok(p) = pct.trim().parse::<f32>() {
            return Some((p, 0.0));
        }
    }
    if let Some(inner) = s
        .strip_prefix("calc(")
        .and_then(|v| v.strip_suffix(')'))
    {
        if let Some((p, px)) = eval_calc_expr(inner, base_font_px) {
            if p != 0.0 {
                return Some((p, px));
            }
        }
    }
    None
}

fn parse_length_or_calc(raw: &str, base_font_px: f32) -> Option<f32> {
    let s = raw.trim();
    if let Some(inner) = s
        .strip_prefix("calc(")
        .and_then(|v| v.strip_suffix(')'))
    {
        let tokens: Vec<&str> = inner.split_whitespace().collect();
        if tokens.len() == 3 {
            let a = parse_length(tokens[0], base_font_px)?;
            let b = parse_length(tokens[2], base_font_px)?;
            return match tokens[1] {
                "+" => Some(a + b),
                "-" => Some(a - b),
                "*" => Some(a * b),
                "/" if b != 0.0 => Some(a / b),
                _ => None,
            };
        }
    }
    parse_length(s, base_font_px)
}

fn apply_declaration(style: &mut ComputedStyle, decl: &Declaration, parent_font: f32) {
    let resolved = resolve_css_vars(decl.value.trim(), &style.custom_props, 0);
    let val = resolved.trim();
    match decl.name.as_str() {
        "display" => {
            style.display = match val.to_ascii_lowercase().as_str() {
                "block" | "list-item" | "table" | "table-cell" | "table-row-group"
                | "table-header-group" | "table-footer-group" | "flow-root" => Display::Block,
                "table-row" => Display::Flex,
                "inline" => Display::Inline,
                "inline-block" | "inline-flex" => Display::InlineBlock,
                "flex" => Display::Flex,
                "grid" | "inline-grid" => Display::Grid,
                "none" => Display::None,
                _ => style.display,
            };
        }
        "color" => {
            if let Some(c) = parse_color(val) {
                style.color = c;
            }
        }
        "background-color" | "background" | "background-image" => {
            if let Some(u) = parse_css_url(val) {
                style.background_image_url = Some(u);
            }
            if let Some(grad) = parse_linear_gradient(val) {
                style.background_gradient = Some(grad);
                style.background = grad.0;
            } else if let Some(c) = parse_color(val) {
                style.background = c;
            } else {
                for tok in val.split_whitespace() {
                    if let Some(c) = parse_color(tok) {
                        style.background = c;
                        break;
                    }
                }
            }
        }
        "box-shadow" => {
            if val.eq_ignore_ascii_case("none") {
                style.box_shadow = None;
            } else if let Some(sh) = parse_box_shadow(val, style.font_size) {
                style.box_shadow = Some(sh);
            }
        }
        "box-sizing" => {
            style.box_sizing_border_box = val.eq_ignore_ascii_case("border-box");
        }
        "opacity" => {
            if let Ok(op) = val.parse::<f32>() {
                style.opacity = op.clamp(0.0, 1.0);
            }
        }
        "visibility" => {
            style.visibility_hidden =
                val.eq_ignore_ascii_case("hidden") || val.eq_ignore_ascii_case("collapse");
        }
        "text-transform" => {
            style.text_transform = match val.to_ascii_lowercase().as_str() {
                "uppercase" => TextTransform::Uppercase,
                "lowercase" => TextTransform::Lowercase,
                "capitalize" => TextTransform::Capitalize,
                _ => TextTransform::None,
            };
        }
        "white-space" => {
            style.white_space_nowrap = val.to_ascii_lowercase().contains("nowrap");
        }
        "text-overflow" => {
            style.text_overflow_ellipsis = val.eq_ignore_ascii_case("ellipsis");
        }
        "transform" => {
            let (tx, ty) = parse_transform_translate(val, style.font_size);
            style.translate_x = tx;
            style.translate_y = ty;
        }
        "font-size" => {
            let lower = val.to_ascii_lowercase();
            if let Some(pct) = lower.strip_suffix('%') {
                if let Ok(p) = pct.trim().parse::<f32>() {
                    style.font_size = (parent_font * p / 100.0).clamp(8.0, 96.0);
                }
            } else if let Some(px) = parse_length_or_calc(&lower, parent_font) {
                style.font_size = px.clamp(8.0, 96.0);
            }
        }
        "font-weight" => {
            let lower = val.to_ascii_lowercase();
            style.bold = lower == "bold"
                || lower == "bolder"
                || lower.parse::<u32>().is_ok_and(|w| w >= 600);
        }
        "font-style" => {
            style.italic = val.eq_ignore_ascii_case("italic") || val.eq_ignore_ascii_case("oblique");
        }
        "font-family" => {
            style.monospace = val.to_ascii_lowercase().contains("mono")
                || val.to_ascii_lowercase().contains("consolas")
                || val.to_ascii_lowercase().contains("courier");
        }
        "text-decoration" => {
            let lower = val.to_ascii_lowercase();
            if lower.contains("none") {
                style.underline = false;
            } else if lower.contains("underline") {
                style.underline = true;
            }
        }
        "text-align" => {
            style.text_align = match val.to_ascii_lowercase().as_str() {
                "center" => TextAlign::Center,
                "right" => TextAlign::Right,
                _ => TextAlign::Left,
            };
        }
        "line-height" => {
            if let Ok(n) = val.parse::<f32>() {
                style.line_height = n.clamp(1.0, 3.0);
            } else if let Some(px) = parse_length(val, style.font_size) {
                style.line_height = (px / style.font_size.max(8.0)).clamp(1.0, 3.0);
            }
        }
        "margin" => apply_edge_shorthand(
            val,
            style.font_size,
            &mut style.margin,
            Some((&mut style.margin_left_auto, &mut style.margin_right_auto)),
        ),
        "margin-top" => {
            if let Some(v) = parse_length(val, style.font_size) {
                style.margin.top = v;
            }
        }
        "margin-right" => {
            if val.eq_ignore_ascii_case("auto") {
                style.margin_right_auto = true;
            } else if let Some(v) = parse_length(val, style.font_size) {
                style.margin.right = v;
                style.margin_right_auto = false;
            }
        }
        "margin-bottom" => {
            if let Some(v) = parse_length(val, style.font_size) {
                style.margin.bottom = v;
            }
        }
        "margin-left" => {
            if val.eq_ignore_ascii_case("auto") {
                style.margin_left_auto = true;
            } else if let Some(v) = parse_length(val, style.font_size) {
                style.margin.left = v;
                style.margin_left_auto = false;
            }
        }
        "padding" => apply_edge_shorthand(val, style.font_size, &mut style.padding, None),
        "padding-top" => {
            if let Some(v) = parse_length(val, style.font_size) {
                style.padding.top = v;
            }
        }
        "padding-right" => {
            if let Some(v) = parse_length(val, style.font_size) {
                style.padding.right = v;
            }
        }
        "padding-bottom" => {
            if let Some(v) = parse_length(val, style.font_size) {
                style.padding.bottom = v;
            }
        }
        "padding-left" => {
            if let Some(v) = parse_length(val, style.font_size) {
                style.padding.left = v;
            }
        }
        "border" => {
            if val.eq_ignore_ascii_case("none") || val == "0" {
                style.border_width = EdgeSizes::default();
            } else {
                for tok in val.split_whitespace() {
                    if let Some(w) = parse_length(tok, style.font_size) {
                        style.border_width = EdgeSizes {
                            top: w,
                            right: w,
                            bottom: w,
                            left: w,
                        };
                    } else if let Some(c) = parse_color(tok) {
                        style.border_color = c;
                    }
                }
            }
        }
        "border-top" => {
            for tok in val.split_whitespace() {
                if let Some(w) = parse_length(tok, style.font_size) {
                    style.border_width.top = w;
                } else if let Some(c) = parse_color(tok) {
                    style.border_color = c;
                }
            }
        }
        "border-right" => {
            for tok in val.split_whitespace() {
                if let Some(w) = parse_length(tok, style.font_size) {
                    style.border_width.right = w;
                } else if let Some(c) = parse_color(tok) {
                    style.border_color = c;
                }
            }
        }
        "border-left" => {
            for tok in val.split_whitespace() {
                if let Some(w) = parse_length(tok, style.font_size) {
                    style.border_width.left = w;
                } else if let Some(c) = parse_color(tok) {
                    style.border_color = c;
                }
            }
        }
        "border-bottom" => {
            for tok in val.split_whitespace() {
                if let Some(w) = parse_length(tok, style.font_size) {
                    style.border_width.bottom = w;
                } else if let Some(c) = parse_color(tok) {
                    style.border_color = c;
                }
            }
        }
        "border-color" => {
            if let Some(c) = parse_color(val) {
                style.border_color = c;
            }
        }
        "border-radius" => {
            if let Some(r) = parse_length(val.split_whitespace().next().unwrap_or(""), style.font_size)
            {
                style.border_radius = r.max(0.0);
            }
        }
        "width" | "flex-basis" => {
            if let Some((pct, px_off)) = parse_percent_or_calc(val, style.font_size) {
                style.width_percent = Some(pct.clamp(0.0, 100.0));
                style.width_calc_px = px_off;
                style.width = None;
            } else if let Some(px) = parse_length_or_calc(val, style.font_size) {
                style.width = Some(px.max(0.0));
                style.width_percent = None;
                style.width_calc_px = 0.0;
            }
        }
        "min-width" => {
            if let Some(px) = parse_length_or_calc(val, style.font_size) {
                style.min_width = Some(px.max(0.0));
            }
        }
        "max-width" => {
            if let Some((pct, _)) = parse_percent_or_calc(val, style.font_size) {
                style.max_width_percent = Some(pct.clamp(0.0, 100.0));
                style.max_width = None;
            } else if let Some(px) = parse_length_or_calc(val, style.font_size) {
                style.max_width = Some(px.max(0.0));
                style.max_width_percent = None;
            }
        }
        "aspect-ratio" => {
            let t = val.trim();
            if let Some((w_s, h_s)) = t.split_once('/') {
                if let (Ok(w), Ok(h)) = (w_s.trim().parse::<f32>(), h_s.trim().parse::<f32>()) {
                    if w > 0.0 && h > 0.0 {
                        style.aspect_ratio = Some((w / h).clamp(0.1, 20.0));
                    }
                }
            } else if let Ok(r) = t.parse::<f32>() {
                if r > 0.0 {
                    style.aspect_ratio = Some(r.clamp(0.1, 20.0));
                }
            }
        }
        "height" => {
            if let Some(px) = parse_length_or_calc(val, style.font_size) {
                style.height = Some(px.max(0.0));
            }
        }
        "min-height" => {
            if let Some(px) = parse_length_or_calc(val, style.font_size) {
                style.min_height = Some(px.max(0.0));
            }
        }
        "max-height" => {
            if let Some(px) = parse_length_or_calc(val, style.font_size) {
                style.max_height = Some(px.max(0.0));
            }
        }
        "flex-direction" => {
            style.flex_direction = if val.to_ascii_lowercase().starts_with("column") {
                FlexDirection::Column
            } else {
                FlexDirection::Row
            };
        }
        "flex-wrap" => {
            style.flex_wrap = val.to_ascii_lowercase().starts_with("wrap");
        }
        "justify-content" => {
            style.justify_content = match val.to_ascii_lowercase().as_str() {
                "center" => JustifyContent::Center,
                "flex-end" | "end" | "right" => JustifyContent::FlexEnd,
                "space-between" => JustifyContent::SpaceBetween,
                "space-around" | "space-evenly" => JustifyContent::SpaceAround,
                _ => JustifyContent::FlexStart,
            };
        }
        "align-items" => {
            style.align_items = match val.to_ascii_lowercase().as_str() {
                "center" => AlignItems::Center,
                "flex-start" | "start" => AlignItems::FlexStart,
                "flex-end" | "end" => AlignItems::FlexEnd,
                _ => AlignItems::Stretch,
            };
        }
        "flex-grow" => {
            if let Ok(g) = val.parse::<f32>() {
                style.flex_grow = g.max(0.0);
            }
        }
        "flex" => {
            let parts: Vec<&str> = val.split_whitespace().collect();
            if let Some(first) = parts.first() {
                if let Ok(g) = first.parse::<f32>() {
                    style.flex_grow = g.max(0.0);
                }
            }
            if let Some(basis) = parts.get(2) {
                if let Some((pct, px_off)) = parse_percent_or_calc(basis, style.font_size) {
                    style.width_percent = Some(pct.clamp(0.0, 100.0));
                    style.width_calc_px = px_off;
                    style.width = None;
                } else if let Some(px) = parse_length_or_calc(basis, style.font_size) {
                    if px > 0.0 {
                        style.width = Some(px);
                        style.width_percent = None;
                    }
                }
            }
        }
        "gap" | "grid-gap" | "column-gap" | "row-gap" => {
            if let Some(g) =
                parse_length_or_calc(val.split_whitespace().next().unwrap_or(""), style.font_size)
            {
                style.gap = g.max(0.0);
            }
        }
        "position" => {
            style.position = match val.to_ascii_lowercase().as_str() {
                "relative" => Position::Relative,
                "absolute" => Position::Absolute,
                "fixed" | "sticky" => Position::Fixed,
                _ => Position::Static,
            };
        }
        "top" => {
            if let Some(v) = parse_length_or_calc(val, style.font_size) {
                style.top = Some(v);
            }
        }
        "right" => {
            if let Some(v) = parse_length_or_calc(val, style.font_size) {
                style.right = Some(v);
            }
        }
        "bottom" => {
            if let Some(v) = parse_length_or_calc(val, style.font_size) {
                style.bottom = Some(v);
            }
        }
        "left" => {
            if let Some(v) = parse_length_or_calc(val, style.font_size) {
                style.left = Some(v);
            }
        }
        "z-index" => {
            if let Ok(z) = val.parse::<i32>() {
                style.z_index = z;
            }
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            let lower = val.to_ascii_lowercase();
            if lower.contains("hidden") || lower.contains("clip") {
                style.overflow = Overflow::Hidden;
            } else if lower.contains("visible") {
                style.overflow = Overflow::Visible;
            }
        }
        "grid-template-columns" => {
            style.grid_columns = parse_grid_tracks(val, style.font_size);
        }
        _ => {}
    }
}

fn parse_css_content(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("normal") {
        return None;
    }
    if (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
        || (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2)
    {
        let inner = &t[1..t.len() - 1];
        if inner.is_empty() {
            return None;
        }
        return Some(inner.to_string());
    }
    None
}

fn parse_transform_translate(raw: &str, font_size: f32) -> (f32, f32) {
    let lower = raw.to_ascii_lowercase();
    let mut tx = 0.0f32;
    let mut ty = 0.0f32;
    if let Some(idx) = lower.find("translate(") {
        if let Some(end) = lower[idx + 10..].find(')') {
            let inner = &lower[idx + 10..idx + 10 + end];
            let mut parts = inner.split(',');
            if let Some(px) = parts.next().and_then(|s| parse_length(s.trim(), font_size)) {
                tx = px;
            }
            if let Some(py) = parts.next().and_then(|s| parse_length(s.trim(), font_size)) {
                ty = py;
            }
        }
    }
    if let Some(idx) = lower.find("translatex(") {
        if let Some(end) = lower[idx + 11..].find(')') {
            if let Some(px) = parse_length(lower[idx + 11..idx + 11 + end].trim(), font_size) {
                tx = px;
            }
        }
    }
    if let Some(idx) = lower.find("translatey(") {
        if let Some(end) = lower[idx + 11..].find(')') {
            if let Some(py) = parse_length(lower[idx + 11..idx + 11 + end].trim(), font_size) {
                ty = py;
            }
        }
    }
    (tx, ty)
}

fn parse_css_url(val: &str) -> Option<String> {
    let lower = val.to_ascii_lowercase();
    let idx = lower.find("url(")?;
    let rest = &val[idx + 4..];
    let end = rest.find(')')?;
    let u = rest[..end].trim().trim_matches('"').trim_matches('\'').trim();
    if u.is_empty() {
        None
    } else {
        Some(u.to_string())
    }
}

fn parse_linear_gradient(val: &str) -> Option<(Color, Color)> {
    let lower = val.to_ascii_lowercase();
    let idx = lower.find("linear-gradient(")?;
    let inner = &val[idx + 16..];
    let end = inner.rfind(')')?;
    let mut colors = Vec::new();
    for part in split_top_level_commas(&inner[..end]) {
        let p = part.trim();
        if let Some(c) = parse_color(p) {
            colors.push(c);
        } else {
            for tok in p.split_whitespace() {
                if let Some(c) = parse_color(tok) {
                    colors.push(c);
                    break;
                }
            }
        }
    }
    if colors.len() >= 2 {
        Some((colors[0], *colors.last().unwrap()))
    } else {
        None
    }
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

fn parse_box_shadow(val: &str, font_size: f32) -> Option<BoxShadow> {
    let mut lengths = Vec::new();
    let mut color = Color::rgba(0, 0, 0, 50);
    // Extract rgba(...) / rgb(...) if present first
    let mut rest = val.to_string();
    for prefix in ["rgba(", "rgb(", "hsla(", "hsl("] {
        if let Some(i) = rest.to_ascii_lowercase().find(prefix) {
            if let Some(end_rel) = rest[i..].find(')') {
                let col_str = &rest[i..=i + end_rel];
                if let Some(c) = parse_color(col_str) {
                    color = c;
                }
                rest.replace_range(i..=i + end_rel, " ");
            }
        }
    }
    for tok in rest.split_whitespace() {
        if let Some(px) = parse_length(tok, font_size) {
            lengths.push(px);
        } else if let Some(c) = parse_color(tok) {
            color = c;
        }
    }
    if lengths.len() >= 2 {
        Some(BoxShadow {
            offset_x: lengths[0],
            offset_y: lengths[1],
            blur: lengths.get(2).copied().unwrap_or(0.0).max(0.0),
            color,
        })
    } else {
        None
    }
}

fn parse_grid_tracks(val: &str, font_size: f32) -> Vec<GridTrack> {
    let s = val.trim().to_ascii_lowercase();
    if let Some(inner) = s
        .strip_prefix("repeat(")
        .and_then(|v| v.strip_suffix(')'))
    {
        if let Some((count_s, track_s)) = inner.split_once(',') {
            let cs = count_s.trim();
            let ts = track_s.trim();
            if cs == "auto-fill" || cs == "auto-fit" {
                let min_w = if let Some(mm) = ts
                    .strip_prefix("minmax(")
                    .and_then(|v| v.strip_suffix(')'))
                {
                    mm.split(',')
                        .next()
                        .and_then(|m| parse_length(m.trim(), font_size))
                        .unwrap_or(240.0)
                } else {
                    parse_length(ts, font_size).unwrap_or(240.0)
                };
                return vec![GridTrack::AutoFill(min_w.max(60.0))];
            }
            let count = cs.parse::<usize>().unwrap_or(1).clamp(1, 12);
            let track = parse_single_track(ts, font_size).unwrap_or(GridTrack::Fr(1.0));
            return vec![track; count];
        }
    }
    s.split_whitespace()
        .filter_map(|tok| parse_single_track(tok, font_size))
        .collect()
}

fn parse_single_track(tok: &str, font_size: f32) -> Option<GridTrack> {
    if let Some(fr) = tok.strip_suffix("fr") {
        return fr.trim().parse::<f32>().ok().map(|n| GridTrack::Fr(n.max(0.1)));
    }
    if tok.starts_with("minmax(") {
        return Some(GridTrack::Fr(1.0));
    }
    parse_length(tok, font_size).map(|px| GridTrack::Px(px.max(10.0)))
}

fn apply_edge_shorthand(
    val: &str,
    font_size: f32,
    edges: &mut EdgeSizes,
    auto_lr: Option<(&mut bool, &mut bool)>,
) {
    let tokens: Vec<&str> = val.split_whitespace().collect();
    let parse = |s: &str| -> (f32, bool) {
        if s.eq_ignore_ascii_case("auto") {
            (0.0, true)
        } else {
            (parse_length(s, font_size).unwrap_or(0.0), false)
        }
    };
    let (t, r, b, l, r_auto, l_auto) = match tokens.len() {
        1 => {
            let (v, a) = parse(tokens[0]);
            (v, v, v, v, a, a)
        }
        2 => {
            let (tb, _) = parse(tokens[0]);
            let (lr, a) = parse(tokens[1]);
            (tb, lr, tb, lr, a, a)
        }
        3 => {
            let (t, _) = parse(tokens[0]);
            let (lr, a) = parse(tokens[1]);
            let (b, _) = parse(tokens[2]);
            (t, lr, b, lr, a, a)
        }
        4 => {
            let (t, _) = parse(tokens[0]);
            let (r, ra) = parse(tokens[1]);
            let (b, _) = parse(tokens[2]);
            let (l, la) = parse(tokens[3]);
            (t, r, b, l, ra, la)
        }
        _ => return,
    };
    edges.top = t;
    edges.right = r;
    edges.bottom = b;
    edges.left = l;
    if let Some((la, ra)) = auto_lr {
        *la = l_auto;
        *ra = r_auto;
    }
}

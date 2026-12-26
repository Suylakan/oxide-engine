//! CSS parser: stylesheets, selectors (level 4 subset), nesting, media / supports /
//! layer / container conditions, keyframes and colors.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::limits;

#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    pub imports: Vec<String>,
    pub keyframes: HashMap<String, Vec<(f32, Vec<Decl>)>>,
    pub fonts: Vec<FontRule>,
    pub props: Vec<PropRule>,
    pub pages: Vec<PageRule>,
}

/// An `@page` rule for all pages: its conditions and what it says.
#[derive(Debug, Clone, PartialEq)]
pub struct PageRule {
    pub media: Vec<Arc<str>>,
    pub decls: Vec<(String, String)>,
}

/// An `@property` rule: name, whether it is inherited, initial value.
pub type PropRule = (Arc<str>, bool, Option<Arc<str>>);

/// An `@font-face` rule.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FontRule {
    /// In lower case.
    pub family: String,
    /// Addresses in order of preference; `local:` marks installed fonts.
    pub src: Vec<String>,
    pub weight: (u16, u16),
    pub italic: bool,
    /// Characters it is for; empty for all.
    pub ranges: Vec<(u32, u32)>,
}

impl FontRule {
    pub fn parse(body: &str) -> Option<FontRule> {
        let mut f = FontRule { weight: (400, 400), ..Default::default() };
        for d in split_top(body, b';') {
            let Some((k, v)) = d.split_once(':') else { continue };
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "font-family" => f.family = family_name(v),
                "src" => {
                    for s in split_top(v, b',') {
                        let s = s.trim();
                        let l = s.to_ascii_lowercase();
                        if let Some(n) = l.strip_prefix("local(") {
                            f.src.push(format!("local:{}", n.trim_end_matches(')').trim().trim_matches(['"', '\''])));
                        } else if !["embedded-opentype", "\"svg", "'svg", "(svg"].iter().any(|x| l.contains(x)) {
                            f.src.extend(parse_url(s));
                        }
                    }
                }
                "font-weight" => {
                    let n = |s: &str| match s { "normal" => Some(400), "bold" => Some(700), s => num(s).map(|v| v as u16) };
                    let mut w = v.split_ascii_whitespace().filter_map(n);
                    let a = w.next().unwrap_or(400);
                    let b = w.next().unwrap_or(a);
                    f.weight = (a.min(b), a.max(b));
                }
                "font-style" => f.italic = v.starts_with("italic") || v.starts_with("oblique"),
                "unicode-range" => f.ranges = v.split(',').filter_map(|r| {
                    let r = r.trim().get(2..)?;
                    let (a, b) = r.split_once('-').unwrap_or((r, r));
                    let hex = |s: &str, any: &str| u32::from_str_radix(&s.trim().replace('?', any), 16).ok();
                    Some((hex(a, "0")?, hex(b, "f")?))
                }).collect(),
                _ => {}
            }
        }
        (!f.family.is_empty() && !f.src.is_empty()).then_some(f)
    }
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub decls: Arc<Vec<Decl>>,
    /// Enclosing `@media` / `@container` conditions; all must hold.
    pub media: Vec<Arc<str>>,
    pub layer: Option<Arc<str>>,
}

impl P {
    /// Whether a value of the property replaces all that earlier ones of the same property set.
    pub fn alone(self) -> bool {
        use P::*;
        matches!(
            self,
            Display | Position | Float | Clear | Color | Background | BackgroundColor | Font | FontSize | FontWeight | FontStyle | FontFamily | LineHeight | LetterSpacing | TextAlign | TextTransform | TextIndent
                | TextOverflow | WhiteSpace | OverflowWrap | VerticalAlign | ListStyle | ListStyleType | ListStylePosition | Margin | MarginTop | MarginRight | MarginBottom | MarginLeft | MarginInline | MarginBlock | Padding | PaddingTop
                | PaddingRight | PaddingBottom | PaddingLeft | PaddingInline | PaddingBlock | Border | BorderTop | BorderRight | BorderBottom | BorderLeft | BorderInline | BorderBlock | BorderWidth | BorderTopWidth
                | BorderRightWidth | BorderBottomWidth | BorderLeftWidth | BorderStyle | BorderTopStyle | BorderRightStyle | BorderBottomStyle | BorderLeftStyle | BorderColor | BorderTopColor | BorderRightColor
                | BorderBottomColor | BorderLeftColor | BorderRadius | BorderTopLeftRadius | BorderTopRightRadius | BorderBottomRightRadius | BorderBottomLeftRadius | BorderCollapse | BorderSpacing | Outline | BoxSizing
                | BoxShadow | Width | Height | MinWidth | MinHeight | MaxWidth | MaxHeight | AspectRatio | ObjectFit | Inset | InsetInline | InsetBlock | Top | Right | Bottom | Left | ZIndex | Overflow | OverflowX
                | OverflowY | Opacity | Visibility | Transform | TransformOrigin | Flex | FlexGrow | FlexShrink | FlexBasis | FlexDirection | FlexWrap | FlexFlow | Order | JustifyContent | AlignItems | AlignSelf
                | AlignContent | JustifyItems | JustifySelf | PlaceItems | PlaceContent | PlaceSelf | Gap | RowGap | ColumnGap | GridTemplateColumns | GridTemplateRows | GridTemplateAreas
        )
    }
}

#[derive(Debug, Clone)]
pub struct Decl {
    pub prop: P,
    /// Set only for custom properties (`--x`).
    pub name: Option<Arc<str>>,
    pub value: Arc<str>,
    pub important: bool,
    pub has_var: bool,
    pub known: Known,
}

/// Whether the value turned out to be one of the property when it was first used.
#[derive(Debug, Default)]
pub struct Known(AtomicU8);
impl Known {
    pub fn set(&self, ok: bool) {
        self.0.store(1 + ok as u8, Ordering::Relaxed);
    }
    pub fn right(&self) -> bool {
        self.0.load(Ordering::Relaxed) == 2
    }
    pub fn wrong(&self) -> bool {
        self.0.load(Ordering::Relaxed) == 1
    }
}
impl Clone for Known {
    fn clone(&self) -> Known {
        Known(self.0.load(Ordering::Relaxed).into())
    }
}

macro_rules! props {
    ($($id:ident = $first:literal $(| $s:literal)*),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum P { Custom, $($id),* }
        impl P {
            pub fn from_name(s: &str) -> Option<P> {
                match s { $($first $(| $s)* => Some(P::$id),)* _ => None }
            }
            /// The usual name of every property.
            pub const NAMES: &'static [&'static str] = &[$($first),*];
        }
    };
}
props! {
    Display="display", Position="position", Float="float", Clear="clear", Color="color",
    Background="background", BackgroundColor="background-color", BackgroundImage="background-image",
    BackgroundPosition="background-position", BackgroundPositionX="background-position-x", BackgroundPositionY="background-position-y",
    BackgroundSize="background-size", BackgroundRepeat="background-repeat", BackgroundClip="background-clip"|"-webkit-background-clip",
    Font="font", FontSize="font-size", FontWeight="font-weight", FontStyle="font-style", FontFamily="font-family",
    LineHeight="line-height", LetterSpacing="letter-spacing", TextAlign="text-align", TextDecoration="text-decoration"|"text-decoration-line",
    TextTransform="text-transform", TextIndent="text-indent", TextOverflow="text-overflow", WhiteSpace="white-space", TextWrap="text-wrap"|"text-wrap-mode",
    WordBreak="word-break", OverflowWrap="overflow-wrap"|"word-wrap", VerticalAlign="vertical-align", ListStyle="list-style", ListStyleType="list-style-type", ListStylePosition="list-style-position",
    Margin="margin", MarginTop="margin-top"|"margin-block-start", MarginRight="margin-right"|"margin-inline-end", MarginBottom="margin-bottom"|"margin-block-end", MarginLeft="margin-left"|"margin-inline-start",
    MarginInline="margin-inline", MarginBlock="margin-block",
    Padding="padding", PaddingTop="padding-top"|"padding-block-start", PaddingRight="padding-right"|"padding-inline-end", PaddingBottom="padding-bottom"|"padding-block-end", PaddingLeft="padding-left"|"padding-inline-start",
    PaddingInline="padding-inline", PaddingBlock="padding-block",
    ScrollMargin="scroll-margin", ScrollMarginTop="scroll-margin-top"|"scroll-margin-block-start", ScrollMarginRight="scroll-margin-right"|"scroll-margin-inline-end", ScrollMarginBottom="scroll-margin-bottom"|"scroll-margin-block-end", ScrollMarginLeft="scroll-margin-left"|"scroll-margin-inline-start",
    ScrollMarginInline="scroll-margin-inline", ScrollMarginBlock="scroll-margin-block",
    ScrollPadding="scroll-padding", ScrollPaddingTop="scroll-padding-top"|"scroll-padding-block-start", ScrollPaddingRight="scroll-padding-right"|"scroll-padding-inline-end", ScrollPaddingBottom="scroll-padding-bottom"|"scroll-padding-block-end", ScrollPaddingLeft="scroll-padding-left"|"scroll-padding-inline-start",
    ScrollPaddingInline="scroll-padding-inline", ScrollPaddingBlock="scroll-padding-block",
    Border="border", BorderTop="border-top"|"border-block-start", BorderRight="border-right"|"border-inline-end", BorderBottom="border-bottom"|"border-block-end", BorderLeft="border-left"|"border-inline-start",
    BorderInline="border-inline", BorderBlock="border-block",
    BorderWidth="border-width", BorderTopWidth="border-top-width", BorderRightWidth="border-right-width", BorderBottomWidth="border-bottom-width", BorderLeftWidth="border-left-width",
    BorderStyle="border-style", BorderTopStyle="border-top-style", BorderRightStyle="border-right-style", BorderBottomStyle="border-bottom-style", BorderLeftStyle="border-left-style",
    BorderColor="border-color", BorderTopColor="border-top-color", BorderRightColor="border-right-color", BorderBottomColor="border-bottom-color", BorderLeftColor="border-left-color",
    BorderRadius="border-radius"|"-webkit-border-radius", BorderTopLeftRadius="border-top-left-radius"|"border-start-start-radius", BorderTopRightRadius="border-top-right-radius"|"border-start-end-radius",
    BorderBottomRightRadius="border-bottom-right-radius"|"border-end-end-radius", BorderBottomLeftRadius="border-bottom-left-radius"|"border-end-start-radius",
    BorderCollapse="border-collapse", BorderSpacing="border-spacing", Outline="outline",
    BoxSizing="box-sizing"|"-webkit-box-sizing", BoxShadow="box-shadow"|"-webkit-box-shadow",
    Width="width"|"inline-size", Height="height"|"block-size", MinWidth="min-width"|"min-inline-size", MinHeight="min-height"|"min-block-size", MaxWidth="max-width"|"max-inline-size", MaxHeight="max-height"|"max-block-size",
    AspectRatio="aspect-ratio", ObjectFit="object-fit", Inset="inset", InsetInline="inset-inline", InsetBlock="inset-block",
    Top="top"|"inset-block-start", Right="right"|"inset-inline-end", Bottom="bottom"|"inset-block-end", Left="left"|"inset-inline-start",
    ZIndex="z-index", Overflow="overflow", OverflowX="overflow-x", OverflowY="overflow-y", Opacity="opacity", Isolation="isolation", WillChange="will-change", Filter="filter"|"-webkit-filter", BackdropFilter="backdrop-filter"|"-webkit-backdrop-filter", MixBlendMode="mix-blend-mode", Perspective="perspective", Visibility="visibility", Clip="clip", ClipPath="clip-path",
    Transform="transform"|"-webkit-transform", Translate="translate", Scale="scale", Rotate="rotate", TransformOrigin="transform-origin",
    Flex="flex"|"-webkit-flex"|"-webkit-box-flex", FlexGrow="flex-grow", FlexShrink="flex-shrink", FlexBasis="flex-basis",
    FlexDirection="flex-direction"|"-webkit-flex-direction", FlexWrap="flex-wrap"|"-webkit-flex-wrap", FlexFlow="flex-flow", Order="order",
    JustifyContent="justify-content"|"-webkit-justify-content", AlignItems="align-items"|"-webkit-align-items", AlignSelf="align-self", AlignContent="align-content",
    JustifyItems="justify-items", JustifySelf="justify-self", PlaceItems="place-items", PlaceContent="place-content", PlaceSelf="place-self",
    Gap="gap"|"grid-gap", RowGap="row-gap"|"grid-row-gap", ColumnGap="column-gap"|"grid-column-gap"|"-webkit-column-gap",
    GridTemplate="grid-template", Grid="grid", GridTemplateColumns="grid-template-columns", GridTemplateRows="grid-template-rows", GridTemplateAreas="grid-template-areas",
    GridAutoRows="grid-auto-rows", GridAutoColumns="grid-auto-columns", GridAutoFlow="grid-auto-flow",
    GridColumn="grid-column", GridRow="grid-row", GridArea="grid-area", GridColumnStart="grid-column-start", GridColumnEnd="grid-column-end", GridRowStart="grid-row-start", GridRowEnd="grid-row-end",
    Content="content", LineClamp="-webkit-line-clamp"|"line-clamp", PointerEvents="pointer-events", Cursor="cursor", TableLayout="table-layout",
    Fill="fill", Stroke="stroke", StrokeWidth="stroke-width", StrokeDashoffset="stroke-dashoffset", FillOpacity="fill-opacity", StrokeOpacity="stroke-opacity", FillRule="fill-rule", ClipRule="clip-rule",
    StrokeLinecap="stroke-linecap", StrokeLinejoin="stroke-linejoin", StrokeMiterlimit="stroke-miterlimit", StrokeDasharray="stroke-dasharray", TextAnchor="text-anchor",
    DominantBaseline="dominant-baseline"|"alignment-baseline", StopColor="stop-color", StopOpacity="stop-opacity", TransformBox="transform-box", ScrollbarWidth="scrollbar-width", VectorEffect="vector-effect", MaskImage="mask-image"|"-webkit-mask-image", Mask="mask"|"-webkit-mask", MaskSize="mask-size"|"-webkit-mask-size", MaskPosition="mask-position"|"-webkit-mask-position", MaskRepeat="mask-repeat"|"-webkit-mask-repeat", FontStretch="font-stretch"|"font-width", FontVariationSettings="font-variation-settings",
    Transition="transition"|"-webkit-transition"|"-moz-transition"|"-o-transition", TransitionProperty="transition-property"|"-webkit-transition-property", TransitionDuration="transition-duration"|"-webkit-transition-duration",
    TransitionDelay="transition-delay"|"-webkit-transition-delay", TransitionTimingFunction="transition-timing-function"|"-webkit-transition-timing-function",
    Animation="animation"|"-webkit-animation", AnimationName="animation-name"|"-webkit-animation-name", AnimationFillMode="animation-fill-mode"|"-webkit-animation-fill-mode",
    AnimationDuration="animation-duration"|"-webkit-animation-duration", AnimationDelay="animation-delay"|"-webkit-animation-delay", AnimationTimingFunction="animation-timing-function"|"-webkit-animation-timing-function",
    AnimationIterationCount="animation-iteration-count"|"-webkit-animation-iteration-count", AnimationDirection="animation-direction"|"-webkit-animation-direction", AnimationPlayState="animation-play-state"|"-webkit-animation-play-state", CounterReset="counter-reset", ContentVisibility="content-visibility",
    Columns="columns"|"-webkit-columns", ColumnCount="column-count"|"-webkit-column-count", ColumnWidth="column-width"|"-webkit-column-width", ColumnFill="column-fill"|"-webkit-column-fill", ColumnSpan="column-span"|"-webkit-column-span",
    ColumnRule="column-rule"|"-webkit-column-rule", ColumnRuleWidth="column-rule-width"|"-webkit-column-rule-width", ColumnRuleStyle="column-rule-style"|"-webkit-column-rule-style", ColumnRuleColor="column-rule-color"|"-webkit-column-rule-color",
    BreakBefore="break-before"|"page-break-before"|"-webkit-column-break-before", BreakAfter="break-after"|"page-break-after"|"-webkit-column-break-after", BreakInside="break-inside"|"page-break-inside"|"-webkit-column-break-inside",
    Orphans="orphans", Widows="widows", Appearance="appearance"|"-webkit-appearance", Direction="direction", All="all",
    ColorScheme="color-scheme", PrintColorAdjust="print-color-adjust"|"-webkit-print-color-adjust"|"color-adjust",
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PseudoEl {
    Before,
    After,
    Placeholder,
    Marker,
    Backdrop,
    Scrollbar,
    Slotted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comb {
    Descendant,
    Child,
    Next,
    Later,
}

#[derive(Debug, Clone)]
pub struct Selector {
    /// Right-to-left: `parts[0]` is the subject; the combinator links to the next part.
    pub parts: Vec<(Compound, Comb)>,
    pub pseudo: Option<PseudoEl>,
    pub slotted: Option<Box<Compound>>,
    pub spec: u32,
    /// Number of simple selectors with those of all nested lists, repeated where they repeat.
    pub weight: u32,
}
/// The selectors around a nested rule. Copies share them, since every level would multiply them.
#[derive(Clone)]
pub struct Around {
    pub list: Arc<Vec<Selector>>,
    /// Whether `:has()` is in there.
    pub has: bool,
    /// Stands for the contents, which would be repeated at every level.
    id: u64,
}
impl std::fmt::Debug for Around {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Around({:x})", self.id)
    }
}
impl Around {
    fn new(list: Vec<Selector>) -> Around {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let has = list.iter().any(Selector::has_inside);
        let mut h = DefaultHasher::new();
        format!("{list:?}").hash(&mut h);
        Around { list: Arc::new(list), has, id: h.finish() }
    }
    fn weight(&self) -> u32 {
        self.list.iter().fold(0, |n, s| s.weight.saturating_add(n))
    }
}
impl Selector {
    pub fn has_inside(&self) -> bool {
        self.parts.iter().any(|p| p.0.iter().any(Simple::has_inside))
    }
}
impl Simple {
    pub fn has_inside(&self) -> bool {
        match self {
            Simple::Has(_) => true,
            Simple::Parent(p) => p.has,
            Simple::Not(v) | Simple::Is(v) | Simple::Host(Some(v)) => v.iter().any(Selector::has_inside),
            _ => false,
        }
    }
    fn weight(&self) -> u32 {
        let of = |v: &[Selector]| v.iter().fold(1u32, |n, s| n.saturating_add(s.weight));
        match self {
            Simple::Parent(p) => p.weight(),
            Simple::Not(v) | Simple::Is(v) | Simple::Host(Some(v)) => of(v),
            Simple::Has(v) => v.iter().fold(1, |n, s| n.saturating_add(s.1.weight)),
            _ => 1,
        }
    }
}
pub type Compound = Vec<Simple>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Eq,
    Word,
    Dash,
    Prefix,
    Suffix,
    Contains,
}

#[derive(Debug, Clone)]
pub enum Simple {
    Any,
    Tag(String),
    Id(String),
    Class(String),
    Attr { name: String, op: AttrOp, val: String, ci: bool },
    Root,
    Empty,
    /// (a, b, from_end, of_type)
    Nth(i32, i32, bool, bool),
    OnlyChild(bool),
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    /// `&`, written or implied.
    Parent(Around),
    Has(Vec<(Comb, Selector)>),
    Hover,
    Focus,
    FocusWithin,
    Checked,
    Disabled,
    Enabled,
    Link,
    PlaceholderShown,
    Host(Option<Vec<Selector>>),
    Scope,
    Defined,
    /// `:modal` or `:popover-open`
    Top(bool),
    Full,
    Open,
    Always,
    Never,
}

// ───────────────────────────── scanning helpers ─────────────────────────────

fn strip_comments(s: &str) -> String {
    if !s.contains("/*") {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut st) = (0, 0);
    let mut quote = 0u8;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote || c == b'\n' {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            out.push_str(&s[st..i]);
            let end = s[i + 2..].find("*/").map(|k| i + 2 + k + 2).unwrap_or(b.len());
            out.push(' ');
            st = end;
            i = end;
            continue;
        }
        i += 1;
    }
    out.push_str(s.get(st..).unwrap_or(""));
    out
}

/// Scans from `i` to the first top-level byte in `stops`, honoring strings and brackets.
fn scan_to(b: &[u8], mut i: usize, stops: &[u8]) -> usize {
    let mut depth = 0i32;
    while i < b.len() {
        let c = b[i];
        if depth <= 0 && stops.contains(&c) {
            return i;
        }
        match c {
            b'\\' => i += 1,
            b'"' | b'\'' => {
                i += 1;
                while i < b.len() && b[i] != c && b[i] != b'\n' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Index of the `}` matching an already-consumed `{`.
fn block_end(b: &[u8], mut i: usize) -> usize {
    let mut depth = 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q && b[i] != b'\n' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

pub fn split_top(s: &str, sep: u8) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        let e = scan_to(b, i, &[sep]);
        out.push(s[i..e.min(s.len())].trim());
        if e >= b.len() {
            return out;
        }
        i = e + 1;
    }
}

/// Splits on top-level whitespace.
pub fn split_ws(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let e = scan_to(b, i, b" \t\n\r\x0c").min(s.len());
        out.push(&s[i..e]);
        i = e + 1;
    }
    out
}

// ───────────────────────────── stylesheet parsing ─────────────────────────────

pub fn parse_stylesheet(input: &str) -> Stylesheet {
    let src = strip_comments(input);
    let mut sheet = Stylesheet::default();
    let ctx = Ctx { media: Vec::new(), layer: None, parent: None, depth: 0 };
    parse_rules(&src, &ctx, &mut sheet);
    sheet
}

#[derive(Clone)]
struct Ctx {
    media: Vec<Arc<str>>,
    layer: Option<Arc<str>>,
    parent: Option<Around>,
    /// Blocks around this one.
    depth: u32,
}

fn at_keyword(s: &str) -> (&str, &str) {
    let e = s[1..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).map(|i| i + 1).unwrap_or(s.len());
    (&s[1..e], s[e..].trim())
}

fn parse_rules(s: &str, ctx: &Ctx, out: &mut Stylesheet) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_whitespace() || b[i] == b'}' || b[i] == b';' {
            i += 1;
            continue;
        }
        if out.rules.len() & 0xfff == 0xfff && limits::full() {
            return;
        }
        if s[i..].starts_with("<!--") {
            i += 4;
            continue;
        }
        if s[i..].starts_with("-->") {
            i += 3;
            continue;
        }
        let e = scan_to(b, i, if b[i] == b'@' { b"{;}" } else { b"{}" });
        let prelude = s[i..e.min(s.len())].trim();
        if e >= b.len() || b[e] != b'{' {
            if prelude.starts_with('@') {
                let (kw, rest) = at_keyword(prelude);
                if kw.eq_ignore_ascii_case("import") {
                    if let Some(u) = parse_url(rest).or_else(|| unquote(split_ws(rest).first()?)) {
                        out.imports.push(u);
                    }
                } else if kw.eq_ignore_ascii_case("layer") {
                    // Ordering statement: an empty rule per name reserves its position.
                    for n in rest.split(',') {
                        out.rules.push(Rule {
                            selectors: vec![],
                            decls: Arc::new(vec![]),
                            media: vec![],
                            layer: Some(layer_name(ctx, n.trim())),
                        });
                    }
                }
            }
            i = e + 1;
            continue;
        }
        let end = block_end(b, e + 1);
        let body = &s[e + 1..end];
        i = end + 1;
        if prelude.starts_with('@') {
            at_rule(prelude, body, ctx, out);
        } else {
            style_rule(prelude, body, ctx, out);
        }
    }
}

fn layer_name(ctx: &Ctx, n: &str) -> Arc<str> {
    match &ctx.layer {
        Some(p) => format!("{p}.{n}").into(),
        None => n.into(),
    }
}

fn at_rule(prelude: &str, body: &str, ctx: &Ctx, out: &mut Stylesheet) {
    if ctx.depth >= limits::BLOCKS {
        return;
    }
    let (kw, rest) = at_keyword(prelude);
    let mut c = ctx.clone();
    c.depth += 1;
    match kw.to_ascii_lowercase().as_str() {
        "media" => c.media.push(rest.to_ascii_lowercase().into()),
        "container" => {
            // Container size is approximated by the viewport.
            let q = rest.find('(').map(|i| &rest[i..]).unwrap_or("");
            if q.is_empty() || rest.contains("style(") {
                return;
            }
            c.media.push(q.to_ascii_lowercase().into());
        }
        "supports" => {
            if !supports(rest) {
                return;
            }
        }
        "layer" => c.layer = Some(layer_name(ctx, if rest.is_empty() { "<anon>" } else { rest })),
        "scope" | "starting-style" if kw != "scope" => return,
        "scope" | "document" => {}
        "font-face" => {
            out.fonts.extend(FontRule::parse(body));
            return;
        }
        "page" => {
            // Margins of the first page and of left and right ones are those of all here.
            if rest.is_empty() {
                let body = body.split_once('@').map_or(body, |b| b.0);
                let decls = split_top(body, b';').into_iter().filter_map(|d| d.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.replace("!important", "").trim().to_ascii_lowercase())).collect();
                out.pages.push(PageRule { media: ctx.media.clone(), decls });
            }
            return;
        }
        "property" => {
            let d: HashMap<String, &str> = split_top(body, b';').into_iter().filter_map(|d| d.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim())).collect();
            if let (Some(i), true) = (d.get("inherits"), rest.starts_with("--")) {
                out.props.push((rest.trim().into(), *i == "true", d.get("initial-value").map(|v| (*v).into())));
            }
            return;
        }
        "keyframes" | "-webkit-keyframes" => {
            let mut frames = Vec::new();
            let b = body.as_bytes();
            let mut i = 0;
            while i < b.len() {
                let e = scan_to(b, i, b"{");
                if e >= b.len() {
                    break;
                }
                let end = block_end(b, e + 1);
                let decls = parse_declarations(&body[e + 1..end]);
                for sel in body[i..e].split(',') {
                    let t: f32 = match sel.trim() {
                        "from" => 0.0,
                        "to" => 100.0,
                        p => num(p.trim_end_matches('%')).unwrap_or(0.0),
                    };
                    frames.push((t, decls.clone()));
                }
                i = end + 1;
            }
            frames.sort_by(|a, b| a.0.total_cmp(&b.0));
            out.keyframes.insert(unquote(rest).unwrap_or_else(|| rest.to_string()), frames);
            return;
        }
        _ => return,
    }
    if c.parent.is_some() {
        nested_body(body, &c, out);
    } else {
        parse_rules(body, &c, out);
    }
}

fn style_rule(prelude: &str, body: &str, ctx: &Ctx, out: &mut Stylesheet) {
    let selectors = parse_selector_list(prelude, ctx.parent.as_ref());
    if selectors.is_empty() || ctx.depth >= limits::BLOCKS {
        return;
    }
    if !body.contains('{') {
        let decls = parse_declarations(body);
        if !decls.is_empty() {
            push_rule(selectors, decls, ctx, out);
        }
        return;
    }
    let mut c = ctx.clone();
    c.parent = Some(Around::new(selectors));
    c.depth += 1;
    nested_body(body, &c, out);
}

fn push_rule(selectors: Vec<Selector>, decls: Vec<Decl>, ctx: &Ctx, out: &mut Stylesheet) {
    let mut add = |selectors: Vec<Selector>, decls: Vec<Decl>| {
        if !selectors.is_empty() {
            out.rules.push(Rule { selectors, decls: Arc::new(decls), media: ctx.media.clone(), layer: ctx.layer.clone() });
        }
    };
    let (bars, rest): (Vec<_>, Vec<_>) = selectors.into_iter().partition(|s| s.pseudo == Some(PseudoEl::Scrollbar));
    // Of styled scrollbars only those that are gone matter; they say so in the standard way here.
    if !bars.is_empty() && decls.iter().any(|d| matches!((d.prop, &*d.value), (P::Display, "none") | (P::Width | P::Height, "0" | "0px"))) {
        let bars = bars.into_iter().map(|s| Selector { pseudo: None, ..s }).collect();
        add(bars, make_decl("scrollbar-width", "none").into_iter().collect());
    }
    add(rest, decls);
}

/// Body that may interleave declarations and nested rules.
fn nested_body(body: &str, ctx: &Ctx, out: &mut Stylesheet) {
    let b = body.as_bytes();
    let mut i = 0;
    let mut decl_src = String::new();
    let mut nested = Vec::new();
    while i < b.len() {
        if b[i].is_ascii_whitespace() || b[i] == b';' {
            i += 1;
            continue;
        }
        let e = scan_to(b, i, b"{;}");
        if e < b.len() && b[e] == b'{' {
            let end = block_end(b, e + 1);
            nested.push((body[i..e].trim(), &body[e + 1..end]));
            i = end + 1;
        } else {
            decl_src.push_str(&body[i..e]);
            decl_src.push(';');
            i = e + 1;
        }
    }
    let decls = parse_declarations(&decl_src);
    if !decls.is_empty() {
        push_rule(ctx.parent.as_ref().unwrap().list.to_vec(), decls, ctx, out);
    }
    for (p, inner) in nested {
        if p.starts_with('@') {
            at_rule(p, inner, ctx, out);
        } else {
            style_rule(p, inner, ctx, out);
        }
    }
}

pub fn parse_declarations(input: &str) -> Vec<Decl> {
    let s = strip_comments(input);
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let e = scan_to(b, i, b";").min(s.len());
        let item = s[i..e].trim();
        i = e + 1;
        let Some((name, value)) = item.split_once(':') else { continue };
        if let Some(d) = make_decl(name.trim(), value.trim()) {
            out.push(d);
        }
    }
    out
}

pub fn make_decl(name: &str, value: &str) -> Option<Decl> {
    let mut value = value;
    let mut important = false;
    if let Some(i) = value.rfind('!') {
        if value[i + 1..].trim().eq_ignore_ascii_case("important") {
            important = true;
            value = value[..i].trim();
        }
    }
    let has_var = value.contains("var(") || value.contains("env(");
    if name.starts_with("--") {
        return Some(Decl { prop: P::Custom, name: Some(name.into()), value: value.into(), important, has_var, known: Known::default() });
    }
    if value.is_empty() || !limits::flat(value, limits::BRACKETS) {
        return None;
    }
    let lower;
    let n = if name.bytes().any(|c| c.is_ascii_uppercase()) {
        lower = name.to_ascii_lowercase();
        &lower
    } else {
        name
    };
    let prop = P::from_name(n)?;
    value = old_break(n, value);
    Some(Decl { prop, name: None, value: value.into(), important, has_var, known: Known::default() })
}

/// The old names of breaks have a word of their own, which tells pages from columns.
pub fn old_break<'a>(name: &str, value: &'a str) -> &'a str {
    match value.eq_ignore_ascii_case("always") {
        true if name.starts_with("page-break") => "page",
        true if name.starts_with("-webkit-column-break") => "column",
        _ => value,
    }
}

/// A font family in lower case, from a string or from names.
pub fn family_name(v: &str) -> String {
    unquote(v).unwrap_or_else(|| unescape(&v.split_whitespace().collect::<Vec<_>>().join(" "))).to_lowercase()
}

pub fn supports(q: &str) -> bool {
    limits::flat(q, limits::BRACKETS) && supports_one(&split_ws(q).join(" "))
}

fn supports_one(q: &str) -> bool {
    let q = q.trim();
    if limits::deep() {
        return false;
    }
    if let Some(r) = q.strip_prefix("not").filter(|r| r.starts_with([' ', '('])) {
        return !supports_one(r);
    }
    let parts = split_ws(q);
    if parts.iter().any(|p| p.eq_ignore_ascii_case("or")) {
        let p = split_word(q, " or ");
        return p.len() > 1 && p.into_iter().any(supports_one);
    }
    if parts.iter().any(|p| p.eq_ignore_ascii_case("and")) {
        let p = split_word(q, " and ");
        return p.len() > 1 && p.into_iter().all(supports_one);
    }
    if let Some(sel) = q.strip_prefix("selector(") {
        return !parse_selector_list(sel.trim_end_matches(')'), None).is_empty();
    }
    let inner = q.strip_prefix('(').and_then(|r| r.strip_suffix(')')).unwrap_or(q).trim();
    if inner.starts_with('(') || inner.starts_with("not") {
        return supports_one(inner);
    }
    match inner.split_once(':') {
        Some((n, v)) => {
            let (n, v) = (n.trim(), v.trim().to_ascii_lowercase());
            if n.starts_with("--") {
                return true;
            }
            let n = n.to_ascii_lowercase();
            P::from_name(&n).is_some_and(|p| !v.is_empty() && crate::style::accepts(p, old_break(&n, &v)))
        }
        None => false,
    }
}

// ───────────────────────────── selectors ─────────────────────────────

pub fn parse_selector_list(s: &str, parent: Option<&Around>) -> Vec<Selector> {
    if !limits::flat(s, limits::SELECTOR) {
        return vec![];
    }
    split_top(s, b',').into_iter().filter_map(|x| parse_selector(x, parent)).collect()
}

fn ident(s: &str, i: &mut usize) -> String {
    let mut out = String::new();
    let mut it = s[*i..].char_indices().peekable();
    let mut end = s.len();
    while let Some((k, c)) = it.next() {
        if c == '\\' {
            let mut hex = String::new();
            while hex.len() < 6 && it.peek().is_some_and(|(_, c)| c.is_ascii_hexdigit()) {
                hex.push(it.next().unwrap().1);
            }
            if hex.is_empty() {
                if let Some((_, c)) = it.next() {
                    out.push(c);
                }
            } else {
                out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}'));
                if it.peek().is_some_and(|(_, c)| c.is_whitespace()) {
                    it.next();
                }
            }
        } else if c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() {
            out.push(c);
        } else {
            end = *i + k;
            break;
        }
    }
    *i = end;
    out
}

fn parse_selector(s: &str, parent: Option<&Around>) -> Option<Selector> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let b = s.as_bytes();
    let mut parts: Vec<(Compound, Comb)> = Vec::new();
    let mut cur: Compound = Vec::new();
    let mut pseudo = None;
    let mut slotted = None;
    let mut has_amp = false;
    let mut spec = 0u32;
    let mut leading: Option<Comb> = None;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            c if c.is_ascii_whitespace() || matches!(c, b'>' | b'+' | b'~') => {
                let mut comb = Comb::Descendant;
                while i < b.len() && (b[i].is_ascii_whitespace() || matches!(b[i], b'>' | b'+' | b'~')) {
                    match b[i] {
                        b'>' => comb = Comb::Child,
                        b'+' => comb = Comb::Next,
                        b'~' => comb = Comb::Later,
                        _ => {}
                    }
                    i += 1;
                }
                if cur.is_empty() {
                    if parts.is_empty() && leading.is_none() {
                        leading = Some(comb);
                        continue;
                    }
                    return None;
                }
                parts.push((std::mem::take(&mut cur), comb));
            }
            b'*' => {
                i += 1;
                if b.get(i) == Some(&b'|') {
                    i += 1;
                    continue;
                }
                cur.push(Simple::Any);
            }
            b'&' => {
                i += 1;
                has_amp = true;
                match parent {
                    Some(p) => {
                        spec += p.list.iter().map(|x| x.spec).max().unwrap_or(0);
                        cur.push(Simple::Parent(p.clone()));
                    }
                    None => cur.push(Simple::Root),
                }
            }
            b'#' => {
                i += 1;
                let n = ident(s, &mut i);
                if n.is_empty() {
                    return None;
                }
                spec += 1 << 20;
                cur.push(Simple::Id(n));
            }
            b'.' => {
                i += 1;
                let n = ident(s, &mut i);
                if n.is_empty() {
                    return None;
                }
                spec += 1 << 10;
                cur.push(Simple::Class(n));
            }
            b'[' => {
                let e = scan_to(b, i + 1, b"]");
                cur.push(parse_attr(&s[i + 1..e.min(s.len())])?);
                spec += 1 << 10;
                i = e + 1;
            }
            b':' => {
                i += 1;
                let double = b.get(i) == Some(&b':');
                if double {
                    i += 1;
                }
                let name = ident(s, &mut i).to_ascii_lowercase();
                let arg = if b.get(i) == Some(&b'(') {
                    let e = scan_to(b, i + 1, b")");
                    let a = s[i + 1..e.min(s.len())].trim();
                    i = e + 1;
                    Some(a)
                } else {
                    None
                };
                match name.as_str() {
                    "before" => pseudo = Some(PseudoEl::Before),
                    "after" => pseudo = Some(PseudoEl::After),
                    "placeholder" | "-webkit-input-placeholder" if double => pseudo = Some(PseudoEl::Placeholder),
                    "marker" => pseudo = Some(PseudoEl::Marker),
                    "-webkit-scrollbar" => pseudo = Some(PseudoEl::Scrollbar),
                    "backdrop" => pseudo = Some(PseudoEl::Backdrop),
                    "slotted" => {
                        pseudo = Some(PseudoEl::Slotted);
                        let inner = parse_selector(arg?, None)?;
                        spec += inner.spec;
                        slotted = Some(Box::new(inner.parts.into_iter().next()?.0));
                    }
                    _ if double => return None,
                    _ => {
                        let (sim, sp) = parse_pseudo(&name, arg, parent)?;
                        spec += sp;
                        cur.push(sim);
                        continue;
                    }
                }
                spec += 1;
            }
            b'|' => i += 1,
            _ => {
                let st = i;
                let n = ident(s, &mut i);
                if i == st || n.is_empty() {
                    return None;
                }
                spec += 1;
                cur.push(Simple::Tag(n));
            }
        }
    }
    if cur.is_empty() {
        if pseudo.is_none() {
            return None;
        }
        cur.push(Simple::Any);
    }
    parts.push((cur, Comb::Descendant));
    if let (Some(p), false) = (parent, has_amp) {
        spec += p.list.iter().map(|x| x.spec).max().unwrap_or(0);
        parts.insert(0, (vec![Simple::Parent(p.clone())], leading.unwrap_or(Comb::Descendant)));
    } else if leading.is_some() {
        return None;
    }
    // Reverse: attach each combinator to the part on its right-hand side.
    let combs: Vec<Comb> = parts.iter().map(|p| p.1).collect();
    let n = parts.len();
    let mut rev = Vec::with_capacity(n);
    for (k, (c, _)) in parts.into_iter().enumerate().rev() {
        rev.push((c, if k > 0 { combs[k - 1] } else { Comb::Descendant }));
    }
    if n > 500 {
        return None;
    }
    // Lists nested in lists multiply; far fewer than this many are ever needed.
    let weight = rev.iter().flat_map(|p| &p.0).fold(0u32, |n, s| n.saturating_add(s.weight()));
    (weight <= 100_000).then_some(Selector { parts: rev, pseudo, slotted, spec, weight })
}

fn parse_attr(s: &str) -> Option<Simple> {
    let b = s.as_bytes();
    let e = b.iter().position(|c| matches!(c, b'=' | b'~' | b'|' | b'^' | b'$' | b'*')).unwrap_or(b.len());
    let name = s[..e].trim().replace('\\', "").to_ascii_lowercase();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || !c.is_ascii() || matches!(c, '-' | '_' | ':' | '.')) {
        return None;
    }
    if e == b.len() {
        return Some(Simple::Attr { name, op: AttrOp::Exists, val: String::new(), ci: false });
    }
    let (op, st) = match b[e] {
        b'=' => (AttrOp::Eq, e + 1),
        b'~' => (AttrOp::Word, e + 2),
        b'|' => (AttrOp::Dash, e + 2),
        b'^' => (AttrOp::Prefix, e + 2),
        b'$' => (AttrOp::Suffix, e + 2),
        _ => (AttrOp::Contains, e + 2),
    };
    let mut v = s.get(st..)?.trim();
    let mut ci = matches!(name.as_str(), "type" | "rel" | "lang" | "dir" | "method" | "align");
    if let Some(r) = v.strip_suffix(" i").or_else(|| v.strip_suffix("\"i")) {
        ci = true;
        v = if v.ends_with("\"i") { &v[..v.len() - 1] } else { r.trim() };
    } else if let Some(r) = v.strip_suffix(" s") {
        ci = false;
        v = r.trim();
    }
    Some(Simple::Attr { name, op, val: unquote(v).unwrap_or_else(|| v.replace('\\', "")), ci })
}

fn parse_nth(arg: &str) -> Option<(i32, i32)> {
    let t: String = arg.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    match t.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Some((a, b)) = t.split_once('n') {
        let a = match a {
            "" | "+" => 1,
            "-" => -1,
            x => x.parse().ok()?,
        };
        return Some((a, if b.is_empty() { 0 } else { b.trim_start_matches('+').parse().ok()? }));
    }
    Some((0, t.parse().ok()?))
}

fn parse_pseudo(name: &str, arg: Option<&str>, parent: Option<&Around>) -> Option<(Simple, u32)> {
    const C: u32 = 1 << 10;
    let list = |a: Option<&str>| {
        // `&` inside :is()/:not() still refers to the parent, without implicit prefixing.
        let a = a.unwrap_or("");
        let v: Vec<Selector> = split_top(a, b',')
            .into_iter()
            .filter_map(|x| parse_selector(x, if x.contains('&') { parent } else { None }))
            .collect();
        let m = v.iter().map(|s| s.spec).max().unwrap_or(0);
        (v, m)
    };
    Some(match name {
        "root" => (Simple::Root, C),
        "first-child" => (Simple::Nth(0, 1, false, false), C),
        "last-child" => (Simple::Nth(0, 1, true, false), C),
        "only-child" => (Simple::OnlyChild(false), C),
        "first-of-type" => (Simple::Nth(0, 1, false, true), C),
        "last-of-type" => (Simple::Nth(0, 1, true, true), C),
        "only-of-type" => (Simple::OnlyChild(true), C),
        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
            let a = arg?;
            let (a, b) = parse_nth(a.split(" of ").next()?)?;
            (Simple::Nth(a, b, name.contains("last"), name.ends_with("of-type")), C)
        }
        "empty" => (Simple::Empty, C),
        "not" => {
            let (v, m) = list(arg);
            if v.is_empty() {
                return None;
            }
            (Simple::Not(v), m)
        }
        "is" | "matches" | "-webkit-any" | "-moz-any" => {
            let (v, m) = list(arg);
            (Simple::Is(v), m)
        }
        "where" => (Simple::Is(list(arg).0), 0),
        "has" => {
            let mut v = Vec::new();
            let mut m = 0;
            for x in split_top(arg?, b',') {
                let (c, rest) = match x.as_bytes().first()? {
                    b'>' => (Comb::Child, &x[1..]),
                    b'+' => (Comb::Next, &x[1..]),
                    b'~' => (Comb::Later, &x[1..]),
                    _ => (Comb::Descendant, x),
                };
                let s = parse_selector(rest, None)?;
                m = m.max(s.spec);
                v.push((c, s));
            }
            (Simple::Has(v), m)
        }
        "hover" => (Simple::Hover, C),
        "focus" | "focus-visible" => (Simple::Focus, C),
        "focus-within" => (Simple::FocusWithin, C),
        "active" | "visited" | "target" | "invalid" | "user-invalid"
        | "indeterminate" | "autofill" | "-webkit-autofill" | "paused" | "playing" | "default" | "state" => {
            (Simple::Never, C)
        }
        "checked" => (Simple::Checked, C),
        "modal" => (Simple::Top(true), C),
        "popover-open" => (Simple::Top(false), C),
        "fullscreen" | "-webkit-full-screen" => (Simple::Full, C),
        "open" => (Simple::Open, C),
        "disabled" => (Simple::Disabled, C),
        "enabled" => (Simple::Enabled, C),
        "link" | "any-link" => (Simple::Link, C),
        "placeholder-shown" => (Simple::PlaceholderShown, C),
        "scope" => (Simple::Scope, C),
        "defined" => (Simple::Defined, C),
        "valid" | "optional" | "read-write" => (Simple::Always, C),
        "lang" | "read-only" | "required" => (Simple::Never, C),
        "dir" => (if arg == Some("ltr") { Simple::Always } else { Simple::Never }, C),
        "host" => {
            let inner = arg.map(|a| parse_selector_list(a, None));
            let spec = inner.iter().flatten().map(|s| s.spec).max().unwrap_or(0);
            (Simple::Host(inner), C + spec)
        }
        "host-context" => (Simple::Never, C),
        _ => return None,
    })
}

// ───────────────────────────── media queries ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaEnv {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub dark: bool,
    /// Whether the page is shown like those from before the standards: `Dom::quirks`.
    pub quirks: bool,
    /// For paper instead of the screen.
    pub print: bool,
}

pub fn media_matches(q: &str, env: &MediaEnv) -> bool {
    let q = q.trim();
    q.is_empty() || limits::flat(q, limits::BRACKETS) && split_top(q, b',').into_iter().any(|x| media_one(&split_ws(&x.to_ascii_lowercase()).join(" "), env))
}

fn media_one(q: &str, env: &MediaEnv) -> bool {
    let q = q.trim();
    if limits::deep() {
        return false;
    }
    if let Some(r) = q.strip_prefix("not ") {
        return !media_one(r, env);
    }
    let q = q.strip_prefix("only ").unwrap_or(q);
    let toks = split_ws(q);
    if toks.iter().any(|t| *t == "or") {
        let p = split_word(q, " or ");
        return p.len() > 1 && p.iter().any(|x| media_one(x, env));
    }
    if toks.iter().any(|t| *t == "and") {
        let p = split_word(q, " and ");
        return p.len() > 1 && p.iter().all(|x| media_one(x, env));
    }
    match q {
        "all" | "" => return true,
        "screen" => return !env.print,
        "print" => return env.print,
        _ => {}
    }
    let Some(inner) = q.strip_prefix('(').and_then(|r| r.strip_suffix(')')) else { return false };
    let inner = inner.trim();
    if inner.starts_with('(') || inner.starts_with("not ") {
        return media_one(inner, env);
    }
    media_feature(inner, env)
}

fn split_word<'a>(s: &'a str, w: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let (mut depth, mut st) = (0i32, 0);
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ' ' if depth == 0 && i >= st && s[i..].starts_with(w) => {
                out.push(&s[st..i]);
                st = i + w.len();
            }
            _ => {}
        }
    }
    out.push(&s[st..]);
    out
}

fn media_len(s: &str, env: &MediaEnv) -> Option<f32> {
    let lc = LenCtx { font: 16.0, root_font: 16.0, vw: env.width, vh: env.height };
    match crate::style::parse_len(s.trim(), &lc)? {
        crate::style::Len::Px(v) => Some(v),
        _ => None,
    }
}

/// Environment for resolving relative length units.
#[derive(Debug, Clone, Copy)]
pub struct LenCtx {
    pub font: f32,
    pub root_font: f32,
    pub vw: f32,
    pub vh: f32,
}

fn ratio(s: &str) -> Option<f32> {
    match s.split_once('/') {
        Some((a, b)) => Some(num(a.trim())? / num(b.trim())?),
        None => num(s.trim()),
    }
}

fn media_feature(f: &str, env: &MediaEnv) -> bool {
    let get = |n: &str| match n {
        "width" | "device-width" | "inline-size" => Some(env.width),
        "height" | "device-height" | "block-size" => Some(env.height),
        "aspect-ratio" => Some(env.width / env.height.max(1.0)),
        "resolution" | "-webkit-device-pixel-ratio" => Some(env.scale),
        _ => None,
    };
    let val = |n: &str, v: &str| -> Option<f32> {
        match n {
            "aspect-ratio" => ratio(v),
            "resolution" | "-webkit-device-pixel-ratio" => {
                let v = v.trim();
                if let Some(d) = v.strip_suffix("dpi") {
                    return num(d).map(|d| d / 96.0);
                }
                num(v.trim_end_matches("dppx").trim_end_matches('x'))
            }
            _ => media_len(v, env),
        }
    };
    if let Some((n, v)) = f.split_once(':') {
        let (n, v) = (n.trim(), v.trim());
        let (base, mode) = if let Some(b) = n.strip_prefix("min-") {
            (b, 1)
        } else if let Some(b) = n.strip_prefix("max-") {
            (b, -1)
        } else if let Some(b) = n.strip_prefix("-webkit-min-") {
            (if b == "device-pixel-ratio" { "resolution" } else { b }, 1)
        } else {
            (n, 0)
        };
        if let Some(cur) = get(base) {
            let Some(v) = val(base, v) else { return false };
            return match mode {
                1 => cur >= v - 0.01,
                -1 => cur <= v + 0.01,
                _ => (cur - v).abs() < 0.01,
            };
        }
        return match n {
            "orientation" => (v == "landscape") == (env.width >= env.height),
            "prefers-color-scheme" => (v == "dark") == env.dark,
            "hover" | "any-hover" => v == "hover",
            "pointer" | "any-pointer" => v == "fine",
            "prefers-reduced-motion" | "prefers-contrast" | "prefers-reduced-transparency" | "prefers-reduced-data" => v == "no-preference",
            "display-mode" => v == "browser",
            "scripting" => v == "enabled",
            "update" => (v == "none") == env.print && v != "slow",
            "color-gamut" => v == "srgb",
            "forced-colors" | "inverted-colors" => v == "none",
            _ => false,
        };
    }
    // Range syntax: `width >= 600px`, `400px <= width < 900px`.
    let ops = ["<=", ">=", "<", ">", "="];
    let mut toks: Vec<String> = Vec::new();
    let mut rest = f;
    loop {
        let hit = ops.iter().filter_map(|o| rest.find(o).map(|i| (i, *o))).min_by_key(|(i, o)| (*i, 3 - o.len()));
        match hit {
            Some((i, o)) => {
                toks.push(rest[..i].trim().to_string());
                toks.push(o.to_string());
                rest = &rest[i + o.len()..];
            }
            None => {
                toks.push(rest.trim().to_string());
                break;
            }
        }
    }
    if toks.len() == 1 {
        return match f {
            "hover" | "any-hover" | "pointer" | "color" | "width" | "height" | "scripting" => true,
            "-oxide-quirks" => env.quirks,
            _ => false,
        };
    }
    let feature = toks.iter().step_by(2).find(|t| get(t).is_some()).cloned();
    let Some(feature) = feature else { return false };
    let num = |t: &str| get(t).or_else(|| val(&feature, t));
    toks.windows(3).step_by(2).all(|w| {
        let (Some(a), Some(b)) = (num(&w[0]), num(&w[2])) else { return false };
        match w[1].as_str() {
            "<=" => a <= b + 0.01,
            ">=" => a >= b - 0.01,
            "<" => a < b,
            ">" => a > b,
            _ => (a - b).abs() < 0.01,
        }
    })
}

// ───────────────────────────── values ─────────────────────────────

pub fn unquote(s: &str) -> Option<String> {
    let s = s.trim();
    let q = s.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    Some(unescape(s[1..].strip_suffix(q).unwrap_or(&s[1..])))
}

/// A string or name without its backslashes.
pub fn unescape(inner: &str) -> String {
    if !inner.contains('\\') {
        return inner.to_string();
    }
    let mut out = String::new();
    let mut it = inner.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 && it.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
            hex.push(it.next().unwrap());
        }
        if hex.is_empty() {
            match it.next() {
                Some('\n') | None => {}
                Some(c) => out.push(c),
            }
        } else {
            out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}'));
            if it.peek().is_some_and(|c| c.is_whitespace()) {
                it.next();
            }
        }
    }
    out
}

pub fn parse_url(v: &str) -> Option<String> {
    let i = v.find("url(")?;
    let rest = &v[i + 4..];
    let t = rest.trim_start();
    let u = if t.starts_with(['"', '\'']) {
        let q = t.as_bytes()[0] as char;
        let e = t[1..].find(q)?;
        unquote(&t[..e + 2])?
    } else {
        rest[..rest.find(')')?].trim().to_string()
    };
    if u.is_empty() { None } else { Some(u) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    pub fn fade(self, o: f32) -> Self {
        Color { a: (self.a as f32 * o).round().clamp(0.0, 255.0) as u8, ..self }
    }
    pub fn css(self) -> String {
        if self.a == 255 {
            format!("rgb({}, {}, {})", self.r, self.g, self.b)
        } else {
            let a = (self.a as f32 / 255.0 * 1000.0).round() / 1000.0;
            format!("rgba({}, {}, {}, {})", self.r, self.g, self.b, a)
        }
    }
}

fn channel(s: &str, max: f32) -> Option<f32> {
    let s = s.trim();
    if s == "none" {
        return Some(0.0);
    }
    if s.contains('(') {
        return crate::style::calc_number(s).or_else(|| Some(crate::style::calc_percent(s)? / 100.0 * max));
    }
    match s.strip_suffix('%') {
        Some(p) => Some(num(p)? / 100.0 * max),
        None => num(s),
    }
}

/// Hue in degrees.
fn hue(s: &str) -> Option<f32> {
    match s {
        "none" => Some(0.0),
        _ if s.contains('(') => crate::style::calc_number(s),
        _ => angle(s),
    }
}

/// Names and values of the parts of a colour as the function `f` takes them, for `rgb(from red r g b)`.
fn channels(f: &str, c: Color) -> Option<([&'static str; 3], [f32; 3])> {
    let v = [c.r, c.g, c.b].map(|x| x as f32 / 255.0);
    let lin = v.map(|x| if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) });
    let dot = |m: [f32; 3]| m[0] * lin[0] + m[1] * lin[1] + m[2] * lin[2];
    let polar = |l: f32, a: f32, b: f32| [l, a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.0)];
    let (hi, lo) = (v[0].max(v[1]).max(v[2]), v[0].min(v[1]).min(v[2]));
    let h = match hi - lo {
        0.0 => 0.0,
        d if hi == v[0] => ((v[1] - v[2]) / d).rem_euclid(6.0) * 60.0,
        d if hi == v[1] => ((v[2] - v[0]) / d + 2.0) * 60.0,
        d => ((v[0] - v[1]) / d + 4.0) * 60.0,
    };
    Some(match f {
        "rgb" | "rgba" => (["r", "g", "b"], v.map(|x| x * 255.0)),
        "color" => (["r", "g", "b"], v),
        "hsl" | "hsla" => {
            let l = (hi + lo) / 2.0;
            let s = if hi == lo { 0.0 } else { (hi - lo) / (1.0 - (2.0 * l - 1.0).abs()) };
            (["h", "s", "l"], [h, s * 100.0, l * 100.0])
        }
        "hwb" => (["h", "w", "b"], [h, lo * 100.0, (1.0 - hi) * 100.0]),
        "oklab" | "oklch" => {
            let k = [[0.412_221_46, 0.536_332_55, 0.051_445_995], [0.211_903_5, 0.680_699_5, 0.107_396_96], [0.088_302_46, 0.281_718_85, 0.629_978_7]].map(|m| dot(m).cbrt());
            let l = 0.210_454_26 * k[0] + 0.793_617_8 * k[1] - 0.004_072_047 * k[2];
            let a = 1.977_998_5 * k[0] - 2.428_592_2 * k[1] + 0.450_593_7 * k[2];
            let b = 0.025_904_037 * k[0] + 0.782_771_77 * k[1] - 0.808_675_77 * k[2];
            if f == "oklab" { (["l", "a", "b"], [l, a, b]) } else { (["l", "c", "h"], polar(l, a, b)) }
        }
        "lab" | "lch" => {
            let g = |t: f32| if t > 216.0 / 24389.0 { t.cbrt() } else { t * 7.787_037 + 16.0 / 116.0 };
            let x = g(dot([0.436_074_7, 0.385_064_9, 0.143_080_4]) / 0.96422);
            let y = g(dot([0.222_504_5, 0.716_878_6, 0.060_616_9]));
            let z = g(dot([0.013_932_2, 0.097_104_5, 0.714_173_3]) / 0.82521);
            let (l, a, b) = (116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z));
            if f == "lab" { (["l", "a", "b"], [l, a, b]) } else { (["l", "c", "h"], polar(l, a, b)) }
        }
        _ => return None,
    })
}

fn from_linear(r: f32, g: f32, b: f32, a: f32) -> Color {
    let f = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        let v = if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        (v * 255.0).round() as u8
    };
    Color::rgba(f(r), f(g), f(b), (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

thread_local! {
    /// Whether the element whose styles are computed is a dark one.
    static DARK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Chooses what `light-dark()` and the names of system colours stand for. Returns what held before.
pub fn set_dark(on: bool) -> bool {
    DARK.replace(on)
}
/// The colour behind a page and that of its text.
pub fn canvas(dark: bool) -> (Color, Color) {
    if dark { (Color::rgb(18, 18, 18), Color::WHITE) } else { (Color::WHITE, Color::BLACK) }
}

/// Parses a color; `currentcolor` yields `None` and must be handled by the caller.
pub fn parse_color(raw: &str) -> Option<Color> {
    let s = raw.trim();
    // Each of the colors inside `color-mix()` comes back here.
    if s.len() > 200 && !limits::flat(s, 10) {
        return None;
    }
    if let Some(h) = s.strip_prefix('#') {
        if !h.is_ascii() {
            return None;
        }
        let n = |i: usize, l: usize| u8::from_str_radix(h.get(i..i + l)?, 16).ok();
        return match h.len() {
            3 | 4 => Some(Color::rgba(
                n(0, 1)? * 17,
                n(1, 1)? * 17,
                n(2, 1)? * 17,
                if h.len() == 4 { n(3, 1)? * 17 } else { 255 },
            )),
            6 | 8 => Some(Color::rgba(n(0, 2)?, n(2, 2)?, n(4, 2)?, if h.len() == 8 { n(6, 2)? } else { 255 })),
            _ => None,
        };
    }
    let s = s.to_ascii_lowercase();
    if let Some(p) = s.find('(') {
        let f = &s[..p];
        let inner = s[p + 1..].strip_suffix(')')?;
        if f == "light-dark" {
            let [light, dark] = split_top(inner, b',').try_into().ok()?;
            let (light, dark) = (parse_color(light)?, parse_color(dark)?);
            return Some(if DARK.get() { dark } else { light });
        }
        if f == "color-mix" {
            let parts = split_top(inner, b',');
            let one = |x: &str| -> Option<(Color, Option<f32>)> {
                let t = split_ws(x);
                let pct = t.iter().find_map(|t| if t.starts_with("calc(") { crate::style::calc_percent(t) } else { num(t.strip_suffix('%')?) });
                let c = t.iter().find(|t| !t.ends_with('%') && !t.starts_with("calc("))?;
                Some((parse_color(c)?, pct))
            };
            let (c1, p1) = one(parts.get(1)?)?;
            let (c2, p2) = one(parts.get(2)?)?;
            let w1 = p1.unwrap_or_else(|| 100.0 - p2.unwrap_or(50.0)) / 100.0;
            let (a1, a2) = (c1.a as f32 * w1, c2.a as f32 * (1.0 - w1));
            let a = a1 + a2;
            let m = |x: u8, y: u8| if a > 0.0 { ((x as f32 * a1 + y as f32 * a2) / a).round() as u8 } else { 0 };
            return Some(Color::rgba(m(c1.r, c2.r), m(c1.g, c2.g), m(c1.b, c2.b), a.round() as u8));
        }
        let mut v: Vec<&str> = split_top(inner, b',').into_iter().flat_map(|p| split_top(p, b'/')).flat_map(crate::style::words).collect();
        // `from` and a colour: the names of its parts stand for their values.
        let mut parts = vec![];
        if v.first() == Some(&"from") {
            let of = parse_color(v.get(1)?)?;
            let (names, is) = channels(f, of)?;
            let known = |w: &str| if w == "alpha" { Some(of.a as f32 / 255.0) } else { names.iter().position(|n| *n == w).map(|i| is[i]) };
            for t in &v[2..] {
                let mut out = String::new();
                for w in t.split_inclusive(|c: char| !c.is_ascii_alphanumeric()) {
                    let word = w.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
                    match known(word) {
                        Some(x) => out += &format!("{x:.6}{}", &w[word.len()..]),
                        None => out += w,
                    }
                }
                parts.push(out);
            }
            if parts.len() == if f == "color" { 4 } else { 3 } {
                parts.push(format!("{}", of.a as f32 / 255.0));
            }
            v = parts.iter().map(String::as_str).collect();
        }
        let (v, srgb) = if f == "color" { (v.get(1..)?.to_vec(), true) } else { (v, false) };
        if !matches!(v.len(), 3 | 4) {
            return None;
        }
        let a = v.get(3).map_or(Some(1.0), |x| channel(x, 1.0))?.clamp(0.0, 1.0);
        let a8 = (a * 255.0).round() as u8;
        return match f {
            "rgb" | "rgba" => {
                let c = |i: usize| channel(v[i], 255.0).map(|x| x.round().clamp(0.0, 255.0) as u8);
                Some(Color::rgba(c(0)?, c(1)?, c(2)?, a8))
            }
            "color" if srgb => {
                let c = |i: usize| channel(v[i], 1.0).map(|x| (x * 255.0).round().clamp(0.0, 255.0) as u8);
                Some(Color::rgba(c(0)?, c(1)?, c(2)?, a8))
            }
            "hsl" | "hsla" | "hwb" => {
                let h = hue(v[0])?.rem_euclid(360.0);
                let p = |x: &str| channel(x, 100.0).map(|x| (x / 100.0).clamp(0.0, 1.0));
                let (x, y) = (p(v[1])?, p(v[2])?);
                let (r, g, b) = if f == "hwb" {
                    let (r, g, b) = hsl(h, 1.0, 0.5);
                    let k = (1.0 - x - y).max(0.0);
                    (r * k + x, g * k + x, b * k + x)
                } else {
                    hsl(h, x, y)
                };
                let c = |x: f32| (x * 255.0).round().clamp(0.0, 255.0) as u8;
                Some(Color::rgba(c(r), c(g), c(b), a8))
            }
            "oklch" | "oklab" => {
                let l = channel(v[0], 1.0)?;
                let (aa, bb) = if f == "oklch" {
                    let c = channel(v[1], 0.4)?;
                    let h = hue(v[2])?.to_radians();
                    (c * h.cos(), c * h.sin())
                } else {
                    (channel(v[1], 0.4)?, channel(v[2], 0.4)?)
                };
                let l_ = (l + 0.396_337_78 * aa + 0.215_803_76 * bb).powi(3);
                let m_ = (l - 0.105_561_346 * aa - 0.063_854_17 * bb).powi(3);
                let s_ = (l - 0.089_484_18 * aa - 1.291_485_5 * bb).powi(3);
                Some(from_linear(
                    4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_,
                    -1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_4 * s_,
                    -0.004_196_086 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_,
                    a,
                ))
            }
            "lab" | "lch" => {
                let l = channel(v[0], 100.0)?;
                let (aa, bb) = if f == "lch" {
                    let c = channel(v[1], 150.0)?;
                    let h = hue(v[2])?.to_radians();
                    (c * h.cos(), c * h.sin())
                } else {
                    (channel(v[1], 125.0)?, channel(v[2], 125.0)?)
                };
                let fy = (l + 16.0) / 116.0;
                let g = |t: f32| if t > 6.0 / 29.0 { t.powi(3) } else { (t - 16.0 / 116.0) * 0.128_418_55 };
                let (x, y, z) = (0.96422 * g(fy + aa / 500.0), g(fy), 0.82521 * g(fy - bb / 200.0));
                Some(from_linear(
                    3.1339 * x - 1.6169 * y - 0.4906 * z,
                    -0.9788 * x + 1.9161 * y + 0.0335 * z,
                    0.0719 * x - 0.2290 * y + 1.4052 * z,
                    a,
                ))
            }
            _ => None,
        };
    }
    named_color(&s)
}

/// A number as it is written in style sheets. Rust also reads words like `NaN` and `inf`.
pub fn num(s: &str) -> Option<f32> {
    let s = s.trim();
    if !s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-' | b'e' | b'E')) {
        return None;
    }
    s.parse().ok().map(within)
}

/// The nearest number that can be calculated with.
pub fn within(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-1e9, 1e9) }
}

pub fn angle(s: &str) -> Option<f32> {
    let s = s.trim();
    let n = |x: &str| num(x.trim());
    if let Some(v) = s.strip_suffix("grad") {
        return Some(n(v)? * 0.9);
    }
    if let Some(v) = s.strip_suffix("turn") {
        return Some(n(v)? * 360.0);
    }
    if let Some(v) = s.strip_suffix("rad") {
        return Some(n(v)?.to_degrees());
    }
    n(s.trim_end_matches("deg"))
}

fn hsl(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let f = |n: f32| {
        let k = (n + h / 30.0) % 12.0;
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (f(0.0), f(8.0), f(4.0))
}

fn named_color(s: &str) -> Option<Color> {
    const T: &[(&str, u32)] = &[
        ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4), ("azure", 0xf0ffff),
        ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0), ("blanchedalmond", 0xffebcd), ("blue", 0x0000ff),
        ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a), ("burlywood", 0xdeb887), ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00),
        ("chocolate", 0xd2691e), ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed), ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c),
        ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b), ("darkgray", 0xa9a9a9),
        ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9), ("darkkhaki", 0xbdb76b), ("darkmagenta", 0x8b008b), ("darkolivegreen", 0x556b2f),
        ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc), ("darkred", 0x8b0000), ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f),
        ("darkslateblue", 0x483d8b), ("darkslategray", 0x2f4f4f), ("darkslategrey", 0x2f4f4f), ("darkturquoise", 0x00ced1), ("darkviolet", 0x9400d3),
        ("deeppink", 0xff1493), ("deepskyblue", 0x00bfff), ("dimgray", 0x696969), ("dimgrey", 0x696969), ("dodgerblue", 0x1e90ff),
        ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22), ("fuchsia", 0xff00ff), ("gainsboro", 0xdcdcdc),
        ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700), ("goldenrod", 0xdaa520), ("gray", 0x808080), ("green", 0x008000),
        ("greenyellow", 0xadff2f), ("grey", 0x808080), ("honeydew", 0xf0fff0), ("hotpink", 0xff69b4), ("indianred", 0xcd5c5c),
        ("indigo", 0x4b0082), ("ivory", 0xfffff0), ("khaki", 0xf0e68c), ("lavender", 0xe6e6fa), ("lavenderblush", 0xfff0f5),
        ("lawngreen", 0x7cfc00), ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6), ("lightcoral", 0xf08080), ("lightcyan", 0xe0ffff),
        ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3), ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3), ("lightpink", 0xffb6c1),
        ("lightsalmon", 0xffa07a), ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899), ("lightslategrey", 0x778899),
        ("lightsteelblue", 0xb0c4de), ("lightyellow", 0xffffe0), ("lime", 0x00ff00), ("limegreen", 0x32cd32), ("linen", 0xfaf0e6),
        ("magenta", 0xff00ff), ("maroon", 0x800000), ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd), ("mediumorchid", 0xba55d3),
        ("mediumpurple", 0x9370db), ("mediumseagreen", 0x3cb371), ("mediumslateblue", 0x7b68ee), ("mediumspringgreen", 0x00fa9a), ("mediumturquoise", 0x48d1cc),
        ("mediumvioletred", 0xc71585), ("midnightblue", 0x191970), ("mintcream", 0xf5fffa), ("mistyrose", 0xffe4e1), ("moccasin", 0xffe4b5),
        ("navajowhite", 0xffdead), ("navy", 0x000080), ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23),
        ("orange", 0xffa500), ("orangered", 0xff4500), ("orchid", 0xda70d6), ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98),
        ("paleturquoise", 0xafeeee), ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5), ("peachpuff", 0xffdab9), ("peru", 0xcd853f),
        ("pink", 0xffc0cb), ("plum", 0xdda0dd), ("powderblue", 0xb0e0e6), ("purple", 0x800080), ("rebeccapurple", 0x663399),
        ("red", 0xff0000), ("rosybrown", 0xbc8f8f), ("royalblue", 0x4169e1), ("saddlebrown", 0x8b4513), ("salmon", 0xfa8072),
        ("sandybrown", 0xf4a460), ("seagreen", 0x2e8b57), ("seashell", 0xfff5ee), ("sienna", 0xa0522d), ("silver", 0xc0c0c0),
        ("skyblue", 0x87ceeb), ("slateblue", 0x6a5acd), ("slategray", 0x708090), ("slategrey", 0x708090), ("snow", 0xfffafa),
        ("springgreen", 0x00ff7f), ("steelblue", 0x4682b4), ("tan", 0xd2b48c), ("teal", 0x008080), ("thistle", 0xd8bfd8),
        ("tomato", 0xff6347), ("turquoise", 0x40e0d0), ("violet", 0xee82ee), ("wheat", 0xf5deb3), ("white", 0xffffff),
        ("whitesmoke", 0xf5f5f5), ("yellow", 0xffff00), ("yellowgreen", 0x9acd32),
        ("canvas", 0xffffff), ("canvastext", 0), ("linktext", 0x0000ee), ("buttonface", 0xefefef), ("buttontext", 0),
        ("field", 0xffffff), ("fieldtext", 0), ("graytext", 0x808080), ("highlight", 0x3390ff), ("highlighttext", 0xffffff),
        ("buttonborder", 0x767676), ("accentcolor", 0x0075ff), ("accentcolortext", 0xffffff), ("activetext", 0xff0000), ("visitedtext", 0x551a8b), ("mark", 0xffff00), ("marktext", 0),
        ("selecteditem", 0x3390ff), ("selecteditemtext", 0xffffff), ("-webkit-focus-ring-color", 0x101010), ("-webkit-link", 0x0000ee), ("-webkit-text", 0), ("-webkit-activelink", 0xff0000),
        // Names of earlier systems.
        ("window", 0xffffff), ("windowtext", 0), ("windowframe", 0x767676), ("background", 0xffffff), ("menu", 0xffffff), ("menutext", 0), ("infobackground", 0xffffff), ("infotext", 0), ("scrollbar", 0xffffff),
        ("threedface", 0xefefef), ("threedhighlight", 0x767676), ("threedlightshadow", 0x767676), ("threedshadow", 0x767676), ("threeddarkshadow", 0x767676), ("buttonhighlight", 0xefefef), ("buttonshadow", 0xefefef),
        ("activeborder", 0x767676), ("inactiveborder", 0x767676), ("activecaption", 0xffffff), ("inactivecaption", 0xffffff), ("captiontext", 0), ("inactivecaptiontext", 0x808080), ("appworkspace", 0xffffff),
    ];
    if s == "transparent" {
        return Some(Color::TRANSPARENT);
    }
    const NIGHT: &[(&str, u32)] = &[
        ("canvas", 0x121212), ("canvastext", 0xffffff), ("linktext", 0x9e9eff), ("visitedtext", 0xd0adf0), ("buttonface", 0x6b6b6b), ("buttontext", 0xffffff), ("buttonborder", 0x858585),
        ("field", 0x3b3b3b), ("fieldtext", 0xffffff), ("selecteditem", 0x99c8ff), ("selecteditemtext", 0x3b3b3b), ("-webkit-link", 0x9e9eff), ("-webkit-text", 0xffffff),
    ];
    let night = NIGHT.iter().filter(|_| DARK.get());
    night.chain(T).find(|(n, _)| *n == s).map(|(_, v)| Color::rgb((v >> 16) as u8, (v >> 8) as u8, *v as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENV: MediaEnv = MediaEnv { width: 1280.0, height: 800.0, scale: 1.0, dark: false, quirks: false, print: false };

    #[test]
    fn selectors_specificity_and_nesting() {
        let s = parse_stylesheet(
            "/* c */ div > p.lead, #hero:not(.x) { color: red; margin: 12px !important }
             .card { padding: 1px; &:hover { color: blue } > .t { color: green } @media (min-width: 600px) { padding: 2px } }",
        );
        assert_eq!(s.rules[0].selectors.len(), 2);
        assert_eq!(s.rules[0].selectors[0].spec, (1 << 10) + 2);
        assert_eq!(s.rules[0].selectors[1].spec, (1 << 20) + (1 << 10));
        assert!(s.rules[0].decls[1].important);
        assert_eq!(s.rules.len(), 5);
        assert_eq!(s.rules[3].selectors[0].parts[0].1, Comb::Child);
        assert_eq!(s.rules[4].media.len(), 1);
    }

    #[test]
    fn media_queries() {
        let e0 = MediaEnv { width: 1000.0, height: 800.0, scale: 1.0, dark: false, quirks: false, print: false };
        assert!(media_matches("only screen\nand (min-width : 300px)", &e0));
        assert!(!media_matches("and (min-width:1px)", &e0));
        for (q, want) in [
            ("screen and (min-width: 1000px)", true),
            ("(max-width: 1000px)", false),
            ("print", false),
            ("not print", true),
            ("(400px <= width < 1280px)", false),
            ("(width >= 80em)", true),
            ("print, (orientation: landscape)", true),
            ("(prefers-color-scheme: dark)", false),
            ("(min-width: 100px) and ((hover: none) or (pointer: fine))", true),
        ] {
            assert_eq!(media_matches(q, &ENV), want, "{q}");
        }
        assert!(supports("(display: grid) and (not (display: masonry))"));
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#f97316"), Some(Color::rgb(249, 115, 22)));
        assert_eq!(parse_color("rgb(10 20 30 / 50%)"), Some(Color::rgba(10, 20, 30, 128)));
        assert_eq!(parse_color("hsl(120, 100%, 50%)"), Some(Color::rgb(0, 255, 0)));
        assert_eq!(parse_color("oklch(1 0 0)"), Some(Color::WHITE));
        assert_eq!(parse_color("nope"), None);
    }
}

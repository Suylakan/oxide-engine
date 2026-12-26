use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::css::{Color, parse_color};
use crate::dom::Node;
use crate::html::parse_html;
use crate::js::ast::{
    AssignOp, BinaryOp, ClassField, ClassMethod, Expr, MethodKind, ObjectProp, Param, Pattern,
    Stmt, UnaryOp,
};
use crate::js::parser::{parse_expression_str, parse_script};
use crate::js::regex::OxideRegex;
use crate::net::fetch_text;
use tiny_skia::{
    Color as SkColor, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect as SkRect,
    Stroke, Transform,
};

const MAX_STEPS: usize = 1_000_000;
#[cfg(debug_assertions)]
const MAX_CALL_DEPTH: usize = 96;
#[cfg(not(debug_assertions))]
const MAX_CALL_DEPTH: usize = 256;

#[derive(Debug)]
pub struct Scope {
    pub vars: HashMap<String, JsValue>,
    pub parent: Option<ScopeRef>,
    pub is_fn_scope: bool,
}

pub type ScopeRef = Rc<RefCell<Scope>>;

impl Scope {
    fn new(parent: Option<ScopeRef>, is_fn_scope: bool) -> ScopeRef {
        Rc::new(RefCell::new(Self {
            vars: HashMap::new(),
            parent,
            is_fn_scope,
        }))
    }

    fn get(scope: &ScopeRef, name: &str) -> Option<JsValue> {
        let mut cur = Some(scope.clone());
        while let Some(s) = cur {
            let borrow = s.borrow();
            if let Some(v) = borrow.vars.get(name) {
                return Some(v.clone());
            }
            cur = borrow.parent.clone();
        }
        None
    }

    fn set(scope: &ScopeRef, global: &ScopeRef, name: &str, val: JsValue) {
        let mut cur = Some(scope.clone());
        while let Some(s) = cur {
            let found = s.borrow().vars.contains_key(name);
            if found {
                s.borrow_mut().vars.insert(name.to_string(), val);
                return;
            }
            let next = s.borrow().parent.clone();
            cur = next;
        }
        global.borrow_mut().vars.insert(name.to_string(), val);
    }
}

#[derive(Debug, Clone)]
pub enum PromiseState {
    Pending,
    Fulfilled(Box<JsValue>),
    Rejected(Box<JsValue>),
}

#[derive(Debug, Clone)]
pub enum JsValue {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Rc<RefCell<Vec<JsValue>>>),
    Object(Rc<RefCell<HashMap<String, JsValue>>>),
    Function {
        name: Option<String>,
        params: Vec<Param>,
        body: Vec<Stmt>,
        closure: ScopeRef,
        is_async: bool,
        is_generator: bool,
        props: Rc<RefCell<HashMap<String, JsValue>>>,
    },
    Generator {
        values: Rc<RefCell<Vec<JsValue>>>,
        index: Rc<RefCell<usize>>,
    },
    DateInstance(i64),
    BoundFunction {
        func: Box<JsValue>,
        this_arg: Box<JsValue>,
        bound_args: Vec<JsValue>,
    },
    Class {
        name: String,
        parent: Option<String>,
        methods: Vec<ClassMethod>,
        fields: Vec<ClassField>,
        statics: Rc<RefCell<HashMap<String, JsValue>>>,
        closure: ScopeRef,
    },
    Map(Rc<RefCell<Vec<(JsValue, JsValue)>>>),
    Set(Rc<RefCell<Vec<JsValue>>>),
    Symbol(u64, String),
    RegExp(Rc<RefCell<OxideRegex>>),
    Proxy {
        target: Box<JsValue>,
        handler: Box<JsValue>,
    },
    UrlSearchParams(Rc<RefCell<Vec<(String, String)>>>),
    Uint8Array(Rc<RefCell<Vec<u8>>>),
    MutationObserver(u64),
    Promise(Rc<RefCell<PromiseState>>),
    NativeFn(String),
    /// Global `window` proxy pointing directly to the global scope.
    Window,
    DomNode(u64),
    DomStyle(u64),
    DomClassList(u64),
    Canvas2D(u64),
    Document,
    Console,
    Math,
    LocalStorage,
    Json,
    Date,
    Performance,
    HistoryObj,
    ObjectStatic,
    ArrayStatic,
    NumberStatic,
    StringStatic,
    PromiseStatic,
    MapStatic,
    SetStatic,
    SymbolStatic,
    RegExpStatic,
    ProxyStatic,
    UrlStatic,
    UrlSearchParamsStatic,
    DomParserStatic,
    MutationObserverStatic,
    CustomElements,
    XhrStatic,
    HtmlElementBase,
    ErrorStatic(String),
    EventStatic(bool),
    FunctionStatic,
    ArrayBufferStatic,
    Uint8ArrayStatic,
    TextEncoderStatic,
    TextDecoderStatic,
    AbortControllerStatic,
    CryptoObj,
    HeadersStatic,
    FormDataStatic,
    BlobStatic,
    ResponseStatic,
    RequestStatic,
    ObserverStubStatic,
    IntlObj,
    ReflectObj,
    TrustedTypesObj,
    CssStyleSheetStatic,
}

impl JsValue {
    pub fn is_truthy(&self) -> bool {
        match self {
            JsValue::Undefined | JsValue::Null => false,
            JsValue::Bool(b) => *b,
            JsValue::Number(n) => *n != 0.0 && !n.is_nan(),
            JsValue::String(s) => !s.is_empty(),
            _ => true,
        }
    }

    pub fn to_number(&self) -> f64 {
        match self {
            JsValue::Number(n) => *n,
            JsValue::Bool(true) => 1.0,
            JsValue::Bool(false) | JsValue::Null => 0.0,
            JsValue::String(s) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
            _ => f64::NAN,
        }
    }

    pub fn to_js_string(&self) -> String {
        match self {
            JsValue::Undefined => "undefined".to_string(),
            JsValue::Null => "null".to_string(),
            JsValue::Bool(b) => b.to_string(),
            JsValue::Number(n) => {
                if n.is_nan() {
                    "NaN".to_string()
                } else if n.is_infinite() {
                    if *n > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
                } else if (n.fract()).abs() < 1e-12 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    format!("{n}")
                }
            }
            JsValue::String(s) => s.clone(),
            JsValue::Array(arr) => arr
                .borrow()
                .iter()
                .map(|v| v.to_js_string())
                .collect::<Vec<_>>()
                .join(","),
            JsValue::DomNode(uid) => format!("[DomNode #{uid}]"),
            JsValue::DomStyle(_) => "[CSSStyleDeclaration]".to_string(),
            JsValue::DomClassList(_) => "[DOMTokenList]".to_string(),
            JsValue::Canvas2D(_) => "[object CanvasRenderingContext2D]".to_string(),
            JsValue::Document => "[object Document]".to_string(),
            JsValue::Window => "[object Window]".to_string(),
            JsValue::Console => "[object Console]".to_string(),
            JsValue::Math => "[object Math]".to_string(),
            JsValue::LocalStorage => "[object Storage]".to_string(),
            JsValue::Json => "[object JSON]".to_string(),
            JsValue::Date => "[object Date]".to_string(),
            JsValue::ObjectStatic => "[Function: Object]".to_string(),
            JsValue::ArrayStatic => "[Function: Array]".to_string(),
            JsValue::NumberStatic => "[Function: Number]".to_string(),
            JsValue::StringStatic => "[Function: String]".to_string(),
            JsValue::DateInstance(ms) => format_iso_date(*ms),
            JsValue::Generator { .. } => "[object Generator]".to_string(),
            JsValue::PromiseStatic => "[Function: Promise]".to_string(),
            JsValue::MapStatic => "[Function: Map]".to_string(),
            JsValue::SetStatic => "[Function: Set]".to_string(),
            JsValue::SymbolStatic => "[Function: Symbol]".to_string(),
            JsValue::RegExpStatic => "[Function: RegExp]".to_string(),
            JsValue::ProxyStatic => "[Function: Proxy]".to_string(),
            JsValue::UrlStatic => "[Function: URL]".to_string(),
            JsValue::UrlSearchParamsStatic => "[Function: URLSearchParams]".to_string(),
            JsValue::DomParserStatic => "[Function: DOMParser]".to_string(),
            JsValue::MutationObserverStatic => "[Function: MutationObserver]".to_string(),
            JsValue::Performance => "[object Performance]".to_string(),
            JsValue::HistoryObj => "[object History]".to_string(),
            JsValue::Proxy { .. } => "[object Proxy]".to_string(),
            JsValue::UrlSearchParams(pairs) => pairs
                .borrow()
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&"),
            JsValue::Uint8Array(buf) => buf
                .borrow()
                .iter()
                .map(|b| b.to_string())
                .collect::<Vec<_>>()
                .join(","),
            JsValue::ErrorStatic(name) => format!("[Function: {name}]"),
            JsValue::EventStatic(custom) => {
                if *custom { "[Function: CustomEvent]" } else { "[Function: Event]" }.to_string()
            }
            JsValue::FunctionStatic => "[Function: Function]".to_string(),
            JsValue::ArrayBufferStatic => "[Function: ArrayBuffer]".to_string(),
            JsValue::Uint8ArrayStatic => "[Function: Uint8Array]".to_string(),
            JsValue::TextEncoderStatic => "[Function: TextEncoder]".to_string(),
            JsValue::TextDecoderStatic => "[Function: TextDecoder]".to_string(),
            JsValue::AbortControllerStatic => "[Function: AbortController]".to_string(),
            JsValue::CryptoObj => "[object Crypto]".to_string(),
            JsValue::HeadersStatic => "[Function: Headers]".to_string(),
            JsValue::FormDataStatic => "[Function: FormData]".to_string(),
            JsValue::BlobStatic => "[Function: Blob]".to_string(),
            JsValue::ResponseStatic => "[Function: Response]".to_string(),
            JsValue::RequestStatic => "[Function: Request]".to_string(),
            JsValue::ObserverStubStatic => "[Function: Observer]".to_string(),
            JsValue::IntlObj => "[object Intl]".to_string(),
            JsValue::ReflectObj => "[object Reflect]".to_string(),
            JsValue::TrustedTypesObj => "[object TrustedTypePolicyFactory]".to_string(),
            JsValue::CssStyleSheetStatic => "[Function: CSSStyleSheet]".to_string(),
            JsValue::Symbol(_, desc) => format!("Symbol({desc})"),
            JsValue::RegExp(re) => format!("/{}/", re.borrow().pattern),
            JsValue::MutationObserver(_) => "[object MutationObserver]".to_string(),
            JsValue::CustomElements => "[object CustomElementRegistry]".to_string(),
            JsValue::XhrStatic => "[Function: XMLHttpRequest]".to_string(),
            JsValue::HtmlElementBase => "[class HTMLElement]".to_string(),
            JsValue::Map(_) => "[object Map]".to_string(),
            JsValue::Set(_) => "[object Set]".to_string(),
            JsValue::Promise(_) => "[object Promise]".to_string(),
            JsValue::Class { name, .. } => format!("[class {name}]"),
            JsValue::Object(map) => {
                let m = map.borrow();
                if let Some(name) = m.get("name").map(|v| v.to_js_string()) {
                    if name.ends_with("Error") {
                        let msg = m.get("message").map(|v| v.to_js_string()).unwrap_or_default();
                        return if msg.is_empty() {
                            name
                        } else {
                            format!("{name}: {msg}")
                        };
                    }
                }
                "[object Object]".to_string()
            }
            JsValue::Function { .. } | JsValue::BoundFunction { .. } | JsValue::NativeFn(_) => {
                "[Function]".to_string()
            }
        }
    }

    fn type_of(&self) -> &'static str {
        match self {
            JsValue::Undefined => "undefined",
            JsValue::Null => "object",
            JsValue::Bool(_) => "boolean",
            JsValue::Number(_) => "number",
            JsValue::String(_) => "string",
            JsValue::Symbol(_, _) => "symbol",
            JsValue::Function { .. }
            | JsValue::BoundFunction { .. }
            | JsValue::NativeFn(_)
            | JsValue::Class { .. }
            | JsValue::ObjectStatic
            | JsValue::ArrayStatic
            | JsValue::NumberStatic
            | JsValue::StringStatic
            | JsValue::PromiseStatic
            | JsValue::MapStatic
            | JsValue::SetStatic
            | JsValue::SymbolStatic
            | JsValue::RegExpStatic
            | JsValue::ProxyStatic
            | JsValue::UrlStatic
            | JsValue::UrlSearchParamsStatic
            | JsValue::DomParserStatic
            | JsValue::MutationObserverStatic
            | JsValue::ErrorStatic(_)
            | JsValue::EventStatic(_)
            | JsValue::FunctionStatic
            | JsValue::ArrayBufferStatic
            | JsValue::Uint8ArrayStatic
            | JsValue::TextEncoderStatic
            | JsValue::TextDecoderStatic
            | JsValue::AbortControllerStatic
            | JsValue::HeadersStatic
            | JsValue::FormDataStatic
            | JsValue::BlobStatic
            | JsValue::ResponseStatic
            | JsValue::RequestStatic
            | JsValue::ObserverStubStatic
            | JsValue::CssStyleSheetStatic
            | JsValue::XhrStatic
            | JsValue::HtmlElementBase => "function",
            _ => "object",
        }
    }
}

#[derive(Debug, Clone)]
enum Flow {
    Normal(JsValue),
    Return(JsValue),
    Break(Option<String>),
    Continue(Option<String>),
    Throw(JsValue),
}

struct TimerEntry {
    id: u64,
    due: Instant,
    interval: Option<Duration>,
    callback: JsValue,
}

struct ObserverRecord {
    id: u64,
    callback: JsValue,
    targets: Vec<u64>,
}

pub struct CanvasState {
    pub pixmap: Pixmap,
    fill_style: Color,
    stroke_style: Color,
    line_width: f32,
    global_alpha: f32,
    path: PathBuilder,
    transform: Transform,
    saved: Vec<(Transform, Color, Color, f32, f32)>,
}

impl CanvasState {
    fn new(w: u32, h: u32) -> Self {
        let pixmap = Pixmap::new(w.clamp(1, 2048), h.clamp(1, 2048))
            .unwrap_or_else(|| Pixmap::new(300, 150).unwrap());
        Self {
            pixmap,
            fill_style: Color::BLACK,
            stroke_style: Color::BLACK,
            line_width: 1.0,
            global_alpha: 1.0,
            path: PathBuilder::new(),
            transform: Transform::identity(),
            saved: Vec::new(),
        }
    }

    fn sk_color(&self, c: Color) -> SkColor {
        let a = (c.a as f32 * self.global_alpha).round().clamp(0.0, 255.0) as u8;
        SkColor::from_rgba8(c.r, c.g, c.b, a)
    }
}

pub struct JsEngine {
    global: ScopeRef,
    current_scope: ScopeRef,
    page_url: String,
    detached: HashMap<u64, Node>,
    /// General event listeners keyed by `(target_id, event_type)`.
    /// target_id: `0` = window, `1` = document, otherwise `node.uid`.
    event_listeners: HashMap<(u64, String), Vec<JsValue>>,
    custom_elements: HashMap<String, JsValue>,
    shadow_roots: HashMap<u64, u64>,
    pub canvases: HashMap<u64, CanvasState>,
    dynamic_scripts_loaded: usize,
    object_proto: JsValue,
    array_proto: JsValue,
    string_proto: JsValue,
    function_proto: JsValue,
    html_element_proto: JsValue,
    observers: Vec<ObserverRecord>,
    next_observer_id: u64,
    next_symbol_id: u64,
    started_at: Instant,
    history_entries: Vec<String>,
    timers: Vec<TimerEntry>,
    next_timer_id: u64,
    microtasks: Vec<JsValue>,
    yield_collector: Option<Vec<JsValue>>,
    rng_state: u64,
    cookies: HashMap<String, String>,
    local_storage: HashMap<String, String>,
    origin_key: String,
    pub console_logs: Vec<String>,
    pub dom_dirty: bool,
    steps: usize,
    call_depth: usize,
    last_throw_debug: String,
    call_trace: Vec<String>,
}

fn storage_file_path(origin_key: &str) -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("oxide-engine").join("storage");
    let _ = std::fs::create_dir_all(&dir);
    let safe: String = origin_key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(64)
        .collect();
    dir.join(format!("{safe}.txt"))
}

fn load_kv(origin_key: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(raw) = std::fs::read_to_string(storage_file_path(origin_key)) {
        for line in raw.lines() {
            if let Some((k, v)) = line.split_once('\t') {
                map.insert(k.to_string(), v.replace("\\n", "\n"));
            }
        }
    }
    map
}

fn save_kv(origin_key: &str, map: &HashMap<String, String>) {
    let mut out = String::new();
    for (k, v) in map {
        out.push_str(k);
        out.push('\t');
        out.push_str(&v.replace('\n', "\\n"));
        out.push('\n');
    }
    let _ = std::fs::write(storage_file_path(origin_key), out);
}

fn new_fn_props() -> Rc<RefCell<HashMap<String, JsValue>>> {
    let mut map = HashMap::new();
    map.insert(
        "prototype".to_string(),
        JsValue::Object(Rc::new(RefCell::new(HashMap::new()))),
    );
    Rc::new(RefCell::new(map))
}

fn new_js_fn(
    params: Vec<Param>,
    body: Vec<Stmt>,
    closure: ScopeRef,
    is_async: bool,
    is_generator: bool,
) -> JsValue {
    new_named_js_fn(None, params, body, closure, is_async, is_generator)
}

fn new_named_js_fn(
    name: Option<String>,
    params: Vec<Param>,
    body: Vec<Stmt>,
    closure: ScopeRef,
    is_async: bool,
    is_generator: bool,
) -> JsValue {
    JsValue::Function {
        name,
        params,
        body,
        closure,
        is_async,
        is_generator,
        props: new_fn_props(),
    }
}

impl JsEngine {
    pub fn new(page_url: &str) -> Self {
        let global = Scope::new(None, true);
        {
            let mut g = global.borrow_mut();
            g.vars.insert("window".into(), JsValue::Window);
            g.vars.insert("self".into(), JsValue::Window);
            g.vars.insert("globalThis".into(), JsValue::Window);
            g.vars.insert("document".into(), JsValue::Document);
            g.vars.insert("console".into(), JsValue::Console);
            g.vars.insert("Math".into(), JsValue::Math);
            g.vars.insert("localStorage".into(), JsValue::LocalStorage);
            g.vars.insert("JSON".into(), JsValue::Json);
            g.vars.insert("Date".into(), JsValue::Date);
            g.vars.insert("Object".into(), JsValue::ObjectStatic);
            g.vars.insert("Array".into(), JsValue::ArrayStatic);
            g.vars.insert("Number".into(), JsValue::NumberStatic);
            g.vars.insert("String".into(), JsValue::StringStatic);
            g.vars.insert("Promise".into(), JsValue::PromiseStatic);
            g.vars.insert("Map".into(), JsValue::MapStatic);
            g.vars.insert("Set".into(), JsValue::SetStatic);
            g.vars.insert("WeakMap".into(), JsValue::MapStatic);
            g.vars.insert("WeakSet".into(), JsValue::SetStatic);
            g.vars.insert("Symbol".into(), JsValue::SymbolStatic);
            g.vars.insert("RegExp".into(), JsValue::RegExpStatic);
            g.vars.insert("Proxy".into(), JsValue::ProxyStatic);
            g.vars.insert("URL".into(), JsValue::UrlStatic);
            g.vars.insert("URLSearchParams".into(), JsValue::UrlSearchParamsStatic);
            g.vars.insert("DOMParser".into(), JsValue::DomParserStatic);
            g.vars.insert("performance".into(), JsValue::Performance);
            g.vars.insert("history".into(), JsValue::HistoryObj);
            g.vars.insert("MutationObserver".into(), JsValue::MutationObserverStatic);
            g.vars.insert("customElements".into(), JsValue::CustomElements);
            g.vars.insert("XMLHttpRequest".into(), JsValue::XhrStatic);
            g.vars.insert("HTMLElement".into(), JsValue::HtmlElementBase);
            g.vars.insert("Element".into(), JsValue::HtmlElementBase);
            g.vars.insert("EventTarget".into(), JsValue::HtmlElementBase);
            g.vars.insert("Document".into(), JsValue::HtmlElementBase);
            g.vars.insert("Window".into(), JsValue::HtmlElementBase);
            g.vars.insert("trustedTypes".into(), JsValue::TrustedTypesObj);
            g.vars.insert("CSSStyleSheet".into(), JsValue::CssStyleSheetStatic);
            g.vars.insert("Error".into(), JsValue::ErrorStatic("Error".into()));
            g.vars.insert("TypeError".into(), JsValue::ErrorStatic("TypeError".into()));
            g.vars.insert("RangeError".into(), JsValue::ErrorStatic("RangeError".into()));
            g.vars.insert("SyntaxError".into(), JsValue::ErrorStatic("SyntaxError".into()));
            g.vars.insert(
                "ReferenceError".into(),
                JsValue::ErrorStatic("ReferenceError".into()),
            );
            g.vars.insert("Event".into(), JsValue::EventStatic(false));
            g.vars.insert("CustomEvent".into(), JsValue::EventStatic(true));
            g.vars.insert("MouseEvent".into(), JsValue::EventStatic(false));
            g.vars.insert("KeyboardEvent".into(), JsValue::EventStatic(false));
            g.vars.insert("InputEvent".into(), JsValue::EventStatic(false));
            g.vars.insert("FocusEvent".into(), JsValue::EventStatic(false));
            g.vars.insert("Function".into(), JsValue::FunctionStatic);
            g.vars.insert("ArrayBuffer".into(), JsValue::ArrayBufferStatic);
            g.vars.insert("Uint8Array".into(), JsValue::Uint8ArrayStatic);
            for ta in [
                "Int8Array",
                "Uint8ClampedArray",
                "Int16Array",
                "Uint16Array",
                "Int32Array",
                "Uint32Array",
                "Float32Array",
                "Float64Array",
                "DataView",
            ] {
                g.vars.insert(ta.into(), JsValue::Uint8ArrayStatic);
            }
            g.vars.insert("Reflect".into(), JsValue::ReflectObj);
            g.vars.insert("BigInt".into(), JsValue::NumberStatic);
            g.vars.insert("TextEncoder".into(), JsValue::TextEncoderStatic);
            g.vars.insert("TextDecoder".into(), JsValue::TextDecoderStatic);
            g.vars.insert("AbortController".into(), JsValue::AbortControllerStatic);
            g.vars.insert("crypto".into(), JsValue::CryptoObj);
            g.vars.insert("Headers".into(), JsValue::HeadersStatic);
            g.vars.insert("FormData".into(), JsValue::FormDataStatic);
            g.vars.insert("Blob".into(), JsValue::BlobStatic);
            g.vars.insert("File".into(), JsValue::BlobStatic);
            g.vars.insert("Response".into(), JsValue::ResponseStatic);
            g.vars.insert("Request".into(), JsValue::RequestStatic);
            g.vars.insert("ResizeObserver".into(), JsValue::ObserverStubStatic);
            g.vars.insert("IntersectionObserver".into(), JsValue::ObserverStubStatic);
            g.vars.insert("PerformanceObserver".into(), JsValue::ObserverStubStatic);
            g.vars.insert("Intl".into(), JsValue::IntlObj);
            g.vars.insert("innerWidth".into(), JsValue::Number(1280.0));
            g.vars.insert("innerHeight".into(), JsValue::Number(800.0));
            g.vars.insert("outerWidth".into(), JsValue::Number(1280.0));
            g.vars.insert("outerHeight".into(), JsValue::Number(860.0));
            g.vars.insert("devicePixelRatio".into(), JsValue::Number(1.0));
            g.vars.insert("scrollX".into(), JsValue::Number(0.0));
            g.vars.insert("scrollY".into(), JsValue::Number(0.0));
            let mut scr = HashMap::new();
            scr.insert("width".into(), JsValue::Number(1920.0));
            scr.insert("height".into(), JsValue::Number(1080.0));
            scr.insert("availWidth".into(), JsValue::Number(1920.0));
            scr.insert("availHeight".into(), JsValue::Number(1040.0));
            scr.insert("colorDepth".into(), JsValue::Number(24.0));
            scr.insert("pixelDepth".into(), JsValue::Number(24.0));
            g.vars
                .insert("screen".into(), JsValue::Object(Rc::new(RefCell::new(scr))));
            let mut node_const = HashMap::new();
            node_const.insert("ELEMENT_NODE".into(), JsValue::Number(1.0));
            node_const.insert("TEXT_NODE".into(), JsValue::Number(3.0));
            node_const.insert("COMMENT_NODE".into(), JsValue::Number(8.0));
            node_const.insert("DOCUMENT_NODE".into(), JsValue::Number(9.0));
            node_const.insert("DOCUMENT_FRAGMENT_NODE".into(), JsValue::Number(11.0));
            node_const.insert(
                "prototype".into(),
                JsValue::Object(Rc::new(RefCell::new(HashMap::new()))),
            );
            g.vars
                .insert("Node".into(), JsValue::Object(Rc::new(RefCell::new(node_const))));
            for name in [
                "eval",
                "queueMicrotask",
                "structuredClone",
                "setTimeout",
                "setInterval",
                "clearTimeout",
                "clearInterval",
                "requestAnimationFrame",
                "cancelAnimationFrame",
                "requestIdleCallback",
                "cancelIdleCallback",
                "matchMedia",
                "getComputedStyle",
                "scrollTo",
                "fetch",
                "atob",
                "btoa",
                "parseInt",
                "parseFloat",
                "isNaN",
                "isFinite",
                "Boolean",
                "encodeURIComponent",
                "decodeURIComponent",
                "encodeURI",
                "decodeURI",
            ] {
                g.vars
                    .insert(name.into(), JsValue::NativeFn(name.to_string()));
            }

            let mut loc = HashMap::new();
            loc.insert("href".into(), JsValue::String(page_url.to_string()));
            let host = page_url
                .split("://")
                .nth(1)
                .unwrap_or("")
                .split('/')
                .next()
                .unwrap_or("")
                .to_string();
            loc.insert("hostname".into(), JsValue::String(host));
            g.vars
                .insert("location".into(), JsValue::Object(Rc::new(RefCell::new(loc))));

            let mut nav = HashMap::new();
            nav.insert(
                "userAgent".into(),
                JsValue::String("OxideEngine/0.9 (Windows NT 10.0; Win64; x64; Pure Rust; OxideJS)".into()),
            );
            nav.insert("language".into(), JsValue::String("tr-TR".into()));
            nav.insert(
                "languages".into(),
                JsValue::Array(Rc::new(RefCell::new(vec![
                    JsValue::String("tr-TR".into()),
                    JsValue::String("en-US".into()),
                ]))),
            );
            nav.insert("platform".into(), JsValue::String("Win32".into()));
            nav.insert("onLine".into(), JsValue::Bool(true));
            nav.insert("cookieEnabled".into(), JsValue::Bool(true));
            nav.insert("hardwareConcurrency".into(), JsValue::Number(8.0));
            g.vars
                .insert("navigator".into(), JsValue::Object(Rc::new(RefCell::new(nav))));
        }

        let origin_key = page_url
            .split("://")
            .nth(1)
            .unwrap_or(page_url)
            .split('/')
            .next()
            .unwrap_or("default")
            .to_string();
        let local_storage = load_kv(&origin_key);

        let object_proto = {
            let mut p = HashMap::new();
            p.insert("hasOwnProperty".into(), JsValue::NativeFn("__obj_hasOwnProperty".into()));
            p.insert("toString".into(), JsValue::NativeFn("__obj_toString".into()));
            p.insert("valueOf".into(), JsValue::NativeFn("__obj_valueOf".into()));
            JsValue::Object(Rc::new(RefCell::new(p)))
        };
        let array_proto = {
            let mut p = HashMap::new();
            p.insert("__proto__".into(), object_proto.clone());
            for m in [
                "slice", "forEach", "map", "filter", "join", "push", "pop", "shift", "unshift",
                "indexOf", "includes", "concat", "reduce", "some", "every", "find", "findIndex",
                "flat", "flatMap", "splice", "sort", "fill", "at", "reverse",
            ] {
                p.insert(m.into(), JsValue::NativeFn(format!("__proto_call:{m}")));
            }
            JsValue::Object(Rc::new(RefCell::new(p)))
        };
        let string_proto = {
            let mut p = HashMap::new();
            p.insert("__proto__".into(), object_proto.clone());
            for m in [
                "trim", "slice", "substring", "split", "replace", "replaceAll", "toLowerCase",
                "toUpperCase", "includes", "startsWith", "endsWith", "indexOf", "match",
                "padStart", "padEnd", "repeat", "charCodeAt", "charAt",
            ] {
                p.insert(m.into(), JsValue::NativeFn(format!("__proto_call:{m}")));
            }
            JsValue::Object(Rc::new(RefCell::new(p)))
        };
        let function_proto = {
            let mut p = HashMap::new();
            p.insert("__proto__".into(), object_proto.clone());
            for m in ["call", "apply", "bind"] {
                p.insert(m.into(), JsValue::NativeFn(format!("__proto_call:{m}")));
            }
            JsValue::Object(Rc::new(RefCell::new(p)))
        };
        let html_element_proto = {
            let mut p = HashMap::new();
            p.insert("__proto__".into(), object_proto.clone());
            for m in [
                "addEventListener", "removeEventListener", "dispatchEvent", "querySelector",
                "querySelectorAll", "getAttribute", "setAttribute", "removeAttribute",
                "hasAttribute", "appendChild", "removeChild", "insertBefore", "attachShadow",
                "closest", "matches", "append", "prepend", "remove", "cloneNode",
            ] {
                p.insert(m.into(), JsValue::NativeFn(format!("__proto_call:{m}")));
            }
            JsValue::Object(Rc::new(RefCell::new(p)))
        };

        Self {
            current_scope: global.clone(),
            global,
            page_url: page_url.to_string(),
            detached: HashMap::new(),
            event_listeners: HashMap::new(),
            custom_elements: HashMap::new(),
            shadow_roots: HashMap::new(),
            canvases: HashMap::new(),
            dynamic_scripts_loaded: 0,
            object_proto,
            array_proto,
            string_proto,
            function_proto,
            html_element_proto,
            observers: Vec::new(),
            next_observer_id: 1,
            next_symbol_id: 10,
            started_at: Instant::now(),
            history_entries: vec![page_url.to_string()],
            timers: Vec::new(),
            next_timer_id: 1,
            microtasks: Vec::new(),
            yield_collector: None,
            rng_state: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64 | 1)
                .unwrap_or(0x9E37_79B9_7F4A_7C15),
            cookies: HashMap::new(),
            local_storage,
            origin_key,
            console_logs: Vec::new(),
            dom_dirty: false,
            steps: 0,
            call_depth: 0,
            last_throw_debug: String::new(),
            call_trace: Vec::new(),
        }
    }

    pub fn last_steps(&self) -> usize {
        self.steps
    }

    pub fn diag_summary(&self) -> String {
        let g = self.global.borrow();
        let has_yt_data = g.vars.contains_key("ytInitialData");
        let has_ytcfg = g.vars.contains_key("ytcfg");
        let ev_names: Vec<String> = self
            .event_listeners
            .keys()
            .map(|(uid, ev)| format!("{uid}:{ev}"))
            .collect();
        format!(
            "globals={}, customElements={}, timers={}, listeners={} [{}], dynScripts={}, ytInitialData={}, ytcfg={}",
            g.vars.len(),
            self.custom_elements.len(),
            self.timers.len(),
            self.event_listeners.len(),
            ev_names.join(","),
            self.dynamic_scripts_loaded,
            has_yt_data,
            has_ytcfg,
        )
    }

    pub fn eval_script(&mut self, src: &str, dom: &mut Node) -> JsValue {
        self.steps = 0;
        self.call_depth = 0;
        self.last_throw_debug.clear();
        let stmts = parse_script(src);
        let result = match self.exec_block(&stmts, dom) {
            Flow::Normal(v) | Flow::Return(v) => v,
            Flow::Throw(e) => {
                let stack = match &e {
                    JsValue::Object(m) => m
                        .borrow()
                        .get("stack")
                        .map(|v| v.to_js_string())
                        .unwrap_or_default(),
                    _ => self
                        .call_trace
                        .iter()
                        .rev()
                        .take(8)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" <- "),
                };
                self.console_logs.push(format!(
                    "[JS Error] {} (at: {}, stack: {})",
                    e.to_js_string(),
                    self.last_throw_debug,
                    stack
                ));
                JsValue::Undefined
            }
            _ => JsValue::Undefined,
        };
        self.drain_microtasks(dom);
        result
    }

    fn drain_microtasks(&mut self, dom: &mut Node) {
        let mut guard = 0;
        while !self.microtasks.is_empty() && guard < 256 {
            guard += 1;
            let batch: Vec<JsValue> = self.microtasks.drain(..).collect();
            for cb in batch {
                if let Flow::Throw(err) = self.call_value(cb, JsValue::Undefined, Vec::new(), dom) {
                    let msg = format!("[JS Error in microtask] {}", self.format_error(&err));
                    self.console_logs.push(msg);
                }
            }
        }
    }

    fn maybe_exec_dynamic_script(
        &mut self,
        script_uid: u64,
        src_opt: Option<String>,
        inline_code: String,
        dom: &mut Node,
    ) {
        if self.dynamic_scripts_loaded >= 16 {
            return;
        }
        self.dynamic_scripts_loaded += 1;
        let mut ok = true;
        if let Some(src) = src_opt {
            if !src.is_empty() {
                match fetch_text(&self.page_url, &src) {
                    Ok((_, code)) => {
                        if !code.trim().is_empty() {
                            let _ = self.eval_script(&code, dom);
                        }
                    }
                    Err(_) => ok = false,
                }
            }
        } else if !inline_code.trim().is_empty() {
            let _ = self.eval_script(&inline_code, dom);
        }
        let evt = if ok { "load" } else { "error" };
        if let Some(list) = self
            .event_listeners
            .remove(&(script_uid, evt.to_string()))
        {
            for cb in list {
                let _ = self.call_value(cb, JsValue::DomNode(script_uid), Vec::new(), dom);
            }
        }
    }

    fn make_event_obj(&self, event_type: &str, target: JsValue) -> JsValue {
        let mut map = HashMap::new();
        map.insert("type".into(), JsValue::String(event_type.into()));
        map.insert("target".into(), target.clone());
        map.insert("currentTarget".into(), target);
        map.insert("bubbles".into(), JsValue::Bool(true));
        map.insert("cancelable".into(), JsValue::Bool(true));
        map.insert("defaultPrevented".into(), JsValue::Bool(false));
        map.insert("preventDefault".into(), JsValue::NativeFn("__evt_preventDefault".into()));
        map.insert("stopPropagation".into(), JsValue::NativeFn("__evt_stopPropagation".into()));
        JsValue::Object(Rc::new(RefCell::new(map)))
    }

    fn format_error(&self, err: &JsValue) -> String {
        let stack = if self.call_trace.is_empty() {
            String::new()
        } else {
            format!(" (stack: {})", self.call_trace.join(" <- "))
        };
        format!("{}{}", err.to_js_string(), stack)
    }

    pub fn dispatch_dom_content_loaded(&mut self, dom: &mut Node) -> bool {
        self.dom_dirty = false;
        self.steps = 0;
        let mut dcl_listeners = self
            .event_listeners
            .remove(&(1, "DOMContentLoaded".to_string()))
            .unwrap_or_default();
        dcl_listeners.extend(
            self.event_listeners
                .remove(&(0, "DOMContentLoaded".to_string()))
                .unwrap_or_default(),
        );
        let load_listeners = self
            .event_listeners
            .remove(&(0, "load".to_string()))
            .unwrap_or_default();
        let win_onload = self.global.borrow().vars.get("onload").cloned();
        for cb in dcl_listeners {
            let ev = self.make_event_obj("DOMContentLoaded", JsValue::Document);
            if let Flow::Throw(err) = self.call_value(cb, JsValue::Document, vec![ev], dom) {
                let msg = format!("[JS Error in DOMContentLoaded] {}", self.format_error(&err));
                self.console_logs.push(msg);
            }
            self.drain_microtasks(dom);
        }
        for cb in load_listeners {
            let ev = self.make_event_obj("load", JsValue::Window);
            if let Flow::Throw(err) = self.call_value(cb, JsValue::Window, vec![ev], dom) {
                let msg = format!("[JS Error in load] {}", self.format_error(&err));
                self.console_logs.push(msg);
            }
            self.drain_microtasks(dom);
        }
        if let Some(cb) = win_onload {
            if !matches!(cb, JsValue::Null | JsValue::Undefined) {
                let ev = self.make_event_obj("load", JsValue::Window);
                if let Flow::Throw(err) = self.call_value(cb, JsValue::Window, vec![ev], dom) {
                    let msg = format!("[JS Error in window.onload] {}", self.format_error(&err));
                    self.console_logs.push(msg);
                }
                self.drain_microtasks(dom);
            }
        }
        self.dom_dirty
    }

    pub fn next_timer_deadline(&self) -> Option<Instant> {
        self.timers.iter().map(|t| t.due).min()
    }

    pub fn tick_timers(&mut self, dom: &mut Node) -> bool {
        let now = Instant::now();
        let mut ready = Vec::new();
        let mut remaining = Vec::new();
        for mut entry in self.timers.drain(..) {
            if entry.due <= now {
                ready.push(entry.callback.clone());
                if let Some(iv) = entry.interval {
                    entry.due = now + iv;
                    remaining.push(entry);
                }
            } else {
                remaining.push(entry);
            }
        }
        self.timers = remaining;
        if ready.is_empty() {
            return false;
        }
        self.dom_dirty = false;
        self.steps = 0;
        for cb in ready {
            if let Flow::Throw(err) = self.call_value(cb, JsValue::Window, Vec::new(), dom) {
                let msg = format!("[JS Error in timer] {}", self.format_error(&err));
                self.console_logs.push(msg);
            }
            self.drain_microtasks(dom);
        }
        self.dom_dirty
    }

    /// Diagnostic / headless helper: fire all pending timers up to `max_ms` delay.
    pub fn flush_timers_for_diag(&mut self, dom: &mut Node, max_ms: u64) -> usize {
        let horizon = Instant::now() + std::time::Duration::from_millis(max_ms);
        let mut fired = 0usize;
        for _ in 0..16 {
            let mut ready = Vec::new();
            let mut remaining = Vec::new();
            for entry in self.timers.drain(..) {
                if entry.due <= horizon && entry.interval.is_none() {
                    ready.push(entry.callback);
                } else {
                    remaining.push(entry);
                }
            }
            self.timers = remaining;
            if ready.is_empty() {
                break;
            }
            self.steps = 0;
            for cb in ready {
                fired += 1;
                if let Flow::Throw(err) = self.call_value(cb, JsValue::Window, Vec::new(), dom) {
                    let msg = format!("[JS Error in timer] {}", self.format_error(&err));
                    self.console_logs.push(msg);
                }
                self.drain_microtasks(dom);
            }
        }
        fired
    }

    pub fn dispatch_click(&mut self, uid: u64, dom: &mut Node) -> bool {
        self.dom_dirty = false;
        self.steps = 0;

        let inline_code = dom
            .find_by_uid(uid)
            .and_then(|n| n.as_element())
            .and_then(|e| e.attr("onclick"))
            .map(|s| s.to_string());
        if let Some(code) = inline_code {
            self.eval_script(&code, dom);
        }

        if let Some(listeners) = self.event_listeners.get(&(uid, "click".to_string())).cloned() {
            let mut evt = HashMap::new();
            evt.insert("type".to_string(), JsValue::String("click".to_string()));
            evt.insert("target".to_string(), JsValue::DomNode(uid));
            let evt_val = JsValue::Object(Rc::new(RefCell::new(evt)));
            for func in listeners {
                let _ = self.call_value(func, JsValue::DomNode(uid), vec![evt_val.clone()], dom);
            }
        }

        self.dom_dirty
    }

    pub fn dispatch_input(&mut self, uid: u64, new_value: &str, dom: &mut Node) -> bool {
        self.dom_dirty = false;
        self.steps = 0;
        if let Some(n) = dom.find_by_uid_mut(uid) {
            if let Some(el) = n.as_element_mut() {
                el.attrs.insert("value".to_string(), new_value.to_string());
            }
        }
        for ev_name in ["input", "change"] {
            if let Some(listeners) = self.event_listeners.get(&(uid, ev_name.to_string())).cloned() {
                let mut evt = HashMap::new();
                evt.insert("type".to_string(), JsValue::String(ev_name.to_string()));
                evt.insert("target".to_string(), JsValue::DomNode(uid));
                let evt_val = JsValue::Object(Rc::new(RefCell::new(evt)));
                for func in listeners {
                    let _ =
                        self.call_value(func, JsValue::DomNode(uid), vec![evt_val.clone()], dom);
                }
            }
        }
        self.dom_dirty
    }

    fn notify_observers(&mut self, target_uid: u64, kind: &str, dom: &mut Node) {
        let matching: Vec<JsValue> = self
            .observers
            .iter()
            .filter(|o| o.targets.contains(&target_uid))
            .map(|o| o.callback.clone())
            .collect();
        if matching.is_empty() {
            return;
        }
        let mut rec = HashMap::new();
        rec.insert("type".into(), JsValue::String(kind.to_string()));
        rec.insert("target".into(), JsValue::DomNode(target_uid));
        let records = JsValue::Array(Rc::new(RefCell::new(vec![JsValue::Object(Rc::new(
            RefCell::new(rec),
        ))])));
        for cb in matching {
            let _ = self.call_value(cb, JsValue::Undefined, vec![records.clone()], dom);
        }
    }

    pub fn has_click_listener(&self, uid: u64, dom: &Node) -> bool {
        if self.event_listeners.contains_key(&(uid, "click".to_string())) {
            return true;
        }
        dom.find_by_uid(uid)
            .and_then(|n| n.as_element())
            .and_then(|e| e.attr("onclick"))
            .is_some()
    }

    fn push_scope(&mut self, parent: ScopeRef) -> ScopeRef {
        let prev = self.current_scope.clone();
        self.current_scope = Scope::new(Some(parent), false);
        prev
    }

    fn push_fn_scope(&mut self, parent: ScopeRef) -> ScopeRef {
        let prev = self.current_scope.clone();
        self.current_scope = Scope::new(Some(parent), true);
        prev
    }

    fn define_var(&self, name: String, val: JsValue) {
        self.current_scope.borrow_mut().vars.insert(name, val);
    }

    fn define_hoisted_var(&self, name: String, val: JsValue) {
        let mut cur = Some(self.current_scope.clone());
        while let Some(s) = cur {
            let is_fn = s.borrow().is_fn_scope;
            if is_fn {
                s.borrow_mut().vars.insert(name, val);
                return;
            }
            cur = s.borrow().parent.clone();
        }
        self.global.borrow_mut().vars.insert(name, val);
    }

    fn bind_pattern(&mut self, pattern: &Pattern, val: JsValue, is_var: bool, dom: &mut Node) {
        let set_fn = |eng: &Self, name: String, v: JsValue| {
            if is_var {
                eng.define_hoisted_var(name, v);
            } else {
                eng.define_var(name, v);
            }
        };
        match pattern {
            Pattern::Ident(name) => set_fn(self, name.clone(), val),
            Pattern::Array(names) => {
                if let JsValue::Array(arr) = val {
                    let items = arr.borrow().clone();
                    for (i, n) in names.iter().enumerate() {
                        if let Some(rest_name) = n.strip_prefix("...") {
                            let rest_vals = if i < items.len() {
                                items[i..].to_vec()
                            } else {
                                Vec::new()
                            };
                            set_fn(
                                self,
                                rest_name.to_string(),
                                JsValue::Array(Rc::new(RefCell::new(rest_vals))),
                            );
                            break;
                        }
                        set_fn(
                            self,
                            n.clone(),
                            items.get(i).cloned().unwrap_or(JsValue::Undefined),
                        );
                    }
                } else {
                    for n in names {
                        let clean = n.strip_prefix("...").unwrap_or(n);
                        set_fn(self, clean.to_string(), JsValue::Undefined);
                    }
                }
            }
            Pattern::Object(pairs) => {
                for (k, alias, default_expr) in pairs {
                    let mut v = match &val {
                        JsValue::Object(map) => lookup_object_prop(map, k, 0),
                        _ => JsValue::Undefined,
                    };
                    if matches!(v, JsValue::Undefined) {
                        if let Some(def) = default_expr {
                            if let Flow::Normal(dv) = self.eval_expr(def, dom) {
                                v = dv;
                            }
                        }
                    }
                    set_fn(self, alias.clone(), v);
                }
            }
        }
    }

    fn exec_block(&mut self, stmts: &[Stmt], dom: &mut Node) -> Flow {
        // Hoist function declarations to the top of the block (ECMAScript hoisting)
        for stmt in stmts {
            if let Stmt::FnDecl {
                name,
                params,
                body,
                is_async,
                is_generator,
            } = stmt
            {
                let func = new_js_fn(
                    params.clone(),
                    body.clone(),
                    self.current_scope.clone(),
                    *is_async,
                    *is_generator,
                );
                self.define_var(name.clone(), func);
            }
        }
        let mut last = JsValue::Undefined;
        for stmt in stmts {
            if matches!(stmt, Stmt::FnDecl { .. }) {
                continue;
            }
            self.steps += 1;
            if self.steps > MAX_STEPS {
                if self.last_throw_debug.is_empty() {
                    self.last_throw_debug = format!("{stmt:?}").chars().take(180).collect();
                }
                return Flow::Throw(JsValue::String("Execution step limit exceeded".into()));
            }
            match self.exec_stmt(stmt, dom) {
                Flow::Normal(v) => last = v,
                other => return other,
            }
        }
        Flow::Normal(last)
    }

    fn exec_stmt(&mut self, stmt: &Stmt, dom: &mut Node) -> Flow {
        match stmt {
            Stmt::VarDecl {
                pattern,
                init,
                is_var,
            } => {
                if *is_var && init.is_none() {
                    if let Pattern::Ident(name) = pattern {
                        if Scope::get(&self.current_scope, name).is_none() {
                            self.define_hoisted_var(name.clone(), JsValue::Undefined);
                        }
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                let val = match init {
                    Some(e) => match self.eval_expr(e, dom) {
                        Flow::Normal(v) => v,
                        f => return f,
                    },
                    None => JsValue::Undefined,
                };
                self.bind_pattern(pattern, val, *is_var, dom);
                Flow::Normal(JsValue::Undefined)
            }
            Stmt::FnDecl {
                name,
                params,
                body,
                is_async,
                is_generator,
            } => {
                let func = new_js_fn(
                    params.clone(),
                    body.clone(),
                    self.current_scope.clone(),
                    *is_async,
                    *is_generator,
                );
                self.define_var(name.clone(), func);
                Flow::Normal(JsValue::Undefined)
            }
            Stmt::ClassDecl {
                name,
                parent,
                methods,
                fields,
            } => {
                let mut statics_map = HashMap::new();
                for f in fields.iter().filter(|f| f.is_static) {
                    let val = match &f.init {
                        Some(e) => match self.eval_expr(e, dom) {
                            Flow::Normal(v) => v,
                            fl => return fl,
                        },
                        None => JsValue::Undefined,
                    };
                    statics_map.insert(f.name.clone(), val);
                }
                for m in methods.iter().filter(|m| m.is_static) {
                    statics_map.insert(
                        m.name.clone(),
                        new_js_fn(
                            m.params.clone(),
                            m.body.clone(),
                            self.current_scope.clone(),
                            m.is_async,
                            false,
                        ),
                    );
                }
                let cls = JsValue::Class {
                    name: name.clone(),
                    parent: parent.clone(),
                    methods: methods.clone(),
                    fields: fields.clone(),
                    statics: Rc::new(RefCell::new(statics_map)),
                    closure: self.current_scope.clone(),
                };
                self.define_var(name.clone(), cls);
                Flow::Normal(JsValue::Undefined)
            }
            Stmt::Block(stmts) => {
                let prev = self.push_scope(self.current_scope.clone());
                let res = self.exec_block(stmts, dom);
                self.current_scope = prev;
                res
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c = match self.eval_expr(cond, dom) {
                    Flow::Normal(v) => v.is_truthy(),
                    f => return f,
                };
                if c {
                    self.exec_stmt(then_branch, dom)
                } else if let Some(el) = else_branch {
                    self.exec_stmt(el, dom)
                } else {
                    Flow::Normal(JsValue::Undefined)
                }
            }
            Stmt::While { cond, body } => self.exec_while(None, cond, body, dom),
            Stmt::DoWhile { body, cond } => self.exec_do_while(None, body, cond, dom),
            Stmt::Labeled { label, body } => match body.as_ref() {
                Stmt::While { cond, body: inner } => {
                    self.exec_while(Some(label.as_str()), cond, inner, dom)
                }
                Stmt::DoWhile { body: inner, cond } => {
                    self.exec_do_while(Some(label.as_str()), inner, cond, dom)
                }
                Stmt::For {
                    init,
                    cond,
                    update,
                    body: inner,
                } => self.exec_for(
                    Some(label.as_str()),
                    init.as_deref(),
                    cond.as_ref(),
                    update.as_ref(),
                    inner,
                    dom,
                ),
                Stmt::ForOf {
                    var_name,
                    iterable,
                    body: inner,
                } => self.exec_for_of(Some(label.as_str()), var_name, iterable, inner, dom),
                Stmt::ForIn {
                    var_name,
                    object,
                    body: inner,
                } => self.exec_for_in(Some(label.as_str()), var_name, object, inner, dom),
                other => match self.exec_stmt(other, dom) {
                    Flow::Break(Some(ref l)) if l == label => Flow::Normal(JsValue::Undefined),
                    res => res,
                },
            },
            Stmt::For {
                init,
                cond,
                update,
                body,
            } => self.exec_for(
                None,
                init.as_deref(),
                cond.as_ref(),
                update.as_ref(),
                body,
                dom,
            ),
            Stmt::ForOf {
                var_name,
                iterable,
                body,
            } => self.exec_for_of(None, var_name, iterable, body, dom),
            Stmt::ForIn {
                var_name,
                object,
                body,
            } => self.exec_for_in(None, var_name, object, body, dom),
            Stmt::Switch { expr, cases } => {
                let target = match self.eval_expr(expr, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                let mut matched = false;
                let mut default_idx = None;
                for (idx, (case_expr, stmts)) in cases.iter().enumerate() {
                    if case_expr.is_none() {
                        default_idx = Some(idx);
                    }
                    if !matched {
                        if let Some(ce) = case_expr {
                            let cv = match self.eval_expr(ce, dom) {
                                Flow::Normal(v) => v,
                                f => return f,
                            };
                            if js_eq(&target, &cv) {
                                matched = true;
                            }
                        }
                    }
                    if matched {
                        match self.exec_block(stmts, dom) {
                            Flow::Normal(_) => {}
                            Flow::Break(None) => return Flow::Normal(JsValue::Undefined),
                            other => return other,
                        }
                    }
                }
                if !matched {
                    if let Some(d_idx) = default_idx {
                        match self.exec_block(&cases[d_idx].1, dom) {
                            Flow::Normal(_) | Flow::Break(None) => {}
                            other => return other,
                        }
                    }
                }
                Flow::Normal(JsValue::Undefined)
            }
            Stmt::Return(expr) => {
                let val = match expr {
                    Some(e) => match self.eval_expr(e, dom) {
                        Flow::Normal(v) => v,
                        f => return f,
                    },
                    None => JsValue::Undefined,
                };
                Flow::Return(val)
            }
            Stmt::Break(lbl) => Flow::Break(lbl.clone()),
            Stmt::Continue(lbl) => Flow::Continue(lbl.clone()),
            Stmt::Throw(e) => {
                let dbg = format!("{e:?}");
                self.last_throw_debug = dbg.chars().take(120).collect();
                let val = match self.eval_expr(e, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                Flow::Throw(val)
            }
            Stmt::TryCatch {
                try_body,
                catch_var,
                catch_body,
                finally_body,
            } => {
                let res = match self.exec_block(try_body, dom) {
                    Flow::Throw(err) => {
                        let prev = self.push_scope(self.current_scope.clone());
                        if let Some(v) = catch_var {
                            self.define_var(v.clone(), err);
                        }
                        let r = self.exec_block(catch_body, dom);
                        self.current_scope = prev;
                        r
                    }
                    other => other,
                };
                if !finally_body.is_empty() {
                    let _ = self.exec_block(finally_body, dom);
                }
                res
            }
            Stmt::Expr(e) => self.eval_expr(e, dom),
        }
    }

    fn exec_while(&mut self, label: Option<&str>, cond: &Expr, body: &Stmt, dom: &mut Node) -> Flow {
        loop {
            self.steps += 1;
            if self.steps > MAX_STEPS {
                return Flow::Throw(JsValue::String("Step limit".into()));
            }
            let c = match self.eval_expr(cond, dom) {
                Flow::Normal(v) => v.is_truthy(),
                f => return f,
            };
            if !c {
                break;
            }
            match self.exec_stmt(body, dom) {
                Flow::Normal(_) => {}
                Flow::Continue(None) => {}
                Flow::Continue(Some(ref l)) if label == Some(l.as_str()) => {}
                Flow::Break(None) => break,
                Flow::Break(Some(ref l)) if label == Some(l.as_str()) => break,
                other => return other,
            }
        }
        Flow::Normal(JsValue::Undefined)
    }

    fn exec_do_while(
        &mut self,
        label: Option<&str>,
        body: &Stmt,
        cond: &Expr,
        dom: &mut Node,
    ) -> Flow {
        loop {
            self.steps += 1;
            if self.steps > MAX_STEPS {
                return Flow::Throw(JsValue::String("Step limit".into()));
            }
            match self.exec_stmt(body, dom) {
                Flow::Normal(_) => {}
                Flow::Continue(None) => {}
                Flow::Continue(Some(ref l)) if label == Some(l.as_str()) => {}
                Flow::Break(None) => break,
                Flow::Break(Some(ref l)) if label == Some(l.as_str()) => break,
                other => return other,
            }
            let c = match self.eval_expr(cond, dom) {
                Flow::Normal(v) => v.is_truthy(),
                f => return f,
            };
            if !c {
                break;
            }
        }
        Flow::Normal(JsValue::Undefined)
    }

    fn exec_for(
        &mut self,
        label: Option<&str>,
        init: Option<&Stmt>,
        cond: Option<&Expr>,
        update: Option<&Expr>,
        body: &Stmt,
        dom: &mut Node,
    ) -> Flow {
        let prev = self.push_scope(self.current_scope.clone());
        if let Some(i) = init {
            if let f @ (Flow::Return(_) | Flow::Throw(_)) = self.exec_stmt(i, dom) {
                self.current_scope = prev;
                return f;
            }
        }
        loop {
            self.steps += 1;
            if self.steps > MAX_STEPS {
                self.current_scope = prev;
                return Flow::Throw(JsValue::String("Step limit".into()));
            }
            if let Some(c_expr) = cond {
                let ok = match self.eval_expr(c_expr, dom) {
                    Flow::Normal(v) => v.is_truthy(),
                    f => {
                        self.current_scope = prev;
                        return f;
                    }
                };
                if !ok {
                    break;
                }
            }
            match self.exec_stmt(body, dom) {
                Flow::Normal(_) => {}
                Flow::Continue(None) => {}
                Flow::Continue(Some(ref l)) if label == Some(l.as_str()) => {}
                Flow::Break(None) => break,
                Flow::Break(Some(ref l)) if label == Some(l.as_str()) => break,
                other => {
                    self.current_scope = prev;
                    return other;
                }
            }
            if let Some(u) = update {
                if let f @ Flow::Throw(_) = self.eval_expr(u, dom) {
                    self.current_scope = prev;
                    return f;
                }
            }
        }
        self.current_scope = prev;
        Flow::Normal(JsValue::Undefined)
    }

    fn exec_for_of(
        &mut self,
        label: Option<&str>,
        var_name: &str,
        iterable: &Expr,
        body: &Stmt,
        dom: &mut Node,
    ) -> Flow {
        let iter_val = match self.eval_expr(iterable, dom) {
            Flow::Normal(v) => v,
            f => return f,
        };
        let items: Vec<JsValue> = match iter_val {
            JsValue::Array(arr) => arr.borrow().clone(),
            JsValue::Set(set) => set.borrow().clone(),
            JsValue::Uint8Array(buf) => buf.borrow().iter().map(|&b| JsValue::Number(b as f64)).collect(),
            JsValue::Generator { values, index } => {
                let start = *index.borrow();
                let all = values.borrow();
                let rem = if start < all.len() {
                    all[start..].to_vec()
                } else {
                    Vec::new()
                };
                *index.borrow_mut() = all.len();
                rem
            }
            JsValue::String(s) => s.chars().map(|c| JsValue::String(c.to_string())).collect(),
            _ => Vec::new(),
        };
        for item in items {
            let prev = self.push_scope(self.current_scope.clone());
            self.define_var(var_name.to_string(), item);
            let r = self.exec_stmt(body, dom);
            self.current_scope = prev;
            match r {
                Flow::Normal(_) => {}
                Flow::Continue(None) => {}
                Flow::Continue(Some(ref l)) if label == Some(l.as_str()) => {}
                Flow::Break(None) => break,
                Flow::Break(Some(ref l)) if label == Some(l.as_str()) => break,
                other => return other,
            }
        }
        Flow::Normal(JsValue::Undefined)
    }

    fn exec_for_in(
        &mut self,
        label: Option<&str>,
        var_name: &str,
        object: &Expr,
        body: &Stmt,
        dom: &mut Node,
    ) -> Flow {
        let obj_val = match self.eval_expr(object, dom) {
            Flow::Normal(v) => v,
            f => return f,
        };
        let keys: Vec<String> = match obj_val {
            JsValue::Object(map) => map
                .borrow()
                .keys()
                .filter(|k| !k.starts_with("__"))
                .cloned()
                .collect(),
            JsValue::Array(arr) => (0..arr.borrow().len()).map(|i| i.to_string()).collect(),
            _ => Vec::new(),
        };
        for k in keys {
            let prev = self.push_scope(self.current_scope.clone());
            self.define_var(var_name.to_string(), JsValue::String(k));
            let r = self.exec_stmt(body, dom);
            self.current_scope = prev;
            match r {
                Flow::Normal(_) => {}
                Flow::Continue(None) => {}
                Flow::Continue(Some(ref l)) if label == Some(l.as_str()) => {}
                Flow::Break(None) => break,
                Flow::Break(Some(ref l)) if label == Some(l.as_str()) => break,
                other => return other,
            }
        }
        Flow::Normal(JsValue::Undefined)
    }

    fn eval_template(&mut self, raw: &str, dom: &mut Node) -> Flow {
        let mut out = String::new();
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if i + 1 < bytes.len() && bytes[i] == b'$' && bytes[i + 1] == b'{' {
                i += 2;
                let start = i;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == b'{' {
                        depth += 1;
                    } else if bytes[i] == b'}' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    i += 1;
                }
                let expr_src = &raw[start..i];
                if i < bytes.len() && bytes[i] == b'}' {
                    i += 1;
                }
                if let Some(expr) = parse_expression_str(expr_src) {
                    match self.eval_expr(&expr, dom) {
                        Flow::Normal(v) => out.push_str(&v.to_js_string()),
                        f => return f,
                    }
                }
            } else {
                let ch = raw[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        Flow::Normal(JsValue::String(out))
    }

    fn eval_expr(&mut self, expr: &Expr, dom: &mut Node) -> Flow {
        match expr {
            Expr::Number(n) => Flow::Normal(JsValue::Number(*n)),
            Expr::String(s) => Flow::Normal(JsValue::String(s.clone())),
            Expr::Template(raw) => self.eval_template(raw, dom),
            Expr::Regex(pat, flags) => {
                Flow::Normal(JsValue::RegExp(Rc::new(RefCell::new(OxideRegex::compile(
                    pat, flags,
                )))))
            }
            Expr::Spread(inner) => self.eval_expr(inner, dom),
            Expr::Bool(b) => Flow::Normal(JsValue::Bool(*b)),
            Expr::Null => Flow::Normal(JsValue::Null),
            Expr::Undefined => Flow::Normal(JsValue::Undefined),
            Expr::This => Flow::Normal(
                Scope::get(&self.current_scope, "this").unwrap_or(JsValue::Window),
            ),
            Expr::Ident(name) => Flow::Normal(
                Scope::get(&self.current_scope, name).unwrap_or(JsValue::Undefined),
            ),
            Expr::Array(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for item in items {
                    if let Expr::Spread(inner) = item {
                        match self.eval_expr(inner, dom) {
                            Flow::Normal(JsValue::Array(arr)) => vals.extend(arr.borrow().clone()),
                            Flow::Normal(JsValue::Set(set)) => vals.extend(set.borrow().clone()),
                            Flow::Normal(JsValue::Generator { values, index }) => {
                                let start = *index.borrow();
                                let all = values.borrow();
                                if start < all.len() {
                                    vals.extend(all[start..].iter().cloned());
                                }
                                *index.borrow_mut() = all.len();
                            }
                            Flow::Normal(v) => vals.push(v),
                            f => return f,
                        }
                    } else {
                        match self.eval_expr(item, dom) {
                            Flow::Normal(v) => vals.push(v),
                            f => return f,
                        }
                    }
                }
                Flow::Normal(JsValue::Array(Rc::new(RefCell::new(vals))))
            }
            Expr::Object(props) => {
                let mut map = HashMap::new();
                for prop in props {
                    match prop {
                        ObjectProp::Prop(k, v_expr) => match self.eval_expr(v_expr, dom) {
                            Flow::Normal(v) => {
                                map.insert(k.clone(), v);
                            }
                            f => return f,
                        },
                        ObjectProp::Computed(k_expr, v_expr) => {
                            let k = match self.eval_expr(k_expr, dom) {
                                Flow::Normal(kv) => kv.to_js_string(),
                                f => return f,
                            };
                            let v = match self.eval_expr(v_expr, dom) {
                                Flow::Normal(vv) => vv,
                                f => return f,
                            };
                            map.insert(k, v);
                        }
                        ObjectProp::Getter(name, body) => {
                            map.insert(
                                format!("__get_{name}"),
                                new_js_fn(
                                    Vec::new(),
                                    body.clone(),
                                    self.current_scope.clone(),
                                    false,
                                    false,
                                ),
                            );
                        }
                        ObjectProp::Setter(name, param, body) => {
                            map.insert(
                                format!("__set_{name}"),
                                new_js_fn(
                                    vec![Param {
                                        name: param.clone(),
                                        rest: false,
                                        default: None,
                                    }],
                                    body.clone(),
                                    self.current_scope.clone(),
                                    false,
                                    false,
                                ),
                            );
                        }
                        ObjectProp::Spread(expr) => match self.eval_expr(expr, dom) {
                            Flow::Normal(JsValue::Object(src)) => {
                                for (k, v) in src.borrow().iter() {
                                    if !k.starts_with("__") {
                                        map.insert(k.clone(), v.clone());
                                    }
                                }
                            }
                            Flow::Normal(_) => {}
                            f => return f,
                        },
                    }
                }
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(map))))
            }
            Expr::Function {
                name,
                params,
                body,
                is_async,
                is_generator,
            } => Flow::Normal(new_named_js_fn(
                name.clone(),
                params.clone(),
                body.clone(),
                self.current_scope.clone(),
                *is_async,
                *is_generator,
            )),
            Expr::Yield(inner) => {
                let v = match inner {
                    Some(e) => match self.eval_expr(e, dom) {
                        Flow::Normal(val) => val,
                        f => return f,
                    },
                    None => JsValue::Undefined,
                };
                if let Some(ref mut buf) = self.yield_collector {
                    buf.push(v.clone());
                }
                Flow::Normal(v)
            }
            Expr::Await(inner) => {
                let val = match self.eval_expr(inner, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                if let JsValue::Promise(state_rc) = val {
                    match state_rc.borrow().clone() {
                        PromiseState::Fulfilled(v) => Flow::Normal(*v),
                        PromiseState::Rejected(e) => Flow::Throw(*e),
                        PromiseState::Pending => Flow::Normal(JsValue::Undefined),
                    }
                } else {
                    Flow::Normal(val)
                }
            }
            Expr::New { callee, args } => {
                let target = match self.eval_expr(callee, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    match self.eval_expr(a, dom) {
                        Flow::Normal(v) => eval_args.push(v),
                        f => return f,
                    }
                }
                self.instantiate(target, eval_args, dom)
            }
            Expr::Unary { op, expr } => {
                if *op == UnaryOp::Delete {
                    if let Expr::Member {
                        object, property, ..
                    } = expr.as_ref()
                    {
                        if let Flow::Normal(JsValue::Object(map)) = self.eval_expr(object, dom) {
                            map.borrow_mut().remove(property);
                        }
                    }
                    return Flow::Normal(JsValue::Bool(true));
                }
                let v = match self.eval_expr(expr, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                let res = match op {
                    UnaryOp::Neg => JsValue::Number(-v.to_number()),
                    UnaryOp::Pos => JsValue::Number(v.to_number()),
                    UnaryOp::Not => JsValue::Bool(!v.is_truthy()),
                    UnaryOp::BitNot => JsValue::Number(!(v.to_number() as i32) as f64),
                    UnaryOp::Typeof => JsValue::String(v.type_of().to_string()),
                    UnaryOp::Void => JsValue::Undefined,
                    UnaryOp::Delete => unreachable!(),
                };
                Flow::Normal(res)
            }
            Expr::Binary { op, left, right } => {
                if *op == BinaryOp::Nullish {
                    let l = match self.eval_expr(left, dom) {
                        Flow::Normal(v) => v,
                        f => return f,
                    };
                    return if matches!(l, JsValue::Null | JsValue::Undefined) {
                        self.eval_expr(right, dom)
                    } else {
                        Flow::Normal(l)
                    };
                }
                if *op == BinaryOp::And {
                    let l = match self.eval_expr(left, dom) {
                        Flow::Normal(v) => v,
                        f => return f,
                    };
                    return if !l.is_truthy() {
                        Flow::Normal(l)
                    } else {
                        self.eval_expr(right, dom)
                    };
                }
                if *op == BinaryOp::Or {
                    let l = match self.eval_expr(left, dom) {
                        Flow::Normal(v) => v,
                        f => return f,
                    };
                    return if l.is_truthy() {
                        Flow::Normal(l)
                    } else {
                        self.eval_expr(right, dom)
                    };
                }
                let l = match self.eval_expr(left, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                let r = match self.eval_expr(right, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                Flow::Normal(eval_binary(*op, l, r))
            }
            Expr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                let c = match self.eval_expr(cond, dom) {
                    Flow::Normal(v) => v.is_truthy(),
                    f => return f,
                };
                if c {
                    self.eval_expr(then_expr, dom)
                } else {
                    self.eval_expr(else_expr, dom)
                }
            }
            Expr::Assign { target, op, value } => {
                if matches!(
                    op,
                    AssignOp::NullishAssign | AssignOp::OrAssign | AssignOp::AndAssign
                ) {
                    let cur = match self.eval_expr(target, dom) {
                        Flow::Normal(v) => v,
                        f => return f,
                    };
                    let should_assign = match op {
                        AssignOp::NullishAssign => matches!(cur, JsValue::Null | JsValue::Undefined),
                        AssignOp::OrAssign => !cur.is_truthy(),
                        AssignOp::AndAssign => cur.is_truthy(),
                        _ => false,
                    };
                    if !should_assign {
                        return Flow::Normal(cur);
                    }
                    let rhs = match self.eval_expr(value, dom) {
                        Flow::Normal(v) => v,
                        f => return f,
                    };
                    self.assign_target(target, rhs.clone(), dom);
                    return Flow::Normal(rhs);
                }
                let rhs = match self.eval_expr(value, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                let new_val = if *op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = match self.eval_expr(target, dom) {
                        Flow::Normal(v) => v,
                        f => return f,
                    };
                    let bop = match op {
                        AssignOp::AddAssign => BinaryOp::Add,
                        AssignOp::SubAssign => BinaryOp::Sub,
                        AssignOp::MulAssign => BinaryOp::Mul,
                        AssignOp::DivAssign => BinaryOp::Div,
                        AssignOp::ModAssign => BinaryOp::Mod,
                        AssignOp::PowAssign => BinaryOp::Pow,
                        AssignOp::Assign
                        | AssignOp::NullishAssign
                        | AssignOp::OrAssign
                        | AssignOp::AndAssign => unreachable!(),
                    };
                    eval_binary(bop, cur, rhs)
                };
                self.assign_target(target, new_val.clone(), dom);
                Flow::Normal(new_val)
            }
            Expr::Update {
                target,
                increment,
                prefix,
            } => {
                let cur = match self.eval_expr(target, dom) {
                    Flow::Normal(v) => v.to_number(),
                    f => return f,
                };
                let next = if *increment { cur + 1.0 } else { cur - 1.0 };
                self.assign_target(target, JsValue::Number(next), dom);
                Flow::Normal(JsValue::Number(if *prefix { next } else { cur }))
            }
            Expr::Member {
                object,
                property,
                optional,
            } => {
                let obj = match self.eval_expr(object, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                if *optional && matches!(obj, JsValue::Null | JsValue::Undefined) {
                    return Flow::Normal(JsValue::Undefined);
                }
                if let JsValue::Proxy { target, handler } = &obj {
                    let trap = match handler.as_ref() {
                        JsValue::Object(h) => h.borrow().get("get").cloned(),
                        _ => None,
                    };
                    if let Some(get_fn) = trap {
                        return self.call_value(
                            get_fn,
                            handler.as_ref().clone(),
                            vec![target.as_ref().clone(), JsValue::String(property.clone())],
                            dom,
                        );
                    }
                    return Flow::Normal(self.get_property(target, property, dom));
                }
                if let JsValue::Object(map) = &obj {
                    let getter = lookup_object_prop(map, &format!("__get_{property}"), 0);
                    if matches!(
                        getter,
                        JsValue::Function { .. }
                            | JsValue::BoundFunction { .. }
                            | JsValue::NativeFn(_)
                    ) {
                        return self.call_value(getter, obj.clone(), Vec::new(), dom);
                    }
                }
                Flow::Normal(self.get_property(&obj, property, dom))
            }
            Expr::Index { object, index } => {
                let obj = match self.eval_expr(object, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                let idx = match self.eval_expr(index, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                if matches!(&idx, JsValue::Symbol(1, _)) {
                    let items: Option<Vec<JsValue>> = match &obj {
                        JsValue::Array(arr) => Some(arr.borrow().clone()),
                        JsValue::Set(set) => Some(set.borrow().clone()),
                        JsValue::Map(entries) => Some(
                            entries
                                .borrow()
                                .iter()
                                .map(|(k, v)| {
                                    JsValue::Array(Rc::new(RefCell::new(vec![
                                        k.clone(),
                                        v.clone(),
                                    ])))
                                })
                                .collect(),
                        ),
                        JsValue::String(s) => {
                            Some(s.chars().map(|c| JsValue::String(c.to_string())).collect())
                        }
                        JsValue::Uint8Array(buf) => {
                            Some(buf.borrow().iter().map(|&b| JsValue::Number(b as f64)).collect())
                        }
                        _ => None,
                    };
                    if let Some(list) = items {
                        return Flow::Normal(JsValue::BoundFunction {
                            func: Box::new(JsValue::NativeFn("__iter_factory".into())),
                            this_arg: Box::new(JsValue::Array(Rc::new(RefCell::new(list)))),
                            bound_args: Vec::new(),
                        });
                    }
                }
                Flow::Normal(match obj {
                    JsValue::Array(arr) => {
                        let i = idx.to_number() as usize;
                        arr.borrow().get(i).cloned().unwrap_or(JsValue::Undefined)
                    }
                    JsValue::Uint8Array(buf) => {
                        let i = idx.to_number() as usize;
                        buf.borrow()
                            .get(i)
                            .map(|&b| JsValue::Number(b as f64))
                            .unwrap_or(JsValue::Undefined)
                    }
                    JsValue::String(s) => {
                        let i = idx.to_number() as usize;
                        s.chars()
                            .nth(i)
                            .map(|c| JsValue::String(c.to_string()))
                            .unwrap_or(JsValue::Undefined)
                    }
                    _ => {
                        let key = idx.to_js_string();
                        if let JsValue::Object(map) = &obj {
                            let getter = lookup_object_prop(map, &format!("__get_{key}"), 0);
                            if matches!(
                                getter,
                                JsValue::Function { .. }
                                    | JsValue::BoundFunction { .. }
                                    | JsValue::NativeFn(_)
                            ) {
                                return self.call_value(getter, obj.clone(), Vec::new(), dom);
                            }
                        }
                        self.get_property(&obj, &key, dom)
                    }
                })
            }
            Expr::Sequence(exprs) => {
                let mut last = JsValue::Undefined;
                for e in exprs {
                    match self.eval_expr(e, dom) {
                        Flow::Normal(v) => last = v,
                        f => return f,
                    }
                }
                Flow::Normal(last)
            }
            Expr::Call { callee, args } => {
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    if let Expr::Spread(inner) = a {
                        match self.eval_expr(inner, dom) {
                            Flow::Normal(JsValue::Array(arr)) => eval_args.extend(arr.borrow().clone()),
                            Flow::Normal(v) => eval_args.push(v),
                            f => return f,
                        }
                    } else {
                        match self.eval_expr(a, dom) {
                            Flow::Normal(v) => eval_args.push(v),
                            f => return f,
                        }
                    }
                }
                if let Expr::Member {
                    object,
                    property,
                    optional,
                } = callee.as_ref()
                {
                    let obj = match self.eval_expr(object, dom) {
                        Flow::Normal(v) => v,
                        f => return f,
                    };
                    if *optional && matches!(obj, JsValue::Null | JsValue::Undefined) {
                        return Flow::Normal(JsValue::Undefined);
                    }
                    return self.call_method(obj, property, eval_args, dom);
                }
                let func = match self.eval_expr(callee, dom) {
                    Flow::Normal(v) => v,
                    f => return f,
                };
                if let Expr::Ident(fn_id) = callee.as_ref() {
                    self.call_trace.push(fn_id.clone());
                    let r = self.call_value(func, JsValue::Window, eval_args, dom);
                    self.call_trace.pop();
                    return r;
                }
                self.call_value(func, JsValue::Window, eval_args, dom)
            }
        }
    }

    fn instantiate(&mut self, target: JsValue, args: Vec<JsValue>, dom: &mut Node) -> Flow {
        match target {
            JsValue::Class {
                name: cls_name,
                parent,
                methods,
                fields,
                closure,
                ..
            } => {
                let mut obj_map = HashMap::new();
                obj_map.insert("__class".into(), JsValue::String(cls_name));
                if let Some(ref pn) = parent {
                    obj_map.insert("__parent_class".into(), JsValue::String(pn.clone()));
                }
                let mut parent_ctor: Option<JsValue> = None;

                // Inherit methods & constructor from parent class if `extends` was used
                if let Some(parent_name) = parent {
                    if let Some(JsValue::Class {
                        methods: p_methods,
                        closure: p_closure,
                        ..
                    }) = Scope::get(&closure, &parent_name)
                    {
                        for pm in p_methods {
                            if pm.is_static {
                                continue;
                            }
                            if pm.name == "constructor" {
                                parent_ctor = Some(new_js_fn(
                                    pm.params,
                                    pm.body,
                                    p_closure.clone(),
                                    pm.is_async,
                                    false,
                                ));
                            } else {
                                let key = match pm.kind {
                                    MethodKind::Normal => pm.name,
                                    MethodKind::Getter => format!("__get_{}", pm.name),
                                    MethodKind::Setter => format!("__set_{}", pm.name),
                                };
                                obj_map.insert(
                                    key,
                                    new_js_fn(
                                        pm.params,
                                        pm.body,
                                        p_closure.clone(),
                                        pm.is_async,
                                        false,
                                    ),
                                );
                            }
                        }
                    }
                }

                let mut ctor: Option<ClassMethod> = None;
                for m in methods {
                    if m.is_static {
                        continue;
                    }
                    if m.name == "constructor" {
                        ctor = Some(m);
                    } else {
                        let key = match m.kind {
                            MethodKind::Normal => m.name,
                            MethodKind::Getter => format!("__get_{}", m.name),
                            MethodKind::Setter => format!("__set_{}", m.name),
                        };
                        obj_map.insert(
                            key,
                            new_js_fn(m.params, m.body, closure.clone(), m.is_async, false),
                        );
                    }
                }
                for f in fields {
                    if f.is_static {
                        continue;
                    }
                    let val = match f.init {
                        Some(e) => match self.eval_expr(&e, dom) {
                            Flow::Normal(v) => v,
                            fl => return fl,
                        },
                        None => JsValue::Undefined,
                    };
                    obj_map.insert(f.name, val);
                }
                let instance = JsValue::Object(Rc::new(RefCell::new(obj_map)));
                if let Some(c) = ctor {
                    let ctor_scope = Scope::new(Some(closure), true);
                    if let Some(pc) = parent_ctor {
                        ctor_scope.borrow_mut().vars.insert(
                            "super".to_string(),
                            JsValue::BoundFunction {
                                func: Box::new(pc),
                                this_arg: Box::new(instance.clone()),
                                bound_args: Vec::new(),
                            },
                        );
                    } else {
                        ctor_scope
                            .borrow_mut()
                            .vars
                            .insert("super".to_string(), JsValue::NativeFn("noop".into()));
                    }
                    let ctor_fn = new_js_fn(c.params, c.body, ctor_scope, false, false);
                    let _ = self.call_value(ctor_fn, instance.clone(), args, dom);
                } else if let Some(pc) = parent_ctor {
                    let _ = self.call_value(pc, instance.clone(), args, dom);
                }
                Flow::Normal(instance)
            }
            JsValue::MapStatic => Flow::Normal(JsValue::Map(Rc::new(RefCell::new(Vec::new())))),
            JsValue::SetStatic => Flow::Normal(JsValue::Set(Rc::new(RefCell::new(Vec::new())))),
            JsValue::RegExpStatic => {
                let pat = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                let flags = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                Flow::Normal(JsValue::RegExp(Rc::new(RefCell::new(OxideRegex::compile(
                    &pat, &flags,
                )))))
            }
            JsValue::ProxyStatic => {
                let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                let handler = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                Flow::Normal(JsValue::Proxy {
                    target: Box::new(target),
                    handler: Box::new(handler),
                })
            }
            JsValue::UrlSearchParamsStatic => {
                let raw = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                Flow::Normal(JsValue::UrlSearchParams(Rc::new(RefCell::new(
                    parse_query_params(&raw),
                ))))
            }
            JsValue::UrlStatic => {
                let raw = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                let base = args.get(1).map(|a| a.to_js_string());
                let parsed = if let Some(b) = base {
                    url::Url::parse(&b).and_then(|bu| bu.join(&raw)).ok()
                } else {
                    url::Url::parse(&raw).ok()
                };
                let mut m = HashMap::new();
                if let Some(u) = parsed {
                    let q = u.query().unwrap_or("").to_string();
                    m.insert("href".into(), JsValue::String(u.as_str().to_string()));
                    m.insert(
                        "protocol".into(),
                        JsValue::String(format!("{}:", u.scheme())),
                    );
                    m.insert(
                        "hostname".into(),
                        JsValue::String(u.host_str().unwrap_or("").to_string()),
                    );
                    m.insert("pathname".into(), JsValue::String(u.path().to_string()));
                    m.insert(
                        "search".into(),
                        JsValue::String(if q.is_empty() { String::new() } else { format!("?{q}") }),
                    );
                    m.insert(
                        "hash".into(),
                        JsValue::String(
                            u.fragment()
                                .map(|f| format!("#{f}"))
                                .unwrap_or_default(),
                        ),
                    );
                    m.insert(
                        "origin".into(),
                        JsValue::String(u.origin().ascii_serialization()),
                    );
                    m.insert(
                        "searchParams".into(),
                        JsValue::UrlSearchParams(Rc::new(RefCell::new(parse_query_params(&q)))),
                    );
                }
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::DomParserStatic => {
                let mut m = HashMap::new();
                m.insert("__domparser".into(), JsValue::Bool(true));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::ErrorStatic(err_name) => {
                let msg = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                let trace = self.call_trace.iter().rev().take(8).cloned().collect::<Vec<_>>().join(" <- ");
                let mut m = HashMap::new();
                m.insert("__class".into(), JsValue::String(err_name.clone()));
                m.insert("name".into(), JsValue::String(err_name));
                m.insert("message".into(), JsValue::String(msg));
                m.insert("stack".into(), JsValue::String(trace));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::EventStatic(is_custom) => {
                let ev_type = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                let mut m = HashMap::new();
                m.insert("__event".into(), JsValue::Bool(true));
                m.insert("type".into(), JsValue::String(ev_type));
                let mut bubbles = false;
                let mut cancelable = false;
                if let Some(JsValue::Object(opts)) = args.get(1) {
                    let ob = opts.borrow();
                    if let Some(b) = ob.get("bubbles") {
                        bubbles = b.is_truthy();
                    }
                    if let Some(c) = ob.get("cancelable") {
                        cancelable = c.is_truthy();
                    }
                    if is_custom {
                        m.insert(
                            "detail".into(),
                            ob.get("detail").cloned().unwrap_or(JsValue::Null),
                        );
                    }
                    for (k, v) in ob.iter() {
                        if !m.contains_key(k) {
                            m.insert(k.clone(), v.clone());
                        }
                    }
                } else if is_custom {
                    m.insert("detail".into(), JsValue::Null);
                }
                m.insert("bubbles".into(), JsValue::Bool(bubbles));
                m.insert("cancelable".into(), JsValue::Bool(cancelable));
                m.insert("defaultPrevented".into(), JsValue::Bool(false));
                m.insert("__stopped".into(), JsValue::Bool(false));
                m.insert("__stopped_immediate".into(), JsValue::Bool(false));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::FunctionStatic => {
                let mut params = Vec::new();
                let body_src = if let Some(last) = args.last() {
                    for a in &args[..args.len() - 1] {
                        for p in a.to_js_string().split(',') {
                            let pt = p.trim();
                            if !pt.is_empty() {
                                params.push(Param {
                                    name: pt.to_string(),
                                    rest: false,
                                    default: None,
                                });
                            }
                        }
                    }
                    last.to_js_string()
                } else {
                    String::new()
                };
                let body = parse_script(&body_src);
                Flow::Normal(new_js_fn(params, body, self.global.clone(), false, false))
            }
            JsValue::Date => {
                let ms = match args.first() {
                    None => SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0),
                    Some(JsValue::Number(n)) => *n as i64,
                    Some(JsValue::String(s)) => parse_iso_date(s).unwrap_or(0),
                    Some(other) => other.to_number() as i64,
                };
                Flow::Normal(JsValue::DateInstance(ms))
            }
            JsValue::ArrayBufferStatic => {
                let len = args.first().map(|a| a.to_number().max(0.0) as usize).unwrap_or(0);
                Flow::Normal(JsValue::Uint8Array(Rc::new(RefCell::new(vec![0u8; len]))))
            }
            JsValue::Uint8ArrayStatic => {
                let bytes = match args.first() {
                    Some(JsValue::Number(n)) => vec![0u8; (*n).max(0.0) as usize],
                    Some(JsValue::Array(arr)) => arr
                        .borrow()
                        .iter()
                        .map(|v| (v.to_number() as i64 & 0xFF) as u8)
                        .collect(),
                    Some(JsValue::Uint8Array(buf)) => buf.borrow().clone(),
                    _ => Vec::new(),
                };
                Flow::Normal(JsValue::Uint8Array(Rc::new(RefCell::new(bytes))))
            }
            JsValue::TextEncoderStatic => {
                let mut m = HashMap::new();
                m.insert("__text_encoder".into(), JsValue::Bool(true));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::TextDecoderStatic => {
                let mut m = HashMap::new();
                m.insert("__text_decoder".into(), JsValue::Bool(true));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::AbortControllerStatic => {
                let mut sig = HashMap::new();
                sig.insert("__abort_signal".into(), JsValue::Bool(true));
                sig.insert("aborted".into(), JsValue::Bool(false));
                sig.insert("reason".into(), JsValue::Undefined);
                sig.insert(
                    "__listeners".into(),
                    JsValue::Array(Rc::new(RefCell::new(Vec::new()))),
                );
                let sig_obj = JsValue::Object(Rc::new(RefCell::new(sig)));
                let mut ctrl = HashMap::new();
                ctrl.insert("__abort_controller".into(), JsValue::Bool(true));
                ctrl.insert("signal".into(), sig_obj);
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(ctrl))))
            }
            JsValue::HeadersStatic | JsValue::FormDataStatic => {
                let is_headers = matches!(target, JsValue::HeadersStatic);
                let mut entries: Vec<(JsValue, JsValue)> = Vec::new();
                if let Some(JsValue::Object(init)) = args.first() {
                    for (k, v) in init.borrow().iter() {
                        if !k.starts_with("__") {
                            let key = if is_headers { k.to_ascii_lowercase() } else { k.clone() };
                            entries.push((JsValue::String(key), JsValue::String(v.to_js_string())));
                        }
                    }
                }
                let mut m = HashMap::new();
                m.insert(
                    if is_headers { "__headers" } else { "__formdata" }.into(),
                    JsValue::Bool(true),
                );
                m.insert("__map".into(), JsValue::Map(Rc::new(RefCell::new(entries))));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::BlobStatic => {
                let mut content = Vec::new();
                if let Some(JsValue::Array(parts)) = args.first() {
                    for p in parts.borrow().iter() {
                        match p {
                            JsValue::Uint8Array(b) => content.extend_from_slice(&b.borrow()),
                            other => content.extend_from_slice(other.to_js_string().as_bytes()),
                        }
                    }
                }
                let mime = match args.get(1) {
                    Some(JsValue::Object(o)) => o
                        .borrow()
                        .get("type")
                        .map(|v| v.to_js_string())
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                let mut m = HashMap::new();
                m.insert("__blob".into(), JsValue::Bool(true));
                m.insert("size".into(), JsValue::Number(content.len() as f64));
                m.insert("type".into(), JsValue::String(mime));
                m.insert(
                    "__bytes".into(),
                    JsValue::Uint8Array(Rc::new(RefCell::new(content))),
                );
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::ResponseStatic => {
                let body = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                let status = match args.get(1) {
                    Some(JsValue::Object(o)) => {
                        o.borrow().get("status").map(|v| v.to_number()).unwrap_or(200.0)
                    }
                    _ => 200.0,
                };
                let mut m = HashMap::new();
                m.insert("status".into(), JsValue::Number(status));
                m.insert("ok".into(), JsValue::Bool((200.0..300.0).contains(&status)));
                m.insert("text".into(), JsValue::NativeFn(format!("__resp_text:{body}")));
                m.insert("json".into(), JsValue::NativeFn(format!("__resp_json:{body}")));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::RequestStatic => {
                let url_s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                let method = match args.get(1) {
                    Some(JsValue::Object(o)) => o
                        .borrow()
                        .get("method")
                        .map(|v| v.to_js_string())
                        .unwrap_or_else(|| "GET".into()),
                    _ => "GET".into(),
                };
                let mut m = HashMap::new();
                m.insert("url".into(), JsValue::String(url_s));
                m.insert("method".into(), JsValue::String(method));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::ObserverStubStatic => {
                let mut m = HashMap::new();
                m.insert("__observer_stub".into(), JsValue::Bool(true));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::CssStyleSheetStatic => {
                let mut m = HashMap::new();
                m.insert("__css_stylesheet".into(), JsValue::Bool(true));
                m.insert("cssRules".into(), JsValue::Array(Rc::new(RefCell::new(Vec::new()))));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::MutationObserverStatic => {
                let id = self.next_observer_id;
                self.next_observer_id += 1;
                let cb = args.into_iter().next().unwrap_or(JsValue::Undefined);
                self.observers.push(ObserverRecord {
                    id,
                    callback: cb,
                    targets: Vec::new(),
                });
                Flow::Normal(JsValue::MutationObserver(id))
            }
            JsValue::XhrStatic => {
                let mut m = HashMap::new();
                m.insert("__xhr".into(), JsValue::Bool(true));
                m.insert("readyState".into(), JsValue::Number(0.0));
                m.insert("status".into(), JsValue::Number(0.0));
                m.insert("responseText".into(), JsValue::String(String::new()));
                Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))))
            }
            JsValue::PromiseStatic => {
                let state = Rc::new(RefCell::new(PromiseState::Pending));
                if let Some(executor) = args.into_iter().next() {
                    let resolve_val = Rc::new(RefCell::new(None::<JsValue>));
                    let reject_val = Rc::new(RefCell::new(None::<JsValue>));
                    // Provide inline resolver/rejecter via temporary global hooks
                    let res_key = format!("__res_{}", self.steps);
                    let rej_key = format!("__rej_{}", self.steps);
                    let res_fn = JsValue::NativeFn(format!("__promise_set:{res_key}"));
                    let rej_fn = JsValue::NativeFn(format!("__promise_set:{rej_key}"));
                    let _ = self.call_value(executor, JsValue::Undefined, vec![res_fn, rej_fn], dom);
                    if let Some(v) = self.global.borrow_mut().vars.remove(&res_key) {
                        *resolve_val.borrow_mut() = Some(v);
                    }
                    if let Some(e) = self.global.borrow_mut().vars.remove(&rej_key) {
                        *reject_val.borrow_mut() = Some(e);
                    }
                    if let Some(v) = resolve_val.borrow().clone() {
                        *state.borrow_mut() = PromiseState::Fulfilled(Box::new(v));
                    } else if let Some(e) = reject_val.borrow().clone() {
                        *state.borrow_mut() = PromiseState::Rejected(Box::new(e));
                    }
                }
                Flow::Normal(JsValue::Promise(state))
            }
            JsValue::Function { ref props, .. } => {
                let mut m = HashMap::new();
                if let Some(proto) = props.borrow().get("prototype").cloned() {
                    m.insert("__proto__".to_string(), proto);
                }
                let instance = JsValue::Object(Rc::new(RefCell::new(m)));
                match self.call_value(target, instance.clone(), args, dom) {
                    Flow::Normal(ret @ (JsValue::Object(_) | JsValue::Array(_) | JsValue::Function { .. })) => {
                        Flow::Normal(ret)
                    }
                    Flow::Throw(e) => Flow::Throw(e),
                    _ => Flow::Normal(instance),
                }
            }
            _ => Flow::Normal(JsValue::Object(Rc::new(RefCell::new(HashMap::new())))),
        }
    }

    fn assign_target(&mut self, target: &Expr, val: JsValue, dom: &mut Node) {
        match target {
            Expr::Ident(name) => Scope::set(&self.current_scope, &self.global, name, val),
            Expr::Member {
                object, property, ..
            } => {
                if let Flow::Normal(obj) = self.eval_expr(object, dom) {
                    self.set_property(&obj, property, val, dom);
                }
            }
            Expr::Index { object, index } => {
                if let (Flow::Normal(obj), Flow::Normal(idx)) =
                    (self.eval_expr(object, dom), self.eval_expr(index, dom))
                {
                    if let JsValue::Array(arr) = obj {
                        let i = idx.to_number() as usize;
                        let mut v = arr.borrow_mut();
                        if i >= v.len() {
                            v.resize(i + 1, JsValue::Undefined);
                        }
                        v[i] = val;
                    } else if let JsValue::Uint8Array(buf) = obj {
                        let i = idx.to_number() as usize;
                        let mut v = buf.borrow_mut();
                        if i < v.len() {
                            v[i] = (val.to_number() as i64 & 0xFF) as u8;
                        }
                    } else {
                        self.set_property(&obj, &idx.to_js_string(), val, dom);
                    }
                }
            }
            _ => {}
        }
    }

    fn get_property(&self, obj: &JsValue, prop: &str, dom: &Node) -> JsValue {
        match obj {
            JsValue::Window => self
                .global
                .borrow()
                .vars
                .get(prop)
                .cloned()
                .unwrap_or(JsValue::Undefined),
            JsValue::Object(map) => lookup_object_prop(map, prop, 0),
            JsValue::Function { params, props, .. } => {
                if prop == "length" {
                    JsValue::Number(params.len() as f64)
                } else {
                    lookup_object_prop(props, prop, 0)
                }
            }
            JsValue::Class { statics, .. } => statics
                .borrow()
                .get(prop)
                .cloned()
                .unwrap_or(JsValue::Undefined),
            JsValue::Uint8Array(buf) => match prop {
                "length" | "byteLength" => JsValue::Number(buf.borrow().len() as f64),
                _ => JsValue::Undefined,
            },
            JsValue::Array(arr) => {
                if prop == "length" {
                    JsValue::Number(arr.borrow().len() as f64)
                } else {
                    JsValue::Undefined
                }
            }
            JsValue::RegExp(re) => match prop {
                "lastIndex" => JsValue::Number(re.borrow().last_index as f64),
                "source" => JsValue::String(re.borrow().pattern.clone()),
                "global" => JsValue::Bool(re.borrow().global),
                "ignoreCase" => JsValue::Bool(re.borrow().ignore_case),
                _ => JsValue::Undefined,
            },
            JsValue::String(s) => {
                if prop == "length" {
                    JsValue::Number(s.chars().count() as f64)
                } else {
                    JsValue::Undefined
                }
            }
            JsValue::ObjectStatic => {
                if prop == "prototype" {
                    self.object_proto.clone()
                } else {
                    JsValue::NativeFn(format!("__static_call:Object:{prop}"))
                }
            }
            JsValue::ArrayStatic => {
                if prop == "prototype" {
                    self.array_proto.clone()
                } else {
                    JsValue::NativeFn(format!("__static_call:Array:{prop}"))
                }
            }
            JsValue::StringStatic => {
                if prop == "prototype" {
                    self.string_proto.clone()
                } else {
                    JsValue::NativeFn(format!("__static_call:String:{prop}"))
                }
            }
            JsValue::FunctionStatic => {
                if prop == "prototype" {
                    self.function_proto.clone()
                } else {
                    JsValue::Undefined
                }
            }
            JsValue::Math => match prop {
                "PI" => JsValue::Number(std::f64::consts::PI),
                "E" => JsValue::Number(std::f64::consts::E),
                "LN2" => JsValue::Number(std::f64::consts::LN_2),
                "LN10" => JsValue::Number(std::f64::consts::LN_10),
                "SQRT2" => JsValue::Number(std::f64::consts::SQRT_2),
                _ => JsValue::NativeFn(format!("__static_call:Math:{prop}")),
            },
            JsValue::NumberStatic => match prop {
                "MAX_SAFE_INTEGER" => JsValue::Number(9_007_199_254_740_991.0),
                "MIN_SAFE_INTEGER" => JsValue::Number(-9_007_199_254_740_991.0),
                "MAX_VALUE" => JsValue::Number(f64::MAX),
                "MIN_VALUE" => JsValue::Number(f64::MIN_POSITIVE),
                "NaN" => JsValue::Number(f64::NAN),
                "POSITIVE_INFINITY" => JsValue::Number(f64::INFINITY),
                "NEGATIVE_INFINITY" => JsValue::Number(f64::NEG_INFINITY),
                _ => JsValue::NativeFn(format!("__static_call:Number:{prop}")),
            },
            JsValue::PromiseStatic => JsValue::NativeFn(format!("__static_call:Promise:{prop}")),
            JsValue::Json => JsValue::NativeFn(format!("__static_call:JSON:{prop}")),
            JsValue::Date => JsValue::NativeFn(format!("__static_call:Date:{prop}")),
            JsValue::Console => JsValue::NativeFn(format!("__static_call:console:{prop}")),
            JsValue::ReflectObj => JsValue::NativeFn(format!("__static_call:Reflect:{prop}")),
            JsValue::CustomElements => {
                JsValue::NativeFn(format!("__static_call:customElements:{prop}"))
            }
            JsValue::TrustedTypesObj => {
                JsValue::NativeFn(format!("__static_call:trustedTypes:{prop}"))
            }
            JsValue::CryptoObj => JsValue::NativeFn(format!("__static_call:crypto:{prop}")),
            JsValue::Performance => JsValue::NativeFn(format!("__static_call:performance:{prop}")),
            JsValue::HtmlElementBase => {
                if prop == "prototype" {
                    self.html_element_proto.clone()
                } else {
                    JsValue::Undefined
                }
            }
            JsValue::Document => match prop {
                "body" => dom
                    .find_by_tag("body")
                    .map(JsValue::DomNode)
                    .unwrap_or(JsValue::Null),
                "head" => dom
                    .find_by_tag("head")
                    .map(JsValue::DomNode)
                    .unwrap_or(JsValue::Null),
                "documentElement" => dom
                    .find_by_tag("html")
                    .map(JsValue::DomNode)
                    .unwrap_or(JsValue::Null),
                "title" => JsValue::String(dom.find_title().unwrap_or_default()),
                "readyState" => JsValue::String("complete".into()),
                "visibilityState" => JsValue::String("visible".into()),
                "hidden" => JsValue::Bool(false),
                "compatMode" => JsValue::String("CSS1Compat".into()),
                "URL" | "documentURI" => JsValue::String(self.page_url.clone()),
                "location" => self
                    .global
                    .borrow()
                    .vars
                    .get("location")
                    .cloned()
                    .unwrap_or(JsValue::Undefined),
                "currentScript" => JsValue::Null,
                "scripts" => {
                    let items: Vec<JsValue> = dom
                        .query_selector_all("script")
                        .into_iter()
                        .map(JsValue::DomNode)
                        .collect();
                    JsValue::Array(Rc::new(RefCell::new(items)))
                }
                "styleSheets" | "adoptedStyleSheets" => {
                    JsValue::Array(Rc::new(RefCell::new(Vec::new())))
                }
                "cookie" => {
                    let s = self
                        .cookies
                        .iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect::<Vec<_>>()
                        .join("; ");
                    JsValue::String(s)
                }
                "getElementById"
                | "querySelector"
                | "querySelectorAll"
                | "getElementsByTagName"
                | "getElementsByClassName"
                | "createElement"
                | "createElementNS"
                | "createTextNode"
                | "createDocumentFragment"
                | "createComment"
                | "createEvent"
                | "createRange"
                | "importNode"
                | "adoptNode"
                | "addEventListener"
                | "removeEventListener"
                | "dispatchEvent"
                | "write"
                | "writeln"
                | "hasFocus"
                | "elementFromPoint" => JsValue::NativeFn(format!("__doc_call:{prop}")),
                _ => JsValue::Undefined,
            },
            JsValue::HistoryObj => match prop {
                "length" => JsValue::Number(self.history_entries.len() as f64),
                "pushState" | "replaceState" | "back" | "forward" | "go" => {
                    JsValue::NativeFn(format!("__hist_call:{prop}"))
                }
                _ => JsValue::Undefined,
            },
            JsValue::SymbolStatic => match prop {
                "iterator" => JsValue::Symbol(1, "Symbol.iterator".into()),
                "toStringTag" => JsValue::Symbol(2, "Symbol.toStringTag".into()),
                _ => JsValue::Undefined,
            },
            JsValue::Map(entries) => {
                if prop == "size" {
                    JsValue::Number(entries.borrow().len() as f64)
                } else {
                    JsValue::Undefined
                }
            }
            JsValue::Set(entries) => {
                if prop == "size" {
                    JsValue::Number(entries.borrow().len() as f64)
                } else {
                    JsValue::Undefined
                }
            }
            JsValue::Canvas2D(uid) => match prop {
                "canvas" => JsValue::DomNode(*uid),
                "lineWidth" => JsValue::Number(
                    self.canvases
                        .get(uid)
                        .map(|c| c.line_width as f64)
                        .unwrap_or(1.0),
                ),
                "globalAlpha" => JsValue::Number(
                    self.canvases
                        .get(uid)
                        .map(|c| c.global_alpha as f64)
                        .unwrap_or(1.0),
                ),
                _ => JsValue::Undefined,
            },
            JsValue::DomNode(uid) => {
                let node = dom
                    .find_by_uid(*uid)
                    .or_else(|| self.detached.values().find_map(|r| r.find_by_uid(*uid)));
                let Some(node) = node else {
                    return JsValue::Undefined;
                };
                match prop {
                    "style" => JsValue::DomStyle(*uid),
                    "classList" => JsValue::DomClassList(*uid),
                    "shadowRoot" => self
                        .shadow_roots
                        .get(uid)
                        .copied()
                        .map(JsValue::DomNode)
                        .unwrap_or(JsValue::Null),
                    "content" => JsValue::DomNode(*uid),
                    "parentNode" | "parentElement" => dom
                        .find_parent_uid(*uid)
                        .map(JsValue::DomNode)
                        .unwrap_or(JsValue::Null),
                    "firstChild" => node
                        .children
                        .first()
                        .map(|c| JsValue::DomNode(c.uid))
                        .unwrap_or(JsValue::Null),
                    "lastChild" => node
                        .children
                        .last()
                        .map(|c| JsValue::DomNode(c.uid))
                        .unwrap_or(JsValue::Null),
                    "nextSibling" => dom
                        .find_next_sibling_uid(*uid)
                        .map(JsValue::DomNode)
                        .unwrap_or(JsValue::Null),
                    "innerHTML" => JsValue::String(node.inner_html()),
                    "outerHTML" => {
                        if let Some(el) = node.as_element() {
                            let mut attrs = String::new();
                            for (k, v) in &el.attrs {
                                attrs.push_str(&format!(" {k}=\"{v}\""));
                            }
                            JsValue::String(format!(
                                "<{}{}>{}</{}>",
                                el.tag,
                                attrs,
                                node.inner_html(),
                                el.tag
                            ))
                        } else {
                            JsValue::String(node.text_content())
                        }
                    }
                    "nodeType" => {
                        if node.as_element().is_some() {
                            JsValue::Number(1.0)
                        } else {
                            JsValue::Number(3.0)
                        }
                    }
                    "childNodes" => {
                        let kids: Vec<JsValue> =
                            node.children.iter().map(|c| JsValue::DomNode(c.uid)).collect();
                        JsValue::Array(Rc::new(RefCell::new(kids)))
                    }
                    "dataset" => {
                        let mut ds = HashMap::new();
                        if let Some(el) = node.as_element() {
                            for (k, v) in &el.attrs {
                                if let Some(rest) = k.strip_prefix("data-") {
                                    ds.insert(kebab_to_camel(rest), JsValue::String(v.clone()));
                                }
                            }
                        }
                        JsValue::Object(Rc::new(RefCell::new(ds)))
                    }
                    "children" => {
                        let kids: Vec<JsValue> = node
                            .children
                            .iter()
                            .filter(|c| c.as_element().is_some())
                            .map(|c| JsValue::DomNode(c.uid))
                            .collect();
                        JsValue::Array(Rc::new(RefCell::new(kids)))
                    }
                    "textContent" | "innerText" => JsValue::String(node.text_content()),
                    "tagName" | "nodeName" => node
                        .as_element()
                        .map(|e| JsValue::String(e.tag.to_ascii_uppercase()))
                        .unwrap_or(JsValue::Undefined),
                    "id" => JsValue::String(
                        node.as_element()
                            .and_then(|e| e.id())
                            .unwrap_or("")
                            .to_string(),
                    ),
                    "className" => JsValue::String(
                        node.as_element()
                            .and_then(|e| e.attr("class"))
                            .unwrap_or("")
                            .to_string(),
                    ),
                    "value" => JsValue::String(
                        node.as_element()
                            .and_then(|e| e.attr("value"))
                            .unwrap_or("")
                            .to_string(),
                    ),
                    "src" | "href" => {
                        let raw = node
                            .as_element()
                            .and_then(|e| e.attr(prop))
                            .unwrap_or("");
                        let resolved = if raw.is_empty() {
                            String::new()
                        } else if let Ok(base) = url::Url::parse(&self.page_url) {
                            base.join(raw)
                                .map(|u| u.to_string())
                                .unwrap_or_else(|_| raw.to_string())
                        } else {
                            raw.to_string()
                        };
                        JsValue::String(resolved)
                    }
                    "type" | "title" | "alt" | "name" | "rel" => JsValue::String(
                        node.as_element()
                            .and_then(|e| e.attr(prop))
                            .unwrap_or("")
                            .to_string(),
                    ),
                    "width" => {
                        let w = self
                            .canvases
                            .get(uid)
                            .map(|c| c.pixmap.width() as f64)
                            .or_else(|| {
                                node.as_element()
                                    .and_then(|e| e.attr("width"))
                                    .and_then(|s| s.parse::<f64>().ok())
                            })
                            .unwrap_or(300.0);
                        JsValue::Number(w)
                    }
                    "height" => {
                        let h = self
                            .canvases
                            .get(uid)
                            .map(|c| c.pixmap.height() as f64)
                            .or_else(|| {
                                node.as_element()
                                    .and_then(|e| e.attr("height"))
                                    .and_then(|s| s.parse::<f64>().ok())
                            })
                            .unwrap_or(150.0);
                        JsValue::Number(h)
                    }
                    "getAttribute"
                    | "setAttribute"
                    | "removeAttribute"
                    | "hasAttribute"
                    | "getAttributeNS"
                    | "setAttributeNS"
                    | "hasAttributes"
                    | "appendChild"
                    | "removeChild"
                    | "insertBefore"
                    | "replaceChild"
                    | "replaceWith"
                    | "replaceChildren"
                    | "remove"
                    | "append"
                    | "prepend"
                    | "after"
                    | "before"
                    | "cloneNode"
                    | "contains"
                    | "matches"
                    | "closest"
                    | "querySelector"
                    | "querySelectorAll"
                    | "getElementsByTagName"
                    | "getElementsByClassName"
                    | "addEventListener"
                    | "removeEventListener"
                    | "dispatchEvent"
                    | "getBoundingClientRect"
                    | "focus"
                    | "blur"
                    | "click"
                    | "scrollIntoView"
                    | "attachShadow"
                    | "insertAdjacentHTML"
                    | "insertAdjacentElement"
                    | "getContext"
                    | "toDataURL"
                    | "normalize" => JsValue::NativeFn(format!("__proto_call:{prop}")),
                    _ => JsValue::Undefined,
                }
            }
            _ => JsValue::Undefined,
        }
    }

    fn set_property(&mut self, obj: &JsValue, prop: &str, val: JsValue, dom: &mut Node) {
        match obj {
            JsValue::Window => {
                self.global.borrow_mut().vars.insert(prop.to_string(), val);
            }
            JsValue::Proxy { target, handler } => {
                let trap = match handler.as_ref() {
                    JsValue::Object(h) => h.borrow().get("set").cloned(),
                    _ => None,
                };
                if let Some(set_fn) = trap {
                    let _ = self.call_value(
                        set_fn,
                        handler.as_ref().clone(),
                        vec![
                            target.as_ref().clone(),
                            JsValue::String(prop.to_string()),
                            val,
                        ],
                        dom,
                    );
                } else {
                    self.set_property(target, prop, val, dom);
                }
            }
            JsValue::Object(map) => {
                let setter = lookup_object_prop(map, &format!("__set_{prop}"), 0);
                if matches!(
                    setter,
                    JsValue::Function { .. } | JsValue::BoundFunction { .. } | JsValue::NativeFn(_)
                ) {
                    let _ = self.call_value(setter, obj.clone(), vec![val], dom);
                } else {
                    map.borrow_mut().insert(prop.to_string(), val);
                }
            }
            JsValue::RegExp(re) => {
                if prop == "lastIndex" {
                    re.borrow_mut().last_index = val.to_number().max(0.0) as usize;
                }
            }
            JsValue::Array(arr) => {
                if prop == "length" {
                    let new_len = val.to_number().max(0.0) as usize;
                    arr.borrow_mut().resize(new_len, JsValue::Undefined);
                }
            }
            JsValue::Function { props, .. } => {
                props.borrow_mut().insert(prop.to_string(), val);
            }
            JsValue::Class { statics, .. } => {
                statics.borrow_mut().insert(prop.to_string(), val);
            }
            JsValue::DomNode(uid) => {
                let in_live_dom = dom.find_by_uid(*uid).is_some();
                let node = if let Some(n) = dom.find_by_uid_mut(*uid) {
                    self.dom_dirty = true;
                    Some(n)
                } else {
                    self.detached.get_mut(uid)
                };
                let Some(node) = node else {
                    return;
                };
                let text = val.to_js_string();
                match prop {
                    "textContent" | "innerText" => {
                        node.children = vec![Node::text(text)];
                        if in_live_dom {
                            self.notify_observers(*uid, "childList", dom);
                        }
                    }
                    "innerHTML" => {
                        let parsed = parse_html(&text);
                        node.children = parsed.children;
                        if in_live_dom {
                            self.notify_observers(*uid, "childList", dom);
                        }
                    }
                    "id" => {
                        if let Some(el) = node.as_element_mut() {
                            el.attrs.insert("id".to_string(), text);
                        }
                    }
                    "className" => {
                        if let Some(el) = node.as_element_mut() {
                            el.attrs.insert("class".to_string(), text);
                        }
                    }
                    "value" => {
                        if let Some(el) = node.as_element_mut() {
                            el.attrs.insert("value".to_string(), text);
                        }
                    }
                    "src" | "href" | "type" | "title" | "alt" | "name" | "rel" => {
                        if let Some(el) = node.as_element_mut() {
                            el.attrs.insert(prop.to_string(), text);
                        }
                    }
                    "async" | "defer" => {
                        if let Some(el) = node.as_element_mut() {
                            if val.is_truthy() {
                                el.attrs.insert(prop.to_string(), "true".to_string());
                            } else {
                                el.attrs.remove(prop);
                            }
                        }
                    }
                    "onclick" => {
                        self.event_listeners
                            .entry((*uid, "click".to_string()))
                            .or_default()
                            .push(val);
                    }
                    "onload" => {
                        self.event_listeners
                            .entry((*uid, "load".to_string()))
                            .or_default()
                            .push(val);
                    }
                    "onerror" => {
                        self.event_listeners
                            .entry((*uid, "error".to_string()))
                            .or_default()
                            .push(val);
                    }
                    _ => {}
                }
            }
            JsValue::Document => {
                if prop == "cookie" {
                    let raw = val.to_js_string();
                    let first = raw.split(';').next().unwrap_or("").trim();
                    if let Some((k, v)) = first.split_once('=') {
                        self.cookies.insert(k.trim().to_string(), v.trim().to_string());
                    }
                }
            }
            JsValue::Canvas2D(uid) => {
                if let Some(cs) = self.canvases.get_mut(uid) {
                    match prop {
                        "fillStyle" => {
                            if let Some(c) = parse_color(&val.to_js_string()) {
                                cs.fill_style = c;
                            }
                        }
                        "strokeStyle" => {
                            if let Some(c) = parse_color(&val.to_js_string()) {
                                cs.stroke_style = c;
                            }
                        }
                        "lineWidth" => {
                            cs.line_width = (val.to_number() as f32).max(0.5);
                        }
                        "globalAlpha" => {
                            cs.global_alpha = (val.to_number() as f32).clamp(0.0, 1.0);
                        }
                        _ => {}
                    }
                }
            }
            JsValue::DomStyle(uid) => {
                let css_prop = camel_to_kebab(prop);
                let css_val = val.to_js_string();
                if let Some(node) = dom.find_by_uid_mut(*uid) {
                    if let Some(el) = node.as_element_mut() {
                        el.set_inline_style(&css_prop, &css_val);
                        self.dom_dirty = true;
                    }
                } else if let Some(node) = self.detached.get_mut(uid) {
                    if let Some(el) = node.as_element_mut() {
                        el.set_inline_style(&css_prop, &css_val);
                    }
                }
            }
            _ => {}
        }
    }

    fn call_method(
        &mut self,
        obj: JsValue,
        method: &str,
        args: Vec<JsValue>,
        dom: &mut Node,
    ) -> Flow {
        match &obj {
            JsValue::Window => {
                match method {
                    "addEventListener" => {
                        let evt = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        if let Some(cb) = args.get(1) {
                            self.event_listeners
                                .entry((0, evt))
                                .or_default()
                                .push(cb.clone());
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "removeEventListener" => {
                        let evt = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        self.event_listeners.remove(&(0, evt));
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "dispatchEvent" => {
                        if let Some(ev_obj) = args.first().cloned() {
                            let ev_type = self.get_property(&ev_obj, "type", dom).to_js_string();
                            if let Some(list) = self.event_listeners.get(&(0, ev_type)).cloned() {
                                for cb in list {
                                    let _ = self.call_value(
                                        cb,
                                        JsValue::Window,
                                        vec![ev_obj.clone()],
                                        dom,
                                    );
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Bool(true));
                    }
                    _ => {}
                }
                let func = self.global.borrow().vars.get(method).cloned();
                if let Some(func) = func {
                    return self.call_value(func, JsValue::Window, args, dom);
                }
                return Flow::Normal(JsValue::Undefined);
            }
            JsValue::Console => {
                let msg = args
                    .iter()
                    .map(|a| a.to_js_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                self.console_logs.push(format!("[{method}] {msg}"));
                return Flow::Normal(JsValue::Undefined);
            }
            JsValue::Document => match method {
                "addEventListener" => {
                    let evt = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    if let Some(cb) = args.get(1) {
                        self.event_listeners
                            .entry((1, evt))
                            .or_default()
                            .push(cb.clone());
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                "dispatchEvent" => {
                    if let Some(ev_obj) = args.first().cloned() {
                        let ev_type = self.get_property(&ev_obj, "type", dom).to_js_string();
                        if let Some(list) = self.event_listeners.get(&(1, ev_type)).cloned() {
                            for cb in list {
                                let _ = self.call_value(
                                    cb,
                                    JsValue::Document,
                                    vec![ev_obj.clone()],
                                    dom,
                                );
                            }
                        }
                    }
                    return Flow::Normal(JsValue::Bool(true));
                }
                "getElementById" => {
                    let id = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    return Flow::Normal(
                        dom.find_by_id(&id)
                            .map(JsValue::DomNode)
                            .unwrap_or(JsValue::Null),
                    );
                }
                "querySelector" => {
                    let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    return Flow::Normal(
                        dom.query_selector(&sel)
                            .map(JsValue::DomNode)
                            .unwrap_or(JsValue::Null),
                    );
                }
                "querySelectorAll" => {
                    let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let items: Vec<JsValue> = dom
                        .query_selector_all(&sel)
                        .into_iter()
                        .map(JsValue::DomNode)
                        .collect();
                    return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(items))));
                }
                "getElementsByTagName" => {
                    let tag = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let items: Vec<JsValue> = dom
                        .query_selector_all(&tag)
                        .into_iter()
                        .map(JsValue::DomNode)
                        .collect();
                    return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(items))));
                }
                "getElementsByClassName" => {
                    let cls = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let items: Vec<JsValue> = dom
                        .query_selector_all(&format!(".{cls}"))
                        .into_iter()
                        .map(JsValue::DomNode)
                        .collect();
                    return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(items))));
                }
                "createElement" | "createElementNS" => {
                    let tag_idx = if method == "createElementNS" { 1 } else { 0 };
                    let tag = args
                        .get(tag_idx)
                        .map(|a| a.to_js_string().to_ascii_lowercase())
                        .unwrap_or_else(|| "div".to_string());
                    let node = Node::element(tag.clone(), HashMap::new(), Vec::new());
                    let uid = node.uid;
                    self.detached.insert(uid, node);
                    if let Some(cls) = self.custom_elements.get(&tag).cloned() {
                        if let Flow::Normal(JsValue::Object(inst_map)) =
                            self.instantiate(cls, Vec::new(), dom)
                        {
                            if let Some(cb_fn) = inst_map.borrow().get("connectedCallback").cloned() {
                                let _ = self.call_value(cb_fn, JsValue::DomNode(uid), Vec::new(), dom);
                            }
                        }
                    }
                    return Flow::Normal(JsValue::DomNode(uid));
                }
                "createTextNode" => {
                    let txt = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let node = Node::text(txt);
                    let uid = node.uid;
                    self.detached.insert(uid, node);
                    return Flow::Normal(JsValue::DomNode(uid));
                }
                "createDocumentFragment" => {
                    let node = Node::element("div".to_string(), HashMap::new(), Vec::new());
                    let uid = node.uid;
                    self.detached.insert(uid, node);
                    return Flow::Normal(JsValue::DomNode(uid));
                }
                "createComment" => {
                    let node = Node::text(String::new());
                    let uid = node.uid;
                    self.detached.insert(uid, node);
                    return Flow::Normal(JsValue::DomNode(uid));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::CustomElements => match method {
                "define" => {
                    let tag = args
                        .first()
                        .map(|a| a.to_js_string().to_ascii_lowercase())
                        .unwrap_or_default();
                    if let Some(cls) = args.get(1).cloned() {
                        self.custom_elements.insert(tag.clone(), cls.clone());
                        // Upgrade any existing matching elements in the live DOM and call connectedCallback
                        let existing_uids = dom.query_selector_all(&tag);
                        for uid in existing_uids {
                            if let Flow::Normal(JsValue::Object(inst_map)) =
                                self.instantiate(cls.clone(), Vec::new(), dom)
                            {
                                let cb = inst_map.borrow().get("connectedCallback").cloned();
                                if let Some(cb_fn) = cb {
                                    let _ = self.call_value(
                                        cb_fn,
                                        JsValue::DomNode(uid),
                                        Vec::new(),
                                        dom,
                                    );
                                }
                            }
                        }
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                "get" => {
                    let tag = args
                        .first()
                        .map(|a| a.to_js_string().to_ascii_lowercase())
                        .unwrap_or_default();
                    return Flow::Normal(
                        self.custom_elements
                            .get(&tag)
                            .cloned()
                            .unwrap_or(JsValue::Undefined),
                    );
                }
                "whenDefined" => {
                    let tag = args
                        .first()
                        .map(|a| a.to_js_string().to_ascii_lowercase())
                        .unwrap_or_default();
                    let cls = self
                        .custom_elements
                        .get(&tag)
                        .cloned()
                        .unwrap_or(JsValue::Undefined);
                    return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                        PromiseState::Fulfilled(Box::new(cls)),
                    ))));
                }
                "upgrade" => return Flow::Normal(JsValue::Undefined),
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::Function { .. } | JsValue::BoundFunction { .. } | JsValue::NativeFn(_) => {
                match method {
                    "call" => {
                        let this_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let call_args = if args.len() > 1 { args[1..].to_vec() } else { Vec::new() };
                        return self.call_value(obj, this_arg, call_args, dom);
                    }
                    "apply" => {
                        let this_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let call_args = match args.get(1) {
                            Some(JsValue::Array(arr)) => arr.borrow().clone(),
                            _ => Vec::new(),
                        };
                        return self.call_value(obj, this_arg, call_args, dom);
                    }
                    "bind" => {
                        let this_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let bound_args = if args.len() > 1 { args[1..].to_vec() } else { Vec::new() };
                        return Flow::Normal(JsValue::BoundFunction {
                            func: Box::new(obj),
                            this_arg: Box::new(this_arg),
                            bound_args,
                        });
                    }
                    _ => {
                        if let JsValue::Function { props, .. } = &obj {
                            let f = lookup_object_prop(props, method, 0);
                            if !matches!(f, JsValue::Undefined) {
                                return self.call_value(f, obj.clone(), args, dom);
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                }
            }
            JsValue::Map(entries) => {
                let rc = entries.clone();
                match method {
                    "set" => {
                        let k = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let v = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                        let mut list = rc.borrow_mut();
                        if let Some(pair) = list.iter_mut().find(|(ek, _)| js_eq(ek, &k)) {
                            pair.1 = v;
                        } else {
                            list.push((k, v));
                        }
                        drop(list);
                        return Flow::Normal(JsValue::Map(rc));
                    }
                    "get" => {
                        let k = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let val = rc
                            .borrow()
                            .iter()
                            .find(|(ek, _)| js_eq(ek, &k))
                            .map(|(_, v)| v.clone())
                            .unwrap_or(JsValue::Undefined);
                        return Flow::Normal(val);
                    }
                    "has" => {
                        let k = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let has = rc.borrow().iter().any(|(ek, _)| js_eq(ek, &k));
                        return Flow::Normal(JsValue::Bool(has));
                    }
                    "delete" => {
                        let k = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let mut list = rc.borrow_mut();
                        let before = list.len();
                        list.retain(|(ek, _)| !js_eq(ek, &k));
                        return Flow::Normal(JsValue::Bool(list.len() < before));
                    }
                    "clear" => {
                        rc.borrow_mut().clear();
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "forEach" => {
                        let snap = rc.borrow().clone();
                        if let Some(cb) = args.into_iter().next() {
                            for (k, v) in snap {
                                let _ = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![v, k],
                                    dom,
                                );
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    _ => return Flow::Normal(JsValue::Undefined),
                }
            }
            JsValue::Set(entries) => {
                let rc = entries.clone();
                match method {
                    "add" => {
                        let v = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let mut list = rc.borrow_mut();
                        if !list.iter().any(|x| js_eq(x, &v)) {
                            list.push(v);
                        }
                        drop(list);
                        return Flow::Normal(JsValue::Set(rc));
                    }
                    "has" => {
                        let v = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let has = rc.borrow().iter().any(|x| js_eq(x, &v));
                        return Flow::Normal(JsValue::Bool(has));
                    }
                    "delete" => {
                        let v = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let mut list = rc.borrow_mut();
                        let before = list.len();
                        list.retain(|x| !js_eq(x, &v));
                        return Flow::Normal(JsValue::Bool(list.len() < before));
                    }
                    "clear" => {
                        rc.borrow_mut().clear();
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "forEach" => {
                        let snap = rc.borrow().clone();
                        if let Some(cb) = args.into_iter().next() {
                            for v in snap {
                                let _ = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![v.clone(), v],
                                    dom,
                                );
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    _ => return Flow::Normal(JsValue::Undefined),
                }
            }
            JsValue::DomNode(uid) => {
                let uid = *uid;
                match method {
                    "addEventListener" => {
                        let evt = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        if let Some(cb) = args.get(1) {
                            self.event_listeners
                                .entry((uid, evt))
                                .or_default()
                                .push(cb.clone());
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "removeEventListener" => {
                        let evt = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        self.event_listeners.remove(&(uid, evt));
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "dispatchEvent" => {
                        if let Some(ev_obj) = args.first().cloned() {
                            let ev_type = self.get_property(&ev_obj, "type", dom).to_js_string();
                            let bubbles = self.get_property(&ev_obj, "bubbles", dom).is_truthy();
                            if let JsValue::Object(ref ev_map) = ev_obj {
                                ev_map.borrow_mut().insert("target".into(), JsValue::DomNode(uid));
                            }
                            let mut cur = Some(uid);
                            while let Some(cur_uid) = cur {
                                if let JsValue::Object(ref ev_map) = ev_obj {
                                    ev_map
                                        .borrow_mut()
                                        .insert("currentTarget".into(), JsValue::DomNode(cur_uid));
                                }
                                if let Some(list) =
                                    self.event_listeners.get(&(cur_uid, ev_type.clone())).cloned()
                                {
                                    for cb in list {
                                        let _ = self.call_value(
                                            cb,
                                            JsValue::DomNode(cur_uid),
                                            vec![ev_obj.clone()],
                                            dom,
                                        );
                                        if let JsValue::Object(ref ev_map) = ev_obj {
                                            if ev_map
                                                .borrow()
                                                .get("__stopped_immediate")
                                                .is_some_and(|v| v.is_truthy())
                                            {
                                                break;
                                            }
                                        }
                                    }
                                }
                                let stopped = match &ev_obj {
                                    JsValue::Object(ev_map) => ev_map
                                        .borrow()
                                        .get("__stopped")
                                        .is_some_and(|v| v.is_truthy()),
                                    _ => false,
                                };
                                if !bubbles || stopped {
                                    break;
                                }
                                cur = dom.find_parent_uid(cur_uid);
                            }
                            let cancelled = match &ev_obj {
                                JsValue::Object(ev_map) => ev_map
                                    .borrow()
                                    .get("defaultPrevented")
                                    .is_some_and(|v| v.is_truthy()),
                                _ => false,
                            };
                            return Flow::Normal(JsValue::Bool(!cancelled));
                        }
                        return Flow::Normal(JsValue::Bool(true));
                    }
                    "attachShadow" => {
                        // Attach an open shadow root wrapper inside the host element so layout renders it!
                        let shadow_node = Node::element("div".to_string(), HashMap::new(), Vec::new());
                        let shadow_uid = shadow_node.uid;
                        if let Some(host) = dom.find_by_uid_mut(uid) {
                            host.children.push(shadow_node);
                            self.dom_dirty = true;
                        } else if let Some(host) = self.detached.get_mut(&uid) {
                            host.children.push(shadow_node);
                        }
                        self.shadow_roots.insert(uid, shadow_uid);
                        return Flow::Normal(JsValue::DomNode(shadow_uid));
                    }
                    "setAttribute" => {
                        let k = args
                            .first()
                            .map(|a| a.to_js_string().to_ascii_lowercase())
                            .unwrap_or_default();
                        let v = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                        if let Some(n) = dom.find_by_uid_mut(uid) {
                            if let Some(el) = n.as_element_mut() {
                                el.attrs.insert(k, v);
                                self.dom_dirty = true;
                            }
                        } else if let Some(n) = self.detached.get_mut(&uid) {
                            if let Some(el) = n.as_element_mut() {
                                el.attrs.insert(k, v);
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "getAttribute" => {
                        let k = args
                            .first()
                            .map(|a| a.to_js_string().to_ascii_lowercase())
                            .unwrap_or_default();
                        let val = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .and_then(|n| n.as_element())
                            .and_then(|e| e.attr(&k))
                            .map(|s| JsValue::String(s.to_string()))
                            .unwrap_or(JsValue::Null);
                        return Flow::Normal(val);
                    }
                    "hasAttribute" => {
                        let k = args
                            .first()
                            .map(|a| a.to_js_string().to_ascii_lowercase())
                            .unwrap_or_default();
                        let has = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .and_then(|n| n.as_element())
                            .is_some_and(|e| e.attrs.contains_key(&k));
                        return Flow::Normal(JsValue::Bool(has));
                    }
                    "removeAttribute" => {
                        let k = args
                            .first()
                            .map(|a| a.to_js_string().to_ascii_lowercase())
                            .unwrap_or_default();
                        if let Some(n) = dom.find_by_uid_mut(uid) {
                            if let Some(el) = n.as_element_mut() {
                                el.attrs.remove(&k);
                                self.dom_dirty = true;
                            }
                        } else if let Some(n) = self.detached.get_mut(&uid) {
                            if let Some(el) = n.as_element_mut() {
                                el.attrs.remove(&k);
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "toggleAttribute" => {
                        let k = args
                            .first()
                            .map(|a| a.to_js_string().to_ascii_lowercase())
                            .unwrap_or_default();
                        let mut now_has = false;
                        if let Some(n) = dom.find_by_uid_mut(uid).or_else(|| self.detached.get_mut(&uid)) {
                            if let Some(el) = n.as_element_mut() {
                                if el.attrs.contains_key(&k) {
                                    el.attrs.remove(&k);
                                    now_has = false;
                                } else {
                                    el.attrs.insert(k, String::new());
                                    now_has = true;
                                }
                                self.dom_dirty = true;
                            }
                        }
                        return Flow::Normal(JsValue::Bool(now_has));
                    }
                    "append" | "prepend" | "replaceChildren" => {
                        let mut new_nodes = Vec::new();
                        for a in args {
                            match a {
                                JsValue::DomNode(cid) => {
                                    if let Some(cnode) = self.detached.remove(&cid) {
                                        new_nodes.push(cnode);
                                    }
                                }
                                other => new_nodes.push(Node::text(other.to_js_string())),
                            }
                        }
                        if let Some(parent) = dom.find_by_uid_mut(uid) {
                            match method {
                                "append" => parent.children.extend(new_nodes),
                                "prepend" => {
                                    for (i, n) in new_nodes.into_iter().enumerate() {
                                        parent.children.insert(i, n);
                                    }
                                }
                                "replaceChildren" => parent.children = new_nodes,
                                _ => {}
                            }
                            self.dom_dirty = true;
                        } else if let Some(parent) = self.detached.get_mut(&uid) {
                            match method {
                                "append" => parent.children.extend(new_nodes),
                                "prepend" => {
                                    for (i, n) in new_nodes.into_iter().enumerate() {
                                        parent.children.insert(i, n);
                                    }
                                }
                                "replaceChildren" => parent.children = new_nodes,
                                _ => {}
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "insertAdjacentHTML" => {
                        let pos = args
                            .first()
                            .map(|a| a.to_js_string().to_ascii_lowercase())
                            .unwrap_or_default();
                        let html = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                        let parsed = parse_html(&html);
                        let nodes = parsed.children;
                        if let Some(target) = dom.find_by_uid_mut(uid) {
                            match pos.as_str() {
                                "afterbegin" => {
                                    for (i, n) in nodes.into_iter().enumerate() {
                                        target.children.insert(i, n);
                                    }
                                    self.dom_dirty = true;
                                }
                                "beforeend" => {
                                    target.children.extend(nodes);
                                    self.dom_dirty = true;
                                }
                                _ => {}
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "getElementsByTagName" => {
                        let tag = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let found: Vec<JsValue> = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .map(|n| n.query_selector_all(&tag))
                            .unwrap_or_default()
                            .into_iter()
                            .map(JsValue::DomNode)
                            .collect();
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(found))));
                    }
                    "getElementsByClassName" => {
                        let cls = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let found: Vec<JsValue> = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .map(|n| n.query_selector_all(&format!(".{cls}")))
                            .unwrap_or_default()
                            .into_iter()
                            .map(JsValue::DomNode)
                            .collect();
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(found))));
                    }
                    "click" => {
                        let _ = self.dispatch_click(uid, dom);
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "focus" | "blur" => return Flow::Normal(JsValue::Undefined),
                    "getContext" => {
                        let kind = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        if kind.eq_ignore_ascii_case("2d") {
                            if !self.canvases.contains_key(&uid) {
                                let (w, h) = dom
                                    .find_by_uid(uid)
                                    .or_else(|| self.detached.get(&uid))
                                    .and_then(|n| n.as_element())
                                    .map(|e| {
                                        let w = e
                                            .attr("width")
                                            .and_then(|s| s.parse::<u32>().ok())
                                            .unwrap_or(300);
                                        let h = e
                                            .attr("height")
                                            .and_then(|s| s.parse::<u32>().ok())
                                            .unwrap_or(150);
                                        (w, h)
                                    })
                                    .unwrap_or((300, 150));
                                self.canvases.insert(uid, CanvasState::new(w, h));
                            }
                            return Flow::Normal(JsValue::Canvas2D(uid));
                        }
                        return Flow::Normal(JsValue::Null);
                    }
                    "appendChild" => {
                        if let Some(JsValue::DomNode(child_uid)) = args.first() {
                            let child_uid = *child_uid;
                            if let Some(child_node) = self.detached.remove(&child_uid) {
                                let dyn_script = extract_dynamic_script(&child_node);
                                let in_live = dom.find_by_uid(uid).is_some();
                                if let Some(parent) = dom.find_by_uid_mut(uid) {
                                    parent.children.push(child_node);
                                    self.dom_dirty = true;
                                    self.notify_observers(uid, "childList", dom);
                                } else if let Some(parent) = self.detached.get_mut(&uid) {
                                    parent.children.push(child_node);
                                }
                                if in_live {
                                    if let Some((src_opt, inline_code)) = dyn_script {
                                        self.maybe_exec_dynamic_script(
                                            child_uid,
                                            src_opt,
                                            inline_code,
                                            dom,
                                        );
                                    }
                                }
                            }
                            return Flow::Normal(JsValue::DomNode(child_uid));
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "removeChild" => {
                        if let Some(JsValue::DomNode(child_uid)) = args.first() {
                            if let Some(parent) = dom.find_by_uid_mut(uid) {
                                if parent.remove_by_uid(*child_uid) {
                                    self.dom_dirty = true;
                                }
                            }
                            return Flow::Normal(JsValue::DomNode(*child_uid));
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "querySelector" => {
                        let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let found = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .and_then(|n| n.query_selector(&sel));
                        return Flow::Normal(found.map(JsValue::DomNode).unwrap_or(JsValue::Null));
                    }
                    "querySelectorAll" => {
                        let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let found: Vec<JsValue> = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .map(|n| n.query_selector_all(&sel))
                            .unwrap_or_default()
                            .into_iter()
                            .map(JsValue::DomNode)
                            .collect();
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(found))));
                    }
                    "matches" => {
                        let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let m = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .is_some_and(|n| node_matches_simple(n, sel.trim()));
                        return Flow::Normal(JsValue::Bool(m));
                    }
                    "closest" => {
                        let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let mut cur = Some(uid);
                        while let Some(cid) = cur {
                            if let Some(n) = dom.find_by_uid(cid) {
                                if node_matches_simple(n, sel.trim()) {
                                    return Flow::Normal(JsValue::DomNode(cid));
                                }
                            }
                            cur = dom.find_parent_uid(cid);
                        }
                        return Flow::Normal(JsValue::Null);
                    }
                    "getBoundingClientRect" => {
                        let mut r = HashMap::new();
                        for k in ["x", "y", "width", "height", "top", "left", "right", "bottom"] {
                            r.insert(k.into(), JsValue::Number(0.0));
                        }
                        return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(r))));
                    }
                    "remove" => {
                        if dom.remove_by_uid(uid) {
                            self.dom_dirty = true;
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "cloneNode" => {
                        let cloned = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .map(|n| n.clone_deep());
                        if let Some(c) = cloned {
                            let new_uid = c.uid;
                            self.detached.insert(new_uid, c);
                            return Flow::Normal(JsValue::DomNode(new_uid));
                        }
                        return Flow::Normal(JsValue::Null);
                    }
                    "insertBefore" => {
                        if let Some(JsValue::DomNode(new_uid)) = args.first() {
                            let new_uid = *new_uid;
                            let ref_uid = match args.get(1) {
                                Some(JsValue::DomNode(r)) => Some(*r),
                                _ => None,
                            };
                            if let Some(child_node) = self.detached.remove(&new_uid) {
                                let dyn_script = extract_dynamic_script(&child_node);
                                let in_live = dom.find_by_uid(uid).is_some();
                                if let Some(parent) = dom.find_by_uid_mut(uid) {
                                    if let Some(r_uid) = ref_uid {
                                        if let Some(pos) =
                                            parent.children.iter().position(|c| c.uid == r_uid)
                                        {
                                            parent.children.insert(pos, child_node);
                                        } else {
                                            parent.children.push(child_node);
                                        }
                                    } else {
                                        parent.children.push(child_node);
                                    }
                                    self.dom_dirty = true;
                                }
                                if in_live {
                                    if let Some((src_opt, inline_code)) = dyn_script {
                                        self.maybe_exec_dynamic_script(
                                            new_uid,
                                            src_opt,
                                            inline_code,
                                            dom,
                                        );
                                    }
                                }
                            }
                            return Flow::Normal(JsValue::DomNode(new_uid));
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    _ => {
                        if let JsValue::Object(ref proto) = self.html_element_proto {
                            let f = lookup_object_prop(proto, method, 0);
                            if !matches!(f, JsValue::Undefined) {
                                return self.call_value(f, JsValue::DomNode(uid), args, dom);
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                }
            }
            JsValue::Canvas2D(uid) => {
                let uid = *uid;
                if let Some(cs) = self.canvases.get_mut(&uid) {
                    let argf = |i: usize, def: f32| {
                        args.get(i).map(|a| a.to_number() as f32).unwrap_or(def)
                    };
                    match method {
                        "fillRect" => {
                            let (x, y, w, h) = (argf(0, 0.0), argf(1, 0.0), argf(2, 0.0), argf(3, 0.0));
                            if let Some(r) = SkRect::from_xywh(x, y, w, h) {
                                let mut p = Paint::default();
                                p.set_color(cs.sk_color(cs.fill_style));
                                p.anti_alias = true;
                                cs.pixmap.fill_rect(r, &p, cs.transform, None);
                                self.dom_dirty = true;
                            }
                        }
                        "strokeRect" => {
                            let (x, y, w, h) = (argf(0, 0.0), argf(1, 0.0), argf(2, 0.0), argf(3, 0.0));
                            if let Some(r) = SkRect::from_xywh(x, y, w, h) {
                                let path = PathBuilder::from_rect(r);
                                let mut p = Paint::default();
                                p.set_color(cs.sk_color(cs.stroke_style));
                                p.anti_alias = true;
                                let st = Stroke {
                                    width: cs.line_width,
                                    ..Default::default()
                                };
                                cs.pixmap.stroke_path(&path, &p, &st, cs.transform, None);
                                self.dom_dirty = true;
                            }
                        }
                        "clearRect" => {
                            let (x, y, w, h) = (argf(0, 0.0), argf(1, 0.0), argf(2, 0.0), argf(3, 0.0));
                            if x <= 0.0
                                && y <= 0.0
                                && w >= cs.pixmap.width() as f32
                                && h >= cs.pixmap.height() as f32
                            {
                                cs.pixmap.fill(SkColor::TRANSPARENT);
                            } else if let Some(r) = SkRect::from_xywh(x, y, w, h) {
                                let mut p = Paint {
                                    blend_mode: tiny_skia::BlendMode::Clear,
                                    ..Default::default()
                                };
                                p.set_color(SkColor::TRANSPARENT);
                                cs.pixmap.fill_rect(r, &p, cs.transform, None);
                            }
                            self.dom_dirty = true;
                        }
                        "beginPath" => {
                            cs.path = PathBuilder::new();
                        }
                        "closePath" => {
                            cs.path.close();
                        }
                        "moveTo" => {
                            cs.path.move_to(argf(0, 0.0), argf(1, 0.0));
                        }
                        "lineTo" => {
                            cs.path.line_to(argf(0, 0.0), argf(1, 0.0));
                        }
                        "rect" => {
                            let (x, y, w, h) = (argf(0, 0.0), argf(1, 0.0), argf(2, 0.0), argf(3, 0.0));
                            if let Some(r) = SkRect::from_xywh(x, y, w, h) {
                                cs.path.push_rect(r);
                            }
                        }
                        "arc" => {
                            let (cx, cy, r) = (argf(0, 0.0), argf(1, 0.0), argf(2, 0.0).max(0.0));
                            let start = argf(3, 0.0);
                            let end = argf(4, std::f32::consts::TAU);
                            let steps = 28usize;
                            for i in 0..=steps {
                                let a = start + (end - start) * (i as f32 / steps as f32);
                                let px = cx + r * a.cos();
                                let py = cy + r * a.sin();
                                if i == 0 {
                                    cs.path.move_to(px, py);
                                } else {
                                    cs.path.line_to(px, py);
                                }
                            }
                        }
                        "fill" => {
                            let pb = std::mem::replace(&mut cs.path, PathBuilder::new());
                            if let Some(path) = pb.finish() {
                                let mut p = Paint::default();
                                p.set_color(cs.sk_color(cs.fill_style));
                                p.anti_alias = true;
                                cs.pixmap
                                    .fill_path(&path, &p, FillRule::Winding, cs.transform, None);
                                self.dom_dirty = true;
                            }
                        }
                        "stroke" => {
                            let pb = std::mem::replace(&mut cs.path, PathBuilder::new());
                            if let Some(path) = pb.finish() {
                                let mut p = Paint::default();
                                p.set_color(cs.sk_color(cs.stroke_style));
                                p.anti_alias = true;
                                let st = Stroke {
                                    width: cs.line_width,
                                    line_cap: LineCap::Round,
                                    line_join: LineJoin::Round,
                                    ..Default::default()
                                };
                                cs.pixmap.stroke_path(&path, &p, &st, cs.transform, None);
                                self.dom_dirty = true;
                            }
                        }
                        "save" => {
                            cs.saved.push((
                                cs.transform,
                                cs.fill_style,
                                cs.stroke_style,
                                cs.line_width,
                                cs.global_alpha,
                            ));
                        }
                        "restore" => {
                            if let Some((tr, fs, ss, lw, ga)) = cs.saved.pop() {
                                cs.transform = tr;
                                cs.fill_style = fs;
                                cs.stroke_style = ss;
                                cs.line_width = lw;
                                cs.global_alpha = ga;
                            }
                        }
                        "translate" => {
                            cs.transform = cs.transform.pre_translate(argf(0, 0.0), argf(1, 0.0));
                        }
                        "scale" => {
                            cs.transform = cs.transform.pre_scale(argf(0, 1.0), argf(1, 1.0));
                        }
                        "rotate" => {
                            let deg = argf(0, 0.0).to_degrees();
                            cs.transform = cs.transform.pre_rotate(deg);
                        }
                        _ => {}
                    }
                }
                return Flow::Normal(JsValue::Undefined);
            }
            JsValue::DomClassList(uid) => {
                let uid = *uid;
                let cls = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                let res = match method {
                    "add" => {
                        if let Some(n) = dom.find_by_uid_mut(uid) {
                            if let Some(el) = n.as_element_mut() {
                                el.add_class(&cls);
                                self.dom_dirty = true;
                            }
                        }
                        JsValue::Undefined
                    }
                    "querySelector" => {
                        let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let found = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .and_then(|n| n.query_selector(&sel));
                        return Flow::Normal(found.map(JsValue::DomNode).unwrap_or(JsValue::Null));
                    }
                    "querySelectorAll" => {
                        let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let found: Vec<JsValue> = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .map(|n| n.query_selector_all(&sel))
                            .unwrap_or_default()
                            .into_iter()
                            .map(JsValue::DomNode)
                            .collect();
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(found))));
                    }
                    "matches" => {
                        let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let m = dom
                            .find_by_uid(uid)
                            .or_else(|| self.detached.get(&uid))
                            .is_some_and(|n| node_matches_simple(n, sel.trim()));
                        return Flow::Normal(JsValue::Bool(m));
                    }
                    "closest" => {
                        let sel = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let mut cur = Some(uid);
                        while let Some(cid) = cur {
                            if let Some(n) = dom.find_by_uid(cid) {
                                if node_matches_simple(n, sel.trim()) {
                                    return Flow::Normal(JsValue::DomNode(cid));
                                }
                            }
                            cur = dom.find_parent_uid(cid);
                        }
                        return Flow::Normal(JsValue::Null);
                    }
                    "getBoundingClientRect" => {
                        let mut r = HashMap::new();
                        for k in ["x", "y", "width", "height", "top", "left", "right", "bottom"] {
                            r.insert(k.into(), JsValue::Number(0.0));
                        }
                        return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(r))));
                    }
                    "remove" => {
                        if let Some(n) = dom.find_by_uid_mut(uid) {
                            if let Some(el) = n.as_element_mut() {
                                el.remove_class(&cls);
                                self.dom_dirty = true;
                            }
                        }
                        JsValue::Undefined
                    }
                    "toggle" => {
                        let mut added = false;
                        if let Some(n) = dom.find_by_uid_mut(uid) {
                            if let Some(el) = n.as_element_mut() {
                                added = el.toggle_class(&cls);
                                self.dom_dirty = true;
                            }
                        }
                        JsValue::Bool(added)
                    }
                    "contains" => {
                        let has = dom
                            .find_by_uid(uid)
                            .and_then(|n| n.as_element())
                            .is_some_and(|e| e.classes().iter().any(|c| *c == cls.as_str()));
                        JsValue::Bool(has)
                    }
                    _ => JsValue::Undefined,
                };
                return Flow::Normal(res);
            }
            JsValue::LocalStorage => {
                let k = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                let res = match method {
                    "getItem" => self
                        .local_storage
                        .get(&k)
                        .cloned()
                        .map(JsValue::String)
                        .unwrap_or(JsValue::Null),
                    "setItem" => {
                        let v = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                        self.local_storage.insert(k, v);
                        save_kv(&self.origin_key, &self.local_storage);
                        JsValue::Undefined
                    }
                    "removeItem" => {
                        self.local_storage.remove(&k);
                        save_kv(&self.origin_key, &self.local_storage);
                        JsValue::Undefined
                    }
                    "clear" => {
                        self.local_storage.clear();
                        save_kv(&self.origin_key, &self.local_storage);
                        JsValue::Undefined
                    }
                    _ => JsValue::Undefined,
                };
                return Flow::Normal(res);
            }
            JsValue::Date => match method {
                "now" => {
                    let ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as f64)
                        .unwrap_or(0.0);
                    return Flow::Normal(JsValue::Number(ms));
                }
                "parse" => {
                    let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let ms = parse_iso_date(&s).map(|v| v as f64).unwrap_or(f64::NAN);
                    return Flow::Normal(JsValue::Number(ms));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::DateInstance(ms) => {
                let ms = *ms;
                let (year, month, day, dow, hour, min, sec, milli) = unix_ms_to_utc_parts(ms);
                let res = match method {
                    "getTime" | "valueOf" => JsValue::Number(ms as f64),
                    "getFullYear" | "getUTCFullYear" => JsValue::Number(year as f64),
                    "getMonth" | "getUTCMonth" => JsValue::Number((month - 1) as f64),
                    "getDate" | "getUTCDate" => JsValue::Number(day as f64),
                    "getDay" | "getUTCDay" => JsValue::Number(dow as f64),
                    "getHours" | "getUTCHours" => JsValue::Number(hour as f64),
                    "getMinutes" | "getUTCMinutes" => JsValue::Number(min as f64),
                    "getSeconds" | "getUTCSeconds" => JsValue::Number(sec as f64),
                    "getMilliseconds" | "getUTCMilliseconds" => JsValue::Number(milli as f64),
                    "toISOString" | "toString" | "toUTCString" => {
                        JsValue::String(format_iso_date(ms))
                    }
                    _ => JsValue::Undefined,
                };
                return Flow::Normal(res);
            }
            JsValue::NumberStatic => match method {
                "isNaN" => {
                    let b = matches!(args.first(), Some(JsValue::Number(n)) if n.is_nan());
                    return Flow::Normal(JsValue::Bool(b));
                }
                "isFinite" => {
                    let b = matches!(args.first(), Some(JsValue::Number(n)) if n.is_finite());
                    return Flow::Normal(JsValue::Bool(b));
                }
                "isInteger" => {
                    let b = matches!(args.first(), Some(JsValue::Number(n)) if n.is_finite() && n.fract() == 0.0);
                    return Flow::Normal(JsValue::Bool(b));
                }
                "isSafeInteger" => {
                    let b = matches!(args.first(), Some(JsValue::Number(n)) if n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0);
                    return Flow::Normal(JsValue::Bool(b));
                }
                "asUintN" => {
                    let bits = args.first().map(|a| a.to_number().clamp(0.0, 64.0) as u32).unwrap_or(64);
                    let v = args.get(1).map(|a| a.to_number() as u64).unwrap_or(0);
                    let masked = if bits >= 64 { v } else if bits == 0 { 0 } else { v & ((1u64 << bits) - 1) };
                    return Flow::Normal(JsValue::Number(masked as f64));
                }
                "asIntN" => {
                    let bits = args.first().map(|a| a.to_number().clamp(0.0, 64.0) as u32).unwrap_or(64);
                    let v = args.get(1).map(|a| a.to_number() as i64).unwrap_or(0);
                    let res = if bits == 0 {
                        0
                    } else if bits >= 64 {
                        v
                    } else {
                        let shift = 64 - bits;
                        (v << shift) >> shift
                    };
                    return Flow::Normal(JsValue::Number(res as f64));
                }
                "parseInt" => {
                    let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let radix = args.get(1).map(|a| a.to_number() as u32).unwrap_or(10).clamp(2, 36);
                    let n = i64::from_str_radix(s.trim(), radix)
                        .map(|v| v as f64)
                        .unwrap_or(f64::NAN);
                    return Flow::Normal(JsValue::Number(n));
                }
                "parseFloat" => {
                    let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    return Flow::Normal(JsValue::Number(s.trim().parse::<f64>().unwrap_or(f64::NAN)));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::StringStatic => match method {
                "fromCharCode" | "fromCodePoint" => {
                    let out: String = args
                        .iter()
                        .filter_map(|a| char::from_u32(a.to_number() as u32))
                        .collect();
                    return Flow::Normal(JsValue::String(out));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::Number(n) => {
                let n = *n;
                match method {
                    "toFixed" => {
                        let digits = args.first().map(|a| (a.to_number().max(0.0) as usize).min(20)).unwrap_or(0);
                        return Flow::Normal(JsValue::String(format!("{n:.digits$}")));
                    }
                    "toString" => {
                        let radix = args.first().map(|a| a.to_number() as u32).unwrap_or(10);
                        if radix == 16 {
                            return Flow::Normal(JsValue::String(format!("{:x}", n as i64)));
                        }
                        if radix == 2 {
                            return Flow::Normal(JsValue::String(format!("{:b}", n as i64)));
                        }
                        if radix == 8 {
                            return Flow::Normal(JsValue::String(format!("{:o}", n as i64)));
                        }
                        return Flow::Normal(JsValue::String(JsValue::Number(n).to_js_string()));
                    }
                    _ => return Flow::Normal(JsValue::Undefined),
                }
            }
            JsValue::Generator { values, index } => {
                if method == "next" {
                    let mut idx = index.borrow_mut();
                    let list = values.borrow();
                    let mut res = HashMap::new();
                    if *idx < list.len() {
                        res.insert("value".into(), list[*idx].clone());
                        res.insert("done".into(), JsValue::Bool(false));
                        *idx += 1;
                    } else {
                        res.insert("value".into(), JsValue::Undefined);
                        res.insert("done".into(), JsValue::Bool(true));
                    }
                    return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(res))));
                }
                return Flow::Normal(JsValue::Undefined);
            }
            JsValue::Json => match method {
                "stringify" => {
                    let out = args
                        .first()
                        .map(json_stringify)
                        .unwrap_or_else(|| "undefined".to_string());
                    return Flow::Normal(JsValue::String(out));
                }
                "parse" => {
                    let raw = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    return Flow::Normal(json_parse(&raw).unwrap_or(JsValue::Null));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::ObjectStatic => match method {
                "keys" => {
                    let keys = match args.first() {
                        Some(JsValue::Object(m)) => m
                            .borrow()
                            .keys()
                            .filter(|k| !k.starts_with("__"))
                            .map(|k| JsValue::String(k.clone()))
                            .collect(),
                        _ => Vec::new(),
                    };
                    return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(keys))));
                }
                "getOwnPropertyNames" => {
                    let keys = match args.first() {
                        Some(JsValue::Object(m)) => m
                            .borrow()
                            .keys()
                            .filter(|k| !k.starts_with("__"))
                            .map(|k| JsValue::String(k.clone()))
                            .collect(),
                        _ => Vec::new(),
                    };
                    return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(keys))));
                }
                "getOwnPropertyDescriptor" => {
                    if let (Some(JsValue::Object(m)), Some(k)) = (args.first(), args.get(1)) {
                        let key = k.to_js_string();
                        let b = m.borrow();
                        let get_fn = b.get(&format!("__get_{key}")).cloned();
                        let set_fn = b.get(&format!("__set_{key}")).cloned();
                        if get_fn.is_some() || set_fn.is_some() {
                            let mut d = HashMap::new();
                            d.insert("get".into(), get_fn.unwrap_or(JsValue::Undefined));
                            d.insert("set".into(), set_fn.unwrap_or(JsValue::Undefined));
                            d.insert("enumerable".into(), JsValue::Bool(true));
                            d.insert("configurable".into(), JsValue::Bool(true));
                            return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(d))));
                        }
                        if let Some(v) = b.get(&key).cloned() {
                            let mut d = HashMap::new();
                            d.insert("value".into(), v);
                            d.insert("writable".into(), JsValue::Bool(true));
                            d.insert("enumerable".into(), JsValue::Bool(true));
                            d.insert("configurable".into(), JsValue::Bool(true));
                            return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(d))));
                        }
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                "values" => {
                    let vals = match args.first() {
                        Some(JsValue::Object(m)) => m
                            .borrow()
                            .iter()
                            .filter(|(k, _)| !k.starts_with("__"))
                            .map(|(_, v)| v.clone())
                            .collect(),
                        _ => Vec::new(),
                    };
                    return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(vals))));
                }
                "entries" => {
                    let ents = match args.first() {
                        Some(JsValue::Object(m)) => m
                            .borrow()
                            .iter()
                            .filter(|(k, _)| !k.starts_with("__"))
                            .map(|(k, v)| {
                                JsValue::Array(Rc::new(RefCell::new(vec![
                                    JsValue::String(k.clone()),
                                    v.clone(),
                                ])))
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(ents))));
                }
                "assign" => {
                    if let Some(JsValue::Object(target)) = args.first() {
                        for src in args.iter().skip(1) {
                            if let JsValue::Object(sm) = src {
                                for (k, v) in sm.borrow().iter() {
                                    if !k.starts_with("__") {
                                        target.borrow_mut().insert(k.clone(), v.clone());
                                    }
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Object(target.clone()));
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                "defineProperty" => {
                    if let (Some(target), Some(key_val), Some(JsValue::Object(desc))) =
                        (args.first(), args.get(1), args.get(2))
                    {
                        let key = key_val.to_js_string();
                        let d = desc.borrow();
                        let getter = d.get("get").cloned();
                        let setter = d.get("set").cloned();
                        let value = d.get("value").cloned();
                        drop(d);
                        match target {
                            JsValue::Object(map) | JsValue::Function { props: map, .. } => {
                                if let Some(g) = getter {
                                    map.borrow_mut().insert(format!("__get_{key}"), g);
                                }
                                if let Some(s) = setter {
                                    map.borrow_mut().insert(format!("__set_{key}"), s);
                                }
                                if let Some(v) = value {
                                    map.borrow_mut().insert(key, v);
                                }
                                return Flow::Normal(target.clone());
                            }
                            JsValue::Window => {
                                if let Some(v) = value {
                                    self.global.borrow_mut().vars.insert(key, v);
                                } else if let Some(g) = getter {
                                    if let Flow::Normal(v) =
                                        self.call_value(g, JsValue::Window, Vec::new(), dom)
                                    {
                                        self.global.borrow_mut().vars.insert(key, v);
                                    }
                                }
                                return Flow::Normal(JsValue::Window);
                            }
                            _ => return Flow::Normal(target.clone()),
                        }
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                "create" => {
                    let mut map = HashMap::new();
                    if let Some(proto @ JsValue::Object(_)) = args.first().cloned() {
                        map.insert("__proto__".to_string(), proto);
                    }
                    return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(map))));
                }
                "getPrototypeOf" => {
                    let proto = match args.first() {
                        Some(JsValue::Object(m)) => m
                            .borrow()
                            .get("__proto__")
                            .cloned()
                            .unwrap_or_else(|| self.object_proto.clone()),
                        Some(JsValue::Function { props, .. }) => props
                            .borrow()
                            .get("__proto__")
                            .cloned()
                            .unwrap_or_else(|| self.function_proto.clone()),
                        Some(JsValue::Array(_)) => self.array_proto.clone(),
                        Some(JsValue::String(_)) => self.string_proto.clone(),
                        _ => JsValue::Null,
                    };
                    return Flow::Normal(proto);
                }
                "setPrototypeOf" => {
                    if let (Some(target), Some(proto)) = (args.first(), args.get(1).cloned()) {
                        match target {
                            JsValue::Object(m) | JsValue::Function { props: m, .. } => {
                                m.borrow_mut().insert("__proto__".to_string(), proto);
                                return Flow::Normal(target.clone());
                            }
                            _ => {}
                        }
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                "hasOwn" => {
                    let k = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                    let has = match args.first() {
                        Some(JsValue::Object(m)) | Some(JsValue::Function { props: m, .. }) => {
                            let b = m.borrow();
                            b.contains_key(&k)
                                || b.contains_key(&format!("__get_{k}"))
                                || b.contains_key(&format!("__set_{k}"))
                        }
                        Some(JsValue::Array(a)) => {
                            k == "length" || k.parse::<usize>().is_ok_and(|i| i < a.borrow().len())
                        }
                        Some(JsValue::Window) => self.global.borrow().vars.contains_key(&k),
                        _ => false,
                    };
                    return Flow::Normal(JsValue::Bool(has));
                }
                "freeze" => {
                    return Flow::Normal(args.into_iter().next().unwrap_or(JsValue::Undefined));
                }
                "fromEntries" => {
                    let mut map = HashMap::new();
                    if let Some(JsValue::Array(arr)) = args.first() {
                        for entry in arr.borrow().iter() {
                            if let JsValue::Array(pair) = entry {
                                let pb = pair.borrow();
                                if let Some(k) = pb.first() {
                                    let v = pb.get(1).cloned().unwrap_or(JsValue::Undefined);
                                    map.insert(k.to_js_string(), v);
                                }
                            }
                        }
                    }
                    return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(map))));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::ArrayStatic => match method {
                "isArray" => {
                    return Flow::Normal(JsValue::Bool(matches!(
                        args.first(),
                        Some(JsValue::Array(_))
                    )));
                }
                "from" => {
                    let items: Vec<JsValue> = match args.first() {
                        Some(JsValue::Array(a)) => a.borrow().clone(),
                        Some(JsValue::Set(s)) => s.borrow().clone(),
                        Some(JsValue::String(s)) => {
                            s.chars().map(|c| JsValue::String(c.to_string())).collect()
                        }
                        _ => Vec::new(),
                    };
                    return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(items))));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::Performance => {
                if method == "now" {
                    let ms = self.started_at.elapsed().as_secs_f64() * 1000.0;
                    return Flow::Normal(JsValue::Number(ms));
                }
                return Flow::Normal(JsValue::Undefined);
            }
            JsValue::HistoryObj => {
                if method == "pushState" || method == "replaceState" {
                    if let Some(u) = args.get(2) {
                        let s = u.to_js_string();
                        if method == "pushState" {
                            self.history_entries.push(s);
                        } else if let Some(last) = self.history_entries.last_mut() {
                            *last = s;
                        }
                    }
                }
                return Flow::Normal(JsValue::Undefined);
            }
            JsValue::UrlSearchParams(pairs) => {
                let rc = pairs.clone();
                match method {
                    "get" => {
                        let k = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let v = rc
                            .borrow()
                            .iter()
                            .find(|(pk, _)| *pk == k)
                            .map(|(_, pv)| JsValue::String(pv.clone()))
                            .unwrap_or(JsValue::Null);
                        return Flow::Normal(v);
                    }
                    "has" => {
                        let k = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let h = rc.borrow().iter().any(|(pk, _)| *pk == k);
                        return Flow::Normal(JsValue::Bool(h));
                    }
                    "set" => {
                        let k = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let v = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                        let mut list = rc.borrow_mut();
                        if let Some(pair) = list.iter_mut().find(|(pk, _)| *pk == k) {
                            pair.1 = v;
                        } else {
                            list.push((k, v));
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "delete" => {
                        let k = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        rc.borrow_mut().retain(|(pk, _)| *pk != k);
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "toString" => {
                        return Flow::Normal(JsValue::String(JsValue::UrlSearchParams(rc).to_js_string()));
                    }
                    _ => return Flow::Normal(JsValue::Undefined),
                }
            }
            JsValue::PromiseStatic => match method {
                "resolve" => {
                    let v = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    if matches!(v, JsValue::Promise(_)) {
                        return Flow::Normal(v);
                    }
                    return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                        PromiseState::Fulfilled(Box::new(v)),
                    ))));
                }
                "reject" => {
                    let e = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                        PromiseState::Rejected(Box::new(e)),
                    ))));
                }
                "all" => {
                    let items = match args.first() {
                        Some(JsValue::Array(a)) => a.borrow().clone(),
                        _ => Vec::new(),
                    };
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            JsValue::Promise(st) => match st.borrow().clone() {
                                PromiseState::Fulfilled(v) => out.push(*v),
                                PromiseState::Rejected(e) => {
                                    return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                                        PromiseState::Rejected(e),
                                    ))));
                                }
                                PromiseState::Pending => out.push(JsValue::Undefined),
                            },
                            v => out.push(v),
                        }
                    }
                    return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                        PromiseState::Fulfilled(Box::new(JsValue::Array(Rc::new(RefCell::new(
                            out,
                        ))))),
                    ))));
                }
                "race" => {
                    let items = match args.first() {
                        Some(JsValue::Array(a)) => a.borrow().clone(),
                        _ => Vec::new(),
                    };
                    if let Some(first) = items.into_iter().next() {
                        if let JsValue::Promise(st) = first {
                            return Flow::Normal(JsValue::Promise(st));
                        }
                        return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                            PromiseState::Fulfilled(Box::new(first)),
                        ))));
                    }
                    return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                        PromiseState::Pending,
                    ))));
                }
                "allSettled" => {
                    let items = match args.first() {
                        Some(JsValue::Array(a)) => a.borrow().clone(),
                        _ => Vec::new(),
                    };
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        let mut m = HashMap::new();
                        match item {
                            JsValue::Promise(st) => match st.borrow().clone() {
                                PromiseState::Fulfilled(v) => {
                                    m.insert("status".into(), JsValue::String("fulfilled".into()));
                                    m.insert("value".into(), *v);
                                }
                                PromiseState::Rejected(e) => {
                                    m.insert("status".into(), JsValue::String("rejected".into()));
                                    m.insert("reason".into(), *e);
                                }
                                PromiseState::Pending => {
                                    m.insert("status".into(), JsValue::String("pending".into()));
                                }
                            },
                            v => {
                                m.insert("status".into(), JsValue::String("fulfilled".into()));
                                m.insert("value".into(), v);
                            }
                        }
                        out.push(JsValue::Object(Rc::new(RefCell::new(m))));
                    }
                    return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                        PromiseState::Fulfilled(Box::new(JsValue::Array(Rc::new(RefCell::new(
                            out,
                        ))))),
                    ))));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::Promise(state_rc) => {
                let st = state_rc.borrow().clone();
                match method {
                    "then" => {
                        if let PromiseState::Fulfilled(val) = st {
                            if let Some(cb) = args.into_iter().next() {
                                return match self.call_value(cb, JsValue::Undefined, vec![*val], dom)
                                {
                                    Flow::Normal(JsValue::Promise(p)) => {
                                        Flow::Normal(JsValue::Promise(p))
                                    }
                                    Flow::Normal(v) => Flow::Normal(JsValue::Promise(Rc::new(
                                        RefCell::new(PromiseState::Fulfilled(Box::new(v))),
                                    ))),
                                    Flow::Throw(e) => Flow::Normal(JsValue::Promise(Rc::new(
                                        RefCell::new(PromiseState::Rejected(Box::new(e))),
                                    ))),
                                    other => other,
                                };
                            }
                        } else if let PromiseState::Rejected(err) = st {
                            if let Some(on_rej) = args.get(1).cloned() {
                                return match self.call_value(
                                    on_rej,
                                    JsValue::Undefined,
                                    vec![*err],
                                    dom,
                                ) {
                                    Flow::Normal(v) => Flow::Normal(JsValue::Promise(Rc::new(
                                        RefCell::new(PromiseState::Fulfilled(Box::new(v))),
                                    ))),
                                    other => other,
                                };
                            }
                        }
                        return Flow::Normal(obj);
                    }
                    "catch" => {
                        if let PromiseState::Rejected(err) = st {
                            if let Some(cb) = args.into_iter().next() {
                                return match self.call_value(cb, JsValue::Undefined, vec![*err], dom)
                                {
                                    Flow::Normal(v) => Flow::Normal(JsValue::Promise(Rc::new(
                                        RefCell::new(PromiseState::Fulfilled(Box::new(v))),
                                    ))),
                                    other => other,
                                };
                            }
                        }
                        return Flow::Normal(obj);
                    }
                    "finally" => {
                        if let Some(cb) = args.into_iter().next() {
                            let _ = self.call_value(cb, JsValue::Undefined, Vec::new(), dom);
                        }
                        return Flow::Normal(obj);
                    }
                    _ => return Flow::Normal(JsValue::Undefined),
                }
            }
            JsValue::Math => {
                if method == "random" {
                    // xorshift64* pure-Rust PRNG
                    let mut x = self.rng_state;
                    x ^= x >> 12;
                    x ^= x << 25;
                    x ^= x >> 27;
                    self.rng_state = x;
                    let r = (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64
                        / ((1u64 << 53) as f64);
                    return Flow::Normal(JsValue::Number(r));
                }
                let n = args.first().map(|a| a.to_number()).unwrap_or(f64::NAN);
                let out = match method {
                    "floor" => n.floor(),
                    "ceil" => n.ceil(),
                    "round" => n.round(),
                    "trunc" => n.trunc(),
                    "abs" => n.abs(),
                    "sign" => {
                        if n.is_nan() || n == 0.0 {
                            n
                        } else if n > 0.0 {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                    "sqrt" => n.sqrt(),
                    "cbrt" => n.cbrt(),
                    "sin" => n.sin(),
                    "cos" => n.cos(),
                    "tan" => n.tan(),
                    "asin" => n.asin(),
                    "acos" => n.acos(),
                    "atan" => n.atan(),
                    "atan2" => n.atan2(args.get(1).map(|a| a.to_number()).unwrap_or(0.0)),
                    "log" => n.ln(),
                    "log2" => n.log2(),
                    "log10" => n.log10(),
                    "exp" => n.exp(),
                    "pow" => n.powf(args.get(1).map(|a| a.to_number()).unwrap_or(1.0)),
                    "hypot" => args
                        .iter()
                        .map(|a| {
                            let x = a.to_number();
                            x * x
                        })
                        .sum::<f64>()
                        .sqrt(),
                    "imul" => {
                        let a = n as i32;
                        let b = args.get(1).map(|x| x.to_number() as i32).unwrap_or(0);
                        a.wrapping_mul(b) as f64
                    }
                    "clz32" => (n as u32).leading_zeros() as f64,
                    "max" => args
                        .iter()
                        .map(|a| a.to_number())
                        .fold(f64::NEG_INFINITY, f64::max),
                    "min" => args
                        .iter()
                        .map(|a| a.to_number())
                        .fold(f64::INFINITY, f64::min),
                    _ => f64::NAN,
                };
                return Flow::Normal(JsValue::Number(out));
            }
            JsValue::Array(arr) => {
                let arr_rc = arr.clone();
                match method {
                    "push" => {
                        let mut v = arr_rc.borrow_mut();
                        for a in args {
                            v.push(a);
                        }
                        return Flow::Normal(JsValue::Number(v.len() as f64));
                    }
                    "pop" => return Flow::Normal(arr_rc.borrow_mut().pop().unwrap_or(JsValue::Undefined)),
                    "shift" => {
                        let mut v = arr_rc.borrow_mut();
                        return Flow::Normal(if v.is_empty() { JsValue::Undefined } else { v.remove(0) });
                    }
                    "unshift" => {
                        let mut v = arr_rc.borrow_mut();
                        for (i, a) in args.into_iter().enumerate() {
                            v.insert(i, a);
                        }
                        return Flow::Normal(JsValue::Number(v.len() as f64));
                    }
                    "reverse" => {
                        arr_rc.borrow_mut().reverse();
                        return Flow::Normal(JsValue::Array(arr_rc));
                    }
                    "join" => {
                        let sep = args
                            .first()
                            .map(|a| a.to_js_string())
                            .unwrap_or_else(|| ",".to_string());
                        let joined = arr_rc
                            .borrow()
                            .iter()
                            .map(|v| v.to_js_string())
                            .collect::<Vec<_>>()
                            .join(&sep);
                        return Flow::Normal(JsValue::String(joined));
                    }
                    "includes" => {
                        let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let found = arr_rc.borrow().iter().any(|x| js_eq(x, &target));
                        return Flow::Normal(JsValue::Bool(found));
                    }
                    "indexOf" => {
                        let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let idx = arr_rc
                            .borrow()
                            .iter()
                            .position(|x| js_eq(x, &target))
                            .map(|i| i as f64)
                            .unwrap_or(-1.0);
                        return Flow::Normal(JsValue::Number(idx));
                    }
                    "slice" => {
                        let v = arr_rc.borrow();
                        let len = v.len() as i64;
                        let start = args.first().map(|a| a.to_number() as i64).unwrap_or(0);
                        let end = args.get(1).map(|a| a.to_number() as i64).unwrap_or(len);
                        let s = if start < 0 { (len + start).max(0) } else { start.min(len) } as usize;
                        let e = if end < 0 { (len + end).max(0) } else { end.min(len) } as usize;
                        let sliced = if s < e { v[s..e].to_vec() } else { Vec::new() };
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(sliced))));
                    }
                    "forEach" => {
                        let items = arr_rc.borrow().clone();
                        if let Some(cb) = args.into_iter().next() {
                            for (i, item) in items.into_iter().enumerate() {
                                let _ = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![item, JsValue::Number(i as f64)],
                                    dom,
                                );
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "map" => {
                        let items = arr_rc.borrow().clone();
                        let mut out = Vec::with_capacity(items.len());
                        if let Some(cb) = args.into_iter().next() {
                            for (i, item) in items.into_iter().enumerate() {
                                if let Flow::Normal(v) = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![item, JsValue::Number(i as f64)],
                                    dom,
                                ) {
                                    out.push(v);
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(out))));
                    }
                    "filter" => {
                        let items = arr_rc.borrow().clone();
                        let mut out = Vec::new();
                        if let Some(cb) = args.into_iter().next() {
                            for (i, item) in items.into_iter().enumerate() {
                                if let Flow::Normal(v) = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![item.clone(), JsValue::Number(i as f64)],
                                    dom,
                                ) {
                                    if v.is_truthy() {
                                        out.push(item);
                                    }
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(out))));
                    }
                    "find" => {
                        let items = arr_rc.borrow().clone();
                        if let Some(cb) = args.into_iter().next() {
                            for (i, item) in items.into_iter().enumerate() {
                                if let Flow::Normal(v) = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![item.clone(), JsValue::Number(i as f64)],
                                    dom,
                                ) {
                                    if v.is_truthy() {
                                        return Flow::Normal(item);
                                    }
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "reduce" => {
                        let items = arr_rc.borrow().clone();
                        let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let mut acc = args.get(1).cloned();
                        for (i, item) in items.into_iter().enumerate() {
                            match acc.take() {
                                None => acc = Some(item),
                                Some(cur) => {
                                    if let Flow::Normal(v) = self.call_value(
                                        cb.clone(),
                                        JsValue::Undefined,
                                        vec![cur, item, JsValue::Number(i as f64)],
                                        dom,
                                    ) {
                                        acc = Some(v);
                                    }
                                }
                            }
                        }
                        return Flow::Normal(acc.unwrap_or(JsValue::Undefined));
                    }
                    "some" => {
                        let items = arr_rc.borrow().clone();
                        if let Some(cb) = args.into_iter().next() {
                            for (i, item) in items.into_iter().enumerate() {
                                if let Flow::Normal(v) = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![item, JsValue::Number(i as f64)],
                                    dom,
                                ) {
                                    if v.is_truthy() {
                                        return Flow::Normal(JsValue::Bool(true));
                                    }
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Bool(false));
                    }
                    "every" => {
                        let items = arr_rc.borrow().clone();
                        if let Some(cb) = args.into_iter().next() {
                            for (i, item) in items.into_iter().enumerate() {
                                if let Flow::Normal(v) = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![item, JsValue::Number(i as f64)],
                                    dom,
                                ) {
                                    if !v.is_truthy() {
                                        return Flow::Normal(JsValue::Bool(false));
                                    }
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Bool(true));
                    }
                    "findIndex" => {
                        let items = arr_rc.borrow().clone();
                        if let Some(cb) = args.into_iter().next() {
                            for (i, item) in items.into_iter().enumerate() {
                                if let Flow::Normal(v) = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![item, JsValue::Number(i as f64)],
                                    dom,
                                ) {
                                    if v.is_truthy() {
                                        return Flow::Normal(JsValue::Number(i as f64));
                                    }
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Number(-1.0));
                    }
                    "flat" => {
                        let depth = args.first().map(|a| a.to_number().max(0.0) as usize).unwrap_or(1);
                        let mut out = Vec::new();
                        flatten_js_array(&arr_rc.borrow(), depth, &mut out);
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(out))));
                    }
                    "flatMap" => {
                        let items = arr_rc.borrow().clone();
                        let mut out = Vec::new();
                        if let Some(cb) = args.into_iter().next() {
                            for (i, item) in items.into_iter().enumerate() {
                                if let Flow::Normal(v) = self.call_value(
                                    cb.clone(),
                                    JsValue::Undefined,
                                    vec![item, JsValue::Number(i as f64)],
                                    dom,
                                ) {
                                    if let JsValue::Array(sub) = v {
                                        out.extend(sub.borrow().clone());
                                    } else {
                                        out.push(v);
                                    }
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(out))));
                    }
                    "concat" => {
                        let mut out = arr_rc.borrow().clone();
                        for a in args {
                            if let JsValue::Array(other) = a {
                                out.extend(other.borrow().clone());
                            } else {
                                out.push(a);
                            }
                        }
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(out))));
                    }
                    "splice" => {
                        let mut v = arr_rc.borrow_mut();
                        let len = v.len() as i64;
                        let start = args.first().map(|a| a.to_number() as i64).unwrap_or(0);
                        let s = if start < 0 { (len + start).max(0) } else { start.min(len) } as usize;
                        let del = args
                            .get(1)
                            .map(|a| a.to_number().max(0.0) as usize)
                            .unwrap_or(v.len().saturating_sub(s))
                            .min(v.len().saturating_sub(s));
                        let inserts: Vec<JsValue> = if args.len() > 2 { args[2..].to_vec() } else { Vec::new() };
                        let removed: Vec<JsValue> = v.splice(s..s + del, inserts).collect();
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(removed))));
                    }
                    "fill" => {
                        let fill_val = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let mut v = arr_rc.borrow_mut();
                        let len = v.len() as i64;
                        let s = args.get(1).map(|a| a.to_number() as i64).unwrap_or(0).clamp(0, len) as usize;
                        let e = args.get(2).map(|a| a.to_number() as i64).unwrap_or(len).clamp(0, len) as usize;
                        for item in v.iter_mut().take(e).skip(s) {
                            *item = fill_val.clone();
                        }
                        drop(v);
                        return Flow::Normal(JsValue::Array(arr_rc));
                    }
                    "at" => {
                        let v = arr_rc.borrow();
                        let len = v.len() as i64;
                        let idx = args.first().map(|a| a.to_number() as i64).unwrap_or(0);
                        let pos = if idx < 0 { len + idx } else { idx };
                        let val = if pos >= 0 && (pos as usize) < v.len() {
                            v[pos as usize].clone()
                        } else {
                            JsValue::Undefined
                        };
                        return Flow::Normal(val);
                    }
                    "lastIndexOf" => {
                        let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let idx = arr_rc
                            .borrow()
                            .iter()
                            .rposition(|x| js_eq(x, &target))
                            .map(|i| i as f64)
                            .unwrap_or(-1.0);
                        return Flow::Normal(JsValue::Number(idx));
                    }
                    "sort" => {
                        let mut items = arr_rc.borrow().clone();
                        if let Some(cmp_fn) = args.into_iter().next() {
                            // Simple insertion sort so we can call JS comparator safely
                            for i in 1..items.len() {
                                let mut j = i;
                                while j > 0 {
                                    let ord = match self.call_value(
                                        cmp_fn.clone(),
                                        JsValue::Undefined,
                                        vec![items[j - 1].clone(), items[j].clone()],
                                        dom,
                                    ) {
                                        Flow::Normal(v) => v.to_number(),
                                        _ => 0.0,
                                    };
                                    if ord > 0.0 {
                                        items.swap(j - 1, j);
                                        j -= 1;
                                    } else {
                                        break;
                                    }
                                }
                            }
                        } else {
                            items.sort_by_key(|v| v.to_js_string());
                        }
                        *arr_rc.borrow_mut() = items;
                        return Flow::Normal(JsValue::Array(arr_rc));
                    }
                    _ => {
                        if let JsValue::Object(ref proto) = self.array_proto {
                            let f = lookup_object_prop(proto, method, 0);
                            if !matches!(f, JsValue::Undefined) {
                                return self.call_value(f, JsValue::Array(arr_rc), args, dom);
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                }
            }
            JsValue::RegExp(re) => match method {
                "test" => {
                    let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    return Flow::Normal(JsValue::Bool(re.borrow_mut().exec_sticky_global(&s).is_some()));
                }
                "exec" => {
                    let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    if let Some(m) = re.borrow_mut().exec_sticky_global(&s) {
                        let mut out = vec![JsValue::String(m.full)];
                        for cap in m.captures {
                            out.push(cap.map(JsValue::String).unwrap_or(JsValue::Undefined));
                        }
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(out))));
                    }
                    return Flow::Normal(JsValue::Null);
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::MutationObserver(obs_id) => {
                let obs_id = *obs_id;
                match method {
                    "observe" => {
                        if let Some(JsValue::DomNode(target_uid)) = args.first() {
                            if let Some(obs) = self.observers.iter_mut().find(|o| o.id == obs_id) {
                                if !obs.targets.contains(target_uid) {
                                    obs.targets.push(*target_uid);
                                }
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    "disconnect" => {
                        if let Some(obs) = self.observers.iter_mut().find(|o| o.id == obs_id) {
                            obs.targets.clear();
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    _ => return Flow::Normal(JsValue::Undefined),
                }
            }
            JsValue::String(s) => {
                let s = s.clone();
                match method {
                    "match" => {
                        if let Some(JsValue::RegExp(re_rc)) = args.first() {
                            let re = re_rc.borrow();
                            if re.global {
                                let found: Vec<JsValue> = re
                                    .find_all(&s)
                                    .into_iter()
                                    .map(JsValue::String)
                                    .collect();
                                return Flow::Normal(if found.is_empty() {
                                    JsValue::Null
                                } else {
                                    JsValue::Array(Rc::new(RefCell::new(found)))
                                });
                            }
                            if let Some(m) = re.exec(&s) {
                                let mut out = vec![JsValue::String(m.full)];
                                for cap in m.captures {
                                    out.push(cap.map(JsValue::String).unwrap_or(JsValue::Undefined));
                                }
                                return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(out))));
                            }
                        }
                        return Flow::Normal(JsValue::Null);
                    }
                    "matchAll" => {
                        if let Some(JsValue::RegExp(re_rc)) = args.first() {
                            let re = re_rc.borrow();
                            let all: Vec<JsValue> = re
                                .exec_all(&s)
                                .into_iter()
                                .map(|m| {
                                    let mut arr = vec![JsValue::String(m.full)];
                                    for cap in m.captures {
                                        arr.push(cap.map(JsValue::String).unwrap_or(JsValue::Undefined));
                                    }
                                    JsValue::Array(Rc::new(RefCell::new(arr)))
                                })
                                .collect();
                            return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(all))));
                        }
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(Vec::new()))));
                    }
                    "search" => {
                        let idx = match args.first() {
                            Some(JsValue::RegExp(re_rc)) => {
                                re_rc.borrow().exec(&s).map(|m| m.start as f64).unwrap_or(-1.0)
                            }
                            Some(other) => {
                                s.find(&other.to_js_string()).map(|i| i as f64).unwrap_or(-1.0)
                            }
                            None => 0.0,
                        };
                        return Flow::Normal(JsValue::Number(idx));
                    }
                    "toLowerCase" => return Flow::Normal(JsValue::String(s.to_lowercase())),
                    "toUpperCase" => return Flow::Normal(JsValue::String(s.to_uppercase())),
                    "trim" => return Flow::Normal(JsValue::String(s.trim().to_string())),
                    "trimStart" | "trimLeft" => {
                        return Flow::Normal(JsValue::String(s.trim_start().to_string()));
                    }
                    "trimEnd" | "trimRight" => {
                        return Flow::Normal(JsValue::String(s.trim_end().to_string()));
                    }
                    "repeat" => {
                        let n = args.first().map(|a| a.to_number().max(0.0) as usize).unwrap_or(0).min(10_000);
                        return Flow::Normal(JsValue::String(s.repeat(n)));
                    }
                    "padStart" => {
                        let target_len = args.first().map(|a| a.to_number().max(0.0) as usize).unwrap_or(0);
                        let pad = args.get(1).map(|a| a.to_js_string()).unwrap_or_else(|| " ".into());
                        let cur_len = s.chars().count();
                        if cur_len >= target_len || pad.is_empty() {
                            return Flow::Normal(JsValue::String(s));
                        }
                        let need = target_len - cur_len;
                        let prefix: String = pad.chars().cycle().take(need).collect();
                        return Flow::Normal(JsValue::String(format!("{prefix}{s}")));
                    }
                    "padEnd" => {
                        let target_len = args.first().map(|a| a.to_number().max(0.0) as usize).unwrap_or(0);
                        let pad = args.get(1).map(|a| a.to_js_string()).unwrap_or_else(|| " ".into());
                        let cur_len = s.chars().count();
                        if cur_len >= target_len || pad.is_empty() {
                            return Flow::Normal(JsValue::String(s));
                        }
                        let need = target_len - cur_len;
                        let suffix: String = pad.chars().cycle().take(need).collect();
                        return Flow::Normal(JsValue::String(format!("{s}{suffix}")));
                    }
                    "charAt" => {
                        let i = args.first().map(|a| a.to_number().max(0.0) as usize).unwrap_or(0);
                        let out = s.chars().nth(i).map(|c| c.to_string()).unwrap_or_default();
                        return Flow::Normal(JsValue::String(out));
                    }
                    "charCodeAt" | "codePointAt" => {
                        let i = args.first().map(|a| a.to_number().max(0.0) as usize).unwrap_or(0);
                        let out = s.chars().nth(i).map(|c| c as u32 as f64).unwrap_or(f64::NAN);
                        return Flow::Normal(JsValue::Number(out));
                    }
                    "at" => {
                        let chars: Vec<char> = s.chars().collect();
                        let len = chars.len() as i64;
                        let idx = args.first().map(|a| a.to_number() as i64).unwrap_or(0);
                        let pos = if idx < 0 { len + idx } else { idx };
                        let out = if pos >= 0 && (pos as usize) < chars.len() {
                            JsValue::String(chars[pos as usize].to_string())
                        } else {
                            JsValue::Undefined
                        };
                        return Flow::Normal(out);
                    }
                    "concat" => {
                        let mut out = s;
                        for a in args {
                            out.push_str(&a.to_js_string());
                        }
                        return Flow::Normal(JsValue::String(out));
                    }
                    "includes" => {
                        let sub = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        return Flow::Normal(JsValue::Bool(s.contains(&sub)));
                    }
                    "startsWith" => {
                        let sub = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        return Flow::Normal(JsValue::Bool(s.starts_with(&sub)));
                    }
                    "endsWith" => {
                        let sub = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        return Flow::Normal(JsValue::Bool(s.ends_with(&sub)));
                    }
                    "indexOf" => {
                        let sub = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let idx = s.find(&sub).map(|i| i as f64).unwrap_or(-1.0);
                        return Flow::Normal(JsValue::Number(idx));
                    }
                    "lastIndexOf" => {
                        let sub = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let idx = s.rfind(&sub).map(|i| i as f64).unwrap_or(-1.0);
                        return Flow::Normal(JsValue::Number(idx));
                    }
                    "slice" | "substring" => {
                        let chars: Vec<char> = s.chars().collect();
                        let len = chars.len() as i64;
                        let start = args.first().map(|a| a.to_number() as i64).unwrap_or(0);
                        let end = args.get(1).map(|a| a.to_number() as i64).unwrap_or(len);
                        let a = if start < 0 { (len + start).max(0) } else { start.min(len) } as usize;
                        let b = if end < 0 { (len + end).max(0) } else { end.min(len) } as usize;
                        let out: String = if a < b { chars[a..b].iter().collect() } else { String::new() };
                        return Flow::Normal(JsValue::String(out));
                    }
                    "split" => {
                        let sep = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let parts: Vec<JsValue> = if sep.is_empty() {
                            s.chars().map(|c| JsValue::String(c.to_string())).collect()
                        } else {
                            s.split(&sep).map(|p| JsValue::String(p.to_string())).collect()
                        };
                        return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(parts))));
                    }
                    "replace" => {
                        if let Some(JsValue::RegExp(re_rc)) = args.first().cloned() {
                            let re = re_rc.borrow().clone();
                            if let Some(cb @ (JsValue::Function { .. } | JsValue::BoundFunction { .. } | JsValue::NativeFn(_))) = args.get(1).cloned() {
                                let chars: Vec<char> = s.chars().collect();
                                let matches = re.exec_all(&s);
                                let mut out = String::new();
                                let mut last = 0;
                                for m in matches {
                                    out.extend(&chars[last..m.start]);
                                    let mut cb_args = vec![JsValue::String(m.full)];
                                    for c in m.captures {
                                        cb_args.push(c.map(JsValue::String).unwrap_or(JsValue::Undefined));
                                    }
                                    if let Flow::Normal(rep) = self.call_value(cb.clone(), JsValue::Undefined, cb_args, dom) {
                                        out.push_str(&rep.to_js_string());
                                    }
                                    last = m.end;
                                }
                                out.extend(&chars[last..]);
                                return Flow::Normal(JsValue::String(out));
                            }
                            let to = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                            return Flow::Normal(JsValue::String(re.replace(&s, &to)));
                        }
                        let from = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let to = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                        return Flow::Normal(JsValue::String(s.replacen(&from, &to, 1)));
                    }
                    "replaceAll" => {
                        if let Some(JsValue::RegExp(re_rc)) = args.first().cloned() {
                            let mut re = re_rc.borrow().clone();
                            re.global = true;
                            let to = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                            return Flow::Normal(JsValue::String(re.replace(&s, &to)));
                        }
                        let from = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let to = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                        return Flow::Normal(JsValue::String(s.replace(&from, &to)));
                    }
                    _ => {
                        if let JsValue::Object(ref proto) = self.string_proto {
                            let f = lookup_object_prop(proto, method, 0);
                            if !matches!(f, JsValue::Undefined) {
                                return self.call_value(f, JsValue::String(s), args, dom);
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                }
            }
            JsValue::Uint8Array(buf) => {
                let rc = buf.clone();
                match method {
                    "slice" | "subarray" => {
                        let v = rc.borrow();
                        let len = v.len();
                        let s = args.first().map(|a| (a.to_number().max(0.0) as usize).min(len)).unwrap_or(0);
                        let e = args.get(1).map(|a| (a.to_number().max(0.0) as usize).min(len)).unwrap_or(len);
                        let sliced = if s < e { v[s..e].to_vec() } else { Vec::new() };
                        return Flow::Normal(JsValue::Uint8Array(Rc::new(RefCell::new(sliced))));
                    }
                    "set" => {
                        let offset = args.get(1).map(|a| a.to_number().max(0.0) as usize).unwrap_or(0);
                        let src_bytes: Vec<u8> = match args.first() {
                            Some(JsValue::Uint8Array(sb)) => sb.borrow().clone(),
                            Some(JsValue::Array(arr)) => arr
                                .borrow()
                                .iter()
                                .map(|v| (v.to_number() as i64 & 0xFF) as u8)
                                .collect(),
                            _ => Vec::new(),
                        };
                        let mut dst = rc.borrow_mut();
                        for (i, b) in src_bytes.into_iter().enumerate() {
                            if offset + i < dst.len() {
                                dst[offset + i] = b;
                            }
                        }
                        return Flow::Normal(JsValue::Undefined);
                    }
                    _ => return Flow::Normal(JsValue::Undefined),
                }
            }
            JsValue::CryptoObj => match method {
                "getRandomValues" => {
                    if let Some(JsValue::Uint8Array(buf)) = args.first().cloned() {
                        let mut v = buf.borrow_mut();
                        for byte in v.iter_mut() {
                            self.rng_state ^= self.rng_state >> 12;
                            self.rng_state ^= self.rng_state << 25;
                            self.rng_state ^= self.rng_state >> 27;
                            *byte = (self.rng_state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8;
                        }
                        drop(v);
                        return Flow::Normal(JsValue::Uint8Array(buf));
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                "randomUUID" => {
                    let mut b = [0u8; 16];
                    for slot in &mut b {
                        self.rng_state ^= self.rng_state >> 12;
                        self.rng_state ^= self.rng_state << 25;
                        self.rng_state ^= self.rng_state >> 27;
                        *slot = (self.rng_state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8;
                    }
                    b[6] = (b[6] & 0x0f) | 0x40;
                    b[8] = (b[8] & 0x3f) | 0x80;
                    let uuid = format!(
                        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
                    );
                    return Flow::Normal(JsValue::String(uuid));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::Class { statics, .. } => {
                let func = statics.borrow().get(method).cloned();
                if let Some(f) = func {
                    return self.call_value(f, obj.clone(), args, dom);
                }
                return Flow::Normal(JsValue::Undefined);
            }
            JsValue::TrustedTypesObj => match method {
                "createPolicy" => {
                    let name = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let rules = args.get(1).cloned();
                    let mut policy = HashMap::new();
                    policy.insert("__trusted_policy".into(), JsValue::Bool(true));
                    policy.insert("name".into(), JsValue::String(name));
                    if let Some(JsValue::Object(r)) = rules {
                        let rb = r.borrow();
                        for k in ["createHTML", "createScript", "createScriptURL"] {
                            if let Some(f) = rb.get(k).cloned() {
                                policy.insert(format!("__rule_{k}"), f);
                            }
                        }
                    }
                    return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(policy))));
                }
                "isHTML" | "isScript" | "isScriptURL" => {
                    return Flow::Normal(JsValue::Bool(matches!(args.first(), Some(JsValue::String(_)))));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::ReflectObj => match method {
                "get" => {
                    let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                    let key = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                    return Flow::Normal(self.get_property(&target, &key, dom));
                }
                "set" => {
                    let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                    let key = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                    let val = args.get(2).cloned().unwrap_or(JsValue::Undefined);
                    self.set_property(&target, &key, val, dom);
                    return Flow::Normal(JsValue::Bool(true));
                }
                "has" => {
                    let key = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                    let ok = match args.first() {
                        Some(JsValue::Object(m)) => {
                            !matches!(lookup_object_prop(m, &key, 0), JsValue::Undefined)
                        }
                        _ => false,
                    };
                    return Flow::Normal(JsValue::Bool(ok));
                }
                "deleteProperty" => {
                    let key = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                    if let Some(JsValue::Object(m)) = args.first() {
                        m.borrow_mut().remove(&key);
                        return Flow::Normal(JsValue::Bool(true));
                    }
                    return Flow::Normal(JsValue::Bool(false));
                }
                "ownKeys" => {
                    let keys = match args.first() {
                        Some(JsValue::Object(m)) => m
                            .borrow()
                            .keys()
                            .filter(|k| !k.starts_with("__"))
                            .map(|k| JsValue::String(k.clone()))
                            .collect(),
                        _ => Vec::new(),
                    };
                    return Flow::Normal(JsValue::Array(Rc::new(RefCell::new(keys))));
                }
                "apply" => {
                    let func = args.first().cloned().unwrap_or(JsValue::Undefined);
                    let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                    let call_args = match args.get(2) {
                        Some(JsValue::Array(a)) => a.borrow().clone(),
                        _ => Vec::new(),
                    };
                    return self.call_value(func, this_arg, call_args, dom);
                }
                "construct" => {
                    let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                    let call_args = match args.get(1) {
                        Some(JsValue::Array(a)) => a.borrow().clone(),
                        _ => Vec::new(),
                    };
                    return self.instantiate(target, call_args, dom);
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::IntlObj => match method {
                "NumberFormat" => {
                    let mut m = HashMap::new();
                    m.insert("__intl_nf".into(), JsValue::Bool(true));
                    return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))));
                }
                "DateTimeFormat" => {
                    let mut m = HashMap::new();
                    m.insert("__intl_dtf".into(), JsValue::Bool(true));
                    return Flow::Normal(JsValue::Object(Rc::new(RefCell::new(m))));
                }
                _ => return Flow::Normal(JsValue::Undefined),
            },
            JsValue::Object(map) => {
                if map.borrow().contains_key("__event") {
                    match method {
                        "preventDefault" => {
                            map.borrow_mut()
                                .insert("defaultPrevented".into(), JsValue::Bool(true));
                            return Flow::Normal(JsValue::Undefined);
                        }
                        "stopPropagation" => {
                            map.borrow_mut().insert("__stopped".into(), JsValue::Bool(true));
                            return Flow::Normal(JsValue::Undefined);
                        }
                        "stopImmediatePropagation" => {
                            let mut m = map.borrow_mut();
                            m.insert("__stopped".into(), JsValue::Bool(true));
                            m.insert("__stopped_immediate".into(), JsValue::Bool(true));
                            return Flow::Normal(JsValue::Undefined);
                        }
                        _ => {}
                    }
                }
                if map.borrow().contains_key("__headers") || map.borrow().contains_key("__formdata") {
                    let is_headers = map.borrow().contains_key("__headers");
                    if let Some(JsValue::Map(entries)) = map.borrow().get("__map").cloned() {
                        let k_raw = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let k = JsValue::String(if is_headers { k_raw.to_ascii_lowercase() } else { k_raw });
                        match method {
                            "set" | "append" => {
                                let v = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                                let mut list = entries.borrow_mut();
                                if method == "set" {
                                    if let Some(p) = list.iter_mut().find(|(ek, _)| js_eq(ek, &k)) {
                                        p.1 = JsValue::String(v);
                                        return Flow::Normal(JsValue::Undefined);
                                    }
                                }
                                list.push((k, JsValue::String(v)));
                                return Flow::Normal(JsValue::Undefined);
                            }
                            "get" => {
                                let v = entries
                                    .borrow()
                                    .iter()
                                    .find(|(ek, _)| js_eq(ek, &k))
                                    .map(|(_, ev)| ev.clone())
                                    .unwrap_or(JsValue::Null);
                                return Flow::Normal(v);
                            }
                            "has" => {
                                let h = entries.borrow().iter().any(|(ek, _)| js_eq(ek, &k));
                                return Flow::Normal(JsValue::Bool(h));
                            }
                            "delete" => {
                                entries.borrow_mut().retain(|(ek, _)| !js_eq(ek, &k));
                                return Flow::Normal(JsValue::Undefined);
                            }
                            _ => {}
                        }
                    }
                }
                if map.borrow().contains_key("__blob") {
                    if let Some(JsValue::Uint8Array(buf)) = map.borrow().get("__bytes").cloned() {
                        match method {
                            "text" => {
                                let s = String::from_utf8_lossy(&buf.borrow()).into_owned();
                                return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                                    PromiseState::Fulfilled(Box::new(JsValue::String(s))),
                                ))));
                            }
                            "arrayBuffer" => {
                                let cloned = JsValue::Uint8Array(Rc::new(RefCell::new(
                                    buf.borrow().clone(),
                                )));
                                return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                                    PromiseState::Fulfilled(Box::new(cloned)),
                                ))));
                            }
                            _ => {}
                        }
                    }
                }
                if map.borrow().contains_key("__trusted_policy")
                    && matches!(method, "createHTML" | "createScript" | "createScriptURL")
                {
                    let rule_fn = map.borrow().get(&format!("__rule_{method}")).cloned();
                    if let Some(f) = rule_fn {
                        return self.call_value(f, obj.clone(), args, dom);
                    }
                    return Flow::Normal(JsValue::String(
                        args.first().map(|a| a.to_js_string()).unwrap_or_default(),
                    ));
                }
                if map.borrow().contains_key("__css_stylesheet") {
                    match method {
                        "replaceSync" => {
                            let css = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                            map.borrow_mut().insert("__css".into(), JsValue::String(css));
                            return Flow::Normal(JsValue::Undefined);
                        }
                        "replace" => {
                            let css = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                            map.borrow_mut().insert("__css".into(), JsValue::String(css));
                            return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                                PromiseState::Fulfilled(Box::new(obj.clone())),
                            ))));
                        }
                        _ => {}
                    }
                }
                if map.borrow().contains_key("__observer_stub")
                    && matches!(method, "observe" | "unobserve" | "disconnect")
                {
                    return Flow::Normal(JsValue::Undefined);
                }
                if map.borrow().contains_key("__intl_nf") && method == "format" {
                    let n = args.first().map(|a| a.to_number()).unwrap_or(0.0);
                    return Flow::Normal(JsValue::String(JsValue::Number(n).to_js_string()));
                }
                if map.borrow().contains_key("__intl_dtf") && method == "format" {
                    let s = match args.first() {
                        Some(JsValue::DateInstance(ms)) => format_iso_date(*ms),
                        Some(JsValue::Number(n)) => format_iso_date(*n as i64),
                        _ => String::new(),
                    };
                    return Flow::Normal(JsValue::String(s));
                }
                if map.borrow().contains_key("__computed_style") && method == "getPropertyValue" {
                    let p = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let mb = map.borrow();
                    let v = mb
                        .get(&p)
                        .or_else(|| mb.get(&kebab_to_camel(&p)))
                        .cloned()
                        .unwrap_or_else(|| JsValue::String(String::new()));
                    return Flow::Normal(v);
                }
                if map.borrow().contains_key("__abort_controller") && method == "abort" {
                    let reason = args
                        .first()
                        .cloned()
                        .unwrap_or_else(|| JsValue::String("AbortError".into()));
                    let sig = map.borrow().get("signal").cloned();
                    if let Some(JsValue::Object(sig_map)) = sig {
                        sig_map.borrow_mut().insert("aborted".into(), JsValue::Bool(true));
                        sig_map.borrow_mut().insert("reason".into(), reason);
                        let listeners = match sig_map.borrow().get("__listeners").cloned() {
                            Some(JsValue::Array(a)) => a.borrow().clone(),
                            _ => Vec::new(),
                        };
                        for cb in listeners {
                            let _ = self.call_value(cb, JsValue::Object(sig_map.clone()), Vec::new(), dom);
                        }
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                if map.borrow().contains_key("__abort_signal") && method == "addEventListener" {
                    let evt = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    if evt == "abort" {
                        if let Some(cb) = args.get(1).cloned() {
                            if let Some(JsValue::Array(a)) = map.borrow().get("__listeners").cloned() {
                                a.borrow_mut().push(cb);
                            }
                        }
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                if map.borrow().contains_key("__text_encoder") && method == "encode" {
                    let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    return Flow::Normal(JsValue::Uint8Array(Rc::new(RefCell::new(
                        s.into_bytes(),
                    ))));
                }
                if map.borrow().contains_key("__text_decoder") && method == "decode" {
                    let s = match args.first() {
                        Some(JsValue::Uint8Array(buf)) => {
                            String::from_utf8_lossy(&buf.borrow()).into_owned()
                        }
                        _ => String::new(),
                    };
                    return Flow::Normal(JsValue::String(s));
                }
                if map.borrow().contains_key("__domparser") && method == "parseFromString" {
                    let html = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let parsed = parse_html(&html);
                    let uid = parsed.uid;
                    self.detached.insert(uid, parsed);
                    return Flow::Normal(JsValue::DomNode(uid));
                }
                // XMLHttpRequest methods (`open` / `send`)
                if map.borrow().contains_key("__xhr") {
                    match method {
                        "open" => {
                            let url = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                            let mut m = map.borrow_mut();
                            m.insert("__url".into(), JsValue::String(url));
                            m.insert("readyState".into(), JsValue::Number(1.0));
                            return Flow::Normal(JsValue::Undefined);
                        }
                        "send" => {
                            let target = map
                                .borrow()
                                .get("__url")
                                .map(|v| v.to_js_string())
                                .unwrap_or_default();
                            if let Ok((status, body)) = fetch_text(&self.page_url, &target) {
                                let mut m = map.borrow_mut();
                                m.insert("status".into(), JsValue::Number(status as f64));
                                m.insert("readyState".into(), JsValue::Number(4.0));
                                m.insert("responseText".into(), JsValue::String(body));
                            }
                            let onload = map.borrow().get("onload").cloned();
                            if let Some(cb) = onload {
                                let _ = self.call_value(cb, obj.clone(), Vec::new(), dom);
                            }
                            return Flow::Normal(JsValue::Undefined);
                        }
                        _ => {}
                    }
                }
                let func = lookup_object_prop(map, method, 0);
                if !matches!(func, JsValue::Undefined) {
                    return self.call_value(func, obj.clone(), args, dom);
                }
                match method {
                    "hasOwnProperty" => {
                        let k = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        return Flow::Normal(JsValue::Bool(map.borrow().contains_key(&k)));
                    }
                    "toString" => return Flow::Normal(JsValue::String(obj_to_string_tag(&obj))),
                    "valueOf" => return Flow::Normal(obj.clone()),
                    _ => {
                        if let JsValue::Object(ref proto) = self.object_proto {
                            let f = lookup_object_prop(proto, method, 0);
                            if !matches!(f, JsValue::Undefined) {
                                return self.call_value(f, obj.clone(), args, dom);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Flow::Normal(JsValue::Undefined)
    }

    fn call_value(
        &mut self,
        func: JsValue,
        this_val: JsValue,
        args: Vec<JsValue>,
        dom: &mut Node,
    ) -> Flow {
        if self.call_depth >= MAX_CALL_DEPTH {
            let mut m = HashMap::new();
            m.insert("__class".into(), JsValue::String("RangeError".into()));
            m.insert("name".into(), JsValue::String("RangeError".into()));
            m.insert(
                "message".into(),
                JsValue::String("Maximum call stack size exceeded".into()),
            );
            return Flow::Throw(JsValue::Object(Rc::new(RefCell::new(m))));
        }
        self.call_depth += 1;
        let out = self.call_value_inner(func, this_val, args, dom);
        self.call_depth -= 1;
        out
    }

    fn call_value_inner(
        &mut self,
        func: JsValue,
        this_val: JsValue,
        args: Vec<JsValue>,
        dom: &mut Node,
    ) -> Flow {
        match func {
            JsValue::Function {
                ref name,
                ref params,
                ref body,
                ref closure,
                is_async,
                is_generator,
                ..
            } => {
                let prev = self.push_fn_scope(closure.clone());
                self.define_var("this".to_string(), this_val);
                self.define_var(
                    "arguments".to_string(),
                    JsValue::Array(Rc::new(RefCell::new(args.clone()))),
                );
                if let Some(fn_name) = name {
                    self.define_var(fn_name.clone(), func.clone());
                }
                // Hoist all `var` declarations in this function body to `undefined` so
                // minified 1-letter variables never clobber outer-scope variables!
                hoist_var_names(body, &self.current_scope);
                for (i, p) in params.iter().enumerate() {
                    if p.rest {
                        let rest_vals = if i < args.len() {
                            args[i..].to_vec()
                        } else {
                            Vec::new()
                        };
                        self.define_var(
                            p.name.clone(),
                            JsValue::Array(Rc::new(RefCell::new(rest_vals))),
                        );
                        break;
                    }
                    let mut val = args.get(i).cloned().unwrap_or(JsValue::Undefined);
                    if matches!(val, JsValue::Undefined) {
                        if let Some(ref def) = p.default {
                            if let Flow::Normal(dv) = self.eval_expr(def, dom) {
                                val = dv;
                            }
                        }
                    }
                    self.define_var(p.name.clone(), val);
                }
                if is_generator {
                    let prev_collector = self.yield_collector.replace(Vec::new());
                    let _ = self.exec_block(body, dom);
                    let collected = self.yield_collector.take().unwrap_or_default();
                    self.yield_collector = prev_collector;
                    self.current_scope = prev;
                    return Flow::Normal(JsValue::Generator {
                        values: Rc::new(RefCell::new(collected)),
                        index: Rc::new(RefCell::new(0)),
                    });
                }
                let res = self.exec_block(body, dom);
                self.current_scope = prev;
                if is_async {
                    match res {
                        Flow::Return(JsValue::Promise(p)) => Flow::Normal(JsValue::Promise(p)),
                        Flow::Return(v) => Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                            PromiseState::Fulfilled(Box::new(v)),
                        )))),
                        Flow::Throw(e) => Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                            PromiseState::Rejected(Box::new(e)),
                        )))),
                        _ => Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                            PromiseState::Fulfilled(Box::new(JsValue::Undefined)),
                        )))),
                    }
                } else {
                    match res {
                        Flow::Return(v) => Flow::Normal(v),
                        Flow::Throw(e) => Flow::Throw(e),
                        _ => Flow::Normal(JsValue::Undefined),
                    }
                }
            }
            JsValue::NumberStatic => {
                Flow::Normal(JsValue::Number(args.first().map(|a| a.to_number()).unwrap_or(0.0)))
            }
            JsValue::StringStatic => {
                Flow::Normal(JsValue::String(args.first().map(|a| a.to_js_string()).unwrap_or_default()))
            }
            JsValue::SymbolStatic => {
                let id = self.next_symbol_id;
                self.next_symbol_id += 1;
                let desc = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                Flow::Normal(JsValue::Symbol(id, desc))
            }
            JsValue::BoundFunction {
                func,
                this_arg,
                bound_args,
            } => {
                let mut combined = bound_args;
                combined.extend(args);
                self.call_value(*func, *this_arg, combined, dom)
            }
            JsValue::ErrorStatic(_) | JsValue::FunctionStatic => {
                self.instantiate(func, args, dom)
            }
            JsValue::NativeFn(name) => {
                if name == "__iter_factory" {
                    let vals = match this_val {
                        JsValue::Array(a) => a.borrow().clone(),
                        _ => Vec::new(),
                    };
                    return Flow::Normal(JsValue::Generator {
                        values: Rc::new(RefCell::new(vals)),
                        index: Rc::new(RefCell::new(0)),
                    });
                }
                if name == "__obj_hasOwnProperty" {
                    let k = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let has = match &this_val {
                        JsValue::Object(m) => {
                            let b = m.borrow();
                            b.contains_key(&k)
                                || b.contains_key(&format!("__get_{k}"))
                                || b.contains_key(&format!("__set_{k}"))
                        }
                        JsValue::Function { props, .. } => {
                            let b = props.borrow();
                            k == "prototype"
                                || k == "length"
                                || k == "name"
                                || b.contains_key(&k)
                                || b.contains_key(&format!("__get_{k}"))
                                || b.contains_key(&format!("__set_{k}"))
                        }
                        JsValue::Array(a) => {
                            k == "length" || k.parse::<usize>().is_ok_and(|i| i < a.borrow().len())
                        }
                        JsValue::Window => self.global.borrow().vars.contains_key(&k),
                        _ => false,
                    };
                    return Flow::Normal(JsValue::Bool(has));
                }
                if name == "__obj_toString" {
                    return Flow::Normal(JsValue::String(obj_to_string_tag(&this_val)));
                }
                if name == "__obj_valueOf" {
                    return Flow::Normal(this_val);
                }
                if let Some(mname) = name.strip_prefix("__proto_call:") {
                    return self.call_method(this_val, mname, args, dom);
                }
                if let Some(mname) = name.strip_prefix("__doc_call:") {
                    return self.call_method(JsValue::Document, mname, args, dom);
                }
                if let Some(mname) = name.strip_prefix("__ce_call:") {
                    return self.call_method(JsValue::CustomElements, mname, args, dom);
                }
                if let Some(mname) = name.strip_prefix("__hist_call:") {
                    return self.call_method(JsValue::HistoryObj, mname, args, dom);
                }
                if let Some(rest) = name.strip_prefix("__static_call:") {
                    if let Some((target_name, mname)) = rest.split_once(':') {
                        let target_obj = match target_name {
                            "Object" => JsValue::ObjectStatic,
                            "Array" => JsValue::ArrayStatic,
                            "String" => JsValue::StringStatic,
                            "Number" => JsValue::NumberStatic,
                            "Math" => JsValue::Math,
                            "Promise" => JsValue::PromiseStatic,
                            "JSON" => JsValue::Json,
                            "Date" => JsValue::Date,
                            "console" => JsValue::Console,
                            "Reflect" => JsValue::ReflectObj,
                            "customElements" => JsValue::CustomElements,
                            "trustedTypes" => JsValue::TrustedTypesObj,
                            "crypto" => JsValue::CryptoObj,
                            "performance" => JsValue::Performance,
                            _ => JsValue::Undefined,
                        };
                        return self.call_method(target_obj, mname, args, dom);
                    }
                }
                if name == "eval" {
                    let code = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                    let stmts = parse_script(&code);
                    return self.exec_block(&stmts, dom);
                }
                if name == "queueMicrotask" {
                    if let Some(cb) = args.into_iter().next() {
                        self.microtasks.push(cb);
                    }
                    return Flow::Normal(JsValue::Undefined);
                }
                if name == "structuredClone" {
                    let v = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    return Flow::Normal(deep_clone_js(&v, 0));
                }
                if let Some(key) = name.strip_prefix("__promise_set:") {
                    let v = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    self.global.borrow_mut().vars.insert(key.to_string(), v);
                    return Flow::Normal(JsValue::Undefined);
                }
                if let Some(body) = name.strip_prefix("__resp_text:") {
                    return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                        PromiseState::Fulfilled(Box::new(JsValue::String(body.to_string()))),
                    ))));
                }
                if let Some(body) = name.strip_prefix("__resp_json:") {
                    let parsed = json_parse(body).unwrap_or(JsValue::Null);
                    return Flow::Normal(JsValue::Promise(Rc::new(RefCell::new(
                        PromiseState::Fulfilled(Box::new(parsed)),
                    ))));
                }
                let out = match name.as_str() {
                    "setTimeout" | "setInterval" => {
                        let id = self.next_timer_id;
                        self.next_timer_id += 1;
                        if let Some(cb) = args.first() {
                            let ms = args
                                .get(1)
                                .map(|a| a.to_number().max(10.0) as u64)
                                .unwrap_or(10);
                            let dur = Duration::from_millis(ms);
                            self.timers.push(TimerEntry {
                                id,
                                due: Instant::now() + dur,
                                interval: if name == "setInterval" { Some(dur) } else { None },
                                callback: cb.clone(),
                            });
                        }
                        JsValue::Number(id as f64)
                    }
                    "clearTimeout" | "clearInterval" | "cancelAnimationFrame" => {
                        let id = args.first().map(|a| a.to_number() as u64).unwrap_or(0);
                        self.timers.retain(|t| t.id != id);
                        JsValue::Undefined
                    }
                    "requestAnimationFrame" | "requestIdleCallback" => {
                        let id = self.next_timer_id;
                        self.next_timer_id += 1;
                        if let Some(cb) = args.first() {
                            self.timers.push(TimerEntry {
                                id,
                                due: Instant::now() + Duration::from_millis(16),
                                interval: None,
                                callback: cb.clone(),
                            });
                        }
                        JsValue::Number(id as f64)
                    }
                    "cancelIdleCallback" => {
                        let id = args.first().map(|a| a.to_number() as u64).unwrap_or(0);
                        self.timers.retain(|t| t.id != id);
                        JsValue::Undefined
                    }
                    "matchMedia" => {
                        let q = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let matches = q.contains("prefers-color-scheme: dark")
                            || q.contains("min-width: 0");
                        let mut m = HashMap::new();
                        m.insert("matches".into(), JsValue::Bool(matches));
                        m.insert("media".into(), JsValue::String(q));
                        m.insert("addEventListener".into(), JsValue::NativeFn("noop".into()));
                        m.insert("removeEventListener".into(), JsValue::NativeFn("noop".into()));
                        m.insert("addListener".into(), JsValue::NativeFn("noop".into()));
                        m.insert("removeListener".into(), JsValue::NativeFn("noop".into()));
                        JsValue::Object(Rc::new(RefCell::new(m)))
                    }
                    "getComputedStyle" => {
                        let mut m = HashMap::new();
                        m.insert("__computed_style".into(), JsValue::Bool(true));
                        if let Some(JsValue::DomNode(uid)) = args.first() {
                            if let Some(style_str) = dom
                                .find_by_uid(*uid)
                                .and_then(|n| n.as_element())
                                .and_then(|e| e.attr("style"))
                            {
                                for decl in style_str.split(';') {
                                    if let Some((k, v)) = decl.split_once(':') {
                                        let kt = k.trim();
                                        let vt = v.trim();
                                        if !kt.is_empty() {
                                            m.insert(kt.to_string(), JsValue::String(vt.to_string()));
                                            m.insert(
                                                kebab_to_camel(kt),
                                                JsValue::String(vt.to_string()),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        JsValue::Object(Rc::new(RefCell::new(m)))
                    }
                    "scrollTo" => JsValue::Undefined,
                    "btoa" => {
                        let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        JsValue::String(base64_encode(s.as_bytes()))
                    }
                    "atob" => {
                        let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let bytes = base64_decode(&s);
                        JsValue::String(String::from_utf8_lossy(&bytes).into_owned())
                    }
                    "fetch" => {
                        let target = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        match fetch_text(&self.page_url, &target) {
                            Ok((status, body)) => {
                                let mut resp = HashMap::new();
                                resp.insert("status".into(), JsValue::Number(status as f64));
                                resp.insert(
                                    "ok".into(),
                                    JsValue::Bool((200..300).contains(&status)),
                                );
                                resp.insert(
                                    "text".into(),
                                    JsValue::NativeFn(format!("__resp_text:{body}")),
                                );
                                resp.insert(
                                    "json".into(),
                                    JsValue::NativeFn(format!("__resp_json:{body}")),
                                );
                                JsValue::Promise(Rc::new(RefCell::new(PromiseState::Fulfilled(
                                    Box::new(JsValue::Object(Rc::new(RefCell::new(resp)))),
                                ))))
                            }
                            Err(e) => JsValue::Promise(Rc::new(RefCell::new(
                                PromiseState::Rejected(Box::new(JsValue::String(e))),
                            ))),
                        }
                    }
                    "parseInt" => {
                        let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let t = s.trim();
                        let radix_arg = args
                            .get(1)
                            .map(|a| a.to_number() as i64)
                            .unwrap_or(0);
                        let (neg, rest) = if let Some(r) = t.strip_prefix('-') {
                            (true, r)
                        } else if let Some(r) = t.strip_prefix('+') {
                            (false, r)
                        } else {
                            (false, t)
                        };
                        let (radix, digits_str) = if radix_arg == 0 {
                            if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
                                (16u32, hex)
                            } else {
                                (10u32, rest)
                            }
                        } else if (2..=36).contains(&radix_arg) {
                            let r = radix_arg as u32;
                            let ds = if r == 16 {
                                rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")).unwrap_or(rest)
                            } else {
                                rest
                            };
                            (r, ds)
                        } else {
                            (0u32, "")
                        };
                        let n = if radix == 0 {
                            f64::NAN
                        } else {
                            let valid: String = digits_str
                                .chars()
                                .take_while(|c| c.is_digit(radix))
                                .collect();
                            if valid.is_empty() {
                                f64::NAN
                            } else {
                                i64::from_str_radix(&valid, radix)
                                    .map(|v| if neg { -(v as f64) } else { v as f64 })
                                    .unwrap_or(f64::NAN)
                            }
                        };
                        JsValue::Number(n)
                    }
                    "parseFloat" => {
                        let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        JsValue::Number(s.trim().parse::<f64>().unwrap_or(f64::NAN))
                    }
                    "isNaN" => JsValue::Bool(
                        args.first().map(|a| a.to_number().is_nan()).unwrap_or(true),
                    ),
                    "isFinite" => JsValue::Bool(
                        args.first().map(|a| a.to_number().is_finite()).unwrap_or(false),
                    ),
                    "Boolean" => {
                        JsValue::Bool(args.first().map(|a| a.is_truthy()).unwrap_or(false))
                    }
                    "encodeURIComponent" | "encodeURI" => {
                        let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        let enc: String = s
                            .bytes()
                            .map(|b| match b {
                                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                                    (b as char).to_string()
                                }
                                _ => format!("%{b:02X}"),
                            })
                            .collect();
                        JsValue::String(enc)
                    }
                    "decodeURIComponent" | "decodeURI" => {
                        let s = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                        JsValue::String(percent_decode(&s))
                    }
                    _ => JsValue::Undefined,
                };
                Flow::Normal(out)
            }
            JsValue::RegExpStatic => {
                if let Some(JsValue::RegExp(re)) = args.first() {
                    if args.get(1).is_none() {
                        return Flow::Normal(JsValue::RegExp(re.clone()));
                    }
                    let pat = re.borrow().pattern.clone();
                    let fl = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                    return Flow::Normal(JsValue::RegExp(Rc::new(RefCell::new(
                        OxideRegex::compile(&pat, &fl),
                    ))));
                }
                let pat = args.first().map(|a| a.to_js_string()).unwrap_or_default();
                let fl = args.get(1).map(|a| a.to_js_string()).unwrap_or_default();
                Flow::Normal(JsValue::RegExp(Rc::new(RefCell::new(
                    OxideRegex::compile(&pat, &fl),
                ))))
            }
            _ => Flow::Normal(JsValue::Undefined),
        }
    }
}

fn eval_binary(op: BinaryOp, l: JsValue, r: JsValue) -> JsValue {
    match op {
        BinaryOp::Add => {
            if matches!(l, JsValue::String(_)) || matches!(r, JsValue::String(_)) {
                JsValue::String(format!("{}{}", l.to_js_string(), r.to_js_string()))
            } else {
                JsValue::Number(l.to_number() + r.to_number())
            }
        }
        BinaryOp::Sub => JsValue::Number(l.to_number() - r.to_number()),
        BinaryOp::Mul => JsValue::Number(l.to_number() * r.to_number()),
        BinaryOp::Div => JsValue::Number(l.to_number() / r.to_number()),
        BinaryOp::Mod => JsValue::Number(l.to_number() % r.to_number()),
        BinaryOp::Pow => JsValue::Number(l.to_number().powf(r.to_number())),
        BinaryOp::Eq => JsValue::Bool(js_loose_eq(&l, &r)),
        BinaryOp::StrictEq => JsValue::Bool(js_eq(&l, &r)),
        BinaryOp::Ne => JsValue::Bool(!js_loose_eq(&l, &r)),
        BinaryOp::StrictNe => JsValue::Bool(!js_eq(&l, &r)),
        BinaryOp::Lt => JsValue::Bool(l.to_number() < r.to_number()),
        BinaryOp::LtEq => JsValue::Bool(l.to_number() <= r.to_number()),
        BinaryOp::Gt => JsValue::Bool(l.to_number() > r.to_number()),
        BinaryOp::GtEq => JsValue::Bool(l.to_number() >= r.to_number()),
        BinaryOp::In => {
            let key = l.to_js_string();
            let has = match r {
                JsValue::Object(m) => !matches!(lookup_object_prop(&m, &key, 0), JsValue::Undefined),
                _ => false,
            };
            JsValue::Bool(has)
        }
        BinaryOp::Instanceof => {
            if let JsValue::Function { props, .. } = &r {
                if let Some(JsValue::Object(target_proto)) = props.borrow().get("prototype").cloned() {
                    if let JsValue::Object(mut cur) = l {
                        for _ in 0..32 {
                            let next = cur.borrow().get("__proto__").cloned();
                            match next {
                                Some(JsValue::Object(p)) => {
                                    if Rc::ptr_eq(&p, &target_proto) {
                                        return JsValue::Bool(true);
                                    }
                                    cur = p;
                                }
                                _ => break,
                            }
                        }
                    }
                    return JsValue::Bool(false);
                }
            }
            let target_name = match r {
                JsValue::Class { name, .. } => Some(name),
                JsValue::ErrorStatic(name) => Some(name),
                JsValue::ArrayStatic => {
                    return JsValue::Bool(matches!(l, JsValue::Array(_)));
                }
                JsValue::MapStatic => return JsValue::Bool(matches!(l, JsValue::Map(_))),
                JsValue::SetStatic => return JsValue::Bool(matches!(l, JsValue::Set(_))),
                JsValue::RegExpStatic => return JsValue::Bool(matches!(l, JsValue::RegExp(_))),
                JsValue::Uint8ArrayStatic => {
                    return JsValue::Bool(matches!(l, JsValue::Uint8Array(_)));
                }
                _ => None,
            };
            let matched = match (l, target_name) {
                (JsValue::Object(m), Some(tn)) => {
                    let b = m.borrow();
                    b.get("__class").map(|v| v.to_js_string()).as_deref() == Some(tn.as_str())
                        || b.get("__parent_class").map(|v| v.to_js_string()).as_deref()
                            == Some(tn.as_str())
                        || (tn == "Error"
                            && b.get("__class")
                                .map(|v| v.to_js_string().ends_with("Error"))
                                .unwrap_or(false))
                }
                _ => false,
            };
            JsValue::Bool(matched)
        }
        BinaryOp::BitAnd => JsValue::Number(((l.to_number() as i32) & (r.to_number() as i32)) as f64),
        BinaryOp::BitOr => JsValue::Number(((l.to_number() as i32) | (r.to_number() as i32)) as f64),
        BinaryOp::BitXor => JsValue::Number(((l.to_number() as i32) ^ (r.to_number() as i32)) as f64),
        BinaryOp::Shl => {
            JsValue::Number(((l.to_number() as i32).wrapping_shl(r.to_number() as u32 & 31)) as f64)
        }
        BinaryOp::Shr => {
            JsValue::Number(((l.to_number() as i32).wrapping_shr(r.to_number() as u32 & 31)) as f64)
        }
        BinaryOp::UShr => {
            JsValue::Number(((l.to_number() as u32).wrapping_shr(r.to_number() as u32 & 31)) as f64)
        }
        BinaryOp::And | BinaryOp::Or | BinaryOp::Nullish => unreachable!(),
    }
}

fn js_loose_eq(a: &JsValue, b: &JsValue) -> bool {
    match (a, b) {
        (JsValue::Null, JsValue::Undefined) | (JsValue::Undefined, JsValue::Null) => true,
        (JsValue::Number(x), JsValue::String(s)) | (JsValue::String(s), JsValue::Number(x)) => {
            s.trim().parse::<f64>().is_ok_and(|y| *x == y)
        }
        (JsValue::Bool(x), JsValue::Number(y)) | (JsValue::Number(y), JsValue::Bool(x)) => {
            (if *x { 1.0 } else { 0.0 }) == *y
        }
        _ => js_eq(a, b),
    }
}

fn js_eq(a: &JsValue, b: &JsValue) -> bool {
    match (a, b) {
        (JsValue::Undefined, JsValue::Undefined)
        | (JsValue::Null, JsValue::Null)
        | (JsValue::Window, JsValue::Window)
        | (JsValue::Document, JsValue::Document)
        | (JsValue::Console, JsValue::Console)
        | (JsValue::Math, JsValue::Math)
        | (JsValue::LocalStorage, JsValue::LocalStorage)
        | (JsValue::Json, JsValue::Json)
        | (JsValue::Date, JsValue::Date)
        | (JsValue::Performance, JsValue::Performance)
        | (JsValue::HistoryObj, JsValue::HistoryObj)
        | (JsValue::ObjectStatic, JsValue::ObjectStatic)
        | (JsValue::ArrayStatic, JsValue::ArrayStatic)
        | (JsValue::NumberStatic, JsValue::NumberStatic)
        | (JsValue::StringStatic, JsValue::StringStatic)
        | (JsValue::PromiseStatic, JsValue::PromiseStatic)
        | (JsValue::MapStatic, JsValue::MapStatic)
        | (JsValue::SetStatic, JsValue::SetStatic)
        | (JsValue::SymbolStatic, JsValue::SymbolStatic)
        | (JsValue::RegExpStatic, JsValue::RegExpStatic)
        | (JsValue::ProxyStatic, JsValue::ProxyStatic)
        | (JsValue::UrlStatic, JsValue::UrlStatic)
        | (JsValue::UrlSearchParamsStatic, JsValue::UrlSearchParamsStatic)
        | (JsValue::DomParserStatic, JsValue::DomParserStatic)
        | (JsValue::MutationObserverStatic, JsValue::MutationObserverStatic)
        | (JsValue::CustomElements, JsValue::CustomElements)
        | (JsValue::XhrStatic, JsValue::XhrStatic)
        | (JsValue::HtmlElementBase, JsValue::HtmlElementBase)
        | (JsValue::FunctionStatic, JsValue::FunctionStatic)
        | (JsValue::ArrayBufferStatic, JsValue::ArrayBufferStatic)
        | (JsValue::Uint8ArrayStatic, JsValue::Uint8ArrayStatic)
        | (JsValue::TextEncoderStatic, JsValue::TextEncoderStatic)
        | (JsValue::TextDecoderStatic, JsValue::TextDecoderStatic)
        | (JsValue::AbortControllerStatic, JsValue::AbortControllerStatic)
        | (JsValue::CryptoObj, JsValue::CryptoObj)
        | (JsValue::HeadersStatic, JsValue::HeadersStatic)
        | (JsValue::FormDataStatic, JsValue::FormDataStatic)
        | (JsValue::BlobStatic, JsValue::BlobStatic)
        | (JsValue::ResponseStatic, JsValue::ResponseStatic)
        | (JsValue::RequestStatic, JsValue::RequestStatic)
        | (JsValue::ObserverStubStatic, JsValue::ObserverStubStatic)
        | (JsValue::IntlObj, JsValue::IntlObj)
        | (JsValue::ReflectObj, JsValue::ReflectObj)
        | (JsValue::TrustedTypesObj, JsValue::TrustedTypesObj)
        | (JsValue::CssStyleSheetStatic, JsValue::CssStyleSheetStatic) => true,
        (JsValue::Bool(x), JsValue::Bool(y)) => x == y,
        (JsValue::Number(x), JsValue::Number(y)) => x == y,
        (JsValue::String(x), JsValue::String(y)) => x == y,
        (JsValue::DomNode(x), JsValue::DomNode(y)) => x == y,
        (JsValue::DomStyle(x), JsValue::DomStyle(y)) => x == y,
        (JsValue::DomClassList(x), JsValue::DomClassList(y)) => x == y,
        (JsValue::Canvas2D(x), JsValue::Canvas2D(y)) => x == y,
        (JsValue::DateInstance(x), JsValue::DateInstance(y)) => x == y,
        (JsValue::Symbol(x, _), JsValue::Symbol(y, _)) => x == y,
        (JsValue::NativeFn(x), JsValue::NativeFn(y)) => x == y,
        (JsValue::ErrorStatic(x), JsValue::ErrorStatic(y)) => x == y,
        (JsValue::EventStatic(x), JsValue::EventStatic(y)) => x == y,
        (JsValue::Object(x), JsValue::Object(y)) => Rc::ptr_eq(x, y),
        (JsValue::Function { props: x, .. }, JsValue::Function { props: y, .. }) => {
            Rc::ptr_eq(x, y)
        }
        (JsValue::Array(x), JsValue::Array(y)) => Rc::ptr_eq(x, y),
        (JsValue::Map(x), JsValue::Map(y)) => Rc::ptr_eq(x, y),
        (JsValue::Set(x), JsValue::Set(y)) => Rc::ptr_eq(x, y),
        (JsValue::Promise(x), JsValue::Promise(y)) => Rc::ptr_eq(x, y),
        (JsValue::Uint8Array(x), JsValue::Uint8Array(y)) => Rc::ptr_eq(x, y),
        (JsValue::UrlSearchParams(x), JsValue::UrlSearchParams(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

fn json_stringify(v: &JsValue) -> String {
    match v {
        JsValue::Null | JsValue::Undefined => "null".to_string(),
        JsValue::Bool(b) => b.to_string(),
        JsValue::Number(_) => v.to_js_string(),
        JsValue::String(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        JsValue::Array(arr) => {
            let items: Vec<String> = arr.borrow().iter().map(json_stringify).collect();
            format!("[{}]", items.join(","))
        }
        JsValue::Object(map) => {
            let items: Vec<String> = map
                .borrow()
                .iter()
                .map(|(k, val)| format!("\"{k}\":{}", json_stringify(val)))
                .collect();
            format!("{{{}}}", items.join(","))
        }
        _ => "null".to_string(),
    }
}

/// Hand-written recursive-descent JSON.parse implementation.
fn json_parse(src: &str) -> Option<JsValue> {
    let mut p = JsonParser {
        bytes: src.as_bytes(),
        src,
        pos: 0,
    };
    p.parse_val()
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    src: &'a str,
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_val(&mut self) -> Option<JsValue> {
        self.skip_ws();
        let b = *self.bytes.get(self.pos)?;
        match b {
            b'"' => Some(JsValue::String(self.parse_str()?)),
            b'[' => {
                self.pos += 1;
                let mut arr = Vec::new();
                loop {
                    self.skip_ws();
                    if self.bytes.get(self.pos) == Some(&b']') {
                        self.pos += 1;
                        break;
                    }
                    arr.push(self.parse_val()?);
                    self.skip_ws();
                    if self.bytes.get(self.pos) == Some(&b',') {
                        self.pos += 1;
                    } else {
                        if self.bytes.get(self.pos) == Some(&b']') {
                            self.pos += 1;
                        }
                        break;
                    }
                }
                Some(JsValue::Array(Rc::new(RefCell::new(arr))))
            }
            b'{' => {
                self.pos += 1;
                let mut map = HashMap::new();
                loop {
                    self.skip_ws();
                    if self.bytes.get(self.pos) == Some(&b'}') {
                        self.pos += 1;
                        break;
                    }
                    let k = self.parse_str()?;
                    self.skip_ws();
                    if self.bytes.get(self.pos) == Some(&b':') {
                        self.pos += 1;
                    }
                    let v = self.parse_val()?;
                    map.insert(k, v);
                    self.skip_ws();
                    if self.bytes.get(self.pos) == Some(&b',') {
                        self.pos += 1;
                    } else {
                        if self.bytes.get(self.pos) == Some(&b'}') {
                            self.pos += 1;
                        }
                        break;
                    }
                }
                Some(JsValue::Object(Rc::new(RefCell::new(map))))
            }
            b't' if self.src[self.pos..].starts_with("true") => {
                self.pos += 4;
                Some(JsValue::Bool(true))
            }
            b'f' if self.src[self.pos..].starts_with("false") => {
                self.pos += 5;
                Some(JsValue::Bool(false))
            }
            b'n' if self.src[self.pos..].starts_with("null") => {
                self.pos += 4;
                Some(JsValue::Null)
            }
            _ => {
                let start = self.pos;
                while self.pos < self.bytes.len()
                    && (self.bytes[self.pos].is_ascii_digit()
                        || matches!(self.bytes[self.pos], b'-' | b'+' | b'.' | b'e' | b'E'))
                {
                    self.pos += 1;
                }
                let n = self.src[start..self.pos].parse::<f64>().ok()?;
                Some(JsValue::Number(n))
            }
        }
    }

    fn parse_str(&mut self) -> Option<String> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' && self.pos + 1 < self.bytes.len() {
                self.pos += 1;
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    other => out.push(other as char),
                }
            } else {
                let ch = self.src[self.pos..].chars().next()?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Some(out)
    }
}

fn lookup_object_prop(
    map: &Rc<RefCell<HashMap<String, JsValue>>>,
    prop: &str,
    depth: u8,
) -> JsValue {
    if depth > 16 {
        return JsValue::Undefined;
    }
    let b = map.borrow();
    if let Some(v) = b.get(prop) {
        return v.clone();
    }
    if let Some(JsValue::Object(proto)) = b.get("__proto__").cloned() {
        drop(b);
        return lookup_object_prop(&proto, prop, depth + 1);
    }
    JsValue::Undefined
}

fn node_matches_simple(node: &Node, sel: &str) -> bool {
    let Some(el) = node.as_element() else {
        return false;
    };
    if let Some(id) = sel.strip_prefix('#') {
        el.id() == Some(id)
    } else if let Some(cls) = sel.strip_prefix('.') {
        el.classes().iter().any(|c| *c == cls)
    } else if let Some((tag, cls)) = sel.split_once('.') {
        el.tag.eq_ignore_ascii_case(tag) && el.classes().iter().any(|c| *c == cls)
    } else {
        el.tag.eq_ignore_ascii_case(sel)
    }
}

fn parse_query_params(raw: &str) -> Vec<(String, String)> {
    let trimmed = raw.trim().strip_prefix('?').unwrap_or(raw.trim());
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed
        .split('&')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if k.is_empty() {
                None
            } else {
                Some((k.to_string(), v.replace('+', " ")))
            }
        })
        .collect()
}

fn kebab_to_camel(s: &str) -> String {
    let mut out = String::new();
    let mut cap = false;
    for ch in s.chars() {
        if ch == '-' {
            cap = true;
        } else if cap {
            out.push(ch.to_ascii_uppercase());
            cap = false;
        } else {
            out.push(ch);
        }
    }
    out
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 63) as usize] as char);
        out.push(TABLE[((triple >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((triple >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(triple & 63) as usize] as char } else { '=' });
    }
    out
}

fn base64_decode(input: &str) -> Vec<u8> {
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let v0 = val(chunk[0]).unwrap_or(0);
        let v1 = val(chunk[1]).unwrap_or(0);
        let v2 = if chunk.len() > 2 && chunk[2] != b'=' { val(chunk[2]).unwrap_or(0) } else { 0 };
        let v3 = if chunk.len() > 3 && chunk[3] != b'=' { val(chunk[3]).unwrap_or(0) } else { 0 };
        let triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((triple >> 16) & 0xFF) as u8);
        if chunk.len() > 2 && chunk[2] != b'=' {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if chunk.len() > 3 && chunk[3] != b'=' {
            out.push((triple & 0xFF) as u8);
        }
    }
    out
}

fn hoist_var_names(stmts: &[Stmt], scope: &ScopeRef) {
    let mut vars = scope.borrow_mut();
    for s in stmts {
        collect_var_names_stmt(s, &mut vars.vars);
    }
}

fn collect_var_names_stmt(stmt: &Stmt, out: &mut HashMap<String, JsValue>) {
    match stmt {
        Stmt::VarDecl {
            pattern,
            is_var: true,
            ..
        } => match pattern {
            Pattern::Ident(n) => {
                out.entry(n.clone()).or_insert(JsValue::Undefined);
            }
            Pattern::Array(names) => {
                for n in names {
                    let clean = n.strip_prefix("...").unwrap_or(n);
                    out.entry(clean.to_string()).or_insert(JsValue::Undefined);
                }
            }
            Pattern::Object(pairs) => {
                for (_, alias, _) in pairs {
                    out.entry(alias.clone()).or_insert(JsValue::Undefined);
                }
            }
        },
        Stmt::Block(list) => {
            for s in list {
                collect_var_names_stmt(s, out);
            }
        }
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_var_names_stmt(then_branch, out);
            if let Some(el) = else_branch {
                collect_var_names_stmt(el, out);
            }
        }
        Stmt::While { body, .. }
        | Stmt::DoWhile { body, .. }
        | Stmt::Labeled { body, .. }
        | Stmt::ForOf { body, .. }
        | Stmt::ForIn { body, .. } => collect_var_names_stmt(body, out),
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                collect_var_names_stmt(i, out);
            }
            collect_var_names_stmt(body, out);
        }
        Stmt::Switch { cases, .. } => {
            for (_, stmts) in cases {
                for s in stmts {
                    collect_var_names_stmt(s, out);
                }
            }
        }
        Stmt::TryCatch {
            try_body,
            catch_body,
            finally_body,
            ..
        } => {
            for s in try_body.iter().chain(catch_body.iter()).chain(finally_body.iter()) {
                collect_var_names_stmt(s, out);
            }
        }
        _ => {}
    }
}

fn extract_dynamic_script(node: &Node) -> Option<(Option<String>, String)> {
    let el = node.as_element()?;
    if el.tag != "script" {
        return None;
    }
    let src = el.attr("src").map(|s| s.trim().to_string());
    let inline = node.text_content();
    Some((src, inline))
}

fn obj_to_string_tag(val: &JsValue) -> String {
    match val {
        JsValue::Undefined => "[object Undefined]".to_string(),
        JsValue::Null => "[object Null]".to_string(),
        JsValue::Bool(_) => "[object Boolean]".to_string(),
        JsValue::Number(_) => "[object Number]".to_string(),
        JsValue::String(_) => "[object String]".to_string(),
        JsValue::Array(_) => "[object Array]".to_string(),
        JsValue::RegExp(_) => "[object RegExp]".to_string(),
        JsValue::DateInstance(_) => "[object Date]".to_string(),
        JsValue::Map(_) => "[object Map]".to_string(),
        JsValue::Set(_) => "[object Set]".to_string(),
        JsValue::Promise(_) => "[object Promise]".to_string(),
        JsValue::Uint8Array(_) => "[object Uint8Array]".to_string(),
        JsValue::Function { .. } | JsValue::BoundFunction { .. } | JsValue::NativeFn(_) => {
            "[object Function]".to_string()
        }
        _ => "[object Object]".to_string(),
    }
}

fn flatten_js_array(items: &[JsValue], depth: usize, out: &mut Vec<JsValue>) {
    for item in items {
        if depth > 0 {
            if let JsValue::Array(sub) = item {
                flatten_js_array(&sub.borrow(), depth - 1, out);
                continue;
            }
        }
        out.push(item.clone());
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn unix_ms_to_utc_parts(ms: i64) -> (i64, u32, u32, u32, u32, u32, u32, u32) {
    let total_secs = ms.div_euclid(1000);
    let milli = ms.rem_euclid(1000) as u32;
    let secs_of_day = total_secs.rem_euclid(86_400) as u32;
    let days = total_secs.div_euclid(86_400);
    let dow = (days + 4).rem_euclid(7) as u32;
    // Howard Hinnant's civil_from_days algorithm (pure math, zero deps)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + if m <= 2 { 1 } else { 0 };
    let hour = secs_of_day / 3600;
    let min = (secs_of_day % 3600) / 60;
    let sec = secs_of_day % 60;
    (year, m, d, dow, hour, min, sec, milli)
}

fn format_iso_date(ms: i64) -> String {
    let (y, m, d, _, h, min, s, milli) = unix_ms_to_utc_parts(ms);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{milli:03}Z")
}

fn parse_iso_date(s: &str) -> Option<i64> {
    // Parse YYYY-MM-DD[THH:MM:SS[.sss]Z]
    let parts: Vec<&str> = s.trim().split(&['-', 'T', ':', '.', 'Z', ' '][..]).collect();
    let y: i64 = parts.first()?.parse().ok()?;
    let m: i64 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(1);
    let d: i64 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(1);
    let h: i64 = parts.get(3).and_then(|v| v.parse().ok()).unwrap_or(0);
    let min: i64 = parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(0);
    let sec: i64 = parts.get(5).and_then(|v| v.parse().ok()).unwrap_or(0);
    let y_adj = y - if m <= 2 { 1 } else { 0 };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + h * 3600 + min * 60 + sec) * 1000)
}

fn deep_clone_js(val: &JsValue, depth: u8) -> JsValue {
    if depth > 24 {
        return val.clone();
    }
    match val {
        JsValue::Array(arr) => {
            let cloned: Vec<JsValue> = arr
                .borrow()
                .iter()
                .map(|v| deep_clone_js(v, depth + 1))
                .collect();
            JsValue::Array(Rc::new(RefCell::new(cloned)))
        }
        JsValue::Object(map) => {
            let mut cloned = HashMap::new();
            for (k, v) in map.borrow().iter() {
                cloned.insert(k.clone(), deep_clone_js(v, depth + 1));
            }
            JsValue::Object(Rc::new(RefCell::new(cloned)))
        }
        JsValue::Map(entries) => {
            let cloned: Vec<(JsValue, JsValue)> = entries
                .borrow()
                .iter()
                .map(|(k, v)| (deep_clone_js(k, depth + 1), deep_clone_js(v, depth + 1)))
                .collect();
            JsValue::Map(Rc::new(RefCell::new(cloned)))
        }
        JsValue::Set(entries) => {
            let cloned: Vec<JsValue> = entries
                .borrow()
                .iter()
                .map(|v| deep_clone_js(v, depth + 1))
                .collect();
            JsValue::Set(Rc::new(RefCell::new(cloned)))
        }
        JsValue::Uint8Array(buf) => JsValue::Uint8Array(Rc::new(RefCell::new(buf.borrow().clone()))),
        other => other.clone(),
    }
}

fn camel_to_kebab(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for ch in s.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_js_and_mutates_live_dom() {
        let mut dom = parse_html(
            r#"<html><body><div id="err">Error</div><h1 id="count">0</h1><button id="btn">Artır</button></body></html>"#,
        );
        let mut js = JsEngine::new("oxide://js-demo");
        js.eval_script(
            r##"
            let n = 0;
            let err = document.getElementById("err");
            err.style.display = "none";
            let btn = document.getElementById("btn");
            btn.addEventListener("click", () => {
                n++;
                let h = document.getElementById("count");
                h.textContent = "Sayaç: " + n;
                h.style.color = "#22c55e";
            });
            "##,
            &mut dom,
        );
        let btn_uid = dom.find_by_id("btn").unwrap();
        assert!(js.dispatch_click(btn_uid, &mut dom));
        assert!(js.dispatch_click(btn_uid, &mut dom));
        let count_uid = dom.find_by_id("count").unwrap();
        assert_eq!(dom.find_by_uid(count_uid).unwrap().text_content(), "Sayaç: 2");
    }

    #[test]
    fn supports_closures_classes_for_of_switch_templates_promises_and_json() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://es6-test");
        let out = js.eval_script(
            r##"
            // Closures
            function makeAdder(x) {
                return (y) => x + y;
            }
            const add10 = makeAdder(10);

            // Class + new
            class Counter {
                constructor(start) { this.val = start; }
                inc(by) { this.val += by; return this.val; }
            }
            const c = new Counter(5);
            c.inc(add10(2)); // 17

            // Array map/filter/reduce + for..of
            const nums = [1, 2, 3, 4, 5].filter(n => n > 2).map(n => n * 2);
            let sum = 0;
            for (let v of nums) { sum += v; } // (3+4+5)*2 = 24

            // Destructuring + nullish + optional chain + template literal
            const { a, b } = JSON.parse('{"a": 3, "b": "Oxide"}');
            const missing = null?.foo ?? 7;

            // Promise chain
            let pResult = "";
            Promise.resolve(c.val + sum + a + missing).then(v => { pResult = `${b}:${v}`; });
            pResult;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "Oxide:51");
    }

    #[test]
    fn supports_extends_super_bind_map_set_define_property_and_custom_elements() {
        let mut dom = parse_html(r#"<html><body><oxide-card id="c1"></oxide-card></body></html>"#);
        let mut js = JsEngine::new("oxide://v03-test");
        let out = js.eval_script(
            r##"
            class Base {
                constructor(n) { this.n = n; }
                val() { return this.n; }
            }
            class Child extends Base {
                constructor(n, k) {
                    super(n);
                    this.k = k;
                }
                total() { return this.val() + this.k; }
            }
            const ch = new Child(10, 5);
            const boundTotal = ch.total.bind(ch);

            const m = new Map();
            m.set("a", 7);
            const s = new Set();
            s.add(1); s.add(1); s.add(2);

            const obj = {};
            Object.defineProperty(obj, "x", { value: 3 });

            class OxideCard extends HTMLElement {
                connectedCallback() {
                    this.textContent = "CustomElementOK";
                }
            }
            customElements.define("oxide-card", OxideCard);

            const cardText = document.getElementById("c1").textContent;
            `${boundTotal() + m.get("a") + s.size + obj.x}:${cardText}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "27:CustomElementOK");
    }

    #[test]
    fn supports_symbol_regexp_shadow_dom_and_mutation_observer() {
        let mut dom = parse_html(r#"<html><body><div id="host"></div></body></html>"#);
        let mut js = JsEngine::new("oxide://v04-test");
        let out = js.eval_script(
            r##"
            const s1 = Symbol("id");
            const s2 = Symbol("id");
            const re = new RegExp("\\d+", "g");
            const nums = "v10 and v25".match(re).join("+");

            let mutations = 0;
            const host = document.getElementById("host");
            const obs = new MutationObserver((records) => {
                mutations += records.length;
            });
            obs.observe(host, { childList: true });

            const shadow = host.attachShadow({ mode: "open" });
            shadow.innerHTML = "<p>ShadowOK</p>";
            const p = document.createElement("span");
            p.textContent = "Child";
            host.appendChild(p);

            `${s1 === s2}:${nums}:${mutations}:${shadow.textContent}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "false:10+25:1:ShadowOK");
    }

    #[test]
    fn supports_regex_literals_spread_rest_proxy_url_domparser_and_base64() {
        let mut dom = parse_html(
            r#"<html><body><section id="wrap" data-user-name="Harun"><span class="tag">Hi</span></section></body></html>"#,
        );
        let mut js = JsEngine::new("oxide://v05-test");
        let out = js.eval_script(
            r##"
            // Inline regex literal + division disambiguation
            const ratio = 20 / 4;
            const okRe = /^oxide-\d+$/i.test("OXIDE-42");

            // Spread + rest
            function sumAll(first, ...rest) {
                return rest.reduce((a, b) => a + b, first);
            }
            const arr = [2, 3];
            const total = sumAll(1, ...arr, 4); // 10

            // Proxy get trap
            const p = new Proxy({ score: 5 }, {
                get(target, prop) { return target[prop] * 2; }
            });

            // URL & URLSearchParams
            const u = new URL("https://example.com/watch?v=abc123&t=45");
            const vid = u.searchParams.get("v");

            // DOMParser + element closest + dataset + base64
            const doc = new DOMParser().parseFromString("<div><b>Parsed</b></div>", "text/html");
            const bText = doc.querySelector("b").textContent;
            const wrap = document.querySelector(".tag").closest("#wrap");
            const uname = wrap.dataset.userName;
            const roundtrip = atob(btoa("Oxide"));

            `${ratio}:${okRe}:${total}:${p.score}:${vid}:${bText}:${uname}:${roundtrip}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "5:true:10:10:abc123:Parsed:Harun:Oxide");
    }

    #[test]
    fn supports_eval_function_errors_custom_events_uint8array_and_proto_chain() {
        let mut dom = parse_html(r#"<html><body><div id="bus"></div></body></html>"#);
        let mut js = JsEngine::new("oxide://v06-test");
        let out = js.eval_script(
            r##"
            // eval & new Function
            const e1 = eval("6 * 7");
            const mul = new Function("a", "b", "return a * b;");
            const e2 = mul(3, 4);

            // Error + instanceof
            let errTag = "";
            try {
                throw new TypeError("bad-arg");
            } catch (err) {
                errTag = `${err instanceof Error}:${err.name}:${err.message}`;
            }

            // CustomEvent + dispatchEvent
            let gotDetail = "";
            const bus = document.getElementById("bus");
            bus.addEventListener("ping", (ev) => { gotDetail = ev.detail.msg; });
            bus.dispatchEvent(new CustomEvent("ping", { detail: { msg: "pong" } }));

            // Uint8Array + TextEncoder / TextDecoder
            const bytes = new TextEncoder().encode("Rust!");
            const decoded = new TextDecoder().decode(bytes.slice(0, 4));

            // Live __proto__ prototype chain
            const proto = { greet() { return "hi-" + this.name; } };
            const obj = Object.create(proto);
            obj.name = "Oxide";
            proto.extra = 99;

            `${e1}:${e2}:${errTag}:${gotDetail}:${decoded}:${obj.greet()}:${obj.extra}`;
            "##,
            &mut dom,
        );
        assert_eq!(
            out.to_js_string(),
            "42:12:true:TypeError:bad-arg:pong:Rust:hi-Oxide:99"
        );
    }

    #[test]
    fn supports_async_await_getters_setters_do_while_labels_promise_all_abort_and_clone() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://v07-test");
        let out = js.eval_script(
            r##"
            // async / await + Promise.all + try/catch on rejected await
            async function compute(x) {
                const parts = await Promise.all([Promise.resolve(x), Promise.resolve(10)]);
                return parts[0] + parts[1];
            }
            let asyncRes = 0;
            async function run() {
                const a = await compute(5);
                let caught = "";
                try {
                    await Promise.reject("fail");
                } catch (e) {
                    caught = e;
                }
                return `${a}:${caught}`;
            }
            run().then(v => { asyncRes = v; });

            // Live getters & setters (object literal + Object.defineProperty + class)
            const box = {
                _v: 3,
                get doubled() { return this._v * 2; },
                set doubled(val) { this._v = val / 2; }
            };
            box.doubled = 20; // _v = 10
            const g1 = box.doubled; // 20

            const spreadObj = { ...{ a: 1, b: 2 }, b: 9 };

            // do..while + labeled break
            let dw = 0;
            do { dw++; } while (dw < 3);

            let hits = 0;
            outer: for (let i = 0; i < 4; i++) {
                for (let j = 0; j < 4; j++) {
                    hits++;
                    if (i === 1 && j === 1) break outer;
                }
            }

            // AbortController + structuredClone + queueMicrotask
            let aborted = false;
            const ac = new AbortController();
            ac.signal.addEventListener("abort", () => { aborted = ac.signal.aborted; });
            ac.abort("stop");

            const orig = { nested: [1, 2] };
            const copy = structuredClone(orig);
            copy.nested.push(3);

            let mt = false;
            queueMicrotask(() => { mt = true; });

            `${asyncRes}:${g1}:${spreadObj.a}+${spreadObj.b}:${dw}:${hits}:${aborted}:${orig.nested.length}:${copy.nested.length}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "15:fail:20:1+9:3:6:true:2:3");
        let mt_done = js.eval_script("mt;", &mut dom);
        assert_eq!(mt_done.to_js_string(), "true");
    }

    #[test]
    fn supports_v08_defaults_computed_keys_generators_regex_captures_date_math_and_stdlib() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://v08-test");
        let out = js.eval_script(
            r##"
            // Default params + destructuring rest/defaults + computed keys + logical assign
            function greet(name = "Oxide", factor = 2) {
                return `${name}:${factor * 3}`;
            }
            const [head, ...tail] = [10, 20, 30];
            const { a = 5, b: renamed = 9 } = { a: 4 };
            const k = "dyn";
            const dynObj = { [k + "Key"]: 77 };
            let x = null;
            x ??= 12;
            const shifted = (1 << 4) + (~0); // 16 + (-1) = 15

            // Generator + for..of
            function* seq(n) {
                for (let i = 1; i <= n; i++) {
                    yield i * 10;
                }
            }
            const genArr = [...seq(3)]; // [10,20,30]

            // Regex capture groups + replace $1/$2 + callback replace
            const swapped = "Harun-Oxide".replace(/(\w+)-(\w+)/, "$2/$1");
            const doubledNums = "a2b5".replace(/\d+/g, (m) => Number(m) * 2);

            // Array sort/flat/some/splice + String padStart + Number + Date
            const sorted = [3, 1, 2].sort((p, q) => p - q).join("");
            const flat = [[1, [2]], 3].flat(2).join("+");
            const padded = "7".padStart(3, "0");
            const fixed = (3.14159).toFixed(2);
            const dt = new Date("2026-12-22T00:00:00Z");
            const yr = dt.getFullYear();

            `${greet()}:${head}/${tail.length}:${a}+${renamed}:${dynObj.dynKey}:${x}:${shifted}:${genArr.join(",")}:${swapped}:${doubledNums}:${sorted}:${flat}:${padded}:${fixed}:${yr}`;
            "##,
            &mut dom,
        );
        assert_eq!(
            out.to_js_string(),
            "Oxide:6:10/2:4+9:77:12:15:10,20,30:Oxide/Harun:a4b10:123:1+2+3:007:3.14:2026"
        );
    }

    #[test]
    fn supports_v09_web_apis_dom_methods_bubbling_crypto_headers_blob_and_intl() {
        let mut dom = parse_html(
            r#"<html><body><div id="parent"><button id="child" style="color: red;">Go</button></div></body></html>"#,
        );
        let mut js = JsEngine::new("oxide://v09-test");
        let out = js.eval_script(
            r##"
            // Event bubbling + stopPropagation
            let trace = [];
            const parent = document.getElementById("parent");
            const child = document.getElementById("child");
            parent.addEventListener("custom", (e) => { trace.push("parent:" + e.target.id); });
            child.addEventListener("custom", (e) => { trace.push("child:" + e.currentTarget.id); });
            child.dispatchEvent(new Event("custom", { bubbles: true }));

            // DOM append + insertAdjacentHTML + attributes + getComputedStyle
            parent.insertAdjacentHTML("beforeend", "<span id='added'>OK</span>");
            child.toggleAttribute("disabled");
            const hasDis = child.hasAttribute("disabled");
            const color = getComputedStyle(child).getPropertyValue("color");

            // document.cookie + matchMedia + crypto + Headers + Blob + Intl
            document.cookie = "session=oxide123; path=/";
            const dark = matchMedia("(prefers-color-scheme: dark)").matches;
            const uuidLen = crypto.randomUUID().length;
            const hdr = new Headers({ "Content-Type": "application/json" });
            const ct = hdr.get("content-type");
            const blob = new Blob(["Hello ", "Oxide"], { type: "text/plain" });
            let blobTxt = "";
            blob.text().then(t => { blobTxt = t; });
            const nf = Intl.NumberFormat().format(42);

            `${trace.join(">")}:${document.getElementById("added").textContent}:${hasDis}:${color}:${document.cookie}:${dark}:${uuidLen}:${ct}:${blob.size}:${blobTxt}:${nf}`;
            "##,
            &mut dom,
        );
        assert_eq!(
            out.to_js_string(),
            "child:child>parent:child:OK:true:red:session=oxide123:true:36:application/json:11:Hello Oxide:42"
        );
    }

    #[test]
    fn supports_v10_static_private_class_fields_modules_reflect_from_entries_and_typed_arrays() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://v10-test");
        let out = js.eval_script(
            r##"
            import something from "./noop.js";

            export class Vault {
                static version = 10;
                static make(n) { return new Vault(n); }
                #secret = 100;
                tag = "oxide";
                constructor(bonus) {
                    this.#secret += bonus;
                }
                reveal() { return `${this.tag}:${this.#secret}`; }
            }

            const v = Vault.make(23);
            const obj = Object.fromEntries([["x", 1], ["y", 2]]);
            Reflect.set(obj, "z", 3);
            const hasZ = Reflect.has(obj, "z");
            const arr = new Int32Array([4, 5, 6]);

            `${Vault.version}:${v.reveal()}:${Reflect.get(obj, "x") + obj.y + obj.z}:${hasZ}:${arr.length}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "10:oxide:123:6:true:3");
    }

    #[test]
    fn supports_canvas_2d_drawing_into_live_pixmap() {
        let mut dom = parse_html(r#"<html><body><canvas id="c" width="80" height="60"></canvas></body></html>"#);
        let mut js = JsEngine::new("oxide://canvas-test");
        js.eval_script(
            r##"
            const c = document.getElementById("c");
            const ctx = c.getContext("2d");
            ctx.fillStyle = "#f97316";
            ctx.fillRect(0, 0, 80, 60);
            ctx.beginPath();
            ctx.arc(40, 30, 10, 0, Math.PI * 2);
            ctx.fillStyle = "#ffffff";
            ctx.fill();
            "##,
            &mut dom,
        );
        let cid = dom.find_by_id("c").unwrap();
        let cs = js.canvases.get(&cid).expect("canvas buffer created");
        assert_eq!(cs.pixmap.width(), 80);
        assert_eq!(cs.pixmap.height(), 60);
        // Corner pixel should be orange (#f97316 -> r=249, g=115, b=22, a=255)
        let d = cs.pixmap.data();
        assert_eq!((d[0], d[1], d[2], d[3]), (249, 115, 22, 255));
        // Center pixel (40,30) should be white
        let center_idx = ((30 * 80 + 40) * 4) as usize;
        assert_eq!((d[center_idx], d[center_idx + 1], d[center_idx + 2]), (255, 255, 255));
    }

    #[test]
    fn supports_prototype_call_helpers_for_minified_bundles() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://proto-test");
        let out = js.eval_script(
            r##"
            const o = { a: 1 };
            const h1 = Object.prototype.hasOwnProperty.call(o, "a");
            const h2 = o.hasOwnProperty("b");
            const t1 = Object.prototype.toString.call([1, 2]);
            const t2 = Object.prototype.toString.call(/abc/);
            const s1 = Array.prototype.slice.call([10, 20, 30], 1).join("-");
            `${h1}:${h2}:${t1}:${t2}:${s1}`;
            "##,
            &mut dom,
        );
        assert_eq!(
            out.to_js_string(),
            "true:false:[object Array]:[object RegExp]:20-30"
        );
    }

    #[test]
    fn executes_dynamically_appended_inline_script_and_fires_onload() {
        let mut dom = parse_html("<html><head></head><body><div id='out'>init</div></body></html>");
        let mut js = JsEngine::new("oxide://dyn-script-test");
        let out = js.eval_script(
            r##"
            let loaded = false;
            const s = document.createElement("script");
            s.textContent = 'document.getElementById("out").textContent = "DynScriptOK";';
            s.onload = () => { loaded = true; };
            document.head.appendChild(s);
            const e = new TypeError("oops");
            `${document.getElementById("out").textContent}:${loaded}:${String(e)}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "DynScriptOK:true:TypeError: oops");
    }

    #[test]
    fn supports_trusted_types_css_stylesheet_and_web_components_v10() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://wc-v10-test");
        let out = js.eval_script(
            r##"
            const policy = trustedTypes.createPolicy("yt", {
                createHTML: (s) => s.trim()
            });
            const safe = policy.createHTML("  <b>OK</b>  ");

            const sheet = new CSSStyleSheet();
            sheet.replaceSync("body { color: white; }");

            class MyBadge extends HTMLElement {
                connectedCallback() { this.textContent = "BadgeLive"; }
            }
            customElements.define("my-badge", MyBadge);
            const el = document.createElement("my-badge");
            let definedOk = false;
            customElements.whenDefined("my-badge").then((c) => { definedOk = c !== undefined; });

            `${safe}:${el.textContent}:${definedOk}:${document.visibilityState}:${typeof HTMLElement.prototype.attachShadow}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "<b>OK</b>:BadgeLive:true:visible:function");
    }

    #[test]
    fn supports_minified_js_comma_exprs_hoisting_keyword_keys_escapes_and_arguments() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://minified-test");
        let out = js.eval_script(
            r##"
            // Function hoisting + arguments + comma operator + indirect call + keyword keys + \x/\u escapes
            const hoisted = sumArgs(2, 3, 5);
            function sumArgs() {
                let t = 0;
                for (let i = 0; i < arguments.length; i++) t += arguments[i];
                return t;
            }
            let a = 0, b = 0;
            const seq = (a = 4, b = a + 3, a * b); // 28
            const obj = { default: "ok", delete: 7, return: "\x41\u0042" };
            const indirect = (0, sumArgs)(10, 20);
            `${hoisted}:${seq}:${obj.default}:${obj.delete}:${obj.return}:${indirect}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "10:28:ok:7:AB:30");
    }

    #[test]
    fn supports_function_prototype_inheritance_static_props_and_instanceof() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://fn-proto-test");
        let out = js.eval_script(
            r##"
            function Animal(name) { this.name = name; }
            Animal.kind = "living";
            Animal.prototype.speak = function() { return this.name + "!"; };

            function Dog(name) { Animal.call(this, name); }
            Dog.prototype = Object.create(Animal.prototype);
            Dog.prototype.bark = function() { return "woof:" + this.speak(); };

            const d = new Dog("Rex");
            `${Animal.kind}:${d.bark()}:${d instanceof Dog}:${d instanceof Animal}:${Animal.length}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "living:woof:Rex!:true:true:1");
    }

    #[test]
    fn supports_var_function_scoping_and_define_property_on_window() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://var-scope-test");
        let out = js.eval_script(
            r##"
            function testScope() {
                if (true) {
                    var leaked = 42;
                    let blocked = 99;
                }
                for (var i = 0; i < 3; i++) {}
                return `${leaked}:${typeof blocked}:${i}`;
            }
            Object.defineProperty(window, "OXIDE_VER", { value: 12 });
            `${testScope()}:${OXIDE_VER}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "42:undefined:3:12");
    }

    #[test]
    fn supports_var_hoisting_named_fn_exprs_and_live_prototype_polyfills() {
        let mut dom = parse_html("<html><body><div id='x'>hi</div></body></html>");
        let mut js = JsEngine::new("oxide://hoist-proto-test");
        let out = js.eval_script(
            r##"
            // Outer `a` must NOT be clobbered by inner function's hoisted `var a`
            var a = "outer";
            function inner() {
                a = "inner";
                var a;
                return a;
            }
            const r1 = inner();

            // Named function expression recursion
            const fact = function f(n) { return n <= 1 ? 1 : n * f(n - 1); };

            // Live prototype polyfill on Array.prototype & HTMLElement.prototype
            Array.prototype.sum = function() { return this.reduce((x, y) => x + y, 0); };
            HTMLElement.prototype.shout = function() { return this.textContent.toUpperCase(); };

            `${a}:${r1}:${fact(5)}:${[1, 2, 3, 4].sum()}:${document.getElementById("x").shout()}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "outer:inner:120:10:HI");
    }

    #[test]
    fn supports_first_class_builtin_methods_and_array_length_truncation() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://first-class-test");
        let out = js.eval_script(
            r##"
            const s = String.fromCharCode.apply(null, [79, 120, 105, 100, 101]);
            const mx = Math.max.apply(null, [3, 9, 2]);
            const keysFn = Object.keys;
            const kLen = keysFn({ a: 1, b: 2 }).length;
            const arr = [1, 2, 3, 4];
            arr.length = 2;
            `${s}:${mx}:${kLen}:${arr.join(",")}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "Oxide:9:2:1,2");
    }

    #[test]
    fn supports_symbol_iterator_protocol_on_collections() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("oxide://iter-test");
        let out = js.eval_script(
            r##"
            const it = [10, 20, 30][Symbol.iterator]();
            let sum = 0;
            let r;
            while (!(r = it.next()).done) {
                sum += r.value;
            }
            const sit = "ab"[Symbol.iterator]();
            const c1 = sit.next().value;
            const c2 = sit.next().value;
            const done = sit.next().done;
            `${sum}:${c1}${c2}:${done}`;
            "##,
            &mut dom,
        );
        assert_eq!(out.to_js_string(), "60:ab:true");
    }

    #[test]
    fn supports_fn_has_own_property_regexp_call_parseint_radix_and_resolved_src() {
        let mut dom = parse_html(
            r#"<html><body><script id="s1" src="/app/main.js"></script></body></html>"#,
        );
        let mut js = JsEngine::new("https://example.com/dir/page.html");
        let out = js.eval_script(
            r##"
            function f() {}
            Object.defineProperty(f, "tag", { value: 42 });
            const h1 = Object.prototype.hasOwnProperty.call(f, "tag");
            const h2 = Object.hasOwn(f, "tag");
            const re = RegExp("(foo)|(bar)", "g");
            const matched = re.test("hello bar!");
            const hex = parseInt("ff", 16);
            const src = document.getElementById("s1").src;
            `${h1}:${h2}:${matched}:${hex}:${src}`;
            "##,
            &mut dom,
        );
        assert_eq!(
            out.to_js_string(),
            "true:true:true:255:https://example.com/app/main.js"
        );
    }

    #[test]
    fn supports_closure_uri_regex_in_js_vm() {
        let mut dom = parse_html("<html><body></body></html>");
        let mut js = JsEngine::new("https://www.youtube.com/");
        let out = js.eval_script(
            r##"
            var fGk = RegExp("^(?:([^:/?#.]+):)?(?://(?:([^\\\\/?#]*)@)?([^\\\\/?#]*?)(?::([0-9]+))?(?=[\\\\/?#]|$))?([^?#]+)?(?:\\?([^#]*))?(?:#([\\s\\S]*))?$");
            var u = "https://www.youtube.com/s/_/ytmainappweb/_/js/k=ytmainappweb.base/m=base";
            var m = u.match(fGk);
            var path = m ? decodeURI(m[5]) : "NULL";
            var t1 = RegExp("(/_/js/)|(/_/ss/)", "g").test(path);
            var t2 = /\/k=/.test(path);
            `${path}|${t1}|${t2}`;
            "##,
            &mut dom,
        );
        assert_eq!(
            out.to_js_string(),
            "/s/_/ytmainappweb/_/js/k=ytmainappweb.base/m=base|true|true"
        );
    }
}

//! Bytecode definitions.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use super::ast::{Func, MethodKind, Name, TemplateStrings, VarKind};
use super::value::{FxMap, JsStr, Key, Value};

/// Instructions of the stack machine. Comments show the operand stack, top last.
#[derive(Debug, Clone, Copy)]
pub enum Op {
    Const(u32),
    Int(i32),
    Undef,
    Null,
    True,
    False,
    /// Pushes the internal "no value" marker.
    Hole,
    Pop,
    Dup,
    Dup2,
    Swap,
    /// a b c → c a b
    Rot3,
    /// a b c d → d a b c
    Rot4,

    GetLoc(u32),
    // Fused pairs, produced by the compiler's peephole pass.
    /// GetLoc a, GetLoc b
    GetLoc2(u16, u16),
    /// GetLoc i, GetProp k
    GetLocProp(u16, Key),
    /// GetThis, GetProp k
    GetThisProp(Key),
    /// Int n, Add
    AddInt(i32),
    SubInt(i32),
    MulInt(i32),
    /// Int 0, BitOr
    ToInt32,
    /// GetLoc i, Add
    AddLoc(u32),
    JmpLt(u32),
    SetLoc(u32),
    TeeLoc(u32),
    IncLoc(u32, i8),
    GetEnv(u16, u32),
    SetEnv(u16, u32),
    GetEnvChk(u16, u32),
    SetEnvChk(u16, u32),
    /// Reads an import through the namespace object on the stack.
    NsGet(Key),
    /// Replaces the operand of a `with` statement by its object.
    ToObj,
    /// obj → obj, whether a `with` object provides the name
    WithHas(Key),
    ThrowTdz(Key),
    ThrowConst,
    GetGlobal(Key),
    TypeofGlobal(Key),
    SetGlobal(Key),
    DeclVar(Key),
    DeclLex(Key),
    InitLex(Key, bool),
    GetThis,
    GetThisChk,
    /// Boxes a sloppy-mode `this`.
    SloppyThis,
    SetThis,
    GetFn,
    GetNewTarget,
    GlobalThis,

    GetProp(Key),
    /// obj → f obj
    GetMethod(Key),
    SetProp(Key),
    GetIndex,
    /// obj k → f obj
    GetIndexMethod,
    SetIndex,
    DelProp(Key),
    DelIndex,
    ToKey,
    /// obj name → value
    GetPriv,
    /// obj name value → value
    SetPriv,
    /// obj name → bool
    HasPriv,
    NewPriv(Key),
    /// this fn key → value
    GetSuper,
    /// this fn key value → value
    SetSuper,

    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    Eq,
    Ne,
    SEq,
    SNe,
    Lt,
    Gt,
    Le,
    Ge,
    In,
    InstanceOf,
    Neg,
    ToNumeric,
    Plus,
    Not,
    BitNot,
    Typeof,
    Inc,
    Dec,

    Jmp(u32),
    JmpF(u32),
    JmpT(u32),
    /// Jump keeping the value, or pop it and fall through.
    JmpFKeep(u32),
    JmpTKeep(u32),
    JmpNotNullishKeep(u32),
    JmpNotUndefKeep(u32),
    /// Pops the value and jumps when it is null or undefined; otherwise keeps it.
    JmpNullish(u32),
    /// Same for `f this` pairs, testing `f`.
    JmpNullish2(u32),
    /// Compares the top two and jumps when the test fails.
    JmpNLt(u32),
    JmpNSEq(u32),

    Closure(u32),
    /// parent|Hole → ctor proto
    Class(u32),
    /// ctor proto key f → ctor proto
    ClassMethod(MethodKind, bool),
    /// ctor proto key init → ctor proto
    ClassField,
    /// target key value → target
    DefineField,
    NewObj,
    NewArr(u32),
    ArrPush,
    ArrSpread,
    /// obj v → obj
    InitProp(Key),
    InitProto,
    /// obj k v → obj
    InitIndex,
    /// Names the function on top after the key below it.
    NameFn,
    /// obj k f → obj
    InitMethod(MethodKind),
    SpreadObj,
    /// Object rest: src, then n keys → src rest
    ObjRest(u32),
    Regex(u32),
    TemplateObj(u32),
    Concat(u32),
    /// Rejects null and undefined destructuring sources.
    CheckObj,

    /// f this args... → result
    Call(u32),
    /// f this array → result
    CallSpread,
    /// f args... → object
    New(u32),
    NewSpread,
    /// fn newTarget args... → this
    SuperCall(u32),
    SuperCallSpread,
    Return,
    /// value this → result of a derived constructor
    CtorReturn,
    Throw,
    PushTry(u32),
    PopTry,
    PushEnv(u32),
    PopEnv,
    CopyEnv,
    MakeArgs,
    MakeRest(u32),

    /// iterable → ; fills two locals
    IterInit(u32),
    AsyncIterInit(u32),
    /// → value, or jumps when finished
    IterNext(u16, u32),
    /// → result object
    IterCall(u32),
    /// result → value, or jumps when finished
    IterUnwrap(u32),
    IterClose(u32),
    /// Pushes the promise of an async iterator's `return()`.
    IterCloseAsync(u32),
    IterCloseQuiet(u32),
    /// → array of the remaining items
    IterRest(u32),
    ForInInit(u32),
    ForInNext(u16, u32),

    GenStart,
    Await,
    Yield,
    /// Skips the "return" path unless the generator was resumed by `return()`.
    JmpNotReturn(u32),
    /// received → result of forwarding it to the inner iterator
    YieldStar(u32),
    /// result → value; jumps to the target when finished
    YieldStarDone(u32),
    Import,
    ImportMeta,
}

pub struct Source {
    pub url: Rc<str>,
    pub text: Rc<str>,
    pub line0: u32,
    lines: OnceCell<Vec<u32>>,
}
impl Source {
    pub fn new(url: &str, text: Rc<str>, line0: u32) -> Rc<Source> {
        Rc::new(Source { url: url.into(), text, line0, lines: OnceCell::new() })
    }
    /// 1-based line and column.
    pub fn locate(&self, pos: u32) -> (u32, u32) {
        let l = self.lines.get_or_init(|| std::iter::once(0).chain(self.text.bytes().enumerate().filter(|b| b.1 == b'\n').map(|b| b.0 as u32 + 1)).collect());
        let i = l.partition_point(|s| *s <= pos) - 1;
        (i as u32 + 1 + self.line0, pos - l[i] + 1)
    }
}

/// Compile-time view of a runtime environment.
pub struct ScopeInfo {
    pub vars: FxMap<Name, EnvVar>,
    pub parent: Option<Rc<ScopeInfo>>,
}
#[derive(Clone, Copy)]
pub struct EnvVar {
    pub idx: u32,
    pub kind: VarKind,
    /// Name to read from the namespace stored in the slot.
    pub import: Option<Name>,
}

/// A function as known at its creation site; compiled on first call.
pub struct Proto {
    pub func: Rc<Func>,
    pub src: Rc<Source>,
    pub scope: Option<Rc<ScopeInfo>>,
    pub code: RefCell<Option<Rc<Code>>>,
}

pub struct ClassInfo {
    pub ctor: Rc<Proto>,
    pub text: (u32, u32),
    pub name: Name,
}

#[derive(Default)]
pub struct Code {
    pub ops: Vec<Op>,
    pub consts: Vec<Value>,
    pub protos: Vec<Rc<Proto>>,
    pub classes: Vec<ClassInfo>,
    pub envs: Vec<Vec<Value>>,
    pub regexes: Vec<(JsStr, JsStr)>,
    pub templates: Vec<Rc<TemplateStrings>>,
    pub nparams: u32,
    pub nlocals: u32,
    pub strict: bool,
    /// Uses `arguments` or a rest parameter.
    pub needs_args: bool,
    /// (pc, source position), sorted by pc.
    pub positions: Vec<(u32, u32)>,
    /// Names for TDZ errors.
    pub names: Vec<(u32, Name)>,
}

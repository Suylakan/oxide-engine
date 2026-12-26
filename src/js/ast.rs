//! Syntax tree. It only lives while one function is being compiled: nested
//! functions appear as `Func` stubs and are parsed again on their first call.

use std::rc::Rc;

use super::value::{JsStr, Key};

pub type Name = Key;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarKind {
    Var,
    Param,
    Let,
    Const,
    Class,
    /// `this`, `arguments`, `new.target`, the running function, or a function expression's own name.
    Special,
    Import,
}

#[derive(Debug, Clone)]
pub struct Var {
    pub name: Name,
    pub kind: VarKind,
    /// Referenced from an inner function, so it must live in a heap environment.
    pub captured: bool,
}

pub type Scope = Vec<Var>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FnFlags {
    pub arrow: bool,
    pub is_async: bool,
    pub generator: bool,
    pub strict: bool,
    /// Methods, getters and setters: no `prototype`, not constructible.
    pub method: bool,
    pub class_ctor: bool,
    pub derived: bool,
    /// Class field initializer: the source is a bare expression.
    pub field: bool,
    pub static_block: bool,
}

/// What is known about a function without compiling it.
#[derive(Debug)]
pub struct Func {
    pub name: Name,
    /// The function expression binds its own name.
    pub self_name: bool,
    pub flags: FnFlags,
    /// Where parsing resumes (the parameter list, or the expression of a field).
    pub start: u32,
    pub end: u32,
    /// Start of the text shown by `toString`.
    pub text: u32,
    pub length: u32,
    /// Free names.
    #[cfg(test)]
    pub refs: Box<[Name]>,
}

#[derive(Debug)]
pub struct FuncBody {
    pub params: Vec<(Pat, Option<Expr>)>,
    pub rest: Option<Pat>,
    pub body: Body,
    pub scope: Scope,
    pub strict: bool,
    /// Arrow function with an expression body.
    pub concise: bool,
}

#[derive(Debug, Default)]
pub struct Body {
    /// Function declarations, instantiated on scope entry.
    pub fns: Vec<(Name, Rc<Func>)>,
    pub stmts: Vec<Stmt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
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
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogOp {
    And,
    Or,
    Nullish,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    Void,
    Delete,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Bin(BinOp),
    Log(LogOp),
}

#[derive(Debug)]
pub enum PropName {
    Key(Key),
    Computed(Box<Expr>),
    Private(Name),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodKind {
    Method,
    Get,
    Set,
}

#[derive(Debug)]
pub enum ObjProp {
    Value(PropName, Expr),
    Method(MethodKind, PropName, Rc<Func>),
    Spread(Expr),
    /// `{ a = 1 }`: only valid once reinterpreted as a pattern.
    CoverInit(Name, Expr, u32),
}

#[derive(Debug)]
pub enum Member {
    Method { kind: MethodKind, is_static: bool, name: PropName, func: Rc<Func> },
    Field { is_static: bool, name: PropName, init: Option<Rc<Func>> },
    StaticBlock(Rc<Func>),
}

#[derive(Debug)]
pub struct Class {
    /// Binds the name inside the class body.
    pub name: Option<Name>,
    /// Name inferred from the assignment target.
    pub infer: Name,
    pub scope: Scope,
    pub parent: Option<Expr>,
    pub ctor: Option<Rc<Func>>,
    pub members: Vec<Member>,
    pub text: (u32, u32),
}

#[derive(Debug)]
pub struct TemplateStrings {
    pub cooked: Vec<Option<JsStr>>,
    pub raw: Vec<JsStr>,
}

#[derive(Debug)]
pub enum Expr {
    Num(f64),
    Str(JsStr),
    Big(super::big::Big),
    Bool(bool),
    Null,
    Undefined,
    Ident(Name, u32),
    This,
    NewTarget,
    Regex(Rc<str>, Rc<str>),
    Template(Vec<JsStr>, Vec<Expr>),
    Tagged(Box<Expr>, Rc<TemplateStrings>, Vec<Expr>, u32),
    Array(Vec<Option<Expr>>),
    /// Only inside arrays and argument lists.
    Spread(Box<Expr>),
    Object(Vec<ObjProp>),
    Func(Rc<Func>),
    Class(Box<Class>),
    Unary(UnOp, Box<Expr>),
    Update { inc: bool, prefix: bool, target: Box<Expr>, pos: u32 },
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Logical(LogOp, Box<Expr>, Box<Expr>),
    Assign(AssignOp, Box<Pat>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    /// The final flag marks `?.` before this link.
    Call(Box<Expr>, Vec<Expr>, u32, bool),
    New(Box<Expr>, Vec<Expr>, u32),
    Member(Box<Expr>, Key, u32, bool),
    Index(Box<Expr>, Box<Expr>, u32, bool),
    Private(Box<Expr>, Name, bool),
    PrivateIn(Name, Box<Expr>),
    SuperMember(Box<PropName>),
    SuperCall(Vec<Expr>, u32),
    /// Limits the short circuit of the `?.` links inside.
    Chain(Box<Expr>),
    Seq(Vec<Expr>),
    Yield(Option<Box<Expr>>, bool),
    Await(Box<Expr>),
    Import(Box<Expr>),
    ImportMeta,
    /// Parenthesized: no longer usable as a destructuring pattern.
    Paren(Box<Expr>),
}

#[derive(Debug)]
pub enum Pat {
    /// Identifier or member expression.
    Expr(Expr),
    Array(Vec<Option<(Pat, Option<Expr>)>>, Option<Box<Pat>>),
    Object(Vec<(PropName, Pat, Option<Expr>)>, Option<Box<Pat>>),
}

#[derive(Debug)]
pub enum ForInit {
    None,
    Decl(VarKind, Vec<(Pat, Option<Expr>)>),
    Expr(Expr),
}

#[derive(Debug)]
pub enum Stmt {
    Expr(Expr),
    Decl(VarKind, Vec<(Pat, Option<Expr>)>),
    Class(Box<Class>),
    Return(Option<Expr>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    Block(Scope, Body),
    For { scope: Scope, init: ForInit, test: Option<Expr>, update: Option<Expr>, body: Box<Stmt> },
    /// `for (x of/in obj)`; `kind` is `None` when assigning to an existing target.
    ForEach { scope: Scope, kind: Option<VarKind>, target: Pat, obj: Expr, of: bool, is_await: bool, body: Box<Stmt> },
    While(Expr, Box<Stmt>),
    /// The scope holds the object, under the name `with`.
    With(Expr, Scope, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Break(Option<Name>),
    Continue(Option<Name>),
    Throw(Expr, u32),
    Try { block: (Scope, Body), catch: Option<(Scope, Option<Pat>, Body)>, finally: Option<(Scope, Body)> },
    Switch(Expr, Scope, Vec<(Name, Rc<Func>)>, Vec<(Option<Expr>, Vec<Stmt>)>),
    Labeled(Name, Box<Stmt>),
    Empty,
}

#[derive(Debug, Default)]
pub struct ModuleInfo {
    pub requests: Vec<JsStr>,
    /// (request index, imported name or `*`, local name)
    pub imports: Vec<(usize, Name, Name)>,
    /// (exported name, local name)
    pub exports: Vec<(Name, Name)>,
    /// (exported name, request index, imported name or `*`)
    pub reexports: Vec<(Name, usize, Name)>,
    pub stars: Vec<usize>,
}

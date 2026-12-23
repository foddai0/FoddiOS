//! The syntax tree the parser builds and the compiler reads.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;

use crate::str::JsStr;

pub type Name = JsStr;

#[derive(Debug, Clone)]
pub enum PropName {
    Name(JsStr),
    Computed(Box<Expr>),
    Private(JsStr),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PropKind {
    Init,
    Get,
    Set,
    Method,
    Shorthand,
    Spread,
}

#[derive(Debug, Clone)]
pub struct Prop {
    pub key: PropName,
    pub kind: PropKind,
    pub value: Expr,
}

#[derive(Debug, Clone)]
pub enum ArrayItem {
    Hole,
    Item(Expr),
    Spread(Expr),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    Shl,
    Shr,
    UShr,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Gt,
    Le,
    Ge,
    In,
    InstanceOf,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LogicOp {
    And,
    Or,
    Nullish,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UnOp {
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    Void,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AssignOp {
    Assign,
    Bin(BinOp),
    Logic(LogicOp),
}

#[derive(Debug, Clone)]
pub enum Expr {
    Num(f64),
    BigInt(JsStr),
    Str(JsStr),
    Template(Vec<JsStr>, Vec<Expr>),
    Tagged(Box<Expr>, Rc<TemplateSite>, Vec<Expr>),
    Regex(JsStr, JsStr),
    Bool(bool),
    Null,
    Ident(Name),
    This,
    Array(Vec<ArrayItem>),
    Object(Vec<Prop>),
    Function(Rc<Func>),
    Class(Rc<Class>),
    Unary(UnOp, Box<Expr>),
    /// `++`/`--`: increment (true) or decrement, prefix or postfix.
    Update(bool, bool, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Logical(LogicOp, Box<Expr>, Box<Expr>),
    Assign(AssignOp, Box<Pat>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<ArrayItem>, bool),
    New(Box<Expr>, Vec<ArrayItem>),
    Member(Box<Expr>, Name, bool),
    Index(Box<Expr>, Box<Expr>, bool),
    PrivateMember(Box<Expr>, Name, bool),
    /// `#x in obj`.
    PrivateIn(Name, Box<Expr>),
    /// The end of an optional chain (`a?.b.c`): a short-circuit lands here.
    Chain(Box<Expr>),
    SuperMember(Name),
    SuperIndex(Box<Expr>),
    SuperCall(Vec<ArrayItem>),
    Seq(Vec<Expr>),
    Yield(Option<Box<Expr>>, bool),
    Await(Box<Expr>),
    NewTarget,
    ImportMeta,
    /// `import(specifier)`.
    Import(Box<Expr>),
    /// Only inside a parenthesized arrow parameter list (`(a, ...b) =>`).
    Spread(Box<Expr>),
}

#[derive(Debug)]
pub struct TemplateSite {
    pub cooked: Vec<Option<JsStr>>,
    pub raw: Vec<JsStr>,
}

#[derive(Debug, Clone)]
pub enum Pat {
    Ident(Name),
    /// An assignment target that is not a name (`a.b = ...`, `[a.b] = ...`).
    Expr(Box<Expr>),
    Array(Vec<Option<Pat>>, Option<Box<Pat>>),
    Object(Vec<(PropName, Pat)>, Option<Box<Pat>>),
    Default(Box<Pat>, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VarKind {
    Var,
    Let,
    Const,
}

#[derive(Debug, Clone)]
pub enum ForInit {
    Var(VarKind, Vec<(Pat, Option<Expr>)>),
    Expr(Expr),
}

#[derive(Debug, Clone)]
pub enum ForHead {
    Var(VarKind, Pat),
    Pat(Pat),
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Expr(Expr),
    Var(VarKind, Vec<(Pat, Option<Expr>)>),
    Func(Rc<Func>),
    Class(Rc<Class>),
    Return(Option<Expr>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    Block(Vec<Stmt>),
    For(Option<ForInit>, Option<Expr>, Option<Expr>, Box<Stmt>),
    ForIn(ForHead, Expr, Box<Stmt>),
    /// `for (... of ...)`, `for await` when the flag is set.
    ForOf(ForHead, Expr, Box<Stmt>, bool),
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Break(Option<Name>),
    Continue(Option<Name>),
    Throw(Expr),
    Try(Vec<Stmt>, Option<(Option<Pat>, Vec<Stmt>)>, Option<Vec<Stmt>>),
    Switch(Expr, Vec<(Option<Expr>, Vec<Stmt>)>),
    Labeled(Name, Box<Stmt>),
    Empty,
    Debugger,
    /// The source offset where the next statement starts (for stack traces).
    Line(u32),
    Import(Import),
    Export(Export),
}

#[derive(Debug, Clone)]
pub struct Import {
    pub from: JsStr,
    /// (imported name, local name); imported `None` is the namespace (`* as x`).
    pub names: Vec<(Option<JsStr>, Name)>,
}

#[derive(Debug, Clone)]
pub enum Export {
    /// `export <declaration>`.
    Decl(Box<Stmt>),
    /// `export default <expression>` (or a function or class).
    Default(Box<Stmt>),
    /// `export { a as b }`, with `from` for re-exports.
    Names(Vec<(JsStr, JsStr)>, Option<JsStr>),
    /// `export * from "m"` or `export * as ns from "m"`.
    All(Option<JsStr>, JsStr),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FuncKind {
    Normal,
    Arrow,
    Method,
    Getter,
    Setter,
    ClassConstructor,
    DerivedConstructor,
    /// The hidden function that sets a class's instance fields.
    FieldInit,
    ClassStatic,
}

#[derive(Debug)]
pub struct Func {
    pub name: Option<Name>,
    pub params: Vec<Pat>,
    pub rest: Option<Pat>,
    pub body: Vec<Stmt>,
    /// The body of a concise arrow (`x => x + 1`).
    pub expr_body: Option<Expr>,
    pub kind: FuncKind,
    pub is_async: bool,
    pub is_gen: bool,
    pub strict: bool,
    /// The parameters are only plain names (no defaults, patterns or rest).
    pub simple_params: bool,
    pub uses_arguments: bool,
    /// Source offsets, for `Function.prototype.toString`.
    pub src: (usize, usize),
    /// Whether this is a function expression (its name binds inside).
    pub is_expr: bool,
}

#[derive(Debug, Clone)]
pub enum MemberKind {
    Method,
    Get,
    Set,
    Field,
    StaticBlock,
}

#[derive(Debug, Clone)]
pub struct ClassMember {
    pub key: PropName,
    pub is_static: bool,
    pub kind: MemberKind,
    /// The method, getter or setter, or the field initializer as a function.
    pub value: Option<Rc<Func>>,
}

#[derive(Debug)]
pub struct Class {
    pub name: Option<Name>,
    pub heritage: Option<Expr>,
    pub ctor: Option<Rc<Func>>,
    pub members: Vec<ClassMember>,
    pub src: (usize, usize),
}

#[derive(Debug)]
pub struct Script {
    pub body: Vec<Stmt>,
    pub strict: bool,
    pub is_module: bool,
}

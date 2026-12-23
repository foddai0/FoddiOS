//! Compiles the syntax tree to bytecode for [`crate::vm`].
//!
//! The machine is a stack machine. Every variable lives in a heap
//! environment (`Kind::Env`) so closures need no capture analysis: the
//! compiler resolves each name to (scopes up, slot), or to a property of the
//! global object when no scope declares it. Every function call creates one
//! environment; blocks that declare `let`, `const`, `class` or functions add
//! one more while they run. Values that must survive across statements
//! (iterators of `for ... of`, the value being returned through `finally`)
//! go to hidden slots of the function's environment, so statements leave
//! the stack as they found it and `break` needs no cleanup of it.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::ast::*;
use crate::str::JsStr;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Undef,
    Null,
    True,
    False,
    Int(i32),
    Const(u32),
    Pop,
    Dup,
    /// a b -> a b a b
    Dup2,
    /// a b -> b a
    Swap,
    /// a b c -> c a b
    Rot3,
    /// a b c d -> d a b c
    Rot4,
    GetVar(u32, u32),
    /// Stores the top of the stack and keeps it.
    SetVar(u32, u32),
    GetGlobal(u32),
    SetGlobal(u32),
    TypeofGlobal(u32),
    /// Declares a global `var` (undefined unless it exists).
    DeclGlobal(u32),
    DelGlobal(u32),
    GetProp(u32),
    /// obj -> obj value
    GetPropKeep(u32),
    /// obj value -> value
    SetProp(u32),
    GetElem,
    /// obj key -> obj value
    GetElemKeep,
    /// obj key value -> value
    SetElem,
    DelProp(u32),
    DelElem,
    /// obj key value -> obj (an enumerable data property)
    DefineField,
    /// obj key fn -> obj, with the kind: 0 method, 1 getter, 2 setter;
    /// the function's home object becomes obj.
    DefineMethod(u8, bool),
    /// obj src -> obj (object spread)
    CopyProps,
    /// src k1..kn -> new object without those keys (object rest)
    CopyRest(u32),
    NewObject,
    NewArray(u32),
    /// arr v -> arr
    ArrayPush,
    /// arr iterable -> arr
    ArraySpread,
    ArrayHole,
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    ToNumeric,
    Inc,
    Dec,
    Bin(BinOp),
    Jump(u32),
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    JumpIfFalseKeep(u32),
    JumpIfTrueKeep(u32),
    /// Keeps the value; jumps unless it is null or undefined.
    JumpIfNotNullishKeep(u32),
    /// Keeps the value; jumps unless it is undefined (defaults).
    JumpIfNotUndef(u32),
    /// If the top is null or undefined: replace it with undefined and jump.
    Optional(u32),
    /// The same, testing the top but dropping two values (`o.m?.()`).
    Optional2(u32),
    /// f this a1..an -> result
    Call(u32),
    /// f this args-array -> result
    CallSpread,
    /// f a1..an -> object
    New(u32),
    NewSpread,
    SuperCall(u32),
    SuperCallSpread,
    Return,
    Throw,
    /// Throws a TypeError (0), ReferenceError (1) or SyntaxError (2).
    ThrowError(u8, u32),
    TryStart(u32),
    TryEnd,
    Closure(u32),
    /// heritage -> ctor proto; (constructor code, has heritage)
    MakeClass(u32, bool),
    /// ctor proto key fn -> ctor proto; (kind as DefineMethod, static)
    ClassMethod(u8, bool),
    /// ctor proto fn -> ctor proto: the instance field initializer
    ClassFields,
    /// ctor proto fn -> ctor proto: runs fn with this = ctor
    ClassStatic,
    This,
    Callee,
    NewTarget,
    /// fn -> the object its `super` refers to
    SuperBase,
    /// this base key -> value
    GetSuper,
    /// this base key value -> value
    SetSuper,
    GetIterator,
    GetAsyncIterator,
    /// iter -> value, or jumps when done
    IterStep(u32),
    /// iter -> value (undefined when done)
    IterStepOrUndef,
    /// iter -> array of the rest
    IterRest,
    /// iter -> (closes it: calls `return`)
    IterClose,
    /// obj -> keys iterator
    ForIn,
    Yield,
    /// Suspends after the prologue of a generator.
    GenStart,
    Await,
    /// For `yield*` in async generators and `for await`: awaits only there.
    AwaitIfAsyncGen,
    /// Pops an iterator, pushes the raw result of its `next()`.
    IterNextRaw,
    /// Pops an iterator result: jumps when done, else pushes its value.
    IterResult(u32),
    Template(u32),
    RegExp(u32, u32),
    ToKey,
    ToStr,
    Arguments,
    Arg(u32),
    RestArgs(u32),
    PushEnv(u32),
    PopEnv,
    CopyEnv,
    NewSymbol(u32),
    /// obj sym -> value (TypeError when missing)
    PrivateGet,
    /// obj sym value -> value
    PrivateSet,
    /// obj sym value -> obj
    PrivateDefine,
    /// sym obj -> bool
    PrivateIn,
    /// obj -> obj, TypeError when null or undefined
    RequireObject,
    GlobalThis,
    ImportMeta,
    DynImport,
    /// A module's import binding: (module request const, name const).
    Nop,
    Debugger,
}

#[derive(Debug, Clone)]
pub enum Const {
    Num(f64),
    Str(JsStr),
}

pub struct Code {
    pub ops: Vec<Op>,
    pub consts: Vec<Const>,
    pub codes: Vec<Rc<Code>>,
    pub templates: Vec<Rc<TemplateSite>>,
    pub name: JsStr,
    pub length: u32,
    pub env_size: u32,
    pub kind: FuncKind,
    pub is_async: bool,
    pub is_gen: bool,
    pub strict: bool,
    /// Source lines of instruction ranges: (first op, line).
    pub lines: Vec<(u32, u32)>,
    pub source: Option<(Rc<str>, usize, usize)>,
}

impl core::fmt::Debug for Code {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "Code({})", self.name)
    }
}

impl Code {
    pub fn is_arrow(&self) -> bool {
        self.kind == FuncKind::Arrow
    }

    /// Whether the function has the `this`, callee and `new.target` slots.
    pub fn has_this_slots(&self) -> bool {
        !matches!(self.kind, FuncKind::Arrow)
    }

    pub fn is_ctor(&self) -> bool {
        matches!(
            self.kind,
            FuncKind::Normal | FuncKind::ClassConstructor | FuncKind::DerivedConstructor
        ) && !self.is_async
            && !self.is_gen
    }
}

/// Slots 0..3 of every non-arrow function's environment.
pub const SLOT_THIS: u32 = 0;
pub const SLOT_CALLEE: u32 = 1;
pub const SLOT_NEW_TARGET: u32 = 2;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bind {
    Var,
    Let,
    Const,
    Hidden,
    /// A module's named import: the slot holds the namespace object of the
    /// module imported from; the index is in `Compiler::imports` (the
    /// imported name). Reads are live: `ns.name` every time.
    Import(u32),
}

struct Scope {
    names: Vec<(JsStr, u32, Bind)>,
    /// Has an environment at run time (function scopes always do).
    runtime: bool,
    /// The scope of a function body (slots are allocated here).
    function: bool,
    size: u32,
}

#[derive(Clone)]
enum TryEntry {
    /// A `try` whose handler is active, with its `finally` body if any.
    Try(Option<Rc<Vec<Stmt>>>, usize),
}

struct LoopCtx {
    labels: Vec<JsStr>,
    is_loop: bool,
    breaks: Vec<usize>,
    continues: Vec<usize>,
    break_depth: usize,
    continue_depth: usize,
    try_len: usize,
}

struct FnState {
    code: Code,
    scopes: Vec<Scope>,
    loops: Vec<LoopCtx>,
    tries: Vec<TryEntry>,
    /// Scopes with environments open right now (the function's own counts).
    depth: usize,
    is_script: bool,
    pending_labels: Vec<JsStr>,
}

pub struct Compiler {
    fns: Vec<FnState>,
    source: Rc<str>,
    line_starts: Vec<usize>,
    char_offsets: bool,
    /// Private names of the classes being compiled: name -> (fn level, depth marker).
    /// Jumps of the optional chains being compiled, to their end.
    chains: Vec<Vec<usize>>,
    /// The imported names of `Bind::Import` bindings.
    imports: Vec<JsStr>,
    /// The module being compiled, until its function body starts.
    module: Option<Rc<Vec<Stmt>>>,
}

/// What a module needs from and gives to other modules: the static part
/// of its record (ECMA-262 section 16.2.1.6).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ModuleInfo {
    /// Module specifiers, in source order, without repeats.
    pub requests: Vec<JsStr>,
    /// (specifier, imported name): what the module expects others to
    /// export (`*` is a namespace import).
    pub imports: Vec<(JsStr, JsStr)>,
    /// Names the module exports from its own bindings.
    pub local_exports: Vec<JsStr>,
    /// (exported name, specifier, imported name or `*`): re-exports.
    pub indirect_exports: Vec<(JsStr, JsStr, JsStr)>,
    /// `export * from` specifiers.
    pub star_exports: Vec<JsStr>,
}

/// The name of a module function's one parameter: the object through
/// which it reaches other modules (`ns`, `export`, `dynamic`, `meta`). The
/// `%` keeps it apart from every name a program can write.
const MODULE_PARAM: &str = "%module";

impl ModuleInfo {
    fn request(&mut self, spec: &JsStr) {
        if !self.requests.contains(spec) {
            self.requests.push(spec.clone());
        }
    }
}

/// The module's local exports as (exported name, local binding).
fn local_exports(body: &[Stmt]) -> Vec<(JsStr, JsStr)> {
    let mut out = Vec::new();
    for s in body {
        match s {
            Stmt::Export(Export::Decl(d)) => {
                let mut names = Vec::new();
                match &**d {
                    Stmt::Var(_, list) => {
                        for (p, _) in list {
                            pat_names(p, &mut |n| names.push(n.clone()));
                        }
                    }
                    Stmt::Func(f) => names.extend(f.name.clone()),
                    Stmt::Class(c) => names.extend(c.name.clone()),
                    _ => {}
                }
                out.extend(names.into_iter().map(|n| (n.clone(), n)));
            }
            Stmt::Export(Export::Default(d)) => {
                let local = match &**d {
                    Stmt::Func(f) => f.name.clone(),
                    Stmt::Class(c) => c.name.clone(),
                    _ => None,
                };
                out.push((JsStr::from("default"), local.unwrap_or_else(|| JsStr::from("default"))));
            }
            Stmt::Export(Export::Names(list, None)) => {
                out.extend(list.iter().map(|(local, exported)| (exported.clone(), local.clone())));
            }
            _ => {}
        }
    }
    out
}

/// Compiles a parsed module. The code, run as a script, gives an async
/// function of one argument (see `MODULE_PARAM`) that evaluates the
/// module; the embedding program links modules through that argument.
pub fn compile_module(s: &Script, source: &str) -> R<(Rc<Code>, ModuleInfo)> {
    let mut info = ModuleInfo::default();
    for st in &s.body {
        match st {
            Stmt::Import(i) => {
                info.request(&i.from);
                for (imported, _) in &i.names {
                    let name = imported.clone().unwrap_or_else(|| JsStr::from("*"));
                    info.imports.push((i.from.clone(), name));
                }
            }
            Stmt::Export(Export::Names(list, Some(from))) => {
                info.request(from);
                for (imported, exported) in list {
                    info.indirect_exports.push((exported.clone(), from.clone(), imported.clone()));
                }
            }
            Stmt::Export(Export::All(ns, from)) => {
                info.request(from);
                match ns {
                    Some(n) => {
                        info.indirect_exports.push((n.clone(), from.clone(), JsStr::from("*")))
                    }
                    None => info.star_exports.push(from.clone()),
                }
            }
            _ => {}
        }
    }
    info.local_exports = local_exports(&s.body).into_iter().map(|(e, _)| e).collect();
    let f = Func {
        name: None,
        params: vec![Pat::Ident(JsStr::from(MODULE_PARAM))],
        rest: None,
        body: s.body.clone(),
        expr_body: None,
        kind: FuncKind::Normal,
        is_async: true,
        is_gen: false,
        strict: true,
        simple_params: true,
        uses_arguments: false,
        src: (0, source.len()),
        is_expr: true,
    };
    let wrapper = Script {
        body: vec![Stmt::Expr(Expr::Function(Rc::new(f)))],
        strict: true,
        is_module: false,
    };
    let code = compile(&wrapper, source, Some(Rc::new(s.body.clone())))?;
    Ok((code, info))
}

type R<T> = Result<T, String>;

/// Compiles a parsed script (or the body of `new Function` / indirect eval).
pub fn compile_script(s: &Script, source: &str) -> R<Rc<Code>> {
    compile(s, source, None)
}

fn compile(s: &Script, source: &str, module: Option<Rc<Vec<Stmt>>>) -> R<Rc<Code>> {
    let mut c = Compiler {
        fns: Vec::new(),
        source: Rc::from(source),
        line_starts: Vec::new(),
        char_offsets: true,
        chains: Vec::new(),
        imports: Vec::new(),
        module,
    };
    let _ = c.char_offsets;
    c.line_starts.push(0);
    for (i, ch) in source.chars().enumerate() {
        if ch == '\n' {
            c.line_starts.push(i + 1);
        }
    }
    c.fns.push(FnState {
        code: new_code(JsStr::from(""), FuncKind::Normal, s.strict),
        scopes: vec![Scope { names: Vec::new(), runtime: true, function: true, size: 0 }],
        loops: Vec::new(),
        tries: Vec::new(),
        depth: 1,
        is_script: true,
        pending_labels: Vec::new(),
    });
    // Script declarations become properties of the global object.
    let mut vars = Vec::new();
    for st in &s.body {
        collect_vars(st, &mut vars, true);
    }
    for v in vars {
        let k = c.str_const(&v);
        c.emit(Op::DeclGlobal(k));
    }
    c.hoist_functions(&s.body, true)?;
    // The script's completion value lives in a hidden slot.
    let result = c.hidden();
    c.emit(Op::Undef);
    c.set_slot(result);
    for st in &s.body {
        if let Stmt::Expr(e) = st {
            c.expr(e)?;
            c.set_slot(result);
        } else {
            c.stmt(st)?;
        }
    }
    c.get_slot(result);
    c.emit(Op::Return);
    let f = c.fns.pop().ok_or("compiler state")?;
    let mut code = f.code;
    code.env_size = f.scopes[0].size;
    Ok(Rc::new(code))
}

fn new_code(name: JsStr, kind: FuncKind, strict: bool) -> Code {
    Code {
        ops: Vec::new(),
        consts: Vec::new(),
        codes: Vec::new(),
        templates: Vec::new(),
        name,
        length: 0,
        env_size: 0,
        kind,
        is_async: false,
        is_gen: false,
        strict,
        lines: Vec::new(),
        source: None,
    }
}

/// `var` names and (at the top level) function names declared in a
/// statement, not looking into nested functions.
fn collect_vars(s: &Stmt, out: &mut Vec<JsStr>, top: bool) {
    let push = |out: &mut Vec<JsStr>, n: &JsStr| {
        if !out.contains(n) {
            out.push(n.clone());
        }
    };
    match s {
        Stmt::Var(VarKind::Var, d) => {
            for (p, _) in d {
                pat_names(p, &mut |n| push(out, n));
            }
        }
        Stmt::Var(_, d) if top => {
            for (p, _) in d {
                pat_names(p, &mut |n| push(out, n));
            }
        }
        Stmt::Class(c) if top => {
            if let Some(n) = &c.name {
                push(out, n);
            }
        }
        Stmt::Func(f) if top => {
            if let Some(n) = &f.name {
                push(out, n);
            }
        }
        Stmt::If(_, a, b) => {
            collect_vars(a, out, false);
            if let Some(b) = b {
                collect_vars(b, out, false);
            }
        }
        Stmt::Block(b) => b.iter().for_each(|s| collect_vars(s, out, false)),
        Stmt::For(init, _, _, body) => {
            if let Some(ForInit::Var(VarKind::Var, d)) = init {
                for (p, _) in d {
                    pat_names(p, &mut |n| push(out, n));
                }
            }
            collect_vars(body, out, false);
        }
        Stmt::ForIn(h, _, body) | Stmt::ForOf(h, _, body, _) => {
            if let ForHead::Var(VarKind::Var, p) = h {
                pat_names(p, &mut |n| push(out, n));
            }
            collect_vars(body, out, false);
        }
        Stmt::While(_, b) | Stmt::DoWhile(b, _) | Stmt::Labeled(_, b) => {
            collect_vars(b, out, false)
        }
        Stmt::Try(b, h, f) => {
            b.iter().for_each(|s| collect_vars(s, out, false));
            if let Some((_, hb)) = h {
                hb.iter().for_each(|s| collect_vars(s, out, false));
            }
            if let Some(f) = f {
                f.iter().for_each(|s| collect_vars(s, out, false));
            }
        }
        Stmt::Switch(_, cases) => {
            for (_, b) in cases {
                b.iter().for_each(|s| collect_vars(s, out, false));
            }
        }
        Stmt::Export(Export::Decl(d)) => collect_vars(d, out, top),
        _ => {}
    }
}

/// Function declarations nested in blocks (Annex B: they also get a `var`).
fn collect_block_functions(s: &Stmt, out: &mut Vec<JsStr>) {
    match s {
        Stmt::Block(b) => {
            for st in b {
                if let Stmt::Func(f) = st {
                    if let Some(n) = &f.name
                        && !out.contains(n)
                    {
                        out.push(n.clone());
                    }
                } else {
                    collect_block_functions(st, out);
                }
            }
        }
        Stmt::If(_, a, b) => {
            collect_block_functions(a, out);
            if let Some(b) = b {
                collect_block_functions(b, out);
            }
        }
        Stmt::For(_, _, _, b)
        | Stmt::ForIn(_, _, b)
        | Stmt::ForOf(_, _, b, _)
        | Stmt::While(_, b)
        | Stmt::DoWhile(b, _)
        | Stmt::Labeled(_, b) => collect_block_functions(b, out),
        Stmt::Try(b, h, f) => {
            collect_block_functions(&Stmt::Block(b.clone()), out);
            if let Some((_, hb)) = h {
                collect_block_functions(&Stmt::Block(hb.clone()), out);
            }
            if let Some(f) = f {
                collect_block_functions(&Stmt::Block(f.clone()), out);
            }
        }
        Stmt::Switch(_, cases) => {
            for (_, b) in cases {
                collect_block_functions(&Stmt::Block(b.clone()), out);
            }
        }
        _ => {}
    }
}

pub fn pat_names(p: &Pat, f: &mut dyn FnMut(&JsStr)) {
    match p {
        Pat::Ident(n) => f(n),
        Pat::Expr(_) => {}
        Pat::Array(items, rest) => {
            for p in items.iter().flatten() {
                pat_names(p, f);
            }
            if let Some(r) = rest {
                pat_names(r, f);
            }
        }
        Pat::Object(props, rest) => {
            for (_, p) in props {
                pat_names(p, f);
            }
            if let Some(r) = rest {
                pat_names(r, f);
            }
        }
        Pat::Default(p, _) => pat_names(p, f),
    }
}

/// Lexical declarations directly in a list of statements.
fn lexical_names(body: &[Stmt]) -> Vec<(JsStr, Bind)> {
    let mut out = Vec::new();
    for s in body {
        let s = if let Stmt::Export(Export::Decl(d)) = s { &**d } else { s };
        match s {
            Stmt::Var(VarKind::Let, d) => {
                for (p, _) in d {
                    pat_names(p, &mut |n| out.push((n.clone(), Bind::Let)));
                }
            }
            Stmt::Var(VarKind::Const, d) => {
                for (p, _) in d {
                    pat_names(p, &mut |n| out.push((n.clone(), Bind::Const)));
                }
            }
            Stmt::Class(c) => {
                if let Some(n) = &c.name {
                    out.push((n.clone(), Bind::Let));
                }
            }
            Stmt::Func(f) => {
                if let Some(n) = &f.name {
                    out.push((n.clone(), Bind::Let));
                }
            }
            _ => {}
        }
    }
    out
}

enum Target {
    Local(u32, u32, Bind),
    Global(u32),
}

impl Compiler {
    fn f(&mut self) -> &mut FnState {
        self.fns.last_mut().expect("compiler state")
    }

    fn emit(&mut self, op: Op) -> usize {
        let ops = &mut self.f().code.ops;
        ops.push(op);
        ops.len() - 1
    }

    fn here(&mut self) -> u32 {
        self.f().code.ops.len() as u32
    }

    fn patch(&mut self, at: usize) {
        let to = self.here();
        let op = &mut self.f().code.ops[at];
        *op = match *op {
            Op::Jump(_) => Op::Jump(to),
            Op::JumpIfFalse(_) => Op::JumpIfFalse(to),
            Op::JumpIfTrue(_) => Op::JumpIfTrue(to),
            Op::JumpIfFalseKeep(_) => Op::JumpIfFalseKeep(to),
            Op::JumpIfTrueKeep(_) => Op::JumpIfTrueKeep(to),
            Op::JumpIfNotNullishKeep(_) => Op::JumpIfNotNullishKeep(to),
            Op::JumpIfNotUndef(_) => Op::JumpIfNotUndef(to),
            Op::Optional(_) => Op::Optional(to),
            Op::Optional2(_) => Op::Optional2(to),
            Op::TryStart(_) => Op::TryStart(to),
            Op::IterStep(_) => Op::IterStep(to),
            Op::IterResult(_) => Op::IterResult(to),
            other => other,
        };
    }

    fn str_const(&mut self, s: &JsStr) -> u32 {
        let consts = &mut self.f().code.consts;
        if let Some(i) = consts.iter().position(|c| matches!(c, Const::Str(x) if x == s)) {
            return i as u32;
        }
        consts.push(Const::Str(s.clone()));
        consts.len() as u32 - 1
    }

    fn num_const(&mut self, n: f64) -> u32 {
        let consts = &mut self.f().code.consts;
        consts.push(Const::Num(n));
        consts.len() as u32 - 1
    }

    fn push_str(&mut self, s: &JsStr) {
        let k = self.str_const(s);
        self.emit(Op::Const(k));
    }

    fn mark_line(&mut self, pos: usize) {
        let line = match self.line_starts.binary_search(&pos) {
            Ok(i) => i + 1,
            Err(i) => i,
        } as u32;
        let ip = self.here();
        let lines = &mut self.f().code.lines;
        if lines.last().map(|l| l.1) != Some(line) {
            lines.push((ip, line));
        }
    }

    // ---- scopes ----

    /// A new hidden slot in the function scope.
    fn hidden(&mut self) -> u32 {
        let f = self.f();
        let scope = f.scopes.iter_mut().rev().find(|s| s.function).expect("function scope");
        let slot = scope.size;
        scope.size += 1;
        scope.names.push((JsStr::from(""), slot, Bind::Hidden));
        slot
    }

    /// Hops from the current scope to the function scope.
    fn function_hops(&self) -> u32 {
        let f = self.fns.last().expect("compiler state");
        let mut hops = 0;
        for s in f.scopes.iter().rev() {
            if s.function {
                return hops;
            }
            if s.runtime {
                hops += 1;
            }
        }
        hops
    }

    fn get_slot(&mut self, slot: u32) {
        let h = self.function_hops();
        self.emit(Op::GetVar(h, slot));
    }

    fn set_slot(&mut self, slot: u32) {
        let h = self.function_hops();
        self.emit(Op::SetVar(h, slot));
        self.emit(Op::Pop);
    }

    fn declare(&mut self, name: &JsStr, bind: Bind) -> u32 {
        let scope = self.f().scopes.last_mut().expect("scope");
        if let Some((_, slot, b)) =
            scope.names.iter_mut().find(|(n, _, b)| n == name && *b != Bind::Hidden)
        {
            if bind != Bind::Var {
                *b = bind;
            }
            return *slot;
        }
        let slot = scope.size;
        scope.size += 1;
        scope.names.push((name.clone(), slot, bind));
        slot
    }

    fn declare_in_function(&mut self, name: &JsStr, bind: Bind) -> u32 {
        let f = self.f();
        let scope = f.scopes.iter_mut().rev().find(|s| s.function).expect("function scope");
        if let Some((_, slot, _)) =
            scope.names.iter().find(|(n, _, b)| n == name && *b != Bind::Hidden)
        {
            return *slot;
        }
        let slot = scope.size;
        scope.size += 1;
        scope.names.push((name.clone(), slot, bind));
        slot
    }

    fn resolve(&mut self, name: &JsStr) -> Target {
        let mut hops = 0;
        for f in self.fns.iter().rev() {
            for s in f.scopes.iter().rev() {
                if let Some((_, slot, b)) =
                    s.names.iter().rev().find(|(n, _, b)| n == name && *b != Bind::Hidden)
                {
                    // Top-level script declarations are globals.
                    if !(f.is_script && s.function) {
                        return Target::Local(hops, *slot, *b);
                    }
                }
                if s.runtime {
                    hops += 1;
                }
            }
        }
        Target::Global(self.str_const(name))
    }

    fn push_scope(&mut self, names: &[(JsStr, Bind)]) -> bool {
        let runtime = !names.is_empty();
        let mut s = Scope { names: Vec::new(), runtime, function: false, size: 0 };
        for (n, b) in names {
            if !s.names.iter().any(|(x, _, _)| x == n) {
                s.names.push((n.clone(), s.size, *b));
                s.size += 1;
            }
        }
        let at = if runtime { Some(self.emit(Op::PushEnv(0))) } else { None };
        let f = self.f();
        f.scopes.push(s);
        if runtime {
            f.depth += 1;
        }
        if let Some(at) = at {
            // Patched with the final size when the scope ends.
            self.f().code.ops[at] = Op::PushEnv(u32::MAX - at as u32);
        }
        runtime
    }

    fn pop_scope(&mut self) {
        let f = self.f();
        let s = f.scopes.pop().expect("scope");
        if s.runtime {
            f.depth -= 1;
            // Find the PushEnv placeholder for this scope and give it the size.
            let mut i = f.code.ops.len();
            while i > 0 {
                i -= 1;
                if let Op::PushEnv(m) = f.code.ops[i]
                    && m == u32::MAX - i as u32
                {
                    f.code.ops[i] = Op::PushEnv(s.size);
                    break;
                }
            }
            f.code.ops.push(Op::PopEnv);
        }
    }

    // ---- statements ----

    fn hoist_functions(&mut self, body: &[Stmt], top: bool) -> R<()> {
        for s in body {
            let s = match s {
                Stmt::Export(Export::Decl(d)) => &**d,
                Stmt::Export(Export::Default(d)) => &**d,
                _ => s,
            };
            if let Stmt::Func(f) = s {
                let idx = self.function(f)?;
                self.emit(Op::Closure(idx));
                let name = f.name.clone().unwrap_or_else(|| JsStr::from("default"));
                self.assign_name(&name, true)?;
                self.emit(Op::Pop);
                let _ = top;
            }
        }
        Ok(())
    }

    fn block(&mut self, body: &[Stmt]) -> R<()> {
        let names = lexical_names(body);
        let runtime = self.push_scope(&names);
        // Annex B: a function in a block is also a var of the function.
        let sloppy = !self.f().code.strict;
        self.hoist_functions(body, false)?;
        if sloppy {
            for s in body {
                if let Stmt::Func(f) = s
                    && let Some(n) = &f.name
                    && !f.is_async
                    && !f.is_gen
                {
                    self.annex_b_copy(n)?;
                }
            }
        }
        for s in body {
            self.stmt(s)?;
        }
        if runtime {
            self.pop_scope();
        } else {
            self.f().scopes.pop();
        }
        Ok(())
    }

    /// Copies a block function to the var of the same name outside it.
    fn annex_b_copy(&mut self, n: &JsStr) -> R<()> {
        // Read the block binding, write the function-level one.
        let t = self.resolve(n);
        match t {
            Target::Local(h, s, _) => {
                self.emit(Op::GetVar(h, s));
            }
            Target::Global(k) => {
                self.emit(Op::GetGlobal(k));
            }
        }
        let is_script = self.f().is_script;
        if is_script {
            let k = self.str_const(n);
            self.emit(Op::SetGlobal(k));
        } else {
            let slot = self.declare_in_function(n, Bind::Var);
            let h = self.function_hops();
            self.emit(Op::SetVar(h, slot));
        }
        self.emit(Op::Pop);
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> R<()> {
        match s {
            Stmt::Expr(e) => {
                self.expr(e)?;
                self.emit(Op::Pop);
            }
            Stmt::Var(kind, decls) => {
                for (p, init) in decls {
                    match init {
                        Some(e) => {
                            self.expr_named(e, p)?;
                            self.bind(p, Some(*kind))?;
                        }
                        None if *kind != VarKind::Var => {
                            self.emit(Op::Undef);
                            self.bind(p, Some(*kind))?;
                        }
                        None => {}
                    }
                }
            }
            Stmt::Func(_) => {} // hoisted
            Stmt::Class(c) => {
                self.class(c)?;
                let name = c.name.clone().unwrap_or_else(|| JsStr::from("default"));
                self.assign_name(&name, true)?;
                self.emit(Op::Pop);
            }
            Stmt::Return(e) => {
                match e {
                    Some(e) => self.expr(e)?,
                    None => {
                        self.emit(Op::Undef);
                    }
                }
                if self.fns.last().is_some_and(|f| f.code.is_async && f.code.is_gen) {
                    self.emit(Op::Await);
                }
                self.return_through_finally()?;
            }
            Stmt::If(c, a, b) => {
                self.expr(c)?;
                let j = self.emit(Op::JumpIfFalse(0));
                self.stmt(a)?;
                if let Some(b) = b {
                    let end = self.emit(Op::Jump(0));
                    self.patch(j);
                    self.stmt(b)?;
                    self.patch(end);
                } else {
                    self.patch(j);
                }
            }
            Stmt::Block(b) => self.block(b)?,
            Stmt::For(init, test, update, body) => self.for_stmt(init, test, update, body)?,
            Stmt::ForIn(h, o, body) => self.for_in_of(h, o, body, false, false)?,
            Stmt::ForOf(h, o, body, aw) => self.for_in_of(h, o, body, true, *aw)?,
            Stmt::While(c, body) => {
                let labels = self.take_labels();
                let top = self.here();
                self.expr(c)?;
                let exit = self.emit(Op::JumpIfFalse(0));
                self.push_loop(labels, true);
                self.stmt(body)?;
                let l = self.pop_loop();
                for j in l.continues {
                    self.patch_to(j, top);
                }
                self.emit(Op::Jump(top));
                self.patch(exit);
                for j in l.breaks {
                    self.patch(j);
                }
            }
            Stmt::DoWhile(body, c) => {
                let labels = self.take_labels();
                let top = self.here();
                self.push_loop(labels, true);
                self.stmt(body)?;
                let l = self.pop_loop();
                for j in l.continues {
                    self.patch(j);
                }
                self.expr(c)?;
                self.emit(Op::JumpIfTrue(top));
                for j in l.breaks {
                    self.patch(j);
                }
            }
            Stmt::Break(label) => self.jump_out(label.as_ref(), false)?,
            Stmt::Continue(label) => self.jump_out(label.as_ref(), true)?,
            Stmt::Throw(e) => {
                self.expr(e)?;
                self.emit(Op::Throw);
            }
            Stmt::Try(b, h, f) => self.try_stmt(b, h, f)?,
            Stmt::Switch(d, cases) => self.switch(d, cases)?,
            Stmt::Labeled(l, body) => {
                self.f().pending_labels.push(l.clone());
                match &**body {
                    Stmt::For(..)
                    | Stmt::ForIn(..)
                    | Stmt::ForOf(..)
                    | Stmt::While(..)
                    | Stmt::DoWhile(..)
                    | Stmt::Labeled(..) => self.stmt(body)?,
                    other => {
                        let labels = self.take_labels();
                        self.push_loop(labels, false);
                        self.stmt(other)?;
                        let l = self.pop_loop();
                        for j in l.breaks {
                            self.patch(j);
                        }
                    }
                }
            }
            Stmt::Empty | Stmt::Debugger => {}
            Stmt::Line(pos) => self.mark_line(*pos as usize),
            Stmt::Import(_) | Stmt::Export(Export::Names(..) | Export::All(..))
                if self.in_module() => {}
            Stmt::Export(Export::Decl(d)) if self.in_module() => self.stmt(d)?,
            Stmt::Export(Export::Default(d)) if self.in_module() => match &**d {
                Stmt::Expr(e) => {
                    let name = JsStr::from("default");
                    self.expr_with_name(e, &name)?;
                    self.assign_name(&name, true)?;
                    self.emit(Op::Pop);
                }
                other => self.stmt(other)?,
            },
            Stmt::Import(_) | Stmt::Export(_) => {
                return Err("import and export may only appear at the top level of a module".into());
            }
        }
        Ok(())
    }

    fn patch_to(&mut self, at: usize, to: u32) {
        if let Op::Jump(_) = self.f().code.ops[at] {
            self.f().code.ops[at] = Op::Jump(to);
        }
    }

    fn take_labels(&mut self) -> Vec<JsStr> {
        core::mem::take(&mut self.f().pending_labels)
    }

    fn push_loop(&mut self, labels: Vec<JsStr>, is_loop: bool) {
        let f = self.f();
        let (depth, try_len) = (f.depth, f.tries.len());
        f.loops.push(LoopCtx {
            labels,
            is_loop,
            breaks: Vec::new(),
            continues: Vec::new(),
            break_depth: depth,
            continue_depth: depth,
            try_len,
        });
    }

    fn pop_loop(&mut self) -> LoopCtx {
        self.f().loops.pop().expect("loop")
    }

    /// Leaves try blocks and scopes down to `try_len` and `depth`, running
    /// the `finally` bodies on the way.
    fn unwind_to(&mut self, try_len: usize, depth: usize) -> R<()> {
        let tries = self.f().tries.clone();
        let real_depth = self.f().depth;
        let mut cur = real_depth;
        for i in (try_len..tries.len()).rev() {
            let TryEntry::Try(fin, d) = &tries[i];
            for _ in *d..cur {
                self.emit(Op::PopEnv);
            }
            cur = *d;
            self.emit(Op::TryEnd);
            if let Some(fin) = fin {
                // The finally body runs in the scope of its try statement.
                let saved = core::mem::replace(&mut self.f().tries, tries[..i].to_vec());
                let removed = self.trim_scopes_to(*d);
                self.f().depth = *d;
                let r = self.block(fin);
                self.f().depth = real_depth;
                self.restore_scopes(removed);
                self.f().tries = saved;
                r?;
            }
        }
        for _ in depth..cur {
            self.emit(Op::PopEnv);
        }
        Ok(())
    }

    /// Temporarily removes the scopes above runtime depth `depth`.
    fn trim_scopes_to(&mut self, depth: usize) -> Vec<Scope> {
        let f = self.f();
        let mut count = 0;
        let mut cut = f.scopes.len();
        for (i, s) in f.scopes.iter().enumerate() {
            if s.runtime {
                count += 1;
                if count == depth {
                    cut = i + 1;
                    break;
                }
            }
        }

        f.scopes.split_off(cut)
    }

    fn restore_scopes(&mut self, scopes: Vec<Scope>) {
        self.f().scopes.extend(scopes);
    }

    fn jump_out(&mut self, label: Option<&JsStr>, is_continue: bool) -> R<()> {
        let f = self.fns.last().expect("compiler state");
        let idx = f
            .loops
            .iter()
            .rposition(|l| match label {
                Some(n) => l.labels.contains(n) && (!is_continue || l.is_loop),
                None => l.is_loop || (!is_continue && l.labels.iter().any(|n| n.is_empty())),
            })
            .ok_or_else(|| {
                String::from(if is_continue {
                    "'continue' outside a loop"
                } else {
                    "'break' outside a loop or switch"
                })
            })?;
        let (try_len, depth) = {
            let l = &f.loops[idx];
            (l.try_len, if is_continue { l.continue_depth } else { l.break_depth })
        };
        self.unwind_to(try_len, depth)?;
        let j = self.emit(Op::Jump(0));
        let l = &mut self.f().loops[idx];
        if is_continue {
            l.continues.push(j)
        } else {
            l.breaks.push(j)
        }
        Ok(())
    }

    fn return_through_finally(&mut self) -> R<()> {
        let has_finally = self.f().tries.iter().any(|TryEntry::Try(f, _)| f.is_some());
        if !has_finally {
            self.emit(Op::Return);
            return Ok(());
        }
        let tmp = self.hidden();
        self.set_slot(tmp);
        self.unwind_to(0, 1)?;
        let h = 0;
        let _ = h;
        // Back at the function scope: read the slot directly.
        let f = self.f();
        let saved = f.scopes.len();
        let _ = saved;
        self.emit(Op::GetVar(0, tmp));
        self.emit(Op::Return);
        Ok(())
    }

    fn for_stmt(
        &mut self,
        init: &Option<ForInit>,
        test: &Option<Expr>,
        update: &Option<Expr>,
        body: &Stmt,
    ) -> R<()> {
        let labels = self.take_labels();
        let mut lexical = Vec::new();
        if let Some(ForInit::Var(k @ (VarKind::Let | VarKind::Const), d)) = init {
            for (p, _) in d {
                pat_names(p, &mut |n| {
                    lexical.push((
                        n.clone(),
                        if *k == VarKind::Const { Bind::Const } else { Bind::Let },
                    ))
                });
            }
        }
        let outer_depth = self.f().depth;
        let runtime = self.push_scope(&lexical);
        match init {
            Some(ForInit::Var(k, d)) => self.stmt(&Stmt::Var(*k, d.clone()))?,
            Some(ForInit::Expr(e)) => {
                self.expr(e)?;
                self.emit(Op::Pop);
            }
            None => {}
        }
        let top = self.here();
        let exit = match test {
            Some(t) => {
                self.expr(t)?;
                Some(self.emit(Op::JumpIfFalse(0)))
            }
            None => None,
        };
        self.push_loop(labels, true);
        self.f().loops.last_mut().expect("loop").break_depth = outer_depth;
        self.stmt(body)?;
        let l = self.pop_loop();
        for j in l.continues {
            self.patch(j);
        }
        if runtime {
            self.emit(Op::CopyEnv);
        }
        if let Some(u) = update {
            self.expr(u)?;
            self.emit(Op::Pop);
        }
        self.emit(Op::Jump(top));
        if let Some(e) = exit {
            self.patch(e);
        }
        if runtime {
            self.pop_scope();
        } else {
            self.f().scopes.pop();
        }
        for j in l.breaks {
            self.patch(j);
        }
        Ok(())
    }

    fn for_in_of(
        &mut self,
        head: &ForHead,
        obj: &Expr,
        body: &Stmt,
        of: bool,
        is_await: bool,
    ) -> R<()> {
        let labels = self.take_labels();
        let iter = self.hidden();
        // The object is evaluated with the loop's let names in scope (TDZ).
        self.expr(obj)?;
        if of {
            self.emit(if is_await { Op::GetAsyncIterator } else { Op::GetIterator });
        } else {
            self.emit(Op::ForIn);
        }
        self.set_slot(iter);
        let depth = self.f().depth;
        let top = self.here();
        self.get_slot(iter);
        let exit = if is_await {
            self.emit(Op::IterNextRaw);
            self.emit(Op::Await);
            let x = self.emit(Op::IterResult(0));
            self.emit(Op::Await);
            x
        } else {
            self.emit(Op::IterStep(0))
        };
        let mut lexical = Vec::new();
        let kind = match head {
            ForHead::Var(k, p) => {
                if *k != VarKind::Var {
                    pat_names(p, &mut |n| {
                        lexical.push((
                            n.clone(),
                            if *k == VarKind::Const { Bind::Const } else { Bind::Let },
                        ))
                    });
                }
                Some(*k)
            }
            ForHead::Pat(_) => None,
        };
        let runtime = self.push_scope(&lexical);
        match head {
            ForHead::Var(_, p) | ForHead::Pat(p) => self.bind(p, kind)?,
        }
        self.push_loop(labels, true);
        {
            let l = self.f().loops.last_mut().expect("loop");
            l.break_depth = depth;
            l.continue_depth = depth;
        }
        self.stmt(body)?;
        let l = self.pop_loop();
        if runtime {
            self.pop_scope();
        } else {
            self.f().scopes.pop();
        }
        for j in l.continues {
            self.patch_to(j, top);
        }
        self.emit(Op::Jump(top));
        self.patch(exit);
        let brk = self.here();
        for j in &l.breaks {
            let _ = brk;
            self.patch(*j);
        }
        if of && !l.breaks.is_empty() {
            // A break closes the iterator; the normal end has none to close.
            let skip = self.emit(Op::Jump(0));
            for j in l.breaks {
                self.patch_to(j, self.here_after_jump(skip));
            }
            self.get_slot(iter);
            self.emit(Op::IterClose);
            self.patch(skip);
        }
        Ok(())
    }

    fn here_after_jump(&self, skip: usize) -> u32 {
        skip as u32 + 1
    }

    fn try_stmt(
        &mut self,
        block: &[Stmt],
        handler: &Option<(Option<Pat>, Vec<Stmt>)>,
        fin: &Option<Vec<Stmt>>,
    ) -> R<()> {
        let fin_rc = fin.as_ref().map(|f| Rc::new(f.clone()));
        let depth = self.f().depth;
        // Outer handler: runs finally when anything inside throws.
        let outer = if fin.is_some() {
            let at = self.emit(Op::TryStart(0));
            self.f().tries.push(TryEntry::Try(fin_rc.clone(), depth));
            Some(at)
        } else {
            None
        };
        if let Some((param, body)) = handler {
            let at = self.emit(Op::TryStart(0));
            self.f().tries.push(TryEntry::Try(None, depth));
            self.block(block)?;
            self.f().tries.pop();
            self.emit(Op::TryEnd);
            let done = self.emit(Op::Jump(0));
            self.patch(at);
            // The exception is on the stack.
            let mut names = Vec::new();
            if let Some(p) = param {
                pat_names(p, &mut |n| names.push((n.clone(), Bind::Let)));
            }
            let runtime = self.push_scope(&names);
            match param {
                Some(p) => self.bind(p, Some(VarKind::Let))?,
                None => {
                    self.emit(Op::Pop);
                }
            }
            self.block(body)?;
            if runtime {
                self.pop_scope();
            } else {
                self.f().scopes.pop();
            }
            self.patch(done);
        } else {
            self.block(block)?;
        }
        if let (Some(at), Some(fin)) = (outer, fin) {
            self.f().tries.pop();
            self.emit(Op::TryEnd);
            self.block(fin)?;
            let end = self.emit(Op::Jump(0));
            self.patch(at);
            let tmp = self.hidden();
            self.set_slot(tmp);
            self.block(fin)?;
            self.get_slot(tmp);
            self.emit(Op::Throw);
            self.patch(end);
        }
        Ok(())
    }

    fn switch(&mut self, d: &Expr, cases: &[(Option<Expr>, Vec<Stmt>)]) -> R<()> {
        let labels = self.take_labels();
        let tmp = self.hidden();
        self.expr(d)?;
        self.set_slot(tmp);
        let all: Vec<Stmt> = cases.iter().flat_map(|(_, b)| b.iter().cloned()).collect();
        let names = lexical_names(&all);
        let runtime = self.push_scope(&names);
        self.hoist_functions(&all, false)?;
        let mut jumps = Vec::new();
        for (test, _) in cases {
            if let Some(t) = test {
                self.get_slot(tmp);
                self.expr(t)?;
                self.emit(Op::Bin(BinOp::StrictEq));
                jumps.push(Some(self.emit(Op::JumpIfTrue(0))));
            } else {
                jumps.push(None);
            }
        }
        let to_default = self.emit(Op::Jump(0));
        self.push_loop(labels, false);
        self.f().loops.last_mut().expect("loop").labels.push(JsStr::from(""));
        let mut default_at = None;
        for (i, (test, body)) in cases.iter().enumerate() {
            match jumps[i] {
                Some(j) => self.patch(j),
                None => default_at = Some(self.here()),
            }
            let _ = test;
            for s in body {
                self.stmt(s)?;
            }
        }
        let mut l = self.pop_loop();
        l.labels.pop();
        match default_at {
            Some(at) => self.patch_to(to_default, at),
            None => self.patch(to_default),
        }
        if runtime {
            self.pop_scope();
        } else {
            self.f().scopes.pop();
        }
        for j in l.breaks {
            self.patch(j);
        }
        Ok(())
    }

    // ---- bindings ----

    /// Stores the top of the stack in a name (keeps it).
    fn assign_name(&mut self, name: &JsStr, init: bool) -> R<()> {
        match self.resolve(name) {
            Target::Local(h, s, b) => {
                if (b == Bind::Const || matches!(b, Bind::Import(_))) && !init {
                    let k = self.str_const(&JsStr::from(
                        format!("Assignment to constant variable '{}'.", name).as_str(),
                    ));
                    self.emit(Op::ThrowError(0, k));
                } else {
                    self.emit(Op::SetVar(h, s));
                }
            }
            Target::Global(k) => {
                self.emit(Op::SetGlobal(k));
            }
        }
        Ok(())
    }

    /// Binds the value on top of the stack to a pattern, consuming it.
    /// `kind` is the declaration kind, or None for plain assignment.
    fn bind(&mut self, p: &Pat, kind: Option<VarKind>) -> R<()> {
        match p {
            Pat::Ident(n) => {
                self.assign_name(n, kind.is_some())?;
                self.emit(Op::Pop);
            }
            Pat::Expr(e) => match &**e {
                Expr::Member(o, name, _) => {
                    self.expr(o)?;
                    self.emit(Op::Swap);
                    let k = self.str_const(name);
                    self.emit(Op::SetProp(k));
                    self.emit(Op::Pop);
                }
                Expr::Index(o, i, _) => {
                    self.expr(o)?;
                    self.emit(Op::Swap);
                    self.expr(i)?;
                    self.emit(Op::Swap);
                    self.emit(Op::SetElem);
                    self.emit(Op::Pop);
                }
                Expr::PrivateMember(o, name, _) => {
                    self.expr(o)?;
                    self.emit(Op::Swap);
                    self.private_key(name)?;
                    self.emit(Op::Swap);
                    self.emit(Op::PrivateSet);
                    self.emit(Op::Pop);
                }
                Expr::SuperMember(name) => {
                    self.emit(Op::This);
                    self.emit(Op::Swap);
                    self.super_base()?;
                    self.emit(Op::Swap);
                    self.push_str(name);
                    self.emit(Op::Swap);
                    self.emit(Op::SetSuper);
                    self.emit(Op::Pop);
                }
                _ => return Err("invalid assignment target".into()),
            },
            Pat::Default(inner, d) => {
                let j = self.emit(Op::JumpIfNotUndef(0));
                self.emit(Op::Pop);
                self.expr_named(d, inner)?;
                self.patch(j);
                self.bind(inner, kind)?;
            }
            Pat::Array(items, rest) => {
                let it = self.hidden();
                self.emit(Op::GetIterator);
                self.set_slot(it);
                for item in items {
                    self.get_slot(it);
                    self.emit(Op::IterStepOrUndef);
                    match item {
                        Some(p) => self.bind(p, kind)?,
                        None => {
                            self.emit(Op::Pop);
                        }
                    }
                }
                if let Some(r) = rest {
                    self.get_slot(it);
                    self.emit(Op::IterRest);
                    self.bind(r, kind)?;
                }
            }
            Pat::Object(props, rest) => {
                self.emit(Op::RequireObject);
                let mut keys = Vec::new();
                for (key, p) in props {
                    self.emit(Op::Dup);
                    match key {
                        PropName::Name(n) => {
                            let k = self.str_const(n);
                            self.emit(Op::GetProp(k));
                            keys.push(Err(n.clone()));
                        }
                        PropName::Computed(e) => {
                            self.expr(e)?;
                            self.emit(Op::ToKey);
                            if rest.is_some() {
                                let t = self.hidden();
                                self.emit(Op::Dup);
                                self.set_slot(t);
                                keys.push(Ok(t));
                            }
                            self.emit(Op::GetElem);
                        }
                        PropName::Private(_) => return Err("invalid pattern".into()),
                    }
                    self.bind(p, kind)?;
                }
                if let Some(r) = rest {
                    let n = keys.len() as u32;
                    self.emit(Op::Dup);
                    for k in keys {
                        match k {
                            Err(s) => self.push_str(&s),
                            Ok(slot) => self.get_slot(slot),
                        }
                    }
                    self.emit(Op::CopyRest(n));
                    self.bind(r, kind)?;
                }
                self.emit(Op::Pop);
            }
        }
        Ok(())
    }

    // ---- expressions ----

    /// An expression whose value is bound to `p`: anonymous functions and
    /// classes take the name.
    fn expr_named(&mut self, e: &Expr, p: &Pat) -> R<()> {
        if let Pat::Ident(n) = p {
            return self.expr_with_name(e, n);
        }
        self.expr(e)
    }

    fn expr_with_name(&mut self, e: &Expr, n: &JsStr) -> R<()> {
        match e {
            Expr::Function(f) if f.name.is_none() => {
                let idx = self.function_named(f, Some(n.clone()))?;
                self.emit(Op::Closure(idx));
                Ok(())
            }
            Expr::Class(c) if c.name.is_none() => self.class_named(c, Some(n.clone())),
            _ => self.expr(e),
        }
    }

    pub fn expr(&mut self, e: &Expr) -> R<()> {
        match e {
            Expr::Num(n) => {
                if *n == (*n as i32) as f64 && !(*n == 0.0 && n.is_sign_negative()) {
                    self.emit(Op::Int(*n as i32));
                } else {
                    let k = self.num_const(*n);
                    self.emit(Op::Const(k));
                }
            }
            Expr::BigInt(s) => {
                // BigInt is approximated by Number for now.
                let v = crate::number::from_string(&s.to_rust());
                let k = self.num_const(v);
                self.emit(Op::Const(k));
            }
            Expr::Str(s) => self.push_str(s),
            Expr::Template(quasis, exprs) => {
                self.push_str(&quasis[0]);
                for (i, e) in exprs.iter().enumerate() {
                    self.expr(e)?;
                    self.emit(Op::ToStr);
                    self.emit(Op::Bin(BinOp::Add));
                    if !quasis[i + 1].is_empty() {
                        self.push_str(&quasis[i + 1]);
                        self.emit(Op::Bin(BinOp::Add));
                    }
                }
            }
            Expr::Tagged(tag, site, exprs) => {
                self.callee_and_this(tag)?;
                let t = &mut self.f().code.templates;
                t.push(site.clone());
                let idx = t.len() as u32 - 1;
                self.emit(Op::Template(idx));
                for e in exprs {
                    self.expr(e)?;
                }
                self.emit(Op::Call(exprs.len() as u32 + 1));
            }
            Expr::Regex(p, f) => {
                let a = self.str_const(p);
                let b = self.str_const(f);
                self.emit(Op::RegExp(a, b));
            }
            Expr::Bool(true) => {
                self.emit(Op::True);
            }
            Expr::Bool(false) => {
                self.emit(Op::False);
            }
            Expr::Null => {
                self.emit(Op::Null);
            }
            Expr::Ident(n) => {
                if n.eq_str("undefined") && matches!(self.resolve(n), Target::Global(_)) {
                    self.emit(Op::Undef);
                } else {
                    match self.resolve(n) {
                        Target::Local(h, s, Bind::Import(i)) => {
                            self.emit(Op::GetVar(h, s));
                            let name = self.imports[i as usize].clone();
                            let k = self.str_const(&name);
                            self.emit(Op::GetProp(k));
                        }
                        Target::Local(h, s, _) => {
                            self.emit(Op::GetVar(h, s));
                        }
                        Target::Global(k) => {
                            self.emit(Op::GetGlobal(k));
                        }
                    }
                }
            }
            Expr::This => self.this()?,
            Expr::Array(items) => {
                self.emit(Op::NewArray(0));
                for it in items {
                    match it {
                        ArrayItem::Hole => {
                            self.emit(Op::ArrayHole);
                        }
                        ArrayItem::Item(e) => {
                            self.expr(e)?;
                            self.emit(Op::ArrayPush);
                        }
                        ArrayItem::Spread(e) => {
                            self.expr(e)?;
                            self.emit(Op::ArraySpread);
                        }
                    }
                }
            }
            Expr::Object(props) => self.object(props)?,
            Expr::Function(f) => {
                let idx = self.function(f)?;
                self.emit(Op::Closure(idx));
            }
            Expr::Class(c) => self.class(c)?,
            Expr::Unary(op, a) => self.unary(*op, a)?,
            Expr::Update(inc, prefix, t) => self.update(*inc, *prefix, t)?,
            Expr::Binary(op, a, b) => {
                self.expr(a)?;
                self.expr(b)?;
                self.emit(Op::Bin(*op));
            }
            Expr::Logical(op, a, b) => {
                self.expr(a)?;
                let j = match op {
                    LogicOp::And => self.emit(Op::JumpIfFalseKeep(0)),
                    LogicOp::Or => self.emit(Op::JumpIfTrueKeep(0)),
                    LogicOp::Nullish => self.emit(Op::JumpIfNotNullishKeep(0)),
                };
                self.emit(Op::Pop);
                self.expr(b)?;
                self.patch(j);
            }
            Expr::Assign(op, target, value) => self.assign(*op, target, value)?,
            Expr::Cond(c, a, b) => {
                self.expr(c)?;
                let j = self.emit(Op::JumpIfFalse(0));
                self.expr(a)?;
                let end = self.emit(Op::Jump(0));
                self.patch(j);
                self.expr(b)?;
                self.patch(end);
            }
            Expr::Call(callee, args, optional) => {
                if let Expr::Ident(n) = &**callee {
                    let _ = n;
                }
                self.callee_and_this(callee)?;
                if *optional {
                    let j = self.emit(Op::Optional2(0));
                    self.chain_jumps_push(j);
                }
                self.args_and_call(args, false)?;
            }
            Expr::New(callee, args) => {
                self.expr(callee)?;
                if args.iter().any(|a| matches!(a, ArrayItem::Spread(_))) {
                    self.spread_array(args)?;
                    self.emit(Op::NewSpread);
                } else {
                    for a in args {
                        if let ArrayItem::Item(e) = a {
                            self.expr(e)?;
                        }
                    }
                    self.emit(Op::New(args.len() as u32));
                }
            }
            Expr::Member(o, name, optional) => {
                self.expr(o)?;
                if *optional {
                    let j = self.emit(Op::Optional(0));
                    self.chain_jumps_push(j);
                }
                let k = self.str_const(name);
                self.emit(Op::GetProp(k));
            }
            Expr::Index(o, i, optional) => {
                self.expr(o)?;
                if *optional {
                    let j = self.emit(Op::Optional(0));
                    self.chain_jumps_push(j);
                }
                self.expr(i)?;
                self.emit(Op::GetElem);
            }
            Expr::PrivateMember(o, name, optional) => {
                self.expr(o)?;
                if *optional {
                    let j = self.emit(Op::Optional(0));
                    self.chain_jumps_push(j);
                }
                self.private_key(name)?;
                self.emit(Op::PrivateGet);
            }
            Expr::PrivateIn(name, o) => {
                self.private_key(name)?;
                self.expr(o)?;
                self.emit(Op::PrivateIn);
            }
            Expr::Chain(inner) => {
                self.chains.push(Vec::new());
                self.expr(inner)?;
                let js = self.chains.pop().unwrap_or_default();
                for j in js {
                    self.patch(j);
                }
            }
            Expr::SuperMember(name) => {
                self.emit(Op::This);
                self.super_base()?;
                self.push_str(name);
                self.emit(Op::GetSuper);
            }
            Expr::SuperIndex(i) => {
                self.emit(Op::This);
                self.super_base()?;
                self.expr(i)?;
                self.emit(Op::ToKey);
                self.emit(Op::GetSuper);
            }
            Expr::SuperCall(args) => {
                if args.iter().any(|a| matches!(a, ArrayItem::Spread(_))) {
                    self.spread_array(args)?;
                    self.emit(Op::SuperCallSpread);
                } else {
                    for a in args {
                        if let ArrayItem::Item(e) = a {
                            self.expr(e)?;
                        }
                    }
                    self.emit(Op::SuperCall(args.len() as u32));
                }
            }
            Expr::Seq(v) => {
                for (i, e) in v.iter().enumerate() {
                    self.expr(e)?;
                    if i + 1 < v.len() {
                        self.emit(Op::Pop);
                    }
                }
            }
            Expr::Yield(arg, delegate) => {
                if *delegate {
                    self.yield_star(arg.as_deref())?;
                } else {
                    match arg {
                        Some(a) => self.expr(a)?,
                        None => {
                            self.emit(Op::Undef);
                        }
                    }
                    if self.fns.last().is_some_and(|f| f.code.is_async) {
                        self.emit(Op::Await);
                    }
                    self.emit(Op::Yield);
                }
            }
            Expr::Await(a) => {
                self.expr(a)?;
                self.emit(Op::Await);
            }
            Expr::NewTarget => {
                self.lexical_slot(SLOT_NEW_TARGET, Op::NewTarget)?;
            }
            Expr::ImportMeta if self.in_module() => {
                let e = self.module_call("meta", None);
                self.expr(&e)?;
            }
            Expr::Import(a) if self.in_module() => {
                let e = self.module_call("dynamic", Some((**a).clone()));
                self.expr(&e)?;
            }
            Expr::ImportMeta => {
                self.emit(Op::ImportMeta);
            }
            Expr::Import(a) => {
                self.expr(a)?;
                self.emit(Op::DynImport);
            }
            Expr::Spread(_) => return Err("unexpected '...'".into()),
        }
        Ok(())
    }

    fn chain_jumps_push(&mut self, j: usize) {
        if let Some(c) = self.chains.last_mut() {
            c.push(j);
        }
    }

    /// `this`, `new.target` and the current method: from the frame in a
    /// normal function, from the enclosing function's slots in an arrow.
    fn lexical_slot(&mut self, slot: u32, direct: Op) -> R<()> {
        let n = self.fns.len();
        let last = &self.fns[n - 1];
        if !last.code.is_arrow() && !last.is_script {
            self.emit(direct);
            return Ok(());
        }
        let mut hops = 0;
        for (i, f) in self.fns.iter().rev().enumerate() {
            if f.is_script {
                match slot {
                    SLOT_THIS => self.emit(Op::GlobalThis),
                    _ => self.emit(Op::Undef),
                };
                return Ok(());
            }
            if i == 0 || f.code.is_arrow() {
                hops += f.scopes.iter().filter(|s| s.runtime).count() as u32;
                continue;
            }
            hops += f.scopes.iter().filter(|s| s.runtime && !s.function).count() as u32;
            self.emit(Op::GetVar(hops, slot));
            return Ok(());
        }
        self.emit(Op::Undef);
        Ok(())
    }

    fn this(&mut self) -> R<()> {
        self.lexical_slot(SLOT_THIS, Op::This)
    }

    fn super_base(&mut self) -> R<()> {
        self.lexical_slot(SLOT_CALLEE, Op::Callee)?;
        self.emit(Op::SuperBase);
        Ok(())
    }

    /// Pushes the function and its `this` for a call.
    fn callee_and_this(&mut self, callee: &Expr) -> R<()> {
        match callee {
            Expr::Member(o, name, optional) => {
                self.expr(o)?;
                if *optional {
                    let j = self.emit(Op::Optional(0));
                    self.chain_jumps_push(j);
                }
                let k = self.str_const(name);
                self.emit(Op::GetPropKeep(k));
                self.emit(Op::Swap);
            }
            Expr::Index(o, i, optional) => {
                self.expr(o)?;
                if *optional {
                    let j = self.emit(Op::Optional(0));
                    self.chain_jumps_push(j);
                }
                self.expr(i)?;
                self.emit(Op::GetElemKeep);
                self.emit(Op::Swap);
            }
            Expr::PrivateMember(o, name, optional) => {
                self.expr(o)?;
                if *optional {
                    let j = self.emit(Op::Optional(0));
                    self.chain_jumps_push(j);
                }
                self.emit(Op::Dup);
                self.private_key(name)?;
                self.emit(Op::PrivateGet);
                self.emit(Op::Swap);
            }
            Expr::SuperMember(_) | Expr::SuperIndex(_) => {
                self.expr(callee)?;
                self.this()?;
            }
            _ => {
                self.expr(callee)?;
                self.emit(Op::Undef);
            }
        }
        Ok(())
    }

    fn spread_array(&mut self, args: &[ArrayItem]) -> R<()> {
        self.emit(Op::NewArray(0));
        for a in args {
            match a {
                ArrayItem::Item(e) => {
                    self.expr(e)?;
                    self.emit(Op::ArrayPush);
                }
                ArrayItem::Spread(e) => {
                    self.expr(e)?;
                    self.emit(Op::ArraySpread);
                }
                ArrayItem::Hole => {
                    self.emit(Op::ArrayHole);
                }
            }
        }
        Ok(())
    }

    fn args_and_call(&mut self, args: &[ArrayItem], _new: bool) -> R<()> {
        if args.iter().any(|a| matches!(a, ArrayItem::Spread(_))) {
            self.spread_array(args)?;
            self.emit(Op::CallSpread);
        } else {
            for a in args {
                if let ArrayItem::Item(e) = a {
                    self.expr(e)?;
                }
            }
            self.emit(Op::Call(args.len() as u32));
        }
        Ok(())
    }

    fn unary(&mut self, op: UnOp, a: &Expr) -> R<()> {
        match op {
            UnOp::Typeof => {
                if let Expr::Ident(n) = a
                    && let Target::Global(k) = self.resolve(n)
                {
                    self.emit(Op::TypeofGlobal(k));
                    return Ok(());
                }
                self.expr(a)?;
                self.emit(Op::Typeof);
            }
            UnOp::Delete => match a {
                Expr::Member(o, n, _) => {
                    self.expr(o)?;
                    let k = self.str_const(n);
                    self.emit(Op::DelProp(k));
                }
                Expr::Index(o, i, _) => {
                    self.expr(o)?;
                    self.expr(i)?;
                    self.emit(Op::DelElem);
                }
                Expr::Chain(inner) => {
                    self.chains.push(Vec::new());
                    self.unary(UnOp::Delete, inner)?;
                    for j in self.chains.pop().unwrap_or_default() {
                        self.patch(j);
                    }
                }
                Expr::Ident(n) => match self.resolve(n) {
                    Target::Global(k) => {
                        self.emit(Op::DelGlobal(k));
                    }
                    Target::Local(..) => {
                        self.emit(Op::False);
                    }
                },
                _ => {
                    self.expr(a)?;
                    self.emit(Op::Pop);
                    self.emit(Op::True);
                }
            },
            _ => {
                self.expr(a)?;
                match op {
                    UnOp::Neg => self.emit(Op::Neg),
                    UnOp::Plus => self.emit(Op::Plus),
                    UnOp::Not => self.emit(Op::Not),
                    UnOp::BitNot => self.emit(Op::BitNot),
                    UnOp::Void => {
                        self.emit(Op::Pop);
                        self.emit(Op::Undef)
                    }
                    _ => unreachable!(),
                };
            }
        }
        Ok(())
    }

    fn update(&mut self, inc: bool, prefix: bool, t: &Expr) -> R<()> {
        let step = if inc { Op::Inc } else { Op::Dec };
        match t {
            Expr::Ident(n) => {
                self.expr(t)?;
                self.emit(Op::ToNumeric);
                if !prefix {
                    self.emit(Op::Dup);
                }
                self.emit(step);
                self.assign_name(n, false)?;
                if !prefix {
                    self.emit(Op::Pop);
                }
            }
            Expr::Member(o, name, _) => {
                self.expr(o)?;
                self.emit(Op::Dup);
                let k = self.str_const(name);
                self.emit(Op::GetProp(k));
                self.emit(Op::ToNumeric);
                if prefix {
                    self.emit(step);
                    self.emit(Op::SetProp(k));
                } else {
                    self.emit(Op::Dup);
                    self.emit(Op::Rot3);
                    self.emit(step);
                    self.emit(Op::SetProp(k));
                    self.emit(Op::Pop);
                }
            }
            Expr::Index(o, i, _) => {
                self.expr(o)?;
                self.expr(i)?;
                self.emit(Op::ToKey);
                self.emit(Op::Dup2);
                self.emit(Op::GetElem);
                self.emit(Op::ToNumeric);
                if prefix {
                    self.emit(step);
                    self.emit(Op::SetElem);
                } else {
                    self.emit(Op::Dup);
                    self.emit(Op::Rot4);
                    self.emit(step);
                    self.emit(Op::SetElem);
                    self.emit(Op::Pop);
                }
            }
            Expr::PrivateMember(o, name, _) => {
                self.expr(o)?;
                self.private_key(name)?;
                self.emit(Op::Dup2);
                self.emit(Op::PrivateGet);
                self.emit(Op::ToNumeric);
                if prefix {
                    self.emit(step);
                    self.emit(Op::PrivateSet);
                } else {
                    self.emit(Op::Dup);
                    self.emit(Op::Rot4);
                    self.emit(step);
                    self.emit(Op::PrivateSet);
                    self.emit(Op::Pop);
                }
            }
            Expr::SuperMember(_) | Expr::SuperIndex(_) => {
                // Rare; read, step and write back through the full forms.
                let key = match t {
                    Expr::SuperMember(n) => Expr::Str(n.clone()),
                    Expr::SuperIndex(i) => (**i).clone(),
                    _ => unreachable!(),
                };
                self.emit(Op::This);
                self.super_base()?;
                self.expr(&key)?;
                self.emit(Op::ToKey);
                // this base key: keep a copy for the write.
                let (a, b, c) = (self.hidden(), self.hidden(), self.hidden());
                self.set_slot(c);
                self.set_slot(b);
                self.set_slot(a);
                self.get_slot(a);
                self.get_slot(b);
                self.get_slot(c);
                self.emit(Op::GetSuper);
                self.emit(Op::ToNumeric);
                let old = self.hidden();
                self.emit(Op::Dup);
                self.set_slot(old);
                self.emit(step);
                let new = self.hidden();
                self.set_slot(new);
                self.get_slot(a);
                self.get_slot(b);
                self.get_slot(c);
                self.get_slot(new);
                self.emit(Op::SetSuper);
                self.emit(Op::Pop);
                self.get_slot(if prefix { new } else { old });
            }
            _ => return Err("invalid target for '++' or '--'".into()),
        }
        Ok(())
    }

    fn assign(&mut self, op: AssignOp, target: &Pat, value: &Expr) -> R<()> {
        match op {
            AssignOp::Assign => match target {
                Pat::Ident(n) => {
                    self.expr_with_name(value, n)?;
                    self.assign_name(n, false)?;
                }
                Pat::Expr(e) => match &**e {
                    Expr::Member(o, name, _) => {
                        self.expr(o)?;
                        self.expr(value)?;
                        let k = self.str_const(name);
                        self.emit(Op::SetProp(k));
                    }
                    Expr::Index(o, i, _) => {
                        self.expr(o)?;
                        self.expr(i)?;
                        self.emit(Op::ToKey);
                        self.expr(value)?;
                        self.emit(Op::SetElem);
                    }
                    Expr::PrivateMember(o, name, _) => {
                        self.expr(o)?;
                        self.private_key(name)?;
                        self.expr(value)?;
                        self.emit(Op::PrivateSet);
                    }
                    Expr::SuperMember(name) => {
                        self.emit(Op::This);
                        self.super_base()?;
                        self.push_str(name);
                        self.expr(value)?;
                        self.emit(Op::SetSuper);
                    }
                    Expr::SuperIndex(i) => {
                        self.emit(Op::This);
                        self.super_base()?;
                        self.expr(i)?;
                        self.emit(Op::ToKey);
                        self.expr(value)?;
                        self.emit(Op::SetSuper);
                    }
                    _ => return Err("invalid assignment target".into()),
                },
                _ => {
                    self.expr(value)?;
                    self.emit(Op::Dup);
                    self.bind(target, None)?;
                }
            },
            AssignOp::Bin(bop) => {
                let (Pat::Ident(_) | Pat::Expr(_)) = target else {
                    return Err("invalid compound assignment".into());
                };
                match target {
                    Pat::Ident(n) => {
                        self.expr(&Expr::Ident(n.clone()))?;
                        self.expr(value)?;
                        self.emit(Op::Bin(bop));
                        self.assign_name(n, false)?;
                    }
                    Pat::Expr(e) => match &**e {
                        Expr::Member(o, name, _) => {
                            self.expr(o)?;
                            self.emit(Op::Dup);
                            let k = self.str_const(name);
                            self.emit(Op::GetProp(k));
                            self.expr(value)?;
                            self.emit(Op::Bin(bop));
                            self.emit(Op::SetProp(k));
                        }
                        Expr::Index(o, i, _) => {
                            self.expr(o)?;
                            self.expr(i)?;
                            self.emit(Op::ToKey);
                            self.emit(Op::Dup2);
                            self.emit(Op::GetElem);
                            self.expr(value)?;
                            self.emit(Op::Bin(bop));
                            self.emit(Op::SetElem);
                        }
                        Expr::PrivateMember(o, name, _) => {
                            self.expr(o)?;
                            self.private_key(name)?;
                            self.emit(Op::Dup2);
                            self.emit(Op::PrivateGet);
                            self.expr(value)?;
                            self.emit(Op::Bin(bop));
                            self.emit(Op::PrivateSet);
                        }
                        other => {
                            // super.x op= v
                            let read = other.clone();
                            let combined =
                                Expr::Binary(bop, Box::new(read), Box::new(value.clone()));
                            self.assign(AssignOp::Assign, target, &combined)?;
                        }
                    },
                    _ => unreachable!(),
                }
            }
            AssignOp::Logic(lop) => {
                let jump = |c: &mut Compiler| match lop {
                    LogicOp::And => c.emit(Op::JumpIfFalseKeep(0)),
                    LogicOp::Or => c.emit(Op::JumpIfTrueKeep(0)),
                    LogicOp::Nullish => c.emit(Op::JumpIfNotNullishKeep(0)),
                };
                match target {
                    Pat::Ident(n) => {
                        self.expr(&Expr::Ident(n.clone()))?;
                        let j = jump(self);
                        self.emit(Op::Pop);
                        self.expr_with_name(value, n)?;
                        self.assign_name(n, false)?;
                        self.patch(j);
                    }
                    Pat::Expr(e) => match &**e {
                        Expr::Member(o, name, _) => {
                            self.expr(o)?;
                            self.emit(Op::Dup);
                            let k = self.str_const(name);
                            self.emit(Op::GetProp(k));
                            let j = jump(self);
                            self.emit(Op::Pop);
                            self.expr(value)?;
                            self.emit(Op::SetProp(k));
                            let end = self.emit(Op::Jump(0));
                            self.patch(j);
                            self.emit(Op::Swap);
                            self.emit(Op::Pop);
                            self.patch(end);
                        }
                        Expr::Index(o, i, _) => {
                            self.expr(o)?;
                            self.expr(i)?;
                            self.emit(Op::ToKey);
                            self.emit(Op::Dup2);
                            self.emit(Op::GetElem);
                            let j = jump(self);
                            self.emit(Op::Pop);
                            self.expr(value)?;
                            self.emit(Op::SetElem);
                            let end = self.emit(Op::Jump(0));
                            self.patch(j);
                            // obj key old -> old
                            self.emit(Op::Rot3);
                            self.emit(Op::Pop);
                            self.emit(Op::Pop);
                            self.patch(end);
                        }
                        other => {
                            let read = other.clone();
                            let combined = Expr::Logical(
                                lop,
                                Box::new(read),
                                Box::new(Expr::Assign(
                                    AssignOp::Assign,
                                    Box::new(target.clone()),
                                    Box::new(value.clone()),
                                )),
                            );
                            self.expr(&combined)?;
                        }
                    },
                    _ => return Err("invalid logical assignment".into()),
                }
            }
        }
        Ok(())
    }

    fn object(&mut self, props: &[Prop]) -> R<()> {
        self.emit(Op::NewObject);
        for p in props {
            match p.kind {
                PropKind::Spread => {
                    self.expr(&p.value)?;
                    self.emit(Op::CopyProps);
                }
                PropKind::Init | PropKind::Shorthand => {
                    let name = self.prop_key(&p.key)?;
                    if let Expr::Assign(AssignOp::Assign, _, _) = &p.value
                        && p.kind == PropKind::Shorthand
                    {
                        return Err("invalid shorthand property initializer".into());
                    }
                    // `__proto__: value` sets the prototype (Annex B).
                    if p.kind == PropKind::Init
                        && matches!(&p.key, PropName::Name(n) if n.eq_str("__proto__"))
                    {
                        self.emit(Op::Pop);
                        self.emit(Op::Dup);
                        self.push_str(&JsStr::from("__proto__"));
                        self.expr(&p.value)?;
                        self.emit(Op::SetElem);
                        self.emit(Op::Pop);
                        continue;
                    }
                    match name {
                        Some(n) => self.expr_with_name(&p.value, &n)?,
                        None => self.expr(&p.value)?,
                    }
                    self.emit(Op::DefineField);
                }
                PropKind::Method | PropKind::Get | PropKind::Set => {
                    let name = self.prop_key(&p.key)?;
                    let Expr::Function(f) = &p.value else { return Err("bad method".into()) };
                    let idx = self.function_named(f, name.clone())?;
                    self.emit(Op::Closure(idx));
                    let kind = match p.kind {
                        PropKind::Get => 1,
                        PropKind::Set => 2,
                        _ => 0,
                    };
                    self.emit(Op::DefineMethod(kind, true));
                }
            }
        }
        Ok(())
    }

    /// Pushes a property key; returns it when it is known at compile time.
    fn prop_key(&mut self, k: &PropName) -> R<Option<JsStr>> {
        match k {
            PropName::Name(n) => {
                self.push_str(n);
                Ok(Some(n.clone()))
            }
            PropName::Computed(e) => {
                self.expr(e)?;
                self.emit(Op::ToKey);
                Ok(None)
            }
            PropName::Private(n) => {
                self.private_key(n)?;
                Ok(None)
            }
        }
    }

    fn private_key(&mut self, name: &JsStr) -> R<()> {
        let hidden = JsStr::from(format!("#{}", name).as_str());
        match self.resolve(&hidden) {
            Target::Local(h, s, _) => {
                self.emit(Op::GetVar(h, s));
                Ok(())
            }
            Target::Global(_) => Err(format!("private name #{} is not defined", name)),
        }
    }

    fn yield_star(&mut self, arg: Option<&Expr>) -> R<()> {
        let is_async = self.fns.last().is_some_and(|f| f.code.is_async);
        match arg {
            Some(a) => self.expr(a)?,
            None => {
                self.emit(Op::Undef);
            }
        }
        self.emit(if is_async { Op::GetAsyncIterator } else { Op::GetIterator });
        let it = self.hidden();
        self.set_slot(it);
        let top = self.here();
        self.get_slot(it);
        let done = self.emit(Op::IterStep(0));
        self.emit(Op::Yield);
        self.emit(Op::Pop);
        self.emit(Op::Jump(top));
        self.patch(done);
        self.emit(Op::Undef);
        Ok(())
    }

    // ---- functions and classes ----

    fn function(&mut self, f: &Rc<Func>) -> R<u32> {
        self.function_named(f, None)
    }

    /// Compiles a nested function; returns its index in `codes`.
    fn function_named(&mut self, f: &Rc<Func>, inferred: Option<JsStr>) -> R<u32> {
        let name = f.name.clone().or(inferred).unwrap_or_else(|| JsStr::from(""));
        let code = self.compile_function(f, name, None)?;
        let codes = &mut self.f().code.codes;
        codes.push(Rc::new(code));
        Ok(codes.len() as u32 - 1)
    }

    fn compile_function(
        &mut self,
        f: &Func,
        name: JsStr,
        fields: Option<&[ClassMember]>,
    ) -> R<Code> {
        let mut code = new_code(name.clone(), f.kind, f.strict);
        code.is_async = f.is_async;
        code.is_gen = f.is_gen;
        code.length = f.params.iter().take_while(|p| !matches!(p, Pat::Default(..))).count() as u32;
        code.source = Some((self.source.clone(), f.src.0, f.src.1));
        let mut scope = Scope { names: Vec::new(), runtime: true, function: true, size: 0 };
        if f.kind != FuncKind::Arrow {
            scope.size = 3;
        }
        self.fns.push(FnState {
            code,
            scopes: vec![scope],
            loops: Vec::new(),
            tries: Vec::new(),
            depth: 1,
            is_script: false,
            pending_labels: Vec::new(),
        });
        let r = self.function_body(f, &name, fields);
        let st = self.fns.pop().ok_or("compiler state")?;
        r?;
        let mut code = st.code;
        code.env_size = st.scopes[0].size;
        Ok(code)
    }

    fn function_body(&mut self, f: &Func, name: &JsStr, fields: Option<&[ClassMember]>) -> R<()> {
        // Parameters first, then vars, then the body's functions.
        let mut param_names = Vec::new();
        for p in &f.params {
            pat_names(p, &mut |n| param_names.push(n.clone()));
        }
        if let Some(r) = &f.rest {
            pat_names(r, &mut |n| param_names.push(n.clone()));
        }
        for n in &param_names {
            self.declare(n, Bind::Var);
        }
        if f.uses_arguments
            && f.kind != FuncKind::Arrow
            && !param_names.iter().any(|n| n.eq_str("arguments"))
        {
            let slot = self.declare(&JsStr::from("arguments"), Bind::Var);
            self.emit(Op::Arguments);
            self.emit(Op::SetVar(0, slot));
            self.emit(Op::Pop);
        }
        for (i, p) in f.params.iter().enumerate() {
            self.emit(Op::Arg(i as u32));
            self.bind(p, Some(VarKind::Let))?;
        }
        if let Some(r) = &f.rest {
            self.emit(Op::RestArgs(f.params.len() as u32));
            self.bind(r, Some(VarKind::Let))?;
        }
        let mut vars = Vec::new();
        for s in &f.body {
            collect_vars(s, &mut vars, false);
        }
        let mut block_fns = Vec::new();
        if !f.strict {
            for s in &f.body {
                collect_block_functions(s, &mut block_fns);
            }
        }
        for v in vars.iter().chain(block_fns.iter()) {
            self.declare(v, Bind::Var);
        }
        for (n, b) in lexical_names(&f.body) {
            self.declare(&n, b);
        }
        let module = self.module.take();
        if let Some(body) = &module {
            self.module_imports(body)?;
        }
        // A named function expression sees its own name.
        if f.is_expr && f.name.is_some() && !name.is_empty() {
            let known = self.f().scopes[0].names.iter().any(|(n, _, _)| n == name);
            if !known {
                let slot = self.declare(name, Bind::Const);
                self.emit(Op::Callee);
                self.emit(Op::SetVar(0, slot));
                self.emit(Op::Pop);
            }
        }
        if f.is_gen {
            self.emit(Op::GenStart);
            self.emit(Op::Pop);
        }
        if let Some(fields) = fields {
            self.field_inits(fields)?;
        }
        self.hoist_functions(&f.body, false)?;
        if let Some(body) = &module {
            self.module_exports(body)?;
        }
        if let Some(e) = &f.expr_body {
            self.expr(e)?;
            self.emit(Op::Return);
            return Ok(());
        }
        for s in &f.body {
            self.stmt(s)?;
        }
        self.emit(Op::Undef);
        self.emit(Op::Return);
        Ok(())
    }

    /// Whether a module's code is being compiled (its parameter is in scope).
    fn in_module(&mut self) -> bool {
        let n = JsStr::from(MODULE_PARAM);
        matches!(self.resolve(&n), Target::Local(..))
    }

    /// `%module.<method>(arg)`, or `%module.meta` without an argument.
    fn module_call(&self, method: &str, arg: Option<Expr>) -> Expr {
        let m = Expr::Member(
            Box::new(Expr::Ident(JsStr::from(MODULE_PARAM))),
            JsStr::from(method),
            false,
        );
        match arg {
            Some(a) => Expr::Call(Box::new(m), vec![ArrayItem::Item(a)], false),
            None => m,
        }
    }

    /// Declares a module's imports and fills them with the namespaces of
    /// the modules they come from (`%module.ns(specifier)`).
    fn module_imports(&mut self, body: &[Stmt]) -> R<()> {
        // `export default <expression>` and anonymous default functions
        // and classes bind the local name "default" (not writable in code).
        let default = JsStr::from("default");
        for s in body {
            if let Stmt::Export(Export::Default(d)) = s {
                let local = match &**d {
                    Stmt::Func(f) => f.name.clone(),
                    Stmt::Class(c) => c.name.clone(),
                    _ => None,
                };
                self.declare(&local.unwrap_or_else(|| default.clone()), Bind::Let);
            }
        }
        for s in body {
            let Stmt::Import(i) = s else { continue };
            if i.names.is_empty() {
                continue;
            }
            let e = self.module_call("ns", Some(Expr::Str(i.from.clone())));
            for (imported, local) in &i.names {
                let bind = match imported {
                    Some(name) => {
                        self.imports.push(name.clone());
                        Bind::Import(self.imports.len() as u32 - 1)
                    }
                    None => Bind::Const,
                };
                self.declare(local, bind);
            }
            self.expr(&e)?;
            for (_, local) in &i.names {
                let Target::Local(h, slot, _) = self.resolve(local) else {
                    return Err("module import binding".into());
                };
                self.emit(Op::SetVar(h, slot));
            }
            self.emit(Op::Pop);
        }
        Ok(())
    }

    /// Gives the embedding program a getter for each local export
    /// (`%module.export(name, () => binding)`), so imports stay live.
    fn module_exports(&mut self, body: &[Stmt]) -> R<()> {
        for (exported, local) in local_exports(body) {
            let getter = Func {
                name: None,
                params: Vec::new(),
                rest: None,
                body: Vec::new(),
                expr_body: Some(Expr::Ident(local)),
                kind: FuncKind::Arrow,
                is_async: false,
                is_gen: false,
                strict: true,
                simple_params: true,
                uses_arguments: false,
                src: (0, 0),
                is_expr: true,
            };
            let m = Expr::Member(
                Box::new(Expr::Ident(JsStr::from(MODULE_PARAM))),
                JsStr::from("export"),
                false,
            );
            let call = Expr::Call(
                Box::new(m),
                vec![
                    ArrayItem::Item(Expr::Str(exported)),
                    ArrayItem::Item(Expr::Function(Rc::new(getter))),
                ],
                false,
            );
            self.expr(&call)?;
            self.emit(Op::Pop);
        }
        Ok(())
    }

    /// The body of a class's field initializer: defines each field on `this`.
    fn field_inits(&mut self, fields: &[ClassMember]) -> R<()> {
        for (i, m) in fields.iter().enumerate() {
            self.emit(Op::This);
            match &m.key {
                PropName::Name(n) => self.push_str(n),
                PropName::Private(n) => self.private_key(n)?,
                PropName::Computed(_) => {
                    // Computed keys were evaluated with the class; saved in its scope.
                    let hidden = JsStr::from(format!("%field{}", i).as_str());
                    match self.resolve(&hidden) {
                        Target::Local(h, s, _) => {
                            self.emit(Op::GetVar(h, s));
                        }
                        Target::Global(_) => return Err("class field key".into()),
                    }
                }
            }
            match &m.value {
                Some(init) => {
                    let e = init.expr_body.as_ref().ok_or("field initializer")?;
                    match &m.key {
                        PropName::Name(n) => self.expr_with_name(e, n)?,
                        _ => self.expr(e)?,
                    }
                }
                None => {
                    self.emit(Op::Undef);
                }
            }
            if matches!(m.key, PropName::Private(_)) {
                self.emit(Op::PrivateDefine);
            } else {
                self.emit(Op::DefineField);
            }
            self.emit(Op::Pop);
        }
        Ok(())
    }

    fn class(&mut self, c: &Rc<Class>) -> R<()> {
        self.class_named(c, None)
    }

    fn class_named(&mut self, c: &Rc<Class>, inferred: Option<JsStr>) -> R<()> {
        let name = c.name.clone().or(inferred).unwrap_or_else(|| JsStr::from(""));
        // The class scope: its own name, private names, computed field keys.
        let mut names = Vec::new();
        if let Some(n) = &c.name {
            names.push((n.clone(), Bind::Const));
        }
        let mut privates = Vec::new();
        for m in &c.members {
            if let PropName::Private(p) = &m.key {
                let h = JsStr::from(format!("#{}", p).as_str());
                if !privates.contains(&h) {
                    privates.push(h.clone());
                    names.push((h, Bind::Const));
                }
            }
        }
        let instance_fields: Vec<ClassMember> = c
            .members
            .iter()
            .filter(|m| !m.is_static && matches!(m.kind, MemberKind::Field))
            .cloned()
            .collect();
        for (i, m) in instance_fields.iter().enumerate() {
            if matches!(m.key, PropName::Computed(_)) {
                names.push((JsStr::from(format!("%field{}", i).as_str()), Bind::Const));
            }
        }
        names.push((JsStr::from("%static"), Bind::Const));
        self.push_scope(&names);
        for p in &privates {
            let k = self.str_const(p);
            self.emit(Op::NewSymbol(k));
            self.assign_name(p, true)?;
            self.emit(Op::Pop);
        }
        let has_heritage = c.heritage.is_some();
        match &c.heritage {
            Some(h) => self.expr(h)?,
            None => {
                self.emit(Op::Undef);
            }
        }
        // The constructor, with the instance fields compiled into it.
        let ctor_code = match &c.ctor {
            Some(f) => self.compile_function(f, name.clone(), None)?,
            None => self.default_ctor(&name, has_heritage, c.src)?,
        };
        let mut ctor_code = ctor_code;
        ctor_code.source = Some((self.source.clone(), c.src.0, c.src.1));
        let codes = &mut self.f().code.codes;
        codes.push(Rc::new(ctor_code));
        let ctor_idx = codes.len() as u32 - 1;
        self.emit(Op::MakeClass(ctor_idx, has_heritage));
        // Methods and accessors.
        for m in &c.members {
            let kind = match m.kind {
                MemberKind::Method => 0,
                MemberKind::Get => 1,
                MemberKind::Set => 2,
                _ => continue,
            };
            let key = self.prop_key(&m.key)?;
            let f = m.value.as_ref().ok_or("method")?;
            let inferred = match (&key, &m.key) {
                (Some(k), _) => Some(k.clone()),
                (None, PropName::Private(p)) => Some(JsStr::from(format!("#{}", p).as_str())),
                _ => None,
            };
            let idx = self.function_named(f, inferred)?;
            self.emit(Op::Closure(idx));
            if let PropName::Private(_) = m.key {
                // Private methods: stored on instances like fields (simplified)
                // or on the class for static ones.
                self.emit(Op::ClassMethod(kind, m.is_static));
            } else {
                self.emit(Op::ClassMethod(kind, m.is_static));
            }
        }
        // Computed instance field keys are evaluated now, in order.
        for (i, m) in instance_fields.iter().enumerate() {
            if let PropName::Computed(e) = &m.key {
                self.expr(e)?;
                self.emit(Op::ToKey);
                self.assign_name(&JsStr::from(format!("%field{}", i).as_str()), true)?;
                self.emit(Op::Pop);
            }
        }
        if !instance_fields.is_empty() {
            let init = Func {
                name: None,
                params: Vec::new(),
                rest: None,
                body: Vec::new(),
                expr_body: None,
                kind: FuncKind::FieldInit,
                is_async: false,
                is_gen: false,
                strict: true,
                simple_params: true,
                uses_arguments: false,
                src: c.src,
                is_expr: false,
            };
            let code = self.compile_function(&init, JsStr::from(""), Some(&instance_fields))?;
            let codes = &mut self.f().code.codes;
            codes.push(Rc::new(code));
            let idx = codes.len() as u32 - 1;
            self.emit(Op::Closure(idx));
            self.emit(Op::ClassFields);
        }
        // The class's own name is bound before static fields run.
        if let Some(n) = &c.name {
            self.emit(Op::Swap);
            self.emit(Op::Dup);
            self.assign_name(n, true)?;
            self.emit(Op::Pop);
            self.emit(Op::Swap);
        }
        // Static fields and blocks, in order, with this = the class.
        let statics: Vec<ClassMember> = c
            .members
            .iter()
            .filter(|m| {
                m.is_static && matches!(m.kind, MemberKind::Field | MemberKind::StaticBlock)
            })
            .cloned()
            .collect();
        for m in &statics {
            match m.kind {
                MemberKind::StaticBlock => {
                    let f = m.value.as_ref().ok_or("static block")?;
                    let idx = self.function_named(f, None)?;
                    self.emit(Op::Closure(idx));
                    self.emit(Op::ClassStatic);
                }
                _ => {
                    let mut key_expr = None;
                    if let PropName::Computed(e) = &m.key {
                        key_expr = Some((**e).clone());
                    }
                    let _ = key_expr;
                    let init = Func {
                        name: None,
                        params: Vec::new(),
                        rest: None,
                        body: Vec::new(),
                        expr_body: None,
                        kind: FuncKind::ClassStatic,
                        is_async: false,
                        is_gen: false,
                        strict: true,
                        simple_params: true,
                        uses_arguments: false,
                        src: c.src,
                        is_expr: false,
                    };
                    let one = [m.clone()];
                    // Computed static keys: evaluated inside the initializer (close enough).
                    let code = self.compile_static_field(&init, &one)?;
                    let codes = &mut self.f().code.codes;
                    codes.push(Rc::new(code));
                    let idx = codes.len() as u32 - 1;
                    self.emit(Op::Closure(idx));
                    self.emit(Op::ClassStatic);
                }
            }
        }
        self.emit(Op::Pop);
        self.pop_scope();
        Ok(())
    }

    fn compile_static_field(&mut self, init: &Func, field: &[ClassMember]) -> R<Code> {
        let mut code = new_code(JsStr::from(""), FuncKind::ClassStatic, true);
        code.source = None;
        self.fns.push(FnState {
            code,
            scopes: vec![Scope { names: Vec::new(), runtime: true, function: true, size: 3 }],
            loops: Vec::new(),
            tries: Vec::new(),
            depth: 1,
            is_script: false,
            pending_labels: Vec::new(),
        });
        let _ = init;
        let r = (|| -> R<()> {
            let m = &field[0];
            self.emit(Op::This);
            match &m.key {
                PropName::Name(n) => self.push_str(n),
                PropName::Private(n) => self.private_key(n)?,
                PropName::Computed(e) => {
                    self.expr(e)?;
                    self.emit(Op::ToKey);
                }
            }
            match &m.value {
                Some(f) => {
                    let e = f.expr_body.as_ref().ok_or("field")?;
                    match &m.key {
                        PropName::Name(n) => self.expr_with_name(e, n)?,
                        _ => self.expr(e)?,
                    }
                }
                None => {
                    self.emit(Op::Undef);
                }
            }
            self.emit(if matches!(m.key, PropName::Private(_)) {
                Op::PrivateDefine
            } else {
                Op::DefineField
            });
            self.emit(Op::Pop);
            self.emit(Op::Undef);
            self.emit(Op::Return);
            Ok(())
        })();
        let st = self.fns.pop().ok_or("compiler state")?;
        r?;
        let mut code = st.code;
        code.env_size = st.scopes[0].size;
        Ok(code)
    }

    fn default_ctor(&mut self, name: &JsStr, derived: bool, src: (usize, usize)) -> R<Code> {
        let kind = if derived { FuncKind::DerivedConstructor } else { FuncKind::ClassConstructor };
        let mut code = new_code(name.clone(), kind, true);
        code.source = Some((self.source.clone(), src.0, src.1));
        if derived {
            code.ops = vec![Op::RestArgs(0), Op::SuperCallSpread, Op::Pop, Op::Undef, Op::Return];
        } else {
            code.ops = vec![Op::Undef, Op::Return];
        }
        code.env_size = 3;
        Ok(code)
    }
}

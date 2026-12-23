//! A recursive-descent parser for ECMAScript (ECMA-262 clauses 13–16):
//! scripts and modules, with the syntax of ES2022 that pages ship
//! (classes with fields and private names, destructuring, spread, optional
//! chaining, `async`/`await`, generators, template literals).
//!
//! Arrow parameters and destructuring assignments are parsed first as
//! expressions and converted to patterns when `=>` or `=` follows (the
//! "cover grammar" of the specification).

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::ast::*;
use crate::lexer::{Lexer, Tok, Token};
use crate::str::JsStr;

#[derive(Debug, Clone)]
pub struct SyntaxError {
    pub message: String,
    pub line: usize,
}

type R<T> = Result<T, String>;

#[derive(Clone, Copy)]
struct FnCtx {
    is_arrow: bool,
    is_async: bool,
    is_gen: bool,
    uses_args: bool,
    strict: bool,
    /// Inside a class body or method (private names and `super`).
    in_class: bool,
}

pub struct Parser {
    lex: Lexer,
    tok: Token,
    prev_end: usize,
    fns: Vec<FnCtx>,
    no_in: bool,
    is_module: bool,
    strict: bool,
    depth: usize,
    method_depth: usize,
}

const RESERVED: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "return",
    "super",
    "switch",
    "throw",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "null",
    "true",
    "false",
    "enum",
];

const MAX_DEPTH: usize = 400;

pub fn parse(src: &str, is_module: bool) -> Result<Script, SyntaxError> {
    let mut p = Parser {
        lex: Lexer::new(src),
        tok: Token { tok: Tok::Eof, start: 0, end: 0, nl_before: false, escaped: false },
        prev_end: 0,
        fns: Vec::new(),
        no_in: false,
        is_module,
        strict: is_module,
        depth: 0,
        method_depth: 0,
    };
    let r = p.advance().and_then(|_| p.script());
    r.map_err(|message| SyntaxError { line: p.lex.line_of(p.tok.start), message })
}

fn binop(p: &str) -> Option<(BinOp, u8)> {
    Some(match p {
        "|" => (BinOp::BitOr, 4),
        "^" => (BinOp::BitXor, 5),
        "&" => (BinOp::BitAnd, 6),
        "==" => (BinOp::Eq, 7),
        "!=" => (BinOp::Ne, 7),
        "===" => (BinOp::StrictEq, 7),
        "!==" => (BinOp::StrictNe, 7),
        "<" => (BinOp::Lt, 8),
        ">" => (BinOp::Gt, 8),
        "<=" => (BinOp::Le, 8),
        ">=" => (BinOp::Ge, 8),
        "<<" => (BinOp::Shl, 9),
        ">>" => (BinOp::Shr, 9),
        ">>>" => (BinOp::UShr, 9),
        "+" => (BinOp::Add, 10),
        "-" => (BinOp::Sub, 10),
        "*" => (BinOp::Mul, 11),
        "/" => (BinOp::Div, 11),
        "%" => (BinOp::Mod, 11),
        "**" => (BinOp::Exp, 12),
        _ => return None,
    })
}

fn assign_op(p: &str) -> Option<AssignOp> {
    Some(match p {
        "=" => AssignOp::Assign,
        "+=" => AssignOp::Bin(BinOp::Add),
        "-=" => AssignOp::Bin(BinOp::Sub),
        "*=" => AssignOp::Bin(BinOp::Mul),
        "/=" => AssignOp::Bin(BinOp::Div),
        "%=" => AssignOp::Bin(BinOp::Mod),
        "**=" => AssignOp::Bin(BinOp::Exp),
        "<<=" => AssignOp::Bin(BinOp::Shl),
        ">>=" => AssignOp::Bin(BinOp::Shr),
        ">>>=" => AssignOp::Bin(BinOp::UShr),
        "&=" => AssignOp::Bin(BinOp::BitAnd),
        "|=" => AssignOp::Bin(BinOp::BitOr),
        "^=" => AssignOp::Bin(BinOp::BitXor),
        "&&=" => AssignOp::Logic(LogicOp::And),
        "||=" => AssignOp::Logic(LogicOp::Or),
        "??=" => AssignOp::Logic(LogicOp::Nullish),
        _ => return None,
    })
}

impl Parser {
    // ---- tokens ----

    fn advance(&mut self) -> R<()> {
        self.prev_end = self.tok.end;
        self.tok = self.lex.next_token()?;
        Ok(())
    }

    fn peek(&mut self) -> R<Token> {
        let t = self.lex.next_token()?;
        self.lex.reset(self.tok.end);
        Ok(t)
    }

    fn is(&self, p: &str) -> bool {
        matches!(self.tok.tok, Tok::Punct(q) if q == p)
    }

    fn eat(&mut self, p: &str) -> R<bool> {
        if self.is(p) {
            self.advance()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn expect(&mut self, p: &str) -> R<()> {
        if self.eat(p)? {
            Ok(())
        } else {
            Err(format!("expected '{}' but found {}", p, self.describe()))
        }
    }

    fn describe(&self) -> String {
        match &self.tok.tok {
            Tok::Ident(n) => format!("'{}'", n),
            Tok::Punct(p) => format!("'{}'", p),
            Tok::Num(_) | Tok::BigInt(_) => "a number".into(),
            Tok::Str(_) => "a string".into(),
            Tok::Template(..) => "a template".into(),
            Tok::Regex(..) => "a regular expression".into(),
            Tok::Private(n) => format!("'#{}'", n),
            Tok::Eof => "the end of the script".into(),
        }
    }

    fn is_kw(&self, k: &str) -> bool {
        matches!(&self.tok.tok, Tok::Ident(n) if !self.tok.escaped && n.eq_str(k))
    }

    fn eat_kw(&mut self, k: &str) -> R<bool> {
        if self.is_kw(k) {
            self.advance()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn expect_kw(&mut self, k: &str) -> R<()> {
        if self.eat_kw(k)? {
            Ok(())
        } else {
            Err(format!("expected '{}' but found {}", k, self.describe()))
        }
    }

    fn semicolon(&mut self) -> R<()> {
        if self.eat(";")? || self.is("}") || self.tok.tok == Tok::Eof || self.tok.nl_before {
            Ok(())
        } else {
            Err(format!("expected ';' but found {}", self.describe()))
        }
    }

    fn ctx(&self) -> FnCtx {
        self.fns.last().copied().unwrap_or(FnCtx {
            is_arrow: false,
            is_async: self.is_module,
            is_gen: false,
            uses_args: false,
            strict: self.strict,
            in_class: false,
        })
    }

    fn in_async(&self) -> bool {
        self.ctx().is_async
    }

    fn in_gen(&self) -> bool {
        self.ctx().is_gen
    }

    fn is_strict(&self) -> bool {
        self.ctx().strict
    }

    fn enter(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { Err("the script is nested too deeply".into()) } else { Ok(()) }
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// An identifier that may name a binding.
    fn binding_ident(&mut self) -> R<Name> {
        match &self.tok.tok {
            Tok::Ident(n) => {
                let n = n.clone();
                let s = n.to_rust();
                if !self.tok.escaped && RESERVED.contains(&s.as_str()) {
                    return Err(format!("'{}' cannot be a name", s));
                }
                if (s == "await" && self.in_async())
                    || (s == "yield" && (self.in_gen() || self.is_strict()))
                {
                    return Err(format!("'{}' cannot be a name here", s));
                }
                self.advance()?;
                Ok(n)
            }
            _ => Err(format!("expected a name but found {}", self.describe())),
        }
    }

    /// Any identifier name, keywords included (after `.`, in property keys).
    fn ident_name(&mut self) -> R<Name> {
        match &self.tok.tok {
            Tok::Ident(n) => {
                let n = n.clone();
                self.advance()?;
                Ok(n)
            }
            _ => Err(format!("expected a name but found {}", self.describe())),
        }
    }

    fn src_since(&self, start: usize) -> (usize, usize) {
        (start, self.prev_end)
    }

    // ---- scripts and statements ----

    fn script(&mut self) -> R<Script> {
        let strict = self.directives()?;
        if strict {
            self.strict = true;
        }
        let mut body = Vec::new();
        while self.tok.tok != Tok::Eof {
            body.push(Stmt::Line(self.tok.start as u32));
            body.push(self.statement_item(true)?);
        }
        Ok(Script { body, strict: self.strict, is_module: self.is_module })
    }

    /// Looks for a "use strict" directive at the start of a body.
    fn directives(&mut self) -> R<bool> {
        let mut pos = self.tok.start;
        let mut lex = Lexer::new("");
        core::mem::swap(&mut lex, &mut self.lex);
        let mut strict = false;
        // Scan string-literal statements at the start without consuming them.
        loop {
            lex.reset(pos);
            let t = lex.next_token()?;
            if let Tok::Str(s) = &t.tok {
                let n = lex.next_token()?;
                let ends =
                    matches!(n.tok, Tok::Punct(";") | Tok::Punct("}") | Tok::Eof) || n.nl_before;
                if !ends {
                    break;
                }
                if s.eq_str("use strict") && t.end - t.start == 12 {
                    strict = true;
                }
                pos = if matches!(n.tok, Tok::Punct(";")) { n.end } else { t.end };
            } else {
                break;
            }
        }
        lex.reset(self.tok.end);
        core::mem::swap(&mut lex, &mut self.lex);
        Ok(strict)
    }

    fn statement_item(&mut self, top: bool) -> R<Stmt> {
        if self.is_kw("function") {
            return Ok(Stmt::Func(self.function(false, true, false)?));
        }
        if self.is_kw("async") {
            let n = self.peek()?;
            if !n.nl_before && matches!(&n.tok, Tok::Ident(f) if f.eq_str("function")) {
                self.advance()?;
                return Ok(Stmt::Func(self.function(true, true, false)?));
            }
        }
        if self.is_kw("class") {
            return Ok(Stmt::Class(self.class(true)?));
        }
        if self.is_kw("const") || self.is_let_decl()? {
            let kind = if self.is_kw("const") { VarKind::Const } else { VarKind::Let };
            self.advance()?;
            let decls = self.declarators(kind)?;
            self.semicolon()?;
            return Ok(Stmt::Var(kind, decls));
        }
        if top && self.is_module {
            if self.is_kw("import") {
                let n = self.peek()?;
                if !matches!(n.tok, Tok::Punct("(") | Tok::Punct(".")) {
                    return self.import_decl();
                }
            }
            if self.is_kw("export") {
                return self.export_decl();
            }
        }
        self.statement()
    }

    fn is_let_decl(&mut self) -> R<bool> {
        if !self.is_kw("let") {
            return Ok(false);
        }
        let n = self.peek()?;
        Ok(match &n.tok {
            Tok::Punct("[") | Tok::Punct("{") => true,
            Tok::Ident(name) => {
                !(name.eq_str("in") || name.eq_str("instanceof") || name.eq_str("of"))
                    || !n.nl_before
            }
            _ => false,
        })
    }

    fn declarators(&mut self, kind: VarKind) -> R<Vec<(Pat, Option<Expr>)>> {
        let mut out = Vec::new();
        loop {
            let pat = self.binding_pattern()?;
            let init = if self.eat("=")? { Some(self.assign()?) } else { None };
            if init.is_none() && kind == VarKind::Const && !self.is_kw("of") && !self.is_kw("in") {
                return Err("a const needs a value".into());
            }
            out.push((pat, init));
            if !self.eat(",")? {
                break;
            }
        }
        Ok(out)
    }

    fn block_body(&mut self) -> R<Vec<Stmt>> {
        self.expect("{")?;
        let mut body = Vec::new();
        while !self.is("}") {
            if self.tok.tok == Tok::Eof {
                return Err("expected '}'".into());
            }
            body.push(Stmt::Line(self.tok.start as u32));
            body.push(self.statement_item(false)?);
        }
        self.advance()?;
        Ok(body)
    }

    fn statement(&mut self) -> R<Stmt> {
        self.enter()?;
        let r = self.statement_inner();
        self.leave();
        r
    }

    fn statement_inner(&mut self) -> R<Stmt> {
        if self.is("{") {
            return Ok(Stmt::Block(self.block_body()?));
        }
        if self.eat(";")? {
            return Ok(Stmt::Empty);
        }
        if let Tok::Ident(name) = &self.tok.tok
            && !self.tok.escaped
        {
            let name = name.to_rust();
            match name.as_str() {
                "var" => {
                    self.advance()?;
                    let d = self.declarators(VarKind::Var)?;
                    self.semicolon()?;
                    return Ok(Stmt::Var(VarKind::Var, d));
                }
                "if" => {
                    self.advance()?;
                    self.expect("(")?;
                    let c = self.expression()?;
                    self.expect(")")?;
                    let t = self.sub_statement()?;
                    let e = if self.eat_kw("else")? {
                        Some(Box::new(self.sub_statement()?))
                    } else {
                        None
                    };
                    return Ok(Stmt::If(c, Box::new(t), e));
                }
                "for" => return self.for_statement(),
                "while" => {
                    self.advance()?;
                    self.expect("(")?;
                    let c = self.expression()?;
                    self.expect(")")?;
                    return Ok(Stmt::While(c, Box::new(self.sub_statement()?)));
                }
                "do" => {
                    self.advance()?;
                    let b = self.sub_statement()?;
                    self.expect_kw("while")?;
                    self.expect("(")?;
                    let c = self.expression()?;
                    self.expect(")")?;
                    self.eat(";")?;
                    return Ok(Stmt::DoWhile(Box::new(b), c));
                }
                "return" => {
                    if self.fns.is_empty() {
                        return Err("'return' outside a function".into());
                    }
                    self.advance()?;
                    let v = if self.is(";")
                        || self.is("}")
                        || self.tok.tok == Tok::Eof
                        || self.tok.nl_before
                    {
                        None
                    } else {
                        Some(self.expression()?)
                    };
                    self.semicolon()?;
                    return Ok(Stmt::Return(v));
                }
                "break" | "continue" => {
                    self.advance()?;
                    let label = match &self.tok.tok {
                        Tok::Ident(l)
                            if !self.tok.nl_before && !RESERVED.contains(&l.to_rust().as_str()) =>
                        {
                            let l = l.clone();
                            self.advance()?;
                            Some(l)
                        }
                        _ => None,
                    };
                    self.semicolon()?;
                    return Ok(if name == "break" {
                        Stmt::Break(label)
                    } else {
                        Stmt::Continue(label)
                    });
                }
                "throw" => {
                    self.advance()?;
                    if self.tok.nl_before {
                        return Err("no line break is allowed after 'throw'".into());
                    }
                    let e = self.expression()?;
                    self.semicolon()?;
                    return Ok(Stmt::Throw(e));
                }
                "try" => return self.try_statement(),
                "switch" => return self.switch_statement(),
                "debugger" => {
                    self.advance()?;
                    self.semicolon()?;
                    return Ok(Stmt::Debugger);
                }
                "with" => return Err("'with' is not supported".into()),
                "function" => return Ok(Stmt::Func(self.function(false, true, false)?)),
                "class" => return Ok(Stmt::Class(self.class(true)?)),
                _ => {
                    if !RESERVED.contains(&name.as_str())
                        && matches!(self.peek()?.tok, Tok::Punct(":"))
                    {
                        let label = self.ident_name()?;
                        self.advance()?;
                        if self.is_kw("function") {
                            return Ok(Stmt::Labeled(
                                label,
                                Box::new(Stmt::Func(self.function(false, true, false)?)),
                            ));
                        }
                        return Ok(Stmt::Labeled(label, Box::new(self.statement()?)));
                    }
                }
            }
        }
        let e = self.expression()?;
        self.semicolon()?;
        Ok(Stmt::Expr(e))
    }

    /// The body of `if`, loops and labels: a statement, or a function in
    /// sloppy code (Annex B).
    fn sub_statement(&mut self) -> R<Stmt> {
        if self.is_kw("function") && !self.is_strict() {
            return Ok(Stmt::Block(vec![Stmt::Func(self.function(false, true, false)?)]));
        }
        if self.is_kw("const") || self.is_kw("class") || self.is_let_decl()? {
            return Err("a declaration is not allowed here".into());
        }
        self.statement()
    }

    fn for_statement(&mut self) -> R<Stmt> {
        self.advance()?;
        let is_await = if self.is_kw("await") && self.in_async() {
            self.advance()?;
            true
        } else {
            false
        };
        self.expect("(")?;
        let mut init = None;
        if self.is(";") {
        } else if self.is_kw("var") || self.is_kw("const") || self.is_let_decl()? {
            let kind = if self.is_kw("var") {
                VarKind::Var
            } else if self.is_kw("const") {
                VarKind::Const
            } else {
                VarKind::Let
            };
            self.advance()?;
            let save = self.no_in;
            self.no_in = true;
            let pat = self.binding_pattern()?;
            if self.is_kw("of") || self.is_kw("in") {
                self.no_in = save;
                return self.for_in_of(ForHead::Var(kind, pat), is_await);
            }
            let mut decls = Vec::new();
            let first = if self.eat("=")? { Some(self.assign()?) } else { None };
            decls.push((pat, first));
            while self.eat(",")? {
                let p = self.binding_pattern()?;
                let i = if self.eat("=")? { Some(self.assign()?) } else { None };
                decls.push((p, i));
            }
            self.no_in = save;
            init = Some(ForInit::Var(kind, decls));
        } else {
            let save = self.no_in;
            self.no_in = true;
            let starts_with_let = self.is_kw("let");
            let async_arrow_ok = !self.is_kw("async");
            let e = self.expression()?;
            self.no_in = save;
            if self.is_kw("of")
                && !(starts_with_let)
                && (async_arrow_ok || !matches!(e, Expr::Ident(_)))
            {
                let pat = self.pattern_from(e)?;
                return self.for_in_of(ForHead::Pat(pat), is_await);
            }
            if self.is_kw("in") {
                let pat = self.pattern_from(e)?;
                return self.for_in_of(ForHead::Pat(pat), is_await);
            }
            init = Some(ForInit::Expr(e));
        }
        self.expect(";")?;
        let test = if self.is(";") { None } else { Some(self.expression()?) };
        self.expect(";")?;
        let update = if self.is(")") { None } else { Some(self.expression()?) };
        self.expect(")")?;
        let body = self.sub_statement()?;
        Ok(Stmt::For(init, test, update, Box::new(body)))
    }

    fn for_in_of(&mut self, head: ForHead, is_await: bool) -> R<Stmt> {
        let of = self.is_kw("of");
        self.advance()?;
        let obj = if of { self.assign()? } else { self.expression()? };
        self.expect(")")?;
        let body = Box::new(self.sub_statement()?);
        Ok(if of { Stmt::ForOf(head, obj, body, is_await) } else { Stmt::ForIn(head, obj, body) })
    }

    fn try_statement(&mut self) -> R<Stmt> {
        self.advance()?;
        let block = self.block_body()?;
        let mut handler = None;
        if self.eat_kw("catch")? {
            let param = if self.eat("(")? {
                let p = self.binding_pattern()?;
                self.expect(")")?;
                Some(p)
            } else {
                None
            };
            handler = Some((param, self.block_body()?));
        }
        let finalizer = if self.eat_kw("finally")? { Some(self.block_body()?) } else { None };
        if handler.is_none() && finalizer.is_none() {
            return Err("'try' needs 'catch' or 'finally'".into());
        }
        Ok(Stmt::Try(block, handler, finalizer))
    }

    fn switch_statement(&mut self) -> R<Stmt> {
        self.advance()?;
        self.expect("(")?;
        let d = self.expression()?;
        self.expect(")")?;
        self.expect("{")?;
        let mut cases = Vec::new();
        let mut seen_default = false;
        while !self.eat("}")? {
            let test = if self.eat_kw("case")? {
                Some(self.expression()?)
            } else if self.eat_kw("default")? {
                if seen_default {
                    return Err("more than one 'default' in a switch".into());
                }
                seen_default = true;
                None
            } else {
                return Err(format!("expected 'case' but found {}", self.describe()));
            };
            self.expect(":")?;
            let mut body = Vec::new();
            while !self.is_kw("case") && !self.is_kw("default") && !self.is("}") {
                if self.tok.tok == Tok::Eof {
                    return Err("expected '}'".into());
                }
                body.push(Stmt::Line(self.tok.start as u32));
                body.push(self.statement_item(false)?);
            }
            cases.push((test, body));
        }
        Ok(Stmt::Switch(d, cases))
    }

    fn module_string(&mut self) -> R<JsStr> {
        match &self.tok.tok {
            Tok::Str(s) => {
                let s = s.clone();
                self.advance()?;
                Ok(s)
            }
            _ => Err(format!("expected a module name but found {}", self.describe())),
        }
    }

    fn module_export_name(&mut self) -> R<JsStr> {
        if let Tok::Str(s) = &self.tok.tok {
            let s = s.clone();
            self.advance()?;
            return Ok(s);
        }
        self.ident_name()
    }

    fn import_decl(&mut self) -> R<Stmt> {
        self.advance()?;
        let mut names = Vec::new();
        if let Tok::Str(_) = self.tok.tok {
            let from = self.module_string()?;
            self.semicolon()?;
            return Ok(Stmt::Import(Import { from, names }));
        }
        if matches!(self.tok.tok, Tok::Ident(_)) {
            let local = self.binding_ident()?;
            names.push((Some(JsStr::from("default")), local));
            if !self.eat(",")? {
                self.expect_kw("from")?;
                let from = self.module_string()?;
                self.semicolon()?;
                return Ok(Stmt::Import(Import { from, names }));
            }
        }
        if self.eat("*")? {
            self.expect_kw("as")?;
            names.push((None, self.binding_ident()?));
        } else {
            self.expect("{")?;
            while !self.eat("}")? {
                let imported = self.module_export_name()?;
                let local =
                    if self.eat_kw("as")? { self.binding_ident()? } else { imported.clone() };
                names.push((Some(imported), local));
                if !self.eat(",")? {
                    self.expect("}")?;
                    break;
                }
            }
        }
        self.expect_kw("from")?;
        let from = self.module_string()?;
        self.semicolon()?;
        Ok(Stmt::Import(Import { from, names }))
    }

    fn export_decl(&mut self) -> R<Stmt> {
        self.advance()?;
        if self.eat_kw("default")? {
            let s = if self.is_kw("function") {
                Stmt::Func(self.function(false, true, true)?)
            } else if self.is_kw("async")
                && matches!(&self.peek()?.tok, Tok::Ident(f) if f.eq_str("function"))
            {
                self.advance()?;
                Stmt::Func(self.function(true, true, true)?)
            } else if self.is_kw("class") {
                Stmt::Class(self.class_maybe_anonymous()?)
            } else {
                let e = self.assign()?;
                self.semicolon()?;
                Stmt::Expr(e)
            };
            return Ok(Stmt::Export(Export::Default(Box::new(s))));
        }
        if self.eat("*")? {
            let ns = if self.eat_kw("as")? { Some(self.module_export_name()?) } else { None };
            self.expect_kw("from")?;
            let from = self.module_string()?;
            self.semicolon()?;
            return Ok(Stmt::Export(Export::All(ns, from)));
        }
        if self.eat("{")? {
            let mut names = Vec::new();
            while !self.eat("}")? {
                let local = self.module_export_name()?;
                let exported =
                    if self.eat_kw("as")? { self.module_export_name()? } else { local.clone() };
                names.push((local, exported));
                if !self.eat(",")? {
                    self.expect("}")?;
                    break;
                }
            }
            let from = if self.eat_kw("from")? { Some(self.module_string()?) } else { None };
            self.semicolon()?;
            return Ok(Stmt::Export(Export::Names(names, from)));
        }
        let decl = self.statement_item(false)?;
        match decl {
            Stmt::Var(..) | Stmt::Func(_) | Stmt::Class(_) => {
                Ok(Stmt::Export(Export::Decl(Box::new(decl))))
            }
            _ => Err("expected a declaration after 'export'".into()),
        }
    }

    // ---- functions and classes ----

    /// `function` [`*`] name? `(` params `)` `{` body `}`; at `function`.
    fn function(&mut self, is_async: bool, is_decl: bool, name_optional: bool) -> R<Rc<Func>> {
        let start = self.tok.start;
        self.expect_kw("function")?;
        let is_gen = self.eat("*")?;
        let name = if matches!(self.tok.tok, Tok::Ident(_)) && !self.is("(") {
            // The name of a function expression is bound in its own context.
            if is_decl {
                Some(self.binding_ident()?)
            } else {
                let save = self.fns.len();
                self.fns.push(FnCtx {
                    is_arrow: false,
                    is_async,
                    is_gen,
                    uses_args: false,
                    strict: self.is_strict(),
                    in_class: self.ctx().in_class,
                });
                let n = self.binding_ident();
                self.fns.truncate(save);
                Some(n?)
            }
        } else if is_decl && !name_optional {
            return Err("a function declaration needs a name".into());
        } else {
            None
        };
        let mut f = self.function_rest(name, FuncKind::Normal, is_async, is_gen, start)?;
        f.is_expr = !is_decl;
        Ok(Rc::new(f))
    }

    /// Parameters and body, from `(`.
    fn function_rest(
        &mut self,
        name: Option<Name>,
        kind: FuncKind,
        is_async: bool,
        is_gen: bool,
        start: usize,
    ) -> R<Func> {
        let in_class = self.ctx().in_class
            || matches!(kind, FuncKind::ClassConstructor | FuncKind::DerivedConstructor);
        self.fns.push(FnCtx {
            is_arrow: false,
            is_async,
            is_gen,
            uses_args: false,
            strict: self.is_strict(),
            in_class,
        });
        let r = self.function_rest_inner(name, kind, is_async, is_gen, start);
        self.fns.pop();
        r
    }

    fn function_rest_inner(
        &mut self,
        name: Option<Name>,
        kind: FuncKind,
        is_async: bool,
        is_gen: bool,
        start: usize,
    ) -> R<Func> {
        self.enter()?;
        self.expect("(")?;
        let (params, rest) = self.params()?;
        let simple_params = rest.is_none() && params.iter().all(|p| matches!(p, Pat::Ident(_)));
        let save_no_in = self.no_in;
        self.no_in = false;
        if !self.is("{") {
            return Err(format!("expected '{{' but found {}", self.describe()));
        }
        let strict = self.lookahead_body_strict()?;
        if strict && let Some(c) = self.fns.last_mut() {
            c.strict = true;
        }
        let body = self.block_body()?;
        self.no_in = save_no_in;
        self.leave();
        let ctx = self.ctx();
        Ok(Func {
            name,
            params,
            rest,
            body,
            expr_body: None,
            kind,
            is_async,
            is_gen,
            strict: ctx.strict,
            simple_params,
            uses_arguments: ctx.uses_args,
            src: self.src_since(start),
            is_expr: false,
        })
    }

    /// Whether the body at `{` starts with "use strict".
    fn lookahead_body_strict(&mut self) -> R<bool> {
        let save_tok = self.tok.clone();
        let save_prev = self.prev_end;
        self.advance()?;
        let s = self.directives()?;
        self.lex.reset(save_tok.start);
        self.tok = self.lex.next_token()?;
        self.prev_end = save_prev;
        Ok(s)
    }

    fn params(&mut self) -> R<(Vec<Pat>, Option<Pat>)> {
        let mut params = Vec::new();
        let mut rest = None;
        while !self.eat(")")? {
            if self.eat("...")? {
                rest = Some(self.binding_pattern()?);
                self.eat(",")?;
                self.expect(")")?;
                break;
            }
            params.push(self.binding_element()?);
            if !self.eat(",")? {
                self.expect(")")?;
                break;
            }
        }
        Ok((params, rest))
    }

    fn binding_element(&mut self) -> R<Pat> {
        let p = self.binding_pattern()?;
        if self.eat("=")? {
            let d = self.assign()?;
            return Ok(Pat::Default(Box::new(p), Box::new(d)));
        }
        Ok(p)
    }

    fn binding_pattern(&mut self) -> R<Pat> {
        if self.eat("[")? {
            let mut items = Vec::new();
            let mut rest = None;
            while !self.eat("]")? {
                if self.eat(",")? {
                    items.push(None);
                    continue;
                }
                if self.eat("...")? {
                    rest = Some(Box::new(self.binding_pattern()?));
                    self.expect("]")?;
                    break;
                }
                items.push(Some(self.binding_element()?));
                if !self.eat(",")? {
                    self.expect("]")?;
                    break;
                }
            }
            return Ok(Pat::Array(items, rest));
        }
        if self.eat("{")? {
            let mut props = Vec::new();
            let mut rest = None;
            while !self.eat("}")? {
                if self.eat("...")? {
                    rest = Some(Box::new(Pat::Ident(self.binding_ident()?)));
                    self.eat(",")?;
                    self.expect("}")?;
                    break;
                }
                let key = self.prop_key()?;
                let value = if self.eat(":")? {
                    self.binding_element()?
                } else {
                    let PropName::Name(n) = &key else {
                        return Err("expected ':' in a pattern".into());
                    };
                    let p = Pat::Ident(n.clone());
                    if self.eat("=")? {
                        Pat::Default(Box::new(p), Box::new(self.assign()?))
                    } else {
                        p
                    }
                };
                props.push((key, value));
                if !self.eat(",")? {
                    self.expect("}")?;
                    break;
                }
            }
            return Ok(Pat::Object(props, rest));
        }
        Ok(Pat::Ident(self.binding_ident()?))
    }

    fn prop_key(&mut self) -> R<PropName> {
        let k = match &self.tok.tok {
            Tok::Ident(n) => PropName::Name(n.clone()),
            Tok::Str(s) => PropName::Name(s.clone()),
            Tok::Num(n) => PropName::Name(JsStr::from(crate::number::to_string(*n))),
            Tok::BigInt(s) => PropName::Name(s.clone()),
            Tok::Private(n) => {
                if !self.ctx().in_class {
                    return Err("private names exist only in classes".into());
                }
                PropName::Private(n.clone())
            }
            Tok::Punct("[") => {
                self.advance()?;
                let save = self.no_in;
                self.no_in = false;
                let e = self.assign()?;
                self.no_in = save;
                self.expect("]")?;
                return Ok(PropName::Computed(Box::new(e)));
            }
            _ => return Err(format!("expected a property name but found {}", self.describe())),
        };
        self.advance()?;
        Ok(k)
    }

    fn class_maybe_anonymous(&mut self) -> R<Rc<Class>> {
        self.class(false)
    }

    /// `class` name? (`extends` expr)? `{` members `}`.
    fn class(&mut self, need_name: bool) -> R<Rc<Class>> {
        let start = self.tok.start;
        self.expect_kw("class")?;
        let save_strict = self.strict;
        let name = if matches!(self.tok.tok, Tok::Ident(_)) && !self.is_kw("extends") {
            Some(self.binding_ident()?)
        } else if need_name && !self.is_module {
            return Err("a class declaration needs a name".into());
        } else {
            None
        };
        let heritage = if self.eat_kw("extends")? { Some(self.lhs()?) } else { None };
        // Class bodies are strict and may use private names and `super`.
        let outer = self.ctx();
        self.fns.push(FnCtx { in_class: true, strict: true, ..outer });
        let r = self.class_body(name, heritage, start);
        self.fns.pop();
        self.strict = save_strict;
        r
    }

    fn class_body(
        &mut self,
        name: Option<Name>,
        heritage: Option<Expr>,
        start: usize,
    ) -> R<Rc<Class>> {
        self.expect("{")?;
        let mut ctor = None;
        let mut members = Vec::new();
        while !self.eat("}")? {
            if self.eat(";")? {
                continue;
            }
            let mstart = self.tok.start;
            let mut is_static = false;
            if self.is_kw("static") {
                let n = self.peek()?;
                if !matches!(
                    n.tok,
                    Tok::Punct("(") | Tok::Punct("=") | Tok::Punct(";") | Tok::Punct("}")
                ) {
                    self.advance()?;
                    is_static = true;
                    if self.is("{") {
                        let mut f = self.function_rest_block(FuncKind::ClassStatic, mstart)?;
                        f.name = None;
                        members.push(ClassMember {
                            key: PropName::Name(JsStr::from("")),
                            is_static: true,
                            kind: MemberKind::StaticBlock,
                            value: Some(Rc::new(f)),
                        });
                        continue;
                    }
                }
            }
            let (mut is_async, mut is_gen, mut accessor) = (false, false, None);
            if self.is_kw("async") {
                let n = self.peek()?;
                if !n.nl_before
                    && !matches!(
                        n.tok,
                        Tok::Punct("(") | Tok::Punct("=") | Tok::Punct(";") | Tok::Punct("}")
                    )
                {
                    self.advance()?;
                    is_async = true;
                }
            }
            if self.eat("*")? {
                is_gen = true;
            }
            if !is_async && !is_gen && (self.is_kw("get") || self.is_kw("set")) {
                let n = self.peek()?;
                if !matches!(
                    n.tok,
                    Tok::Punct("(") | Tok::Punct("=") | Tok::Punct(";") | Tok::Punct("}")
                ) {
                    accessor = Some(self.is_kw("get"));
                    self.advance()?;
                }
            }
            let key = self.prop_key()?;
            if self.is("(") {
                let is_ctor =
                    !is_static && matches!(&key, PropName::Name(n) if n.eq_str("constructor"));
                if is_ctor {
                    let kind = if heritage.is_some() {
                        FuncKind::DerivedConstructor
                    } else {
                        FuncKind::ClassConstructor
                    };
                    let f = self.function_rest(name.clone(), kind, false, false, start)?;
                    ctor = Some(Rc::new(f));
                    continue;
                }
                let kind = match accessor {
                    Some(true) => FuncKind::Getter,
                    Some(false) => FuncKind::Setter,
                    None => FuncKind::Method,
                };
                let f = self.function_rest(None, kind, is_async, is_gen, mstart)?;
                let mk = match accessor {
                    Some(true) => MemberKind::Get,
                    Some(false) => MemberKind::Set,
                    None => MemberKind::Method,
                };
                members.push(ClassMember { key, is_static, kind: mk, value: Some(Rc::new(f)) });
                continue;
            }
            // A field, with an optional initializer evaluated per instance.
            let value = if self.eat("=")? {
                let fstart = self.tok.start;
                self.fns.push(FnCtx {
                    is_arrow: false,
                    is_async: false,
                    is_gen: false,
                    uses_args: false,
                    strict: true,
                    in_class: true,
                });
                let e = self.assign();
                self.fns.pop();
                let e = e?;
                Some(Rc::new(Func {
                    name: None,
                    params: Vec::new(),
                    rest: None,
                    body: Vec::new(),
                    expr_body: Some(e),
                    kind: FuncKind::FieldInit,
                    is_async: false,
                    is_gen: false,
                    strict: true,
                    simple_params: true,
                    uses_arguments: false,
                    src: self.src_since(fstart),
                    is_expr: false,
                }))
            } else {
                None
            };
            self.semicolon()?;
            members.push(ClassMember { key, is_static, kind: MemberKind::Field, value });
        }
        Ok(Rc::new(Class { name, heritage, ctor, members, src: self.src_since(start) }))
    }

    /// A static block's body as a function with no parameters.
    fn function_rest_block(&mut self, kind: FuncKind, start: usize) -> R<Func> {
        self.fns.push(FnCtx {
            is_arrow: false,
            is_async: false,
            is_gen: false,
            uses_args: false,
            strict: true,
            in_class: true,
        });
        let body = self.block_body();
        self.fns.pop();
        Ok(Func {
            name: None,
            params: Vec::new(),
            rest: None,
            body: body?,
            expr_body: None,
            kind,
            is_async: false,
            is_gen: false,
            strict: true,
            simple_params: true,
            uses_arguments: false,
            src: self.src_since(start),
            is_expr: false,
        })
    }

    /// An arrow function after its parameters, at `=>`.
    fn arrow(
        &mut self,
        params: Vec<Pat>,
        rest: Option<Pat>,
        is_async: bool,
        start: usize,
    ) -> R<Expr> {
        if self.tok.nl_before {
            return Err("no line break is allowed before '=>'".into());
        }
        self.expect("=>")?;
        let outer = self.ctx();
        self.fns.push(FnCtx {
            is_arrow: true,
            is_async,
            is_gen: false,
            uses_args: false,
            strict: outer.strict,
            in_class: outer.in_class,
        });
        let r = self.arrow_body(params, rest, is_async, start);
        let inner = self.fns.pop();
        // `arguments` in an arrow is the enclosing function's.
        if inner.is_some_and(|c| c.uses_args) {
            self.mark_arguments();
        }
        r
    }

    fn arrow_body(
        &mut self,
        params: Vec<Pat>,
        rest: Option<Pat>,
        is_async: bool,
        start: usize,
    ) -> R<Expr> {
        let simple_params = rest.is_none() && params.iter().all(|p| matches!(p, Pat::Ident(_)));
        let (body, expr_body) = if self.is("{") {
            if self.lookahead_body_strict()?
                && let Some(c) = self.fns.last_mut()
            {
                c.strict = true;
            }
            let save = self.no_in;
            self.no_in = false;
            let b = self.block_body()?;
            self.no_in = save;
            (b, None)
        } else {
            (Vec::new(), Some(self.assign()?))
        };
        Ok(Expr::Function(Rc::new(Func {
            name: None,
            params,
            rest,
            body,
            expr_body,
            kind: FuncKind::Arrow,
            is_async,
            is_gen: false,
            strict: self.ctx().strict,
            simple_params,
            uses_arguments: false,
            src: self.src_since(start),
            is_expr: true,
        })))
    }

    fn mark_arguments(&mut self) {
        for c in self.fns.iter_mut().rev() {
            c.uses_args = true;
            if !c.is_arrow {
                break;
            }
        }
    }

    // ---- expressions ----

    pub fn expression(&mut self) -> R<Expr> {
        let e = self.assign()?;
        if self.is(",") {
            let mut v = vec![e];
            while self.eat(",")? {
                v.push(self.assign()?);
            }
            return Ok(Expr::Seq(v));
        }
        Ok(e)
    }

    fn assign(&mut self) -> R<Expr> {
        self.enter()?;
        let r = self.assign_inner();
        self.leave();
        r
    }

    fn assign_inner(&mut self) -> R<Expr> {
        let start = self.tok.start;
        // Arrow functions with a single name parameter: `x => ...`, `async x => ...`.
        if let Tok::Ident(n) = &self.tok.tok {
            let n = n.clone();
            if self.is_kw("yield") && self.in_gen() {
                return self.yield_expr();
            }
            let next = self.peek()?;
            if matches!(next.tok, Tok::Punct("=>")) && !RESERVED.contains(&n.to_rust().as_str()) {
                let name = self.binding_ident()?;
                return self.arrow(vec![Pat::Ident(name)], None, false, start);
            }
            if self.is_kw("async")
                && !next.nl_before
                && let Tok::Ident(_) = &next.tok
                && !matches!(&next.tok, Tok::Ident(f) if f.eq_str("function"))
            {
                // `async x => ...`
                self.advance()?;
                let save = self.fns.len();
                self.fns.push(FnCtx { is_async: true, ..self.ctx() });
                let name = self.binding_ident();
                self.fns.truncate(save);
                let name = name?;
                if !self.is("=>") {
                    return Err("expected '=>'".into());
                }
                return self.arrow(vec![Pat::Ident(name)], None, true, start);
            }
        }
        let lhs = self.conditional()?;
        // `async (a) => ...`: parsed as a call, then converted.
        if self.is("=>") {
            return match lhs {
                Expr::Call(callee, args, false) if matches!(&*callee, Expr::Ident(n) if n.eq_str("async")) =>
                {
                    let items = args
                        .into_iter()
                        .map(|a| match a {
                            ArrayItem::Item(e) => Ok(e),
                            ArrayItem::Spread(e) => Ok(Expr::Spread(Box::new(e))),
                            ArrayItem::Hole => Err(String::from("bad parameter list")),
                        })
                        .collect::<R<Vec<_>>>()?;
                    let (p, r) = self.params_from(items)?;
                    self.arrow(p, r, true, start)
                }
                _ => Err("unexpected '=>'".into()),
            };
        }
        if let Tok::Punct(p) = self.tok.tok
            && let Some(op) = assign_op(p)
        {
            let target = if op == AssignOp::Assign {
                self.pattern_from(lhs)?
            } else {
                match lhs {
                    Expr::Ident(n) => Pat::Ident(n),
                    e @ (Expr::Member(_, _, false)
                    | Expr::Index(_, _, false)
                    | Expr::PrivateMember(_, _, false)
                    | Expr::SuperMember(_)
                    | Expr::SuperIndex(_)) => Pat::Expr(Box::new(e)),
                    _ => return Err("invalid assignment target".into()),
                }
            };
            self.advance()?;
            let value = self.assign()?;
            return Ok(Expr::Assign(op, Box::new(target), Box::new(value)));
        }
        Ok(lhs)
    }

    fn params_from(&mut self, items: Vec<Expr>) -> R<(Vec<Pat>, Option<Pat>)> {
        let mut params = Vec::new();
        let mut rest = None;
        let n = items.len();
        for (i, e) in items.into_iter().enumerate() {
            if let Expr::Spread(inner) = e {
                if i != n - 1 {
                    return Err("a rest parameter must be last".into());
                }
                rest = Some(self.pattern_from(*inner)?);
            } else {
                let p = self.pattern_from(e)?;
                if matches!(p, Pat::Expr(_)) {
                    return Err("invalid parameter".into());
                }
                params.push(p);
            }
        }
        Ok((params, rest))
    }

    /// Converts an expression to an assignment or binding pattern.
    fn pattern_from(&mut self, e: Expr) -> R<Pat> {
        Ok(match e {
            Expr::Ident(n) => {
                if self.is_strict() && (n.eq_str("eval") || n.eq_str("arguments")) {
                    return Err(format!("cannot assign to '{}'", n));
                }
                Pat::Ident(n)
            }
            e @ (Expr::Member(_, _, false)
            | Expr::Index(_, _, false)
            | Expr::PrivateMember(_, _, false)
            | Expr::SuperMember(_)
            | Expr::SuperIndex(_)) => Pat::Expr(Box::new(e)),
            Expr::Assign(AssignOp::Assign, p, d) => Pat::Default(p, d),
            Expr::Array(items) => {
                let mut out = Vec::new();
                let mut rest = None;
                let n = items.len();
                for (i, it) in items.into_iter().enumerate() {
                    match it {
                        ArrayItem::Hole => out.push(None),
                        ArrayItem::Item(e) => out.push(Some(self.pattern_from(e)?)),
                        ArrayItem::Spread(e) => {
                            if i != n - 1 {
                                return Err("a rest element must be last".into());
                            }
                            rest = Some(Box::new(self.pattern_from(e)?));
                        }
                    }
                }
                Pat::Array(out, rest)
            }
            Expr::Object(props) => {
                let mut out = Vec::new();
                let mut rest = None;
                for p in props {
                    match p.kind {
                        PropKind::Init => out.push((p.key, self.pattern_from(p.value)?)),
                        PropKind::Shorthand => out.push((p.key, self.pattern_from(p.value)?)),
                        PropKind::Spread => rest = Some(Box::new(self.pattern_from(p.value)?)),
                        _ => return Err("invalid destructuring pattern".into()),
                    }
                }
                Pat::Object(out, rest)
            }
            _ => return Err("invalid assignment target".into()),
        })
    }

    fn yield_expr(&mut self) -> R<Expr> {
        self.advance()?;
        if self.tok.nl_before
            || matches!(
                self.tok.tok,
                Tok::Punct(")")
                    | Tok::Punct("]")
                    | Tok::Punct("}")
                    | Tok::Punct(",")
                    | Tok::Punct(";")
                    | Tok::Punct(":")
                    | Tok::Eof
            )
            || self.is_kw("in")
        {
            return Ok(Expr::Yield(None, false));
        }
        let delegate = self.eat("*")?;
        let arg = self.assign()?;
        Ok(Expr::Yield(Some(Box::new(arg)), delegate))
    }

    fn conditional(&mut self) -> R<Expr> {
        let c = self.nullish_or()?;
        if self.eat("?")? {
            let save = self.no_in;
            self.no_in = false;
            let a = self.assign()?;
            self.no_in = save;
            self.expect(":")?;
            let b = self.assign()?;
            return Ok(Expr::Cond(Box::new(c), Box::new(a), Box::new(b)));
        }
        Ok(c)
    }

    fn nullish_or(&mut self) -> R<Expr> {
        let mut l = self.logical_and()?;
        loop {
            if self.eat("||")? {
                let r = self.logical_and()?;
                l = Expr::Logical(LogicOp::Or, Box::new(l), Box::new(r));
            } else if self.eat("??")? {
                let r = self.logical_and()?;
                l = Expr::Logical(LogicOp::Nullish, Box::new(l), Box::new(r));
            } else {
                return Ok(l);
            }
        }
    }

    fn logical_and(&mut self) -> R<Expr> {
        let mut l = self.binary(0)?;
        while self.eat("&&")? {
            let r = self.binary(0)?;
            l = Expr::Logical(LogicOp::And, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn current_binop(&self) -> Option<(BinOp, u8)> {
        match &self.tok.tok {
            Tok::Punct(p) => binop(p),
            Tok::Ident(n) if !self.tok.escaped => {
                if n.eq_str("instanceof") {
                    Some((BinOp::InstanceOf, 8))
                } else if n.eq_str("in") && !self.no_in {
                    Some((BinOp::In, 8))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Binary operators by precedence climbing (`**` is right-associative).
    fn binary(&mut self, min: u8) -> R<Expr> {
        self.enter()?;
        // `#x in obj`
        let mut l = if let Tok::Private(n) = &self.tok.tok {
            let n = n.clone();
            self.advance()?;
            if !self.is_kw("in") {
                return Err("expected 'in' after a private name".into());
            }
            self.advance()?;
            let r = self.binary(9)?;
            Expr::PrivateIn(n, Box::new(r))
        } else {
            let unary_start = matches!(
                self.tok.tok,
                Tok::Punct("!") | Tok::Punct("-") | Tok::Punct("+") | Tok::Punct("~")
            ) || self.is_kw("typeof")
                || self.is_kw("void")
                || self.is_kw("delete")
                || (self.is_kw("await") && self.in_async());
            let e = self.unary()?;
            if unary_start && matches!(self.tok.tok, Tok::Punct("**")) {
                return Err("parenthesize a unary operator before '**'".into());
            }
            e
        };
        while let Some((op, prec)) = self.current_binop() {
            if prec <= min {
                break;
            }
            self.advance()?;
            let r = if op == BinOp::Exp { self.binary(prec - 1)? } else { self.binary(prec)? };
            l = Expr::Binary(op, Box::new(l), Box::new(r));
        }
        self.leave();
        Ok(l)
    }

    fn unary(&mut self) -> R<Expr> {
        let op = match &self.tok.tok {
            Tok::Punct("!") => Some(UnOp::Not),
            Tok::Punct("-") => Some(UnOp::Neg),
            Tok::Punct("+") => Some(UnOp::Plus),
            Tok::Punct("~") => Some(UnOp::BitNot),
            Tok::Ident(n) if !self.tok.escaped && n.eq_str("typeof") => Some(UnOp::Typeof),
            Tok::Ident(n) if !self.tok.escaped && n.eq_str("void") => Some(UnOp::Void),
            Tok::Ident(n) if !self.tok.escaped && n.eq_str("delete") => Some(UnOp::Delete),
            _ => None,
        };
        if let Some(op) = op {
            self.advance()?;
            self.enter()?;
            let e = self.unary()?;
            self.leave();
            if op == UnOp::Delete && self.is_strict() && matches!(e, Expr::Ident(_)) {
                return Err("cannot delete a name in strict code".into());
            }
            return Ok(Expr::Unary(op, Box::new(e)));
        }
        if self.is("++") || self.is("--") {
            let inc = self.is("++");
            self.advance()?;
            let e = self.unary()?;
            self.check_update_target(&e)?;
            return Ok(Expr::Update(inc, true, Box::new(e)));
        }
        if self.is_kw("await") && self.in_async() {
            self.advance()?;
            let e = self.unary()?;
            return Ok(Expr::Await(Box::new(e)));
        }
        let e = self.lhs()?;
        if (self.is("++") || self.is("--")) && !self.tok.nl_before {
            let inc = self.is("++");
            self.check_update_target(&e)?;
            self.advance()?;
            return Ok(Expr::Update(inc, false, Box::new(e)));
        }
        Ok(e)
    }

    fn check_update_target(&self, e: &Expr) -> R<()> {
        match e {
            Expr::Ident(_)
            | Expr::Member(_, _, false)
            | Expr::Index(_, _, false)
            | Expr::PrivateMember(_, _, false)
            | Expr::SuperMember(_)
            | Expr::SuperIndex(_) => Ok(()),
            _ => Err("invalid target for '++' or '--'".into()),
        }
    }

    fn arguments(&mut self) -> R<Vec<ArrayItem>> {
        self.expect("(")?;
        let save = self.no_in;
        self.no_in = false;
        let mut args = Vec::new();
        while !self.eat(")")? {
            if self.eat("...")? {
                args.push(ArrayItem::Spread(self.assign()?));
            } else {
                args.push(ArrayItem::Item(self.assign()?));
            }
            if !self.eat(",")? {
                self.expect(")")?;
                break;
            }
        }
        self.no_in = save;
        Ok(args)
    }

    /// Member accesses, calls, `new`, optional chains, tagged templates.
    fn lhs(&mut self) -> R<Expr> {
        self.enter()?;
        let start = self.tok.start;
        let mut e = if self.is_kw("new") {
            self.new_expr()?
        } else if self.is_kw("super") {
            self.super_expr()?
        } else if self.is_kw("import") {
            self.advance()?;
            if self.eat(".")? {
                let m = self.ident_name()?;
                if !m.eq_str("meta") || !self.is_module {
                    return Err("'import.meta' is only allowed in modules".into());
                }
                Expr::ImportMeta
            } else {
                self.expect("(")?;
                let a = self.assign()?;
                self.eat(",")?;
                self.expect(")")?;
                Expr::Import(Box::new(a))
            }
        } else {
            self.primary()?
        };
        let mut chain = false;
        loop {
            if self.eat(".")? {
                if let Tok::Private(n) = &self.tok.tok {
                    let n = n.clone();
                    self.advance()?;
                    e = Expr::PrivateMember(Box::new(e), n, false);
                } else {
                    let n = self.ident_name()?;
                    e = Expr::Member(Box::new(e), n, false);
                }
            } else if self.eat("?.")? {
                chain = true;
                if self.is("(") {
                    let args = self.arguments()?;
                    e = Expr::Call(Box::new(e), args, true);
                } else if self.eat("[")? {
                    let save = self.no_in;
                    self.no_in = false;
                    let i = self.expression()?;
                    self.no_in = save;
                    self.expect("]")?;
                    e = Expr::Index(Box::new(e), Box::new(i), true);
                } else if let Tok::Private(n) = &self.tok.tok {
                    let n = n.clone();
                    self.advance()?;
                    e = Expr::PrivateMember(Box::new(e), n, true);
                } else {
                    let n = self.ident_name()?;
                    e = Expr::Member(Box::new(e), n, true);
                }
            } else if self.eat("[")? {
                let save = self.no_in;
                self.no_in = false;
                let i = self.expression()?;
                self.no_in = save;
                self.expect("]")?;
                e = Expr::Index(Box::new(e), Box::new(i), false);
            } else if self.is("(") {
                let args = self.arguments()?;
                e = Expr::Call(Box::new(e), args, false);
            } else if let Tok::Template(..) = self.tok.tok {
                if chain {
                    return Err("a tagged template cannot follow an optional chain".into());
                }
                let (site, exprs) = self.template_parts(true)?;
                e = Expr::Tagged(Box::new(e), Rc::new(site), exprs);
            } else {
                break;
            }
        }
        let _ = start;
        self.leave();
        Ok(if chain { Expr::Chain(Box::new(e)) } else { e })
    }

    fn super_expr(&mut self) -> R<Expr> {
        self.advance()?;
        if !self.ctx().in_class && !self.fns.iter().any(|c| c.in_class) && !self.in_object_method()
        {
            return Err("'super' is only allowed in methods".into());
        }
        if self.is("(") {
            let args = self.arguments()?;
            return Ok(Expr::SuperCall(args));
        }
        if self.eat(".")? {
            return Ok(Expr::SuperMember(self.ident_name()?));
        }
        if self.eat("[")? {
            let i = self.expression()?;
            self.expect("]")?;
            return Ok(Expr::SuperIndex(Box::new(i)));
        }
        Err("expected '.', '[' or '(' after 'super'".into())
    }

    fn in_object_method(&self) -> bool {
        self.method_depth > 0
    }

    fn new_expr(&mut self) -> R<Expr> {
        self.advance()?;
        if self.eat(".")? {
            let t = self.ident_name()?;
            if !t.eq_str("target") {
                return Err("expected 'new.target'".into());
            }
            return Ok(Expr::NewTarget);
        }
        let mut callee = if self.is_kw("new") {
            self.new_expr()?
        } else if self.is_kw("super") {
            return Err("'new super' is not allowed".into());
        } else if self.is_kw("import") {
            return Err("'new import' is not allowed".into());
        } else {
            self.primary()?
        };
        loop {
            if self.eat(".")? {
                if let Tok::Private(n) = &self.tok.tok {
                    let n = n.clone();
                    self.advance()?;
                    callee = Expr::PrivateMember(Box::new(callee), n, false);
                } else {
                    let n = self.ident_name()?;
                    callee = Expr::Member(Box::new(callee), n, false);
                }
            } else if self.eat("[")? {
                let i = self.expression()?;
                self.expect("]")?;
                callee = Expr::Index(Box::new(callee), Box::new(i), false);
            } else if let Tok::Template(..) = self.tok.tok {
                let (site, exprs) = self.template_parts(true)?;
                callee = Expr::Tagged(Box::new(callee), Rc::new(site), exprs);
            } else {
                break;
            }
        }
        let args = if self.is("(") { self.arguments()? } else { Vec::new() };
        Ok(Expr::New(Box::new(callee), args))
    }

    /// The parts of a template literal; the current token is its first part.
    fn template_parts(&mut self, tagged: bool) -> R<(TemplateSite, Vec<Expr>)> {
        let mut cooked = Vec::new();
        let mut raw = Vec::new();
        let mut exprs = Vec::new();
        loop {
            let Tok::Template(c, r, tail) = self.tok.tok.clone() else {
                return Err("expected a template".into());
            };
            if c.is_none() && !tagged {
                return Err("invalid escape in a template".into());
            }
            cooked.push(c);
            raw.push(r);
            if tail {
                self.advance()?;
                break;
            }
            self.advance()?;
            let save = self.no_in;
            self.no_in = false;
            exprs.push(self.expression()?);
            self.no_in = save;
            if !self.is("}") {
                return Err("expected '}' in a template".into());
            }
            self.tok = self.lex.rescan_template(self.tok.start)?;
        }
        Ok((TemplateSite { cooked, raw }, exprs))
    }

    fn primary(&mut self) -> R<Expr> {
        let start = self.tok.start;
        match self.tok.tok.clone() {
            Tok::Num(n) => {
                self.advance()?;
                Ok(Expr::Num(n))
            }
            Tok::BigInt(s) => {
                self.advance()?;
                Ok(Expr::BigInt(s))
            }
            Tok::Str(s) => {
                self.advance()?;
                Ok(Expr::Str(s))
            }
            Tok::Template(..) => {
                let (site, exprs) = self.template_parts(false)?;
                Ok(Expr::Template(
                    site.cooked.into_iter().map(|c| c.unwrap_or_else(|| JsStr::from(""))).collect(),
                    exprs,
                ))
            }
            Tok::Punct("/") | Tok::Punct("/=") => {
                self.tok = self.lex.rescan_regex(self.tok.start, self.tok.nl_before)?;
                let Tok::Regex(b, f) = self.tok.tok.clone() else { unreachable!() };
                self.advance()?;
                Ok(Expr::Regex(b, f))
            }
            Tok::Punct("(") => {
                self.advance()?;
                let save = self.no_in;
                self.no_in = false;
                let r = self.paren_list(start);
                self.no_in = save;
                r
            }
            Tok::Punct("[") => self.array_literal(),
            Tok::Punct("{") => self.object_literal(),
            Tok::Ident(n) => {
                let s = n.to_rust();
                if !self.tok.escaped {
                    match s.as_str() {
                        "function" => {
                            return Ok(Expr::Function(self.function(false, false, true)?));
                        }
                        "class" => return Ok(Expr::Class(self.class(false)?)),
                        "this" => {
                            self.advance()?;
                            return Ok(Expr::This);
                        }
                        "null" => {
                            self.advance()?;
                            return Ok(Expr::Null);
                        }
                        "true" | "false" => {
                            self.advance()?;
                            return Ok(Expr::Bool(s == "true"));
                        }
                        "async" => {
                            let n = self.peek()?;
                            if !n.nl_before
                                && matches!(&n.tok, Tok::Ident(f) if f.eq_str("function"))
                            {
                                self.advance()?;
                                return Ok(Expr::Function(self.function(true, false, true)?));
                            }
                        }
                        _ => {}
                    }
                    if RESERVED.contains(&s.as_str()) {
                        return Err(format!("unexpected '{}'", s));
                    }
                }
                if s == "arguments" {
                    self.mark_arguments();
                }
                self.advance()?;
                Ok(Expr::Ident(n))
            }
            _ => Err(format!("unexpected {}", self.describe())),
        }
    }

    /// After `(`: a parenthesized expression or an arrow's parameter list.
    fn paren_list(&mut self, start: usize) -> R<Expr> {
        let mut items = Vec::new();
        let mut trailing_comma = false;
        if self.is(")") {
            self.advance()?;
            if !self.is("=>") {
                return Err("expected '=>' after '()'".into());
            }
            return self.arrow(Vec::new(), None, false, start);
        }
        loop {
            if self.eat("...")? {
                let p = self.binding_pattern()?;
                self.expect(")")?;
                if !self.is("=>") {
                    return Err("expected '=>' after a rest parameter".into());
                }
                let (mut params, _) = self.params_from(items)?;
                let _ = &mut params;
                return self.arrow(params, Some(p), false, start);
            }
            items.push(self.assign()?);
            if self.eat(",")? {
                if self.is(")") {
                    trailing_comma = true;
                    self.advance()?;
                    break;
                }
                continue;
            }
            self.expect(")")?;
            break;
        }
        if self.is("=>") {
            let (p, r) = self.params_from(items)?;
            return self.arrow(p, r, false, start);
        }
        if trailing_comma {
            return Err("unexpected ','".into());
        }
        Ok(if items.len() == 1 { items.pop().unwrap_or(Expr::Null) } else { Expr::Seq(items) })
    }

    fn array_literal(&mut self) -> R<Expr> {
        self.advance()?;
        let save = self.no_in;
        self.no_in = false;
        let mut items = Vec::new();
        loop {
            if self.eat("]")? {
                break;
            }
            if self.eat(",")? {
                items.push(ArrayItem::Hole);
                continue;
            }
            if self.eat("...")? {
                items.push(ArrayItem::Spread(self.assign()?));
            } else {
                items.push(ArrayItem::Item(self.assign()?));
            }
            if !self.eat(",")? {
                self.expect("]")?;
                break;
            }
        }
        self.no_in = save;
        Ok(Expr::Array(items))
    }

    fn object_literal(&mut self) -> R<Expr> {
        self.advance()?;
        let save = self.no_in;
        self.no_in = false;
        let mut props = Vec::new();
        while !self.eat("}")? {
            props.push(self.object_prop()?);
            if !self.eat(",")? {
                self.expect("}")?;
                break;
            }
        }
        self.no_in = save;
        Ok(Expr::Object(props))
    }

    fn object_prop(&mut self) -> R<Prop> {
        let start = self.tok.start;
        if self.eat("...")? {
            return Ok(Prop {
                key: PropName::Name(JsStr::from("")),
                kind: PropKind::Spread,
                value: self.assign()?,
            });
        }
        let (mut is_async, mut is_gen, mut accessor) = (false, false, None);
        if self.is_kw("async") {
            let n = self.peek()?;
            if !n.nl_before
                && !matches!(
                    n.tok,
                    Tok::Punct("(")
                        | Tok::Punct(",")
                        | Tok::Punct(":")
                        | Tok::Punct("}")
                        | Tok::Punct("=")
                )
            {
                self.advance()?;
                is_async = true;
            }
        }
        if self.eat("*")? {
            is_gen = true;
        }
        if !is_async && !is_gen && (self.is_kw("get") || self.is_kw("set")) {
            let n = self.peek()?;
            if !matches!(
                n.tok,
                Tok::Punct("(")
                    | Tok::Punct(",")
                    | Tok::Punct(":")
                    | Tok::Punct("}")
                    | Tok::Punct("=")
            ) {
                accessor = Some(self.is_kw("get"));
                self.advance()?;
            }
        }
        let shorthand_name = match &self.tok.tok {
            Tok::Ident(n) => Some((n.clone(), self.tok.escaped)),
            _ => None,
        };
        let key = self.prop_key()?;
        if self.is("(") {
            let kind = match accessor {
                Some(true) => FuncKind::Getter,
                Some(false) => FuncKind::Setter,
                None => FuncKind::Method,
            };
            self.method_depth += 1;
            let f = self.function_rest(None, kind, is_async, is_gen, start);
            self.method_depth -= 1;
            let pk = match accessor {
                Some(true) => PropKind::Get,
                Some(false) => PropKind::Set,
                None => PropKind::Method,
            };
            return Ok(Prop { key, kind: pk, value: Expr::Function(Rc::new(f?)) });
        }
        if is_async || is_gen || accessor.is_some() {
            return Err("expected '(' after a method name".into());
        }
        if self.eat(":")? {
            return Ok(Prop { key, kind: PropKind::Init, value: self.assign()? });
        }
        // Shorthand `{ a }` or, only as a pattern, `{ a = 1 }`.
        let Some((name, _)) = shorthand_name else {
            return Err("expected ':' after a property name".into());
        };
        if RESERVED.contains(&name.to_rust().as_str()) {
            return Err(format!("unexpected '{}'", name));
        }
        if name.eq_str("arguments") {
            self.mark_arguments();
        }
        let value = if self.eat("=")? {
            let d = self.assign()?;
            Expr::Assign(AssignOp::Assign, Box::new(Pat::Ident(name.clone())), Box::new(d))
        } else {
            Expr::Ident(name.clone())
        };
        Ok(Prop { key: PropName::Name(name), kind: PropKind::Shorthand, value })
    }
}

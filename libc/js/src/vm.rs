//! The interpreter: frames, the instruction loop and the abstract
//! operations of the language (ECMA-262 clauses 7, 10 and 13).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::ast::{BinOp, FuncKind};
use crate::compiler::{Code, Const, Op, SLOT_CALLEE, SLOT_NEW_TARGET, SLOT_THIS};
use crate::number;
use crate::str::JsStr;
use crate::value::*;

pub type Res = Result<Value, Value>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameKind {
    Normal,
    /// A `new` call: an object result replaces `this`.
    Construct,
    /// A derived class constructor: `this` comes from `super()`.
    Derived,
    Generator,
    /// An async function, with the promise it settles.
    Async(ObjId),
}

pub struct Frame {
    pub code: Rc<Code>,
    pub ip: usize,
    pub stack: Vec<Value>,
    pub env: ObjId,
    /// The function's own environment (slots `this`, callee, new.target).
    pub fenv: ObjId,
    pub this: Value,
    pub callee: Value,
    pub new_target: Value,
    pub args: Vec<Value>,
    /// Active `try` handlers: (catch address, stack height, environment).
    pub handlers: Vec<(usize, usize, ObjId)>,
    /// Returning from this frame returns from [`Engine::run`].
    pub boundary: bool,
    pub kind: FrameKind,
}

impl Frame {
    pub fn trace(&self, out: &mut Vec<ObjId>) {
        self.stack.iter().for_each(|v| trace_value(v, out));
        self.args.iter().for_each(|v| trace_value(v, out));
        out.push(self.env);
        out.push(self.fenv);
        trace_value(&self.this, out);
        trace_value(&self.callee, out);
        trace_value(&self.new_target, out);
        out.extend(self.handlers.iter().map(|h| h.2));
        if let FrameKind::Async(p) = self.kind {
            out.push(p);
        }
    }
}

pub enum Job {
    Reaction(Reaction, Value, bool),
    Thenable(ObjId, Value, Value),
    /// A function the host or `queueMicrotask` queued.
    Call(Value),
}

pub struct SymbolInfo {
    pub desc: Option<JsStr>,
    /// Private names of classes: never listed as keys.
    pub private: bool,
    pub registered: Option<JsStr>,
}

/// Prototypes and constructors the engine needs by name.
#[derive(Default)]
pub struct Intrinsics {
    pub object_proto: Option<ObjId>,
    pub function_proto: Option<ObjId>,
    pub array_proto: Option<ObjId>,
    pub string_proto: Option<ObjId>,
    pub number_proto: Option<ObjId>,
    pub boolean_proto: Option<ObjId>,
    pub symbol_proto: Option<ObjId>,
    pub error_proto: Option<ObjId>,
    pub type_error_proto: Option<ObjId>,
    pub range_error_proto: Option<ObjId>,
    pub reference_error_proto: Option<ObjId>,
    pub syntax_error_proto: Option<ObjId>,
    pub uri_error_proto: Option<ObjId>,
    pub iterator_proto: Option<ObjId>,
    pub array_iter_proto: Option<ObjId>,
    pub generator_proto: Option<ObjId>,
    pub async_iter_proto: Option<ObjId>,
    pub promise_proto: Option<ObjId>,
    pub promise_ctor: Option<ObjId>,
    pub map_proto: Option<ObjId>,
    pub set_proto: Option<ObjId>,
    pub regexp_proto: Option<ObjId>,
    pub date_proto: Option<ObjId>,
    pub array_buffer_proto: Option<ObjId>,
    pub typed_protos: Vec<ObjId>,
    pub array_values: Option<ObjId>,
    pub throw_type_error: Option<ObjId>,
}

#[derive(Clone, Copy)]
pub struct WellKnown {
    pub iterator: SymId,
    pub async_iterator: SymId,
    pub has_instance: SymId,
    pub to_primitive: SymId,
    pub to_string_tag: SymId,
    pub species: SymId,
    pub is_concat_spreadable: SymId,
    pub unscopables: SymId,
    pub match_all: SymId,
    /// A private key for engine-internal state on objects (never visible).
    pub internal: SymId,
}

/// What the embedding program provides.
pub trait Host {
    fn console(&mut self, level: &str, text: &str);
    /// Milliseconds since the Unix epoch.
    fn now(&mut self) -> f64 {
        0.0
    }
    /// A number in [0, 1).
    fn random(&mut self) -> f64;
    /// The local time zone's offset from UTC in minutes (east positive).
    fn tz_offset_minutes(&mut self, _utc_ms: f64) -> i32 {
        0
    }
}

pub struct NoHost {
    seed: u64,
}

impl Host for NoHost {
    fn console(&mut self, _level: &str, _text: &str) {}
    fn random(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Limits that keep a page's scripts from taking the whole machine.
#[derive(Clone, Copy)]
pub struct Limits {
    /// Instructions per call of [`Engine::eval`] or of a callback.
    pub steps: u64,
    pub objects: usize,
    pub frames: usize,
    pub native_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { steps: 200_000_000, objects: 4_000_000, frames: 10_000, native_depth: 160 }
    }
}

pub struct Engine {
    pub heap: Heap,
    pub global: ObjId,
    pub frames: Vec<Frame>,
    pub roots: Vec<Value>,
    pub symbols: Vec<SymbolInfo>,
    pub intr: Intrinsics,
    pub sym: WellKnown,
    pub jobs: VecDeque<Job>,
    /// Set by `yield` and `await`: the frame that just suspended.
    suspended: Option<Box<Frame>>,
    pub limits: Limits,
    pub steps_left: u64,
    native_depth: usize,
    /// `new.target` for the native constructor being called.
    pub new_target: Value,
    /// The `data` of the native function being called.
    pub data: Value,
    templates: Vec<(usize, ObjId)>,
    pub host: Box<dyn Host>,
    /// Data of the embedding program (the DOM), for its native functions.
    pub host_data: Option<Box<dyn core::any::Any>>,
    /// Host-held values (handles), kept alive until released.
    pub pinned: Vec<Option<Value>>,
    pub unhandled: Vec<ObjId>,
    /// An uncatchable error (time or memory limit) is unwinding.
    terminating: bool,
    pub gc_threshold: usize,
    /// Arrays being joined (`toString` cycles print as empty).
    pub join_stack: Vec<ObjId>,
    /// A pinned function the embedding program gives for `import()` in
    /// classic scripts: called with the specifier, it returns a promise.
    pub import_hook: Option<usize>,
}

/// How a resumed generator or async function stopped.
pub enum Resumed {
    Returned(Value),
    Threw(Value),
    Suspended(Box<Frame>, Value),
}

pub enum Input {
    Start,
    Normal(Value),
    Throw(Value),
}

macro_rules! pop {
    ($f:expr) => {
        $f.stack.pop().unwrap_or(Value::Undefined)
    };
}

impl Engine {
    pub fn new(host: Box<dyn Host>) -> Engine {
        let mut heap = Heap::new();
        let global = heap.alloc(Obj {
            proto: None,
            props: Props::default(),
            kind: Kind::Ordinary,
            extensible: true,
            class_name: "global",
            holes: None,
        });
        let mut e = Engine {
            heap,
            global,
            frames: Vec::new(),
            roots: Vec::new(),
            symbols: Vec::new(),
            intr: Intrinsics::default(),
            sym: WellKnown {
                iterator: SymId(0),
                async_iterator: SymId(0),
                has_instance: SymId(0),
                to_primitive: SymId(0),
                to_string_tag: SymId(0),
                species: SymId(0),
                is_concat_spreadable: SymId(0),
                unscopables: SymId(0),
                match_all: SymId(0),
                internal: SymId(0),
            },
            jobs: VecDeque::new(),
            suspended: None,
            limits: Limits::default(),
            steps_left: Limits::default().steps,
            native_depth: 0,
            new_target: Value::Undefined,
            data: Value::Undefined,
            templates: Vec::new(),
            host,
            host_data: None,
            pinned: Vec::new(),
            unhandled: Vec::new(),
            terminating: false,
            gc_threshold: 50_000,
            join_stack: Vec::new(),
            import_hook: None,
        };
        let wk = |e: &mut Engine, n: &str| e.new_symbol(Some(JsStr::from(n)), false);
        e.sym = WellKnown {
            iterator: wk(&mut e, "Symbol.iterator"),
            async_iterator: wk(&mut e, "Symbol.asyncIterator"),
            has_instance: wk(&mut e, "Symbol.hasInstance"),
            to_primitive: wk(&mut e, "Symbol.toPrimitive"),
            to_string_tag: wk(&mut e, "Symbol.toStringTag"),
            species: wk(&mut e, "Symbol.species"),
            is_concat_spreadable: wk(&mut e, "Symbol.isConcatSpreadable"),
            unscopables: wk(&mut e, "Symbol.unscopables"),
            match_all: wk(&mut e, "Symbol.matchAll"),
            internal: SymId(0),
        };
        e.sym.internal = e.new_symbol(Some(JsStr::from("[[internal]]")), true);
        crate::builtins::install(&mut e);
        e
    }

    pub fn new_symbol(&mut self, desc: Option<JsStr>, private: bool) -> SymId {
        self.symbols.push(SymbolInfo { desc, private, registered: None });
        SymId(self.symbols.len() as u32 - 1)
    }

    // ---- objects ----

    pub fn alloc(&mut self, proto: Option<ObjId>, kind: Kind, class_name: &'static str) -> ObjId {
        self.heap.alloc(Obj {
            proto,
            props: Props::default(),
            kind,
            extensible: true,
            class_name,
            holes: None,
        })
    }

    pub fn new_object(&mut self) -> ObjId {
        let p = self.intr.object_proto;
        self.alloc(p, Kind::Ordinary, "Object")
    }

    pub fn new_array(&mut self, items: Vec<Value>) -> ObjId {
        let p = self.intr.array_proto;
        self.alloc(p, Kind::Array(items), "Array")
    }

    pub fn obj(&self, id: ObjId) -> &Obj {
        self.heap.get(id)
    }

    pub fn obj_mut(&mut self, id: ObjId) -> &mut Obj {
        self.heap.get_mut(id)
    }

    /// Defines a data property directly (no setters, no checks).
    pub fn put(&mut self, o: ObjId, key: impl Into<PropKey>, v: Value, flags: u8) {
        let key = key.into();
        if let Some(i) = key.index()
            && let Kind::Array(items) = &mut self.obj_mut(o).kind
        {
            let i = i as usize;
            if i < items.len() {
                items[i] = v;
                return;
            } else if i == items.len() && flags == WEC {
                items.push(v);
                return;
            }
        }
        self.obj_mut(o).props.insert(key, Prop::data(v, flags));
    }

    pub fn native(&mut self, name: &str, length: u32, f: NativeFn) -> ObjId {
        self.native_with(name, length, f, Value::Undefined, false)
    }

    pub fn native_with(
        &mut self,
        name: &str,
        length: u32,
        f: NativeFn,
        data: Value,
        ctor: bool,
    ) -> ObjId {
        let p = self.intr.function_proto;
        let id = self.alloc(p, Kind::Native { f, ctor, data }, "Function");
        self.put(id, "length", Value::Num(length as f64), CONFIGURABLE);
        self.put(id, "name", Value::str(name), CONFIGURABLE);
        id
    }

    /// Adds a method to an object (writable, configurable, not enumerable).
    pub fn method(&mut self, o: ObjId, name: &str, length: u32, f: NativeFn) -> ObjId {
        let id = self.native(name, length, f);
        self.put(o, name, Value::Obj(id), WC);
        id
    }

    pub fn method_sym(
        &mut self,
        o: ObjId,
        sym: SymId,
        name: &str,
        length: u32,
        f: NativeFn,
    ) -> ObjId {
        let id = self.native(name, length, f);
        self.put(o, PropKey::Sym(sym), Value::Obj(id), WC);
        id
    }

    pub fn getter(&mut self, o: ObjId, key: impl Into<PropKey>, name: &str, f: NativeFn) {
        let g = self.native(&format!("get {name}"), 0, f);
        self.obj_mut(o).props.insert(
            key.into(),
            Prop { value: Value::Obj(g), setter: Value::Undefined, flags: ACCESSOR | CONFIGURABLE },
        );
    }

    pub fn is_callable(&self, v: &Value) -> bool {
        match v {
            Value::Obj(o) => match &self.obj(*o).kind {
                Kind::Function(_) | Kind::Native { .. } | Kind::Bound { .. } => true,
                Kind::Proxy(t, _) => self.is_callable(&Value::Obj(*t)),
                _ => false,
            },
            _ => false,
        }
    }

    pub fn is_constructor(&self, v: &Value) -> bool {
        match v {
            Value::Obj(o) => match &self.obj(*o).kind {
                Kind::Function(c) => c.code.is_ctor(),
                Kind::Native { ctor, .. } => *ctor,
                Kind::Bound { target, .. } => self.is_constructor(&Value::Obj(*target)),
                Kind::Proxy(t, _) => self.is_constructor(&Value::Obj(*t)),
                _ => false,
            },
            _ => false,
        }
    }

    pub fn is_array(&self, v: &Value) -> bool {
        match v {
            Value::Obj(o) => match &self.obj(*o).kind {
                Kind::Array(_) => true,
                Kind::Proxy(t, _) => self.is_array(&Value::Obj(*t)),
                _ => false,
            },
            _ => false,
        }
    }

    // ---- errors ----

    pub fn make_error(&mut self, proto: Option<ObjId>, msg: &str) -> Value {
        let e = self.alloc(proto, Kind::Error, "Error");
        if !msg.is_empty() {
            self.put(e, "message", Value::str(msg), WC);
        }
        let stack = self.stack_trace();
        let name = match proto
            .and_then(|p| self.obj(p).props.get(&PropKey::from("name")).map(|p| p.value.clone()))
        {
            Some(Value::Str(s)) => s.to_rust(),
            _ => String::from("Error"),
        };
        let text =
            if msg.is_empty() { format!("{name}{stack}") } else { format!("{name}: {msg}{stack}") };
        self.put(e, "stack", Value::str(&text), WC);
        Value::Obj(e)
    }

    pub fn stack_trace(&self) -> String {
        let mut s = String::new();
        for f in self.frames.iter().rev().take(10) {
            let line = f
                .code
                .lines
                .iter()
                .take_while(|l| (l.0 as usize) <= f.ip.saturating_sub(1))
                .last()
                .map(|l| l.1)
                .unwrap_or(0);
            let name = if f.code.name.is_empty() {
                String::from("<anonymous>")
            } else {
                f.code.name.to_rust()
            };
            s.push_str(&format!("\n    at {name} (line {line})"));
        }
        s
    }

    pub fn type_error(&mut self, msg: &str) -> Value {
        let p = self.intr.type_error_proto;
        self.make_error(p, msg)
    }

    pub fn range_error(&mut self, msg: &str) -> Value {
        let p = self.intr.range_error_proto;
        self.make_error(p, msg)
    }

    pub fn reference_error(&mut self, msg: &str) -> Value {
        let p = self.intr.reference_error_proto;
        self.make_error(p, msg)
    }

    /// Takes `n` steps from the budget (for long native work).
    pub fn charge_steps(&mut self, n: u64) -> Result<(), Value> {
        if self.steps_left <= n {
            self.steps_left = 0;
            self.terminating = true;
            return Err(self.range_error("The script ran too long and was stopped"));
        }
        self.steps_left -= n;
        Ok(())
    }

    pub fn make_uri_error(&mut self, msg: &str) -> Value {
        let p = self.intr.uri_error_proto;
        self.make_error(p, msg)
    }

    /// Parses, compiles and runs `src` as a global script (no job loop).
    pub fn eval_script(&mut self, src: &str) -> Res {
        let script = match crate::parser::parse(src, false) {
            Ok(s) => s,
            Err(err) => {
                return Err(self.syntax_error(&format!("{} (line {})", err.message, err.line)));
            }
        };
        let code = match crate::compiler::compile_script(&script, src) {
            Ok(c) => c,
            Err(m) => return Err(self.syntax_error(&m)),
        };
        self.run_code(code)
    }

    /// Parses and compiles a module. Gives the async function that
    /// evaluates it (see `compiler::compile_module`) and its static record.
    pub fn compile_module(
        &mut self,
        src: &str,
    ) -> Result<(Value, crate::compiler::ModuleInfo), Value> {
        let script = match crate::parser::parse(src, true) {
            Ok(s) => s,
            Err(err) => {
                return Err(self.syntax_error(&format!("{} (line {})", err.message, err.line)));
            }
        };
        let (code, info) = match crate::compiler::compile_module(&script, src) {
            Ok(c) => c,
            Err(m) => return Err(self.syntax_error(&m)),
        };
        let f = self.run_code(code)?;
        Ok((f, info))
    }

    /// Runs a script from the embedding program, then its promise jobs.
    /// Resets the step budget first.
    pub fn eval(&mut self, src: &str) -> Res {
        self.steps_left = self.limits.steps;
        self.terminating = false;
        let r = self.eval_script(src);
        self.run_jobs();
        r
    }

    pub fn syntax_error(&mut self, msg: &str) -> Value {
        let p = self.intr.syntax_error_proto;
        self.make_error(p, msg)
    }

    pub fn throw_type<T>(&mut self, msg: &str) -> Result<T, Value> {
        Err(self.type_error(msg))
    }

    // ---- conversions ----

    pub fn to_primitive(&mut self, v: &Value, hint: &str) -> Res {
        let Value::Obj(o) = v else { return Ok(v.clone()) };
        let exotic = self.get(v, &PropKey::Sym(self.sym.to_primitive))?;
        if !exotic.is_nullish() {
            let r = self.call(&exotic, v, &[Value::str(hint)])?;
            if matches!(r, Value::Obj(_)) {
                return self.throw_type("Cannot convert object to primitive value");
            }
            return Ok(r);
        }
        let order: [&str; 2] =
            if hint == "string" { ["toString", "valueOf"] } else { ["valueOf", "toString"] };
        for m in order {
            let f = self.get(v, &PropKey::from(m))?;
            if self.is_callable(&f) {
                let r = self.call(&f, &Value::Obj(*o), &[])?;
                if !matches!(r, Value::Obj(_)) {
                    return Ok(r);
                }
            }
        }
        self.throw_type("Cannot convert object to primitive value")
    }

    pub fn to_number(&mut self, v: &Value) -> Result<f64, Value> {
        Ok(match v {
            Value::Undefined => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => *b as u8 as f64,
            Value::Num(n) => *n,
            Value::Str(s) => number::from_string(&s.to_rust()),
            Value::Sym(_) => return self.throw_type("Cannot convert a Symbol value to a number"),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "number")?;
                return self.to_number(&p);
            }
        })
    }

    pub fn to_string(&mut self, v: &Value) -> Result<JsStr, Value> {
        Ok(match v {
            Value::Undefined => JsStr::from("undefined"),
            Value::Null => JsStr::from("null"),
            Value::Bool(true) => JsStr::from("true"),
            Value::Bool(false) => JsStr::from("false"),
            Value::Num(n) => JsStr::from(number::to_string(*n)),
            Value::Str(s) => s.clone(),
            Value::Sym(_) => return self.throw_type("Cannot convert a Symbol value to a string"),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "string")?;
                return self.to_string(&p);
            }
        })
    }

    /// A string for messages: never throws, never runs code.
    pub fn display(&self, v: &Value) -> String {
        match v {
            Value::Str(s) => s.to_rust(),
            Value::Num(n) => number::to_string(*n),
            Value::Bool(b) => format!("{b}"),
            Value::Undefined => "undefined".into(),
            Value::Null => "null".into(),
            Value::Sym(s) => format!(
                "Symbol({})",
                self.symbols[s.0 as usize].desc.as_ref().map(|d| d.to_rust()).unwrap_or_default()
            ),
            Value::Obj(o) => {
                let obj = self.obj(*o);
                match &obj.kind {
                    Kind::Function(c) => format!("function {}", c.code.name),
                    Kind::Native { .. } => "function".into(),
                    Kind::Array(v) => format!("[array of {}]", v.len()),
                    Kind::Error => {
                        let m = obj
                            .props
                            .get(&PropKey::from("message"))
                            .map(|p| self.display(&p.value))
                            .unwrap_or_default();
                        let n = self.lookup_plain(*o, "name").unwrap_or_else(|| "Error".into());
                        if m.is_empty() { n } else { format!("{n}: {m}") }
                    }
                    _ => format!("[object {}]", obj.class_name),
                }
            }
        }
    }

    fn lookup_plain(&self, mut o: ObjId, name: &str) -> Option<String> {
        let k = PropKey::from(name);
        loop {
            let obj = self.obj(o);
            if let Some(p) = obj.props.get(&k) {
                if let Value::Str(s) = &p.value {
                    return Some(s.to_rust());
                }
                return None;
            }
            o = obj.proto?;
        }
    }

    pub fn to_key(&mut self, v: &Value) -> Result<PropKey, Value> {
        match v {
            Value::Sym(s) => Ok(PropKey::Sym(*s)),
            Value::Str(s) => Ok(PropKey::Str(s.clone())),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "string")?;
                self.to_key(&p)
            }
            _ => Ok(PropKey::Str(self.to_string(v)?)),
        }
    }

    pub fn to_object(&mut self, v: &Value) -> Result<ObjId, Value> {
        Ok(match v {
            Value::Obj(o) => *o,
            Value::Undefined | Value::Null => {
                return self.throw_type(&format!("Cannot convert {} to object", self.display(v)));
            }
            Value::Bool(b) => {
                let p = self.intr.boolean_proto;
                self.alloc(p, Kind::Boolean(*b), "Boolean")
            }
            Value::Num(n) => {
                let p = self.intr.number_proto;
                self.alloc(p, Kind::Number(*n), "Number")
            }
            Value::Str(s) => {
                let p = self.intr.string_proto;
                let o = self.alloc(p, Kind::String(s.clone()), "String");
                self.put(o, "length", Value::Num(s.len() as f64), 0);
                o
            }
            Value::Sym(s) => {
                let p = self.intr.symbol_proto;
                self.alloc(p, Kind::Symbol(*s), "Symbol")
            }
        })
    }

    pub fn to_integer(&mut self, v: &Value) -> Result<f64, Value> {
        let n = self.to_number(v)?;
        Ok(if n.is_nan() {
            0.0
        } else if n.is_infinite() {
            n
        } else {
            foddi_math::trunc(n)
        })
    }

    pub fn to_length(&mut self, v: &Value) -> Result<usize, Value> {
        let n = self.to_integer(v)?;
        Ok(if n <= 0.0 { 0 } else { n.min(9007199254740991.0) as usize })
    }

    pub fn typeof_str(&self, v: &Value) -> &'static str {
        match v {
            Value::Undefined => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Sym(_) => "symbol",
            Value::Obj(_) => {
                if self.is_callable(v) {
                    "function"
                } else {
                    "object"
                }
            }
        }
    }

    // ---- properties ----

    /// The own property of an object, including the virtual ones of arrays
    /// and strings.
    pub fn own_prop(&self, o: ObjId, key: &PropKey) -> Option<Prop> {
        let obj = self.obj(o);
        match &obj.kind {
            Kind::Array(items) => {
                if let Some(i) = key.index() {
                    if obj.is_hole(i as usize) {
                        return None;
                    }
                    return items.get(i as usize).map(|v| Prop::data(v.clone(), WEC));
                }
                if matches!(key, PropKey::Str(s) if s.eq_str("length")) {
                    return Some(Prop::data(Value::Num(items.len() as f64), WRITABLE));
                }
            }
            Kind::String(s) => {
                if let Some(i) = key.index()
                    && (i as usize) < s.len()
                {
                    return Some(Prop::data(
                        Value::Str(s.slice(i as usize, i as usize + 1)),
                        ENUMERABLE,
                    ));
                }
            }
            Kind::Typed(..) => {
                if let Some(i) = key.index() {
                    return crate::builtins::typed::get_index(self, o, i as usize)
                        .map(|v| Prop::data(v, WEC));
                }
            }
            _ => {}
        }
        obj.props.get(key).cloned()
    }

    pub fn get(&mut self, v: &Value, key: &PropKey) -> Res {
        match v {
            Value::Obj(o) => self.get_from(*o, key, v),
            Value::Str(s) => {
                if let Some(i) = key.index() {
                    if (i as usize) < s.len() {
                        return Ok(Value::Str(s.slice(i as usize, i as usize + 1)));
                    }
                    return Ok(Value::Undefined);
                }
                if matches!(key, PropKey::Str(k) if k.eq_str("length")) {
                    return Ok(Value::Num(s.len() as f64));
                }
                let p = self.intr.string_proto.ok_or(Value::Undefined)?;
                self.get_from(p, key, v)
            }
            Value::Num(_) => {
                let p = self.intr.number_proto.ok_or(Value::Undefined)?;
                self.get_from(p, key, v)
            }
            Value::Bool(_) => {
                let p = self.intr.boolean_proto.ok_or(Value::Undefined)?;
                self.get_from(p, key, v)
            }
            Value::Sym(_) => {
                let p = self.intr.symbol_proto.ok_or(Value::Undefined)?;
                self.get_from(p, key, v)
            }
            Value::Undefined | Value::Null => {
                let k = self.key_display(key);
                self.throw_type(&format!(
                    "Cannot read properties of {} (reading '{}')",
                    self.display(v),
                    k
                ))
            }
        }
    }

    pub fn key_display(&self, k: &PropKey) -> String {
        match k {
            PropKey::Str(s) => s.to_rust(),
            PropKey::Sym(s) => self.display(&Value::Sym(*s)),
        }
    }

    pub fn get_from(&mut self, mut o: ObjId, key: &PropKey, receiver: &Value) -> Res {
        for _ in 0..10_000 {
            if let Kind::Proxy(t, h) = self.obj(o).kind {
                return crate::builtins::proxy::get(self, t, h, key, receiver);
            }
            if let Some(p) = self.own_prop(o, key) {
                if p.is_accessor() {
                    if p.value.is_nullish() {
                        return Ok(Value::Undefined);
                    }
                    return self.call(&p.value, receiver, &[]);
                }
                return Ok(p.value);
            }
            match self.obj(o).proto {
                Some(p) => o = p,
                None => return Ok(Value::Undefined),
            }
        }
        Err(self.range_error("prototype chain too long"))
    }

    pub fn get_str(&mut self, v: &Value, key: &str) -> Res {
        self.get(v, &PropKey::from(key))
    }

    /// [[Set]]; returns false when the assignment was refused.
    pub fn set(
        &mut self,
        target: &Value,
        key: PropKey,
        v: Value,
        receiver: &Value,
    ) -> Result<bool, Value> {
        let Value::Obj(start) = target else {
            if target.is_nullish() {
                let k = self.key_display(&key);
                return self.throw_type(&format!(
                    "Cannot set properties of {} (setting '{}')",
                    self.display(target),
                    k
                ));
            }
            // Setting on a primitive only runs setters.
            let p = self.to_object(target)?;
            return self.set(&Value::Obj(p), key, v, receiver);
        };
        // Fast path: own writable data property of the receiver.
        if let Value::Obj(r) = receiver
            && r == start
        {
            let obj = self.obj_mut(*r);
            match &mut obj.kind {
                Kind::Array(items) => {
                    if let Some(i) = key.index() {
                        let i = i as usize;
                        if i < items.len() {
                            items[i] = v;
                            return Ok(true);
                        }
                        if i == items.len() && obj.extensible {
                            items.push(v);
                            return Ok(true);
                        }
                    }
                }
                Kind::Typed(..) => {
                    if let Some(i) = key.index() {
                        let n = self.to_number(&v)?;
                        crate::builtins::typed::set_index(self, *r, i as usize, n);
                        return Ok(true);
                    }
                }
                _ => {}
            }
            if let Some(p) = self.obj_mut(*r).props.get_mut(&key)
                && !p.is_accessor()
                && p.flags & WRITABLE != 0
            {
                p.value = v;
                return Ok(true);
            }
        }
        let mut o = *start;
        loop {
            if let Kind::Proxy(t, h) = self.obj(o).kind {
                return crate::builtins::proxy::set(self, t, h, key, v, receiver);
            }
            if let Some(p) = self.own_prop(o, &key) {
                if p.is_accessor() {
                    if p.setter.is_nullish() {
                        return Ok(false);
                    }
                    self.call(&p.setter, receiver, &[v])?;
                    return Ok(true);
                }
                if p.flags & WRITABLE == 0 {
                    return Ok(false);
                }
                break;
            }
            match self.obj(o).proto {
                Some(p) => o = p,
                None => break,
            }
        }
        let Value::Obj(r) = receiver else { return Ok(false) };
        self.define_own(*r, key, v)
    }

    /// CreateDataProperty on the receiver after [[Set]] found no setter.
    fn define_own(&mut self, r: ObjId, key: PropKey, v: Value) -> Result<bool, Value> {
        let is_length = matches!(&key, PropKey::Str(s) if s.eq_str("length"));
        let obj = self.obj_mut(r);
        if let Kind::Array(items) = &mut obj.kind {
            if is_length {
                let n = match v {
                    Value::Num(n) if n >= 0.0 && n == foddi_math::trunc(n) && n < 4294967296.0 => {
                        n as usize
                    }
                    _ => {
                        let n = self.to_number(&v)?;
                        if n < 0.0 || n != foddi_math::trunc(n) || n >= 4294967296.0 {
                            return Err(self.range_error("Invalid array length"));
                        }
                        n as usize
                    }
                };
                return self.set_array_length(r, n);
            }
            if let Some(i) = key.index() {
                let i = i as usize;
                if i < items.len() {
                    items[i] = v;
                    return Ok(true);
                }
                if !obj.extensible {
                    return Ok(false);
                }
                if i <= items.len() + 1_000_000 {
                    let old = items.len();
                    items.resize(i, Value::Undefined);
                    items.push(v);
                    mark_holes(&mut obj.holes, old, i);
                    return Ok(true);
                }
            }
        }
        if let Some(p) = obj.props.get_mut(&key) {
            if p.is_accessor() || p.flags & WRITABLE == 0 {
                return Ok(false);
            }
            p.value = v;
            return Ok(true);
        }
        if !obj.extensible {
            return Ok(false);
        }
        obj.props.insert(key, Prop::data(v, WEC));
        Ok(true)
    }

    pub fn set_array_length(&mut self, a: ObjId, n: usize) -> Result<bool, Value> {
        if n > 100_000_000 {
            return Err(self.range_error("Invalid array length"));
        }
        let obj = self.obj_mut(a);
        if let Kind::Array(items) = &mut obj.kind {
            let old = items.len();
            items.resize(n, Value::Undefined);
            mark_holes(&mut obj.holes, old, n);
        }
        Ok(true)
    }

    pub fn set_str(&mut self, o: &Value, key: &str, v: Value) -> Result<(), Value> {
        if !self.set(o, PropKey::from(key), v, o)? {
            return self.throw_type(&format!("Cannot assign to read only property '{key}'"));
        }
        Ok(())
    }

    /// [[Set]] with the strict-mode check of the running code.
    pub fn put_value(&mut self, o: &Value, key: PropKey, v: Value) -> Result<(), Value> {
        let ok = self.set(o, key.clone(), v, o)?;
        if !ok && self.frames.last().is_some_and(|f| f.code.strict) {
            let k = self.key_display(&key);
            return self
                .throw_type(&format!("Cannot assign to read only property '{k}' of object"));
        }
        Ok(())
    }

    pub fn has_property(&mut self, mut o: ObjId, key: &PropKey) -> Result<bool, Value> {
        loop {
            if let Kind::Proxy(t, h) = self.obj(o).kind {
                return crate::builtins::proxy::has(self, t, h, key);
            }
            if self.own_prop(o, key).is_some() {
                return Ok(true);
            }
            match self.obj(o).proto {
                Some(p) => o = p,
                None => return Ok(false),
            }
        }
    }

    pub fn delete(&mut self, o: ObjId, key: &PropKey) -> Result<bool, Value> {
        if let Kind::Proxy(t, h) = self.obj(o).kind {
            return crate::builtins::proxy::delete(self, t, h, key);
        }
        let obj = self.obj_mut(o);
        if let Kind::Array(items) = &mut obj.kind {
            if let Some(i) = key.index() {
                let i = i as usize;
                if i < items.len() {
                    // The length stays: the element becomes a hole.
                    items[i] = Value::Undefined;
                    mark_holes(&mut obj.holes, i, i + 1);
                    return Ok(true);
                }
            }
            if matches!(key, PropKey::Str(s) if s.eq_str("length")) {
                return Ok(false);
            }
        }
        match obj.props.get(key) {
            Some(p) if p.flags & CONFIGURABLE == 0 => Ok(false),
            Some(_) => {
                obj.props.remove(key);
                Ok(true)
            }
            None => Ok(true),
        }
    }

    /// Own keys in spec order, without private names.
    pub fn own_keys(&mut self, o: ObjId) -> Result<Vec<PropKey>, Value> {
        if let Kind::Proxy(t, h) = self.obj(o).kind {
            return crate::builtins::proxy::own_keys(self, t, h);
        }
        let obj = self.obj(o);
        let mut out = Vec::new();
        match &obj.kind {
            Kind::Array(items) => {
                for i in 0..items.len() {
                    if obj.is_hole(i) {
                        continue;
                    }
                    out.push(PropKey::Str(JsStr::from(format!("{i}").as_str())));
                }
            }
            Kind::String(s) => {
                for i in 0..s.len() {
                    out.push(PropKey::Str(JsStr::from(format!("{i}").as_str())));
                }
            }
            Kind::Typed(_, _, _, n) => {
                for i in 0..*n {
                    out.push(PropKey::Str(JsStr::from(format!("{i}").as_str())));
                }
            }
            _ => {}
        }
        for k in obj.props.ordered_keys() {
            if let PropKey::Sym(s) = &k
                && self.symbols[s.0 as usize].private
            {
                continue;
            }
            out.push(k);
        }
        if matches!(obj.kind, Kind::Array(_)) {
            out.push(PropKey::from("length"));
        }
        Ok(out)
    }

    /// Own enumerable string keys (`Object.keys`).
    pub fn own_enum_keys(&mut self, o: ObjId) -> Result<Vec<JsStr>, Value> {
        let keys = self.own_keys(o)?;
        let mut out = Vec::new();
        for k in keys {
            if let PropKey::Str(s) = &k {
                if let Some(p) = self.own_prop(o, &k) {
                    if p.enumerable() {
                        out.push(s.clone());
                    }
                } else if matches!(self.obj(o).kind, Kind::Proxy(..)) {
                    out.push(s.clone());
                }
            }
        }
        Ok(out)
    }

    /// DefineOwnProperty with full flags (Object.defineProperty).
    pub fn define_prop(&mut self, o: ObjId, key: PropKey, p: Prop) -> Result<bool, Value> {
        let is_len = matches!(&key, PropKey::Str(s) if s.eq_str("length"));
        let obj = self.obj_mut(o);
        if let Kind::Array(items) = &mut obj.kind {
            if let Some(i) = key.index() {
                let i = i as usize;
                if !p.is_accessor() && p.flags & WEC == WEC {
                    if i < items.len() {
                        items[i] = p.value;
                        return Ok(true);
                    }
                    if i <= items.len() + 1_000_000 {
                        let old = items.len();
                        items.resize(i, Value::Undefined);
                        items.push(p.value);
                        mark_holes(&mut obj.holes, old, i);
                        return Ok(true);
                    }
                }
                // Anything else turns the element into a plain property.
                if i < items.len() {
                    items[i] = Value::Undefined;
                }
            }
            if is_len && !p.is_accessor() {
                let n = match &p.value {
                    Value::Num(n) => *n as usize,
                    _ => items.len(),
                };
                let old = items.len();
                items.resize(n, Value::Undefined);
                mark_holes(&mut obj.holes, old, n);
                return Ok(true);
            }
        }
        if let Some(old) = obj.props.get(&key) {
            if old.flags & CONFIGURABLE == 0 {
                // Allowed: same value, or a writable value made read-only.
                if old.is_accessor() || p.is_accessor() || old.flags & WRITABLE == 0 {
                    return Ok(same_value(&old.value, &p.value) && old.flags == p.flags);
                }
            }
        } else if !obj.extensible {
            return Ok(false);
        }
        obj.props.insert(key, p);
        Ok(true)
    }

    // ---- calls ----

    pub fn call(&mut self, f: &Value, this: &Value, args: &[Value]) -> Res {
        let Value::Obj(fid) = f else {
            return self.throw_type(&format!("{} is not a function", self.display(f)));
        };
        let fid = *fid;
        let mark = self.roots.len();
        self.roots.push(f.clone());
        self.roots.push(this.clone());
        self.roots.extend_from_slice(args);
        let r = self.call_inner(fid, this, args);
        self.roots.truncate(mark);
        r
    }

    fn call_inner(&mut self, fid: ObjId, this: &Value, args: &[Value]) -> Res {
        if self.native_depth >= self.limits.native_depth {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let kind = match &self.obj(fid).kind {
            Kind::Native { f, data, .. } => Some(Ok((*f, data.clone()))),
            Kind::Function(_) => Some(Err(())),
            _ => None,
        };
        match kind {
            Some(Ok((nf, data))) => {
                self.native_depth += 1;
                let saved_data = core::mem::replace(&mut self.data, data);
                let saved_nt = core::mem::replace(&mut self.new_target, Value::Undefined);
                let mark = self.roots.len();
                let r = nf(self, this, args);
                self.roots.truncate(mark);
                self.new_target = saved_nt;
                self.data = saved_data;
                self.native_depth -= 1;
                r
            }
            Some(Err(())) => {
                let (code, is_gen, is_async) = {
                    let Kind::Function(c) = &self.obj(fid).kind else { unreachable!() };
                    (c.code.clone(), c.code.is_gen, c.code.is_async)
                };
                if matches!(code.kind, FuncKind::ClassConstructor | FuncKind::DerivedConstructor) {
                    let n = code.name.to_rust();
                    return self.throw_type(&format!(
                        "Class constructor {n} cannot be invoked without 'new'"
                    ));
                }
                let frame = self.make_frame(
                    fid,
                    this.clone(),
                    args.to_vec(),
                    Value::Undefined,
                    FrameKind::Normal,
                )?;
                if is_gen {
                    return self.start_generator(frame, is_async);
                }
                if is_async {
                    return self.start_async(frame);
                }
                self.native_depth += 1;
                let r = self.run_frame(frame, Input::Start);
                self.native_depth -= 1;
                match r {
                    Resumed::Returned(v) => Ok(v),
                    Resumed::Threw(e) => Err(e),
                    Resumed::Suspended(..) => Err(self.type_error("unexpected suspension")),
                }
            }
            None => match &self.obj(fid).kind {
                Kind::Bound { target, this: bt, args: ba } => {
                    let (t, bt) = (*target, bt.clone());
                    let mut all = ba.clone();
                    all.extend_from_slice(args);
                    self.call(&Value::Obj(t), &bt, &all)
                }
                Kind::Proxy(t, h) => {
                    let (t, h) = (*t, *h);
                    crate::builtins::proxy::apply(self, t, h, this, args)
                }
                _ => {
                    let d = self.display(&Value::Obj(fid));
                    self.throw_type(&format!("{d} is not a function"))
                }
            },
        }
    }

    pub fn construct(&mut self, f: &Value, args: &[Value], new_target: &Value) -> Res {
        if !self.is_constructor(f) {
            return self.throw_type(&format!("{} is not a constructor", self.display(f)));
        }
        let Value::Obj(fid) = f else { unreachable!() };
        let fid = *fid;
        let mark = self.roots.len();
        self.roots.push(f.clone());
        self.roots.push(new_target.clone());
        self.roots.extend_from_slice(args);
        let r = self.construct_inner(fid, args, new_target);
        self.roots.truncate(mark);
        r
    }

    fn construct_inner(&mut self, fid: ObjId, args: &[Value], new_target: &Value) -> Res {
        if self.native_depth >= self.limits.native_depth {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        match &self.obj(fid).kind {
            Kind::Native { f, data, .. } => {
                let nf = *f;
                let data = data.clone();
                self.native_depth += 1;
                let saved = core::mem::replace(&mut self.new_target, new_target.clone());
                let saved_data = core::mem::replace(&mut self.data, data);
                let mark = self.roots.len();
                let r = nf(self, &Value::Undefined, args);
                self.roots.truncate(mark);
                self.new_target = saved;
                self.data = saved_data;
                self.native_depth -= 1;
                r
            }
            Kind::Bound { target, args: ba, .. } => {
                let t = *target;
                let mut all = ba.clone();
                all.extend_from_slice(args);
                let nt = if matches!(new_target, Value::Obj(n) if *n == fid) {
                    Value::Obj(t)
                } else {
                    new_target.clone()
                };
                self.construct(&Value::Obj(t), &all, &nt)
            }
            Kind::Proxy(t, h) => {
                let (t, h) = (*t, *h);
                crate::builtins::proxy::construct(self, t, h, args, new_target)
            }
            Kind::Function(c) => {
                let derived = c.code.kind == FuncKind::DerivedConstructor;
                let fields = c.fields;
                if derived {
                    let frame = self.make_frame(
                        fid,
                        Value::Undefined,
                        args.to_vec(),
                        new_target.clone(),
                        FrameKind::Derived,
                    )?;
                    self.native_depth += 1;
                    let r = self.run_frame(frame, Input::Start);
                    self.native_depth -= 1;
                    return match r {
                        Resumed::Returned(v) => Ok(v),
                        Resumed::Threw(e) => Err(e),
                        Resumed::Suspended(..) => Err(self.type_error("unexpected suspension")),
                    };
                }
                let this = self.ordinary_create_from(new_target, "Object")?;
                self.roots.push(Value::Obj(this));
                if let Some(init) = fields {
                    self.call(&Value::Obj(init), &Value::Obj(this), &[])?;
                }
                let frame = self.make_frame(
                    fid,
                    Value::Obj(this),
                    args.to_vec(),
                    new_target.clone(),
                    FrameKind::Construct,
                )?;
                self.native_depth += 1;
                let r = self.run_frame(frame, Input::Start);
                self.native_depth -= 1;
                match r {
                    Resumed::Returned(v) => Ok(v),
                    Resumed::Threw(e) => Err(e),
                    Resumed::Suspended(..) => Err(self.type_error("unexpected suspension")),
                }
            }
            _ => self.throw_type("not a constructor"),
        }
    }

    /// A new object whose prototype is `new_target.prototype`.
    pub fn ordinary_create_from(
        &mut self,
        new_target: &Value,
        _fallback: &str,
    ) -> Result<ObjId, Value> {
        let proto = match self.get(new_target, &PropKey::from("prototype"))? {
            Value::Obj(p) => Some(p),
            _ => self.intr.object_proto,
        };
        Ok(self.alloc(proto, Kind::Ordinary, "Object"))
    }

    /// The prototype for a built-in constructor's new object.
    pub fn proto_from_new_target(
        &mut self,
        default: Option<ObjId>,
    ) -> Result<Option<ObjId>, Value> {
        let nt = self.new_target.clone();
        if nt.is_nullish() {
            return Ok(default);
        }
        Ok(match self.get(&nt, &PropKey::from("prototype"))? {
            Value::Obj(p) => Some(p),
            _ => default,
        })
    }

    pub fn make_frame(
        &mut self,
        fid: ObjId,
        this: Value,
        args: Vec<Value>,
        new_target: Value,
        kind: FrameKind,
    ) -> Result<Frame, Value> {
        if self.frames.len() >= self.limits.frames {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let Kind::Function(c) = &self.obj(fid).kind else {
            return self.throw_type("not a function");
        };
        let code = c.code.clone();
        let parent = c.env;
        let mut slots = vec![Value::Undefined; code.env_size as usize];
        let this = if code.has_this_slots() && !code.strict && this.is_nullish() {
            Value::Obj(self.global)
        } else {
            this
        };
        if code.has_this_slots() && slots.len() >= 3 {
            slots[SLOT_THIS as usize] = this.clone();
            slots[SLOT_CALLEE as usize] = Value::Obj(fid);
            slots[SLOT_NEW_TARGET as usize] = new_target.clone();
        }
        let env = self.alloc(None, Kind::Env(slots, parent), "Env");
        let kind = if code.is_async && !code.is_gen {
            let p = self.new_promise();
            FrameKind::Async(p)
        } else if code.is_gen {
            FrameKind::Generator
        } else {
            kind
        };
        Ok(Frame {
            code,
            ip: 0,
            stack: Vec::new(),
            env,
            fenv: env,
            this,
            callee: Value::Obj(fid),
            new_target,
            args,
            handlers: Vec::new(),
            boundary: false,
            kind,
        })
    }

    /// Runs a script's compiled code.
    pub fn run_code(&mut self, code: Rc<Code>) -> Res {
        let slots = vec![Value::Undefined; code.env_size as usize];
        let env = self.alloc(None, Kind::Env(slots, None), "Env");
        let frame = Frame {
            code,
            ip: 0,
            stack: Vec::new(),
            env,
            fenv: env,
            this: Value::Obj(self.global),
            callee: Value::Undefined,
            new_target: Value::Undefined,
            args: Vec::new(),
            handlers: Vec::new(),
            boundary: false,
            kind: FrameKind::Normal,
        };
        match self.run_frame(frame, Input::Start) {
            Resumed::Returned(v) => Ok(v),
            Resumed::Threw(e) => Err(e),
            Resumed::Suspended(..) => Err(self.type_error("unexpected suspension")),
        }
    }

    /// Runs (or resumes) a frame until it returns, throws or suspends.
    pub fn run_frame(&mut self, mut frame: Frame, input: Input) -> Resumed {
        frame.boundary = true;
        let mut pending = None;
        match input {
            Input::Start => {}
            Input::Normal(v) => frame.stack.push(v),
            Input::Throw(e) => pending = Some(e),
        }
        self.frames.push(frame);
        let base = self.frames.len() - 1;
        let r = self.run(base, pending);
        if let Some(f) = self.suspended.take() {
            return Resumed::Suspended(f, r.unwrap_or(Value::Undefined));
        }
        match r {
            Ok(v) => Resumed::Returned(v),
            Err(e) => Resumed::Threw(e),
        }
    }

    fn start_generator(&mut self, frame: Frame, is_async: bool) -> Res {
        // Run the prologue (parameters) up to GenStart.
        let proto_default =
            if is_async { self.intr.async_iter_proto } else { self.intr.generator_proto };
        let callee = frame.callee.clone();
        let proto = match self.get(&callee, &PropKey::from("prototype"))? {
            Value::Obj(p) => Some(p),
            _ => proto_default,
        };
        match self.run_frame(frame, Input::Start) {
            Resumed::Suspended(f, _) => {
                let class = if is_async { "AsyncGenerator" } else { "Generator" };
                let g = self.alloc(proto, Kind::Generator(Some(f), is_async), class);
                Ok(Value::Obj(g))
            }
            Resumed::Threw(e) => Err(e),
            Resumed::Returned(_) => self.throw_type("generator returned early"),
        }
    }

    fn start_async(&mut self, frame: Frame) -> Res {
        let FrameKind::Async(p) = frame.kind else { return self.throw_type("not async") };
        self.roots.push(Value::Obj(p));
        let r = self.run_frame(frame, Input::Start);
        self.after_async_step(r, p);
        Ok(Value::Obj(p))
    }

    /// Handles an async function's frame after it ran a step.
    pub fn after_async_step(&mut self, r: Resumed, p: ObjId) {
        match r {
            Resumed::Returned(v) => self.resolve_promise(p, v),
            Resumed::Threw(e) => self.reject_promise(p, e),
            Resumed::Suspended(f, awaited) => {
                let s = self.alloc(None, Kind::Suspended(Some(f)), "Suspended");
                self.await_value(awaited, s);
            }
        }
    }

    /// Resumes `s` (a suspended async function) when `v` settles.
    pub fn await_value(&mut self, v: Value, s: ObjId) {
        self.roots.push(Value::Obj(s));
        let p = match self.promise_resolve_value(v) {
            Ok(p) => p,
            Err(e) => {
                let p = self.new_promise();
                self.reject_promise(p, e);
                p
            }
        };
        let r = Reaction {
            on_ok: Value::Undefined,
            on_err: Value::Undefined,
            target: Value::Undefined,
            resume: Some(s),
        };
        self.add_reaction(p, r);
    }

    // ---- promises (the machinery; the API is in builtins::promise) ----

    pub fn new_promise(&mut self) -> ObjId {
        let p = self.intr.promise_proto;
        self.alloc(
            p,
            Kind::Promise(Promise {
                state: PromiseState::Pending,
                value: Value::Undefined,
                reactions: Vec::new(),
                handled: false,
            }),
            "Promise",
        )
    }

    pub fn promise_resolve_value(&mut self, v: Value) -> Result<ObjId, Value> {
        if let Value::Obj(o) = &v
            && let Kind::Promise(_) = self.obj(*o).kind
            && self.obj(*o).proto == self.intr.promise_proto
        {
            return Ok(*o);
        }
        let p = self.new_promise();
        self.resolve_promise(p, v);
        Ok(p)
    }

    pub fn resolve_promise(&mut self, p: ObjId, v: Value) {
        if let Value::Obj(o) = &v {
            if *o == p {
                let e = self.type_error("Chaining cycle detected for promise");
                return self.reject_promise(p, e);
            }
            let then = match self.get(&v, &PropKey::from("then")) {
                Ok(t) => t,
                Err(e) => return self.reject_promise(p, e),
            };
            if self.is_callable(&then) {
                self.jobs.push_back(Job::Thenable(p, v, then));
                return;
            }
        }
        self.settle(p, v, PromiseState::Fulfilled);
    }

    pub fn reject_promise(&mut self, p: ObjId, e: Value) {
        self.settle(p, e, PromiseState::Rejected);
    }

    fn settle(&mut self, p: ObjId, v: Value, state: PromiseState) {
        let reactions = {
            let Kind::Promise(pr) = &mut self.obj_mut(p).kind else { return };
            if pr.state != PromiseState::Pending {
                return;
            }
            pr.state = state;
            pr.value = v.clone();
            core::mem::take(&mut pr.reactions)
        };
        if state == PromiseState::Rejected && reactions.is_empty() {
            let handled = matches!(&self.obj(p).kind, Kind::Promise(pr) if pr.handled);
            if !handled {
                self.unhandled.push(p);
            }
        }
        for r in reactions {
            self.jobs.push_back(Job::Reaction(r, v.clone(), state == PromiseState::Fulfilled));
        }
    }

    pub fn add_reaction(&mut self, p: ObjId, r: Reaction) {
        let Kind::Promise(pr) = &mut self.obj_mut(p).kind else { return };
        pr.handled = true;
        match pr.state {
            PromiseState::Pending => pr.reactions.push(r),
            s => {
                let v = pr.value.clone();
                self.unhandled.retain(|x| *x != p);
                self.jobs.push_back(Job::Reaction(r, v, s == PromiseState::Fulfilled));
            }
        }
    }

    /// Runs queued promise jobs until none are left.
    pub fn run_jobs(&mut self) {
        while !self.jobs.is_empty() {
            self.steps_left = self.limits.steps;
            self.terminating = false;
            self.run_one_job();
            self.maybe_gc();
        }
        self.report_unhandled();
    }

    /// Runs the oldest queued job, if any.
    pub fn run_one_job(&mut self) {
        let Some(job) = self.jobs.pop_front() else { return };
        let mark = self.roots.len();
        self.run_job(job);
        self.roots.truncate(mark);
    }

    fn run_job(&mut self, job: Job) {
        {
            match job {
                Job::Reaction(r, v, ok) => {
                    if let Some(s) = r.resume {
                        let f = match &mut self.obj_mut(s).kind {
                            Kind::Suspended(f) => f.take(),
                            _ => None,
                        };
                        if let Some(f) = f {
                            let input = if ok { Input::Normal(v) } else { Input::Throw(v) };
                            self.resume_suspended(*f, input);
                        }
                        return;
                    }
                    let handler = if ok { r.on_ok.clone() } else { r.on_err.clone() };
                    let result = if self.is_callable(&handler) {
                        self.call(&handler, &Value::Undefined, &[v])
                    } else if ok {
                        Ok(v)
                    } else {
                        Err(v)
                    };
                    if let Value::Obj(t) = r.target {
                        match result {
                            Ok(x) => self.resolve_promise(t, x),
                            Err(e) => self.reject_promise(t, e),
                        }
                    } else if let Err(e) = result {
                        self.report(&e);
                    }
                }
                Job::Thenable(p, thenable, then) => {
                    let (res, rej) = crate::builtins::promise::resolving_functions(self, p);
                    if let Err(e) = self.call(&then, &thenable, &[Value::Obj(res), Value::Obj(rej)])
                    {
                        let _ = self.call(&Value::Obj(rej), &Value::Undefined, &[e]);
                    }
                }
                Job::Call(f) => {
                    if let Err(e) = self.call(&f, &Value::Undefined, &[]) {
                        self.report(&e);
                    }
                }
            }
        }
    }

    fn report_unhandled(&mut self) {
        let unhandled = core::mem::take(&mut self.unhandled);
        for p in unhandled {
            if let Kind::Promise(pr) = &self.obj(p).kind
                && !pr.handled
                && pr.state == PromiseState::Rejected
            {
                let v = pr.value.clone();
                let text = format!("Uncaught (in promise) {}", self.error_text(&v));
                self.host.console("error", &text);
            }
        }
    }

    /// Resumes a suspended async function or async generator step.
    fn resume_suspended(&mut self, f: Frame, input: Input) {
        match f.kind {
            FrameKind::Async(p) => {
                let r = self.run_frame(f, input);
                self.after_async_step(r, p);
            }
            FrameKind::Generator => {
                crate::builtins::generator::resume_async_gen_after_await(self, f, input);
            }
            _ => {}
        }
    }

    /// The text of an uncaught error, with its stack.
    pub fn error_text(&self, v: &Value) -> String {
        if let Value::Obj(o) = v
            && let Some(p) = self.obj(*o).props.get(&PropKey::from("stack"))
            && let Value::Str(s) = &p.value
        {
            return s.to_rust();
        }
        self.display(v)
    }

    pub fn report(&mut self, e: &Value) {
        let text = format!("Uncaught {}", self.error_text(e));
        self.host.console("error", &text);
    }

    // ---- garbage collection ----

    pub fn maybe_gc(&mut self) {
        if self.heap.since_gc >= self.gc_threshold {
            self.gc();
        }
    }

    pub fn gc(&mut self) {
        let mut roots = vec![self.global];
        for f in &self.frames {
            f.trace(&mut roots);
        }
        if let Some(f) = &self.suspended {
            f.trace(&mut roots);
        }
        self.roots.iter().for_each(|v| trace_value(v, &mut roots));
        self.pinned.iter().flatten().for_each(|v| trace_value(v, &mut roots));
        trace_value(&self.new_target, &mut roots);
        trace_value(&self.data, &mut roots);
        for j in &self.jobs {
            match j {
                Job::Reaction(r, v, _) => {
                    trace_value(&r.on_ok, &mut roots);
                    trace_value(&r.on_err, &mut roots);
                    trace_value(&r.target, &mut roots);
                    roots.extend(r.resume);
                    trace_value(v, &mut roots);
                }
                Job::Thenable(p, a, b) => {
                    roots.push(*p);
                    trace_value(a, &mut roots);
                    trace_value(b, &mut roots);
                }
                Job::Call(f) => trace_value(f, &mut roots),
            }
        }
        roots.extend(self.unhandled.iter().copied());
        roots.extend(self.templates.iter().map(|t| t.1));
        let i = &self.intr;
        for p in [
            i.object_proto,
            i.function_proto,
            i.array_proto,
            i.string_proto,
            i.number_proto,
            i.boolean_proto,
            i.symbol_proto,
            i.error_proto,
            i.type_error_proto,
            i.range_error_proto,
            i.reference_error_proto,
            i.syntax_error_proto,
            i.uri_error_proto,
            i.iterator_proto,
            i.array_iter_proto,
            i.generator_proto,
            i.async_iter_proto,
            i.promise_proto,
            i.promise_ctor,
            i.map_proto,
            i.set_proto,
            i.regexp_proto,
            i.date_proto,
            i.array_buffer_proto,
            i.array_values,
            i.throw_type_error,
        ]
        .into_iter()
        .flatten()
        {
            roots.push(p);
        }
        roots.extend(i.typed_protos.iter().copied());
        self.heap.collect(roots);
        self.gc_threshold = (self.heap.live).max(50_000);
    }

    /// Keeps a value alive for the host; returns a handle.
    pub fn pin(&mut self, v: Value) -> usize {
        if let Some(i) = self.pinned.iter().position(|p| p.is_none()) {
            self.pinned[i] = Some(v);
            return i;
        }
        self.pinned.push(Some(v));
        self.pinned.len() - 1
    }

    pub fn unpin(&mut self, h: usize) {
        if let Some(p) = self.pinned.get_mut(h) {
            *p = None;
        }
    }

    pub fn pinned(&self, h: usize) -> Value {
        self.pinned.get(h).cloned().flatten().unwrap_or(Value::Undefined)
    }

    // ---- operators ----

    pub fn loose_equals(&mut self, a: &Value, b: &Value) -> Result<bool, Value> {
        Ok(match (a, b) {
            (Value::Undefined | Value::Null, Value::Undefined | Value::Null) => true,
            (Value::Undefined | Value::Null, _) | (_, Value::Undefined | Value::Null) => false,
            (Value::Num(_), Value::Str(_)) => {
                let y = self.to_number(b)?;
                matches!(a, Value::Num(x) if *x == y)
            }
            (Value::Str(_), Value::Num(_)) => return self.loose_equals(b, a),
            (Value::Bool(_), _) => {
                let x = self.to_number(a)?;
                return self.loose_equals(&Value::Num(x), b);
            }
            (_, Value::Bool(_)) => {
                let y = self.to_number(b)?;
                return self.loose_equals(a, &Value::Num(y));
            }
            (Value::Obj(_), Value::Num(_) | Value::Str(_) | Value::Sym(_)) => {
                let p = self.to_primitive(a, "default")?;
                return self.loose_equals(&p, b);
            }
            (Value::Num(_) | Value::Str(_) | Value::Sym(_), Value::Obj(_)) => {
                let p = self.to_primitive(b, "default")?;
                return self.loose_equals(a, &p);
            }
            _ => strict_equals(a, b),
        })
    }

    /// IsLessThan; None means undefined (NaN involved).
    fn less_than(&mut self, a: &Value, b: &Value, left_first: bool) -> Result<Option<bool>, Value> {
        let (pa, pb) = if left_first {
            let pa = self.to_primitive(a, "number")?;
            let pb = self.to_primitive(b, "number")?;
            (pa, pb)
        } else {
            let pb = self.to_primitive(b, "number")?;
            let pa = self.to_primitive(a, "number")?;
            (pa, pb)
        };
        if let (Value::Str(x), Value::Str(y)) = (&pa, &pb) {
            return Ok(Some(x.units() < y.units()));
        }
        let x = self.to_number(&pa)?;
        let y = self.to_number(&pb)?;
        if x.is_nan() || y.is_nan() {
            return Ok(None);
        }
        Ok(Some(x < y))
    }

    pub fn binary(&mut self, op: BinOp, a: &Value, b: &Value) -> Res {
        // Number fast paths.
        if let (Value::Num(x), Value::Num(y)) = (a, b) {
            let (x, y) = (*x, *y);
            let r = match op {
                BinOp::Add => Some(Value::Num(x + y)),
                BinOp::Sub => Some(Value::Num(x - y)),
                BinOp::Mul => Some(Value::Num(x * y)),
                BinOp::Div => Some(Value::Num(x / y)),
                BinOp::Lt => Some(Value::Bool(x < y)),
                BinOp::Gt => Some(Value::Bool(x > y)),
                BinOp::Le => Some(Value::Bool(x <= y)),
                BinOp::Ge => Some(Value::Bool(x >= y)),
                BinOp::StrictEq | BinOp::Eq => Some(Value::Bool(x == y)),
                BinOp::StrictNe | BinOp::Ne => Some(Value::Bool(x != y)),
                _ => None,
            };
            if let Some(r) = r {
                return Ok(r);
            }
        }
        Ok(match op {
            BinOp::Add => {
                let pa = self.to_primitive(a, "default")?;
                let pb = self.to_primitive(b, "default")?;
                if matches!(pa, Value::Str(_)) || matches!(pb, Value::Str(_)) {
                    let x = self.to_string(&pa)?;
                    let y = self.to_string(&pb)?;
                    if x.len() + y.len() > (1 << 29) {
                        return Err(self.range_error("Invalid string length"));
                    }
                    Value::Str(x.concat(&y))
                } else {
                    Value::Num(self.to_number(&pa)? + self.to_number(&pb)?)
                }
            }
            BinOp::Sub => Value::Num(self.to_number(a)? - self.to_number(b)?),
            BinOp::Mul => Value::Num(self.to_number(a)? * self.to_number(b)?),
            BinOp::Div => Value::Num(self.to_number(a)? / self.to_number(b)?),
            BinOp::Mod => {
                let x = self.to_number(a)?;
                let y = self.to_number(b)?;
                Value::Num(foddi_math::fmod(x, y))
            }
            BinOp::Exp => {
                let x = self.to_number(a)?;
                let y = self.to_number(b)?;
                Value::Num(js_pow(x, y))
            }
            BinOp::Shl => {
                let x = number::to_int32(self.to_number(a)?);
                let y = number::to_uint32(self.to_number(b)?) & 31;
                Value::Num(x.wrapping_shl(y) as f64)
            }
            BinOp::Shr => {
                let x = number::to_int32(self.to_number(a)?);
                let y = number::to_uint32(self.to_number(b)?) & 31;
                Value::Num((x >> y) as f64)
            }
            BinOp::UShr => {
                let x = number::to_uint32(self.to_number(a)?);
                let y = number::to_uint32(self.to_number(b)?) & 31;
                Value::Num((x >> y) as f64)
            }
            BinOp::BitAnd => Value::Num(
                (number::to_int32(self.to_number(a)?) & number::to_int32(self.to_number(b)?))
                    as f64,
            ),
            BinOp::BitOr => Value::Num(
                (number::to_int32(self.to_number(a)?) | number::to_int32(self.to_number(b)?))
                    as f64,
            ),
            BinOp::BitXor => Value::Num(
                (number::to_int32(self.to_number(a)?) ^ number::to_int32(self.to_number(b)?))
                    as f64,
            ),
            BinOp::StrictEq => Value::Bool(strict_equals(a, b)),
            BinOp::StrictNe => Value::Bool(!strict_equals(a, b)),
            BinOp::Eq => Value::Bool(self.loose_equals(a, b)?),
            BinOp::Ne => Value::Bool(!self.loose_equals(a, b)?),
            BinOp::Lt => Value::Bool(self.less_than(a, b, true)? == Some(true)),
            BinOp::Gt => Value::Bool(self.less_than(b, a, false)? == Some(true)),
            BinOp::Le => Value::Bool(self.less_than(b, a, false)? == Some(false)),
            BinOp::Ge => Value::Bool(self.less_than(a, b, true)? == Some(false)),
            BinOp::In => {
                let Value::Obj(o) = b else {
                    return self.throw_type(
                        "Cannot use 'in' operator to search for a key in a non-object",
                    );
                };
                let k = self.to_key(a)?;
                Value::Bool(self.has_property(*o, &k)?)
            }
            BinOp::InstanceOf => Value::Bool(self.instance_of(a, b)?),
        })
    }

    pub fn instance_of(&mut self, v: &Value, c: &Value) -> Result<bool, Value> {
        if !matches!(c, Value::Obj(_)) {
            return self.throw_type("Right-hand side of 'instanceof' is not an object");
        }
        let h = self.get(c, &PropKey::Sym(self.sym.has_instance))?;
        if !h.is_nullish() && !self.is_intrinsic_has_instance(&h) {
            let r = self.call(&h, c, core::slice::from_ref(v))?;
            return Ok(r.truthy());
        }
        if !self.is_callable(c) {
            return self.throw_type("Right-hand side of 'instanceof' is not callable");
        }
        self.ordinary_has_instance(c, v)
    }

    fn is_intrinsic_has_instance(&self, h: &Value) -> bool {
        matches!(h, Value::Obj(o) if matches!(&self.obj(*o).kind, Kind::Native { f, .. } if core::ptr::eq(*f as *const (), crate::builtins::function::has_instance as *const ())))
    }

    pub fn ordinary_has_instance(&mut self, c: &Value, v: &Value) -> Result<bool, Value> {
        if let Value::Obj(co) = c
            && let Kind::Bound { target, .. } = self.obj(*co).kind
        {
            return self.instance_of(v, &Value::Obj(target));
        }
        let &Value::Obj(mut o) = v else { return Ok(false) };
        let proto = self.get(c, &PropKey::from("prototype"))?;
        let Value::Obj(p) = proto else {
            return self.throw_type("Function has non-object prototype in instanceof check");
        };
        loop {
            match self.get_prototype_of(o)? {
                Some(x) if x == p => return Ok(true),
                Some(x) => o = x,
                None => return Ok(false),
            }
        }
    }

    pub fn get_prototype_of(&mut self, o: ObjId) -> Result<Option<ObjId>, Value> {
        if let Kind::Proxy(t, h) = self.obj(o).kind {
            return crate::builtins::proxy::get_prototype_of(self, t, h);
        }
        Ok(self.obj(o).proto)
    }

    // ---- iteration ----

    pub fn get_iterator(&mut self, v: &Value) -> Res {
        let m = self.get(v, &PropKey::Sym(self.sym.iterator))?;
        if !self.is_callable(&m) {
            return self.throw_type(&format!("{} is not iterable", self.display(v)));
        }
        let it = self.call(&m, v, &[])?;
        if !matches!(it, Value::Obj(_)) {
            return self.throw_type("Result of the Symbol.iterator method is not an object");
        }
        Ok(it)
    }

    pub fn get_async_iterator(&mut self, v: &Value) -> Res {
        let m = self.get(v, &PropKey::Sym(self.sym.async_iterator))?;
        if m.is_nullish() {
            // CreateAsyncFromSyncIterator, simplified: the sync iterator,
            // whose values are awaited by the loop.
            return self.get_iterator(v);
        }
        self.call(&m, v, &[])
    }

    /// One step: Some(value), or None when done.
    pub fn iter_step(&mut self, it: &Value) -> Result<Option<Value>, Value> {
        if let Value::Obj(o) = it
            && let Some(r) = crate::builtins::iter::fast_step(self, *o)
        {
            return r;
        }
        let next = self.get(it, &PropKey::from("next"))?;
        let r = self.call(&next, it, &[])?;
        if !matches!(r, Value::Obj(_)) {
            return self.throw_type("Iterator result is not an object");
        }
        let done = self.get(&r, &PropKey::from("done"))?;
        if done.truthy() {
            return Ok(None);
        }
        Ok(Some(self.get(&r, &PropKey::from("value"))?))
    }

    pub fn iter_close(&mut self, it: &Value) -> Result<(), Value> {
        let r = self.get(it, &PropKey::from("return"))?;
        if self.is_callable(&r) {
            self.call(&r, it, &[])?;
        }
        Ok(())
    }

    pub fn iterate_to_vec(&mut self, v: &Value) -> Result<Vec<Value>, Value> {
        if let Value::Obj(o) = v
            && let Kind::Array(items) = &self.obj(*o).kind
            && self.array_iteration_is_plain(*o)
        {
            return Ok(items.clone());
        }
        let it = self.get_iterator(v)?;
        let mark = self.roots.len();
        self.roots.push(it.clone());
        let mut out = Vec::new();
        while let Some(x) = self.iter_step(&it)? {
            self.roots.push(x.clone());
            out.push(x);
        }
        self.roots.truncate(mark);
        Ok(out)
    }

    /// Whether iterating this array would just read its elements.
    pub fn array_iteration_is_plain(&self, o: ObjId) -> bool {
        let obj = self.obj(o);
        if obj.proto != self.intr.array_proto
            || obj.props.get(&PropKey::Sym(self.sym.iterator)).is_some()
        {
            return false;
        }
        let Some(ap) = self.intr.array_proto else { return false };
        let ok_values = matches!(self.obj(ap).props.get(&PropKey::Sym(self.sym.iterator)), Some(p) if matches!(p.value, Value::Obj(f) if Some(f) == self.intr.array_values));
        let ok_next = self.intr.array_iter_proto.is_some_and(|ip| {
            matches!(self.obj(ip).props.get(&PropKey::from("next")), Some(p) if matches!(&p.value, Value::Obj(f) if matches!(&self.obj(*f).kind, Kind::Native { f, .. } if core::ptr::eq(*f as *const (), crate::builtins::iter::array_iter_next as *const ()))))
        });
        ok_values && ok_next
    }

    // ---- the instruction loop ----

    fn template_object(&mut self, code: &Rc<Code>, idx: u32) -> Res {
        let site = code.templates[idx as usize].clone();
        let key = Rc::as_ptr(&site) as usize;
        if let Some((_, o)) = self.templates.iter().find(|t| t.0 == key) {
            return Ok(Value::Obj(*o));
        }
        let cooked: Vec<Value> = site
            .cooked
            .iter()
            .map(|c| c.clone().map(Value::Str).unwrap_or(Value::Undefined))
            .collect();
        let raw: Vec<Value> = site.raw.iter().map(|r| Value::Str(r.clone())).collect();
        let raw = self.new_array(raw);
        let arr = self.new_array(cooked);
        self.put(arr, "raw", Value::Obj(raw), 0);
        self.obj_mut(arr).extensible = false;
        self.obj_mut(raw).extensible = false;
        self.templates.push((key, arr));
        Ok(Value::Obj(arr))
    }

    fn env_slot(&self, env: ObjId, hops: u32, slot: u32) -> Option<(ObjId, usize)> {
        let mut e = env;
        for _ in 0..hops {
            let Kind::Env(_, parent) = &self.obj(e).kind else { return None };
            e = (*parent)?;
        }
        Some((e, slot as usize))
    }

    fn get_var(&self, env: ObjId, hops: u32, slot: u32) -> Value {
        match self.env_slot(env, hops, slot) {
            Some((e, s)) => match &self.obj(e).kind {
                Kind::Env(v, _) => v.get(s).cloned().unwrap_or(Value::Undefined),
                _ => Value::Undefined,
            },
            None => Value::Undefined,
        }
    }

    fn set_var(&mut self, env: ObjId, hops: u32, slot: u32, v: Value) {
        if let Some((e, s)) = self.env_slot(env, hops, slot)
            && let Kind::Env(vals, _) = &mut self.obj_mut(e).kind
            && s < vals.len()
        {
            vals[s] = v;
        }
    }

    fn const_str(code: &Code, k: u32) -> JsStr {
        match &code.consts[k as usize] {
            Const::Str(s) => s.clone(),
            Const::Num(n) => JsStr::from(number::to_string(*n)),
        }
    }

    /// The main loop: runs frames from `base` up until the base frame
    /// returns. `pending` is an exception to throw first (generator.throw).
    fn run(&mut self, base: usize, pending: Option<Value>) -> Res {
        let mut err = pending;
        loop {
            if let Some(e) = err.take() {
                // Unwind to the nearest handler at or above `base`.
                loop {
                    let n = self.frames.len();
                    let f = &mut self.frames[n - 1];
                    if !self.terminating
                        && let Some((ip, sp, env)) = f.handlers.pop()
                    {
                        f.stack.truncate(sp);
                        f.stack.push(e.clone());
                        f.ip = ip;
                        f.env = env;
                        break;
                    }
                    let f = self.frames.pop().expect("frame");
                    if n - 1 == base {
                        let _ = f;
                        return Err(e);
                    }
                }
                continue;
            }
            match self.step(base) {
                Ok(Some(v)) => return Ok(v),
                Ok(None) => {}
                Err(e) => err = Some(e),
            }
        }
    }

    /// Runs instructions of the top frame until a call returns to Rust
    /// (Some) or a new frame starts (None).
    fn step(&mut self, base: usize) -> Result<Option<Value>, Value> {
        let fi = self.frames.len() - 1;
        let code = self.frames[fi].code.clone();
        let mut ip = self.frames[fi].ip;
        let mut env = self.frames[fi].env;
        macro_rules! fr {
            () => {
                self.frames[fi]
            };
        }
        macro_rules! save {
            () => {
                self.frames[fi].ip = ip;
                self.frames[fi].env = env;
            };
        }
        loop {
            if self.steps_left == 0 {
                save!();
                self.terminating = true;
                return Err(self.range_error("The script ran too long and was stopped"));
            }
            self.steps_left -= 1;
            if self.heap.since_gc >= self.gc_threshold {
                save!();
                if self.heap.live > self.limits.objects {
                    self.gc();
                    if self.heap.live > self.limits.objects {
                        self.terminating = true;
                        return Err(
                            self.range_error("The script used too much memory and was stopped")
                        );
                    }
                } else {
                    self.gc();
                }
            }
            let Some(&op) = code.ops.get(ip) else {
                save!();
                return self.do_return(base, Value::Undefined);
            };
            ip += 1;
            match op {
                Op::Undef => fr!().stack.push(Value::Undefined),
                Op::Null => fr!().stack.push(Value::Null),
                Op::True => fr!().stack.push(Value::Bool(true)),
                Op::False => fr!().stack.push(Value::Bool(false)),
                Op::Int(i) => fr!().stack.push(Value::Num(i as f64)),
                Op::Const(k) => {
                    let v = match &code.consts[k as usize] {
                        Const::Num(n) => Value::Num(*n),
                        Const::Str(s) => Value::Str(s.clone()),
                    };
                    fr!().stack.push(v);
                }
                Op::Pop => {
                    fr!().stack.pop();
                }
                Op::Dup => {
                    let v = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    fr!().stack.push(v);
                }
                Op::Dup2 => {
                    let n = fr!().stack.len();
                    let a = fr!().stack[n - 2].clone();
                    let b = fr!().stack[n - 1].clone();
                    fr!().stack.push(a);
                    fr!().stack.push(b);
                }
                Op::Swap => {
                    let n = fr!().stack.len();
                    fr!().stack.swap(n - 1, n - 2);
                }
                Op::Rot3 => {
                    let v = pop!(fr!());
                    let n = fr!().stack.len();
                    fr!().stack.insert(n - 2, v);
                }
                Op::Rot4 => {
                    let v = pop!(fr!());
                    let n = fr!().stack.len();
                    fr!().stack.insert(n - 3, v);
                }
                Op::GetVar(h, s) => {
                    let v = self.get_var(env, h, s);
                    fr!().stack.push(v);
                }
                Op::SetVar(h, s) => {
                    let v = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    self.set_var(env, h, s, v);
                }
                Op::GetGlobal(k) => {
                    let name = Self::const_str(&code, k);
                    let key = PropKey::Str(name.clone());
                    let g = self.global;
                    // Own data property fast path.
                    let v = match self.obj(g).props.get(&key) {
                        Some(p) if !p.is_accessor() => p.value.clone(),
                        _ => {
                            save!();
                            if !self.has_property(g, &key)? {
                                return Err(
                                    self.reference_error(&format!("{} is not defined", name))
                                );
                            }
                            self.get_from(g, &key, &Value::Obj(g))?
                        }
                    };
                    fr!().stack.push(v);
                }
                Op::SetGlobal(k) => {
                    let name = Self::const_str(&code, k);
                    let v = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    let g = self.global;
                    let key = PropKey::Str(name.clone());
                    if let Some(p) = self.obj_mut(g).props.get_mut(&key)
                        && !p.is_accessor()
                        && p.flags & WRITABLE != 0
                    {
                        p.value = v;
                        continue;
                    }
                    save!();
                    if code.strict && !self.has_property(g, &key)? {
                        return Err(self.reference_error(&format!("{} is not defined", name)));
                    }
                    self.put_value(&Value::Obj(g), key, v)?;
                }
                Op::TypeofGlobal(k) => {
                    let key = PropKey::Str(Self::const_str(&code, k));
                    let g = self.global;
                    save!();
                    let v = if self.has_property(g, &key)? {
                        self.get_from(g, &key, &Value::Obj(g))?
                    } else {
                        Value::Undefined
                    };
                    let t = self.typeof_str(&v);
                    fr!().stack.push(Value::str(t));
                }
                Op::DeclGlobal(k) => {
                    let key = PropKey::Str(Self::const_str(&code, k));
                    let g = self.global;
                    if self.own_prop(g, &key).is_none() {
                        self.obj_mut(g)
                            .props
                            .insert(key, Prop::data(Value::Undefined, WRITABLE | ENUMERABLE));
                    }
                }
                Op::DelGlobal(k) => {
                    let key = PropKey::Str(Self::const_str(&code, k));
                    let g = self.global;
                    save!();
                    let r = self.delete(g, &key)?;
                    fr!().stack.push(Value::Bool(r));
                }
                Op::GetProp(k) | Op::GetPropKeep(k) => {
                    let o = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    let key = PropKey::Str(Self::const_str(&code, k));
                    // Fast path: own data property.
                    let fast = match &o {
                        Value::Obj(id) => match self.obj(*id).props.get(&key) {
                            Some(p) if !p.is_accessor() => Some(p.value.clone()),
                            _ => None,
                        },
                        _ => None,
                    };
                    let v = match fast {
                        Some(v) => v,
                        None => {
                            save!();
                            self.get(&o, &key)?
                        }
                    };
                    if matches!(op, Op::GetProp(_)) {
                        fr!().stack.pop();
                    }
                    fr!().stack.push(v);
                }
                Op::SetProp(k) => {
                    let n = fr!().stack.len();
                    let o = fr!().stack[n - 2].clone();
                    let v = fr!().stack[n - 1].clone();
                    save!();
                    self.put_value(&o, PropKey::Str(Self::const_str(&code, k)), v.clone())?;
                    fr!().stack.truncate(n - 2);
                    fr!().stack.push(v);
                }
                Op::GetElem | Op::GetElemKeep => {
                    let n = fr!().stack.len();
                    let o = fr!().stack[n - 2].clone();
                    let k = fr!().stack[n - 1].clone();
                    save!();
                    let v = self.get_elem(&o, &k)?;
                    if matches!(op, Op::GetElem) {
                        fr!().stack.truncate(n - 2);
                    } else {
                        fr!().stack.truncate(n - 1);
                    }
                    fr!().stack.push(v);
                }
                Op::SetElem => {
                    let n = fr!().stack.len();
                    let o = fr!().stack[n - 3].clone();
                    let k = fr!().stack[n - 2].clone();
                    let v = fr!().stack[n - 1].clone();
                    save!();
                    self.set_elem(&o, &k, v.clone())?;
                    fr!().stack.truncate(n - 3);
                    fr!().stack.push(v);
                }
                Op::DelProp(k) => {
                    let o = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    let id = self.to_object(&o)?;
                    let ok = self.delete(id, &PropKey::Str(Self::const_str(&code, k)))?;
                    if !ok && code.strict {
                        return Err(self.type_error("Cannot delete property"));
                    }
                    fr!().stack.pop();
                    fr!().stack.push(Value::Bool(ok));
                }
                Op::DelElem => {
                    let n = fr!().stack.len();
                    let o = fr!().stack[n - 2].clone();
                    let k = fr!().stack[n - 1].clone();
                    save!();
                    let id = self.to_object(&o)?;
                    let key = self.to_key(&k)?;
                    let ok = self.delete(id, &key)?;
                    if !ok && code.strict {
                        return Err(self.type_error("Cannot delete property"));
                    }
                    fr!().stack.truncate(n - 2);
                    fr!().stack.push(Value::Bool(ok));
                }
                Op::DefineField => {
                    let v = pop!(fr!());
                    let k = pop!(fr!());
                    let o = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    let key = self.to_key(&k)?;
                    if let Value::Obj(id) = o {
                        self.define_prop(id, key, Prop::data(v, WEC))?;
                    }
                }
                Op::DefineMethod(kind, enumerable) => {
                    let f = pop!(fr!());
                    let k = pop!(fr!());
                    let o = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    let key = self.to_key(&k)?;
                    if let (Value::Obj(id), Value::Obj(fid)) = (&o, &f) {
                        self.set_home(*fid, *id);
                        self.set_fn_name(*fid, &key, kind);
                        let flags =
                            if enumerable { ENUMERABLE | CONFIGURABLE } else { CONFIGURABLE };
                        self.define_method(
                            *id,
                            key,
                            f.clone(),
                            kind,
                            flags | if kind == 0 { WRITABLE } else { 0 },
                        );
                    }
                }
                Op::CopyProps => {
                    let src = pop!(fr!());
                    let o = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    if let Value::Obj(id) = o {
                        crate::builtins::object::copy_data_props(self, id, &src, &[])?;
                    }
                }
                Op::CopyRest(n) => {
                    let len = fr!().stack.len();
                    let keys: Vec<Value> = fr!().stack.split_off(len - n as usize);
                    let src = pop!(fr!());
                    save!();
                    let mut ex = Vec::new();
                    for k in &keys {
                        ex.push(self.to_key(k)?);
                    }
                    let o = self.new_object();
                    self.roots.push(Value::Obj(o));
                    crate::builtins::object::copy_data_props(self, o, &src, &ex)?;
                    fr!().stack.push(Value::Obj(o));
                }
                Op::NewObject => {
                    let o = self.new_object();
                    fr!().stack.push(Value::Obj(o));
                }
                Op::NewArray(n) => {
                    let len = fr!().stack.len();
                    let items = fr!().stack.split_off(len - n as usize);
                    let a = self.new_array(items);
                    fr!().stack.push(Value::Obj(a));
                }
                Op::ArrayPush => {
                    let v = pop!(fr!());
                    if let Some(Value::Obj(a)) = fr!().stack.last().cloned()
                        && let Kind::Array(items) = &mut self.obj_mut(a).kind
                    {
                        items.push(v);
                    }
                }
                Op::ArrayHole => {
                    if let Some(Value::Obj(a)) = fr!().stack.last().cloned() {
                        let obj = self.obj_mut(a);
                        if let Kind::Array(items) = &mut obj.kind {
                            let n = items.len();
                            items.push(Value::Undefined);
                            mark_holes(&mut obj.holes, n, n + 1);
                        }
                    }
                }
                Op::ArraySpread => {
                    let src = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    let items = self.iterate_to_vec(&src)?;
                    fr!().stack.pop();
                    if let Some(Value::Obj(a)) = fr!().stack.last().cloned()
                        && let Kind::Array(v) = &mut self.obj_mut(a).kind
                    {
                        v.extend(items);
                    }
                }
                Op::Neg | Op::Plus | Op::BitNot | Op::ToNumeric | Op::Inc | Op::Dec => {
                    let v = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    let n = match v {
                        Value::Num(n) => n,
                        _ => {
                            save!();
                            self.to_number(&v)?
                        }
                    };
                    let r = match op {
                        Op::Neg => -n,
                        Op::BitNot => !number::to_int32(n) as f64,
                        Op::Inc => n + 1.0,
                        Op::Dec => n - 1.0,
                        _ => n,
                    };
                    fr!().stack.pop();
                    fr!().stack.push(Value::Num(r));
                }
                Op::Not => {
                    let v = pop!(fr!());
                    fr!().stack.push(Value::Bool(!v.truthy()));
                }
                Op::Typeof => {
                    let v = pop!(fr!());
                    let t = self.typeof_str(&v);
                    fr!().stack.push(Value::str(t));
                }
                Op::Bin(b) => {
                    let n = fr!().stack.len();
                    let r = {
                        let (x, y) = (&self.frames[fi].stack[n - 2], &self.frames[fi].stack[n - 1]);
                        match (x, y, b) {
                            (Value::Num(x), Value::Num(y), BinOp::Add) => Some(Value::Num(x + y)),
                            (Value::Num(x), Value::Num(y), BinOp::Sub) => Some(Value::Num(x - y)),
                            (Value::Num(x), Value::Num(y), BinOp::Lt) => Some(Value::Bool(x < y)),
                            (Value::Num(x), Value::Num(y), BinOp::StrictEq) => {
                                Some(Value::Bool(x == y))
                            }
                            (_, _, BinOp::StrictEq) => Some(Value::Bool(strict_equals(x, y))),
                            (_, _, BinOp::StrictNe) => Some(Value::Bool(!strict_equals(x, y))),
                            _ => None,
                        }
                    };
                    let r = match r {
                        Some(r) => r,
                        None => {
                            let a = fr!().stack[n - 2].clone();
                            let c = fr!().stack[n - 1].clone();
                            save!();
                            self.binary(b, &a, &c)?
                        }
                    };
                    fr!().stack.truncate(n - 2);
                    fr!().stack.push(r);
                }
                Op::Jump(t) => ip = t as usize,
                Op::JumpIfFalse(t) => {
                    if !pop!(fr!()).truthy() {
                        ip = t as usize;
                    }
                }
                Op::JumpIfTrue(t) => {
                    if pop!(fr!()).truthy() {
                        ip = t as usize;
                    }
                }
                Op::JumpIfFalseKeep(t) => {
                    if !fr!().stack.last().is_some_and(|v| v.truthy()) {
                        ip = t as usize;
                    }
                }
                Op::JumpIfTrueKeep(t) => {
                    if fr!().stack.last().is_some_and(|v| v.truthy()) {
                        ip = t as usize;
                    }
                }
                Op::JumpIfNotNullishKeep(t) => {
                    if !fr!().stack.last().is_none_or(|v| v.is_nullish()) {
                        ip = t as usize;
                    }
                }
                Op::JumpIfNotUndef(t) => {
                    if !matches!(fr!().stack.last(), Some(Value::Undefined) | None) {
                        ip = t as usize;
                    }
                }
                Op::Optional(t) => {
                    if fr!().stack.last().is_none_or(|v| v.is_nullish()) {
                        fr!().stack.pop();
                        fr!().stack.push(Value::Undefined);
                        ip = t as usize;
                    }
                }
                Op::Optional2(t) => {
                    let n = fr!().stack.len();
                    if fr!().stack[n - 2].is_nullish() {
                        fr!().stack.truncate(n - 2);
                        fr!().stack.push(Value::Undefined);
                        ip = t as usize;
                    }
                }
                Op::Call(argc) | Op::New(argc) => {
                    let is_new = matches!(op, Op::New(_));
                    let n = fr!().stack.len();
                    let argc = argc as usize;
                    let head = if is_new { 1 } else { 2 };
                    let f = fr!().stack[n - argc - head].clone();
                    let this =
                        if is_new { Value::Undefined } else { fr!().stack[n - argc - 1].clone() };
                    let args: Vec<Value> = fr!().stack[n - argc..].to_vec();
                    save!();
                    if !is_new {
                        // A plain JavaScript function: a new frame, no recursion.
                        if let Value::Obj(fid) = &f
                            && let Kind::Function(c) = &self.obj(*fid).kind
                            && !c.code.is_gen
                            && !c.code.is_async
                            && !matches!(
                                c.code.kind,
                                FuncKind::ClassConstructor | FuncKind::DerivedConstructor
                            )
                        {
                            let fid = *fid;
                            let frame = self.make_frame(
                                fid,
                                this,
                                args,
                                Value::Undefined,
                                FrameKind::Normal,
                            )?;
                            self.frames[fi].stack.truncate(n - argc - head);
                            self.frames.push(frame);
                            return Ok(None);
                        }
                    }
                    let r = if is_new {
                        if !self.is_constructor(&f) {
                            let d = self.callee_name(&code, ip);
                            return Err(self.type_error(&format!("{d} is not a constructor")));
                        }
                        self.construct(&f, &args, &f)?
                    } else {
                        if !self.is_callable(&f) {
                            let d = self.callee_name(&code, ip);
                            return Err(self.type_error(&format!("{d} is not a function")));
                        }
                        self.call(&f, &this, &args)?
                    };
                    self.frames[fi].stack.truncate(n - argc - head);
                    self.frames[fi].stack.push(r);
                    env = self.frames[fi].env;
                }
                Op::CallSpread | Op::NewSpread => {
                    let is_new = matches!(op, Op::NewSpread);
                    let n = fr!().stack.len();
                    let arr = fr!().stack[n - 1].clone();
                    let args = match &arr {
                        Value::Obj(a) => match &self.obj(*a).kind {
                            Kind::Array(v) => v.clone(),
                            _ => Vec::new(),
                        },
                        _ => Vec::new(),
                    };
                    save!();
                    let (f, this, head) = if is_new {
                        (fr!().stack[n - 2].clone(), Value::Undefined, 2)
                    } else {
                        (fr!().stack[n - 3].clone(), fr!().stack[n - 2].clone(), 3)
                    };
                    let r = if is_new {
                        if !self.is_constructor(&f) {
                            let d = self.callee_name(&code, ip);
                            return Err(self.type_error(&format!("{d} is not a constructor")));
                        }
                        self.construct(&f, &args, &f)?
                    } else {
                        if !self.is_callable(&f) {
                            let d = self.callee_name(&code, ip);
                            return Err(self.type_error(&format!("{d} is not a function")));
                        }
                        self.call(&f, &this, &args)?
                    };
                    self.frames[fi].stack.truncate(n - head);
                    self.frames[fi].stack.push(r);
                    env = self.frames[fi].env;
                }
                Op::SuperCall(_) | Op::SuperCallSpread => {
                    let args = match op {
                        Op::SuperCall(argc) => {
                            let n = fr!().stack.len();
                            fr!().stack[n - argc as usize..].to_vec()
                        }
                        _ => match fr!().stack.last() {
                            Some(Value::Obj(a)) => match &self.obj(*a).kind {
                                Kind::Array(v) => v.clone(),
                                _ => Vec::new(),
                            },
                            _ => Vec::new(),
                        },
                    };
                    let drop = match op {
                        Op::SuperCall(argc) => argc as usize,
                        _ => 1,
                    };
                    save!();
                    let this = self.super_call(fi, &args)?;
                    let n = self.frames[fi].stack.len();
                    self.frames[fi].stack.truncate(n - drop);
                    self.frames[fi].stack.push(this);
                }
                Op::Return => {
                    let v = pop!(fr!());
                    save!();
                    if let Some(r) = self.do_return(base, v)? {
                        return Ok(Some(r));
                    }
                    return Ok(None);
                }
                Op::Throw => {
                    let v = pop!(fr!());
                    save!();
                    return Err(v);
                }
                Op::ThrowError(kind, k) => {
                    let msg = Self::const_str(&code, k).to_rust();
                    save!();
                    return Err(match kind {
                        1 => self.reference_error(&msg),
                        2 => self.syntax_error(&msg),
                        _ => self.type_error(&msg),
                    });
                }
                Op::TryStart(t) => {
                    let sp = fr!().stack.len();
                    fr!().handlers.push((t as usize, sp, env));
                }
                Op::TryEnd => {
                    fr!().handlers.pop();
                }
                Op::Closure(idx) => {
                    let c = code.codes[idx as usize].clone();
                    let f = self.make_closure(c, env);
                    fr!().stack.push(Value::Obj(f));
                }
                Op::MakeClass(idx, has_heritage) => {
                    let heritage = pop!(fr!());
                    save!();
                    let c = code.codes[idx as usize].clone();
                    let (ctor, proto) = self.make_class(c, env, has_heritage, heritage)?;
                    fr!().stack.push(Value::Obj(ctor));
                    fr!().stack.push(Value::Obj(proto));
                }
                Op::ClassMethod(kind, is_static) => {
                    let f = pop!(fr!());
                    let k = pop!(fr!());
                    let n = fr!().stack.len();
                    let target = if is_static {
                        fr!().stack[n - 2].clone()
                    } else {
                        fr!().stack[n - 1].clone()
                    };
                    save!();
                    let key = self.to_key(&k)?;
                    if let (Value::Obj(t), Value::Obj(fid)) = (&target, &f) {
                        self.set_home(*fid, *t);
                        self.set_fn_name(*fid, &key, kind);
                        self.define_method(
                            *t,
                            key,
                            f.clone(),
                            kind,
                            CONFIGURABLE | if kind == 0 { WRITABLE } else { 0 },
                        );
                    }
                }
                Op::ClassFields => {
                    let f = pop!(fr!());
                    let n = fr!().stack.len();
                    let (ctor, proto) = (fr!().stack[n - 2].clone(), fr!().stack[n - 1].clone());
                    if let (Value::Obj(c), Value::Obj(p), Value::Obj(fid)) = (ctor, proto, f) {
                        self.set_home(fid, p);
                        if let Kind::Function(cl) = &mut self.obj_mut(c).kind {
                            cl.fields = Some(fid);
                        }
                    }
                }
                Op::ClassStatic => {
                    let f = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    let n = fr!().stack.len();
                    let ctor = fr!().stack[n - 3].clone();
                    save!();
                    if let (Value::Obj(c), Value::Obj(fid)) = (&ctor, &f) {
                        self.set_home(*fid, *c);
                    }
                    self.call(&f, &ctor, &[])?;
                    fr!().stack.pop();
                }
                Op::This => {
                    let v = if fr!().kind == FrameKind::Derived {
                        self.get_var(fr!().fenv, 0, SLOT_THIS)
                    } else {
                        fr!().this.clone()
                    };
                    if fr!().kind == FrameKind::Derived && matches!(v, Value::Undefined) {
                        save!();
                        return Err(self.reference_error(
                            "Must call super constructor in derived class before accessing 'this'",
                        ));
                    }
                    fr!().stack.push(v);
                }
                Op::Callee => {
                    let v = fr!().callee.clone();
                    fr!().stack.push(v);
                }
                Op::NewTarget => {
                    let v = fr!().new_target.clone();
                    fr!().stack.push(v);
                }
                Op::GlobalThis => {
                    let g = self.global;
                    fr!().stack.push(Value::Obj(g));
                }
                Op::SuperBase => {
                    let f = pop!(fr!());
                    let base = match f {
                        Value::Obj(fid) => match &self.obj(fid).kind {
                            Kind::Function(c) => c.home.and_then(|h| self.obj(h).proto),
                            _ => None,
                        },
                        _ => None,
                    };
                    fr!().stack.push(base.map(Value::Obj).unwrap_or(Value::Undefined));
                }
                Op::GetSuper => {
                    let n = fr!().stack.len();
                    let this = fr!().stack[n - 3].clone();
                    let base = fr!().stack[n - 2].clone();
                    let k = fr!().stack[n - 1].clone();
                    save!();
                    let key = self.to_key(&k)?;
                    let Value::Obj(b) = base else {
                        return Err(self.type_error("'super' has no base"));
                    };
                    let v = self.get_from(b, &key, &this)?;
                    fr!().stack.truncate(n - 3);
                    fr!().stack.push(v);
                }
                Op::SetSuper => {
                    let n = fr!().stack.len();
                    let this = fr!().stack[n - 4].clone();
                    let base = fr!().stack[n - 3].clone();
                    let k = fr!().stack[n - 2].clone();
                    let v = fr!().stack[n - 1].clone();
                    save!();
                    let key = self.to_key(&k)?;
                    self.set(&base, key, v.clone(), &this)?;
                    fr!().stack.truncate(n - 4);
                    fr!().stack.push(v);
                }
                Op::GetIterator | Op::GetAsyncIterator => {
                    let v = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    let it = if matches!(op, Op::GetIterator) {
                        self.get_iterator(&v)?
                    } else {
                        self.get_async_iterator(&v)?
                    };
                    fr!().stack.pop();
                    fr!().stack.push(it);
                }
                Op::IterStep(t) => {
                    let it = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    let r = self.iter_step(&it)?;
                    fr!().stack.pop();
                    match r {
                        Some(v) => fr!().stack.push(v),
                        None => ip = t as usize,
                    }
                }
                Op::IterNextRaw => {
                    let it = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    let next = self.get(&it, &PropKey::from("next"))?;
                    let r = self.call(&next, &it, &[])?;
                    fr!().stack.pop();
                    fr!().stack.push(r);
                }
                Op::IterResult(t) => {
                    let r = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    if !matches!(r, Value::Obj(_)) {
                        return Err(self.type_error("Iterator result is not an object"));
                    }
                    let done = self.get(&r, &PropKey::from("done"))?.truthy();
                    let v = if done {
                        Value::Undefined
                    } else {
                        self.get(&r, &PropKey::from("value"))?
                    };
                    fr!().stack.pop();
                    if done {
                        ip = t as usize;
                    } else {
                        fr!().stack.push(v);
                    }
                }
                Op::IterStepOrUndef => {
                    let it = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    let r = self.iter_step(&it)?;
                    fr!().stack.pop();
                    fr!().stack.push(r.unwrap_or(Value::Undefined));
                }
                Op::IterRest => {
                    let it = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    let mut out = Vec::new();
                    while let Some(v) = self.iter_step(&it)? {
                        self.roots.push(v.clone());
                        out.push(v);
                    }
                    let a = self.new_array(out);
                    fr!().stack.pop();
                    fr!().stack.push(Value::Obj(a));
                }
                Op::IterClose => {
                    let it = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    save!();
                    self.iter_close(&it)?;
                    fr!().stack.pop();
                }
                Op::ForIn => {
                    let v = pop!(fr!());
                    save!();
                    let it = crate::builtins::iter::for_in_iterator(self, &v)?;
                    fr!().stack.push(it);
                }
                Op::Yield | Op::GenStart | Op::Await => {
                    let v = if matches!(op, Op::GenStart) { Value::Undefined } else { pop!(fr!()) };
                    save!();
                    if matches!(op, Op::Await) {
                        let kind = fr!().kind;
                        let is_async_frame = matches!(kind, FrameKind::Async(_))
                            || (kind == FrameKind::Generator && fr!().code.is_async);
                        if !is_async_frame {
                            // Top-level await in a script: wait for the value now.
                            let r = crate::builtins::promise::await_blocking(self, v)?;
                            self.frames[fi].stack.push(r);
                            continue;
                        }
                    }
                    let f = self.frames.pop().expect("frame");
                    self.suspended = Some(Box::new(f));
                    // A suspended frame is always the base of its run.
                    return Ok(Some(v));
                }
                Op::AwaitIfAsyncGen => {}
                Op::Template(idx) => {
                    save!();
                    let t = self.template_object(&code, idx)?;
                    fr!().stack.push(t);
                }
                Op::RegExp(p, fl) => {
                    let pat = Self::const_str(&code, p);
                    let flags = Self::const_str(&code, fl);
                    save!();
                    let r = crate::builtins::regexp::create(self, &pat, &flags, None)?;
                    fr!().stack.push(r);
                }
                Op::ToKey => {
                    let v = pop!(fr!());
                    let k = match &v {
                        Value::Str(_) | Value::Sym(_) => v,
                        Value::Num(n) => Value::Str(JsStr::from(number::to_string(*n))),
                        _ => {
                            save!();
                            match self.to_key(&v)? {
                                PropKey::Str(s) => Value::Str(s),
                                PropKey::Sym(s) => Value::Sym(s),
                            }
                        }
                    };
                    fr!().stack.push(k);
                }
                Op::ToStr => {
                    let v = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                    if !matches!(v, Value::Str(_)) {
                        save!();
                        let s = self.to_string(&v)?;
                        fr!().stack.pop();
                        fr!().stack.push(Value::Str(s));
                    }
                }
                Op::Arguments => {
                    let args = fr!().args.clone();
                    let p = self.intr.object_proto;
                    let a = self.alloc(p, Kind::Arguments, "Arguments");
                    for (i, v) in args.iter().enumerate() {
                        self.put(
                            a,
                            PropKey::Str(JsStr::from(format!("{i}").as_str())),
                            v.clone(),
                            WEC,
                        );
                    }
                    self.put(a, "length", Value::Num(args.len() as f64), WC);
                    if let Some(vals) = self.intr.array_values {
                        let it = self.sym.iterator;
                        self.put(a, PropKey::Sym(it), Value::Obj(vals), WC);
                    }
                    let callee = fr!().callee.clone();
                    if !code.strict {
                        self.put(a, "callee", callee, WC);
                    }
                    fr!().stack.push(Value::Obj(a));
                }
                Op::Arg(i) => {
                    let v = fr!().args.get(i as usize).cloned().unwrap_or(Value::Undefined);
                    fr!().stack.push(v);
                }
                Op::RestArgs(i) => {
                    let rest: Vec<Value> = fr!().args.iter().skip(i as usize).cloned().collect();
                    let a = self.new_array(rest);
                    fr!().stack.push(Value::Obj(a));
                }
                Op::PushEnv(size) => {
                    let e = self.alloc(
                        None,
                        Kind::Env(vec![Value::Undefined; size as usize], Some(env)),
                        "Env",
                    );
                    env = e;
                    fr!().env = env;
                }
                Op::PopEnv => {
                    if let Kind::Env(_, Some(p)) = &self.obj(env).kind {
                        env = *p;
                    }
                    fr!().env = env;
                }
                Op::CopyEnv => {
                    let (vals, parent) = match &self.obj(env).kind {
                        Kind::Env(v, p) => (v.clone(), *p),
                        _ => (Vec::new(), None),
                    };
                    env = self.alloc(None, Kind::Env(vals, parent), "Env");
                    fr!().env = env;
                }
                Op::NewSymbol(k) => {
                    let d = Self::const_str(&code, k);
                    let s = self.new_symbol(Some(d), true);
                    fr!().stack.push(Value::Sym(s));
                }
                Op::PrivateGet => {
                    let n = fr!().stack.len();
                    let o = fr!().stack[n - 2].clone();
                    let k = fr!().stack[n - 1].clone();
                    save!();
                    let Value::Sym(s) = k else { return Err(self.type_error("bad private name")) };
                    let Value::Obj(id) = o else {
                        return Err(self.type_error("Cannot read private member from a non-object"));
                    };
                    if !self.has_property(id, &PropKey::Sym(s))? {
                        let d = self.display(&Value::Sym(s));
                        return Err(self.type_error(&format!("Cannot read private member {d} from an object whose class did not declare it")));
                    }
                    let v = self.get_from(id, &PropKey::Sym(s), &o)?;
                    fr!().stack.truncate(n - 2);
                    fr!().stack.push(v);
                }
                Op::PrivateSet => {
                    let n = fr!().stack.len();
                    let o = fr!().stack[n - 3].clone();
                    let k = fr!().stack[n - 2].clone();
                    let v = fr!().stack[n - 1].clone();
                    save!();
                    let (Value::Obj(id), Value::Sym(s)) = (&o, &k) else {
                        return Err(self.type_error("Cannot write private member to a non-object"));
                    };
                    if !self.has_property(*id, &PropKey::Sym(*s))? {
                        return Err(self.type_error("Cannot write private member to an object whose class did not declare it"));
                    }
                    self.set(&o, PropKey::Sym(*s), v.clone(), &o)?;
                    fr!().stack.truncate(n - 3);
                    fr!().stack.push(v);
                }
                Op::PrivateDefine => {
                    let v = pop!(fr!());
                    let k = pop!(fr!());
                    if let (Some(Value::Obj(id)), Value::Sym(s)) = (fr!().stack.last().cloned(), k)
                    {
                        self.obj_mut(id).props.insert(PropKey::Sym(s), Prop::data(v, WRITABLE));
                    }
                }
                Op::PrivateIn => {
                    let o = pop!(fr!());
                    let k = pop!(fr!());
                    save!();
                    let (Value::Obj(id), Value::Sym(s)) = (o, k) else {
                        return Err(self.type_error("Cannot use 'in' operator to search for a private field in a non-object"));
                    };
                    let r = self.has_property(id, &PropKey::Sym(s))?;
                    fr!().stack.push(Value::Bool(r));
                }
                Op::RequireObject => {
                    if fr!().stack.last().is_none_or(|v| v.is_nullish()) {
                        save!();
                        let v = fr!().stack.last().cloned().unwrap_or(Value::Undefined);
                        return Err(self.type_error(&format!(
                            "Cannot destructure '{}' as it is {}.",
                            self.display(&v),
                            self.display(&v)
                        )));
                    }
                }
                Op::ImportMeta => {
                    let o = self.new_object();
                    fr!().stack.push(Value::Obj(o));
                }
                Op::DynImport => {
                    let spec = pop!(fr!());
                    save!();
                    let hook = self.import_hook.map(|h| self.pinned(h));
                    let r = match hook {
                        Some(f) => self.call(&f, &Value::Undefined, &[spec]),
                        None => Err(self.type_error("import() is not supported here")),
                    };
                    let v = match r {
                        Ok(v) => v,
                        Err(e) => {
                            let p = self.new_promise();
                            self.reject_promise(p, e);
                            Value::Obj(p)
                        }
                    };
                    fr!().stack.push(v);
                }
                Op::Nop | Op::Debugger => {}
            }
        }
    }

    /// The name of the thing that was called, for error messages.
    fn callee_name(&self, code: &Code, ip: usize) -> String {
        // Look back for the instruction that loaded the callee.
        let mut i = ip.saturating_sub(1);
        let mut depth: i32 = 0;
        while i > 0 {
            i -= 1;
            match code.ops[i] {
                Op::GetPropKeep(k) | Op::GetGlobal(k) | Op::GetProp(k) if depth <= 0 => {
                    return Self::const_str(code, k).to_rust();
                }
                Op::Call(_) | Op::New(_) => depth += 1,
                _ => {}
            }
            if ip - i > 64 {
                break;
            }
        }
        String::from("expression")
    }

    fn do_return(&mut self, base: usize, v: Value) -> Result<Option<Value>, Value> {
        let f = self.frames.pop().expect("frame");
        let v = match f.kind {
            FrameKind::Construct => {
                if matches!(v, Value::Obj(_)) {
                    v
                } else {
                    f.this.clone()
                }
            }
            FrameKind::Derived => {
                if matches!(v, Value::Obj(_)) {
                    v
                } else if !matches!(v, Value::Undefined) {
                    self.frames.push(f);
                    return Err(
                        self.type_error("Derived constructors may only return object or undefined")
                    );
                } else {
                    let t = self.get_var(f.fenv, 0, SLOT_THIS);
                    if matches!(t, Value::Undefined) {
                        self.frames.push(f);
                        return Err(self.reference_error(
                            "Must call super constructor in derived class before returning",
                        ));
                    }
                    t
                }
            }
            _ => v,
        };
        if self.frames.len() == base {
            return Ok(Some(v));
        }
        let caller = self.frames.len() - 1;
        self.frames[caller].stack.push(v);
        Ok(None)
    }

    fn super_call(&mut self, fi: usize, args: &[Value]) -> Res {
        let callee = self.frames[fi].callee.clone();
        let nt = self.frames[fi].new_target.clone();
        let Value::Obj(c) = callee else { return self.throw_type("'super' outside a constructor") };
        let parent = self.get_prototype_of(c)?;
        let Some(parent) = parent else {
            return self
                .throw_type("Super constructor null of anonymous class is not a constructor");
        };
        let fenv = self.frames[fi].fenv;
        if !matches!(self.get_var(fenv, 0, SLOT_THIS), Value::Undefined) {
            return Err(self.reference_error("Super constructor may only be called once"));
        }
        let this = self.construct(&Value::Obj(parent), args, &nt)?;
        self.set_var(fenv, 0, SLOT_THIS, this.clone());
        self.frames[fi].this = this.clone();
        let fields = match &self.obj(c).kind {
            Kind::Function(cl) => cl.fields,
            _ => None,
        };
        if let Some(init) = fields {
            self.call(&Value::Obj(init), &this, &[])?;
        }
        Ok(this)
    }

    pub fn make_closure(&mut self, code: Rc<Code>, env: ObjId) -> ObjId {
        let p = if code.is_gen {
            if code.is_async {
                self.intr.async_iter_proto.and(self.intr.function_proto)
            } else {
                self.intr.function_proto
            }
        } else {
            self.intr.function_proto
        };
        let name = code.name.clone();
        let length = code.length;
        let is_ctor = code.is_ctor() && code.kind == FuncKind::Normal;
        let is_gen = code.is_gen;
        let is_async = code.is_async;
        let f = self.alloc(
            p,
            Kind::Function(Closure {
                code,
                env: Some(env),
                home: None,
                fields: None,
                this_mode_lexical: false,
            }),
            "Function",
        );
        self.put(f, "length", Value::Num(length as f64), CONFIGURABLE);
        self.put(f, "name", Value::Str(name), CONFIGURABLE);
        if is_ctor {
            let proto = self.new_object();
            self.put(proto, "constructor", Value::Obj(f), WC);
            self.put(f, "prototype", Value::Obj(proto), WRITABLE);
        } else if is_gen {
            let gp = if is_async { self.intr.async_iter_proto } else { self.intr.generator_proto };
            let proto = self.alloc(gp, Kind::Ordinary, "Object");
            self.put(f, "prototype", Value::Obj(proto), WRITABLE);
        }
        f
    }

    fn make_class(
        &mut self,
        code: Rc<Code>,
        env: ObjId,
        has_heritage: bool,
        heritage: Value,
    ) -> Result<(ObjId, ObjId), Value> {
        let (proto_parent, ctor_parent) = if has_heritage {
            match &heritage {
                Value::Null => (None, self.intr.function_proto),
                h if self.is_constructor(h) => {
                    let pp = self.get(h, &PropKey::from("prototype"))?;
                    let pp = match pp {
                        Value::Obj(o) => Some(o),
                        Value::Null => None,
                        _ => {
                            return self.throw_type(
                                "Class extends value does not have valid prototype property",
                            );
                        }
                    };
                    (pp, heritage.obj())
                }
                _ => {
                    return self.throw_type(&format!(
                        "Class extends value {} is not a constructor or null",
                        self.display(&heritage)
                    ));
                }
            }
        } else {
            (self.intr.object_proto, self.intr.function_proto)
        };
        let proto = self.alloc(proto_parent, Kind::Ordinary, "Object");
        self.roots.push(Value::Obj(proto));
        let name = code.name.clone();
        let length = code.length;
        let ctor = self.alloc(
            ctor_parent,
            Kind::Function(Closure {
                code,
                env: Some(env),
                home: Some(proto),
                fields: None,
                this_mode_lexical: false,
            }),
            "Function",
        );
        self.put(ctor, "length", Value::Num(length as f64), CONFIGURABLE);
        self.put(ctor, "name", Value::Str(name), CONFIGURABLE);
        self.put(ctor, "prototype", Value::Obj(proto), 0);
        self.put(proto, "constructor", Value::Obj(ctor), WC);
        Ok((ctor, proto))
    }

    fn set_home(&mut self, f: ObjId, home: ObjId) {
        if let Kind::Function(c) = &mut self.obj_mut(f).kind {
            c.home = Some(home);
        }
    }

    fn set_fn_name(&mut self, f: ObjId, key: &PropKey, kind: u8) {
        let base = match key {
            PropKey::Str(s) => s.to_rust(),
            PropKey::Sym(s) => {
                let d = self.symbols[s.0 as usize]
                    .desc
                    .as_ref()
                    .map(|d| d.to_rust())
                    .unwrap_or_default();
                if self.symbols[s.0 as usize].private { d } else { format!("[{d}]") }
            }
        };
        let name = match kind {
            1 => format!("get {base}"),
            2 => format!("set {base}"),
            _ => base,
        };
        // Only anonymous functions take the property's name.
        let has = matches!(self.obj(f).props.get(&PropKey::from("name")), Some(p) if matches!(&p.value, Value::Str(s) if !s.is_empty()));
        if !has || kind != 0 {
            self.put(f, "name", Value::str(&name), CONFIGURABLE);
        }
    }

    fn define_method(&mut self, o: ObjId, key: PropKey, f: Value, kind: u8, flags: u8) {
        match kind {
            1 | 2 => {
                let obj = self.obj_mut(o);
                let mut p = match obj.props.get(&key) {
                    Some(p) if p.is_accessor() => p.clone(),
                    _ => {
                        Prop { value: Value::Undefined, setter: Value::Undefined, flags: ACCESSOR }
                    }
                };
                if kind == 1 {
                    p.value = f;
                } else {
                    p.setter = f;
                }
                p.flags = ACCESSOR | (flags & (ENUMERABLE | CONFIGURABLE));
                obj.props.insert(key, p);
            }
            _ => {
                self.obj_mut(o).props.insert(key, Prop::data(f, flags));
            }
        }
    }

    pub fn get_elem(&mut self, o: &Value, k: &Value) -> Res {
        // Array index fast path.
        if let (Value::Obj(id), Value::Num(n)) = (o, k) {
            let i = *n as usize;
            if *n >= 0.0
                && i as f64 == *n
                && let Kind::Array(items) = &self.obj(*id).kind
                && i < items.len()
            {
                return Ok(items[i].clone());
            }
        }
        if let (Value::Str(s), Value::Num(n)) = (o, k) {
            let i = *n as usize;
            if *n >= 0.0 && i as f64 == *n {
                return Ok(if i < s.len() {
                    Value::Str(s.slice(i, i + 1))
                } else {
                    Value::Undefined
                });
            }
        }
        if o.is_nullish() {
            let kd = self.display(k);
            return self.throw_type(&format!(
                "Cannot read properties of {} (reading '{}')",
                self.display(o),
                kd
            ));
        }
        let key = self.to_key(k)?;
        self.get(o, &key)
    }

    pub fn set_elem(&mut self, o: &Value, k: &Value, v: Value) -> Result<(), Value> {
        if let (Value::Obj(id), Value::Num(n)) = (o, k) {
            let i = *n as usize;
            if *n >= 0.0
                && i as f64 == *n
                && let Kind::Array(items) = &mut self.obj_mut(*id).kind
                && i < items.len()
            {
                items[i] = v;
                return Ok(());
            }
        }
        let key = self.to_key(k)?;
        // `obj.__proto__ = x` (Annex B).
        if let (Value::Obj(id), PropKey::Str(s)) = (o, &key)
            && s.eq_str("__proto__")
            && self.own_prop(*id, &key).is_none()
        {
            match v {
                Value::Obj(p) => {
                    self.obj_mut(*id).proto = Some(p);
                    return Ok(());
                }
                Value::Null => {
                    self.obj_mut(*id).proto = None;
                    return Ok(());
                }
                _ => return Ok(()),
            }
        }
        self.put_value(o, key, v)
    }
}

pub fn js_pow(x: f64, y: f64) -> f64 {
    if y.is_nan() || ((x == 1.0 || x == -1.0) && y.is_infinite()) {
        return f64::NAN;
    }
    if y == 0.0 {
        return 1.0;
    }
    foddi_math::pow(x, y)
}

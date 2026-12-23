//! Values, objects and the garbage-collected heap.
//!
//! Objects live in one arena and are named by index ([`ObjId`]). The
//! collector marks from the engine's roots (globals, the frames of running
//! and suspended code, queued jobs, values pinned by the host) and sweeps
//! the rest; it only runs between instructions, when every live value is on
//! a frame or in a root list.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;

use crate::str::JsStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymId(pub u32);

#[derive(Clone, Debug)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(JsStr),
    Sym(SymId),
    Obj(ObjId),
}

impl Value {
    pub fn str(s: &str) -> Value {
        Value::Str(JsStr::from(s))
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }

    pub fn obj(&self) -> Option<ObjId> {
        match self {
            Value::Obj(o) => Some(*o),
            _ => None,
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Num(n) => !(*n == 0.0 || n.is_nan()),
            Value::Str(s) => !s.is_empty(),
            Value::Sym(_) | Value::Obj(_) => true,
        }
    }
}

/// SameValue (`Object.is`).
pub fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => {
            if x.is_nan() && y.is_nan() {
                return true;
            }
            x == y && x.is_sign_negative() == y.is_sign_negative()
        }
        _ => strict_equals(a, b),
    }
}

/// IsStrictlyEqual (`===`).
pub fn strict_equals(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Sym(x), Value::Sym(y)) => x == y,
        (Value::Obj(x), Value::Obj(y)) => x == y,
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PropKey {
    Str(JsStr),
    Sym(SymId),
}

impl PropKey {
    pub fn index(&self) -> Option<u32> {
        match self {
            PropKey::Str(s) => s.as_index(),
            PropKey::Sym(_) => None,
        }
    }
}

impl From<&str> for PropKey {
    fn from(s: &str) -> PropKey {
        PropKey::Str(JsStr::from(s))
    }
}

pub const WRITABLE: u8 = 1;
pub const ENUMERABLE: u8 = 2;
pub const CONFIGURABLE: u8 = 4;
pub const ACCESSOR: u8 = 8;
/// Writable, enumerable and configurable: a plain assignment's property.
pub const WEC: u8 = 7;
/// Writable and configurable: built-in methods.
pub const WC: u8 = 5;

#[derive(Clone, Debug)]
pub struct Prop {
    /// The value, or the getter for an accessor.
    pub value: Value,
    /// The setter of an accessor.
    pub setter: Value,
    pub flags: u8,
}

impl Prop {
    pub fn data(value: Value, flags: u8) -> Prop {
        Prop { value, setter: Value::Undefined, flags }
    }

    pub fn is_accessor(&self) -> bool {
        self.flags & ACCESSOR != 0
    }

    pub fn enumerable(&self) -> bool {
        self.flags & ENUMERABLE != 0
    }
}

/// Own properties in insertion order, with an index once there are many.
#[derive(Default, Debug)]
pub struct Props {
    list: Vec<(PropKey, Prop)>,
    index: Option<BTreeMap<PropKey, usize>>,
}

const INDEX_AT: usize = 12;

impl Props {
    pub fn find(&self, k: &PropKey) -> Option<usize> {
        match &self.index {
            Some(ix) => ix.get(k).copied(),
            None => self.list.iter().position(|(key, _)| key == k),
        }
    }

    pub fn get(&self, k: &PropKey) -> Option<&Prop> {
        self.find(k).map(|i| &self.list[i].1)
    }

    pub fn get_mut(&mut self, k: &PropKey) -> Option<&mut Prop> {
        self.find(k).map(move |i| &mut self.list[i].1)
    }

    pub fn insert(&mut self, k: PropKey, p: Prop) {
        if let Some(i) = self.find(&k) {
            self.list[i].1 = p;
            return;
        }
        if let Some(ix) = &mut self.index {
            ix.insert(k.clone(), self.list.len());
        }
        self.list.push((k, p));
        if self.index.is_none() && self.list.len() > INDEX_AT {
            self.reindex();
        }
    }

    fn reindex(&mut self) {
        let mut ix = BTreeMap::new();
        for (i, (k, _)) in self.list.iter().enumerate() {
            ix.insert(k.clone(), i);
        }
        self.index = Some(ix);
    }

    pub fn remove(&mut self, k: &PropKey) -> bool {
        match self.find(k) {
            Some(i) => {
                self.list.remove(i);
                if self.index.is_some() {
                    self.reindex();
                }
                true
            }
            None => false,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &(PropKey, Prop)> {
        self.list.iter()
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Keys in the order of OrdinaryOwnPropertyKeys: integer keys
    /// ascending, then strings, then symbols, each in insertion order.
    pub fn ordered_keys(&self) -> Vec<PropKey> {
        let mut ints: Vec<(u32, PropKey)> = Vec::new();
        let mut strs = Vec::new();
        let mut syms = Vec::new();
        for (k, _) in &self.list {
            match k.index() {
                Some(i) => ints.push((i, k.clone())),
                None => match k {
                    PropKey::Str(_) => strs.push(k.clone()),
                    PropKey::Sym(_) => syms.push(k.clone()),
                },
            }
        }
        ints.sort_by_key(|(i, _)| *i);
        let mut out: Vec<PropKey> = ints.into_iter().map(|(_, k)| k).collect();
        out.extend(strs);
        out.extend(syms);
        out
    }
}

pub type NativeFn = fn(&mut crate::vm::Engine, &Value, &[Value]) -> Result<Value, Value>;

#[derive(Debug)]
pub struct Closure {
    pub code: Rc<crate::compiler::Code>,
    pub env: Option<ObjId>,
    /// The object whose prototype `super` names (methods).
    pub home: Option<ObjId>,
    /// The class's instance field initializer (constructors).
    pub fields: Option<ObjId>,
    /// For arrows at the top level of a script: the `this` they saw.
    pub this_mode_lexical: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

#[derive(Debug)]
pub struct Promise {
    pub state: PromiseState,
    pub value: Value,
    /// (on fulfilment, on rejection, the derived promise's capability).
    pub reactions: Vec<Reaction>,
    pub handled: bool,
}

#[derive(Debug, Clone)]
pub struct Reaction {
    pub on_ok: Value,
    pub on_err: Value,
    /// The promise to settle with the handler's result (or undefined).
    pub target: Value,
    /// A suspended async function to resume instead of calling a handler.
    pub resume: Option<ObjId>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IterKind {
    Keys,
    Values,
    Entries,
}

#[derive(Debug)]
pub enum IterState {
    Array(ObjId, usize, IterKind),
    Str(JsStr, usize),
    Map(ObjId, usize, IterKind),
    Set(ObjId, usize, IterKind),
    /// Keys of a `for (... in ...)` loop, gathered up front.
    ForIn(Vec<JsStr>, usize, ObjId),
    Done,
}

/// An ordered hash map for `Map` and `Set` keyed by SameValueZero.
#[derive(Debug, Default)]
pub struct OrderedMap {
    pub entries: Vec<Option<(Value, Value)>>,
    pub index: BTreeMap<MapKey, usize>,
    pub live: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MapKey {
    Undefined,
    Null,
    Bool(bool),
    Num(u64),
    Str(JsStr),
    Sym(SymId),
    Obj(ObjId),
}

impl MapKey {
    pub fn of(v: &Value) -> MapKey {
        match v {
            Value::Undefined => MapKey::Undefined,
            Value::Null => MapKey::Null,
            Value::Bool(b) => MapKey::Bool(*b),
            Value::Num(n) => {
                let n = if *n == 0.0 { 0.0 } else { *n };
                MapKey::Num(if n.is_nan() { f64::NAN.to_bits() } else { n.to_bits() })
            }
            Value::Str(s) => MapKey::Str(s.clone()),
            Value::Sym(s) => MapKey::Sym(*s),
            Value::Obj(o) => MapKey::Obj(*o),
        }
    }
}

impl OrderedMap {
    pub fn get(&self, k: &Value) -> Option<&Value> {
        self.index.get(&MapKey::of(k)).and_then(|&i| self.entries[i].as_ref().map(|e| &e.1))
    }

    pub fn has(&self, k: &Value) -> bool {
        self.index.contains_key(&MapKey::of(k))
    }

    pub fn set(&mut self, k: Value, v: Value) {
        let mk = MapKey::of(&k);
        if let Some(&i) = self.index.get(&mk) {
            if let Some(e) = &mut self.entries[i] {
                e.1 = v;
            }
            return;
        }
        let k = if let Value::Num(n) = k { Value::Num(if n == 0.0 { 0.0 } else { n }) } else { k };
        self.index.insert(mk, self.entries.len());
        self.entries.push(Some((k, v)));
        self.live += 1;
    }

    pub fn delete(&mut self, k: &Value) -> bool {
        match self.index.remove(&MapKey::of(k)) {
            Some(i) => {
                self.entries[i] = None;
                self.live -= 1;
                true
            }
            None => false,
        }
    }

    pub fn clear(&mut self) {
        for e in self.entries.iter_mut() {
            *e = None;
        }
        self.index.clear();
        self.live = 0;
    }
}

pub enum Kind {
    Ordinary,
    Array(Vec<Value>),
    Function(Closure),
    Native {
        f: NativeFn,
        ctor: bool,
        data: Value,
    },
    Bound {
        target: ObjId,
        this: Value,
        args: Vec<Value>,
    },
    /// A scope's variables and the scope around it.
    Env(Vec<Value>, Option<ObjId>),
    Error,
    Boolean(bool),
    Number(f64),
    String(JsStr),
    Symbol(SymId),
    Date(f64),
    RegExp(Rc<crate::regexp::Regex>),
    Map(OrderedMap),
    Set(OrderedMap),
    Promise(Promise),
    /// A generator, holding its frame while suspended.
    Generator(Option<Box<crate::vm::Frame>>, bool),
    /// A suspended async function waiting for a promise.
    Suspended(Option<Box<crate::vm::Frame>>),
    Iter(IterState),
    Arguments,
    /// An object of the embedding program (a DOM node, ...).
    Host(u32, u64),
    ArrayBuffer(Vec<u8>),
    /// A typed array: element type, buffer, byte offset, length.
    Typed(crate::builtins::typed::Elem, ObjId, usize, usize),
    Proxy(ObjId, ObjId),
}

pub struct Obj {
    pub proto: Option<ObjId>,
    pub props: Props,
    pub kind: Kind,
    pub extensible: bool,
    /// The `[[Class]]`-like tag `Object.prototype.toString` reports.
    pub class_name: &'static str,
    /// For arrays: a bit per index that was never assigned or was deleted.
    /// A marked index is a hole only while its stored value is undefined,
    /// so plain writes need not clear the bit.
    pub holes: Option<Vec<u64>>,
}

impl Obj {
    /// Whether array index `i` is a hole.
    pub fn is_hole(&self, i: usize) -> bool {
        let Some(h) = &self.holes else { return false };
        if h.get(i / 64).is_none_or(|w| w & (1 << (i % 64)) == 0) {
            return false;
        }
        matches!(&self.kind, Kind::Array(items) if matches!(items.get(i), Some(Value::Undefined)))
    }
}

/// Marks array indices `from..to` as holes.
pub fn mark_holes(holes: &mut Option<Vec<u64>>, from: usize, to: usize) {
    if from >= to {
        return;
    }
    let h = holes.get_or_insert_with(Vec::new);
    if h.len() < to.div_ceil(64) {
        h.resize(to.div_ceil(64), 0);
    }
    for i in from..to {
        h[i / 64] |= 1 << (i % 64);
    }
}

pub struct Heap {
    pub objs: Vec<Option<Obj>>,
    free: Vec<u32>,
    marks: Vec<bool>,
    pub live: usize,
    pub since_gc: usize,
}

impl Default for Heap {
    fn default() -> Self {
        Heap::new()
    }
}

impl Heap {
    pub fn new() -> Heap {
        Heap { objs: Vec::new(), free: Vec::new(), marks: Vec::new(), live: 0, since_gc: 0 }
    }

    pub fn alloc(&mut self, o: Obj) -> ObjId {
        self.live += 1;
        self.since_gc += 1;
        if let Some(i) = self.free.pop() {
            self.objs[i as usize] = Some(o);
            return ObjId(i);
        }
        self.objs.push(Some(o));
        ObjId(self.objs.len() as u32 - 1)
    }

    pub fn get(&self, id: ObjId) -> &Obj {
        match self.objs.get(id.0 as usize) {
            Some(Some(o)) => o,
            _ => panic!("foddi-js: use of a freed object"),
        }
    }

    pub fn get_mut(&mut self, id: ObjId) -> &mut Obj {
        match self.objs.get_mut(id.0 as usize) {
            Some(Some(o)) => o,
            _ => panic!("foddi-js: use of a freed object"),
        }
    }

    /// Marks from `roots` and frees everything not reached.
    pub fn collect(&mut self, roots: Vec<ObjId>) {
        self.marks.clear();
        self.marks.resize(self.objs.len(), false);
        let mut stack = roots;
        while let Some(id) = stack.pop() {
            let i = id.0 as usize;
            if i >= self.marks.len() || self.marks[i] {
                continue;
            }
            self.marks[i] = true;
            let Some(o) = &self.objs[i] else { continue };
            trace_obj(o, &mut stack);
        }
        for i in 0..self.objs.len() {
            if self.objs[i].is_some() && !self.marks[i] {
                self.objs[i] = None;
                self.free.push(i as u32);
                self.live -= 1;
            }
        }
        self.since_gc = 0;
    }
}

pub fn trace_value(v: &Value, out: &mut Vec<ObjId>) {
    if let Value::Obj(o) = v {
        out.push(*o);
    }
}

fn trace_obj(o: &Obj, out: &mut Vec<ObjId>) {
    if let Some(p) = o.proto {
        out.push(p);
    }
    for (_, p) in o.props.iter() {
        trace_value(&p.value, out);
        trace_value(&p.setter, out);
    }
    match &o.kind {
        Kind::Array(v) => v.iter().for_each(|x| trace_value(x, out)),
        Kind::Function(c) => {
            out.extend(c.env);
            out.extend(c.home);
            out.extend(c.fields);
        }
        Kind::Native { data, .. } => trace_value(data, out),
        Kind::Bound { target, this, args } => {
            out.push(*target);
            trace_value(this, out);
            args.iter().for_each(|x| trace_value(x, out));
        }
        Kind::Env(v, parent) => {
            v.iter().for_each(|x| trace_value(x, out));
            out.extend(*parent);
        }
        Kind::Map(m) | Kind::Set(m) => {
            for (k, v) in m.entries.iter().flatten() {
                trace_value(k, out);
                trace_value(v, out);
            }
        }
        Kind::Promise(p) => {
            trace_value(&p.value, out);
            for r in &p.reactions {
                trace_value(&r.on_ok, out);
                trace_value(&r.on_err, out);
                trace_value(&r.target, out);
                out.extend(r.resume);
            }
        }
        Kind::Generator(Some(f), _) | Kind::Suspended(Some(f)) => f.trace(out),
        Kind::Iter(
            IterState::Array(o, ..)
            | IterState::Map(o, ..)
            | IterState::Set(o, ..)
            | IterState::ForIn(_, _, o),
        ) => out.push(*o),
        Kind::Typed(_, b, ..) => out.push(*b),
        Kind::Proxy(t, h) => {
            out.push(*t);
            out.push(*h);
        }
        _ => {}
    }
}

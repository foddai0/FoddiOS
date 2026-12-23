//! Generator and async generator objects (ECMA-262 27.5 and 27.6).
//!
//! A generator object holds its suspended frame in `Kind::Generator`.
//! Its run state lives under the engine's private internal key: for a
//! sync generator a number (0 suspended, 1 running, 2 done); for an
//! async generator an array `[state, kind, value, promise, ...]` whose
//! tail is the queue of pending `next`/`throw`/`return` requests.
//!
//! `return(v)` resumes the frame with a private marker exception so
//! that `finally` blocks run. A `catch` clause in the generator also
//! sees the marker; this is a known simplification.

use alloc::boxed::Box;
use alloc::vec;

use super::arg;
use super::iter::result;
use crate::compiler::Op;
use crate::value::*;
use crate::vm::{Engine, Frame, Input, Res, Resumed};

const SUSPENDED: f64 = 0.0;
const RUNNING: f64 = 1.0;
const DONE: f64 = 2.0;

const NEXT: f64 = 0.0;
const THROW: f64 = 1.0;
const RETURN: f64 = 2.0;

pub fn install(e: &mut Engine) {
    let ip = e.intr.iterator_proto;
    let gp = e.alloc(ip, Kind::Ordinary, "Generator");
    e.method(gp, "next", 1, gen_next);
    e.method(gp, "return", 1, gen_return);
    e.method(gp, "throw", 1, gen_throw);
    let tag = e.sym.to_string_tag;
    e.put(gp, PropKey::Sym(tag), Value::str("Generator"), CONFIGURABLE);
    e.intr.generator_proto = Some(gp);

    let aip = e.intr.async_iter_proto;
    let agp = e.alloc(aip, Kind::Ordinary, "AsyncGenerator");
    e.method(agp, "next", 1, agen_next);
    e.method(agp, "return", 1, agen_return);
    e.method(agp, "throw", 1, agen_throw);
    e.put(agp, PropKey::Sym(tag), Value::str("AsyncGenerator"), CONFIGURABLE);
    // Async generator functions' `prototype` objects inherit from this.
    e.intr.async_iter_proto = Some(agp);
}

fn internal_key(e: &Engine) -> PropKey {
    PropKey::Sym(e.sym.internal)
}

fn return_marker(e: &mut Engine, v: Value) -> Value {
    let o = e.alloc(None, Kind::Ordinary, "GeneratorReturn");
    let k = internal_key(e);
    e.put(o, k, v, 0);
    Value::Obj(o)
}

/// The value carried by a `return` marker, if `v` is one.
fn marker_value(e: &Engine, v: &Value) -> Option<Value> {
    let Value::Obj(o) = v else { return None };
    if e.obj(*o).class_name != "GeneratorReturn" {
        return None;
    }
    let k = internal_key(e);
    Some(e.obj(*o).props.get(&k).map(|p| p.value.clone()).unwrap_or(Value::Undefined))
}

// ---- sync generators ----

fn sync_gen(e: &mut Engine, this: &Value, method: &str) -> Result<ObjId, Value> {
    if let Value::Obj(o) = this
        && let Kind::Generator(_, false) = e.obj(*o).kind
    {
        return Ok(*o);
    }
    e.throw_type(&alloc::format!("Generator.prototype.{method} called on an incompatible receiver"))
}

fn sync_state(e: &Engine, g: ObjId) -> f64 {
    let k = internal_key(e);
    match e.obj(g).props.get(&k).map(|p| p.value.clone()) {
        Some(Value::Num(n)) => n,
        _ => SUSPENDED,
    }
}

fn set_sync_state(e: &mut Engine, g: ObjId, s: f64) {
    let k = internal_key(e);
    e.put(g, k, Value::Num(s), WRITABLE);
}

fn take_frame(e: &mut Engine, g: ObjId) -> Option<Box<Frame>> {
    match &mut e.obj_mut(g).kind {
        Kind::Generator(f, _) => f.take(),
        _ => None,
    }
}

fn put_frame(e: &mut Engine, g: ObjId, f: Box<Frame>) {
    if let Kind::Generator(slot, _) = &mut e.obj_mut(g).kind {
        *slot = Some(f);
    }
}

fn sync_resume(e: &mut Engine, g: ObjId, kind: f64, v: Value) -> Res {
    if sync_state(e, g) == RUNNING {
        return e.throw_type("Generator is already running");
    }
    let Some(mut f) = take_frame(e, g) else {
        return match kind {
            THROW => Err(v),
            RETURN => Ok(result(e, v, true)),
            _ => Ok(result(e, Value::Undefined, true)),
        };
    };
    let input = match kind {
        THROW => Input::Throw(v),
        RETURN => {
            if f.handlers.is_empty() {
                // Nothing to unwind: the generator just finishes.
                set_sync_state(e, g, DONE);
                return Ok(result(e, v, true));
            }
            let m = return_marker(e, v);
            e.roots.push(m.clone());
            Input::Throw(m)
        }
        _ => Input::Normal(v),
    };
    f.new_target = Value::Undefined;
    set_sync_state(e, g, RUNNING);
    e.roots.push(Value::Obj(g));
    let r = e.run_frame(*f, input);
    match r {
        Resumed::Suspended(f, y) => {
            put_frame(e, g, f);
            set_sync_state(e, g, SUSPENDED);
            Ok(result(e, y, false))
        }
        Resumed::Returned(x) => {
            set_sync_state(e, g, DONE);
            Ok(result(e, x, true))
        }
        Resumed::Threw(x) => {
            set_sync_state(e, g, DONE);
            match marker_value(e, &x) {
                Some(rv) => Ok(result(e, rv, true)),
                None => Err(x),
            }
        }
    }
}

fn gen_next(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let g = sync_gen(e, this, "next")?;
    sync_resume(e, g, NEXT, arg(args, 0))
}

fn gen_return(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let g = sync_gen(e, this, "return")?;
    sync_resume(e, g, RETURN, arg(args, 0))
}

fn gen_throw(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let g = sync_gen(e, this, "throw")?;
    sync_resume(e, g, THROW, arg(args, 0))
}

// ---- async generators ----

/// The request queue record of an async generator, created on first use.
fn record(e: &mut Engine, g: ObjId) -> ObjId {
    let k = internal_key(e);
    if let Some(Value::Obj(r)) = e.obj(g).props.get(&k).map(|p| p.value.clone()) {
        return r;
    }
    let r = e.new_array(vec![Value::Num(SUSPENDED)]);
    e.put(g, k, Value::Obj(r), 0);
    r
}

fn rec_items(e: &mut Engine, r: ObjId) -> &mut alloc::vec::Vec<Value> {
    match &mut e.obj_mut(r).kind {
        Kind::Array(items) => items,
        _ => unreachable!("async generator record is an array"),
    }
}

fn agen_state(e: &mut Engine, r: ObjId) -> f64 {
    match rec_items(e, r).first() {
        Some(Value::Num(n)) => *n,
        _ => SUSPENDED,
    }
}

fn set_agen_state(e: &mut Engine, r: ObjId, s: f64) {
    let items = rec_items(e, r);
    if items.is_empty() {
        items.push(Value::Num(s));
    } else {
        items[0] = Value::Num(s);
    }
}

/// The front request: (kind, value, promise).
fn front(e: &mut Engine, r: ObjId) -> Option<(f64, Value, ObjId)> {
    let items = rec_items(e, r);
    if items.len() < 4 {
        return None;
    }
    let kind = match items[1] {
        Value::Num(n) => n,
        _ => NEXT,
    };
    let p = match items[3] {
        Value::Obj(p) => p,
        _ => return None,
    };
    Some((kind, items[2].clone(), p))
}

fn pop_front(e: &mut Engine, r: ObjId) -> Option<ObjId> {
    let items = rec_items(e, r);
    if items.len() < 4 {
        return None;
    }
    let p = items[3].clone();
    items.drain(1..4);
    p.obj()
}

fn agen_request(e: &mut Engine, this: &Value, kind: f64, v: Value) -> Res {
    let p = e.new_promise();
    e.roots.push(Value::Obj(p));
    let g = match this {
        Value::Obj(o) if matches!(e.obj(*o).kind, Kind::Generator(_, true)) => *o,
        _ => {
            let err = e.type_error("AsyncGenerator method called on an incompatible receiver");
            e.reject_promise(p, err);
            return Ok(Value::Obj(p));
        }
    };
    let r = record(e, g);
    rec_items(e, r).extend([Value::Num(kind), v, Value::Obj(p)]);
    if agen_state(e, r) != RUNNING {
        drain(e, g);
    }
    Ok(Value::Obj(p))
}

fn agen_next(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    agen_request(e, this, NEXT, arg(args, 0))
}

fn agen_return(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    agen_request(e, this, RETURN, arg(args, 0))
}

fn agen_throw(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    agen_request(e, this, THROW, arg(args, 0))
}

/// Serves queued requests until the generator runs (awaits) or the queue
/// is empty.
fn drain(e: &mut Engine, g: ObjId) {
    let r = record(e, g);
    loop {
        if agen_state(e, r) == RUNNING {
            return;
        }
        let Some((kind, v, p)) = front(e, r) else { return };
        let Some(mut f) = take_frame(e, g) else {
            // Completed: answer at once.
            pop_front(e, r);
            match kind {
                THROW => e.reject_promise(p, v),
                RETURN => {
                    let res = result(e, v, true);
                    e.resolve_promise(p, res);
                }
                _ => {
                    let res = result(e, Value::Undefined, true);
                    e.resolve_promise(p, res);
                }
            }
            continue;
        };
        let input = match kind {
            THROW => Input::Throw(v),
            RETURN => {
                if f.handlers.is_empty() {
                    set_agen_state(e, r, DONE);
                    pop_front(e, r);
                    let res = result(e, v, true);
                    e.resolve_promise(p, res);
                    continue;
                }
                let m = return_marker(e, v);
                e.roots.push(m.clone());
                Input::Throw(m)
            }
            _ => Input::Normal(v),
        };
        // The frame remembers its generator for when an await resumes it.
        f.new_target = Value::Obj(g);
        set_agen_state(e, r, RUNNING);
        let step = e.run_frame(*f, input);
        after_step(e, g, step);
        if agen_state(e, r) == RUNNING {
            return;
        }
    }
}

fn after_step(e: &mut Engine, g: ObjId, step: Resumed) {
    let r = record(e, g);
    match step {
        Resumed::Suspended(f, v) => {
            let at_await = f.ip > 0 && matches!(f.code.ops.get(f.ip - 1), Some(Op::Await));
            if at_await {
                let s = e.alloc(None, Kind::Suspended(Some(f)), "Suspended");
                e.await_value(v, s);
                return;
            }
            put_frame(e, g, f);
            set_agen_state(e, r, SUSPENDED);
            if let Some(p) = pop_front(e, r) {
                let res = result(e, v, false);
                e.resolve_promise(p, res);
            }
        }
        Resumed::Returned(v) => {
            set_agen_state(e, r, DONE);
            if let Some(p) = pop_front(e, r) {
                let res = result(e, v, true);
                e.resolve_promise(p, res);
            }
        }
        Resumed::Threw(x) => {
            set_agen_state(e, r, DONE);
            if let Some(p) = pop_front(e, r) {
                match marker_value(e, &x) {
                    Some(rv) => {
                        let res = result(e, rv, true);
                        e.resolve_promise(p, res);
                    }
                    None => e.reject_promise(p, x),
                }
            }
        }
    }
}

/// Called when an `await` inside an async generator settles.
pub fn resume_async_gen_after_await(e: &mut Engine, f: Frame, input: Input) {
    let Value::Obj(g) = f.new_target else { return };
    e.roots.push(Value::Obj(g));
    let step = e.run_frame(f, input);
    after_step(e, g, step);
    let r = record(e, g);
    if agen_state(e, r) != RUNNING {
        drain(e, g);
    }
}

//! `Promise` (ECMA-262 clause 27.2). The job queue is in the engine.

use alloc::vec;

use super::arg;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let proto = super::new_proto(e, Kind::Ordinary, "Promise");
    e.intr.promise_proto = Some(proto);
    let c = super::class(e, "Promise", 1, promise_ctor, proto);
    e.intr.promise_ctor = Some(c);
    e.method(proto, "then", 2, then);
    e.method(proto, "catch", 1, catch);
    e.method(proto, "finally", 1, finally);
    let tag = e.sym.to_string_tag;
    e.put(proto, PropKey::Sym(tag), Value::str("Promise"), CONFIGURABLE);
    e.method(c, "resolve", 1, resolve);
    e.method(c, "reject", 1, reject);
    e.method(c, "all", 1, all);
    e.method(c, "allSettled", 1, all_settled);
    e.method(c, "race", 1, race);
    e.method(c, "any", 1, any);
    e.method(c, "withResolvers", 0, with_resolvers);
    let sp = e.sym.species;
    e.getter(c, PropKey::Sym(sp), "[Symbol.species]", super::iter::return_this);
}

/// The pair of functions that settle `p` once.
pub fn resolving_functions(e: &mut Engine, p: ObjId) -> (ObjId, ObjId) {
    let record = e.new_array(vec![Value::Obj(p), Value::Bool(false)]);
    let res = e.native_with("", 1, resolve_fn, Value::Obj(record), false);
    e.roots.push(Value::Obj(res));
    let rej = e.native_with("", 1, reject_fn, Value::Obj(record), false);
    e.roots.push(Value::Obj(rej));
    (res, rej)
}

/// Takes the promise from a resolving record, once.
fn take_record(e: &mut Engine) -> Option<ObjId> {
    let Value::Obj(r) = e.data.clone() else { return None };
    let Kind::Array(v) = &mut e.obj_mut(r).kind else { return None };
    if matches!(v[1], Value::Bool(true)) {
        return None;
    }
    v[1] = Value::Bool(true);
    v[0].obj()
}

fn resolve_fn(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if let Some(p) = take_record(e) {
        e.resolve_promise(p, arg(args, 0));
    }
    Ok(Value::Undefined)
}

fn reject_fn(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if let Some(p) = take_record(e) {
        e.reject_promise(p, arg(args, 0));
    }
    Ok(Value::Undefined)
}

fn promise_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if e.new_target.is_nullish() {
        return e.throw_type("Promise constructor cannot be invoked without 'new'");
    }
    let exec = arg(args, 0);
    if !e.is_callable(&exec) {
        return e.throw_type("Promise resolver is not a function");
    }
    let proto = e.proto_from_new_target(e.intr.promise_proto)?;
    let p = e.new_promise();
    e.obj_mut(p).proto = proto;
    e.roots.push(Value::Obj(p));
    let (res, rej) = resolving_functions(e, p);
    if let Err(err) = e.call(&exec, &Value::Undefined, &[Value::Obj(res), Value::Obj(rej)]) {
        e.call(&Value::Obj(rej), &Value::Undefined, &[err])?;
    }
    Ok(Value::Obj(p))
}

fn this_promise(e: &mut Engine, this: &Value) -> Result<ObjId, Value> {
    match this {
        Value::Obj(o) if matches!(e.obj(*o).kind, Kind::Promise(_)) => Ok(*o),
        _ => e.throw_type("Method Promise.prototype.then called on incompatible receiver"),
    }
}

pub fn then_impl(e: &mut Engine, p: ObjId, on_ok: Value, on_err: Value) -> ObjId {
    let derived = e.new_promise();
    let on_ok = if e.is_callable(&on_ok) { on_ok } else { Value::Undefined };
    let on_err = if e.is_callable(&on_err) { on_err } else { Value::Undefined };
    e.add_reaction(p, Reaction { on_ok, on_err, target: Value::Obj(derived), resume: None });
    derived
}

fn then(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let p = this_promise(e, this)?;
    Ok(Value::Obj(then_impl(e, p, arg(args, 0), arg(args, 1))))
}

fn catch(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let t = e.get_str(this, "then")?;
    e.call(&t, this, &[Value::Undefined, arg(args, 0)])
}

fn finally(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let f = arg(args, 0);
    let t = e.get_str(this, "then")?;
    if !e.is_callable(&f) {
        return e.call(&t, this, &[f.clone(), f]);
    }
    let ok = e.native_with("", 1, finally_ok, f.clone(), false);
    e.roots.push(Value::Obj(ok));
    let err = e.native_with("", 1, finally_err, f, false);
    e.roots.push(Value::Obj(err));
    e.call(&t, this, &[Value::Obj(ok), Value::Obj(err)])
}

/// Runs the finally callback; then passes the value on (or rethrows),
/// after the callback's promise settles.
fn finally_step(e: &mut Engine, v: Value, rethrow: bool) -> Res {
    let f = e.data.clone();
    let r = e.call(&f, &Value::Undefined, &[])?;
    let p = e.promise_resolve_value(r)?;
    let pass = e.native_with("", 0, if rethrow { thrower } else { valuer }, v, false);
    e.roots.push(Value::Obj(pass));
    Ok(Value::Obj(then_impl(e, p, Value::Obj(pass), Value::Undefined)))
}

fn valuer(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    Ok(e.data.clone())
}

fn thrower(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    Err(e.data.clone())
}

fn finally_ok(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    finally_step(e, arg(args, 0), false)
}

fn finally_err(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    finally_step(e, arg(args, 0), true)
}

fn resolve(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Obj(e.promise_resolve_value(arg(args, 0))?))
}

fn reject(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let p = e.new_promise();
    e.reject_promise(p, arg(args, 0));
    Ok(Value::Obj(p))
}

#[derive(Clone, Copy, PartialEq)]
enum Combine {
    All,
    AllSettled,
    Any,
}

/// The shared state of `all`, `allSettled` and `any`:
/// [result promise, values array, remaining count].
fn combinator(e: &mut Engine, args: &[Value], mode: Combine) -> Res {
    let items = e.iterate_to_vec(&arg(args, 0))?;
    let result = e.new_promise();
    e.roots.push(Value::Obj(result));
    let n = items.len();
    let values = e.new_array(vec![Value::Undefined; n]);
    let state = e.new_array(vec![Value::Obj(result), Value::Obj(values), Value::Num(n as f64)]);
    e.roots.push(Value::Obj(state));
    if n == 0 {
        if mode == Combine::Any {
            let err = aggregate(e, values);
            e.reject_promise(result, err);
        } else {
            e.resolve_promise(result, Value::Obj(values));
        }
        return Ok(Value::Obj(result));
    }
    for (i, it) in items.into_iter().enumerate() {
        let p = e.promise_resolve_value(it)?;
        let rec = e.new_array(vec![Value::Obj(state), Value::Num(i as f64), Value::Bool(false)]);
        e.roots.push(Value::Obj(rec));
        let (res, rej) = resolving_functions_shared(e, result);
        let (ok, err) = match mode {
            Combine::All => (
                Value::Obj(e.native_with("", 1, element_ok, Value::Obj(rec), false)),
                Value::Obj(rej),
            ),
            Combine::AllSettled => (
                Value::Obj(e.native_with("", 1, settled_ok, Value::Obj(rec), false)),
                Value::Obj(e.native_with("", 1, settled_err, Value::Obj(rec), false)),
            ),
            Combine::Any => {
                (Value::Obj(res), Value::Obj(e.native_with("", 1, any_err, Value::Obj(rec), false)))
            }
        };
        e.roots.push(ok.clone());
        e.roots.push(err.clone());
        e.add_reaction(
            p,
            Reaction { on_ok: ok, on_err: err, target: Value::Undefined, resume: None },
        );
    }
    Ok(Value::Obj(result))
}

/// Resolving functions that ignore calls after the promise settled.
fn resolving_functions_shared(e: &mut Engine, p: ObjId) -> (ObjId, ObjId) {
    let res = e.native_with("", 1, settle_ok_if_pending, Value::Obj(p), false);
    e.roots.push(Value::Obj(res));
    let rej = e.native_with("", 1, settle_err_if_pending, Value::Obj(p), false);
    e.roots.push(Value::Obj(rej));
    (res, rej)
}

fn settle_ok_if_pending(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if let Value::Obj(p) = e.data {
        e.resolve_promise(p, arg(args, 0));
    }
    Ok(Value::Undefined)
}

fn settle_err_if_pending(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if let Value::Obj(p) = e.data {
        e.reject_promise(p, arg(args, 0));
    }
    Ok(Value::Undefined)
}

/// Stores one element's outcome; settles the result when all are in.
fn store(e: &mut Engine, v: Value) -> Result<Option<(ObjId, ObjId)>, Value> {
    let Value::Obj(rec) = e.data.clone() else { return Ok(None) };
    let (state, i) = {
        let Kind::Array(r) = &mut e.obj_mut(rec).kind else { return Ok(None) };
        if matches!(r[2], Value::Bool(true)) {
            return Ok(None);
        }
        r[2] = Value::Bool(true);
        (
            r[0].obj(),
            match r[1] {
                Value::Num(n) => n as usize,
                _ => 0,
            },
        )
    };
    let Some(state) = state else { return Ok(None) };
    let (result, values, left) = {
        let Kind::Array(s) = &mut e.obj_mut(state).kind else { return Ok(None) };
        let left = match s[2] {
            Value::Num(n) => n - 1.0,
            _ => 0.0,
        };
        s[2] = Value::Num(left);
        (s[0].obj(), s[1].obj(), left)
    };
    let (Some(result), Some(values)) = (result, values) else { return Ok(None) };
    if let Kind::Array(vs) = &mut e.obj_mut(values).kind
        && i < vs.len()
    {
        vs[i] = v;
    }
    Ok(if left <= 0.0 { Some((result, values)) } else { None })
}

fn element_ok(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if let Some((result, values)) = store(e, arg(args, 0))? {
        e.resolve_promise(result, Value::Obj(values));
    }
    Ok(Value::Undefined)
}

fn settled(e: &mut Engine, v: Value, ok: bool) -> Res {
    let o = e.new_object();
    e.put(o, "status", Value::str(if ok { "fulfilled" } else { "rejected" }), WEC);
    e.put(o, if ok { "value" } else { "reason" }, v, WEC);
    if let Some((result, values)) = store(e, Value::Obj(o))? {
        e.resolve_promise(result, Value::Obj(values));
    }
    Ok(Value::Undefined)
}

fn settled_ok(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    settled(e, arg(args, 0), true)
}

fn settled_err(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    settled(e, arg(args, 0), false)
}

fn aggregate(e: &mut Engine, values: ObjId) -> Value {
    let err = e.make_error(e.intr.error_proto, "All promises were rejected");
    if let Value::Obj(o) = &err {
        e.put(*o, "errors", Value::Obj(values), WC);
        e.put(*o, "name", Value::str("AggregateError"), WC);
    }
    err
}

fn any_err(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if let Some((result, values)) = store(e, arg(args, 0))? {
        let err = aggregate(e, values);
        e.reject_promise(result, err);
    }
    Ok(Value::Undefined)
}

fn all(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    combinator(e, args, Combine::All)
}

fn all_settled(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    combinator(e, args, Combine::AllSettled)
}

fn any(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    combinator(e, args, Combine::Any)
}

fn race(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let items = e.iterate_to_vec(&arg(args, 0))?;
    let result = e.new_promise();
    e.roots.push(Value::Obj(result));
    for it in items {
        let p = e.promise_resolve_value(it)?;
        let (res, rej) = resolving_functions_shared(e, result);
        e.add_reaction(
            p,
            Reaction {
                on_ok: Value::Obj(res),
                on_err: Value::Obj(rej),
                target: Value::Undefined,
                resume: None,
            },
        );
    }
    Ok(Value::Obj(result))
}

fn with_resolvers(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    let p = e.new_promise();
    e.roots.push(Value::Obj(p));
    let (res, rej) = resolving_functions(e, p);
    let o = e.new_object();
    e.put(o, "promise", Value::Obj(p), WEC);
    e.put(o, "resolve", Value::Obj(res), WEC);
    e.put(o, "reject", Value::Obj(rej), WEC);
    Ok(Value::Obj(o))
}

/// `await` outside an async function (top level of a classic script, as a
/// convenience): runs queued jobs and takes the value if it settled.
pub fn await_blocking(e: &mut Engine, v: Value) -> Res {
    let p = e.promise_resolve_value(v)?;
    e.roots.push(Value::Obj(p));
    let mut rounds = 0;
    loop {
        if let Kind::Promise(pr) = &e.obj(p).kind {
            match pr.state {
                PromiseState::Fulfilled => return Ok(pr.value.clone()),
                PromiseState::Rejected => return Err(pr.value.clone()),
                PromiseState::Pending => {}
            }
        }
        if e.jobs.is_empty() || rounds > 100_000 {
            return Ok(Value::Undefined);
        }
        rounds += 1;
        e.run_one_job();
    }
}

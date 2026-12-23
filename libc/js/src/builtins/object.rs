//! `Object` and `Object.prototype`.

use alloc::format;
use alloc::vec::Vec;

use super::{arg, index_key};
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let proto = e.intr.object_proto.expect("object proto");
    let c = super::class(e, "Object", 1, object_ctor, proto);
    for (name, len, f) in [
        ("keys", 1, keys as NativeFn),
        ("values", 1, values),
        ("entries", 1, entries),
        ("assign", 2, assign),
        ("create", 2, create),
        ("defineProperty", 3, define_property),
        ("defineProperties", 2, define_properties),
        ("getOwnPropertyNames", 1, get_own_property_names),
        ("getOwnPropertySymbols", 1, get_own_property_symbols),
        ("getOwnPropertyDescriptor", 2, get_own_property_descriptor),
        ("getOwnPropertyDescriptors", 1, get_own_property_descriptors),
        ("getPrototypeOf", 1, get_prototype_of),
        ("setPrototypeOf", 2, set_prototype_of),
        ("freeze", 1, freeze),
        ("isFrozen", 1, is_frozen),
        ("seal", 1, seal),
        ("isSealed", 1, is_sealed),
        ("preventExtensions", 1, prevent_extensions),
        ("isExtensible", 1, is_extensible),
        ("fromEntries", 1, from_entries),
        ("is", 2, is),
        ("hasOwn", 2, has_own),
        ("groupBy", 2, group_by),
    ] {
        e.method(c, name, len, f);
    }
    for (name, len, f) in [
        ("hasOwnProperty", 1, has_own_property as NativeFn),
        ("isPrototypeOf", 1, is_prototype_of),
        ("propertyIsEnumerable", 1, property_is_enumerable),
        ("toString", 0, to_string),
        ("toLocaleString", 0, to_locale_string),
        ("valueOf", 0, value_of),
        ("__defineGetter__", 2, define_getter),
        ("__defineSetter__", 2, define_setter),
        ("__lookupGetter__", 1, lookup_getter),
    ] {
        e.method(proto, name, len, f);
    }
    let g = e.native("get __proto__", 0, proto_get);
    let s = e.native("set __proto__", 1, proto_set);
    e.obj_mut(proto).props.insert(
        PropKey::from("__proto__"),
        Prop { value: Value::Obj(g), setter: Value::Obj(s), flags: ACCESSOR | CONFIGURABLE },
    );
}

fn object_ctor(e: &mut Engine, _this: &Value, args: &[Value]) -> Res {
    let v = arg(args, 0);
    if v.is_nullish() {
        let p = e.proto_from_new_target(e.intr.object_proto)?;
        return Ok(Value::Obj(e.alloc(p, Kind::Ordinary, "Object")));
    }
    Ok(Value::Obj(e.to_object(&v)?))
}

fn keys(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = e.to_object(&arg(args, 0))?;
    let k = e.own_enum_keys(o)?;
    let items = k.into_iter().map(Value::Str).collect();
    Ok(Value::Obj(e.new_array(items)))
}

fn values(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = e.to_object(&arg(args, 0))?;
    let k = e.own_enum_keys(o)?;
    let mut out = Vec::new();
    for key in k {
        let v = e.get(&Value::Obj(o), &PropKey::Str(key))?;
        e.roots.push(v.clone());
        out.push(v);
    }
    Ok(Value::Obj(e.new_array(out)))
}

fn entries(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = e.to_object(&arg(args, 0))?;
    let k = e.own_enum_keys(o)?;
    let mut out = Vec::new();
    for key in k {
        let v = e.get(&Value::Obj(o), &PropKey::Str(key.clone()))?;
        let pair = e.new_array(alloc::vec![Value::Str(key), v]);
        e.roots.push(Value::Obj(pair));
        out.push(Value::Obj(pair));
    }
    Ok(Value::Obj(e.new_array(out)))
}

/// Copies own enumerable properties of `src` to `target`, except `skip`.
pub fn copy_data_props(
    e: &mut Engine,
    target: ObjId,
    src: &Value,
    skip: &[PropKey],
) -> Result<(), Value> {
    let Value::Obj(s) = src else {
        if let Value::Str(st) = src {
            for i in 0..st.len() {
                let k = index_key(i);
                if !skip.contains(&k) {
                    e.put(target, k, Value::Str(st.slice(i, i + 1)), WEC);
                }
            }
        }
        return Ok(());
    };
    let keys = e.own_keys(*s)?;
    for k in keys {
        if skip.contains(&k) {
            continue;
        }
        let enumerable = match e.own_prop(*s, &k) {
            Some(p) => p.enumerable(),
            None => matches!(e.obj(*s).kind, Kind::Proxy(..)),
        };
        if !enumerable {
            continue;
        }
        let v = e.get(src, &k)?;
        e.define_prop(target, k, Prop::data(v, WEC))?;
    }
    Ok(())
}

fn assign(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let t = e.to_object(&arg(args, 0))?;
    let tv = Value::Obj(t);
    for src in args.iter().skip(1) {
        let Value::Obj(s) = src else {
            if let Value::Str(_) = src {
                let tmp = e.new_object();
                copy_data_props(e, tmp, src, &[])?;
                let ks = e.own_keys(tmp)?;
                for k in ks {
                    let v = e.get(&Value::Obj(tmp), &k)?;
                    e.put_value(&tv, k, v)?;
                }
            }
            continue;
        };
        let keys = e.own_keys(*s)?;
        for k in keys {
            if let Some(p) = e.own_prop(*s, &k)
                && !p.enumerable()
            {
                continue;
            }
            let v = e.get(src, &k)?;
            if !e.set(&tv, k, v, &tv)? {
                return e.throw_type("Cannot assign to read only property");
            }
        }
    }
    Ok(tv)
}

fn create(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let proto = match arg(args, 0) {
        Value::Obj(p) => Some(p),
        Value::Null => None,
        _ => return e.throw_type("Object prototype may only be an Object or null"),
    };
    let o = e.alloc(proto, Kind::Ordinary, "Object");
    let props = arg(args, 1);
    if !matches!(props, Value::Undefined) {
        e.roots.push(Value::Obj(o));
        define_props_from(e, o, &props)?;
    }
    Ok(Value::Obj(o))
}

/// ToPropertyDescriptor.
pub fn to_descriptor(e: &mut Engine, d: &Value, existing: Option<Prop>) -> Result<Prop, Value> {
    if !matches!(d, Value::Obj(_)) {
        return e.throw_type("Property description must be an object");
    }
    let Value::Obj(dobj) = d else { unreachable!() };
    let has = |e: &mut Engine, k: &str| e.has_property(*dobj, &PropKey::from(k));
    let get_v = has(e, "get")?;
    let set_v = has(e, "set")?;
    let mut flags = 0;
    let old =
        existing.unwrap_or(Prop { value: Value::Undefined, setter: Value::Undefined, flags: 0 });
    let pick = |e: &mut Engine, k: &str, bit: u8, flags: &mut u8| -> Result<(), Value> {
        if e.has_property(*dobj, &PropKey::from(k))? {
            if e.get_str(d, k)?.truthy() {
                *flags |= bit;
            }
        } else {
            *flags |= old.flags & bit;
        }
        Ok(())
    };
    pick(e, "enumerable", ENUMERABLE, &mut flags)?;
    pick(e, "configurable", CONFIGURABLE, &mut flags)?;
    if get_v || set_v {
        let g = if get_v {
            e.get_str(d, "get")?
        } else if old.is_accessor() {
            old.value.clone()
        } else {
            Value::Undefined
        };
        let s = if set_v {
            e.get_str(d, "set")?
        } else if old.is_accessor() {
            old.setter.clone()
        } else {
            Value::Undefined
        };
        if (!g.is_nullish() && !e.is_callable(&g)) || (!s.is_nullish() && !e.is_callable(&s)) {
            return e.throw_type("Getter or setter must be a function");
        }
        if e.has_property(*dobj, &PropKey::from("value"))?
            || e.has_property(*dobj, &PropKey::from("writable"))?
        {
            return e.throw_type("Invalid property descriptor. Cannot both specify accessors and a value or writable attribute");
        }
        return Ok(Prop { value: g, setter: s, flags: flags | ACCESSOR });
    }
    pick(e, "writable", WRITABLE, &mut flags)?;
    let value = if e.has_property(*dobj, &PropKey::from("value"))? {
        e.get_str(d, "value")?
    } else if old.is_accessor() {
        Value::Undefined
    } else {
        old.value
    };
    Ok(Prop::data(value, flags))
}

pub fn from_descriptor(e: &mut Engine, p: &Prop) -> Value {
    let o = e.new_object();
    if p.is_accessor() {
        e.put(o, "get", p.value.clone(), WEC);
        e.put(o, "set", p.setter.clone(), WEC);
    } else {
        e.put(o, "value", p.value.clone(), WEC);
        e.put(o, "writable", Value::Bool(p.flags & WRITABLE != 0), WEC);
    }
    e.put(o, "enumerable", Value::Bool(p.flags & ENUMERABLE != 0), WEC);
    e.put(o, "configurable", Value::Bool(p.flags & CONFIGURABLE != 0), WEC);
    Value::Obj(o)
}

pub fn define_property_or_throw(
    e: &mut Engine,
    o: ObjId,
    key: PropKey,
    desc: &Value,
) -> Result<(), Value> {
    if let Kind::Proxy(t, h) = e.obj(o).kind {
        if super::proxy::define_property(e, t, h, &key, desc)? {
            return Ok(());
        }
        return e.throw_type("Cannot define property");
    }
    let existing = e.own_prop(o, &key);
    let p = to_descriptor(e, desc, existing)?;
    if !e.define_prop(o, key.clone(), p)? {
        let k = e.key_display(&key);
        return e.throw_type(&format!("Cannot redefine property: {k}"));
    }
    Ok(())
}

fn define_property(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let Value::Obj(o) = arg(args, 0) else {
        return e.throw_type("Object.defineProperty called on non-object");
    };
    let key = e.to_key(&arg(args, 1))?;
    define_property_or_throw(e, o, key, &arg(args, 2))?;
    Ok(Value::Obj(o))
}

fn define_props_from(e: &mut Engine, o: ObjId, props: &Value) -> Result<(), Value> {
    let p = e.to_object(props)?;
    let keys = e.own_keys(p)?;
    let mut descs = Vec::new();
    for k in keys {
        if let Some(pr) = e.own_prop(p, &k)
            && !pr.enumerable()
        {
            continue;
        }
        let d = e.get(&Value::Obj(p), &k)?;
        descs.push((k, d));
    }
    for (k, d) in descs {
        define_property_or_throw(e, o, k, &d)?;
    }
    Ok(())
}

fn define_properties(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let Value::Obj(o) = arg(args, 0) else {
        return e.throw_type("Object.defineProperties called on non-object");
    };
    define_props_from(e, o, &arg(args, 1))?;
    Ok(Value::Obj(o))
}

fn get_own_property_names(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = e.to_object(&arg(args, 0))?;
    let keys = e.own_keys(o)?;
    let items = keys
        .into_iter()
        .filter_map(|k| if let PropKey::Str(s) = k { Some(Value::Str(s)) } else { None })
        .collect();
    Ok(Value::Obj(e.new_array(items)))
}

fn get_own_property_symbols(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = e.to_object(&arg(args, 0))?;
    let keys = e.own_keys(o)?;
    let items = keys
        .into_iter()
        .filter_map(|k| if let PropKey::Sym(s) = k { Some(Value::Sym(s)) } else { None })
        .collect();
    Ok(Value::Obj(e.new_array(items)))
}

pub fn own_descriptor(e: &mut Engine, o: ObjId, key: &PropKey) -> Res {
    if let Kind::Proxy(t, h) = e.obj(o).kind {
        return super::proxy::get_own_property_descriptor(e, t, h, key);
    }
    match e.own_prop(o, key) {
        Some(p) => Ok(from_descriptor(e, &p)),
        None => Ok(Value::Undefined),
    }
}

fn get_own_property_descriptor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = e.to_object(&arg(args, 0))?;
    let key = e.to_key(&arg(args, 1))?;
    own_descriptor(e, o, &key)
}

fn get_own_property_descriptors(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = e.to_object(&arg(args, 0))?;
    let keys = e.own_keys(o)?;
    let out = e.new_object();
    e.roots.push(Value::Obj(out));
    for k in keys {
        let d = own_descriptor(e, o, &k)?;
        if !matches!(d, Value::Undefined) {
            e.put(out, k, d, WEC);
        }
    }
    Ok(Value::Obj(out))
}

fn get_prototype_of(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = e.to_object(&arg(args, 0))?;
    Ok(e.get_prototype_of(o)?.map(Value::Obj).unwrap_or(Value::Null))
}

pub fn set_proto_checked(e: &mut Engine, o: ObjId, p: Option<ObjId>) -> Result<bool, Value> {
    if let Kind::Proxy(t, h) = e.obj(o).kind {
        return super::proxy::set_prototype_of(e, t, h, p);
    }
    if e.obj(o).proto == p {
        return Ok(true);
    }
    if !e.obj(o).extensible {
        return Ok(false);
    }
    // No cycles.
    let mut q = p;
    while let Some(x) = q {
        if x == o {
            return Ok(false);
        }
        q = e.obj(x).proto;
    }
    e.obj_mut(o).proto = p;
    Ok(true)
}

fn set_prototype_of(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let v = arg(args, 0);
    let p = match arg(args, 1) {
        Value::Obj(p) => Some(p),
        Value::Null => None,
        _ => return e.throw_type("Object prototype may only be an Object or null"),
    };
    if let Value::Obj(o) = v
        && !set_proto_checked(e, o, p)?
    {
        return e.throw_type("Cannot set prototype");
    }
    Ok(v)
}

pub fn set_integrity(e: &mut Engine, o: ObjId, frozen: bool) -> Result<(), Value> {
    if let Kind::Proxy(t, _) = e.obj(o).kind {
        return set_integrity(e, t, frozen);
    }
    let obj = e.obj_mut(o);
    obj.extensible = false;
    if let Kind::Array(items) = &mut obj.kind
        && (frozen || !items.is_empty())
    {
        // Elements become plain properties so they can carry flags.
        let items = core::mem::take(items);
        let n = items.len();
        for (i, v) in items.into_iter().enumerate() {
            obj.props.insert(index_key(i), Prop::data(v, WEC));
        }
        obj.kind = Kind::Ordinary;
        obj.class_name = "Array";
        obj.props.insert(PropKey::from("length"), Prop::data(Value::Num(n as f64), WRITABLE));
    }
    let keys: Vec<PropKey> = obj.props.iter().map(|(k, _)| k.clone()).collect();
    for k in keys {
        if let Some(p) = obj.props.get_mut(&k) {
            p.flags &= !CONFIGURABLE;
            if frozen && !p.is_accessor() {
                p.flags &= !WRITABLE;
            }
        }
    }
    Ok(())
}

fn freeze(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let v = arg(args, 0);
    if let Value::Obj(o) = v {
        set_integrity(e, o, true)?;
    }
    Ok(v)
}

fn seal(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let v = arg(args, 0);
    if let Value::Obj(o) = v {
        set_integrity(e, o, false)?;
    }
    Ok(v)
}

fn test_integrity(e: &Engine, o: ObjId, frozen: bool) -> bool {
    let obj = e.obj(o);
    if obj.extensible {
        return false;
    }
    if let Kind::Array(items) = &obj.kind
        && !items.is_empty()
    {
        return false;
    }
    obj.props.iter().all(|(_, p)| {
        p.flags & CONFIGURABLE == 0 && (!frozen || p.is_accessor() || p.flags & WRITABLE == 0)
    })
}

fn is_frozen(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(match arg(args, 0) {
        Value::Obj(o) => test_integrity(e, o, true),
        _ => true,
    }))
}

fn is_sealed(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(match arg(args, 0) {
        Value::Obj(o) => test_integrity(e, o, false),
        _ => true,
    }))
}

fn prevent_extensions(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let v = arg(args, 0);
    if let Value::Obj(o) = v {
        e.obj_mut(o).extensible = false;
    }
    Ok(v)
}

fn is_extensible(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(match arg(args, 0) {
        Value::Obj(o) => e.obj(o).extensible,
        _ => false,
    }))
}

fn from_entries(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let items = e.iterate_to_vec(&arg(args, 0))?;
    let o = e.new_object();
    e.roots.push(Value::Obj(o));
    for it in items {
        let k = e.get(&it, &index_key(0))?;
        let v = e.get(&it, &index_key(1))?;
        let key = e.to_key(&k)?;
        e.define_prop(o, key, Prop::data(v, WEC))?;
    }
    Ok(Value::Obj(o))
}

fn is(_: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(same_value(&arg(args, 0), &arg(args, 1))))
}

fn has_own(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = e.to_object(&arg(args, 0))?;
    let key = e.to_key(&arg(args, 1))?;
    Ok(Value::Bool(has_own_key(e, o, &key)?))
}

pub fn has_own_key(e: &mut Engine, o: ObjId, key: &PropKey) -> Result<bool, Value> {
    if let Kind::Proxy(t, h) = e.obj(o).kind {
        let d = super::proxy::get_own_property_descriptor(e, t, h, key)?;
        return Ok(!matches!(d, Value::Undefined));
    }
    Ok(e.own_prop(o, key).is_some())
}

fn group_by(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let items = e.iterate_to_vec(&arg(args, 0))?;
    let f = arg(args, 1);
    let out = e.alloc(None, Kind::Ordinary, "Object");
    e.roots.push(Value::Obj(out));
    for (i, it) in items.into_iter().enumerate() {
        let k = e.call(&f, &Value::Undefined, &[it.clone(), Value::Num(i as f64)])?;
        let key = e.to_key(&k)?;
        let arr = match e.own_prop(out, &key) {
            Some(p) => p.value,
            None => {
                let a = Value::Obj(e.new_array(Vec::new()));
                e.put(out, key, a.clone(), WEC);
                a
            }
        };
        if let Value::Obj(a) = arr
            && let Kind::Array(v) = &mut e.obj_mut(a).kind
        {
            v.push(it);
        }
    }
    Ok(Value::Obj(out))
}

fn has_own_property(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let key = e.to_key(&arg(args, 0))?;
    let o = e.to_object(this)?;
    Ok(Value::Bool(has_own_key(e, o, &key)?))
}

fn is_prototype_of(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let Value::Obj(mut v) = arg(args, 0) else { return Ok(Value::Bool(false)) };
    let o = e.to_object(this)?;
    loop {
        match e.get_prototype_of(v)? {
            Some(p) if p == o => return Ok(Value::Bool(true)),
            Some(p) => v = p,
            None => return Ok(Value::Bool(false)),
        }
    }
}

fn property_is_enumerable(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let key = e.to_key(&arg(args, 0))?;
    let o = e.to_object(this)?;
    Ok(Value::Bool(e.own_prop(o, &key).is_some_and(|p| p.enumerable())))
}

pub fn to_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let tag = match this {
        Value::Undefined => return Ok(Value::str("[object Undefined]")),
        Value::Null => return Ok(Value::str("[object Null]")),
        _ => {
            let o = e.to_object(this)?;
            let builtin = if e.is_array(&Value::Obj(o)) {
                "Array"
            } else if e.is_callable(&Value::Obj(o)) {
                "Function"
            } else {
                match e.obj(o).kind {
                    Kind::Error => "Error",
                    Kind::Boolean(_) => "Boolean",
                    Kind::Number(_) => "Number",
                    Kind::String(_) => "String",
                    Kind::Date(_) => "Date",
                    Kind::RegExp(_) => "RegExp",
                    Kind::Arguments => "Arguments",
                    _ => "Object",
                }
            };
            let t = e.get(&Value::Obj(o), &PropKey::Sym(e.sym.to_string_tag))?;
            match t {
                Value::Str(s) => s.to_rust(),
                _ => builtin.into(),
            }
        }
    };
    Ok(Value::Str(JsStr::from(format!("[object {tag}]").as_str())))
}

fn to_locale_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let f = e.get_str(this, "toString")?;
    e.call(&f, this, &[])
}

fn value_of(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    Ok(Value::Obj(e.to_object(this)?))
}

fn define_accessor(e: &mut Engine, this: &Value, args: &[Value], getter: bool) -> Res {
    let o = e.to_object(this)?;
    let key = e.to_key(&arg(args, 0))?;
    let f = arg(args, 1);
    if !e.is_callable(&f) {
        return e.throw_type("Object.prototype.__defineGetter__: Expecting function");
    }
    let mut p = match e.own_prop(o, &key) {
        Some(p) if p.is_accessor() => p,
        _ => Prop {
            value: Value::Undefined,
            setter: Value::Undefined,
            flags: ACCESSOR | ENUMERABLE | CONFIGURABLE,
        },
    };
    if getter {
        p.value = f;
    } else {
        p.setter = f;
    }
    e.define_prop(o, key, p)?;
    Ok(Value::Undefined)
}

fn define_getter(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    define_accessor(e, this, args, true)
}

fn define_setter(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    define_accessor(e, this, args, false)
}

fn lookup_getter(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let mut o = e.to_object(this)?;
    let key = e.to_key(&arg(args, 0))?;
    loop {
        if let Some(p) = e.own_prop(o, &key) {
            return Ok(if p.is_accessor() { p.value } else { Value::Undefined });
        }
        match e.obj(o).proto {
            Some(p) => o = p,
            None => return Ok(Value::Undefined),
        }
    }
}

fn proto_get(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let o = e.to_object(this)?;
    Ok(e.get_prototype_of(o)?.map(Value::Obj).unwrap_or(Value::Null))
}

fn proto_set(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let p = match arg(args, 0) {
        Value::Obj(p) => Some(p),
        Value::Null => None,
        _ => return Ok(Value::Undefined),
    };
    if let Value::Obj(o) = this
        && !set_proto_checked(e, *o, p)?
    {
        return e.throw_type("Cyclic __proto__ value");
    }
    Ok(Value::Undefined)
}

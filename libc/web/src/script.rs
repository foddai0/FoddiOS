//! Scripts in pages (ADR-0103): runs a page's `<script>` elements on the
//! foddi-js engine and gives them a DOM over the [`Document`] tree.
//!
//! The DOM is split in two. This module provides a small set of native
//! primitives on node numbers (an internal `__dom` object: read and change
//! the tree, attributes, text, selectors, timers). The DOM interfaces
//! scripts see (`document`, `Element`, events, `setTimeout`, ...) are
//! written in JavaScript on top of them, in `prelude.js`.
//!
//! The browser owns a [`Scripts`] per page: it runs the page's scripts
//! once after parsing, fires due timers, and sends clicks. After each of
//! these, [`Scripts::take_dirty`] says whether the tree changed and the
//! page must be laid out again.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::css;
use crate::form;
use crate::html::{self, Document, Element, Kind, Node, ROOT};
use foddi_js::str::JsStr;
use foddi_js::value::{NativeFn, Value, WC};
use foddi_js::vm::{Engine, Host, Res};

/// Scripts of one page larger than this are not run.
pub const MAX_SCRIPT: usize = 4 << 20;
/// Timers that may wait at once.
const MAX_TIMERS: usize = 10_000;
/// Nodes scripts may create in one page.
const MAX_NODES: usize = 400_000;

/// Requests a page may have waiting at once.
const MAX_PENDING: usize = 64;
/// The largest request body a script may send, in bytes.
pub const MAX_REQUEST_BODY: usize = 1 << 20;

const PRELUDE: &str = include_str!("prelude.js");

/// What the page's scripts may ask of the browser.
pub trait PageHost {
    /// Milliseconds since the Unix epoch.
    fn now(&mut self) -> f64;
    /// A console message (`log`, `warn`, `error`, ...).
    fn console(&mut self, level: &str, text: &str);
}

struct Bridge {
    host: Rc<RefCell<dyn PageHost>>,
    seed: u64,
}

impl Host for Bridge {
    fn console(&mut self, level: &str, text: &str) {
        self.host.borrow_mut().console(level, text);
    }
    fn now(&mut self) -> f64 {
        self.host.borrow_mut().now()
    }
    fn random(&mut self) -> f64 {
        // xorshift64*; scripts get no cryptographic randomness from this.
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        let x = self.seed.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

struct Timer {
    id: u32,
    due: f64,
}

/// A request a page script made with `fetch` or `XMLHttpRequest`. The
/// browser runs it and answers with [`Scripts::respond`].
#[derive(Debug, Clone, PartialEq)]
pub struct NetRequest {
    pub id: u32,
    /// Upper case, such as `GET`.
    pub method: String,
    /// Absolute, as the script resolved it against the page.
    pub url: String,
    /// Lower-case names, in the order the script set them.
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// The answer to a [`NetRequest`].
#[derive(Debug, Clone, PartialEq)]
pub enum NetResponse {
    Done {
        status: u16,
        /// After redirects.
        url: String,
        headers: Vec<(String, String)>,
        /// The body as text, decoded with the response's charset.
        text: String,
    },
    /// A network error, or a request the browser refused (such as one to
    /// another origin that the server did not allow): the script sees a
    /// `TypeError` (fetch) or an `error` event (XMLHttpRequest).
    Failed(String),
}

/// The page state the native DOM primitives work on.
struct Dom {
    doc: Document,
    dirty: bool,
    timers: Vec<Timer>,
    next_timer: u32,
    url: String,
    /// The user's language as a BCP 47 tag (`navigator.language`).
    lang: String,
    requests: Vec<NetRequest>,
    next_request: u32,
    /// Module URLs to fetch.
    modules: Vec<String>,
}

/// The scripting side of one page.
pub struct Scripts {
    engine: Engine,
    fire: usize,
    dispatch: usize,
    net: usize,
    mod_add: usize,
    mod_fail: usize,
    mod_entry: usize,
    import_map: usize,
    inline_modules: usize,
    /// Ids the browser took and has not answered yet.
    running: Vec<u32>,
    ready: bool,
}

fn dom(e: &mut Engine) -> &mut Dom {
    e.host_data.as_mut().and_then(|b| b.downcast_mut::<Dom>()).expect("page DOM")
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Undefined)
}

/// Argument `i` as a node of the document.
fn node(e: &mut Engine, args: &[Value], i: usize) -> Result<usize, Value> {
    let n = match arg(args, i) {
        Value::Num(n) if n >= 0.0 => n as usize,
        _ => return Err(e.type_error("not a node")),
    };
    if n >= dom(e).doc.nodes.len() {
        return Err(e.type_error("not a node"));
    }
    Ok(n)
}

fn string(e: &mut Engine, args: &[Value], i: usize) -> Result<String, Value> {
    let v = arg(args, i);
    Ok(e.to_string(&v)?.to_rust())
}

fn s(v: &str) -> Value {
    Value::Str(JsStr::from(v))
}

fn num(n: usize) -> Value {
    Value::Num(n as f64)
}

/// The parent of `n`, if `n` is in a tree (detached nodes keep ROOT as a
/// parent without being among its children).
fn parent_of(doc: &Document, n: usize) -> Option<usize> {
    if n == ROOT {
        return None;
    }
    let p = doc.nodes[n].parent;
    doc.nodes[p].children.contains(&n).then_some(p)
}

fn detach(doc: &mut Document, n: usize) {
    if let Some(p) = parent_of(doc, n) {
        doc.nodes[p].children.retain(|&c| c != n);
    }
    doc.nodes[n].parent = ROOT;
}

fn add_node(e: &mut Engine, kind: Kind) -> Result<usize, Value> {
    let d = dom(e);
    if d.doc.nodes.len() >= MAX_NODES {
        return Err(e.range_error("Too many DOM nodes"));
    }
    d.doc.nodes.push(Node { parent: ROOT, children: Vec::new(), kind });
    Ok(d.doc.nodes.len() - 1)
}

// ---- the primitives ----

fn p_kind(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    Ok(num(match dom(e).doc.nodes[n].kind {
        Kind::Element(_) => 1,
        Kind::Text(_) => 3,
        Kind::Document => 9,
    }))
}

fn p_name(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    Ok(match &dom(e).doc.nodes[n].kind {
        Kind::Element(el) => s(&el.name),
        Kind::Text(_) => s("#text"),
        Kind::Document => s("#document"),
    })
}

fn p_parent(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    Ok(match parent_of(&dom(e).doc, n) {
        Some(p) => num(p),
        None => Value::Num(-1.0),
    })
}

fn p_children(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let items: Vec<Value> = dom(e).doc.nodes[n].children.iter().map(|&c| num(c)).collect();
    Ok(Value::Obj(e.new_array(items)))
}

fn p_attr(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let name = string(e, a, 1)?.to_ascii_lowercase();
    Ok(match dom(e).doc.element(n).and_then(|el| el.attr(&name)) {
        Some(v) => s(v),
        None => Value::Null,
    })
}

fn p_set_attr(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let name = string(e, a, 1)?.to_ascii_lowercase();
    let value = string(e, a, 2)?;
    if name.is_empty() || name.contains([' ', '"', '\'', '>', '/', '=']) {
        return Err(e.make_error(
            e.intr.syntax_error_proto,
            &format!("'{name}' is not a valid attribute name"),
        ));
    }
    let d = dom(e);
    if let Some(el) = d.doc.element_mut(n) {
        el.set_attr(&name, &value);
        d.dirty = true;
    }
    Ok(Value::Undefined)
}

fn p_remove_attr(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let name = string(e, a, 1)?.to_ascii_lowercase();
    let d = dom(e);
    if let Some(el) = d.doc.element_mut(n) {
        el.remove_attr(&name);
        d.dirty = true;
    }
    Ok(Value::Undefined)
}

fn p_attr_names(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let names: Vec<Value> = dom(e)
        .doc
        .element(n)
        .map(|el| el.attrs.iter().map(|(k, _)| s(k)).collect())
        .unwrap_or_default();
    Ok(Value::Obj(e.new_array(names)))
}

fn p_text(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let d = &dom(e).doc;
    Ok(match &d.nodes[n].kind {
        Kind::Text(t) => s(t),
        _ => s(&d.text_of(n)),
    })
}

fn p_set_text(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let text = string(e, a, 1)?;
    if let Kind::Text(t) = &mut dom(e).doc.nodes[n].kind {
        *t = text;
        dom(e).dirty = true;
        return Ok(Value::Undefined);
    }
    let old: Vec<usize> = dom(e).doc.nodes[n].children.clone();
    for c in old {
        detach(&mut dom(e).doc, c);
    }
    if !text.is_empty() {
        let t = add_node(e, Kind::Text(text))?;
        let d = dom(e);
        d.doc.nodes[t].parent = n;
        d.doc.nodes[n].children.push(t);
    }
    dom(e).dirty = true;
    Ok(Value::Undefined)
}

fn p_create(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let name = string(e, a, 0)?.to_ascii_lowercase();
    if name.is_empty() || name.contains([' ', '<', '>', '"', '/']) {
        return Err(e.make_error(
            e.intr.syntax_error_proto,
            &format!("The tag name provided ('{name}') is not a valid name."),
        ));
    }
    Ok(num(add_node(e, Kind::Element(Element { name, attrs: Vec::new() }))?))
}

fn p_create_text(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let t = string(e, a, 0)?;
    Ok(num(add_node(e, Kind::Text(t))?))
}

/// insert(parent, child, before): before is a child of parent or -1.
fn p_insert(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let p = node(e, a, 0)?;
    let c = node(e, a, 1)?;
    let before = match arg(a, 2) {
        Value::Num(b) if b >= 0.0 => Some(node(e, a, 2)?),
        _ => None,
    };
    let d = &mut dom(e).doc;
    if matches!(d.nodes[p].kind, Kind::Text(_)) || c == ROOT {
        return Err(e.type_error("HierarchyRequestError: this node cannot have children"));
    }
    // The child may not be the parent or one of its ancestors.
    let mut x = Some(p);
    while let Some(i) = x {
        if i == c {
            return Err(e.type_error("HierarchyRequestError: the new child contains the parent"));
        }
        x = parent_of(&dom(e).doc, i);
    }
    let d = &mut dom(e).doc;
    detach(d, c);
    let at = match before {
        Some(b) => match d.nodes[p].children.iter().position(|&x| x == b) {
            Some(i) => i,
            None => {
                return Err(
                    e.type_error("NotFoundError: the node before which to insert is not a child")
                );
            }
        },
        None => d.nodes[p].children.len(),
    };
    d.nodes[p].children.insert(at, c);
    d.nodes[c].parent = p;
    dom(e).dirty = true;
    Ok(Value::Undefined)
}

fn p_remove(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    detach(&mut dom(e).doc, n);
    dom(e).dirty = true;
    Ok(Value::Undefined)
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

fn escape_into(out: &mut String, t: &str, attr: bool) {
    for ch in t.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' if !attr => out.push_str("&lt;"),
            '>' if !attr => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            c => out.push(c),
        }
    }
}

fn serialize(doc: &Document, n: usize, out: &mut String, raw: bool) {
    match &doc.nodes[n].kind {
        Kind::Text(t) => {
            if raw {
                out.push_str(t);
            } else {
                escape_into(out, t, false);
            }
        }
        Kind::Document => {
            for &c in &doc.nodes[n].children {
                serialize(doc, c, out, false);
            }
        }
        Kind::Element(el) => {
            out.push('<');
            out.push_str(&el.name);
            for (k, v) in &el.attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                escape_into(out, v, true);
                out.push('"');
            }
            out.push('>');
            if VOID.contains(&el.name.as_str()) {
                return;
            }
            inner(doc, n, out);
            out.push_str("</");
            out.push_str(&el.name);
            out.push('>');
        }
    }
}

fn inner(doc: &Document, n: usize, out: &mut String) {
    let raw = doc.element(n).is_some_and(|el| matches!(el.name.as_str(), "script" | "style"));
    for &c in &doc.nodes[n].children {
        serialize(doc, c, out, raw);
    }
}

fn p_html(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let outer = arg(a, 1).truthy();
    let mut out = String::new();
    let d = &dom(e).doc;
    if outer {
        serialize(d, n, &mut out, false)
    } else {
        inner(d, n, &mut out)
    }
    Ok(s(&out))
}

/// Copies node `from` of `src` (and its subtree) into the page; returns it.
fn graft(e: &mut Engine, src: &Document, from: usize) -> Result<usize, Value> {
    let kind = match &src.nodes[from].kind {
        Kind::Element(el) => {
            Kind::Element(Element { name: el.name.clone(), attrs: el.attrs.clone() })
        }
        Kind::Text(t) => Kind::Text(t.clone()),
        Kind::Document => {
            Kind::Element(Element { name: String::from("#document-fragment"), attrs: Vec::new() })
        }
    };
    let n = add_node(e, kind)?;
    for &c in &src.nodes[from].children {
        let k = graft(e, src, c)?;
        let d = &mut dom(e).doc;
        d.nodes[k].parent = n;
        d.nodes[n].children.push(k);
    }
    Ok(n)
}

fn p_set_html(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let source = string(e, a, 1)?;
    if source.len() > MAX_SCRIPT * 4 {
        return Err(e.range_error("HTML too long"));
    }
    let frag = html::parse(&source);
    let old: Vec<usize> = dom(e).doc.nodes[n].children.clone();
    for c in old {
        detach(&mut dom(e).doc, c);
    }
    for &c in &frag.nodes[ROOT].children {
        let k = graft(e, &frag, c)?;
        let d = &mut dom(e).doc;
        d.nodes[k].parent = n;
        d.nodes[n].children.push(k);
    }
    dom(e).dirty = true;
    Ok(Value::Undefined)
}

fn p_clone(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let deep = arg(a, 1).truthy();
    fn copy(e: &mut Engine, n: usize, deep: bool) -> Result<usize, Value> {
        let kind = match &dom(e).doc.nodes[n].kind {
            Kind::Element(el) => {
                Kind::Element(Element { name: el.name.clone(), attrs: el.attrs.clone() })
            }
            Kind::Text(t) => Kind::Text(t.clone()),
            Kind::Document => {
                return Err(e.type_error("NotSupportedError: cannot clone a document"));
            }
        };
        let k = add_node(e, kind)?;
        if deep {
            let kids = dom(e).doc.nodes[n].children.clone();
            for c in kids {
                let ck = copy(e, c, true)?;
                let d = &mut dom(e).doc;
                d.nodes[ck].parent = k;
                d.nodes[k].children.push(ck);
            }
        }
        Ok(k)
    }
    Ok(num(copy(e, n, deep)?))
}

fn selectors(e: &mut Engine, a: &[Value], i: usize) -> Result<Vec<css::Selector>, Value> {
    let text = string(e, a, i)?;
    match css::parse_selector_list(&text) {
        Some(s) => Ok(s),
        None => Err(
            e.make_error(e.intr.syntax_error_proto, &format!("'{text}' is not a valid selector"))
        ),
    }
}

/// query(root, selectors, all): matching descendants in document order.
fn p_query(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let sels = selectors(e, a, 1)?;
    let all = arg(a, 2).truthy();
    let d = &dom(e).doc;
    let mut found = Vec::new();
    for i in d.descendants(n) {
        if d.element(i).is_some() && sels.iter().any(|s| s.matches(d, i)) {
            found.push(num(i));
            if !all {
                break;
            }
        }
    }
    if !all {
        return Ok(found.pop().unwrap_or(Value::Null));
    }
    Ok(Value::Obj(e.new_array(found)))
}

fn p_matches(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let sels = selectors(e, a, 1)?;
    let d = &dom(e).doc;
    Ok(Value::Bool(d.element(n).is_some() && sels.iter().any(|s| s.matches(d, n))))
}

fn p_value(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let d = &dom(e).doc;
    if d.element(n).is_some_and(|el| el.name == "select") {
        let v = form::selected_option(d, n)
            .map(|o| {
                d.element(o)
                    .and_then(|el| el.attr("value"))
                    .map(String::from)
                    .unwrap_or_else(|| form::option_label(d, o))
            })
            .unwrap_or_default();
        return Ok(s(&v));
    }
    Ok(s(&form::text_value(d, n)))
}

fn p_set_value(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let n = node(e, a, 0)?;
    let v = string(e, a, 1)?;
    form::set_text_value(&mut dom(e).doc, n, &v);
    dom(e).dirty = true;
    Ok(Value::Undefined)
}

/// timer(ms, id?): arms a timer; returns its id.
fn p_timer(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let ms = e.to_number(&arg(a, 0))?;
    let ms = if ms.is_finite() && ms > 0.0 { ms } else { 0.0 };
    let now = e.host.now();
    let d = dom(e);
    if d.timers.len() >= MAX_TIMERS {
        return Err(e.range_error("Too many timers"));
    }
    let id = match arg(a, 1) {
        Value::Num(i) if i > 0.0 => i as u32,
        _ => {
            d.next_timer += 1;
            d.next_timer
        }
    };
    d.timers.retain(|t| t.id != id);
    d.timers.push(Timer { id, due: now + ms });
    Ok(Value::Num(id as f64))
}

fn p_clear_timer(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    if let Value::Num(i) = arg(a, 0) {
        dom(e).timers.retain(|t| t.id != i as u32);
    }
    Ok(Value::Undefined)
}

fn p_url(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    let u = dom(e).url.clone();
    Ok(s(&u))
}

fn p_lang(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    let l = dom(e).lang.clone();
    Ok(s(&l))
}

/// request(method, url, [name, value, ...], body): queues a request;
/// returns its id.
fn p_request(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let method = string(e, a, 0)?.to_ascii_uppercase();
    let url = string(e, a, 1)?;
    let mut headers = Vec::new();
    if let Value::Obj(list) = arg(a, 2) {
        let len = e.get_str(&Value::Obj(list), "length")?;
        let len = e.to_number(&len)?.clamp(0.0, 200.0) as usize;
        for i in (0..len.saturating_sub(1)).step_by(2) {
            let k = e.get_str(&Value::Obj(list), &format!("{i}"))?;
            let v = e.get_str(&Value::Obj(list), &format!("{}", i + 1))?;
            let k = e.to_string(&k)?.to_rust().to_ascii_lowercase();
            let v = e.to_string(&v)?.to_rust();
            headers.push((k, v));
        }
    }
    let body = match arg(a, 3) {
        Value::Undefined | Value::Null => None,
        v => Some(e.to_string(&v)?.to_rust()),
    };
    if body.as_ref().is_some_and(|b| b.len() > MAX_REQUEST_BODY) {
        return Err(e.range_error("Request body too large"));
    }
    let d = dom(e);
    if d.requests.len() >= MAX_PENDING {
        return Err(e.range_error("Too many pending requests"));
    }
    d.next_request += 1;
    let id = d.next_request;
    d.requests.push(NetRequest { id, method, url, headers, body });
    Ok(Value::Num(id as f64))
}

fn p_load_module(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    let url = string(e, a, 0)?;
    dom(e).modules.push(url);
    Ok(Value::Undefined)
}

fn p_cancel_request(e: &mut Engine, _: &Value, a: &[Value]) -> Res {
    if let Value::Num(i) = arg(a, 0) {
        dom(e).requests.retain(|r| r.id != i as u32);
    }
    Ok(Value::Undefined)
}

fn p_dirty(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    dom(e).dirty = true;
    Ok(Value::Undefined)
}

impl Scripts {
    /// Sets up scripting for a parsed page at `url`; `lang` is the user's
    /// language as a BCP 47 tag such as `en-US`.
    pub fn new(doc: Document, url: &str, lang: &str, host: Rc<RefCell<dyn PageHost>>) -> Scripts {
        let seed = host.borrow_mut().now().to_bits() | 1;
        let mut e = Engine::new(Box::new(Bridge { host, seed }));
        e.host_data = Some(Box::new(Dom {
            doc,
            dirty: false,
            timers: Vec::new(),
            next_timer: 0,
            url: String::from(url),
            lang: String::from(lang),
            requests: Vec::new(),
            next_request: 0,
            modules: Vec::new(),
        }));
        let d = e.new_object();
        let fns: [(&str, u32, NativeFn); 24] = [
            ("kind", 1, p_kind),
            ("name", 1, p_name),
            ("parent", 1, p_parent),
            ("children", 1, p_children),
            ("attr", 2, p_attr),
            ("setAttr", 3, p_set_attr),
            ("removeAttr", 2, p_remove_attr),
            ("attrNames", 1, p_attr_names),
            ("text", 1, p_text),
            ("setText", 2, p_set_text),
            ("create", 1, p_create),
            ("createText", 1, p_create_text),
            ("insert", 3, p_insert),
            ("remove", 1, p_remove),
            ("html", 2, p_html),
            ("setHtml", 2, p_set_html),
            ("clone", 2, p_clone),
            ("query", 3, p_query),
            ("matches", 2, p_matches),
            ("value", 1, p_value),
            ("setValue", 2, p_set_value),
            ("timer", 2, p_timer),
            ("clearTimer", 1, p_clear_timer),
            ("url", 0, p_url),
        ];
        for (name, len, f) in fns {
            e.method(d, name, len, f);
        }
        e.method(d, "dirty", 0, p_dirty);
        e.method(d, "lang", 0, p_lang);
        e.method(d, "request", 4, p_request);
        e.method(d, "cancelRequest", 1, p_cancel_request);
        e.method(d, "loadModule", 1, p_load_module);
        let g = e.global;
        e.put(g, "__dom", Value::Obj(d), WC);
        if let Err(err) = e.eval(PRELUDE) {
            let t = e.error_text(&err);
            e.host.console("error", &format!("DOM prelude failed: {t}"));
        }
        let hook = |e: &mut Engine, name: &str| {
            let v = e.get_str(&Value::Obj(g), name).unwrap_or(Value::Undefined);
            let _ = e.delete(g, &name.into());
            e.pin(v)
        };
        let fire = hook(&mut e, "__fire");
        let dispatch = hook(&mut e, "__dispatch");
        let net = hook(&mut e, "__net");
        let mod_add = hook(&mut e, "__modAdd");
        let mod_fail = hook(&mut e, "__modFail");
        let mod_entry = hook(&mut e, "__modEntry");
        let import_map = hook(&mut e, "__importMap");
        let dyn_import = hook(&mut e, "__dynImport");
        e.import_hook = Some(dyn_import);
        // Scripts reach the primitives only through the prelude.
        let _ = e.delete(g, &"__dom".into());
        Scripts {
            engine: e,
            fire,
            dispatch,
            net,
            mod_add,
            mod_fail,
            mod_entry,
            import_map,
            inline_modules: 0,
            running: Vec::new(),
            ready: false,
        }
    }

    /// The URL of the page (its origin is the scripts' origin).
    pub fn url(&self) -> &str {
        self.engine
            .host_data
            .as_ref()
            .and_then(|b| b.downcast_ref::<Dom>())
            .map_or("", |d| d.url.as_str())
    }

    pub fn doc(&self) -> &Document {
        &self.engine.host_data.as_ref().and_then(|b| b.downcast_ref::<Dom>()).expect("page DOM").doc
    }

    pub fn doc_mut(&mut self) -> &mut Document {
        &mut dom(&mut self.engine).doc
    }

    /// Whether scripts changed the tree since the last call.
    pub fn take_dirty(&mut self) -> bool {
        core::mem::take(&mut dom(&mut self.engine).dirty)
    }

    /// The page's scripts in document order: inline source, or the `src`
    /// to fetch. Module scripts and unknown types are left out.
    pub fn sources(&self) -> Vec<ScriptSource> {
        let d = self.doc();
        let mut out = Vec::new();
        for n in d.elements_named("script") {
            let Some(el) = d.element(n) else { continue };
            let ty = el.attr("type").unwrap_or("").trim().to_ascii_lowercase();
            match (ty.as_str(), el.attr("src")) {
                ("module", Some(src)) => {
                    out.push(ScriptSource::ModuleExternal(String::from(src)));
                    continue;
                }
                ("module", None) => {
                    out.push(ScriptSource::Module(d.text_of(n)));
                    continue;
                }
                ("importmap", None) => {
                    out.push(ScriptSource::ImportMap(d.text_of(n)));
                    continue;
                }
                _ => {}
            }
            // Browsers with modules skip the `nomodule` fallbacks.
            if el.attr("nomodule").is_some() {
                continue;
            }
            if !matches!(
                ty.as_str(),
                "" | "text/javascript"
                    | "application/javascript"
                    | "text/ecmascript"
                    | "application/ecmascript"
            ) {
                continue;
            }
            match el.attr("src") {
                Some(src) => out.push(ScriptSource::External(String::from(src))),
                None => out.push(ScriptSource::Inline(d.text_of(n))),
            }
        }
        out
    }

    /// Runs one script's source text. Errors go to the console.
    pub fn run(&mut self, source: &str) {
        if source.len() > MAX_SCRIPT {
            self.engine.host.console("warn", "script too large, not run");
            return;
        }
        if let Err(err) = self.engine.eval(source) {
            self.engine.report(&err);
        }
    }

    /// After the page's scripts ran: the load events.
    pub fn loaded(&mut self) {
        if self.ready {
            return;
        }
        self.ready = true;
        self.event(ROOT, "DOMContentLoaded");
        self.event(ROOT, "load");
    }

    /// Fires an event of `kind` at node `n`; returns whether a listener
    /// cancelled its default action.
    pub fn event(&mut self, n: usize, kind: &str) -> bool {
        let f = self.engine.pinned(self.dispatch);
        self.engine.steps_left = self.engine.limits.steps;
        let r = self.engine.call(&f, &Value::Undefined, &[num(n), s(kind)]);
        let prevented = match r {
            Ok(v) => v.truthy(),
            Err(err) => {
                self.engine.report(&err);
                false
            }
        };
        self.engine.run_jobs();
        prevented
    }

    /// Runs an inline `<script type=module>`.
    pub fn run_module(&mut self, source: &str) {
        self.inline_modules += 1;
        let url = format!("{}#inline-module-{}", self.url(), self.inline_modules);
        self.add_module(&url, Ok(source));
        self.call_hook(self.mod_entry, &[s(&url)]);
    }

    /// Starts a `<script type=module src>`, by absolute URL; its source
    /// comes later through [`Scripts::module_loaded`].
    pub fn run_module_url(&mut self, url: &str) {
        self.call_hook(self.mod_entry, &[s(url)]);
    }

    /// A `<script type=importmap>`.
    pub fn import_map(&mut self, json: &str) {
        self.call_hook(self.import_map, &[s(json)]);
    }

    /// Module URLs the page's modules need, for the browser to fetch and
    /// give to [`Scripts::module_loaded`].
    pub fn take_module_requests(&mut self) -> Vec<String> {
        let mut list = core::mem::take(&mut dom(&mut self.engine).modules);
        list.dedup();
        list
    }

    /// The source of module `url`, or why there is none.
    pub fn module_loaded(&mut self, url: &str, source: Result<&str, &str>) {
        self.add_module(url, source);
    }

    fn add_module(&mut self, url: &str, source: Result<&str, &str>) {
        let source = match source {
            Ok(t) if t.len() > MAX_SCRIPT => Err("module too large"),
            other => other,
        };
        let compiled = match source {
            Ok(t) => {
                self.engine.steps_left = self.engine.limits.steps;
                self.engine.compile_module(t)
            }
            Err(why) => {
                self.call_hook(self.mod_fail, &[s(url), s(why)]);
                return;
            }
        };
        match compiled {
            Ok((f, info)) => {
                let e = &mut self.engine;
                let strs = |e: &mut Engine, l: &[JsStr]| {
                    let items = l.iter().map(|x| Value::Str(x.clone())).collect();
                    Value::Obj(e.new_array(items))
                };
                let o = e.new_object();
                let v = strs(e, &info.requests);
                e.put(o, "requests", v, WC);
                let v = strs(e, &info.local_exports);
                e.put(o, "local", v, WC);
                let v = strs(e, &info.star_exports);
                e.put(o, "stars", v, WC);
                let pairs: Vec<Value> =
                    info.imports.iter().map(|(a, b)| strs(e, &[a.clone(), b.clone()])).collect();
                let v = Value::Obj(e.new_array(pairs));
                e.put(o, "imports", v, WC);
                let triples: Vec<Value> = info
                    .indirect_exports
                    .iter()
                    .map(|(a, b, c)| strs(e, &[a.clone(), b.clone(), c.clone()]))
                    .collect();
                let v = Value::Obj(e.new_array(triples));
                e.put(o, "indirect", v, WC);
                self.call_hook(self.mod_add, &[s(url), f, Value::Obj(o)]);
            }
            Err(err) => self.call_hook(self.mod_fail, &[s(url), err]),
        }
    }

    fn call_hook(&mut self, hook: usize, args: &[Value]) {
        let f = self.engine.pinned(hook);
        self.engine.steps_left = self.engine.limits.steps;
        if let Err(err) = self.engine.call(&f, &Value::Undefined, args) {
            self.engine.report(&err);
        }
        self.engine.run_jobs();
    }

    /// The requests scripts made since the last call, for the browser to
    /// run; each needs an answer through [`Scripts::respond`].
    pub fn take_requests(&mut self) -> Vec<NetRequest> {
        let list = core::mem::take(&mut dom(&mut self.engine).requests);
        self.running.extend(list.iter().map(|r| r.id));
        list
    }

    /// Whether requests are waiting to be taken.
    pub fn has_requests(&self) -> bool {
        self.engine
            .host_data
            .as_ref()
            .and_then(|b| b.downcast_ref::<Dom>())
            .is_some_and(|d| !d.requests.is_empty() || !d.modules.is_empty())
    }

    /// Answers request `id` and runs what the page does with the answer.
    pub fn respond(&mut self, id: u32, response: NetResponse) {
        let Some(i) = self.running.iter().position(|&r| r == id) else { return };
        self.running.swap_remove(i);
        let args = match response {
            NetResponse::Done { status, url, headers, text } => {
                let mut flat = Vec::with_capacity(headers.len() * 2);
                for (k, v) in &headers {
                    flat.push(s(k));
                    flat.push(s(v));
                }
                let flat = self.engine.new_array(flat);
                [
                    Value::Num(id as f64),
                    Value::Null,
                    Value::Num(status as f64),
                    s(&url),
                    Value::Obj(flat),
                    s(&text),
                ]
            }
            NetResponse::Failed(why) => {
                let flat = self.engine.new_array(Vec::new());
                [Value::Num(id as f64), s(&why), Value::Num(0.0), s(""), Value::Obj(flat), s("")]
            }
        };
        let f = self.engine.pinned(self.net);
        self.engine.steps_left = self.engine.limits.steps;
        if let Err(err) = self.engine.call(&f, &Value::Undefined, &args) {
            self.engine.report(&err);
        }
        self.engine.run_jobs();
    }

    /// When the next timer is due (milliseconds since the epoch).
    pub fn next_timer(&self) -> Option<f64> {
        let d = self.engine.host_data.as_ref().and_then(|b| b.downcast_ref::<Dom>())?;
        d.timers.iter().map(|t| t.due).reduce(f64::min)
    }

    /// Runs the timers that are due (at most `limit` of them).
    pub fn run_timers(&mut self, limit: usize) {
        for _ in 0..limit {
            let now = self.engine.host.now();
            let d = dom(&mut self.engine);
            let Some(i) = d
                .timers
                .iter()
                .enumerate()
                .filter(|(_, t)| t.due <= now)
                .min_by(|a, b| a.1.due.total_cmp(&b.1.due))
                .map(|(i, _)| i)
            else {
                break;
            };
            let t = d.timers.swap_remove(i);
            let f = self.engine.pinned(self.fire);
            self.engine.steps_left = self.engine.limits.steps;
            if let Err(err) = self.engine.call(&f, &Value::Undefined, &[Value::Num(t.id as f64)]) {
                self.engine.report(&err);
            }
            self.engine.run_jobs();
        }
    }
}

/// A `<script>` of a page.
#[derive(Debug, PartialEq)]
pub enum ScriptSource {
    Inline(String),
    External(String),
    /// `<script type=module>` with its source.
    Module(String),
    /// `<script type=module src>`.
    ModuleExternal(String),
    /// `<script type=importmap>`.
    ImportMap(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    struct TestHost {
        log: Vec<String>,
        now: f64,
    }

    impl PageHost for TestHost {
        fn now(&mut self) -> f64 {
            self.now
        }
        fn console(&mut self, level: &str, text: &str) {
            self.log.push(if level == "log" {
                text.to_string()
            } else {
                format!("{level}: {text}")
            });
        }
    }

    fn page(src: &str) -> (Scripts, Rc<RefCell<TestHost>>) {
        let host = Rc::new(RefCell::new(TestHost { log: Vec::new(), now: 1000.0 }));
        let mut s = Scripts::new(
            html::parse(src),
            "https://example.org/dir/page.html?q=1#top",
            "en-US",
            host.clone(),
        );
        for src in s.sources() {
            if let ScriptSource::Inline(t) = src {
                s.run(&t);
            }
        }
        s.loaded();
        (s, host)
    }

    fn log(h: &Rc<RefCell<TestHost>>) -> String {
        h.borrow().log.join("\n")
    }

    #[test]
    fn scripts_build_the_page() {
        let (mut s, h) = page(
            "<html><head><title>T</title></head><body><ul id=menu></ul><p class='x y'>old</p>
             <script>
               const ul = document.getElementById('menu');
               for (const name of ['Home', 'News']) {
                 const li = document.createElement('li');
                 li.textContent = name;
                 li.className = 'item';
                 ul.appendChild(li);
               }
               document.querySelector('p.y').innerHTML = 'new <b>bold</b>';
               console.log(document.title, ul.children.length, document.querySelectorAll('.item').length, ul.firstElementChild.textContent);
               document.title = 'Changed';
             </script></body></html>",
        );
        assert_eq!(log(&h), "T 2 2 Home");
        assert!(s.take_dirty());
        let d = s.doc();
        assert_eq!(d.title(), "Changed");
        let ul = d
            .descendants(ROOT)
            .into_iter()
            .find(|&n| d.element(n).is_some_and(|e| e.id() == Some("menu")))
            .unwrap();
        assert_eq!(d.text_of(ul), "HomeNews");
        let p = d.elements_named("p")[0];
        let mut out = String::new();
        inner(d, p, &mut out);
        assert_eq!(out, "new <b>bold</b>");
    }

    #[test]
    fn fetch_and_xhr() {
        let (mut s, h) = page(
            "<script>
               fetch('/api/items?x=1', { method: 'POST', headers: { 'X-Test': 'yes' }, body: JSON.stringify({ a: 1 }) })
                 .then(r => { console.log('fetch', r.status, r.ok, r.headers.get('Content-Type'), r.url); return r.json(); })
                 .then(j => console.log('json', j.items.join('+')));
               fetch('https://other.example/x').catch(e => console.log('refused', e.name, e.message));
               const c = new AbortController();
               fetch('/slow', { signal: c.signal }).catch(e => console.log('aborted', e.name));
               c.abort();
               const x = new XMLHttpRequest();
               x.onreadystatechange = () => { if (x.readyState === 4) console.log('xhr', x.status, x.responseText, x.getResponseHeader('x-a')); };
               x.open('GET', 'data.txt');
               x.send();
               console.log(new TextDecoder().decode(new TextEncoder().encode('caffè €')), new Headers([['B', '1'], ['a', '2']]).has('b'));
             </script>",
        );
        let reqs = s.take_requests();
        assert_eq!(reqs.len(), 3, "{reqs:?}");
        assert_eq!(reqs[0].method, "POST");
        assert_eq!(reqs[0].url, "https://example.org/api/items?x=1");
        assert_eq!(reqs[0].body.as_deref(), Some("{\"a\":1}"));
        assert!(reqs[0].headers.contains(&(String::from("x-test"), String::from("yes"))));
        assert!(
            reqs[0].headers.iter().any(|(k, v)| k == "content-type" && v.starts_with("text/plain"))
        );
        assert_eq!(reqs[1].url, "https://other.example/x");
        assert_eq!(reqs[2].url, "https://example.org/dir/data.txt");
        let json = NetResponse::Done {
            status: 200,
            url: String::from("https://example.org/api/items?x=1"),
            headers: alloc::vec![(String::from("content-type"), String::from("application/json"))],
            text: String::from("{\"items\":[1,2]}"),
        };
        s.respond(reqs[0].id, json);
        s.respond(
            reqs[1].id,
            NetResponse::Failed(String::from("cross-origin request not allowed")),
        );
        let txt = NetResponse::Done {
            status: 404,
            url: reqs[2].url.clone(),
            headers: alloc::vec![(String::from("x-a"), String::from("b"))],
            text: String::from("nope"),
        };
        s.respond(reqs[2].id, txt);
        // An answer for an unknown or repeated id is ignored.
        s.respond(reqs[2].id, NetResponse::Failed(String::from("again")));
        assert!(!s.has_requests());
        assert_eq!(
            log(&h),
            "caffè € true\naborted AbortError\nfetch 200 true application/json https://example.org/api/items?x=1\njson 1+2\nrefused TypeError Failed to fetch: cross-origin request not allowed\nxhr 404 nope b"
        );
    }

    /// Runs a page's scripts the way the browser does, serving module
    /// fetches from `files` (by absolute URL).
    fn page_with_modules(src: &str, files: &[(&str, &str)]) -> (Scripts, Rc<RefCell<TestHost>>) {
        let host = Rc::new(RefCell::new(TestHost { log: Vec::new(), now: 1000.0 }));
        let mut s = Scripts::new(
            html::parse(src),
            "https://example.org/app/index.html",
            "en-US",
            host.clone(),
        );
        for src in s.sources() {
            match src {
                ScriptSource::Inline(t) => s.run(&t),
                ScriptSource::Module(t) => s.run_module(&t),
                ScriptSource::ModuleExternal(u) => {
                    s.run_module_url(&format!("https://example.org/app/{u}"))
                }
                ScriptSource::ImportMap(t) => s.import_map(&t),
                ScriptSource::External(_) => {}
            }
        }
        let mut rounds = 0;
        while s.has_requests() && rounds < 50 {
            rounds += 1;
            for url in s.take_module_requests() {
                match files.iter().find(|(u, _)| *u == url) {
                    Some((_, text)) => s.module_loaded(&url, Ok(text)),
                    None => s.module_loaded(&url, Err("404")),
                }
            }
        }
        s.loaded();
        (s, host)
    }

    #[test]
    fn modules() {
        let (_s, h) = page_with_modules(
            "<script type=importmap>{\"imports\": {\"lib\": \"/app/lib/index.js\", \"lib/\": \"/app/lib/\"}}</script>
             <script nomodule>console.log('fallback must not run')</script>
             <script type=module src=main.js></script>
             <script type=module>
               import { counter, bump } from 'lib';
               import * as util from 'lib/util.js';
               console.log('inline', counter, util.twice(4), typeof import.meta.url);
               bump();
               console.log('live', counter);
               const later = await import('./later.js');
               console.log('dynamic', later.default, later.cycleOk);
               try { counter = 5; } catch (e) { console.log(e.constructor.name); }
             </script>",
            &[
                (
                    "https://example.org/app/main.js",
                    "import def, { counter as c } from './lib/index.js'; console.log('main', def(), c, this === undefined);",
                ),
                (
                    "https://example.org/app/lib/index.js",
                    "export let counter = 1; export function bump() { counter++; } export default function () { return 'def'; } export * from './util.js';",
                ),
                ("https://example.org/app/lib/util.js", "export const twice = x => x * 2;"),
                (
                    "https://example.org/app/later.js",
                    "import { a } from './cyc.js'; export default 'later ' + a(); export const cycleOk = true;",
                ),
                ("https://example.org/app/cyc.js", "import { b } from './cyc2.js'; export function a() { return 'a' + b(); }"),
                ("https://example.org/app/cyc2.js", "import { a } from './cyc.js'; export function b() { return typeof a; }"),
            ],
        );
        assert_eq!(
            log(&h),
            "main def 1 true\ninline 1 8 string\nlive 2\ndynamic later afunction true\nTypeError"
        );
    }

    #[test]
    fn classic_scripts_import_modules() {
        let (_s, h) = page_with_modules(
            "<script>import('./m.js').then(m => console.log('classic', m.twice(2), Object.keys(m).join(), Object.prototype.toString.call(m)));</script>",
            &[(
                "https://example.org/app/m.js",
                "export const twice = x => x * 2; export default 1;",
            )],
        );
        assert_eq!(log(&h), "classic 4 default,twice [object Module]");
    }

    #[test]
    fn module_errors() {
        let (_s, h) = page_with_modules(
            "<script type=module>import { nope } from './a.js'; console.log('not run');</script>
             <script type=module>import x from './missing.js';</script>
             <script type=module>import x from 'bare';</script>
             <script type=module>console.log('still runs');</script>",
            &[("https://example.org/app/a.js", "export const yes = 1;")],
        );
        let l = log(&h);
        assert!(l.contains("does not provide an export named 'nope'"), "{l}");
        assert!(l.contains("404"), "{l}");
        assert!(l.contains("Failed to resolve module specifier \"bare\""), "{l}");
        assert!(l.contains("still runs"), "{l}");
        assert!(!l.contains("not run"), "{l}");
    }

    #[test]
    fn events_bubble_and_cancel() {
        let (mut s, h) = page(
            "<body><div id=box><a id=link href=/x>go</a></div>
             <script>
               document.addEventListener('DOMContentLoaded', () => console.log('ready', document.readyState));
               window.onload = () => console.log('load');
               const a = document.getElementById('link');
               document.getElementById('box').addEventListener('click', e => console.log('box saw', e.target.id));
               a.addEventListener('click', e => { console.log('link'); e.preventDefault(); });
             </script></body>",
        );
        assert_eq!(log(&h), "ready interactive\nload");
        let d = s.doc();
        let a = d.elements_named("a")[0];
        assert!(s.event(a, "click"));
        assert_eq!(log(&h), "ready interactive\nload\nlink\nbox saw link");
    }

    #[test]
    fn timers_and_promises() {
        let (mut s, h) = page(
            "<script>
               setTimeout(() => console.log('t2'), 20);
               setTimeout(() => console.log('t1'), 10);
               const iv = setInterval(() => { console.log('tick'); if (++n === 2) clearInterval(iv); }, 5);
               let n = 0;
               Promise.resolve().then(() => console.log('micro'));
               requestAnimationFrame(() => console.log('frame'));
             </script>",
        );
        assert_eq!(log(&h), "micro");
        for t in [1006.0, 1011.0, 1017.0, 1021.0, 1030.0] {
            h.borrow_mut().now = t;
            s.run_timers(10);
        }
        assert_eq!(log(&h), "micro\ntick\nt1\ntick\nframe\nt2");
        assert_eq!(s.next_timer(), None);
    }

    #[test]
    fn dom_details() {
        let (_s, h) = page(
            "<div id=a data-user-id=7 style='color: red'><span>1</span><span>2</span></div>
             <script>
               const a = document.getElementById('a');
               a.classList.add('on'); a.classList.toggle('x'); a.classList.remove('x');
               a.style.backgroundColor = 'blue';
               console.log(a.className, a.dataset.userId, a.getAttribute('style'));
               const f = document.createDocumentFragment();
               f.append('t', document.createElement('i'));
               a.append(f);
               console.log(a.childNodes.length, a.lastChild.tagName, a.querySelector('span') !== null);
               a.firstChild.remove();
               console.log(a.outerHTML);
               const u = new URL('../img/x.png?a=1', location.href);
               console.log(u.href, location.pathname, new URLSearchParams('a=1&b=x+y').get('b'));
               localStorage.setItem('k', 1); console.log(localStorage.getItem('k'), btoa('Ciao'), atob('Q2lhbw=='));
               try { a.appendChild(a) } catch (e) { console.log('loop refused') }
             </script>",
        );
        assert_eq!(
            log(&h),
            "on 7 color: red; background-color: blue\n4 I true\n\
             <div id=\"a\" data-user-id=\"7\" style=\"color: red; background-color: blue\" class=\"on\"><span>2</span>t<i></i></div>\n\
             https://example.org/img/x.png?a=1 /dir/page.html x y\n1 Q2lhbw== Ciao\nloop refused"
        );
    }

    #[test]
    fn errors_reach_the_console() {
        let (_s, h) = page("<script>nope()</script><script>console.log('next runs')</script>");
        let l = log(&h);
        assert!(l.starts_with("error: Uncaught ReferenceError: nope is not defined"), "{l}");
        assert!(l.ends_with("next runs"), "{l}");
    }
}

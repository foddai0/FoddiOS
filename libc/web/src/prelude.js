// The DOM that page scripts see, built on the native primitives of
// script.rs (`__dom`). Written for FoddiOS from the WHATWG DOM and HTML
// standards; a practical subset, not a complete implementation.
(function (D, G) {
  'use strict';
  const NODE = Symbol('node');
  const wrappers = new Map();
  const listeners = new Map();

  // ---- events ----

  class Event {
    constructor(type, init) {
      init = init || {};
      this.type = String(type);
      this.bubbles = !!init.bubbles;
      this.cancelable = !!init.cancelable;
      this.composed = !!init.composed;
      this.defaultPrevented = false;
      this.target = null;
      this.currentTarget = null;
      this.eventPhase = 0;
      this.timeStamp = Date.now();
      this.isTrusted = false;
      this._stop = false;
      this._stopNow = false;
    }
    preventDefault() { if (this.cancelable) this.defaultPrevented = true; }
    stopPropagation() { this._stop = true; }
    stopImmediatePropagation() { this._stop = true; this._stopNow = true; }
    composedPath() { return this._path ? this._path.slice() : []; }
  }
  Event.NONE = 0; Event.CAPTURING_PHASE = 1; Event.AT_TARGET = 2; Event.BUBBLING_PHASE = 3;
  class CustomEvent extends Event {
    constructor(type, init) { super(type, init); this.detail = init && 'detail' in init ? init.detail : null; }
  }
  class UIEvent extends Event {}
  class MouseEvent extends UIEvent {
    constructor(type, init) {
      super(type, init);
      init = init || {};
      this.button = init.button || 0;
      this.clientX = init.clientX || 0; this.clientY = init.clientY || 0;
      this.ctrlKey = !!init.ctrlKey; this.shiftKey = !!init.shiftKey; this.altKey = !!init.altKey; this.metaKey = !!init.metaKey;
    }
  }
  class KeyboardEvent extends UIEvent {
    constructor(type, init) { super(type, init); init = init || {}; this.key = init.key || ''; this.code = init.code || ''; }
  }
  class InputEvent extends UIEvent {}
  class FocusEvent extends UIEvent {}

  class EventTarget {
    addEventListener(type, fn, opts) {
      if (!fn) return;
      const capture = typeof opts === 'boolean' ? opts : !!(opts && opts.capture);
      const once = !!(opts && typeof opts === 'object' && opts.once);
      let m = listeners.get(this);
      if (!m) { m = new Map(); listeners.set(this, m); }
      let list = m.get(type);
      if (!list) { list = []; m.set(type, list); }
      if (list.some(l => l.fn === fn && l.capture === capture)) return;
      list.push({ fn, capture, once });
    }
    removeEventListener(type, fn, opts) {
      const capture = typeof opts === 'boolean' ? opts : !!(opts && opts.capture);
      const m = listeners.get(this);
      const list = m && m.get(type);
      if (!list) return;
      const i = list.findIndex(l => l.fn === fn && l.capture === capture);
      if (i >= 0) list.splice(i, 1);
    }
    dispatchEvent(ev) {
      ev.target = this;
      const path = [];
      for (let t = this; t; t = parentTarget(t)) path.push(t);
      ev._path = path;
      for (let i = path.length - 1; i > 0 && !ev._stop; i--) invoke(path[i], ev, 1);
      if (!ev._stop) invoke(this, ev, 2);
      if (ev.bubbles) for (let i = 1; i < path.length && !ev._stop; i++) invoke(path[i], ev, 3);
      ev.currentTarget = null;
      ev.eventPhase = 0;
      return !ev.defaultPrevented;
    }
  }

  function parentTarget(t) {
    if (t === G) return null;
    if (t === document) return G;
    if (t instanceof Node) return t.parentNode || null;
    return null;
  }

  function invoke(t, ev, phase) {
    const m = listeners.get(t);
    ev.currentTarget = t;
    ev.eventPhase = phase;
    const handlerName = 'on' + ev.type;
    if (phase !== 1 && typeof t[handlerName] === 'function' && (typeof t._ownHandler !== 'function' || t._ownHandler(handlerName))) {
      call(t[handlerName], t, ev);
    }
    const list = m && m.get(ev.type);
    if (!list) return;
    for (const l of list.slice()) {
      if (phase === 1 && !l.capture) continue;
      if (phase === 3 && l.capture) continue;
      if (l.once) t.removeEventListener(ev.type, l.fn, l.capture);
      if (typeof l.fn === 'function') call(l.fn, t, ev);
      else if (l.fn && typeof l.fn.handleEvent === 'function') call(l.fn.handleEvent, l.fn, ev);
      if (ev._stopNow) break;
    }
  }

  function call(fn, self, ev) {
    try {
      if (fn.call(self, ev) === false) ev.preventDefault();
    } catch (e) {
      console.error('Uncaught', e && e.stack ? e.stack : e);
    }
  }

  // ---- nodes ----

  function wrap(n) {
    if (n === null || n === undefined || n < 0) return null;
    let w = wrappers.get(n);
    if (w) return w;
    const kind = D.kind(n);
    if (kind === 9) return document;
    if (kind === 3) w = Object.create(Text.prototype);
    else {
      const name = D.name(n);
      const C = name === '#document-fragment' ? DocumentFragment : (elementClasses[name] || HTMLElement);
      w = Object.create(C.prototype);
    }
    w[NODE] = n;
    wrappers.set(n, w);
    return w;
  }

  function id(node) {
    if (!(node instanceof Node)) throw new TypeError("parameter is not of type 'Node'");
    return node[NODE];
  }

  function nodeList(ids) {
    const list = ids.map(wrap);
    list.item = i => list[i] || null;
    return list;
  }

  /** Nodes given to append/prepend/before/after: strings become text. */
  function toNodes(args) {
    return args.map(a => (a instanceof Node ? a : document.createTextNode(String(a))));
  }

  function insert(parent, child, before) {
    if (child instanceof DocumentFragment) {
      for (const c of child.childNodes) insert(parent, c, before);
      return child;
    }
    D.insert(id(parent), id(child), before ? id(before) : -1);
    return child;
  }

  class Node extends EventTarget {
    get nodeType() { return D.kind(this[NODE]); }
    get nodeName() { const n = D.name(this[NODE]); return n[0] === '#' ? n : n.toUpperCase(); }
    get parentNode() { const p = D.parent(this[NODE]); return p < 0 ? null : wrap(p); }
    get parentElement() { const p = this.parentNode; return p instanceof Element ? p : null; }
    get childNodes() { return nodeList(D.children(this[NODE])); }
    get firstChild() { const c = D.children(this[NODE]); return c.length ? wrap(c[0]) : null; }
    get lastChild() { const c = D.children(this[NODE]); return c.length ? wrap(c[c.length - 1]) : null; }
    get nextSibling() { return sibling(this, 1); }
    get previousSibling() { return sibling(this, -1); }
    get ownerDocument() { return document; }
    get isConnected() { for (let n = this; n; n = n.parentNode) if (n === document) return true; return false; }
    get textContent() { return D.text(this[NODE]); }
    set textContent(v) { D.setText(this[NODE], v === null || v === undefined ? '' : String(v)); }
    get nodeValue() { return this.nodeType === 3 ? D.text(this[NODE]) : null; }
    set nodeValue(v) { if (this.nodeType === 3) D.setText(this[NODE], String(v)); }
    hasChildNodes() { return D.children(this[NODE]).length > 0; }
    appendChild(c) { return insert(this, c, null); }
    insertBefore(c, ref) { return insert(this, c, ref); }
    removeChild(c) {
      if (c.parentNode !== this) throw new TypeError('NotFoundError: the node to be removed is not a child of this node');
      D.remove(id(c));
      return c;
    }
    replaceChild(n, old) { insert(this, n, old); return this.removeChild(old); }
    contains(o) { for (let n = o; n; n = n.parentNode) if (n === this) return true; return false; }
    cloneNode(deep) { return wrap(D.clone(this[NODE], !!deep)); }
    isSameNode(o) { return o === this; }
    isEqualNode(o) { return o instanceof Node && D.html(this[NODE], true) === D.html(o[NODE], true); }
    getRootNode() { let n = this; while (n.parentNode) n = n.parentNode; return n; }
    normalize() {}
    _ownHandler(name) { return Object.prototype.hasOwnProperty.call(this, name); }
  }
  for (const [k, v] of Object.entries({ ELEMENT_NODE: 1, TEXT_NODE: 3, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 })) {
    Node[k] = v; Node.prototype[k] = v;
  }

  function sibling(node, dir) {
    const p = D.parent(node[NODE]);
    if (p < 0) return null;
    const c = D.children(p);
    const i = c.indexOf(node[NODE]);
    return i + dir >= 0 && i + dir < c.length ? wrap(c[i + dir]) : null;
  }

  function elementSibling(node, dir) {
    let n = sibling(node, dir);
    while (n && !(n instanceof Element)) n = sibling(n, dir);
    return n;
  }

  const ChildNodeMixin = {
    remove() { if (D.parent(this[NODE]) >= 0) D.remove(this[NODE]); },
    before(...nodes) { const p = this.parentNode; if (p) for (const n of toNodes(nodes)) insert(p, n, this); },
    after(...nodes) { const p = this.parentNode; if (!p) return; const next = this.nextSibling; for (const n of toNodes(nodes)) insert(p, n, next); },
    replaceWith(...nodes) { const p = this.parentNode; if (!p) return; const next = this.nextSibling; this.remove(); for (const n of toNodes(nodes)) insert(p, n, next); },
  };

  const ParentNodeMixin = {
    get children() { return nodeList(D.children(this[NODE]).filter(c => D.kind(c) === 1)); },
    get childElementCount() { return this.children.length; },
    get firstElementChild() { return this.children[0] || null; },
    get lastElementChild() { const c = this.children; return c[c.length - 1] || null; },
    append(...nodes) { for (const n of toNodes(nodes)) insert(this, n, null); },
    prepend(...nodes) { const first = this.firstChild; for (const n of toNodes(nodes)) insert(this, n, first); },
    replaceChildren(...nodes) { D.setText(this[NODE], ''); this.append(...nodes); },
    querySelector(s) { return wrap(D.query(this[NODE], String(s), false)); },
    querySelectorAll(s) { return nodeList(D.query(this[NODE], String(s), true)); },
    getElementsByTagName(t) { return nodeList(D.query(this[NODE], t === '*' ? '*' : String(t).toLowerCase(), true)); },
    getElementsByClassName(c) { const sel = String(c).trim().split(/\s+/).filter(Boolean).map(x => '.' + x).join(''); return sel ? nodeList(D.query(this[NODE], sel, true)) : nodeList([]); },
  };

  function mixin(C, M) {
    for (const k of Object.getOwnPropertyNames(M)) Object.defineProperty(C.prototype, k, Object.getOwnPropertyDescriptor(M, k));
  }

  class CharacterData extends Node {
    get data() { return D.text(this[NODE]); }
    set data(v) { D.setText(this[NODE], String(v)); }
    get length() { return this.data.length; }
  }
  mixin(CharacterData, ChildNodeMixin);
  class Text extends CharacterData {
    constructor(t) { super(); const n = D.createText(t === undefined ? '' : String(t)); this[NODE] = n; wrappers.set(n, this); }
    get wholeText() { return this.data; }
  }
  class Comment extends CharacterData {}

  // ---- elements ----

  function camelToKebab(s) { return s.replace(/[A-Z]/g, c => '-' + c.toLowerCase()); }
  function kebabToCamel(s) { return s.replace(/-([a-z])/g, (_, c) => c.toUpperCase()); }

  function parseStyle(text) {
    const out = [];
    for (const part of (text || '').split(';')) {
      const i = part.indexOf(':');
      if (i > 0) out.push([part.slice(0, i).trim().toLowerCase(), part.slice(i + 1).trim()]);
    }
    return out;
  }

  function styleObject(el) {
    const target = {
      getPropertyValue(p) { const e = parseStyle(el.getAttribute('style')).find(x => x[0] === p); return e ? e[1] : ''; },
      setProperty(p, v) {
        const list = parseStyle(el.getAttribute('style')).filter(x => x[0] !== p);
        if (v !== null && v !== undefined && v !== '') list.push([p, String(v)]);
        el.setAttribute('style', list.map(x => x[0] + ': ' + x[1]).join('; '));
      },
      removeProperty(p) { const v = this.getPropertyValue(p); this.setProperty(p, ''); return v; },
      get cssText() { return el.getAttribute('style') || ''; },
      set cssText(v) { el.setAttribute('style', String(v)); },
    };
    return new Proxy(target, {
      get(t, k) {
        if (typeof k !== 'string' || k in t) return t[k];
        return t.getPropertyValue(camelToKebab(k));
      },
      set(t, k, v) {
        if (typeof k !== 'string') return false;
        if (k === 'cssText') { t.cssText = v; return true; }
        t.setProperty(k.startsWith('--') ? k : camelToKebab(k), v);
        return true;
      },
    });
  }

  class DOMTokenList {
    constructor(el, attr) { this._el = el; this._attr = attr; }
    _get() { return (this._el.getAttribute(this._attr) || '').split(/\s+/).filter(Boolean); }
    _set(list) { this._el.setAttribute(this._attr, list.join(' ')); }
    get length() { return this._get().length; }
    get value() { return this._el.getAttribute(this._attr) || ''; }
    item(i) { return this._get()[i] || null; }
    contains(t) { return this._get().includes(String(t)); }
    add(...ts) { const l = this._get(); for (const t of ts) if (!l.includes(String(t))) l.push(String(t)); this._set(l); }
    remove(...ts) { this._set(this._get().filter(x => !ts.map(String).includes(x))); }
    toggle(t, force) {
      const has = this.contains(t);
      const want = force === undefined ? !has : !!force;
      if (want && !has) this.add(t); else if (!want && has) this.remove(t);
      return want;
    }
    replace(a, b) { const l = this._get(); const i = l.indexOf(a); if (i < 0) return false; l[i] = b; this._set(l); return true; }
    forEach(f, self) { this._get().forEach(f, self); }
    toString() { return this.value; }
    [Symbol.iterator]() { return this._get()[Symbol.iterator](); }
  }

  function datasetObject(el) {
    return new Proxy({}, {
      get(_, k) { if (typeof k !== 'string') return undefined; const v = el.getAttribute('data-' + camelToKebab(k)); return v === null ? undefined : v; },
      set(_, k, v) { el.setAttribute('data-' + camelToKebab(String(k)), String(v)); return true; },
      has(_, k) { return el.hasAttribute('data-' + camelToKebab(String(k))); },
      deleteProperty(_, k) { el.removeAttribute('data-' + camelToKebab(String(k))); return true; },
      ownKeys() { return D.attrNames(el[NODE]).filter(n => n.startsWith('data-')).map(n => kebabToCamel(n.slice(5))); },
      getOwnPropertyDescriptor(_, k) { const v = el.getAttribute('data-' + camelToKebab(String(k))); return v === null ? undefined : { value: v, enumerable: true, configurable: true, writable: true }; },
    });
  }

  const extra = new WeakMap();
  function extraOf(el) { let x = extra.get(el); if (!x) { x = {}; extra.set(el, x); } return x; }

  class Element extends Node {
    get tagName() { return D.name(this[NODE]).toUpperCase(); }
    get localName() { return D.name(this[NODE]); }
    get namespaceURI() { return 'http://www.w3.org/1999/xhtml'; }
    get id() { return this.getAttribute('id') || ''; }
    set id(v) { this.setAttribute('id', v); }
    get className() { return this.getAttribute('class') || ''; }
    set className(v) { this.setAttribute('class', v); }
    get classList() { const x = extraOf(this); return x.classList || (x.classList = new DOMTokenList(this, 'class')); }
    get style() { const x = extraOf(this); return x.style || (x.style = styleObject(this)); }
    set style(v) { this.setAttribute('style', String(v)); }
    get dataset() { const x = extraOf(this); return x.dataset || (x.dataset = datasetObject(this)); }
    get attributes() {
      const names = D.attrNames(this[NODE]);
      const list = names.map(n => ({ name: n, localName: n, value: D.attr(this[NODE], n) }));
      list.getNamedItem = n => list.find(a => a.name === String(n).toLowerCase()) || null;
      list.item = i => list[i] || null;
      return list;
    }
    getAttribute(n) { return D.attr(this[NODE], String(n)); }
    getAttributeNames() { return D.attrNames(this[NODE]); }
    setAttribute(n, v) { D.setAttr(this[NODE], String(n), String(v)); }
    hasAttribute(n) { return D.attr(this[NODE], String(n)) !== null; }
    hasAttributes() { return D.attrNames(this[NODE]).length > 0; }
    removeAttribute(n) { D.removeAttr(this[NODE], String(n)); }
    toggleAttribute(n, force) {
      const has = this.hasAttribute(n);
      const want = force === undefined ? !has : !!force;
      if (want && !has) this.setAttribute(n, ''); else if (!want && has) this.removeAttribute(n);
      return want;
    }
    get innerHTML() { return D.html(this[NODE], false); }
    set innerHTML(v) { D.setHtml(this[NODE], v === null || v === undefined ? '' : String(v)); }
    get outerHTML() { return D.html(this[NODE], true); }
    set outerHTML(v) {
      const p = this.parentNode;
      if (!p) return;
      const t = document.createElement('template');
      t.innerHTML = String(v);
      for (const c of t.childNodes) insert(p, c, this);
      this.remove();
    }
    get innerText() { return this.textContent; }
    set innerText(v) { this.textContent = v; }
    get outerText() { return this.textContent; }
    get nextElementSibling() { return elementSibling(this, 1); }
    get previousElementSibling() { return elementSibling(this, -1); }
    insertAdjacentHTML(where, html) {
      const t = document.createElement('template');
      t.innerHTML = String(html);
      this._adjacent(where, t.childNodes);
    }
    insertAdjacentElement(where, el) { this._adjacent(where, [el]); return el; }
    insertAdjacentText(where, text) { this._adjacent(where, [document.createTextNode(String(text))]); }
    _adjacent(where, nodes) {
      switch (String(where).toLowerCase()) {
        case 'beforebegin': if (this.parentNode) for (const n of nodes) insert(this.parentNode, n, this); break;
        case 'afterbegin': { const f = this.firstChild; for (const n of nodes) insert(this, n, f); break; }
        case 'beforeend': for (const n of nodes) insert(this, n, null); break;
        case 'afterend': if (this.parentNode) { const nx = this.nextSibling; for (const n of nodes) insert(this.parentNode, n, nx); } break;
        default: throw new SyntaxError("The value provided ('" + where + "') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.");
      }
    }
    matches(s) { return D.matches(this[NODE], String(s)); }
    closest(s) { for (let n = this; n instanceof Element; n = n.parentNode) if (n.matches(s)) return n; return null; }
    getBoundingClientRect() { return { x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 }; }
    getClientRects() { return []; }
    get offsetWidth() { return 0; } get offsetHeight() { return 0; } get offsetTop() { return 0; } get offsetLeft() { return 0; }
    get clientWidth() { return 0; } get clientHeight() { return 0; } get scrollWidth() { return 0; } get scrollHeight() { return 0; }
    get offsetParent() { return null; }
    scrollIntoView() {} scrollTo() {} scroll() {}
    get scrollTop() { return 0; } set scrollTop(v) {}
    get scrollLeft() { return 0; } set scrollLeft(v) {}
    focus() { document._active = this; } blur() { if (document._active === this) document._active = null; }
    click() { this.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true })); }
    attachShadow() { throw new TypeError('NotSupportedError: shadow DOM is not supported'); }
  }
  mixin(Element, ChildNodeMixin);
  mixin(Element, ParentNodeMixin);

  function reflect(C, prop, attr, kind) {
    attr = attr || prop.toLowerCase();
    Object.defineProperty(C.prototype, prop, {
      configurable: true,
      get() {
        const v = this.getAttribute(attr);
        if (kind === 'bool') return v !== null;
        if (kind === 'num') { const n = parseInt(v, 10); return isNaN(n) ? 0 : n; }
        if (kind === 'url' && v !== null) { try { return new URL(v, document.baseURI).href; } catch (e) { return v; } }
        return v === null ? '' : v;
      },
      set(v) {
        if (kind === 'bool') { if (v) this.setAttribute(attr, ''); else this.removeAttribute(attr); } else this.setAttribute(attr, String(v));
      },
    });
  }

  class HTMLElement extends Element {}
  for (const p of ['title', 'lang', 'dir', 'accessKey']) reflect(HTMLElement, p);
  reflect(HTMLElement, 'hidden', 'hidden', 'bool');
  reflect(HTMLElement, 'tabIndex', 'tabindex', 'num');
  // `onclick = ...` set as a property is an own property; set as an
  // attribute in the markup it is compiled when first needed.
  for (const ev of ['click', 'input', 'change', 'submit', 'keydown', 'keyup', 'load', 'focus', 'blur', 'mouseover', 'mouseout']) {
    Object.defineProperty(HTMLElement.prototype, 'on' + ev, {
      configurable: true,
      get() {
        const x = extraOf(this);
        if (('on' + ev) in x) return x['on' + ev];
        const src = this.getAttribute('on' + ev);
        if (src === null) return null;
        try { x['on' + ev] = new Function('event', src); } catch (e) { x['on' + ev] = null; }
        return x['on' + ev];
      },
      set(f) { extraOf(this)['on' + ev] = typeof f === 'function' ? f : null; },
    });
  }
  HTMLElement.prototype._ownHandler = function () { return true; };

  class HTMLAnchorElement extends HTMLElement {}
  reflect(HTMLAnchorElement, 'href', 'href', 'url');
  for (const p of ['target', 'rel', 'download']) reflect(HTMLAnchorElement, p);
  class HTMLImageElement extends HTMLElement {
    get complete() { return true; }
    get naturalWidth() { return 0; } get naturalHeight() { return 0; }
  }
  reflect(HTMLImageElement, 'src', 'src', 'url');
  reflect(HTMLImageElement, 'alt');
  reflect(HTMLImageElement, 'width', 'width', 'num');
  reflect(HTMLImageElement, 'height', 'height', 'num');
  class HTMLInputElement extends HTMLElement {
    get value() { return D.value(this[NODE]); }
    set value(v) { D.setValue(this[NODE], String(v)); }
    get checked() { return this.hasAttribute('checked'); }
    set checked(v) { this.toggleAttribute('checked', !!v); }
    get form() { return this.closest('form'); }
    select() {}
    setSelectionRange() {}
  }
  for (const p of ['type', 'name', 'placeholder', 'min', 'max', 'step', 'pattern', 'autocomplete']) reflect(HTMLInputElement, p);
  for (const p of ['disabled', 'required', 'readOnly', 'multiple']) reflect(HTMLInputElement, p, p.toLowerCase(), 'bool');
  class HTMLTextAreaElement extends HTMLInputElement {}
  class HTMLSelectElement extends HTMLElement {
    get value() { return D.value(this[NODE]); }
    get options() { return this.querySelectorAll('option'); }
    get selectedIndex() { const o = Array.from(this.options); const i = o.findIndex(x => x.hasAttribute('selected')); return i < 0 ? (o.length ? 0 : -1) : i; }
    set selectedIndex(i) { Array.from(this.options).forEach((o, k) => o.toggleAttribute('selected', k === i)); }
  }
  reflect(HTMLSelectElement, 'name');
  reflect(HTMLSelectElement, 'disabled', 'disabled', 'bool');
  class HTMLOptionElement extends HTMLElement {
    get value() { const v = this.getAttribute('value'); return v === null ? this.textContent : v; }
    set value(v) { this.setAttribute('value', v); }
    get selected() { return this.hasAttribute('selected'); }
    set selected(v) { this.toggleAttribute('selected', !!v); }
    get text() { return this.textContent; }
  }
  class HTMLButtonElement extends HTMLElement { get form() { return this.closest('form'); } }
  reflect(HTMLButtonElement, 'type'); reflect(HTMLButtonElement, 'name'); reflect(HTMLButtonElement, 'value');
  reflect(HTMLButtonElement, 'disabled', 'disabled', 'bool');
  class HTMLFormElement extends HTMLElement {
    get elements() { return this.querySelectorAll('input, select, textarea, button'); }
    submit() {}
    reset() {}
    requestSubmit() { this.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); }
  }
  reflect(HTMLFormElement, 'action'); reflect(HTMLFormElement, 'method'); reflect(HTMLFormElement, 'name');
  class HTMLScriptElement extends HTMLElement {
    get text() { return this.textContent; }
    set text(v) { this.textContent = v; }
  }
  reflect(HTMLScriptElement, 'src'); reflect(HTMLScriptElement, 'type');
  reflect(HTMLScriptElement, 'async', 'async', 'bool'); reflect(HTMLScriptElement, 'defer', 'defer', 'bool');
  class HTMLTemplateElement extends HTMLElement {
    get content() {
      const f = document.createDocumentFragment();
      for (const c of this.childNodes) f.appendChild(c.cloneNode(true));
      return f;
    }
  }
  class HTMLCanvasElement extends HTMLElement { getContext() { return null; } }
  reflect(HTMLCanvasElement, 'width', 'width', 'num'); reflect(HTMLCanvasElement, 'height', 'height', 'num');
  class HTMLLinkElement extends HTMLElement {}
  reflect(HTMLLinkElement, 'href', 'href', 'url'); reflect(HTMLLinkElement, 'rel');
  class HTMLDivElement extends HTMLElement {}
  class HTMLSpanElement extends HTMLElement {}
  class HTMLParagraphElement extends HTMLElement {}
  class HTMLUListElement extends HTMLElement {}
  class HTMLLIElement extends HTMLElement {}
  class HTMLHeadingElement extends HTMLElement {}
  class HTMLBodyElement extends HTMLElement {}
  class HTMLHtmlElement extends HTMLElement {}
  class HTMLHeadElement extends HTMLElement {}
  class HTMLTableElement extends HTMLElement {}
  class HTMLStyleElement extends HTMLElement {}
  class HTMLIFrameElement extends HTMLElement { get contentWindow() { return null; } get contentDocument() { return null; } }
  class HTMLVideoElement extends HTMLElement { play() { return Promise.reject(new Error('NotSupportedError')); } pause() {} }
  class HTMLAudioElement extends HTMLVideoElement {}
  class SVGElement extends Element {}
  class DocumentFragment extends Node {
    getElementById(i) { return this.querySelector('#' + i); }
  }
  mixin(DocumentFragment, ParentNodeMixin);

  const elementClasses = {
    a: HTMLAnchorElement, img: HTMLImageElement, input: HTMLInputElement, textarea: HTMLTextAreaElement,
    select: HTMLSelectElement, option: HTMLOptionElement, button: HTMLButtonElement, form: HTMLFormElement,
    script: HTMLScriptElement, template: HTMLTemplateElement, canvas: HTMLCanvasElement, link: HTMLLinkElement,
    div: HTMLDivElement, span: HTMLSpanElement, p: HTMLParagraphElement, ul: HTMLUListElement, ol: HTMLUListElement,
    li: HTMLLIElement, h1: HTMLHeadingElement, h2: HTMLHeadingElement, h3: HTMLHeadingElement, h4: HTMLHeadingElement,
    h5: HTMLHeadingElement, h6: HTMLHeadingElement, body: HTMLBodyElement, html: HTMLHtmlElement, head: HTMLHeadElement,
    table: HTMLTableElement, style: HTMLStyleElement, iframe: HTMLIFrameElement, video: HTMLVideoElement,
    audio: HTMLAudioElement, svg: SVGElement, path: SVGElement, circle: SVGElement, rect: SVGElement, g: SVGElement,
  };

  // ---- the document ----

  class Document extends Node {
    get documentElement() { return this.querySelector('html') || this.firstElementChild; }
    get head() { return this.querySelector('head'); }
    get body() { return this.querySelector('body') || this.documentElement; }
    get title() { const t = this.querySelector('title'); return t ? t.textContent.replace(/\s+/g, ' ').trim() : ''; }
    set title(v) {
      let t = this.querySelector('title');
      if (!t) { t = this.createElement('title'); (this.head || this.documentElement || this).appendChild(t); }
      t.textContent = v;
    }
    get readyState() { return readyState; }
    get URL() { return location.href; }
    get documentURI() { return location.href; }
    get baseURI() { const b = this.querySelector('base[href]'); return b ? b.getAttribute('href') : location.href; }
    get location() { return location; }
    get defaultView() { return G; }
    get activeElement() { return this._active || this.body; }
    get cookie() { return ''; }
    set cookie(v) {}
    get referrer() { return ''; }
    get characterSet() { return 'UTF-8'; }
    get contentType() { return 'text/html'; }
    get compatMode() { return 'CSS1Compat'; }
    get visibilityState() { return 'visible'; }
    get hidden() { return false; }
    get forms() { return this.querySelectorAll('form'); }
    get images() { return this.querySelectorAll('img'); }
    get links() { return this.querySelectorAll('a[href]'); }
    get scripts() { return this.querySelectorAll('script'); }
    get currentScript() { return null; }
    getElementById(i) { const r = D.query(0, '#' + String(i).replace(/([^\w-])/g, '\\$1'), false); return r === null ? findId(String(i)) : wrap(r); }
    getElementsByName(n) { return this.querySelectorAll('[name="' + n + '"]'); }
    createElement(t) { return wrap(D.create(String(t))); }
    createElementNS(ns, t) { return wrap(D.create(String(t).replace(/^.*:/, ''))); }
    createTextNode(t) { return wrap(D.createText(String(t))); }
    createComment() { return wrap(D.createText('')); }
    createDocumentFragment() { return wrap(D.create('#document-fragment')); }
    createEvent() { return new Event(''); }
    createRange() { return { selectNodeContents() {}, createContextualFragment: h => { const t = this.createElement('template'); t.innerHTML = h; const f = this.createDocumentFragment(); for (const c of t.childNodes) f.appendChild(c); return f; } }; }
    importNode(n, deep) { return n.cloneNode(deep); }
    adoptNode(n) { return n; }
    hasFocus() { return true; }
    write(...s) { const b = this.body; if (b) b.insertAdjacentHTML('beforeend', s.join('')); }
    writeln(...s) { this.write(...s, '\n'); }
    open() {} close() {}
    execCommand() { return false; }
  }
  mixin(Document, ParentNodeMixin);
  Document.prototype._ownHandler = function (name) { return Object.prototype.hasOwnProperty.call(this, name); };

  function findId(i) {
    for (const n of D.query(0, '*', true)) if (D.attr(n, 'id') === i) return wrap(n);
    return null;
  }

  const document = Object.create(Document.prototype);
  document[NODE] = 0;
  wrappers.set(0, document);
  let readyState = 'loading';

  // ---- the window ----

  const timers = new Map();
  function addTimer(f, ms, args, repeat) {
    if (typeof f !== 'function') { const src = String(f); f = () => (0, eval)(src); }
    const id = D.timer(ms, 0);
    timers.set(id, { f, args, repeat: repeat ? Math.max(+ms || 0, 4) : 0 });
    return id;
  }
  function clearTimer(id) { if (timers.delete(+id)) D.clearTimer(+id); }

  let frames = [];
  let frameTimer = 0;

  const store = () => {
    const m = new Map();
    return {
      get length() { return m.size; },
      key(i) { return Array.from(m.keys())[i] ?? null; },
      getItem(k) { return m.has(String(k)) ? m.get(String(k)) : null; },
      setItem(k, v) { m.set(String(k), String(v)); },
      removeItem(k) { m.delete(String(k)); },
      clear() { m.clear(); },
    };
  };

  class URLSearchParams {
    constructor(init) {
      this._list = [];
      if (init && typeof init === 'object') {
        for (const [k, v] of (Symbol.iterator in init ? init : Object.entries(init))) this._list.push([String(k), String(v)]);
      } else if (init) {
        for (const part of String(init).replace(/^\?/, '').split('&')) {
          if (!part) continue;
          const i = part.indexOf('=');
          const dec = s => decodeURIComponent(s.replace(/\+/g, ' '));
          this._list.push(i < 0 ? [dec(part), ''] : [dec(part.slice(0, i)), dec(part.slice(i + 1))]);
        }
      }
    }
    get(k) { const e = this._list.find(x => x[0] === k); return e ? e[1] : null; }
    getAll(k) { return this._list.filter(x => x[0] === k).map(x => x[1]); }
    has(k) { return this._list.some(x => x[0] === k); }
    set(k, v) { const i = this._list.findIndex(x => x[0] === k); this.delete(k); this._list.splice(i < 0 ? this._list.length : i, 0, [String(k), String(v)]); }
    append(k, v) { this._list.push([String(k), String(v)]); }
    delete(k) { this._list = this._list.filter(x => x[0] !== k); }
    forEach(f, self) { for (const [k, v] of this._list) f.call(self, v, k, this); }
    entries() { return this._list.map(x => x.slice())[Symbol.iterator](); }
    keys() { return this._list.map(x => x[0])[Symbol.iterator](); }
    values() { return this._list.map(x => x[1])[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
    get size() { return this._list.length; }
    toString() { const enc = s => encodeURIComponent(s).replace(/%20/g, '+'); return this._list.map(([k, v]) => enc(k) + '=' + enc(v)).join('&'); }
  }

  class URL {
    constructor(url, base) {
      url = String(url);
      const m = /^([a-zA-Z][a-zA-Z0-9+.-]*):(\/\/([^/?#]*))?([^?#]*)(\?[^#]*)?(#.*)?$/.exec(url);
      if (!m) {
        if (base === undefined) throw new TypeError("Failed to construct 'URL': Invalid URL");
        const b = new URL(base);
        let path = b.pathname, search = b.search, hash = '';
        let rest = url;
        const hi = rest.indexOf('#'); if (hi >= 0) { hash = rest.slice(hi); rest = rest.slice(0, hi); }
        const qi = rest.indexOf('?'); if (qi >= 0) { search = rest.slice(qi); rest = rest.slice(0, qi); } else if (rest) search = '';
        if (rest.startsWith('//')) return new URL(b.protocol + url);
        if (rest.startsWith('/')) path = rest;
        else if (rest) path = path.replace(/[^/]*$/, '') + rest;
        const out = [];
        for (const seg of path.split('/')) { if (seg === '..') { if (out.length > 1) out.pop(); } else if (seg !== '.') out.push(seg); }
        path = out.join('/');
        if (/\/\.\.?$/.test(rest)) path += '/';
        return new URL(b.protocol + '//' + b.host + path + search + hash);
      }
      this.protocol = m[1].toLowerCase() + ':';
      const auth = m[3] || '';
      const at = auth.lastIndexOf('@');
      this.host = (at >= 0 ? auth.slice(at + 1) : auth).toLowerCase();
      this.pathname = m[4] || (m[2] ? '/' : '');
      this.search = m[5] && m[5] !== '?' ? m[5] : '';
      this.hash = m[6] && m[6] !== '#' ? m[6] : '';
      this.username = ''; this.password = '';
    }
    get hostname() { return this.host.replace(/:\d+$/, ''); }
    get port() { const m = /:(\d+)$/.exec(this.host); return m ? m[1] : ''; }
    get origin() { return this.protocol + '//' + this.host; }
    get href() { return this.protocol + (this.host || this.protocol === 'file:' ? '//' + this.host : '') + this.pathname + this.search + this.hash; }
    get searchParams() { return new URLSearchParams(this.search); }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }

  const location = {
    get href() { return D.url(); },
    set href(v) { console.warn('navigation from scripts is not supported yet: ' + v); },
    get protocol() { return new URL(D.url()).protocol; },
    get host() { return new URL(D.url()).host; },
    get hostname() { return new URL(D.url()).hostname; },
    get port() { return new URL(D.url()).port; },
    get pathname() { return new URL(D.url()).pathname; },
    get search() { return new URL(D.url()).search; },
    get hash() { return new URL(D.url()).hash; },
    get origin() { return new URL(D.url()).origin; },
    assign(u) { this.href = u; }, replace(u) { this.href = u; }, reload() {},
    toString() { return D.url(); },
  };

  const win = {
    window: G, self: G, top: G, parent: G, frames: G, opener: null,
    document, location, Event, CustomEvent, UIEvent, MouseEvent, KeyboardEvent, InputEvent, FocusEvent, EventTarget,
    Node, Element, HTMLElement, Text, Comment, CharacterData, Document, DocumentFragment, DOMTokenList,
    HTMLAnchorElement, HTMLImageElement, HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement, HTMLOptionElement,
    HTMLButtonElement, HTMLFormElement, HTMLScriptElement, HTMLTemplateElement, HTMLCanvasElement, HTMLLinkElement,
    HTMLDivElement, HTMLSpanElement, HTMLParagraphElement, HTMLUListElement, HTMLLIElement, HTMLHeadingElement,
    HTMLBodyElement, HTMLHtmlElement, HTMLHeadElement, HTMLTableElement, HTMLStyleElement, HTMLIFrameElement,
    HTMLVideoElement, HTMLAudioElement, SVGElement, URL, URLSearchParams,
    setTimeout: (f, ms, ...a) => addTimer(f, ms, a, false),
    setInterval: (f, ms, ...a) => addTimer(f, ms, a, true),
    clearTimeout: clearTimer,
    clearInterval: clearTimer,
    requestAnimationFrame(f) {
      frames.push(f);
      if (!frameTimer) frameTimer = addTimer(runFrames, 16, [], false);
      return frames.length;
    },
    cancelAnimationFrame(i) { if (frames[i - 1]) frames[i - 1] = null; },
    requestIdleCallback: f => addTimer(() => f({ didTimeout: false, timeRemaining: () => 10 }), 1, [], false),
    cancelIdleCallback: clearTimer,
    navigator: { userAgent: 'Mozilla/5.0 (FoddiOS) foddi-web/0.1', language: D.lang(), languages: [D.lang(), D.lang().slice(0, 2)], platform: 'FoddiOS', onLine: true, cookieEnabled: false, hardwareConcurrency: 1, maxTouchPoints: 0, vendor: '' },
    localStorage: store(), sessionStorage: store(),
    history: { length: 1, state: null, pushState(s) { this.state = s; }, replaceState(s) { this.state = s; }, back() {}, forward() {}, go() {} },
    screen: { width: 1024, height: 768, availWidth: 1024, availHeight: 768, colorDepth: 24 },
    innerWidth: 1024, innerHeight: 768, outerWidth: 1024, outerHeight: 768, devicePixelRatio: 1,
    scrollX: 0, scrollY: 0, pageXOffset: 0, pageYOffset: 0,
    scrollTo() {}, scrollBy() {}, scroll() {}, focus() {}, blur() {}, print() {}, close() {}, stop() {},
    open() { return null; },
    alert(m) { console.log('[alert] ' + m); },
    confirm(m) { console.log('[confirm] ' + m); return false; },
    prompt(m) { console.log('[prompt] ' + m); return null; },
    getComputedStyle(el) { return el && el.style ? el.style : styleObject(document.createElement('div')); },
    matchMedia(q) { return { matches: false, media: String(q), addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, onchange: null }; },
    getSelection() { return { rangeCount: 0, removeAllRanges() {}, addRange() {}, toString: () => '' }; },
    performance: { now: () => Date.now() - startTime, timeOrigin: 0, mark() {}, measure() {}, getEntriesByName: () => [] },
    MutationObserver: class { observe() {} disconnect() {} takeRecords() { return []; } },
    ResizeObserver: class { observe() {} unobserve() {} disconnect() {} },
    IntersectionObserver: class { observe() {} unobserve() {} disconnect() {} takeRecords() { return []; } },
    addEventListener: EventTarget.prototype.addEventListener,
    removeEventListener: EventTarget.prototype.removeEventListener,
    dispatchEvent: EventTarget.prototype.dispatchEvent,
    btoa(s) {
      s = String(s);
      const A = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
      let out = '';
      for (let i = 0; i < s.length; i += 3) {
        const a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2);
        if (a > 255 || b > 255 || c > 255) throw new Error('InvalidCharacterError');
        const n = (a << 16) | ((b || 0) << 8) | (c || 0);
        out += A[n >> 18 & 63] + A[n >> 12 & 63] + (i + 1 < s.length ? A[n >> 6 & 63] : '=') + (i + 2 < s.length ? A[n & 63] : '=');
      }
      return out;
    },
    atob(s) {
      const A = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
      s = String(s).replace(/[\s=]/g, '');
      let out = '', bits = 0, n = 0;
      for (const ch of s) {
        const v = A.indexOf(ch);
        if (v < 0) throw new Error('InvalidCharacterError');
        n = (n << 6) | v; bits += 6;
        if (bits >= 8) { bits -= 8; out += String.fromCharCode((n >> bits) & 255); }
      }
      return out;
    },
  };
  const startTime = Date.now();
  win.structuredClone = v => JSON.parse(JSON.stringify(v));
  for (const k of Object.keys(win)) {
    Object.defineProperty(G, k, { value: win[k], writable: true, configurable: true, enumerable: false });
  }
  for (const ev of ['onload', 'onerror', 'onresize', 'onscroll', 'onunload', 'onbeforeunload', 'onpopstate', 'onhashchange']) G[ev] = null;

  function runFrames() {
    const list = frames;
    frames = [];
    frameTimer = 0;
    const t = G.performance.now();
    for (const f of list) if (f) { try { f(t); } catch (e) { console.error('Uncaught', e && e.stack ? e.stack : e); } }
  }

  // Called by the browser: a timer is due.
  G.__fire = function (tid) {
    const t = timers.get(tid);
    if (!t) return;
    if (t.repeat) D.timer(t.repeat, tid); else timers.delete(tid);
    try { t.f.apply(G, t.args); } catch (e) { console.error('Uncaught', e && e.stack ? e.stack : e); }
  };

  // Called by the browser: an event at node `n`. Returns whether the
  // default action was cancelled.
  G.__dispatch = function (n, type) {
    if (type === 'DOMContentLoaded') {
      readyState = 'interactive';
      document.dispatchEvent(new Event(type, { bubbles: true }));
      return false;
    }
    if (type === 'load') {
      readyState = 'complete';
      const ev = new Event('load');
      G.dispatchEvent(ev);
      return false;
    }
    const target = wrap(n);
    if (!target) return false;
    const C = type === 'click' || type.startsWith('mouse') ? MouseEvent : type.startsWith('key') ? KeyboardEvent : Event;
    const ev = new C(type, { bubbles: true, cancelable: true });
    ev.isTrusted = true;
    return !target.dispatchEvent(ev);
  };
})(__dom, globalThis);

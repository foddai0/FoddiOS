//! Interpreter tests: scripts run on the engine; `log` lines are checked.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::RefCell;

use crate::vm::{Engine, Host};

struct TestHost {
    out: Rc<RefCell<String>>,
    seed: u64,
}

impl Host for TestHost {
    fn console(&mut self, level: &str, text: &str) {
        let mut o = self.out.borrow_mut();
        if level != "log" {
            o.push_str(level);
            o.push_str(": ");
        }
        o.push_str(text);
        o.push('\n');
    }
    fn now(&mut self) -> f64 {
        1_766_400_000_000.0
    }
    fn random(&mut self) -> f64 {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.seed >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Runs `src` and returns what it logged, plus an uncaught error line.
fn run(src: &str) -> String {
    let out = Rc::new(RefCell::new(String::new()));
    let mut e = Engine::new(Box::new(TestHost { out: out.clone(), seed: 1 }));
    e.limits.steps = 50_000_000;
    if let Err(err) = e.eval(src) {
        let t = e.error_text(&err);
        out.borrow_mut().push_str(&alloc::format!("uncaught: {t}\n"));
    }

    out.borrow().clone()
}

fn check(src: &str, expected: &str) {
    let got = run(src);
    let want = alloc::format!("{}\n", expected.trim_matches('\n'));
    assert_eq!(got.trim_end(), want.trim_end(), "\n--- script ---\n{src}\n");
}

#[test]
fn basics() {
    check(
        "console.log(1 + 2, 'a' + 1, 7 / 2, 2 ** 10, -7 % 3, 1 / 0)",
        "3 a1 3.5 1024 -1 Infinity",
    );
    check(
        "var x = 5; let y = x * 2; const z = `t${y}`; console.log(z, typeof z, typeof null, typeof undefined)",
        "t10 string object undefined",
    );
    check(
        "console.log(0.1 + 0.2, 1e21, 123456789012345680000, (255).toString(16), (0.5).toFixed(2))",
        "0.30000000000000004 1e+21 123456789012345680000 ff 0.50",
    );
    check(
        "console.log([1, 2, 3].map(x => x * 2).join('-'), [3, 1, 2].sort(), [1, [2, [3]]].flat(Infinity).length)",
        "2-4-6 [ 1, 2, 3 ] 3",
    );
}

#[test]
fn functions_and_closures() {
    check(
        "function counter() { let n = 0; return { inc: () => ++n, get: function () { return n } } }
         const c = counter(); c.inc(); c.inc(); console.log(c.get());
         function fact(n) { return n <= 1 ? 1 : n * fact(n - 1) } console.log(fact(10));
         const fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); console.log(fs.map(f => f()).join());
         function f(a, b = a + 1, ...rest) { return [a, b, rest.length, arguments.length] } console.log(f(1).join(), f(1, 5, 6, 7).join());",
        "2\n3628800\n0,1,2\n1,2,0,1 1,5,2,4",
    );
}

#[test]
fn objects_and_classes() {
    check(
        "class A { #x = 1; static s = 'S'; constructor(y) { this.y = y } get x() { return this.#x } inc() { this.#x++; return this } }
         class B extends A { constructor() { super(10) } inc() { super.inc(); return super.inc() } toString() { return 'B' + this.x } }
         const b = new B(); b.inc(); console.log(b.x, b.y, String(b), A.s, b instanceof A, Object.getPrototypeOf(b) === B.prototype);
         const o = { a: 1, ['b' + 1]: 2, ...{ c: 3 } }; const { a, ...rest } = o; console.log(a, JSON.stringify(rest), Object.keys(o).join());",
        "3 10 B3 S true true\n1 {\"b1\":2,\"c\":3} a,b1,c",
    );
}

#[test]
fn errors_and_finally() {
    check(
        "try { null.x } catch (e) { console.log(e instanceof TypeError, e.message) }
         function g() { try { return 1 } finally { console.log('fin') } } console.log(g());
         try { throw new RangeError('r') } catch ({ name, message }) { console.log(name, message) }
         for (const k of [1, 2]) { switch (k) { case 1: console.log('one'); break; default: console.log('other') } }
         label: for (const i of [1, 2, 3]) { for (const j of [1, 2]) { if (i === 2) continue label; if (i === 3) break label; console.log(i, j) } }",
        "true Cannot read properties of null (reading 'x')\nfin\n1\nRangeError r\none\nother\n1 1\n1 2",
    );
    check(
        "undefinedVar",
        "uncaught: ReferenceError: undefinedVar is not defined\n    at <anonymous> (line 1)",
    );
}

#[test]
fn generators_and_iterators() {
    check(
        "function* g() { const x = yield 1; console.log('got', x); yield* [2, 3]; return 4 }
         const it = g(); console.log(JSON.stringify(it.next())); console.log(JSON.stringify(it.next('a')));
         console.log([...g()].join());
         const m = new Map([[1, 'a'], [2, 'b']]); for (const [k, v] of m) console.log(k, v);
         console.log([...new Set([1, 1, 2, 3, 3])].length);",
        "{\"value\":1,\"done\":false}\ngot a\n{\"value\":2,\"done\":false}\ngot undefined\n1,2,3\n1 a\n2 b\n3",
    );
}

#[test]
fn promises_and_async() {
    check(
        "console.log('start');
         Promise.resolve(1).then(v => console.log('then', v));
         (async () => { const v = await new Promise(r => r(2)); console.log('await', v); try { await Promise.reject(new Error('boom')) } catch (e) { console.log('caught', e.message) } })();
         queueMicrotask(() => console.log('micro'));
         Promise.all([1, Promise.resolve(2)]).then(v => console.log('all', v.join()));
         async function* ag() { yield 1; yield 2 } (async () => { for await (const x of ag()) console.log('ag', x) })();
         console.log('end');",
        "start\nend\nthen 1\nawait 2\nmicro\ncaught boom\nall 1,2\nag 1\nag 2",
    );
}

#[test]
fn regexps() {
    check(
        "console.log(/a(b+)c/.exec('xabbbc')[1], 'a1b22c333'.replace(/\\d+/g, n => `[${n}]`), 'a, b,c'.split(/\\s*,\\s*/).join('|'));
         console.log('2026-12-22'.match(/(?<y>\\d{4})-(?<m>\\d\\d)/).groups.m, /^[\\w.]+-\\w+\\.it$/i.test('Mario.Rossi-Example.IT'));
         console.log([...'a1b2'.matchAll(/[a-z](\\d)/g)].map(m => m[1]).join(), 'aaa'.lastIndexOf('a'), 'x'.padStart(3, '-'));
         console.log('Hello World'.replace(/(\\w+) (\\w+)/, '$2 $1'), /(?<=\\$)\\d+/.exec('cost $42')[0], /a.c/s.test('a\\nc'));",
        "bbb a[1]b[22]c[333] a|b|c\n12 true\n1,2 2 --x\nWorld Hello 42 true",
    );
}

#[test]
fn json_math_date() {
    check(
        "console.log(JSON.stringify({ a: [1, 'x', null, true], b: { c: 1.5 } }, null, 1).split('\\n').length, JSON.parse('[1,{\"a\":\"\\\\u0041\"}]')[1].a);
         console.log(Math.max(1, 5, 3), Math.round(2.5), Math.floor(-1.5), Math.sqrt(16), Math.abs(-3));
         const d = new Date(Date.UTC(2026, 11, 22, 8, 39)); console.log(d.toISOString(), d.getUTCDay(), Date.parse('2026-12-22T08:39:00Z') === d.getTime());",
        "11 A\n5 3 -2 4 3\n2026-12-22T08:39:00.000Z 2 true",
    );
}

#[test]
fn proxies_reflect_typed() {
    check(
        "const p = new Proxy({}, { get: (t, k) => k === 'hi' ? 'hello' : Reflect.get(t, k) }); console.log(p.hi, p.nope);
         const u = new Uint8Array([1, 2, 300]); console.log(u[2], u.length, Array.from(new Float64Array(2)).join());
         console.log(Reflect.ownKeys({ a: 1, [Symbol.iterator]: 2 }).length, Reflect.has({ x: 1 }, 'x'));",
        "hello undefined\n44 3 0,0\n2 true",
    );
}

#[test]
fn limits_stop_runaway_scripts() {
    let out = run("let n = 0; while (true) { n++ }");
    assert!(out.contains("ran too long"), "{out}");
    let out = run("function r() { return r() } r()");
    assert!(out.contains("call stack"), "{out}");
}

/// Runs the script in `FODDI_JS_SRC` and prints its output (for debugging).
#[test]
fn adhoc() {
    extern crate std;
    let mut src = std::string::String::new();
    if let Ok(f) = std::env::var("FODDI_JS_FILE") {
        src.push_str(&std::fs::read_to_string(f).unwrap_or_default());
        src.push('\n');
    }
    if let Ok(s) = std::env::var("FODDI_JS_SRC") {
        src.push_str(&s);
    }
    if !src.is_empty() {
        std::println!("{}", run(&src));
    }
}

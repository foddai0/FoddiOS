use crate::parser::parse;

fn ok(src: &str) {
    if let Err(e) = parse(src, false) {
        panic!("{src:?}: line {}: {}", e.line, e.message);
    }
}

fn bad(src: &str) {
    assert!(parse(src, false).is_err(), "{src:?} should not parse");
}

#[test]
fn parses_statements() {
    ok("var a = 1, b; let [c, , d = 2, ...e] = f; const {g, h: {i}, ...j} = k;");
    ok("if (a) b(); else { c() }");
    ok("for (var i = 0; i < 10; i++) {} for (const k in o) ; for (let [a, b] of c) {}");
    ok("for (x of y); for (a.b in c); for (;;) break;");
    ok("while (x) { continue } do x++; while (x < 3)");
    ok("outer: for (;;) { inner: for (;;) { break outer; continue inner } }");
    ok("try { a() } catch { } try { } catch ({message}) { } finally { }");
    ok("switch (x) { case 1: case 2: y(); break; default: z() }");
    ok("function f(a, b = 1, [c], {d}, ...e) { return a }");
    ok("async function g() { await x; for await (const v of s) {} }");
    ok("function* h() { yield; yield 1; yield* other() }");
    ok("throw new Error('x')");
    ok("a\n++b");
    ok("var x = 1\nvar y = 2\n");
    ok("let\nx = 1");
}

#[test]
fn parses_expressions() {
    ok("a = b ? c : d; e ||= f; g ??= h; i **= 2; j = k ?? l");
    ok("x = (a, b) => a + b; y = async (a) => await a; z = async a => a; w = () => ({})");
    ok("f(...args, 1); new Foo; new Foo.Bar(1); new new X()()");
    ok("a?.b.c; a?.[0]; a?.(); a.b?.c()");
    ok("[a, b] = [b, a]; ({ a, b: [c] } = o)");
    ok("`plain`; `a ${b} c ${d + `nested ${e}`}`; tag`x${1}y`");
    ok("/ab+c/gi.test(s); x = a / b / c; y = s.replace(/[/]/g, '')");
    ok(
        "o = { a, b: 1, [c]: 2, d() {}, get e() { return 1 }, set e(v) {}, async f() {}, *g() {}, ...h, 'i': 3, 4: 5 }",
    );
    ok("typeof x === 'undefined' && void 0; delete o.p; !a; ~b; -c; +d");
    ok("a instanceof B; 'k' in o; 2 ** 3 ** 2; (-2) ** 2");
    ok("x = function named() {}; y = class {}; z = class Q extends Base {}");
    ok("0x1F + 0o17 + 0b101 + 1_000 + .5 + 5. + 1e3 + 10n");
    ok("a = b\n(c)");
    ok("import('./m.js').then(m => m)");
}

#[test]
fn parses_classes() {
    ok("class A extends B { #p = 1; static s = 2; x; constructor() { super(); this.#p++ } \
        get v() { return this.#p } set v(n) {} static { init() } #m() {} static async *gen() {} \
        has(o) { return #p in o } }");
    ok("class C { 'quoted'() {} [Symbol.iterator]() {} async() {} get() {} static() {} }");
}

#[test]
fn parses_modules() {
    let src = "import a, { b as c, d } from './x.js'; import * as ns from 'y'; import 'z';\n\
               export const e = 1; export function f() {} export default class {}\n\
               export { a as default2, c }; export * from 'w'; export * as n2 from 'v';";
    if let Err(e) = parse(src, true) {
        panic!("line {}: {}", e.line, e.message);
    }
}

#[test]
fn rejects_bad_syntax() {
    bad("var 1x = 2");
    bad("a +");
    bad("if (a) { b");
    bad("let x = ;");
    bad("function () {}");
    bad("return 1");
    bad("x = { a b }");
    bad("1 = 2");
    bad("'unterminated");
    bad("`a ${b`");
    bad("class A { m() { #nope } }");
    bad("-2 ** 2");
}

#[test]
fn numbers_print_like_javascript() {
    use crate::number::{from_string, to_string};
    for (x, s) in [
        (0.0, "0"),
        (1.0, "1"),
        (-1.5, "-1.5"),
        (0.1 + 0.2, "0.30000000000000004"),
        (1e21, "1e+21"),
        (1e20, "100000000000000000000"),
        (1.5e-7, "1.5e-7"),
        (0.000001, "0.000001"),
        (123456789.125, "123456789.125"),
        (f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
    ] {
        assert_eq!(to_string(x), s);
    }
    assert_eq!(from_string("  42  "), 42.0);
    assert_eq!(from_string("0x10"), 16.0);
    assert_eq!(from_string(""), 0.0);
    assert!(from_string("12px").is_nan());
    assert!(from_string("inf").is_nan());
    assert_eq!(from_string("-Infinity"), f64::NEG_INFINITY);
    assert_eq!(crate::number::parse_float("3.5px"), 3.5);
    assert_eq!(crate::number::parse_int("  -0x1A", 0), -26.0);
}

/// Parses every `.js` file under `$FODDI_JS_CORPUS` (real-world code kept
/// outside the repository); skipped when the variable is not set.
#[test]
fn parses_corpus() {
    extern crate std;
    let Ok(dir) = std::env::var("FODDI_JS_CORPUS") else { return };
    let mut stack = std::vec![std::path::PathBuf::from(dir)];
    let mut failures = std::vec::Vec::new();
    let mut n = 0;
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "js" || x == "mjs") {
                let Ok(src) = std::fs::read_to_string(&p) else { continue };
                n += 1;
                let module = src.contains("export ")
                    || src.contains("export{")
                    || src.contains("import ")
                    || p.to_string_lossy().contains(".module.")
                    || p.extension().is_some_and(|x| x == "mjs");
                let r = parse(&src, module)
                    .or_else(|e| if module { parse(&src, false) } else { Err(e) });
                match r {
                    Err(e) => {
                        failures.push(std::format!("{}:{}: {}", p.display(), e.line, e.message))
                    }
                    Ok(script) if script.is_module => {
                        if let Err(m) = crate::compiler::compile_module(&script, &src) {
                            failures.push(std::format!("{}: compile module: {m}", p.display()));
                        }
                    }
                    Ok(script) => {
                        if let Err(m) = crate::compiler::compile_script(&script, &src) {
                            failures.push(std::format!("{}: compile: {m}", p.display()));
                        }
                    }
                }
            }
        }
    }
    std::println!("parsed and compiled {n} files, {} failed", failures.len());
    for f in failures.iter().take(40) {
        std::println!("{f}");
    }
    assert!(failures.is_empty());
}

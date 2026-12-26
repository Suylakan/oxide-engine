// Language conformance checks: t(name, function, expected JSON or string).
let fails = 0, count = 0; const later = [];
const show = v => typeof v === "string" ? v : v === undefined ? "undefined" : typeof v === "bigint" ? v + "n" : typeof v === "object" && v !== null ? JSON.stringify(v) : String(v);
const check = (n, v, want) => { count++; if (show(v) !== show(want)) { fails++; print("FAIL " + n + ": got " + show(v) + " want " + show(want)); } };
function t(n, f, want) { let v; try { v = f(); } catch (e) { v = "threw " + e; } check(n, v, want); }
function ta(n, f, want) { later.push(async () => { let v; try { v = await f(); } catch (e) { v = "threw " + e; } check(n, v, want); }); }

// scoping, closures
t("with", () => Function(`
  var o = { a: 1, f() { return this === o; }, [Symbol.unscopables]: { hid: true }, hid: 1 }, a = 5, b = 7, hid = 9, out = [];
  with (o) { a = 2; b = 8; let c = a + b; out.push(c, hid, f(), typeof a, typeof none, (() => a++)(), [1].map(x => x + a)[0]); with ({ b: 3 }) { out.push(a + b); b++; } }
  for (var i = 0; i < 2; i++) with ({ i2: i * 2 }) { if (i2) continue; out.push(i2); }
  return [out, o.a, a, b];`)(), [[10, 9, true, "number", "undefined", 2, 4, 6, 0], 3, 5, 8]);
t("with strict", () => { try { Function("'use strict'; with ({}) ;"); } catch (e) { return e.name; } }, "SyntaxError");
t("closure loop", () => { const f = []; for (let i = 0; i < 3; i++) f.push(() => i); return f.map(g => g()); }, [0, 1, 2]);
t("closure loop mutate", () => { const f = []; for (let i = 0; i < 4; i++) { f.push(() => i); i++; } return f.map(g => g()); }, [1, 3]);
t("var loop", () => { var f = []; for (var i = 0; i < 3; i++) f.push(() => i); return f.map(g => g()); }, [3, 3, 3]);
t("for of closure", () => { const f = []; for (const x of [1, 2]) f.push(() => x); return f.map(g => g()); }, [1, 2]);
t("for in closure", () => { const f = []; for (const x in { a: 1, b: 2 }) f.push(() => x); return f.map(g => g()); }, ["a", "b"]);
t("tdz", () => { try { x; let x = 1; } catch (e) { return e.name; } }, "ReferenceError");
t("const assign", () => { const x = 1; try { x = 2; } catch (e) { return e.message; } }, "Assignment to constant variable.");
t("hoist fn", () => { return f(); function f() { return 7; } }, 7);
t("block fn", () => { { function g() { return 1; } } return g(); }, 1);
t("shadow", () => { let x = 1; { let x = 2; { let x = 3; } } return x; }, 1);
t("named fn expr", () => { const f = function g(n) { return n ? n * g(n - 1) : 1; }; return f(5); }, 120);
t("typeof undeclared", () => typeof nope, "undefined");
t("undeclared", () => { try { nope; } catch (e) { return e.message; } }, "nope is not defined");
t("arguments", () => (function (a, b) { return [arguments.length, arguments[1], Array.from(arguments)]; })(1, 2, 3), [3, 2, [1, 2, 3]]);
t("this in arrow", () => ({ v: 3, f() { return (() => this.v)(); } }).f(), 3);
t("sloppy this", () => (function () { return this === globalThis; })(), true);
t("strict this", () => (function () { "use strict"; return this; })(), undefined);
t("closure counter", () => { const c = () => { let n = 0; return { inc: () => ++n, get: () => n }; }; const a = c(), b = c(); a.inc(); a.inc(); b.inc(); return [a.get(), b.get()]; }, [2, 1]);
t("switch scope", () => { const r = []; for (const v of [1, 2, 3, 4]) switch (v) { case 1: r.push("a"); case 2: r.push("b"); break; default: r.push("d"); case 3: r.push("c"); } return r.join(""); }, "abbcdc");
t("labels", () => { let r = ""; outer: for (let i = 0; i < 3; i++) for (let j = 0; j < 3; j++) { if (j == 1) continue outer; if (i == 2) break outer; r += i + "" + j + " "; } return r; }, "00 10 ");
t("label block", () => { let r = 1; a: { r = 2; if (r) break a; r = 3; } return r; }, 2);
t("comma/void", () => [(1, 2), void 0 === undefined], [2, true]);
t("do while", () => { let i = 0; do { i++; if (i == 2) continue; } while (i < 5); return i; }, 5);

// params, destructuring, spread
t("defaults", () => ((a, b = a + 1, { c = 3, d: { e } = { e: 4 } } = {}) => [a, b, c, e])(1), [1, 2, 3, 4]);
t("rest", () => ((a, ...r) => [a, r])(1, 2, 3), [1, [2, 3]]);
t("array pattern", () => { let [a, , b = 5, ...c] = [1, 2, undefined, 4, 6]; return [a, b, c]; }, [1, 5, [4, 6]]);
t("object rest", () => { const { a, ...r } = { a: 1, b: 2, c: 3 }; return r; }, { b: 2, c: 3 });
t("swap", () => { let a = 1, b = 2; [a, b] = [b, a]; return [a, b]; }, [2, 1]);
t("assign pattern members", () => { const o = {}; ({ x: o.a, y: o["b"] = 9 } = { x: 1 }); [o.c, ...o.d] = [3, 4, 5]; return o; }, { a: 1, b: 9, c: 3, d: [4, 5] });
t("computed pattern", () => { const k = "z"; const { [k]: v } = { z: 8 }; return v; }, 8);
t("destructure null", () => { try { const { a } = null; } catch (e) { return e.name; } }, "TypeError");
t("spread", () => [Math.max(...[1, 5, 3], 4), [...'héy', ...new Set([1, 1, 2])], { ...{ a: 1 }, b: 2, ...null }], [5, ["h", "é", "y", 1, 2], { a: 1, b: 2 }]);
t("param scope", () => { let x = 1; const f = (a = () => x) => { let x = 2; return a(); }; return f(); }, 1);
t("catch pattern", () => { try { throw { a: 4 }; } catch ({ a }) { return a; } }, 4);

// operators
t("ops", () => [7 % 3, -7 % 3, 2 ** 10, 7 / 2 | 0, 5 & 3, 5 | 3, 5 ^ 3, ~5, 1 << 31, -1 >>> 0, -1 >> 1], [1, -1, 1024, 3, 1, 7, 6, -6, -2147483648, 4294967295, -1]);
t("string add", () => [1 + "2", "a" + null + undefined + true, [] + {}, [1, 2] + "", 1 + 2 + "3"], ["12", "anullundefinedtrue", "[object Object]", "1,2", "33"]);
t("loose eq", () => [null == undefined, null == 0, "1" == 1, true == "1", [1] == 1, NaN == NaN, "" == 0], [true, false, true, true, true, false, true]);
t("compare", () => ["a" < "b", "10" < "9", 10 < "9", null >= 0, undefined < 1], [true, true, false, true, false]);
t("logical assign", () => { let a = null, b = 1, c = 0; a ??= 5; b &&= 6; c ||= 7; const o = { x: null }; o.x ??= 3; return [a, b, c, o.x]; }, [5, 6, 7, 3]);
t("optional chain", () => { const o = { a: { f() { return this.v; }, v: 4 } }; return [o?.a?.f(), o.b?.c.d.e, o.b?.(), o.a.g?.(1), o?.["a"].v, delete o?.a?.v]; }, [4, null, null, null, 4, true]);
t("incdec", () => { let a = 1; const o = { n: 1, "k": 5 }; const r = [a++, ++a, a--, o.n++, ++o.n, o["k"]--]; return r.concat(a, o.k); }, [1, 3, 3, 1, 3, 5, 2, 4]);
t("in/instanceof", () => ["a" in { a: 1 }, 1 in [1, 2], [] instanceof Array, [] instanceof Object, (() => 1) instanceof Function], [true, true, true, true, true]);
t("typeof", () => [typeof 1, typeof "", typeof null, typeof undefined, typeof (() => 1), typeof Symbol(), typeof 1n, typeof class { }], ["number", "string", "object", "undefined", "function", "symbol", "bigint", "function"]);
t("bigint", () => [String(2n ** 64n), String(10n / 3n), 1n < 2, 1n == 1, String(-5n % 3n), String(BigInt("123") + 1n)], ["18446744073709551616", "3", true, true, "-2", "124"]);
t("template", () => { const x = 3; return `a${x}b${`c${x + 1}`}\n`; }, "a3bc4\n");
t("tagged", () => { const f = (s, ...v) => s.raw.join("|") + v.join(); return f`a${1}\n${2}c`; }, "a|\\n|c1,2");
t("tagged cache", () => { const f = s => s; const g = () => f`x`; return g() === g(); }, true);
t("exponent assoc", () => 2 ** 3 ** 2, 512);
t("ASI", () => { let a = 1
let b = a
++b
return [a, b] }, [1, 2]);
t("regex vs div", () => { let a = 4, g = 2; return [a / 2 / g, /=/.test("="), a++ / 2]; }, [1, true, 2]);

// exceptions
t("finally order", () => { const r = []; const f = () => { try { r.push(1); return r.push(2); } finally { r.push(3); } }; f(); return r; }, [1, 2, 3]);
t("finally override", () => (() => { try { throw 1; } catch (e) { return "c"; } finally { return "f"; } })(), "f");
t("finally break", () => { let n = 0; for (const x of [1, 2, 3]) { try { if (x == 2) break; continue; } finally { n += x; } } return n; }, 3);
t("nested finally", () => { const r = []; try { try { throw 1; } finally { r.push("a"); } } catch (e) { r.push(e); } finally { r.push("b"); } return r; }, ["a", 1, "b"]);
t("return in loop with iter close", () => { let closed = 0; const it = { [Symbol.iterator]() { return { next: () => ({ value: 1, done: false }), return() { closed++; return {}; } }; } }; (() => { for (const x of it) return x; })(); for (const x of it) break; try { for (const x of it) throw 1; } catch { } const [q] = it; return closed; }, 4);
t("error props", () => { const e = new TypeError("x", { cause: 5 }); return [e.name, e.message, e.cause, e instanceof Error, String(e), typeof e.stack]; }, ["TypeError", "x", 5, true, "TypeError: x", "string"]);
t("call non fn", () => { const o = {}; try { o.foo.bar(); } catch (e) { return e.message; } }, "Cannot read properties of undefined (reading 'bar')");
t("not a function", () => { const o = {}; try { o.foo(); } catch (e) { return e.message; } }, "o.foo is not a function");
t("stack overflow", () => { const f = () => f() + 1; try { f(); } catch (e) { return e.name; } }, "RangeError");
t("native recursion", () => { const f = () => [1].map(f); try { f(); } catch (e) { return e.name; } }, "RangeError");

// classes
t("class basics", () => { class A { x = 1; static s = 2; #p = 3; constructor(y) { this.y = y; } get p() { return this.#p; } set p(v) { this.#p = v; } m() { return this.x + this.y; } static sm() { return this.s; } #q() { return 9; } q() { return this.#q(); } has(o) { return #p in o; } } const a = new A(5); a.p = 4; return [a.m(), a.p, A.sm(), a.q(), a.has(a), a.has({}), Object.keys(a)]; }, [6, 4, 2, 9, true, false, ["x", "y"]]);
t("inherit", () => { class A { constructor() { this.a = 1; } m() { return "A"; } static s() { return "S"; } } class B extends A { b = this.a + 1; m() { return super.m() + "B"; } } class C extends B { constructor() { super(); this.c = 3; } } const c = new C; return [c.a, c.b, c.c, c.m(), C.s(), c instanceof A, C.name, B.length]; }, [1, 2, 3, "AB", "S", true, "C", 0]);
t("super before", () => { class A { } class B extends A { constructor() { this.x = 1; } } try { new B; } catch (e) { return e.name; } }, "ReferenceError");
t("super in arrow", () => { class A { constructor(v) { this.v = v; } } class B extends A { constructor() { const f = () => super(8); f(); } } return new B().v; }, 8);
t("extends array", () => { class L extends Array { last() { return this[this.length - 1]; } } const l = new L; l.push(1, 2); const m = l.map(x => x * 2); return [l.last(), l.length, m instanceof L, m.last(), Array.isArray(l)]; }, [2, 2, true, 4, true]);
t("extends error", () => { class E extends Error { constructor(m) { super(m); this.name = "E"; } } const e = new E("hi"); return [String(e), e instanceof E, e instanceof Error]; }, ["E: hi", true, true]);
t("extends fn", () => { function A(x) { this.x = x; } A.prototype.g = function () { return this.x; }; class B extends A { } return new B(4).g(); }, 4);
t("class call", () => { class A { } try { A(); } catch (e) { return e.message; } }, "Class constructor A cannot be invoked without 'new'");
t("static block", () => { class A { static x; static { this.x = 5; } } return A.x; }, 5);
t("accessors computed", () => { const k = "foo"; class A { get [k]() { return 1; } static [k + 1]() { return 2; } } return [new A().foo, A.foo1()]; }, [1, 2]);
t("new.target", () => { function F() { return { t: new.target === F }; } return [new F().t, F().t]; }, [true, false]);
t("symbol hasInstance", () => { class E { static [Symbol.hasInstance](n) { return n % 2 === 0; } } return [2 instanceof E, 3 instanceof E]; }, [true, false]);
t("object super", () => { const p = { f() { return "p"; } }; const o = { __proto__: p, f() { return super.f() + "o"; } }; return o.f(); }, "po");
t("return override", () => { class A { constructor() { return { z: 1 }; } } class B extends A { y = 2; } return new B; }, { z: 1, y: 2 });

// generators, iterators
t("generator", () => { function* g() { const x = yield 1; yield x * 2; return 5; } const i = g(); return [i.next(), i.next(4), i.next(), i.next()]; }, [{ value: 1, done: false }, { value: 8, done: false }, { value: 5, done: true }, { done: true }]);
t("yield*", () => { function* a() { const r = yield* b(); yield r; } function* b() { yield 1; yield 2; return 3; } return [...a()]; }, [1, 2, 3]);
t("gen return/throw", () => { const r = []; function* g() { try { yield 1; yield 2; } catch (e) { r.push("c" + e); yield 9; } finally { r.push("f"); } } const a = g(); a.next(); r.push(a.throw(7).value); a.return(5); const b = g(); b.next(); r.push(b.return(6).value); return r; }, ["c7", 9, "f", "f", 6]);
t("infinite gen", () => { function* n() { let i = 0; while (true) yield i++; } const r = []; for (const x of n()) { if (x > 3) break; r.push(x); } return r; }, [0, 1, 2, 3]);
t("iter helpers", () => [1, 2, 3, 4].values().filter(x => x % 2).map(x => x * 10).toArray(), [10, 30]);
t("gen in obj", () => { const o = { *[Symbol.iterator]() { yield* [1, 2]; } }; return [...o]; }, [1, 2]);
t("array iter entries", () => [...["a", "b"].entries()], [[0, "a"], [1, "b"]]);

// objects
t("getset", () => { const o = { _v: 1, get v() { return this._v; }, set v(x) { this._v = x * 2; } }; o.v = 5; return [o.v, Object.keys(o)]; }, [10, ["_v", "v"]]);
t("key order", () => Object.keys({ b: 1, 2: 1, a: 1, 1: 1 }), ["1", "2", "b", "a"]);
t("defineProperty", () => { const o = {}; Object.defineProperty(o, "x", { value: 1 }); o.x = 2; return [o.x, Object.keys(o), JSON.stringify(Object.getOwnPropertyDescriptor(o, "x"))]; }, [1, [], '{"value":1,"writable":false,"enumerable":false,"configurable":false}']);
t("freeze strict", () => { "use strict"; const o = Object.freeze({ a: 1 }); try { o.a = 2; } catch (e) { return [e.name, Object.isFrozen(o)]; } }, ["TypeError", true]);
t("freeze array", () => { "use strict"; const a = Object.freeze([1]); try { a.push(2); } catch (e) { return [e.name, a.length]; } }, ["TypeError", 1]);
t("proto chain", () => { const a = { x: 1 }; const b = Object.create(a, { y: { value: 2, enumerable: true } }); const r = []; for (const k in b) r.push(k); return [r, b.x, Object.getPrototypeOf(b) === a, a.isPrototypeOf(b)]; }, [["y", "x"], 1, true, true]);
t("assign/entries", () => [Object.assign({}, { a: 1 }, null, { b: 2 }), Object.entries({ a: 1 }), Object.fromEntries([["q", 1]]), Object.fromEntries(new Map([["z", 2]]))], [{ a: 1, b: 2 }, [["a", 1]], { q: 1 }, { z: 2 }]);
t("delete", () => { const o = { a: 1, b: 2 }; delete o.a; o.a = 3; return Object.keys(o); }, ["b", "a"]);
t("toString tags", () => [{}, [], null, undefined, () => 1, new Date(0), /x/, new Map, 1, ""].map(x => Object.prototype.toString.call(x)).join(), "[object Object],[object Array],[object Null],[object Undefined],[object Function],[object Date],[object RegExp],[object Map],[object Number],[object String]");
t("toPrimitive", () => { const o = { [Symbol.toPrimitive](h) { return h === "number" ? 1 : h; } }; return [+o, `${o}`, o + ""]; }, [1, "string", "default"]);
t("valueOf", () => ({ valueOf: () => 4 }) * 2, 8);
t("fn props", () => { const f = (a, b, c = 1) => 1; function g() { } return [f.name, f.length, g.name, (function () { }).name, g.prototype.constructor === g, ({ m() { } }).m.name, Object.getOwnPropertyNames(f).join()]; }, ["f", 2, "g", "", true, "m", "length,name"]);
t("bind", () => { function f(a, b) { return [this.x, a, b]; } const g = f.bind({ x: 1 }, 2); return [g(3), g.name, g.length]; }, [[1, 2, 3], "bound f", 1]);
t("bind new", () => { function P(a, b) { this.s = a + b; } const Q = P.bind(null, 1); return [new Q(2).s, new Q(2) instanceof P]; }, [3, true]);
t("fn toString", () => (function foo(a) { return a; }).toString(), "function foo(a) { return a; }");
t("Function ctor", () => new Function("a", "b", "return a+b")(1, 2), 3);
t("eval", () => (0, eval)("var zz = 4; zz + 1"), 5);
t("symbols", () => { const s = Symbol("d"); const o = { [s]: 1, a: 2 }; return [o[s], Object.keys(o), s.toString(), s.description, Object.getOwnPropertySymbols(o).length, Symbol.for("q") === Symbol.for("q")]; }, [1, ["a"], "Symbol(d)", "d", 1, true]);

// arrays
t("array methods", () => [[3, 1, 2].sort(), [1, 10, 2].sort(), [1, 10, 2].sort((a, b) => b - a), [1, 2, 3].reverse(), [1, 2, 3, 4].splice(1, 2), [1, [2, [3]]].flat(Infinity), [1, 2].flatMap(x => [x, x])], [[1, 2, 3], [1, 10, 2], [10, 2, 1], [3, 2, 1], [2, 3], [1, 2, 3], [1, 1, 2, 2]]);
t("array search", () => [[1, 2, 3].indexOf(2), [NaN].includes(NaN), [NaN].indexOf(NaN), [1, 2, 3].find(x => x > 1), [1, 2].findLast(x => x), [1, 2, 3].at(-1), [1, 2, 1].lastIndexOf(1)], [1, true, -1, 2, 2, 3, 2]);
t("splice insert", () => { const a = [1, 2, 3]; a.splice(1, 1, 8, 9); a.unshift(0); a.shift(); return a; }, [1, 8, 9, 3]);
t("holes", () => { const a = [1, , 3]; return [a.length, 1 in a, a.map(x => x * 2).length, JSON.stringify(a), a.join("-")]; }, [3, false, 3, "[1,null,3]", "1--3"]);
t("length set", () => { const a = [1, 2, 3]; a.length = 1; a[3] = 4; return [a.length, a]; }, [4, [1, null, null, 4]]);
t("reduce", () => [[1, 2, 3].reduce((a, b) => a + b), [1, 2, 3].reduceRight((a, b) => a + "" + b, "")], [6, "321"]);
t("generic", () => [Array.prototype.map.call("abc", x => x + x), Array.prototype.slice.call({ 0: "a", 1: "b", length: 2 }), Array.from({ length: 3 }, (_, i) => i * i)], [["aa", "bb", "cc"], ["a", "b"], [0, 1, 4]]);
t("sort stable", () => { const a = []; for (let i = 0; i < 100; i++) a.push({ k: i % 3, i }); a.sort((x, y) => x.k - y.k); let ok = true; for (let i = 1; i < 100; i++) if (a[i - 1].k > a[i].k || (a[i - 1].k === a[i].k && a[i - 1].i > a[i].i)) ok = false; return ok; }, true);
t("copy methods", () => { const a = [3, 1, 2]; return [a.toSorted(), a.toReversed(), a.with(0, 9), a.toSpliced(0, 1), a]; }, [[1, 2, 3], [2, 1, 3], [9, 1, 2], [1, 2], [3, 1, 2]]);
t("concat", () => [1].concat(2, [3, [4]], "x"), [1, 2, 3, [4], "x"]);
t("new Array", () => [new Array(3).length, new Array(1, 2), Array(2).fill(0), Array.of(7)], [3, [1, 2], [0, 0], [7]]);

// strings, regex
t("strings", () => ["abc".slice(-2), "abc".substring(2, 0), "abc".substr(-2, 1), " a ".trim(), "a-b-c".split("-", 2), "abc".split(""), "x".padStart(3, "ab"), "ab".repeat(2), "abc".at(-1), "a,b".replaceAll(",", ";"), "ABC".toLowerCase(), "abc".charCodeAt(1)], ["bc", "ab", "b", "a", ["a", "b"], ["a", "b", "c"], "abx", "abab", "c", "a;b", "abc", 98]);
t("unicode", () => ["😀".length, [..."😀a"].length, "😀".codePointAt(0), String.fromCodePoint(128512), "\u{1F600}" === "😀", "İ".toLowerCase().length, "ß".toUpperCase(), "é".normalize("NFD").length], [2, 2, 128512, "😀", true, 2, "SS", 2]);
t("replace", () => ["aXbX".replace("X", "-"), "aXbX".replace(/x/gi, m => m + "!"), "john smith".replace(/(\w+) (\w+)/, "$2 $1"), "abc".replace(/(?<n>b)/, "[$<n>]"), "a$b".replace("$", "$$$$"), "aaa".replace(/a/g, (m, i) => i)], ["a-bX", "aX!bX!", "smith john", "a[b]c", "a$$b", "012"]);
t("match", () => ["a1b2".match(/\d/g), "a1b2".match(/([a-z])(\d)/).slice(), "x".match(/y/), "2020-01".match(/(?<y>\d+)-(?<m>\d+)/).groups.m, [..."a1b2".matchAll(/[a-z](\d)/g)].map(m => m[1] + m.index)], [["1", "2"], ["a1", "a", "1"], null, "01", ["10", "22"]]);
t("split regex", () => ["a1b22c".split(/\d+/), "abc".split(/(b)/), "abc".split(/(?:)/), "".split(","), "".split(""), " a  b ".split(/\s+/), "a,b,".split(/,/)], [["a", "b", "c"], ["a", "b", "c"], ["a", "b", "c"], [""], [], ["", "a", "b", ""], ["a", "b", ""]]);
t("exec lastIndex", () => { const r = /a./g; const o = []; let m; while (m = r.exec("abacad")) o.push(m[0] + r.lastIndex); return o; }, ["ab2", "ac4", "ad6"]);
t("sticky", () => { const r = /b/y; r.lastIndex = 1; return [r.test("ab"), r.lastIndex, r.test("ab"), r.lastIndex]; }, [true, 2, false, 0]);
t("lookaround", () => ["price $42".match(/(?<=\$)\d+/)[0], "foobar".replace(/o(?!o)/, "0"), /^(?!.*x).+$/.test("abc"), "aBc".match(/(?<![A-Z])c|b/i)[0]], ["42", "fo0bar", true, "B"]);
t("regex props", () => { const r = new RegExp("a/b", "gi"); return [String(r), r.source, r.flags, r.global, RegExp(r) === r]; }, ["/a\\/b/gi", "a\\/b", "gi", true, true]);
t("regex unicode", () => [/^\p{L}+$/u.test("ığü"), /^.$/u.test("😀"), /^.$/.test("😀"), /\u{1F600}/u.test("😀")], [true, true, false, true]);
t("search", () => ["abc".search(/c/), "abc".indexOf("z"), "abcabc".lastIndexOf("b"), "abc".startsWith("b", 1), "abc".endsWith("b", 2), "abc".includes("bc")], [2, -1, 4, true, true, true]);

// numbers
t("number format", () => [0.1 + 0.2, 1e21, 1e-7, 123456789012345680000, -0, 1 / 3, 5e-324, 1.7976931348623157e308].map(String), ["0.30000000000000004", "1e+21", "1e-7", "123456789012345680000", "0", "0.3333333333333333", "5e-324", "1.7976931348623157e+308"]);
t("number methods", () => [(1.005).toFixed(2), (1234.5678).toFixed(1), (255).toString(16), (0.5).toString(2), (1e21).toFixed(2), (123.456).toPrecision(4), (12345).toExponential(2), (-1.5).toFixed(0)], ["1.00", "1234.6", "ff", "0.1", "1e+21", "123.5", "1.23e+4", "-2"]);
t("parse", () => [parseInt("12px"), parseInt("0x1f"), parseInt("z", 36), parseFloat("1.5e3x"), Number(""), Number("0b11"), Number(" 12 "), Number("1x"), +[], +{}, Number(null)].map(String), ["12", "31", "35", "1500", "0", "3", "12", "NaN", "0", "NaN", "0"]);
t("math", () => [Math.round(-0.5), Math.round(2.5), Math.sign(-3), Math.hypot(3, 4), Math.max(), Math.min(1, "0"), Math.trunc(-1.5), Math.clz32(1), Math.imul(3, 4)].map(String), ["0", "3", "-1", "5", "-Infinity", "0", "-1", "31", "12"]);
t("numeric seps", () => [1_000, 0xff, 0b11, 0o17, .5, 5.], [1000, 255, 3, 15, 0.5, 5]);

// collections
t("map", () => { const m = new Map([[1, "a"], ["1", "b"]]); m.set(NaN, 1).set(-0, 2); m.delete(1); return [m.size, m.get("1"), m.get(NaN), m.get(0), [...m.keys()].length, m.has(1)]; }, [3, "b", 1, 2, 3, false]);
t("map iterate mutate", () => { const m = new Map([[1, 1], [2, 2], [3, 3]]); const r = []; for (const [k] of m) { r.push(k); if (k === 1) { m.delete(2); m.set(4, 4); } } return r; }, [1, 3, 4]);
t("set ops", () => { const a = new Set([1, 2, 3]), b = new Set([2, 3, 4]); return [[...a.union(b)], [...a.intersection(b)], [...a.difference(b)]]; }, [[1, 2, 3, 4], [2, 3], [1]]);
t("weakmap", () => { const w = new WeakMap, k = {}; w.set(k, 1); return [w.get(k), w.has({}), new WeakRef(k).deref() === k]; }, [1, false, true]);
t("typed arrays", () => { const u = new Uint8Array([1, 2, 300]); const f = new Float32Array(u.buffer.slice(0, 0)); const i = new Int16Array(new Uint8Array([1, 1, 255, 255]).buffer); return [[...u], f.length, [...i], u.subarray(1).length, new Uint8ClampedArray([300, -5])[0], u.toString(), Array.from(u.map(x => x * 2))]; }, [[1, 2, 44], 0, [257, -1], 2, 255, "1,2,44", [2, 4, 88]]);
t("dataview", () => { const d = new DataView(new ArrayBuffer(8)); d.setInt16(0, 258); d.setFloat32(4, 1.5, true); return [d.getUint8(0), d.getInt16(0, true), d.getFloat32(4, true)]; }, [1, 513, 1.5]);

// JSON
t("json", () => [JSON.stringify({ a: [1, "x\n", null, undefined, () => 1], b: undefined, d: new Date(0), n: NaN }), JSON.stringify([1, { a: 2 }], null, 2), JSON.stringify("\u2028\ud800"), JSON.stringify({ a: 1, b: 2 }, ["b"]), JSON.stringify({ a: 1 }, (k, v) => k ? v + 1 : v)], ['{"a":[1,"x\\n",null,null,null],"d":"1970-01-01T00:00:00.000Z","n":null}', '[\n  1,\n  {\n    "a": 2\n  }\n]', '"\u2028\\ud800"', '{"b":2}', '{"a":2}']);
t("json parse", () => [JSON.parse('{"a":[1,2.5e1,"\\u0041\\n"],"__proto__":1}').a, JSON.parse("[1,2]", (k, v) => Array.isArray(v) ? v : v * 2)], [[1, 25, "A\n"], [2, 4]]);
t("newer library", () => {
  const m = new Map([["a", 1]]);
  return [Number.parseFloat === parseFloat && Number.parseInt === parseInt, typeof Symbol.dispose, Symbol.asyncDispose.toString(), new Uint8Array([1, 250, 16]).toHex(), new Uint8Array([104, 105, 33, 63]).toBase64(), [...Uint8Array.fromBase64("aGkhPw==")].join(), new Uint8Array([251, 255]).toBase64({ alphabet: "base64url", omitPadding: true }),
    m.getOrInsert("a", 5) + m.getOrInsertComputed("b", k => k + 2), [...Iterator.concat([1, 2], new Set([3]))].join(), Error.isError(new TypeError) && !Error.isError({}), "x".link('a"b'), "x".bold(), new Uint8Array(new Uint8Array([1, 2, 3]).buffer.transfer(2)).join(), Object.keys(Uint8Array.prototype).length];
}, [true, "symbol", "Symbol(Symbol.asyncDispose)", "01fa10", "aGkhPw==", "104,105,33,63", "-_8", "1b2", "1,2,3", true, '<a href="a&quot;b">x</a>', "<b>x</b>", "1,2", 0]);
t("redeclared", () => ["let a; let a", "const a = 1, a = 2", "var a; let a", "let a; var a", "class A {} class A {}", "let f; function f() {}", "function f() {} function f() {} var f; var f", "let a; { let a; function b() {} }", "{ function a() {} } let a", "let a; { function a() {} }", "function g(a) { var a; }", "try { } catch (e) { var e; }", "for (let i of []) { let i; }"].map(c => { try { Function(c); return 1; } catch (e) { return e.name === "SyntaxError" ? 0 : e; } }), [0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1]);
t("json numbers", () => ["01", "1.", ".5", "+1", "-", "1e", "1e+", "--1", "1.e2", "-01"].filter(s => { try { JSON.parse(s); return true; } catch { return false; } }).concat(JSON.parse("[0,-0.5,1E2,10e-1,-0]")), [0, -0.5, 100, 1, -0]);
t("identifier letters", () => { var ℘ = 1, ℮x = 2, a·b = 3; return ({ ℘: 4 }).℘ + ℘ + ℮x + a·b; }, 10);
t("json error", () => { try { JSON.parse("{a}"); } catch (e) { return e.name; } }, "SyntaxError");
t("json cycle", () => { const o = {}; o.o = o; try { JSON.stringify(o); } catch (e) { return e.name; } }, "TypeError");

// Nesting without end is an ordinary error; what real programs nest is fine.
{
  const name = f => { try { return f() ?? "fine"; } catch (e) { return e.name; } }, twice = (a, b, n, m = "") => a.repeat(n) + m + b.repeat(n), wrap = (v, f, n) => { for (let i = 0; i < n; i++) v = f(v); return v; };
  t("deep source", () => [["(", ")", "1"], ["{", "}", ""], ["[", "]", ""], ["`${", "}`", "1"], ["(function(){", "})", ""], ["if(0);else ", "", ";"], ["!", "", "1"], ["()=>", "", "1"], ["0?", ":0", "0"], ["- ", "", "1"], ["new ", "", "Object"], ["typeof ", "", "1"], ["1", "", "+1".repeat(100000)], ["", "", "(function f(){return f})" + "()".repeat(100000)], ["", "", "var a={};a" + "?.a".repeat(100000)]].map(([a, b, m]) => name(() => { (0, eval)(twice(a, b, 100000, m)); })).filter(n => n !== "SyntaxError" && n !== "RangeError"), []);
  t("nested source", () => [(0, eval)(twice("(", ")", 300, "1")), (0, eval)(twice("[", "]", 300)).length, (0, eval)("1" + "+1".repeat(2000)), (0, eval)(twice("(function(){return ", "})()", 60, "7"))], [1, 1, 2001, 7]);
  t("deep values", () => [() => JSON.parse("[".repeat(200000)), () => JSON.parse('{"a":'.repeat(200000)), () => JSON.stringify(wrap([], a => [a], 200000)), () => String(wrap([], a => [a], 100000)), () => wrap([], a => [a], 100000).flat(Infinity)].map(name), Array(5).fill("RangeError"));
  t("nested values", () => [JSON.stringify(JSON.parse(twice("[", "]", 900))).length, wrap([1], a => [a], 300).flat(Infinity).length], [1800, 1]);
  t("deep patterns", () => [name(() => { new RegExp(twice("(", ")", 50000)); }), name(() => { new RegExp(twice("[", "]", 50000), "v"); }), new RegExp(twice("(", ")", 300, "a")).test("a")], ["SyntaxError", "SyntaxError", true]);
  t("deep wrappers", () => { const f = wrap(function () { return 7; }, f => f.bind(null), 200000), p = wrap({}, p => new Proxy(p, {}), 100000), n = wrap(function () { }, f => new Proxy(f, {}), 200000); return [f, () => { new f(); }, () => { ({}) instanceof f; }, () => p.x, () => { p.x = 1; }, () => Object.keys(p), () => n(), () => { new n(); }, () => { Object.freeze(p); }, () => { Array.isArray(p); }].map(name).filter(n => n !== "RangeError" && n !== "fine" && n != ""); }, []);
  t("long chains", () => { const o = { a() { return this; }, x: 1 }, x = () => x; o.b = o; return ["o" + ".a()".repeat(1500) + ".x", "o" + ".b".repeat(3000) + ".x", "typeof x" + "``".repeat(3000), "0" + "+1".repeat(3000)].map(s => new Function("o", "x", "return " + s)(o, x)).concat(["o" + ".a()", "x" + "``", "x" + "()", "o" + ".b", "o" + "?.b", "o" + "['b']"].map(s => name(() => new Function("o", "x", "return " + s[0] + s.slice(1).repeat(400000))))); }, [1, 1, "function", 3000, ...Array(6).fill("SyntaxError")]);
  t("typed fill", () => { let n = 0; const a = new Int16Array(6).fill({ valueOf: () => ++n * 257 }, 1, -1), t = Date.now(); new Float64Array(5e6).fill(1.5); return [[...a], n, [...new BigInt64Array(2).fill(-1n)].join(), [...new Uint8Array(3).fill(5, 2, 1)], [...new Uint8Array(new ArrayBuffer(4), 1, 2).fill(300)], Date.now() - t < 10000]; }, [[0, 257, 257, 257, 257, 0], 1, "-1,-1", [0, 0, 0], [44, 44], true]);
  t("many matches", () => { const s = "x,y".repeat(2e5), t = Date.now(); let n = 0, i = -1; while ((i = s.indexOf(",", i + 1)) >= 0) n++; return [n, s.split(",").length, s.split(",y").join("").length, s.replaceAll(",", "").length, "a,b".indexOf(",", 2), "a,b".indexOf("", 9), Date.now() - t < 15000]; }, [200000, 200001, 200000, 400000, -1, 3, true]);
  t("huge pieces", () => [() => "x".repeat(1e5).replace(/x/g, "$`"), () => "x".repeat(1e5).replace(/x/g, "$'"), () => new RegExp("x".repeat(2e7))].map(f => name(f) !== "fine"), [true, true, true]);
  t("huge results", () => { const s = "x".repeat(1e6), a = Array(1000).fill(s); return [() => a.join(""), () => "x".repeat(2 ** 29 + 1), () => new ArrayBuffer(1e12), () => { [].length = -1; }, () => Array.from({ length: 1e9 })].map(name); }, Array(5).fill("RangeError"));
}

// proxy, reflect
t("proxy", () => { const log = []; const p = new Proxy({ a: 1 }, { get: (t, k, r) => (log.push("get " + String(k)), Reflect.get(t, k, r)), has: (t, k) => k === "z", set(t, k, v) { t[k] = v * 2; return true; }, ownKeys: () => ["a", "q"], deleteProperty: () => true }); p.b = 2; return [p.a, "z" in p, "a" in p, p.b, log, Reflect.ownKeys(p), delete p.a]; }, [1, true, false, 4, ["get a", "get b"], ["a", "q"], true]);
t("proxy fn", () => { const p = new Proxy(function (a) { return a; }, { apply: (t, th, a) => t(...a) + 1, construct: () => ({ k: 1 }) }); return [p(1), new p().k, typeof p]; }, [2, 1, "function"]);
t("reflect", () => { class A { constructor(x) { this.x = x; } } class B { } const o = Reflect.construct(A, [1], B); return [o.x, o instanceof B, Reflect.apply(Math.max, null, [1, 2]), Reflect.has({ a: 1 }, "a")]; }, [1, true, 2, true]);

// dates, intl
t("date utc", () => [new Date(Date.UTC(2024, 1, 29, 12)).toISOString(), Date.parse("2020-01-01"), Date.parse("2020-01-01T00:00:00+03:00"), new Date(NaN).getTime() !== 0, new Date("Tue, 01 Mar 2022 10:00:00 GMT").getTime(), new Date(2020, 0, 31).getMonth(), new Date(8.64e15 + 1).getTime().toString()], ["2024-02-29T12:00:00.000Z", 1577836800000, 1577826000000, true, 1646128800000, 0, "NaN"]);
t("date local", () => { const d = new Date(2021, 5, 15, 10, 30); d.setMonth(0); d.setDate(32); return [d.getMonth(), d.getDate(), d.getHours(), d.getDay()]; }, [1, 1, 10, 1]);
t("intl number", () => [(1234567.891).toLocaleString("en-US"), (1234567.891).toLocaleString("tr"), new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" }).format(1234.5), new Intl.NumberFormat("en", { notation: "compact" }).format(1234567), new Intl.NumberFormat("tr", { notation: "compact" }).format(12345), (0.256).toLocaleString("en", { style: "percent" })], ["1,234,567.891", "1.234.567,891", "$1,234.50", "1.2M", "12\u00a0B", "26%"]);
t("intl date", () => { const d = new Date(Date.UTC(2024, 2, 5, 15, 4, 9)), z = { timeZone: "UTC" }; return [d.toLocaleDateString("en-US", z), d.toLocaleString("en-US", z), d.toLocaleDateString("tr", { ...z, day: "numeric", month: "long", year: "numeric" }), d.toLocaleDateString("en-US", { ...z, dateStyle: "medium" }), d.toLocaleTimeString("tr", { ...z, hour: "2-digit", minute: "2-digit" })]; }, ["3/5/2024", "3/5/2024, 3:04:09 PM", "5 Mart 2024", "Mar 5, 2024", "15:04"]);
t("collate", () => ["ç", "z", "a", "C", "ä", "b"].sort((a, b) => a.localeCompare(b)), ["a", "ä", "b", "C", "ç", "z"]);
t("plural/rtf/list", () => [new Intl.PluralRules("en").select(1), new Intl.RelativeTimeFormat("en").format(-3, "day"), new Intl.RelativeTimeFormat("tr").format(-3, "days"), new Intl.ListFormat("en").format(["a", "b", "c"])], ["one", "3 days ago", "3 gün önce", "a, b, and c"]);
t("uri", () => [encodeURIComponent("a b&ç/"), encodeURI("a b&ç/"), decodeURIComponent("%C3%A7%20"), escape("ç"), unescape("%u0131%E7")], ["a%20b%26%C3%A7%2F", "a%20b&%C3%A7/", "ç ", "%E7", "ıç"]);

// async
ta("await order", async () => { const r = []; const f = async () => { r.push(1); await null; r.push(3); }; const p = f(); r.push(2); await p; r.push(4); return r; }, [1, 2, 3, 4]);
ta("micro order", () => new Promise(res => { const r = []; Promise.resolve().then(() => r.push("a")).then(() => r.push("c")); Promise.resolve().then(() => r.push("b")).then(() => { r.push("d"); res(r); }); }), ["a", "b", "c", "d"]);
ta("async throw", async () => { try { await (async () => { throw new Error("x"); })(); } catch (e) { return e.message; } finally { } }, "x");
ta("promise all", () => Promise.all([1, Promise.resolve(2), { then(r) { r(3); } }]), [1, 2, 3]);
ta("allSettled/any/race", async () => [await Promise.allSettled([1, Promise.reject(2)]), await Promise.any([Promise.reject(1), 5]), await Promise.race([new Promise(() => { }), 6])], [[{ status: "fulfilled", value: 1 }, { status: "rejected", reason: 2 }], 5, 6]);
ta("any fails", () => Promise.any([Promise.reject(1)]).catch(e => [e.name, e.errors]), ["AggregateError", [1]]);
ta("finally", async () => { const r = []; await Promise.resolve(1).finally(() => r.push("f")).then(v => r.push(v)); await Promise.reject(2).finally(() => r.push("g")).catch(e => r.push(e)); return r; }, ["f", 1, "g", 2]);
ta("async gen", async () => { async function* g() { yield 1; const x = await Promise.resolve(2); yield x; } const r = []; for await (const v of g()) r.push(v); for await (const v of [Promise.resolve(3), 4]) r.push(v); return r; }, [1, 2, 3, 4]);
ta("async in loop closures", async () => { const r = []; await Promise.all([1, 2, 3].map(async x => { for (let i = 0; i < 2; i++) { await 0; r.push(x * 10 + i); } })); return r; }, [10, 20, 30, 11, 21, 31]);
ta("subclass promise", async () => { class P extends Promise { } const p = P.resolve(1).then(x => x + 1); return [p instanceof P, await p, P.all([1]) instanceof P]; }, [true, 2, true]);
ta("await in expr", async () => { const f = async x => x; return [await f(1) + await f(2), (await f({ a: 5 })).a, `${await f("z")}`, Math.max(await f(3), await f(9))]; }, [3, 5, "z", 9]);
ta("async this/args", async () => { const o = { v: 2, async m(a) { await 0; return (() => this.v + a + arguments.length)(); } }; return o.m(5); }, 8);
ta("gc survive", async () => { let keep = []; for (let i = 0; i < 300000; i++) { const o = { i, a: [i], f: () => i }; if (i % 1000 === 0) keep.push(o); } await 0; for (let i = 0; i < 300000; i++) ({ i }); return [keep.length, keep[299].a[0], keep[150].f()]; }, [300, 299000, 150000]);
(async () => { for (const f of later) await f(); globalThis.result = fails + "/" + count; print("failed " + result); })();
t("computed names", () => { const n = "Foo"; return [{ [n]: class {} }[n].name, { [n]: () => 1 }[n].name, { [n]: function () {} }[n].name]; }, ["Foo", "Foo", "Foo"]);
t("new.target leak", () => { let r; new Promise(() => { r = /a/.test("a"); }); return r; }, true);
t("big ints", () => { const f = n => n ? n * f(n - 1n) : 1n, x = f(60n), q = (x + 12345n) / f(30n), r = (x + 12345n) % f(30n); return [String(x), q * f(30n) + r === x + 12345n, BigInt("0xffffffffffffffffffffffffffffffffffff").toString(16), (-(2n ** 200n) - 1n >> 100n) + "", BigInt.asIntN(64, 2n ** 64n - 1n) + "", BigInt.asUintN(8, -1n) + "", (-5n & 0xffn) + "", (~(1n << 130n)).toString(36), Number(2n ** 70n + 1n), (123456789012345678901234567890n ** 3n % 1000000007n) + "", -7n / 2n + "", -7n % 2n + "", 5n > 4, 2n ** 64n == 2 ** 64]; },
  ["8320987112741390144276341183223364380754172606361245952449277696409600000000000000", true, "ffffffffffffffffffffffffffffffffffff", "-1267650600228229401496703205377", "-1", "255", "251", "-1omfro7zwmumr3umxudzyj6sch", 1180591620717411303424, "747628427", "-3", "-1", true, true]);
t("regex scripts", () => [/^[\p{Script=Arabic}\p{Script=Mandaic}]$/u.test("\u0627"), /\p{sc=Latin}/u.test("ğ"), /\p{Script=Cyrillic}/u.test("a"), /\p{scx=Deva}/u.test("\u0964"), /\p{sc=Deva}/u.test("\u0964")], [true, true, false, true, false]);
t("regex props", () => [/^[\p{Cc}\p{Default_Ignorable_Code_Point}\p{White_Space}]$/u.test("\u200b"), /\p{Lu}/u.test("Ğ"), /\p{L}/u.test("1"), /\p{P}/u.test("-"), /\p{Extended_Pictographic}/u.test("😀"), /^\P{L}$/u.test("ş"), /\p{gc=Decimal_Number}/u.test("٣"), /\p{ID_Start}/u.test("_")], [true, true, false, true, true, false, true, false]);

// Library parts that read best in the language itself. Compiled lazily, like all code.
(() => {
"use strict";
const def = (o, m) => { for (const k of Reflect.ownKeys(m)) Object.defineProperty(o, k, { value: m[k], writable: true, configurable: true }); };
const then = (C, v, ok, no) => { const p = C.resolve(v); return p.then(ok, no); };
const collect = (C, items, start) => new C((resolve, reject) => {
  const out = []; let left = 1, i = 0;
  for (const v of items) { const n = i++; left++; out[n] = undefined; start(v, n, x => { out[n] = x; --left || resolve(out); }, reject); }
  --left || resolve(out);
});
def(Promise, {
  all(items) { const C = this; return collect(C, items, (v, n, done, reject) => then(C, v, done, reject)); },
  allSettled(items) { const C = this; return collect(C, items, (v, n, done) => then(C, v, value => done({ status: "fulfilled", value }), reason => done({ status: "rejected", reason }))); },
  race(items) { const C = this; return new C((resolve, reject) => { for (const v of items) then(C, v, resolve, reject); }); },
  any(items) { const C = this; return new C((resolve, reject) => {
    const errors = []; let left = 1, i = 0;
    const fail = () => reject(new AggregateError(errors, "All promises were rejected"));
    for (const v of items) { const n = i++; left++; then(C, v, resolve, e => { errors[n] = e; --left || fail(); }); }
    --left || fail();
  }); },
  withResolvers() { let resolve, reject; const promise = new this((a, b) => { resolve = a; reject = b; }); return { promise, resolve, reject }; },
  try(f, ...a) { return new this(r => r(f(...a))); },
});
def(Promise.prototype, {
  finally(f) {
    if (typeof f !== "function") return this.then(f, f);
    const C = this.constructor || Promise;
    return this.then(v => C.resolve(f()).then(() => v), e => C.resolve(f()).then(() => { throw e; }));
  },
});
def(Object, { groupBy(items, f) { const o = Object.create(null); let i = 0; for (const v of items) { const k = f(v, i++); (o[k] ||= []).push(v); } return o; } });
def(Map, { groupBy(items, f) { const m = new Map; let i = 0; for (const v of items) { const k = f(v, i++); const l = m.get(k); l ? l.push(v) : m.set(k, [v]); } return m; } });
def(Array, { async fromAsync(items, f, self) { const out = []; let i = 0; for await (const v of items) out.push(f ? await f.call(self, v, i) : v), i++; return out; } });
const helper = f => ({ __proto__: Iterator.prototype, next: f.next.bind(f), return: f.return.bind(f) });
const gen = f => function (...a) { return helper(f.call(this, ...a)); };
def(Iterator.prototype, {
  map: gen(function* (f) { let i = 0; for (const v of this) yield f(v, i++); }),
  filter: gen(function* (f) { let i = 0; for (const v of this) if (f(v, i++)) yield v; }),
  take: gen(function* (n) { if (n > 0) for (const v of this) { yield v; if (--n <= 0) return; } }),
  drop: gen(function* (n) { for (const v of this) if (n-- <= 0) yield v; }),
  flatMap: gen(function* (f) { let i = 0; for (const v of this) yield* f(v, i++); }),
  toArray() { return [...this]; },
  forEach(f) { let i = 0; for (const v of this) f(v, i++); },
  some(f) { let i = 0; for (const v of this) if (f(v, i++)) return true; return false; },
  every(f) { let i = 0; for (const v of this) if (!f(v, i++)) return false; return true; },
  find(f) { let i = 0; for (const v of this) if (f(v, i++)) return v; },
  reduce(f, ...a) { let i = 0, has = a.length > 0, r = a[0]; for (const v of this) { r = has ? f(r, v, i) : v; has = true; i++; } if (!has) throw new TypeError("Reduce of empty iterator with no initial value"); return r; },
});
const each = o => o[Symbol.iterator] ? o : { [Symbol.iterator]: () => o.keys() };
def(Set.prototype, {
  union(o) { const r = new Set(this); for (const v of each(o)) r.add(v); return r; },
  intersection(o) { const r = new Set; for (const v of this) if (o.has(v)) r.add(v); return r; },
  difference(o) { const r = new Set; for (const v of this) if (!o.has(v)) r.add(v); return r; },
  symmetricDifference(o) { const r = new Set(this); for (const v of each(o)) this.has(v) ? r.delete(v) : r.add(v); return r; },
  isSubsetOf(o) { for (const v of this) if (!o.has(v)) return false; return true; },
  isSupersetOf(o) { for (const v of each(o)) if (!this.has(v)) return false; return true; },
  isDisjointFrom(o) { for (const v of this) if (o.has(v)) return false; return true; },
});
const proto = Object.getPrototypeOf(Int8Array.prototype);
def(proto, {
  toSorted(f) { return this.slice().sort(f); }, toReversed() { return this.slice().reverse(); },
  with(i, v) { const r = this.slice(); r[i < 0 ? r.length + i : i] = v; return r; },
  toLocaleString() { return Array.prototype.toLocaleString.call(this); },
});
globalThis.Atomics = { add(a, i, v) { const o = a[i]; a[i] += v; return o; }, load: (a, i) => a[i], store: (a, i, v) => a[i] = v, compareExchange(a, i, e, v) { const o = a[i]; if (o === e) a[i] = v; return o; }, exchange(a, i, v) { const o = a[i]; a[i] = v; return o; }, notify: () => 0, isLockFree: () => true };
Object.defineProperty(globalThis, "Atomics", { enumerable: false });
def(Atomics, { and(a, i, v) { const o = a[i]; a[i] &= v; return o; }, or(a, i, v) { const o = a[i]; a[i] |= v; return o; }, xor(a, i, v) { const o = a[i]; a[i] ^= v; return o; }, sub(a, i, v) { const o = a[i]; a[i] -= v; return o; }, wait() { throw new TypeError("Atomics.wait cannot be called in this context"); } });
def(Number, { parseFloat, parseInt });
def(Error, { isError(e) { return Object.prototype.toString.call(e) === "[object Error]" || e instanceof Error; } });
def(Iterator, { concat(...l) { return helper((function* () { for (const v of l) yield* v; })()); } });
const upsert = { getOrInsert(k, v) { if (this.has(k)) return this.get(k); this.set(k, v); return v; }, getOrInsertComputed(k, f) { if (this.has(k)) return this.get(k); const v = f(k); this.set(k, v); return v; } };
def(Map.prototype, upsert); def(WeakMap.prototype, upsert);
def(Date.prototype, { setYear(y) { y = +y; return this.setFullYear(y >= 0 && y <= 99 ? 1900 + Math.trunc(y) : y); } });
const tag = (t, a) => ({ [a ? "x" : "y"](v) { return `<${t}${a ? ` ${a}="${String(v).replaceAll('"', "&quot;")}"` : ""}>${this}</${t}>`; } })[a ? "x" : "y"];
for (const [n, t, a] of [["anchor", "a", "name"], ["big", "big"], ["blink", "blink"], ["bold", "b"], ["fixed", "tt"], ["fontcolor", "font", "color"], ["fontsize", "font", "size"], ["italics", "i"], ["link", "a", "href"], ["small", "small"], ["strike", "strike"], ["sub", "sub"], ["sup", "sup"]]) def(String.prototype, { [n]: tag(t, a) });
def(ArrayBuffer.prototype, { transfer(n = this.byteLength) { const r = new ArrayBuffer(n); new Uint8Array(r).set(new Uint8Array(this, 0, Math.min(n, this.byteLength))); return r; } });
def(ArrayBuffer.prototype, { transferToFixedLength: ArrayBuffer.prototype.transfer });
for (const [k, get] of Object.entries({ detached() { return false; }, resizable() { return false; }, maxByteLength() { return this.byteLength; } })) Object.defineProperty(ArrayBuffer.prototype, k, { get, configurable: true });
const std = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/", safe = std.slice(0, 62) + "-_";
const unhex = s => { if (s.length % 2 || /[^\da-f]/i.test(s)) throw new SyntaxError("Invalid hex string"); return s.match(/../g)?.map(h => parseInt(h, 16)) ?? []; };
const unbase = (s, o) => {
  const set = o?.alphabet === "base64url" ? safe : std, out = []; let bits = 0, n = 0;
  for (const c of String(s).replace(/[\t\n\f\r ]|=+[\s=]*$/g, "")) { const v = set.indexOf(c); if (v < 0) throw new SyntaxError("Invalid base64 string"); bits = bits << 6 | v; n += 6; if (n >= 8) out.push(bits >> (n -= 8) & 255); }
  return out;
};
const put = (to, v) => { const n = Math.min(v.length, to.length); to.set(v.slice(0, n)); return n; };
def(Uint8Array, { fromHex(s) { return new Uint8Array(unhex(s)); }, fromBase64(s, o) { return new Uint8Array(unbase(s, o)); } });
def(Uint8Array.prototype, {
  toHex() { let s = ""; for (const b of this) s += (b < 16 ? "0" : "") + b.toString(16); return s; },
  toBase64(o) { const set = o?.alphabet === "base64url" ? safe : std; let s = ""; for (let i = 0; i < this.length; i += 3) { const v = this[i] << 16 | (this[i + 1] ?? 0) << 8 | (this[i + 2] ?? 0), k = this.length - i; s += set[v >> 18] + set[v >> 12 & 63] + (k > 1 ? set[v >> 6 & 63] : o?.omitPadding ? "" : "=") + (k > 2 ? set[v & 63] : o?.omitPadding ? "" : "="); } return s; },
  setFromHex(s) { const n = put(this, unhex(s)); return { read: n * 2, written: n }; }, setFromBase64(s, o) { const n = put(this, unbase(s, o)); return { read: String(s).length, written: n }; },
});
})();

// Intl and the locale-aware methods. Data covers English and Turkish; other
// languages use their own number separators with English words.
(function (sys) {
"use strict";
const names = {
  en: { months: "January February March April May June July August September October November December", days: "Sunday Monday Tuesday Wednesday Thursday Friday Saturday", am: ["AM", "PM"],
    units: { year: "year", quarter: "quarter", month: "month", week: "week", day: "day", hour: "hour", minute: "minute", second: "second" } },
  tr: { months: "Ocak Şubat Mart Nisan Mayıs Haziran Temmuz Ağustos Eylül Ekim Kasım Aralık", days: "Pazar Pazartesi Salı Çarşamba Perşembe Cuma Cumartesi", am: ["ÖÖ", "ÖS"], shortDays: "Paz Pzt Sal Çar Per Cum Cmt",
    units: { year: "yıl", quarter: "çeyrek", month: "ay", week: "hafta", day: "gün", hour: "saat", minute: "dakika", second: "saniye" } },
};
const seps = { en: [",", "."], tr: [".", ","], de: [".", ","], es: [".", ","], it: [".", ","], pt: [".", ","], nl: [".", ","], id: [".", ","], da: [".", ","], fr: ["\u202f", ","], ru: ["\u00a0", ","], uk: ["\u00a0", ","], pl: ["\u00a0", ","], cs: ["\u00a0", ","], sv: ["\u00a0", ","], fi: ["\u00a0", ","], no: ["\u00a0", ","], bg: ["\u00a0", ","] };
const symbols = { USD: "$", EUR: "€", GBP: "£", TRY: "₺", JPY: "¥", INR: "₹", KRW: "₩", CNY: "CN¥", RUB: "₽" };
const pick = l => {
  if (Array.isArray(l)) l = l[0];
  if (l === undefined) return sys.locale;
  if (l && typeof l === "object") l = String(l);
  if (typeof l !== "string") throw new TypeError("Incorrect locale information provided");
  if (!/^[a-z]{2,8}([-_][a-z0-9]{1,8})*$/i.test(l)) throw new RangeError("Incorrect locale information provided");
  return canon(l);
};
const canon = l => l.replace(/_/g, "-").split("-").map((p, i) => i === 0 ? p.toLowerCase() : p.length === 2 ? p.toUpperCase() : p.length === 4 ? p[0].toUpperCase() + p.slice(1).toLowerCase() : p).join("-");
const lang = l => l.split("-")[0];
const words = l => names[lang(l)] || names.en;
const define = (name, C) => { Object.defineProperty(C.prototype, Symbol.toStringTag, { value: "Intl." + name, configurable: true }); Object.defineProperty(Intl, name, { value: C, writable: true, configurable: true }); C.supportedLocalesOf = l => [].concat(l === undefined ? [] : l).map(canon); };
const pad = (n, w) => String(n).padStart(w, "0");
const Intl = {};
Object.defineProperty(globalThis, "Intl", { value: Intl, writable: true, configurable: true });
Object.defineProperty(Intl, Symbol.toStringTag, { value: "Intl", configurable: true });
Object.defineProperty(Intl, "getCanonicalLocales", { value: l => [].concat(l === undefined ? [] : l).map(canon), writable: true, configurable: true });
Object.defineProperty(Intl, "supportedValuesOf", { value: () => [], writable: true, configurable: true });

// Intl constructors other than NumberFormat and DateTimeFormat need `new`.
const callable = C => new Proxy(C, { apply: (t, _, a) => new t(...a) });

class NumberFormat {
  #l; #o;
  constructor(l, o = {}) {
    this.#l = pick(l);
    const cur = o.style === "currency", pct = o.style === "percent", compact = o.notation === "compact";
    if (cur && !o.currency) throw new TypeError("Currency code is required with currency style.");
    const c = cur ? o.currency.toUpperCase() : undefined, d = cur ? (c === "JPY" || c === "KRW" ? 0 : 2) : 0;
    const min = o.minimumFractionDigits ?? (o.maximumFractionDigits !== undefined ? Math.min(d, o.maximumFractionDigits) : d);
    const max = o.maximumFractionDigits ?? Math.max(min, cur ? d : pct || compact ? 0 : 3);
    if (!(min >= 0 && max <= 100 && min <= max)) throw new RangeError("maximumFractionDigits value is out of range.");
    this.#o = { style: "decimal", notation: "standard", useGrouping: true, signDisplay: "auto", ...o, currency: c, minimumFractionDigits: min, maximumFractionDigits: max, minimumIntegerDigits: o.minimumIntegerDigits ?? 1, compactRound: compact && o.maximumFractionDigits === undefined && o.maximumSignificantDigits === undefined };
    const f = v => this.#parts(v).map(p => p.value).join("");
    Object.defineProperty(this, "format", { value: f });
  }
  #parts(v) {
    const o = this.#o, l = this.#l, [group, dec] = seps[lang(l)] || seps.en, out = [];
    let big = typeof v === "bigint", n = big ? v : Number(v), suffix = "";
    const neg = big ? n < 0n : n < 0 || Object.is(n, -0);
    if (neg) n = -n;
    if (o.style === "percent") n = big ? n * 100n : n * 100;
    if (o.notation === "compact" && !big) {
      const tr = lang(l) === "tr", s = o.compactDisplay === "long" ? (tr ? ["bin", "milyon", "milyar", "trilyon"] : ["thousand", "million", "billion", "trillion"]) : tr ? ["B", "Mn", "Mr", "Tn"] : ["K", "M", "B", "T"];
      let i = 0;
      while (i < 4 && +n.toPrecision(3) >= 1000) { n /= 1000; i++; }
      if (i) suffix = (tr || o.compactDisplay === "long" ? "\u00a0" : "") + s[i - 1];
    }
    let s;
    if (!big && n !== n) s = "NaN";
    else if (!big && n === Infinity) s = "∞";
    else if (big) s = n.toString();
    else if (o.maximumSignificantDigits !== undefined || o.minimumSignificantDigits !== undefined) {
      s = n === 0 ? "0" : Number(n.toPrecision(o.maximumSignificantDigits ?? 21)).toFixed(20).replace(/\.?0+$/, "");
      const have = s.replace(".", "").replace(/^0+/, "").length, want = o.minimumSignificantDigits ?? 1;
      if (have < want) s += (s.includes(".") ? "" : ".") + "0".repeat(want - have);
    } else {
      const max = o.compactRound ? (n < 100 && n !== Math.round(n) ? (n < 10 ? 1 : n < 100 ? 0 : 0) : 0) : o.maximumFractionDigits;
      s = n.toFixed(max);
      if (max > o.minimumFractionDigits) { const [i, f = ""] = s.split("."); let g = f; while (g.length > o.minimumFractionDigits && g.endsWith("0")) g = g.slice(0, -1); s = g ? i + "." + g : i; }
    }
    const sign = o.signDisplay === "never" ? "" : neg && /[1-9∞]/.test(s) ? "-" : o.signDisplay === "always" || (o.signDisplay === "exceptZero" && /[1-9∞]/.test(s)) ? "+" : "";
    if (sign) out.push({ type: sign === "-" ? "minusSign" : "plusSign", value: sign });
    const tr = lang(l) === "tr", after = o.style === "currency" && dec === "," && !tr;
    const cur = o.style === "currency" ? (o.currencyDisplay === "code" ? o.currency + "\u00a0" : symbols[o.currency] || o.currency + "\u00a0") : "";
    if (cur && !after) out.push({ type: "currency", value: cur });
    if (o.style === "percent" && tr) out.push({ type: "percentSign", value: "%" });
    let [i, f] = s.split(".");
    if (/\d/.test(i)) {
      i = i.padStart(o.minimumIntegerDigits, "0");
      const min = o.useGrouping === false ? Infinity : ["es", "pt", "pl", "bg"].includes(lang(l)) ? 5 : 4;
      if (i.length >= min) {
        const g = [];
        for (let e = i.length; e > 0; e -= 3) g.unshift(i.slice(Math.max(0, e - 3), e));
        g.forEach((v, k) => { if (k) out.push({ type: "group", value: group }); out.push({ type: "integer", value: v }); });
      } else out.push({ type: "integer", value: i });
    } else out.push({ type: i === "NaN" ? "nan" : "infinity", value: i });
    if (f) out.push({ type: "decimal", value: dec }, { type: "fraction", value: f });
    if (suffix) out.push({ type: "compact", value: suffix });
    if (after) out.push({ type: "literal", value: "\u00a0" }, { type: "currency", value: cur.trim() });
    if (o.style === "percent" && !tr) out.push({ type: "percentSign", value: dec === "," ? "\u00a0%" : "%" });
    if (o.style === "unit") out.push({ type: "literal", value: " " }, { type: "unit", value: ({ byte: "byte", kilobyte: "kB", megabyte: "MB", gigabyte: "GB", percent: "%", second: "sec", minute: "min", hour: "hr", kilometer: "km", meter: "m", celsius: "°C" })[o.unit] || o.unit });
    return out;
  }
  formatToParts(v) { return this.#parts(v); }
  formatRange(a, b) { return this.format(a) + "–" + this.format(b); }
  resolvedOptions() { const { compactRound, ...o } = this.#o; return { locale: this.#l, numberingSystem: "latn", ...o }; }
}
define("NumberFormat", callable(NumberFormat));

const dateKeys = ["weekday", "year", "month", "day"], timeKeys = ["hour", "minute", "second", "dayPeriod", "fractionalSecondDigits"];
class DateTimeFormat {
  #l; #o;
  constructor(l, o, need = "date") {
    this.#l = pick(l); o = { ...o };
    if (o.dateStyle || o.timeStyle) {
      const d = { full: { weekday: "long", year: "numeric", month: "long", day: "numeric" }, long: { year: "numeric", month: "long", day: "numeric" }, medium: { year: "numeric", month: "short", day: "numeric" }, short: { year: "2-digit", month: "numeric", day: "numeric" } }[o.dateStyle];
      const t = { full: { hour: "numeric", minute: "2-digit", second: "2-digit", timeZoneName: "short" }, long: { hour: "numeric", minute: "2-digit", second: "2-digit", timeZoneName: "short" }, medium: { hour: "numeric", minute: "2-digit", second: "2-digit" }, short: { hour: "numeric", minute: "2-digit" } }[o.timeStyle];
      Object.assign(o, d, t);
    } else if (!dateKeys.concat(timeKeys).some(k => o[k] !== undefined)) {
      if (need !== "time") o.year = o.month = o.day = "numeric";
      if (need !== "date") { o.hour = "numeric"; o.minute = o.second = "2-digit"; }
    }
    if (o.hour && o.hour12 === undefined) o.hour12 = o.hourCycle ? o.hourCycle.startsWith("h1") : /^en(-(US|CA|AU|IN|NZ|PH))?$/.test(this.#l);
    this.#o = o;
    Object.defineProperty(this, "format", { value: d => this.formatToParts(d).map(p => p.value).join("") });
  }
  formatToParts(d) {
    const t = d === undefined ? Date.now() : Number(d), o = this.#o, l = this.#l, w = words(l);
    if (!(Math.abs(t) <= 8.64e15)) throw new RangeError("Invalid time value");
    const utc = /^(UTC|GMT|Etc\/UTC)$/i.test(o.timeZone), [y, mo, da, wd, h, mi, s, ms, off] = sys.fields(t, utc);
    const out = [], add = (type, value) => out.push({ type, value: String(value) }), lit = v => out.length && add("literal", v);
    const two = (v, k) => k === "2-digit" ? pad(v % 100, 2) : v;
    const month = w.months.split(" ")[mo], textual = o.month && !/numeric|2-digit/.test(o.month);
    const mname = o.month === "short" ? month.slice(0, 3) : o.month === "narrow" ? month[0] : month;
    const day = w.days.split(" ")[wd], dname = o.weekday === "long" ? day : o.weekday === "narrow" ? day[0] : w.shortDays ? w.shortDays.split(" ")[wd] : day.slice(0, 3);
    const us = /^en(-US)?$/.test(l), en = w === names.en;
    if (textual) {
      if (us) {
        if (o.weekday) add("weekday", dname);
        lit(", "); add("month", mname);
        if (o.day) { lit(" "); add("day", two(da, o.day)); }
        if (o.year) { lit(o.day ? ", " : " "); add("year", two(y, o.year)); }
      } else {
        if (o.weekday && en) add("weekday", dname);
        if (o.day) { lit(", "); add("day", two(da, o.day)); }
        lit(" "); add("month", mname);
        if (o.year) { lit(" "); add("year", two(y, o.year)); }
        if (o.weekday && !en) { lit(" "); add("weekday", dname); }
      }
    } else {
      if (o.weekday) add("weekday", dname);
      const iso = /^(sv|lt)|-CA$/.test(l), sep = us || en ? "/" : iso ? "-" : ".";
      const D = o.day && ["day", us && o.day !== "2-digit" ? da : pad(da, 2)], M = o.month && ["month", us && o.month !== "2-digit" ? mo + 1 : pad(mo + 1, 2)], Y = o.year && ["year", two(y, o.year)];
      const seq = (iso ? [Y, M, D] : us ? [M, D, Y] : [D, M, Y]).filter(Boolean);
      seq.forEach((p, i) => { i ? add("literal", sep) : lit(", "); add(p[0], p[1]); });
    }
    if (o.hour || o.minute || o.second) {
      if (out.length) add("literal", textual && o.dateStyle && en ? " at " : en || !textual ? (en ? ", " : " ") : " ");
      const hh = o.hour12 ? h % 12 || 12 : h, seq = [];
      if (o.hour) seq.push(["hour", o.hour === "2-digit" || !o.hour12 ? pad(hh, 2) : hh]);
      if (o.minute) seq.push(["minute", o.hour || o.minute === "2-digit" ? pad(mi, 2) : mi]);
      if (o.second) seq.push(["second", o.minute || o.second === "2-digit" ? pad(s, 2) : s]);
      seq.forEach((p, i) => { if (i) add("literal", ":"); add(p[0], p[1]); });
      if (o.fractionalSecondDigits) { add("literal", "."); add("fractionalSecond", pad(ms, 3).slice(0, o.fractionalSecondDigits)); }
      if (o.hour12 && o.hour) { add("literal", " "); add("dayPeriod", w.am[+(h >= 12)]); }
    }
    if (o.timeZoneName) { lit(" "); const a = Math.abs(off); add("timeZoneName", utc ? "UTC" : "GMT" + (off < 0 ? "-" : "+") + Math.floor(a / 60) + (a % 60 ? ":" + pad(a % 60, 2) : "")); }
    return out;
  }
  formatRange(a, b) { return this.format(a) + " – " + this.format(b); }
  resolvedOptions() { const o = this.#o; return { locale: this.#l, calendar: "gregory", numberingSystem: "latn", ...o, timeZone: o.timeZone || zone() }; }
}
const zone = () => { const m = -new Date().getTimezoneOffset(); return { 0: "UTC", 60: "Europe/Berlin", 120: "Europe/Athens", 180: "Europe/Istanbul", 330: "Asia/Kolkata", 480: "Asia/Shanghai", 540: "Asia/Tokyo", [-300]: "America/New_York", [-360]: "America/Chicago", [-420]: "America/Denver", [-480]: "America/Los_Angeles" }[m] || "Etc/GMT" + (m > 0 ? "-" : "+") + Math.abs(Math.round(m / 60)); };
define("DateTimeFormat", callable(DateTimeFormat));

class PluralRules {
  #l; #o;
  constructor(l, o = {}) { this.#l = pick(l); this.#o = o; }
  select(n) {
    n = Math.abs(Number(n)); const g = lang(this.#l), i = Math.floor(n), int = i === n;
    if (this.#o.type === "ordinal") return g !== "en" ? "other" : n % 10 === 1 && n % 100 !== 11 ? "one" : n % 10 === 2 && n % 100 !== 12 ? "two" : n % 10 === 3 && n % 100 !== 13 ? "few" : "other";
    if (["ru", "uk", "be", "sr", "hr"].includes(g) && int) return n % 10 === 1 && n % 100 !== 11 ? "one" : n % 10 >= 2 && n % 10 <= 4 && !(n % 100 >= 12 && n % 100 <= 14) ? "few" : "many";
    if (g === "pl" && int) return n === 1 ? "one" : n % 10 >= 2 && n % 10 <= 4 && !(n % 100 >= 12 && n % 100 <= 14) ? "few" : "many";
    if (g === "ar" && int) return n === 0 ? "zero" : n === 1 ? "one" : n === 2 ? "two" : n % 100 >= 3 && n % 100 <= 10 ? "few" : n % 100 >= 11 ? "many" : "other";
    if (["ja", "ko", "zh", "vi", "th", "id"].includes(g)) return "other";
    if (g === "fr" || g === "pt") return i <= 1 ? "one" : "other";
    return n === 1 ? "one" : "other";
  }
  resolvedOptions() { return { locale: this.#l, type: "cardinal", pluralCategories: ["one", "other"], ...this.#o }; }
}
define("PluralRules", PluralRules);

class RelativeTimeFormat {
  #l; #o;
  constructor(l, o = {}) { this.#l = pick(l); this.#o = o; }
  format(v, unit) {
    unit = String(unit).replace(/s$/, ""); const w = words(this.#l), u = w.units[unit], tr = w === names.tr, past = v < 0 || Object.is(v, -0), n = Math.abs(v);
    if (!u) throw new RangeError("Invalid unit argument for format() '" + unit + "'");
    if (this.#o.numeric === "auto") {
      const t = tr ? { day: { "-1": "dün", 0: "bugün", 1: "yarın" }, second: { 0: "şimdi" } } : { day: { "-1": "yesterday", 0: "today", 1: "tomorrow" }, second: { 0: "now" } };
      if (t[unit]?.[v] !== undefined) return t[unit][v];
      if (!tr && Math.abs(v) <= 1 && !["second", "minute", "hour"].includes(unit)) return (v < 0 ? "last " : v > 0 ? "next " : "this ") + u;
    }
    const s = new NumberFormat(this.#l).format(n);
    if (tr) return `${s} ${u} ${past ? "önce" : "sonra"}`;
    const name = n === 1 ? u : u + "s";
    return past ? `${s} ${name} ago` : `in ${s} ${name}`;
  }
  formatToParts(v, u) { return [{ type: "literal", value: this.format(v, u) }]; }
  resolvedOptions() { return { locale: this.#l, style: "long", numeric: "always", numberingSystem: "latn", ...this.#o }; }
}
define("RelativeTimeFormat", RelativeTimeFormat);

class ListFormat {
  #l; #o;
  constructor(l, o = {}) { this.#l = pick(l); this.#o = o; }
  format(items) {
    const v = [...items], tr = lang(this.#l) === "tr", or = this.#o.type === "disjunction", w = tr ? (or ? "veya" : "ve") : or ? "or" : "and";
    if (v.length < 2) return v.join("");
    const last = v.pop();
    return this.#o.type === "unit" ? [...v, last].join(", ") : v.join(", ") + (v.length > 1 && !tr ? "," : "") + ` ${w} ` + last;
  }
  formatToParts(v) { return [{ type: "literal", value: this.format(v) }]; }
}
define("ListFormat", ListFormat);

class Collator {
  #l; #o;
  constructor(l, o = {}) {
    this.#l = pick(l); this.#o = o;
    const fold = o.sensitivity === "base" ? s => s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase() : o.sensitivity === "accent" ? s => s.toLowerCase() : s => s;
    Object.defineProperty(this, "compare", { value: (a, b) => {
      a = fold(String(a)); b = fold(String(b));
      if (o.numeric) {
        const x = a.match(/\d+|\D+/g) || [], y = b.match(/\d+|\D+/g) || [];
        for (let i = 0; i < x.length && i < y.length; i++) { const r = /^\d/.test(x[i]) && /^\d/.test(y[i]) ? x[i] - y[i] : sys.compare(x[i], y[i]); if (r) return Math.sign(r); }
        return Math.sign(x.length - y.length);
      }
      return sys.compare(a, b);
    } });
  }
  resolvedOptions() { return { locale: this.#l, usage: "sort", sensitivity: "variant", ignorePunctuation: false, collation: "default", numeric: false, caseFirst: "false", ...this.#o }; }
}
define("Collator", callable(Collator));

class Locale {
  constructor(t, o = {}) { const p = canon(String(t)).split("-"); this.language = o.language || p[0]; this.script = o.script || p.find((x, i) => i && x.length === 4); this.region = o.region || p.find((x, i) => i && x.length === 2); this.baseName = [this.language, this.script, this.region].filter(Boolean).join("-"); }
  toString() { return this.baseName; }
  maximize() { return this; }
  minimize() { return new Locale(this.language); }
  getTextInfo() { return this.textInfo; }
  get textInfo() { return { direction: ["ar", "he", "fa", "ur"].includes(this.language) ? "rtl" : "ltr" }; }
}
define("Locale", Locale);

class DisplayNames {
  #o;
  constructor(l, o) { this.#o = o; }
  of(c) { return this.#o.type === "language" ? ({ en: "English", tr: "Türkçe", de: "German", fr: "French", es: "Spanish" })[lang(c)] || c : c; }
}
define("DisplayNames", DisplayNames);

class Segmenter {
  #o;
  constructor(l, o = {}) { this.#o = o; }
  segment(input) {
    input = String(input); const g = this.#o.granularity || "grapheme", out = [];
    const re = g === "word" ? /[\p{L}\p{N}_]+(?:['’.][\p{L}\p{N}]+)*|\s+|[^\p{L}\p{N}_\s]/gu : g === "sentence" ? /[^.!?]+[.!?]*\s*|[.!?]+\s*/gu : /\r\n|\p{Emoji}(?:\p{M}|[\u{1f3fb}-\u{1f3ff}]|\u200d\p{Emoji})*|[^][\p{M}\u200d]*/gu;
    for (const m of input.matchAll(re)) out.push({ segment: m[0], index: m.index, input, ...(g === "word" ? { isWordLike: /[\p{L}\p{N}]/u.test(m[0]) } : {}) });
    return { [Symbol.iterator]: () => out[Symbol.iterator](), containing: i => out.find(s => i >= s.index && i < s.index + s.segment.length) };
  }
}
define("Segmenter", Segmenter);

const method = (o, k, f) => Object.defineProperty(o, k, { value: f, writable: true, configurable: true });
method(Number.prototype, "toLocaleString", function (l, o) { return new NumberFormat(l, o).format(this.valueOf()); });
method(BigInt.prototype, "toLocaleString", function (l, o) { return new NumberFormat(l, o).format(this.valueOf()); });
for (const [k, need] of [["toLocaleString", "any"], ["toLocaleDateString", "date"], ["toLocaleTimeString", "time"]])
  method(Date.prototype, k, function (l, o) { return isNaN(this) ? "Invalid Date" : new DateTimeFormat(l, need === "date" && o && !dateKeys.some(k => o[k]) && !o.dateStyle ? { year: "numeric", month: "numeric", day: "numeric", ...o } : need === "time" && o && !timeKeys.some(k => o[k]) && !o.timeStyle ? { hour: "numeric", minute: "2-digit", second: "2-digit", ...o } : o, need).format(this); });
const compare = String.prototype.localeCompare;
method(String.prototype, "localeCompare", function (b, l, o) { return o ? new Collator(l, o).compare(this, b) : compare.call(this, b); });
})

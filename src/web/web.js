// Web platform classes on top of the natives in `sys`. Runs once per page, before
// any page script. DOM operations that scripts use heavily live in Rust instead.
(function (sys, window) {
"use strict";
const hidden = sys.hidden, S = hidden("state"), L = hidden("listeners"), H = hidden("handlers"), D = hidden("data");
const { defineProperty, defineProperties, getOwnPropertyDescriptors, create, setPrototypeOf, getPrototypeOf, assign, keys } = Object;
const noop = () => { };
const globals = {};
/** Publishes classes under their own names. */
const expose = (...cs) => { for (const c of cs) { globals[c.name] = c; tag(c); } };
const tag = (c, name = c.name) => defineProperty(c.prototype, Symbol.toStringTag, { value: name, configurable: true });
const mixin = (c, o) => { const d = getOwnPropertyDescriptors(o); for (const k of Reflect.ownKeys(d)) { d[k].enumerable = false; } defineProperties(c.prototype, d); };
const illegal = () => { throw new TypeError("Illegal constructor"); };
const later = f => queueMicrotask(f);
const report = sys.report;
const guard = (f, self, ...a) => { try { return f.apply(self, a); } catch (e) { report(e); } };

// ── errors ──
const codes = { IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5, NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9, InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15, SecurityError: 18, NetworkError: 19, AbortError: 20, URLMismatchError: 21, QuotaExceededError: 22, TimeoutError: 23, DataCloneError: 25 };
class DOMException extends Error {
  #name;
  constructor(message = "", name = "Error") { super(message); this.#name = typeof name === "object" ? name.name ?? "Error" : String(name); }
  get name() { return this.#name; }
  get code() { return codes[this.#name] || 0; }
}
for (const k in codes) { const n = k.replace(/Error$/, "").replace(/([a-z])([A-Z])/g, "$1_$2").toUpperCase() + "_ERR"; defineProperty(DOMException, n, { value: codes[k], enumerable: true }); }
sys.setDOMException((name, message) => new DOMException(message, name));

// ── events ──
let trustedInit = false;
class Event {
  constructor(type, init) {
    if (arguments.length === 0) throw new TypeError(`Failed to construct '${new.target.name}': 1 argument required, but only 0 present.`);
    this[S] = { type: String(type), bubbles: !!init?.bubbles, cancelable: !!init?.cancelable, composed: !!init?.composed, target: null, current: null, related: null, phase: 0, stop: false, stopNow: false, prevented: false, passive: false, path: null, time: performance.now(), trusted: trustedInit };
  }
  get type() { return this[S].type; }
  get bubbles() { return this[S].bubbles; }
  get cancelable() { return this[S].cancelable; }
  get composed() { return this[S].composed; }
  get target() { return this[S].target; }
  get srcElement() { return this[S].target; }
  get currentTarget() { return this[S].current; }
  get eventPhase() { return this[S].phase; }
  get defaultPrevented() { return this[S].prevented; }
  get timeStamp() { return this[S].time; }
  get isTrusted() { return this[S].trusted; }
  get returnValue() { return !this[S].prevented; }
  set returnValue(v) { if (!v) this.preventDefault(); }
  get cancelBubble() { return this[S].stop; }
  set cancelBubble(v) { if (v) this[S].stop = true; }
  preventDefault() { const s = this[S]; if (s.cancelable && !s.passive) s.prevented = true; }
  stopPropagation() { this[S].stop = true; }
  stopImmediatePropagation() { this[S].stop = this[S].stopNow = true; }
  composedPath() { const s = this[S]; if (!s.path || !s.current) return []; const mine = closedRoots(s.current); return s.path.map(p => p.node).filter(n => closedRoots(n).every(r => mine.includes(r))); }
  initEvent(type, b, c) { const s = this[S]; if (s.phase) return; s.type = String(type); s.bubbles = !!b; s.cancelable = !!c; s.prevented = s.stop = s.stopNow = false; }
}
[["NONE", 0], ["CAPTURING_PHASE", 1], ["AT_TARGET", 2], ["BUBBLING_PHASE", 3]].forEach(([k, v]) => { for (const o of [Event, Event.prototype]) defineProperty(o, k, { value: v, enumerable: true }); });
expose(Event);
/** Event subclass whose init dictionary members become read-only attributes. */
const eventClass = (name, Base, fields, extra) => {
  const C = { [name]: class extends Base { constructor(type, init) { super(type, init); const d = this[D] || (this[D] = create(null)); for (const k in fields) d[k] = init && init[k] !== undefined ? init[k] : fields[k]; } } }[name];
  for (const k in fields) defineProperty(C.prototype, k, { get() { return this[D]?.[k]; }, enumerable: true, configurable: true });
  if (extra) mixin(C, extra);
  expose(C);
  return C;
};
const CustomEvent = eventClass("CustomEvent", Event, { detail: null }, { initCustomEvent(t, b, c, d) { this.initEvent(t, b, c); this[D].detail = d; } });
const UIEvent = eventClass("UIEvent", Event, { view: null, detail: 0, which: 0, sourceCapabilities: null }, { initUIEvent(t, b, c, view = null, detail = 0) { this.initEvent(t, b, c); assign(this[D], { view, detail }); } });
const modifiers = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
const modifierState = { getModifierState(k) { return !!{ Control: this.ctrlKey, Shift: this.shiftKey, Alt: this.altKey, Meta: this.metaKey }[k]; } };
const MouseEvent = eventClass("MouseEvent", UIEvent, { screenX: 0, screenY: 0, clientX: 0, clientY: 0, ...modifiers, button: 0, buttons: 0, relatedTarget: null, movementX: 0, movementY: 0 }, {
  ...modifierState,
  get x() { return this.clientX; }, get y() { return this.clientY; },
  get pageX() { return this.clientX + window.scrollX; }, get pageY() { return this.clientY + window.scrollY; },
  get offsetX() { const t = this.target; return t?.getBoundingClientRect ? this.clientX - t.getBoundingClientRect().left - (t.clientLeft || 0) : this.pageX; },
  get offsetY() { const t = this.target; return t?.getBoundingClientRect ? this.clientY - t.getBoundingClientRect().top - (t.clientTop || 0) : this.pageY; },
  get layerX() { return this.offsetX; }, get layerY() { return this.offsetY; },
  initMouseEvent(t, b, c, view, detail, sx, sy, cx, cy, ctrl, alt, shift, meta, button, rel) { this.initEvent(t, b, c); assign(this[D], { view, detail, screenX: sx, screenY: sy, clientX: cx, clientY: cy, ctrlKey: ctrl, altKey: alt, shiftKey: shift, metaKey: meta, button, relatedTarget: rel }); },
});
const PointerEvent = eventClass("PointerEvent", MouseEvent, { pointerId: 0, width: 1, height: 1, pressure: 0, tangentialPressure: 0, tiltX: 0, tiltY: 0, twist: 0, pointerType: "", isPrimary: false }, { getCoalescedEvents() { return [this]; }, getPredictedEvents() { return []; } });
const WheelEvent = eventClass("WheelEvent", MouseEvent, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 });
eventClass("DragEvent", MouseEvent, { dataTransfer: null });
eventClass("KeyboardEvent", UIEvent, { key: "", code: "", location: 0, repeat: false, isComposing: false, charCode: 0, keyCode: 0, ...modifiers }, modifierState);
eventClass("InputEvent", UIEvent, { data: null, inputType: "", isComposing: false, dataTransfer: null }, { getTargetRanges() { return []; } });
eventClass("CompositionEvent", UIEvent, { data: "" });
eventClass("FocusEvent", UIEvent, { relatedTarget: null });
eventClass("TouchEvent", UIEvent, { touches: [], targetTouches: [], changedTouches: [], ...modifiers });
const MessageEvent = eventClass("MessageEvent", Event, { data: null, origin: "", lastEventId: "", source: null, ports: [] });
const ErrorEvent = eventClass("ErrorEvent", Event, { message: "", filename: "", lineno: 0, colno: 0, error: undefined });
const PromiseRejectionEvent = eventClass("PromiseRejectionEvent", Event, { promise: undefined, reason: undefined });
const ProgressEvent = eventClass("ProgressEvent", Event, { lengthComputable: false, loaded: 0, total: 0 });
eventClass("HashChangeEvent", Event, { oldURL: "", newURL: "" });
eventClass("PopStateEvent", Event, { state: null });
eventClass("PageTransitionEvent", Event, { persisted: false });
eventClass("TransitionEvent", Event, { propertyName: "", elapsedTime: 0, pseudoElement: "" });
eventClass("FontFaceSetLoadEvent", Event, { fontfaces: [] });
eventClass("AnimationPlaybackEvent", Event, { currentTime: null, timelineTime: null });
eventClass("AnimationEvent", Event, { animationName: "", elapsedTime: 0, pseudoElement: "" });
eventClass("StorageEvent", Event, { key: null, oldValue: null, newValue: null, url: "", storageArea: null });
eventClass("CloseEvent", Event, { wasClean: false, code: 0, reason: "" });
eventClass("SubmitEvent", Event, { submitter: null });
eventClass("FormDataEvent", Event, { formData: null });
eventClass("ToggleEvent", Event, { oldState: "", newState: "", source: null });
eventClass("CommandEvent", Event, { source: null, command: "" });
eventClass("ClipboardEvent", Event, { clipboardData: null });
eventClass("MediaQueryListEvent", Event, { media: "", matches: false });
eventClass("SecurityPolicyViolationEvent", Event, { blockedURI: "", violatedDirective: "" });
eventClass("BeforeUnloadEvent", Event, {});

const isNode = o => sys.isNode(o);
/** Closed shadow roots around a node; they hide it from listeners outside. */
const closedRoots = n => { const v = []; if (isNode(n)) for (let r = sys.root(n); sys.isShadow(r); r = sys.root(r.host)) if (r[D]?.mode === "closed") v.push(r); return v; };
/** Parent in the event path: assigned slot, then parent, then shadow host. */
const eventPath = (target, composed) => {
  const path = [{ node: target, target }];
  if (!isNode(target)) return path;
  let n = target, t = target;
  for (;;) {
    const slot = sys.slotOf(n);
    if (slot) { n = slot; }
    else {
      const p = sys.parent(n);
      if (p) n = p;
      else if (sys.isShadow(n)) {
        if (!composed && n === sys.root(target)) return path;
        n = n.host;
        if (sys.root(t) !== sys.root(n)) t = n;
      } else break;
    }
    path.push({ node: n, target: t });
  }
  if (n === document) path.push({ node: window, target: t });
  return path;
};
const invoke = (node, ev, s, capture) => {
  s.current = node;
  const h = node[L]?.[s.type];
  if (h) for (const l of h.slice()) {
    if (l.capture !== capture || l.removed) continue;
    if (l.once) remove(node, s.type, l);
    s.passive = l.passive;
    const before = window.event; window.event = ev;
    try {
      const f = l.callback;
      if (l.handler) { const r = f.call(node, ...(s.type === "error" && node === window && ev instanceof ErrorEvent ? [ev.message, ev.filename, ev.lineno, ev.colno, ev.error] : [ev])); if (s.type === "error" && node === window ? r === true : r === false) ev.preventDefault(); else if (s.type === "beforeunload" && r != null) ev.preventDefault(); }
      else if (typeof f === "function") f.call(node, ev);
      else if (typeof f.handleEvent === "function") f.handleEvent(ev);
      else throw new TypeError("EventListener.handleEvent is not a function");
    } catch (e) { report(e); }
    window.event = before;
    s.passive = false;
    if (s.stopNow) return;
  }
};
const remove = (node, type, l) => { l.removed = true; const a = node[L][type], i = a.indexOf(l); if (i >= 0) a.splice(i, 1); };
const dispatch = (target, ev) => {
  const s = ev[S];
  if (s.phase) throw new DOMException("The event is already being dispatched.", "InvalidStateError");
  const path = s.path = eventPath(target, s.composed);
  if (s.type === "load" && path.length > 1) path.pop();
  // Content attribute handlers are compiled the first time they could run.
  for (const p of path) sys.isElement(p.node) && attributeHandler(p.node, s.type);
  for (let i = path.length - 1; i >= 0 && !s.stop; i--) { const p = path[i]; s.target = p.target; s.phase = p.node === p.target ? 2 : 1; invoke(p.node, ev, s, true); }
  for (let i = 0; i < path.length && !s.stop; i++) { const p = path[i]; const at = p.node === p.target; if (!at && !s.bubbles) continue; s.target = p.target; s.phase = at ? 2 : 3; invoke(p.node, ev, s, false); }
  s.phase = 0; s.current = null; s.stop = s.stopNow = false;
  return !s.prevented;
};
// Whoever listens to scrolling on the whole page only watches it, unless they say so.
const isLazy = t => t === "touchstart" || t === "touchmove" || t === "wheel" || t === "mousewheel";
const isRoot = o => { if (o === window || o === document) return true; if (!sys.isElement(o)) return false; const h = sys.docElement(document); return o === h || o === child(h, "body"); };
class EventTarget {
  addEventListener(type, callback, options) {
    if (callback == null) return;
    const self = this ?? window, o = typeof options === "object" && options ? options : { capture: !!options };
    if (o.signal?.aborted) return;
    type = String(type);
    const all = self[L] || (self[L] = create(null)), list = all[type] || (all[type] = []), capture = !!o.capture;
    if (list.some(l => l.callback === callback && l.capture === capture && !l.handler)) return;
    const l = { callback, capture, once: !!o.once, passive: o.passive === undefined ? isLazy(type) && isRoot(self) : !!o.passive, handler: false, removed: false };
    list.push(l);
    if (o.signal) o.signal.addEventListener("abort", () => l.removed || remove(self, type, l), { once: true });
  }
  removeEventListener(type, callback, options) {
    const self = this ?? window, capture = typeof options === "object" && options ? !!options.capture : !!options;
    const l = self[L]?.[type]?.find(l => l.callback === callback && l.capture === capture && !l.handler);
    if (l) remove(self, String(type), l);
  }
  dispatchEvent(ev) {
    if (!(ev instanceof Event)) throw new TypeError("Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.");
    const self = this ?? window;
    ev[S].trusted = false;
    if (ev.type === "click" && sys.isElement(self) && ev instanceof MouseEvent) return clickWith(self, ev);
    return dispatch(self, ev);
  }
}
expose(EventTarget);
// ── top layer: popovers and modal dialogs ──
const popoverType = el => { const v = sys.attr(el, "popover")?.toLowerCase(); return v == null ? null : v === "" || v === "auto" ? "auto" : v === "hint" ? "hint" : "manual"; };
// Elements in full screen. The window answers later, and it may also end this by itself.
let fullWaits = [], fullLeaves = [], fullKind = "", filled = false;
const connected = n => { let r = sys.root(n); while (sys.isShadow(r)) r = sys.root(sys.host(r)); return r === document; };
const fullIn = root => { let n = sys.fullList().at(-1); while (n && sys.root(n) !== root) { const r = sys.root(n); if (!sys.isShadow(r)) return null; n = sys.host(r); } return n ?? null; };
// Events come after whoever waits for the promise.
const fullEvent = (n, type) => { const t = fullKind + type; setTask(() => fire(n && connected(n) ? n : document, t, Event, { bubbles: true, composed: true })); };
const fullDenied = (w, why) => { fullKind = w.kind; w.no(new TypeError(why)); fullEvent(w.el, "fullscreenerror"); };
const goFull = (el, kind) => new Promise((ok, no) => {
  const why = sys.askFull(el), w = { el, kind, ok, no };
  if (why) setTask(() => fullDenied(w, why)); else fullWaits.push(w);
});
const leaveFull = () => new Promise((ok, no) => {
  const l = sys.fullList(), el = l.at(-1);
  if (!el) no(new TypeError("Document not active"));
  else if (l.length === 1) { fullLeaves.push(ok); sys.leaveFull(); }
  else { sys.setFull(el, false); setTask(() => { ok(); fullEvent(el, "fullscreenchange"); }); }
});
sys.setFullscreen((on, frame) => {
  const waits = fullWaits, leaves = fullLeaves, l = sys.fullList();
  fullWaits = []; fullLeaves = [];
  if (!on) {
    for (const n of l) sys.setFull(n, false);
    if (filled) { filled = false; fullEvent(l.at(-1), "fullscreenchange"); }
  }
  for (const w of frame ? [{ el: frame, kind: "", ok() { } }, ...waits] : waits) {
    if (!on || !connected(w.el)) { fullDenied(w, "Fullscreen request denied"); continue; }
    for (const p of sys.topList().reverse()) if (sys.top(p) === 1 && popoverType(p) !== "manual" && !holds(p, w.el)) hidePopover(p);
    sys.setFull(w.el, true); filled = true; fullKind = w.kind;
    w.ok(); fullEvent(w.el, "fullscreenchange");
  }
  for (const f of leaves) f();
});
const popoverNeeded = el => { if (popoverType(el) === null) throw new DOMException("The element does not have a valid 'popover' attribute.", "NotSupportedError"); };
const before = new WeakMap();
const toggling = (el, oldState, newState) => fire(el, "beforetoggle", ToggleEvent, { cancelable: newState === "open", oldState, newState });
/** Several changes before the task runs are reported as one. */
const toggled = (el, oldState, newState) => { const p = before.get(el) || {}; before.set(el, p); if (p.task) { clearTimeout(p.task); oldState = p.from; } p.from = oldState; p.task = setTimeout(() => { p.task = 0; fire(el, "toggle", ToggleEvent, { oldState, newState }); }, 0); };
const holds = (a, n) => { for (; n; n = sys.parent(n) ?? n.host) if (n === a) return true; return false; };
const focusInside = el => { const t = el.hasAttribute("autofocus") ? el : el.querySelector("[autofocus]"); if (t) t.focus(); return !!t; };
const refocus = (el, p) => { const f = p?.focus; if (p) p.focus = null; if (f?.isConnected && holds(el, sys.active())) f.focus({ preventScroll: true }); };
const showPopover = (el, source) => {
  popoverNeeded(el);
  if (!el.isConnected || sys.top(el)) throw new DOMException("The popover is already open or is not connected.", "InvalidStateError");
  if (!toggling(el, "closed", "open") || !el.isConnected || sys.top(el)) return;
  const type = popoverType(el), focus = sys.active();
  if (type !== "manual") dismiss(el, source, type === "hint");
  sys.setTop(el, 1);
  before.set(el, Object.assign(before.get(el) || {}, { focus, source }));
  focusInside(el);
  toggled(el, "closed", "open");
};
const hidePopover = (el, quiet) => {
  if (sys.top(el) !== 1) return;
  const list = sys.topList();
  if (popoverType(el) !== "manual") for (const p of list.slice(list.indexOf(el) + 1).reverse()) if (sys.top(p) === 1 && popoverType(p) !== "manual") hidePopover(p, quiet);
  toggling(el, "open", "closed");
  if (sys.top(el) !== 1) return;
  sys.setTop(el, 0);
  if (!quiet) refocus(el, before.get(el));
  toggled(el, "open", "closed");
};
/** Closes light-dismissable popovers down to the one that holds `n` or was opened from inside it. */
const dismiss = (n, source, hints) => {
  for (const p of sys.topList().reverse()) {
    if (sys.top(p) === 2) return;
    const t = popoverType(p);
    if (t === "manual" || hints && t !== "hint") continue;
    if (holds(p, n) || source && holds(p, source)) return;
    hidePopover(p, true);
  }
};
const pointerDismiss = (el, x, y) => {
  const b = el.closest?.("[popovertarget],[commandfor]"), own = b && targetOf(b);
  dismiss(own && sys.top(own) === 1 ? own : el);
  const d = sys.topList().at(-1);
  if (d && d === el && sys.top(d) === 2 && d.closedBy === "any") { const r = d.getBoundingClientRect(); if (x < r.left || x >= r.right || y < r.top || y >= r.bottom) d.requestClose(); }
};
/** Escape closes what is on top; true when there was something. */
const escapeTop = () => {
  for (const p of sys.topList().reverse()) {
    if (sys.top(p) === 2) { if (p.closedBy !== "none") p.requestClose(); return true; }
    if (popoverType(p) !== "manual") { hidePopover(p); return true; }
  }
  return false;
};
const targetOf = b => { return (sys.hasAttr(b, "commandfor") ? b.commandForElement : b.popoverTargetElement) ?? null; };
const invokeTarget = el => {
  const b = el.closest?.("button[commandfor],button[popovertarget],input[popovertarget]");
  if (!b || sys.disabled(b)) return;
  const t = targetOf(b);
  if (!t) return;
  if (sys.hasAttr(b, "commandfor")) {
    const c = b.command;
    if (!c || !fire(t, "command", CommandEvent, { cancelable: true, source: b, command: c })) return;
    const open = sys.top(t);
    if (c === "show-modal") { if (!t.open) t.showModal?.(); }
    else if (c === "close") t.open && t.close?.(b.value || undefined);
    else if (c === "request-close") t.open && t.requestClose?.(b.value || undefined);
    else if (popoverType(t) !== null) { if (open === 1 && c !== "show-popover") hidePopover(t); else if (!open && /^(show|toggle)-popover$/.test(c)) showPopover(t, b); }
    return;
  }
  if (popoverType(t) === null) return;
  const open = sys.top(t) === 1, action = b.popoverTargetAction;
  if (open && action !== "show") hidePopover(t); else if (!open && action !== "hide") showPopover(t, b);
};
/** Click with activation behavior; checkboxes flip before their handlers run. */
const clickWith = (el, ev) => {
  const undo = sys.preActivate(el), go = dispatch(el, ev);
  if (go) { invokeTarget(el); const c = sys.postActivate(el, undo); if (c) for (const t of ["input", "change"]) fire(c, t, Event, { bubbles: true, composed: t === "input" }); }
  else sys.undoActivate(undo);
  return go;
};
const fire = (target, type, C = Event, init) => { trustedInit = true; let e; try { e = new C(type, init); } finally { trustedInit = false; } return dispatch(target, e); };
sys.setFire((target, type, cls, init) => { const C = globals[cls] || Event; if (type === "click") { trustedInit = true; const e = new C(type, init); trustedInit = false; return clickWith(target, e); }
  const go = fire(target, type, C, init);
  if (type === "pointerdown") pointerDismiss(target, init.clientX, init.clientY);
  if (go && type === "keydown" && init.key === "Escape" && escapeTop()) return false;
  return go;
});

// `on…` attributes: accessor pair plus lazily compiled content attributes.
const setHandler = (o, type, f) => {
  const all = o[L] || (o[L] = create(null)), list = all[type] || (all[type] = []);
  const h = list.find(l => l.handler);
  if (typeof f !== "function" && (typeof f !== "object" || f === null)) { if (h) remove(o, type, h); return; }
  if (h) h.callback = f; else list.push({ callback: f, capture: false, once: false, passive: false, handler: true, removed: false });
};
const attributeHandler = (el, type) => {
  const src = sys.attr(el, "on" + type);
  if (src === null) return;
  const cache = el[H] || (el[H] = create(null));
  if (cache[type] === src) return;
  cache[type] = src;
  const owner = bodyHandlers.has(type) && (el.localName === "body" || el.localName === "frameset") ? window : el;
  try { setHandler(owner, type, sys.compileHandler(src, el, type === "error")); } catch (e) { report(e); }
};
const events = (C, list) => { for (const t of list.split(" ")) defineProperty(C.prototype ?? C, "on" + t, { get() { const o = this ?? window; if (sys.isElement(o)) attributeHandler(o, t); return o[L]?.[t]?.find(l => l.handler)?.callback ?? null; }, set(f) { const o = this ?? window; if (sys.isElement(o)) { const c = o[H] || (o[H] = create(null)); c[t] = sys.attr(o, "on" + t) ?? c[t]; } setHandler(o, t, f); }, enumerable: true, configurable: true }); };
const globalEvents = "abort animationcancel animationend animationiteration animationstart auxclick beforeinput beforetoggle blur cancel canplay canplaythrough change click close contextmenu copy cuechange cut dblclick drag dragend dragenter dragleave dragover dragstart drop durationchange emptied ended error focus formdata gotpointercapture input invalid keydown keypress keyup load loadeddata loadedmetadata loadstart lostpointercapture mousedown mouseenter mouseleave mousemove mouseout mouseover mouseup paste pause play playing pointercancel pointerdown pointerenter pointerleave pointermove pointerout pointerover pointerup progress ratechange reset resize scroll scrollend securitypolicyviolation seeked seeking select selectionchange selectstart slotchange stalled submit suspend timeupdate toggle touchcancel touchend touchmove touchstart transitioncancel transitionend transitionrun transitionstart volumechange waiting wheel";
const windowEvents = "afterprint beforeprint beforeunload hashchange languagechange message messageerror offline online pagehide pageshow popstate rejectionhandled storage unhandledrejection unload";
const bodyHandlers = new Set((windowEvents + " blur error focus load resize scroll").split(" "));

class AbortSignal extends EventTarget {
  constructor(k) { super(); if (k !== S) illegal(); this[S] = { aborted: false, reason: undefined }; }
  get aborted() { return this[S].aborted; }
  get reason() { return this[S].reason; }
  throwIfAborted() { if (this.aborted) throw this.reason; }
  static abort(reason) { const s = new AbortSignal(S); abort(s, reason); return s; }
  static timeout(ms) { const s = new AbortSignal(S); setTimeout(() => abort(s, new DOMException("signal timed out", "TimeoutError")), ms); return s; }
  static any(list) { const s = new AbortSignal(S); for (const x of list) { if (x.aborted) { abort(s, x.reason); break; } x.addEventListener("abort", () => abort(s, x.reason), { once: true }); } return s; }
}
const abort = (s, reason) => { if (s.aborted) return; s[S].aborted = true; s[S].reason = reason !== undefined ? reason : new DOMException("signal is aborted without reason", "AbortError"); fire(s, "abort"); };
events(AbortSignal, "abort");
class AbortController { constructor() { this[S] = new AbortSignal(S); } get signal() { return this[S]; } abort(r) { abort(this[S], r); } }
expose(AbortSignal, AbortController);

// ── node classes ──
class Node extends EventTarget {
  constructor() { super(); illegal(); }
  getRootNode(o) { let r = sys.root(this); while (o?.composed && sys.isShadow(r)) r = sys.root(r.host); return r; }
  isSameNode(n) { return n === this; }
  isEqualNode(n) { return !!n && n.nodeType === this.nodeType && (n.nodeType === 1 ? n.outerHTML === this.outerHTML : n.nodeType === 11 ? [...n.childNodes].length === this.childNodes.length && [...n.childNodes].every((c, i) => c.isEqualNode(this.childNodes[i])) : n.nodeValue === this.nodeValue); }
  get baseURI() { return document.baseURI; }
  lookupNamespaceURI() { return "http://www.w3.org/1999/xhtml"; } lookupPrefix() { return null; }
  isDefaultNamespace() { return true; }
}
mixin(Node, sys.Node);
"ELEMENT ATTRIBUTE TEXT CDATA_SECTION ENTITY_REFERENCE ENTITY PROCESSING_INSTRUCTION COMMENT DOCUMENT DOCUMENT_TYPE DOCUMENT_FRAGMENT NOTATION".split(" ").forEach((n, i) => { for (const o of [Node, Node.prototype]) defineProperty(o, n + "_NODE", { value: i + 1, enumerable: true }); });
"DISCONNECTED PRECEDING FOLLOWING CONTAINS CONTAINED_BY IMPLEMENTATION_SPECIFIC".split(" ").forEach((n, i) => { for (const o of [Node, Node.prototype]) defineProperty(o, "DOCUMENT_POSITION_" + n, { value: 1 << i, enumerable: true }); });
/** Strings become text nodes; several items become one fragment. */
const nodesOf = items => { if (items.length === 1) return isNode(items[0]) ? items[0] : document.createTextNode(items[0]); const f = document.createDocumentFragment(); for (const i of items) f.appendChild(isNode(i) ? i : document.createTextNode(i)); return f; };
const childNode = {
  remove() { const p = sys.parent(this); if (p) p.removeChild(this); },
  before(...n) { const p = sys.parent(this); if (p) { let r = this.previousSibling; while (r && n.includes(r)) r = r.previousSibling; const f = nodesOf(n); p.insertBefore(f, r ? r.nextSibling : p.firstChild); } },
  after(...n) { const p = sys.parent(this); if (p) { let r = this.nextSibling; while (r && n.includes(r)) r = r.nextSibling; p.insertBefore(nodesOf(n), r); } },
  replaceWith(...n) { const p = sys.parent(this); if (p) { let r = this.nextSibling; while (r && n.includes(r)) r = r.nextSibling; const f = nodesOf(n); if (sys.parent(this) === p) p.replaceChild(f, this); else p.insertBefore(f, r); } },
};
const parentNode = {
  append(...n) { this.appendChild(nodesOf(n)); },
  prepend(...n) { this.insertBefore(nodesOf(n), this.firstChild); },
  replaceChildren(...n) { const f = n.length ? nodesOf(n) : null; if (f) sys.fits(this, f); while (this.firstChild) this.removeChild(this.firstChild); if (f) this.appendChild(f); },
};
class CharacterData extends Node {
  substringData(o, n) { return this.data.substr(o, n); }
  appendData(s) { this.data += s; }
  insertData(o, s) { const d = this.data; this.data = d.slice(0, o) + s + d.slice(o); }
  deleteData(o, n) { const d = this.data; this.data = d.slice(0, o) + d.slice(o + n); }
  replaceData(o, n, s) { const d = this.data; this.data = d.slice(0, o) + s + d.slice(o + n); }
}
mixin(CharacterData, sys.CharacterData); mixin(CharacterData, childNode);
class Text extends CharacterData {
  constructor(d = "") { return document.createTextNode(d); }
  splitText(o) { const t = document.createTextNode(this.data.slice(o)); this.data = this.data.slice(0, o); if (sys.parent(this)) sys.parent(this).insertBefore(t, this.nextSibling); return t; }
  get wholeText() { return this.data; }
  get assignedSlot() { return openSlot(this); }
}
class Comment extends CharacterData { constructor(d = "") { return document.createComment(d); } }
class CDATASection extends Text { }
class DocumentType extends Node { get name() { return "html"; } get publicId() { return ""; } get systemId() { return ""; } }
class DocumentFragment extends Node { constructor() { return document.createDocumentFragment(); } getElementById(id) { return sys.byId(this, String(id)); } }
mixin(DocumentFragment, sys.ParentNode); mixin(DocumentFragment, parentNode);
const openSlot = n => { const s = sys.slotOf(n); return s && sys.root(s).mode === "open" ? s : null; };

class Attr extends Node {
  constructor(el, name, value) { return setPrototypeOf({ [S]: { el, name, value } }, Attr.prototype); }
  get name() { return this[S].name; } get localName() { return this[S].name.split(":").pop(); } get nodeName() { return this[S].name; }
  get value() { const s = this[S]; return s.el ? sys.attr(s.el, s.name) ?? s.value : s.value; }
  set value(v) { const s = this[S]; s.value = String(v); if (s.el) s.el.setAttribute(s.name, v); }
  get nodeValue() { return this.value; } get textContent() { return this.value; }
  get ownerElement() { return this[S].el; } get specified() { return true; } get nodeType() { return 2; } get namespaceURI() { return null; } get prefix() { return null; }
}
class NamedNodeMap {
  constructor(el) {
    this[S] = el;
    return new Proxy(this, {
      get(t, k, r) { if (typeof k === "string") { if (/^\d+$/.test(k)) return t.item(+k) ?? undefined; if (!(k in t)) return t.getNamedItem(k) ?? undefined; } const v = Reflect.get(t, k, t); return typeof v === "function" ? v.bind(t) : v; },
      has: (t, k) => /^\d+$/.test(String(k)) ? +k < t.length : k in t || sys.hasAttr(el, String(k)),
      ownKeys: t => t[S].getAttributeNames().map((_, i) => String(i)),
      getOwnPropertyDescriptor: (t, k) => /^\d+$/.test(String(k)) && +k < t.length ? { value: t.item(+k), enumerable: true, configurable: true } : undefined,
    });
  }
  get length() { return this[S].getAttributeNames().length; }
  item(i) { const n = this[S].getAttributeNames()[i]; return n === undefined ? null : new Attr(this[S], n); }
  getNamedItem(n) { return sys.hasAttr(this[S], n) ? new Attr(this[S], n) : null; }
  setNamedItem(a) { this[S].setAttribute(a.name, a.value); return null; }
  removeNamedItem(n) { const a = this.getNamedItem(n); this[S].removeAttribute(n); return a; }
  *[Symbol.iterator]() { for (const n of this[S].getAttributeNames()) yield new Attr(this[S], n); }
}
const rectOf = a => new DOMRect(a[0], a[1], a[2], a[3]);
class DOMRectReadOnly {
  constructor(x = 0, y = 0, width = 0, height = 0) { this.x = x; this.y = y; this.width = width; this.height = height; }
  get left() { return Math.min(this.x, this.x + this.width); } get top() { return Math.min(this.y, this.y + this.height); }
  get right() { return Math.max(this.x, this.x + this.width); } get bottom() { return Math.max(this.y, this.y + this.height); }
  toJSON() { const { x, y, width, height, top, right, bottom, left } = this; return { x, y, width, height, top, right, bottom, left }; }
  static fromRect(r = {}) { return new this(r.x, r.y, r.width, r.height); }
}
class DOMRect extends DOMRectReadOnly { }
class DOMPoint { constructor(x = 0, y = 0, z = 0, w = 1) { assign(this, { x, y, z, w }); } static fromPoint(p) { return new DOMPoint(p.x, p.y, p.z, p.w); } }
class DOMMatrixReadOnly {
  constructor(m) { let v = [1, 0, 0, 1, 0, 0]; if (Array.isArray(m)) v = m.length === 16 ? [m[0], m[1], m[4], m[5], m[12], m[13]] : m; else if (typeof m === "string" && m.startsWith("matrix(")) v = m.slice(7, -1).split(",").map(Number); [this.a, this.b, this.c, this.d, this.e, this.f] = v; }
  get is2D() { return true; } get m11() { return this.a; } get m12() { return this.b; } get m21() { return this.c; } get m22() { return this.d; } get m41() { return this.e; } get m42() { return this.f; }
  get isIdentity() { return this.a === 1 && !this.b && !this.c && this.d === 1 && !this.e && !this.f; }
  multiply(o) { return new DOMMatrix([this.a * o.a + this.c * o.b, this.b * o.a + this.d * o.b, this.a * o.c + this.c * o.d, this.b * o.c + this.d * o.d, this.a * o.e + this.c * o.f + this.e, this.b * o.e + this.d * o.f + this.f]); }
  translate(x = 0, y = 0) { return this.multiply(new DOMMatrix([1, 0, 0, 1, x, y])); }
  scale(x = 1, y = x) { return this.multiply(new DOMMatrix([x, 0, 0, y, 0, 0])); }
  rotate(d = 0) { const r = d * Math.PI / 180; return this.multiply(new DOMMatrix([Math.cos(r), Math.sin(r), -Math.sin(r), Math.cos(r), 0, 0])); }
  inverse() { const { a, b, c, d, e, f } = this, t = a * d - b * c; return new DOMMatrix([d / t, -b / t, -c / t, a / t, (c * f - d * e) / t, (b * e - a * f) / t]); }
  transformPoint(p) { return new DOMPoint(this.a * p.x + this.c * p.y + this.e, this.b * p.x + this.d * p.y + this.f); }
  toString() { return `matrix(${this.a}, ${this.b}, ${this.c}, ${this.d}, ${this.e}, ${this.f})`; }
}
class DOMMatrix extends DOMMatrixReadOnly { }
class DOMPointReadOnly extends DOMPoint { }
expose(DOMRectReadOnly, DOMRect, DOMPoint, DOMPointReadOnly, DOMMatrixReadOnly, DOMMatrix);

const lowerName = (el, n) => sys.isHTML(el) ? String(n).toLowerCase() : String(n);
class Element extends Node {
  get attributes() { return this[D]?.attributes ?? ((this[D] || (this[D] = create(null))).attributes = new NamedNodeMap(this)); }
  get prefix() { return null; }
  get slot() { return sys.attr(this, "slot") ?? ""; } set slot(v) { sys.setAttr(this, "slot", v); }
  get part() { return sys.tokens(this, "part"); } set part(v) { sys.setAttr(this, "part", v); }
  get assignedSlot() { return openSlot(this); }
  get shadowRoot() { const s = sys.shadow(this); return s && s.mode === "open" ? s : null; }
  attachShadow(init) { if (!init || !["open", "closed"].includes(init.mode)) throw new TypeError("Failed to execute 'attachShadow' on 'Element': The provided value is not a valid enum value of type ShadowRootMode."); const s = sys.attachShadow(this, init.mode === "closed"); s[D] = { mode: init.mode, delegatesFocus: !!init.delegatesFocus, slotAssignment: init.slotAssignment || "named" }; return s; }
  toggleAttribute(n, force) { if (sys.hasAttr(this, lowerName(this, n))) { if (force) return true; sys.removeAttr(this, n); return false; } if (force === false) return false; sys.setAttr(this, n, ""); return true; }
  getAttributeNS(ns, n) { return this.getAttribute(n); } hasAttributeNS(ns, n) { return this.hasAttribute(n); } removeAttributeNS(ns, n) { sys.removeAttr(this, n); }
  setAttributeNS(ns, n, v) { sys.setAttr(this, n, v); }
  getAttributeNode(n) { return this.attributes.getNamedItem(lowerName(this, n)); } setAttributeNode(a) { return this.attributes.setNamedItem(a); } removeAttributeNode(a) { sys.removeAttr(this, a.name); return a; }
  getAttributeNodeNS(ns, n) { return this.getAttributeNode(n); }
  hasAttributes() { return this.getAttributeNames().length > 0; }
  getBoundingClientRect() { return rectOf(sys.rect(this)); }
  getClientRects() { const r = sys.rects(this), l = []; for (let i = 0; i < r.length; i += 4) l[l.length] = new DOMRect(r[i], r[i + 1], r[i + 2], r[i + 3]); return listOf(DOMRectList, l); }
  insertAdjacentElement(w, n) { if (!(n instanceof Element)) throw new TypeError("parameter 2 is not of type 'Element'."); return adjacent(this, w, n); }
  insertAdjacentText(w, t) { adjacent(this, w, document.createTextNode(t)); }
  scrollIntoView(o) { sys.scrollIntoView(this, o === false ? "end" : (o && o.block) || "start", (o && o.inline) || "nearest"); }
  scrollIntoViewIfNeeded() { sys.scrollIntoView(this, "nearest", "nearest"); }
  scroll(x, y) { scrollArgs(x, y, this.scrollLeft, this.scrollTop, (a, b) => { this.scrollLeft = a; this.scrollTop = b; }); }
  scrollTo(x, y) { this.scroll(x, y); }
  scrollBy(x, y) { if (typeof x === "object") this.scroll({ left: this.scrollLeft + (x.left || 0), top: this.scrollTop + (x.top || 0) }); else this.scroll(this.scrollLeft + x, this.scrollTop + y); }
  animate(frames, o) { const a = new Animation(new KeyframeEffect(this, frames, o)); if (typeof o === "object" && o?.id !== undefined) a.id = o.id; a.play(); return a; }
  getAnimations(o) { return animationsOf(this, o?.subtree); }
  setPointerCapture() { } releasePointerCapture() { } hasPointerCapture() { return false; }
  requestFullscreen() { return goFull(this, ""); }
  webkitRequestFullscreen() { goFull(this, "webkit").catch(() => { }); } webkitRequestFullScreen() { goFull(this, "webkit").catch(() => { }); }
  checkVisibility() { return sys.rect(this)[4] === 1; }
  computedStyleMap() { const s = getComputedStyle(this); return { get: k => ({ toString: () => s.getPropertyValue(k), value: parseFloat(s.getPropertyValue(k)) }), has: k => s.getPropertyValue(k) !== "" }; }
  setHTMLUnsafe(h) { sys.setInnerHTML(this, String(h), true); } getHTML() { return this.innerHTML; }
  get role() { return sys.attr(this, "role"); } set role(v) { v == null ? sys.removeAttr(this, "role") : sys.setAttr(this, "role", v); }
}
mixin(Element, sys.ParentNode); mixin(Element, parentNode); mixin(Element, childNode); mixin(Element, sys.Element);
for (const n of "Atomic AutoComplete Busy Checked ColCount ColIndex ColSpan Current Description Disabled Expanded HasPopup Hidden Invalid KeyShortcuts Label Level Live Modal MultiLine MultiSelectable Orientation Placeholder PosInSet Pressed ReadOnly Required RoleDescription RowCount RowIndex RowSpan Selected SetSize Sort ValueMax ValueMin ValueNow ValueText".split(" ")) defineProperty(Element.prototype, "aria" + n, { get() { return sys.attr(this, "aria-" + n.toLowerCase()); }, set(v) { v == null ? sys.removeAttr(this, "aria-" + n.toLowerCase()) : sys.setAttr(this, "aria-" + n.toLowerCase(), v); }, configurable: true, enumerable: true });
const adjacent = (el, where, n) => { switch (String(where).toLowerCase()) { case "beforebegin": sys.parent(el)?.insertBefore(n, el); break; case "afterbegin": el.insertBefore(n, el.firstChild); break; case "beforeend": el.appendChild(n); break; case "afterend": sys.parent(el)?.insertBefore(n, el.nextSibling); break; default: throw new DOMException("The value provided is not one of 'beforebegin', 'afterbegin', 'beforeend', or 'afterend'.", "SyntaxError"); } return n; };
const scrollArgs = (x, y, cx, cy, set) => { if (typeof x === "object" && x) set(x.left ?? cx, x.top ?? cy); else if (x !== undefined) set(+x || 0, +y || 0); };
class ShadowRoot extends DocumentFragment {
  get mode() { return this[D]?.mode ?? ((sys.declared(this.host) & 3) === 2 ? "closed" : "open"); } get host() { return sys.host(this); } get delegatesFocus() { return this[D]?.delegatesFocus ?? (sys.declared(this.host) & 4) !== 0; } get slotAssignment() { return "named"; }
  get activeElement() { const a = sys.active(); return a && this.contains(a) ? a : null; } get fullscreenElement() { return fullIn(this); }
  get adoptedStyleSheets() { return this[D]?.sheets ?? []; } set adoptedStyleSheets(v) { adopt(this, v); }
  get styleSheets() { return sheetList(this); }
  setHTMLUnsafe(h) { sys.setInnerHTML(this, String(h), true); } getHTML() { return this.innerHTML; }
  elementFromPoint(x, y) { return sys.elementFromPoint(x, y); } getSelection() { return selection; } getAnimations() { return this.host ? animationsOf(this.host, true) : []; }
}
mixin(ShadowRoot, { get innerHTML() { return sys.innerHTML(this); }, set innerHTML(v) { sys.setInnerHTML(this, v); } });
const adopt = (root, v) => {
  const list = Array.from(v), apply = () => sys.adopt(root, list.map(s => sheetText(s)));
  for (const s of list) { if (!(s instanceof CSSStyleSheet)) throw new TypeError("Failed to convert value to 'CSSStyleSheet'."); s[S].users.add(root); }
  (root[D] || (root[D] = create(null))).sheets = new Proxy(list, { set(t, k, x) { t[k] = x; if (k !== "length") { x[S]?.users.add(root); apply(); } return true; } });
  apply();
};

// ── custom elements ──
const definitions = new Map(), byCtor = new Map(), waiting = new Map(), upgrading = [];
class HTMLElement extends Element {
  constructor() {
    const d = byCtor.get(new.target);
    if (!d) illegal();
    const up = d.stack.at(-1);
    if (up) { if (up === S) throw new DOMException("This instance is already constructed", "InvalidStateError"); d.stack[d.stack.length - 1] = S; if (getPrototypeOf(up) !== new.target.prototype) setPrototypeOf(up, new.target.prototype); return up; }
    const el = sys.createElement(d.base || d.name, 0);
    if (d.base) sys.setAttr(el, "is", d.name);
    sys.setDefined(el);
    setPrototypeOf(el, new.target.prototype);
    return el;
  }
  focus(o) { focusBy(this, o); }
  blur() { if (sys.active() === this) focusOn(null); }
  attachInternals() { return new ElementInternals(this); }
  get innerText() { return sys.innerText(this); } set innerText(v) { const l = String(v).split("\n"); this.replaceChildren(...l.flatMap((t, i) => i ? [document.createElement("br"), t] : [t])); }
  get outerText() { return this.innerText; } set outerText(v) { this.replaceWith(v); }
  get offsetParent() { return sys.offsetParent(this); }
  get isContentEditable() { return !!this.closest("[contenteditable]:not([contenteditable=false])"); }
  get contentEditable() { return sys.attr(this, "contenteditable") ?? "inherit"; } set contentEditable(v) { sys.setAttr(this, "contenteditable", v); }
  get draggable() { return sys.attr(this, "draggable") === "true"; } set draggable(v) { sys.setAttr(this, "draggable", !!v); }
  get tabIndex() { const v = parseInt(sys.attr(this, "tabindex")); return isNaN(v) ? (sys.canFocus(this) ? 0 : -1) : v; } set tabIndex(v) { sys.setAttr(this, "tabindex", v | 0); }
  get popover() { return popoverType(this); } set popover(v) { if (v === null) sys.removeAttr(this, "popover"); else sys.setAttr(this, "popover", v); }
  showPopover(o) { showPopover(this, o?.source); }
  hidePopover() { popoverNeeded(this); hidePopover(this); }
  togglePopover(o) { popoverNeeded(this); const force = typeof o === "object" && o ? o.force : o, open = sys.top(this) === 1; if (open && force !== true) hidePopover(this); else if (!open && force !== false) showPopover(this, o?.source); return sys.top(this) === 1; }
}
mixin(HTMLElement, sys.HTMLElement);
events(HTMLElement, globalEvents); events(Element, "fullscreenchange fullscreenerror webkitfullscreenchange webkitfullscreenerror");
HTMLElement.prototype.click = function click() { if (sys.disabled(this)) return; trustedInit = true; const e = new PointerEvent("click", { bubbles: true, cancelable: true, composed: true, view: window }); trustedInit = false; clickWith(this, e); };
const focusOn = (el, quiet) => {
  const old = sys.active();
  if (old === el || (el === null && !old)) return;
  sys.focus(el, quiet);
  if (old) { fire(old, "blur", globals.FocusEvent, { composed: true, relatedTarget: el }); fire(old, "focusout", globals.FocusEvent, { bubbles: true, composed: true, relatedTarget: el }); }
  if (el && sys.active() === el) { fire(el, "focus", globals.FocusEvent, { composed: true, relatedTarget: old }); fire(el, "focusin", globals.FocusEvent, { bubbles: true, composed: true, relatedTarget: old }); }
};
const focusBy = (el, o) => { const quiet = !!o?.preventScroll; if (sys.focusTarget(el) === el) focusOn(el, quiet); };
sys.setFocus(el => focusOn(el, true));
class ElementInternals {
  constructor(el) { this[S] = el; this.states = new Set; }
  get shadowRoot() { return sys.shadow(this[S]); } get form() { return this[S].closest("form"); } get validity() { return valid; } get willValidate() { return true; } get validationMessage() { return ""; } get labels() { return []; }
  setFormValue() { } setValidity() { } checkValidity() { return true; } reportValidity() { return true; }
}
class CustomStateSet extends Set { }
expose(ElementInternals, CustomStateSet);
const upgrade = (el, d) => {
  if (sys.isDefined(el)) return;
  sys.setDefined(el);
  d.stack.push(el);
  try { const r = Reflect.construct(d.ctor, []); if (r !== el) throw new TypeError("The custom element constructor returned a different element"); }
  catch (e) { report(e); d.stack.pop(); return; }
  d.stack.pop();
  el[D] || (el[D] = create(null)); el[D].def = d;
  if (d.changed) for (const n of el.getAttributeNames()) if (d.observed.has(n)) guard(d.changed, el, n, null, sys.attr(el, n), null);
  if (d.connected && el.isConnected) guard(d.connected, el);
};
const definitionOf = el => definitions.get(sys.attr(el, "is") ?? el.localName);
/** Reactions for subtrees that entered (1), left (0) or were moved around the document. */
sys.setReactions((list, connected) => {
  for (const el of list) {
    const d = el[D]?.def;
    if (d) { const f = connected ? d.connected : d.disconnected; if (f && connected !== null && el.isConnected === connected) guard(f, el); }
    else if (connected !== false) { const d = definitionOf(el); if (d) upgrade(el, d); }
  }
}, (el, name, old, value) => { const d = el[D]?.def; if (d?.changed && d.observed.has(name)) guard(d.changed, el, name, old, value, null); });
class CustomElementRegistry {
  define(name, ctor, o) {
    if (typeof ctor !== "function") throw new TypeError("Failed to execute 'define' on 'CustomElementRegistry': parameter 2 is not of type 'Function'.");
    name = String(name);
    if (!/^[a-z][^A-Z\s/>]*-[^A-Z\s/>]*$/.test(name)) throw new DOMException(`"${name}" is not a valid custom element name`, "SyntaxError");
    if (definitions.has(name)) throw new DOMException(`the name "${name}" has already been used with this registry`, "NotSupportedError");
    if (byCtor.has(ctor)) throw new DOMException("this constructor has already been used with this registry", "NotSupportedError");
    const p = ctor.prototype;
    const d = { name, ctor, base: o?.extends, stack: [], connected: p.connectedCallback, disconnected: p.disconnectedCallback, adopted: p.adoptedCallback, changed: p.attributeChangedCallback, observed: new Set(p.attributeChangedCallback ? ctor.observedAttributes || [] : []) };
    definitions.set(name, d); byCtor.set(ctor, d);
    sys.defined(o?.extends || name);
    for (const el of sys.findCustom(document, o?.extends || name)) if (definitionOf(el) === d) upgrade(el, d);
    waiting.get(name)?.resolve(ctor); waiting.delete(name);
  }
  get(name) { return definitions.get(name)?.ctor; }
  getName(c) { return byCtor.get(c)?.name ?? null; }
  whenDefined(name) { const d = definitions.get(name); if (d) return Promise.resolve(d.ctor); let w = waiting.get(name); if (!w) waiting.set(name, w = Promise.withResolvers()); return w.promise; }
  upgrade(root) { sys.upgrade(root); }
}
const customElements = setPrototypeOf({}, CustomElementRegistry.prototype);
const make = (name, ns, o) => {
  const is = o?.is, d = ns === 0 && definitions.size ? definitions.get(is ?? name) : undefined;
  if (d && (is ? d.base === name : !d.base)) {
    if (!is) { try { const el = new d.ctor(); (el[D] || (el[D] = create(null))).def = d; return el; } catch (e) { report(e); return sys.createElement(name, 0); } }
    const el = sys.createElement(name, 0); sys.setAttr(el, "is", is); upgrade(el, d); return el;
  }
  const el = sys.createElement(name, ns);
  if (is) sys.setAttr(el, "is", is);
  return el;
};

// ── HTML elements ──
const str = "s", bool = "b", int = "i", url = "u";
const reflect = (C, spec) => {
  for (const k in spec) {
    let [type, attr = k.toLowerCase(), def] = [].concat(spec[k]);
    const get = type === bool ? function () { return sys.hasAttr(this, attr); } : type === int ? function () { const v = parseInt(sys.attr(this, attr)); return isNaN(v) ? def ?? 0 : v; } : type === url ? function () { const v = sys.attr(this, attr); return v === null ? "" : sys.resolve(v); } : function () { return sys.attr(this, attr) ?? def ?? ""; };
    const set = type === bool ? function (v) { v ? sys.setAttr(this, attr, "") : sys.removeAttr(this, attr); } : function (v) { sys.setAttr(this, attr, v); };
    defineProperty(C.prototype, k, { get, set, enumerable: true, configurable: true });
  }
};
reflect(Element, { id: str, className: [str, "class"] });
reflect(HTMLElement, { title: str, lang: str, dir: str, hidden: bool, accessKey: str, nonce: str, autofocus: bool, inert: bool, enterKeyHint: str, inputMode: str, autocapitalize: str });
reflect(HTMLElement, { translate: [bool], spellcheck: [bool] });
const tags = {};
const el = (name, tagNames, spec, members, Base = HTMLElement) => {
  const C = { [name]: class extends Base { } }[name];
  if (spec) reflect(C, spec);
  if (members) mixin(C, members);
  for (const t of tagNames.split(" ")) if (t) tags[t] = C.prototype;
  expose(C);
  return C;
};
expose(Node, CharacterData, Text, Comment, CDATASection, DocumentType, DocumentFragment, ShadowRoot, Attr, NamedNodeMap, Element, HTMLElement, CustomElementRegistry);
const urlParts = {};
for (const k of ["protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"]) defineProperty(urlParts, k, { get() { try { return new URL(this.href)[k]; } catch { return k === "protocol" ? ":" : ""; } }, set(v) { try { const u = new URL(this.href); u[k] = v; this.href = u.href; } catch { } }, enumerable: true, configurable: true });
defineProperty(urlParts, "origin", { get() { try { return new URL(this.href).origin; } catch { return ""; } }, enumerable: true, configurable: true });
const link = { href: url, target: str, download: str, ping: str, rel: str, hreflang: str, type: str, referrerPolicy: str };
el("HTMLAnchorElement", "a", link, { get text() { return this.textContent; }, set text(v) { this.textContent = v; }, toString() { return this.href; }, get relList() { return sys.tokens(this, "rel"); }, set relList(v) { sys.setAttr(this, "rel", v); } }); mixin(globals.HTMLAnchorElement, urlParts);
el("HTMLAreaElement", "area", { ...link, alt: str, coords: str, shape: str }); mixin(globals.HTMLAreaElement, urlParts);
const formMember = { get form() { return sys.formOf(this); }, get labels() { return this.id ? [...document.querySelectorAll(`label[for="${CSS.escape(this.id)}"]`)].concat(this.closest("label") ?? []) : [this.closest("label")].filter(Boolean); } };
const valid = { valid: true, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
const validity = {
  get validity() {
    const v = { ...valid }, x = this.value ?? "", t = this.type, n = parseFloat(x);
    if (!sys.validates(this)) { v.customError = !!this[D]?.message; v.valid = !v.customError; return v; }
    v.valueMissing = !!this.required && (t === "checkbox" || t === "radio" ? !this.checked : x === "");
    if (x) {
      if (t === "email") v.typeMismatch = !/^[^\s@]+@[^\s@.]+(\.[^\s@.]+)*$/.test(x);
      if (t === "url") v.typeMismatch = !sys.parseURL(x, undefined);
      const p = sys.attr(this, "pattern"); if (p) try { v.patternMismatch = !new RegExp(`^(?:${p})$`, "u").test(x); } catch { }
      if (t === "number" || t === "range") { v.rangeUnderflow = n < parseFloat(this.min); v.rangeOverflow = n > parseFloat(this.max); }
      const min = this.minLength; if (min > 0) v.tooShort = x.length < min;
    }
    v.customError = !!this[D]?.message; v.valid = keys(v).every(k => k === "valid" || !v[k]); return v;
  },
  get validationMessage() { return sys.validates(this) ? this[D]?.message || (this.validity.valid ? "" : "Please fill out this field.") : ""; }, get willValidate() { return sys.validates(this); },
  checkValidity() { const ok = !sys.validates(this) || this.validity.valid; if (!ok) fire(this, "invalid", Event, { cancelable: true }); return ok; }, reportValidity() { const ok = this.checkValidity(); if (!ok) this.focus(); return ok; },
  setCustomValidity(m) { (this[D] || (this[D] = create(null))).message = String(m); },
};
const textField = {
  select() { if (sys.focusTarget(this) === this) focusOn(this, true); sys.setSelection(this, 0, this.value.length); }, get selectionStart() { return sys.selection(this)[0]; }, set selectionStart(v) { sys.setSelection(this, v, Math.max(v, this.selectionEnd)); }, get selectionEnd() { return sys.selection(this)[1]; }, set selectionEnd(v) { sys.setSelection(this, Math.min(v, this.selectionStart), v); }, get selectionDirection() { return "none"; },
  setSelectionRange(a, b) { sys.setSelection(this, a, b); }, setRangeText(t, a = this.selectionStart, b = this.selectionEnd) { const v = this.value; this.value = v.slice(0, a) + t + v.slice(b); const e = a + String(t).length; sys.setSelection(this, e, e); },
};
const control = { name: str, disabled: bool, required: bool, autofocus: bool };
el("HTMLInputElement", "input", { ...control, accept: str, alt: str, autocomplete: str, defaultChecked: [bool, "checked"], defaultValue: [str, "value"], formAction: url, formMethod: str, formTarget: str, height: int, max: str, maxLength: [int, "maxlength", -1], min: str, minLength: [int, "minlength", -1], multiple: bool, pattern: str, placeholder: str, readOnly: bool, size: [int, "size", 20], src: url, step: str, width: int, formNoValidate: bool }, {
  get type() { const t = (sys.attr(this, "type") ?? "").toLowerCase(); return /^(hidden|text|search|tel|url|email|password|date|month|week|time|datetime-local|number|range|color|checkbox|radio|file|submit|image|reset|button)$/.test(t) ? t : "text"; }, set type(v) { sys.setAttr(this, "type", v); },
  get value() { const t = this.type; return t === "checkbox" || t === "radio" ? sys.attr(this, "value") ?? "on" : t === "file" ? "" : sys.value(this); }, set value(v) { v = v === null ? "" : String(v); if (/^(checkbox|radio|hidden|submit|image|reset|button)$/.test(this.type)) sys.setAttr(this, "value", v); else sys.setValue(this, v); },
  get checked() { return sys.checked(this); }, set checked(v) { sys.setChecked(this, !!v); }, get indeterminate() { return !!this[D]?.ind; }, set indeterminate(v) { (this[D] || (this[D] = create(null))).ind = !!v; },
  get valueAsNumber() { return this.type === "date" ? Date.parse(this.value) : parseFloat(this.value); }, set valueAsNumber(v) { this.value = String(v); }, get valueAsDate() { const d = new Date(this.value); return isNaN(d) ? null : d; },
  get files() { return this.type === "file" ? emptyFiles : null; }, set files(v) { }, get list() { const i = sys.attr(this, "list"); return i ? document.getElementById(i) : null; }, stepUp(n = 1) { this.value = String((parseFloat(this.value) || 0) + n * (parseFloat(this.step) || 1)); }, stepDown(n = 1) { this.stepUp(-n); }, showPicker() { },
});
el("HTMLTextAreaElement", "textarea", { ...control, autocomplete: str, cols: [int, "cols", 20], maxLength: [int, "maxlength", -1], minLength: [int, "minlength", -1], placeholder: str, readOnly: bool, rows: [int, "rows", 2], wrap: str }, { get type() { return "textarea"; }, get value() { return sys.value(this); }, set value(v) { sys.setValue(this, v === null ? "" : String(v)); }, get defaultValue() { return this.textContent; }, set defaultValue(v) { this.textContent = v; }, get textLength() { return this.value.length; } });
for (const C of [globals.HTMLInputElement, globals.HTMLTextAreaElement]) mixin(C, textField);
el("HTMLButtonElement", "button", { ...control, value: str, formAction: url, formMethod: str, formTarget: str, formNoValidate: bool }, { get type() { const t = (sys.attr(this, "type") ?? "").toLowerCase(); return t === "button" || t === "reset" ? t : "submit"; }, set type(v) { sys.setAttr(this, "type", v); } });
for (const C of [globals.HTMLButtonElement, globals.HTMLInputElement]) {
  const linked = (name, attr) => { const refs = new WeakMap(); defineProperty(C.prototype, name, { get() { return refs.get(this) ?? (sys.attr(this, attr) ? this.getRootNode().getElementById?.(sys.attr(this, attr)) ?? null : null); }, set(v) { if (v === null) { refs.delete(this); sys.removeAttr(this, attr); } else { refs.set(this, v); sys.setAttr(this, attr, v.id); } }, enumerable: true, configurable: true }); };
  linked("popoverTargetElement", "popovertarget");
  if (C === globals.HTMLButtonElement) linked("commandForElement", "commandfor");
  defineProperty(C.prototype, "popoverTargetAction", { get() { const v = (sys.attr(this, "popovertargetaction") ?? "").toLowerCase(); return v === "show" || v === "hide" ? v : "toggle"; }, set(v) { sys.setAttr(this, "popovertargetaction", v); }, enumerable: true, configurable: true });
}
defineProperty(globals.HTMLButtonElement.prototype, "command", { get() { const v = sys.attr(this, "command") ?? ""; return v.startsWith("--") ? v : /^(toggle-popover|show-popover|hide-popover|close|request-close|show-modal)$/i.test(v) ? v.toLowerCase() : ""; }, set(v) { sys.setAttr(this, "command", v); }, enumerable: true, configurable: true });
el("HTMLSelectElement", "select", { ...control, multiple: bool, size: int, autocomplete: str }, {
  get type() { return this.multiple ? "select-multiple" : "select-one"; }, get options() { const d = this[D] || (this[D] = create(null)); if (d.options) return d.options; const l = d.options = collection(() => sys.options(this)); l.add = o => this.add(o); l.remove = i => this.remove(i); defineProperty(l, "selectedIndex", { get: () => this.selectedIndex, set: v => { this.selectedIndex = v; } }); return l; }, get selectedOptions() { const d = this[D] || (this[D] = create(null)); return d.selected ||= collection(() => sys.options(this).filter(o => sys.isSelected(o))); },
  get length() { return sys.options(this).length; }, set length(n) { n >>>= 0; const l = sys.options(this); if (n > 1e5) return; for (const o of l.slice(n)) o.remove(); for (let i = l.length; i < n; i++) this.append(document.createElement("option")); }, get selectedIndex() { const s = sys.selectedOption(this); return s ? sys.options(this).indexOf(s) : -1; }, set selectedIndex(i) { sys.selectOption(this, sys.options(this)[i | 0] ?? null); },
  get value() { return sys.selectedOption(this)?.value ?? ""; }, set value(v) { v = String(v); sys.selectOption(this, sys.options(this).find(o => o.value === v) ?? null); }, item(i) { return sys.options(this)[i] ?? null; }, namedItem(n) { return this.options.namedItem(n); },
  add(o, before = null) { if (typeof before === "number") before = sys.options(this)[before] ?? null; (before && before !== this && holds(this, before) ? before.parentNode : this).insertBefore(o, before); }, remove(i) { if (i === undefined) childNode.remove.call(this); else sys.options(this)[i]?.remove(); }, showPicker() { }, *[Symbol.iterator]() { yield* this.options; },
});
const HTMLOptionElement = el("HTMLOptionElement", "option", { disabled: bool, defaultSelected: [bool, "selected"] }, { get value() { return sys.attr(this, "value") ?? this.text; }, set value(v) { sys.setAttr(this, "value", v); }, get text() { return this.textContent.trim().replace(/\s+/g, " "); }, set text(v) { this.textContent = v; }, get label() { return sys.attr(this, "label") ?? this.text; }, set label(v) { sys.setAttr(this, "label", v); }, get index() { const s = this.closest("select"); return s ? Math.max(sys.options(s).indexOf(this), 0) : 0; }, get selected() { return sys.isSelected(this); }, set selected(v) { sys.setSelected(this, !!v); }, get form() { return this.closest("select")?.form ?? null; } });
el("HTMLOptGroupElement", "optgroup", { label: str, disabled: bool });
el("HTMLFormElement", "form", { name: str, target: str, acceptCharset: [str, "accept-charset"], autocomplete: [str, "autocomplete", "on"], noValidate: bool, encoding: [str, "enctype"], enctype: str }, {
  get action() { const a = sys.attr(this, "action"); return a ? sys.resolve(a) : document.URL; }, set action(v) { sys.setAttr(this, "action", v); }, get method() { const m = (sys.attr(this, "method") ?? "").toLowerCase(); return m === "post" || m === "dialog" ? m : "get"; }, set method(v) { sys.setAttr(this, "method", v); },
  get elements() { return collection(() => sys.formControls(this)); }, get length() { return this.elements.length; },
  submit() { sys.submit(this, null); }, requestSubmit(by = null) { sys.requestSubmit(this, by); }, reset() { if (fire(this, "reset", Event, { bubbles: true, cancelable: true })) sys.resetForm(this); },
  checkValidity() { return [...this.elements].filter(e => e.checkValidity && !e.checkValidity()).length === 0; }, reportValidity() { const bad = [...this.elements].find(e => e.checkValidity && !e.checkValidity()); bad?.focus(); return !bad; }, *[Symbol.iterator]() { yield* this.elements; },
});
sys.setSubmit((form, by) => { if (!form.noValidate && !by?.formNoValidate && !form.reportValidity()) return; if (fire(form, "submit", globals.SubmitEvent, { bubbles: true, cancelable: true, submitter: by })) if (/^dialog$/i.test((by && sys.attr(by, "formmethod")) ?? sys.attr(form, "method") ?? "")) { const d = form.closest("dialog"); if (d?.open) d.close(by?.value || undefined); } else sys.submit(form, by); });
el("HTMLLabelElement", "label", { htmlFor: [str, "for"] }, { get control() { return this.htmlFor ? document.getElementById(this.htmlFor) : this.querySelector("input,select,textarea,button"); }, get form() { return this.control?.form ?? null; }, focus(o) { if (sys.canFocus(this)) focusBy(this, o); else this.control?.focus(o); } });
el("HTMLFieldSetElement", "fieldset", { name: str, disabled: bool }, { get elements() { return collection(() => [...this.querySelectorAll("input,select,textarea,button")]); }, get type() { return "fieldset"; } });
el("HTMLOutputElement", "output", { name: str }, { get value() { return this.textContent; }, set value(v) { this.textContent = v; } });
for (const n of ["Input", "TextArea", "Button", "Select", "FieldSet", "Output"]) { const C = globals[`HTML${n}Element`]; mixin(C, formMember); mixin(C, validity); }
el("HTMLLegendElement", "legend"); el("HTMLDataListElement", "datalist", null, { get options() { return collection(() => [...this.querySelectorAll("option")]); } });
el("HTMLImageElement", "img", { alt: str, src: url, srcset: str, sizes: str, crossOrigin: str, useMap: str, isMap: bool, loading: [str, "loading", "eager"], decoding: str, referrerPolicy: str, fetchPriority: str, name: str }, {
  get width() { return Math.round(sys.imageSize(this, 1)[0]); }, set width(v) { sys.setAttr(this, "width", v); }, get height() { return Math.round(sys.imageSize(this, 1)[1]); }, set height(v) { sys.setAttr(this, "height", v); },
  get naturalWidth() { return sys.imageSize(this, 0)[0]; }, get naturalHeight() { return sys.imageSize(this, 0)[1]; }, get complete() { return sys.imageSize(this, 0)[2] !== 0 || !(sys.hasAttr(this, "src") || sys.hasAttr(this, "srcset")); }, get currentSrc() { return sys.currentSrc(this); }, get x() { return this.getBoundingClientRect().x; }, get y() { return this.getBoundingClientRect().y; },
  decode() { return new Promise((ok, no) => { const s = sys.imageSize(this, 0)[2]; if (s === 1) return ok(); if (s === 2) return no(new DOMException("The source image cannot be decoded.", "EncodingError")); this.addEventListener("load", () => ok(), { once: true }); this.addEventListener("error", () => no(new DOMException("The source image cannot be decoded.", "EncodingError")), { once: true }); }); },
});
el("HTMLScriptElement", "script", { src: url, type: str, noModule: bool, defer: bool, crossOrigin: str, integrity: str, referrerPolicy: str, charset: str, event: str, fetchPriority: str }, { get async() { return sys.scriptAsync(this); }, set async(v) { sys.scriptAsync(this, !!v); v ? sys.setAttr(this, "async", "") : sys.removeAttr(this, "async"); }, get text() { return this.textContent; }, set text(v) { this.textContent = v; } });
globals.HTMLScriptElement.supports = t => t === "classic" || t === "module";
el("HTMLLinkElement", "link", { ...link, media: str, as: str, crossOrigin: str, integrity: str, sizes: str, disabled: bool, fetchPriority: str, imageSrcset: str, imageSizes: str }, { get relList() { return sys.tokens(this, "rel"); }, set relList(v) { sys.setAttr(this, "rel", v); }, get sheet() { return /\bstylesheet\b/i.test(this.rel) && sys.sheetReady(this) ? sheetOf(this) : null; } });
el("HTMLStyleElement", "style", { media: str, type: str }, { get sheet() { return this.isConnected ? sheetOf(this) : null; }, get disabled() { return false; }, set disabled(v) { } });
el("HTMLMetaElement", "meta", { name: str, content: str, httpEquiv: [str, "http-equiv"], media: str }); el("HTMLBaseElement", "base", { target: str }, { get href() { return sys.resolve(sys.attr(this, "href") ?? ""); }, set href(v) { sys.setAttr(this, "href", v); } });
el("HTMLTitleElement", "title", null, { get text() { return this.textContent; }, set text(v) { this.textContent = v; } });
el("HTMLHtmlElement", "html"); el("HTMLHeadElement", "head");
el("HTMLBodyElement", "body", { bgColor: str, background: str }); 
for (const t of windowEvents.split(" ").concat("blur", "error", "focus", "load", "resize", "scroll")) defineProperty(globals.HTMLBodyElement.prototype, "on" + t, { get() { attributeHandler(this, t); return window["on" + t]; }, set(f) { window["on" + t] = f; }, enumerable: true, configurable: true });
el("HTMLDivElement", "div", { align: str }); el("HTMLSpanElement", "span"); el("HTMLParagraphElement", "p", { align: str }); el("HTMLHeadingElement", "h1 h2 h3 h4 h5 h6", { align: str }); el("HTMLBRElement", "br"); el("HTMLHRElement", "hr"); el("HTMLPreElement", "pre listing xmp"); el("HTMLQuoteElement", "blockquote q", { cite: url }); el("HTMLModElement", "ins del", { cite: url, dateTime: str });
el("HTMLUListElement", "ul", { type: str }); el("HTMLOListElement", "ol", { start: [int, "start", 1], reversed: bool, type: str }); el("HTMLLIElement", "li", { value: int }); el("HTMLDListElement", "dl"); el("HTMLMenuElement", "menu"); el("HTMLDirectoryElement", "dir"); el("HTMLFontElement", "font", { color: str, face: str, size: str });
el("HTMLTableElement", "table", { border: str, cellPadding: str, cellSpacing: str, width: str }, { get rows() { return collection(() => [...this.querySelectorAll("tr")].filter(r => r.closest("table") === this)); }, get tBodies() { return collection(() => [...this.children].filter(c => c.localName === "tbody")); }, get tHead() { return [...this.children].find(c => c.localName === "thead") ?? null; }, get tFoot() { return [...this.children].find(c => c.localName === "tfoot") ?? null; }, get caption() { return [...this.children].find(c => c.localName === "caption") ?? null; }, insertRow(i = -1) { const b = this.tBodies[0] ?? this.appendChild(document.createElement("tbody")), r = document.createElement("tr"); b.insertBefore(r, i < 0 ? null : b.children[i] ?? null); return r; }, deleteRow(i) { this.rows[i < 0 ? this.rows.length - 1 : i]?.remove(); }, createTHead() { return this.tHead ?? this.insertBefore(document.createElement("thead"), this.firstChild); }, createTFoot() { return this.tFoot ?? this.appendChild(document.createElement("tfoot")); }, deleteCaption() { this.caption?.remove(); }, createTBody() { return this.appendChild(document.createElement("tbody")); }, createCaption() { return this.caption ?? this.insertBefore(document.createElement("caption"), this.firstChild); } });
el("HTMLTableSectionElement", "tbody thead tfoot", null, { get rows() { return collection(() => [...this.children].filter(c => c.localName === "tr")); }, insertRow(i = -1) { const r = document.createElement("tr"); this.insertBefore(r, i < 0 ? null : this.children[i] ?? null); return r; }, deleteRow(i) { this.rows[i < 0 ? this.rows.length - 1 : i]?.remove(); } });
el("HTMLTableRowElement", "tr", null, { get cells() { return collection(() => [...this.children].filter(c => /^t[dh]$/.test(c.localName))); }, get rowIndex() { return [...(this.closest("table")?.rows ?? [])].indexOf(this); }, get sectionRowIndex() { return [...(this.parentNode?.children ?? [])].indexOf(this); }, insertCell(i = -1) { const c = document.createElement("td"); this.insertBefore(c, i < 0 ? null : this.cells[i] ?? null); return c; }, deleteCell(i) { this.cells[i < 0 ? this.cells.length - 1 : i]?.remove(); } });
el("HTMLTableCellElement", "td th", { colSpan: [int, "colspan", 1], rowSpan: [int, "rowspan", 1], headers: str, abbr: str, scope: str, width: str, height: str }, { get cellIndex() { return [...(this.parentNode?.cells ?? [])].indexOf(this); } }); el("HTMLTableCaptionElement", "caption"); el("HTMLTableColElement", "col colgroup", { span: [int, "span", 1], width: str });
el("HTMLTemplateElement", "template", null, { get content() { return sys.content(this); } });
el("HTMLSlotElement", "slot", { name: str }, { assignedNodes(o) { const l = sys.assigned(this); return o?.flatten ? (l.length ? l : [...this.childNodes]).flatMap(n => n instanceof HTMLSlotElement && n.getRootNode() instanceof ShadowRoot ? n.assignedNodes(o) : [n]) : l; }, assignedElements(o) { return this.assignedNodes(o).filter(n => n.nodeType === 1); }, assign() { } });
el("HTMLIFrameElement", "iframe", { src: url, srcdoc: str, name: str, allow: str, allowFullscreen: bool, width: str, height: str, loading: str, referrerPolicy: str }, { get contentWindow() { return this.isConnected ? (this[D] || (this[D] = create(null))).win ||= new FrameWindow(this) : null; }, get contentDocument() { return null; }, get sandbox() { return sys.tokens(this, "sandbox"); }, set sandbox(v) { sys.setAttr(this, "sandbox", v); } });
/** Other documents run isolated from this one, so frames only offer messaging. */
class FrameWindow { constructor(f) { this[S] = f; } postMessage(data, o) { sys.postToFrame(this[S], ...pack(data), originFor(o)); } get closed() { return false; } get parent() { return window; } get top() { return window; } get window() { return this; } get self() { return this; } get length() { return 0; } get document() { throw new DOMException("Blocked a frame from accessing a cross-origin frame.", "SecurityError"); } focus() { } blur() { } get location() { const f = this[S]; return { replace(u) { f.src = u; }, set href(u) { f.src = u; } }; } }
el("HTMLEmbedElement", "embed", { src: url, type: str }); el("HTMLObjectElement", "object", { data: url, type: str, name: str }); el("HTMLParamElement", "param", { name: str, value: str }); el("HTMLMapElement", "map", { name: str });
el("HTMLDetailsElement", "details", { open: bool, name: str }); el("HTMLTimeElement", "time", { dateTime: str }); el("HTMLDataElement", "data", { value: str }); el("HTMLMeterElement", "meter", { min: str, max: str, value: str });
el("HTMLProgressElement", "progress", null, { get max() { return parseFloat(sys.attr(this, "max")) || 1; }, set max(v) { sys.setAttr(this, "max", v); }, get value() { return parseFloat(sys.attr(this, "value")) || 0; }, set value(v) { sys.setAttr(this, "value", v); }, get position() { return sys.hasAttr(this, "value") ? this.value / this.max : -1; } });
el("HTMLDialogElement", "dialog", { open: bool }, {
  show() { if (this.open) { if (sys.top(this) !== 2) return; throw new DOMException("The dialog is already open as modal.", "InvalidStateError"); } if (!toggling(this, "closed", "open")) return; toggled(this, "closed", "open"); before.set(this, Object.assign(before.get(this) || {}, { focus: sys.active() })); dismiss(this); this.open = true; focusInside(this); },
  showModal() {
    if (this.open && sys.top(this) === 2) return;
    if (this.open || !this.isConnected || sys.top(this)) throw new DOMException("The dialog is already open or is not connected.", "InvalidStateError");
    if (!toggling(this, "closed", "open") || this.open || !this.isConnected) return;
    toggled(this, "closed", "open");
    before.set(this, Object.assign(before.get(this) || {}, { focus: sys.active() }));
    dismiss(this); this.open = true; sys.setTop(this, 2);
    if (!focusInside(this)) { const t = [...this.querySelectorAll("*")].find(e => sys.focusTarget(e) === e && e.tabIndex >= 0); if (t) t.focus(); else sys.active()?.blur(); }
  },
  close(v) { if (!this.open) return; toggling(this, "open", "closed"); if (!this.open) return; toggled(this, "open", "closed"); this.open = false; if (sys.top(this)) sys.setTop(this, 0); if (v !== undefined) this.returnValue = v; refocus(this, before.get(this)); setTimeout(() => fire(this, "close"), 0); },
  requestClose(v) { if (this.open && fire(this, "cancel", Event, { cancelable: true })) this.close(v); },
  get closedBy() { const v = (sys.attr(this, "closedby") ?? "").toLowerCase(); return /^(any|closerequest|none)$/.test(v) ? v : sys.top(this) === 2 ? "closerequest" : "none"; }, set closedBy(v) { sys.setAttr(this, "closedby", v); }, get returnValue() { return this[D]?.ret ?? ""; }, set returnValue(v) { (this[D] || (this[D] = create(null))).ret = String(v); } });
el("HTMLPictureElement", "picture"); el("HTMLSourceElement", "source", { src: url, srcset: str, type: str, media: str, sizes: str }); el("HTMLTrackElement", "track", { src: url, kind: str, label: str, srclang: str, default: bool });
el("HTMLFrameSetElement", "frameset"); el("HTMLFrameElement", "frame", { src: url }); el("HTMLMarqueeElement", "marquee", null, { start() { }, stop() { } }); el("HTMLUnknownElement", "");
/** No codecs exist yet, and the API says so: every type is unplayable. */
class TimeRanges { get length() { return 0; } start() { throw new DOMException("index out of range", "IndexSizeError"); } end() { this.start(); } }
class TextTrackList extends EventTarget { get length() { return 0; } *[Symbol.iterator]() { } getTrackById() { return null; } }
const HTMLMediaElement = el("HTMLMediaElement", "", { autoplay: bool, loop: bool, controls: bool, crossOrigin: str, preload: str, defaultMuted: [bool, "muted"] }, {
  canPlayType() { return ""; }, get src() { const s = sys.attr(this, "src"); return s === null ? "" : sys.resolve(s); }, set src(v) { sys.setAttr(this, "src", v); const m = (this[D] || (this[D] = create(null))); setTimeout(() => { m.error = { code: 4, message: "MEDIA_ELEMENT_ERROR: Format error", MEDIA_ERR_SRC_NOT_SUPPORTED: 4 }; fire(this, "error"); }, 0); },
  get currentSrc() { return this.src; }, get error() { return this[D]?.error ?? null; }, load() { if (this[D]) this[D].error = null; if (sys.hasAttr(this, "src")) this.src = sys.attr(this, "src"); }, play() { return Promise.reject(new DOMException("The element has no supported sources.", "NotSupportedError")); }, pause() { }, get paused() { return true; }, get ended() { return false; }, get seeking() { return false; },
  get duration() { return NaN; }, get currentTime() { return 0; }, set currentTime(v) { }, get readyState() { return 0; }, get networkState() { return sys.hasAttr(this, "src") ? 3 : 0; }, get volume() { return this[D]?.volume ?? 1; }, set volume(v) { (this[D] || (this[D] = create(null))).volume = +v; fire(this, "volumechange"); }, get muted() { return this[D]?.muted ?? sys.hasAttr(this, "muted"); }, set muted(v) { (this[D] || (this[D] = create(null))).muted = !!v; },
  get playbackRate() { return this[D]?.rate ?? 1; }, set playbackRate(v) { (this[D] || (this[D] = create(null))).rate = +v; }, get defaultPlaybackRate() { return 1; }, set defaultPlaybackRate(v) { }, get buffered() { return new TimeRanges; }, get played() { return new TimeRanges; }, get seekable() { return new TimeRanges; }, get textTracks() { return new TextTrackList; }, get srcObject() { return null; }, set srcObject(v) { }, addTextTrack() { return { mode: "disabled", cues: [], addCue() { }, removeCue() { } }; }, captureStream() { throw new DOMException("not supported", "NotSupportedError"); }, setSinkId() { return Promise.reject(new DOMException("not supported", "NotSupportedError")); },
});
"HAVE_NOTHING HAVE_METADATA HAVE_CURRENT_DATA HAVE_FUTURE_DATA HAVE_ENOUGH_DATA".split(" ").forEach((n, i) => { HTMLMediaElement[n] = HTMLMediaElement.prototype[n] = i; }); expose(TimeRanges, TextTrackList);
el("HTMLVideoElement", "video", { width: int, height: int, poster: url, playsInline: bool, disablePictureInPicture: bool }, { get videoWidth() { return 0; }, get videoHeight() { return 0; }, getVideoPlaybackQuality() { return { totalVideoFrames: 0, droppedVideoFrames: 0, creationTime: performance.now() }; }, requestVideoFrameCallback() { return 0; }, cancelVideoFrameCallback() { } }, HTMLMediaElement); el("HTMLAudioElement", "audio", null, null, HTMLMediaElement);
el("HTMLCanvasElement", "canvas", null, {
  get width() { const v = parseInt(sys.attr(this, "width")); return v >= 0 ? v : 300; }, set width(v) { sys.setAttr(this, "width", Math.max(0, v | 0)); sys.canvasReset(this); }, get height() { const v = parseInt(sys.attr(this, "height")); return v >= 0 ? v : 150; }, set height(v) { sys.setAttr(this, "height", Math.max(0, v | 0)); sys.canvasReset(this); },
  getContext(t) { if (t !== "2d") return null; const d = this[D] || (this[D] = create(null)); return d.ctx ||= new CanvasRenderingContext2D(S, this); }, toDataURL(t) { return sys.canvasURL(this); }, toBlob(f, t) { const u = sys.canvasURL(this); setTimeout(() => f(dataBlob(u)), 0); }, transferControlToOffscreen() { throw new DOMException("not supported", "NotSupportedError"); },
});

// ── SVG ──
class SVGElement extends Element {
  get ownerSVGElement() { return this.parentNode?.closest?.("svg") ?? null; } get viewportElement() { return this.ownerSVGElement; } focus(o) { focusBy(this, o); } blur() { if (sys.active() === this) focusOn(null); }
  get className() { const e = this; return { get baseVal() { return sys.attr(e, "class") ?? ""; }, set baseVal(v) { sys.setAttr(e, "class", v); }, get animVal() { return this.baseVal; }, toString() { return this.baseVal; } }; }
  get tabIndex() { const v = parseInt(sys.attr(this, "tabindex")); return isNaN(v) ? (sys.canFocus(this) ? 0 : -1) : v; } set tabIndex(v) { sys.setAttr(this, "tabindex", v | 0); }
}
mixin(SVGElement, { get style() { return sys.style(this); }, set style(v) { sys.setAttr(this, "style", v); }, get dataset() { return sys.dataset(this); } }); events(SVGElement, globalEvents);
class SVGGraphicsElement extends SVGElement { getBBox() { const r = sys.rect(this); return new DOMRect(0, 0, r[2], r[3]); } getCTM() { return new DOMMatrix; } getScreenCTM() { const r = sys.rect(this); return new DOMMatrix([1, 0, 0, 1, r[0], r[1]]); } get transform() { return { baseVal: [] }; } }
class SVGGeometryElement extends SVGGraphicsElement { getTotalLength() { return sys.pathLength(sys.attr(this, "d") ?? ""); } getPointAtLength() { return new DOMPoint; } }
expose(SVGElement, SVGGraphicsElement, SVGGeometryElement);
const svgTags = {}, svg = (name, ts, Base = SVGGraphicsElement, m) => { const C = { [name]: class extends Base { } }[name]; if (m) mixin(C, m); for (const t of ts.split(" ")) svgTags[t] = C.prototype; expose(C); };
const animated = k => ({ get() { const v = parseFloat(sys.attr(this, k)) || 0; return { baseVal: { value: v, valueAsString: String(v) }, animVal: { value: v } }; }, configurable: true, enumerable: true });
svg("SVGSVGElement", "svg", undefined, { createSVGPoint() { return new DOMPoint; }, createSVGMatrix() { return new DOMMatrix; }, createSVGRect() { return new DOMRect; }, getElementById(i) { return sys.byId(this, i); }, pauseAnimations() { }, unpauseAnimations() { } }); svg("SVGGElement", "g"); svg("SVGPathElement", "path", SVGGeometryElement); svg("SVGCircleElement", "circle", SVGGeometryElement); svg("SVGRectElement", "rect", SVGGeometryElement); svg("SVGLineElement", "line", SVGGeometryElement); svg("SVGEllipseElement", "ellipse", SVGGeometryElement); svg("SVGPolygonElement", "polygon", SVGGeometryElement); svg("SVGPolylineElement", "polyline", SVGGeometryElement); svg("SVGTextElement", "text"); svg("SVGTSpanElement", "tspan"); svg("SVGUseElement", "use"); svg("SVGDefsElement", "defs"); svg("SVGSymbolElement", "symbol"); svg("SVGImageElement", "image"); svg("SVGLinearGradientElement", "linearGradient", SVGElement); svg("SVGRadialGradientElement", "radialGradient", SVGElement); svg("SVGStopElement", "stop", SVGElement); svg("SVGClipPathElement", "clipPath", SVGElement); svg("SVGMaskElement", "mask", SVGElement); svg("SVGFilterElement", "filter", SVGElement); svg("SVGForeignObjectElement", "foreignObject"); svg("SVGTitleElement", "title", SVGElement); svg("SVGStyleElement", "style", SVGElement); svg("SVGAElement", "a"); svg("SVGAnimateElement", "animate animateTransform animateMotion set", SVGElement, { beginElement() { }, endElement() { } });
for (const [C, ks] of [["SVGSVGElement", "x y width height"], ["SVGCircleElement", "cx cy r"], ["SVGRectElement", "x y width height rx ry"], ["SVGUseElement", "x y width height"], ["SVGLineElement", "x1 y1 x2 y2"], ["SVGEllipseElement", "cx cy rx ry"]]) for (const k of ks.split(" ")) defineProperty(globals[C].prototype, k, animated(k));

// ── lists ──
const listMethods = { item(i) { return this[i] ?? null; }, forEach(f, t) { for (let i = 0; i < this.length; i++) f.call(t, this[i], i, this); }, entries: Array.prototype.entries, keys: Array.prototype.keys, values: Array.prototype.values, [Symbol.iterator]: Array.prototype.values };
class NodeList { } mixin(NodeList, listMethods);
class HTMLCollection { namedItem(n) { for (let i = 0; i < this.length; i++) { const e = this[i]; if (sys.attr(e, "id") === n || sys.attr(e, "name") === n) return e; } return null; } } mixin(HTMLCollection, { item: listMethods.item, [Symbol.iterator]: listMethods.values });
/** Collections computed from script. */
/** A live list. It is only made again after something changed. */
const collection = make => { let seen = -1, list; const get = () => { const v = sys.edits(); if (v !== seen) { list = make(); seen = v; } return list; }; return new Proxy(create(HTMLCollection.prototype), { get(t, k, r) { if (k === "length") return get().length; if (typeof k === "string") { if (/^\d+$/.test(k)) return get()[k]; if (!(k in t)) return get().find(e => sys.attr(e, "id") === k || sys.attr(e, "name") === k); } return Reflect.get(t, k, r); }, has: (t, k) => /^\d+$/.test(String(k)) ? k < get().length : k in t, ownKeys: () => get().map((_, i) => String(i)), getOwnPropertyDescriptor: (t, k) => typeof k === "string" && get()[k] ? { value: get()[k], enumerable: true, configurable: true } : Reflect.getOwnPropertyDescriptor(t, k) }); };
class DOMTokenList { } mixin(DOMTokenList, sys.TokenList); mixin(DOMTokenList, { forEach(f, t) { [...this].forEach((v, i) => f.call(t, v, i, this)); }, *[Symbol.iterator]() { for (let i = 0; i < this.length; i++) yield this.item(i); }, supports() { return true; }, *entries() { let i = 0; for (const v of this) yield [i++, v]; }, *values() { yield* this; }, *keys() { for (let i = 0; i < this.length; i++) yield i; } });
class DOMStringMap { } class CSSStyleDeclaration { } mixin(CSSStyleDeclaration, sys.StyleDeclaration); mixin(CSSStyleDeclaration, { *[Symbol.iterator]() { for (let i = 0; i < this.length; i++) yield this[i]; } });
class Storage { } mixin(Storage, sys.Storage);
expose(NodeList, HTMLCollection, DOMTokenList, DOMStringMap, CSSStyleDeclaration, Storage);

// ── CSSOM ──
class StyleSheet { } class CSSRuleList { } mixin(CSSRuleList, listMethods); class StyleSheetList { } mixin(StyleSheetList, listMethods); class DOMRectList { } mixin(DOMRectList, listMethods);
/** Array contents as an instance of one of the list interfaces. */
const listOf = (C, a) => { const l = create(C.prototype); a.forEach((v, i) => { l[i] = v; }); defineProperty(l, "length", { value: a.length }); return l; };
class MediaList { constructor(t) { this.mediaText = t; } get length() { return this.mediaText ? this.mediaText.split(",").length : 0; } item(i) { return this.mediaText.split(",")[i]?.trim() ?? null; } appendMedium(m) { this.mediaText += (this.mediaText ? ", " : "") + m; } deleteMedium(m) { this.mediaText = this.mediaText.split(",").map(x => x.trim()).filter(x => x !== m).join(", "); } toString() { return this.mediaText; } }
expose(StyleSheet, CSSRuleList, StyleSheetList, DOMRectList, MediaList);
const splitRules = css => sys.splitRules(css);
class CSSRule { constructor(text, sheet) { this.cssText = text; this.parentStyleSheet = sheet; this.parentRule = null; } get type() { return this.cssText.startsWith("@media") ? 4 : this.cssText.startsWith("@font-face") ? 5 : /^@(-webkit-)?keyframes/.test(this.cssText) ? 7 : 1; } }
class CSSStyleRule extends CSSRule { get selectorText() { return this.cssText.split("{")[0].trim(); } get style() { return this[D] ||= sys.detachedStyle(this.cssText.slice(this.cssText.indexOf("{") + 1, this.cssText.lastIndexOf("}"))); } }
class CSSGroupingRule extends CSSRule { get cssRules() { return listOf(CSSRuleList, splitRules(this.cssText.slice(this.cssText.indexOf("{") + 1, this.cssText.lastIndexOf("}"))).map(r => ruleOf(r, this.parentStyleSheet))); } }
class CSSMediaRule extends CSSGroupingRule { get conditionText() { return this.cssText.slice(6).split("{")[0].trim(); } get media() { return new MediaList(this.conditionText); } }
class CSSSupportsRule extends CSSGroupingRule { get conditionText() { return this.cssText.slice(9).split("{")[0].trim(); } } class CSSLayerBlockRule extends CSSGroupingRule { } class CSSContainerRule extends CSSGroupingRule { }
class CSSFontFaceRule extends CSSRule { get style() { return new CSSStyleRule(this.cssText).style; } } class CSSKeyframesRule extends CSSRule { get name() { return this.cssText.split("{")[0].replace(/^@\S+\s+/, "").trim(); } get cssRules() { return listOf(CSSRuleList, splitRules(this.cssText.slice(this.cssText.indexOf("{") + 1, this.cssText.lastIndexOf("}"))).map(r => new CSSStyleRule(r, this.parentStyleSheet))); } } class CSSImportRule extends CSSRule { get href() { return this.cssText.match(/["'(]+([^"')]+)/)?.[1] ?? ""; } }
const ruleOf = (t, s) => /^@media/.test(t) ? new CSSMediaRule(t, s) : /^@supports/.test(t) ? new CSSSupportsRule(t, s) : /^@layer[^;]*\{/.test(t) ? new CSSLayerBlockRule(t, s) : /^@container/.test(t) ? new CSSContainerRule(t, s) : /^@font-face/.test(t) ? new CSSFontFaceRule(t, s) : /^@(-webkit-)?keyframes/.test(t) ? new CSSKeyframesRule(t, s) : /^@import/.test(t) ? new CSSImportRule(t, s) : t[0] === "@" ? new CSSRule(t, s) : new CSSStyleRule(t, s);
class CSSStyleSheet extends StyleSheet {
  constructor(o) { super(); this[S] = { rules: [], owner: null, users: new Set, base: null, disabled: !!o?.disabled }; this.media = new MediaList(String(o?.media ?? "")); }
  get cssRules() { return listOf(CSSRuleList, this[S].rules.map(r => ruleOf(r, this))); } get rules() { return this.cssRules; }
  get ownerNode() { return this[S].owner; } get href() { const o = this[S].owner; return o?.localName === "link" ? o.href : null; } get type() { return "text/css"; } get parentStyleSheet() { return null; } get title() { return null; } get ownerRule() { return null; }
  get disabled() { return this[S].disabled; } set disabled(v) { this[S].disabled = !!v; changed(this); }
  insertRule(r, i = 0) { const s = this[S]; if (i > s.rules.length) throw new DOMException("The index provided is larger than the maximum index.", "IndexSizeError"); s.rules.splice(i, 0, String(r).trim()); changed(this); return i; }
  deleteRule(i) { if (i >= this[S].rules.length) throw new DOMException("The index provided is out of range.", "IndexSizeError"); this[S].rules.splice(i, 1); changed(this); }
  addRule(s, d, i = this[S].rules.length) { this.insertRule(`${s}{${d}}`, i); return -1; } removeRule(i = 0) { this.deleteRule(i); }
  replaceSync(t) { this[S].rules = splitRules(String(t)); changed(this); } replace(t) { this.replaceSync(t); return Promise.resolve(this); }
}
const sheetText = s => s[S].disabled ? "" : s[S].unread ? null : s[S].rules.join("\n");
const changed = s => { for (const r of s[S].users) adoptAgain(r); if (s[S].owner) sys.setSheet(s[S].owner, sheetText(s)); };
const adoptAgain = r => { const l = r[D]?.sheets; if (l) sys.adopt(r, Array.from(l).map(sheetText)); };
/** Sheets of links are read when a script asks for their rules, if it may see them. */
const linkSheet = el => {
  const d = el[D] || (el[D] = create(null)); if (d.sheet && d.source === el.href) return d.sheet;
  d.source = el.href; const s = (d.sheet = new CSSStyleSheet)[S]; s.owner = el; s.unread = true; const rules = value => { s.unread = false; defineProperty(s, "rules", { value, writable: true }); return value; };
  defineProperty(s, "rules", { configurable: true, get() { const t = sys.sheetSource(el); if (t === null) throw new DOMException("Cannot access rules", "SecurityError"); return rules(splitRules(t)); }, set: rules });
  return d.sheet;
};
const sheetOf = el => { if (el.localName === "link") return linkSheet(el); const d = el[D] || (el[D] = create(null)), text = sys.sheetSource(el); if (!d.sheet || d.source !== text) { d.source = text; d.sheet = new CSSStyleSheet; d.sheet[S].owner = el; d.sheet[S].rules = splitRules(text); } return d.sheet; };
const sheetList = root => listOf(StyleSheetList, [...root.querySelectorAll("style,link[rel~=stylesheet]")].map(e => e.sheet).filter(Boolean));
expose(CSSRule, CSSStyleRule, CSSGroupingRule, CSSMediaRule, CSSSupportsRule, CSSLayerBlockRule, CSSContainerRule, CSSFontFaceRule, CSSKeyframesRule, CSSImportRule, CSSStyleSheet);
const CSS = { supports: (a, b) => sys.cssSupports(b === undefined ? String(a) : `(${a}: ${b})`), escape: s => String(s).replace(/^(\d)/, "\\3$1 ").replace(/^-(\d)/, "-\\3$1 ").replace(/\0/g, "\ufffd").replace(/[^\w\-\u0080-\uffff]/g, c => /[\x01-\x1f\x7f]/.test(c) ? "\\" + c.charCodeAt(0).toString(16) + " " : "\\" + c).replace(/^\\\\3/, "\\3").replace(/^(\\3\d)\\ /, "$1 "), registerProperty(d) {
  const { name, syntax = "*", inherits, initialValue } = Object(d); if (name === undefined || inherits === undefined) throw new TypeError("Failed to execute 'registerProperty': name and inherits are required");
  if (!/^--./.test(name) || syntax !== "*" && initialValue === undefined) throw new DOMException(`The registration of '${name}' is not valid`, "SyntaxError");
  if (!sys.register(String(name), !!inherits, initialValue === undefined ? undefined : String(initialValue))) throw new DOMException(`The name '${name}' has already been registered`, "InvalidModificationError");
}, px: v => ({ value: v, unit: "px", toString: () => v + "px" }) };
class MediaQueryList extends EventTarget { constructor(k, q) { super(); this[S] = { q, last: sys.matchMedia(q) }; queries.add(this); } get media() { return this[S].q; } get matches() { return sys.matchMedia(this[S].q); } addListener(f) { this.addEventListener("change", f); } removeListener(f) { this.removeEventListener("change", f); } }
events(MediaQueryList, "change"); expose(MediaQueryList);
const queries = new Set;

// ── document ──
class Document extends Node {
  constructor() { return parseHTML(""); }
  createElement(n, o) { n = String(n); if (!/^[A-Za-z_:\x80-\uffff][^\s/>\0]*$/.test(n)) throw new DOMException(`Failed to execute 'createElement' on 'Document': The tag name provided ('${n}') is not a valid name.`, "InvalidCharacterError"); return make(n.toLowerCase(), 0, typeof o === "string" ? { is: o } : o); }
  createElementNS(ns, n, o) { n = String(n); if (ns === "http://www.w3.org/2000/svg") return make(n.split(":").pop(), 1); return make(ns === "http://www.w3.org/1999/xhtml" ? n.toLowerCase() : n, 0, o); }
  createAttribute(n) { return new Attr(null, String(n).toLowerCase(), ""); } createAttributeNS(ns, n) { return new Attr(null, n, ""); }
  createEvent(t) { const C = { event: Event, events: Event, htmlevents: Event, customevent: CustomEvent, uievent: UIEvent, uievents: UIEvent, mouseevent: MouseEvent, mouseevents: MouseEvent, keyboardevent: globals.KeyboardEvent, messageevent: MessageEvent, focusevent: globals.FocusEvent }[String(t).toLowerCase()]; if (!C) throw new DOMException(`The provided event type ('${t}') is invalid.`, "NotSupportedError"); return new C(""); }
  createRange() { return new Range; } createTreeWalker(r, w, f) { return new TreeWalker(r, w, f); } createNodeIterator(r, w, f) { return new NodeIterator(r, w, f); }
  importNode(n, deep) { const c = n.cloneNode(!!deep); sys.upgrade(c); return c; } adoptNode(n) { if (n instanceof ShadowRoot) throw new DOMException("The node provided is a shadow root, which may not be adopted.", "HierarchyRequestError"); sys.parent(n)?.removeChild(n); return n; }
  get documentElement() { return sys.docElement(this); } get head() { return child(this.documentElement, "head"); } get body() { return child(this.documentElement, "body") ?? child(this.documentElement, "frameset"); } set body(v) { const b = this.body; b ? b.replaceWith(v) : this.documentElement.appendChild(v); }
  get title() { return this === document ? sys.title() : (this.querySelector("title")?.textContent ?? ""); } set title(v) { let t = this.querySelector("title"); if (!t) { if (!this.head) return; t = this.head.appendChild(this.createElement("title")); } t.textContent = v; }
  getElementById(id) { return sys.byId(this, String(id)); } getElementsByName(n) { return this.querySelectorAll(`[name="${CSS.escape(n)}"]`); }
  get URL() { return this === document ? sys.url() : "about:blank"; } get documentURI() { return this.URL; } get baseURI() { return sys.base(); } get location() { return this === document ? location : null; } set location(v) { location.href = v; } get defaultView() { return this === document ? window : null; }
  get readyState() { return this === document ? sys.readyState() : "complete"; } get currentScript() { return sys.currentScript(); } get activeElement() { let a = sys.active(); while (a && sys.isShadow(sys.root(a))) a = sys.root(a).host; return a ?? this.body; } hasFocus() { return sys.hasFocus(); }
  get cookie() { return sys.cookie(); } set cookie(v) { sys.setCookie(String(v)); } get referrer() { return sys.referrer(); } get domain() { return location.hostname; } set domain(v) { }
  get characterSet() { return "UTF-8"; } get charset() { return "UTF-8"; } get inputEncoding() { return "UTF-8"; } get contentType() { return "text/html"; } get compatMode() { return "CSS1Compat"; } get doctype() { return [...this.childNodes].find(n => n.nodeType === 10) ?? null; } get lastModified() { return new Date(performance.timeOrigin).toLocaleString("en-US", { hour12: false }); }
  get hidden() { return sys.isHidden(); } get visibilityState() { return sys.isHidden() ? "hidden" : "visible"; } get webkitVisibilityState() { return this.visibilityState; } get webkitHidden() { return sys.isHidden(); } get prerendering() { return false; } get wasDiscarded() { return false; }
  get forms() { return this.getElementsByTagName("form"); } get images() { return this.getElementsByTagName("img"); } get scripts() { return this.getElementsByTagName("script"); } get links() { return this.querySelectorAll("a[href],area[href]"); } get anchors() { return this.querySelectorAll("a[name]"); } get embeds() { return this.getElementsByTagName("embed"); } get plugins() { return this.embeds; } get all() { return this.getElementsByTagName("*"); }
  get styleSheets() { return sheetList(this); } get adoptedStyleSheets() { return this[D]?.sheets ?? (adopt(this, []), this[D].sheets); } set adoptedStyleSheets(v) { adopt(this, v); } get scrollingElement() { return this.documentElement; }
  elementFromPoint(x, y) { return sys.elementFromPoint(x, y); } elementsFromPoint(x, y) { const l = []; for (let e = sys.elementFromPoint(x, y); e; e = e.parentElement) l.push(e); return l; } caretRangeFromPoint() { return null; } caretPositionFromPoint() { return null; } get dir() { return this.documentElement?.dir ?? ""; } set dir(v) { if (this.documentElement) this.documentElement.dir = v; }
  getSelection() { return selection; } execCommand(c, _, v = "") {
    c = String(c).toLowerCase(); const t = this.activeElement;
    if (c === "copy" || c === "cut") { if (!sys.acting()) return false; const s = sys.selectedText(); if (clipboardEvent(t, c, s) && s) { sys.copy(s); if (c === "cut" && "setRangeText" in t) t.setRangeText(""); } return true; }
    if (c === "inserttext" && t && "setRangeText" in t) { t.setRangeText(String(v)); fire(t, "input", InputEvent, { bubbles: true, data: String(v), inputType: "insertText" }); return true; }
    return false;
  } queryCommandSupported(c) { return /^(copy|cut|inserttext)$/i.test(c); } queryCommandEnabled(c) { return this.queryCommandSupported(c); } get designMode() { return "off"; } set designMode(v) { }
  write(...s) { sys.write(s.join("")); } writeln(...s) { sys.write(s.join("") + "\n"); } open() { return this; } close() { }
  get implementation() { return { __proto__: DOMImplementation.prototype, hasFeature: () => true, createHTMLDocument(t = "") { const d = parseHTML("<!DOCTYPE html><html><head></head><body></body></html>"); d.title = t; return d; }, createDocument: () => parseHTML(""), createDocumentType: () => document.doctype }; }
  get fonts() { return fonts; } get timeline() { return timeline; } getAnimations() { return animationsOf(document.documentElement, true); } get fullscreenElement() { return this === document ? fullIn(this) : null; } get fullscreenEnabled() { return this === document && sys.mayFill(); } exitFullscreen() { return leaveFull(); } get fullscreen() { return !!sys.fullList().length; }
  get webkitFullscreenElement() { return this === document ? fullIn(this) : null; } get webkitCurrentFullScreenElement() { return this === document ? fullIn(this) : null; } get webkitFullscreenEnabled() { return this === document && sys.mayFill(); } get webkitIsFullScreen() { return !!sys.fullList().length; } webkitExitFullscreen() { leaveFull().catch(() => { }); } webkitCancelFullScreen() { leaveFull().catch(() => { }); }
  get pictureInPictureElement() { return null; } get pictureInPictureEnabled() { return false; } get pointerLockElement() { return null; }
  hasStorageAccess() { return Promise.resolve(true); } requestStorageAccess() { return Promise.resolve(); } get featurePolicy() { return { allowsFeature: () => false, features: () => [] }; }
}
const child = (p, n) => { for (let c = p?.firstElementChild; c; c = c.nextElementSibling) if (c.localName === n) return c; return null; };
mixin(Document, sys.ParentNode); mixin(Document, parentNode); mixin(Document, sys.Document); events(Document, globalEvents + " readystatechange visibilitychange fullscreenchange fullscreenerror webkitfullscreenchange webkitfullscreenerror pointerlockchange");
class HTMLDocument extends Document { } class XMLDocument extends Document { } expose(Document, HTMLDocument, XMLDocument);
const fontWaits = [], fontStates = ["unloaded", "loading", "loaded", "error"];
const fontQuiet = () => new Promise(r => { fontWaits.push(r); queueMicrotask(fontCheck); });
const fontCheck = () => { if (fontWaits.length && !sys.fontBusy()) for (const r of fontWaits.splice(0)) r(); };
const fontText = v => { if (typeof v === "string") return v; const b = new Uint8Array(v.buffer ?? v, v.byteOffset ?? 0, v.byteLength); let s = ""; for (let i = 0; i < b.length; i += 8192) s += String.fromCharCode(...b.subarray(i, i + 8192)); return `url("data:font/ttf;base64,${btoa(s)}")`; };
class FontFace {
  constructor(family, source, o = {}) { this[S] = { family: String(family), src: source === S ? null : fontText(source), row: null, wait: null }; for (const [k, v] of [["style", "normal"], ["weight", "normal"], ["stretch", "normal"], ["unicodeRange", "U+0-10FFFF"], ["featureSettings", "normal"], ["display", "auto"]]) this[k] = String(o[k] ?? v); }
  get family() { return this[S].family; } set family(v) { this[S].family = String(v); }
  get status() { const r = this[S].row && sys.fontList().find(r => r[0] === this[S].row[0] && r[1] === this[S].row[1] && r[2] === this[S].row[2]); return this[S].row ? fontStates[r?.[3] ?? 0] : "unloaded"; }
  get loaded() { return this[S].wait ??= new Promise((ok, no) => { this[S].end = () => this.status === "error" ? no(new DOMException("A network error occurred.", "NetworkError")) : ok(this); }); }
  load() { const s = this[S]; if (!s.asked) { s.asked = true; fonts.add(this); sys.fontLoad(`${/^(it|ob)/.test(this.style) ? "italic " : ""}${this.weight.split(" ")[0]} 16px "${s.family.replace(/^["']|["']$/g, "")}"`, "a "); const p = this.loaded; p.catch(noop); fontQuiet().then(s.end); } return this.loaded; }
}
class FontFaceSet extends EventTarget {
  #rows() { const known = this[S] ??= new Map(); return sys.fontList().map(r => { const k = r.slice(0, 3).join("/"); if (!known.has(k)) { const f = new FontFace(r[0], S, { style: r[1] ? "italic" : "normal", weight: r[2] }); f[S].row = r; known.set(k, f); } return known.get(k); }); }
  get status() { return sys.fontBusy() ? "loading" : "loaded"; } get ready() { return fontQuiet().then(() => this); } get size() { return this.#rows().length; }
  load(font, text = " a") { const all = this.#rows(), l = sys.fontLoad(String(font), String(text) || " a").map(i => all[i]).filter(Boolean); return fontQuiet().then(() => { if (l.some(f => f.status === "error")) throw new DOMException("A network error occurred.", "NetworkError"); return l; }); }
  check(font, text = " a") { const list = sys.fontList(); return sys.fontLoad(String(font), String(text)).every(i => list[i]?.[3] === 2); }
  add(f) { const s = f[S]; if (!s.row) { sys.fontAdd(`font-family:"${s.family.replace(/^["']|["']$/g, "")}";src:${s.src};font-weight:${f.weight};font-style:${f.style};unicode-range:${f.unicodeRange}`); s.row = sys.fontList().at(-1); this.#rows(); this[S].set(s.row.slice(0, 3).join("/"), f); } return this; }
  has(f) { return this.#rows().includes(f); } delete() { return false; } clear() { } forEach(f, t) { this.#rows().forEach(x => f.call(t, x, x, this)); } values() { return this.#rows().values(); } keys() { return this.values(); } entries() { return this.#rows().map(f => [f, f]).values(); } [Symbol.iterator]() { return this.values(); }
}
sys.setFonts(() => { fontCheck(); if (!sys.fontBusy()) for (const t of ["loadingdone"]) fonts.dispatchEvent(new FontFaceSetLoadEvent(t, { fontfaces: [...fonts].filter(f => f.status === "loaded") })); });
const fonts = new FontFaceSet; expose(FontFaceSet, FontFace); events(FontFaceSet, "loading loadingdone loadingerror");
const parseHTML = html => sys.parseDocument(String(html)); Document.parseHTMLUnsafe = html => sys.parseDocument(String(html), true);
class DOMParser { parseFromString(s, t) { return parseHTML(s); } }
class XMLSerializer { serializeToString(n) { return n.nodeType === 9 ? n.documentElement.outerHTML : n.nodeType === 11 ? [...n.childNodes].map(c => this.serializeToString(c)).join("") : n.outerHTML ?? n.nodeValue; } }
expose(DOMParser, XMLSerializer);

// ── traversal, ranges ──
const NodeFilter = { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xffffffff, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024 };
const verdict = (w, n) => !(w.whatToShow >>> (n.nodeType - 1) & 1) ? 3 : !w.filter ? 1 : typeof w.filter === "function" ? w.filter(n) : w.filter.acceptNode(n);
const nextIn = (n, root, skip) => { if (!skip && n.firstChild) return n.firstChild; while (n && n !== root) { if (n.nextSibling) return n.nextSibling; n = n.parentNode; } return null; };
class TreeWalker {
  constructor(root, what = NodeFilter.SHOW_ALL, filter = null) { this.root = this.currentNode = root; this.whatToShow = what; this.filter = filter; }
  nextNode() { let n = this.currentNode, r = 1; for (;;) { n = nextIn(n, this.root, r === 2); if (!n) return null; r = verdict(this, n); if (r === 1) return this.currentNode = n; } }
  previousNode() { let n = this.currentNode; while (n !== this.root) { let s = n.previousSibling; while (s) { n = s; let r = verdict(this, n); while (r !== 2 && n.lastChild) { n = n.lastChild; r = verdict(this, n); } if (r === 1) return this.currentNode = n; s = n.previousSibling; } if (n === this.root || !n.parentNode) return null; n = n.parentNode; if (verdict(this, n) === 1) return this.currentNode = n; } return null; }
  parentNode() { let n = this.currentNode; while (n && n !== this.root) { n = n.parentNode; if (n && verdict(this, n) === 1) return this.currentNode = n; } return null; }
  #kid(first) { const go = p => { for (let c = first ? p.firstChild : p.lastChild; c; c = first ? c.nextSibling : c.previousSibling) { const r = verdict(this, c); if (r === 1) return c; if (r === 3) { const x = go(c); if (x) return x; } } return null; }; const c = go(this.currentNode); if (c) this.currentNode = c; return c; }
  firstChild() { return this.#kid(true); } lastChild() { return this.#kid(false); }
  #sib(next) { for (let n = this.currentNode; n && n !== this.root;) { const s = next ? n.nextSibling : n.previousSibling; if (!s) return null; if (verdict(this, s) === 1) return this.currentNode = s; n = s; } return null; }
  nextSibling() { return this.#sib(true); } previousSibling() { return this.#sib(false); }
}
class NodeIterator { constructor(root, what = NodeFilter.SHOW_ALL, filter = null) { this.root = this.referenceNode = root; this.whatToShow = what; this.filter = filter; this.pointerBeforeReferenceNode = true; } nextNode() { let n = this.referenceNode; for (;;) { if (this.pointerBeforeReferenceNode) this.pointerBeforeReferenceNode = false; else n = nextIn(n, this.root); if (!n) return null; if (verdict(this, n) === 1) return this.referenceNode = n; } } previousNode() { const w = new TreeWalker(this.root, this.whatToShow, this.filter); w.currentNode = this.referenceNode; if (!this.pointerBeforeReferenceNode) { this.pointerBeforeReferenceNode = true; return this.referenceNode; } const n = w.previousNode(); if (n) this.referenceNode = n; return n; } detach() { } }
const lengthOf = n => n.nodeType === 3 || n.nodeType === 8 ? n.length : n.childNodes.length;
class Range {
  constructor() { this.setStart(document, 0); this.setEnd(document, 0); }
  setStart(n, o) { this.startContainer = n; this.startOffset = o; if (!this.endContainer || sys.root(n) !== sys.root(this.endContainer) || this.#cmp(n, o, this.endContainer, this.endOffset) > 0) { this.endContainer = n; this.endOffset = o; } } setEnd(n, o) { this.endContainer = n; this.endOffset = o; if (sys.root(n) !== sys.root(this.startContainer) || this.#cmp(this.startContainer, this.startOffset, n, o) > 0) { this.startContainer = n; this.startOffset = o; } }
  #cmp(a, i, b, j) { if (a === b) return Math.sign(i - j); const p = a.compareDocumentPosition(b); if (p & 16) { let c = b; while (c.parentNode !== a) c = c.parentNode; return [...a.childNodes].indexOf(c) < i ? 1 : -1; } if (p & 8) { let c = a; while (c.parentNode !== b) c = c.parentNode; return [...b.childNodes].indexOf(c) < j ? -1 : 1; } return p & 4 ? -1 : 1; }
  get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; } get commonAncestorContainer() { let n = this.startContainer; while (!n.contains(this.endContainer)) n = n.parentNode; return n; }
  setStartBefore(n) { this.setStart(n.parentNode, [...n.parentNode.childNodes].indexOf(n)); } setStartAfter(n) { this.setStart(n.parentNode, [...n.parentNode.childNodes].indexOf(n) + 1); } setEndBefore(n) { this.setEnd(n.parentNode, [...n.parentNode.childNodes].indexOf(n)); } setEndAfter(n) { this.setEnd(n.parentNode, [...n.parentNode.childNodes].indexOf(n) + 1); }
  selectNode(n) { this.setStartBefore(n); this.setEndAfter(n); } selectNodeContents(n) { this.setStart(n, 0); this.setEnd(n, lengthOf(n)); } collapse(s) { if (s) { this.endContainer = this.startContainer; this.endOffset = this.startOffset; } else { this.startContainer = this.endContainer; this.startOffset = this.endOffset; } }
  cloneRange() { const r = new Range; r.setStart(this.startContainer, this.startOffset); r.setEnd(this.endContainer, this.endOffset); return r; } detach() { } createContextualFragment(h) { const t = document.createElement("template"); t.innerHTML = h; return t.content; }
  #take(remove) { const f = document.createDocumentFragment(), { startContainer: a, startOffset: i, endContainer: b, endOffset: j } = this; if (this.collapsed) return f; if (a === b) { if (a.nodeType === 3) { f.append(a.data.slice(i, j)); if (remove) a.data = a.data.slice(0, i) + a.data.slice(j); } else for (const c of [...a.childNodes].slice(i, j)) f.appendChild(remove ? c : c.cloneNode(true)); if (remove) this.collapse(true); return f; } const root = this.commonAncestorContainer, w = new TreeWalker(root), all = []; for (let n = w.nextNode(); n; n = w.nextNode()) { if (this.#cmp(n, 0, a, i) >= 0 && this.#cmp(n, lengthOf(n), b, j) <= 0 && !n.contains(a) && !n.contains(b) && !all.some(x => x.contains(n))) all.push(n); } if (a.nodeType === 3) { f.append(a.data.slice(i)); if (remove) a.data = a.data.slice(0, i); } for (const n of all) if (n !== a && n !== b) f.appendChild(remove ? n : n.cloneNode(true)); if (b.nodeType === 3) { f.append(b.data.slice(0, j)); if (remove) b.data = b.data.slice(j); } if (remove) this.collapse(true); return f; }
  cloneContents() { return this.#take(false); } extractContents() { return this.#take(true); } deleteContents() { this.#take(true); }
  insertNode(n) { let c = this.startContainer; if (c.nodeType === 3) { const t = c.splitText(this.startOffset); c.parentNode.insertBefore(n, t); } else c.insertBefore(n, c.childNodes[this.startOffset] ?? null); } surroundContents(n) { n.appendChild(this.extractContents()); this.insertNode(n); this.selectNode(n); }
  toString() { return this.cloneContents().textContent; }
  // The boxes of elements that are in the range as a whole, except for those inside of others, and all of the text.
  #rects() {
    const { startContainer: a, startOffset: i, endContainer: b, endOffset: j } = this, out = [];
    const add = v => { for (let k = 0; k < v.length; k += 4) out[out.length] = new DOMRect(v[k], v[k + 1], v[k + 2], v[k + 3]); };
    const after = n => nextIn(n, null, true), at = (n, k) => n.childNodes[k] ?? after(n), end = b.nodeType === 3 ? after(b) : at(b, j);
    // Up to `past` everything is inside of an element that counts already.
    let past = null;
    for (let n = a.nodeType === 3 ? a : at(a, i); n && n !== end; n = nextIn(n, null)) {
      if (n === past) past = null;
      if (n.nodeType === 3) add(sys.textRects(n, n === a ? i : 0, n === b ? j : n.length));
      else if (n.nodeType === 1 && !past && !n.contains(b)) { const v = sys.rects(n); if (v.length) past = after(n) ?? document; add(v); }
    }
    return out;
  }
  getClientRects() { return listOf(DOMRectList, this.#rects()); }
  getBoundingClientRect() { const all = this.#rects(), v = all.filter(r => r.width > .01 && r.height > .01), r = v.length ? v : all.slice(0, 1); if (!r.length) return new DOMRect; const x = Math.min(...r.map(r => r.left)), y = Math.min(...r.map(r => r.top)); return new DOMRect(x, y, Math.max(...r.map(r => r.right)) - x, Math.max(...r.map(r => r.bottom)) - y); }
  compareBoundaryPoints(h, r) { const s = h === 0 || h === 3 ? [r.startContainer, r.startOffset] : [r.endContainer, r.endOffset], t = h === 0 || h === 1 ? [this.startContainer, this.startOffset] : [this.endContainer, this.endOffset]; return this.#cmp(...t, ...s); } isPointInRange(n, o) { return this.#cmp(n, o, this.startContainer, this.startOffset) >= 0 && this.#cmp(n, o, this.endContainer, this.endOffset) <= 0; } intersectsNode(n) { return this.#cmp(n, 0, this.endContainer, this.endOffset) < 0 && this.#cmp(n, lengthOf(n), this.startContainer, this.startOffset) > 0; }
}
"START_TO_START START_TO_END END_TO_END END_TO_START".split(" ").forEach((n, i) => { Range[n] = Range.prototype[n] = i; });
class Selection { #r = null; get direction() { return this.isCollapsed ? "none" : "forward"; } get rangeCount() { return this.#r ? 1 : 0; } getRangeAt() { if (!this.#r) throw new DOMException("0 is not a valid index.", "IndexSizeError"); return this.#r; } addRange(r) { this.#r ||= r; } removeAllRanges() { this.#r = null; } empty() { this.#r = null; } removeRange() { this.#r = null; } get isCollapsed() { return !this.#r || this.#r.collapsed; } get type() { return !this.#r ? "None" : this.#r.collapsed ? "Caret" : "Range"; } get anchorNode() { return this.#r?.startContainer ?? null; } get anchorOffset() { return this.#r?.startOffset ?? 0; } get focusNode() { return this.#r?.endContainer ?? null; } get focusOffset() { return this.#r?.endOffset ?? 0; } collapse(n, o = 0) { if (!n) return this.empty(); this.#r = new Range; this.#r.setStart(n, o); this.#r.collapse(true); } setPosition(n, o) { this.collapse(n, o); } collapseToStart() { this.#r?.collapse(true); } collapseToEnd() { this.#r?.collapse(false); } selectAllChildren(n) { this.#r = new Range; this.#r.selectNodeContents(n); } setBaseAndExtent(a, i, b, j) { this.#r = new Range; this.#r.setStart(a, i); this.#r.setEnd(b, j); } extend(n, o) { this.#r?.setEnd(n, o); } containsNode(n) { return !!this.#r?.intersectsNode(n); } deleteFromDocument() { this.#r?.deleteContents(); } modify() { } toString() { return this.#r?.toString() || sys.selectedText(); } }
const selection = new Selection; expose(TreeWalker, NodeIterator, Range, Selection);

// ── observers ──
const mutations = new Set; let mutationQueued = false;
class MutationRecord { }
class MutationObserver {
  constructor(f) { if (typeof f !== "function") throw new TypeError("Failed to construct 'MutationObserver': parameter 1 is not of type 'Function'."); this[S] = { f, targets: new Map, records: [] }; }
  observe(n, o = {}) { const opt = { ...o }; if ((opt.attributeOldValue || opt.attributeFilter) && opt.attributes === undefined) opt.attributes = true; if (opt.characterDataOldValue && opt.characterData === undefined) opt.characterData = true; if (!opt.childList && !opt.attributes && !opt.characterData) throw new TypeError("The options object must set at least one of 'attributes', 'characterData', or 'childList' to true."); this[S].targets.set(n, opt); mutations.add(this); sys.observing(true); }
  disconnect() { this[S].targets.clear(); this[S].records = []; mutations.delete(this); if (!mutations.size) sys.observing(false); }
  takeRecords() { const r = this[S].records; this[S].records = []; return r; }
}
sys.setRecorder((type, target, name, old, added, removed, prev, next) => {
  for (const m of mutations) {
    const s = m[S]; let hit = null, oldWanted = false;
    for (let n = target; n && !hit; n = sys.parent(n)) { const o = s.targets.get(n); if (o && o[type] && (n === target || o.subtree) && !(type === "attributes" && o.attributeFilter && !o.attributeFilter.includes(name))) { hit = o; oldWanted = type === "attributes" ? !!o.attributeOldValue : !!o.characterDataOldValue; } }
    if (!hit) continue;
    s.records.push(assign(create(MutationRecord.prototype), { type, target, attributeName: name, attributeNamespace: null, oldValue: oldWanted ? old : null, addedNodes: nodeList(added), removedNodes: nodeList(removed), previousSibling: prev, nextSibling: next }));
    if (!mutationQueued) { mutationQueued = true; later(() => { mutationQueued = false; for (const m of [...mutations]) { const r = m.takeRecords(); if (r.length) guard(m[S].f, m, r, m); } }); }
  }
});
sys.setSlots(() => later(() => later(() => { for (const s of sys.changedSlots()) fire(s, "slotchange", Event, { bubbles: true }); })));
const nodeList = a => sys.nodeList(a);
const resizers = new Set, intersectors = new Set;
class ResizeObserverSize { constructor(w, h) { this.inlineSize = w; this.blockSize = h; } } class ResizeObserverEntry { }
class ResizeObserver { constructor(f) { this[S] = { f, targets: new Map }; } observe(n) { this[S].targets.set(n, null); resizers.add(this); sys.requestFrame(); } unobserve(n) { this[S].targets.delete(n); } disconnect() { this[S].targets.clear(); resizers.delete(this); } }
class IntersectionObserverEntry { get [Symbol.toStringTag]() { return "IntersectionObserverEntry"; } }
class IntersectionObserver {
  constructor(f, o = {}) { const t = [].concat(o.threshold ?? 0); this[S] = { f, root: o.root ?? null, margin: o.rootMargin || "0px", targets: new Map, pending: [] }; defineProperty(this, "thresholds", { value: t.length ? t.map(Number).sort((a, b) => a - b) : [0], enumerable: true }); }
  get root() { return this[S].root; } get rootMargin() { return this[S].margin; } observe(n) { if (!this[S].targets.has(n)) this[S].targets.set(n, -2); intersectors.add(this); sys.requestFrame(); } unobserve(n) { this[S].targets.delete(n); } disconnect() { this[S].targets.clear(); intersectors.delete(this); } takeRecords() { return []; }
}
for (const k of ["boundingClientRect", "intersectionRatio", "intersectionRect", "isIntersecting", "rootBounds", "target", "time"]) defineProperty(IntersectionObserverEntry.prototype, k, { get() { return this[D]?.[k]; }, configurable: true, enumerable: true });
const margins = (m, w, h) => { const v = m.trim().split(/\s+/), g = [v[0], v[1] ?? v[0], v[2] ?? v[0], v[3] ?? v[1] ?? v[0]]; return g.map((x, i) => (parseFloat(x) || 0) * (x.endsWith("%") ? (i % 2 ? w : h) / 100 : 1)); };
/** Layout-dependent observers, run after each frame's layout. */
const lookAtMedia = () => { for (const q of queries) { const s = q[S], m = sys.matchMedia(s.q); if (m !== s.last) { s.last = m; fire(q, "change", globals.MediaQueryListEvent, { media: s.q, matches: m }); } } };
const printPage = () => {
  fire(window, "beforeprint"); sys.printing(true); lookAtMedia();
  try { sys.print(); } finally { sys.printing(false); lookAtMedia(); fire(window, "afterprint"); }
};
sys.setPrint(printPage);
sys.setObservers(() => {
  lookAtMedia();
  for (const o of [...resizers]) {
    const out = [];
    for (const [n, last] of o[S].targets) { const r = sys.contentBox(n); if (!last || last[2] !== r[2] || last[3] !== r[3]) { o[S].targets.set(n, r); if (last || r[2] || r[3]) out.push(assign(create(ResizeObserverEntry.prototype), { target: n, contentRect: new DOMRectReadOnly(r[0], r[1], r[2], r[3]), contentBoxSize: [new ResizeObserverSize(r[2], r[3])], borderBoxSize: [new ResizeObserverSize(r[4], r[5])], devicePixelContentBoxSize: [new ResizeObserverSize(r[2] * devicePixelRatio, r[3] * devicePixelRatio)] })); } }
    if (out.length) guard(o[S].f, o, out, o);
  }
  for (const o of [...intersectors]) {
    const s = o[S], out = [], root = s.root && s.root !== document ? rectOf(sys.rect(s.root)) : new DOMRect(0, 0, innerWidth, innerHeight), g = margins(s.margin, root.width, root.height), R = { l: root.left - g[3], t: root.top - g[0], r: root.right + g[1], b: root.bottom + g[2] };
    for (const [n, last] of s.targets) {
      const v = sys.rect(n), r = rectOf(v), c = v[4] ? sys.clipRect(n, s.root) : null;
      const l = Math.max(R.l, r.left, c ? c[0] : -Infinity), t = Math.max(R.t, r.top, c ? c[1] : -Infinity), x = Math.min(R.r, r.right, c ? c[2] : Infinity), y = Math.min(R.b, r.bottom, c ? c[3] : Infinity), hit = !!v[4] && x >= l && y >= t;
      const area = r.width * r.height, ratio = hit ? area ? (x - l) * (y - t) / area : 1 : 0; let step = -1; if (hit) { step = 0; for (const th of o.thresholds) if (ratio >= th) step++; }
      if (step !== last) { s.targets.set(n, step); const e = create(IntersectionObserverEntry.prototype); e[D] = { target: n, time: performance.now(), boundingClientRect: r, intersectionRect: hit ? new DOMRect(l, t, x - l, y - t) : new DOMRect, intersectionRatio: ratio, isIntersecting: hit, rootBounds: new DOMRect(R.l, R.t, R.r - R.l, R.b - R.t) }; out.push(e); }
    }
    if (out.length) guard(s.f, o, out, o);
  }
  return resizers.size + intersectors.size + queries.size;
});
const perfObservers = new Set;
class PerformanceObserver { constructor(f) { this[S] = f; } observe(o) { this.types = o.entryTypes ?? [o.type]; perfObservers.add(this); if (o.buffered) later(() => { const l = entries.filter(e => this.types.includes(e.entryType)); l.length && guard(this[S], this, entryList(l), this); }); } disconnect() { perfObservers.delete(this); } takeRecords() { return []; } static get supportedEntryTypes() { return ["mark", "measure", "navigation", "resource"]; } }
expose(MutationObserver, MutationRecord, ResizeObserver, ResizeObserverEntry, ResizeObserverSize, IntersectionObserver, IntersectionObserverEntry, PerformanceObserver);

// ── performance ──
class PerformanceEntry { constructor(name, entryType, startTime, duration, detail) { assign(this, { name, entryType, startTime, duration }); if (detail !== undefined) this.detail = detail; } toJSON() { return { ...this }; } }
class PerformanceMark extends PerformanceEntry { constructor(n, o) { super(String(n), "mark", o?.startTime ?? performance.now(), 0, o?.detail ?? null); } } class PerformanceMeasure extends PerformanceEntry { } class PerformanceResourceTiming extends PerformanceEntry { } class PerformanceNavigationTiming extends PerformanceResourceTiming { }
const entries = [], entryList = l => ({ getEntries: () => l, getEntriesByType: t => l.filter(e => e.entryType === t), getEntriesByName: n => l.filter(e => e.name === n) });
const addEntry = e => { entries.push(e); if (entries.length > 2000) entries.splice(0, 1000); for (const o of perfObservers) if (o.types.includes(e.entryType)) later(() => guard(o[S], o, entryList([e]), o)); return e; };
const origin = sys.timeOrigin(), timing = () => { const t = Math.floor(origin), n = sys.navTiming(); return { navigationStart: t, unloadEventStart: 0, unloadEventEnd: 0, redirectStart: 0, redirectEnd: 0, fetchStart: t, domainLookupStart: t, domainLookupEnd: t, connectStart: t, connectEnd: t, secureConnectionStart: t, requestStart: t, responseStart: t, responseEnd: t, domLoading: t, domInteractive: n[0] && t + n[0], domContentLoadedEventStart: n[1] && t + n[1], domContentLoadedEventEnd: n[2] && t + n[2], domComplete: n[3] && t + n[3], loadEventStart: n[3] && t + n[3], loadEventEnd: n[4] && t + n[4] }; };
const navEntry = () => { const t = timing(), e = new PerformanceNavigationTiming(sys.url(), "navigation", 0, t.loadEventEnd ? t.loadEventEnd - t.navigationStart : 0); for (const k in t) if (k !== "navigationStart") e[k] = t[k] ? t[k] - t.navigationStart : 0; return assign(e, { type: "navigate", initiatorType: "navigation", nextHopProtocol: "h2", redirectCount: 0, transferSize: 0, encodedBodySize: 0, decodedBodySize: 0, workerStart: 0, serverTiming: [] }); };
class Performance extends EventTarget {
  now() { return sys.now(); } get timeOrigin() { return origin; } get timing() { return assign(create(PerformanceTiming.prototype), timing()); } get navigation() { return { type: 0, redirectCount: 0 }; } get memory() { const m = sys.memory(); return { usedJSHeapSize: m, totalJSHeapSize: m * 2, jsHeapSizeLimit: 2147483648 }; }
  mark(n, o) { return addEntry(new PerformanceMark(n, o)); } measure(n, a, b) { let start = 0, end = this.now(), detail = null; const at = x => { if (typeof x === "number") return x; const t = entries.findLast(e => e.entryType === "mark" && e.name === String(x))?.startTime ?? timing()[x] - origin; if (t !== t) throw new DOMException(`The mark '${x}' does not exist.`, "SyntaxError"); return t; }; if (a && typeof a === "object") { if (a.start !== undefined) start = at(a.start); if (a.end !== undefined) end = at(a.end); if (a.duration !== undefined) end = start + a.duration; detail = a.detail ?? null; } else { if (a !== undefined) start = at(a); if (b !== undefined) end = at(b); } return addEntry(new PerformanceMeasure(String(n), "measure", start, end - start, detail)); }
  clearMarks(n) { for (let i = entries.length; i--;) if (entries[i].entryType === "mark" && (n === undefined || entries[i].name === n)) entries.splice(i, 1); } clearMeasures(n) { for (let i = entries.length; i--;) if (entries[i].entryType === "measure" && (n === undefined || entries[i].name === n)) entries.splice(i, 1); } clearResourceTimings() { } setResourceTimingBufferSize() { }
  getEntries() { return [navEntry(), ...entries]; } getEntriesByType(t) { return this.getEntries().filter(e => e.entryType === t); } getEntriesByName(n, t) { return this.getEntries().filter(e => e.name === n && (!t || e.entryType === t)); } toJSON() { return { timeOrigin: origin, timing: this.timing }; } get eventCounts() { return new Map; }
}
const performance = new Performance; expose(PerformanceEntry, PerformanceMark, PerformanceMeasure, PerformanceResourceTiming, PerformanceNavigationTiming, Performance);

// ── URL ──
const decodeForm = s => { s = s.replace(/\+/g, " "); try { return decodeURIComponent(s); } catch { return s.replace(/(%[0-9a-f]{2})+/gi, m => sys.decodeText(Uint8Array.from(m.slice(1).split("%"), h => parseInt(h, 16)), "utf-8", false)); } }, encodeForm = s => encodeURIComponent(s.toWellFormed()).replace(/%20/g, "+").replace(/[!'()~]/g, c => "%" + c.charCodeAt(0).toString(16).toUpperCase());
class URLSearchParams {
  #l = []; #u = null;
  constructor(i = "", u) { if (u !== undefined && u?.[S]) this.#u = u; if (typeof i === "object" && i !== null || typeof i === "function") { if (typeof i[Symbol.iterator] === "function") for (const p of i) { const [k, v] = p; this.#l.push([String(k), String(v)]); } else for (const k of keys(i)) this.#l.push([k, String(i[k])]); } else this.#parse(String(i)); }
  #parse(s) { this.#l = s.replace(/^\?/, "").split("&").filter(Boolean).map(p => { const i = p.indexOf("="); return i < 0 ? [decodeForm(p), ""] : [decodeForm(p.slice(0, i)), decodeForm(p.slice(i + 1))]; }); }
  #sync() { if (this.#u) sys.urlSet(this.#u, "search", this.toString()); } static reset(p, s) { p.#parse(s); }
  append(k, v) { this.#l.push([String(k), String(v)]); this.#sync(); } delete(k, v) { this.#l = this.#l.filter(p => p[0] !== String(k) || (v !== undefined && p[1] !== String(v))); this.#sync(); } get(k) { return this.#l.find(p => p[0] === String(k))?.[1] ?? null; } getAll(k) { return this.#l.filter(p => p[0] === String(k)).map(p => p[1]); } has(k, v) { return this.#l.some(p => p[0] === String(k) && (v === undefined || p[1] === String(v))); }
  set(k, v) { k = String(k); const i = this.#l.findIndex(p => p[0] === k); if (i < 0) this.#l.push([k, String(v)]); else { this.#l[i][1] = String(v); this.#l = this.#l.filter((p, j) => j <= i || p[0] !== k); } this.#sync(); } sort() { this.#l.sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0); this.#sync(); } forEach(f, t) { for (const [k, v] of this.#l) f.call(t, v, k, this); } get size() { return this.#l.length; }
  *entries() { for (const p of this.#l) yield [p[0], p[1]]; } *keys() { for (const p of this.#l) yield p[0]; } *values() { for (const p of this.#l) yield p[1]; } [Symbol.iterator]() { return this.entries(); } toString() { return this.#l.map(p => encodeForm(p[0]) + "=" + encodeForm(p[1])).join("&"); }
}
const resetParams = URLSearchParams.reset; delete URLSearchParams.reset;
class URL {
  constructor(u, base) { const p = sys.parseURL(String(u), base === undefined ? undefined : String(base)); if (!p) throw new TypeError(`Failed to construct 'URL': Invalid URL`); this[S] = p; }
  static canParse(u, b) { return !!sys.parseURL(String(u), b === undefined ? undefined : String(b)); } static parse(u, b) { try { return new URL(u, b); } catch { return null; } }
  static createObjectURL(b) { const u = sys.putBlob(b.type ?? "", b instanceof Blob ? b[S].bytes : new Uint8Array); blobs.set(u, b); return u; } static revokeObjectURL(u) { blobs.delete(u); sys.dropBlob(String(u)); }
  get searchParams() { return this[D] || (this[D] = new URLSearchParams(this.search, this)); } toString() { return this.href; } toJSON() { return this.href; }
}
["href", "origin", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"].forEach((k, i) => defineProperty(URL.prototype, k, { get() { return this[S][i]; }, set: k === "origin" ? undefined : function (v) { sys.urlSet(this, k, String(v)); if (this[D] && (k === "href" || k === "search")) resetParams(this[D], this.search); }, enumerable: true, configurable: true }));
sys.setURLState(u => u[S], (u, p) => { u[S] = p; });
const blobs = new Map; expose(URL, URLSearchParams); window.webkitURL = URL;

// ── binary data ──
class TextEncoder { get encoding() { return "utf-8"; } encode(s = "") { return sys.encodeText(String(s)); } encodeInto(s, u) { const b = sys.encodeText(s).subarray(0, u.length); u.set(b); return { read: s.length, written: b.length }; } }
class TextDecoder { #e; #f; #i; constructor(e = "utf-8", o = {}) { this.#e = String(e).toLowerCase().replace(/^(utf8|unicode-1-1-utf-8)$/, "utf-8"); this.#f = !!o.fatal; this.#i = !!o.ignoreBOM; this.rest = []; } get encoding() { return this.#e; } get fatal() { return this.#f; } get ignoreBOM() { return this.#i; } decode(b, o) { let u = b === undefined ? new Uint8Array : toBytes(b); if (this.rest.length) { const n = new Uint8Array(this.rest.length + u.length); n.set(this.rest); n.set(u, this.rest.length); u = n; this.rest = []; } if (o?.stream && this.#e === "utf-8") { let i = u.length, k = 0; while (i > 0 && k < 3 && (u[i - 1] & 0xc0) === 0x80) { i--; k++; } if (i > 0 && u[i - 1] >= 0xc0 && k < (u[i - 1] >= 0xf0 ? 3 : u[i - 1] >= 0xe0 ? 2 : 1)) { this.rest = [...u.subarray(i - 1)]; u = u.subarray(0, i - 1); } } return sys.decodeText(u, this.#e, this.#f); } }
const toBytes = b => b instanceof Uint8Array ? b : ArrayBuffer.isView(b) ? new Uint8Array(b.buffer, b.byteOffset, b.byteLength) : b instanceof ArrayBuffer ? new Uint8Array(b) : sys.encodeText(String(b));
class Blob {
  constructor(parts = [], o = {}) { const l = []; let n = 0; for (const p of parts) { const b = p instanceof Blob ? p[S].bytes : toBytes(p); l.push(b); n += b.length; } const u = new Uint8Array(n); n = 0; for (const b of l) { u.set(b, n); n += b.length; } this[S] = { bytes: u, type: String(o.type ?? "").toLowerCase() }; }
  get size() { return this[S].bytes.length; } get type() { return this[S].type; } slice(a = 0, b = this.size, t = "") { return new Blob([this[S].bytes.slice(a, b)], { type: t }); } text() { return Promise.resolve(sys.decodeText(this[S].bytes, "utf-8", false)); } arrayBuffer() { return Promise.resolve(this[S].bytes.slice().buffer); } bytes() { return Promise.resolve(this[S].bytes.slice()); } stream() { return streamOf(this[S].bytes); }
}
class File extends Blob { constructor(p, name, o = {}) { super(p, o); this[S].name = String(name); this[S].time = o.lastModified ?? Date.now(); } get name() { return this[S].name; } get lastModified() { return this[S].time; } get webkitRelativePath() { return ""; } }
class FileList { get length() { return 0; } item() { return null; } *[Symbol.iterator]() { } } const emptyFiles = new FileList;
const dataBlob = u => { const [h, d] = u.split(","); return new Blob([Uint8Array.from(atob(d), c => c.charCodeAt(0))], { type: h.slice(5).split(";")[0] }); };
class FileReader extends EventTarget { constructor() { super(); this.readyState = 0; this.result = null; this.error = null; } #go(f) { this.readyState = 1; setTimeout(() => { this.result = f(); this.readyState = 2; for (const t of ["load", "loadend"]) fire(this, t, ProgressEvent); }, 0); } readAsText(b) { this.#go(() => sys.decodeText(b[S].bytes, "utf-8", false)); } readAsArrayBuffer(b) { this.#go(() => b[S].bytes.slice().buffer); } readAsDataURL(b) { this.#go(() => `data:${b.type || "application/octet-stream"};base64,${sys.base64(b[S].bytes)}`); } readAsBinaryString(b) { this.#go(() => String.fromCharCode(...b[S].bytes)); } abort() { } }
events(FileReader, "abort error load loadend loadstart progress"); expose(TextEncoder, TextDecoder, Blob, File, FileList, FileReader);
class FormData {
  #l = []; constructor(form, by) { if (form !== undefined) { if (form?.localName !== "form") throw new TypeError("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'."); this.#l = sys.formData(form, by ?? null); } }
  append(k, v, n) { this.#l.push([String(k), v instanceof Blob ? v instanceof File && n === undefined ? v : new File([v], n ?? "blob", { type: v.type }) : String(v)]); } set(k, v, n) { const i = this.#l.findIndex(p => p[0] === String(k)); this.delete(k); this.append(k, v, n); if (i >= 0) this.#l.splice(i, 0, this.#l.pop()); } delete(k) { this.#l = this.#l.filter(p => p[0] !== String(k)); } get(k) { return this.#l.find(p => p[0] === String(k))?.[1] ?? null; } getAll(k) { return this.#l.filter(p => p[0] === String(k)).map(p => p[1]); } has(k) { return this.#l.some(p => p[0] === String(k)); } forEach(f, t) { for (const [k, v] of this.#l) f.call(t, v, k, this); }
  *entries() { yield* this.#l.map(p => [...p]); } *keys() { for (const p of this.#l) yield p[0]; } *values() { for (const p of this.#l) yield p[1]; } [Symbol.iterator]() { return this.entries(); }
}
expose(FormData);

// ── streams ──
class ReadableStreamDefaultReader { constructor(s) { if (s[S].reader) throw new TypeError("ReadableStream is locked"); s[S].reader = this; this[S] = s; this.closed = new Promise((ok, no) => { s[S].onclose = ok; s[S].onerror = no; }); this.closed.catch(noop); } read() { const s = this[S]?.[S]; if (!s) return Promise.reject(new TypeError("Reader was released")); if (s.queue.length) { const value = s.queue.shift(); if (s.closing && !s.queue.length) finish(s); else pull(s); return Promise.resolve({ value, done: false }); } if (s.state === "closed") return Promise.resolve({ value: undefined, done: true }); if (s.state === "errored") return Promise.reject(s.error); return new Promise((ok, no) => { s.waiting.push([ok, no]); pull(s); }); } releaseLock() { if (this[S]) { this[S][S].reader = null; this[S] = null; } } cancel(r) { return this[S].cancel(r, true); } }
const finish = s => { s.state = "closed"; for (const w of s.waiting.splice(0)) w[0]({ value: undefined, done: true }); s.onclose?.(); };
const pull = s => { if (s.pulling || s.state !== "readable" || s.closing || !s.src.pull || !s.started) return; s.pulling = true; Promise.resolve().then(() => s.src.pull(s.ctl)).then(() => { s.pulling = false; if (s.waiting.length && !s.queue.length) pull(s); }, e => s.ctl.error(e)); };
class ReadableStreamDefaultController { constructor(s) { this[S] = s; } get desiredSize() { return this[S].high - this[S].queue.length; } enqueue(v) { const s = this[S]; if (s.closing || s.state !== "readable") throw new TypeError("Stream is closed"); if (s.waiting.length) s.waiting.shift()[0]({ value: v, done: false }); else s.queue.push(v); } close() { const s = this[S]; if (s.queue.length) s.closing = true; else finish(s); } error(e) { const s = this[S]; if (s.state !== "readable") return; s.state = "errored"; s.error = e; s.queue = []; for (const w of s.waiting.splice(0)) w[1](e); s.onerror?.(e); } get byobRequest() { return null; } }
class ReadableStream {
  constructor(src = {}, o = {}) { const s = this[S] = { src, queue: [], waiting: [], state: "readable", reader: null, high: o.highWaterMark ?? 1, started: false }; s.ctl = new ReadableStreamDefaultController(s); Promise.resolve(src.start?.(s.ctl)).then(() => { s.started = true; pull(s); }, e => s.ctl.error(e)); }
  get locked() { return !!this[S].reader; } getReader() { return new ReadableStreamDefaultReader(this); } cancel(r, own) { if (this.locked && !own) return Promise.reject(new TypeError("Cannot cancel a locked stream")); const s = this[S]; s.queue = []; if (s.state === "readable") finish(s); return Promise.resolve(s.src.cancel?.(r)); }
  tee() { const r = this.getReader(), a = [], mk = i => new ReadableStream({ start(c) { a[i] = c; }, async pull() { const { value, done } = await r.read(); for (const c of a) try { done ? c.close() : c.enqueue(value); } catch { } } }); return [mk(0), mk(1)]; }
  async pipeTo(w) { const r = this.getReader(), x = w.getWriter(); for (;;) { const { value, done } = await r.read(); if (done) break; await x.write(value); } await x.close(); } pipeThrough(t) { this.pipeTo(t.writable).catch(noop); return t.readable; } async *[Symbol.asyncIterator]() { const r = this.getReader(); try { for (;;) { const { value, done } = await r.read(); if (done) return; yield value; } } finally { r.releaseLock(); } } values() { return this[Symbol.asyncIterator](); }
  static from(it) { const i = (it[Symbol.asyncIterator] ?? it[Symbol.iterator]).call(it); return new ReadableStream({ async pull(c) { const { value, done } = await i.next(); done ? c.close() : c.enqueue(value); } }); }
}
class WritableStream { constructor(sink = {}) { this[S] = { sink, tail: Promise.resolve(sink.start?.({ error() { } })), locked: false }; } get locked() { return this[S].locked; } getWriter() { this[S].locked = true; const s = this[S]; return { write: v => s.tail = s.tail.then(() => s.sink.write?.(v)), close: () => s.tail = s.tail.then(() => s.sink.close?.()), abort: r => Promise.resolve(s.sink.abort?.(r)), releaseLock() { s.locked = false; }, get ready() { return Promise.resolve(); }, get closed() { return s.tail; }, desiredSize: 1 }; } close() { return this.getWriter().close(); } abort(r) { return this.getWriter().abort(r); } }
class TransformStream { constructor(t = {}) { let c; this.readable = new ReadableStream({ start(x) { c = x; c.terminate = () => c.close(); t.start?.(c); } }); this.writable = new WritableStream({ write: v => t.transform ? t.transform(v, c) : c.enqueue(v), async close() { await t.flush?.(c); c.close(); } }); } }
class TextDecoderStream extends TransformStream { constructor(e) { const d = new TextDecoder(e); super({ transform(b, c) { const s = d.decode(b, { stream: true }); if (s) c.enqueue(s); } }); } } class TextEncoderStream extends TransformStream { constructor() { const e = new TextEncoder; super({ transform(s, c) { c.enqueue(e.encode(s)); } }); } }
const streamOf = u => new ReadableStream({ start(c) { if (u.length) c.enqueue(u); c.close(); } }); expose(ReadableStream, ReadableStreamDefaultReader, ReadableStreamDefaultController, WritableStream, TransformStream, TextDecoderStream, TextEncoderStream);

// ── network ──
class Headers {
  #m = new Map; constructor(i) { if (i == null) return; if (typeof i !== "object") throw new TypeError("Failed to construct 'Headers'"); for (const [k, v] of typeof i[Symbol.iterator] === "function" ? i : Object.entries(i)) this.append(k, v); }
  #n(k) { k = String(k).toLowerCase(); if (!/^[!#$%&'*+\-.^_`|~\w]+$/.test(k)) throw new TypeError(`Invalid name`); return k; } append(k, v) { k = this.#n(k); v = String(v).trim(); this.#m.set(k, this.#m.has(k) ? this.#m.get(k) + ", " + v : v); } set(k, v) { this.#m.set(this.#n(k), String(v).trim()); } get(k) { return this.#m.get(this.#n(k)) ?? null; } has(k) { return this.#m.has(this.#n(k)); } delete(k) { this.#m.delete(this.#n(k)); } forEach(f, t) { for (const [k, v] of this) f.call(t, v, k, this); } getSetCookie() { return []; }
  *entries() { for (const k of [...this.#m.keys()].sort()) yield [k, this.#m.get(k)]; } *keys() { for (const [k] of this.entries()) yield k; } *values() { for (const [, v] of this.entries()) yield v; } [Symbol.iterator]() { return this.entries(); }
}
/** Body bytes and the content type they imply. */
const extract = b => {
  if (b == null) return [null, null]; if (b instanceof Blob) return [b[S].bytes, b.type || null]; if (b instanceof URLSearchParams) return [sys.encodeText(b.toString()), "application/x-www-form-urlencoded;charset=UTF-8"]; if (b instanceof ArrayBuffer || ArrayBuffer.isView(b)) return [toBytes(b).slice(), null];
  if (b instanceof FormData) { const m = "----OxideFormBoundary" + sys.randomHex(16), out = []; for (const [k, v] of b) { const n = k.replace(/"/g, "%22").replace(/\r?\n/g, "%0D%0A"); if (typeof v === "string") out.push(`--${m}\r\nContent-Disposition: form-data; name="${n}"\r\n\r\n${v}\r\n`); else out.push(`--${m}\r\nContent-Disposition: form-data; name="${n}"; filename="${v.name}"\r\nContent-Type: ${v.type || "application/octet-stream"}\r\n\r\n`, v, "\r\n"); } out.push(`--${m}--\r\n`); return [new Blob(out)[S].bytes, "multipart/form-data; boundary=" + m]; }
  return [sys.encodeText(String(b)), "text/plain;charset=UTF-8"];
};
const bodyMixin = {
  get bodyUsed() { return !!this[S].used; }, get body() { const s = this[S]; if (!s.bytes && !s.stream) return null; return s.stream ||= new ReadableStream({ start(c) { s.used = false; if (s.bytes.length) c.enqueue(s.bytes); c.close(); } }); },
  async arrayBuffer() { return (await take(this)).slice().buffer; }, async bytes() { return (await take(this)).slice(); }, async text() { return sys.decodeText(await take(this), "utf-8", false); }, async json() { return JSON.parse(sys.decodeText(await take(this), "utf-8", false)); }, async blob() { return new Blob([await take(this)], { type: this.headers.get("content-type") ?? "" }); },
  async formData() { const t = this.headers.get("content-type") ?? "", f = new FormData; if (t.includes("urlencoded")) for (const [k, v] of new URLSearchParams(await this.text())) f.append(k, v); else throw new TypeError("Could not parse content as FormData."); return f; },
};
const take = async o => { const s = o[S]; if (s.used || (s.stream && s.stream.locked)) throw new TypeError("body stream already read"); s.used = true; if (s.stream) { const l = []; for await (const c of s.stream) l.push(c); return new Blob(l)[S].bytes; } return s.bytes ?? new Uint8Array; };
class Request {
  constructor(i, o = {}) {
    const from = i instanceof Request ? i : null, url = from ? from.url : sys.parseURL(String(i), sys.base())?.[0]; if (!url) throw new TypeError(`Failed to parse URL from ${i}`);
    const method = String(o.method ?? from?.method ?? "GET"), up = method.toUpperCase(), m = /^(GET|HEAD|POST|PUT|DELETE|OPTIONS)$/.test(up) ? up : method; let [bytes, type] = o.body !== undefined ? extract(o.body instanceof ReadableStream ? null : o.body) : from ? [from[S].bytes, null] : [null, null]; if (o.body != null && (m === "GET" || m === "HEAD")) throw new TypeError("Request with GET/HEAD method cannot have body.");
    this[S] = { url, method: m, bytes, headers: new Headers(o.headers ?? from?.headers), signal: o.signal ?? from?.signal ?? new AbortController().signal, mode: o.mode ?? from?.mode ?? "cors", credentials: o.credentials ?? from?.credentials ?? "same-origin", cache: o.cache ?? "default", redirect: o.redirect ?? "follow", referrer: "about:client", integrity: o.integrity ?? "", keepalive: !!o.keepalive, destination: "", referrerPolicy: o.referrerPolicy ?? "" }; if (type && !this[S].headers.has("content-type")) this[S].headers.set("content-type", type);
  } clone() { return new Request(this); }
}
for (const k of ["url", "method", "headers", "signal", "mode", "credentials", "cache", "redirect", "referrer", "integrity", "keepalive", "destination", "referrerPolicy"]) defineProperty(Request.prototype, k, { get() { return this[S][k]; }, enumerable: true, configurable: true });
class Response {
  constructor(b = null, o = {}) { const status = o.status ?? 200; if (!(status >= 200 && status <= 599)) throw new RangeError(`The status provided (${status}) is outside the range [200, 599].`); const st = b instanceof ReadableStream, [bytes, type] = st ? [null, null] : extract(b); this[S] = { bytes, stream: st ? b : null, status, statusText: String(o.statusText ?? ""), headers: new Headers(o.headers), url: "", type: "default", redirected: false }; if (type && !this[S].headers.has("content-type")) this[S].headers.set("content-type", type); }
  get ok() { return this[S].status >= 200 && this[S].status < 300; } clone() { const s = this[S]; if (s.used) throw new TypeError("Response body is already used"); const r = create(Response.prototype); if (s.stream) { const [a, b] = s.stream.tee(); s.stream = a; r[S] = { ...s, stream: b, headers: new Headers(s.headers) }; } else r[S] = { ...s, headers: new Headers(s.headers) }; return r; }
  static json(v, o = {}) { const r = new Response(JSON.stringify(v), o); r.headers.set("content-type", "application/json"); return r; } static error() { const r = new Response; r[S].type = "error"; r[S].status = 0; return r; } static redirect(u, s = 302) { return assignState(new Response(null, { headers: { location: sys.resolve(u) } }), { status: s }); }
}
const assignState = (r, o) => { assign(r[S], o); return r; };
for (const k of ["status", "statusText", "headers", "url", "type", "redirected"]) defineProperty(Response.prototype, k, { get() { return this[S][k]; }, enumerable: true, configurable: true });
mixin(Request, bodyMixin); mixin(Response, bodyMixin); expose(Headers, Request, Response);
const forbidden = /^(accept-charset|accept-encoding|access-control-request-.*|connection|content-length|cookie2?|date|dnt|expect|host|keep-alive|origin|referer|te|trailer|transfer-encoding|upgrade|via|proxy-.*|sec-.*)$/;
const send = (r, done) => { const t = performance.now(), h = [...r.headers].filter(([k]) => !forbidden.test(k)); if (blobs.has(r.url)) { const b = blobs.get(r.url); setTimeout(() => done(200, "OK", r.url, [["content-type", b.type], ["content-length", String(b.size)]], b[S].bytes, "basic"), 0); return 0; } return sys.request(r.method, r.url, h, r[S].bytes, r.mode, r.credentials, (...a) => { const e = new PerformanceResourceTiming(r.url, "resource", t, performance.now() - t); assign(e, { initiatorType: "fetch", responseEnd: performance.now(), transferSize: a[4]?.length ?? 0, decodedBodySize: a[4]?.length ?? 0 }); addEntry(e); done(...a); }); };
const fetch = function fetch(input, init) {
  return new Promise((ok, no) => {
    const r = new Request(input, init), sig = r.signal; if (sig.aborted) return no(sig.reason);
    const stop = () => { sys.cancel(id); no(sig.reason); };
    const id = send(r, (status, text, url, headers, bytes, type) => { sig.removeEventListener("abort", stop); if (status === 0 && type !== "opaque") return no(new TypeError("Failed to fetch")); const x = create(Response.prototype); x[S] = { bytes, stream: null, status, statusText: text, headers: new Headers(headers), url, type, redirected: url !== r.url }; ok(x); });
    sig.addEventListener("abort", stop, { once: true });
  });
};
class XMLHttpRequestEventTarget extends EventTarget { } events(XMLHttpRequestEventTarget, "abort error load loadend loadstart progress timeout"); class XMLHttpRequestUpload extends XMLHttpRequestEventTarget { }
class XMLHttpRequest extends XMLHttpRequestEventTarget {
  constructor() { super(); this[S] = { state: 0, status: 0, text: "", url: "", headers: null, bytes: null, id: 0, type: "", timeout: 0, creds: false }; this.upload = new XMLHttpRequestUpload; }
  get readyState() { return this[S].state; } get status() { return this[S].status; } get statusText() { return this[S].text; } get responseURL() { return this[S].url; } get timeout() { return this[S].timeout; } set timeout(v) { this[S].timeout = +v; } get withCredentials() { return this[S].creds; } set withCredentials(v) { this[S].creds = !!v; } get responseType() { return this[S].type; } set responseType(v) { this[S].type = v; }
  open(m, u, async = true) { const p = sys.parseURL(String(u), sys.base()); if (!p) throw new DOMException("Failed to execute 'open' on 'XMLHttpRequest': Invalid URL", "SyntaxError"); if (this[S].id) sys.cancel(this[S].id); assign(this[S], { method: String(m), target: p[0], async, req: new Headers, state: 1, status: 0, text: "", bytes: null, headers: null, sent: false, cached: undefined }); fire(this, "readystatechange"); }
  setRequestHeader(k, v) { if (this[S].state !== 1 || this[S].sent) throw new DOMException("The object's state must be OPENED.", "InvalidStateError"); this[S].req.append(k, v); } overrideMimeType(m) { this[S].mime = m; }
  send(body = null) {
    const s = this[S]; if (s.state !== 1 || s.sent) throw new DOMException("The object's state must be OPENED.", "InvalidStateError"); s.sent = true; if (body?.nodeType === 9) body = body.documentElement.outerHTML; const get = /^(get|head)$/i.test(s.method), r = new Request(s.target, { method: s.method, headers: s.req, body: get ? undefined : body, credentials: s.creds ? "include" : "same-origin" });
    const done = (status, text, url, headers, bytes) => { s.id = 0; clearTimeout(s.timer); if (!status) return this.#fail("error"); assign(s, { status, text, url, headers: new Headers(headers), bytes }); if (s.async) { s.state = 2; fire(this, "readystatechange"); s.state = 3; fire(this, "readystatechange"); } s.state = 4; fire(this, "readystatechange"); const p = { loaded: bytes.length, total: bytes.length, lengthComputable: true }; fire(this, "progress", ProgressEvent, p); fire(this, "load", ProgressEvent, p); fire(this, "loadend", ProgressEvent, p); };
    if (!s.async) return done(...sys.requestSync(r.method, r.url, [...r.headers].filter(([k]) => !forbidden.test(k)), r[S].bytes, r.credentials)); fire(this, "loadstart", ProgressEvent); s.id = send(r, done); if (s.timeout > 0) s.timer = setTimeout(() => { sys.cancel(s.id); this.#fail("timeout"); }, s.timeout);
  }
  #fail(t) { const s = this[S]; assign(s, { state: 4, status: 0, text: "", bytes: null, id: 0 }); fire(this, "readystatechange"); fire(this, t, ProgressEvent); fire(this, "loadend", ProgressEvent); } abort() { const s = this[S]; if (s.id) { sys.cancel(s.id); this.#fail("abort"); } s.state = 0; }
  get responseText() { const s = this[S]; return s.bytes ? s.cached ??= sys.decodeText(s.bytes, /charset=([^;]+)/i.exec(s.mime ?? s.headers.get("content-type") ?? "")?.[1]?.trim().toLowerCase() ?? "utf-8", false) : ""; }
  get response() { const s = this[S]; if (s.type === "" || s.type === "text") return this.responseText; if (s.state !== 4 || !s.bytes) return null; return s.value ??= s.type === "json" ? (() => { try { return JSON.parse(this.responseText); } catch { return null; } })() : s.type === "arraybuffer" ? s.bytes.slice().buffer : s.type === "blob" ? new Blob([s.bytes], { type: s.headers.get("content-type") ?? "" }) : s.type === "document" ? parseHTML(this.responseText) : null; }
  get responseXML() { return this[S].type === "document" ? this.response : /xml|html/.test(this[S].headers?.get("content-type") ?? "") ? parseHTML(this.responseText) : null; } getResponseHeader(k) { return this[S].headers?.get(k) ?? null; } getAllResponseHeaders() { return this[S].headers ? [...this[S].headers].map(([k, v]) => `${k}: ${v}\r\n`).join("") : ""; }
}
events(XMLHttpRequest, "readystatechange"); "UNSENT OPENED HEADERS_RECEIVED LOADING DONE".split(" ").forEach((n, i) => { XMLHttpRequest[n] = XMLHttpRequest.prototype[n] = i; }); expose(XMLHttpRequestEventTarget, XMLHttpRequestUpload, XMLHttpRequest);
class WebSocket extends EventTarget {
  constructor(u, protocols = []) {
    super(); let p; try { p = new URL(String(u), sys.base()); } catch { throw new DOMException(`Failed to construct 'WebSocket': The URL '${u}' is invalid.`, "SyntaxError"); }
    if (p.protocol === "http:") p.protocol = "ws:"; else if (p.protocol === "https:") p.protocol = "wss:"; if (!/^wss?:$/.test(p.protocol)) throw new DOMException(`Failed to construct 'WebSocket': The URL's scheme must be either 'http', 'https', 'ws', or 'wss'. '${p.protocol.slice(0, -1)}' is not allowed.`, "SyntaxError"); p.hash = "";
    const l = (typeof protocols === "string" ? [protocols] : [...protocols]).map(String); if (new Set(l).size !== l.length || l.some(x => !/^[!#$%&'*+\-.^_`|~\w]+$/.test(x))) throw new DOMException("Failed to construct 'WebSocket': The subprotocol is invalid.", "SyntaxError");
    if (location.protocol === "https:" && p.protocol === "ws:" && !/^(localhost|127\.\d+\.\d+\.\d+|\[::1\])$/.test(p.hostname)) throw new DOMException("Failed to construct 'WebSocket': An insecure WebSocket connection may not be initiated from a page loaded over HTTPS.", "SecurityError");
    const s = this[S] = { url: p.href, state: 0, protocol: "", type: "blob", id: 0, lost: 0, origin: p.origin };
    const over = (code, reason, clean, bad) => { if (s.state === 3) return; s.state = 3; if (bad) fire(this, "error"); fire(this, "close", globals.CloseEvent, { code, reason, wasClean: clean }); }; s.over = over;
    s.id = sys.live(s.url, l, false, (k, a, b) => {
      if (k === "open") { if (s.state) return; s.state = 1; s.protocol = a; fire(this, "open"); } else if (k === "message") { if (s.state === 1) fire(this, "message", MessageEvent, { data: typeof a === "string" ? a : s.type === "blob" ? new Blob([a]) : a.buffer, origin: s.origin }); } else if (k === "close") over(a, b, a !== 1006, a === 1006 && s.state === 1); else over(1006, "", false, true);
    });
  }
  get url() { return this[S].url; } get readyState() { return this[S].state; } get protocol() { return this[S].protocol; } get extensions() { return ""; } get bufferedAmount() { return sys.liveBuffered(this[S].id) + this[S].lost; } get binaryType() { return this[S].type; } set binaryType(v) { if (v === "blob" || v === "arraybuffer") this[S].type = v; }
  send(d) { const s = this[S]; if (s.state === 0) throw new DOMException("Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.", "InvalidStateError"); d = d instanceof Blob ? d[S].bytes : d instanceof ArrayBuffer || ArrayBuffer.isView(d) ? toBytes(d) : String(d).toWellFormed(); if (s.state === 1) sys.liveSend(s.id, d); else s.lost += d.length; }
  close(code, reason = "") {
    const s = this[S]; if (code !== undefined && code !== 1000 && !(code >= 3000 && code <= 4999)) throw new DOMException(`Failed to execute 'close' on 'WebSocket': The close code must be either 1000, or between 3000 and 4999. ${code} is neither.`, "InvalidAccessError"); reason = String(reason); if (sys.encodeText(reason).length > 123) throw new DOMException("Failed to execute 'close' on 'WebSocket': The close reason must not be greater than 123 UTF-8 bytes.", "SyntaxError");
    if (s.state === 0) { s.state = 2; sys.liveDrop(s.id); setTask(() => s.over(1006, "", false, true)); } else if (s.state === 1) { s.state = 2; sys.liveClose(s.id, code ?? (reason ? 1000 : 0), reason); }
  }
}
events(WebSocket, "open message error close"); "CONNECTING OPEN CLOSING CLOSED".split(" ").forEach((n, i) => { WebSocket[n] = WebSocket.prototype[n] = i; });
class EventSource extends EventTarget {
  constructor(u, o) {
    super(); let p; try { p = new URL(String(u), sys.base()); } catch { throw new DOMException(`Failed to construct 'EventSource': Cannot open an EventSource to '${u}'. The URL is invalid.`, "SyntaxError"); }
    const s = this[S] = { url: p.href, state: 0, creds: !!o?.withCredentials };
    s.id = sys.live(s.url, [], s.creds, (k, name, data, lastEventId) => { if (s.state === 2) return; if (k === "open") { s.state = 1; fire(this, "open"); } else if (k === "event") fire(this, name, MessageEvent, { data, lastEventId, origin: p.origin }); else { s.state = k === "lost" ? 0 : 2; fire(this, "error"); } });
  }
  get url() { return this[S].url; } get readyState() { return this[S].state; } get withCredentials() { return this[S].creds; } close() { this[S].state = 2; sys.liveDrop(this[S].id); }
}
"CONNECTING OPEN CLOSED".split(" ").forEach((n, i) => { EventSource[n] = EventSource.prototype[n] = i; });
events(EventSource, "open message error"); expose(WebSocket, EventSource);

// ── messaging, cloning ──
const clone = (v, seen = new Map) => {
  if (typeof v === "function" || typeof v === "symbol") throw new DOMException(`${String(v)} could not be cloned.`, "DataCloneError"); if (typeof v !== "object" || v === null) return v; if (seen.has(v)) return seen.get(v); const put = r => { seen.set(v, r); return r; };
  if (Array.isArray(v)) { const r = put(new Array(v.length)); for (const k of keys(v)) r[k] = clone(v[k], seen); return r; } if (v instanceof Date) return put(new Date(+v)); if (v instanceof RegExp) return put(new RegExp(v.source, v.flags)); if (v instanceof Map) { const r = put(new Map); for (const [k, x] of v) r.set(clone(k, seen), clone(x, seen)); return r; } if (v instanceof Set) { const r = put(new Set); for (const x of v) r.add(clone(x, seen)); return r; } if (v instanceof ArrayBuffer) return put(v.slice(0)); if (v instanceof DataView) return put(new DataView(clone(v.buffer, seen), v.byteOffset, v.byteLength)); if (ArrayBuffer.isView(v)) return put(new v.constructor(clone(v.buffer, seen), v.byteOffset, v.length)); if (v instanceof Blob || v instanceof MessagePort) return v; if (v instanceof Error) { const r = put(new (globalThis[v.name] ?? Error)(v.message)); r.stack = v.stack; return r; } if (v instanceof Number || v instanceof String || v instanceof Boolean) return put(Object(v.valueOf()));
  if (isNode(v) || v instanceof Event || v === window) throw new DOMException(`${Object.prototype.toString.call(v)} could not be cloned.`, "DataCloneError"); const r = put({}); for (const k of keys(v)) r[k] = clone(v[k], seen); return r;
};
/** A value as text and bytes, for an engine that shares nothing with this one. */
const pack = v => {
  const bytes = [], seen = new Map, bin = b => bytes.push(b) - 1;
  const go = v => {
    if (v === null || typeof v === "string" || typeof v === "boolean") return v; if (v === undefined) return ["u"]; if (typeof v === "number") return Number.isFinite(v) && !Object.is(v, -0) ? v : ["n", Object.is(v, -0) ? "-0" : String(v)]; if (typeof v === "bigint") return ["i", String(v)];
    if (typeof v !== "object" || isNode(v) || v instanceof EventTarget || v instanceof Event || v instanceof Promise || v instanceof WeakMap || v === window) throw new DOMException(`${typeof v === "object" ? Object.prototype.toString.call(v) : String(v)} could not be cloned.`, "DataCloneError");
    if (seen.has(v)) return ["#", seen.get(v)]; seen.set(v, seen.size);
    if (Array.isArray(v)) { const r = ["a"]; for (let i = 0; i < v.length; i++) r.push(go(v[i])); return r; } if (v instanceof Date) return ["d", +v]; if (v instanceof RegExp) return ["r", v.source, v.flags]; if (v instanceof Map) { const r = ["m"]; for (const [k, x] of v) r.push(go(k), go(x)); return r; } if (v instanceof Set) { const r = ["s"]; for (const x of v) r.push(go(x)); return r; }
    if (v instanceof ArrayBuffer) return ["b", bin(new Uint8Array(v))]; if (ArrayBuffer.isView(v)) return ["t", v instanceof DataView ? "DataView" : v[Symbol.toStringTag], go(v.buffer), v.byteOffset, v instanceof DataView ? v.byteLength : v.length];
    if (v instanceof Blob) return ["f", v.type, bin(v[S].bytes), v.name ?? null, v.lastModified ?? null]; if (v instanceof Error) return ["e", String(v.name), String(v.message), String(v.stack ?? "")];
    const r = ["o"]; for (const k of keys(v)) r.push(k, go(v[k])); return r;
  };
  const t = go(v); return [JSON.stringify(t), bytes];
};
const unpack = (text, bytes) => {
  const seen = [], put = r => { seen.push(r); return r; };
  const go = v => {
    if (typeof v !== "object" || v === null) return v; const [t, a, b, c, d] = v;
    switch (t) {
      case "u": return undefined; case "n": return Number(a); case "i": return BigInt(a); case "#": return seen[a]; case "d": return put(new Date(a ?? NaN)); case "r": return put(new RegExp(a, b)); case "b": return put(bytes[a].buffer);
      case "a": { const r = put([]); for (let i = 1; i < v.length; i++) r.push(go(v[i])); return r; } case "o": { const r = put({}); for (let i = 1; i < v.length; i += 2) defineProperty(r, v[i], { value: go(v[i + 1]), writable: true, enumerable: true, configurable: true }); return r; }
      case "m": { const r = put(new Map); for (let i = 1; i < v.length; i += 2) r.set(go(v[i]), go(v[i + 1])); return r; } case "s": { const r = put(new Set); for (let i = 1; i < v.length; i++) r.add(go(v[i])); return r; }
      case "t": { const i = seen.push(null) - 1; return seen[i] = new globalThis[a](go(b), c, d); } case "f": return put(b === undefined || c === null ? new Blob([bytes[b]], { type: a }) : new File([bytes[b]], c, { type: a, lastModified: d }));
      case "e": { const C = { EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError }[a] ?? Error, e = put(new C(b)); defineProperty(e, "stack", { value: c, writable: true, configurable: true }); if (e.name !== a) e.name = a; return e; }
    }
  };
  return go(JSON.parse(text));
};
/** The origin a message is for, from the second argument of `postMessage`. */
const originFor = o => { const t = typeof o === "object" && o ? o.targetOrigin ?? "/" : o ?? "/"; if (t === "*" || t === "/") return t; const p = sys.parseURL(String(t)); if (!p) throw new DOMException(`Failed to execute 'postMessage' on 'Window': Invalid target origin '${t}' in a call to 'postMessage'.`, "SyntaxError"); return p[0]; };
class Worker extends EventTarget {
  constructor(u, o) {
    super(); const p = sys.parseURL(String(u), sys.base()); if (!p) throw new DOMException(`Failed to construct 'Worker': '${u}' is not a valid URL.`, "SyntaxError");
    this[S] = sys.worker(p[0], String(o?.name ?? ""), o?.type === "module", (k, a, b) => { if (k === "fault") return fire(this, "error", ErrorEvent, { message: a, cancelable: true }); let data; try { data = unpack(a, b); } catch { return fire(this, "messageerror", MessageEvent, {}); } fire(this, "message", MessageEvent, { data }); });
  }
  postMessage(v) { sys.workerPost(this[S], ...pack(v)); } terminate() { sys.liveDrop(this[S]); }
}
events(Worker, "message messageerror error"); expose(Worker);
class MessagePort extends EventTarget { constructor(k) { super(); if (k !== S) illegal(); this[S] = { other: null, open: false, queue: [] }; } postMessage(v) { const o = this[S].other; if (!o) return; const data = clone(v); setTask(() => { if (o[S].open) fire(o, "message", MessageEvent, { data }); else o[S].queue.push(data); }); } start() { const s = this[S]; if (s.open) return; s.open = true; for (const data of s.queue.splice(0)) setTask(() => fire(this, "message", MessageEvent, { data })); } close() { if (this[S].other) this[S].other[S].other = null; this[S].other = null; } get onmessage() { return this[L]?.message?.find(l => l.handler)?.callback ?? null; } set onmessage(f) { setHandler(this, "message", f); this.start(); } }
const setTask = f => sys.task(f); events(MessagePort, "messageerror");
class MessageChannel { constructor() { this.port1 = new MessagePort(S); this.port2 = new MessagePort(S); this.port1[S].other = this.port2; this.port2[S].other = this.port1; } }
const channels = new Set; class BroadcastChannel extends EventTarget { constructor(n) { super(); this.name = String(n); channels.add(this); } postMessage(v) { for (const c of channels) if (c !== this && c.name === this.name) { const data = clone(v); setTask(() => fire(c, "message", MessageEvent, { data, origin: location.origin })); } } close() { channels.delete(this); } } events(BroadcastChannel, "message messageerror"); expose(MessagePort, MessageChannel, BroadcastChannel);

// ── storage, history, location ──
class Location { constructor() { illegal(); } get href() { return sys.url(); } set href(v) { sys.go(sys.resolve(String(v)), false); } assign(v) { this.href = v; } replace(v) { sys.go(sys.resolve(String(v)), true); } reload() { sys.reload(); } toString() { return this.href; } get ancestorOrigins() { return { length: 0, contains: () => false, item: () => null }; } }
for (const [i, k] of ["origin", "protocol", "host", "hostname", "port", "pathname", "search", "hash"].entries()) defineProperty(Location.prototype, k, { get() { return new URL(sys.url())[k]; }, set: k === "origin" ? undefined : function (v) { const u = new URL(sys.url()); u[k] = v; if (k === "hash" && u.hash === this.hash) return; this.href = u.href; }, enumerable: true, configurable: true });
const location = create(Location.prototype);
const putState = (s, u, r) => { const url = u == null ? sys.url() : sys.resolve(String(u)); sys.pushState(clone(s), url, r); };
class History { constructor() { illegal(); } get length() { return sys.historyLength(); } get state() { return sys.historyState(); } get scrollRestoration() { return this[D]?.r ?? "auto"; } set scrollRestoration(v) { this[D] = { r: v }; } pushState(s, t, u) { putState(s, u, false); } replaceState(s, t, u) { putState(s, u, true); }  back() { sys.traverse(-1); } forward() { sys.traverse(1); } go(n = 0) { n |= 0; n ? sys.traverse(n) : sys.reload(); } }
const history = create(History.prototype); expose(Location, History);
sys.setNavigated((state, old, url, hash) => { fire(window, "popstate", globals.PopStateEvent, { state }); if (hash) fire(window, "hashchange", globals.HashChangeEvent, { oldURL: old, newURL: url }); });

// ── navigator and other environment objects ──
class Navigator { constructor() { illegal(); } }
const [ua, langs, cores] = sys.agent(), never = why => () => Promise.reject(new DOMException(why, "NotAllowedError"));
mixin(Navigator, { get userAgent() { return ua; }, get appVersion() { return ua.replace(/^Mozilla\//, ""); }, get appName() { return "Netscape"; }, get appCodeName() { return "Mozilla"; }, get product() { return "Gecko"; }, get productSub() { return "20030107"; }, get vendor() { return ""; }, get vendorSub() { return ""; }, get platform() { return "Win32"; }, get language() { return langs[0]; }, get languages() { return langs; }, get onLine() { return true; }, get cookieEnabled() { return true; }, get doNotTrack() { return null; }, get globalPrivacyControl() { return true; }, get hardwareConcurrency() { return cores; }, get deviceMemory() { return 8; }, get maxTouchPoints() { return 0; }, get webdriver() { return false; }, get pdfViewerEnabled() { return false; }, get plugins() { return assign([], { item: () => null, namedItem: () => null, refresh() { } }); }, get mimeTypes() { return assign([], { item: () => null, namedItem: () => null }); }, javaEnabled() { return false; }, vibrate() { return false; }, sendBeacon(u, b) { try { fetch(u, { method: "POST", body: b, keepalive: true, credentials: "include", mode: "no-cors" }).catch(noop); return true; } catch { return false; } }, getGamepads() { return []; }, get permissions() { return { query: async d => assign(new EventTarget, { name: d.name, state: "denied", onchange: null }) }; }, get clipboard() { return { writeText: async s => { if (!sys.copy(String(s))) throw new DOMException("Write permission denied.", "NotAllowedError"); }, readText: never("Read permission denied."), write: never("Write permission denied."), read: never("Read permission denied.") }; }, get geolocation() { return { getCurrentPosition(ok, no) { no && setTimeout(() => no({ code: 1, message: "User denied Geolocation", PERMISSION_DENIED: 1 }), 0); }, watchPosition(ok, no) { this.getCurrentPosition(ok, no); return 0; }, clearWatch() { } }; }, get mediaDevices() { return assign(new EventTarget, { enumerateDevices: async () => [], getUserMedia: never("Permission denied"), getSupportedConstraints: () => ({}) }); }, get storage() { return { estimate: async () => ({ usage: 0, quota: 1 << 30 }), persist: async () => false, persisted: async () => false }; }, get locks() { return { request: async (n, o, f) => (f ?? o)({ name: n, mode: "exclusive" }), query: async () => ({ held: [], pending: [] }) }; }, get mediaCapabilities() { return { decodingInfo: async () => ({ supported: false, smooth: false, powerEfficient: false }), encodingInfo: async () => ({ supported: false, smooth: false, powerEfficient: false }) }; }, get userActivation() { return { hasBeenActive: true, isActive: true }; }, get connection() { return undefined; } });
delete Navigator.prototype.connection;
const navigator = create(Navigator.prototype); expose(Navigator);
class Screen extends EventTarget { constructor(k) { super(); if (k !== S) illegal(); } get width() { return sys.screen()[0]; } get height() { return sys.screen()[1]; } get availWidth() { return this.width; } get availHeight() { return this.height; } get availLeft() { return 0; } get availTop() { return 0; } get colorDepth() { return 24; } get pixelDepth() { return 24; } get isExtended() { return false; } get orientation() { return assign(new EventTarget, { type: "landscape-primary", angle: 0, onchange: null, lock: never("not supported"), unlock() { } }); } } expose(Screen);
class Crypto { constructor(k) { if (k !== S) illegal(); } getRandomValues(a) { sys.random(new Uint8Array(a.buffer, a.byteOffset, a.byteLength)); return a; } randomUUID() { const b = sys.randomHex(32); return `${b.slice(0, 8)}-${b.slice(8, 12)}-4${b.slice(13, 16)}-${"89ab"[parseInt(b[16], 16) & 3]}${b.slice(17, 20)}-${b.slice(20)}`; } get subtle() { return subtle; } }
class SubtleCrypto { async digest(a, d) { const n = String(a.name ?? a).toUpperCase(), r = sys.digest(n, toBytes(d)); if (!r) throw new DOMException("Unrecognized name.", "NotSupportedError"); return r.buffer; } } for (const k of ["encrypt", "decrypt", "sign", "verify", "deriveBits", "deriveKey", "generateKey", "importKey", "exportKey", "wrapKey", "unwrapKey"]) defineProperty(SubtleCrypto.prototype, k, { value: async () => { throw new DOMException("The operation is not supported", "NotSupportedError"); }, writable: true, configurable: true });
const subtle = new SubtleCrypto, crypto = new Crypto(S); expose(Crypto, SubtleCrypto);
/** Script-driven animations jump to their end state after their duration. */
const timeline = { get currentTime() { return performance.now(); } };
const easingOf = v => v === undefined || v === "" ? "linear" : String(v);
const timingOf = (o, old) => { const t = typeof o === "number" ? { duration: o } : o ?? {}, b = old ?? { delay: 0, endDelay: 0, fill: "auto", iterationStart: 0, iterations: 1, duration: "auto", direction: "normal", easing: "linear" }, r = {}; for (const k in b) r[k] = t[k] ?? b[k]; for (const k of ["delay", "iterations"]) r[k] = +r[k]; if (r.duration !== "auto" && !(+r.duration >= 0) || !(r.iterations >= 0)) throw new TypeError("The animation timing is not valid."); if (r.duration !== "auto") r.duration = +r.duration; r.easing = easingOf(r.easing); return r; };
/** Keyframes in either notation as a list with offsets. */
const framesOf = f => {
  let v;
  if (f == null) v = [];
  else if (typeof f[Symbol.iterator] === "function") v = [...f].map(x => ({ ...x }));
  else {
    const at = new Map(), list = x => Array.isArray(x) ? x : [x], eases = f.easing === undefined ? [] : list(f.easing);
    for (const k in f) { if (/^(offset|easing|composite)$/.test(k)) continue; const l = list(f[k]); l.forEach((x, i) => { const o = l.length === 1 ? 1 : i / (l.length - 1); if (!at.has(o)) at.set(o, { offset: o }); at.get(o)[k] = x; }); }
    v = [...at.values()].sort((a, b) => a.offset - b.offset); const off = f.offset === undefined ? [] : list(f.offset);
    v.forEach((x, i) => { if (off[i] != null) x.offset = off[i]; if (eases.length) x.easing = eases[i % eases.length]; });
  }
  const n = v.length; if (n === 1 && v[0].offset == null) v[0].offset = 1; if (n > 1) { v[0].offset ??= 0; v[n - 1].offset ??= 1; }
  for (let i = 0; i < n;) { let j = i + 1; while (j < n && v[j].offset == null) j++; if (j < n) for (let k = i + 1; k < j; k++) v[k].offset = v[i].offset + (v[j].offset - v[i].offset) * (k - i) / (j - i); i = j; }
  return v.map(x => ({ ...x, offset: +x.offset, easing: easingOf(x.easing), composite: x.composite ?? "auto" }));
};
const hyphens = k => k === "cssFloat" ? "float" : k.startsWith("--") ? k : k.replace(/[A-Z]/g, c => "-" + c.toLowerCase());
class AnimationEffect { constructor(k) { if (k !== S) illegal(); } getTiming() { return { ...this[S].timing }; } getComputedTiming() { const t = this[S].timing, d = t.duration === "auto" ? 0 : t.duration, a = this[S].owner, time = a?.currentTime ?? null, active = d * t.iterations, x = time === null ? null : time - t.delay; return { ...t, fill: t.fill === "auto" ? "none" : t.fill, duration: d, activeDuration: active, endTime: Math.max(0, t.delay + active + t.endDelay), localTime: time, progress: x === null || x < 0 || !d ? null : x >= active ? 1 : x / d % 1, currentIteration: x === null || x < 0 || !d ? null : Math.min(Math.floor(x / d), Math.ceil(t.iterations) - 1) }; } updateTiming(t) { this[S].timing = timingOf(t, this[S].timing); this[S].owner?.[S].restart(); } }
class KeyframeEffect extends AnimationEffect {
  constructor(target, frames, o) { super(S); if (target instanceof KeyframeEffect) { const e = target[S]; this[S] = { target: e.target, frames: e.frames, timing: { ...e.timing }, pseudo: e.pseudo }; return; } this[S] = { target, frames: framesOf(frames), timing: timingOf(o), pseudo: o?.pseudoElement ?? null }; }
  get target() { return this[S].target; } get pseudoElement() { return this[S].pseudo; } get composite() { return "replace"; } get iterationComposite() { return "replace"; }
  getKeyframes() { return this[S].frames.map(f => ({ ...f, computedOffset: f.offset })); } setKeyframes(f) { this[S].frames = framesOf(f); this[S].owner?.[S].restart(); }
}
const motions = new Map();
class Animation extends EventTarget {
  constructor(effect = null, timeline) {
    super();
    const s = this[S] = { effect, id: 0, over: "idle", timeline: timeline === undefined ? document.timeline : timeline, turned: false };
    if (effect) effect[S].owner = this;
    s.fresh = () => { s.settled = false; s.w = Promise.withResolvers(); s.w.promise.catch(noop); };
    s.fresh();
    s.start = at => {
      const e = s.effect?.[S]; if (!e?.target) return;
      const t = e.timing, flip = { normal: "reverse", reverse: "normal", alternate: "alternate-reverse", "alternate-reverse": "alternate" };
      const css = e.frames.map(f => `${f.offset * 100}%{animation-timing-function:${f.easing};${Object.keys(f).filter(k => !/^(offset|computedOffset|easing|composite)$/.test(k)).map(k => `${hyphens(k)}:${f[k]}`).join(";")}}`).join("");
      s.id = sys.animate(e.target, e.pseudo === "::before" ? 1 : e.pseudo === "::after" ? 2 : 0, css, t.delay, t.duration === "auto" ? 0 : t.duration, t.iterations, s.turned ? flip[t.direction] : t.direction, t.fill === "auto" ? "none" : t.fill, t.easing);
      motions.set(s.id, this); if (at) sys.animControl(s.id, "seek", at);
    };
    s.restart = () => { if (!s.id) return; const at = this.currentTime, held = this.playState === "paused"; sys.animControl(s.id, "cancel", 0); motions.delete(s.id); s.start(at); if (held) sys.animControl(s.id, "pause", 0); };
    s.end = ok => { if (s.settled) return; s.settled = true; s.over = ok ? "finished" : "idle"; if (ok) s.w.resolve(this); else s.w.reject(new DOMException("The user aborted a request.", "AbortError")); fire(this, ok ? "finish" : "cancel", AnimationPlaybackEvent, { currentTime: ok ? this.currentTime : null }); };
  }
  get effect() { return this[S].effect; } set effect(e) { this[S].effect = e; if (e) e[S].owner = this; this[S].restart(); }
  get timeline() { return this[S].timeline; } get id() { return this[S].name ?? ""; } set id(v) { this[S].name = String(v); }
  get playState() { const s = this[S], r = s.id ? sys.animState(s.id) : null; return r ? ["running", "paused", "finished"][r[1]] : s.over; }
  get pending() { return false; } get replaceState() { return "active"; } get playbackRate() { return this[S].turned ? -1 : 1; } set playbackRate(v) { if (v < 0 !== this[S].turned) this.reverse(); }
  get ready() { return Promise.resolve(this); } get finished() { return this[S].w.promise; }
  get currentTime() { const s = this[S], r = s.id ? sys.animState(s.id) : null; return r ? r[0] : s.over === "finished" && s.effect ? s.effect.getTiming().duration * 1 || 0 : null; }
  set currentTime(v) { const s = this[S]; if (!s.id || v === null) return; sys.animControl(s.id, "seek", +v); if (s.settled && (sys.animState(s.id)?.[1] ?? 2) !== 2) s.fresh(); }
  get startTime() { const t = this.currentTime; return t === null || this.playState === "paused" ? null : performance.now() - t; } set startTime(v) { if (v !== null) this.currentTime = performance.now() - v; }
  play() { const s = this[S]; if (s.settled) s.fresh(); if (s.id && sys.animState(s.id)) sys.animControl(s.id, "play", 0); else s.start(0); }
  pause() { const s = this[S]; if (!s.id || !sys.animState(s.id)) s.start(0); sys.animControl(s.id, "pause", 0); }
  finish() { const s = this[S]; if (s.effect?.getTiming().iterations === Infinity) throw new DOMException("An infinite animation cannot finish.", "InvalidStateError"); if (!s.id) s.start(0); sys.animControl(s.id, "finish", 0); queueMicrotask(() => s.end(true)); }
  cancel() { const s = this[S]; if (!s.id) return; sys.animControl(s.id, "cancel", 0); motions.delete(s.id); s.id = 0; if (s.settled) { s.over = "idle"; s.fresh(); return; } queueMicrotask(() => { s.end(false); s.fresh(); }); }
  reverse() { const s = this[S], t = s.effect?.getComputedTiming(), at = this.currentTime ?? 0; s.turned = !s.turned; if (s.id) { sys.animControl(s.id, "cancel", 0); motions.delete(s.id); } if (s.settled) s.fresh(); if (t) s.start(Math.max(0, Math.min(t.endTime, t.endTime - at))); }
  updatePlaybackRate(v) { this.playbackRate = v; } persist() { }
  commitStyles() { const e = this[S].effect?.[S]; if (!e?.target?.style) return; const c = getComputedStyle(e.target); for (const f of e.frames) for (const k in f) if (!/^(offset|computedOffset|easing|composite)$/.test(k)) e.target.style.setProperty(hyphens(k), c.getPropertyValue(hyphens(k))); }
}
class CSSTransition extends Animation { get transitionProperty() { return this[S].label; } }
class CSSAnimation extends Animation { get animationName() { return this[S].label; } }
expose(AnimationEffect, KeyframeEffect, CSSTransition, CSSAnimation);
const animationsOf = (el, deep) => sys.animList(el, !!deep).map(([id, kind, label, target]) => { let a = motions.get(id); if (!a) { a = new globals[kind](null); a[S].id = id; a[S].label = label; const c = getComputedStyle(target), ms = p => (parseFloat(c[p]) || 0) * 1000, k = kind === "CSSTransition" ? "transition" : "animation"; a[S].effect = new KeyframeEffect(target, null, { duration: ms(k + "Duration"), delay: ms(k + "Delay"), iterations: kind === "CSSAnimation" && c.animationIterationCount === "infinite" ? Infinity : 1 }); a[S].effect[S].owner = a; a[S].restart = noop; motions.set(id, a); } return a; });
sys.setMotion((id, ok) => { const a = motions.get(id); if (a) { a[S].end(ok); if (!ok || !sys.animState(id)) motions.delete(id); } });
events(Animation, "finish cancel remove"); expose(Animation);

// ── canvas ──
class ImageData { constructor(a, b, c) { if (typeof a === "number") { this.width = a; this.height = b; this.data = new Uint8ClampedArray(a * b * 4); } else { this.data = a; this.width = b; this.height = c ?? a.length / 4 / b; } this.colorSpace = "srgb"; } }
class Path2D { constructor(p) { this[S] = typeof p === "string" ? sys.pathFrom(p) : p instanceof Path2D ? p[S].slice() : []; } addPath(p) { this[S].push(...p[S]); } }
const pathOps = { moveTo(x, y) { this[S].push(0, +x, +y); }, lineTo(x, y) { this[S].push(this[S].length ? 1 : 0, +x, +y); }, quadraticCurveTo(a, b, x, y) { this[S].push(2, +a, +b, +x, +y); }, bezierCurveTo(a, b, c, d, x, y) { this[S].push(3, +a, +b, +c, +d, +x, +y); }, closePath() { this[S].push(4); }, rect(x, y, w, h) { this[S].push(0, +x, +y, 1, x + w, +y, 1, x + w, y + h, 1, +x, y + h, 4); }, arc(x, y, r, a, b, ccw) { this.ellipse(x, y, r, r, 0, a, b, ccw); },
  ellipse(x, y, rx, ry, rot, a, b, ccw) { const T = Math.PI * 2; let d = b - a; if (!ccw && d >= T || ccw && d <= -T) d = ccw ? -T : T; else if (ccw) { d %= T; if (d > 0) d -= T; } else { d %= T; if (d < 0) d += T; } const n = Math.max(1, Math.ceil(Math.abs(d) / (Math.PI / 2))), s = d / n, k = 4 / 3 * Math.tan(s / 4), c = Math.cos(rot), q = Math.sin(rot), p = (u, v) => [x + u * rx * c - v * ry * q, y + u * rx * q + v * ry * c]; const st = p(Math.cos(a), Math.sin(a)); this.lineTo(...st); for (let i = 0; i < n; i++) { const t = a + i * s, e = t + s, C = Math.cos(t), S1 = Math.sin(t), C2 = Math.cos(e), S2 = Math.sin(e); this.bezierCurveTo(...p(C - k * S1, S1 + k * C), ...p(C2 + k * S2, S2 - k * C2), ...p(C2, S2)); } },
  arcTo(x1, y1, x2, y2, r) { const p = this[S], x0 = p.at(-2) ?? x1, y0 = p.at(-1) ?? y1, a = Math.atan2(y0 - y1, x0 - x1), b = Math.atan2(y2 - y1, x2 - x1); let t = Math.abs(a - b); if (t > Math.PI) t = 2 * Math.PI - t; if (!r || t < 1e-6 || Math.abs(t - Math.PI) < 1e-6) return this.lineTo(x1, y1); const l = r / Math.tan(t / 2), ax = x1 + l * Math.cos(a), ay = y1 + l * Math.sin(a), bx = x1 + l * Math.cos(b), by = y1 + l * Math.sin(b), m = (4 / 3) * Math.tan((Math.PI - t) / 4) * r; this.lineTo(ax, ay); this.bezierCurveTo(ax - m * Math.cos(a), ay - m * Math.sin(a), bx - m * Math.cos(b), by - m * Math.sin(b), bx, by); },
  roundRect(x, y, w, h, r = 0) { let q = [].concat(r).map(v => typeof v === "object" ? v.x : +v); q = q.length === 1 ? [q[0], q[0], q[0], q[0]] : q.length === 2 ? [q[0], q[1], q[0], q[1]] : q.length === 3 ? [q[0], q[1], q[2], q[1]] : q; const m = Math.min(w, h) / 2; q = q.map(v => Math.min(v, m)); this.moveTo(x + q[0], y); this.arcTo(x + w, y, x + w, y + h, q[1]); this.arcTo(x + w, y + h, x, y + h, q[2]); this.arcTo(x, y + h, x, y, q[3]); this.arcTo(x, y, x + w, y, q[0]); this.closePath(); } };
mixin(Path2D, pathOps); class CanvasGradient { constructor(k, v) { this[S] = { kind: k, v, stops: [] }; } addColorStop(o, c) { this[S].stops.push([+o, String(c)]); } } class CanvasPattern { constructor(i) { this[S] = i; } setTransform() { } } class TextMetrics { constructor(w, a, d) { assign(this, { width: w, actualBoundingBoxLeft: 0, actualBoundingBoxRight: w, actualBoundingBoxAscent: a, actualBoundingBoxDescent: d, fontBoundingBoxAscent: a, fontBoundingBoxDescent: d, alphabeticBaseline: 0, emHeightAscent: a, emHeightDescent: d }); } }
const ctxDefaults = { fillStyle: "#000000", strokeStyle: "#000000", lineWidth: 1, lineCap: "butt", lineJoin: "miter", miterLimit: 10, globalAlpha: 1, globalCompositeOperation: "source-over", font: "10px sans-serif", textAlign: "start", textBaseline: "alphabetic", shadowBlur: 0, shadowColor: "rgba(0, 0, 0, 0)", shadowOffsetX: 0, shadowOffsetY: 0, imageSmoothingEnabled: true, imageSmoothingQuality: "low", filter: "none", direction: "ltr", letterSpacing: "0px", lineDashOffset: 0, fontKerning: "auto" };
class CanvasRenderingContext2D {
  constructor(k, c) { if (k !== S) illegal(); this[S] = []; this[D] = { c, stack: [], s: { ...ctxDefaults }, m: [1, 0, 0, 1, 0, 0], dash: [], clip: null }; } get canvas() { return this[D].c; }
  save() { const d = this[D]; d.stack.push([{ ...d.s }, d.m.slice(), d.dash, d.clip]); } restore() { const d = this[D], t = d.stack.pop(); if (t) [d.s, d.m, d.dash, d.clip] = t; } reset() { const c = this.canvas; sys.canvasReset(c); this[D] = { c, stack: [], s: { ...ctxDefaults }, m: [1, 0, 0, 1, 0, 0], dash: [], clip: null }; this[S] = []; }
  transform(a, b, c, d, e, f) { const m = this[D].m; this[D].m = [m[0] * a + m[2] * b, m[1] * a + m[3] * b, m[0] * c + m[2] * d, m[1] * c + m[3] * d, m[0] * e + m[2] * f + m[4], m[1] * e + m[3] * f + m[5]]; } setTransform(a, b, c, d, e, f) { this[D].m = typeof a === "object" ? [a.a, a.b, a.c, a.d, a.e, a.f] : a === undefined ? [1, 0, 0, 1, 0, 0] : [a, b, c, d, e, f]; } resetTransform() { this.setTransform(); } getTransform() { return new DOMMatrix(this[D].m.slice()); } translate(x, y) { this.transform(1, 0, 0, 1, x, y); } scale(x, y) { this.transform(x, 0, 0, y, 0, 0); } rotate(a) { this.transform(Math.cos(a), Math.sin(a), -Math.sin(a), Math.cos(a), 0, 0); }
  beginPath() { this[S] = []; } #paint(kind, path, rule) { const d = this[D], s = d.s, st = kind === 0 ? s.fillStyle : s.strokeStyle; sys.canvasPath(d.c, kind, path, d.m, typeof st === "string" ? st : st[S], s.globalAlpha, s.globalCompositeOperation, rule === "evenodd", s.lineWidth, s.lineCap, s.lineJoin, s.miterLimit, d.dash, s.lineDashOffset, d.clip, [s.shadowColor, s.shadowBlur, s.shadowOffsetX, s.shadowOffsetY]); }
  fill(p, r) { p instanceof Path2D ? this.#paint(0, p[S], r) : this.#paint(0, this[S], p); } stroke(p) { this.#paint(1, p instanceof Path2D ? p[S] : this[S]); } clip(p, r) { const path = p instanceof Path2D ? p[S] : this[S], d = this[D]; d.clip = [...(d.clip ?? []), [path.slice(), d.m.slice(), (p instanceof Path2D ? r : p) === "evenodd"]]; }
  fillRect(x, y, w, h) { const p = new Path2D; p.rect(x, y, w, h); this.#paint(0, p[S]); } strokeRect(x, y, w, h) { const p = new Path2D; p.rect(x, y, w, h); this.#paint(1, p[S]); } clearRect(x, y, w, h) { const p = new Path2D, d = this[D]; p.rect(x, y, w, h); sys.canvasPath(d.c, 0, p[S], d.m, "#000", 1, "destination-out", false, 1, "butt", "miter", 10, [], 0, d.clip, null); }
  isPointInPath() { return false; } isPointInStroke() { return false; } setLineDash(a) { this[D].dash = Array.from(a, Number); } getLineDash() { return this[D].dash.slice(); }
  #text(k, t, x, y, max) { const d = this[D], s = d.s, st = k ? s.strokeStyle : s.fillStyle; sys.canvasText(d.c, String(t).replace(/\s/g, " "), +x, +y, s.font, s.textAlign, s.textBaseline, d.m, typeof st === "string" ? st : st[S].stops?.[0]?.[1] ?? "#000", s.globalAlpha, max ?? 0); } fillText(t, x, y, m) { this.#text(0, t, x, y, m); } strokeText(t, x, y, m) { this.#text(1, t, x, y, m); } measureText(t) { return new TextMetrics(...sys.measureText(String(t), this[D].s.font)); }
  createLinearGradient(...a) { return new CanvasGradient(0, a); } createRadialGradient(...a) { return new CanvasGradient(1, a); } createConicGradient(a, x, y) { return new CanvasGradient(1, [x, y, 0, x, y, 1]); } createPattern(i) { return new CanvasPattern(i); }
  drawImage(i, ...a) { const w = i.naturalWidth || i.width, h = i.naturalHeight || i.height; if (!w || !h) return; const [sx, sy, sw, sh, dx, dy, dw, dh] = a.length === 2 ? [0, 0, w, h, a[0], a[1], w, h] : a.length === 4 ? [0, 0, w, h, ...a] : a, d = this[D]; sys.canvasImage(d.c, i instanceof ImageBitmap ? i[S] : i, +sx, +sy, +sw, +sh, +dx, +dy, +dw, +dh, d.m, d.s.globalAlpha, d.s.globalCompositeOperation, d.clip); }
  getImageData(x, y, w, h) { return new ImageData(sys.canvasRead(this[D].c, x | 0, y | 0, w | 0, h | 0), w | 0, h | 0); } putImageData(i, x, y) { sys.canvasWrite(this.canvas, i.data, i.width, i.height, x | 0, y | 0); } createImageData(w, h) { return typeof w === "object" ? new ImageData(w.width, w.height) : new ImageData(w | 0, h | 0); } getContextAttributes() { return { alpha: true, desynchronized: false, colorSpace: "srgb", willReadFrequently: false }; } drawFocusIfNeeded() { } isContextLost() { return false; }
}
for (const k in ctxDefaults) defineProperty(CanvasRenderingContext2D.prototype, k, { get() { return this[D].s[k]; }, set(v) { const s = this[D].s; if (k === "fillStyle" || k === "strokeStyle" || k === "shadowColor") { if (typeof v === "object" && v !== null && v[S] && k !== "shadowColor") s[k] = v; else { const c = sys.color(String(v)); if (c) s[k] = c; } } else if (typeof ctxDefaults[k] === "number") { if (isFinite(v)) s[k] = +v; } else s[k] = typeof ctxDefaults[k] === "boolean" ? !!v : String(v); }, enumerable: true, configurable: true });
mixin(CanvasRenderingContext2D, pathOps); class ImageBitmap { constructor(k, s) { this[S] = s; this.width = s.width; this.height = s.height; } close() { } }
const createImageBitmap = async s => { if (s instanceof Blob) { const i = new Image, u = URL.createObjectURL(s); i.src = u; await i.decode(); s = i; } const c = document.createElement("canvas"); c.width = s.naturalWidth || s.width; c.height = s.naturalHeight || s.height; const x = c.getContext("2d"); s instanceof ImageData ? x.putImageData(s, 0, 0) : x.drawImage(s, 0, 0); return new ImageBitmap(S, c); };
class OffscreenCanvas { constructor(w, h) { const c = document.createElement("canvas"); c.width = w; c.height = h; c.convertToBlob = () => new Promise(r => c.toBlob(r)); c.transferToImageBitmap = () => new ImageBitmap(S, c); return c; } }
expose(ImageData, Path2D, CanvasGradient, CanvasPattern, TextMetrics, CanvasRenderingContext2D, ImageBitmap, OffscreenCanvas);

// ── trusted types ──
const trustedKinds = {}, policies = new Map;
for (const k of ["HTML", "Script", "ScriptURL"]) { const C = { [`Trusted${k}`]: class { constructor(key, v) { if (key !== S) illegal(); this[S] = v; } toString() { return this[S]; } toJSON() { return this[S]; } } }[`Trusted${k}`]; trustedKinds[k] = C; expose(C); }
class TrustedTypePolicy { constructor(key, name, rules) { if (key !== S) illegal(); this[S] = rules; defineProperty(this, "name", { value: name, enumerable: true }); } }
for (const k in trustedKinds) TrustedTypePolicy.prototype[`create${k}`] = function (v, ...a) { const f = this[S][`create${k}`]; if (typeof f !== "function") throw new TypeError(`Policy ${this.name}'s TrustedTypePolicyOptions did not specify a 'create${k}' member.`); const r = f(String(v), ...a); return new trustedKinds[k](S, r == null ? "" : String(r)); };
class TrustedTypePolicyFactory extends EventTarget { constructor(k) { super(); if (k !== S) illegal(); } createPolicy(n, r = {}) { const p = new TrustedTypePolicy(S, String(n), { ...r }); policies.set(p.name, p); return p; } get defaultPolicy() { return policies.get("default") ?? null; } get emptyHTML() { return new trustedKinds.HTML(S, ""); } get emptyScript() { return new trustedKinds.Script(S, ""); } getAttributeType(t, a) { return String(a).startsWith("on") ? "TrustedScript" : String(t).toLowerCase() === "script" && a === "src" ? "TrustedScriptURL" : null; } getPropertyType(t, p) { return /^(inner|outer)HTML$/.test(p) ? "TrustedHTML" : null; } }
for (const k in trustedKinds) TrustedTypePolicyFactory.prototype[`is${k}`] = v => v instanceof trustedKinds[k];
expose(TrustedTypePolicy, TrustedTypePolicyFactory);

// Interfaces scripts test against but cannot construct.
class ProcessingInstruction extends CharacterData { } class DOMImplementation { } class PerformanceTiming { } class IdleDeadline { constructor(k, end) { if (k !== S) illegal(); this[S] = end; } get didTimeout() { return false; } timeRemaining() { return Math.max(0, this[S] - performance.now()); } }
class VisualViewport extends EventTarget { constructor(k) { super(); if (k !== S) illegal(); } get offsetLeft() { return 0; } get offsetTop() { return 0; } get pageLeft() { return sys.viewport()[4]; } get pageTop() { return sys.viewport()[5]; } get scale() { return 1; } get width() { return sys.viewport()[0]; } get height() { return sys.viewport()[1]; } } events(VisualViewport, "resize scroll scrollend");
class ScreenOrientation extends EventTarget { constructor(k) { super(); if (k !== S) illegal(); } get type() { return "landscape-primary"; } get angle() { return 0; } lock() { return Promise.reject(new DOMException("screen.orientation.lock() is not available on this device.", "NotSupportedError")); } unlock() { } } events(ScreenOrientation, "change");
class StaticRange { constructor(i) { assign(this, i); } get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; } }
class DOMQuad { constructor(a, b, c, d) { [this.p1, this.p2, this.p3, this.p4] = [a, b, c, d].map(p => new DOMPoint(p?.x, p?.y, p?.z, p?.w)); } static fromRect(r) { return new DOMQuad({ x: r.x, y: r.y }, { x: r.x + r.width, y: r.y }, { x: r.x + r.width, y: r.y + r.height }, { x: r.x, y: r.y + r.height }); } getBounds() { const p = [this.p1, this.p2, this.p3, this.p4], x = p.map(p => p.x), y = p.map(p => p.y), l = Math.min(...x), t = Math.min(...y); return new DOMRect(l, t, Math.max(...x) - l, Math.max(...y) - t); } }
class Plugin { } class PluginArray { } class MimeTypeArray { } class HTMLOptionsCollection extends HTMLCollection { } class HTMLAllCollection { } class MediaError { } class SVGAnimatedString { } class ValidityState { }
expose(ProcessingInstruction, DOMImplementation, PerformanceTiming, IdleDeadline, VisualViewport, ScreenOrientation, StaticRange, DOMQuad, Plugin, PluginArray, MimeTypeArray, HTMLOptionsCollection, HTMLAllCollection, MediaError, SVGAnimatedString, ValidityState);

// ── fingers ──
const touchFields = { identifier: 0, target: null, screenX: 0, screenY: 0, clientX: 0, clientY: 0, pageX: 0, pageY: 0, radiusX: 0, radiusY: 0, rotationAngle: 0, force: 0 };
class Touch { constructor(i) { if (typeof i !== "object" || !i || i.identifier === undefined || !i.target) throw new TypeError("Failed to construct 'Touch': a target and an identifier are required."); const d = this[D] = create(null); for (const k in touchFields) d[k] = i[k] !== undefined ? i[k] : touchFields[k]; } }
for (const k in touchFields) defineProperty(Touch.prototype, k, { get() { return this[D]?.[k]; }, enumerable: true, configurable: true });
class TouchList { constructor(k, list) { if (k !== S) illegal(); for (let i = 0; i < list.length; i++) this[i] = list[i]; this[S] = list.length; } get length() { return this[S]; } }
mixin(TouchList, listMethods);
expose(Touch, TouchList);
/** `list` has the number, the target and the place of every finger; `at` says which one it is about. */
sys.setTouch((type, at, list, cancelable, ctrlKey, shiftKey, altKey) => {
  const view = sys.viewport(), all = [], same = [], end = type === "touchend" || type === "touchcancel", target = list[at * 4 + 1];
  let own;
  for (let i = 0, n = 0; i < list.length; i += 4, n++) {
    const clientX = list[i + 2], clientY = list[i + 3];
    const t = new Touch({ identifier: list[i], target: list[i + 1], clientX, clientY, pageX: clientX + view[4], pageY: clientY + view[5], screenX: clientX, screenY: clientY + 90, radiusX: 12, radiusY: 12, force: end && n === at ? 0 : 0.5 });
    if (n === at) { own = t; if (end) continue; }
    all[all.length] = t; if (t.target === target) same[same.length] = t;
  }
  return fire(target, type, globals.TouchEvent, { bubbles: true, cancelable, composed: true, view: window, ctrlKey, shiftKey, altKey, touches: new TouchList(S, all), targetTouches: new TouchList(S, same), changedTouches: new TouchList(S, [own]) });
});

// ── IndexedDB ──
// Databases live in memory for as long as the document does, like a private window.
const databases = new Map;
const keyRank = k => typeof k === "number" ? 0 : k instanceof Date ? 1 : typeof k === "string" ? 2 : k instanceof ArrayBuffer || ArrayBuffer.isView(k) ? 3 : Array.isArray(k) ? 4 : -1;
const validKey = k => { const r = keyRank(k); return r === 4 ? k.every(validKey) : r >= 0 && !(r <= 1 && isNaN(+k)); };
const cmpKey = (a, b) => {
  const x = keyRank(a), y = keyRank(b);
  if (x !== y) return x < y ? -1 : 1;
  if (x === 4 || x === 3) { if (x === 3) { a = new Uint8Array(a.buffer ?? a); b = new Uint8Array(b.buffer ?? b); } for (let i = 0; i < a.length && i < b.length; i++) { const c = x === 4 ? cmpKey(a[i], b[i]) : a[i] - b[i]; if (c) return Math.sign(c); } return Math.sign(a.length - b.length); }
  if (x === 1) { a = +a; b = +b; }
  return a < b ? -1 : a > b ? 1 : 0;
};
const needKey = k => { if (!validKey(k)) throw new DOMException("The parameter is not a valid key.", "DataError"); return clone(k); };
const byPath = (v, p) => { if (Array.isArray(p)) { const r = p.map(x => byPath(v, x)); return r.includes(undefined) ? undefined : r; } if (p === "") return v; for (const k of p.split(".")) { if (v == null) return undefined; v = v[k]; } return v; };
/** First position whose key is not less than `k`. */
const lowerBound = (l, k) => { let a = 0, b = l.length; while (a < b) { const m = a + b >> 1; if (cmpKey(l[m].key, k) < 0) a = m + 1; else b = m; } return a; };
class IDBKeyRange {
  constructor(k, lower, upper, lowerOpen, upperOpen) { if (k !== S) illegal(); assign(this, { lower, upper, lowerOpen, upperOpen }); }
  includes(k) { const a = this.lower === undefined ? 1 : cmpKey(k, this.lower), b = this.upper === undefined ? -1 : cmpKey(k, this.upper); return (a > 0 || a === 0 && !this.lowerOpen) && (b < 0 || b === 0 && !this.upperOpen); }
  static only(k) { k = needKey(k); return new IDBKeyRange(S, k, k, false, false); }
  static lowerBound(k, o = false) { return new IDBKeyRange(S, needKey(k), undefined, !!o, true); }
  static upperBound(k, o = false) { return new IDBKeyRange(S, undefined, needKey(k), true, !!o); }
  static bound(a, b, x = false, y = false) { a = needKey(a); b = needKey(b); if (cmpKey(a, b) > 0) throw new DOMException("The lower key is greater than the upper key.", "DataError"); return new IDBKeyRange(S, a, b, !!x, !!y); }
}
const rangeOf = q => q == null ? null : q instanceof IDBKeyRange ? q : IDBKeyRange.only(q);
class IDBRequest extends EventTarget {
  constructor(k, source, transaction) { super(); if (k !== S) illegal(); this[S] = { result: undefined, error: null, state: "pending", source, transaction }; }
  get result() { if (this[S].state === "pending") throw new DOMException("The request has not finished.", "InvalidStateError"); return this[S].result; }
  get error() { return this[S].error; } get readyState() { return this[S].state; } get source() { return this[S].source; } get transaction() { return this[S].transaction; }
}
class IDBOpenDBRequest extends IDBRequest { }
events(IDBRequest, "success error"); events(IDBOpenDBRequest, "upgradeneeded blocked");
const settle = (r, value, error) => { assign(r[S], { state: "done", result: value, error: error ?? null }); return error ? fire(r, "error", Event, { bubbles: true, cancelable: true }) : fire(r, "success"); };
class IDBVersionChangeEvent extends Event { constructor(t, o) { super(t, o); this.oldVersion = o?.oldVersion ?? 0; this.newVersion = o?.newVersion ?? null; } }
const names = l => listOf(NameList, [...l].sort());
class NameList { contains(n) { for (let i = 0; i < this.length; i++) if (this[i] === String(n)) return true; return false; } item(i) { return this[i] ?? null; } } mixin(NameList, { [Symbol.iterator]: listMethods.values }); globals.DOMStringList = NameList; tag(NameList, "DOMStringList");
class IDBTransaction extends EventTarget {
  constructor(k, db, scope, mode) { super(); if (k !== S) illegal(); this[S] = { db, scope, mode, queue: [], done: false, error: null, undo: [], running: false }; run(this); }
  get db() { return this[S].db; } get mode() { return this[S].mode; } get error() { return this[S].error; } get durability() { return "relaxed"; } get objectStoreNames() { return names(this[S].scope); }
  objectStore(n) { const s = this[S].db[S].data.stores.get(String(n)); if (!s || !this[S].scope.includes(s.name)) throw new DOMException(`No objectStore named ${n} in this transaction`, "NotFoundError"); return new IDBObjectStore(S, this, s); }
  abort() { const s = this[S]; if (s.done) throw new DOMException("The transaction has finished.", "InvalidStateError"); endTx(this, s.error); }
  commit() { }
}
events(IDBTransaction, "complete abort error");
const endTx = (tx, error) => {
  const s = tx[S]; s.done = true; s.error = error;
  for (const f of s.undo.reverse()) f();
  for (const [r] of s.queue.splice(0)) setTask(() => settle(r, undefined, new DOMException("The transaction was aborted.", "AbortError")));
  setTask(() => { fire(tx, "abort", Event, { bubbles: true }); s.after?.(false); });
};
/** Requests run one per task; the transaction completes once none is left. */
const run = tx => {
  const s = tx[S]; if (s.running) return; s.running = true;
  setTask(function step() {
    if (s.done) return;
    const next = s.queue.shift();
    if (!next) { s.done = true; fire(tx, "complete"); s.after?.(true); return; }
    let v, e; try { v = next[1](); } catch (x) { e = x; }
    const go = settle(next[0], v, e);
    if (e && go) { if (!s.done) endTx(tx, e); return; }
    setTask(step);
  });
};
const request = (tx, source, f) => { const s = tx[S]; if (s.done) throw new DOMException("The transaction has finished.", "TransactionInactiveError"); const r = new IDBRequest(S, source, tx); s.queue.push([r, f]); return r; };
const writable = tx => { if (tx[S].mode === "readonly") throw new DOMException("The transaction is read-only.", "ReadOnlyError"); };
const indexKeys = (ix, v) => { const k = byPath(v, ix.keyPath); return ix.multiEntry && Array.isArray(k) ? k.filter(validKey) : validKey(k) ? [k] : []; };
const removeAt = (tx, s, i) => { const [r] = s.rows.splice(i, 1); tx[S].undo.push(() => s.rows.splice(lowerBound(s.rows, r.key), 0, r)); };
const store = (tx, s, key, value, add) => {
  const i = lowerBound(s.rows, key), hit = i < s.rows.length && cmpKey(s.rows[i].key, key) === 0;
  if (hit && add) throw new DOMException("Key already exists in the object store.", "ConstraintError");
  for (const ix of s.indexes.values()) if (ix.unique) for (const k of indexKeys(ix, value)) if (s.rows.some(r => cmpKey(r.key, key) !== 0 && indexKeys(ix, r.value).some(x => cmpKey(x, k) === 0))) throw new DOMException(`Unable to add key to index '${ix.name}': at least one key does not satisfy the uniqueness requirements.`, "ConstraintError");
  if (hit) removeAt(tx, s, i);
  const row = { key, value }; s.rows.splice(i, 0, row); tx[S].undo.push(() => s.rows.splice(s.rows.indexOf(row), 1));
  return key;
};
/** Rows of a store or index as { key, primaryKey, value } in key order. */
const rowsOf = (o, q) => {
  const { s, ix } = o[S], range = rangeOf(q);
  if (ix) return s.rows.flatMap(r => indexKeys(ix, r.value).map(k => ({ key: k, primaryKey: r.key, value: r.value }))).filter(r => !range || range.includes(r.key)).sort((a, b) => cmpKey(a.key, b.key) || cmpKey(a.primaryKey, b.primaryKey));
  let i = range?.lower !== undefined ? lowerBound(s.rows, range.lower) : 0; const out = [];
  for (; i < s.rows.length; i++) { const r = s.rows[i]; if (range && !range.includes(r.key)) { if (range.upper !== undefined && cmpKey(r.key, range.upper) >= 0) break; continue; } out.push({ key: r.key, primaryKey: r.key, value: r.value }); }
  return out;
};
const reads = {
  get(q) { const r = rangeOf(q); return request(this[S].tx, this, () => clone(rowsOf(this, r)[0]?.value)); }, getKey(q) { const r = rangeOf(q); return request(this[S].tx, this, () => rowsOf(this, r)[0]?.primaryKey); },
  getAll(q, n) { const r = rangeOf(q); return request(this[S].tx, this, () => rowsOf(this, r).slice(0, n || undefined).map(x => clone(x.value))); }, getAllKeys(q, n) { const r = rangeOf(q); return request(this[S].tx, this, () => rowsOf(this, r).slice(0, n || undefined).map(x => x.primaryKey)); },
  count(q) { const r = rangeOf(q); return request(this[S].tx, this, () => rowsOf(this, r).length); },
  openCursor(q, d) { return cursor(this, q, d, true); }, openKeyCursor(q, d) { return cursor(this, q, d, false); },
};
const cursor = (o, q, dir = "next", values) => {
  const range = rangeOf(q), tx = o[S].tx; let last = null;
  const next = (skip, to, pk) => {
    let l = rowsOf(o, range); if (dir.startsWith("prev")) l.reverse();
    const sign = dir.startsWith("prev") ? -1 : 1, unique = dir.endsWith("unique");
    if (last) l = l.filter(r => { const c = cmpKey(r.key, last.key) * sign; return c > 0 || !unique && c === 0 && cmpKey(r.primaryKey, last.primaryKey) * sign > 0; });
    if (to !== undefined) l = l.filter(r => { const c = cmpKey(r.key, to) * sign; return c > 0 || c === 0 && (pk === undefined || cmpKey(r.primaryKey, pk) * sign >= 0); });
    last = l[skip]; return last ? new (values ? IDBCursorWithValue : IDBCursor)(S, o, dir, last, move, values) : null;
  };
  const move = (skip, to, pk) => { const s = tx[S]; if (s.done) throw new DOMException("The transaction has finished.", "TransactionInactiveError"); r[S].state = "pending"; s.queue.push([r, () => next(skip, to, pk)]); };
  const r = request(tx, o, () => next(0)); return r;
};
class IDBCursor {
  constructor(k, source, direction, row, move, values) { if (k !== S) illegal(); this[S] = { source, direction, row, move, used: false }; if (values) this.value = clone(row.value); }
  get source() { return this[S].source; } get direction() { return this[S].direction; } get key() { return this[S].row.key; } get primaryKey() { return this[S].row.primaryKey; }
  continue(k) { step(this); this[S].move(0, k === undefined ? undefined : needKey(k)); } advance(n) { if (!(n > 0)) throw new TypeError("A count argument with value 0 (zero) was supplied, must be greater than 0."); step(this); this[S].move(n - 1); } continuePrimaryKey(k, p) { step(this); this[S].move(0, needKey(k), needKey(p)); }
  update(v) { const { s, tx } = this[S].source[S], key = this.primaryKey; writable(tx); v = clone(v); return request(tx, this, () => store(tx, s, key, v, false)); }
  delete() { const { s, tx } = this[S].source[S], key = this.primaryKey; writable(tx); return request(tx, this, () => { const i = lowerBound(s.rows, key); if (s.rows[i] && cmpKey(s.rows[i].key, key) === 0) removeAt(tx, s, i); }); }
}
class IDBCursorWithValue extends IDBCursor { }
const step = c => { if (c[S].used) throw new DOMException("The cursor is being iterated or has iterated past its end.", "InvalidStateError"); c[S].used = true; };
class IDBIndex { constructor(k, o, ix) { if (k !== S) illegal(); this[S] = { ...o[S], o, ix }; } get name() { return this[S].ix.name; } get keyPath() { return this[S].ix.keyPath; } get unique() { return this[S].ix.unique; } get multiEntry() { return this[S].ix.multiEntry; } get objectStore() { return this[S].o; } } mixin(IDBIndex, reads);
class IDBObjectStore {
  constructor(k, tx, s) { if (k !== S) illegal(); this[S] = { tx, s }; }
  get name() { return this[S].s.name; } get keyPath() { return this[S].s.keyPath; } get autoIncrement() { return this[S].s.auto; } get transaction() { return this[S].tx; } get indexNames() { return names(this[S].s.indexes.keys()); }
  put(v, k) { return write(this, v, k, false); } add(v, k) { return write(this, v, k, true); }
  delete(q) { const { tx, s } = this[S], r = rangeOf(q); writable(tx); if (!r) throw new DOMException("No key or key range specified.", "DataError"); return request(tx, this, () => { for (let i = s.rows.length; i--;) if (r.includes(s.rows[i].key)) removeAt(tx, s, i); }); }
  clear() { const { tx, s } = this[S]; writable(tx); return request(tx, this, () => { const old = s.rows; s.rows = []; tx[S].undo.push(() => { s.rows = old; }); }); }
  index(n) { const ix = this[S].s.indexes.get(String(n)); if (!ix) throw new DOMException(`The specified index was not found.`, "NotFoundError"); return new IDBIndex(S, this, ix); }
  createIndex(name, keyPath, o) { name = String(name); const m = this[S].s.indexes; if (this[S].tx[S].mode !== "versionchange") throw new DOMException("The database is not running a version change transaction.", "InvalidStateError"); if (m.has(name)) throw new DOMException(`An index with the specified name already exists.`, "ConstraintError"); const ix = { name, keyPath, unique: !!o?.unique, multiEntry: !!o?.multiEntry }; m.set(name, ix); return new IDBIndex(S, this, ix); }
  deleteIndex(n) { this[S].s.indexes.delete(String(n)); }
} mixin(IDBObjectStore, reads);
const write = (o, v, k, add) => {
  const { tx, s } = o[S]; writable(tx); v = clone(v);
  if (s.keyPath !== null) { if (k !== undefined) throw new DOMException("The object store uses in-line keys and the key parameter was provided.", "DataError"); k = byPath(v, s.keyPath); }
  if (k === undefined && !s.auto) throw new DOMException("The object store uses out-of-line keys and has no key generator and the key parameter was not provided.", "DataError");
  if (k !== undefined) k = needKey(k);
  return request(tx, o, () => {
    if (k === undefined) { k = s.next++; if (s.keyPath) { const p = s.keyPath.split("."), last = p.pop(); let t = v; for (const x of p) t = t[x] ??= {}; t[last] = k; } }
    else if (s.auto && typeof k === "number" && k >= s.next) s.next = Math.floor(k) + 1;
    return store(tx, s, k, v, add);
  });
};
class IDBDatabase extends EventTarget {
  constructor(k, data) { super(); if (k !== S) illegal(); this[S] = { data, closed: false, version: data.version }; }
  get name() { return this[S].data.name; } get version() { return this[S].version; } get objectStoreNames() { return names(this[S].data.stores.keys()); }
  transaction(l, mode = "readonly") {
    const scope = typeof l === "string" ? [l] : Array.from(l, String), d = this[S];
    if (d.closed) throw new DOMException("The database connection is closing.", "InvalidStateError"); if (!scope.length) throw new DOMException("The storeNames parameter was empty.", "InvalidAccessError");
    for (const n of scope) if (!d.data.stores.has(n)) throw new DOMException("One of the specified object stores was not found.", "NotFoundError");
    return new IDBTransaction(S, this, scope, mode);
  }
  createObjectStore(name, o) { name = String(name); const m = this[S].data.stores, tx = this[S].upgrade; if (!tx) throw new DOMException("The database is not running a version change transaction.", "InvalidStateError"); if (m.has(name)) throw new DOMException(`An object store with the specified name already exists.`, "ConstraintError"); const s = { name, keyPath: o?.keyPath ?? null, auto: !!o?.autoIncrement, next: 1, rows: [], indexes: new Map }; m.set(name, s); tx[S].scope.push(name); tx[S].undo.push(() => m.delete(name)); return new IDBObjectStore(S, tx, s); }
  deleteObjectStore(n) { const m = this[S].data.stores; if (!this[S].upgrade) throw new DOMException("The database is not running a version change transaction.", "InvalidStateError"); if (!m.delete(String(n))) throw new DOMException("The specified object store was not found.", "NotFoundError"); }
  close() { this[S].closed = true; this[S].data.open.delete(this); }
}
events(IDBDatabase, "abort close error versionchange");
class IDBFactory {
  constructor(k) { if (k !== S) illegal(); }
  open(name, version) {
    name = String(name); if (version !== undefined && !((version = Math.floor(version)) > 0)) throw new TypeError("Failed to execute 'open' on 'IDBFactory': The version provided must not be 0.");
    const r = new IDBOpenDBRequest(S, null, null);
    const go = () => {
      let d = databases.get(name); const old = d?.version ?? 0, want = version ?? (old || 1);
      if (want < old) return settle(r, undefined, new DOMException(`The requested version (${want}) is less than the existing version (${old}).`, "VersionError"));
      if (want === old) { const db = new IDBDatabase(S, d); d.open.add(db); return settle(r, db); }
      if (!d) databases.set(name, d = { name, version: 0, stores: new Map, open: new Set });
      if (d.open.size) { if (!r[S].asked) { r[S].asked = true; for (const o of [...d.open]) fire(o, "versionchange", IDBVersionChangeEvent, { oldVersion: old, newVersion: want }); if (d.open.size) fire(r, "blocked", IDBVersionChangeEvent, { oldVersion: old, newVersion: want }); } return sys.timer(go, 20, false, []); }
      d.version = want; const db = new IDBDatabase(S, d), tx = new IDBTransaction(S, db, [...d.stores.keys()], "versionchange"); d.open.add(db); db[S].upgrade = tx;
      assign(r[S], { state: "done", result: db, transaction: tx });
      tx[S].after = ok => { db[S].upgrade = null; r[S].transaction = null; if (ok) settle(r, db); else { d.version = old; db.close(); if (!old) databases.delete(name); settle(r, undefined, new DOMException("The transaction was aborted.", "AbortError")); } };
      fire(r, "upgradeneeded", IDBVersionChangeEvent, { oldVersion: old, newVersion: want });
    };
    setTask(go); return r;
  }
  deleteDatabase(name) { const r = new IDBOpenDBRequest(S, null, null); setTask(() => { const d = databases.get(String(name)); for (const o of d ? [...d.open] : []) fire(o, "versionchange", IDBVersionChangeEvent, { oldVersion: d.version }); databases.delete(String(name)); settle(r, undefined); }); return r; }
  databases() { return Promise.resolve([...databases.values()].map(d => ({ name: d.name, version: d.version }))); }
  cmp(a, b) { return cmpKey(needKey(a), needKey(b)); }
}
expose(IDBKeyRange, IDBRequest, IDBOpenDBRequest, IDBVersionChangeEvent, IDBTransaction, IDBCursor, IDBCursorWithValue, IDBIndex, IDBObjectStore, IDBDatabase, IDBFactory);

// ── window ──
class Window extends EventTarget { constructor() { super(); illegal(); } } tag(Window); globals.Window = Window; setPrototypeOf(window, Window.prototype);
events(window, globalEvents + " " + windowEvents);
const getter = (k, get, set) => defineProperty(window, k, { get, set: set ?? (v => defineProperty(window, k, { value: v, writable: true, configurable: true, enumerable: true })), enumerable: true, configurable: true });
const fixed = o => { for (const k in o) defineProperty(window, k, { value: o[k], writable: true, enumerable: true, configurable: true }); };
for (const k in globals) defineProperty(window, k, { value: globals[k], writable: true, configurable: true }); defineProperty(window, "NodeFilter", { value: NodeFilter, writable: true, configurable: true }); tag(DOMException); defineProperty(window, "DOMException", { value: DOMException, writable: true, configurable: true }); window.HTMLElement = HTMLElement; window.WebKitMutationObserver = MutationObserver;
sys.setProtos({ tags, svgTags, svg: SVGElement.prototype, unknown: globals.HTMLUnknownElement.prototype, custom: HTMLElement.prototype, document: HTMLDocument.prototype, text: Text.prototype, comment: Comment.prototype, doctype: DocumentType.prototype, fragment: DocumentFragment.prototype, shadow: ShadowRoot.prototype, NodeList: NodeList.prototype, HTMLCollection: HTMLCollection.prototype, DOMTokenList: DOMTokenList.prototype, DOMStringMap: DOMStringMap.prototype, CSSStyleDeclaration: CSSStyleDeclaration.prototype, Storage: Storage.prototype });
const document = sys.document();
const inWorker = sys.isWorker(); defineProperty(window, "document", { value: document, enumerable: true, configurable: inWorker }); defineProperty(window, "location", { get: () => location, set: v => { location.href = v; }, enumerable: true }); defineProperty(window, "window", { value: window, enumerable: true, configurable: inWorker });
getter("self", () => window); getter("frames", () => window); getter("parent", () => sys.embedded() ? parentWindow : window); getter("top", () => sys.embedded() ? topWindow : window); getter("opener", () => null); getter("frameElement", () => null); getter("length", () => document.getElementsByTagName("iframe").length); getter("closed", () => false);
const outer = top => { const w = { postMessage(data, o) { sys.postToParent(...pack(data), originFor(o), top); }, closed: false, focus() { }, blur() { }, get location() { throw new DOMException("Blocked a frame from accessing a cross-origin frame.", "SecurityError"); }, get document() { return this.location; }, get length() { return 1; }, get parent() { return topWindow; }, get top() { return topWindow; } }; return w.window = w.self = w.frames = w; }, parentWindow = outer(false), topWindow = outer(true);
for (const [C, list] of [[Element, "after append before prepend remove replaceChildren replaceWith slot"], [CharacterData, "after before remove replaceWith"], [Document, "append prepend replaceChildren"], [DocumentFragment, "append prepend replaceChildren"]]) defineProperty(C.prototype, Symbol.unscopables, { value: Object.assign(create(null), Object.fromEntries(list.split(" ").map(k => [k, true]))), configurable: true });
for (const [k, i] of [["innerWidth", 0], ["innerHeight", 1], ["outerWidth", 0], ["outerHeight", 2], ["devicePixelRatio", 3], ["scrollX", 4], ["pageXOffset", 4], ["scrollY", 5], ["pageYOffset", 5]]) getter(k, () => i < 3 ? Math.floor(sys.viewport()[i]) : sys.viewport()[i]); for (const k of ["screenX", "screenY", "screenLeft", "screenTop"]) getter(k, () => 0);
getter("localStorage", () => sys.storage(0)); getter("sessionStorage", () => sys.storage(1)); getter("origin", () => location.origin); getter("isSecureContext", () => /^(https|file):/.test(sys.url()) || /^http:\/\/(localhost|127\.)/.test(sys.url())); getter("crossOriginIsolated", () => false); getter("event", () => window[D]?.event, v => { (window[D] || (window[D] = create(null))).event = v; }); getter("name", () => window[D]?.name ?? "", v => { (window[D] || (window[D] = create(null))).name = String(v); }); getter("status", () => "", noop);
fixed({ navigator, history, performance, crypto, customElements, CSS, screen: new Screen(S), visualViewport: new VisualViewport(S), trustedTypes: new TrustedTypePolicyFactory(S), indexedDB: new IDBFactory(S), fetch, createImageBitmap, clientInformation: navigator });
for (const [k, on] of [["locationbar", true], ["menubar", true], ["personalbar", true], ["scrollbars", true], ["statusbar", true], ["toolbar", true]]) fixed({ [k]: { visible: on } });
fixed({
  setTimeout(f, ms, ...a) { return sys.timer(f, ms, false, a); }, setInterval(f, ms, ...a) { return sys.timer(f, ms, true, a); }, clearTimeout(id) { sys.clearTimer(id); }, clearInterval(id) { sys.clearTimer(id); }, requestAnimationFrame(f) { return sys.frame(f); }, cancelAnimationFrame(id) { sys.cancelFrame(id); },
  requestIdleCallback(f) { return sys.timer(() => { f(new IdleDeadline(S, performance.now() + 50)); }, 1, false, []); }, cancelIdleCallback(id) { sys.clearTimer(id); },
  getComputedStyle(e, p) { if (!sys.isElement(e)) throw new TypeError("Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'."); return sys.computed(e, p ? String(p) : ""); }, matchMedia(q) { return new MediaQueryList(S, String(q)); }, getSelection() { return selection; },
  scroll(x, y) { scrollArgs(x, y, scrollX, scrollY, sys.scrollTo); }, scrollTo(x, y) { scrollArgs(x, y, scrollX, scrollY, sys.scrollTo); }, scrollBy(x, y) { if (typeof x === "object") sys.scrollTo(scrollX + (x.left || 0), scrollY + (x.top || 0)); else sys.scrollTo(scrollX + x, scrollY + y); },
  postMessage(v, o) { const data = clone(v), t = typeof o === "object" && o ? o.targetOrigin ?? "/" : o; if (t !== "*" && t !== "/" && t !== undefined && new URL(t).origin !== location.origin) return; setTask(() => fire(window, "message", MessageEvent, { data, origin: location.origin, source: window })); },
  structuredClone: (v) => clone(v), reportError(e) { report(e); }, atob(s) { const r = sys.atob(String(s)); if (r === null) throw new DOMException("The string to be decoded is not correctly encoded.", "InvalidCharacterError"); return r; }, btoa(s) { const r = sys.btoa(String(s)); if (r === null) throw new DOMException("The string to be encoded contains characters outside of the Latin1 range.", "InvalidCharacterError"); return r; },
  alert(m = "") { sys.dialog("alert", String(m), ""); }, confirm(m = "") { return sys.dialog("confirm", String(m), "") !== null; }, prompt(m = "", d = "") { return sys.dialog("prompt", String(m), String(d)); }, open(u = "", t) { if (u) { if (t === "_self") location.href = u; else sys.openTab(sys.resolve(String(u))); } return null; }, close() { }, stop() { }, focus() { }, blur() { }, print() { if (sys.mayPrint()) printPage(); }, moveTo() { }, moveBy() { }, resizeTo() { }, resizeBy() { }, find() { return false; }, captureEvents() { }, releaseEvents() { },
});
window.Image = function Image(w, h) { const i = document.createElement("img"); if (w !== undefined) i.width = w; if (h !== undefined) i.height = h; return i; }; Image.prototype = globals.HTMLImageElement.prototype; window.Audio = function Audio(s) { const a = document.createElement("audio"); if (s) a.src = s; return a; }; Audio.prototype = globals.HTMLAudioElement.prototype; window.Option = function Option(t = "", v, d, s) { const o = document.createElement("option"); o.text = t; if (v !== undefined) o.value = v; if (d) o.defaultSelected = true; if (s || d) sys.setSelected(o, !!s); return o; }; Option.prototype = HTMLOptionElement.prototype;
for (const k of ["Image", "Audio", "Option"]) defineProperty(window, k, { enumerable: false });

// ── clipboard ──
const clipboardEvent = (target, type, text) => {
  const data = { "text/plain": text };
  const clipboardData = { getData: t => data[t === "text" || t === "Text" ? "text/plain" : t] ?? "", setData(t, v) { data[t === "text" ? "text/plain" : t] = String(v); }, clearData(t) { if (t) delete data[t]; else for (const k in data) delete data[k]; }, get types() { return keys(data).filter(k => data[k]); }, items: [], files: [], dropEffect: "none", effectAllowed: "uninitialized" };
  const go = fire(target, type, ClipboardEvent, { bubbles: true, cancelable: true, composed: true, clipboardData });
  if (!go && type !== "paste") sys.copy(data["text/plain"]);
  return go;
};
sys.setClipboard(clipboardEvent);

// ── console ──
const show = (v, d = 0) => { try { if (typeof v === "string") return d ? JSON.stringify(v) : v; if (typeof v === "function") return `ƒ ${v.name}()`; if (typeof v !== "object" || v === null) return typeof v === "bigint" ? v + "n" : String(v); if (v instanceof Error) return v.stack || String(v); if (isNode(v)) return v.nodeType === 1 ? `<${v.localName}${v.id ? "#" + v.id : ""}>` : v.nodeName; if (d > 2) return Array.isArray(v) ? "[…]" : "{…}"; if (Array.isArray(v)) return `[${v.slice(0, 50).map(x => show(x, d + 1)).join(", ")}${v.length > 50 ? ", …" : ""}]`; const n = v.constructor?.name; if (v instanceof Map) return `Map(${v.size}) {${[...v].slice(0, 20).map(([k, x]) => show(k, d + 1) + " => " + show(x, d + 1)).join(", ")}}`; if (v instanceof Set) return `Set(${v.size}) {${[...v].slice(0, 20).map(x => show(x, d + 1)).join(", ")}}`; const k = keys(v); return (n && n !== "Object" ? n + " " : "") + `{${k.slice(0, 30).map(x => x + ": " + show(v[x], d + 1)).join(", ")}${k.length > 30 ? ", …" : ""}}`; } catch (e) { return "[object]"; } };
const format = a => { if (typeof a[0] === "string" && a[0].includes("%")) { let i = 1; const s = a[0].replace(/%([sdifoOc%])/g, (m, c) => c === "%" ? "%" : i >= a.length ? m : c === "c" ? (i++, "") : c === "d" || c === "i" ? String(parseInt(a[i++])) : c === "f" ? String(parseFloat(a[i++])) : show(a[i++], c === "s" ? 0 : 1)); a = [s, ...a.slice(i)]; } return a.map(v => show(v)).join(" "); };
const counts = {}, timers = {}, console = {}; for (const l of ["log", "info", "warn", "error", "debug"]) console[l] = { [l](...a) { sys.log(l, format(a)); } }[l];
assign(console, { trace(...a) { sys.log("log", "Trace: " + format(a)); }, assert(c, ...a) { if (!c) sys.log("error", "Assertion failed: " + format(a)); }, count(k = "default") { sys.log("log", `${k}: ${counts[k] = (counts[k] || 0) + 1}`); }, countReset(k = "default") { counts[k] = 0; }, time(k = "default") { timers[k] = performance.now(); }, timeLog(k = "default") { sys.log("log", `${k}: ${performance.now() - timers[k]} ms`); }, timeEnd(k = "default") { this.timeLog?.(k); delete timers[k]; }, timeStamp() { }, group(...a) { if (a.length) sys.log("log", format(a)); }, groupCollapsed(...a) { if (a.length) sys.log("log", format(a)); }, groupEnd() { }, dir(v) { sys.log("log", show(v)); }, dirxml(v) { sys.log("log", show(v)); }, table(v) { sys.log("log", show(v)); }, clear() { sys.log("clear", ""); }, profile() { }, profileEnd() { } });
defineProperty(window, "console", { value: console, writable: true, configurable: true }); sys.setShow(show);
sys.setErrorReporter((e, msg, file, line, col) => fire(window, "error", ErrorEvent, { message: msg, filename: file, lineno: line, colno: col, error: e, cancelable: true })); sys.setRejection((promise, reason) => fire(window, "unhandledrejection", PromiseRejectionEvent, { promise, reason, cancelable: true }));
sys.setMessage((text, bytes, origin, source) => { let data; try { data = unpack(text, bytes); } catch (e) { return fire(window, "messageerror", MessageEvent, { origin }); } fire(window, "message", MessageEvent, inWorker ? { data } : { data, origin, source: source ? source.contentWindow : parentWindow }); });

// ── the global of a worker ──
class WorkerGlobalScope extends EventTarget { constructor() { super(); illegal(); } } class DedicatedWorkerGlobalScope extends WorkerGlobalScope { } tag(WorkerGlobalScope); tag(DedicatedWorkerGlobalScope);
sys.setWorker(name => {
  const classes = /^(HTML|SVG|CSS|Node|Element$|Document|ShadowRoot|Text$|Comment$|Attr$|Range$|StaticRange|Selection|Window|Mouse|Keyboard|Touch|Pointer|Focus|Wheel|Input|Composition|UIEvent|Drag|Clipboard|Mutation|Intersection|Resize|DOMParser|DOMToken|DOMStringMap|DOMImplementation|XMLSerializer|XPath|Image$|Audio$|Option$|Screen|History|Location|Navigator|Plugin|Mime|MediaQuery|Storage|Animation|KeyframeEffect|Transition|CustomElement|Tree|Character|Processing|NamedNode|Style|VisualViewport|PageTransition|PopState|HashChange|BeforeUnload|Submit|Toggle|webkit|on)/;
  const plain = new Set("window document localStorage sessionStorage alert confirm prompt parent top frames frameElement opener history screen visualViewport customElements getComputedStyle matchMedia getSelection scroll scrollTo scrollBy scrollX scrollY pageXOffset pageYOffset innerWidth innerHeight outerWidth outerHeight devicePixelRatio screenX screenY screenLeft screenTop open stop focus blur print moveTo moveBy resizeTo resizeBy find captureEvents releaseEvents length status event closed clientInformation requestIdleCallback cancelIdleCallback locationbar menubar personalbar scrollbars statusbar toolbar".split(" "));
  for (const k of Object.getOwnPropertyNames(window)) if ((classes.test(k) || plain.has(k)) && Object.getOwnPropertyDescriptor(window, k).configurable) delete window[k];
  setPrototypeOf(window, DedicatedWorkerGlobalScope.prototype); events(window, "message messageerror error languagechange offline online rejectionhandled unhandledrejection"); window.name = name;
  fixed({ WorkerGlobalScope, DedicatedWorkerGlobalScope, postMessage(v) { sys.postToParent(...pack(v), "*", false); }, close() { sys.closeWorker(); }, importScripts(...l) { for (const u of l.map(u => { const p = sys.parseURL(String(u), sys.base()); if (!p) throw new DOMException(`Failed to execute 'importScripts' on 'WorkerGlobalScope': The URL '${u}' is invalid.`, "SyntaxError"); return p[0]; })) sys.importScript(u); } });
  for (const k of ["WorkerGlobalScope", "DedicatedWorkerGlobalScope"]) defineProperty(window, k, { enumerable: false });
});
})

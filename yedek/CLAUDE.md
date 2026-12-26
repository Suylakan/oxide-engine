# Oxide Engine — Pure-Rust Web Browser & Engine

## Project Philosophy & Hard Rules
- **100% From Scratch in Pure Rust:** NO Chromium, NO WebView2, NO Servo, NO external JS engine (no `boa_engine`, no V8, no QuickJS), and NO external `regex` crate.
- **No Site-Specific Hacks:** Every fix must be a genuine, general-purpose HTML5, CSS3, Layout, Paint, ECMAScript, or Web API improvement that benefits all modern websites.
- **Low RAM & Fast Startup:** Keep dependencies minimal (`winit`, `softbuffer`, `tiny-skia`, `fontdue`, `ureq`, `url`, `image`, `arboard`). Release binary is ~4.5 MB with LTO + strip.
- **Windows-Specific Constraints:**
  - The system username contains non-ASCII Turkish characters (`Ö`/`Ü`). **Never switch `ureq` to `rustls` / `aws-lc-sys`** — keep `ureq` with `native-tls` + `gzip` and `TlsProvider::NativeTls` + `RootCerts::PlatformVerifier`.
  - `.cargo/config.toml` sets `/STACK:16777216` (16 MB stack) on Windows to support deep recursive JS evaluation on minified bundles.
  - Because `src/main.rs` uses `#![windows_subsystem = "windows"]`, stdout does not attach to PowerShell. Always use `--diag <url> <out_file>` (with `Start-Process -Wait` if launching the release `.exe` directly) to inspect diagnostics.

## Architecture Map
| File | Responsibility |
| :--- | :--- |
| `src/main.rs` | `winit` + `softbuffer` browser shell, custom frameless title/tab/toolbar chrome, keyboard shortcuts (`Ctrl+T/W/L/R/Tab/1-9`, `Alt+Left/Right`, `F5`, `F12`/`Ctrl+Shift+I`, middle-click / `Ctrl+Click`), form submission, DevTools console, dynamic post-JS asset loading, and headless `--diag <url> [out_file]` runner. |
| `src/net.rs` | HTTP/HTTPS fetcher (`ureq` + `native-tls`), in-memory cookie jar, `<meta http-equiv="refresh">` redirect support, bounded caches (`CSS_CACHE`, `JS_CACHE`, `IMG_CACHE`), parallel `std::thread::scope` subresource loader (up to 32 CSS, 64 images, 20 × 6 MB JS), and inline `data:image/...;base64,...` decoding. |
| `src/html.rs` | Custom HTML5 tokenizer & tree builder (void tags, entity decoding, raw `<script>`/`<style>` parsing, `<template>`, comments). |
| `src/dom.rs` | Live mutable DOM tree (`Node`, `ElementData`, unique `uid`), selector matching (`query_selector`, `query_selector_all`), `<script>` / `onload` / `<style>` / `<img>` collectors. |
| `src/css.rs` | Custom CSS3 parser: `:root`, attribute selectors (`[attr]`, `=`, `^=`, `$=`, `*=`), combinators (`>`, `+`, `~`), pseudo-classes (`:first-child`, `:last-child`, `:nth-child`, `:empty`, `:not`), `::before`/`::after`, viewport-aware `@media`, `@container`, `@supports`, `@layer`, `hsl()`/`hsla()`, space-separated `rgb(r g b / a)`, `#rgba`. |
| `src/style.rs` | Cascade, specificity, inheritance, CSS custom properties (`--var` / `var()`), user-agent stylesheet, linear `calc(...)` evaluator, `repeat(auto-fill/auto-fit, minmax(...))`, `aspect-ratio`, `max-width: %`, gradients, shadows, transforms. |
| `src/layout.rs` | Box model (`border-box` & `content-box`), Block, Inline, `inline-block` horizontal wrapping, Flexbox (`row`/`column`, `flex-wrap`, `flex-grow`, `justify-content`, `align-items`), CSS Grid (including dynamic `auto-fill`), tables (`table`/`tbody`/`tr`/`td`), `position` (`static`/`relative`/`absolute`/`fixed`), interactive form controls, true scroll `content_height()`. |
| `src/paint.rs` | 2D software renderer (`tiny-skia` + `fontdue`): rounded rects, borders, shadows, linear gradients, decoded images, `background-image: url(...)`, pure-Rust inline `<svg>` vector path/shape renderer, live `<canvas>` 2D Pixmap zero-copy blit, `<video>` frame, `overflow: hidden` clipping, and browser chrome icons. |
| `src/fonts.rs` | System font loader and glyph rasterizer/measurer via `fontdue`. |
| `src/js/lexer.rs` | ES2022+ JavaScript lexer (hex/unicode/template escapes, regex literals, private `#id`, BigInt, numeric separators). |
| `src/js/ast.rs` | JavaScript AST definitions (statements, expressions, classes, async/generators, destructuring, modules). |
| `src/js/parser.rs` | Recursive-descent ES2022+ parser (parses 1.25 MB minified Closure/Polymer bundles with `skips: 0`). |
| `src/js/regex.rs` | `OxideRegex` v3 — 100% pure-Rust CPS backtracking RegExp engine: anchors (`^`, `$`, `\b`, `\B`), character classes with escapes, greedy & lazy quantifiers (`*`, `+`, `?`, `*?`, `+?`, `??`, `{n,m}`), alternation, capturing/non-capturing groups, lookahead (`(?=...)`, `(?!...)`), `g`/`i` flags, `lastIndex`, `$1..$9`/`$&` replacements. |
| `src/js/vm.rs` | `OxideJS` interpreter & Web APIs: `var` hoisting/function-scoping, `let`/`const` block-scoping, closures, prototypes, `class`/`extends`/`super`/`#private`, `Symbol.iterator`, `Map`/`WeakMap` with identity keys, `Promise` + microtask queue, `setTimeout`/`setInterval`, `fetch`/`XMLHttpRequest`, `trustedTypes`, `CSSStyleSheet`, `customElements`, Shadow DOM, `<canvas>` 2D API, `EventTarget` bubbling, `URL`, `Intl`, `crypto`, `MutationObserver`, first-class DOM methods. |

## Build, Test & Diagnostic Commands
```powershell
# Run all unit tests (26 tests, ~0.02s)
cargo test

# Build optimized release binary (~4.5 MB, output: target\release\oxide-engine.exe)
Get-Process oxide-engine -ErrorAction SilentlyContinue | Stop-Process -Force
cargo build --release

# Run headless diagnostics on any live URL (writes report to file)
cargo run -- --diag "https://www.youtube.com/" diag_out.txt
Get-Content diag_out.txt

# Or run diagnostics using the release binary synchronously
Start-Process -FilePath ".\target\release\oxide-engine.exe" -ArgumentList '--diag','https://www.youtube.com/','diag_out.txt' -Wait
Get-Content diag_out.txt
```

## Current Verified Benchmarks
- **Unit Tests:** `26/26` passed (`0.02s`).
- **YouTube (`https://www.youtube.com/`):** `0` JS errors (`507 ms`), all 34 inline + 9 external scripts (including 1.25 MB `m=base` bundle) parse with `skips: 0` and execute cleanly (`21` timers fired, `14` event listeners, `1108px` scrollable layout).
- **Wikipedia (`Rust` article):** `0` JS errors (`20 ms`), `21` decoded images, `1,235` layout boxes, `23,281` text runs.
- **Hacker News:** `0` JS errors (`2 ms`), `300` layout boxes, `1,226` text runs, `2,025px` height.
- **GitHub:** `24/24` CSS stylesheets, `20` decoded images, `970` layout boxes, `1,179` text runs, `16` form controls.

## Recommended Next Priorities
1. **JS Dynamic Module & Custom Element Execution:** Investigate why YouTube's `m=base` module loader registers `17` timers and `14` listeners without yet appending dynamic Polymer module `<script>` tags (`dynScripts=0`, `customElements=0`) and fix the remaining general JS/Web API gaps.
2. **GitHub ES2022+ Parser & Client Env:** Eliminate the remaining parser skips on GitHub's 2.35 MB bundle (`skips: 12`) and fix `<script type="application/json">` / `client-env` bootstrap so GitHub runs with `0` JS errors.
3. **Browser UX Polish:** Add persistent bookmarks/history (`oxide://history`, `oxide://bookmarks`), in-page find (`Ctrl+F`), zoom (`Ctrl+`/`Ctrl-`), and `<select>` dropdown UI.

# Oxide Engine — Pure-Rust Web Browser & Engine

## Project Philosophy & Hard Rules
- **100% From Scratch in Pure Rust:** NO Chromium, NO WebView2, NO Servo, NO external JS engine (no `boa_engine`, no V8, no QuickJS), and NO external `regex` crate.
- **No Site-Specific Hacks:** Every fix must be a genuine, general-purpose HTML5, CSS3, Layout, Paint, ECMAScript, or Web API improvement that benefits all modern websites.
- **Low RAM & Fast Startup:** Keep dependencies minimal (`winit`, `softbuffer`, `tiny-skia`, `ureq`, `native-tls`, `url`, `image`, `arboard`). `native-tls` is the library `ureq` already uses; it is named directly for WebSocket connections. Fonts, WOFF/WOFF2, Inflate and Brotli are read by our own code. Release binary is ~10.6 MB with LTO + strip.
- **Windows-Specific Constraints:**
  - The system username contains non-ASCII Turkish characters (`Ö`/`Ü`). **Never switch `ureq` to `rustls` / `aws-lc-sys`** — keep `ureq` with `native-tls` + `gzip` and `TlsProvider::NativeTls` + `RootCerts::PlatformVerifier`.
  - `.cargo/config.toml` sets `/STACK:16777216` (16 MB stack) on Windows to support deep recursive JS evaluation on minified bundles.
  - Because `src/main.rs` uses `#![windows_subsystem = "windows"]`, stdout does not attach to PowerShell. Always use `--diag <url> <out_file>` (with `Start-Process -Wait` if launching the release `.exe` directly) to inspect diagnostics.

## How It Fits Together
- **Window and tabs:** `main.rs` translates `winit` events for `shell.rs`, which draws the browser's own interface. Every tab is a thread (`tab.rs`) that owns a `web::Page`: document, layout and script engine. A busy page never blocks the window.
- **Several windows, one process:** `Host` in `main.rs` holds the windows (`Win`), each with a `shell::App`. What a shell wants from its window it puts into `requests` (`shell::Window`); `Host::after` carries it out. Dialogs of Windows run on threads of their own and answer with a `tab::Event`.
- **Who asks:** `net::Context { private, guest }` belongs to the thread; `net::spawn` hands it on, a thread of your own calls `net::enter`. Private windows have cookies, storage and cache that never reach the disk. `guest` is a document in a frame of another site (third-party cookies).
- **Session:** `shell/session.rs` writes the tabs a few seconds after a change. A tab that is `asleep` has no thread until `wake_tab`. After a crash the old tabs are offered, never opened by themselves.
- **Downloads:** a response that becomes a file is a `net::Rest` and is written by `downloads.rs` while it arrives, under a temporary name. Links to files go into `Doc.saves`, apart from `nav`, so that they never stop a navigation. A request keeps the bytes of its object URL (`Request.blob`) from the moment it is made. Files that Windows runs (`panel::runs`) are only shown in their folder.
- **Tabs of links:** `Nav.behind` says whether a tab opens in front (`target=_blank`, `window.open`) or behind (Ctrl or middle click). `Tab.from` is the opener, to which closing goes back. A tab that only brought a file closes itself (`Event::Spent`).
- **Fingers:** winit gives touches as `WindowEvent::Touch` and no mouse events for them, also those of remote control from a telephone. `shell/touch.rs` decides by the place where the first finger lands: on the page all of them go to the tab, on the interface they tap, hold, scroll lists or move the window. `tab/touch.rs` decides what they mean (tap, scroll with a throw, rest, slider, or the page wants them), `web/touch.rs` sends the events. A tap ends with the events of a mouse through `Page::pointer`; `PointerState.finger` then keeps pointer events from coming twice. Two fingers change the zoom of the page.
- **Colours of the interface:** `theme.rs` decides between light and dark for the window and for `prefers-color-scheme`. `Style::dark` follows `color-scheme`.
- **Full screen:** script asks (`Web::ask_full`, needs a click or key), the window decides (`shell/stage.rs`), and only when it has its new size `Page::set_full` tells the documents. `Dom::full` lists the elements. Promises settle before the events. Escape is handled by the shell before the page sees it.
- **Printing:** `Doc::on_paper` computes styles and layout once more with `MediaEnv.print` and changes nothing of the screen. `layout::layout_for_paper` notes the lines, `layout::paginate` (`layout/pages.rs`) cuts the boxes into sheets the way Edge does, at most `limits::SHEETS`. Printers get strips of pixels (`win::Printer`, GDI). For PDF files the painter is the same, but its `Surface` has a `pen` (`pdf::Pdf`) that writes down rectangles, text and pictures; whatever needs a layer of its own becomes a picture. A new drawing primitive must handle the pen as well. A tab asks for a printer once until the user does something (`Worker.printed`).
- **Saved pages** (`save.rs`) must not contain script in any form; whatever is written raw is checked for the end of its element.
- **Page:** `page.rs` `Doc` holds DOM, sheets, images and layout; `web/mod.rs` `Page` adds the VM and the event loop. Network results arrive through a channel and are applied by `pump`.
- **Script:** source → tokens → tree (functions are parsed on their first call) → bytecode → stack VM. Collection is mark and sweep and only happens with no native code on the stack. Rust code that keeps object handles across a script call must wrap them in `vm.hold(|vm| …)`.
- **Web APIs:** the classes are written in JavaScript (`web/web.js`) on top of a native `sys` object (`web/*.rs`). Add an API there; add a native only for what script cannot do.
- **Styles** are updated incrementally (`style::restyle`). When a change only affects painting (colours, opacity, transforms …), `layout::repaint` patches the layout tree instead of computing it again. With `OXIDE_CHECK=1` a debug build compares every update of both with a full computation and panics on a difference: use it after touching the cascade, `Style` or layout.
- **Shadow trees:** styles inherit along `dom.flat_parent`, not along the parent. Declarative shadow roots, `::slotted`, `:host` and `slotchange` are supported.
- **Values of CSS:** `style::set_prop` reads a value completely before it assigns anything; `None` means that the declaration does not count and an earlier one stays. Whether a value is right must not depend on the element, because `Decl::known` remembers it. A property may only be listed in `P::alone` if its value replaces everything that earlier ones of the same property set.
- **Old pages:** `Dom::quirks` is set for documents without a (modern) document type. Rules for them stand in the sheet of the browser under `@media (-oxide-quirks)`; so far only tables, which do not take over the text style of the page. `Dom::loose_lines` is set for these and for pages with a transitional document type: there a line that holds only pictures has no room for text below them.
- **Columns:** the contents are laid out once as a single long column (`Strip` notes where it may be cut) and then dealt out (`Cuts`). A cut box is several `LBox`es of the same node; `first_frag`, `last_frag` and `cut` tell which piece it is.
- **Sticky boxes** keep their place in the layout and are moved while painting (`paint::Hold`). Hit testing, `Doc::geometry` and the text runs use the same code. When only the window scrolls, just the sticky boxes are placed again. An item of a grid may go anywhere in the grid, not only in its area, as in other browsers.
- **Scrolling and clipping** are two questions: `Style::scroller()` (auto, scroll, hidden: scrollable by script) and `Style::cuts()` (also `overflow: clip`, for each axis). The scroll box of the window may be `body`. Whatever brings something into view (`scrollIntoView`, fragments, `focus()`) goes through `Doc::reveal`, which counts where a sticky box is seen now and leaves the window alone for fixed boxes.
- **Settings** are pairs in `settings.tsv` (`profile::setting`, `profile::set`), changed on `oxide://settings` (`settings.rs`). Every change needs the key that only the page itself knows, so an address alone changes nothing. Searches go through `net::search_url`; the engines stand in `net::ENGINES`. Do not send automated searches to search engines, and do not open videos of YouTube automatically: they answer the user with bot checks afterwards.
- **Titles of frames:** the first `legend` of a `fieldset` is laid out in the top border; `LBox.rim` says how far the border moves down and where its gap is.
- **Places of text:** `Doc::text_rects` maps UTF-16 offsets of a text node to the pieces of its lines (used by `Range`). A `TextFrag` holds the text as it is shown, which may differ from the node (`text-transform`, collapsed spaces). Words and the spaces between them are one fragment; collapsible spaces at the end of a line are removed, kept ones hang over the edge (`finish_line`). `TextFrag.end` says why the text ends there, so that copying and searching put a divided word together again.
- **Ends of lines:** `wrap::Wrap` knows the classes of characters of UAX #14 and reads on across inline boxes (`SegBuilder::text`). `<wbr>` is a text box without a node that has a `marker`; spaces on both sides of it are neighbours. A soft hyphen becomes a visible one only where a line ends (`Seg.hyphen`).
- **Marks of lists:** the contents of an item move down when their first line is higher than the mark, and an item without a line gets the height of one. With `list-style-position: inside` the mark is a part of the first line (`inner_marker`).
- **Form fields:** `appearance` starts as `none` like everywhere in CSS; the sheet of the browser gives fields `auto`. A checkbox without the look of the system is an ordinary box that may have pseudo-elements. Buttons and text areas never become a part of the line, whatever their `display` says.
- **Inserting nodes:** `fits` in `web/node.rs` refuses whatever would make a node contain itself, also through hosts and templates (`Dom::holds`). A shadow root is never moved, only its contents.
- **Focus:** `Doc::can_focus` asks for the kind of element, `takes_focus` also whether it is shown and switched on. `Dom::disabled` knows about `fieldset`. Each field keeps its caret (`Doc::carets`); `reveal_focus` brings only the caret of long texts into view.
- **Painting order:** a positioned box hangs in its containing block, but is painted with the stacking context it belongs to (`Child::over`, `Collector::strays`). Hit testing uses the same list and also sees fully transparent boxes.
- **Our classes and the page:** pages replace methods of built-in classes. `web.js` must use `sys.*` natives (`sys.setAttr`, `sys.attr` …) and not the public methods.
- **Limits** (`limits.rs`): a stack overflow or a failed allocation in any thread ends the whole program, and no `catch_unwind` helps. So code that recurses over something a page chooses (source, markup, selectors, values, prototypes, trees) asks `limits::deep()` and gives up with an ordinary error, or uses a loop. Natives whose result can be much larger than their input call `vm.reserve(bytes)` first. A page may use half of the memory of the computer, at most 4 GB: `alloc.rs` counts per thread, a script over the limit is stopped, and a page that stays over it is replaced by a notice (`OutOfMemory`). What goes to another thread travels in a `limits::Parcel`, which moves its bytes from one count to the other, whether it is opened or dropped.
- **One window per profile:** a second copy hands its addresses to the first (`profile::init`, `Event::Opened`).
- **Slow connections:** a request ends when nothing arrives for 30 seconds, or after five minutes in all (`net::agent`). Requests of all tabs share 16 threads (`net::spawn`).
- **Frames and workers** (`web/embed.rs`) have an engine of their own. They only exchange messages, so script cannot reach into the document of a frame, not even of the same origin.

## Security Rules
- Pages of the web must not reach local addresses of the disk: `net::is_local`, `Doc::may_load`. A local page may not read other files with `fetch` either.
- `Doc::initiator()` goes with every request. `net::Reach` decides which cookies are sent (`SameSite`), and responses of other origins are only readable with CORS.
- Canvases that contain pictures of other origins are tainted and cannot be read. The rules of style sheets of other origins throw `SecurityError`.
- Checks of who a page is belong into Rust. Whatever only `web.js` checks, a page can get around by replacing methods.
- Pop-ups, downloads and the clipboard need a click or key press of the user (`Unasked` in `tab.rs`). Names of downloads come from `net::download_name`.
- Text of sites goes into generated pages only through `net::escape_html`, and into saved files only through the escaping of its format.
- Never work around bot checks, sign-in walls or CAPTCHAs of sites.

## Architecture Map
| File | Responsibility |
| :--- | :--- |
| `src/main.rs` | Window (`winit` + `softbuffer`), input translation, headless `--diag`, `--shot` and `--js` |
| `src/shell.rs` | Tabs, toolbar, address bar, find bar, zoom, menus, dialogs, console, bookmarks and history |
| `src/shell/session.rs`, `panel.rs`, `console.rs`, `stage.rs`, `checks.rs` | Saved tabs; downloads and site panel; console; full screen; tests of whole windows |
| `src/tab.rs` | The thread of a tab: input in, finished frames out |
| `src/shell/touch.rs`, `src/tab/touch.rs`, `src/web/touch.rs` | Fingers on the window, on a page, and their events |
| `src/settings.rs`, `src/theme.rs` | `oxide://settings`; light and dark |
| `src/downloads.rs`, `src/save.rs`, `src/source.rs` | Files on their way to the disk; saving pages; `view-source:` |
| `src/win.rs` | Hand-written calls to Windows: dialogs, printers, dark mode, opening files |
| `src/pdf.rs`, `src/page/print.rs`, `src/layout/pages.rs` | PDF writer with its own Deflate; documents on paper; cutting into sheets |
| `src/profile.rs` | History, bookmarks, cookies and site storage on disk (`%LOCALAPPDATA%\Oxide`). Cookies and site storage (`sites.bin`) are encrypted for the Windows user; history and bookmarks are plain text |
| `src/limits.rs` | How deep and how large a page may get |
| `src/net.rs` | HTTP(S) worker pool, cookies, redirects, CORS, charset decoding, cache |
| `src/socket.rs` | WebSocket and server-sent events |
| `src/html.rs`, `src/dom.rs` | HTML tokenizer and tree builder; arena DOM addressed by `NodeId`, with shadow trees |
| `src/css.rs`, `src/style.rs` | CSS parser; selector index, cascade, custom properties, computed values |
| `src/motion.rs` | Transitions, `@keyframes`, `Element.animate()` |
| `src/layout.rs` | Block, float, inline, flex, grid, table, multi-line clamping and positioned layout |
| `src/paint.rs`, `src/filter.rs`, `src/svg.rs` | Display list (shared with hit testing) and rasterizer; filters and backdrop filters; SVG |
| `src/fonts.rs`, `src/ttf.rs`, `src/cff.rs`, `src/webfont.rs` | Font lookup and glyph cache; TrueType, variable fonts, CFF; WOFF/WOFF2, Inflate, Brotli (`brotli.bin` is the standard dictionary of RFC 7932) |
| `src/text.rs`, `src/wrap.rs` | Carets, mouse selection, find in page; where lines may end |
| `src/alloc.rs` | Allocator for small blocks; counts the bytes of each thread |
| `src/js/token.rs`, `parser.rs`, `ast.rs` | Tokenizer, parser with scope analysis, syntax tree |
| `src/js/compile.rs`, `code.rs`, `vm.rs` | Bytecode compiler, instruction set, virtual machine |
| `src/js/value.rs`, `object.rs`, `num.rs`, `big.rs` | Values, heap and collector; property access and conversions; numbers; BigInt |
| `src/js/builtins.rs`, `text.rs`, `collections.rs`, `date.rs`, `intl.rs`, `intl.js`, `prelude.js` | Standard library |
| `src/js/regexp.rs`, `unidata.rs`, `unicode.bin` | Regular expressions; Unicode tables |
| `src/js/module.rs` | ES modules |
| `src/web/mod.rs`, `web.js` | Event loop and script loading; Web API classes |
| `src/web/node.rs`, `style.rs`, `canvas.rs`, `sys.rs` | Natives for the DOM, `CSSStyleDeclaration`, canvas 2D, and everything else |
| `src/web/input.rs`, `embed.rs` | Pointer, keyboard and wheel with their default actions; frames and workers |
| `src/web/full.rs`, `print.rs` | Full screen and `print()` for scripts |

## Build, Test & Diagnostic Commands
```powershell
# Rust tests; they also run the script and DOM tests below
cargo test

# Script engine and DOM tests on their own (reports every failure)
cargo run -- --js src/js/tests.js
cargo run -- --diag src/web/tests.html diag_out.txt

# Release binary: target\release\oxide-engine.exe (close a running browser first)
cargo build --release

# Diagnostics of a live page: errors, timings, boxes, layout
Start-Process -FilePath ".\target\release\oxide-engine.exe" -ArgumentList '--diag','https://www.youtube.com/','diag_out.txt' -Wait
Get-Content diag_out.txt

# Picture of a live page
Start-Process -FilePath ".\target\release\oxide-engine.exe" -ArgumentList '--shot','https://www.youtube.com/','shot.png' -Wait
```
`oxide-engine --pdf <url> <file.pdf> [colors] [notes]` prints without a window. Give the same page to Edge with `--print-to-pdf` to compare; both need `@page{size:A4;margin:10mm}`. The ignored test `printer` (`OXIDE_PRINT=name;file`) goes through GDI. Do not run it on the computer of a user: Windows may make that printer the default one.

Every page in `src/web/tests/` (with `kit.js`) and every script in `src/js/tests/` is a test of `cargo test` as well; put new tests there.

Environment variables for headless runs: `OXIDE_WAIT` (seconds before the report), `OXIDE_EVAL` (scripts to run first, separated by `;;`), `OXIDE_CHECK=1` (see above), `OXIDE_MEMORY` (megabytes a page may use), `OXIDE_GC=n` (debug builds only: collects at every n-th opportunity, frees nothing and panics when a collected object is used; run it after touching the collector, calls or natives that keep handles). `OXIDE_DRIVE` with the ignored test `drive` plays clicks and keys in a headless shell.

## Current Verified Benchmarks
Release build, headless, December 2026; load times include the network.
- **Tests:** `cargo test` 162 passed, 2 ignored (the helpers `drive` and `printer`); inside them 181 script checks and more than 670 DOM and Web API checks.
- **No script errors** on YouTube, Wikipedia, Hacker News, GitHub, MDN and BBC.

| Page | `load` | Script and ticks | Layout boxes | Text runs |
| :--- | ---: | ---: | ---: | ---: |
| Hacker News | 1.0–1.5 s | 3 ms | 763 | 350 |
| Wikipedia (`Rust` article) | 2.2 s | 0.2 s per second (an endless animation) | 9,111 | 7,369 |
| MDN (`grid`) | 1.2 s | 0.5 s | 2,396 | 1,322 |
| GitHub (`rust-lang/rust`) | 2.2 s | 1.7 s | 1,730 | 496 |
| YouTube home | 5–14 s, by network | 3.8 s | 407 | 71 |
| BBC | 5.3 s | 6.9 s | 2,353 | 693 |

- **Memory** (working set): about 64 MB with a blank page, 265 MB on a long Wikipedia article, 345 MB on YouTube.

## Known Gaps
- **Media:** `<video>` and `<audio>` do not play; there are no decoders yet.
- **Missing APIs:** WebAssembly, WebGL, service and shared workers, Cache Storage, Web Audio, WebRTC, XPath, streaming response bodies, file picker, resource timing entries.
- **Frames:** no access to `contentDocument` or to the window of a frame other than `postMessage`, no `MessagePort` transfer to frames and workers.
- **Text:** no right-to-left layout or Arabic and Indic shaping, no kerning, no `word-spacing`, no flag emoji, no words of Thai and similar scripts at ends of lines, `hyphens` is not read. The counter style `decimal-leading-zero` is missing.
- **Alignment:** `safe` has no effect.
- **Grid:** no `subgrid`.
- **Columns:** flex boxes, grids, tables and columns inside of columns are never cut. What a cut leaves free at the end of a column does not count towards the height of a box.
- **Forms:** no list boxes (`<select multiple>`, `size`), no editing in `contenteditable`; `<progress>` and `<meter>` show no value, `<input type=file>` looks like a text field.
- **Fingers:** no `touch-action`, no pointer capture, no handles for marked text, no keyboard on the glass; two fingers change the layout and not only the picture.
- **Sticky:** `position: sticky` does nothing on inline boxes.
- **Graphics:** no 3D transforms, optical sizing of fonts, SVG patterns, SVG filters or `<image>` in SVG.
- **Printing:** no preview, no `@page :first/:left/:right`, named pages or margin boxes. Frames, transformed and filtered parts are pictures in PDF files; many large translucent layers are slow.
- **Tabs:** no sound off.
- **Memory:** nodes and canvases that a script made and dropped again are kept until the page is left.
- Some sites answer unknown browsers with a bot check and never show their page.

## Recommended Next Priorities
1. Media playback.
2. WebAssembly.
3. Same-origin access to frames; the missing APIs above.
4. Right-to-left text and complex scripts.

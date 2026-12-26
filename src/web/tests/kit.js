// What every page of tests in this folder uses: eq(got, want, name), test(name, f), and the
// line "DOM: failed n/m" at the end, which `cargo test` looks for.
var fails = 0, runs = 0, pend = 0, finished = false;
function eq(a, b, m) { runs++; a = typeof a === 'string' ? a : JSON.stringify(a); b = typeof b === 'string' ? b : JSON.stringify(b); if (a !== b) { fails++; console.error('FAIL ' + m + ': got ' + a + ' want ' + b); } }
function test(name, f) { pend++; new Promise(r => r(f())).then(() => pend--, e => { pend--; fails++; console.error('FAIL ' + name + ': ' + (e && e.stack || e)); }).then(done); }
function done() { if (finished && !pend) { console.log('DOM: failed ' + fails + '/' + runs); } }
window.addEventListener('load', () => setTimeout(() => { finished = true; done(); }, 50));

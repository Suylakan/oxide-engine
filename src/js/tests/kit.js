// What the files of tests in this folder use: t(name, function, expected value), ta the same with await.
let fails = 0, count = 0; const later = [];
const show = v => typeof v === "string" ? v : v === undefined ? "undefined" : typeof v === "bigint" ? v + "n" : typeof v === "object" && v !== null ? JSON.stringify(v) : String(v);
const check = (n, v, want) => { count++; if (show(v) !== show(want)) { fails++; print("FAIL " + n + ": got " + show(v) + " want " + show(want)); } };
function t(n, f, want) { let v; try { v = f(); } catch (e) { v = "threw " + e; } check(n, v, want); }
function ta(n, f, want) { later.push(async () => { let v; try { v = await f(); } catch (e) { v = "threw " + e; } check(n, v, want); }); }

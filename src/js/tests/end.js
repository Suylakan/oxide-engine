// Runs after a file of tests: waits for the asynchronous ones and prints the line that `cargo test` looks for.
(async () => { for (const f of later) await f(); globalThis.result = fails + "/" + count; print("failed " + result); })();

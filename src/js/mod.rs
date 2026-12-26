//! Oxide JavaScript engine, written from scratch.

pub mod ast;
mod big;
pub mod builtins;
pub mod code;
pub mod collections;
pub mod compile;
pub mod date;
pub mod intl;
pub mod module;
pub mod num;
pub mod object;
pub mod parser;
pub mod regexp;
pub mod text;
pub mod token;
pub mod unidata;
pub mod value;
pub mod vm;

pub use vm::Vm;

/// Runs script files one after another, for `--js`. `print` writes to the report.
pub fn run_files(files: &[String]) -> String {
    use value::*;
    thread_local!(static OUT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) });
    let say = |s: String| OUT.with(|o| *o.borrow_mut() += &(s + "\n"));
    let t = std::time::Instant::now();
    let mut vm = Vm::new();
    say(format!("start {:?}", t.elapsed()));
    let g = vm.global;
    vm.def(g, "print", 1, |vm, _, a| {
        let s = a.iter().map(|v| vm.to_string(v)).collect::<Result<Vec<_>, _>>()?.join(" ");
        OUT.with(|o| *o.borrow_mut() += &(s + "\n"));
        Ok(Value::Undefined)
    });
    fn report(vm: &mut Vm, e: Value) {
        let s = match e.obj() {
            Some(o) if o.is_error() => vm.get(o, Key::stack).ok().and_then(|s| vm.to_string(&s).ok()).unwrap_or_default(),
            _ => vm.brief(&e),
        };
        OUT.with(|o| *o.borrow_mut() += &format!("uncaught {s}\n"));
    }
    for f in files {
        let src = std::fs::read_to_string(f).unwrap_or_default();
        let t = std::time::Instant::now();
        vm.set_budget(std::time::Duration::from_secs(60));
        if let Err(e) = vm.run_script(&src, f, 0) {
            report(&mut vm, e);
        }
        vm.run_jobs(report);
        while let Some(p) = vm.rejected.pop_front() {
            if let Kind::Promise(d) = &p.kind {
                if let PState::Rejected(e) = &d.state {
                    report(&mut vm, e.clone());
                }
            }
        }
        say(format!("{f}: {:?}, {} live", t.elapsed(), vm.heap.live()));
    }
    OUT.with(|o| o.take())
}

/// Stack for a thread that runs scripts. Unoptimized code needs far more per call.
pub const STACK: usize = if cfg!(debug_assertions) { 64 << 20 } else { 32 << 20 };

/// Runs something that executes scripts outside the browser's own threads.
pub fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(STACK).spawn(f).expect("thread").join().expect("script thread")
}

#[cfg(test)]
mod tests {
    #[test]
    fn language() {
        let mut runs = vec![vec!["src/js/tests.js".to_string()]];
        for f in std::fs::read_dir("src/js/tests").unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()) {
            if !["kit.js", "end.js"].contains(&f.as_str()) {
                runs.push(["kit.js", &f, "end.js"].map(|f| format!("src/js/tests/{f}")).to_vec());
            }
        }
        for files in runs {
            let list = files.clone();
            let r = super::on_big_stack(move || super::run_files(&list));
            assert!(r.contains("failed 0/"), "{files:?}: {r}");
        }
    }
}

//! A measurement, run by hand: what each part of the game data adds to this process's memory, on
//! the data cached under NIX_MEM_OUT (an `out` folder with refs/, navdata-cache/). Prints a table.
//!
//! NIX_MEM_OUT=<out folder> cargo test --release --test memory_parts -- --ignored --nocapture

use std::path::PathBuf;

use nix_native::{refs::Refs, route, sys};
use serde_json::Value;

fn mem() -> f64 {
    sys::memory().1
}

/// On Linux, freed heap memory the allocator still holds goes back to the system.
fn trim() {
    #[cfg(target_os = "linux")]
    unsafe {
        libc::malloc_trim(0);
    }
}

#[test]
#[ignore = "a measurement, run by hand"]
fn what_each_part_adds() {
    let Some(out) = std::env::var_os("NIX_MEM_OUT").map(PathBuf::from) else {
        eprintln!("set NIX_MEM_OUT to an out folder with refs/ and navdata-cache/");
        return;
    };
    // SAFETY: the only test in this binary.
    unsafe { std::env::set_var("NIXDECK_OUT_DIR", &out) };
    let rows = std::cell::RefCell::new(vec![]);
    let note = |what: &str, before: f64| {
        let now = mem();
        rows.borrow_mut().push(format!("{what:52} {:>8.1} MB  (now {now:.1})", now - before));
        now
    };
    let start = mem();
    rows.borrow_mut().push(format!("{:52} {:>8.1} MB", "process at start", start));

    // References: the file, its JSON tree, the bot's tables.
    let file = std::fs::read_dir(out.join("refs")).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "json")).expect("a references file");
    let m0 = mem();
    let bytes = std::fs::read(&file).unwrap();
    let m1 = note(&format!("references file read ({:.1} MB on disk)", bytes.len() as f64 / 1048576.0), m0);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    let m2 = note("  + its JSON tree", m1);
    let mut refs = Refs::default();
    refs.add(&v);
    let m3 = note("  + the bot's tables (Refs)", m2);
    drop(v);
    drop(bytes);
    let m4 = note("  - JSON tree and file dropped", m3);
    trim();
    let m5 = note("  after malloc_trim (freed memory returned)", m4);
    let _ = (m5, &refs);

    // Route graphs: every area cached.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let names: Vec<String> = std::fs::read_dir(out.join("navdata-cache")).map(|d| d.filter_map(|e| e.ok()).filter_map(|e| e.file_name().to_str().map(|s| s.split('-').next().unwrap_or("").to_string())).collect()).unwrap_or_default();
    let mut graphs = vec![];
    for n in names.iter().filter(|n| route::meta(n).is_some()) {
        let b = mem();
        match rt.block_on(route::load_named(n)) {
            Ok(g) => {
                note(&format!("route graph {n} ({} nodes)", route::meta(n).map(|m| m.nodes).unwrap_or(0)), b);
                graphs.push(g);
            }
            Err(e) => rows.borrow_mut().push(format!("route graph {n}: {e:#}")),
        }
    }
    trim();
    note("after malloc_trim", mem());
    println!("\n{}", rows.borrow().join("\n"));
    println!("total over start: {:.1} MB", mem() - start);
}

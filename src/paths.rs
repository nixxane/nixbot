//! Where the client keeps its own files (logs, the game asset, navdata and references caches).
//!
//! `NIXDECK_OUT_DIR` points them elsewhere (a Linux service keeps them under its data folder);
//! by default they stay in `out` beside the source, as before.

use std::path::PathBuf;

pub fn out_dir() -> PathBuf {
    match std::env::var_os("NIXDECK_OUT_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out"),
    }
}

/// NIX Deck's data folder: `NIXDECK_DATA_DIR`, else `%LOCALAPPDATA%\NixDeck`. Every file of the
/// data folder (accounts, settings, profiles, stock) is found from here.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(d) = current_override() {
        return Some(d);
    }
    if let Some(d) = std::env::var_os("NIXDECK_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("NixDeck"))
}

thread_local! {
    static OVERRIDE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// This thread's own data folder, if a test gave it one (TestDataDir); never set in the programs.
#[doc(hidden)]
pub fn current_override() -> Option<PathBuf> {
    OVERRIDE.with(|o| o.borrow().clone())
}

/// For tests: a data folder for this thread only, ahead of `NIXDECK_DATA_DIR`, so tests running
/// side by side in one test program never share files (the environment is the whole process's).
/// The previous folder comes back on drop. A thread the test starts takes it along with
/// `TestDataDir::set_opt(current_override())`, or is started with `spawn_with_data_dir`.
#[doc(hidden)]
#[must_use = "the folder is this thread's only while the guard lives"]
pub struct TestDataDir {
    previous: Option<PathBuf>,
}

impl TestDataDir {
    pub fn set(dir: impl Into<PathBuf>) -> TestDataDir {
        TestDataDir::set_opt(Some(dir.into()))
    }

    pub fn set_opt(dir: Option<PathBuf>) -> TestDataDir {
        TestDataDir { previous: OVERRIDE.with(|o| o.replace(dir)) }
    }
}

impl Drop for TestDataDir {
    fn drop(&mut self) {
        let previous = self.previous.take();
        OVERRIDE.with(|o| *o.borrow_mut() = previous);
    }
}

/// For this crate's unit tests (tests/common/test_data.rs for the others): a new empty
/// `out/test-data/<tag>-<process>-<n>`, this test thread's data folder until the test ends (and
/// removed then); the same folder when the test asks again.
#[cfg(test)]
pub(crate) fn test_data_dir(tag: &str) -> PathBuf {
    if let Some(dir) = current_override() {
        return dir;
    }
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Kept for the rest of the test (its thread ends with it), and removed then.
    std::mem::forget(TestDataDir::set(&dir));
    struct Remove(PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    thread_local! {
        static REMOVE: std::cell::RefCell<Option<Remove>> = const { std::cell::RefCell::new(None) };
    }
    REMOVE.with(|r| *r.borrow_mut() = Some(Remove(dir.clone())));
    dir
}

/// `std::thread::spawn` for work that reads or writes the data folder: the new thread uses this
/// thread's data folder (the same as before for the programs; a test's own folder in tests).
pub fn spawn_with_data_dir<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
    let dir = current_override();
    std::thread::spawn(move || {
        let _dir = TestDataDir::set_opt(dir);
        f()
    })
}

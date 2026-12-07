//! A data folder of the test's own (accounts, settings, profiles, stock), so tests running side by
//! side in one test program never see each other's files. Include with
//! `#[path = "common/test_data.rs"] mod test_data;`.

use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use nix_native::paths::{self, TestDataDir};

/// This test's data folder: a new empty `out/test-data/<tag>-<process>-<n>` the first time a test
/// asks, the same folder after that. It is the data folder of this thread (each test runs on a
/// thread of its own, which ends with the test, and the folder is removed then); a thread the test starts takes it along with
/// `paths::TestDataDir::set_opt(paths::current_override())` or `paths::spawn_with_data_dir`.
pub fn own(tag: &str) -> PathBuf {
    if let Some(dir) = paths::current_override() {
        return dir;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Kept for the rest of the test (its thread ends with it), and removed then.
    std::mem::forget(TestDataDir::set(&dir));
    REMOVE.with(|r| *r.borrow_mut() = Some(Remove(dir.clone())));
    dir
}

struct Remove(PathBuf);

impl Drop for Remove {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

thread_local! {
    static REMOVE: std::cell::RefCell<Option<Remove>> = const { std::cell::RefCell::new(None) };
}

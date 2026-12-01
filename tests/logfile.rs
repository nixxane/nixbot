//! Per-character logs land under out/logs/<date>/<character>.log with a local time stamp.

use nix_native::logfile::{self, LogFile};

#[test]
fn a_character_log_is_written_and_appended() {
    let name = "zz test/führer";
    let mut log = LogFile::open(name).expect("log opens");
    log.line('E', "first");
    log.flush();
    logfile::note(name, "second");
    let day = std::fs::read_dir(logfile::root()).unwrap().filter_map(Result::ok).max_by_key(|e| e.file_name()).unwrap().path();
    let path = day.join("zz_test_führer.log");
    let text = std::fs::read_to_string(&path).expect("file named safely");
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines.len() >= 2 && lines[lines.len() - 2].ends_with(" E first") && lines[lines.len() - 1].ends_with(" S second"), "{text}");
    assert_eq!(lines[0].split(' ').next().unwrap().len(), 12, "HH:MM:SS.mmm");
    let _ = std::fs::remove_file(path);
}

#[test]
fn old_log_folders_are_pruned_and_nothing_else() {
    let root = std::env::current_dir().unwrap().join("out").join("test-data").join("log-prune");
    let _ = std::fs::remove_dir_all(&root);
    for d in ["2026-11-27", "2026-11-26", "2026-11-21", "2026-11-20", "2026-10-01", "keep-me", "2026-1-01"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
        std::fs::write(root.join(d).join("a.log"), "x").unwrap();
    }
    std::fs::write(root.join("2026-01-01"), "a file named like a day").unwrap();
    let mut gone: Vec<String> = logfile::prune(&root, "2026-11-27", 7).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    gone.sort();
    assert_eq!(gone, ["2026-10-01", "2026-11-20"]);
    for d in ["2026-11-27", "2026-11-26", "2026-11-21", "keep-me", "2026-1-01", "2026-01-01"] {
        assert!(root.join(d).exists(), "{d} kept");
    }
    // Never today's or yesterday's, whatever the setting; and across a month end.
    assert!(logfile::prune(&root, "2026-11-27", 0).iter().all(|p| !p.ends_with("2026-11-26") && !p.ends_with("2026-11-27")));
    assert!(root.join("2026-11-26").exists() && !root.join("2026-11-21").exists());
    std::fs::create_dir_all(root.join("2026-02-28")).unwrap();
    assert!(logfile::prune(&root, "2026-03-01", 2).is_empty(), "yesterday across February's end");
    let _ = std::fs::remove_dir_all(&root);
}

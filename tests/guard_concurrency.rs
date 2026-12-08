#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "集成测试中的进程编排和断言，失败应直接终止测试"
)]
//! 多个独立进程同时从旧快照登记相同区间，只能有一个成功。

use pace_forge::api::guard::Guard;
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn wait_for(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(10), "等待子进程超时");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn count_files(dir: &Path, prefix: &str) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .count()
}

#[test]
fn concurrent_processes_reserve_a_range_once() {
    const CHILD_DIR: &str = "PACE_GUARD_TEST_DIR";
    if let Some(directory) = std::env::var_os(CHILD_DIR) {
        let dir = std::path::PathBuf::from(directory);
        let mut guard = Guard::open(&dir, "test-account").unwrap();
        let pid = std::process::id();
        fs::write(dir.join(format!("ready-{pid}")), b"ready").unwrap();
        wait_for(|| dir.join("start").exists());
        if guard.begin(&format!("attempt-{pid}"), 1000, 2000).is_ok() {
            fs::write(dir.join(format!("admitted-{pid}")), b"yes").unwrap();
        }
        return;
    }

    let dir = std::env::temp_dir().join(format!(
        "pf-guard-process-{}-{:016x}",
        std::process::id(),
        rand::random::<u64>()
    ));
    fs::create_dir(&dir).unwrap();
    let children: Vec<_> = (0..4)
        .map(|_| {
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "concurrent_processes_reserve_a_range_once",
                    "--nocapture",
                ])
                .env(CHILD_DIR, &dir)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    wait_for(|| count_files(&dir, "ready-") == 4);
    fs::write(dir.join("start"), b"start").unwrap();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(count_files(&dir, "admitted-"), 1);
    assert_eq!(
        Guard::open(&dir, "test-account").unwrap().summaries().len(),
        1
    );
    assert!(dir.starts_with(std::env::temp_dir()));
    fs::remove_dir_all(dir).unwrap();
}

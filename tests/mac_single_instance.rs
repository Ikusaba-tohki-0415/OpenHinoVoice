//! 常駐アプリの二重起動の防止（src/event_loop_macos.rs）を、本物の実行ファイルで確かめる。
//! HOME は空のフォルダに向け、1 つ目の常駐の代わりにこのテストがロックを持つ。
#![cfg(target_os = "macos")]

use std::fs::OpenOptions;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn a_second_resident_exits_at_once_without_loading_settings() {
    let home = std::env::temp_dir().join(format!(
        "openhinovoice-single-instance-{}",
        std::process::id()
    ));
    let dir = home.join("Library/Application Support/OpenHinoVoice");
    std::fs::create_dir_all(&dir).unwrap();
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("OpenHinoVoice.Singleton.lock"))
        .unwrap();
    lock.try_lock().unwrap();

    let started = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_openhinovoice"))
        .env("HOME", &home)
        .env_remove("OHV_TEST_NAMESPACE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = started + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&home);
            panic!("ロックを持たれていても 2 つ目が終わらない");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let elapsed = started.elapsed();
    let output = child.wait_with_output().unwrap();
    let config_written = dir.join("config.toml").exists();
    let _ = std::fs::remove_dir_all(&home);

    assert!(output.status.success(), "{:?}", output.status);
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "2 つ目が何かを出した: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!config_written, "2 つ目が設定を読み込んだ");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    println!("2 つ目は {} ms で終わった", elapsed.as_millis());
}

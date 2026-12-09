//! asr.rs の Windows 部分の macOS 版。

/// Windows の `creation_flags` を受け取るだけ。macOS では子プロセスに窓が開かない
pub(crate) trait CommandExt {
    fn creation_flags(&mut self, flags: u32) -> &mut Self;
}

impl CommandExt for std::process::Command {
    fn creation_flags(&mut self, _flags: u32) -> &mut Self {
        self
    }
}

/// shutdown と構造のテスト用に使う、すぐ終わる子プロセス
#[cfg(test)]
pub(crate) fn dead_child() -> std::process::Child {
    std::process::Command::new("/usr/bin/true")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("test child must spawn")
}

#[cfg(test)]
mod tests {
    use crate::asr::{model_fetched, Worker};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    /// `sh` の本文を speech の代わりに置く。Worker は `<exe> worker <model>` で起動する
    fn fake_speech(name: &str, body: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("openhinovoice-asr-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn shutdown_kills_a_child_that_never_reads_its_pipe() {
        let exe = fake_speech("frozen", "exec sleep 30");
        let mut worker = Worker::spawn(exe.to_str().unwrap(), "m").unwrap();
        assert!(worker.send_chunk("r", &vec![1; 256 * 1024]).unwrap());
        std::thread::sleep(Duration::from_millis(100));
        worker
            .poll_writer()
            .expect("non-reading worker should not have failed yet");
        let start = Instant::now();
        worker.shutdown();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "shutdown blocked on frozen worker"
        );
    }

    #[test]
    fn a_stop_request_terminates_before_cleanup_is_scheduled() {
        let exe = fake_speech("waiting", "read line");
        let mut worker = Worker::spawn(exe.to_str().unwrap(), "m").unwrap();
        assert!(worker.poll_terminal().is_none());
        worker.request_stop();
        let deadline = Instant::now() + Duration::from_secs(2);
        let exited = loop {
            if let Some(Err(_)) = worker.poll_terminal() {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        worker.shutdown();
        assert!(exited, "終了要求を回収用スレッドへ先送りしない");
    }

    #[test]
    fn a_relative_model_path_with_slashes_is_not_looked_up_by_name() {
        assert!(!model_fetched("/nonexistent/speech", "models/mine").unwrap());
    }
}

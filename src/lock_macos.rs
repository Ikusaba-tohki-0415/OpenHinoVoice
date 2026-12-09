//! Windows の名前付きミューテックスの代わりに、設定フォルダのファイルを flock で排他する。
//! ロックはファイルを閉じたとき(プロセスが落ちたときも)に外れる。

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) struct FileLock {
    _file: File,
}

impl FileLock {
    /// `name` は Windows のミューテックス名。`Local\` を外した名前のファイルをロックする
    pub(crate) fn acquire(name: &str, timeout: Duration) -> io::Result<FileLock> {
        Self::acquire_at(&lock_path(name), timeout)
    }

    fn acquire_at(path: &Path, timeout: Duration) -> io::Result<FileLock> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let deadline = Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(FileLock { _file: file }),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("{} のロックが時間内に取れません", path.display()),
                    ))
                }
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
    }
}

fn lock_path(name: &str) -> PathBuf {
    let name = name.strip_prefix("Local\\").unwrap_or(name);
    crate::config::config_path().with_file_name(format!("{name}.lock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_lock_blocks_others_until_dropped() {
        let dir =
            std::env::temp_dir().join(format!("openhinovoice-lock-test-{}", std::process::id()));
        let path = dir.join("a.lock");
        let held = FileLock::acquire_at(&path, Duration::ZERO).unwrap();
        let err = FileLock::acquire_at(&path, Duration::from_millis(30))
            .err()
            .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        drop(held);
        drop(FileLock::acquire_at(&path, Duration::ZERO).unwrap());
        let _ = fs::remove_dir_all(dir);
    }
}

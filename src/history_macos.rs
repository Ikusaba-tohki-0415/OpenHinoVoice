//! history.rs の Win32 部分の macOS 版。名前と引数は本家と同じにしてある。

use crate::config;
use crate::lock_macos::FileLock;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::time::Duration;

/// 常駐側と設定画面の両方が履歴を書くので、更新、間引き、削除をプロセスをまたいで順番にする
pub(crate) struct RecoveryLock {
    _lock: FileLock,
}

impl RecoveryLock {
    pub(crate) fn acquire() -> io::Result<Self> {
        let name = config::mutex_name("Local\\OpenHinoVoiceRecoveryHistory");
        match FileLock::acquire(&name, Duration::from_secs(5)) {
            Ok(lock) => Ok(Self { _lock: lock }),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "復旧履歴の排他ロックを取得できません",
            )),
            Err(e) => Err(e),
        }
    }
}

/// 今日のこの Mac の時刻での 0 時を、UNIX 時刻のミリ秒で返す
pub(crate) fn start_of_local_day_ms() -> io::Result<u64> {
    // SAFETY: localtime_r と mktime は渡した tm だけを読み書きする
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return Err(io::Error::last_os_error());
        }
        tm.tm_hour = 0;
        tm.tm_min = 0;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        let midnight = libc::mktime(&mut tm);
        u64::try_from(midnight)
            .map(|s| s * 1000)
            .map_err(|_| io::Error::other("今日の 0 時を求められません"))
    }
}

/// 書き終えた一時ファイルで置き換える。名前の付け替えまでディスクに書き出す
pub(crate) fn atomic_replace(source: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(source, destination)?;
    match destination.parent() {
        Some(dir) => File::open(dir)?.sync_all(),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn start_of_local_day_is_local_midnight_of_today() {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let start = start_of_local_day_ms().unwrap();
        assert!(start <= now_ms);
        assert!(now_ms - start < 25 * 3_600_000);
        let seconds = (start / 1000) as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        assert!(!unsafe { libc::localtime_r(&seconds, &mut tm) }.is_null());
        assert_eq!((tm.tm_hour, tm.tm_min, tm.tm_sec), (0, 0, 0));
    }

    #[test]
    fn atomic_replace_overwrites_the_destination() {
        let dir =
            std::env::temp_dir().join(format!("openhinovoice-replace-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (source, destination) = (dir.join("new.tmp"), dir.join("entry.bin"));
        fs::write(&destination, b"old").unwrap();
        fs::write(&source, b"new").unwrap();
        atomic_replace(&source, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new");
        assert!(!source.exists());
        let _ = fs::remove_dir_all(dir);
    }
}

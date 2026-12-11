//! `--doctor <ファイル>` で起動されたら、このアプリ自身に出ている権限を JSON で書いて終わる。
//! ターミナルから実行ファイルを直接起動すると macOS はターミナルの権限を答えるので、
//! make doctor ROLE=use は `open -W -n` でアプリとして起動して読む。
//! 確かめるだけで、許可を求める窓は出さず、二重起動を防ぐロックも取らない。

use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_graphics::CGPreflightListenEventAccess;
use std::path::{Path, PathBuf};

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
}

/// `--doctor` で起動されていれば書いて true を返す。書けなければ終了コード 1 で終わる
pub(crate) fn run_if_requested() -> bool {
    let Some(path) = requested_path(std::env::args()) else {
        return false;
    };
    if let Err(e) = write_report(&path) {
        eprintln!("権限の確認結果を {} に書けません: {e}", path.display());
        std::process::exit(1);
    }
    true
}

fn requested_path(args: impl IntoIterator<Item = String>) -> Option<PathBuf> {
    let mut args = args.into_iter().skip_while(|a| a != "--doctor");
    args.next()?;
    match args.next() {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            eprintln!("使い方: openhinovoice --doctor <書き出すファイル>");
            std::process::exit(2);
        }
    }
}

fn write_report(path: &Path) -> std::io::Result<()> {
    let report = serde_json::json!({
        "accessibility": unsafe { AXIsProcessTrusted() } != 0,
        "microphone": microphone_status(),
        "input_monitoring": CGPreflightListenEventAccess(),
        "executable": std::env::current_exe()?,
    });
    // 読む側が書きかけを読まないよう、別名で書いてから置き換える
    let partial = path.with_extension("partial");
    std::fs::write(&partial, format!("{report}\n"))?;
    std::fs::rename(&partial, path)
}

fn microphone_status() -> String {
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        return "unknown".into();
    };
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => "authorized".into(),
        AVAuthorizationStatus::Denied => "denied".into(),
        AVAuthorizationStatus::Restricted => "restricted".into(),
        AVAuthorizationStatus::NotDetermined => "not_determined".into(),
        other => format!("unknown({})", other.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn takes_the_path_after_doctor() {
        assert_eq!(requested_path(args(&["ohv"])), None);
        assert_eq!(requested_path(args(&["ohv", "--settings"])), None);
        assert_eq!(
            requested_path(args(&["ohv", "-psn_0_1", "--doctor", "/tmp/a.json"])),
            Some(PathBuf::from("/tmp/a.json"))
        );
    }
}

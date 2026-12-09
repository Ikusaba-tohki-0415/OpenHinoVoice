//! mac_paste_probe と mac_hud_probe が共有する、入力先にする TextEdit の扱い

use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::NSString;
use std::path::Path;
use std::process::Command;

pub const TEXTEDIT: &str = "com.apple.TextEdit";

/// HOME は利用者のものを渡す。確認用プログラムは設定フォルダに触れないよう自分の HOME を差し替えることがある
pub fn osascript(script: &str, home: &Path) -> Result<String, String> {
    let output = Command::new("/usr/bin/osascript")
        .args(["-e", script])
        .env("HOME", home)
        .output()
        .map_err(|e| format!("osascript を起動できません: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}

pub fn applescript_string(path: &Path) -> String {
    format!("{:?}", path.to_string_lossy())
}

pub fn textedit_pid() -> Option<u32> {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(TEXTEDIT))
        .iter()
        .next()
        .and_then(|app| u32::try_from(app.processIdentifier()).ok())
}

pub fn frontmost_is_textedit() -> bool {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .and_then(|app| app.bundleIdentifier())
        .is_some_and(|id| id.to_string() == TEXTEDIT)
}

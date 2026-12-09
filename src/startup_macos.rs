//! startup.rs の macOS 版。ログイン時の起動は最初の区切りに入れない（ADR 0005）。
//! 本家が引き継ぐ旧名のレジストリの登録は macOS にはないので、何もしない。

pub fn migrate_legacy() {}

pub fn is_enabled() -> bool {
    false
}

/// 設定画面は Mac 版では自動起動の欄を出さないので、有効にする依頼は来ない
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        return Err("Mac 版では、ログイン時の起動はまだ使えません".into());
    }
    Ok(())
}

//! startup.rs の macOS 版。ログイン時の起動は最初の区切りに入れない（ADR 0005）。
//! 本家が引き継ぐ旧名のレジストリの登録は macOS にはないので、何もしない。

pub fn migrate_legacy() {}

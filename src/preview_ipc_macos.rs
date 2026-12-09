//! preview_ipc.rs の macOS 版。設定画面からの効果音の試聴は最初の区切りに入れない（ADR 0005）ので、
//! 常駐側は依頼を受け付けず、何もしない。名前と引数は本家と同じにしてある。

use crate::window_macos::WindowHandle;
use std::time::Instant;

pub fn set_available(_available: bool) {}

pub fn invalidate() {}

pub fn tick(_now: Instant) {}

pub fn deadline() -> Option<Instant> {
    None
}

pub fn register_endpoint(_window: WindowHandle) -> Result<(), String> {
    Ok(())
}

pub fn unregister_endpoint(_window: WindowHandle) {}

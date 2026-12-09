//! 常駐アプリと検証から共有する実装。単体テストはこのライブラリで一度だけ実行する。

mod app;
#[cfg(all(target_os = "macos", feature = "mac-e2e"))]
#[doc(hidden)]
pub use app::core_e2e_macos;
#[doc(hidden)]
pub use app::replay;
pub use app::run;

pub mod asr;
#[cfg(target_os = "macos")]
mod asr_macos;
pub mod audio;
pub(crate) mod chatgpt;
#[cfg(target_os = "macos")]
mod chatgpt_macos;
pub mod config;
pub mod context;
#[cfg(target_os = "macos")]
mod doctor_macos;
#[cfg(target_os = "macos")]
mod event_loop_macos;
pub mod feedback;
pub mod format;
pub(crate) mod history;
#[cfg(target_os = "macos")]
mod history_macos;
#[cfg(windows)]
pub(crate) mod hook;
#[cfg(target_os = "macos")]
pub mod hook;
pub mod lexicon;
#[cfg(target_os = "macos")]
mod lock_macos;
pub mod overlay;
#[cfg_attr(target_os = "macos", path = "paste_macos.rs")]
pub mod paste;
pub(crate) mod provider;
pub(crate) mod recovery;
pub mod segment;
#[cfg_attr(target_os = "macos", path = "settings_macos.rs")]
pub(crate) mod settings;
// 試聴の部分は、設定画面が macOS で動くまで使わない
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) mod sound;
#[cfg_attr(target_os = "macos", path = "startup_macos.rs")]
pub(crate) mod startup;
pub(crate) mod state;
#[cfg_attr(target_os = "macos", path = "uia_macos.rs")]
pub mod uia;
pub(crate) mod usage;
#[cfg(target_os = "macos")]
pub mod window_macos;

#[cfg_attr(target_os = "macos", path = "preview_ipc_macos.rs")]
pub(crate) mod preview_ipc;

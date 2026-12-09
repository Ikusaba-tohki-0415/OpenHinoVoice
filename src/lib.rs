//! 常駐アプリと検証から共有する実装。単体テストはこのライブラリで一度だけ実行する。

#[cfg(windows)]
mod app;
#[cfg(windows)]
#[doc(hidden)]
pub use app::replay;
#[cfg(windows)]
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
#[cfg(windows)]
pub mod overlay;
#[cfg_attr(target_os = "macos", path = "paste_macos.rs")]
pub mod paste;
pub(crate) mod provider;
pub(crate) mod recovery;
pub mod segment;
#[cfg(windows)]
pub(crate) mod settings;
#[cfg(windows)]
pub(crate) mod sound;
#[cfg(windows)]
pub(crate) mod startup;
pub(crate) mod state;
#[cfg(windows)]
pub mod uia;
pub(crate) mod usage;
#[cfg(target_os = "macos")]
pub mod window_macos;

#[cfg(windows)]
pub(crate) mod preview_ipc;

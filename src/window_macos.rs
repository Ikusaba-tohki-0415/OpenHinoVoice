//! `overlay::hwnd()` の macOS 版が返す値。macOS のクリップボードには所有者の窓がないため、中身は持たない
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowHandle;

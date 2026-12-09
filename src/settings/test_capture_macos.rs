//! test_capture.rs の macOS 版。Windows の通しテストが設定画面を写す口で、Mac 版では make e2e が代わりをする

pub struct Capture;

impl Capture {
    pub fn install(_cc: &eframe::CreationContext<'_>) -> Option<Self> {
        None
    }
}

//! uia.rs の macOS 版。Edit モードは最初の区切りに入れない（ADR 0005）ので、選んだ文はないものとして録音を始める。
//! `Unavailable` を返すと、録音のたびに「このアプリでは Edit を使えません」と出てしまう。

use std::time::Duration;

pub const MAX_SELECTION_CHARS: usize = 6000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionProbe {
    Unavailable,
    TimedOut,
    None,
    Selected(String),
}

pub fn probe_selected_text(_timeout: Duration) -> SelectionProbe {
    SelectionProbe::None
}

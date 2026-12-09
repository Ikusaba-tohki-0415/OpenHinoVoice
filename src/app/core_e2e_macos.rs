//! Mac 版の通しテスト（examples/mac_core_probe.rs）が、本物の `run` にマイクの代わりの音を渡す口。
//! 本家の core_e2e は `App` を直接動かすが、AppKit はメインスレッドでしか動かず、テストはメインスレッドで動かないため、
//! 通しテストは例として `run` をそのまま呼ぶ。`mac-e2e` の機能を付けたときだけ入り、配る .app には入らない。

use super::Recorder;
use std::collections::VecDeque;
use std::sync::Mutex;

static FIXTURES: Mutex<VecDeque<(u32, Vec<f32>)>> = Mutex::new(VecDeque::new());

/// 次に始まる録音で、マイクの代わりにこの音を一度に渡す
pub fn queue_fixture(sample_rate: u32, samples: Vec<f32>) {
    FIXTURES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push_back((sample_rate, samples));
}

pub(super) fn take_fixture() -> Option<Recorder> {
    let (sample_rate, samples) = FIXTURES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .pop_front()?;
    Some(Recorder::fixture(sample_rate, samples))
}

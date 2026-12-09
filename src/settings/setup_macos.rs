//! setup.rs の macOS 版。認識モデルの取得は最初の区切りに入れない（ADR 0005）ので、設定画面からは
//! speech.cpp を起動しない。モデルは `speech pull` で取ってもらう。名前と引数は本家と同じにしてある。

use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

// 取得と確認をしないので、Failed のほかは本家と共有する単体テストでだけ作る
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub enum ModelStatus {
    Running {
        message: String,
        fraction: Option<f32>,
    },
    Ready,
    Missing,
    Cancelled,
    Failed(String),
}

pub struct ModelJob {
    status: ModelStatus,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ModelJob {
    pub fn start(_ctx: &egui::Context, _exe: String, model: String, _fetch: bool) -> Self {
        Self {
            status: ModelStatus::Failed(format!("`speech pull {model}` で取ってください")),
            cancel: Arc::new(AtomicBool::new(false)),
            thread: None,
        }
    }

    pub fn status(&self) -> ModelStatus {
        self.status.clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn is_download(&self) -> bool {
        false
    }

    #[cfg(test)]
    pub(super) fn blocked_for_test(
        release: std::sync::mpsc::Receiver<()>,
    ) -> (Self, Arc<AtomicBool>) {
        let cancel = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn(move || {
            let _ = release.recv_timeout(std::time::Duration::from_secs(5));
        });
        let job = Self {
            status: ModelStatus::Running {
                message: "test worker".into(),
                fraction: None,
            },
            cancel: cancel.clone(),
            thread: Some(thread),
        };
        (job, cancel)
    }
}

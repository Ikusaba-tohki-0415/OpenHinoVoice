//! preview.rs の macOS 版。効果音と HUD の試聴は最初の区切りに入れない（ADR 0005）ので、見本を描かず、
//! 常駐側へも依頼しない。名前と引数は本家と同じにしてある。

use crate::config::Config;
use crate::feedback::SoundEvent;
use eframe::egui;

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Sequence,
    Event(SoundEvent),
}

#[derive(Default)]
pub(super) struct Preview {
    pub message: Option<String>,
}

impl Preview {
    pub fn observe_environment(&mut self, _cc: &eframe::CreationContext<'_>) {}

    pub fn running(&self) -> bool {
        false
    }

    pub fn stop(&mut self) {}

    pub fn start(&mut self, _kind: Kind, _cfg: &Config) {}

    pub fn ui(&mut self, ui: &mut egui::Ui, _cfg: &Config) {
        ui.label(egui::RichText::new("Mac 版では、効果音と表示はまだ試せません").weak());
    }
}

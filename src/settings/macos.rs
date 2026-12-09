//! 設定画面のうち、macOS で Win32 の代わりをする部分

use crate::window_macos::WindowHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};

pub(super) const JAPANESE_FONTS: [&str; 1] = ["/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc"];

/// 常駐側は Dock に出ない Accessory で動く。同じ実行ファイルから開く設定画面は、前面に出てキー入力を
/// 受けるよう Regular にする。winit は .app の中では方針を決めず、Info.plist の LSUIElement に従って Accessory になる
pub(super) fn event_loop_builder() -> eframe::EventLoopBuilderHook {
    Box::new(|builder| {
        builder.with_activation_policy(ActivationPolicy::Regular);
    })
}

/// macOS のクリップボードには所有者の窓がない
pub(super) fn settings_clipboard_owner() -> Result<WindowHandle, String> {
    Ok(WindowHandle)
}

/// 起動から最初のフレームまでの時間を測れるよう、最初のフレームを作った時刻を一度だけ書く
pub(super) fn note_first_frame() {
    static WRITTEN: AtomicBool = AtomicBool::new(false);
    if !WRITTEN.swap(true, Ordering::Relaxed) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        eprintln!(
            "OpenHinoVoice: 設定画面の最初のフレーム unix_ms={}",
            now.as_millis()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::Settings;
    use crate::{chatgpt, config};
    use eframe::egui::{self, accesskit, Event, Modifiers, PointerButton, Pos2};
    use eframe::App;
    use std::collections::HashMap;

    /// egui の既定の字体には日本語がないので、読めなければ設定画面の文字がすべて豆腐になる
    #[test]
    fn japanese_font_covers_the_page_names() {
        let ctx = egui::Context::default();
        super::super::use_japanese_font(&ctx);
        ctx.run_pass(Default::default(), |_| {})
            .drop_without_applying_deltas();
        let font = egui::FontId::proportional(14.0);
        let names = "はじめにホーム入力音と表示認識AIEdit履歴と再入力情報";
        assert!(ctx.fonts_mut(|fonts| fonts.has_glyphs(&font, names)));
    }

    /// 設定画面を画面なしで動かし、アクセシビリティの木で部品を探して、押す・打つ
    struct Screen {
        ctx: egui::Context,
        frame: eframe::Frame,
        settings: Settings,
        nodes: HashMap<accesskit::NodeId, accesskit::Node>,
    }

    impl Screen {
        fn new(settings: Settings) -> Screen {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            super::super::use_japanese_font(&ctx);
            let mut screen = Screen {
                ctx,
                frame: eframe::Frame::_new_kittest(),
                settings,
                nodes: HashMap::new(),
            };
            screen.pass(Vec::new());
            screen
        }

        fn pass(&mut self, events: Vec<Event>) {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(720.0, 520.0),
                )),
                events,
                ..Default::default()
            };
            let (settings, frame) = (&mut self.settings, &mut self.frame);
            let output = self.ctx.run_ui(input, |ui| {
                settings.logic(ui.ctx(), frame);
                settings.ui(ui, frame);
            });
            if let Some(update) = &output.platform_output.accesskit_update {
                self.nodes.extend(update.nodes.iter().cloned());
            }
            output.drop_without_applying_deltas();
        }

        fn find(&self, matches: impl Fn(&accesskit::Node) -> bool) -> Pos2 {
            let node = self
                .nodes
                .values()
                .find(|node| matches(node))
                .expect("探す部品が画面にあること");
            let bounds = node.bounds().expect("部品に位置があること");
            Pos2::new(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            )
        }

        fn click(&mut self, pos: Pos2) {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.pass(vec![Event::PointerMoved(pos), button(true)]);
            self.pass(vec![button(false)]);
            self.pass(Vec::new());
        }

        fn click_label(&mut self, role: accesskit::Role, label: &str) {
            let pos = self.find(|node| node.role() == role && node.label() == Some(label));
            self.click(pos);
        }
    }

    const CHILD: &str = "OHV_SETTINGS_UI_TEST_HOME";
    const STUB_URL: &str = "http://127.0.0.1:47123/v1";

    /// 保存は HOME の下の設定ファイルに書くので、HOME を一時フォルダにした別プロセスで、このテストだけを動かす
    #[test]
    fn ai_page_saves_the_local_provider_that_the_resident_app_loads() {
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir()
                .join(format!("openhinovoice-settings-ui-{}", std::process::id()));
            std::fs::create_dir_all(&home).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "settings::macos::tests::ai_page_saves_the_local_provider_that_the_resident_app_loads",
                    "--test-threads=1",
                ])
                .env("HOME", &home)
                .env(CHILD, "1")
                .status()
                .unwrap();
            let saved = std::fs::read_to_string(
                home.join("Library/Application Support/OpenHinoVoice/config.toml"),
            );
            let _ = std::fs::remove_dir_all(&home);
            assert!(status.success(), "画面を動かす子プロセスが失敗した");
            assert!(saved.unwrap().contains(STUB_URL));
            return;
        }

        let cfg = config::load().unwrap();
        assert_ne!(cfg.format.provider, "local");
        let settings =
            Settings::from_loaded(cfg, None, false, chatgpt::Status::SignedOut, Vec::new());
        let mut screen = Screen::new(settings);
        screen.click_label(accesskit::Role::Button, "AI");
        assert!(screen.settings.page == super::super::Page::Ai);
        screen.click_label(accesskit::Role::RadioButton, "この PC の LLM(OpenAI 互換)");
        let url = screen.find(|node| {
            node.role() == accesskit::Role::TextInput
                && node.value() == Some("http://127.0.0.1:8080/v1")
        });
        screen.click(url);
        screen.pass(vec![
            Event::Key {
                key: egui::Key::A,
                physical_key: Some(egui::Key::A),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            },
            Event::Text(STUB_URL.into()),
        ]);
        screen.click_label(accesskit::Role::Button, "保存 (Ctrl+S)");
        assert_eq!(
            screen.settings.message,
            Some((true, "保存しました。次の録音から反映されます。".into()))
        );

        let loaded = config::load().unwrap();
        assert_eq!(loaded.format.provider, "local");
        assert_eq!(loaded.format.base_url, STUB_URL);
    }
}

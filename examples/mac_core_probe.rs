//! 本物の常駐アプリ（openhinovoice::run）を TextEdit を前面にした画面で動かし、基本経路を通して照合する。`make e2e` から実行する。
//! HOME は一時フォルダに向け、整形の接続先は 127.0.0.1 の偽のサーバーにし、録音にはマイクの代わりに WAV の音を渡す。
//! 印を付けた Fn、Enter、Esc を送り、TextEdit の本文とクリップボードで次の 4 つを確かめる。
//! (1) Fn、Enter で、偽のサーバーが返した整形後の文が 1 回だけ貼られる。(2) Fn、Enter、Enter で原文が貼られる。
//! (3) Fn、Esc で何も貼られず HUD が消える。(4) どの場合も、貼る前のクリップボードに戻る。
//! あわせて、2 つ目の起動がすぐ終わることを確かめ、Fn から HUD が見えるまで、Enter から TextEdit に文が入るまで（生貼り）を
//! 20 回ずつ、待機 60 秒の CPU 時間を測る。
//! 続けて常駐アイコンのメニューをアクセシビリティ API で開き、(5) メニューを開いたままでも Fn で録音が始まり、メニューが閉じる。
//! (6)「設定…」で設定画面の窓が出る。(7)「終了」で 2 秒以内に待ちループを抜ける。(8) 同じ HOME で本物の実行ファイルを起動し直せ、
//! その「終了」で 2 秒以内にプロセスが終わる、を確かめる。常駐アプリはメインスレッドで動かし、操作と照合は別のスレッドで行う。
//! 利用者の元のクリップボードは最初に写し、最後に戻す。
//!   cargo run --release --features mac-e2e --example mac_core_probe -- <WAV>

#[cfg(target_os = "macos")]
#[path = "mac_probe_support/ax.rs"]
mod ax;
#[cfg(target_os = "macos")]
#[path = "mac_probe_support/clipboard.rs"]
mod clipboard;
#[cfg(target_os = "macos")]
#[path = "mac_probe_support/format_stub.rs"]
mod format_stub;
#[cfg(target_os = "macos")]
#[path = "mac_probe_support/mod.rs"]
#[allow(dead_code)]
mod support;
#[cfg(target_os = "macos")]
#[path = "mac_probe_support/textedit.rs"]
mod textedit;

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    probe::run();
}

#[cfg(target_os = "macos")]
mod probe {
    use super::clipboard::{self, holds_marker, marker_items, save_clipboard, write_clipboard};
    use super::format_stub::FormatStub;
    use super::support::{self, fail};
    use super::textedit::{applescript_string, frontmost_is_textedit, osascript, textedit_pid};
    use super::{ax, textedit::TEXTEDIT};
    use objc2::rc::autoreleasepool;
    use objc2::runtime::AnyObject;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSPasteboard, NSRunningApplication,
        NSStatusWindowLevel,
    };
    use objc2_core_foundation::{CFRetained, CFString};
    use objc2_core_graphics::{
        kCGWindowLayer, kCGWindowOwnerPID, CGEvent, CGEventField, CGEventFlags, CGEventSource,
        CGEventSourceStateID, CGEventTapLocation, CGEventType, CGWindowListCopyWindowInfo,
        CGWindowListOption,
    };
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
    use openhinovoice::{asr, config, core_e2e_macos, hook, lexicon, overlay};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const PROBE_TAG: i64 = 0x4F48_5650;
    const KEYCODE_FUNCTION: u16 = 63;
    const KEYCODE_RETURN: u16 = 36;
    const KEYCODE_ESCAPE: u16 = 53;
    const KEYCODE_TAB: u16 = 48;
    /// P1 の通しテスト（mac_pipeline）と同じ、偽のサーバーが返す整形後の文
    const FORMATTED: &str = "今日は雨だったので、駅まで歩かずにバスで会社へ向かいました。";
    const RAW_RUNS: usize = 20;
    const HUD_P95_LIMIT: Duration = Duration::from_millis(100);
    const PASTE_P95_LIMIT: Duration = Duration::from_secs(1);
    const IDLE_SPAN: Duration = Duration::from_secs(60);
    const IDLE_CPU_LIMIT: f64 = 0.2;
    const QUIT_LIMIT: Duration = Duration::from_secs(2);
    /// AppKit の NSPopUpMenuWindowLevel。開いたメニューの窓はこの階層に出る
    const MENU_LAYER: isize = 101;
    /// TextEdit の本文と画面の窓は知らせが来ないので、この間隔で読み直す
    const POLL: Duration = Duration::from_millis(2);

    /// 常駐アプリに WAV の音を渡し、印を付けたキーを送り、外から見える結果を確かめる
    struct Driver {
        source: CFRetained<CGEventSource>,
        stub: FormatStub,
        textedit: u32,
        /// TextEdit の本文の、いまあるべき中身
        expected: String,
        sample_rate: u32,
        samples: Vec<f32>,
        home: PathBuf,
        stopped: Arc<AtomicBool>,
        last_marker: Arc<std::sync::Mutex<Option<String>>>,
    }

    #[derive(Clone, Copy)]
    enum Keys {
        Enter,
        EnterEnter,
        Esc,
    }

    struct Cycle {
        hud: Duration,
        /// 最後のキーを送ってから、TextEdit の本文が期待どおりになるまで
        pasted: Option<Duration>,
        completions: usize,
        raw: Option<String>,
    }

    impl Driver {
        fn post(&self, keycode: u16, kind: CGEventType, flags: CGEventFlags) -> Result<(), String> {
            let event = CGEvent::new_keyboard_event(
                Some(&self.source),
                keycode,
                kind != CGEventType::KeyUp,
            )
            .ok_or("合成のキー入力を作れません")?;
            if kind == CGEventType::FlagsChanged {
                CGEvent::set_type(Some(&event), kind);
            }
            CGEvent::set_flags(Some(&event), flags);
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::EventSourceUserData,
                PROBE_TAG,
            );
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
            Ok(())
        }

        fn press_fn(&self) -> Result<(), String> {
            let flags = CGEventType::FlagsChanged;
            self.post(KEYCODE_FUNCTION, flags, CGEventFlags::MaskSecondaryFn)?;
            self.post(KEYCODE_FUNCTION, flags, CGEventFlags(0))
        }

        fn press(&self, keycode: u16) -> Result<(), String> {
            self.post(keycode, CGEventType::KeyDown, CGEventFlags(0))?;
            self.post(keycode, CGEventType::KeyUp, CGEventFlags(0))
        }

        /// 条件が満たされるまで読み直す。常駐アプリが先に終わったら待たない
        fn wait<T>(
            &self,
            label: &str,
            timeout: Duration,
            mut check: impl FnMut() -> Result<Option<T>, String>,
        ) -> Result<T, String> {
            let deadline = Instant::now() + timeout;
            loop {
                if let Some(value) = check()? {
                    return Ok(value);
                }
                if self.stopped.load(Ordering::SeqCst) {
                    return Err(format!("{label} を待つ間に常駐アプリが終わりました"));
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "{label} が {} 秒たっても来ません",
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(POLL);
            }
        }

        fn text(&self) -> Result<String, String> {
            ax::focused_text(self.textedit)
        }

        fn wait_hud(&self, label: &str, shown: bool, timeout: Duration) -> Result<(), String> {
            self.wait(label, timeout, || {
                Ok((hud_on_screen() == shown).then_some(()))
            })
        }

        fn wait_menu(&self, label: &str, shown: bool) -> Result<(), String> {
            let pid = std::process::id();
            self.wait(label, Duration::from_secs(5), || {
                Ok((on_screen(pid, MENU_LAYER) == shown).then_some(()))
            })
        }

        fn open_menu(&self, label: &str) -> Result<(), String> {
            status_menu(std::process::id(), &["open"]).map_err(|e| format!("{label}: {e}"))?;
            self.wait_menu(&format!("{label}: 常駐アイコンのメニューが開くこと"), true)
        }

        /// メニューを開いたまま Fn を押す。録音が始まれば、待ちループがメニューの追跡から戻っている
        fn fn_while_menu_open(&mut self) -> Result<Duration, String> {
            let marker = self.set_marker("menu");
            self.open_menu("(5)")?;
            let titles: Vec<String> = status_menu(std::process::id(), &["titles"])?
                .lines()
                .map(str::to_string)
                .collect();
            if titles != ["設定…", "終了"] {
                return Err(format!("(5) メニューの項目が {titles:?} です"));
            }
            if !autoreleasepool(|_| frontmost_is_textedit()) {
                return Err("(5) メニューを開いたら TextEdit が前面でなくなりました".into());
            }
            core_e2e_macos::queue_fixture(self.sample_rate, self.samples.clone());
            let started = Instant::now();
            self.press_fn()?;
            self.wait_hud(
                "(5) メニューを開いたままの Fn の後の HUD",
                true,
                Duration::from_secs(5),
            )?;
            let hud = started.elapsed();
            self.wait_menu("(5) Fn でメニューが閉じること", false)?;
            self.press(KEYCODE_ESCAPE)?;
            self.wait_hud(
                "(5) Esc の後に HUD が消えること",
                false,
                Duration::from_secs(3),
            )?;
            let text = self.text()?;
            if text != self.expected {
                return Err(format!(
                    "(5) 本文が {text:?} になりました（期待 {:?}）",
                    self.expected
                ));
            }
            if !autoreleasepool(|_| holds_marker(&NSPasteboard::generalPasteboard(), &marker)) {
                return Err("(5) クリップボードが印から変わりました".into());
            }
            if !autoreleasepool(|_| frontmost_is_textedit()) {
                return Err("(5) メニューを閉じた後、TextEdit が前面ではありません".into());
            }
            if !self.completions().is_empty() {
                return Err("(5) Esc で取り消したのに整形の依頼が届きました".into());
            }
            Ok(hud)
        }

        /// 「設定…」を押し、自分を --settings で起動した子の窓が出るまでを測る。窓を確かめたら子を終わらせる
        fn settings_from_menu(&self) -> Result<Duration, String> {
            self.open_menu("(6)")?;
            let started = Instant::now();
            status_menu(std::process::id(), &["choose", "設定…"])?;
            let child = self.wait(
                "(6) 設定画面のプロセス",
                Duration::from_secs(10),
                || Ok(settings_child()),
            )?;
            self.wait("(6) 設定画面の窓", Duration::from_secs(15), || {
                Ok(on_screen(child, 0).then_some(()))
            })?;
            let elapsed = started.elapsed();
            unsafe { libc::kill(child as i32, libc::SIGTERM) };
            // 常駐アプリが子の終わりを待って片付けると、pid が消える
            self.wait("(6) 設定画面の終了", Duration::from_secs(5), || {
                Ok((unsafe { libc::kill(child as i32, 0) } != 0).then_some(()))
            })?;
            Ok(elapsed)
        }

        /// 「終了」を押してから、メインスレッドの openhinovoice::run が戻るまで
        fn quit_from_menu(&self) -> Result<Duration, String> {
            self.open_menu("(7)")?;
            let started = Instant::now();
            status_menu(std::process::id(), &["choose", "終了"])?;
            while !self.stopped.load(Ordering::SeqCst) {
                if started.elapsed() > QUIT_LIMIT {
                    return Err(format!(
                        "(7)「終了」を押して {} 秒たっても待ちループを抜けません",
                        QUIT_LIMIT.as_secs()
                    ));
                }
                std::thread::sleep(POLL);
            }
            Ok(started.elapsed())
        }

        fn set_marker(&self, label: &str) -> String {
            let marker = format!("OpenHinoVoice core e2e {} {label}", std::process::id());
            autoreleasepool(|_| {
                write_clipboard(&NSPasteboard::generalPasteboard(), &marker_items(&marker))
            });
            *self.last_marker.lock().unwrap() = Some(marker.clone());
            marker
        }

        fn completions(&self) -> Vec<String> {
            self.stub
                .take_requests()
                .into_iter()
                .filter(|request| request.path == "/v1/chat/completions")
                .map(|request| request.body)
                .filter(|body| !is_prewarm(body))
                .collect()
        }

        /// Tab を送り、TextEdit の本文の末尾に入るまで待つ。常駐アプリが前面もキー入力も奪っていないことを確かめる
        fn tab_reaches_textedit(&mut self, label: &str) -> Result<(), String> {
            if !autoreleasepool(|_| frontmost_is_textedit()) {
                return Err(format!(
                    "{label}: 前面のアプリが TextEdit ではなくなりました"
                ));
            }
            self.press(KEYCODE_TAB)?;
            let want = format!("{}\t", self.expected);
            self.wait(
                &format!("{label}: Tab が TextEdit に入ること"),
                Duration::from_secs(5),
                || Ok((self.text()? == want).then_some(())),
            )?;
            self.expected = want;
            Ok(())
        }

        /// Fn で録音を始め、keys を送り、paste が Some ならその文が本文の末尾に 1 回だけ入るまで、
        /// None なら HUD が消えるまで待つ。最後に、クリップボードが印に戻り、HUD が消えたことを確かめる
        fn cycle(&mut self, label: &str, keys: Keys, paste: Option<&str>) -> Result<Cycle, String> {
            let marker = self.set_marker(label);
            let stale = self.completions();
            if !stale.is_empty() {
                return Err(format!("{label}: 前の回の整形の依頼が残っています"));
            }
            if !autoreleasepool(|_| frontmost_is_textedit()) {
                return Err(format!(
                    "{label}: 前面のアプリが TextEdit ではなくなりました"
                ));
            }
            core_e2e_macos::queue_fixture(self.sample_rate, self.samples.clone());
            let started = Instant::now();
            self.press_fn()?;
            self.wait_hud(
                &format!("{label}: Fn の後の HUD"),
                true,
                Duration::from_secs(5),
            )?;
            let hud = started.elapsed();
            match keys {
                Keys::Enter => self.press(KEYCODE_RETURN)?,
                Keys::EnterEnter => {
                    self.press(KEYCODE_RETURN)?;
                    self.press(KEYCODE_RETURN)?;
                }
                Keys::Esc => self.press(KEYCODE_ESCAPE)?,
            }
            let sent = Instant::now();
            let pasted = match paste {
                Some(text) => {
                    let want = format!("{}{text}", self.expected);
                    let mut last = String::new();
                    let result = self.wait(
                        &format!("{label}: TextEdit の本文"),
                        Duration::from_secs(60),
                        || {
                            last = self.text()?;
                            Ok((last == want).then(|| sent.elapsed()))
                        },
                    );
                    let elapsed = result.map_err(|e| format!("{e}。本文: {last:?}"))?;
                    self.expected = want;
                    Some(elapsed)
                }
                None => {
                    self.wait_hud(
                        &format!("{label}: Esc の後に HUD が消えること"),
                        false,
                        Duration::from_secs(3),
                    )?;
                    None
                }
            };
            self.wait(
                &format!("{label}: 貼る前のクリップボードに戻ること"),
                Duration::from_secs(5),
                || {
                    Ok(autoreleasepool(|_| {
                        holds_marker(&NSPasteboard::generalPasteboard(), &marker)
                    })
                    .then_some(()))
                },
            )?;
            self.wait_hud(
                &format!("{label}: 終わった後の HUD が消えること"),
                false,
                Duration::from_secs(10),
            )?;
            let text = self.text()?;
            if text != self.expected {
                return Err(format!(
                    "{label}: 本文が {:?} になりました（期待 {:?}）。貼り付けが 2 回起きたか、キーが TextEdit に届きました",
                    text, self.expected
                ));
            }
            if !autoreleasepool(|_| holds_marker(&NSPasteboard::generalPasteboard(), &marker)) {
                return Err(format!(
                    "{label}: クリップボードが貼る前の印から変わりました"
                ));
            }
            let bodies = self.completions();
            let raw = bodies.first().map(|body| user_message(body)).transpose()?;
            Ok(Cycle {
                hud,
                pasted,
                completions: bodies.len(),
                raw,
            })
        }

        /// 1 つ目が動いている間に、本物の実行ファイルを同じ HOME で起動する
        fn second_instance(&self) -> Result<Duration, String> {
            let binary = resident_binary()?;
            let started = Instant::now();
            let mut child = Command::new(&binary)
                .env("HOME", &self.home)
                .env_remove("OHV_TEST_NAMESPACE")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("2 つ目を起動できません: {e}"))?;
            let finished = self.wait("2 つ目の終了", Duration::from_secs(5), || {
                child.try_wait().map_err(|e| e.to_string())
            });
            if finished.is_err() {
                let _ = child.kill();
            }
            let status = finished?;
            let elapsed = started.elapsed();
            let output = child.wait_with_output().map_err(|e| e.to_string())?;
            if !status.success() || !output.stderr.is_empty() || !output.stdout.is_empty() {
                return Err(format!(
                    "2 つ目が {status} で終わり、何かを出しました: {}",
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
            Ok(elapsed)
        }

        fn script(&mut self) -> Result<Report, String> {
            // 起動の知らせが出て消えたら、キーの横取りと待ちループが動いている
            self.wait_hud("起動の知らせ", true, Duration::from_secs(10))?;
            self.wait_hud("起動の知らせが消えること", false, Duration::from_secs(10))?;
            let second = self.second_instance()?;
            println!("ok: 2 つ目の起動は {} ms で終わった", second.as_millis());
            self.tab_reaches_textedit("起動の後")?;
            println!("ok: 起動の後も TextEdit が前面のままで、キー入力が TextEdit に届いた");

            let formatted = self.cycle("format", Keys::Enter, Some(FORMATTED))?;
            let raw = match (formatted.completions, formatted.raw) {
                // 貼る前に用語辞書の置き換えを通すのは、整形を通さない原文でも同じ
                (1, Some(raw)) if !raw.is_empty() && raw != FORMATTED => {
                    lexicon::replace_explicit(&raw, &config::load()?.terms)
                }
                (count, raw) => {
                    return Err(format!(
                    "(1) 整形の依頼が 1 回だけ原文つきで届いていません（{count} 回、原文 {raw:?}）"
                ))
                }
            };
            println!("ok: (1) Fn、Enter で整形後の文が 1 回だけ貼られ、クリップボードが戻った（原文 {raw:?}）");

            let mut huds = vec![formatted.hud];
            let mut pastes = Vec::new();
            for run in 0..RAW_RUNS {
                let cycle = self.cycle(&format!("raw{run}"), Keys::EnterEnter, Some(&raw))?;
                if cycle.completions != 0 {
                    return Err(format!(
                        "(2) 生貼りなのに整形の依頼が {} 回届きました",
                        cycle.completions
                    ));
                }
                huds.push(cycle.hud);
                pastes.extend(cycle.pasted);
            }
            println!(
                "ok: (2) Fn、Enter、Enter で原文が貼られ、クリップボードが戻った（{RAW_RUNS} 回）"
            );

            let cancelled = self.cycle("esc", Keys::Esc, None)?;
            if cancelled.completions != 0 {
                return Err("(3) Esc で取り消したのに整形の依頼が届きました".into());
            }
            huds.push(cancelled.hud);
            println!("ok: (3) Fn、Esc で何も貼られず HUD が消え、クリップボードが戻った");
            println!("ok: (4) どの回も、貼る前のクリップボードに戻った");
            self.tab_reaches_textedit("録音の後")?;
            println!(
                "ok: 録音を繰り返した後も TextEdit が前面のままで、キー入力が TextEdit に届いた"
            );

            let menu_hud = self.fn_while_menu_open()?;
            println!(
                "ok: (5) メニューを開いたままの Fn で {} ms で HUD が出てメニューが閉じ、TextEdit は前面のままだった",
                menu_hud.as_millis()
            );

            let before = cpu_seconds()?;
            std::thread::sleep(IDLE_SPAN);
            let idle_cpu = cpu_seconds()? - before;

            // 設定画面が前面になり TextEdit が後ろに回るので、TextEdit を使う確かめの後に置く
            let settings = self.settings_from_menu()?;
            println!(
                "ok: (6)「設定…」から {} ms で設定画面の窓が出た",
                settings.as_millis()
            );
            let quit = self.quit_from_menu()?;
            println!(
                "ok: (7)「終了」から {} ms で待ちループを抜けた",
                quit.as_millis()
            );
            Ok(Report {
                huds,
                pastes,
                idle_cpu,
            })
        }
    }

    struct Report {
        huds: Vec<Duration>,
        pastes: Vec<Duration>,
        idle_cpu: f64,
    }

    /// 本家の format::prewarm が、ローカルの接続先に録音の開始時に送る、モデルを読み込ませるだけの依頼か
    fn is_prewarm(body: &str) -> bool {
        serde_json::from_str::<serde_json::Value>(body).is_ok_and(|body| {
            body["max_tokens"] == 1
                && body["messages"] == serde_json::json!([{ "role": "user", "content": "hi" }])
        })
    }

    fn user_message(body: &str) -> Result<String, String> {
        let body: serde_json::Value =
            serde_json::from_str(body).map_err(|e| format!("整形の依頼を読めません: {e}"))?;
        body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["role"] == "user")
            .filter_map(|m| m["content"].as_str())
            .last()
            .map(str::to_string)
            .ok_or_else(|| format!("整形の依頼に原文がありません: {body}"))
    }

    fn resident_binary() -> Result<PathBuf, String> {
        std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("openhinovoice")))
            .filter(|path| path.is_file())
            .ok_or_else(|| {
                "openhinovoice の実行ファイルが例と同じ場所にありません。make e2e で作ってください"
                    .into()
            })
    }

    /// 常駐アイコンのメニューを、別のプロセス（mac_status_menu）から操作する。自分のプロセスのメニューを
    /// アクセシビリティ API で押すと、AppKit のメニューの処理がこの操作のスレッドで走り、メインスレッドの外で落ちる
    fn status_menu(pid: u32, args: &[&str]) -> Result<String, String> {
        let helper = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join("mac_status_menu")))
            .filter(|path| path.is_file())
            .ok_or("mac_status_menu が例と同じ場所にありません。make e2e で作ってください")?;
        let output = Command::new(helper)
            .arg(pid.to_string())
            .args(args)
            .output()
            .map_err(|e| format!("mac_status_menu を起動できません: {e}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// 「設定…」で起動した子（この例を --settings で起動したもの）の pid
    fn settings_child() -> Option<u32> {
        let output = Command::new("/usr/bin/pgrep")
            .args([
                "-P",
                &std::process::id().to_string(),
                "-f",
                "--",
                "--settings",
            ])
            .output()
            .ok()?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()?
            .trim()
            .parse()
            .ok()
    }

    /// 終了した常駐アプリと同じ HOME で本物の実行ファイルを起動し、起動の知らせが出たら、その常駐アイコンの「終了」を押す。
    /// 起動の知らせが出れば、二重起動を防ぐロックが外れていた。「終了」からプロセスが終わるまでを返す
    fn restart_and_quit(home: &Path) -> Result<Duration, String> {
        let mut child = Command::new(resident_binary()?)
            .env("HOME", home)
            .env_remove("OHV_TEST_NAMESPACE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("(8) 起動し直せません: {e}"))?;
        let pid = child.id();
        let result = (|| {
            let until_exit = |label: &str, timeout: Duration, check: &dyn Fn() -> bool| {
                let deadline = Instant::now() + timeout;
                while !check() {
                    if child_exited(pid) {
                        return Err(format!("(8) {label} を待つ間にプロセスが終わりました"));
                    }
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "(8) {label} が {} 秒たっても来ません",
                            timeout.as_secs()
                        ));
                    }
                    std::thread::sleep(POLL);
                }
                Ok(())
            };
            until_exit(
                "起動の知らせ（ロックが外れていなければ、すぐ終わる）",
                Duration::from_secs(10),
                &|| on_screen(pid, NSStatusWindowLevel),
            )?;
            status_menu(pid, &["open"]).map_err(|e| format!("(8) {e}"))?;
            until_exit(
                "常駐アイコンのメニュー",
                Duration::from_secs(5),
                &|| on_screen(pid, MENU_LAYER),
            )?;
            let started = Instant::now();
            status_menu(pid, &["choose", "終了"]).map_err(|e| format!("(8) {e}"))?;
            while !child_exited(pid) {
                if started.elapsed() > QUIT_LIMIT {
                    return Err(format!(
                        "(8)「終了」を押して {} 秒たってもプロセスが終わりません",
                        QUIT_LIMIT.as_secs()
                    ));
                }
                std::thread::sleep(POLL);
            }
            Ok(started.elapsed())
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        let elapsed = result?;
        if !status.success() {
            return Err(format!(
                "(8) 起動し直したプロセスが {status} で終わりました"
            ));
        }
        Ok(elapsed)
    }

    /// 子が終わったか。終わった子は wait するまで pid が残るので、待たずに状態だけ見る
    fn child_exited(pid: u32) -> bool {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        unsafe { libc::waitid(libc::P_PID, pid, &mut info, flags) == 0 && info.si_pid() != 0 }
    }

    /// このプロセスの HUD の窓（NSPanel）が画面に出ているか
    fn hud_on_screen() -> bool {
        on_screen(std::process::id(), NSStatusWindowLevel)
    }

    /// pid の、layer の階層の窓が画面に出ているか。窓の名前は読まないので画面収録の権限は要らない
    fn on_screen(pid: u32, layer: isize) -> bool {
        autoreleasepool(|_| {
            let Some(list) = CGWindowListCopyWindowInfo(CGWindowListOption::OptionOnScreenOnly, 0)
            else {
                return false;
            };
            let windows: &NSArray<NSDictionary<NSString, AnyObject>> =
                unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast() };
            let key = |key: &'static CFString| -> &'static NSString {
                unsafe { &*(key as *const CFString).cast() }
            };
            let number = |dict: &NSDictionary<NSString, AnyObject>, name: &NSString| {
                dict.objectForKey(name)
                    .and_then(|value| value.downcast::<NSNumber>().ok())
                    .map(|value| value.integerValue())
            };
            windows.iter().any(|window| {
                number(&window, key(unsafe { kCGWindowOwnerPID })) == Some(pid as isize)
                    && number(&window, key(unsafe { kCGWindowLayer })) == Some(layer)
            })
        })
    }

    fn cpu_seconds() -> Result<f64, String> {
        let output = Command::new("/bin/ps")
            .args(["-o", "cputime=", "-p", &std::process::id().to_string()])
            .output()
            .map_err(|e| format!("ps を起動できません: {e}"))?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        text.split(':')
            .try_fold(0.0, |total, part| {
                part.parse::<f64>().map(|value| total * 60.0 + value)
            })
            .map_err(|_| format!("ps の CPU 時間を読めません: {text:?}"))
    }

    fn percentile(sorted: &[Duration], p: f64) -> Duration {
        let index = ((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len()) - 1;
        sorted[index]
    }

    fn summary(label: &str, values: &mut [Duration]) -> Duration {
        values.sort();
        let p95 = percentile(values, 0.95);
        println!(
            "{label}: {} 回、p50 {} ms、p95 {} ms、最大 {} ms",
            values.len(),
            percentile(values, 0.5).as_millis(),
            p95.as_millis(),
            values.last().map_or(0, |d| d.as_millis())
        );
        p95
    }

    /// `speech models --json` から、取ってあるモデルのファイルの場所を返す。HOME を変えても同じモデルを読ませるため
    fn fetched_model_file(speech: &str, model: &str) -> String {
        let output = Command::new(speech)
            .args(["models", "--json"])
            .output()
            .unwrap_or_else(|e| fail(format!("speech models を実行できません: {e}")));
        let catalog: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|e| fail(format!("speech models --json を読めません: {e}")));
        let (name, kind) = model.split_once(':').unwrap_or((model, ""));
        catalog["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["name"] == name)
            .flat_map(|m| m["files"].as_array().into_iter().flatten())
            .find(|f| f["type"] == kind && f["fetched"] == true)
            .and_then(|f| f["path"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| {
                fail(format!(
                    "認識モデル {model} がありません。`{speech} pull {model}` で取ってください"
                ))
            })
    }

    fn read_fixture(path: &str) -> (u32, Vec<f32>) {
        let bytes = std::fs::read(path).unwrap_or_else(|e| {
            fail(format!(
                "{path} を読めません（{e}）。scripts/mac/make-fixture-wav.sh で作ってください"
            ))
        });
        let wav = asr::parse_wav(&bytes).unwrap_or_else(|e| fail(e));
        let samples = wav
            .pcm_le
            .chunks_exact(2)
            .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0)
            .collect();
        (wav.sample_rate, samples)
    }

    /// 整形の接続先を偽のサーバーに向け、利用者の鍵や履歴に触れる機能を切った設定。それ以外は既定のまま
    fn write_config(speech: &str, model: &str, base_url: &str) {
        let path = config::config_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap_or_else(|e| fail(e));
        let value = |s: &str| toml::Value::from(s).to_string();
        std::fs::write(
            &path,
            format!(
                "speech_exe = {}\nmodel = {}\nrecovery_history = false\nstartup_sound = true\nkeep_worker_minutes = 1\n\n\
                 [format]\nprovider = \"local\"\nbase_url = {}\nmodel = \"format-stub\"\nsave_history = false\nusage_log = false\n",
                value(speech),
                value(model),
                value(base_url),
            ),
        )
        .unwrap_or_else(|e| fail(e));
    }

    /// 空の標準テキストの書類を TextEdit で開き、前面にする。開いた TextEdit の PID を返す
    fn open_textedit(app: &NSApplication, home: &Path, document: &Path) -> Result<u32, String> {
        osascript(
            &format!(
                "tell application id \"{TEXTEDIT}\"\nactivate\nopen POSIX file {}\nend tell",
                applescript_string(document)
            ),
            home,
        )?;
        let pid = support::pump_until(app, Instant::now() + Duration::from_secs(10), |_| {
            frontmost_is_textedit()
        })
        .then(textedit_pid)
        .flatten()
        .ok_or("TextEdit が前面になりません")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match ax::focused_text(pid) {
                Ok(text) if text.is_empty() => return Ok(pid),
                Ok(text) => return Err(format!("開いた書類が空ではありません: {text:?}")),
                Err(e) if Instant::now() >= deadline => {
                    return Err(format!("TextEdit の本文を読めません: {e}"))
                }
                Err(_) => {
                    support::pump_until(app, Instant::now() + Duration::from_millis(20), |e| {
                        e.is_some()
                    });
                }
            }
        }
    }

    pub fn run() {
        // 常駐アイコンの「設定…」は自分の実行ファイルを --settings で起動する。ここではこの例が常駐アプリなので、設定画面として動く
        if std::env::args().any(|arg| arg == "--settings") {
            openhinovoice::run();
            return;
        }
        let mtm =
            MainThreadMarker::new().unwrap_or_else(|| fail("メインスレッドで実行してください"));
        let wav_path = std::env::args().nth(1).unwrap_or_else(|| {
            fail("録音の代わりに渡す WAV を引数に渡してください。make e2e で流せます")
        });
        clipboard::recover_stale();
        support::require_event_permissions();
        support::refuse_unless_unlocked();
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let (sample_rate, samples) = read_fixture(&wav_path);
        // HOME を空のフォルダに向ける前に、利用者の HOME から speech.cpp とモデルの場所を取る
        let speech = config::find_speech_exe();
        if !Path::new(&speech).is_file() {
            fail(format!(
                "speech.cpp がありません（{speech}）。docs/mac-port.md の 3 章の手順で入れてください"
            ));
        }
        let model = fetched_model_file(&speech, &config::parse("").unwrap().model);
        let user_home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| fail("HOME がありません"));

        let pasteboard = NSPasteboard::generalPasteboard();
        let original = save_clipboard(&pasteboard).unwrap_or_else(|e| {
            fail(format!(
                "元のクリップボードを全部は写せないため、触らずに終了します: {e}"
            ))
        });
        let dir =
            std::env::temp_dir().join(format!("openhinovoice-core-probe-{}", std::process::id()));
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap_or_else(|e| fail(e));
        let document = dir.join("core.txt");
        std::fs::write(&document, b"").unwrap_or_else(|e| fail(e));
        let launched_textedit = textedit_pid().is_none();

        let stub = FormatStub::start(FORMATTED);
        std::env::set_var("HOME", &home);
        write_config(&speech, &model, &stub.base_url);

        let stopped = Arc::new(AtomicBool::new(false));
        let last_marker = Arc::new(std::sync::Mutex::new(None));
        let result = open_textedit(&app, &user_home, &document).and_then(|textedit| {
            let driver_stopped = Arc::clone(&stopped);
            let driver_marker = Arc::clone(&last_marker);
            let driver_home = home.clone();
            let driver = std::thread::spawn(move || {
                let source = CGEventSource::new(CGEventSourceStateID::Private)
                    .ok_or("イベントの送り元を作れません")?;
                let mut driver = Driver {
                    source,
                    stub,
                    textedit,
                    expected: String::new(),
                    sample_rate,
                    samples,
                    home: driver_home,
                    stopped: driver_stopped,
                    last_marker: driver_marker,
                };
                let report = driver.script();
                overlay::EXIT_REQUESTED.store(true, Ordering::SeqCst);
                hook::wake_resident();
                report
            });
            openhinovoice::run();
            stopped.store(true, Ordering::SeqCst);
            driver
                .join()
                .unwrap_or_else(|_| Err("操作のスレッドが落ちました".into()))
        });

        let document_arg = applescript_string(&document);
        if let Err(error) = osascript(
            &format!(
                "tell application id \"{TEXTEDIT}\" to close (every document whose path is {document_arg}) saving no"
            ),
            &user_home,
        ) {
            eprintln!("TextEdit の書類を閉じられません: {error}");
        }
        if launched_textedit {
            for running in NSRunningApplication::runningApplicationsWithBundleIdentifier(
                &NSString::from_str(TEXTEDIT),
            ) {
                running.terminate();
            }
        }
        let marker = last_marker.lock().unwrap().clone();
        match marker {
            Some(marker) if holds_marker(&pasteboard, &marker) => {
                original.restore(&pasteboard);
            }
            Some(_) => {
                original.forget();
                eprintln!(
                    "実行中にクリップボードが別にコピーされたため、元のクリップボードには戻さず、新しい内容を残します"
                );
            }
            None => original.forget(),
        }
        let restart = result.as_ref().ok().map(|_| restart_and_quit(&home));
        let _ = std::fs::remove_dir_all(&dir);

        let mut report = result.unwrap_or_else(|e| fail(e));
        match restart {
            Some(Ok(quit)) => println!(
                "ok: (8) 同じ HOME で起動し直せ、その「終了」から {} ms でプロセスが終わった",
                quit.as_millis()
            ),
            Some(Err(e)) => fail(e),
            None => {}
        }
        let hud_p95 = summary("hud: Fn から HUD の窓が見えるまで", &mut report.huds);
        let paste_p95 = summary(
            "paste: Enter から TextEdit に原文が入るまで",
            &mut report.pastes,
        );
        println!(
            "idle: 待機 {} 秒の CPU 時間 {:.2} 秒（HUD は隠れ、認識の worker は残してある）",
            IDLE_SPAN.as_secs(),
            report.idle_cpu
        );
        let mut failures = Vec::new();
        if hud_p95 > HUD_P95_LIMIT {
            failures.push(format!(
                "HUD までの p95 が {} ms を超えた",
                HUD_P95_LIMIT.as_millis()
            ));
        }
        if paste_p95 > PASTE_P95_LIMIT {
            failures.push(format!(
                "貼り付けまでの p95 が {} 秒を超えた",
                PASTE_P95_LIMIT.as_secs()
            ));
        }
        if report.idle_cpu > IDLE_CPU_LIMIT {
            failures.push(format!("待機中の CPU 時間が {IDLE_CPU_LIMIT} 秒を超えた"));
        }
        if !failures.is_empty() {
            fail(failures.join("、"));
        }
        println!("mac_core_probe: すべて通りました");
    }
}

//! HUD の窓（src/overlay_macos.rs）を、TextEdit を前面にした画面で確かめる。`make e2e` から実行する。
//! 9 つの状態をライトとダークで順に出し、窓が描いた画素と同じ大きさで CGWindowList に見えること、
//! 前面のアプリが TextEdit のままで、キー入力と HUD の上のクリックが TextEdit に届くこと、hide の後に消えることを確かめる。
//! 最後に録音中の状態で 600 フレームの転送時間を、隠した後の 60 秒で CPU 時間を測る。
//! 合成したキー入力とクリックには印を付け、カーソルの位置はクリックのたびに戻す。
//! アクセシビリティの権限がなければ合成の入力は送らず、窓と性能だけを確かめてから BLOCKED で終わる。
//!   cargo run --example mac_hud_probe [-- --screenshots <dir>]

#[cfg(target_os = "macos")]
#[path = "mac_probe_support/clipboard.rs"]
#[allow(dead_code)]
mod clipboard;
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
    use super::support::{self, blocked, fail};
    use super::textedit::{
        applescript_string, frontmost_is_textedit, osascript, textedit_pid, TEXTEDIT,
    };
    use objc2::runtime::AnyObject;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSAppearance, NSAppearanceName, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSApplication, NSRunningApplication, NSScreen, NSStatusWindowLevel,
    };
    use objc2_core_foundation::{CFRetained, CFString, CGPoint};
    use objc2_core_graphics::{
        kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerPID,
        CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID,
        CGEventTapLocation, CGEventType, CGMouseButton, CGWarpMouseCursorPosition,
        CGWindowListCopyWindowInfo, CGWindowListOption,
    };
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
    use openhinovoice::feedback::{FeedbackMotion, HudStyle};
    use openhinovoice::overlay::{self, Mode, Presented, Tone};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, Instant};

    const PROBE_TAG: i64 = 0x4F48_5650;
    const KEYCODE_TAB: u16 = 48;
    const KEYCODE_DOWN_ARROW: u16 = 125;
    /// 本家の待ちループと同じ間隔。表示中は 10 ms、何も出ていなければ 1 秒ごとに起きる
    const ANIMATING_WAIT: Duration = Duration::from_millis(10);
    const IDLE_WAIT: Duration = Duration::from_secs(1);
    /// TextEdit の状態は NSEvent では知らされないので、この間隔で読み直す
    const POLL: Duration = Duration::from_millis(20);
    const MEASURED_FRAMES: usize = 600;
    const TRANSFER_P95_LIMIT: Duration = Duration::from_millis(4);
    const HIDDEN_SPAN: Duration = Duration::from_secs(60);
    const HIDDEN_CPU_LIMIT: f64 = 0.1;
    /// 本文の 1 行目は HUD の下まで届く長さにし、最終行は Tab が末尾に入っていないことの目印にする
    const LAST_LINE: &str = "END";

    fn states(started: Instant) -> Vec<(&'static str, Mode)> {
        vec![
            (
                "recording",
                Mode::Recording {
                    started,
                    preparing: false,
                },
            ),
            (
                "preparing",
                Mode::Recording {
                    started,
                    preparing: true,
                },
            ),
            ("recognizing", Mode::Recognizing { preparing: false }),
            (
                "formatting",
                Mode::Busy {
                    label: "整形中".into(),
                    hint: Some("Enter で原文を入力".into()),
                },
            ),
            (
                "success",
                Mode::Notice {
                    tone: Tone::Success,
                    text: "入力しました".into(),
                },
            ),
            (
                "warning",
                Mode::Notice {
                    tone: Tone::Warn,
                    text: "原文で入力しました".into(),
                },
            ),
            (
                "error",
                Mode::Notice {
                    tone: Tone::Error,
                    text: "入力できません。トレイからテキストを回収できます".into(),
                },
            ),
            (
                "cancel",
                Mode::Notice {
                    tone: Tone::Info,
                    text: "取り消しました".into(),
                },
            ),
            (
                "startup",
                Mode::Notice {
                    tone: Tone::Startup,
                    text: "OpenHinoVoiceを起動しました".into(),
                },
            ),
        ]
    }

    /// 左上が原点のポイント
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Bounds {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    impl Bounds {
        fn contains(&self, point: CGPoint) -> bool {
            point.x >= self.x
                && point.x < self.x + self.w
                && point.y >= self.y
                && point.y < self.y + self.h
        }
    }

    struct WindowInfo {
        number: i64,
        pid: i64,
        layer: i64,
        alpha: f64,
        bounds: Bounds,
    }

    /// 窓の名前は読まないので画面収録の権限は要らない
    fn on_screen_windows() -> Vec<WindowInfo> {
        let Some(list) = CGWindowListCopyWindowInfo(
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
            0,
        ) else {
            return Vec::new();
        };
        let windows: &NSArray<NSDictionary<NSString, AnyObject>> =
            unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast() };
        let key = |key: &'static CFString| -> &'static NSString {
            unsafe { &*(key as *const CFString).cast() }
        };
        let number = |dict: &NSDictionary<NSString, AnyObject>, name: &NSString| {
            dict.objectForKey(name)
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .map(|value| value.doubleValue())
        };
        windows
            .iter()
            .filter_map(|window| {
                let bounds = window
                    .objectForKey(key(unsafe { kCGWindowBounds }))?
                    .downcast::<NSDictionary>()
                    .ok()?;
                let bounds: &NSDictionary<NSString, AnyObject> =
                    unsafe { &*objc2::rc::Retained::as_ptr(&bounds).cast() };
                let field = |name: &str| number(bounds, &NSString::from_str(name));
                Some(WindowInfo {
                    number: number(&window, key(unsafe { kCGWindowNumber }))? as i64,
                    pid: number(&window, key(unsafe { kCGWindowOwnerPID }))? as i64,
                    layer: number(&window, key(unsafe { kCGWindowLayer }))? as i64,
                    alpha: number(&window, key(unsafe { kCGWindowAlpha })).unwrap_or(1.0),
                    bounds: Bounds {
                        x: field("X")?,
                        y: field("Y")?,
                        w: field("Width")?,
                        h: field("Height")?,
                    },
                })
            })
            .collect()
    }

    fn textedit_window() -> Option<Bounds> {
        let pid = i64::from(textedit_pid()?);
        on_screen_windows()
            .into_iter()
            .find(|window| window.pid == pid && window.layer == 0)
            .map(|window| window.bounds)
    }

    /// 本家の待ちループと同じく、tick してから、表示中なら 10 ms、そうでなければ 1 秒か期限まで待つ
    fn run_hud_until(
        app: &NSApplication,
        deadline: Instant,
        mut done: impl FnMut() -> bool,
    ) -> bool {
        loop {
            overlay::tick();
            if done() {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let wait = if overlay::needs_animation() {
                ANIMATING_WAIT
            } else {
                IDLE_WAIT
            };
            support::pump_until(app, (now + wait).min(deadline), |event| event.is_some());
        }
    }

    fn wait_for(app: &NSApplication, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if done() {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            support::pump_until(app, (now + POLL).min(deadline), |event| event.is_some());
        }
    }

    fn set_appearance(app: &NSApplication, name: Option<&NSAppearanceName>) {
        let appearance = name.and_then(NSAppearance::appearanceNamed);
        app.setAppearance(appearance.as_deref());
    }

    struct Input {
        source: CFRetained<CGEventSource>,
    }

    impl Input {
        fn post(&self, event: &CGEvent) {
            CGEvent::set_integer_value_field(
                Some(event),
                CGEventField::EventSourceUserData,
                PROBE_TAG,
            );
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
        }

        fn key(&self, keycode: u16, flags: CGEventFlags) -> Result<(), String> {
            for down in [true, false] {
                let event = CGEvent::new_keyboard_event(Some(&self.source), keycode, down)
                    .ok_or("合成のキー入力を作れません")?;
                CGEvent::set_flags(Some(&event), flags);
                self.post(&event);
            }
            Ok(())
        }

        /// クリックした後、カーソルを元の位置に戻す
        fn click(&self, point: CGPoint) -> Result<(), String> {
            let saved = CGEvent::new(None)
                .map(|event| CGEvent::location(Some(&event)))
                .ok_or("カーソルの位置を読めません")?;
            for kind in [CGEventType::LeftMouseDown, CGEventType::LeftMouseUp] {
                let event =
                    CGEvent::new_mouse_event(Some(&self.source), kind, point, CGMouseButton::Left)
                        .ok_or("合成のクリックを作れません")?;
                self.post(&event);
            }
            CGWarpMouseCursorPosition(saved);
            Ok(())
        }
    }

    struct Session {
        home: PathBuf,
        dir: PathBuf,
        document: PathBuf,
        launched_textedit: bool,
        /// AppleScript で TextEdit を操作するのは、合成の入力も送れるときだけにする
        input: Option<Input>,
        screenshots: Option<PathBuf>,
    }

    impl Session {
        fn document_text(&self) -> Result<String, String> {
            osascript(
                &format!(
                    "tell application id \"{TEXTEDIT}\" to get text of (first document whose path is {})",
                    applescript_string(&self.document)
                ),
                &self.home,
            )
        }

        fn cleanup(&self) {
            if self.input.is_some() {
                let document = applescript_string(&self.document);
                if let Err(error) = osascript(
                    &format!(
                        "tell application id \"{TEXTEDIT}\" to close (every document whose path is {document}) saving no"
                    ),
                    &self.home,
                ) {
                    eprintln!("TextEdit の書類を閉じられません: {error}");
                }
            }
            if self.launched_textedit {
                for app in NSRunningApplication::runningApplicationsWithBundleIdentifier(
                    &NSString::from_str(TEXTEDIT),
                ) {
                    app.terminate();
                }
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn open_textedit(app: &NSApplication, session: &Session) -> Result<(), String> {
        let status = Command::new("/usr/bin/open")
            .args(["-b", TEXTEDIT])
            .arg(&session.document)
            .status()
            .map_err(|e| format!("open を起動できません: {e}"))?;
        if !status.success() {
            return Err(format!("TextEdit で書類を開けません: {status}"));
        }
        let front = wait_for(app, Duration::from_secs(10), || {
            frontmost_is_textedit() && textedit_window().is_some()
        });
        if !front {
            return Err("TextEdit の書類が前面に出ません".into());
        }
        if session.input.is_none() {
            return Ok(());
        }
        // 主画面の作業領域の上端の中央に置き、HUD が本文の上に重なるようにする
        let mtm = MainThreadMarker::from(app);
        let primary = NSScreen::screens(mtm)
            .firstObject()
            .ok_or("画面がありません")?;
        let (frame, visible) = (primary.frame(), primary.visibleFrame());
        let top = frame.size.height - (visible.origin.y + visible.size.height);
        let center = visible.origin.x + visible.size.width / 2.0;
        let target = Bounds {
            x: (center - 400.0).round(),
            y: top.round(),
            w: 800.0,
            h: 400.0,
        };
        osascript(
            &format!(
                "tell application id \"{TEXTEDIT}\" to set bounds of front window to {{{}, {}, {}, {}}}",
                target.x,
                target.y,
                target.x + target.w,
                target.y + target.h
            ),
            &session.home,
        )?;
        let placed = wait_for(app, Duration::from_secs(5), || {
            textedit_window() == Some(target)
        });
        if !placed {
            return Err(format!(
                "TextEdit の窓が {target:?} に動きません（{:?}）",
                textedit_window()
            ));
        }
        Ok(())
    }

    fn check_window(app: &NSApplication, presented: &Presented) -> Result<Bounds, String> {
        let window = on_screen_windows()
            .into_iter()
            .find(|window| window.number == presented.window_number as i64)
            .ok_or("HUD の窓が CGWindowList に見えません")?;
        let scale = f64::from(presented.scale);
        let size = (
            (window.bounds.w * scale).round() as i32,
            (window.bounds.h * scale).round() as i32,
        );
        if size != (presented.width_px, presented.height_px) {
            return Err(format!(
                "窓の大きさ {size:?} が描いた画素 {:?} と違います",
                (presented.width_px, presented.height_px)
            ));
        }
        if window.pid != i64::from(std::process::id()) || window.alpha <= 0.0 {
            return Err(format!(
                "HUD の窓の持ち主 {} か不透明度 {} が違います",
                window.pid, window.alpha
            ));
        }
        if window.layer != NSStatusWindowLevel as i64 {
            return Err(format!("HUD の窓の層 {} が違います", window.layer));
        }
        if !frontmost_is_textedit() || app.isActive() {
            return Err("HUD を出したら前面のアプリが TextEdit でなくなりました".into());
        }
        Ok(window.bounds)
    }

    /// 書類の末尾へ移ってから HUD の上をクリックし、Tab を打つ。
    /// クリックが TextEdit に届けば Tab は末尾でなくクリックした行に入り、キー入力が届けば Tab が 1 つ増える
    fn click_and_type(
        app: &NSApplication,
        session: &Session,
        input: &Input,
        hud: Bounds,
        tabs_before: usize,
    ) -> Result<(), String> {
        let point = CGPoint::new(hud.x + hud.w / 2.0, hud.y + hud.h * 0.7);
        let textedit = textedit_window().ok_or("TextEdit の窓が見えません")?;
        if !textedit.contains(point) {
            return Err(format!(
                "HUD の上の点 {point:?} の下に TextEdit の窓 {textedit:?} がありません"
            ));
        }
        input.key(KEYCODE_DOWN_ARROW, CGEventFlags::MaskCommand)?;
        input.click(point)?;
        input.key(KEYCODE_TAB, CGEventFlags(0))?;
        let mut text = String::new();
        let mut error = None;
        let typed = wait_for(app, Duration::from_secs(5), || {
            match session.document_text() {
                Ok(current) => text = current,
                Err(e) => error = Some(e),
            }
            text.matches('\t').count() > tabs_before
        });
        if let Some(error) = error.filter(|_| !typed) {
            return Err(error);
        }
        if !typed {
            return Err("Tab が TextEdit の書類に入りません".into());
        }
        if text.matches('\t').count() != tabs_before + 1 {
            return Err(format!("Tab の数が違います: {text:?}"));
        }
        if !text.ends_with(LAST_LINE) {
            return Err(
                "Tab が書類の末尾に入りました。クリックが TextEdit に届いていません".into(),
            );
        }
        if !frontmost_is_textedit() || app.isActive() {
            return Err("クリックの後、前面のアプリが TextEdit でなくなりました".into());
        }
        Ok(())
    }

    fn screenshot(directory: &Path, name: &str, window_number: isize) -> Result<(), String> {
        let path = directory.join(format!("{name}.png"));
        let status = Command::new("/usr/sbin/screencapture")
            .args(["-x", "-o", &format!("-l{window_number}")])
            .arg(&path)
            .status()
            .map_err(|e| format!("screencapture を起動できません: {e}"))?;
        if !status.success() || !path.exists() {
            return Err(format!(
                "screencapture が {name} を撮れません（{status}）。画面収録の権限を確かめてください"
            ));
        }
        Ok(())
    }

    fn screenshot_region(directory: &Path, name: &str, hud: Bounds) -> Result<(), String> {
        let path = directory.join(format!("{name}.png"));
        let margin = 40.0;
        let region = format!(
            "-R{},{},{},{}",
            hud.x - margin,
            hud.y,
            hud.w + margin * 2.0,
            hud.h + margin
        );
        let status = Command::new("/usr/sbin/screencapture")
            .args(["-x", &region])
            .arg(&path)
            .status()
            .map_err(|e| format!("screencapture を起動できません: {e}"))?;
        if !status.success() || !path.exists() {
            return Err(format!("screencapture が {name} を撮れません（{status}）"));
        }
        Ok(())
    }

    fn show_states(app: &NSApplication, session: &Session) -> Result<(), String> {
        let rounds: [(&str, &NSAppearanceName); 2] = unsafe {
            [
                ("light", NSAppearanceNameAqua),
                ("dark", NSAppearanceNameDarkAqua),
            ]
        };
        let mut tabs = 0;
        for (appearance, name) in rounds {
            set_appearance(app, Some(name));
            for (index, (state, mode)) in states(Instant::now()).into_iter().enumerate() {
                let label = format!("{appearance}-{}-{state}", index + 1);
                let before = overlay::presented().map_or(0, |p| p.frames);
                overlay::show(mode);
                let settled = run_hud_until(app, Instant::now() + Duration::from_secs(3), || {
                    overlay::presented().is_some_and(|p| p.frames > before && p.opacity >= 1.0)
                });
                let presented = overlay::presented()
                    .filter(|_| settled)
                    .ok_or_else(|| format!("{label}: HUD が出きりません"))?;
                let hud = check_window(app, &presented).map_err(|e| format!("{label}: {e}"))?;
                if let Some(input) = &session.input {
                    click_and_type(app, session, input, hud, tabs)
                        .map_err(|e| format!("{label}: {e}"))?;
                    tabs += 1;
                }
                if let Some(directory) = &session.screenshots {
                    screenshot(directory, &label, presented.window_number)?;
                    if index == 0 {
                        screenshot_region(directory, &format!("{appearance}-over-textedit"), hud)?;
                    }
                }
                println!(
                    "ok: {label} {}x{} px（{}x{} pt）",
                    presented.width_px, presented.height_px, hud.w, hud.h
                );
            }
            let window_number = overlay::presented().map_or(0, |p| p.window_number) as i64;
            overlay::hide();
            if !run_hud_until(app, Instant::now() + Duration::from_secs(2), || {
                !overlay::is_visible()
            }) {
                return Err(format!("{appearance}: hide の後も HUD が消えません"));
            }
            // orderOut の後、窓が CGWindowList から消えるのは少し遅れる
            if !wait_for(app, Duration::from_secs(2), || {
                !on_screen_windows()
                    .iter()
                    .any(|window| window.number == window_number)
            }) {
                return Err(format!(
                    "{appearance}: hide の後も HUD の窓が CGWindowList に残っています"
                ));
            }
            println!("ok: {appearance}: hide の後に窓が見えなくなった");
        }
        set_appearance(app, None);
        Ok(())
    }

    fn percentile(sorted: &[Duration], p: f64) -> Duration {
        let index = ((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len()) - 1;
        sorted[index]
    }

    /// 録音中の HUD を、声の大きさを変えながら 600 フレーム出し、1 フレームごとの転送の時間を集める
    fn measure_transfer(app: &NSApplication) -> Result<(), String> {
        overlay::show(Mode::Recording {
            started: Instant::now(),
            preparing: false,
        });
        let mut transfers = Vec::with_capacity(MEASURED_FRAMES);
        let mut last = overlay::presented().map_or(0, |p| p.frames);
        let mut size = (0, 0);
        let started = Instant::now();
        let deadline = started + Duration::from_secs(60);
        let mut phase = 0.0f32;
        while transfers.len() < MEASURED_FRAMES {
            if Instant::now() >= deadline {
                return Err(format!("60 秒で {} フレームしか出ません", transfers.len()));
            }
            phase += 0.3;
            let amplitude = 0.02 + 0.2 * phase.sin().abs();
            let samples: Vec<f32> = (0..160)
                .map(|n| amplitude * (n as f32 * 0.4).sin())
                .collect();
            overlay::push_level(&samples);
            overlay::tick();
            if let Some(presented) = overlay::presented().filter(|p| p.frames != last) {
                last = presented.frames;
                size = (presented.width_px, presented.height_px);
                transfers.push(presented.transfer);
            }
            support::pump_until(app, Instant::now() + ANIMATING_WAIT, |event| {
                event.is_some()
            });
        }
        let elapsed = started.elapsed();
        transfers.sort();
        let p95 = percentile(&transfers, 0.95);
        println!(
            "transfer: {} フレーム（{}x{} px、{:.1} 秒）p50 {} µs、p95 {} µs、最大 {} µs",
            transfers.len(),
            size.0,
            size.1,
            elapsed.as_secs_f64(),
            percentile(&transfers, 0.5).as_micros(),
            p95.as_micros(),
            transfers.last().map_or(0, |d| d.as_micros())
        );
        if p95 > TRANSFER_P95_LIMIT {
            return Err(format!(
                "転送の p95 {} µs が {} ms を超えました",
                p95.as_micros(),
                TRANSFER_P95_LIMIT.as_millis()
            ));
        }
        Ok(())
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

    /// HUD を隠し、本家の待ちループと同じ間隔で 60 秒回したときの CPU 時間
    fn measure_hidden(app: &NSApplication) -> Result<(), String> {
        overlay::hide();
        if !run_hud_until(app, Instant::now() + Duration::from_secs(2), || {
            !overlay::is_visible()
        }) {
            return Err("hide の後も HUD が消えません".into());
        }
        let frames = overlay::presented().map_or(0, |p| p.frames);
        let before = cpu_seconds()?;
        let end = Instant::now() + HIDDEN_SPAN;
        run_hud_until(app, end, || false);
        let used = cpu_seconds()? - before;
        let drawn = overlay::presented().map_or(0, |p| p.frames) - frames;
        println!(
            "hidden: {} 秒で CPU 時間 {used:.2} 秒、描き直し {drawn} 回",
            HIDDEN_SPAN.as_secs()
        );
        if drawn != 0 {
            return Err(format!("隠している間に {drawn} 回描き直しました"));
        }
        if used > HIDDEN_CPU_LIMIT {
            return Err(format!(
                "隠している {} 秒の CPU 時間 {used:.2} 秒が {HIDDEN_CPU_LIMIT} 秒を超えました",
                HIDDEN_SPAN.as_secs()
            ));
        }
        Ok(())
    }

    pub fn run() {
        let mtm =
            MainThreadMarker::new().unwrap_or_else(|| fail("メインスレッドで実行してください"));
        let app = support::shared_app(mtm);
        super::clipboard::recover_stale();
        let mut args = std::env::args().skip(1);
        let mut screenshots = None;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--screenshots" => {
                    let directory = PathBuf::from(
                        args.next()
                            .unwrap_or_else(|| fail("--screenshots には出力先が要ります")),
                    );
                    std::fs::create_dir_all(&directory).unwrap_or_else(|e| fail(e));
                    screenshots = Some(directory);
                }
                other => fail(format!("知らない引数です: {other}")),
            }
        }
        let permitted = support::event_permissions();
        support::refuse_unless_unlocked();
        let launched_textedit = textedit_pid().is_none();
        if !permitted && !launched_textedit {
            blocked(format!(
                "{}。権限がないと開いた書類を閉じられないため、TextEdit を終了してから実行してください",
                support::NO_ACCESSIBILITY
            ));
        }
        let input = if permitted {
            Some(Input {
                source: CGEventSource::new(CGEventSourceStateID::Private)
                    .unwrap_or_else(|| fail("イベントの送り元を作れません")),
            })
        } else {
            None
        };

        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| fail("HOME がありません"));
        let dir =
            std::env::temp_dir().join(format!("openhinovoice-hud-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| fail(e));
        // TextEdit は書類の場所を /var でなく /private/var で返すので、実際の場所で探す
        let dir = std::fs::canonicalize(&dir).unwrap_or_else(|e| fail(e));
        let document = dir.join("probe.txt");
        std::fs::write(&document, format!("{}\n{LAST_LINE}", "x".repeat(600)))
            .unwrap_or_else(|e| fail(e));
        let session = Session {
            home,
            dir,
            document,
            launched_textedit,
            input,
            screenshots,
        };

        overlay::set_theme("auto");
        overlay::set_feedback(HudStyle::Standard, FeedbackMotion::System);
        let result = open_textedit(&app, &session)
            .and_then(|()| overlay::create().map(|_| ()))
            .and_then(|()| show_states(&app, &session))
            .and_then(|()| measure_transfer(&app))
            .and_then(|()| measure_hidden(&app));
        session.cleanup();
        if let Err(error) = result {
            fail(error);
        }
        if session.input.is_none() {
            blocked(format!(
                "{}。窓、大きさ、前面のアプリ、hide、性能は確かめたが、キー入力とクリックが TextEdit に届くことは確かめていません",
                support::NO_ACCESSIBILITY
            ));
        }
        println!("mac_hud_probe: すべて通りました");
    }
}

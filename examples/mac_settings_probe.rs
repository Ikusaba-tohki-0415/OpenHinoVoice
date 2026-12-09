//! 本物の設定画面（openhinovoice --settings）を、HOME を一時フォルダにして 5 回開き、次を確かめる。`make e2e` から実行する。
//! (1) 設定画面の窓が CGWindowList で画面に出ている。(2) 活性化の方針が Regular（Dock に出て前面になれる）。
//! (3) アクセシビリティ API でページの一覧が読める。あわせて、起動から最初のフレームのログまでの時間を測り、
//! 中央値が 1.5 秒を超えたら失敗とする。AI のページで保存する流れは `make test` の単体テストが画面なしで確かめる。
//!   cargo build --release --bin openhinovoice --example mac_settings_probe && target/release/examples/mac_settings_probe

#[cfg(target_os = "macos")]
#[path = "mac_probe_support/clipboard.rs"]
#[allow(dead_code)]
mod clipboard;
#[cfg(target_os = "macos")]
#[path = "mac_probe_support/mod.rs"]
#[allow(dead_code)]
mod support;

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    probe::run();
}

#[cfg(target_os = "macos")]
mod probe {
    use super::support::{self, blocked, fail};
    use objc2::rc::autoreleasepool;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication};
    use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType};
    use objc2_core_graphics::{
        kCGWindowLayer, kCGWindowOwnerPID, CGWindowListCopyWindowInfo, CGWindowListOption,
    };
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
    use std::ffi::c_void;
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::ptr::NonNull;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const RUNS: usize = 5;
    const FIRST_FRAME_LIMIT: Duration = Duration::from_millis(1500);
    const DEADLINE: Duration = Duration::from_secs(15);
    /// CGWindowList と AX の木は知らせが来ないので、この間隔で読み直す
    const POLL: Duration = Duration::from_millis(5);
    const FIRST_FRAME_LOG: &str = "設定画面の最初のフレーム unix_ms=";
    const PAGES: [&str; 9] = [
        "はじめに",
        "ホーム",
        "入力",
        "音と表示",
        "認識",
        "AI",
        "Edit",
        "履歴と再入力",
        "情報",
    ];

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> u8;
        fn AXUIElementCreateApplication(pid: i32) -> *mut CFType;
        fn AXUIElementCopyAttributeValue(
            element: &CFType,
            attribute: &CFString,
            value: *mut *mut c_void,
        ) -> i32;
    }

    struct Run {
        first_frame: Result<Duration, String>,
        window: Result<(), String>,
        regular: Result<(), String>,
        pages: Option<Result<(), String>>,
    }

    fn now_ms() -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    }

    fn poll_until<T>(
        deadline: Instant,
        mut check: impl FnMut() -> Result<T, String>,
    ) -> Result<T, String> {
        loop {
            match check() {
                Ok(value) => return Ok(value),
                Err(e) if Instant::now() >= deadline => return Err(e),
                Err(_) => std::thread::sleep(POLL),
            }
        }
    }

    /// 設定画面の標準エラーを 1 行ずつ渡す。最初のフレームのログはここに出る
    fn stderr_lines(child: &mut Child) -> Receiver<String> {
        let stderr = child.stderr.take().expect("標準エラーをつないであること");
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        rx
    }

    fn first_frame(lines: &Receiver<String>, launched_ms: u128) -> Result<Duration, String> {
        let deadline = Instant::now() + DEADLINE;
        let mut seen = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match lines.recv_timeout(remaining) {
                Ok(line) => {
                    if let Some(ms) = line.split(FIRST_FRAME_LOG).nth(1) {
                        let ms: u128 = ms.trim().parse().map_err(|e| format!("{line}: {e}"))?;
                        return Ok(Duration::from_millis(ms.saturating_sub(launched_ms) as u64));
                    }
                    seen.push(line);
                }
                Err(_) => {
                    return Err(format!(
                        "{} 秒待っても最初のフレームのログが出ません（標準エラー: {seen:?}）",
                        DEADLINE.as_secs()
                    ))
                }
            }
        }
    }

    /// pid の通常の階層（0）の窓を CGWindowList で探す。窓の名前は読まないので画面収録の権限は要らない
    fn has_window(pid: u32, option: CGWindowListOption) -> bool {
        autoreleasepool(|_| {
            let Some(list) = CGWindowListCopyWindowInfo(option, 0) else {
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
                    && number(&window, key(unsafe { kCGWindowLayer })) == Some(0)
            })
        })
    }

    fn window_on_screen(pid: u32) -> Result<(), String> {
        if has_window(pid, CGWindowListOption::OptionOnScreenOnly) {
            return Ok(());
        }
        Err(if has_window(pid, CGWindowListOption::OptionAll) {
            "窓はあるが、画面に出ていません".into()
        } else {
            "窓がありません".into()
        })
    }

    fn regular(pid: u32) -> Result<(), String> {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid as i32)
            .ok_or("実行中のアプリとして見つかりません")?;
        let policy = app.activationPolicy();
        if policy == NSApplicationActivationPolicy::Regular {
            Ok(())
        } else {
            Err(format!("活性化の方針が Regular ではありません: {policy:?}"))
        }
    }

    fn attribute(element: &CFType, name: &str) -> Option<CFRetained<CFType>> {
        let mut value = std::ptr::null_mut();
        let error = unsafe {
            AXUIElementCopyAttributeValue(element, &CFString::from_str(name), &mut value)
        };
        NonNull::new(value.cast::<CFType>())
            .filter(|_| error == 0)
            .map(|value| unsafe { CFRetained::from_raw(value) })
    }

    /// 窓の下の要素の題、説明、値の文字列をすべて集める
    fn collect_texts(element: &CFType, depth: usize, out: &mut Vec<String>) {
        for name in ["AXTitle", "AXDescription", "AXValue"] {
            if let Some(text) = attribute(element, name)
                .as_deref()
                .and_then(|value| value.downcast_ref::<CFString>().map(|s| s.to_string()))
            {
                out.push(text);
            }
        }
        if depth == 0 {
            return;
        }
        let Some(children) = attribute(element, "AXChildren") else {
            return;
        };
        let Some(children) = children.downcast_ref::<CFArray>() else {
            return;
        };
        for index in 0..children.count() {
            let child = unsafe { children.value_at_index(index) }.cast::<CFType>();
            if let Some(child) = unsafe { child.as_ref() } {
                collect_texts(child, depth - 1, out);
            }
        }
    }

    fn page_names(pid: u32) -> Result<(), String> {
        let app = NonNull::new(unsafe { AXUIElementCreateApplication(pid as i32) })
            .ok_or("アプリのアクセシビリティの要素を作れません")?;
        let app = unsafe { CFRetained::from_raw(app) };
        let mut texts = Vec::new();
        collect_texts(&app, 40, &mut texts);
        let missing: Vec<_> = PAGES
            .iter()
            .filter(|page| !texts.iter().any(|text| text == *page))
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "読めないページ: {missing:?}（読めた文字列 {} 個）",
                texts.len()
            ))
        }
    }

    fn stop(mut child: Child) {
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
                _ => break,
            }
        }
        eprintln!("SIGTERM で終わらないため、強制終了します");
        let _ = child.kill();
        let _ = child.wait();
    }

    fn once(bin: &Path, home: &Path, ax: bool) -> Run {
        std::fs::create_dir_all(home).unwrap_or_else(|e| fail(e));
        let launched_ms = now_ms();
        let mut child = Command::new(bin)
            .arg("--settings")
            .env("HOME", home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| fail(format!("{} を起動できません: {e}", bin.display())));
        let pid = child.id();
        let lines = stderr_lines(&mut child);
        let first_frame = first_frame(&lines, launched_ms);
        let deadline = Instant::now() + DEADLINE;
        let window = poll_until(deadline, || window_on_screen(pid));
        let regular = poll_until(deadline, || regular(pid));
        let pages = ax.then(|| poll_until(deadline, || page_names(pid)));
        stop(child);
        Run {
            first_frame,
            window,
            regular,
            pages,
        }
    }

    fn report(label: &str, result: &Result<(), String>, failed: &mut bool) {
        match result {
            Ok(()) => println!("  {label}: ok"),
            Err(e) => {
                *failed = true;
                println!("  {label}: NG {e}");
            }
        }
    }

    pub fn run() {
        super::clipboard::recover_stale();
        let bin = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("openhinovoice")))
            .filter(|bin| bin.is_file())
            .unwrap_or_else(|| {
                fail("openhinovoice がありません。cargo build --release --bin openhinovoice で作ってください")
            });
        let ax = unsafe { AXIsProcessTrusted() } != 0;
        let dir: PathBuf = std::env::temp_dir().join(format!(
            "openhinovoice-settings-probe-{}",
            std::process::id()
        ));
        let mut failed = false;
        let mut times = Vec::new();
        for index in 0..RUNS {
            let run = once(&bin, &dir.join(format!("home-{index}")), ax);
            println!("run {}:", index + 1);
            match &run.first_frame {
                Ok(time) => {
                    println!("  first_frame: {} ms", time.as_millis());
                    times.push(*time);
                }
                Err(e) => {
                    failed = true;
                    println!("  first_frame: NG {e}");
                }
            }
            report("window_on_screen", &run.window, &mut failed);
            report("activation_policy_regular", &run.regular, &mut failed);
            match &run.pages {
                Some(pages) => report("ax_page_names", pages, &mut failed),
                None => println!("  ax_page_names: 未実施 {}", support::NO_ACCESSIBILITY),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        times.sort();
        if times.len() == RUNS {
            let median = times[RUNS / 2];
            println!(
                "first_frame_ms: median={} all={:?} limit={}",
                median.as_millis(),
                times.iter().map(Duration::as_millis).collect::<Vec<_>>(),
                FIRST_FRAME_LIMIT.as_millis()
            );
            if median > FIRST_FRAME_LIMIT {
                fail("起動から最初のフレームまでの中央値が上限を超えました");
            }
        }
        if failed {
            if support::screen_locked() {
                blocked("画面がロックされています。ロックを解除してから実行してください");
            }
            fail("設定画面の確認に失敗しました");
        }
        if !ax {
            blocked(support::NO_ACCESSIBILITY);
        }
        println!("PASS");
    }
}

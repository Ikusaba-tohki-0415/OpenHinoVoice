//! app.rs の待ちループの Win32 部分の macOS 版（ADR 0003）。
//! 本家の MsgWaitForMultipleObjectsEx の代わりに nextEventMatchingMask を期限つきで呼び、
//! PeekMessageW と DispatchMessageW の代わりに、たまったイベントを取り出して sendEvent で配る。
//! 別のスレッドからは hook::wake_resident が投げるイベントで起こす。

use crate::lock_macos::FileLock;
use objc2::rc::autoreleasepool;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static SIGNALLED: AtomicBool = AtomicBool::new(false);

/// 本家の名前付きミューテックスと同じ名前のファイルを flock する。None なら、起動せずに終わる
pub(crate) fn single_instance(settings_mode: bool) -> Option<FileLock> {
    let name = if settings_mode {
        "Local\\OpenHinoVoice.Settings"
    } else {
        "Local\\OpenHinoVoice.Singleton"
    };
    match FileLock::acquire(&crate::config::mutex_name(name), Duration::ZERO) {
        Ok(lock) => Some(lock),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => None,
        Err(e) => {
            eprintln!("二重起動を防ぐためのロックを取れないため、起動しません: {e}");
            None
        }
    }
}

/// 待ちループを始める前に一度だけ呼ぶ。Dock に出さず、前面も奪わない常駐アプリにする。
/// finishLaunching を呼ばないと、アクセシビリティ API の問い合わせに答えず、VoiceOver などからメニューが見えない。
/// Accessory にした後に呼ぶので、前面にはならない
pub(crate) fn prepare() {
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
    }
    // 本家は通知領域のメニューから終わる。Mac 版は常駐アイコンのメニューに加えて、Ctrl+C と kill でも同じ終わり方をする。
    // 終わり方が詰まったときのために、2 回目は待たずに終わる
    for signal in [libc::SIGINT, libc::SIGTERM] {
        unsafe { libc::signal(signal, request_exit as *const () as libc::sighandler_t) };
    }
}

extern "C" fn request_exit(_signal: libc::c_int) {
    if SIGNALLED.swap(true, Ordering::SeqCst) {
        unsafe { libc::_exit(130) };
    }
    crate::overlay::EXIT_REQUESTED.store(true, Ordering::SeqCst);
}

/// たまっているイベントをすべて取り出して配る。待たない
pub(crate) fn dispatch_pending() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    autoreleasepool(|_| {
        let past = NSDate::distantPast();
        while let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&past),
            unsafe { NSDefaultRunLoopMode },
            true,
        ) {
            app.sendEvent(&event);
        }
    });
}

/// イベントが届くか、timeout が過ぎるまで待つ。届いたイベントは取り出さず、次の dispatch_pending に任せる。
/// 本家と同じく、少なくとも 1 ミリ秒は待つ
pub(crate) fn wait(timeout: Duration) {
    let timeout = timeout.max(Duration::from_millis(1));
    let Some(mtm) = MainThreadMarker::new() else {
        std::thread::sleep(timeout);
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    autoreleasepool(|_| {
        let until = NSDate::dateWithTimeIntervalSinceNow(timeout.as_secs_f64());
        let _ = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&until),
            unsafe { NSDefaultRunLoopMode },
            false,
        );
    });
}

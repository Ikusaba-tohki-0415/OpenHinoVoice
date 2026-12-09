//! mac_hook_probe、mac_paste_probe、mac_hud_probe が共有する前提の確認とイベント待ち。

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventMask, NSWorkspace,
};
use objc2_core_graphics::{
    CGPreflightListenEventAccess, CGPreflightPostEventAccess, CGSessionCopyCurrentDictionary,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSString};
use std::time::Instant;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
}

/// 権限が足りないときの終了コード。make e2e はこれを失敗として扱う
pub const EXIT_BLOCKED: i32 = 3;

pub fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("FAIL: {message}");
    std::process::exit(1);
}

pub fn blocked(message: impl std::fmt::Display) -> ! {
    eprintln!("BLOCKED: {message}");
    std::process::exit(EXIT_BLOCKED);
}

pub fn screen_locked() -> bool {
    CGSessionCopyCurrentDictionary().is_some_and(|session| {
        let session: &NSDictionary<NSString, AnyObject> = unsafe {
            &*objc2_core_foundation::CFRetained::as_ptr(&session)
                .as_ptr()
                .cast()
        };
        session
            .objectForKey(&NSString::from_str("CGSSessionScreenIsLocked"))
            .and_then(|value| value.downcast::<NSNumber>().ok())
            .is_some_and(|value| value.boolValue())
    })
}

/// 画面がロックされている間に合成キーを送ると、ロック画面の入力欄に届く
pub fn refuse_unless_unlocked() {
    let front = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .and_then(|app| app.bundleIdentifier())
        .map(|id| id.to_string());
    if screen_locked() || front.as_deref() == Some("com.apple.loginwindow") {
        blocked("画面がロックされています。ロックを解除してから実行してください");
    }
}

/// 権限の状態を表示し、合成キーの送信と横取りに要るものがそろっているかを返す
pub fn event_permissions() -> bool {
    let ax = unsafe { AXIsProcessTrusted() } != 0;
    let listen = CGPreflightListenEventAccess();
    let post = CGPreflightPostEventAccess();
    println!("permissions: accessibility={ax} listen_event={listen} post_event={post}");
    ax && post
}

pub const NO_ACCESSIBILITY: &str =
    "このプロセス（を起動したターミナル）にアクセシビリティの権限がありません";

/// 合成キーの送信と横取りに要る権限が欠けていれば止める
pub fn require_event_permissions() {
    if !event_permissions() {
        blocked(NO_ACCESSIBILITY);
    }
}

pub fn shared_app(mtm: MainThreadMarker) -> Retained<NSApplication> {
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    app
}

/// メインスレッドの実行ループを回しながら、条件が満たされるか期限が来るまで待つ。
/// 届いた NSEvent は `done` に渡す（wake_resident の確認用）
pub fn pump_until(
    app: &NSApplication,
    deadline: Instant,
    mut done: impl FnMut(Option<&NSEvent>) -> bool,
) -> bool {
    if done(None) {
        return true;
    }
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let until = NSDate::dateWithTimeIntervalSinceNow(remaining.as_secs_f64());
        let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&until),
            unsafe { NSDefaultRunLoopMode },
            true,
        );
        if done(event.as_deref()) {
            return true;
        }
    }
    false
}

//! 録音開始キー（Fn）と録音中の Enter・Esc の横取り（src/hook_macos.rs）を、合成したキー入力で確かめる。
//! `make e2e` から実行する。合成した入力には印を付け、横取りの後ろに置いた観測用のタップで
//! 受け取ってから捨てるので、前面のアプリには届かない。
//!   cargo run --example mac_hook_probe

#[cfg(target_os = "macos")]
#[path = "mac_probe_support/clipboard.rs"]
#[allow(dead_code)]
mod clipboard;
#[cfg(target_os = "macos")]
#[path = "mac_probe_support/mod.rs"]
mod support;

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    probe::run();
}

#[cfg(target_os = "macos")]
mod probe {
    use super::support::{self, fail};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEventType};
    use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRunLoop};
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID,
        CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
    };
    use openhinovoice::config::Hotkey;
    use openhinovoice::hook::{self, KeyEvent, MIRROR_IDLE, MIRROR_RECORDING};
    use std::ffi::c_void;
    use std::ptr::{null_mut, NonNull};
    use std::sync::atomic::{AtomicPtr, Ordering};
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    const PROBE_TAG: i64 = 0x4F48_5650;
    const KEYCODE_FUNCTION: u16 = 63;
    const KEYCODE_RIGHT_ARROW: u16 = 124;
    const KEYCODE_RETURN: u16 = 36;
    const KEYCODE_ESCAPE: u16 = 53;
    const KEYCODE_F19: u16 = 80;
    const DOWN: CGEventType = CGEventType::KeyDown;
    const UP: CGEventType = CGEventType::KeyUp;
    const FLAGS: CGEventType = CGEventType::FlagsChanged;

    static SEEN: Mutex<Vec<(u32, i64)>> = Mutex::new(Vec::new());
    static SINK: AtomicPtr<CFMachPort> = AtomicPtr::new(null_mut());

    unsafe extern "C-unwind" fn sink(
        _proxy: CGEventTapProxy,
        event_type: CGEventType,
        event: NonNull<CGEvent>,
        _user_info: *mut c_void,
    ) -> *mut CGEvent {
        if matches!(
            event_type,
            CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
        ) {
            if let Some(tap) = unsafe { SINK.load(Ordering::Acquire).as_ref() } {
                CGEvent::tap_enable(tap, true);
            }
            return event.as_ptr();
        }
        let event_ref = unsafe { event.as_ref() };
        if CGEvent::integer_value_field(Some(event_ref), CGEventField::EventSourceUserData)
            != PROBE_TAG
        {
            return event.as_ptr();
        }
        let keycode =
            CGEvent::integer_value_field(Some(event_ref), CGEventField::KeyboardEventKeycode);
        SEEN.lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((event_type.0, keycode));
        hook::wake_resident();
        null_mut()
    }

    fn post(source: &CGEventSource, keycode: u16, event_type: CGEventType, flags: CGEventFlags) {
        let event = CGEvent::new_keyboard_event(Some(source), keycode, event_type != UP)
            .unwrap_or_else(|| fail("合成のキー入力を作れません"));
        if event_type == FLAGS {
            CGEvent::set_type(Some(&event), FLAGS);
        }
        CGEvent::set_flags(Some(&event), flags);
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::EventSourceUserData,
            PROBE_TAG,
        );
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }

    struct Step {
        name: &'static str,
        events: Vec<(u16, CGEventType, CGEventFlags)>,
        keys: Vec<KeyEvent>,
        passed: Vec<(CGEventType, u16)>,
    }

    /// 印の付いた F19 を最後に流し、観測用のタップがそれを受け取るまで待つ。
    /// タップは順に処理するので、その時点で横取り側はそれより前の入力をすべて処理し終えている
    fn run_step(
        app: &NSApplication,
        keys: &Receiver<KeyEvent>,
        source: &CGEventSource,
        step: Step,
    ) {
        SEEN.lock().unwrap_or_else(|p| p.into_inner()).clear();
        for (keycode, event_type, flags) in &step.events {
            post(source, *keycode, *event_type, *flags);
        }
        post(source, KEYCODE_F19, DOWN, CGEventFlags(0));
        post(source, KEYCODE_F19, UP, CGEventFlags(0));
        let marker = (UP.0, i64::from(KEYCODE_F19));
        let synced = support::pump_until(app, Instant::now() + Duration::from_secs(5), |_| {
            SEEN.lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&marker)
        });
        if !synced {
            fail(format!(
                "{}: 合成した入力が観測用のタップに届きません",
                step.name
            ));
        }
        let seen: Vec<(u32, i64)> = SEEN
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .copied()
            .filter(|(_, keycode)| *keycode != i64::from(KEYCODE_F19))
            .collect();
        let expected: Vec<(u32, i64)> = step
            .passed
            .iter()
            .map(|(event_type, keycode)| (event_type.0, i64::from(*keycode)))
            .collect();
        let received: Vec<KeyEvent> = keys.try_iter().collect();
        if received != step.keys || seen != expected {
            fail(format!(
                "{}: KeyEvent {:?}（期待 {:?}）、横取りされずに通った入力 {:?}（期待 {:?}）",
                step.name, received, step.keys, seen, expected
            ));
        }
        println!(
            "ok: {}: KeyEvent {:?}、通過 {:?}",
            step.name, received, seen
        );
    }

    pub fn run() {
        let mtm =
            MainThreadMarker::new().unwrap_or_else(|| fail("メインスレッドで実行してください"));
        let app = support::shared_app(mtm);
        super::clipboard::recover_stale();

        hook::wake_resident();
        let woke = support::pump_until(&app, Instant::now() + Duration::from_secs(2), |event| {
            event.is_some_and(|event| event.r#type() == NSEventType::ApplicationDefined)
        });
        if !woke {
            fail("wake_resident が nextEventMatchingMask を起こしませんでした");
        }
        println!("ok: wake_resident が待ちループを起こした");

        support::require_event_permissions();
        support::refuse_unless_unlocked();

        let sink_tap = unsafe {
            CGEvent::tap_create(
                CGEventTapLocation::AnnotatedSessionEventTap,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::Default,
                (1 << DOWN.0) | (1 << UP.0) | (1 << FLAGS.0),
                Some(sink),
                null_mut(),
            )
        }
        .unwrap_or_else(|| support::blocked("観測用のタップを作れません"));
        let sink_source = CFMachPort::new_run_loop_source(None, Some(&sink_tap), 0)
            .unwrap_or_else(|| fail("観測用のタップを実行ループに載せられません"));
        let main_loop = CFRunLoop::main().unwrap_or_else(|| fail("実行ループがありません"));
        main_loop.add_source(Some(&sink_source), unsafe { kCFRunLoopCommonModes });
        SINK.store(
            objc2_core_foundation::CFRetained::as_ptr(&sink_tap).as_ptr(),
            Ordering::Release,
        );
        CGEvent::tap_enable(&sink_tap, true);

        let (sender, keys) = channel();
        if let Err(error) = hook::install(sender, Hotkey { mods: 0, vk: 0x77 }) {
            support::blocked(error);
        }
        let source = CGEventSource::new(CGEventSourceStateID::Private)
            .unwrap_or_else(|| fail("イベントの送り元を作れません"));
        let none = CGEventFlags(0);
        let fn_flag = CGEventFlags::MaskSecondaryFn;
        let arrow_flags =
            CGEventFlags(CGEventFlags::MaskSecondaryFn.0 | CGEventFlags::MaskNumericPad.0);

        hook::set_mirror(MIRROR_IDLE);
        run_step(
            &app,
            &keys,
            &source,
            Step {
                name: "Fn を単独で押して離す",
                events: vec![
                    (KEYCODE_FUNCTION, FLAGS, fn_flag),
                    (KEYCODE_FUNCTION, FLAGS, none),
                ],
                keys: vec![KeyEvent::Hotkey],
                passed: vec![(FLAGS, KEYCODE_FUNCTION), (FLAGS, KEYCODE_FUNCTION)],
            },
        );
        hook::acknowledge_hotkey();
        run_step(
            &app,
            &keys,
            &source,
            Step {
                name: "Fn+→",
                events: vec![
                    (KEYCODE_FUNCTION, FLAGS, fn_flag),
                    (KEYCODE_RIGHT_ARROW, DOWN, arrow_flags),
                    (KEYCODE_RIGHT_ARROW, UP, arrow_flags),
                    (KEYCODE_FUNCTION, FLAGS, none),
                ],
                keys: vec![],
                passed: vec![
                    (FLAGS, KEYCODE_FUNCTION),
                    (DOWN, KEYCODE_RIGHT_ARROW),
                    (UP, KEYCODE_RIGHT_ARROW),
                    (FLAGS, KEYCODE_FUNCTION),
                ],
            },
        );
        run_step(
            &app,
            &keys,
            &source,
            Step {
                name: "待機中の Enter は横取りしない",
                events: vec![(KEYCODE_RETURN, DOWN, none), (KEYCODE_RETURN, UP, none)],
                keys: vec![],
                passed: vec![(DOWN, KEYCODE_RETURN), (UP, KEYCODE_RETURN)],
            },
        );
        hook::set_mirror(MIRROR_RECORDING);
        run_step(
            &app,
            &keys,
            &source,
            Step {
                name: "録音中の Enter は横取りする",
                events: vec![(KEYCODE_RETURN, DOWN, none), (KEYCODE_RETURN, UP, none)],
                keys: vec![KeyEvent::Enter],
                passed: vec![],
            },
        );
        run_step(
            &app,
            &keys,
            &source,
            Step {
                name: "録音中の Esc は横取りする",
                events: vec![(KEYCODE_ESCAPE, DOWN, none), (KEYCODE_ESCAPE, UP, none)],
                keys: vec![KeyEvent::Esc],
                passed: vec![],
            },
        );
        hook::set_mirror(MIRROR_IDLE);

        hook::uninstall();
        run_step(
            &app,
            &keys,
            &source,
            Step {
                name: "uninstall の後は Fn を見ない",
                events: vec![
                    (KEYCODE_FUNCTION, FLAGS, fn_flag),
                    (KEYCODE_FUNCTION, FLAGS, none),
                ],
                keys: vec![],
                passed: vec![(FLAGS, KEYCODE_FUNCTION), (FLAGS, KEYCODE_FUNCTION)],
            },
        );
        CGEvent::tap_enable(&sink_tap, false);
        SINK.store(null_mut(), Ordering::Release);
        sink_tap.invalidate();
        println!("mac_hook_probe: すべて通りました");
    }
}

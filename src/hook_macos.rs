//! hook.rs の Win32 部分の macOS 版。名前と引数は本家と同じにしてある。
//! 横取りできる種類の CGEventTap を専用スレッドの CFRunLoop で回す。
//! 録音開始キーは Fn に固定し、設定のホットキーは読まない（ADR 0003）。

use super::{
    acknowledge_hotkey, capture_press, mirror, KeyEvent, ENTER_CAPTURED, ENTER_HELD, ESC_CAPTURED,
    ESC_HELD, MIRROR_IDLE, PENDING_KEYS, SENDER,
};
use crate::config::Hotkey;
use objc2::msg_send;
use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_foundation::{
    kCFRunLoopCommonModes, CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource,
    CFRunLoopSourceContext,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventMask, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventTapProxy, CGEventType,
};
use objc2_foundation::NSPoint;
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::{null_mut, NonNull};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;

const KEYCODE_RETURN: i64 = 36;
const KEYCODE_KEYPAD_ENTER: i64 = 76;
const KEYCODE_ESCAPE: i64 = 53;
const KEYCODE_FUNCTION: i64 = 63;

/// Fn と一緒に押されていたら、録音開始キーとはみなさない修飾キー
const OTHER_MODIFIERS: u64 = CGEventFlags::MaskShift.0
    | CGEventFlags::MaskControl.0
    | CGEventFlags::MaskAlternate.0
    | CGEventFlags::MaskCommand.0;

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSApp: *mut AnyObject;
}

static TAP: AtomicPtr<CFMachPort> = AtomicPtr::new(null_mut());
static PUMP: Mutex<Option<Pump>> = Mutex::new(None);

thread_local! {
    static GESTURE: Cell<FnGesture> = const { Cell::new(FnGesture::Released) };
}

struct Pump {
    run_loop: CFRetained<CFRunLoop>,
    quit: CFRetained<CFRunLoopSource>,
    thread: std::thread::JoinHandle<()>,
}

/// CFRunLoopSourceSignal と CFRunLoopWakeUp はほかのスレッドから呼んでよい
struct RunLoopHandle {
    run_loop: CFRetained<CFRunLoop>,
    quit: CFRetained<CFRunLoopSource>,
}
unsafe impl Send for RunLoopHandle {}
unsafe impl Send for Pump {}

/// Fn を単独で押して離したときだけ、録音開始キーとみなす。
/// 矢印キーなども MaskSecondaryFn を立てるので、Fn そのものはキーコード 63 で見分ける
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FnGesture {
    Released,
    Held { alone: bool },
}

impl FnGesture {
    /// Fn を単独で押して離し終えたときに true を返す
    fn flags_changed(&mut self, keycode: i64, flags: CGEventFlags) -> bool {
        let others = flags.0 & OTHER_MODIFIERS != 0;
        if keycode != KEYCODE_FUNCTION {
            self.interrupt();
            return false;
        }
        if flags.0 & CGEventFlags::MaskSecondaryFn.0 != 0 {
            let alone = match *self {
                Self::Released => true,
                Self::Held { alone } => alone,
            };
            *self = Self::Held {
                alone: alone && !others,
            };
            false
        } else {
            let fire = *self == Self::Held { alone: true } && !others;
            *self = Self::Released;
            fire
        }
    }

    fn key_down(&mut self) {
        self.interrupt();
    }

    fn interrupt(&mut self) {
        if let Self::Held { alone } = self {
            *alone = false;
        }
    }
}

/// 待ちループ（メインスレッドの nextEventMatchingMask）を起こす。常駐アイコンのメニューが開いていれば閉じる。
/// どのスレッドから呼んでもよい
pub fn wake_resident() {
    crate::status_item_macos::close_menu();
    let app = unsafe { NSApp };
    if app.is_null() {
        return;
    }
    autoreleasepool(|_| {
        let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::ApplicationDefined,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags(0),
            0.0,
            0,
            None,
            0,
            0,
            0,
        );
        if let Some(event) = event {
            unsafe {
                let _: () = msg_send![app, postEvent: &*event, atStart: false];
            }
        }
    });
}

pub fn install(sender: Sender<KeyEvent>, _hotkey: Hotkey) -> Result<(), String> {
    SENDER
        .set(sender)
        .map_err(|_| "キーフックは既に初期化されています".to_string())?;
    let (ready, result) = channel();
    let thread = std::thread::Builder::new()
        .name("keyboard-hook".into())
        .spawn(move || run_tap(ready))
        .map_err(|e| format!("キー入力の担当を起動できません: {e}"))?;
    let handle = result
        .recv()
        .map_err(|_| "キー入力の担当が起動中に終了しました".to_string())??;
    *PUMP.lock().unwrap_or_else(|p| p.into_inner()) = Some(Pump {
        run_loop: handle.run_loop,
        quit: handle.quit,
        thread,
    });
    Ok(())
}

pub fn uninstall() {
    if let Some(pump) = PUMP.lock().unwrap_or_else(|p| p.into_inner()).take() {
        pump.quit.signal();
        pump.run_loop.wake_up();
        let _ = pump.thread.join();
    }
}

fn run_tap(ready: Sender<Result<RunLoopHandle, String>>) {
    let mask: CGEventMask = (1 << CGEventType::KeyDown.0)
        | (1 << CGEventType::KeyUp.0)
        | (1 << CGEventType::FlagsChanged.0);
    let tap = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(tap_callback),
            null_mut(),
        )
    };
    let Some(tap) = tap else {
        let _ = ready.send(Err(
            "キー入力を監視できません。システム設定の「プライバシーとセキュリティ」→「アクセシビリティ」で許可してください".into(),
        ));
        return;
    };
    let mut context = CFRunLoopSourceContext {
        version: 0,
        info: null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
        equal: None,
        hash: None,
        schedule: None,
        cancel: None,
        perform: Some(stop_current_run_loop),
    };
    let source = CFMachPort::new_run_loop_source(None, Some(&tap), 0);
    let quit = unsafe { CFRunLoopSource::new(None, 0, &mut context) };
    let (Some(source), Some(quit), Some(run_loop)) = (source, quit, CFRunLoop::current()) else {
        let _ = ready.send(Err("キー入力の担当を準備できません".into()));
        return;
    };
    let modes = unsafe { kCFRunLoopCommonModes };
    run_loop.add_source(Some(&source), modes);
    run_loop.add_source(Some(&quit), modes);
    TAP.store(CFRetained::as_ptr(&tap).as_ptr(), Ordering::Release);
    CGEvent::tap_enable(&tap, true);
    if ready.send(Ok(RunLoopHandle { run_loop, quit })).is_ok() {
        CFRunLoop::run();
    }
    CGEvent::tap_enable(&tap, false);
    TAP.store(null_mut(), Ordering::Release);
    tap.invalidate();
}

unsafe extern "C-unwind" fn stop_current_run_loop(_info: *mut c_void) {
    if let Some(run_loop) = CFRunLoop::current() {
        run_loop.stop();
    }
}

unsafe extern "C-unwind" fn tap_callback(
    _proxy: CGEventTapProxy,
    event_type: CGEventType,
    event: NonNull<CGEvent>,
    _user_info: *mut c_void,
) -> *mut CGEvent {
    let pass = event.as_ptr();
    let event = unsafe { event.as_ref() };
    match event_type {
        CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
            forget_held_keys();
            if let Some(tap) = unsafe { TAP.load(Ordering::Acquire).as_ref() } {
                CGEvent::tap_enable(tap, true);
            }
            pass
        }
        CGEventType::FlagsChanged => {
            let keycode =
                CGEvent::integer_value_field(Some(event), CGEventField::KeyboardEventKeycode);
            let mut gesture = GESTURE.get();
            let fire = gesture.flags_changed(keycode, CGEvent::flags(Some(event)));
            GESTURE.set(gesture);
            if fire {
                send_hotkey();
            }
            pass
        }
        CGEventType::KeyDown | CGEventType::KeyUp => {
            let is_down = event_type == CGEventType::KeyDown;
            if is_down {
                let mut gesture = GESTURE.get();
                gesture.key_down();
                GESTURE.set(gesture);
            }
            let keycode =
                CGEvent::integer_value_field(Some(event), CGEventField::KeyboardEventKeycode);
            let swallow = match keycode {
                KEYCODE_RETURN | KEYCODE_KEYPAD_ENTER => {
                    capture(&ENTER_HELD, &ENTER_CAPTURED, is_down, KeyEvent::Enter)
                }
                KEYCODE_ESCAPE => capture(&ESC_HELD, &ESC_CAPTURED, is_down, KeyEvent::Esc),
                _ => false,
            };
            if swallow {
                null_mut()
            } else {
                pass
            }
        }
        _ => pass,
    }
}

/// タップが止まっていた間の離しは届かないので、Fn も Enter も Esc も押されたままとはみなさない
fn forget_held_keys() {
    GESTURE.set(FnGesture::Released);
    for flag in [&ENTER_HELD, &ENTER_CAPTURED, &ESC_HELD, &ESC_CAPTURED] {
        flag.store(false, Ordering::SeqCst);
    }
}

fn send_hotkey() {
    // 本体が開始を処理する前の Enter/Esc も同じ録音の操作として捕捉する。
    PENDING_KEYS.fetch_add(1, Ordering::SeqCst);
    if SENDER
        .get()
        .is_some_and(|sender| sender.send(KeyEvent::Hotkey).is_ok())
    {
        wake_resident();
    } else {
        acknowledge_hotkey();
    }
}

fn capture(
    held: &std::sync::atomic::AtomicBool,
    captured: &std::sync::atomic::AtomicBool,
    is_down: bool,
    key: KeyEvent,
) -> bool {
    let active = mirror() != MIRROR_IDLE || PENDING_KEYS.load(Ordering::SeqCst) > 0;
    let (swallow, send) = capture_press(held, captured, is_down, active);
    if send {
        if let Some(sender) = SENDER.get() {
            let _ = sender.send(key);
        }
        wake_resident();
    }
    swallow
}

#[cfg(test)]
mod tests {
    use super::*;

    const FN: CGEventFlags = CGEventFlags::MaskSecondaryFn;
    const NONE: CGEventFlags = CGEventFlags(0);
    const KEYCODE_COMMAND: i64 = 55;
    const KEYCODE_RIGHT_ARROW: i64 = 124;

    fn with(a: CGEventFlags, b: CGEventFlags) -> CGEventFlags {
        CGEventFlags(a.0 | b.0)
    }

    #[test]
    fn fn_pressed_and_released_alone_fires_once_on_release() {
        let mut g = FnGesture::Released;
        assert!(!g.flags_changed(KEYCODE_FUNCTION, FN));
        assert!(g.flags_changed(KEYCODE_FUNCTION, NONE));
        assert!(!g.flags_changed(KEYCODE_FUNCTION, NONE));
    }

    #[test]
    fn fn_with_another_key_in_between_does_not_fire() {
        let mut g = FnGesture::Released;
        g.flags_changed(KEYCODE_FUNCTION, FN);
        g.key_down();
        assert!(!g.flags_changed(KEYCODE_FUNCTION, NONE));
        assert!(!g.flags_changed(KEYCODE_FUNCTION, FN));
        assert!(
            g.flags_changed(KEYCODE_FUNCTION, NONE),
            "次の単独押しは通る"
        );
    }

    #[test]
    fn fn_combined_with_modifiers_does_not_fire() {
        let command = CGEventFlags::MaskCommand;
        let mut g = FnGesture::Released;
        g.flags_changed(KEYCODE_FUNCTION, FN);
        g.flags_changed(KEYCODE_COMMAND, with(FN, command));
        g.flags_changed(KEYCODE_COMMAND, FN);
        assert!(!g.flags_changed(KEYCODE_FUNCTION, NONE));

        g.flags_changed(KEYCODE_FUNCTION, with(FN, command));
        assert!(!g.flags_changed(KEYCODE_FUNCTION, command));
        g.flags_changed(KEYCODE_FUNCTION, FN);
        assert!(!g.flags_changed(KEYCODE_FUNCTION, command));
    }

    #[test]
    fn arrow_keys_carrying_the_fn_flag_never_fire() {
        let mut g = FnGesture::Released;
        g.key_down();
        assert_eq!(g, FnGesture::Released);
        assert!(!g.flags_changed(KEYCODE_RIGHT_ARROW, FN));
        assert!(!g.flags_changed(KEYCODE_RIGHT_ARROW, NONE));
        assert_eq!(g, FnGesture::Released);
    }

    #[test]
    fn a_release_without_a_press_does_not_fire() {
        let mut g = FnGesture::Released;
        assert!(!g.flags_changed(KEYCODE_FUNCTION, NONE));
    }

    #[test]
    fn a_release_missed_while_the_tap_was_off_does_not_affect_the_next_press() {
        for (held, captured) in [(&ENTER_HELD, &ENTER_CAPTURED), (&ESC_HELD, &ESC_CAPTURED)] {
            // 録音中に押して横取りし、離しがタップの停止中に失われた
            assert_eq!(capture_press(held, captured, true, true), (true, true));
            forget_held_keys();
            assert_eq!(
                capture_press(held, captured, true, false),
                (false, false),
                "待機中の次の押下はアプリへ通す"
            );
            assert_eq!(capture_press(held, captured, false, false), (false, false));

            capture_press(held, captured, true, false);
            forget_held_keys();
            assert_eq!(
                capture_press(held, captured, true, true),
                (true, true),
                "録音中の次の押下は新しい操作として届ける"
            );
            capture_press(held, captured, false, true);
        }
    }

    #[test]
    fn caps_lock_does_not_block_fn() {
        let caps = CGEventFlags::MaskAlphaShift;
        let mut g = FnGesture::Released;
        g.flags_changed(KEYCODE_FUNCTION, with(FN, caps));
        assert!(g.flags_changed(KEYCODE_FUNCTION, caps));
    }
}

//! 本家の通知領域のアイコン（overlay.rs の add_tray と show_exit_menu）の macOS 版。メニューバーに NSStatusItem を出す。
//! メニューは「設定…」と「終了」だけにし、録音中のアイコンの切り替えと復旧履歴の項目は次の段階に回す（ADR 0005）。
//! メニューを開いている間は、AppKit が sendEvent の中で自前のループを回すので、待ちループに戻らない。
//! そこで待ちループを起こすとき（hook::wake_resident）に、追跡中も動く実行ループのソースでメニューを閉じる。

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_core_foundation::{
    kCFRunLoopCommonModes, CFRetained, CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext,
};
use objc2_foundation::{NSData, NSSize, NSString};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::Ordering;
use std::sync::OnceLock;

/// 本家の待機中のアイコンと同じ形。テンプレート画像は不透明度だけを使うので、明るい背景用の 32 px を 16 pt の 2 倍として使う
const ICON: &[u8] = include_bytes!("../assets/branding/tray/light-idle.png");

struct StatusItem {
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    _target: Retained<MenuTarget>,
}

thread_local! {
    static STATUS: RefCell<Option<StatusItem>> = const { RefCell::new(None) };
}

/// CFRunLoopSourceSignal と CFRunLoopWakeUp はほかのスレッドから呼んでよい
struct MenuCloser {
    source: CFRetained<CFRunLoopSource>,
    run_loop: CFRetained<CFRunLoop>,
}
unsafe impl Send for MenuCloser {}
unsafe impl Sync for MenuCloser {}

static CLOSER: OnceLock<MenuCloser> = OnceLock::new();

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenHinoVoiceStatusMenuTarget"]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            let child = std::env::current_exe()
                .and_then(|exe| std::process::Command::new(exe).arg("--settings").spawn());
            match child {
                // 終わった設定画面のプロセスが片付けられずに残らないよう、終わりを待つ
                Ok(mut child) => {
                    std::thread::spawn(move || child.wait());
                }
                Err(e) => crate::overlay::show_error(&format!("設定画面を開けません: {e}")),
            }
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            crate::overlay::EXIT_REQUESTED.store(true, Ordering::SeqCst);
            crate::hook::wake_resident();
        }
    }
);

pub(crate) fn install(mtm: MainThreadMarker) -> Result<(), String> {
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(ICON))
        .ok_or("常駐アイコンの画像を読めません")?;
    image.setSize(NSSize::new(16.0, 16.0));
    image.setTemplate(true);
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let button = item.button(mtm).ok_or("常駐アイコンを作れません")?;
    button.setImage(Some(&image));
    button.setToolTip(Some(&NSString::from_str("OpenHinoVoice")));
    let target: Retained<MenuTarget> = unsafe { msg_send![MenuTarget::alloc(mtm), init] };
    let menu = NSMenu::new(mtm);
    for (title, action) in [("設定…", sel!(openSettings:)), ("終了", sel!(quit:))] {
        let entry = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::new(),
            )
        };
        unsafe { entry.setTarget(Some(&target)) };
        menu.addItem(&entry);
    }
    item.setMenu(Some(&menu));
    if CLOSER.get().is_none() {
        let closer = menu_closer().ok_or("常駐アイコンのメニューを閉じる仕組みを作れません")?;
        let _ = CLOSER.set(closer);
    }
    STATUS.with(|slot| {
        *slot.borrow_mut() = Some(StatusItem {
            item,
            menu,
            _target: target,
        })
    });
    Ok(())
}

pub(crate) fn remove() {
    if let Some(status) = STATUS.with(|slot| slot.borrow_mut().take()) {
        NSStatusBar::systemStatusBar().removeStatusItem(&status.item);
    }
}

/// 開いているメニューを閉じ、待ちループに戻す。どのスレッドから呼んでもよい
pub(crate) fn close_menu() {
    if let Some(closer) = CLOSER.get() {
        closer.source.signal();
        closer.run_loop.wake_up();
    }
}

fn menu_closer() -> Option<MenuCloser> {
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
        perform: Some(cancel_tracking),
    };
    let source = unsafe { CFRunLoopSource::new(None, 0, &mut context) }?;
    let run_loop = CFRunLoop::main()?;
    // メニューの追跡中に回るモードも含める
    run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    Some(MenuCloser { source, run_loop })
}

unsafe extern "C-unwind" fn cancel_tracking(_info: *mut c_void) {
    STATUS.with(|slot| {
        if let Ok(slot) = slot.try_borrow() {
            if let Some(status) = slot.as_ref() {
                status.menu.cancelTrackingWithoutAnimation();
            }
        }
    });
}

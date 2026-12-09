//! overlay.rs の窓の部分の macOS 版。本家の UpdateLayeredWindow の代わりに、前面を奪わずマウスを素通しする
//! NSPanel の CALayer へ、描いた画素を CGImage にして渡す。AppKit の窓はメインスレッドでしか扱えないので、
//! 窓はメインスレッドの thread_local に置き、ほかのスレッドから呼ばれた tick は何もしない。
//! `tick` は本家の `tick` から常駐アイコンとキャレットの近くに出す部分を除いたもの。

use super::{
    caption_lock, caption_masks, ease_out, lock, px_of_scale, recording_second, redraw_needed,
    render_frame, rich_settling, Canvas, CaptionMasks, Mode, Palette, Visuals, DIRTY, FADE_IN,
    FADE_OUT, FRAME, FRAME_CANVAS, RECT,
};
use crate::window_macos::WindowHandle;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSPanel, NSScreen,
    NSStatusWindowLevel, NSView, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CFData, CFRetained, CFString};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID, CGBitmapInfo,
    CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGWindowListCopyWindowInfo, CGWindowListOption,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CALayer, CATransaction};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

struct Panel {
    window: Retained<NSPanel>,
    layer: Retained<CALayer>,
    /// CGImage に写す前の BGRA。毎回の確保を避けるために使い回す
    bytes: Vec<u8>,
    presented: Option<Presented>,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

/// 最後に画面へ出した HUD。mac_hud_probe が CGWindowList と照らし合わせ、転送の時間を測るのに使う
#[derive(Clone, Copy, Debug)]
pub struct Presented {
    pub window_number: isize,
    pub width_px: i32,
    pub height_px: i32,
    pub scale: f32,
    pub opacity: f32,
    /// CGImage を作り始めてから CALayer に渡し終えるまで
    pub transfer: Duration,
    /// create から数えた、出した回数
    pub frames: u64,
}

pub fn presented() -> Option<Presented> {
    PANEL.with(|slot| slot.borrow().as_ref().and_then(|panel| panel.presented))
}

pub fn hwnd() -> WindowHandle {
    WindowHandle
}

/// 本家は窓で知らせる。Mac 版はまだ .app の形で配っていないので、起動したターミナルと利用記録に書く
pub fn show_error(message: &str) {
    eprintln!("OpenHinoVoice: {message}");
    crate::usage::log("error", serde_json::json!({ "message": message }));
}

pub fn remove_tray() {
    crate::status_item_macos::remove();
}

pub fn create() -> Result<WindowHandle, String> {
    let mtm = MainThreadMarker::new().ok_or("HUD の窓はメインスレッドで作ります")?;
    // 常駐アプリとして、Dock に出さず、前面にもならない
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let window = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0)),
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { window.setReleasedWhenClosed(false) };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    // 影は画素に描いてある
    window.setHasShadow(false);
    window.setIgnoresMouseEvents(true);
    window.setHidesOnDeactivate(false);
    window.setBecomesKeyOnlyIfNeeded(true);
    window.setExcludedFromWindowsMenu(true);
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setLevel(NSStatusWindowLevel);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    // 先に層を渡してから wantsLayer にすると、AppKit が中身を描き換えない層になる
    let layer = CALayer::new();
    layer.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResize });
    let view = NSView::new(mtm);
    view.setLayer(Some(&layer));
    view.setWantsLayer(true);
    window.setContentView(Some(&view));
    crate::status_item_macos::install(mtm)?;
    PANEL.with(|slot| {
        *slot.borrow_mut() = Some(Panel {
            window,
            layer,
            bytes: Vec::new(),
            presented: None,
        })
    });
    Ok(WindowHandle)
}

/// メインループから毎回呼ぶ。アニメーション中だけ描き直す
pub fn tick() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    let mut o = lock();
    if !o.visible || o.last_frame.elapsed() < FRAME {
        return;
    }
    if !redraw_needed(
        o.mode.as_ref(),
        o.fade_settled,
        o.hiding_since.is_some(),
        DIRTY.swap(false, Ordering::AcqRel),
        o.motion_allowed,
        rich_settling(o.mode.as_ref(), o.style, o.mode_started.elapsed()),
    ) {
        return;
    }
    o.last_frame = Instant::now();
    let fade = match o.hiding_since {
        Some(since) => {
            let p = since.elapsed().as_secs_f32() / FADE_OUT.as_secs_f32();
            if p >= 1.0 {
                o.visible = false;
                o.hiding_since = None;
                o.mode = None;
                PANEL.with(|slot| {
                    if let Some(panel) = slot.borrow().as_ref() {
                        panel.window.orderOut(None);
                    }
                });
                return;
            }
            1.0 - ease_out(p)
        }
        None if !o.motion_allowed => 1.0,
        None => ease_out((o.shown_at.elapsed().as_secs_f32() / FADE_IN.as_secs_f32()).min(1.0)),
    };
    o.fade_settled = !o.motion_allowed || o.shown_at.elapsed() >= FADE_IN;
    o.displayed_recording_second = recording_second(o.mode.as_ref());
    let Some(mode) = o.mode.as_ref() else { return };
    let (work, scale, level, palette) = (o.work, o.scale, o.level, o.palette);
    let caption_guard = caption_lock();
    let caption = caption_guard
        .as_ref()
        .filter(|(confirmed, partial)| !confirmed.trim().is_empty() || !partial.trim().is_empty());
    let masks_guard = caption.map(|(confirmed, partial)| {
        let font_px = px_of_scale(o.scale, 13.0);
        let max_w = px_of_scale(o.scale, 520.0)
            .min((work.right - work.left - px_of_scale(o.scale, 44.0)).max(1));
        let mut guard = super::CAPTION_MASKS
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let reusable = guard.as_ref().is_some_and(|m| {
            m.key.0 == *confirmed && m.key.1 == *partial && m.font_px == font_px && m.max_w == max_w
        });
        if !reusable {
            *guard = Some(unsafe { caption_masks(confirmed, partial, font_px, max_w) });
        }
        guard
    });
    let masks = masks_guard.as_ref().map(|g| g.as_ref().unwrap());
    let visuals = Visuals {
        style: o.style,
        animate: o.motion_allowed,
        elapsed: o.mode_started.elapsed(),
        recording_elapsed: match mode {
            Mode::Recording { started, .. } | Mode::Editing { started, .. } => started.elapsed(),
            _ => Duration::ZERO,
        },
    };
    present(mode, &palette, work, scale, level, fade, masks, visuals);
}

#[allow(clippy::too_many_arguments)]
fn present(
    mode: &Mode,
    pal: &Palette,
    work: RECT,
    s: f32,
    level: f32,
    fade: f32,
    masks: Option<&CaptionMasks>,
    visuals: Visuals,
) {
    PANEL.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(panel) = slot.as_mut() else { return };
        let frame = unsafe { render_frame(mode, pal, work, s, level, masks, visuals) };
        let (w, h) = (frame.canvas.w, frame.canvas.h);
        // 帯は画面の上端の中央。出るときは上から少し降りてくる
        let drop = px_of_scale(s, 8.0) as f32 * (1.0 - fade);
        let (x, y) = place(work, w, h, s, drop as i32);
        let started = Instant::now();
        let image = cg_image(&frame.canvas, &mut panel.bytes);
        let rect = panel_frame(x, y, w, h, f64::from(s), primary_height(panel.window.mtm()));
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if panel.window.frame() != rect {
            panel.window.setFrame_display(rect, false);
        }
        let contents = image.as_deref().map(|image| {
            let object: &AnyObject = unsafe { &*(image as *const CGImage).cast() };
            object
        });
        unsafe { panel.layer.setContents(contents) };
        panel.layer.setContentsScale(f64::from(s));
        panel.layer.setOpacity(fade);
        CATransaction::commit();
        if !panel.window.isVisible() {
            panel.window.orderFrontRegardless();
        }
        let transfer = started.elapsed();
        panel.presented = Some(Presented {
            window_number: panel.window.windowNumber(),
            width_px: w,
            height_px: h,
            scale: s,
            opacity: fade,
            transfer,
            frames: panel.presented.map_or(0, |p| p.frames) + 1,
        });
        FRAME_CANVAS.with(|slot| *slot.borrow_mut() = Some(frame.canvas));
    });
}

/// 乗算済みの BGRA を、本家の blit と同じ丸めで 8 ビットにして CGImage にする
fn cg_image(canvas: &Canvas, bytes: &mut Vec<u8>) -> Option<CFRetained<CGImage>> {
    bytes.clear();
    bytes.extend(
        canvas
            .px
            .iter()
            .flat_map(|p| p.map(|value| (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)),
    );
    let data = CFData::from_bytes(bytes);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    unsafe {
        CGImage::new(
            canvas.w as usize,
            canvas.h as usize,
            8,
            32,
            canvas.w as usize * 4,
            Some(&space),
            CGBitmapInfo(
                CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0,
            ),
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

/// 画面の上端の中央から drop だけ上に置き、作業領域に収める。座標は左上を原点にした画素
fn place(work: RECT, w: i32, h: i32, s: f32, drop: i32) -> (i32, i32) {
    super::clamp_to_work_area(
        work.left + ((work.right - work.left) - w) / 2,
        work.top + px_of_scale(s, 4.0) - drop,
        w,
        h,
        work,
    )
}

/// AppKit の座標（主画面の左下が原点、上向き、ポイント）の画面の領域を、本家と同じ左上が原点の画素にする
fn work_area(visible: NSRect, primary_height: f64, scale: f64) -> RECT {
    let top = primary_height - (visible.origin.y + visible.size.height);
    RECT {
        left: (visible.origin.x * scale).round() as i32,
        top: (top * scale).round() as i32,
        right: ((visible.origin.x + visible.size.width) * scale).round() as i32,
        bottom: ((top + visible.size.height) * scale).round() as i32,
    }
}

/// work_area の逆。左上が原点の画素の位置と大きさを、AppKit の窓の枠にする
fn panel_frame(x: i32, y: i32, w: i32, h: i32, scale: f64, primary_height: f64) -> NSRect {
    let (w, h) = (f64::from(w) / scale, f64::from(h) / scale);
    NSRect::new(
        NSPoint::new(
            f64::from(x) / scale,
            primary_height - f64::from(y) / scale - h,
        ),
        NSSize::new(w, h),
    )
}

fn primary_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |screen| screen.frame().size.height)
}

/// 前面のアプリのいちばん手前の通常の窓がある画面の作業領域と倍率。窓がなければ主画面（本家の MONITOR_DEFAULTTOPRIMARY）。
/// メインスレッドの外では画面を読めないので、大きさのない領域を返す
pub(super) unsafe fn anchor_monitor() -> (RECT, f32) {
    let Some(mtm) = MainThreadMarker::new() else {
        return (RECT::default(), 1.0);
    };
    let screens = NSScreen::screens(mtm);
    let Some(primary) = screens.firstObject() else {
        return (RECT::default(), 1.0);
    };
    let primary_h = primary.frame().size.height;
    let frames: Vec<NSRect> = screens.iter().map(|screen| screen.frame()).collect();
    let screen = front_window_bounds()
        .and_then(|bounds| screen_for(bounds, &frames, primary_h))
        .map(|index| screens.objectAtIndex(index))
        .unwrap_or(primary);
    let scale = screen.backingScaleFactor();
    (
        work_area(screen.visibleFrame(), primary_h, scale),
        scale as f32,
    )
}

/// 窓（左上が原点のポイント）といちばん広く重なる画面の番号
fn screen_for(window: NSRect, screens: &[NSRect], primary_height: f64) -> Option<usize> {
    let overlap = |screen: &NSRect| {
        let top = primary_height - (screen.origin.y + screen.size.height);
        let w = (window.origin.x + window.size.width).min(screen.origin.x + screen.size.width)
            - window.origin.x.max(screen.origin.x);
        let h = (window.origin.y + window.size.height).min(top + screen.size.height)
            - window.origin.y.max(top);
        w.max(0.0) * h.max(0.0)
    };
    screens
        .iter()
        .enumerate()
        .map(|(index, screen)| (index, overlap(screen)))
        .filter(|(_, area)| *area > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

/// 前面のアプリのいちばん手前の通常の層の窓の枠。窓の名前は読まないので画面収録の権限は要らない
fn front_window_bounds() -> Option<NSRect> {
    let pid = i64::from(
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()?
            .processIdentifier(),
    );
    let list = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    )?;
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
    windows.iter().find_map(|window| {
        let owner = number(&window, key(unsafe { kCGWindowOwnerPID }))?;
        let layer = number(&window, key(unsafe { kCGWindowLayer }))?;
        if owner as i64 != pid || layer != 0.0 {
            return None;
        }
        let bounds = window
            .objectForKey(key(unsafe { kCGWindowBounds }))?
            .downcast::<NSDictionary>()
            .ok()?;
        let bounds: &NSDictionary<NSString, AnyObject> =
            unsafe { &*(Retained::as_ptr(&bounds)).cast() };
        let field = |name: &str| number(bounds, &NSString::from_str(name));
        Some(NSRect::new(
            NSPoint::new(field("X")?, field("Y")?),
            NSSize::new(field("Width")?, field("Height")?),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }

    fn inside(inner: NSRect, outer: NSRect) -> bool {
        inner.origin.x >= outer.origin.x
            && inner.origin.y >= outer.origin.y
            && inner.origin.x + inner.size.width <= outer.origin.x + outer.size.width
            && inner.origin.y + inner.size.height <= outer.origin.y + outer.size.height
    }

    /// 主画面 1920x1080（メニューバー 25pt、Dock 下）、左上に Retina の外部画面、右に縦置きの画面
    const PRIMARY_H: f64 = 1080.0;

    fn screens() -> Vec<(NSRect, NSRect, f64)> {
        vec![
            (
                rect(0.0, 0.0, 1920.0, 1080.0),
                rect(0.0, 70.0, 1920.0, 985.0),
                1.0,
            ),
            (
                rect(-1512.0, 600.0, 1512.0, 982.0),
                rect(-1512.0, 600.0, 1512.0, 949.0),
                2.0,
            ),
            (
                rect(1920.0, -400.0, 1080.0, 1920.0),
                rect(1920.0, -400.0, 1080.0, 1895.0),
                1.0,
            ),
        ]
    }

    #[test]
    fn the_hud_stays_inside_the_visible_frame_of_every_screen() {
        for (_, visible, scale) in screens() {
            let work = work_area(visible, PRIMARY_H, scale);
            for (w, h) in [(250, 60), (900, 140), (5000, 3000)] {
                let (w, h) = ((w as f64 * scale) as i32, (h as f64 * scale) as i32);
                for drop in [0, 16] {
                    let (x, y) = place(work, w, h, scale as f32, drop);
                    let frame = panel_frame(x, y, w, h, scale, PRIMARY_H);
                    let fits = w as f64 / scale <= visible.size.width
                        && h as f64 / scale <= visible.size.height;
                    if fits {
                        assert!(inside(frame, visible), "{frame:?} は {visible:?} の外");
                    } else {
                        // 収まらない大きさは左上をそろえる
                        assert_eq!(frame.origin.x, visible.origin.x);
                        assert_eq!(
                            frame.origin.y + frame.size.height,
                            visible.origin.y + visible.size.height
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_hud_is_centered_just_below_the_top_of_the_visible_frame() {
        for (_, visible, scale) in screens() {
            let work = work_area(visible, PRIMARY_H, scale);
            let (w, h) = ((250.0 * scale) as i32, (60.0 * scale) as i32);
            let (x, y) = place(work, w, h, scale as f32, 0);
            let frame = panel_frame(x, y, w, h, scale, PRIMARY_H);
            let center = frame.origin.x + frame.size.width / 2.0;
            assert!((center - (visible.origin.x + visible.size.width / 2.0)).abs() <= 1.0);
            let gap = visible.origin.y + visible.size.height - (frame.origin.y + frame.size.height);
            assert_eq!(gap, 4.0, "{frame:?}");
            assert_eq!((frame.size.width, frame.size.height), (250.0, 60.0));
        }
    }

    #[test]
    fn the_work_area_round_trips_through_the_panel_frame() {
        for (_, visible, scale) in screens() {
            let work = work_area(visible, PRIMARY_H, scale);
            let frame = panel_frame(
                work.left,
                work.top,
                work.right - work.left,
                work.bottom - work.top,
                scale,
                PRIMARY_H,
            );
            assert_eq!(frame, visible);
        }
    }

    #[test]
    fn the_screen_is_the_one_that_holds_most_of_the_front_window() {
        let frames: Vec<NSRect> = screens().into_iter().map(|(frame, _, _)| frame).collect();
        // 左上が原点のポイント。外部画面の上端は 1080 - (600 + 982) = -502
        let on_primary = rect(100.0, 100.0, 800.0, 600.0);
        let on_external = rect(-1400.0, -400.0, 800.0, 600.0);
        let straddling = rect(-200.0, 100.0, 800.0, 300.0);
        let on_portrait = rect(2000.0, 900.0, 600.0, 600.0);
        let nowhere = rect(10000.0, 10000.0, 100.0, 100.0);
        assert_eq!(screen_for(on_primary, &frames, PRIMARY_H), Some(0));
        assert_eq!(screen_for(on_external, &frames, PRIMARY_H), Some(1));
        assert_eq!(screen_for(straddling, &frames, PRIMARY_H), Some(0));
        assert_eq!(screen_for(on_portrait, &frames, PRIMARY_H), Some(2));
        assert_eq!(screen_for(nowhere, &frames, PRIMARY_H), None);
    }
}

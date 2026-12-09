//! overlay.rs の文字と配色の macOS 版。文字は CoreText で白く描き、その濃さを本家と同じ TextMask にする。
//! 配色と動きは、本家がレジストリと SystemParametersInfo から読む値を AppKit から読む

use super::{Palette, Rgb, TextMask};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSWorkspace};
use objc2_core_foundation::{
    CFAttributedString, CFBoolean, CFDictionary, CFRange, CFRetained, CFString, CFType,
};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo};
use objc2_core_text::{
    kCTFontAttributeName, kCTForegroundColorFromContextAttributeName, CTFont, CTLine,
    CTLineTruncationType, CTTypesetter,
};
use objc2_foundation::NSArray;

/// 本家の Yu Gothic UI にあたる日本語の書体。太さは本家の 400 と 600 に合わせる
const REGULAR: &str = "HiraginoSans-W3";
const BOLD: &str = "HiraginoSans-W6";

struct Font {
    font: CFRetained<CTFont>,
    ascent: f64,
    line_h: i32,
    /// 折り返した行の間隔。行の間には書体の leading を空ける
    pitch: i32,
}

fn font(px_height: i32, bold: bool) -> Font {
    let name = CFString::from_static_str(if bold { BOLD } else { REGULAR });
    let font = unsafe { CTFont::with_name(&name, f64::from(px_height), std::ptr::null()) };
    let (ascent, descent, leading) = unsafe { (font.ascent(), font.descent(), font.leading()) };
    Font {
        line_h: (ascent + descent).ceil().max(1.0) as i32,
        pitch: (ascent + descent + leading).ceil().max(1.0) as i32,
        ascent,
        font,
    }
}

fn attributed(text: &str, font: &CTFont) -> CFRetained<CFAttributedString> {
    let (font_key, color_key) = unsafe {
        (
            kCTFontAttributeName,
            kCTForegroundColorFromContextAttributeName,
        )
    };
    let keys: [&CFString; 2] = [font_key, color_key];
    let values: [&CFType; 2] = [font.as_ref(), CFBoolean::new(true).as_ref()];
    let attributes = CFDictionary::from_slices(&keys, &values);
    unsafe {
        CFAttributedString::new(
            None,
            Some(&CFString::from_str(text)),
            Some(attributes.as_opaque()),
        )
    }
    .expect("CFAttributedString を作れません")
}

fn line_width(line: &CTLine) -> f64 {
    unsafe {
        line.typographic_bounds(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) - line.trailing_whitespace_width()
    }
}

/// 黒地に白で描いた 8 ビットの灰色の画像を、上の行から順に返す
fn rasterize(w: i32, h: i32, lines: &[CFRetained<CTLine>], font: &Font) -> Vec<u8> {
    let mut cov = vec![0u8; (w * h) as usize];
    let space = CGColorSpace::new_device_gray();
    let context = unsafe {
        CGBitmapContextCreate(
            cov.as_mut_ptr().cast(),
            w as usize,
            h as usize,
            8,
            w as usize,
            space.as_deref(),
            CGImageAlphaInfo::None.0,
        )
    };
    if let Some(context) = context {
        // 線を太らせる処理を切り、本家の ANTIALIASED_QUALITY と同じく濃淡だけにする
        CGContext::set_should_smooth_fonts(Some(&context), false);
        CGContext::set_gray_fill_color(Some(&context), 1.0, 1.0);
        for (row, line) in lines.iter().enumerate() {
            let baseline = f64::from(h) - f64::from(font.pitch) * row as f64 - font.ascent;
            CGContext::set_text_position(Some(&context), 0.0, baseline);
            unsafe { line.draw(&context) };
        }
    }
    cov
}

/// 1 行の文字。max_w に収まらなければ末尾を「…」にする
pub(super) fn render_text(text: &str, px_height: i32, bold: bool, max_w: i32) -> TextMask {
    if text.is_empty() {
        return TextMask {
            w: 0,
            h: 0,
            cov: Vec::new(),
        };
    }
    let max_w = max_w.max(1);
    let font = font(px_height, bold);
    let line = unsafe { CTLine::with_attributed_string(&attributed(text, &font.font)) };
    let line = if line_width(&line) > f64::from(max_w) {
        let token = unsafe { CTLine::with_attributed_string(&attributed("…", &font.font)) };
        unsafe { line.truncated_line(f64::from(max_w), CTLineTruncationType::End, Some(&token)) }
            .unwrap_or(line)
    } else {
        line
    };
    let w = (line_width(&line).ceil() as i32).clamp(1, max_w);
    let h = font.line_h;
    let cov = rasterize(w, h, &[line], &font);
    TextMask { w, h, cov }
}

/// 折り返して描いた文字。長い文章は下から max_lines 行だけを残す（古い行は上へ送る）
pub(super) fn render_text_wrapped(
    text: &str,
    px_height: i32,
    max_w: i32,
    max_lines: usize,
) -> TextMask {
    if text.is_empty() {
        return TextMask {
            w: 0,
            h: 0,
            cov: Vec::new(),
        };
    }
    let max_w = max_w.max(1);
    let font = font(px_height, false);
    let typesetter = unsafe { CTTypesetter::with_attributed_string(&attributed(text, &font.font)) };
    let length = text.encode_utf16().count() as isize;
    let mut lines = Vec::new();
    let mut start = 0;
    while start < length {
        let count = unsafe { typesetter.suggest_line_break(start, f64::from(max_w)) };
        if count <= 0 {
            break;
        }
        lines.push(unsafe {
            typesetter.line(CFRange {
                location: start,
                length: count,
            })
        });
        start += count;
    }
    let w = (lines
        .iter()
        .map(|line| line_width(line))
        .fold(0.0, f64::max)
        .ceil() as i32)
        .clamp(1, max_w);
    let visible = lines.split_off(lines.len().saturating_sub(max_lines.max(1)));
    let h = font.line_h + font.pitch * (visible.len().max(1) as i32 - 1);
    let cov = rasterize(w, h, &visible, &font);
    TextMask { w, h, cov }
}

/// 本家のハイコントラストにあたる「コントラストを上げる」
pub(super) fn high_contrast_enabled() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldIncreaseContrast()
}

pub(super) fn system_motion_enabled() -> bool {
    !NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// NSApp はメインスレッドでしか読めない。ほかのスレッドでは、本家がレジストリを読めないときと同じく明るい方にする
pub(super) fn uses_light_theme() -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return true;
    };
    let (aqua, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    NSApplication::sharedApplication(mtm)
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[aqua, dark]))
        .is_none_or(|name| *name != *dark)
}

/// 本家はハイコントラストの窓の色を読む。macOS にはその設定がないので、明暗に合わせて白と黒にする
pub(super) fn system_palette() -> Palette {
    let (background, foreground) = if uses_light_theme() {
        (Rgb(255, 255, 255), Rgb(0, 0, 0))
    } else {
        (Rgb(0, 0, 0), Rgb(255, 255, 255))
    };
    Palette {
        bg: background,
        bg_alpha: 1.0,
        edge: foreground,
        edge_alpha: 1.0,
        fg: foreground,
        red: foreground,
        amber: foreground,
        shadow_alpha: 0.0,
        high_contrast: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ink(mask: &TextMask) -> u64 {
        mask.cov.iter().map(|&value| u64::from(value)).sum()
    }

    #[test]
    fn japanese_text_is_drawn_inside_its_mask() {
        let mask = render_text("認識中 Enter 確定", 13, false, 440);
        assert_eq!(mask.cov.len(), (mask.w * mask.h) as usize);
        assert!(mask.w > 13 && mask.h >= 13, "{}x{}", mask.w, mask.h);
        assert!(mask.cov.iter().any(|&value| value > 200));
        assert!(mask.cov.iter().any(|&value| value == 0));
    }

    #[test]
    fn long_text_does_not_exceed_the_maximum_width() {
        let text = "入力できません。トレイからテキストを回収できます".repeat(4);
        for max_w in [1, 40, 120, 300] {
            let single = render_text(&text, 13, true, max_w);
            assert!(single.w <= max_w, "{} > {max_w}", single.w);
            let wrapped = render_text_wrapped(&text, 13, max_w, 2);
            assert!(wrapped.w <= max_w, "{} > {max_w}", wrapped.w);
        }
        let truncated = render_text(&text, 13, false, 120);
        assert!(ink(&truncated) > 0);
        let two = render_text_wrapped(&text, 13, 120, 2);
        let one = render_text_wrapped(&text, 13, 120, 1);
        assert!(
            two.h > one.h * 2 && two.h < one.h * 3,
            "{} / {}",
            two.h,
            one.h
        );
    }

    #[test]
    fn bold_text_is_darker_than_regular_text() {
        let regular = render_text("整形中 1:05", 13, false, 440);
        let bold = render_text("整形中 1:05", 13, true, 440);
        assert!(
            ink(&bold) > ink(&regular),
            "{} <= {}",
            ink(&bold),
            ink(&regular)
        );
    }

    #[test]
    fn empty_text_has_no_pixels() {
        let mask = render_text("", 13, false, 440);
        assert_eq!((mask.w, mask.h, mask.cov.len()), (0, 0, 0));
        let mask = render_text_wrapped("", 13, 440, 2);
        assert_eq!((mask.w, mask.h, mask.cov.len()), (0, 0, 0));
    }
}

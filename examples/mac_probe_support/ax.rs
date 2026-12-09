//! 入力先アプリの、いまフォーカスのある入力欄の本文をアクセシビリティ API で読む。
//! AppleScript より 1 桁以上速いので、貼られるまでの時間を測るのに使う。アクセシビリティの権限が要る

use objc2_core_foundation::{CFRetained, CFString, CFType};
use std::ffi::c_void;
use std::ptr::NonNull;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> *mut CFType;
    fn AXUIElementCopyAttributeValue(
        element: &CFType,
        attribute: &CFString,
        value: *mut *mut c_void,
    ) -> i32;
}

pub fn attribute(element: &CFType, name: &str) -> Result<CFRetained<CFType>, String> {
    let mut value = std::ptr::null_mut();
    let error =
        unsafe { AXUIElementCopyAttributeValue(element, &CFString::from_str(name), &mut value) };
    let value = NonNull::new(value.cast::<CFType>())
        .filter(|_| error == 0)
        .ok_or_else(|| format!("{name} を読めません（AXError {error}）"))?;
    Ok(unsafe { CFRetained::from_raw(value) })
}

pub fn application(pid: u32) -> Result<CFRetained<CFType>, String> {
    let app = NonNull::new(unsafe { AXUIElementCreateApplication(pid as i32) })
        .ok_or("アプリのアクセシビリティの要素を作れません")?;
    Ok(unsafe { CFRetained::from_raw(app) })
}

pub fn focused_text(pid: u32) -> Result<String, String> {
    let app = application(pid)?;
    let focused = attribute(&app, "AXFocusedUIElement")?;
    let value = attribute(&focused, "AXValue")?;
    value
        .downcast_ref::<CFString>()
        .map(|text| text.to_string())
        .ok_or_else(|| "フォーカスのある要素の値が文字列ではありません".into())
}

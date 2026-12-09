//! 常駐アイコン（NSStatusItem）のメニューを、アクセシビリティ API で開いて項目を押す。アクセシビリティの権限が要る。
//! メニューが開いているかは、呼び出し側が CGWindowList で NSPopUpMenuWindowLevel の窓を見て確かめる

use super::ax::{application, attribute};
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType, Type};

/// AppKit の NSPopUpMenuWindowLevel。開いたメニューの窓はこの階層に出る
pub const MENU_LAYER: isize = 101;
/// 押した先のアプリがメニューの追跡に入ると応答が遅れるので、待たずに戻る。押せたかは窓で確かめる
const MESSAGING_TIMEOUT_SECONDS: f32 = 1.0;
const AX_ERROR_CANNOT_COMPLETE: i32 = -25204;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementPerformAction(element: &CFType, action: &CFString) -> i32;
    fn AXUIElementSetMessagingTimeout(element: &CFType, seconds: f32) -> i32;
}

fn children(element: &CFType) -> Vec<CFRetained<CFType>> {
    let Ok(children) = attribute(element, "AXChildren") else {
        return Vec::new();
    };
    let Some(children) = children.downcast_ref::<CFArray>() else {
        return Vec::new();
    };
    (0..children.count())
        .filter_map(|index| {
            let child = unsafe { children.value_at_index(index) }.cast::<CFType>();
            unsafe { child.as_ref() }.map(|child| child.retain())
        })
        .collect()
}

fn title(element: &CFType) -> Option<String> {
    attribute(element, "AXTitle")
        .ok()?
        .downcast_ref::<CFString>()
        .map(|title| title.to_string())
}

fn press(element: &CFType) -> Result<(), String> {
    unsafe { AXUIElementSetMessagingTimeout(element, MESSAGING_TIMEOUT_SECONDS) };
    match unsafe { AXUIElementPerformAction(element, &CFString::from_str("AXPress")) } {
        0 | AX_ERROR_CANNOT_COMPLETE => Ok(()),
        error => Err(format!("AXPress が失敗しました（AXError {error}）")),
    }
}

fn status_item(pid: u32) -> Result<CFRetained<CFType>, String> {
    let app = application(pid)?;
    let bar = attribute(&app, "AXExtrasMenuBar")?;
    children(&bar)
        .into_iter()
        .next()
        .ok_or_else(|| "メニューバーに常駐アイコンがありません".into())
}

fn items(pid: u32) -> Result<Vec<CFRetained<CFType>>, String> {
    let item = status_item(pid)?;
    let items: Vec<_> = children(&item)
        .iter()
        .flat_map(|menu| children(menu))
        .collect();
    if items.is_empty() {
        return Err("常駐アイコンのメニューの項目を読めません".into());
    }
    Ok(items)
}

pub fn open(pid: u32) -> Result<(), String> {
    let item = status_item(pid)?;
    press(&item)
}

/// 開いているメニューの項目の題
pub fn titles(pid: u32) -> Result<Vec<String>, String> {
    Ok(items(pid)?.iter().filter_map(|item| title(item)).collect())
}

/// 開いているメニューから、題が name の項目を押す
pub fn choose(pid: u32, name: &str) -> Result<(), String> {
    let item = items(pid)?
        .into_iter()
        .find(|item| title(item).as_deref() == Some(name))
        .ok_or_else(|| format!("メニューに「{name}」がありません"))?;
    press(&item)
}

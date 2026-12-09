//! mac_paste_probe と mac_core_probe が共有する、クリップボードの写しと印。
//! 利用者の元のクリップボードは、触る前に全部写し、終わったら戻す。

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString};

pub const MARKER_TYPE: &str = "com.openhinovoice.e2e.marker";

pub type Items = Vec<Vec<(Retained<NSString>, Retained<NSData>)>>;

pub fn save_clipboard(pasteboard: &NSPasteboard) -> Result<Items, String> {
    let items = pasteboard
        .pasteboardItems()
        .ok_or("クリップボードの項目一覧を取得できません")?;
    items
        .iter()
        .map(|item| {
            item.types()
                .iter()
                .map(|data_type| {
                    let data = item
                        .dataForType(&data_type)
                        .ok_or_else(|| format!("形式 {data_type} を読み取れません"))?;
                    Ok((data_type, data))
                })
                .collect()
        })
        .collect()
}

/// 書いた後の変更回数を返す
pub fn write_clipboard(pasteboard: &NSPasteboard, items: &Items) -> isize {
    let items: Vec<Retained<NSPasteboardItem>> = items
        .iter()
        .map(|entries| {
            let item = NSPasteboardItem::new();
            for (data_type, data) in entries {
                item.setData_forType(data, data_type);
            }
            item
        })
        .collect();
    let objects: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
        .iter()
        .map(|item| ProtocolObject::from_ref(&**item))
        .collect();
    pasteboard.clearContents();
    if !objects.is_empty() {
        pasteboard.writeObjects(&NSArray::from_slice(&objects));
    }
    pasteboard.changeCount()
}

pub fn holds_marker(pasteboard: &NSPasteboard, marker: &str) -> bool {
    let text = pasteboard
        .stringForType(unsafe { NSPasteboardTypeString })
        .map(|s| s.to_string());
    let data = pasteboard
        .dataForType(&NSString::from_str(MARKER_TYPE))
        .map(|data| data.to_vec());
    text.as_deref() == Some(marker) && data.as_deref() == Some(marker.as_bytes())
}

pub fn marker_items(marker: &str) -> Items {
    vec![vec![
        (
            NSString::from_str(&unsafe { NSPasteboardTypeString }.to_string()),
            NSData::with_bytes(marker.as_bytes()),
        ),
        (
            NSString::from_str(MARKER_TYPE),
            NSData::with_bytes(marker.as_bytes()),
        ),
    ]]
}

//! 確認用プログラムが共有する、クリップボードの写しと印。
//! 利用者の元のクリップボードは、触る前に全部写してファイルにも残し、終わったら戻してファイルを消す。
//! 途中で落ちて戻せなかったときは、次に動いた確認用プログラムが recover_stale でファイルから戻す。

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString};
use std::ffi::CStr;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;

pub const MARKER_TYPE: &str = "com.openhinovoice.e2e.marker";
const BACKUP_MAGIC: &[u8] = b"OHVCLIP1";
const BACKUP_PREFIX: &str = "clipboard-";

pub type Items = Vec<Vec<(Retained<NSString>, Retained<NSData>)>>;

/// 利用者の元のクリップボード。restore か forget を呼ぶまで、写しのファイルが残る
pub struct Saved {
    items: Items,
    file: PathBuf,
}

impl Saved {
    /// 元のクリップボードに戻し、写しのファイルを消す
    pub fn restore(&self, pasteboard: &NSPasteboard) {
        write_clipboard(pasteboard, &self.items);
        self.forget();
    }

    /// 戻さずに写しのファイルだけを消す。実行中に利用者が新しくコピーしたとき
    pub fn forget(&self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

pub fn save_clipboard(pasteboard: &NSPasteboard) -> Result<Saved, String> {
    let items = read_items(pasteboard)?;
    let file = backup_dir()?.join(format!("{BACKUP_PREFIX}{}", std::process::id()));
    write_backup(&file, &items).map_err(|e| {
        format!(
            "クリップボードの写しを {} に書けません: {e}",
            file.display()
        )
    })?;
    Ok(Saved { items, file })
}

fn read_items(pasteboard: &NSPasteboard) -> Result<Items, String> {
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

/// 前に落ちた確認用プログラムが残した写しを片付ける。クリップボードにまだ印があれば写しから戻す。
/// 利用者がその後に別の内容をコピーしていれば戻さず、写しのファイルを残して場所を知らせる
pub fn recover_stale() {
    let Ok(dir) = backup_dir() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.path();
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(BACKUP_PREFIX))
            .and_then(|pid| pid.parse::<i32>().ok())
        else {
            continue;
        };
        if pid == std::process::id() as i32 || unsafe { libc::kill(pid, 0) } == 0 {
            continue;
        }
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            let saved = match read_backup(&file) {
                Ok(items) => items,
                Err(e) => {
                    eprintln!(
                        "前の実行のクリップボードの写し {} を読めません: {e}",
                        file.display()
                    );
                    return;
                }
            };
            let current = read_items(&pasteboard).ok();
            if current
                .as_ref()
                .is_some_and(|current| same_items(current, &saved))
            {
                let _ = std::fs::remove_file(&file);
            } else if pasteboard
                .dataForType(&NSString::from_str(MARKER_TYPE))
                .is_some()
            {
                write_clipboard(&pasteboard, &saved);
                let _ = std::fs::remove_file(&file);
                println!(
                    "前の実行（pid {pid}）が途中で終わり、クリップボードに確認用の印が残っていたため、元のクリップボードを写しから戻しました"
                );
            } else {
                eprintln!(
                    "前の実行（pid {pid}）のクリップボードの写しが {} に残っています。その後に別の内容がコピーされているため、戻していません",
                    file.display()
                );
            }
        });
    }
}

fn same_items(a: &Items, b: &Items) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.len() == b.len()
                && a.iter().zip(b).all(|((at, ad), (bt, bd))| {
                    at.to_string() == bt.to_string() && ad.to_vec() == bd.to_vec()
                })
        })
}

/// 利用者の ~/Library/Caches/openhinovoice-e2e。確認用プログラムは HOME を差し替えるので、HOME ではなくアカウントの情報から引く
fn backup_dir() -> Result<PathBuf, String> {
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0 as libc::c_char; 4096];
    let mut found = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if status != 0 || found.is_null() || entry.pw_dir.is_null() {
        return Err("利用者のホームフォルダを引けません".into());
    }
    let home = unsafe { CStr::from_ptr(entry.pw_dir) }
        .to_string_lossy()
        .into_owned();
    let dir = PathBuf::from(home).join("Library/Caches/openhinovoice-e2e");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("{} を作れません: {e}", dir.display()))?;
    Ok(dir)
}

fn write_backup(file: &std::path::Path, items: &Items) -> std::io::Result<()> {
    let mut bytes = BACKUP_MAGIC.to_vec();
    bytes.extend((items.len() as u32).to_le_bytes());
    for entries in items {
        bytes.extend((entries.len() as u32).to_le_bytes());
        for (data_type, data) in entries {
            let name = data_type.to_string();
            bytes.extend((name.len() as u32).to_le_bytes());
            bytes.extend(name.as_bytes());
            let data = data.to_vec();
            bytes.extend((data.len() as u64).to_le_bytes());
            bytes.extend(data);
        }
    }
    let partial = file.with_extension("partial");
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)?;
    out.write_all(&bytes)?;
    out.sync_all()?;
    std::fs::rename(&partial, file)
}

fn read_backup(file: &std::path::Path) -> Result<Items, String> {
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let mut reader = Reader(
        bytes
            .strip_prefix(BACKUP_MAGIC)
            .ok_or("写しの形式が違います")?,
    );
    let mut items = Vec::new();
    for _ in 0..reader.u32()? {
        let mut item = Vec::new();
        for _ in 0..reader.u32()? {
            let name_len = reader.u32()? as usize;
            let name =
                String::from_utf8(reader.take(name_len)?.to_vec()).map_err(|e| e.to_string())?;
            let data_len = u64::from_le_bytes(reader.take(8)?.try_into().unwrap()) as usize;
            item.push((
                NSString::from_str(&name),
                NSData::with_bytes(reader.take(data_len)?),
            ));
        }
        items.push(item);
    }
    Ok(items)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.0.len() < n {
            return Err("写しが途中で切れています".into());
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}

//! paste.rs の macOS 版。公開する名前と引数は本家と同じにしてある。
//! 文字列を NSPasteboard に置いて Cmd+V を送り、入力先が読み取ったら元のクリップボードに戻す。
//! 読み取ったことは、文字列を遅延提供（NSPasteboardItemDataProvider）にしておき、その呼び出しで知る。
//! 型の一覧だけを見る読み手では呼ばれず、2 回目以降の読み取りは pasteboard 側の写しで済むため、
//! 呼び出しは「最初に中身を読んだ」ことを表す。
//! ただし呼び出しは pboard に文字列を渡したことしか表さず、入力先がそれを受け取り終えたかは分からない。
//! すぐ戻すと、pboard が入力先へ渡す前に中身が変わり、入力先の読み取りが失敗して何も貼られないことがある。
//! そこで、入力先のメインスレッドが貼り付けの処理を終えるのを待ってから戻す（wait_until_idle）。
//! macOS のクリップボードには排他がないため、変更回数の確認から clearContents までのごく短い隙は残る。

use crate::lock_macos::FileLock;
use crate::window_macos::WindowHandle;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardItemDataProvider, NSPasteboardType,
    NSPasteboardTypeString, NSPasteboardWriting, NSWorkspace,
};
use objc2_core_foundation::{CFData, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerPID, CGEvent, CGEventFlags, CGEventSource,
    CGEventSourceStateID, CGPreflightPostEventAccess, CGWindowListCopyWindowInfo,
    CGWindowListOption,
};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString,
};
use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SNAPSHOT_MAX_BYTES: usize = 64 * 1024 * 1024;
const SNAPSHOT_MAX_FORMATS: usize = 256;
/// nspasteboard.org の取り決め。対応する履歴アプリはこの型の付いた内容を記録せず、中身も読まない
const TRANSIENT_TYPE: &str = "org.nspasteboard.TransientType";
/// 入力先がまだ読み取っていないことを知らせるまでの時間。本家の復元待ちの警告と同じ
const WARN_AFTER: Duration = Duration::from_secs(2);
/// これだけ待っても読み取られなければ、貼り付けは届かなかったとみなして元に戻す
const GIVE_UP_AFTER: Duration = Duration::from_secs(10);
const KEYCODE_COMMAND: u16 = 55;
const KEYCODE_ANSI_V: u16 = 9;
/// UCKeyTranslate に渡す修飾キーの状態。cmdKey（0x100）を 8 ビット右へずらした値
const COMMAND_KEY_STATE: u32 = 1;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: libc::pid_t) -> *mut CFType;
    fn AXUIElementSetMessagingTimeout(element: &CFType, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: &CFType,
        attribute: &CFString,
        value: *mut *mut CFType,
    ) -> i32;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut c_void;
    fn TISGetInputSourceProperty(source: *mut c_void, key: *const c_void) -> *const c_void;
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const c_void,
        virtual_key_code: u16,
        key_action: u16,
        modifier_key_state: u32,
        keyboard_type: u32,
        key_translate_options: u32,
        dead_key_state: *mut u32,
        max_string_length: usize,
        actual_string_length: *mut usize,
        unicode_string: *mut u16,
    ) -> i32;
}

struct ProviderIvars {
    text: Retained<NSString>,
    read: Arc<AtomicBool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "OpenHinoVoicePasteProvider"]
    #[ivars = ProviderIvars]
    struct PasteProvider;

    unsafe impl NSObjectProtocol for PasteProvider {}

    unsafe impl NSPasteboardItemDataProvider for PasteProvider {
        #[unsafe(method(pasteboard:item:provideDataForType:))]
        fn provide(
            &self,
            _pasteboard: Option<&NSPasteboard>,
            item: &NSPasteboardItem,
            data_type: &NSPasteboardType,
        ) {
            let written = item.setString_forType(&self.ivars().text, data_type);
            if note_provided(written, &self.ivars().read) {
                crate::hook::wake_resident();
            }
        }
    }
);

/// 文字列を渡せたときだけ、読まれたことにする
fn note_provided(written: bool, read: &AtomicBool) -> bool {
    if written {
        read.store(true, Ordering::Release);
    }
    written
}

impl PasteProvider {
    fn new(text: &str, read: Arc<AtomicBool>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ProviderIvars {
            text: NSString::from_str(text),
            read,
        });
        unsafe { msg_send![super(this), init] }
    }
}

struct ClipboardSnapshot {
    change_count: isize,
    items: SnapshotItems,
}

impl ClipboardSnapshot {
    fn capture(pasteboard: &NSPasteboard) -> Result<Self, String> {
        let change_count = pasteboard.changeCount();
        let items = copy_items(pasteboard.pasteboardItems().as_deref())?;
        if pasteboard.changeCount() != change_count {
            return Err("元のクリップボードを読み取る間に内容が変わりました".into());
        }
        Ok(Self {
            change_count,
            items,
        })
    }

    /// 書き込む直前に変更回数がまだ `ours` のときだけ戻し、そうでなければ新しい内容を残す
    fn restore(self, pasteboard: &NSPasteboard, ours: isize) -> Result<(), String> {
        self.restore_with(pasteboard, ours, |_| {})
    }

    fn restore_with(
        self,
        pasteboard: &NSPasteboard,
        ours: isize,
        before_clear: impl FnOnce(&NSPasteboard),
    ) -> Result<(), String> {
        let mut failed = false;
        let items: Vec<Retained<NSPasteboardItem>> = self
            .items
            .iter()
            .map(|entries| {
                let item = NSPasteboardItem::new();
                for (data_type, data) in entries {
                    failed |= !item.setData_forType(data, data_type);
                }
                item
            })
            .collect();
        before_clear(pasteboard);
        if pasteboard.changeCount() != ours {
            return Ok(());
        }
        pasteboard.clearContents();
        if !items.is_empty() && !pasteboard.writeObjects(&writing_array(&items)) {
            failed = true;
        }
        if failed {
            Err("入力は送信済みですが、元のクリップボードの一部を復元できませんでした".into())
        } else {
            Ok(())
        }
    }
}

type SnapshotItems = Vec<Vec<(Retained<NSPasteboardType>, Retained<NSData>)>>;

/// pasteboardItems が nil なのは取得の失敗（AppKit の文書）。空の一覧だけを空のクリップボードとみなす
fn copy_items(items: Option<&NSArray<NSPasteboardItem>>) -> Result<SnapshotItems, String> {
    let source = items.ok_or("元のクリップボードの形式一覧を取得できません")?;
    let mut items = Vec::new();
    let mut used_bytes = 0usize;
    let mut formats = 0usize;
    for item in source.iter() {
        let mut entries = Vec::new();
        for data_type in item.types().iter() {
            if formats == SNAPSHOT_MAX_FORMATS {
                return Err("元のクリップボードの形式が256件を超えています".into());
            }
            let data = item
                .dataForType(&data_type)
                .ok_or_else(|| format!("元のクリップボード形式 {data_type} を読み取れません"))?;
            used_bytes = used_bytes.saturating_add(data.len());
            if used_bytes > SNAPSHOT_MAX_BYTES {
                return Err("元のクリップボードを保持できません（64 MiBを超過）".into());
            }
            formats += 1;
            entries.push((data_type, data));
        }
        items.push(entries);
    }
    Ok(items)
}

fn writing_array(
    items: &[Retained<NSPasteboardItem>],
) -> Retained<NSArray<ProtocolObject<dyn NSPasteboardWriting>>> {
    let objects: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
        .iter()
        .map(|item| ProtocolObject::from_ref(&**item))
        .collect();
    NSArray::from_slice(&objects)
}

/// Called ONLY after the user explicitly selects the recovery action from the tray.
/// 文字列を作ってからクリップボードを空にし、作れなかったときに元の内容を消さない
pub fn copy_text_to_clipboard(text: &str, _owner: WindowHandle) -> Result<(), String> {
    let string = NSString::from_str(text);
    let pasteboard = NSPasteboard::generalPasteboard();
    let ours = pasteboard.clearContents();
    if !pasteboard.setString_forType(&string, unsafe { NSPasteboardTypeString }) {
        return Err("クリップボードへテキストを書き込めません".into());
    }
    if pasteboard.changeCount() != ours {
        return Err("クリップボードが他のアプリで更新されました".into());
    }
    Ok(())
}

/// 元の内容を写し取ってから、読まれたときに知らせる形で文字列を置く。
/// 写した後に他のアプリがコピーしていたら、その内容を消さずに中止する。
/// 空にした後に失敗しても、写しと自分の変更回数は `published` に残し、元に戻せるようにする
fn publish(
    pasteboard: &NSPasteboard,
    text: &str,
    read: Arc<AtomicBool>,
    published: &mut Published,
) -> Result<(), String> {
    publish_with(pasteboard, text, read, published, |_| {})
}

fn publish_with(
    pasteboard: &NSPasteboard,
    text: &str,
    read: Arc<AtomicBool>,
    published: &mut Published,
    before_clear: impl FnOnce(&NSPasteboard),
) -> Result<(), String> {
    let previous = ClipboardSnapshot::capture(pasteboard)?;
    let before = previous.change_count;
    published.previous = Some(previous);
    let provider = PasteProvider::new(text, read);
    let item = NSPasteboardItem::new();
    let string_type = unsafe { NSPasteboardTypeString };
    if !item.setDataProvider_forTypes(
        ProtocolObject::from_ref(&*provider),
        &NSArray::from_slice(&[string_type]),
    ) || !item.setData_forType(&NSData::new(), &NSString::from_str(TRANSIENT_TYPE))
    {
        return Err("クリップボードへテキストを書き込めません".into());
    }
    before_clear(pasteboard);
    if pasteboard.changeCount() != before {
        return Err("クリップボードが他のアプリで更新されました".into());
    }
    let ours = pasteboard.clearContents();
    published.ours = Some(ours);
    published.provider = Some(provider);
    if !pasteboard.writeObjects(&writing_array(&[item])) {
        return Err("クリップボードへテキストを書き込めません".into());
    }
    if pasteboard.changeCount() != ours {
        return Err("クリップボードが他のアプリで更新されました".into());
    }
    Ok(())
}

#[derive(Default)]
struct Published {
    previous: Option<ClipboardSnapshot>,
    ours: Option<isize>,
    provider: Option<Retained<PasteProvider>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasteTarget {
    process_id: u32,
    window: u32,
}

impl PasteTarget {
    pub fn process_id(&self) -> u32 {
        self.process_id
    }
}

/// frontmostApplication はメインスレッドの実行ループで更新されるため、待ちループのスレッドから呼ぶ
fn active_target() -> Result<PasteTarget, String> {
    let app = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .ok_or("入力先のアプリを取得できません")?;
    let process_id = u32::try_from(app.processIdentifier())
        .ok()
        .filter(|&pid| pid != 0)
        .ok_or("入力先のアプリを識別できません")?;
    Ok(PasteTarget {
        process_id,
        window: front_window(process_id, &on_screen_windows()),
    })
}

/// 画面上の窓を手前から順に（所有プロセス、層、窓番号）で返す。窓の名前は読まないので画面収録の権限は要らない
fn on_screen_windows() -> Vec<(u32, i64, u32)> {
    let Some(list) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    ) else {
        return Vec::new();
    };
    let windows: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast() };
    let key = |key: &'static CFString| -> &'static NSString {
        unsafe { &*(key as *const CFString).cast() }
    };
    let number = |window: &NSDictionary<NSString, AnyObject>, name: &'static CFString| {
        window
            .objectForKey(key(name))
            .and_then(|value| value.downcast::<NSNumber>().ok())
            .map(|value| value.longLongValue())
    };
    windows
        .iter()
        .filter_map(|window| {
            Some((
                u32::try_from(number(&window, unsafe { kCGWindowOwnerPID })?).ok()?,
                number(&window, unsafe { kCGWindowLayer })?,
                u32::try_from(number(&window, unsafe { kCGWindowNumber })?).ok()?,
            ))
        })
        .collect()
}

/// 入力先アプリのいちばん手前の通常の窓。通常の層に窓がなければ（ランチャーなど）ほかの層の窓、どれもなければ 0
fn front_window(process_id: u32, windows: &[(u32, i64, u32)]) -> u32 {
    let mut owned = windows.iter().filter(|(pid, _, _)| *pid == process_id);
    let first = owned.clone().next();
    owned
        .find(|(_, layer, _)| *layer == 0)
        .or(first)
        .map_or(0, |(_, _, number)| *number)
}

/// Record the original text destination before showing the recording overlay.
pub fn capture_target() -> Result<PasteTarget, String> {
    active_target()
}

fn unchanged_target(expected: PasteTarget, current: PasteTarget) -> bool {
    expected == current
}

fn check_target(expected: PasteTarget) -> Result<(), String> {
    let current = active_target()?;
    if !unchanged_target(expected, current) {
        return Err(
            "録音開始時と入力先またはフォーカスが変わったため、貼り付けを中止しました".into(),
        );
    }
    Ok(())
}

fn no_modifiers_pressed() -> bool {
    // 録音開始キーの Fn を含め、修飾キーが押されたままだと Cmd+V が別のショートカットになる
    let held = CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState).0;
    held & (CGEventFlags::MaskShift.0
        | CGEventFlags::MaskControl.0
        | CGEventFlags::MaskAlternate.0
        | CGEventFlags::MaskCommand.0
        | CGEventFlags::MaskSecondaryFn.0)
        == 0
}

/// Cmd を押し、V を押して離し、Cmd を離す。本家の Ctrl+V と同じく修飾キーも明示的に送る
fn paste_shortcut(v: u16) -> [(u16, bool, CGEventFlags); 4] {
    let command = CGEventFlags::MaskCommand;
    [
        (KEYCODE_COMMAND, true, command),
        (v, true, command),
        (v, false, command),
        (KEYCODE_COMMAND, false, CGEventFlags(0)),
    ]
}

/// Cmd と一緒に押すと "v" になるキー。Dvorak などでも同じ「ペースト」になるよう、
/// 今の英字配列から探す。入力ソースの API はメインスレッドで呼ぶ
fn v_keycode() -> u16 {
    layout_keycode('v').unwrap_or(KEYCODE_ANSI_V)
}

fn layout_keycode(target: char) -> Option<u16> {
    unsafe {
        let source = NonNull::new(TISCopyCurrentASCIICapableKeyboardLayoutInputSource())?;
        let source: CFRetained<CFType> = CFRetained::from_raw(source.cast());
        let data = TISGetInputSourceProperty(
            CFRetained::as_ptr(&source).as_ptr().cast(),
            kTISPropertyUnicodeKeyLayoutData,
        )
        .cast::<CFData>()
        .as_ref()?;
        let layout = data.byte_ptr().cast::<c_void>();
        let keyboard_type = u32::from(LMGetKbdType());
        keycode_for(target, |keycode| {
            let mut dead_keys = 0u32;
            let mut chars = [0u16; 4];
            let mut length = 0usize;
            let status = UCKeyTranslate(
                layout,
                keycode,
                0,
                COMMAND_KEY_STATE,
                keyboard_type,
                1,
                &mut dead_keys,
                chars.len(),
                &mut length,
                chars.as_mut_ptr(),
            );
            (status == 0 && length == 1)
                .then(|| char::from_u32(u32::from(chars[0])))
                .flatten()
        })
    }
}

fn keycode_for(target: char, translate: impl Fn(u16) -> Option<char>) -> Option<u16> {
    (0..128).find(|&keycode| translate(keycode) == Some(target))
}

fn send_paste_command(target: PasteTarget) -> Result<(), String> {
    // 権限がないと CGEventPost は何も言わずに捨てるため、送る前に確かめる
    if !CGPreflightPostEventAccess() {
        return Err("キー入力を送る権限がありません。システム設定の「プライバシーとセキュリティ」→「アクセシビリティ」で許可してください。復旧テキストを保持します".into());
    }
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
    // 全部作れてから送り、Cmd だけが押されたまま残らないようにする
    let events = paste_shortcut(v_keycode())
        .into_iter()
        .map(|(keycode, down, flags)| {
            let event = CGEvent::new_keyboard_event(source.as_deref(), keycode, down)?;
            CGEvent::set_flags(Some(&event), flags);
            Some(event)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or("Cmd+V のキー入力を作れません。復旧テキストを保持します")?;
    post_to_target(&events, target.process_id, |pid, event| {
        CGEvent::post_to_pid(pid, Some(event))
    })
}

/// 入力先のプロセスにだけ送る。確かめた後に別のアプリが前面になっても、そのアプリには届かない
fn post_to_target<E>(
    events: &[E],
    process_id: u32,
    mut post: impl FnMut(libc::pid_t, &E),
) -> Result<(), String> {
    let pid = libc::pid_t::try_from(process_id).map_err(|_| "入力先のアプリを識別できません")?;
    for event in events {
        post(pid, event);
    }
    Ok(())
}

/// 入力先のメインスレッドが、いま処理しているイベントを終えるまで待つ。
/// アクセシビリティの問い合わせは入力先のメインスレッドで答えられ、Cmd+V の処理（クリップボードの読み取りを含む）の間は答えが返らない。
/// 答えが返るか、問い合わせが失敗すれば戻る。権限がなければすぐに失敗するので、これまでどおり読み取りの知らせだけで戻すことになる
fn wait_until_idle(process_id: u32) {
    let Ok(pid) = libc::pid_t::try_from(process_id) else {
        return;
    };
    let Some(app) = NonNull::new(unsafe { AXUIElementCreateApplication(pid) }) else {
        return;
    };
    let app: CFRetained<CFType> = unsafe { CFRetained::from_raw(app) };
    unsafe { AXUIElementSetMessagingTimeout(&app, GIVE_UP_AFTER.as_secs_f32()) };
    let mut value = std::ptr::null_mut();
    let attribute = CFString::from_str("AXFocusedUIElement");
    if unsafe { AXUIElementCopyAttributeValue(&app, &attribute, &mut value) } == 0 {
        if let Some(value) = NonNull::new(value) {
            drop(unsafe { CFRetained::from_raw(value) });
        }
    }
}

static PASTE_ACTIVE: AtomicBool = AtomicBool::new(false);
struct ProcessLease;
impl ProcessLease {
    fn acquire() -> Result<Self, String> {
        if PASTE_ACTIVE.swap(true, Ordering::SeqCst) {
            Err("別の貼り付けが進行中です".into())
        } else {
            Ok(Self)
        }
    }
}
impl Drop for ProcessLease {
    fn drop(&mut self) {
        PASTE_ACTIVE.store(false, Ordering::SeqCst);
    }
}
struct PasteLease {
    _file: FileLock,
    _process: ProcessLease,
}
impl PasteLease {
    fn acquire() -> Result<Self, String> {
        let process = ProcessLease::acquire()?;
        let name = crate::config::mutex_name("Local\\OpenHinoVoice.Paste");
        match FileLock::acquire(&name, Duration::ZERO) {
            Ok(file) => Ok(Self {
                _file: file,
                _process: process,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                Err("別の貼り付けが進行中です。少し待ってから再入力してください".into())
            }
            Err(e) => Err(format!("貼り付けの排他を作れません: {e}")),
        }
    }
}

fn should_restore(before: isize, ours: isize, current: isize) -> bool {
    ours != 0 && ours != before && ours == current
}

#[derive(Debug, PartialEq, Eq)]
enum ReadWait {
    Pending { until: Instant },
    Warn { until: Instant },
    GiveUp,
}

/// Cmd+V を送ってから、入力先がまだ読み取っていないときの次の一手
fn read_wait(sent: Instant, now: Instant, warned: bool) -> ReadWait {
    if now < sent + WARN_AFTER {
        ReadWait::Pending {
            until: sent + WARN_AFTER,
        }
    } else if now < sent + GIVE_UP_AFTER {
        let until = sent + GIVE_UP_AFTER;
        if warned {
            ReadWait::Pending { until }
        } else {
            ReadWait::Warn { until }
        }
    } else {
        ReadWait::GiveUp
    }
}

/// 復元完了まで所有者スレッド（メインスレッド）で保持する。
/// 入力先が文字列を読み取ると、メインスレッドの実行ループで知らせを受けて待ちループを起こす
#[must_use]
pub struct PasteTransaction {
    previous: Option<ClipboardSnapshot>,
    ours: Option<isize>,
    provider: Option<Retained<PasteProvider>>,
    read: Arc<AtomicBool>,
    target: u32,
    /// 読み取りの後、入力先のメインスレッドが手すきになったら true になる
    settled: Option<Arc<AtomicBool>>,
    sent_at: Option<Instant>,
    deadline: Instant,
    warned: bool,
    delivery_error: Option<String>,
    _lease: PasteLease,
    _same_thread: PhantomData<Rc<()>>,
}

#[derive(Debug)]
pub enum RestoreProgress {
    Pending,
    Waiting(String),
    Finished(Result<(), String>),
}

impl PasteTransaction {
    pub fn begin(
        text: &str,
        target: PasteTarget,
        _owner: WindowHandle,
        now: Instant,
    ) -> Result<Self, String> {
        if text.is_empty() {
            return Err("入力テキストが空です".into());
        }
        if text.contains('\0') {
            return Err("入力文字列に NUL が含まれています".into());
        }
        check_target(target)?;
        if !no_modifiers_pressed() {
            return Err("修飾キーが押されているため、文字入力を中止しました".into());
        }
        let lease = PasteLease::acquire()?;
        let pasteboard = NSPasteboard::generalPasteboard();
        let read = Arc::new(AtomicBool::new(false));
        let mut published = Published::default();
        let written = publish(&pasteboard, text, read.clone(), &mut published);
        let mut transaction = Self {
            previous: published.previous,
            ours: published.ours,
            provider: published.provider,
            read,
            target: target.process_id,
            settled: None,
            sent_at: None,
            deadline: now,
            warned: false,
            delivery_error: None,
            _lease: lease,
            _same_thread: PhantomData,
        };
        let delivered = written.and_then(|()| {
            check_target(target)?;
            if !no_modifiers_pressed() {
                return Err("修飾キーが押されているため、貼り付けを中止しました".into());
            }
            if !transaction.still_ours(&pasteboard) {
                return Err("貼り付け前にクリップボードが別のアプリで変更されました".into());
            }
            send_paste_command(target)
        });
        match delivered {
            Ok(()) => {
                let sent = Instant::now();
                transaction.sent_at = Some(sent);
                transaction.deadline = sent + WARN_AFTER;
            }
            Err(error) => {
                if transaction.ours.is_none() {
                    return Err(error);
                }
                transaction.delivery_error = Some(error);
                transaction.deadline = Instant::now();
            }
        }
        Ok(transaction)
    }

    pub fn delivery_error(&self) -> Option<&str> {
        self.delivery_error.as_deref()
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn poll_restore(&mut self, now: Instant) -> RestoreProgress {
        let pasteboard = NSPasteboard::generalPasteboard();
        let unread = self.previous.is_some()
            && self.delivery_error.is_none()
            && !self.read_finished()
            && self.still_ours(&pasteboard);
        let Some(sent) = self.sent_at.filter(|_| unread) else {
            return RestoreProgress::Finished(self.restore_inner());
        };
        match read_wait(sent, now, self.warned) {
            ReadWait::Pending { until } => {
                self.deadline = until;
                RestoreProgress::Pending
            }
            ReadWait::Warn { until } => {
                self.deadline = until;
                self.warned = true;
                RestoreProgress::Waiting(
                    "入力先がまだ貼り付けを読み取っていません。元のクリップボードを保持して待っています".into(),
                )
            }
            ReadWait::GiveUp => RestoreProgress::Finished(self.restore_inner().and(Err(
                "入力先が貼り付けを読み取らなかったため、元のクリップボードに戻しました。認識した文はトレイからコピーできます".into(),
            ))),
        }
    }

    /// 入力先が読み取り、その貼り付けの処理を終えたか。終わるのを待つ間は別のスレッドで待ち、終わったら待ちループを起こす
    fn read_finished(&mut self) -> bool {
        if !self.read.load(Ordering::Acquire) {
            return false;
        }
        let target = self.target;
        let settled = self.settled.get_or_insert_with(|| {
            let settled = Arc::new(AtomicBool::new(false));
            let done = Arc::clone(&settled);
            let waiter = std::thread::Builder::new()
                .name("paste-target-idle".into())
                .spawn(move || {
                    wait_until_idle(target);
                    done.store(true, Ordering::Release);
                    crate::hook::wake_resident();
                });
            if waiter.is_err() {
                settled.store(true, Ordering::Release);
            }
            settled
        });
        settled.load(Ordering::Acquire)
    }

    fn still_ours(&self, pasteboard: &NSPasteboard) -> bool {
        match (&self.previous, self.ours) {
            (Some(previous), Some(ours)) => {
                should_restore(previous.change_count, ours, pasteboard.changeCount())
            }
            _ => false,
        }
    }

    fn restore_inner(&mut self) -> Result<(), String> {
        let pasteboard = NSPasteboard::generalPasteboard();
        let result = match self.previous.take() {
            Some(previous) => match self.ours {
                Some(ours)
                    if should_restore(previous.change_count, ours, pasteboard.changeCount()) =>
                {
                    previous.restore(&pasteboard, ours)
                }
                _ => Ok(()),
            },
            None => Ok(()),
        };
        self.provider = None;
        result
    }
}

impl Drop for PasteTransaction {
    fn drop(&mut self) {
        if let Err(error) = self.restore_inner() {
            eprintln!("{error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // NSPasteboard は、別の名前のものでも複数のスレッドから同時に触ると AppKit の中で落ちることがある
    // （並列のテストで _updateTypeCacheIfNeeded が SIGSEGV になった）。触るテストを 1 つずつ流す
    static PASTEBOARD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // 破棄は releaseGlobally のあとでロックを放すよう、ロックを最後の欄に置く
    struct UniquePasteboard(Retained<NSPasteboard>, std::sync::MutexGuard<'static, ()>);
    impl UniquePasteboard {
        fn new() -> Self {
            let guard = PASTEBOARD_TEST_LOCK
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            Self(NSPasteboard::pasteboardWithUniqueName(), guard)
        }
    }
    impl Drop for UniquePasteboard {
        fn drop(&mut self) {
            let _: () = unsafe { msg_send![&*self.0, releaseGlobally] };
        }
    }

    fn types_and_bytes(pasteboard: &NSPasteboard) -> Vec<Vec<(String, Vec<u8>)>> {
        pasteboard
            .pasteboardItems()
            .unwrap_or_default()
            .iter()
            .map(|item| {
                item.types()
                    .iter()
                    .map(|data_type| {
                        let bytes = item.dataForType(&data_type).unwrap().to_vec();
                        (data_type.to_string(), bytes)
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn publish_and_restore_round_trip_on_a_private_pasteboard() {
        let board = UniquePasteboard::new();
        let pasteboard = &*board.0;
        let first = NSPasteboardItem::new();
        assert!(
            first.setString_forType(&NSString::from_str("元のクリップボード 😀"), unsafe {
                NSPasteboardTypeString
            })
        );
        assert!(first.setData_forType(
            &NSData::with_bytes(b"custom payload"),
            &NSString::from_str("com.openhinovoice.test.custom")
        ));
        let second = NSPasteboardItem::new();
        assert!(second.setData_forType(
            &NSData::with_bytes(&[0, 1, 2, 255]),
            &NSString::from_str("com.openhinovoice.test.binary")
        ));
        pasteboard.clearContents();
        assert!(pasteboard.writeObjects(&writing_array(&[first, second])));
        let original = types_and_bytes(pasteboard);
        assert_eq!(original.len(), 2);

        let read = Arc::new(AtomicBool::new(false));
        let mut published = Published::default();
        publish(pasteboard, "録音した文を貼る", read.clone(), &mut published).unwrap();
        let ours = published.ours.unwrap();
        let previous = published.previous.unwrap();
        assert!(should_restore(
            previous.change_count,
            ours,
            pasteboard.changeCount()
        ));
        let types: Vec<String> = pasteboard
            .types()
            .unwrap()
            .iter()
            .map(|t| t.to_string())
            .collect();
        assert!(types.contains(&TRANSIENT_TYPE.to_string()), "{types:?}");
        assert!(
            !read.load(Ordering::Acquire),
            "型の一覧だけでは読まれたことにしない"
        );
        assert_eq!(
            pasteboard
                .stringForType(unsafe { NSPasteboardTypeString })
                .unwrap()
                .to_string(),
            "録音した文を貼る"
        );
        assert!(read.load(Ordering::Acquire), "中身を読んだら知らせる");
        assert_eq!(
            pasteboard.changeCount(),
            ours,
            "遅延提供は変更回数を進めない"
        );

        previous.restore(pasteboard, ours).unwrap();
        assert_eq!(types_and_bytes(pasteboard), original);
    }

    #[test]
    fn restoring_an_empty_clipboard_leaves_it_empty() {
        let board = UniquePasteboard::new();
        let pasteboard = &*board.0;
        pasteboard.clearContents();
        let mut published = Published::default();
        publish(
            pasteboard,
            "空の上に貼る",
            Arc::new(AtomicBool::new(false)),
            &mut published,
        )
        .unwrap();
        let ours = published.ours.unwrap();
        published
            .previous
            .unwrap()
            .restore(pasteboard, ours)
            .unwrap();
        assert!(types_and_bytes(pasteboard).is_empty());
    }

    fn copy_string(pasteboard: &NSPasteboard, text: &str) {
        pasteboard.clearContents();
        assert!(pasteboard
            .setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString }));
    }

    fn string_on(pasteboard: &NSPasteboard) -> Option<String> {
        pasteboard
            .stringForType(unsafe { NSPasteboardTypeString })
            .map(|s| s.to_string())
    }

    #[test]
    fn a_copy_made_after_the_snapshot_aborts_the_paste_and_survives() {
        let board = UniquePasteboard::new();
        let pasteboard = &*board.0;
        copy_string(pasteboard, "元の内容");
        let mut published = Published::default();
        let result = publish_with(
            pasteboard,
            "録音した文",
            Arc::new(AtomicBool::new(false)),
            &mut published,
            |pasteboard| copy_string(pasteboard, "利用者の新しいコピー"),
        );
        assert!(result.is_err());
        assert_eq!(published.ours, None, "中止したので戻す対象もない");
        assert_eq!(
            string_on(pasteboard).as_deref(),
            Some("利用者の新しいコピー")
        );
    }

    #[test]
    fn a_copy_made_just_before_restoring_is_kept() {
        let board = UniquePasteboard::new();
        let pasteboard = &*board.0;
        copy_string(pasteboard, "元の内容");
        let mut published = Published::default();
        publish(
            pasteboard,
            "録音した文",
            Arc::new(AtomicBool::new(false)),
            &mut published,
        )
        .unwrap();
        let ours = published.ours.unwrap();
        published
            .previous
            .unwrap()
            .restore_with(pasteboard, ours, |pasteboard| {
                copy_string(pasteboard, "利用者の新しいコピー")
            })
            .unwrap();
        assert_eq!(
            string_on(pasteboard).as_deref(),
            Some("利用者の新しいコピー")
        );
    }

    #[test]
    fn an_unreadable_item_list_is_an_error_but_an_empty_one_is_empty() {
        assert!(copy_items(None).is_err());
        let empty = NSArray::<NSPasteboardItem>::new();
        assert_eq!(copy_items(Some(&empty)).unwrap().len(), 0);
    }

    #[test]
    fn only_a_successful_provide_counts_as_read() {
        let read = AtomicBool::new(false);
        assert!(!note_provided(false, &read));
        assert!(!read.load(Ordering::Acquire));
        assert!(note_provided(true, &read));
        assert!(read.load(Ordering::Acquire));
    }

    #[test]
    fn a_second_transaction_is_rejected_even_on_the_same_thread() {
        let first = ProcessLease::acquire().unwrap();
        assert!(ProcessLease::acquire().is_err());
        drop(first);
        assert!(ProcessLease::acquire().is_ok());
    }

    #[test]
    fn restore_never_replaces_a_newer_clipboard_change() {
        assert!(should_restore(10, 11, 11));
        assert!(!should_restore(10, 11, 12));
        assert!(!should_restore(10, 10, 10));
        assert!(!should_restore(0, 0, 0));
        assert!(
            !should_restore(10, 0, 11),
            "書込み前の拒否では他アプリの内容を戻さない"
        );
    }

    #[test]
    fn app_and_window_changes_are_rejected() {
        let t = PasteTarget {
            process_id: 103,
            window: 104,
        };
        assert_eq!(t.process_id(), 103);
        assert!(unchanged_target(t, t));
        for other in [
            PasteTarget {
                process_id: 200,
                ..t
            },
            PasteTarget { window: 200, ..t },
        ] {
            assert!(!unchanged_target(t, other));
        }
    }

    #[test]
    fn the_target_window_is_the_apps_frontmost_normal_window() {
        let windows = [(1, 25, 10), (2, 0, 20), (1, 0, 11), (1, 0, 12)];
        assert_eq!(front_window(1, &windows), 11);
        assert_eq!(front_window(2, &windows), 20);
        assert_eq!(front_window(3, &windows), 0);
        assert_eq!(front_window(4, &[(4, 8, 40), (4, 25, 41)]), 40);
    }

    #[test]
    fn paste_sends_shortcut_not_text_events() {
        let keys = paste_shortcut(KEYCODE_ANSI_V);
        let command = CGEventFlags::MaskCommand;
        assert_eq!(
            keys,
            [
                (KEYCODE_COMMAND, true, command),
                (KEYCODE_ANSI_V, true, command),
                (KEYCODE_ANSI_V, false, command),
                (KEYCODE_COMMAND, false, CGEventFlags(0)),
            ]
        );
    }

    #[test]
    fn the_shortcut_goes_only_to_the_target_process() {
        let mut posted = Vec::new();
        post_to_target(&["cmd", "v", "v", "cmd"], 4321, |pid, event| {
            posted.push((pid, *event))
        })
        .unwrap();
        assert_eq!(
            posted,
            [(4321, "cmd"), (4321, "v"), (4321, "v"), (4321, "cmd")]
        );
        let mut posted = 0;
        assert!(post_to_target(&["cmd"], u32::MAX, |_, _| posted += 1).is_err());
        assert_eq!(posted, 0, "宛先を決められなければ何も送らない");
    }

    #[test]
    fn the_v_key_is_looked_up_in_the_current_layout() {
        let qwerty = |keycode| (keycode == 9).then_some('v');
        let dvorak = |keycode| (keycode == 47).then_some('v');
        assert_eq!(keycode_for('v', qwerty), Some(9));
        assert_eq!(keycode_for('v', dvorak), Some(47));
        assert_eq!(keycode_for('v', |_| None), None);
    }

    #[test]
    fn an_unread_paste_warns_once_then_gives_up() {
        let sent = Instant::now();
        let warn = sent + WARN_AFTER;
        let give_up = sent + GIVE_UP_AFTER;
        assert_eq!(
            read_wait(sent, sent, false),
            ReadWait::Pending { until: warn }
        );
        assert_eq!(
            read_wait(sent, warn, false),
            ReadWait::Warn { until: give_up }
        );
        assert_eq!(
            read_wait(sent, warn, true),
            ReadWait::Pending { until: give_up }
        );
        assert_eq!(read_wait(sent, give_up, true), ReadWait::GiveUp);
    }
}

//! 入力先アプリへの貼り付け（src/paste_macos.rs）を、TextEdit の新しい標準テキスト書類で確かめる。
//! `make e2e` から実行する。日本語の文を本物の PasteTransaction で貼り、書類の本文を AppleScript で読み戻して照合する。
//! 先にクリップボードへ置いた印が貼り付け後に戻ることも確かめ、最後に利用者の元のクリップボードを戻す。
//! 元のクリップボードを全部写せなければ、クリップボードに触る前にやめる。
//! 最後に戻すのは、変更回数がこのプログラムの書いたときのままの場合だけにする。
//!   cargo run --example mac_paste_probe

#[cfg(target_os = "macos")]
#[path = "mac_probe_support/clipboard.rs"]
mod clipboard;
#[cfg(target_os = "macos")]
#[path = "mac_probe_support/mod.rs"]
mod support;
#[cfg(target_os = "macos")]
#[path = "mac_probe_support/textedit.rs"]
mod textedit;

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    probe::run();
}

#[cfg(target_os = "macos")]
mod probe {
    use super::clipboard::{
        self, holds_marker, marker_items, save_clipboard, write_clipboard, Saved,
    };
    use super::support::{self, fail};
    use super::textedit::{
        applescript_string, frontmost_is_textedit, osascript, textedit_pid, TEXTEDIT,
    };
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSPasteboard, NSPasteboardTypeString};
    use openhinovoice::paste::{self, PasteTransaction, RestoreProgress};
    use openhinovoice::window_macos::WindowHandle;
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    const TEXT: &str = "音声入力の貼り付けを確かめます。句読点、English、絵文字😀も一度に入る";
    struct Session {
        home: PathBuf,
        dir: PathBuf,
        document: PathBuf,
        launched_textedit: bool,
        original: Saved,
        /// このプログラム（と、その中の貼り付け）が最後に書いたときの変更回数
        last_written: Cell<isize>,
    }

    impl Session {
        fn cleanup(&self, pasteboard: &NSPasteboard) {
            let document = applescript_string(&self.document);
            if let Err(error) = osascript(
                &format!(
                    "tell application id \"{TEXTEDIT}\" to close (every document whose path is {document}) saving no"
                ),
                &self.home,
            ) {
                eprintln!("TextEdit の書類を閉じられません: {error}");
            }
            if self.launched_textedit {
                let _ = osascript(
                    &format!("tell application id \"{TEXTEDIT}\" to quit"),
                    &self.home,
                );
            }
            let _ = std::fs::remove_dir_all(&self.dir);
            if pasteboard.changeCount() == self.last_written.get() {
                self.original.restore(pasteboard);
            } else {
                self.original.forget();
                eprintln!(
                    "実行中にクリップボードが別にコピーされたため、元のクリップボードには戻さず、新しい内容を残します"
                );
            }
        }
    }

    fn paste_into_textedit(app: &NSApplication, session: &Session) -> Result<Duration, String> {
        let pasteboard = NSPasteboard::generalPasteboard();
        let marker = format!("OpenHinoVoice e2e marker {}", std::process::id());
        session
            .last_written
            .set(write_clipboard(&pasteboard, &marker_items(&marker)));

        let document = applescript_string(&session.document);
        osascript(
            &format!(
                "tell application id \"{TEXTEDIT}\"\nactivate\nopen POSIX file {document}\nend tell"
            ),
            &session.home,
        )?;
        let pid = support::pump_until(app, Instant::now() + Duration::from_secs(10), |_| {
            frontmost_is_textedit()
        })
        .then(textedit_pid)
        .flatten()
        .ok_or("TextEdit が前面になりません")?;

        let target = paste::capture_target()?;
        if target.process_id() != pid {
            return Err(format!(
                "入力先の PID {} が TextEdit の PID {pid} と違います",
                target.process_id()
            ));
        }
        let started = Instant::now();
        let pasted = (|| {
            let mut transaction = PasteTransaction::begin(TEXT, target, WindowHandle, started)?;
            if let Some(error) = transaction.delivery_error() {
                return Err(format!("Cmd+V を送れませんでした: {error}"));
            }
            loop {
                match transaction.poll_restore(Instant::now()) {
                    RestoreProgress::Finished(result) => break result,
                    RestoreProgress::Waiting(message) => println!("waiting: {message}"),
                    RestoreProgress::Pending => {}
                }
                support::pump_until(app, transaction.deadline(), |event| event.is_some());
            }
        })();
        let elapsed = started.elapsed();
        // 貼り付けが印を戻した後なら、その変更も自分のものとして扱う
        if holds_marker(&pasteboard, &marker) {
            session.last_written.set(pasteboard.changeCount());
        }
        pasted?;

        let pasted = osascript(
            &format!(
                "tell application id \"{TEXTEDIT}\" to get text of (first document whose path is {document})"
            ),
            &session.home,
        )?;
        if pasted != TEXT {
            return Err(format!("書類の本文が違います: {pasted:?}（期待 {TEXT:?}）"));
        }
        if !holds_marker(&pasteboard, &marker) {
            let restored = pasteboard
                .stringForType(unsafe { NSPasteboardTypeString })
                .map(|s| s.to_string());
            return Err(format!(
                "貼り付け前のクリップボードに戻っていません: {restored:?}"
            ));
        }
        Ok(elapsed)
    }

    pub fn run() {
        let mtm =
            MainThreadMarker::new().unwrap_or_else(|| fail("メインスレッドで実行してください"));
        let app = support::shared_app(mtm);
        clipboard::recover_stale();
        support::require_event_permissions();
        support::refuse_unless_unlocked();
        let pasteboard = NSPasteboard::generalPasteboard();
        let original = save_clipboard(&pasteboard).unwrap_or_else(|e| {
            fail(format!(
                "元のクリップボードを全部は写せないため、触らずに終了します: {e}"
            ))
        });
        let last_written = Cell::new(pasteboard.changeCount());

        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| fail("HOME がありません"));
        let dir =
            std::env::temp_dir().join(format!("openhinovoice-paste-probe-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("home")).unwrap_or_else(|e| fail(e));
        let document = dir.join("probe.txt");
        std::fs::write(&document, b"").unwrap_or_else(|e| fail(e));
        // 貼り付けの排他ファイルは設定フォルダに置かれるため、利用者の設定フォルダに触れないよう HOME を差し替える
        std::env::set_var("HOME", dir.join("home"));

        let session = Session {
            home,
            dir,
            document,
            launched_textedit: textedit_pid().is_none(),
            original,
            last_written,
        };
        let result = paste_into_textedit(&app, &session);
        session.cleanup(&pasteboard);
        match result {
            Ok(elapsed) => println!(
                "ok: TextEdit に貼り付き、元のクリップボードに戻った（Cmd+V から読み取りの知らせと復元まで {} ms）\nmac_paste_probe: すべて通りました",
                elapsed.as_millis()
            ),
            Err(error) => fail(error),
        }
    }
}

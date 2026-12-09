# Mac 版は本家の作りを保ち、Win32 を呼ぶ部分だけを macOS の API に置き換える

**Mac 版**は本家の作りをそのまま保つ。待ちループはメインスレッドで回し、**HUD** は自前で描き、設定画面は別プロセスで開き、選んだ文はクリップボードを使わずに読む。変えるのは、Win32 を呼ぶ部分を下の表の macOS の API にすることだけにする。作りを変えると、本家の変更を取り込むたびに Mac 側を作り直すことになる（[0002](0002-rust-with-per-os-modules.md)）。

| 役割 | 本家（Win32） | Mac 版 |
|---|---|---|
| **録音開始キー** | 低レベルキーボードフック | 横取りできる種類の CGEventTap で、Fn（キーコード 63）の押下と離しを見る。録音中の Enter と Esc も同じタップで横取りする |
| **入力先アプリ**への貼り付け | クリップボードに書き、SendInput で Ctrl+V | NSPasteboard に書き、CGEventPost で Cmd+V。クリップボードが変わったかは changeCount で見る |
| **HUD** | 自前で描いた画素を UpdateLayeredWindow で出す | 画素は本家の描画を使う。前面を奪わずマウスを素通しする NSPanel の CALayer に出し、文字は CoreText で描く |
| 常駐アイコンとメニュー | 通知領域のアイコン | NSStatusItem と NSMenu |
| **Edit モード**で選んだ文を読む | UI Automation の TextPattern | アクセシビリティ API の kAXSelectedTextAttribute |
| 設定画面 | 同じ exe を `--settings` で起動し、WM_COPYDATA で通信 | 同じ実行ファイルを `--settings` で起動し、Unix ドメインソケットで通信 |
| 待ちループ | MsgWaitForMultipleObjectsEx | NSApplication の nextEventMatchingMask を待ち時間つきで呼ぶ。別スレッドからは自前のイベントを投げて起こす |
| 秘密の保管（ChatGPT のトークン、API キー、**復旧履歴**） | DPAPI | キーチェーン |
| ログイン時の起動 | レジストリの Run キー | SMAppService |

**録音開始キー**は Fn に固定し、設定のホットキーは読まない。本家の設定は Windows の仮想キーコードで書くため、Fn を表せない。

## Considered Options

- **HUD を eframe（winit）の窓で出す**: 依存はすでにある。しかし **HUD** の描画が本家と別物になり、前面を奪わないことを winit の作りに頼ることになる。
- **Edit モードで Cmd+C を送り、クリップボードから読む**: Chrome や Electron のアプリでも読める。しかし利用者のクリップボードを書き換えてしまう。本家はこれを避けて UI Automation を使っている。読めないアプリでは、本家と同じく読めなかったことを知らせる。
- **NSApplication.run() に制御を渡す**: AppKit では普通の形だが、`app.rs` の待ちループを書き換えることになり、本家との衝突が増える。

## Consequences

本家のファイルへの変更は約 20 ファイル、計 260〜340 行になり、Mac 用の新しいファイルは 2,500〜3,500 行になる見込み（コードを読んでの見積もり）。最も大きいのは `overlay.rs` で、窓、文字、常駐アイコン、メニューを `#[cfg]` で分ける。`paste.rs` と `startup.rs` はファイルごと Mac 用に差し替える。

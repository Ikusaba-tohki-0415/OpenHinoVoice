# Mac 版への移植計画

決めたことの理由は ADR にある。この文書は、どのファイルをどう変えるかと、何で確かめるかを書く。移植が進んで `make doctor` とテストが同じことを確かめられるようになったら、その部分はこの文書から消す。

- 作りの方針: [0002](adr/0002-rust-with-per-os-modules.md)、[0003](adr/0003-macos-apis-mirror-upstream-roles.md)
- 署名と権限: [0004](adr/0004-self-signed-stable-identity.md)
- 最初の区切り: [0005](adr/0005-first-milestone-is-the-basic-path.md)

## 1. そのまま使える量（2026-12-09 に計測）

`mac`（`e600b24`、本家 v0.5.0 と同じ）を、この Mac（Apple M4、rustc 1.100.1）で `cargo check --lib` した結果。

| 条件 | macOS でコンパイルできる本家の行数 |
|---|---:|
| 何も変えない | 0（15 ファイルで 126 件のエラー） |
| `Cargo.toml`、`build.rs`、`lib.rs` だけ変える | 2,106 |
| さらに `chatgpt.rs` +10、`history.rs` +14、`asr.rs` +4 行の切り替えを足す | 9,933 |

ADR 0002 が書いていた「約 6 千行」は、Win32 を直接呼ばないファイルの合計（6,327 行）。ただし、そのうち `config.rs`、`format.rs`、`feedback.rs`、`usage.rs`、`recovery.rs` は `chatgpt.rs` か `history.rs` を使っているため、その 2 つに切り替えを入れるまではコンパイルできない。

コンパイルできても、そのまま動くとは限らない。`config.rs` は `%APPDATA%` を読み、`speech.exe` を探し、キーを Windows の仮想キーコードで扱う。

## 2. ファイルごとの区分

区分 A はそのまま使える。B は `#[cfg(windows)]` の切り替えを少し入れる。C は Mac 用のファイルに差し替える。

| ファイル | 行数 | 区分 | 役割 | Mac 版での置き換え |
|---|---:|:-:|---|---|
| state, segment, audio, lexicon, provider, context | 2,106 | A | 状態遷移、区切り判定、録音、用語辞書、接続先の一覧 | なし（マイクの権限だけ要る） |
| config, format, feedback, usage, recovery | 4,221 | A | 設定、**整形**、効果音と HUD の設定、利用記録 | `config.rs` の置き場所と speech の場所だけ切り替える |
| asr | 1,658 | B | speech.cpp の常駐プロセスとの通信 | `CREATE_NO_WINDOW` を外す。`cmd.exe` を使うテスト 5 件を分ける |
| chatgpt | 919 | B | ChatGPT のサインイン、トークンの保存 | SHA-256、乱数、ブラウザ起動、排他を差し替え、DPAPI の代わりにキーチェーンを使う |
| history | 1,029 | B | **復旧履歴** | 排他は `flock`、日付の計算、ファイルの置き換え |
| sound | 511 | B | 効果音 | 再生の仕組みを差し替える（差し替え口はすでにある） |
| uia | 161 | B | **Edit モード**で選んだ文を読む | kAXSelectedTextAttribute |
| hook | 276 | B/C | **録音開始キー**、録音中の Enter と Esc | CGEventTap を専用スレッドで回す |
| overlay | 2,849 | B | **HUD**、常駐アイコン、メニュー | 描画はそのまま使う。窓は NSPanel、文字は CoreText、アイコンは NSStatusItem |
| preview_ipc | 875 | B | 設定画面から常駐側への依頼 | 通信の部分だけ Unix ドメインソケットに |
| app | 3,806 | B | 待ちループ、二重起動の防止 | NSApplication のイベント待ち、`flock` |
| settings, settings/preview, settings/setup | 4,096 | B | 設定画面（eframe、別プロセス） | 画面はそのまま動く。モデル取得の子プロセスはプロセスグループで管理 |
| paste | 1,396 | C | 貼り付け | NSPasteboard と Cmd+V。`paste_macos.rs` に差し替える |
| startup | 79 | C | ログイン時の起動 | SMAppService。`startup_macos.rs` に差し替える |
| app/core_e2e, settings/test_capture | 879 | C | Windows 用の通しテスト | Mac では外し、`make e2e` で置き換える |

ファイルをまたぐ結びつきが 3 つある。

- `overlay::hwnd()` の値が貼り付け、設定画面との通信、キーフックに渡されている。Mac 版では窓を指す型を 1 つ作り、呼び出し側は変えない。
- 常駐側を起こす手段は、`hook::wake_resident` が `overlay::WM_WAKE` を送る経路だけ。
- `chatgpt::dpapi` が、ChatGPT のトークン、API キー、**復旧履歴**の 3 つの暗号化を担っている。キーチェーンへの切り替えは 1 か所で済む。

本家のファイルへの変更は約 20 ファイル、計 260〜340 行の見込み（`overlay.rs` 60〜90、`app.rs` 30〜45、`hook.rs` 20〜30、`config.rs` と `setup.rs` 15〜25）。Mac 用の新しいファイルは 2,500〜3,500 行の見込み。どちらもコードと `feat/linux-support` の差分から見積もった。

## 3. speech.cpp（2026-12-09 に利用機で確かめた）

- 本家の配布元に Apple silicon 向けのビルド済みのもの（`speech-0.15.0-macos-arm64-metal.zip`）がある。自分でビルドしなくてよい。
- 入れ方は配布元の `install.sh` を使い、版を固定する: `curl -fsSL https://raw.githubusercontent.com/nyosegawa/speech.cpp/main/install.sh | sh -s -- --version 0.15.0 --no-modify-path`。実体は `~/.local/share/speech.cpp/0.15.0/speech` に入り、`~/.local/bin/speech` にリンクが張られる。配布元は 1 週間に 5 回版を出しており、通信の形が変わると Mac 版が動かなくなるため、版は固定する。
- モデルは `speech pull haas-ja-v1.0:q4_k`（352 MB）。置き場所は speech.cpp の既定の `~/Library/Caches/speech.cpp/models` のままにする。ただしここは、ディスクが足りなくなると macOS に消されることがある。消されたら取り直す。
- **ビルド機**と**利用機**の両方に入れる。`make fetch-from-mini` は `.app` しか運ばない。
- Finder から起動した `.app` は `~/.zshrc` の PATH を読まない。`config.rs` の `find_speech_exe` は、PATH に頼らず上の 2 つの場所を直接探す。
- 確かめたこと: Metal（Apple M4 の GPU）で動いた。アプリと同じ `speech worker` の通信で 6.8 秒の日本語を 17 回認識させ、17 回とも正しく文字になった。起動済みのプロセスへの認識依頼は中央値 0.16 秒（15 回）。ただし計測中は Mac が混んでいたので、目安とする。

## 4. 権限と、`make doctor` が確かめること

| 項目 | 確かめ方 | 期待する値 |
|---|---|---|
| アクセシビリティ | `AXIsProcessTrusted()` | true |
| マイク | `AVCaptureDevice.authorizationStatus(for: .audio)` | authorized |
| 入力監視 | `CGPreflightListenEventAccess()` | 要るかどうかを最初のビルドで確かめ、要らなければこの行を消す |
| Fn を取り合う常駐アプリ | `pgrep -x Typeless` | 動いていない。**利用機**では Typeless が Fn を先に受け取るため、**Mac 版**を試す間は止める |
| 署名 | `codesign -d -r- OpenHinoVoice.app` | `certificate leaf = H"…"` を含む（cdhash ではない） |
| 隔離の印 | `xattr -p com.apple.quarantine` | なし |
| speech.cpp | `speech --version` | `speech.cpp 0.15.0` |
| モデル | `speech models --json` | `haas-ja-v1.0:q4_k` がある |

2026-12-09 に**利用機**で、Typeless を止めて Fn を試した。Fn を押すたびに、CGEventTap は押下と離しを受け取った（2 回の試行で計 7 回押した）。Fn をそのまま通しても横取りしても、地球儀キーの動作（絵文字の表示や入力ソースの切り替え）は出なかった。そのため、地球儀キーの設定は変えなくてよい。

## 5. 進める順番

1. `Cargo.toml`、`build.rs`、`lib.rs` で Windows の依存を分け、A のファイルだけで `cargo test` を通す。（済）
2. `chatgpt.rs`、`history.rs`、`asr.rs` に切り替えを入れ、キーチェーンでの保管を作る。（済。`config.rs` の置き場所も含む）
3. `hook_macos.rs`（Fn と Enter、Esc）と `paste_macos.rs` を作り、`make e2e` の土台にする。
   既知のリスク: `org.nspasteboard.TransientType` を無視して先に中身を読むクリップボード履歴アプリがあると、読み取りの知らせが早く届いて元のクリップボードへ早く戻るため、入力先が古い内容を貼ることがある。
4. `app.rs` の待ちループと `overlay.rs` の窓を差し替え、**HUD** を出す。
5. `make app` で署名し、**利用機**で権限を出して基本経路を通す。
6. 設定画面の AI の部分を動かし、ChatGPT でサインインする。ここで最初の区切り。

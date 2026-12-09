# Swift で作り直さず、Rust のまま OS ごとのファイルを足す

**Mac 版**は本家と同じ Rust のまま作り、Windows 専用のコードは `#[cfg(windows)]` で囲む。Mac 用のコードは `hook_macos.rs`、`paste_macos.rs`、`overlay_macos.rs` のような新しいファイルに書く。本家のファイルへの変更は、OS ごとの切り替えに必要な最小限にとどめる。

毎週本家を取り込む（[0001](0001-upstream-sync-via-mirrored-main.md)）ので、本家のファイルを書き換えるほど衝突が増える。整形、用語辞書、区切り判定、設定、speech.cpp との通信など、本家の約 1 万行は、`chatgpt.rs`、`history.rs`、`asr.rs` に計 28 行の切り替えを足すだけで macOS でもコンパイルできる（2026-12-09 に計測。内訳は [docs/mac-port.md](../mac-port.md)）。作者の未マージの `feat/linux-support` ブランチも同じ分け方をしており、参考にできる（土台にはしない）。

## Considered Options

- **Swift でネイティブに作り直す**: macOS の API は扱いやすいが、本家の変更を取り込めなくなり、全機能を書き直すことになる。
- **`feat/linux-support` を土台にする**: 分け方は済んでいるが未マージで、v0.5.0 以降の main とずれている。

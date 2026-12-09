# CLAUDE.md: Mac 版の開発ルール

このブランチ（`mac`）は、本家 OpenHinoVoice を自分用に macOS で動かすフォークです。用語は [GLOSSARY.md](GLOSSARY.md)、大きな決定は [docs/adr/](docs/adr/)、移植の計画は [docs/mac-port.md](docs/mac-port.md) にあります。

## AGENTS.md との関係

`AGENTS.md` は本家の Windows 向け手順で、取り込みの衝突を避けるため書き換えない。**Mac 版**では次を適用しない。

- 「ビルドとテストは GitHub Actions だけで行う」: **Mac 版**は手元の Mac でビルドとテストをする。
- PowerShell、`%APPDATA%`、exe の配布、Windows の実機検証の手順。

Windows に依存しない原則（壊れた中間状態を残さない、固定の sleep で完了を推定しない、貼り付けは実際の入力先の本文で確かめる、利用者の設定や API キーを検証で触らない）は、**Mac 版**でも従う。

## 原則

- 手順は文章ではなく、`make` のターゲット、スクリプト、テストに書く。このファイルには、それでも確かめられないことだけを書く。
- 本家のファイルへの変更は最小限にし、Mac 用のコードは新しいファイルに書く（[ADR 0002](docs/adr/0002-rust-with-per-os-modules.md)）。
- `main` は本家と同じに保ち、コミットしない。作業は `mac` で行う（[ADR 0001](docs/adr/0001-upstream-sync-via-mirrored-main.md)）。

## 環境

- ツールのバージョンは `mise.toml` で固定している。`mise install` で入れる。
- ビルド、自動テスト、`make e2e` は、すべて**ビルド機**（Mac mini）で行う。**利用機**（MacBook Air）ではビルドもテストもしない。
- **利用機**は `make fetch-from-mini` で、tailcat 経由で**ビルド機**から最新の `.app` を取ってくる。

## 秘密

このリポジトリは公開されている。次のものはリポジトリに入れない。

- tailcat のアドレスと鍵
- 署名用証明書の秘密鍵
- API キー

## make ターゲット（未実装）

| ターゲット | 実行する Mac | 役割 |
|---|---|---|
| `make app` | ビルド機 | `.app` を作り、自己署名の証明書で毎回同じように署名する |
| `make test` | ビルド機 | 単体テストと、WAV を使った「認識→整形」の通しテスト |
| `make e2e` | ビルド機 | 確認用の入力欄に、Fn キーの押下と WAV を流し込み、貼り付けまで通して照合する |
| `make fetch-from-mini` | 利用機 | ビルド機から `.app` を取り、`~/Applications` に置き換えて起動し直す |
| `make doctor` | 両方 | 証明書、speech.cpp、権限、tailcat の接続、本家との差分の大きさを確かめる |

//! settings.rs の macOS 版。設定画面はまだ macOS で動かないので、`--settings` で起動されたら知らせて終わる。

pub fn run() {
    eprintln!("設定画面は Mac 版ではまだ使えません。設定は ~/Library/Application Support/OpenHinoVoice/config.toml を直接書き換えてください");
    std::process::exit(2);
}

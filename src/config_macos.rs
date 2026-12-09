//! config.rs の置き場所の macOS 版。名前と引数は本家と同じにしてある。

use std::path::{Path, PathBuf};

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    home()
        .join("Library/Application Support/OpenHinoVoice")
        .join("config.toml")
}

/// speech.cpp の install.sh の導入先(~/.local/share/speech.cpp/<版>/speech)から最新版を探す。
/// なければ ~/.local/bin/speech を使う。Finder から起動するとシェルの PATH は読まれない
pub fn find_speech_exe() -> String {
    find_speech_exe_in(&home()).to_string_lossy().into_owned()
}

fn find_speech_exe_in(home: &Path) -> PathBuf {
    std::fs::read_dir(home.join(".local/share/speech.cpp"))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path().join("speech"))
        .filter(|p| p.is_file())
        .max_by_key(|p| {
            super::version_key(
                p.parent()
                    .and_then(|d| d.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or(""),
            )
        })
        .unwrap_or_else(|| home.join(".local/bin/speech"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_installed_speech_wins_over_the_bin_link() {
        let home =
            std::env::temp_dir().join(format!("openhinovoice-speech-test-{}", std::process::id()));
        assert_eq!(find_speech_exe_in(&home), home.join(".local/bin/speech"));
        for version in ["0.9.4", "0.15.0", "0.10.2"] {
            let dir = home.join(".local/share/speech.cpp").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("speech"), b"").unwrap();
        }
        assert_eq!(
            find_speech_exe_in(&home),
            home.join(".local/share/speech.cpp/0.15.0/speech")
        );
        let _ = std::fs::remove_dir_all(home);
    }
}

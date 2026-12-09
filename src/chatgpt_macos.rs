//! chatgpt.rs の Win32 部分の macOS 版。名前と引数は本家と同じにしてある。

use crate::lock_macos::FileLock;
use ring::rand::{SecureRandom, SystemRandom};
use std::time::Duration;

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, data);
    digest.as_ref().try_into().expect("SHA-256 is 32 bytes")
}

pub(crate) fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    SystemRandom::new()
        .fill(&mut buf)
        .expect("system RNG failed");
    buf
}

pub(crate) fn open_browser(url: &str) {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .status();
}

/// プロセスをまたいだ排他。取れたら抜けるときに離す
pub(crate) struct NamedLock {
    _lock: FileLock,
}

impl NamedLock {
    pub(crate) fn acquire(name: &str) -> Result<NamedLock, String> {
        FileLock::acquire(name, Duration::from_secs(30))
            .map(|lock| NamedLock { _lock: lock })
            .map_err(|e| format!("ChatGPTの排他ロックを取得できません: {e}"))
    }
}

/// DPAPI の代わり。ログインキーチェーンに置いた鍵で AES-256-GCM の封をする。
/// 封の形は [版 1 バイト][nonce 12 バイト][暗号文と認証タグ]。
pub(crate) mod dpapi {
    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
    use ring::rand::{SecureRandom, SystemRandom};

    const VERSION: u8 = 1;
    const KEY_LEN: usize = 32;
    const SERVICE: &str = "OpenHinoVoice";
    const ACCOUNT: &str = "secret-sealing-key";

    type Key = [u8; KEY_LEN];

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        let key = cipher()?;
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "乱数を作れません".to_string())?;
        let mut sealed = data.to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from([VERSION]),
            &mut sealed,
        )
        .map_err(|_| "トークンを暗号化できません".to_string())?;
        let mut out = Vec::with_capacity(1 + NONCE_LEN + sealed.len());
        out.push(VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
        let failed = || "トークンを復号できません".to_string();
        let (nonce, sealed) = match data.split_first() {
            Some((&VERSION, rest)) => rest.split_at_checked(NONCE_LEN).ok_or_else(failed)?,
            _ => return Err(failed()),
        };
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| failed())?;
        let mut buf = sealed.to_vec();
        let plain = cipher()?
            .open_in_place(nonce, Aad::from([VERSION]), &mut buf)
            .map_err(|_| failed())?;
        Ok(plain.to_vec())
    }

    fn cipher() -> Result<LessSafeKey, String> {
        let key = UnboundKey::new(&AES_256_GCM, &key()?).expect("AES-256 key is 32 bytes");
        Ok(LessSafeKey::new(key))
    }

    /// テストは本物のキーチェーンに触れず、プロセスの中だけの鍵を使う
    #[cfg(test)]
    fn key() -> Result<Key, String> {
        static KEY: std::sync::OnceLock<Key> = std::sync::OnceLock::new();
        Ok(*KEY.get_or_init(|| {
            let mut key = [0u8; KEY_LEN];
            SystemRandom::new().fill(&mut key).expect("random key");
            key
        }))
    }

    #[cfg(not(test))]
    fn key() -> Result<Key, String> {
        static KEY: std::sync::OnceLock<Key> = std::sync::OnceLock::new();
        if let Some(key) = KEY.get() {
            return Ok(*key);
        }
        let key = keychain_key(ACCOUNT)?;
        Ok(*KEY.get_or_init(|| key))
    }

    /// キーチェーンから鍵を読む。なければ作って足す。常駐側と設定画面が同時に
    /// 作ったときは先に足した方を使うよう、上書きせず読み直す
    fn keychain_key(account: &str) -> Result<Key, String> {
        use core_foundation::data::CFData;
        use security_framework::item::{add_item, ItemAddOptions, ItemAddValue, ItemClass};
        use security_framework::passwords::get_generic_password;
        use security_framework_sys::base::{errSecDuplicateItem, errSecItemNotFound};

        let read = || match get_generic_password(SERVICE, account) {
            Ok(bytes) => Key::try_from(bytes.as_slice())
                .map(Some)
                .map_err(|_| "キーチェーンの暗号鍵の長さが不正です".to_string()),
            Err(e) if e.code() == errSecItemNotFound => Ok(None),
            Err(e) => Err(format!("キーチェーンから暗号鍵を読めません: {e}")),
        };
        if let Some(key) = read()? {
            return Ok(key);
        }
        let mut key = [0u8; KEY_LEN];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| "乱数を作れません".to_string())?;
        let mut options = ItemAddOptions::new(ItemAddValue::Data {
            class: ItemClass::generic_password(),
            data: CFData::from_buffer(&key),
        });
        options.set_service(SERVICE).set_account_name(account);
        match add_item(options.to_dictionary()) {
            Ok(()) => Ok(key),
            Err(e) if e.code() == errSecDuplicateItem => {
                read()?.ok_or_else(|| "キーチェーンの暗号鍵が見つかりません".to_string())
            }
            Err(e) => Err(format!("キーチェーンに暗号鍵を保存できません: {e}")),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn sealed_blob_is_versioned_and_tamper_evident() {
            let sealed = protect(b"secret").unwrap();
            assert_eq!(sealed[0], VERSION);
            assert_ne!(protect(b"secret").unwrap(), sealed, "nonce must differ");
            assert_eq!(unprotect(&sealed).unwrap(), b"secret");
            let mut flipped = sealed.clone();
            *flipped.last_mut().unwrap() ^= 1;
            assert!(unprotect(&flipped).is_err());
            let mut other_version = sealed;
            other_version[0] = VERSION + 1;
            assert!(unprotect(&other_version).is_err());
            assert!(unprotect(&[]).is_err());
        }

        /// 本物のログインキーチェーンに試験用の項目を作って消す。人が手で実行する:
        /// `cargo test --lib keychain_round_trip -- --ignored`
        #[test]
        #[ignore]
        fn keychain_round_trip() {
            use security_framework::passwords::delete_generic_password;
            let account = format!("{ACCOUNT}-test-{}", std::process::id());
            let first = keychain_key(&account);
            let second = keychain_key(&account);
            let _ = delete_generic_password(SERVICE, &account);
            assert_eq!(first.unwrap(), second.unwrap());
        }
    }
}

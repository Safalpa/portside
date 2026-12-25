//! Passwords, passphrases and API keys, encrypted with one master password.
//!
//! Argon2id turns the master password into a key; XChaCha20-Poly1305 encrypts everything
//! and detects tampering. The key and the secrets exist only in memory while unlocked.

use crate::store::{Data, write_atomic};
use anyhow::{Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use zeroize::{Zeroize, Zeroizing};

const FILE: &str = "vault.json";
const AAD: &[u8] = b"portside vault v1";

#[derive(Clone, Serialize, Deserialize)]
struct Sealed {
    version: u32,
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    salt: String,
    nonce: String,
    data: String,
}

struct Open {
    key: Zeroizing<[u8; 32]>,
    header: Sealed,
    secrets: BTreeMap<String, String>,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.secrets.values_mut().for_each(Zeroize::zeroize);
    }
}

pub struct Vault {
    data: Data,
    open: Option<Open>,
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| anyhow!("no randomness available: {e}"))?;
    Ok(b)
}

fn derive(password: &str, h: &Sealed) -> Result<Zeroizing<[u8; 32]>> {
    // Refuse absurd costs from a tampered file rather than freezing the PC.
    if h.memory_kib > 1 << 20 || h.passes > 20 || h.lanes > 16 {
        bail!("The vault file is damaged.");
    }
    let params = Params::new(h.memory_kib, h.passes, h.lanes, Some(32)).map_err(|e| anyhow!("{e}"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), &B64.decode(&h.salt)?, key.as_mut())
        .map_err(|e| anyhow!("{e}"))?;
    Ok(key)
}

fn cipher(key: &[u8; 32]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new_from_slice(key).expect("the key is 32 bytes")
}

impl Vault {
    pub fn new(data: Data) -> Vault {
        Vault { data, open: None }
    }
    pub fn exists(&self) -> bool {
        self.data.path(FILE).exists()
    }
    pub fn unlocked(&self) -> bool {
        self.open.is_some()
    }
    pub fn lock(&mut self) {
        self.open = None;
    }

    pub fn create(&mut self, password: &str) -> Result<()> {
        if self.exists() {
            bail!("There is already a vault.");
        }
        if password.chars().count() < 8 {
            bail!("Use at least 8 characters.");
        }
        let header = Sealed {
            version: 1,
            memory_kib: 64 * 1024,
            passes: 3,
            lanes: 1,
            salt: B64.encode(random::<16>()?),
            nonce: String::new(),
            data: String::new(),
        };
        self.open = Some(Open { key: derive(password, &header)?, header, secrets: BTreeMap::new() });
        self.save()
    }

    pub fn unlock(&mut self, password: &str) -> Result<()> {
        let header: Sealed =
            serde_json::from_slice(&std::fs::read(self.data.path(FILE))?).map_err(|_| anyhow!("The vault file is damaged."))?;
        if header.version != 1 {
            bail!("This vault was made by a newer version of the app.");
        }
        let key = derive(password, &header)?;
        let nonce: [u8; 24] = B64.decode(&header.nonce)?.try_into().map_err(|_| anyhow!("The vault file is damaged."))?;
        let plain = Zeroizing::new(
            cipher(&key)
                .decrypt(&nonce.into(), Payload { msg: &B64.decode(&header.data)?, aad: AAD })
                .map_err(|_| anyhow!("That master password is not right."))?,
        );
        self.open = Some(Open { key, header, secrets: serde_json::from_slice(&plain)? });
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<Zeroizing<String>> {
        self.open.as_ref()?.secrets.get(name).cloned().map(Zeroizing::new)
    }

    pub fn set(&mut self, name: &str, secret: &str) -> Result<()> {
        let o = self.open.as_mut().ok_or_else(|| anyhow!("The vault is locked."))?;
        if let Some(mut old) = o.secrets.insert(name.to_owned(), secret.to_owned()) {
            old.zeroize();
        }
        self.save()
    }

    pub fn remove(&mut self, name: &str) -> Result<()> {
        let Some(o) = self.open.as_mut() else { return Ok(()) };
        match o.secrets.remove(name) {
            Some(mut old) => {
                old.zeroize();
                self.save()
            }
            None => Ok(()),
        }
    }

    /// Removes every secret whose name `keep` turns down.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) -> Result<()> {
        let Some(o) = self.open.as_mut() else { return Ok(()) };
        let gone: Vec<String> = o.secrets.keys().filter(|k| !keep(k)).cloned().collect();
        for k in &gone {
            if let Some(mut old) = o.secrets.remove(k) {
                old.zeroize();
            }
        }
        if gone.is_empty() { Ok(()) } else { self.save() }
    }

    fn save(&mut self) -> Result<()> {
        let o = self.open.as_mut().ok_or_else(|| anyhow!("The vault is locked."))?;
        let nonce = random::<24>()?; // A nonce must never repeat, so every save gets a new one.
        let plain = Zeroizing::new(serde_json::to_vec(&o.secrets)?);
        let sealed = cipher(&o.key)
            .encrypt(&nonce.into(), Payload { msg: &plain, aad: AAD })
            .map_err(|_| anyhow!("encryption failed"))?;
        o.header.nonce = B64.encode(nonce);
        o.header.data = B64.encode(sealed);
        write_atomic(&self.data.path(FILE), &serde_json::to_vec_pretty(&o.header)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_data;

    #[test]
    fn secrets_survive_a_restart_and_are_not_readable_on_disk() {
        let d = temp_data();
        let mut v = Vault::new(d.clone());
        assert!(!v.exists());
        assert!(v.create("short").is_err());
        v.create("correct horse").unwrap();
        v.set("host:1", "hunter2-secret").unwrap();
        v.set("host:2", "other").unwrap();
        v.remove("host:2").unwrap();
        let raw = std::fs::read_to_string(d.path(FILE)).unwrap();
        assert!(!raw.contains("hunter2") && !raw.contains("host:1"));

        let mut v = Vault::new(d.clone());
        assert!(v.exists() && !v.unlocked() && v.get("host:1").is_none());
        assert!(v.set("x", "y").is_err());
        assert!(v.unlock("wrong password").is_err() && !v.unlocked());
        v.unlock("correct horse").unwrap();
        assert_eq!(v.get("host:1").unwrap().as_str(), "hunter2-secret");
        assert!(v.get("host:2").is_none());
        assert!(v.create("another one").is_err());
        v.lock();
        assert!(v.get("host:1").is_none());
        let _ = std::fs::remove_dir_all(d.0);
    }

    #[test]
    fn tampering_is_refused_and_saves_use_new_nonces() {
        let d = temp_data();
        let mut v = Vault::new(d.clone());
        v.create("correct horse").unwrap();
        let read = || serde_json::from_slice::<Sealed>(&std::fs::read(d.path(FILE)).unwrap()).unwrap();
        let first = read();
        v.set("a", "b").unwrap();
        let mut s = read();
        assert_ne!(first.nonce, s.nonce);
        let mut data = B64.decode(&s.data).unwrap();
        data[0] ^= 1;
        s.data = B64.encode(data);
        std::fs::write(d.path(FILE), serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(Vault::new(d.clone()).unlock("correct horse").is_err());
        s.memory_kib = u32::MAX;
        std::fs::write(d.path(FILE), serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(Vault::new(d.clone()).unlock("correct horse").is_err());
        let _ = std::fs::remove_dir_all(d.0);
    }
}

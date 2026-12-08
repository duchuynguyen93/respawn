//! The HoYoLAB cookie on disk: encrypted with DPAPI (`CryptProtectData`) for the current
//! Windows user, so another user of the PC, or a copy of the file on another PC, cannot read it.
//! No UI prompt (`CRYPTPROTECT_UI_FORBIDDEN`). Errors carry the Windows error text only.

use std::fs;
use std::path::PathBuf;

use respawn_core::hoyolab::{Secret, SecretStore};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::w;

/// Extra data mixed into the key, so a blob from another program that uses DPAPI does not
/// decrypt here. Not a secret.
const ENTROPY: &[u8] = b"respawn-hoyolab-v1";

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    }
}

/// Copies the blob Windows allocated and frees it.
///
/// # Safety
/// `out` must be an output blob filled by a successful DPAPI call.
unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if out.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: DPAPI returned `cbData` bytes at `pbData`.
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    // SAFETY: the buffer was allocated by DPAPI with LocalAlloc and is not used afterwards.
    unsafe { LocalFree(Some(HLOCAL(out.pbData.cast()))) };
    bytes
}

pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    let input = blob(plain);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `input` and `entropy` point into slices that outlive the call; `out` is a valid
    // output parameter.
    unsafe {
        CryptProtectData(
            &input,
            w!("Respawn HoYoLAB"),
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    }
    .map_err(|e| format!("DPAPI could not encrypt: {e}"))?;
    // SAFETY: the call succeeded.
    Ok(unsafe { take(out) })
}

pub fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
    let input = blob(cipher);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect`.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    }
    .map_err(|e| format!("DPAPI could not decrypt: {e}"))?;
    // SAFETY: the call succeeded.
    Ok(unsafe { take(out) })
}

pub struct DpapiStore {
    path: PathBuf,
}

impl DpapiStore {
    pub fn new(path: PathBuf) -> DpapiStore {
        DpapiStore { path }
    }
}

impl SecretStore for DpapiStore {
    fn load(&self) -> Result<Option<Secret>, String> {
        let cipher = match fs::read(&self.path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read {}: {e}", self.path.display())),
        };
        let plain = unprotect(&cipher)?;
        String::from_utf8(plain)
            .map(|s| Some(Secret::new(s)))
            .map_err(|_| "the stored cookie is not text".to_string())
    }

    fn save(&self, secret: &Secret) -> Result<(), String> {
        let cipher = protect(secret.expose().as_bytes())?;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        fs::write(&tmp, cipher).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &self.path)
            .map_err(|e| format!("cannot replace {}: {e}", self.path.display()))
    }

    fn clear(&self) -> Result<(), String> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("cannot remove {}: {e}", self.path.display())),
        }
    }

    fn persistent(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_the_file_is_not_plain_text() {
        let dir = std::env::temp_dir().join(format!("respawn-dpapi-{}", std::process::id()));
        let store = DpapiStore::new(dir.join("hoyolab.bin"));
        assert_eq!(store.load().unwrap(), None);
        store
            .save(&Secret::new("ltoken_v2=TOPSECRET; ltuid_v2=1"))
            .unwrap();
        let raw = fs::read(dir.join("hoyolab.bin")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("TOPSECRET"));
        assert_eq!(
            store.load().unwrap().unwrap().expose(),
            "ltoken_v2=TOPSECRET; ltuid_v2=1"
        );
        store.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(unprotect(b"not a dpapi blob").is_err());
    }
}

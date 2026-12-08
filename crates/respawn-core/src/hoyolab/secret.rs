//! Where the cookie is kept between runs. The core never writes it itself: the platform gives
//! a [`SecretStore`] (Windows DPAPI in `respawn-win`, plain memory elsewhere).

use std::sync::{Arc, Mutex};

/// A secret text. `Debug` never shows it, so it can travel in commands and events that get
/// logged with `{:?}`.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Secret {
        Secret(text.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl From<String> for Secret {
    fn from(s: String) -> Secret {
        Secret(s)
    }
}

impl From<&str> for Secret {
    fn from(s: &str) -> Secret {
        Secret(s.to_string())
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secret(***)")
    }
}

/// Keeps one secret. Errors are plain text and never contain the secret.
pub trait SecretStore: Send + Sync {
    fn load(&self) -> Result<Option<Secret>, String>;
    fn save(&self, secret: &Secret) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
    /// Survives a restart of the app.
    fn persistent(&self) -> bool;
}

/// Keeps the secret in memory only.
#[derive(Default)]
pub struct MemorySecretStore {
    slot: Mutex<Option<Secret>>,
}

impl MemorySecretStore {
    pub fn new() -> MemorySecretStore {
        MemorySecretStore::default()
    }

    pub fn with(secret: Secret) -> MemorySecretStore {
        MemorySecretStore {
            slot: Mutex::new(Some(secret)),
        }
    }

    pub fn shared() -> Arc<dyn SecretStore> {
        Arc::new(MemorySecretStore::new())
    }
}

impl SecretStore for MemorySecretStore {
    fn load(&self) -> Result<Option<Secret>, String> {
        Ok(self.slot.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn save(&self, secret: &Secret) -> Result<(), String> {
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(secret.clone());
        Ok(())
    }

    fn clear(&self) -> Result<(), String> {
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    fn persistent(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_text() {
        let s = Secret::new("ltoken_v2=TOPSECRET");
        assert!(!format!("{s:?}").contains("TOPSECRET"));
        assert_eq!(s.expose(), "ltoken_v2=TOPSECRET");
    }

    #[test]
    fn memory_store_round_trip() {
        let store = MemorySecretStore::new();
        assert_eq!(store.load().unwrap(), None);
        store.save(&Secret::new("a")).unwrap();
        assert_eq!(store.load().unwrap(), Some(Secret::new("a")));
        store.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
        assert!(!store.persistent());
    }
}

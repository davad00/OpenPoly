//! Poliigon account token storage.
//!
//! The original keeps the access token in its settings ini (`addon.py`
//! `set_api_token`: `[user] token`). OpenPoly keeps it in the OS
//! credential store instead (Windows Credential Manager, macOS Keychain,
//! Secret Service on Linux) through the `keyring` crate. The token is never
//! logged or written to a file.
use std::sync::Mutex;

/// Credential Manager target: service `OpenPoly`, user `poliigon`.
pub const KEYRING_SERVICE: &str = "OpenPoly";
pub const KEYRING_USER: &str = "poliigon";

/// Where the access token lives between runs.
pub trait TokenStore: Send + Sync {
    fn load(&self) -> Option<String>;
    fn save(&self, token: &str) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
}

/// The OS credential store.
#[derive(Debug, Default, Clone, Copy)]
pub struct KeyringTokenStore;

impl KeyringTokenStore {
    fn entry() -> Result<keyring::Entry, String> {
        keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).map_err(|e| e.to_string())
    }
}

impl TokenStore for KeyringTokenStore {
    fn load(&self) -> Option<String> {
        match Self::entry().and_then(|e| e.get_password().map_err(|e| e.to_string())) {
            Ok(t) if !t.is_empty() => Some(t),
            _ => None,
        }
    }
    fn save(&self, token: &str) -> Result<(), String> {
        Self::entry()?.set_password(token).map_err(|e| e.to_string())
    }
    fn clear(&self) -> Result<(), String> {
        match Self::entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// In-memory store for tests and for sessions that must not persist.
#[derive(Debug, Default)]
pub struct MemoryTokenStore(Mutex<Option<String>>);

impl MemoryTokenStore {
    pub fn with_token(token: &str) -> Self {
        Self(Mutex::new(Some(token.to_string())))
    }
}

impl TokenStore for MemoryTokenStore {
    fn load(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
    fn save(&self, token: &str) -> Result<(), String> {
        *self.0.lock().unwrap() = Some(token.to_string());
        Ok(())
    }
    fn clear(&self) -> Result<(), String> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

/// `log_in_with_website`: the browser page to open and the token to poll
/// `/validate/login` with.
#[derive(Clone)]
pub struct WebsiteLogin {
    pub login_url: String,
    pub login_token: String,
}

impl std::fmt::Debug for WebsiteLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Both fields can carry the login secret.
        f.debug_struct("WebsiteLogin").finish_non_exhaustive()
    }
}

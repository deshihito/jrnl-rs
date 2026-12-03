//! OS keyring access, mirroring jrnl's `jrnl/keyring.py`.
//!
//! Passwords are stored under the service name `"jrnl"` with the
//! journal name as the username — the same coordinates Python's
//! `keyring` library uses (`keyring.set_password("jrnl", journal_name,
//! password)`), so passwords stored by jrnl are found by jrnl-rs and
//! vice versa whenever both talk to the same backend.
//!
//! jrnl distinguishes two failure modes, and so does this module:
//! `NoKeyringError` (no usable backend) maps to
//! [`KeyringError::NoBackend`]; any other `KeyringError` maps to
//! [`KeyringError::Other`]. Callers render the messages, mirroring
//! jrnl's `get_keyring_password` / `set_keyring_password` wrappers.

/// Service name under which journal passwords are stored.
pub const SERVICE: &str = "jrnl";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringError {
    /// No keyring backend is available (jrnl's `NoKeyringError`).
    NoBackend,
    /// Any other keyring failure (jrnl's `KeyringError`).
    Other(String),
}

/// Classifies an error from the `keyring` crate into jrnl's two
/// failure modes. The `keyring` crate reports a missing Secret
/// Service / D-Bus session as platform failures with the transport
/// error in the message, so those are recognised by their text;
/// `NoStorageAccess` is the crate's own "no storage" signal.
fn classify(err: keyring::Error) -> KeyringError {
    if matches!(err, keyring::Error::NoStorageAccess(_)) {
        return KeyringError::NoBackend;
    }
    let msg = err.to_string();
    let lower = msg.to_lowercase();
    for marker in [
        "dbus",
        "d-bus",
        "secret service",
        "serviceunknown",
        "unable to connect",
        "no such interface",
        "connection closed",
    ] {
        if lower.contains(marker) {
            return KeyringError::NoBackend;
        }
    }
    KeyringError::Other(msg)
}

/// A password store keyed by journal name. The production
/// implementation is [`OsStore`]; tests substitute an in-memory one.
pub trait Store {
    fn get(&self, journal_name: &str) -> Result<Option<String>, KeyringError>;
    fn set(&self, journal_name: &str, password: &str) -> Result<(), KeyringError>;
}

/// The OS keyring, via the `keyring` crate.
pub struct OsStore;

impl Store for OsStore {
    fn get(&self, journal_name: &str) -> Result<Option<String>, KeyringError> {
        let entry = keyring::Entry::new(SERVICE, journal_name).map_err(classify)?;
        match entry.get_password() {
            Ok(password) => Ok(Some(password)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(classify(e)),
        }
    }

    fn set(&self, journal_name: &str, password: &str) -> Result<(), KeyringError> {
        let entry = keyring::Entry::new(SERVICE, journal_name).map_err(classify)?;
        entry.set_password(password).map_err(classify)
    }
}

/// jrnl's `get_keyring_password`: the stored password for a journal,
/// or `None` when nothing is stored.
pub fn get_password(journal_name: &str) -> Result<Option<String>, KeyringError> {
    OsStore.get(journal_name)
}

/// jrnl's `set_keyring_password`: store a journal's password.
pub fn set_password(journal_name: &str, password: &str) -> Result<(), KeyringError> {
    OsStore.set(journal_name, password)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// In-memory store that records the coordinates it was called
    /// with, so tests can pin the service/username rule.
    #[derive(Default)]
    struct MockStore {
        passwords: Mutex<HashMap<(String, String), String>>,
        calls: Mutex<Vec<(String, String)>>,
    }

    impl Store for MockStore {
        fn get(&self, journal_name: &str) -> Result<Option<String>, KeyringError> {
            self.calls
                .lock()
                .unwrap()
                .push((SERVICE.to_string(), journal_name.to_string()));
            Ok(self
                .passwords
                .lock()
                .unwrap()
                .get(&(SERVICE.to_string(), journal_name.to_string()))
                .cloned())
        }

        fn set(&self, journal_name: &str, password: &str) -> Result<(), KeyringError> {
            self.calls
                .lock()
                .unwrap()
                .push((SERVICE.to_string(), journal_name.to_string()));
            self.passwords.lock().unwrap().insert(
                (SERVICE.to_string(), journal_name.to_string()),
                password.to_string(),
            );
            Ok(())
        }
    }

    #[test]
    fn service_is_jrnl_and_username_is_journal_name() {
        let store = MockStore::default();
        store.set("work", "secret").unwrap();
        assert_eq!(store.get("work").unwrap().as_deref(), Some("secret"));
        assert_eq!(store.get("default").unwrap(), None);
        // Every call used service "jrnl" and the journal name as user.
        for call in store.calls.lock().unwrap().iter() {
            assert_eq!(call.0, "jrnl");
        }
        assert_eq!(store.calls.lock().unwrap()[0].1, "work");
    }

    #[test]
    fn classify_maps_missing_backend() {
        let dbus_err = keyring::Error::PlatformFailure(Box::new(std::io::Error::new(
            std::io::ErrorKind::Other,
            "org.freedesktop.DBus.Error.ServiceUnknown",
        )));
        assert_eq!(classify(dbus_err), KeyringError::NoBackend);

        let no_storage = keyring::Error::NoStorageAccess(Box::new(std::io::Error::new(
            std::io::ErrorKind::Other,
            "no storage",
        )));
        assert_eq!(classify(no_storage), KeyringError::NoBackend);
    }

    #[test]
    fn classify_keeps_other_failures() {
        let err = keyring::Error::PlatformFailure(Box::new(std::io::Error::new(
            std::io::ErrorKind::Other,
            "some unrelated failure",
        )));
        assert!(matches!(classify(err), KeyringError::Other(_)));
    }
}

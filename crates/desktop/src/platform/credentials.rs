//! Provider keys and logins in the OS credential store: Credential Manager on
//! Windows and the login Keychain on macOS.
//!
//! If the store is missing or locked, secrets are kept in memory for this
//! session only, and Settings says so. Secrets never go to the database or
//! the logs.

use std::collections::HashMap;

const SERVICE: &str = "Torflix";

/// Where a secret was kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Storage {
    Os,
    /// Forgotten when Torflix quits.
    Session {
        reason: String,
    },
}

pub trait Backend {
    fn get(&self, name: &str) -> Result<Option<String>, String>;
    fn set(&self, name: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, name: &str) -> Result<(), String>;
}

struct Keyring;

fn entry(name: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, name).map_err(|e| e.to_string())
}

impl Backend for Keyring {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        match entry(name)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn set(&self, name: &str, secret: &str) -> Result<(), String> {
        entry(name)?.set_password(secret).map_err(|e| e.to_string())
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        match entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

pub struct Credentials {
    backend: Option<Box<dyn Backend>>,
    session: HashMap<String, String>,
    storage: Storage,
}

impl Credentials {
    /// Use the OS store if a read succeeds, otherwise session-only storage.
    pub fn os() -> Self {
        Self::with(Box::new(Keyring))
    }

    pub fn with(backend: Box<dyn Backend>) -> Self {
        match backend.get("availability-check") {
            Ok(_) => Self {
                backend: Some(backend),
                session: HashMap::new(),
                storage: Storage::Os,
            },
            Err(reason) => Self::session_only(reason),
        }
    }

    pub fn session_only(reason: String) -> Self {
        log::warn!("Credential store unavailable, keeping secrets for this session only: {reason}");
        Self {
            backend: None,
            session: HashMap::new(),
            storage: Storage::Session { reason },
        }
    }

    /// Where new secrets go.
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    pub fn get(&self, name: &str) -> Option<String> {
        self.read(name)
            .inspect_err(|e| log::warn!("Cannot read a saved credential: {e}"))
            .ok()
            .flatten()
    }

    /// A secret, or why the OS store cannot read it now, for example
    /// because it locked after Torflix started.
    pub fn read(&self, name: &str) -> Result<Option<String>, String> {
        if let Some(secret) = self.session.get(name) {
            return Ok(Some(secret.clone()));
        }
        match &self.backend {
            Some(backend) => backend.get(name),
            None => Ok(None),
        }
    }

    /// Save a secret. If the OS store refuses it, keep it for this session.
    pub fn set(&mut self, name: &str, secret: &str) -> Storage {
        if let Some(backend) = &self.backend {
            match backend.set(name, secret) {
                Ok(()) => {
                    self.session.remove(name);
                    return Storage::Os;
                }
                Err(reason) => {
                    log::warn!("Cannot save a credential, keeping it for this session: {reason}");
                    self.session.insert(name.into(), secret.into());
                    return Storage::Session { reason };
                }
            }
        }
        self.session.insert(name.into(), secret.into());
        self.storage.clone()
    }

    pub fn delete(&mut self, name: &str) -> Result<(), String> {
        self.session.remove(name);
        match &self.backend {
            Some(backend) => backend.delete(name),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[derive(Default, Clone)]
    struct Memory {
        secrets: Rc<RefCell<HashMap<String, String>>>,
        refuse_writes: bool,
    }

    impl Backend for Memory {
        fn get(&self, name: &str) -> Result<Option<String>, String> {
            Ok(self.secrets.borrow().get(name).cloned())
        }
        fn set(&self, name: &str, secret: &str) -> Result<(), String> {
            if self.refuse_writes {
                return Err("locked".into());
            }
            self.secrets.borrow_mut().insert(name.into(), secret.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<(), String> {
            self.secrets.borrow_mut().remove(name);
            Ok(())
        }
    }

    struct Missing;

    impl Backend for Missing {
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            Err("no credential store".into())
        }
        fn set(&self, _: &str, _: &str) -> Result<(), String> {
            unreachable!("never used once unavailable")
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            unreachable!("never used once unavailable")
        }
    }

    #[test]
    fn secrets_persist_in_the_os_store() {
        let memory = Memory::default();
        let mut credentials = Credentials::with(Box::new(memory.clone()));
        assert_eq!(credentials.storage(), &Storage::Os);
        assert_eq!(credentials.set("tmdb", "s3cret"), Storage::Os);
        // A later session reads it back.
        let again = Credentials::with(Box::new(memory.clone()));
        assert_eq!(again.get("tmdb").as_deref(), Some("s3cret"));
        credentials.delete("tmdb").unwrap();
        assert_eq!(again.get("tmdb"), None);
    }

    #[test]
    fn an_unavailable_store_keeps_secrets_for_the_session() {
        let mut credentials = Credentials::with(Box::new(Missing));
        assert!(matches!(credentials.storage(), Storage::Session { .. }));
        assert!(matches!(
            credentials.set("tmdb", "s3cret"),
            Storage::Session { .. }
        ));
        assert_eq!(credentials.get("tmdb").as_deref(), Some("s3cret"));
        credentials.delete("tmdb").unwrap();
        assert_eq!(credentials.get("tmdb"), None);
    }

    #[test]
    fn a_refused_write_falls_back_for_that_secret() {
        let memory = Memory {
            refuse_writes: true,
            ..Default::default()
        };
        let mut credentials = Credentials::with(Box::new(memory.clone()));
        let stored = credentials.set("tmdb", "s3cret");
        assert_eq!(
            stored,
            Storage::Session {
                reason: "locked".into()
            }
        );
        assert_eq!(credentials.get("tmdb").as_deref(), Some("s3cret"));
        assert!(memory.secrets.borrow().is_empty());
    }
}

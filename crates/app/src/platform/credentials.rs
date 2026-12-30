//! Provider keys and logins in the OS credential store: Credential Manager on
//! Windows and the login Keychain on macOS.
//!
//! If the store is missing or locked, secrets are kept in memory for this
//! session only, and Settings says so. Secrets never go to the database or
//! the logs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const SERVICE: &str = "Torflix";
/// A store that would not say whether it holds a secret is asked again after
/// this: it may be locked, or the viewer said no to its question.
const ASK_AGAIN: Duration = Duration::from_secs(60);

/// Where a secret was kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Storage {
    Os,
    /// Forgotten when Torflix quits.
    Session {
        reason: String,
    },
}

pub trait Backend: Send {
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

/// Windows keeps at most 2560 bytes, 1280 UTF-16 units, in one credential.
/// A longer secret, such as many indexers, is kept in pieces of this size.
const PIECE: usize = 1200;
/// What the credential holds instead of a secret kept in pieces, followed by
/// which of two sets they are in and how many they are, as in `a7`.
const IN_PIECES: &str = "\u{1}pieces:";

fn pieces_of(secret: &str) -> Vec<String> {
    // The Keychain has no such limit, and may ask for each entry.
    if !cfg!(windows) {
        return vec![secret.to_owned()];
    }
    let mut pieces = vec![String::new()];
    let mut size = 0;
    for c in secret.chars() {
        size += c.len_utf16();
        if size > PIECE {
            pieces.push(String::new());
            size = c.len_utf16();
        }
        pieces.last_mut().expect("never empty").push(c);
    }
    pieces
}

/// The names of the pieces a credential that holds `head` is kept in.
fn piece_names(name: &str, head: Option<&str>) -> Vec<String> {
    head.and_then(|h| {
        let (set, count) = h.strip_prefix(IN_PIECES)?.split_at_checked(1)?;
        let count: usize = count.parse().ok()?;
        Some((0..count).map(|i| format!("{name}.{set}{i}")).collect())
    })
    .unwrap_or_default()
}

fn read_whole(backend: &dyn Backend, name: &str) -> Result<Option<String>, String> {
    let head = backend.get(name)?;
    let names = piece_names(name, head.as_deref());
    if names.is_empty() {
        return Ok(head);
    }
    let piece = |name: &String| backend.get(name)?.ok_or("a part of it is missing".into());
    names.iter().map(piece).collect::<Result<_, _>>().map(Some)
}

/// Pieces go to the set not in use, so the secret there was stands until all
/// of the new one is written.
fn write_whole(backend: &dyn Backend, name: &str, secret: &str) -> Result<(), String> {
    let head = backend.get(name)?;
    let old = piece_names(name, head.as_deref());
    let pieces = pieces_of(secret);
    let (head, new) = if pieces.len() == 1 {
        (secret.to_owned(), Vec::new())
    } else {
        let set = match old.first() {
            Some(first) if *first == format!("{name}.a0") => 'b',
            _ => 'a',
        };
        let head = format!("{IN_PIECES}{set}{}", pieces.len());
        let names = piece_names(name, Some(&head));
        (head, names)
    };
    let written = new
        .iter()
        .zip(&pieces)
        .try_for_each(|(name, piece)| backend.set(name, piece))
        .and_then(|()| backend.set(name, &head));
    let unused = if written.is_ok() { &old } else { &new };
    for name in unused {
        if let Err(e) = backend.delete(name) {
            log::warn!("Cannot remove an unused part of a credential: {e}");
        }
    }
    written
}

#[derive(Clone, Copy)]
enum Held {
    Yes,
    No,
    /// It could not be asked, at this time.
    Unknown(Instant),
}

pub struct Credentials {
    backend: Option<Box<dyn Backend>>,
    session: HashMap<String, String>,
    storage: Storage,
    /// Which secrets the store was found to hold, never what they are:
    /// asking it takes a while, and pages ask each time they are drawn.
    held: RefCell<HashMap<String, Held>>,
}

/// A name nothing is kept under.
const NOTHING: &str = "availability-check";

/// Reach the OS store from this thread. The first question takes a program
/// some 10 ms, the next ones less than a tenth of one, whoever asks.
pub fn reach() {
    let _ = Keyring.get(NOTHING);
}

impl Credentials {
    /// Use the OS store if a read succeeds, otherwise session-only storage.
    pub fn os() -> Self {
        Self::with(Box::new(Keyring))
    }

    pub fn with(backend: Box<dyn Backend>) -> Self {
        match backend.get(NOTHING) {
            Ok(_) => Self {
                backend: Some(backend),
                session: HashMap::new(),
                storage: Storage::Os,
                held: Default::default(),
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
            held: Default::default(),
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
        let found = match &self.backend {
            Some(backend) => read_whole(&**backend, name),
            None => Ok(None),
        };
        let mut held = self.held.borrow_mut();
        let now = match &found {
            Ok(Some(secret)) if !secret.trim().is_empty() => Held::Yes,
            Ok(_) => Held::No,
            // It was there, and is still: the store locked since.
            Err(_) if matches!(held.get(name), Some(Held::Yes)) => Held::Yes,
            Err(_) => Held::Unknown(Instant::now()),
        };
        held.insert(name.into(), now);
        drop(held);
        found
    }

    /// Whether there is a secret, and not a blank one, as the last reading
    /// of it found. Only the first time is the OS store asked for it.
    pub fn has(&self, name: &str) -> bool {
        let known = self.held.borrow().get(name).copied();
        match known {
            Some(Held::Yes) => true,
            Some(Held::No) => false,
            Some(Held::Unknown(at)) if at.elapsed() < ASK_AGAIN => false,
            _ => self.get(name).is_some_and(|s| !s.trim().is_empty()),
        }
    }

    /// Save a secret. If the OS store refuses it, keep it for this session.
    pub fn set(&mut self, name: &str, secret: &str) -> Storage {
        self.held.get_mut().remove(name);
        if let Some(backend) = &self.backend {
            match write_whole(&**backend, name, secret) {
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
        self.held.get_mut().remove(name);
        self.session.remove(name);
        let Some(backend) = &self.backend else {
            return Ok(());
        };
        let head = backend.get(name)?;
        backend.delete(name)?;
        piece_names(name, head.as_deref())
            .iter()
            .try_for_each(|piece| backend.delete(piece))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Default, Clone)]
    struct Memory {
        secrets: Arc<Mutex<HashMap<String, String>>>,
        refuse_writes: bool,
        /// Refuse a piece with this in it.
        refuse: Option<&'static str>,
        locked: Arc<AtomicBool>,
        asked: Arc<AtomicUsize>,
    }

    impl Backend for Memory {
        fn get(&self, name: &str) -> Result<Option<String>, String> {
            self.asked.fetch_add(1, Relaxed);
            if self.locked.load(Relaxed) {
                return Err("locked".into());
            }
            Ok(self.secrets.lock().unwrap().get(name).cloned())
        }
        fn set(&self, name: &str, secret: &str) -> Result<(), String> {
            if self.refuse_writes || self.refuse.is_some_and(|r| secret.contains(r)) {
                return Err("locked".into());
            }
            // As Windows does.
            if secret.encode_utf16().count() > 1280 {
                return Err("too long".into());
            }
            self.secrets
                .lock()
                .unwrap()
                .insert(name.into(), secret.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<(), String> {
            self.secrets.lock().unwrap().remove(name);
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
    fn whether_there_is_a_secret_is_asked_once() {
        let memory = Memory::default();
        let mut credentials = Credentials::with(Box::new(memory.clone()));
        let mut before = memory.asked.load(Relaxed);
        assert!((0..50).all(|_| !credentials.has("tmdb")));
        assert_eq!(memory.asked.load(Relaxed), before + 1);
        credentials.set("tmdb", "s3cret");
        before = memory.asked.load(Relaxed);
        assert!((0..50).all(|_| credentials.has("tmdb")));
        assert_eq!(memory.asked.load(Relaxed), before + 1);
        credentials.set("tmdb", " ");
        assert!(!credentials.has("tmdb"), "a blank one is none");
        credentials.set("tmdb", "s3cret");
        assert!(credentials.has("tmdb"));
        credentials.delete("tmdb").unwrap();
        assert!(!credentials.has("tmdb"));
    }

    /// A viewer who says no to the store's question is not asked again by
    /// every frame that is drawn.
    #[test]
    fn a_locked_store_is_asked_once_in_a_while() {
        let memory = Memory::default();
        let mut credentials = Credentials::with(Box::new(memory.clone()));
        memory
            .secrets
            .lock()
            .unwrap()
            .insert("tmdb".into(), "s3cret".into());
        memory.locked.store(true, Relaxed);
        let before = memory.asked.load(Relaxed);
        assert!((0..50).all(|_| !credentials.has("tmdb")));
        assert_eq!(memory.asked.load(Relaxed), before + 1);
        // Unlocked: whoever needs the secret itself reads it, and with that
        // it is known to be there.
        memory.locked.store(false, Relaxed);
        assert_eq!(credentials.get("tmdb").as_deref(), Some("s3cret"));
        assert!(credentials.has("tmdb"));
        // Taken out of the store by other means, which a reading notices.
        memory.secrets.lock().unwrap().clear();
        assert!(credentials.has("tmdb"));
        assert_eq!(credentials.get("tmdb"), None);
        assert!(!credentials.has("tmdb"));
        // Locked with a secret known to be in it: it is still there.
        credentials.set("tmdb", "s3cret");
        assert!(credentials.has("tmdb"));
        memory.locked.store(true, Relaxed);
        assert!(credentials.read("tmdb").is_err());
        assert!(credentials.has("tmdb"));
        memory.locked.store(false, Relaxed);
        credentials.delete("tmdb").unwrap();
        // Saving one asks anew whatever was known.
        memory.locked.store(true, Relaxed);
        assert!(credentials.read("tmdb").is_err());
        memory.locked.store(false, Relaxed);
        credentials.set("tmdb", "s3cret");
        assert!(credentials.has("tmdb"));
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
        assert!(memory.secrets.lock().unwrap().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_long_secret_is_kept_in_pieces() {
        let memory = Memory::default();
        let mut credentials = Credentials::with(Box::new(memory.clone()));
        let kept = |name: &str| {
            Credentials::with(Box::new(memory.clone()))
                .read(name)
                .unwrap()
        };
        let long = |c: char| format!("{c}\u{1f3ac}").repeat(1500);
        for secret in [long('x'), long('y'), "short".to_owned(), long('z')] {
            assert_eq!(credentials.set("sources", &secret), Storage::Os);
            assert_eq!(kept("sources"), Some(secret.clone()));
            // Nothing is left of the one before.
            let entries = memory.secrets.lock().unwrap().len();
            assert_eq!(entries, if secret == "short" { 1 } else { 5 });
        }
        // A write that stops half way leaves what there was.
        let mut stopped = Credentials::with(Box::new(Memory {
            refuse: Some("end"),
            ..memory.clone()
        }));
        let stored = stopped.set("sources", &(long('w') + "end"));
        assert!(matches!(stored, Storage::Session { .. }));
        assert_eq!(kept("sources"), Some(long('z')));
        assert_eq!(memory.secrets.lock().unwrap().len(), 5);
        credentials.delete("sources").unwrap();
        assert!(memory.secrets.lock().unwrap().is_empty());
    }
}

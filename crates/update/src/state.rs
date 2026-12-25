//! What the updater remembers between runs, in `<data>/updates/state.json`.
//!
//! After the helper swaps in a new version it records it as pending, with
//! where the previous one was kept. Each start of that version that shows its
//! window counts an attempt; the app confirms it once its database is open and
//! its window drawn, which deletes the previous version. A version that has
//! not been confirmed after [`MAX_TRIES`] starts is rolled back.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::install::{Action, Plan};
use crate::stage::Staged;

pub const FILE: &str = "state.json";
/// Starts a new version gets before it is rolled back.
pub const MAX_TRIES: u32 = 2;

/// A version installed but not yet confirmed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub version: String,
    pub installed_ms: i64,
    /// The application folder.
    pub install: PathBuf,
    /// The previous version, kept until this one is confirmed.
    pub previous: PathBuf,
    /// The executable relative to `install`.
    pub exe: PathBuf,
    pub attempts: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub pending: Option<Pending>,
    /// Versions rolled back here, never offered again.
    pub failed: Vec<String>,
    pub checked_ms: Option<i64>,
    pub staged: Option<Staged>,
}

impl State {
    /// The state in `dir`, or a fresh one if it is missing or unreadable.
    pub fn load(dir: &Path) -> State {
        fs::read(dir.join(FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Write the state, replacing the old file only once the new one is
    /// complete.
    pub fn save(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        let partial = dir.join(format!("{FILE}.partial"));
        fs::write(
            &partial,
            serde_json::to_vec_pretty(self).expect("the state serializes"),
        )?;
        fs::rename(&partial, dir.join(FILE))?;
        Ok(())
    }

    /// Change the state on disk. The app's update worker and its trial
    /// confirmation both write it, so each change starts from the latest.
    pub fn update<T>(dir: &Path, change: impl FnOnce(&mut State) -> T) -> Result<T> {
        static WRITING: Mutex<()> = Mutex::new(());
        let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = State::load(dir);
        let value = change(&mut state);
        state.save(dir)?;
        Ok(value)
    }
}

/// What the app should do as it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Startup {
    /// No update is waiting for confirmation.
    Normal,
    /// This is a new version on trial: confirm it once it works.
    Trial { version: String },
    /// This version failed too often. Hand the plan to the helper and quit.
    Recover(Plan),
}

/// The plan that puts the version before `pending` back, then starts it
/// with `args`.
pub fn recovery(pending: &Pending, data_dir: &Path, args: &[String]) -> Plan {
    Plan {
        action: Action::Restore {
            version: pending.version.clone(),
        },
        wait_pid: Some(std::process::id()),
        install_dir: pending.install.clone(),
        exe: pending.exe.clone(),
        data_dir: data_dir.to_path_buf(),
        relaunch: true,
        args: args.to_vec(),
    }
}

/// Count this start of `version` and say what to do. `args` start the
/// previous version if this one is rolled back.
pub fn startup(data_dir: &Path, version: &str, args: &[String]) -> Startup {
    let dir = data_dir.join("updates");
    let mut state = State::load(&dir);
    let Some(pending) = state.pending.as_mut() else {
        return Startup::Normal;
    };
    if pending.version != version {
        // Another version is running, so the pending one is not being tried.
        log::warn!(
            "Update {} was pending, but {version} started; forgetting it",
            pending.version
        );
        state.pending = None;
        let _ = state.save(&dir);
        return Startup::Normal;
    }
    if pending.attempts >= MAX_TRIES {
        return Startup::Recover(recovery(pending, data_dir, args));
    }
    pending.attempts += 1;
    let version = pending.version.clone();
    if let Err(e) = state.save(&dir) {
        log::warn!("Cannot record the update's start: {e}");
    }
    Startup::Trial { version }
}

/// Whether `version` is on trial, without counting a start.
pub fn on_trial(data_dir: &Path, version: &str) -> bool {
    State::load(&data_dir.join("updates"))
        .pending
        .is_some_and(|pending| pending.version == version)
}

/// The pending version works: drop the previous one.
pub fn confirm(data_dir: &Path) -> Result<()> {
    let Some(pending) = State::update(&data_dir.join("updates"), |state| state.pending.take())?
    else {
        return Ok(());
    };
    if pending.previous.is_dir()
        && let Err(e) = fs::remove_dir_all(&pending.previous)
    {
        log::warn!("Cannot remove the previous version: {e}");
    }
    Ok(())
}

/// The recovery plan, if a version is on trial. Used when it cannot open
/// the database.
pub fn pending_recovery(data_dir: &Path, args: &[String]) -> Option<Plan> {
    State::load(&data_dir.join("updates"))
        .pending
        .map(|pending| recovery(&pending, data_dir, args))
}

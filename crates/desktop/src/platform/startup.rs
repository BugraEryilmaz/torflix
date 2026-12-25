//! Starting Torflix when the viewer signs in to Windows.
//!
//! Windows' own registration for this account is the only record, so what
//! Settings shows is what Windows will do. There is none on macOS.

#[cfg(windows)]
pub use imp::Startup;

/// Never made: macOS has no such setting.
#[cfg(target_os = "macos")]
pub enum Startup {}

#[cfg(target_os = "macos")]
impl Startup {
    pub fn installed() -> Option<Self> {
        None
    }

    pub fn is_on(&self) -> bool {
        match *self {}
    }

    pub fn set(&self, _on: bool) -> Result<(), String> {
        match *self {}
    }

    pub fn follow(&self) {
        match *self {}
    }
}

#[cfg(windows)]
mod imp {
    use std::path::Path;

    use torflix_update::install;
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_registry::{CURRENT_USER, Result};

    /// The programs Windows starts when this account signs in.
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    /// What the viewer switched off or on again in Task Manager or Windows'
    /// Settings, under the same names.
    const SWITCHED: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    /// The installer's script removes it by this name too.
    const NAME: &str = "Torflix";

    /// The registration of one program, under keys a test can replace.
    pub struct Startup {
        run: String,
        switched: String,
        command: String,
    }

    impl Startup {
        /// The running program's, if it was installed from a package: a
        /// development build or a test never registers itself.
        pub fn installed() -> Option<Self> {
            let exe = std::env::current_exe().ok()?;
            install::marker(exe.parent()?)
                .is_file()
                .then(|| Self::new(RUN, SWITCHED, &exe))
        }

        fn new(run: &str, switched: &str, exe: &Path) -> Self {
            Self {
                run: run.into(),
                switched: switched.into(),
                command: format!("\"{}\" --hidden", exe.display()),
            }
        }

        fn registered(&self) -> Option<String> {
            CURRENT_USER.open(&self.run).ok()?.get_string(NAME).ok()
        }

        /// Whether Windows will start Torflix.
        pub fn is_on(&self) -> bool {
            // An odd first byte means switched off. No value means on.
            let switched_off = CURRENT_USER
                .open(&self.switched)
                .and_then(|key| key.get_value(NAME))
                .is_ok_and(|value| value.first().is_some_and(|state| state & 1 == 1));
            self.registered().is_some() && !switched_off
        }

        /// Turning it on also undoes a switch-off in Windows, since the viewer
        /// asks for it here.
        pub fn set(&self, on: bool) -> std::result::Result<(), String> {
            let set = || {
                remove(&self.switched)?;
                if on {
                    CURRENT_USER
                        .create(&self.run)?
                        .set_string(NAME, &self.command)
                } else {
                    remove(&self.run)
                }
            };
            set().map_err(|e| e.to_string())
        }

        /// If the registered program is gone, because its folder was moved,
        /// register this one. Leaves a switch-off alone.
        pub fn follow(&self) {
            // The command is the quoted program and its option.
            let gone = |command: String| {
                (command.split('"').nth(1)).is_some_and(|exe| !Path::new(exe).exists())
            };
            if self.registered().is_some_and(gone)
                && let Err(e) = CURRENT_USER
                    .create(&self.run)
                    .and_then(|key| key.set_string(NAME, &self.command))
            {
                log::warn!("Windows still starts Torflix from its old place: {e}");
            }
        }
    }

    /// Remove Torflix's value from `key`, if it is there.
    fn remove(key: &str) -> Result<()> {
        let removed = CURRENT_USER
            .options()
            .write()
            .open(key)
            .and_then(|key| key.remove_value(NAME));
        match removed {
            Err(e) if e.code().0 == ERROR_FILE_NOT_FOUND.to_hresult().0 => Ok(()),
            result => result,
        }
    }

    /// A registration under a key of its own, which Windows never reads.
    #[cfg(test)]
    pub struct Scratch(String);

    #[cfg(test)]
    impl Scratch {
        pub fn new(name: &str) -> Self {
            Self(format!(
                r"Software\Torflix-test-{}-{name}",
                std::process::id()
            ))
        }

        pub fn startup(&self, exe: &str) -> Startup {
            let key = |name| format!(r"{}\{name}", self.0);
            Startup::new(&key("Run"), &key("Switched"), Path::new(exe))
        }

        /// What Windows notes when the viewer switches the entry in Task
        /// Manager.
        pub fn switch(&self, on: bool) {
            let mut state = [0u8; 12];
            state[0] = if on { 2 } else { 3 };
            CURRENT_USER
                .create(format!(r"{}\Switched", self.0))
                .unwrap()
                .set_bytes(NAME, windows_registry::Type::Bytes, &state)
                .unwrap();
        }
    }

    #[cfg(test)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = CURRENT_USER.remove_tree(&self.0);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const EXE: &str = r"C:\Users\Ada L\Programs\Torflix\torflix-desktop.exe";

        #[test]
        fn a_test_build_cannot_register_itself() {
            assert!(Startup::installed().is_none());
        }

        #[test]
        fn turning_it_on_registers_a_hidden_start_and_off_removes_it() {
            let scratch = Scratch::new("set");
            let startup = scratch.startup(EXE);
            assert!(!startup.is_on());
            startup.set(false).unwrap();

            startup.set(true).unwrap();
            assert!(startup.is_on());
            assert_eq!(startup.registered().unwrap(), format!("\"{EXE}\" --hidden"));

            startup.set(false).unwrap();
            assert!(!startup.is_on());
            assert_eq!(startup.registered(), None);
        }

        #[test]
        fn a_switch_in_task_manager_is_told_and_can_be_undone_here() {
            let scratch = Scratch::new("switch");
            let startup = scratch.startup(EXE);
            startup.set(true).unwrap();
            scratch.switch(false);
            assert!(!startup.is_on());
            scratch.switch(true);
            assert!(startup.is_on());

            scratch.switch(false);
            startup.set(true).unwrap();
            assert!(startup.is_on());
        }

        #[test]
        fn a_moved_program_takes_its_registration_along() {
            let scratch = Scratch::new("follow");
            let folder = tempfile::tempdir().unwrap();
            let exe = folder.path().join("torflix-desktop.exe");
            std::fs::write(&exe, "").unwrap();
            let (old, new) = (
                scratch.startup(&exe.to_string_lossy()),
                scratch.startup(EXE),
            );
            new.follow();
            assert_eq!(new.registered(), None);

            old.set(true).unwrap();
            scratch.switch(false);
            // A second copy leaves the first one's alone.
            new.follow();
            assert_eq!(new.registered(), Some(old.command.clone()));
            std::fs::remove_file(&exe).unwrap();
            new.follow();
            assert_eq!(new.registered(), Some(new.command.clone()));
            assert!(!new.is_on());
        }
    }
}

#[cfg(all(test, windows))]
pub use imp::Scratch;

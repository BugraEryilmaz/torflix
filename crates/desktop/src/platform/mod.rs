//! Operating system integration: directories, the single-instance lock,
//! logging, credential storage, the tray, starting with the system,
//! notifications, power, fullscreen apps, motion and the pointer.

pub mod credentials;
pub mod cursor;
pub mod fullscreen;
pub mod instance;
pub mod log;
pub mod media;
pub mod motion;
pub mod notify;
pub mod paths;
pub mod power;
pub mod redact;
pub mod startup;
pub mod tray;

//! Operating system integration: directories, the single-instance lock,
//! logging, credential storage, the tray, starting with the system,
//! notifications, power, fullscreen apps, motion and the pointer.

pub mod cursor;
pub mod instance;
pub mod log;
pub mod media;
pub mod motion;
pub mod startup;
pub mod tray;

pub use torflix_app::platform::{credentials, fullscreen, notify, paths, power, redact};

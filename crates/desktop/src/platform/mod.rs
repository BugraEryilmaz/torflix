//! Operating system integration: directories, the single-instance lock,
//! logging, credential storage, the tray, notifications and power.

pub mod credentials;
pub mod instance;
pub mod log;
pub mod notify;
pub mod paths;
pub mod power;
pub mod redact;
pub mod tray;

//! What the operating system knows or keeps: directories, credentials,
//! notifications, power and fullscreen apps. And what must not get into
//! the logs.

pub mod credentials;
pub mod fullscreen;
pub mod notify;
pub mod paths;
pub mod power;
pub mod redact;

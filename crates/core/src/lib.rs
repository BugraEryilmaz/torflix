//! Torflix domain types and deterministic policies. Adapters (the store, the
//! player, the desktop UI) depend on this crate, never the other way around.

pub mod catalog;
pub mod model;
pub mod policy;
pub mod settings;

pub use model::{Profile, ProfileId, Progress, Work, WorkId, WorkKind};
pub use settings::{
    DeviceSettings, Framing, HdrChoice, Invalid, ProfileSettings, Quality, SubtitleMode, TrackRule,
    UpdateMode,
};

//! Suggestions made on the device from a profile's whole history: every
//! title it watched, how it rated them, what it gave up on and what it was
//! into lately, all at once. See docs/recommendations.md.

pub mod import;
mod model;
mod suggest;
mod words;

pub use model::{About, Described, Model};
pub use suggest::{Pick, Reading, Reason, Release};

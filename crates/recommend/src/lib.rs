//! Suggestions made on the device from a profile's whole history: every
//! title it watched, how it rated them, what it gave up on and what it was
//! into lately, all at once. See docs/recommendations.md.

pub mod blend;
pub mod evaluate;
mod features;
pub mod import;
pub mod index;
mod kin;
mod kinds;
pub mod leaning;
pub mod likeness;
mod model;
mod netflix;
pub mod quiz;
pub mod shelves;
pub mod story;
mod subjects;
mod suggest;
pub mod traits;
pub mod words;

pub use index::{Index, IndexAbout, Show, Told};
pub use model::{About, Described, Model};
pub use suggest::{Known, Pick, Reading, Reason, Release};

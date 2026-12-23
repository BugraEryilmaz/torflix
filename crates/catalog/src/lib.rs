//! The catalog of series: read from TVmaze and Wikidata, described by
//! whoever researches it, and packed into the index suggestions are made
//! from. Nothing here knows of a viewer. See docs/catalog.md.

pub mod build;
pub mod encode;
pub mod identity;
pub mod model;
pub mod research;
pub mod run;
pub mod sources;
pub mod store;
pub mod web;

pub use build::Folder;
pub use run::{Catalog, Config, Limits, Report};

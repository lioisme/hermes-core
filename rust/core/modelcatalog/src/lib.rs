//! Normalized model facts parsed from external sources.
//! Storage projections, field overrides, and persistence belong to the host.

pub mod modelsdev;
pub mod preset;
pub mod provider;
pub mod record;

pub use record::{endpoint_key, family_key, is_text_model, CatalogRecord};

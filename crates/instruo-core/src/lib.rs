//! Platform-independent core of Instruo: the session model, step
//! normalization and template-based instruction text.

pub mod edits;
pub mod model;
pub mod normalize;
pub mod ocr_cache;
pub mod redact;
pub mod text;

pub use model::*;

//! Platform-independent core of sop-recorder: the session model, step
//! normalization and template-based instruction text.

pub mod model;
pub mod normalize;
pub mod redact;
pub mod text;

pub use model::*;

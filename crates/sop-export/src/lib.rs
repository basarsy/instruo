//! Exporters that turn a recorded session into documents.

pub mod docx;
pub mod markdown;
pub mod render;

pub use docx::write_docx;
pub use markdown::write_markdown;
pub use render::RenderOptions;

/// Export settings. Empty document-control fields are rendered as
/// placeholders for the author to complete.
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    pub doc_number: String,
    pub revision: String,
    pub author: String,
    pub render: RenderOptions,
}

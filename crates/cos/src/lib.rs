//! PDF object layer (`craft-pdf::cos`).
pub use craft_pdf::cos::*;

/// Maximum raw destination-name key bytes retained by the viewer's catalog name-tree index.
/// Writers promising readable named destinations must stay within the same allowance.
pub const MAX_NAMED_DESTINATION_KEY_BYTES: usize = 16 << 20;

use super::Value;

/// Why a tool call failed.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolError {
    /// No tool has this name.
    UnknownTool(String),
    /// The arguments don't match the tool's schema.
    InvalidArgs(String),
    /// The tool ran and failed (the message is for the agent to read).
    Failed(String),
    /// A multi-file write stopped after some of its files were written. Those files are kept (nothing
    /// is removed). `message` says so for a reader; `receipt` is the same facts for a program: the
    /// `completed` paths, the `failed` output (its `path`, when it has one, and `reason`), and the
    /// `not_attempted` paths.
    Partial { message: String, receipt: Value },
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::UnknownTool(t) => write!(f, "unknown tool {t:?}"),
            ToolError::InvalidArgs(m) | ToolError::Failed(m) => f.write_str(m),
            ToolError::Partial { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for ToolError {}

pub(crate) type Result<T> = std::result::Result<T, ToolError>;

pub(crate) fn failed(e: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(e.to_string())
}

/// `error` without the character it names, when that is the document's own text (`own_text`) and the
/// document doesn't allow copying it. A refusal that names a character gives its code as `U+`.
pub(crate) fn unnamed_character(error: ToolError, own_text: bool) -> ToolError {
    match error {
        ToolError::Failed(message) if own_text && message.contains("U+") => failed(
            "a character of the paragraph can't be drawn with this formatting (which one is not said: the document doesn't allow copying its text); choose another font, or leave the font, bold or italic off",
        ),
        other => other,
    }
}

impl From<pdfcraft_engine::EditError> for ToolError {
    fn from(e: pdfcraft_engine::EditError) -> Self {
        failed(e)
    }
}

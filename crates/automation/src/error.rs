/// Why a tool call failed.
#[derive(Clone, PartialEq)]
pub enum ToolError {
    /// No tool has this name.
    UnknownTool(String),
    /// The arguments don't match the tool's schema.
    InvalidArgs(String),
    /// The tool ran and failed (the message is for the agent to read).
    Failed(String),
    /// The tool failed after producing result data. Only the diagnostic is printable as an error.
    FailedWithPartial { message: String, result: serde_json::Value },
}

impl ToolError {
    /// Explicit output from a tool that failed after establishing part of its result.
    /// This may contain document text and belongs in the result channel, not in diagnostic logs.
    pub fn partial_result(&self) -> Option<&serde_json::Value> {
        match self {
            Self::FailedWithPartial { result, .. } => Some(result),
            _ => None,
        }
    }
}

impl std::fmt::Debug for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownTool(name) => f.debug_tuple("UnknownTool").field(name).finish(),
            Self::InvalidArgs(message) => f.debug_tuple("InvalidArgs").field(message).finish(),
            Self::Failed(message) => f.debug_tuple("Failed").field(message).finish(),
            Self::FailedWithPartial { message, .. } => f.debug_struct("FailedWithPartial").field("message", message).finish_non_exhaustive(),
        }
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::UnknownTool(t) => write!(f, "unknown tool {t:?}"),
            ToolError::InvalidArgs(m) | ToolError::Failed(m) | ToolError::FailedWithPartial { message: m, .. } => f.write_str(m),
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

#[cfg(test)]
mod tests {
    use super::ToolError;
    use serde_json::json;

    #[test]
    fn partial_result_is_not_formatted_as_a_diagnostic() {
        let result = json!({"findings":[{"covered_text":"example document content"}]});
        let error = ToolError::FailedWithPartial { message: "incomplete audit".into(), result: result.clone() };
        assert_eq!(error.to_string(), "incomplete audit");
        assert!(!format!("{error:?}").contains("example document content"));
        assert_eq!(error.partial_result(), Some(&result));
    }
}

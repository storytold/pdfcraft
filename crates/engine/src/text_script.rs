//! Superscript and subscript as text rise and font scaling (Edit a PDF ▸ Format text): the
//! selection is raised or lowered with `Ts` and set in a smaller size of the paragraph's own
//! font, so the characters stay in the page's text and Find, copy and text extraction see them.
//!
//! The run keeps the paragraph's font and baseline; only its vertical position (the rise) and
//! its size change. A superscript is raised and a subscript lowered; both are set in a smaller
//! size. The characters are not substituted, so a word such as `hello` stays `hello` in the
//! page's text.

/// Raised or lowered text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    Super,
    Sub,
}

impl Script {
    /// The text rise in text space: positive raises (superscript), negative lowers (subscript).
    /// In user space the rise is this value times the run's font size.
    pub fn rise(self) -> f64 {
        match self {
            Script::Super => 0.4,
            Script::Sub => -0.2,
        }
    }

    /// The run's font size as a fraction of the paragraph's.
    pub fn size_factor(self) -> f64 {
        0.7
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_superscript_is_raised_and_a_subscript_is_lowered() {
        assert!(Script::Super.rise() > 0.0);
        assert!(Script::Sub.rise() < 0.0);
        // Both are set in a smaller size than the paragraph.
        assert!((0.0..1.0).contains(&Script::Super.size_factor()));
        assert!((0.0..1.0).contains(&Script::Sub.size_factor()));
    }
}

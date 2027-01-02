//! The models and effort levels the panel offers, by the names the `claude` command takes.

/// Which model answers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Model {
    #[default]
    Opus,
    Sonnet,
    Haiku,
    Fable,
}

impl Model {
    pub const ALL: [Model; 4] = [Model::Opus, Model::Sonnet, Model::Haiku, Model::Fable];

    /// What `--model` takes.
    pub fn id(self) -> &'static str {
        match self {
            Model::Opus => "claude-opus-5-6",
            Model::Sonnet => "claude-sonnet-5-6",
            Model::Haiku => "claude-haiku-5-5",
            Model::Fable => "claude-fable-5-2",
        }
    }

    /// The model's own name, the same in every language.
    pub fn label(self) -> &'static str {
        match self {
            Model::Opus => "Opus 5.6",
            Model::Sonnet => "Sonnet 5.6",
            Model::Haiku => "Haiku 5.5",
            Model::Fable => "Fable 5.2",
        }
    }

    /// The model of a saved id; one this build doesn't know is the default.
    pub fn from_id(id: &str) -> Self {
        Self::ALL.into_iter().find(|m| m.id() == id).unwrap_or_default()
    }
}

/// How hard the model thinks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Effort {
    Low,
    #[default]
    Medium,
    High,
    XHigh,
    Max,
}

impl Effort {
    pub const ALL: [Effort; 5] = [Effort::Low, Effort::Medium, Effort::High, Effort::XHigh, Effort::Max];

    /// What `--effort` takes.
    pub fn id(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::XHigh => "xhigh",
            Effort::Max => "max",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Effort::Low => tl!("Low"),
            Effort::Medium => tl!("Medium"),
            Effort::High => tl!("High"),
            Effort::XHigh => tl!("X-high"),
            Effort::Max => tl!("Max"),
        }
    }

    /// The effort of a saved id; one this build doesn't know is the default.
    pub fn from_id(id: &str) -> Self {
        Self::ALL.into_iter().find(|e| e.id() == id).unwrap_or_default()
    }
}

//! Print production ▸ Ink Manager: what to do with each spot ink, checked as a whole and applied as
//! one undoable edit. A choice is to print a spot ink as another ink ([`Edit::RenameInk`]) or to
//! convert it to process colour ([`Edit::ConvertSpotsToProcess`]); an ink with no choice is kept.
//!
//! [`check_choices`] refuses what can't be one coherent run: an ink that isn't a spot ink of the
//! document, an ink chosen twice, an ink aliased to itself, to an ink that isn't there, or into a
//! chain or loop. [`Session::plan_ink_choices`] then tries the run on a copy of the document and
//! hands back the one [`Edit::Batch`] that makes it, with only the steps that change something (a
//! step that changes nothing would fail the batch), and what each step will do.
//!
//! Every chosen ink ends as one [`InkOutcome`] in [`InkPlan::outcomes`]: aliased, converted, or an
//! unused definition (an intentional no-op, named to the caller). A chosen ink that is used but
//! can't be carried out refuses the whole run, so a run never commits only some of its choices.
//!
//! Aliases run first, in the order given, then the conversion, so an ink aliased onto a converted
//! ink is converted with it.

use pdfcraft_edit::{InkRenamed, SpotsConverted};
use pdfcraft_preflight::InkList;

use crate::doc_state::guard;
use crate::{DocId, Edit, EditError, Session};

/// The undo label of the run.
pub const INK_MANAGER_LABEL: &str = "Ink Manager";

/// Why a signed document's inks are left alone.
pub const SIGNED_REASON: &str = "the document is signed, so its inks can't be changed";

/// The process inks: never renamed or converted, always offered as the ink to print as.
pub const PROCESS_INKS: [&str; 4] = ["Cyan", "Magenta", "Yellow", "Black"];

/// What to do with the spot inks of a document. Names are as [`pdfcraft_preflight::Ink::name`]
/// gives them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InkChoices {
    /// `(spot ink, ink it prints as)`.
    pub aliases: Vec<(String, String)>,
    /// Spot inks that become process colour.
    pub convert: Vec<String>,
}

/// Why a set of choices can't be applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InkChoiceError {
    /// The list is partial (a scan limit was hit or names were dropped), so a choice made against it can't be checked.
    Incomplete,
    /// Nothing is chosen.
    Nothing,
    /// The list names this ink twice, so a choice for it would be ambiguous.
    ListedTwice(String),
    /// The ink isn't one the document names.
    Unknown(String),
    /// The ink is a process ink, which can't be renamed or converted.
    Process(String),
    /// Two choices for the same ink (two aliases, or an alias and a conversion).
    ChosenTwice(String),
    /// An ink printed as itself.
    OntoItself(String),
    /// An ink printed as an ink the document doesn't name (and that isn't a process ink).
    NoSuchTarget { from: String, to: String },
    /// Two inks printed as each other.
    Loop { a: String, b: String },
    /// An ink printed as an ink that is itself printed as another: choose the last one directly.
    Chain { from: String, to: String },
}

impl std::fmt::Display for InkChoiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Incomplete => f.write_str("the inks could not all be listed, so the choices can't be checked"),
            Self::Nothing => f.write_str("no ink is chosen"),
            Self::ListedTwice(n) => write!(f, "the ink {n} is listed twice"),
            Self::Unknown(n) => write!(f, "the document names no ink {n}"),
            Self::Process(n) => write!(f, "{n} is a process ink and can't be renamed or converted"),
            Self::ChosenTwice(n) => write!(f, "the ink {n} is chosen twice"),
            Self::OntoItself(n) => write!(f, "the ink {n} can't print as itself"),
            Self::NoSuchTarget { from, to } => write!(f, "{from} can't print as {to}: the document names no such ink"),
            Self::Loop { a, b } => write!(f, "{a} and {b} are chosen to print as each other"),
            Self::Chain { from, to } => write!(f, "{from} prints as {to}, which is itself printed as another ink: choose the last one for {from}"),
        }
    }
}

impl std::error::Error for InkChoiceError {}

/// Checks `choices` against the inks of the document, without touching it.
///
/// # Errors
///
/// The first thing that makes the run incoherent, as [`InkChoiceError`] says.
pub fn check_choices(list: &InkList, choices: &InkChoices) -> Result<(), InkChoiceError> {
    if !list.complete || list.dropped > 0 {
        return Err(InkChoiceError::Incomplete);
    }
    let mut named = std::collections::HashSet::new();
    for ink in &list.inks {
        if !named.insert(ink.name.as_str()) {
            return Err(InkChoiceError::ListedTwice(ink.name.clone()));
        }
    }
    if choices.aliases.is_empty() && choices.convert.is_empty() {
        return Err(InkChoiceError::Nothing);
    }
    let mut chosen = std::collections::HashSet::new();
    let sources = choices.aliases.iter().map(|(from, _)| from).chain(&choices.convert);
    for name in sources {
        if PROCESS_INKS.contains(&name.as_str()) {
            return Err(InkChoiceError::Process(name.clone()));
        }
        if !named.contains(name.as_str()) {
            return Err(InkChoiceError::Unknown(name.clone()));
        }
        if !chosen.insert(name.as_str()) {
            return Err(InkChoiceError::ChosenTwice(name.clone()));
        }
    }
    for (from, to) in &choices.aliases {
        if from == to {
            return Err(InkChoiceError::OntoItself(from.clone()));
        }
        if !named.contains(to.as_str()) && !PROCESS_INKS.contains(&to.as_str()) {
            return Err(InkChoiceError::NoSuchTarget { from: from.clone(), to: to.clone() });
        }
        if let Some((_, onward)) = choices.aliases.iter().find(|(f, _)| f == to) {
            return Err(if onward == from {
                InkChoiceError::Loop { a: from.clone(), b: to.clone() }
            } else {
                InkChoiceError::Chain { from: from.clone(), to: to.clone() }
            });
        }
    }
    Ok(())
}

/// One alias the run makes: what it changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AliasStep {
    pub from: String,
    pub to: String,
    pub counts: InkRenamed,
}

/// What the run does with one chosen ink. A choice that would be left alone while the ink is
/// still used refuses the whole run instead, so it never appears here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InkOutcome {
    /// Printed as another ink: some colour space was renamed.
    Aliased,
    /// Converted to process colour: some colour setting, image, lookup table or shading was rewritten.
    Converted,
    /// Nothing was renamed or rewritten for the ink and no refusal says why (it is defined but not
    /// used, or an alias would rename no colour space), so the choice is an intentional no-op.
    Unused,
}

/// A chosen ink and what the run does with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InkResult {
    pub ink: String,
    pub outcome: InkOutcome,
}

/// What a set of choices does, and the edit that does it.
#[derive(Clone, Debug, PartialEq)]
pub struct InkPlan {
    /// The one undoable edit; `None` when no step changes anything.
    pub edit: Option<Edit>,
    /// The aliases that change something, in the order they run.
    pub aliases: Vec<AliasStep>,
    /// Aliases dropped because they would change no colour space.
    pub unchanged: Vec<String>,
    /// One entry per chosen ink (aliases first, then conversions), so no choice is dropped unsaid.
    pub outcomes: Vec<InkResult>,
    /// What converting changes (possibly nothing, with its notes); `None` when no conversion was
    /// chosen. A chosen ink the conversion would leave alone refuses the run, so none is left here.
    pub converted: Option<SpotsConverted>,
}

impl Session {
    /// Checks `choices` against the open document `id` and tries them on a copy of it. Nothing in
    /// the document changes; apply [`InkPlan::edit`] with [`Session::apply`] to make the run, as
    /// one undo step labelled [`INK_MANAGER_LABEL`].
    ///
    /// # Errors
    ///
    /// [`EditError::ReadOnly`] when the document can't be edited, [`EditError::Invalid`] with the
    /// reason when the document is signed, its permissions don't allow changing it (or, for a
    /// conversion, its comments and form fields), the choices are refused, or a step can't be run
    /// completely or would leave a chosen ink alone.
    pub fn plan_ink_choices(&self, id: DocId, choices: &InkChoices) -> Result<InkPlan, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let editor = doc.editor.as_ref().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
        let list = doc.inks().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
        if doc.is_signed() {
            return Err(EditError::Invalid(SIGNED_REASON.into()));
        }
        if !doc.allows_modification() {
            return Err(EditError::Invalid("the document's permissions don't allow changing it".into()));
        }
        check_choices(&list, choices).map_err(|e| EditError::Invalid(e.to_string()))?;
        if !choices.convert.is_empty() && !doc.allows_annotation() {
            return Err(EditError::Invalid("the document's permissions don't allow converting the colours of its comments and form fields".into()));
        }
        let mut cos = editor.cos.clone();
        let mut edits = Vec::new();
        let mut plan = InkPlan { edit: None, aliases: Vec::new(), unchanged: Vec::new(), outcomes: Vec::new(), converted: None };
        for (from, to) in &choices.aliases {
            let counts = pdfcraft_edit::rename_ink(&mut cos, from, to).map_err(EditError::Edit)?;
            if !counts.complete {
                return Err(EditError::Invalid(format!(
                    "renaming {from} stopped at a limit or an object it couldn't read, so a colour space may still name it; nothing was changed"
                )));
            }
            if counts.refused > 0 {
                return Err(EditError::Invalid(format!(
                    "{from} can't print as {to}: a DeviceN colour space names both, so renaming {from} would leave some content printing as it; nothing was changed"
                )));
            }
            if counts.spaces == 0 {
                plan.unchanged.push(from.clone());
                plan.outcomes.push(InkResult { ink: from.clone(), outcome: InkOutcome::Unused });
                continue;
            }
            edits.push(Edit::RenameInk { from: from.clone(), to: to.clone() });
            plan.outcomes.push(InkResult { ink: from.clone(), outcome: InkOutcome::Aliased });
            plan.aliases.push(AliasStep { from: from.clone(), to: to.clone(), counts });
        }
        if !choices.convert.is_empty() {
            if let Some(why) = pdfcraft_edit::spot_selection_refusal(&choices.convert) {
                return Err(EditError::Invalid(why));
            }
            // A decoder panicking on a picture is an error here, as in the preview of the same step.
            let done = guard(|| pdfcraft_edit::convert_spots_to_process(&mut cos, &choices.convert))
                .map_err(EditError::Invalid)?
                .map_err(EditError::Edit)?;
            if let Some(first) = done.refused.first() {
                let more = done.refused.len() - 1;
                let and = if more > 0 { format!(" (and {more} more)") } else { String::new() };
                let ink = if first.ink.is_empty() { String::new() } else { format!("{} ", first.ink) };
                return Err(EditError::Invalid(format!("{ink}can't be converted: {}{and}; nothing was changed", first.reason)));
            }
            if let Some(first) = done.incomplete.first() {
                let more = done.incomplete.len() - 1;
                let and = if more > 0 { format!(" (and {more} more)") } else { String::new() };
                return Err(EditError::Invalid(format!(
                    "some content couldn't be read through, so a chosen ink might be left on it: {}{and}; nothing was changed",
                    first.reason
                )));
            }
            // Refusals and unread content are handled above, so a chosen ink nothing was rewritten for is unused.
            for ink in &choices.convert {
                let outcome = if done.inks.contains(ink) { InkOutcome::Converted } else { InkOutcome::Unused };
                plan.outcomes.push(InkResult { ink: ink.clone(), outcome });
            }
            if done.converted() > 0 {
                edits.push(Edit::ConvertSpotsToProcess { inks: choices.convert.clone() });
            }
            plan.converted = Some(done);
        }
        if !edits.is_empty() {
            plan.edit = Some(Edit::Batch { label: INK_MANAGER_LABEL.into(), edits });
        }
        Ok(plan)
    }
}

#[cfg(test)]
mod tests;

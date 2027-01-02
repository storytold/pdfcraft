//! The saved Fill & Sign signatures, and in a second list the saved initials: up to
//! [`MAX_SAVED_SIGNATURES`] each, every one under a label, one of them active.

use craft::review::SavedSignature;

/// How many signatures Fill & Sign keeps, and, in a list of their own, how many initials.
pub const MAX_SAVED_SIGNATURES: usize = 20;
/// The longest signature or initials label, in characters.
pub const MAX_SIGNATURE_LABEL_CHARS: usize = 60;
/// How much of the settings both lists may take, in bytes. The settings file holds 16 MiB (4 MiB on the web), and one
/// that would be larger is not written at all: every preference would stop being saved. Off the web, one signature and
/// one set of initials always fit, each the largest image the settings read back.
pub const MAX_STORED_BYTES: usize = if cfg!(target_arch = "wasm32") { 3 << 20 } else { 11 << 20 };

/// A saved signature and the label it is listed under ("Signature 2", "Work").
#[derive(Clone, Debug, PartialEq)]
pub struct LabelledSignature {
    pub label: String,
    pub signature: SavedSignature,
}

/// An entry as the settings list it. The active entry has no `signature` here: it is in the framework's single slot,
/// where versions without the lists read and change it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StoredSignature {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<SavedSignature>,
}

/// The saved signatures (or, in a second library, initials), at most [`MAX_SAVED_SIGNATURES`],
/// and the active one: the one Sign (Initials) places, Change edits and Remove deletes, and for
/// signatures the one a visible digital signature shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SignatureLibrary {
    entries: Vec<LabelledSignature>,
    active: usize,
    /// A list of initials: new entries are labelled "Initials N" rather than "Signature N".
    initials: bool,
}

impl SignatureLibrary {
    /// An empty list of signatures.
    pub fn signatures() -> Self {
        Self::default()
    }

    /// An empty list of initials.
    pub fn initials() -> Self {
        Self { initials: true, ..Self::default() }
    }

    /// The usable entries of `entries`, up to [`MAX_SAVED_SIGNATURES`], labels cleaned. One
    /// damaged entry (`None`: it did not read) is left out, not the whole list, and the `active` one stays active, or the
    /// nearest kept one before it when it was left out.
    ///
    /// `slot` is the active entry's signature, or the first entry when the list is empty: settings from a version
    /// without the lists have only the slot.
    pub fn restored(initials: bool, mut entries: Vec<Option<StoredSignature>>, active: usize, mut slot: Option<SavedSignature>) -> Self {
        let mut library = Self { initials, ..Self::default() };
        let mut active = active;
        if entries.is_empty() {
            entries.push(Some(StoredSignature { label: String::new(), signature: None }));
            active = 0;
        }
        let mut kept_active = 0;
        for (i, e) in entries.into_iter().enumerate() {
            if library.is_full() {
                break;
            }
            let Some(StoredSignature { label, signature }) = e else { continue };
            let signature = signature.or_else(|| if i == active { slot.take() } else { None });
            if let Some(signature) = signature.filter(usable) {
                library.add(&label, signature);
                if i <= active {
                    kept_active = library.len() - 1;
                }
            }
        }
        library.active = kept_active;
        library
    }

    /// The entries as the settings list them; [`Self::active`] goes to the single slot beside them.
    pub fn stored(&self) -> Vec<Option<StoredSignature>> {
        let active = self.active_index();
        self.entries
            .iter()
            .enumerate()
            .map(|(i, e)| Some(StoredSignature { label: e.label.clone(), signature: (Some(i) != active).then(|| e.signature.clone()) }))
            .collect()
    }

    /// `signature` can be saved here, in place of entry `place` or as a new one, without both lists (`other` is the
    /// second one) taking more than [`MAX_STORED_BYTES`]. The only entry of a list always can, as the single slot
    /// always could, and so can one that takes no more than the entry it replaces.
    pub fn has_room(&self, other: &Self, place: Option<usize>, signature: &SavedSignature) -> bool {
        let kept: Vec<&SavedSignature> = self.entries.iter().enumerate().filter(|(i, _)| Some(*i) != place).map(|(_, e)| &e.signature).collect();
        if kept.is_empty() {
            return true;
        }
        let new = stored_len(signature);
        if place.and_then(|i| self.entries.get(i)).is_some_and(|e| new <= stored_len(&e.signature)) {
            return true;
        }
        let others = other.entries.iter().map(|e| &e.signature);
        kept.into_iter().chain(others).map(stored_len).fold(new, usize::saturating_add) <= MAX_STORED_BYTES
    }

    /// This library holds initials.
    pub fn holds_initials(&self) -> bool {
        self.initials
    }

    /// The saved entries, in the order they are listed.
    pub fn entries(&self) -> &[LabelledSignature] {
        &self.entries
    }

    /// How many entries are saved.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Nothing is saved.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// [`MAX_SAVED_SIGNATURES`] are saved: [`Self::add`] refuses another.
    pub fn is_full(&self) -> bool {
        self.entries.len() >= MAX_SAVED_SIGNATURES
    }

    /// The active entry's index, `None` when nothing is saved.
    pub fn active_index(&self) -> Option<usize> {
        (self.active < self.entries.len()).then_some(self.active)
    }

    /// The active entry with its label.
    pub fn active_entry(&self) -> Option<&LabelledSignature> {
        self.entries.get(self.active)
    }

    /// The signature Fill & Sign places.
    pub fn active(&self) -> Option<&SavedSignature> {
        self.active_entry().map(|e| &e.signature)
    }

    /// Make entry `i` the active one. False (and nothing changes) when there is no entry `i`.
    pub fn select(&mut self, i: usize) -> bool {
        let ok = i < self.entries.len();
        if ok {
            self.active = i;
        }
        ok
    }

    /// Select the first entry labelled `label`, ignoring case and surrounding spaces.
    pub fn select_label(&mut self, label: &str) -> bool {
        let want = label.trim();
        match self.entries.iter().position(|e| same_label(&e.label, want)) {
            Some(i) => self.select(i),
            None => false,
        }
    }

    /// Add an entry and make it active; a blank label becomes [`Self::next_label`]. False (and
    /// nothing changes) when the library is full.
    pub fn add(&mut self, label: &str, signature: SavedSignature) -> bool {
        if self.is_full() {
            return false;
        }
        let label = self.label_or_next(label, None);
        self.entries.push(LabelledSignature { label, signature });
        self.active = self.entries.len().saturating_sub(1);
        true
    }

    /// Replace entry `i`'s signature, keeping its label, and make it active. With no entry `i`
    /// the signature is added, as [`Self::add`] does.
    pub fn replace(&mut self, i: usize, signature: SavedSignature) -> bool {
        match self.entries.get_mut(i) {
            Some(e) => {
                e.signature = signature;
                self.active = i;
                true
            }
            None => self.add("", signature),
        }
    }

    /// Set the active signature, keeping its label: `Some` replaces it (adding one when none is
    /// saved), `None` removes it.
    pub fn set_active(&mut self, signature: Option<SavedSignature>) {
        match signature {
            Some(signature) => {
                self.replace(self.active, signature);
            }
            None => self.remove_active(),
        }
    }

    /// Remove the active entry; the one before it (or the new first one) becomes active.
    pub fn remove_active(&mut self) {
        self.remove(self.active);
    }

    /// Remove entry `i`. Another active entry stays active; removing the active one hands over as
    /// [`Self::remove_active`] does. With no entry `i` nothing changes.
    pub fn remove(&mut self, i: usize) {
        if i < self.entries.len() {
            self.entries.remove(i);
            if i <= self.active {
                self.active = self.active.saturating_sub(1);
            }
        }
    }

    /// "Signature N" (or "Initials N") for the lowest N no entry is labelled with yet.
    pub fn next_label(&self) -> String {
        let (template, plain) = if self.initials { (tl!("Initials {n}"), tl!("Initials")) } else { (tl!("Signature {n}"), tl!("Signature")) };
        (1..=self.entries.len().saturating_add(1))
            .map(|n| crate::i18n::fmt(template, &[("n", &n.to_string())]))
            .find(|l| !self.label_taken(l, None))
            .unwrap_or_else(|| plain.to_string())
    }

    /// `label` cleaned, or [`Self::next_label`] when nothing is left of it. A label another
    /// entry (not `keep`) already has gets the lowest free number, as "Work (2)", so
    /// [`Self::select_label`] can reach every entry.
    fn label_or_next(&self, label: &str, keep: Option<usize>) -> String {
        let label = clean_label(label);
        if label.is_empty() {
            return self.next_label();
        }
        if !self.label_taken(&label, keep) {
            return label;
        }
        // `len + 1` candidates, all different (each ends in its own number), against at most
        // `len` labels: one is always free, so the fallback below is never reached.
        (2..=self.entries.len().saturating_add(2))
            .map(|n| {
                let suffix = format!(" ({n})");
                let room = MAX_SIGNATURE_LABEL_CHARS.saturating_sub(suffix.chars().count());
                let base: String = label.chars().take(room).collect();
                format!("{}{suffix}", base.trim_end())
            })
            .find(|l| !self.label_taken(l, keep))
            .unwrap_or(label)
    }

    /// Some entry other than `keep` is labelled `label`, compared as [`Self::select_label`] does.
    fn label_taken(&self, label: &str, keep: Option<usize>) -> bool {
        self.entries.iter().enumerate().any(|(i, e)| Some(i) != keep && same_label(&e.label, label))
    }
}

/// About how many bytes `signature` takes in the settings: an image is stored as the text of a PNG.
fn stored_len(signature: &SavedSignature) -> usize {
    serde_json::to_string(signature).map_or(usize::MAX, |text| text.len())
}

/// A restored signature the pad would have saved: typed text that is not blank, or a drawing
/// with a stroke long enough to show (two points) and every point a finite number.
fn usable(signature: &SavedSignature) -> bool {
    match signature {
        SavedSignature::Drawn(strokes) => strokes.iter().any(|s| s.len() > 1) && strokes.iter().flatten().all(|p| p.iter().all(|v| v.is_finite())),
        SavedSignature::Typed(text) => !text.trim().is_empty(),
        SavedSignature::Image(_) => true,
    }
}

/// Two labels name the same entry: equal ignoring case.
fn same_label(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// A label on one line, trimmed, and at most [`MAX_SIGNATURE_LABEL_CHARS`] characters.
fn clean_label(label: &str) -> String {
    let one_line: String = label.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    one_line.trim().chars().take(MAX_SIGNATURE_LABEL_CHARS).collect::<String>().trim_end().to_string()
}

/// Reads a stored list, each entry that does not read (an oversize or corrupt image) as `None` in
/// its place, so the others and the active index hold: a list that failed whole would be reset,
/// and every entry lost with it.
pub fn lenient_list<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<Option<StoredSignature>>>, D::Error> {
    /// A stored entry as read: a labelled signature, or anything else.
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Entry {
        Good(StoredSignature),
        Bad(serde::de::IgnoredAny),
    }
    let list = <Option<Vec<Entry>> as serde::Deserialize>::deserialize(deserializer)?;
    Ok(list.map(|entries| {
        entries
            .into_iter()
            .map(|e| match e {
                Entry::Good(entry) => Some(entry),
                Entry::Bad(_ignored) => None,
            })
            .collect()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> SavedSignature {
        SavedSignature::Typed(text.into())
    }

    fn labels(library: &SignatureLibrary) -> Vec<&str> {
        library.entries().iter().map(|e| e.label.as_str()).collect()
    }

    #[test]
    fn restored_labels_are_one_line_capped_and_each_names_one_entry() {
        let entry = |label: &str| Some(StoredSignature { label: label.into(), signature: Some(typed("Ada")) });
        let long = "é".repeat(MAX_SIGNATURE_LABEL_CHARS + 5);
        let library = SignatureLibrary::restored(false, vec![entry(" Work\n"), entry("work"), entry("  "), entry(&long), entry(&long)], 0, None);
        let capped = "é".repeat(MAX_SIGNATURE_LABEL_CHARS);
        let numbered = format!("{} (2)", "é".repeat(MAX_SIGNATURE_LABEL_CHARS - 4));
        assert_eq!(labels(&library), ["Work", "work (2)", "Signature 1", capped.as_str(), numbered.as_str()]);
        let mut library = library;
        assert!(library.select_label(" WORK (2) "));
        assert_eq!(library.active_index(), Some(1));
    }

    #[test]
    fn new_entries_take_the_lowest_free_number() {
        let mut library = SignatureLibrary::initials();
        for text in ["AL", "GH", "AB"] {
            assert!(library.add("", typed(text)));
        }
        assert!(library.select(0));
        library.remove_active();
        assert_eq!(library.active_index(), Some(0), "the first entry stays active when the one before is gone");
        assert!(library.add("", typed("CD")));
        assert_eq!(labels(&library), ["Initials 2", "Initials 3", "Initials 1"]);
        assert!(library.replace(1, typed("EF")));
        assert_eq!(library.active_entry().map(|e| e.label.as_str()), Some("Initials 3"), "a change keeps the label");
    }
}

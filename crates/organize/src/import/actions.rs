//! What copied pages bring along that acts on its own: the actions that run a script, start or
//! open another file, or send or fetch form data. They are copied with the pages (they belong to
//! them), and counted so the copy can say so (#9785).

use super::{Document, HashSet, MAX_COPY_DEPTH, ObjRef, Object};

/// The actions copied pages brought with them, by type: the pages' additional actions (`/AA`),
/// each annotation's and widget's action and additional actions (`/A`, `/AA`) and the
/// additional actions of the fields above a widget, with every action chained after one
/// (`/Next`). Only the types that run code or reach outside the document are counted (ISO
/// 32000-2 §12.6.4); a link to a page or a web address is not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CarriedActions {
    /// `JavaScript` actions.
    pub javascript: usize,
    /// `Launch` actions (start an application or open a file).
    pub launch: usize,
    /// `SubmitForm` actions (send the form's data to an address).
    pub submit_form: usize,
    /// `ImportData` actions (read form data from a file).
    pub import_data: usize,
    /// `GoToR` actions (open another PDF file).
    pub go_to_remote: usize,
    /// `GoToE` actions (open an embedded or attached PDF).
    pub go_to_embedded: usize,
}

impl CarriedActions {
    /// Every action counted.
    pub fn total(&self) -> usize {
        self.by_type().iter().map(|(_, n)| n).sum()
    }

    /// Whether no action was counted.
    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }

    /// Add `other`'s counts to these.
    pub fn add(&mut self, other: &CarriedActions) {
        self.javascript += other.javascript;
        self.launch += other.launch;
        self.submit_form += other.submit_form;
        self.import_data += other.import_data;
        self.go_to_remote += other.go_to_remote;
        self.go_to_embedded += other.go_to_embedded;
    }

    /// Each type counted at least once, by its PDF name (`JavaScript`, `Launch`, `SubmitForm`,
    /// `ImportData`, `GoToR`, `GoToE`, in that order), with its count.
    pub fn by_type(&self) -> Vec<(&'static str, usize)> {
        [
            ("JavaScript", self.javascript),
            ("Launch", self.launch),
            ("SubmitForm", self.submit_form),
            ("ImportData", self.import_data),
            ("GoToR", self.go_to_remote),
            ("GoToE", self.go_to_embedded),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .collect()
    }

    /// Count one action of type `s` (its `/S`), if it is a type counted.
    fn count(&mut self, s: &[u8]) {
        let slot = match s {
            b"JavaScript" => &mut self.javascript,
            b"Launch" => &mut self.launch,
            b"SubmitForm" => &mut self.submit_form,
            b"ImportData" => &mut self.import_data,
            b"GoToR" => &mut self.go_to_remote,
            b"GoToE" => &mut self.go_to_embedded,
            _ => return,
        };
        *slot = slot.saturating_add(1);
    }
}

/// The actions `pages` of `doc` hold, just copied with their annotations (`annots`). The fields
/// above a widget count only when the copy made them: a field the pages joined (one already in
/// `doc`, numbered in `before`) did not come with them. An action object reached twice counts once.
pub(super) fn carried_actions(doc: &Document, pages: &[ObjRef], annots: impl IntoIterator<Item = ObjRef>, before: &HashSet<u32>) -> CarriedActions {
    let mut c = Counter { doc, seen: HashSet::new(), out: CarriedActions::default() };
    for page in pages {
        if let Some(aa) = doc.get(*page).as_dict().and_then(|d| d.get(b"AA")) {
            c.additional(aa);
        }
    }
    let mut fields = HashSet::new();
    for a in annots {
        let annot = doc.get(a);
        let Some(d) = annot.as_dict() else { continue };
        if let Some(action) = d.get(b"A") {
            c.action(action, 0);
        }
        if let Some(aa) = d.get(b"AA") {
            c.additional(aa);
        }
        // Up the field tree, as deep as a copy goes, each field once.
        let mut parent = d.reference(b"Parent");
        for _ in 0..MAX_COPY_DEPTH {
            let Some(r) = parent.filter(|r| !before.contains(&r.num) && fields.insert(*r)) else { break };
            let field = doc.get(r);
            let Some(f) = field.as_dict() else { break };
            if let Some(aa) = f.get(b"AA") {
                c.additional(aa);
            }
            parent = f.reference(b"Parent");
        }
    }
    c.out
}

struct Counter<'a> {
    doc: &'a Document,
    /// Action objects counted already (two triggers may share one, or a chain loop back).
    seen: HashSet<ObjRef>,
    out: CarriedActions,
}

impl Counter<'_> {
    /// An additional-actions dictionary: one action per trigger.
    fn additional(&mut self, aa: &Object) {
        let aa = self.doc.resolve(aa);
        for (_, action) in aa.as_dict().into_iter().flat_map(|d| d.iter()) {
            self.action(action, 0);
        }
    }

    /// An action and those chained after it (`/Next`: one action or an array of them), as deep as
    /// a copy goes.
    fn action(&mut self, a: &Object, depth: usize) {
        if depth >= MAX_COPY_DEPTH || a.as_ref().is_some_and(|r| !self.seen.insert(r)) {
            return;
        }
        let resolved = self.doc.resolve(a);
        match &*resolved {
            Object::Dict(d) => {
                if let Some(s) = d.name(b"S") {
                    self.out.count(s);
                }
                if let Some(next) = d.get(b"Next") {
                    self.action(next, depth + 1);
                }
            }
            Object::Array(items) => {
                for item in items {
                    self.action(item, depth + 1);
                }
            }
            _ => {}
        }
    }
}

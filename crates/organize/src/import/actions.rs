//! What copied pages bring along that acts on its own: the actions that run a script, start or
//! open another file, or send or fetch form data. They are copied with the pages (they belong to
//! them), and counted so the copy can say so (#9785).

use super::{Document, HashSet, MAX_COPY_DEPTH, ObjRef, Object};

/// The actions copied pages brought with them, by type: the pages' additional actions (`/AA`),
/// each annotation's and widget's action and additional actions (`/A`, `/AA`) and the
/// additional actions of the fields above a widget, with every action chained after one
/// (`/Next`). Counted are the types the issue names as running code or reaching outside the
/// document (ISO 32000-2 §12.6.4): JavaScript, Launch, SubmitForm, ImportData, GoToR and GoToE,
/// and a Rendition action's script (`/JS`), counted as JavaScript. A link to a page or a web
/// address is not counted, nor are other types (such as rich media commands).
///
/// The unit is the stored action, as the copy stores it: an action stored as an object of its own
/// (by reference) counts once however many triggers or chains name it; one written inline counts
/// once per place it is written, so an annotation or additional-actions dictionary that several
/// places name counts its inline actions once, and a page inserted twice brings its inline actions
/// twice. An annotation's own action (`/A`) is copied into each annotation that names it, so it
/// counts once per annotation.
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

    /// Count one action of type `s` (its `/S`), if it is a type counted; `scripted` when it
    /// carries a script (`/JS`), which makes a Rendition action count as JavaScript.
    fn count(&mut self, s: &[u8], scripted: bool) {
        let slot = match s {
            b"JavaScript" => &mut self.javascript,
            b"Rendition" if scripted => &mut self.javascript,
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

/// How many objects that hold nothing but a reference are followed to the object they lead to, as
/// [`Document::resolve`] follows them.
const MAX_ALIAS_HOPS: usize = 32;

/// The actions `pages` of `doc` hold, just copied with their annotations (`annots`). An annotation
/// or field listed through an object that holds only a reference to it (an alias) counts as itself,
/// once however many entries lead to it.
pub(super) fn carried_actions(doc: &Document, pages: &[ObjRef], annots: impl IntoIterator<Item = ObjRef>) -> CarriedActions {
    let mut c = Counter { doc, seen: HashSet::new(), additional: HashSet::new(), out: CarriedActions::default() };
    for page in pages {
        if let Some(aa) = doc.get(*page).as_dict().and_then(|d| d.get(b"AA")) {
            c.additional(aa);
        }
    }
    // The fields counted already: widgets of one field share it.
    let mut fields = HashSet::new();
    // The annotations counted already: an alias and the annotation it names are one.
    let mut counted = HashSet::new();
    for a in annots {
        if !counted.insert(c.terminal(a)) {
            continue;
        }
        let annot = doc.resolve(&Object::Ref(a));
        let Some(d) = annot.as_dict() else { continue };
        if let Some(action) = d.get(b"A") {
            c.action(action);
        }
        if let Some(aa) = d.get(b"AA") {
            c.additional(aa);
        }
        // A widget's fields, up the field tree, as deep as a copy goes, each field once. Only a
        // widget's: another annotation's `/Parent` (a pop-up's) is the annotation it belongs to,
        // counted as an annotation already. The type may itself be given by reference.
        if d.get(b"Subtype").map(|s| doc.resolve(s)).as_deref().and_then(Object::as_name) != Some(b"Widget") {
            continue;
        }
        let mut parent = d.reference(b"Parent");
        for _ in 0..MAX_COPY_DEPTH {
            let Some(r) = parent.map(|r| c.terminal(r)).filter(|r| fields.insert(*r)) else { break };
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
    /// Action objects counted already, by the object a reference leads to (two triggers may share
    /// one, an alias may name it, or a chain loop back).
    seen: HashSet<ObjRef>,
    /// Additional-actions dictionaries stored as objects of their own and counted already, by the
    /// object a reference leads to (several pages, annotations or fields may share one).
    additional: HashSet<ObjRef>,
    out: CarriedActions,
}

impl Counter<'_> {
    /// The object `r` leads to: `r`, or past the objects holding nothing but a reference.
    fn terminal(&self, mut r: ObjRef) -> ObjRef {
        for _ in 0..MAX_ALIAS_HOPS {
            match &*self.doc.get(r) {
                Object::Ref(next) => r = *next,
                _ => break,
            }
        }
        r
    }

    /// An additional-actions dictionary: one action per trigger.
    fn additional(&mut self, aa: &Object) {
        if let Some(r) = aa.as_ref()
            && !self.additional.insert(self.terminal(r))
        {
            return;
        }
        let aa = self.doc.resolve(aa);
        for (_, action) in aa.as_dict().into_iter().flat_map(|d| d.iter()) {
            self.action(action);
        }
    }

    /// An action and those chained after it (`/Next`: one action or an array of them). Each action
    /// object is visited once, so a chain that loops back ends; inline ones are trees. Walked with
    /// a list rather than recursion, so a long chain neither overflows the stack nor is cut short.
    fn action(&mut self, a: &Object) {
        let mut todo = vec![a.clone()];
        while let Some(a) = todo.pop() {
            if let Some(r) = a.as_ref()
                && !self.seen.insert(self.terminal(r))
            {
                continue;
            }
            let resolved = self.doc.resolve(&a);
            match &*resolved {
                Object::Dict(d) => {
                    // The type may itself be given by reference.
                    if let Some(s) = d.get(b"S").map(|s| self.doc.resolve(s))
                        && let Some(s) = s.as_name()
                    {
                        self.out.count(s, d.contains(b"JS"));
                    }
                    if let Some(next) = d.get(b"Next") {
                        todo.push(next.clone());
                    }
                }
                Object::Array(items) => todo.extend(items.iter().cloned()),
                _ => {}
            }
        }
    }
}

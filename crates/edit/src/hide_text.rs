//! A page drawn without its text: what an export pictures when it keeps a drawn figure as a
//! picture and its labels as text of their own, which a picture with the labels in it would
//! show twice.
//!
//! The text is made invisible, not removed: every text object keeps its operators, and the text
//! rendering mode (`Tr`, ISO 32000-2 §9.3.6, Table 104) is set to one that neither fills nor
//! strokes, so the graphics state that text objects set (colours, line width) still reaches the
//! paths drawn after them. A mode that also clips (4 to 7) becomes 7, which still clips.

use std::collections::HashSet;

use pdfcraft_content::{Matrix, Op, num, serialize_ops};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::EditError;
use crate::text::{FormBudget, Read, content_streams_within, form_call, joined, resource_dict};

/// At most this many distinct forms of one page are walked and rewritten.
pub const MAX_HIDDEN_FORMS: usize = 1024;

/// Text rendering mode 3: neither fill nor stroke.
const INVISIBLE: i64 = 3;
/// Text rendering mode 7: neither fill nor stroke, but add to the clipping path.
const INVISIBLE_CLIP: i64 = 7;

/// Makes the text page `page` (0-based) of `doc` shows invisible, in `doc` itself: a scratch
/// copy to draw the page from, never the document a user saves. The page's content starts in
/// text rendering mode 3, and every `Tr` in it and in the forms it draws (nested ones too, up to
/// [`MAX_HIDDEN_FORMS`] of them) sets mode 3, or 7 for a clipping mode. Forms inherit the mode
/// they are drawn in (§8.10.1), so a form that never sets one is left as it is. An error, and
/// `doc` unchanged, when the page's content can't be read in full, or when a form it draws is left
/// unread (past [`MAX_HIDDEN_FORMS`] or the walk's other limits): its text could still show.
pub fn hide_text(doc: &mut Document, page: usize) -> Result<(), EditError> {
    let pages = pdfcraft_model::pages(doc);
    let p = pages.get(page).ok_or(EditError::NoSuchPage(page))?;
    let mut decode = pdfcraft_cos::DecodeBudget::page();
    let streams = content_streams_within(doc, &p.dict, &mut decode)?;
    if streams.iter().any(|s| s.read != Read::Whole) {
        return Err(EditError::Invalid("page content could not be completely decoded; cannot draw it without its text".into()));
    }
    let ops = joined(&streams).parse().ops;
    let resources = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();

    // The forms to rewrite, found before anything changes.
    let mut walk = Walk { doc, seen: HashSet::new(), path: Vec::new(), budget: FormBudget::new(decode), rewrites: Vec::new(), unread: false };
    walk.forms(&ops, &resources);
    if walk.unread || walk.budget.truncated {
        return Err(EditError::Invalid("the page draws more forms than can be read; cannot draw it without its text".into()));
    }
    let rewrites = walk.rewrites;

    let mut content = vec![Op::new("Tr", vec![num(INVISIBLE as f64)])];
    content.extend(ops.iter().map(invisible));
    let contents = doc.add(Object::Stream(Stream::flate(Dict::new(), &serialize_ops(&content))));
    for (r, stream) in rewrites {
        doc.set(r, Object::Stream(stream));
    }
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), Object::Ref(contents)))?;
    Ok(())
}

/// The forms a page draws, read once each, and those that set a text rendering mode, rewritten.
struct Walk<'a> {
    doc: &'a Document,
    seen: HashSet<ObjRef>,
    path: Vec<ObjRef>,
    budget: FormBudget,
    rewrites: Vec<(ObjRef, Stream)>,
    /// A form the page draws was left unread: the cap on forms was reached before it.
    unread: bool,
}

impl Walk<'_> {
    fn forms(&mut self, ops: &[Op], resources: &Dict) {
        let doc = self.doc;
        let mut held = None;
        let Some(xobjects) = resource_dict(doc, resources, b"XObject", &mut held) else { return };
        for op in ops.iter().filter(|op| op.is("Do")) {
            let Some(name) = op.last_name() else { continue };
            // A form already read is not read again: it was rewritten once, wherever it is drawn.
            let named = xobjects.get(name).and_then(Object::as_ref);
            if named.is_some_and(|r| self.seen.contains(&r)) {
                continue;
            }
            if self.seen.len() >= MAX_HIDDEN_FORMS {
                let form = |r: ObjRef| matches!(&*doc.get(r), Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Form"));
                if named.is_some_and(form) {
                    self.unread = true;
                    return;
                }
                continue;
            }
            let Some(form) = form_call(self.doc, resources, name, Matrix::IDENTITY, &self.path, &mut self.budget) else { continue };
            // Only a form of its own can be rewritten; forms are always streams, so always one.
            let Some(r) = form.obj else { continue };
            if !self.seen.insert(r) {
                continue;
            }
            let inner = pdfcraft_content::parse(&form.data).ops;
            if inner.iter().any(|op| op.is("Tr"))
                && let Object::Stream(s) = &*self.doc.get(r)
            {
                let mut dict = s.dict.clone();
                dict.remove(b"Length");
                let data = serialize_ops(&inner.iter().map(invisible).collect::<Vec<_>>());
                self.rewrites.push((r, Stream::flate(dict, &data)));
            }
            self.path.push(r);
            self.forms(&inner, form.resources(resources));
            self.path.pop();
        }
    }
}

/// `op`, with a text rendering mode that draws nothing.
fn invisible(op: &Op) -> Op {
    if !op.is("Tr") {
        return op.clone();
    }
    let clips = op.num_back(0).is_some_and(|m| (4.0..=7.0).contains(&m));
    Op::new("Tr", vec![num(if clips { INVISIBLE_CLIP } else { INVISIBLE } as f64)])
}

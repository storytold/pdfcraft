//! Whole font programs for documents whose loaded fonts were reduced when they were saved
//! ([`pdfcraft_edit::loaded_fonts`]): the ones seen in this session, the bundled ones, and the
//! font files installed on this computer. A program is only used when it is, byte for byte, the
//! one the document was made with.

use std::borrow::Cow;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use pdfcraft_cos::{Document, ObjRef};
use pdfcraft_edit::BlockStyle;
use pdfcraft_edit::loaded_fonts::{self, FontSource};
use pdfcraft_edit::text::TextEditorFont;

use crate::EditError;

/// Programs kept in memory without a document that needs them; each is at most 16 MiB.
const RECENT: usize = 6;
/// The bytes of a page's font choices together, as `text_editor_fonts` allows them.
const MAX_CHOICES: usize = 32 << 20;

struct Seen {
    /// Every program still in memory: [`Kept`] by an open document, or recent.
    known: Vec<(FontSource, Weak<Vec<u8>>)>,
    recent: Vec<Arc<Vec<u8>>>,
}

static SEEN: Mutex<Seen> = Mutex::new(Seen { known: Vec::new(), recent: Vec::new() });

/// Keep `bytes` to complete fonts with later in this session, dropping the least recently used.
/// Returns the copy kept.
fn remember(source: FontSource, bytes: Arc<Vec<u8>>) -> Arc<Vec<u8>> {
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    let bytes = seen.known.iter().find(|(s, _)| *s == source).and_then(|(_, b)| b.upgrade()).unwrap_or(bytes);
    seen.recent.retain(|b| !Arc::ptr_eq(b, &bytes));
    seen.recent.insert(0, bytes.clone());
    seen.recent.truncate(RECENT);
    seen.known.retain(|(s, b)| *s != source && b.strong_count() > 0);
    seen.known.push((source, Arc::downgrade(&bytes)));
    bytes
}

/// A font the user loaded that the saved file has no longer, or only reduced. The open document
/// still offers it on its page, and its program stays at hand.
#[derive(Clone)]
pub(crate) struct Kept {
    page: ObjRef,
    resource: String,
    bytes: Arc<Vec<u8>>,
}

/// What to keep once `old` was saved and reopened as `new`; `kept` is what was kept before.
pub(crate) fn kept_after_save(old: &Document, new: &Document, kept: &[Kept]) -> Vec<Kept> {
    let gather = || {
        let pages: Vec<(ObjRef, ObjRef)> = pdfcraft_model::pages(old).iter().zip(pdfcraft_model::pages(new)).map(|(o, n)| (o.obj, n.obj)).collect();
        let mut now: Vec<Kept> = loaded_fonts::page_fonts_loaded(old)
            .into_iter()
            .filter_map(|f| Some(Kept { page: pages.get(f.page)?.1, resource: f.resource, bytes: remember(FontSource::of(&f.bytes), f.bytes) }))
            .collect();
        for k in kept {
            let Some((_, page)) = pages.iter().find(|(o, _)| *o == k.page) else { continue };
            if !now.iter().any(|n| n.page == *page && n.resource == k.resource) {
                now.push(Kept { page: *page, ..k.clone() });
            }
        }
        now
    };
    crate::guard(gather).unwrap_or_default()
}

/// The page fonts `style` chooses.
pub(crate) fn style_fonts(style: &BlockStyle) -> Vec<&str> {
    style.resource.iter().chain(style.ranges.iter().filter_map(|r| r.resource.as_ref())).map(String::as_str).collect()
}

fn page_object(doc: &Document, page: usize) -> Option<ObjRef> {
    pdfcraft_model::pages(doc).get(page).map(|p| p.obj)
}

/// Put back those of `chosen`, fonts of `page`, that saving took out.
pub(crate) fn reinstate(doc: &mut Document, page: usize, kept: &[Kept], chosen: &[&str]) -> Result<(), EditError> {
    if kept.is_empty() || chosen.is_empty() {
        return Ok(());
    }
    let at = page_object(doc, page);
    for k in kept.iter().filter(|k| Some(k.page) == at && chosen.contains(&k.resource.as_str())) {
        loaded_fonts::reinstate(doc, page, &k.resource, &k.bytes)?;
    }
    Ok(())
}

/// The font the user loaded, which may complete one the document holds reduced.
pub(crate) fn loaded(bytes: &Arc<Vec<u8>>) {
    remember(FontSource::of(bytes), bytes.clone());
}

fn find(source: &FontSource) -> Option<Arc<Vec<u8>>> {
    let known = SEEN.lock().unwrap_or_else(PoisonError::into_inner).known.iter().find(|(s, _)| s == source).and_then(|(_, b)| b.upgrade());
    let found = known.or_else(|| {
        let bundled = pdfcraft_fonts::CRAFT_FONTS.iter().map(|f| f.bytes).find(|b| b.len() == source.length && FontSource::of(b) == *source);
        bundled.map(|b| Arc::new(b.to_vec()))
    });
    let found = found.or_else(|| installed::find(source))?;
    Some(remember(*source, found))
}

/// `cos`, about to be written, without the parts of loaded fonts that nothing shows. Should that
/// fail, the fonts are written whole: it never stops a save.
pub(crate) fn trimmed(cos: Cow<'_, Document>, signed: bool) -> Cow<'_, Document> {
    if !crate::guard(|| loaded_fonts::present(&cos)).unwrap_or(false) {
        return cos;
    }
    let mut copy = cos.as_ref().clone();
    match crate::guard(|| loaded_fonts::trim(&mut copy, signed)) {
        Ok(Ok(done)) if done.removed + done.reduced > 0 => {
            for (source, bytes) in done.programs {
                remember(source, Arc::new(bytes));
            }
            Cow::Owned(copy)
        }
        _ => cos,
    }
}

/// Complete the reduced fonts of `page` that can be, before its text is edited.
pub(crate) fn complete(doc: &mut Document, page: usize) -> Result<(), EditError> {
    loaded_fonts::restore(doc, page, find)?;
    Ok(())
}

/// [`reinstate`] and [`complete`] for reading: `cos` itself when `page` needs neither.
pub(crate) fn completed<'a>(cos: &'a Document, page: usize, kept: &[Kept], chosen: &[&str]) -> Cow<'a, Document> {
    let missing = !chosen.is_empty() && kept.iter().any(|k| chosen.contains(&k.resource.as_str()));
    if !missing && loaded_fonts::reduced(cos, page).iter().all(|(_, source)| find(source).is_none()) {
        return Cow::Borrowed(cos);
    }
    let mut copy = cos.clone();
    match reinstate(&mut copy, page, kept, chosen).and_then(|()| complete(&mut copy, page)) {
        Ok(()) => Cow::Owned(copy),
        Err(_) => Cow::Borrowed(cos),
    }
}

/// Give the reduced fonts among `fonts`, the editor's choices for `page`, their whole programs,
/// and add the loaded fonts saving took out.
pub(crate) fn complete_choices(cos: &Document, page: usize, kept: &[Kept], fonts: &mut Vec<TextEditorFont>) {
    let mut total: usize = fonts.iter().map(|f| f.bytes.len()).sum();
    for (resource, source) in loaded_fonts::reduced(cos, page) {
        if let Some(font) = fonts.iter_mut().find(|f| f.resource == resource)
            && total - font.bytes.len() + source.length <= MAX_CHOICES
            && let Some(bytes) = find(&source)
        {
            total = total - font.bytes.len() + bytes.len();
            font.bytes = bytes.as_ref().clone();
        }
    }
    if kept.is_empty() {
        return;
    }
    let at = page_object(cos, page);
    for k in kept.iter().filter(|k| Some(k.page) == at) {
        if total + k.bytes.len() <= MAX_CHOICES
            && !fonts.iter().any(|f| f.resource == k.resource)
            && let Ok((_, face)) = pdfcraft_fonts::embedding::names(&k.bytes)
        {
            total += k.bytes.len();
            fonts.push(TextEditorFont { resource: k.resource.clone(), face, bytes: k.bytes.as_ref().clone(), choice_only: false });
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod installed {
    pub(super) fn find(_: &super::FontSource) -> Option<super::Arc<Vec<u8>>> {
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod installed {
    use super::{Arc, FontSource, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    /// How long a font that isn't installed isn't looked for again: the editor asks every frame.
    const RETRY: Duration = Duration::from_secs(5);

    static MISSING: Mutex<Vec<(FontSource, Instant)>> = Mutex::new(Vec::new());

    pub(super) fn find(source: &FontSource) -> Option<Arc<Vec<u8>>> {
        {
            let mut missing = MISSING.lock().unwrap_or_else(PoisonError::into_inner);
            missing.retain(|(_, at)| at.elapsed() < RETRY);
            if missing.iter().any(|(s, _)| s == source) {
                return None;
            }
        }
        let found = crate::text_fonts::find_installed(source);
        if found.is_none() {
            MISSING.lock().unwrap_or_else(PoisonError::into_inner).push((*source, Instant::now()));
        }
        found.map(Arc::new)
    }
}

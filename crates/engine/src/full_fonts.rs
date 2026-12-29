//! Whole font programs for documents whose loaded fonts were reduced when they were saved
//! ([`pdfcraft_edit::loaded_fonts`]): the ones seen in this session, the bundled ones, and the
//! font files installed on this computer. A program is only used when it is, byte for byte, the
//! one the document was made with.

use std::borrow::Cow;
use std::sync::{Arc, Mutex, PoisonError};

use pdfcraft_cos::Document;
use pdfcraft_edit::loaded_fonts::{self, FontSource};

use crate::EditError;

/// Programs kept in memory at most; each is at most 16 MiB.
const KEPT: usize = 6;

static SEEN: Mutex<Vec<(FontSource, Arc<Vec<u8>>)>> = Mutex::new(Vec::new());

/// Keep `bytes` to complete fonts with later in this session, dropping the least recently used.
fn remember(source: FontSource, bytes: Arc<Vec<u8>>) {
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    seen.retain(|(s, _)| *s != source);
    seen.insert(0, (source, bytes));
    seen.truncate(KEPT);
}

/// The font the user loaded, which may complete one the document holds reduced.
pub(crate) fn loaded(bytes: &Arc<Vec<u8>>) {
    remember(FontSource::of(bytes), bytes.clone());
}

fn find(source: &FontSource) -> Option<Arc<Vec<u8>>> {
    let known = SEEN.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(s, _)| s == source).map(|(_, b)| b.clone());
    let found = known.or_else(|| {
        let bundled = pdfcraft_fonts::CRAFT_FONTS.iter().map(|f| f.bytes).find(|b| b.len() == source.length && FontSource::of(b) == *source);
        bundled.map(|b| Arc::new(b.to_vec()))
    });
    let found = found.or_else(|| installed::find(source))?;
    remember(*source, found.clone());
    Some(found)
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

/// [`complete`] for reading: `cos` itself when `page` has nothing to complete.
pub(crate) fn completed(cos: &Document, page: usize) -> Cow<'_, Document> {
    if loaded_fonts::reduced(cos, page).iter().all(|(_, source)| find(source).is_none()) {
        return Cow::Borrowed(cos);
    }
    let mut copy = cos.clone();
    match complete(&mut copy, page) {
        Ok(()) => Cow::Owned(copy),
        Err(_) => Cow::Borrowed(cos),
    }
}

/// Give the reduced fonts among `fonts`, the editor's choices for `page`, their whole programs.
pub(crate) fn complete_choices(cos: &Document, page: usize, fonts: &mut [pdfcraft_edit::text::TextEditorFont]) {
    for (resource, source) in loaded_fonts::reduced(cos, page) {
        if let Some(font) = fonts.iter_mut().find(|f| f.resource == resource)
            && let Some(bytes) = find(&source)
        {
            font.bytes = bytes.as_ref().clone();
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

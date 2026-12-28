use super::{Arc, ArrangeOrder, EditError, Hidden, SignatureInfo, TrustStore, optimize};

/// A change to an existing page image.
#[derive(Clone, Debug, PartialEq)]
pub enum ImageEdit {
    /// Move and resize it to this box (user space).
    Move([f64; 4]),
    /// Quarter turns clockwise about its centre.
    Rotate(i32),
    /// Any angle in degrees clockwise about its centre (the unit is degrees, not quarter turns).
    RotateBy(f64),
    Flip {
        horizontal: bool,
    },
    /// Show only this box of it (user space), the pixels staying where they are.
    Crop([f64; 4]),
    /// Draw this image file (PNG, JPEG, TIFF, GIF, BMP, JPEG 2000) in its place.
    Replace {
        name: String,
        bytes: Arc<Vec<u8>>,
    },
    Delete,
    /// Affine transform [a, b, c, d, e, f] applied to the image's matrix.
    Transform([f64; 6]),
    /// Change the stacking order.
    Arrange(ArrangeOrder),
    /// Remove any private crop on the image.
    RemoveCrop,
    /// Grouped Form artwork: draw its content in place, so its text and pictures can be edited
    /// one by one (#2964).
    Ungroup,
    /// Draw it at this opacity, 0 (transparent) to 1 (opaque).
    Opacity(f64),
}

/// Forms ▸ Merge data files into spreadsheet: the field values of each file (FDF, XFDF or a
/// filled-in PDF form), as CSV with one row per file.
pub fn merge_data_files(files: &[(String, Vec<u8>)]) -> Result<String, String> {
    merge_data_files_with_columns(files).map(|(csv, _)| csv)
}

/// Merge the files to CSV and report the distinct field count.
pub fn merge_data_files_with_columns(files: &[(String, Vec<u8>)]) -> Result<(String, usize), String> {
    let rows =
        files.iter().map(|(name, bytes)| pdfcraft_xfdf::data_values(bytes).map_err(|e| format!("{name}: {e}"))).collect::<Result<Vec<_>, _>>()?;
    Ok(pdfcraft_xfdf::merge_csv_with_columns(&rows))
}

/// One file produced by a split: (1-based first page, last page, PDF bytes).
pub type SplitPart = (usize, usize, Arc<Vec<u8>>);

/// Stable identifier of an open document within a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DocId(pub u64);

/// The highest resolution a document that allows only low-resolution printing (Table 22, bit 12
/// clear) is printed at.
pub(crate) const LOW_RESOLUTION_PRINT_DPI: f64 = 150.0;

pub(crate) fn render_threads() -> usize {
    let logical_cores = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
    render_worker_count(logical_cores, std::env::var("PDFCRAFT_RENDER_THREADS").ok().as_deref())
}

fn render_worker_count(logical_cores: usize, requested: Option<&str>) -> usize {
    // Four logical processors are often two real cores: one worker leaves the window and other
    // programs room there. Larger machines keep all but one, up to seven.
    let default = if logical_cores <= 4 { 1 } else { logical_cores.min(8) - 1 };
    requested.and_then(|n| n.trim().parse::<usize>().ok()).filter(|n| (1..=7).contains(n)).unwrap_or(default)
}

#[cfg(test)]
#[test]
fn the_viewer_leaves_cpu_headroom_on_small_machines() {
    assert_eq!(render_worker_count(2, None), 1);
    assert_eq!(render_worker_count(4, None), 1);
    assert_eq!(render_worker_count(6, None), 5);
    assert_eq!(render_worker_count(8, None), 7);
    assert_eq!(render_worker_count(24, None), 7);
    assert_eq!(render_worker_count(4, Some(" 2 ")), 2);
    assert_eq!(render_worker_count(4, Some("0")), 1);
    assert_eq!(render_worker_count(4, Some("128")), 1);
}

/// A document's working file captured for crash recovery.
#[derive(Clone, Debug)]
pub struct RecoverySnapshot {
    pub doc: DocId,
    pub name: String,
    pub path: Option<String>,
    pub bytes: Arc<Vec<u8>>,
    /// The snapshot is encrypted (recovering it asks for the password again).
    pub encrypted: bool,
}

/// The recovered user password of an R2–R4 file as text for the renderer, which tries a password
/// as its UTF-8 bytes and then in PDFDocEncoding: UTF-8 bytes (as some writers store passwords
/// PDFDocEncoding can't hold, such as "şifre") stay UTF-8, and other bytes are read as
/// PDFDocEncoding, so either way the renderer gets back exactly these bytes.
pub(crate) fn renderer_password(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|b| pdfcraft_cos::pdfdoc_char(*b)).collect(),
    }
}

/// The document as it may be written to a file (#3926, #3944): a copy without the values of text
/// fields with the Password flag (or XFA `<passwordEdit/>` fields in the datasets), or `cos`
/// itself when it holds none. ISO 32000-2 §12.7.5.3, Table 231 (a note to the Password flag):
/// "it is imperative that PDF processors never store the value of the text field in the PDF file
/// if this flag is set". The open document keeps them in memory.
pub(crate) fn writable(cos: &pdfcraft_cos::Document) -> Result<std::borrow::Cow<'_, pdfcraft_cos::Document>, EditError> {
    let has_form_pw = pdfcraft_forms::has_password_values(cos);
    let has_xfa_pw = pdfcraft_xfa::has_password_values(cos);
    if !has_form_pw && !has_xfa_pw {
        return Ok(std::borrow::Cow::Borrowed(cos));
    }
    let mut copy = cos.clone();
    if has_form_pw {
        pdfcraft_forms::clear_password_values(&mut copy).map_err(|e| EditError::Write(e.to_string()))?;
    }
    if has_xfa_pw {
        pdfcraft_xfa::clear_password_values(&mut copy).map_err(|e| EditError::Write(e.to_string()))?;
    }
    Ok(std::borrow::Cow::Owned(copy))
}

/// The last-resort guard (app-agents.md rule 13): run `f`, turning a panic that escapes it into an error
/// message, so one bad file or edit can't take the app and its other documents down. It is a
/// safety net for bugs, not a substitute for returning errors.
pub fn guard<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|p| {
        p.downcast_ref::<&str>().map(|s| (*s).to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "unknown error".into())
    })
}

/// Check that `bytes`, about to be written to a file, reopen before anyone writes them (#1698,
/// #2166): the object reader opens them with `password`, and the renderer, with
/// `render_password`, finds `pages` pages. `None` takes the object reader's own page count, for
/// a file whose page count is new (a print layout).
pub(crate) fn check_reopens(
    bytes: &Arc<Vec<u8>>,
    password: Option<&str>,
    render_password: Option<&str>,
    pages: Option<usize>,
) -> Result<(), EditError> {
    // A print layout is not an edit of the document, so its refusal doesn't speak of one.
    let reopen = |e: &dyn std::fmt::Display| match pages {
        Some(_) => EditError::Reopen(e.to_string()),
        None => EditError::Print(format!("the print-ready PDF could not be reopened: {e}")),
    };
    let cos = pdfcraft_cos::Document::open_with_password(bytes.clone(), password).map_err(|e| reopen(&e))?;
    let Some(expected) = pages else {
        let sheets = pdfcraft_organize::page_count(&cos).map_err(|e| reopen(&e))?;
        let shown = pdfcraft_render::page_count(bytes.clone(), render_password).map_err(|e| reopen(&e))?;
        if shown != sheets {
            return Err(reopen(&format!("it shows {shown} sheets where {sheets} were laid out")));
        }
        return Ok(());
    };
    pdfcraft_render::check_pages(bytes.clone(), render_password, expected).map_err(|e| reopen(&e))
}

/// [`guard`], reporting a caught panic on stderr and answering `None` for it. The report names only
/// the operation `what`: the panic's message comes from arbitrary code and may hold document data.
pub(crate) fn guard_logged<T>(what: &'static str, f: impl FnOnce() -> T) -> Option<T> {
    match guard(f) {
        Ok(v) => Some(v),
        Err(_) => {
            // `eprintln!` panics on a broken stderr pipe, which would lose the caller's fallback.
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("{what} failed: caught a panic\n"));
            None
        }
    }
}

/// Validate the signature fields of `cos` (written as `bytes`).
pub(crate) fn signatures_of(
    cos: &pdfcraft_cos::Document,
    bytes: &[u8],
    trust: &TrustStore,
    cache: &pdfcraft_sign::DigestCache,
) -> Vec<SignatureInfo> {
    pdfcraft_sign::pdf::list_cached(cos, bytes, trust, cache)
}

/// Validate the signature fields of `editor`'s working state (written as `bytes`). While that
/// state is still the file as opened plus only what opening appended, the file as read is
/// validated instead: PdfCraft's own open-time revisions are not changes made since signing.
pub(crate) fn editor_signatures(
    editor: &crate::history::Editor,
    bytes: &[u8],
    trust: &TrustStore,
    cache: &pdfcraft_sign::DigestCache,
) -> Vec<SignatureInfo> {
    match &editor.as_opened {
        Some(o) if !editor.cos.is_modified() && Arc::ptr_eq(editor.cos.bytes(), &editor.saved) => signatures_of(&o.cos, &o.bytes, trust, cache),
        _ => signatures_of(&editor.cos, bytes, trust, cache),
    }
}

/// What Optimize PDF did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptimizeReport {
    pub optimize: optimize::Report,
    /// Identical objects merged.
    pub merged: usize,
    /// Remove Hidden Information categories discarded, with counts.
    pub discarded: Vec<(Hidden, usize)>,
    /// Fonts whose embedded program was taken out (0 unless the job asked for it).
    pub unembedded_fonts: usize,
}

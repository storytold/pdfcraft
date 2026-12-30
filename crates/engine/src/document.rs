//! An open document: its working file, view data and edit state.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use pdfcraft_cos::{SaveOptions, write_incremental};
use pdfcraft_render::{Attachment, AttachmentSource, DocInfo, RenderConfig, RenderPool};

use crate::history::Editor;
use crate::{
    CalculationOrder, CheckStyle, DocId, Edit, EditError, EditableObject, FormFieldKind, Hidden, InitialView, Label, MarkKind, SecuritySummary,
    SignatureInfo, StatusCaptions, TabOrder, TrustStore, XfaLayout, a11y, form_appearance, js, measure, optimize, renderer_password, signatures_of,
    unrestricted,
};
#[cfg(test)]
use crate::{record_link_scan, record_marker_scan};

/// Identity of one embedded file in one loaded version of its parent PDF.
/// Object numbers can change on save; the token follows the attachment across graph bases.
#[derive(Clone, Debug)]
pub struct AttachmentIdentity {
    document: DocId,
    token: Arc<()>,
}

impl PartialEq for AttachmentIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.document == other.document && Arc::ptr_eq(&self.token, &other.token)
    }
}

impl Eq for AttachmentIdentity {}

/// One object-number namespace per COS byte base, without retaining its PDF bytes.
#[derive(Default)]
pub(crate) struct AttachmentIdentities {
    bases: Vec<AttachmentBase>,
}

struct AttachmentBase {
    bytes: Weak<Vec<u8>>,
    entries: HashMap<AttachmentKey, Arc<()>>,
}

impl AttachmentIdentities {
    fn entries(&mut self, bytes: &Arc<Vec<u8>>) -> &mut HashMap<AttachmentKey, Arc<()>> {
        let index = self.bases.iter().position(|base| base.bytes.upgrade().is_some_and(|base| Arc::ptr_eq(&base, bytes)));
        let index = index.unwrap_or_else(|| {
            self.bases.push(AttachmentBase { bytes: Arc::downgrade(bytes), entries: HashMap::new() });
            self.bases.len() - 1
        });
        &mut self.bases[index].entries
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum AttachmentKey {
    Document {
        key: String,
        object: Option<(u32, u16)>,
    },
    Annotation((u32, u16)),
    /// The raw slot belongs to a COS object, not to the current page order.
    DirectAnnotation {
        owner: DirectAnnotationOwner,
        index: usize,
    },
    /// If there is no verified owner, a position is safe only within one generation.
    UnresolvedDirectAnnotation {
        page: usize,
        index: usize,
        generation: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DirectAnnotationOwner {
    Page(pdfcraft_cos::ObjRef),
    Array(pdfcraft_cos::ObjRef),
}

impl DirectAnnotationOwner {
    /// This owner and raw slot still exist in a retained history snapshot.
    fn has_slot(self, cos: &pdfcraft_cos::Document, index: usize) -> bool {
        let direct =
            |array: &pdfcraft_cos::Object| array.as_array().and_then(|entries| entries.get(index)).is_some_and(|entry| entry.as_dict().is_some());
        match self {
            Self::Page(page) => cos.get(page).as_dict().and_then(|page| page.get(b"Annots")).is_some_and(direct),
            Self::Array(array) => direct(&cos.get(array)),
        }
    }
}

/// Find direct annotation keys in one graph without walking its page tree for each row.
struct DirectAnnotationKeys<'a> {
    cos: Option<&'a pdfcraft_cos::Document>,
    pages: Vec<pdfcraft_cos::ObjRef>,
    generation: u64,
}

impl<'a> DirectAnnotationKeys<'a> {
    fn new(cos: Option<&'a pdfcraft_cos::Document>, needs_pages: bool, generation: u64) -> Self {
        let pages = cos.filter(|_| needs_pages).and_then(|cos| pdfcraft_annot::page_refs(cos).ok()).unwrap_or_default();
        Self { cos, pages, generation }
    }

    fn key(&self, page: usize, index: usize) -> AttachmentKey {
        self.cos.zip(self.pages.get(page).copied()).and_then(|(cos, page)| Self::owner(cos, page, index)).map_or(
            AttachmentKey::UnresolvedDirectAnnotation { page, index, generation: self.generation },
            |owner| AttachmentKey::DirectAnnotation { owner, index },
        )
    }

    fn owner(cos: &pdfcraft_cos::Document, page: pdfcraft_cos::ObjRef, index: usize) -> Option<DirectAnnotationOwner> {
        use pdfcraft_cos::Object;

        let page_dict = cos.get(page);
        let mut reference = match page_dict.as_dict()?.get(b"Annots")? {
            Object::Array(entries) => return entries.get(index)?.as_dict().map(|_| DirectAnnotationOwner::Page(page)),
            Object::Ref(reference) => *reference,
            _ => return None,
        };
        for _ in 0..32 {
            match &*cos.get(reference) {
                Object::Array(entries) => return entries.get(index)?.as_dict().map(|_| DirectAnnotationOwner::Array(reference)),
                Object::Ref(next) => reference = *next,
                _ => return None,
            }
        }
        None
    }
}

impl AttachmentIdentity {
    /// Whether both identities refer to the same attachment in this loaded document.
    pub fn matches(&self, other: &Self) -> bool {
        self == other
    }
}

pub(crate) type DirectAttachmentReferences = HashMap<AttachmentSource, (u32, u16)>;
pub(crate) type DirectAttachmentSlots = std::collections::BTreeMap<usize, Vec<usize>>;

pub(crate) fn direct_attachment_slots(attachments: &[Attachment]) -> DirectAttachmentSlots {
    let mut by_page = DirectAttachmentSlots::new();
    for attachment in attachments {
        if attachment.object.is_none()
            && let AttachmentSource::Annotation { page, index } = attachment.source
        {
            by_page.entry(page).or_default().push(index);
        }
    }
    by_page
}

/// Reserve one object per direct attachment annotation before an edit can move/delete it.
/// Existing indirect annotations and their object identities are left alone.
pub(crate) fn promote_direct_attachments(
    cos: &mut pdfcraft_cos::Document,
    by_page: &DirectAttachmentSlots,
) -> Result<DirectAttachmentReferences, EditError> {
    use pdfcraft_cos::Object;

    let mut promoted = DirectAttachmentReferences::new();
    let pages = pdfcraft_annot::page_refs(cos).map_err(|e| EditError::Invalid(e.to_string()))?;
    for (&page, indices) in by_page {
        let reference = *pages.get(page).ok_or_else(|| EditError::Invalid("attachment page is missing".into()))?;
        let object = cos.get(reference);
        let mut annots = object
            .as_dict()
            .and_then(|d| d.get(b"Annots"))
            .and_then(|a| cos.resolve(a).as_array().cloned())
            .ok_or_else(|| EditError::Invalid("attachment annotations are missing".into()))?;
        for &index in indices {
            let entry = annots.get_mut(index).ok_or_else(|| EditError::Invalid("attachment annotation is missing".into()))?;
            let reference = match entry {
                Object::Dict(dict) => {
                    let reference = cos.add(Object::Dict(dict.clone()));
                    *entry = Object::Ref(reference);
                    reference
                }
                // A shared /Annots array may already have been promoted on another page.
                Object::Ref(reference) => *reference,
                _ => return Err(EditError::Invalid("attachment annotation is not a dictionary".into())),
            };
            promoted.insert(AttachmentSource::Annotation { page, index }, (reference.num, reference.generation));
        }
        pdfcraft_annot::set_annots(cos, reference, annots).map_err(|e| EditError::Write(e.to_string()))?;
    }
    Ok(promoted)
}

/// The incremental writer uses a full rewrite in these cases. Unlike the editable graph,
/// the inspected copy can then have different object numbers.
pub(crate) fn attachment_numbers_may_change(cos: &pdfcraft_cos::Document) -> bool {
    cos.is_modified() && (cos.reconstructed() || cos.encryption_changed() || cos.full_save_required())
}

/// Attachment keys must name the editable graph, not a renumbered preview. Sources
/// (name-tree keys and annotation slots) survive writing.
pub(crate) fn sync_attachment_objects(cos: &pdfcraft_cos::Document, attachments: &mut [pdfcraft_render::Attachment]) {
    use pdfcraft_cos::Object;
    use pdfcraft_render::AttachmentSource;

    fn reference(cos: &pdfcraft_cos::Document, mut reference: pdfcraft_cos::ObjRef) -> Option<(u32, u16)> {
        for _ in 0..32 {
            let object = cos.get(reference);
            if let Object::Ref(next) = &*object {
                reference = *next;
            } else {
                return object.as_dict().map(|_| (reference.num, reference.generation));
            }
        }
        None
    }

    let keys = attachments
        .iter()
        .filter_map(|attachment| match &attachment.source {
            AttachmentSource::Document { key } => Some(key.as_str()),
            AttachmentSource::Annotation { .. } => None,
        })
        .collect();
    let specs = pdfcraft_organize::attachment_spec_references(cos, keys);
    let mut annots = std::collections::BTreeMap::new();
    if attachments.iter().any(|a| matches!(a.source, AttachmentSource::Annotation { .. })) {
        let pages = pdfcraft_annot::page_refs(cos).unwrap_or_default();
        for attachment in attachments.iter() {
            if let AttachmentSource::Annotation { page, .. } = attachment.source {
                annots
                    .entry(page)
                    .or_insert_with(|| pages.get(page).and_then(|page| cos.get(*page).as_dict()?.get(b"Annots").map(|a| cos.resolve(a))));
            }
        }
    }
    for attachment in attachments.iter_mut() {
        let object = match &attachment.source {
            AttachmentSource::Document { key } => specs.get(key.as_str()).copied(),
            AttachmentSource::Annotation { page, index } => {
                annots.get(page).and_then(Option::as_ref).and_then(|annotations| annotations.as_array()?.get(*index)?.as_ref())
            }
        };
        attachment.object = object.and_then(|object| reference(cos, object));
    }
}

#[derive(Clone)]
pub(crate) struct AttachmentRebase {
    pub(crate) identities: HashMap<AttachmentSource, AttachmentIdentity>,
    pub(crate) renumbered: bool,
}

pub struct Document {
    pub id: DocId,
    /// The original open identity; a reload keeps `id` but receives a new source identity.
    pub(crate) source_id: DocId,
    pub(crate) attachment_ids: Mutex<AttachmentIdentities>,
    /// COS base whose attachment sources and object numbers `info.attachments` names.
    pub(crate) attachment_basis: Weak<Vec<u8>>,
    /// Sources captured before the last save, until its new graph has been inspected.
    pub(crate) attachment_rebase: Option<AttachmentRebase>,
    pub name: String,
    pub path: Option<String>,
    /// The working file: what Save writes.
    pub bytes: Arc<Vec<u8>>,
    /// What is displayed (the page view, `page_render`, page images): `bytes`, plus what is drawn
    /// for display only ([`display_bytes`]): appearances for comments that have none, and the
    /// states of named-layer signatures. Never saved.
    pub display: Arc<Vec<u8>>,
    /// Inspection of the working state. Attachment object IDs name the editable COS;
    /// its serialized display bytes can already have been renumbered before saving.
    pub info: DocInfo,
    pub renderer: RenderPool,
    /// The password the document was opened with (needed to read attachments, etc.).
    pub password: Option<String>,
    /// `true` when there are edits that have not been saved.
    pub dirty: bool,
    /// Bumped on every change to the working file (edit, undo, redo, save); autosave compares it.
    pub(crate) generation: u64,
    pub(crate) xfa_removal_epoch: u64,
    pub(crate) xfa_recent_removals: std::collections::VecDeque<Vec<String>>,
    /// Bumped only when the pages' content may have changed (edit, undo, redo, revert, reload, signing), not
    /// by a save or a change of how the pages are shown.
    pub(crate) content_generation: u64,
    /// Changes when reload replaces this document while retaining its id.
    pub(crate) reload_generation: u64,
    /// Why the document cannot be edited (e.g. encryption), if so.
    pub read_only_reason: Option<String>,
    /// Interactive form fields of the current state (empty without a form).
    pub form: Arc<Vec<pdfcraft_forms::Field>>,
    pub(crate) marker_scan: OnceLock<pdfcraft_edit::MarkerScan>,
    pub(crate) links: OnceLock<Vec<pdfcraft_annot::links::LinkItem>>,
    /// Signature fields, validated against the session's trust store (Signatures panel).
    pub signatures: Arc<Vec<SignatureInfo>>,
    pub(crate) trust: Arc<TrustStore>,
    /// The words signature status layers are drawn with (the session's, see
    /// [`Session::set_signature_captions`](crate::Session::set_signature_captions)).
    pub(crate) captions: Arc<StatusCaptions>,
    pub(crate) sig_cache: Arc<pdfcraft_sign::DigestCache>,
    pub(crate) editor: Option<Editor>,
    pub(crate) config: RenderConfig,
    /// What field scripts printed or asked for (see [`Session::take_js_output`]).
    pub(crate) js_output: js::JsOutput,
    pub(crate) js_runtime: js::Runtime,
    pub(crate) js_zoom: f64,
    pub(crate) js_page: usize,
    /// How its page actions and timers show it while it is read (see [`Session::show_page`](crate::Session::show_page)).
    pub(crate) live: crate::live_scripts::LiveView,
    /// Dynamic XFA forms: what laying the template out produced (pages and fields are
    /// PdfCraft's; Adobe's viewers draw the form from the XFA packets themselves).
    pub xfa: Option<XfaLayout>,
    /// The parsed template of a laid-out XFA form, for its scripts.
    pub(crate) xfa_template: Option<Arc<pdfcraft_xfa::model::Template>>,
    /// The parsed template of an XFA form one of whose fields shares its data node with others,
    /// read once for sharing an edit among them when [`Document::xfa_template`] is `None` (no
    /// scripts, or scripts off). `Some(None)`: no field shares one, or the template could not be
    /// read (it is not read again); `None`: not read yet.
    pub(crate) xfa_shared_template: Option<Option<Arc<pdfcraft_xfa::model::Template>>>,
    /// A script of the XFA form ran away, so its scripts are off (see [`Document::xfa_scripts_off`]).
    pub(crate) xfa_scripts_off: bool,
    /// SOM paths of the XFA fields whose exit scripts ran with a value change ([`xfa::on_changes`])
    /// since they last gained focus: their exit on losing focus has run already
    /// ([`Session::field_focus`]).
    pub(crate) xfa_exited: std::collections::HashSet<String>,
    /// An XFA button click run on a worker ([`Session::start_javascript_target`]) had a script
    /// run away: the next edit turns the form's scripts off, as it would have had the click been
    /// kept (it may have been dropped: the document changed, or the app stopped waiting).
    pub(crate) xfa_ran_away: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The font list in `info` is incomplete: inspection leaves out the fonts only form XObjects
    /// name, and a content-only refresh keeps `info` from before an edit that may have added or
    /// embedded fonts. The list is read on demand ([`Session::refresh_fonts`]).
    pub(crate) fonts_stale: bool,
    /// XFA forms: what was approximated, rewritten or could not be written to the XFA data
    /// (also in `info.warnings`, kept there when the document is re-read).
    pub xfa_warnings: Vec<String>,
    /// What the last successful [`Session::apply`](crate::Session::apply) wants said (see
    /// [`EditNotice`]): text its fonts can't draw, pages whose own backdrop stays off, places
    /// applied redactions left that still hold the removed text. The interface shows it; tools
    /// return it.
    pub edit_notices: Vec<EditNotice>,
    /// Which parts of pictures with transparency show, for picking them ([`Document::image_shows_at`]).
    pub(crate) alpha: crate::image_alpha::AlphaCache,
}

/// Something the last successful edit did that the user should hear about, never left silent
/// (app-agents.md rule 13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditNotice {
    /// Text stored as typed but drawn with `?`.
    Undrawn(TextNotice),
    /// Remove background couldn't turn back on the white backdrop these pages (0-based,
    /// ascending) paint themselves: their content changed after the background replaced it, so
    /// turning it on could paint over something (`pdfcraft_edit::backdrops_left_off`). They look
    /// the same on white paper.
    BackdropsLeftOff { pages: Vec<usize> },
    /// Applying redactions left these places as they were, and they still hold the removed text
    /// (bookmark titles, attachments, the comments that remain, XMP on other objects; see
    /// [`RedactionElsewhere`](crate::RedactionElsewhere)). Only when one is counted, or the text
    /// couldn't be searched for.
    RedactionElsewhere(pdfcraft_redact::Elsewhere),
    /// Applying redactions removed the document's XMP packet, which held the removed text and
    /// said the file conforms to PDF/A or PDF/UA: each claim was written back in a packet of its
    /// own, or lost (see [`RedactionIdentification`](crate::RedactionIdentification)).
    RedactionIdentification(pdfcraft_redact::Identification),
}

/// The standards whose identification `id` has as `claim`: "PDF/A", "PDF/UA" or both, joined.
pub(crate) fn standards_with(id: &pdfcraft_redact::Identification, claim: pdfcraft_redact::Claim) -> Option<String> {
    let names: Vec<&str> = [("PDF/A", id.pdfa), ("PDF/UA", id.pdfua)].into_iter().filter(|(_, c)| *c == claim).map(|(n, _)| n).collect();
    (!names.is_empty()).then(|| names.join(" and "))
}

impl std::fmt::Display for EditNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditNotice::Undrawn(n) => n.fmt(f),
            EditNotice::BackdropsLeftOff { pages } => {
                let (which, own) = if pages.len() == 1 { ("page", "its") } else { ("pages", "their") };
                write!(
                    f,
                    "{which} {} changed after the background was added, so {own} own white backdrop was not turned back on (it looks the same on white paper)",
                    page_runs(pages)
                )
            }
            EditNotice::RedactionElsewhere(e) => elsewhere_text(e, f),
            EditNotice::RedactionIdentification(id) => {
                use pdfcraft_redact::Claim;
                write!(f, "the document's XMP metadata held the redacted text and was removed")?;
                if let Some(kept) = standards_with(id, Claim::Kept) {
                    write!(f, "; its {kept} identification was written back on its own")?;
                }
                match standards_with(id, Claim::Lost) {
                    Some(lost) => write!(f, "; its {lost} identification couldn't be kept, so the file no longer says it conforms to {lost}"),
                    None => Ok(()),
                }
            }
        }
    }
}

/// [`EditNotice::RedactionElsewhere`] in words (English; the interface has its own wording).
fn elsewhere_text(e: &pdfcraft_redact::Elsewhere, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let places: Vec<String> = [
        count(e.bookmarks, "bookmark title", "bookmark titles"),
        count(e.attachments, "attachment", "attachments"),
        count(e.comments, "comment", "comments"),
        count(e.xmp, "other metadata stream", "other metadata streams"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let list = match places.split_last() {
        None => "no place counted".to_string(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    };
    if e.unsearched {
        write!(f, "the redacted text couldn't be searched for, so {list} may still hold it (Remove hidden information removes them)")
    } else {
        write!(f, "the redacted text also appears in {list}, which redaction doesn't change (Remove hidden information removes them)")
    }
}

/// 0-based pages as 1-based runs: `[0, 1, 2, 5]` is "1-3, 6".
pub(crate) fn page_runs(pages: &[usize]) -> String {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &p in pages {
        match runs.last_mut() {
            Some((_, end)) if end.checked_add(1) == Some(p) => *end = p,
            _ => runs.push((p, p)),
        }
    }
    let one = |p: usize| p.saturating_add(1);
    runs.iter().map(|&(a, b)| if a == b { one(a).to_string() } else { format!("{}-{}", one(a), one(b)) }).collect::<Vec<_>>().join(", ")
}

/// Text an edit stored as typed but drew with `?` in place of `ch`, because the font it is drawn
/// with (a form field's, or the standard fonts for comments) can't draw that character. Acrobat
/// keeps such text too, drawing it with fonts PdfCraft can't embed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextNotice {
    /// The form field's full name, or `None` for a comment.
    pub field: Option<String>,
    /// The page (0-based) of the comment or of the field's widget.
    pub page: usize,
    pub ch: char,
    /// Other PDF viewers redraw it from the stored text (a form field, with `/NeedAppearances`
    /// set); otherwise the `?` shows in every viewer.
    pub redrawn_elsewhere: bool,
}

/// A measurement of how the file's bytes are spent, owning what it reads so it can run off the UI thread
/// ([`Document::space_audit_job`]).
pub struct SpaceAuditJob {
    /// The document as the editor holds it; `None` when the document can't be read for editing.
    cos: Option<pdfcraft_cos::Document>,
    size: u64,
}

impl SpaceAuditJob {
    /// The measurement [`Document::audit_space`] makes; empty when the document can't be read for editing.
    pub fn run(self) -> Vec<optimize::SpaceUse> {
        self.cos.map(|cos| optimize::audit_space(&cos, self.size)).unwrap_or_default()
    }
}

impl std::fmt::Display for TextNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ch = format!("\"{}\" (U+{:04X})", self.ch.escape_debug(), u32::from(self.ch));
        let page = self.page + 1;
        match (&self.field, self.redrawn_elsewhere) {
            (Some(name), true) => write!(
                f,
                "form field {name:?} (page {page}) holds {ch}, which its font can't draw: the value is saved, PdfCraft shows ? in its place, and other PDF viewers redraw the field from the value"
            ),
            (Some(name), false) => write!(
                f,
                "form field {name:?} (page {page}) holds {ch}, which its font can't draw: the value is saved, but this PDF/A document can't ask other viewers to redraw it, so ? shows in its place everywhere"
            ),
            (None, _) => write!(
                f,
                "a comment on page {page} has {ch}, which the standard fonts can't draw: its text is saved, but its appearance shows ? in its place in every viewer"
            ),
        }
    }
}

/// What `next` drew with `?` that `prev` didn't (a new or redrawn appearance carrying
/// `pdfcraft_fonts::UNDRAWN_MARK`), one notice per field or comment, in page order.
pub(crate) fn undrawn_notices(prev: &pdfcraft_cos::Document, next: &pdfcraft_cos::Document) -> Vec<TextNotice> {
    let Ok(pages) = pdfcraft_annot::page_refs(next) else { return Vec::new() };
    let redrawn_elsewhere = pdfcraft_forms::need_appearances(next);
    let mut names: Option<std::collections::HashMap<pdfcraft_cos::ObjRef, String>> = None;
    let mut out: Vec<TextNotice> = Vec::new();
    for (page, p) in pages.iter().enumerate() {
        let annots = next.get(*p).as_dict().and_then(|d| d.get(b"Annots").cloned()).map(|a| next.resolve(&a));
        for r in annots.as_deref().and_then(pdfcraft_cos::Object::as_array).into_iter().flatten().filter_map(pdfcraft_cos::Object::as_ref) {
            let now = next.get(r);
            let Some(d) = now.as_dict() else { continue };
            let Some(ch) = pdfcraft_fonts::undrawn_mark(d) else { continue };
            // Only what this edit drew: a new annotation, or a new appearance.
            let was = prev.get(r);
            if was.as_dict().is_some_and(|w| w.get(b"AP") == d.get(b"AP") && pdfcraft_fonts::undrawn_mark(w) == Some(ch)) {
                continue;
            }
            let field = (d.name(b"Subtype") == Some(b"Widget")).then(|| {
                let names = names.get_or_insert_with(|| {
                    pdfcraft_forms::fields(next)
                        .into_iter()
                        .flat_map(|f| f.widgets.iter().map(|w| (w.obj, f.name.clone())).collect::<Vec<_>>())
                        .collect()
                });
                names.get(&r).cloned().unwrap_or_default()
            });
            if field.is_some() && out.iter().any(|n| n.field == field) {
                continue;
            }
            out.push(TextNotice { redrawn_elsewhere: redrawn_elsewhere && field.is_some(), field, page, ch });
        }
    }
    out
}

impl Document {
    /// The places the last edit's applied redactions left that still hold the removed text
    /// ([`EditNotice::RedactionElsewhere`]), or `None` when there are none or the last edit
    /// applied none.
    pub fn redaction_elsewhere(&self) -> Option<pdfcraft_redact::Elsewhere> {
        self.edit_notices.iter().find_map(|n| match n {
            EditNotice::RedactionElsewhere(e) => Some(*e),
            _ => None,
        })
    }

    /// What became of the PDF/A and PDF/UA identification when the last edit's applied
    /// redactions removed the document's XMP packet ([`EditNotice::RedactionIdentification`]),
    /// or `None` when no packet that made such a claim was removed.
    pub fn redaction_identification(&self) -> Option<pdfcraft_redact::Identification> {
        self.edit_notices.iter().find_map(|n| match n {
            EditNotice::RedactionIdentification(id) => Some(*id),
            _ => None,
        })
    }

    /// How the document opens (Document Properties ▸ Initial View).
    /// Accessibility ▸ Check for accessibility: the full check (`None` if the document can't be
    /// read for editing).
    pub fn accessibility_check(&self, options: &a11y::Options) -> Option<a11y::Report> {
        self.editor.as_ref().map(|e| a11y::check(&e.cos, options))
    }

    /// A script of this XFA form ran past its time limit and was abandoned, so the form's
    /// scripts no longer run in this document (reopening it runs them again). The script's
    /// error is in the JavaScript output; this is the state, for a viewer to show.
    pub fn xfa_scripts_off(&self) -> bool {
        self.xfa_scripts_off
    }

    /// PDF Optimizer ▸ Audit space usage.
    pub fn audit_space(&self) -> Vec<optimize::SpaceUse> {
        self.editor.as_ref().map(|e| optimize::audit_space(&e.cos, self.bytes.len() as u64)).unwrap_or_default()
    }

    /// What Unembed fonts would do to each font, without changing the document; refused the same
    /// way the edit is: `ReadOnly` when the document can't be edited, `NotPermitted` when its
    /// permissions forbid the edit and `SignedRewrite` when it is signed (the edit rewrites the
    /// whole file, which would invalidate the signatures).
    pub fn unembed_fonts_plan(&self, request: &optimize::unembed::Request) -> Result<optimize::unembed::Plan, EditError> {
        let editor = self.editor.as_ref().ok_or_else(|| EditError::ReadOnly(self.read_only_reason.clone().unwrap_or_default()))?;
        let edit = Edit::UnembedFonts { fonts: request.fonts.clone(), keep_subset_tag: request.keep_subset_tag };
        if let Some(p) = editor.cos.permissions() {
            crate::edit::check_permission(&edit, &p)?;
        }
        if self.is_signed() {
            return Err(EditError::SignedRewrite(edit.label().to_string()));
        }
        Ok(optimize::unembed::plan(&editor.cos, request))
    }

    /// [`Self::audit_space`] as a job over a copy of the document's state, to run in the background.
    pub fn space_audit_job(&self) -> SpaceAuditJob {
        SpaceAuditJob { cos: self.editor.as_ref().map(|e| e.cos.clone()), size: self.bytes.len() as u64 }
    }

    /// The backdrop `page` (0-based) paints itself, which hides a background (Add Background).
    pub fn page_backdrop(&self, page: usize) -> Option<pdfcraft_edit::Backdrop> {
        self.editor.as_ref().and_then(|e| pdfcraft_edit::page_backdrop(&e.cos, page).ok().flatten())
    }

    /// [`Self::page_backdrop`] for each of `pages`, in order, walking the page tree once: the
    /// way to check many pages. A page out of range has none.
    pub fn page_backdrops(&self, pages: &[usize]) -> Vec<Option<pdfcraft_edit::Backdrop>> {
        match &self.editor {
            Some(e) => pdfcraft_edit::page_backdrops(&e.cos, pages),
            None => vec![None; pages.len()],
        }
    }

    /// Edit a PDF: the images `page` draws (0-based).
    pub fn page_images(&self, page: usize) -> Vec<pdfcraft_edit::PageImage> {
        self.editor.as_ref().and_then(|e| pdfcraft_edit::page_images(&e.cos, page).ok()).unwrap_or_default()
    }

    /// The fill opacity each of [`Self::page_images`] is drawn at, in the same order; empty when
    /// the page cannot be read.
    pub fn page_image_opacities(&self, page: usize) -> Vec<f64> {
        self.editor.as_ref().and_then(|e| pdfcraft_edit::image_opacities(&e.cos, page).ok()).unwrap_or_default()
    }

    /// Mixed editable objects on one page. Source inventories are zero-based and added items
    /// appear once. Rectangles are user-space points, independent of the viewer's zoom.
    pub fn editable_objects(&self, page: usize) -> Result<Vec<EditableObject>, String> {
        let editor = self.editor.as_ref().ok_or("the document can't be read")?;
        pdfcraft_edit::editable_objects(&editor.cos, page).map_err(|e| e.to_string())
    }

    /// Displayed top-left-origin motion to a user-space vector. Use the linear map only,
    /// so even a large crop-box origin cannot erase a small drag by cancellation.
    pub fn object_move_offset(&self, page: usize, delta: [f64; 2]) -> Result<[f64; 2], String> {
        let p = self.info.pages.get(page).ok_or("the page no longer exists")?;
        let [x0, y0, x1, y1] = p.crop.map(f64::from);
        let (a, b) = (delta[0] / f64::from(p.width.max(1e-3)), delta[1] / f64::from(p.height.max(1e-3)));
        let (u, v) = match p.rotation {
            90 => (b, -a),
            180 => (-a, -b),
            270 => (-b, a),
            _ => (a, b),
        };
        let offset = [u * (x1 - x0), -v * (y1 - y0)];
        if !offset.iter().all(|v| v.is_finite()) {
            return Err("the move must be finite and non-zero".into());
        }
        Ok(offset)
    }

    /// Save image as: image `index` on `page` as a file (extension, bytes).
    pub fn page_image_file(&self, page: usize, index: usize) -> Result<(&'static str, Vec<u8>), String> {
        self.check_copying().map_err(|e| e.to_string())?;
        let editor = self.editor.as_ref().ok_or("the document can't be read")?;
        let img = self.page_images(page).into_iter().nth(index).ok_or_else(|| format!("page {} has no image {}", page + 1, index + 1))?;
        if img.is_form {
            return Err("grouped Form artwork is not a bitmap; Save Image As is only available for raster images".into());
        }
        pdfcraft_create::image_file(&editor.cos, img.object.ok_or("the image has no object")?)
    }

    /// Edit text: whether grouped artwork `index` on `page` (0-based, as [`Self::page_images`]
    /// lists them) shows text that [`Edit::PrepareText`](crate::Edit::PrepareText) would make
    /// editable. Reads the page without changing it; `false` for a logo, a group that can't be
    /// opened or a page that can't be read.
    pub fn grouped_text_at(&self, page: usize, index: usize) -> bool {
        let Some(editor) = self.editor.as_ref() else { return false };
        crate::guard(|| pdfcraft_edit::text::forms::grouped_text_at(&editor.cos, page, index)).is_ok_and(|r| r.is_ok_and(|yes| yes))
    }

    /// The page objects in document order, for checking edit targets across page-tree changes.
    pub fn page_objects(&self) -> Option<Vec<pdfcraft_cos::ObjRef>> {
        let editor = self.editor.as_ref()?;
        crate::guard(|| pdfcraft_annot::page_refs(&editor.cos)).ok()?.ok()
    }

    /// Edit a PDF ▸ Edit text: the paragraphs on `page` (0-based).
    pub fn text_blocks(&self, page: usize) -> Vec<pdfcraft_edit::TextBlock> {
        self.editor.as_ref().and_then(|e| e.text_blocks(page).ok()).map(|b| b.as_ref().clone()).unwrap_or_default()
    }

    /// Saved measurement annotations, calculated from their geometry and PDF scales, plus
    /// the ones that couldn't be read (unsupported formats are skipped, not fatal).
    pub fn measurements(&self) -> Result<measure::Listing, String> {
        let e = self.editor.as_ref().ok_or("the document can't be read")?;
        Ok(measure::list(&e.cos))
    }
    /// The measuring scales scaling `pages` (0-based) to `request` would rescale on some pages
    /// and leave on others, each with the existing scales the scaled pages could use instead.
    pub fn shared_scales(&self, pages: &[usize], request: &crate::ScaleRequest) -> Result<Vec<crate::SharedScale>, String> {
        let e = self.editor.as_ref().ok_or("the document can't be read")?;
        crate::edit::check_measures_rescale(&e.cos, pages, request).map_err(|e| e.to_string())?;
        pdfcraft_organize::shared_measures(&e.cos, pages, request).map_err(|e| e.to_string())
    }
    /// The document's measurement groups and the measurements in each.
    pub fn measurement_groups(&self) -> Result<measure::groups::Groups, String> {
        let e = self.editor.as_ref().ok_or("the document can't be read")?;
        Ok(measure::groups::groups(&e.cos))
    }
    pub fn measurement_scale(&self, page: usize, at: measure::Point) -> Result<measure::Scale, String> {
        let e = self.editor.as_ref().ok_or("the document can't be read")?;
        measure::scale_at(&e.cos, page, at).map_err(|e| e.to_string())
    }
    /// [`Self::measurement_scale`], measuring true size in `unit` (`per_point` of them in a
    /// point) where the page sets no scale.
    pub fn measurement_scale_or(&self, page: usize, at: measure::Point, per_point: f64, unit: &str) -> Result<measure::Scale, String> {
        let e = self.editor.as_ref().ok_or("the document can't be read")?;
        measure::scale_at_or(&e.cos, page, at, per_point, unit).map_err(|e| e.to_string())
    }
    pub fn measurement_to_user(&self, page: usize, point: measure::Point) -> Result<measure::Point, String> {
        let e = self.editor.as_ref().ok_or("the document can't be read")?;
        measure::view_to_user(&e.cos, page, point).map_err(|e| e.to_string())
    }
    pub fn measurement_to_view(&self, page: usize, point: measure::Point) -> Result<measure::Point, String> {
        let e = self.editor.as_ref().ok_or("the document can't be read")?;
        measure::user_to_view(&e.cos, page, point).map_err(|e| e.to_string())
    }
    pub fn measurement_paths(&self, page: usize) -> Result<measure::snap::Geometry, String> {
        let e = self.editor.as_ref().ok_or("the document can't be read")?;
        measure::snap::geometry(&e.cos, page).map_err(|e| e.to_string())
    }

    /// [`Self::measurement_paths`] within `limits`.
    pub fn measurement_paths_within(&self, page: usize, limits: measure::snap::Limits) -> Result<measure::snap::Geometry, String> {
        let e = self.editor.as_ref().ok_or("the document can't be read")?;
        measure::snap::geometry_with_limits(&e.cos, page, limits).map_err(|e| e.to_string())
    }

    /// [`Self::measurement_paths`] as work to run away from the UI: a heavy drawing takes
    /// seconds to read (millions of segments). It works on a copy of the document as it is now.
    pub fn measurement_paths_job(&self, page: usize) -> impl FnOnce() -> Result<measure::snap::Geometry, String> + Send + 'static {
        let cos = self.editor.as_ref().map(|e| e.cos.clone());
        move || {
            let cos = cos.ok_or("the document can't be read")?;
            measure::snap::geometry(&cos, page).map_err(|e| e.to_string())
        }
    }

    /// Identifies an attachment across parent edits, without aliasing a shifted annotation
    /// index or an object number reused by a reloaded PDF.
    pub fn attachment_identity(&self, attachment: &Attachment) -> AttachmentIdentity {
        let direct = self.direct_annotation_keys(std::slice::from_ref(attachment));
        let key = Self::attachment_key(attachment, &direct);
        let mut registry = self.attachment_registry();
        self.attachment_token(registry.entries(self.attachment_base()), key)
    }

    /// Find a routed attachment in the current list.
    pub fn attachment_index(&self, identity: &AttachmentIdentity) -> Option<usize> {
        if identity.document != self.source_id {
            return None;
        }
        self.attachment_identities().position(|(_, candidate)| candidate.matches(identity))
    }

    pub(crate) fn attachment_identities(&self) -> impl Iterator<Item = (&AttachmentSource, AttachmentIdentity)> {
        let base = self.attachment_base();
        let direct = self.direct_annotation_keys(&self.info.attachments);
        let mut registry = self.attachment_registry();
        self.info.attachments.iter().map(move |attachment| {
            let key = Self::attachment_key(attachment, &direct);
            (&attachment.source, self.attachment_token(registry.entries(base), key))
        })
    }

    fn attachment_base(&self) -> &Arc<Vec<u8>> {
        self.editor.as_ref().map_or(&self.bytes, |editor| editor.cos.bytes())
    }

    fn attachment_token(&self, entries: &mut HashMap<AttachmentKey, Arc<()>>, key: AttachmentKey) -> AttachmentIdentity {
        let token = entries.entry(key).or_insert_with(|| Arc::new(())).clone();
        AttachmentIdentity { document: self.source_id, token }
    }

    /// Keep attachment identity across edits that retain the attachment, not across reuse of
    /// its number in a new branch. After undo the allocator can hand out the same number again.
    pub(crate) fn retain_attachment_identities_after_edit(&self, promoted: DirectAttachmentReferences) {
        let Some(editor) = &self.editor else { return };
        let Some((_, previous, ..)) = editor.undo.last() else { return };
        let base = self.attachment_base();
        let branched = !editor.redo.is_empty() && Arc::ptr_eq(previous.bytes(), base);
        if !branched && promoted.is_empty() {
            return;
        }
        let mut identities = self.attachment_registry();
        if branched {
            let entries = identities.entries(base);
            entries.retain(|key, _| {
                // Only the discarded future may have assigned this number. Keep tokens that
                // still belong to the retained history, including attachments deleted later.
                editor.undo.iter().rev().any(|(_, cos, ..)| {
                    Arc::ptr_eq(cos.bytes(), base)
                        && match *key {
                            AttachmentKey::Annotation((num, generation)) | AttachmentKey::Document { object: Some((num, generation)), .. } => {
                                cos.get(pdfcraft_cos::ObjRef::new(num, generation)).as_dict().is_some()
                            }
                            AttachmentKey::DirectAnnotation { owner, index } => owner.has_slot(cos, index),
                            AttachmentKey::Document { object: None, .. } | AttachmentKey::UnresolvedDirectAnnotation { .. } => true,
                        }
                })
            });
        }
        // Resolve promoted slots in the previous graph, before its pages could move or disappear.
        let direct = DirectAnnotationKeys::new(Some(previous), !promoted.is_empty(), self.generation);
        for (source, object) in promoted {
            let AttachmentSource::Annotation { page, index } = source else { continue };
            let identity = self.attachment_token(identities.entries(previous.bytes()), direct.key(page, index));
            identities.entries(base).insert(AttachmentKey::Annotation(object), identity.token);
        }
    }

    /// Revert restarts the object allocator on the same saved bytes and discards both
    /// history stacks. Keep exactly the tokens that still name a saved attachment.
    pub(crate) fn retain_reverted_attachment_identities(&self) {
        let mut registry = self.attachment_registry();
        let entries = registry.entries(self.attachment_base());
        if entries.is_empty() {
            return;
        }
        let direct = self.direct_annotation_keys(&self.info.attachments);
        let mut previous = std::mem::take(entries);
        for attachment in &self.info.attachments {
            let key = Self::attachment_key(attachment, &direct);
            if let Some(token) = previous.remove(&key) {
                entries.insert(key, token);
            }
        }
    }

    /// Keep only namespaces that current, saved or undo/redo states can still restore.
    /// Other jobs may retain old byte Arcs; they must not keep registry entries alive.
    fn attachment_registry(&self) -> MutexGuard<'_, AttachmentIdentities> {
        let mut identities = self.attachment_ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        identities.bases.retain(|base| {
            base.bytes.upgrade().is_some_and(|base| {
                self.editor.as_ref().map_or_else(
                    || Arc::ptr_eq(&base, &self.bytes),
                    |editor| {
                        Arc::ptr_eq(&base, editor.cos.bytes())
                            || Arc::ptr_eq(&base, &editor.saved)
                            || editor.undo.iter().chain(&editor.redo).any(|(_, cos, ..)| Arc::ptr_eq(&base, cos.bytes()))
                    },
                )
            })
        });
        identities
    }

    /// A save preserves attachment sources, even when it rewrites every object number.
    /// Seed the new base without overwriting the old namespace needed by undo/redo.
    pub(crate) fn rebase_attachment_identities(&self, previous: &HashMap<AttachmentSource, AttachmentIdentity>) {
        let direct = self.direct_annotation_keys(&self.info.attachments);
        let mut identities = self.attachment_registry();
        let entries = identities.entries(self.attachment_base());
        for attachment in &self.info.attachments {
            if let Some(identity) = previous.get(&attachment.source) {
                let key = Self::attachment_key(attachment, &direct);
                entries.insert(key, identity.token.clone());
            }
        }
    }

    fn direct_annotation_keys(&self, attachments: &[Attachment]) -> DirectAnnotationKeys<'_> {
        let needs_pages = attachments.iter().any(|a| a.object.is_none() && matches!(a.source, AttachmentSource::Annotation { .. }));
        DirectAnnotationKeys::new(self.editor.as_ref().map(|editor| &editor.cos), needs_pages, self.generation)
    }

    fn attachment_key(attachment: &Attachment, direct: &DirectAnnotationKeys<'_>) -> AttachmentKey {
        match (&attachment.source, attachment.object) {
            // The name-tree key also identifies a direct file specification across edits.
            (AttachmentSource::Document { key }, object) => AttachmentKey::Document { key: key.clone(), object },
            (AttachmentSource::Annotation { .. }, Some(object)) => AttachmentKey::Annotation(object),
            (AttachmentSource::Annotation { page, index }, None) => direct.key(*page, *index),
        }
    }

    /// A counter that changes with every edit (for caches of derived data).
    pub fn edit_generation(&self) -> u64 {
        self.generation
    }

    /// A counter that changes whenever the pages' content may have changed: an edit, undo, redo,
    /// revert, reload or signing. Unlike [`Self::edit_generation`], saving and display settings (hidden
    /// comments, reading colours) leave it alone, so results computed from the pages stay valid.
    pub fn content_generation(&self) -> u64 {
        self.content_generation
    }

    /// Identities of redaction edits present in the working state, restored by undo and redo.
    pub fn redaction_lineage(&self) -> Arc<Vec<u64>> {
        self.editor.as_ref().map_or_else(|| Arc::new(Vec::new()), |editor| editor.redaction_lineage.clone())
    }

    /// Identifies the current loaded incarnation of this document id.
    pub fn reload_generation(&self) -> u64 {
        self.reload_generation
    }

    /// The styles the document's text is set in, the largest first, for bookmarks from text
    /// styles (#1693).
    /// Empty when the document doesn't allow copying: the samples are its text.
    pub fn text_styles(&self) -> Vec<crate::text_style_bookmarks::TextStyleUse> {
        if !self.allows_copying() {
            return Vec::new();
        }
        self.editor.as_ref().map(|e| crate::text_style_bookmarks::styles(&e.cos)).unwrap_or_default()
    }

    /// Suggest outline (#6020): the bookmark tree proposed for the document, from its tagged
    /// headings or else from how its text looks. `None` when the document doesn't allow copying
    /// (the titles are its text) or can't be read for editing.
    pub fn suggest_outline(&self) -> Option<crate::suggest_outline::OutlineSuggestion> {
        if !self.allows_copying() {
            return None;
        }
        self.editor.as_ref().map(|e| crate::suggest_outline::suggest(&e.cos))
    }

    /// Edit a PDF ▸ Edit text: the lines of existing text on `page` (0-based).
    pub fn text_lines(&self, page: usize) -> Vec<pdfcraft_edit::TextLine> {
        self.editor.as_ref().and_then(|e| pdfcraft_edit::text_lines(&e.cos, page).ok()).unwrap_or_default()
    }

    /// Advances when an XFA script removes an instance and may reassign SOM paths.
    pub fn xfa_removal_epoch(&self) -> u64 {
        self.xfa_removal_epoch
    }

    pub(crate) fn record_xfa_removals(&mut self, removals: Vec<String>) {
        if removals.is_empty() {
            return;
        }
        self.xfa_removal_epoch = self.xfa_removal_epoch.wrapping_add(1);
        if self.xfa_recent_removals.len() == 8 {
            self.xfa_recent_removals.pop_front();
        }
        self.xfa_recent_removals.push_back(removals);
    }

    /// Follow the same instance through all removals since `epoch`; a removed instance has no successor.
    pub fn xfa_som_after_removals(&self, epoch: u64, som: &str) -> Option<String> {
        let recent = &self.xfa_recent_removals;
        let count = usize::try_from(self.xfa_removal_epoch.wrapping_sub(epoch)).ok()?;
        let start = recent.len().checked_sub(count)?;
        crate::xfa::som_after_removals(som, recent.iter().skip(start).flatten())
    }

    /// Generated XFA fields indexed by their current SOM paths. Instance removals can renumber the paths.
    pub fn xfa_field_objects(&self) -> std::collections::HashMap<String, (String, pdfcraft_cos::ObjRef)> {
        self.editor.as_ref().filter(|_| self.xfa.is_some()).map(|editor| pdfcraft_xfa::field_objects_by_som(&editor.cos)).unwrap_or_default()
    }

    /// The form's calculation order: its calculated fields in the order they calculate, what each
    /// formula reads, what is wrong with the order, and the order Fix order writes.
    pub fn calculation_order(&self) -> CalculationOrder {
        self.editor.as_ref().map(|e| pdfcraft_forms::calculation_order(&e.cos, &self.form)).unwrap_or_default()
    }

    /// Page properties ▸ Tab order: each page's tab order, in page order.
    pub fn tab_orders(&self) -> Vec<TabOrder> {
        self.editor.as_ref().map(|e| pdfcraft_forms::tab_orders(&e.cos)).unwrap_or_default()
    }

    /// Add alternate text: the figures, in document order.
    pub fn figures(&self) -> Vec<a11y::Figure> {
        self.editor.as_ref().map(|e| a11y::figures(&e.cos)).unwrap_or_default()
    }

    /// [`Self::figures`], and whether the structure tree was too large to read whole.
    pub fn figure_listing(&self) -> a11y::Listing<a11y::Figure> {
        self.editor.as_ref().map_or(a11y::Listing { items: Vec::new(), truncated: false }, |e| a11y::figure_listing(&e.cos))
    }

    /// Reachable indirect structure tags, in document order.
    pub fn tags(&self) -> Vec<a11y::TagInfo> {
        self.editor.as_ref().map(|e| a11y::tags(&e.cos)).unwrap_or_default()
    }

    /// [`Self::tags`], and whether the structure tree was too large to read whole.
    pub fn tag_listing(&self) -> a11y::Listing<a11y::TagInfo> {
        self.editor.as_ref().map_or(a11y::Listing { items: Vec::new(), truncated: false }, |e| a11y::tag_listing(&e.cos))
    }

    /// Marked-content items directly owned by one reachable indirect structure tag.
    pub fn tag_content(&self, object: pdfcraft_cos::ObjRef) -> Result<Vec<a11y::TagContentItem>, a11y::TagError> {
        self.editor.as_ref().map(|e| a11y::tag_content(&e.cos, object)).unwrap_or_else(|| Ok(Vec::new()))
    }

    /// What `Edit::MarkUntaggedArtifact` would do to `pages` (0-based; empty is every page),
    /// refused the same way the edit is: `ReadOnly` when the document can't be edited and
    /// `NotPermitted` when its permissions forbid the edit.
    pub fn untagged_artifacts(&self, pages: &[usize]) -> Result<a11y::UntaggedArtifacts, EditError> {
        let editor = self.editor.as_ref().ok_or_else(|| EditError::ReadOnly(self.read_only_reason.clone().unwrap_or_default()))?;
        if let Some(p) = editor.cos.permissions() {
            crate::edit::check_permission(&Edit::MarkUntaggedArtifact { pages: Vec::new() }, &p)?;
        }
        a11y::plan_untagged_artifacts(&editor.cos, pages).map_err(|e| EditError::Accessibility(e.to_string()))
    }

    /// The edit that fixes `rule`, for the rules with an automatic fix: the document language
    /// (`value` is the language), the title (`value` replaces it; else the current title or the
    /// file name) and the tab order.
    pub fn accessibility_fix(&self, rule: a11y::Rule, value: Option<&str>) -> Result<Edit, String> {
        let value = value.map(str::trim).filter(|v| !v.is_empty());
        match rule {
            a11y::Rule::PrimaryLanguage => {
                let mut v = self.initial_view();
                v.language = Some(value.ok_or("give the document language (for example en-US)")?.to_owned());
                Ok(Edit::SetInitialView(Box::new(v)))
            }
            a11y::Rule::Title => {
                let title = value
                    .map(str::to_owned)
                    .or_else(|| self.info_value("Title").filter(|t| !t.trim().is_empty()))
                    .unwrap_or_else(|| self.name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_owned());
                let mut v = self.initial_view();
                v.display_title = true;
                Ok(Edit::Batch {
                    label: "Set document title".into(),
                    edits: vec![Edit::SetInfo { key: "Title".into(), value: title }, Edit::SetInitialView(Box::new(v))],
                })
            }
            a11y::Rule::TabOrder => Ok(Edit::SetTabOrder { pages: (0..self.info.pages.len()).collect(), order: TabOrder::Structure }),
            other => Err(format!("\"{}\" has no automatic fix", other.name())),
        }
    }

    pub fn initial_view(&self) -> InitialView {
        self.editor.as_ref().map(|e| pdfcraft_organize::initial_view(&e.cos)).unwrap_or_default()
    }

    /// Refuses when the pages shown are not the pages the editor's page-tree walk finds
    /// (`pdfcraft_model::pages`): a damaged page tree that the viewer reads one way and the
    /// object model another. A page edit, Extract or Split names pages as they are shown and acts
    /// on the tree the editor walks, so it would rotate, delete or copy another page than the one
    /// picked, or save a document with pages missing. Nothing is changed.
    pub(crate) fn check_page_tree(&self) -> Result<(), EditError> {
        let Some(editor) = self.editor.as_ref() else { return Ok(()) };
        let shown = self.info.pages.len();
        let walked = pdfcraft_model::pages(&editor.cos).len();
        if shown == walked {
            return Ok(());
        }
        Err(EditError::Invalid(format!(
            "this document's page tree is damaged: it shows {shown} page(s), but its page tree leads to {walked}, so this change could act on another page than the one picked or leave pages out (nothing was changed)"
        )))
    }

    /// Signed: at least one signature field holds a signature.
    pub fn is_signed(&self) -> bool {
        self.signatures.iter().any(|s| s.signed)
    }

    /// Whether comments are hidden (Comments ▸ Hide all comments).
    pub fn comments_hidden(&self) -> bool {
        self.config.hide_comments
    }

    /// Whether `Edit::DeleteAnnotation` would delete the annotation at `(page, index)`: the
    /// engine's own check (it, and every reply that would go with it, unlocked), for a Delete
    /// command to ask before it is offered.
    pub fn annotation_deletable(&self, page: usize, index: usize) -> bool {
        self.editor.as_ref().is_some_and(|e| pdfcraft_annot::deletable(&e.cos, page, index).is_ok())
    }

    pub fn can_undo(&self) -> Option<&str> {
        self.undo_label().map(Label::as_str)
    }

    /// What Redo would redo, in English, when there is something to redo.
    pub fn can_redo(&self) -> Option<&str> {
        self.redo_label().map(Label::as_str)
    }

    /// How many steps Undo can take back: a step still at this depth is still the last one.
    pub fn undo_depth(&self) -> usize {
        self.editor.as_ref().map_or(0, |e| e.undo.len())
    }

    /// Which step Undo would take back (see [`crate::HistoryStep`]).
    pub fn undo_step(&self) -> Option<crate::HistoryStep> {
        self.editor.as_ref().and_then(|e| e.undo.last()).map(|s| s.5)
    }

    /// Whether `step` is still in this document's history, to undo or to redo.
    pub fn holds_step(&self, step: crate::HistoryStep) -> bool {
        self.editor.as_ref().is_some_and(|e| e.undo.iter().chain(&e.redo).any(|s| s.5 == step))
    }

    /// What Undo would undo, in parts, for an interface that says it in another language.
    pub fn undo_label(&self) -> Option<&Label> {
        self.editor.as_ref().and_then(|e| e.undo.last()).map(|(l, ..)| l)
    }

    /// What Redo would redo, in parts.
    pub fn redo_label(&self) -> Option<&Label> {
        self.editor.as_ref().and_then(|e| e.redo.last()).map(|(l, ..)| l)
    }

    pub fn editable(&self) -> bool {
        self.editor.is_some()
    }

    /// What the opening password allows; `None` when the document is not encrypted.
    pub fn permissions(&self) -> Option<pdfcraft_cos::Permissions> {
        self.editor.as_ref().and_then(|e| e.cos.permissions())
    }

    /// The renderer opened an encrypted file that the editing parser did not, so its permission
    /// bits are unknown. Unknown is not unrestricted: printing and copying are refused.
    fn permissions_unknown(&self) -> bool {
        self.editor.is_none() && self.info.encrypted
    }

    /// Printing is allowed (Table 22, bit 3).
    pub fn allows_printing(&self) -> bool {
        !self.permissions_unknown() && self.permissions().is_none_or(|p| p.print())
    }

    /// Copying or otherwise extracting text and images is allowed (Table 22, bit 5): copying
    /// selected text, snapshots, Save Image As, exporting. Assistive technology may read the
    /// content regardless (§7.6.4.2), so reading aloud and accessibility tools don't ask.
    pub fn allows_copying(&self) -> bool {
        !self.permissions_unknown() && self.permissions().is_none_or(|p| p.copy())
    }

    /// [`Self::allows_copying`], as the error to report when it isn't.
    pub fn check_copying(&self) -> Result<(), EditError> {
        if self.allows_copying() { Ok(()) } else { Err(EditError::NotPermitted("copying text and images")) }
    }

    /// Page changes (insert, delete, rotate, move) are allowed.
    pub fn allows_assembly(&self) -> bool {
        self.editable() && self.permissions().is_none_or(|p| p.assemble())
    }

    /// Pages may be taken out into new files (Extract, Split): the page changes above and copying,
    /// since the new files don't keep the document's protection (#5081).
    pub fn allows_page_extraction(&self) -> bool {
        self.editable() && self.permissions().is_none_or(|p| p.extract_pages())
    }

    /// Redaction marks waiting to be applied.
    pub fn redaction_marks(&self) -> usize {
        self.info.annotations.iter().filter(|a| a.subtype == "Redact").count()
    }

    /// Page marks present (headers and footers, watermarks, backgrounds), for Update/Remove.
    pub fn marks(&self) -> &[MarkKind] {
        &self
            .marker_scan
            .get_or_init(|| {
                self.editor
                    .as_ref()
                    .map(|e| {
                        #[cfg(test)]
                        record_marker_scan();
                        pdfcraft_edit::scan_markers(&e.cos)
                    })
                    .unwrap_or_default()
            })
            .marks
    }

    /// The headers and footers Update can tell apart (`pdfcraft_edit::header_footers`).
    pub fn header_footers(&self) -> Vec<pdfcraft_edit::HeaderFooterMark> {
        self.editor.as_ref().map(|e| pdfcraft_edit::header_footers(&e.cos)).unwrap_or_default()
    }

    /// The header and footer added last to page `page` (`pdfcraft_edit::newest_header_footer`).
    pub fn newest_header_footer(&self, page: usize) -> Option<Option<pdfcraft_edit::HeaderFooter>> {
        self.editor.as_ref().and_then(|e| pdfcraft_edit::newest_header_footer(&e.cos, page))
    }

    /// Pages whose header and footer records no settings (`pdfcraft_edit::unrecorded_header_footer_pages`).
    pub fn unrecorded_header_footer_pages(&self) -> Vec<usize> {
        self.editor.as_ref().map(|e| pdfcraft_edit::unrecorded_header_footer_pages(&e.cos)).unwrap_or_default()
    }

    /// Text and images added with Edit a PDF ▸ Add content (still editable).
    pub fn added(&self) -> &[pdfcraft_edit::Added] {
        &self
            .marker_scan
            .get_or_init(|| {
                self.editor
                    .as_ref()
                    .map(|e| {
                        #[cfg(test)]
                        record_marker_scan();
                        pdfcraft_edit::scan_markers(&e.cos)
                    })
                    .unwrap_or_default()
            })
            .added
    }

    /// Link annotations, for Edit a PDF ▸ Link.
    pub fn links(&self) -> &[pdfcraft_annot::links::LinkItem] {
        self.links.get_or_init(|| {
            self.editor
                .as_ref()
                .map(|e| {
                    #[cfg(test)]
                    record_link_scan();
                    pdfcraft_annot::links::list(&e.cos)
                })
                .unwrap_or_default()
        })
    }

    /// Changes to content and document information are allowed.
    pub fn allows_modification(&self) -> bool {
        self.editable() && self.permissions().is_none_or(|p| p.modify())
    }

    /// How widget `widget` of text field `name` lays its value out, for asking whether a typed
    /// value fits it ([`form_appearance::TextBox::fits`]): a field that doesn't scroll takes no
    /// more than fits. `None` without such a field or widget, or when the document can't be
    /// edited.
    pub fn field_text_box(&self, name: &str, widget: usize) -> Option<form_appearance::TextBox> {
        let cos = &self.editor.as_ref()?.cos;
        let f = self.form.iter().find(|f| f.name == name)?;
        let w = f.widgets.get(widget)?;
        Some(form_appearance::text_box(cos, f, w))
    }

    /// Filling in form fields is allowed (Table 22, bits 6 and 9).
    pub fn allows_form_filling(&self) -> bool {
        self.editable() && self.permissions().is_none_or(|p| p.fill_forms())
    }

    /// Adding and changing comments is allowed (Table 22, bit 6).
    pub fn allows_annotation(&self) -> bool {
        self.editable() && self.permissions().is_none_or(|p| p.annotate())
    }

    /// The document's security may be changed (Protect, Remove security): it is editable and,
    /// if encrypted, was opened with the owner password.
    pub fn allows_security_change(&self) -> bool {
        self.editable() && self.permissions().is_none_or(|p| unrestricted(&p))
    }

    /// A password restricts the document and it wasn't opened with the owner password: entering
    /// that password ([`Session::unlock`](crate::Session::unlock)) lifts the restrictions.
    pub fn can_unlock(&self) -> bool {
        self.editable() && self.permissions().is_some_and(|p| !unrestricted(&p))
    }

    /// A summary of the document's security for Document Properties ▸ Security, including
    /// protection applied in this session (written by the next save).
    pub fn security_summary(&self) -> Option<SecuritySummary> {
        let editor = self.editor.as_ref()?;
        let h = editor.cos.output_handler()?;
        let d = h.dict();
        let stream = d.crypt_filters.iter().find(|(name, _)| *name == d.stm_f).map(|(_, m)| *m);
        let method = match (d.v, stream) {
            (1..=3, _) if d.length_bits <= 40 => "RC4, 40-bit",
            (1..=3, _) | (_, Some(pdfcraft_cos::CryptMethod::Rc4)) => "RC4, 128-bit",
            (_, Some(pdfcraft_cos::CryptMethod::Aes128)) => "AES, 128-bit",
            (_, Some(pdfcraft_cos::CryptMethod::Aes256)) => "AES, 256-bit",
            _ => "Attachments only",
        };
        let pending = editor.cos.encryption_changed();
        let permissions = if pending { pdfcraft_cos::Permissions { owner: false, ..h.permissions() } } else { h.permissions() };
        Some(SecuritySummary { method: method.into(), owner: h.auth() == pdfcraft_cos::Auth::Owner && !pending, permissions, pending })
    }

    /// Comment properties of the comment at `(page, index)` (Comment Properties dialog).
    pub fn comment_props(&self, page: usize, index: usize) -> Option<pdfcraft_annot::Props> {
        self.editor.as_ref().and_then(|e| pdfcraft_annot::props(&e.cos, page, index))
    }

    /// A form field's Appearance-tab look (borders, colours, font).
    pub fn field_look(&self, name: &str) -> Option<pdfcraft_forms::Look> {
        let e = self.editor.as_ref()?;
        let f = self.form.iter().find(|f| f.name == name)?;
        Some(pdfcraft_forms::look(&e.cos, f))
    }

    /// A check box's or radio button's mark (Field Properties ▸ Options), `None` for other fields.
    pub fn field_check_style(&self, name: &str) -> Option<CheckStyle> {
        let e = self.editor.as_ref()?;
        let f = self.form.iter().find(|f| f.name == name)?;
        matches!(f.kind, FormFieldKind::CheckBox | FormFieldKind::Radio).then(|| pdfcraft_forms::check_style(&e.cos, f))
    }

    /// Whether text field `name`'s value is cut off by its box at the field's font size (#4018):
    /// the page (0-based) of the first widget that cuts it, and how.
    pub fn field_overflow(&self, name: &str) -> Option<(Option<usize>, pdfcraft_forms::appearance::Overflow)> {
        let e = self.editor.as_ref()?;
        let f = self.form.iter().find(|f| f.name == name)?;
        f.widgets.iter().find_map(|w| pdfcraft_forms::appearance::value_overflow(&e.cos, f, w).map(|o| (w.page, o)))
    }

    /// Remove Hidden Information: what each category would remove.
    pub fn hidden_info(&self) -> Vec<(Hidden, usize)> {
        self.editor.as_ref().map(|e| pdfcraft_redact::sanitize::scan(&e.cos)).unwrap_or_default()
    }

    /// [`Self::hidden_info`] for the categories in `which` alone, without the reading the others
    /// need (see [`pdfcraft_redact::sanitize::scan_only`]).
    pub fn hidden_info_of(&self, which: &[Hidden]) -> Vec<(Hidden, usize)> {
        self.editor.as_ref().map(|e| pdfcraft_redact::sanitize::scan_only(&e.cos, which)).unwrap_or_default()
    }

    /// Verification: faux redactions (opaque covers over extractable text) and redaction
    /// marks that were never applied. Fails closed: any read error is returned, never an
    /// empty list.
    pub fn audit_redactions(&self) -> Result<Vec<pdfcraft_audit::AuditFinding>, String> {
        let editor = self.editor.as_ref().ok_or("the document can't be read")?;
        pdfcraft_audit::audit_redactions(&editor.cos).map_err(|e| e.to_string())
    }

    /// Every page's media, crop, bleed, trim and art boxes (user space), for Set Page Boxes.
    pub fn page_boxes(&self) -> Vec<[[f64; 4]; 5]> {
        self.editor.as_ref().and_then(|e| pdfcraft_organize::page_boxes(&e.cos).ok()).unwrap_or_default()
    }

    /// The crop, bleed, trim and art boxes on `pages` (0-based) that their page's media box does not
    /// contain (see [`pdfcraft_organize::boxes_outside_media`]). An error when the pages can't be read,
    /// never an empty list.
    pub fn boxes_outside_media(&self, pages: &[usize]) -> Result<Vec<pdfcraft_organize::BoxOutside>, String> {
        let editor = self.editor.as_ref().ok_or("the document can't be read")?;
        pdfcraft_organize::boxes_outside_media(&editor.cos, pages).map_err(|e| e.to_string())
    }

    /// The page-defined bleed, trim and art boxes in user space, without fallback boxes.
    pub fn defined_page_boxes(&self) -> Vec<[Option<[f64; 4]>; 3]> {
        self.editor.as_ref().and_then(|e| pdfcraft_organize::defined_page_boxes(&e.cos).ok()).unwrap_or_default()
    }

    /// Every page's `/UserUnit`: points per user-space unit, read as Acrobat reads it (1 when absent or invalid).
    pub fn page_user_units(&self) -> Vec<f64> {
        self.editor.as_ref().map(|e| pdfcraft_model::pages(&e.cos).iter().map(|p| p.user_unit(&e.cos)).collect()).unwrap_or_default()
    }

    /// Page `page`'s `/UserUnit` (see [`Self::page_user_units`]); 1 when there is no such page.
    pub fn page_user_unit(&self, page: usize) -> f64 {
        let Some(e) = self.editor.as_ref() else { return 1.0 };
        pdfcraft_model::page_at(&e.cos, page).map_or(1.0, |p| p.user_unit(&e.cos))
    }

    /// Current value of a document-information entry (Title, Author, …).
    pub fn info_value(&self, key: &str) -> Option<String> {
        self.editor.as_ref().and_then(|e| pdfcraft_organize::info(&e.cos, key))
    }

    /// Whether the document information has an entry `key`, of any type, listed or not.
    pub fn has_info(&self, key: &str) -> bool {
        self.editor.as_ref().is_some_and(|e| pdfcraft_organize::has_info(&e.cos, key))
    }

    /// The custom document properties as they are now (name, text), Document Properties ▸ Custom.
    pub fn custom_info(&self) -> Vec<(String, String)> {
        self.editor.as_ref().map(|e| pdfcraft_organize::custom_info(&e.cos)).unwrap_or_default()
    }

    /// The page templates as they are now: the hidden ones, then the named visible pages (#1429).
    pub fn templates(&self) -> Vec<pdfcraft_organize::Template> {
        self.editor.as_ref().map(|e| pdfcraft_organize::templates(&e.cos)).unwrap_or_default()
    }

    /// The name shown on the tab and window: the document title when the document asks for it
    /// (Initial View ▸ Show: Document Title) and has a real one, else the file name.
    pub fn display_name(&self) -> String {
        self.editor
            .as_ref()
            .filter(|e| pdfcraft_organize::displays_doc_title(&e.cos))
            .and_then(|e| pdfcraft_organize::info(&e.cos, "Title"))
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty() && !is_placeholder_title(t))
            .unwrap_or_else(|| self.name.clone())
    }

    /// Where each saved revision of the file ends (oldest first; `bytes[..end]` is that
    /// revision). Unsaved edits aren't a revision yet.
    pub fn revision_ends(&self) -> Vec<usize> {
        self.editor.as_ref().map(|e| e.cos.revision_ends()).unwrap_or_default()
    }

    /// The file as last opened or saved, without unsaved edits: what an incremental save appends
    /// to. This stays that file when undo has restored an older snapshot.
    pub fn saved_bytes(&self) -> Arc<Vec<u8>> {
        self.editor.as_ref().map_or_else(|| self.bytes.clone(), |e| e.saved.clone())
    }

    /// The file where the document belongs as it is on disk: as opened, then as last saved.
    /// Unlike [`Self::saved_bytes`], it never holds a revision that opening appended in memory
    /// (an XFA form's layout, a page tree recovered by scanning), so a save that keeps it as
    /// its first bytes is the one that is incremental.
    pub fn file_bytes(&self) -> Arc<Vec<u8>> {
        self.editor.as_ref().map_or_else(|| self.bytes.clone(), |e| e.file.clone())
    }

    /// Notes about damage repaired while opening (Document Properties ▸ Advanced, notices).
    pub fn repair_log(&self) -> Vec<String> {
        self.editor.as_ref().map(|e| e.cos.repair_log().to_vec()).unwrap_or_default()
    }

    /// Whether the repair log records something read other than the file says
    /// ([`pdfcraft_cos::Document::structure_repaired`]): every note but the one that `/Perms`
    /// disagrees with `/EncryptMetadata`, which changes nothing read.
    pub fn structure_repaired(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.cos.structure_repaired())
    }

    /// Objects of the file that could not be read and read as null, one line each (see
    /// [`pdfcraft_cos::Document::unreadable_objects`]): only those read so far.
    pub fn unreadable_objects(&self) -> Vec<String> {
        self.editor.as_ref().map(|e| e.cos.unreadable_objects()).unwrap_or_default()
    }
}

/// A title that names no document: what a web browser writes when it saves a blank page or a
/// pop-up as PDF (`about:blank`), another browser-internal address, or a bare "Untitled". Such a
/// title says less than the file name, so the file name is shown instead. An address is one
/// word: "About: our company" is a real title.
pub(crate) fn is_placeholder_title(title: &str) -> bool {
    let t = title.trim().to_lowercase();
    let address = !t.contains(char::is_whitespace) && ["about:", "blob:", "data:"].iter().any(|p| t.starts_with(p));
    address || t == "untitled"
}

/// What is displayed: the working file plus, in memory only and never saved, the appearances
/// PdfCraft draws for comments that have none ([`pdfcraft_annot::with_missing_appearances`]) and
/// for form fields the file leaves to the viewer (#3470), and the signature states drawn into
/// named-layer signature appearances ([`pdfcraft_sign::show_status_layers`]). The working file is
/// unchanged, and so is everything that reads it (saving, signatures, …). Image and text exports
/// and Print as Image read these bytes, so they show the page as displayed; validation badges
/// belong to the viewer and never enter them.
///
/// `signatures` is input and output: each one whose state gets drawn comes back marked
/// (`verdict_shown`). A mark describes the bytes returned, so every mark is cleared first and a
/// copy that cannot be written takes its marks with it.
pub(crate) fn display_bytes(
    editor: Option<&mut Editor>,
    bytes: &Arc<Vec<u8>>,
    signatures: &mut [SignatureInfo],
    captions: &StatusCaptions,
) -> Arc<Vec<u8>> {
    for sig in signatures.iter_mut() {
        sig.verdict_shown = false;
    }
    let Some(e) = editor else { return bytes.clone() };
    let comments = pdfcraft_annot::with_missing_appearances_cached(&e.cos, &mut e.appearances);
    let fields = pdfcraft_forms::with_field_appearances_cached(comments.as_ref().unwrap_or(&e.cos), &mut e.field_appearances);
    if let Some(mut display) = fields.or(comments) {
        // Written whether or not a signature changed: the copy exists for the comments and fields.
        let _ = pdfcraft_sign::show_status_layers(&mut display, signatures, captions);
        return write_display_copy(e, bytes, &display, signatures);
    }
    // No comment or field needed an appearance, so there is no copy yet: build one only when a
    // signature's state would change it.
    if !pdfcraft_sign::has_status_layers(&e.cos, signatures) {
        return bytes.clone();
    }
    let mut display = e.cos.clone();
    if !pdfcraft_sign::show_status_layers(&mut display, signatures, captions) {
        return bytes.clone();
    }
    write_display_copy(e, bytes, &display, signatures)
}

/// Write the display copy, or keep the working file when it cannot be written. The page then
/// shows the file's own artwork, so the marks are cleared. Losing the copy is a repair, so it is
/// logged, once however many refreshes lose it again.
pub(crate) fn write_display_copy(
    e: &mut Editor,
    bytes: &Arc<Vec<u8>>,
    display: &pdfcraft_cos::Document,
    signatures: &mut [SignatureInfo],
) -> Arc<Vec<u8>> {
    match write_incremental(display, &SaveOptions::default()) {
        Ok(written) => Arc::new(written),
        Err(err) => {
            for sig in signatures.iter_mut() {
                sig.verdict_shown = false;
            }
            let line = format!("the display copy could not be written, so pages show the file as stored ({err})");
            if !e.cos.repair_log().contains(&line) {
                e.cos.note_repair(line);
            }
            bytes.clone()
        }
    }
}

/// `doc` as the reader shows it: comments without an appearance stream drawn
/// (`pdfcraft_annot::with_missing_appearances`) and form fields drawn from their values where the
/// file leaves that to the viewer. `None` when `doc` needs neither. The vector print draws from
/// this copy too, so what prints is what the page shows (#371, #3475 draw them for display only).
pub(crate) fn as_displayed(doc: &pdfcraft_cos::Document) -> Option<pdfcraft_cos::Document> {
    with_field_appearances(pdfcraft_annot::with_missing_appearances(doc), doc)
}

/// Carry the marks across a revalidation that leaves the display copy alone, when it may: only
/// when every verdict is the one the copy was drawn with. Returns whether it did; otherwise the
/// copy has to be drawn again.
pub(crate) fn carry_verdict_marks(previous: &[SignatureInfo], next: &mut [SignatureInfo]) -> bool {
    let unchanged = previous.len() == next.len()
        && previous.iter().zip(next.iter()).all(|(p, n)| p.field == n.field && p.revision == n.revision && p.status == n.status);
    if unchanged {
        for (p, n) in previous.iter().zip(next.iter_mut()) {
            n.verdict_shown = p.verdict_shown;
        }
    }
    unchanged
}

/// `comments` (the display copy with comment appearances, if it needed any; else the document
/// itself) with its form fields drawn from their values where the file leaves that to the viewer.
fn with_field_appearances(comments: Option<pdfcraft_cos::Document>, doc: &pdfcraft_cos::Document) -> Option<pdfcraft_cos::Document> {
    pdfcraft_forms::with_field_appearances(comments.as_ref().unwrap_or(doc)).or(comments)
}

/// The reader shows the same pages in `a` and `b`: count, displayed size and rotation.
pub(crate) fn same_pages(a: &[pdfcraft_render::PageInfo], b: &[pdfcraft_render::PageInfo]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| (x.width - y.width).abs() < 0.01 && (x.height - y.height).abs() < 0.01 && x.rotation == y.rotation)
}

/// Each document-information field of `info` with its value in `cos` (`/Info`, else XMP), read
/// the way the full inspection reads them: NULs and spaces trimmed, empty is none.
pub(crate) fn info_fields<'a>(info: &'a mut DocInfo, cos: &pdfcraft_cos::Document) -> [(&'a mut Option<String>, Option<String>); 6] {
    let read = |key| pdfcraft_organize::info(cos, key).map(|v| v.trim_matches('\0').trim().to_string()).filter(|v| !v.is_empty());
    [
        (&mut info.title, read("Title")),
        (&mut info.author, read("Author")),
        (&mut info.subject, read("Subject")),
        (&mut info.keywords, read("Keywords")),
        (&mut info.creator, read("Creator")),
        (&mut info.producer, read("Producer")),
    ]
}

/// The copy PDFCraft displays when opening `bytes` with no trusted certificates and English
/// captions ([`display_bytes`]): appearances drawn, in memory only, for comments that have none
/// and form fields the file leaves to the viewer, and the state of each named-layer signature.
/// Render paths outside the app, such as the CLI, use this so their page images agree with the app
/// and independent viewers. It never changes the source document: a file with nothing to draw, an
/// unparseable file, a write failure or a parser panic gives back the original bytes.
pub fn display_bytes_for(bytes: Arc<Vec<u8>>, password: Option<&str>) -> Arc<Vec<u8>> {
    crate::doc_state::guard_logged("drawing the display copy", || {
        let cos = pdfcraft_cos::Document::open_with_password(bytes.clone(), password).ok()?;
        let mut signatures = signatures_of(&cos, &bytes, &TrustStore::default(), &pdfcraft_sign::DigestCache::default());
        let layered = pdfcraft_sign::has_status_layers(&cos, &signatures);
        let (mut display, added) = match as_displayed(&cos) {
            Some(display) => (display, true),
            None if layered => (cos, false),
            None => return None,
        };
        // As in the app, a layer recognised but not drawn after all makes no copy.
        let drawn = layered && pdfcraft_sign::show_status_layers(&mut display, &mut signatures, &StatusCaptions::default());
        if !(added || drawn) {
            return None;
        }
        write_incremental(&display, &SaveOptions::default()).ok().map(Arc::new)
    })
    .flatten()
    .unwrap_or(bytes)
}

/// The password to give the renderer (`inspect`, `PageRenderer`) for `bytes` opened with
/// `password`. The renderer authenticates only the user password of R2–R4 files, so for their
/// owner password this is the user password that owner authentication recovers; otherwise it is
/// `password` itself. Render paths outside a [`Session`](crate::Session), such as the CLI, use this so the owner
/// password works there as it does in `doc_open`. A file that doesn't open with `password` keeps
/// it, so the renderer reports the same error it always did.
pub fn render_password_for(bytes: Arc<Vec<u8>>, password: Option<&str>) -> Option<String> {
    let password = password?;
    let recovered = crate::doc_state::guard_logged("recovering the render password", || {
        pdfcraft_cos::Document::open_with_password(bytes, Some(password)).ok().and_then(|d| recovered_render_password(&d))
    })
    .flatten();
    Some(recovered.unwrap_or_else(|| password.to_owned()))
}

/// The user password owner authentication recovered from an R2–R4 `cos`, as the renderer takes it.
pub(crate) fn recovered_render_password(cos: &pdfcraft_cos::Document) -> Option<String> {
    cos.security().and_then(|s| s.recovered_user_password()).map(|user| renderer_password(&user))
}

/// Fails when the renderer still draws text, or anything else, under an applied redaction mark.
///
/// Redaction decides what lies under a mark from the positions its own interpreter computes, and
/// its verify pass reuses them. Where they differ from the renderer's (a standard font without
/// /Widths, whose advances the interpreter approximates; a CMap
/// that it reads differently), a mark drawn over the text as displayed lies over glyphs the
/// interpreter believes are elsewhere: they stay in the file and nothing notices. The renderer is
/// what the user saw when placing the marks, so it is asked. `after` is written as a save would
/// write it, without the marks' own `overlays` (the box and its label are drawn on purpose), its
/// text is extracted, and a glyph still mostly inside a mark fails the edit: the caller keeps
/// the document as it was.
///
/// The text layer places a glyph by its box, as redaction does, but its paint can lie elsewhere
/// (a Type 3 glyph procedure drawing away from its box, an outline stroked wide). So each marked
/// page is also drawn on a transparent page, and the inner part of every mark ([`mark_interior`])
/// must stay empty. The images the apply made from partly covered ones (the object numbers
/// `before`, the document it ran on, doesn't have) still paint their cleared pixels: they are
/// drawn as nothing here.
pub(crate) fn shown_under_redactions(
    before: &pdfcraft_cos::Document,
    after: &pdfcraft_cos::Document,
    marks: &[(pdfcraft_cos::ObjRef, pdfcraft_redact::Mark)],
    overlays: &[pdfcraft_cos::ObjRef],
    password: Option<&str>,
) -> Result<(), EditError> {
    use pdfcraft_cos::Object;
    use pdfcraft_redact::RedactError;
    let mut shown = after.clone();
    let model = pdfcraft_model::pages(&shown);
    // A batch can move pages after the marks were collected: a mark is found by the page object it
    // was placed on, not by the index that page had when it was drawn. A page the batch deleted
    // takes its marks with it, so they are not checked against whatever page now holds the index.
    // One index, built once: each mark is resolved against it instead of scanning every page,
    // and the marks are grouped by resolved page in the same pass.
    let mut index: std::collections::HashMap<pdfcraft_cos::ObjRef, usize> = std::collections::HashMap::new();
    for (i, p) in model.iter().enumerate() {
        index.entry(p.obj).or_insert(i);
    }
    let mut marked: Vec<usize> = Vec::new();
    let mut rects_of: std::collections::HashMap<usize, Vec<[f64; 4]>> = std::collections::HashMap::new();
    for (obj, m) in marks {
        let Some(&pi) = index.get(obj) else { continue };
        if !rects_of.contains_key(&pi) {
            marked.push(pi);
        }
        rects_of.entry(pi).or_default().extend(m.rects.iter().map(|r| [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])]));
    }
    marked.sort_unstable();
    if marked.is_empty() {
        return Ok(());
    }
    for &pi in &marked {
        let Some(page) = model.get(pi) else { continue };
        let Some(Object::Array(list)) = page.dict.get(b"Contents").map(|c| (*shown.resolve(c)).clone()) else { continue };
        let kept: Vec<Object> = list.into_iter().filter(|o| !o.as_ref().is_some_and(|r| overlays.contains(&r))).collect();
        shown.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(kept))).map_err(|e| EditError::Write(e.to_string()))?;
    }
    let old: std::collections::HashSet<u32> = before.object_numbers().into_iter().collect();
    for num in after.object_numbers().into_iter().filter(|n| !old.contains(n)) {
        let r = pdfcraft_cos::ObjRef::new(num, 0);
        let image = match &*after.get(r) {
            Object::Stream(s) => s.dict.get(b"Subtype").is_some_and(|t| after.resolve(t).as_name() == Some(b"Image".as_slice())),
            _ => false,
        };
        if image {
            shown.set(r, Object::Stream(blank_image()));
        }
    }
    let bytes = Arc::new(write_incremental(&shown, &SaveOptions::default()).map_err(|e| EditError::Write(e.to_string()))?);
    // Page geometry comes from the document as it is now written: a page moved earlier in the batch
    // brings its own size and rotation with it.
    let pages = pdfcraft_render::inspect(bytes.clone(), password).map_err(|e| EditError::Write(e.to_string()))?.pages;
    // The model counts one entry per `/Kids` entry; the renderer one per page it draws. If they
    // disagree, a mark's index could land on another page's text, and the check cannot confirm
    // the redaction.
    if pages.len() != model.len() {
        return Err(RedactError::AmbiguousPages.into());
    }
    let config = RenderConfig { password: password.map(Arc::from), ..Default::default() };
    let mut renderer = pdfcraft_render::PageRenderer::new(bytes.clone(), config);
    let mut residue = 0;
    for &pi in &marked {
        let request = pdfcraft_render::RenderRequest { page: pi, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() };
        // A page that cannot be read back cannot be confirmed clean.
        let (Some(info), Some(text)) = (pages.get(pi), renderer.render(request).text) else { return Err(RedactError::Unreadable(pi + 1).into()) };
        let rects = rects_of.get(&pi).cloned().unwrap_or_default();
        for glyph in text.glyphs.iter().filter(|g| !g.text.trim().is_empty()) {
            let [x0, y0, x1, y1] = info.view_rect_to_user(glyph.rect).map(f64::from);
            let area = (x1 - x0) * (y1 - y0);
            if area.is_nan() || area <= 0.0 {
                continue;
            }
            // Redaction itself takes any glyph a fifth under a mark; one that is half under it
            // and still drawn was not where redaction thought it was.
            let under = |r: &[f64; 4]| (x1.min(r[2]) - x0.max(r[0])).max(0.0) * (y1.min(r[3]) - y0.max(r[1])).max(0.0) >= 0.5 * area;
            if rects.iter().any(under) {
                residue += 1;
            }
        }
    }
    if residue > 0 {
        return Err(RedactError::Residue(residue).into());
    }
    let config = RenderConfig { password: password.map(Arc::from), transparent: true, ..Default::default() };
    let mut renderer = pdfcraft_render::PageRenderer::new(bytes, config);
    // A drawing that left content out at the renderer's limits can't show the page clean.
    let unclear = |d: &pdfcraft_render::RenderedPage| {
        d.error.is_some() || d.width == 0 || d.height == 0 || d.warnings.contains(&pdfcraft_render::RenderWarning::ContentTruncated)
    };
    for &pi in &marked {
        let inner: Vec<[f64; 4]> = rects_of.get(&pi).into_iter().flatten().filter_map(|r| mark_interior(*r)).collect();
        let (Some(info), false) = (pages.get(pi), inner.is_empty()) else { continue };
        // Two pixels a point, the longer side at most 4096 pixels.
        let scale = 2.0_f32.min(4096.0 / info.width.max(info.height).max(1.0));
        let drawn = renderer.render(pdfcraft_render::RenderRequest { page: pi, scale, ..Default::default() });
        if unclear(&drawn) {
            return Err(RedactError::Unreadable(pi + 1).into());
        }
        // Marks that share their pixels are looked at once.
        let mut looked: std::collections::HashMap<[usize; 4], bool> = std::collections::HashMap::new();
        for r in inner {
            let (a, b) = (info.user_to_view(r[0] as f32, r[1] as f32), info.user_to_view(r[2] as f32, r[3] as f32));
            // Only the page as shown is drawn: the part of a mark past its edge (a mark hanging over
            // it, a page cropped after marking) shows nothing, and a mark wholly past it is skipped.
            let lo = [a[0].min(b[0]).max(0.0), a[1].min(b[1]).max(0.0)];
            let hi = [a[0].max(b[0]).min(info.width), a[1].max(b[1]).min(info.height)];
            if !(lo[0] < hi[0] && lo[1] < hi[1]) {
                continue;
            }
            let found = match whole_pixels(&drawn, scale, [0, 0], lo, hi) {
                Some(px) => *looked.entry(px).or_insert_with(|| painted(&drawn, px)),
                // No whole pixel of the page's drawing is inside it (a narrow mark, a large page):
                // it is drawn on its own, finer, at most 4000 pixels long.
                None => {
                    let (dx, dy) = (hi[0] - lo[0], hi[1] - lo[1]);
                    let fine = (4.0 / dx.min(dy)).clamp(2.0, 400.0).min(4000.0 / dx.max(dy));
                    // The renderer draws a tile at 0.01 pixel a point or more: one asked for finer (a
                    // part over 400,000 points long) would be drawn at another scale than it is read at.
                    if fine < 0.01 {
                        return Err(RedactError::Unreadable(pi + 1).into());
                    }
                    let corner = |v: f32| (v * fine).floor() as u32;
                    let length = |v: f32| ((v * fine).ceil() as u32).saturating_add(2);
                    let tile = pdfcraft_render::Tile { x: corner(lo[0]), y: corner(lo[1]), w: length(dx), h: length(dy) };
                    let part = renderer.render(pdfcraft_render::RenderRequest { page: pi, scale: fine, tile: Some(tile), ..Default::default() });
                    match whole_pixels(&part, fine, [tile.x, tile.y], lo, hi) {
                        Some(px) if !unclear(&part) => painted(&part, px),
                        _ => return Err(RedactError::Unreadable(pi + 1).into()),
                    }
                }
            };
            if found {
                residue += 1;
            }
        }
    }
    if residue > 0 {
        return Err(RedactError::Residue(residue).into());
    }
    Ok(())
}

/// The inner part of a mark (`r`, normalized user space) that must be drawn empty: a quarter of
/// its smaller side in from each edge, at least 3 and at most 12 points. Of a mark under 7 points
/// across, a band along its middle one point wide (half the mark, under 2 points). Redaction keeps
/// a glyph that is less than a fifth under a mark, a glyph's paint can pass its box (an accent, an
/// italic overhang), and anti-aliasing blurs every edge. `None` for a mark with no area.
fn mark_interior(r: [f64; 4]) -> Option<[f64; 4]> {
    let side = (r[2] - r[0]).min(r[3] - r[1]);
    let edge = (side / 4.0).clamp(3.0, 12.0).min(side / 2.0 - (side / 4.0).min(0.5));
    let i = [r[0] + edge, r[1] + edge, r[2] - edge, r[3] - edge];
    (side > 0.0 && i[2] > i[0] && i[3] > i[1]).then_some(i)
}

/// The whole pixels `[x0, x1, y0, y1]` of `drawn` inside `lo`..`hi` (view points), `None` when no
/// whole pixel is. `drawn` is the page at `scale`, as the renderer maps it (its size is rounded
/// up), from page pixel `at` on. A cast saturates, NaN to 0.
fn whole_pixels(drawn: &pdfcraft_render::RenderedPage, scale: f32, at: [u32; 2], lo: [f32; 2], hi: [f32; 2]) -> Option<[usize; 4]> {
    let px = |v: f32, from: u32, n: u32, round: fn(f32) -> f32| (round(v * scale - from as f32).max(0.0) as usize).min(n as usize);
    let (x0, x1) = (px(lo[0], at[0], drawn.width, f32::ceil), px(hi[0], at[0], drawn.width, f32::floor));
    let (y0, y1) = (px(lo[1], at[1], drawn.height, f32::ceil), px(hi[1], at[1], drawn.height, f32::floor));
    (x0 < x1 && y0 < y1).then_some([x0, x1, y0, y1])
}

/// Whether any of pixels `[x0, x1, y0, y1]` of `drawn` is painted. Any coverage counts: faint paint
/// still holds what it shows.
fn painted(drawn: &pdfcraft_render::RenderedPage, [x0, x1, y0, y1]: [usize; 4]) -> bool {
    let w = drawn.width as usize;
    (y0..y1).any(|y| (x0..x1).any(|x| drawn.rgba.get((y * w + x) * 4 + 3).is_some_and(|alpha| *alpha > 0)))
}

/// A one-pixel stencil mask that paints nothing.
fn blank_image() -> pdfcraft_cos::Stream {
    use pdfcraft_cos::Object;
    let mut d = pdfcraft_cos::Dict::new();
    d.set(b"Type".to_vec(), Object::name("XObject"));
    d.set(b"Subtype".to_vec(), Object::name("Image"));
    d.set(b"Width".to_vec(), Object::Int(1));
    d.set(b"Height".to_vec(), Object::Int(1));
    d.set(b"ImageMask".to_vec(), Object::Bool(true));
    // Under the default /Decode [0 1], a sample of 1 leaves the page as it is.
    pdfcraft_cos::Stream::flate(d, &[0xFF])
}

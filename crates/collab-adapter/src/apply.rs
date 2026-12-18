//! `apply` glue through `Session::apply`, and the copies a delete keeps for its undo.
//!
//! The adapter owns one authoritative document. A change is resolved against the document before
//! it is written: a comment address that is gone or a parent a structural change removed is
//! refused and nothing changes. The two whole-string properties carry no compare-and-set: the
//! `Texts` path resolves concurrent edits before the write (see [`crate::text`]). Delete keeps the annotation body
//! (or the page bytes) under a copy token, and `annotation.restore`/`page.restore` put it back as
//! an ordinary change; the room broadcasts the restored body, which is why a replica can also
//! apply a restore it never held the token for.

use std::collections::HashMap;
use std::sync::Arc;

use pdfcraft_engine::{BoxSpec, DocId, Edit, FieldValue, FormFieldKind, NewAnnotation, PageBox, ReviewState, Session};
use pdfcraft_render::OpenError;
use serde_json::Value;

use crate::change::{Mark, PdfChange, StyleOverride};
use crate::schema::{Kind, MAX_PAGE_COPY_BYTES, PdfSchema, Property, Unit};
use crate::text::TextTarget;
use crate::view::PdfView;

/// What the session lets this participant do. A viewer is refused at command entry, not only in
/// the interface (RFC-0020 surface 6). A commenter may address annotations and nothing else: a
/// form value or a page change is refused the same way, so the role is enforced here rather than
/// only in the UI (`adapters.md` §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    View,
    Comment,
    Edit,
}

impl Access {
    /// May this role submit `change`? One rule covers both classes: a viewer may change nothing,
    /// a commenter is held to annotation changes (merge-class, but not a form value), and an
    /// editor may write either class. The structural path is a change like any other here; the
    /// page-tree scope orders it, it does not widen the role.
    pub fn may_change(&self, change: &PdfChange) -> bool {
        match self {
            Self::View => false,
            Self::Comment => change.is_annotation(),
            Self::Edit => true,
        }
    }

    /// May this role edit the text behind a whole-string property? A commenter may edit a comment
    /// body and nothing else; a viewer may not move a character.
    pub fn may_edit(&self, target: &TextTarget) -> bool {
        match self {
            Self::View => false,
            Self::Comment => target.is_annotation(),
            Self::Edit => true,
        }
    }
}

/// Why a change was refused. A refusal is always before the document changes.
#[derive(Clone, Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("a viewer may not change the document")]
    Forbidden,
    #[error("this room is open in another tab; this tab is a reader")]
    ReadOnly,
    #[error("the change is missing `{0}`")]
    Missing(&'static str),
    #[error("`{0}` has the wrong type")]
    Type(&'static str),
    #[error("{0} is not shared in a collaboration session yet")]
    Unsupported(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{what} is {got}; the limit is {max}")]
    OverBound { what: &'static str, unit: Unit, max: usize, got: usize },
    #[error("the change conflicts with the document: {0}")]
    Conflict(String),
    #[error("the engine refused the change: {0}")]
    Refused(String),
    #[error("the document could not be opened: {0}")]
    Open(String),
    #[error("the document is encrypted; a collaboration session opens only an unencrypted PDF")]
    Encrypted,
    #[error("the cabinet has not answered the commit yet")]
    Pending,
    #[error("the live session refused: {0}")]
    Live(String),
}

/// What an applied change leaves for the room: the `/NM` it wrote, the copy a delete kept, the
/// restored body, or the page bytes a delete removed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Applied {
    /// The comment name the change wrote (an add, a reply or a restore).
    pub name: Option<String>,
    /// The token a delete kept its copy under; `None` when nothing was kept (a comment that was
    /// in the file before the session has no body this replica saw).
    pub copy: Option<String>,
    /// The body a restore wrote — what the room broadcasts, so a replica applies it too. For a
    /// delete, the body it removed (the add-change a replica restores it with), when it had one.
    pub body: Option<Value>,
    /// The bytes of a deleted page, for the replicas and for the undo.
    pub page_copy: Option<Vec<u8>>,
    /// Every page a delete removed that was small enough to carry, by its position before the
    /// delete: a multi-page delete is one ordered change and its undo is one per page.
    pub page_copies: Vec<(usize, Vec<u8>)>,
    /// The position a spawned template page took (the engine clamps `at` to the end), which its
    /// undo deletes.
    pub page_at: Option<usize>,
    /// The page order a move left, as the original positions of the pages in their new order: how
    /// the room's undo reorders them back.
    pub page_order: Vec<usize>,
    /// The effective box each page had before a `SetPageBox`, by page: its undo sets them back.
    pub box_copies: Vec<(usize, [f64; 4])>,
    /// The template page a `ReviseTemplate` replaced, by name: the one-page PDF its undo puts
    /// back.
    pub template_copy: Option<(String, Vec<u8>)>,
    /// Whether the template a `SetTemplateHidden` named was hidden before it: showing a visible
    /// page or hiding a hidden one changes nothing, so the inverse is the state it had, not the
    /// negation of the request.
    pub template_was_hidden: Option<bool>,
}

/// Copies kept for undo; oldest are dropped past it.
const KEPT_COPIES: usize = 256;

/// One authoritative PDF, open through the engine façade.
pub struct PdfAdapter {
    session: Session,
    id: DocId,
    /// The body of every comment this session added, by `/NM`. A delete of one of these has a
    /// reversible copy; a comment that was in the file has none.
    known: HashMap<String, Value>,
    /// Deleted comment bodies, by copy token, oldest first.
    copies: Vec<(String, Value)>,
    /// Deleted page bytes, by copy token, oldest first.
    page_copies: Vec<(String, Vec<u8>)>,
    next_copy: u64,
}

impl PdfAdapter {
    /// Open a document for a session. An encrypted file is refused: a session writes through the
    /// engine's encryption handler, and a collaborative replica must keep the bytes it can write
    /// back itself. This is the task's "correct refusal" for encrypted PDFs (§9), not a silent
    /// read-only mode.
    pub fn open(name: &str, bytes: Vec<u8>) -> Result<Self, AdapterError> {
        let mut session = Session::new();
        let id = session.open_new(name.to_owned(), Arc::new(bytes)).map_err(|error| match error {
            OpenError::NeedsPassword | OpenError::WrongPassword => AdapterError::Encrypted,
            other => AdapterError::Open(other.to_string()),
        })?;
        if session.get(id).is_some_and(|document| document.info.encrypted) {
            return Err(AdapterError::Encrypted);
        }
        Ok(Self { session, id, known: HashMap::new(), copies: Vec::new(), page_copies: Vec::new(), next_copy: 1 })
    }

    /// The document's merge-class projection.
    pub fn view(&self) -> PdfView {
        self.session.get(self.id).map(PdfView::of).unwrap_or_default()
    }

    /// The page count of the working document.
    pub fn page_count(&self) -> usize {
        self.session.get(self.id).map(|document| document.info.pages.len()).unwrap_or(0)
    }

    /// New PDF bytes of one page (Extract Pages): the copy a structural change carries.
    pub fn page_copy(&self, page: usize) -> Result<Vec<u8>, AdapterError> {
        let bytes = self.session.extract(self.id, &[page]).map_err(|error| AdapterError::Refused(error.to_string()))?;
        Ok(bytes.as_ref().clone())
    }

    /// Every page's effective boxes, in the engine's order: media, crop, bleed, trim, art.
    pub fn page_boxes(&self) -> Vec<[[f64; 4]; 5]> {
        self.session.get(self.id).map(pdfcraft_engine::Document::page_boxes).unwrap_or_default()
    }

    /// The working file, as Commit writes it.
    pub fn save(&self) -> Result<Vec<u8>, AdapterError> {
        let bytes = self.session.save_bytes(self.id).map_err(|error| AdapterError::Refused(error.to_string()))?;
        Ok(bytes.as_ref().clone())
    }

    /// A participant's own change: a viewer is refused before anything is resolved, and a
    /// commenter is held to annotation changes ([`Access::may_change`]).
    pub fn submit(&mut self, access: Access, change: PdfChange) -> Result<Applied, AdapterError> {
        if !access.may_change(&change) {
            return Err(AdapterError::Forbidden);
        }
        self.apply(change)
    }

    /// Apply an accepted change to this replica. `stored` is the body to keep for a comment this
    /// session adds.
    pub fn apply(&mut self, change: PdfChange) -> Result<Applied, AdapterError> {
        // A shape, a page copy or a name over the model's bounds is refused here too: a change
        // built locally must fail as the reader of a wire body would fail, so every replica
        // refuses alike.
        change.check()?;
        let stored = matches!(&change, PdfChange::AddAnnotation { .. } | PdfChange::Reply { .. }).then(|| change.to_value());
        let applied = match change {
            PdfChange::AddAnnotation { name, page, mark, style, contents, author } => self.add(name, page, mark, style, contents, author),
            PdfChange::SetAnnotationContents { name, text } => self.set_contents(name, text),
            PdfChange::Reply { name, parent, text, author, state } => self.reply(name, parent, text, author, state),
            PdfChange::DeleteAnnotation { name } => self.delete_annotation(name),
            PdfChange::RestoreAnnotation { copy, body } => self.restore_annotation(copy, body),
            PdfChange::SetFieldValue { name, value } => self.set_field(name, value),
            PdfChange::RotatePages { pages, degrees } => self.rotate(pages, degrees),
            PdfChange::DeletePages { pages } => self.delete_pages(pages),
            PdfChange::InsertPage { at, copy } => self.insert_page(at, copy),
            PdfChange::DuplicatePages { pages, at } => self.duplicate_pages(pages, at),
            PdfChange::RestorePage { at, copy, page_copy } => self.restore_page(at, copy, page_copy),
            PdfChange::SpawnTemplate { name, at, rename } => self.spawn_template(name, at, rename),
            PdfChange::SetTemplateHidden { name, hidden } => self.set_template_hidden(name, hidden),
            PdfChange::ReviseTemplate { name, copy } => self.revise_template(name, copy),
            PdfChange::ReplacePages { pages, name, bytes, src_pages } => self.replace_pages(pages, name, bytes, src_pages),
            PdfChange::MovePages { pages, to } => self.move_pages(pages, to),
            PdfChange::ReversePages { pages } => self.reverse_pages(pages),
            PdfChange::InsertBlankPage { at, width, height } => self.insert_blank_page(at, width, height),
            PdfChange::SetPageBox { pages, which, spec } => self.set_page_box(pages, which, spec),
        }?;
        if let (Some(name), Some(body)) = (applied.name.clone(), stored) {
            self.known.insert(name, body);
        }
        Ok(applied)
    }

    // ── comments ─────────────────────────────────────────────────────────────

    fn add(
        &mut self,
        name: String,
        page: usize,
        mark: Mark,
        style: StyleOverride,
        contents: String,
        author: String,
    ) -> Result<Applied, AdapterError> {
        if page >= self.page_count() {
            return Err(AdapterError::Conflict(format!("page {page} is not in the document")));
        }
        if self.view().annotation(&name).is_some() {
            return Err(AdapterError::Conflict(format!("a comment named {name} is already here")));
        }
        let shape = mark.to_shape();
        let style = style.apply(&shape);
        let new = NewAnnotation { page, shape, style, contents, author };
        self.write(Edit::AddAnnotationNamed(new, name.clone()))?;
        Ok(Applied { name: Some(name), ..Applied::default() })
    }

    fn set_contents(&mut self, name: String, text: String) -> Result<Applied, AdapterError> {
        let (page, index, _) = self.resolve(&name)?;
        self.write(Edit::SetAnnotationContents { page, index, text })?;
        Ok(Applied::default())
    }

    fn reply(
        &mut self,
        name: String,
        parent: String,
        text: Option<String>,
        author: String,
        state: Option<ReviewState>,
    ) -> Result<Applied, AdapterError> {
        let (page, index, _) = self.resolve(&parent)?;
        if self.view().annotation(&name).is_some() {
            return Err(AdapterError::Conflict(format!("a comment named {name} is already here")));
        }
        let edit = match state {
            Some(state) => Edit::SetAnnotationStatusNamed { page, index, state, author, name: name.clone() },
            None => Edit::ReplyToAnnotationNamed { page, index, text: text.unwrap_or_default(), author, name: name.clone() },
        };
        self.write(edit)?;
        Ok(Applied { name: Some(name), ..Applied::default() })
    }

    fn delete_annotation(&mut self, name: String) -> Result<Applied, AdapterError> {
        let (page, index, _) = self.resolve(&name)?;
        let body = self.known.remove(&name);
        let token = body.as_ref().map(|_| self.next_token());
        if let (Some(token), Some(body)) = (token.clone(), body.clone()) {
            self.keep_copy(token, body);
        }
        self.write(Edit::DeleteAnnotation { page, index })?;
        Ok(Applied { copy: token, body, ..Applied::default() })
    }

    fn restore_annotation(&mut self, copy: Option<String>, body: Option<Value>) -> Result<Applied, AdapterError> {
        let body = match (copy, body) {
            (Some(token), _) => self
                .copies
                .iter()
                .rev()
                .find(|(kept, _)| *kept == token)
                .map(|(_, body)| body.clone())
                .ok_or_else(|| AdapterError::Conflict(format!("the copy {token} is not in this session")))?,
            (None, Some(body)) => body,
            (None, None) => return Err(AdapterError::Missing("copy or body")),
        };
        let change = PdfChange::from_value(&body)?;
        if !matches!(&change, PdfChange::AddAnnotation { .. } | PdfChange::Reply { .. }) {
            return Err(AdapterError::Invalid("a restored body must add a comment or a reply".into()));
        }
        let restored = self.apply(change)?;
        Ok(Applied { body: Some(body), ..restored })
    }

    // ── fields ──────────────────────────────────────────────────────────────

    fn set_field(&mut self, name: String, value: String) -> Result<Applied, AdapterError> {
        let (kind, _) = self.field(&name)?;
        self.write(Edit::SetFieldValue { name, value: field_value(kind, &value) })?;
        Ok(Applied::default())
    }

    // ── pages ───────────────────────────────────────────────────────────────

    fn rotate(&mut self, pages: Vec<usize>, degrees: i64) -> Result<Applied, AdapterError> {
        if pages.is_empty() {
            return Err(AdapterError::Invalid("no pages to rotate".into()));
        }
        let count = self.page_count();
        if let Some(page) = pages.iter().find(|page| **page >= count) {
            return Err(AdapterError::Conflict(format!("page {page} is not in the document")));
        }
        self.write(Edit::RotatePages { pages, degrees })?;
        Ok(Applied::default())
    }

    fn delete_pages(&mut self, pages: Vec<usize>) -> Result<Applied, AdapterError> {
        if pages.is_empty() {
            return Err(AdapterError::Invalid("no pages to delete".into()));
        }
        let count = self.page_count();
        if let Some(page) = pages.iter().find(|page| **page >= count) {
            return Err(AdapterError::Conflict(format!("page {page} is not in the document")));
        }
        // Every page a delete removes leaves a copy for the room's undo; one over the channel's
        // limit is left out (and the delete still goes: the branch sends the copy only when it
        // fits), so a multi-page delete carries what can be carried.
        let mut page_copies = Vec::new();
        for &page in &pages {
            if let Some(bytes) = self.page_copy(page).ok().filter(|bytes| bytes.len() <= MAX_PAGE_COPY_BYTES) {
                page_copies.push((page, bytes));
            }
        }
        let mut copy = None;
        if pages.len() == 1
            && let Some((_, bytes)) = page_copies.first()
        {
            let token = self.next_token();
            self.keep_page_copy(token.clone(), bytes.clone());
            copy = Some(token);
        }
        self.write(Edit::DeletePages { pages })?;
        let page_copy = page_copies.first().map(|(_, bytes)| bytes.clone());
        Ok(Applied { copy, page_copy, page_copies, ..Applied::default() })
    }

    fn insert_page(&mut self, at: usize, copy: Vec<u8>) -> Result<Applied, AdapterError> {
        self.check_page_copy(&copy)?;
        if at > self.page_count() {
            return Err(AdapterError::Conflict(format!("there is no position {at} in the document")));
        }
        self.write(insert_edit("page-copy.pdf", copy, at))?;
        Ok(Applied::default())
    }

    fn duplicate_pages(&mut self, pages: Vec<usize>, at: Option<usize>) -> Result<Applied, AdapterError> {
        if pages.is_empty() {
            return Err(AdapterError::Invalid("no pages to duplicate".into()));
        }
        let count = self.page_count();
        if let Some(page) = pages.iter().find(|page| **page >= count) {
            return Err(AdapterError::Conflict(format!("page {page} is not in the document")));
        }
        self.write(Edit::DuplicatePages { pages, at })?;
        Ok(Applied::default())
    }

    fn restore_page(&mut self, at: usize, copy: Option<String>, page_copy: Option<Vec<u8>>) -> Result<Applied, AdapterError> {
        let bytes = match (copy, page_copy) {
            (_, Some(bytes)) => bytes,
            (Some(token), None) => self
                .page_copies
                .iter()
                .rev()
                .find(|(kept, _)| *kept == token)
                .map(|(_, bytes)| bytes.clone())
                .ok_or_else(|| AdapterError::Conflict(format!("the page copy {token} is not in this session")))?,
            (None, None) => return Err(AdapterError::Missing("copy or bytes")),
        };
        self.check_page_copy(&bytes)?;
        if at > self.page_count() {
            return Err(AdapterError::Conflict(format!("there is no position {at} in the document")));
        }
        self.write(insert_edit("restored-page.pdf", bytes.clone(), at))?;
        Ok(Applied { page_copy: Some(bytes), ..Applied::default() })
    }

    fn move_pages(&mut self, pages: Vec<usize>, to: usize) -> Result<Applied, AdapterError> {
        let count = self.page_count();
        if let Some(page) = pages.iter().find(|page| **page >= count) {
            return Err(AdapterError::Conflict(format!("page {page} is not in the document")));
        }
        // The engine puts the block after every page that stays, in the order the original
        // positions had; the order it leaves is what the undo reorders back.
        let mut moving = pages.clone();
        moving.sort_unstable();
        moving.dedup();
        let page_at = to.min(count.saturating_sub(moving.len()));
        let mut rest: Vec<usize> = (0..count).filter(|page| !moving.contains(page)).collect();
        rest.splice(page_at..page_at, moving.iter().copied());
        self.write(Edit::MovePages { pages, to })?;
        Ok(Applied { page_at: Some(page_at), page_order: rest, ..Applied::default() })
    }

    fn reverse_pages(&mut self, pages: Vec<usize>) -> Result<Applied, AdapterError> {
        let count = self.page_count();
        if let Some(page) = pages.iter().find(|page| **page >= count) {
            return Err(AdapterError::Conflict(format!("page {page} is not in the document")));
        }
        self.write(Edit::ReversePages { pages })?;
        Ok(Applied::default())
    }

    fn insert_blank_page(&mut self, at: usize, width: f64, height: f64) -> Result<Applied, AdapterError> {
        let count = self.page_count();
        if at > count {
            return Err(AdapterError::Conflict(format!("there is no position {at} in the document")));
        }
        self.write(Edit::InsertBlankPage { at, width, height })?;
        Ok(Applied { page_at: Some(at), ..Applied::default() })
    }

    fn set_page_box(&mut self, pages: Vec<usize>, which: PageBox, spec: BoxSpec) -> Result<Applied, AdapterError> {
        let count = self.page_count();
        if let Some(page) = pages.iter().find(|page| **page >= count) {
            return Err(AdapterError::Conflict(format!("page {page} is not in the document")));
        }
        // Every page keeps the box it had before the change, which is what its undo sets back.
        let boxes = self.page_boxes();
        let slot = box_index(which);
        let mut box_copies = Vec::with_capacity(pages.len());
        for &page in &pages {
            box_copies.push((page, boxes.get(page).map(|all| all[slot]).unwrap_or([0.0; 4])));
        }
        self.write(Edit::SetPageBox { pages, which, spec })?;
        Ok(Applied { box_copies, ..Applied::default() })
    }

    // ── templates and page replacement ──────────────────────────────────────

    /// A page template exists only if the document carries it: refuse before the write, so the
    /// room's replicas never disagree about whether the change was possible.
    fn check_template(&self, name: &str) -> Result<(), AdapterError> {
        let document = self.session.get(self.id).ok_or_else(|| AdapterError::Conflict("the document is gone".into()))?;
        if document.templates().iter().any(|template| template.name == name) {
            Ok(())
        } else {
            Err(AdapterError::Conflict(format!("the document has no template named {name}")))
        }
    }

    fn spawn_template(&mut self, name: String, at: usize, rename: bool) -> Result<Applied, AdapterError> {
        self.check_template(&name)?;
        let page_at = at.min(self.page_count());
        self.write(Edit::SpawnTemplate { name, at, rename })?;
        Ok(Applied { page_at: Some(page_at), ..Applied::default() })
    }

    fn set_template_hidden(&mut self, name: String, hidden: bool) -> Result<Applied, AdapterError> {
        self.check_template(&name)?;
        let was_hidden = self
            .session
            .get(self.id)
            .and_then(|document| document.templates().into_iter().find(|template| template.name == name).map(|template| template.hidden));
        self.write(Edit::SetTemplateHidden { name, hidden })?;
        Ok(Applied { template_was_hidden: was_hidden, ..Applied::default() })
    }

    /// The template's own page as a one-page PDF: the revision a `ReviseTemplate` replaces and
    /// its undo puts back, when it fits the channel.
    pub fn template_copy(&self, name: &str) -> Result<Vec<u8>, AdapterError> {
        let bytes = self.session.extract_template(self.id, name).map_err(|error| AdapterError::Refused(error.to_string()))?;
        Ok(bytes.as_ref().clone())
    }

    fn revise_template(&mut self, name: String, copy: Vec<u8>) -> Result<Applied, AdapterError> {
        self.check_template(&name)?;
        self.check_page_copy(&copy)?;
        let previous = self.template_copy(&name).ok().filter(|bytes| bytes.len() <= MAX_PAGE_COPY_BYTES);
        self.write(Edit::ReviseTemplate { name: name.clone(), bytes: Arc::new(copy) })?;
        Ok(Applied { template_copy: previous.map(|bytes| (name, bytes)), ..Applied::default() })
    }

    fn replace_pages(&mut self, pages: Vec<usize>, name: String, bytes: Vec<u8>, src_pages: Vec<usize>) -> Result<Applied, AdapterError> {
        if pages.is_empty() || src_pages.is_empty() {
            return Err(AdapterError::Invalid("a replace change names no page".into()));
        }
        if pages.len() != src_pages.len() {
            return Err(AdapterError::Invalid("every replaced page needs one source page".into()));
        }
        let count = self.page_count();
        if let Some(page) = pages.iter().find(|page| **page >= count) {
            return Err(AdapterError::Conflict(format!("page {page} is not in the document")));
        }
        // Every replaced page leaves a copy for the room's undo, when it fits the channel; a
        // larger one is left out and the replace still goes (as a delete carries what it can).
        let mut page_copies = Vec::new();
        for &page in &pages {
            if let Some(bytes) = self.page_copy(page).ok().filter(|bytes| bytes.len() <= MAX_PAGE_COPY_BYTES) {
                page_copies.push((page, bytes));
            }
        }
        self.write(Edit::ReplacePages { pages, name, bytes: Arc::new(bytes), src_pages })?;
        Ok(Applied { page_copies, ..Applied::default() })
    }

    // ── shared ──────────────────────────────────────────────────────────────

    fn write(&mut self, edit: Edit) -> Result<(), AdapterError> {
        self.session.apply(self.id, edit).map_err(|error| AdapterError::Refused(error.to_string()))
    }

    /// A comment's (page, `/Annots` index, text), by `/NM`.
    fn resolve(&self, name: &str) -> Result<(usize, usize, Option<String>), AdapterError> {
        let document = self.session.get(self.id).ok_or_else(|| AdapterError::Conflict("the document is gone".into()))?;
        let annotation = document
            .info
            .annotations
            .iter()
            .find(|annotation| annotation.name.as_deref() == Some(name))
            .ok_or_else(|| AdapterError::Conflict(format!("the comment {name} is not in the document")))?;
        Ok((annotation.page, annotation.index, annotation.contents.clone()))
    }

    /// A field's kind and its value as one string.
    fn field(&self, name: &str) -> Result<(FormFieldKind, String), AdapterError> {
        let document = self.session.get(self.id).ok_or_else(|| AdapterError::Conflict("the document is gone".into()))?;
        let field = document
            .form
            .iter()
            .find(|field| field.name == name)
            .ok_or_else(|| AdapterError::Conflict(format!("the field {name} is not in the form")))?;
        Ok((field.kind, field.value.first().cloned().unwrap_or_default()))
    }

    fn check_page_copy(&self, copy: &[u8]) -> Result<(), AdapterError> {
        PdfSchema::check_len(Kind::Page, Property::PageCopy, copy.len())?;
        if !copy.starts_with(b"%PDF-") {
            return Err(AdapterError::Invalid("a page copy must be a PDF file".into()));
        }
        Ok(())
    }

    fn next_token(&mut self) -> String {
        let n = self.next_copy;
        self.next_copy = self.next_copy.saturating_add(1);
        format!("c{n}")
    }

    fn keep_copy(&mut self, token: String, body: Value) {
        self.copies.push((token, body));
        if self.copies.len() > KEPT_COPIES {
            self.copies.remove(0);
        }
    }

    fn keep_page_copy(&mut self, token: String, bytes: Vec<u8>) {
        self.page_copies.push((token, bytes));
        if self.page_copies.len() > KEPT_COPIES {
            self.page_copies.remove(0);
        }
    }
}

/// One page's PDF inserted at `at`: the copy travels whole, so every replica inserts the same page.
fn insert_edit(name: &str, bytes: Vec<u8>, at: usize) -> Edit {
    Edit::InsertPagesFrom {
        name: name.to_owned(),
        bytes: Arc::new(bytes),
        pages: Some(vec![0]),
        at,
        field_conflicts: pdfcraft_engine::FieldConflicts::Rename,
    }
}

/// The engine's box order in [`Document::page_boxes`]: media, crop, bleed, trim, art.
const fn box_index(which: PageBox) -> usize {
    match which {
        PageBox::Media => 0,
        PageBox::Crop => 1,
        PageBox::Bleed => 2,
        PageBox::Trim => 3,
        PageBox::Art => 4,
    }
}

/// The engine's value for a field's whole-string value, as the branch maps it.
pub(crate) fn field_value(kind: FormFieldKind, text: &str) -> FieldValue {
    match kind {
        FormFieldKind::Radio => FieldValue::Radio((!text.is_empty()).then(|| text.to_owned())),
        FormFieldKind::Combo | FormFieldKind::List => FieldValue::Choice(vec![text.to_owned()]),
        _ => FieldValue::Text(text.to_owned()),
    }
}

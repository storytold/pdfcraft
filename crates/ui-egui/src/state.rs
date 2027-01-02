#[cfg(not(target_arch = "wasm32"))]
use super::open_worker;
use super::{DocId, DocView, comments, fill_sign, measure_ui, prepare};

/// Top-level workspace modes (Acrobat's mode bar).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[serde(rename = "all")]
    AllTools,
    Read,
    Edit,
    Convert,
    Sign,
}

impl Mode {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "all" => Some(Self::AllTools),
            "read" => Some(Self::Read),
            "edit" => Some(Self::Edit),
            "convert" => Some(Self::Convert),
            "sign" => Some(Self::Sign),
            _ => None,
        }
    }
}

/// What the left panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftPanel {
    AllTools,
    Tool(&'static str),
    /// Prepare a form ▸ Calculation order, a page of its own; Back returns to Prepare a form.
    CalculationOrder,
}

/// Right-hand panels, opened from the rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RightPanel {
    Comments,
    Bookmarks,
    Pages,
    Fields,
    Layers,
    Attachments,
    Signatures,
    /// Accessibility Checker results.
    Accessibility,
    /// Reachable PDF structure tags and their properties.
    Tags,
    /// Advanced Search results.
    Search,
    /// Compare files: the differences.
    Compare,
    /// Properties of the selected object.
    Properties,
}

/// Quick-action bar tools (the vertical floating strip).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickTool {
    Select,
    Hand,
    /// A commenting tool (Add comments).
    Comment(comments::CommentTool),
    Measure(measure_ui::Tool),
    /// Crop pages by dragging a rectangle.
    Crop,
    /// Scan & OCR ▸ Enhance ▸ Camera image: drag four corners, then Enhance page.
    EnhanceCamera,
    /// A Fill & Sign tool.
    Fill(fill_sign::FillTool),
    /// A Prepare a form field tool.
    Field(prepare::FieldTool),
    /// Redact text and images (drag across text or draw a box).
    Redact,
    /// Edit a PDF ▸ Add content ▸ Text.
    AddText,
    /// Edit a PDF ▸ Edit text: click a line of existing text to edit it.
    EditText,
    /// Add a stamp: click to place this stamp.
    Stamp(pdfcraft_engine::StampKind),
    /// A custom stamp from the library (its index).
    CustomStamp(usize),
    /// Edit a PDF ▸ Link: draw link areas, select and edit links.
    Link,
    /// Use a certificate ▸ Digitally sign / Certify (visible): drag the signature's rectangle.
    SignArea {
        certify: bool,
    },
    /// View ▸ Zoom ▸ Marquee Zoom.
    MarqueeZoom,
    /// Edit ▸ Take a Snapshot.
    Snapshot,
    /// Edit ▸ Column Select: drag a rectangle to select only the text inside it (#740). The
    /// Select tool does the same while Alt/Option is held at the start of a drag.
    ColumnSelect,
}

/// Delete pages: the document and pages (0-based) the confirmation would delete, and the
/// document's edit generation when the dialog opened.
#[derive(Clone, Debug, PartialEq)]
pub struct DeletePagesDraft {
    pub doc: DocId,
    pub generation: u64,
    pub pages: Vec<usize>,
}

/// Page Properties: the document and pages it applies to (0-based), the document's edit
/// generation when the dialog opened, and the pages' tab order as they have it (`None` when they
/// differ). The order chosen is the hosted dialog's value.
#[derive(Clone, Debug, PartialEq)]
pub struct PagePropsDraft {
    pub doc: DocId,
    pub generation: u64,
    pub pages: Vec<usize>,
    pub before: Option<pdfcraft_engine::TabOrder>,
}

/// Copied comments: their XFDF (each with its replies), for `Edit::PasteComments`.
#[derive(Clone, Debug, PartialEq)]
pub struct CommentClip {
    pub xfdf: String,
    /// How many comments (replies not counted) were copied.
    pub count: usize,
}

/// What the last Copy comments put on the system clipboard: its readable text (as pasting compares it) and its XFDF.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WrittenComments {
    pub text: String,
    pub xfdf: String,
}

/// Copied pages: their document's name and bytes (as it was when copied) and the pages.
#[derive(Clone)]
pub struct PageClip {
    /// The document the pages were copied from: pasting back into it keeps field names.
    pub from: DocId,
    pub name: String,
    pub bytes: std::sync::Arc<Vec<u8>>,
    /// The password the bytes are read with. The clip outlives its tab, so the password is
    /// overwritten when the clip is dropped, and `Debug` leaves it out.
    pub password: Option<zeroize::Zeroizing<String>>,
    pub pages: Vec<usize>,
    /// Snapshot of the system clipboard as the page copy left it, so Create ▸ Clipboard can
    /// detect when newer text, image content or files were copied afterwards.
    pub(crate) system_clip_at_copy: Option<crate::create_ui::Clip>,
    /// System-clipboard marker line naming the copied pages (e.g. `"1 page from b.pdf"`), so
    /// Create ▸ Clipboard treats a page-copy marker on the system clipboard as the page copy
    /// rather than newer text.
    pub(crate) clipboard_marker: String,
    /// Newer text, image or picture file copied inside PdfCraft since these pages were copied.
    pub(crate) superseded_by_clip: Option<crate::create_ui::Clip>,
}

impl std::fmt::Debug for PageClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageClip")
            .field("from", &self.from)
            .field("name", &self.name)
            .field("bytes", &self.bytes.len())
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("pages", &self.pages)
            .field("system_clip_at_copy", &self.system_clip_at_copy)
            .field("clipboard_marker", &self.clipboard_marker)
            .field("superseded_by_clip", &self.superseded_by_clip)
            .finish()
    }
}

impl PageClip {
    /// Whether `clip` matches the system-clipboard state from when these pages were copied
    /// (the clipboard as the page copy left it, an empty or unreadable clipboard read, or the
    /// page-copy marker line).
    pub(crate) fn matches_system_clip(&self, clip: &Option<crate::create_ui::Clip>) -> bool {
        clip.is_none() || clip == &self.system_clip_at_copy || matches!(clip, Some(crate::create_ui::Clip::Text(t)) if t == &self.clipboard_marker)
    }
}

/// One page of a whole-document copy: its text as read for display, to read, or not to try
/// (reading it failed before).
pub(crate) enum CopyPage {
    Read(std::sync::Arc<pdfcraft_render::PageText>),
    ToRead,
    Skip,
}

/// What a whole-document copy needs, taken from the view on the UI thread: each page's text
/// layer as far as it was read, and the document to read the others from. A copy of a text
/// selection across pages whose pages are not all read yet is one too, limited to its `span`.
pub(crate) struct DocumentCopyJob {
    pub(crate) pages: Vec<CopyPage>,
    span: Option<crate::canvas::TextSpan>,
    mark: Option<crate::app::Mark>,
    /// Why a mark's page gave no text.
    refused: Option<crate::app::CopyText>,
    bottoms: Vec<f32>,
    bytes: std::sync::Arc<Vec<u8>>,
    config: pdfcraft_render::RenderConfig,
    /// Where a job run a few pages at a time ([`Self::run`]) goes on: the next page to take, the
    /// text taken so far, and the renderer the pages so far were read with.
    next: usize,
    out: String,
    renderer: Option<pdfcraft_render::PageRenderer>,
}

/// What a run of a [`DocumentCopyJob`] left: the copy's text, or the job to go on with.
pub(crate) enum CopyStep {
    Done(String),
    /// A mark's text (empty when nothing lay under it), or why its page gave none; the copy says so either way.
    Marked(Result<String, crate::app::CopyText>),
    More(Box<DocumentCopyJob>),
}

impl DocumentCopyJob {
    pub(crate) fn of(v: &DocView, doc: &pdfcraft_engine::Document) -> DocumentCopyJob {
        let pages = (0..v.page_count())
            .map(|p| match v.session.texts.get(&p) {
                Some(t) => CopyPage::Read(t.clone()),
                None if v.session.text_failed.contains(&p) => CopyPage::Skip,
                None => CopyPage::ToRead,
            })
            .collect();
        let bottoms = doc.info.pages.iter().map(|p| crate::canvas::selection_bottom(p.height, v.session.selection_footer_percent)).collect();
        DocumentCopyJob {
            pages,
            span: None,
            mark: None,
            refused: None,
            bottoms,
            bytes: doc.bytes.clone(),
            config: pdfcraft_render::RenderConfig { password: doc.password.as_deref().map(std::sync::Arc::from), ..Default::default() },
            next: 0,
            out: String::new(),
            renderer: None,
        }
    }

    /// A copy of the reading-order text `span` covers: its pages as [`Self::of`] takes them, every
    /// other page skipped.
    pub(crate) fn of_selection(v: &DocView, doc: &pdfcraft_engine::Document, span: crate::canvas::TextSpan) -> DocumentCopyJob {
        let mut job = DocumentCopyJob::of(v, doc);
        for (page, p) in job.pages.iter_mut().enumerate() {
            if page < span.start.0 || page > span.end.0 {
                *p = CopyPage::Skip;
            }
        }
        job.span = Some(span);
        job
    }

    /// The job with its document's file gone, so its pages cannot be read.
    #[cfg(test)]
    pub(crate) fn without_file(mut self) -> Self {
        self.bytes = std::sync::Arc::new(Vec::new());
        self
    }

    /// A copy of the text under `mark`: the mark's page as [`Self::of`] takes it, every other skipped.
    pub(crate) fn of_mark(
        v: &DocView,
        doc: &pdfcraft_engine::Document,
        mark: crate::app::Mark,
        config: pdfcraft_render::RenderConfig,
    ) -> DocumentCopyJob {
        let mut job = DocumentCopyJob::of(v, doc);
        // Read an uncached mark through the same displayed document and settings as its page text layer.
        job.bytes = doc.display.clone();
        job.config = config;
        for (page, p) in job.pages.iter_mut().enumerate() {
            if page != mark.page {
                *p = CopyPage::Skip;
            }
        }
        job.mark = Some(mark);
        job
    }

    /// The document's text in page order, a page per line run, taking the pages in order until
    /// `reads` of them had to be read from the document: the text once every page is taken, else
    /// the job to run again for the rest (the web runs a copy on the UI thread, a page read per
    /// pass). Each page read here is let go once its text is taken, so a large document never
    /// holds every page's text layer at once. `None` when `cancel` was set.
    pub(crate) fn run(mut self, cancel: &craft::host::queue::Cancel, reads: usize) -> Option<CopyStep> {
        let mut read = 0;
        while self.next < self.pages.len() {
            if cancel.is_cancelled() {
                return None;
            }
            if read == reads && matches!(self.pages[self.next], CopyPage::ToRead) {
                return Some(CopyStep::More(Box::new(self)));
            }
            let page = self.next;
            self.next += 1;
            let text = match std::mem::replace(&mut self.pages[page], CopyPage::Skip) {
                CopyPage::Read(t) => self.part(page, &t),
                CopyPage::ToRead => {
                    read += 1;
                    let (bytes, config) = (&self.bytes, &self.config);
                    let r = self.renderer.get_or_insert_with(|| pdfcraft_render::PageRenderer::new(bytes.clone(), config.clone()));
                    let req = pdfcraft_render::RenderRequest {
                        page,
                        kind: pdfcraft_render::RequestKind::Text,
                        tile: None,
                        scale: 1.0,
                        tag: 0,
                        preview: false,
                    };
                    let read = r.render(req).text;
                    if read.is_none() && self.mark.is_some() {
                        self.refused = Some(crate::app::CopyText::Unreadable);
                    }
                    read.map(|t| self.part(page, &t)).unwrap_or_default()
                }
                CopyPage::Skip => String::new(),
            };
            if !text.is_empty() {
                if !self.out.is_empty() {
                    self.out.push('\n');
                }
                self.out.push_str(&text);
            }
        }
        Some(if self.mark.is_some() { CopyStep::Marked(self.refused.map_or(Ok(self.out), Err)) } else { CopyStep::Done(self.out) })
    }

    /// The glyphs taken from `page`: all of them, or the part a selection covers.
    fn part(&mut self, page: usize, t: &pdfcraft_render::PageText) -> String {
        if let Some(mark) = &self.mark {
            if t.truncated {
                self.refused.get_or_insert(crate::app::CopyText::Unreadable);
                return String::new();
            }
            if !t.mark_in_budget(&mark.quads) {
                self.refused.get_or_insert(crate::app::CopyText::TooLarge);
                return String::new();
            }
            return t.text_in_quads(&mark.info, &mark.quads);
        }
        let range = match self.span {
            Some(span) => span.on(page, t.glyphs.len()).unwrap_or_default(),
            None => 0..t.glyphs.len(),
        };
        t.text_above(range, self.bottoms.get(page).copied().unwrap_or(f32::INFINITY))
    }
}

/// One command-line file's view overrides, kept with it through preparation and password retries.
#[derive(Clone, Copy)]
pub(crate) struct LaunchView {
    pub display: Option<(craft::pages::PageDisplay, bool)>,
    #[cfg(not(target_arch = "wasm32"))]
    pub zoom: Option<f32>,
}

pub struct PasswordPrompt {
    pub name: String,
    pub path: Option<String>,
    pub bytes: std::sync::Arc<Vec<u8>>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) stamp: Option<craft::platform::watch::FileStamp>,
    pub error: Option<String>,
    /// A late startup file must stay in the background even after it is unlocked.
    pub(crate) activate: bool,
    /// The bytes are a recovery snapshot: once the document is open it takes the snapshot's
    /// path and recovery entry. Cancelling the prompt drops the association with it (#813).
    pub(crate) recovered: Option<craft::platform::autosave::RecoveryEntry>,
    /// The tool that asked for this file (a tool chosen with no document open): it runs once
    /// the document is unlocked.
    pub(crate) then: Option<&'static str>,
    /// A link destination to apply after the linked PDF is unlocked.
    pub(crate) after_open: Option<pdfcraft_render::RemoteDestination>,
    /// A launch-time display override, applied only after this PDF is unlocked.
    pub(crate) display_override: Option<LaunchView>,
    /// Optional tab group and originating pane to join once unlocked ("New tab in group").
    pub(crate) target_group: Option<crate::last_session::OpenGroup>,
    /// The bytes are a PDF attachment: once unlocked, its tab is recorded as one.
    #[cfg(target_arch = "wasm32")]
    pub(crate) attachment: bool,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct OpenRequest {
    pub(crate) name: String,
    pub(crate) path: Option<String>,
    pub(crate) stamp: Option<craft::platform::watch::FileStamp>,
    pub(crate) input: open_worker::Input,
    pub(crate) password: Option<zeroize::Zeroizing<String>>,
    pub(crate) activate: bool,
    pub(crate) after_open: Option<pdfcraft_render::RemoteDestination>,
    pub(crate) recovered: Option<craft::platform::autosave::RecoveryEntry>,
    pub(crate) then: Option<&'static str>,
    /// Where the open waits in the worker's queue: a file the user named goes before files
    /// reopened from the last session.
    pub(crate) priority: craft::host::queue::Priority,
    /// Optional tab group and originating pane to join once opened ("New tab in group").
    pub(crate) target_group: Option<crate::last_session::OpenGroup>,
}

/// Asks for the permissions password of an open document whose security restricts it, which
/// lifts the restrictions (#995). Acrobat asks for it when such a document's security is changed.
/// The typed password stays in the prompt's own field, never here.
pub struct UnlockPrompt {
    pub doc: DocId,
    pub name: String,
    pub error: Option<String>,
    /// The command to run once unlocked (Protect using password, Remove security), if any.
    pub then: Option<&'static str>,
}

impl UnlockPrompt {
    /// Ask for document `doc`'s permissions password, then run command `then`, if any.
    pub(crate) fn new(doc: &pdfcraft_engine::Document, then: Option<&'static str>) -> Self {
        Self { doc: doc.id, name: doc.name.clone(), error: None, then }
    }
}

/// How many recent files are kept until Preferences says otherwise.
pub const RECENT_FILES_DEFAULT: usize = 12;
/// The most Preferences can ask to keep.
pub const RECENT_FILES_MAX: usize = 50;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct RecentFile {
    pub name: String,
    pub path: String,
    pub pages: usize,
    pub size: usize,
}

/// Where in a document a request to open an address came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkOrigin {
    /// A link on the page.
    Link,
    /// A push button's URI action.
    Button,
    /// A script (`app.launchURL`).
    Script,
}

impl LinkOrigin {
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::Link => "A link",
            Self::Button => "A button",
            Self::Script => "A script",
        }
    }
}

/// An address a document asked to open, waiting for the user to allow or cancel it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLink {
    pub url: String,
    pub origin: LinkOrigin,
}

/// A resolved local target and its original source/destination, independent of the active tab.
#[derive(Clone, Debug)]
pub struct PendingRemoteLink {
    pub source: DocId,
    pub path: std::path::PathBuf,
    pub destination: pdfcraft_render::RemoteDestination,
}

/// What [`PdfCraftApp::open_path`] did: opened the file in a new tab, focused the tab already
/// showing it, handed it to the background open worker, or failed. Failures tell the user
/// through a notice; this is the programmatic contract for callers that must know (the control
/// channel, tools that wait for a file) (#1620).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenOutcome {
    /// The file opened in a new tab (or raised its password prompt).
    Opened,
    /// A tab already showed the file; it was focused and no tab was added.
    Focused,
    /// The file was accepted for opening in the background; its tab appears when the open
    /// completes (`ui.state.pending_opens` lists the files on the way).
    Pending,
    /// The file could not be read or opened; the user was told this text, which the control
    /// reply carries too.
    Failed(String),
}

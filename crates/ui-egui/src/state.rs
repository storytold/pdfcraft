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

/// Copied pages: their document's name and bytes (as it was when copied) and the pages.
#[derive(Clone, Debug)]
pub struct PageClip {
    /// The document the pages were copied from: pasting back into it keeps field names.
    pub from: DocId,
    pub name: String,
    pub bytes: std::sync::Arc<Vec<u8>>,
    pub pages: Vec<usize>,
}

/// One page of a whole-document copy: its text as read for display, to read, or not to try
/// (reading it failed before).
pub(crate) enum CopyPage {
    /// Cached text and the table line starts to protect in cross-page selections.
    Read(std::sync::Arc<pdfcraft_render::PageText>, Vec<usize>),
    ToRead,
    Skip,
}

/// What a whole-document copy needs, taken from the view on the UI thread: each page's text
/// layer as far as it was read, and the document to read the others from. A copy of a text
/// selection across pages whose pages are not all read yet is one too, limited to its `span`.
pub(crate) struct DocumentCopyJob {
    pub(crate) pages: Vec<CopyPage>,
    sizes: Vec<[f32; 2]>,
    span: Option<crate::canvas::TextSpan>,
    bottoms: Vec<f32>,
    bytes: std::sync::Arc<Vec<u8>>,
    config: pdfcraft_render::RenderConfig,
}

impl DocumentCopyJob {
    pub(crate) fn of(v: &DocView, doc: &pdfcraft_engine::Document, config: pdfcraft_render::RenderConfig) -> DocumentCopyJob {
        let pages = (0..v.page_count())
            .map(|p| match v.session.texts.get(&p) {
                Some(t) => CopyPage::Read(t.clone(), Vec::new()),
                None if v.session.text_failed.contains(&p) => CopyPage::Skip,
                None => CopyPage::ToRead,
            })
            .collect();
        let bottoms = doc.info.pages.iter().map(|p| crate::canvas::selection_bottom(p.height, v.session.selection_footer_percent)).collect();
        let sizes = doc.info.pages.iter().map(|p| [p.width, p.height]).collect();
        DocumentCopyJob { pages, sizes, bottoms, span: None, bytes: doc.display.clone(), config }
    }

    /// A copy of the reading-order text `span` covers: its pages as [`Self::of`] takes them, every
    /// other page skipped except for the context needed to identify running heads and folios.
    pub(crate) fn of_selection(
        v: &DocView,
        doc: &pdfcraft_engine::Document,
        config: pdfcraft_render::RenderConfig,
        mut span: crate::canvas::TextSpan,
    ) -> DocumentCopyJob {
        let mut job = DocumentCopyJob::of(v, doc, config);
        let needed = span.context_pages(job.pages.len());
        for (page, p) in job.pages.iter_mut().enumerate() {
            if !needed.contains(&page) {
                *p = CopyPage::Skip;
            } else if (span.start.0..=span.end.0).contains(&page)
                && let CopyPage::Read(_, tables) = p
                && let Some(layout) = v.session.selection_layouts.get(&page)
            {
                *tables = layout.table_line_starts();
            }
        }
        // Store the visible endpoint clusters before leaving the UI's text snapshot.
        for (is_start, endpoint) in [(true, &mut span.start), (false, &mut span.end)] {
            let Some(index) = v.session.selection_layouts.get(&endpoint.0) else { continue };
            let range = index.whole_clusters(endpoint.1..endpoint.1.saturating_add(1));
            endpoint.1 = if is_start { range.start } else { range.end.saturating_sub(1) };
        }
        job.span = Some(span);
        job
    }

    /// The document's text in page order, a page per line run. Each page read here is let go
    /// once its text is taken, so a large document never holds every page's text layer at once.
    /// `None` when `cancel` was set.
    pub(crate) fn text(mut self, cancel: &craft::host::queue::Cancel) -> Option<String> {
        use pdfcraft_render::text::{FURNITURE_REACH, furniture, selection::SelectionLayout, without_furniture};
        let mut renderer: Option<pdfcraft_render::PageRenderer> = None;
        let mut out = String::new();
        let mut push = |text: String| {
            if !text.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&text);
            }
        };
        let span = self.span;
        let reach = if span.is_some_and(|s| s.start.0 != s.end.0) { FURNITURE_REACH } else { 0 };
        let start = span.map_or(0, |s| s.start.0);
        let end = span.map_or(self.pages.len(), |s| s.end.0.saturating_add(1).min(self.pages.len()));
        let mut next = start.saturating_sub(reach);
        let mut window = std::collections::BTreeMap::new();
        for page in start..end {
            if cancel.is_cancelled() {
                return None;
            }
            window.retain(|&p, _| p >= page.saturating_sub(reach));
            while next < self.pages.len() && next <= page.saturating_add(reach) {
                if cancel.is_cancelled() {
                    return None;
                }
                let p = next;
                next += 1;
                let (t, graph, tables) = match std::mem::replace(&mut self.pages[p], CopyPage::Skip) {
                    CopyPage::Read(text, tables) => (text, None, tables),
                    CopyPage::Skip => continue,
                    CopyPage::ToRead => {
                        let r = renderer.get_or_insert_with(|| pdfcraft_render::PageRenderer::new(self.bytes.clone(), self.config.clone()));
                        let Ok((t, graph)) = r.selection_page(p, None) else { continue };
                        let tables = if reach != 0 && (start..end).contains(&p) { graph.table_line_starts() } else { Vec::new() };
                        (std::sync::Arc::new(t), Some(graph), tables)
                    }
                };
                let mut range = span.map_or_else(|| Some(0..t.glyphs.len()), |s| s.on(p, t.glyphs.len())).unwrap_or(0..0);
                if range.len() != t.glyphs.len()
                    && let Some(graph) = graph
                {
                    range = SelectionLayout::from_graph(&t, graph).whole_clusters(range);
                }
                window.insert(p, (t, range, tables));
            }
            let Some((text, range, tables)) = window.get(&page) else { continue };
            if let Some(s) = span.filter(|_| reach != 0) {
                let neighbors: Vec<_> = window.iter().filter(|&(&p, _)| p != page).map(|(&p, (t, ..))| (p, &**t, self.sizes[p])).collect();
                let mut excluded = furniture(page, text, self.sizes[page], &neighbors);
                excluded.retain(|line| tables.binary_search(&line.start).is_err());
                let kept: Vec<_> = [s.start, s.end].into_iter().filter(|&(p, _)| p == page).map(|(_, g)| g).collect();
                for part in without_furniture(range.clone(), &excluded, &kept) {
                    push(text.text_above(part, self.bottoms[page]));
                }
            } else {
                push(text.text_above(range.clone(), self.bottoms[page]));
            }
        }
        Some(out)
    }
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
    pub(crate) display_override: Option<(craft::pages::PageDisplay, bool)>,
    /// Optional tab group and originating pane to join once unlocked ("New tab in group").
    pub(crate) target_group: Option<crate::last_session::OpenGroup>,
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

#[cfg(test)]
mod copy_tests {
    use super::{CopyPage, DocumentCopyJob};
    use crate::canvas::TextSpan;
    use craft::host::queue::Cancel;
    use std::sync::Arc;

    #[test]
    fn a_background_copy_of_an_unread_middle_page_keeps_its_heading_and_skips_its_folio() {
        let page = |content| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 6 0 R >> /Properties << /L1 10 0 R >> >> /Contents {content} 0 R >>"
            )
        };
        let content = |n| format!("BT /F1 12 Tf 20 370 Td (Chapter {n}) Tj 0 -130 Td (Body {n}) Tj 0 -215 Td (Page {n}) Tj ET");
        let bytes = Arc::new(
            pdfcraft_testkit::Pdf::new()
                .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [10 0 R] /D << /Order [10 0 R] >> >> >>")
                .obj("<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>")
                .obj(page(7))
                .obj(page(8))
                .obj(page(9))
                .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
                .stream("", content(1))
                .stream("", format!("{} /OC /L1 BDC BT /F1 12 Tf 20 160 Td (Hidden layer) Tj ET EMC", content(2)))
                .stream("", content(3))
                .obj("<< /Type /OCG /Name (Optional text) >>")
                .build(),
        );
        let config = pdfcraft_render::RenderConfig { layers: Arc::new(vec![(10, 0, false)]), ..Default::default() };
        let mut control = pdfcraft_render::PageRenderer::new(bytes.clone(), Default::default());
        assert!(!control.selection_page(1, None).unwrap().0.find("Hidden layer").is_empty());
        let mut renderer = pdfcraft_render::PageRenderer::new(bytes.clone(), config.clone());
        let first = Arc::new(renderer.selection_page(0, None).unwrap().0);
        let last = Arc::new(renderer.selection_page(2, None).unwrap().0);
        let span = TextSpan { start: (0, first.find("Body 1")[0].start), end: (2, last.find("Body 3")[0].end - 1) };
        let job = DocumentCopyJob {
            pages: vec![CopyPage::Read(first, Vec::new()), CopyPage::ToRead, CopyPage::Read(last, Vec::new())],
            sizes: vec![[300., 400.]; 3],
            bottoms: vec![f32::INFINITY; 3],
            span: Some(span),
            bytes,
            config,
        };
        assert_eq!(job.text(&Cancel::new()).as_deref(), Some("Body 1\nChapter 2\nBody 2\nChapter 3\nBody 3"));
    }
}

use craft::host::queue::Priority;
// PLAN: needs the `platform-clipboard` feature on the `craft` dependency in crates/ui-egui/Cargo.toml (owner: pdf-hub-w1); `craft::platform::clipboard` exists only with it
use craft::platform::clipboard::{ClipboardImage, Flavor, HTML, RGBA8, TEXT, Written};

#[cfg(target_os = "linux")]
mod wayland;

use super::{CommentClip, DocId, DocView, DocumentCopyJob, PdfCraftApp, QuickTool, comments};
use crate::state::CopyStep;

/// The browser's clipboard: a page can't read it outside a paste event, so pastes arrive as events
/// ([`PdfCraftApp::offer_clip_content`]) and copies go out through egui's platform output, which
/// eframe's web runner hands to the page. Only text goes out; the browser takes no other flavour from
/// a canvas app.
#[cfg(target_arch = "wasm32")]
pub(super) fn web_clipboard(ctx: &egui::Context) -> craft::platform::clipboard::Clipboard {
    use craft::platform::clipboard::{Clipboard, ClipboardError, EventClipboard};
    let (pass, out, wake) = (ctx.clone(), ctx.clone(), ctx.clone());
    let events = EventClipboard::new(
        move || pass.cumulative_pass_nr(),
        move |flavors: &[Flavor]| {
            if flavors.is_empty() {
                // An empty write is a real clear: issue it so old system content cannot be mistaken
                // for this internal object transfer on the next paste.
                out.copy_text(String::new());
                return Ok(0);
            }
            let (index, text) = flavors.iter().enumerate().find(|(_, f)| f.mime == TEXT).ok_or(ClipboardError::NoFormat)?;
            out.copy_text(String::from_utf8_lossy(&text.data).into_owned());
            Ok(index)
        },
    )
    .with_wake(move || wake.request_repaint());
    Clipboard::new(events)
}

/// Why nothing can be copied out of the document: its security doesn't allow it (Table 22,
/// bit 5; #568).
pub(crate) fn copy_refused() -> &'static str {
    tl!("The document's security settings don't allow copying text and images")
}

pub(crate) fn print_refused() -> &'static str {
    tl!("The document's security settings don't allow printing")
}

/// What objects copied in Edit a PDF put on the system clipboard for other applications, so ⌘V
/// can tell whether it still holds that copy or something copied since: their text, or else the
/// first picture's pixels (a hash of them), or nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum ObjectClipMark {
    /// Copied objects that carry text, written as the copied text alone; `marker` is the
    /// per-copy marker put in the separate HTML flavor where the clipboard can carry it, so the
    /// plain text other applications read stays unchanged.
    Text { text: String, marker: Option<String> },
    /// The first picture's pixel hash and the per-copy marker written beside its image flavor as
    /// a hidden HTML comment: pixel equality alone does not prove the clipboard still holds this
    /// object transfer. `marker` is `None` on a clipboard that can carry only the image (the
    /// sandboxed Wayland window), where the clipboard's own last-write check identifies it.
    Picture { hash: u64, marker: Option<String> },
    /// The system clipboard holds a hidden marker for graphic-only copied objects, unique per
    /// copy so another tab's copy does not match it.
    Marker(String),
    #[default]
    None,
}

/// Outcome of writing the hidden text marker for an object transfer with no text or image.
enum MarkerWrite {
    /// The marker was written and confirmed readable.
    Verified(ObjectClipMark),
    /// The write succeeded but could not be confirmed; the clipboard changed.
    Unverified(ObjectClipMark),
    /// No write reached the clipboard.
    Failed,
}

/// Outcome of publishing a picture for an object transfer.
enum PictureCopy {
    /// The picture transfer is on the clipboard with the given identity.
    Published(ObjectClipMark),
    /// No picture write reached the clipboard.
    None,
    /// A picture write reached the clipboard but could not be verified; the mark identifies the
    /// transfer for a later restoration.
    Unverified(ObjectClipMark),
}

/// One image flavor of the raw system clipboard.
#[derive(Clone, Debug, PartialEq)]
struct SystemClipboardImage {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

/// The raw system clipboard's text and image flavors, kept together so a refusal restores both.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SystemClipboardContent {
    text: Option<String>,
    image: Option<SystemClipboardImage>,
    files: Option<Vec<std::path::PathBuf>>,
}

/// What a readable system clipboard held before a Cut.
#[derive(PartialEq)]
enum CutClipboard {
    /// It could be read and held no text or image.
    Empty,
    /// Its text and image flavors, to write back after a refused Cut.
    Content(SystemClipboardContent),
}

/// The raw system clipboard before a Cut, or a read failure that cannot be restored.
enum SystemClipboardSnapshot {
    Empty,
    Content(SystemClipboardContent),
    Failed,
}

/// A refused Cut whose clipboard write is still queued for the end of the pass and cannot be
/// read back yet. A later pass restores the previous clipboard if the cut transfer still owns it.
pub(crate) struct PendingCutRestore {
    cut_mark: ObjectClipMark,
    /// A refused picture-led transfer may leave only its image when the rich marker was dropped,
    /// so matching picture pixels can authorize the restore.
    allow_picture_pixels: bool,
    previous_system: CutClipboard,
    previous_html: Option<String>,
    previous_mark: ObjectClipMark,
}

/// The raw system clipboard content (including hidden object-transfer markers) when a
/// whole-document text copy started, so a delayed result does not overwrite a newer copy made by
/// another application or a graphic-only object transfer. A failed observation is distinct from
/// a confirmed empty clipboard.
#[derive(Clone, PartialEq)]
pub(crate) struct TextCopyClipboard {
    system: Option<SystemClipboardContent>,
    html: Option<String>,
    formats: Vec<String>,
    observed: bool,
}

/// Hidden text written for copied objects that have no text or picture of their own, so a paste
/// event still arrives; a later external copy replaces it and no longer matches.
pub(crate) const OBJECT_CLIP_MARKER: &str = "\u{200B}\u{2060}\u{200B}";

/// Whether `text` is a hidden object-transfer marker rather than text the user copied.
pub(crate) fn is_object_clip_marker(text: &str) -> bool {
    text.starts_with(OBJECT_CLIP_MARKER) && text.chars().all(|c| matches!(c, '\u{200B}' | '\u{200C}' | '\u{2060}'))
}

/// The pixels egui delivers for straight RGBA `rgba`: transparent pixels canonicalized and
/// premultiplied values rounded through egui's colour representation. Publishing and hashing use
/// these same bytes so a delivered picture still matches the copied bundle.
fn canonical_pixels(rgba: &[u8]) -> Vec<u8> {
    let mut canonical = Vec::with_capacity(rgba.len());
    for pixel in rgba.as_chunks::<4>().0 {
        let [r, g, b, a] = [pixel[0], pixel[1], pixel[2], pixel[3]];
        canonical.extend_from_slice(&egui::Color32::from_rgba_unmultiplied(r, g, b, a).to_srgba_unmultiplied());
    }
    if let Some(rest) = rgba.get(canonical.len()..) {
        canonical.extend_from_slice(rest);
    }
    canonical
}

fn picture_hash(width: usize, height: usize, rgba: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let canonical = canonical_pixels(rgba);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (width, height, canonical).hash(&mut h);
    h.finish()
}

fn html_object_text(text: &str, marker: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + marker.len() + 16);
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(ch),
        }
    }
    format!("<pre>{escaped}</pre><!--{marker}-->")
}

fn html_object_picture(width: u32, height: u32, rgba: &[u8], marker: &str) -> String {
    if let Ok(image) = craft_image_codecs::Image::from_u8(width, height, craft_image_codecs::ChannelLayout::Rgba, rgba.to_vec())
        && let Ok(png) = craft_image_codecs::encode(&image, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default())
    {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        return format!("<img alt=\"Copied image\" src=\"data:image/png;base64,{data}\"><!--{marker}-->");
    }
    format!("<p>Copied image</p><!--{marker}-->")
}

/// A fresh nonempty hidden marker for one object copy: the fixed zero-width base keeps browser
/// paste events arriving, and the per-copy suffix tells this app instance's copy apart from
/// another tab's.
/// Why a copy or cut of vector graphics is refused on a clipboard that can't carry their marker.
fn graphics_refusal(cut: bool) -> String {
    if cut {
        tl!("This artwork includes vector graphics that can't be cut and pasted on this clipboard").to_string()
    } else {
        tl!("This artwork includes vector graphics that can't be copied and pasted on this clipboard").to_string()
    }
}

fn unique_object_clip_marker() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = crate::platform::wall_time().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut marker = OBJECT_CLIP_MARKER.to_string();
    for value in [nanos, u128::from(sequence)] {
        marker.push('\u{2060}');
        for bit in (0..128).rev() {
            marker.push(if (value >> bit) & 1 == 1 { '\u{200B}' } else { '\u{200C}' });
        }
    }
    marker
}

/// The pixels of `image` for egui; `None` when its buffer isn't `width × height × 4` bytes.
fn color_image(image: &ClipboardImage) -> Option<egui::ColorImage> {
    let size = [usize::try_from(image.width).ok()?, usize::try_from(image.height).ok()?];
    let bytes = size[0].checked_mul(size[1])?.checked_mul(4)?;
    (bytes == image.rgba.len()).then(|| egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba))
}

impl PdfCraftApp {
    /// Use the window's selection seat for regular clipboard transfers under Wayland.
    #[cfg(target_os = "linux")]
    pub fn use_wayland_clipboard(&mut self, ctx: &egui::Context) {
        let (clipboard, markers, complete_restore) = wayland::clipboard(ctx);
        self.clipboard = clipboard;
        self.object_clip_markers = markers;
        self.clipboard_complete_restore = complete_restore;
    }

    /// Whether text and images may be copied out of document `id`; says why not when they may
    /// not. Reading aloud and accessibility tools don't ask (assistive technology may read
    /// anything, §7.6.4.2).
    pub(crate) fn may_copy(&mut self, id: DocId) -> bool {
        if self.session.get(id).is_none_or(pdfcraft_engine::Document::allows_copying) {
            return true;
        }
        self.notify(copy_refused().to_string());
        false
    }

    /// Offer the content delivered with the fired paste in the frame that runs it.
    pub(crate) fn offer_clip_content(&mut self, content: &craft::ui::runtime::commands::ClipContent) {
        let mut flavors = Vec::new();
        if let Some(text) = &content.text {
            flavors.push(Flavor::text(text.as_ref()));
        }
        if let Some(image) = &content.image
            && let (Ok(width), Ok(height)) = (u32::try_from(image.size[0]), u32::try_from(image.size[1]))
        {
            let mut data = Vec::new();
            data.extend_from_slice(&width.to_le_bytes());
            data.extend_from_slice(&height.to_le_bytes());
            data.extend(image.pixels.iter().flat_map(egui::Color32::to_srgba_unmultiplied));
            flavors.push(Flavor::new(RGBA8, data));
        }
        if !flavors.is_empty() {
            self.clipboard.offer_paste(flavors);
        }
    }

    /// Writes `text` to the clipboard; says why when it can't. Silent when automation's input is
    /// fenced off from the user's clipboard.
    pub(crate) fn put_text(&mut self, text: &str) -> bool {
        match self.clipboard.write_text(text) {
            Ok(_) => {
                self.pending_cut_restore = None;
                true
            }
            Err(e) => {
                if let Some(t) = e.text() {
                    self.notify(crate::i18n::platform_text(t));
                }
                false
            }
        }
    }

    /// A newer copy supersedes older whole-document copies, including results waiting for the clipboard.
    pub(crate) fn cancel_text_copies(&self) {
        self.text_copies.reprioritize(|_, _| None);
        while self.text_copies.try_recv().is_some() {}
    }

    /// Queues `job`, the copy of document `id`'s text: run whole on a lane, or a page read at a
    /// time when the app runs it itself ([`Self::drain_text_copies`]).
    fn submit_text_copy(&self, id: DocId, job: DocumentCopyJob) {
        let reads = if self.text_copies_inline { 1 } else { usize::MAX };
        self.text_copies.submit(id, Priority::BACKGROUND, move |cancel| job.run(cancel, reads).unwrap_or(CopyStep::Done(String::new())));
    }

    /// Takes the whole-document copies whose pages are read and puts their text on the clipboard.
    /// A text field's or an image's copy this frame, and the document closing, drop it instead
    /// (called at the end of the frame, so it sees this frame's copies). Without lanes (the web)
    /// it first runs the waiting copy for one page read; a copy with pages left goes on in the next
    /// pass, which the finished run's wake asks for. So a copy that reads one page at most
    /// reaches the clipboard in the pass of the Copy itself.
    pub(crate) fn drain_text_copies(&mut self, ctx: &egui::Context) {
        self.apply_pending_cut_restore();
        let copied = ctx.output(|o| o.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(_) | egui::OutputCommand::CopyImage(_))));
        let open = |views: &[crate::DocView], doc: &DocId| views.iter().any(|v| v.id == *doc);
        if self.text_copies_inline && !copied {
            self.text_copies.run_inline(1);
        }
        while let Some(done) = self.text_copies.try_recv() {
            let wanted = !copied && open(&self.views, &done.key);
            let witness = self.text_copy_clipboard.clone();
            let mut read_failed = false;
            let unchanged = match witness {
                Some(before) if before.observed && self.clipboard.readable_any_time() => {
                    let now = self.text_copy_clipboard_now();
                    if !now.observed {
                        // An unrelated representation became unreadable: the offer is unchanged
                        // when its formats are, so write the completed text instead of dropping it.
                        if now.formats == before.formats {
                            true
                        } else {
                            read_failed = true;
                            false
                        }
                    } else {
                        now == before
                    }
                }
                Some(before) => before.observed,
                None => true,
            };
            if read_failed {
                self.notify_error(tl!("The clipboard can't be read right now; nothing was copied").to_string());
            }
            match done.result {
                CopyStep::Done(text) if wanted && unchanged && !text.is_empty() => {
                    if let Some(clip) = &mut self.page_clipboard {
                        clip.superseded_by_clip = Some(crate::create_ui::Clip::Text(text.clone()));
                    }
                    if self.put_text(&text) {
                        self.pending_cut_restore = None;
                    }
                    self.text_copy_clipboard = None;
                }
                CopyStep::More(job) if wanted && unchanged => self.submit_text_copy(done.key, *job),
                CopyStep::Done(_) | CopyStep::More(_) => self.text_copy_clipboard = None,
            }
        }
        let views = &self.views;
        self.text_copies.reprioritize(|doc, priority| (!copied && open(views, doc)).then_some(priority));
    }

    /// Copy on the canvas: while preparing a form, the selected fields; with objects selected in
    /// Edit a PDF, those; with no text selected, the selected comments with their replies; else
    /// the text; else the selected image.
    pub(crate) fn copy_from_canvas(&mut self, ctx: &egui::Context, i: usize) -> bool {
        if self.views.get(i).is_some_and(|v| v.session.forms.focus.is_some() || v.organize) {
            return false;
        }
        if self.is_preparing()
            && let Some(names) = self.copy_selected_fields(i)
        {
            // A whole-document text copy still running would put its older text over the names.
            self.cancel_text_copies();
            return self.put_text(&names);
        }
        // Objects selected together in Edit a PDF take the copy.
        if self.quick_tool == QuickTool::EditText && self.views.get(i).is_some_and(|v| v.session.objects.count() > 0) {
            return self.copy_objects(ctx, i, false);
        }
        // A selection across pages still being read has no text yet, but is selected all the
        // same: its copy starts rather than copying the selected comments.
        let text_selected =
            self.views.get(i).is_some_and(|v| v.selection_waits_for_text().is_some() || v.selected_text().is_some_and(|t| !t.is_empty()));
        if !text_selected && self.copy_selected_comments(i) {
            return true;
        }
        if self.copy_selected_text(i) || self.copy_picked_image(i) {
            return true;
        }
        let Some(sel) = self.views.get(i).and_then(|v| v.session.image_selection.clone()) else { return false };
        let Some(id) = self.views.get(i).map(|v| v.id) else { return false };
        self.may_copy(id) && self.copy_page_image(sel.page, sel.index)
    }

    /// Prepare's Copy in view `i`: its selected fields, with their widgets' objects.
    fn copy_selected_fields(&mut self, i: usize) -> Option<String> {
        let view = self.views.get_mut(i)?;
        let form = self.session.get(view.id).map(|d| d.form.clone()).unwrap_or_default();
        crate::prepare::copy_selected(&mut view.session.prepare, &form)
    }

    /// Cut on the canvas: objects selected in Edit a PDF, else the selected image.
    pub(crate) fn cut_from_canvas(&mut self, ctx: &egui::Context, i: usize) -> bool {
        if self.views.get(i).is_some_and(|v| v.session.forms.focus.is_some() || v.organize) {
            return false;
        }
        if self.quick_tool == QuickTool::EditText && self.views.get(i).is_some_and(|v| v.session.objects.count() > 0) {
            return self.copy_objects(ctx, i, true);
        }
        if let Some(sel) = self.views.get(i).and_then(|v| v.session.image_selection.clone())
            && let Some(id) = self.views.get(i).map(|v| v.id)
            && self.may_copy(id)
        {
            return self.cut_page_image(ctx, sel.page, sel.index);
        }
        false
    }

    /// Paste on the canvas, in this order: the objects copied in Edit a PDF while the clipboard
    /// still holds their copy; a picture the clipboard holds; its text (XFDF is pasted as
    /// comments, and text beats an image the app only remembers); else the remembered image.
    pub(crate) fn paste_from_clipboard(&mut self, ctx: &egui::Context, i: usize) {
        self.paste_from_clipboard_with(ctx, i, None);
    }

    /// [`Self::paste_from_clipboard`], preferring content delivered with the paste event (`pasted`, F-89)
    /// over a fresh system-clipboard read so desktop `SystemClipboard` hosts still receive event payloads.
    pub(crate) fn paste_from_clipboard_with(&mut self, ctx: &egui::Context, i: usize, pasted: Option<&craft::ui::runtime::commands::ClipContent>) {
        self.paste_from_clipboard_at(ctx, i, pasted, None);
    }

    pub(crate) fn paste_from_clipboard_at(
        &mut self,
        ctx: &egui::Context,
        i: usize,
        pasted: Option<&craft::ui::runtime::commands::ClipContent>,
        at: Option<egui::Pos2>,
    ) {
        let target = at.and_then(|at| {
            let view = self.views.get(i)?;
            let doc = self.session.get(view.id)?;
            view.session.user_point_at(view.geometry(), &doc.info, at)
        });
        self.paste_from_clipboard_resolved(ctx, i, pasted, target);
    }

    /// Paste into a target already resolved to `(page, user-space point)`, so a delayed menu
    /// request keeps its own document and page instead of using whatever tab is active now.
    pub(crate) fn paste_from_clipboard_resolved(
        &mut self,
        ctx: &egui::Context,
        i: usize,
        pasted: Option<&craft::ui::runtime::commands::ClipContent>,
        target: Option<(usize, [f64; 2])>,
    ) {
        let Some(view) = self.views.get(i) else { return };
        if view.session.forms.focus.is_some() || view.organize {
            return;
        }
        self.active = Some(i);
        let page = target.map_or_else(|| self.views.get(i).map_or(0, |v| v.current()), |(page, _)| page);
        let delivered_text = pasted.and_then(|c| c.text.as_deref()).filter(|t| !t.is_empty()).map(str::to_owned);
        let delivered_image = pasted.and_then(|c| c.image.as_ref()).and_then(|img| {
            let (width, height) = (u32::try_from(img.size[0]).ok()?, u32::try_from(img.size[1]).ok()?);
            let mut rgba = Vec::with_capacity(img.pixels.len() * 4);
            rgba.extend(img.pixels.iter().flat_map(egui::Color32::to_srgba_unmultiplied));
            Some(ClipboardImage { width, height, rgba })
        });
        let received = delivered_text.is_some() || delivered_image.is_some();
        let text = delivered_text.or_else(|| {
            if !received && self.clipboard.has(&[TEXT]) { self.clipboard.read_text().ok().flatten().filter(|t| !t.is_empty()) } else { None }
        });
        let image = delivered_image.or_else(|| if received { None } else { self.clipboard.read_image().ok().flatten() });
        let object_marker = (self.quick_tool == QuickTool::EditText && self.object_clipboard.is_some())
            .then(|| self.clipboard.read(&[HTML]).ok().flatten().and_then(|flavor| String::from_utf8(flavor.data).ok()))
            .flatten();
        // Prepare a form keeps Paste for its fields: anything else on the clipboard pastes nothing.
        if self.is_preparing() {
            self.paste_fields(i, text.as_deref());
            return;
        }
        if self.quick_tool == QuickTool::EditText
            && self.object_clipboard.is_some()
            && self.pastes_objects(text.as_deref(), image.as_ref(), object_marker.as_deref(), ctx.cumulative_pass_nr())
        {
            self.paste_objects(ctx, i, page, target.map(|(_, at)| at));
            return;
        }
        if let Some(image) = image {
            match color_image(&image) {
                // PLAN: assumed `paste_received_image(page, &egui::ColorImage) -> bool` (pdf-edit-w7)
                Some(pixels) => {
                    self.paste_received_image_at(ctx, page, &pixels, target.map(|(_, at)| at));
                }
                None => self.notify_error("the clipboard image is empty, malformed or exceeds size limits"),
            }
            return;
        }
        // An explicit empty paste can fall back to the app's copied comments, after object and
        // image precedence has been resolved using the actual clipboard contents.
        let text = pasted.and_then(|c| c.text.as_deref()).filter(|t| t.is_empty()).map(str::to_owned).or(text);
        if let Some(text) = text {
            if !text.is_empty() {
                self.last_copied_image = None;
                self.last_copied_file = None;
            }
            if self.paste_comment_text(ctx, i, text) {
                return;
            }
        }
        self.paste_image(ctx, page, None);
    }

    /// Paste while preparing a form: the fields Copy took, when the clipboard still holds their
    /// copy (`text`), they still exist, and the document may be changed.
    fn paste_fields(&mut self, i: usize, text: Option<&str>) {
        let Some(view) = self.views.get_mut(i) else { return };
        let Some(doc) = self.session.get(view.id) else { return };
        if !crate::prepare::pastes_fields(&view.session.prepare, text) || !doc.allows_modification() {
            return;
        }
        if let Some(edit) = crate::prepare::paste_copied(view, &doc.form, &doc.info.pages) {
            view.session.pending_edit = Some(edit);
        }
    }

    /// The system clipboard's raw content, including a hidden object-transfer marker, so a
    /// refused Cut can restore a previous graphic-only transfer exactly. Whitespace-only text is
    /// preserved here; a failed read is reported apart from a confirmed empty clipboard.
    fn snapshot_system_clipboard(&mut self) -> SystemClipboardSnapshot {
        let formats_before = self.clipboard.formats();
        let text = match self.clipboard.read(&[TEXT]) {
            Ok(Some(flavor)) => match String::from_utf8(flavor.data) {
                Ok(text) => Some(text),
                Err(_) => return SystemClipboardSnapshot::Failed,
            },
            Ok(None) => None,
            Err(_) => return SystemClipboardSnapshot::Failed,
        };
        let image = match self.clipboard.read_image() {
            Ok(Some(image)) => Some(SystemClipboardImage { width: image.width as usize, height: image.height as usize, rgba: image.rgba }),
            Ok(None) => None,
            Err(_) => return SystemClipboardSnapshot::Failed,
        };
        let files = match self.clipboard.read_files() {
            Ok(files) => files,
            Err(_) => return SystemClipboardSnapshot::Failed,
        };
        // Another owner changed the clipboard between the reads: the flavors are not one offer.
        if formats_before != self.clipboard.formats() {
            return SystemClipboardSnapshot::Failed;
        }
        if text.is_none() && image.is_none() && files.is_none() {
            SystemClipboardSnapshot::Empty
        } else {
            SystemClipboardSnapshot::Content(SystemClipboardContent { text, image, files })
        }
    }

    /// A rollback snapshot that is not mixed across offers. The platform reads formats one at a
    /// time, so two consecutive full reads must agree: a same-format offer change between the
    /// primary reads and HTML cannot then pass as one owner's clipboard.
    fn capture_restorable_clipboard(&mut self) -> Option<(CutClipboard, Option<String>)> {
        fn once(app: &mut PdfCraftApp) -> Option<(CutClipboard, Option<String>)> {
            let system = match app.snapshot_system_clipboard() {
                SystemClipboardSnapshot::Empty => CutClipboard::Empty,
                SystemClipboardSnapshot::Content(clip) => CutClipboard::Content(clip),
                SystemClipboardSnapshot::Failed => return None,
            };
            let html = match app.clipboard.read(&[HTML]) {
                Ok(Some(flavor)) => Some(String::from_utf8(flavor.data).ok()?),
                Ok(None) => None,
                Err(_) => return None,
            };
            Some((system, html))
        }
        let first = once(self)?;
        let second = once(self)?;
        (first == second).then_some(first)
    }

    /// Copy in Edit a PDF with objects selected together: copy them for Paste in any open
    /// document, and put their text (or else their first picture) on the system clipboard for
    /// other applications. A cut then deletes them, as one undo step.
    pub(crate) fn copy_objects(&mut self, ctx: &egui::Context, i: usize, cut: bool) -> bool {
        self.apply_pending_cut_restore();
        let Some(id) = self.views.get(i).map(|v| v.id) else { return false };
        if !self.may_copy(id) {
            return false;
        }
        let Some(doc) = self.session.get(id) else { return false };
        if self.views.get(i).is_some_and(|v| v.session.pending_edit.is_some()) {
            return false;
        }
        let had_selection = self.views.get(i).is_some_and(|v| v.session.objects.count() > 0);
        if let Some(view) = self.views.get_mut(i) {
            view.session.objects.prepare(doc, true);
        }
        let Some((page, targets)) = self.views.get(i).and_then(|v| v.session.objects.current_selection(doc)) else {
            if had_selection {
                self.notify_error(tl!("The selection is out of date; select the objects again").to_string());
            }
            return false;
        };
        if cut && !doc.allows_modification() {
            self.notify_error(tl!("The document's security settings don't allow this change"));
            return false;
        }
        let clip = match doc.copy_objects(page, &targets) {
            Ok(clip) => clip,
            Err(e) => {
                self.notify_error(e);
                return false;
            }
        };
        let previous_bundle = self.object_clipboard.clone();
        let previous_mark = self.object_clip_mark.clone();
        let previous_last_image = self.last_copied_image.clone();
        let previous_last_file = self.last_copied_file.clone();
        let text = clip.text();
        let has_graphics = clip.objects().iter().any(|o| o.target.kind == pdfcraft_engine::ObjectKind::Graphic);
        // Graphics carried beside text need a transfer marker that survives on the system clipboard:
        // without it a Cut cannot be pasted back and a Copy would report success for a bundle that
        // internal Paste refuses. Check before writing so a refused operation leaves the clipboard
        // untouched, including an event-backed clipboard that cannot be read back or restored.
        if !text.is_empty() && has_graphics && !(self.object_clip_markers && self.clipboard.readable_any_time()) {
            let message = graphics_refusal(cut);
            self.notify_error(message);
            return false;
        }
        let picture =
            clip.objects().iter().find(|o| o.target.kind == pdfcraft_engine::ObjectKind::Image && o.content_type == "image").map(|o| o.target.index);
        // A rich picture write can reach the system clipboard before its fallback writes fail, and a
        // hidden-marker write replaces the clipboard before it can be verified, so a picture or
        // marker-only copy needs the same rollback snapshot as a Cut or a graphic transfer.
        let snapshot = cut || has_graphics || text.is_empty();
        if snapshot && self.pending_cut_restore.is_some() {
            self.notify_error(
                tl!("The clipboard couldn't be restored after the previous operation; try again once the clipboard can be read").to_string(),
            );
            return false;
        }
        let (mut previous_system, mut previous_html, readable_before) = if snapshot {
            let readable = self.clipboard.readable_any_time();
            let unreadable = if cut {
                tl!("The clipboard can't be read right now; nothing was cut")
            } else {
                tl!("The clipboard can't be read right now; nothing was copied")
            };
            if !readable {
                (None, None, false)
            } else {
                let Some((system, html)) = self.capture_restorable_clipboard() else {
                    self.notify_error(unreadable.to_string());
                    return false;
                };
                (Some(system), html, true)
            }
        } else {
            (None, None, false)
        };
        if snapshot && !self.settle_unrestorable_snapshot(cut, has_graphics, &mut previous_system, &mut previous_html) {
            return false;
        }
        // An older whole-document text copy must not publish over this object transfer, even when
        // a Cut is refused after publishing and its bundle is kept without a snapshot to restore.
        self.cancel_text_copies();
        let mark = if !text.is_empty() {
            let normalized = text.replace("\r\n", "\n");
            if self.object_clip_markers && self.clipboard.readable_any_time() {
                let marker = unique_object_clip_marker();
                let html = html_object_text(&text, &marker);
                let flavors = [Flavor::text(text.as_str()), Flavor::new(HTML, html.into_bytes())];
                let written = self.clipboard.write(&flavors);
                // Graphics need the marker to survive: never fall back to plain text, which would
                // displace the previous clipboard only to be refused below.
                if has_graphics && !matches!(written, Ok(Written::Written)) {
                    let message = graphics_refusal(cut);
                    if written.is_err() {
                        // Nothing was written: the clipboard is as it was.
                        self.notify_error(message);
                    } else {
                        // Queued or fenced: the clipboard may change, so restore the old item
                        // once its ownership can be observed.
                        let attempted = ObjectClipMark::Text { text: normalized, marker: Some(marker) };
                        self.refuse_unverified_transfer(&message, attempted, previous_system, previous_html, previous_mark, previous_bundle);
                    }
                    return false;
                }
                if matches!(written, Ok(Written::Written)) {
                    let preserved = self
                        .clipboard
                        .read(&[HTML])
                        .ok()
                        .flatten()
                        .and_then(|flavor| String::from_utf8(flavor.data).ok())
                        .is_some_and(|html| html.contains(&marker));
                    ObjectClipMark::Text { text: normalized, marker: preserved.then_some(marker) }
                } else {
                    if !self.put_text(&text) {
                        return false;
                    }
                    ObjectClipMark::Text { text: normalized, marker: None }
                }
            } else {
                if !self.put_text(&text) {
                    return false;
                }
                ObjectClipMark::Text { text: normalized, marker: None }
            }
        } else if let Some(index) = picture {
            match self.copy_objects_picture(ctx, id, page, index) {
                Ok(PictureCopy::Published(mark)) => mark,
                Ok(PictureCopy::None) => match self.object_clip_marker_fallback() {
                    // An event-backed clipboard or an unverified image-only write can't identify
                    // this transfer as an image: write a hidden text marker so internal paste
                    // still recognizes the object transfer, and say that other applications
                    // cannot paste the image.
                    MarkerWrite::Verified(mark) => {
                        self.notify(
                            tl!("The objects were copied for pasting inside PdfCraft; the image can't be copied for other applications").to_string(),
                        );
                        mark
                    }
                    MarkerWrite::Unverified(attempted) => {
                        let message = if cut {
                            tl!("The clipboard can't be read right now; nothing was cut")
                        } else {
                            tl!("The clipboard can't be read right now; nothing was copied")
                        };
                        self.refuse_unverified_transfer(message, attempted, previous_system, previous_html, previous_mark, previous_bundle);
                        return false;
                    }
                    MarkerWrite::Failed => return false,
                },
                Ok(PictureCopy::Unverified(picture)) => match self.object_clip_marker_fallback() {
                    MarkerWrite::Verified(mark) => {
                        self.notify(
                            tl!("The objects were copied for pasting inside PdfCraft; the image can't be copied for other applications").to_string(),
                        );
                        mark
                    }
                    MarkerWrite::Unverified(attempted) => {
                        let message = if cut {
                            tl!("The clipboard can't be read right now; nothing was cut")
                        } else {
                            tl!("The clipboard can't be read right now; nothing was copied")
                        };
                        self.refuse_unverified_transfer(message, attempted, previous_system, previous_html, previous_mark, previous_bundle);
                        return false;
                    }
                    MarkerWrite::Failed => {
                        let message = if cut {
                            tl!("The clipboard can't be read right now; nothing was cut")
                        } else {
                            tl!("The clipboard can't be read right now; nothing was copied")
                        };
                        self.refuse_unverified_transfer(message, picture, previous_system, previous_html, previous_mark, previous_bundle);
                        return false;
                    }
                },
                Err(e) => {
                    self.notify_fmt("Couldn't copy the image: {e}", &[("e", &e)]);
                    return false;
                }
            }
        } else {
            // Nothing text or image-based goes to the system clipboard: write a hidden marker so a
            // later paste event is delivered and can still recognize this object transfer. If
            // writing fails, report failure without storing the new clipboard state or cutting.
            match self.object_clip_marker_fallback() {
                MarkerWrite::Verified(mark) => mark,
                MarkerWrite::Unverified(attempted) => {
                    let message = if cut {
                        tl!("The clipboard can't be read right now; nothing was cut")
                    } else {
                        tl!("The clipboard can't be read right now; nothing was copied")
                    };
                    self.refuse_unverified_transfer(message, attempted, previous_system, previous_html, previous_mark, previous_bundle);
                    return false;
                }
                MarkerWrite::Failed => return false,
            }
        };
        // A Cut with vector graphics must leave a transfer that Paste recognizes: a plain text
        // mark without a marker cannot recover graphics, and replacing the published text with a
        // hidden marker would break the external text contract. Restore the previous clipboard
        // and refuse the Cut before deleting anything.
        if has_graphics && matches!(&mark, ObjectClipMark::Text { marker: None, .. }) {
            let message = graphics_refusal(cut);
            self.refuse_unverified_transfer(&message, mark, previous_system, previous_html, previous_mark, previous_bundle);
            return false;
        }
        self.object_clip_mark = mark;
        self.pending_cut_restore = None;
        self.object_clipboard = Some(pdfcraft_engine::ObjectClipboard::new(clip));
        // Pages copied earlier in Organize are older than this copy now.
        if let Some(pages) = self.page_clipboard.as_mut() {
            pages.superseded_by_objects = true;
        }
        if cut {
            let cut_mark = self.object_clip_mark.clone();
            let deleted = pdfcraft_engine::Edit::delete_objects(page, targets).is_some_and(|delete| self.apply_edit(ctx, delete));
            if !deleted {
                self.last_copied_image = previous_last_image;
                self.last_copied_file = previous_last_file;
                // A refused deletion must not leave the new transfer on either clipboard, but the
                // compensating write can only touch the clipboard if the failed Cut still owns it:
                // another application may have copied something newer while the edit was refused.
                if let Some(previous) = previous_system {
                    let readable = self.clipboard.readable_any_time();
                    self.object_clipboard = previous_bundle;
                    self.object_clip_mark = previous_mark.clone();
                    let pending =
                        PendingCutRestore { cut_mark, allow_picture_pixels: false, previous_system: previous, previous_html, previous_mark };
                    if readable {
                        let holds = self.clipboard_holds_mark(&pending.cut_mark);
                        match holds {
                            Some(true) => {
                                let restored =
                                    self.restore_system_clipboard(&pending.previous_system, pending.previous_html.as_deref(), &pending.previous_mark);
                                if !restored || !self.clipboard.readable_any_time() {
                                    self.pending_cut_restore = Some(pending);
                                }
                            }
                            None => self.pending_cut_restore = Some(pending),
                            Some(false) => {}
                        }
                    } else if readable_before {
                        self.pending_cut_restore = Some(pending);
                    }
                }
                // When the clipboard was unreadable before the Cut there is no snapshot to restore
                // or retry: keep the attempted bundle and its mark matching the system payload.
                return false;
            }
            self.cancel_text_copies();
        }
        true
    }

    /// Where the backend can't put back the saved clipboard, refuses a Cut or a graphics transfer,
    /// whose rollback is essential, and drops the snapshot of any other Copy: without it a failed
    /// write is refused and reported, and no compensating write is queued that this backend could
    /// never perform. `false` when the operation was refused.
    fn settle_unrestorable_snapshot(
        &mut self,
        cut: bool,
        has_graphics: bool,
        previous_system: &mut Option<CutClipboard>,
        previous_html: &mut Option<String>,
    ) -> bool {
        let unrestorable = !self.clipboard_complete_restore
            && previous_system.as_ref().is_some_and(|previous| !Self::snapshot_restorable_as_single(previous, previous_html.as_deref()));
        if !unrestorable {
            return true;
        }
        if !cut && !has_graphics {
            *previous_system = None;
            *previous_html = None;
            return true;
        }
        let message = if cut {
            tl!("The current clipboard can't be restored by this window; nothing was cut")
        } else {
            tl!("The current clipboard can't be restored by this window; nothing was copied")
        };
        self.notify_error(message.to_string());
        false
    }

    /// A picture copied with objects: its image flavor plus, where the clipboard supports it, an
    /// HTML flavor carrying the image and a hidden marker that identifies this transfer. Where the
    /// rich offer is unavailable, publishes the image alone and verifies this app's last write so
    /// other applications still get the image while internal paste keeps the transfer identity.
    /// `Ok(None)` when no verified image could be published (event-backed clipboard, failed rich
    /// offer and image-only write, unreadable marker, or unverified last write), so the caller
    /// writes a hidden text marker and says that only internal paste is available. `Err` reports
    /// a failed pixel read.
    fn copy_objects_picture(&mut self, ctx: &egui::Context, id: DocId, page: usize, index: usize) -> Result<PictureCopy, String> {
        let readable_before = self.clipboard.readable_any_time();
        let Some(pixels) = self.session.get(id).map(|doc| doc.page_image_rgba(page, index)) else {
            return Ok(PictureCopy::None);
        };
        let (w, h, rgba) = pixels.map_err(|e| e.to_string())?;
        let canonical = canonical_pixels(&rgba);
        let hash = picture_hash(w as usize, h as usize, &canonical);
        let image = ClipboardImage { width: w, height: h, rgba: canonical.clone() };
        let mark = if self.object_clip_markers {
            let marker = unique_object_clip_marker();
            // Keep the image flavor first for other applications, and put the image with the
            // marker in the HTML flavor: pixel equality alone never recovers an old object bundle.
            let html = html_object_picture(w, h, &canonical, &marker);
            let rich_written = matches!(self.clipboard.write(&[Flavor::rgba8(&image), Flavor::new(HTML, html.into_bytes())]), Ok(Written::Written));
            // A write that published the image without keeping a readable marker cannot be
            // recovered by `is_ours` (it matches only image-only writes). Try an image-only write
            // whose identity this app can verify before using the hidden-marker fallback.
            let preserved = rich_written
                && self
                    .clipboard
                    .read(&[HTML])
                    .ok()
                    .flatten()
                    .and_then(|flavor| String::from_utf8(flavor.data).ok())
                    .is_some_and(|html| html.contains(&marker));
            if preserved {
                ObjectClipMark::Picture { hash, marker: Some(marker) }
            } else if self.publish_objects_picture(&image) {
                ObjectClipMark::Picture { hash, marker: None }
            } else if rich_written {
                return Ok(PictureCopy::Unverified(ObjectClipMark::Picture { hash, marker: Some(marker) }));
            } else {
                return Ok(PictureCopy::None);
            }
        } else if self.publish_objects_picture(&image) {
            // The sandboxed Wayland window exports only the image flavor. Keep the image for
            // other applications and let the clipboard's last-write identity check stand in for
            // the marker when this app pastes the bundle back.
            ObjectClipMark::Picture { hash, marker: None }
        } else {
            return Ok(PictureCopy::None);
        };
        self.object_clip_queued_pass = (readable_before && !self.clipboard.readable_any_time()).then(|| ctx.cumulative_pass_nr());
        self.last_copied_file = None;
        self.last_copied_image = Some((w, h, canonical));
        self.notify_fmt("The image has been copied ({w} × {h} pixels)", &[("w", &w.to_string()), ("h", &h.to_string())]);
        Ok(PictureCopy::Published(mark))
    }

    /// Writes the image alone with canonical pixels (the bytes egui delivers on Paste) and checks
    /// that the clipboard still identifies it as this app's last write, so internal paste can avoid
    /// a marker without losing image paste elsewhere.
    fn publish_objects_picture(&mut self, image: &ClipboardImage) -> bool {
        let canonical = ClipboardImage { width: image.width, height: image.height, rgba: canonical_pixels(&image.rgba) };
        matches!(self.clipboard.write_image(&canonical), Ok(Written::Written))
    }

    /// Writes a hidden text marker for an object transfer whose clipboard can't carry another
    /// flavor, distinguishing a failed write from a successful write that could not be verified.
    fn object_clip_marker_fallback(&mut self) -> MarkerWrite {
        let marker = unique_object_clip_marker();
        // A fenced automation write must not look like a published marker.
        match self.clipboard.write_text(&marker) {
            Ok(Written::Written) => {}
            Ok(Written::Fenced) => return MarkerWrite::Failed,
            Err(e) => {
                if let Some(t) = e.text() {
                    self.notify(crate::i18n::platform_text(t));
                }
                return MarkerWrite::Failed;
            }
        }
        // Where a write publishes synchronously and the clipboard can be read back now, require
        // the marker to be there before cutting. A queued Wayland window write publishes later.
        if self.clipboard.readable_any_time() && self.clipboard.read_text().ok().flatten().as_deref() != Some(marker.as_str()) {
            return MarkerWrite::Unverified(ObjectClipMark::Marker(marker));
        }
        MarkerWrite::Verified(ObjectClipMark::Marker(marker))
    }

    /// Refuses an object transfer whose clipboard write could not be verified, restoring the
    /// previous internal bundle and the saved system clipboard when the new write still owns it.
    fn refuse_unverified_transfer(
        &mut self,
        message: &str,
        attempted: ObjectClipMark,
        previous_system: Option<CutClipboard>,
        previous_html: Option<String>,
        previous_mark: ObjectClipMark,
        previous_bundle: Option<pdfcraft_engine::ObjectClipboard>,
    ) {
        self.object_clipboard = previous_bundle;
        self.object_clip_mark = previous_mark.clone();
        self.notify_error(message.to_string());
        if let Some(previous) = previous_system {
            let pending =
                PendingCutRestore { cut_mark: attempted, allow_picture_pixels: true, previous_system: previous, previous_html, previous_mark };
            match self.pending_cut_holds(&pending) {
                Some(true) => {
                    let restored = self.restore_system_clipboard(&pending.previous_system, pending.previous_html.as_deref(), &pending.previous_mark);
                    if !restored || !self.clipboard.readable_any_time() {
                        self.pending_cut_restore = Some(pending);
                    }
                }
                None => self.pending_cut_restore = Some(pending),
                Some(false) => {}
            }
        }
    }

    /// What the system clipboard holds now, for comparing a whole-document text copy against the
    /// clipboard it started over.
    fn text_copy_clipboard_now(&mut self) -> TextCopyClipboard {
        // Raw content, unfiltered: a graphic-only object transfer leaves only its hidden marker,
        // which must still differ from an empty clipboard so a delayed text copy cannot replace it.
        let formats = self.clipboard.formats();
        let system = match self.snapshot_system_clipboard() {
            SystemClipboardSnapshot::Content(clip) => Some(clip),
            SystemClipboardSnapshot::Empty => None,
            SystemClipboardSnapshot::Failed => {
                return TextCopyClipboard { system: None, html: None, formats, observed: false };
            }
        };
        let html = match self.clipboard.read(&[HTML]) {
            Ok(Some(flavor)) => match String::from_utf8(flavor.data) {
                Ok(html) => Some(html),
                Err(_) => return TextCopyClipboard { system, html: None, formats, observed: false },
            },
            Ok(None) => None,
            Err(_) => return TextCopyClipboard { system, html: None, formats, observed: false },
        };
        TextCopyClipboard { system, html, formats, observed: true }
    }

    /// Whether the backend can put back this snapshot as the one-flavor offer a focused window
    /// can publish again: text alone or an image alone, with no HTML or files beside it.
    fn snapshot_restorable_as_single(previous: &CutClipboard, previous_html: Option<&str>) -> bool {
        if previous_html.is_some() {
            return false;
        }
        match previous {
            CutClipboard::Empty => true,
            CutClipboard::Content(content) => content.files.is_none() && (content.text.is_some() ^ content.image.is_some()),
        }
    }

    /// Restores the clipboard saved before a refused Cut, including any HTML flavor that was
    /// present. Returns whether the compensating write was accepted.
    fn restore_system_clipboard(&mut self, previous: &CutClipboard, previous_html: Option<&str>, _previous_mark: &ObjectClipMark) -> bool {
        if !self.clipboard_complete_restore && !Self::snapshot_restorable_as_single(previous, previous_html) {
            return false;
        }
        let content = match previous {
            CutClipboard::Empty => {
                return if let Some(html) = previous_html {
                    matches!(self.clipboard.write(&[Flavor::new(HTML, html.as_bytes().to_vec())]), Ok(Written::Written))
                } else {
                    matches!(self.clipboard.write(&[]), Ok(Written::Written))
                };
            }
            CutClipboard::Content(content) => content,
        };
        let image = match &content.image {
            Some(image) => {
                let (Ok(width), Ok(height)) = (u32::try_from(image.width), u32::try_from(image.height)) else {
                    return false;
                };
                Some(ClipboardImage { width, height, rgba: image.rgba.clone() })
            }
            None => None,
        };
        if content.text.is_some() && image.is_none() && previous_html.is_none() && content.files.is_none() {
            return matches!(self.clipboard.write_text(content.text.as_deref().unwrap_or_default()), Ok(Written::Written));
        }
        if content.text.is_none() && content.image.is_some() && previous_html.is_none() && content.files.is_none() {
            return image.is_some_and(|image| matches!(self.clipboard.write_image(&image), Ok(Written::Written)));
        }
        let mut flavors: Vec<Flavor> = Vec::new();
        if let Some(text) = &content.text {
            flavors.push(Flavor::text(text.as_str()));
        }
        if let Some(image) = &image {
            flavors.push(Flavor::rgba8(image));
        }
        if let Some(files) = &content.files {
            flavors.push(Flavor::files(files));
        }
        if let Some(html) = previous_html {
            flavors.push(Flavor::new(HTML, html.as_bytes().to_vec()));
        }
        if flavors.is_empty() {
            matches!(self.clipboard.write(&[]), Ok(Written::Written))
        } else {
            matches!(self.clipboard.write(&flavors), Ok(Written::Written))
        }
    }

    /// Restores a refused Cut's previous clipboard once its queued write is readable and still
    /// owns the clipboard; another application's newer copy is left alone. A failed write stays
    /// pending while the refused Cut still owns the clipboard.
    pub(crate) fn apply_pending_cut_restore(&mut self) {
        if self.pending_cut_restore.is_none() || !self.clipboard.readable_any_time() {
            return;
        }
        let Some(pending) = self.pending_cut_restore.take() else { return };
        match self.pending_cut_holds(&pending) {
            None => {
                self.pending_cut_restore = Some(pending);
                return;
            }
            Some(false) => return,
            Some(true) => {}
        }
        let restored = self.restore_system_clipboard(&pending.previous_system, pending.previous_html.as_deref(), &pending.previous_mark);
        if restored && self.clipboard.readable_any_time() {
            // Keep a running text Copy's starting witness: reading the restored clipboard here
            // would replace it and let the job later overwrite an external successor.
        } else if !restored || self.clipboard.readable_any_time() {
            if self.pending_cut_holds(&pending) != Some(false) {
                self.pending_cut_restore = Some(pending);
            }
        } else {
            // The restore was queued for a later pass; keep the obligation until it is readable.
            self.pending_cut_restore = Some(pending);
        }
    }

    /// Ownership of a refused transfer's clipboard write: a picture mark whose HTML marker was
    /// dropped still owns the clipboard while its image pixels remain current.
    fn pending_cut_holds(&mut self, pending: &PendingCutRestore) -> Option<bool> {
        match self.clipboard_holds_mark(&pending.cut_mark) {
            Some(false) if pending.allow_picture_pixels => match &pending.cut_mark {
                ObjectClipMark::Picture { hash, marker: Some(_) } => {
                    if !self.clipboard.readable_any_time() {
                        return None;
                    }
                    let matches_pixels = match self.clipboard.read_image() {
                        Ok(Some(image)) => picture_hash(image.width as usize, image.height as usize, &image.rgba) == *hash,
                        Ok(None) => false,
                        Err(_) => return None,
                    };
                    // The pixels alone are not authority: another owner can offer the same
                    // picture with other formats. Require this app's last-write ownership too.
                    Some(matches_pixels && self.clipboard.holds_ours())
                }
                _ => Some(false),
            },
            holds => holds,
        }
    }

    /// Whether the system clipboard still holds the transfer described by `mark`, so a
    /// compensating write after a refused Cut cannot overwrite another application's newer copy.
    /// `None` when the clipboard can't be read right now; the caller keeps the restoration pending
    /// and retries instead of treating a read failure as another owner's copy.
    fn clipboard_holds_mark(&mut self, mark: &ObjectClipMark) -> Option<bool> {
        if !self.clipboard.readable_any_time() {
            return None;
        }
        match mark {
            ObjectClipMark::Text { text, marker } => {
                let current = match self.clipboard.read_text() {
                    Ok(Some(text)) => text.replace("\r\n", "\n"),
                    Ok(None) => return Some(false),
                    Err(_) => return None,
                };
                if current.as_str() != text.as_str() {
                    return Some(false);
                }
                match marker {
                    Some(marker) => Some(match self.clipboard.read(&[HTML]) {
                        Ok(Some(flavor)) => String::from_utf8(flavor.data).is_ok_and(|html| html.contains(marker.as_str())),
                        Ok(None) => false,
                        Err(_) => return None,
                    }),
                    // Without a preserved marker, text equality does not show who owns the
                    // clipboard now (another application may have copied the same text): require
                    // the backend to confirm current ownership as well as this app's last write,
                    // and refuse the compensating write when the backend cannot tell.
                    None => Some(self.clipboard.backend_mut().owns() == Some(true) && self.clipboard.holds_ours()),
                }
            }
            ObjectClipMark::Picture { hash, marker } => {
                let image = match self.clipboard.read_image() {
                    Ok(Some(image)) => image,
                    Ok(None) => return Some(false),
                    Err(_) => return None,
                };
                if picture_hash(image.width as usize, image.height as usize, &image.rgba) != *hash {
                    return Some(false);
                }
                match marker {
                    Some(marker) => Some(match self.clipboard.read(&[HTML]) {
                        Ok(Some(flavor)) => String::from_utf8(flavor.data).is_ok_and(|html| html.contains(marker.as_str())),
                        Ok(None) => false,
                        Err(_) => return None,
                    }),
                    // Pixel equality with this app's last write does not show who owns the
                    // clipboard now: require the backend to confirm current ownership before a
                    // compensating write, and refuse it when the backend cannot tell.
                    None => Some(self.clipboard.backend_mut().owns() == Some(true) && self.clipboard.holds_ours()),
                }
            }
            ObjectClipMark::Marker(marker) => match self.clipboard.read_text() {
                Ok(Some(text)) => Some(text.as_str() == marker.as_str()),
                Ok(None) => Some(false),
                Err(_) => None,
            },
            ObjectClipMark::None => Some(false),
        }
    }

    /// Whether Paste's `text` and `image` (what the clipboard holds, if anything) are the objects
    /// copied in Edit a PDF, rather than something copied since, here or in another application.
    fn pastes_objects(&self, text: Option<&str>, image: Option<&ClipboardImage>, marker: Option<&str>, current_pass: u64) -> bool {
        // An event-backed clipboard publishes asynchronously and cannot be read back: an empty
        // paste may be the pending transfer whose publication did not reach the page yet. A
        // readable desktop clipboard must still hold this transfer's exact text or marker.
        let event_backed = !self.clipboard.readable_any_time();
        match &self.object_clip_mark {
            ObjectClipMark::Text { text: copied, marker: copied_marker } => {
                image.is_none()
                    && match text {
                        Some(text) => {
                            text.replace("\r\n", "\n") == *copied
                                && match copied_marker {
                                    Some(expected) => marker.is_some_and(|marker| marker.contains(expected)),
                                    // Without a preserved marker an external copy of the same text is
                                    // indistinguishable from this transfer; only bundles the merge
                                    // base could replay (text and images, no inline graphics) match.
                                    None => !self.object_clipboard.as_ref().is_some_and(|clipboard| {
                                        clipboard.clip().objects().iter().any(|o| o.target.kind == pdfcraft_engine::ObjectKind::Graphic)
                                    }),
                                }
                        }
                        None => false,
                    }
            }
            ObjectClipMark::Picture { hash, marker: copied } => {
                text.is_none_or(str::is_empty)
                    && image.is_some_and(|image| {
                        let matches_pixels = picture_hash(image.width as usize, image.height as usize, &image.rgba) == *hash;
                        match copied {
                            Some(copied) => matches_pixels && marker.is_some_and(|marker| marker.contains(copied)),
                            None => {
                                matches_pixels
                                    && (self.clipboard.is_ours(image)
                                        || (event_backed && !self.object_clip_queued_pass.is_some_and(|pass| pass == current_pass)))
                            }
                        }
                    })
            }
            ObjectClipMark::Marker(marker) => image.is_none() && text == Some(marker.as_str()),
            ObjectClipMark::None => false,
        }
    }

    /// Paste in Edit a PDF: the copied objects onto `page` of tab `i`, as page content
    /// that draws the same (one undo step), and selected.
    pub(crate) fn paste_objects(&mut self, ctx: &egui::Context, i: usize, page: usize, at: Option<[f64; 2]>) -> bool {
        let Some(id) = self.views.get(i).map(|v| v.id) else { return false };
        let (Some(doc), Some(clipboard)) = (self.session.get(id), self.object_clipboard.as_mut()) else { return false };
        if !doc.allows_modification() {
            self.notify_error(tl!("The document's security settings don't allow this change"));
            return false;
        }
        let pasted_objects = clipboard.clip().objects().to_vec();
        let source_crop = clipboard.clip().source_crop();
        let pasted_graphics: Vec<[f64; 4]> =
            pasted_objects.iter().filter_map(|o| (o.target.kind == pdfcraft_engine::ObjectKind::Graphic).then_some(o.rect)).collect();
        let contains_graphic = !pasted_graphics.is_empty();
        let page_crop = doc.info.pages.get(page).map(|p| p.crop.map(f64::from));
        let before = doc.editable_objects(page).unwrap_or_default();
        let backup = clipboard.clone();
        let pasted = if let Some(at) = at { clipboard.paste_at(doc, page, at) } else { clipboard.paste(doc, page) };
        let edit = match pasted {
            Ok(edit) => edit,
            Err(e) => {
                self.notify_error(e);
                return false;
            }
        };
        let offset = match &edit {
            pdfcraft_engine::Edit::PasteObjects { offset, .. } => *offset,
            _ => [0.0, 0.0],
        };
        if !self.apply_edit(ctx, edit) {
            self.object_clipboard = Some(backup);
            return false;
        }
        let after_inventory = self.session.get(id).map(|d| d.object_inventory(page));
        let graphics_listed = after_inventory.as_ref().is_some_and(|r| r.as_ref().is_ok_and(|inv| !inv.graphics_omitted));
        let after_generation = self.session.get(id).map(|d| d.object_inventory_generation());
        let after = after_inventory.map(|r| r.map(|inv| inv.objects));
        let placement_loss = if contains_graphic { pdfcraft_engine::pasted_graphics_placement_loss(&pasted_graphics, offset, page_crop) } else { 0 };
        let lost_graphics = if contains_graphic {
            match (&after, graphics_listed) {
                (Some(Ok(after)), true) => {
                    pdfcraft_engine::pasted_graphics_loss_objects(&before, after, &pasted_objects, offset, page_crop, source_crop)
                }
                _ => pdfcraft_engine::PastedGraphicsLoss { placement: placement_loss, selection: 0, member_loss: 0 },
            }
        } else {
            pdfcraft_engine::PastedGraphicsLoss { placement: 0, selection: 0, member_loss: 0 }
        };
        if let (Some(Ok(after)), Some(view), Some(generation)) = (after, self.views.get_mut(i), after_generation) {
            view.session.objects.select_pasted(page, &before, after, generation);
        }
        if contains_graphic && !graphics_listed {
            self.notify(
                tl!("The objects were pasted, but this page's vector graphics can't be listed, so the pasted artwork can't be selected.").to_string(),
            );
            if lost_graphics.placement > 0 {
                self.notify(tl!("The objects were pasted, but some pasted vector graphics lie outside the page and can't be selected.").to_string());
            }
        } else if lost_graphics.selection > 0 {
            if lost_graphics.placement > 0 {
                self.notify(tl!("The objects were pasted, but some pasted vector graphics lie outside the page and can't be selected.").to_string());
            } else {
                self.notify(tl!("The objects were pasted, but some pasted vector graphics can't be selected.").to_string());
            }
        }
        true
    }

    /// A text pasted onto the canvas: XFDF with comments is pasted as comments. Copied comments
    /// come from the system clipboard when it holds them, from the app's own only when it holds
    /// nothing legible (a word copied in another app since is that word, not the comments copied
    /// before it).
    fn paste_comment_text(&mut self, ctx: &egui::Context, i: usize, text: String) -> bool {
        if pdfcraft_engine::is_xfdf_comments(&text) {
            self.paste_comments(ctx, i, Some(text), None);
            true
        } else if text.trim().is_empty() {
            if self.comment_clipboard.is_some() {
                self.paste_comments(ctx, i, None, None);
                true
            } else {
                false
            }
        } else {
            true
        }
    }

    /// Copy the selected comments of tab `i` as XFDF, each with its replies: into the app's
    /// clipboard (for Paste in any tab or window) and onto the system clipboard as text. False
    /// when nothing is selected.
    pub fn copy_selected_comments(&mut self, i: usize) -> bool {
        let Some(view) = self.views.get(i) else { return false };
        let keys = view.session.comments.selection();
        if keys.is_empty() {
            return false;
        }
        let id = view.id;
        match self.session.export_comments(id, &keys) {
            Ok(xfdf) => {
                self.cancel_text_copies();
                self.put_text(&xfdf);
                self.comment_clipboard = Some(CommentClip { xfdf, count: keys.len() });
                true
            }
            Err(e) => {
                self.notify_error(e);
                false
            }
        }
    }

    /// Paste copied comments (`text`, XFDF from the system clipboard, or else the app's
    /// clipboard) into tab `i`. With `at` (a page and a user-space point, from the page's menu)
    /// the bundle is placed at once, centred there. Otherwise, on a current page that none of the
    /// copies came from and that holds the bundle, they are placed at once where they were on
    /// theirs, so the same markup repeats across pages (#7404); else the bundle hangs on the
    /// pointer until a click places it (`view.comments.paste`), so a copy never lands on its
    /// original and a bundle from a large page goes where it fits on a small one. The copies are
    /// selected once placed (see `apply_edit`).
    pub fn paste_comments(&mut self, ctx: &egui::Context, i: usize, text: Option<String>, at: Option<(usize, [f64; 2])>) -> bool {
        let Some(xfdf) = text.or_else(|| self.comment_clipboard.as_ref().map(|c| c.xfdf.clone())) else {
            self.notify_tr("Copy comments first");
            return false;
        };
        let Some(view) = self.views.get(i) else { return false };
        let id = view.id;
        let Some(doc) = self.session.get(id) else { return false };
        if !doc.allows_annotation() {
            self.notify_tr("The document's security settings don't allow this change");
            return false;
        }
        let count = pdfcraft_engine::comment_count(&xfdf);
        let Some(bounds) = pdfcraft_engine::comments_bounds(&xfdf).filter(|_| count > 0) else {
            self.notify_tr("The clipboard holds no comments");
            return false;
        };
        let current = view.current();
        let in_place = doc.info.pages.get(current).is_some_and(|p| {
            let [x0, y0, x1, y1] = p.crop.map(f64::from);
            bounds[0] >= x0.min(x1) && bounds[1] >= y0.min(y1) && bounds[2] <= x0.max(x1) && bounds[3] <= y0.max(y1)
        }) && !pdfcraft_engine::comment_pages(&xfdf).contains(&current);
        match at {
            Some((page, [x, y])) => {
                let offset = [x - (bounds[0] + bounds[2]) / 2.0, y - (bounds[1] + bounds[3]) / 2.0];
                self.apply_edit(ctx, pdfcraft_engine::Edit::PasteComments { xfdf, page, offset: Some(offset) })
            }
            None if in_place => {
                let pasted = self.apply_edit(ctx, pdfcraft_engine::Edit::PasteComments { xfdf, page: current, offset: None });
                if pasted {
                    // A bundle still on the pointer from an earlier paste goes, as a hung paste replaces it.
                    if let Some(view) = self.views.get_mut(i) {
                        view.session.comments.paste = None;
                    }
                    self.notify_tr("Pasted in the same place as the originals");
                }
                pasted
            }
            None => {
                let Some(view) = self.views.get_mut(i) else { return false };
                view.session.comments.clear_selection();
                let outlines = pdfcraft_engine::comment_outlines(&xfdf);
                // PLAN: assumed `comments::PastePlacement { xfdf, bounds, count, outlines }` (pdf-comments-w8)
                view.session.comments.paste = Some(comments::PastePlacement { xfdf, bounds, count, outlines });
                self.notify_tr("Click where the copied comments go; Escape lets them go");
                true
            }
        }
    }

    /// Shared permission gate for copying selected page text from menus and the Copy command.
    /// After Select All of the document (#2639), pages whose text wasn't read for display are read
    /// off the UI thread (a `text_copies` job), and the clipboard gets the text when they're done.
    pub(crate) fn copy_selected_text(&mut self, i: usize) -> bool {
        self.cancel_text_copies();
        self.apply_pending_cut_restore();
        let Some(v) = self.views.get(i) else { return false };
        let id = v.id;
        // So are a selection's pages not read yet (a selection across pages copied before every
        // page it covers has its text), rather than copying nothing.
        let waiting = v.selection_waits_for_text();
        if (v.session.all_text && !v.pages_without_text().is_empty()) || waiting.is_some() {
            // Checked before any page is read: a document that refuses copying reads nothing.
            if !self.may_copy(id) {
                return false;
            }
            let job = |v: &crate::DocView, doc: &pdfcraft_engine::Document| match waiting {
                Some(span) if !v.session.all_text => DocumentCopyJob::of_selection(v, doc, span),
                _ => DocumentCopyJob::of(v, doc),
            };
            let Some(job) = self.views.get(i).and_then(|v| Some(job(v, self.session.get(id)?))) else { return false };
            let snapshot = if self.clipboard.readable_any_time() { Some(self.text_copy_clipboard_now()) } else { None };
            // A failed initial read cannot tell whether newer content arrives while the pages are
            // read. Keep the write-only path (no witness to compare) instead of refusing a
            // text copy because an unrelated representation could not be read.
            self.text_copy_clipboard = snapshot.filter(|witness| witness.observed);
            self.submit_text_copy(id, job);
            return true;
        }
        let Some(text) = v.selected_text().filter(|text| !text.is_empty()) else { return false };
        if !self.may_copy(id) {
            return false;
        }
        if let Some(clip) = &mut self.page_clipboard {
            clip.superseded_by_clip = Some(crate::create_ui::Clip::Text(text.clone()));
        }
        let html = self
            .views
            .get(i)
            .and_then(DocView::selected_glyphs)
            .and_then(|(page, layer, glyphs)| self.session.get(id)?.rich_copy(page, &layer, &glyphs).ok())
            // A capped copy would paste less than the plain text holds; paste that instead.
            .filter(|copy| !copy.truncated)
            .map(|copy| copy.html)
            .filter(|html| !html.is_empty());
        // The HTML and its plain alternative go out as one set; where that fails the plain text
        // is written alone. A pending restoration is superseded only when a write succeeds.
        let rich = html.is_some_and(|html| self.clipboard.write(&[Flavor::new(HTML, html.into_bytes()), Flavor::text(&text)]).is_ok());
        if rich || self.put_text(&text) {
            self.pending_cut_restore = None;
        }
        true
    }
}

#[cfg(test)]
mod review_tests {
    use std::sync::{Arc, Mutex};

    use craft::host::queue::{JobQueue, QueueOptions};
    use craft::host::{ManualJobs, Wake};
    use craft::platform::clipboard::{Clipboard, EventClipboard};

    use super::*;

    type Writes = Arc<Mutex<Vec<Vec<Flavor>>>>;

    /// An app on a blank document whose clipboard is fed by paste events and records its writes.
    fn app_with_clipboard() -> (PdfCraftApp, Writes) {
        let writes: Writes = Arc::default();
        let record = writes.clone();
        let mut app = PdfCraftApp::for_unit_tests();
        app.clipboard = Clipboard::new(EventClipboard::new(
            || 0,
            move |flavors| {
                record.lock().unwrap().push(flavors.to_vec());
                Ok(0)
            },
        ));
        app.create_blank();
        (app, writes)
    }

    fn green() -> egui::Event {
        egui::Event::PasteImage(Arc::new(egui::ColorImage::filled([1, 1], egui::Color32::GREEN)))
    }

    /// One frame's paste events offered, then Paste run as its command; the images on page 1.
    fn paste(app: &mut PdfCraftApp, events: Vec<egui::Event>) -> usize {
        let mut content = craft::ui::runtime::commands::ClipContent::default();
        for event in events {
            match event {
                egui::Event::Paste(text) => content.text = Some(text.into()),
                egui::Event::PasteImage(image) => content.image = Some(image),
                _ => {}
            }
        }
        app.offer_clip_content(&content);
        assert!(app.execute(&egui::Context::default(), "edit.paste"));
        app.session.get(app.views[0].id).unwrap().page_images(0).len()
    }

    #[test]
    fn delivered_image_is_authoritative_and_not_duplicated_by_keys() {
        let (mut app, _) = app_with_clipboard();
        assert_eq!(paste(&mut app, vec![egui::Event::Paste("newer OS contents".into()), green()]), 1);
        assert_eq!(app.last_copied_image.as_ref().unwrap().2, vec![0, 255, 0, 255]);
    }

    #[test]
    fn delivered_text_does_not_paste_an_unrelated_native_image() {
        let (mut app, _) = app_with_clipboard();
        let image = ClipboardImage { width: 1, height: 1, rgba: vec![0, 255, 0, 255] };
        app.clipboard.offer_paste(vec![Flavor::rgba8(&image)]);
        let mut pasted = craft::ui::runtime::commands::ClipContent::default();
        pasted.text = Some("from the focused seat".into());
        app.paste_from_clipboard_at(&egui::Context::default(), 0, Some(&pasted), None);
        assert!(app.session.get(app.views[0].id).unwrap().page_images(0).is_empty());
    }

    /// The clipboard holds one paste at a time: an image offered with text pastes, with the
    /// pasted pixels kept as the app's cache, whichever event came first.
    #[test]
    fn image_then_text_batch_pastes_image_and_leaves_text_authoritative() {
        let (mut app, _) = app_with_clipboard();
        assert_eq!(paste(&mut app, vec![green(), egui::Event::Paste("text".into())]), 1);
        assert!(app.last_copied_file.is_none());
    }

    #[test]
    fn text_then_image_batch_pastes_image_and_keeps_its_cache() {
        let (mut app, _) = app_with_clipboard();
        assert_eq!(paste(&mut app, vec![egui::Event::Paste("text".into()), green()]), 1);
        assert_eq!(app.last_copied_image.unwrap().2, vec![0, 255, 0, 255]);
    }

    #[test]
    fn separate_delivered_images_in_one_batch_each_paste_once() {
        let (mut app, _) = app_with_clipboard();
        assert_eq!(paste(&mut app, vec![green()]), 1);
        assert_eq!(paste(&mut app, vec![green()]), 2);
    }

    #[test]
    fn review_failed_keyboard_cut_keeps_the_image_selection() {
        let (mut app, _) = app_with_clipboard();
        app.views[0].session.image_selection = Some(crate::edit_text_ui::ImageSelection::at(0, 0));
        app.execute(&egui::Context::default(), "edit.cut");
        assert!(app.views[0].session.image_selection.is_some());
    }

    /// Review of #5017: Copy on a text selection still waiting for its pages' text starts its
    /// copy, even with a comment selected too, rather than copying the comment.
    #[test]
    fn a_selection_waiting_for_its_text_takes_copy_over_a_selected_comment() {
        let ctx = &egui::Context::default();
        let (mut app, writes) = app_with_clipboard();
        let jobs = Arc::new(ManualJobs::new());
        app.text_copies = JobQueue::new(jobs.clone(), Wake::none(), QueueOptions::default());
        let shape = pdfcraft_engine::Shape::Rectangle { rect: [10.0, 10.0, 50.0, 50.0] };
        let style = pdfcraft_engine::Style::default_for(&shape);
        let note = pdfcraft_engine::NewAnnotation { page: 0, shape, style, contents: String::new(), author: String::new() };
        assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::AddAnnotation(note)));
        app.views[0].session.comments.select_only((0, 0));
        // The page's text is not read yet: the selection waits for it.
        app.views[0].session.texts.clear();
        app.views[0].select_text(0, 0, 0);
        assert!(app.views[0].selection_waits_for_text().is_some());
        assert!(app.execute(&egui::Context::default(), "edit.copy"));
        assert_eq!(jobs.waiting(), 1, "the selection's copy started");
        assert!(app.comment_clipboard.is_none(), "the comment was not copied");
        assert!(writes.lock().unwrap().is_empty(), "no comment payload reached the clipboard");
    }

    /// Review of #8604: Copy of the selected fields while a whole-document text copy is still
    /// running drops that copy, so its older text can't land over the field names later.
    #[test]
    fn copying_fields_drops_a_running_text_copy() {
        let ctx = &egui::Context::default();
        let (mut app, writes) = app_with_clipboard();
        let jobs = Arc::new(ManualJobs::new());
        app.text_copies = JobQueue::new(jobs.clone(), Wake::none(), QueueOptions::default());
        let field = pdfcraft_engine::Edit::AddField {
            page: 0,
            rect: [20.0, 20.0, 50.0, 50.0],
            kind: pdfcraft_engine::NewField::CheckBox,
            name: Some("consent".into()),
        };
        assert!(app.apply_edit(ctx, field));
        let id = app.views[0].id;
        app.views[0].session.texts.clear();
        app.views[0].session.all_text = true;
        assert!(app.copy_selected_text(0));
        assert!(app.text_copies.contains(&id), "the document's text copy is running");
        assert!(app.execute(ctx, "form.prepare"));
        app.views[0].session.prepare.selected = Some(("consent".into(), 0));
        assert!(app.copy_from_canvas(ctx, 0));
        assert!(!app.text_copies.contains(&id), "the older text copy was dropped");
        assert_eq!(writes.lock().unwrap().len(), 1, "the field names reached the clipboard");
    }

    /// One page with an inline vector icon, a caption and a form XObject.
    fn icon_and_caption() -> Vec<u8> {
        let stream = |body: &str| format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len());
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 500] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Figure 6 0 R >> >> >>".to_string(),
            stream("q 1 0 0 1 40 340 cm .2 .2 .2 rg 0 0 20 20 re f 30 0 20 20 re f Q BT /F1 12 Tf 40 100 Td (Keep here) Tj ET q 1 0 0 1 200 300 cm /Figure Do Q"),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /XObject /Subtype /Form /BBox [0 0 60 30] /Length 27 >>\nstream\n1 0.2 0.1 rg 0 0 60 30 re f\nendstream".to_string(),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    /// A memory clipboard that can lag behind a write or refuse a flavour, recording every write.
    #[derive(Clone, Default)]
    struct Probe(Arc<Mutex<ProbeState>>);

    #[derive(Default)]
    struct ProbeState {
        held: Vec<Flavor>,
        writes: Vec<Vec<Flavor>>,
        /// The flavours the next read answers instead of the held ones (a read right after a
        /// write that doesn't show it yet).
        stale: Option<Vec<Flavor>>,
        lag: bool,
        refuse_html: bool,
        /// The bitmap the clipboard answers to an image read.
        image: Option<ClipboardImage>,
        /// What the backend says about this process owning the clipboard.
        owner: Option<bool>,
    }

    impl Probe {
        fn state(&self) -> std::sync::MutexGuard<'_, ProbeState> {
            self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        fn text(&self) -> Option<String> {
            self.state().held.iter().find(|f| f.mime == TEXT).map(|f| String::from_utf8_lossy(&f.data).into_owned())
        }
    }

    impl craft::platform::clipboard::ClipboardBackend for Probe {
        fn write(&mut self, flavors: &[Flavor]) -> Result<usize, craft::platform::clipboard::ClipboardError> {
            let mut state = self.state();
            state.writes.push(flavors.to_vec());
            if state.refuse_html && flavors.iter().any(|f| f.mime == HTML) {
                return Err(craft::platform::clipboard::ClipboardError::NoFormat);
            }
            if state.lag {
                state.stale = Some(state.held.clone());
            }
            state.held = flavors.to_vec();
            Ok(0)
        }

        fn read(&mut self, mimes: &[&str], _limit: u64) -> Result<Option<Flavor>, craft::platform::clipboard::ClipboardError> {
            let mut state = self.state();
            let flavors = state.stale.take().unwrap_or_else(|| state.held.clone());
            Ok(flavors.into_iter().find(|f| mimes.contains(&f.mime.as_ref())))
        }

        fn read_image(&mut self, _limit: u64) -> Result<Option<ClipboardImage>, craft::platform::clipboard::ClipboardError> {
            Ok(self.state().image.clone())
        }

        fn read_files(&mut self, _limit: usize) -> Result<Option<Vec<std::path::PathBuf>>, craft::platform::clipboard::ClipboardError> {
            Ok(None)
        }

        fn has(&mut self, mimes: &[&str]) -> bool {
            self.state().held.iter().any(|f| mimes.contains(&f.mime.as_ref()))
        }

        fn owns(&mut self) -> Option<bool> {
            self.state().owner
        }
    }

    /// An app on the icon page whose clipboard holds `prior` text and is the returned probe.
    fn app_on_icon(prior: &str) -> (PdfCraftApp, Probe) {
        let ctx = egui::Context::default();
        let probe = Probe::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.clipboard = Clipboard::new(probe.clone());
        app.set_option(&ctx, "language", "en").unwrap();
        app.open_bytes(&ctx, "icon.pdf", None, icon_and_caption()).unwrap();
        let _ = app.clipboard.write_text(prior).unwrap();
        probe.state().writes.clear();
        (app, probe)
    }

    /// Select the page's form XObject alone, or its icon with the caption.
    fn select_icon(app: &mut PdfCraftApp, with_caption: bool) {
        let id = app.views[0].id;
        let doc = app.session.get(id).unwrap();
        app.views[0].session.objects.select_for_test(doc, 0, |o| {
            if with_caption { o.target.kind == pdfcraft_engine::ObjectKind::Graphic || o.text.is_some() } else { o.content_type == "form" }
        });
        assert!(app.views[0].session.objects.count() > 0);
    }

    /// A copy of only a form XObject leaves a hidden marker on the clipboard, which Create ▸ Clipboard
    /// doesn't read as content: the pages copied earlier are older than the copy and aren't taken.
    #[test]
    fn create_from_clipboard_ignores_pages_older_than_an_object_copy() {
        let ctx = egui::Context::default();
        let (mut app, _probe) = app_on_icon("prior");
        app.views[0].select_pages(&[0]);
        assert!(app.execute(&ctx, "page.copy"));
        assert!(app.page_clipboard.is_some());
        select_icon(&mut app, false);
        assert!(app.copy_objects(&ctx, 0, false), "{:?}", app.posted_notices);
        app.posted_notices.clear();
        assert!(app.execute(&ctx, "create.clipboard"));
        assert_eq!(app.views.len(), 1, "no document was made from the older pages");
        assert!(
            app.posted_notices.contains(&craft::ui::notices::PostedNotice::new("The clipboard has no image or text")),
            "{:?}",
            app.posted_notices
        );
        assert!(app.page_clipboard.is_some(), "Organize's Paste keeps its pages");
    }

    /// A copy of only a form XObject whose marker can't be read back is refused; the clipboard the user had
    /// comes back, though the marker write replaced it first.
    #[test]
    fn a_refused_marker_only_copy_restores_the_previous_clipboard() {
        let ctx = egui::Context::default();
        let (mut app, probe) = app_on_icon("prior");
        select_icon(&mut app, false);
        probe.state().lag = true;
        assert!(!app.copy_objects(&ctx, 0, false));
        assert_eq!(probe.text().as_deref(), Some("prior"));
    }

    /// An icon copied with its caption needs the marker the rich write carries. When that write is
    /// refused, no plain-text write displaces the clipboard first.
    #[test]
    fn a_refused_rich_write_of_text_with_graphics_writes_nothing_plain() {
        let ctx = egui::Context::default();
        let (mut app, probe) = app_on_icon("prior");
        select_icon(&mut app, true);
        probe.state().refuse_html = true;
        assert!(!app.copy_objects(&ctx, 0, false));
        assert_eq!(probe.text().as_deref(), Some("prior"));
        let writes = probe.state().writes.clone();
        assert!(writes.iter().all(|w| w.iter().any(|f| f.mime == HTML)), "a plain write displaced the clipboard: {writes:?}");
    }

    /// Where the backend can't restore a clipboard holding text and HTML, a Copy with nothing to
    /// roll back (no vector graphics, not a Cut) still publishes; a Cut stays refused.
    #[test]
    fn an_unrestorable_clipboard_refuses_a_cut_but_not_a_plain_copy() {
        let ctx = egui::Context::default();
        let (mut app, probe) = app_on_icon("prior");
        app.clipboard_complete_restore = false;
        let previous = vec![Flavor::text("prior"), Flavor::new(HTML, b"<b>prior</b>".to_vec())];
        probe.state().held = previous.clone();
        select_icon(&mut app, false);
        let kinds = |app: &PdfCraftApp| {
            app.object_clipboard.as_ref().map(|c| c.clip().objects().iter().any(|o| o.target.kind == pdfcraft_engine::ObjectKind::Graphic))
        };
        assert!(!app.copy_objects(&ctx, 0, true), "{:?}", app.posted_notices);
        assert_eq!(probe.state().held, previous, "a refused Cut leaves the clipboard alone");
        assert!(app.object_clipboard.is_none());
        assert!(app.copy_objects(&ctx, 0, false), "{:?}", app.posted_notices);
        assert_eq!(kinds(&app), Some(false), "the fixture copy has no vector graphics");
        assert_ne!(probe.state().held, previous, "the Copy published its transfer");
        assert!(app.pending_cut_restore.is_none());
    }

    /// Without a preserved marker, pixels equal to this app's last write don't show it still owns
    /// the clipboard: another application may have copied the same picture since.
    #[test]
    fn a_markerless_picture_needs_current_ownership_to_be_rolled_back() {
        let (mut app, probe) = app_on_icon("prior");
        let image = ClipboardImage { width: 1, height: 1, rgba: vec![1, 2, 3, 255] };
        assert!(matches!(app.clipboard.write(&[Flavor::rgba8(&image)]), Ok(Written::Written)));
        probe.state().image = Some(image.clone());
        let mark = ObjectClipMark::Picture { hash: picture_hash(1, 1, &image.rgba), marker: None };
        probe.state().owner = Some(true);
        assert_eq!(app.clipboard_holds_mark(&mark), Some(true));
        probe.state().owner = Some(false);
        assert_eq!(app.clipboard_holds_mark(&mark), Some(false));
        // A backend that can't tell who owns the clipboard doesn't authorize it from the pixels.
        probe.state().owner = None;
        assert_eq!(app.clipboard_holds_mark(&mark), Some(false));
    }

    /// Without a preserved marker, text equal to this app's last write doesn't show it still owns
    /// the clipboard either: a backend that can't tell refuses the rollback.
    #[test]
    fn a_markerless_text_needs_current_ownership_to_be_rolled_back() {
        let (mut app, probe) = app_on_icon("copied words");
        let mark = ObjectClipMark::Text { text: "copied words".to_string(), marker: None };
        probe.state().owner = Some(true);
        assert_eq!(app.clipboard_holds_mark(&mark), Some(true));
        probe.state().owner = Some(false);
        assert_eq!(app.clipboard_holds_mark(&mark), Some(false));
        probe.state().owner = None;
        assert_eq!(app.clipboard_holds_mark(&mark), Some(false), "the recorded text flavor alone doesn't authorize it");
    }
}

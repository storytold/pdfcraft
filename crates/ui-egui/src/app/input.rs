use craft::ui::runtime::drag::OsFile; // PLAN: assumed path of `OsFile` in the facade (ui-contract `runtime/drag.rs`)

use std::collections::VecDeque;
#[cfg(target_arch = "wasm32")]
use std::sync::mpsc;
#[cfg(any(target_arch = "wasm32", test))]
use std::sync::mpsc::{Receiver, TryRecvError};

use super::PdfCraftApp;
use crate::files::PickTarget;
use craft::platform::open::Intake;

/// The name a dropped file is opened under when the OS gave none.
const DROPPED_NAME: &str = "dropped.pdf";

/// The action a `--combine` launch sends with its files (`single_instance::deliver`).
#[cfg(not(target_arch = "wasm32"))]
const COMBINE_ACTION: &str = "combine";

/// The action and edit target selected when the OS drop arrived, before reading any bytes.
enum DropMode {
    Open,
    AddImages { target: PickTarget, page: usize },
    InsertPages { target: PickTarget, at: usize },
    Combine,
}

type DropError = (String, String);
#[cfg(any(target_arch = "wasm32", test))]
type DropReads = Vec<Result<OsFile, DropError>>;

/// The identity of a native path at drop time, without holding its contents in memory. A changed
/// path must be dropped again, rather than silently using a later version in an edit or Combine.
/// The check narrows the deferred interval, not the pre-existing race of an actual path read.
#[cfg(not(target_arch = "wasm32"))]
#[derive(PartialEq, Eq)]
struct NativeDropStamp {
    directory: bool,
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

#[cfg(not(target_arch = "wasm32"))]
impl NativeDropStamp {
    fn at(path: &std::path::Path) -> std::io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path)?;
        Ok(Self {
            directory: meta.is_dir(),
            len: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

struct CapturedDrop {
    file: OsFile,
    #[cfg(not(target_arch = "wasm32"))]
    stamp: Option<NativeDropStamp>,
}

impl CapturedDrop {
    fn capture(mode: &DropMode, file: OsFile) -> Result<Self, DropError> {
        #[cfg(not(target_arch = "wasm32"))]
        let stamp = {
            let edits_source = match mode {
                DropMode::AddImages { .. } => is_image(&file),
                DropMode::InsertPages { .. } | DropMode::Combine => true,
                DropMode::Open => false,
            };
            if edits_source && file.bytes.is_none() {
                file.path
                    .as_deref()
                    .filter(|path| path.is_absolute())
                    .map(NativeDropStamp::at)
                    .transpose()
                    .map_err(|e| (crate::files::dropped_name(&file), e.to_string()))?
            } else {
                None
            }
        };
        #[cfg(target_arch = "wasm32")]
        let _ = mode;
        Ok(Self {
            file,
            #[cfg(not(target_arch = "wasm32"))]
            stamp,
        })
    }

    #[cfg(any(target_arch = "wasm32", test))]
    fn read(file: OsFile) -> Self {
        Self {
            file,
            #[cfg(not(target_arch = "wasm32"))]
            stamp: None,
        }
    }

    fn checked_file(self) -> Result<OsFile, DropError> {
        #[cfg(not(target_arch = "wasm32"))]
        if let (Some(stamp), Some(path)) = (&self.stamp, &self.file.path)
            && NativeDropStamp::at(path).as_ref().ok() != Some(stamp)
        {
            return Err((
                crate::files::dropped_name(&self.file),
                tl!("The dropped file changed before it could be read. Drop it again.").to_string(),
            ));
        }
        Ok(self.file)
    }
}

enum DropFiles {
    Ready(Vec<Result<CapturedDrop, DropError>>),
    // Native tests can also queue a delayed read without needing a browser.
    #[cfg(any(target_arch = "wasm32", test))]
    Reading(Receiver<DropReads>),
}

/// Window drops wait here, rather than in the chooser continuations a modal can own.
#[derive(Default)]
pub(crate) struct PendingDrops {
    batches: VecDeque<(DropMode, DropFiles)>,
    // Open these in arrival order, once they cannot steal the focus from an already accepted edit.
    opens: VecDeque<OsFile>,
}

fn is_image(file: &OsFile) -> bool {
    let path = file.path.as_deref().unwrap_or_else(|| std::path::Path::new(&file.name));
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| crate::content_ui::IMAGE_EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

/// Keep the framework's normal eager browser read for drops owned by an existing dialog.
/// The adapter delegates the actual file and deliberately does not advertise `web_file`: the
/// toolkit still picks the winning drop target, and delivers bytes to the signature Image/Scan tabs.
#[cfg(target_arch = "wasm32")]
#[derive(Debug)]
struct EagerDrop(egui::DroppedFileHandle);

#[cfg(target_arch = "wasm32")]
impl egui::DroppedFile for EagerDrop {
    fn path(&self) -> &std::path::Path {
        self.0.path()
    }

    fn bytes_async(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + '_>> {
        self.0.bytes_async()
    }
}

#[cfg(target_arch = "wasm32")]
async fn read_browser_drops(files: Vec<OsFile>) -> DropReads {
    use wasm_bindgen_futures::JsFuture;
    const MAX_OPEN_BYTES: u64 = 512 << 20;
    let mut left = MAX_OPEN_BYTES;
    let mut answers = Vec::with_capacity(files.len());
    for mut item in files {
        let Some(handle) = item.handle.take() else {
            answers.push(Ok(item));
            continue;
        };
        // Take every browser reference once, including rejected files, so the browser can release it.
        let file = craft::platform::browser_files::take_file(&handle);
        let read = if handle.size > left {
            Err("the drop exceeds the browser's file size limit".to_owned())
        } else if let Some(file) = file {
            left -= handle.size;
            let blob: &web_sys::Blob = file.as_ref();
            JsFuture::from(blob.array_buffer()).await.map(|buffer| js_sys::Uint8Array::new(&buffer).to_vec()).map_err(|why| format!("{why:?}"))
        } else {
            Err("the browser no longer holds the dropped file".to_owned())
        };
        match read {
            Ok(bytes) => {
                item.bytes = Some(bytes.into());
                answers.push(Ok(item));
            }
            Err(error) => answers.push(Err((crate::files::dropped_name(&item), error))),
        }
    }
    answers
}

impl PdfCraftApp {
    /// Before egui and Craft see the raw drop, preserve eager reads for existing modal drop targets.
    /// A later modal instead delays the already captured window drop, and keeps its own picker alive.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn prepare_browser_drop(&self, raw: &mut egui::RawInput) {
        if !raw.dropped_files.is_empty() && self.modal_open() {
            for file in &mut raw.dropped_files {
                *file = std::sync::Arc::new(EagerDrop(file.clone()));
            }
        }
    }

    /// Raises the window for an open request from the OS. On Windows the app's own
    /// `raise_window` does it where it can, since the focus command has winit
    /// press Left Alt for the whole system, which fires other programs' shortcuts (#10340).
    fn bring_to_front(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        #[cfg(target_os = "windows")]
        if !self.raise_window.as_mut().is_some_and(|raise| raise()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        #[cfg(not(target_os = "windows"))]
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// Opens what the file intake holds, batch by batch in arrival order: another launch's paths
    /// like File ▸ Open, its `combine` files in the Combine files tab, bytes as a new tab (see
    /// [`Self::open_startup_files`]), drops as [`Self::open_dropped`]. A batch from the OS brings
    /// the window to the front.
    pub(crate) fn open_intake(&mut self, ctx: &egui::Context) {
        // Work the user has started holds even after its tab closes or Home is selected.
        self.startup_superseded |= !self.views.is_empty() || self.combine_showing() || self.modal_open();
        // Consecutive `combine` batches (one per file of a hand-off) join the list together, in
        // arrival order, as one undo step.
        #[cfg(not(target_arch = "wasm32"))]
        let mut combining: Vec<String> = Vec::new();
        for batch in self.intake.take() {
            #[cfg(not(target_arch = "wasm32"))]
            if !matches!(&batch, Intake::OpenFor { action, .. } if action == COMBINE_ACTION) && !combining.is_empty() {
                self.combine_paths(ctx, &std::mem::take(&mut combining));
            }
            match batch {
                Intake::Open(paths) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    for path in &paths {
                        self.open_path(&path.to_string_lossy());
                    }
                    #[cfg(target_arch = "wasm32")]
                    drop(paths);
                    self.bring_to_front(ctx);
                }
                Intake::OpenFor { paths, action } => {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let paths: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                        if action == COMBINE_ACTION {
                            combining.extend(paths);
                        } else {
                            for path in &paths {
                                self.open_path(path);
                            }
                        }
                    }
                    #[cfg(target_arch = "wasm32")]
                    drop((paths, action));
                    self.bring_to_front(ctx);
                }
                Intake::Quit => {
                    self.request_quit(ctx);
                }
                Intake::Bytes { name, bytes } => {
                    let name = if name.is_empty() { DROPPED_NAME.to_string() } else { name };
                    self.startup_files.push((name, bytes));
                }
                Intake::Dropped { files, .. } => {
                    for file in files {
                        self.open_dropped_file(ctx, file.name, file.path, file.bytes);
                    }
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !combining.is_empty() {
            self.combine_paths(ctx, &combining);
        }
        self.open_startup_files(ctx);
    }

    /// Opens the files that arrived as bytes, once no prompt, dialog, link question or open is
    /// under way: such a file may ask for its own password, and must not take another's place. It
    /// opens in front only while the user has started nothing; after that it waits in a background
    /// tab (#171).
    fn open_startup_files(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        let opening = !self.pending_opens.is_empty();
        #[cfg(target_arch = "wasm32")]
        let opening = false;
        if self.startup_files.is_empty() || opening || self.image_import.is_some() || self.modal_open() {
            return;
        }
        for (name, bytes) in std::mem::take(&mut self.startup_files) {
            let activate = !self.startup_superseded;
            if let Err(error) = self.open_bytes_with_focus(ctx, &name, None, bytes.to_vec(), activate) {
                self.notify_fmt("Couldn't open {name}: {e}", &[("name", &name), ("e", &error)]);
            }
        }
    }

    /// Queue the default drop, bringing the captured page's images in before opening any PDFs.
    pub(crate) fn open_dropped(&mut self, ctx: &egui::Context, files: Vec<OsFile>) {
        let mode = if files.iter().any(is_image)
            && let Some((index, id)) = self.active_ids()
            && let Some(target) = self.pick_target(Some(id))
        {
            DropMode::AddImages { target, page: self.views[index].current() }
        } else {
            DropMode::Open
        };
        self.queue_window_drop(ctx, mode, files);
    }

    /// The Pages panel and Organize grid have their own drop meaning.
    pub(crate) fn insert_dropped(&mut self, ctx: &egui::Context, files: Vec<OsFile>, at: usize) {
        let Some(target) = self.pick_target(self.active_ids().map(|(_, doc)| doc)) else { return };
        self.queue_window_drop(ctx, DropMode::InsertPages { target, at }, files);
    }

    /// The Combine tab keeps the files in its own list, rather than editing the active PDF.
    pub(crate) fn drop_into_combine(&mut self, ctx: &egui::Context, files: Vec<OsFile>) {
        self.queue_window_drop(ctx, DropMode::Combine, files);
    }

    /// Only one Combine draft exists. Closing it revokes all queued drops it owned, without
    /// cancelling drops for other windows or documents. The readers can still release their files.
    pub(crate) fn cancel_combine_drops(&mut self) {
        self.pending_drops.batches.retain(|(mode, _)| !matches!(mode, DropMode::Combine));
    }

    /// A Combine output cannot omit inputs already accepted but not yet staged in the draft.
    pub(crate) fn combine_drops_pending(&self) -> bool {
        self.pending_drops.batches.iter().any(|(mode, _)| matches!(mode, DropMode::Combine))
    }

    fn queue_window_drop(&mut self, ctx: &egui::Context, mode: DropMode, files: Vec<OsFile>) {
        if files.is_empty() {
            return;
        }
        self.startup_superseded = true;
        #[cfg(target_arch = "wasm32")]
        if files.iter().any(|file| file.handle.is_some()) {
            let (send, receive) = mpsc::channel();
            self.pending_drops.batches.push_back((mode, DropFiles::Reading(receive)));
            let ctx = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let _ = send.send(read_browser_drops(files).await);
                ctx.request_repaint();
            });
            return;
        }
        let captured = files.into_iter().map(|file| CapturedDrop::capture(&mode, file)).collect();
        self.pending_drops.batches.push_back((mode, DropFiles::Ready(captured)));
        ctx.request_repaint();
    }

    fn drop_blocked(&self) -> bool {
        self.modal_open() || self.close_guard.is_some() || self.image_import.is_some()
    }

    /// Queue-owned opens are not a user tab change. Wait until already accepted edits of the
    /// current, still-valid target have finished before opening their own new tabs. A user tab
    /// change, close or edit invalidates that target in the usual way.
    pub(crate) fn drop_edit_waiting(&self) -> bool {
        let Some(current) = self.pick_target(self.active_ids().map(|(_, doc)| doc)) else { return false };
        self.pending_drops.batches.iter().any(|(mode, _)| match mode {
            DropMode::AddImages { target, .. } | DropMode::InsertPages { target, .. } => *target == current,
            DropMode::Open | DropMode::Combine => false,
        })
    }

    /// A drop accepted for opening must arrive before automatic portfolio presentation.
    pub(crate) fn drop_open_waiting(&self) -> bool {
        !self.pending_drops.opens.is_empty() || self.pending_drops.batches.iter().any(|(mode, _)| matches!(mode, DropMode::Open))
    }

    /// A modal (including Save changes) may open while the browser is still reading a drop.
    /// Hold only these window drops: a file picker belonging to the modal must still answer.
    pub(crate) fn process_window_drops(&mut self, ctx: &egui::Context) {
        while !self.drop_blocked() {
            if !self.pending_drops.opens.is_empty() && !self.drop_edit_waiting() {
                if let Some(file) = self.pending_drops.opens.pop_front() {
                    self.open_dropped_file(ctx, file.name, file.path, file.bytes);
                }
                continue;
            }
            let Some((mode, batch)) = self.pending_drops.batches.pop_front() else { break };
            #[cfg(not(any(target_arch = "wasm32", test)))]
            let DropFiles::Ready(reads) = batch;
            #[cfg(any(target_arch = "wasm32", test))]
            let reads = match batch {
                DropFiles::Ready(reads) => reads,
                DropFiles::Reading(receiver) => match receiver.try_recv() {
                    Ok(reads) => reads.into_iter().map(|read| read.map(CapturedDrop::read)).collect(),
                    Err(TryRecvError::Disconnected) => continue,
                    Err(TryRecvError::Empty) => {
                        self.pending_drops.batches.push_front((mode, DropFiles::Reading(receiver)));
                        break;
                    }
                },
            };
            let files: Vec<CapturedDrop> = reads
                .into_iter()
                .filter_map(|read| match read {
                    Ok(file) => Some(file),
                    Err((name, error)) => {
                        self.notify_fmt("Couldn't read {name}: {e}", &[("name", &name), ("e", &error)]);
                        None
                    }
                })
                .collect();
            match mode {
                DropMode::Open => self.pending_drops.opens.extend(files.into_iter().map(|source| source.file)),
                DropMode::Combine => {
                    // A completed read belongs to the existing draft, not to the window focus.
                    // The user may already be editing a document, including another queued drop.
                    let active = self.active;
                    let focused = self.combine_tab.focused;
                    self.finish_combine_drop(ctx, files.into_iter().map(CapturedDrop::checked_file));
                    self.active = active;
                    self.combine_tab.focused = focused;
                }
                DropMode::InsertPages { target, at } => {
                    if self.still_pick_target(Some(target)) {
                        self.finish_insert_drop(ctx, files, at);
                    }
                }
                DropMode::AddImages { target, page } => {
                    let (images, others): (Vec<_>, Vec<_>) = files.into_iter().partition(|source| is_image(&source.file));
                    if !images.is_empty() && self.still_pick_target(Some(target)) {
                        for image in images {
                            let name = crate::files::dropped_name(&image.file);
                            match image.checked_file().map_err(|(_, e)| e).and_then(|file| read_dropped(self, file)) {
                                Ok(bytes) => self.add_image_on(ctx, page, name, bytes),
                                Err(error) => self.notify_fmt("Couldn't read {name}: {e}", &[("name", &name), ("e", &error)]),
                            }
                        }
                        // Our own image insertions keep captured page positions valid, but advance
                        // the generation. Only targets matching the original generation follow them.
                        // InsertPages is deliberately not allowed to refresh later targets: it moves pages.
                        if let Some(after) = self.pick_target(self.active_ids().map(|(_, doc)| doc)) {
                            for (mode, _) in &mut self.pending_drops.batches {
                                match mode {
                                    DropMode::AddImages { target: queued, .. } | DropMode::InsertPages { target: queued, .. } => {
                                        queued.follow_image_edit(target, after);
                                    }
                                    DropMode::Open | DropMode::Combine => {}
                                }
                            }
                        }
                    }
                    self.pending_drops.opens.extend(others.into_iter().map(|source| source.file));
                }
            }
        }
    }

    /// Opens one dropped file, from the window or from the OS's file intake: by its path when it has one, else from
    /// its bytes under `name`.
    fn open_dropped_file(&mut self, ctx: &egui::Context, name: String, path: Option<std::path::PathBuf>, bytes: Option<std::sync::Arc<[u8]>>) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = &path {
            self.open_path(&path.to_string_lossy());
            return;
        }
        #[cfg(target_arch = "wasm32")]
        drop(path);
        let name = if name.is_empty() { DROPPED_NAME.to_string() } else { name };
        let Some(bytes) = bytes else {
            self.notify_fmt("Couldn't read {name}: {e}", &[("name", &name), ("e", "the file has no contents")]);
            return;
        };
        if let Err(error) = self.open_bytes(ctx, &name, None, bytes.to_vec()) {
            self.notify_fmt("Couldn't open {name}: {e}", &[("name", &name), ("e", &error)]);
        }
    }

    /// Reads each drop and passes it to the existing Insert Pages operation.
    fn finish_insert_drop(&mut self, ctx: &egui::Context, files: Vec<CapturedDrop>, at: usize) {
        let read = files
            .into_iter()
            .map(|source| {
                let name = crate::files::dropped_name(&source.file);
                let bytes = source.checked_file().map_err(|(_, e)| e).and_then(|file| {
                    #[cfg(not(target_arch = "wasm32"))]
                    let bytes = read_native_insert_drop(file);
                    #[cfg(target_arch = "wasm32")]
                    let bytes = read_dropped(self, file);
                    bytes
                });
                bytes.map(|bytes| (name.clone(), bytes)).map_err(|error| (name, error))
            })
            .collect::<Vec<_>>();
        let Some(view) = self.active.and_then(|i| self.views.get_mut(i)) else { return };
        view.insert_at = Some(at);
        self.insert_each(ctx, read);
    }
}

/// A drop on the native Pages panel or Organize grid is a user-selected OS file, not a
/// host picker answer. Keep reading that path from disk, while preferring supplied bytes.
#[cfg(not(target_arch = "wasm32"))]
fn read_native_insert_drop(file: OsFile) -> Result<Vec<u8>, String> {
    match (file.bytes, file.path) {
        (Some(bytes), _) => Ok(bytes.to_vec()),
        (None, Some(path)) if path.is_absolute() => std::fs::read(path).map_err(|error| error.to_string()),
        _ => Err("the file has no contents".to_owned()),
    }
}

fn read_dropped(app: &PdfCraftApp, file: OsFile) -> Result<Vec<u8>, String> {
    match (file.bytes, file.path) {
        (Some(bytes), _) => Ok(bytes.to_vec()),
        (None, Some(path)) if path.is_absolute() => app.host.files().read(&path).map_err(|e| e.to_string()),
        _ => Err("the file has no contents".to_owned()),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod browser_drop_tests {
    // The synthetic fixture builders and test expectations may fail the test directly.
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::sync::mpsc;

    fn file(name: &str, bytes: Vec<u8>) -> OsFile {
        let mut file = OsFile::default();
        file.name = name.to_owned();
        file.bytes = Some(bytes.into());
        file
    }

    fn rgb_png(image: image::RgbImage) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }

    fn fixture() -> (PdfCraftApp, egui::Context, OsFile, OsFile) {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::new(&ctx);
        let pdf = app.session.create_blank(300.0, 400.0, 2).unwrap();
        app.open_bytes(&ctx, "source.pdf", None, pdf.to_vec()).unwrap();
        let png = rgb_png(image::RgbImage::from_pixel(1, 1, image::Rgb([40, 140, 220])));
        let other = app.session.create_blank(100.0, 200.0, 1).unwrap();
        (app, ctx, file("photo.png", png), file("other.pdf", other.to_vec()))
    }

    fn pending(app: &mut PdfCraftApp, page: usize) -> mpsc::Sender<DropReads> {
        let target = app.pick_target(app.active_ids().map(|(_, doc)| doc)).unwrap();
        let (send, receive) = mpsc::channel();
        app.pending_drops.batches.push_back((DropMode::AddImages { target, page }, DropFiles::Reading(receive)));
        send
    }

    #[test]
    fn browser_drop_delivers_delayed_bytes_to_both_signature_tabs() {
        use craft::review::ui::signature::SignaturePadDialog;
        use craft::review::{SignatureDraft, SignatureTab};
        use craft::ui::testing::Frames;

        let photo = rgb_png(image::RgbImage::from_fn(400, 300, |x, y| {
            image::Rgb(if (100..300).contains(&x) && (144..150).contains(&y) { [20, 20, 25] } else { [242; 3] })
        }));
        for tab in [SignatureTab::Image, SignatureTab::Scan] {
            let mut frames = Frames::new();
            let mut app = PdfCraftApp::new(&frames.ctx);
            let pdf = app.session.create_blank(300.0, 400.0, 1).unwrap();
            app.open_bytes(&frames.ctx, "source.pdf", None, pdf.to_vec()).unwrap();
            assert!(!app.modal_open());
            let mut draft = SignatureDraft::new(false, "Ada");
            draft.tab = tab;
            let scan = crate::fill_sign::scan::tab(app.host.clone(), app.wake.clone());
            app.dialogs.open(SignaturePadDialog::new(draft).scan(scan));
            assert!(app.modal_open(), "the raw hook uses eager delivery even before drawing this dialog");
            frames.host(app.host.clone());
            let mut show = |ui: &mut egui::Ui| app.dialogs.run(ui);
            let can_apply =
                |frames: &mut Frames| frames.tree().update().nodes.iter().any(|(_, node)| node.label() == Some("Apply") && !node.is_disabled());
            frames.idle(3, &mut show);
            assert!(!can_apply(&mut frames));
            // Exercise the runtime's actual eager drop inbox: no bytes on the drop frame,
            // then asynchronous completion while the same dialog still owns the window.
            frames.hover_files(&["photo.png"]);
            frames.idle(1, &mut show);
            frames.read_dropped("photo.png", &photo);
            frames.idle(1, &mut show);
            assert!(!can_apply(&mut frames), "the drop has not been read in its original frame");
            let ready = (0..400).any(|_| {
                frames.idle(1, &mut show);
                let ready = can_apply(&mut frames);
                if !ready {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                ready
            });
            assert!(ready, "the signature dialog received the eager photo bytes");
            assert_eq!(app.views.len(), 1);
        }
    }

    #[test]
    fn browser_drop_waits_for_a_save_changes_decision() {
        for discard in [false, true] {
            let (mut app, ctx, image, pdf) = fixture();
            let original = app.views[0].id;
            let send = pending(&mut app, 0);
            let close = craft::quit::CloseGuard::new(craft::quit::CloseScope::Close, vec![original]);
            app.close_guard = Some(close);
            send.send(vec![Ok(pdf), Ok(image)]).unwrap();
            app.process_window_drops(&ctx);
            assert!(app.session.get(original).unwrap().added().is_empty(), "nothing is edited behind the prompt");
            assert_eq!(app.views.len(), 1, "the PDF waits behind the prompt");
            app.close_guard = None;
            if discard {
                app.close_tab(0);
            }
            app.process_window_drops(&ctx);
            if discard {
                assert!(app.session.get(original).is_none());
                assert_eq!(app.views.len(), 1);
            } else {
                assert_eq!(app.session.get(original).unwrap().added().len(), 1);
                assert_eq!(app.views.len(), 2);
            }
            assert_eq!(app.session.get(app.views.last().unwrap().id).unwrap().name, "other.pdf");
        }
    }

    #[test]
    fn browser_drop_waits_for_an_open_dialog_without_blocking_its_picker() {
        use craft::host::{PickRequest, Picked, ScriptedFiles};
        let (mut app, ctx, image, pdf) = fixture();
        let original = app.views[0].id;
        let send = pending(&mut app, 0);
        app.redact_search_open = true;
        let service = std::sync::Arc::new(ScriptedFiles::answering([Picked::Contents(vec![("words.txt".into(), b"alpha\nbeta".to_vec())])]));
        // Exercise the same picker continuation that runs before process_window_drops in a pass.
        app.host = std::sync::Arc::new(craft::host::Host::builder(crate::APP_INFO).files(service).build());
        app.pick_file(PickRequest::open("redact.words"), None, |app, ctx, picked| {
            app.use_picked(ctx, crate::files::FilePurpose::RedactWords, picked);
        });
        send.send(vec![Ok(image), Ok(pdf)]).unwrap();
        app.process_picks(&ctx);
        app.process_window_drops(&ctx);
        assert_eq!(app.redact_search.words, "alpha\nbeta");
        assert!(app.session.get(original).unwrap().added().is_empty(), "nothing is inserted behind the dialog");
        assert_eq!(app.views.len(), 1);
        app.redact_search_open = false;
        app.process_window_drops(&ctx);
        assert_eq!(app.session.get(original).unwrap().added().len(), 1);
        assert_eq!(app.views.len(), 2);
    }

    #[test]
    fn browser_drop_pdf_finishes_first_without_stealing_the_image_target() {
        for stale in [false, true] {
            let (mut app, ctx, image, pdf) = fixture();
            let source = app.views[0].id;
            let send = pending(&mut app, 1);
            // The browser posts the entire batch, not the completed PDF alone.
            app.process_window_drops(&ctx);
            assert_eq!(app.views.len(), 1);
            if stale {
                app.active = None;
            }
            send.send(vec![Ok(pdf), Ok(image)]).unwrap();
            app.process_window_drops(&ctx);
            assert_eq!(app.views.len(), 2);
            assert_eq!(app.session.get(app.views[1].id).unwrap().name, "other.pdf");
            let added = app.session.get(source).unwrap().added();
            assert_eq!(added.len(), usize::from(!stale));
            if !stale {
                assert_eq!(added[0].page, 1);
            }
        }
    }

    #[test]
    fn browser_drop_defers_native_conversions_even_without_activation_requested() {
        use crate::{PendingOpen, open_worker::ResultKind};
        use std::sync::Arc;

        for office in [false, true] {
            let (mut app, ctx, image, pdf) = fixture();
            let source = app.views[0].id;
            let name = if office { "converted.docx" } else { "converted.png" };
            let ready = if office {
                ResultKind::Converted(Ok(Arc::new(pdf.bytes.as_ref().unwrap().to_vec())))
            } else {
                ResultKind::Conversion(Arc::new(image.bytes.as_ref().unwrap().to_vec()))
            };
            // Model a conversion reply already delivered by the native worker. A Combine
            // request made the open non-activating, but conversion still creates a focused tab.
            app.pending_opens.push(PendingOpen {
                token: 1,
                name: name.into(),
                path: None,
                stamp: None,
                activate: false,
                after_open: None,
                recovered: None,
                then: None,
                display_override: None,
                ready: Some(ready),
                reopen: false,
                target_group: None,
            });
            let send = pending(&mut app, 1);
            send.send(vec![Ok(image)]).unwrap();
            app.poll_pending_opens(&ctx);
            assert_eq!(app.active_ids().map(|(_, doc)| doc), Some(source));
            assert_eq!(app.views.len(), 1);
            app.process_window_drops(&ctx);
            let added = app.session.get(source).unwrap().added();
            assert_eq!(added.len(), 1);
            assert_eq!(added[0].page, 1);
            app.poll_pending_opens(&ctx);
            assert_eq!(app.views.len(), 2);
            assert_eq!(app.session.get(app.views[1].id).unwrap().name, "converted.pdf");
            assert!(app.session.get(app.views[1].id).unwrap().added().is_empty());
            assert!(app.pending_opens.is_empty());
        }
    }

    #[test]
    fn browser_drop_defers_initial_portfolio_activation_until_the_edit_finishes() {
        let (mut app, ctx, image, _) = fixture();
        let source = app.views[0].id;
        let send = pending(&mut app, 0);
        app.portfolio_initial = Some((source, "pending.pdf".into()));
        app.present_portfolios(&ctx);
        assert!(app.portfolio_initial.is_some());
        send.send(vec![Ok(image)]).unwrap();
        app.process_window_drops(&ctx);
        assert_eq!(app.session.get(source).unwrap().added().len(), 1);
        app.present_portfolios(&ctx);
        assert!(app.portfolio_initial.is_none());
    }

    #[test]
    fn browser_open_drop_defers_initial_portfolio_attachment() {
        let (mut app, ctx, _, pdf) = fixture();
        let source = app.views[0].id;
        let (send, receive) = mpsc::channel();
        app.pending_drops.batches.push_back((DropMode::Open, DropFiles::Reading(receive)));
        app.portfolio_initial = Some((source, "pending.pdf".into()));
        app.process_window_drops(&ctx);
        app.present_portfolios(&ctx);
        assert!(app.portfolio_initial.is_some(), "the accepted open must complete before automatic presentation");
        send.send(vec![Ok(pdf)]).unwrap();
        app.process_window_drops(&ctx);
        app.present_portfolios(&ctx);
        assert!(app.portfolio_initial.is_none());
        assert_eq!(app.views.len(), 2);
        assert_eq!(app.active_ids().unwrap().1, app.views[1].id);
    }

    #[test]
    fn browser_drop_queued_images_and_pages_follow_only_the_app_image_insert() {
        let (mut app, ctx, image, pdf) = fixture();
        let source = app.views[0].id;
        let first = pending(&mut app, 0);
        let second = pending(&mut app, 1);
        app.insert_dropped(&ctx, vec![pdf], 2);
        first.send(vec![Ok(image.clone())]).unwrap();
        second.send(vec![Ok(image)]).unwrap();
        app.process_window_drops(&ctx);
        let doc = app.session.get(source).unwrap();
        assert_eq!(doc.added().iter().map(|added| added.page).collect::<Vec<_>>(), vec![0, 1]);
        assert_eq!(doc.info.pages.len(), 3);
    }

    #[test]
    fn browser_drop_queued_before_user_edit_remains_stale() {
        let (mut app, ctx, image, pdf) = fixture();
        let source = app.views[0].id;
        let first = pending(&mut app, 0);
        let stale = pending(&mut app, 1);
        app.insert_dropped(&ctx, vec![pdf], 2);
        first.send(vec![Ok(image.clone())]).unwrap();
        app.process_window_drops(&ctx);
        assert_eq!(app.session.get(source).unwrap().added().len(), 1);
        app.add_image(&ctx, "user-edit.png".into(), image.bytes.as_ref().unwrap().to_vec());
        stale.send(vec![Ok(image)]).unwrap();
        app.process_window_drops(&ctx);
        let doc = app.session.get(source).unwrap();
        assert_eq!(doc.added().len(), 2);
        assert_eq!(doc.info.pages.len(), 2);
    }

    #[test]
    fn browser_drop_reveals_its_captured_page_after_navigation() {
        for delayed in [false, true] {
            let (mut app, ctx, image, _) = fixture();
            // Native files may already be ready, while a browser read may finish later.
            let send = if delayed {
                Some(pending(&mut app, 0))
            } else {
                app.open_dropped(&ctx, vec![image.clone()]);
                None
            };
            app.views[0].go_to_page(1);
            if let Some(send) = send {
                send.send(vec![Ok(image)]).unwrap();
            }
            app.process_window_drops(&ctx);
            assert_eq!(app.views[0].current(), 0);
            assert_eq!(app.views[0].session.content.selected.map(|(page, _)| page), Some(0));
        }
    }

    fn pending_combine(app: &mut PdfCraftApp) -> mpsc::Sender<DropReads> {
        let (send, receive) = mpsc::channel();
        app.pending_drops.batches.push_back((DropMode::Combine, DropFiles::Reading(receive)));
        send
    }

    #[test]
    fn browser_drop_closing_combine_ends_only_that_drafts_pending_inputs() {
        for reopen in [false, true] {
            let (mut app, ctx, image, pdf) = fixture();
            app.open_combine_tab();
            let send = pending_combine(&mut app);
            app.close_combine_tab(&ctx);
            if reopen {
                app.open_combine_tab();
                app.drop_into_combine(&ctx, vec![image]);
            }
            // A cancelled read can finish after a replacement draft was opened.
            let _ = send.send(vec![Ok(pdf)]);
            app.process_window_drops(&ctx);
            assert_eq!(app.combine_showing(), reopen);
            assert_eq!(app.combine_draft.len(), usize::from(reopen));
            if reopen {
                assert_eq!(app.combine_draft[0].name, "photo.png");
            }
        }
    }

    #[test]
    fn browser_drop_combine_waits_for_accepted_inputs_before_committing() {
        let (mut app, ctx, image, pdf) = fixture();
        let bytes = pdf.bytes.as_ref().unwrap().to_vec();
        app.stage_combine(vec![("first.pdf".into(), bytes.clone()), ("second.pdf".into(), bytes)]);
        let send = pending_combine(&mut app);
        app.combine_staged(&ctx);
        assert!(app.combine_showing(), "the draft remains open while the accepted input is reading");
        assert_eq!(app.combine_draft.len(), 2);
        assert_eq!(app.views.len(), 1);
        send.send(vec![Ok(image)]).unwrap();
        app.process_window_drops(&ctx);
        assert_eq!(app.combine_draft.len(), 3);
        app.combine_staged(&ctx);
        assert!(!app.combine_showing());
        let (_, combined) = app.active_ids().unwrap();
        assert_eq!(app.session.get(combined).unwrap().info.pages.len(), 3);
    }

    #[test]
    fn browser_drop_mixed_pdf_open_waits_for_other_accepted_images() {
        let (mut app, ctx, image, pdf) = fixture();
        let source = app.views[0].id;
        let first = pending(&mut app, 0);
        let second = pending(&mut app, 1);
        let third = file("third.pdf", pdf.bytes.as_ref().unwrap().to_vec());
        first.send(vec![Ok(pdf), Ok(image.clone())]).unwrap();
        app.process_window_drops(&ctx);
        assert_eq!(app.session.get(source).unwrap().added().len(), 1);
        assert_eq!(app.active_ids().map(|(_, doc)| doc), Some(source));
        second.send(vec![Ok(image), Ok(third)]).unwrap();
        app.process_window_drops(&ctx);
        assert_eq!(app.session.get(source).unwrap().added().len(), 2);
        assert_eq!(app.views.len(), 3);
        for (view, name) in app.views[1..].iter().zip(["other.pdf", "third.pdf"]) {
            let doc = app.session.get(view.id).unwrap();
            assert_eq!(doc.name, name);
            assert!(doc.added().is_empty());
        }
        assert_eq!(app.active_ids().map(|(_, doc)| doc), Some(app.views[2].id));
    }

    #[test]
    fn browser_drop_mixed_pdf_does_not_override_real_target_invalidation() {
        for change in ["switch", "edit", "close"] {
            let (mut app, ctx, image, pdf) = fixture();
            let source = app.views[0].id;
            let first = pending(&mut app, 0);
            let second = pending(&mut app, 1);
            first.send(vec![Ok(pdf.clone()), Ok(image.clone())]).unwrap();
            app.process_window_drops(&ctx);
            match change {
                "switch" => app.open_bytes(&ctx, "user-opened.pdf", None, pdf.bytes.as_ref().unwrap().to_vec()).unwrap(),
                "edit" => app.add_image(&ctx, "user-edit.png".into(), image.bytes.as_ref().unwrap().to_vec()),
                _ => app.close_tab(0),
            }
            second.send(vec![Ok(image)]).unwrap();
            app.process_window_drops(&ctx);
            if change == "close" {
                assert!(app.session.get(source).is_none());
            } else {
                let expected = if change == "edit" { 2 } else { 1 };
                assert_eq!(app.session.get(source).unwrap().added().len(), expected);
            }
            for view in app.views.iter().filter(|v| v.id != source) {
                assert!(app.session.get(view.id).unwrap().added().is_empty());
            }
        }
    }

    #[test]
    fn browser_drop_native_page_and_combine_use_only_available_unchanged_sources() {
        for combine in [false, true] {
            for change in ["stable", "replaced", "missing_before_read", "missing_at_drop", "supplied_bytes"] {
                let (mut app, ctx, _, pdf) = fixture();
                let source = app.views[0].id;
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("native.pdf");
                if change != "missing_at_drop" {
                    std::fs::write(&path, pdf.bytes.as_ref().unwrap()).unwrap();
                }
                let mut dropped = OsFile::default();
                dropped.name = "native.pdf".into();
                dropped.path = Some(path.clone());
                if change == "supplied_bytes" {
                    dropped.bytes = pdf.bytes.clone();
                }
                if combine {
                    app.open_combine_tab();
                    app.drop_into_combine(&ctx, vec![dropped]);
                } else {
                    app.insert_dropped(&ctx, vec![dropped], 2);
                }
                if matches!(change, "replaced" | "supplied_bytes") {
                    let replacement = app.session.create_blank(100.0, 200.0, 3).unwrap();
                    std::fs::remove_file(&path).unwrap();
                    std::fs::write(&path, replacement.as_ref()).unwrap();
                } else if change == "missing_before_read" {
                    std::fs::remove_file(&path).unwrap();
                }
                app.process_window_drops(&ctx);
                let accepted = matches!(change, "stable" | "supplied_bytes");
                if combine {
                    assert_eq!(app.combine_draft.len(), usize::from(accepted), "{change}");
                    if accepted {
                        assert_eq!(app.combine_draft[0].pages, 1, "{change}");
                    }
                } else {
                    assert_eq!(app.session.get(source).unwrap().info.pages.len(), if accepted { 3 } else { 2 }, "{change}");
                }
            }
        }
    }

    #[test]
    fn browser_drop_combine_resumes_after_an_unrelated_read_disconnects() {
        let (mut app, ctx, _, pdf) = fixture();
        let earlier = pending(&mut app, 0);
        app.open_combine_tab();
        app.drop_into_combine(&ctx, vec![pdf]);
        app.process_window_drops(&ctx);
        drop(earlier);
        app.process_window_drops(&ctx);
        assert_eq!(app.combine_draft.len(), 1);
        assert!(app.combine_showing());
    }

    #[test]
    fn browser_drop_late_combine_keeps_the_users_document_and_page_drop() {
        let (mut app, ctx, _, pdf) = fixture();
        let source = app.views[0].id;
        app.open_combine_tab();
        let send = pending_combine(&mut app);
        app.active = Some(0);
        app.combine_tab.focused = false;
        app.insert_dropped(&ctx, vec![pdf.clone()], 2);
        send.send(vec![Ok(pdf)]).unwrap();
        app.process_window_drops(&ctx);
        assert_eq!(app.combine_draft.len(), 1, "the already accepted Combine file still joins its draft");
        assert_eq!(app.active_ids().map(|(_, doc)| doc), Some(source));
        assert_eq!(app.session.get(source).unwrap().info.pages.len(), 3);
    }

    #[test]
    fn browser_drop_insert_picker_waits_for_the_close_decision() {
        use craft::host::{Picked, ScriptedFiles};
        let (mut app, ctx, _, pdf) = fixture();
        let source = app.views[0].id;
        let service = std::sync::Arc::new(ScriptedFiles::held());
        app.host = std::sync::Arc::new(craft::host::Host::builder(crate::APP_INFO).files(service.clone()).build());
        app.insert_from_file_dialog();
        app.close_guard = Some(craft::quit::CloseGuard::new(craft::quit::CloseScope::Close, vec![source]));
        assert!(service.answer(Picked::Contents(vec![(pdf.name, pdf.bytes.unwrap().to_vec())])).is_some());
        app.process_picks(&ctx);
        assert_eq!(app.session.get(source).unwrap().info.pages.len(), 2);
        app.close_guard = None;
        app.process_picks(&ctx);
        assert_eq!(app.session.get(source).unwrap().info.pages.len(), 3);
    }

    #[test]
    fn browser_drop_image_picker_waits_for_close_without_blocking_the_save_picker() {
        use craft::host::{PickRequest, Picked, ScriptedFiles};
        for discard in [false, true] {
            let (mut app, ctx, image, _) = fixture();
            let source = app.views[0].id;
            let service = std::sync::Arc::new(ScriptedFiles::held());
            app.host = std::sync::Arc::new(craft::host::Host::builder(crate::APP_INFO).files(service.clone()).build());
            app.add_image_dialog();
            app.close_guard = Some(craft::quit::CloseGuard::new(craft::quit::CloseScope::Close, vec![source]));
            assert!(service.answer(Picked::Contents(vec![(image.name, image.bytes.unwrap().to_vec())])).is_some());
            app.process_picks(&ctx);
            assert!(app.session.get(source).unwrap().added().is_empty(), "the image must wait until the close decision");
            // A save picker belonging to the open decision can still complete even while the
            // earlier image answer is held. Do not write a real output for this regression.
            let finished = std::rc::Rc::new(std::cell::Cell::new(false));
            let callback = finished.clone();
            app.pick_file(PickRequest::save("close.save"), None, move |_, _, _| callback.set(true));
            assert!(service.answer(Picked::Cancelled).is_some());
            app.process_picks(&ctx);
            assert!(finished.get());
            app.close_guard = None;
            if discard {
                app.close_tab(0);
            }
            app.process_picks(&ctx);
            if discard {
                assert!(app.session.get(source).is_none());
            } else {
                assert_eq!(app.session.get(source).unwrap().added().len(), 1);
            }
        }
    }

    #[test]
    fn browser_drop_two_page_inserts_never_reuse_stale_numeric_positions() {
        let (mut app, ctx, _, pdf) = fixture();
        let source = app.views[0].id;
        app.insert_dropped(&ctx, vec![pdf.clone()], 0);
        app.insert_dropped(&ctx, vec![pdf], 1);
        app.process_window_drops(&ctx);
        assert_eq!(app.session.get(source).unwrap().info.pages.len(), 3, "the second stale numeric destination is not silently shifted");
    }

    #[test]
    fn browser_drop_failed_image_does_not_queue_an_empty_edit() {
        let (mut app, ctx, _image, pdf) = fixture();
        let source = app.views[0].id;
        let send = pending(&mut app, 0);
        send.send(vec![Err(("photo.png".into(), "refused".into())), Ok(pdf)]).unwrap();
        app.process_window_drops(&ctx);
        assert!(app.session.get(source).unwrap().added().is_empty());
        assert_eq!(app.session.get(app.views[1].id).unwrap().name, "other.pdf");
        assert!(app.pending_drops.batches.is_empty());
    }
}

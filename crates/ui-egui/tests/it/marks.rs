//! Header & footer, watermark and background dialogs in the real shell (egui_kittest).

use crate::support;
use crate::support::AppHarness as _;
use craft::host::ManualJobs;
use craft::pages::ui::PageRangeOptions;
use craft::pages::{PageRange, PageScope, Subset};
use craft::ui::dialog::{DialogId, dialog_id};
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_engine::MarkKind;
use pdfcraft_ui_egui::PdfCraftApp;
use serde_json::json;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

const BOX_LABELS: [&str; 6] =
    ["Left Header Text", "Center Header Text", "Right Header Text", "Left Footer Text", "Center Footer Text", "Right Footer Text"];
const WATERMARK_TEXT: &str = "Text";
const REPLACE: &str = "Page 1 paints its own white backdrop, which would hide the background. Replace it";

const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R >> endobj
5 0 obj << /Type /Page /Parent 2 0 R >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// Keeps every texture the app uploads, so a test can read what a picture it paints shows.
#[derive(Clone, Default)]
struct Uploads(Arc<std::sync::Mutex<std::collections::HashMap<egui::TextureId, Arc<egui::ColorImage>>>>);

impl egui_kittest::TestRenderer for Uploads {
    fn handle_delta(&mut self, delta: &mut egui::TexturesDelta) {
        let mut seen = self.0.lock().unwrap();
        for (id, images) in delta.set.drain() {
            for d in images.into_iter().filter(|d| d.pos.is_none()) {
                let egui::ImageData::Color(image) = d.image;
                seen.insert(id, image);
            }
        }
        // Freed textures stay readable: ids are never reused.
        delta.free.clear();
    }

    fn render(&mut self, _: &egui::Context, _: &egui::FullOutput) -> Result<image::RgbaImage, String> {
        Err("this renderer only keeps the uploads".into())
    }
}

/// The app in a harness whose background jobs wait until the test releases them.
struct Rig {
    h: Harness<'static, PdfCraftApp>,
    jobs: Arc<ManualJobs>,
    uploads: Uploads,
}

impl Deref for Rig {
    type Target = Harness<'static, PdfCraftApp>;
    fn deref(&self) -> &Self::Target {
        &self.h
    }
}

impl DerefMut for Rig {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.h
    }
}

impl Rig {
    /// Runs `n` frames, releasing the queued jobs before each.
    fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.jobs.run_all();
            self.h.step();
        }
    }
}

/// The app on a host built over `ManualJobs`.
fn harness() -> Rig {
    harness_with(FIXTURE.to_vec())
}

fn harness_with(pdf: Vec<u8>) -> Rig {
    harness_with_files(pdf, Arc::new(craft::host::ScriptedFiles::new()))
}

fn harness_with_files(pdf: Vec<u8>, files: Arc<craft::host::ScriptedFiles>) -> Rig {
    let jobs = Arc::new(ManualJobs::new());
    let uploads = Uploads::default();
    let on = jobs.clone();
    let h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).renderer(uploads.clone()).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = support::test_app(support::host_with(on.clone(), files.clone()));
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf.clone()).unwrap();
            app
        }
    });
    let mut rig = Rig { h, jobs, uploads };
    rig.steps(4);
    rig
}

fn marks(h: &Rig) -> Vec<MarkKind> {
    let s = h.state();
    s.session.get(s.views[0].id).unwrap().marks().to_vec()
}

fn dialog_of(kind: MarkKind) -> DialogId {
    let name = match kind {
        MarkKind::HeaderFooter => "header_footer",
        MarkKind::Watermark => "watermark",
        MarkKind::Background => "background",
        _ => "printer_marks",
    };
    dialog_id(format!("marks.{name}"))
}

fn is_open(h: &Rig) -> bool {
    !h.state().dialogs.is_empty()
}

/// A copy of the open marks dialog's fields.
fn fields(h: &Rig, kind: MarkKind) -> DialogFields {
    h.state().dialogs.get_by_id::<HostedParamDialog>(dialog_of(kind)).expect("the dialog is open").fields().clone()
}

/// Sets a field as `ui.dialog.set` does, for the rows with no control path a click or typing reaches.
fn set_field(h: &mut Rig, kind: MarkKind, field: &str, value: serde_json::Value) {
    let ctx = h.ctx.clone();
    h.state_mut().dialogs.set_json_field(&ctx, dialog_of(kind), field, value).unwrap();
    h.steps(1);
}

fn set_range(h: &mut Rig, kind: MarkKind, range: PageRange) {
    // PLAN: assumed `FieldValue: Serialize`, the JSON form `set_json_field` takes for the range row.
    let value = serde_json::to_value(PageRangeOptions::field_value(&range)).unwrap();
    set_field(h, kind, "range", value);
}

fn type_into(h: &mut Rig, label: &str, text: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, label).focus();
    h.steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, label).type_text(text);
    h.steps(2);
}

fn ok_disabled(h: &Rig) -> bool {
    h.query_by(|n| n.label().as_deref() == Some("OK") && n.is_disabled()).is_some()
}

#[test]
fn header_and_footer_dialog_inserts_tokens_and_applies_to_a_subset() {
    let mut h = harness();
    assert!(!h.execute("edit.header_footer.remove"), "nothing to remove yet");
    assert!(h.execute("edit.header_footer"));
    h.steps(3);
    assert!(is_open(&h));
    // The right footer box takes the page-number token.
    h.get_by_role_and_label(egui::accesskit::Role::Label, BOX_LABELS[5]);
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, BOX_LABELS[5]).click();
    h.steps(2);
    h.get_by_label("Insert Page Number").click();
    h.steps(2);
    assert_eq!(fields(&h, MarkKind::HeaderFooter).text("hf.text.5"), Some("<<1>>"));
    set_range(&mut h, MarkKind::HeaderFooter, PageRange { subset: Subset::Odd, ..PageRange::default() });
    h.get_by_label("OK").click();
    h.steps(4);
    assert!(!is_open(&h));
    assert_eq!(marks(&h), [MarkKind::HeaderFooter]);
    // Update and Remove are now available.
    assert!(h.execute("edit.header_footer.update"));
    h.steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Update Header and Footer");
    h.get_by_label("Cancel").click();
    h.steps(2);
    assert!(h.execute("edit.header_footer.remove"));
    assert!(marks(&h).is_empty());
}

/// Adds the header and footer `settings` to `pages`, as an earlier session would have.
fn add_header(h: &mut Rig, pages: Vec<usize>, settings: pdfcraft_engine::HeaderFooter) {
    let ctx = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::AddHeaderFooter { pages, settings, replace: false }));
    h.steps(2);
}

fn centre_header(text: &str) -> pdfcraft_engine::HeaderFooter {
    let mut settings = pdfcraft_engine::HeaderFooter::default();
    settings.text[1] = text.into();
    settings
}

/// The headers and footers in the document: each one's centre header text and its pages.
fn header_texts(h: &Rig) -> Vec<(String, Vec<usize>)> {
    let s = h.state();
    s.session.get(s.views[0].id).unwrap().header_footers().into_iter().map(|m| (m.settings.text[1].clone(), m.pages)).collect()
}

/// #5785: with several headers and footers, Update reaches any of them, on the page it opens on
/// or through the list, and changes that one alone.
#[test]
fn update_can_change_an_earlier_header_and_footer() {
    let mut h = harness();
    add_header(&mut h, vec![0, 1], centre_header("Earlier"));
    add_header(&mut h, vec![2], centre_header("Later"));
    add_header(&mut h, vec![0, 1, 2], centre_header("Over all"));

    assert!(h.execute("edit.header_footer.update"));
    h.steps(3);
    assert_eq!(fields(&h, MarkKind::HeaderFooter).text("hf.text.1"), Some("Over all"), "the newest on the page shown");
    // Chosen through the list, as a user would: open it, then click the earlier one.
    h.query_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|n| n.value().is_some_and(|v| v.ends_with(": Over all")))
        .expect("the list of headers and footers, showing the newest")
        .click();
    h.steps(2);
    h.get_by_label_contains(": Earlier").click();
    h.steps(3);
    assert_eq!(fields(&h, MarkKind::HeaderFooter).text("hf.text.1"), Some("Earlier"), "the dialog fills in from the one chosen");
    assert_eq!(h.state().marks_draft.pages(3, 0, &[]), [0, 1], "on its own pages");
    set_field(&mut h, MarkKind::HeaderFooter, "hf.text.1", json!("Changed"));
    h.steps(2);
    h.get_by_label("OK").click();
    h.steps(4);
    assert_eq!(
        header_texts(&h),
        [("Changed".to_string(), vec![0, 1]), ("Over all".to_string(), vec![0, 1, 2]), ("Later".to_string(), vec![2])],
        "the others are as they were, and the changed one is still under the one added after it"
    );
}

/// Update shows a header and footer's size and start number as they are, even past the range
/// the dialog's own controls step through, so changing only its text keeps them.
#[test]
fn update_keeps_a_size_and_start_number_the_controls_do_not_reach() {
    let mut h = harness();
    add_header(&mut h, vec![0], pdfcraft_engine::HeaderFooter { font_size: 100.0, start_number: 1_000_000, ..centre_header("Big") });
    assert!(h.execute("edit.header_footer.update"));
    h.steps(3);
    set_field(&mut h, MarkKind::HeaderFooter, "hf.text.1", json!("Bigger"));
    h.steps(2);
    h.get_by_label("OK").click();
    h.steps(4);
    let s = h.state();
    let found = s.session.get(s.views[0].id).unwrap().header_footers();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].settings.text[1].as_str(), found[0].settings.font_size, found[0].settings.start_number), ("Bigger", 100.0, 1_000_000));
}

/// FredApps on #6352: with two headers and footers on one page, Update of either previews the
/// page with the other still on it, as OK leaves it, so a replacement that would overlap it shows
/// as overlapping. Choosing the other one draws the page again, without that one instead.
#[test]
fn update_previews_the_other_header_and_footer_on_the_page() {
    let mut h = harness_with(content_fixture());
    let red = |c: egui::Color32| c.r() > 200 && c.g() < 80 && c.b() < 80;
    let blue = |c: egui::Color32| c.b() > 150 && c.r() < 100 && c.g() < 100;
    let mut header = centre_header("RED HEADER");
    (header.color, header.font_size) = ([1.0, 0.0, 0.0], 40.0);
    let mut footer = pdfcraft_engine::HeaderFooter { color: [0.0, 0.0, 1.0], font_size: 40.0, ..Default::default() };
    footer.text[4] = "BLUE FOOTER".into();
    add_header(&mut h, vec![0], header);
    add_header(&mut h, vec![0], footer);

    assert!(h.execute("edit.header_footer.update"));
    h.steps(2);
    assert_eq!(fields(&h, MarkKind::HeaderFooter).text("hf.text.4"), Some("BLUE FOOTER"), "the newest on the page");
    let page = wait_for_preview(&mut h, "the page without the blue footer", |i| count(i, blue) == 0).image;
    assert!(count(&page, red) > 40, "the red header OK keeps is in the preview");
    assert!(preview_over(&h).is_none(), "nothing is drawn over the newest");
    assert!(h.query_by_label("Replaces this header and footer, and no other.").is_some(), "the note says so");

    let at = h.state().marks_draft.header_footers.iter().position(|m| m.settings.text[1] == "RED HEADER").unwrap();
    set_field(&mut h, MarkKind::HeaderFooter, "hf.which", json!(format!("recorded.{at}")));
    h.steps(2);
    assert_eq!(fields(&h, MarkKind::HeaderFooter).text("hf.text.1"), Some("RED HEADER"));
    // OK puts the new header where the red one is, under the blue footer added after it: the preview draws the
    // draft on the page without either, and the blue footer over the draft.
    let under = wait_for_preview(&mut h, "the page without the red header", |i| count(i, red) == 0 && count(i, blue) == 0);
    let over = (0..200)
        .find_map(|_| {
            h.steps(1);
            preview_over(&h)
        })
        .expect("the blue footer is painted over the draft");
    assert!(count(&over.image, blue) > 40 && count(&over.image, red) == 0, "now the blue footer stays in the preview, over the new header");
    assert!(over.at > under.at, "painted after the page and the draft");
    near(over.rect.left(), under.rect.left(), "at the page's place, across");
    near(over.rect.top(), under.rect.top(), "at the page's place, down");
    near(over.rect.width(), under.rect.width(), "at the page's size");
    h.get_by_label("Cancel").click();
    h.steps(2);
    assert_eq!(header_texts(&h).len(), 2, "previewing changed nothing");
}

#[test]
fn header_and_footer_dialog_draws_in_the_chosen_face() {
    // #3754: the dialog offers Helvetica, Times and Courier (it only said "Font: Helvetica"),
    // and the face chosen is the one the page's header is drawn in.
    let mut h = harness();
    assert!(h.execute("edit.header_footer"));
    h.steps(3);
    let font = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Font");
    assert_eq!(font.value().as_deref(), Some("Helvetica"));
    font.click();
    h.steps(2);
    h.get_by_label("Times").click();
    h.steps(2);
    type_into(&mut h, BOX_LABELS[0], "Serif");
    h.get_by_label("OK").click();
    h.steps(4);
    assert_eq!(marks(&h), [MarkKind::HeaderFooter]);
    let s = h.state();
    let doc = pdfcraft_cos::Document::open(s.session.get(s.views[0].id).unwrap().bytes.clone()).unwrap();
    let page = &pdfcraft_model::pages(&doc)[0];
    let res = doc.resolve(page.dict.get(b"Resources").unwrap());
    let fonts = doc.resolve(res.as_dict().unwrap().get(b"Font").unwrap()).as_dict().cloned().unwrap();
    let face = doc.resolve(fonts.get(b"PCTimes").expect("Times is added")).as_dict().cloned().unwrap();
    assert_eq!(face.name(b"BaseFont"), Some(&b"Times-Roman"[..]));
}

#[test]
fn header_and_footer_dialog_can_shrink_the_page_content() {
    let mut h = harness();
    assert!(h.execute("edit.bates"));
    h.steps(3);
    assert_eq!(fields(&h, MarkKind::HeaderFooter).bool("shrink"), Some(false), "off by default, as in Acrobat");
    h.get_by_label("Shrink the page content to make room for the header and footer").click();
    h.steps(2);
    assert_eq!(fields(&h, MarkKind::HeaderFooter).bool("shrink"), Some(true));
    h.get_by_label("OK").click();
    h.steps(4);
    assert!(!is_open(&h));
    assert_eq!(marks(&h), [MarkKind::HeaderFooter]);
}

#[test]
fn watermark_and_background_dialogs() {
    let mut h = harness();
    h.execute("edit.watermark");
    h.steps(2);
    assert!(ok_disabled(&h), "OK waits for text");
    h.get_by_label("Horizontal offset from centre");
    type_into(&mut h, WATERMARK_TEXT, "DRAFT");
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Add Watermark").get_by_label("OK").click();
    h.steps(3);
    h.execute("edit.background");
    h.steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Add Background").get_by_label("OK").click();
    h.steps(3);
    assert_eq!(marks(&h).len(), 2);
}

fn name_watermark_preset(h: &mut Rig, command: &str, name: &str) {
    // The child dialog's name is entered using the keyboard.
    h.get_by_role_and_label(egui::accesskit::Role::Button, command).click();
    h.steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Name").focus();
    h.steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Name").type_text(name);
    h.steps(1);
    h.key_press(egui::Key::Enter);
    h.steps(4);
}

#[test]
fn watermark_presets_survive_restart_with_source_and_appearance() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-watermark-presets-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = || pdfcraft_ui_egui::settings::Store::open_with(craft::settings::OpenOptions::new(craft::settings::Location::Dir(dir.clone()))).0;
    let (png, source_pdf) = save_watermark_presets(store());
    let kind = MarkKind::Watermark;

    // Reopen with an empty file picker and a different target range.
    let mut h = harness();
    h.state_mut().attach_settings(store());
    assert!(h.execute("edit.watermark"));
    h.steps(3);
    let range = PageRange { scope: PageScope::Range, from: 2, to: Some(2), subset: Subset::All };
    set_range(&mut h, kind, range);
    set_field(&mut h, kind, "preset", json!("Review"));
    let f = fields(&h, kind);
    assert_eq!(f.text("source"), Some("text"));
    assert_eq!(f.text("wm.text"), Some("Review copy"));
    assert_eq!(f.bool("wm.fit"), Some(false));
    assert_eq!(f.number("wm.size"), Some(42.0));
    assert_eq!(f.number("wm.rotation"), Some(-45.0));
    assert!((f.number("wm.opacity").unwrap() - 55.0).abs() < 1e-8);
    assert_eq!(f.number("wm.offset.0"), Some(15.0));
    assert_eq!(f.number("wm.offset.1"), Some(-10.0));
    assert_eq!(h.state().marks_draft.wm.color, [1.0, 0.0, 0.0]);
    assert_eq!(PageRangeOptions::value(&f, "range"), Some(range));
    h.get_by_label("OK").click();
    h.steps(4);
    assert!(!is_open(&h));
    assert_eq!(marks(&h), [kind]);
    check_watermark_files(&mut h, &png, &source_pdf);
    drop(h);
    std::fs::remove_dir_all(dir).unwrap();
}

fn save_watermark_presets(store: pdfcraft_ui_egui::settings::Store) -> (Vec<u8>, Vec<u8>) {
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])))
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let png = image.into_inner();
    let source_pdf = content_fixture();
    let files = Arc::new(craft::host::ScriptedFiles::answering([
        craft::host::Picked::Contents(vec![("seal.png".into(), png.clone())]),
        craft::host::Picked::Contents(vec![("source.pdf".into(), source_pdf.clone())]),
    ]));
    let mut h = harness_with_files(FIXTURE.to_vec(), files);
    h.state_mut().attach_settings(store);
    assert!(h.execute("edit.watermark"));
    h.steps(2);
    let kind = MarkKind::Watermark;
    for (key, value) in [
        ("wm.text", json!("Review copy")),
        ("wm.fit", json!(false)),
        ("wm.size", json!(42)),
        ("marks.wm.colour", json!([1.0, 0.0, 0.0])),
        ("wm.rotation", json!(-45)),
        ("wm.opacity", json!(55)),
        ("wm.behind", json!("above")),
        ("wm.offset.0", json!(15)),
        ("wm.offset.1", json!(-10)),
    ] {
        set_field(&mut h, kind, key, value);
    }
    name_watermark_preset(&mut h, "Save preset…", "Review");
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "File").click();
    h.steps(2);
    h.get_by_label("Browse…").click();
    h.steps(3);
    set_field(&mut h, kind, "file.scale", json!(45));
    set_field(&mut h, kind, "wm.opacity", json!(40));
    name_watermark_preset(&mut h, "Save preset…", "Small seal");
    h.get_by_label("Browse…").click();
    h.steps(3);
    set_field(&mut h, kind, "file.page", json!(2));
    name_watermark_preset(&mut h, "Save preset…", "Letterhead");
    assert_eq!(fields(&h, kind).text("wm.text"), Some("Review copy"));
    set_field(&mut h, kind, "preset", json!("Review"));
    assert_eq!(fields(&h, kind).int("file.page"), Some(2));
    assert_eq!(h.state().marks_draft.file.as_ref().unwrap().1.as_slice(), source_pdf);
    h.get_by_label("Cancel").click();
    h.steps(3);
    assert!(marks(&h).is_empty(), "saving a preset does not edit the document");
    (png, source_pdf)
}

fn check_watermark_files(h: &mut Rig, png: &[u8], source_pdf: &[u8]) {
    let kind = MarkKind::Watermark;
    assert!(h.execute("edit.watermark.update"));
    h.steps(3);
    set_field(h, kind, "preset", json!("Letterhead"));
    let f = fields(h, kind);
    assert_eq!(f.bool("file.is_pdf"), Some(true));
    assert_eq!(f.int("file.page"), Some(2));
    assert_eq!(h.state().marks_draft.file.as_ref().unwrap().1.as_slice(), source_pdf);
    name_watermark_preset(h, "Rename preset…", "Second page");
    assert_eq!(fields(h, kind).text("preset"), Some("Second page"));
    h.get_by_label("Delete preset").click();
    h.steps(3);
    assert_eq!(h.state().marks_draft.file.as_ref().unwrap().1.as_slice(), source_pdf, "deleting a preset keeps the current draft");
    let ctx = h.ctx.clone();
    assert!(h.state_mut().dialogs.set_json_field(&ctx, dialog_of(kind), "preset", json!("Second page")).is_err());
    set_field(h, kind, "preset", json!("Small seal"));
    let f = fields(h, kind);
    assert_eq!(f.text("source"), Some("file"));
    assert_eq!(f.text("file.path"), Some("seal.png"));
    assert_eq!(f.bool("file.is_pdf"), Some(false));
    assert_eq!(f.number("file.scale"), Some(45.0));
    assert_eq!(f.number("wm.opacity"), Some(40.0));
    let (name, bytes) = h.state().marks_draft.file.as_ref().unwrap();
    assert_eq!(name, "seal.png");
    assert_eq!(bytes.as_slice(), png);
    wait_for(h, "the saved seal", one_mark);
    h.get_by_label("OK").click();
    h.steps(4);
    assert!(!is_open(h));
    assert_eq!(marks(h), [kind]);
    let app = h.state();
    assert_eq!(app.session.get(app.views[0].id).unwrap().can_undo(), Some("Update watermark"));
}

#[test]
fn multiline_watermark_keeps_dialog_controls_visible() {
    let mut h = harness();
    assert!(h.execute("edit.watermark"));
    h.steps(2);
    let text = "DRAFT\n".repeat(49) + "FINAL";
    type_into(&mut h, WATERMARK_TEXT, &text);
    h.key_press(egui::Key::Enter);
    h.steps(2);
    let text = text + "\n";
    assert_eq!(fields(&h, MarkKind::Watermark).text("wm.text"), Some(text.as_str()));

    let dialog = h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Add Watermark");
    let viewport = h.ctx.viewport_rect();
    for label in ["Horizontal offset from centre", "OK", "Cancel"] {
        let rect = dialog.get_by_label(label).rect();
        assert!(viewport.contains_rect(rect), "{label} is outside the viewport: {rect:?}");
    }
    dialog.get_by_label("OK").click();
    h.steps(3);
    assert!(!is_open(&h));
    assert_eq!(marks(&h), [MarkKind::Watermark]);
}

#[test]
fn backgrounds_and_watermarks_from_a_file() {
    let files = Arc::new(craft::host::ScriptedFiles::answering([craft::host::Picked::Contents(vec![("letterhead.pdf".into(), FIXTURE.to_vec())])]));
    let mut h = harness_with_files(FIXTURE.to_vec(), files);
    h.execute("edit.background");
    h.steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "File").click();
    h.steps(2);
    assert!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "File").value().unwrap_or_default().is_empty());
    assert!(ok_disabled(&h), "OK waits for a file");
    h.get_by_label("Browse…").click();
    h.steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Add Background").get_by_role_and_label(egui::accesskit::Role::SpinButton, "Page number");
    h.get_by_role_and_label(egui::accesskit::Role::Slider, "Scale relative to target page");
    h.get_by_label("OK").click();
    h.steps(3);
    assert_eq!(marks(&h), vec![MarkKind::Background]);
    let s = h.state();
    assert_eq!(s.session.get(s.views[0].id).unwrap().can_undo(), Some("Add background"));
}

/// Three pages: a white backdrop of its own (as browsers write), a page-sized picture (a scan)
/// and bare paper.
fn backdrop_fixture() -> Vec<u8> {
    let stream = |data: &str| format!("<< /Length {} >> stream\n{data}\nendstream", data.len());
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 300 400] /Resources << /XObject << /Im0 9 0 R >> >> >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 7 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 8 0 R >>".into(),
        stream("q 1 1 1 rg 0 0 300 400 re f Q 0 g 20 20 50 50 re f"),
        stream("q 300 0 0 400 0 0 cm /Im0 Do Q"),
        stream("0 g 20 20 50 50 re f"),
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >> stream\n\u{80}\nendstream"
            .into(),
    ];
    let mut out = String::from("%PDF-1.7\n");
    for (i, o) in objs.iter().enumerate() {
        out.push_str(&format!("{} 0 obj {o} endobj\n", i + 1));
    }
    out.push_str("trailer << /Root 1 0 R >>\n%%EOF");
    out.into_bytes()
}

#[test]
fn the_background_dialog_offers_to_replace_a_white_backdrop_and_warns_about_scans() {
    let mut h = harness_with(backdrop_fixture());
    let backdrop = |h: &Rig, page| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().page_backdrop(page)
    };
    assert_eq!(backdrop(&h, 0), Some(pdfcraft_engine::Backdrop::Fill));
    h.execute("edit.background");
    h.steps(3);
    h.get_by_label("A picture covers page 2 (a scan?), so the background won't show there.");
    assert_eq!(fields(&h, MarkKind::Background).bool("replace_backdrop"), Some(true), "on by default");
    // Left unticked, the backdrop stays and still hides the background.
    h.get_by_label(REPLACE).click();
    h.steps(2);
    assert_eq!(fields(&h, MarkKind::Background).bool("replace_backdrop"), Some(false));
    h.get_by_label("OK").click();
    h.steps(3);
    assert_eq!(backdrop(&h, 0), Some(pdfcraft_engine::Backdrop::Fill));
    assert!(h.execute("edit.undo"));
    h.steps(2);
    // Reopened, the choice starts on again; ticked, the backdrop is replaced and the scan is
    // reported, not touched.
    h.execute("edit.background");
    h.steps(3);
    h.get_by_label(REPLACE);
    assert_eq!(fields(&h, MarkKind::Background).bool("replace_backdrop"), Some(true), "on again when the dialog opens");
    h.get_by_label("OK").click();
    h.steps(3);
    assert_eq!(backdrop(&h, 0), None);
    assert_eq!(backdrop(&h, 1), Some(pdfcraft_engine::Backdrop::Image));
    // Nothing left to replace: the offer is gone, and Update keeps the backdrop replaced.
    h.execute("edit.background.update");
    h.steps(3);
    assert!(h.query_by_label(REPLACE).is_none());
    h.get_by_label("OK").click();
    h.steps(3);
    assert_eq!(backdrop(&h, 0), None, "Update keeps the backdrop replaced");
}

/// The preview shows what OK will do to each page: the colour on bare paper and on a page whose
/// white backdrop is replaced, none on a scan, and none on that page with Replace unticked.
#[test]
fn the_background_preview_follows_the_replace_checkbox() {
    let mut h = harness_with(backdrop_fixture());
    assert!(h.execute("edit.background"));
    h.steps(3);
    h.get_by_label(REPLACE);
    let [red, green, blue] = fields(&h, MarkKind::Background).color("marks.bg.colour").unwrap().map(|c| (f64::from(c) * 255.0).round() as u8);
    let colour = egui::Color32::from_rgb(red, green, blue);
    let tint = |h: &mut Rig, page: usize| {
        show_page(h, page);
        wait_for_preview(h, "the page's picture", |_| true).tint
    };
    assert_eq!(tint(&mut h, 0), colour, "page 1's backdrop is replaced, so the colour shows");
    assert_eq!(tint(&mut h, 1), egui::Color32::WHITE, "a picture covers page 2");
    assert_eq!(tint(&mut h, 2), colour, "page 3 is bare paper");
    h.get_by_label(REPLACE).click();
    h.steps(2);
    assert_eq!(fields(&h, MarkKind::Background).bool("replace_backdrop"), Some(false));
    assert_eq!(tint(&mut h, 0), egui::Color32::WHITE, "unticked, page 1 keeps its backdrop, which hides the colour");
    assert_eq!(tint(&mut h, 2), colour, "page 3 has no backdrop to keep");
}

/// Remove background says which pages keep their own white backdrop off: here one whose
/// backdrop copy changed before the fill since the background replaced it.
#[test]
fn remove_background_says_which_pages_keep_their_own_backdrop_off() {
    let copy = "1 1 1 rg 0 0 300 400 re n 0 g 20 20 50 50 re f";
    let bg = "q 1 0 0 rg 0 0 300 400 re f Q";
    let fixture = format!(
        "%PDF-1.7\n\
         1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /Contents [4 0 R 5 0 R] >> endobj\n\
         4 0 obj << /PCMark /Background /Length {} >> stream\n{bg}\nendstream endobj\n\
         5 0 obj << /PCBackdrop << /Index 2 /Op (f) /Before <{}> >> /Length {} >> stream\n{copy}\nendstream endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
        bg.len(),
        "00".repeat(32),
        copy.len()
    );
    let mut h = harness_with(fixture.into_bytes());
    assert_eq!(marks(&h), [MarkKind::Background]);
    h.execute("edit.background.remove");
    h.steps(2);
    assert!(marks(&h).is_empty());
    assert_eq!(
        support::shown_notice(&h.h).as_deref(),
        Some("Page 1 changed after the background was added, so its own white backdrop stays off. It looks the same on white paper.")
    );
}

/// Two 300 × 400 pages with content (a dark bar), the second turned a quarter (/Rotate 90), so it
/// is shown landscape, 400 × 300.
fn content_fixture() -> Vec<u8> {
    let bar = "0 0 0 rg 40 300 220 60 re f";
    format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /Contents 5 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /Rotate 90 /Contents 5 0 R >> endobj
5 0 obj << /Length {} >>
stream
{bar}
endstream
endobj
trailer << /Root 1 0 R >>
%%EOF",
        bar.len()
    )
    .into_bytes()
}

/// The preview pager's position, read from its caption's accessible value: the shown page and the count.
fn is_pager(ak: &egui_kittest::kittest::AccessKitNode<'_>) -> bool {
    ak.role() == egui::accesskit::Role::Label && ak.numeric_value().is_some() && ak.label().is_some_and(|label| label.starts_with("Preview: page "))
}

fn pager(h: &Rig) -> (usize, usize) {
    let node = h.query_by(is_pager).expect("the preview has a pager");
    let ak = node.accesskit_node();
    (ak.numeric_value().unwrap_or_default() as usize, ak.label().unwrap().split_whitespace().last().unwrap().parse().unwrap())
}

/// Presses the pager's step button: the dialog's own, not the page navigation's of the same name.
fn press_step(h: &mut Rig, label: &str) {
    let node = h.query_by(is_pager).expect("the preview has a pager");
    // The caption and its step buttons are the children of one row.
    node.parent().expect("the pager sits in a row").get_by_label(label).click();
    h.steps(4);
}

/// Steps the preview to `page` (0-based) with the pager's buttons.
fn show_page(h: &mut Rig, page: usize) {
    for _ in 0..16 {
        let (shown, _) = pager(h);
        if shown == page + 1 {
            return;
        }
        press_step(h, if shown < page + 1 { "Next" } else { "Previous" });
    }
    panic!("the pager never reached page {}", page + 1);
}

/// The preview pane's picture as painted last frame.
struct Picture {
    /// Paint order of the mesh.
    at: usize,
    rect: egui::Rect,
    tint: egui::Color32,
    image: Arc<egui::ColorImage>,
}

/// Paint groups preserve their children's order in the frame.
fn frame_shapes(h: &Rig) -> Vec<&egui::Shape> {
    fn append<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| append(shape, out)),
            _ => out.push(shape),
        }
    }
    let mut shapes = Vec::new();
    h.output().shapes.iter().for_each(|s| append(&s.shape, &mut shapes));
    shapes
}

/// The picture of the preview pane: the largest uploaded texture painted beside the pager (the small page picture
/// stands at its left, as in production), the first painted where Update draws one over the marks too.
fn preview_picture(h: &Rig) -> Option<Picture> {
    preview_layers(h).into_iter().next()
}

/// The picture Update paints over the marks in the preview: what OK keeps drawn over the header and footer it
/// replaces, at the page picture's place.
fn preview_over(h: &Rig) -> Option<Picture> {
    preview_layers(h).into_iter().nth(1)
}

/// The largest uploaded textures painted beside the pager, in paint order.
fn preview_layers(h: &Rig) -> Vec<Picture> {
    let Some(caption) = h.query_by(is_pager) else { return Vec::new() };
    let Some(row) = caption.parent() else { return Vec::new() };
    let (Some(previous), Some(next)) = (row.query_by_label("Previous"), row.query_by_label("Next")) else { return Vec::new() };
    let pager_rect = caption.rect().union(previous.rect()).union(next.rect());
    let uploads = h.uploads.0.lock().unwrap();
    let pictures: Vec<Picture> = frame_shapes(h)
        .into_iter()
        .enumerate()
        .filter_map(|(at, s)| {
            let egui::Shape::Mesh(m) = s else { return None };
            let rect = m.calc_bounds();
            let over = rect.width() > 30.0
                && rect.right() <= pager_rect.left() + 4.0
                && rect.top() < pager_rect.bottom()
                && rect.bottom() > pager_rect.top();
            if !over {
                return None;
            }
            // The pane clips the mesh at its frame. Its UVs identify the full picture's bounds.
            let uv = egui::Rect::from_min_max(
                egui::pos2(
                    m.vertices.iter().map(|v| v.uv.x).fold(f32::INFINITY, f32::min),
                    m.vertices.iter().map(|v| v.uv.y).fold(f32::INFINITY, f32::min),
                ),
                egui::pos2(
                    m.vertices.iter().map(|v| v.uv.x).fold(f32::NEG_INFINITY, f32::max),
                    m.vertices.iter().map(|v| v.uv.y).fold(f32::NEG_INFINITY, f32::max),
                ),
            );
            if uv.width() <= 0.0 || uv.height() <= 0.0 {
                return None;
            }
            let size = egui::vec2(rect.width() / uv.width(), rect.height() / uv.height());
            let min = rect.min - egui::vec2(uv.min.x * size.x, uv.min.y * size.y);
            Some(Picture {
                at,
                rect: egui::Rect::from_min_size(min, size),
                tint: m.vertices.first()?.color,
                image: uploads.get(&m.texture_id).cloned()?,
            })
        })
        .collect();
    let largest = pictures.iter().map(|p| p.rect.area()).fold(0.0, f32::max);
    pictures.into_iter().filter(|p| p.rect.area() >= largest * 0.99).collect()
}

/// [`preview_picture`], waiting until `ready` accepts its image: the jobs are released each frame.
fn wait_for_preview(h: &mut Rig, what: &str, ready: impl Fn(&egui::ColorImage) -> bool) -> Picture {
    let mut last = None;
    for _ in 0..200 {
        h.steps(1);
        if let Some(p) = preview_picture(h) {
            if ready(&p.image) {
                return p;
            }
            last = Some((p.tint, p.image.size, at(&p.image, 0.5, 0.75)));
        }
    }
    panic!("the preview never showed {what}; last (tint, size, middle of the lower half): {last:?}");
}

/// A text painted on the page last frame (the dialog's text boxes show it too): its paint order
/// and its laid-out rectangle.
fn painted(h: &Rig, text: &str, page: egui::Rect) -> (usize, egui::Rect) {
    frame_shapes(h)
        .into_iter()
        .enumerate()
        .find_map(|(k, s)| match s {
            egui::Shape::Text(t) if t.galley.text() == text => {
                Some((k, t.galley.rect.translate(t.pos.to_vec2()))).filter(|(_, r)| page.contains(r.center()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{text:?} is painted on the page"))
}

fn near(a: f32, b: f32, what: &str) {
    assert!((a - b).abs() < 1.0, "{what}: {a} against {b}");
}

#[ignore = "known gap of the egui-to-craft port: see docs/port-known-gaps.md"]
#[test]
fn the_preview_shows_the_page_the_range_selects_under_the_marks() {
    let mut h = harness_with(content_fixture());
    assert!(h.execute("edit.header_footer"));
    h.steps(2);
    type_into(&mut h, BOX_LABELS[1], "TOP");
    type_into(&mut h, BOX_LABELS[5], "END");
    // Page 2 alone, not the current page: the preview follows the range (#2837).
    set_range(&mut h, MarkKind::HeaderFooter, PageRange { scope: PageScope::Range, from: 2, to: Some(2), subset: Subset::All });
    let Picture { at, rect: page, tint, .. } = wait_for_preview(&mut h, "page 2", |_| true);
    assert_eq!(pager(&h), (2, 2));
    assert_eq!(tint, egui::Color32::WHITE);
    assert!((page.width() / page.height() - 4.0 / 3.0).abs() < 0.01, "page 2 is shown turned, as displayed: {page:?}");
    // The marks are drawn over the page, where the engine puts them on its displayed box
    // (default margins: 36 pt top and bottom, 72 pt left and right).
    let s = page.width() / 400.0;
    let (top_at, top) = painted(&h, "TOP", page);
    let (end_at, end) = painted(&h, "END", page);
    assert!(at < top_at && at < end_at, "the page is under the marks");
    near(top.center().x, page.center().x, "centre header, across");
    near(top.center().y, page.top() + 36.0 * s, "centre header, down");
    near(end.right(), page.right() - 72.0 * s, "right footer, across");
    near(end.center().y, page.bottom() - 36.0 * s, "right footer, down");
    h.get_by_label("Cancel").click();
    h.steps(2);

    // The watermark sits on the page's centre.
    assert!(h.execute("edit.watermark"));
    h.steps(2);
    type_into(&mut h, WATERMARK_TEXT, "DRAFT");
    set_field(&mut h, MarkKind::Watermark, "wm.rotation", json!(0.0));
    show_page(&mut h, 1);
    let Picture { at, rect: page, .. } = wait_for_preview(&mut h, "page 2 under the watermark", |_| true);
    let (mark_at, mark) = painted(&h, "DRAFT", page);
    assert!(at < mark_at, "the page is under the watermark");
    near(mark.center().x, page.center().x, "watermark, across");
    near(mark.center().y, page.center().y, "watermark, down");
    h.get_by_label("Cancel").click();
    h.steps(2);

    // A background colour shows where the page is white: it tints the page's picture.
    assert!(h.execute("edit.background"));
    h.steps(2);
    show_page(&mut h, 1);
    let tint = wait_for_preview(&mut h, "page 2 under the background", |_| true).tint;
    let [red, green, blue] = fields(&h, MarkKind::Background).color("marks.bg.colour").unwrap().map(|c| (f64::from(c) * 255.0).round() as u8);
    assert_eq!(tint, egui::Color32::from_rgb(red, green, blue), "the default background colour, opaque");
}

/// #9009: the page sample is large enough to inspect placement and keeps its page geometry.
#[test]
fn header_footer_preview_is_larger_and_keeps_its_overlay_and_pager() {
    let mut h = harness();
    assert!(h.execute("edit.header_footer"));
    h.steps(3);
    type_into(&mut h, BOX_LABELS[1], "TOP");
    let Picture { at, rect: page, .. } = wait_for_preview(&mut h, "header page", |_| true);
    assert!(page.height() >= 170.0, "the page is readable at the normal window size: {page:?}");
    assert!((page.width() / page.height() - 0.75).abs() < 0.02, "the whole page keeps its aspect: {page:?}");
    let (text_at, top) = painted(&h, "TOP", page);
    assert!(at < text_at, "the header is drawn above the page picture");
    near(top.center().x, page.center().x, "centre header, across");
    near(top.center().y, page.top() + 36.0 * page.width() / 300.0, "centre header, down");
    show_page(&mut h, 1);
    assert_eq!(pager(&h).0, 2, "the enlarged preview still steps pages");
}

#[test]
fn the_preview_steps_through_the_pages_and_starts_at_the_current_one() {
    let mut h = harness();
    h.state_mut().views[0].go_to_page(1);
    h.steps(2);
    assert!(h.execute("edit.watermark"));
    h.steps(2);
    assert_eq!(pager(&h), (2, 3));
    press_step(&mut h, "Next");
    assert_eq!(pager(&h), (3, 3));
    press_step(&mut h, "Next");
    assert_eq!(pager(&h), (3, 3), "Next does nothing at the last page");
    press_step(&mut h, "Previous");
    press_step(&mut h, "Previous");
    assert_eq!(pager(&h), (1, 3));
    press_step(&mut h, "Previous");
    assert_eq!(pager(&h), (1, 3), "Back does nothing at the first page");
    // Opened again, the preview is back at the current page.
    h.get_by_label("Cancel").click();
    h.steps(2);
    assert!(h.execute("edit.watermark"));
    h.steps(2);
    assert_eq!(pager(&h), (2, 3));
}

/// The pixel of `image` at (u, v), from 0 to 1 across and down.
fn at(image: &egui::ColorImage, u: f32, v: f32) -> egui::Color32 {
    let [w, h] = image.size;
    let (x, y) = (((u * w as f32) as usize).min(w - 1), ((v * h as f32) as usize).min(h - 1));
    image.pixels[y * w + x]
}

fn count(image: &egui::ColorImage, f: impl Fn(egui::Color32) -> bool) -> usize {
    image.pixels.iter().filter(|&&c| f(c)).count()
}

/// Update draws its preview on the page without the marks it replaces, which the page's thumbnail
/// still has: a pale yellow background updated to light blue previews light blue, not blue
/// multiplied onto the yellow, and a new watermark or header isn't drawn over the old one. The
/// page's content and its other kinds of mark stay.
#[test]
fn update_previews_the_page_without_the_marks_it_replaces() {
    let mut h = harness_with(content_fixture());
    let yellow = egui::Color32::from_rgb(255, 255, 153);
    let red = |c: egui::Color32| c.r() > 200 && c.g() < 80 && c.b() < 80;
    let blue = |c: egui::Color32| c.b() > 150 && c.r() < 100 && c.g() < 100;
    let dark = |c: egui::Color32| c.r() < 60 && c.g() < 60 && c.b() < 60;
    let apply = |h: &mut Rig, command: &str, kind: MarkKind, values: &[(&str, serde_json::Value)]| {
        assert!(h.execute(command));
        h.steps(2);
        for (field, value) in values {
            set_field(h, kind, field, value.clone());
        }
        h.steps(2);
        h.get_by_label("OK").click();
        h.steps(3);
    };
    // A pale yellow background, a red watermark and a blue header.
    apply(&mut h, "edit.background", MarkKind::Background, &[("marks.bg.colour", json!([1.0, 1.0, 0.6]))]);
    apply(
        &mut h,
        "edit.watermark",
        MarkKind::Watermark,
        &[("wm.text", json!("OLD")), ("marks.wm.colour", json!([1.0, 0.0, 0.0])), ("wm.opacity", json!(100.0)), ("wm.rotation", json!(0.0))],
    );
    apply(
        &mut h,
        "edit.header_footer",
        MarkKind::HeaderFooter,
        &[("hf.text.1", json!("OLD")), ("marks.hf.colour", json!([0.0, 0.0, 1.0])), ("hf.size", json!(40.0))],
    );
    // Add keeps the marks there, and previews on the thumbnail, which has all three.
    assert!(h.execute("edit.watermark"));
    h.steps(2);
    let all = |i: &egui::ColorImage| at(i, 0.5, 0.75) == yellow && count(i, red) > 200 && count(i, blue) > 40;
    wait_for_preview(&mut h, "the page with its marks", all);
    h.get_by_label("Cancel").click();
    h.steps(2);

    assert!(h.execute("edit.background.update"));
    h.steps(2);
    set_field(&mut h, MarkKind::Background, "marks.bg.colour", json!([0.6, 0.8, 1.0]));
    // Update shows the page without the marks: neither a blank sheet nor the old marks while it renders.
    let unmarked = |i: &egui::ColorImage| at(i, 0.5, 0.75) == egui::Color32::WHITE;
    let Picture { tint, image: page, .. } = wait_for_preview(&mut h, "the page without its background", unmarked);
    assert_eq!(tint, egui::Color32::from_rgb(153, 204, 255), "the new colour tints the page");
    assert!(count(&page, red) > 200 && count(&page, blue) > 40 && count(&page, dark) > 1000, "the watermark, header and page content stay");
    // So does a step to page 2: the pages are prepared once, and each is drawn as it is shown.
    show_page(&mut h, 1);
    wait_for_preview(&mut h, "page 2 without its background", unmarked);
    h.get_by_label("Cancel").click();
    h.steps(2);

    assert!(h.execute("edit.watermark.update"));
    h.steps(2);
    set_field(&mut h, MarkKind::Watermark, "wm.text", json!("NEW"));
    let page = wait_for_preview(&mut h, "the page without the old watermark", |i| count(i, red) == 0).image;
    assert!(at(&page, 0.5, 0.75) == yellow && count(&page, blue) > 40, "the background and header stay");
    h.get_by_label("Cancel").click();
    h.steps(2);

    assert!(h.execute("edit.header_footer.update"));
    h.steps(2);
    let page = wait_for_preview(&mut h, "the page without the old header", |i| count(i, blue) == 0).image;
    assert!(at(&page, 0.5, 0.75) == yellow && count(&page, red) > 200, "the background and watermark stay");
}

/// A one-page PDF of `w` × `h` points painted with `content`: a file to take a mark from.
fn picture_pdf(w: u32, h: u32, content: &str) -> Vec<u8> {
    format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents 4 0 R >> endobj
4 0 obj << /Length {} >>
stream
{content}
endstream
endobj
trailer << /Root 1 0 R >>
%%EOF",
        content.len()
    )
    .into_bytes()
}

/// Every mesh painted last frame, with the clip it was painted under.
fn clipped_meshes(h: &Rig) -> Vec<(egui::Rect, Arc<egui::Mesh>)> {
    fn append(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<(egui::Rect, Arc<egui::Mesh>)>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| append(shape, clip, out)),
            egui::Shape::Mesh(m) => out.push((clip, m.clone())),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|s| append(&s.shape, s.clip_rect, &mut out));
    out
}

fn is_red(c: egui::Color32) -> bool {
    c.r() > 200 && c.g() < 60 && c.b() < 60
}

/// The marks painted last frame from a red file: meshes whose uploaded picture is mostly red,
/// with their clip.
fn red_marks(h: &Rig) -> Vec<(egui::Rect, Arc<egui::Mesh>)> {
    let uploads = h.uploads.0.lock().unwrap();
    clipped_meshes(h).into_iter().filter(|(_, m)| uploads.get(&m.texture_id).is_some_and(|i| count(i, is_red) * 2 > i.pixels.len())).collect()
}

/// Opens `command`'s dialog on `pdf` and picks `file` as its Source ▸ File.
fn open_with_file(command: &str, file: Vec<u8>, pdf: Vec<u8>) -> Rig {
    let files = Arc::new(craft::host::ScriptedFiles::answering([craft::host::Picked::Contents(vec![("stamp.pdf".into(), file)])]));
    let mut h = harness_with_files(pdf, files);
    assert!(h.execute(command));
    // The dialog grows once it has looked at the page's backdrop; click after it settles.
    h.steps(6);
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "File").click();
    h.steps(2);
    h.get_by_label("Browse…").click();
    h.steps(3);
    h
}

/// Steps until the preview shows its page and `ready` accepts what was painted on it.
fn wait_for<T>(h: &mut Rig, what: &str, ready: impl Fn(&Rig, egui::Rect) -> Option<T>) -> (egui::Rect, T) {
    for _ in 0..200 {
        h.steps(1);
        if let Some(page) = preview_picture(h).map(|p| p.rect)
            && let Some(found) = ready(h, page)
        {
            return (page, found);
        }
    }
    panic!("the preview never showed {what}");
}

/// The one mark from a red file painted last frame, with its clip.
fn one_mark(h: &Rig, _: egui::Rect) -> Option<(egui::Rect, Arc<egui::Mesh>)> {
    match &red_marks(h)[..] {
        [mark] => Some(mark.clone()),
        _ => None,
    }
}

#[test]
fn a_mark_from_a_file_previews_its_picture_where_ok_puts_it() {
    // A watermark from a 200 × 100 page painted red, at half the page, moved 30 pt right and
    // 20 pt up, half opaque (#2817 item 14).
    let mut h = open_with_file("edit.watermark", picture_pdf(200, 100, "1 0 0 rg 0 0 200 100 re f"), content_fixture());
    let settings = [("file.scale", 50.0), ("wm.rotation", 0.0), ("wm.offset.0", 30.0), ("wm.offset.1", 20.0), ("wm.opacity", 50.0)];
    for (field, value) in settings {
        set_field(&mut h, MarkKind::Watermark, field, json!(value));
    }
    let (page, (_, mark)) = wait_for(&mut h, "the file's picture", one_mark);
    // Fitted to the 300 × 400 page: 1.5 × the picture, half of that is 150 × 75 pt.
    let s = page.width() / 300.0;
    let r = mark.calc_bounds();
    near(r.width(), 150.0 * s, "width");
    near(r.height(), 75.0 * s, "height");
    near(r.center().x, page.center().x + 30.0 * s, "moved right");
    near(r.center().y, page.center().y - 20.0 * s, "moved up");
    assert!(mark.vertices.iter().all(|v| v.color.a() > 50 && v.color.a() < 200), "half opaque");
    // Turned a quarter counter-clockwise: the picture's top-left corner comes to the bottom left.
    set_field(&mut h, MarkKind::Watermark, "wm.rotation", json!(90.0));
    let upright = |h: &Rig, p: egui::Rect| one_mark(h, p).filter(|(_, m)| m.calc_bounds().height() > m.calc_bounds().width());
    let (page, (_, mark)) = wait_for(&mut h, "the turned picture", upright);
    let r = mark.calc_bounds();
    near(r.width(), 75.0 * s, "turned, width");
    near(r.height(), 150.0 * s, "turned, height");
    near(r.center().x, page.center().x + 30.0 * s, "turned about its centre, across");
    near(r.center().y, page.center().y - 20.0 * s, "turned about its centre, down");
    let corner = mark.vertices.iter().find(|v| v.uv == egui::pos2(0.0, 0.0)).map(|v| v.pos).unwrap();
    near(corner.x, r.left(), "top-left corner, across");
    near(corner.y, r.bottom(), "top-left corner, down");
}

/// OK crops a mark at the page edge, so the preview keeps it to the page too, not to the pane
/// around it.
#[test]
fn a_mark_from_a_file_is_kept_to_the_page() {
    let mut h = open_with_file("edit.watermark", picture_pdf(100, 100, "1 0 0 rg 0 0 100 100 re f"), content_fixture());
    // Page 2 turns landscape, so the pane around it is wider or taller than the page itself.
    show_page(&mut h, 1);
    // Pushed past the page's right and top edges, whichever way they face on screen.
    for (field, value) in [("file.scale", 30.0), ("wm.rotation", 0.0), ("wm.offset.0", 140.0), ("wm.offset.1", 190.0)] {
        set_field(&mut h, MarkKind::Watermark, field, json!(value));
    }
    let (page, (clip, mark)) = wait_for(&mut h, "the file's picture", one_mark);
    let mark = mark.calc_bounds();
    assert!(!page.expand(1.0).contains_rect(mark), "the mark crosses the page's edge: {mark:?} on {page:?}");
    assert!(page.expand(0.5).contains_rect(clip), "the mark is clipped at the page edge: clip {clip:?}, page {page:?}");
}

/// What the preview shows at `at` once last frame's meshes are painted in order: each mesh's
/// texture (white for the default one) times its vertex colours, premultiplied, inside its clip.
fn shown_at(h: &Rig, at: egui::Pos2) -> egui::Color32 {
    let uploads = h.uploads.0.lock().unwrap();
    let mut out = [0.0f32; 4];
    for (clip, m) in clipped_meshes(h) {
        if !clip.contains(at) {
            continue;
        }
        for t in m.indices.as_chunks::<3>().0 {
            let [a, b, c] = t.map(|i| m.vertices[i as usize]);
            let cross = |u: egui::Vec2, v: egui::Vec2| u.x * v.y - u.y * v.x;
            let area = cross(b.pos - a.pos, c.pos - a.pos);
            if area.abs() < 1e-6 {
                continue;
            }
            let wb = cross(at - a.pos, c.pos - a.pos) / area;
            let wc = cross(b.pos - a.pos, at - a.pos) / area;
            let wa = 1.0 - wb - wc;
            if wa < -1e-4 || wb < -1e-4 || wc < -1e-4 {
                continue;
            }
            let uv = a.uv.to_vec2() * wa + b.uv.to_vec2() * wb + c.uv.to_vec2() * wc;
            let texel = match uploads.get(&m.texture_id) {
                Some(i) if m.texture_id != egui::TextureId::default() => {
                    let pick = |f: f32, n: usize| ((f * n as f32) as usize).min(n - 1);
                    i.pixels[pick(uv.y, i.size[1]) * i.size[0] + pick(uv.x, i.size[0])]
                }
                _ => egui::Color32::WHITE,
            };
            let tint = |k: usize| {
                let ch = |v: &egui::epaint::Vertex| f32::from(v.color.to_array()[k]) / 255.0;
                ch(&a) * wa + ch(&b) * wb + ch(&c) * wc
            };
            let src: [f32; 4] = std::array::from_fn(|k| f32::from(texel.to_array()[k]) / 255.0 * tint(k));
            out = std::array::from_fn(|k| src[k] + out[k] * (1.0 - src[3]));
            break;
        }
    }
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    egui::Color32::from_rgba_premultiplied(byte(out[0]), byte(out[1]), byte(out[2]), byte(out[3]))
}

/// The point `(x, y)` points from the bottom left of the 300-point-wide page drawn as `page`.
fn on_page(page: egui::Rect, x: f32, y: f32) -> egui::Pos2 {
    let s = page.width() / 300.0;
    egui::pos2(page.left() + x * s, page.bottom() - y * s)
}

/// Whether the preview of the page shown, settled, has the red picture behind it, at its middle.
fn shows_behind(h: &mut Rig) -> bool {
    // Frames for the backdrop check, the picture and the page's sheet, then what the last one painted.
    h.steps(8);
    let (page, ()) = wait_for(h, "the page", |_, _| Some(()));
    is_red(shown_at(h, page.center()))
}

/// A background from a file shows where OK lets it show, as a colour does: through the page's
/// white, but not on a page whose own white backdrop stays (Replace unticked) or on a scan.
#[test]
fn a_background_from_a_file_previews_only_where_ok_lets_it_show() {
    let mut h = open_with_file("edit.background", picture_pdf(100, 100, "1 0 0 rg 0 0 100 100 re f"), backdrop_fixture());
    set_field(&mut h, MarkKind::Background, "file.scale", json!(50.0));
    set_field(&mut h, MarkKind::Background, "bg.opacity", json!(100.0));
    // 150 × 150 pt in the middle of the 300 × 400 page.
    let (page, ()) = wait_for(&mut h, "the picture behind page 1", |h, page| is_red(shown_at(h, page.center())).then_some(()));
    assert!(is_red(shown_at(&h, on_page(page, 150.0, 140.0))), "inside, near the bottom edge");
    assert_eq!(shown_at(&h, on_page(page, 150.0, 110.0)), egui::Color32::WHITE, "below it");
    assert_eq!(shown_at(&h, on_page(page, 45.0, 45.0)), egui::Color32::BLACK, "the page's black square, outside it");
    // Unticked, page 1 keeps its white backdrop, which hides the background.
    h.get_by_label(REPLACE).click();
    h.steps(2);
    assert!(!shows_behind(&mut h), "page 1 keeps its backdrop");
    h.get_by_label(REPLACE).click();
    h.steps(2);
    assert!(shows_behind(&mut h), "ticked again, it shows");
    show_page(&mut h, 1);
    assert!(!shows_behind(&mut h), "a picture covers page 2");
    show_page(&mut h, 2);
    assert!(shows_behind(&mut h), "page 3 is bare paper");
}

/// A picture behind the page shows only where the page paints nothing, as after OK: an opaque
/// blue box on the page stays blue over it, not blue times the picture (black over red), and
/// bare paper shows the picture.
#[test]
fn a_picture_behind_the_page_is_covered_where_the_page_paints() {
    let page = picture_pdf(300, 400, "0 0 1 rg 100 150 100 100 re f");
    let mut h = open_with_file("edit.watermark", picture_pdf(100, 100, "1 0 0 rg 0 0 100 100 re f"), page);
    // Fitted to the page's width: 300 × 300 pt from 50 pt up to 350.
    let settings = [("file.scale", json!(100.0)), ("wm.rotation", json!(0.0)), ("wm.opacity", json!(100.0)), ("wm.behind", json!("behind"))];
    for (field, value) in settings {
        set_field(&mut h, MarkKind::Watermark, field, value);
    }
    let (page, ()) = wait_for(&mut h, "the picture behind the page", |h, page| is_red(shown_at(h, on_page(page, 40.0, 320.0))).then_some(()));
    let blue = shown_at(&h, on_page(page, 150.0, 200.0));
    assert!(blue.b() > 200 && blue.r() < 60 && blue.g() < 60, "the blue box stays blue over the picture: {blue:?}");
    assert_eq!(shown_at(&h, on_page(page, 150.0, 380.0)), egui::Color32::WHITE, "above the picture, white paper");
    assert_eq!(shown_at(&h, on_page(page, 150.0, 20.0)), egui::Color32::WHITE, "below the picture, white paper");
}

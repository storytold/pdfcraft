//! Optimize PDF ▸ Advanced optimization (Acrobat's PDF Optimizer): Images, Discard Objects,
//! Discard User Data and Clean Up panels. The result is saved as a copy, like Reduce File Size.
//!
//! The optimization (this dialog's, or Reduce File Size's selected quality) runs on the host's job
//! queue and shows its progress in a notice with a bar and a Cancel button; the copy is saved once
//! it is done.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, ItemSource};
use craft::host::queue::{JobQueue, Priority};
use craft::ui::contract::{Bind, ColumnSpec, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing};
use craft::ui::dialog::{DialogResult, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::Stack;
use craft::ui::list::ListRow;
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind, ParamTab, SharedRows};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::table::Table;
use pdfcraft_engine::optimize::{
    Compatibility, Compression, ImageSettings, MonoCompression, MonoSettings, Preset, QUALITIES, Settings, SpaceCategory, SpaceUse,
};
use pdfcraft_engine::optimizer::{OptimizeStage, Optimized};
use pdfcraft_engine::{CopyOf, DocId, EditError, Hidden, OptimizeReport};

// PLAN: assumed `crate::JobCount` (pdf-print-ocr-w6), `crate::notices::{ProgressKey, ProgressNotice, set_progress, end_progress}` (pdf-chrome-w19),
// `crate::dialogs::host::{open, open_over}(app, dialog[, parent])` (pdf-hub-w2) and the facade paths above (`craft::ui::patterns::form_dialogs`, `craft::ui::table`,
// `craft::ui::display::Text::show`, `Table::show_items(..).response`).
use super::job_count::JobCount;
use crate::PdfCraftApp;
use crate::notices::{self, ProgressKey, ProgressNotice};

/// The dialog's key; its answer is read back by [`pass`].
pub(crate) const OPTIMIZE_KEY: &str = "optimize";
/// The key of the Space Audit stand-alone dialog.
pub(crate) const SPACE_AUDIT_KEY: &str = "space-audit";
/// The key of the Space Audit opened from the Optimizer.
pub(crate) const OPTIMIZER_AUDIT_KEY: &str = "optimize.audit";
/// The instance that keeps the Optimizer's audit apart from the Optimizer, which has the same dialog type.
const AUDIT_INSTANCE: &str = "audit";
/// The footer button that opens the audit.
const AUDIT_ACTION: &str = "audit";

/// Field keys: the image blocks and their fields join as `color.downsample`.
pub(crate) const COLOR: &str = "color";
pub(crate) const GRAY: &str = "gray";
pub(crate) const MONO: &str = "mono";
pub(crate) const DOWNSAMPLE: &str = "downsample";
pub(crate) const TARGET_PPI: &str = "target_ppi";
pub(crate) const ABOVE_PPI: &str = "above_ppi";
pub(crate) const COMPRESSION: &str = "compression";
pub(crate) const QUALITY: &str = "quality";
pub(crate) const MERGE_FRAGMENTS: &str = "merge_fragments";
pub(crate) const COMPATIBILITY: &str = "compatibility";
pub(crate) const PRESET: &str = "preset";
pub(crate) const OBJECT_STREAMS: &str = "object_streams";
/// The preset the settings match none of.
const CUSTOM: &str = "custom";
/// Remove unused objects: always on, shown disabled.
const UNUSED_OBJECTS: &str = "unused_objects";
/// Unembed fonts a reader can substitute: off unless chosen.
pub(crate) const UNEMBED_FONTS: &str = "unembed_fonts";

/// The key of `field` in the image block `block`.
pub(crate) fn key(block: &str, field: &str) -> String {
    format!("{block}.{field}")
}

/// What a toggle on the Discard and Clean Up tabs sets.
enum Effect {
    /// A flag of the settings.
    Setting(fn(&Settings) -> bool, fn(&mut Settings, bool)),
    /// A Remove Hidden Information category.
    Discard(Hidden),
    /// [`OptimizeDraft::unembed_fonts`], which is not one of the optimizer's settings.
    UnembedFonts,
}

/// A check box of the Discard Objects (1), Discard User Data (2) or Clean Up (3) tab.
struct Toggle {
    tab: usize,
    key: &'static str,
    label: &'static str,
    effect: Effect,
}

static TOGGLES: [Toggle; 21] = [
    Toggle {
        tab: 1,
        key: "linksactionsscripts",
        label: "Discard all links, actions and JavaScript",
        effect: Effect::Discard(Hidden::LinksActionsScripts),
    },
    Toggle {
        tab: 1,
        key: "discard_alternate_images",
        label: "Discard alternate images",
        effect: Effect::Setting(|s| s.discard_alternate_images, |s, on| s.discard_alternate_images = on),
    },
    Toggle {
        tab: 1,
        key: "discard_thumbnails",
        label: "Discard embedded page thumbnails",
        effect: Effect::Setting(|s| s.discard_thumbnails, |s, on| s.discard_thumbnails = on),
    },
    Toggle { tab: 1, key: "discard_tags", label: "Discard document tags", effect: Effect::Setting(|s| s.discard_tags, |s, on| s.discard_tags = on) },
    Toggle {
        tab: 1,
        key: "discard_search_index",
        label: "Discard embedded search index",
        effect: Effect::Setting(|s| s.discard_search_index, |s, on| s.discard_search_index = on),
    },
    Toggle {
        tab: 1,
        key: "discard_print_settings",
        label: "Discard embedded print settings",
        effect: Effect::Setting(|s| s.discard_print_settings, |s, on| s.discard_print_settings = on),
    },
    Toggle {
        tab: 1,
        key: "discard_form_actions",
        label: "Discard all form submission, import and reset actions",
        effect: Effect::Setting(|s| s.discard_form_actions, |s, on| s.discard_form_actions = on),
    },
    Toggle { tab: 1, key: "bookmarks", label: "Discard bookmarks", effect: Effect::Discard(Hidden::Bookmarks) },
    Toggle { tab: 1, key: "formfields", label: "Flatten form fields", effect: Effect::Discard(Hidden::FormFields) },
    Toggle { tab: 1, key: "hiddenlayers", label: "Discard hidden layer content", effect: Effect::Discard(Hidden::HiddenLayers) },
    Toggle { tab: 2, key: "comments", label: "Discard all comments, forms and multimedia", effect: Effect::Discard(Hidden::Comments) },
    Toggle { tab: 2, key: "metadata", label: "Discard document information and metadata", effect: Effect::Discard(Hidden::Metadata) },
    Toggle { tab: 2, key: "attachments", label: "Discard all object data (file attachments)", effect: Effect::Discard(Hidden::Attachments) },
    Toggle {
        tab: 2,
        key: "discard_external_refs",
        label: "Discard external cross-references",
        effect: Effect::Setting(|s| s.discard_external_refs, |s, on| s.discard_external_refs = on),
    },
    Toggle { tab: 2, key: "privatedata", label: "Discard private data of other applications", effect: Effect::Discard(Hidden::PrivateData) },
    Toggle { tab: 2, key: "hiddentext", label: "Discard hidden text", effect: Effect::Discard(Hidden::HiddenText) },
    Toggle {
        tab: 3,
        key: "flate_unencoded",
        label: "Use Flate to encode streams that are not encoded",
        effect: Effect::Setting(|s| s.flate_unencoded, |s, on| s.flate_unencoded = on),
    },
    Toggle {
        tab: 3,
        key: "lzw_to_flate",
        label: "In streams that use LZW encoding, use Flate instead",
        effect: Effect::Setting(|s| s.lzw_to_flate, |s, on| s.lzw_to_flate = on),
    },
    Toggle {
        tab: 3,
        key: "remove_invalid_links",
        label: "Remove invalid links and bookmarks",
        effect: Effect::Setting(|s| s.remove_invalid_links, |s, on| s.remove_invalid_links = on),
    },
    Toggle {
        tab: 3,
        key: "remove_unreferenced_dests",
        label: "Remove unreferenced named destinations",
        effect: Effect::Setting(|s| s.remove_unreferenced_dests, |s, on| s.remove_unreferenced_dests = on),
    },
    Toggle { tab: 3, key: UNEMBED_FONTS, label: "Unembed fonts a reader can substitute", effect: Effect::UnembedFonts },
];

/// Compress document structure: its shown value is the effective one, which a PDF 1.4 target forces off.
static OBJECT_STREAMS_TOGGLE: Toggle = Toggle {
    tab: 3,
    key: OBJECT_STREAMS,
    label: "Compress document structure (object streams)",
    effect: Effect::Setting(|s| s.effective_object_streams(), |s, on| s.object_streams = on),
};

fn toggles() -> impl Iterator<Item = &'static Toggle> {
    TOGGLES.iter().chain(std::iter::once(&OBJECT_STREAMS_TOGGLE))
}

/// What the dialog chooses: the settings and the Remove Hidden Information categories to discard.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct OptimizeDraft {
    pub settings: Settings,
    /// Remove Hidden Information categories to discard.
    pub discard: Vec<Hidden>,
    /// Take the programs out of fonts a reader can substitute.
    pub unembed_fonts: bool,
}

fn quality_id(compression: Compression) -> String {
    let q = match compression {
        Compression::Jpeg(q) | Compression::JpegOnly(q) => q,
        _ => 60,
    };
    QUALITIES.iter().min_by_key(|(_, v)| (*v as i32 - q as i32).abs()).map_or(60, |(_, v)| *v).to_string()
}

fn set_image(fields: &mut DialogFields, block: &str, s: &ImageSettings) {
    fields.set(key(block, DOWNSAMPLE), s.downsample);
    fields.set(key(block, TARGET_PPI), s.target_ppi.round() as i64);
    fields.set(key(block, ABOVE_PPI), s.above_ppi.round() as i64);
    fields.set(
        key(block, COMPRESSION),
        FieldValue::Text(
            match s.compression {
                Compression::Jpeg(_) | Compression::JpegOnly(_) => "jpeg",
                Compression::Flate => "flate",
                Compression::Retain => "retain",
            }
            .into(),
        ),
    );
    fields.set(key(block, QUALITY), FieldValue::Text(quality_id(s.compression)));
}

fn set_mono(fields: &mut DialogFields, m: &MonoSettings) {
    fields.set(key(MONO, DOWNSAMPLE), m.downsample);
    fields.set(key(MONO, TARGET_PPI), m.target_ppi.round() as i64);
    fields.set(key(MONO, ABOVE_PPI), m.above_ppi.round() as i64);
    let id = match m.compression {
        MonoCompression::CcittG4 => "ccitt",
        MonoCompression::Jbig2 => "jbig2",
        MonoCompression::Retain => "retain",
    };
    fields.set(key(MONO, COMPRESSION), FieldValue::Text(id.into()));
}

fn read_image(fields: &DialogFields, block: &str, s: &mut ImageSettings) {
    if let Some(on) = fields.bool(&key(block, DOWNSAMPLE)) {
        s.downsample = on;
    }
    if let Some(v) = fields.int(&key(block, TARGET_PPI)) {
        s.target_ppi = v as f64;
    }
    if let Some(v) = fields.int(&key(block, ABOVE_PPI)) {
        s.above_ppi = v as f64;
    }
    let quality = fields.text(&key(block, QUALITY)).and_then(|q| q.parse::<u8>().ok()).unwrap_or(60);
    match fields.text(&key(block, COMPRESSION)) {
        Some("jpeg") => s.compression = Compression::Jpeg(quality),
        Some("flate") => s.compression = Compression::Flate,
        Some("retain") => s.compression = Compression::Retain,
        _ => {}
    }
}

fn read_mono(fields: &DialogFields, m: &mut MonoSettings) {
    if let Some(on) = fields.bool(&key(MONO, DOWNSAMPLE)) {
        m.downsample = on;
    }
    if let Some(v) = fields.int(&key(MONO, TARGET_PPI)) {
        m.target_ppi = v as f64;
    }
    if let Some(v) = fields.int(&key(MONO, ABOVE_PPI)) {
        m.above_ppi = v as f64;
    }
    match fields.text(&key(MONO, COMPRESSION)) {
        Some("ccitt") => m.compression = MonoCompression::CcittG4,
        Some("jbig2") => m.compression = MonoCompression::Jbig2,
        Some("retain") => m.compression = MonoCompression::Retain,
        _ => {}
    }
}

impl OptimizeDraft {
    /// The dialog's values for this draft, Preset included.
    fn to_fields(&self) -> DialogFields {
        let s = &self.settings;
        let mut fields = DialogFields::new();
        fields.set(PRESET, FieldValue::Text(Preset::of(s).map_or(CUSTOM, Preset::name).into()));
        fields.set(COMPATIBILITY, FieldValue::Text(s.compatibility.name().into()));
        fields.set(MERGE_FRAGMENTS, s.merge_fragments);
        set_image(&mut fields, COLOR, &s.color);
        set_image(&mut fields, GRAY, &s.gray);
        set_mono(&mut fields, &s.mono);
        for toggle in toggles() {
            let on = match &toggle.effect {
                Effect::Setting(get, _) => get(s),
                Effect::Discard(h) => self.discard.contains(h),
                Effect::UnembedFonts => self.unembed_fonts,
            };
            fields.set(toggle.key, on);
        }
        fields
    }

    /// The draft the dialog's values stand for; a value the dialog lacks keeps the default.
    pub(crate) fn from_fields(fields: &DialogFields) -> Self {
        let mut s = Settings::default();
        if let Some(c) = fields.text(COMPATIBILITY).and_then(|n| Compatibility::ALL.into_iter().find(|c| c.name() == n)) {
            s.compatibility = c;
        }
        if let Some(on) = fields.bool(MERGE_FRAGMENTS) {
            s.merge_fragments = on;
        }
        read_image(fields, COLOR, &mut s.color);
        read_image(fields, GRAY, &mut s.gray);
        read_mono(fields, &mut s.mono);
        let mut discard = Vec::new();
        let mut unembed_fonts = false;
        for toggle in toggles() {
            let Some(on) = fields.bool(toggle.key) else { continue };
            match &toggle.effect {
                Effect::Setting(_, set) => set(&mut s, on),
                Effect::Discard(h) if on => discard.push(*h),
                Effect::Discard(_) => {}
                Effect::UnembedFonts => unembed_fonts = on,
            }
        }
        Self { settings: s, discard, unembed_fonts }
    }
}

/// A resolution to downsample "for images above" is never below the target.
fn raise_above_ppi(s: &mut Settings) {
    s.color.above_ppi = s.color.above_ppi.max(s.color.target_ppi);
    s.gray.above_ppi = s.gray.above_ppi.max(s.gray.target_ppi);
    s.mono.above_ppi = s.mono.above_ppi.max(s.mono.target_ppi);
}

/// Applies the dialog's own rules to its values: a Preset pick replaces every setting, any other edit moves Preset to the
/// preset the settings now match (Custom when none), and the resolutions and object streams stay consistent.
fn follow_edits(dialog: &mut HostedParamDialog) {
    let edited = dialog.take_edited();
    let fields = dialog.fields();
    let mut draft = OptimizeDraft::from_fields(fields);
    if edited.iter().any(|k| k == PRESET)
        && let Some(preset) = fields.text(PRESET).and_then(Preset::from_name)
    {
        draft.settings = preset.settings();
    }
    raise_above_ppi(&mut draft.settings);
    let next = draft.to_fields();
    let changes: Vec<(String, FieldValue)> =
        next.iter().filter(|(k, v)| dialog.fields().get(k) != Some(*v)).map(|(k, v)| (k.to_string(), v.clone())).collect();
    for (k, v) in changes {
        dialog.set_field(k, v);
    }
}

fn bool_row(key: impl Into<String>, label: &str, default: bool) -> Param {
    Param::new(key, tl!(label).to_string(), ParamKind::bool(default))
}

fn ppi_row(block: &str, field: &str, label: &str, default: f64) -> Param {
    Param::new(key(block, field), tl!(label).to_string(), ParamKind::int(Some(9), Some(2400), default.round() as i64))
        .enabled_when(key(block, DOWNSAMPLE), true)
}

fn choice(options: Vec<(String, String)>, default: &str) -> ParamKind {
    ParamKind::choice(options.into_iter().map(|(id, label)| (id, label.into())).collect(), Some(default.to_string()))
}

/// The Color or Grayscale Images block.
fn image_rows(block: &str, title: &str, defaults: &ImageSettings) -> Vec<Param> {
    let jpeg = FieldValue::Text("jpeg".into());
    let options = [("jpeg", "JPEG"), ("flate", tl!("ZIP")), ("retain", tl!("Retain existing"))];
    vec![
        Param::section(tl!(title).to_string()),
        bool_row(key(block, DOWNSAMPLE), "Bicubic downsampling to", defaults.downsample).beside_next(),
        ppi_row(block, TARGET_PPI, "Resolution (ppi)", defaults.target_ppi),
        ppi_row(block, ABOVE_PPI, "For images above (ppi)", defaults.above_ppi),
        Param::new(
            key(block, COMPRESSION),
            tl!("Compression"),
            choice(options.iter().map(|(id, l)| (id.to_string(), l.to_string())).collect(), "jpeg"),
        )
        .beside_next(),
        Param::new(
            key(block, QUALITY),
            tl!("Quality"),
            choice(QUALITIES.iter().map(|(n, v)| (v.to_string(), tl!(n).to_string())).collect(), &quality_id(defaults.compression)),
        )
        .visible_when(key(block, COMPRESSION), jpeg),
    ]
}

/// The Monochrome Images block.
fn mono_rows(defaults: &MonoSettings) -> Vec<Param> {
    let options = [("ccitt", tl!("CCITT Group 4")), ("jbig2", tl!("JBIG2 (lossless)")), ("retain", tl!("Retain existing"))];
    vec![
        Param::section(tl!("Monochrome Images")),
        bool_row(key(MONO, DOWNSAMPLE), "Downsample to", defaults.downsample).beside_next(),
        ppi_row(MONO, TARGET_PPI, "Resolution (ppi)", defaults.target_ppi),
        ppi_row(MONO, ABOVE_PPI, "For images above (ppi)", defaults.above_ppi),
        Param::new(
            key(MONO, COMPRESSION),
            tl!("Compression"),
            choice(options.iter().map(|(id, l)| (id.to_string(), l.to_string())).collect(), "ccitt"),
        ),
    ]
}

fn toggle_rows(tab: usize) -> Vec<Param> {
    let defaults = Settings::default();
    let mut rows: Vec<Param> = toggles()
        .filter(|t| t.tab == tab)
        .map(|t| {
            let on = match &t.effect {
                Effect::Setting(get, _) => get(&defaults),
                Effect::Discard(_) | Effect::UnembedFonts => false,
            };
            let row = bool_row(t.key, t.label, on);
            if t.key == OBJECT_STREAMS {
                let allowed = Compatibility::ALL.into_iter().filter(|c| *c != Compatibility::Pdf1_4).map(|c| FieldValue::Text(c.name().into()));
                row.enabled_when_in(COMPATIBILITY, allowed)
            } else {
                row
            }
        })
        .collect();
    if tab == 3 {
        rows.push(bool_row(UNUSED_OBJECTS, "Remove unused objects and merge identical ones", true).disabled());
    }
    rows
}

/// The Optimizer's dialog over its values: Preset and Compatibility above four tabs.
fn build_optimizer(fields: &mut DialogFields) -> ParamDialog<'_> {
    let defaults = Settings::default();
    let preset = [("standard", tl!("Standard")), ("mobile", tl!("Mobile")), (CUSTOM, tl!("Custom"))];
    let compatibility: Vec<(String, String)> = Compatibility::ALL
        .into_iter()
        .map(|c| (c.name().to_string(), if c == Compatibility::Retain { tl!("Retain existing").to_string() } else { format!("PDF {}", c.name()) }))
        .collect();
    let shared = vec![
        Param::new(PRESET, tl!("Settings"), choice(preset.iter().map(|(id, l)| (id.to_string(), l.to_string())).collect(), "standard")).beside_next(),
        Param::new(COMPATIBILITY, tl!("Compatibility"), choice(compatibility, Compatibility::Retain.name())),
    ];
    let mut images = vec![bool_row(MERGE_FRAGMENTS, "Merge image fragments", defaults.merge_fragments)];
    images.extend(image_rows(COLOR, "Color Images", &defaults.color));
    images.extend(image_rows(GRAY, "Grayscale Images", &defaults.gray));
    images.extend(mono_rows(&defaults.mono));
    images.push(
        Param::read_only_text(
            "images.note",
            tl!("Image optimization"),
            tl!("Each image is measured where pages draw it; an image is replaced only if the result is smaller."),
        )
        .full_width(),
    );
    let tabs = vec![
        ParamTab::new(tl!("Images"), images),
        ParamTab::new(tl!("Discard Objects"), toggle_rows(1)),
        ParamTab::new(tl!("Discard User Data"), toggle_rows(2)),
        ParamTab::new(tl!("Clean Up"), toggle_rows(3)),
    ];
    ParamDialog::new(OPTIMIZE_KEY, tl!("PDF Optimizer"), shared)
        .shaped(|dialog| dialog.roomy(true).resizable(true).overlay(|overlay| overlay.size(egui::vec2(880.0, 710.0))))
        .tabs(tabs)
        .shared_rows(SharedRows::Above)
        .extra_buttons(vec![(AUDIT_ACTION.to_string(), FooterButton::new(tl!("Audit space usage…"), DialogRole::Other))])
        .values(Bind::bound(fields))
}

/// Opens PDF Optimizer over the defaults.
pub(crate) fn open_optimizer(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let dialog = HostedParamDialog::new(ctx, OPTIMIZE_KEY, OptimizeDraft::default().to_fields(), build_optimizer);
    crate::dialogs::host::open(app, dialog);
}

const DESCRIPTION: ColumnKey = ColumnKey::new("description");
const BYTES: ColumnKey = ColumnKey::new("bytes");
const PERCENTAGE: ColumnKey = ColumnKey::new("percentage");

/// One row of the audit table.
struct AuditLine {
    description: String,
    bytes: String,
    percentage: String,
}

/// The audit's rows: each kind that takes bytes, then the total.
fn audit_lines(rows: &[SpaceUse]) -> Vec<AuditLine> {
    let mut lines: Vec<AuditLine> = rows
        .iter()
        .filter(|r| r.bytes > 0)
        .map(|r| {
            // "Patterns" also names the redaction search patterns ("模式"); the audit's PDF graphics objects need their own key.
            let description = if r.category == SpaceCategory::Patterns {
                tl!("Patterns (graphics objects)").to_string()
            } else {
                tl!(r.category.label()).to_string()
            };
            AuditLine { description, bytes: r.bytes.to_string(), percentage: format!("{:.2}%", r.percent) }
        })
        .collect();
    let total: u64 = rows.iter().map(|r| r.bytes).sum();
    lines.push(AuditLine { description: tl!("Total").to_string(), bytes: total.to_string(), percentage: "100.00%".to_string() });
    lines
}

struct AuditRows<'a>(&'a [AuditLine]);

impl DisplayOrder<usize> for AuditRows<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0.get(at).map(|line| std::borrow::Cow::Borrowed(line.description.as_str()))
    }
}

impl ItemSource<usize> for AuditRows<'_> {}

/// The audit's explanation over its table, read from `rows` each pass. While `pending`, the table is empty and says it is measuring,
/// so no other document's or earlier edit's figures pass for the active document's.
fn audit_row(rows: Arc<RwLock<Vec<SpaceUse>>>, pending: Arc<AtomicBool>) -> Param {
    Param::custom("space-audit", tl!("Space Audit"), move |ui, _fields, _cx| {
        let pending = pending.load(Ordering::Acquire);
        let lines = {
            let rows = rows.read().unwrap_or_else(PoisonError::into_inner);
            if pending || rows.is_empty() { Vec::new() } else { audit_lines(&rows) }
        };
        let shown = Stack::new().fill_width().show(ui, |ui, _| {
            Text::new(tl!("What takes up the space in this file, by kind of content.")).show(ui);
            if pending {
                return Text::new(tl!("Measuring…")).show(ui);
            }
            if lines.is_empty() {
                return Text::new(tl!("Space usage is unavailable for this file.")).show(ui);
            }
            let columns = vec![
                ColumnSpec::new(DESCRIPTION, tl!("Description"), ColumnWidth::Content),
                ColumnSpec::new(BYTES, tl!("Bytes"), ColumnWidth::Content).numeric(),
                ColumnSpec::new(PERCENTAGE, tl!("Percentage"), ColumnWidth::Content).numeric(),
            ];
            Table::<usize>::new(tl!("Space Audit"), columns)
                .select(SelectMode::None)
                .sizing(Sizing::Content)
                .natural_height(true)
                .striped(true)
                .show_items(ui, &AuditRows(&lines), &mut |at, icx| {
                    let Some(line) = lines.get(*at) else { return ListRow::new("") };
                    ListRow::new(line.description.clone())
                        .cells(icx.cells())
                        .striped(icx.row.striped)
                        .cell(BYTES, line.bytes.clone())
                        .cell(PERCENTAGE, line.percentage.clone())
                })
                .response
        });
        shown.inner.unwrap_or(shown.output)
    })
    .full_width()
}

/// The Space Audit row, for a dialog that shows the audit among other rows (Properties ▸ Space Audit): reads the app's shared
/// result each pass. It starts no measure, so a dialog may build it every pass; `properties.rs` runs `measure_space_audit`
/// when Properties ▸ Space Audit opens and again after an edit.
pub(crate) fn space_audit_param(app: &PdfCraftApp) -> Param {
    audit_row(app.space_audit.clone(), app.space_audit_pending.clone())
}

/// Opens the audit dialog: over the Optimizer when `from_optimizer`, so its values survive, else alone.
pub(crate) fn open_space_audit(app: &mut PdfCraftApp, ctx: &egui::Context, from_optimizer: bool) {
    app.measure_space_audit();
    let key = if from_optimizer { OPTIMIZER_AUDIT_KEY } else { SPACE_AUDIT_KEY };
    let (rows, pending) = (app.space_audit.clone(), app.space_audit_pending.clone());
    let dialog = HostedParamDialog::new(ctx, key, DialogFields::new(), move |fields| {
        ParamDialog::new(key, tl!("Space Audit"), vec![audit_row(rows.clone(), pending.clone())]).read_only(true).values(Bind::bound(fields))
    });
    if from_optimizer {
        crate::dialogs::host::open_over(app, dialog.instance(AUDIT_INSTANCE));
    } else {
        crate::dialogs::host::open(app, dialog);
    }
}

/// The dialogs' side of a frame: applies the Optimizer's rules to its edits, opens the audit it asks for, runs the optimization it
/// answers with, and takes in the measure's result.
pub(crate) fn pass(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let optimizer = dialog_id(OPTIMIZE_KEY);
    let mut audit = false;
    if let Some(dialog) = app.dialogs.get_mut_by_id::<HostedParamDialog>(optimizer) {
        follow_edits(dialog);
        audit = dialog.take_action().as_deref() == Some(AUDIT_ACTION);
    }
    if audit {
        open_space_audit(app, ctx, true);
    }
    if let Some(DialogResult::Ok(result)) = app.dialogs.take_by_id::<HostedParamDialog>(optimizer) {
        app.optimize_with_draft(ctx, &OptimizeDraft::from_fields(&result.fields));
    }
    // The audit only reads: its answer, OK or Cancel, closes it and nothing else.
    // The Optimizer's audit is an instance, whose id differs from its key's.
    for id in [dialog_id((OPTIMIZER_AUDIT_KEY, AUDIT_INSTANCE)), dialog_id(SPACE_AUDIT_KEY)] {
        let _ = app.dialogs.take_by_id::<HostedParamDialog>(id);
    }
    #[cfg(target_arch = "wasm32")]
    app.space_audit_jobs.run_inline(1);
    let shown = app.space_audit_shown();
    let current = app.active_ids().and_then(|(_, id)| app.session.get(id).map(|doc| (id, doc.edit_generation())));
    if app.space_audit_of != current {
        app.space_audit.write().unwrap_or_else(PoisonError::into_inner).clear();
        app.space_audit_of = None;
    }
    if current.is_none() {
        app.space_audit_pending.store(false, Ordering::Release);
    }
    while let Some(done) = app.space_audit_jobs.try_recv() {
        // A late audit of another document, or of this one before a later edit, is not the audit to show.
        if current.as_ref() != Some(&done.key) {
            continue;
        }
        *app.space_audit.write().unwrap_or_else(PoisonError::into_inner) = done.result;
        app.space_audit_of = Some(done.key);
        app.space_audit_pending.store(false, Ordering::Release);
    }
    // OS/single-instance intake can focus another existing tab without closing these dialogs. Refresh completed results too,
    // not only a pending first measurement that an edit made stale. Properties also measures for its own tab.
    let audit_open = app.dialogs.get_by_id::<HostedParamDialog>(dialog_id(SPACE_AUDIT_KEY)).is_some()
        || app.dialogs.get_by_id::<HostedParamDialog>(dialog_id((OPTIMIZER_AUDIT_KEY, AUDIT_INSTANCE))).is_some();
    if audit_open || app.space_audit_pending.load(Ordering::Acquire) {
        app.measure_space_audit();
    }
    // The dialogs drew before this pass: show a cleared, started or completed audit now, not at the next event.
    // Only a change asks, as a pending audit stays unequal to `current` until it completes.
    if app.space_audit_shown() != shown {
        ctx.request_repaint();
    }
}

/// Which command started an optimization: they save under different names, and only the
/// Optimizer's notice lists what it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptimizeKind {
    /// Reduce File Size (Acrobat's defaults).
    Reduce,
    /// Optimize PDF ▸ Advanced optimization (the dialog's choices).
    Advanced,
}

impl OptimizeKind {
    /// The suffix of the saved copy's name ("notes (reduced).pdf").
    pub(crate) fn suffix(self) -> &'static str {
        match self {
            OptimizeKind::Reduce => "reduced",
            OptimizeKind::Advanced => "optimized",
        }
    }
}

/// A running optimization: what the job reports while it runs.
pub struct OptimizeRun {
    pub doc: DocId,
    pub kind: OptimizeKind,
    /// Where the copy goes, if the command asked first. Otherwise it asks when the run is done.
    pub destination: Option<String>,
    /// The page or image count the job has reached; its changes move the progress card.
    pub progress: Arc<JobCount>,
    /// The stage the job is in, which names the card's text (`JobCount` carries a count only).
    pub stage: Arc<Mutex<OptimizeStage>>,
    /// The size of the file the job started from. The job checks a Reduce File Size copy only
    /// when it is smaller than this, so a copy that isn't is never saved, whatever the document
    /// has become since.
    pub source_len: usize,
    /// The standards the document declared when the job copied it, which need embedded fonts.
    /// Read at the start, so editing the document while the job runs doesn't change the notice.
    pub standards: Vec<String>,
}

/// The queue of optimization runs, keyed by document: one run per document, and one at a time by the app's own rule.
pub(crate) type OptimizeJobs = JobQueue<DocId, Result<Optimized, EditError>>;

/// The queue of space audits, keyed by document and edit generation (a newer edit supersedes an older audit).
pub(crate) type SpaceAuditJobs = JobQueue<(DocId, u64), Vec<pdfcraft_engine::optimize::SpaceUse>>;

/// The notice's text for a stage.
fn stage_label(stage: OptimizeStage) -> String {
    match stage {
        OptimizeStage::Discarding => tl!("Optimizing… removing user data").to_string(),
        OptimizeStage::Fonts => tl!("Optimizing… unembedding fonts").to_string(),
        OptimizeStage::Reading { done: 0, .. } => tl!("Optimizing… reading the pages").to_string(),
        OptimizeStage::Reading { done, total } => crate::i18n::fmt(
            tl!("Optimizing… reading page {d} of {t}"),
            &[("d", &(done + 1).min(total.max(1)).to_string()), ("t", &total.max(1).to_string())],
        ),
        OptimizeStage::Fragments => tl!("Optimizing… merging image fragments").to_string(),
        OptimizeStage::Images { done, total } => crate::i18n::fmt(
            tl!("Optimizing… image {d} of {t}"),
            &[("d", &(done + 1).min(total.max(1)).to_string()), ("t", &total.max(1).to_string())],
        ),
        OptimizeStage::CleaningUp => tl!("Optimizing… cleaning up").to_string(),
        OptimizeStage::Merging => tl!("Optimizing… merging identical objects").to_string(),
        OptimizeStage::Writing => tl!("Optimizing… writing the copy").to_string(),
        OptimizeStage::Checking => tl!("Optimizing… checking for newer features").to_string(),
    }
}

/// The count a stage has reached, for the run's `JobCount`.
fn stage_counts(stage: OptimizeStage) -> (usize, usize) {
    match stage {
        OptimizeStage::Reading { done, total } | OptimizeStage::Images { done, total } => (done, total),
        _ => (0, 0),
    }
}

/// What the saved notice adds after the size: images optimized, items discarded, features newer
/// than the chosen version, and how far that check could be trusted (streams it could not read in
/// full, or a copy it could not reopen to check). `lost` is what the copy may no longer meet, the
/// standards the document declares that need its fonts (only when fonts were unembedded).
fn summary(r: &OptimizeReport, lost: &[String]) -> String {
    let o = &r.optimize;
    let lang = crate::i18n::current();
    let mut parts = Vec::new();
    let images = o.images_resampled + o.images_recompressed;
    if images > 0 {
        parts.push(crate::i18n::trn(lang, images as u64, "{n} image optimized", "{n} images optimized"));
    }
    let discarded: usize = r.discarded.iter().map(|(_, n)| n).sum();
    if discarded > 0 {
        parts.push(crate::i18n::trn(lang, discarded as u64, "{n} item discarded", "{n} items discarded"));
    }
    if !o.newer_content.is_empty() {
        let n = o.newer_content.len() as u64;
        parts.push(crate::i18n::trn(
            lang,
            n,
            "{n} feature newer than the chosen PDF version left as it is",
            "{n} features newer than the chosen PDF version left as they are",
        ));
    }
    if o.newer_content_unchecked {
        parts.push(tl!("the copy could not be checked for features newer than the chosen PDF version").to_string());
    } else if o.newer_content_unread > 0 {
        let n = o.newer_content_unread as u64;
        parts.push(crate::i18n::trn(
            lang,
            n,
            "{n} stream could not be read in full, so more features newer than the chosen PDF version may be left",
            "{n} streams could not be read in full, so more features newer than the chosen PDF version may be left",
        ));
    }
    if r.unembedded_fonts > 0 {
        parts.push(crate::i18n::trn(lang, r.unembedded_fonts as u64, "{n} font unembedded", "{n} fonts unembedded"));
    }
    let mut text = if parts.is_empty() { String::new() } else { format!("; {}", parts.join(", ")) };
    if r.unembedded_fonts > 0 && !lost.is_empty() {
        let note = crate::i18n::fmt(tl!("the copy may no longer meet {standards}, which need embedded fonts"), &[("standards", &lost.join(", "))]);
        text.push_str(&format!("; {note}"));
    }
    text
}

impl PdfCraftApp {
    /// What the audit rows show: whose rows are held and whether "Measuring…" is up. A change needs a repaint.
    pub(crate) fn space_audit_shown(&self) -> (Option<(DocId, u64)>, bool) {
        (self.space_audit_of, self.space_audit_pending.load(Ordering::Acquire))
    }

    /// Measure the active document's space use in the background. With no document the audit is empty.
    pub(crate) fn measure_space_audit(&mut self) {
        let Some((_, id)) = self.active_ids() else {
            self.space_audit.write().unwrap_or_else(PoisonError::into_inner).clear();
            self.space_audit_of = None;
            self.space_audit_pending.store(false, Ordering::Release);
            return;
        };
        let Some(doc) = self.session.get(id) else { return };
        let key = (id, doc.edit_generation());
        // The rows held are another document's or an earlier edit's: drop them and say it is measuring until this audit arrives.
        if self.space_audit_of != Some(key) {
            self.space_audit.write().unwrap_or_else(PoisonError::into_inner).clear();
            self.space_audit_of = None;
            self.space_audit_pending.store(true, Ordering::Release);
        }
        if self.space_audit_of == Some(key) || self.space_audit_jobs.contains(&key) {
            return;
        }
        let job = doc.space_audit_job();
        self.space_audit_jobs.submit(key, Priority::BACKGROUND, move |_| job.run());
    }

    /// Optimize PDF with the dialog's choices in the background; the copy is saved when done.
    pub(crate) fn optimize_with_draft(&mut self, ctx: &egui::Context, draft: &OptimizeDraft) {
        self.start_optimize(ctx, OptimizeKind::Advanced, draft);
    }

    /// Run an optimization of the active document in the background, showing its progress; the
    /// copy is saved when it is done.
    pub(crate) fn start_optimize(&mut self, ctx: &egui::Context, kind: OptimizeKind, draft: &OptimizeDraft) {
        let Some((_, id)) = self.active_ids() else { return };
        self.run_optimize(ctx, id, kind, draft, None);
    }

    /// [`Self::start_optimize`] for document `id`, saving to `destination` if that's known already.
    pub(crate) fn run_optimize(&mut self, ctx: &egui::Context, id: DocId, kind: OptimizeKind, draft: &OptimizeDraft, destination: Option<String>) {
        // What's typed in a form field or open text box is part of the document (#166).
        if !self.commit_typing_in(ctx, id) {
            return;
        }
        if self.optimize_run.is_some() {
            self.notify_tr("Optimization is already running");
            return;
        }
        // Both jobs share the progress card and capture the same document state.
        if self.scan_clean_run.is_some() {
            self.notify_tr("Scanned pages are already being enhanced");
            return;
        }
        let job = match self.session.optimize_job(id, &draft.settings, &draft.discard) {
            Ok(job) => job.unembed_fonts(draft.unembed_fonts),
            Err(e) => return self.save_optimized(id, kind, Err(e), destination),
        };
        let check = job.copy_check();
        let standards = if draft.unembed_fonts { self.session.get(id).map(|d| d.standards_needing_fonts()).unwrap_or_default() } else { Vec::new() };
        let source_len = self.session.get(id).map_or(0, |d| d.bytes.len());
        let of = match kind {
            OptimizeKind::Reduce => CopyOf::Reduce,
            OptimizeKind::Advanced => CopyOf::Optimize,
        };
        let progress = Arc::new(JobCount::default());
        let stage = Arc::new(Mutex::new(OptimizeStage::default()));
        let (count, shown) = (progress.clone(), stage.clone());
        self.optimize_jobs.submit(id, Priority::BACKGROUND, move |cancel| {
            #[cfg(not(target_arch = "wasm32"))]
            pdfcraft_engine::optimize::give_way_to_other_programs();
            let going = || !cancel.is_cancelled() && !count.cancelled();
            let (bytes, report) = job.run(|now| {
                *shown.lock().unwrap_or_else(PoisonError::into_inner) = now;
                let (done, total) = stage_counts(now);
                count.set(done, total);
                going()
            })?;
            // Checked like a save before it can be saved, here off the UI thread. Reduce File Size
            // saves no copy that isn't smaller than the file it started from (#490), so that one
            // isn't checked: it is reported as not smaller, as before.
            if kind == OptimizeKind::Advanced || bytes.len() < source_len {
                check.check(&bytes, of)?;
            }
            // Cancel pressed while the copy was checked still saves nothing.
            if !going() {
                return Err(EditError::Cancelled);
            }
            Ok((bytes, report))
        });
        self.optimize_run = Some(OptimizeRun { doc: id, kind, destination, progress, stage, source_len, standards });
        self.show_optimize_stage();
    }

    /// Puts the run's stage on the progress card.
    fn show_optimize_stage(&mut self) {
        let Some(run) = self.optimize_run.as_ref() else { return };
        let stage = *run.stage.lock().unwrap_or_else(PoisonError::into_inner);
        let cancelling = run.progress.cancelled();
        let notice = ProgressNotice {
            label: if cancelling { tl!("Cancelling…").to_string() } else { stage_label(stage) },
            fraction: stage.fraction(),
            cancellable: !cancelling,
        };
        notices::set_progress(self, ProgressKey::Optimize, notice);
    }

    /// Stop a running optimization: its result is discarded and nothing is saved.
    pub fn cancel_optimize(&mut self) {
        let Some(run) = &self.optimize_run else { return };
        run.progress.cancel();
        self.show_optimize_stage();
    }

    /// Show progress; save the copy once the job is done.
    pub(crate) fn poll_optimize(&mut self) {
        // Without lanes (wasm32) the owner runs one job per pass.
        #[cfg(target_arch = "wasm32")]
        self.optimize_jobs.run_inline(1);
        while let Some(done) = self.optimize_jobs.try_recv() {
            let Some(run) = self.optimize_run.as_ref().filter(|run| run.doc == done.key) else { continue };
            let (doc, kind, destination, source_len) = (run.doc, run.kind, run.destination.clone(), run.source_len);
            let standards = run.standards.clone();
            let cancelled = run.progress.cancelled();
            self.optimize_run = None;
            notices::end_progress(self, ProgressKey::Optimize);
            match done.result {
                Err(EditError::Cancelled) => self.notify_tr("Optimization cancelled"),
                // Cancel pressed after the job's last look (once the copy was checked) still
                // writes nothing.
                Ok(_) if cancelled => self.notify_tr("Optimization cancelled"),
                // The job did not check this copy, as Reduce File Size doesn't save it.
                Ok((bytes, _)) if kind == OptimizeKind::Reduce && bytes.len() >= source_len => self.notify_not_smaller(source_len),
                result => {
                    let result = result.map(|(b, r)| {
                        let lost = if r.unembedded_fonts > 0 { standards } else { Vec::new() };
                        let detail = if kind == OptimizeKind::Advanced { summary(&r, &lost) } else { String::new() };
                        (b, detail)
                    });
                    self.save_optimized(doc, kind, result, destination);
                }
            }
            return;
        }
        let Some(run) = self.optimize_run.as_ref() else { return };
        if run.progress.take_change().is_some() {
            self.show_optimize_stage();
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn the_unembed_switch_is_off_by_default_and_survives_the_dialog() {
        assert!(!OptimizeDraft::default().unembed_fonts);
        assert_eq!(OptimizeDraft::from_fields(&OptimizeDraft::default().to_fields()), OptimizeDraft::default());
        let on = OptimizeDraft { unembed_fonts: true, ..OptimizeDraft::default() };
        let back = OptimizeDraft::from_fields(&on.to_fields());
        assert!(back.unembed_fonts, "the choice was lost between the dialog and the draft");
        assert_eq!(back.settings, on.settings, "the switch must not move any optimizer setting");
        assert_eq!(back.discard, on.discard);
    }

    #[test]
    fn the_saved_notice_names_the_standards_unembedding_may_break() {
        let report = OptimizeReport { unembedded_fonts: 2, ..OptimizeReport::default() };
        let lost = ["PDF/A-2b".to_string(), "PDF/UA-1".to_string()];
        let told = summary(&report, &lost);
        assert!(lost.iter().all(|l| told.contains(l.as_str())), "{told}");
        assert!(!summary(&report, &[]).contains("PDF/"), "no declared standard, nothing to warn about");
        let none = OptimizeReport::default();
        assert!(!summary(&none, &lost).contains("PDF/"), "nothing was unembedded, so nothing is lost");
    }

    /// The notice names the standards the document declared when the job started, even if the
    /// document's metadata is removed while the job runs.
    #[test]
    fn the_notice_uses_the_standards_declared_when_the_job_started() {
        let xmp = concat!(
            r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">"#,
            r#"<rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/" pdfaid:part="2" pdfaid:conformance="B"/></rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#
        );
        let widths = format!("[{}]", vec!["500"; 95].join(" "));
        let pdf = pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /Metadata 7 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
            .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>")
            .stream("", "BT /F1 24 Tf 72 700 Td (Searchable words) Tj ET")
            .obj(format!("<< /Type /Font /Subtype /TrueType /BaseFont /KLMNOP+Bookish /FirstChar 32 /LastChar 126 /Widths {widths} /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>"))
            .obj("<< /Type /FontDescriptor /FontName /KLMNOP+Bookish /Flags 32 /FontBBox [0 -200 1000 900] /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 8 0 R >>")
            .stream("/Type /Metadata /Subtype /XML", xmp)
            .stream("", "stand-in font program, never parsed")
            .build();
        let dest = std::env::temp_dir().join(format!("pdfcraft-standards-{}.pdf", std::process::id()));
        let jobs = Arc::new(craft::host::ManualJobs::new());
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(jobs.clone()).build();
        let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "doc.pdf", None, pdf).unwrap();
        let (_, id) = app.active_ids().unwrap();
        app.posted_notices.clear();
        let draft = OptimizeDraft { unembed_fonts: true, ..OptimizeDraft::default() };
        app.run_optimize(&ctx, id, OptimizeKind::Advanced, &draft, Some(dest.to_string_lossy().into_owned()));
        // The metadata goes while the job is queued.
        app.session.apply(id, pdfcraft_engine::Edit::RemoveHidden { which: vec![Hidden::Metadata] }).unwrap();
        jobs.run_all();
        app.poll_optimize();
        let said = format!("{:?}", app.posted_notices);
        let _ = std::fs::remove_file(&dest);
        assert!(said.contains("PDF/A-2b"), "{said}");
    }

    /// OS/single-instance opens focus an existing tab even with an audit dialog open.
    /// Both audit hosts must drop completed rows and measure the newly focused document once.
    fn completed_audit_follows_os_focus(from_optimizer: bool) {
        let jobs = Arc::new(craft::host::ManualJobs::new());
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(jobs.clone()).build();
        let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        // Synthetic PDFs made here with our testkit; the second gains a bookmark below.
        let pdf = pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>")
            .obj("<< /Type /Page /Parent 2 0 R >>")
            .build();
        let first_path = dir.path().join("first.pdf");
        let second_path = dir.path().join("second.pdf");
        for path in [&first_path, &second_path] {
            std::fs::write(path, &pdf).unwrap();
            app.open_bytes(&ctx, path.file_name().unwrap().to_str().unwrap(), Some(path.to_string_lossy().into_owned()), pdf.clone()).unwrap();
        }
        app.apply_edit(
            &ctx,
            pdfcraft_engine::Edit::AddBookmark { parent: vec![], index: 0, title: "Chapter".into(), page: 0, left: None, top: None },
        );
        let second_id = app.active_ids().unwrap().1;
        let second = (second_id, app.session.get(second_id).unwrap().edit_generation());
        app.intake.sender().open(vec![first_path]);
        app.open_intake(&ctx);
        let first_id = app.active_ids().unwrap().1;
        let first = (first_id, app.session.get(first_id).unwrap().edit_generation());
        assert_ne!(first_id, second_id);
        if from_optimizer {
            open_optimizer(&mut app, &ctx);
        }
        open_space_audit(&mut app, &ctx, from_optimizer);
        jobs.run_all();
        pass(&mut app, &ctx);
        let before = app.space_audit.read().unwrap().clone();
        assert_eq!(app.space_audit_of, Some(first));
        assert!(!before.is_empty());

        app.intake.sender().open(vec![second_path]);
        app.open_intake(&ctx);
        assert_eq!(app.active_ids().unwrap().1, second_id);
        let dialog = if from_optimizer { dialog_id((OPTIMIZER_AUDIT_KEY, AUDIT_INSTANCE)) } else { dialog_id(SPACE_AUDIT_KEY) };
        assert!(app.dialogs.get_by_id::<HostedParamDialog>(dialog).is_some(), "OS focus keeps the audit open");
        pass(&mut app, &ctx);
        assert!(app.space_audit.read().unwrap().is_empty(), "completed rows of the other PDF are invalidated");
        assert!(app.space_audit_pending.load(Ordering::Acquire));
        assert!(app.space_audit_jobs.contains(&second), "the focused PDF is measured without reopening the dialog");
        // A late first-document result cannot replace the focused document's result.
        let stale = vec![SpaceUse { category: SpaceCategory::Bookmarks, bytes: 42, percent: 42.0 }];
        let stale_rows = stale.clone();
        app.space_audit_jobs.submit(first, Priority::BACKGROUND, move |_| stale_rows);
        jobs.run_all();
        pass(&mut app, &ctx);
        assert_eq!(app.space_audit_of, Some(second));
        let measured = app.space_audit.read().unwrap().clone();
        assert!(measured.iter().any(|row| row.category == SpaceCategory::Bookmarks && row.bytes > 0));
        assert_ne!(measured, stale);
        assert_ne!(measured, before);
        assert!(!app.space_audit_pending.load(Ordering::Acquire));
        pass(&mut app, &ctx);
        assert!(!app.space_audit_jobs.contains(&second), "an unchanged completed audit is not requeued every frame");

        app.apply_edit(
            &ctx,
            pdfcraft_engine::Edit::AddBookmark { parent: vec![], index: 1, title: "Another chapter".into(), page: 0, left: None, top: None },
        );
        let edited = (second_id, app.session.get(second_id).unwrap().edit_generation());
        assert_ne!(edited, second);
        pass(&mut app, &ctx);
        assert!(app.space_audit.read().unwrap().is_empty(), "completed rows of the old generation are invalidated");
        assert!(app.space_audit_jobs.contains(&edited));
        app.space_audit_jobs.submit(second, Priority::BACKGROUND, move |_| stale);
        jobs.run_all();
        pass(&mut app, &ctx);
        assert_eq!(app.space_audit_of, Some(edited));
        assert_ne!(*app.space_audit.read().unwrap(), measured, "the edit has its own measurement");
    }

    #[test]
    fn completed_standalone_audit_follows_os_focus_and_edits() {
        completed_audit_follows_os_focus(false);
    }

    #[test]
    fn completed_optimizer_audit_follows_os_focus_and_edits() {
        completed_audit_follows_os_focus(true);
    }

    /// The engine returns an empty measurement when no editable COS is available. Feed that
    /// worker outcome through the real queue and render it, rather than fabricating a zero-byte total.
    #[test]
    fn space_audit_distinguishes_pending_unavailable_and_measured_results() {
        let jobs = Arc::new(craft::host::ManualJobs::new());
        let queue = jobs.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
            PdfCraftApp::install_runtime(&cc.egui_ctx);
            let host = craft::host::Host::builder(craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(queue).build();
            let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            app.open_bytes(&cc.egui_ctx, "notes.txt", None, b"hello".to_vec()).unwrap();
            open_space_audit(&mut app, &cc.egui_ctx, false);
            app
        });
        h.run_steps(3);
        h.get_by_label("Measuring…");
        assert!(h.query_by_role_and_label(egui::accesskit::Role::ListItem, "Total").is_none());
        let id = h.state().active_ids().unwrap().1;
        let key = (id, h.state().session.get(id).unwrap().edit_generation());
        jobs.run_all();
        // The real measurement has finished, but neither result has been consumed by the UI yet.
        h.state_mut().space_audit_jobs.submit(key, Priority::BACKGROUND, |_| Vec::new());
        jobs.run_all();
        h.run_steps(4);
        h.get_by_label("Space usage is unavailable for this file.");
        assert!(h.query_by_label("Measuring…").is_none());
        assert!(h.query_by_role_and_label(egui::accesskit::Role::ListItem, "Total").is_none());
        assert!(!h.state().space_audit_jobs.contains(&key), "unavailable is completed, not an endlessly retried pending result");
        let job = h.state().session.get(id).unwrap().space_audit_job();
        h.state_mut().space_audit_jobs.submit(key, Priority::BACKGROUND, move |_| job.run());
        jobs.run_all();
        h.run_steps(4);
        h.get_by_role_and_label(egui::accesskit::Role::ListItem, "Total");
        assert!(h.query_by_label("Space usage is unavailable for this file.").is_none());
    }

    /// The result line counts the features left newer than the chosen version, and says nothing
    /// of them when there are none.
    #[test]
    fn the_result_counts_features_newer_than_the_chosen_version() {
        let newer =
            |construct: &str| pdfcraft_engine::optimize::NewerContent { version: "2.0", construct: construct.into(), objects: 1, example: None };
        let mut r = OptimizeReport::default();
        assert!(!summary(&r, &[]).contains("newer than"), "{}", summary(&r, &[]));
        r.optimize.newer_content = vec![newer("/Path"), newer("UTF-8 text string")];
        assert!(summary(&r, &[]).contains("2 features newer than the chosen PDF version"), "{}", summary(&r, &[]));
    }

    /// Streams the check could not read, and a copy it could not reopen, are said, not left to
    /// read as "nothing newer".
    #[test]
    fn the_result_says_when_the_newer_feature_check_is_incomplete() {
        let mut r = OptimizeReport::default();
        r.optimize.newer_content_unread = 3;
        assert!(summary(&r, &[]).contains("3 streams could not be read in full"), "{}", summary(&r, &[]));
        r.optimize.newer_content_unread = 1;
        assert!(summary(&r, &[]).contains("1 stream could not be read in full"), "{}", summary(&r, &[]));
        r.optimize.newer_content_unchecked = true;
        assert!(summary(&r, &[]).contains("could not be checked for features newer"), "{}", summary(&r, &[]));
        assert!(!summary(&r, &[]).contains("stream could not be read"), "{}", summary(&r, &[]));
    }

    /// Cancelling while a queued optimization is waiting must reach its worker before it saves a copy.
    #[test]
    fn cancelling_a_queued_optimization_stops_the_worker() {
        let jobs = Arc::new(craft::host::ManualJobs::new());
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(jobs.clone()).build();
        let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "notes.txt", None, b"hello".to_vec()).unwrap();
        let (_, id) = app.active_ids().unwrap();
        app.run_optimize(&ctx, id, OptimizeKind::Advanced, &OptimizeDraft::default(), None);
        app.cancel_optimize();
        jobs.run_all();
        let done = app.optimize_jobs.try_recv().expect("the optimization reported its outcome");
        assert!(matches!(done.result, Err(EditError::Cancelled)), "the worker must observe the cancellation");
    }

    /// A text box still being typed is in the optimized copy.
    #[test]
    fn an_optimized_copy_has_the_text_box_still_being_typed() {
        let jobs = Arc::new(craft::host::ManualJobs::new());
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(jobs.clone()).build();
        let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "notes.txt", None, b"hello".to_vec()).unwrap();
        let (i, id) = app.active_ids().unwrap();
        let style = crate::content_ui::default_style();
        app.views[i].session.content.draft = Some(crate::content_ui::TextDraft::new(0, None, [20.0, 200.0, 220.0, 220.0], "Typed".into(), style));
        app.run_optimize(&ctx, id, OptimizeKind::Advanced, &OptimizeDraft::default(), None);
        jobs.run_all();
        let (copy, _) = app.optimize_jobs.try_recv().expect("the optimization reported its outcome").result.unwrap();
        let mut renderer = pdfcraft_render::PageRenderer::new(copy, Default::default());
        let request = pdfcraft_render::RenderRequest { page: 0, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() };
        assert!(renderer.render(request).text.unwrap().plain_text().contains("Typed"));
    }

    /// Runs an optimization of `pdf` to `dest` on `jobs`, pressing Cancel once the job has made and
    /// checked its copy when `cancel` is set, and returns what the app said.
    fn optimize_to(
        app: &mut PdfCraftApp,
        jobs: &craft::host::ManualJobs,
        pdf: Vec<u8>,
        kind: OptimizeKind,
        cancel: bool,
        dest: &std::path::Path,
    ) -> String {
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "doc.pdf", None, pdf).unwrap();
        let (_, id) = app.active_ids().unwrap();
        app.posted_notices.clear();
        app.run_optimize(&ctx, id, kind, &OptimizeDraft::default(), Some(dest.to_string_lossy().into_owned()));
        jobs.run_all();
        if cancel {
            app.cancel_optimize();
        }
        app.poll_optimize();
        assert!(app.optimize_run.is_none(), "the run ended");
        format!("{:?}", app.posted_notices)
    }

    /// Encrypted with revision 4 and an AESV3 crypt filter (empty user password): it opens, but its
    /// rewrite does not. `pad` zeros on the page make the file larger than the rewrite.
    fn r4_aesv3(pad: usize) -> Vec<u8> {
        pdfcraft_testkit::Pdf::new()
            .version("1.6")
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>")
            .obj(format!("<< /Type /Page /Parent 2 0 R /Pad [{}] >>", "0 ".repeat(pad)))
            .obj(concat!(
                "<< /Filter /Standard /V 4 /R 4 /Length 128 /P -4 ",
                "/O <77b8fb098022d3ab34237ea5643c08710ea5123fc5f88bf993a68cca5f12b40f> ",
                "/U <217a5274f4997a9a14068dc1a7a60fb300000000000000000000000000000000> ",
                "/CF << /StdCF << /CFM /AESV3 /Length 16 /AuthEvent /DocOpen >> >> /StmF /StdCF /StrF /StdCF >>"
            ))
            .trailer_entry("/Encrypt 4 0 R /ID [<00112233445566778899aabbccddeeff> <00112233445566778899aabbccddeeff>]")
            .build()
    }

    /// The app writes a copy only once the job has checked it, and only if Cancel wasn't pressed
    /// meanwhile: Cancel pressed after the check, before the app writes, writes nothing; a copy
    /// that does not reopen is never written; Reduce File Size's copy that isn't smaller is
    /// reported as not smaller, as before.
    #[test]
    fn an_optimized_copy_is_written_only_when_it_reopens_and_was_not_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = Arc::new(craft::host::ManualJobs::new());
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(jobs.clone()).build();
        let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
        let plain = pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>")
            .obj(format!("<< /Type /Page /Parent 2 0 R /Pad [{}] >>", "0 ".repeat(20_000)))
            .build();

        let cancelled = dir.path().join("cancelled.pdf");
        let said = optimize_to(&mut app, &jobs, plain.clone(), OptimizeKind::Reduce, true, &cancelled);
        assert!(!cancelled.exists(), "{said}");
        assert!(said.contains("Optimization cancelled"), "{said}");
        let saved = dir.path().join("saved.pdf");
        let said = optimize_to(&mut app, &jobs, plain, OptimizeKind::Reduce, false, &saved);
        assert!(saved.exists(), "the same copy, not cancelled, is written: {said}");

        for (kind, copy) in [(OptimizeKind::Reduce, "reduced copy"), (OptimizeKind::Advanced, "optimized copy")] {
            let unusable = dir.path().join(format!("unusable-{}.pdf", kind.suffix()));
            let said = optimize_to(&mut app, &jobs, r4_aesv3(20_000), kind, false, &unusable);
            assert!(!unusable.exists(), "{said}");
            assert!(said.contains(&format!("the {copy} could not be reopened")), "{said}");
        }
        let small = dir.path().join("small.pdf");
        let said = optimize_to(&mut app, &jobs, r4_aesv3(0), OptimizeKind::Reduce, false, &small);
        assert!(!small.exists(), "{said}");
        assert!(said.contains("already as small as it can be made"), "{said}");
    }

    #[test]
    fn the_progress_card_shows_the_stage_and_cancels() {
        let progress = Arc::new(JobCount::default());
        progress.set(3, 10);
        let stage = Arc::new(Mutex::new(OptimizeStage::Images { done: 3, total: 10 }));
        let (p, s) = (progress.clone(), stage.clone());
        let jobs = Arc::new(craft::host::ManualJobs::new());
        let host_jobs = jobs.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
            crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
            {
                let host = craft::host::Host::builder(craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" })
                    .jobs(host_jobs.clone())
                    .build();
                let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
                app.set_option(&cc.egui_ctx, "language", "en").unwrap();
                app.open_bytes(&egui::Context::default(), "notes.txt", None, b"hello".to_vec()).unwrap();
                let (_, doc) = app.active_ids().unwrap();
                app.optimize_jobs.submit(doc, Priority::BACKGROUND, |_| Err(EditError::Cancelled));
                app.optimize_run = Some(OptimizeRun {
                    doc,
                    kind: OptimizeKind::Advanced,
                    destination: None,
                    progress: p,
                    stage: s,
                    source_len: 0,
                    standards: Vec::new(),
                });
                app
            }
        });
        // 1.5 s (kittest steps a quarter second): the bar has eased in.
        h.run_steps(6);
        if let Ok(path) = std::env::var("PDFCRAFT_OPTIMIZE_PROGRESS_SHOT") {
            h.render().unwrap().save(path).unwrap();
        }
        h.get_by_label_contains("Optimizing… image 4 of 10");

        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(progress.cancelled(), "the worker was asked to stop");
        assert!(h.query_all_by_label("Optimizing, Cancelling…").next().is_some());
        assert!(h.query_by_label("Cancel").is_none(), "Cancel is not offered twice");
        jobs.run_all();
        h.run_steps(2);
        assert!(h.state().optimize_run.is_none(), "the run ended");
        assert!(h.query_by_label("Cancel").is_none(), "the card and its Cancel are gone");
        assert!(h.query_by_label_contains("Optimizing… image 4 of 10").is_none());
        assert!(h.query_all_by_label("Optimization cancelled").next().is_some());
    }
}

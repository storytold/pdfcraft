//! The content interpreter that applies (or verifies) redaction on one content scope: a page's
//! streams or a form XObject's.
//!
//! It tracks just enough graphics state to place every glyph, image and path in user space:
//! the CTM stack, the text state (font, size, spacing, scaling, rise, leading) and the text
//! matrices. In apply mode it rewrites the operators:
//! - text: glyphs whose boxes overlap a region are cut out of `Tj`/`TJ`/`'`/`"`, replaced by a
//!   `TJ` displacement of the same width so the remaining text stays exactly where it was;
//! - images: fully covered → the `Do` is removed; partly covered → the covered pixels are
//!   cleared in a copy of the image (or the image is removed when its codec can't be re-encoded);
//!   inline images under a region are removed;
//! - vectors: paths intersecting a region are removed whole; shadings are clipped so nothing
//!   paints inside the regions;
//! - form XObjects under a region are rewritten recursively into new objects (copy-on-write, so
//!   other pages using the original are untouched).
//!
//! In verify mode nothing changes; glyphs and inline images that still overlap a region are
//! counted.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use pdfcraft_content::{Matrix, Op, Pieces, contains, num, overlaps, serialize_ops, string};
use pdfcraft_cos::{CosError, DecodeBudget, Dict, Document, ImageBudget, MAX_PAGE_FORMS, ObjRef, Object, Stream};

use crate::{RedactError, Report, image, page_streams, tags};
use pdfcraft_fonts::pdf::Metrics;

mod layers;
mod prune;

use layers::strip_hidden_layers;
use prune::{clip_out, extgstate_font, prune_form_resources};
pub(crate) use prune::{
    groups_pages_draw, prune, prune_patterns, prune_properties, resource_ops, unlink_doomed, unlink_pruned_patterns, unlink_undrawn,
};

/// How deep this pass follows form XObjects. A form past it is removed rather than walked, which
/// is the fail-safe choice for a redaction -- marked content inside a form we cannot read would
/// otherwise survive -- but it also removes whatever else that form drew, marked or not. So the
/// limit has to reach as deep as anything the reader can see: the renderer follows forms to 50
/// (`MAX_NESTED_INTERPRETATION_DEPTH`) and so does Edit text's reader (`text::MAX_FORM_DEPTH`).
/// At 12, a page with a 13-deep chain lost the text of its innermost form even with nothing in it
/// marked (#3645); past 50 nothing is drawn by any of the three, so removing it costs nothing
/// visible.
pub(crate) const MAX_DEPTH: usize = 50;

// A form a reader still shows must be walkable here, or a redaction removes content that is
// visible; the build says so rather than a test, so the two limits cannot drift apart.
const _: () = assert!(MAX_DEPTH >= pdfcraft_edit::text::MAX_FORM_DEPTH);
/// Bounds on the removed text collected for the metadata check (#2448).
const MAX_RUNS: usize = 100_000;
const MAX_RUN_BYTES: usize = 64 * 1024;
/// The removed text kept for the whole document, in bytes. A glyph's `/ToUnicode` text has no
/// length limit, so a short content stream can make many runs of nearly [`MAX_RUN_BYTES`] each,
/// on every page; past this the rest is not kept and the metadata check fails closed, as for
/// any other text it couldn't keep (review on #2539).
pub(crate) const MAX_REMOVED_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Apply,
    Verify,
}

/// A run of glyphs cut out under a region, kept for the redaction proof
/// ([`Snapshot::capture`](crate::verify::Snapshot::capture)).
pub(crate) struct Removed {
    /// Index of the region (in `Scope::rects`) the run lay under.
    pub(crate) rect: usize,
    /// The character codes as they stood in the string.
    pub(crate) raw: Vec<u8>,
    /// What the font says they showed (codes without a known meaning are left out).
    pub(crate) text: String,
    /// How many character codes the run holds (a composite font's codes are several bytes).
    pub(crate) codes: usize,
    /// Which text operator showed it, counted from the start of the page.
    pub(crate) op: usize,
    /// Where in that operator it starts: the operand's place in a `TJ` array, and the byte in it.
    pub(crate) at: (usize, usize),
}

/// What a font resource name stands for: its metrics, whether it writes vertically, whether it is
/// a Type 3 font without resources, and its Type 3 glyph shift.
type FontEntry = (Rc<Metrics>, bool, bool, Option<Matrix>);

#[derive(Clone)]
struct Gs {
    ctm: Matrix,
    font: Rc<Metrics>,
    /// The current font writes vertically (a Type0 font whose encoding is a CMap that does: see
    /// [`is_vertical`]). Glyph layout here is horizontal, so such text cannot be placed under a
    /// region; apply fails closed when it meets any (see `show`).
    vertical: bool,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    render_mode: i64,
    scale: f64,
    leading: f64,
    rise: f64,
    /// A Type 3 font's `/FontMatrix` less its scale: the skew and translation, in text space per
    /// unit of font size, that the metrics' box leaves out.
    glyph_shift: Option<Matrix>,
    /// The stroke parameters that widen a painted path beyond its construction points.
    line_width: f64,
    miter_limit: f64,
    line_join: i64,
    /// `J` / ExtGState `/LC`: a projecting square cap (2) reaches past the endpoint's corner.
    line_cap: i64,
    /// The tiling or shading pattern selected as the fill colour (`/Name scn`), and as the stroke
    /// colour (`/Name SCN`). Part of the graphics state, so `q`/`Q` save and restore them with
    /// everything else. A pattern's cell is a content stream of its own and this pass does not
    /// enter it, so a pattern whose only painting was removed has to leave the page's resources
    /// or its drawing stays in the file (#3647).
    fill_pattern: Option<Vec<u8>>,
    stroke_pattern: Option<Vec<u8>>,
    /// The current font is a Type 3 font without `/Resources`: its glyph descriptions look their
    /// names up in this scope's resources (ISO 32000-2 §9.6.4), so a shown glyph may paint with
    /// any of this scope's patterns.
    type3_inherits: bool,
    /// No font has been selected since the content began (`Tf`, or a graphics state's `/Font`).
    no_font: bool,
}

/// What processing a scope produced.
#[derive(Default)]
pub(crate) struct Output {
    /// The rewritten streams (`None` = unchanged).
    pub streams: Vec<Option<Vec<u8>>>,
    /// New XObjects the rewritten content refers to: (resource name, object).
    pub xobjects: Vec<(Vec<u8>, ObjRef)>,
    /// Resource names whose `Do` this scope dropped or pointed at a cleaned copy, so the caller
    /// can unlink the original from the resource dictionary (a full save keeps whatever is still
    /// referenced, which would otherwise retain the removed image or form bytes).
    pub replaced: Vec<Vec<u8>>,
    /// The original objects behind `replaced`, nested scopes included. Other resource
    /// dictionaries may name them too (an inherited or shared /Resources, or the caller's when a
    /// form has none of its own): [`unlink_doomed`] removes those entries.
    pub doomed: Vec<ObjRef>,
    /// New ExtGStates the rewritten content selects: copies of one whose soft mask's group was
    /// rewritten (#7884), as (resource name, state).
    pub ext_gstates: Vec<(Vec<u8>, Object)>,
    /// The ExtGState names a `gs` now selects a copy in place of: the original's group still holds
    /// what was removed, so the caller drops it where nothing else selects it.
    pub replaced_gstates: Vec<Vec<u8>>,
    /// The original soft-mask groups this scope, or a form drawn from it, rewrote. Only a page
    /// that still draws one may keep it: [`groups_pages_draw`].
    pub mask_groups: Vec<ObjRef>,
    /// Verifying: the form a `Do` names, here or in a form drawn from here, lies under a mark but
    /// can't be read (it doesn't decode, or is nested too deep), so apply would drop it unread. A
    /// `Do` needs nothing more, as what is dropped can't remain; in a soft mask's group nothing
    /// unread is dropped, as that would change the mask, and apply refuses the page, so the
    /// group's walk counts this as what may remain (#7884).
    pub unread_form: bool,
    /// Pattern resource names a painting operator that survived the rewrite still uses. A name
    /// this scope saw selected but never painted with afterwards is pruned from the page's
    /// `/Resources /Pattern`, so a cell whose only drawing was redacted does not stay in the
    /// saved file (#3647).
    pub patterns_seen: Vec<Vec<u8>>,
    pub patterns_painted: Vec<Vec<u8>>,
    /// A Type 3 glyph without resources of its own was shown in this scope or a nested form,
    /// through a font set by `Tf` or an ExtGState: which of the page's patterns it paints with is
    /// not tracked, so the page keeps them all.
    pub keeps_all_patterns: bool,
    /// Original property values retired by this scope or a nested form. Other resource holders
    /// may still name them; unlink only entries no surviving content uses.
    pub retired_properties: Vec<Object>,
    /// Glyphs / inline images still overlapping a region (verify mode).
    pub residue: usize,
    /// Apply mode met vertical-writing text (which it cannot remove) while a redaction region was
    /// in force: the operation must fail closed rather than leave that text under the mark.
    pub vertical: bool,
    /// Apply mode met text in a font whose CMap dropped codespace ranges while a redaction region
    /// was in force: which text its strings hold is a guess, so the operation must fail closed.
    pub dropped_codes: bool,
    /// The content holds an inline image the renderer reads no image for
    /// ([`pdfcraft_content::Parsed::ambiguous_images`]): what this scope placed after it may not
    /// be what the page shows, so a redaction must not trust it.
    pub ambiguous: bool,
    /// The content holds bytes the parser can't read ([`pdfcraft_content::Parsed::skipped`]), in
    /// this scope or a nested form: the walk reads past them, so text they hide (a stray `)` in a
    /// `TJ` array, say), which other readers may still draw, is neither found nor removed, and a
    /// rewrite would drop the bytes but keep the strings. A redaction must not trust it.
    pub unparsed: bool,
    pub tag_changes: Vec<(ObjRef, ObjRef, HashSet<i64>, HashSet<i64>)>,
    pub error: Option<RedactError>,
}

pub(crate) struct Scope<'a> {
    pub rects: &'a [[f64; 4]],
    pub mode: Mode,
    pub report: &'a mut Report,
    /// What the images it clears may spend, shared by all the pages of a run.
    pub images: &'a mut ImageBudget,
    /// Sanitize: remove hidden text (invisible render modes, or wholly outside this page box).
    pub hidden_text: Option<[f64; 4]>,
    /// Sanitize: optional content groups that are off; content marked with them is removed.
    pub hidden_layers: HashSet<ObjRef>,
    /// Whether this pass is evaluating optional-content rules. An empty off set is meaningful:
    /// policies such as `/AllOff` can still hide content when every group is on.
    pub layers_enabled: bool,
    /// Off groups referenced by optional content that remains visible and therefore still needs
    /// its original default state after sanitization.
    pub retained_off_layers: HashSet<ObjRef>,
    /// Cache membership results so repeated blocks cannot repeatedly walk hostile expressions.
    ocmd_cache: HashMap<ObjRef, bool>,
    /// Direct `/OC` dictionaries on XObjects have no object reference of their own. Cache them
    /// by the containing XObject so repeated `Do` calls share the same bounded evaluation.
    xobject_oc_cache: HashMap<ObjRef, bool>,
    /// Content removed from hidden layers (blocks and XObjects).
    pub layer_blocks: usize,
    /// Per font resource name: its metrics, whether it writes vertically, and whether it is a
    /// Type 3 font without resources (reading a CMap program for that once, not at every `Tf`),
    /// and its Type 3 glyph shift.
    fonts: HashMap<Vec<u8>, FontEntry>,
    /// Per ExtGState name: the same for its `/Font` entry. A map of its own: a font resource name
    /// can hold any byte (`#00` is a null byte), so no key in `fonts` is free of a clash.
    gs_fonts: HashMap<Vec<u8>, FontEntry>,
    /// Apply: the text of the glyphs removed under the regions, one entry per run of adjacent
    /// glyphs (#2448), so the document's metadata can be checked for it. Call [`Scope::flush`]
    /// after processing to close the last run.
    pub removed_text: Vec<String>,
    /// Some removed text was not kept (too many runs, or a run too long): the metadata check
    /// can't search for it and must fail closed.
    pub removed_cut: bool,
    /// Bytes of removed text this scope may still keep: what is left of the document's
    /// [`MAX_REMOVED_BYTES`] (see [`Scope::with_removed_room`]).
    pub removed_room: usize,
    /// The run being collected, and where its last glyph ended (device space) with its height.
    run: String,
    run_end: Option<((f64, f64), f64)>,
    /// Collects the glyph runs removed under a region in apply mode (`None` = not collected).
    /// The redaction proof's snapshot is what sets it: it must know what applying is about to
    /// remove, by the interpreter's own judgement, without trusting anything else to it.
    pub removed: Option<Vec<Removed>>,
    /// How many text operators have been shown, for [`Removed::op`].
    shown: usize,
    used_names: Vec<Vec<u8>>,
    depth: usize,
    /// Walking a soft mask's group: an image in it that can't be cleared refuses the page instead
    /// of going, as removing it would change the mask, and so what it lets paint, everywhere it
    /// reaches, not only under the mark (#7884).
    in_mask: bool,
    /// The page's visible box (its crop box) in default user space, when known: nothing drawn
    /// outside it shows.
    page_box: Option<[f64; 4]>,
    /// Walking a soft mask's group: where what it draws can change what shows, the page's visible
    /// box within the group's `/BBox` (and those of the groups it is nested in), when known.
    mask_shows: Option<[f64; 4]>,
    /// How many more pieces this walk may cut soft masks' rectangles into, and how much more work
    /// it may spend cutting them ([`CutRoom`]).
    cut_room: CutRoom,
    /// Form entries and decoded bytes left for this page, its content streams already charged:
    /// shared forms drawn from other shared forms would otherwise multiply the work with every
    /// level.
    budget: DecodeBudget,
}

impl<'a> Scope<'a> {
    /// A scope whose form walk spends `budget`, what is left of the page's allowance after its
    /// content streams were decoded.
    pub fn new(rects: &'a [[f64; 4]], mode: Mode, report: &'a mut Report, budget: DecodeBudget, images: &'a mut ImageBudget) -> Self {
        Scope {
            rects,
            mode,
            report,
            images,
            hidden_text: None,
            hidden_layers: HashSet::new(),
            layers_enabled: false,
            retained_off_layers: HashSet::new(),
            ocmd_cache: HashMap::new(),
            xobject_oc_cache: HashMap::new(),
            layer_blocks: 0,
            removed_text: Vec::new(),
            removed_cut: false,
            removed_room: MAX_REMOVED_BYTES,
            run: String::new(),
            run_end: None,
            removed: None,
            shown: 0,
            fonts: HashMap::new(),
            gs_fonts: HashMap::new(),
            used_names: Vec::new(),
            depth: 0,
            in_mask: false,
            page_box: None,
            mask_shows: None,
            cut_room: CutRoom { pieces: MAX_CUT_PIECES, work: MAX_CUT_WORK },
            budget,
        }
    }

    /// The page's visible box, `[x0 y0 x1 y1]` in default user space: an image in a soft mask's
    /// group that reaches past a mark only off the page goes as one under the mark would.
    pub fn with_page_box(mut self, page_box: [f64; 4]) -> Self {
        self.page_box = Some(page_box);
        self
    }

    /// What is left of the page's allowance once the content is walked, for the cleanups after it
    /// that read the forms drawing through the page's resources ([`prune`]) to go on spending.
    pub(crate) fn into_budget(self) -> DecodeBudget {
        self.budget
    }

    /// Keep at most `room` bytes of removed text: what earlier pages left of the document's
    /// [`MAX_REMOVED_BYTES`].
    pub fn with_removed_room(mut self, room: usize) -> Self {
        self.removed_room = room;
        self
    }

    /// Close the run of removed text being collected.
    pub fn flush(&mut self) {
        self.run_end = None;
        let run = std::mem::take(&mut self.run);
        if !run.trim().is_empty() {
            if self.removed_text.len() < MAX_RUNS && run.len() <= self.removed_room {
                self.removed_room -= run.len();
                self.removed_text.push(run);
            } else {
                self.removed_cut = true;
            }
        }
    }

    /// Note a removed glyph's text: `origin` and `end` are where it starts and ends in device
    /// space, `height` its size there. A glyph that starts where the last one ended continues the
    /// run, one a little further along the line is a new word of it, and anything else starts a
    /// new run, so separate marks don't join their text.
    fn removed(&mut self, text: &str, origin: (f64, f64), end: (f64, f64), height: f64) {
        if let Some((last, h)) = self.run_end {
            let gap = (origin.0 - last.0).hypot(origin.1 - last.1);
            let h = h.max(height);
            if !(gap.is_finite() && h.is_finite()) || gap > 1.5 * h {
                self.flush();
            } else if gap > 0.15 * h && !self.run.ends_with(char::is_whitespace) {
                self.run.push(' ');
            }
        }
        if self.run.len().saturating_add(text.len()) <= MAX_RUN_BYTES {
            self.run.push_str(text);
        } else {
            self.removed_cut = true;
        }
        self.run_end = Some((end, height));
    }

    /// Sanitizing visits every form XObject (not only those under a region).
    fn everywhere(&self) -> bool {
        self.hidden_text.is_some() || self.layers_enabled
    }

    fn hits(&self, b: [f64; 4]) -> bool {
        self.rects.iter().any(|r| overlaps(*r, b, 0.0))
    }

    fn covered(&self, b: [f64; 4]) -> bool {
        self.rects.iter().any(|r| contains(*r, b, 0.01))
    }

    /// Whether an image, or a path in a soft mask's group, with bounds `b` lies under a mark
    /// everywhere removing it would change what shows. In a soft mask's group that is only the part
    /// of it that can show: outside the page or the group's box, the mask is the same with it or
    /// without it. Elsewhere the whole of it counts.
    fn paint_covered(&self, b: [f64; 4]) -> bool {
        let Some(s) = self.mask_shows else { return self.covered(b) };
        if !b.iter().all(|v| v.is_finite()) {
            return false;
        }
        let c = [b[0].max(s[0]), b[1].max(s[1]), b[2].min(s[2]), b[3].min(s[3])];
        // Nothing of it can show at all, or what can is under a mark.
        c[0] >= c[2] || c[1] >= c[3] || self.covered(c)
    }

    /// Which regions a glyph box counts as under? Any real overlap does (more than a fifth of
    /// the glyph or a point, whichever is less, in both directions), so neighbours that only
    /// touch an edge survive while partly covered glyphs go. Degenerate boxes (zero-size text)
    /// count when their origin is inside. Empty = under no region (a glyph kept). A glyph may
    /// lie under several regions at once (overlapping marks); each is reported.
    fn glyph_rects(&self, b: [f64; 4], origin: (f64, f64)) -> Vec<usize> {
        let (gw, gh) = (b[2] - b[0], b[3] - b[1]);
        if gw < 0.01 || gh < 0.01 {
            return self
                .rects
                .iter()
                .enumerate()
                .filter(|(_, r)| origin.0 >= r[0] && origin.0 <= r[2] && origin.1 >= r[1] && origin.1 <= r[3])
                .map(|(i, _)| i)
                .collect();
        }
        let (mx, my) = ((gw * 0.2).min(1.0), (gh * 0.2).min(1.0));
        self.rects
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                let ox = b[2].min(r[2]) - b[0].max(r[0]);
                let oy = b[3].min(r[3]) - b[1].max(r[1]);
                ox > mx && oy > my
            })
            .map(|(i, _)| i)
            .collect()
    }
}

pub(crate) fn res_dict(doc: &Document, res: &Dict, key: &[u8]) -> Dict {
    res.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default()
}

/// Does this font write vertically? Only a Type0 (composite) font can: its `/Encoding` is a
/// predefined CMap that does (`V`, or a name ending in `-V`: Identity-V and the like), or an
/// embedded CMap stream that is vertical (ISO 32000-2 §9.7.5).
/// The redaction proof's text reader asks it too, so the two agree on which fonts write
/// vertically where a font's `/Subtype` is given directly: the proof reads it as written before
/// it asks.
pub(crate) fn is_vertical(doc: &Document, font: &Dict) -> bool {
    // `/Subtype` may be written by reference (#6750).
    let subtype = font.get(b"Subtype").map(|s| doc.resolve(s));
    if subtype.as_deref().and_then(Object::as_name) != Some(b"Type0".as_slice()) {
        return false;
    }
    match font.get(b"Encoding").map(|e| doc.resolve(e)).as_deref() {
        Some(Object::Name(n)) => pdfcraft_fonts::pdf::vertical_cmap_name(n),
        Some(Object::Stream(s)) => cmap_vertical(doc, s, 0),
        _ => false,
    }
}

/// What a Type 3 font's `/FontMatrix` does to a glyph beyond what the metrics already hold: its
/// horizontal translation `e` and its `c` skew, as a matrix on a box in text space per unit of
/// font size. The metrics' vertical extent already carries `b`, `d` and `f`, so they are left
/// out here: applying them again would reach past the glyph. The renderer applies the whole matrix, so a box from the scale alone can lie beside the glyph a
/// mark covers. The glyph's own extent stays the metrics' box, not the font's `/FontBBox`, which
/// can span far more than a glyph (or lie on the other side of the baseline).
fn type3_glyph_shift(doc: &Document, font: &Dict) -> Option<Matrix> {
    if font.name(b"Subtype") != Some(b"Type3".as_slice()) {
        return None;
    }
    let matrix: Vec<f64> = font
        .get(b"FontMatrix")
        .map(|v| doc.resolve(v))
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| doc.resolve(x).as_f64()).collect()))
        .unwrap_or_default();
    let &[a, _, c, d, e, _] = matrix.as_slice() else { return None };
    (a != 0.0 && d != 0.0).then_some(Matrix([1.0, 0.0, c / d, 1.0, e, 0.0]))
}

/// Largest embedded CMap program read for its writing mode; a larger one counts as vertical.
const MAX_CMAP_PROGRAM: usize = 4 << 20;

/// Whether an embedded CMap writes vertically: its dictionary's `/WMode`, its program's
/// `/WMode … def`, or a vertical CMap it uses (`/UseCMap`, or `usecmap` in the program). The
/// renderer reads the program, not only the dictionary. Anything that can't be read fully counts
/// as vertical, so redaction refuses rather than place the text horizontally.
fn cmap_vertical(doc: &Document, s: &Stream, depth: usize) -> bool {
    // (an indirect /WMode is followed: read as absent it would place vertical text horizontally)
    if s.dict.get(b"WMode").is_some_and(|w| doc.resolve(w).as_int().is_some_and(|w| w != 0)) {
        return true;
    }
    match s.dict.get(b"UseCMap").map(|u| doc.resolve(u)).as_deref() {
        Some(Object::Name(n)) if n.ends_with(b"-V") => return true,
        Some(Object::Stream(parent)) if depth >= 8 || cmap_vertical(doc, parent, depth + 1) => return true,
        _ => {}
    }
    let Ok(data) = s.decoded_within(MAX_CMAP_PROGRAM) else { return true };
    let mut ops = pdfcraft_content::ops(&data);
    let vertical = ops.by_ref().any(|op| {
        (op.is("def") && op.name(0) == Some(b"WMode".as_slice()) && op.num(1).is_none_or(|w| w != 0.0))
            || (op.is("usecmap") && op.name(0).is_some_and(|n| n.ends_with(b"-V")))
    });
    vertical || ops.skipped() > 0
}

fn fresh_name(scope: &mut Scope<'_>, xobjects: &Dict) -> Vec<u8> {
    let mut i = scope.used_names.len() + 1;
    loop {
        let n = format!("PCRedacted{i}").into_bytes();
        if !xobjects.contains(&n) && !scope.used_names.contains(&n) {
            scope.used_names.push(n.clone());
            return n;
        }
        i += 1;
    }
}

/// One glyph of a shown string.
struct Glyph {
    bytes: std::ops::Range<usize>,
    /// Advance in unscaled text space (before `Th`).
    advance: f64,
    hit: bool,
    /// The regions it lies under (empty for hidden text).
    rects: Vec<usize>,
}

/// Record the patterns an operator paints with, so [`prune_patterns`] keeps them. Only path
/// painting knows exactly what it draws and whether the paint survived; text, images and forms
/// are recorded as they are met, which can keep a pattern whose paint was in fact all redacted,
/// and with it the pattern's cell. A cell that carries text or images is then refused by
/// `pattern_guard`; a vector-only cell stays in the file though nothing shows it
/// (`a_pattern_painted_only_by_redacted_text_keeps_its_vector_cell`). Dropping a pattern something
/// still draws with would lose paint from the page instead.
fn uses_patterns(out: &mut Output, gs: &Gs, fills: bool, strokes: bool) {
    if fills && let Some(n) = &gs.fill_pattern {
        out.patterns_painted.push(n.clone());
    }
    if strokes && let Some(n) = &gs.stroke_pattern {
        out.patterns_painted.push(n.clone());
    }
}

/// Process a scope's content streams (state flows from one stream to the next).
pub(crate) fn process(doc: &mut Document, scope: &mut Scope<'_>, streams: &[Vec<u8>], resources: &Dict, ctm: Matrix) -> Output {
    process_from(doc, scope, streams, resources, Gs::initial(ctm))
}

impl Gs {
    /// The graphics state a page's content starts with, at `ctm`.
    fn initial(ctm: Matrix) -> Self {
        Self {
            ctm,
            font: Rc::new(Metrics::fallback()),
            vertical: false,
            size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            render_mode: 0,
            scale: 1.0,
            leading: 0.0,
            rise: 0.0,
            glyph_shift: None,
            line_width: 1.0,
            miter_limit: 10.0,
            line_join: 0,
            line_cap: 0,
            fill_pattern: None,
            stroke_pattern: None,
            type3_inherits: false,
            no_font: true,
        }
    }
}

/// [`process`] from graphics state `gs`: a form XObject starts with its caller's, text state
/// included (ISO 32000-2 §8.10.1), so text it shows without setting a font of its own is placed
/// with the caller's font, size and spacing, as the renderer places it.
fn process_from(doc: &mut Document, scope: &mut Scope<'_>, streams: &[Vec<u8>], resources: &Dict, gs: Gs) -> Output {
    let mut walk = Walk::new(doc, resources, gs);
    // The streams are one content stream in pieces, which may be split between any two tokens
    // (ISO 32000-2 §7.8.2): an operator's operands can end one piece and the operator start the
    // next. Parse them joined, then give each operator back to the piece its keyword is in.
    let joined = Pieces::join(streams);
    let mut parsed = joined.parse();
    walk.out.ambiguous = parsed.ambiguous_images > 0;
    walk.out.unparsed = parsed.skipped > 0;
    // A rewritten piece loses its comments, so keep where they began and ended: a comment that
    // ran on into the next piece still hides that piece's first line.
    let comment_edges = joined.comment_edges(&parsed);
    // Layer removal also changes enclosing replacement spans, so remember the operators before
    // any cleanup, not just the survivors of the layer pass.
    let original = parsed.ops.clone();
    let mut forced_change = false;
    if scope.layers_enabled {
        let props = res_dict(doc, resources, b"Properties");
        let (kept, removed) = strip_hidden_layers(doc, scope, parsed.ops, &props);
        parsed.ops = kept;
        if removed > 0 {
            scope.layer_blocks += removed;
            forced_change = true;
        }
    }
    let (pieces, rewrite) = split_into_pieces(&joined, parsed.ops, streams.len(), forced_change);
    let mut processed = Vec::new();
    let last = streams.len().saturating_sub(1);
    let mut carried = false;
    for (index, (piece, changed)) in pieces.into_iter().zip(rewrite).enumerate() {
        // A path left open by the piece before is written, or removed, with its paint here, so
        // this piece is rewritten too.
        let mut done = Piece { ops: Vec::with_capacity(piece.len()), changed: changed || carried };
        for op in piece {
            walk.step(doc, scope, resources, op, &mut done);
        }
        carried = false;
        if !walk.path.is_empty() {
            if index < last {
                // The pieces are one content stream, so the path goes on into the next piece,
                // whose painting operator is then tested against the whole path. Writing it out
                // here would leave its outline in this piece when that paint is removed.
                done.changed = true;
                carried = true;
            } else {
                done.ops.append(&mut walk.path);
                done.ops.append(&mut walk.pending);
            }
        }
        processed.push((done.ops, done.changed));
    }
    if scope.mode == Mode::Apply {
        clean_replacements(doc, resources, &original, &walk.clipped, &mut processed, scope.report);
    }
    walk.out.streams = processed.into_iter().zip(comment_edges).map(|((ops, changed), edges)| changed.then(|| piece_bytes(&ops, edges))).collect();
    walk.out
}

/// Gives each operator to the piece its keyword is in. An operator split across pieces is written
/// whole into its keyword's piece, so every piece it spans is rewritten.
fn split_into_pieces(joined: &Pieces, ops: Vec<Op>, count: usize, forced_change: bool) -> (Vec<Vec<Op>>, Vec<bool>) {
    let mut pieces: Vec<Vec<Op>> = (0..count).map(|_| Vec::new()).collect();
    let mut rewrite: Vec<bool> = vec![forced_change; count];
    for op in ops {
        let (first, last) = joined.pieces_of(&op);
        if first < last {
            for r in rewrite.iter_mut().take(last + 1).skip(first) {
                *r = true;
            }
        }
        if let Some(p) = pieces.get_mut(last) {
            p.push(op);
        }
    }
    (pieces, rewrite)
}

/// A rewritten piece's bytes. `(comment_in, comment_out)` say whether the piece before ended
/// inside a comment, and whether this one did.
fn piece_bytes(ops: &[Op], (comment_in, comment_out): (bool, bool)) -> Vec<u8> {
    // The piece before still ends inside a comment: end it before the first operator.
    let mut bytes = if comment_in { b"\n".to_vec() } else { Vec::new() };
    bytes.extend(serialize_ops(ops));
    // The piece ended inside a comment that hid the start of the next one: keep it open.
    if comment_out {
        bytes.push(b'%');
    }
    bytes
}

/// The operators written for one piece of a scope's content, and whether they differ from the source.
struct Piece {
    ops: Vec<Op>,
    changed: bool,
}

/// The interpreter state carried across the operators of a scope.
struct Walk {
    gs: Gs,
    /// With each saved state, the text and text line matrices: inside a text object `q`/`Q`
    /// save and restore them too (ISO 32000-2 §9.4.1 as corrected by the PDF Association's
    /// errata, issue 368), as the renderer does.
    stack: Vec<(Gs, Matrix, Matrix)>,
    /// A `q` went past [`MAX_GS_STACK`](crate::verify::limits::MAX_GS_STACK) (#10335): what the
    /// content draws after it can't be followed, and it is said once.
    too_deep: bool,
    tm: Matrix,
    tlm: Matrix,
    fonts_res: Dict,
    ext_gstates: Dict,
    xobjects: Dict,
    /// This scope's pattern names, which a Type 3 glyph without resources may paint with.
    patterns: Vec<Vec<u8>>,
    fallback: Rc<Metrics>,
    /// The current path: its operators, its bounding box in user space, and whether it clips.
    path: Vec<Op>,
    path_box: Option<[f64; 4]>,
    clip: bool,
    /// Line-state operators (`w`, `M`, `j`, `J`, `d`, `gs`) met while a path is open: they apply to
    /// the stroke that ends it, so the path stays whole for the hit test, and they are written
    /// after it, kept even when the path goes.
    pending: Vec<Op>,
    /// Painting operators written again under a clip that cuts the regions out: unchanged as
    /// operators, but what they paint is no longer all there.
    clipped: HashSet<usize>,
    /// Clipping glyphs removed and retained across all shows in the current text object.
    clip_removed: bool,
    clip_kept: bool,
    out: Output,
}

impl Walk {
    fn new(doc: &Document, resources: &Dict, gs: Gs) -> Self {
        Self {
            gs,
            stack: Vec::new(),
            too_deep: false,
            tm: Matrix::IDENTITY,
            tlm: Matrix::IDENTITY,
            fonts_res: res_dict(doc, resources, b"Font"),
            ext_gstates: res_dict(doc, resources, b"ExtGState"),
            xobjects: res_dict(doc, resources, b"XObject"),
            patterns: res_dict(doc, resources, b"Pattern").iter().map(|(n, _)| n.to_vec()).collect(),
            fallback: Rc::new(Metrics::fallback()),
            path: Vec::new(),
            path_box: None,
            clip: false,
            pending: Vec::new(),
            clipped: HashSet::new(),
            clip_removed: false,
            clip_kept: false,
            out: Output::default(),
        }
    }

    /// Interprets one operator, writing what replaces it to `piece`.
    fn step(&mut self, doc: &mut Document, scope: &mut Scope<'_>, resources: &Dict, op: Op, piece: &mut Piece) {
        let o = op.op.as_slice();
        if matches!(o, b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*") {
            self.construct_path(op);
            return;
        }
        if matches!(o, b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n") {
            self.paint_path(scope, op, piece);
            return;
        }
        if !self.path.is_empty() && matches!(o, b"w" | b"M" | b"j" | b"J" | b"d" | b"gs") {
            self.graphics_state(doc, scope, &op);
            let op = if op.is("gs") { self.soft_mask(doc, scope, resources, op, piece) } else { op };
            self.pending.push(op);
            return;
        }
        if !self.path.is_empty() && matches!(o, b"g" | b"rg" | b"k" | b"G" | b"RG" | b"K" | b"cs" | b"CS" | b"sc" | b"SC" | b"scn" | b"SCN") {
            // Renderers read a colour operator inside a path as the colour of the paint that ends
            // it. Ending the path here wrote it out and left the paint without one to remove.
            self.colour_state(&op);
            self.pending.push(op);
            return;
        }
        if !self.path.is_empty() {
            // A path not ended by a painting operator: pass it through, unless it lies under a
            // mark, whose paint after it would then draw what the mark covers.
            if let Some(b) = self.path_box {
                let b = self.stroke_box(b);
                if scope.hits(b) {
                    if scope.mode == Mode::Apply {
                        self.out.error.get_or_insert_with(|| {
                            RedactError::Refused("a path under a mark is left open by other content, so its paint can't be followed".into())
                        });
                    } else {
                        self.out.residue += 1;
                    }
                }
            }
            piece.ops.append(&mut self.path);
            piece.ops.append(&mut self.pending);
            self.path_box = None;
            self.clip = false;
        }
        let kept = match o {
            b"gs" => {
                self.graphics_state(doc, scope, &op);
                Some(self.soft_mask(doc, scope, resources, op, piece))
            }
            b"q" | b"Q" | b"cm" | b"Tf" | b"w" | b"M" | b"j" | b"J" => {
                self.graphics_state(doc, scope, &op);
                Some(op)
            }
            b"BT" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Ts" | b"Tr" | b"Td" | b"TD" | b"Tm" | b"T*" => {
                self.text_state(&op);
                Some(op)
            }
            b"ET" => {
                // An empty text show does not intersect the clip; preserve the empty mask
                // for the remainder of the original graphics-state scope.
                let needs_empty_clip = scope.mode == Mode::Apply && self.clip_removed && !self.clip_kept;
                self.clip_removed = false;
                self.clip_kept = false;
                if needs_empty_clip {
                    piece.ops.push(op);
                    // A move-only subpath has no segments to scan-convert. A closed
                    // zero-area rectangle can retain the pixel at the transformed origin.
                    piece.ops.push(Op::new("m", vec![num(0.0); 2]));
                    piece.ops.push(Op::new("W", vec![]));
                    piece.ops.push(Op::new("n", vec![]));
                    piece.changed = true;
                    return;
                }
                Some(op)
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => self.show_text(scope, op, piece),
            b"BI" => Self::inline_image(&self.gs, scope, &mut self.out, op, piece),
            b"sh" if scope.mode == Mode::Apply => Self::shading(&self.gs, scope, &mut self.clipped, op, piece),
            b"Do" => self.draw_xobject(doc, scope, resources, op, piece),
            // `/Name scn` selects a pattern as the fill colour; numbers select a plain colour
            // and clear it. `cs` with a space other than /Pattern clears it too.
            b"scn" | b"SCN" | b"cs" | b"CS" | b"g" | b"rg" | b"k" | b"G" | b"RG" | b"K" => {
                self.colour_state(&op);
                Some(op)
            }
            _ => Some(op),
        };
        piece.ops.extend(kept);
    }

    /// Follows a colour operator: `/Name scn` selects a pattern as the fill colour; numbers select
    /// a plain colour and clear it. `cs` with a space other than /Pattern clears it too.
    fn colour_state(&mut self, op: &Op) {
        let o = op.op.as_slice();
        match o {
            b"scn" | b"SCN" => {
                let fill = o == b"scn";
                let picked = op.operands.last().and_then(Object::as_name).map(<[u8]>::to_vec);
                if let Some(name) = &picked {
                    self.out.patterns_seen.push(name.clone());
                }
                if fill {
                    self.gs.fill_pattern = picked;
                } else {
                    self.gs.stroke_pattern = picked;
                }
            }
            b"cs" | b"CS" => {
                // A Pattern space is told by the name `/Pattern` alone: one named through the
                // resources' `/ColorSpace` clears the pattern, which the app's renderer keeps and
                // Poppler doesn't (`cs` resets the colour, ISO 32000-2 §8.6.8). Looking the name up
                // at each `cs` wants a cache for the page: a `/ColorSpace` too large for the
                // document to keep is parsed again at each read.
                if op.last_name() != Some(b"Pattern") {
                    if o == b"cs" {
                        self.gs.fill_pattern = None;
                    } else {
                        self.gs.stroke_pattern = None;
                    }
                }
            }
            b"g" | b"rg" | b"k" => self.gs.fill_pattern = None,
            b"G" | b"RG" | b"K" => self.gs.stroke_pattern = None,
            _ => {}
        }
    }

    /// Path construction: collects the operator and grows the path's bounding box.
    fn construct_path(&mut self, op: Op) {
        let o = op.op.as_slice();
        let pts: Vec<(f64, f64)> = match o {
            b"re" => op.nums::<4>().map(|[x, y, w, h]| vec![(x, y), (x + w, y), (x, y + h), (x + w, y + h)]).unwrap_or_default(),
            // Each takes its points from the end, as the renderer reads them: a surplus before
            // them is ignored, not read as a point.
            b"m" | b"l" => op.nums::<2>().map(|[x, y]| vec![(x, y)]).unwrap_or_default(),
            b"c" => op.nums::<6>().map(|[x1, y1, x2, y2, x3, y3]| vec![(x1, y1), (x2, y2), (x3, y3)]).unwrap_or_default(),
            b"v" | b"y" => op.nums::<4>().map(|[x1, y1, x2, y2]| vec![(x1, y1), (x2, y2)]).unwrap_or_default(),
            _ => Vec::new(),
        };
        for (x, y) in pts {
            let (u, v) = self.gs.ctm.apply(x, y);
            self.path_box = Some(match self.path_box {
                None => [u, v, u, v],
                Some(b) => [b[0].min(u), b[1].min(v), b[2].max(u), b[3].max(v)],
            });
        }
        self.clip |= matches!(o, b"W" | b"W*");
        self.path.push(op);
    }

    /// The box a stroke of the current path can paint, grown from its construction box `b` by
    /// what the pen adds: half the line width (a width of 0 is one device pixel, taken as one
    /// unit) scaled by the CTM's largest stretch, and never less than half a unit of page space
    /// (a renderer paints a hairline, or a line a CTM shrinks, about a device pixel wide); times
    /// the miter limit when the path has joins and they are mitred (a rectangle has four), or
    /// √2 for a projecting square cap (its outer corner). Caps and joins never reach further, so
    /// a hit test on it is conservative, and a horizontal or vertical line no longer has a
    /// zero-area box.
    fn stroke_box(&self, b: [f64; 4]) -> [f64; 4] {
        let m = self.gs.ctm.0;
        let scale = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2] + m[3] * m[3]).sqrt();
        let joins = self.path.iter().filter(|op| matches!(op.op.as_slice(), b"l" | b"c" | b"v" | b"y" | b"h" | b"re")).count() >= 2
            || self.path.iter().any(|op| op.op.as_slice() == b"re");
        let miter = if joins && self.gs.line_join == 0 { self.gs.miter_limit.max(1.0) } else { 1.0 };
        let reach = if self.gs.line_cap == 2 { miter.max(std::f64::consts::SQRT_2) } else { miter };
        let pad = (self.gs.line_width.max(1.0) / 2.0 * scale).max(0.5) * reach;
        [b[0] - pad, b[1] - pad, b[2] + pad, b[3] + pad]
    }

    /// A painting operator ends the path; one under a region is removed (or kept as a clip).
    fn paint_path(&mut self, scope: &mut Scope<'_>, op: Op, piece: &mut Piece) {
        let strokes = matches!(op.op.as_slice(), b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
        // A `W`/`W*` makes the path as constructed the clip; the stroke expansion only describes
        // what the painting itself covers.
        let path_box = self.path_box.take();
        let bbox = path_box.map(|b| if strokes { self.stroke_box(b) } else { b });
        let body = std::mem::take(&mut self.path);
        let clips = std::mem::replace(&mut self.clip, false);
        let pending = std::mem::take(&mut self.pending);
        let hit = scope.mode == Mode::Apply && op.op.as_slice() != b"n" && bbox.is_some_and(|b| scope.hits(b));
        if !hit {
            // The paint survives, so the pattern it draws with is still in use. `n` paints
            // nothing, so it uses none. A hit path is removed whole (F-008), pattern and all.
            let o = op.op.as_slice();
            let strokes = matches!(o, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
            let fills = matches!(o, b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*");
            uses_patterns(&mut self.out, &self.gs, fills, strokes);
            piece.ops.extend(body);
            piece.ops.extend(pending);
            piece.ops.push(op);
            return;
        }
        let b = bbox.unwrap_or_default();
        // In a soft mask's group the path shapes the mask wherever it reaches: removed whole, it
        // would change what the mask lets paint outside the mark too, so the page is refused
        // unless all of it that can show is under a mark, as for an image there (#7884).
        if scope.in_mask && !scope.paint_covered(b) {
            // A fill of rectangles is cut instead: what of it lies under a mark goes, and the
            // rest keeps shaping the mask as before.
            let cut = if clips { None } else { cut_rectangles(&body, &op.op, &self.gs.ctm, scope.rects, &mut scope.cut_room) };
            let Some(cut) = cut else {
                self.out.error.get_or_insert(RedactError::Refused(
                    "a path in a soft mask's group reaches past a mark and isn't a filled rectangle that can be cut around it (or the page's cuts would make too many pieces or take too much work, or pieces its operands can't write close enough to the mark); removing it would change the mask outside the mark".into(),
                ));
                piece.ops.extend(body);
                piece.ops.extend(pending);
                piece.ops.push(op);
                return;
            };
            // No rectangle of it comes near a mark: it stays as written.
            let Some(pieces) = cut else {
                uses_patterns(&mut self.out, &self.gs, true, false);
                piece.ops.extend(body);
                piece.ops.extend(pending);
                piece.ops.push(op);
                return;
            };
            piece.changed = true;
            scope.report.paths_removed += 1;
            if pieces.is_empty() {
                piece.ops.extend(pending);
            } else {
                // What is left still paints, with whatever pattern it did.
                uses_patterns(&mut self.out, &self.gs, true, false);
                piece.ops.extend(pieces);
                piece.ops.extend(pending);
                piece.ops.push(op);
            }
            return;
        }
        piece.changed = true;
        scope.report.paths_removed += 1;
        // In a soft mask's group only the part that can show had to be under a mark: there too
        // the clip lets nothing through that shows anywhere else, and the paint after it must stay
        // hidden outside the mark as it was (#7884).
        if clips && (scope.in_mask || scope.covered(path_box.unwrap_or(b))) {
            // Everything this clip lets through is under a mark, so an empty clip hides the same
            // content. The original outline is confidential and must not stay in the stream.
            piece.ops.extend(pending);
            for o in ["re", "W", "n"] {
                let operands = if o == "re" { vec![num(0.0); 4] } else { vec![] };
                piece.ops.push(Op::new(o, operands));
            }
        } else {
            piece.ops.extend(pending);
        }
        // Partial vector redaction must not retain underlying drawing commands
        // behind clipping (F-008). Refuse partial clip retention and remove the path.
    }

    /// Content that saves the graphics state deeper than the stack is kept: Apply refuses the
    /// page, and the scans count it, as for a form whose `/Matrix` can't be read.
    fn stack_too_deep(&mut self, scope: &mut Scope<'_>) {
        if std::mem::replace(&mut self.too_deep, true) {
            return;
        }
        if scope.mode == Mode::Apply {
            self.out.error.get_or_insert_with(|| {
                RedactError::Refused(format!(
                    "the content saves the graphics state more than {} levels deep, so what it draws can't be followed",
                    crate::verify::limits::MAX_GS_STACK
                ))
            });
        } else if scope.everywhere() {
            scope.layer_blocks += 1;
        } else {
            self.out.residue += 1;
        }
    }

    fn graphics_state(&mut self, doc: &Document, scope: &mut Scope<'_>, op: &Op) {
        let last = op.nums::<1>().map(|[v]| v);
        match op.op.as_slice() {
            // Each saved state is a copy of the whole state: the stack is bounded, as the proof's
            // and the renderer's are, and content that goes deeper fails closed (#10335).
            b"q" if self.stack.len() >= crate::verify::limits::MAX_GS_STACK => self.stack_too_deep(scope),
            b"q" => self.stack.push((self.gs.clone(), self.tm, self.tlm)),
            b"Q" => {
                if let Some((g, m, lm)) = self.stack.pop() {
                    (self.gs, self.tm, self.tlm) = (g, m, lm);
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    self.gs.ctm = Matrix(m).then(&self.gs.ctm);
                }
            }
            b"Tf" => self.select_font(doc, scope, op),
            // The operand before the operator, as the renderer reads it: `1 12 w` is a width of 12.
            b"w" => self.gs.line_width = last.unwrap_or(self.gs.line_width),
            b"M" => self.gs.miter_limit = last.unwrap_or(self.gs.miter_limit),
            b"j" => self.gs.line_join = last.map_or(self.gs.line_join, |j| j as i64),
            b"J" => self.gs.line_cap = last.map_or(self.gs.line_cap, |j| j as i64),
            _ => {
                if let Some((font, vertical, size, glyph_shift)) =
                    op.last_name().and_then(|n| extgstate_font(doc, scope, &self.ext_gstates, n, &self.fallback))
                {
                    (self.gs.font, self.gs.vertical, self.gs.size, self.gs.glyph_shift) = (font, vertical, size, glyph_shift);
                    self.gs.no_font = false;
                    // As for `Tf`: a Type 3 font without /Resources paints through this scope's.
                    self.gs.type3_inherits = op.last_name().is_some_and(|n| extgstate_type3_inherits(doc, &self.ext_gstates, n));
                }
                if let Some(state) = op.name(0).and_then(|n| self.ext_gstates.get(n)).and_then(|s| doc.resolve(s).as_dict().cloned()) {
                    let num = |key: &[u8]| state.get(key).and_then(|v| doc.resolve(v).as_f64());
                    self.gs.line_width = num(b"LW").unwrap_or(self.gs.line_width);
                    self.gs.miter_limit = num(b"ML").unwrap_or(self.gs.miter_limit);
                    self.gs.line_join = num(b"LJ").map_or(self.gs.line_join, |j| j as i64);
                    self.gs.line_cap = num(b"LC").map_or(self.gs.line_cap, |j| j as i64);
                }
            }
        }
    }

    fn select_font(&mut self, doc: &Document, scope: &mut Scope<'_>, op: &Op) {
        // `/F1 12 Tf` takes its last two operands, as the renderer does: a surplus before them
        // is ignored, not read in their place.
        self.gs.size = op.nums::<1>().map_or(self.gs.size, |[size]| size);
        let Some(name) = op.operands.len().checked_sub(2).and_then(|i| op.name(i)) else { return };
        self.gs.no_font = false;
        (self.gs.font, self.gs.vertical, self.gs.type3_inherits, self.gs.glyph_shift) = match scope.fonts.get(name) {
            Some(f) => f.clone(),
            None => {
                let font_dict = self.fonts_res.get(name).and_then(|f| doc.resolve(f).as_dict().cloned());
                let m = font_dict.as_ref().map_or_else(|| self.fallback.clone(), |d| Rc::new(Metrics::from_dict(doc, d)));
                let f = (
                    m,
                    font_dict.as_ref().is_some_and(|d| is_vertical(doc, d)),
                    font_dict.as_ref().is_some_and(|d| type3_without_resources(doc, d)),
                    font_dict.as_ref().and_then(|d| type3_glyph_shift(doc, d)),
                );
                scope.fonts.insert(name.to_vec(), f.clone());
                f
            }
        };
    }

    /// Text state and text-positioning operators.
    fn text_state(&mut self, op: &Op) {
        let gs = &mut self.gs;
        // The operand immediately before the operator, as the renderer reads it: surplus operands
        // before it must not move where glyphs are placed (`1 50 Ts` raises text by 50, not 1).
        let last = op.nums::<1>().map(|[v]| v);
        match op.op.as_slice() {
            b"BT" => {
                self.clip_removed = false;
                self.clip_kept = false;
                self.tm = Matrix::IDENTITY;
                self.tlm = Matrix::IDENTITY;
            }
            b"Tc" => gs.char_spacing = last.unwrap_or(0.0),
            b"Tw" => gs.word_spacing = last.unwrap_or(0.0),
            b"Tz" => gs.scale = last.unwrap_or(100.0) / 100.0,
            b"TL" => gs.leading = last.unwrap_or(0.0),
            b"Ts" => gs.rise = last.unwrap_or(0.0),
            b"Tr" => gs.render_mode = last.unwrap_or(0.0) as i64,
            b"Td" | b"TD" => {
                if let Some([x, y]) = op.nums::<2>() {
                    if op.is("TD") {
                        gs.leading = -y;
                    }
                    self.tlm = Matrix::translate(x, y).then(&self.tlm);
                    self.tm = self.tlm;
                }
            }
            b"Tm" => {
                if let Some(m) = op.nums::<6>() {
                    self.tlm = Matrix(m);
                    self.tm = self.tlm;
                }
            }
            _ => {
                self.tlm = Matrix::translate(0.0, -gs.leading).then(&self.tlm);
                self.tm = self.tlm;
            }
        }
    }

    /// `Tj`, `TJ`, `'` and `"`: glyphs under a region are cut out (or counted, when verifying).
    fn show_text(&mut self, scope: &mut Scope<'_>, op: Op, piece: &mut Piece) -> Option<Op> {
        // Text paints with the fill pattern, and with the stroke pattern in the stroking render
        // modes. Mode 3 paints nothing and mode 7 only clips.
        let mode = self.gs.render_mode;
        uses_patterns(&mut self.out, &self.gs, matches!(mode, 0 | 2 | 4 | 6), matches!(mode, 1 | 2 | 5 | 6));
        // A Type 3 glyph without resources of its own paints through this scope's: keep every
        // pattern it could select, as with a form that has no /Resources.
        if self.gs.type3_inherits {
            self.out.patterns_painted.extend(self.patterns.iter().cloned());
            self.out.keeps_all_patterns = true;
        }
        let o = op.op.as_slice();
        if o == b"\"" {
            // `aw ac string "`: the two numbers before the string, whatever surplus precedes them.
            let at = |back: usize| op.operands.len().checked_sub(back).and_then(|i| op.num(i));
            self.gs.word_spacing = at(3).unwrap_or(self.gs.word_spacing);
            self.gs.char_spacing = at(2).unwrap_or(self.gs.char_spacing);
        }
        if matches!(o, b"'" | b"\"") {
            self.tlm = Matrix::translate(0.0, -self.gs.leading).then(&self.tlm);
            self.tm = self.tlm;
        }
        let items: Vec<Object> = match o {
            // A surplus array (`[(A)] [(B)] TJ`) is malformed, but the operator still
            // takes the one immediately before it, as the renderer and every other
            // reader here do (#3569), so a redaction search matches what is drawn.
            b"TJ" => op.operands.last().and_then(Object::as_array).cloned().unwrap_or_default(),
            _ => op.operands.last().cloned().into_iter().collect(),
        };
        // Vertical-writing text is laid out horizontally by `show`, so its glyphs are
        // never matched against a region, nor told to lie off the page. Rather than ship a
        // document whose vertical text was silently left under a mark (or off the page while
        // sanitizing hidden text), record it so apply and sanitizing can fail closed.
        // (Full vertical-text removal is a future enhancement.)
        if self.gs.vertical
            && (scope.hidden_text.is_some() || (scope.mode == Mode::Apply && !scope.rects.is_empty()))
            && items.iter().any(|o| matches!(o, Object::String(s) if !s.bytes.is_empty()))
        {
            self.out.vertical = true;
        }
        // A soft mask's group starts with no font, and shows nothing until it selects one. A
        // viewer that lets the group inherit the page's font draws such text where it can't be
        // told: under a mark, apply refuses the page and verifying counts it (#7884).
        if scope.in_mask && self.gs.no_font && !scope.rects.is_empty() && items.iter().any(|o| matches!(o, Object::String(s) if !s.bytes.is_empty()))
        {
            if scope.mode == Mode::Apply {
                self.out.error.get_or_insert(RedactError::Refused(
                    "a soft mask's group under a mark shows text before selecting a font, so where it lands can't be told".into(),
                ));
            } else {
                self.out.residue += 1;
            }
            return Some(op);
        }
        if self.gs.font.codespaces_dropped
            && scope.mode == Mode::Apply
            && scope.hidden_text.is_none()
            && !scope.rects.is_empty()
            && items.iter().any(|o| matches!(o, Object::String(s) if !s.bytes.is_empty()))
        {
            self.out.dropped_codes = true;
        }
        let (new_items, removed) = show(scope, &self.gs, &mut self.tm, &items);
        if (4..=7).contains(&mode) {
            self.clip_removed |= removed > 0 && !self.gs.font.type3;
            self.clip_kept |= !self.gs.font.type3 && shows_an_outline(&self.gs.font, &new_items);
        }
        if removed == 0 {
            return Some(op);
        }
        if scope.mode == Mode::Verify {
            self.out.residue += removed;
            return Some(op);
        }
        piece.changed = true;
        scope.report.glyphs += removed;
        match op.op.as_slice() {
            b"\"" => {
                piece.ops.push(Op::new("Tw", vec![num(self.gs.word_spacing)]));
                piece.ops.push(Op::new("Tc", vec![num(self.gs.char_spacing)]));
                piece.ops.push(Op::new("T*", vec![]));
            }
            b"'" => piece.ops.push(Op::new("T*", vec![])),
            _ => {}
        }
        piece.ops.push(Op::new("TJ", vec![Object::Array(new_items)]));
        None
    }

    /// An inline image under a region is removed (or counted, when verifying). In a soft mask's
    /// group, one that reaches past the marks where it can show refuses the page instead, as an
    /// image XObject that can't be cleared does: removing it would change the mask there (#7884).
    fn inline_image(gs: &Gs, scope: &mut Scope<'_>, out: &mut Output, op: Op, piece: &mut Piece) -> Option<Op> {
        // An image mask paints with the fill colour, pattern included.
        uses_patterns(out, gs, true, false);
        let b = gs.ctm.bbox([0.0, 0.0, 1.0, 1.0]);
        if !scope.hits(b) {
            return Some(op);
        }
        if scope.mode == Mode::Verify {
            out.residue += 1;
            return Some(op);
        }
        if scope.in_mask && !scope.paint_covered(b) {
            out.error = Some(RedactError::Refused(
                "an inline image in a soft mask's group under a mark can't be cleared, and removing it would change the mask outside the mark".into(),
            ));
            return Some(op);
        }
        scope.report.images_removed += 1;
        piece.changed = true;
        None
    }

    /// A shading fills the current clip: the regions are clipped out. Removing hidden content has
    /// no regions, so the shading and its name stay as they are.
    fn shading(gs: &Gs, scope: &Scope<'_>, clipped: &mut HashSet<usize>, op: Op, piece: &mut Piece) -> Option<Op> {
        let Some(c) = clip_out(scope.rects, &gs.ctm, [-1e6, -1e6, 1e6, 1e6]).filter(|c| !c.is_empty()) else { return Some(op) };
        piece.changed = true;
        clipped.insert(op.span.start);
        piece.ops.push(Op::new("q", vec![]));
        piece.ops.extend(c);
        piece.ops.push(op);
        piece.ops.push(Op::new("Q", vec![]));
        None
    }

    fn draw_xobject(&mut self, doc: &mut Document, scope: &mut Scope<'_>, resources: &Dict, op: Op, piece: &mut Piece) -> Option<Op> {
        // An image mask paints with the fill colour, and a form's content is interpreted with a
        // graphics state of its own, so a pattern it inherits from here is never recorded inside it.
        uses_patterns(&mut self.out, &self.gs, true, true);
        let Some(new) = xobject(doc, scope, &op, &self.gs, resources, &mut self.xobjects, &mut self.out) else { return Some(op) };
        piece.changed = true;
        piece.ops.extend(new);
        None
    }

    /// `gs` with an ExtGState whose soft mask has a group (`/SMask /G`): the group is a form drawn
    /// in the coordinates in force at the `gs` (ISO 32000-2 §11.6.5.2), and what it draws shows
    /// through what the mask lets paint, text included (#7884). It is walked as a form drawn here
    /// would be, so verification counts what of it lies under a mark, and apply points the
    /// operator at a copy of the ExtGState whose group is the rewritten copy, leaving the original
    /// for other pages and placements. A group apply can't read would go, which would leave the
    /// mask without its group, and an image in it that can't be cleared would go too, changing the
    /// mask far outside the mark; the page is refused instead.
    fn soft_mask(&mut self, doc: &mut Document, scope: &mut Scope<'_>, resources: &Dict, mut op: Op, piece: &mut Piece) -> Op {
        // Sanitizing walks for hidden content of its own; only the marks are looked for here.
        if scope.everywhere() || scope.rects.is_empty() {
            return op;
        }
        let Some(name) = op.last_name().map(<[u8]>::to_vec) else { return op };
        let Some(state) = self.ext_gstates.get(&name).and_then(|s| doc.resolve(s).as_dict().cloned()) else { return op };
        let Some(mut mask) = state.get(b"SMask").and_then(|m| doc.resolve(m).as_dict().cloned()) else { return op };
        let Some(named) = mask.get(b"G").and_then(Object::as_ref) else { return op };
        // The group may be named through objects that are nothing but a reference to the next, as
        // the renderer follows them. One past the hops followed isn't drawn, but its content stays
        // in the file unread: apply refuses the page, and verifying counts it.
        let Some(group) = prune::referent(doc, named) else {
            if scope.mode == Mode::Apply {
                self.out.error.get_or_insert(RedactError::Refused(
                    "a soft mask's group is named through too many references to be read, so what it draws can't be removed".into(),
                ));
            } else {
                self.out.residue += 1;
            }
            return op;
        };
        // The group drawn under a name of its own, so the form walk reads it as any `Do` it meets.
        const GROUP: &[u8] = b"PCSoftMaskGroup";
        let mut held = Dict::new();
        held.set(GROUP.to_vec(), Object::Ref(group));
        let draw = Op::new("Do", vec![Object::Name(GROUP.to_vec())]);
        let mut inner = Output::default();
        let shows = mask_shows(doc, group, &self.gs.ctm, scope.mask_shows.or(scope.page_box));
        let outer = (std::mem::replace(&mut scope.in_mask, true), std::mem::replace(&mut scope.mask_shows, shows));
        // Unlike a form drawn with `Do`, the group starts from the initial graphics state, text
        // state included, at the CTM in force at the `gs`, as the renderer draws it: text rise or
        // spacing set on the page before the `gs` doesn't move the group's text.
        let walked = xobject(doc, scope, &draw, &Gs::initial(self.gs.ctm), resources, &mut held, &mut inner);
        (scope.in_mask, scope.mask_shows) = outer;
        // What the walk found, as for a form; the new XObject name is not this scope's.
        self.out.residue += inner.residue;
        self.out.vertical |= inner.vertical;
        self.out.dropped_codes |= inner.dropped_codes;
        self.out.ambiguous |= inner.ambiguous;
        self.out.unparsed |= inner.unparsed;
        self.out.keeps_all_patterns |= inner.keeps_all_patterns;
        self.out.patterns_painted.extend(inner.patterns_painted);
        self.out.doomed.extend(inner.doomed);
        self.out.mask_groups.extend(inner.mask_groups);
        self.out.retired_properties.extend(inner.retired_properties);
        self.out.tag_changes.extend(inner.tag_changes);
        self.out.error = inner.error.or(self.out.error.take());
        // A group under a mark that can't be read refuses the page below; verifying, it may remain.
        if inner.unread_form {
            self.out.residue += 1;
        }
        // Untouched: no mark meets the group, nothing in it changed, or only verifying.
        let Some(drawn) = walked else { return op };
        let Some(rewritten) = drawn.as_ref().and_then(Op::last_name).and_then(|n| held.get(n)).and_then(Object::as_ref) else {
            self.out
                .error
                .get_or_insert(RedactError::Refused("a soft mask's group under a mark can't be read, so what it draws can't be removed".into()));
            return op;
        };
        mask.set(b"G".to_vec(), Object::Ref(rewritten));
        self.out.mask_groups.push(group);
        let mut copy = state;
        copy.set(b"SMask".to_vec(), Object::Dict(mask));
        let fresh = fresh_name(scope, &self.ext_gstates);
        self.ext_gstates.set(fresh.clone(), Object::Dict(copy.clone()));
        self.out.ext_gstates.push((fresh.clone(), Object::Dict(copy)));
        self.out.replaced_gstates.push(name);
        if let Some(last) = op.operands.last_mut() {
            *last = Object::Name(fresh);
        }
        piece.changed = true;
        op
    }
}

/// What a rewrite replaced among the ExtGStates of one scope (#7884).
pub(crate) struct Replaced<'a> {
    /// The copies it made, whose soft mask's group is the rewritten one, as (name, state).
    pub added: &'a [(Vec<u8>, Object)],
    /// The names a `gs` now selects a copy in place of.
    pub names: &'a [Vec<u8>],
    /// Original groups and forms the rewrite replaced: a state any of them is the soft mask's group
    /// of goes too, under whatever name, when nothing selects it.
    pub originals: &'a HashSet<ObjRef>,
}

/// Lists in `res` the ExtGState copies a rewrite made, and drops the originals they replaced, and
/// any other state whose soft mask's group is one of `originals`, that `content`, and the forms
/// without resources of their own it draws, no longer select: an original's soft-mask group still
/// holds what was removed (#7884), and a full save keeps whatever is still listed.
pub(crate) fn install_ext_gstates(
    doc: &Document,
    budget: &mut DecodeBudget,
    res: &mut Dict,
    replaced: &Replaced<'_>,
    content: &[Vec<u8>],
) -> Result<(), RedactError> {
    let masked = res_dict(doc, res, b"ExtGState").iter().any(|(_, v)| prune::masks_with(doc, v, replaced.originals));
    if replaced.added.is_empty() && !masked {
        return Ok(());
    }
    let selected = prune::selected_states(doc, budget, res, content)?;
    let mut states = res_dict(doc, res, b"ExtGState");
    for (name, state) in replaced.added {
        states.set(name.clone(), state.clone());
    }
    for name in replaced.names.iter().filter(|n| !selected.contains(*n)) {
        states.remove(name);
    }
    res.set(b"ExtGState".to_vec(), Object::Dict(states));
    prune::drop_doomed_states(doc, res, replaced.originals, &selected);
    Ok(())
}

/// Strip `/ActualText` (and `/Alt`, `/E`, `/T`) from the marked content around anything redaction
/// removed, changed or `clipped`: the words they name may be among what is gone.
fn clean_replacements(
    doc: &Document,
    resources: &Dict,
    original: &[Op],
    clipped: &HashSet<usize>,
    processed: &mut [(Vec<Op>, bool)],
    report: &mut Report,
) {
    let originals: HashMap<usize, &Op> = original.iter().map(|op| (op.span.start, op)).collect();
    let unchanged: HashSet<usize> =
        processed.iter().flat_map(|(ops, _)| ops).filter(|op| originals.get(&op.span.start) == Some(op)).map(|op| op.span.start).collect();
    let mut stack = Vec::new();
    let mut affected = HashSet::new();
    for op in original {
        match op.op.as_slice() {
            b"BDC" | b"BMC" => stack.push(op.span.start),
            b"EMC" => {
                stack.pop();
            }
            // A scope joins `affected` only with every scope around it, so once the innermost one
            // is in, the rest are too: deep nesting over many changed ops stays linear.
            _ if (!unchanged.contains(&op.span.start) || clipped.contains(&op.span.start))
                && stack.last().is_some_and(|top| !affected.contains(top)) =>
            {
                affected.extend(stack.iter().copied())
            }
            _ => {}
        }
    }
    let properties = res_dict(doc, resources, b"Properties");
    for (ops, changed) in processed {
        for op in ops {
            if !op.is("BDC") || !affected.contains(&op.span.start) {
                continue;
            }
            // The property list is the last operand, as the renderer reads it.
            let property = match op.back(0) {
                Some(Object::Name(name)) => properties.get(name).map(|p| doc.resolve(p)),
                Some(p) => Some(doc.resolve(p)),
                None => None,
            };
            if let Some(mut dict) = property.and_then(|p| p.as_dict().cloned()) {
                let mut stripped = false;
                for key in [&b"ActualText"[..], b"Alt", b"E", b"T"] {
                    stripped |= dict.remove(key).is_some();
                }
                if stripped && let Some(property) = op.operands.last_mut() {
                    *property = Object::Dict(dict);
                    *changed = true;
                    report.replacement_text += 1;
                }
            }
        }
    }
}

/// Lay out a shown string (or `TJ` array) glyph by glyph, advancing `tm`. Returns the `TJ`
/// items with the glyphs under a region replaced by displacements, and how many were removed.
/// In apply mode the runs removed under each region are also handed to `scope.removed`.
/// Whether the strings of a show's `items` hold a glyph that can have an outline: one whose text isn't known, or is
/// something other than white space. A space adds nothing to a text clip, so a clipping show that keeps only spaces
/// keeps no clip, and the text object still needs its empty one (#10307).
fn shows_an_outline(font: &Metrics, items: &[Object]) -> bool {
    items.iter().any(|item| match item {
        Object::String(s) => font
            .codes(&s.bytes)
            .into_iter()
            .any(|(code, _)| font.text_of(code).is_none_or(|text| text.is_empty() || !text.chars().all(char::is_whitespace))),
        _ => false,
    })
}

fn show(scope: &mut Scope<'_>, gs: &Gs, tm: &mut Matrix, items: &[Object]) -> (Vec<Object>, usize) {
    let f = &gs.font;
    let size = gs.size;
    let mut out: Vec<Object> = Vec::new();
    let mut removed = 0;
    scope.shown += 1;
    let op = scope.shown;
    let push_num = |out: &mut Vec<Object>, v: f64| {
        if v == 0.0 {
            return;
        }
        if let Some(last) = out.last_mut()
            && let Some(prev) = last.as_f64()
        {
            *last = num(prev + v);
            return;
        }
        out.push(num(v));
    };
    for (place, item) in items.iter().enumerate() {
        match item {
            Object::String(s) => {
                let bytes = &s.bytes;
                let mut glyphs = Vec::new();
                let mut pos = 0;
                for (code, len) in f.codes(bytes) {
                    let w0 = f.width(code);
                    let spacing = gs.char_spacing + if f.is_space(code, len) { gs.word_spacing } else { 0.0 };
                    let trm = Matrix([size * gs.scale, 0.0, 0.0, size, 0.0, gs.rise]).then(tm).then(&gs.ctm);
                    let metrics = trm.bbox([0.0, f.descent, w0, f.ascent]);
                    // A Type 3 glyph paints where its whole font matrix puts it: the metrics' box moved
                    // by the matrix's skew and translation. The union covers both positions, and the
                    // moved box is kept on its own so it can be tested separately.
                    let type3 = gs.glyph_shift.map(|g| g.then(&trm).bbox([0.0, f.descent, w0, f.ascent]));
                    let b = type3.map_or(metrics, |p| [metrics[0].min(p[0]), metrics[1].min(p[1]), metrics[2].max(p[2]), metrics[3].max(p[3])]);
                    let origin = trm.apply(0.0, 0.0);
                    let advance = w0 * size + spacing;
                    let mut rects = Vec::new();
                    let hit = match scope.hidden_text {
                        // Invisible (Tr 3) and clip-only (Tr 7) text, or text wholly off the page.
                        Some(page) => {
                            let degenerate = b[2] - b[0] < 0.01 && b[3] - b[1] < 0.01;
                            matches!(gs.render_mode, 3 | 7) || !(overlaps(page, b, 0.0) || degenerate)
                        }
                        None => {
                            // The union box, the metrics box and the moved Type 3 box each get their own overlap
                            // threshold, which is set by the box's size: a narrow glyph's own box can be hit where the
                            // union's larger threshold would let a mark pass.
                            rects = scope.glyph_rects(b, origin);
                            rects.extend(scope.glyph_rects(metrics, origin));
                            rects.extend(type3.into_iter().flat_map(|p| scope.glyph_rects(p, origin)));
                            rects.sort_unstable();
                            rects.dedup();
                            !rects.is_empty()
                        }
                    };
                    if scope.mode == Mode::Apply && scope.hidden_text.is_none() {
                        if hit {
                            // The glyph ends after its character and word spacing, in `trm`'s
                            // units (the size is in `trm`), so letter-spaced text stays one word.
                            let spaced = if size != 0.0 { w0 + spacing / size } else { w0 };
                            let end = trm.apply(spaced, 0.0);
                            let top = trm.apply(0.0, 1.0);
                            let height = (top.0 - origin.0).hypot(top.1 - origin.1);
                            let text = f.text_of(code);
                            // A glyph whose text isn't known could stand for anything in the
                            // metadata, so the metadata check can't rely on the text it has
                            // (review on #2539): it fails closed, as for text it couldn't keep.
                            if text.is_none() || f.text_is_guess(code) {
                                scope.removed_cut = true;
                            }
                            scope.removed(text.as_deref().unwrap_or(""), origin, end, height);
                        } else {
                            scope.flush();
                        }
                    }
                    glyphs.push(Glyph { bytes: pos..pos + len, advance, hit, rects });
                    *tm = Matrix::translate(advance * gs.scale, 0.0).then(tm);
                    pos += len;
                }
                if scope.mode == Mode::Apply
                    && let Some(sink) = scope.removed.as_mut()
                {
                    // Consecutive removed glyphs under one region are one run, recorded for
                    // every region the glyphs lie under: overlapping marks each account for
                    // their own share of what was cut.
                    let mut under: Vec<usize> = glyphs.iter().flat_map(|g| g.rects.iter().copied()).collect();
                    under.sort_unstable();
                    under.dedup();
                    for r in under {
                        let mut k = 0;
                        while let Some(g) = glyphs.get(k) {
                            if !g.rects.contains(&r) {
                                k += 1;
                                continue;
                            }
                            let mut end = k;
                            while glyphs.get(end + 1).is_some_and(|n| n.rects.contains(&r)) {
                                end += 1;
                            }
                            let span = g.bytes.start..glyphs.get(end).map_or(g.bytes.end, |l| l.bytes.end);
                            let at = (place, span.start);
                            let raw = bytes.get(span).unwrap_or_default().to_vec();
                            sink.push(Removed { rect: r, text: f.decode(&raw), raw, codes: end - k + 1, op, at });
                            k = end + 1;
                        }
                    }
                }
                let mut run: Vec<u8> = Vec::new();
                for g in &glyphs {
                    if g.hit {
                        removed += 1;
                        if !run.is_empty() {
                            out.push(string(std::mem::take(&mut run)));
                        }
                        // A TJ number moves by -n/1000 × size (× Th): the removed advance.
                        if size != 0.0 {
                            push_num(&mut out, -g.advance * 1000.0 / size);
                        }
                    } else {
                        run.extend_from_slice(&bytes[g.bytes.clone()]);
                    }
                }
                if !run.is_empty() {
                    out.push(string(run));
                }
            }
            other => {
                if let Some(v) = other.as_f64() {
                    *tm = Matrix::translate(-v / 1000.0 * size * gs.scale, 0.0).then(tm);
                    push_num(&mut out, v);
                }
            }
        }
    }
    (out, removed)
}

/// The content of form `s` (named `name`, object `r`) for [`xobject`], or what `xobject` returns
/// for a form it can't read: Apply refuses the page once the page's budget is spent and drops a
/// form that won't decode (refusing the page instead in a soft mask's group); the scans count a
/// form past the budget, and the hidden-information scans one that won't decode as well.
fn form_data(doc: &Document, scope: &mut Scope<'_>, s: &Stream, name: &[u8], r: ObjRef, out: &mut Output) -> Result<Vec<u8>, Option<Option<Op>>> {
    // Strict, like page content: a Form read only in part counts as undecodable. With its
    // `/DecodeParms` given by reference too, as the cleanups after the walk read it: read
    // without them, it looks empty and is left as it was, drawing whatever lies under a mark.
    let refused = scope.budget.refused();
    let entered = scope.budget.enter_form();
    let data = if entered {
        scope.budget.decode_strict(doc, s)
    } else {
        Err(CosError::Filter(format!("the page draws more than {MAX_PAGE_FORMS} form XObjects")))
    };
    match data {
        Ok(d) => Ok(d),
        // Past the page's budget nothing more is read: apply refuses the page, and
        // verification counts the form as content that may remain.
        Err(e) if scope.budget.exhausted() => {
            if scope.mode == Mode::Apply {
                // The budget spent says nothing of this form: it went past what the page
                // may read only where it was refused for that; one that doesn't decode
                // says why.
                let past = !entered || scope.budget.refused() > refused;
                out.error = Some(if past { RedactError::past_allowance(e) } else { e.into() });
            } else if scope.everywhere() {
                scope.layer_blocks += 1;
            } else {
                out.residue += 1;
            }
            Err(None)
        }
        // Dropped from a soft mask's group, it would change the mask outside the mark too (#7884).
        Err(_) if scope.mode == Mode::Apply && scope.in_mask => {
            out.error = Some(unread_in_mask());
            Err(None)
        }
        Err(_) if scope.mode == Mode::Apply => {
            scope.report.forms_removed += 1;
            scope.removed_cut = true;
            out.replaced.push(name.to_vec());
            out.doomed.push(r);
            Err(Some(None))
        }
        Err(_) => {
            // Apply drops an undecodable Form while sanitizing. Count it during Verify
            // so a zero-count preflight cannot leave its potentially hidden bytes behind.
            // A soft mask's group that draws it counts it too, however deep (#7884).
            out.unread_form = !scope.everywhere();
            if scope.everywhere() {
                scope.layer_blocks += 1;
            }
            Err(None)
        }
    }
}

/// The most rectangles one page's walk cuts soft masks' paths into ([`cut_rectangles`]), all its
/// paths together, so the pieces written stay bounded however many paths a group fills.
const MAX_CUT_PIECES: usize = 4096;

/// The most pieces one page's walk looks at while cutting soft masks' paths ([`subtract`]), all
/// its paths together: a fill the marks cover between them writes no piece, but cutting it around
/// each mark in turn still takes work.
const MAX_CUT_WORK: usize = 1 << 22;

/// What one page's walk has left for cutting soft masks' paths: pieces to write
/// ([`MAX_CUT_PIECES`]) and pieces to look at ([`MAX_CUT_WORK`]).
struct CutRoom {
    pieces: usize,
    work: usize,
}

/// The widest margin, in points on the page, [`cut_rectangles`] grows the marks by on either axis
/// to keep its rounded pieces out of them: a CTM that magnifies a rectangle's operands more than
/// about 5,000 times would make it drop more than this of the fill outside the marks.
const MAX_CUT_MARGIN: f64 = 1.0;

/// A path in a soft mask's group cut along the marks (#7884): the path construction that draws
/// what of it lies outside every mark, for its painting operator `paint` to fill as before, or
/// `Some(None)` when no rectangle of it comes near a mark and it stays as written.
/// Only a fill of rectangles (`re`) drawn where the CTM keeps the axes is cut: each that comes
/// near a mark becomes the axis-aligned pieces of it the marks leave, in the path's own space,
/// each drawn the same way round as the rectangle was; the rest stay as written. The marks are
/// grown on each page axis by a margin the operands' rounding along it (`num`, a ten-thousandth
/// in the path's space) can't cross, each edge of a piece is rounded once so neighbouring pieces
/// share it, and each piece is measured again as written. Anything else is `None`: a line or
/// curve, a stroke, a rotated or skewed CTM, a rectangle with no area near a mark (a viewer may
/// paint it as a hairline), one whose box isn't finite, a margin past [`MAX_CUT_MARGIN`], a
/// piece that rounds to nothing as written, a piece that would still meet a mark, rectangles
/// whose overlaps the fill would not paint once (an even-odd fill of more than one, or a nonzero
/// fill of rectangles drawn opposite ways round, which cancel), or pieces or work past what `room`
/// has left.
fn cut_rectangles(body: &[Op], paint: &[u8], ctm: &Matrix, marks: &[[f64; 4]], room: &mut CutRoom) -> Option<Option<Vec<Op>>> {
    if !matches!(paint, b"f" | b"F" | b"f*") {
        return None;
    }
    let m = ctm.0;
    let keeps_axes = (m[1] == 0.0 && m[2] == 0.0 && m[0] != 0.0 && m[3] != 0.0) || (m[0] == 0.0 && m[3] == 0.0 && m[1] != 0.0 && m[2] != 0.0);
    if !keeps_axes || !m.iter().all(|v| v.is_finite()) {
        return None;
    }
    let back = ctm.invert()?;
    // A margin on each page axis the rounding of the pieces' operands can't cross back into a
    // mark: the operand that moves page x is scaled by `m[0]` (or `m[2]` when the axes swap), and
    // the one that moves page y by `m[3]` (or `m[1]`).
    let (mx, my) = (1e-3 + 2e-4 * m[0].abs().max(m[2].abs()), 1e-3 + 2e-4 * m[1].abs().max(m[3].abs()));
    let marks: Vec<[f64; 4]> = marks.iter().map(|r| [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])]).collect();
    let grown: Vec<[f64; 4]> = marks.iter().map(|r| [r[0] - mx, r[1] - my, r[2] + mx, r[3] + my]).collect();
    // What meets half the margin is cut; what doesn't, nothing of the cut would reach.
    let near = |b: [f64; 4]| {
        let (hx, hy) = (mx / 2.0, my / 2.0);
        marks.iter().any(|r| b[0] <= r[2] + hx && r[0] - hx <= b[2] && b[1] <= r[3] + hy && r[1] - hy <= b[3])
    };
    let rounded = |v: f64| num(v).as_f64().unwrap_or(v);
    let mut out = Vec::with_capacity(body.len());
    let mut turns = HashSet::new();
    let mut areas = 0;
    let mut cut = false;
    for op in body {
        if !op.is("re") {
            return None;
        }
        let [x, y, w, h] = op.nums::<4>()?;
        let b = ctm.bbox([x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)]);
        if ![x, y, w, h].iter().chain(&b).all(|v| v.is_finite()) {
            return None;
        }
        if w * h != 0.0 {
            turns.insert(w * h > 0.0);
            areas += 1;
        }
        if !near(b) {
            out.push(op.clone());
            continue;
        }
        // Past a point, the cut would drop that much of the fill outside the marks to clear them.
        if w * h == 0.0 || mx > MAX_CUT_MARGIN || my > MAX_CUT_MARGIN {
            return None;
        }
        cut = true;
        for p in subtract(b, &grown, room)? {
            let u = back.bbox(p);
            // Each edge rounded once, so neighbouring pieces write the same edge and no seam
            // opens between them.
            let (x0, y0, x1, y1) = (rounded(u[0]), rounded(u[1]), rounded(u[2]), rounded(u[3]));
            if x1 <= x0 || y1 <= y0 {
                // Thinner than the operands can say, though it covers some of the page outside
                // the marks: dropping it would change the mask there.
                return None;
            }
            let written = ctm.bbox([x0, y0, x1, y1]);
            if marks.iter().any(|r| written[0].max(r[0]) < written[2].min(r[2]) && written[1].max(r[1]) < written[3].min(r[3])) {
                return None;
            }
            room.pieces = room.pieces.checked_sub(1)?;
            // The way round `re` drew it, so the nonzero rule counts the pieces as it did.
            let (y, h) = if w * h > 0.0 { (y0, y1 - y0) } else { (y1, y0 - y1) };
            out.push(Op::new("re", vec![num(x0), num(y), num(x1 - x0), num(h)]));
        }
    }
    if turns.len() > 1 || paint == b"f*" && areas > 1 {
        return None;
    }
    Some(cut.then_some(out))
}

/// What of rectangle `r` lies outside every one of `marks`, as at most `room.pieces` disjoint
/// rectangles, each piece looked at charged to `room.work` (`None` past either).
fn subtract(r: [f64; 4], marks: &[[f64; 4]], room: &mut CutRoom) -> Option<Vec<[f64; 4]>> {
    let limit = room.pieces;
    let mut left = vec![r];
    for m in marks {
        let mut next = Vec::with_capacity(left.len());
        for a in left {
            room.work = room.work.checked_sub(1)?;
            if m[0] >= a[2] || m[2] <= a[0] || m[1] >= a[3] || m[3] <= a[1] {
                next.push(a);
                continue;
            }
            let (y0, y1) = (a[1].max(m[1]), a[3].min(m[3]));
            let parts = [[a[0], a[1], a[2], m[1]], [a[0], m[3], a[2], a[3]], [a[0], y0, m[0], y1], [m[2], y0, a[2], y1]];
            next.extend(parts.into_iter().filter(|p| p[2] > p[0] && p[3] > p[1]));
            if next.len() > limit {
                return None;
            }
        }
        left = next;
    }
    Some(left)
}

/// Where a soft mask's `group`, drawn at `ctm`, can change what shows: `outer` (the page's visible
/// box, or the region of the group it is nested in) within the group's `/BBox`, outside which the
/// mask is its backdrop whatever the group draws. A `/Matrix` or `/BBox` that can't be read leaves
/// `outer`; `None` when neither is known.
fn mask_shows(doc: &Document, group: ObjRef, ctm: &Matrix, outer: Option<[f64; 4]>) -> Option<[f64; 4]> {
    let obj = doc.get(group);
    let own = match &*obj {
        Object::Stream(s) => match (crate::verify::matrix_of(doc, &s.dict), crate::verify::bbox_of(doc, &s.dict)) {
            (Ok(m), Ok(Some(b))) => Some(m.then(ctm).bbox(b)),
            _ => None,
        },
        _ => None,
    };
    match (outer, own) {
        (Some(a), Some(b)) => Some([a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]),
        (a, b) => a.or(b),
    }
}

/// `Do` of an image, with the same return value as [`xobject`].
fn image_xobject(
    doc: &mut Document,
    scope: &mut Scope<'_>,
    r: ObjRef,
    name: Vec<u8>,
    gs: &Gs,
    xobjects: &mut Dict,
    out: &mut Output,
) -> Option<Option<Op>> {
    let obj = doc.get(r);
    let Object::Stream(s) = &*obj else { return None };
    let b = gs.ctm.bbox([0.0, 0.0, 1.0, 1.0]);
    if !scope.hits(b) || scope.mode == Mode::Verify {
        return None;
    }
    if scope.paint_covered(b) {
        scope.report.images_removed += 1;
        out.replaced.push(name);
        out.doomed.push(r);
        return Some(None);
    }
    match image::clear(doc, s, &gs.ctm, scope.rects, &mut *scope.images) {
        Ok(None) => None,
        // In a soft mask's group a cleared sample shapes the mask wherever it lies: one that
        // reaches past a mark would change it outside the mark too (#7884).
        Ok(Some(_)) if scope.in_mask && !image::cleared_samples_within(doc, s, &gs.ctm, scope.rects, |b| scope.paint_covered(b)) => {
            out.error = Some(RedactError::Refused(
                "an image in a soft mask's group reaches past a mark, and clearing the samples under it would change the mask outside the mark"
                    .into(),
            ));
            None
        }
        Ok(Some(new)) => {
            let nr = doc.add(Object::Stream(new));
            let n = fresh_name(scope, xobjects);
            xobjects.set(n.clone(), Object::Ref(nr));
            out.xobjects.push((n.clone(), nr));
            out.replaced.push(name);
            out.doomed.push(r);
            scope.report.images_cleared += 1;
            Some(Some(Op::new("Do", vec![Object::Name(n)])))
        }
        // In a soft mask's group the image shapes the mask wherever it lies, so dropping
        // it would change what the mask lets paint far outside the mark (#7884).
        Err(()) if scope.in_mask => {
            out.error = Some(RedactError::Refused(
                "an image in a soft mask's group under a mark can't be cleared, and removing it would change the mask outside the mark".into(),
            ));
            None
        }
        Err(()) => {
            scope.report.images_removed += 1;
            out.replaced.push(name);
            out.doomed.push(r);
            Some(None)
        }
    }
}

/// Apply met an XObject under a mark that it can't read (too deep, undecodable, or of no subtype
/// it reads) in a soft mask's group, or as the group itself: dropping it would change the mask,
/// and so what it lets paint, outside the mark too, so the page is refused instead (#7884).
fn unread_in_mask() -> RedactError {
    RedactError::Refused(
        "an XObject in a soft mask's group under a mark can't be read, and removing it would change the mask outside the mark".into(),
    )
}

/// `Do`: `None` = leave the operator alone; `Some(None)` = drop it; `Some(Some(op))` = replace it.
fn xobject(
    doc: &mut Document,
    scope: &mut Scope<'_>,
    op: &Op,
    gs: &Gs,
    resources: &Dict,
    xobjects: &mut Dict,
    out: &mut Output,
) -> Option<Option<Op>> {
    let name = op.last_name()?.to_vec();
    let r = xobjects.get(&name)?.as_ref()?;
    let obj = doc.get(r);
    let Object::Stream(s) = &*obj else { return None };
    // `/Subtype` may be written by reference, and the renderer follows it: an image named that way
    // is still drawn, so it must still be redacted (#6750).
    let subtype = s.dict.get(b"Subtype").map(|t| doc.resolve(t));
    match subtype.as_deref().and_then(Object::as_name) {
        _ if s.dict.get(b"OC").is_some_and(|oc| scope.xobject_layer_hidden(doc, r, oc)) => {
            // Verify mode must count hidden XObjects too: scan uses that count to decide
            // whether the HiddenLayers pass is necessary.
            scope.layer_blocks += 1;
            if scope.mode == Mode::Verify {
                return None;
            }
            out.replaced.push(name);
            out.doomed.push(r);
            Some(None)
        }
        Some(b"Image") => image_xobject(doc, scope, r, name, gs, xobjects, out),
        Some(b"Form") => {
            // Read as the proof reads it, entries by reference included: read as the identity, a
            // form moved onto a mark would be tested against the wrong place and never walked.
            let m = match crate::verify::matrix_of(doc, &s.dict) {
                Ok(m) => m,
                // Not six numbers given directly or through one reference. Removing hidden layers alone never asks where content lands, so
                // the form is walked as it stands.
                Err(()) if scope.everywhere() && scope.hidden_text.is_none() => Matrix::IDENTITY,
                // Otherwise where the form draws, and so whether it reaches a mark or leaves the
                // page, can't be told. Apply refuses the page, and the scans count it, as
                // `form_data` does for a form past the page's budget.
                Err(()) => {
                    if scope.mode == Mode::Apply {
                        out.error = Some(RedactError::Refused(
                            "a form XObject's /Matrix isn't six numbers given directly or through one reference, so where it draws can't be told"
                                .into(),
                        ));
                    } else if scope.everywhere() {
                        scope.layer_blocks += 1;
                    } else {
                        out.residue += 1;
                    }
                    return None;
                }
            };
            let fctm = m.then(&gs.ctm);
            let bbox = s.dict.get(b"BBox").and_then(|b| {
                let v: Vec<f64> = doc.resolve(b).as_array()?.iter().filter_map(Object::as_f64).collect();
                (v.len() == 4).then(|| [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])])
            });
            if let Some(bb) = bbox
                && !scope.everywhere()
                && !scope.hits(fctm.bbox(bb))
            {
                return None;
            }
            // Too deep: this form cannot be read, so it goes (Apply) or the page is left alone
            // (Verify), as a form that will not decode does. The page's decode budget, which
            // `form_data` reads within, is what keeps a fan-out or a cycle from costing 2^50 walks.
            if scope.depth >= MAX_DEPTH {
                if scope.mode == Mode::Verify {
                    // Sanitization removes a Form it cannot enter, so the verification scan
                    // must count that conservative removal or it may decide to skip the pass.
                    out.unread_form = !scope.everywhere();
                    if scope.everywhere() {
                        scope.layer_blocks += 1;
                    }
                    return None;
                }
                if scope.in_mask {
                    out.error = Some(unread_in_mask());
                    return None;
                }
                scope.report.forms_removed += 1;
                // Its text was never read, so the metadata check can't know what went with it.
                scope.removed_cut = true;
                out.replaced.push(name);
                out.doomed.push(r);
                return Some(None);
            }
            let data = match form_data(doc, scope, s, &name, r, out) {
                Ok(d) => d,
                Err(leave_or_drop) => return leave_or_drop,
            };
            let own = s.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned());
            let res = own.clone().unwrap_or_else(|| resources.clone());
            let saved_fonts = std::mem::take(&mut scope.fonts);
            let saved_gs_fonts = std::mem::take(&mut scope.gs_fonts);
            scope.depth += 1;
            let inner = process_from(doc, scope, std::slice::from_ref(&data), &res, Gs { ctm: fctm, ..gs.clone() });
            scope.depth -= 1;
            scope.fonts = saved_fonts;
            scope.gs_fonts = saved_gs_fonts;
            out.residue += inner.residue;
            out.vertical |= inner.vertical;
            out.dropped_codes |= inner.dropped_codes;
            out.ambiguous |= inner.ambiguous;
            out.unparsed |= inner.unparsed;
            // A form this one draws can't be read: a soft mask's group that draws this one counts
            // it, however deep (#7884).
            out.unread_form |= inner.unread_form;
            out.doomed.extend_from_slice(&inner.doomed);
            out.mask_groups.extend(inner.mask_groups);
            out.retired_properties.extend(inner.retired_properties);
            // A Type 3 glyph without resources shown inside the form may paint with the page's
            // patterns (the renderer resolves its names there), whether or not the form has
            // /Resources of its own.
            out.keeps_all_patterns |= inner.keeps_all_patterns;
            out.tag_changes.extend(inner.tag_changes);
            out.error = inner.error.or(out.error.take());
            // A form without /Resources of its own paints with its caller's patterns, so what it
            // still paints keeps the caller's entry. Only the painted side is passed up: a name
            // the form selected but no longer paints with is left for the caller to keep.
            if own.is_none() {
                out.patterns_painted.extend(inner.patterns_painted);
            }
            if scope.mode == Mode::Verify {
                return None;
            }
            let new_data = inner.streams.into_iter().next().flatten();
            if new_data.is_none() && inner.xobjects.is_empty() && inner.replaced.is_empty() {
                return None;
            }
            let mut dict = s.dict.clone();
            dict.remove(b"Length");
            // The form's own XMP packet describes it as it drew before, and may carry a thumbnail
            // of it (`xmp:Thumbnails`), as an image's may (#7981).
            dict.remove(b"Metadata");
            if new_data.is_some() {
                // As for page content streams: the source text of an added item (Edit ▸ Add
                // content) would keep what the rewrite removed.
                dict.remove(b"PCAdded");
            }
            let mut cleaned_res = res.clone();
            // Install rewritten nested forms before finding live property names: a new form may
            // still inherit its caller's resources, and its new Do name must resolve here.
            // `prune_form_resources` below then drops the XObjects this form no longer draws, the
            // ones it replaced among them, keeping those a form drawing through these resources
            // still draws.
            if !inner.xobjects.is_empty() {
                let mut xo = res_dict(doc, &cleaned_res, b"XObject");
                for (name, reference) in &inner.xobjects {
                    xo.set(name.clone(), Object::Ref(*reference));
                }
                cleaned_res.set(b"XObject".to_vec(), Object::Dict(xo));
            }
            if let Some(data) = &new_data {
                let content = std::slice::from_ref(data);
                match prune_properties(doc, &mut scope.budget, &mut cleaned_res, content) {
                    Ok(retired) => out.retired_properties.extend(retired),
                    Err(error) => {
                        out.error = Some(error);
                        return None;
                    }
                }
                if let Err(error) = prune_form_resources(doc, &mut scope.budget, &mut cleaned_res, content) {
                    out.error = Some(error);
                    return None;
                }
                // Without /Resources of its own the form is given a copy of its caller's, which may
                // list the state whose soft mask's group is this very form, or another original
                // this walk replaced (#7884): the copy must not keep the original reachable.
                let originals: HashSet<ObjRef> = inner.doomed.iter().copied().chain([r]).collect();
                let states = Replaced { added: &inner.ext_gstates, names: &inner.replaced_gstates, originals: &originals };
                if let Err(error) = install_ext_gstates(doc, &mut scope.budget, &mut cleaned_res, &states, content) {
                    out.error = Some(error);
                    return None;
                }
                // No page: annotation appearances draw through a page's resources, never through a
                // form's. The form's own soft masks are still counted.
                if let Err(error) = crate::type3::prune_type3_from_resources(doc, &mut scope.budget, &mut cleaned_res, content, None) {
                    out.error = Some(error);
                    return None;
                }
            }
            if cleaned_res != res {
                dict.set(b"Resources".to_vec(), Object::Dict(cleaned_res));
            }
            let (changed, empty) = tags::touched(doc, &res, &data, new_data.as_deref().unwrap_or(&data));
            let stream = match new_data {
                Some(d) => Stream::flate(dict, &d),
                None => Stream { dict, raw: s.raw.clone() },
            };
            let nr = doc.add(Object::Stream(stream));
            out.tag_changes.push((r, nr, changed, empty));
            let n = fresh_name(scope, xobjects);
            xobjects.set(n.clone(), Object::Ref(nr));
            out.xobjects.push((n.clone(), nr));
            out.replaced.push(name);
            out.doomed.push(r);
            scope.report.forms_rewritten += 1;
            Some(Some(Op::new("Do", vec![Object::Name(n)])))
        }
        // No `/Subtype`, or one the redactor does not read: what it draws is unknown, so a
        // placement under a mark fails closed. Apply removes it, as it does a form it cannot read,
        // and verification counts it as what may remain. Its place is the unit square an image
        // fills or, when it has a `/BBox`, the box a form would draw in: either one under a mark
        // counts. Both are read as the proof reads a form's, entries by reference included; a
        // `/Matrix` or `/BBox` that is present but malformed leaves its place unknown, so it counts
        // as under a mark rather than as outside every one. With no mark at all (Remove Hidden
        // Information reads hidden text and layers so), no place is under one, malformed or not.
        _ => {
            if scope.rects.is_empty() {
                return None;
            }
            let unit = gs.ctm.bbox([0.0, 0.0, 1.0, 1.0]);
            let framed = match (crate::verify::matrix_of(doc, &s.dict), crate::verify::bbox_of(doc, &s.dict)) {
                (Ok(m), Ok(bbox)) => bbox.is_some_and(|b| scope.hits(m.then(&gs.ctm).bbox(b))),
                _ => true,
            };
            if !scope.hits(unit) && !framed {
                return None;
            }
            if scope.mode == Mode::Verify {
                out.residue += 1;
                return None;
            }
            if scope.in_mask {
                out.error = Some(unread_in_mask());
                return None;
            }
            scope.report.forms_removed += 1;
            // Any text it held was never read, so the metadata check can't know what went with it.
            scope.removed_cut = true;
            out.replaced.push(name);
            out.doomed.push(r);
            Some(None)
        }
    }
}

/// Whether the ExtGState `name` sets a Type 3 font that has no `/Resources` of its own.
fn extgstate_type3_inherits(doc: &Document, ext_gstates: &Dict, name: &[u8]) -> bool {
    let Some(state) = ext_gstates.get(name).map(|s| doc.resolve(s)) else { return false };
    let Some(font) = state.as_dict().and_then(|d| d.get(b"Font")).map(|f| doc.resolve(f)) else { return false };
    let Some(reference) = font.as_array().and_then(|a| a.first()) else { return false };
    let dict = doc.resolve(reference);
    dict.as_dict().is_some_and(|d| type3_without_resources(doc, d))
}

/// A Type 3 font whose glyph descriptions use the resources of whatever shows them: no
/// `/Resources`, or `/Resources null`, which is the same thing.
fn type3_without_resources(doc: &Document, font: &Dict) -> bool {
    font.name(b"Subtype") == Some(b"Type3") && font.get(b"Resources").is_none_or(|r| matches!(&*doc.resolve(r), Object::Null))
}

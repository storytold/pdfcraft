//! Measuring scales (`/Measure`, ISO 32000-2 §12.9) on scaled pages: their factors rescaled, and
//! what scaled pages use for a scale that pages left as they are also use.
//!
//! An indirect scale used by both is never changed in place, which would make it read false on
//! the pages left alone. By default ([`SharedMeasures::Split`]) the scaled pages get a rescaled
//! copy of their own. [`SharedMeasures::Reuse`] points them at another scale already in the
//! document whose factors match the rescaled ones, which [`shared_measures`] lists.

use std::collections::{BTreeSet, HashMap};

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};

use super::{Placement, Plan, ScaleRequest, Scaling, annotation_placement, num, number, pairs, plans, real, refuse};
use crate::OrganizeError;

/// What scaled pages use for a measuring scale that pages left as they are also use.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum SharedMeasures {
    /// A rescaled copy of their own.
    #[default]
    Split,
    /// `(shared, existing)`: the scaled pages use `existing`, a scale that matches `shared` as the
    /// ones [`shared_measures`] lists do; it is checked on its own, not looked up in that list.
    /// Shared scales not named are split.
    Reuse(Vec<(ObjRef, ObjRef)>),
}

/// A measuring scale that pages to scale and pages left as they are both use.
#[derive(Clone, Debug, PartialEq)]
pub struct SharedScale {
    /// The scale, by the lowest generation its object number accepts.
    pub measure: ObjRef,
    /// Its `/R` ratio, as written (cut at [`MAX_RATIO_CHARS`] characters).
    pub ratio: Option<String>,
    /// The pages (0-based) whose use of it would be rescaled, and the first
    /// [`MAX_LISTED_PAGES`] of those whose use stays, of `kept_count`.
    pub scaled_pages: Vec<usize>,
    pub kept_pages: Vec<usize>,
    pub kept_count: usize,
    /// The factor the scaled pages are scaled by; `None` when they differ, and then nothing
    /// matches them all.
    pub scale: Option<f64>,
    /// Other scales in the document that read as the rescaled one does, to within rounding
    /// (see [`MATCH_SPAN`]).
    pub matches: Vec<ScaleMatch>,
    /// False when the search for matches stopped early, at [`MAX_MATCHES`] or when the
    /// document's comparison budget ran out: a scale not listed may then still match.
    pub matches_complete: bool,
}

/// An existing scale the scaled pages could use instead of a copy.
#[derive(Clone, Debug, PartialEq)]
pub struct ScaleMatch {
    /// The scale, by the lowest generation its object number accepts.
    pub measure: ObjRef,
    pub ratio: Option<String>,
    /// The first [`MAX_LISTED_PAGES`] pages left as they are that use it, of `page_count`.
    pub pages: Vec<usize>,
    pub page_count: usize,
}

/// At most this many of the pages left as they are are listed per scale and per match; the counts
/// say how many there are. The scaled pages are those the caller chose, and are all listed.
pub const MAX_LISTED_PAGES: usize = 20;

fn listed(pages: &BTreeSet<usize>) -> Vec<usize> {
    pages.iter().take(MAX_LISTED_PAGES).copied().collect()
}

/// Two scales match when their units and number formats are the same and a length up to this
/// long in user space, and an area up to its square, reads within half the step its own format
/// shows (§12.9): the coordinate formats, and the distance and area formats a reading is shown in.
/// The match is to within rounding: a reading on a rounding boundary can show one step apart.
pub const MATCH_SPAN: f64 = 1000.0;

/// The relative difference between a scale's x and y factors up to which a measurement reader
/// still reads a radius or diameter through it: the one in `pdfcraft-measure`'s `circle::reading`.
const CIRCLE_AXIS_TOLERANCE: f64 = 1e-9;

/// What became of a `/Measure` dictionary.
pub(super) enum Measured {
    Geo,
    Unscalable,
    Same,
    Changed(Dict),
}

/// Rescale a rectilinear `/Measure` (§12.9): only the first number format of `/X` and `/Y`
/// converts from user space, so its `/C` is divided by the scale; `/D` and `/A` convert from
/// `/X`'s units and stay, as do angles and slopes. An explicit origin `/O` is a point in user
/// space and moves with the content. The ratio `/R` follows `/X` when it reads "a U = b V".
pub(super) fn rescale_measure(doc: &Document, measure: &Dict, p: &Placement) -> Measured {
    if measure.get(b"Subtype").is_some_and(|s| doc.resolve(s).as_name() == Some(b"GEO")) {
        return Measured::Geo;
    }
    let mut out = measure.clone();
    let mut changed = false;
    let origin = measure.get(b"O").filter(|o| doc.resolve(o).as_array().is_some_and(|a| a.len() == 2));
    if let Some(o) = origin.and_then(|o| pairs(doc, o, p)) {
        out.set(b"O".to_vec(), o);
        changed = true;
    }
    // At its own size (a NoZoom annotation) the conversion factors stay.
    let keys: &[&[u8]] = if p.scale == 1.0 { &[] } else { &[b"X", b"Y"] };
    for &key in keys {
        let factor = p.scale;
        let Some(arr) = measure.get(key).map(|o| doc.resolve(o)) else { continue };
        let Some(items) = arr.as_array() else { continue };
        let Some(first) = items.first().map(|o| doc.resolve(o)) else { continue };
        let Some(format) = first.as_dict() else { continue };
        let Some(c) = format.get(b"C").and_then(|o| number(doc, o)) else { continue };
        let c = c / factor;
        if !real(&c) {
            return Measured::Unscalable;
        }
        let mut format = format.clone();
        format.set(b"C".to_vec(), Object::Real(c));
        let mut items = items.clone();
        if let Some(slot) = items.first_mut() {
            *slot = Object::Dict(format);
        }
        out.set(key.to_vec(), Object::Array(items));
        changed = true;
        if key == b"X"
            && let Some(r) = measure.get(b"R").and_then(|r| doc.resolve(r).as_string().map(|t| t.to_text()))
            && let Some(r) = rescaled_ratio(&r, factor)
        {
            out.set(b"R".to_vec(), PdfString::text(&r));
        }
    }
    if changed { Measured::Changed(out) } else { Measured::Same }
}

/// A scale ratio written "a U = b V" with its real side `b` divided by `scale`, so that it says
/// what a length on the scaled page stands for; `None` when it isn't written that way.
pub(super) fn rescaled_ratio(ratio: &str, scale: f64) -> Option<String> {
    let (page, world) = ratio.split_once('=')?;
    ratio_length(page)?;
    let (b, unit) = ratio_length(world)?;
    let b = Some(b / scale).filter(|b| real(b) && *b > 0.0)?;
    Some(format!("{} = {} {unit}", page.trim_end(), significant(b)))
}

/// One side of a scale ratio: a positive number and a unit, nothing else.
fn ratio_length(side: &str) -> Option<(f64, &str)> {
    let mut words = side.split_whitespace();
    let n = words.next()?.parse::<f64>().ok().filter(|n| real(n) && *n > 0.0)?;
    let unit = words.next()?;
    words.next().is_none().then_some((n, unit))
}

/// `v` to six significant digits, in plain decimal: small values keep their precision.
fn significant(v: f64) -> String {
    format!("{v:.5e}").parse::<f64>().map_or_else(|_| num(v), num)
}

impl Scaling {
    /// Rescale the `/Measure` held in `holder`. A direct one is replaced in `holder`; an indirect
    /// one is left for the pages that still use it, and `holder` gets a copy per placement.
    pub(super) fn measure(&mut self, doc: &mut Document, holder: &mut Dict, p: &Placement) {
        let Some(m) = holder.get(b"Measure").cloned() else { return };
        // One key per accepted slot, so a scale named under two generations is copied once.
        let slot = m.as_ref().map(|r| crate::separation::canonical_page(doc, r));
        let key = slot.map(|r| (r, p.key()));
        if let Some(copy) = key.and_then(|k| self.copies.get(&k)) {
            holder.set(b"Measure".to_vec(), Object::Ref(*copy));
            return;
        }
        let resolved = doc.resolve(&m);
        let Object::Dict(md) = &*resolved else { return };
        match rescale_measure(doc, md, p) {
            Measured::Geo => {
                if slot.is_none_or(|r| self.seen.insert(r)) {
                    self.report.geo_measures_unchanged += 1;
                }
            }
            Measured::Unscalable => {
                if slot.is_none_or(|r| self.seen.insert(r)) {
                    self.report.measures_unscalable += 1;
                }
            }
            Measured::Same => {}
            Measured::Changed(new) => {
                if let Some(with) = slot.and_then(|r| self.reuse.get(&r)) {
                    self.report.measures_reused += 1;
                    holder.set(b"Measure".to_vec(), Object::Ref(*with));
                    return;
                }
                self.report.measures += 1;
                let has_label = md.get(b"R").is_some_and(|r| doc.resolve(r).as_string().is_some_and(|t| !t.to_text().is_empty()));
                if has_label && new.get(b"X") != md.get(b"X") && new.get(b"R") == md.get(b"R") {
                    self.report.ratios_unchanged += 1;
                }
                let new = match key {
                    Some(k) => {
                        let copy = doc.add(Object::Dict(new));
                        self.copies.insert(k, copy);
                        Object::Ref(copy)
                    }
                    None => Object::Dict(new),
                };
                holder.set(b"Measure".to_vec(), new);
            }
        }
    }
}

/// How the pages use one indirect scale.
#[derive(Default)]
struct Use {
    scaled: BTreeSet<usize>,
    kept: BTreeSet<usize>,
    /// The rescaled dictionaries the scaled pages need, and the factors, without repeats.
    targets: Vec<Dict>,
    scales: Vec<f64>,
}

/// Every indirect scale an annotation or viewport on a page holds, with how the plans change it.
fn uses(doc: &Document, all: &[(ObjRef, Dict)], plans: &[Plan]) -> HashMap<ObjRef, Use> {
    let placed: HashMap<ObjRef, Placement> = plans.iter().map(|p| (p.page, p.placement)).collect();
    let mut out: HashMap<ObjRef, Use> = HashMap::new();
    for (i, (page, _)) in all.iter().enumerate() {
        let d = doc.get(*page);
        let Some(d) = d.as_dict() else { continue };
        for key in [&b"Annots"[..], b"VP"] {
            let Some(items) = d.get(key).map(|o| doc.resolve(o)) else { continue };
            for item in items.as_array().into_iter().flatten() {
                let holder = doc.resolve(item);
                let Some(holder) = holder.as_dict() else { continue };
                let Some(r) = holder.get(b"Measure").and_then(Object::as_ref) else { continue };
                // Keyed by accepted slot, so a scale named under two generations is one use.
                let r = crate::separation::canonical_page(doc, r);
                let p = placed.get(page).and_then(|p| if key == b"Annots" { annotation_placement(doc, holder, p) } else { Some(*p) });
                note_use(doc, out.entry(r).or_default(), r, i, p);
            }
        }
    }
    out
}

/// Note that page `i` uses `r`, placed by `p` when the page is scaled.
fn note_use(doc: &Document, u: &mut Use, r: ObjRef, i: usize, p: Option<Placement>) {
    let m = doc.get(r);
    let Some(md) = m.as_dict() else { return };
    let Some(p) = p else {
        u.kept.insert(i);
        return;
    };
    match rescale_measure(doc, md, &p) {
        Measured::Changed(new) => {
            u.scaled.insert(i);
            // Past two, nothing can match them all, so more are not kept.
            if u.targets.len() < 2 && !u.targets.contains(&new) {
                u.targets.push(new);
            }
            if u.scales.len() < 2 && !u.scales.iter().any(|s| s.to_bits() == p.scale.to_bits()) {
                u.scales.push(p.scale);
            }
        }
        Measured::Same => {
            u.kept.insert(i);
        }
        Measured::Geo | Measured::Unscalable => {}
    }
}

/// A listed `/R` ratio is cut to this many characters, so the up to [`MAX_MATCHES`] copies a
/// file's long labels make stay small.
pub const MAX_RATIO_CHARS: usize = 200;

/// `m`'s `/R` ratio, as written up to [`MAX_RATIO_CHARS`] characters (a longer one is cut and
/// ends in `…`).
fn ratio(doc: &Document, m: &Dict) -> Option<String> {
    let r = m.get(b"R")?;
    let r = doc.resolve(r);
    let text = r.as_string()?.to_text();
    Some(match text.char_indices().nth(MAX_RATIO_CHARS) {
        Some((cut, _)) => format!("{}…", text.get(..cut).unwrap_or_default()),
        None => text,
    })
}

/// The scales that scaling `pages` to `request` would rescale on some pages and leave on others,
/// each with the other scales that already read as its rescaled copy would. Refused as
/// [`super::scale_pages`] refuses the pages, the size or the comments on them.
pub fn shared_measures(doc: &Document, pages: &[usize], request: &ScaleRequest) -> Result<Vec<SharedScale>, OrganizeError> {
    let (all, plans) = plans(doc, pages, request)?;
    refuse(doc, &all, &plans)?;
    Ok(shared(doc, &all, &plans))
}

/// At most this many pairs of scales are compared when listing matches, so a file with
/// thousands of scales can't stall the caller; the list may then be short.
const MAX_COMPARISONS: usize = 200_000;

/// At most this many matches are listed for one shared scale.
pub const MAX_MATCHES: usize = 32;

/// The indirect scales the pages use, in object order.
fn ordered(doc: &Document, all: &[(ObjRef, Dict)], plans: &[Plan]) -> Vec<(ObjRef, Use)> {
    let mut v: Vec<(ObjRef, Use)> = uses(doc, all, plans).into_iter().collect();
    v.sort_by_key(|(r, _)| (r.num, r.generation));
    v
}

/// The one rescaled dictionary the scaled pages need for a shared scale, if they agree on one.
fn shared_target(u: &Use) -> Option<&Dict> {
    match (u.targets.as_slice(), u.scales.as_slice(), u.scaled.is_empty() || u.kept.is_empty()) {
        ([target], [_], false) => Some(target),
        _ => None,
    }
}

pub(super) fn shared(doc: &Document, all: &[(ObjRef, Dict)], plans: &[Plan]) -> Vec<SharedScale> {
    let uses = ordered(doc, all, plans);
    // Each candidate is read once; a page left alone must use it.
    let candidates: Vec<(ObjRef, Scale, &Use)> =
        uses.iter().filter(|(_, u)| !u.kept.is_empty()).filter_map(|(r, u)| Some((*r, readable(doc, *r)?, u))).collect();
    let mut budget = MAX_COMPARISONS;
    let mut out = Vec::new();
    for (r, u) in &uses {
        if u.scaled.is_empty() || u.kept.is_empty() {
            continue;
        }
        let mut matches = Vec::new();
        let mut matches_complete = true;
        if let Some(target) = shared_target(u).and_then(|t| Scale::read(doc, t)) {
            for (other, candidate, o) in &candidates {
                if budget == 0 || matches.len() == MAX_MATCHES {
                    matches_complete = false;
                    break;
                }
                budget -= 1;
                if other != r && target.reads_as(candidate) {
                    let ratio = doc.get(*other).as_dict().and_then(|c| ratio(doc, c));
                    matches.push(ScaleMatch { measure: *other, ratio, pages: listed(&o.kept), page_count: o.kept.len() });
                }
            }
        }
        out.push(SharedScale {
            measure: *r,
            ratio: doc.get(*r).as_dict().and_then(|d| ratio(doc, d)),
            scaled_pages: u.scaled.iter().copied().collect(),
            kept_pages: listed(&u.kept),
            kept_count: u.kept.len(),
            scale: if let [s] = u.scales.as_slice() { Some(*s) } else { None },
            matches,
            matches_complete,
        });
    }
    out
}

/// Each `/Measure` on the annotations and viewports of the pages `request` would scale, with
/// what scaling writes for it (`None` when a factor can't be rescaled); geospatial and unchanged
/// ones are left out. Refused as [`shared_measures`] is. Nothing is written.
pub fn rescaled_measures(doc: &Document, pages: &[usize], request: &ScaleRequest) -> Result<Vec<(Dict, Option<Dict>)>, OrganizeError> {
    let (all, plans) = plans(doc, pages, request)?;
    refuse(doc, &all, &plans)?;
    let mut out = Vec::new();
    for plan in &plans {
        let page = doc.get(plan.page);
        let Some(page) = page.as_dict() else { continue };
        for key in [&b"Annots"[..], b"VP"] {
            let Some(items) = page.get(key).map(|o| doc.resolve(o)) else { continue };
            for item in items.as_array().into_iter().flatten() {
                let holder = doc.resolve(item);
                let Some(holder) = holder.as_dict() else { continue };
                let Some(m) = holder.get(b"Measure").map(|m| doc.resolve(m)) else { continue };
                let Some(md) = m.as_dict() else { continue };
                let placed = if key == b"Annots" { annotation_placement(doc, holder, &plan.placement) } else { Some(plan.placement) };
                match placed.map(|p| rescale_measure(doc, md, &p)) {
                    Some(Measured::Changed(new)) => out.push((md.clone(), Some(new))),
                    Some(Measured::Unscalable) => out.push((md.clone(), None)),
                    _ => {}
                }
            }
        }
    }
    Ok(out)
}

/// The `(shared, existing)` pairs of a reuse request, each checked on its own: `shared` is used
/// both by pages to scale (all by one factor) and by pages left alone, and `existing` is used
/// by a page left alone and reads as `shared`'s rescaled copy would.
pub(super) fn reuse_map(
    doc: &Document,
    all: &[(ObjRef, Dict)],
    plans: &[Plan],
    choice: &SharedMeasures,
) -> Result<HashMap<ObjRef, ObjRef>, OrganizeError> {
    let SharedMeasures::Reuse(chosen) = choice else { return Ok(HashMap::new()) };
    if chosen.is_empty() {
        return Ok(HashMap::new());
    }
    let uses = uses(doc, all, plans);
    let name = |r: &ObjRef| format!("{} {}", r.num, r.generation);
    let mut out = HashMap::new();
    for (named_from, named_to) in chosen {
        let (from, to) = (&crate::separation::canonical_page(doc, *named_from), &crate::separation::canonical_page(doc, *named_to));
        let used = uses.get(from).filter(|u| !u.scaled.is_empty() && !u.kept.is_empty()).ok_or_else(|| {
            OrganizeError::Invalid(format!("measuring scale {} is not used both by pages to scale and by pages left as they are", name(named_from)))
        })?;
        let target = shared_target(used).and_then(|t| Scale::read(doc, t));
        let candidate = uses.get(to).filter(|u| !u.kept.is_empty() && to != from).and_then(|_| readable(doc, *to));
        if !matches!((target, candidate), (Some(t), Some(c)) if t.reads_as(&c)) {
            return Err(OrganizeError::Invalid(format!(
                "measuring scale {} does not read as scale {} would on the scaled pages",
                name(named_to),
                name(named_from)
            )));
        }
        if out.insert(*from, *to).is_some() {
            return Err(OrganizeError::Invalid(format!("measuring scale {} is named twice", name(named_from))));
        }
    }
    Ok(out)
}

/// The scale at `r`, when a measurement reader can read its factors: `/D` and `/A` are there, and
/// none of `/X`, `/Y`, `/D` and `/A` is written as an empty array, which a reader refuses though an
/// absent `/Y` reads as `/X`, and each factor it checks is finite and within 1e-12 to 1e12, as the
/// reader requires (see [`Scale::in_reader_range`]). Others are never offered or reused.
fn readable(doc: &Document, r: ObjRef) -> Option<Scale> {
    let m = doc.get(r);
    let m = m.as_dict()?;
    let empty = |key: &[u8]| m.get(key).is_some_and(|a| doc.resolve(a).as_array().is_some_and(|a| a.is_empty()));
    if [&b"X"[..], b"Y", b"D", b"A"].into_iter().any(empty) || !m.contains(b"D") || !m.contains(b"A") {
        return None;
    }
    Scale::read(doc, m).filter(Scale::in_reader_range)
}

/// One number format (§12.9): its factor, and every other entry (unit and how the value is
/// written), with the defaults §12.9 gives filled in, for comparing.
#[derive(Clone, Debug, PartialEq)]
struct Format {
    factor: f64,
    shown: Vec<(Vec<u8>, Object)>,
}

/// Number-format entries a reader takes when absent, and the values it takes (§12.9).
fn format_default(key: &[u8]) -> Option<Object> {
    Some(match key {
        b"F" => Object::name("D"),
        b"D" => Object::Real(100.0),
        b"FD" => Object::Bool(false),
        b"RT" => Object::String(PdfString::literal(",")),
        b"RD" => Object::String(PdfString::literal(".")),
        b"PS" | b"SS" => Object::String(PdfString::literal(" ")),
        b"O" => Object::name("S"),
        _ => return None,
    })
}

/// A format entry as written, normalized so that equal values compare equal.
fn normalized(o: &Object) -> Object {
    match o {
        Object::Int(i) => o.as_f64().map_or(Object::Int(*i), Object::Real),
        Object::String(t) => Object::String(PdfString::literal(t.bytes.clone())),
        other => other.clone(),
    }
}

/// `f`'s entries other than `/C` and `/Type`, resolved and normalized, with absent ones a reader
/// defaults filled in, sorted by key. A fraction's `/D` defaults to 16, a decimal's to 100.
fn shown(doc: &Document, f: &Dict) -> Vec<(Vec<u8>, Object)> {
    let fraction = is_fraction(doc, f);
    let mut out: Vec<(Vec<u8>, Object)> =
        f.iter().filter(|(k, _)| !matches!(k.as_slice(), b"C" | b"Type")).map(|(k, o)| (k.clone(), normalized(&doc.resolve(o)))).collect();
    for key in [&b"F"[..], b"D", b"FD", b"RT", b"RD", b"PS", b"SS", b"O"] {
        if !out.iter().any(|(k, _)| k == key)
            && let Some(v) = if key == b"D" && fraction { Some(Object::Real(16.0)) } else { format_default(key) }
        {
            out.push((key.to_vec(), v));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// One chain of number formats (`/X`, `/Y`, `/D`, `/A`, `/T` or `/S`), and the smallest step
/// its value shows, which §12.9 takes from the last format's `/F` and `/D`.
#[derive(Clone, Debug, PartialEq)]
struct Chain {
    formats: Vec<Format>,
    step: f64,
    /// One decimal or rounded format with a `.` mark, or none: a reader shows a scale whose
    /// chains are all plain to the distance format's precision, areas included.
    plain: bool,
}

impl Chain {
    /// Whether a value entering this chain that moves by `delta` moves what it shows, after
    /// every factor, by at most half its step. An absent chain shows nothing.
    fn absorbs(&self, delta: f64) -> bool {
        self.absorbs_to(delta, self.step)
    }

    /// [`Self::absorbs`], for a value shown to `step` rather than this chain's own.
    fn absorbs_to(&self, delta: f64, step: f64) -> bool {
        if self.formats.is_empty() {
            return true;
        }
        let through: f64 = self.formats.iter().map(|f| f.factor.abs()).product();
        delta * through <= step / 2.0
    }

    /// The chain under `key`: empty when absent, `None` when it can't be read.
    fn read(doc: &Document, m: &Dict, key: &[u8]) -> Option<Self> {
        let Some(arr) = m.get(key) else { return Some(Chain { formats: Vec::new(), step: 0.01, plain: true }) };
        let arr = doc.resolve(arr);
        let mut formats = Vec::new();
        let mut step = 0.01;
        for item in arr.as_array()? {
            let f = doc.resolve(item);
            let f = f.as_dict()?;
            let factor = number(doc, f.get(b"C")?)?;
            let whole = f.get(b"F").is_some_and(|n| matches!(doc.resolve(n).as_name(), Some(b"R" | b"T")));
            // As the reader takes `/D`: a whole number, else its default.
            let d = f
                .get(b"D")
                .and_then(|d| doc.resolve(d).as_int())
                .and_then(|d| i32::try_from(d).ok())
                .filter(|d| *d >= 1)
                .map_or(if is_fraction(doc, f) { 16.0 } else { 100.0 }, f64::from);
            step = if whole { 1.0 } else { 1.0 / d };
            formats.push(Format { factor, shown: shown(doc, f) });
        }
        let plain = match formats.as_slice() {
            [f] => {
                let entry = |key: &[u8]| f.shown.iter().find(|(k, _)| k == key).map(|(_, o)| o);
                entry(b"F").and_then(Object::as_name).is_some_and(|n| matches!(n, b"D" | b"R"))
                    // An empty `/RD` is the point to a reader.
                    && entry(b"RD").is_some_and(|o| matches!(o, Object::String(t) if t.bytes == b"." || t.bytes.is_empty()))
            }
            _ => false,
        };
        Some(Chain { formats, step, plain })
    }

    /// Whether `other` shows the same value as this chain, to within rounding, for every length
    /// up to [`MATCH_SPAN`]: same units and formats, later factors equal, and the first factor
    /// close enough that the value this chain shows (in its last unit) moves by at most half a
    /// step. The readings shown through `/D` and `/A` are held to theirs by `Scale::readings_match`.
    fn shows_as(&self, other: &Chain) -> bool {
        let (a, b) = (&self.formats, &other.formats);
        let (Some(x), Some(y)) = (a.first(), b.first()) else { return a.is_empty() && b.is_empty() };
        let later: f64 = a.iter().skip(1).map(|f| f.factor.abs()).product();
        a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| x.shown == y.shown)
            && a.iter().zip(b).skip(1).all(|(x, y)| x.factor == y.factor)
            && (x.factor - y.factor).abs() * later * MATCH_SPAN <= self.step.min(other.step) / 2.0
    }
}

/// Whether `f` shows its remainder as a fraction (`/F /F`).
fn is_fraction(doc: &Document, f: &Dict) -> bool {
    f.get(b"F").is_some_and(|n| doc.resolve(n).as_name() == Some(b"F"))
}

/// A rectilinear scale, read once for matching.
struct Scale {
    /// `/X` and `/Y`, which scaling changes.
    scaled: [Chain; 2],
    /// `/D`, `/A`, `/T` and `/S`, which it doesn't.
    fixed: [Chain; 4],
    cyx: Option<f64>,
    origin: Option<Vec<f64>>,
}

impl Scale {
    /// `m` as a rectilinear scale with an `/X`; `None` for another kind or an unreadable one.
    fn read(doc: &Document, m: &Dict) -> Option<Self> {
        if m.get(b"Subtype").is_some_and(|s| doc.resolve(s).as_name() != Some(b"RL")) {
            return None;
        }
        let chain = |k: &[u8]| Chain::read(doc, m, k);
        let scaled = [chain(b"X")?, chain(b"Y")?];
        if scaled[0].formats.is_empty() {
            return None;
        }
        let cyx = match m.get(b"CYX") {
            Some(c) => Some(number(doc, c)?),
            None => None,
        };
        let origin = match m.get(b"O") {
            Some(o) => Some(doc.resolve(o).as_array()?.iter().map(|v| number(doc, v)).collect::<Option<Vec<_>>>()?),
            None => None,
        };
        Some(Scale { scaled, fixed: [chain(b"D")?, chain(b"A")?, chain(b"T")?, chain(b"S")?], cyx, origin })
    }

    /// Whether `other` reads every length, area, angle and slope as this scale does.
    fn reads_as(&self, other: &Scale) -> bool {
        let origins = match (&self.origin, &other.origin) {
            (None, None) => true,
            (Some(a), Some(b)) => a.len() == b.len() && a.iter().zip(b).enumerate().all(|(axis, (x, y))| self.origin_close(axis, (x - y).abs())),
            _ => false,
        };
        // Scaling copies every factor but the first of `/X` and `/Y` as written, so those must be
        // equal: any difference would grow with the length read, past the shown precision.
        origins
            && self.cyx == other.cyx
            && self.scaled.iter().zip(&other.scaled).all(|(a, b)| a.shows_as(b))
            && self.fixed == other.fixed
            && (!self.one_unit() || other.one_unit())
            && self.readings_match(other)
    }

    /// Whether origins `delta` user units apart on `axis` are the same to within 1e-6 and move no
    /// coordinate reading, which is `delta` times the factors of `/X` (or `/Y` and `/CYX`), by more
    /// than half the step it is shown to.
    fn origin_close(&self, axis: usize, delta: f64) -> bool {
        let [x, y] = &self.scaled;
        let (chain, through) = if axis == 1 && !y.formats.is_empty() { (y, self.cyx.unwrap_or(1.0).abs()) } else { (x, 1.0) };
        delta <= 1e-6 && chain.absorbs(delta * through)
    }

    /// Whether a radius or diameter reads through this scale: its x and y factors agree to the
    /// tolerance a measurement reader holds them to, since a circle measures in one unit. Asked of
    /// every scale, not only those a saved circle uses: a candidate is refused for a scale that
    /// serves only lengths and areas, which costs a reuse and never a reading.
    fn one_unit(&self) -> bool {
        self.factors().is_some_and(|(x, y)| (x - y).abs() <= CIRCLE_AXIS_TOLERANCE * x.abs().max(y.abs()))
    }

    /// The user-space factors a length is read through along x and y: `/Y`'s times `/CYX`
    /// when there is a `/Y`, else `/X`'s (§12.9).
    fn factors(&self) -> Option<(f64, f64)> {
        let x = self.scaled[0].formats.first()?.factor;
        let y = match self.scaled[1].formats.first() {
            Some(f) => f.factor * self.cyx.unwrap_or(1.0),
            None => x,
        };
        Some((x, y))
    }

    /// Whether a distance up to [`MATCH_SPAN`] and an area up to its square read within half
    /// the step they are shown to, which can be finer than `/X`'s: the distance's own (`/D`),
    /// and the area's (`/A`), or the smaller of the area's and the distance's when every chain
    /// is plain and a reader shows areas to the distance's precision too.
    fn readings_match(&self, other: &Scale) -> bool {
        let (Some((x, y)), Some((u, v))) = (self.factors(), other.factors()) else { return false };
        let [distance, area, ..] = &self.fixed;
        let area_step = if self.plain() { area.step.min(distance.step) } else { area.step };
        distance.absorbs((x - u).abs().max((y - v).abs()) * MATCH_SPAN) && area.absorbs_to((x * y - u * v).abs() * MATCH_SPAN * MATCH_SPAN, area_step)
    }

    /// Whether every factor a measurement reader checks is one it takes: the first of `/X`, `/D`,
    /// `/A` and `/Y` times `/CYX` as written, and `/Y` alone too unless every chain is plain; for a
    /// scale that is not plain, every factor of those chains and `/CYX` beside a `/Y`. Other
    /// reasons a reader refuses a scale are left to the engine's check after scaling.
    fn in_reader_range(&self) -> bool {
        let ok = |f: f64| f.is_finite() && (1e-12..=1e12).contains(&f);
        let first = |c: &Chain| c.formats.first().map(|f| f.factor);
        let [x, y] = &self.scaled;
        let [distance, area, ..] = &self.fixed;
        let plain = self.plain();
        // A reader needs `/CYX` beside a `/Y`.
        let y_through_cyx = first(y).map(|f| self.cyx.map_or(f64::NAN, |c| f * c));
        let y_alone = first(y).filter(|_| !plain);
        let firsts = [first(x), y_through_cyx, y_alone, first(distance), first(area)].into_iter().flatten().all(ok);
        // A scale that isn't plain is read in full, each factor of each chain checked.
        let all = plain
            || ([x, y, distance, area].into_iter().all(|c| c.formats.iter().all(|f| ok(f.factor)))
                && (y.formats.is_empty() || self.cyx.is_some_and(ok)));
        firsts && all
    }

    /// Every chain read is plain ([`Chain::plain`]); an absent `/Y` counts as plain.
    fn plain(&self) -> bool {
        let [distance, area, ..] = &self.fixed;
        self.scaled.iter().chain([distance, area]).all(|c| c.plain)
    }
}

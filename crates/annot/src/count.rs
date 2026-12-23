//! Count types are derived from the stamp annotations on the pages.

use super::create::{finite, normalize, num_array, rgb};
use super::draw::{build_with_geometry, page_turn, store_built, with_direct_values};
use super::info::{final_ref, text_value};
use super::lookup::{annotation_flags, annots, change_annots, page_refs, set_annots};
use super::modify::{goes_with, release_members, touch, with_replies_and_popups};
use super::types::{FLAG_HIDDEN, FLAG_LOCKED, FLAG_NO_VIEW};
use super::{AnnotError, Dict, Document, Meta, ObjRef, Object, PdfString, Rgb};
use std::collections::HashSet;

/// The symbol drawn inside a count marker's stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CountSymbol {
    Circle,
    Square,
    Triangle,
    Diamond,
    Hexagon,
    Star,
    Plus,
    X,
}

impl CountSymbol {
    /// Symbols in the order offered to new types.
    pub const ALL: [Self; 8] = [Self::Circle, Self::Square, Self::Triangle, Self::Diamond, Self::Hexagon, Self::Star, Self::Plus, Self::X];

    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Circle => ("PCCountCircle", "circle"),
            Self::Square => ("PCCountSquare", "square"),
            Self::Triangle => ("PCCountTriangle", "triangle"),
            Self::Diamond => ("PCCountDiamond", "diamond"),
            Self::Hexagon => ("PCCountHexagon", "hexagon"),
            Self::Star => ("PCCountStar", "star"),
            Self::Plus => ("PCCountPlus", "plus"),
            Self::X => ("PCCountX", "x"),
        }
    }

    /// The PDF stamp name.
    pub fn name(self) -> &'static str {
        self.names().0
    }

    /// The lowercase name used in tool arguments.
    pub fn argument(self) -> &'static str {
        self.names().1
    }

    pub(crate) fn from_name(name: &[u8]) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name().as_bytes() == name)
    }

    /// Read a symbol from a lowercase tool argument.
    pub fn parse(argument: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.argument() == argument)
    }
}

/// Smallest requested side in displayed points.
pub const MIN_SIZE: f64 = 1.0;
/// Largest requested side in displayed points.
pub const MAX_SIZE: f64 = 400.0;
/// Default side in displayed points.
pub const DEFAULT_SIZE: f64 = 14.0;
/// Default marker colour.
pub const DEFAULT_COLOR: Rgb = [0.0, 71.0 / 255.0, 158.0 / 255.0];

/// Read the count symbol encoded in a stamp's name.
pub fn symbol(doc: &Document, d: &Dict) -> Option<CountSymbol> {
    let subtype = doc.resolve(d.get(b"Subtype")?);
    if subtype.as_name() != Some(b"Stamp") {
        return None;
    }
    CountSymbol::from_name(doc.resolve(d.get(b"Name")?).as_name()?)
}

/// Whether PdfCraft may redraw an imported count marker in the destination document.
pub fn may_redraw_imported(doc: &Document, d: &Dict) -> bool {
    doc.permissions().is_none_or(|p| p.annotate())
        && symbol(doc, d).is_some()
        && annotation_flags(doc, d) & FLAG_LOCKED == 0
        && super::draw::can_draw(doc, d)
}

/// Validate a proposed type name and trim its surrounding whitespace.
pub fn checked_name(name: &str) -> Result<&str, AnnotError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 256 || trimmed.chars().any(char::is_control) || !PdfString::text(trimmed).text_eq(trimmed) {
        return Err(AnnotError::Invalid(
            "a count type name must be non-empty and at most 256 characters after trimming, without control characters or a leading byte order mark"
                .into(),
        ));
    }
    Ok(trimmed)
}

/// Validate a requested side in displayed points.
pub fn checked_size(size: f64) -> Result<f64, AnnotError> {
    if (MIN_SIZE..=MAX_SIZE).contains(&size) {
        Ok(size)
    } else {
        Err(AnnotError::Invalid(format!("count marker size must be {MIN_SIZE}–{MAX_SIZE} pt")))
    }
}

/// Whether two sides differ by at most 0.05 pt.
pub fn same_size(a: f64, b: f64) -> bool {
    (a - b).abs() <= 0.05
}

/// Whether two colours give the same 8-bit RGB shown by the count tools.
pub fn same_color(a: Rgb, b: Rgb) -> bool {
    let bytes = |c: Rgb| c.map(|x| ((x as f32).clamp(0.0, 1.0) * 255.0).round() as u8);
    bytes(a) == bytes(b)
}

/// A count marker at its first page and annotation index, both zero-based.
#[derive(Clone, Debug)]
pub struct Marker {
    pub page: usize,
    pub index: usize,
    /// The final annotation reference, absent for an inline marker.
    pub object: Option<ObjRef>,
    pub name: String,
    pub symbol: CountSymbol,
    pub color: Rgb,
    pub size: f64,
    pub centre: [f64; 2],
    pub hidden: bool,
    pub outside_page: bool,
    pub locked: bool,
    page_obj: ObjRef,
    unit: f64,
}

fn first_array(doc: &Document, page: ObjRef, seen: &mut HashSet<ObjRef>) -> bool {
    doc.get(page).as_dict().and_then(|d| d.reference(b"Annots")).is_none_or(|r| seen.insert(final_ref(doc, r)))
}

pub(crate) fn rectangle(doc: &Document, d: &Dict) -> Option<[f64; 4]> {
    let rect = doc.resolve(d.get(b"Rect")?);
    let [a, b, c, d] = rect.as_array()?.as_slice() else { return None };
    let number = |o| doc.resolve(o).as_f64().filter(|x| x.is_finite());
    let rect = normalize([number(a)?, number(b)?, number(c)?, number(d)?]);
    valid_spans(rect).then_some(rect)
}

pub(crate) fn valid_spans([x0, y0, x1, y1]: [f64; 4]) -> bool {
    [x1 - x0, y1 - y0].into_iter().all(|side| side > 0.0 && side.is_finite())
}

/// List usable count markers once, in page and annotation order.
pub fn list(doc: &Document) -> Vec<Marker> {
    let mut result = Vec::new();
    let mut seen_arrays = HashSet::new();
    let mut seen_markers = HashSet::new();
    for (page, p) in pdfcraft_model::pages(doc).into_iter().enumerate() {
        if !first_array(doc, p.obj, &mut seen_arrays) {
            continue;
        }
        let [left, bottom, right, top] = p.crop(doc);
        let unit = p.user_unit(doc);
        // Placing a marker on the crop's edge rounds, so its centre may be a hair outside.
        let hair = 0.01 / unit;
        let inside = |v: f64, from: f64, to: f64| (from - hair..=to + hair).contains(&v);
        for (index, entry) in annots(doc, p.obj).iter().enumerate() {
            let obj = doc.resolve(entry);
            let Some(d) = obj.as_dict() else { continue };
            let Some(symbol) = symbol(doc, d) else { continue };
            let object = entry.as_ref().map(|r| final_ref(doc, r));
            if object.is_some_and(|r| !seen_markers.insert(r)) {
                continue;
            }
            let Some([x0, y0, x1, y1]) = rectangle(doc, d) else { continue };
            let centre = [x0.midpoint(x1), y0.midpoint(y1)];
            let size = (x1 - x0).min(y1 - y0) * unit;
            let direct = with_direct_values(doc, d);
            let color = super::appearance::color(&direct, b"C").flatten().filter(|c| finite(c)).unwrap_or([0.0; 3]).map(|x| x.clamp(0.0, 1.0));
            let flags = annotation_flags(doc, d);
            let hidden = flags & (FLAG_HIDDEN | FLAG_NO_VIEW) != 0 || direct.get(b"CA").and_then(Object::as_f64).is_some_and(|ca| ca <= 0.0);
            result.push(Marker {
                page,
                index,
                object,
                name: text_value(doc, d, b"Subj").unwrap_or_default(),
                symbol,
                color,
                size,
                centre,
                hidden,
                outside_page: !hidden && !(inside(centre[0], left, right) && inside(centre[1], bottom, top)),
                locked: flags & FLAG_LOCKED != 0,
                page_obj: p.obj,
                unit,
            });
        }
    }
    result
}

/// Redraw count markers selected by `include` for their pages' current turn.
/// A missing page selection includes every page. Undrawable markers keep their appearance.
pub fn redraw_on_pages(doc: &mut Document, pages: Option<&[usize]>, include: impl Fn(&Marker) -> bool) -> Result<(), AnnotError> {
    let pages = pages.map(|pages| pages.iter().copied().collect::<HashSet<_>>());
    let mut markers = list(doc);
    markers.retain(include);
    for page_markers in markers.chunk_by(|a, b| a.page == b.page) {
        let Some(first) = page_markers.first() else { continue };
        if pages.as_ref().is_some_and(|pages| !pages.contains(&first.page)) {
            continue;
        }
        let turn = page_turn(doc, first.page_obj);
        let mut entries = annots(doc, first.page_obj);
        let mut promoted = false;
        for marker in page_markers {
            let entry = entries.get_mut(marker.index).ok_or(AnnotError::NoSuchAnnotation { page: marker.page, index: marker.index })?;
            let annotation = doc.resolve(entry);
            let Some(d) = annotation.as_dict() else { continue };
            let Some(built) = build_with_geometry(doc, d, None, turn) else { continue };
            let object = if let Some(r) = marker.object {
                r
            } else {
                let r = doc.add(entry.clone());
                *entry = Object::Ref(r);
                promoted = true;
                r
            };
            store_built(doc, object, d, built)?;
        }
        if promoted {
            set_annots(doc, first.page_obj, entries)?;
        }
    }
    Ok(())
}

/// Changes to apply to every marker of a type.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TypeChange {
    pub name: Option<String>,
    pub symbol: Option<CountSymbol>,
    pub color: Option<Rgb>,
    pub size: Option<f64>,
    pub merge: bool,
}

fn first_of<'a>(markers: &'a [Marker], name: &str) -> Result<&'a Marker, AnnotError> {
    markers.iter().find(|m| m.name == name).ok_or_else(|| {
        let mut seen = HashSet::new();
        let examples: Vec<_> = markers.iter().filter(|m| seen.insert(m.name.as_str())).take(5).map(|m| format!("{:?}", m.name)).collect();
        let known = if examples.is_empty() { "there are no count types".into() } else { format!("existing types include {}", examples.join(", ")) };
        AnnotError::Invalid(format!("unknown count type {name:?}. {known}"))
    })
}

fn check_locks(markers: &[&Marker]) -> Result<(), AnnotError> {
    let mut locked = markers.iter().filter(|m| m.locked);
    if let Some(first) = locked.next() {
        return Err(AnnotError::Invalid(format!("Locked count markers: {}. The first is on page {}", locked.count() + 1, first.page + 1)));
    }
    Ok(())
}

/// Rename or restyle a type, optionally joining it to another type.
pub fn edit_type(doc: &mut Document, name: &str, change: &TypeChange, meta: &Meta) -> Result<(), AnnotError> {
    let name = name.trim();
    let new_name = change.name.as_deref().map(checked_name).transpose()?.unwrap_or(name);
    let new_size = change.size.map(checked_size).transpose()?;
    if new_name == name && change.symbol.is_none() && change.color.is_none() && new_size.is_none() {
        return Err(AnnotError::Invalid("no count type changes were requested".into()));
    }
    if change.color.is_some_and(|c| !c.iter().all(|x| (0.0..=1.0).contains(x))) {
        return Err(AnnotError::Invalid("invalid count marker colour".into()));
    }
    let markers = list(doc);
    let first = first_of(&markers, name)?;
    let destination = markers.iter().find(|m| new_name != name && m.name == new_name);
    if destination.is_some() && !change.merge {
        return Err(AnnotError::Invalid(format!("count type {new_name:?} already exists. Set merge to true to combine the types")));
    }
    let targets: Vec<_> = markers.iter().filter(|m| m.name == name || (destination.is_some() && m.name == new_name)).collect();
    check_locks(&targets)?;
    let look = destination.unwrap_or(first);
    let symbol = change.symbol.unwrap_or(look.symbol);
    let color = change.color.unwrap_or(look.color);
    let size = new_size.unwrap_or(look.size);

    let mut pages = Vec::new();
    for page_markers in targets.chunk_by(|a, b| a.page == b.page) {
        let Some(first) = page_markers.first() else { continue };
        let turn = page_turn(doc, first.page_obj);
        let entries = annots(doc, first.page_obj);
        let mut updates = Vec::new();
        for marker in page_markers {
            let missing = || AnnotError::NoSuchAnnotation { page: marker.page, index: marker.index };
            let entry = entries.get(marker.index).ok_or_else(missing)?;
            let mut d = doc.resolve(entry).as_dict().cloned().ok_or_else(missing)?;
            let [x, y] = marker.centre;
            let r = size / (2.0 * marker.unit);
            let rect = [x - r, y - r, x + r, y + r];
            if !valid_spans(rect) {
                return Err(AnnotError::Invalid(format!("count marker on page {} has an invalid rectangle", marker.page + 1)));
            }
            d.set(b"Subj".to_vec(), PdfString::text(new_name));
            d.set(b"Name".to_vec(), Object::name(symbol.name()));
            d.set(b"C".to_vec(), rgb(color));
            d.set(b"Rect".to_vec(), num_array(&rect));
            touch(&mut d, meta);
            let built = build_with_geometry(doc, &d, None, turn)
                .ok_or_else(|| AnnotError::Invalid(format!("PdfCraft can't draw the count marker on page {}", marker.page + 1)))?;
            updates.push((marker.index, d, built));
        }
        pages.push((first.page, first.page_obj, entries, updates));
    }
    for (page, page_obj, mut entries, updates) in pages {
        let mut promoted = false;
        for (index, d, built) in updates {
            let entry = entries.get_mut(index).ok_or(AnnotError::NoSuchAnnotation { page, index })?;
            let object = if let Some(r) = entry.as_ref() {
                let r = final_ref(doc, r);
                doc.set(r, Object::Dict(d.clone()));
                r
            } else {
                let r = doc.add(Object::Dict(d.clone()));
                *entry = Object::Ref(r);
                promoted = true;
                r
            };
            store_built(doc, object, &d, built)?;
        }
        if promoted {
            set_annots(doc, page_obj, entries)?;
        }
    }
    Ok(())
}

/// Delete every listing of a type's markers, along with their pop-ups and replies.
pub fn delete_type(doc: &mut Document, name: &str) -> Result<(), AnnotError> {
    let name = name.trim();
    let markers = list(doc);
    first_of(&markers, name)?;
    let targets: Vec<_> = markers.iter().filter(|m| m.name == name).collect();
    check_locks(&targets)?;

    let named_marker =
        |d: &Dict| symbol(doc, d).is_some() && text_value(doc, d, b"Subj").as_deref().unwrap_or_default() == name && rectangle(doc, d).is_some();
    let mut seen_arrays = HashSet::new();
    let mut updates = Vec::new();
    for (page, obj) in page_refs(doc)?.into_iter().enumerate() {
        if !first_array(doc, obj, &mut seen_arrays) {
            continue;
        }
        let entries = annots(doc, obj);
        let roots = entries.iter().flat_map(|entry| {
            let obj = doc.resolve(entry);
            let d = obj.as_dict().filter(|d| named_marker(d));
            let r = d.and(entry.as_ref());
            r.into_iter().chain(r.map(|r| final_ref(doc, r))).chain(d.and_then(|d| d.reference(b"Popup")))
        });
        // A reply is on its comment's page (ISO 32000-2 §12.5.6.2, Table 172: IRT), so one that
        // names a marker on another page, as a merged file can, stays.
        let doomed = with_replies_and_popups(doc, &entries, roots);
        let len = entries.len();
        let mut kept = Vec::new();
        for entry in entries {
            let d = doc.resolve(&entry);
            if d.as_dict().is_some_and(named_marker) || goes_with(doc, &entry, &doomed) {
                if let Some(d) = d.as_dict()
                    && annotation_flags(doc, d) & FLAG_LOCKED != 0
                    && d.get(b"Subtype").is_none_or(|s| doc.resolve(s).as_name() != Some(b"Popup"))
                {
                    return Err(AnnotError::Invalid(format!("a reply to a count marker on page {} is locked", page + 1)));
                }
            } else {
                kept.push(entry);
            }
        }
        if kept.len() != len {
            updates.push((obj, kept, doomed));
        }
    }
    for (obj, kept, doomed) in updates {
        let kept = release_members(doc, kept, &doomed)?;
        change_annots(doc, obj, kept)?;
    }
    Ok(())
}

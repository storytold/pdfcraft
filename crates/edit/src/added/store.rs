use pdfcraft_content::Matrix;

use super::draw::{draw, params};
use super::layout::{first_undrawable, is_thai, nums, shaped_arabic, thai_error};
use super::types::{Added, AddedImage, AddedText, CHAR_SPACING_LIMIT, Family, Ink, MarkerScan, TAG};
use super::{Content, Dict, Document, EditError, GlyphError, MarkKind, ObjRef, Object, Stream, align_from, check, contents, page_list, place_tagged};

/// A text item's gray or CMYK ink. Items written before inks, and an ink out of range or not
/// made only of numbers (a `/Gray` name, a `/CMYK` entry that isn't a number), have none: the
/// text paints in its RGB `/Color`.
fn ink(doc: &Document, d: &Dict) -> Option<Ink> {
    let ink = if let Some(g) = d.get(b"Gray") {
        Ink::Gray(read_value(doc, g, Object::as_f64)?)
    } else {
        // Four entries or none: a longer array is never copied or read through.
        read_value(doc, d.get(b"CMYK")?, |cmyk| {
            let [c, m, y, k] = cmyk.as_array()?.as_slice() else { return None };
            Some(Ink::Cmyk([c.as_f64()?, m.as_f64()?, y.as_f64()?, k.as_f64()?]))
        })?
    };
    Some(ink).filter(|i| i.valid())
}

/// `f` of `o`, a reference followed. A direct value is read where it is, never copied, so a
/// large one a file puts there costs nothing to look at.
fn read_value<T>(doc: &Document, o: &Object, f: impl FnOnce(&Object) -> T) -> T {
    match o {
        Object::Ref(_) => f(&doc.resolve(o)),
        direct => f(direct),
    }
}

/// Parses an added item dictionary (`/PCAdded`) into [`Content`].
fn parse(doc: &Document, d: &Dict) -> Option<Content> {
    let r = nums(doc, d.get(b"Rect"));
    let rect: [f64; 4] = r.try_into().ok()?;
    match d.name(b"Kind")? {
        b"Text" => {
            let (family, bold, italic) = Family::from_base(d.name(b"Font").unwrap_or(b"Helvetica"));
            let font_resource = d.name(b"FontResource").map(|n| String::from_utf8_lossy(n).into_owned());
            let c = nums(doc, d.get(b"Color"));
            let text = d.get(b"Text").and_then(|t| doc.resolve(t).as_string().map(|s| s.to_text())).unwrap_or_default();
            let align = align_from(d.int(b"Align"));
            // At most one entry per paragraph, whatever the file says.
            let aligns = d
                .get(b"Aligns")
                .and_then(|a| {
                    doc.resolve(a)
                        .as_array()
                        .map(|a| a.iter().take(crate::paragraph_align::count(&text)).map(|v| v.as_int().map(|c| align_from(Some(c)))).collect())
                })
                .unwrap_or_default();
            let mut t = AddedText {
                rect,
                text,
                family,
                bold,
                italic,
                size: d.get(b"Size").and_then(Object::as_f64).unwrap_or(12.0),
                color: if c.len() == 3 { [c[0], c[1], c[2]] } else { [0.0; 3] },
                ink: ink(doc, d),
                align,
                aligns: crate::paragraph_align::tidy(aligns, align),
                // Items written before character spacing have none.
                char_spacing: d.get(b"CharSpacing").and_then(Object::as_f64).filter(|v| v.is_finite()).unwrap_or(0.0),
                font_resource,
            };
            // An ink whose look isn't the stored colour (a file edited by hand) is none.
            t.drop_stale_ink();
            // One that stands is the ink as painted, finer digits dropped, and its look.
            if let Some(i) = t.ink {
                t.set_ink(Some(i));
            }
            Some(Content::Text(t))
        }
        b"Image" => {
            let crop = nums(doc, d.get(b"Crop"));
            Some(Content::Image(AddedImage {
                rect,
                image: d.get(b"Image")?.as_ref()?,
                rotation: (d.int(b"Rotate").unwrap_or(0).rem_euclid(360) / 90) as u8,
                flip_h: matches!(d.get(b"FlipH"), Some(Object::Bool(true))),
                flip_v: matches!(d.get(b"FlipV"), Some(Object::Bool(true))),
                crop: crop.try_into().unwrap_or([0.0; 4]),
            }))
        }
        _ => None,
    }
}

fn with_resolved<T>(doc: &Document, object: &Object, f: impl FnOnce(&Object) -> T) -> T {
    match object {
        Object::Ref(reference) => {
            let resolved = doc.get(*reference);
            f(&resolved)
        }
        direct => f(direct),
    }
}

fn for_each_content_entry(doc: &Document, page: &pdfcraft_model::Page, mut visit: impl FnMut(&Object)) {
    let Some(contents) = page.dict.get(b"Contents") else { return };
    with_resolved(doc, contents, |resolved| match resolved {
        Object::Array(entries) => {
            for entry in entries {
                visit(entry);
            }
        }
        _ => visit(contents),
    });
}

/// Finds page marks and editable added content in one pass over the page content entries.
pub fn scan_markers(doc: &Document) -> MarkerScan {
    let mut scan = MarkerScan::default();
    for (pi, page) in page_list(doc).iter().enumerate() {
        for_each_content_entry(doc, page, |entry| {
            with_resolved(doc, entry, |resolved| {
                let Some(dict) = resolved.as_dict() else { return };
                let tag = dict.name(b"PCMark");
                let kind = if tag == Some(&b"HeaderFooter"[..]) {
                    Some(MarkKind::HeaderFooter)
                } else if tag == Some(&b"Watermark"[..]) {
                    Some(MarkKind::Watermark)
                } else if tag == Some(&b"Background"[..]) {
                    Some(MarkKind::Background)
                } else if tag == Some(&b"PrinterMarks"[..]) {
                    Some(MarkKind::PrinterMarks)
                } else {
                    None
                };
                if let Some(kind) = kind
                    && !scan.marks.contains(&kind)
                {
                    scan.marks.push(kind);
                }

                let Some(obj) = Object::as_ref(entry) else { return };
                if tag != Some(TAG.as_bytes()) {
                    return;
                }
                let Some(params_object) = dict.get(b"PCAdded") else { return };
                with_resolved(doc, params_object, |resolved_params| {
                    let Some(params) = resolved_params.as_dict() else { return };
                    if let Some(content) = parse(doc, params) {
                        // Display points depend on the page's /UserUnit. An item records the one it was
                        // written for; none means 1, as for items written before display space followed
                        // /UserUnit.
                        let written = written_user_unit(params);
                        let now = page.user_unit(doc);
                        let mut content = content.scaled(now / written);
                        // Drawn for a view the page has since left (rotated, cropped, #7248): its box
                        // as the page shows it now.
                        if written == now
                            && let Some(basis) = basis(doc, obj, params)
                            && let Some(to_now) = Matrix(basis).then_into(&page.view_matrix(doc), now)
                        {
                            content = content.with_rect(to_now.bbox(content.rect()));
                        }
                        scan.added.push(Added { page: pi, obj, content });
                    }
                });
            });
        });
    }
    scan
}

/// The view an existing item was drawn for: the one a later move kept (`/MoveOrigin`), else the
/// one `write` recorded (`/DrawBasis`), else, for an item written before that was recorded, the
/// matrix its stream starts with (`q … cm`, as `draw` writes it). Reading the stream inflates it,
/// so only older items pay for that. `None` when none of them reads as six finite numbers, or the
/// stream can't be decoded.
fn basis(doc: &Document, obj: ObjRef, params: &Dict) -> Option<[f64; 6]> {
    let finite = |m: [f64; 6]| m.iter().all(|v| v.is_finite() && v.abs() <= 1e12).then_some(m);
    for key in [&b"MoveOrigin"[..], b"DrawBasis"] {
        if let Some(o) = params.get(key) {
            return doc.resolve(o).as_array().and_then(|a| Matrix::from_operands(a)).and_then(|m| finite(m.0));
        }
    }
    let Object::Stream(s) = &*doc.get(obj) else { return None };
    let limit = pdfcraft_cos::MAX_PAGE_DECODED.max(s.raw.len().saturating_mul(16));
    let data = s.decoded_within(limit).ok()?;
    let mut words = data.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty());
    if words.next()? != b"q" {
        return None;
    }
    let mut m = [0.0; 6];
    for v in &mut m {
        *v = std::str::from_utf8(words.next()?).ok()?.parse().ok()?;
    }
    (words.next()? == b"cm").then_some(m).and_then(finite)
}

/// Matrix helpers for moving a box between two views (display space to user space).
trait Views {
    /// The matrix from this view's display space to `to`'s: through user space. `None` when the
    /// views are the same (nothing to move) or `to` has no inverse. `unit` is the page's
    /// /UserUnit, which both views share.
    fn then_into(&self, to: &[f64; 6], unit: f64) -> Option<Matrix>;
}

impl Views for Matrix {
    fn then_into(&self, to: &[f64; 6], unit: f64) -> Option<Matrix> {
        // The same view within a thousandth of a displayed unit. The difference is measured as
        // the page shows it: a view matrix holds /UserUnit's inverse, and a shift of its origin
        // in user space moves the item `unit` times as far on the page, so a crop moved by 0.0005
        // under a /UserUnit of 10000 is a 5-unit move, not the same view.
        let same = self.0.iter().zip(to).all(|(a, b)| (a - b).abs() * unit <= 1e-3);
        if same {
            return None;
        }
        Some(self.then(&Matrix(*to).invert()?))
    }
}

/// Validates that `c` has finite positions, sensible dimensions, and encodable text.
fn validate(c: &Content) -> Result<(), EditError> {
    let r = c.rect();
    if !r.iter().all(|v| v.is_finite()) {
        return Err(EditError::Invalid("invalid position".into()));
    }
    match c {
        Content::Text(t) => {
            if t.text.trim().is_empty() {
                return Err(EditError::Invalid("type some text first".into()));
            }
            if !(t.size.is_finite() && (1.0..=500.0).contains(&t.size)) {
                return Err(EditError::Invalid("the font size must be between 1 and 500 points".into()));
            }
            if !(t.char_spacing.is_finite() && (-CHAR_SPACING_LIMIT..=CHAR_SPACING_LIMIT).contains(&t.char_spacing)) {
                return Err(EditError::Invalid(format!(
                    "the character spacing must be between -{CHAR_SPACING_LIMIT} and {CHAR_SPACING_LIMIT} points"
                )));
            }
            if t.ink.is_some_and(|i| !i.valid()) {
                return Err(EditError::Invalid("a gray level and each CMYK value must be from 0 to 1".into()));
            }
            if (r[2] - r[0]).abs() < 1.0 {
                return Err(EditError::Invalid("the text box is too narrow".into()));
            }
            if t.font_resource.is_none() {
                if t.text.chars().any(is_thai) && pdfcraft_fonts::document_thai_font().is_none() {
                    return Err(thai_error(GlyphError::NoFont, &t.text));
                }
                // Without the Arabic face, `draw` decides for the Arabic letters themselves (#403): a new
                // item is refused with what's missing, and one that already holds Arabic stays movable.
                // Everything else in it is drawn in the standard font, so it still has to fit.
                let undrawable = if t.text.chars().any(shaped_arabic) && pdfcraft_fonts::document_arabic_font().is_none() {
                    t.text.split('\n').find_map(|line| {
                        line.chars()
                            .find(|c| !(shaped_arabic(*c) || is_thai(*c) && pdfcraft_fonts::thai_has(*c) || pdfcraft_fonts::win_ansi_encodable(*c)))
                    })
                } else {
                    first_undrawable(t)
                };
                if let Some(c) = undrawable {
                    return Err(crate::undrawable(c));
                }
            }
        }
        Content::Image(_) => {
            if (r[2] - r[0]).abs() < 1.0 || (r[3] - r[1]).abs() < 1.0 {
                return Err(EditError::Invalid("the image is too small".into()));
            }
        }
    }
    Ok(())
}

/// The /UserUnit an item records it was written for, read as a page's own is: a number from 1 up,
/// at most [`pdfcraft_model::MAX_USER_UNIT`]; none (or anything else) is 1. The list and a restyle
/// both read it here, so they agree on whether the page's /UserUnit changed since.
fn written_user_unit(params: &Dict) -> f64 {
    params.get(b"UserUnit").and_then(Object::as_f64).filter(|u| u.is_finite() && *u >= 1.0).map_or(1.0, |u| u.min(pdfcraft_model::MAX_USER_UNIT))
}

/// Write an item's stream (new, or replacing `obj`) and make its resources available to the page.
fn write(doc: &mut Document, page: usize, c: &Content, obj: Option<ObjRef>) -> Result<ObjRef, EditError> {
    validate(c)?;
    let all = page_list(doc);
    check(&[page], all.len())?;
    let p = &all[page];
    let user_unit = p.user_unit(doc);
    // An item drawn for a view the page has since left (rotated or cropped after it was added) is
    // drawn again for that view, its box (given as the page shows it now) taken back to it, so a
    // restyle doesn't move it (#7248). A new item, and one whose /UserUnit changed, are drawn for
    // the page's view.
    let now = p.view_matrix(doc);
    let kept = obj.and_then(|r| {
        let params = doc.get(r).as_dict().and_then(|d| d.get(b"PCAdded")).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned())?;
        let written = written_user_unit(&params);
        (written == user_unit).then(|| basis(doc, r, &params)).flatten()
    });
    let back = kept.and_then(|b| Matrix(now).then_into(&b, user_unit));
    let (view, moved);
    let c = match (kept, back) {
        (Some(b), Some(back)) => {
            view = b;
            moved = c.with_rect(back.bbox(c.rect()));
            &moved
        }
        _ => {
            view = now;
            c
        }
    };
    // The page gets its own copy of its resources with the item's fonts and images added, and
    // without the Arabic fonts of the version it replaces.
    let mut pres = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    if let Some(r) = obj {
        drop_fonts(doc, &mut pres, &own_fonts(doc, r));
    }
    let taken = pres.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    let drawn = draw(doc, c, view, &taken, obj.is_some())?;
    if obj.is_none() {
        crate::check_on_top(doc, p)?;
    }
    for (k, v) in drawn.resources.iter() {
        let mut sub = pres.get(k).map(|s| doc.resolve(s)).and_then(|s| s.as_dict().cloned()).unwrap_or_default();
        for (n2, o) in v.as_dict().into_iter().flat_map(|d| d.iter()) {
            sub.set(n2.clone(), o.clone());
        }
        pres.set(k.clone(), Object::Dict(sub));
    }
    doc.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(pres)))?;
    let mut sd = Dict::new();
    sd.set(b"PCMark".to_vec(), Object::name(TAG));
    let mut added = params(c);
    if let Some(rect) = drawn.custom_rect {
        let arr = |v: &[f64]| Object::Array(v.iter().map(|x| Object::Real(*x)).collect());
        added.set(b"Rect".to_vec(), arr(&rect));
    }
    if user_unit != 1.0 {
        added.set(b"UserUnit".to_vec(), Object::Real(user_unit));
    }
    // The view it is drawn for, so a later list reads it here instead of inflating the stream.
    added.set(b"DrawBasis".to_vec(), Object::Array(view.map(Object::Real).to_vec()));
    sd.set(b"PCAdded".to_vec(), Object::Dict(added));
    let stream = Stream::flate(sd, &drawn.stream);
    match obj {
        Some(r) => {
            doc.set(r, Object::Stream(stream));
            Ok(r)
        }
        None => {
            // place_tagged appends a new stream; recover its reference.
            let p = page_list(doc).swap_remove(page);
            place_tagged(doc, &p, TAG, drawn.stream.clone(), false)?;
            let p = page_list(doc).swap_remove(page);
            let r = contents(doc, &p)?.last().and_then(Object::as_ref).ok_or_else(|| EditError::Invalid("could not add the content".into()))?;
            doc.set(r, Object::Stream(stream));
            Ok(r)
        }
    }
}

/// Every added item, page by page, in drawing order.
pub fn list_added(doc: &Document) -> Vec<Added> {
    scan_markers(doc).added
}

/// Add an item to a page (0-based). Returns its index among the page's added items.
pub fn add_content(doc: &mut Document, page: usize, c: &Content) -> Result<usize, EditError> {
    write(doc, page, c, None)?;
    Ok(list_added(doc).iter().filter(|a| a.page == page).count() - 1)
}

fn find(doc: &Document, page: usize, index: usize) -> Result<Added, EditError> {
    list_added(doc)
        .into_iter()
        .filter(|a| a.page == page)
        .nth(index)
        .ok_or_else(|| EditError::Invalid(format!("page {} has no added item {}", page + 1, index + 1)))
}

/// Replace item `index` of `page` (moved, resized, retyped or reformatted).
pub fn update_content(doc: &mut Document, page: usize, index: usize, c: &Content) -> Result<(), EditError> {
    let a = find(doc, page, index)?;
    if std::mem::discriminant(&a.content) != std::mem::discriminant(c) {
        return Err(EditError::Invalid("an item can't change between text and image".into()));
    }
    write(doc, page, c, Some(a.obj))?;
    Ok(())
}

/// A restack replay wrapper around a content entry: `(owner, owner entry occurrence, closing)`.
fn replay_wrapper(doc: &Document, entry: &Object, incoming_path: bool) -> Option<(ObjRef, usize, bool)> {
    let resolved = doc.resolve(entry);
    let dict = resolved.as_dict()?;
    if dict.get(b"PCWrap").is_none() {
        return None;
    }
    let Object::Ref(owner) = dict.get(b"PCOwner")? else { return None };
    let occurrence = dict.get(b"PCOccurrence")?.as_int().and_then(|n| usize::try_from(n).ok())?;
    let Object::Stream(stream) = &*resolved else { return None };
    let bytes = stream.decoded_within(crate::restack::MAX_REPLAY_BYTES).ok()?;
    let closing = if crate::restack::replay_opening_valid(&bytes, incoming_path) {
        false
    } else if crate::restack::replay_closing_valid(&bytes) {
        true
    } else {
        return None;
    };
    Some((*owner, occurrence, closing))
}

/// Remove item `index` of `page`.
pub fn delete_content(doc: &mut Document, page: usize, index: usize) -> Result<(), EditError> {
    let a = find(doc, page, index)?;
    let p = page_list(doc).swap_remove(page);
    let raw = contents(doc, &p)?;
    let entry_refs: Vec<Option<pdfcraft_cos::ObjRef>> = raw
        .iter()
        .map(|entry| match entry {
            Object::Ref(id) => Some(*id),
            _ => None,
        })
        .collect();
    // Decoding and parsing the page is only needed to recognise replay wrappers next to the
    // deleted item. An item with no such neighbours is removed by reference alone.
    let candidates: Vec<usize> = raw.iter().enumerate().filter_map(|(i, entry)| (entry.as_ref() == Some(a.obj)).then_some(i)).collect();
    let has_wrapper = candidates.iter().any(|&i| {
        [i.checked_sub(1), i.checked_add(1)]
            .into_iter()
            .flatten()
            .any(|j| raw.get(j).is_some_and(|entry| doc.resolve(entry).as_dict().is_some_and(|d| d.get(b"PCWrap").is_some())))
    });
    let wrappers: Vec<Option<(pdfcraft_cos::ObjRef, Option<usize>, bool, bool)>> = if has_wrapper {
        let streams = crate::text::content_streams(doc, &p.dict)?;
        let pieces = crate::text::joined(&streams);
        let ops = pieces.parse().ops;
        let entry_path_open = crate::restack::entry_path_open(&ops, &pieces, raw.len());
        raw.iter()
            .enumerate()
            .map(|(i, entry)| {
                replay_wrapper(doc, entry, entry_path_open.get(i).copied().unwrap_or(false))
                    .map(|(owner, occurrence, closing)| (owner, Some(occurrence), !closing, closing))
            })
            .collect()
    } else {
        vec![None; raw.len()]
    };
    let mut remove = std::collections::BTreeSet::new();
    for i in candidates {
        remove.insert(i);
        // Remove an opening/closing replay pair only when both wrappers are adjacent to the
        // deleted owner and owned by that occurrence, even when its saved index is stale.
        if let (Some(open), Some(close)) = (i.checked_sub(1), i.checked_add(1))
            && close < raw.len()
            && crate::restack::replay_owner_at(&entry_refs, &wrappers, open) == Some(i)
            && crate::restack::replay_owner_at(&entry_refs, &wrappers, close) == Some(i)
        {
            remove.insert(open);
            remove.insert(close);
        }
    }
    let list: Vec<Object> = raw.into_iter().enumerate().filter(|(i, _)| !remove.contains(i)).map(|(_, entry)| entry).collect();
    let fonts = own_fonts(doc, a.obj);
    // Only the page's own resources carry an item's fonts (`write` gives the page a copy).
    let res = match p.dict.get(b"Resources") {
        Some(Object::Dict(d)) if !fonts.is_empty() => Some(d.clone()),
        _ => None,
    };
    let res = res.map(|mut r| {
        drop_fonts(doc, &mut r, &fonts);
        r
    });
    doc.update_dict(p.obj, |d| {
        d.set(b"Contents".to_vec(), Object::Array(list));
        if let Some(r) = res {
            d.set(b"Resources".to_vec(), Object::Dict(r));
        }
    })?;
    Ok(())
}

/// Leave only item `index` on `page`: its contents become the item's own stream and its
/// annotations go, so a render of the page (on a transparent backdrop) is the item's pixels
/// alone. For previews on a copy of the document; the page's resources stay as they are.
pub fn isolate_content(doc: &mut Document, page: usize, index: usize) -> Result<(), EditError> {
    let a = find(doc, page, index)?;
    let p = page_list(doc).swap_remove(page);
    let raw = contents(doc, &p)?;
    let mut isolated = vec![Object::Ref(a.obj)];
    // Restack can keep inherited state (including a clip) in an opening/closing replay pair
    // around the item's occurrence. Keep that pair with the selected item so the drag preview
    // draws the same pixels as the committed page. Pick the occurrence by Added index, as
    // restack does, so two references to the same stream preview their own occurrence.
    let added: Vec<_> = crate::list_added(doc).into_iter().filter(|item| item.page == page).collect();
    let occurrence = added.iter().take(index + 1).filter(|item| item.obj == a.obj).count().saturating_sub(1);
    let position = raw.iter().enumerate().filter(|(_, entry)| entry.as_ref() == Some(a.obj)).nth(occurrence).map(|(i, _)| i);
    if let Some(pos) = position {
        let entry_refs: Vec<Option<pdfcraft_cos::ObjRef>> = raw
            .iter()
            .map(|entry| match entry {
                Object::Ref(id) => Some(*id),
                _ => None,
            })
            .collect();
        let streams = crate::text::content_streams(doc, &p.dict)?;
        let pieces = crate::text::joined(&streams);
        let ops = pieces.parse().ops;
        let entry_path_open = crate::restack::entry_path_open(&ops, &pieces, raw.len());
        let wrappers: Vec<Option<(pdfcraft_cos::ObjRef, Option<usize>, bool, bool)>> = raw
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                replay_wrapper(doc, entry, entry_path_open.get(i).copied().unwrap_or(false))
                    .map(|(owner, occurrence, closing)| (owner, Some(occurrence), !closing, closing))
            })
            .collect();
        let close = if let (Some(open), Some(close)) = (pos.checked_sub(1), pos.checked_add(1))
            && close < raw.len()
            && crate::restack::replay_owner_at(&entry_refs, &wrappers, open) == Some(pos)
            && crate::restack::replay_owner_at(&entry_refs, &wrappers, close) == Some(pos)
        {
            Some(raw[close].clone())
        } else {
            None
        };
        match crate::restack::added_preview_opening(doc, page, index)? {
            Some(bytes) if bytes.is_empty() => isolated = vec![raw[pos].clone()],
            Some(bytes) => {
                let opener = doc.add(Object::Stream(Stream::flate(Dict::new(), &bytes)));
                let closer = close.unwrap_or_else(|| Object::Ref(doc.add(Object::Stream(Stream::flate(Dict::new(), b"Q\n")))));
                isolated = vec![Object::Ref(opener), raw[pos].clone(), closer];
            }
            None if close.is_some() => return Err(EditError::Invalid("the item's preview state can't be reconstructed".into())),
            None => isolated = vec![raw[pos].clone()],
        }
    }
    // An unwrapped item's stream starts from the page's initial graphics state: `place_tagged`
    // closes everything drawn before it, so it draws the same on its own.
    doc.update_dict(p.obj, |d| {
        d.set(b"Contents".to_vec(), Object::Array(isolated));
        d.remove(b"Annots");
    })?;
    Ok(())
}

/// The Type 3 fonts an Arabic item's stream shows text with. Each item has its own (`draw_shaped`
/// names them so), so they go when the item is replaced or deleted.
fn own_fonts(doc: &Document, obj: ObjRef) -> Vec<Vec<u8>> {
    let Object::Stream(s) = &*doc.get(obj) else { return Vec::new() };
    // The stream is one this writer put there, so its decode is bounded by the stream itself: the
    // page limit alone would refuse an item larger than a page's content, and its fonts would stay
    // on the page's /Font, which `write` and `delete_content` are supposed to take them off.
    let limit = pdfcraft_cos::MAX_PAGE_DECODED.max(s.raw.len().saturating_mul(16));
    let Ok(data) = s.decoded_within(limit) else { return Vec::new() };
    // Each name once: a stream that repeats a name is not copied out once per use.
    let names: std::collections::BTreeSet<&[u8]> =
        data.split(u8::is_ascii_whitespace).filter_map(|w| w.strip_prefix(b"/")).filter(|w| w.starts_with(b"PCAr")).collect();
    names.into_iter().map(<[u8]>::to_vec).collect()
}

fn drop_fonts(doc: &Document, res: &mut Dict, names: &[Vec<u8>]) {
    if names.is_empty() {
        return;
    }
    let Some(mut fonts) = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()) else { return };
    for name in names {
        fonts.remove(name);
    }
    res.set(b"Font".to_vec(), Object::Dict(fonts));
}

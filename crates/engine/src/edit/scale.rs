//! Scale pages (`Edit::ScalePages`): the organize-crate scaling, refused whole when it would leave a
//! measuring scale unreadable, with what it left behind noted in the repair log.

use super::EditError;

/// Scale `pages`, saying in the repair log which geospatial measures and fill patterns were left
/// as they were: they no longer match the scaled content.
pub(super) fn scale_pages(doc: &mut pdfcraft_cos::Document, pages: &[usize], request: crate::ScaleRequest) -> Result<(), EditError> {
    // The added items' markers are stripped from a list of them after scaling. A list cut short
    // would strip them from an item an unscaled page still draws, or leave them on a scaled page,
    // so such a document is refused before anything is written.
    if pdfcraft_edit::scan_markers(doc).truncated {
        let why = "the document holds more added items than can be listed, so its pages were not scaled";
        return Err(EditError::Edit(pdfcraft_edit::EditError::Invalid(why.into())));
    }
    let before = measures_read(doc, pages);
    let report = pdfcraft_organize::scale_pages(doc, pages, request)?;
    let unreadable = before.iter().zip(measures_read(doc, pages)).any(|(was, is)| *was && !is);
    if unreadable || report.measures_unscalable > 0 {
        return Err(unscalable_measure());
    }
    // An added item's record keeps its place on the old page, so the item would be listed, and
    // edited, where it no longer is. It stays as page content, drawn where the page now puts it.
    let scaled: std::collections::HashSet<usize> = report.pages.iter().map(|(i, _)| *i).collect();
    let n = unmark_scaled_items(doc, &scaled)?;
    if n > 0 {
        doc.note_repair(format!(
            "scaling pages made {n} added item{} part of the page content: {} can no longer be edited as added text or images",
            if n == 1 { "" } else { "s" },
            if n == 1 { "it" } else { "they" }
        ));
    }
    let left = report.geo_measures_unchanged;
    if left > 0 {
        doc.note_repair(format!(
            "scaling pages left {left} geospatial measure{} as {}: {} no longer match{} the scaled content",
            if left == 1 { "" } else { "s" },
            if left == 1 { "it was" } else { "they were" },
            if left == 1 { "it" } else { "they" },
            if left == 1 { "es" } else { "" }
        ));
    }
    let ratios = report.ratios_unchanged;
    if ratios > 0 {
        doc.note_repair(format!(
            "scaling pages left the ratio label of {ratios} measuring scale{} as {}: {} no longer say{} what a length on the scaled page stands for",
            if ratios == 1 { "" } else { "s" },
            if ratios == 1 { "it was" } else { "they were" },
            if ratios == 1 { "it" } else { "they" },
            if ratios == 1 { "s" } else { "" }
        ));
    }
    let patterns = report.patterns_unplaced;
    if patterns > 0 {
        doc.note_repair(format!(
            "scaling pages left {patterns} fill pattern{} unplaced: {} no longer line{} up with the scaled content",
            if patterns == 1 { "" } else { "s" },
            if patterns == 1 { "it" } else { "they" },
            if patterns == 1 { "s" } else { "" }
        ));
    }
    Ok(())
}

fn unscalable_measure() -> EditError {
    EditError::Invalid(
        "scaling these pages would put a measuring scale's factors outside the range a scale can hold; the document was not changed".into(),
    )
}

/// Refuses, without writing, what [`scale_pages`] refuses for measuring scales: a scale on the
/// pages that reads now and would not read rescaled, or a factor that can't be rescaled.
pub(crate) fn check_measures_rescale(doc: &pdfcraft_cos::Document, pages: &[usize], request: &crate::ScaleRequest) -> Result<(), EditError> {
    let reads = |d: pdfcraft_cos::Dict| pdfcraft_measure::Scale::read(doc, &pdfcraft_cos::Object::Dict(d)).is_ok();
    let pairs = pdfcraft_organize::rescaled_measures(doc, pages, request)?;
    if pairs.into_iter().any(|(was, is)| is.is_none_or(|is| reads(was) && !reads(is))) {
        return Err(unscalable_measure());
    }
    Ok(())
}

/// Whether each `/Measure` on the comments and viewports of `pages` reads as a scale, in order.
fn measures_read(doc: &pdfcraft_cos::Document, pages: &[usize]) -> Vec<bool> {
    let all = pdfcraft_model::pages(doc);
    let mut out = Vec::new();
    for page in pages.iter().filter_map(|i| all.get(*i)) {
        for key in [&b"Annots"[..], b"VP"] {
            let Some(list) = page.dict.get(key).map(|o| doc.resolve(o)) else { continue };
            for item in list.as_array().into_iter().flatten() {
                if let Some(m) = doc.resolve(item).as_dict().and_then(|d| d.get(b"Measure")) {
                    out.push(pdfcraft_measure::Scale::read(doc, m).is_ok());
                }
            }
        }
    }
    out
}

/// Strip the added-item markers from the items on the `scaled` pages; how many items that was.
/// An item stream an unscaled page also draws keeps its markers there: each scaled page drawing it
/// gets a copy without them.
fn unmark_scaled_items(doc: &mut pdfcraft_cos::Document, scaled: &std::collections::HashSet<usize>) -> Result<usize, EditError> {
    let invalid = |e: pdfcraft_cos::CosError| EditError::Edit(pdfcraft_edit::EditError::Invalid(e.to_string()));
    let list = pdfcraft_edit::list_added(doc);
    let kept: std::collections::HashSet<_> = list.iter().filter(|a| !scaled.contains(&a.page)).map(|a| a.obj).collect();
    let mut done = std::collections::HashSet::new();
    // Per scaled page, each shared item stream and the unmarked copy it draws instead.
    let mut repoint: std::collections::BTreeMap<usize, std::collections::HashMap<pdfcraft_cos::ObjRef, pdfcraft_cos::ObjRef>> =
        std::collections::BTreeMap::new();
    let mut n = 0usize;
    for a in list.iter().filter(|a| scaled.contains(&a.page)) {
        if !done.insert((a.page, a.obj)) {
            continue;
        }
        n = n.saturating_add(1);
        if !kept.contains(&a.obj) {
            doc.update_dict(a.obj, |d| {
                d.remove(b"PCAdded");
                d.remove(b"PCMark");
            })
            .map_err(invalid)?;
            continue;
        }
        let pdfcraft_cos::Object::Stream(mut copy) = (*doc.get(a.obj)).clone() else { continue };
        copy.dict.remove(b"PCAdded");
        copy.dict.remove(b"PCMark");
        let copy = doc.add(pdfcraft_cos::Object::Stream(copy));
        repoint.entry(a.page).or_default().insert(a.obj, copy);
    }
    if !repoint.is_empty() {
        let pages = pdfcraft_organize::pages(doc)?;
        for (page, map) in &repoint {
            let Some(page) = pages.get(*page).map(|p| p.obj) else { continue };
            repoint_contents(doc, page, map).map_err(invalid)?;
        }
    }
    Ok(n)
}

/// Make `page` draw each stream's replacement in `map` wherever its `/Contents` draws the stream,
/// leaving any array it shares with other pages as it is.
fn repoint_contents(
    doc: &mut pdfcraft_cos::Document,
    page: pdfcraft_cos::ObjRef,
    map: &std::collections::HashMap<pdfcraft_cos::ObjRef, pdfcraft_cos::ObjRef>,
) -> Result<(), pdfcraft_cos::CosError> {
    use pdfcraft_cos::Object;
    let contents = doc.get(page).as_dict().and_then(|d| d.get(b"Contents").cloned());
    let list = match contents {
        Some(Object::Array(items)) => items,
        Some(c @ Object::Ref(_)) => match &*doc.resolve(&c) {
            Object::Array(items) => items.clone(),
            _ => vec![c.clone()],
        },
        _ => return Ok(()),
    };
    let list = list.into_iter().map(|o| match o.as_ref().and_then(|r| map.get(&r)) {
        Some(to) => Object::Ref(*to),
        None => o,
    });
    let list = list.collect();
    doc.update_dict(page, |d| d.set(b"Contents".to_vec(), Object::Array(list)))
}

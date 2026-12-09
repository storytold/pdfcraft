//! Placing what a page draws with a matrix, without re-encoding it.

use pdfcraft_cos::Document;

use crate::EditError;
use crate::marks::matrix_number;
use crate::page_streams::PageStreams;
use crate::text::page_dict;

/// Wrap the page's content streams in `m`: what the page draws is placed by the matrix, with the
/// page's size, boxes and everything else in the file left as it is. Returns whether the page
/// had content to wrap.
pub fn transform_page_content(doc: &mut Document, page: usize, m: [f64; 6]) -> Result<bool, EditError> {
    let [a, b, c, d, e, f] = m;
    if !m.iter().all(|x| x.is_finite()) || [a, b, c, d].iter().all(|x| *x == 0.0) {
        return Err(EditError::Invalid("the page transform must be finite, and must not scale both axes to zero".into()));
    }
    let p = page_dict(doc, page)?;
    let Some(mut streams) = PageStreams::read(doc, &p.dict) else {
        return Err(EditError::Invalid(format!("the content of page {} could not be read", page.saturating_add(1))));
    };
    if streams.data.is_empty() {
        return Ok(false);
    }
    // One save/restore around every stream that makes up `/Contents`, so the matrix holds across
    // them: what separates the streams is bookmarking, not a change of state.
    let open = format!(
        "q\n{} {} {} {} {} {} cm\n",
        matrix_number(a),
        matrix_number(b),
        matrix_number(c),
        matrix_number(d),
        matrix_number(e),
        matrix_number(f)
    );
    streams.data[0] = [open.as_bytes(), streams.data[0].as_slice()].concat();
    let last = streams.data.len() - 1;
    streams.data[last].extend_from_slice(b"\nQ\n");
    let new: Vec<Option<Vec<u8>>> = std::mem::take(&mut streams.data).into_iter().map(Some).collect();
    streams.write(doc, p.obj, new)?;
    pdfcraft_annot::transform_annotations(doc, page, m).map_err(|e| {
        EditError::Invalid(format!("the annotations of page {} could not be placed with it: {e}", page.saturating_add(1)))
    })?;
    Ok(true)
}

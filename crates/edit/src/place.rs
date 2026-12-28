use super::marks::{MarkKind, matrix_number};
use super::{Dict, Document, EditError, ObjRef, Object, Stream};

pub(crate) fn page_list(doc: &Document) -> Vec<pdfcraft_model::Page> {
    pdfcraft_model::pages(doc)
}

pub(crate) fn check(pages: &[usize], count: usize) -> Result<(), EditError> {
    match pages.iter().find(|p| **p >= count) {
        Some(p) => Err(EditError::NoSuchPage(*p)),
        None => Ok(()),
    }
}

/// The page's `/Contents` as a list of stream references (inline content is promoted).
pub(crate) fn contents(doc: &mut Document, page: &pdfcraft_model::Page) -> Result<Vec<Object>, EditError> {
    let obj = doc.get(page.obj);
    let d = obj.as_dict().cloned().unwrap_or_default();
    Ok(match d.get(b"Contents").cloned() {
        None => Vec::new(),
        Some(Object::Ref(r)) => match doc.get(r).as_array() {
            Some(a) => a.clone(),
            None => vec![Object::Ref(r)],
        },
        Some(Object::Array(a)) => a,
        Some(other) => vec![Object::Ref(doc.add(other))],
    })
}

/// Add the font (and an opacity state) to the page's own resources.
pub(crate) fn add_resources(doc: &mut Document, page: &pdfcraft_model::Page, opacity: Option<f64>, content: Option<&[u8]>) -> Result<(), EditError> {
    let mut faces: Vec<(Vec<u8>, &str)> = Vec::new();
    for (name, base) in [(&b"PCHelv"[..], "Helvetica"), (b"PCTimes", "Times-Roman"), (b"PCCour", "Courier")] {
        // Helvetica always (marks use it); the others only when the content names them.
        if name != b"PCHelv" && !content.is_some_and(|c| c.windows(name.len() + 1).any(|w| w[0] == b'/' && &w[1..] == name)) {
            continue;
        }
        faces.push((name.to_vec(), base));
    }
    add_page_resources(doc, page, opacity, &faces)
}

/// The standard faces our own content names, by their usual resource name.
const STANDARD_FACES: [(&str, &str); 3] = [("PCHelv", "Helvetica"), ("PCTimes", "Times-Roman"), ("PCCour", "Courier")];

/// Make the standard faces `content` draws with available on the page, under names the page
/// doesn't already use for a font of its own, and return `content` spelled with those names. A
/// face the content doesn't name is not added.
pub(crate) fn add_named_faces(doc: &mut Document, page: &pdfcraft_model::Page, content: &[u8]) -> Result<Vec<u8>, EditError> {
    let fonts = page_fonts(doc, page);
    let mut renames: Vec<(&[u8], String)> = Vec::new();
    let mut missing: Vec<(Vec<u8>, &str)> = Vec::new();
    for (preferred, base) in STANDARD_FACES {
        if !crate::font_names::uses_font(content, preferred.as_bytes()) {
            continue;
        }
        let name = free_font_name(doc, &fonts, preferred, base);
        if !fonts.contains(name.as_bytes()) {
            missing.push((name.clone().into_bytes(), base));
        }
        if name != preferred {
            renames.push((preferred.as_bytes(), name));
        }
    }
    if !missing.is_empty() {
        add_page_resources(doc, page, None, &missing)?;
    }
    let renames: Vec<(&[u8], &[u8])> = renames.iter().map(|(from, to)| (*from, to.as_bytes())).collect();
    Ok(crate::font_names::rename_fonts(content, &renames).into_owned())
}

/// The fonts a page draws with: its own resources' or the ones it inherits.
pub(crate) fn page_fonts(doc: &Document, page: &pdfcraft_model::Page) -> Dict {
    let res = page.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default()
}

/// A name in `fonts` for the standard face `base` that can't take over a font the page already
/// draws with: `preferred` when it is free or already names exactly the dictionary
/// [`add_page_resources`] writes for that face, otherwise the first such `preferred_1`,
/// `preferred_2`… (one of the first `fonts.len() + 1` always is). A font with anything more
/// (`/ToUnicode`, `/Widths`…) is someone else's, even in the same face.
pub(crate) fn free_font_name(doc: &Document, fonts: &Dict, preferred: &str, base: &str) -> String {
    let usable = |name: &str| match fonts.get(name.as_bytes()) {
        None => true,
        Some(font) => doc.resolve(font).as_dict().is_some_and(|d| {
            d.len() == 4
                && d.name(b"Type") == Some(b"Font")
                && d.name(b"Subtype") == Some(b"Type1")
                && d.name(b"BaseFont") == Some(base.as_bytes())
                && d.name(b"Encoding") == Some(b"WinAnsiEncoding")
        }),
    };
    if usable(preferred) {
        return preferred.to_string();
    }
    (1..=fonts.len().saturating_add(1)).map(|k| format!("{preferred}_{k}")).find(|name| usable(name)).unwrap_or_else(|| preferred.to_string())
}

/// Add `fonts` (resource name, font) to the page's own resources.
pub(crate) fn add_page_fonts(doc: &mut Document, page: &pdfcraft_model::Page, fonts: &Dict) -> Result<(), EditError> {
    let mut res = page.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut all = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    for (name, font) in fonts.iter() {
        all.set(name.clone(), font.clone());
    }
    res.set(b"Font".to_vec(), Object::Dict(all));
    // The page gets its own (possibly copied) resources; shared dictionaries stay untouched.
    doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    Ok(())
}

/// Add the standard `faces` (resource name, base font) and an opacity state to the page's own
/// resources.
pub(crate) fn add_page_resources(
    doc: &mut Document,
    page: &pdfcraft_model::Page,
    opacity: Option<f64>,
    faces: &[(Vec<u8>, &str)],
) -> Result<(), EditError> {
    let mut res = page.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut fonts = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    for (name, base) in faces {
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("Type1"));
        font.set(b"BaseFont".to_vec(), Object::name(base));
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
        fonts.set(name.clone(), Object::Dict(font));
    }
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    if let Some(o) = opacity {
        let mut gs = res.get(b"ExtGState").map(|g| doc.resolve(g)).and_then(|g| g.as_dict().cloned()).unwrap_or_default();
        let mut s = Dict::new();
        s.set(b"Type".to_vec(), Object::name("ExtGState"));
        s.set(b"CA".to_vec(), Object::Real(o));
        s.set(b"ca".to_vec(), Object::Real(o));
        let name = format!("PCGS{}", (o * 100.0).round() as i64);
        gs.set(name.into_bytes(), Object::Dict(s));
        res.set(b"ExtGState".to_vec(), Object::Dict(gs));
    }
    // The page gets its own (possibly copied) resources; shared dictionaries stay untouched.
    doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    Ok(())
}

pub(crate) const WRAP_OPEN: &[u8] = b"q %PdfCraft\n";

/// Starts with an end of line, so a comment left open at the end of the content before it
/// can't swallow the `Q`. Older files have the close without it.
pub(crate) const WRAP_CLOSE: &[u8] = b"\nQ %PdfCraft\n";

pub(crate) const OLD_WRAP_CLOSE: &[u8] = b"Q %PdfCraft\n";

/// Whether `bytes` are a wrapper's close: canonical `EMC` closures, then the existing
/// graphics closures. Legacy closes without the leading newline remain valid on their own.
pub(crate) fn is_wrap_close(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while let Some(shorter) = rest.strip_prefix(b"\nEMC".as_slice()) {
        rest = shorter;
    }
    let legacy = rest.len() == bytes.len();
    loop {
        if rest == WRAP_CLOSE || (legacy && rest == OLD_WRAP_CLOSE) {
            return true;
        }
        match rest.strip_prefix(b"\nQ".as_slice()) {
            Some(shorter) => rest = shorter,
            None => return false,
        }
    }
}

/// A `Wrap`-tagged stream's role from its exact bytes: `Some(true)` for an open, `Some(false)`
/// for a close.
pub(crate) fn wrapper_role(doc: &Document, o: &Object) -> Option<bool> {
    if stream_tag(doc, o).as_deref() != Some("Wrap") {
        return None;
    }
    let Object::Stream(stream) = &*doc.resolve(o) else { return None };
    // Wrappers are a few bytes; one that decodes to more isn't PdfCraft's.
    let bytes = stream.decoded_within(64 * 1024).ok()?;
    if bytes == WRAP_OPEN { Some(true) } else { is_wrap_close(&bytes).then_some(false) }
}

#[cfg(test)]
pub(crate) fn stream_bytes(doc: &Document, o: &Object) -> Option<Vec<u8>> {
    match &*doc.resolve(o) {
        Object::Stream(s) => s.decoded().ok(),
        _ => None,
    }
}

/// The `/PCMark` tag in a content stream's dictionary: a mark kind, or `Wrap` for the q/Q
/// wrapper. Read from the dictionary, so finding marks never decompresses page content.
pub(crate) fn stream_tag(doc: &Document, o: &Object) -> Option<String> {
    let obj = doc.resolve(o);
    obj.as_dict()?.name(b"PCMark").map(|n| String::from_utf8_lossy(n).into_owned())
}

pub(crate) fn tagged(tag: &str) -> Dict {
    let mut d = Dict::new();
    d.set(b"PCMark".to_vec(), Object::name(tag));
    d
}

/// What placing a mark on top needs, from the page's actual operators (not the `/PCMark` tags,
/// which another writer may keep, copy or forge).
pub(crate) enum Isolation {
    /// The content parses cleanly with balanced `q`/`Q` and closed text objects and paths.
    /// `suffix`: the stream from which the content leaves graphics state set (or a comment open)
    /// that a mark on top must not inherit, so it needs a wrapper from there to the end.
    /// `wrappers`: PdfCraft wrapper pairs (open, close) as stream indexes.
    /// `marked`: unfinished marked-content sequences to close before a new mark.
    Clean { suffix: Option<usize>, wrappers: Vec<(usize, usize)>, marked: usize },
    /// The content could not be read that precisely (it doesn't decode, is too large, or has
    /// stray bytes, unbalanced `q`/`Q` or an unfinished text object or path). `unclosed` is
    /// the count of `q` left open at the end, when known. `marked` counts known unfinished
    /// marked-content sequences independently of graphics malformation, or zero when unknown.
    Unknown { unclosed: usize, marked: usize },
    /// Marked content nests past [`ISOLATION_MAX_DEPTH`]: how many sequences a mark on top would
    /// have to close (some may be hidden optional content) is unknown.
    TooDeep,
    /// The content is too large to read in full (too many streams, bytes or operators), so
    /// whether it leaves a marked-content sequence open is unknown.
    TooLarge,
}

pub(crate) const ISOLATION_MAX_STREAMS: usize = 100_000;

pub(crate) const ISOLATION_MAX_BYTES: usize = 128 * 1024 * 1024;

const ISOLATION_MAX_OPS: usize = 1_000_000;

pub(crate) const ISOLATION_MAX_DEPTH: usize = 10_000;

pub(crate) fn isolation(doc: &Document, list: &[Object]) -> Isolation {
    let unknown = Isolation::Unknown { unclosed: 0, marked: 0 };
    if list.len() > ISOLATION_MAX_STREAMS {
        return Isolation::TooLarge;
    }
    let mut remaining = ISOLATION_MAX_BYTES;
    let mut data = Vec::with_capacity(list.len());
    for object in list {
        let resolved = doc.resolve(object);
        let Object::Stream(stream) = &*resolved else { return unknown };
        // Past the byte allowance, as opposed to a stream that does not decode at all.
        let bytes = match stream.decoded_within(remaining) {
            Ok(bytes) => bytes,
            Err(e) if e.to_string().contains("exceeds the limit") => return Isolation::TooLarge,
            Err(_) => return unknown,
        };
        // Only decoded bytes count, so the limit is inclusive; the joins' separators are bounded by
        // ISOLATION_MAX_STREAMS.
        let Some(left) = remaining.checked_sub(bytes.len()) else { return Isolation::TooLarge };
        remaining = left;
        data.push(bytes);
    }
    let pieces = pdfcraft_content::Pieces::join(&data);
    let parsed = pieces.parse();
    if parsed.ops.len() > ISOLATION_MAX_OPS {
        return Isolation::TooLarge;
    }
    if parsed.skipped != 0 {
        return unknown;
    }
    let edges = pieces.comment_edges(&parsed);
    let (mut text_open, mut path_open, mut dirty, mut malformed) = (false, false, false, false);
    let mut stack: Vec<usize> = Vec::new();
    let (mut marked, mut marked_known) = (0usize, true);
    let mut split = 0;
    let mut previous_last = None;
    let mut wrappers = Vec::new();
    for op in &parsed.ops {
        let (first, last) = pieces.pieces_of(op);
        // A wrapper can only go in before a whole stream, outside graphics and marked-content
        // scopes, between operators, where no comment would swallow the wrapper's `q`.
        if stack.is_empty()
            && marked_known
            && marked == 0
            && !text_open
            && !path_open
            && !dirty
            && previous_last.is_none_or(|previous| first > previous)
            && !edges.get(first).is_some_and(|edge| edge.0)
        {
            split = first;
        }
        previous_last = Some(last);
        // Match the reader's tolerant operands: BMC uses the last name, BDC the last
        // name/object pair, and EMC ignores surplus operands. Invalid begins are ignored.
        let begin_marked = match op.op.as_slice() {
            b"BMC" => op.operands.last().is_some_and(|o| matches!(o, Object::Name(_))),
            b"BDC" => op.operands.len().checked_sub(2).and_then(|i| op.operands.get(i)).is_some_and(|o| matches!(o, Object::Name(_))),
            _ => false,
        };
        if marked_known {
            if begin_marked {
                if marked < ISOLATION_MAX_DEPTH {
                    marked += 1;
                } else {
                    // Once the budget is exceeded, later EMCs cannot restore a known depth.
                    marked_known = false;
                    marked = 0;
                }
            } else if op.is("EMC") {
                marked = marked.saturating_sub(1);
            }
        }
        match op.op.as_slice() {
            b"BT" if !text_open => text_open = true,
            b"ET" if text_open => text_open = false,
            b"BT" | b"ET" => malformed = true,
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*" => path_open = true,
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => path_open = false,
            _ => {}
        }
        match op.op.as_slice() {
            b"q" if op.operands.is_empty() && stack.len() < ISOLATION_MAX_DEPTH => stack.push(first),
            b"Q" if op.operands.is_empty() => match stack.pop() {
                Some(open) => {
                    // Only a standalone PdfCraft wrapper pair may later be removed again.
                    let wrap = |i: usize| list.get(i).is_some_and(|o| stream_tag(doc, o).as_deref() == Some("Wrap"));
                    if wrap(open)
                        && wrap(first)
                        && data.get(open).is_some_and(|d| d == WRAP_OPEN)
                        && data.get(first).is_some_and(|d| is_wrap_close(d))
                    {
                        wrappers.push((open, first));
                    }
                }
                None => malformed = true,
            },
            b"q" | b"Q" => malformed = true,
            _ if stack.is_empty() => dirty = true,
            _ => {}
        }
    }
    if !marked_known {
        return Isolation::TooDeep;
    }
    if malformed || text_open || path_open || !stack.is_empty() {
        return Isolation::Unknown { unclosed: if malformed { 0 } else { stack.len() }, marked };
    }
    let comment_open = edges.last().is_some_and(|edge| edge.1);
    Isolation::Clean { suffix: (dirty || comment_open || marked != 0).then_some(split), wrappers, marked }
}

/// Put a mark's content on a page: behind (with the behind-marks at the start) or on top
/// (appended, after wrapping the original content in q/Q).
pub(crate) fn place(doc: &mut Document, page: &pdfcraft_model::Page, kind: MarkKind, content: Vec<u8>, behind: bool) -> Result<ObjRef, EditError> {
    let mark = place_tagged(doc, page, kind.tag(), content, behind)?;
    #[cfg(test)]
    fail_after_mark_placement(kind)?;
    Ok(mark)
}

/// Put a mark's content on a page in the place of the stream at `at` in its `/Contents`: an
/// earlier mark of the same kind, which drew there in the state the content before it leaves, so
/// the new one needs no wrapper and keeps the old one's place among the page's other marks.
pub(crate) fn place_at(doc: &mut Document, page: &pdfcraft_model::Page, at: usize, kind: MarkKind, content: Vec<u8>) -> Result<ObjRef, EditError> {
    let mut list = contents(doc, page)?;
    let mark_ref = doc.add(Object::Stream(Stream::flate(tagged(kind.tag()), &content)));
    let slot = list.get_mut(at).ok_or_else(|| EditError::Invalid("the mark to replace is no longer on the page".into()))?;
    *slot = Object::Ref(mark_ref);
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
    #[cfg(test)]
    fail_after_mark_placement(kind)?;
    Ok(mark_ref)
}

/// Put a mark's content on a page at `at` in its `/Contents`, before the stream there (at the end
/// when `at` is the list's length): a second stream of a mark [`place_at`] put in an earlier one's
/// place, so the two keep that place together.
pub(crate) fn insert_at(doc: &mut Document, page: &pdfcraft_model::Page, at: usize, kind: MarkKind, content: Vec<u8>) -> Result<ObjRef, EditError> {
    let mut list = contents(doc, page)?;
    if at > list.len() {
        return Err(EditError::Invalid("the mark to replace is no longer on the page".into()));
    }
    let mark_ref = doc.add(Object::Stream(Stream::flate(tagged(kind.tag()), &content)));
    list.insert(at, Object::Ref(mark_ref));
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
    #[cfg(test)]
    fail_after_mark_placement(kind)?;
    Ok(mark_ref)
}

#[cfg(test)]
thread_local! {
    /// Force an error after N completed placements of one kind, on this test thread only.
    pub(crate) static MARK_PLACEMENT_FAILURE: std::cell::Cell<Option<(MarkKind, usize, usize)>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn fail_after_mark_placement(kind: MarkKind) -> Result<(), EditError> {
    MARK_PLACEMENT_FAILURE.with(|failure| {
        if let Some((target, after, completed)) = failure.get()
            && target == kind
        {
            let completed = completed.saturating_add(1);
            failure.set(Some((target, after, completed)));
            if completed == after {
                return Err(EditError::Invalid("injected mark placement failure".into()));
            }
        }
        Ok(())
    })
}

/// Put content on a page, tagged `tag` (see [`place`]). On top, whatever graphics state the
/// content before leaves set (a `cm`, a clip, text state…) must not reach the mark, including
/// content appended after an earlier PdfCraft wrapper by another tool (#3084): the stretch of
/// content that leaves state set is wrapped in q/Q, once. Any known unfinished marked-content
/// sequences are closed at the end too, so hidden optional content cannot hide the new mark; when
/// their number is unknown, nothing is placed on top. Returns the new content stream.
pub(crate) fn place_tagged(doc: &mut Document, page: &pdfcraft_model::Page, tag: &str, content: Vec<u8>, behind: bool) -> Result<ObjRef, EditError> {
    place_tagged_sized(doc, page, tag, content, behind, false)
}

/// [`place_tagged`]; with `wrap_large`, content too large to read in full is wrapped whole, as
/// content that cannot be read precisely is, instead of refusing the mark.
fn place_tagged_sized(
    doc: &mut Document,
    page: &pdfcraft_model::Page,
    tag: &str,
    content: Vec<u8>,
    behind: bool,
    wrap_large: bool,
) -> Result<ObjRef, EditError> {
    let mut list = contents(doc, page)?;
    // The behind-marks at the start: backgrounds in the order added, then watermarks.
    let behind_kinds = [MarkKind::Background.tag(), MarkKind::Watermark.tag()];
    let behind_marks = list.iter().take_while(|o| stream_tag(doc, o).is_some_and(|t| behind_kinds.contains(&t.as_str()))).count();
    // A background past them, inside content that went first (a scaled page's), can't be painted
    // over from here: a new background or watermark behind the content would go under it.
    if behind
        && behind_kinds.contains(&tag)
        && list.iter().skip(behind_marks).any(|o| stream_tag(doc, o).as_deref() == Some(MarkKind::Background.tag()))
    {
        let (what, then) = if tag == MarkKind::Background.tag() {
            ("a new background would go under it", "replace the background instead")
        } else {
            ("a new watermark behind the content would be hidden by it", "put the watermark on top instead")
        };
        return Err(EditError::Invalid(format!("this page's background is drawn inside content placed before it, so {what}: {then}")));
    }
    let wrap = if behind {
        None
    } else {
        match isolation(doc, &list) {
            Isolation::Clean { suffix, marked, .. } => suffix.map(|split| (split, 0, marked)),
            // Content that can't be read precisely is wrapped whole, as before: after the
            // behind-marks at the start. A `q` it leaves open is closed at its end, where
            // closing it changes nothing already drawn.
            Isolation::Unknown { unclosed, marked } => (behind_marks < list.len()).then_some((behind_marks, unclosed, marked)),
            // Content left inside an optional-content sequence it cannot close could be hidden.
            Isolation::TooDeep => return Err(too_deep_on_top()),
            Isolation::TooLarge if wrap_large => (behind_marks < list.len()).then_some((behind_marks, 0, 0)),
            Isolation::TooLarge => return Err(too_large_on_top()),
        }
    };
    let mark_ref = doc.add(Object::Stream(Stream::flate(tagged(tag), &content)));
    let mark = Object::Ref(mark_ref);
    if behind {
        // Right after the backgrounds already there, so a new background is painted over the
        // older ones (#3591) and a watermark over all of them. Not after the watermarks: on a
        // page with no content, one on top is at the start too and can't be told apart, so a
        // newer watermark behind goes under the older ones.
        let at = list.iter().take(behind_marks).rposition(|o| stream_tag(doc, o).as_deref() == Some(MarkKind::Background.tag())).map_or(0, |i| i + 1);
        list.insert(at, mark);
    } else {
        if let Some((split, unclosed, marked)) = wrap {
            let mut close_bytes = b"\nEMC".repeat(marked);
            close_bytes.extend_from_slice(&b"\nQ".repeat(unclosed));
            close_bytes.extend_from_slice(WRAP_CLOSE);
            let open = Object::Ref(doc.add(Object::Stream(Stream::from_raw(tagged("Wrap"), WRAP_OPEN.to_vec()))));
            let close = Object::Ref(doc.add(Object::Stream(Stream::from_raw(tagged("Wrap"), close_bytes))));
            list.insert(split.min(list.len()), open);
            list.push(close);
        }
        list.push(mark);
    }
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
    Ok(mark_ref)
}

/// Draw `ops`, written for the space whose CTM is `ctm`, on top of everything on `page`, tagged
/// `Edited`. A rewritten invisible paragraph goes here when [`revealed_under_paint`]: an OCR
/// layer written before the scan image it lies under would keep the revealed text hidden (#3973).
pub(crate) fn draw_on_top(doc: &mut Document, page: &pdfcraft_model::Page, ctm: [f64; 6], ops: &[pdfcraft_content::Op]) -> Result<(), EditError> {
    if ops.is_empty() {
        return Ok(());
    }
    use pdfcraft_content::Op;
    let mut all = vec![Op::new("q", vec![]), Op::new("cm", ctm.iter().map(|v| pdfcraft_content::num(*v)).collect())];
    all.extend_from_slice(ops);
    all.push(Op::new("Q", vec![]));
    place_tagged(doc, page, "Edited", pdfcraft_content::serialize_ops(&all), false).map(drop)
}

/// Where a rewritten paragraph can be drawn, in user space ([`revealed_under_paint`]).
pub(crate) struct Reach {
    /// The paragraph's old box, where its cover goes.
    pub rect: [f64; 4],
    /// The move asked for (`BlockStyle::offset`).
    pub offset: [f64; 2],
    /// The widest line the rewrite may draw, how many lines it has, and how far apart they are.
    pub width: f64,
    pub rows: usize,
    pub pitch: f64,
    pub upright: bool,
}

impl Reach {
    /// The old box and the moved one, grown to `width` either way (alignment may grow a line left
    /// or right), down to `rows` lines and up one `pitch` above its top (a larger size on the first line, however many lines the old box had); turned text grows by the lines' diagonal every way.
    /// Unbounded when a number is not finite.
    pub(crate) fn bounds(&self) -> [f64; 4] {
        const UNBOUNDED: [f64; 4] = [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY];
        let ([dx, dy], r) = (self.offset, self.rect);
        if !r.iter().chain(&self.offset).chain([&self.width, &self.pitch]).all(|v| v.is_finite()) {
            return UNBOUNDED;
        }
        let moved = [r[0] + dx, r[1] + dy, r[2] + dx, r[3] + dy];
        let rows = f64::from(u32::try_from(self.rows).unwrap_or(u32::MAX));
        let (width, height) = (self.width.abs(), self.pitch.abs() * rows);
        let grown = if self.upright {
            [moved[0].min(moved[2] - width), moved[1].min(moved[3] - height), moved[2].max(moved[0] + width), moved[3] + self.pitch.abs()]
        } else {
            let d = width.hypot(height);
            [moved[0] - d, moved[1] - d, moved[2] + d, moved[3] + d]
        };
        let b = [r[0].min(grown[0]), r[1].min(grown[1]), r[2].max(grown[2]), r[3].max(grown[3])];
        if b.iter().all(|v| v.is_finite()) { b } else { UNBOUNDED }
    }
}

/// Whether a rewritten paragraph that was `invisible` goes on top of page `page`: something after
/// operator `at` of the page's joined `ops` paints over `reach` (user space, [`Reach::bounds`]), as the scan image
/// does over an OCR layer written before it (#3973). XObjects count where they are drawn; an inline
/// image or a shading after it counts anywhere, and so does any XObject when the page's images
/// cannot be listed.
pub(crate) fn revealed_under_paint(doc: &Document, page: usize, invisible: bool, reach: [f64; 4], ops: &[pdfcraft_content::Op], at: usize) -> bool {
    let later = ops.get(at..).unwrap_or_default();
    if !invisible || later.iter().any(|op| op.is("BI") || op.is("sh")) {
        return invisible;
    }
    later.iter().any(|op| op.is("Do")) && crate::images::painted_over(doc, page, reach, at).unwrap_or(true)
}

/// The operators to draw on top of the page ([`draw_on_top`]): all of `paragraph` when `over`,
/// none otherwise. The page was checked to take them ([`check_on_top`]) before the edit began.
pub(crate) fn lift_on_top(over: bool, paragraph: &mut Vec<pdfcraft_content::Op>) -> Vec<pdfcraft_content::Op> {
    if over { std::mem::take(paragraph) } else { Vec::new() }
}

fn too_large_on_top() -> EditError {
    EditError::Invalid("the page's content is too large to check for open marked content before adding anything on top of it".into())
}

fn too_deep_on_top() -> EditError {
    EditError::Invalid("the page's marked content is nested too deeply to add anything on top of it".into())
}

/// The refusal [`place_tagged`] gives for a mark on top of `page`, checked before an edit changes
/// anything (removing old marks, adding resources) so a refused edit leaves the document as it was.
pub(crate) fn check_on_top(doc: &Document, page: &pdfcraft_model::Page) -> Result<(), EditError> {
    match isolation(doc, &content_list(doc, page)) {
        Isolation::TooDeep => Err(too_deep_on_top()),
        Isolation::TooLarge => Err(too_large_on_top()),
        _ => Ok(()),
    }
}

/// The streams of a page's /Contents, read without changing the document.
pub(crate) fn content_list(doc: &Document, page: &pdfcraft_model::Page) -> Vec<Object> {
    let obj = doc.get(page.obj);
    match obj.as_dict().and_then(|d| d.get(b"Contents")) {
        None => Vec::new(),
        Some(Object::Ref(r)) => doc.get(*r).as_array().cloned().unwrap_or_else(|| vec![Object::Ref(*r)]),
        Some(Object::Array(a)) => a.clone(),
        Some(other) => vec![other.clone()],
    }
}

/// Put content tagged `tag` first inside the q/Q wrapper, so it applies to the page's original
/// content and nothing else (a header's shrink). A page without a wrapper has no original content
/// on it and is left alone. Returns the new content stream, if one was placed.
pub(crate) fn place_inside_wrapper(
    doc: &mut Document,
    page: &pdfcraft_model::Page,
    tag: &str,
    content: Vec<u8>,
) -> Result<Option<ObjRef>, EditError> {
    let mut list = contents(doc, page)?;
    let Some(open) = first_wrapper(doc, &list) else { return Ok(None) };
    let stream = doc.add(Object::Stream(Stream::flate(tagged(tag), &content)));
    list.insert(open + 1, Object::Ref(stream));
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
    Ok(Some(stream))
}

/// The first `Wrap`-tagged stream in `list`, which [`place_inside_wrapper`] puts content after.
pub(crate) fn first_wrapper(doc: &Document, list: &[Object]) -> Option<usize> {
    list.iter().position(|o| stream_tag(doc, o).as_deref() == Some("Wrap"))
}

/// Draw `content` on top of a page (0-based) as permanent page content. A standard face it selects
/// with `Tf` (`/PCHelv`, `/PCTimes`, `/PCCour`) is added to the page, under another name where the
/// page already uses that one for a font of its own. `content` must not hold an inline image (`BI …
/// EI`): its data would be read as content when the fonts are looked for. The stream is tagged
/// `tag` (not a mark kind, so Remove never takes it away); the original content is wrapped in q/Q
/// first. Used for applied redaction boxes. Returns the new content stream.
pub fn stamp(doc: &mut Document, page: usize, tag: &str, content: Vec<u8>) -> Result<ObjRef, EditError> {
    stamp_with_fonts(doc, page, tag, &mut pdfcraft_fonts::TextPlan::default(), |_| content)
}

/// Draw the content `make` builds on top of a page, with the standard faces it selects added as
/// [`stamp`] does (and with the same limit on inline images), and the plan's Type3 fonts added to the page's resources first (so the content can reference
/// them by the names the plan carries). The original content is wrapped in q/Q first; the
/// stream is tagged `tag` (not a mark kind, so Remove never takes it away). This is how the
/// OCR text layers get their Unicode faces (see [`add_type3_fonts`]). Returns the new content
/// stream.
pub fn stamp_with_fonts(
    doc: &mut Document,
    page: usize,
    tag: &str,
    plan: &mut pdfcraft_fonts::TextPlan,
    make: impl FnOnce(&pdfcraft_fonts::TextPlan) -> Vec<u8>,
) -> Result<ObjRef, EditError> {
    stamp_sized(doc, page, tag, plan, make, false)
}

/// [`stamp`] for the boxes of an applied redaction. The content under the marks is already gone,
/// so a page too large to check for open marked content (see [`stamp`]) still takes the box, with
/// the original content wrapped whole, rather than failing the whole redaction. `content` has the
/// same limit on inline images as in [`stamp`].
pub fn stamp_redaction(doc: &mut Document, page: usize, tag: &str, content: Vec<u8>) -> Result<ObjRef, EditError> {
    stamp_sized(doc, page, tag, &mut pdfcraft_fonts::TextPlan::default(), |_| content, true)
}

fn stamp_sized(
    doc: &mut Document,
    page: usize,
    tag: &str,
    plan: &mut pdfcraft_fonts::TextPlan,
    make: impl FnOnce(&pdfcraft_fonts::TextPlan) -> Vec<u8>,
    wrap_large: bool,
) -> Result<ObjRef, EditError> {
    let all = page_list(doc);
    check(&[page], all.len())?;
    if wrap_large {
        // Only a page too deeply nested is refused; a page too large is wrapped whole.
        if matches!(isolation(doc, &content_list(doc, &all[page])), Isolation::TooDeep) {
            return Err(too_deep_on_top());
        }
    } else {
        check_on_top(doc, &all[page])?;
    }
    add_type3_fonts(doc, page, plan)?;
    let content = make(plan);
    let all = page_list(doc);
    let content = add_named_faces(doc, &all[page], &content)?;
    let p = page_list(doc).swap_remove(page);
    place_tagged_sized(doc, &p, tag, content, false, wrap_large)
}

/// Add the plan's Type3 fonts to a page's (0-based) resources, building each font once and
/// sharing the object with every page that uses it. Fills in each planned font's resource name
/// (`PCOcr`, `PCOcr1`, … — a name free on the page being registered: a font built for an
/// earlier page keeps its name only where that name is free or already that font) and object;
/// the content generators read the names from the plan, so this must run before they are
/// called for each page.
pub fn add_type3_fonts(doc: &mut Document, page: usize, plan: &mut pdfcraft_fonts::TextPlan) -> Result<(), EditError> {
    if plan.fonts.is_empty() {
        return Ok(());
    }
    let all = page_list(doc);
    check(&[page], all.len())?;
    let p = &all[page];
    let mut res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut fonts = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    for i in 0..plan.fonts.len() {
        let object = match plan.fonts[i].object {
            Some(r) => {
                // Built for an earlier page under a name that was free THERE. On this page the
                // name may already be another font (the page's own, or an earlier OCR layer's):
                // then this page gets a free name of its own, and the plan carries it for the
                // content written next.
                let taken = fonts.get(plan.fonts[i].name.as_bytes()).is_some_and(|o| o.as_ref() != Some(r));
                if taken {
                    plan.fonts[i].name = super::text::unique_font_name(&fonts, "PCOcr");
                }
                r
            }
            None => {
                let glyphs = plan.fonts[i].glyphs.iter().map(|(ch, g)| (*ch, super::text::glyph_path(g), g.width)).collect::<Vec<_>>();
                let dict = super::text::type3_font_dict(doc, &glyphs)?;
                let r = doc.add(Object::Dict(dict));
                plan.fonts[i].name = super::text::unique_font_name(&fonts, "PCOcr");
                plan.fonts[i].object = Some(r);
                r
            }
        };
        fonts.set(plan.fonts[i].name.as_bytes().to_vec(), Object::Ref(object));
    }
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    // The page gets its own (possibly copied) resources; shared dictionaries stay untouched.
    let obj = p.obj;
    doc.update_dict(obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    Ok(())
}

pub(crate) fn begin(kind: MarkKind, subtype: &str, matrix: [f64; 6]) -> String {
    format!(
        "q\n/Artifact <</Type /Pagination /Subtype /{subtype} /PCMark /{}>> BDC\n{} {} {} {} {} {} cm\n",
        kind.tag(),
        matrix_number(matrix[0]),
        matrix_number(matrix[1]),
        matrix_number(matrix[2]),
        matrix_number(matrix[3]),
        matrix_number(matrix[4]),
        matrix_number(matrix[5])
    )
}

pub(crate) const END: &str = "EMC\nQ\n";

/// The refusal for page text with `c`, which nothing here can draw.
pub(crate) fn undrawable(c: char) -> EditError {
    EditError::Invalid(undrawable_message(c))
}

/// The wording of the refusal for text with `c`, which the standard fonts can't draw.
pub fn undrawable_message(c: char) -> String {
    format!("the standard fonts can't draw \"{c}\" (U+{:04X}); only Western European characters can be added as text for now", u32::from(c))
}

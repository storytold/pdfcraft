use pdfcraft_fonts::shaped_text::{is_thai, thai_refusal, thai_width};

use super::marks::{
    Background, Context, HeaderFooter, HeaderFooterMark, MarkKind, MarkText, SETTINGS_KEY, Watermark, add_picture_resource, bates_start, expand,
    matrix_number, n, picture, read, rgb, sample_lines, shrink_matrix,
};
use super::place::{
    END, Isolation, add_page_resources, add_resources, begin, check, check_on_top, content_list, contents, first_wrapper, free_font_name, insert_at,
    isolation, page_fonts, page_list, place, place_at, place_inside_wrapper, stream_tag, wrapper_role,
};
use super::{Document, EditError, ObjRef, Object, added, backdrop, helvetica_width, mark_font};

/// Commit one complete mark operation only after every selected page succeeds. The snapshot
/// shares original bytes, cross-references, caches and unchanged objects; only the overlay table
/// and document metadata are copied. Dropping a failed stage also drops removed marks, changed
/// page/resources/backdrop dictionaries and new objects, including the allocation cursor.
fn apply_mark_transaction(doc: &mut Document, apply: impl FnOnce(&mut Document) -> Result<(), EditError>) -> Result<(), EditError> {
    let mut staged = doc.clone();
    apply(&mut staged)?;
    *doc = staged;
    Ok(())
}

/// Add a header and footer to `pages` (0-based). With `replace`, existing headers and footers on
/// those pages are removed first (Acrobat's Replace Existing). The whole call is atomic:
/// on error, the document (including earlier selected pages) is unchanged.
pub fn add_header_footer(doc: &mut Document, pages: &[usize], hf: &HeaderFooter, replace: bool, cx: &Context) -> Result<(), EditError> {
    let replacing = if replace { Replacing::OnThosePages } else { Replacing::Nothing };
    apply_mark_transaction(doc, |staged| add_header_footer_in_place(staged, pages, hf, replacing, cx))
}

/// Replace one header and footer: `old` (settings from [`header_footers`]) goes from every page
/// it is on and `hf` is added to `pages`. Any other header or footer stays, on those pages too
/// (#5785). On a page `old` was on, `hf` takes its place among the page's marks, so one added
/// after `old` still draws over it; on the others it goes on top. The whole call is atomic.
pub fn update_header_footer(doc: &mut Document, old: &HeaderFooter, pages: &[usize], hf: &HeaderFooter, cx: &Context) -> Result<(), EditError> {
    apply_mark_transaction(doc, |staged| add_header_footer_in_place(staged, pages, hf, Replacing::Only(old), cx))
}

/// How many different headers and footers [`header_footers`] lists: enough for any real document,
/// and a limit on the work a file with a different one in every stream can ask for.
const MAX_HEADER_FOOTERS: usize = 256;

/// The settings a content stream records for its header and footer, if it records any.
fn recorded_settings(doc: &Document, stream: &Object) -> Option<HeaderFooter> {
    if stream_tag(doc, stream).as_deref() != Some(MarkKind::HeaderFooter.tag()) {
        return None;
    }
    read(doc, stream, |s| HeaderFooter::from_object(doc, s.as_dict()?.get(SETTINGS_KEY)?))
}

/// The most bytes of recorded text one scan of a document converts: the text of hundreds of
/// thousands of real headers, yet a bound on a file that repeats a large one in every stream.
const MAX_SCAN_TEXT: usize = 16 * 1024 * 1024;

/// One scan of a document's headers and footers. A stream, or a settings entry, given by reference
/// is read once however many pages share it, and the text converted in all is bounded
/// ([`MAX_SCAN_TEXT`]): a file repeating its settings can't make listing them slow.
struct Scan {
    found: Vec<HeaderFooterMark>,
    streams: std::collections::HashMap<ObjRef, Recorded>,
    settings: std::collections::HashMap<ObjRef, Recorded>,
    budget: usize,
    /// Some settings went [`Recorded::Unread`].
    unread: bool,
}

/// What a content stream records.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Recorded {
    /// No header and footer, or one whose settings can't be read (from before they were recorded,
    /// another tool's, or unreadable).
    Nothing,
    /// Settings past the scan's text budget ([`MAX_SCAN_TEXT`]), not read: they may be any
    /// header and footer's, so a listed one may be on more pages than the scan found.
    Unread,
    /// Settings, listed as `found[k]`, or not listed (`None`) past [`MAX_HEADER_FOOTERS`].
    Settings(Option<usize>),
}

impl Scan {
    fn of(doc: &Document) -> Self {
        let mut scan = Self { found: Vec::new(), streams: Default::default(), settings: Default::default(), budget: MAX_SCAN_TEXT, unread: false };
        for (i, page) in page_list(doc).iter().enumerate() {
            for o in content_list(doc, page).iter() {
                if let Recorded::Settings(Some(k)) = scan.stream(doc, o)
                    && let Some(mark) = scan.found.get_mut(k)
                    && mark.pages.last() != Some(&i)
                {
                    mark.pages.push(i);
                }
            }
        }
        scan
    }

    fn stream(&mut self, doc: &Document, o: &Object) -> Recorded {
        let Object::Ref(r) = o else { return self.read_stream(doc, o) };
        if let Some(known) = self.streams.get(r) {
            return *known;
        }
        let recorded = self.read_stream(doc, o);
        self.streams.insert(*r, recorded);
        recorded
    }

    fn read_stream(&mut self, doc: &Document, o: &Object) -> Recorded {
        if stream_tag(doc, o).as_deref() != Some(MarkKind::HeaderFooter.tag()) {
            return Recorded::Nothing;
        }
        read(doc, o, |s| Some(self.entry(doc, s.as_dict()?.get(SETTINGS_KEY)?))).unwrap_or(Recorded::Nothing)
    }

    /// A stream's [`SETTINGS_KEY`] entry.
    fn entry(&mut self, doc: &Document, value: &Object) -> Recorded {
        let Object::Ref(r) = value else { return self.read_settings(doc, value) };
        if let Some(known) = self.settings.get(r) {
            return *known;
        }
        let recorded = self.read_settings(doc, value);
        self.settings.insert(*r, recorded);
        recorded
    }

    fn read_settings(&mut self, doc: &Document, value: &Object) -> Recorded {
        let Some(settings) = HeaderFooter::from_object_within(doc, value, &mut self.budget) else {
            // Running out of budget spends all of it.
            if self.budget == 0 {
                self.unread = true;
                return Recorded::Unread;
            }
            return Recorded::Nothing;
        };
        if let Some(k) = self.found.iter().position(|m| m.settings == settings) {
            return Recorded::Settings(Some(k));
        }
        if self.found.len() >= MAX_HEADER_FOOTERS {
            return Recorded::Settings(None);
        }
        self.found.push(HeaderFooterMark { pages: Vec::new(), settings });
        Recorded::Settings(Some(self.found.len() - 1))
    }
}

/// The headers and footers that record their settings, in page order, each with the pages it is
/// on. Marks from before settings were recorded, or from another tool, are not listed. In a file
/// recording more text than one scan reads ([`MAX_SCAN_TEXT`]) a mark may be on more pages than
/// it lists, and [`remove_header_footer`] refuses rather than leave it on the others.
pub fn header_footers(doc: &Document) -> Vec<HeaderFooterMark> {
    Scan::of(doc).found
}

/// The header and footer added last to page `page` (0-based): `Some(None)` when it records no
/// settings (from before they were recorded, or another tool), `None` when the page has none.
/// Each mark's own stream goes on top of the page's content, so the last one is the newest; a
/// shrink goes underneath, inside the wrapper, and is never last.
pub fn newest_header_footer(doc: &Document, page: usize) -> Option<Option<HeaderFooter>> {
    let page = page_list(doc).into_iter().nth(page)?;
    let content = content_list(doc, &page);
    let newest = content.iter().rev().find(|o| stream_tag(doc, o).as_deref() == Some(MarkKind::HeaderFooter.tag()))?;
    Some(recorded_settings(doc, newest))
}

/// Where in a page's content list `list` the header and footer recorded with `old` draws: the
/// last stream that records `old`, not counting shrinks, which go first inside the wrapper
/// ([`place_inside_wrapper`]) and draw nothing. `None` when it is not on the page.
fn mark_slot(doc: &Document, list: &[Object], old: &HeaderFooter) -> Option<usize> {
    let shrinks = first_wrapper(doc, list).map_or(0..0, |open| {
        let start = open.saturating_add(1);
        let run = list.iter().skip(start).take_while(|o| stream_tag(doc, o).as_deref() == Some(MarkKind::HeaderFooter.tag())).count();
        start..start.saturating_add(run)
    });
    list.iter().enumerate().rev().find(|(i, o)| !shrinks.contains(i) && recorded_settings(doc, o).as_ref() == Some(old)).map(|(i, _)| i)
}

/// Pages (0-based) with a header and footer that records no settings: Update can only replace
/// those page-wide, as it did before settings were recorded.
pub fn unrecorded_header_footer_pages(doc: &Document) -> Vec<usize> {
    let tagged = |o: &Object| stream_tag(doc, o).as_deref() == Some(MarkKind::HeaderFooter.tag());
    let mut scan = Scan::of(doc);
    page_list(doc)
        .iter()
        .enumerate()
        .filter(|(_, page)| content_list(doc, page).iter().any(|o| tagged(o) && scan.stream(doc, o) == Recorded::Nothing))
        .map(|(i, _)| i)
        .collect()
}

/// Which existing headers and footers an added one takes the place of.
#[derive(Clone, Copy)]
enum Replacing<'a> {
    Nothing,
    OnThosePages,
    Only(&'a HeaderFooter),
}

fn add_header_footer_in_place(doc: &mut Document, pages: &[usize], hf: &HeaderFooter, replacing: Replacing, cx: &Context) -> Result<(), EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    if let Some(why) = hf.text.iter().find_map(|t| thai_refusal(t)) {
        return Err(EditError::Invalid(why));
    }
    hf.check()?;
    // Page numbers count up from start_number, so the last selected page needs the most room.
    // Refuse the whole run before drawing anything: headers applied to some pages and then a
    // failed page number would leave the document half changed.
    let last_number = u64::from(hf.start_number)
        .checked_add(pages.len().saturating_sub(1) as u64)
        .ok_or_else(|| EditError::Invalid("the header page numbers are too large".into()))?;
    if last_number > u64::from(u32::MAX) {
        return Err(EditError::Invalid(format!(
            "the header start number {} leaves no room for {} pages (page numbers stop at {})",
            hf.start_number,
            pages.len(),
            u32::MAX
        )));
    }
    // The same goes for Bates numbers: the last selected page must still fit in a u64.
    let bates0 = hf.text.iter().find_map(|t| bates_start(t)).unwrap_or(1);
    if bates0.checked_add(pages.len().saturating_sub(1) as u64).is_none() {
        return Err(EditError::Invalid(format!(
            "the Bates start number {bates0} leaves no room for {} pages (Bates numbers stop at {})",
            pages.len(),
            u64::MAX
        )));
    }
    let has_bates = hf.text.iter().any(|t| bates_start(t).is_some());
    // Shrinking needs room on every page: refuse before anything is drawn or replaced.
    let shrinks = pages
        .iter()
        .map(|&i| hf.shrink.then(|| shrink_matrix(hf, all[i].display_size(doc), all[i].view_matrix(doc))).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    for &i in pages {
        check_on_top(doc, &all[i])?;
    }
    // Lines the standard faces can't draw are drawn in the bundled face (#2013): one copy for
    // the whole run, the one the first page already has when it is updated.
    let first = pages.first().and_then(|&i| all.get(i));
    let lines: Vec<String> = hf.text.iter().filter(|t| !t.trim().is_empty()).flat_map(|t| sample_lines(t)).collect();
    let bundled = mark_font::MarkFont::for_lines(doc, first, lines.iter().map(String::as_str))?;
    match replacing {
        Replacing::Nothing => {}
        Replacing::OnThosePages => {
            remove_marks(doc, pages, MarkKind::HeaderFooter)?;
        }
        Replacing::Only(old) => {
            // Where the new one goes, `old` stays for now, to mark its place.
            remove_recorded(doc, old, pages)?;
        }
    }
    let settings = hf.to_object();
    let all = page_list(doc);
    let count = all.len();
    let number_of = |k: usize| {
        u32::try_from(u64::from(hf.start_number) + k as u64).map_err(|_| EditError::Invalid("the header page numbers are too large".into()))
    };
    let bates_of = |k: usize| bates0.checked_add(k as u64).ok_or_else(|| EditError::Invalid("the Bates numbers are too large".into()));
    // Every Thai line drawn on any page (a Bates prefix may join a template's Thai), for its fonts.
    let mut thai_lines = std::collections::BTreeSet::new();
    if hf.text.iter().any(|t| t.chars().any(is_thai)) {
        for k in 0..pages.len() {
            let (number, bates) = (number_of(k)?, bates_of(k)?);
            thai_lines.extend(hf.text.iter().flat_map(|t| expand(t, number, count, bates, cx).lines().map(str::to_owned).collect::<Vec<_>>()));
        }
    }
    let thai = MarkText::new(doc, &all, pages, thai_lines.iter().map(String::as_str))?;
    for (k, &i) in pages.iter().enumerate() {
        let page = &all[i];
        let (number, bates) = (number_of(k)?, bates_of(k)?);
        // The page resource the face is added under: the usual name, unless the page already
        // draws another font by it, which must not change under the header.
        let preferred = match hf.font {
            added::Family::Helvetica => "PCHelv",
            added::Family::Times => "PCTimes",
            added::Family::Courier => "PCCour",
        };
        let base = hf.font.base_font(false, false);
        let resource = free_font_name(doc, &page_fonts(doc, page), preferred, base);
        let bundled_name = bundled.as_ref().map(|b| b.name_in(&page_fonts(doc, page)));
        // Bates slots get a stream of their own, so removing Bates numbers leaves the rest.
        let in_bundled = bundled.as_ref().zip(bundled_name.as_ref().map(|(name, _)| name.as_slice()));
        let draw = Slots { hf, size: page.display_size(doc), number, count, bates, cx, resource: &resource, thai: &thai, bundled: in_bundled };
        let mut streams: Vec<(bool, Vec<u8>)> = Vec::new();
        for b in [false, true] {
            if let Some(body) = draw.body(|t| bates_start(t).is_some() == b)? {
                let mut content = begin(MarkKind::HeaderFooter, "Header", page.view_matrix(doc)).into_bytes();
                content.extend(body);
                content.extend_from_slice(END.as_bytes());
                streams.push((b, content));
            }
        }
        // A name already there is that very font (see `free_font_name`): left as it is.
        if !page_fonts(doc, page).contains(resource.as_bytes()) {
            add_page_resources(doc, page, None, &[(resource.into_bytes(), base)])?;
        }
        thai.add_to(doc, &page_list(doc)[i])?;
        if let (Some(b), Some((name, true))) = (&bundled, &bundled_name) {
            let page = page_list(doc).get(i).cloned().ok_or(EditError::NoSuchPage(i))?;
            b.add_to_page(doc, &page, name)?;
        }
        let page = &page_list(doc)[i];
        let slot = match replacing {
            Replacing::Only(old) => mark_slot(doc, &content_list(doc, page), old),
            Replacing::Nothing | Replacing::OnThosePages => None,
        };
        let mut previous: Option<ObjRef> = None;
        for (j, (b, content)) in streams.into_iter().enumerate() {
            let page = &page_list(doc)[i];
            // In `old`'s place, the first stream takes its slot and the second goes right after.
            // Otherwise the first goes on top, and the second right after it: placing it again
            // would wrap the page, shrink included, a second time.
            let after_first = previous.and_then(|p| content_list(doc, page).iter().position(|o| o.as_ref() == Some(p)));
            let mark = match (slot, after_first) {
                (Some(at), _) if j == 0 => place_at(doc, page, at, MarkKind::HeaderFooter, content)?,
                (Some(at), _) => insert_at(doc, page, at.saturating_add(j), MarkKind::HeaderFooter, content)?,
                (None, Some(at)) => insert_at(doc, page, at.saturating_add(1), MarkKind::HeaderFooter, content)?,
                (None, None) => place(doc, page, MarkKind::HeaderFooter, content, false)?,
            };
            previous = Some(mark);
            doc.update_dict(mark, |d| mark_header_footer(d, &settings, b))?;
        }
        if let Some(Some(m)) = shrinks.get(k) {
            let cm = format!("{} cm\n", m.map(matrix_number).join(" "));
            let page = &page_list(doc)[i];
            // The shrink goes with its header: it records the same settings, so Update takes it
            // too, and it makes room for the Bates numbers when there are any, so it goes with them.
            if let Some(shrink) = place_inside_wrapper(doc, page, MarkKind::HeaderFooter.tag(), cm.into_bytes())? {
                doc.update_dict(shrink, |d| mark_header_footer(d, &settings, has_bates))?;
            }
        }
    }
    Ok(())
}

/// What one page's header and footer text is drawn with.
struct Slots<'a> {
    hf: &'a HeaderFooter,
    /// The page's displayed width and height.
    size: (f64, f64),
    number: u32,
    count: usize,
    bates: u64,
    cx: &'a Context,
    resource: &'a str,
    thai: &'a MarkText,
    /// The bundled face and its name on the page, when a line needs it.
    bundled: Option<(&'a mark_font::MarkFont, &'a [u8])>,
}

impl Slots<'_> {
    /// The text of the slots whose template `pick` takes, inside `BT … ET`, with any underlines;
    /// `None` when every such slot is empty.
    fn body(&self, pick: impl Fn(&str) -> bool) -> Result<Option<Vec<u8>>, EditError> {
        let hf = self.hf;
        let (w, h) = self.size;
        let size = hf.font_size;
        let [top, bottom, left, right] = hf.margins;
        let mut body: Vec<u8> = format!("BT\n/{} {} Tf\n{}\n", self.resource, n(size), rgb(hf.color)).into_bytes();
        let mut current = None;
        let mut underlines = String::new();
        let mut any = false;
        for (slot, template) in hf.text.iter().enumerate() {
            if template.trim().is_empty() || !pick(template) {
                continue;
            }
            any = true;
            let lines: Vec<String> = expand(template, self.number, self.count, self.bates, self.cx).lines().map(str::to_owned).collect();
            let header = slot < 3;
            let line_h = size * 1.2;
            for (li, line) in lines.iter().enumerate() {
                // A line the chosen face can't draw, and has no Thai, is drawn in the bundled one.
                let in_bundled = match self.bundled {
                    Some((b, name)) if mark_font::wanted(line) => Some((b.encode(line)?, name)),
                    _ => None,
                };
                // Centred and right-aligned text is placed by its width in the face it is drawn in.
                let face = |s: &str, size: f64| hf.font.width(s, size, false, false);
                let tw = match &in_bundled {
                    Some(((_, advance), _)) => advance * size,
                    None => thai_width(line, size, face),
                };
                let x = match slot % 3 {
                    0 => left,
                    1 => (w - tw) / 2.0,
                    _ => w - right - tw,
                };
                // Headers hang below the top margin; footers sit on the bottom margin.
                let y = if header { h - top - size * 0.8 - li as f64 * line_h } else { bottom + (lines.len() - 1 - li) as f64 * line_h };
                match &in_bundled {
                    Some(((bytes, _), name)) => {
                        body.extend(mark_font::show(name, self.resource, size, x, y, bytes));
                        // `show` selects the chosen face again.
                        current = None;
                    }
                    None => self.thai.show(&mut body, line, x, y, size, self.resource, |s| face(s, size), &mut current),
                }
                if hf.underline {
                    underlines.push_str(&format!("{} {} {} {} re f\n", n(x), n(y - size * 0.15), n(tw), n((size * 0.06).max(0.4))));
                }
            }
        }
        if !any {
            return Ok(None);
        }
        body.extend_from_slice(b"ET\n");
        if !underlines.is_empty() {
            body.extend(format!("{}\n{underlines}", rgb(hf.color)).bytes());
        }
        Ok(Some(body))
    }
}

/// The stream-dictionary key that tells a header and footer drawing Bates numbers from any other.
const BATES_KEY: &[u8] = b"PCBates";

/// Record a header and footer stream's `settings`, and whether it draws Bates numbers.
fn mark_header_footer(d: &mut super::Dict, settings: &Object, bates: bool) {
    d.set(SETTINGS_KEY.to_vec(), settings.clone());
    if bates {
        d.set(BATES_KEY.to_vec(), Object::Bool(true));
    }
}

pub(crate) fn is_bates(doc: &Document, o: &Object) -> bool {
    doc.resolve(o).as_dict().is_some_and(|d| matches!(d.get(BATES_KEY), Some(Object::Bool(true))))
}

/// Add a text or picture watermark to `pages`. All selected pages, including mark replacement,
/// form one transaction; on error, the document is unchanged.
pub fn add_watermark(doc: &mut Document, pages: &[usize], wm: &Watermark, replace: bool) -> Result<(), EditError> {
    apply_mark_transaction(doc, |staged| add_watermark_in_place(staged, pages, wm, replace))
}

fn add_watermark_in_place(doc: &mut Document, pages: &[usize], wm: &Watermark, replace: bool) -> Result<(), EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    let text = wm.text.trim();
    if text.is_empty() && wm.source.is_none() {
        return Err(EditError::Invalid("type the watermark text first".into()));
    }
    if let Some(why) = wm.source.is_none().then(|| thai_refusal(text)).flatten() {
        return Err(EditError::Invalid(why));
    }
    if let Some(c) = wm.first_undrawable() {
        return Err(mark_font::undrawable(c));
    }
    if !(wm.opacity.is_finite()
        && wm.rotation.is_finite()
        && wm.font_size.is_finite()
        && wm.font_size >= 0.0
        && wm.offset.iter().all(|o| o.is_finite()))
    {
        return Err(EditError::Invalid("invalid watermark settings".into()));
    }
    if !wm.behind {
        for &i in pages {
            check_on_top(doc, &all[i])?;
        }
    }
    let lines: Vec<&str> = text.lines().collect();
    // Lines Helvetica can't draw are drawn in the bundled face (#2013): one copy for the whole
    // run, the one the first page already has when it is updated.
    let bundled = match wm.source {
        Some(_) => None,
        None => mark_font::MarkFont::for_lines(doc, pages.first().and_then(|&i| all.get(i)), lines.iter().copied())?,
    };
    // Each line, with its codes in the bundled face and its advance per point of size when it is
    // drawn in that face.
    let drawn = lines
        .iter()
        .map(|&line| match &bundled {
            Some(b) if mark_font::wanted(line) => b.encode(line).map(|e| (line, Some(e))),
            _ => Ok((line, None)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if replace {
        remove_marks(doc, pages, MarkKind::Watermark)?;
    }
    let opacity = wm.opacity.clamp(0.0, 1.0);
    let thai = if wm.source.is_none() { MarkText::new(doc, &page_list(doc), pages, lines.iter().copied())? } else { MarkText::default() };
    for &i in pages {
        let page = page_list(doc)[i].clone();
        let (w, h) = page.display_size(doc);
        if let Some(src) = &wm.source {
            let mut content = begin(MarkKind::Watermark, "Watermark", page.view_matrix(doc));
            content.push_str(&format!("/PCGS{} gs\n", (opacity * 100.0).round() as i64));
            content.push_str(&picture(src, (w, h), wm.scale, wm.rotation, wm.offset));
            content.push_str(END);
            add_resources(doc, &page, Some(opacity), None)?;
            add_picture_resource(doc, &page_list(doc)[i].clone(), src)?;
            let page = &page_list(doc)[i];
            place(doc, page, MarkKind::Watermark, content.into_bytes(), wm.behind)?;
            continue;
        }
        let widest = drawn
            .iter()
            .map(|(l, e)| e.as_ref().map_or_else(|| thai_width(l, 1.0, helvetica_width), |(_, advance)| *advance))
            .fold(0.0, f64::max)
            .max(0.01);
        let size = if wm.font_size > 0.0 { wm.font_size } else { ((w * w + h * h).sqrt() * 0.5 / widest).clamp(6.0, 300.0) };
        let (s, c) = wm.rotation.to_radians().sin_cos();
        let (cx, cy) = (w / 2.0 + wm.offset[0], h / 2.0 + wm.offset[1]);
        // As for headers: a name the page doesn't already draw another font by.
        let fonts = page_fonts(doc, &page);
        let base = added::Family::Helvetica.base_font(false, false);
        let resource = free_font_name(doc, &fonts, "PCHelv", base);
        let mut content = begin(MarkKind::Watermark, "Watermark", page.view_matrix(doc)).into_bytes();
        content.extend(
            format!(
                "/PCGS{} gs\n{} {} {} {} {} {} cm\nBT\n/{resource} {} Tf\n{}\n",
                (opacity * 100.0).round() as i64,
                n(c),
                n(s),
                n(-s),
                n(c),
                n(cx),
                n(cy),
                n(size),
                rgb(wm.color)
            )
            .bytes(),
        );
        let line_h = size * 1.15;
        let total = line_h * (lines.len() as f64 - 1.0);
        let bundled_name = bundled.as_ref().map(|b| b.name_in(&fonts));
        let mut current = None;
        for (li, (line, encoded)) in drawn.iter().enumerate() {
            let tw = encoded.as_ref().map_or_else(|| thai_width(line, size, helvetica_width), |(_, advance)| advance * size);
            let (x, y) = (-tw / 2.0, total / 2.0 - li as f64 * line_h - size * 0.35);
            match (encoded, &bundled_name) {
                (Some((bytes, _)), Some((name, _))) => {
                    content.extend(mark_font::show(name, &resource, size, x, y, bytes));
                    // `show` selects Helvetica again.
                    current = None;
                }
                _ => thai.show(&mut content, line, x, y, size, &resource, |s| helvetica_width(s, size), &mut current),
            }
        }
        content.extend_from_slice(b"ET\n");
        content.extend_from_slice(END.as_bytes());
        // A name already there is that very font (see `free_font_name`): left as it is.
        let faces = if fonts.contains(resource.as_bytes()) { Vec::new() } else { vec![(resource.into_bytes(), base)] };
        add_page_resources(doc, &page, Some(opacity), &faces)?;
        thai.add_to(doc, &page_list(doc)[i])?;
        if let (Some(b), Some((name, true))) = (&bundled, &bundled_name) {
            let page = page_list(doc).get(i).cloned().ok_or(EditError::NoSuchPage(i))?;
            b.add_to_page(doc, &page, name)?;
        }
        let page = &page_list(doc)[i];
        place(doc, page, MarkKind::Watermark, content, wm.behind)?;
    }
    Ok(())
}

/// Add a solid-colour background behind the content of `pages`. With `bg.replace_backdrop`, a
/// white backdrop a page paints itself is replaced first, so the background shows (see
/// [`backdrop`]); a picture backdrop (a scan) still hides it. All selected pages, including
/// replacement and backdrop edits, form one transaction; on error, the document is unchanged.
pub fn add_background(doc: &mut Document, pages: &[usize], bg: &Background, replace: bool) -> Result<(), EditError> {
    apply_mark_transaction(doc, |staged| add_background_in_place(staged, pages, bg, replace))
}

fn add_background_in_place(doc: &mut Document, pages: &[usize], bg: &Background, replace: bool) -> Result<(), EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    if replace {
        remove_marks(doc, pages, MarkKind::Background)?;
    }
    let opacity = if bg.opacity.is_finite() { bg.opacity.clamp(0.0, 1.0) } else { 1.0 };
    for &i in pages {
        let mut page = page_list(doc)[i].clone();
        if bg.replace_backdrop && backdrop::replace(doc, &page)? {
            page = page_list(doc)[i].clone();
        }
        let (w, h) = page.display_size(doc);
        let mut content = begin(MarkKind::Background, "Background", page.view_matrix(doc));
        match &bg.source {
            Some(src) => {
                content.push_str(&format!("/PCGS{} gs\n", (opacity * 100.0).round() as i64));
                content.push_str(&picture(src, (w, h), bg.scale, 0.0, [0.0; 2]));
            }
            None => content.push_str(&format!("/PCGS{} gs\n{}\n0 0 {} {} re f\n", (opacity * 100.0).round() as i64, rgb(bg.color), n(w), n(h))),
        }
        content.push_str(END);
        add_resources(doc, &page, Some(opacity), None)?;
        if let Some(src) = &bg.source {
            add_picture_resource(doc, &page_list(doc)[i].clone(), src)?;
        }
        let page = &page_list(doc)[i];
        place(doc, page, MarkKind::Background, content.into_bytes(), true)?;
    }
    Ok(())
}

/// Remove marks of `kind` from `pages`; returns how many were removed. Wrappers left with
/// nothing after them go too, restoring the original content list; a wrapper that content
/// after it still relies on (another tool's appended stream) stays. Removing backgrounds also
/// turns a backdrop [`add_background`] replaced back on where that is still safe; the pages where
/// it isn't are [`backdrops_left_off`].
pub fn remove_marks(doc: &mut Document, pages: &[usize], kind: MarkKind) -> Result<usize, EditError> {
    remove_matching(doc, pages, kind, |_, _| true, |_, _, _| None)
}

/// Remove the headers and footers that draw Bates numbers (see [`add_header_footer`]) from
/// `pages`, leaving every other header, footer and mark; returns how many were removed. Wrappers
/// go as in [`remove_marks`]. A header or footer without a Bates token, or one written before
/// Bates numbers were told apart, is not one. Where the same call added other text, the streams
/// left record settings without the Bates slots and the shrink, so Update doesn't bring them back.
pub fn remove_bates(doc: &mut Document, pages: &[usize]) -> Result<usize, EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    let mut had: Vec<(usize, HeaderFooter)> = Vec::new();
    for &i in pages {
        for o in all.get(i).map(|p| content_list(doc, p)).unwrap_or_default() {
            if is_bates(doc, &o)
                && let Some(s) = recorded_settings(doc, &o)
                && !had.iter().any(|(p, h)| *p == i && *h == s)
            {
                had.push((i, s));
            }
        }
    }
    let removed = remove_matching(doc, pages, MarkKind::HeaderFooter, is_bates, |_, _, _| None)?;
    // Read again: removal rewrote the pages' /Contents.
    let all = page_list(doc);
    // A stream also drawn by a page whose Bates stream of the same header wasn't removed (outside
    // `pages`, or without one) keeps its settings there; the pages rewritten share one copy of it
    // instead.
    let drawn: Vec<Vec<ObjRef>> = all.iter().map(|p| content_list(doc, p).iter().filter_map(Object::as_ref).collect()).collect();
    let mut groups = by_header(&had);
    // Pages sharing a stream record the same settings in it, so a copy made for one fits all.
    let mut copies: std::collections::HashMap<ObjRef, ObjRef> = std::collections::HashMap::new();
    for (i, old) in had {
        let Some((_, rewritten, elsewhere)) = groups.iter_mut().find(|(h, _, _)| *h == old) else { continue };
        let elsewhere = elsewhere.get_or_insert_with(|| drawn_elsewhere(&drawn, rewritten));
        let mut rest = old.clone();
        for t in rest.text.iter_mut().filter(|t| bates_start(t).is_some()) {
            t.clear();
        }
        rest.shrink = false;
        let settings = rest.to_object();
        let Some(page) = all.get(i) else { continue };
        let mut list = content_list(doc, page);
        let mut relinked = false;
        for o in list.iter_mut() {
            let Some(r) = o.as_ref() else { continue };
            // Only a stream that records this header is stripped or relinked: one shared with a
            // page whose other header is being stripped keeps its own settings.
            if recorded_settings(doc, o).as_ref() != Some(&old) {
                continue;
            }
            if let Some(&copy) = copies.get(&r) {
                *o = Object::Ref(copy);
                relinked = true;
            } else {
                let target = if elsewhere.contains(&r) {
                    let copy = doc.add((*doc.get(r)).clone());
                    copies.insert(r, copy);
                    *o = Object::Ref(copy);
                    relinked = true;
                    copy
                } else {
                    r
                };
                doc.update_dict(target, |d| d.set(SETTINGS_KEY.to_vec(), settings.clone()))?;
            }
        }
        if relinked {
            doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
        }
    }
    Ok(removed)
}

/// The pages each distinct header in `had` is removed from, with room for the streams drawn
/// elsewhere, built once per header when first needed.
type HeaderPages = (HeaderFooter, std::collections::HashSet<usize>, Option<std::collections::HashSet<ObjRef>>);

fn by_header(had: &[(usize, HeaderFooter)]) -> Vec<HeaderPages> {
    let mut groups: Vec<HeaderPages> = Vec::new();
    for (i, old) in had {
        match groups.iter_mut().find(|(h, _, _)| h == old) {
            Some((_, pages, _)) => {
                pages.insert(*i);
            }
            None => groups.push((old.clone(), std::iter::once(*i).collect(), None)),
        }
    }
    groups
}

/// Every stream drawn by a page (by index into `drawn`) outside `rewritten`.
fn drawn_elsewhere(drawn: &[Vec<ObjRef>], rewritten: &std::collections::HashSet<usize>) -> std::collections::HashSet<ObjRef> {
    drawn.iter().enumerate().filter(|(k, _)| !rewritten.contains(k)).flat_map(|(_, refs)| refs.iter().copied()).collect()
}

/// Remove the header and footer recorded with `old` from every page it is on, and no other
/// header and footer: what [`update_header_footer`] takes away before it adds the new one in its
/// place. Returns how many mark streams went; an error when no header and footer records `old`
/// any more, or when the document records more header and footer text than one scan reads, so
/// not every page it is on can be known.
pub fn remove_header_footer(doc: &mut Document, old: &HeaderFooter) -> Result<usize, EditError> {
    remove_recorded(doc, old, &[])
}

/// [`remove_header_footer`], except that on `kept_on` (pages, 0-based) the stream `old` draws
/// with ([`mark_slot`]) stays, for the header and footer replacing it to take its place.
fn remove_recorded(doc: &mut Document, old: &HeaderFooter, kept_on: &[usize]) -> Result<usize, EditError> {
    let scan = Scan::of(doc);
    if scan.unread {
        return Err(EditError::Invalid(
            "this document records too much header and footer text to find every page one is on: replace the headers and footers on the pages instead".into(),
        ));
    }
    let on = scan.found.into_iter().find(|m| m.settings == *old).map(|m| m.pages);
    let on = on.ok_or_else(|| EditError::Invalid("that header and footer is no longer in the document".into()))?;
    let kept = |doc: &Document, page: usize, list: &[Object]| if kept_on.contains(&page) { mark_slot(doc, list, old) } else { None };
    remove_matching(doc, &on, MarkKind::HeaderFooter, |doc, o| recorded_settings(doc, o).as_ref() == Some(old), kept)
}

/// The pages under the header and footer recorded with `old`, for Update's preview: `old` goes
/// from every page it is on, with everything drawn after it there, which
/// [`over_header_footer`] keeps. Returns how many mark streams of `old` went; an error as
/// [`remove_header_footer`] gives one.
pub fn under_header_footer(doc: &mut Document, old: &HeaderFooter) -> Result<usize, EditError> {
    for page in page_list(doc) {
        let list = content_list(doc, &page);
        if let Some(slot) = mark_slot(doc, &list, old)
            && slot.saturating_add(1) < list.len()
        {
            let mut list = contents(doc, &page)?;
            list.truncate(slot.saturating_add(1));
            doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
        }
    }
    remove_header_footer(doc, old)
}

/// What Update of the header and footer recorded with `old` leaves drawn over the one replacing
/// it, for its preview: each page keeps only what is drawn after `old` (nothing, where `old` is
/// not, as the new one goes on top there) and no annotations, which [`under_header_footer`]'s
/// pages already show. Returns how many pages have anything left.
pub fn over_header_footer(doc: &mut Document, old: &HeaderFooter) -> Result<usize, EditError> {
    let mut left = 0;
    for page in page_list(doc) {
        let list = content_list(doc, &page);
        let over: Vec<Object> = mark_slot(doc, &list, old).map(|slot| list.into_iter().skip(slot.saturating_add(1)).collect()).unwrap_or_default();
        left += usize::from(!over.is_empty());
        doc.update_dict(page.obj, |d| {
            d.set(b"Contents".to_vec(), Object::Array(over));
            d.remove(b"Annots");
        })?;
    }
    Ok(left)
}

/// [`remove_marks`], only for the mark streams `matches` accepts, and on each page not the one
/// at the place in its content list `kept` names, if any.
fn remove_matching(
    doc: &mut Document,
    pages: &[usize],
    kind: MarkKind,
    matches: impl Fn(&Document, &Object) -> bool,
    kept: impl Fn(&Document, usize, &[Object]) -> Option<usize>,
) -> Result<usize, EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    let mut removed = 0;
    for &i in pages {
        let page = &all[i];
        if kind == MarkKind::Background {
            backdrop::restore(doc, page)?;
        }
        let list = contents(doc, page)?;
        let before = list.len();
        let stays = kept(doc, i, &list);
        let mut kept: Vec<Object> = list
            .into_iter()
            .enumerate()
            .filter(|(k, o)| Some(*k) == stays || stream_tag(doc, o).as_deref() != Some(kind.tag()) || !matches(doc, o))
            .map(|(_, o)| o)
            .collect();
        removed += before - kept.len();
        // Strip only wrapper pairs whose close ends the list (after stripping the pairs after
        // it): nothing comes after them to need the state they restore. Pairs come from the
        // operators; for content that can't be read that precisely, from the wrapper streams
        // alone, so updating a mark there doesn't nest another wrapper each time.
        if before != kept.len() {
            let wrappers = match isolation(doc, &kept) {
                Isolation::Clean { wrappers, .. } => wrappers,
                Isolation::Unknown { .. } | Isolation::TooDeep | Isolation::TooLarge => {
                    let mut opens = Vec::new();
                    let mut pairs = Vec::new();
                    for (i, o) in kept.iter().enumerate() {
                        match wrapper_role(doc, o) {
                            Some(true) => opens.push(i),
                            Some(false) => pairs.extend(opens.pop().map(|open| (open, i))),
                            None => {}
                        }
                    }
                    pairs
                }
            };
            let pairs: std::collections::HashMap<usize, usize> = wrappers.into_iter().map(|(open, close)| (close, open)).collect();
            let mut discarded = std::collections::HashSet::new();
            let mut end = kept.len();
            while let Some(close) = end.checked_sub(1) {
                if discarded.contains(&close) {
                    end = close;
                } else if let Some(&open) = pairs.get(&close) {
                    discarded.insert(open);
                    discarded.insert(close);
                    end = close;
                } else {
                    break;
                }
            }
            kept = kept.into_iter().enumerate().filter(|(i, _)| !discarded.contains(i)).map(|(_, o)| o).collect();
        }
        if before != kept.len() {
            doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(kept)))?;
        }
    }
    Ok(removed)
}

/// Which kinds of marks the document has (for enabling Update/Remove).
pub fn marks_present(doc: &Document) -> Vec<MarkKind> {
    added::scan_markers(doc).marks
}

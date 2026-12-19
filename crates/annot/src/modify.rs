use super::create::{
    CALLOUT_SLACK, add_annotation, base_dict, bounds, callout_attach, callout_knee, callout_side, ending_draws, ending_pair, finite, grow,
    ink_bounds, normalize, num_array, on_side, polygon_rect, rect_for, rgb,
};
use super::draw::{build_listed_by, draw_appearance, redraw_or_restore, set_appearance, store_built};
use super::info::{is_comment_subtype, is_group_subordinate, line_endings_of, own_popup, popup_info, text_value};
use super::lookup::{
    annot_dict, annot_ref, annotation_flags, annots, change_annots, change_annots_with, is_fill_sign, page_ref, page_refs, set_annots,
};
use super::text_style::{self, TextStyle};
use super::types::{
    BorderShape, FLAG_HIDDEN, FLAG_LOCKED, FLAG_NO_ROTATE, FLAG_NO_ZOOM, FLAG_PRINT, LineEnding, Markup, Meta, NewAnnotation, ReviewState, Rgb,
    Shape, Style, StyleChange, TextReplacement,
};
use super::{AnnotError, Dict, Document, HashMap, HashSet, ObjRef, Object, PdfString, appearance};
use pdfcraft_fonts::Std14;

/// A comment another program drew, whose text the standard fonts can't draw. Redrawing it would
/// replace those characters with `?`, so the edit is refused before the dictionary changes.
pub(crate) fn refuse_foreign_text(doc: &Document, d: &Dict) -> Result<(), AnnotError> {
    let drawn_elsewhere =
        d.get(b"AP").is_some_and(|ap| doc.resolve(ap).as_dict().is_some_and(|ap| ap.contains(b"N"))) && pdfcraft_fonts::undrawn_mark(d).is_none();
    if drawn_elsewhere && let Some((what, c)) = appearance::undrawable_text(d) {
        return Err(AnnotError::Undrawable(format!(
            "PdfCraft can't redraw this comment: the standard fonts can't draw \"{}\" (U+{:04X}) in {what}, which would then show as ? (the comment was left as it is)",
            c.escape_debug(),
            u32::from(c)
        )));
    }
    Ok(())
}

/// Thai typed into a text box (`free_text`) that this build can't draw (it has no Thai face): refused
/// with what to do, rather than drawn as `?`.
pub(crate) fn refuse_undrawable_thai(free_text: bool, text: &str) -> Result<(), AnnotError> {
    match free_text.then(|| pdfcraft_fonts::shaped_text::thai_refusal(text)).flatten() {
        Some(why) => Err(AnnotError::Undrawable(why)),
        None => Ok(()),
    }
}

/// Format a number for content streams and DA strings.
pub(crate) fn n(v: f64) -> String {
    let s = format!("{:.3}", if v.abs() < 5e-4 { 0.0 } else { v });
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

// ── edits ───────────────────────────────────────────────────────────────────────────────────

/// [`rich_text_in`] for a text box whose `/DA` was just written (in Helvetica, as PdfCraft writes it).
pub(crate) fn rich_text(d: &mut Dict) {
    let (color, size) = appearance::parse_da(d);
    rich_text_in(d, TextStyle { face: Std14::Helvetica, size, color });
}

/// Give a text box the text `style`: `/DA` keeps the font resource it names (`/Helv` when it names
/// none) and the border colour it gives (`RG`, [`appearance::da_border`]) with the new colour and
/// size, and `/DS` and `/RC` carry the face, so the text keeps the face it is drawn in (ISO
/// 32000-2 Table 177).
fn restyle_text(d: &mut Dict, style: TextStyle) {
    let border = appearance::da_border(d);
    restyle_text_bordered(d, style, border);
}

/// [`restyle_text`] with the border colour `border` (`None`: the text's).
fn restyle_text_bordered(d: &mut Dict, style: TextStyle, border: Option<crate::Rgb>) {
    let font = text_style::da_font_name(d).unwrap_or_else(|| "Helv".into());
    let [r, g, b] = style.color.map(|x| x.clamp(0.0, 1.0));
    let stroke = border.map(|c| c.map(|x| x.clamp(0.0, 1.0))).map(|[r, g, b]| format!("{} {} {} RG ", n(r), n(g), n(b))).unwrap_or_default();
    d.set(b"DA".to_vec(), PdfString::literal(format!("{} {} {} rg {stroke}/{font} {} Tf", n(r), n(g), n(b), n(style.size)).into_bytes()));
    rich_text_in(d, TextStyle { color: [r, g, b], ..style });
}

/// A text box's rich text (§12.7.4.3): `/DS` (default style) and `/RC` (XHTML) written from its
/// plain `/Contents`, its text `style` and `/Q`, so viewers that edit rich text show the same thing.
fn rich_text_in(d: &mut Dict, style: TextStyle) {
    let text = d.get(b"Contents").and_then(|c| c.as_string()).map(PdfString::to_text).unwrap_or_default();
    let TextStyle { face, size, color: col } = style;
    let (family, weight, slant) = text_style::css(face);
    let hex = format!(
        "#{:02X}{:02X}{:02X}",
        (col[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (col[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (col[2].clamp(0.0, 1.0) * 255.0).round() as u8
    );
    let align = match d.get(b"Q").and_then(Object::as_int) {
        Some(1) => "center",
        Some(2) => "right",
        _ => "left",
    };
    // XML 1.0 has no way to write the C0 controls other than tab, LF and CR, or U+FFFE and U+FFFF,
    // not even as character references (`Char`, §2.2), so `/RC` leaves them out; `/Contents`
    // keeps them.
    let esc = |s: &str| {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
                c => out.push(c),
            }
        }
        out
    };
    let body: String = text.split('\n').map(|line| format!("<p dir=\"ltr\">{}</p>", esc(line.trim_end_matches('\r')))).collect();
    let style = format!(
        "font-size:{}pt;text-align:{align};color:{hex};font-weight:{weight};font-style:{slant};font-family:{family};font-stretch:normal",
        n(size)
    );
    let rc = format!(
        "<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\" xfa:spec=\"2.0.2\" style=\"{style}\">{body}</body>"
    );
    // "font: Helvetica 12pt" for PdfCraft's own boxes; other faces add their slant and weight.
    let keywords = format!("{}{}", if slant == "normal" { "" } else { "italic " }, if weight == "normal" { "" } else { "bold " });
    d.set(b"DS".to_vec(), PdfString::text(&format!("font: {keywords}{family} {}pt; text-align:{align}; color:{hex}", n(size))));
    d.set(b"RC".to_vec(), PdfString::text(&rc));
}

pub(crate) fn touch(d: &mut Dict, meta: &Meta) {
    if let Some(date) = &meta.date {
        d.set(b"M".to_vec(), PdfString::literal(date.as_bytes().to_vec()));
    }
}

/// Delete a comment together with its pop-up and its replies (and theirs), as Acrobat does.
/// Refused while it, or a reply that would go with it, is locked. A member of a group (`/RT
/// /Group`), its primary included, goes alone, as Acrobat deletes the member clicked and keeps the
/// rest of its group, although ISO 32000-2 §12.5.6.2 lists deletion among the operations that act
/// on the entire group; a subordinate left without its primary is a comment of its own and
/// loses its `/IRT` ([`release_members`]). Replace Text's strikeout and caret are one comment and
/// go together from either ([`own_deletion`]).
pub fn delete_annotation(doc: &mut Document, page: usize, index: usize) -> Result<(), AnnotError> {
    let index = deleted_index(doc, page, index)?;
    lift_annotation(doc, page, index)?;
    // Not in lift_annotation: a drag preview lifts on a throwaway copy and must not log a repair.
    let p = page_ref(doc, page)?;
    change_annots(doc, p, annots(doc, p))
}

/// Whether [`delete_annotation`] deletes the annotation at `(page, index)`, or why not, without
/// changing anything: what a Delete command asks before it is offered. It is refused while the
/// annotation is locked, or a reply that would go with it is.
pub fn deletable(doc: &Document, page: usize, index: usize) -> Result<(), AnnotError> {
    deleted_index(doc, page, index).map(|_| ())
}

/// [`deletable`], returning the index [`delete_annotation`] deletes from: the caret for Replace
/// Text's strikeout, else `index`.
fn deleted_index(doc: &Document, page: usize, index: usize) -> Result<usize, AnnotError> {
    let list = annots(doc, page_ref(doc, page)?);
    let mut target = list.get(index).ok_or(AnnotError::NoSuchAnnotation { page, index })?;
    let mut index = index;
    let target_obj = target.as_ref().map_or_else(|| doc.resolve(target), |r| doc.get(super::info::final_ref(doc, r)));
    if !target_obj.as_dict().is_some_and(super::lookup::is_comment_dict) {
        return Err(AnnotError::NoSuchAnnotation { page, index });
    }
    if let Some(r) = target.as_ref() {
        unlocked(doc, r)?;
    }
    // Replace Text is one comment: its strikeout goes with its caret, the group's primary, and
    // the caret with it, as Acrobat deletes the pair from either.
    let caret = doc
        .resolve(target)
        .as_dict()
        .filter(|d| is_group_subordinate(d) && !own_deletion(doc, d))
        .and_then(|d| d.reference(b"IRT"))
        .and_then(|irt| list.iter().enumerate().find(|(_, e)| e.as_ref() == Some(irt)));
    if let Some((i, e)) = caret {
        (target, index) = (e, i);
    }
    let doomed = with_replies_and_popups(doc, &list, seed(doc, target));
    // A locked reply can't be deleted on its own, so it doesn't go with the comment or reply it
    // answers either (ISO 32000-2 §12.5.3, Table 167: Locked); nor does the other half of Replace
    // Text. Pop-ups follow their comment.
    for (i, e) in list.iter().enumerate().filter(|(i, e)| (*i != index || caret.is_some()) && goes_with(doc, e, &doomed)) {
        let obj = doc.resolve(e);
        if let Some(d) = obj.as_dict().filter(|d| d.name(b"Subtype") != Some(b"Popup".as_slice()))
            && annotation_flags(doc, d) & FLAG_LOCKED != 0
        {
            let grouped = is_group_subordinate(d) || caret.is_some_and(|(c, _)| c == i);
            let what = if grouped { "a comment in its group is locked" } else { "a reply to it is locked" };
            return Err(AnnotError::Invalid(what.into()));
        }
    }
    Ok(index)
}

/// Take the annotation at `(page, index)` out of its page with its pop-up and replies, as
/// [`delete_annotation`] does but whatever their locks: for drawing the page beneath it on a
/// copy of the document (a stamp or signature being dragged), which changes nothing.
pub fn lift_annotation(doc: &mut Document, page: usize, index: usize) -> Result<(), AnnotError> {
    let p = page_ref(doc, page)?;
    let list = annots(doc, p);
    let target = list.get(index).ok_or(AnnotError::NoSuchAnnotation { page, index })?;
    let doomed = with_replies_and_popups(doc, &list, seed(doc, target));
    let kept: Vec<Object> = list.iter().enumerate().filter(|(i, e)| *i != index && !goes_with(doc, e, &doomed)).map(|(_, e)| e.clone()).collect();
    let kept = release_members(doc, kept, &doomed)?;
    Ok(set_annots(doc, p, kept)?)
}

/// The `/Annots` entries `kept` after deleting `going`, with every group subordinate that stays
/// ([`own_deletion`]) but whose `/IRT` names an annotation going made a comment of its own: its
/// `/IRT` is removed and its `/RT /Group` kept, as Acrobat does when a group's primary is deleted.
/// A deleted primary then stays reachable from nothing, so a full save leaves its text out. An
/// inline entry is rewritten in the list; a referenced one is updated in place. Each entry is
/// read once, following no chain.
pub fn release_members(doc: &mut Document, kept: Vec<Object>, going: &HashSet<ObjRef>) -> Result<Vec<Object>, pdfcraft_cos::CosError> {
    let orphaned = |d: &Dict| is_group_subordinate(d) && d.reference(b"IRT").is_some_and(|r| going.contains(&r));
    let mut out = Vec::with_capacity(kept.len());
    for e in kept {
        match e.as_ref() {
            Some(r) => {
                if doc.get(r).as_dict().is_some_and(orphaned) {
                    doc.update_dict(r, |d| {
                        d.remove(b"IRT");
                    })?;
                }
                out.push(e);
            }
            None => match e {
                Object::Dict(mut d) if orphaned(&d) => {
                    d.remove(b"IRT");
                    out.push(Object::Dict(d));
                }
                other => out.push(other),
            },
        }
    }
    Ok(out)
}

/// What deleting the `/Annots` entry `target` starts from: its reference, or for an inline
/// comment (which has none to collect) the pop-up it names, which still goes. The strikeout of a
/// Replace Text proposal also takes the caret it is grouped under, so the two go together
/// whichever is deleted.
fn seed(doc: &Document, target: &Object) -> Vec<ObjRef> {
    let own = target.as_ref().or_else(|| target.as_dict().and_then(|d| d.reference(b"Popup")));
    own.into_iter().chain(replaced_by(doc, target)).collect()
}

/// The caret a Replace Text strikeout is grouped under (`/IT /StrikeOutTextEdit`, `/RT /Group`,
/// `/IRT` to a caret): the proposal's primary, which holds the replacement.
fn replaced_by(doc: &Document, strike: &Object) -> Option<ObjRef> {
    let obj = doc.resolve(strike);
    let d = obj.as_dict()?;
    let edit = d.name(b"Subtype") == Some(b"StrikeOut") && d.name(b"IT") == Some(b"StrikeOutTextEdit") && d.name(b"RT") == Some(b"Group");
    let caret = d.reference(b"IRT").filter(|_| edit)?;
    (annot_dict(doc, caret).name(b"Subtype") == Some(b"Caret")).then_some(caret)
}

/// Whether the `/Annots` entry `entry` goes with `going` (from [`with_replies_and_popups`]): it is
/// one of them, or it is written inline (a file can, though the standard asks for references) and
/// replies to (`/IRT`) or pops up for (`/Parent`) one of them. An inline entry has no reference
/// for the walk to collect, so it is matched here.
pub fn goes_with(doc: &Document, entry: &Object, going: &HashSet<ObjRef>) -> bool {
    match entry.as_ref() {
        Some(r) => going.contains(&r),
        None => entry.as_dict().is_some_and(|d| hangs_off(doc, d).into_iter().flatten().any(|r| going.contains(&r))),
    }
}

/// What the annotation `d` goes with when it is deleted: what it replies to (`/IRT`) and what it
/// pops up for (`/Parent`). A group subordinate (`/RT /Group`) is deleted on its own
/// ([`own_deletion`]), so its `/IRT` doesn't count.
fn hangs_off(doc: &Document, d: &Dict) -> [Option<ObjRef>; 2] {
    [d.reference(b"IRT").filter(|_| !own_deletion(doc, d)), d.reference(b"Parent")]
}

/// Whether the annotation `d` stays when its group's primary is deleted: a group subordinate
/// (`/RT /Group`) does, as Acrobat deletes only the member clicked, unless it is half of Replace
/// Text, which Acrobat deletes as one comment: the strikeout (`/IT /StrikeOutTextEdit`) under its
/// caret, or a caret under such a strikeout, as earlier PdfCraft builds wrote the pair.
fn own_deletion(doc: &Document, d: &Dict) -> bool {
    let edit = |d: &Dict| d.name(b"IT") == Some(b"StrikeOutTextEdit".as_slice());
    let under_edit =
        || d.name(b"Subtype") == Some(b"Caret".as_slice()) && d.reference(b"IRT").is_some_and(|r| doc.get(r).as_dict().is_some_and(edit));
    is_group_subordinate(d) && !edit(d) && !under_edit()
}

/// `doomed` and what goes with it, as Acrobat deletes a comment: the entries of `list` (one or
/// more pages' `/Annots`) that reply to (`/IRT`) or pop up for (`/Parent`) anything going, their
/// own replies, and the pop-ups going annotations name (`/Popup`). A group subordinate stays
/// ([`own_deletion`]). An inline reply has no
/// reference to collect, but the pop-up it names is. Each annotation is visited once, so a long or
/// cyclic chain costs no more than its length. Filter a list with [`goes_with`], which also
/// matches inline entries.
pub fn with_replies_and_popups(doc: &Document, list: &[Object], doomed: impl IntoIterator<Item = ObjRef>) -> HashSet<ObjRef> {
    let mut hanging: HashMap<ObjRef, Vec<ObjRef>> = HashMap::new();
    for e in list {
        let obj = doc.resolve(e);
        let Some(d) = obj.as_dict() else { continue };
        // What goes with the annotation this entry hangs off: the entry, or for an inline one the
        // pop-up it names.
        let Some(goes) = e.as_ref().or_else(|| d.reference(b"Popup")) else { continue };
        for on in hangs_off(doc, d).into_iter().flatten() {
            hanging.entry(on).or_default().push(goes);
        }
    }
    let mut going = HashSet::new();
    let mut todo: Vec<ObjRef> = doomed.into_iter().collect();
    while let Some(r) = todo.pop() {
        if !going.insert(r) {
            continue;
        }
        todo.extend(hanging.get(&r).into_iter().flatten());
        todo.extend(doc.get(r).as_dict().and_then(|d| d.reference(b"Popup")));
    }
    going
}

/// Change a comment's text. Text boxes are redrawn to show it, and their rectangle follows the
/// new text: the wrap width and top edge stay, the height fits the wrapped lines. A circle snug
/// around its text stays snug around the new text, centred where it was.
pub fn set_contents(doc: &mut Document, page: usize, index: usize, text: &str, meta: &Meta) -> Result<(), AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    let before = annot_dict(doc, r);
    let free_text = before.name(b"Subtype") == Some(b"FreeText");
    refuse_undrawable_thai(free_text, text)?;
    let snug = free_text && is_snug(doc, &before);
    // The text keeps the look it is drawn with (`/DA`, or `/DS` where it sets one).
    let style = text_style::text_style(&before, text_style::dr_face(doc, &before));
    doc.update_dict(r, |d| {
        // Cleared text leaves no `/Contents`, as a new comment without text has none (#7434).
        if text.is_empty() {
            d.remove(b"Contents");
        } else {
            d.set(b"Contents".to_vec(), PdfString::text(text));
        }
        // The rich-text version follows the new plain text (text boxes), or would contradict it.
        if free_text {
            rich_text_in(d, style);
        } else {
            d.remove(b"RC");
        }
        touch(d, meta);
    })?;
    if free_text {
        // The box grows and shrinks with the text instead of clipping it. A locked box keeps its
        // text editable (as in Acrobat), so the re-fit ignores the lock. New text is drawn even
        // where the standard fonts can't draw some of it (marked and reported, see
        // `draw_appearance`). A circle snug around its text stays snug around the new text; one
        // made larger by hand keeps its size, only growing for more lines.
        let fit = if snug { snug_refit(doc, r) } else { fitted_box(doc, r, text, false) };
        match fit {
            Some(rect) => apply_text_box(doc, r, rect, meta, true)?,
            None => draw_appearance(doc, r)?,
        }
    }
    Ok(())
}

/// Fit `text` in the appearance's own axes, preserving the wrap width and top-left corner.
/// Existing circles and font-size changes can grow the box without shrinking it.
/// `None` keeps the old rectangle, so only the appearance is redrawn.
fn fitted_box(doc: &Document, r: ObjRef, text: &str, grow_only: bool) -> Option<[f64; 4]> {
    let d = annot_dict(doc, r);
    let nums = |key: &[u8]| -> Option<Vec<f64>> { d.get(key)?.as_array()?.iter().map(|o| o.as_f64()).collect() };
    // Measured in the face and size the text is drawn in (`/DA`, or `/DS` where it sets one).
    let TextStyle { face, size, .. } = text_style::text_style(&d, text_style::dr_face(doc, &d));
    let measure = |s: &str, size: f64| appearance::text_width_in(face, s, size);
    let pad = 2.0 + border_width_of(&d);
    let rect = nums(b"Rect").filter(|v| v.len() == 4 && v.iter().all(|x| x.is_finite()))?;
    let rect = [rect[0], rect[1], rect[2], rect[3]];
    // A callout re-fits its text box (`/Rect` inset by `/RD`); the leader line keeps its place.
    // So does a text box inside an oval or a circle.
    let callout = d.contains(b"CL");
    let existing = if callout { None } else { text_box_of(&d) };
    let tb = if callout {
        let rd = nums(b"RD").filter(|v| v.len() == 4 && v.iter().all(|x| *x >= 0.0))?;
        [rect[0] + rd[0], rect[1] + rd[1], rect[2] - rd[2], rect[3] - rd[3]]
    } else {
        existing.unwrap_or(rect)
    };
    // Match draw_free_text: a callout uses user-space axes, and other boxes keep the turn
    // saved in the annotation when they were placed, even if the page was turned later.
    let turn = if callout { 0 } else { appearance::text_turn(&d) };
    let w = if matches!(turn, 90 | 270) { tb[3] - tb[1] } else { tb[2] - tb[0] };
    let w = if w.is_finite() && w >= 1.0 {
        w
    } else {
        // No usable old width: fall back to the creation-time width (at most 300 pt).
        let longest = text.lines().map(|l| measure(l, size)).fold(0.0, f64::max);
        (longest + 2.0 * pad + 4.0).clamp(40.0, 300.0)
    };
    let lines = pdfcraft_fonts::wrap_with(text, size, (w - 2.0 * pad).max(1.0), measure);
    let h = appearance::text_lines_height(&lines, size) + 2.0 * pad + 2.0;
    let h = match existing {
        Some(old) if grow_only || BorderShape::of(&d) == BorderShape::Circle => h.max(displayed_sides(&d, old).1),
        // A callout has no `/TextBox`: its current text box (`/Rect` less `/RD`) is the floor.
        None if callout && grow_only => h.max((tb[3] - tb[1]).abs()),
        _ => h,
    };
    let [left, bottom, right, top] = normalize(tb);
    Some(match turn {
        90 => [left, bottom, left + h, bottom + w],
        180 => [right - w, bottom, right, bottom + h],
        270 => [right - h, top - w, right, top],
        _ => [left, top - h, left + w, top],
    })
}

/// Reply to a comment; returns the reply's index in the page's `/Annots`.
///
/// A reply is a text annotation with `/IRT` pointing at its parent (§12.5.6.2). It gets the
/// parent's rectangle and an empty appearance, so it shows in comment lists but never paints a
/// second icon on the page.
pub fn add_reply(doc: &mut Document, page: usize, index: usize, text: &str, author: &str, meta: &Meta) -> Result<usize, AnnotError> {
    reply(doc, page, index, text, author, meta, None)
}

/// Set a comment's review status ("Set status ▸ Accepted"…). This adds a hidden state reply
/// (`/State`, `/StateModel /Review`) by `author`, in reply to `author`'s previous one when there is
/// one; each reviewer's latest is their status.
pub fn set_review_state(doc: &mut Document, page: usize, index: usize, state: ReviewState, author: &str, meta: &Meta) -> Result<usize, AnnotError> {
    let text = format!("{} set by {}", state.name(), if author.is_empty() { "unknown" } else { author });
    reply(doc, page, index, &text, author, meta, Some(state))
}

fn reply(
    doc: &mut Document,
    page: usize,
    index: usize,
    text: &str,
    author: &str,
    meta: &Meta,
    state: Option<ReviewState>,
) -> Result<usize, AnnotError> {
    let (p, parent) = annot_ref(doc, page, index)?;
    let pd = annot_dict(doc, parent);
    if pd.name(b"Subtype") == Some(b"Popup") {
        return Err(AnnotError::Invalid("pop-ups can't be replied to".into()));
    }
    let rect = pd.get(b"Rect").cloned().unwrap_or_else(|| num_array(&[0.0, 0.0, 0.0, 0.0]));
    let mut d = base_dict("Text", [0.0; 4], p, text, author, meta);
    d.set(b"Rect".to_vec(), rect);
    d.set(b"IRT".to_vec(), Object::Ref(parent));
    d.set(b"F".to_vec(), Object::Int(FLAG_PRINT | FLAG_NO_ZOOM | FLAG_NO_ROTATE));
    d.set(b"Name".to_vec(), Object::name("Comment"));
    if let Some(c) = pd.get(b"C") {
        d.set(b"C".to_vec(), c.clone());
    }
    if let Some(s) = state {
        d.set(b"State".to_vec(), PdfString::text(s.name()));
        d.set(b"StateModel".to_vec(), PdfString::text("Review"));
        d.set(b"Subj".to_vec(), PdfString::text("Status"));
        // Hidden (Table 167, bit 2): the state "is not specified in the annotation itself but in a
        // separate text annotation" (ISO 32000-2 §12.5.6.3), so this reply is a state record, not
        // a note, and is neither drawn nor listed as one.
        d.set(b"F".to_vec(), Object::Int(FLAG_HIDDEN | FLAG_PRINT | FLAG_NO_ZOOM | FLAG_NO_ROTATE));
        d.set(b"IRT".to_vec(), Object::Ref(last_state_reply(doc, p, parent, author, "Review").unwrap_or(parent)));
    }
    // An empty form: nothing is drawn for the reply itself.
    let mut fd = Dict::new();
    fd.set(b"Type".to_vec(), Object::name("XObject"));
    fd.set(b"Subtype".to_vec(), Object::name("Form"));
    fd.set(b"BBox".to_vec(), num_array(&[0.0, 0.0, 0.0, 0.0]));
    let ap = doc.add(Object::Stream(pdfcraft_cos::Stream::from_raw(fd, Vec::new())));
    let mut apd = Dict::new();
    apd.set(b"N".to_vec(), Object::Ref(ap));
    d.set(b"AP".to_vec(), Object::Dict(apd));
    let r = doc.add(Object::Dict(d));
    let mut list = annots(doc, p);
    list.push(Object::Ref(r));
    let i = list.len() - 1;
    change_annots(doc, p, list)?;
    Ok(i)
}

fn flags(doc: &Document, r: ObjRef) -> i64 {
    doc.get(r).as_dict().map(|d| annotation_flags(doc, d)).unwrap_or(0)
}

/// Refuse to change a locked comment (Acrobat: Properties ▸ Locked).
pub(crate) fn unlocked(doc: &Document, r: ObjRef) -> Result<(), AnnotError> {
    if flags(doc, r) & FLAG_LOCKED != 0 { Err(AnnotError::Invalid("the comment is locked".into())) } else { Ok(()) }
}

/// Open, close or move a comment's pop-up window (Acrobat: double-click a comment to open it,
/// drag its title bar to move it). `rect` is the pop-up's new `/Rect` in user space; `open` its
/// `/Open`. A comment without a `/Popup` gets one, placed to the right of the comment as new
/// notes get theirs. A text box, a Fill & Sign mark or a reply has no pop-up of its own (a reply
/// shows in its parent's). The lock does not apply: the window's place and state are not the
/// comment. The modification date is left alone: nothing of the comment changed.
pub fn set_popup(doc: &mut Document, page: usize, index: usize, rect: Option<[f64; 4]>, open: Option<bool>, meta: &Meta) -> Result<(), AnnotError> {
    let (p, r) = annot_ref(doc, page, index)?;
    let d = annot_dict(doc, r);
    let subtype = String::from_utf8_lossy(d.name(b"Subtype").unwrap_or_default()).into_owned();
    if !is_comment_subtype(&subtype) || subtype == "FreeText" || is_fill_sign(doc, &d) || d.contains(b"IRT") {
        return Err(AnnotError::Invalid(format!("{subtype} comments have no pop-up of their own")));
    }
    let rect = match rect {
        Some(rect) => {
            let rect = normalize(rect);
            if !finite(&rect) || rect[2] - rect[0] < 1.0 || rect[3] - rect[1] < 1.0 {
                return Err(AnnotError::Invalid("invalid pop-up rectangle".into()));
            }
            Some(rect)
        }
        None => None,
    };
    let _ = meta;
    // Where a new pop-up goes: to the right of the comment, as new notes' do.
    let own: Vec<f64> = d
        .get(b"Rect")
        .map(|o| doc.resolve(o))
        .and_then(|o| o.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|v| doc.resolve(v).as_f64())
        .collect();
    let beside = match own[..] {
        [_, _, x1, y1] if finite(&own) => [x1 + 10.0, y1 - 120.0, x1 + 210.0, y1],
        _ => [0.0, 0.0, 200.0, 120.0],
    };
    // Only a pop-up that is this comment's: `/Popup` naming another annotation (or a pop-up
    // whose `/Parent` is another comment) would move or open that one, so it gets its own.
    match own_popup(doc, Some(r), &d) {
        Some(pr) => {
            // One without a `/Rect` of four numbers reads as no pop-up (`summaries`), so it gets
            // the new pop-up's place: opening it then shows it.
            let rect = rect.or_else(|| popup_info(doc, Some(r), &d).is_none().then_some(beside));
            doc.update_dict(pr, |p| {
                if let Some(rect) = rect {
                    p.set(b"Rect".to_vec(), num_array(&rect));
                }
                if let Some(open) = open {
                    p.set(b"Open".to_vec(), Object::Bool(open));
                }
            })?
        }
        None => {
            let mut pd = Dict::new();
            pd.set(b"Type".to_vec(), Object::name("Annot"));
            pd.set(b"Subtype".to_vec(), Object::name("Popup"));
            pd.set(b"Rect".to_vec(), num_array(&rect.unwrap_or(beside)));
            pd.set(b"Parent".to_vec(), Object::Ref(r));
            pd.set(b"Open".to_vec(), Object::Bool(open.unwrap_or(false)));
            pd.set(b"F".to_vec(), Object::Int(FLAG_PRINT | FLAG_NO_ZOOM | FLAG_NO_ROTATE));
            let pref = doc.add(Object::Dict(pd));
            doc.update_dict(r, |d| d.set(b"Popup".to_vec(), Object::Ref(pref)))?;
            let mut list = annots(doc, p);
            list.push(Object::Ref(pref));
            set_annots(doc, p, list)?;
        }
    }
    // A note's own `/Open` says the same thing to viewers that read it there (§12.5.6.4).
    if let Some(open) = open
        && (subtype == "Text" || d.contains(b"Open"))
    {
        doc.update_dict(r, |d| d.set(b"Open".to_vec(), Object::Bool(open)))?;
    }
    Ok(())
}

/// Lock or unlock a comment (the Locked flag). A locked comment can't be moved, resized,
/// restyled or deleted; its text and replies stay editable, as in Acrobat.
pub fn set_locked(doc: &mut Document, page: usize, index: usize, locked: bool) -> Result<(), AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    let f = if locked { flags(doc, r) | FLAG_LOCKED } else { flags(doc, r) & !FLAG_LOCKED };
    doc.update_dict(r, |d| d.set(b"F".to_vec(), Object::Int(f)))?;
    Ok(())
}

/// Mark or unmark a comment with a checkmark. This adds a hidden state reply with `/StateModel
/// /Marked` by `author`, in reply to `author`'s previous one when there is one; their latest one
/// wins. It's each reviewer's private bookkeeping, not a status.
pub fn set_marked(doc: &mut Document, page: usize, index: usize, marked: bool, author: &str, meta: &Meta) -> Result<usize, AnnotError> {
    let (p, parent) = annot_ref(doc, page, index)?;
    let pd = annot_dict(doc, parent);
    if pd.name(b"Subtype") == Some(b"Popup") {
        return Err(AnnotError::Invalid("pop-ups can't be marked".into()));
    }
    let state = if marked { "Marked" } else { "Unmarked" };
    let text = format!("{state} set by {}", if author.is_empty() { "unknown" } else { author });
    let mut d = base_dict("Text", [0.0; 4], p, &text, author, meta);
    d.set(b"Rect".to_vec(), pd.get(b"Rect").cloned().unwrap_or_else(|| num_array(&[0.0; 4])));
    d.set(b"IRT".to_vec(), Object::Ref(last_state_reply(doc, p, parent, author, "Marked").unwrap_or(parent)));
    d.set(b"F".to_vec(), Object::Int(FLAG_HIDDEN | FLAG_PRINT | FLAG_NO_ZOOM | FLAG_NO_ROTATE));
    d.set(b"State".to_vec(), PdfString::text(state));
    d.set(b"StateModel".to_vec(), PdfString::text("Marked"));
    let r = doc.add(Object::Dict(d));
    let mut list = annots(doc, p);
    list.push(Object::Ref(r));
    let i = list.len() - 1;
    change_annots(doc, p, list)?;
    Ok(i)
}

/// `author`'s latest `model` state reply about `target` on page `p`, for the next change to reply
/// to: ISO 32000-2 §12.5.6.3, "Additional state changes shall be made by adding text annotations
/// in reply to the previous reply for a given user". A state reply is about the
/// annotation its `/IRT` chain reaches past other state replies; a loop reaches nothing. Each
/// reply's answer is kept, so a long history is walked once.
fn last_state_reply(doc: &Document, p: ObjRef, target: ObjRef, author: &str, model: &str) -> Option<ObjRef> {
    use std::collections::{HashMap, HashSet};
    // As the readers see it: a readable `/State` (not null, empty or another type), or a known
    // `/StateModel` whose default state applies.
    let is_state = |r: ObjRef| {
        doc.get(r).as_dict().is_some_and(|d| {
            text_value(doc, d, b"State").is_some() || matches!(text_value(doc, d, b"StateModel").as_deref(), Some("Marked" | "Review"))
        })
    };
    let irt = |r: ObjRef| doc.get(r).as_dict().and_then(|d| d.get(b"IRT").and_then(Object::as_ref));
    let mut reaches: HashMap<ObjRef, Option<ObjRef>> = HashMap::new();
    let mut mine = Vec::new();
    for r in annots(doc, p).iter().filter_map(Object::as_ref).filter(|&r| r != target) {
        let d = annot_dict(doc, r);
        if text_value(doc, &d, b"StateModel").as_deref() != Some(model) || text_value(doc, &d, b"T").unwrap_or_default() != author.trim() {
            continue;
        }
        let (mut path, mut seen, mut at) = (vec![r], HashSet::from([r]), irt(r));
        let about = loop {
            let Some(up) = at else { break None };
            if let Some(&known) = reaches.get(&up) {
                break known;
            }
            if !is_state(up) {
                break Some(up);
            }
            if !seen.insert(up) {
                break None;
            }
            path.push(up);
            at = irt(up);
        };
        for x in path {
            reaches.insert(x, about);
        }
        if about == Some(target) {
            mine.push(r);
        }
    }
    // The end of the chain, whatever order the page lists it in: a reply none of the others
    // replies to; among several (changes that don't chain), the last listed.
    let answered: HashSet<ObjRef> = mine.iter().filter_map(|&r| irt(r)).collect();
    mine.iter().rev().copied().find(|r| !answered.contains(r))
}

/// Move a comment (and its pop-up) by `(dx, dy)` points. The appearance moves with `/Rect`.
pub fn move_annotation(doc: &mut Document, page: usize, index: usize, dx: f64, dy: f64, meta: &Meta) -> Result<(), AnnotError> {
    if !finite(&[dx, dy]) {
        return Err(AnnotError::Invalid("invalid offset".into()));
    }
    let (_, r) = annot_ref(doc, page, index)?;
    unlocked(doc, r)?;
    let shift = |o: &Object, every: bool| -> Option<Object> {
        let a = o.as_array()?;
        Some(Object::Array(
            a.iter()
                .enumerate()
                .map(|(i, v)| match v.as_f64() {
                    Some(x) if every || i < 4 => Object::Real(x + if i % 2 == 0 { dx } else { dy }),
                    _ => v.clone(),
                })
                .collect(),
        ))
    };
    let popup = annot_dict(doc, r).reference(b"Popup");
    doc.update_dict(r, |d| {
        for (k, every) in [(&b"Rect"[..], false), (b"QuadPoints", true), (b"L", false), (b"CL", true), (b"Vertices", true)] {
            if let Some(v) = d.get(k).and_then(|o| shift(o, every)) {
                d.set(k.to_vec(), v);
            }
        }
        if let Some(Object::Array(list)) = d.get(b"InkList").cloned() {
            let moved = list.iter().map(|s| shift(s, true).unwrap_or_else(|| s.clone())).collect();
            d.set(b"InkList".to_vec(), Object::Array(moved));
        }
        touch(d, meta);
    })?;
    if let Some(p) = popup
        && doc.get(p).as_dict().is_some()
    {
        doc.update_dict(p, |d| {
            if let Some(v) = d.get(b"Rect").and_then(|o| shift(o, false)) {
                d.set(b"Rect".to_vec(), v);
            }
        })?;
    }
    Ok(())
}

/// The indirect object a reference ends at, following a chain of references as the inspector
/// does. `None` for a direct object or a chain longer than the reader follows.
fn resolved_ref(doc: &Document, o: &Object) -> Option<ObjRef> {
    let mut r = o.as_ref()?;
    for _ in 0..32 {
        match &*doc.get(r) {
            Object::Ref(next) => r = *next,
            _ => return Some(r),
        }
    }
    None
}

/// The first leaf page that owns each shared `/Annots` array object, each annotation object, and
/// each pop-up that a listed comment validly links through `/Popup`. Build it once with
/// [`annotation_owners`] and pass it to [`transform_annotations_with_owners`] for every page in a
/// batch, instead of walking the whole document again for each page.
#[derive(Clone, Debug)]
pub struct AnnotationOwners {
    arrays: HashMap<ObjRef, usize>,
    objects: HashMap<ObjRef, usize>,
}

#[cfg(test)]
thread_local! {
    /// How many times a page transform walked the document to work out annotation ownership.
    pub(crate) static ANNOTATION_OWNERS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Which page owns each listed annotation, using the rule the annotation listing applies: a
/// shared `/Annots` array object belongs to the first leaf page that names it, and an annotation
/// object belongs to the first page whose array was read that lists it. A pop-up named in a listed
/// comment's `/Popup` follows the same reader rule as the comment listing (`own_popup`): when the
/// subtype is `/Popup` and `/Parent` is absent or resolves to that comment, the first comment in
/// document order that links it owns it. That owner may be a comment on an earlier page, and a
/// pop-up no page lists can be linked by several comments on different pages; giving it one owner
/// keeps a later page from moving a window the reader shows on an earlier one, and a batch from
/// moving the same rectangle twice. This is what a reader reports on that page, so moving it from
/// any later page would move a comment the reader shows on an earlier one.
pub fn annotation_owners(doc: &Document) -> Result<AnnotationOwners, AnnotError> {
    #[cfg(test)]
    ANNOTATION_OWNERS_BUILT.with(|c| c.set(c.get() + 1));
    let mut arrays: HashMap<ObjRef, usize> = HashMap::new();
    let mut objects: HashMap<ObjRef, usize> = HashMap::new();
    for (number, page) in page_refs(doc)?.into_iter().enumerate() {
        let Some(d) = doc.get(page).as_dict().cloned() else { continue };
        let Some(annots) = d.get(b"Annots") else { continue };
        if let Some(id) = resolved_ref(doc, annots) {
            if arrays.contains_key(&id) {
                // The inspector skips a later page's sighting of a shared array object whole.
                continue;
            }
            arrays.insert(id, number);
        }
        let Some(list) = doc.resolve(annots).as_array().cloned() else { continue };
        for entry in &list {
            let (own, annot) = match entry {
                Object::Ref(_) => {
                    let Some(id) = resolved_ref(doc, entry) else { continue };
                    objects.entry(id).or_insert(number);
                    let Some(d) = doc.get(id).as_dict().cloned() else { continue };
                    (Some(id), d)
                }
                Object::Dict(d) => (None, d.clone()),
                _ => continue,
            };
            // Only a link the reader accepts makes the pop-up this comment's: a stale `/Parent`
            // naming another comment leaves it to that comment, and a non-pop-up stays unowned.
            if let Some(popup) = own_popup(doc, own, &annot) {
                objects.entry(popup).or_insert(number);
            }
        }
    }
    Ok(AnnotationOwners { arrays, objects })
}

/// Map one page's annotations through `m` (a PDF matrix `[a b c d e f]`), geometry only: a
/// comment stays where the thing it marks now is. No `/M` is written: turning a page is not a
/// comment edit.
///
/// Returns whether any geometry was moved: `Ok(false)` means the page holds no annotation geometry
/// this function acts on. Every piece of geometry on the page is mapped before any dictionary is
/// written. An annotation whose geometry cannot be read, or whose mapped coordinates cannot be
/// represented, fails the whole call with `AnnotError::Invalid` and no object is changed: a
/// comment left in place while the page moved would point at something else.
///
/// This single-page entry point builds ownership for its one call. A batch that places several
/// pages builds [`AnnotationOwners`] once with [`annotation_owners`] and calls
/// [`transform_annotations_with_owners`] for each page, so the document is not walked once per
/// page.
pub fn transform_annotations(doc: &mut Document, page: usize, m: [f64; 6]) -> Result<bool, AnnotError> {
    let owners = annotation_owners(doc)?;
    transform_annotations_with_owners(doc, page, m, &owners)
}

/// [`transform_annotations`] with ownership prepared once for a batch by [`annotation_owners`].
/// The prepared maps hold object identities, not copies of the `/Annots` lists, so a page's own
/// inline-list rewrite during the batch does not invalidate them, and a shared annotation still
/// belongs to the first page that listed it.
pub fn transform_annotations_with_owners(doc: &mut Document, page: usize, m: [f64; 6], owners: &AnnotationOwners) -> Result<bool, AnnotError> {
    if !finite(&m) {
        return Err(AnnotError::Invalid("invalid transform".into()));
    }
    let p = page_ref(doc, page)?;
    // A shared `/Annots` array object is listed on its first page only; a later page listing it
    // owns none of its entries, so there is nothing here the reader places on this page to move.
    if let Some(annots) = doc.get(p).as_dict().and_then(|d| d.get(b"Annots"))
        && let Some(id) = resolved_ref(doc, annots)
        && owners.arrays.get(&id).is_some_and(|&owner| owner != page)
    {
        return Ok(false);
    }
    // An annotation or pop-up object owned by an earlier page belongs there, not to this page's
    // transform. A pop-up no page lists belongs to the first listed comment that validly links it
    // (see `annotation_owners`), so only that comment's page moves it; another comment naming the
    // same pop-up, on this page or a later one, leaves it alone.
    let belongs_elsewhere = |r: ObjRef| owners.objects.get(&r).is_some_and(|&owner| owner != page);
    let mut list = annots(doc, p);
    let mut inline = false;
    // A note PdfCraft makes lists its pop-up among the page's annotations and also names it in
    // `/Popup` (`create::add_popup`); mapping each sighting would move the pop-up by the matrix
    // twice. A pop-up that is only named in `/Popup` still moves once, when it is first seen.
    let mut moved: HashSet<ObjRef> = HashSet::new();
    // The writes wait until every entry has been mapped: a later entry that cannot be placed must
    // not leave an earlier one moved while the page content stays where it was.
    let mut pending: Vec<(ObjRef, Dict)> = Vec::new();
    // Every `/InkList` point this page transform expands is charged here: a shared stroke listed
    // again and again becomes a new output array each time, so the total, not just one stroke's
    // length, bounds the work done before anything is written.
    let mut ink_points = 0usize;
    for entry in &mut list {
        let popup = match entry {
            Object::Ref(_) => {
                let Some(r) = resolved_ref(doc, entry) else { continue };
                if moved.contains(&r) || belongs_elsewhere(r) {
                    continue;
                }
                let Some(mut d) = doc.get(r).as_dict().cloned() else { continue };
                unlocked_geometry(doc, &d)?;
                // Take the linked pop-up the reader accepts: a `/Popup` annotation whose `/Parent`
                // (when present) resolves to this annotation. A stale link from one note must not
                // move the pop-up of another note on a later page.
                let popup = own_popup(doc, Some(r), &d);
                if map_geometry(doc, &mut d, m, &mut ink_points)? {
                    moved.insert(r);
                    pending.push((r, d));
                }
                popup
            }
            Object::Dict(d) => {
                unlocked_geometry(doc, d)?;
                // An inline annotation has no reference a pop-up's `/Parent` can name, so only a
                // pop-up without `/Parent` is its own, as the reader reads it.
                let popup = own_popup(doc, None, d);
                if map_geometry(doc, d, m, &mut ink_points)? {
                    inline = true;
                }
                popup
            }
            _ => continue,
        };
        // A parent with no geometry of its own (a note whose `/Rect` is missing) can still have a
        // readable pop-up: place the pop-up's rectangle independently of the parent's geometry.
        if let Some(r) = popup
            && !belongs_elsewhere(r)
            && moved.insert(r)
            && let Some(mut d) = doc.get(r).as_dict().cloned()
            && let Some(rect) = d.get(b"Rect").filter(|o| !resolved_null(doc, o))
        {
            unlocked_geometry(doc, &d)?;
            let rect = mapped_rect(doc, rect, m)?;
            d.set(b"Rect".to_vec(), rect);
            pending.push((r, d));
        }
    }
    let changed = !pending.is_empty() || inline;
    for (r, d) in pending {
        doc.set(r, Object::Dict(d));
    }
    // An inline dictionary has no object of its own to change: its page's `/Annots` is written.
    if inline {
        // Only this page's own, unlocked annotations were written here. Apple Markup's private
        // editable-ink copy on a shared annotation belongs to the page that owns it: dropping it
        // from an unselected owner (or a locked annotation) would change what that page shows.
        change_annots_with(doc, p, list, |doc, owner, d| {
            annotation_flags(doc, d) & FLAG_LOCKED == 0 && owner.is_none_or(|r| owners.objects.get(&r) == Some(&page))
        })?;
    }
    Ok(changed)
}

/// Refuse to map a locked annotation's geometry. The ordinary comment edits refuse a locked
/// comment ([`unlocked`]), and a page transform moves the same geometry, so it refuses the whole
/// page rather than leaving the locked comment behind while the page turns. A pop-up follows its
/// annotation, so the lock also keeps its linked pop-up where it is.
fn unlocked_geometry(doc: &Document, d: &Dict) -> Result<(), AnnotError> {
    if annotation_flags(doc, d) & FLAG_LOCKED != 0 { Err(AnnotError::Invalid("the comment is locked".into())) } else { Ok(()) }
}

/// A point through the PDF matrix `m`.
fn placed(m: [f64; 6], x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// The numbers of `o`, an array whose numbers may be references, as the readers take them
/// (`render::inspect::annotations`): the array object itself is resolved, and so is each entry.
fn numbers_of(doc: &Document, o: &Object) -> Option<Vec<f64>> {
    let a = doc.resolve(o);
    a.as_array()?.iter().map(|v| doc.resolve(v).as_f64()).collect()
}

/// Whether `o` is the PDF null object, which the standard reads as an absent entry.
fn resolved_null(doc: &Document, o: &Object) -> bool {
    matches!(&*doc.resolve(o), Object::Null)
}

/// Geometry that is present but not in the form the readers take: it cannot be placed with the
/// page, and leaving it behind would make the comment mark the wrong place.
fn unreadable_geometry(what: &str) -> AnnotError {
    AnnotError::Invalid(format!("an annotation's {what} could not be read, so it cannot be moved with the page"))
}

/// A mapped coordinate outside the range [`finite`] accepts (the same `< 1e7` limit every other
/// annotation writer uses): the annotation cannot follow the page there, so the page placement
/// stops rather than leaving it behind.
fn outside_annotation_range() -> AnnotError {
    AnnotError::Invalid("a mapped annotation coordinate is outside the supported range (each must be under 1e7)".into())
}

/// `o`'s four corners through `m`, as the axis-aligned box around them. A rotation or a shear
/// turns the rectangle into a parallelogram, so the box around all four corners is the smallest
/// one a reader can put it in: mapping only the two diagonal corners can make it vanish.
fn mapped_rect(doc: &Document, o: &Object, m: [f64; 6]) -> Result<Object, AnnotError> {
    let values = numbers_of(doc, o).ok_or_else(|| unreadable_geometry("rectangle"))?;
    let values = <[f64; 4]>::try_from(values).map_err(|_| unreadable_geometry("rectangle"))?;
    Ok(num_array(&mapped_rect_values(values, m)?))
}

/// The axis-aligned box around the four corners of `values` through `m`; a mapped coordinate
/// outside the range [`finite`] accepts is an error for the whole transform.
///
/// Annotations record no source geometry: `/Rect` itself is replaced by these bounds, so a 2°
/// turn grows a wide square's box and every further turn bounds the previously bounded box again,
/// accumulating growth rather than returning to the original source. A later change that wants
/// source geometry for annotations needs its own baseline; the test
/// `repeated_small_turns_grow_a_square_rect_to_the_bounds_of_its_turned_corners` records today's
/// behaviour.
fn mapped_rect_values(values: [f64; 4], m: [f64; 6]) -> Result<[f64; 4], AnnotError> {
    let [x0, y0, x1, y1] = values;
    let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| placed(m, x, y));
    let xs = corners.map(|p| p.0);
    let ys = corners.map(|p| p.1);
    let r = [
        xs.iter().copied().fold(f64::INFINITY, f64::min),
        ys.iter().copied().fold(f64::INFINITY, f64::min),
        xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    ];
    if finite(&r) { Ok(r) } else { Err(outside_annotation_range()) }
}

/// `o`, an array of point coordinates, with every pair through `m`. A trailing unpaired number is
/// kept as it is. An entry that is not a number, or a mapped point outside the representable
/// range, is an error: the array is geometry the comment is drawn from, so a silently unmoved
/// point would show it somewhere other than what it annotates.
fn mapped_points(doc: &Document, o: &Object, m: [f64; 6]) -> Result<Object, AnnotError> {
    let a = doc.resolve(o);
    let a = a.as_array().ok_or_else(|| unreadable_geometry("points"))?;
    let mut out = Vec::with_capacity(a.len());
    for pair in a.chunks(2) {
        let [x, y] = match pair {
            [x, y] => match (doc.resolve(x).as_f64(), doc.resolve(y).as_f64()) {
                (Some(x), Some(y)) => [x, y],
                _ => return Err(unreadable_geometry("points")),
            },
            _ => {
                out.extend(pair.iter().cloned());
                continue;
            }
        };
        let (x, y) = placed(m, x, y);
        if !finite(&[x, y]) {
            return Err(outside_annotation_range());
        }
        out.push(Object::Real(x));
        out.push(Object::Real(y));
    }
    Ok(Object::Array(out))
}

/// `/QuadPoints` is a sequence of quadrilaterals, eight numbers each. A group with an entry that
/// is not a number is not a quadrilateral any reader can use: `pdfcraft_geom::usable_quads` drops
/// that group and keeps the others, so this maps the valid groups and leaves a malformed one as
/// it was instead of abandoning the whole array. The second value says whether any group moved.
/// A readable group whose mapped coordinates cannot be represented is an error for the whole call.
fn mapped_quads(doc: &Document, o: &Object, m: [f64; 6]) -> Result<(Object, bool), AnnotError> {
    let a = doc.resolve(o);
    let a = a.as_array().ok_or_else(|| unreadable_geometry("quadrilateral points"))?;
    let mut out = Vec::with_capacity(a.len());
    let mut moved = false;
    for group in a.chunks(8) {
        if group.len() < 8 {
            // A trailing partial group is not a quadrilateral: `usable_quads` drops it too.
            out.extend(group.iter().cloned());
            continue;
        }
        let mut quad = [0.0; 8];
        let readable = group.iter().zip(quad.iter_mut()).all(|(v, slot)| {
            match doc.resolve(v).as_f64() {
                // The shared reader keeps only values that survive an `f32`: anything else drops
                // the group as malformed, not the page.
                Some(n) if n.is_finite() && (n as f32).is_finite() => {
                    *slot = n;
                    true
                }
                _ => false,
            }
        });
        if !readable {
            out.extend(group.iter().cloned());
            continue;
        }
        for pair in quad.chunks(2) {
            let (x, y) = placed(m, pair[0], pair[1]);
            if !finite(&[x, y]) {
                return Err(outside_annotation_range());
            }
            out.push(Object::Real(x));
            out.push(Object::Real(y));
        }
        moved = true;
    }
    Ok((Object::Array(out), moved))
}

/// Map the geometry keys [`move_annotation`] moves and [`PCMeasurePoints`]; returns whether
/// anything was written. Geometry that is present must map completely: an error leaves the whole
/// annotation, and the whole page transform, unchanged.
fn map_geometry(doc: &Document, d: &mut Dict, m: [f64; 6], ink_points: &mut usize) -> Result<bool, AnnotError> {
    let mut changed = false;
    if let Some(o) = d.get(b"Rect")
        && !resolved_null(doc, o)
    {
        let values = numbers_of(doc, o).ok_or_else(|| unreadable_geometry("rectangle"))?;
        let values = <[f64; 4]>::try_from(values).map_err(|_| unreadable_geometry("rectangle"))?;
        let rect = mapped_rect_values(values, m)?;
        // A callout's editable text box is `/Rect` inset by `/RD`, and the leader's `/CL` points
        // are already mapped. Map both boxes: the inner one's image gives the new inset from the
        // mapped outer bounds, so the reader's `Rect - RD` recovers the placed text box. A
        // translation keeps the stored inset exactly instead of recomputing it with rounding.
        let is_callout = d.name(b"Subtype") == Some(b"FreeText".as_slice()) && callout_line(doc, d).is_some();
        let is_translation = m[0] == 1.0 && m[1] == 0.0 && m[2] == 0.0 && m[3] == 1.0;
        if is_callout && let Some(rd_o) = d.get(b"RD").filter(|o| !resolved_null(doc, o)) {
            let rd_values = numbers_of(doc, rd_o).ok_or_else(|| unreadable_geometry("callout text box inset"))?;
            let rd = <[f64; 4]>::try_from(rd_values).map_err(|_| unreadable_geometry("callout text box inset"))?;
            if !rd.iter().all(|x| x.is_finite() && *x >= 0.0) {
                return Err(unreadable_geometry("callout text box inset"));
            }
            let inner = callout_text_box(doc, d).ok_or_else(|| unreadable_geometry("callout text box"))?;
            let final_rd = if is_translation {
                rd
            } else {
                let inner = mapped_rect_values(inner, m)?;
                let [ox0, oy0, ox1, oy1] = rect;
                let [ix0, iy0, ix1, iy1] = inner;
                let rd = [ix0 - ox0, iy0 - oy0, ox1 - ix1, oy1 - iy1].map(|v| v.max(0.0));
                if !finite(&rd) {
                    return Err(outside_annotation_range());
                }
                rd
            };
            // Check the text box the reader reconstructs from the values that would actually be
            // stored, not the mapped inner box: floating-point rounding in the new `/Rect` (even
            // from a translation, which keeps `/RD`) can leave it just under one point. Committing
            // that would make `callout_text_box` drop the box and `set_points` refuse further
            // leader edits, and a later scale could not restore it because the stored box would
            // be rejected first.
            if inset_text_box(rect, final_rd).is_none() {
                return Err(AnnotError::Invalid("the transformed callout's text box is smaller than one point in a direction".into()));
            }
            if !is_translation {
                d.set(b"RD".to_vec(), num_array(&final_rd));
            }
        }
        d.set(b"Rect".to_vec(), num_array(&rect));
        changed = true;
    }
    if let Some(o) = d.get(b"QuadPoints")
        && !resolved_null(doc, o)
    {
        let (points, any) = mapped_quads(doc, o, m)?;
        if any {
            d.set(b"QuadPoints".to_vec(), points);
            changed = true;
        }
    }
    // `/PCMeasurePoints` holds the points a radius or diameter was fitted to: the measurement
    // reader fits the circle from them and only uses `/Rect` to place the caption, so leaving
    // them behind would measure a circle on the page the page no longer draws.
    for k in [&b"L"[..], b"CL", b"Vertices", b"PCMeasurePoints"] {
        if let Some(o) = d.get(k)
            && !resolved_null(doc, o)
        {
            let points = mapped_points(doc, o, m)?;
            d.set(k.to_vec(), points);
            changed = true;
        }
    }
    let ink = d.get(b"InkList").map(|o| doc.resolve(o));
    if let Some(ink) = ink.as_deref()
        && !matches!(ink, Object::Null)
    {
        let strokes = ink.as_array().ok_or_else(|| unreadable_geometry("ink list"))?;
        // Charge every listed occurrence before mapping any of them: each reference to a shared
        // stroke builds a new output array of the full stroke length, so the cumulative count
        // must be checked before that expansion starts. Count each resolved stroke the way
        // `ink_strokes` does (its numbers in pairs, `len / 2` points); a non-array stroke is
        // left to `mapped_points` to reject as unreadable geometry.
        for s in strokes {
            let stroke = doc.resolve(s);
            let Some(a) = stroke.as_array() else { continue };
            charge_ink_points(ink_points, a.len())?;
        }
        let mut mapped = Vec::with_capacity(strokes.len());
        for s in strokes {
            mapped.push(mapped_points(doc, s, m)?);
        }
        if !mapped.is_empty() {
            d.set(b"InkList".to_vec(), Object::Array(mapped));
            changed = true;
        }
    }
    Ok(changed)
}
/// Resize a rectangle, oval, text box, stamp or drawing to `rect`. Stamps keep their appearance,
/// which PDF viewers scale from its bounding box into the new rectangle; drawings scale their
/// strokes and get a new one.
pub fn set_rect(doc: &mut Document, page: usize, index: usize, rect: [f64; 4], meta: &Meta) -> Result<(), AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    unlocked(doc, r)?;
    let d = annot_dict(doc, r);
    let subtype = String::from_utf8_lossy(d.name(b"Subtype").unwrap_or_default()).into_owned();
    if subtype == "Stamp" {
        let rect = normalize(rect);
        if !finite(&rect) || rect[2] <= rect[0] || rect[3] <= rect[1] {
            return Err(AnnotError::Invalid("invalid rectangle (too small)".into()));
        }
        doc.update_dict(r, |d| {
            d.set(b"Rect".to_vec(), num_array(&rect));
            touch(d, meta);
        })?;
        return Ok(());
    }
    if subtype == "Ink" {
        return resize_ink(doc, r, normalize(rect), meta);
    }
    if !matches!(subtype.as_str(), "Square" | "Circle" | "FreeText") {
        return Err(AnnotError::Invalid(format!("{subtype} comments can't be resized")));
    }
    // An oval's or a circle's frame is resized: its text box follows inside.
    let shape = if subtype == "FreeText" { BorderShape::of(&d) } else { BorderShape::Rectangle };
    let rect = match (shape, text_box_of(&d)) {
        (BorderShape::Rectangle, _) | (_, None) => rect,
        // A circle's text box keeps its proportions and reaches the circle with its longer sides;
        // the circle then goes around it again, never closer than its text allows.
        (BorderShape::Circle, Some(was)) => {
            let (o, w) = (normalize(rect), normalize(was));
            let (cx, cy, r) = ((o[0] + o[2]) / 2.0, (o[1] + o[3]) / 2.0, (o[2] - o[0]).min(o[3] - o[1]) / 2.0);
            let (wx, wy) = ((w[2] - w[0]) / 2.0, (w[3] - w[1]) / 2.0);
            let k = r / wx.max(wy).max(1e-6);
            let (ix, iy) = ((wx * k).max(0.5), (wy * k).max(0.5));
            [cx - ix, cy - iy, cx + ix, cy + iy]
        }
        (shape, Some(was)) => shape.inside(rect, border_width_of(&d), was),
    };
    apply_text_box(doc, r, rect, meta, false)
}

/// A FreeText's text box: `/Rect` inset by `/RD` for a callout or a text box inside an oval or a
/// circle, else `/Rect`. `None` when they can't be read.
pub(crate) fn text_box_of(d: &Dict) -> Option<[f64; 4]> {
    let nums = |key: &[u8]| -> Option<Vec<f64>> { d.get(key)?.as_array()?.iter().map(|o| o.as_f64()).collect() };
    let rect = normalize(four(&nums(b"Rect")?)?);
    if !d.contains(b"CL") && BorderShape::of(d) == BorderShape::Rectangle {
        return Some(rect);
    }
    let rd = appearance::inset(d)?;
    let tb = [rect[0] + rd[0], rect[1] + rd[1], rect[2] - rd[2], rect[3] - rd[3]];
    (tb[2] - tb[0] >= 1.0 && tb[3] - tb[1] >= 1.0).then_some(tb)
}

/// Give text box or typewriter text `d`, whose text box is `tb`, the border `shape` (`width`
/// wide): `/Rect` around it, `/RD` and `/PCBorderShape`, or for a rectangle `/Rect` the text
/// box itself again.
pub(crate) fn shape_text_box(d: &mut Dict, tb: [f64; 4], shape: BorderShape, width: f64, style: Option<TextStyle>) {
    // A circle goes around the text as the box lays it out.
    let text = style.map(|style| text_extent(d, displayed_sides(d, tb).0 - 2.0 * (2.0 + width.max(0.0)), style));
    let outer = shape.around(tb, width, text);
    d.set(b"Rect".to_vec(), num_array(&outer));
    if shape == BorderShape::Rectangle {
        d.remove(b"PCBorderShape");
        d.remove(b"RD");
    } else {
        d.set(b"PCBorderShape".to_vec(), Object::name(shape.name()));
        // A circle touching the text box's sides would put them a rounding error outside it.
        let tb = normalize(tb);
        let rd = [tb[0] - outer[0], tb[1] - outer[1], outer[2] - tb[2], outer[3] - tb[3]].map(|x| x.max(0.0));
        d.set(b"RD".to_vec(), num_array(&rd));
    }
}

/// Resolve the text style before changing the dictionary, just as drawing resolves /DA and /DS
/// and the /DR font named by /DA. Only circles use text metrics to size the border.
pub(crate) fn circle_text_style(doc: &Document, d: &Dict, shape: BorderShape) -> Option<TextStyle> {
    (shape == BorderShape::Circle).then(|| {
        let direct = crate::draw::with_direct_values(doc, d);
        text_style::text_style(&direct, text_style::dr_face(doc, &direct))
    })
}

/// The width of the widest line and the height of the lines of FreeText `d`'s text, as its
/// appearance lays the text out `wrap` wide.
fn text_extent(d: &Dict, wrap: f64, TextStyle { face, size, .. }: TextStyle) -> [f64; 2] {
    let text = d.get(b"Contents").and_then(|o| o.as_string()).map(PdfString::to_text).unwrap_or_default();
    let measure = |s: &str, size| appearance::text_width_in(face, s, size);
    let lines = pdfcraft_fonts::wrap_with(&text, size, wrap.max(1.0), measure);
    let widest = lines.iter().map(|line| measure(line, size)).fold(0.0, f64::max);
    [widest, appearance::text_lines_height(&lines, size)]
}

/// The width and height of FreeText `d`'s text box `tb` as displayed: swapped on a page turned by
/// a quarter, where its text is laid out upright.
fn displayed_sides(d: &Dict, tb: [f64; 4]) -> (f64, f64) {
    let tb = normalize(tb);
    let (w, h) = (tb[2] - tb[0], tb[3] - tb[1]);
    if matches!(appearance::text_turn(d), 90 | 270) { (h, w) } else { (w, h) }
}

/// FreeText `d`'s text box `tb`, with a border `width` wide, made as large as its text wrapped
/// `wrap` wide needs (its widest line and its lines, inside the padding a box sized to its text
/// has) and centred where it was: a circle goes around this, not around a box wider than its text.
fn snug_text_box(d: &Dict, tb: [f64; 4], width: f64, wrap: f64, style: TextStyle) -> [f64; 4] {
    let tb = normalize(tb);
    let pad = 2.0 + width.max(0.0);
    let [w, h] = text_extent(d, wrap, style);
    let (hx, hy) = (w / 2.0 + pad + 2.0, h / 2.0 + pad + 1.0);
    let (hx, hy) = if matches!(appearance::text_turn(d), 90 | 270) { (hy, hx) } else { (hx, hy) };
    let (cx, cy) = ((tb[0] + tb[2]) / 2.0, (tb[1] + tb[3]) / 2.0);
    [cx - hx, cy - hy, cx + hx, cy + hy]
}

/// Whether FreeText `d` is a circle whose text box is snug around its text ([`snug_text_box`]):
/// it then follows its text as that changes, where one made larger by hand keeps its size.
fn is_snug(doc: &Document, d: &Dict) -> bool {
    let Some(style) = circle_text_style(doc, d, BorderShape::of(d)) else { return false };
    let Some(tb) = text_box_of(d) else { return false };
    let width = border_width_of(d);
    let s = snug_text_box(d, tb, width, displayed_sides(d, tb).0 - 2.0 * (2.0 + width), style);
    let tb = normalize(tb);
    ((s[2] - s[0]) - (tb[2] - tb[0])).abs() < 0.5 && ((s[3] - s[1]) - (tb[3] - tb[1])).abs() < 0.5
}

/// The text box of a circle snug around its text for the text and size it has now: its lines up to
/// 300 pt wide, centred where it was.
fn snug_refit(doc: &Document, r: ObjRef) -> Option<[f64; 4]> {
    let d = annot_dict(doc, r);
    let width = border_width_of(&d);
    let style = circle_text_style(doc, &d, BorderShape::of(&d))?;
    Some(snug_text_box(&d, text_box_of(&d)?, width, 300.0 - 2.0 * (2.0 + width), style))
}

/// Give a text box or typewriter text an oval, a circle or a rectangle for its border, and redraw
/// it. Its text box keeps its place; the oval or circle goes around it. For a circle the text box
/// first shrinks to its text, its lines wrapped as they are.
pub fn set_border_shape(doc: &mut Document, page: usize, index: usize, shape: BorderShape, meta: &Meta) -> Result<(), AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    unlocked(doc, r)?;
    let d = annot_dict(doc, r);
    if d.name(b"Subtype") != Some(b"FreeText") || d.contains(b"CL") {
        return Err(AnnotError::Invalid("only text boxes and typewriter text have a border shape".into()));
    }
    let tb = text_box_of(&d).ok_or_else(|| AnnotError::Invalid("the text box can't be read".into()))?;
    let style = circle_text_style(doc, &d, shape);
    let tb = style.map_or(tb, |style| {
        let width = border_width_of(&d);
        snug_text_box(&d, tb, width, displayed_sides(&d, tb).0 - 2.0 * (2.0 + width), style)
    });
    refuse_foreign_text(doc, &d)?;
    let before = d;
    doc.update_dict(r, |d| {
        shape_text_box(d, tb, shape, border_width_of(d), style);
        touch(d, meta);
    })?;
    redraw_or_restore(doc, r, before)
}

/// At most this many points reshape a comment (a drawn polygon has a handful).
const MAX_POINTS: usize = 100_000;

/// Reshape a line, connected lines, a polygon, a cloud or a callout: its points in user space (a
/// line's two ends, the others' corners; a callout's arrow point and, if it has one, its knee), as
/// dragging the comment's handles sets them. `/Rect` follows the points with room for the line's
/// width and endings, as when the comment was drawn, and the appearance is redrawn. A callout's
/// text box stays where it is and its leader line re-attaches. A measurement keeps the points it
/// measured.
pub fn set_points(doc: &mut Document, page: usize, index: usize, points: &[[f64; 2]], meta: &Meta) -> Result<(), AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    unlocked(doc, r)?;
    let d = annot_dict(doc, r);
    // A measurement kind saved without a scale (an angle) is recognised by `/PCMeasureKind`.
    if d.contains(b"Measure") || d.contains(b"PCMeasureKind") {
        return Err(AnnotError::Invalid("a measurement's points are where it measured".into()));
    }
    if points.len() > MAX_POINTS {
        return Err(AnnotError::Invalid(format!("at most {MAX_POINTS} points")));
    }
    if d.name(b"Subtype") == Some(b"FreeText") && callout_line(doc, &d).is_some() {
        // A callout's points: its arrow point, then optionally its knee (a four-number `/CL`
        // gains one; ISO 32000-2 Table 177 allows both forms). The arrow point alone keeps a knee.
        if !matches!(points.len(), 1 | 2) || !finite(&points.concat()) {
            return Err(AnnotError::Invalid("a callout has an arrow point and, optionally, a knee".into()));
        }
        let text_box = callout_text_box(doc, &d).ok_or_else(|| AnnotError::Invalid("the callout's text box (/RD) can't be read".into()))?;
        return place_text_box(doc, r, text_box, Some(points), meta, false);
    }
    // The width the appearance draws with (`/BS`, else `/Border`), so the room is the drawn stroke's.
    let style = Style { width: appearance::border_width(&d), ..Style::default() };
    let ends = line_endings_of(&d).unwrap_or_default();
    let (start, end) = (ends.first().copied().unwrap_or(LineEnding::None), ends.get(1).copied().unwrap_or(LineEnding::None));
    let subtype = String::from_utf8_lossy(d.name(b"Subtype").unwrap_or_default()).into_owned();
    // Each checks the points too: finite, and far enough apart to draw.
    let (rect, key): ([f64; 4], &[u8]) = match (subtype.as_str(), points) {
        ("Line", [from, to]) => (rect_for(&Shape::Line { from: *from, to: *to, start, end }, &style)?, b"L"),
        ("Line", _) => return Err(AnnotError::Invalid("a line has two ends".into())),
        ("PolyLine", _) => (rect_for(&Shape::PolyLine { vertices: points.to_vec(), start, end }, &style)?, b"Vertices"),
        // Room for the cloud as the appearance draws it: `/BE /S /C` at its own intensity
        // (Table 169), which may reach further than a new cloud's intensity 1.
        ("Polygon", _) => (polygon_rect(points, style.width, appearance::cloud_intensity(&d))?, b"Vertices"),
        (other, _) => return Err(AnnotError::Invalid(format!("{other} comments have no points to move"))),
    };
    let before = d;
    doc.update_dict(r, |d| {
        d.set(key.to_vec(), num_array(&points.concat()));
        d.set(b"Rect".to_vec(), num_array(&rect));
        touch(d, meta);
    })?;
    redraw_or_restore(doc, r, before)
}

const MAX_QUADS: usize = 50_000;

/// Give a highlight, underline, strikethrough or squiggly underline new text area `quads` (user
/// space, a `/QuadPoints` quadrilateral each): the range it covers is extended or reduced, as
/// Acrobat lets one select the markup and change the text it marks. `/Rect` follows the
/// quadrilaterals and the appearance is redrawn; the colour, opacity, contents, replies and every
/// other entry are kept. A locked markup, another kind of comment, a redaction (its area is what
/// is removed) or an empty or non-finite area is refused, and nothing changes.
///
/// Each quad's corners may come in the order Acrobat writes and the appearance draws (top left,
/// top right, bottom left, bottom right), or around the area as ISO 32000-2 §12.5.6.10 (Table
/// 182) describes it, the text running from the first corner to the second; the latter are stored
/// in the former order. A quad whose first two corners are opposite each other is refused.
pub fn set_quads(doc: &mut Document, page: usize, index: usize, quads: &[[f64; 8]], meta: &Meta) -> Result<(), AnnotError> {
    if quads.len() > MAX_QUADS {
        return Err(AnnotError::Invalid(format!("at most {MAX_QUADS} text areas")));
    }
    let bad_area = || AnnotError::Invalid("text areas need quadrilaterals with nonzero finite area".into());
    if quads.is_empty() {
        return Err(bad_area());
    }
    // Non-collinear corners span an area in either Z-order or perimeter order. Validate every
    // quad before annot_ref can promote an inline annotation to a reference.
    let mut stored = Vec::with_capacity(quads.len());
    for quad in quads {
        let [x0, y0, x1, y1, x2, y2, x3, y3] = *quad;
        let (a, b, c) = ([x1 - x0, y1 - y0], [x2 - x0, y2 - y0], [x3 - x0, y3 - y0]);
        let cross = |[ax, ay]: [f64; 2], [bx, by]: [f64; 2]| ax * by - ay * bx;
        let areas = [cross(a, b), cross(a, c), cross(b, c)];
        if !areas.iter().all(|area| area.is_finite()) || areas.iter().all(|area| *area == 0.0) {
            return Err(bad_area());
        }
        stored.push(z_order(*quad).ok_or_else(|| AnnotError::Invalid("a text area's first two corners must be adjacent".into()))?);
    }
    let quads = stored.as_slice();
    // Read without promotion: even valid geometry must leave an inline entry untouched when
    // its lock or subtype refuses the edit.
    let mut d = annots(doc, page_ref(doc, page)?)
        .get(index)
        .and_then(|entry| doc.resolve(entry).as_dict().cloned())
        .ok_or(AnnotError::NoSuchAnnotation { page, index })?;
    if annotation_flags(doc, &d) & FLAG_LOCKED != 0 {
        return Err(AnnotError::Invalid("the comment is locked".into()));
    }
    let subtype = String::from_utf8_lossy(d.name(b"Subtype").unwrap_or_default()).into_owned();
    let kind = match subtype.as_str() {
        "Highlight" => Markup::Highlight,
        "Underline" => Markup::Underline,
        "StrikeOut" => Markup::StrikeOut,
        "Squiggly" => Markup::Squiggly,
        other => return Err(AnnotError::Invalid(format!("{other} comments have no text range to change"))),
    };
    // Derive the bounds from the validated quadrilaterals.
    let rect = rect_for(&Shape::TextMarkup { kind, quads: quads.to_vec() }, &Style::default())?;
    d.set(b"QuadPoints".to_vec(), num_array(&quads.concat()));
    d.set(b"Rect".to_vec(), num_array(&rect));
    touch(&mut d, meta);
    // Build before promotion: a redraw refusal must not add an object or rewrite /Annots.
    refuse_foreign_text(doc, &d)?;
    let built = build_listed_by(doc, &d, page_ref(doc, page)?).ok_or(AnnotError::Unsupported(subtype))?;
    let (_, r) = annot_ref(doc, page, index)?;
    doc.set(r, Object::Dict(d.clone()));
    // r is now a dictionary, and adding the stream cannot replace an existing object, so
    // store_built's dictionary update cannot fail after promotion.
    store_built(doc, r, &d, built)
}

/// `quad` with its corners in the order the appearance draws them (top left, top right, bottom
/// left, bottom right): kept when already so, reordered from a perimeter order (see
/// [`set_quads`]), `None` when its first two corners are opposite each other.
fn z_order(quad: [f64; 8]) -> Option<[f64; 8]> {
    let [x1, y1, x2, y2, x3, y3, x4, y4] = quad;
    let (p1, p2, p3, p4) = ([x1, y1], [x2, y2], [x3, y3], [x4, y4]);
    let side = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    // Compare signs, not a product, which underflows to zero for a tiny quad.
    let opposite = |s: f64, t: f64| (s < 0.0 && t > 0.0) || (s > 0.0 && t < 0.0);
    // Whether segments ab and cd cross at a point inside both.
    let crosses = |a, b, c, d| opposite(side(a, b, c), side(a, b, d)) && opposite(side(c, d, a), side(c, d, b));
    // The outline drawn from Z-order corners: 1, 2, 4, 3.
    if !crosses(p1, p2, p4, p3) && !crosses(p2, p4, p3, p1) {
        return Some(quad);
    }
    if crosses(p1, p2, p3, p4) || crosses(p2, p3, p4, p1) {
        return None;
    }
    // Around the area: the text runs from corner 1 to corner 2 with the area on its left
    // (counterclockwise, 1-2 the bottom edge) or on its right (clockwise, 1-2 the top edge).
    let counterclockwise = side(p1, p2, p3) > 0.0;
    let [tl, tr, bl, br] = if counterclockwise { [p4, p3, p1, p2] } else { [p1, p2, p4, p3] };
    Some([tl[0], tl[1], tr[0], tr[1], bl[0], bl[1], br[0], br[1]])
}

/// Scale a drawing's strokes into `rect`. The margin between the strokes and the old `/Rect` (half
/// the line width and a little more) stays the same on each side, so the line isn't clipped.
/// Most stroke points a stored drawing may have for resizing or erasing it. Counted as each
/// stroke is resolved, so one stroke array referenced again and again can't expand past it.
pub(crate) const MAX_STORED_INK_POINTS: usize = 1_000_000;
/// Most points the eraser densifies a drawing into before testing them against its path.
const MAX_ERASE_SAMPLES: usize = 4_000_000;

/// Charge one resolved `/InkList` stroke, whose array has `stroke_len` entries, against `points`:
/// every two numbers are a point, as [`ink_strokes`] counts them. Every listing of a shared stroke
/// is charged again. Past [`MAX_STORED_INK_POINTS`] the caller stops before expanding the stroke.
pub(crate) fn charge_ink_points(points: &mut usize, stroke_len: usize) -> Result<(), AnnotError> {
    *points = points.saturating_add(stroke_len / 2);
    if *points > MAX_STORED_INK_POINTS {
        return Err(AnnotError::Invalid(format!("the drawing has more than {MAX_STORED_INK_POINTS} points")));
    }
    Ok(())
}

/// The strokes of an ink annotation's `/InkList`, at most [`MAX_STORED_INK_POINTS`] points.
pub(crate) fn ink_strokes(doc: &Document, d: &Dict) -> Result<Vec<Vec<[f64; 2]>>, AnnotError> {
    let list = d.get(b"InkList").map(|l| doc.resolve(l));
    let mut points = 0usize;
    let mut strokes = Vec::new();
    for s in list.as_deref().and_then(Object::as_array).map(Vec::as_slice).unwrap_or_default() {
        let stroke = doc.resolve(s);
        let Some(a) = stroke.as_array() else {
            strokes.push(Vec::new());
            continue;
        };
        // Charged before the coordinates are read: a shared array costs each time it is listed.
        charge_ink_points(&mut points, a.len())?;
        let v: Vec<f64> = a.iter().filter_map(|x| doc.resolve(x).as_f64()).collect();
        strokes.push(v.as_chunks::<2>().0.iter().map(|p| [p[0], p[1]]).collect());
    }
    Ok(strokes)
}

fn resize_ink(doc: &mut Document, r: ObjRef, rect: [f64; 4], meta: &Meta) -> Result<(), AnnotError> {
    let d = annot_dict(doc, r);
    let strokes = ink_strokes(doc, &d)?;
    let Some(inner) = bounds(strokes.iter().flatten().copied()) else {
        return Err(AnnotError::Invalid("the drawing has no strokes".into()));
    };
    let old = d.get(b"Rect").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default();
    let old: Vec<f64> = old.iter().filter_map(|v| doc.resolve(v).as_f64()).collect();
    let old = match old[..] {
        [a, b, c, e] => normalize([a, b, c, e]),
        _ => inner,
    };
    let margin = [inner[0] - old[0], inner[1] - old[1], old[2] - inner[2], old[3] - inner[3]].map(|m| m.max(0.0));
    let target = [rect[0] + margin[0], rect[1] + margin[1], rect[2] - margin[2], rect[3] - margin[3]];
    if !finite(&rect) || target[2] < target[0] || target[3] < target[1] || rect[2] - rect[0] < 1.0 || rect[3] - rect[1] < 1.0 {
        return Err(AnnotError::Invalid("invalid rectangle (too small)".into()));
    }
    // An axis with no extent (a straight stroke) is centred rather than scaled.
    let axis = |v: f64, a0: f64, a1: f64, b0: f64, b1: f64| if a1 > a0 { b0 + (v - a0) / (a1 - a0) * (b1 - b0) } else { (b0 + b1) / 2.0 };
    let scaled: Vec<Vec<[f64; 2]>> = strokes
        .iter()
        .map(|s| {
            s.iter().map(|p| [axis(p[0], inner[0], inner[2], target[0], target[2]), axis(p[1], inner[1], inner[3], target[1], target[3])]).collect()
        })
        .collect();
    let before = annot_dict(doc, r);
    doc.update_dict(r, |d| {
        d.set(b"InkList".to_vec(), Object::Array(scaled.iter().map(|s| num_array(&s.concat())).collect()));
        d.set(b"Rect".to_vec(), num_array(&rect));
        touch(d, meta);
    })?;
    redraw_or_restore(doc, r, before)
}

/// Store `rect` as a FreeText annotation's text box (or a square's/oval's rectangle): a callout's
/// leader line re-attaches and `/Rect` grows to hold it, and the appearance is redrawn
/// (`new_text`: for changed contents, see [`set_appearance`] and `draw_appearance`).
fn apply_text_box(doc: &mut Document, r: ObjRef, rect: [f64; 4], meta: &Meta, new_text: bool) -> Result<(), AnnotError> {
    place_text_box(doc, r, rect, None, meta, new_text)
}

/// A callout's leader line (`/CL`, ISO 32000-2 Table 177): four numbers (start, end) or six
/// (start, knee, end), as points in user space. `None` when the annotation has no usable `/CL`.
pub(crate) fn callout_line(doc: &Document, d: &Dict) -> Option<Vec<[f64; 2]>> {
    // All or nothing: a non-number would shift every later number into the wrong point.
    let l: Vec<f64> = doc.resolve(d.get(b"CL")?).as_array()?.iter().map(|x| doc.resolve(x).as_f64()).collect::<Option<_>>()?;
    (matches!(l.len(), 4 | 6) && finite(&l)).then(|| l.as_chunks::<2>().0.to_vec())
}

/// The text box `callout_text_box` reads from `/Rect` and `/RD`: the rectangle inset by the
/// offsets, once the corners are put in order, accepted only when both directions are at least
/// one point. Shared with the page transform so it validates the same box from the final values
/// it stages, rounding included.
fn inset_text_box(rect: [f64; 4], rd: [f64; 4]) -> Option<[f64; 4]> {
    let r = normalize(rect);
    let tb = [r[0] + rd[0], r[1] + rd[1], r[2] - rd[2], r[3] - rd[3]];
    (tb[2] - tb[0] >= 1.0 && tb[3] - tb[1] >= 1.0).then_some(tb)
}

/// A callout's text box: `/Rect` inset by `/RD` (ISO 32000-2 Table 177). `None` without both.
pub(crate) fn callout_text_box(doc: &Document, d: &Dict) -> Option<[f64; 4]> {
    let nums = |key: &[u8]| -> Option<Vec<f64>> { doc.resolve(d.get(key)?).as_array()?.iter().map(|o| doc.resolve(o).as_f64()).collect() };
    let r = nums(b"Rect").filter(|v| v.len() == 4 && finite(v))?;
    let rd = nums(b"RD").filter(|v| v.len() == 4 && finite(v) && v.iter().all(|x| *x >= 0.0))?;
    inset_text_box([r[0], r[1], r[2], r[3]], [rd[0], rd[1], rd[2], rd[3]])
}

/// As [`apply_text_box`]. For a callout, `lead` (its arrow point and optional knee, dragged by
/// their handles) replaces the leader line's own points. The arrow point never moves with the box
/// ("The text box moves around a stationary anchor point—the arrow on the end-point line",
/// Acrobat DC Help, 11/28/2019, p. 357), and the line follows the box as Acrobat Pro DC (a 2021
/// Continuous release) was seen to:
/// - the box moved without changing size: the knee and the end move with it (also seen in
///   Acrobat Pro 2026.002.22031);
/// - the box resized with the side the line meets left where it was (the end still on it): the
///   line doesn't change;
/// - otherwise (that side moved): the line meets the middle of that side, the knee
///   [`CALLOUT_KNEE_LINE`] out from it ([`callout_knee_on`]). Acrobat also moves the box next to
///   the arrow point then; PdfCraft leaves the box where it was put.
///
/// With `lead`, the end stays where it is while it is on the side facing the knee (dragging the
/// knee or the arrow point leaves it in Acrobat), and otherwise meets the middle of that side.
fn place_text_box(doc: &mut Document, r: ObjRef, rect: [f64; 4], lead: Option<&[[f64; 2]]>, meta: &Meta, new_text: bool) -> Result<(), AnnotError> {
    let rect = normalize(rect);
    if !finite(&rect) || rect[2] - rect[0] < 1.0 || rect[3] - rect[1] < 1.0 {
        return Err(AnnotError::Invalid("invalid rectangle (too small)".into()));
    }
    let d = annot_dict(doc, r);
    if !new_text {
        refuse_foreign_text(doc, &d)?;
    }
    // A callout's rectangle is its text box: `/Rect` grows to hold the leader line. A four-number
    // `/CL` (no knee) stays four numbers unless `lead` adds a knee.
    let old_line = callout_line(doc, &d);
    let old_box = callout_text_box(doc, &d);
    let old_end = old_line.as_deref().and_then(<[[f64; 2]]>::last).copied();
    // An arrow point alone moves the arrow: a knee the line has stays where it is.
    let kept: [[f64; 2]; 2];
    let lead = match (lead, old_line.as_deref()) {
        (Some([point]), Some([_, knee, _])) => {
            kept = [*point, *knee];
            Some(&kept[..])
        }
        _ => lead,
    };
    let line: Option<Vec<[f64; 2]>> = match (lead, old_line.as_deref()) {
        (Some(lead @ [.., toward]), _) => {
            let side = callout_side(rect, *toward);
            let end = old_end.filter(|e| on_side(rect, side, *e)).unwrap_or_else(|| callout_attach(rect, *toward));
            Some(lead.iter().copied().chain([end]).collect())
        }
        (Some(_), _) => None,
        (None, Some(old @ [start, .., end])) => {
            let (start, end) = (*start, *end);
            let knee = old.get(1).filter(|_| old.len() == 3).copied();
            let toward = knee.unwrap_or(start);
            Some(match old_box {
                // Moved, not resized: the knee and the end come along.
                Some(b)
                    if ((rect[2] - rect[0]) - (b[2] - b[0])).abs() < CALLOUT_SLACK && ((rect[3] - rect[1]) - (b[3] - b[1])).abs() < CALLOUT_SLACK =>
                {
                    let (dx, dy) = (rect[0] - b[0], rect[1] - b[1]);
                    let shift = |p: [f64; 2]| [p[0] + dx, p[1] + dy];
                    [start].into_iter().chain(knee.map(shift)).chain([shift(end)]).collect()
                }
                // Resized, the side the line meets still under its end: nothing changes.
                Some(b) if on_side(rect, callout_side(b, toward), end) => old.to_vec(),
                // That side moved: laid out again as a new callout is, from the side facing the
                // arrow point (the box may now be on the knee's other side).
                Some(_) => {
                    let new_knee = callout_knee(rect, start);
                    let end = callout_attach(rect, new_knee);
                    [start].into_iter().chain(knee.map(|_| new_knee)).chain([end]).collect()
                }
                None => [start].into_iter().chain(knee).chain([callout_attach(rect, toward)]).collect(),
            })
        }
        (None, _) => None,
    };
    let (outer, cl) = match line.as_deref() {
        Some(line @ [lead @ .., _]) => {
            // The end is on the box, so only the arrow point and the knee need room around them.
            let pad = border_width_of(&d) / 2.0 + appearance::arrow_size(border_width_of(&d)) + 1.0;
            let lead_box = grow(bounds(lead.iter().copied()).unwrap_or_default(), pad);
            ([rect[0].min(lead_box[0]), rect[1].min(lead_box[1]), rect[2].max(lead_box[2]), rect[3].max(lead_box[3])], Some(line.concat()))
        }
        _ => (rect, None),
    };
    let (shape, width) = (BorderShape::of(&d), border_width_of(&d));
    let free_text = d.name(b"Subtype") == Some(b"FreeText");
    let style = if free_text { circle_text_style(doc, &d, shape) } else { None };
    doc.update_dict(r, |d| {
        d.set(b"Rect".to_vec(), num_array(&outer));
        match &cl {
            Some(l) => {
                d.set(b"CL".to_vec(), num_array(l));
                d.set(b"RD".to_vec(), num_array(&[rect[0] - outer[0], rect[1] - outer[1], outer[2] - rect[2], outer[3] - rect[3]]));
            }
            // An oval or a circle goes around the text box again.
            None if free_text => shape_text_box(d, rect, shape, width, style),
            None => {
                d.remove(b"RD");
            }
        }
        touch(d, meta);
    })?;
    let before = d;
    if new_text {
        if let Err(e) = draw_appearance(doc, r) {
            doc.set(r, Object::Dict(before));
            return Err(e);
        }
        Ok(())
    } else {
        redraw_or_restore(doc, r, before)
    }
}

/// The width a comment's border is drawn with ([`appearance::border_width`]: `/BS /W`, else
/// `/Border`'s third number, 1 when neither gives a usable one), so what is sized around it
/// leaves room for what is drawn.
fn border_width_of(d: &Dict) -> f64 {
    appearance::border_width(d)
}

/// Recompute `/Rect` for an `Ink` annotation when its stroke width changes from `old_w` to `w`.
/// Preserves any baseline margin beyond `old_w / 2.0` (at least `1.0` pt) without accumulating
/// padding across repeated width increases and decreases.
fn ink_rect_for_width(d: &Dict, old_w: f64, w: f64) -> Option<[f64; 4]> {
    let list = d.get(b"InkList")?.as_array()?;
    let mut strokes: Vec<Vec<[f64; 2]>> = Vec::with_capacity(list.len());
    for s in list {
        let pts: Vec<f64> = s.as_array()?.iter().map(Object::as_f64).collect::<Option<_>>()?;
        strokes.push(pts.as_chunks::<2>().0.iter().map(|p| [p[0], p[1]]).collect());
    }
    let inner = ink_bounds(&strokes)?;
    let vals: Vec<f64> = d.get(b"Rect").and_then(Object::as_array).map(|a| a.iter().filter_map(Object::as_f64).collect()).unwrap_or_default();
    let Some(old_rect) = four(&vals).map(normalize) else {
        return Some(grow(inner, w / 2.0 + 1.0));
    };
    let old_half = old_w / 2.0;
    let new_half = w / 2.0;
    let base = [
        (inner[0] - old_rect[0] - old_half).max(1.0),
        (inner[1] - old_rect[1] - old_half).max(1.0),
        (old_rect[2] - inner[2] - old_half).max(1.0),
        (old_rect[3] - inner[3] - old_half).max(1.0),
    ];
    Some([inner[0] - base[0] - new_half, inner[1] - base[1] - new_half, inner[2] + base[2] + new_half, inner[3] + base[3] + new_half])
}

/// Change a comment's colour, opacity (of the whole comment), line width and/or line endings, and
/// redraw it.
///
/// A Replace Text proposal is one look: colour and opacity are the group's (`/C` is read from
/// the primary, ISO 32000-2 §12.5.6.2), so restyling either the caret or its strikeout restyles
/// and redraws the other too, in the same edit. The strikeout takes no line width (a text markup
/// annotation has no border) and neither part has line endings. All or nothing: if one member
/// can't be restyled, none is.
pub fn set_style(doc: &mut Document, page: usize, index: usize, change: StyleChange, meta: &Meta) -> Result<(), AnnotError> {
    // Check the target and every partner before annot_ref can promote an inline target: a
    // refused restyle must not add an object or rewrite /Annots.
    let entry = annots(doc, page_ref(doc, page)?).get(index).cloned().ok_or(AnnotError::NoSuchAnnotation { page, index })?;
    let target = doc.resolve(&entry).as_dict().cloned().filter(crate::lookup::is_comment_dict).ok_or(AnnotError::NoSuchAnnotation { page, index })?;
    check_style(doc, &target, &change)?;
    let others = replace_text_partners(doc, page, &entry)?;
    for &o in &others {
        // A partner the change leaves alone is checked for its lock only, as before.
        unlocked(doc, o)?;
        let part = partner_change(doc, o, &change);
        if !part_unchanged(&part) {
            check_style(doc, &annot_dict(doc, o), &part)?;
        }
    }
    let (_, r) = annot_ref(doc, page, index)?;
    let before: Vec<(ObjRef, Dict)> = others.iter().map(|&o| (o, annot_dict(doc, o))).collect();
    let mut done: Vec<(ObjRef, Dict)> = vec![(r, annot_dict(doc, r))];
    style_one(doc, r, change.clone(), meta)?;
    for (o, d) in before {
        let part = partner_change(doc, o, &change);
        if part_unchanged(&part) {
            continue;
        }
        if let Err(e) = style_one(doc, o, part, meta) {
            // Put the members already restyled back, the target included.
            for (o, d) in done.into_iter().rev() {
                doc.set(o, Object::Dict(d));
            }
            return Err(e);
        }
        done.push((o, d));
    }
    Ok(())
}

/// The other members of the Replace Text proposal `r` belongs to, on `page`: for its caret, the
/// strikeouts grouped under it; for a strikeout, its caret and any other strikeout under it.
/// Empty for anything else.
/// `entry` is the target's `/Annots` entry; written inline, it is no other member's caret.
fn replace_text_partners(doc: &Document, page: usize, entry: &Object) -> Result<Vec<ObjRef>, AnnotError> {
    let own = entry.as_ref();
    let caret = match (replaced_by(doc, entry), own) {
        (Some(c), _) => c,
        (None, Some(r)) if annot_dict(doc, r).name(b"Subtype") == Some(b"Caret") => r,
        _ => return Ok(Vec::new()),
    };
    let list = annots(doc, page_ref(doc, page)?);
    let strikes = list.iter().filter(|e| replaced_by(doc, e) == Some(caret)).filter_map(Object::as_ref);
    // `/Annots` may list one annotation twice: restyle each once.
    let mut seen: HashSet<ObjRef> = own.into_iter().collect();
    Ok(std::iter::once(caret).chain(strikes).filter(|&o| seen.insert(o)).collect())
}

/// What a Replace Text partner `o` takes of `change`: colour and opacity, and line width for
/// its caret only.
fn partner_change(doc: &Document, o: ObjRef, change: &StyleChange) -> StyleChange {
    let caret = annot_dict(doc, o).name(b"Subtype") == Some(b"Caret");
    StyleChange { color: change.color, opacity: change.opacity, width: change.width.filter(|_| caret), endings: None }
}

fn part_unchanged(part: &StyleChange) -> bool {
    part.color.is_none() && part.opacity.is_none() && part.width.is_none()
}

/// Whether [`style_one`] would refuse `change` on the annotation `d`, without changing anything.
fn check_style(doc: &Document, d: &Dict, change: &StyleChange) -> Result<(), AnnotError> {
    if annotation_flags(doc, d) & FLAG_LOCKED != 0 {
        return Err(AnnotError::Invalid("the comment is locked".into()));
    }
    let subtype = String::from_utf8_lossy(d.name(b"Subtype").unwrap_or_default()).into_owned();
    // A stale appearance would contradict the new style.
    if !crate::draw::can_draw(doc, d) {
        return Err(AnnotError::Unsupported(subtype));
    }
    let StyleChange { color, opacity, width, endings } = change;
    if color.is_some_and(|c| !finite(&c)) || opacity.is_some_and(|o| !o.is_finite()) || width.is_some_and(|w| !w.is_finite()) {
        return Err(AnnotError::Invalid("invalid style".into()));
    }
    if let Some(ends) = endings {
        let callout = subtype == "FreeText" && d.contains(b"CL");
        let pair = matches!(subtype.as_str(), "Line" | "PolyLine");
        if (callout && ends.len() != 1) || (pair && ends.len() != 2) || (!callout && !pair) {
            return Err(AnnotError::Invalid("this comment has no line endings to change".into()));
        }
    }
    refuse_foreign_text(doc, d)
}

/// [`set_style`] on one annotation.
fn style_one(doc: &mut Document, r: ObjRef, change: StyleChange, meta: &Meta) -> Result<(), AnnotError> {
    let d = annot_dict(doc, r);
    check_style(doc, &d, &change)?;
    let StyleChange { color, opacity, width, endings } = change;
    let subtype = String::from_utf8_lossy(d.name(b"Subtype").unwrap_or_default()).into_owned();
    let free_text = subtype == "FreeText";
    // The face and size the text is drawn in, which the new colour keeps.
    let drawn = text_style::text_style(&d, text_style::dr_face(doc, &d));
    // Typewriter text has no box of its own: a border goes around its text, so the box grows
    // (or shrinks) by the change on every side and the text keeps its place and its lines.
    // So does a text box inside an oval or a circle, which goes around it again.
    let shape = if free_text { BorderShape::of(&d) } else { BorderShape::Rectangle };
    let typewriter = free_text && (d.name(b"IT") == Some(b"FreeTextTypeWriter") || shape != BorderShape::Rectangle) && !d.contains(b"CL");
    // A border style given by reference (`/BS 5 0 R`, ISO 32000-2 §7.3.10): its width and other
    // entries, which a new width keeps.
    let direct = crate::draw::with_direct_values(doc, &d);
    let (old_width, old_bs) = (border_width_of(&direct), direct.get(b"BS").and_then(Object::as_dict).cloned());
    let regrow = width.filter(|_| typewriter).and_then(|w| {
        let by = w.max(0.0) - if d.contains(b"BS") || d.contains(b"Border") { old_width } else { 0.0 };
        let rect = grow(text_box_of(&d)?, by);
        (by != 0.0 && finite(&rect) && rect[2] - rect[0] >= 1.0 && rect[3] - rect[1] >= 1.0).then_some((rect, w.max(0.0)))
    });
    let circle_style = regrow.and_then(|_| circle_text_style(doc, &direct, shape));
    let before = d;
    doc.update_dict(r, |d| {
        if let Some((rect, w)) = regrow {
            shape_text_box(d, rect, shape, w, circle_style);
        }
        if let Some(c) = color {
            if free_text {
                restyle_text(d, TextStyle { color: c, ..drawn });
            } else {
                d.set(b"C".to_vec(), rgb(c));
            }
        }
        // The whole comment: its fill and text drop opacities of their own.
        if let Some(o) = opacity {
            let o = o.clamp(0.0, 1.0);
            set_part_keys(d, appearance::PartOpacity { line: o, fill: o, text: o });
        }
        if let Some(w) = width {
            let old_w = old_width;
            let w = w.max(0.0);
            let mut bs = old_bs.unwrap_or_default();
            bs.set(b"W".to_vec(), Object::Real(w));
            d.set(b"BS".to_vec(), Object::Dict(bs));
            d.remove(b"Border");
            if d.name(b"Subtype") == Some(b"Ink")
                && let Some(rect) = ink_rect_for_width(d, old_w, w)
            {
                d.set(b"Rect".to_vec(), num_array(&rect));
            }
        }
        if let Some(ends) = endings {
            if ends.len() == 1 {
                if let Some(ending) = ends.first() {
                    d.set(b"LE".to_vec(), Object::name(ending.name()));
                }
            } else if let (Some(start), Some(end)) = (ends.first(), ends.get(1)) {
                d.set(b"LE".to_vec(), ending_pair(*start, *end));
            }
        }
        ensure_ending_room(d);
        touch(d, meta);
    })?;
    redraw_or_restore(doc, r, before)
}

/// A FreeText's `/DA`: the text colour, the border's own colour when it has one (the stroking
/// colour, `RG`), Helvetica at `size`.
pub(crate) fn free_text_da(text: Rgb, border: Option<Rgb>, size: f64) -> PdfString {
    let [r, g, b] = text.map(|x| x.clamp(0.0, 1.0));
    let stroke = border.map(|c| c.map(|x| x.clamp(0.0, 1.0))).map(|[r, g, b]| format!("{} {} {} RG ", n(r), n(g), n(b))).unwrap_or_default();
    PdfString::literal(format!("{} {} {} rg {stroke}/Helv {} Tf", n(r), n(g), n(b), n(size)).into_bytes())
}

/// Give a text box, typewriter text or callout a border colour of its own (`None`: the text's
/// again), and redraw it.
pub fn set_border_color(doc: &mut Document, page: usize, index: usize, color: Option<Rgb>, meta: &Meta) -> Result<(), AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    unlocked(doc, r)?;
    let d = annot_dict(doc, r);
    if d.name(b"Subtype") != Some(b"FreeText") {
        return Err(AnnotError::Invalid("only text boxes, typewriter text and callouts have a border colour".into()));
    }
    if color.is_some_and(|c| !finite(&c)) {
        return Err(AnnotError::Invalid("invalid colour".into()));
    }
    refuse_foreign_text(doc, &d)?;
    // The face, size and colour the text is drawn in, which the border colour keeps.
    let drawn = text_style::text_style(&d, text_style::dr_face(doc, &d));
    let before = d;
    doc.update_dict(r, |d| {
        restyle_text_bordered(d, drawn, color);
        touch(d, meta);
    })?;
    redraw_or_restore(doc, r, before)
}

/// Change the font size of a text box, typewriter text or callout (`/DA` keeps its colour; the
/// rich-text strings follow) and redraw it. The box grows to hold the wrapped text at the new
/// size and never shrinks, so a box the user drew large stays large. Sizes are 1 to 400 pt.
pub fn set_font_size(doc: &mut Document, page: usize, index: usize, size: f64, meta: &Meta) -> Result<(), AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    unlocked(doc, r)?;
    let d = annot_dict(doc, r);
    if d.name(b"Subtype") != Some(b"FreeText") {
        return Err(AnnotError::Invalid("only text boxes, typewriter text and callouts have a font size".into()));
    }
    if !size.is_finite() || !(1.0..=400.0).contains(&size) {
        return Err(AnnotError::Invalid("font size must be 1\u{2013}400 pt".into()));
    }
    refuse_foreign_text(doc, &d)?;
    let snug = is_snug(doc, &d);
    // The face and colour the text is drawn in, which the new size keeps.
    let drawn = text_style::text_style(&d, text_style::dr_face(doc, &d));
    let before = d;
    doc.update_dict(r, |d| {
        restyle_text(d, TextStyle { size, ..drawn });
        touch(d, meta);
    })?;
    let text = text_value(doc, &annot_dict(doc, r), b"Contents").unwrap_or_default();
    let fit = if snug { snug_refit(doc, r) } else { fitted_box(doc, r, &text, true) };
    let result = match fit {
        Some(fit) => apply_text_box(doc, r, fit, meta, false),
        None => redraw_or_restore(doc, r, before.clone()),
    };
    if result.is_err() {
        doc.set(r, Object::Dict(before));
    }
    result
}

/// Whether a comment has a fill: `/IC` for shapes, `/C` for FreeText (§12.5.6).
pub fn fillable(subtype: &str) -> bool {
    matches!(subtype, "Square" | "Circle" | "Polygon" | "FreeText")
}

/// Fill a shape or FreeText comment with `fill`, or remove its fill (`None`), and
/// redraw its appearance (Acrobat: Properties ▸ Fill Color).
pub fn set_fill(doc: &mut Document, page: usize, index: usize, fill: Option<Rgb>, meta: &Meta) -> Result<(), AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    unlocked(doc, r)?;
    let d = annot_dict(doc, r);
    let subtype = String::from_utf8_lossy(d.name(b"Subtype").unwrap_or_default()).into_owned();
    if !fillable(&subtype) {
        return Err(AnnotError::Invalid("only rectangles, ovals, polygons and text boxes can be filled".into()));
    }
    // Check before changing anything: a stale appearance would contradict the new fill.
    if !crate::draw::can_draw(doc, &d) {
        return Err(AnnotError::Unsupported(subtype));
    }
    if fill.is_some_and(|c| !finite(&c)) {
        return Err(AnnotError::Invalid("invalid fill colour".into()));
    }
    refuse_foreign_text(doc, &d)?;
    let before = d;
    doc.update_dict(r, |d| {
        let key: &[u8] = if subtype == "FreeText" { b"C" } else { b"IC" };
        match fill {
            Some(c) => d.set(key.to_vec(), rgb(c)),
            None => {
                d.remove(key);
            }
        }
        touch(d, meta);
    })?;
    redraw_or_restore(doc, r, before)
}

/// Draw a rectangle's, oval's, polygon's or text box's fill, or a text box's text, at an
/// opacity of its own (0–1), its line or border keeping the comment's (`/CA`), and redraw it.
/// `None` leaves that part as it is drawn now. The fill goes in `/ca` (PDF 2.0's opacity for
/// what is filled), the text in `/PCTextOpacity`, each only where it differs from the one it
/// would otherwise follow.
pub fn set_part_opacity(doc: &mut Document, page: usize, index: usize, fill: Option<f64>, text: Option<f64>, meta: &Meta) -> Result<(), AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    unlocked(doc, r)?;
    let d = annot_dict(doc, r);
    let subtype = String::from_utf8_lossy(d.name(b"Subtype").unwrap_or_default()).into_owned();
    if fill.is_some() && !fillable(&subtype) {
        return Err(AnnotError::Invalid("only rectangles, ovals, polygons and text boxes have a fill of their own".into()));
    }
    if text.is_some() && subtype != "FreeText" {
        return Err(AnnotError::Invalid("only text boxes, typewriter text and callouts have text of their own".into()));
    }
    if fill.into_iter().chain(text).any(|o| !o.is_finite()) {
        return Err(AnnotError::Invalid("invalid opacity".into()));
    }
    // Check before changing anything: a stale appearance would contradict the new opacity.
    if !crate::draw::can_draw(doc, &d) {
        return Err(AnnotError::Unsupported(subtype));
    }
    refuse_foreign_text(doc, &d)?;
    let before = d;
    doc.update_dict(r, |d| {
        let mut parts = appearance::part_opacity(d);
        if let Some(f) = fill {
            parts.fill = f.clamp(0.0, 1.0);
        }
        if let Some(t) = text {
            parts.text = t.clamp(0.0, 1.0);
        }
        set_part_keys(d, parts);
        touch(d, meta);
    })?;
    redraw_or_restore(doc, r, before)
}

/// Write a comment's parts' opacities (see [`appearance::PartOpacity`]): the line's as `/CA`, the
/// fill's as `/ca` and the text's as `/PCTextOpacity`, each only where it differs from the one
/// it would otherwise follow (the fill the line, the text the fill), so a comment drawn at one
/// opacity keeps just `/CA`.
pub(crate) fn set_part_keys(d: &mut Dict, parts: appearance::PartOpacity) {
    let appearance::PartOpacity { line, fill, text } = parts;
    let mut put = |key: &[u8], value: f64, unless: f64| {
        if value == unless {
            d.remove(key);
        } else {
            d.set(key.to_vec(), Object::Real(value));
        }
    };
    put(b"CA", line, 1.0);
    put(b"ca", fill, line);
    put(b"PCTextOpacity", text, fill);
}

/// Grow a line or polyline's rectangle so a non-`None` ending is not clipped. Idempotent.
fn ensure_ending_room(d: &mut Dict) {
    let subtype = d.name(b"Subtype").unwrap_or_default();
    if !matches!(subtype, b"Line" | b"PolyLine") {
        return;
    }
    if !line_endings_of(d).is_some_and(|ends| ends.iter().any(|e| ending_draws(*e))) {
        return;
    }
    let key: &[u8] = if subtype == b"Line" { b"L" } else { b"Vertices" };
    let Some(pts) = pair_points(d, key) else { return };
    let Some(bounds) = bounds(pts.iter().copied()) else { return };
    let w = border_width_of(d);
    let need = grow(bounds, w / 2.0 + appearance::arrow_size(w) + 1.0);
    let vals: Vec<f64> = d.get(b"Rect").and_then(|o| o.as_array()).map(|a| a.iter().filter_map(|x| x.as_f64()).collect()).unwrap_or_default();
    let Some(rect) = four(&vals) else { return };
    let union = [rect[0].min(need[0]), rect[1].min(need[1]), rect[2].max(need[2]), rect[3].max(need[3])];
    if union != rect {
        d.set(b"Rect".to_vec(), num_array(&union));
    }
}

fn four(v: &[f64]) -> Option<[f64; 4]> {
    Some([*v.first()?, *v.get(1)?, *v.get(2)?, *v.get(3)?])
}

fn pair_points(d: &Dict, key: &[u8]) -> Option<Vec<[f64; 2]>> {
    let v: Vec<f64> = d.get(key)?.as_array()?.iter().filter_map(|o| o.as_f64()).collect();
    if v.len() < 4 || !v.len().is_multiple_of(2) || v.iter().any(|x| !x.is_finite()) {
        return None;
    }
    Some(v.as_chunks::<2>().0.to_vec())
}

/// Replace Text (Acrobat's proposal): strike out `quads` and add a caret at the end of the
/// struck text holding `replacement`, grouped (ISO 32000-2 §12.5.6.2) so they list, select and
/// delete as one. Returns the caret's index, the group's comment.
///
/// The caret is the group's primary: it holds `replacement` in `/Contents` and has `/IT
/// /Replace`. The strikeout is its subordinate (`/IRT` to the caret, `/RT /Group`, `/IT
/// /StrikeOutTextEdit`) with no `/Contents`, since a reader ignores a subordinate's text.
/// Groups written before this the other way round (the strikeout primary, the text only on
/// the caret) still list their text: see `pdfcraft_render::fill_group_text`.
///
/// The two annotations need their own `/NM`: XFDF names a reply by the `/NM` of what it replies
/// to, so one id for both writes `inreplyto` equal to the strikeout's own `name`, and a reader that
/// resolves names (Acrobat, and our own importer) loses the pair. `caret_meta` is a second id
/// from the caller, so the edit stays deterministic.
pub fn add_text_replacement(doc: &mut Document, replacement: TextReplacement<'_>) -> Result<usize, AnnotError> {
    let TextReplacement { page, quads, replacement, author, strike, caret, strike_meta: meta, caret_meta } = replacement;
    let last = *quads.last().ok_or_else(|| AnnotError::Invalid("select the text to replace first".into()))?;
    let s = add_annotation(
        doc,
        &NewAnnotation {
            page,
            shape: Shape::TextMarkup { kind: Markup::StrikeOut, quads: quads.to_vec() },
            style: strike.clone(),
            contents: String::new(),
            author: author.into(),
        },
        meta,
    )?;
    let (_, sr) = annot_ref(doc, page, s)?;
    // The caret sits on the baseline at the end of the last line, its point at the text.
    let xs = [last[0], last[2], last[4], last[6]];
    let ys = [last[1], last[3], last[5], last[7]];
    let x = xs.iter().copied().fold(f64::MIN, f64::max);
    let (y0, y1) = (ys.iter().copied().fold(f64::MAX, f64::min), ys.iter().copied().fold(f64::MIN, f64::max));
    let h = ((y1 - y0) * 0.6).clamp(4.0, 24.0);
    let rect = [x - h / 2.0, y0 - h * 0.6, x + h / 2.0, y0 + h * 0.4];
    let c = add_annotation(
        doc,
        &NewAnnotation { page, shape: Shape::Caret { rect }, style: caret.clone(), contents: replacement.into(), author: author.into() },
        caret_meta,
    )?;
    let (_, cr) = annot_ref(doc, page, c)?;
    doc.update_dict(cr, |d| {
        d.set(b"IT".to_vec(), Object::name("Replace"));
        d.set(b"Subj".to_vec(), PdfString::text("Replace Text"));
    })?;
    doc.update_dict(sr, |d| {
        d.set(b"IT".to_vec(), Object::name("StrikeOutTextEdit"));
        d.set(b"IRT".to_vec(), Object::Ref(cr));
        d.set(b"RT".to_vec(), Object::name("Group"));
        d.remove(b"Contents");
    })?;
    Ok(c)
}

/// The Eraser (Draw tools): remove the parts of drawing `(page, index)` within `radius` points
/// of `path`, splitting strokes where they are cut. A drawing with nothing left is deleted.
/// Returns whether anything was erased.
pub fn erase_ink(doc: &mut Document, page: usize, index: usize, path: &[[f64; 2]], radius: f64, meta: &Meta) -> Result<bool, AnnotError> {
    let (_, r) = annot_ref(doc, page, index)?;
    unlocked(doc, r)?;
    let d = annot_dict(doc, r);
    if d.name(b"Subtype") != Some(b"Ink") {
        return Err(AnnotError::Invalid("only drawings can be erased".into()));
    }
    if path.is_empty() || !path.iter().all(|p| finite(p)) || !radius.is_finite() || radius <= 0.0 {
        return Err(AnnotError::Invalid("invalid eraser path".into()));
    }
    let strokes = ink_strokes(doc, &d)?;
    // Distance from a point to the eraser's path (segments, or a single point).
    let near = |p: [f64; 2]| -> bool {
        if path.len() == 1 {
            return (p[0] - path[0][0]).hypot(p[1] - path[0][1]) <= radius;
        }
        path.windows(2).any(|w| {
            let (a, b) = (w[0], w[1]);
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
            (p[0] - (a[0] + t * dx)).hypot(p[1] - (a[1] + t * dy)) <= radius
        })
    };
    let mut kept: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut erased = false;
    let mut samples = 0usize;
    for s in &strokes {
        // Densify so long segments are cut where the eraser crosses them.
        let mut pts: Vec<[f64; 2]> = Vec::new();
        for w in s.windows(2) {
            let n = ((w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]) / (radius / 2.0)).ceil().clamp(1.0, 2000.0) as usize;
            samples = samples.saturating_add(n);
            if samples > MAX_ERASE_SAMPLES {
                return Err(AnnotError::Invalid("the drawing is too large to erase at this eraser size".into()));
            }
            for k in 0..n {
                let t = k as f64 / n as f64;
                pts.push([w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t]);
            }
        }
        if let Some(last) = s.last() {
            // The final point is a sample too.
            samples = samples.saturating_add(1);
            if samples > MAX_ERASE_SAMPLES {
                return Err(AnnotError::Invalid("the drawing is too large to erase at this eraser size".into()));
            }
            pts.push(*last);
        }
        let mut run: Vec<[f64; 2]> = Vec::new();
        for p in pts {
            if near(p) {
                erased = true;
                if run.len() >= 2 {
                    kept.push(std::mem::take(&mut run));
                }
                run.clear();
            } else {
                run.push(p);
            }
        }
        if run.len() >= 2 {
            kept.push(run);
        }
    }
    if !erased {
        return Ok(false);
    }
    if kept.is_empty() {
        delete_annotation(doc, page, index)?;
        return Ok(true);
    }
    // The retained runs are stored as the new `/InkList`: past the cap, writing them would leave a
    // drawing that later `resize_ink` and `erase_ink` refuse to read.
    let points: usize = kept.iter().map(Vec::len).sum();
    if points > MAX_STORED_INK_POINTS {
        return Err(AnnotError::Invalid(format!("erasing would leave a drawing with more than {MAX_STORED_INK_POINTS} points")));
    }
    let width = d.get(b"BS").and_then(|b| b.as_dict()).and_then(|b| b.get(b"W")).and_then(|w| w.as_f64()).unwrap_or(1.0);
    let rect = grow(bounds(kept.iter().flatten().copied()).unwrap_or_default(), width / 2.0 + 1.0);
    doc.update_dict(r, |d| {
        d.set(b"InkList".to_vec(), Object::Array(kept.iter().map(|s| num_array(&s.concat())).collect()));
        d.set(b"Rect".to_vec(), num_array(&rect));
        touch(d, meta);
    })?;
    set_appearance(doc, r)?;
    Ok(true)
}

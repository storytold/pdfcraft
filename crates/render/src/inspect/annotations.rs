use std::borrow::Cow;

use super::core::{limited_pdf_string, pretty_date, spend};
use super::model::{
    Annot3d, Annotation, AttachmentSource, DestView, Dimension3d, Field, FieldKind, Format3d, LayerOp, Link, LinkTarget, Popup, Projection3d,
    RemoteDestination, View3d, fill_group_text, link_replies, state_or_default,
};
use super::navigation::text_string;
use super::{Dictionary, DocInfo, Entry, HashMap, HashSet, Inspector, Object, ObjectId, OnceCell};

/// References followed in a row to a 3D stream, as far as `Structure::dereference` follows them.
const MAX_REFERENCE_CHAIN: usize = 128;

/// Negative cache of failed script-stream decompressions during one structure inspection.
/// Callers must supply stream addresses that stay stable for that inspection; these are
/// opaque identities, never dereferenced here. Do not reuse the cache across documents,
/// edits or inspections, where an address may identify a different stream.
/// FIFO eviction bounds it to 4096 identities and allows an evicted failure to be retried;
/// a cache hit does not refresh its position. This bounds retained failures; streams that
/// decode are remembered in [`LinkScripts`] instead.
#[derive(Default)]
pub(super) struct RejectedJavaScript {
    identities: HashSet<*const lopdf::Stream>,
    order: std::collections::VecDeque<*const lopdf::Stream>,
}

impl RejectedJavaScript {
    pub(super) const CAPACITY: usize = 4096;

    pub(super) fn contains(&self, identity: *const lopdf::Stream) -> bool {
        self.identities.contains(&identity)
    }

    pub(super) fn insert(&mut self, identity: *const lopdf::Stream) {
        if self.identities.contains(&identity) {
            return;
        }
        if self.order.len() >= Self::CAPACITY
            && let Some(oldest) = self.order.pop_front()
        {
            self.identities.remove(&oldest);
        }
        self.identities.insert(identity);
        self.order.push_back(identity);
    }
}

/// What link JavaScript an inspection may still keep: 4 MiB of source across the document,
/// the streams that failed to decode, and the source of those that did.
pub(super) struct LinkScripts {
    remaining: usize,
    rejected: RejectedJavaScript,
    /// Each stream's source once decoded, by its address (see [`RejectedJavaScript`]): many links
    /// can share one stream, whose decoding costs its encoded length however short the source
    /// (review on #7144). Every link keeping a source still spends its length from `remaining`,
    /// so what is kept here stays within the budget, plus at most one source.
    decoded: HashMap<*const lopdf::Stream, String>,
    /// Whether the warning that the budget ran out has been given.
    limit_reported: bool,
    /// Whether the warning that the link actions' work allowance ran out has been given.
    work_limit_reported: bool,
}

impl Default for LinkScripts {
    fn default() -> Self {
        Self {
            remaining: 4 << 20,
            rejected: RejectedJavaScript::default(),
            decoded: HashMap::new(),
            limit_reported: false,
            work_limit_reported: false,
        }
    }
}

/// Most bytes of one link's script string or decompressed stream.
const MAX_LINK_SCRIPT: usize = 256 << 10;

/// At most this many `/State` entries of a set-layer-visibility action are read.
const MAX_LAYER_STATE: usize = 1024;

/// File specifications retained from a remote-Go-To action are deliberately small.
pub(super) const MAX_REMOTE_FILE_SPEC_BYTES: usize = 4096;

const MAX_REMOTE_DESTINATION_NAME_BYTES: usize = 1024;

/// Actions one link runs at most: its own and those its `/Next` entries chain.
pub(super) const MAX_LINK_ACTIONS: usize = 256;

/// Chained actions (`/Next`) all the links of one document read in all. [`MAX_LINK_ACTIONS`] caps
/// one link, but many links can share one long chain, each walking it again and keeping its own
/// copy; past this a link keeps the actions it has read so far, and no more.
pub(super) const MAX_DOCUMENT_CHAIN_ACTIONS: usize = 1 << 16;

/// Dictionaries all the hide and reset-form actions of one document visit in all to name the
/// fields they reference: each reference visits its field and every `/Parent` above it. Fields
/// one action names are capped ([`MAX_ACTION_FIELDS`]) and each walk is bounded, but a chain with
/// no `/T` text spends none of the text budget, so many links could repeat the walks at will.
/// Past this a reference names no field.
pub(super) const MAX_FIELD_REFERENCE_STEPS: usize = 1 << 20;

/// Fields one hide or reset-form action names at most.
const MAX_ACTION_FIELDS: usize = 1024;

/// Levels of `/Parent` a field reference is followed up to name its field; a deeper field is
/// unreadable rather than named by part of its name.
const MAX_FIELD_NAME_DEPTH: usize = 64;

/// Text and geometry `DocInfo::annotations` keeps, as counted by [`retained`]. Past it the rest
/// are not listed: real comments stay far below, many small ones sharing one long string do not.
pub(super) const MAX_ANNOTATION_BYTES: usize = 64 << 20;

/// Web-address text, action operands and `/QuadPoints` geometry the bookmark and link listings,
/// and name, description and embedded-file key text the attachment listing, keep together. Many
/// bookmarks, links or attachments can share one long string or array, which each would otherwise
/// copy. Past it, a bookmark or link to a web address lists as a URI action without its address
/// (or a link keeps a relative address unresolved against the document's base), a set-layer action
/// whose changes don't fit lists as one PdfCraft doesn't run, a field name that doesn't fit is
/// unreadable ([`Inspector::field_name`]), a link is active over its whole `/Rect`, an attachment
/// is listed under its generic name without a description, and an embedded file whose key does not
/// fit is not listed.
pub(super) const MAX_LINK_ATTACHMENT_TEXT_BYTES: usize = 16 << 20;

/// 3D models `DocInfo::annots_3d` lists. Real files have one per page or fewer.
pub(super) const MAX_ANNOTS_3D: usize = 1024;

/// A 3D view chosen by name is looked for among this many of the stream's views...
const MAX_VIEWS_SEARCHED: usize = 1024;
/// ...and only for a name this long or shorter. Real view names are a few words.
const MAX_VIEW_NAME_BYTES: usize = 1024;

/// Whether a `/C2W` matrix has a camera: its y and z axes not zero and not parallel.
fn has_camera_axes(c: &[f64; 12]) -> bool {
    let (y, z) = ([c[3], c[4], c[5]], [c[6], c[7], c[8]]);
    let length = |v: [f64; 3]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
    let cross = [y[1] * z[2] - y[2] * z[1], y[2] * z[0] - y[0] * z[2], y[0] * z[1] - y[1] * z[0]];
    let (ly, lz) = (length(y), length(z));
    ly > 0.0 && lz > 0.0 && length(cross) > ly * lz * 1e-9
}

/// `/NM` bytes, with a slot per entry, that the per-page annotation-name indexes for GoToE targets
/// hash in all. One `/Annots` array or one long name many pages share would otherwise be hashed
/// again for each page; past it a page is scanned for each name instead.
pub(super) const MAX_ANNOTATION_NAME_INDEX_BYTES: usize = 16 << 20;

/// A longer `/NM` is not indexed: it is scanned for. Real names are short identifiers.
const MAX_INDEXED_ANNOTATION_NAME_BYTES: usize = 1024;

/// A colour array as RGB, read as pdfcraft-annot's appearance builder reads it (`appearance::color`
/// and `drawn_color`): one entry is grey, three RGB, four CMYK; among four entries a non-number is
/// 0 but a reference is unreadable, otherwise every entry must be a number. `None` for anything
/// else, an empty array or a value out of range; each component is clamped to 0..=1.
fn drawn_color(c: &[Object]) -> Option<[f32; 3]> {
    let v: Vec<f32> = if c.len() == 4 {
        c.iter()
            .map(|o| match o {
                Object::Reference(_) => None,
                o => Some(o.as_float().unwrap_or(0.0)),
            })
            .collect::<Option<_>>()?
    } else {
        c.iter().map(|o| o.as_float().ok()).collect::<Option<_>>()?
    };
    let rgb = match v.as_slice() {
        [g] => [*g; 3],
        [r, g, b] => [*r, *g, *b],
        [c, m, y, k] => [(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)],
        _ => return None,
    };
    // pdfcraft-annot's `finite`: finite and below 1e7 in magnitude.
    rgb.iter().all(|x| x.is_finite() && x.abs() < 1e7).then(|| rgb.map(|x| x.clamp(0.0, 1.0)))
}

/// The bytes a listed annotation keeps.
pub(super) fn retained(a: &Annotation) -> usize {
    let text = [&a.author, &a.contents, &a.modified, &a.modified_pdf, &a.name, &a.in_reply_to, &a.state, &a.intent];
    text.into_iter()
        .map(|t| t.as_ref().map_or(0, String::len))
        .chain([
            a.subtype.len(),
            std::mem::size_of_val(a.quads.as_slice()),
            std::mem::size_of_val(a.points.as_slice()),
            std::mem::size_of::<Annotation>(),
        ])
        .fold(0, usize::saturating_add)
}

/// A remote Go-To or Launch target, its file and named destination spent from `budget`; `None`,
/// spending nothing, when the budget can't cover them.
fn spend_remote(target: LinkTarget, budget: &mut usize) -> Option<LinkTarget> {
    let LinkTarget::RemoteGoTo { file, destination, .. } = &target else { return Some(target) };
    let bytes = file.len().saturating_add(if let RemoteDestination::Named(name) = destination { name.len() } else { 0 });
    *budget = budget.checked_sub(bytes)?;
    Some(target)
}

impl<'a> Inspector<'a> {
    /// Lists annotation `d`, of `subtype`, in `info.annots_3d` when it is a shown 3D annotation,
    /// up to [`MAX_ANNOTS_3D`]. Hidden (2) and NoView (32) annotations are not shown (§12.5.3).
    fn list_model_3d(&self, info: &mut DocInfo, page: usize, index: usize, d: &Dictionary, subtype: &str) {
        if subtype != "3D" {
            return;
        }
        let flags = d.get(b"F").ok().and_then(|f| self.resolve(f).as_i64().ok()).unwrap_or(0);
        if flags & (2 | 32) == 0 && info.annots_3d.len() < MAX_ANNOTS_3D {
            info.annots_3d.push(self.model_3d(page, index, d));
        }
    }

    /// An annotation's `/Type`, when present, is `/Annot` (ISO 32000-2 §12.5.2, Table 166): a font
    /// or other dictionary a page lists among its annotations isn't one, and neither is one whose
    /// `/Type` isn't a name at all. A null or dangling `/Type` counts as absent (§7.3.9: a null
    /// value is the same as leaving the entry out).
    fn not_an_annotation(&self, d: &'a Dictionary) -> bool {
        d.get(b"Type")
            .map(|t| self.resolve(t))
            .is_ok_and(|t| !matches!(t, Object::Null | Object::Reference(_)) && t.as_name().ok() != Some(b"Annot".as_slice()))
    }

    /// The 3D annotation at `/Annots` position `index` on `page`, read as those listed in
    /// `DocInfo::annots_3d` are, whether or not that list shows it. `None` when the entry isn't a
    /// 3D annotation by the list's `/Type` and `/Subtype` rules.
    pub(super) fn annot_3d_at(&self, page: usize, index: usize) -> Option<Annot3d> {
        let d = self.dict(self.annotations_on(page)?.get(index)?)?;
        if self.not_an_annotation(d) || self.name(d, b"Subtype").as_deref() != Some("3D") {
            return None;
        }
        Some(self.model_3d(page, index, d))
    }

    /// The format of a 3D annotation's model: its `/3DD` stream's `/Subtype`, following one 3D
    /// reference dictionary (`/Type /3DRef`, a stream another annotation shares; §13.6.3) to the
    /// stream its `/3D` names, as `pdfcraft_annot::model_3d` does. Only a dictionary is a
    /// reference, and only a stream is a model, so both read the same stream or none.
    fn model_3d(&self, page: usize, index: usize, annot: &Dictionary) -> Annot3d {
        let rect = self.rect4(annot.get(b"Rect").unwrap_or(&Object::Null));
        // Only the stream's dictionary is read: the model's data is not copied and kept.
        let stream = annot.get(b"3DD").ok().and_then(|o| self.model_stream(o, true));
        let data = stream.as_deref();
        let format = match data.and_then(|d| self.name(d, b"Subtype")).as_deref() {
            Some("PRC") => Format3d::Prc,
            Some("U3D") => Format3d::U3d,
            _ => Format3d::Unknown,
        };
        // A null entry is an absent one (§7.3.7), and so is a reference to a missing object (§7.3.10).
        let chosen = match annot.get(b"3DV").ok().filter(|s| !matches!(self.resolve(s), Object::Null | Object::Reference(_))) {
            Some(selector) => self.select_view(selector, data, true),
            None => self.default_view(data),
        };
        Annot3d { page, index, rect, format, view: chosen.and_then(|v| self.view_3d(v)) }
    }

    /// The dictionary of the 3D stream `o` names: the stream itself, or, when `follow` and `o` is a 3D
    /// reference dictionary (`/Type /3DRef`), the stream its `/3D` names. Anything else, a dictionary
    /// that is not a stream included, is no model.
    fn model_stream(&self, o: &'a Object, follow: bool) -> Option<Cow<'a, Dictionary>> {
        let mut o = o;
        for _ in 0..MAX_REFERENCE_CHAIN {
            match o {
                Object::Reference(id) => match self.doc.stream_dict(*id) {
                    Some(dict) => return Some(dict),
                    None => o = self.doc.get_object(*id).ok()?,
                },
                Object::Stream(s) => return Some(Cow::Borrowed(&s.dict)),
                Object::Dictionary(d) if follow && self.name(d, b"Type").as_deref() == Some("3DRef") => {
                    return d.get(b"3D").ok().and_then(|t| self.model_stream(t, false));
                }
                _ => return None,
            }
        }
        None
    }

    /// The 3D stream's default view (§13.6.3): its `/DV`, else its first view.
    fn default_view<'d>(&self, data: Option<&'d Dictionary>) -> Option<&'d Dictionary>
    where
        'a: 'd,
    {
        let d = data?;
        d.get(b"DV").ok().and_then(|dv| self.select_view(dv, data, false)).or_else(|| self.views(data).first().and_then(|v| self.dict(v)))
    }

    fn views<'d>(&self, data: Option<&'d Dictionary>) -> &'d [Object]
    where
        'a: 'd,
    {
        data.and_then(|d| d.get(b"VA").ok()).and_then(|o| self.resolve(o).as_array().ok()).map_or(&[], Vec::as_slice)
    }

    /// A view given by `/3DV` or `/DV` (§13.6.2): a view dictionary, an index or name into the
    /// stream's `/VA`, or `/F`, `/L` (first, last) and, for `/3DV`, `/D` (the default).
    fn select_view<'d>(&self, selector: &'d Object, data: Option<&'d Dictionary>, may_default: bool) -> Option<&'d Dictionary>
    where
        'a: 'd,
    {
        let views = self.views(data);
        match self.resolve(selector) {
            Object::Dictionary(_) | Object::Stream(_) => self.dict(selector),
            Object::Integer(i) => usize::try_from(*i).ok().and_then(|i| views.get(i)).and_then(|v| self.dict(v)),
            Object::Name(n) => match n.as_slice() {
                b"F" => views.first().and_then(|v| self.dict(v)),
                b"L" => views.last().and_then(|v| self.dict(v)),
                b"D" if may_default => self.default_view(data),
                _ => None,
            },
            // A name matches a view's internal name `/IN`; a view without one is matched by its
            // external name `/XN`. Compared as text (PDFDocEncoding or UTF-16BE, §7.9.2.2), over
            // a bounded number of views and only for short names, so no file makes this scan
            // costly.
            Object::String(s, _) if s.len() <= MAX_VIEW_NAME_BYTES => {
                let wanted = text_string(s);
                // Only a string `/IN` counts: a null one, or one of another type, is absent
                // (§7.3.9), and the view is matched by `/XN`.
                // `Some(matches)` when `key` holds a string, `None` when it is absent.
                let matches = |d: &Dictionary, key: &[u8]| match d.get(key).map(|o| self.resolve(o)) {
                    Ok(Object::String(n, _)) => Some(n.len() <= MAX_VIEW_NAME_BYTES && text_string(n) == wanted),
                    _ => None,
                };
                let named = |d: &Dictionary| matches(d, b"IN").or_else(|| matches(d, b"XN")).unwrap_or(false);
                views.iter().take(MAX_VIEWS_SEARCHED).filter_map(|v| self.dict(v)).find(|d| named(d))
            }
            _ => None,
        }
    }

    /// A 3D view dictionary (§13.6.4) with a camera given by `/C2W`; `None` for views positioned
    /// another way (a U3D path) or without a usable matrix.
    fn view_3d(&self, view: &Dictionary) -> Option<View3d> {
        let num = |o: &Object| match self.resolve(o) {
            Object::Integer(i) => Some(*i as f64),
            Object::Real(r) => Some(f64::from(*r)),
            _ => None,
        };
        if self.name(view, b"MS").is_some_and(|ms| ms != "M") {
            return None;
        }
        let c2w = self.resolve(view.get(b"C2W").ok()?).as_array().ok()?;
        let mut camera_to_world = [0.0; 12];
        for (out, o) in camera_to_world.iter_mut().zip(c2w) {
            *out = num(o)?;
        }
        if c2w.len() != 12 || camera_to_world.iter().any(|v| !v.is_finite()) || !has_camera_axes(&camera_to_world) {
            return None;
        }
        let center_of_orbit = view.get(b"CO").ok().and_then(num).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0);
        let dimension = |d: Option<&Object>, default: Dimension3d| match d.map(|o| self.resolve(o)) {
            Some(Object::Name(n)) => match n.as_slice() {
                b"W" => Dimension3d::Width,
                b"H" => Dimension3d::Height,
                b"Max" => Dimension3d::Max,
                b"Min" => Dimension3d::Min,
                _ => default,
            },
            _ => default,
        };
        let p = view.get(b"P").ok().and_then(|o| self.dict(o));
        let projection = match p {
            Some(p) if self.name(p, b"Subtype").as_deref() == Some("O") => Projection3d::Orthographic {
                scale: p.get(b"OS").ok().and_then(num).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(1.0),
                // The spec's default, `/Absolute`, is not supported: it and a missing `/OB` are
                // read as `/W` (see `Projection3d::Orthographic`).
                scaled: dimension(p.get(b"OB").ok(), Dimension3d::Width),
            },
            Some(p) => Projection3d::Perspective {
                fov: p.get(b"FOV").ok().and_then(num).filter(|v| *v > 0.0 && *v < 180.0).unwrap_or(90.0),
                scaled: dimension(p.get(b"PS").ok(), Dimension3d::Width),
            },
            None => Projection3d::Perspective { fov: 90.0, scaled: Dimension3d::Width },
        };
        let background = view
            .get(b"BG")
            .ok()
            .and_then(|o| self.dict(o))
            .and_then(|bg| bg.get(b"C").ok())
            .and_then(|c| self.resolve(c).as_array().ok())
            .filter(|c| c.len() == 3)
            .and_then(|c| Some([num(&c[0])? as f32, num(&c[1])? as f32, num(&c[2])? as f32]));
        Some(View3d { camera_to_world, center_of_orbit, projection, background })
    }

    /// Whether an annotation is a Fill & Sign mark. Keep in step with
    /// `pdfcraft_annot::is_fill_sign`, which the engine's comment list uses.
    fn is_fill_sign(&self, d: &Dictionary, subtype: &str) -> bool {
        let yes = |key: &[u8]| matches!(d.get(key).map(|o| self.resolve(o)), Ok(Object::Boolean(true)));
        if yes(b"PCFillSign") {
            return true;
        }
        match subtype {
            "FreeText" => self.name(d, b"IT").as_deref() == Some("FreeTextTypeWriter"),
            "Stamp" => match self.name(d, b"Name").as_deref() {
                Some("PCCheck" | "PCCross" | "PCDot" | "PCLine" | "PCTypedSignature") => true,
                Some("PCCustomSignature" | "PCCustomInitials") => yes(b"PCPictureImage"),
                _ => false,
            },
            "Ink" => self.text(d, b"Subj").as_deref() == Some("Signature"),
            _ => false,
        }
    }

    // ── annotations ─────────────────────────────────────────────────────────────────────────

    /// `text_budget` is what is left of [`MAX_LINK_ATTACHMENT_TEXT_BYTES`].
    pub(super) fn annotations(&self, info: &mut DocInfo, text_budget: &mut usize) {
        // Indirect `/QuadPoints` arrays whose quadrilaterals did not fit what was left of the budget:
        // the budget only shrinks, so they are not read again (review on #4474).
        let mut unfit_quads: HashSet<ObjectId> = HashSet::new();
        let mut pages: Vec<(ObjectId, usize)> = self.page_index.iter().map(|(&id, &page)| (id, page)).collect();
        pages.sort_unstable_by_key(|&(_, page)| page);
        // An annotation, or a whole `/Annots` array, that several entries or pages list is on the
        // first of them (§12.5.2 allows one page per annotation). Both are told apart by the object
        // a reference resolves to, since an indirect object may itself hold a reference. Where each
        // annotation is listed is collected before any is read, so a reply's `/IRT` finds its
        // parent by reference even when the parent comes later.
        let mut seen_arrays = HashSet::new();
        let mut slots: HashMap<ObjectId, (usize, usize)> = HashMap::new();
        let mut entries = Vec::new();
        for (id, page) in pages {
            let Ok(page_dict) = self.doc.get_dictionary(id) else { continue };
            if let Ok(annots) = page_dict.get(b"Annots")
                && let Some(r) = self.resolved_id(annots)
                && !seen_arrays.insert(r)
            {
                continue;
            }
            let Ok(Object::Array(annots)) = page_dict.get(b"Annots").map(|o| self.resolve(o)) else { continue };
            for (index, a) in annots.iter().enumerate() {
                if let Some(r) = self.resolved_id(a) {
                    let Entry::Vacant(slot) = slots.entry(r) else { continue };
                    slot.insert((page, index));
                }
                entries.push((page, index, a));
            }
        }
        let mut kept = 0usize;
        // Once the comment budget is spent, comments are no longer built, but links and attachments
        // are still listed.
        let mut comments_full = false;
        // Link JavaScript has its own source budget, apart from link text (#2081).
        let mut scripts = LinkScripts::default();
        for (page, index, a) in entries {
            let Some(d) = self.dict(a) else { continue };
            if self.not_an_annotation(d) {
                continue;
            }
            let Some(subtype) = self.name(d, b"Subtype") else { continue };
            if subtype == "FileAttachment"
                && let Ok(fs) = d.get(b"FS")
            {
                let fallback = |budget: &mut usize| self.budgeted_text(d, b"Contents", budget);
                info.attachments.push(self.attachment(fs, AttachmentSource::Annotation { page, index }, text_budget, fallback));
            }
            if subtype == "Link" {
                self.collect_link(info, (page, index), d, text_budget, &mut unfit_quads, &mut scripts);
                continue;
            }
            // A 3D annotation is listed as a model, then skipped as a non-comment below.
            self.list_model_3d(info, page, index, d, &subtype);
            // Not comments: form widgets, pop-ups and non-markup annotations such as the
            // Screen annotation that drives a LaTeX `animate` player (keep in step with
            // `pdfcraft_annot::is_comment_subtype`).
            if matches!(subtype.as_str(), "Widget" | "Popup" | "Screen" | "Movie" | "RichMedia" | "3D" | "PrinterMark" | "TrapNet" | "Watermark") {
                continue;
            }
            if comments_full {
                continue;
            }
            // Text that trims to nothing is not kept, so `retained` never sees it: charge what is
            // read, so many comments sharing one huge blank string stop being decoded over and over.
            let raw: usize = [&b"T"[..], b"Contents", b"M", b"NM", b"State", b"DA"]
                .iter()
                .filter_map(|k| match d.get(k).map(|o| self.resolve(o)) {
                    Ok(Object::String(b, _) | Object::Name(b)) => Some(b.len()),
                    _ => None,
                })
                .fold(0, usize::saturating_add);
            // (charged once: below, by the larger of these raw bytes and what the annotation keeps)
            if kept.saturating_add(raw) > MAX_ANNOTATION_BYTES {
                comments_full = true;
                continue;
            }
            let rect = self.rect4(d.get(b"Rect").unwrap_or(&Object::Null));
            let c = match d.get(b"C").map(|o| self.resolve(o)) {
                Ok(Object::Array(c)) => Some(c),
                _ => None,
            };
            // Three numbers, some given by reference, with a non-number read as 0.
            let rgb = c.filter(|c| c.len() == 3).map(|c| {
                let f = |i: usize| c.get(i).map_or(0.0, |o| self.resolve(o).as_float().unwrap_or(0.0));
                [f(0), f(1), f(2)]
            });
            // Other comments list the stroke colour as pdfcraft-annot draws it and lists it
            // (`summaries`): grey, CMYK, a non-number among four entries read as 0.
            let mut color = if subtype == "FreeText" { rgb } else { c.and_then(|c| drawn_color(c)).or(rgb) };
            // A text box's /C is its background; its text colour is in /DA.
            if subtype == "FreeText"
                && let Some(da) = self.text(d, b"DA")
            {
                let t: Vec<&str> = da.split_whitespace().collect();
                if let Some(i) = t.iter().position(|x| *x == "rg")
                    && i >= 3
                {
                    let f = |k: usize| t[k].parse::<f32>().unwrap_or(0.0);
                    color = Some([f(i - 3), f(i - 2), f(i - 1)]);
                }
            }
            // Only usable quads, by the rule redaction apply reads them with (keep in step with
            // `pdfcraft_annot::summaries`): a malformed one is not drawn as zeros.
            let quads = match d.get(b"QuadPoints").map(|o| self.resolve(o)) {
                Ok(Object::Array(q)) => {
                    let entries = q.iter().map(|o| self.resolve(o).as_float().ok().map(f64::from));
                    pdfcraft_geom::quad_points::usable_quads(entries).into_iter().map(|quad| quad.map(|v| v as f32)).collect()
                }
                _ => Vec::new(),
            };
            let in_reply_to = d.get(b"IRT").ok().and_then(|o| self.dict(o)).and_then(|p| self.text(p, b"NM"));
            let parent = d.get(b"IRT").ok().and_then(|o| self.resolved_id(o)).and_then(|r| slots.get(&r).copied());
            let fill_sign = self.is_fill_sign(d, &subtype);
            // Keep in step with `pdfcraft_annot::summaries`.
            let key: &[u8] = if subtype == "Line" { b"L" } else { b"Vertices" };
            let points = match d.get(key).map(|o| self.resolve(o)) {
                Ok(Object::Array(v)) if matches!(subtype.as_str(), "Line" | "PolyLine" | "Polygon") => {
                    let v: Vec<f32> = v.iter().map(|o| o.as_float().unwrap_or(0.0)).collect();
                    let pts: Vec<[f32; 2]> = v.as_chunks::<2>().0.to_vec();
                    if subtype == "Line" && pts.len() != 2 { Vec::new() } else { pts }
                }
                _ => Vec::new(),
            };
            // A callout: its arrow point and knee, and its text box (keep in step with
            // `pdfcraft_annot::summaries`).
            let (points, text_box) = match self.callout(d, rect) {
                Some((lead, text_box)) if subtype == "FreeText" => (lead, Some(text_box)),
                _ => (points, None),
            };
            // Only the comment's own pop-up: a pop-up annotation whose /Parent, if any, is a
            // reference to this comment (keep in step with `pdfcraft_annot::summaries`).
            let own = self.resolved_id(a);
            let is_own = |p: &&Dictionary| {
                self.name(p, b"Subtype").as_deref() == Some("Popup")
                    && p.get(b"Parent")
                        .map_or(true, |parent| parent.as_reference().is_ok() && self.resolved_id(parent).is_some_and(|id| Some(id) == own))
            };
            // A pop-up without a `/Rect` of four numbers finite as `f32` is none, as
            // `pdfcraft_annot::summaries` reads it: both lists of the comments agree. Its corners
            // may come in any order.
            let popup = d.get(b"Popup").ok().and_then(|o| self.dict(o)).filter(is_own).and_then(|p| {
                let rect = self.resolve(p.get(b"Rect").ok()?).as_array().ok()?;
                let nums: Vec<f32> = rect.iter().filter_map(|v| self.resolve(v).as_float().ok()).collect();
                let [x0, y0, x1, y1] = nums[..] else { return None };
                if !nums.iter().all(|v| v.is_finite()) {
                    return None;
                }
                Some(Popup {
                    rect: [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)],
                    open: p.get(b"Open").ok().and_then(|o| self.resolve(o).as_bool().ok()).unwrap_or(false),
                })
            });
            let modified_pdf = self.text(d, b"M");
            let annotation = Annotation {
                page,
                subtype,
                author: self.text(d, b"T"),
                // Acrobat ends lines with CR, which the interface would draw as nothing (keep
                // in step with `pdfcraft_annot::summaries`).
                contents: self.text(d, b"Contents").map(|s| s.replace("\r\n", "\n").replace('\r', "\n")),
                modified: modified_pdf.as_deref().map(pretty_date),
                modified_pdf,
                name: self.text(d, b"NM"),
                in_reply_to,
                parent,
                grouped: self.name(d, b"RT").as_deref() == Some("Group"),
                rect,
                color,
                index,
                state: state_or_default(self.text(d, b"State"), self.text(d, b"StateModel").as_deref()),
                quads,
                locked: d.get(b"F").ok().and_then(|f| self.resolve(f).as_i64().ok()).unwrap_or(0) & 128 != 0,
                intent: self.name(d, b"IT"),
                fill_sign,
                no_rotate: d.get(b"F").is_ok_and(|f| draw_flags(self.resolve(f)) & 16 != 0),
                points,
                text_box,
                popup,
            };
            kept = kept.saturating_add(retained(&annotation).max(raw));
            if kept > MAX_ANNOTATION_BYTES {
                comments_full = true;
                continue;
            }
            info.annotations.push(annotation);
        }
        info.annotations.sort_by(|a, b| a.page.cmp(&b.page).then(b.rect[3].total_cmp(&a.rect[3])));
        link_replies(&mut info.annotations);
        fill_group_text(&mut info.annotations);
    }

    /// A callout's arrow point and knee (`/CL`, four or six numbers, without the end that meets
    /// the text box) and its text box (`/Rect`, here `rect`, inset by `/RD`); ISO 32000-2
    /// Table 177. `None` when either is missing or unusable.
    fn callout(&self, d: &Dictionary, rect: [f32; 4]) -> Option<(Vec<[f32; 2]>, [f32; 4])> {
        let nums = |key: &[u8]| -> Option<Vec<f32>> {
            match self.resolve(d.get(key).ok()?) {
                Object::Array(v) => v.iter().map(|o| self.resolve(o).as_float().ok()).collect(),
                _ => None,
            }
        };
        let cl = nums(b"CL").filter(|l| matches!(l.len(), 4 | 6) && l.iter().all(|x| x.is_finite()))?;
        let rd = nums(b"RD").filter(|v| v.len() == 4 && v.iter().all(|x| x.is_finite() && *x >= 0.0))?;
        let tb = [rect[0] + rd[0], rect[1] + rd[1], rect[2] - rd[2], rect[3] - rd[3]];
        if tb[2] - tb[0] < 1.0 || tb[3] - tb[1] < 1.0 {
            return None;
        }
        let (_, lead) = cl.as_chunks::<2>().0.split_last()?;
        Some((lead.to_vec(), tb))
    }

    /// The link annotation `d`, at position `index` of page `page`'s `/Annots`: where its `/Dest`
    /// goes, else what its action `/A` does ([`Self::action_target`]) and the actions its `/Next`
    /// chains after it ([`Self::next_actions`]). `None` when it has no rectangle, or a
    /// destination or actions that lead nowhere. `base` is the catalog's `/URI /Base`, which a
    /// relative URI action is resolved against. `unfit_quads` holds the indirect `/QuadPoints`
    /// arrays already found too large for the budget. A JavaScript action's source is kept as
    /// data, never run here, within `scripts` ([`Self::link_script`]).
    #[allow(clippy::too_many_arguments)]
    fn link(
        &self,
        page: usize,
        index: usize,
        d: &Dictionary,
        base: Option<&str>,
        text_budget: &mut usize,
        unfit_quads: &mut HashSet<ObjectId>,
        scripts: &mut LinkScripts,
    ) -> Option<Link> {
        let rect = self.rect4(d.get(b"Rect").ok()?);
        let (target, next) = if let Ok(dest) = d.get(b"Dest") {
            let (to, view) = self.dest(dest, 0)?;
            (LinkTarget::Page(to, view), Vec::new())
        } else {
            let action = d.get(b"A").ok()?;
            let a = self.dict(action)?;
            // Not an action (no `/S`): no link. An action whose operands are unusable does nothing
            // itself, but the actions chained after it still run ("shall be performed after", §12.6.2,
            // Table 196): the first of those is then the link's own.
            let target = if self.name(a, b"S")?.as_str() == "JavaScript" {
                Some(self.link_script(a, scripts).map_or_else(|| LinkTarget::Other("JavaScript".into()), LinkTarget::JavaScript))
            } else {
                self.action_target(a, text_budget)
            };
            let next = self.next_actions(action, a, text_budget);
            // Every URI action of the chain is resolved against the base, not only the first.
            let mut next: Vec<LinkTarget> = next.into_iter().map(|t| with_uri_base(t, base, text_budget)).collect();
            let target = match target {
                Some(target) => with_uri_base(target, base, text_budget),
                None if next.is_empty() => return None,
                None => next.remove(0),
            };
            (target, next)
        };
        // Not read at all once no quadrilateral would fit what is left of the budget, or when this
        // shared array already did not fit: many links can share one long array, and reading it
        // again for each would cost its length every time (review on #4474).
        let shared = d.get(b"QuadPoints").ok().and_then(|o| o.as_reference().ok());
        let readable = *text_budget >= std::mem::size_of::<[f32; 8]>() && shared.is_none_or(|id| !unfit_quads.contains(&id));
        let quads = match d.get(b"QuadPoints").map(|o| self.resolve(o)) {
            // Read no further than one value past the cap: a longer array isn't used.
            Ok(Object::Array(q)) if readable && q.len() <= crate::MAX_LINK_QUADS.saturating_mul(8) => {
                #[cfg(test)]
                QUAD_ARRAYS_READ.with(|n| n.set(n.get() + 1));
                let values: Vec<Option<f32>> = q.iter().map(|o| self.resolve(o).as_float().ok()).collect();
                let quads = crate::link_quads(&values, rect);
                // Many links can share one long array, which each would otherwise copy. Past the
                // budget a link is active over its whole `/Rect`.
                let bytes = std::mem::size_of_val(quads.as_slice());
                if bytes <= *text_budget {
                    *text_budget = text_budget.saturating_sub(bytes);
                    quads
                } else {
                    if let Some(id) = shared {
                        unfit_quads.insert(id);
                    }
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
        Some(Link { page, index, rect, quads, target, next })
    }

    /// Lists the link annotation `d`, and notes the JavaScript it runs. JavaScript is read from the
    /// action, not the listed link: once the text budget is spent the action's name is not kept.
    /// Warns once when the link scripts' budget has run out (#2081).
    fn collect_link(
        &self,
        info: &mut DocInfo,
        at: (usize, usize),
        d: &Dictionary,
        text_budget: &mut usize,
        unfit_quads: &mut HashSet<ObjectId>,
        scripts: &mut LinkScripts,
    ) {
        info.has_javascript |= self.runs_javascript(d);
        let link = self.link(at.0, at.1, d, info.uri_base.as_deref(), text_budget, unfit_quads, scripts);
        // Never silent: a link past the work allowance lost chained actions or field names.
        if self.link_work_limit_hit.get() && !scripts.work_limit_reported {
            info.warnings.push(
                "Link actions reached the document inspection limit; some links' chained actions, or the fields their hide and reset-form actions name, are unavailable."
                    .into(),
            );
            scripts.work_limit_reported = true;
        }
        let Some(link) = link else { return };
        let refused = matches!(&link.target, LinkTarget::Other(s) if s == "JavaScript");
        if refused && scripts.remaining == 0 && !scripts.limit_reported {
            info.warnings
                .push("Link JavaScript sources reached the 4 MiB document inspection limit; remaining JavaScript actions are unavailable.".into());
            scripts.limit_reported = true;
        }
        info.links.push(link);
    }

    /// Whether the link's own action is a JavaScript action.
    fn runs_javascript(&self, d: &Dictionary) -> bool {
        d.get(b"A").ok().and_then(|a| self.dict(a)).is_some_and(|a| self.name(a, b"S").as_deref() == Some("JavaScript"))
    }

    /// The source of a link's JavaScript action (`/JS`, a string or a stream), as data. A
    /// string or decompressed stream over 256 KiB, a stream that fails to decode, or source
    /// past what is left of the document's 4 MiB is `None` (the link stays
    /// `Other("JavaScript")`); a stream is decoded once, its source or failure remembered for
    /// links sharing it. An action's `/Next` chain is not followed.
    fn link_script(&self, a: &Dictionary, scripts: &mut LinkScripts) -> Option<String> {
        if scripts.remaining == 0 {
            return None;
        }
        let source = match self.resolve(a.get(b"JS").ok()?) {
            Object::String(bytes, _) if bytes.len() <= MAX_LINK_SCRIPT => pdfcraft_cos::PdfString::literal(bytes.clone()).to_text(),
            Object::Stream(stream) => {
                // The structure's objects stay put for the whole inspection, so the resolved
                // stream's address identifies it, aliases included.
                let identity = std::ptr::from_ref(stream);
                if scripts.rejected.contains(identity) {
                    return None;
                }
                if let Some(source) = scripts.decoded.get(&identity) {
                    source.clone()
                } else {
                    #[cfg(test)]
                    JS_DECODE_COUNT.with(|n| n.set(n.get() + 1));
                    // An empty `/Filter []` is no filter: the stream is the source.
                    match stream.get_plain_content_with_limit(MAX_LINK_SCRIPT) {
                        Ok(bytes) => {
                            let source = pdfcraft_cos::PdfString::literal(bytes).to_text();
                            scripts.decoded.insert(identity, source.clone());
                            source
                        }
                        Err(_) => {
                            scripts.rejected.insert(identity);
                            return None;
                        }
                    }
                }
            }
            _ => return None,
        };
        let Some(remaining) = scripts.remaining.checked_sub(source.len()) else {
            scripts.remaining = 0;
            return None;
        };
        scripts.remaining = remaining;
        Some(source)
    }

    /// What one action dictionary does when a link or a bookmark runs it; `None` when it has no
    /// type, or when a Go-To's destination or a URI action's address is unusable. Only a go-to's
    /// `/D` is a place in this document; a remote go-to's names a page or destination of another
    /// file (ISO 32000-2 §12.6.4.3). What it keeps from the file (an address, a remote file and
    /// destination, an embedded file's key and destination, a named action's name, field names, a
    /// set-layer action's changes, an unknown type) is spent from `text_budget`, as each link
    /// sharing one action keeps it again: past the budget a URI, Go-To-remote, Go-To-embedded,
    /// Launch or set-layer action lists as one PdfCraft doesn't run, a named action's name or an
    /// unknown type is kept empty, and a field name is unreadable ([`Self::field_name`]).
    pub(super) fn action_target(&self, a: &Dictionary, text_budget: &mut usize) -> Option<LinkTarget> {
        Some(match self.name(a, b"S").as_deref()? {
            "GoTo" => {
                let (page, view) = self.dest(a.get(b"D").ok()?, 0)?;
                LinkTarget::Page(page, view)
            }
            "URI" => {
                let uri = a.get(b"URI").ok().and_then(|u| self.resolve(u).as_str().ok())?;
                match spend(uri, text_budget, |b| String::from_utf8_lossy(b).into_owned()) {
                    Some(uri) => LinkTarget::Uri(uri),
                    None => LinkTarget::Other("URI".into()),
                }
            }
            "SetOCGState" => self.layer_state(a, text_budget),
            "GoToR" => self.remote_go_to(a).and_then(|t| spend_remote(t, text_budget)).unwrap_or_else(|| LinkTarget::Other("GoToR".into())),
            "Launch" => self.launch_pdf(a).and_then(|t| spend_remote(t, text_budget)).unwrap_or_else(|| LinkTarget::Other("Launch".into())),
            "GoToE" => self.embedded_go_to(a, text_budget).unwrap_or_else(|| LinkTarget::Other("GoToE".into())),
            "Named" => LinkTarget::Named(match a.get(b"N").map(|n| self.resolve(n)) {
                Ok(Object::Name(n)) if n.len() <= MAX_REMOTE_DESTINATION_NAME_BYTES => {
                    spend(n, text_budget, |b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default()
                }
                _ => String::new(),
            }),
            "Hide" => self.hide(a, text_budget),
            "ResetForm" => self.reset_form(a, text_budget),
            // Kept whatever the budget: it marks the document as one with scripts.
            "JavaScript" => LinkTarget::Other("JavaScript".into()),
            other => LinkTarget::Other(spend(other.as_bytes(), text_budget, |b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default()),
        })
    }

    /// The actions `/Next` chains after `first` (whose own object is `first_ref`), depth first:
    /// each action, then its own `/Next`, before the action after it (§12.6.2, Table 196 Note 1).
    /// An action object is run once however often it is chained, so a cycle ends, and at most
    /// [`MAX_LINK_ACTIONS`] run in all. An entry that isn't an action (no `/S`) is skipped and its
    /// own chain with it; an action whose operands are unusable is skipped, but its chain still
    /// runs. Each action spends what it keeps from `text_budget` ([`Self::action_target`]), so
    /// links sharing one long chain keep no more than [`MAX_LINK_ATTACHMENT_TEXT_BYTES`] of it in all.
    /// The actions all links read are bounded by [`MAX_DOCUMENT_CHAIN_ACTIONS`] too, which the
    /// budget does not bound (an action with no name keeps none of it): once it is spent, a chain ends
    /// where it is.
    fn next_actions(&self, first_ref: &'a Object, first: &'a Dictionary, text_budget: &mut usize) -> Vec<LinkTarget> {
        let mut seen: HashSet<ObjectId> = self.resolved_id(first_ref).into_iter().collect();
        let mut out = Vec::new();
        // The entries still to run, the next one last.
        let mut todo: Vec<&'a Object> = Vec::new();
        let push_next = |d: &'a Dictionary, todo: &mut Vec<&'a Object>, left: usize| {
            let Ok(next) = d.get(b"Next") else { return };
            match self.resolve(next) {
                Object::Array(items) => todo.extend(items.iter().take(left).rev()),
                _ => todo.push(next),
            }
            // Only the top `left` entries can still be reached: each step takes one.
            if let Some(extra) = todo.len().checked_sub(left)
                && extra > 0
            {
                todo.drain(..extra);
            }
        };
        let mut steps = 1usize;
        push_next(first, &mut todo, MAX_LINK_ACTIONS - steps);
        while let Some(o) = todo.pop() {
            if steps >= MAX_LINK_ACTIONS {
                break;
            }
            // Every link sharing a chain walks it again: the document's allowance bounds all of
            // them together, entries that name no action included.
            let Some(left) = self.chain_budget.get().checked_sub(1) else {
                self.link_work_limit_hit.set(true);
                break;
            };
            self.chain_budget.set(left);
            steps += 1;
            if let Some(id) = self.resolved_id(o)
                && !seen.insert(id)
            {
                continue;
            }
            let Some(d) = self.dict(o) else { continue };
            if self.name(d, b"S").is_none() {
                continue;
            }
            out.extend(self.action_target(d, text_budget));
            push_next(d, &mut todo, MAX_LINK_ACTIONS.saturating_sub(steps));
        }
        out
    }

    /// A text-string operand, spent from `text_budget`; `None` past it or when not a string.
    fn budgeted_string(&self, o: &Object, text_budget: &mut usize) -> Option<String> {
        let Object::String(bytes, _) = self.resolve(o) else { return None };
        spend(bytes, text_budget, text_string).filter(|s| !s.is_empty())
    }

    /// The fully qualified name of the field `id` (a field or one of its widgets) belongs to,
    /// from the partial names (`/T`) up its `/Parent` chain (§12.7.4.2). `None` for an
    /// annotation that belongs to no field: one that isn't a widget (a markup annotation's `/T` is
    /// its author), or that has no name. A name that can't be built whole is no name, not a
    /// shorter one: a part that doesn't fit what is left of `text_budget`, a chain past
    /// [`MAX_FIELD_NAME_DEPTH`] levels or one that loops, and a walk past what is left of
    /// [`MAX_FIELD_REFERENCE_STEPS`] all make it `None`, as the shorter name would match another
    /// field, or a whole group, by prefix.
    fn qualified_field_name(&self, id: ObjectId, text_budget: &mut usize) -> Option<String> {
        let mut parts = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            if seen.len() > MAX_FIELD_NAME_DEPTH || !seen.insert(c) {
                return None;
            }
            let Some(left) = self.field_walk_budget.get().checked_sub(1) else {
                self.link_work_limit_hit.set(true);
                return None;
            };
            self.field_walk_budget.set(left);
            let Ok(d) = self.doc.get_dictionary(c) else { break };
            // A field has no `/Subtype`; its widget has `/Widget`.
            if self.name(d, b"Subtype").is_some_and(|s| s != "Widget") {
                return None;
            }
            if let Ok(t) = d.get(b"T")
                && let Object::String(bytes, _) = self.resolve(t)
            {
                let part = spend(bytes, text_budget, text_string)?;
                if !part.is_empty() {
                    parts.push(part);
                }
            }
            cur = d.get(b"Parent").ok().and_then(|p| self.resolved_id(p));
        }
        parts.reverse();
        // The dots that join the parts are kept too.
        *text_budget = text_budget.checked_sub(parts.len().saturating_sub(1))?;
        (!parts.is_empty()).then(|| parts.join("."))
    }

    /// The field name an entry of a hide or reset-form action gives, as push buttons read one
    /// (`pdfcraft_forms`): a reference to a field or widget by its fully qualified name, else a
    /// string, direct or the one a reference points at, as written. The name's place in the
    /// action's list is spent from `text_budget` as its text is, or many short names would keep far
    /// more than the budget; a name that doesn't fit is `None`.
    fn field_name(&self, o: &Object, text_budget: &mut usize) -> Option<String> {
        let name = self.resolved_id(o).and_then(|id| self.qualified_field_name(id, text_budget)).or_else(|| self.budgeted_string(o, text_budget))?;
        *text_budget = text_budget.checked_sub(std::mem::size_of::<String>())?;
        Some(name)
    }

    /// A hide action (§12.6.4.11). An annotation reference that belongs to no form field is not
    /// run (only fields can be hidden yet); when nothing is left, the action reads as one
    /// PdfCraft doesn't run. So does a `/T` array longer than [`MAX_ACTION_FIELDS`], rather than
    /// hiding only its first fields.
    fn hide(&self, a: &Dictionary, text_budget: &mut usize) -> LinkTarget {
        let mut fields = Vec::new();
        if let Ok(t) = a.get(b"T") {
            match self.resolve(t) {
                Object::Array(items) if items.len() <= MAX_ACTION_FIELDS => {
                    fields.extend(items.iter().filter_map(|o| self.field_name(o, text_budget)))
                }
                // Past the cap the action is not run, as an oversized reset-form one isn't:
                // hiding only the first fields would leave the rest showing.
                Object::Array(_) => return LinkTarget::Other("Hide".into()),
                _ => fields.extend(self.field_name(t, text_budget)),
            }
        }
        if fields.is_empty() {
            return LinkTarget::Other("Hide".into());
        }
        // Keep no room beyond the names paid for.
        fields.shrink_to_fit();
        let hide = !matches!(a.get(b"H").map(|h| self.resolve(h)), Ok(Object::Boolean(false)));
        LinkTarget::Hide { fields, hide }
    }

    /// A reset-form action (§12.7.6.3), read as a push button's is (`pdfcraft_forms`): a field
    /// reference names the field by its fully qualified name, as [`Self::hide`] reads one. An
    /// entry that names no field, or one past [`MAX_ACTION_FIELDS`], leaves the action unrun
    /// rather than resetting fields it didn't name: with the Include flag, dropping it could
    /// leave an empty list, which resets them all. So does a `/Fields` that is present but not an
    /// array (Table 241 makes it one); only a missing or null one means the whole form. An empty
    /// array with the Include flag names no field to reset, so it is unrun too, rather than read as
    /// the whole form.
    fn reset_form(&self, a: &Dictionary, text_budget: &mut usize) -> LinkTarget {
        let (mut fields, listed) = match a.get(b"Fields").map(|f| self.resolve(f)) {
            Ok(Object::Array(items)) if items.len() <= MAX_ACTION_FIELDS => {
                let read: Option<Vec<String>> = items.iter().map(|o| self.field_name(o, text_budget)).collect();
                match read {
                    Some(fields) => (fields, true),
                    None => return LinkTarget::Other("ResetForm".into()),
                }
            }
            Err(_) | Ok(Object::Null) => (Vec::new(), false),
            Ok(_) => return LinkTarget::Other("ResetForm".into()),
        };
        let flags = a.get(b"Flags").ok().and_then(|f| self.resolve(f).as_i64().ok()).unwrap_or(0);
        let exclude = flags & 1 != 0;
        if listed && fields.is_empty() && !exclude {
            return LinkTarget::Other("ResetForm".into());
        }
        fields.shrink_to_fit();
        LinkTarget::ResetForm { fields, exclude }
    }

    pub(super) fn remote_go_to(&self, action: &Dictionary) -> Option<LinkTarget> {
        let file = self.action_file(action)?;
        let destination = self.remote_destination(action)?;
        Some(LinkTarget::RemoteGoTo { launch: false, file, destination, new_window: self.new_window(action) })
    }

    /// The `/D` of a remote or embedded Go-To: a destination in another document, so an
    /// explicit one names its page by number (§12.3.2.2). No `/D` is that document's default
    /// view; an unusable one is `None`.
    fn remote_destination(&self, action: &Dictionary) -> Option<RemoteDestination> {
        Some(match action.get(b"D") {
            Err(_) => RemoteDestination::Default,
            Ok(o) => match self.resolve(o) {
                Object::Array(items) => {
                    let page = items.first().and_then(|o| self.resolve(o).as_i64().ok()).and_then(|n| usize::try_from(n).ok())?;
                    let kind = items.get(1).map(|o| self.resolve(o)).and_then(|o| o.as_name().ok());
                    let operands: [Option<f32>; 4] = std::array::from_fn(|i| items.get(i + 2).and_then(|o| self.resolve(o).as_float().ok()));
                    RemoteDestination::Page { page, view: DestView::from_operands(kind, &operands) }
                }
                Object::Name(name) if name.len() <= MAX_REMOTE_DESTINATION_NAME_BYTES => {
                    let name = String::from_utf8_lossy(name).into_owned();
                    if name.is_empty() || name.len() > MAX_REMOTE_DESTINATION_NAME_BYTES {
                        return None;
                    }
                    RemoteDestination::Named(name)
                }
                Object::String(bytes, _) if bytes.len() <= MAX_REMOTE_DESTINATION_NAME_BYTES => {
                    let name = text_string(bytes);
                    if name.is_empty() || name.len() > MAX_REMOTE_DESTINATION_NAME_BYTES {
                        return None;
                    }
                    RemoteDestination::Named(name)
                }
                _ => return None,
            },
        })
    }

    /// An embedded Go-To action (§12.6.4.4). Only a child of this document is opened: a target
    /// dictionary with `/R /C` and no further `/T`, naming the file by its `/N` key in the
    /// EmbeddedFiles name tree, or, for a file attachment annotation, by `/P` (a page number, or
    /// a named destination giving it) and `/A` (the annotation's index in `/Annots`, or its
    /// `/NM`) (Table 205). The parent (`/R /P`), a nested path, or a target under another root
    /// document (`/F`) is `None`: not followed.
    fn embedded_go_to(&self, action: &Dictionary, text_budget: &mut usize) -> Option<LinkTarget> {
        if action.has(b"F") {
            return None;
        }
        let t = self.dict(action.get(b"T").ok()?)?;
        if self.name(t, b"R").as_deref() != Some("C") || t.has(b"T") {
            return None;
        }
        let source = match t.get(b"N") {
            Ok(n) => {
                let Object::String(bytes, _) = self.resolve(n) else { return None };
                // Converted as the EmbeddedFiles keys `DocInfo::attachments` lists are.
                AttachmentSource::Document { key: spend(bytes, text_budget, text_string)? }
            }
            Err(_) => {
                let page = match self.resolve(t.get(b"P").ok()?) {
                    Object::Integer(p) => usize::try_from(*p).ok()?,
                    named @ Object::String(..) => self.dest(named, 0)?.0,
                    _ => return None,
                };
                let index = match self.resolve(t.get(b"A").ok()?) {
                    Object::Integer(i) => usize::try_from(*i).ok()?,
                    Object::String(nm, _) => self.annotation_named(page, nm)?,
                    _ => return None,
                };
                AttachmentSource::Annotation { page, index }
            }
        };
        let destination = self.remote_destination(action)?;
        if let RemoteDestination::Named(name) = &destination {
            *text_budget = text_budget.checked_sub(name.len())?;
        }
        Some(LinkTarget::EmbeddedGoTo { source, destination, new_window: self.new_window(action) })
    }

    /// The position in page `page`'s `/Annots` of the first annotation whose `/NM` is `nm`.
    fn annotation_named(&self, page: usize, nm: &[u8]) -> Option<usize> {
        let pages = self.annotation_names.get_or_init(|| self.page_ids.iter().map(|_| OnceCell::new()).collect());
        let names = pages.get(page)?.get_or_init(|| self.annotation_names_on(page));
        match names {
            // A name longer than an indexed one is not in the index: scanned for.
            Some(names) if nm.len() <= MAX_INDEXED_ANNOTATION_NAME_BYTES => names.get(nm).copied(),
            _ => self.annotations_on(page)?.iter().position(|a| self.annotation_name(a) == Some(nm)),
        }
    }

    /// Each `/NM` on page `page` up to [`MAX_INDEXED_ANNOTATION_NAME_BYTES`] long, with the
    /// position in its `/Annots` of the first annotation that has it, spent from
    /// `annotation_name_budget`. `None` once the budget does not cover the page.
    fn annotation_names_on(&self, page: usize) -> super::core::AnnotationNames {
        let mut names = HashMap::new();
        let Some(annots) = self.annotations_on(page) else { return Some(names) };
        let mut budget = self.annotation_name_budget.get();
        for (i, a) in annots.iter().enumerate() {
            let Some(nm) = self.annotation_name(a).filter(|nm| nm.len() <= MAX_INDEXED_ANNOTATION_NAME_BYTES) else { continue };
            // A repeated name keeps its first position and adds no entry, so it costs nothing.
            if names.contains_key(nm) {
                continue;
            }
            // Each entry costs its name and its slot, so many short names are bounded too.
            let Some(left) = budget.checked_sub(nm.len().saturating_add(std::mem::size_of::<(Vec<u8>, usize)>())) else {
                // What the page used so far is spent; nothing of it is kept.
                self.annotation_name_budget.set(budget);
                return None;
            };
            budget = left;
            names.insert(nm.to_vec(), i);
        }
        self.annotation_name_budget.set(budget);
        Some(names)
    }

    /// A rectangle (`/Rect`, §7.9.5), normalized so `[0] <= [2]` and `[1] <= [3]`; the array and
    /// each of its numbers may be indirect. Anything else, or a value that isn't a number, is 0.
    fn rect4(&self, o: &'a Object) -> [f32; 4] {
        match self.resolve(o) {
            Object::Array(a) if a.len() == 4 => {
                let v: Vec<f32> = a.iter().map(|x| self.resolve(x).as_float().unwrap_or(0.0)).collect();
                [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])]
            }
            _ => [0.0; 4],
        }
    }

    /// Page `page`'s `/Annots`.
    fn annotations_on(&self, page: usize) -> Option<&'a [Object]> {
        let page = self.doc.get_dictionary(*self.page_ids.get(page)?).ok()?;
        match self.resolve(page.get(b"Annots").ok()?) {
            Object::Array(annots) => Some(annots),
            _ => None,
        }
    }

    /// An annotation's `/NM` string bytes.
    fn annotation_name(&self, a: &'a Object) -> Option<&'a [u8]> {
        match self.resolve(self.dict(a)?.get(b"NM").ok()?) {
            Object::String(nm, _) => Some(nm),
            _ => None,
        }
    }

    /// The non-empty local file an action's `/F` names (a string or a file specification), shared
    /// by GoToR and Launch. A URL file system (`/FS /URL`) names no local file.
    pub(super) fn action_file(&self, action: &Dictionary) -> Option<String> {
        if self.name(action, b"FS").as_deref() == Some("URL") {
            return None;
        }
        let file = match self.resolve(action.get(b"F").ok()?) {
            Object::String(bytes, _) => limited_pdf_string(bytes, MAX_REMOTE_FILE_SPEC_BYTES)?,
            Object::Dictionary(spec) => {
                if self.name(spec, b"FS").as_deref() == Some("URL") {
                    return None;
                }
                spec.get(b"UF")
                    .ok()
                    .and_then(|o| self.pdf_text(o, MAX_REMOTE_FILE_SPEC_BYTES))
                    .or_else(|| spec.get(b"F").ok().and_then(|o| self.pdf_text(o, MAX_REMOTE_FILE_SPEC_BYTES)))?
            }
            _ => return None,
        };
        (!file.is_empty()).then_some(file)
    }

    fn new_window(&self, action: &Dictionary) -> Option<bool> {
        match action.get(b"NewWindow").map(|o| self.resolve(o)) {
            Ok(Object::Boolean(value)) => Some(*value),
            _ => None,
        }
    }

    /// A Launch action (ISO 32000-2 §12.6.4.6, Table 207) whose `/F` names a `.pdf` file, read as
    /// the remote Go-To to that file's first page that it amounts to (#4168). Launching anything
    /// else, or with the deprecated `/Win` launch parameters (an application, an operation, its
    /// arguments), is not followed: a document must not start programs. `\` separators, which
    /// Windows writers put in such paths, are read as `/` (§7.11.2.1 separates components with
    /// `/`) when the path has no `/` of its own. Launch has no `/D`, so one present (written
    /// for GoToR, or junk) is ignored rather than checked as a destination.
    fn launch_pdf(&self, action: &Dictionary) -> Option<LinkTarget> {
        if action.has(b"Win") {
            return None;
        }
        let file = self.action_file(action)?;
        let new_window = self.new_window(action);
        let file = if file.contains('/') { file } else { file.replace('\\', "/") };
        let pdf = file.rsplit('/').next().is_some_and(|name| name.len() > 4 && name.to_ascii_lowercase().ends_with(".pdf"));
        pdf.then_some(LinkTarget::RemoteGoTo { launch: true, file, destination: RemoteDestination::Default, new_window })
    }

    fn pdf_text(&self, o: &Object, max_bytes: usize) -> Option<String> {
        match self.resolve(o) {
            Object::String(bytes, _) => limited_pdf_string(bytes, max_bytes),
            _ => None,
        }
    }

    /// A set-OCG-state action: `/State` is `ON`, `OFF` or `Toggle`, each followed by the groups
    /// it applies to; `/PreserveRB` is true unless it is `false`. The list of changes is spent
    /// from `text_budget`, as each link sharing the action keeps it again. One that doesn't fit
    /// leaves the action unrun, spending nothing, rather than running part of it.
    fn layer_state(&self, a: &Dictionary, text_budget: &mut usize) -> LinkTarget {
        let state = match a.get(b"State").map(|o| self.resolve(o)) {
            Ok(Object::Array(items)) => items.as_slice(),
            _ => &[],
        };
        let changes = || {
            let mut op = None;
            state.iter().take(MAX_LAYER_STATE).filter_map(move |item| match item {
                Object::Name(n) => {
                    op = match n.as_slice() {
                        b"ON" => Some(LayerOp::On),
                        b"OFF" => Some(LayerOp::Off),
                        b"Toggle" => Some(LayerOp::Toggle),
                        _ => None,
                    };
                    None
                }
                Object::Reference(id) => op.map(|op| (op, *id)),
                _ => None,
            })
        };
        // Counted first, so a list that doesn't fit is never built.
        let count = changes().count();
        let bytes = count.saturating_mul(std::mem::size_of::<(LayerOp, ObjectId)>());
        let Some(left) = text_budget.checked_sub(bytes) else {
            return LinkTarget::Other("SetOCGState".into());
        };
        *text_budget = left;
        let mut list = Vec::with_capacity(count);
        list.extend(changes());
        let preserve_rb = !matches!(a.get(b"PreserveRB").map(|o| self.resolve(o)), Ok(Object::Boolean(false)));
        LinkTarget::SetLayers { changes: list, preserve_rb }
    }

    // ── form fields ─────────────────────────────────────────────────────────────────────────

    /// Whether `o` or one of its descendants under `/Kids` carries an action (`/A` or `/AA`). It
    /// walks the same tree `field` does, bounded the same way: a field left out of the listing for
    /// want of text allowance can still have its action on a widget several levels down.
    pub(super) fn has_action(&self, o: &Object, depth: u32) -> bool {
        self.has_action_seen(o, depth, &mut HashMap::new())
    }

    /// The walk behind [`Self::has_action`]. Each indirect descendant is read again only from a
    /// shallower depth than before (the depth limit may have cut its subtree): a field tree whose
    /// `/Kids` repeat the same objects would otherwise be walked exponentially, and this reads each
    /// object at most once per depth.
    fn has_action_seen(&self, o: &Object, depth: u32, seen: &mut HashMap<ObjectId, u32>) -> bool {
        if depth > 32 {
            return false;
        }
        if let Object::Reference(id) = o {
            if seen.get(id).is_some_and(|&first| first <= depth) {
                return false;
            }
            seen.insert(*id, depth);
        }
        let Some(d) = self.dict(o) else { return false };
        if self.carries_action(d) {
            return true;
        }
        let kids = match d.get(b"Kids").map(|k| self.resolve(k)) {
            Ok(Object::Array(k)) => k,
            _ => return false,
        };
        kids.iter().any(|k| self.has_action_seen(k, depth + 1, seen))
    }

    /// Whether `/A` or `/AA` here holds an action. An editor can leave an empty dictionary (or
    /// array) behind, and that is no action: a document with none must not report JavaScript. An
    /// `/A` is an action when it carries `/S`; an `/AA` is one when an event maps to such an action.
    fn carries_action(&self, d: &Dictionary) -> bool {
        let action = |o: &Object| matches!(self.resolve(o), Object::Dictionary(a) if a.get(b"S").is_ok());
        [&b"A"[..], &b"AA"[..]].iter().any(|k| match d.get(k) {
            Ok(o) => match self.resolve(o) {
                Object::Dictionary(x) => x.get(b"S").is_ok() || x.iter().any(|(_, v)| action(v)),
                Object::Array(a) => a.iter().any(action),
                _ => false,
            },
            Err(_) => false,
        })
    }

    pub(super) fn field(
        &self,
        o: &'a Object,
        parent: (Option<&str>, Option<String>, Option<i64>),
        out: &mut Vec<Field>,
        walk: &mut FieldWalk,
        depth: u32,
    ) {
        if depth > 32 {
            walk.incomplete = true;
            return;
        }
        if let Object::Reference(id) = o
            && !walk.seen.insert(*id)
        {
            return;
        }
        let Some(d) = self.dict(o) else { return };
        let (parent_name, parent_ft, parent_ff) = parent;
        // Non-terminal: has kids that are fields (they carry /T). Widgets-only kids are terminal.
        let mut kids: Vec<&Object> = match d.get(b"Kids").map(|k| self.resolve(k)) {
            Ok(Object::Array(k)) => k.iter().collect(),
            _ => Vec::new(),
        };
        // A missing full name suppresses this subtree's rows, not its logical field count.
        let full = parent_name.and_then(|parent| {
            let partial = self.field_text_within(d, b"T").ok()?;
            let separator = usize::from(!parent.is_empty() && partial.is_some());
            if !self.field_charge(parent.len() + separator + partial.as_ref().map_or(0, String::len)) {
                return None;
            }
            Some(match partial {
                Some(t) if parent.is_empty() => t,
                Some(t) => format!("{parent}.{t}"),
                None => parent.to_owned(),
            })
        });
        if parent_name.is_some() && full.is_none() && !self.field_actions.get() && self.has_action(o, 0) {
            self.field_actions.set(true);
        }
        // Kept when the name is suppressed too: a kid with no `/Parent` is listed under what this
        // field passes down.
        let ft = self.name(d, b"FT").or(parent_ft);
        let ff = d.get(b"Ff").ok().and_then(|x| x.as_i64().ok()).or(parent_ff);
        let (field_kids, widget_kids): (Vec<_>, Vec<_>) = kids.iter().copied().partition(|k| self.dict(k).is_some_and(|kd| kd.get(b"T").is_ok()));
        let field_kids: Vec<_> = field_kids.iter().filter(|k| !self.not_a_child(walk, o, k)).collect();
        if !field_kids.is_empty() {
            let here = match o {
                Object::Reference(id) => Some(*id),
                _ => None,
            };
            walk.path.extend(here);
            for k in field_kids {
                // A fully qualified name is built up the field's own `/Parent` chain (ISO 32000-2
                // §12.7.4.2): a kid that doesn't name this field as its `/Parent` is named from its
                // own chain, as the form reader names it.
                let parent = match self.dict(k).map(|kd| kd.get(b"Parent")) {
                    Some(Ok(Object::Reference(p))) => Some(*p),
                    _ => None,
                };
                if parent == here {
                    self.field(k, (full.as_deref(), ft.clone(), ff), out, walk, depth + 1);
                } else {
                    let own = match parent {
                        Some(p) => self.qualified_name(p),
                        None => Some(String::new()),
                    };
                    // The type and flags are inherited up the same chain; a kid with no `/Parent`
                    // keeps what the field listing it passes down.
                    let (own_ft, own_ff) = parent.map_or((ft.clone(), ff), |p| self.inherited_type_and_flags(p));
                    self.field(k, (own.as_deref(), own_ft, own_ff), out, walk, depth + 1);
                }
            }
            if here.is_some() {
                walk.path.pop();
            }
            // "A field's children in the hierarchy may also include widget annotations" (ISO
            // 32000-2 §12.7.4): widget annotations listed beside named kids are still this
            // field's widgets, listed as a field of this name, as the form reader reads them.
            kids.retain(|k| {
                self.dict(k).is_some_and(|kd| {
                    kd.get(b"T").is_err() && kd.get(b"Subtype").ok().and_then(|s| self.resolve(s).as_name().ok()) == Some(b"Widget")
                })
            });
            if kids.is_empty() {
                return;
            }
        }
        walk.count += 1;
        let Some(full) = full else { return };
        let flags = ff.unwrap_or(0);
        let kind = match ft.as_deref() {
            Some("Tx") => FieldKind::Text,
            Some("Btn") if flags & (1 << 16) != 0 => FieldKind::PushButton,
            Some("Btn") if flags & (1 << 15) != 0 => FieldKind::Radio,
            Some("Btn") => FieldKind::CheckBox,
            Some("Ch") if flags & (1 << 17) != 0 => FieldKind::Combo,
            Some("Ch") => FieldKind::List,
            Some("Sig") => FieldKind::Signature,
            _ => FieldKind::Unknown,
        };
        let value = match d.get(b"V").map(|v| self.resolve(v)) {
            Ok(Object::Name(n)) => self.field_spend(n, |n| String::from_utf8_lossy(n).into_owned()),
            Ok(Object::String(bytes, _)) => self.field_spend(bytes, text_string),
            Ok(Object::Array(a)) => {
                let mut shown = Vec::new();
                let mut dropped = false;
                for x in a {
                    let text = match self.resolve(x) {
                        Object::String(bytes, _) => self.field_spend(bytes, text_string),
                        // A name entry (`/V [/Opt1 (b)]`) is a selection too, as the forms reader
                        // takes it; leaving it out reported a partial selection as complete.
                        Object::Name(n) => self.field_spend(n, |n| String::from_utf8_lossy(n).into_owned()),
                        _ => continue,
                    };
                    // The ", " between selections is charged to the allowance like the text.
                    match text {
                        Some(text) if shown.is_empty() || self.field_charge(2) => shown.push(text),
                        _ => dropped = true,
                    }
                }
                // A selected value the allowance could not hold shows as an omission rather than
                // as part of a complete selection (its few bytes are charged, fit or not).
                let mut value = shown.join(", ");
                if dropped {
                    self.field_charge(5);
                    if !value.is_empty() {
                        value.push_str(", ");
                    }
                    value.push('…');
                }
                Some(value)
            }
            Ok(Object::Dictionary(_)) if kind == FieldKind::Signature => Some("signed".into()),
            _ => None,
        };
        // The widget is this dict (merged field/widget) or its first kid. A merged dict that also
        // lists widget kids has them as its widgets (ISO 32000-2 §12.7.4), as the form reader has
        // it. With no widget among its kids, it is the first page widget naming this field as its
        // `/Parent`: a child names its parent (ISO 32000-2 §12.7.4.1, Table 226), as MuPDF and
        // PDFium read it.
        let merged = d.get(b"Rect").is_ok();
        let named = if merged || !widget_kids.is_empty() { None } else { self.widget_naming(o) };
        let widget_kid = widget_kids.iter().filter_map(|k| self.dict(k)).find(|kd| self.name(kd, b"Subtype").as_deref() == Some("Widget"));
        let widget = match widget_kid {
            Some(w) => Some(w),
            None if merged => Some(d),
            None => widget_kids.first().and_then(|k| self.dict(k)).or_else(|| named.and_then(|id| self.doc.get_dictionary(id).ok())),
        };
        let page = widget
            .and_then(|w| w.get(b"P").ok())
            .and_then(|p| self.page_of(p))
            .or_else(|| self.find_widget_page(o, &kids))
            .or_else(|| named.and_then(|id| self.annotation_pages.get_or_init(|| self.annotation_pages()).get(&id).copied()));
        let has_actions = self.carries_action(d)
            || widget.is_some_and(|w| self.carries_action(w))
            || kids.iter().any(|k| self.dict(k).is_some_and(|w| self.carries_action(w)));
        let rect = widget.and_then(|w| w.get(b"Rect").ok()).map(|r| self.rect4(r));
        out.push(Field { name: full, kind, value, page, tooltip: self.field_text(d, b"TU"), has_actions, rect });
    }

    /// Whether `k`, listed in the `/Kids` of field `o`, is not a child of `o` after all: `o` itself
    /// or a field `o` descends from (a loop), or a root field (one `/Fields` lists) that doesn't
    /// name `o` as its `/Parent`. Root fields have no ancestors (ISO 32000-2 §12.7.3, Table 224),
    /// and a child names its parent (§12.7.4.1, Table 226).
    fn not_a_child(&self, walk: &FieldWalk, o: &Object, k: &Object) -> bool {
        let Object::Reference(k) = k else { return false };
        let parent = self.dict(&Object::Reference(*k)).and_then(|d| match d.get(b"Parent") {
            Ok(Object::Reference(p)) => Some(*p),
            _ => None,
        });
        let o = if let Object::Reference(o) = o { Some(*o) } else { None };
        o == Some(*k) || walk.path.contains(k) || (walk.roots.contains(k) && (o.is_none() || parent != o))
    }

    /// The first page widget that names field `o` as its `/Parent` and is not a field of its own
    /// (no `/T`), in page-annotation order.
    fn widget_naming(&self, o: &Object) -> Option<ObjectId> {
        let Object::Reference(id) = o else { return None };
        self.parent_widgets.get_or_init(|| self.parent_widgets()).get(id).copied()
    }

    /// The first page widget (no `/T`) naming each field as its `/Parent`, in page-annotation order.
    fn parent_widgets(&self) -> HashMap<ObjectId, ObjectId> {
        let mut first = HashMap::new();
        for &pid in &self.page_ids {
            let Some(annots) = self.doc.get_dictionary(pid).ok().and_then(|d| d.get(b"Annots").ok()) else { continue };
            let Ok(annots) = self.resolve(annots).as_array() else { continue };
            for a in annots {
                let Object::Reference(id) = a else { continue };
                let Ok(w) = self.doc.get_dictionary(*id) else { continue };
                if self.name(w, b"Subtype").as_deref() != Some("Widget") || w.get(b"T").is_ok() {
                    continue;
                }
                if let Ok(Object::Reference(parent)) = w.get(b"Parent") {
                    first.entry(*parent).or_insert(*id);
                }
            }
        }
        first
    }

    /// The first page whose `/Annots` lists the field or one of its kids.
    fn find_widget_page(&self, field: &Object, kids: &[&Object]) -> Option<usize> {
        let pages = self.annotation_pages.get_or_init(|| self.annotation_pages());
        std::iter::once(field)
            .chain(kids.iter().copied())
            .filter_map(|o| if let Object::Reference(id) = o { pages.get(id).copied() } else { None })
            .min()
    }

    /// Each annotation listed in a page's `/Annots`, with the first page that lists it.
    fn annotation_pages(&self) -> HashMap<ObjectId, usize> {
        let mut pages = HashMap::new();
        for (idx, &pid) in self.page_ids.iter().enumerate() {
            let Some(annots) = self.doc.get_dictionary(pid).ok().and_then(|d| d.get(b"Annots").ok()) else { continue };
            let Ok(annots) = self.resolve(annots).as_array() else { continue };
            for a in annots {
                if let Object::Reference(id) = a {
                    pages.entry(*id).or_insert(idx);
                }
            }
        }
        pages
    }

    /// The `/FT` and `/Ff` a kid inherits from field `id`: the nearest value up its `/Parent` chain.
    /// A `/Parent` loop ends the walk.
    fn inherited_type_and_flags(&self, id: ObjectId) -> (Option<String>, Option<i64>) {
        let (mut ft, mut ff) = (None, None);
        let mut visited = HashSet::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            if visited.len() > 64 || !visited.insert(c) || (ft.is_some() && ff.is_some()) {
                break;
            }
            let o = Object::Reference(c);
            let Some(d) = self.dict(&o) else { break };
            ft = ft.or_else(|| self.name(d, b"FT"));
            ff = ff.or_else(|| d.get(b"Ff").ok().and_then(|x| x.as_i64().ok()));
            cur = match d.get(b"Parent") {
                Ok(Object::Reference(p)) => Some(*p),
                _ => None,
            };
        }
        (ft, ff)
    }

    /// The fully qualified name of the field `id`: the partial names (`/T`) up its `/Parent`
    /// chain, joined with periods; empty when none has one or the chain reaches an object that
    /// isn't a dictionary, as the form reader has it. A `/Parent` loop ends the walk.
    fn qualified_name(&self, id: ObjectId) -> Option<String> {
        let mut left = self.field_text.get();
        let mut parts = Vec::new();
        let mut visited = HashSet::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            if visited.len() > 64 || !visited.insert(c) {
                break;
            }
            let o = Object::Reference(c);
            let Some(d) = self.dict(&o) else { return Some(String::new()) };
            if let Some(part) = self.budgeted_text_within(d, b"T", &mut left).ok()? {
                if !parts.is_empty() {
                    left = left.checked_sub(1)?;
                }
                parts.push(part);
            }
            cur = match d.get(b"Parent") {
                Ok(Object::Reference(p)) => Some(*p),
                _ => None,
            };
        }
        parts.reverse();
        Some(parts.join("."))
    }

    /// The topmost field above widget `id` (itself without a `/Parent` that is a field), or `None` when it or an
    /// ancestor is already reachable from the `/Fields` tree, or a `/Parent` loop hides the top.
    pub(super) fn unlisted_field(&self, id: ObjectId, seen: &HashSet<ObjectId>) -> Option<ObjectId> {
        let mut top = id;
        let mut visited = HashSet::from([id]);
        loop {
            let o = Object::Reference(top);
            let d = self.dict(&o)?;
            // A `/Parent` naming an object the file doesn't hold, or no dictionary, reads as
            // `null`, the same as no parent (ISO 32000-2 §7.3.9).
            let parent = match d.get(b"Parent") {
                Ok(Object::Reference(p)) if self.dict(&Object::Reference(*p)).is_some() => Some(*p),
                _ => None,
            };
            let Some(p) = parent else {
                return if seen.contains(&top) { None } else { Some(top) };
            };
            if !visited.insert(p) || visited.len() > 64 {
                return None;
            }
            if seen.contains(&p) {
                return None;
            }
            top = p;
        }
    }
}

/// What one reading of the form's fields keeps: the fields read, the root fields `/Fields` lists,
/// and the fields whose `/Kids` are being read, outermost first.
#[derive(Default)]
pub(super) struct FieldWalk {
    pub(super) count: usize,
    pub(super) incomplete: bool,
    pub(super) seen: HashSet<ObjectId>,
    pub(super) roots: HashSet<ObjectId>,
    path: Vec<ObjectId>,
}

/// An annotation's `/F` as the renderer reads it: a real is truncated, and a value that isn't a
/// `u32` counts as no flags.
fn draw_flags(o: &Object) -> u32 {
    let f = match o {
        Object::Integer(i) => *i,
        Object::Real(r) => *r as i64,
        _ => 0,
    };
    u32::try_from(f).unwrap_or(0)
}

/// `target` with a URI action's address resolved against the catalog's `/URI /Base`. The raw
/// address is spent from `text_budget` already; what the base adds is spent too, or the link
/// keeps the raw address.
fn with_uri_base(target: LinkTarget, base: Option<&str>, text_budget: &mut usize) -> LinkTarget {
    match target {
        LinkTarget::Uri(uri) => match crate::resolve_uri(base, &uri) {
            Some(resolved) if resolved.len().saturating_sub(uri.len()) <= *text_budget => {
                *text_budget = text_budget.saturating_sub(resolved.len().saturating_sub(uri.len()));
                LinkTarget::Uri(resolved)
            }
            _ => LinkTarget::Uri(uri),
        },
        other => other,
    }
}

#[cfg(test)]
thread_local! {
    /// `/QuadPoints` arrays whose values were read.
    pub(super) static QUAD_ARRAYS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! { static JS_DECODE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
mod remediation_probes {
    use super::*;
    use crate::inspect::{Arc, inspect};
    use lopdf::{Document, dictionary};
    #[test]
    fn remediation_rejected_stream_cache_has_a_fixed_bound() {
        let streams: Vec<_> = (0..8192).map(|_| lopdf::Stream::new(dictionary! {}, vec![])).collect();
        let mut cache = RejectedJavaScript::default();
        for stream in &streams {
            cache.insert(std::ptr::from_ref(stream));
            assert!(cache.identities.len() <= 4096);
            assert!(cache.order.len() <= 4096);
        }
        assert!(!cache.contains(std::ptr::from_ref(streams.first().unwrap())));
        assert!(cache.contains(std::ptr::from_ref(streams.last().unwrap())));
    }
    fn shared_bad_stream(n: usize, repeated_annotation: bool) -> Vec<u8> {
        let mut d = Document::with_version("1.7");
        let pages = d.new_object_id();
        let mut stream = lopdf::Stream::new(dictionary! {}, vec![b'x'; 300 << 10]);
        stream.compress().unwrap();
        let stream_id = d.add_object(stream);
        let action = d.add_object(dictionary! {"S"=>"JavaScript","JS"=>stream_id});
        let mut annots = Vec::new();
        let mut first = None;
        for _ in 0..n {
            let annotation_action = if n == 33 {
                let alias = d.add_object(Object::Reference(stream_id));
                d.add_object(dictionary! {"S"=>"JavaScript","JS"=>alias})
            } else {
                action
            };
            let id = if let Some(id) = first.filter(|_| repeated_annotation) {
                id
            } else {
                let id = d.add_object(
                    dictionary! {"Type"=>"Annot","Subtype"=>"Link","Rect"=>vec![0.into(),0.into(),50.into(),50.into()],"A"=>annotation_action},
                );
                first = Some(id);
                id
            };
            annots.push(Object::Reference(id));
        }
        let good=d.add_object(dictionary!{"Subtype"=>"Link","Rect"=>vec![0.into(),0.into(),50.into(),50.into()],"A"=>dictionary!{"S"=>"JavaScript","JS"=>Object::string_literal("console.println('valid');")}});
        annots.push(good.into());
        let page = d.add_object(dictionary! {"Type"=>"Page","Parent"=>pages,"Annots"=>annots});
        d.objects.insert(
            pages,
            dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1,"MediaBox"=>vec![0.into(),0.into(),200.into(),200.into()]}.into(),
        );
        let root = d.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
        d.trailer.set("Root", root);
        let mut bytes = Vec::new();
        d.save_to(&mut bytes).unwrap();
        bytes
    }
    #[test]
    fn remediation_rejected_stream_decode_is_cached_and_preserves_budget() {
        for (n, repeated) in [(1, false), (33, false), (256, false), (1024, false), (1024, true)] {
            let bytes = shared_bad_stream(n, repeated);
            let len = bytes.len();

            let mut times = Vec::new();
            let mut calls = 0;
            for _ in 0..3 {
                JS_DECODE_COUNT.with(|n| n.set(0));
                let now = std::time::Instant::now();
                let info = inspect(Arc::new(bytes.clone()), None).unwrap();
                times.push(now.elapsed().as_micros());
                calls = JS_DECODE_COUNT.with(|n| n.get());
                assert_eq!(calls, 1);
                assert_eq!(info.links.len(), if repeated { 2 } else { n + 1 });
                assert!(matches!(&info.links.last().unwrap().target,LinkTarget::JavaScript(s) if s=="console.println('valid');"));
                assert!(!info.warnings.iter().any(|w| w.contains("4 MiB")));
            }
            println!("REJECT n={n} repeated_annotation={repeated} bytes={len} decode_calls={calls} micros={times:?}");
        }
    }

    /// Links sharing a stream that decodes decode it once, even when its source is empty and
    /// spends none of the budget; a stream whose `/Filter` is an empty array is its own source
    /// (review on #7144).
    #[test]
    fn a_shared_script_stream_is_decoded_once() {
        let mut d = Document::with_version("1.7");
        let pages = d.new_object_id();
        // Whitespace decodes to nothing, at the cost of reading all of it.
        let blank = d.add_object(lopdf::Stream::new(dictionary! {"Filter"=>"ASCIIHexDecode"}, [vec![b' '; 64 << 10], b">".to_vec()].concat()));
        let raw = d.add_object(lopdf::Stream::new(dictionary! {"Filter"=>Vec::<Object>::new()}, b"app.alert(1);".to_vec()));
        let rect = || vec![0.into(), 0.into(), 50.into(), 50.into()];
        let annots: Vec<Object> = std::iter::repeat_n(blank, 100)
            .chain([raw])
            .map(|js| {
                d.add_object(dictionary! {"Type"=>"Annot","Subtype"=>"Link","Rect"=>rect(),"A"=>dictionary! {"S"=>"JavaScript","JS"=>js}}).into()
            })
            .collect();
        let page = d.add_object(dictionary! {"Type"=>"Page","Parent"=>pages,"Annots"=>annots});
        d.objects.insert(pages, dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1,"MediaBox"=>rect()}.into());
        let root = d.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
        d.trailer.set("Root", root);
        let mut bytes = Vec::new();
        d.save_to(&mut bytes).unwrap();
        JS_DECODE_COUNT.with(|n| n.set(0));
        let info = inspect(Arc::new(bytes), None).unwrap();
        assert_eq!(JS_DECODE_COUNT.with(std::cell::Cell::get), 2, "one decode per stream");
        assert_eq!(info.links.len(), 101);
        assert!(info.links[..100].iter().all(|l| matches!(&l.target, LinkTarget::JavaScript(s) if s.is_empty())));
        assert!(matches!(&info.links[100].target, LinkTarget::JavaScript(s) if s == "app.alert(1);"), "{:?}", info.links[100].target);
    }
}

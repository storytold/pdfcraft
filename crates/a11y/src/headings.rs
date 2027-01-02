//! The document's headings (H, H1–H6 after the role map) with the text they mark: what New
//! Bookmarks from Structure turns into bookmarks.

use std::collections::{HashMap, HashSet};

use pdfcraft_content::Matrix;
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use pdfcraft_fonts::pdf::Metrics;
use pdfcraft_model::Page;

use crate::alt::{page_content, standard, tree_root};

/// The most headings [`headings`] returns.
pub const MAX_HEADINGS: usize = 10_000;
const MAX_VISITS: usize = 1_000_000;
const MAX_DEPTH: usize = 256;
/// Characters kept of a heading's title.
const MAX_TITLE: usize = 256;

/// A heading element.
#[derive(Clone, Debug, PartialEq)]
pub struct Heading {
    /// The structure element (`None` for a direct element, which can't be referenced).
    pub obj: Option<ObjRef>,
    /// 1 for H1 … 6 for H6; a plain H takes the number of sections (Sect, Part, Art) around it.
    pub level: u8,
    pub title: String,
    /// 0-based page of its content.
    pub page: usize,
}

struct Walker<'a> {
    doc: &'a Document,
    role_map: Dict,
    pages: &'a [Page],
    page_index: HashMap<ObjRef, usize>,
    seen: HashSet<ObjRef>,
    visits: usize,
    /// Per page content: the text each MCID shows (read once for pages that share their content).
    texts: HashMap<TextKey, std::rc::Rc<HashMap<i64, String>>>,
    by_page: HashMap<usize, std::rc::Rc<HashMap<i64, String>>>,
    /// Bytes of text kept in `texts`; past [`MAX_KEPT_TEXT_BYTES`] a page's text is read again when
    /// it is needed rather than kept.
    texts_kept: usize,
    /// What is left of [`MAX_TITLE_SOURCE_BYTES`].
    title_left: usize,
    /// [`Walker::attr`] declined a string the allowance could not hold, since the last reset.
    declined: bool,
    out: Vec<Heading>,
    /// A limit left out a heading that could have been found.
    cut: bool,
    /// [`MAX_HEADINGS`] were found and one more was met: the walk stops.
    full: bool,
}

/// Bytes of `/ActualText`, `/Alt` and `/T` strings the headings of one document decode in all.
/// Titles are cut to [`MAX_TITLE`] characters, but many headings can name one large string, and
/// each would otherwise be decoded in full first.
const MAX_TITLE_SOURCE_BYTES: usize = 32 << 20;

/// The headings, in document order. Headings without text or a page are left out.
pub fn headings(doc: &Document) -> Vec<Heading> {
    headings_with_truncation(doc).0
}

/// [`headings`], and whether headings may be missing from it: there were more than
/// [`MAX_HEADINGS`], the structure tree nests or branches past the walk's limits, or a heading's
/// only title source was past the title allowance.
pub fn headings_with_truncation(doc: &Document) -> (Vec<Heading>, bool) {
    let Some(root) = tree_root(doc) else { return (Vec::new(), false) };
    let pages = pdfcraft_model::pages(doc);
    let mut w = Walker {
        doc,
        role_map: root.get(b"RoleMap").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default(),
        pages: &pages,
        page_index: pages.iter().enumerate().map(|(i, p)| (p.obj, i)).collect(),
        seen: HashSet::new(),
        visits: 0,
        texts: HashMap::new(),
        by_page: HashMap::new(),
        texts_kept: 0,
        title_left: MAX_TITLE_SOURCE_BYTES,
        declined: false,
        out: Vec::new(),
        cut: false,
        full: false,
    };
    if let Some(k) = root.get(b"K") {
        w.walk(k, None, 0, 0);
    }
    (w.out, w.cut)
}

impl Walker<'_> {
    /// Whether `k` may be visited (bounded depth and size, each object once). A depth or size
    /// limit only skips `k`, and is reported in `cut`.
    fn enter(&mut self, k: &Object, depth: usize) -> bool {
        self.visits += 1;
        if depth > MAX_DEPTH || self.visits > MAX_VISITS {
            self.cut = true;
            return false;
        }
        !self.full && !matches!(k, Object::Ref(r) if !self.seen.insert(*r))
    }

    fn element_of(&self, k: &Object) -> Option<(Option<ObjRef>, Dict)> {
        let d = match k {
            Object::Ref(r) => self.doc.get(*r).as_dict().cloned()?,
            Object::Dict(d) => d.clone(),
            _ => return None,
        };
        d.contains(b"S").then(|| (k.as_ref(), d))
    }

    fn walk(&mut self, k: &Object, pg: Option<ObjRef>, sections: u8, depth: usize) {
        if !self.enter(k, depth) {
            return;
        }
        if let Object::Array(a) = k {
            a.iter().for_each(|x| self.walk(x, pg, sections, depth + 1));
            return;
        }
        let Some((obj, d)) = self.element_of(k) else { return };
        let pg = d.get(b"Pg").and_then(Object::as_ref).or(pg);
        let ty = d.name(b"S").map(|s| standard(self.doc, &self.role_map, s)).unwrap_or_default();
        let level = match ty.as_slice() {
            [b'H', n @ b'1'..=b'6'] => Some(n - b'0'),
            b"H" => Some(sections.max(1)),
            _ => None,
        };
        if let Some(level) = level {
            if self.out.len() >= MAX_HEADINGS {
                self.cut = true;
                self.full = true;
                return;
            }
            self.heading(obj, &d, pg, level, depth);
            return;
        }
        let sections = if matches!(ty.as_slice(), b"Sect" | b"Part" | b"Art") { sections.saturating_add(1) } else { sections };
        if let Some(kids) = d.get(b"K") {
            self.walk(kids, pg, sections, depth + 1);
        }
    }

    /// The marked content under `k`: (page, MCID) pairs in order.
    fn marks(&mut self, k: &Object, pg: Option<ObjRef>, depth: usize, out: &mut Vec<(Option<ObjRef>, i64)>) {
        if !self.enter(k, depth) {
            return;
        }
        match k {
            Object::Int(n) => out.push((pg, *n)),
            Object::Array(a) => a.iter().for_each(|x| self.marks(x, pg, depth + 1, out)),
            Object::Dict(m) if m.name(b"Type") == Some(b"MCR") => {
                if let Some(n) = m.get(b"MCID").and_then(Object::as_int) {
                    out.push((m.get(b"Pg").and_then(Object::as_ref).or(pg), n));
                }
            }
            _ => {
                if let Some((_, d)) = self.element_of(k)
                    && let Some(kids) = d.get(b"K")
                {
                    self.marks(kids, d.get(b"Pg").and_then(Object::as_ref).or(pg), depth + 1, out);
                }
            }
        }
    }

    fn heading(&mut self, obj: Option<ObjRef>, d: &Dict, pg: Option<ObjRef>, level: u8, depth: usize) {
        let mut marks = Vec::new();
        if let Some(kids) = d.get(b"K") {
            self.marks(kids, pg, depth + 1, &mut marks);
        }
        let Some(page) = pg.or_else(|| marks.iter().find_map(|m| m.0)).and_then(|p| self.page_index.get(&p).copied()) else { return };
        self.declined = false;
        let title = match self.attr(d, b"ActualText") {
            Some(t) => Some(t),
            None => match self.marked_text(&marks, page) {
                Some(t) => Some(t),
                None => self.attr(d, b"Alt").or_else(|| self.attr(d, b"T")),
            },
        };
        let Some(title) = title else {
            // A title the allowance turned away is a heading left out, not one without text.
            self.cut |= self.declined;
            return;
        };
        let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_TITLE).collect();
        self.out.push(Heading { obj, level, title, page });
    }

    /// The non-blank text of the string `key` holds, charged against the title allowance by the
    /// longer of its raw and decoded size (a string that does not fit is not decoded).
    fn attr(&mut self, d: &Dict, key: &[u8]) -> Option<String> {
        let o = self.doc.resolve(d.get(key)?);
        let s = o.as_string()?;
        // A text string decodes to at most three bytes per raw byte, so one whose worst case does
        // not fit the remaining allowance is never decoded: the raw check alone let a string at
        // the raw limit decode to three times it before the allowance was reduced.
        if s.bytes.len().saturating_mul(3) > self.title_left {
            self.declined = true;
            return None;
        }
        let text = s.to_text();
        self.title_left = self.title_left.saturating_sub(text.len().max(s.bytes.len()));
        Some(text).filter(|t| !t.trim().is_empty())
    }

    /// The text the marked content shows (`page`: where marks without a page of their own are).
    fn marked_text(&mut self, marks: &[(Option<ObjRef>, i64)], page: usize) -> Option<String> {
        // Group requests in order of the first mark on each page. Parse a
        // page once even when marks alternate and its text cannot be cached.
        let mut pages = Vec::new();
        let mut requests: HashMap<usize, Vec<(usize, i64)>> = HashMap::new();
        for (position, (p, id)) in marks.iter().enumerate() {
            let page = p.and_then(|p| self.page_index.get(&p).copied()).unwrap_or(page);
            requests
                .entry(page)
                .or_insert_with(|| {
                    pages.push(page);
                    Vec::new()
                })
                .push((position, *id));
        }
        // Keep only the original-order prefix needed for the title. An
        // earlier mark on another page can shorten this prefix later.
        let mut parts = std::collections::BTreeMap::<usize, String>::new();
        let mut gathered = 0usize;
        for page in pages {
            let mut text = None;
            for (position, id) in requests.remove(&page).into_iter().flatten() {
                if gathered >= MAX_TITLE * 4 && parts.last_key_value().is_some_and(|(&last, _)| position > last) {
                    break;
                }
                let Some(value) = text.get_or_insert_with(|| self.texts_of(page)).get(&id) else { continue };
                gathered = gathered.saturating_add(value.len()).saturating_add(1);
                parts.insert(position, value.clone());
                while let Some((_, last)) = parts.last_key_value() {
                    let remaining = gathered.saturating_sub(last.len() + 1);
                    if remaining < MAX_TITLE * 4 {
                        break;
                    }
                    parts.pop_last();
                    gathered = remaining;
                }
            }
        }
        let parts: Vec<_> = parts.into_values().collect();
        Some(parts.join(" ")).filter(|t| !t.trim().is_empty())
    }

    fn texts_of(&mut self, page: usize) -> std::rc::Rc<HashMap<i64, String>> {
        if let Some(kept) = self.by_page.get(&page) {
            return kept.clone();
        }
        let (doc, pages) = (self.doc, self.pages);
        let key = pages.get(page).map_or(TextKey::Page(page), |p| TextKey::of(doc, &p.dict, page));
        // Charge even empty maps and per-page aliases. Account for spare hash table capacity.
        const PAGE_ENTRY: usize = 64;
        let read = if let Some(kept) = self.texts.get(&key) {
            kept.clone()
        } else {
            let read = std::rc::Rc::new(pages.get(page).map(|p| mcid_texts(doc, &p.dict)).unwrap_or_default());
            let refs = match &key {
                TextKey::Shared(refs, _) => refs.capacity().saturating_mul(std::mem::size_of::<ObjRef>()),
                TextKey::Page(_) => 0,
            };
            let entries = read.capacity().saturating_mul(std::mem::size_of::<(i64, String)>() + 8);
            let bytes = read.values().fold(192usize.saturating_add(refs).saturating_add(entries), |n, t| n.saturating_add(t.capacity()));
            if self.texts_kept.saturating_add(bytes).saturating_add(PAGE_ENTRY) > MAX_KEPT_TEXT_BYTES {
                return read;
            }
            self.texts_kept += bytes;
            self.texts.insert(key, read.clone());
            read
        };
        if self.texts_kept + PAGE_ENTRY <= MAX_KEPT_TEXT_BYTES {
            self.texts_kept += PAGE_ENTRY;
            self.by_page.insert(page, read.clone());
        }
        read
    }
}

/// Bytes of marked-content text the headings walk keeps for reuse.
const MAX_KEPT_TEXT_BYTES: usize = 64 << 20;

/// What decides the text of a page's marked content: the content streams and resources it names.
/// Pages that list the same streams and resources, by reference, read the same text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum TextKey {
    Shared(Vec<ObjRef>, Option<ObjRef>),
    /// Content or resources written inline: only the page itself is known to use them.
    Page(usize),
}

impl TextKey {
    fn of(doc: &Document, page: &Dict, index: usize) -> TextKey {
        let contents = match page.get(b"Contents") {
            Some(Object::Ref(r)) => Some(vec![*r]),
            Some(Object::Array(a)) => a.iter().map(Object::as_ref).collect::<Option<Vec<_>>>(),
            _ => None,
        };
        let resources = match page.get(b"Resources") {
            Some(Object::Ref(r)) => Some(Some(*r)),
            None => Some(None),
            Some(_) => None,
        };
        match (contents, resources) {
            (Some(c), Some(r)) if c.iter().all(|id| matches!(&*doc.resolve(&Object::Ref(*id)), Object::Stream(_))) => TextKey::Shared(c, r),
            _ => TextKey::Page(index),
        }
    }
}

fn sub(doc: &Document, d: &Dict, key: &[u8]) -> Dict {
    d.get(key).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default()
}

/// The text each marked-content id shows on a page (text drawn directly in the page content).
///
/// Word breaks come from where the glyphs are, as on the page: a glyph that starts on another
/// line, more than 0.2 em past the end of the previous glyph of the same id, or back over more
/// than an em from it, starts a new word (the em is the font size times |`Tz`|; see [`new_word`]).
/// Text-positioning operators alone don't break words: producers that place every glyph with its
/// own `Td` (Chromium) would otherwise read as "C h a p t e r".
pub(crate) fn mcid_texts(doc: &Document, page: &Dict) -> HashMap<i64, String> {
    mcid_texts_in(doc, &sub(doc, page, b"Resources"), &page_content(doc, page))
}

/// [`mcid_texts`] for the marked content of a form XObject, which numbers its marked content on
/// its own: the text each id shows in `form`'s content, read with its `/Resources`, or the page's
/// when it has none. Empty when `form` isn't a stream or doesn't decode within a page's allowance.
pub(crate) fn form_mcid_texts(doc: &Document, form: ObjRef, page: Option<&Dict>) -> HashMap<i64, String> {
    let target = doc.get(form);
    let Object::Stream(s) = &*target else { return HashMap::new() };
    // Through the document, so a `/DecodeParms` given by reference is read.
    let Ok((data, _)) = pdfcraft_cos::DecodeBudget::page().decode_with_damage(doc, s, usize::MAX) else { return HashMap::new() };
    let res = match s.dict.get(b"Resources") {
        Some(_) => sub(doc, &s.dict, b"Resources"),
        None => page.map(|p| sub(doc, p, b"Resources")).unwrap_or_default(),
    };
    mcid_texts_in(doc, &res, &data)
}

/// The text each marked-content id shows in decoded `content` drawn with resources `res`.
fn mcid_texts_in(doc: &Document, res: &Dict, content: &[u8]) -> HashMap<i64, String> {
    let (fonts, props) = (sub(doc, res, b"Font"), sub(doc, res, b"Properties"));
    let mut metrics: HashMap<Vec<u8>, std::rc::Rc<Metrics>> = HashMap::new();
    // Built once per font object, however many resource names alias it.
    let mut by_font: HashMap<ObjRef, std::rc::Rc<Metrics>> = HashMap::new();
    // The id each open marked-content sequence is in: its own, else the enclosing one's.
    let mut stack: Vec<Option<i64>> = Vec::new();
    let mut out: HashMap<i64, String> = HashMap::new();
    // Where each id's last glyph ended, in user space.
    let mut ends: HashMap<i64, (f64, f64)> = HashMap::new();
    let mut gs = TextState::default();
    // With each saved state, the text and text line matrices: inside a text object `q`/`Q`
    // save and restore them too (ISO 32000-2 §9.4.1, as corrected by the PDF Association's
    // errata, issue 368), as the renderer does.
    let mut saved: Vec<(TextState, Matrix, Matrix)> = Vec::new();
    let mut unsaved = 0usize;
    let (mut tm, mut tlm) = (Matrix::IDENTITY, Matrix::IDENTITY);
    for op in pdfcraft_content::parse(content).ops {
        crate::count_mark_reads(1);
        let id = stack.last().copied().flatten();
        match op.op.as_slice() {
            b"BMC" => stack.push(id),
            b"BDC" => stack.push(
                match op.operands.get(1) {
                    Some(Object::Dict(d)) => d.get(b"MCID").and_then(Object::as_int),
                    Some(Object::Name(n)) => {
                        props.get(n).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().and_then(|d| d.get(b"MCID").and_then(Object::as_int)))
                    }
                    _ => None,
                }
                .or(id),
            ),
            b"EMC" => {
                stack.pop();
            }
            b"q" if saved.len() < MAX_SAVED => saved.push((gs.clone(), tm, tlm)),
            b"q" => unsaved += 1,
            b"Q" if unsaved > 0 => unsaved -= 1,
            b"Q" => {
                if let Some(saved) = saved.pop() {
                    (gs, tm, tlm) = saved;
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    gs.ctm = Matrix(m).then(&gs.ctm);
                }
            }
            b"Tf" => {
                gs.size = op.num(1).unwrap_or(gs.size);
                gs.font = op.name(0).map(<[u8]>::to_vec);
                if let Some(name) = op.name(0)
                    && !metrics.contains_key(name)
                {
                    // Keyed by the object at the end of the reference chain, so names that reach one
                    // font through different chains share its metrics (the hop limit is resolve's).
                    let font = fonts.get(name).and_then(|o| {
                        let (mut cur, mut last) = (o.clone(), None);
                        for _ in 0..16 {
                            let Object::Ref(r) = cur else { break };
                            last = Some(r);
                            cur = (*doc.get(r)).clone();
                        }
                        last
                    });
                    let built = match font.and_then(|r| by_font.get(&r)) {
                        Some(m) => Some(m.clone()),
                        None => {
                            fonts.get(name).map(|f| doc.resolve(f)).and_then(|f| f.as_dict().map(|d| std::rc::Rc::new(Metrics::from_dict(doc, d))))
                        }
                    };
                    if let Some(m) = built {
                        if let Some(r) = font {
                            by_font.insert(r, m.clone());
                        }
                        metrics.insert(name.to_vec(), m);
                    }
                }
            }
            b"Tc" => gs.char_spacing = op.num(0).unwrap_or(0.0),
            b"Tw" => gs.word_spacing = op.num(0).unwrap_or(0.0),
            b"Tz" => gs.scale = op.num(0).unwrap_or(100.0) / 100.0,
            b"TL" => gs.leading = op.num(0).unwrap_or(0.0),
            b"BT" => (tm, tlm) = (Matrix::IDENTITY, Matrix::IDENTITY),
            b"Td" | b"TD" => {
                if let Some([x, y]) = op.nums::<2>() {
                    if op.op == b"TD" {
                        gs.leading = -y;
                    }
                    tlm = Matrix::translate(x, y).then(&tlm);
                    tm = tlm;
                }
            }
            b"Tm" => {
                if let Some(m) = op.nums::<6>() {
                    (tm, tlm) = (Matrix(m), Matrix(m));
                }
            }
            b"T*" => {
                tlm = Matrix::translate(0.0, -gs.leading).then(&tlm);
                tm = tlm;
            }
            _ => {}
        }
        let shows = matches!(op.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"");
        let Some(m) = gs.font.as_ref().and_then(|f| metrics.get(f)).filter(|_| shows) else { continue };
        if op.op != b"Tj" && op.op != b"TJ" {
            if op.op == b"\"" {
                gs.word_spacing = op.num(0).unwrap_or(gs.word_spacing);
                gs.char_spacing = op.num(1).unwrap_or(gs.char_spacing);
            }
            tlm = Matrix::translate(0.0, -gs.leading).then(&tlm);
            tm = tlm;
        }
        let pieces: Vec<&Object> = match op.op.as_slice() {
            // A surplus array (`[(A)] [(B)] TJ`) is malformed, but the operator still takes the
            // one immediately before it, as the renderer and every other reader here do (#3569).
            b"TJ" => op.operands.last().and_then(Object::as_array).map(|a| a.iter().collect()).unwrap_or_default(),
            _ => op.operands.last().into_iter().collect(),
        };
        for piece in pieces {
            let s = match piece {
                Object::String(s) => s,
                other => {
                    // A TJ adjustment moves the next glyph; whether it breaks a word is decided there.
                    let dx = -other.as_f64().unwrap_or(0.0) / 1000.0 * gs.size * gs.scale;
                    tm = Matrix::translate(dx, 0.0).then(&tm);
                    continue;
                }
            };
            for (code, len) in m.codes(&s.bytes) {
                let trm = tm.then(&gs.ctm);
                // A glyph's text is only built while its id still takes more.
                if let Some(id) = id
                    && out.get(&id).is_none_or(|t| t.len() < MAX_TITLE * 4)
                    && let Some(glyph) = m.text_of(code)
                {
                    let text = out.entry(id).or_default();
                    let breaks = ends.get(&id).is_some_and(|end| new_word(&trm, *end, gs.size, gs.scale));
                    if breaks && !text.is_empty() && !text.ends_with(' ') && !glyph.starts_with(' ') {
                        text.push(' ');
                    }
                    text.push_str(&glyph);
                }
                let advance = m.width(code) * gs.size + gs.char_spacing + if m.is_space(code, len) { gs.word_spacing } else { 0.0 };
                tm = Matrix::translate(advance * gs.scale, 0.0).then(&tm);
                if let Some(id) = id {
                    ends.insert(id, tm.then(&gs.ctm).apply(0.0, 0.0));
                }
            }
        }
    }
    out
}

/// How deep `q` nests before the text state stops being saved (a hostile stream can nest millions).
const MAX_SAVED: usize = 256;

/// The graphics state that places glyphs: the CTM, the font and the text state parameters.
#[derive(Clone)]
struct TextState {
    ctm: Matrix,
    font: Option<Vec<u8>>,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    scale: f64,
    leading: f64,
}

impl Default for TextState {
    fn default() -> Self {
        TextState { ctm: Matrix::IDENTITY, font: None, size: 0.0, char_spacing: 0.0, word_spacing: 0.0, scale: 1.0, leading: 0.0 }
    }
}

/// Does a glyph drawn with text rendering matrix `trm` (text space → user space) start a new word
/// after a glyph that ended at `end` (user space)? Yes on another line (more than half the absolute
/// font size up or down), more than 0.2 horizontal em ahead, or back over more than a horizontal em.
/// The horizontal em is the absolute value of font size times horizontal scale (`Tz`); "ahead" follows
/// the glyph advance, backwards when the size or `Tz` is negative. `Tz` never scales the vertical threshold.
fn new_word(trm: &Matrix, end: (f64, f64), font_size: f64, horizontal_scale: f64) -> bool {
    let advance = font_size * horizontal_scale;
    let em = advance.abs();
    let start = trm.apply(0.0, 0.0);
    let [a, b, c, d, _, _] = trm.0;
    let Some(back) = Matrix([a, b, c, d, 0.0, 0.0]).invert() else { return true };
    let (dx, dy) = back.apply(start.0 - end.0, start.1 - end.1);
    let ahead = if advance < 0.0 { -dx } else { dx };
    !(ahead.is_finite() && dy.is_finite()) || dy.abs() > font_size.abs() * 0.5 || ahead > em * 0.2 || ahead < -em
}
